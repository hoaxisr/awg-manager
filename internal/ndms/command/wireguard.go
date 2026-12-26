package command

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net/netip"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/peersubnet"
)

type WireguardCommands struct {
	ndmsMutator
}

// NewWireguardCommands паникует на nil s (newMutator).
func NewWireguardCommands(p Poster, s *SaveCoordinator, q *query.Queries) *WireguardCommands {
	return &WireguardCommands{ndmsMutator: newMutator(p, s, q)}
}

// SetASCParams sets the AmneziaWG ASC obfuscation parameters. The params
// json.RawMessage must be a JSON object with string values for
// jc/jmin/jmax/s1/s2 and hex strings for h1/h2/h3/h4 (OS ≥ 5.1 adds
// s3/s4/i1-i5). Caller is responsible for firmware-appropriate field set.
func (c *WireguardCommands) SetASCParams(ctx context.Context, iface query.Confirmed, params json.RawMessage) error {
	name := iface.Name()
	var asc map[string]any
	if err := json.Unmarshal(params, &asc); err != nil {
		return fmt.Errorf("set asc params %s: parse: %w", name, err)
	}
	payload := map[string]any{
		"interface": map[string]any{
			name: map[string]any{
				"wireguard": map[string]any{"asc": asc},
			},
		},
	}
	return postMutationChecked(ctx, c.poster, c.save, payload, "set asc params "+name,
		func() {
			c.queries.Interfaces.Invalidate(name)
			if c.queries.WGServers != nil {
				c.queries.WGServers.Invalidate(name)
			}
		},
		c.queries.RunningConfig.InvalidateAll)
}

// ResetASCParams снимает параметры ASC с интерфейса. Нужен, когда туннель
// уезжает с нативного пути на awg_proxy (конфиг 3.x на прошивке с ASC 2.0):
// оставленные в NDMS параметры прошивка продолжит применять, а kmod наложит
// свою обфускацию поверх — на выходе мусор.
//
// Форма ровно такая: структурный вид ({"asc":{"no":true}}) прошивка не
// принимает, а эта строка отвечает «reset ASC parameters» (проверено на
// 5.01.C.3.0-1).
func (c *WireguardCommands) ResetASCParams(ctx context.Context, iface query.Confirmed) error {
	name := iface.Name()
	payload := map[string]any{"parse": "interface " + name + " no wireguard asc"}
	return postMutationChecked(ctx, c.poster, c.save, payload, "reset asc params "+name,
		func() {
			c.queries.Interfaces.Invalidate(name)
			if c.queries.WGServers != nil {
				c.queries.WGServers.Invalidate(name)
			}
		},
		c.queries.RunningConfig.InvalidateAll)
}

// ImportResult holds the parsed outcome of a wireguard config import.
// Created — созданный интерфейс, подтверждённый свежим списком (F546).
// Intersects names a pre-existing interface the imported config collides
// with (empty if none); Messages are the human-readable status[] lines the
// router returned. Both are kept so the caller does not lose context even
// on a successful import.
type ImportResult struct {
	Created    query.Confirmed
	Intersects string
	Messages   []string
}

