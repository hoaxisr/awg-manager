package diagnostics

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/pingcheck"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/kmod"
	"github.com/hoaxisr/awg-manager/internal/sys/routerclock"
	"github.com/hoaxisr/awg-manager/internal/sys/routerinfo"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// Report is the top-level diagnostics report.
type Report struct {
	Version         string               `json:"version"`
	GeneratedAt     time.Time            `json:"generatedAt"`
	RouterClock     RouterClockInfo      `json:"routerClock"`
	Privacy         PrivacyInfo          `json:"privacy,omitempty"`
	DurationMs      int64                `json:"durationMs"`
	System          SystemInfo           `json:"system"`
	WAN             WANInfo              `json:"wan"`
	BootHealth      BootHealth           `json:"bootHealth"`
	AWGProxyModule  AWGProxyModule       `json:"awgProxyModule"`
	AWGMRelay       AWGMRelayModule      `json:"awgmRelay"`
	SingboxConfig   *SingboxConfigInfo   `json:"singboxConfig,omitempty"`
	JournalWarnings *JournalWarningsInfo `json:"journalWarnings,omitempty"`
	Firc            *FircInfo            `json:"firc,omitempty"`
	Tunnels         []TunnelInfo         `json:"tunnels"`
	Tests           []TestResult         `json:"tests"`
}

type PrivacyInfo struct {
	Sanitized bool     `json:"sanitized"`
	Rules     []string `json:"rules,omitempty"`
}

type RouterClockInfo struct {
	Time          time.Time `json:"time"`
	Timezone      string    `json:"timezone"`
	OffsetMinutes int       `json:"offsetMinutes"`
	Source        string    `json:"source,omitempty"`
	RawTZ         string    `json:"rawTZ,omitempty"`
}

// SystemInfo contains system-level diagnostics.
type SystemInfo struct {
	AppVersion    string                    `json:"appVersion"`
	KeeneticOS    string                    `json:"keeneticOS"`
	IsOS5         bool                      `json:"isOS5"`
	Arch          string                    `json:"arch"`
	Backend       string                    `json:"backend"`
	KernelModule  KernelModuleInfo          `json:"kernelModule"`
	TotalMemoryMB int                       `json:"totalMemoryMB"`
	Uptime        string                    `json:"uptime"`
	RouterDetails *routerinfo.RouterDetails `json:"routerDetails,omitempty"`
}

// KernelModuleInfo contains kernel module status.
type KernelModuleInfo struct {
	Exists bool `json:"exists"`
	Loaded bool `json:"loaded"`
}

// WANInfo contains WAN diagnostics.
type WANInfo struct {
	Interfaces     map[string]WANIfaceInfo `json:"interfaces"`
	AnyUp          bool                    `json:"anyUp"`
	NDMSRouteTable string                  `json:"ndmsRouteTable"`
	IPRouteTable   string                  `json:"ipRouteTable"`
	IPAddr         string                  `json:"ipAddr"`
}

// WANIfaceInfo is a single WAN interface status.
type WANIfaceInfo struct {
	Up    bool   `json:"up"`
	Label string `json:"label"`
}

// BootHealth детектит регрессию "enabled-туннели не были перезапущены
// при старте демона". Заполняется collectBootHealth.
type BootHealth struct {
	DaemonStartedAt  time.Time         `json:"daemonStartedAt"`
	DaemonUptimeSec  int               `json:"daemonUptimeSec"`
	GracePeriodSec   int               `json:"gracePeriodSec"`
	ExpectedRunning  []string          `json:"expectedRunning"`
	ActualRunning    []string          `json:"actualRunning"`
	NotStartedOnBoot []TunnelBootIssue `json:"notStartedOnBoot,omitempty"`
}

