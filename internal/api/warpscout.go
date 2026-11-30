package api

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/signature"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
	"github.com/hoaxisr/awg-manager/internal/sys/httpclient"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/config"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/systemtunnel"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// ── Адаптер туннелей для автопилота ─────────────────────────────

// WarpTunnelOps реализует warpscout.TunnelOps поверх сервисов AWGM:
// kernel/nativewg — через TunnelService (Update под замком оркестратора),
// system — через NDMS RCI. Все проверки защиты собраны здесь, чтобы ни
// ручное «Подменить», ни автопилот не дотянулись до серверных и служебных
// интерфейсов (Wireguard2/AWGM, managedServers, встроенный VPN-сервер,
// Phobos, связанные прокси-клиенты).
type WarpTunnelOps struct {
	Svc      TunnelService
	Store    *storage.AWGTunnelStore
	Settings *storage.SettingsStore
	System   systemtunnel.Service
	Commands *ndmscommand.Commands
	Queries  *ndmsquery.Queries
	Tunnels  *TunnelsHandler // штатная правка туннеля (EditTunnelWith)
	// SupportsASC3 сообщает, поддерживает ли прошивка ASC 3.x (5.02.A.11+).
	SupportsASC3 func() bool
	// SupportsKernelAWG31 сообщает, поддерживает ли kernel-модуль флаги AWG 3.1.
	SupportsKernelAWG31 func() bool
	// RotateKernelPort переоткрывает эфемерный UDP-порт kernel-туннеля
	// (`awg set <iface> listen-port 0`), чтобы сбросить блокировку ТСПУ
	// по паре (IP клиента, исходный UDP-порт). В тестах подменяется.
	RotateKernelPort func(ctx context.Context, iface string) error
	// ProtonLookup определяет, принадлежит ли туннель модулю ProtonVPN.
	ProtonLookup func(mode warpscout.TargetMode, id, localPubKey, addrV4 string) (isProton bool, serverName, exitCountry string)
}

func (o *WarpTunnelOps) applyProtonMeta(ref *warpscout.TunnelRef) {
	if o == nil || o.ProtonLookup == nil || ref == nil || ref.Protected || ref.IsWarp {
		return
	}
	if ok, srv, cc := o.ProtonLookup(ref.Mode, ref.ID, ref.LocalPublicKey, ref.AddressV4); ok {
		ref.IsProton = true
		ref.ProtonServer = srv
		ref.ProtonCountry = cc
	}
}

func (o *WarpTunnelOps) supportsASC3() bool {
	return o != nil && o.SupportsASC3 != nil && o.SupportsASC3()
}

func (o *WarpTunnelOps) supportsKernelAWG31() bool {
	return o != nil && o.SupportsKernelAWG31 != nil && o.SupportsKernelAWG31()
}

func boolToInt(b bool) int {
	if b {
		return 1
	}
	return 0
}

var (
	_ warpscout.TunnelOps          = (*WarpTunnelOps)(nil)
	_ warpscout.TunnelKeyInventory = (*WarpTunnelOps)(nil)
)

// NewWarpAutopilotProvider строит легковесный провайдер карты активных
// профилей автопилота WARP для обогащения списков туннелей.
func NewWarpAutopilotProvider(ws *warpscout.Service) WarpAutopilotProvider {
	if ws == nil {
		return nil
	}
	return func() map[string]ndms.WarpAutopilotInfo {
		raw := ws.WatchedTunnels()
		if len(raw) == 0 {
			return nil
		}
		out := make(map[string]ndms.WarpAutopilotInfo, len(raw))
		for k, v := range raw {
			out[k] = ndms.WarpAutopilotInfo{
				ProfileID:   v.ProfileID,
				ProfileName: v.ProfileName,
				State:       v.State,
				Message:     v.Message,
			}
		}
		return out
	}
}

func modeOfBackend(backend string) (warpscout.TargetMode, bool) {
	switch backend {
	case "nativewg":
		return warpscout.TargetNative, true
	case "kernel", "":
		return warpscout.TargetKernel, true
	}
	return "", false
}

func managedProtectReason(t *storage.AWGTunnel) string {
	switch {
	case t.Locked:
		return "туннель защищён от изменений (замок на карточке)"
	case t.Obfuscator != nil:
		return "endpoint обфусцированного туннеля не правится"
	case strings.TrimSpace(t.WdttClientID) != "", strings.TrimSpace(t.FreeTurnClientID) != "":
		return "туннель принадлежит прокси-клиенту"
	}
	return ""
}

func (o *WarpTunnelOps) managedRef(ctx context.Context, t *storage.AWGTunnel) (warpscout.TunnelRef, bool) {
	mode, ok := modeOfBackend(t.Backend)
	if !ok {
		return warpscout.TunnelRef{}, false
	}
	pub, _ := warpscout.PublicKeyOf(t.Interface.PrivateKey)
	ref := warpscout.TunnelRef{
		Mode: mode, ID: t.ID, Name: t.Name, Endpoint: t.Peer.Endpoint,
		AddressV4:      bareIPv4(t.Interface.Address),
		LocalPublicKey: pub,
		PeerPublicKey:  t.Peer.PublicKey,
		IsWarp:         strings.TrimSpace(t.Peer.PublicKey) == warpscout.WarpPeerPublicKey,
	}
	if reason := managedProtectReason(t); reason != "" {
		ref.Protected, ref.ProtectReason = true, reason
	}
	if o.Svc != nil {
		if tw, err := o.Svc.Get(ctx, t.ID); err == nil && tw != nil {
			ref.Iface = tw.InterfaceName
			// NativeWG без живого рукопожатия переходит в StateStarting / StateBroken,
			// хотя интерфейс административно включён — для автопилота это именно
			// повод проверить и подменить мёртвый endpoint, а не «туннель выключен».
			ref.Running = tw.State == tunnel.StateRunning ||
				(t.Enabled && (tw.State == tunnel.StateStarting || tw.State == tunnel.StateBroken))
		}
	}
	o.applyProtonMeta(&ref)
	return ref, true
}

// systemProtectReason — почему системный интерфейс трогать нельзя.
func (o *WarpTunnelOps) systemProtectReason(t *ndms.SystemWireguardTunnel) string {
	if reason := o.systemForeignReason(t); reason != "" {
		return reason
	}
	for _, name := range managedNativeWGNames(o.Store) {
		if name == t.ID {
			return "туннель управляется AWGM — выберите тип native"
		}
	}
	return ""
}

// systemForeignReason — почему интерфейс чужой или служебный; записи
// управляемых туннелей не читает.
func (o *WarpTunnelOps) systemForeignReason(t *ndms.SystemWireguardTunnel) string {
	if t.Description == ndms.BuiltInVPNServerDescription {
		return "встроенный VPN-сервер Keenetic"
	}
	if t.External != "" {
		return "интерфейс стороннего установщика (" + t.External + ")"
	}
	if strings.HasPrefix(t.Description, "AWGM WDTT") {
		return "служебный интерфейс WDTT"
	}
	if o.Settings != nil {
		if o.Settings.IsServerInterface(t.ID) {
			return "интерфейс отмечен как WG-сервер"
		}
		for _, ms := range o.Settings.GetManagedServers() {
			if ms.InterfaceName == t.ID {
				return "сервер AWGM (managedServers)"
			}
		}
	}
	return ""
}

func (o *WarpTunnelOps) systemRef(t *ndms.SystemWireguardTunnel) warpscout.TunnelRef {
	ref := warpscout.TunnelRef{
		Mode: warpscout.TargetSystem, ID: t.ID, Name: t.Description, Iface: t.InterfaceName,
		AddressV4:      bareIPv4(t.Address),
		LocalPublicKey: strings.TrimSpace(t.PublicKey),
		Running:        t.Status == "up",
	}
	if ref.Name == "" {
		ref.Name = t.ID
	}
	if t.Peer != nil {
		ref.Endpoint = t.Peer.Endpoint
		ref.PeerPublicKey = t.Peer.PublicKey
		ref.IsWarp = strings.TrimSpace(t.Peer.PublicKey) == warpscout.WarpPeerPublicKey
	}
	if reason := o.systemProtectReason(t); reason != "" {
		ref.Protected, ref.ProtectReason = true, reason
	}
	o.applyProtonMeta(&ref)
	return ref
}

type parentTunnelInfo struct {
	mode        warpscout.TargetMode
	id          string
	name        string
	kernelIface string
	endpoint    string
	running     bool
}

func (o *WarpTunnelOps) populateViaInfo(ctx context.Context, refs []warpscout.TunnelRef) {
	o.populateViaInfoSeeded(ctx, refs, nil)
}

func (o *WarpTunnelOps) populateViaInfoSeeded(ctx context.Context, refs []warpscout.TunnelRef, seedVia map[string]string) {
	if len(refs) == 0 {
		return
	}
	// Сначала — у кого вообще есть привязка: это читается из записей и кэша
	// и роутер не трогает. Состояние туннелей-родителей нужно только тогда.
	viaRaw := map[string]string{}
	var managed []storage.AWGTunnel
	if o.Store != nil {
		if list, err := o.Store.List(); err == nil {
			managed = list
			for i := range list {
				if m, ok := modeOfBackend(list[i].Backend); ok {
					if via := strings.TrimSpace(list[i].ISPInterface); via != "" {
						viaRaw[string(m)+":"+list[i].ID] = via
					}
				}
			}
		}
	}
	var sys []ndms.SystemWireguardTunnel
	if o.System != nil {
		if list, err := o.System.List(ctx); err == nil {
			sys = list
			for i := range list {
				if list[i].Peer != nil && strings.TrimSpace(list[i].Peer.Via) != "" {
					viaRaw[string(warpscout.TargetSystem)+":"+list[i].ID] = strings.TrimSpace(list[i].Peer.Via)
				}
			}
		}
	}
	for k, v := range seedVia {
		if v := strings.TrimSpace(v); v != "" {
			viaRaw[k] = v
		}
	}
	bound := false
	// Состояние, уже собранное вызывающим (List собирает его для каждого
	// туннеля), повторно у роутера не спрашиваем.
	known := map[string]*warpscout.TunnelRef{}
	for i := range refs {
		k := string(refs[i].Mode) + ":" + refs[i].ID
		known[k] = &refs[i]
		if viaRaw[k] != "" {
			bound = true
		}
	}
	if !bound {
		return
	}

	byKey := map[string]parentTunnelInfo{}
	for i := range managed {
		t := &managed[i]
		m, ok := modeOfBackend(t.Backend)
		if !ok {
			continue
		}
		var kIface string
		var running bool
		if r := known[string(m)+":"+t.ID]; r != nil {
			kIface, running = r.Iface, r.Running
		} else if o.Svc != nil {
			if tw, err := o.Svc.Get(ctx, t.ID); err == nil && tw != nil {
				kIface = tw.InterfaceName
				running = tw.State == tunnel.StateRunning ||
					(t.Enabled && (tw.State == tunnel.StateStarting || tw.State == tunnel.StateBroken))
			}
		}
		if kIface == "" {
			if m == warpscout.TargetNative && t.NWGIndex >= 0 {
				kIface = fmt.Sprintf("nwg%d", t.NWGIndex)
			} else if m == warpscout.TargetKernel {
				kIface = tunnel.NewNames(t.ID).IfaceName
			}
		}
		info := parentTunnelInfo{
			mode: m, id: t.ID, name: t.Name,
			kernelIface: kIface, endpoint: t.Peer.Endpoint, running: running,
		}
		byKey["tunnel:"+t.ID] = info
		if m == warpscout.TargetNative && t.NWGIndex >= 0 {
			byKey[fmt.Sprintf("Wireguard%d", t.NWGIndex)] = info
		} else if m == warpscout.TargetKernel {
			byKey[tunnel.NewNames(t.ID).NDMSName] = info
		}
		if kIface != "" {
			byKey[kIface] = info
		}
	}
	for i := range sys {
		s := &sys[i]
		if _, exists := byKey[s.ID]; exists || o.systemProtectReason(s) != "" {
			continue
		}
		name := s.Description
		if name == "" {
			name = s.ID
		}
		ep := ""
		if s.Peer != nil {
			ep = s.Peer.Endpoint
		}
		info := parentTunnelInfo{
			mode: warpscout.TargetSystem, id: s.ID, name: name,
			kernelIface: s.InterfaceName, endpoint: ep, running: s.Status == "up",
		}
		byKey[s.ID] = info
		if s.InterfaceName != "" {
			byKey[s.InterfaceName] = info
		}
	}

	for i := range refs {
		viaKey := viaRaw[string(refs[i].Mode)+":"+refs[i].ID]
		if viaKey == "" {
			continue
		}
		p, ok := byKey[viaKey]
		if !ok || (p.mode == refs[i].Mode && p.id == refs[i].ID) {
			continue
		}
		refs[i].ViaMode = p.mode
		refs[i].ViaTunnelID = p.id
		refs[i].ViaIface = p.kernelIface
		refs[i].ViaLabel = p.name
		refs[i].ViaEndpoint = p.endpoint
		refs[i].ViaRunning = p.running
	}
}

