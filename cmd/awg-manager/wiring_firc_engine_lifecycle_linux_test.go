//go:build linux

package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/firc"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/testutil"
)

// Self-exec fake awgm-box/sing-box binary hook so Process.matchesBinary (/proc/<pid>/cmdline
// argv0 basename == "awgm-box"), `version`, `check`, and
// Clash API readiness probing work without an external awgm-box executable.
func init() {
	base := filepath.Base(os.Args[0])
	if base != "awgm-box" && base != "sing-box" {
		return
	}
	sub := ""
	if len(os.Args) > 1 {
		sub = os.Args[1]
	}
	switch sub {
	case "version":
		fmt.Println("sing-box version 1.14.0")
		os.Exit(0)
	case "check":
		os.Exit(0)
	case "run":
		configDir := ""
		for i := 2; i < len(os.Args)-1; i++ {
			if os.Args[i] == "-C" || os.Args[i] == "-D" {
				configDir = os.Args[i+1]
				break
			}
		}
		clashAddr := strings.TrimSpace(os.Getenv("AWGM_TEST_SINGBOX_CLASH_ADDR"))
		if configDir != "" {
			if raw, err := os.ReadFile(filepath.Join(configDir, "00-base.json")); err == nil {
				var cfg struct {
					Experimental struct {
						ClashAPI struct {
							ExternalController string `json:"external_controller"`
						} `json:"clash_api"`
					} `json:"experimental"`
				}
				if json.Unmarshal(raw, &cfg) == nil && strings.TrimSpace(cfg.Experimental.ClashAPI.ExternalController) != "" {
					clashAddr = strings.TrimSpace(cfg.Experimental.ClashAPI.ExternalController)
				}
			}
		}
		var srv *http.Server
		if clashAddr != "" {
			ln, err := net.Listen("tcp", clashAddr)
			if err != nil {
				fmt.Fprintf(os.Stderr, "FATAL[0000] clash listen %s: %v\n", clashAddr, err)
				os.Exit(1)
			}
			srv = &http.Server{
				Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					w.Header().Set("Content-Type", "application/json")
					_, _ = w.Write([]byte(`{"version":"1.14.0","proxies":{}}`))
				}),
			}
			go func() { _ = srv.Serve(ln) }()
		}
		_, _ = fmt.Fprintln(os.Stderr, "INFO[0000] sing-box started")

		sigCh := make(chan os.Signal, 4)
		signal.Notify(sigCh, syscall.SIGHUP, syscall.SIGTERM, syscall.SIGINT)
		for sig := range sigCh {
			if sig == syscall.SIGHUP {
				continue
			}
			if srv != nil {
				shutCtx, cancel := context.WithTimeout(context.Background(), time.Second)
				_ = srv.Shutdown(shutCtx)
				cancel()
			}
			os.Exit(0)
		}
	default:
		os.Exit(0)
	}
}

type lifecycleNoopWANCollector struct{}

func (lifecycleNoopWANCollector) Collect(_ context.Context) ([]string, error) {
	return []string{"203.0.113.2/32"}, nil
}

type faultyRouterCoord struct {
	inner      *router.ServiceImpl
	failPark   atomic.Bool
	failResume atomic.Bool
}

func (f *faultyRouterCoord) ParkForExternalEngine(ctx context.Context) error {
	if f.failPark.Load() {
		return errors.New("injected router park failure")
	}
	return f.inner.ParkForExternalEngine(ctx)
}

func (f *faultyRouterCoord) ResumeFromExternalEngine(ctx context.Context) error {
	if f.failResume.Load() {
		return errors.New("injected router resume failure")
	}
	return f.inner.ResumeFromExternalEngine(ctx)
}

type lifecycleHarness struct {
	t             *testing.T
	dataDir       string
	singboxDir    string
	clashPort     int
	app           *app
	singboxH      *api.SingboxHandler
	fircSrv       *httptest.Server
	fircRunning   *atomic.Bool
	failFircStart atomic.Bool
	routerFault   *faultyRouterCoord
	mux           *http.ServeMux
	closed        bool
}