type TunnelBootIssue struct {
	TunnelID        string `json:"tunnelId"`
	TunnelName      string `json:"tunnelName"`
	Backend         string `json:"backend"`
	Enabled         bool   `json:"enabled"`
	AutoStart       bool   `json:"autoStart"`
	StoredStartedAt string `json:"storedStartedAt,omitempty"`
	Reason          string `json:"reason"` // "never_started"
}

// AWGProxyModule — состояние kmod awg-proxy (включая dmesg-сигналы).
// Заполняется collectAWGProxyModule. Всё в этой секции anonymized.
type AWGProxyModule struct {
	Loaded        bool     `json:"loaded"`
	Version       string   `json:"version,omitempty"`
	EndpointCount int      `json:"endpointCount"`
	RawList       string   `json:"rawList,omitempty"`
	DmesgLines    []string `json:"dmesgLines,omitempty"`
}

// AWGMRelayModule — состояние kernel-релея обфускатора Phobos (модуль
// awgm_relay, спека §4.10). Заполняется collectAWGMRelayModule.
type AWGMRelayModule struct {
	Loaded  bool   `json:"loaded"`
	Version string `json:"version,omitempty"`
	RawList string `json:"rawList,omitempty"`
	Slots   int    `json:"slots"`
}

// SingboxConfigInfo holds the merged sing-box config (sanitized) in the report.
type SingboxConfigInfo struct {
	Available bool           `json:"available"`
	Error     string         `json:"error,omitempty"`
	Config    map[string]any `json:"config,omitempty"`
}

// JournalWarningsInfo contains WARN/ERROR journal entries from both log buckets.
type JournalWarningsInfo struct {
	Levels         []string             `json:"levels"`
	LimitPerBucket int                  `json:"limitPerBucket"`
	AWGM           JournalWarningBucket `json:"awgm"`
	Singbox        JournalWarningBucket `json:"singbox"`
}

// JournalWarningBucket is one diagnostics journal excerpt for a concrete log bucket.
type JournalWarningBucket struct {
	Bucket                string             `json:"bucket"`
	Total                 int                `json:"total"`
	Included              int                `json:"included"`
	Truncated             bool               `json:"truncated"`
	BufferSize            int                `json:"bufferSize"`
	BufferCapacity        int                `json:"bufferCapacity"`
	BufferOldestTimestamp string             `json:"bufferOldestTimestamp,omitempty"`
	Entries               []logging.LogEntry `json:"entries"`
}

// TunnelInfo contains per-tunnel diagnostics.
type TunnelInfo struct {
	ID                   string         `json:"id"`
	Name                 string         `json:"name"`
	Status               string         `json:"status"`
	Enabled              bool           `json:"enabled"`
	Backend              string         `json:"backend"`
	InterfaceName        string         `json:"interfaceName"`
	ISPInterface         string         `json:"ispInterface"`
	ResolvedISPInterface string         `json:"resolvedIspInterface"`
	DefaultRoute         bool           `json:"defaultRoute"`
	Interface            IfaceInfo      `json:"interface"`
	Connection           ConnectionInfo `json:"connection"`
	Routes               RouteInfo      `json:"routes"`
	Firewall             FirewallInfo   `json:"firewall"`
	ConfigFile           string         `json:"configFile"`
	Settings             TunnelSettings `json:"settings"`
	PingCheck            *PingCheckInfo `json:"pingCheck,omitempty"`
	Proxy                *ProxyInfo     `json:"proxy,omitempty"`
}

// IfaceInfo contains interface state.
type IfaceInfo struct {
	NDMSState  string `json:"ndmsState"`
	KernelAddr string `json:"kernelAddr"`
	KernelIPv6 string `json:"kernelIPv6Addr"`
}

// ConnectionInfo contains tunnel connection state (unified for kernel and nativewg).
type ConnectionInfo struct {
	RawOutput       string `json:"rawOutput,omitempty"`
	LatestHandshake string `json:"latestHandshake"`
	TransferRx      string `json:"transferRx"`
	TransferTx      string `json:"transferTx"`
	ConnectedAt     string `json:"connectedAt,omitempty"`
}