// List — туннели для выбора цели (управляемые и незащищённые системные
// WG-клиенты). При сбое RCI управляемые туннели из Store всё равно доступны.
func (o *WarpTunnelOps) List(ctx context.Context) ([]warpscout.TunnelRef, error) {
	out := []warpscout.TunnelRef{}
	if o.Store != nil {
		list, err := o.Store.List()
		if err != nil {
			return nil, err
		}
		for i := range list {
			if ref, ok := o.managedRef(ctx, &list[i]); ok {
				out = append(out, ref)
			}
		}
	}
	if o.System != nil {
		if sys, err := o.System.List(ctx); err == nil {
			for i := range sys {
				ref := o.systemRef(&sys[i])
				if ref.Protected {
					continue
				}
				out = append(out, ref)
			}
		}
	}
	o.populateViaInfo(ctx, out)
	return out, nil
}

// ListKeys возвращает облегчённый список всех туннелей (включая защищённые
// системные вроде External != "") для проверки занятости ключей без опроса
// Svc.Get и populateViaInfo. При сбое Store.List или System.List возвращает ошибку.
func (o *WarpTunnelOps) ListKeys(ctx context.Context) ([]warpscout.TunnelKeyRef, error) {
	out := []warpscout.TunnelKeyRef{}
	managedNative := map[string]bool{}
	if o.Store != nil {
		list, err := o.Store.List()
		if err != nil {
			return nil, err
		}
		for i := range list {
			mode, ok := modeOfBackend(list[i].Backend)
			if !ok {
				continue
			}
			pub, _ := warpscout.PublicKeyOf(list[i].Interface.PrivateKey)
			out = append(out, warpscout.TunnelKeyRef{
				Mode:           mode,
				ID:             list[i].ID,
				Name:           list[i].Name,
				LocalPublicKey: pub,
			})
			if mode == warpscout.TargetNative && list[i].NWGIndex >= 0 {
				managedNative[fmt.Sprintf("Wireguard%d", list[i].NWGIndex)] = true
			}
		}
	}
	if o.System != nil {
		sys, err := o.System.List(ctx)
		if err != nil {
			return nil, fmt.Errorf("список системных туннелей: %w", err)
		}
		for i := range sys {
			if managedNative[sys[i].ID] {
				continue
			}
			name := strings.TrimSpace(sys[i].Description)
			if name == "" {
				name = sys[i].ID
			}
			out = append(out, warpscout.TunnelKeyRef{
				Mode:           warpscout.TargetSystem,
				ID:             sys[i].ID,
				Name:           name,
				LocalPublicKey: strings.TrimSpace(sys[i].PublicKey),
				Protected:      o.systemForeignReason(&sys[i]) != "",
			})
		}
	}
	return out, nil
}

// bareIPv4 вытаскивает первый IPv4-хост (без /маски и без IPv6) из строки адресов интерфейса.
func bareIPv4(raw string) string {
	for _, part := range strings.FieldsFunc(raw, func(r rune) bool {
		return r == ',' || r == ' ' || r == '\t' || r == ';'
	}) {
		host := strings.TrimSpace(strings.SplitN(part, "/", 2)[0])
		if ip := net.ParseIP(host); ip != nil && ip.To4() != nil {
			return ip.To4().String()
		}
	}
	return ""
}

// UsedIPv4 возвращает отсортированный список IPv4-адресов, уже занятых на роутере
// (все туннели AWGM, все системные WG-интерфейсы включая серверные, а также
// активные сетевые интерфейсы ядра). Нужен UI для предупреждения о конфликте
// ещё до создания WARP-туннеля.
func (o *WarpTunnelOps) UsedIPv4(ctx context.Context) []string {
	seen := map[string]bool{}
	addRaw := func(raw string) {
		if ip := bareIPv4(raw); ip != "" {
			seen[ip] = true
		}
	}
	if o.Store != nil {
		if list, err := o.Store.List(); err == nil {
			for i := range list {
				addRaw(list[i].Interface.Address)
			}
		}
	}
	if o.System != nil {
		if sys, err := o.System.List(ctx); err == nil {
			for i := range sys {
				addRaw(sys[i].Address)
			}
		}
	}
	if addrs, err := net.InterfaceAddrs(); err == nil {
		for _, a := range addrs {
			ipNet, ok := a.(*net.IPNet)
			if !ok || ipNet.IP == nil || ipNet.IP.IsLoopback() || ipNet.IP.IsUnspecified() {
				continue
			}
			if ip4 := ipNet.IP.To4(); ip4 != nil {
				seen[ip4.String()] = true
			}
		}
	}
	out := make([]string, 0, len(seen))
	for ip := range seen {
		out = append(out, ip)
	}
	sort.Strings(out)
	return out
}

// Get — один туннель.
func (o *WarpTunnelOps) Get(ctx context.Context, mode warpscout.TargetMode, id string) (*warpscout.TunnelRef, error) {
	switch mode {
	case warpscout.TargetKernel, warpscout.TargetNative:
		if o.Store == nil {
			return nil, errors.New("хранилище туннелей недоступно")
		}
		t, err := o.Store.Get(id)
		if err != nil {
			return nil, fmt.Errorf("туннель %s не найден", id)
		}
		ref, ok := o.managedRef(ctx, t)
		if !ok || ref.Mode != mode {
			return nil, fmt.Errorf("туннель %s не типа %s", id, mode)
		}
		slice := []warpscout.TunnelRef{ref}
		// Сторож зовёт Get на каждой проверке; populateViaInfo опрашивает
		// состояние ВСЕХ туннелей, поэтому без привязки его не зовём.
		if strings.TrimSpace(t.ISPInterface) != "" {
			o.populateViaInfo(ctx, slice)
		}
		return &slice[0], nil
	case warpscout.TargetSystem:
		if o.System == nil {
			return nil, errors.New("системные туннели недоступны")
		}
		if !isValidWireguardName(id) {
			return nil, fmt.Errorf("некорректное имя интерфейса %q", id)
		}
		t, err := o.System.Get(ctx, id)
		if err != nil || t == nil {
			return nil, fmt.Errorf("системный туннель %s не найден", id)
		}
		slice := []warpscout.TunnelRef{o.systemRef(t)}
		viaName := ""
		if t.Peer != nil {
			viaName = strings.TrimSpace(t.Peer.Via)
		} else if o.Queries != nil && o.Queries.Interfaces != nil && o.Queries.WGServers != nil {
			// Остановленный системный интерфейс в NDMS не отдаёт runtime-блок wireguard:
			// восстанавливаем ключ, endpoint и connect via единственного пира из running-config.
			if iface, _, present, cerr := o.Queries.Interfaces.Confirm(ctx, t.ID); cerr == nil && present {
				if rcPeers, perr := o.Queries.WGServers.PeersRC(ctx, iface); perr == nil && len(rcPeers) == 1 {
					if slice[0].PeerPublicKey == "" {
						slice[0].PeerPublicKey = strings.TrimSpace(rcPeers[0].PublicKey)
					}
					if slice[0].Endpoint == "" {
						slice[0].Endpoint = strings.TrimSpace(rcPeers[0].Endpoint)
					}
					if slice[0].PeerPublicKey == warpscout.WarpPeerPublicKey {
						slice[0].IsWarp = true
						slice[0].IsProton = false
						slice[0].ProtonServer = ""
						slice[0].ProtonCountry = ""
					}
					viaName = strings.TrimSpace(rcPeers[0].Via)
				}
			}
		}
		if viaName != "" {
			seedVia := map[string]string{
				string(warpscout.TargetSystem) + ":" + t.ID: viaName,
			}
			o.populateViaInfoSeeded(ctx, slice, seedVia)
		}
		return &slice[0], nil
	}
	return nil, fmt.Errorf("неизвестный тип туннеля %q", mode)
}

// ReadProtonSecrets читает актуальные клиентские секреты управляемого туннеля
// из стора, чтобы автопилот мог безопасно откатывать смену ключей/PSK/DNS после удаления .conf.
func (o *WarpTunnelOps) ReadProtonSecrets(_ context.Context, mode warpscout.TargetMode, id string) (warpscout.ProtonTunnelSecrets, bool) {
	if o == nil || o.Store == nil || (mode != warpscout.TargetKernel && mode != warpscout.TargetNative) {
		return warpscout.ProtonTunnelSecrets{}, false
	}
	t, err := o.Store.Get(id)
	if err != nil || t == nil || strings.TrimSpace(t.Interface.PrivateKey) == "" {
		return warpscout.ProtonTunnelSecrets{}, false
	}
	ka, _ := strconv.Atoi(strings.TrimSpace(string(t.Peer.PersistentKeepalive)))
	return warpscout.ProtonTunnelSecrets{
		PrivateKey:   t.Interface.PrivateKey,
		PresharedKey: t.Peer.PresharedKey,
		AddressV4:    t.Interface.Address,
		DNSV4:        t.Interface.DNS,
		Keepalive:    ka,
	}, true
}

func (o *WarpTunnelOps) resolveOuterNDMS(ctx context.Context, viaMode warpscout.TargetMode, viaID string) (ndmsName, label string, err error) {
	ref, err := o.Get(ctx, viaMode, viaID)
	if err != nil {
		return "", "", err
	}
	if ref.Protected {
		return "", "", fmt.Errorf("%w: %s", warpscout.ErrProtected, ref.ProtectReason)
	}
	if !ref.IsWarp {
		return "", "", warpscout.ErrNotWarp
	}
	switch viaMode {
	case warpscout.TargetSystem:
		return viaID, ref.Name, nil
	case warpscout.TargetNative:
		if o.Store == nil {
			return "", "", errors.New("хранилище туннелей недоступно")
		}
		st, err := o.Store.Get(viaID)
		if err != nil {
			return "", "", fmt.Errorf("внешний туннель %s не найден", viaID)
		}
		if st.NWGIndex < 0 {
			return "", "", fmt.Errorf("у внешнего туннеля %s не назначен интерфейс Wireguard", st.Name)
		}
		return fmt.Sprintf("Wireguard%d", st.NWGIndex), st.Name, nil
	case warpscout.TargetKernel:
		return tunnel.NewNames(viaID).NDMSName, ref.Name, nil
	default:
		return "", "", fmt.Errorf("неизвестный тип внешнего туннеля %q", viaMode)
	}
}

func extractPeerPublicKey(conf string) string {
	inPeer := false
	for _, line := range strings.Split(conf, "\n") {
		s := strings.TrimSpace(line)
		if s == "" || strings.HasPrefix(s, "#") || strings.HasPrefix(s, ";") {
			continue
		}
		if strings.HasPrefix(s, "[") && strings.HasSuffix(s, "]") {
			inPeer = strings.EqualFold(strings.TrimSpace(s[1:len(s)-1]), "peer")
			continue
		}
		if !inPeer {
			continue
		}
		if k, v, ok := strings.Cut(s, "="); ok && strings.EqualFold(strings.TrimSpace(k), "PublicKey") {
			return strings.TrimSpace(v)
		}
	}
	return warpscout.WarpPeerPublicKey
}

