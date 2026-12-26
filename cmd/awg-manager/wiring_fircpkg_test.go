package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/testutil"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
)

func writeFircState(t *testing.T, root string, state fircpkg.State) {
	t.Helper()
	var rel, body string
	switch state {
	case fircpkg.StateLegacy:
		rel, body = "opt/lib/opkg/info/awgm-route.list", "/opt/sbin/fircd\n"
	case fircpkg.StateReady:
		rel, body = "opt/lib/opkg/info/firc.control", "Package: firc\nVersion: 1.2.3\n"
	case fircpkg.StateUnsupported:
		rel, body = "opt/sbin/fircd", "" // fircd без пакета
	case fircpkg.StateAbsent:
		return
	default:
		t.Fatalf("state %s", state)
	}
	p := filepath.Join(root, rel)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func wiredFircApp(t *testing.T, state fircpkg.State) *app {
	t.Helper()
	return wiredFircAppWith(t, state, nil)
}

// wiredFircAppWith: d == nil — демон через S99firc под временным корнем.
func wiredFircAppWith(t *testing.T, state fircpkg.State, d fircpkg.Daemon) *app {
	t.Helper()
	root := t.TempDir()
	writeFircState(t, root, state)
	a := &app{settingsStore: storage.NewSettingsStore(t.TempDir()), eventBus: events.NewBus()}
	if d == nil {
		d = fircpkg.NewInitDaemon(root, nil, func() string { return fircpkg.FlagPath })
	}
	a.wireFircPkg(fircpkg.NewDetector(root), d, nil, filepath.Join(root, "firc.conf"), filepath.Join(root, "firc.sock"))
	return a
}

// blockingFircd — демон, чей запуск ждёт сокета, пока его не отменят.
type blockingFircd struct {
	started, returned chan struct{}
}

func (d *blockingFircd) Start(ctx context.Context) error {
	close(d.started)
	<-ctx.Done()
	close(d.returned)
	return ctx.Err()
}
func (d *blockingFircd) Stop(context.Context) error   { return nil }
func (d *blockingFircd) Running(context.Context) bool { return false }
func (d *blockingFircd) SetAutostart(bool) error      { return nil }
func (d *blockingFircd) Autostart() bool              { return true }

// Сверка на старте не держит HTTP-сервер: долгий запуск демона идёт в фоне и
// обрывается вместе с жизнью демона панели.
func TestStartFircInBackground_DoesNotBlockAndEndsWithShutdown(t *testing.T) {
	d := &blockingFircd{started: make(chan struct{}), returned: make(chan struct{})}
	a := wiredFircAppWith(t, fircpkg.StateReady, d)
	if err := a.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	returned := make(chan struct{})
	go func() {
		a.startFircInBackground(ctx)
		close(returned)
	}()
	select {
	case <-returned:
	case <-time.After(10 * time.Second):
		t.Fatal("startFircInBackground ждёт запуска демона")
	}
	select {
	case <-d.started:
	case <-time.After(10 * time.Second):
		t.Fatal("демон не запускался")
	}
	cancel()
	select {
	case <-d.returned:
	case <-time.After(10 * time.Second):
		t.Fatal("запуск не оборвался с контекстом жизни панели")
	}
}

// Гард уборки Multi-WAN заведён проводкой: в legacy держит лок ядра до unlock.
func TestWireFircPkg_LegacyFircHold(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateLegacy)
	if a.legacyFircHold == nil {
		t.Fatal("legacyFircHold не заведён проводкой")
	}
	unlock, legacy, err := a.legacyFircHold()
	if err != nil || !legacy || unlock == nil {
		t.Fatalf("hold = legacy %v, err %v", legacy, err)
	}
	if _, ok := a.fircEngine.TryLock(); ok {
		t.Fatal("лок ядра свободен, пока держится гард")
	}
	if _, _, err := a.legacyFircHold(); err == nil {
		t.Fatal("второй гард при занятом локе должен отказать")
	}
	unlock()
	u, ok := a.fircEngine.TryLock()
	if !ok {
		t.Fatal("лок не отпущен после unlock")
	}
	u()
}

func TestWireFircPkg_LegacyFircHoldOutsideLegacy(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateReady)
	unlock, legacy, err := a.legacyFircHold()
	if err != nil || legacy || unlock != nil {
		t.Fatalf("hold = legacy %v, err %v", legacy, err)
	}
	u, ok := a.fircEngine.TryLock()
	if !ok {
		t.Fatal("лок не отпущен вне legacy")
	}
	u()
}

func TestFircFlagPath_ByState(t *testing.T) {
	for _, tc := range []struct {
		state fircpkg.State
		want  string
	}{{fircpkg.StateLegacy, fircpkg.LegacyFlagPath}, {fircpkg.StateReady, fircpkg.FlagPath}} {
		root := t.TempDir()
		writeFircState(t, root, tc.state)
		if got := fircFlagPath(fircpkg.NewDetector(root))(); got != tc.want {
			t.Errorf("%s: flag %s, want %s", tc.state, got, tc.want)
		}
	}
}

