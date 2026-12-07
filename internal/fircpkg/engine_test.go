package fircpkg

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircpkg/contract"
)

// engineHost — поддельные демон и хуки sing-box с общим журналом вызовов.
type engineHost struct {
	engine       string
	busy         bool
	running      bool
	autostart    bool
	startErr     error
	stopErr      error
	parks        int // StopEngine
	startupParks int // ParkForStartup
	releases     int
	calls        []string
}

func (h *engineHost) Start(context.Context) error {
	h.calls = append(h.calls, "start")
	if h.startErr != nil {
		return h.startErr
	}
	h.running, h.autostart = true, true
	return nil
}

func (h *engineHost) Stop(context.Context) error {
	h.calls = append(h.calls, "stop")
	if h.stopErr != nil {
		return h.stopErr
	}
	h.running = false
	return nil
}

func (h *engineHost) Running(context.Context) bool { return h.running }

func (h *engineHost) SetAutostart(on bool) error {
	if on {
		h.calls = append(h.calls, "autostart:on")
	} else {
		h.calls = append(h.calls, "autostart:off")
	}
	h.autostart = on
	return nil
}

func (h *engineHost) Autostart() bool { return h.autostart }

func (h *engineHost) hooks() Hooks {
	return Hooks{
		GetCurrentEngine: func(context.Context) (string, error) { return h.engine, nil },
		CommitSettings: func(_ context.Context, engine string) error {
			h.calls = append(h.calls, "commit:"+engine)
			h.engine = engine
			return nil
		},
		StopEngine: func(context.Context, string) error {
			h.calls = append(h.calls, "stop-engine")
			h.parks++
			return nil
		},
		SingboxBusy: func(context.Context) bool { return h.busy },
		ReleaseSingbox: func(context.Context) error {
			h.calls = append(h.calls, "release")
			h.releases++
			return nil
		},
		ParkForStartup: func(context.Context) error {
			h.calls = append(h.calls, "park-startup")
			h.startupParks++
			return nil
		},
	}
}

