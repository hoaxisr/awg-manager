package fircmigrate

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Контракт Runner/Auto (спека п. 7.1) на поддельном Steps. Реализация — Task 12:
// Task 12 снимает Skip и усиливает проверки, где отмечено.

const (
	testVersion    = "0.7.0"
	testMinVersion = "0.6.4"
	testPkgPath    = "/opt/var/cache/awg-manager/firc_0.7.0_mipsel-3.4.ipk"
	testStamp      = "20261202T101500Z"
	// waitLimit — предел ожидания события от горутины Loop; срабатывает только на зависании.
	waitLimit = 5 * time.Second
	// quietWindow — окно отрицательной проверки «за это время шагов не было». Это не время
	// переезда (оно идёт через after), а только запас на планировщик горутин.
	quietWindow = 200 * time.Millisecond
)

var errBoom = errors.New("boom")

// Конфигурация, которую отдаёт поддельный Read: после конвертации 2 группы и 1 туннель
// (Global c100d002 и туннель без поддерживаемых источников снимаются) — числа для Verify.
var (
	testGroups = []byte(`groups:
- id: "c100d002"
  name: "Global"
  interface: [nwg0]
- id: "a1b2c301"
  name: "g1"
  interface: [opkgtun0]
- id: "a1b2c302"
  name: "g2"
  interface: [nwg1]
`)
	testTunnels = []byte(`tunnels:
- id: "main"
  device: "opkgtun0"
  sources:
  - link: "vless://00000000-0000-4000-8000-000000000001@one.example.invalid:443#NL-1"
- id: "old"
  device: "opkgtun1"
  sources:
  - link: "ss://bad@two.example.invalid:8388#X"
`)
	wantVerify = [2]int{2, 1}
)

// fakeLock — неповторный лок, как у ядра: второй захват при взятом отказывает.
type fakeLock struct {
	mu    sync.Mutex
	held  bool
	busy  bool // занят кем-то снаружи («Запустить», операция пакета)
	tries int
}

func (l *fakeLock) TryLock() (func(), bool) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.tries++
	if l.busy || l.held {
		return nil, false
	}
	l.held = true
	return func() {
		l.mu.Lock()
		l.held = false
		l.mu.Unlock()
	}, true
}

func (l *fakeLock) isHeld() bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.held
}

// fakeSteps записывает вызовы, аргументы и состояние лока в момент вызова.
// Ошибки задаются очередью: n-й вызов метода возвращает errs[n], дальше — nil.
type fakeSteps struct {
	mu   sync.Mutex
	lock *fakeLock
	ev   chan string // имена вызовов для горутины Loop (и "Read")

	version, pkgPath string
	enableRefused    bool
	fetchErrs        []error
	copyErrs         []error
	cutoverErrs      []error
	installErrs      []error
	verifyErrs       []error
	enableErrs       []error
	ensureIPErr      error
	ensureIPCalls    int           // вне calls, как DropPackage
	installGate      chan struct{} // не nil — Install ждёт его закрытия (попытка «идёт»)

	calls       []string
	heldAt      map[string]bool
	copyStamp   string
	cutStamps   []string
	manifest    Manifest
	installArgs []string
	verifyArgs  [][2]int
	dropped     []string
	droppedPkgs []string        // DropPackage — вне calls: порядок шагов не меняет
	installCtx  context.Context // ctx последнего Install
}

func (s *fakeSteps) record(name string) int {
	n := 0
	for _, c := range s.calls {
		if c == name {
			n++
		}
	}
	s.calls = append(s.calls, name)
	s.heldAt[name] = s.lock.isHeld()
	select {
	case s.ev <- name:
	default:
	}
	return n
}

func nth(errs []error, n int) error {
	if n < len(errs) {
		return errs[n]
	}
	return nil
}

func (s *fakeSteps) Fetch(ctx context.Context) (string, string, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	n := s.record("Fetch")
	if err := nth(s.fetchErrs, n); err != nil {
		return "", "", err
	}
	return s.version, s.pkgPath, nil
}

func (s *fakeSteps) Copy(ctx context.Context, stamp string, m Manifest) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	n := s.record("Copy")
	s.copyStamp, s.manifest = stamp, m
	return nth(s.copyErrs, n)
}

func (s *fakeSteps) Cutover(ctx context.Context, stamp string, c Converted) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.cutStamps = append(s.cutStamps, stamp)
	return nth(s.cutoverErrs, s.record("Cutover"))
}

func (s *fakeSteps) Install(ctx context.Context, pkgPath string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	n := s.record("Install")
	s.installArgs = append(s.installArgs, pkgPath)
	s.installCtx = ctx
	gate, err := s.installGate, nth(s.installErrs, n)
	s.mu.Unlock()
	if gate != nil {
		<-gate
	}
	s.mu.Lock()
	return err
}

func (s *fakeSteps) Enable(ctx context.Context) (bool, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := nth(s.enableErrs, s.record("Enable")); err != nil {
		return false, err
	}
	return !s.enableRefused, nil
}

func (s *fakeSteps) Verify(ctx context.Context, groups, tunnels int) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	n := s.record("Verify")
	s.verifyArgs = append(s.verifyArgs, [2]int{groups, tunnels})
	return nth(s.verifyErrs, n)
}

func (s *fakeSteps) DisableAndRelease(ctx context.Context) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.record("DisableAndRelease")
	return nil
}

func (s *fakeSteps) DropCopy(stamp string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.record("DropCopy")
	s.dropped = append(s.dropped, stamp)
	return nil
}

func (s *fakeSteps) Copies() ([]string, error) { return nil, nil }

func (s *fakeSteps) EnsureIP(context.Context) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.ensureIPCalls++
	return s.ensureIPErr
}

func (s *fakeSteps) DropPackage(pkgPath string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.droppedPkgs = append(s.droppedPkgs, pkgPath)
}

func (s *fakeSteps) snapshot() []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return slices.Clone(s.calls)
}

func (s *fakeSteps) count(name string) int {
	n := 0
	for _, c := range s.snapshot() {
		if c == name {
			n++
		}
	}
	return n
}

// stepsOnly — вызовы без "Read": порядок шагов.
func (s *fakeSteps) stepsOnly() []string {
	return slices.DeleteFunc(s.snapshot(), func(c string) bool { return c == "Read" })
}

type harness struct {
	t     *testing.T
	dir   string
	lock  *fakeLock
	steps *fakeSteps

	mu              sync.Mutex
	wasEnabled      bool
	wasEnabledCalls int
	supported       bool
	readErr         error
	reads           []string
}

func newHarness(t *testing.T) *harness {
	t.Helper()
	lock := &fakeLock{}
	return &harness{
		t:    t,
		dir:  t.TempDir(),
		lock: lock,
		steps: &fakeSteps{
			lock:    lock,
			ev:      make(chan string, 256),
			heldAt:  map[string]bool{},
			version: testVersion,
			pkgPath: testPkgPath,
		},
		wasEnabled: true,
		supported:  true,
	}
}

func (h *harness) journalPath() string     { return filepath.Join(h.dir, "firc-migration.json") }
func (h *harness) liveDir() string         { return filepath.Join(h.dir, "live") }
func (h *harness) copyDir(s string) string { return filepath.Join(h.dir, "copies", s) }

func (h *harness) deps() Deps {
	return Deps{
		JournalPath: h.journalPath(),
		Read: func(dir string) (Legacy, error) {
			h.mu.Lock()
			h.reads = append(h.reads, dir)
			err := h.readErr
			h.mu.Unlock()
			h.steps.mu.Lock()
			h.steps.record("Read")
			h.steps.mu.Unlock()
			return Legacy{Groups: testGroups, Tunnels: testTunnels}, err
		},
		LiveDir: h.liveDir(),
		CopyDir: h.copyDir,
		Steps:   h.steps,
		WasEnabled: func() bool {
			h.mu.Lock()
			defer h.mu.Unlock()
			h.wasEnabledCalls++
			return h.wasEnabled
		},
		Supported: func(string) (string, bool) {
			h.mu.Lock()
			defer h.mu.Unlock()
			return testMinVersion, h.supported
		},
		TryLock: h.lock.TryLock,
	}
}

func (h *harness) runner() *Runner { return NewRunner(h.deps()) }

func (h *harness) set(f func(h *harness)) {
	h.mu.Lock()
	f(h)
	h.mu.Unlock()
}

func (h *harness) readDirs() []string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return slices.Clone(h.reads)
}

func (h *harness) wasEnabledCount() int {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.wasEnabledCalls
}

