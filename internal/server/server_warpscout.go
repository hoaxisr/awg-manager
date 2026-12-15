package server

import (
	"context"
	"encoding/json"
	"fmt"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/backup"
	"github.com/hoaxisr/awg-manager/internal/icmpprobe"
	"github.com/hoaxisr/awg-manager/internal/logging"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	tunnelservice "github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

func kmodVersionAtLeast(ver string, wantMaj, wantMin int) bool {
	s := strings.TrimSpace(strings.TrimPrefix(strings.ToLower(strings.TrimSpace(ver)), "v"))
	if s == "" {
		return false
	}
	parts := strings.Split(s, ".")
	if len(parts) < 2 {
		return false
	}
	maj, err1 := strconv.Atoi(parts[0])
	// Вторую компоненту добирает префикс цифр на случай суффиксов вида "1-rc1".
	minPart := parts[1]
	if i := strings.IndexFunc(minPart, func(r rune) bool { return r < '0' || r > '9' }); i >= 0 {
		minPart = minPart[:i]
	}
	if minPart == "" {
		return false
	}
	min, err2 := strconv.Atoi(minPart)
	if err1 != nil || err2 != nil {
		return false
	}
	return maj > wantMaj || (maj == wantMaj && min >= wantMin)
}

// buildWarpScout собирает сервис «WARP Сканер» и его хендлер. Сторожей не
// запускает (это делает Start): registerRoutes зовут и тесты гардов, где
// фоновые горутины не нужны. Любая зависимость может быть nil — адаптер
// отвечает ошибкой на вызове, а не паникой на сборке.
func (s *Server) buildWarpScout(h *routeHandlers) *api.WarpScoutHandler {
	if s.settings == nil {
		return nil
	}
	log := logging.NewScopedLogger(s.loggingService, logging.GroupTunnel, logging.SubWarpScout)
	store := s.warpScoutStore
	sharedStore := store != nil
	if store == nil {
		// Если общий пул OpkgTun уже собран (продакшн-проводка), а хранилище warpscout
		// при старте не открылось, НЕ открываем второй экземпляр Store — иначе владелец
		// пула masque читал бы nil и номера MASQUE были бы невидимы пулу.
		if s.opkgPool != nil {
			log.Warn("init", "warpscout", "Общее хранилище warpscout недоступно — WARP Сканер / MASQUE отключён")
			return nil
		}
		var err error
		store, err = warpscout.NewStore(s.settings.DataDir(), warpscout.NewLocalCipher(s.settings.DataDir()))
		if err != nil {
			log.Warn("init", "warpscout", "Хранилище недоступно: "+err.Error())
			return nil
		}
	}
	// Восстановление из резервной копии заменяет warpscout.json на диске и
	// перезапускает демон; до перезапуска состояние из памяти писать нельзя —
	// оно легло бы поверх восстановленного файла. Тот же маркер гейтит
	// shutdown-хук прокси-рантайма (cmd/awg-manager/wiring_server.go).
	// Маркер, уже стоявший при старте, — след прошлого процесса: этот читает
	// восстановленный файл сам и писать вправе (бут снимет маркер позже).
	dataDir := s.settings.DataDir()
	bornAfterRestore := backup.HasPostRestoreMarker(dataDir)
	store.Frozen = func() bool {
		return backup.Restoring() || (!bornAfterRestore && backup.HasPostRestoreMarker(dataDir))
	}
	supportsKernelAWG31 := func() bool {
		if s.kmodLoader == nil {
			return false
		}
		ver := s.kmodLoader.LoadedVersion()
		if ver == "" {
			ver = s.kmodLoader.OnDiskVersion()
		}
		return kmodVersionAtLeast(ver, 3, 1)
	}
	ops := &api.WarpTunnelOps{
		Svc:                 s.tunnelService,
		Store:               s.tunnels,
		Settings:            s.settings,
		System:              s.systemTunnelService,
		Commands:            s.ndmsCommands,
		Queries:             s.ndmsQueries,
		Tunnels:             h.tunnelsHandler,
		SupportsASC3:        ndmsinfo.SupportsWireguardASC3,
		SupportsKernelAWG31: supportsKernelAWG31,
		ProtonKey: func() string {
			if a := store.Proton(); a != nil {
				return a.PublicKey
			}
			return ""
		},
	}
	deps := warpscout.Deps{
		Store:   store,
		Runner:  &warpscout.BinaryRunner{},
		Tunnels: ops,
		Prober:  &warpscout.HTTPTraceProber{},
		ProtonPinger: func(ctx context.Context, iface string, ips []string) (map[string]int, error) {
			return icmpprobe.BatchByInterface(ctx, iface, ips, 2*time.Second)
		},
		HTTP:             api.WarpHTTPClientFactory,
		HTTPDirectBypass: api.WarpSplitTLSClientFactory,
		HTTPProxyClient:  api.WarpProxyHTTPClient,
		HTTPFallbacks: func(ctx context.Context) []warpscout.FallbackClient {
			return api.WarpFallbackClients(ctx, s.deviceProxySvc, s.downloadSvc)
		},
		Log: log,
		WAN: func(context.Context) (string, bool) {
			if s.tunnelService == nil {
				return "", true
			}
			m := s.tunnelService.WANModel()
			if m == nil {
				return "", true
			}
			return m.PreferredUp()
		},
		Routes: func(ctx context.Context) []warpscout.RouteRef {
			out := []warpscout.RouteRef{}
			seen := map[string]bool{}
			if s.tunnelService != nil {
				if m := s.tunnelService.WANModel(); m != nil {
					for _, w := range m.ForUI() {
						if w.Name == "" || seen[w.Name] {
							continue
						}
						seen[w.Name] = true
						label := w.Label
						if label == "" {
							label = w.ID
						}
						if label == "" {
							label = w.Name
						}
						out = append(out, warpscout.RouteRef{
							Name:  w.Name,
							Label: label,
							Kind:  "wan",
							Up:    w.Up,
						})
					}
				}
			}
			if list, err := ops.List(ctx); err == nil {
				for _, t := range list {
					if t.Protected || t.Iface == "" || seen[t.Iface] {
						continue
					}
					if t.IsWarp {
						// Внешний WARP (верхнеуровневый) доступен как маршрут сканера для WARP-in-WARP.
						if t.ViaIface != "" {
							continue
						}
						seen[t.Iface] = true
						out = append(out, warpscout.RouteRef{
							Name:       t.Iface,
							Label:      t.Name,
							Kind:       "warp",
							Up:         t.Running,
							TunnelMode: t.Mode,
							TunnelID:   t.ID,
						})
						continue
					}
					seen[t.Iface] = true
					out = append(out, warpscout.RouteRef{
						Name:  t.Iface,
						Label: t.Name,
						Kind:  "tunnel",
						Up:    t.Running,
					})
				}
			}
			if ops.MasqueStatuses != nil {
				for _, mt := range ops.MasqueStatuses() {
					if mt.Unreadable || mt.Iface == "" || seen[mt.Iface] {
						continue
					}
					seen[mt.Iface] = true
					out = append(out, warpscout.RouteRef{
						Name:       mt.Iface,
						Label:      mt.Name,
						Kind:       "warp",
						Up:         mt.Running,
						TunnelMode: warpscout.TargetMasque,
						TunnelID:   mt.ID,
					})
				}
			}
			return out
		},
		ObfuscationSources: ops.ObfuscationSources,
		UsedIPv4: func(ctx context.Context) []string {
			seen := map[string]bool{}
			for _, ip := range ops.UsedIPv4(ctx) {
				seen[ip] = true
			}
			for _, mt := range store.MasqueTunnels() {
				if mt.AddressV4 != "" {
					seen[mt.AddressV4] = true
				}
			}
			out := make([]string, 0, len(seen))
			for ip := range seen {
				out = append(out, ip)
			}
			sort.Strings(out)
			return out
		},
		SupportsASC3:        ndmsinfo.SupportsWireguardASC3,
		SupportsKernelAWG31: supportsKernelAWG31,
		MasqueRuntime: func() warpscout.MasqueRuntime {
			// Управляемые MASQUE OpkgTun включаются только поверх общего Store,
			// переданного в пул OpkgTun (иначе номера MASQUE не видны пулу).
			if !sharedStore || s.opkgPool == nil {
				return nil
			}
			return api.NewWarpMasqueRuntime(s.opkgPool, s.ndmsCommands, s.ndmsQueries)
		}(),
		MasqueRefChecker: s.checkMasqueReferences,
		UsqueClients:     api.NewUsqueDownloadClients(s.deviceProxySvc, s.downloadSvc),
		OnWatchChanged: func() {
			if h.tunnelsHandler != nil {
				h.tunnelsHandler.PublishTunnelList(context.Background())
			}
		},
	}
	if s.bus != nil {
		deps.Bus = s.bus
	}
	s.warpScout = warpscout.New(deps)
	ops.MasqueStatuses = s.warpScout.MasqueStatuses
	return api.NewWarpScoutHandler(s.warpScout, s.loggingService)
}

// checkMasqueReferences проверяет, что на MASQUE OpkgTunN не ссылаются каскады
// (NativeWG / системные WireGuard-пиры), DNS/статические/клиентские маршруты,
// sing-box outbound'ы и KeenDNS Cloud. При наличии ссылок возвращает ErrTunnelReferenced (HTTP 409);
// при сбое чтения любого источника — fail-closed ошибка.
func (s *Server) checkMasqueReferences(ctx context.Context, tun warpscout.MasqueTunnel) error {
	ndmsName := strings.TrimSpace(tun.NDMSName)
	iface := strings.TrimSpace(tun.Iface)
	sysID := ""
	if ndmsName != "" {
		sysID = "system:" + ndmsName
	}

	matchesIface := func(raw string) bool {
		v := strings.TrimSpace(raw)
		if v == "" {
			return false
		}
		return (ndmsName != "" && v == ndmsName) ||
			(iface != "" && v == iface) ||
			(tun.ID != "" && v == "masque:"+tun.ID)
	}
	matchesRouteTunnel := func(raw string) bool {
		v := strings.TrimSpace(raw)
		if v == "" {
			return false
		}
		return (sysID != "" && v == sysID) ||
			(ndmsName != "" && v == ndmsName) ||
			(iface != "" && v == iface)
	}

	var refs []string
	seen := map[string]bool{}
	addRef := func(ref string) {
		if ref != "" && !seen[ref] {
			seen[ref] = true
			refs = append(refs, ref)
		}
	}

	// 1. Каскады управляемых туннелей (NativeWG / kernel).
	// ListStrict — fail-closed на ошибке чтения/парсинга и без побочного карантина файлов.
	matchedAWGIface := map[string]bool{}
	if s.tunnels != nil {
		list, err := s.tunnels.ListStrict()
		if err != nil {
			return fmt.Errorf("проверка каскадов туннелей: %w", err)
		}
		for i := range list {
			t := &list[i]
			if matchesIface(t.ISPInterface) {
				label := strings.TrimSpace(t.Name)
				if label == "" {
					label = t.ID
				}
				addRef("cascade:" + label)
				if t.Backend == "nativewg" {
					matchedAWGIface[fmt.Sprintf("wireguard%d", t.NWGIndex)] = true
					matchedAWGIface[fmt.Sprintf("nwg%d", t.NWGIndex)] = true
				}
			}
		}
	}

	// 2. Каскады WireGuard-интерфейсов NDMS (включая системные WG и все их пиры).
	// Берём живой снимок /show/interface/ (SnapshotLive=0) мимо 5-минутного кэша WGServers
	// и без stale-on-error, чтобы правки connect via в веб-интерфейсе Keenetic учитывались
	// мгновенно, а сбой RCI всегда приводил к fail-closed отказу удаления.
	if s.ndmsQueries != nil && s.ndmsQueries.Interfaces != nil {
		snap, err := s.ndmsQueries.Interfaces.Snapshot(ctx, ndmsquery.SnapshotLive)
		if err != nil {
			return fmt.Errorf("проверка системных WireGuard-интерфейсов: %w", err)
		}
		recs := snap.Records()
		sort.Slice(recs, func(i, j int) bool { return recs[i].ID < recs[j].ID })
		for i := range recs {
			rec := &recs[i]
			if !strings.EqualFold(rec.Type, "Wireguard") {
				continue
			}
			if matchedAWGIface[strings.ToLower(rec.ID)] ||
				(rec.InterfaceName != "" && matchedAWGIface[strings.ToLower(rec.InterfaceName)]) {
				continue
			}
			raw, ok := snap.Raw(rec.ID)
			if !ok {
				continue
			}
			var wgWrap struct {
				Wireguard struct {
					Peer []struct {
						Via string `json:"via"`
					} `json:"peer"`
				} `json:"wireguard"`
			}
			if err := json.Unmarshal(raw, &wgWrap); err != nil {
				return fmt.Errorf("проверка пиров %s: %w", rec.ID, err)
			}
			matchedRuntime := false
			for _, p := range wgWrap.Wireguard.Peer {
				if matchesIface(p.Via) {
					label := strings.TrimSpace(rec.Description)
					if label == "" {
						label = rec.ID
					}
					addRef("cascade:" + label)
					matchedRuntime = true
					break
				}
			}
			if matchedRuntime {
				matchedAWGIface[strings.ToLower(rec.ID)] = true
			}
		}
		// У остановленных WireGuard-интерфейсов NDMS может не отдавать блок wireguard/peer
		// в /show/interface/, но connect via сохраняется в /show/rc/interface/.
		if s.ndmsQueries.WGServers != nil {
			rcTree, err := s.ndmsQueries.WGServers.InterfaceRCTreeRecent(ctx, 0)
			if err != nil {
				return fmt.Errorf("проверка running-config WireGuard-интерфейсов: %w", err)
			}
			for i := range recs {
				rec := &recs[i]
				if !strings.EqualFold(rec.Type, "Wireguard") {
					continue
				}
				if matchedAWGIface[strings.ToLower(rec.ID)] ||
					(rec.InterfaceName != "" && matchedAWGIface[strings.ToLower(rec.InterfaceName)]) {
					continue
				}
				rcRaw, ok := rcTree[rec.ID]
				if !ok || len(rcRaw) == 0 {
					continue
				}
				var rcWrap struct {
					Wireguard struct {
						Peer []struct {
							Connect json.RawMessage `json:"connect"`
						} `json:"peer"`
					} `json:"wireguard"`
				}
				if err := json.Unmarshal(rcRaw, &rcWrap); err != nil {
					return fmt.Errorf("проверка running-config пиров %s: %w", rec.ID, err)
				}
				for _, p := range rcWrap.Wireguard.Peer {
					if len(p.Connect) == 0 {
						continue
					}
					var conn struct {
						Via string `json:"via"`
					}
					// connect может быть boolean (true) или объектом {"via":"OpkgTunN"}.
					if err := json.Unmarshal(p.Connect, &conn); err == nil && matchesIface(conn.Via) {
						label := strings.TrimSpace(rec.Description)
						if label == "" {
							label = rec.ID
						}
						addRef("cascade:" + label)
						break
					}
				}
			}
		}
	} else if s.systemTunnelService != nil {
		sysList, err := s.systemTunnelService.ListFresh(ctx)
		if err != nil {
			return fmt.Errorf("проверка системных туннелей: %w", err)
		}
		for i := range sysList {
			st := &sysList[i]
			if st.Peer != nil && matchesIface(st.Peer.Via) {
				label := strings.TrimSpace(st.Description)
				if label == "" {
					label = st.ID
				}
				addRef("cascade:" + label)
			}
		}
	}

	// 3. DNS-маршруты на system:OpkgTunN.
	if s.dnsRouteService != nil {
		lists, err := s.dnsRouteService.List(ctx)
		if err != nil {
			return fmt.Errorf("проверка DNS-маршрутов: %w", err)
		}
		for i := range lists {
			l := &lists[i]
			for _, rt := range l.Routes {
				if matchesRouteTunnel(rt.TunnelID) || matchesIface(rt.Interface) || matchesRouteTunnel(rt.Fallback) {
					label := strings.TrimSpace(l.Name)
					if label == "" {
						label = l.ID
					}
					addRef("dns_route:" + label)
					break
				}
			}
		}
	}

	// 4. Статические IP-маршруты на system:OpkgTunN.
	if s.staticRouteService != nil {
		lists, err := s.staticRouteService.List()
		if err != nil {
			return fmt.Errorf("проверка статических маршрутов: %w", err)
		}
		for i := range lists {
			l := &lists[i]
			if matchesRouteTunnel(l.TunnelID) {
				label := strings.TrimSpace(l.Name)
				if label == "" {
					label = l.ID
				}
				addRef("static_route:" + label)
			}
		}
	}

	// 5. Клиентские маршруты на system:OpkgTunN.
	if s.clientRouteService != nil {
		routes, err := s.clientRouteService.List()
		if err != nil {
			return fmt.Errorf("проверка клиентских маршрутов: %w", err)
		}
		for i := range routes {
			r := &routes[i]
			if matchesRouteTunnel(r.TunnelID) {
				label := strings.TrimSpace(r.ClientHostname)
				if label == "" {
					label = strings.TrimSpace(r.ClientIP)
				}
				if label == "" {
					label = r.ID
				}
				addRef("client_route:" + label)
			}
		}
	}

	// 6. Привязанные sing-box outbound'ы (bind_interface == opkgtunN).
	if s.boundOutbounds != nil && iface != "" {
		locs, err := s.boundOutbounds.OutboundsBoundTo(iface)
		if err != nil {
			return fmt.Errorf("проверка выходов sing-box: %w", err)
		}
		for _, loc := range locs {
			addRef(loc)
		}
	}

	// 7. KeenDNS Cloud через этот интерфейс.
	if s.settings != nil {
		st, err := s.settings.Get()
		if err != nil {
			return fmt.Errorf("проверка настроек KeenDNS Cloud: %w", err)
		}
		if st != nil && st.KeenDNSCloud != nil && st.KeenDNSCloud.Enabled && matchesIface(st.KeenDNSCloud.Interface) {
			target := ndmsName
			if target == "" {
				target = iface
			}
			addRef("keendns_cloud:" + target)
		}
	}

	if len(refs) == 0 {
		return nil
	}
	return tunnelservice.ErrTunnelReferenced{
		TunnelID:    tun.ID,
		RouterOther: refs,
	}
}