// ImportWireguardConfig uploads a .conf file to NDMS and returns the import
// result, including the created NDMS interface (e.g. "Wireguard1").
// confData is the raw .conf body (NOT base64 — encoded internally).
// Созданное подтверждается свежим списком: он же кладёт запись в кэш (F546).
func (c *WireguardCommands) ImportWireguardConfig(ctx context.Context, confData []byte, filename string) (ImportResult, error) {
	encoded := base64.StdEncoding.EncodeToString(confData)
	payload := map[string]any{
		"interface": map[string]any{
			"wireguard": map[string]any{
				"import":   encoded,
				"name":     "",
				"filename": filename,
			},
		},
	}
	resp, err := c.poster.Post(ctx, payload)
	if err != nil {
		return ImportResult{}, fmt.Errorf("import wireguard: %w", err)
	}

	// Real NDMS response shape (captured on 5.01.A.x):
	// {"interface":{"wireguard":{"import":{
	//   "intersects":"", "created":"Wireguard3",
	//   "status":[{"status":"message","code":"...","ident":"...","message":"..."}]}}}}
	var parsed struct {
		Interface struct {
			Wireguard struct {
				Import struct {
					Intersects string `json:"intersects"`
					Created    string `json:"created"`
					Status     []struct {
						Status  string `json:"status"`
						Message string `json:"message"`
					} `json:"status"`
				} `json:"import"`
			} `json:"wireguard"`
		} `json:"interface"`
	}
	if err := json.Unmarshal(resp, &parsed); err != nil {
		return ImportResult{}, fmt.Errorf("import wireguard: decode: %w", err)
	}
	imp := parsed.Interface.Wireguard.Import

	var msgs []string
	for _, s := range imp.Status {
		if s.Message != "" {
			msgs = append(msgs, s.Message)
		}
	}

	if imp.Created == "" {
		// The router accepted the request (HTTP 200) but did not return a
		// created interface. The reason lives in the nested status[] array,
		// which the top-level error envelope check does not inspect — surface
		// it instead of an opaque message.
		detail := strings.Join(msgs, "; ")
		if detail == "" {
			detail = "no status message"
		}
		return ImportResult{}, fmt.Errorf("import wireguard: router returned no created interface (intersects=%q; status: %s)", imp.Intersects, detail)
	}
	conf, err := c.confirmCreated(ctx, imp.Created, true)
	if err != nil {
		return ImportResult{}, fmt.Errorf("import wireguard: %w", err) // имя уже в ошибке подтверждения
	}
	return ImportResult{Created: conf, Intersects: imp.Intersects, Messages: msgs}, nil
}

func (c *WireguardCommands) invalidateServer(name string) {
	if c.queries == nil {
		return
	}
	if c.queries.Interfaces != nil {
		c.queries.Interfaces.Invalidate(name)
	}
	if c.queries.WGServers != nil {
		c.queries.WGServers.Invalidate(name)
	}
	if c.queries.RunningConfig != nil {
		c.queries.RunningConfig.InvalidateAll()
	}
}

// AddPeer adds a peer to a WireGuard server interface.
func (c *WireguardCommands) AddPeer(ctx context.Context, iface query.Confirmed, pubKey, psk, comment, peerIP string, enabled bool) error {
	ifaceName := iface.Name()
	peer := map[string]any{
		"key":           pubKey,
		"preshared-key": psk,
		"connect":       enabled,
		"allow-ips": []map[string]any{
			{"address": peerIP, "mask": "255.255.255.255"},
		},
	}
	if comment != "" {
		peer["comment"] = comment
	}
	payload := map[string]any{
		"interface": map[string]any{
			ifaceName: map[string]any{
				"wireguard": map[string]any{
					"peer": []map[string]any{peer},
				},
			},
		},
	}
	return postMutationChecked(ctx, c.poster, c.save, payload, "add peer "+ifaceName,
		func() { c.invalidateServer(ifaceName) })
}

// RemovePeer removes a peer by public key. Снятие отсутствующего пира NDMS
// отвергает вложенным `no input […]` (стенд 5.02.A.11) — фраза общая, по ней
// не терпим. Решает свежее чтение rc мимо кэша: пира с этим ключом нет —
// цель достигнута (пир удалён в веб-морде); есть — исходный отказ; чтение
// упало — отказ с ErrPeerPresenceUnknown. Один на оба пути (системный и managed).
func (c *WireguardCommands) RemovePeer(ctx context.Context, iface query.Confirmed, pubKey string) error {
	ifaceName := iface.Name()
	payload := map[string]any{
		"interface": map[string]any{
			ifaceName: map[string]any{
				"wireguard": map[string]any{
					"peer": []map[string]any{
						{"no": true, "key": pubKey},
					},
				},
			},
		},
	}
	err := postMutationChecked(ctx, c.poster, c.save, payload, "remove peer "+ifaceName,
		func() { c.invalidateServer(ifaceName) })
	if err == nil {
		return nil
	}
	present, rerr := c.PeerPresent(ctx, iface, pubKey)
	if rerr != nil {
		return fmt.Errorf("%w; %w: %v", err, ErrPeerPresenceUnknown, rerr)
	}
	if present {
		return err
	}
	return nil
}