func seedLifecycleDiskState(t *testing.T, rootDir string, clashPort int) (dataDir, singboxDir string) {
	t.Helper()
	dataDir = filepath.Join(rootDir, "data")
	singboxDir = filepath.Join(rootDir, "singbox")
	cfgDir := filepath.Join(singboxDir, "config.d")
	fircDir := filepath.Join(dataDir, "firc")
	for _, d := range []string{dataDir, cfgDir, fircDir} {
		if err := os.MkdirAll(d, 0755); err != nil {
			t.Fatalf("mkdir %s: %v", d, err)
		}
	}

	selfExe, err := os.Executable()
	if err != nil {
		t.Fatalf("os.Executable: %v", err)
	}
	sbBin := filepath.Join(singboxDir, "awgm-box")
	if err := os.Symlink(selfExe, sbBin); err != nil {
		t.Fatalf("symlink stub awgm-box: %v", err)
	}

	store := storage.NewSettingsStore(dataDir)
	if _, err := store.Load(); err != nil {
		t.Fatalf("seed settings load: %v", err)
	}
	if err := store.Update(func(s *storage.Settings) error {
		s.CreateNDMSProxyForSingbox = false
		s.SingboxClashPort = clashPort
		s.SingboxRouter = storage.SingboxRouterSettings{
			Enabled:       true,
			PolicyName:    "Policy0",
			DeviceMode:    "all",
			RoutingMode:   "tproxy",
			WANAutoDetect: true,
			RoutingEngine: "sing-box",
		}
		return nil
	}); err != nil {
		t.Fatalf("seed settings update: %v", err)
	}

	tunnelsJSON := `{"outbounds":[{"type":"vless","tag":"tun-a","server":"198.51.100.10","server_port":443}]}` + "\n"
	if err := os.WriteFile(filepath.Join(cfgDir, "10-tunnels.json"), []byte(tunnelsJSON), 0600); err != nil {
		t.Fatalf("write 10-tunnels.json: %v", err)
	}
	if err := os.WriteFile(filepath.Join(fircDir, "tunnels.yaml"), []byte("[]\n"), 0600); err != nil {
		t.Fatalf("write empty firc tunnels.yaml: %v", err)
	}
	if err := os.WriteFile(filepath.Join(fircDir, "groups.yaml"), []byte("[]\n"), 0600); err != nil {
		t.Fatalf("write empty firc groups.yaml: %v", err)
	}
	return dataDir, singboxDir
}

func startLifecycleApp(t *testing.T, dataDir, singboxDir string, clashPort int, sharedFircRunning *atomic.Bool) *lifecycleHarness {
	return startLifecycleAppWithNDMS(t, dataDir, singboxDir, clashPort, sharedFircRunning, nil)
}

func startLifecycleAppWithNDMS(t *testing.T, dataDir, singboxDir string, clashPort int, sharedFircRunning *atomic.Bool, fakeNDMS *query.FakeNDMS) *lifecycleHarness {
	t.Helper()
	t.Setenv("AWGM_TEST_SINGBOX_CLASH_ADDR", fmt.Sprintf("127.0.0.1:%d", clashPort))
	restorePaths(t)
	applyDataDir(dataDir)

	settingsStore := storage.NewSettingsStore(dataDir)
	snap, err := settingsStore.Load()
	if err != nil {
		t.Fatalf("settingsStore.Load: %v", err)
	}
	logSvc := logging.NewService(settingsStore)
	bootLog := logging.NewScopedLogger(logSvc, logging.GroupSystem, logging.SubBoot)

	a := &app{
		dataDir:        dataDir,
		singboxDir:     singboxDir,
		settingsStore:  settingsStore,
		settings:       snap,
		eventBus:       events.NewBus(),
		loggingService: logSvc,
		bootLog:        bootLog,
	}
	if fakeNDMS != nil {
		q := query.NewQueries(query.Deps{Getter: fakeNDMS, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
		c := command.NewCommands(command.Deps{
			Poster:  fakeNDMS,
			Queries: q,
			Save:    command.NewSaveCoordinator(fakeNDMS, nil, time.Hour, time.Hour, 0, q.RunningConfig),
			IsOS5:   func() bool { return true },
		})
		a.ndmsQueries = q
		a.ndmsCommands = c
	}
	a.setupSingboxRuntime()

	routerSvc := router.NewService(router.Deps{
		AppLog:             logSvc,
		Settings:           settingsStore,
		Singbox:            a.singboxOp,
		Orch:               a.sbOrch,
		Events:             a.eventBus,
		Bus:                a.eventBus,
		IPTables:           router.NewNoopIPTables(),
		WANIPCollector:     lifecycleNoopWANCollector{},
		NetfilterPreflight: func(context.Context) error { return nil },
		XtDscpProbe:        func(context.Context) bool { return false },
		ListeningProbe: func() bool {
			r, _ := a.singboxOp.IsRunning()
			return r
		},
	})
	a.routerSvc = routerSvc
	rc := &faultyRouterCoord{inner: routerSvc}
	a.routerCoord = rc

	if sharedFircRunning == nil {
		sharedFircRunning = &atomic.Bool{}
	}
	h := &lifecycleHarness{
		t:           t,
		dataDir:     dataDir,
		singboxDir:  singboxDir,
		clashPort:   clashPort,
		app:         a,
		singboxH:    api.NewSingboxHandler(a.singboxOp, a.eventBus, nil, nil, logSvc),
		fircRunning: sharedFircRunning,
		routerFault: rc,
	}

	var fircMu sync.Mutex
	var extCfg firc.ExtConfig
	h.fircSrv = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !h.fircRunning.Load() {
			http.Error(w, "fircd stopped", http.StatusServiceUnavailable)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.Method == http.MethodGet && r.URL.Path == "/api/v1/system/netfilter":
			_, _ = w.Write([]byte(`{"available":true,"chainsPresent":true,"rulesCount":1}`))
		case r.Method == http.MethodGet && r.URL.Path == "/api/v1/tunnels":
			_, _ = w.Write([]byte(`{"tunnels":[]}`))
		case r.Method == http.MethodPut && r.URL.Path == "/api/v1/tunnels":
			_, _ = w.Write([]byte(`{"tunnels":[],"applied":0}`))
		case r.Method == http.MethodGet && r.URL.Path == "/api/v1/groups":
			_, _ = w.Write([]byte(`{"groups":[]}`))
		case r.Method == http.MethodPut && r.URL.Path == "/api/v1/groups":
			_, _ = w.Write([]byte(`{"groups":[]}`))
		case r.Method == http.MethodGet && r.URL.Path == "/api/v1/system/settings":
			_, _ = w.Write([]byte(`{"settings":{}}`))
		case r.Method == http.MethodPut && r.URL.Path == "/api/v1/system/settings":
			_, _ = w.Write([]byte(`{"applied":[],"pendingRestart":[]}`))
		case r.Method == http.MethodPut && strings.HasPrefix(r.URL.Path, "/api/v1/ext"):
			fircMu.Lock()
			_ = json.NewDecoder(r.Body).Decode(&extCfg)
			fircMu.Unlock()
			_, _ = w.Write([]byte(`{"ok":true}`))
		default:
			_, _ = w.Write([]byte(`{}`))
		}
	}))

	a.fircOp = firc.NewOperator(firc.Options{
		ConfigDir:   filepath.Join(dataDir, "firc"),
		InboundPort: firc.DefaultMixedInboundPort,
	})
	a.fircOp.SetClient(firc.NewHTTPClient(h.fircSrv.URL, h.fircSrv.Client()))
	a.fircOp.SetLifecycleHooks(
		func(_ context.Context) error {
			if h.failFircStart.Load() {
				return errors.New("injected firc start failure")
			}
			h.fircRunning.Store(true)
			return nil
		},
		func(_ context.Context) error {
			h.fircRunning.Store(false)
			return nil
		},
	)

	a.fircHandler = api.NewFircHandler(a.fircOp)
	a.fircHandler.SetSettingsStore(settingsStore)
	a.fircHandler.SetEventBus(a.eventBus)
	a.fircHandler.SetSingboxConfigDir(filepath.Join(singboxDir, "config.d"))
	a.wireFircEngineCoordinator()
	a.completeFircStartup()

	h.mux = http.NewServeMux()
	passthrough := func(fn http.HandlerFunc) http.HandlerFunc { return fn }
	a.fircHandler.RegisterRoutes(h.mux, passthrough)
	h.mux.HandleFunc("POST /api/singbox/control", h.singboxH.Control)

	t.Cleanup(func() {
		h.Close(true)
	})
	return h
}