// bindManagedVia привязывает только что импортированный NativeWG-туннель к
// внешнему: запись (ISPInterface) и `connect via` у пира в NDMS.
func (o *WarpTunnelOps) bindManagedVia(ctx context.Context, id, outerNDMS, outerLabel string) error {
	if o.Store == nil || o.Commands == nil || o.Commands.Wireguard == nil || o.Queries == nil || o.Queries.Interfaces == nil {
		return errors.New("NDMS недоступен")
	}
	if err := o.Store.Update(id, func(t *storage.AWGTunnel) error {
		t.ISPInterface = outerNDMS
		t.ISPInterfaceLabel = "Через " + outerLabel
		return nil
	}); err != nil {
		return fmt.Errorf("сохранить маршрут внешнего туннеля: %w", err)
	}
	created, err := o.Store.Get(id)
	if err != nil {
		return err
	}
	if created.NWGIndex < 0 {
		return errors.New("туннелю не назначен интерфейс Wireguard")
	}
	ndmsName := fmt.Sprintf("Wireguard%d", created.NWGIndex)
	iface, _, present, err := o.Queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil {
		return err
	}
	if !present {
		return fmt.Errorf("интерфейс %s не найден на роутере", ndmsName)
	}
	return o.Commands.Wireguard.SetPeerConnectVia(ctx, iface, created.Peer.PublicKey, outerNDMS)
}

// Create — новый туннель из .conf (в т.ч. каскадный WARP-in-WARP при opts.ViaID != "").
func (o *WarpTunnelOps) Create(ctx context.Context, mode warpscout.TargetMode, name, conf string, opts warpscout.CreateOptions) (*warpscout.TunnelRef, error) {
	var outerNDMS, outerLabel string
	if strings.TrimSpace(opts.ViaID) != "" {
		if mode == warpscout.TargetKernel {
			return nil, fmt.Errorf("%w: для WARP-in-WARP выберите тип Native WG или Системный", warpscout.ErrInvalidInput)
		}
		var err error
		outerNDMS, outerLabel, err = o.resolveOuterNDMS(ctx, opts.ViaMode, strings.TrimSpace(opts.ViaID))
		if err != nil {
			return nil, err
		}
	}
	switch mode {
	case warpscout.TargetKernel, warpscout.TargetNative:
		if o.Svc == nil {
			return nil, errors.New("сервис туннелей недоступен")
		}
		backend := "kernel"
		if mode == warpscout.TargetNative {
			backend = "nativewg"
		}
		tw, err := o.Svc.Import(ctx, conf, name, backend, service.ImportLink{})
		if err != nil {
			return nil, err
		}
		if outerNDMS != "" {
			// Без привязки к внешнему туннелю это был бы обычный WARP под
			// именем каскадного, поэтому сбой привязки отменяет создание.
			if err := o.bindManagedVia(ctx, tw.ID, outerNDMS, outerLabel); err != nil {
				if derr := o.Svc.Delete(ctx, tw.ID); derr != nil {
					o.warn(name, "Туннель не привязан к внешнему и не удалён: "+derr.Error())
				}
				return nil, fmt.Errorf("настроить маршрут через %s: %w", outerNDMS, err)
			}
		}
		if err := o.Svc.Start(ctx, tw.ID); err != nil {
			// Туннель заведён — отказ старта не отменяет импорт.
			o.warn(name, "Туннель создан, но не запущен: "+err.Error())
		}
		if o.Tunnels != nil {
			o.Tunnels.publishTunnelList(ctx)
		}
		return o.Get(ctx, mode, tw.ID)
	case warpscout.TargetSystem:
		if o.Commands == nil || o.Commands.Wireguard == nil {
			return nil, errors.New("NDMS недоступен")
		}
		res, err := o.Commands.Wireguard.ImportWireguardConfig(ctx, []byte(conf), sanitizeConfName(name)+".conf")
		if err != nil {
			return nil, err
		}
		if o.Commands.Interfaces != nil && name != "" {
			if err := o.Commands.Interfaces.SetDescription(ctx, res.Created, name); err != nil {
				o.warn(name, "Туннель создан, но описание не задано: "+err.Error())
			}
		}
		if outerNDMS != "" {
			peerKey := extractPeerPublicKey(conf)
			if err := o.Commands.Wireguard.SetPeerConnectVia(ctx, res.Created, peerKey, outerNDMS); err != nil {
				// Интерфейс уже создан импортом; оставленный, он копился бы
				// на роутере с каждым повтором.
				if o.Commands.Interfaces == nil {
					o.warn(name, "Интерфейс "+res.Created.Name()+" не привязан к внешнему туннелю и не удалён")
				} else if derr := o.Commands.Interfaces.DeleteOpkgTun(ctx, res.Created); derr != nil {
					o.warn(name, "Интерфейс "+res.Created.Name()+" не привязан к внешнему туннелю и не удалён: "+derr.Error())
				}
				return nil, fmt.Errorf("настроить маршрут через %s: %w", outerNDMS, err)
			}
		}
		if o.Commands.Interfaces != nil {
			if err := o.Commands.Interfaces.InterfaceUp(ctx, res.Created); err != nil {
				o.warn(name, "Туннель создан, но не включён: "+err.Error())
			}
		}
		// Даём NDMS поднять интерфейс, чтобы ответ уже нёс его состояние.
		time.Sleep(500 * time.Millisecond)
		return o.Get(ctx, mode, res.Created.Name())
	}
	return nil, fmt.Errorf("неизвестный тип туннеля %q", mode)
}

// ObfuscationSources возвращает список существующих AWG-туннелей роутера,
// из которых можно скопировать Jc/Jmin/Jmax и I1..I5 для скана или нового WARP.
func (o *WarpTunnelOps) ObfuscationSources(ctx context.Context) []warpscout.ObfuscationSource {
	var out []warpscout.ObfuscationSource
	sanitizeAWG := func(jc, jmin, jmax int, i1, i2, i3, i4, i5, contentPadding string, timingJitter, randomTrailers, disableCookies bool) (warpscout.AWGParams, bool) {
		p := warpscout.AWGParams{
			Jc:             jc,
			Jmin:           jmin,
			Jmax:           jmax,
			TimingJitter:   timingJitter,
			RandomTrailers: randomTrailers,
			DisableCookies: disableCookies,
		}
		if p.Jc < 0 {
			p.Jc = 0
		}
		if p.Jc > 128 {
			p.Jc = 128
		}
		if p.Jmin < 0 {
			p.Jmin = 0
		}
		if p.Jmax < p.Jmin {
			p.Jmax = p.Jmin
		}
		if p.Jmax > 1280 {
			p.Jmax = 1280
		}
		var hasSig bool
		vals := []string{i1, i2, i3, i4, i5}
		dst := []*string{&p.I1, &p.I2, &p.I3, &p.I4, &p.I5}
		for idx, raw := range vals {
			s := strings.TrimSpace(raw)
			if s == "" {
				continue
			}
			if _, err := warpscout.CPSToRaw(s); err == nil {
				*dst[idx] = s
				hasSig = true
			}
		}
		if cp, err := warpscout.NormalizeContentPadding(contentPadding); err == nil {
			p.ContentPadding = cp
		}
		if p.Jc == 0 && !hasSig && p.ContentPadding == "" && !p.TimingJitter && !p.RandomTrailers && !p.DisableCookies {
			return p, false
		}
		if hasSig {
			p.SignatureProfile = warpscout.SignatureCustom
		} else {
			p.SignatureProfile = "none"
		}
		return p, true
	}

	if o.Store != nil {
		if list, err := o.Store.List(); err == nil {
			for i := range list {
				t := &list[i]
				if t.Obfuscator != nil || strings.TrimSpace(t.WdttClientID) != "" ||
					strings.TrimSpace(t.FreeTurnClientID) != "" {
					continue
				}
				hasJitter := strings.TrimSpace(t.Interface.RekeyAfterTime) != "" ||
					strings.TrimSpace(t.Interface.RekeyTimeout) != "" ||
					strings.TrimSpace(t.Interface.RejectAfterTime) != "" ||
					strings.TrimSpace(t.Interface.KeepaliveTimeout) != "" ||
					strings.TrimSpace(t.Interface.MaxHandshakeAttempts) != ""
				awg, ok := sanitizeAWG(t.Interface.Jc, t.Interface.Jmin, t.Interface.Jmax,
					t.Interface.I1, t.Interface.I2, t.Interface.I3, t.Interface.I4, t.Interface.I5,
					t.Interface.ContentPaddingAddition, hasJitter, t.Interface.RandomTrailers, t.Interface.DisableCookies)
				if !ok {
					continue
				}
				mode, mok := modeOfBackend(t.Backend)
				if !mok {
					continue
				}
				iface := ""
				running := false
				if o.Svc != nil {
					if tw, err := o.Svc.Get(ctx, t.ID); err == nil && tw != nil {
						iface = tw.InterfaceName
						running = tw.State == tunnel.StateRunning
					}
				}
				out = append(out, warpscout.ObfuscationSource{
					ID:      t.ID,
					Name:    t.Name,
					Iface:   iface,
					Mode:    mode,
					Running: running,
					IsWarp:  strings.TrimSpace(t.Peer.PublicKey) == warpscout.WarpPeerPublicKey,
					AWG:     awg,
				})
			}
		}
	}

	if o.System != nil {
		if sys, err := o.System.List(ctx); err == nil {
			for i := range sys {
				s := &sys[i]
				if o.systemProtectReason(s) != "" {
					continue
				}
				raw, gerr := o.System.GetASCParams(ctx, s.ID)
				if gerr != nil || len(raw) == 0 {
					continue
				}
				var asc ndms.ASCParamsAWG3
				if json.Unmarshal(raw, &asc) != nil {
					continue
				}
				hasJitter := asc.RekeyAfterTimeStart != 0 || asc.RekeyAfterTimeEnd != 0 ||
					asc.RekeyTimeoutStart != 0 || asc.RekeyTimeoutEnd != 0 ||
					asc.RejectAfterTimeStart != 0 || asc.RejectAfterTimeEnd != 0 ||
					asc.KeepaliveTimeoutStart != 0 || asc.KeepaliveTimeoutEnd != 0 ||
					asc.MaxHandshakeAttemptsStart != 0 || asc.MaxHandshakeAttemptsEnd != 0
				awg, ok := sanitizeAWG(asc.Jc, asc.Jmin, asc.Jmax, asc.I1, asc.I2, asc.I3, asc.I4, asc.I5,
					formatASCPadding(asc.ContentPaddingStart, asc.ContentPaddingEnd), hasJitter, asc.RandomTrailers != 0, asc.DisableCookies != 0)
				if !ok {
					continue
				}
				name := s.Description
				if name == "" {
					name = s.ID
				}
				out = append(out, warpscout.ObfuscationSource{
					ID:      s.ID,
					Name:    name,
					Iface:   s.InterfaceName,
					Mode:    warpscout.TargetSystem,
					Running: s.Status == "up",
					IsWarp:  s.Peer != nil && strings.TrimSpace(s.Peer.PublicKey) == warpscout.WarpPeerPublicKey,
					AWG:     awg,
				})
			}
		}
	}

	sort.SliceStable(out, func(i, j int) bool {
		if out[i].Running != out[j].Running {
			return out[i].Running
		}
		if out[i].IsWarp != out[j].IsWarp {
			return !out[i].IsWarp
		}
		return out[i].Name < out[j].Name
	})
	return out
}

func (o *WarpTunnelOps) warn(target, msg string) {
	if o.Tunnels != nil {
		o.Tunnels.log.Warn("warpscout", target, msg)
	}
}

