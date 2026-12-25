package nwg

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/payloads"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/ndms/types"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Замена пира целиком (F1079). У прежнего пира жив сеанс со старым сервером:
// WireGuard шлёт новому данные этим сеансом и начинает рукопожатие лишь через
// 15 с тишины, а NDMS всё это время показывает туннель работающим.

// PeerRenewed сообщает, что правка prev → cur ставит пира заново: сменился
// ключ или сервер. DDNS (адрес за тем же именем) и смена WAN сюда не входят —
// сервер тот же, сеанс переезжает сам.
func PeerRenewed(prev, cur storage.AWGPeer) bool {
	return prev.PublicKey != "" && (prev.PublicKey != cur.PublicKey || prev.Endpoint != cur.Endpoint)
}

// routerPeers — ключи пиров интерфейса по списку NDMS.
type routerPeers struct {
	known bool // список пиров прочитан и у каждого есть ключ
	keys  []string
}

func (p routerPeers) lacks(keys ...string) bool {
	return p.known && !slices.ContainsFunc(keys, func(k string) bool { return slices.Contains(p.keys, k) })
}

// readPeers обходится списком, по которому подтверждён iface: наши записи после
// него пиров не меняют, кроме замены пира (peersTouched) — за ней список свежий.
func (o *OperatorNativeWG) readPeers(ctx context.Context, iface query.Confirmed) routerPeers {
	raw := []byte(o.queries.Interfaces.LastRaw(iface.Name()))
	_, touched := o.peersTouched.LoadAndDelete(iface.Name())
	if touched {
		var err error
		if raw, err = o.fetchInterfaceRCI(ctx, iface.Name(), query.SnapshotRecent); err != nil {
			o.peersTouched.Store(iface.Name(), true)
			return routerPeers{}
		}
	}
	return parsePeers(raw)
}

func parsePeers(raw []byte) routerPeers {
	var wg types.WGInterface
	if json.Unmarshal(raw, &wg) != nil || wg.WireGuard == nil {
		return routerPeers{}
	}
	p := routerPeers{known: true}
	for _, peer := range wg.WireGuard.Peer {
		if peer.PublicKey == "" {
			return routerPeers{}
		}
		p.keys = append(p.keys, peer.PublicKey)
	}
	return p
}

// rcPeer — пир в настройках роутера: сети и привязка, заданная явно (via в show
// называет и WAN, выбранный самим NDMS).
type rcPeer struct {
	Key      string            `json:"key"`
	AllowIPs []json.RawMessage `json:"allow-ips"`
	Connect  struct {
		Via string `json:"via"`
	} `json:"connect"`
}

// readRCPeers — пиры интерфейса из настроек; nil — не прочитаны или их нет.
// Дерево rc одно на все интерфейсы и дорогое (по имени rc не читают, F546):
// при загрузке роутера туннели запускаются подряд и делят одно чтение. Своя
// запись по этому интерфейсу новее дерева — читается заново.
func (o *OperatorNativeWG) readRCPeers(ctx context.Context, ndmsName string) []rcPeer {
	maxAge := query.SnapshotRecent
	if at, ok := o.rcWritten.Load(ndmsName); ok {
		maxAge = min(maxAge, time.Since(at.(time.Time)))
	}
	raw, found, err := o.queries.WGServers.InterfaceRCRawRecent(ctx, ndmsName, maxAge)
	if err != nil || !found {
		return nil
	}
	var rc struct {
		Wireguard struct {
			Peer []json.RawMessage `json:"peer"`
		} `json:"wireguard"`
	}
	if json.Unmarshal(raw, &rc) != nil {
		return nil
	}
	var peers []rcPeer
	for _, peer := range rc.Wireguard.Peer {
		var p rcPeer
		if json.Unmarshal(peer, &p) == nil {
			peers = append(peers, p)
		}
	}
	return peers
}

