package server

import (
	"bytes"
	"compress/gzip"
	"context"
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"io"
	"io/fs"
	"mime"
	"net"
	"net/http"
	"os"
	"path"
	"runtime/debug"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/hoaxisr/awg-manager/internal/accesspolicy"
	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/auth"
	"github.com/hoaxisr/awg-manager/internal/autolistdetect"
	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/clientroute"
	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/diagnostics"
	"github.com/hoaxisr/awg-manager/internal/dnscheck"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/geodata"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/presets"
	"github.com/hoaxisr/awg-manager/internal/routing"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/tunnel/external"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/managed"
	"github.com/hoaxisr/awg-manager/internal/monitoring"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsmetrics "github.com/hoaxisr/awg-manager/internal/ndms/metrics"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	ndmstransport "github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/kmod"
	"github.com/hoaxisr/awg-manager/internal/terminal"
	"github.com/hoaxisr/awg-manager/internal/testing"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/traffic"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
	"github.com/hoaxisr/awg-manager/internal/tunnel/systemtunnel"
	"github.com/hoaxisr/awg-manager/internal/updater"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

const (
	DefaultPort       = 2222
	FallbackPortStart = 8080
	FallbackPortEnd   = 8090
)

// Config holds server configuration.
type Config struct {
	FrontendFS fs.FS
	Version    string

	// PprofStandaloneAddr, if non-empty, starts an additional listener that
	// serves only Go's /debug/pprof/* endpoints (recommended: 127.0.0.1:6060).
	PprofStandaloneAddr string
	// SlowRequestThreshold, if positive, logs requests whose handler runs longer than
	// this duration to stderr (via slog); long-lived SSE/WebSocket routes are skipped.
	SlowRequestThreshold time.Duration
}

// Server is the HTTP server for awg-manager.
type Server struct {
	config                     Config
	appLog                     *logging.ScopedLogger
	tunnelService              api.TunnelService
	externalService            api.ExternalTunnelService
	testingService             *testing.Service
	keenetic                   *auth.KeeneticClient
	sessions                   *auth.SessionStore
	settings                   *storage.SettingsStore
	tunnels                    *storage.AWGTunnelStore
	pingCheckService           api.PingCheckService
	loggingService             *logging.Service
	kmodLoader                 *kmod.Loader
	updaterService             *updater.Service
	ndmsQueries                *ndmsquery.Queries
	ndmsCommands               *ndmscommand.Commands
	trafficHistory             *traffic.History
	dnsRouteService            api.DNSRouteService
	staticRouteService         api.StaticRouteService
	systemTunnelService        systemtunnel.Service
	managedService             managed.ManagedServerService
	managedServiceImpl         *managed.Service
	nwgOp                      *nwg.OperatorNativeWG
	terminalManager            terminal.Manager
	accessPolicyService        accesspolicy.Service
	clientRouteService         clientroute.Service
	catalog                    routing.Catalog
	geoData                    *geodata.GeoDataStore
	autolistService            *autolistdetect.Service
	autolistLogHandler         *api.AutolistHandler
	autolistRemovedBackupProbe func(ctx context.Context) (bool, time.Time, error)
	orch                       *orchestrator.Orchestrator
	bus                        *events.Bus
	exposureGuard              *api.ExposureGuard
	exposureGuardStop          context.CancelFunc
	singboxHandler             *api.SingboxHandler
	fircPkgHandler             *api.FircPkgHandler
	fircReader                 FircReader
	vlessServerService         *vlessserver.Service
	tgWebProxyService          *tgwebproxy.Service
	cdnDispatcher              *cdndispatcher.Dispatcher
	serverIngressCoordinator   *serveringress.Coordinator
	singboxConnsHandler        *api.SingboxConnectionsHandler
	singboxRouterHandler       *api.SingboxRouterHandler
	connectionsMarkProvider    func(context.Context) (string, bool)
	connectionsFircGroups      func(context.Context) map[uint32]string
	singboxFakeIPConfigHandler *api.SingboxFakeIPConfigHandler
	singboxConfigHandler       *api.SingboxConfigHandler
	singboxConfigEditorHandler *api.SingboxConfigEditorHandler
	singboxInboundsHandler     *api.SingboxInboundsHandler
	singboxProxiesHandler      *api.SingboxProxiesHandler
	bypassSetHandler           *api.BypassSetHandler
	obfuscatorInstallHandler   *api.ObfuscatorInstallHandler
	awgOutboundsHandler        *api.AWGOutboundsHandler
	awgOutboundDNSSync         func(ctx context.Context, tunnelID string) error
	keendnsCloudHandler        *api.KeenDNSCloudHandler
	subscriptionHandler        *api.SubscriptionHandler
	dnsRewritesHandler         *api.DNSRewritesHandler
	clashProxy                 *api.ClashProxy
	singboxOp                  *singbox.Operator
	singboxOrch                *singboxorch.Orchestrator
	presetCatalog              *presets.Catalog
	deviceProxySvc             *deviceproxy.Service
	downloadSvc                *downloader.Service
	monitoringService          *monitoring.Service
	singboxSubMembersFn        func() []diagnostics.SingboxSubMember
	orphanIfacesFn             func(ctx context.Context) ([]external.OrphanIface, error)
	orphanExclusiveFn          func(ctx context.Context) ([]external.OrphanIface, error)
	orphanNDMS                 api.OrphanIfaceNDMS
	foreignIfaces              api.ForeignIfaceMarker
	singboxConfigPreviewFn     func() (string, error)
	obfuscatorRelayChanged     func()
	dnsCheckService            *dnscheck.Service
	warpScout                  *warpscout.Service
	protonEvents               protonEvents // тот же warpScout; nil — не собран
	authMiddleware             *auth.Middleware
	mcpKeys                    *storage.McpKeyStore
	// mcpCalls is cancelled by Shutdown so in-flight MCP tool calls stop
	// instead of holding httpServer.Shutdown for their full grace period.
	mcpCalls       context.Context
	mcpCallsCancel context.CancelFunc
	httpServer     *http.Server

	// listen владеет всеми HTTP-листенерами (по адресам из ListenSpec +
	// безусловный loopback) и confirm-окном живой смены адреса. См. listen.go.
	listen         listenState
	listenDone     chan struct{} // закрывается в Shutdown — отпускает Start
	listenDoneOnce sync.Once

	ndmsDispatcher api.HookDispatcher
	hookSink       *api.HookSink
	ndmsTransport  *ndmstransport.Client
	ndmsSaveCoord  *ndmscommand.SaveCoordinator
	metricsPoller  *ndmsmetrics.Poller
	pprofServer    *http.Server // optional standalone pprof-only listener

	instanceID string // unique per process, changes on restart

	bootStatusFn func() bool // returns true if boot still in progress

	wanChangeNudge  func()
	ipv4RunningHook func(string)

	// Restart lifecycle
	restartOnce   sync.Once  // prevents multiple restart goroutines
	hooksMu       sync.Mutex // пишет проводка, читает горутина рестарта
	shutdownHooks []func()   // cleanup functions called before syscall.Exec
}

// Deps groups all New() construction-time dependencies into a named
// struct so call sites and signature edits are not positional. Adding
// a new dependency: append a field here AND set it in main.go.
//
// Optional handlers and operators that must be constructed AFTER
// server.New (because they consume *Server or each other) stay wired
// via the existing post-construction Set*Handler() / SetSingboxOperator()
// setters — see SetSingboxRouterHandler etc. below in this file.
type Deps struct {
	TunnelService       api.TunnelService
	ExternalService     api.ExternalTunnelService
	TestingService      *testing.Service
	Keenetic            *auth.KeeneticClient
	Sessions            *auth.SessionStore
	Settings            *storage.SettingsStore
	Tunnels             *storage.AWGTunnelStore
	PingCheckService    api.PingCheckService
	LoggingService      *logging.Service
	KmodLoader          *kmod.Loader
	UpdaterService      *updater.Service
	NdmsQueries         *ndmsquery.Queries
	NdmsCommands        *ndmscommand.Commands
	TrafficHistory      *traffic.History
	DnsRouteService     api.DNSRouteService
	StaticRouteService  api.StaticRouteService
	SystemTunnelService systemtunnel.Service
	ManagedService      managed.ManagedServerService
	ManagedServiceImpl  *managed.Service
	NwgOp               *nwg.OperatorNativeWG
	TerminalManager     terminal.Manager
	AccessPolicySvc     accesspolicy.Service
	ClientRouteSvc      clientroute.Service
	Catalog             routing.Catalog
	Orch                *orchestrator.Orchestrator
	Bus                 *events.Bus
	GeoData             *geodata.GeoDataStore
	AutolistService     *autolistdetect.Service
	// AutolistRemovedBackupProbe — «у панели есть снимок объектов Autolist,
	// удалённых кнопкой сноса» (routerSvc.AutolistBackupInfo в
	// cmd/awg-manager). Панель ставит флаг в /autolist/status сама: сателлит
	// о снимке не знает. Optional — nil означает false. a.routerSvc заводит
	// setupRouter — позже setupServer, поэтому здесь замыкание, читающее поле
	// в момент вызова (как ForeignIfaces.boundBy).
	AutolistRemovedBackupProbe func(ctx context.Context) (bool, time.Time, error)
	SingboxHandler             *api.SingboxHandler
	FircPkgHandler             *api.FircPkgHandler
	FircReader                 FircReader
	VlessServerService         *vlessserver.Service
	TgWebProxyService          *tgwebproxy.Service
	CDNDispatcher              *cdndispatcher.Dispatcher
	ServerIngressCoordinator   *serveringress.Coordinator
	SingboxOrch                *singboxorch.Orchestrator
	ClashProxy                 *api.ClashProxy
	SingboxConnsHandler        *api.SingboxConnectionsHandler
	MonitoringService          *monitoring.Service
	SingboxSubMembers          func() []diagnostics.SingboxSubMember
	SingboxConfigPreview       func() (string, error)

	// OrphanIfaces — интерфейсы OpkgTun без записи владельца, для списка
	// внешних туннелей и ручки их удаления. Nil выключает и то, и другое.
	OrphanIfaces func(ctx context.Context) ([]external.OrphanIface, error)
	// OrphanIfacesExclusive — то же под семафором выбора, для перепроверки
	// перед сносом (см. opkgtun.Pool.OrphansExclusive).
	OrphanIfacesExclusive func(ctx context.Context) ([]external.OrphanIface, error)
	// OrphanNDMS — снятие записи NDMS для той же ручки. Nil выключает ручку.
	OrphanNDMS api.OrphanIfaceNDMS

	// ForeignIfaces — отметка «Сторонний интерфейс» (issue #935). Nil
	// выключает ручки /api/interfaces/foreign/* целиком.
	ForeignIfaces api.ForeignIfaceMarker

	// McpKeys holds the MCP API keys. Nil disables the /mcp endpoint and
	// its key-management routes entirely (they are never registered).
	McpKeys *storage.McpKeyStore

	// ObfuscatorRelayChanged — смена выключателя ядро/процесс релея Phobos
	// (спека §4.8); nil — смена вступит в силу со следующим Start туннеля.
	ObfuscatorRelayChanged func()
}

// authLoggerAdapter narrows ScopedLogger to the AuthLogger interface
// (Warnf) required by auth.NewMiddleware.
type authLoggerAdapter struct {
	log *logging.ScopedLogger
}

func (a *authLoggerAdapter) Warnf(format string, args ...interface{}) {
	if a.log == nil {
		return
	}
	a.log.Warn("auth", "", fmt.Sprintf(format, args...))
}

// New creates a new server instance.
func New(cfg Config, deps Deps) *Server {
	id := generateInstanceID()
	appLog := logging.NewScopedLogger(deps.LoggingService, logging.GroupServer, logging.SubHTTP)
	appLog.Info("startup", "", "Server instance: "+id)

	return &Server{
		config:                     cfg,
		appLog:                     appLog,
		tunnelService:              deps.TunnelService,
		externalService:            deps.ExternalService,
		testingService:             deps.TestingService,
		keenetic:                   deps.Keenetic,
		sessions:                   deps.Sessions,
		settings:                   deps.Settings,
		tunnels:                    deps.Tunnels,
		pingCheckService:           deps.PingCheckService,
		loggingService:             deps.LoggingService,
		kmodLoader:                 deps.KmodLoader,
		updaterService:             deps.UpdaterService,
		ndmsQueries:                deps.NdmsQueries,
		ndmsCommands:               deps.NdmsCommands,
		trafficHistory:             deps.TrafficHistory,
		dnsRouteService:            deps.DnsRouteService,
		staticRouteService:         deps.StaticRouteService,
		systemTunnelService:        deps.SystemTunnelService,
		managedService:             deps.ManagedService,
		managedServiceImpl:         deps.ManagedServiceImpl,
		nwgOp:                      deps.NwgOp,
		terminalManager:            deps.TerminalManager,
		accessPolicyService:        deps.AccessPolicySvc,
		clientRouteService:         deps.ClientRouteSvc,
		catalog:                    deps.Catalog,
		geoData:                    deps.GeoData,
		autolistService:            deps.AutolistService,
		autolistRemovedBackupProbe: deps.AutolistRemovedBackupProbe,
		orch:                       deps.Orch,
		bus:                        deps.Bus,
		singboxHandler:             deps.SingboxHandler,
		fircPkgHandler:             deps.FircPkgHandler,
		fircReader:                 deps.FircReader,
		vlessServerService:         deps.VlessServerService,
		tgWebProxyService:          deps.TgWebProxyService,
		cdnDispatcher:              deps.CDNDispatcher,
		serverIngressCoordinator:   deps.ServerIngressCoordinator,
		singboxOrch:                deps.SingboxOrch,
		singboxConnsHandler:        deps.SingboxConnsHandler,
		clashProxy:                 deps.ClashProxy,
		monitoringService:          deps.MonitoringService,
		singboxSubMembersFn:        deps.SingboxSubMembers,
		orphanIfacesFn:             deps.OrphanIfaces,
		orphanExclusiveFn:          deps.OrphanIfacesExclusive,
		orphanNDMS:                 deps.OrphanNDMS,
		foreignIfaces:              deps.ForeignIfaces,
		singboxConfigPreviewFn:     deps.SingboxConfigPreview,
		obfuscatorRelayChanged:     deps.ObfuscatorRelayChanged,
		authMiddleware:             auth.NewMiddleware(deps.Sessions, deps.Settings, &authLoggerAdapter{log: appLog}),
		mcpKeys:                    deps.McpKeys,
		instanceID:                 id,
	}
}

// SetNDMSDispatcher wires the NDMS events.Dispatcher into the hook
// handler so NDMS hooks from the spool invalidate Store caches. Main.go
// calls this after constructing the new layer.
func (s *Server) SetNDMSDispatcher(d api.HookDispatcher) {
	s.ndmsDispatcher = d
}

// SetHookSink — приёмник spool хуков NDMS; готовый HookHandler ему
// публикуется в конце registerRoutes.
func (s *Server) SetHookSink(sink *api.HookSink) {
	s.hookSink = sink
}

// SetNDMSTransport wires the new NDMS transport for consumers that need
// ad-hoc raw RCI reads (connections viewer). Main.go calls this after
// constructing the new layer.
func (s *Server) SetNDMSTransport(t *ndmstransport.Client) {
	s.ndmsTransport = t
}

// SetNDMSSaveCoordinator wires the NDMS SaveCoordinator so GET
// /api/ndms/save-status can expose the debounced-save state machine
// snapshot. Main.go calls this after constructing the coordinator.
func (s *Server) SetNDMSSaveCoordinator(sc *ndmscommand.SaveCoordinator) {
	s.ndmsSaveCoord = sc
}

// SetMetricsPoller wires the unified NDMS metrics poller. Once registerRoutes
// builds the ServersHandler, the poller's server-snapshot publisher is
// connected to it and the ticker is started. Main.go calls this before
// srv.Start().
func (s *Server) SetMetricsPoller(p *ndmsmetrics.Poller) {
	s.metricsPoller = p
}

// SetDnsCheckService sets the DNS check service (wired after port selection).
func (s *Server) SetDnsCheckService(svc *dnscheck.Service) {
	s.dnsCheckService = svc
}

// SetSingboxOperator sets the sing-box operator so system info can report install status.
func (s *Server) SetSingboxOperator(op *singbox.Operator) {
	s.singboxOp = op
}

// SetPresetCatalog wires the unified preset catalog into the server.
func (s *Server) SetPresetCatalog(c *presets.Catalog) {
	s.presetCatalog = c
}

// SetDeviceProxyService wires the device-proxy service into the server
// so the /api/proxy/* routes can be registered.
func (s *Server) SetDeviceProxyService(svc *deviceproxy.Service) {
	s.deviceProxySvc = svc
}

// SetDownloadService wires the shared downloader service.
func (s *Server) SetDownloadService(svc *downloader.Service) {
	s.downloadSvc = svc
}

// SetSingboxRouterHandler wires the sing-box router HTTP handler so the
// /api/singbox/router/* routes can be registered.
func (s *Server) SetSingboxRouterHandler(h *api.SingboxRouterHandler) {
	s.singboxRouterHandler = h
}

// SetConnectionsMarkProvider wires the sb-router policy-mark source into the
// connections service (атрибуция tproxy-потоков без ifw). Вызывается из
// wiring до Start(): buildRouteHandlers читает поле при регистрации роутов.
func (s *Server) SetConnectionsMarkProvider(fn func(ctx context.Context) (string, bool)) {
	s.connectionsMarkProvider = fn
}

// SetConnectionsFircGroupsProvider подключает метки групп firc к странице соединений.
func (s *Server) SetConnectionsFircGroupsProvider(fn func(ctx context.Context) map[uint32]string) {
	s.connectionsFircGroups = fn
}

// SetSingboxFakeIPConfigHandler wires the fakeip-tun config CRUD handler so
// the /api/singbox/fakeip/config/* routes can be registered.
func (s *Server) SetSingboxFakeIPConfigHandler(h *api.SingboxFakeIPConfigHandler) {
	s.singboxFakeIPConfigHandler = h
}

// SetAWGOutboundsHandler wires the AWG outbounds tag catalog handler
// so /api/singbox/awg-outbounds/tags can be registered.
func (s *Server) SetAWGOutboundsHandler(h *api.AWGOutboundsHandler) {
	s.awgOutboundsHandler = h
}

// SetAWGOutboundDNSSync — синхронизация DNS выходов AWG при сохранении
// туннеля (передаётся в TunnelsHandler при сборке маршрутов).
func (s *Server) SetAWGOutboundDNSSync(fn func(ctx context.Context, tunnelID string) error) {
	s.awgOutboundDNSSync = fn
}

// SetKeenDNSCloudHandler injects the KeenDNS Cloud module handler.
func (s *Server) SetKeenDNSCloudHandler(h *api.KeenDNSCloudHandler) {
	h.SetEventBus(s.bus)
	s.keendnsCloudHandler = h
}

// SetSingboxConfigHandler injects the read-only config-preview handler.
// Wired post-construction because the orchestrator's ConfigDir is only
// available after main wires everything up.
func (s *Server) SetSingboxConfigHandler(h *api.SingboxConfigHandler) {
	s.singboxConfigHandler = h
}

// SetSingboxConfigEditorHandler injects the expert config-editor handler
// (slots browser + user-slot draft pipeline). Wired post-construction like
// the config-preview handler — it needs the fully-registered orchestrator.
func (s *Server) SetSingboxConfigEditorHandler(h *api.SingboxConfigEditorHandler) {
	s.singboxConfigEditorHandler = h
}

// SetSingboxInboundsHandler injects the read-only inbounds-mirror handler
// (/api/singbox/inbounds). Wired post-construction like the config-preview
// handler — its resolvers (stores, settings toggle) are built in main.
func (s *Server) SetSingboxInboundsHandler(h *api.SingboxInboundsHandler) {
	s.singboxInboundsHandler = h
}

// SetSingboxProxiesHandler injects the runtime-controls handler that
// wraps the sing-box clash API. Wired post-construction since both the
// router service (for composite-tag enumeration) and the clash proxy
// (for the upstream URL) are constructed late.
func (s *Server) SetSingboxProxiesHandler(h *api.SingboxProxiesHandler) {
	s.singboxProxiesHandler = h
}

// SetBypassSetHandler wires the geoip bypass-set handler so
// /api/singbox/router/bypass-set/* routes can be registered.
func (s *Server) SetBypassSetHandler(h *api.BypassSetHandler) {
	s.bypassSetHandler = h
}

// SetObfuscatorInstallHandler wires the wg-obfuscator binaries handler so
// /api/obfuscator/install* routes can be registered.
func (s *Server) SetObfuscatorInstallHandler(h *api.ObfuscatorInstallHandler) {
	s.obfuscatorInstallHandler = h
}

// SetSubscriptionHandler wires the VPN subscription CRUD handler so the
// /api/singbox/subscriptions/* routes can be registered.
func (s *Server) SetSubscriptionHandler(h *api.SubscriptionHandler) {
	s.subscriptionHandler = h
}

// SetDNSRewritesHandler wires the DNS rewrites CRUD handler so the
// /api/singbox/router/dns/rewrites/* routes can be registered.
func (s *Server) SetDNSRewritesHandler(h *api.DNSRewritesHandler) {
	s.dnsRewritesHandler = h
}

// generateInstanceID creates a random 16-byte hex string (32 chars).
func generateInstanceID() string {
	b := make([]byte, 16)
	if _, err := rand.Read(b); err != nil {
		return fmt.Sprintf("%d", time.Now().UnixNano())
	}
	return hex.EncodeToString(b)
}

// FindFreePort finds an available port.
// Priority: 1) preferred port from settings, 2) default port (2222), 3) fallback range (8080-8090).
// Порт, на который ведёт домен Telegram-прокси, не берётся: его бэкенд может быть
// лишь остановлен.
func (s *Server) FindFreePort(preferredPort int) (int, error) {
	usable := func(port int) bool {
		return IsPortFree(port) && (s.serverIngressCoordinator == nil || s.serverIngressCoordinator.ValidatePanelPort(port) == nil)
	}

	// Try preferred port from settings
	if preferredPort > 0 && preferredPort <= 65535 && usable(preferredPort) {
		return preferredPort, nil
	}

	// Try default port (2222)
	if usable(DefaultPort) {
		return DefaultPort, nil
	}

	// Fallback to range 8080-8090
	for port := FallbackPortStart; port <= FallbackPortEnd; port++ {
		if usable(port) {
			return port, nil
		}
	}

	return 0, fmt.Errorf("no free port: %d occupied, fallback range %d-%d also occupied", DefaultPort, FallbackPortStart, FallbackPortEnd)
}

// IsPortFree reports whether a TCP port is available for binding.
func IsPortFree(port int) bool {
	addr := fmt.Sprintf(":%d", port)
	ln, err := net.Listen("tcp", addr)
	if err != nil {
		return false
	}
	ln.Close()
	return true
}

func (s *Server) SetBootStatusFunc(fn func() bool) {
	s.bootStatusFn = fn
}

// SetWANChangeNudge wires the non-blocking callback fired on a real WAN
// up/down transition (#1215: внеочередной reconcile маршрутизации).
func (s *Server) SetWANChangeNudge(fn func()) {
	s.wanChangeNudge = fn
}

// SetIPv4RunningHook wires the callback for iflayerchanged layer=ipv4
// level=running (F497: переприменение клиентских маршрутов system:-выхода).
func (s *Server) SetIPv4RunningHook(fn func(string)) {
	s.ipv4RunningHook = fn
}

// protonEvents — причины повторить неудавшееся с ключом ProtonVPN.
type protonEvents interface {
	ProtonWANChanged()
	ProtonRouteUp(name func() string)
	ProtonTunnelFreed(tunnelID string)
}

// onWANChange — переход WAN: коллбэк проводки и продление ключа ProtonVPN.
func (s *Server) onWANChange() {
	if s.wanChangeNudge != nil {
		s.wanChangeNudge()
	}
	if s.protonEvents != nil {
		s.protonEvents.ProtonWANChanged()
	}
}

// onIPv4Running — поднялся интерфейс: коллбэк проводки и ключ ProtonVPN, если
// этого интерфейса ждали продление или перевод туннеля.
func (s *Server) onIPv4Running(ndmsID string) {
	if s.ipv4RunningHook != nil {
		s.ipv4RunningHook(ndmsID)
	}
	if s.protonEvents != nil && s.ndmsQueries != nil && s.ndmsQueries.Interfaces != nil {
		s.protonEvents.ProtonRouteUp(func() string {
			ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
			defer cancel()
			return s.ndmsQueries.Interfaces.ResolveSystemName(ctx, ndmsID)
		})
	}
}

// onIfDestroyed — NDMS снял интерфейс: профиль автопилота системного туннеля
// уходит вместе с ним. Хук опаздывает на секунды (см. handleIfDestroyed
// оркестратора), и под тем же именем интерфейс мог появиться снова — решает
// свежий список. Он не прочитан — профиль остаётся до проверки автопилота.
func (s *Server) onIfDestroyed(ndmsID string) {
	if s.warpScout == nil || !s.warpScout.HasTarget(ndmsID) || s.ndmsQueries == nil || s.ndmsQueries.Interfaces == nil {
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	_, _, present, err := s.ndmsQueries.Interfaces.Confirm(ctx, ndmsID)
	if err != nil {
		s.appLog.Warn("autopilot", ndmsID, "интерфейс снят, но список не прочитан — профиль автопилота пока остаётся: "+err.Error())
		return
	}
	if !present {
		s.warpScout.TunnelRemoved(ndmsID)
	}
}

// Start starts the HTTP server.
func (s *Server) Start() error {
	if addr := strings.TrimSpace(s.config.PprofStandaloneAddr); addr != "" {
		pm := http.NewServeMux()
		registerPprofRoutes(pm)
		s.pprofServer = &http.Server{
			Addr:              addr,
			Handler:           pm,
			ReadHeaderTimeout: 5 * time.Second,
			IdleTimeout:       120 * time.Second,
		}
		go func() {
			if err := s.pprofServer.ListenAndServe(); err != nil && err != http.ErrServerClosed {
				s.appLog.Warn("pprof", addr, "listener stopped: "+err.Error())
			}
		}()
		fmt.Fprintf(os.Stderr, "awg-manager: pprof (standalone): http://%s/debug/pprof/\n", addr)
	}

	mux := http.NewServeMux()
	s.registerRoutes(mux)

	if s.autolistLogHandler != nil {
		s.autolistLogHandler.StartLogWatcher()
		s.AddShutdownHook(s.autolistLogHandler.StopLogWatcher)
	}

	if s.warpScout != nil {
		s.warpScout.Start()
	}

	// Фоновая проверка «не открыты ли мы наружу без пароля» — гвард
	// конструируется в registerRoutes, поэтому запускается сразу после.
	if s.exposureGuard != nil {
		guardCtx, cancel := context.WithCancel(context.Background())
		s.exposureGuardStop = cancel
		s.exposureGuard.Start(guardCtx)
	}

	core := http.Handler(mux)
	if s.config.SlowRequestThreshold > 0 {
		core = s.slowRequestMiddleware(s.config.SlowRequestThreshold, core)
	}
	handler := s.loggingMiddleware(core)

	s.httpServer = &http.Server{
		Handler:           handler,
		ReadHeaderTimeout: 5 * time.Second,
		IdleTimeout:       120 * time.Second,
		MaxHeaderBytes:    8192,
		// No ReadTimeout/WriteTimeout — SSE requires long-lived connections.
		// Individual handlers use context timeouts where needed.
	}

	// Мультилистенеры (listen.go): по одному на IPv4 каждого выбранного
	// интерфейса + безусловный loopback. Boot — best-effort: интерфейс без
	// IP пропускается (heal-тикер добиндит, когда IP появится); фатально
	// только «не открылся ни один листенер».
	s.listenDone = make(chan struct{})
	s.listen.mu.Lock()
	addrs, _ := s.resolveListenAddrs(s.listen.spec, false)
	n, _ := s.applyListenLocked(addrs, true)
	s.listen.mu.Unlock()
	if n == 0 {
		return fmt.Errorf("не удалось открыть ни одного HTTP-листенера (порт %d)", s.listen.spec.Port)
	}
	s.startListenHeal()

	// Блокируемся до Shutdown — контракт прежнего Serve-вызова для main.go.
	<-s.listenDone
	return http.ErrServerClosed
}

// Shutdown gracefully shuts down the server.
func (s *Server) Shutdown(ctx context.Context) error {
	s.listen.mu.Lock()
	if s.listen.healStop != nil {
		close(s.listen.healStop)
		s.listen.healStop = nil
	}
	if s.listen.pendingTimer != nil {
		s.listen.pendingTimer.Stop()
	}
	s.clearPendingLocked()
	s.listen.mu.Unlock()

	if s.exposureGuardStop != nil {
		s.exposureGuardStop()
		s.exposureGuardStop = nil
	}

	if s.warpScout != nil {
		s.warpScout.Stop()
	}

	if s.autolistLogHandler != nil {
		s.autolistLogHandler.StopLogWatcher()
	}

	if s.mcpCallsCancel != nil {
		s.mcpCallsCancel()
	}

	if s.pprofServer != nil {
		shutdownCtx, cancel := context.WithTimeout(ctx, 3*time.Second)
		_ = s.pprofServer.Shutdown(shutdownCtx)
		cancel()
		s.pprofServer = nil
	}
	if s.httpServer == nil {
		return nil
	}
	// httpServer.Shutdown закрывает все листенеры (Serve-горутины выходят)
	// и дожидается соединений; после него отпускаем заблокированный Start.
	err := s.httpServer.Shutdown(ctx)
	if s.listenDone != nil {
		s.listenDoneOnce.Do(func() { close(s.listenDone) })
	}
	return err
}

// AddShutdownHook registers a function to call before syscall.Exec restart.
//
// Именно перед exec, а не на любом завершении: образ процесса там переживает
// смену, поэтому открытые сокеты и воркеры надо снять руками. На обычном
// выходе (SIGTERM) их закрывает ядро, а уборка, которая обязана идти всегда,
// регистрируется через app.deferOnExit.
func (s *Server) AddShutdownHook(fn func()) {
	s.hooksMu.Lock()
	defer s.hooksMu.Unlock()
	s.shutdownHooks = append(s.shutdownHooks, fn)
}

// shutdownHooksSnapshot отдаёт копию ведомости: исполняются хуки в отдельной
// горутине, регистрируются в проводке, и читать срез без снимка — гонка.
func (s *Server) shutdownHooksSnapshot() []func() {
	s.hooksMu.Lock()
	defer s.hooksMu.Unlock()
	return append([]func(){}, s.shutdownHooks...)
}

// ScheduleRestart schedules a self-restart of the daemon after a short delay.
// The delay allows the current HTTP response to be flushed to the client.
// Uses syscall.Exec to replace the process image in-place (same PID).
// sync.Once prevents multiple restart goroutines from racing.
func (s *Server) ScheduleRestart() {
	s.restartOnce.Do(func() {
		go func() {
			s.appLog.Info("restart", "", "restart requested")

			// Wait for HTTP response to flush
			time.Sleep(500 * time.Millisecond)

			executable, err := os.Executable()
			if err != nil {
				s.appLog.Error("restart", "", "failed to get executable path: "+err.Error())
				return
			}
			s.appLog.Info("restart", executable, "restarting daemon")

			// Run shutdown hooks (stop PingCheck, sessions, log buffer, etc.)
			if s.warpScout != nil {
				s.warpScout.Stop()
			}
			for _, fn := range s.shutdownHooksSnapshot() {
				fn()
			}

			if err := syscall.Exec(executable, os.Args, os.Environ()); err != nil {
				s.appLog.Error("restart", "", "exec failed: "+err.Error())
			}
		}()
	})
}

func (s *Server) registerRoutes(mux *http.ServeMux) {
	h := s.buildRouteHandlers()
	s.registerCoreRoutes(mux, h)
	s.registerTunnelRoutes(mux, h)
	s.registerSystemRoutes(mux, h)
	s.registerRoutingRoutes(mux, h)
	s.registerSettingsRoutes(mux, h)
	s.registerDeviceProxyRoutes(mux, h)
	s.registerLogsImportRoutes(mux, h)
	s.registerServerRoutes(mux, h)
	s.registerPolicyRoutes(mux, h)
	s.registerDiagnosticsRoutes(mux, h)
	s.registerWarpScoutRoutes(mux, h)
	s.wireCrossHandlers(mux, h)
	s.registerSingboxRoutes(mux, h)
	s.registerMcpRoutes(mux, h)
	s.registerStaticRoutes(mux, h)
	// Последней строкой: к этому месту HookHandler настроен всеми Set*
	// (часть — в wireCrossHandlers), а Handle зовётся из
	// горутины читателя spool — наполовину настроенный он видеть не должен.
	if s.hookSink != nil {
		s.hookSink.Publish(h.hookHandler)
	}
}

// spaHandler serves static files with SPA fallback to index.html.
func spaHandler(staticFS fs.FS) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// Незарегистрированная ручка под /api/ — это ошибка маршрутизации, а
		// не путь SPA. Отдав index.html с кодом 200, мы заставляли клиент
		// разбирать HTML как JSON, и он показывал «Некорректный ответ сервера
		// (200)» вместо внятного сообщения.
		if strings.HasPrefix(r.URL.Path, "/api/") {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusNotFound)
			_, _ = w.Write([]byte(`{"error":true,"message":"эндпоинт не найден","code":"NOT_FOUND"}`))
			return
		}

		name := strings.TrimPrefix(path.Clean("/"+r.URL.Path), "/")
		if name == "" {
			name = "index.html"
		}

		// A path resolves if either the raw file or its precompressed .gz
		// twin exists. Build-time gzip (frontend postbuild) drops the raw
		// original for compressed assets, so the .gz is often the only copy.
		if !resolves(staticFS, name) {
			// Под /_app/ страниц панели нет — это кусок другой сборки. Отдать
			// вместо него index.html значило бы закэшировать HTML под именем
			// скрипта на год (F1030).
			if strings.HasPrefix(name, "_app/") {
				w.Header().Set("Cache-Control", "no-store")
				http.NotFound(w, r)
				return
			}
			name = "index.html"
		}

		contentType := mime.TypeByExtension(path.Ext(name))
		switch {
		case strings.HasSuffix(name, ".html"):
			contentType = "text/html; charset=utf-8"
		case strings.HasSuffix(name, ".js"):
			contentType = "application/javascript; charset=utf-8"
		case strings.HasSuffix(name, ".json"):
			contentType = "application/json"
		case strings.HasSuffix(name, ".webmanifest"):
			contentType = "application/manifest+json"
		}
		if contentType != "" {
			w.Header().Set("Content-Type", contentType)
		}

		// Cache control: immutable files (content-hashed by vite) cache forever,
		// everything else must revalidate to pick up new builds after upgrade.
		if strings.Contains(r.URL.Path, "/immutable/") {
			w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
		} else {
			w.Header().Set("Cache-Control", "no-cache, no-store, must-revalidate")
		}

		// Prefer the precompressed twin when present. Compression happens at
		// build time, so the hot path is a plain copy — no per-request gzip.
		// The rare non-gzip client (curl/wget without --compressed, probes)
		// gets the asset gunzipped on the fly.
		if gzData, err := fs.ReadFile(staticFS, name+".gz"); err == nil {
			w.Header().Set("Vary", "Accept-Encoding")
			if acceptsGzip(r) {
				w.Header().Set("Content-Encoding", "gzip")
				http.ServeContent(w, r, name, time.Time{}, bytes.NewReader(gzData))
				return
			}
			if zr, err := gzip.NewReader(bytes.NewReader(gzData)); err == nil {
				raw, rerr := io.ReadAll(zr)
				_ = zr.Close()
				if rerr == nil {
					http.ServeContent(w, r, name, time.Time{}, bytes.NewReader(raw))
					return
				}
			}
		}

		http.ServeFileFS(w, r, staticFS, name)
	})
}