func sanitizeConfName(name string) string {
	var b strings.Builder
	for _, r := range name {
		if r < 128 && (r == '-' || r == '_' || (r >= '0' && r <= '9') || (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z')) {
			b.WriteRune(r)
		}
	}
	if b.Len() == 0 {
		return "warp"
	}
	return b.String()
}

// SwapEndpoint — горячая подмена endpoint; при заданном opts.Protocol также
// синхронизирует обфускацию туннеля и при её изменении перезапускает активный туннель.
func (o *WarpTunnelOps) SwapEndpoint(ctx context.Context, mode warpscout.TargetMode, id, endpoint string, opts warpscout.SwapOptions) error {
	ref, err := o.Get(ctx, mode, id)
	if err != nil {
		return err
	}
	if ref.Protected {
		return fmt.Errorf("%w: %s", warpscout.ErrProtected, ref.ProtectReason)
	}
	if opts.VerifyMode == warpscout.VerifyModeProton {
		if !ref.IsProton {
			return warpscout.ErrNotProton
		}
	} else if !ref.IsWarp {
		return warpscout.ErrNotWarp
	}
	switch mode {
	case warpscout.TargetKernel, warpscout.TargetNative:
		return o.swapManaged(ctx, id, endpoint, opts)
	case warpscout.TargetSystem:
		return o.swapSystem(ctx, id, ref, endpoint, opts)
	}
	return fmt.Errorf("неизвестный тип туннеля %q", mode)
}

// Rename переименовывает туннель WARP/Proton (карточку и описание интерфейса в NDMS)
// без пересоздания или рестарта живого соединения.
func (o *WarpTunnelOps) Rename(ctx context.Context, mode warpscout.TargetMode, id, name string) error {
	name = strings.TrimSpace(name)
	if err := tunnel.ValidateName(name); err != nil {
		return err
	}
	ref, err := o.Get(ctx, mode, id)
	if err != nil {
		return err
	}
	if ref.Protected {
		return fmt.Errorf("%w: %s", warpscout.ErrProtected, ref.ProtectReason)
	}
	if !ref.IsWarp && !ref.IsProton {
		return warpscout.ErrNotWarp
	}
	if ref.Name == name {
		return nil
	}
	switch mode {
	case warpscout.TargetKernel, warpscout.TargetNative:
		if o.Tunnels == nil {
			return errors.New("сервис туннелей недоступен")
		}
		_, err := o.Tunnels.EditTunnelWith(ctx, id, func(cur storage.AWGTunnel) (storage.AWGTunnel, error) {
			if cur.Name == name {
				return storage.AWGTunnel{}, nil
			}
			return storage.AWGTunnel{Name: name}, nil
		})
		return err
	case warpscout.TargetSystem:
		if o.Commands == nil || o.Commands.Interfaces == nil || o.Queries == nil || o.Queries.Interfaces == nil {
			return errors.New("NDMS недоступен")
		}
		iface, _, present, err := o.Queries.Interfaces.Confirm(ctx, id)
		if err != nil {
			return err
		}
		if !present {
			return fmt.Errorf("интерфейс %s не найден в NDMS", id)
		}
		if err := o.Commands.Interfaces.SetDescription(ctx, iface, name); err != nil {
			return err
		}
		if o.Tunnels != nil {
			o.Tunnels.publishTunnelList(ctx)
		}
		return nil
	}
	return fmt.Errorf("неизвестный тип туннеля %q", mode)
}

func desiredWarpObfuscation(base storage.AWGObfuscation, opts warpscout.SwapOptions, allowAWG3, allowAWG31 bool) storage.AWGObfuscation {
	if opts.Protocol == "" {
		return base
	}
	if opts.Protocol == warpscout.ProtocolWG {
		return storage.AWGObfuscation{}
	}
	out := storage.AWGObfuscation{
		Jc:   opts.AWG.Jc,
		Jmin: opts.AWG.Jmin,
		Jmax: opts.AWG.Jmax,
		S1:   0, S2: 0, S3: 0, S4: 0,
		H1: "1", H2: "2", H3: "3", H4: "4",
		I1: strings.TrimSpace(opts.AWG.I1),
		I2: strings.TrimSpace(opts.AWG.I2),
		I3: strings.TrimSpace(opts.AWG.I3),
		I4: strings.TrimSpace(opts.AWG.I4),
		I5: strings.TrimSpace(opts.AWG.I5),
	}
	if allowAWG3 {
		if cp, err := warpscout.NormalizeContentPadding(opts.AWG.ContentPadding); err == nil && cp != "" {
			out.ContentPaddingAddition = cp
		}
		if opts.AWG.TimingJitter {
			out.RekeyAfterTime = warpscout.WarpRekeyAfterTime
			out.RekeyTimeout = warpscout.WarpRekeyTimeout
			out.RejectAfterTime = warpscout.WarpRejectAfterTime
			out.KeepaliveTimeout = warpscout.WarpKeepaliveTimeout
			out.MaxHandshakeAttempts = warpscout.WarpMaxHandshakeAttempts
		}
	}
	if allowAWG31 {
		out.RandomTrailers = opts.AWG.RandomTrailers
		out.DisableCookies = opts.AWG.DisableCookies
	}
	return out
}

func formatASCPadding(start, end int) string {
	if start <= 0 && end <= 0 {
		return ""
	}
	if end < start {
		end = start
	}
	if start == end {
		return strconv.Itoa(start)
	}
	return fmt.Sprintf("%d-%d", start, end)
}

func parseU16Pair(spec string) (int, int) {
	norm, err := warpscout.NormalizeContentPadding(spec)
	if err != nil || norm == "" {
		return 0, 0
	}
	loStr, hiStr, isRange := strings.Cut(norm, "-")
	lo, _ := strconv.Atoi(loStr)
	if !isRange {
		return lo, lo
	}
	hi, _ := strconv.Atoi(hiStr)
	return lo, hi
}

func encodeASCJSON(v any) (json.RawMessage, error) {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(v); err != nil {
		return nil, fmt.Errorf("кодирование ASC параметров: %w", err)
	}
	return json.RawMessage(bytes.TrimSpace(buf.Bytes())), nil
}

// swapManaged — штатная правка карточки (TunnelsHandler.EditTunnelWith):
// она проверяет замок и параметры, применяет diff к живому интерфейсу под
// замком оркестратора, пишет запись транзакцией стора и публикует список.
//
// Три тонкости живого переключения:
//  1. `awg setconf` не трогает `listen-port`, если поле опущено в .conf, и
//     kernel-туннель продолжает слать рукопожатия со старого UDP-порта. Если
//     фильтр на маршруте заблокировал поток по `(src_ip, sport)`, все новые
//     endpoint'ы будут терять пакеты, пока не сменится исходный порт (`listen-port 0`).
//  2. Kernel-туннель без линка (`StateStarting` / `StateBroken`) правка в
//     живой интерфейс не синхронизирует (`shouldSyncRuntime`: только Running),
//     поэтому такой включённый туннель перезапускается. NativeWG при смене
//     только endpoint синхронизируется самой правкой — перезапуск ему не нужен.
//  3. При изменении параметров обфускации AWG (или переходе на штатный WG)
//     активный туннель (`kernel` или `nativewg`) перезапускается через `svc.Restart`,
//     чтобы новые параметры ASC / kmod и свежая сессия вступили в силу целиком.
func (o *WarpTunnelOps) swapManaged(ctx context.Context, id, endpoint string, opts warpscout.SwapOptions) error {
	if o.Svc == nil || o.Store == nil || o.Tunnels == nil {
		return errors.New("сервис туннелей недоступен")
	}
	existing, err := o.Store.Get(id)
	if err != nil {
		return fmt.Errorf("туннель %s не найден", id)
	}
	if opts.Protocol == warpscout.ProtocolWG && existing.Backend == "nativewg" {
		return fmt.Errorf("%w: тип Native WG требует протокол AmneziaWG — выберите протокол AmneziaWG или тип «Системный»", warpscout.ErrInvalidInput)
	}
	tw, _ := o.Svc.Get(ctx, id)
	desiredKAFor := func(curKA storage.Keepalive, backend string) storage.Keepalive {
		isKernelJitter := backend != "nativewg" && opts.Protocol == warpscout.ProtocolAWG && opts.AWG.TimingJitter
		if opts.Keepalive > 0 && !isKernelJitter {
			return storage.Keepalive(strconv.Itoa(opts.Keepalive))
		}
		if backend != "nativewg" && opts.Protocol != "" {
			if opts.Protocol == warpscout.ProtocolWG {
				return "25"
			}
			if opts.AWG.TimingJitter {
				return storage.Keepalive(warpscout.WarpJitterKeepalive)
			}
			if curKA == storage.Keepalive(warpscout.WarpJitterKeepalive) {
				return "25"
			}
		}
		return curKA
	}
	allowAWG3 := existing.Backend != "nativewg" || o.supportsASC3()
	allowAWG31 := (existing.Backend != "nativewg" && o.supportsKernelAWG31()) || (existing.Backend == "nativewg" && o.supportsASC3())
	desiredObf := desiredWarpObfuscation(existing.Interface.AWGObfuscation, opts, allowAWG3, allowAWG31)
	desiredKA := desiredKAFor(existing.Peer.PersistentKeepalive, existing.Backend)
	desiredPubKey := existing.Peer.PublicKey
	if pk := strings.TrimSpace(opts.PeerPublicKey); pk != "" {
		desiredPubKey = pk
	}
	desiredPSK := existing.Peer.PresharedKey
	if opts.SetPresharedKey {
		desiredPSK = strings.TrimSpace(opts.PresharedKey)
	}
	desiredPrivKey := existing.Interface.PrivateKey
	if pk := strings.TrimSpace(opts.PrivateKey); pk != "" {
		desiredPrivKey = pk
	}
	desiredAddr := existing.Interface.Address
	if addr := strings.TrimSpace(opts.AddressV4); addr != "" {
		if !strings.Contains(addr, "/") {
			addr += "/32"
		}
		desiredAddr = addr
	}
	desiredDNS := existing.Interface.DNS
	if opts.SetDNS {
		desiredDNS = strings.TrimSpace(opts.DNSV4)
	}
	peerKeyChanged := existing.Peer.PublicKey != desiredPubKey
	identityChanged := existing.Peer.PresharedKey != desiredPSK ||
		existing.Interface.PrivateKey != desiredPrivKey ||
		existing.Interface.Address != desiredAddr ||
		existing.Interface.DNS != desiredDNS
	epChanged := existing.Peer.Endpoint != endpoint || peerKeyChanged || identityChanged
	obfChanged := existing.Interface.AWGObfuscation != desiredObf
	kaChanged := existing.Peer.PersistentKeepalive != desiredKA
	cfgChanged := obfChanged || kaChanged
	kernelAddrSwap := existing.Backend != "nativewg" && desiredAddr != existing.Interface.Address
	clearingPSK := opts.SetPresharedKey && desiredPSK == "" && existing.Peer.PresharedKey != ""
	wasActive := tw != nil && (tw.State == tunnel.StateRunning || tw.State == tunnel.StateStarting || tw.State == tunnel.StateBroken)

	if epChanged || cfgChanged {
		if kernelAddrSwap {
			merged := *existing
			merged.Peer.AllowedIPs = append([]string(nil), existing.Peer.AllowedIPs...)
			merged.Peer.Endpoint = endpoint
			merged.Peer.PublicKey = desiredPubKey
			merged.Peer.PresharedKey = desiredPSK
			merged.Peer.PersistentKeepalive = desiredKA
			merged.Interface.PrivateKey = desiredPrivKey
			merged.Interface.Address = desiredAddr
			merged.Interface.DNS = desiredDNS
			merged.Interface.AWGObfuscation = desiredObf
			if wasActive {
				if err := o.Svc.Stop(ctx, id); err != nil {
					if errors.Is(err, tunnel.ErrOperationInProgress) {
						return fmt.Errorf("остановка kernel-туннеля для смены IP: %w", err)
					}
					// При не-lock ошибке Stop оркестратор продолжает до ActionPersistStopped
					// (Enabled=false), оставляя работавший туннель выключенным. Восстанавливаем
					// Enabled=true и прежний туннель через Restart, как в TunnelsHandler.ReplaceConfig.
					if existing.Enabled {
						undoCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
						_ = o.Store.Update(id, func(t *storage.AWGTunnel) error {
							t.Enabled = true
							return nil
						})
						_ = o.Svc.Restart(undoCtx, id)
						if o.Tunnels != nil {
							if o.Tunnels.orch != nil {
								o.Tunnels.orch.RefreshTunnelState(id)
							}
							o.Tunnels.publishTunnelList(undoCtx)
						}
						cancel()
					}
					return fmt.Errorf("остановка kernel-туннеля для смены IP: %w", err)
				}
			}
			// Kernel-туннель с уже созданным OpkgTun отклоняет смену Address в Update;
			// ReplaceConfig перезаписывает store + .conf при остановленном интерфейсе,
			// а Start ниже применяет новый IP через ColdStart (SetAddress + ip address).
			restoreKernelSwap := func() {
				undoCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
				defer cancel()
				if curSt, serr := o.Svc.Get(undoCtx, id); serr == nil && curSt != nil &&
					(curSt.State == tunnel.StateRunning || curSt.State == tunnel.StateStarting || curSt.State == tunnel.StateBroken) {
					_ = o.Svc.Stop(undoCtx, id)
				}
				_ = o.Svc.ReplaceConfig(undoCtx, id, config.GenerateForExport(existing), "")
				if wasActive && existing.Enabled {
					_ = o.Store.Update(id, func(t *storage.AWGTunnel) error {
						t.Enabled = true
						return nil
					})
					_ = o.Svc.Start(undoCtx, id)
				}
				if o.Tunnels != nil {
					if o.Tunnels.orch != nil {
						o.Tunnels.orch.RefreshTunnelState(id)
					}
					o.Tunnels.publishTunnelList(undoCtx)
				}
			}
			if err := o.Svc.ReplaceConfig(ctx, id, config.GenerateForExport(&merged), ""); err != nil {
				restoreKernelSwap()
				return err
			}
			if err := o.Store.Update(id, func(t *storage.AWGTunnel) error {
				t.Peer.Endpoint = endpoint
				t.Peer.PublicKey = desiredPubKey
				t.Peer.PresharedKey = desiredPSK
				t.Interface.PrivateKey = desiredPrivKey
				t.Interface.Address = desiredAddr
				t.Interface.DNS = desiredDNS
				if kaChanged {
					t.Peer.PersistentKeepalive = desiredKA
				}
				if obfChanged {
					t.Interface.AWGObfuscation = desiredObf
				}
				t.ResolvedEndpointIP = ""
				t.ActiveWAN = ""
				if wasActive && existing.Enabled {
					t.Enabled = true
				}
				return nil
			}); err != nil {
				restoreKernelSwap()
				return err
			}
			if cur, gerr := o.Store.Get(id); gerr == nil && cur != nil && cur.Enabled && (wasActive || tw == nil) {
				if err := o.Svc.Start(ctx, id); err != nil {
					restoreKernelSwap()
					return err
				}
			}
			if o.Tunnels != nil {
				if o.Tunnels.orch != nil {
					o.Tunnels.orch.RefreshTunnelState(id)
				}
				o.Tunnels.publishTunnelList(ctx)
			}
			return nil
		} else if clearingPSK {
			merged := *existing
			merged.Peer.AllowedIPs = append([]string(nil), existing.Peer.AllowedIPs...)
			merged.Peer.Endpoint = endpoint
			merged.Peer.PublicKey = desiredPubKey
			merged.Peer.PresharedKey = ""
			merged.Peer.PersistentKeepalive = desiredKA
			merged.Interface.PrivateKey = desiredPrivKey
			merged.Interface.Address = desiredAddr
			merged.Interface.DNS = desiredDNS
			merged.Interface.AWGObfuscation = desiredObf
			if existing.Peer.Endpoint != endpoint {
				merged.ResolvedEndpointIP = ""
				merged.ActiveWAN = ""
			}
			if err := o.Svc.Update(ctx, existing, &merged); err != nil {
				return err
			}
			if err := o.Store.Update(id, func(t *storage.AWGTunnel) error {
				t.Peer.Endpoint = endpoint
				t.Peer.PublicKey = desiredPubKey
				t.Peer.PresharedKey = ""
				t.Interface.PrivateKey = desiredPrivKey
				t.Interface.Address = desiredAddr
				t.Interface.DNS = desiredDNS
				if kaChanged {
					t.Peer.PersistentKeepalive = desiredKA
				}
				if obfChanged {
					t.Interface.AWGObfuscation = desiredObf
				}
				if merged.ResolvedEndpointIP != "" {
					t.ResolvedEndpointIP = merged.ResolvedEndpointIP
				} else if existing.Peer.Endpoint != endpoint {
					t.ResolvedEndpointIP = ""
				}
				if merged.ActiveWAN != "" {
					t.ActiveWAN = merged.ActiveWAN
				} else if existing.Peer.Endpoint != endpoint {
					t.ActiveWAN = ""
				}
				return nil
			}); err != nil {
				return err
			}
			if o.Tunnels != nil {
				if o.Tunnels.orch != nil {
					o.Tunnels.orch.RefreshTunnelState(id)
				}
				o.Tunnels.publishTunnelList(ctx)
			}
		} else {
			if _, err := o.Tunnels.EditTunnelWith(ctx, id, func(cur storage.AWGTunnel) (storage.AWGTunnel, error) {
				peer := cur.Peer
				peer.Endpoint = endpoint
				if pk := strings.TrimSpace(opts.PeerPublicKey); pk != "" {
					peer.PublicKey = pk
				}
				if opts.SetPresharedKey && strings.TrimSpace(opts.PresharedKey) != "" {
					peer.PresharedKey = strings.TrimSpace(opts.PresharedKey)
				}
				peer.PersistentKeepalive = desiredKAFor(cur.Peer.PersistentKeepalive, cur.Backend)
				curAllowAWG3 := cur.Backend != "nativewg" || o.supportsASC3()
				curAllowAWG31 := (cur.Backend != "nativewg" && o.supportsKernelAWG31()) || (cur.Backend == "nativewg" && o.supportsASC3())
				curDesired := desiredWarpObfuscation(cur.Interface.AWGObfuscation, opts, curAllowAWG3, curAllowAWG31)
				iface := cur.Interface
				ifaceChanged := false
				if pk := strings.TrimSpace(opts.PrivateKey); pk != "" && pk != cur.Interface.PrivateKey {
					iface.PrivateKey = pk
					ifaceChanged = true
				}
				if addr := strings.TrimSpace(opts.AddressV4); addr != "" {
					if !strings.Contains(addr, "/") {
						addr += "/32"
					}
					if addr != cur.Interface.Address {
						iface.Address = addr
						ifaceChanged = true
					}
				}
				if opts.SetDNS && strings.TrimSpace(opts.DNSV4) != cur.Interface.DNS {
					iface.DNS = strings.TrimSpace(opts.DNSV4)
					ifaceChanged = true
				}
				if cur.Interface.AWGObfuscation != curDesired {
					iface.AWGObfuscation = curDesired
					ifaceChanged = true
				}
				if ifaceChanged {
					return storage.AWGTunnel{Interface: iface, Peer: peer}, nil
				}
				return storage.AWGTunnel{Peer: peer}, nil
			}); err != nil {
				return err
			}
		}
	}

	if tw == nil {
		return nil
	}
	needRestart := (cfgChanged && tw.State != tunnel.StateStopped) ||
		((peerKeyChanged || identityChanged) && existing.Backend == "nativewg" && tw.State != tunnel.StateStopped) ||
		(existing.Backend != "nativewg" && (tw.State == tunnel.StateStarting || tw.State == tunnel.StateBroken))
	if needRestart {
		// Рестарт безусловно включает туннель: если его успели остановить
		// руками, пока шла правка, — не поднимаем обратно.
		if cur, err := o.Store.Get(id); err != nil || !cur.Enabled {
			return nil
		}
		if err := o.Svc.Restart(ctx, id); err != nil {
			if peerKeyChanged {
				return fmt.Errorf("перезапуск туннеля после смены ключа пира: %w", err)
			}
			if cfgChanged {
				return fmt.Errorf("перезапуск туннеля для применения маскировки: %w", err)
			}
			return fmt.Errorf("перезапуск зависшего туннеля: %w", err)
		}
		o.Tunnels.publishTunnelList(ctx)
		return nil
	}
	if existing.Backend != "nativewg" && tw.State == tunnel.StateRunning {
		iface := tw.InterfaceName
		if iface == "" {
			iface = tunnel.NewNames(id).IfaceName
		}
		o.rotateKernelPort(ctx, iface)
	}
	return nil
}

func splitASCField(s string) string {
	trimmed := strings.TrimSpace(s)
	if trimmed == "" {
		return ""
	}
	out, _ := signature.SplitOversizedTags(trimmed)
	return out
}

func ascParamsHasObfuscation(a ndms.ASCParamsExtended) bool {
	return a.Jc != 0 || a.Jmin != 0 || a.Jmax != 0 ||
		a.S1 != 0 || a.S2 != 0 || a.S3 != 0 || a.S4 != 0 ||
		(a.H1 != "" && a.H1 != "1" && a.H1 != "0") ||
		(a.H2 != "" && a.H2 != "2" && a.H2 != "0") ||
		(a.H3 != "" && a.H3 != "3" && a.H3 != "0") ||
		(a.H4 != "" && a.H4 != "4" && a.H4 != "0") ||
		strings.TrimSpace(a.I1) != "" || strings.TrimSpace(a.I2) != "" ||
		strings.TrimSpace(a.I3) != "" || strings.TrimSpace(a.I4) != "" ||
		strings.TrimSpace(a.I5) != ""
}

func ascParamsEqual(a, b ndms.ASCParamsExtended) bool {
	return a.Jc == b.Jc && a.Jmin == b.Jmin && a.Jmax == b.Jmax &&
		a.S1 == b.S1 && a.S2 == b.S2 && a.S3 == b.S3 && a.S4 == b.S4 &&
		strings.TrimSpace(a.H1) == strings.TrimSpace(b.H1) &&
		strings.TrimSpace(a.H2) == strings.TrimSpace(b.H2) &&
		strings.TrimSpace(a.H3) == strings.TrimSpace(b.H3) &&
		strings.TrimSpace(a.H4) == strings.TrimSpace(b.H4) &&
		splitASCField(a.I1) == splitASCField(b.I1) &&
		splitASCField(a.I2) == splitASCField(b.I2) &&
		splitASCField(a.I3) == splitASCField(b.I3) &&
		splitASCField(a.I4) == splitASCField(b.I4) &&
		splitASCField(a.I5) == splitASCField(b.I5)
}

func ascParamsAWG3HasObfuscation(a ndms.ASCParamsAWG3) bool {
	return ascParamsHasObfuscation(a.ASCParamsExtended) ||
		strings.TrimSpace(a.HeaderProtectionKey) != "" ||
		a.ContentPaddingStart != 0 || a.ContentPaddingEnd != 0 ||
		a.RekeyAfterTimeStart != 0 || a.RekeyAfterTimeEnd != 0 ||
		a.RekeyTimeoutStart != 0 || a.RekeyTimeoutEnd != 0 ||
		a.RejectAfterTimeStart != 0 || a.RejectAfterTimeEnd != 0 ||
		a.KeepaliveTimeoutStart != 0 || a.KeepaliveTimeoutEnd != 0 ||
		a.MaxHandshakeAttemptsStart != 0 || a.MaxHandshakeAttemptsEnd != 0 ||
		a.RandomTrailers != 0 || a.DisableCookies != 0
}

func ascParamsAWG3Equal(a, b ndms.ASCParamsAWG3) bool {
	return ascParamsEqual(a.ASCParamsExtended, b.ASCParamsExtended) &&
		strings.TrimSpace(a.HeaderProtectionKey) == strings.TrimSpace(b.HeaderProtectionKey) &&
		a.ContentPaddingStart == b.ContentPaddingStart && a.ContentPaddingEnd == b.ContentPaddingEnd &&
		a.RekeyAfterTimeStart == b.RekeyAfterTimeStart && a.RekeyAfterTimeEnd == b.RekeyAfterTimeEnd &&
		a.RekeyTimeoutStart == b.RekeyTimeoutStart && a.RekeyTimeoutEnd == b.RekeyTimeoutEnd &&
		a.RejectAfterTimeStart == b.RejectAfterTimeStart && a.RejectAfterTimeEnd == b.RejectAfterTimeEnd &&
		a.KeepaliveTimeoutStart == b.KeepaliveTimeoutStart && a.KeepaliveTimeoutEnd == b.KeepaliveTimeoutEnd &&
		a.MaxHandshakeAttemptsStart == b.MaxHandshakeAttemptsStart && a.MaxHandshakeAttemptsEnd == b.MaxHandshakeAttemptsEnd &&
		a.RandomTrailers == b.RandomTrailers && a.DisableCookies == b.DisableCookies
}

const swapSystemRecoverTimeout = 20 * time.Second

func splitCIDRMask(raw string) (ipStr, maskStr string, ok bool) {
	trimmed := strings.TrimSpace(raw)
	if trimmed == "" {
		return "", "", false
	}
	if !strings.Contains(trimmed, "/") {
		trimmed += "/32"
	}
	ip, ipNet, err := net.ParseCIDR(trimmed)
	if err != nil || ip == nil || ip.To4() == nil {
		return "", "", false
	}
	m := ipNet.Mask
	if len(m) != 4 {
		return "", "", false
	}
	return ip.To4().String(), fmt.Sprintf("%d.%d.%d.%d", m[0], m[1], m[2], m[3]), true
}

func (o *WarpTunnelOps) swapSystem(ctx context.Context, id string, ref *warpscout.TunnelRef, endpoint string, opts warpscout.SwapOptions) error {
	if o.Commands == nil || o.Commands.Wireguard == nil || o.Queries == nil || o.Queries.Interfaces == nil {
		return errors.New("NDMS недоступен")
	}
	iface, _, present, err := o.Queries.Interfaces.Confirm(ctx, id)
	if err != nil {
		return err
	}
	if !present {
		return fmt.Errorf("интерфейс %s не найден в NDMS", id)
	}
	newPubKey := strings.TrimSpace(opts.PeerPublicKey)
	peerKeyChanged := newPubKey != "" && newPubKey != ref.PeerPublicKey
	newLocalPub, _ := warpscout.PublicKeyOf(opts.PrivateKey)
	privKeyChanged := strings.TrimSpace(opts.PrivateKey) != "" && newLocalPub != "" && newLocalPub != ref.LocalPublicKey
	newAddr, newMask, hasNewAddr := splitCIDRMask(opts.AddressV4)
	var st *ndms.SystemWireguardTunnel
	if (privKeyChanged || hasNewAddr) && o.Queries != nil && o.Queries.WGServers != nil {
		if got, err := o.Queries.WGServers.GetSystemTunnel(ctx, id); err == nil {
			st = got
		}
	}
	var oldIP, oldMask string
	var hasOldAddr bool
	if st != nil {
		oldIP, oldMask, hasOldAddr = splitCIDRMask(st.Address)
		if hasOldAddr && st.Mask != "" && !strings.Contains(st.Address, "/") {
			oldMask = strings.TrimSpace(st.Mask)
		}
	}
	if opts.PrevAddressV4 != "" {
		if pIP, pMask, ok := splitCIDRMask(opts.PrevAddressV4); ok {
			if !hasOldAddr || oldIP == pIP {
				oldIP = pIP
				hasOldAddr = true
				if strings.Contains(opts.PrevAddressV4, "/") || oldMask == "" {
					oldMask = pMask
				}
			}
		}
	}
	if !hasOldAddr {
		oldIP, oldMask, _ = splitCIDRMask(ref.AddressV4)
	}
	addrChanged := hasNewAddr && newAddr != "" && (newAddr != oldIP || newMask != oldMask)
	oldKeepalive := opts.PrevKeepalive
	if oldKeepalive <= 0 {
		oldKeepalive = 25
	}
	keepaliveChanged := opts.Keepalive > 0 && opts.Keepalive != oldKeepalive
	applySystemPeer := func() error {
		targetPeer := ref.PeerPublicKey
		if newPubKey != "" {
			targetPeer = newPubKey
		}
		if peerKeyChanged || opts.SetPresharedKey || keepaliveChanged {
			// viaInterface="" — ReplaceClientPeerWithPSK читает running-config пира и
			// сохраняет его точный connect via (либо connect:true для прямых туннелей),
			// не подставляя runtime WAN (PPPoE0/ISP).
			return o.Commands.Wireguard.ReplaceClientPeerWithPSK(ctx, iface, ref.PeerPublicKey, targetPeer, opts.PresharedKey, endpoint, "", opts.Keepalive, opts.SetPresharedKey)
		}
		return o.Commands.Wireguard.SetPeerEndpoint(ctx, iface, ref.PeerPublicKey, endpoint)
	}
	applyClientIdentity := func() error {
		if privKeyChanged {
			if err := o.Commands.Wireguard.SetPrivateKey(ctx, iface, strings.TrimSpace(opts.PrivateKey)); err != nil {
				return err
			}
		}
		if addrChanged && o.Commands.Interfaces != nil {
			if err := o.Commands.Interfaces.SetAddress(ctx, iface, newAddr, newMask); err != nil {
				return err
			}
		}
		if opts.SetDNS && o.Commands.Interfaces != nil {
			oldDNS := tunnel.ParseDNSList(opts.PrevDNSV4)
			newDNS := tunnel.ParseDNSList(opts.DNSV4)
			if len(oldDNS) > 0 {
				_ = o.Commands.Interfaces.ClearDNS(ctx, iface, oldDNS)
			}
			if len(newDNS) > 0 {
				if err := o.Commands.Interfaces.SetDNS(ctx, iface, newDNS); err != nil {
					return err
				}
			}
		}
		return nil
	}
	needIdentityBounce := privKeyChanged || addrChanged || opts.SetDNS

	var ascChanged bool
	var desiredRaw json.RawMessage
	if opts.Protocol != "" {
		desiredExt := ndms.ASCParamsExtended{
			ASCParams: ndms.ASCParams{
				Jc:   opts.AWG.Jc,
				Jmin: opts.AWG.Jmin,
				Jmax: opts.AWG.Jmax,
				S1:   0, S2: 0,
				H1: "1", H2: "2", H3: "3", H4: "4",
			},
			S3: 0, S4: 0,
			I1: strings.TrimSpace(opts.AWG.I1),
			I2: strings.TrimSpace(opts.AWG.I2),
			I3: strings.TrimSpace(opts.AWG.I3),
			I4: strings.TrimSpace(opts.AWG.I4),
			I5: strings.TrimSpace(opts.AWG.I5),
		}

		if o.supportsASC3() {
			var curAWG3 ndms.ASCParamsAWG3
			haveCur := false
			if o.System != nil {
				if curRaw, err := o.System.GetASCParams(ctx, id); err == nil && len(curRaw) > 0 {
					if json.Unmarshal(curRaw, &curAWG3) == nil {
						haveCur = true
					}
				}
			}
			if opts.Protocol == warpscout.ProtocolWG {
				ascChanged = !haveCur || ascParamsAWG3HasObfuscation(curAWG3)
			} else {
				cpStart, cpEnd := parseU16Pair(opts.AWG.ContentPadding)
				desired := ndms.ASCParamsAWG3{
					ASCParamsExtended:   desiredExt,
					ContentPaddingStart: cpStart,
					ContentPaddingEnd:   cpEnd,
					RandomTrailers:      boolToInt(opts.AWG.RandomTrailers),
					DisableCookies:      boolToInt(opts.AWG.DisableCookies),
				}
				if opts.AWG.TimingJitter {
					desired.RekeyAfterTimeStart, desired.RekeyAfterTimeEnd = 100, 120
					desired.RekeyTimeoutStart, desired.RekeyTimeoutEnd = 3, 7
					desired.RejectAfterTimeStart, desired.RejectAfterTimeEnd = 150, 180
					desired.KeepaliveTimeoutStart, desired.KeepaliveTimeoutEnd = 5, 15
					desired.MaxHandshakeAttemptsStart, desired.MaxHandshakeAttemptsEnd = 15, 20
				}
				ascChanged = !haveCur || !ascParamsAWG3Equal(curAWG3, desired)
				if ascChanged {
					raw, err := encodeASCJSON(desired)
					if err != nil {
						return err
					}
					desiredRaw = raw
				}
			}
		} else {
			var curASC ndms.ASCParamsExtended
			haveCur := false
			if o.System != nil {
				if curRaw, err := o.System.GetASCParams(ctx, id); err == nil && len(curRaw) > 0 {
					if json.Unmarshal(curRaw, &curASC) == nil {
						haveCur = true
					}
				}
			}
			if opts.Protocol == warpscout.ProtocolWG {
				ascChanged = !haveCur || ascParamsHasObfuscation(curASC)
			} else {
				ascChanged = !haveCur || !ascParamsEqual(curASC, desiredExt)
				if ascChanged {
					raw, err := encodeASCJSON(desiredExt)
					if err != nil {
						return err
					}
					desiredRaw = raw
				}
			}
		}
	}

	if !ascChanged && !needIdentityBounce {
		return applySystemPeer()
	}

	bounced := false
	if ref.Running && o.Commands.Interfaces != nil {
		if err := o.Commands.Interfaces.InterfaceDown(ctx, iface); err != nil {
			return fmt.Errorf("остановка интерфейса %s перед сменой маскировки: %w", id, err)
		}
		bounced = true
	}

	var applyErr error
	if needIdentityBounce {
		applyErr = applyClientIdentity()
	}
	if applyErr == nil && ascChanged {
		if opts.Protocol == warpscout.ProtocolWG {
			applyErr = o.Commands.Wireguard.ResetASCParams(ctx, iface)
		} else if o.System != nil {
			applyErr = o.System.SetASCParams(ctx, id, desiredRaw)
		} else {
			applyErr = o.Commands.Wireguard.SetASCParams(ctx, iface, desiredRaw)
		}
	}
	if applyErr == nil {
		applyErr = applySystemPeer()
	}

	if bounced {
		// Возврат интерфейса откатывает наш же InterfaceDown выше: отмену
		// клиентского запроса он слушать не должен, иначе закрытая вкладка
		// или таймаут HTTP оставят рабочий системный туннель выключенным.
		upCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), swapSystemRecoverTimeout)
		upErr := o.Commands.Interfaces.InterfaceUp(upCtx, iface)
		cancel()
		if upErr != nil {
			if applyErr != nil {
				return fmt.Errorf("%v (и возврат интерфейса %s: %w)", applyErr, id, upErr)
			}
			return fmt.Errorf("запуск интерфейса %s после смены маскировки: %w", id, upErr)
		}
	}
	if applyErr != nil {
		return applyErr
	}
	if o.Tunnels != nil {
		o.Tunnels.publishTunnelList(ctx)
	}
	return nil
}

