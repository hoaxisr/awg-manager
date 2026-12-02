package main

import (
	"context"
	"sync"
	"sync/atomic"

	"github.com/hoaxisr/awg-manager/internal/accesspolicy"
	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/auth"
	"github.com/hoaxisr/awg-manager/internal/autolistdetect"
	"github.com/hoaxisr/awg-manager/internal/awg3endpoint"
	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/clientroute"
	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/dnsroute"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/geodata"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/managed"
	"github.com/hoaxisr/awg-manager/internal/monitoring"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsevents "github.com/hoaxisr/awg-manager/internal/ndms/events"
	ndmsmetrics "github.com/hoaxisr/awg-manager/internal/ndms/metrics"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	ndmstransport "github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/netdev"
	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/opkgtun"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/pingcheck"
	"github.com/hoaxisr/awg-manager/internal/presets"
	"github.com/hoaxisr/awg-manager/internal/proxyrt/exitreg"
	"github.com/hoaxisr/awg-manager/internal/proxyrt/instancestore"
	"github.com/hoaxisr/awg-manager/internal/proxyrt/manager"
	"github.com/hoaxisr/awg-manager/internal/routing"
	"github.com/hoaxisr/awg-manager/internal/server"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	"github.com/hoaxisr/awg-manager/internal/singbox/dnsrewrite"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/staticroute"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/kmod"
	"github.com/hoaxisr/awg-manager/internal/terminal"
	"github.com/hoaxisr/awg-manager/internal/testing"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/traffic"
	"github.com/hoaxisr/awg-manager/internal/tunnel/backend"
	"github.com/hoaxisr/awg-manager/internal/tunnel/external"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
	"github.com/hoaxisr/awg-manager/internal/tunnel/ops"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/state"
	"github.com/hoaxisr/awg-manager/internal/tunnel/systemtunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wg"
	"github.com/hoaxisr/awg-manager/internal/updater"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
	"github.com/hoaxisr/awg-manager/internal/zapret"
)

// app is the composition root of the daemon: every subsystem constructed by
// the setup* phases lives here so later phases (and the boot sequence) can
// reach what earlier phases built. main() creates one app, runs the phases
// in order and serves; the phase methods are NOT independent — they rely on
// the construction order encoded in main().
//
// Adapters between subsystems intentionally live in package main (see
// *_adapters.go): they exist to keep internal/ packages decoupled from each
// other, so they belong to the composition root, not to either package they
// bridge.
type routerExternalEngineLifecycle interface {
	ParkForExternalEngine(ctx context.Context) error
}