// TunnelSettings contains tunnel configuration from storage.
type TunnelSettings struct {
	MTU        int      `json:"mtu"`
	DNS        string   `json:"dns,omitempty"`
	AllowedIPs []string `json:"allowedIps,omitempty"`
	Qlen       int      `json:"qlen,omitempty"`
	Jc         int      `json:"jc,omitempty"`
	Jmin       int      `json:"jmin,omitempty"`
	Jmax       int      `json:"jmax,omitempty"`
	S1         int      `json:"s1,omitempty"`
	S2         int      `json:"s2,omitempty"`
	S3         int      `json:"s3,omitempty"`
	S4         int      `json:"s4,omitempty"`
	H1         string   `json:"h1,omitempty"`
	H2         string   `json:"h2,omitempty"`
	H3         string   `json:"h3,omitempty"`
	H4         string   `json:"h4,omitempty"`
	I1         string   `json:"i1,omitempty"`
	I2         string   `json:"i2,omitempty"`
	I3         string   `json:"i3,omitempty"`
	I4         string   `json:"i4,omitempty"`
	I5         string   `json:"i5,omitempty"`

	ISPInterfaceLabel string           `json:"ispInterfaceLabel,omitempty"`
	PingCheckConfig   *PingCheckConfig `json:"pingCheckConfig,omitempty"`
}

// PingCheckConfig contains per-tunnel ping check settings from storage.
type PingCheckConfig struct {
	Enabled       bool   `json:"enabled"`
	Method        string `json:"method"`
	Target        string `json:"target"`
	Interval      int    `json:"interval"`
	FailThreshold int    `json:"failThreshold"`
}

// PingCheckInfo contains runtime ping check status from facade.
type PingCheckInfo struct {
	Status        string `json:"status"`
	Method        string `json:"method"`
	FailCount     int    `json:"failCount"`
	FailThreshold int    `json:"failThreshold"`
	RestartCount  int    `json:"restartCount"`
	SuccessCount  int    `json:"successCount,omitempty"`
}

// ProxyInfo contains awg_proxy status for nativewg tunnels.
type ProxyInfo struct {
	Loaded        bool   `json:"loaded"`
	Version       string `json:"version"`
	RawListEntry  string `json:"rawListEntry"`
	ListenPort    int    `json:"listenPort"`
	EndpointMatch bool   `json:"endpointMatch"`
	RxBytes       string `json:"rxBytes"`
	TxBytes       string `json:"txBytes"`

	BindIface        string `json:"bindIface,omitempty"`
	ActualRouteIface string `json:"actualRouteIface"`
	ActualRouteVia   string `json:"actualRouteVia"`
	WantedISP        string `json:"wantedIsp,omitempty"`
	RouteMatch       bool   `json:"routeMatch"`
}

// RouteInfo contains route state.
type RouteInfo struct {
	EndpointRoute string `json:"endpointRoute"`
	DefaultRoute  string `json:"defaultRoute"`
}

// FirewallInfo contains firewall rules.
type FirewallInfo struct {
	IPTablesRules []string `json:"iptablesRules"`
}

// TestResult is a single test result.
type TestResult struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	TunnelID    string `json:"tunnelId,omitempty"`
	TunnelName  string `json:"tunnelName,omitempty"`
	Status      string `json:"status"` // pass, fail, warn, skip, error
	Detail      string `json:"detail"`
}

const (
	StatusPass  = "pass"
	StatusFail  = "fail"
	StatusWarn  = "warn"
	StatusSkip  = "skip"
	StatusError = "error"
)

// RunStatus is the current state of a diagnostic run.
type RunStatus struct {
	Status   string `json:"status"` // idle, running, done, error
	Progress string `json:"progress"`
	Error    string `json:"error,omitempty"`
}