// resolves reports whether name maps to a servable asset — either the raw
// file or its precompressed .gz twin.
func resolves(staticFS fs.FS, name string) bool {
	if info, err := fs.Stat(staticFS, name); err == nil && !info.IsDir() {
		return true
	}
	if _, err := fs.Stat(staticFS, name+".gz"); err == nil {
		return true
	}
	return false
}

// acceptsGzip reports whether the client advertised gzip support.
func acceptsGzip(r *http.Request) bool {
	return strings.Contains(r.Header.Get("Accept-Encoding"), "gzip")
}

// diagLogAdapter adapts logging.Service to diagnostics.LogServiceForDiag.
// The structured journalWarnings report section uses GetBucketLogs/
// GetBucketStats to collect both app and sing-box buckets explicitly.
type diagLogAdapter struct {
	svc *logging.Service
}

func (a *diagLogAdapter) GetBucketLogs(bucket logging.Bucket, group, subgroup, level string, limit, offset int) ([]logging.LogEntry, int) {
	if a == nil || a.svc == nil {
		return []logging.LogEntry{}, 0
	}
	logs, total := a.svc.GetLogs(bucket, group, subgroup, level, time.Time{}, limit, offset)
	if logs == nil {
		logs = []logging.LogEntry{}
	}
	return logs, total
}