func (h *lifecycleHarness) Close(stopChild bool) {
	if h.closed {
		return
	}
	h.closed = true
	if h.app != nil && h.app.sbOrch != nil {
		h.app.sbOrch.Close()
	}
	if stopChild && h.app != nil && h.app.singboxOp != nil {
		_ = h.app.singboxOp.Stop()
		if proc := h.app.singboxOp.Process(); proc != nil {
			proc.Close()
		}
	}
	if h.app != nil && h.app.loggingService != nil {
		h.app.loggingService.Stop()
	}
	if h.fircSrv != nil {
		h.fircSrv.Close()
	}
}

func (h *lifecycleHarness) runWatchdogTick(ctx context.Context) {
	h.t.Helper()
	wd := singbox.NewWatchdog(h.app.singboxOp, nil, nil)
	wCtx, cancel := context.WithTimeout(ctx, 25*time.Millisecond)
	defer cancel()
	wd.Run(wCtx)
}

func (h *lifecycleHarness) postFircControl(action string) (int, string) {
	h.t.Helper()
	body := strings.NewReader(`{"action":"` + action + `"}`)
	req := httptest.NewRequest(http.MethodPost, "/api/firc/control", body)
	rec := httptest.NewRecorder()
	h.mux.ServeHTTP(rec, req)
	return rec.Code, rec.Body.String()
}

func (h *lifecycleHarness) postSingboxControl(action string) (int, string) {
	h.t.Helper()
	body, err := json.Marshal(api.SingboxControlRequest{Action: action})
	if err != nil {
		h.t.Fatalf("marshal control request: %v", err)
	}
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/control", bytes.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	h.mux.ServeHTTP(rec, req)
	return rec.Code, rec.Body.String()
}

func (h *lifecycleHarness) loadSettings() *storage.Settings {
	h.t.Helper()
	s, err := h.app.settingsStore.Load()
	if err != nil {
		h.t.Fatalf("settingsStore.Load: %v", err)
	}
	return s
}