// boundOnRouter — у пира на роутере стоит явная привязка к WAN. Пир туннеля
// один; по ключу его не ищем: правка, сменившая и ключ, спрашивает раньше, чем
// новый пир поставлен, а via в show — ещё прежнего.
func (o *OperatorNativeWG) boundOnRouter(ctx context.Context, ndmsName string) bool {
	return slices.ContainsFunc(o.readRCPeers(ctx, ndmsName), func(p rcPeer) bool { return p.Connect.Via != "" })
}

// ErrPeerLost — прежний пир снят, а новый не встал или встал без сетей.
var ErrPeerLost = errors.New("роутер не принял пира")

// ErrPeerRefused — правка полей стоящего пира отвергнута; часть их могла лечь.
var ErrPeerRefused = errors.New("роутер не принял правку пира")

// renewLimit — предел замены пира целиком: зависший RCI не должен держать замок
// туннеля по таймауту на каждый запрос. Переопределяется в тестах.
var renewLimit = 30 * time.Second

// renewCtx отвязывает замену от отмены клиентского запроса — она не должна
// оставить туннель между «пир снят» и «пир поставлен» — и ставит предел.
func renewCtx(ctx context.Context) (context.Context, context.CancelFunc) {
	return context.WithTimeout(context.WithoutCancel(ctx), renewLimit)
}

// renewPeer одним запросом снимает пиров drop, ставит пира cfg и (при connect)
// подключает его по привязке туннеля, затем — при wait — ждёт, пока NDMS отдаст
// адрес сервера ядру. Сетей и keepalive у пира ещё нет, их ставит finishPeer: и
// то и другое начинает рукопожатие, а до адреса оно уходит на 0.0.0.0, следующее
// — через 5 с (KN-1810, NDMS 5.2.2). У IPv6-сервера ждать нечего: NDMS всегда
// показывает адрес заглушки, а настоящий ставит вызывающий последним (wg set).
// Ошибка — пира на роутере может не быть.
func (o *OperatorNativeWG) renewPeer(ctx context.Context, iface query.Confirmed, stored *storage.AWGTunnel, cfg payloads.PeerConfig, drop []string, connect, wait bool) error {
	var cmds []any
	for _, key := range drop {
		cmds = append(cmds, payloads.CmdWireguardPeerNo(iface, key))
	}
	from := len(cmds)
	cmds = append(cmds, payloads.CmdWireguardPeer(iface, payloads.PeerConfig{
		PublicKey: cfg.PublicKey, Endpoint: cfg.Endpoint, PresharedKey: cfg.PresharedKey}))
	if connect {
		cmds = append(cmds, payloads.CmdWireguardPeerConnect(iface, cfg.PublicKey, stored.ISPInterface))
	}
	o.peersTouched.Store(iface.Name(), true)
	res, err := o.postIfaceBatchSaved(ctx, iface, cmds)
	// Отказ «снять» терпим: снятие отсутствующего пира NDMS отвергает, а
	// оставшийся прежний пир — не потеря нового.
	if err := peerRefusal(res, err, from, len(cmds)); err != nil {
		return err
	}
	if wait && cfg.Endpoint != "" {
		if err := o.queries.Peers.WaitEndpoint(ctx, iface, cfg.PublicKey, cfg.Endpoint); err != nil {
			// Адрес всё равно поставит NDMS: рукопожатие будет, но позже.
			o.appLog.Warn("sync-peer", iface.Name(), "адрес нового пира не дождались: "+err.Error())
		}
	}
	return nil
}