// ErrPeerPresenceUnknown — снятие пира отказало, а перечитать список пиров не
// удалось: остался ли пир, неизвестно.
var ErrPeerPresenceUnknown = errors.New("peer presence unknown")

// freshPeerIn — пир с ключом на подтверждённом интерфейсе по свежему rc, мимо
// кэша; нет — peersubnet.ErrPeerNotFound. Список интерфейсов не перечитывается:
// подтверждение у вызывающего одно на весь поток (F546).
func (c *WireguardCommands) freshPeerIn(ctx context.Context, iface query.Confirmed, pubKey string) (*ndms.WireguardServerPeerConfig, error) {
	if c.queries == nil || c.queries.WGServers == nil {
		return nil, fmt.Errorf("wireguard server store not wired")
	}
	peers, err := c.queries.WGServers.PeersRC(ctx, iface)
	if err != nil {
		return nil, err
	}
	return findPeer(peers, iface.Name(), pubKey)
}

func findPeer(peers []ndms.WireguardServerPeerConfig, ifaceName, pubKey string) (*ndms.WireguardServerPeerConfig, error) {
	for i := range peers {
		if peers[i].PublicKey == pubKey {
			return &peers[i], nil
		}
	}
	return nil, fmt.Errorf("%s %s: %w", ifaceName, pubKey, peersubnet.ErrPeerNotFound)
}

// PeerPresent — есть ли пир с ключом на интерфейсе по свежему rc.
func (c *WireguardCommands) PeerPresent(ctx context.Context, iface query.Confirmed, pubKey string) (bool, error) {
	if _, err := c.freshPeerIn(ctx, iface, pubKey); err != nil {
		if errors.Is(err, peersubnet.ErrPeerNotFound) {
			return false, nil
		}
		return false, err
	}
	return true, nil
}

// requirePeer — перед операцией по ключу пира, кроме создания и снятия: любую
// такую операцию (allow-ips, comment, connect, preshared-key) на ключе,
// которого на интерфейсе нет, NDMS принимает, СОЗДАВАЯ пира (стенд 5.02.A.11,
// 28.09). Пира нет — peersubnet.ErrPeerNotFound, ни одного поста.
func (c *WireguardCommands) requirePeer(ctx context.Context, iface query.Confirmed, pubKey string) error {
	_, err := c.freshPeerIn(ctx, iface, pubKey)
	if err != nil && !errors.Is(err, peersubnet.ErrPeerNotFound) {
		return fmt.Errorf("check peer on router: %w", err)
	}
	return err
}

// SetPeerConnect enables or disables a peer. comment must carry the peer's
// current name: a partial peer update without it makes NDMS wipe the stored
// comment (psk/allow-ips survive, comment does not).
func (c *WireguardCommands) SetPeerConnect(ctx context.Context, iface query.Confirmed, pubKey string, connect bool, comment string) error {
	ifaceName := iface.Name()
	if err := c.requirePeer(ctx, iface, pubKey); err != nil {
		return err
	}
	peer := map[string]any{"key": pubKey, "connect": connect}
	if comment != "" {
		peer["comment"] = comment
	}
	payload := map[string]any{
		"interface": map[string]any{
			ifaceName: map[string]any{
				"wireguard": map[string]any{
					"peer": []map[string]any{peer},
				},
			},
		},
	}
	return postMutationChecked(ctx, c.poster, c.save, payload, "toggle peer "+ifaceName,
		func() { c.invalidateServer(ifaceName) })
}