// seed пишет журнал так, как его оставил бы прерванный процесс.
func (h *harness) seed(j Journal) {
	h.t.Helper()
	b, err := json.Marshal(j)
	if err != nil {
		h.t.Fatal(err)
	}
	if err := os.WriteFile(h.journalPath(), b, 0o600); err != nil {
		h.t.Fatal(err)
	}
}

// seedAt — журнал прерванного переезда на фазе p (после copy всё уже известно).
func (h *harness) seedAt(p Phase) {
	h.seed(Journal{Phase: p, Stamp: testStamp, WasEnabled: true, Version: testVersion, PkgPath: testPkgPath, Attempts: 1, Error: "прервано"})
}

// fileJournal читает журнал с диска: то, что увидит панель после перезапуска.
func (h *harness) fileJournal() (Journal, bool) {
	h.t.Helper()
	b, err := os.ReadFile(h.journalPath())
	if errors.Is(err, os.ErrNotExist) {
		return Journal{}, false
	}
	if err != nil {
		h.t.Fatal(err)
	}
	var j Journal
	if err := json.Unmarshal(b, &j); err != nil {
		h.t.Fatalf("журнал не JSON: %v\n%s", err, b)
	}
	return j, true
}

func wantCalls(t *testing.T, got []string, want ...string) {
	t.Helper()
	if !slices.Equal(got, want) {
		t.Fatalf("вызовы = %v, want %v", got, want)
	}
}

func wantNotCalled(t *testing.T, s *fakeSteps, names ...string) {
	t.Helper()
	for _, n := range names {
		if c := s.count(n); c != 0 {
			t.Errorf("%s вызван %d раз, не должен; вызовы: %v", n, c, s.snapshot())
		}
	}
}

// --- Runner ---

func TestRun_FailureBeforeCutoverChangesNothing(t *testing.T) {
	t.Run("Fetch", func(t *testing.T) {
		h := newHarness(t)
		h.steps.fetchErrs = []error{errBoom}
		r := h.runner()
		if err := r.Attempt(context.Background()); err == nil {
			t.Fatal("Attempt: сбой Fetch без ошибки")
		}
		wantNotCalled(t, h.steps, "Copy", "Cutover", "Install", "DisableAndRelease", "DropCopy")
		if r.Unfinished() {
			t.Error("Unfinished()==true после сбоя до точки невозврата")
		}
	})

	t.Run("Copy", func(t *testing.T) {
		h := newHarness(t)
		h.steps.copyErrs = []error{errBoom}
		r := h.runner()
		if err := r.Attempt(context.Background()); err == nil {
			t.Fatal("Attempt: сбой Copy без ошибки")
		}
		wantNotCalled(t, h.steps, "Cutover", "Install", "DisableAndRelease")
		if h.steps.copyStamp == "" {
			t.Fatal("Copy получил пустой штамп")
		}
		if !slices.Equal(h.steps.dropped, []string{h.steps.copyStamp}) {
			t.Errorf("DropCopy = %v, want [%s] — недоделанная копия должна уйти", h.steps.dropped, h.steps.copyStamp)
		}
		if r.Unfinished() {
			t.Error("Unfinished()==true после сбоя Copy")
		}
		if h.lock.isHeld() {
			t.Error("лок не отпущен после сбоя Copy")
		}
	})
}

func TestRun_InterruptedCopyIsDroppedOnRetry(t *testing.T) {
	// Процесс оборвался посреди copy: журнал на copy со штампом, недописанная копия лежит.
	h := newHarness(t)
	h.seed(Journal{Phase: PhaseCopy, Stamp: testStamp, WasEnabled: true, Version: testVersion, PkgPath: testPkgPath})
	r := h.runner()
	if r.Unfinished() {
		t.Error("Unfinished()==true на журнале с фазой copy: точка невозврата не пройдена")
	}
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	calls := h.steps.stepsOnly()
	dropAt, copyAt := slices.Index(calls, "DropCopy"), slices.Index(calls, "Copy")
	if dropAt < 0 || copyAt < 0 || dropAt > copyAt {
		t.Fatalf("вызовы = %v, want DropCopy до Copy", calls)
	}
	if !slices.Equal(h.steps.dropped, []string{testStamp}) {
		t.Errorf("DropCopy = %v, want [%s] — старая копия", h.steps.dropped, testStamp)
	}
	if j := r.Journal(); j.Phase != PhaseDone || j.Stamp != h.steps.copyStamp {
		t.Errorf("журнал = {phase %q, stamp %q}, want {done, %q}", j.Phase, j.Stamp, h.steps.copyStamp)
	}
}

func TestRun_OldVersionInRepoStopsBeforeCopy(t *testing.T) {
	h := newHarness(t)
	h.steps.version = "0.6.0"
	h.supported = false
	r := h.runner()

	err := r.Attempt(context.Background())
	if err == nil {
		t.Fatal("Attempt: неподдерживаемая версия без ошибки")
	}
	// Спека п. 7.1: «в репозитории версия X, нужна Y».
	for _, v := range []string{"0.6.0", testMinVersion} {
		if !strings.Contains(err.Error(), v) {
			t.Errorf("ошибка %q не называет версию %s", err, v)
		}
		if j := r.Journal(); !strings.Contains(j.Error, v) {
			t.Errorf("journal.Error = %q, не называет версию %s", j.Error, v)
		}
	}
	wantNotCalled(t, h.steps, "Copy", "Cutover", "DisableAndRelease")
	if h.lock.tries != 0 {
		t.Errorf("TryLock вызван %d раз до copy", h.lock.tries)
	}
	if n := h.wasEnabledCount(); n != 0 {
		t.Errorf("WasEnabled прочитан %d раз до copy", n)
	}
}

// Битый /opt/sbin/ip (ссылка на busybox) — переезд не доходит до копии:
// cutover без рабочего ip оставил бы роутер без маршрутов firc.
func TestRun_BrokenIPStopsBeforeCopy(t *testing.T) {
	h := newHarness(t)
	h.steps.ensureIPErr = errors.New("/opt/sbin/ip — ссылка на busybox")
	r := h.runner()

	if err := r.Attempt(context.Background()); err == nil || !strings.Contains(err.Error(), "busybox") {
		t.Fatalf("Attempt = %v, want ошибку про ip", err)
	}
	if h.steps.ensureIPCalls != 1 {
		t.Errorf("EnsureIP вызван %d раз, want 1", h.steps.ensureIPCalls)
	}
	wantNotCalled(t, h.steps, "Copy", "Cutover", "DisableAndRelease")
	if j := r.Journal(); !strings.Contains(j.Error, "busybox") || j.NextAttempt.IsZero() {
		t.Errorf("journal = %+v, want ошибку и следующую попытку по лестнице", j)
	}
}

func TestRun_FailureAfterCutoverKeepsJournal(t *testing.T) {
	for _, tc := range []struct {
		phase Phase
		arm   func(s *fakeSteps)
	}{
		{PhaseCutover, func(s *fakeSteps) { s.cutoverErrs = []error{errBoom} }},
		{PhaseInstall, func(s *fakeSteps) { s.installErrs = []error{errBoom} }},
	} {
		t.Run(string(tc.phase), func(t *testing.T) {
			h := newHarness(t)
			tc.arm(h.steps)
			r := h.runner()
			if err := r.Attempt(context.Background()); err == nil {
				t.Fatal("Attempt: сбой без ошибки")
			}
			if c := h.steps.count("DisableAndRelease"); c != 1 {
				t.Errorf("DisableAndRelease вызван %d раз, want 1", c)
			}
			wantNotCalled(t, h.steps, "DropCopy")
			if !r.Unfinished() {
				t.Error("Unfinished()==false после сбоя за точкой невозврата")
			}
			j, ok := h.fileJournal()
			if !ok {
				t.Fatal("журнала на диске нет")
			}
			if j.Phase != tc.phase || !strings.Contains(j.Error, "boom") {
				t.Errorf("журнал = {phase %q, error %q}, want {%q, …boom…}", j.Phase, j.Error, tc.phase)
			}
			if j.Stamp != h.steps.copyStamp {
				t.Errorf("journal.Stamp = %q, Copy получил %q", j.Stamp, h.steps.copyStamp)
			}
			if again := h.runner(); !again.Unfinished() || again.Journal().Phase != tc.phase {
				t.Errorf("после перезапуска: Unfinished=%v phase=%q", again.Unfinished(), again.Journal().Phase)
			}
		})
	}
}

