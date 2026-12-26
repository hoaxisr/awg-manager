package fircpkg

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/opkg"
)

// opsHost — поддельные демон и opkg с общим журналом вызовов. Пакет «ставится»
// в каталог opkg под root, чтобы Detector видел результат как на роутере;
// postinst запускает демон, только если метки нет.
type opsHost struct {
	t          *testing.T
	root, conf string
	engine     *Engine
	engineName string
	engineErr  error

	running, autostart bool
	installVersion     string
	pkg                []byte // .ipk, который отдаёт fetch; nil — версии installVersion
	noop               bool   // opkg install отвечает успехом и ничего не ставит
	availErr           error
	updateErr          error
	fetchErr           error
	installErr         error
	removeErr          error
	updateGate         chan struct{}
	onStart, onStop    func()

	calls    []string
	marks    []bool
	finished chan struct{}
}

func newOpsHost(t *testing.T, s State) *opsHost {
	t.Helper()
	root := stateRoot(t, s)
	h := &opsHost{
		t:              t,
		root:           root,
		conf:           filepath.Join(root, "opt/etc/firc/firc.conf"),
		engineName:     "sing-box",
		installVersion: "1.0",
		finished:       make(chan struct{}, 4),
	}
	h.engine = NewEngine(NewDetector(root), h, Hooks{
		GetCurrentEngine: func(context.Context) (string, error) { return h.engineName, h.engineErr },
	})
	return h
}

func (h *opsHost) manager() *Manager {
	return NewManager(h.engine, h.engine.det, h, h, h.conf,
		func(on bool) error { h.marks = append(h.marks, on); return nil },
		func() { h.finished <- struct{}{} }, h.fetch)
}