// processStartedAt записывает момент старта процесса демона. Используется
// collectBootHealth чтобы понимать прошёл ли grace-период с boot.
// По умолчанию инициализируется временем импорта пакета (это близко к
// старту демона, потому что main.go импортирует пакет рано). Чтобы зафиксировать
// точный момент старта main, вызови SetProcessStartedAt(time.Now()) из main.go.
var processStartedAt = time.Now()

// SetProcessStartedAt позволяет main установить точное время старта.
// Тесты могут вызывать с фиксированным временем для детерминированности.
func SetProcessStartedAt(t time.Time) {
	processStartedAt = t
}

// RunOptions configures a diagnostic run.
type RunOptions struct {
	IncludeRestart bool
	// TunnelID, when non-empty, limits the run to the named tunnel only.
	// Set to a tunnel UUID for AWG tunnels or "singbox:<tag>" for sing-box.
	// Global system tests are skipped; only per-tunnel probes run.
	TunnelID string
}

// DiagEvent is a single event emitted during a diagnostic run.
type DiagEvent struct {
	Type string `json:"type"` // "phase", "test", "done", "error"

	// phase event fields
	Phase string `json:"phase,omitempty"`
	Label string `json:"label,omitempty"`

	// test event fields
	Test *TestEvent `json:"test,omitempty"`

	// done event fields
	Summary *DoneSummary `json:"summary,omitempty"`

	// error event fields
	Message string `json:"message,omitempty"`
}

// TestEvent is a single test result streamed to the client.
type TestEvent struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	Status      string `json:"status"`
	Detail      string `json:"detail"`
	TunnelID    string `json:"tunnelId,omitempty"`
	TunnelName  string `json:"tunnelName,omitempty"`
	Level       string `json:"level"`
}

// DoneSummary is sent as the final event.
type DoneSummary struct {
	Total     int  `json:"total"`
	Passed    int  `json:"passed"`
	Failed    int  `json:"failed"`
	Skipped   int  `json:"skipped"`
	HasReport bool `json:"hasReport"`
}

const (
	LevelBasic    = "basic"
	LevelDetailed = "detailed"
)

// testLevels maps test name to display level.
var testLevels = map[string]string{
	"wan_connectivity":            LevelBasic,
	"ndms_health":                 LevelBasic,
	"kernel_module":               LevelBasic,
	"dns_resolve":                 LevelBasic,
	"endpoint_reachable":          LevelBasic,
	"awg_handshake":               LevelBasic,
	"tunnel_connectivity":         LevelBasic,
	"restart_cycle":               LevelBasic,
	"endpoint_route_check":        LevelDetailed,
	"firewall_rules":              LevelDetailed,
	"config_parse":                LevelDetailed,
	"interface_state_consistency": LevelDetailed,
	"mtu_check":                   LevelDetailed,
	"route_leak_check":            LevelDetailed,
	"dns_leak_check":              LevelDetailed,
	"proxy_health":                LevelBasic,
	"pingcheck_health":            LevelBasic,
	"direct_connectivity":         LevelBasic,
	"singbox_runtime":             LevelBasic,
	"singbox_tunnel_state":        LevelBasic,
	"singbox_tunnel_connectivity": LevelBasic,
	"singbox_tunnel_latency":      LevelBasic,
	"singbox_proxy_port":          LevelBasic,
	"singbox_alt_connectivity":    LevelBasic,
}

func testLevel(name string) string {
	if l, ok := testLevels[name]; ok {
		return l
	}
	return LevelDetailed
}

// TunnelServiceForDiag is the subset of service.Service used by diagnostics.
type TunnelServiceForDiag interface {
	List(ctx context.Context) ([]service.TunnelWithStatus, error)
	Start(ctx context.Context, tunnelID string) error
	Stop(ctx context.Context, tunnelID string) error
	Restart(ctx context.Context, tunnelID string) error
	SetEnabled(ctx context.Context, tunnelID string, enabled bool) error
	WANModel() *wan.Model
	GetResolvedISP(tunnelID string) string
}