func TestRun_ResumesAfterRestartAtEveryPhase(t *testing.T) {
	// Возобновление с verify снова включает движок: после сбоя verify его выключил DisableAndRelease.
	for _, tc := range []struct {
		phase Phase
		want  []string
	}{
		{PhaseCutover, []string{"Cutover", "Install", "Enable", "Verify"}},
		{PhaseInstall, []string{"Install", "Enable", "Verify"}},
		{PhaseVerify, []string{"Enable", "Verify"}},
	} {
		t.Run(string(tc.phase), func(t *testing.T) {
			h := newHarness(t)
			h.seedAt(tc.phase)
			r := h.runner()
			if !r.Unfinished() {
				t.Fatalf("Unfinished()==false на журнале с фазой %q", tc.phase)
			}
			if err := r.Attempt(context.Background()); err != nil {
				t.Fatalf("Attempt: %v", err)
			}
			wantCalls(t, h.steps.stepsOnly(), tc.want...)
			if !slices.Equal(h.steps.verifyArgs, [][2]int{wantVerify}) {
				t.Errorf("Verify(groups, tunnels) = %v, want [%v] — числа из копии", h.steps.verifyArgs, wantVerify)
			}
			for _, s := range h.steps.cutStamps {
				if s != testStamp {
					t.Errorf("Cutover(stamp %q), want %q — hwid берётся из копии журнала", s, testStamp)
				}
			}
			j := r.Journal()
			if j.Phase != PhaseDone || j.Stamp != testStamp {
				t.Errorf("журнал = {phase %q, stamp %q}, want {done, %s}", j.Phase, j.Stamp, testStamp)
			}
			if j.Error != "" {
				t.Errorf("journal.Error = %q на done, want стёрт (засеян «прервано»)", j.Error)
			}
		})
	}
}

func TestRun_VerifyFailureLeavesEngineOff(t *testing.T) {
	h := newHarness(t)
	h.steps.verifyErrs = []error{errBoom}
	r := h.runner()
	if err := r.Attempt(context.Background()); err == nil {
		t.Fatal("Attempt: сбой Verify без ошибки")
	}
	calls := h.steps.stepsOnly()
	if len(calls) == 0 || calls[len(calls)-1] != "DisableAndRelease" || !slices.Contains(calls, "Verify") {
		t.Fatalf("вызовы = %v, want … Verify, DisableAndRelease", calls)
	}
	j, _ := h.fileJournal()
	if j.Phase != PhaseVerify || !strings.Contains(j.Error, "boom") {
		t.Errorf("журнал = {phase %q, error %q}, want {verify, …boom…}", j.Phase, j.Error)
	}
	if !r.Unfinished() {
		t.Error("Unfinished()==false после сбоя Verify")
	}
}

func TestRun_EnableFailureLeavesEngineOff(t *testing.T) {
	// Сбой Enable — как сбой verify: демон установлен и не поднялся, нужен человек.
	h := newHarness(t)
	h.steps.enableErrs = []error{errBoom}
	r := h.runner()
	if err := r.Attempt(context.Background()); err == nil {
		t.Fatal("Attempt: сбой Enable без ошибки")
	}
	calls := h.steps.stepsOnly()
	if len(calls) < 2 || calls[len(calls)-2] != "Enable" || calls[len(calls)-1] != "DisableAndRelease" {
		t.Fatalf("вызовы = %v, want … Enable, DisableAndRelease", calls)
	}
	wantNotCalled(t, h.steps, "Verify", "DropCopy")
	j, _ := h.fileJournal()
	if j.Phase != PhaseVerify || !strings.Contains(j.Error, "boom") {
		t.Errorf("журнал = {phase %q, error %q}, want {verify, …boom…}", j.Phase, j.Error)
	}
	if !r.Unfinished() {
		t.Error("Unfinished()==false после сбоя Enable")
	}
}

func TestRun_WasEnabledFixedAtCopy(t *testing.T) {
	t.Run("CopyRetryReadsAgain", func(t *testing.T) {
		h := newHarness(t)
		h.steps.fetchErrs = []error{errBoom}
		h.steps.copyErrs = []error{errBoom}
		r := h.runner()
		_ = r.Attempt(context.Background()) // сбой Fetch
		if n := h.wasEnabledCount(); n != 0 {
			t.Fatalf("WasEnabled прочитан %d раз до copy: «Стоп» во время ожидания не учтётся", n)
		}
		_ = r.Attempt(context.Background()) // сбой Copy, прочитано true
		h.set(func(h *harness) { h.wasEnabled = false })
		if err := r.Attempt(context.Background()); err != nil {
			t.Fatalf("третья попытка: %v", err)
		}
		if n := h.wasEnabledCount(); n != 2 {
			t.Errorf("WasEnabled прочитан %d раз, want 2 (при каждом входе в copy)", n)
		}
		if h.steps.manifest.WasEnabled {
			t.Error("manifest.WasEnabled = true, want false — повтор copy читает заново")
		}
		wantNotCalled(t, h.steps, "Enable", "Verify")
	})

	t.Run("InstallRetryUsesJournal", func(t *testing.T) {
		h := newHarness(t)
		h.steps.installErrs = []error{errBoom}
		r := h.runner()
		_ = r.Attempt(context.Background()) // сбой Install, прочитано true
		h.set(func(h *harness) { h.wasEnabled = false })
		if err := r.Attempt(context.Background()); err != nil {
			t.Fatalf("повтор: %v", err)
		}
		if n := h.wasEnabledCount(); n != 1 {
			t.Errorf("WasEnabled прочитан %d раз, want 1 — после copy значение из журнала", n)
		}
		if h.steps.count("Enable") != 1 {
			t.Errorf("Enable не вызван: wasEnabled из журнала (true) потерян; вызовы %v", h.steps.snapshot())
		}
	})
}

func TestRun_NotEnabledCutsOverDisabled(t *testing.T) {
	h := newHarness(t)
	h.wasEnabled = false
	r := h.runner()
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	wantCalls(t, h.steps.stepsOnly(), "Fetch", "Copy", "Cutover", "Install")
	if j := r.Journal(); j.Phase != PhaseDone || j.Report == nil {
		t.Errorf("журнал = {phase %q, report %v}, want done с отчётом", j.Phase, j.Report)
	}
}

func TestRun_EnabledAfterInstallGoesThroughEnable(t *testing.T) {
	h := newHarness(t)
	r := h.runner()
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	wantCalls(t, h.steps.stepsOnly(), "Fetch", "Copy", "Cutover", "Install", "Enable", "Verify")
	// Числа — из конвертации копии, а не константы.
	if !slices.Equal(h.steps.verifyArgs, [][2]int{wantVerify}) {
		t.Errorf("Verify(groups, tunnels) = %v, want [%v]", h.steps.verifyArgs, wantVerify)
	}
	if j := r.Journal(); j.Phase != PhaseDone || j.Error != "" {
		t.Errorf("журнал = {phase %q, error %q}, want {done, \"\"}", j.Phase, j.Error)
	}
}

func TestRun_EnableRefusedBySingboxStaysOff(t *testing.T) {
	h := newHarness(t)
	h.steps.enableRefused = true
	r := h.runner()
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v — занятый sing-box не ошибка переезда", err)
	}
	wantNotCalled(t, h.steps, "Verify")
	if j := r.Journal(); j.Phase != PhaseDone || j.Error != "" {
		t.Errorf("журнал = {phase %q, error %q}, want {done, \"\"}", j.Phase, j.Error)
	}
	if r.Unfinished() {
		t.Error("Unfinished()==true")
	}
}