func (o *WarpTunnelOps) rotateKernelPort(ctx context.Context, iface string) {
	if iface == "" {
		return
	}
	fn := o.RotateKernelPort
	if fn == nil {
		fn = defaultRotateKernelPort
	}
	if err := fn(ctx, iface); err != nil && o.Tunnels != nil {
		o.Tunnels.log.Warn("warpscout", iface, "Не удалось сменить UDP-порт интерфейса: "+err.Error())
	}
}

func defaultRotateKernelPort(ctx context.Context, iface string) error {
	res, err := exec.Run(ctx, "/opt/sbin/awg", "set", iface, "listen-port", "0")
	if err != nil {
		return exec.FormatError(res, err)
	}
	return nil
}

// warpLookupIPAddr и warpNewTransport переопределяются только в тестах.
var (
	warpLookupIPAddr warpscout.LookupIPAddrFunc
	warpNewTransport = httpclient.NewTransport
)

func wrapWarpDialContext(base warpscout.DialContextFunc, preserveBoundDNS bool, disallow warpscout.IPDisallowFunc) warpscout.DialContextFunc {
	if preserveBoundDNS && warpLookupIPAddr == nil {
		return warpscout.NewPostDialGuardedDialContext(base, disallow)
	}
	return warpscout.NewGuardedDialContextWithPolicy(base, warpLookupIPAddr, disallow)
}