// stateRoot — корень установки в заданном состоянии пакета.
func stateRoot(t *testing.T, s State) string {
	t.Helper()
	root := t.TempDir()
	info := filepath.Join(root, opkgInfoDir)
	write := func(p, body string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	switch s {
	case StateAbsent:
	case StateReady:
		write(filepath.Join(info, "firc.control"), "Package: firc\nVersion: 1.0\n")
	case StateLegacy:
		write(filepath.Join(info, "awgm-route.list"), "/opt/sbin/fircd\n")
	case StateUnsupported:
		write(filepath.Join(root, sbinFircd), "elf")
	default:
		t.Fatalf("state %q", s)
	}
	return root
}

func newTestEngine(t *testing.T, s State, h *engineHost) *Engine {
	t.Helper()
	return NewEngine(NewDetector(stateRoot(t, s)), h, h.hooks())
}

func TestContract_NewEngine(t *testing.T) {
	contract.Run(t, func(t *testing.T) *contract.Harness {
		h := &engineHost{engine: "sing-box"}
		e := newTestEngine(t, StateReady, h)
		return &contract.Harness{
			Enable:               e.Enable,
			Disable:              e.Disable,
			Restart:              e.Restart,
			Startup:              e.Startup,
			Engine:               func() string { return h.engine },
			DaemonRunning:        func() bool { return h.running },
			Autostart:            func() bool { return h.autostart },
			SingboxParked:        func() int { return h.parks },
			SingboxStartupParked: func() int { return h.startupParks },
			SingboxReleased:      func() int { return h.releases },
			SetSingboxBusy:       func(busy bool) { h.busy = busy },
			FailStart:            func(err error) { h.startErr = err },
			KillDaemon:           func() { h.running = false },
			Preset: func(engine string, autostart bool) {
				h.engine, h.autostart = engine, autostart
			},
			IsSingboxActive: func(err error) bool { return errors.Is(err, ErrSingboxActive) },
			IsNotSelected:   func(err error) bool { return errors.Is(err, ErrNotSelected) },
		}
	})
}

// В legacy «Запустить» обратен «Стопу»: пока переезд ждёт, остановленный
// прежний демон поднимается тем же путём.
func TestEnable_AllowedInLegacy(t *testing.T) {
	h := &engineHost{engine: "sing-box"}
	e := newTestEngine(t, StateLegacy, h)
	if err := e.Enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	if want := []string{"stop-engine", "start", "commit:firc"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
}

func TestEnable_NotReadyRefused(t *testing.T) {
	for _, s := range []State{StateAbsent, StateUnsupported} {
		t.Run(string(s), func(t *testing.T) {
			h := &engineHost{engine: "sing-box"}
			e := newTestEngine(t, s, h)
			err := e.Enable(context.Background())
			var nr ErrNotReady
			if !errors.As(err, &nr) || nr.Info.State != s {
				t.Fatalf("err = %v, want ErrNotReady{%s}", err, s)
			}
			if len(h.calls) != 0 {
				t.Errorf("calls = %v, want none", h.calls)
			}
		})
	}
}

func TestDisable_AllowedInUnsupportedAndLegacy(t *testing.T) {
	for _, s := range []State{StateUnsupported, StateLegacy} {
		t.Run(string(s), func(t *testing.T) {
			h := &engineHost{engine: "firc", running: true, autostart: true}
			e := newTestEngine(t, s, h)
			if err := e.Disable(context.Background()); err != nil {
				t.Fatalf("Disable: %v", err)
			}
			want := []string{"stop", "autostart:off", "release", "commit:sing-box"}
			if !slices.Equal(h.calls, want) {
				t.Errorf("calls = %v, want %v", h.calls, want)
			}
		})
	}
}

func TestRestart_AllowedInLegacyWhenSelected(t *testing.T) {
	h := &engineHost{engine: "firc", autostart: true}
	e := newTestEngine(t, StateLegacy, h)
	if err := e.Restart(context.Background()); err != nil {
		t.Fatalf("Restart: %v", err)
	}
	if !h.running {
		t.Error("daemon not running after restart")
	}
	if want := []string{"stop-engine", "start"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
}

func TestStartup_LegacyTouchesNothingButParksSingboxWhenSelected(t *testing.T) {
	for _, engine := range []string{"firc", "sing-box"} {
		t.Run(engine, func(t *testing.T) {
			h := &engineHost{engine: engine, running: true, autostart: true}
			e := newTestEngine(t, StateLegacy, h)
			if err := e.Startup(context.Background()); err != nil {
				t.Fatalf("Startup: %v", err)
			}
			wantParks := 0
			if engine == "firc" {
				wantParks = 1
			}
			want := slices.Repeat([]string{"park-startup"}, wantParks)
			if !slices.Equal(h.calls, want) {
				t.Errorf("calls = %v, want %v", h.calls, want)
			}
			if h.engine != engine {
				t.Errorf("engine = %q, want %q", h.engine, engine)
			}
		})
	}
}

// legacyFilesRoot — пакета firc нет, файлы прежнего рантайма лежат, его самого нет.
func legacyFilesRoot(t *testing.T) string {
	t.Helper()
	root := stateRoot(t, StateAbsent)
	p := filepath.Join(root, fircConfDir, "awgm-ext.json")
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte("{}"), 0o644); err != nil {
		t.Fatal(err)
	}
	// groups.yaml прежнего рантайма — без configVersion.
	if err := os.WriteFile(filepath.Join(filepath.Dir(p), "groups.yaml"), []byte("groups: []\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	return root
}

// R3-1: legacy по файлам при выбранном AWGM Route — прежнего демона нет,
// маршрутизировать некому: sing-box возвращается, как в absent.
func TestStartup_LegacyWithoutRuntimeReturnsToSingbox(t *testing.T) {
	h := &engineHost{engine: "firc"}
	e := NewEngine(NewDetector(legacyFilesRoot(t)), h, h.hooks())
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	if want := []string{"release", "commit:sing-box"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
}

// R3-2: «Запустить» и «Перезапустить» без прежнего рантайма отказывают до
// того, как тронут sing-box.
func TestEnableRestart_RefusedWithoutLegacyRuntime(t *testing.T) {
	root := legacyFilesRoot(t)
	h := &engineHost{engine: "sing-box"}
	e := NewEngine(NewDetector(root), h, h.hooks())
	if err := e.Enable(context.Background()); !errors.Is(err, ErrNoLegacyRuntime) {
		t.Fatalf("Enable = %v, want ErrNoLegacyRuntime", err)
	}
	h.engine = "firc"
	if err := e.Restart(context.Background()); !errors.Is(err, ErrNoLegacyRuntime) {
		t.Fatalf("Restart = %v, want ErrNoLegacyRuntime", err)
	}
	if len(h.calls) != 0 {
		t.Errorf("calls = %v", h.calls)
	}
}

func TestStartup_RunningFircAndBusySingboxIsConflict(t *testing.T) {
	h := &engineHost{engine: "sing-box", running: true, autostart: true, busy: true}
	e := newTestEngine(t, StateReady, h)
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	if !e.Conflict() {
		t.Error("Conflict() = false, want true")
	}
	if len(h.calls) != 0 {
		t.Errorf("calls = %v, want none", h.calls)
	}
	if !h.running || h.engine != "sing-box" {
		t.Errorf("running=%v engine=%q, want running sing-box", h.running, h.engine)
	}
}

// П. 6.5, строка 2: демон не работает, метки нет — «выключен», метка ставится,
// даже если sing-box настроен (N-2: не ложный конфликт).
func TestStartup_StoppedWithoutFlagIsOffWhenSingboxBusy(t *testing.T) {
	h := &engineHost{engine: "sing-box", autostart: true, busy: true}
	e := newTestEngine(t, StateReady, h)
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	if e.Conflict() || !slices.Equal(h.calls, []string{"autostart:off"}) {
		t.Errorf("conflict=%v calls=%v, want no conflict, [autostart:off]", e.Conflict(), h.calls)
	}
}

// M-2: неснятый конфликт переживает перезагрузку при любом порядке S99:
// признак хранится на диске, и fircd, ещё не поднятый rc.unslung, — тот же
// конфликт. Снятый конфликт признак убирает.
func TestStartup_UnresolvedConflictSurvivesReboot(t *testing.T) {
	root := stateRoot(t, StateReady)
	h := &engineHost{engine: "sing-box", running: true, autostart: true, busy: true}
	if err := NewEngine(NewDetector(root), h, h.hooks()).Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	// Перезагрузка, S99awg-manager раньше S99firc.
	h.running, h.calls = false, nil
	e := NewEngine(NewDetector(root), h, h.hooks())
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup после перезагрузки: %v", err)
	}
	if !e.Conflict() || len(h.calls) != 0 || !h.autostart {
		t.Fatalf("conflict=%v autostart=%v calls=%v, want conflict, no calls", e.Conflict(), h.autostart, h.calls)
	}
	if err := e.Resolve(context.Background(), "sing-box"); err != nil {
		t.Fatalf("Resolve: %v", err)
	}
	h.autostart, h.calls = true, nil // fircd запустили руками и остановили
	e = NewEngine(NewDetector(root), h, h.hooks())
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup после снятия: %v", err)
	}
	if e.Conflict() || !slices.Equal(h.calls, []string{"autostart:off"}) {
		t.Errorf("после снятия: conflict=%v calls=%v", e.Conflict(), h.calls)
	}
}

// R2-3: признак уже стоит — на каждом старте при неснятом конфликте он не
// переписывается (флеш).
func TestStartup_ConflictMarkNotRewritten(t *testing.T) {
	root := stateRoot(t, StateReady)
	mark := filepath.Join(root, ConflictMarkPath)
	if err := os.MkdirAll(filepath.Dir(mark), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(mark, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	old := time.Now().Add(-time.Hour).Truncate(time.Second)
	if err := os.Chtimes(mark, old, old); err != nil {
		t.Fatal(err)
	}
	h := &engineHost{engine: "sing-box", running: true, autostart: true, busy: true}
	e := NewEngine(NewDetector(root), h, h.hooks())
	if err := e.Startup(context.Background()); err != nil || !e.Conflict() {
		t.Fatalf("Startup: %v, conflict=%v", err, e.Conflict())
	}
	if fi, err := os.Stat(mark); err != nil || !fi.ModTime().Equal(old) {
		t.Fatalf("признак переписан: %v %v", fi.ModTime(), err)
	}
}

func TestStartup_RunningFircFreeSingboxIsAdopted(t *testing.T) {
	h := &engineHost{engine: "sing-box", running: true}
	e := newTestEngine(t, StateReady, h)
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	if h.engine != "firc" {
		t.Errorf("engine = %q, want firc", h.engine)
	}
	if h.startupParks != 1 || !h.autostart || !h.running || e.Conflict() {
		t.Errorf("parks=%d autostart=%v running=%v conflict=%v", h.startupParks, h.autostart, h.running, e.Conflict())
	}
	// Выбор фиксируется первым; демон не перезапускается.
	if want := []string{"commit:firc", "park-startup", "autostart:on"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
}

func conflictEngine(t *testing.T) (*Engine, *engineHost) {
	t.Helper()
	h := &engineHost{engine: "sing-box", running: true, autostart: true, busy: true}
	e := newTestEngine(t, StateReady, h)
	if err := e.Startup(context.Background()); err != nil || !e.Conflict() {
		t.Fatalf("Startup: %v, conflict=%v", err, e.Conflict())
	}
	return e, h
}

func TestResolve_KeepFirc(t *testing.T) {
	e, h := conflictEngine(t)
	if err := e.Resolve(context.Background(), "firc"); err != nil {
		t.Fatalf("Resolve: %v", err)
	}
	if h.engine != "firc" || h.parks != 1 || !h.running || !h.autostart || e.Conflict() {
		t.Errorf("engine=%q parks=%d running=%v autostart=%v conflict=%v",
			h.engine, h.parks, h.running, h.autostart, e.Conflict())
	}
}

func TestResolve_KeepSingboxStopsAndSetsFlag(t *testing.T) {
	e, h := conflictEngine(t)
	if err := e.Resolve(context.Background(), "sing-box"); err != nil {
		t.Fatalf("Resolve: %v", err)
	}
	if want := []string{"stop", "autostart:off"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
	if h.engine != "sing-box" || h.releases != 0 || e.Conflict() {
		t.Errorf("engine=%q releases=%d conflict=%v", h.engine, h.releases, e.Conflict())
	}
}

func TestResolve_WithoutConflictRefused(t *testing.T) {
	h := &engineHost{engine: "sing-box", busy: true}
	e := newTestEngine(t, StateReady, h)
	if err := e.Resolve(context.Background(), "firc"); err == nil {
		t.Fatal("Resolve: want error")
	}
	if len(h.calls) != 0 {
		t.Errorf("calls = %v, want none", h.calls)
	}
}

func TestEnable_WhileLockedIsBusy(t *testing.T) {
	h := &engineHost{engine: "sing-box"}
	e := newTestEngine(t, StateReady, h)
	unlock, ok := e.TryLock()
	if !ok {
		t.Fatal("TryLock on idle engine failed")
	}
	if err := e.Enable(context.Background()); !errors.Is(err, ErrBusy) {
		t.Fatalf("Enable err = %v, want ErrBusy", err)
	}
	if len(h.calls) != 0 {
		t.Errorf("calls = %v, want none", h.calls)
	}
	unlock()
	if err := e.Enable(context.Background()); err != nil {
		t.Fatalf("Enable after unlock: %v", err)
	}
}

func TestDisableHeld_DoesNotTakeLock(t *testing.T) {
	h := &engineHost{engine: "firc", running: true, autostart: true}
	e := newTestEngine(t, StateReady, h)
	unlock, ok := e.TryLock()
	if !ok {
		t.Fatal("TryLock on idle engine failed")
	}
	defer unlock()
	if err := e.Disable(context.Background()); !errors.Is(err, ErrBusy) {
		t.Fatalf("Disable err = %v, want ErrBusy", err)
	}
	if err := e.DisableHeld(context.Background()); err != nil {
		t.Fatalf("DisableHeld: %v", err)
	}
	if h.engine != "sing-box" || h.running || h.autostart {
		t.Errorf("engine=%q running=%v autostart=%v", h.engine, h.running, h.autostart)
	}
}

// Переезд держит лок сам и включает AWGM Route после установки пакета.
func TestEnableHeld_DoesNotTakeLock(t *testing.T) {
	h := &engineHost{engine: "sing-box"}
	e := newTestEngine(t, StateReady, h)
	unlock, ok := e.TryLock()
	if !ok {
		t.Fatal("TryLock on idle engine failed")
	}
	defer unlock()
	if err := e.EnableHeld(context.Background()); err != nil {
		t.Fatalf("EnableHeld: %v", err)
	}
	if h.engine != "firc" || !h.running {
		t.Errorf("engine=%q running=%v", h.engine, h.running)
	}
	if _, ok := e.TryLock(); ok {
		t.Error("EnableHeld отпустил чужой лок")
	}
}

func TestStartup_OffSetsFlag(t *testing.T) {
	h := &engineHost{engine: "sing-box", autostart: true}
	e := newTestEngine(t, StateReady, h)
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	if want := []string{"autostart:off"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
}

// M-4: метка уже стоит — на каждом старте панели её не переписывать (флеш).
func TestStartup_OffKeepsExistingFlag(t *testing.T) {
	h := &engineHost{engine: "sing-box", autostart: false}
	e := newTestEngine(t, StateReady, h)
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	if len(h.calls) != 0 {
		t.Errorf("calls = %v, want none", h.calls)
	}
}

// Наследное "mihomo" в settings.json (снятый рантайм, #1356) не мешает запуску:
// миграции, которая бы его нормализовала, нет.
func TestEnable_LegacyMihomoEngineAccepted(t *testing.T) {
	h := &engineHost{engine: "mihomo"}
	e := newTestEngine(t, StateReady, h)
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	if err := e.Enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	if h.engine != "firc" || !h.running {
		t.Errorf("engine=%q running=%v, want firc running", h.engine, h.running)
	}
}

func TestEnable_RollbackFailureStaysEnabledAndReparks(t *testing.T) {
	boom, stuck := errors.New("boom"), errors.New("stuck")
	h := &engineHost{engine: "sing-box", startErr: boom, stopErr: stuck}
	e := newTestEngine(t, StateReady, h)
	err := e.Enable(context.Background())
	if !errors.Is(err, boom) || !errors.Is(err, stuck) {
		t.Fatalf("Enable err = %v, want boom and stuck", err)
	}
	want := []string{"stop-engine", "start", "stop", "commit:firc", "stop-engine"}
	if !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
	if h.engine != "firc" || h.releases != 0 {
		t.Errorf("engine=%q releases=%d, want firc and 0", h.engine, h.releases)
	}
}

func TestStartup_AbsentWhileSelectedFallsBackToSingbox(t *testing.T) {
	h := &engineHost{engine: "firc", autostart: true}
	e := newTestEngine(t, StateAbsent, h)
	if err := e.Startup(context.Background()); err != nil {
		t.Fatalf("Startup: %v", err)
	}
	if want := []string{"release", "commit:sing-box"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
}

func TestDisable_ForeignDaemonKeepsSingboxBlocked(t *testing.T) {
	h := &engineHost{engine: "firc", running: true, autostart: true, stopErr: ErrForeignDaemon}
	e := newTestEngine(t, StateUnsupported, h)
	if err := e.Disable(context.Background()); !errors.Is(err, ErrForeignDaemon) {
		t.Fatalf("Disable err = %v, want ErrForeignDaemon", err)
	}
	if h.releases != 0 || h.engine != "firc" {
		t.Errorf("releases=%d engine=%q, want 0 and firc", h.releases, h.engine)
	}
}

// M-3: «Стоп» во вкладке для fircd, поднятого мимо панели при выбранном
// sing-box, — только демон и метка; sing-box не отпускается.
func TestDisable_StrayDaemonWhileSingboxSelected(t *testing.T) {
	h := &engineHost{engine: "sing-box", running: true, autostart: true, busy: true}
	e := newTestEngine(t, StateReady, h)
	if err := e.Disable(context.Background()); err != nil {
		t.Fatalf("Disable: %v", err)
	}
	if want := []string{"stop", "autostart:off"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
}

func TestResolve_KeepFircStartsStoppedDaemon(t *testing.T) {
	e, h := conflictEngine(t)
	h.running = false
	if err := e.Resolve(context.Background(), "firc"); err != nil {
		t.Fatalf("Resolve: %v", err)
	}
	if want := []string{"stop-engine", "autostart:on", "commit:firc", "start"}; !slices.Equal(h.calls, want) {
		t.Errorf("calls = %v, want %v", h.calls, want)
	}
	if !h.running {
		t.Error("daemon not running")
	}
}