// Состояние не прочитано — метка прежнего успешного чтения: в legacy она
// обязана остаться .awgm-disabled.
func TestFircFlagPath_DetectErrorKeepsLastState(t *testing.T) {
	root := t.TempDir()
	writeFircState(t, root, fircpkg.StateLegacy)
	flag := fircFlagPath(fircpkg.NewDetector(root))
	if got := flag(); got != fircpkg.LegacyFlagPath {
		t.Fatalf("legacy: %s", got)
	}
	info := filepath.Join(root, "opt/lib/opkg/info")
	if err := os.RemoveAll(info); err != nil {
		t.Fatal(err)
	}
	// Файл на месте каталога: ReadDir падает и под root.
	if err := os.WriteFile(info, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	if got := flag(); got != fircpkg.LegacyFlagPath {
		t.Fatalf("Detect error after legacy: %s, want %s", got, fircpkg.LegacyFlagPath)
	}
	if err := os.Remove(info); err != nil {
		t.Fatal(err)
	}
	writeFircState(t, root, fircpkg.StateReady)
	if got := flag(); got != fircpkg.FlagPath {
		t.Fatalf("ready after error: %s", got)
	}
}

func TestMarkFircWebUIOff_WritesSettings(t *testing.T) {
	a := &app{settingsStore: storage.NewSettingsStore(t.TempDir())}
	for _, want := range []bool{true, false} {
		if err := a.markFircWebUIOff(want); err != nil {
			t.Fatal(err)
		}
		s, err := a.settingsStore.Get()
		if err != nil || s.FircWebUIOffByPanel != want {
			t.Fatalf("FircWebUIOffByPanel = %v (%v), want %v", s.FircWebUIOffByPanel, err, want)
		}
	}
}

// Вне ready читатель не ходит в сокет: там может отвечать прежний рантайм.
func TestFircReadyReader_EmptyOutsideReady(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateLegacy)
	if _, err := a.fircReader.Groups(context.Background()); !errors.Is(err, errFircNotReady) {
		t.Fatalf("Groups err = %v, want errFircNotReady", err)
	}
	if _, err := a.fircReader.Tunnels(context.Background()); !errors.Is(err, errFircNotReady) {
		t.Fatalf("Tunnels err = %v, want errFircNotReady", err)
	}
}

// fakeMigrationSteps — шаги переезда для проводки: записывают вызовы.
type fakeMigrationSteps struct {
	mu       sync.Mutex
	calls    []string
	fetchErr error
}

func (s *fakeMigrationSteps) rec(name string) {
	s.mu.Lock()
	s.calls = append(s.calls, name)
	s.mu.Unlock()
}

func (s *fakeMigrationSteps) snapshot() []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return slices.Clone(s.calls)
}

func (s *fakeMigrationSteps) Fetch(context.Context) (string, string, error) {
	s.rec("Fetch")
	return "9.9.9", "/cache/firc.ipk", s.fetchErr
}
func (s *fakeMigrationSteps) Copy(context.Context, string, fircmigrate.Manifest) error {
	s.rec("Copy")
	return nil
}
func (s *fakeMigrationSteps) Cutover(context.Context, string, fircmigrate.Converted) error {
	s.rec("Cutover")
	return nil
}
func (s *fakeMigrationSteps) Install(context.Context, string) error { s.rec("Install"); return nil }
func (s *fakeMigrationSteps) Enable(context.Context) (bool, error) {
	s.rec("Enable")
	return true, nil
}
func (s *fakeMigrationSteps) Verify(context.Context, int, int) error { s.rec("Verify"); return nil }
func (s *fakeMigrationSteps) DisableAndRelease(context.Context) error {
	s.rec("DisableAndRelease")
	return nil
}
func (s *fakeMigrationSteps) DropCopy(string) error          { s.rec("DropCopy"); return nil }
func (s *fakeMigrationSteps) Copies() ([]string, error)      { return nil, nil }
func (s *fakeMigrationSteps) DropPackage(string)             {}
func (s *fakeMigrationSteps) EnsureIP(context.Context) error { return nil }

// gatedFircd — демон, чей запуск ждёт release; считает запуски.
type gatedFircd struct {
	release chan struct{}
	mu      sync.Mutex
	starts  int
}