func (a *diagLogAdapter) GetBucketStats(bucket logging.Bucket) logging.BufferStats {
	if a == nil || a.svc == nil {
		return logging.BufferStats{Bucket: bucket}
	}
	return a.svc.Stats(bucket)
}

func (s *Server) loggingMiddleware(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// Panic recovery.
		//
		// Ответ 500 отдаётся ВМЕСТЕ с записью в журнал, и порядок именно
		// такой: раньше обработчик молча превращал панику в 500, и в app-логе
		// не оставалось ни строки — авария выглядела для пользователя как
		// «внутренняя ошибка», а для нас не выглядела никак. Стек нужен
		// целиком: паника в обработчике приходит из чужого кадра, и одно её
		// значение («runtime error: invalid memory address») места не
		// называет.
		defer func() {
			err := recover()
			if err == nil {
				return
			}
			// ErrAbortHandler — не авария, а штатный способ оборвать
			// обработчик, и net/http свою панику этим значением из
			// логирования стека исключает тем же образом. Так обрывается
			// httputil.ReverseProxy, когда клиент ушёл после отдачи
			// заголовков: у нас это прокси капчи, смонтированный на тот же
			// mux. Без этой проверки закрытая вкладка капчи писала бы в
			// кольцо журнала пару килобайт стека — на роутере со 128 МБ такая
			// запись вытесняет полезные, а коалесцирование повторов не
			// спасает: идентификатор горутины и адреса в стеке каждый раз
			// разные.
			if err != http.ErrAbortHandler {
				s.appLog.Error("panic", r.URL.Path,
					fmt.Sprintf("%s %s: %v\n%s", r.Method, r.URL.Path, err, debug.Stack()))
			}
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusInternalServerError)
			w.Write([]byte(`{"error":true,"message":"internal server error","code":"PANIC"}`))
		}()

		next.ServeHTTP(w, r)
	})
}