func TestRun_ResumeReadsFromCopy(t *testing.T) {
	for _, p := range []Phase{PhaseCutover, PhaseInstall, PhaseVerify} {
		t.Run(string(p), func(t *testing.T) {
			h := newHarness(t)
			h.seedAt(p)
			if err := h.runner().Attempt(context.Background()); err != nil {
				t.Fatalf("Attempt: %v", err)
			}
			dirs := h.readDirs()
			if len(dirs) == 0 {
				t.Fatal("Read не вызван: конвертация и числа для Verify взяты ниоткуда")
			}
			for _, d := range dirs {
				if d != h.copyDir(testStamp) {
					t.Errorf("Read(%q), want только %q — живой каталог после cutover уже переписан", d, h.copyDir(testStamp))
				}
			}
		})
	}

	t.Run("FreshRunAfterCopy", func(t *testing.T) {
		h := newHarness(t)
		if err := h.runner().Attempt(context.Background()); err != nil {
			t.Fatalf("Attempt: %v", err)
		}
		calls := h.steps.snapshot()
		copyAt, cutAt := slices.Index(calls, "Copy"), slices.Index(calls, "Cutover")
		dirs := h.readDirs()
		if len(dirs) == 0 || dirs[0] != h.liveDir() {
			t.Fatalf("Read = %v, want первым %q (plan)", dirs, h.liveDir())
		}
		// i-й "Read" в calls соответствует dirs[i]. Converted для cutover считается из копии:
		// между Copy и Cutover обязателен Read(CopyDir(stamp)).
		ri, copyRead := 0, false
		for i, c := range calls {
			if c != "Read" {
				continue
			}
			if i > copyAt && dirs[ri] == h.liveDir() {
				t.Errorf("Read(LiveDir) после Copy: %v", calls)
			}
			if i > copyAt && i < cutAt && dirs[ri] == h.copyDir(h.steps.copyStamp) {
				copyRead = true
			}
			ri++
		}
		if !copyRead {
			t.Errorf("между Copy и Cutover нет Read(%q): вызовы %v, каталоги %v", h.copyDir(h.steps.copyStamp), calls, dirs)
		}
	})
}

func TestRun_InstallUsesJournalPkgPath(t *testing.T) {
	h := newHarness(t)
	const cached = "/opt/var/cache/awg-manager/firc_0.7.0_aarch64-3.10.ipk"
	h.seed(Journal{Phase: PhaseInstall, Stamp: testStamp, WasEnabled: true, Version: testVersion, PkgPath: cached})
	h.steps.pkgPath = "/elsewhere/should-not-be-used.ipk"
	if err := h.runner().Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	wantNotCalled(t, h.steps, "Fetch")
	if !slices.Equal(h.steps.installArgs, []string{cached}) {
		t.Errorf("Install(%v), want [%s]", h.steps.installArgs, cached)
	}

	t.Run("FreshRunUsesFetchedPath", func(t *testing.T) {
		h := newHarness(t)
		if err := h.runner().Attempt(context.Background()); err != nil {
			t.Fatalf("Attempt: %v", err)
		}
		if !slices.Equal(h.steps.installArgs, []string{testPkgPath}) {
			t.Errorf("Install(%v), want [%s]", h.steps.installArgs, testPkgPath)
		}
	})
}

// I-6: на install скачанный файл пропал или битый — пакет качается заново,
// новый путь пишется в журнал и ставится он же.
func TestRun_InstallRefetchesUnreadablePackage(t *testing.T) {
	h := newHarness(t)
	h.seedAt(PhaseInstall)
	const fresh = "/opt/var/cache/awg-manager/firc-pkg/firc_0.7.1_mipsel-3.4.ipk"
	h.steps.pkgPath, h.steps.version = fresh, "0.7.1"
	h.steps.installErrs = []error{fmt.Errorf("x: %w", errPackageUnreadable)}
	if err := h.runner().Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	wantCalls(t, h.steps.stepsOnly(), "Install", "Fetch", "Install", "Enable", "Verify")
	if !slices.Equal(h.steps.installArgs, []string{testPkgPath, fresh}) {
		t.Errorf("Install(%v)", h.steps.installArgs)
	}
	if j, _ := h.fileJournal(); j.Phase != PhaseDone || j.PkgPath != fresh || j.Version != "0.7.1" {
		t.Errorf("журнал %+v", j)
	}
	if !slices.Equal(h.steps.droppedPkgs, []string{fresh}) {
		t.Errorf("DropPackage(%v), want [%s]", h.steps.droppedPkgs, fresh)
	}

	t.Run("OldVersionInRepo", func(t *testing.T) {
		h := newHarness(t)
		h.seedAt(PhaseInstall)
		h.steps.installErrs = []error{errPackageUnreadable}
		h.supported = false
		if err := h.runner().Attempt(context.Background()); err == nil {
			t.Fatal("старая версия в репозитории поставлена")
		}
		wantCalls(t, h.steps.stepsOnly(), "Install", "Fetch", "DisableAndRelease")
		if j, _ := h.fileJournal(); j.Phase != PhaseInstall || j.Error == "" {
			t.Errorf("журнал %+v", j)
		}
	})
}

func TestRun_CopyGetsManifest(t *testing.T) {
	h := newHarness(t)
	h.steps.version, h.steps.pkgPath = "0.7.1", "/opt/var/cache/awg-manager/firc_0.7.1.ipk"
	r := h.runner()
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	if m := h.steps.manifest; m.Version != "0.7.1" || !m.WasEnabled {
		t.Errorf("manifest = {version %q, wasEnabled %v}, want {0.7.1, true}", m.Version, m.WasEnabled)
	}
	j := r.Journal()
	if j.Stamp == "" || j.Stamp != h.steps.copyStamp {
		t.Errorf("journal.Stamp = %q, Copy получил %q", j.Stamp, h.steps.copyStamp)
	}
	if j.Version != "0.7.1" || j.PkgPath != "/opt/var/cache/awg-manager/firc_0.7.1.ipk" {
		t.Errorf("журнал = {version %q, pkgPath %q}", j.Version, j.PkgPath)
	}
}

func TestRun_LockHeldFromCopy(t *testing.T) {
	t.Run("HeldFromCopyReleasedAfter", func(t *testing.T) {
		h := newHarness(t)
		if err := h.runner().Attempt(context.Background()); err != nil {
			t.Fatalf("Attempt: %v", err)
		}
		if h.steps.heldAt["Fetch"] {
			t.Error("лок держится во время Fetch: «Запустить» ждало бы скачивания")
		}
		for _, s := range []string{"Copy", "Cutover", "Install", "Enable", "Verify"} {
			if !h.steps.heldAt[s] {
				t.Errorf("лок не держится во время %s", s)
			}
		}
		if h.lock.isHeld() {
			t.Error("лок не отпущен после попытки")
		}
	})

	t.Run("ReleasedAfterFailure", func(t *testing.T) {
		h := newHarness(t)
		h.steps.installErrs = []error{errBoom}
		_ = h.runner().Attempt(context.Background())
		if h.lock.isHeld() {
			t.Error("лок не отпущен после сбоя")
		}
	})

	t.Run("BusyFresh", func(t *testing.T) {
		h := newHarness(t)
		h.lock.busy = true
		r := h.runner()
		if err := r.Attempt(context.Background()); err == nil {
			t.Fatal("Attempt при занятом локе без ошибки")
		}
		wantNotCalled(t, h.steps, "Copy", "Cutover", "Install", "DisableAndRelease", "DropCopy")
		if n := h.wasEnabledCount(); n != 0 {
			t.Errorf("WasEnabled прочитан %d раз без лока", n)
		}
		if r.Unfinished() {
			t.Error("Unfinished()==true")
		}
	})

	t.Run("BusyResume", func(t *testing.T) {
		h := newHarness(t)
		h.seedAt(PhaseInstall)
		h.lock.busy = true
		r := h.runner()
		if err := r.Attempt(context.Background()); err == nil {
			t.Fatal("Attempt при занятом локе без ошибки")
		}
		if c := h.steps.stepsOnly(); len(c) != 0 {
			t.Errorf("при занятом локе вызваны шаги %v", c)
		}
		if j := r.Journal(); j.Phase != PhaseInstall {
			t.Errorf("phase = %q, want install", j.Phase)
		}
	})
}

func TestRun_DisableAndReleaseDoesNotRelock(t *testing.T) {
	for _, tc := range []struct {
		name string
		arm  func(s *fakeSteps)
	}{
		{"Cutover", func(s *fakeSteps) { s.cutoverErrs = []error{errBoom} }},
		{"Install", func(s *fakeSteps) { s.installErrs = []error{errBoom} }},
		{"Verify", func(s *fakeSteps) { s.verifyErrs = []error{errBoom} }},
	} {
		t.Run(tc.name, func(t *testing.T) {
			h := newHarness(t)
			tc.arm(h.steps)
			_ = h.runner().Attempt(context.Background())
			if h.steps.count("DisableAndRelease") != 1 {
				t.Fatalf("DisableAndRelease не вызван; вызовы %v", h.steps.snapshot())
			}
			if !h.steps.heldAt["DisableAndRelease"] {
				t.Error("DisableAndRelease вызван без лока: «Запустить» могло вклиниться")
			}
			if h.lock.tries != 1 {
				t.Errorf("TryLock вызван %d раз, want 1 — повторный захват неповторного лока = отказ", h.lock.tries)
			}
		})
	}
}