func (h *lifecycleHarness) bootstrapRunningSingboxWithActiveRouter(ctx context.Context) {
	h.t.Helper()
	if err := h.app.singboxOp.Start(); err != nil {
		h.t.Fatalf("singboxOp.Start: %v", err)
	}
	if err := h.app.routerSvc.Reconcile(ctx); err != nil {
		h.t.Fatalf("initial routerSvc.Reconcile: %v", err)
	}
	if running, _ := h.app.singboxOp.IsRunning(); !running {
		h.t.Fatalf("expected sing-box running after bootstrap")
	}
	st, err := h.app.routerSvc.GetStatus(ctx)
	if err != nil {
		h.t.Fatalf("initial routerSvc.GetStatus: %v", err)
	}
	if !st.Active || st.ParkedByExternalEngine {
		h.t.Fatalf("expected router active & unparked after bootstrap, got %+v", st)
	}
}

// startFircAfterSingboxStop — обычный путь пользователя: остановить sing-box,
// затем запустить AWGM Route.
func (h *lifecycleHarness) startFircAfterSingboxStop() {
	h.t.Helper()
	if code, body := h.postSingboxControl("stop"); code != http.StatusOK {
		h.t.Fatalf("sing-box stop: HTTP %d: %s", code, body)
	}
	if code, body := h.postFircControl("start"); code != http.StatusOK {
		h.t.Fatalf("firc start: HTTP %d: %s", code, body)
	}
}

func (h *lifecycleHarness) assertEngine(engine string, byEngine, manual bool) {
	h.t.Helper()
	s := h.loadSettings()
	if s.SingboxRouter.RoutingEngine != engine || s.SingboxStoppedByEngine != byEngine || s.SingboxManuallyStopped != manual {
		h.t.Fatalf("settings: engine=%q byEngine=%v manual=%v, want %q/%v/%v",
			s.SingboxRouter.RoutingEngine, s.SingboxStoppedByEngine, s.SingboxManuallyStopped, engine, byEngine, manual)
	}
}

func (h *lifecycleHarness) assertSingboxStaysDown(ctx context.Context) {
	h.t.Helper()
	h.runWatchdogTick(ctx)
	if err := h.app.singboxOp.Reconcile(ctx); err != nil {
		h.t.Fatalf("singbox Reconcile: %v", err)
	}
	if err := h.app.routerSvc.Reconcile(ctx); err != nil {
		h.t.Fatalf("router Reconcile: %v", err)
	}
	if running, _ := h.app.singboxOp.IsRunning(); running {
		h.t.Fatal("sing-box поднялся сам")
	}
}

func newLifecycle(t *testing.T) (*lifecycleHarness, string, string, int, *atomic.Bool) {
	t.Helper()
	clashPort := testutil.FreePort(t)
	dataDir, singboxDir := seedLifecycleDiskState(t, t.TempDir(), clashPort)
	sharedFirc := &atomic.Bool{}
	h := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)
	h.bootstrapRunningSingboxWithActiveRouter(context.Background())
	return h, dataDir, singboxDir, clashPort, sharedFirc
}

func TestFircLifecycle_StartRefusedWhileSingboxRuns(t *testing.T) {
	ctx := context.Background()
	h, _, _, _, sharedFirc := newLifecycle(t)

	if code, body := h.postFircControl("start"); code != http.StatusConflict || !strings.Contains(body, "SINGBOX_ACTIVE") {
		t.Fatalf("want 409 SINGBOX_ACTIVE, got %d %s", code, body)
	}
	if sharedFirc.Load() {
		t.Fatal("fircd запущен несмотря на отказ")
	}
	h.assertEngine("sing-box", false, false)
	st, err := h.app.routerSvc.GetStatus(ctx)
	if err != nil || !st.Active || st.ParkedByExternalEngine {
		t.Fatalf("маршрутизация sing-box задета отказом: %+v %v", st, err)
	}
}

// Упавший, но настроенный sing-box тоже занят: сторож поднял бы его рядом.
func TestFircLifecycle_StartRefusedWhileSingboxWouldAutostart(t *testing.T) {
	h, _, _, _, _ := newLifecycle(t)
	if err := h.app.singboxOp.Stop(); err != nil {
		t.Fatal(err)
	}
	if code, body := h.postFircControl("start"); code != http.StatusConflict || !strings.Contains(body, "SINGBOX_ACTIVE") {
		t.Fatalf("want 409 SINGBOX_ACTIVE, got %d %s", code, body)
	}
}

func TestFircLifecycle_StartHoldsSingboxAcrossRestart(t *testing.T) {
	ctx := context.Background()
	h, dataDir, singboxDir, clashPort, sharedFirc := newLifecycle(t)
	h.startFircAfterSingboxStop()
	if !sharedFirc.Load() {
		t.Fatal("fircd не запущен")
	}
	h.assertEngine("firc", true, true)
	h.assertSingboxStaysDown(ctx)

	h.Close(false)
	h2 := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)
	h2.app.completeFircStartup()
	h2.assertEngine("firc", true, true)
	h2.assertSingboxStaysDown(ctx)
}

