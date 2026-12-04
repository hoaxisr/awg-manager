package main

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/netip"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/hoaxisr/awg-manager/frontend"
	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/backup"
	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/diagnostics"
	"github.com/hoaxisr/awg-manager/internal/dnscheck"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/geodata"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/monitoring"
	"github.com/hoaxisr/awg-manager/internal/server"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	singboxcfg "github.com/hoaxisr/awg-manager/internal/singbox/configmerge"
	"github.com/hoaxisr/awg-manager/internal/singbox/dnsrewrite"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/singbox/router/bypassset"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/osdetect"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
)

// setupServer registers routing snapshot providers and constructs the HTTP
// server with its dependency set.
func (a *app) setupServer() {
	// Register routing snapshot providers with catalog. Each returns (data, err);
	// errors cause the section to appear in RoutingSnapshot.Missing so the UI can
	// show a "not loaded" state and offer a refresh action.
	a.catalog.SetSnapshotProvider("dnsRoutes", func(ctx context.Context) (interface{}, error) {
		return a.dnsRouteService.List(ctx)
	})
	a.catalog.SetSnapshotProvider("staticRoutes", func(ctx context.Context) (interface{}, error) {
		return a.staticRouteService.List()
	})
	a.catalog.SetSnapshotProvider("accessPolicies", func(ctx context.Context) (interface{}, error) {
		return a.accessPolicySvc.List(ctx)
	})
	a.catalog.SetSnapshotProvider("policyDevices", func(ctx context.Context) (interface{}, error) {
		return a.accessPolicySvc.ListDevices(ctx)
	})
	a.catalog.SetSnapshotProvider("policyInterfaces", func(ctx context.Context) (interface{}, error) {
		return a.accessPolicySvc.ListGlobalInterfaces(ctx)
	})
	a.catalog.SetSnapshotProvider("clientRoutes", func(ctx context.Context) (interface{}, error) {
		return a.clientRouteService.List()
	})

	var slowHTTPThreshold time.Duration
	if a.slowReqMS > 0 {
		slowHTTPThreshold = time.Duration(a.slowReqMS) * time.Millisecond
	}
	frontendFS, err := frontend.FS()
	if err != nil {
		fmt.Fprintf(os.Stderr, "Failed to load embedded frontend: %v\n", err)
		os.Exit(1)
	}

	// Initialize CDN Dispatcher, Xray Server and TG Web Proxy
	cdnDisp := cdndispatcher.New(cdndispatcher.Config{
		ListenAddr:     ":9009",
		XrayTarget:     "http://127.0.0.1:9008",
		TgTarget:       "http://127.0.0.1:8085",
		PublicHostname: "",
		XrayPathPrefix: "/cdn-bridge",
	})
	if a.ndmsTransportClient != nil {
		cdnDisp.SetRCI(a.ndmsTransportClient)
	}
	a.cdnDispatcher = cdnDisp

	onReload := func() {
		a.bootLog.Info("ingress", "on_reload", "service state changed")
	}

	// Inbound VLESS/XHTTP/FiniteProto always runs on the mandatory C daemon (awgm-xhttpd),
	// independent of whether FIRC or Sing-box is selected as the outbound routing engine.
	a.vlessServerService = vlessserver.New(a.dataDir, onReload)
	a.vlessServerService.SetRealityNetworkInfoProvider(a.realityNetworkInfo)
	if a.fircOp != nil {
		a.vlessServerService.SetFircRoutingOverride(a.fircOp.LoadExtConfig().ServerRouting.IsServerEnabled("vless_xhttp_server"))
	}
	if a.sbOrch != nil {
		a.vlessServerService.SetOrchestrator(a.sbOrch)
	}
	a.tgWebProxyService = tgwebproxy.New(a.dataDir, onReload)
	a.tgWebProxyService.SetAppLogger(a.loggingService)

	// Cross-Component Ingress Coordinator and Crash Recovery
	a.ingressCoordinator = serveringress.New(a.dataDir, a.vlessServerService, a.cdnDispatcher, a.tgWebProxyService)
	if a.fircOp != nil {
		a.ingressCoordinator.SetFircRouting(a.fircOp)
	}
	recoveryErr := a.ingressCoordinator.StartupRecovery(context.Background())
	if recoveryErr != nil {
		a.bootLog.Error("ingress_coordinator", "startup_recovery", recoveryErr.Error())
	}

	recoveryReq, recoveryReason := a.ingressCoordinator.IsRecoveryRequired()
	if recoveryReq {
		a.bootLog.Error("ingress_coordinator", "recovery_required", "skipping ingress service auto-start: "+recoveryReason)
	}

	vlessReq, vlessReason, _ := a.vlessServerService.RecoveryInfo()
	if vlessReq {
		a.bootLog.Error("vlessserver", "recovery_required", "skipping ingress service auto-start: "+vlessReason)
	}

	tgSt := a.tgWebProxyService.GetStatus()
	if tgSt.RecoveryRequired {
		a.bootLog.Error("tgwebproxy", "startup", "initialization entered recovery_required state: "+tgSt.LastStartupError)
	}

	xCfg := a.vlessServerService.GetConfig()

	if err := a.ingressCoordinator.HydrateDispatcherRoutes(context.Background()); err != nil {
		a.bootLog.Error("ingress_coordinator", "hydrate_dispatcher", err.Error())
	}

	dispCfg := a.cdnDispatcher.GetConfig()
	if dispCfg.ListenAddr == "" {
		dispCfg.ListenAddr = ":9009"
	}
	if dispCfg.XrayTarget == "" {
		dispCfg.XrayTarget = "http://127.0.0.1:9008"
	}
	if dispCfg.TgTarget == "" {
		dispCfg.TgTarget = "http://127.0.0.1:8085"
	}
	if xCfg.Enabled && strings.TrimSpace(xCfg.Path) != "" {
		dispCfg.XrayPathPrefix = cdndispatcher.NormalizePathPrefix(xCfg.Path)
	} else if dispCfg.XrayPathPrefix == "" {
		dispCfg.XrayPathPrefix = "/cdn-bridge"
	}
	a.cdnDispatcher.UpdateConfig(dispCfg)

	a.startIngressServices(recoveryReq, recoveryReason, vlessReq, vlessReason)

	if err := a.tgWebProxyService.ReconcileRuntime(); err != nil {
		a.bootLog.Error("tgwebproxy", "reconcile", err.Error())
	}

	// Always ensure in-process Go Multiplexer for Telegram Web Proxy is active if enabled
	a.tgWebProxyService.EnsureMuxRunning()

	a.deferOnExit(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if err := shutdownIngressRuntime(ctx, a.vlessServerService, a.tgWebProxyService, a.cdnDispatcher); err != nil {
			a.bootLog.Error("ingress", "shutdown", err.Error())
		}
	})

	a.srv = server.New(
		server.Config{
			Version:              version,
			FrontendFS:           frontendFS,
			PprofStandaloneAddr:  strings.TrimSpace(a.pprofListen),
			SlowRequestThreshold: slowHTTPThreshold,
		},
		server.Deps{
			TunnelService:       a.tunnelService,
			ExternalService:     a.externalService,
			TestingService:      a.testService,
			Keenetic:            a.keeneticClient,
			Sessions:            a.sessionStore,
			Settings:            a.settingsStore,
			Tunnels:             a.awgStore,
			PingCheckService:    a.pingCheckFacade,
			ProxyRecords:        a.proxyStore,
			LoggingService:      a.loggingService,
			KmodLoader:          a.kmodLoader,
			UpdaterService:      a.updaterService,
			NdmsQueries:         a.ndmsQueries,
			NdmsCommands:        a.ndmsCommands,
			TrafficHistory:      a.trafficHistory,
			DnsRouteService:     a.dnsRouteService,
			StaticRouteService:  a.staticRouteService,
			SystemTunnelService: a.systemTunnelSvc,
			ManagedService:      a.managedService,
			ManagedServiceImpl:  a.managedService,
			NwgOp:               a.nwgOp,
			TerminalManager:     a.terminalManager,
			AccessPolicySvc:     a.accessPolicySvc,
			ClientRouteSvc:      a.clientRouteService,
			Catalog:             a.catalog,
			Orch:                a.orch,
			Bus:                 a.eventBus,
			GeoData:             a.geoDataStore,
			ZapretService:       a.zapretService,
			AutolistService:     a.autolistService,
			// Снимок удалённых объектов Autolist знает router-сервис (его файл
			// данных); a.routerSvc заводит setupRouter — позже setupServer, но
			// раньше setupListen, поэтому читаем поле в момент вызова.
			AutolistRemovedBackupProbe: func(ctx context.Context) (bool, time.Time, error) {
				if a.routerSvc == nil {
					return false, time.Time{}, nil
				}
				return a.routerSvc.AutolistBackupInfo(ctx)
			},
			SingboxHandler:           a.singboxHandler,
			FircHandler:              a.fircHandler,
			VlessServerService:       a.vlessServerService,
			TgWebProxyService:        a.tgWebProxyService,
			CDNDispatcher:            a.cdnDispatcher,
			ServerIngressCoordinator: a.ingressCoordinator,
			SingboxOrch:              a.sbOrch,
			ClashProxy:               a.clashProxy,
			SingboxConnsHandler:      a.singboxConnsHandler,
			MonitoringService:        a.monitoringService,
			McpKeys:                  a.mcpKeys,
			SingboxSubMembers: func() []diagnostics.SingboxSubMember {
				subs := a.subSvc.List()
				out := make([]diagnostics.SingboxSubMember, 0, len(subs)*2)
				for _, sub := range subs {
					activeKnown := sub.ActiveMember != ""
					for _, tag := range sub.MemberTags {
						out = append(out, diagnostics.SingboxSubMember{
							Tag:         tag,
							ListenPort:  int(sub.ListenPort),
							Enabled:     sub.Enabled,
							Active:      activeKnown && sub.ActiveMember == tag,
							ActiveKnown: activeKnown,
						})
					}
				}
				return out
			},
			SingboxConfigPreview: func() (string, error) {
				return singboxcfg.MergeDir(a.sbOrch.ConfigDir())
			},
			OrphanIfaces:          orphanIfaces(a.opkgPool, a.ndmsQueries.Interfaces),
			OrphanIfacesExclusive: orphanIfacesExclusive(a.opkgPool, a.ndmsQueries.Interfaces),
			OrphanNDMS:            orphanNDMS{confirmingOpkgTun{a.ndmsCommands.Interfaces, a.ndmsQueries.Interfaces}, a.backendImpl},
			ForeignIfaces: &foreignIfaces{
				settings:  a.settingsStore,
				pool:      a.opkgPool,
				ndmsNames: ndmsSystemNames(a.ndmsQueries.Interfaces),
				// a.routerSvc заводит setupRouter — позже setupServer, но
				// раньше setupListen, поэтому читаем его в момент вызова.
				boundBy: func(ctx context.Context) (map[string]bool, error) {
					return routerDirectBinds(ctx, a.routerSvc)
				},
				orphans: orphanIfaces(a.opkgPool, a.ndmsQueries.Interfaces),
				sysNet:  "/sys/class/net",
			},
			ObfuscatorRelayChanged: obfuscatorRelayChanged(a.settingsStore, a.awgStore, a.nwgOp.RestartObfuscatorRelay,
				func(id string) bool { return a.obfDispatcher != nil && a.obfDispatcher.Alive(id) },
				&a.obfKmodTripped, logging.NewScopedLogger(a.loggingService, logging.GroupTunnel, logging.SubOps)),
		},
	)

	a.srv.SetSingboxOperator(a.singboxOp)

}