// LogServiceForDiag is the subset of logging.Service used by diagnostics.
type LogServiceForDiag interface {
	// Bucket helpers used by journalWarnings report section.
	GetBucketLogs(bucket logging.Bucket, group, subgroup, level string, limit, offset int) ([]logging.LogEntry, int)
	GetBucketStats(bucket logging.Bucket) logging.BufferStats
}

// PingCheckForDiag is the subset of pingcheck facade used by diagnostics.
type PingCheckForDiag interface {
	GetStatus() []pingcheck.TunnelStatus
}

// SingboxForDiag is the subset of singbox.Operator used by diagnostics.
type SingboxForDiag interface {
	GetStatus(ctx context.Context) singbox.Status
	ListTunnels(ctx context.Context) ([]singbox.TunnelInfo, error)
}

// SingboxSubMember is a subscription member view used by diagnostics.
// Only active+enabled members are probed; the rest surface as Skip so
// the UI can explain why no test ran. ActiveKnown=false signals that
// active-member detection itself failed and diagnostics must not guess.
type SingboxSubMember struct {
	Tag string
	// ListenPort is the subscription's mixed-inbound port (one per
	// subscription, shared by all members via the selector). Same value
	// is propagated to every SingboxSubMember of the same subscription;
	// only meaningful for probing the currently-active member.
	ListenPort  int
	Enabled     bool
	Active      bool
	ActiveKnown bool
}

// Deps holds all dependencies needed by the diagnostics runner.
type Deps struct {
	TunnelService        TunnelServiceForDiag
	NDMSQueries          *query.Queries
	NDMSGetter           query.Getter // общий клиент RCI для routerinfo
	KmodLoader           *kmod.Loader
	TunnelStore          *storage.AWGTunnelStore
	LogService           LogServiceForDiag
	AppVersion           string
	PingCheckFacade      PingCheckForDiag
	Singbox              SingboxForDiag
	SingboxSubMembers    func() []SingboxSubMember
	SingboxConfigPreview func() (string, error)
	AppLogger            logging.AppLogger
	Firc                 FircForDiag
	FircDetect           func() (fircpkg.Info, error)
}

// Runner executes diagnostic runs.
type Runner struct {
	deps   Deps
	appLog *logging.ScopedLogger

	mu          sync.Mutex
	status      RunStatus
	result      *Report
	subscribers []chan DiagEvent
	opts        RunOptions

	// readAWGMRelayVersion / readAWGMRelayList — шов для теста
	// collectAWGMRelayModule: реальные /proc-файлы недоступны в CI.
	// NewRunner задаёт боевые реализации; поле nil означает, что Runner
	// собран напрямую литералом (как в других тестах пакета) и эти два
	// коллектора не вызываются.
	readAWGMRelayVersion func() ([]byte, error)
	readAWGMRelayList    func() ([]byte, error)
}

// NewRunner creates a new diagnostics runner.
func NewRunner(deps Deps) *Runner {
	return &Runner{
		deps:                 deps,
		appLog:               logging.NewScopedLogger(deps.AppLogger, logging.GroupSystem, logging.SubDiagnostics),
		status:               RunStatus{Status: "idle"},
		readAWGMRelayVersion: func() ([]byte, error) { return os.ReadFile("/proc/awgm_relay/version") },
		readAWGMRelayList:    func() ([]byte, error) { return kmod.ReadProc("/proc/awgm_relay/list") },
	}
}

// Run starts a diagnostic run in the background.
// Returns error if a run is already in progress.
func (r *Runner) Run(ctx context.Context) error {
	r.mu.Lock()
	if r.status.Status == "running" {
		r.mu.Unlock()
		return fmt.Errorf("diagnostics already running")
	}
	r.status = RunStatus{Status: "running", Progress: "Запуск диагностики..."}
	r.result = nil
	r.mu.Unlock()

	go r.execute(context.Background())
	return nil
}