// SetPeerComment sets the description/comment for a peer.
func (c *WireguardCommands) SetPeerComment(ctx context.Context, iface query.Confirmed, pubKey, comment string) error {
	ifaceName := iface.Name()
	if err := c.requirePeer(ctx, iface, pubKey); err != nil {
		return err
	}
	payload := map[string]any{
		"interface": map[string]any{
			ifaceName: map[string]any{
				"wireguard": map[string]any{
					"peer": []map[string]any{
						{"key": pubKey, "comment": comment},
					},
				},
			},
		},
	}
	return postMutationChecked(ctx, c.poster, c.save, payload, "rename peer "+ifaceName,
		func() { c.invalidateServer(ifaceName) })
}

// SetPeerEndpoint меняет endpoint СУЩЕСТВУЮЩЕГО пира — горячая подмена узла
// туннеля (автопилот WARP) без пересоздания интерфейса и без потери
// политик, привязанных к нему. Как и прочие операции по ключу, на ключе,
// которого на интерфейсе нет, ни одного поста не делается: NDMS создал бы
// такого пира (см. requirePeer). Описание пира переносится явно — частичная
// правка пира без comment стирает его в NDMS.
func (c *WireguardCommands) SetPeerEndpoint(ctx context.Context, iface query.Confirmed, pubKey, endpoint string) error {
	ifaceName := iface.Name()
	peer, err := c.freshPeerIn(ctx, iface, pubKey)
	if err != nil {
		if errors.Is(err, peersubnet.ErrPeerNotFound) {
			return err
		}
		return fmt.Errorf("check peer on router: %w", err)
	}
	p := map[string]any{"key": pubKey, "endpoint": map[string]any{"address": endpoint}}
	if peer.Description != "" {
		p["comment"] = peer.Description
	}
	payload := map[string]any{
		"interface": map[string]any{
			ifaceName: map[string]any{
				"wireguard": map[string]any{
					"peer": []map[string]any{p},
				},
			},
		},
	}
	return postMutationChecked(ctx, c.poster, c.save, payload, "set peer endpoint "+ifaceName,
		func() { c.invalidateServer(ifaceName) })
}