// obfuscatorRelayChanged — хук выключателя ядро/процесс (спека §4.8): живые
// Phobos-релеи переезжают на новый бэкенд сразу, не дожидаясь следующего
// Start; неподнятым бэкенд выберет их Start. Возврат к ядру снимает отметку
// сторожа (§4.9) — и в настройках, и в памяти: пользователь сам решил
// попробовать снова. Зовётся обработчиком настроек в горутине; restart
// берёт лок туннеля сам.
//
// F478: прогоны сериализованы, а значение выключателя берётся из стора, а не
// из аргумента — быстрое true→false, отработавшее в обратном порядке, всё
// равно сходится к последнему записанному. F477 M6: туннель, занятый
// оркестратором, получает повтор, а не остаётся на старом бэкенде до Start.
func obfuscatorRelayChanged(settings *storage.SettingsStore, tunnels *storage.AWGTunnelStore,
	restart func(ctx context.Context, tunnelID string) error, alive func(tunnelID string) bool,
	tripped *atomic.Bool, log *logging.ScopedLogger) func() {
	var mu sync.Mutex
	return func() {
		mu.Lock()
		defer mu.Unlock()
		if !settings.IsObfuscatorRelayProcess() {
			tripped.Store(false)
			if err := settings.ClearObfuscatorKmodTripped(); err != nil {
				log.Warn("obfuscator", "", "отметка сторожа не снята: "+err.Error())
			}
		}
		list, err := tunnels.List()
		if err != nil {
			log.Warn("obfuscator", "", "смена бэкенда релея: "+err.Error())
			return
		}
		for i := range list {
			t := &list[i]
			if t.Enabled && t.Obfuscator != nil && t.Obfuscator.Flavor == storage.ObfuscatorFlavorPhobos && alive(t.ID) {
				err := restart(context.Background(), t.ID)
				for i := 0; i < obfRelayBusyRetries && errors.Is(err, tunnel.ErrOperationInProgress); i++ {
					time.Sleep(obfRelayBusyDelay)
					err = restart(context.Background(), t.ID)
				}
				if err != nil {
					log.Warn("obfuscator", t.ID, "смена бэкенда релея: "+err.Error())
				}
			}
		}
	}
}