func TestRun_DoneKeepsReportUntilDismissed(t *testing.T) {
	h := newHarness(t)
	r := h.runner()
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	if r.Unfinished() {
		t.Error("Unfinished()==true после done")
	}
	j, _ := h.fileJournal()
	if j.Phase != PhaseDone || j.Report == nil || j.Dismissed {
		t.Fatalf("журнал = {phase %q, report %v, dismissed %v}, want done с отчётом, не закрыт", j.Phase, j.Report, j.Dismissed)
	}
	if again := h.runner().Journal(); again.Report == nil {
		t.Error("после перезапуска отчёта нет")
	}
	if err := r.Dismiss(); err != nil {
		t.Fatalf("Dismiss: %v", err)
	}
	if j, _ := h.fileJournal(); !j.Dismissed {
		t.Error("Dismiss не записан в журнал")
	}
}

func TestRun_DismissAndDeleteCopyOnlyAfterDone(t *testing.T) {
	t.Run("NoJournal", func(t *testing.T) {
		h := newHarness(t)
		r := h.runner()
		if r.Dismiss() == nil {
			t.Error("Dismiss без журнала без ошибки")
		}
		wantNotCalled(t, h.steps, "DropCopy")
	})

	// R3-3: копию прежней попытки, на которую журнал не ссылается, удалить
	// можно в любой фазе; имя проверяется до шагов.
	t.Run("OtherCopy", func(t *testing.T) {
		h := newHarness(t)
		h.seedAt(PhaseInstall)
		r := h.runner()
		const old = "20261101T000000Z"
		if err := r.DeleteCopy(old); err != nil {
			t.Fatalf("DeleteCopy: %v", err)
		}
		for _, bad := range []string{"", "..", "../x", "a/b"} {
			if err := r.DeleteCopy(bad); !errors.Is(err, ErrBadCopyName) {
				t.Errorf("DeleteCopy(%q) = %v, want ErrBadCopyName", bad, err)
			}
		}
		if !slices.Equal(h.steps.dropped, []string{old}) {
			t.Errorf("DropCopy = %v", h.steps.dropped)
		}
		if j, _ := h.fileJournal(); j.CopyDeleted {
			t.Error("CopyDeleted у копии журнала после удаления чужой")
		}
	})

	t.Run("Unfinished", func(t *testing.T) {
		h := newHarness(t)
		h.seedAt(PhaseInstall)
		r := h.runner()
		if r.Dismiss() == nil {
			t.Error("Dismiss до done без ошибки")
		}
		if err := r.DeleteCopy(testStamp); !errors.Is(err, ErrCopyNeeded) {
			t.Errorf("DeleteCopy до done = %v, want ErrCopyNeeded: копия нужна для повтора", err)
		}
		wantNotCalled(t, h.steps, "DropCopy")
		if j, _ := h.fileJournal(); j.Dismissed || j.CopyDeleted || j.Phase != PhaseInstall {
			t.Errorf("журнал изменён: %+v", j)
		}
	})

	t.Run("Done", func(t *testing.T) {
		h := newHarness(t)
		r := h.runner()
		if err := r.Attempt(context.Background()); err != nil {
			t.Fatalf("Attempt: %v", err)
		}
		stamp := r.Journal().Stamp
		if err := r.DeleteCopy(stamp); err != nil {
			t.Fatalf("DeleteCopy: %v", err)
		}
		if !slices.Equal(h.steps.dropped, []string{stamp}) {
			t.Errorf("DropCopy = %v, want [%s]", h.steps.dropped, stamp)
		}
		if j, _ := h.fileJournal(); !j.CopyDeleted {
			t.Error("CopyDeleted=false в журнале после DeleteCopy: вкладка покажет путь к удалённой копии")
		}
		if err := r.Dismiss(); err != nil {
			t.Fatalf("Dismiss: %v", err)
		}
		if !r.Journal().Dismissed {
			t.Error("Dismissed=false после Dismiss")
		}
	})
}

// R3-4: снятие пакета панелью сбрасывает журнал, но не факт законченного
// переезда; копии остаются (п. 7.3). Факт переживает и новый переезд, и сброс
// незапущенного журнала.
func TestRun_ResetKeepsMigratedFact(t *testing.T) {
	h := newHarness(t)
	r := h.runner()
	if r.Migrated() {
		t.Fatal("Migrated до переезда")
	}
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	if !r.Migrated() {
		t.Fatal("Migrated=false после done")
	}
	if err := r.Reset(); err != nil {
		t.Fatalf("Reset: %v", err)
	}
	j, _ := h.fileJournal()
	if j.Phase != "" || j.Stamp != "" || j.Report != nil || !j.Migrated {
		t.Errorf("журнал после Reset: %+v", j)
	}
	wantNotCalled(t, h.steps, "DropCopy")
	if !h.runner().Migrated() {
		t.Error("факт не пережил перезапуск")
	}

	h = newHarness(t)
	h.seed(Journal{Phase: PhaseFetch, Migrated: true})
	r = h.runner()
	r.forgetUnstarted()
	if !r.Migrated() || !h.runner().Migrated() {
		t.Error("forgetUnstarted потерял факт")
	}
}

// N4-2: журнал за точкой невозврата Reset не стирает.
func TestRun_ResetRefusedWhileUnfinished(t *testing.T) {
	h := newHarness(t)
	h.seedAt(PhaseVerify)
	r := h.runner()
	if err := r.Reset(); err == nil {
		t.Fatal("Reset незаконченного переезда без ошибки")
	}
	if j, _ := h.fileJournal(); j.Phase != PhaseVerify || j.Stamp != testStamp {
		t.Errorf("журнал на диске: %+v", j)
	}
	if j := r.Journal(); j.Phase != PhaseVerify {
		t.Errorf("журнал в памяти: %+v", j)
	}
}

// N4-3: запись не удалась — память совпадает с диском (журнал прежний).
func TestRun_ResetWriteFailureKeepsMemory(t *testing.T) {
	h := newHarness(t)
	h.seed(Journal{Phase: PhaseDone, Stamp: testStamp, Report: &Report{}})
	r := h.runner()
	r.writeJournal = func(string, []byte, os.FileMode) error { return errBoom }
	if err := r.Reset(); !errors.Is(err, errBoom) {
		t.Fatalf("Reset = %v, want errBoom", err)
	}
	if j := r.Journal(); j.Phase != PhaseDone || j.Stamp != testStamp {
		t.Errorf("журнал в памяти сброшен без записи: %+v", j)
	}
}

func TestBackoff_Ladder(t *testing.T) {
	want := []time.Duration{time.Minute, 2 * time.Minute, 5 * time.Minute, 15 * time.Minute, 30 * time.Minute, 30 * time.Minute}
	for i, w := range want {
		if got := Backoff(i + 1); got != w {
			t.Errorf("Backoff(%d) = %v, want %v", i+1, got, w)
		}
	}
	if got := Backoff(1000); got != 30*time.Minute {
		t.Errorf("Backoff(1000) = %v, want 30m — без предела попыток", got)
	}
}

func TestJournal_JSONFieldNames(t *testing.T) {
	d := []Dropped{{Name: "n", Why: "w"}}
	s := []string{"x"}
	j := Journal{
		Phase: PhaseDone, Stamp: testStamp, WasEnabled: true, Version: testVersion, PkgPath: testPkgPath,
		Error: "e", Attempts: 1, NextAttempt: time.Unix(1, 0), Dismissed: true, CopyDeleted: true,
		Report: &Report{
			DroppedTunnels: d, DroppedSources: d, DroppedGroups: d, DroppedLists: d, DroppedUplinks: d,
			LostGroupChecks: s, LostFilterExclude: s, LostFilters: s, LostProxyGroups: s, LinkAdded: s, ServersNotFound: s,
			LostGlobal: true, LostRouterTraffic: true, GroupsUsingDroppedTunnels: d, ListsConverted: 1,
		},
	}
	b, err := json.Marshal(j)
	if err != nil {
		t.Fatal(err)
	}
	var top map[string]json.RawMessage
	if err := json.Unmarshal(b, &top); err != nil {
		t.Fatal(err)
	}
	keys := func(m map[string]json.RawMessage) []string {
		var k []string
		for key := range m {
			k = append(k, key)
		}
		slices.Sort(k)
		return k
	}
	wantTop := []string{"attempts", "copyDeleted", "dismissed", "error", "nextAttempt", "phase", "pkgPath", "report", "stamp", "version", "wasEnabled"}
	if got := keys(top); !slices.Equal(got, wantTop) {
		t.Errorf("ключи журнала = %v, want %v", got, wantTop)
	}
	// Нулевое время не пишется: иначе вкладка покажет «следующая попытка 0001-01-01».
	zb, err := json.Marshal(Journal{Phase: PhaseDone})
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(zb), "nextAttempt") {
		t.Errorf("нулевой nextAttempt сериализован: %s", zb)
	}
	var rep map[string]json.RawMessage
	if err := json.Unmarshal(top["report"], &rep); err != nil {
		t.Fatal(err)
	}
	wantRep := []string{
		"droppedGroups", "droppedLists", "droppedSources", "droppedTunnels", "droppedUplinks",
		"groupsUsingDroppedTunnels", "linkAdded", "listsConverted",
		"lostFilterExclude", "lostFilters", "lostGlobal", "lostGroupChecks", "lostProxyGroups", "lostRouterTraffic",
		"serversNotFound", "vlessServerToDirect",
	}
	if got := keys(rep); !slices.Equal(got, wantRep) {
		t.Errorf("ключи отчёта = %v, want %v", got, wantRep)
	}
	var drop []map[string]json.RawMessage
	if err := json.Unmarshal(rep["droppedTunnels"], &drop); err != nil {
		t.Fatal(err)
	}
	if got := keys(drop[0]); !slices.Equal(got, []string{"name", "why"}) {
		t.Errorf("ключи Dropped = %v, want [name why]", got)
	}
}