// Status returns the current run status.
func (r *Runner) Status() RunStatus {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.status
}

// Result returns the last completed report as JSON bytes.
// Returns nil if no report is available.
func (r *Runner) Result() ([]byte, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.result == nil {
		return nil, fmt.Errorf("no report available")
	}
	return json.MarshalIndent(r.result, "", "  ")
}

func (r *Runner) setProgress(msg string) {
	r.mu.Lock()
	r.status.Progress = msg
	r.mu.Unlock()
}

func (r *Runner) subscribe() chan DiagEvent {
	r.mu.Lock()
	defer r.mu.Unlock()
	ch := make(chan DiagEvent, 64)
	r.subscribers = append(r.subscribers, ch)
	return ch
}

func (r *Runner) emit(ev DiagEvent) {
	r.mu.Lock()
	defer r.mu.Unlock()
	for _, ch := range r.subscribers {
		select {
		case ch <- ev:
		default:
		}
	}
}

func (r *Runner) emitPhase(phase, label string) {
	r.setProgress(label)
	r.emit(DiagEvent{Type: "phase", Phase: phase, Label: label})
}

func (r *Runner) emitTest(tr TestResult) {
	r.emit(DiagEvent{
		Type: "test",
		Test: &TestEvent{
			Name:        tr.Name,
			Description: tr.Description,
			Status:      tr.Status,
			Detail:      tr.Detail,
			TunnelID:    tr.TunnelID,
			TunnelName:  tr.TunnelName,
			Level:       testLevel(tr.Name),
		},
	})
}

func (r *Runner) closeSubscribers() {
	r.mu.Lock()
	defer r.mu.Unlock()
	for _, ch := range r.subscribers {
		close(ch)
	}
	r.subscribers = nil
}

// RunWithStream starts a diagnostic run and returns a channel of events.
// If a run is already in progress, it subscribes to the existing run.
func (r *Runner) RunWithStream(ctx context.Context, opts RunOptions) (<-chan DiagEvent, error) {
	ch, _ := r.start(opts, true)
	return ch, nil
}

// Start starts a run with opts unless one is in progress, and says which.
// started false: another run — with its own options — is going, and
// nothing was subscribed. RunWithStream joins that run instead; a caller
// whose options matter (MCP: no restart test unless asked) must not, and
// the check and the start are one step under r.mu here (begin).
func (r *Runner) Start(opts RunOptions) (events <-chan DiagEvent, started bool) {
	return r.start(opts, false)
}

func (r *Runner) start(opts RunOptions, join bool) (<-chan DiagEvent, bool) {
	alreadyRunning := r.begin(opts)

	if alreadyRunning && !join {
		return nil, false
	}
	ch := r.subscribe()

	if !alreadyRunning {
		go r.executeStream(context.Background())
	}

	return ch, !alreadyRunning
}

// begin marks a run started unless one is, and reports whether one was.
// Only a full run replaces the report: a single-target run produces none
// (executeStream keeps the report for full runs only), so clearing it would
// leave nothing behind but the previous full sweep lost.
func (r *Runner) begin(opts RunOptions) (alreadyRunning bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.status.Status == "running" {
		return true
	}
	r.status = RunStatus{Status: "running", Progress: "Запуск диагностики..."}
	if opts.TunnelID == "" {
		r.result = nil
	}
	r.opts = opts
	return false
}

func (r *Runner) execute(ctx context.Context) {
	r.opts = RunOptions{
		IncludeRestart: true,
	}
	r.executeStream(ctx)
}