// WarpHTTPClientFactory — клиент Cloudflare API с прямым выходом через WAN.
// Короткий таймаут рукопожатия позволяет быстро перейти на резервный выход
// (прокси), если провайдер блокирует домен регистрации на сыром WAN.
func WarpHTTPClientFactory(wanIface string) (*http.Client, error) {
	tr, err := warpNewTransport(httpclient.TransportConfig{Interface: wanIface, Proxy: httpclient.ProxyDirect})
	if err != nil {
		return nil, err
	}
	tr.DialContext = wrapWarpDialContext(tr.DialContext, strings.TrimSpace(wanIface) != "", warpscout.IsDisallowedRelayIP)
	tr.TLSHandshakeTimeout = 5 * time.Second
	tr.ResponseHeaderTimeout = 8 * time.Second
	return &http.Client{Transport: tr, Timeout: 10 * time.Second}, nil
}

// WarpSplitTLSClientFactory — прямой WAN-клиент с фрагментацией TLS ClientHello
// по SNI (обход ТСПУ без внешнего прокси).
func WarpSplitTLSClientFactory(wanIface string) (*http.Client, error) {
	tr, err := warpNewTransport(httpclient.TransportConfig{Interface: wanIface, Proxy: httpclient.ProxyDirect})
	if err != nil {
		return nil, err
	}
	baseDial := tr.DialContext
	if baseDial == nil {
		baseDial = (&net.Dialer{Timeout: 10 * time.Second, KeepAlive: 30 * time.Second}).DialContext
	}
	tr.DialContext = warpscout.NewSplitTLSDialer(wrapWarpDialContext(baseDial, strings.TrimSpace(wanIface) != "", warpscout.IsDisallowedRelayIP))
	tr.TLSHandshakeTimeout = 5 * time.Second
	tr.ResponseHeaderTimeout = 8 * time.Second
	return &http.Client{Transport: tr, Timeout: 10 * time.Second}, nil
}