// ponytail: фиксированный повтор; занятость дольше ~10 с — Warn, бэкенд
// выберет следующий Start туннеля.
var (
	obfRelayBusyRetries = 5
	obfRelayBusyDelay   = 2 * time.Second
)

// setupDeviceProxy wires awg-outbounds, the device-proxy service and the
// shared download service (+ geo/dns refresh schedulers, installer
// auto-migration).
func (a *app) setupDeviceProxy() {
	// systemTunnelDPAdapter bridges Keenetic NativeWG tunnels (from NDMS)
	// into both awgoutbounds (canonical tag writer) and deviceproxy
	// (SystemTunnelQuery — kept for its List interface in adapters).
	systemTunnelDPAdapter := deviceproxy.NewSystemTunnelAdapter(a.systemTunnelSvc)

	// awgoutbounds — canonical writer of AWG-direct outbounds in
	// config.d/15-awg.json. Sources managed AWG tunnels from storage
	// and system (NativeWG) tunnels via the deviceproxy adapter.
	// Must be constructed before deviceProxySvc so we can pass it as
	// AWGOutbounds dep (deviceproxy now queries tags instead of enumerating).
	a.awgoutboundsSvc = awgoutbounds.NewService(awgoutbounds.Deps{
		AWGTunnels:     newAWGStoreAdapter(a.awgStore),
		SystemTunnels:  newSystemTunnelStoreAdapter(systemTunnelDPAdapter),
		ManagedServers: newSettingsManagedServersAdapter(a.settingsStore),
		Singbox:        newAwgoutboundsSingboxAdapter(a.singboxOp, a.sbOrch),
		AppLog:         logging.NewScopedLogger(a.loggingService, logging.GroupRouting, logging.SubAWGOutbounds),
		Bus:            a.eventBus,
		Orch:           a.sbOrch,
		ShouldWrite:    a.singboxOp.IsPresent,
	})
	awgoutboundsUnsub := a.awgoutboundsSvc.SubscribeBus(context.Background())
	a.deferOnExit(awgoutboundsUnsub)
	// Boot reconcile — populates 15-awg.json before sing-box starts so
	// the merged config.d is consistent on first read. Reload-free.
	if err := a.awgoutboundsSvc.Reconcile(context.Background()); err != nil {
		a.bootLog.Warn("awgoutbounds-reconcile", "", err.Error())
	}

	// Device-proxy service — LAN-facing SOCKS/HTTP proxy managed through
	// sing-box. See docs/superpowers/specs/2026-04-24-device-proxy-design.md.
	deviceProxyStore := deviceproxy.NewStore(filepath.Join(a.dataDir, "deviceproxy.json"))
	deviceProxySingboxAdapter := deviceproxy.NewSingboxAdapter(a.singboxOp)
	deviceProxySingboxAdapter.SetOrch(a.sbOrch)
	deviceProxySingboxAdapter.SetShouldWrite(a.singboxOp.IsPresent)

	subOutboundsAdapter := &deviceproxySubscriptionOutboundsAdapter{src: a.subSvc}

	a.deviceProxySvc = deviceproxy.NewService(deviceproxy.Deps{
		Store:                 deviceProxyStore,
		Singbox:               deviceProxySingboxAdapter,
		SubscriptionOutbounds: subOutboundsAdapter,
		NDMSQuery:             deviceproxy.NewNDMSAdapter(a.ndmsQueries),
		Bus:                   a.eventBus,
		AWGOutbounds:          &deviceproxyAWGOutboundsAdapter{src: a.awgoutboundsSvc},
		AppLogger:             a.loggingService,
	})
	// Reflect deviceproxy storage state into the orchestrator slot so
	// the saved Enabled flag matches the on-disk active/disabled
	// location of 12-deviceproxy.json from boot.
	_ = a.sbOrch.SetEnabled(singboxorch.SlotDeviceProxy, deviceProxyStore.Get().Enabled)
	a.deviceProxySvc.SetTunnelInboundPorts(func() []int {
		cfg, err := a.singboxOp.LoadCurrentConfig()
		if err != nil {
			return nil
		}
		ports := []int{}
		for _, t := range cfg.Tunnels() {
			if t.ListenPort > 0 {
				ports = append(ports, t.ListenPort)
			}
		}
		return ports
	})
	// NB: и подписка на шину (SubscribeBus), и начальный boot-Reconcile
	// device-proxy выполняются НИЖЕ, после SetRouterOutbounds — Reconcile
	// выключает инстансы с отсутствующими в каталоге outbound'ами, и без
	// каталога роутера он на каждой загрузке стирал бы выбор router-композита
	// (vpn/vpn2) у инстансов (issue #465). Ранняя подписка оставляла бы окно:
	// событие tunnels/subscriptions в нём триггерило бы Reconcile с nil-каталогом
	// роутера → та же потеря композитов.
	sharedDownloadSvc := downloader.NewSettingsBackedService(
		a.deviceProxySvc,
		a.singboxOp,
		a.subSvc,
		a.settingsStore,
		a.awgStore,
	)
	a.geoRefreshScheduler = geodata.NewGeoRefreshScheduler(
		a.geoDataStore, a.settingsStore, a.loggingService,
		func(ctx context.Context) (*http.Client, string, func(), error) {
			lease, err := sharedDownloadSvc.ResolveClient(ctx, nil)
			if err != nil {
				return nil, "", nil, err
			}
			return lease.Client, lease.Route.DisplayName(), lease.Close, nil
		},
	)
	a.downloadSvc = sharedDownloadSvc
	a.dnsRouteService.SetDownloader(&dnsRouteDownloaderAdapter{svc: sharedDownloadSvc})
	a.dnsRefreshScheduler.Start()
	a.geoRefreshScheduler.Start()
	a.updaterService.SetDownloader(sharedDownloadSvc)
	a.updaterService.SetFeatures(a.usageFeatures)
	a.updaterService.Start()
	a.deferOnExit(a.updaterService.Stop)
	if a.singboxInstaller != nil {
		a.singboxInstaller.SetDownloader(&installerDownloaderAdapter{svc: sharedDownloadSvc})
		// Auto-migration goroutine: when legacy sing-box-naive opkg
		// package is present but managed binary is missing, run the
		// jump from opkg → managed in the background. Failures keep
		// awg-manager on the legacy install — retry happens on next boot.
		go func() {
			ctx := context.Background()
			if a.singboxInstaller.HasManagedBinary() {
				return // managed binary already in place
			}
			if !a.singboxInstaller.IsLegacyOpkgInstalled(ctx) {
				return // nothing to migrate
			}
			// Skip migration if there is not enough disk space — GetStatus
			// will surface InstallStateMissingNoSpace automatically; no
			// point burning bandwidth on a download that will fail.
			if a.singboxInstaller.EvaluateInstallState("").NoSpace() {
				a.bootLog.Warn("singbox-auto-migration", "", "skipped: not enough disk space")
				return
			}
			lc := &operatorLifecycle{op: a.singboxOp}
			if err := a.singboxInstaller.Migrate(ctx, lc); err != nil {
				a.bootLog.Warn("singbox-auto-migration", "", "deferred: "+err.Error())
			}
		}()
	}

	a.srv.SetPresetCatalog(a.presetCatalog)
	a.srv.SetDeviceProxyService(a.deviceProxySvc)
	a.srv.SetDownloadService(sharedDownloadSvc)
	// Note: legacy awg-* outbound cleanup happens lazily on first
	// deviceproxy CRUD via pruneAWGOutbounds(nil) inside EnsureDeviceProxy.
	// We deliberately do NOT call ForceApply on boot: it writes the slot
	// and arms a reload, which spuriously starts sing-box even when both
	// the deviceproxy and the router engine are disabled — once started,
	// only an explicit Stop call (no UI today) brings it back down.
	// (Прежде это шло через ApplyConfig → startAndWait; путь снят, но
	// причина не звать ForceApply на буте осталась той же.) Reconcile already handles cleanup on the next legitimate
	// trigger; the migration tax is at most one stale file fragment that
	// gets stripped on the next Save/Enable.
	a.srv.SetNDMSDispatcher(a.ndmsDispatcher)
	a.srv.SetHookSink(a.ndmsHookSink)
	a.srv.SetNDMSTransport(a.ndmsTransportClient)
	a.srv.SetNDMSSaveCoordinator(a.ndmsSaveCoord)
	a.srv.SetMetricsPoller(a.ndmsMetricsPoller)

}