// RenewPeerEndpoint — SetPeerEndpoint для запущенного интерфейса: пир снимается
// и ставится заново с новым endpoint. У прежнего жив сеанс со старым сервером, и
// новый молчал бы ~16 с (F1079). Остальные поля — из rc; прочитались не целиком
// или пир отключён (rcPeer) — пир не трогаем, меняется только endpoint.
//
// Сети и keepalive — вторым запросом, когда NDMS отдаст ядру адрес сервера
// (query.PeerStore.WaitEndpoint): с ними пир начинает рукопожатие. Не дождались
// — warn, смена продолжается.
func (c *WireguardCommands) RenewPeerEndpoint(ctx context.Context, iface query.Confirmed, pubKey, endpoint string, warn func(error)) error {
	if c.queries == nil || c.queries.WGServers == nil || c.queries.Peers == nil {
		return fmt.Errorf("wireguard server store not wired")
	}
	raw, err := c.queries.WGServers.PeerRCRaw(ctx, iface, pubKey)
	if err != nil {
		return fmt.Errorf("check peer on router: %w", err)
	}
	old, ok := parseRCPeer(raw)
	// IPv6 NDMS в endpoint не принимает: снимать под него пира нельзя.
	addr, addrErr := netip.ParseAddrPort(endpoint)
	if !ok || addrErr != nil || !addr.Addr().Is4() || old.Endpoint.Address == endpoint {
		return c.SetPeerEndpoint(ctx, iface, pubKey, endpoint)
	}

	ifaceName := iface.Name()
	op := "renew peer " + ifaceName
	post := func(ctx context.Context, peers ...any) error {
		cmds := make([]any, len(peers))
		for i, p := range peers {
			cmds[i] = map[string]any{"interface": map[string]any{
				ifaceName: map[string]any{"wireguard": map[string]any{"peer": []any{p}}},
			}}
		}
		return postMutationChecked(ctx, c.poster, c.save, cmds, op, func() { c.invalidateServer(ifaceName) })
	}
	// Отмена запроса не должна оставить интерфейс между «пир снят» и «поставлен».
	// Предел — на замену целиком, а не по таймауту на запрос; у возврата он свой:
	// исчерпан чаще всего уже первый.
	detached := context.WithoutCancel(ctx)
	ctx, cancel := context.WithTimeout(detached, renewPeerLimit)
	defer cancel()
	restore := func(err error) error {
		ctx, cancel := context.WithTimeout(detached, renewPeerLimit)
		defer cancel()
		if rErr := post(ctx, old); rErr != nil {
			return errors.Join(err, fmt.Errorf("прежний пир не возвращён: %w", rErr))
		}
		return err
	}
	// comment — в обоих: частичная правка пира без него стирает описание.
	first := rcPeer{Key: pubKey, Comment: old.Comment, PresharedKey: old.PresharedKey,
		Endpoint: &rcEndpoint{Address: endpoint}, Connect: old.Connect}
	if err := post(ctx, map[string]any{"key": pubKey, "no": true}, first); err != nil {
		return restore(err)
	}
	if err := c.queries.Peers.WaitEndpoint(ctx, iface, pubKey, endpoint); err != nil {
		warn(err)
	}
	if err := post(ctx, rcPeer{Key: pubKey, Comment: old.Comment, AllowIPs: old.AllowIPs, Keepalive: old.Keepalive}); err != nil {
		return restore(err)
	}
	return nil
}

// renewPeerLimit — предел RenewPeerEndpoint на зависшем RCI.
const renewPeerLimit = 30 * time.Second

// rcPeer — пир rc в форме команды. Состав закрытый: незнакомое поле — пир
// прочитан не целиком, и пересоздание его потеряло бы.
type rcPeer struct {
	Key          string          `json:"key"`
	Comment      string          `json:"comment,omitempty"`
	PresharedKey string          `json:"preshared-key,omitempty"`
	Endpoint     *rcEndpoint     `json:"endpoint,omitempty"`
	AllowIPs     []rcAllowIP     `json:"allow-ips,omitempty"`
	Keepalive    json.RawMessage `json:"keepalive-interval,omitempty"`
	Connect      *rcConnect      `json:"connect,omitempty"`
}

type rcConnect struct {
	Via string `json:"via"`
	No  bool   `json:"no,omitempty"`
}

type rcEndpoint struct {
	Address string `json:"address"`
}

type rcAllowIP struct {
	Address string `json:"address"`
	Mask    string `json:"mask"`
}

// parseRCPeer — false, если пира по записи rc целиком не поставить: незнакомое
// поле, нет endpoint или сетей, PSK не читается (не ключ). Формы connect (KN-1810,
// NDMS 5.2.2): поля нет — подключён без привязки, {"via":"PPPoE0"} — с ней,
// {"no":true} — отключён пользователем: тоже false, поставленный заново пир
// мог бы подключиться, а сеанса, который надо рвать, у отключённого нет.
func parseRCPeer(raw json.RawMessage) (rcPeer, bool) {
	var p rcPeer
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if dec.Decode(&p) != nil || p.Endpoint == nil || len(p.AllowIPs) == 0 {
		return rcPeer{}, false
	}
	if p.PresharedKey != "" {
		if key, err := base64.StdEncoding.DecodeString(p.PresharedKey); err != nil || len(key) != 32 {
			return rcPeer{}, false
		}
	}
	switch {
	case p.Connect == nil:
		p.Connect = &rcConnect{} // {"via":""} — подключить без привязки
	case p.Connect.No || p.Connect.Via == "":
		return rcPeer{}, false
	}
	return p, true
}