// WarpProxyHTTPClient создаёт HTTP-клиента через указанный пользователем прокси
// (http://, https://, socks5://, socks5h://).
func WarpProxyHTTPClient(proxyURL string) (*http.Client, error) {
	trimmed := strings.TrimSpace(proxyURL)
	u, err := url.Parse(trimmed)
	if err != nil || strings.TrimSpace(u.Hostname()) == "" {
		return nil, fmt.Errorf("%w: поддерживаются прокси http://, https://, socks5://, socks5h://", warpscout.ErrInvalidInput)
	}
	switch strings.ToLower(strings.TrimSpace(u.Scheme)) {
	case "http", "https", "socks5", "socks5h":
	default:
		return nil, fmt.Errorf("%w: поддерживаются прокси http://, https://, socks5://, socks5h://", warpscout.ErrInvalidInput)
	}
	if warpscout.IsDisallowedLiteralIP(u.Hostname()) {
		return nil, fmt.Errorf("%w: указанный IP-адрес прокси не допускается", warpscout.ErrInvalidInput)
	}
	tr, err := warpNewTransport(httpclient.TransportConfig{ProxyURL: trimmed})
	if err != nil {
		return nil, warpscout.SanitizeProxyError(fmt.Errorf("%w: некорректный URL прокси: %v", warpscout.ErrInvalidInput, err), trimmed)
	}
	tr.DialContext = wrapWarpDialContext(tr.DialContext, false, warpscout.IsDisallowedIP)
	tr.TLSHandshakeTimeout = 8 * time.Second
	tr.ResponseHeaderTimeout = 10 * time.Second
	return &http.Client{Transport: tr, Timeout: 12 * time.Second}, nil
}

// WarpFallbackClients собирает явно выбранные пользователем резервные HTTP-клиенты
// для регистрации WARP и привязки WARP+ на случай блокировки API Cloudflare на WAN:
//  1. настроенный не-direct маршрут загрузок (downloader);
//  2. первый активный не-direct локальный «Прокси для устройств» (deviceproxy).
func WarpFallbackClients(ctx context.Context, dp *deviceproxy.Service, dl *downloader.Service) []warpscout.FallbackClient {
	var out []warpscout.FallbackClient
	closeAll := func() {
		for _, item := range out {
			if item.Close != nil {
				item.Close()
			} else if item.Client != nil {
				item.Client.CloseIdleConnections()
			}
		}
	}
	if ctx != nil && ctx.Err() != nil {
		return nil
	}

	if dl != nil {
		if lease, err := dl.ResolveClient(ctx, nil); err == nil && lease != nil {
			tag := strings.TrimSpace(lease.Route.Tag)
			if lease.Client != nil && tag != "" && !strings.EqualFold(tag, "direct") {
				cCopy := *lease.Client
				if cCopy.Timeout == 0 {
					cCopy.Timeout = 10 * time.Second
				}
				if tr, ok := cCopy.Transport.(*http.Transport); ok && tr != nil {
					trClone := tr.Clone()
					trClone.TLSHandshakeTimeout = 5 * time.Second
					trClone.ResponseHeaderTimeout = 8 * time.Second
					if trClone.Proxy == nil {
						trClone.DialContext = wrapWarpDialContext(trClone.DialContext, true, warpscout.IsDisallowedRelayIP)
					} else {
						trClone.DialContext = wrapWarpDialContext(trClone.DialContext, false, warpscout.IsDisallowedIP)
					}
					cCopy.Transport = trClone
				}
				leaseRef := lease
				out = append(out, warpscout.FallbackClient{
					Client: &cCopy,
					Close: func() {
						cCopy.CloseIdleConnections()
						leaseRef.Close()
					},
				})
			} else {
				lease.Close()
			}
		}
	}

	if ctx != nil && ctx.Err() != nil {
		closeAll()
		return nil
	}
	if dp != nil {
		for _, inst := range dp.GetSnapshot().Instances {
			if !inst.Enabled || inst.Port <= 0 || inst.Port > 65535 || strings.EqualFold(strings.TrimSpace(inst.SelectedOutbound), "direct") {
				continue
			}
			addr := findListeningLocalProxy(inst.Port)
			if addr == "" {
				continue
			}
			u := &url.URL{Scheme: "http", Host: addr}
			if inst.Auth.Enabled && inst.Auth.Username != "" {
				u.User = url.UserPassword(inst.Auth.Username, inst.Auth.Password)
			}
			if tr, err := warpNewTransport(httpclient.TransportConfig{ProxyURL: u.String()}); err == nil {
				tr.DialContext = wrapWarpDialContext(tr.DialContext, false, warpscout.IsDisallowedIP)
				tr.TLSHandshakeTimeout = 6 * time.Second
				tr.ResponseHeaderTimeout = 8 * time.Second
				c := &http.Client{Transport: tr, Timeout: 10 * time.Second}
				out = append(out, warpscout.FallbackClient{
					Client: c,
					Close:  c.CloseIdleConnections,
				})
				break
			}
		}
	}

	if ctx != nil && ctx.Err() != nil {
		closeAll()
		return nil
	}
	return out
}

// ProtonFallbackClients собирает резервные HTTP-клиенты для warp-api.cfd,
// в первую очередь используя активные внешние WARP-туннели, затем прокси
// и другие VPN-туннели.
func ProtonFallbackClients(ctx context.Context, dp *deviceproxy.Service, ops *WarpTunnelOps, dl *downloader.Service) []warpscout.FallbackClient {
	var out []warpscout.FallbackClient
	seenIf := map[string]bool{}
	closeAll := func() {
		for _, item := range out {
			if item.Close != nil {
				item.Close()
			} else if item.Client != nil {
				item.Client.CloseIdleConnections()
			}
		}
	}
	if ctx != nil && ctx.Err() != nil {
		return nil
	}
	addIface := func(iface string) {
		iface = strings.TrimSpace(iface)
		if iface == "" || seenIf[iface] {
			return
		}
		tr, err := warpNewTransport(httpclient.TransportConfig{Interface: iface, Proxy: httpclient.ProxyDirect})
		if err != nil {
			return
		}
		tr.DialContext = wrapWarpDialContext(tr.DialContext, true, warpscout.IsDisallowedRelayIP)
		tr.TLSHandshakeTimeout = 6 * time.Second
		tr.ResponseHeaderTimeout = 10 * time.Second
		seenIf[iface] = true
		c := &http.Client{Transport: tr, Timeout: 14 * time.Second}
		out = append(out, warpscout.FallbackClient{
			Client: c,
			Close:  c.CloseIdleConnections,
			Iface:  iface,
		})
	}
	var refs []warpscout.TunnelRef
	if ops != nil {
		if list, err := ops.List(ctx); err == nil {
			refs = list
		}
	}
	// 1. Активные внешние WARP-туннели.
	for _, ref := range refs {
		if ref.Running && !ref.Protected && ref.IsWarp && ref.ViaIface == "" && ref.Iface != "" {
			addIface(ref.Iface)
		}
	}
	// 2. Маршрут загрузок и локальные прокси.
	out = append(out, WarpFallbackClients(ctx, dp, dl)...)
	// 3. Другие активные не-Proton VPN-туннели.
	for _, ref := range refs {
		if ref.Running && !ref.Protected && !ref.IsWarp && !ref.IsProton && ref.Iface != "" {
			addIface(ref.Iface)
		}
	}
	if ctx != nil && ctx.Err() != nil {
		closeAll()
		return nil
	}
	return out
}

func findListeningLocalProxy(port int) string {
	p := strconv.Itoa(port)
	candidates := []string{"127.0.0.1:" + p}
	if addrs, err := net.InterfaceAddrs(); err == nil {
		for _, a := range addrs {
			ipNet, ok := a.(*net.IPNet)
			if !ok || ipNet.IP == nil || ipNet.IP.IsLoopback() {
				continue
			}
			if ip4 := ipNet.IP.To4(); ip4 != nil && ip4.IsPrivate() {
				candidates = append(candidates, net.JoinHostPort(ip4.String(), p))
			}
		}
	}
	for _, addr := range candidates {
		conn, err := net.DialTimeout("tcp", addr, 250*time.Millisecond)
		if err == nil {
			_ = conn.Close()
			return addr
		}
	}
	return ""
}

// ── HTTP-ручки ──────────────────────────────────────────────────

// WarpScoutHandler — REST модуля «WARP Сканер» (раздел «Инструменты»).
// Доступен на всех уровнях интерфейса.
type WarpScoutHandler struct {
	svc *warpscout.Service
	log *logging.ScopedLogger
}

// NewWarpScoutHandler создаёт хендлер.
func NewWarpScoutHandler(svc *warpscout.Service, appLog logging.AppLogger) *WarpScoutHandler {
	return &WarpScoutHandler{svc: svc, log: logging.NewScopedLogger(appLog, logging.GroupTunnel, logging.SubWarpScout)}
}

func (h *WarpScoutHandler) fail(w http.ResponseWriter, err error) {
	var editErr *TunnelEditError
	switch {
	case errors.Is(err, warpscout.ErrNoAccount):
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "WARP_NO_ACCOUNT")
	case errors.Is(err, warpscout.ErrNoProtonAccount):
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "PROTON_NO_ACCOUNT")
	case errors.Is(err, warpscout.ErrNoProtonCustomConfigs):
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "PROTON_NO_CUSTOM_CONFIGS")
	case errors.Is(err, warpscout.ErrNotFound):
		response.ErrorWithStatus(w, http.StatusNotFound, err.Error(), "NOT_FOUND")
	case errors.Is(err, warpscout.ErrScanRunning), errors.Is(err, warpscout.ErrEngineBusy):
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "WARP_BUSY")
	case errors.Is(err, warpscout.ErrEngineMissing):
		// 409, а не 503: фронт на 503 оставляет только текст и теряет код.
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "WARP_ENGINE_MISSING")
	case errors.Is(err, warpscout.ErrProtected):
		response.ErrorWithStatus(w, http.StatusForbidden, err.Error(), "WARP_PROTECTED")
	case errors.Is(err, warpscout.ErrNotWarp):
		response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "WARP_NOT_WARP")
	case errors.Is(err, warpscout.ErrNotProton):
		response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "PROTON_NOT_PROTON")
	case errors.Is(err, warpscout.ErrProtonServerNotFound):
		response.ErrorWithStatus(w, http.StatusNotFound, err.Error(), "PROTON_NO_SERVER")
	case errors.Is(err, warpscout.ErrProtonAPIUnavailable):
		response.ErrorWithStatus(w, http.StatusBadGateway, err.Error(), "PROTON_API_UNAVAILABLE")
	case errors.Is(err, warpscout.ErrInvalidInput):
		response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "INVALID_INPUT")
	case errors.Is(err, tunnel.ErrOperationInProgress):
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "OPERATION_IN_PROGRESS")
	case errors.As(err, &editErr):
		// Отказ штатной правки туннеля (подмена endpoint) — её статус и код.
		response.ErrorWithStatus(w, editErr.Status, editErr.Message, editErr.Code)
	default:
		response.Error(w, err.Error(), "WARP_FAILED")
	}
}