// --- Auto ---

type wait struct {
	d    time.Duration
	fire chan time.Time
}

// fakeAfter отдаёт тесту каждый запрошенный Loop таймер; время не идёт, пока тест не выстрелит.
type fakeAfter struct{ req chan wait }

func newFakeAfter() *fakeAfter { return &fakeAfter{req: make(chan wait, 16)} }

func (f *fakeAfter) after(d time.Duration) <-chan time.Time {
	w := wait{d: d, fire: make(chan time.Time, 1)}
	f.req <- w
	return w.fire
}

func (f *fakeAfter) next(t *testing.T) wait {
	t.Helper()
	select {
	case w := <-f.req:
		return w
	case <-time.After(waitLimit):
		t.Fatal("Loop не запросил ожидание")
		return wait{}
	}
}

type autoRig struct {
	*harness
	r       *Runner
	a       *Auto
	clock   *fakeAfter
	changes chan Journal // снимок журнала с диска на каждый onChange
	legacy  bool
	// detectErrs — столько первых проверок состояния пакета отказывают (под harness.mu).
	detectErrs int
	exited     chan struct{}
}

// newAuto собирает Auto; onChange читает журнал с диска, а не r.Journal(): так видно, что
// смена записана до уведомления, и не навязывается правило о локах внутри onChange.
func newAuto(h *harness, legacy bool) *autoRig {
	rig := &autoRig{harness: h, clock: newFakeAfter(), changes: make(chan Journal, 256), legacy: legacy}
	rig.r = h.runner()
	rig.a = NewAuto(rig.r, func() (bool, error) {
		rig.mu.Lock()
		defer rig.mu.Unlock()
		if rig.detectErrs > 0 {
			rig.detectErrs--
			return false, errBoom
		}
		return rig.legacy, nil
	}, rig.clock.after, func() {
		j, _ := h.fileJournal()
		rig.changes <- j
	})
	return rig
}

func (rig *autoRig) start(t *testing.T) {
	t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	rig.exited = make(chan struct{})
	go func() {
		defer close(rig.exited)
		rig.a.Loop(ctx)
	}()
	t.Cleanup(func() {
		cancel()
		select {
		case <-rig.exited:
		case <-time.After(waitLimit):
			t.Error("Loop не вышел после отмены контекста")
		}
	})
}

// until ждёт снимок журнала, удовлетворяющий условию.
func (rig *autoRig) until(t *testing.T, what string, ok func(Journal) bool) Journal {
	t.Helper()
	deadline := time.After(waitLimit)
	for {
		select {
		case j := <-rig.changes:
			if ok(j) {
				return j
			}
		case <-deadline:
			t.Fatalf("не дождались: %s; вызовы %v", what, rig.steps.snapshot())
			return Journal{}
		}
	}
}

func (rig *autoRig) untilDone(t *testing.T) Journal {
	t.Helper()
	return rig.until(t, "phase done", func(j Journal) bool { return j.Phase == PhaseDone })
}

// waitCall вычитывает события шагов до вызова name.
func (rig *autoRig) waitCall(t *testing.T, name string) {
	t.Helper()
	deadline := time.After(waitLimit)
	for {
		select {
		case c := <-rig.steps.ev:
			if c == name {
				return
			}
		case <-deadline:
			t.Fatalf("не дождались вызова %s; вызовы %v", name, rig.steps.snapshot())
		}
	}
}

// drain выбрасывает уже пришедшие события без ожидания: попытка может звать Read не один раз.
func (rig *autoRig) drain() {
	for {
		select {
		case <-rig.steps.ev:
		default:
			return
		}
	}
}

// staysIdle — за quietWindow Loop не вызвал ни шага, ни Read; запрошенные таймеры
// отстреливаются сразу, чтобы поймать повтор по таймеру.
func (rig *autoRig) staysIdle(t *testing.T) {
	t.Helper()
	deadline := time.After(quietWindow)
	for {
		select {
		case c := <-rig.steps.ev:
			t.Fatalf("без Kick вызван %s; вызовы %v", c, rig.steps.snapshot())
		case w := <-rig.clock.req:
			w.fire <- time.Now()
		case <-deadline:
			return
		}
	}
}

func TestAuto_NotStartedWhenNotLegacy(t *testing.T) {
	h := newHarness(t)
	rig := newAuto(h, false)
	rig.start(t)
	select {
	case <-rig.exited:
	case <-time.After(waitLimit):
		t.Fatal("Loop не вышел: переезжать нечего")
	}
	if c := h.steps.snapshot(); len(c) != 0 {
		t.Errorf("вызваны %v", c)
	}
	if len(rig.clock.req) != 0 {
		t.Error("Loop запросил ожидание")
	}
	if _, ok := h.fileJournal(); ok {
		t.Error("журнал создан, хотя переезда нет")
	}
}

// I-2: журнал с фазой до cutover, а прежнего рантайма уже нет (firc поставлен
// руками, восстановлен бэкап): переезжать нечего — журнал сбрасывается, иначе
// он вечно держал бы вкладку в «переезде».
func TestAuto_PreCutoverJournalDroppedWhenNotLegacy(t *testing.T) {
	for _, phase := range []Phase{PhasePlan, PhaseFetch, PhaseCopy} {
		t.Run(string(phase), func(t *testing.T) {
			h := newHarness(t)
			h.seed(Journal{Phase: phase, Error: "нет сети", Attempts: 4})
			rig := newAuto(h, false)
			rig.start(t)
			select {
			case <-rig.exited:
			case <-time.After(waitLimit):
				t.Fatal("Loop не вышел: переезжать нечего")
			}
			if j, ok := h.fileJournal(); ok {
				t.Fatalf("журнал остался: %+v", j)
			}
			if j := rig.r.Journal(); j.Phase != "" {
				t.Fatalf("журнал в памяти: %+v", j)
			}
			if c := h.steps.snapshot(); len(c) != 0 {
				t.Errorf("вызваны %v", c)
			}
		})
	}
	// N-3: копия прерванной попытки уходит вместе с журналом, который её помнил.
	t.Run("CopyDropped", func(t *testing.T) {
		h := newHarness(t)
		h.seed(Journal{Phase: PhaseCopy, Stamp: testStamp, Attempts: 1})
		rig := newAuto(h, false)
		rig.start(t)
		select {
		case <-rig.exited:
		case <-time.After(waitLimit):
			t.Fatal("Loop не вышел")
		}
		if !slices.Equal(h.steps.dropped, []string{testStamp}) {
			t.Errorf("удалены %v, want %s", h.steps.dropped, testStamp)
		}
		if _, ok := h.fileJournal(); ok {
			t.Error("журнал остался")
		}
	})
}

// П. 7.3 (R2-2): копия законченного переезда сама не удаляется — даже когда
// поверх начинается новый; удаляет её только пользователь.
func TestRun_FreshAfterDoneKeepsPreviousCopy(t *testing.T) {
	h := newHarness(t)
	h.seed(Journal{Phase: PhaseDone, Stamp: "20200101T000000Z"})
	if err := h.runner().Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	if slices.Contains(h.steps.dropped, "20200101T000000Z") {
		t.Errorf("удалены %v: копия законченного переезда", h.steps.dropped)
	}
}