func TestFircLifecycle_StopLeavesSingboxStoppedUntilUserStartsIt(t *testing.T) {
	ctx := context.Background()
	h, _, _, _, sharedFirc := newLifecycle(t)
	h.startFircAfterSingboxStop()

	if code, body := h.postFircControl("stop"); code != http.StatusOK {
		t.Fatalf("firc stop: HTTP %d: %s", code, body)
	}
	if sharedFirc.Load() || !h.app.fircOp.ManuallyDisabled() {
		t.Fatalf("fircd running=%v disabled=%v", sharedFirc.Load(), h.app.fircOp.ManuallyDisabled())
	}
	h.assertEngine("sing-box", false, true)
	h.assertSingboxStaysDown(ctx)

	if code, body := h.postSingboxControl("start"); code != http.StatusOK {
		t.Fatalf("sing-box start: HTTP %d: %s", code, body)
	}
	if err := h.app.routerSvc.Reconcile(ctx); err != nil {
		t.Fatal(err)
	}
	st, err := h.app.routerSvc.GetStatus(ctx)
	if err != nil || !st.Active || st.ParkedByExternalEngine {
		t.Fatalf("маршрутизация sing-box не вернулась: %+v %v", st, err)
	}
}

func TestFircLifecycle_FailedStartLeavesEverythingOff(t *testing.T) {
	ctx := context.Background()
	h, _, _, _, sharedFirc := newLifecycle(t)
	if code, body := h.postSingboxControl("stop"); code != http.StatusOK {
		t.Fatalf("sing-box stop: HTTP %d: %s", code, body)
	}
	h.failFircStart.Store(true)
	if code, _ := h.postFircControl("start"); code == http.StatusOK {
		t.Fatal("ожидался отказ запуска")
	}
	if sharedFirc.Load() || !h.app.fircOp.ManuallyDisabled() {
		t.Fatalf("fircd running=%v disabled=%v", sharedFirc.Load(), h.app.fircOp.ManuallyDisabled())
	}
	h.assertEngine("sing-box", false, true)
	h.assertSingboxStaysDown(ctx)
}

// Обновление с версии, где ядро выбиралось: выбран, но остановлен — выключен,
// и sing-box сам не стартует.
func TestFircStartup_SelectedButStoppedBecomesOff(t *testing.T) {
	ctx := context.Background()
	h, dataDir, singboxDir, clashPort, sharedFirc := newLifecycle(t)
	if err := h.app.singboxOp.Stop(); err != nil {
		t.Fatal(err)
	}
	if err := h.app.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		s.SingboxStoppedByEngine = true
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := h.app.fircOp.StopByUser(ctx); err != nil {
		t.Fatal(err)
	}
	h.Close(false)

	h2 := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)
	h2.app.completeFircStartup()
	h2.assertEngine("sing-box", false, true)
	h2.assertSingboxStaysDown(ctx)
}

func TestFircStartup_ReleasesStaleSingboxBlock(t *testing.T) {
	h, dataDir, singboxDir, clashPort, sharedFirc := newLifecycle(t)
	if err := h.app.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxStoppedByEngine = true
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	h.Close(false)
	h2 := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)
	h2.app.completeFircStartup()
	if h2.app.singboxOp.IsStoppedByEngine() {
		t.Fatal("блокировка sing-box осталась без включённого AWGM Route")
	}
}

// Обновление: у sing-box настроена только маршрутизация, а останавливал его
// флаг движка без ручной паузы. «Стоп» не должен вернуть её сам.
func TestFircLifecycle_StopHoldsRouterOnlySingbox(t *testing.T) {
	ctx := context.Background()
	clashPort := testutil.FreePort(t)
	dataDir, singboxDir := seedLifecycleDiskState(t, t.TempDir(), clashPort)
	if err := os.Remove(filepath.Join(singboxDir, "config.d", "10-tunnels.json")); err != nil {
		t.Fatal(err)
	}
	sharedFirc := &atomic.Bool{}
	h := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)
	if err := h.app.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		s.SingboxStoppedByEngine = true
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	h.Close(false)
	h2 := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)
	h2.app.completeFircStartup()

	if code, body := h2.postFircControl("stop"); code != http.StatusOK {
		t.Fatalf("firc stop: HTTP %d: %s", code, body)
	}
	h2.assertEngine("sing-box", false, true)
	h2.assertSingboxStaysDown(ctx)
}