// State — снимок модуля.
//
//	@Summary	WARP scanner state
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/state [get]
func (h *WarpScoutHandler) State(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	response.Success(w, h.svc.State())
}

// Targets — туннели для выбора цели автопилота.
//
//	@Summary	WARP autopilot targets
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/targets [get]
func (h *WarpScoutHandler) Targets(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	list, err := h.svc.Targets(r.Context())
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, list)
}

// Register — регистрация учётной записи WARP.
//
//	@Summary	Register Cloudflare WARP account
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/account/register [post]
func (h *WarpScoutHandler) Register(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	var opts warpscout.RegisterOptions
	if r.Body != nil {
		if err := readJSONBody(w, r, &opts); err != nil && !errors.Is(err, errEmptyBody) {
			response.BadRequest(w, err.Error())
			return
		}
	}
	acct, err := h.svc.RegisterWithOptions(r.Context(), opts)
	if err != nil {
		h.log.Warn("register", "warp", err.Error())
		h.fail(w, err)
		return
	}
	response.Success(w, acct)
}

type warpImportAccountRequest struct {
	Raw string `json:"raw"`
}

// ImportAccount — импорт учётной записи WARP из JSON, TOML или WireGuard/AWG .conf.
//
//	@Summary	Import Cloudflare WARP account
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/account/import [post]
func (h *WarpScoutHandler) ImportAccount(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpImportAccountRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	acct, err := h.svc.ImportAccount(r.Context(), req.Raw)
	if err != nil {
		h.log.Warn("import", "warp", err.Error())
		h.fail(w, err)
		return
	}
	response.Success(w, acct)
}

type warpLicenseRequest struct {
	License string `json:"license"`
}

// License — привязка ключа WARP+.
//
//	@Summary	Apply WARP+ license
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/account/license [post]
func (h *WarpScoutHandler) License(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpLicenseRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	acct, err := h.svc.SetLicense(r.Context(), req.License)
	if err != nil {
		if h.log != nil {
			h.log.Warn("license", "warp", err.Error())
		}
		h.fail(w, err)
		return
	}
	response.Success(w, acct)
}

type warpAddressRequest struct {
	AddressV4 string `json:"addressV4"`
}

// Address — задать пользовательский локальный IPv4 туннеля до создания туннеля.
//
//	@Summary	Set WARP account tunnel IPv4
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/account/address [post]
func (h *WarpScoutHandler) Address(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpAddressRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	acct, err := h.svc.SetAccountAddress(req.AddressV4)
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, acct)
}

// DeleteAccount — забыть учётную запись.
//
//	@Summary	Delete WARP account
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/account/delete [post]
func (h *WarpScoutHandler) DeleteAccount(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if err := h.svc.DeleteAccountLocal(r.Context()); err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, map[string]bool{"ok": true})
}

// ScanStart — запуск ручного скана.
//
//	@Summary	Start WARP endpoint scan
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/scan/start [post]
func (h *WarpScoutHandler) ScanStart(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ScanRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	if err := h.svc.StartScan(req); err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, h.svc.ScanSnapshot())
}

// ScanStop — остановка ручного скана.
//
//	@Summary	Stop WARP endpoint scan
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/scan/stop [post]
func (h *WarpScoutHandler) ScanStop(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	h.svc.StopScan()
	response.Success(w, map[string]bool{"ok": true})
}

// FindJunkStart — запуск автоматического подбора маскировки AWG (Jc/Jmin/Jmax + I1..I5).
//
//	@Summary	Start AWG junk parameter search
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/find-junk/start [post]
func (h *WarpScoutHandler) FindJunkStart(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.FindJunkRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	if err := h.svc.StartFindJunk(req); err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, h.svc.FindJunkSnapshot())
}

// FindJunkStop — остановка автоподбора маскировки (сохраняется лучший найденный набор).
//
//	@Summary	Stop AWG junk parameter search
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/find-junk/stop [post]
func (h *WarpScoutHandler) FindJunkStop(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	h.svc.StopFindJunk()
	response.Success(w, map[string]bool{"ok": true})
}

// FindJunkApply — применить выбранную (или лучшую) попытку подбора маскировки к настройкам сканера.
//
//	@Summary	Apply selected or best found AWG junk parameters
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/find-junk/apply [post]
func (h *WarpScoutHandler) FindJunkApply(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	var req warpscout.FindJunkApplyRequest
	if r.Body != nil {
		if err := readJSONBody(w, r, &req); err != nil && !errors.Is(err, errEmptyBody) {
			if errors.Is(err, errInvalidJSON) {
				response.ErrorWithStatus(w, http.StatusBadRequest, "invalid JSON", "INVALID_JSON")
			} else {
				response.ErrorWithStatus(w, http.StatusBadRequest, "invalid body", "INVALID_BODY")
			}
			return
		}
	}
	awg, err := h.svc.ApplyFindJunkRequest(req)
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, awg)
}

// Apply — создать туннель из узла или подменить endpoint.
//
//	@Summary	Apply WARP endpoint
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/apply [post]
func (h *WarpScoutHandler) Apply(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ApplyRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	res, err := h.svc.Apply(r.Context(), req)
	if err != nil {
		h.log.Warn("apply", req.Endpoint, err.Error())
		h.fail(w, err)
		return
	}
	response.Success(w, res)
}

// Config — сохранить профили автопилота и параметры AWG.
//
//	@Summary	Save WARP autopilot config
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/config [post]
func (h *WarpScoutHandler) Config(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.Config](w, r, http.MethodPost)
	if !ok {
		return
	}
	cfg, err := h.svc.SaveConfig(r.Context(), req)
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, cfg)
}

type warpResetStatsRequest struct {
	ProfileID string `json:"profileId"`
}

// ResetStats — сбросить накопленную статистику профиля автопилота (или всех профилей).
//
//	@Summary	Reset WARP autopilot stats
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/stats/reset [post]
func (h *WarpScoutHandler) ResetStats(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpResetStatsRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	if err := h.svc.ResetStats(req.ProfileID); err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, map[string]bool{"ok": true})
}

// ClearHistory — очистить журнал автоподмен автопилота.
//
//	@Summary	Clear WARP autopilot swap history
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/history/clear [post]
func (h *WarpScoutHandler) ClearHistory(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if err := h.svc.ClearHistory(); err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, map[string]bool{"ok": true})
}

// Export — сформировать .conf для найденного эндпоинта без создания туннеля.
//
//	@Summary	Export WARP endpoint .conf
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/export [post]
func (h *WarpScoutHandler) Export(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ExportRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	res, err := h.svc.ExportConf(r.Context(), req)
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, res)
}

func parseOptionalJSON[T any](w http.ResponseWriter, r *http.Request) (T, bool) {
	var req T
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return req, false
	}
	if r.Body != nil {
		if err := readJSONBody(w, r, &req); err != nil && !errors.Is(err, errEmptyBody) {
			response.BadRequest(w, err.Error())
			return req, false
		}
	}
	return req, true
}

// ProtonConnect — подключение или восстановление сессии ProtonVPN Free и загрузка серверов.
//
//	@Summary	Connect ProtonVPN Free session and fetch servers
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/connect [post]
func (h *WarpScoutHandler) ProtonConnect(w http.ResponseWriter, r *http.Request) {
	req, ok := parseOptionalJSON[warpscout.ProtonConnectRequest](w, r)
	if !ok {
		return
	}
	st, err := h.svc.ProtonConnect(r.Context(), req.Ifname)
	if err != nil {
		h.log.Warn("proton", "connect", err.Error())
		h.fail(w, err)
		return
	}
	response.Success(w, st)
}

// ProtonServers — обновление списка серверов ProtonVPN.
//
//	@Summary	Refresh ProtonVPN Free server list
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/servers [post]
func (h *WarpScoutHandler) ProtonServers(w http.ResponseWriter, r *http.Request) {
	req, ok := parseOptionalJSON[warpscout.ProtonConnectRequest](w, r)
	if !ok {
		return
	}
	st, err := h.svc.ProtonRefreshServers(r.Context(), req.Ifname)
	if err != nil {
		h.log.Warn("proton", "servers", err.Error())
		h.fail(w, err)
		return
	}
	response.Success(w, st)
}

// ProtonPing — замер ICMP-пинга кэшированных серверов ProtonVPN через выбранный маршрут.
//
//	@Summary	Ping cached ProtonVPN servers via ICMP
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/ping [post]
func (h *WarpScoutHandler) ProtonPing(w http.ResponseWriter, r *http.Request) {
	req, ok := parseOptionalJSON[warpscout.ProtonConnectRequest](w, r)
	if !ok {
		return
	}
	st, err := h.svc.ProtonPingServers(r.Context(), req.Ifname)
	if err != nil {
		h.log.Warn("proton", "ping", err.Error())
		h.fail(w, err)
		return
	}
	response.Success(w, st)
}

// ProtonReissue — перевыпуск ключей и сертификата ProtonVPN Free.
//
//	@Summary	Reissue ProtonVPN Free keys and certificate
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/reissue [post]
func (h *WarpScoutHandler) ProtonReissue(w http.ResponseWriter, r *http.Request) {
	req, ok := parseOptionalJSON[warpscout.ProtonConnectRequest](w, r)
	if !ok {
		return
	}
	st, err := h.svc.ProtonReissue(r.Context(), req.Ifname)
	if err != nil {
		h.log.Warn("proton", "reissue", err.Error())
		h.fail(w, err)
		return
	}
	response.Success(w, st)
}

// ProtonDelete — удаление учётной записи ProtonVPN и кэша серверов.
//
//	@Summary	Delete ProtonVPN account and cached servers
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/delete [post]
func (h *WarpScoutHandler) ProtonDelete(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if err := h.svc.ProtonDeleteAccount(); err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, map[string]bool{"ok": true})
}

// ProtonApply — создание или смена сервера ProtonVPN.
//
//	@Summary	Create or switch ProtonVPN tunnel server
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/apply [post]
func (h *WarpScoutHandler) ProtonApply(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonApplyRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	res, err := h.svc.ProtonApply(r.Context(), req)
	if err != nil {
		h.log.Warn("proton", req.Action, err.Error())
		h.fail(w, err)
		return
	}
	response.Success(w, res)
}

// ProtonExport — экспорт .conf для сервера ProtonVPN.
//
//	@Summary	Export ProtonVPN server .conf
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/export [post]
func (h *WarpScoutHandler) ProtonExport(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonExportRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	res, err := h.svc.ProtonExport(r.Context(), req)
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, res)
}

// ProtonCustomImport — импорт одного или нескольких личных .conf конфигов ProtonVPN.
//
//	@Summary	Import personal ProtonVPN .conf configs
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/custom/import [post]
func (h *WarpScoutHandler) ProtonCustomImport(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonCustomImportRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	st, err := h.svc.ProtonImportCustomConfigs(req)
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, st)
}

// ProtonCustomUpdate — переименование или смена страны личного .conf конфига ProtonVPN.
//
//	@Summary	Update personal ProtonVPN .conf config metadata
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/custom/update [post]
func (h *WarpScoutHandler) ProtonCustomUpdate(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonCustomUpdateRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	st, err := h.svc.ProtonUpdateCustomConfig(req)
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, st)
}

// ProtonCustomDelete — удаление личного .conf конфига ProtonVPN из пула или сброс повреждённых записей.
//
//	@Summary	Delete personal ProtonVPN .conf config
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/custom/delete [post]
func (h *WarpScoutHandler) ProtonCustomDelete(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonCustomDeleteRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	st, err := h.svc.ProtonDeleteCustomConfig(req)
	if err != nil {
		h.fail(w, err)
		return
	}
	response.Success(w, st)
}