func (h *opsHost) writeConf(t *testing.T, body string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(h.conf), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(h.conf, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func (h *opsHost) wait(t *testing.T) {
	t.Helper()
	select {
	case <-h.finished:
	case <-time.After(10 * time.Second):
		t.Fatal("operation did not finish")
	}
}

func (h *opsHost) Start(context.Context) error {
	h.calls = append(h.calls, "start")
	if h.onStart != nil {
		h.onStart()
	}
	h.running, h.autostart = true, true
	return nil
}

func (h *opsHost) Stop(context.Context) error {
	h.calls = append(h.calls, "stop")
	if h.onStop != nil {
		h.onStop()
	}
	h.running = false
	return nil
}

func (h *opsHost) Running(context.Context) bool { return h.running }
func (h *opsHost) Autostart() bool              { return h.autostart }

func (h *opsHost) SetAutostart(on bool) error {
	h.calls = append(h.calls, map[bool]string{true: "autostart:on", false: "autostart:off"}[on])
	h.autostart = on
	return nil
}

func (h *opsHost) Update(context.Context) error {
	h.calls = append(h.calls, "update")
	if h.updateGate != nil {
		<-h.updateGate
	}
	return h.updateErr
}

// postinst кладёт свой firc.conf, только если его нет, и запускает демон без метки.
func (h *opsHost) put() error {
	if err := os.MkdirAll(filepath.Join(h.root, opkgInfoDir), 0o755); err != nil {
		return err
	}
	ctl := "Package: firc\nVersion: " + h.installVersion + "\n"
	if err := os.WriteFile(filepath.Join(h.root, opkgInfoDir, "firc.control"), []byte(ctl), 0o644); err != nil {
		return err
	}
	if _, err := os.Stat(h.conf); errors.Is(err, os.ErrNotExist) {
		if err := os.MkdirAll(filepath.Dir(h.conf), 0o755); err != nil {
			return err
		}
		if err := os.WriteFile(h.conf, []byte(mtcDefaultConf), 0o644); err != nil {
			return err
		}
	}
	h.running = h.autostart
	return nil
}

func (h *opsHost) Install(_ context.Context, target string) error {
	h.calls = append(h.calls, "install:"+target)
	if h.installErr != nil || h.noop {
		return h.installErr
	}
	if strings.HasSuffix(target, ".ipk") {
		h.running = false // prerm при установке поверх
	}
	return h.put()
}

// fetch — пакет из канала панели: файл, который «Обновить» ставит.
func (h *opsHost) fetch(context.Context) (string, error) {
	h.calls = append(h.calls, "fetch")
	if h.fetchErr != nil {
		return "", h.fetchErr
	}
	body := h.pkg
	if body == nil {
		body = ipkBytes(h.t, "Package: firc\nVersion: "+h.installVersion+"\n")
	}
	return h.newIPK(), os.WriteFile(h.newIPK(), body, 0o644)
}

func (h *opsHost) newIPK() string { return filepath.Join(h.root, "firc_new.ipk") }

func (h *opsHost) Remove(_ context.Context, name string) error {
	h.calls = append(h.calls, "remove:"+name)
	if h.removeErr != nil {
		return h.removeErr
	}
	h.running = false
	return os.Remove(filepath.Join(h.root, opkgInfoDir, "firc.control"))
}

func (h *opsHost) Available(context.Context, string) (string, error) {
	return h.installVersion, h.availErr
}

func (h *opsHost) Download(context.Context, string, string) (string, string, error) {
	return "", "", errors.New("not used")
}

func TestInstall_SetsFlagBeforeOpkg(t *testing.T) {
	for _, engine := range []string{"sing-box", "firc"} {
		t.Run(engine, func(t *testing.T) {
			h := newOpsHost(t, StateAbsent)
			h.engineName = engine
			h.writeConf(t, mtcDefaultConf)
			h.autostart = engine != "firc" // рассинхрон с панелью
			if err := h.manager().StartInstall(); err != nil {
				t.Fatal(err)
			}
			h.wait(t)
			flag := map[string]string{"sing-box": "autostart:off", "firc": "autostart:on"}[engine]
			if len(h.calls) < 3 || !slices.Equal(h.calls[:3], []string{"update", flag, "install:firc"}) {
				t.Fatalf("calls = %v", h.calls)
			}
		})
	}
}

func TestInstall_FreshTurnsWebUIOffBeforeFirstStart(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.engineName = "firc"
	h.autostart = true
	h.onStart = func() {
		if on, _, err := WebUIEnabled(h.conf); err != nil || on {
			t.Errorf("at start web UI on=%v err=%v", on, err)
		}
		if !slices.Equal(h.marks, []bool{true}) {
			t.Errorf("at start marks = %v", h.marks)
		}
	}
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if want := []string{"update", "autostart:off", "install:firc", "start"}; !slices.Equal(h.calls, want) {
		t.Fatalf("calls = %v, want %v", h.calls, want)
	}
	if st := m.Status(); st.Busy || st.Error != "" || st.Progress != 1 {
		t.Fatalf("status = %+v", st)
	}
	if !h.running {
		t.Error("daemon not running")
	}
}

func TestInstall_KeepsExistingConf(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.engineName = "firc"
	h.writeConf(t, mtcDefaultConf)
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if got := readText(t, h.conf); got != mtcDefaultConf {
		t.Fatalf("conf changed:\n%s", got)
	}
	if len(h.marks) != 0 {
		t.Errorf("marks = %v", h.marks)
	}
	if st := m.Status(); st.Error != "" || !h.running {
		t.Fatalf("status = %+v running=%v calls=%v", st, h.running, h.calls)
	}
}

func TestInstall_UpdateFailureDoesNotAbort(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.updateErr = errors.New("feed down")
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if !slices.Contains(h.calls, "install:firc") {
		t.Fatalf("calls = %v", h.calls)
	}
	if st := m.Status(); st.Error != "" {
		t.Fatalf("status = %+v", st)
	}
	if info := detect(t, h.root); info.State != StateReady {
		t.Fatalf("state = %v", info.State)
	}
}

func TestInstall_InstallFailureCarriesUpdateError(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.updateErr = errors.New("feed down")
	h.installErr = errors.New("no such package")
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	st := m.Status()
	if !strings.Contains(st.Error, "feed down") || !strings.Contains(st.Error, "no such package") {
		t.Fatalf("status = %+v", st)
	}
}

func TestInstall_EngineOffLeavesFlagAndDaemonDown(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if slices.Contains(h.calls, "start") || h.running || h.autostart {
		t.Fatalf("calls = %v running=%v autostart=%v", h.calls, h.running, h.autostart)
	}
	if on, _, _ := WebUIEnabled(h.conf); on || !slices.Equal(h.marks, []bool{true}) {
		t.Fatalf("web UI on=%v marks=%v", on, h.marks)
	}
	if st := m.Status(); st.Error != "" {
		t.Fatalf("status = %+v", st)
	}
}

// В репозитории ниже минимальной: пакет не ставится, метка и firc.conf не тронуты.
func TestInstall_RepoBelowMinRefusedBeforeInstall(t *testing.T) {
	setMinVersion(t, "2.0")
	h := newOpsHost(t, StateAbsent)
	h.engineName = "firc"
	h.autostart = true
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if st := m.Status(); !strings.Contains(st.Error, "в репозитории firc 1.0, панели нужен 2.0") {
		t.Fatalf("status = %+v", st)
	}
	if !slices.Equal(h.calls, []string{"update"}) || !h.autostart || len(h.marks) != 0 {
		t.Fatalf("calls = %v autostart=%v marks=%v", h.calls, h.autostart, h.marks)
	}
	if info := detect(t, h.root); info.State != StateAbsent {
		t.Fatalf("state = %v", info.State)
	}
}

// Версию в фидах не узнать — страхует проверка после установки.
func TestInstall_VersionBelowMinReportsUnsupportedAndStaysDown(t *testing.T) {
	setMinVersion(t, "2.0")
	h := newOpsHost(t, StateAbsent)
	h.engineName = "firc"
	h.availErr = errors.New("opkg info: сбой")
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	st := m.Status()
	if !strings.Contains(st.Error, "1.0") || !strings.Contains(st.Error, "2.0") {
		t.Fatalf("status = %+v", st)
	}
	if slices.Contains(h.calls, "start") || h.running || h.autostart {
		t.Fatalf("calls = %v running=%v autostart=%v", h.calls, h.running, h.autostart)
	}
	if info := detect(t, h.root); info.State != StateUnsupported {
		t.Fatalf("state = %v", info.State)
	}
	// Первая установка: веб-интерфейс выключен и при отказе по версии.
	if on, _, err := WebUIEnabled(h.conf); err != nil || on || !slices.Equal(h.marks, []bool{true}) {
		t.Fatalf("web UI on=%v err=%v marks=%v", on, err, h.marks)
	}
}

func TestUpgrade_SyncsFlagToEngineStateFirst(t *testing.T) {
	for _, engine := range []string{"sing-box", "firc"} {
		t.Run(engine, func(t *testing.T) {
			h := newOpsHost(t, StateReady)
			h.engineName = engine
			h.autostart = engine != "firc"
			h.running = h.autostart
			h.installVersion = "1.1"
			m := h.manager()
			if err := m.StartUpgrade(); err != nil {
				t.Fatal(err)
			}
			h.wait(t)
			flag := map[string]string{"sing-box": "autostart:off", "firc": "autostart:on"}[engine]
			if want := []string{"fetch", flag, "install:" + h.newIPK()}; !slices.Equal(h.calls, want) {
				t.Fatalf("calls = %v, want %v", h.calls, want)
			}
			if st := m.Status(); st.Error != "" || h.running != (engine == "firc") {
				t.Fatalf("status = %+v running=%v", st, h.running)
			}
			if info := detect(t, h.root); info.Version != "1.1" {
				t.Fatalf("version = %v", info.Version)
			}
		})
	}
}

// unsupportedRunning — firc старой версии (1.0 при минимальной 2.0) работает
// мимо панели при выбранном sing-box; хуки движка пишут в h.
func unsupportedRunning(t *testing.T, singboxBusy bool) (*opsHost, *[]string) {
	t.Helper()
	setMinVersion(t, "2.0")
	h := newOpsHost(t, StateReady)
	h.running, h.autostart, h.installVersion = true, true, "2.0"
	var hooks []string
	h.engine.h.SingboxBusy = func(context.Context) bool { return singboxBusy }
	h.engine.h.CommitSettings = func(_ context.Context, e string) error {
		hooks = append(hooks, "commit:"+e)
		h.engineName = e
		return nil
	}
	h.engine.h.ParkForStartup = func(context.Context) error { hooks = append(hooks, "park"); return nil }
	return h, &hooks
}

// I-5: «Обновить» в unsupported у работавшего чужого firc — после обновления та
// же развилка, что на старте (п. 6.5), а не молча выключенный демон.
func TestUpgrade_UnsupportedRunningAcceptedWhenSingboxFree(t *testing.T) {
	h, hooks := unsupportedRunning(t, false)
	m := h.manager()
	if err := m.StartUpgrade(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if st := m.Status(); st.Error != "" {
		t.Fatalf("status = %+v", st)
	}
	if !h.running || !h.autostart || h.engineName != "firc" || h.engine.Conflict() {
		t.Fatalf("running=%v autostart=%v engine=%s conflict=%v calls=%v", h.running, h.autostart, h.engineName, h.engine.Conflict(), h.calls)
	}
	if !slices.Equal(*hooks, []string{"commit:firc", "park"}) {
		t.Fatalf("hooks = %v", *hooks)
	}
}

func TestUpgrade_UnsupportedRunningConflictWhenSingboxBusy(t *testing.T) {
	h, hooks := unsupportedRunning(t, true)
	m := h.manager()
	if err := m.StartUpgrade(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if st := m.Status(); st.Error != "" {
		t.Fatalf("status = %+v", st)
	}
	if !h.running || h.engineName != "sing-box" || !h.engine.Conflict() || len(*hooks) != 0 {
		t.Fatalf("running=%v engine=%s conflict=%v hooks=%v", h.running, h.engineName, h.engine.Conflict(), *hooks)
	}
}

func TestUpgrade_UnsupportedStoppedStaysDown(t *testing.T) {
	h, hooks := unsupportedRunning(t, false)
	h.running, h.autostart = false, false
	m := h.manager()
	if err := m.StartUpgrade(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if h.running || h.engineName != "sing-box" || len(*hooks) != 0 {
		t.Fatalf("running=%v engine=%s hooks=%v", h.running, h.engineName, *hooks)
	}
}

// В репозитории ниже минимальной (та же версия или промежуточная): отказ до
// остановки. Иначе включённый AWGM Route остался бы без демона, а запустить
// firc неподдерживаемой версии панель не даёт.
func TestUpgrade_RepoBelowMinChangesNothing(t *testing.T) {
	for _, version := range []string{"1.0", "1.5"} {
		for _, engine := range []string{"firc", "sing-box"} {
			for _, running := range []bool{true, false} {
				t.Run(fmt.Sprintf("%s/%s/running=%v", version, engine, running), func(t *testing.T) {
					h, hooks := unsupportedRunning(t, false)
					h.engineName, h.running, h.autostart, h.installVersion = engine, running, running, version
					m := h.manager()
					if err := m.StartUpgrade(); err != nil {
						t.Fatal(err)
					}
					h.wait(t)
					if st := m.Status(); !strings.Contains(st.Error, "в репозитории firc "+version+", панели нужен 2.0") {
						t.Fatalf("status = %+v", st)
					}
					if !slices.Equal(h.calls, []string{"fetch"}) || h.running != running || h.autostart != running ||
						h.engineName != engine || len(*hooks) != 0 {
						t.Fatalf("calls=%v running=%v autostart=%v engine=%s hooks=%v", h.calls, h.running, h.autostart, h.engineName, *hooks)
					}
					if _, err := os.Stat(h.newIPK()); !errors.Is(err, os.ErrNotExist) {
						t.Errorf("скачанный пакет остался: %v", err)
					}
				})
			}
		}
	}
}

func TestUpgrade_UnreadablePackageChangesNothing(t *testing.T) {
	h := newOpsHost(t, StateReady)
	h.engineName, h.running, h.autostart, h.pkg = "firc", true, true, []byte("не пакет")
	m := h.manager()
	if err := m.StartUpgrade(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if st := m.Status(); st.Error == "" || !slices.Equal(h.calls, []string{"fetch"}) {
		t.Fatalf("status = %+v calls = %v", st, h.calls)
	}
}

// opkg ответил успехом, а версия прежняя: работавший демон не останавливается,
// метка возвращается.
func TestUpgrade_OpkgDidNothingLeavesDaemonAlone(t *testing.T) {
	h, _ := unsupportedRunning(t, false)
	h.noop = true
	m := h.manager()
	if err := m.StartUpgrade(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if st := m.Status(); !strings.Contains(st.Error, "1.0") {
		t.Fatalf("status = %+v", st)
	}
	if slices.Contains(h.calls, "stop") || !h.running || !h.autostart {
		t.Fatalf("calls = %v running=%v autostart=%v", h.calls, h.running, h.autostart)
	}
}

// I-1, раунд 3: «Установить» поверх файлов прежнего рантайма недоступна —
// состояние legacy, их переводит переезд.
func TestInstall_RefusedOverLegacyFiles(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	writeFile(t, h.root, "/opt/etc/firc/awgm-ext.json", "{}")
	writeFile(t, h.root, "/opt/etc/firc/groups.yaml", legacyGroupsYAML)
	err := h.manager().StartInstall()
	var nr ErrNotReady
	if !errors.As(err, &nr) || nr.Info.State != StateLegacy {
		t.Fatalf("StartInstall = %v, want ErrNotReady legacy", err)
	}
	if len(h.calls) != 0 {
		t.Errorf("calls = %v", h.calls)
	}
}

// N-8, R3-6: нечитаемый tunnels.yaml без пакета держит только «Установить»;
// текст говорит, какой файл и что с ним сделать. opkg не зовётся.
func TestInstall_UnreadableTunnelsYAML(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	writeFile(t, h.root, "/opt/etc/firc/tunnels.yaml", "tunnels: [\n")
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	st := m.Status().Error
	for _, want := range []string{filepath.Join(h.root, "/opt/etc/firc/tunnels.yaml"), "исправьте", "удалите"} {
		if !strings.Contains(st, want) {
			t.Errorf("error = %q, нет %q", st, want)
		}
	}
	if slices.ContainsFunc(h.calls, func(c string) bool { return strings.HasPrefix(c, "install:") }) {
		t.Errorf("calls = %v", h.calls)
	}
}

// «Установить» никогда не ставит пакет поверх файлов, которые mt-c отвергнет:
// и после законченного переезда (признаки по файлам детектор уже не видит),
// например при восстановленном из бэкапа tunnels.yaml с configVersion.
func TestInstall_RefusedOverOldFormatAfterMigration(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.engine.det.SetMigrated(func() bool { return true })
	path := filepath.Join(h.root, "/opt/etc/firc/tunnels.yaml")
	writeFile(t, h.root, "/opt/etc/firc/tunnels.yaml", "configVersion: 1\ntunnels: []\n")
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	st := m.Status().Error
	for _, want := range []string{path, "удалите", "копии переезда"} {
		if !strings.Contains(st, want) {
			t.Errorf("error = %q, нет %q", st, want)
		}
	}
	if slices.ContainsFunc(h.calls, func(c string) bool { return strings.HasPrefix(c, "install:") }) {
		t.Errorf("calls = %v", h.calls)
	}
}

func TestUninstall_RefusedWhileEnabled(t *testing.T) {
	h := newOpsHost(t, StateReady)
	h.engineName = "firc"
	m := h.manager()
	err := m.StartUninstall()
	if !errors.Is(err, ErrFircActive) || err.Error() != "Сначала остановите AWGM Route." {
		t.Fatalf("err = %v", err)
	}
	if len(h.calls) != 0 || m.Status().Busy {
		t.Fatalf("calls = %v status = %+v", h.calls, m.Status())
	}
	// Лок отпущен: отказ не оставляет операцию висеть.
	unlock, ok := h.engine.TryLock()
	if !ok {
		t.Fatal("lock held after refusal")
	}
	unlock()
}

func TestUninstall_RefusedWhenEngineUnknown(t *testing.T) {
	h := newOpsHost(t, StateReady)
	h.engineErr = errors.New("settings unreadable")
	m := h.manager()
	if err := m.StartUninstall(); err == nil || !strings.Contains(err.Error(), "settings unreadable") {
		t.Fatalf("err = %v", err)
	}
	if len(h.calls) != 0 || m.Status().Busy {
		t.Fatalf("calls = %v status = %+v", h.calls, m.Status())
	}
}

func TestUninstall_KeepsConfigs(t *testing.T) {
	h := newOpsHost(t, StateReady)
	h.writeConf(t, mtcDefaultConf)
	m := h.manager()
	if err := m.StartUninstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if !slices.Equal(h.calls, []string{"remove:firc"}) {
		t.Fatalf("calls = %v", h.calls)
	}
	if got := readText(t, h.conf); got != mtcDefaultConf {
		t.Fatalf("conf changed")
	}
	if st := m.Status(); st.Error != "" || st.Progress != 1 {
		t.Fatalf("status = %+v", st)
	}
}

// R3-4: снятие пакета панелью сбрасывает переезд; не снялся — не сбрасывает.
func TestUninstall_ResetsMigration(t *testing.T) {
	for _, removed := range []bool{true, false} {
		h := newOpsHost(t, StateReady)
		if !removed {
			h.removeErr = errors.New("opkg remove: сбой")
		}
		m := h.manager()
		resets := 0
		m.SetMigrationHooks(func() bool { return false }, func() error { resets++; return nil })
		if err := m.StartUninstall(); err != nil {
			t.Fatal(err)
		}
		h.wait(t)
		if want := map[bool]int{true: 1, false: 0}[removed]; resets != want {
			t.Errorf("removed=%v: resets = %d, want %d", removed, resets, want)
		}
	}
}

// N4-2: переезд за точкой невозврата не закончен — пакет не снимается, opkg
// и сброс журнала не зовутся.
func TestUninstall_RefusedWhileMigrationUnfinished(t *testing.T) {
	h := newOpsHost(t, StateReady)
	m := h.manager()
	resets := 0
	m.SetMigrationHooks(func() bool { return true }, func() error { resets++; return nil })
	if err := m.StartUninstall(); !errors.Is(err, ErrMigrationUnfinished) {
		t.Fatalf("err = %v, want ErrMigrationUnfinished", err)
	}
	if len(h.calls) != 0 || resets != 0 || m.Status().Busy {
		t.Fatalf("calls = %v resets = %d status = %+v", h.calls, resets, m.Status())
	}
}

// Провал и отказ операции пакета — в журнал приложения, не только в
// status.op.error (приёмка #1381, наблюдение 2).
func TestOps_FailureAndRefusalLogged(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.installErr = errors.New("opkg install firc: сбой")
	m := h.manager()
	var logged []string
	m.SetWarn(func(action, msg string) { logged = append(logged, action+": "+msg) })
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if len(logged) != 1 || !strings.HasPrefix(logged[0], "install: ") || !strings.Contains(logged[0], "opkg install firc: сбой") {
		t.Fatalf("журнал после провала: %q", logged)
	}
	if err := m.StartUninstall(); err == nil {
		t.Fatal("снятие в absent без отказа")
	}
	if len(logged) != 2 || !strings.HasPrefix(logged[1], "uninstall: отказ: ") {
		t.Errorf("журнал после отказа: %q", logged)
	}
}

func TestOps_RefusedInWrongState(t *testing.T) {
	cases := []struct {
		state State
		op    func(*Manager) error
	}{
		{StateReady, (*Manager).StartInstall},
		{StateLegacy, (*Manager).StartInstall},
		{StateAbsent, (*Manager).StartUpgrade},
		{StateAbsent, (*Manager).StartUninstall},
		{StateLegacy, (*Manager).StartUninstall},
	}
	for _, c := range cases {
		h := newOpsHost(t, c.state)
		var nr ErrNotReady
		if err := c.op(h.manager()); !errors.As(err, &nr) {
			t.Errorf("%s: err = %v", c.state, err)
		}
		if len(h.calls) != 0 {
			t.Errorf("%s: calls = %v", c.state, h.calls)
		}
	}
}

func TestOps_SecondOpIsBusy(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.updateGate = make(chan struct{})
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	if st := m.Status(); !st.Busy || st.Action != "install" {
		t.Fatalf("status = %+v", st)
	}
	for _, op := range []func() error{m.StartInstall, m.StartUpgrade, m.StartUninstall} {
		if err := op(); !errors.Is(err, ErrBusy) {
			t.Fatalf("err = %v, want ErrBusy", err)
		}
	}
	if err := h.engine.Enable(context.Background()); !errors.Is(err, ErrBusy) {
		t.Fatalf("Enable err = %v, want ErrBusy", err)
	}
	close(h.updateGate)
	h.wait(t)
	if st := m.Status(); st.Busy || st.Action != "" {
		t.Fatalf("status after = %+v", st)
	}
}

func TestOps_OnFinishedCalledOnErrorToo(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.installErr = errors.New("boom")
	m := h.manager()
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if st := m.Status(); st.Busy || !strings.Contains(st.Error, "boom") {
		t.Fatalf("status = %+v", st)
	}
	// Следующая операция сбрасывает ошибку.
	h.installErr = nil
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if st := m.Status(); st.Error != "" {
		t.Fatalf("status = %+v", st)
	}
}

// Отказ без контрольной суммы панель переводит по коду; прочие идут текстом.
func TestUpgrade_NoChecksumHasCode(t *testing.T) {
	for _, c := range []struct {
		err  error
		code string
	}{
		{fmt.Errorf("firc: %w", opkg.ErrNoChecksum), `"errorCode":"UPDATE_NO_CHECKSUM"`},
		{errors.New("нет сети"), ""},
	} {
		h := newOpsHost(t, StateReady)
		h.fetchErr = c.err
		m := h.manager()
		if err := m.StartUpgrade(); err != nil {
			t.Fatal(err)
		}
		h.wait(t)
		body, _ := json.Marshal(m.Status())
		if !strings.Contains(string(body), c.err.Error()) || !strings.Contains(string(body), c.code) ||
			strings.Contains(string(body), "errorCode") != (c.code != "") {
			t.Errorf("%v: status = %s", c.err, body)
		}
	}
}

// fakeOpkgBin — opkg, который знает только download: кладёт файл в текущий
// каталог (так делает opkg download) либо, при fail, падает как Entware без этой команды.
func fakeOpkgBin(t *testing.T, fail bool) string {
	t.Helper()
	p := filepath.Join(t.TempDir(), "opkg")
	script := "#!/bin/sh\n[ \"$1\" = download ] || exit 9\n"
	if fail {
		script += "echo 'opkg: unknown sub-command download' >&2\nexit 1\n"
	} else {
		// Имя как у сборок CI Entware: в нём есть «_» и после версии.
		src := filepath.Join(t.TempDir(), "src.ipk")
		if err := os.WriteFile(src, ipkBytes(t, "Package: firc\nVersion: 0.9.0-1\nArchitecture: mipsel-3.4\n"), 0o644); err != nil {
			t.Fatal(err)
		}
		script += "cp " + src + " firc_0.9.0-1_entware_mipsel-3.4_kn.ipk\n"
	}
	if err := os.WriteFile(p, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return p
}

// ipkBytes — пакет opkg: tar.gz с control.tar.gz, в нём ./control.
func ipkBytes(t *testing.T, control string) []byte {
	t.Helper()
	tgz := func(name string, body []byte) []byte {
		var buf bytes.Buffer
		gz := gzip.NewWriter(&buf)
		tw := tar.NewWriter(gz)
		if err := tw.WriteHeader(&tar.Header{Name: name, Mode: 0o644, Size: int64(len(body))}); err != nil {
			t.Fatal(err)
		}
		if _, err := tw.Write(body); err != nil {
			t.Fatal(err)
		}
		if err := tw.Close(); err != nil {
			t.Fatal(err)
		}
		if err := gz.Close(); err != nil {
			t.Fatal(err)
		}
		return buf.Bytes()
	}
	return tgz("./control.tar.gz", tgz("./control", []byte(control)))
}

// Available — версия самой новой записи фида с Filename; запись установленного
// пакета (без Filename) не в счёт.
func TestOpkgAvailable(t *testing.T) {
	info := "Package: firc\nVersion: 0.8.6\nStatus: install user installed\n\n" +
		"Package: firc\nVersion: 0.8.7-1\nFilename: firc_0.8.7-1_mipsel-3.4.ipk\n\n" +
		"Package: firc\nVersion: 0.8.5\nFilename: firc_0.8.5_mipsel-3.4.ipk\n"
	var args []string
	run := func(_ context.Context, name string, a ...string) ([]byte, error) {
		args = append([]string{name}, a...)
		return []byte(info), nil
	}
	v, err := NewOpkg("", "/opt/bin/opkg", run).Available(context.Background(), "firc")
	if err != nil || v != "0.8.7-1" {
		t.Fatalf("Available = %q, %v", v, err)
	}
	if !slices.Equal(args, []string{"/opt/bin/opkg", "info", "firc"}) {
		t.Fatalf("args = %v", args)
	}
	run = func(context.Context, string, ...string) ([]byte, error) { return []byte(""), nil }
	if _, err := NewOpkg("", "/opt/bin/opkg", run).Available(context.Background(), "firc"); err == nil {
		t.Fatal("no record: want error")
	}
}

// Пакет без Version в control — ошибка, файл удаляется.
func TestOpkgDownload_PrimaryNoVersion(t *testing.T) {
	src := filepath.Join(t.TempDir(), "src.ipk")
	if err := os.WriteFile(src, ipkBytes(t, "Package: firc\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	bin := filepath.Join(t.TempDir(), "opkg")
	if err := os.WriteFile(bin, []byte("#!/bin/sh\ncp "+src+" firc_1_all.ipk\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	if _, _, err := NewOpkg(t.TempDir(), bin, nil).Download(context.Background(), "firc", dir); err == nil {
		t.Fatal("want error")
	}
	if _, err := os.Stat(filepath.Join(dir, "firc_1_all.ipk")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("file kept: %v", err)
	}
}

func TestOpkgDownload_Primary(t *testing.T) {
	dir := t.TempDir()
	o := NewOpkg(t.TempDir(), fakeOpkgBin(t, false), func(context.Context, string, ...string) ([]byte, error) {
		t.Fatal("fallback used")
		return nil, nil
	})
	path, version, err := o.Download(context.Background(), "firc", dir)
	if err != nil || path != filepath.Join(dir, "firc_0.9.0-1_entware_mipsel-3.4_kn.ipk") || version != "0.9.0-1" {
		t.Fatalf("Download = %q %q %v", path, version, err)
	}
}

func TestOpkgDownload_FallbackByFilename(t *testing.T) {
	root := t.TempDir()
	writeFile(t, root, "opt/etc/opkg.conf", "src/gz entware http://bin.entware.net/mipselsf-k3.4\ndest root /\n")
	writeFile(t, root, "opt/etc/opkg/awg_manager.conf", "src/gz hoaxisr http://repo.hoaxisr.ru/mipsel-k3.4\n")
	dir := t.TempDir()
	bin := fakeOpkgBin(t, true)
	var calls []string
	run := func(_ context.Context, name string, args ...string) ([]byte, error) {
		calls = append(calls, name+" "+strings.Join(args, " "))
		switch {
		case name == bin && slices.Equal(args, []string{"info", "firc"}):
			return []byte("Package: firc\nVersion: 0.8.9-1\nFilename: firc_0.8.9-1_mipsel-3.4.ipk\n\n" +
				"Package: firc\nVersion: 0.9.0-1\nFilename: firc_0.9.0-1_mipsel-3.4.ipk\n" +
				"Size: 3\nSHA256sum: " + sumOf("ipk") + "\n"), nil
		case name == "wget" && strings.HasPrefix(args[len(args)-1], "http://repo.hoaxisr.ru/"):
			return nil, os.WriteFile(args[2], []byte("ipk"), 0o644)
		case name == "wget":
			// Другой файл под тем же именем: сумма не сойдётся.
			return nil, os.WriteFile(args[2], []byte("xyz"), 0o644)
		}
		t.Fatalf("unexpected %s %v", name, args)
		return nil, nil
	}
	path, version, err := NewOpkg(root, bin, run).Download(context.Background(), "firc", dir)
	if err != nil || path != filepath.Join(dir, "firc_0.9.0-1_mipsel-3.4.ipk") || version != "0.9.0-1" {
		t.Fatalf("Download = %q %q %v (calls %v)", path, version, err, calls)
	}
	want := []string{
		bin + " info firc",
		"wget -q -O " + path + " http://bin.entware.net/mipselsf-k3.4/firc_0.9.0-1_mipsel-3.4.ipk",
		"wget -q -O " + path + " http://repo.hoaxisr.ru/mipsel-k3.4/firc_0.9.0-1_mipsel-3.4.ipk",
	}
	if !slices.Equal(calls, want) {
		t.Fatalf("calls = %q", calls)
	}
}

func sumOf(s string) string {
	h := sha256.Sum256([]byte(s))
	return hex.EncodeToString(h[:])
}

// Файл без суммы в записи или с несошедшейся суммой не принимается и не остаётся в dir.
func TestOpkgDownload_FallbackChecksSum(t *testing.T) {
	for name, extra := range map[string]string{
		"no sum":     "Size: 3\n",
		"wrong sum":  "Size: 3\nSHA256sum: " + sumOf("other") + "\n",
		"wrong size": "Size: 4\nSHA256sum: " + sumOf("ipk") + "\n",
	} {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			writeFile(t, root, "opt/etc/opkg.conf", "src/gz a http://a.invalid\nsrc/gz b http://b.invalid\n")
			dir := t.TempDir()
			wgets := 0
			run := func(_ context.Context, name string, args ...string) ([]byte, error) {
				if name == "wget" {
					wgets++
					return nil, os.WriteFile(args[2], []byte("ipk"), 0o644)
				}
				return []byte("Package: firc\nVersion: 1\nFilename: firc_1_all.ipk\n" + extra), nil
			}
			if _, _, err := NewOpkg(root, fakeOpkgBin(t, true), run).Download(context.Background(), "firc", dir); err == nil {
				t.Fatal("want error")
			}
			if ents, _ := os.ReadDir(dir); len(ents) != 0 {
				t.Fatalf("left in dir: %v", ents)
			}
			want := 2 // каждый фид
			if name == "no sum" {
				want = 0 // сверять не с чем — не качаем
			}
			if wgets != want {
				t.Fatalf("wgets = %d, want %d", wgets, want)
			}
		})
	}
}

// Пакета нет ни в одном фиде (opkg info пуст) — ошибка так и говорит.
func TestOpkgDownload_NotInFeeds(t *testing.T) {
	run := func(context.Context, string, ...string) ([]byte, error) { return nil, nil }
	_, _, err := NewOpkg(t.TempDir(), fakeOpkgBin(t, true), run).Download(context.Background(), "firc", t.TempDir())
	if err == nil || !strings.Contains(err.Error(), "в фидах opkg нет пакета firc") {
		t.Fatalf("err=%v", err)
	}
}

func TestOpkgDownload_FallbackRejectsPathInFilename(t *testing.T) {
	root := t.TempDir()
	writeFile(t, root, "opt/etc/opkg.conf", "src/gz x http://example.invalid\n")
	run := func(_ context.Context, name string, args ...string) ([]byte, error) {
		if name == "wget" {
			t.Fatal("wget called")
		}
		return []byte("Package: firc\nVersion: 1\nFilename: ../../etc/firc_1_all.ipk\n"), nil
	}
	if _, _, err := NewOpkg(root, fakeOpkgBin(t, true), run).Download(context.Background(), "firc", t.TempDir()); err == nil {
		t.Fatal("want error")
	}
}

// Ход операции уходит подсказкой не чаще раза в секунду, кроме шага ≥10%.
func TestManager_ProgressPublishThrottled(t *testing.T) {
	m := NewManager(nil, nil, nil, nil, "", nil, nil, nil)
	now := time.Unix(1000, 0)
	m.now = func() time.Time { return now }
	var pubs []float64
	m.SetOnProgress(func() { pubs = append(pubs, m.Status().Progress) })
	step := func(d time.Duration, p float64) {
		now = now.Add(d)
		m.setProgress(p)
	}
	step(0, 0.1)                     // шаг 10% от нуля
	step(100*time.Millisecond, 0.15) // мелко и рано
	step(100*time.Millisecond, 0.17) // мелко и рано
	step(time.Second, 0.18)          // мелко, но прошла секунда
	step(10*time.Millisecond, 0.5)   // рано, но крупный шаг
	want := []float64{0.1, 0.18, 0.5}
	if fmt.Sprint(pubs) != fmt.Sprint(want) {
		t.Fatalf("подсказки на %v, want %v", pubs, want)
	}
}