func (r *Runner) executeStream(ctx context.Context) {
	start := time.Now()
	clock := routerclock.Get()
	generatedAt := clock.Now
	r.appLog.Info("run", "", "Diagnostics started")
	report := newReport(generatedAt, clock)

	singleTunnel := r.opts.TunnelID
	isGlobalOnly := singleTunnel == "__global__"
	isSingleSingbox := strings.HasPrefix(singleTunnel, "singbox:")

	var allResults []TestResult

	defer func() {
		if rec := recover(); rec != nil {
			r.emit(DiagEvent{Type: "error", Message: fmt.Sprintf("panic: %v", rec)})
			r.appLog.Error("run", "", fmt.Sprintf("Diagnostics panicked: %v", rec))
			r.mu.Lock()
			r.status = RunStatus{Status: "error", Error: fmt.Sprintf("panic: %v", rec)}
			r.mu.Unlock()
			r.closeSubscribers()
			return
		}

		report.DurationMs = time.Since(start).Milliseconds()
		report.Tests = allResults
		r.appLog.Info("run", "", fmt.Sprintf("Diagnostics complete in %dms (%d tests)", report.DurationMs, len(allResults)))

		summary := &DoneSummary{Total: len(allResults)}
		for _, tr := range allResults {
			switch tr.Status {
			case StatusPass:
				summary.Passed++
			case StatusFail:
				summary.Failed++
			case StatusSkip:
				summary.Skipped++
			}
		}

		// Full report only available for complete runs, not quick single-target probes.
		if singleTunnel == "" && !isGlobalOnly {
			sanitizeReportPrivacy(report)
			anonymize(report)
			r.mu.Lock()
			r.result = report
			r.mu.Unlock()
			summary.HasReport = true
		}

		r.emit(DiagEvent{Type: "done", Summary: summary})

		r.mu.Lock()
		r.status = RunStatus{Status: "done", Progress: "Готово"}
		r.mu.Unlock()

		r.closeSubscribers()
	}()

	// System-wide collection: full runs and global-only probes need it;
	// per-tunnel sing-box probes can skip it entirely.
	if singleTunnel == "" || isGlobalOnly {
		r.emitPhase("collect_system", "Сбор информации о системе...")
		report.System = r.collectSystem(ctx)

		r.emitPhase("collect_wan", "Сбор информации о WAN...")
		report.WAN = r.collectWAN(ctx)

		r.emitPhase("collect_boot_health", "Проверка boot-состояния...")
		report.BootHealth = r.collectBootHealth(ctx)

		r.emitPhase("collect_proxy_module", "Состояние awg-proxy...")
		report.AWGProxyModule = r.collectAWGProxyModule(ctx)

		r.emitPhase("collect_awgm_relay", "Состояние awgm_relay...")
		report.AWGMRelay = r.collectAWGMRelayModule()

		r.emitPhase("collect_singbox_config", "Сбор sing-box config...")
		report.SingboxConfig = r.collectSingboxConfig()
	}

	// AWG tunnel collection: needed for full runs and single AWG-tunnel probes.
	if singleTunnel == "" || (!isSingleSingbox && !isGlobalOnly) {
		r.emitPhase("collect_tunnels", "Сбор информации о туннелях...")
		report.Tunnels = r.collectTunnels(ctx)
	}

	allResults = r.runTestsWithEvents(ctx, report)

	if singleTunnel == "" {
		r.emitPhase("collect_journal_warnings", "Сбор WARN/ERROR из журнала...")
		report.JournalWarnings = r.collectJournalWarnings()
		convertJournalWarningsToRouterTime(report.JournalWarnings, clock.Location)

		r.emitPhase("collect_firc", "Состояние AWGM Route...")
		report.Firc = r.collectFirc(ctx)
	}

	convertReportTimesToRouterTime(report, clock.Location)
}

func newReport(generatedAt time.Time, clock routerclock.Info) *Report {
	return &Report{
		Version:     "1.0",
		GeneratedAt: generatedAt,
		RouterClock: RouterClockInfo{
			Time:          generatedAt,
			Timezone:      clock.ZoneName,
			OffsetMinutes: clock.OffsetMinutes,
			Source:        clock.Source,
			RawTZ:         clock.RawTZ,
		},
	}
}