// routerDirectBinds — имена ядра, к которым привязан direct-выход роутера.
func routerDirectBinds(ctx context.Context, svc *router.ServiceImpl) (map[string]bool, error) {
	obs, err := svc.ListCompositeOutbounds(ctx)
	if err != nil {
		return nil, err
	}
	set := make(map[string]bool)
	for _, o := range obs {
		if o.Type == "direct" && o.BindInterface != "" {
			set[o.BindInterface] = true
		}
	}
	return set, nil
}

// setupRouter builds the sing-box router service with its adapters,
// the geoip bypass set, subscription scheduler/handler and the remaining
// sing-box HTTP handlers.
func (a *app) setupRouter() {
	// Порты инбаундов sb-router лежат внутри эфемерного диапазона ядра
	// (49000-61001 на Keenetic), поэтому исходящее соединение может занять
	// их в окно рестарта sing-box и уронить старт с EADDRINUSE (#762).
	if err := router.ReserveListenPorts(); err != nil {
		logging.NewScopedLogger(a.loggingService, logging.GroupRouting, logging.SubSingboxRouter).
			Warn("reserve-ports", "", "зарезервировать порты инбаундов: "+err.Error())
	}
	bindableAdapter := &routerWANInterfaceAdapter{store: a.ndmsQueries.Interfaces, nativeProxies: a.singboxOp.ListNativeProxies,
		foreign: a.settingsStore.GetForeignInterfaces, sysNet: "/sys/class/net"}
	routerSvc := router.NewService(router.Deps{
		KeenDNSRelayEndpoints: func(ctx context.Context) ([]netip.AddrPort, error) {
			if a.ndmsQueries.KeenDNS == nil {
				return nil, nil
			}
			info, err := a.ndmsQueries.KeenDNS.Get(ctx)
			if err != nil || info == nil || !info.Enabled {
				return nil, err
			}
			var endpoints []netip.AddrPort
			for _, relay := range info.RelayEndpoints {
				if relay.Addr().Is4() {
					endpoints = append(endpoints, relay)
				}
			}
			return endpoints, nil
		},
		KeenDNSCloudSnapshot: func(ctx context.Context) (router.KeenDNSCloudSnapshot, error) {
			if a.ndmsQueries.KeenDNS == nil {
				return router.KeenDNSCloudSnapshot{}, nil
			}
			info, err := a.ndmsQueries.KeenDNS.Get(ctx)
			if err != nil || info == nil || !info.Enabled {
				return router.KeenDNSCloudSnapshot{}, err
			}
			snap := router.KeenDNSCloudSnapshot{
				Enabled:      true,
				RelayIPs:     slices.Clone(info.RelayIPs),
				RelayDomains: slices.Clone(info.RelayDomains),
			}
			for _, relay := range info.RelayEndpoints {
				if relay.Addr().Is4() {
					snap.RelayEndpoints = append(snap.RelayEndpoints, relay)
				}
			}
			return snap, nil
		},
		CloudOutboundActive: func(_ context.Context, tag string) (string, error) {
			if a.singboxOp == nil || a.singboxOp.Clash() == nil {
				return "", nil
			}
			return a.singboxOp.Clash().SelectorActive(tag)
		},
		AppLog:                 a.loggingService,
		Settings:               a.settingsStore,
		Singbox:                a.singboxOp,
		Policies:               &routerAccessPolicyAdapter{svc: a.accessPolicySvc},
		Events:                 a.eventBus,
		Bus:                    a.eventBus,
		AWGTags:                &routerAWGTagAdapter{src: a.awgoutboundsSvc, awg3: a.awg3Svc},
		AWGOutboundsRefresh:    a.awgoutboundsSvc.Reconcile,
		SingboxTunnels:         &routerSingboxTunnelAdapter{src: a.singboxOp},
		SubscriptionComposites: router.NewSubscriptionCompositesAdapter(a.subAdapter),
		Orch:                   a.sbOrch,
		WANInterfaces:          &routerWANInterfaceAdapter{store: a.ndmsQueries.Interfaces},
		BindableInterfaces:     bindableAdapter,
		IngressResolver:        &routerIngressResolverAdapter{store: a.ndmsQueries.Interfaces},
		PresetCatalog:          a.presetCatalog,
		GeoData:                a.geoDataStore,
		GeoTagCounts:           a.geoDataStore,
		OpkgTun:                confirmingOpkgTun{a.ndmsCommands.Interfaces, a.ndmsQueries.Interfaces},
		StaticRoutes:           &routerStaticRouteAdapter{routes: a.ndmsCommands.Routes, ifaces: a.ndmsQueries.Interfaces},
		OpkgTunIndices:         &routerOpkgTunIndexAdapter{store: a.ndmsQueries.Interfaces},
		SwapGate:               a.swapGate,
		// ОБЩИЙ пул, один на процесс и на все четыре подсистемы. Своя
		// удерживающая запись из состава НЕ вычитается: режим узнаёт свой
		// номер по ключу держателя, и пул отдаёт его пину по совпадению
		// ключа. Прежнее вычитание ломалось на смене режима — номер там
		// принадлежит ДРУГОМУ режиму, и вычитать было нечего.
		OpkgTunPool:   a.opkgPool,
		OpkgTunScan:   opkgTunScanner(a.ndmsQueries.Interfaces),
		DefaultRoute:  confirmingDefaultRoute{a.ndmsCommands.Routes, a.ndmsQueries.Interfaces},
		SegmentNAT:    confirmingSegmentNAT{a.ndmsCommands.NAT, a.ndmsQueries.Interfaces},
		Segments:      &routerSegmentDetailsAdapter{store: a.ndmsQueries.Interfaces},
		RunningConfig: a.ndmsQueries.RunningConfig,
		NATState:      &routerNATStateAdapter{nat: a.ndmsQueries.NAT, static: a.ndmsQueries.StaticNAT},
		// *RouteStore satisfies DefaultGatewayResolver directly.
		DefaultGateway:         a.ndmsQueries.Routes,
		FakeIPTun:              router.DefaultFakeIPTunParams(),
		CacheDBPath:            a.singboxOp.CacheDBPath,
		ApplyCacheFileLocation: a.singboxOp.ApplyCacheFileLocation,
		// Синхронный мост «роутер → device-proxy»: после перепарковки слотов
		// маршрутизации (Enable/Disable/смена режима) слот 30 перегенерируется
		// ДО ближайшего reload — селекторы device-proxy деградируют ссылки на
		// недоступные композиты до их default-членов (и восстанавливают их при
		// включении), вместо того чтобы prune оркестратора молча вырезал
		// vpn/vpn2 и sing-box увёл трафик в произвольный член (issue #465).
		OnRoutingSlotsChanged: func() {
			if err := a.deviceProxySvc.ApplyInstances(context.Background()); err != nil {
				logging.NewScopedLogger(a.loggingService, logging.GroupRouting, logging.SubDeviceProxy).
					Warn("router-slots-changed", "", "re-apply device-proxy instances: "+err.Error())
			}
		},
	})
	a.routerSvc = routerSvc
	routerSvc.WireCoverageIndexRemoteCache()
	a.subSvc.SetBindInterfaceValidator(subscriptionBindValidator{adapter: bindableAdapter})
	// Health-check бинаря ipset пишет вердикты в журнал (битый Entware-бинарь
	// вида «libc.so: cannot open shared object file» иначе виден только как
	// молчаливые exit 127 на каждой команде). До подключения логгер nil-safe.
	bypassset.SetHealthLogger(logging.NewScopedLogger(a.loggingService, logging.GroupRouting, logging.SubBypassSet))
	// Содержимое bypass-набора выведено из .dat-файлов: их обновление/удаление
	// обязано пересобирать набор (сам триггер — no-op вне tproxy и без тегов).
	a.geoDataStore.SetOnChange(func() {
		routerSvc.TriggerBypassSetPopulate()
		routerSvc.InvalidateCoverageIndex()
	})
	a.srv.SetBypassSetHandler(api.NewBypassSetHandler(routerSvc, a.loggingService))

	cascadeRefs := &cascadeRefChecker{sub: a.subSvc, op: a.singboxOp}
	cascadeVal := &cascadeDetourValidator{app: a}
	a.singboxOp.SetOutboundReferenceRenamer(&cascadeOutboundRenamer{
		router:   routerSvc,
		sub:      a.subSvc,
		tagInUse: a.cascadeTagInUse,
	})
	a.singboxOp.SetBeforeStop(routerSvc.DetachCloudOutput)
	a.singboxOp.SetAfterStop(routerSvc.ParkIfManuallyStopped)
	// Планировщик роутера создаётся ниже; к первому запуску по кнопке он есть.
	a.singboxOp.SetAfterStart(singboxAfterStart(routerSvc.ReconcileCloudOutput, func() {
		if a.routerScheduler != nil {
			a.routerScheduler.Wake()
		}
	}))
	a.tunnelService.SetAWGSyncer(a.awgoutboundsSvc)
	a.tunnelService.SetDeviceProxyRefChecker(a.deviceProxySvc)
	a.tunnelService.SetRouterRefChecker(routerSvc)
	a.tunnelService.SetCascadeRefChecker(cascadeRefs)
	a.singboxHandler.SetOutboundRefCheckers(a.deviceProxySvc, routerSvc)
	a.singboxHandler.SetCascadeRefChecker(cascadeRefs)
	a.singboxHandler.SetBindValidator(subscriptionBindValidator{adapter: bindableAdapter}.ValidateBindInterface)
	a.singboxHandler.SetEgressOptionsProvider(a.listEgressOptions)
	a.singboxHandler.SetCascadeIfaceResolver(a.resolveDetourIface)
	a.subSvc.SetDetourValidator(cascadeVal)
	a.subSvc.SetOutboundAvailability(a.cascadeOutboundAvailable)
	a.subSvc.SetEgressTransportResolver(a)
	a.subSvc.SetGraphChecker(func(overrides []subscription.EdgeOverride) error {
		return a.checkCascadeGraph(overrides)
	})
	a.singboxOp.SetCascadeValidator(func(ctx context.Context, tag, detour string) error {
		return cascadeVal.ValidateDetour(ctx, []string{tag}, detour)
	})
	a.singboxOp.SetCascadeAvailability(a.cascadeOutboundAvailable)
	if a.awgoutboundsSvc != nil {
		a.awgoutboundsSvc.SetOnAfterSync(a.reconcileCascadeDetours)
	}
	if err := a.reconcileCascadeDetours(context.Background()); err != nil {
		a.bootLog.Warn("cascade-reconcile", "", err.Error())
	}
	a.deviceProxySvc.SetRouterOutbounds(&deviceproxyRouterOutboundsAdapter{src: routerSvc, foreign: a.settingsStore.GetForeignInterfaces})
	a.deviceProxySvc.SetCascadeDegradedChecker(a.isCascadeTargetDegraded)
	// Initial reconcile on boot — idempotent, brings config.json in sync
	// with storage + current tunnel set. Runs strictly AFTER
	// SetRouterOutbounds (см. комментарий у SubscribeBus выше): каталог
	// роутера должен быть виден, иначе Reconcile считает router-композиты
	// удалёнными и выключает ссылающиеся на них инстансы.
	if err := a.deviceProxySvc.Reconcile(context.Background()); err != nil {
		a.bootLog.Warn("deviceproxy-reconcile", "", err.Error())
	}
	// Подписка на шину — строго ПОСЛЕ SetRouterOutbounds + boot-Reconcile:
	// ранняя подписка запускала бы Reconcile по событию ещё без каталога
	// роутера (см. NB выше). События, опубликованные до этой строки, терять
	// безопасно: это инвалидации состояния (не рёбра), потребители перечитывают
	// его целиком, а boot-Reconcile строкой выше уже учёл текущее состояние.
	deviceProxyUnsub := a.deviceProxySvc.SubscribeBus(context.Background())
	a.deferOnExit(deviceProxyUnsub)
	routerStartupLog := logging.NewScopedLogger(a.loggingService, logging.GroupRouting, logging.SubSingboxRouter)
	go func() {
		// Startup-only: reap rule-set artifacts (rule-sets/inline, rule-sets/dat)
		// orphaned by deletes/renames on older AWGM versions that never cleaned
		// them up (issue #448). Steady-state GC runs after each ApplyStaging.
		routerSvc.GCRuleSetArtifacts()
		// Reconcile сам реапает fakeip-сирот (ReapOrphanedFakeIPTun) на каждом
		// тике, включая этот стартовый — отдельный вызов не нужен.
		if err := routerSvc.Reconcile(context.Background()); err != nil {
			routerStartupLog.Error("reconcile", "startup", err.Error())
		}
	}()
	a.routerScheduler = router.NewScheduler(routerSvc, a.settingsStore)
	a.routerScheduler.Start()
	a.srv.SetWANChangeNudge(a.routerScheduler.Nudge)

	// Late-bind sing-box / router / Clash deps into the monitoring scheduler.
	// monitoringService is constructed early (line ~421) so the matrix can
	// include Keenetic-native tunnels; singboxOp + routerSvc + clashProxy
	// are constructed later in the bootstrap, hence the deferred wiring.
	a.monitoringService.SetSingboxTunnels(&monitoringSingboxTunnelAdapter{op: a.singboxOp, sub: a.subSvc})
	a.monitoringService.SetComposites(&monitoringCompositesAdapter{svc: routerSvc})
	a.monitoringService.SetClashState(monitoring.NewClashState(a.clashProxy.ClashBaseURL, nil))
	a.monitoringService.SetSingboxDelay(a.singboxOp.Clash())

	singboxRouterHandler := api.NewSingboxRouterHandler(routerSvc, a.loggingService)
	singboxRouterHandler.SetOutboundRefCheckers(a.deviceProxySvc, routerSvc)
	singboxRouterHandler.SetCascadeRefChecker(cascadeRefs)
	singboxRouterHandler.SetEventBus(a.eventBus)
	if a.autolistService != nil {
		// Teardown объектов Autolist запрещён, пока сателлит отвечает: он
		// воссоздаёт объекты следующей записью (проверка — HTTP /status).
		singboxRouterHandler.SetAutolistRunningProbe(func(r *http.Request) bool {
			return a.autolistService.GetStatus(r.Context()).Running
		})
	}
	a.wireFircEngineCoordinator()
	singboxRouterHandler.SetOnSettingsUpdated(a.syncFircFromRouterSettings)
	a.srv.SetSingboxRouterHandler(singboxRouterHandler)
	// Атрибуция tproxy-потоков на странице соединений: connmark == PolicyMark
	// активной sb-router-политики. Кэшируется внутри connections.Service (60s).
	//
	// Гейт по Enabled, а не по Active: марка политики от того, стоит ли дефолт
	// в её таблице, не зависит, а Active с #932 учитывает и это. Иначе ровно в
	// инциденте, который панель теперь показывает, отваливался бы соседний
	// инструмент наблюдения — страница соединений теряла бы атрибуцию потоков.
	a.srv.SetConnectionsMarkProvider(func(ctx context.Context) (string, bool) {
		st, err := routerSvc.GetStatus(ctx)
		if err != nil || !st.Enabled || st.PolicyMark == "" {
			return "", false
		}
		return st.PolicyMark, true
	})
	a.srv.SetSingboxFakeIPConfigHandler(api.NewSingboxFakeIPConfigHandler(routerSvc, a.loggingService))
	mergedAWGOutbounds := &awg3MergedAWGOutbounds{inner: a.awgoutboundsSvc, awg3: a.awg3Svc}
	a.srv.SetAWGOutboundsHandler(api.NewAWGOutboundsHandler(mergedAWGOutbounds))
	// AWG3 endpoint import/CRUD. Wired here (not setupSingbox) because the
	// rename-conflict check needs routerSvc's ListRules, only built in this phase.
	awg3Handler := api.NewAwg3Handler(a.awg3Store, a.awg3Svc, routerSvc, a.loggingService)
	// Same merged catalog the rule-editor dropdown uses — lets import/rename
	// reject a tag already taken by any outbound early with a clear message.
	awg3Handler.SetOutboundTagLister(mergedAWGOutbounds)
	awg3Handler.SetCascadeRefChecker(cascadeRefs.HasAny)
	a.srv.SetAwg3Handler(awg3Handler)
	a.srv.SetSingboxConfigHandler(api.NewSingboxConfigHandler(a.sbOrch.ConfigDir))
	// Эксперт-редактор конфигурации: обзор слотов config.d + draft-пайплайн
	// пользовательского слота 90-user.json (единственный слот без продюсера).
	a.srv.SetSingboxConfigEditorHandler(api.NewSingboxConfigEditorHandler(a.sbOrch, a.loggingService))
	// Зеркало inbound'ов merged-конфига: per-slot чтение config.d с атрибуцией
	// источника (подписка/группа/туннель/device-proxy/QoS/движок). Резолверы
	// nil-safe — при частичном bootstrap источник деградирует до слота.
	a.srv.SetSingboxInboundsHandler(api.NewSingboxInboundsHandler(api.SingboxInboundsDeps{
		ConfigDir: a.sbOrch.ConfigDir,
		Subscriptions: func() []subscription.Subscription {
			if a.subStore == nil {
				return nil
			}
			return a.subStore.List()
		},
		Groups: func() []subscription.AggregateGroup {
			if a.subGroupStore == nil {
				return nil
			}
			return a.subGroupStore.List()
		},
		DeviceProxyInstances: func() []deviceproxy.Instance {
			return a.deviceProxySvc.GetSnapshot().Instances
		},
		NDMSProxyEnabled: a.settingsStore.IsSingboxNDMSProxyEnabled,
	}))

	proxiesHandler := api.NewSingboxProxiesHandler(
		a.clashProxy.ClashBaseURL,
		func() map[string]struct{} {
			out, _ := routerSvc.ListCompositeOutbounds(context.Background())
			set := make(map[string]struct{}, len(out))
			for _, o := range out {
				set[o.Tag] = struct{}{}
			}
			return set
		},
		nil,
	)
	a.srv.SetSingboxProxiesHandler(proxiesHandler)

	// Wire subscription handler + start refresh scheduler.
	// subSvc and subAdapter are constructed earlier (after sbOrch.Bootstrap).
	subSched := subscription.NewScheduler(a.subStore, func(ctx context.Context, id string) error {
		_, err := a.subSvc.Refresh(ctx, id)
		return err
	})
	subSched.SetAppLogger(a.loggingService)
	subSched.Start(context.Background())
	subHandler := api.NewSubscriptionHandler(a.subSvc, a.singboxOp, a.loggingService)
	subHandler.SetTunnelCreator(a.singboxOp)
	subHandler.SetNDMSProxyToggler(a.settingsStore)
	subHandler.SetOutboundRefCheckers(a.deviceProxySvc, routerSvc)
	subHandler.SetCascadeRefChecker(cascadeRefs)
	subHandler.SetCascadeIfaceResolver(a.resolveDetourIface)
	// Прокси для устройств вписывает группы подписок сам и пересобирается, его
	// слот не в счёт.
	subHandler.SetLeftoverRefs(func(tags []string) []string {
		found, err := a.sbOrch.ReferencedAmong(singboxorch.SlotDeviceProxy, tags)
		if err != nil {
			return nil
		}
		out := make([]string, 0, len(found))
		for tag := range found {
			out = append(out, tag)
		}
		sort.Strings(out)
		return out
	})
	a.srv.SetSubscriptionHandler(subHandler)
	a.srv.AddShutdownHook(subSched.Stop)

}