// Прежний standby при остановленном AWGM Route: после обновления sing-box не
// должен остаться работающим под ручной паузой.
func TestFircStartup_SelectedButStoppedStopsStandbySingbox(t *testing.T) {
	ctx := context.Background()
	h, _, _, _, _ := newLifecycle(t)
	if err := h.app.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := h.app.fircOp.StopByUser(ctx); err != nil {
		t.Fatal(err)
	}
	h.app.completeFircStartup()
	if running, _ := h.app.singboxOp.IsRunning(); running {
		t.Fatal("sing-box остался работать под ручной паузой")
	}
	h.assertEngine("sing-box", false, true)
	h.assertSingboxStaysDown(ctx)
}

// Прежний standby: AWGM Route включён, а sing-box работал ради прокси. Теперь
// работает только одно из двух.
func TestFircStartup_SelectedAndEnabledStopsStandbySingbox(t *testing.T) {
	ctx := context.Background()
	h, _, _, _, sharedFirc := newLifecycle(t)
	if err := h.app.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	h.app.completeFircStartup()
	if !sharedFirc.Load() {
		t.Fatal("fircd не запущен на старте")
	}
	if running, _ := h.app.singboxOp.IsRunning(); running {
		t.Fatal("sing-box остался работать рядом с AWGM Route")
	}
	h.assertEngine("firc", true, false)
	h.assertSingboxStaysDown(ctx)
}

func TestFircEngineLifecycle_StopEngineSerializesWithInflightColdStart(t *testing.T) {
	runScenario := func(t *testing.T, triggerStop func(ctx context.Context, h *lifecycleHarness)) {
		t.Helper()
		ctx := context.Background()
		clashPort := testutil.FreePort(t)
		dataDir, singboxDir := seedLifecycleDiskState(t, t.TempDir(), clashPort)

		sharedFirc := &atomic.Bool{}
		h := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)
		h.bootstrapRunningSingboxWithActiveRouter(ctx)

		if err := h.app.singboxOp.Stop(); err != nil {
			t.Fatalf("initial Stop: %v", err)
		}

		checked := make(chan struct{})
		proceed := make(chan struct{})
		h.app.sbOrch.SetShouldRun(func() bool {
			allowed := !h.app.singboxOp.IsAutoStartSuppressed()
			close(checked)
			<-proceed
			return allowed
		})

		reloadDone := make(chan error, 1)
		go func() {
			reloadDone <- h.app.sbOrch.Reload()
		}()

		select {
		case <-checked:
		case <-time.After(10 * time.Second):
			t.Fatal("timed out waiting for in-flight sbOrch.Reload() shouldRun check")
		}

		triggerStop(ctx, h)
		close(proceed)

		select {
		case err := <-reloadDone:
			if err != nil {
				t.Fatalf("sbOrch.Reload() returned unexpected error: %v", err)
			}
		case <-time.After(10 * time.Second):
			t.Fatal("timed out waiting for sbOrch.Reload() completion")
		}

		if running, _ := h.app.singboxOp.IsRunning(); running {
			t.Fatalf("in-flight cold-start resurrected sing-box after engine stop (stoppedByEngine=%v)",
				h.app.singboxOp.IsStoppedByEngine())
		}
		if !h.app.singboxOp.IsStoppedByEngine() {
			t.Fatalf("expected SingboxStoppedByEngine=true")
		}
	}

	t.Run("paused_in_should_run", func(t *testing.T) {
		runScenario(t, func(ctx context.Context, h *lifecycleHarness) {
			hooks := h.app.buildProductionEngineSwitchHooks()
			if err := hooks.StopEngine(ctx, "sing-box"); err != nil {
				t.Fatalf("hooks.StopEngine(sing-box): %v", err)
			}
		})
	})
}

func TestFircEngineLifecycle_AwgOutboundsReloadDoesNotColdStartStoppedSingbox(t *testing.T) {
	ctx := context.Background()
	clashPort := testutil.FreePort(t)
	dataDir, singboxDir := seedLifecycleDiskState(t, t.TempDir(), clashPort)

	sharedFirc := &atomic.Bool{}
	h := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)
	h.bootstrapRunningSingboxWithActiveRouter(ctx)

	h.startFircAfterSingboxStop()
	if running, _ := h.app.singboxOp.IsRunning(); running {
		t.Fatalf("expected sing-box stopped after firc start")
	}

	// Check BOTH sbOrch-wired and fallback Operator.Reload paths, plus direct Operator.Start().
	h.Close(false)
	h2 := startLifecycleApp(t, dataDir, singboxDir, clashPort, sharedFirc)

	sbAdapterOrch := newAwgoutboundsSingboxAdapter(h2.app.singboxOp, h2.app.sbOrch)
	if err := sbAdapterOrch.Reload(); err != nil {
		t.Fatalf("post-restart awgoutboundsSingboxAdapter(orch).Reload() error: %v", err)
	}
	if running, pid := h2.app.singboxOp.IsRunning(); running {
		t.Fatalf("awgoutboundsSingboxAdapter(orch).Reload() cold-started stopped sing-box (pid=%d)", pid)
	}

	sbAdapterFallback := newAwgoutboundsSingboxAdapter(h2.app.singboxOp)
	if err := sbAdapterFallback.Reload(); err != nil {
		t.Fatalf("post-restart awgoutboundsSingboxAdapter(op).Reload() error: %v", err)
	}
	if running, pid := h2.app.singboxOp.IsRunning(); running {
		t.Fatalf("awgoutboundsSingboxAdapter(op).Reload() cold-started stopped sing-box (pid=%d)", pid)
	}

	if err := h2.app.singboxOp.Start(); err != nil {
		t.Fatalf("h2.app.singboxOp.Start() returned unexpected error: %v", err)
	}
	if running, pid := h2.app.singboxOp.IsRunning(); running {
		t.Fatalf("direct singboxOp.Start() bypassed StoppedByEngine and started sing-box (pid=%d)", pid)
	}
}