// finishPeer даёт поставленному renewPeer пиру сети и keepalive — с ними он
// начинает рукопожатие.
func (o *OperatorNativeWG) finishPeer(ctx context.Context, iface query.Confirmed, cfg payloads.PeerConfig) error {
	v6 := cfg.AllowedIPv6
	cfg.Endpoint, cfg.PresharedKey, cfg.AllowedIPv6 = "", "", nil
	cmds := []any{payloads.CmdWireguardPeer(iface, cfg)}
	// IPv6-сети — своей командой: роутер без компонента IPv6 отвергает их, и
	// отказ не должен стоить туннелю остальных.
	if len(v6) > 0 {
		cmds = append(cmds, payloads.CmdWireguardPeer(iface, payloads.PeerConfig{PublicKey: cfg.PublicKey, AllowedIPv6: v6}))
	}
	res, err := o.postIfaceBatchSaved(ctx, iface, cmds)
	if err := peerRefusal(res, err, 0, 1); err != nil {
		return fmt.Errorf("allowed-ips, keepalive: %w", err)
	}
	if len(res) > 1 {
		if msgs := command.StatusErrors(res[1]); len(msgs) > 0 {
			o.appLog.Warn("sync-peer", iface.Name(), "allowed-ips IPv6: "+strings.Join(msgs, "; "))
		}
	}
	return nil
}

// peerLost — пира на интерфейсе нет или он остался без сетей: прошлая правка
// сорвалась, сняв прежнего. Не прочитано — не потерян.
func (o *OperatorNativeWG) peerLost(ctx context.Context, ndmsName string, onRouter routerPeers, cfg payloads.PeerConfig) bool {
	if onRouter.lacks(cfg.PublicKey) {
		return true
	}
	return onRouter.known && len(cfg.AllowedIPv4) > 0 &&
		slices.ContainsFunc(o.readRCPeers(ctx, ndmsName), func(p rcPeer) bool { return p.Key == cfg.PublicKey && len(p.AllowIPs) == 0 })
}

// PeerLost — то же для туннеля, который запускать не собирались: интерфейс при
// загрузке роутера поднял сам NDMS. Чтения — снимок списка и дерево rc, общие
// на все туннели. Лечит Start.
func (o *OperatorNativeWG) PeerLost(ctx context.Context, stored *storage.AWGTunnel) bool {
	name := NewNWGNames(stored.NWGIndex).NDMSName
	raw, err := o.fetchInterfaceRCI(ctx, name, query.SnapshotRecent)
	return err == nil && o.peerLost(ctx, name, parsePeers(raw), peerConfig(stored))
}

// ensurePeer возвращает потерянного пира (peerLost). Звать до любой команды по
// ключу пира — такая команда создала бы пустого пира, без allowed-ips и PSK.
// Endpoint ставит вызывающий.
func (o *OperatorNativeWG) ensurePeer(ctx context.Context, iface query.Confirmed, stored *storage.AWGTunnel) error {
	onRouter := o.readPeers(ctx, iface)
	cfg := peerConfig(stored)
	if !o.peerLost(ctx, iface.Name(), onRouter, cfg) {
		return nil
	}
	ctx, cancel := renewCtx(ctx)
	defer cancel()
	defer o.guardPause(stored.ID)()
	if err := o.renewPeer(ctx, iface, stored, cfg, onRouter.keys, true, false); err != nil {
		return fmt.Errorf("peer: %w", err)
	}
	if err := o.finishPeer(ctx, iface, cfg); err != nil {
		return fmt.Errorf("peer: %w", err)
	}
	o.appLog.Info("sync-peer", iface.Name(), "пира на интерфейсе не было или он остался без сетей — поставлен заново")
	return nil
}

// peerRefusal — отказ элементов [from, to) батча. PostBatch смотрит только верх
// элемента, а отказ по пиру NDMS кладёт вглубь.
func peerRefusal(res []json.RawMessage, err error, from, to int) error {
	var be *transport.BatchError
	if err != nil && !errors.As(err, &be) {
		return err
	}
	var msgs []string
	for i := from; i < to && i < len(res); i++ {
		msgs = append(msgs, command.StatusErrors(res[i])...)
	}
	if len(msgs) > 0 {
		return errors.New(strings.Join(msgs, "; "))
	}
	return nil
}