func assertProductionWiring(a *app) error {
	if a.fircOp != nil && !a.fircOp.HasProductionEngineHooks() {
		return errors.New("fircOp production engine-switch hooks must be configured before serving routes")
	}
	if a.fircHandler != nil && !a.fircHandler.HasInstaller() {
		return errors.New("fircHandler OnDemandInstaller must be configured before serving routes")
	}
	return nil
}

// setupListen wires DNS rewrites, selects the HTTP port, applies the
// listen spec and logs startup.
func (a *app) setupListen() {
	if err := assertProductionWiring(a); err != nil {
		panic(err)
	}
	// DNS Rewrites — sing-box slot 17-dns-rewrites.json.
	dnsRewriteStorePath := filepath.Join(a.dataDir, "dns_rewrites.json")
	dnsRewriteStore := storage.NewDNSRewriteStore(dnsRewriteStorePath)
	dnsRewriteSvc := dnsrewrite.NewService(dnsRewriteStore, &dnsRewriteOrchAdapter{orch: a.sbOrch})
	a.dnsRewriteSvc = dnsRewriteSvc
	if err := dnsRewriteSvc.Resync(); err != nil {
		a.bootLog.Warn("dnsrewrite-resync", "", err.Error())
	}
	a.srv.SetDNSRewritesHandler(api.NewDNSRewritesHandler(dnsRewriteSvc, a.loggingService))
	// keendns preset → имена KeenDNS резолвит сам роутер, а его адреса идут
	// мимо sing-box. Прежняя подмена FQDN на LAN IP ломала доступ к морде
	// роутера по имени KeenDNS (issue #729).
	if a.routerSvc != nil {
		a.routerSvc.SetKeenDNSPreset(
			keenDNSInfoAdapter{
				keendns:  a.ndmsQueries.KeenDNS,
				dnsProxy: a.ndmsQueries.DNSProxyStatus,
			},
			dnsRewriteSvc,
		)
		// Догоняющий sync: startup-Reconcile (setupRouter) стартовал раньше
		// SetKeenDNSPreset и мог увидеть nil-syncer. В горутине и с ctx —
		// синхронный вызов ходит в NDMS и до 30с держал бы a.serve().
		go func() {
			ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
			defer cancel()
			a.routerSvc.SyncKeenDNSPreset(ctx)
		}()
	}

	// Boot status: 0 = booting, 1 = done. Used by /api/system/info.
	a.srv.SetBootStatusFunc(func() bool { return atomic.LoadInt32(&a.bootDone) == 0 })

	// Get port from settings, with fallback logic
	selectedPort := a.settings.Server.Port
	if selectedPort == 0 || !server.IsPortFree(selectedPort) {
		var err error
		selectedPort, err = a.srv.FindFreePort(a.settings.Server.Port)
		if err != nil {
			fmt.Fprintf(os.Stderr, "Failed to find free port: %v\n", err)
			os.Exit(1)
		}
	}

	// Persist actual port in settings so postinst / status / hooks show the right URL.
	if selectedPort != a.settings.Server.Port {
		fmt.Fprintf(os.Stderr, "Warning: port %d occupied, using port %d\n", a.settings.Server.Port, selectedPort)
		_ = a.settingsStore.Update(func(cur *storage.Settings) error {
			cur.Server.Port = selectedPort
			return nil
		})
		// Update публикует новую запись — прежний указатель на неё уже не
		// смотрит, а ниже по проводке настройки читают именно через него.
		if refreshed, err := a.settingsStore.Get(); err == nil {
			a.settings = refreshed
		}
	}

	// Bind-адреса применяет мультилистенер-менеджер (server/listen.go):
	// по IPv4 на каждый интерфейс из настроек (пусто = 0.0.0.0) +
	// безусловный loopback (реверс-прокси NDMS, health-пробы, спасательный
	// люк). Интерфейс без IP на boot пропускается — heal-тикер добиндит.
	a.srv.SetListenSpec(server.ListenSpec{Port: selectedPort, Interfaces: a.settings.Server.Interfaces})

	// DNS routing diagnostics
	dnsCheckService := dnscheck.NewService(
		a.ndmsTransportClient,
		a.ndmsQueries.Hotspot,
		a.ndmsQueries.IPHost,
		a.ndmsQueries.DNSProxyConfig,
		&dnsRouteCountAdapter{store: a.dnsRouteStore},
		&runningTunnelAdapter{svc: a.tunnelService},
		a.loggingService,
	)
	// Запись пробы живёт только на время проверки (её заводит Start). Здесь
	// снимаем остаток: от демона, убитого внутри этого окна, и от прежних
	// версий, которые держали её постоянно (#942).
	_ = dnsCheckService.RemoveProbeHost(context.Background())
	a.srv.SetDnsCheckService(dnsCheckService)

	logStartup(a.bootLog, version, string(osdetect.Get()),
		fmt.Sprintf("port %d, interfaces: %s", selectedPort, describeListenInterfaces(a.settings.Server.Interfaces)), a.settings)

}