func TestFircEngineLifecycle_Proxy0AndConfigsPreservedAcrossFircStartAndRestart(t *testing.T) {
	ndmsinfo.Reset()
	t.Cleanup(ndmsinfo.Reset)
	infoStore := query.NewSystemInfoStore(nil, nil)
	infoStore.Adopt(ndms.Version{Components: []string{"proxy"}}, "test")
	if err := ndmsinfo.Init(context.Background(), infoStore, time.Second); err != nil {
		t.Fatalf("ndmsinfo.Init: %v", err)
	}

	ctx := context.Background()
	clashPort := testutil.FreePort(t)
	dataDir, singboxDir := seedLifecycleDiskState(t, t.TempDir(), clashPort)

	// Enable CreateNDMSProxyForSingbox and provide a tunnel referencing Proxy0 (`tun-a`).
	store := storage.NewSettingsStore(dataDir)
	_ = store.Update(func(s *storage.Settings) error {
		s.CreateNDMSProxyForSingbox = true
		return nil
	})
	tunnelsPath := filepath.Join(singboxDir, "config.d", "10-tunnels.json")
	sbCfg := singbox.NewConfig()
	if err := sbCfg.AddTunnelWithListenPort("tun-a", "vless", "198.51.100.10", 443, 0, json.RawMessage(`{"type":"vless","tag":"tun-a","server":"198.51.100.10","server_port":443}`)); err != nil {
		t.Fatalf("AddTunnelWithListenPort: %v", err)
	}
	if err := sbCfg.Save(tunnelsPath); err != nil {
		t.Fatalf("save 10-tunnels.json: %v", err)
	}

	fakeNDMS := query.NewFakeNDMS(
		ndms.Interface{ID: "Proxy0", Type: "Proxy", Description: "tun-a", State: "up"},
		ndms.Interface{ID: "Proxy5", Type: "Proxy", Description: "user-keenetic", State: "up"},
	)

	sharedFirc := &atomic.Bool{}
	h := startLifecycleAppWithNDMS(t, dataDir, singboxDir, clashPort, sharedFirc, fakeNDMS)
	h.bootstrapRunningSingboxWithActiveRouter(ctx)

	assertProxyState := func(q *query.Queries, id, wantState string) {
		t.Helper()
		if !fakeNDMS.Has(id) {
			t.Fatalf("%s was deleted instead of preserved!", id)
		}
		_, iface, ok, err := q.Interfaces.Confirm(ctx, id)
		if err != nil || !ok || iface == nil || iface.State != wantState {
			t.Fatalf("%s state = %+v (ok=%v err=%v), want %q", id, iface, ok, err, wantState)
		}
	}

	// Запуск AWGM Route: Proxy0 погашен (конфиг цел), чужой Proxy5 не тронут.
	h.startFircAfterSingboxStop()
	assertProxyState(h.app.ndmsQueries, "Proxy0", "down")
	assertProxyState(h.app.ndmsQueries, "Proxy5", "up")
	if _, err := os.Stat(tunnelsPath); err != nil {
		t.Fatalf("10-tunnels.json removed on firc start: %v", err)
	}
	h.runWatchdogTick(ctx)
	assertProxyState(h.app.ndmsQueries, "Proxy0", "down")

	// Перезапуск панели: sing-box не поднимается, Proxy0 остаётся погашен.
	h.Close(false)
	h2 := startLifecycleAppWithNDMS(t, dataDir, singboxDir, clashPort, sharedFirc, fakeNDMS)
	h2.app.completeFircStartup()
	h2.assertSingboxStaysDown(ctx)
	assertProxyState(h2.app.ndmsQueries, "Proxy0", "down")
	assertProxyState(h2.app.ndmsQueries, "Proxy5", "up")

	// Пока AWGM Route включён, запуск sing-box отклоняется.
	if code, body := h2.postSingboxControl("start"); code != http.StatusConflict || !strings.Contains(body, "FIRC_ACTIVE") {
		t.Fatalf("want 409 FIRC_ACTIVE, got %d %s", code, body)
	}
	// Туннель, добавленный при включённом AWGM Route, свой ProxyN ещё не получил.
	if err := sbCfg.AddTunnelWithListenPort("tun-b", "vless", "198.51.100.11", 443, 1081, json.RawMessage(`{"type":"vless","tag":"tun-b","server":"198.51.100.11","server_port":443}`)); err != nil {
		t.Fatalf("AddTunnelWithListenPort(tun-b): %v", err)
	}
	if err := sbCfg.Save(tunnelsPath); err != nil {
		t.Fatalf("save tun-b: %v", err)
	}

	// Стоп и явный запуск sing-box возвращают Proxy0.
	if code, body := h2.postFircControl("stop"); code != http.StatusOK {
		t.Fatalf("firc stop: HTTP %d: %s", code, body)
	}
	assertProxyState(h2.app.ndmsQueries, "Proxy0", "down")
	if code, body := h2.postSingboxControl("start"); code != http.StatusOK {
		t.Fatalf("sing-box start: HTTP %d: %s", code, body)
	}
	assertProxyState(h2.app.ndmsQueries, "Proxy0", "up")
	assertProxyState(h2.app.ndmsQueries, "Proxy5", "up")
	// ProxyN досоздаётся в фоне: ответ на запуск его не ждёт.
	testutil.WaitFor(t, func() bool { return fakeNDMS.Has("Proxy1") },
		"ProxyN туннеля, добавленного при AWGM Route, не создан после запуска sing-box")
}