func TestAuto_FetchFailureWaitsAndRetries(t *testing.T) {
	h := newHarness(t)
	h.steps.fetchErrs = []error{errBoom, errBoom}
	rig := newAuto(h, true)
	rig.start(t)

	for _, want := range []time.Duration{time.Minute, 2 * time.Minute} {
		w := rig.clock.next(t)
		if w.d != want {
			t.Errorf("ожидание %v, want %v", w.d, want)
		}
		j, ok := h.fileJournal()
		if !ok || j.Error == "" {
			t.Errorf("во время ожидания журнал без причины: %+v", j)
		}
		if left := time.Until(j.NextAttempt); left <= want-waitLimit || left > want {
			t.Errorf("nextAttempt через %v, want ≈%v", left, want)
		}
		w.fire <- time.Now()
	}
	rig.untilDone(t)
	if c := h.steps.count("Fetch"); c != 3 {
		t.Errorf("Fetch вызван %d раз, want 3", c)
	}
}

// M-4: неудачная попытка fetch в установившемся режиме — одна запись журнала
// (причина и время следующей попытки вместе), а не три.
func TestAuto_FetchFailureWritesJournalOnce(t *testing.T) {
	h := newHarness(t)
	h.steps.fetchErrs = []error{errBoom, errBoom, errBoom}
	rig := newAuto(h, true)
	var mu sync.Mutex
	writes := 0
	rig.r.writeJournal = func(path string, data []byte, perm os.FileMode) error {
		mu.Lock()
		writes++
		mu.Unlock()
		return storage.AtomicWritePerm(path, data, perm)
	}
	count := func() int {
		mu.Lock()
		defer mu.Unlock()
		return writes
	}
	rig.start(t)
	w := rig.clock.next(t) // первая неудача: фаза сменилась
	first := count()
	w.fire <- time.Now()
	w = rig.clock.next(t)
	if got := count() - first; got != 1 {
		t.Fatalf("записей журнала за повторную неудачу fetch: %d, want 1", got)
	}
	j, _ := h.fileJournal()
	if j.Error == "" || j.NextAttempt.IsZero() || j.Attempts != 2 {
		t.Fatalf("журнал без причины или времени попытки: %+v", j)
	}
	w.fire <- time.Now()
}

func TestAuto_NothingTouchedBeforeFetchSucceeds(t *testing.T) {
	h := newHarness(t)
	h.steps.fetchErrs = []error{errBoom, errBoom, errBoom}
	rig := newAuto(h, true)
	rig.start(t)
	var w wait
	for i := range 3 {
		if i > 0 {
			w.fire <- time.Now()
		}
		w = rig.clock.next(t)
	}
	// Loop стоит на третьем таймере: три неудачных Fetch и больше ничего.
	wantCalls(t, h.steps.stepsOnly(), "Fetch", "Fetch", "Fetch")
	if h.lock.tries != 0 || h.wasEnabledCount() != 0 {
		t.Errorf("до удачного Fetch: TryLock %d раз, WasEnabled %d раз", h.lock.tries, h.wasEnabledCount())
	}
	w.fire <- time.Now()
	rig.untilDone(t)
	all := h.steps.stepsOnly()
	if i := slices.Index(all, "Copy"); i < 4 {
		t.Errorf("Copy на позиции %d, раньше четвёртого Fetch: %v", i, all)
	}
	wantNotCalled(t, h.steps, "DisableAndRelease")
}

func TestAuto_KickSkipsTheWait(t *testing.T) {
	h := newHarness(t)
	h.steps.fetchErrs = []error{errBoom}
	rig := newAuto(h, true)
	rig.start(t)
	rig.waitCall(t, "Fetch")
	rig.clock.next(t) // таймер не стреляет
	rig.a.Kick()
	rig.waitCall(t, "Fetch")
	rig.untilDone(t)
}

func TestAuto_ResumesUnfinishedWithoutLegacyState(t *testing.T) {
	h := newHarness(t)
	h.seedAt(PhaseInstall)
	rig := newAuto(h, false) // пакет awgm-route уже снят
	rig.start(t)
	rig.untilDone(t)
	wantCalls(t, h.steps.stepsOnly(), "Install", "Enable", "Verify")
}

func TestAuto_VerifyFailureWaitsForKick(t *testing.T) {
	h := newHarness(t)
	h.steps.verifyErrs = []error{errBoom}
	rig := newAuto(h, true)
	rig.start(t)
	rig.waitCall(t, "DisableAndRelease")
	rig.until(t, "сбой verify в журнале", func(j Journal) bool { return j.Phase == PhaseVerify && j.Error != "" })
	rig.staysIdle(t)
	if c := h.steps.count("Verify"); c != 1 {
		t.Fatalf("Verify вызван %d раз до Kick", c)
	}
	rig.a.Kick()
	rig.waitCall(t, "Verify")
	rig.untilDone(t)
}

func TestAuto_VerifyFailureAfterRestartWaitsForKick(t *testing.T) {
	// Панель перезапустилась после сбоя verify (или Enable): журнал незакончен, но сам
	// повтор не идёт (п. 7.1) — Loop ждёт Kick.
	h := newHarness(t)
	h.seed(Journal{Phase: PhaseVerify, Stamp: testStamp, WasEnabled: true, Version: testVersion, PkgPath: testPkgPath, Attempts: 1, Error: "boom"})
	rig := newAuto(h, false) // awgm-route уже снят
	if !rig.r.Unfinished() {
		t.Fatal("Unfinished()==false: вкладка не покажет незаконченный переезд")
	}
	rig.start(t)
	rig.staysIdle(t)
	if !rig.r.Unfinished() {
		t.Error("Unfinished()==false во время ожидания Kick")
	}
	rig.a.Kick()
	rig.waitCall(t, "Verify")
	rig.untilDone(t)
	wantCalls(t, h.steps.stepsOnly(), "Enable", "Verify")
}

func TestAuto_RunningDuringAttempt(t *testing.T) {
	h := newHarness(t)
	gate := make(chan struct{})
	h.steps.installGate = gate
	rig := newAuto(h, true)
	if rig.a.Running() {
		t.Error("Running()==true до Loop")
	}
	rig.start(t)
	rig.waitCall(t, "Install")
	if !rig.a.Running() {
		t.Error("Running()==false, пока Install не вернулся")
	}
	close(gate)
	rig.untilDone(t)
	// Снимок done пишется ещё внутри попытки; ждём её конца без привязки ко времени.
	deadline := time.Now().Add(waitLimit)
	for rig.a.Running() {
		if time.Now().After(deadline) {
			t.Fatal("Running()==true после done")
		}
		time.Sleep(time.Millisecond)
	}
}

// N4-4: во время попытки отказ только для её копии; чужие удаляются.
func TestRun_DeleteCopyDuringAttempt(t *testing.T) {
	h := newHarness(t)
	gate := make(chan struct{})
	h.steps.installGate = gate
	rig := newAuto(h, true)
	rig.start(t)
	rig.waitCall(t, "Install")
	const old = "20261101T000000Z"
	if err := rig.r.DeleteCopy(old); err != nil {
		t.Errorf("DeleteCopy(чужой) во время попытки: %v", err)
	}
	if err := rig.r.DeleteCopy(rig.r.Journal().Stamp); !errors.Is(err, ErrCopyNeeded) {
		t.Errorf("DeleteCopy(копии попытки) = %v, want ErrCopyNeeded", err)
	}
	close(gate)
	rig.untilDone(t)
}

func TestAuto_PlanParseFailureWaitsForKick(t *testing.T) {
	h := newHarness(t)
	h.readErr = errors.New("groups.yaml: yaml: line 3: mapping values are not allowed")
	rig := newAuto(h, true)
	rig.start(t)
	rig.waitCall(t, "Read")
	rig.until(t, "сбой plan в журнале", func(j Journal) bool { return j.Error != "" })
	rig.drain()
	rig.staysIdle(t)
	wantNotCalled(t, h.steps, "Fetch")
	h.set(func(h *harness) { h.readErr = nil }) // пользователь поправил файл руками
	rig.a.Kick()
	rig.waitCall(t, "Fetch")
	rig.untilDone(t)
}

// N4-5: вышедший цикл запускается снова — снова legacy после снятия пакета.
func TestAuto_LoopRestartsAfterExit(t *testing.T) {
	h := newHarness(t)
	rig := newAuto(h, false)
	rig.a.Loop(context.Background()) // не legacy — сразу выход
	if rig.a.TryKick() {
		t.Fatal("TryKick после выхода цикла принят: пинок некому")
	}
	rig.mu.Lock()
	rig.legacy = true
	rig.mu.Unlock()
	rig.start(t)
	rig.untilDone(t)
	if c := h.steps.count("Fetch"); c != 1 {
		t.Errorf("Fetch вызван %d раз, want 1", c)
	}
}