// setupShutdown creates the shutdown context and registers graceful
// shutdown hooks.
func (a *app) setupShutdown() {
	// Shutdown context — cancelled on shutdown
	a.shutdownCtx, a.shutdownCancel = context.WithCancel(context.Background())
	// Отложенный бут приезжает из горутины хука с её 60-секундным дедлайном;
	// исполнять его надо под жизнью демона, иначе бут на нескольких туннелях
	// обрывается посередине и повтора не будет.
	a.orch.SetBaseContext(a.shutdownCtx)
	// Сохранение на SIGTERM: shutdown-хуки ниже исполняются только перед
	// syscall.Exec, а обычный выход идёт через onExit. Регистрация до
	// shutdownCancel — исполнение после него (LIFO): фоновые действия уже
	// отменены; шина ndm и транспорт зарегистрированы раньше — живы до конца.
	a.deferOnExit(a.flushSaveOnShutdown)
	a.deferOnExit(a.shutdownCancel)

	// Start the monitoring scheduler now that shutdownCtx exists.
	a.monitoringService.Start(a.shutdownCtx)
	a.startIngressRuntimeWatch(a.shutdownCtx)
	a.setupUplink()
	// Прокси-рантайм. Точка встраивания выбрана здесь, а не сразу за
	// присвоением a.routerSvc: ingress-адаптер сервера действительно требует
	// готового router-сервиса, но замыкания проводки держат ДОЛГОЖИВУЩИЙ
	// контекст, а он появляется строкой выше. Обе поверхности регистрируются
	// до srv.Start, где строятся маршруты.
	//
	// Старый listenfirewall.StartReconciler снят здесь же (а не в задаче
	// снятия старого движка): его первый холостой тик — Reconcile(nil), то
	// есть разом закрытые порты нового мира и снятый хук.
	a.wireProxyrt()

	// Register shutdown hooks for graceful cleanup before syscall.Exec restart.
	a.srv.AddShutdownHook(a.shutdownCancel)
	a.srv.AddShutdownHook(func() {
		if !backup.HasPostRestoreMarker(a.dataDir) {
			return
		}
		// Воркеры снимаются ДО добивания процессов: живой воркер поднял бы
		// убитый инстанс обратно, и восстановленный конфиг стартовал бы
		// поверх старого поколения.
		if a.proxyMgr != nil {
			a.proxyMgr.Shutdown()
		}
		backup.KillOrphanProxyProcesses(filepath.Join(a.dataDir, "run"))
	})
	// Intentionally NOT removing kmod proxy slots on restart: the
	// reconnect path (EventReconnect → ActionRestoreKmod →
	// KmodManager.RestoreTunnel) adopts each existing slot without
	// touching /proc/awg_proxy/del, so kernel WG keeps forwarding
	// through the live slot across syscall.Exec. This is what makes
	// "Перезапуск AWGM, туннели продолжат работать" actually true on
	// proxy-firmware. Touching /proc/del here also opened a kernel-side
	// race on awg_proxy < 1.1.10 (issue #234) — slots are now left
	// to the reconnect path.
	a.srv.AddShutdownHook(a.pingCheckService.Stop)
	a.srv.AddShutdownHook(a.monitoringService.Stop)
	a.srv.AddShutdownHook(a.dnsRefreshScheduler.Stop)
	a.srv.AddShutdownHook(a.geoRefreshScheduler.Stop)
	a.srv.AddShutdownHook(a.routerScheduler.Stop)
	a.srv.AddShutdownHook(a.sessionStore.Stop)
	// Фоновые горутины с владельцем-демоном: debounce-reload sing-box, страж
	// endpoint'ов NativeWG, инвалидатор кэша состояний — до остановки NDMS
	// dispatcher'а, иначе sweep/reload стучатся в уже закрытый транспорт.
	a.srv.AddShutdownHook(a.sbOrch.Close)
	a.srv.AddShutdownHook(a.nwgOp.Close)
	a.srv.AddShutdownHook(a.tunnelService.Close)
	a.srv.AddShutdownHook(a.flushSaveOnShutdown)
	a.srv.AddShutdownHook(a.ndmsDispatcher.Stop)
	a.srv.AddShutdownHook(a.sysfsTrafficPoller.Stop)
	a.srv.AddShutdownHook(a.ndmsMetricsPoller.Stop)
	a.srv.AddShutdownHook(a.loggingService.Stop)
	a.srv.AddShutdownHook(a.trafficHistory.Stop)
	a.srv.AddShutdownHook(func() { a.terminalManager.Shutdown(context.Background()) })

}