func TestFircSnapshotRestore_KeepsEngineSelection(t *testing.T) {
	ctx := context.Background()
	clashPort := testutil.FreePort(t)
	dataDir, singboxDir := seedLifecycleDiskState(t, t.TempDir(), clashPort)

	sharedFirc := &atomic.Bool{}
	h := startLifecycleAppWithNDMS(t, dataDir, singboxDir, clashPort, sharedFirc, nil)
	h.app.fircOp.SetSingboxBinary(filepath.Join(singboxDir, "awgm-box"))
	if err := os.WriteFile(filepath.Join(singboxDir, "config.d", "10-tunnels.json"),
		[]byte(`{"outbounds":[{"type":"vless","tag":"tun-a","server":"198.51.100.10","server_port":443,"uuid":"11111111-1111-1111-1111-111111111111"}]}`+"\n"),
		0o600,
	); err != nil {
		t.Fatalf("write valid 10-tunnels.json: %v", err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, "firc", "tunnels.yaml"),
		[]byte("configVersion: 0.7.0\ntunnels:\n  - id: firc-tun\n    device: tunvless0\n    enable: true\n    sources:\n      - id: s1\n        kind: link\n        name: Node1\n        link: vless://11111111-2222-3333-4444-555555555555@198.51.100.20:443?security=tls&sni=example.com#Node1\n"),
		0o600,
	); err != nil {
		t.Fatalf("write valid firc tunnels.yaml: %v", err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, "firc", "groups.yaml"),
		[]byte("configVersion: 0.7.0\ngroups:\n  - id: 11223344\n    name: Grp1\n    interface:\n      - tunvless0\n    enable: true\n    rules:\n      - id: r1\n        type: domain\n        rule: example.com\n        enable: true\n"),
		0o644,
	); err != nil {
		t.Fatalf("write valid firc groups.yaml: %v", err)
	}
	h.bootstrapRunningSingboxWithActiveRouter(ctx)

	// Capture a snapshot while activeEngine is "sing-box".
	createReq := httptest.NewRequest(http.MethodPost, "/api/firc/snapshots", bytes.NewReader([]byte(`{"label":"pre-firc-snap"}`)))
	createReq.Header.Set("Content-Type", "application/json")
	createRec := httptest.NewRecorder()
	h.mux.ServeHTTP(createRec, createReq)
	if createRec.Code != http.StatusOK {
		t.Fatalf("create snapshot failed: HTTP %d: %s", createRec.Code, createRec.Body.String())
	}
	var createEnv struct {
		Success bool `json:"success"`
		Data    struct {
			ID string `json:"id"`
		} `json:"data"`
	}
	if err := json.Unmarshal(createRec.Body.Bytes(), &createEnv); err != nil || createEnv.Data.ID == "" {
		t.Fatalf("decode create snapshot response: err=%v body=%s", err, createRec.Body.String())
	}

	h.startFircAfterSingboxStop()

	restoreBody, _ := json.Marshal(map[string]any{"id": createEnv.Data.ID})
	req := httptest.NewRequest(http.MethodPost, "/api/firc/snapshots/restore", bytes.NewReader(restoreBody))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	h.mux.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK || strings.Contains(rec.Body.String(), "postActionError") {
		t.Fatalf("restore: HTTP %d: %s", rec.Code, rec.Body.String())
	}
	// Копия снята при sing-box, но восстановление движок не переключает.
	if !sharedFirc.Load() {
		t.Fatal("fircd остановлен восстановлением")
	}
	h.assertEngine("firc", true, true)
	h.assertSingboxStaysDown(ctx)
}