// «Повторить», пришедший, когда цикл уже решил выйти, но ещё не вышел, не
// теряется: TryKick его принимает, и цикл делает ещё один проход.
func TestAuto_KickAtExitNotLost(t *testing.T) {
	h := newHarness(t)
	r := h.runner()
	var a *Auto
	calls, accepted := 0, false
	a = NewAuto(r, func() (bool, error) {
		calls++
		if calls == 1 {
			accepted = a.TryKick() // пинок между решением о выходе и выходом
		}
		return false, nil
	}, newFakeAfter().after, nil)
	a.Loop(context.Background())
	if !accepted {
		t.Fatal("TryKick во время цикла не принят")
	}
	if calls != 2 {
		t.Errorf("проверок состояния %d, want 2 — пинок у выхода потерян", calls)
	}
}

// Н6-4: нажатие «Перенести настройки» действует, пока есть что переносить:
// цикл увидел «переезжать нечего» — нажатие сброшено, вернувшиеся файлы снова
// ждут кнопки.
func TestAuto_UserStartClearedWhenNothingToMigrate(t *testing.T) {
	h := newHarness(t)
	rig := newAuto(h, false)
	rig.a.MarkUserStarted()
	rig.a.Loop(context.Background()) // не legacy — выход
	if !rig.a.AwaitsUser(true) {
		t.Error("нажатие пережило «переезжать нечего»: вернувшиеся файлы не ждут кнопки")
	}
}

func TestAuto_SecondLoopIsNoop(t *testing.T) {
	h := newHarness(t)
	h.steps.fetchErrs = []error{errBoom}
	rig := newAuto(h, true)
	rig.start(t)
	rig.clock.next(t) // первый Loop ждёт повтора

	second := make(chan struct{})
	go func() {
		defer close(second)
		rig.a.Loop(context.Background())
	}()
	select {
	case <-second:
	case <-time.After(waitLimit):
		t.Fatal("второй Loop не вернулся")
	}
	if c := h.steps.count("Fetch"); c != 1 {
		t.Errorf("Fetch вызван %d раз, want 1 — второй Loop начал свою попытку", c)
	}
	if len(rig.clock.req) != 0 {
		t.Error("второй Loop запросил своё ожидание")
	}
}

func TestAuto_OnChangeAtEveryPhase(t *testing.T) {
	h := newHarness(t)
	h.steps.fetchErrs = []error{errBoom}
	h.steps.installErrs = []error{errBoom}
	rig := newAuto(h, true)
	rig.start(t)

	var seen []Journal
	deadline := time.After(waitLimit)
	for len(seen) == 0 || seen[len(seen)-1].Phase != PhaseDone {
		select {
		case j := <-rig.changes:
			seen = append(seen, j)
		case w := <-rig.clock.req: // повторы после обеих неудач
			w.fire <- time.Now()
		case <-deadline:
			t.Fatalf("не дождались done; снимки %+v", seen)
		}
	}

	failed := map[Phase]bool{}
	var phases []Phase
	for _, j := range seen {
		if j.Error != "" {
			failed[j.Phase] = true
		}
		if len(phases) == 0 || phases[len(phases)-1] != j.Phase {
			phases = append(phases, j.Phase)
		}
	}
	if !failed[PhaseFetch] || !failed[PhaseInstall] {
		t.Errorf("onChange на неудачах: fetch=%v install=%v, want обе", failed[PhaseFetch], failed[PhaseInstall])
	}
	want := []Phase{PhaseFetch, PhaseCopy, PhaseCutover, PhaseInstall, PhaseVerify, PhaseDone}
	i := 0
	for _, p := range phases {
		if i < len(want) && p == want[i] {
			i++
		}
	}
	if i != len(want) {
		t.Errorf("фазы в onChange = %v, want подпоследовательность %v", phases, want)
	}
}

func TestRun_AttemptsResetAtCutover(t *testing.T) {
	// Неудачи до точки невозврата не должны растягивать лестницу после неё.
	h := newHarness(t)
	h.steps.fetchErrs = []error{errBoom, errBoom}
	h.steps.installErrs = []error{errBoom}
	r := h.runner()
	for range 3 {
		_ = r.Attempt(context.Background())
	}
	if j, _ := h.fileJournal(); j.Phase != PhaseInstall || j.Attempts != 1 {
		t.Errorf("журнал = {phase %q, attempts %d}, want {install, 1}", j.Phase, j.Attempts)
	}
}

func TestRun_StepsAfterCutoverSurviveCancel(t *testing.T) {
	// Останов панели посреди install не должен обрывать opkg.
	h := newHarness(t)
	gate := make(chan struct{})
	h.steps.installGate = gate
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { done <- h.runner().Attempt(ctx) }()
	deadline := time.After(waitLimit)
	for c := ""; c != "Install"; {
		select {
		case c = <-h.steps.ev:
		case <-deadline:
			t.Fatal("Install не вызван")
		}
	}
	cancel()
	h.steps.mu.Lock()
	ictx := h.steps.installCtx
	h.steps.mu.Unlock()
	if ictx.Err() != nil {
		t.Errorf("ctx Install отменён вместе с попыткой: %v", ictx.Err())
	}
	if _, ok := ictx.Deadline(); !ok {
		t.Error("у ctx Install нет срока")
	}
	close(gate)
	if err := <-done; err != nil {
		t.Fatalf("Attempt: %v", err)
	}
}

func TestRun_DoneDropsPackage(t *testing.T) {
	h := newHarness(t)
	h.steps.installErrs = []error{errBoom}
	r := h.runner()
	_ = r.Attempt(context.Background())
	if len(h.steps.droppedPkgs) != 0 {
		t.Fatalf("пакет удалён до done: %v — повтору install он нужен", h.steps.droppedPkgs)
	}
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	if !slices.Equal(h.steps.droppedPkgs, []string{testPkgPath}) {
		t.Errorf("DropPackage = %v, want [%s]", h.steps.droppedPkgs, testPkgPath)
	}
}

func TestAuto_DetectErrorRetries(t *testing.T) {
	// Разовый отказ чтения состояния пакета на старте — не «переезжать нечего».
	h := newHarness(t)
	rig := newAuto(h, true)
	rig.detectErrs = 1
	rig.start(t)
	w := rig.clock.next(t)
	if w.d != time.Minute {
		t.Errorf("ожидание %v, want 1m", w.d)
	}
	if c := h.steps.snapshot(); len(c) != 0 {
		t.Fatalf("при неизвестном состоянии вызваны %v", c)
	}
	w.fire <- time.Now()
	rig.untilDone(t)
}

func TestAuto_CutoverFailureLadderGrows(t *testing.T) {
	// Сбой cutover без конца: повторы не каждую минуту, лестница растёт.
	h := newHarness(t)
	h.steps.cutoverErrs = []error{errBoom, errBoom, errBoom}
	rig := newAuto(h, true)
	rig.start(t)
	for _, want := range []time.Duration{time.Minute, 2 * time.Minute, 5 * time.Minute} {
		w := rig.clock.next(t)
		if w.d != want {
			t.Errorf("ожидание %v, want %v", w.d, want)
		}
		w.fire <- time.Now()
	}
	rig.untilDone(t)
}

// Конец попытки — тоже смена для вкладки: после сбоя, ждущего Kick, и после done
// последнее уведомление видит Running()==false (иначе «идёт шаг» висит до перезапуска).
func TestAuto_NotifiesWhenAttemptEnds(t *testing.T) {
	for _, tc := range []struct {
		name    string
		readErr error
	}{
		{"plan failure", errors.New("groups.yaml: битый")},
		{"done", nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			h := newHarness(t)
			h.readErr = tc.readErr
			rig := newAuto(h, true)
			running := make(chan bool, 256)
			rig.a = NewAuto(rig.r, func() (bool, error) { return true, nil }, rig.clock.after, func() {
				running <- rig.a.Running()
			})
			rig.start(t)
			sawRunning := false
			deadline := time.After(waitLimit)
			for {
				select {
				case r := <-running:
					sawRunning = sawRunning || r
					if sawRunning && !r && !rig.a.Running() {
						return
					}
				case <-deadline:
					t.Fatalf("нет уведомления с Running()==false после попытки (видели running=%v)", sawRunning)
				}
			}
		})
	}
}