// shutdownIngressRuntime gracefully stops the runtime components without mutating their persistent on-disk configuration.
func shutdownIngressRuntime(ctx context.Context, vless *vlessserver.Service, tg *tgwebproxy.Service, disp *cdndispatcher.Dispatcher) error {
	var errs []error
	if vless != nil {
		if err := vless.ShutdownRuntime(ctx); err != nil {
			errs = append(errs, fmt.Errorf("shutdown vless server runtime: %w", err))
		}
	}
	if tg != nil {
		if err := tg.ShutdownRuntime(ctx); err != nil {
			errs = append(errs, fmt.Errorf("shutdown tgwebproxy runtime: %w", err))
		}
		if err := tg.Close(); err != nil {
			errs = append(errs, fmt.Errorf("close tgwebproxy: %w", err))
		}
	}
	if disp != nil {
		if err := disp.Stop(); err != nil {
			errs = append(errs, fmt.Errorf("stop cdn dispatcher: %w", err))
		}
	}
	return errors.Join(errs...)
}

// startIngressServices поднимает серверы на загрузке и приводит правило
// WAN-файрвола MTProto к конфигурации: выключенный за время простоя прокси
// иначе оставил бы порт открытым.
func (a *app) startIngressServices(recoveryReq bool, recoveryReason string, vlessReq bool, vlessReason string) {
	tgSt := a.tgWebProxyService.GetStatus()
	started, autoStartErr := serveringress.StartIngressIfSafe(
		context.Background(),
		recoveryReq, recoveryReason,
		vlessReq, vlessReason,
		tgSt.RecoveryRequired, tgSt.LastStartupError,
		a.vlessServerService.GetConfig().Enabled, a.vlessServerService,
		a.tgWebProxyService.GetConfig().Enabled, a.tgWebProxyService,
		a.cdnDispatcher,
	)
	if autoStartErr != nil {
		a.bootLog.Error("ingress", "autostart", autoStartErr.Error())
		return
	}
	if started {
		a.bootLog.Info("ingress", "autostart", "ingress services started successfully")
	}
	_ = a.ingressCoordinator.SyncWANIngressFirewall() // ошибку пишет в журнал и статус сам сервис
}

// singboxAfterStart — хук после ручного запуска sing-box. Планировщик будится
// после cloud-reconcile: тот держит лок, под которым проход молча пропускается.
func singboxAfterStart(reconcileCloud func(context.Context) error, wake func()) func(context.Context) error {
	return func(ctx context.Context) error {
		defer wake()
		return reconcileCloud(ctx)
	}
}