// SetPeerConnectVia задаёт маршрут подключения пира системного WireGuard-туннеля
// (например `connect via Wireguard3` для режима WARP-in-WARP). Сохраняет comment пира,
// чтобы частичная правка в NDMS его не стёрла.
func (c *WireguardCommands) SetPeerConnectVia(ctx context.Context, iface query.Confirmed, pubKey, viaInterface string) error {
	peer, err := c.freshPeerIn(ctx, iface, pubKey)
	if err != nil {
		if errors.Is(err, peersubnet.ErrPeerNotFound) {
			return err
		}
		return fmt.Errorf("check peer on router: %w", err)
	}
	ifaceName := iface.Name()
	var connectVal any = true
	if strings.TrimSpace(viaInterface) != "" {
		connectVal = map[string]any{"via": strings.TrimSpace(viaInterface)}
	}
	p := map[string]any{"key": pubKey, "connect": connectVal}
	if peer.Description != "" {
		p["comment"] = peer.Description
	}
	payload := map[string]any{
		"interface": map[string]any{
			ifaceName: map[string]any{
				"wireguard": map[string]any{
					"peer": []map[string]any{p},
				},
			},
		},
	}
	return postMutationChecked(ctx, c.poster, c.save, payload, "set peer connect via "+ifaceName,
		func() { c.invalidateServer(ifaceName) })
}

// UpdatePeerAllowIPs removes old /32 and sets a new one. Снятие старого
// терпит `no such net in peer` (11.A/11.8): /32 уже может не стоять — после
// отказа отката или правки мимо панели, и смена адреса иначе застревала бы.
func (c *WireguardCommands) UpdatePeerAllowIPs(ctx context.Context, iface query.Confirmed, pubKey, oldIP, newIP string) error {
	if oldIP != "" {
		if err := c.RemovePeerAllowIP(ctx, iface, pubKey, oldIP, "255.255.255.255"); err != nil {
			return fmt.Errorf("remove old allow-ips: %w", err)
		}
	}
	return c.AddPeerAllowIP(ctx, iface, pubKey, newIP, "255.255.255.255")
}

// AddPeerAllowIP добавляет одну сеть в allow-ips пира. Повтор на уже стоящей
// сети NDMS принимает как успех — вызов идемпотентен (стенд 5.02.A.11, 27.09.2026).
func (c *WireguardCommands) AddPeerAllowIP(ctx context.Context, iface query.Confirmed, pubKey, address, mask string) error {
	ifaceName := iface.Name()
	return postMutationChecked(ctx, c.poster, c.save, peerAllowIPPayload(ifaceName, pubKey, address, mask, false),
		"add peer allow-ips "+ifaceName, func() { c.invalidateServer(ifaceName) })
}

// RemovePeerAllowIP снимает одну сеть. Отсутствующую NDMS отвергает фразой
// `no such net in peer` — для снятия и отката это цель, а не отказ.
func (c *WireguardCommands) RemovePeerAllowIP(ctx context.Context, iface query.Confirmed, pubKey, address, mask string) error {
	ifaceName := iface.Name()
	return postMutationCheckedTolerant(ctx, c.poster, c.save, peerAllowIPPayload(ifaceName, pubKey, address, mask, true),
		"remove peer allow-ips "+ifaceName, isNoSuchNetInPeer, func() { c.invalidateServer(ifaceName) })
}

func peerAllowIPPayload(ifaceName, pubKey, address, mask string, no bool) map[string]any {
	entry := map[string]any{"address": address, "mask": mask}
	if no {
		entry["no"] = true
	}
	return map[string]any{
		"interface": map[string]any{
			ifaceName: map[string]any{
				"wireguard": map[string]any{
					"peer": []map[string]any{{"key": pubKey, "allow-ips": []map[string]any{entry}}},
				},
			},
		},
	}
}