func (d *gatedFircd) Start(ctx context.Context) error {
	d.mu.Lock()
	d.starts++
	d.mu.Unlock()
	select {
	case <-d.release:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}
func (d *gatedFircd) Stop(context.Context) error   { return nil }
func (d *gatedFircd) Running(context.Context) bool { return false }
func (d *gatedFircd) SetAutostart(bool) error      { return nil }
func (d *gatedFircd) Autostart() bool              { return true }
func (d *gatedFircd) startCount() int {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.starts
}

// wireTestMigration: seed не nil — журнал прерванного переезда до сборки.
func wireTestMigration(t *testing.T, a *app, steps fircmigrate.Steps, seed *fircmigrate.Journal) {
	t.Helper()
	dir := t.TempDir()
	journal := filepath.Join(dir, "firc-migration.json")
	if seed != nil {
		b, err := json.Marshal(seed)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(journal, b, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	a.wireFircMigration(journal, filepath.Join(dir, "live"), func(s string) string { return filepath.Join(dir, "copies", s) }, steps)
}

// migrationApp — ready, AWGM Route выбран, журнал прерван на install; сверка на
// старте ждёт d.release.
func migrationApp(t *testing.T) (*app, *gatedFircd, *fakeMigrationSteps) {
	t.Helper()
	d := &gatedFircd{release: make(chan struct{})}
	a := wiredFircAppWith(t, fircpkg.StateReady, d)
	if err := a.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	steps := &fakeMigrationSteps{}
	wireTestMigration(t, a, steps, &fircmigrate.Journal{Phase: fircmigrate.PhaseInstall, Stamp: "20261202T101500Z", PkgPath: "/cache/firc.ipk", Attempts: 1, Error: "прервано"})
	a.uplinkRetired = make(chan struct{})
	return a, d, steps
}

// untouched — журнал как засеян: переезд ещё не пробовал (и не упёрся в лок).
func untouched(t *testing.T, a *app, steps *fakeMigrationSteps, when string) {
	t.Helper()
	if c := steps.snapshot(); len(c) != 0 {
		t.Fatalf("переезд пошёл %s: %v", when, c)
	}
	if j := a.fircRunner.Journal(); j.Error != "прервано" || j.Attempts != 1 {
		t.Fatalf("переезд пробовал %s: %+v", when, j)
	}
}

// Переезд стартует после сверки на старте (она держит лок ядра) и после фоновой
// уборки Multi-WAN; доведённый переезд повторяет сверку уже на пакете firc.
func TestMigrationStart_AfterUplinkAndKeenDNSMigrations(t *testing.T) {
	t.Run("AfterStartup", func(t *testing.T) {
		a, d, steps := migrationApp(t)
		close(a.uplinkRetired)
		ctx, cancel := context.WithCancel(context.Background())
		done := a.startFircInBackground(ctx)
		defer func() { cancel(); <-done }() // пишет в TempDir: дождаться до его уборки
		testutil.WaitFor(t, func() bool { return d.startCount() == 1 }, "запуск демона сверки")
		time.Sleep(100 * time.Millisecond) // sleep-ok: окно отрицательной проверки «переезд не пошёл»
		untouched(t, a, steps, "во время сверки на старте")
		close(d.release)
		testutil.WaitFor(t, func() bool { return a.fircRunner.Journal().Phase == fircmigrate.PhaseDone }, "переезд доведён")
		if c := steps.snapshot(); !slices.Equal(c, []string{"Install"}) {
			t.Errorf("шаги %v, want [Install]", c)
		}
		testutil.WaitFor(t, func() bool { return d.startCount() == 2 }, "повторная сверка после переезда")
	})

	t.Run("AfterUplink", func(t *testing.T) {
		a, d, steps := migrationApp(t)
		close(d.release)
		ctx, cancel := context.WithCancel(context.Background())
		done := a.startFircInBackground(ctx)
		defer func() { cancel(); <-done }() // пишет в TempDir: дождаться до его уборки
		testutil.WaitFor(t, func() bool { return d.startCount() >= 1 }, "сверка на старте")
		time.Sleep(100 * time.Millisecond) // sleep-ok: окно отрицательной проверки «переезд не пошёл»
		untouched(t, a, steps, "до конца уборки Multi-WAN")
		close(a.uplinkRetired)
		testutil.WaitFor(t, func() bool { return a.fircRunner.Journal().Phase == fircmigrate.PhaseDone }, "переезд доведён")
	})

	// KeenDNS переносится синхронно в setupShutdown; Multi-WAN там же заводит канал.
	src, err := os.ReadFile("main.go")
	if err != nil {
		t.Fatal(err)
	}
	body := string(src)
	shut, bg := strings.Index(body, "a.setupShutdown()"), strings.Index(body, "a.startFircInBackground(a.shutdownCtx)")
	if shut < 0 || bg < 0 || shut > bg {
		t.Fatalf("setupShutdown (переезды KeenDNS и Multi-WAN) не раньше переезда firc: %d, %d", shut, bg)
	}
}

// N5-2: «Повторить» в окне старта (до стартового Loop) второй цикл не
// запускает — переезд не спорит со сверкой за лок; пинок не теряется и в
// ручном ожидании verify.
func TestMigrationStart_RetryInStartupWindow(t *testing.T) {
	t.Run("NoSecondLoop", func(t *testing.T) {
		a, d, steps := migrationApp(t)
		close(a.uplinkRetired)
		ctx, cancel := context.WithCancel(context.Background())
		done := a.startFircInBackground(ctx)
		defer func() { cancel(); <-done }() // пишет в TempDir: дождаться до его уборки
		testutil.WaitFor(t, func() bool { return d.startCount() == 1 }, "запуск демона сверки")
		a.kickFircMigration()
		time.Sleep(100 * time.Millisecond) // sleep-ok: окно отрицательной проверки «переезд не пошёл»
		untouched(t, a, steps, "после «Повторить» во время сверки")
		close(d.release)
		testutil.WaitFor(t, func() bool { return a.fircRunner.Journal().Phase == fircmigrate.PhaseDone }, "переезд доведён")
	})
	t.Run("ManualVerifyGetsKick", func(t *testing.T) {
		d := &gatedFircd{release: make(chan struct{})}
		a := wiredFircAppWith(t, fircpkg.StateReady, d)
		steps := &fakeMigrationSteps{}
		wireTestMigration(t, a, steps, &fircmigrate.Journal{Phase: fircmigrate.PhaseVerify, Stamp: "20261202T101500Z", Attempts: 1, Error: "verify: сбой"})
		a.uplinkRetired = make(chan struct{})
		close(a.uplinkRetired)
		close(d.release)
		a.kickFircMigration() // до стартового Loop
		ctx, cancel := context.WithCancel(context.Background())
		done := make(chan struct{})
		// Цикл пишет журнал в TempDir: дождаться его выхода до уборки каталога.
		defer func() { cancel(); <-done }()
		go func() {
			a.runFircMigration(ctx)
			close(done)
		}()
		testutil.WaitFor(t, func() bool { return a.fircRunner.Journal().Phase == fircmigrate.PhaseDone }, "повтор verify по пинку из окна старта")
	})
}

func TestMigrationStart_LoopStartedOnce(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateLegacy)
	steps := &fakeMigrationSteps{fetchErr: errors.New("нет сети")}
	wireTestMigration(t, a, steps, nil)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	done := make(chan struct{})
	go func() {
		a.runFircMigration(ctx)
		close(done)
	}()
	testutil.WaitFor(t, func() bool { return len(steps.snapshot()) == 1 }, "первая попытка")
	second := make(chan struct{})
	go func() {
		a.runFircMigration(ctx)
		close(second)
	}()
	select {
	case <-second:
	case <-time.After(10 * time.Second):
		t.Fatal("второй запуск не вернулся")
	}
	if c := steps.snapshot(); !slices.Equal(c, []string{"Fetch"}) {
		t.Errorf("шаги %v: второй запуск начал свою попытку", c)
	}
	cancel()
	<-done
}

// --cleanup (удаление панели) переезд не продолжает: main выходит раньше сборки
// ядра, а уборка переезд не запускает.
func TestMigrationStart_NotStartedInCleanupMode(t *testing.T) {
	src, err := os.ReadFile("main.go")
	if err != nil {
		t.Fatal(err)
	}
	body := string(src)
	cleanup, firc := strings.Index(body, "runCleanup(*dataDir)"), strings.Index(body, "a.setupFirc()")
	if cleanup < 0 || firc < 0 || cleanup > firc || !strings.Contains(body[cleanup:firc], "os.Exit(0)") {
		t.Fatal("ветка --cleanup не выходит до сборки ядра firc")
	}
	cl, err := os.ReadFile("cleanup.go")
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range []string{"fircMigration", "runFircMigration", "startFircInBackground"} {
		if strings.Contains(string(cl), s) {
			t.Errorf("cleanup.go зовёт %s", s)
		}
	}
}

// Переезд, собранный после ядра, виден в статусе API firc.
func TestWireFircMigration_StatusShowsJournal(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateReady)
	wireTestMigration(t, a, &fakeMigrationSteps{}, &fircmigrate.Journal{Phase: fircmigrate.PhaseInstall, Stamp: "s", Error: "opkg"})
	mux := http.NewServeMux()
	a.fircPkgHandler.RegisterRoutes(mux, func(h http.HandlerFunc) http.HandlerFunc { return h })
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/firc/status", nil))
	var env struct {
		Data api.FircStatus `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &env); err != nil {
		t.Fatal(err)
	}
	if m := env.Data.Migration; m == nil || m.Phase != "install" || m.Error != "opkg" {
		t.Fatalf("migration %+v: %s", m, rec.Body.String())
	}
}

// removeOpkg — opkg, который только снимает пакет firc.
type removeOpkg struct {
	fircpkg.Opkg
	root string
}

func (o removeOpkg) Remove(context.Context, string) error {
	return os.Remove(filepath.Join(o.root, "opt/lib/opkg/info/firc.control"))
}

// R3-4: снятие пакета панелью сбрасывает журнал переезда; после законченного
// переезда файлы прежнего рантайма без пакета — не legacy.
func TestWireFircMigration_UninstallResetsAndLeftoversIgnored(t *testing.T) {
	root := t.TempDir()
	writeFircState(t, root, fircpkg.StateReady)
	ext := filepath.Join(root, "opt/etc/firc/awgm-ext.json")
	if err := os.MkdirAll(filepath.Dir(ext), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(ext, []byte("{}"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(filepath.Dir(ext), "groups.yaml"), []byte("configVersion: 0.7.0\ngroups: []\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	a := &app{settingsStore: storage.NewSettingsStore(t.TempDir()), eventBus: events.NewBus()}
	d := fircpkg.NewInitDaemon(root, nil, func() string { return fircpkg.FlagPath })
	a.wireFircPkg(fircpkg.NewDetector(root), d, removeOpkg{root: root}, filepath.Join(root, "firc.conf"), filepath.Join(root, "firc.sock"))
	wireTestMigration(t, a, &fakeMigrationSteps{}, &fircmigrate.Journal{Phase: fircmigrate.PhaseDone, Stamp: "s", Report: &fircmigrate.Report{}})

	if err := a.fircManager.StartUninstall(); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(5 * time.Second)
	for a.fircManager.Status().Busy && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if st := a.fircManager.Status(); st.Busy || st.Error != "" {
		t.Fatalf("op %+v", st)
	}
	if j := a.fircRunner.Journal(); j.Phase != "" || j.Stamp != "" || !j.Migrated {
		t.Errorf("журнал после снятия: %+v", j)
	}
	if info, err := a.fircDetector.Detect(); err != nil || info.State != fircpkg.StateAbsent {
		t.Errorf("Detect = %+v, %v; want absent", info, err)
	}
}

// N4-2: снятие пакета через API при переезде за точкой невозврата — 409,
// opkg не зовётся, журнал цел.
func TestWireFircMigration_UninstallRefusedWhileUnfinished(t *testing.T) {
	root := t.TempDir()
	writeFircState(t, root, fircpkg.StateReady)
	a := &app{settingsStore: storage.NewSettingsStore(t.TempDir()), eventBus: events.NewBus()}
	d := fircpkg.NewInitDaemon(root, nil, func() string { return fircpkg.FlagPath })
	a.wireFircPkg(fircpkg.NewDetector(root), d, removeOpkg{root: root}, filepath.Join(root, "firc.conf"), filepath.Join(root, "firc.sock"))
	wireTestMigration(t, a, &fakeMigrationSteps{}, &fircmigrate.Journal{Phase: fircmigrate.PhaseVerify, Stamp: "s"})

	mux := http.NewServeMux()
	a.fircPkgHandler.RegisterRoutes(mux, func(h http.HandlerFunc) http.HandlerFunc { return h })
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/api/firc/uninstall", nil))
	if rec.Code != http.StatusConflict || !strings.Contains(rec.Body.String(), "FIRC_MIGRATION_UNFINISHED") {
		t.Fatalf("uninstall: %d %s", rec.Code, rec.Body.String())
	}
	if _, err := os.Stat(filepath.Join(root, "opt/lib/opkg/info/firc.control")); err != nil {
		t.Errorf("пакет снят: %v", err)
	}
	if j := a.fircRunner.Journal(); j.Phase != fircmigrate.PhaseVerify || j.Stamp != "s" {
		t.Errorf("журнал: %+v", j)
	}
}

// N4-5: цикл переезда уже вышел (пакет был в ready), потом снова legacy —
// «Повторить» запускает цикл заново, а не молчит до рестарта панели.
func TestWireFircMigration_RetryRestartsFinishedLoop(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateLegacy)
	steps := &fakeMigrationSteps{fetchErr: errors.New("нет сети")}
	wireTestMigration(t, a, steps, nil)
	ctx, cancel := context.WithCancel(context.Background())
	t.Cleanup(cancel)
	a.setFircMigrationContext(ctx)

	mux := http.NewServeMux()
	a.fircPkgHandler.RegisterRoutes(mux, func(h http.HandlerFunc) http.HandlerFunc { return h })
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/api/firc/migration", strings.NewReader(`{"action":"retry"}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("retry: %d %s", rec.Code, rec.Body.String())
	}
	testutil.WaitFor(t, func() bool { return len(steps.snapshot()) >= 1 }, "попытка после «Повторить»")
}

// N5-1, вариант A: legacy по одним файлам (в том числе устаревший
// awgm-ext.json рядом с файлами mt-c, R3-4) сам не переезжает — ни на старте,
// ни по «Повторить»; только по «Перенести настройки», и тогда доходит до done.
func TestMigrationStart_FilesOnlyLegacyWaitsForUser(t *testing.T) {
	root := t.TempDir()
	for name, body := range map[string]string{
		"awgm-ext.json": "{}",
		"tunnels.yaml":  "tunnels: []\n",
		"groups.yaml":   "configVersion: 0.7.0\ngroups: []\n",
	} {
		p := filepath.Join(root, "opt/etc/firc", name)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	a := &app{settingsStore: storage.NewSettingsStore(t.TempDir()), eventBus: events.NewBus()}
	d := fircpkg.NewInitDaemon(root, nil, func() string { return fircpkg.FlagPath })
	a.wireFircPkg(fircpkg.NewDetector(root), d, nil, filepath.Join(root, "firc.conf"), filepath.Join(root, "firc.sock"))
	steps := &fakeMigrationSteps{}
	wireTestMigration(t, a, steps, nil)
	if info, err := a.fircDetector.Detect(); err != nil || info.State != fircpkg.StateLegacy || !info.NoRuntime {
		t.Fatalf("Detect = %+v, %v; want legacy без рантайма", info, err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	a.runFircMigration(ctx) // стартовый цикл: ждёт кнопки — сразу выход
	if c := steps.snapshot(); len(c) != 0 {
		t.Fatalf("переезд пошёл сам: %v", c)
	}

	mux := http.NewServeMux()
	a.fircPkgHandler.RegisterRoutes(mux, func(h http.HandlerFunc) http.HandlerFunc { return h })
	post := func(action string) *httptest.ResponseRecorder {
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/api/firc/migration", strings.NewReader(`{"action":"`+action+`"}`)))
		return rec
	}
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/firc/status", nil))
	var env struct {
		Data api.FircStatus `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &env); err != nil {
		t.Fatal(err)
	}
	if m := env.Data.Migration; m == nil || !m.AwaitingStart {
		t.Fatalf("migration %+v: нет awaitingStart", m)
	}
	if rec := post("retry"); rec.Code != http.StatusConflict {
		t.Fatalf("retry до кнопки: %d %s", rec.Code, rec.Body.String())
	}
	if rec := post("start"); rec.Code != http.StatusOK {
		t.Fatalf("start: %d %s", rec.Code, rec.Body.String())
	}
	testutil.WaitFor(t, func() bool { return a.fircRunner.Journal().Phase == fircmigrate.PhaseDone }, "переезд по кнопке доведён")
}

func TestMigrationChange_PublishesFirc(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateLegacy)
	wireTestMigration(t, a, &fakeMigrationSteps{}, nil)
	_, ch, unsub := a.eventBus.Subscribe()
	defer unsub()
	a.onFircMigrationChange()
	select {
	case ev := <-ch:
		if !strings.Contains(fmt.Sprint(ev), "firc") || !strings.Contains(fmt.Sprint(ev), "migration") {
			t.Errorf("событие %v", ev)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("подсказки нет")
	}
}

// Без журнала (переезд ещё не начал шаг) строки «шаг » в журнале приложения нет.
func TestMigrationChange_NoLogWithoutPhase(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateLegacy)
	wireTestMigration(t, a, &fakeMigrationSteps{}, nil)
	logSvc := logging.NewService(logOn{})
	t.Cleanup(logSvc.Stop)
	a.bootLog = logging.NewScopedLogger(logSvc, "system", "boot")
	a.onFircMigrationChange()
	if got, n := logSvc.GetLogs(logging.BucketApp, "", "", "", time.Time{}, 10, 0); n != 0 {
		t.Fatalf("строки журнала: %+v", got)
	}
	// Контроль: журнал пишет, тишина выше — не от выключенного журнала.
	a.bootLog.Info("firc-migration", "x", "контроль")
	if _, n := logSvc.GetLogs(logging.BucketApp, "", "", "", time.Time{}, 10, 0); n != 1 {
		t.Fatalf("контрольная строка не записана: %d", n)
	}
}

type logOn struct{}

func (logOn) IsLoggingEnabled() bool    { return true }
func (logOn) GetLoggingMaxAge() int     { return 1 }
func (logOn) GetLogLevel() string       { return "info" }
func (logOn) GetAppMaxEntries() int     { return 100 }
func (logOn) GetSingboxMaxEntries() int { return 100 }

func TestFircServerSet_Iface(t *testing.T) {
	managed := []string{"Wireguard3", "Wireguard2"}
	s := fircServerSet{
		managed: managed,
		system: fircSystemServers([]ndms.WireguardServer{
			{ID: "Wireguard0", InterfaceName: "nwg0", Description: ndms.BuiltInVPNServerDescription},
			{ID: "Wireguard9", InterfaceName: "nwg9"}, // помечен сервером
			{ID: "Wireguard8", InterfaceName: "nwg8"}, // не помечен
			{ID: "Wireguard3", InterfaceName: "nwg3"}, // managed
			{ID: "Wireguard5", InterfaceName: "nwg5"}, // исходящий NativeWG панели
			{ID: "Wireguard6"}, // без kernel-имени в ответе
		}, []string{"Wireguard9", "Wireguard3", "Wireguard5", "Wireguard6"}, managed, []string{"Wireguard5"}),
	}
	for _, tc := range []struct {
		id   string
		want []string
		ok   bool
	}{
		{"managed:Wireguard3", []string{"nwg3"}, true},
		{"managed:Wireguard7", nil, false},
		{"wg:Wireguard9", []string{"nwg9"}, true},
		{"wg:Wireguard0", []string{"nwg0"}, true},
		{"wg:Wireguard6", []string{"nwg6"}, true},
		{"wg:Wireguard8", nil, false},
		{"wg:Wireguard3", nil, false},
		{"wg:Wireguard5", nil, false},
		{"wg:Wireguard4", nil, false},
		{"wg:Bogus", nil, false},
		{"awg_server", []string{"nwg2"}, true},
		{"keenetic_wg", []string{"nwg0"}, true},
		{"wdtt_server", nil, false},
		{"freeturn_server", nil, false},
		{"unknown", nil, false},
	} {
		got, ok := s.iface(tc.id)
		if ok != tc.ok || !slices.Equal(got, tc.want) {
			t.Errorf("%s = %v %v, want %v %v", tc.id, got, ok, tc.want, tc.ok)
		}
	}
	// Список NDMS недоступен: системные серверы не найдены.
	if _, ok := (fircServerSet{}).iface("wg:Wireguard9"); ok {
		t.Error("wg: найден без списка NDMS")
	}
	if got, ok := (fircServerSet{managed: []string{"Wireguard3", "Wireguard4"}}).iface("awg_server"); !ok || !slices.Equal(got, []string{"nwg3", "nwg4"}) {
		t.Errorf("awg_server без Wireguard2 = %v %v, want все managed", got, ok)
	}
	if _, ok := (fircServerSet{}).iface("awg_server"); ok {
		t.Error("awg_server без серверов найден")
	}
}

// Встроенный сервер виден и без настроек панели — как у прежнего кода.
func TestFircSystemFromList_BuiltInWithoutSettings(t *testing.T) {
	a := &app{}
	got := a.fircSystemFromList([]ndms.WireguardServer{
		{ID: "Wireguard0", InterfaceName: "nwg0", Description: ndms.BuiltInVPNServerDescription},
		{ID: "Wireguard9", InterfaceName: "nwg9"},
	}, nil)
	if want := []fircSystemServer{{id: "Wireguard0", kernel: "nwg0", builtIn: true}}; !slices.Equal(got, want) {
		t.Errorf("system = %+v, want %+v", got, want)
	}
}

// VLESS-сервер с сохранённым выходом router: переезд видит это (отчёт), cutover
// записывает direct на диск; сервер с другим выходом не трогается.
func TestVlessRouterToDirect(t *testing.T) {
	for _, tc := range []struct {
		mode       string
		wantReport bool
		wantFile   string
	}{{"router", true, "direct"}, {"socks", false, "socks"}} {
		t.Run(tc.mode, func(t *testing.T) {
			dataDir := t.TempDir()
			cfgFile := filepath.Join(dataDir, "xray", "xray-server-settings.json")
			if err := os.MkdirAll(filepath.Dir(cfgFile), 0o700); err != nil {
				t.Fatal(err)
			}
			raw := `{"listen_address":"127.0.0.1","listen_port":9008,"outbound_mode":"` + tc.mode + `","outbound_socks_port":1099,"clients":[]}`
			if err := os.WriteFile(cfgFile, []byte(raw), 0o600); err != nil {
				t.Fatal(err)
			}
			fileMode := func() string {
				t.Helper()
				b, err := os.ReadFile(cfgFile)
				if err != nil {
					t.Fatal(err)
				}
				var c vlessserver.Config
				if err := json.Unmarshal(b, &c); err != nil {
					t.Fatal(err)
				}
				return c.OutboundMode
			}
			a := &app{vlessServerService: vlessserver.New(dataDir, nil), eventBus: events.NewBus()}

			leg, err := a.readLegacyFirc(t.TempDir())
			if err != nil {
				t.Fatal(err)
			}
			_, rep, err := fircmigrate.Convert(leg)
			if err != nil {
				t.Fatal(err)
			}
			if rep.VlessServerToDirect != tc.wantReport {
				t.Errorf("Report.VlessServerToDirect = %v, want %v", rep.VlessServerToDirect, tc.wantReport)
			}
			if got := fileMode(); got != tc.mode {
				t.Fatalf("файл переписан до cutover: %q", got)
			}

			if err := a.vlessRouterToDirect(context.Background()); err != nil {
				t.Fatal(err)
			}
			if got := fileMode(); got != tc.wantFile {
				t.Errorf("после cutover outbound_mode в файле = %q, want %q", got, tc.wantFile)
			}
			if a.vlessServerService.LoadedRouterMode() {
				t.Error("признак router не сброшен после записи")
			}
		})
	}
}

// fakeStartupSweep — уборка на старте: считает вызовы, отдаёт err.
type fakeStartupSweep struct {
	mu    sync.Mutex
	calls int
	err   error
	probe func() // вызывается внутри уборки
}

func (s *fakeStartupSweep) sweep(context.Context) error {
	s.mu.Lock()
	s.calls++
	probe, err := s.probe, s.err
	s.mu.Unlock()
	if probe != nil {
		probe()
	}
	return err
}

func (s *fakeStartupSweep) count() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.calls
}

// sweepApp — ядро в state, переезд с журналом seed (nil — журнала нет), уборка-подделка.
func sweepApp(t *testing.T, state fircpkg.State, seed *fircmigrate.Journal) (*app, *fakeStartupSweep) {
	t.Helper()
	a := wiredFircApp(t, state)
	wireTestMigration(t, a, &fakeMigrationSteps{}, seed)
	sw := &fakeStartupSweep{}
	a.fircSweep = sw.sweep
	return a, sw
}

// Рантайма awgm-route нет — следы прежнего снимаются на старте (спека п. 8).
func TestStartupSweep_RunsWhenNoLegacyRuntime(t *testing.T) {
	for _, st := range []fircpkg.State{fircpkg.StateAbsent, fircpkg.StateReady, fircpkg.StateUnsupported} {
		t.Run(string(st), func(t *testing.T) {
			a, sw := sweepApp(t, st, nil)
			if info, err := a.fircDetector.Detect(); err != nil || info.State != st {
				t.Fatalf("состояние %+v (%v), want %s", info, err, st)
			}
			a.sweepLegacyOnStartup(context.Background())
			if sw.count() != 1 {
				t.Fatalf("уборка вызвана %d раз, want 1", sw.count())
			}
		})
	}
	// Доведённый переезд уборке не мешает.
	a, sw := sweepApp(t, fircpkg.StateReady, &fircmigrate.Journal{Phase: fircmigrate.PhaseDone})
	a.sweepLegacyOnStartup(context.Background())
	if sw.count() != 1 {
		t.Fatalf("после доведённого переезда уборка вызвана %d раз", sw.count())
	}
}

// Прежний рантайм работает — его правила ему нужны.
func TestStartupSweep_SkippedInLegacy(t *testing.T) {
	a, sw := sweepApp(t, fircpkg.StateLegacy, nil)
	a.sweepLegacyOnStartup(context.Background())
	if sw.count() != 0 {
		t.Fatal("уборка на старте при прежнем рантайме")
	}
}

// Незаконченный переезд (cutover…verify) доводит сам: уборка на старте не идёт.
func TestStartupSweep_SkippedWhileMigrationUnfinished(t *testing.T) {
	for _, ph := range []fircmigrate.Phase{fircmigrate.PhaseCutover, fircmigrate.PhaseInstall, fircmigrate.PhaseVerify} {
		t.Run(string(ph), func(t *testing.T) {
			a, sw := sweepApp(t, fircpkg.StateAbsent, &fircmigrate.Journal{Phase: ph, Stamp: "s"})
			a.sweepLegacyOnStartup(context.Background())
			if sw.count() != 0 {
				t.Fatalf("уборка на старте при журнале %s", ph)
			}
		})
	}
}

// Уборка идёт до сверки, в той же горутине и под локом ядра: ни сверка, ни
// переезд, ни операция пакета с ней одновременно не идут.
func TestStartupSweep_BeforeStartupUnderEngineLock(t *testing.T) {
	d := &gatedFircd{release: make(chan struct{})}
	close(d.release)
	a := wiredFircAppWith(t, fircpkg.StateReady, d)
	if err := a.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	wireTestMigration(t, a, &fakeMigrationSteps{}, nil)
	var locked, startsBefore = true, -1
	sw := &fakeStartupSweep{probe: func() {
		if u, ok := a.fircEngine.TryLock(); ok {
			locked = false
			u()
		}
		startsBefore = d.startCount()
	}}
	a.fircSweep = sw.sweep
	ctx, cancel := context.WithCancel(context.Background())
	done := a.startFircInBackground(ctx)
	defer func() { cancel(); <-done }() // пишет в TempDir: дождаться до его уборки
	testutil.WaitFor(t, func() bool { return d.startCount() == 1 }, "сверка на старте")
	if sw.count() != 1 {
		t.Fatalf("уборка вызвана %d раз", sw.count())
	}
	if !locked {
		t.Error("лок ядра свободен во время уборки")
	}
	if startsBefore != 0 {
		t.Errorf("сверка запускала демон до уборки: %d", startsBefore)
	}
}

// Сбой уборки — строка в журнал приложения; сверка на старте идёт дальше.
func TestStartupSweep_FailureLoggedNotFatal(t *testing.T) {
	d := &gatedFircd{release: make(chan struct{})}
	close(d.release)
	a := wiredFircAppWith(t, fircpkg.StateReady, d)
	if err := a.settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	wireTestMigration(t, a, &fakeMigrationSteps{}, nil)
	logSvc := logging.NewService(logOn{})
	t.Cleanup(logSvc.Stop)
	a.bootLog = logging.NewScopedLogger(logSvc, "system", "boot")
	sw := &fakeStartupSweep{err: errors.New("iptables: занято")}
	a.fircSweep = sw.sweep
	ctx, cancel := context.WithCancel(context.Background())
	done := a.startFircInBackground(ctx)
	defer func() { cancel(); <-done }() // пишет в TempDir: дождаться до его уборки
	testutil.WaitFor(t, func() bool { return d.startCount() == 1 }, "сверка после сбоя уборки")
	got, _ := logSvc.GetLogs(logging.BucketApp, "", "", "", time.Time{}, 10, 0)
	if !strings.Contains(fmt.Sprintf("%+v", got), "iptables: занято") {
		t.Fatalf("сбоя уборки нет в журнале: %+v", got)
	}
}