type app struct {
	// flags
	dataDir     string
	forceBoot   bool
	pprofListen string
	slowReqMS   int

	// prunedRestoreDirs — сколько остатков восстановлений удалено до
	// setupCore (пишется в журнал, когда он появится).
	prunedRestoreDirs int

	// process state
	uptime   float64
	bootDone int32 // 0 = booting, 1 = done (atomic; /api/system/info)
	// proxyColdBooted закрывается концом cold-boot-нуджа прокси-рантайма (F304).
	proxyColdBooted chan struct{}

	shutdownCtx    context.Context
	shutdownCancel context.CancelFunc

	// storage / settings / logging
	settingsStore *storage.SettingsStore
	mcpKeys       *storage.McpKeyStore
	settings      *storage.Settings
	awgStore      *storage.AWGTunnelStore

	// singboxDir — каталог sing-box для setupSingboxRuntime. В проде пустой
	// (оператор берёт дефолт рядом с бинарём); существует ради подмены
	// каталога во временный в пинах конструктора.
	singboxDir     string
	loggingService *logging.Service
	bootLog        *logging.ScopedLogger

	// NDMS CQRS layer
	ndmsTransportClient *ndmstransport.Client
	ndmsQueries         *ndmsquery.Queries
	ndmsSaveCoord       *ndmscommand.SaveCoordinator
	ndmsCommands        *ndmscommand.Commands
	ndmsDispatcher      *ndmsevents.Dispatcher
	ndmsHookSink        *api.HookSink
	ndmsMetricsPoller   *ndmsmetrics.Poller

	// tunnel core
	kmodLoader    *kmod.Loader
	wgClient      *wg.ClientImpl
	backendImpl   *backend.KernelBackend
	swapGate      *netdev.SwapGate // барьер списков на подмене устройства (D-N1), один на процесс
	stateMgr      *state.ManagerImpl
	eventBus      *events.Bus
	operator      ops.Operator
	nwgOp         *nwg.OperatorNativeWG
	wanModel      *wan.Model
	tunnelService *service.ServiceImpl

	// obfDispatcher — выбор бэкенда релея обфускатора (ядро/процесс); ставит
	// wireProxyrt, читает хук выключателя (только после srv.Start).
	obfDispatcher *obfuscator.Dispatcher
	// obfKmodTripped — сторож выключил kernel-релей в этой жизни демона
	// (§4.9); снимается только явным возвратом пользователя к ядру.
	obfKmodTripped atomic.Bool

	// opkgTunOwners — пять поставщиков занятости пула OpkgTun. Состав общий на
	// всех, кто выдаёт номера, и потому собирается один раз (opkgTunOwners).
	opkgTunOwners opkgTunOwners
	// opkgPool — общий пул номеров OpkgTun, ОДИН на процесс: второй экземпляр
	// означал бы две очереди на выбор, то есть отсутствие атомарности.
	opkgPool     *opkgtun.Pool
	catalog      *routing.CatalogImpl
	exitRegistry *exitreg.Registry
	// exitMirror — зеркальные записи tunnel-store реестра выходов. Держится
	// полем, а не локальной: одноразовые шаги посева (обнуление протухших
	// адресов) ходят в ту же ведомость, а второй экземпляр значил бы двух
	// владельцев одного файла.
	exitMirror *exitreg.StoreMirror
	orch       *orchestrator.Orchestrator

	// routing / aux services
	zapretService       *zapret.Service
	autolistService     *autolistdetect.Service
	geoDataStore        *geodata.GeoDataStore
	geoRefreshScheduler *geodata.GeoRefreshScheduler
	dnsRouteStore       *dnsroute.Store
	dnsRouteService     *dnsroute.ServiceImpl
	dnsFailover         *dnsroute.FailoverManager
	dnsRefreshScheduler *dnsroute.Scheduler
	staticRouteStore    *storage.StaticRouteStore
	staticRouteService  *staticroute.ServiceImpl
	presetCatalog       *presets.Catalog
	externalService     *external.Service
	systemTunnelSvc     *systemtunnel.ServiceImpl
	testService         *testing.Service
	pingCheckService    *pingcheck.Service
	pingCheckFacade     *pingcheck.Facade
	monitoringService   *monitoring.Service
	keeneticClient      *auth.KeeneticClient
	sessionStore        *auth.SessionStore
	trafficHistory      *traffic.History
	sysfsTrafficPoller  *traffic.SysfsPoller
	updaterService      *updater.Service
	managedService      *managed.Service
	vlessServerService  *vlessserver.Service
	tgWebProxyService   *tgwebproxy.Service
	cdnDispatcher       *cdndispatcher.Dispatcher
	ingressCoordinator  *serveringress.Coordinator
	terminalManager     *terminal.ManagerImpl
	clientRouteStore    *storage.ClientRouteStore
	clientRouteService  *clientroute.ServiceImpl
	accessPolicySvc     *accesspolicy.ServiceImpl

	// sing-box
	singboxOp           *singbox.Operator
	sbOrch              *singboxorch.Orchestrator
	singboxInstaller    *installer.Installer
	singboxHandler      *api.SingboxHandler
	clashProxy          *api.ClashProxy
	singboxConnsHandler *api.SingboxConnectionsHandler
	subStore            *subscription.Store
	subAdapter          *subscription.OperatorAdapter
	subSvc              *subscription.Service
	subGroupStore       *subscription.GroupStore
	awgoutboundsSvc     *awgoutbounds.ServiceImpl
	dnsRewriteSvc       *dnsrewrite.Service
	deviceProxySvc      *deviceproxy.Service
	routerSvc           *router.ServiceImpl
	routerCoord         routerExternalEngineLifecycle
	routerScheduler     *router.Scheduler
	awg3Store           *awg3endpoint.Store
	awg3Svc             *awg3endpoint.Service
	downloadSvc         *downloader.Service

	// пакет firc (AWGM Route)
	fircDetector   *fircpkg.Detector
	fircDaemon     fircpkg.Daemon
	fircEngine     *fircpkg.Engine
	fircManager    *fircpkg.Manager
	fircClient     *fircpkg.Client
	fircReader     server.FircReader
	fircPkgHandler *api.FircPkgHandler
	// legacyFircHold — проверка «прежний рантайм на месте, переезд не идёт» для
	// снятия Multi-WAN; nil — состояние неизвестно, уборка firc откладывается.
	legacyFircHold legacyFircHold
	// переезд с прежнего рантайма на пакет firc: одна задача на процесс
	fircRunner    *fircmigrate.Runner
	fircMigration *fircmigrate.Auto
	// uplinkRetired закрывается, когда фоновая уборка Multi-WAN кончилась
	// (или её нет); nil — не заводилась. Переезд firc ждёт её.
	uplinkRetired chan struct{}
	fircMigLog    fircMigrationLog

	// прокси-рантайм
	//
	// proxyStore — ОДИН экземпляр владельца proxy-instances.json на процесс:
	// читают его и потребители вне рантайма (подбор listen-порта старого
	// мира, импорт связанного туннеля), а второй экземпляр развёл бы
	// сериализацию записи по разным замкам.
	proxyStore *instancestore.Store
	proxyMgr   *manager.Manager

	// binariesRetryOnce — цикл повтора бута после ErrBinariesPending (F98)
	// заводится один раз на процесс: нуджей много (проводка, фазы бута,
	// WAN-хук), а ждущий загрузки цикл нужен один.
	binariesRetryOnce sync.Once

	// HTTP
	srv *server.Server

	// onExit collects the cleanups the setup phases used to register via
	// in-main defer statements. main() runs them (reverse order — same LIFO
	// as defer) after srv.Start returns.
	onExit []func()
}

// deferOnExit registers fn to run when main() returns. Phase methods use it
// instead of defer — a defer inside a setup method would fire at the end of
// that method, not at daemon shutdown.
func (a *app) deferOnExit(fn func()) {
	a.onExit = append(a.onExit, fn)
}

// runOnExit runs the registered cleanups in reverse registration order,
// mirroring defer's LIFO semantics.
func (a *app) runOnExit() {
	for i := len(a.onExit) - 1; i >= 0; i-- {
		a.onExit[i]()
	}
}
