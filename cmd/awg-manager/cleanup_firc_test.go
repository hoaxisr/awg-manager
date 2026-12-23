package main

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// cleanupFircd — демон для уборки: пишет вызовы и состояние веб-интерфейса в
// firc.conf на момент каждого. Start снимает метку, как настоящий.
type cleanupFircd struct {
	conf      string
	mu        sync.Mutex
	running   bool
	autostart bool
	calls     []string
	fail      map[string]error // сбой метода по имени: Stop, Start, SetAutostart
}

func (d *cleanupFircd) rec(name string) {
	en, _, err := fircpkg.WebUIEnabled(d.conf)
	if err != nil {
		name += ":conf-err"
	} else if en {
		name += ":web-on"
	} else {
		name += ":web-off"
	}
	d.calls = append(d.calls, name)
}

func (d *cleanupFircd) Start(context.Context) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.rec("Start")
	// Как настоящий: при сбое метка, если была, возвращается — состояние то же.
	if err := d.fail["Start"]; err != nil {
		return err
	}
	d.running, d.autostart = true, true
	return nil
}
func (d *cleanupFircd) Stop(context.Context) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.rec("Stop")
	if err := d.fail["Stop"]; err != nil {
		return err
	}
	d.running = false
	return nil
}
func (d *cleanupFircd) Running(context.Context) bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.running
}
func (d *cleanupFircd) SetAutostart(on bool) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	if err := d.fail["SetAutostart"]; err != nil {
		return err
	}
	d.autostart = on
	return nil
}
func (d *cleanupFircd) Autostart() bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.autostart
}

// noCmd — роутер без следов: каждая команда отвечает пусто.
func noCmd(context.Context, string, ...string) ([]byte, error) { return nil, nil }

type cleanupCase struct {
	installed, running, disabled, offByPanel, webOn bool
}

// cleanupEnv — корень с пакетом firc (если installed) и firc.conf на порту 999.
func cleanupEnv(t *testing.T, c cleanupCase) (fircCleanup, *cleanupFircd) {
	t.Helper()
	root := t.TempDir()
	if c.installed {
		writeFircState(t, root, fircpkg.StateReady)
	}
	conf := filepath.Join(root, fircConfPath)
	if err := os.MkdirAll(filepath.Dir(conf), 0o755); err != nil {
		t.Fatal(err)
	}
	en := "false"
	if c.webOn {
		en = "true"
	}
	if err := os.WriteFile(conf, []byte("app:\n  httpWeb:\n    enabled: "+en+"\n    host:\n      port: 999\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	settings := storage.NewSettingsStore(t.TempDir())
	if err := settings.Update(func(s *storage.Settings) error {
		s.FircWebUIOffByPanel = c.offByPanel
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	d := &cleanupFircd{conf: conf, running: c.running, autostart: !c.disabled}
	return fircCleanup{
		root:     root,
		run:      noCmd,
		daemon:   d,
		settings: settings,
		note:     filepath.Join(t.TempDir(), "awg-manager-firc.note"),
	}, d
}

func readNote(t *testing.T, path string) []string {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return strings.Split(strings.TrimRight(string(b), "\n"), "\n")
}

// Удаление панели снимает следы прежнего рантайма той же функцией уборки, и
// без пакета firc тоже; без пакета файла строк нет и демон не трогается.
func TestCleanup_SweepsLegacy(t *testing.T) {
	c, d := cleanupEnv(t, cleanupCase{webOn: true})
	hook := filepath.Join(c.root, "/opt/etc/ndm/netfilter.d/66-awgm-firc-ext.sh")
	if err := os.MkdirAll(filepath.Dir(hook), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(hook, nil, 0o755); err != nil {
		t.Fatal(err)
	}
	var mu sync.Mutex
	var cmds []string
	c.run = func(_ context.Context, name string, args ...string) ([]byte, error) {
		mu.Lock()
		cmds = append(cmds, name+" "+strings.Join(args, " "))
		mu.Unlock()
		if name == "iptables" && slices.Equal(args, []string{"-w", "-t", "nat", "-S"}) {
			return []byte("-N FEXT_DNS\n"), nil
		}
		return nil, nil
	}
	if err := c.do(context.Background()); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(hook); !os.IsNotExist(err) {
		t.Errorf("хук прежнего рантайма на месте: %v", err)
	}
	if !slices.Contains(cmds, "iptables -w -t nat -X FEXT_DNS") {
		t.Errorf("цепочка FEXT_DNS не снята: %v", cmds)
	}
	if _, err := os.Stat(c.note); !os.IsNotExist(err) {
		t.Errorf("без пакета firc файл строк создан: %v", err)
	}
	if len(d.calls) != 0 {
		t.Errorf("без пакета firc демон тронут: %v", d.calls)
	}
}

// Признак неснятого конфликта — наш файл в каталоге пакета: уходит с панелью,
// и без пакета firc тоже.
func TestCleanup_RemovesConflictMark(t *testing.T) {
	for _, installed := range []bool{false, true} {
		c, _ := cleanupEnv(t, cleanupCase{installed: installed})
		mark := filepath.Join(c.root, fircpkg.ConflictMarkPath)
		if err := os.WriteFile(mark, nil, 0o644); err != nil {
			t.Fatal(err)
		}
		if err := c.do(context.Background()); err != nil {
			t.Fatal(err)
		}
		if _, err := os.Stat(mark); !os.IsNotExist(err) {
			t.Errorf("installed=%v: признак конфликта остался: %v", installed, err)
		}
	}
}

// Веб-интерфейс включается обратно, только если его выключила панель: стоп →
// правка → запуск, если работал. Отметка после этого снимается.
func TestCleanup_ReenablesWebUIOnlyIfPanelTurnedItOff(t *testing.T) {
	web := "  Its web interface is enabled again on port 999."
	for _, tc := range []struct {
		name    string
		c       cleanupCase
		calls   []string
		webOn   bool
		lineWeb bool
	}{
		{"panel-off-running", cleanupCase{installed: true, running: true, offByPanel: true}, []string{"Stop:web-off", "Start:web-on"}, true, true},
		{"panel-off-stopped", cleanupCase{installed: true, offByPanel: true}, nil, true, true},
		{"user-off", cleanupCase{installed: true, running: true}, nil, false, false},
		{"already-on", cleanupCase{installed: true, running: true, webOn: true}, nil, true, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			c, d := cleanupEnv(t, tc.c)
			if err := c.do(context.Background()); err != nil {
				t.Fatal(err)
			}
			if !slices.Equal(d.calls, tc.calls) {
				t.Errorf("демон %v, want %v", d.calls, tc.calls)
			}
			if en, _, err := fircpkg.WebUIEnabled(filepath.Join(c.root, fircConfPath)); err != nil || en != tc.webOn {
				t.Errorf("веб-интерфейс %v (%v), want %v", en, err, tc.webOn)
			}
			if got := slices.Contains(readNote(t, c.note), web); got != tc.lineWeb {
				t.Errorf("строка о веб-интерфейсе %v, want %v: %q", got, tc.lineWeb, readNote(t, c.note))
			}
			if s, err := c.settings.Get(); err != nil || s.FircWebUIOffByPanel {
				t.Errorf("отметка панели осталась: %+v (%v)", s, err)
			}
		})
	}
}

// Метку «выключено» удаление панели не трогает — и когда запуск после правки
// её снял (Start снимает метку).
func TestCleanup_LeavesDisabledFlag(t *testing.T) {
	for _, running := range []bool{false, true} {
		c, d := cleanupEnv(t, cleanupCase{installed: true, running: running, disabled: true, offByPanel: true})
		if err := c.do(context.Background()); err != nil {
			t.Fatal(err)
		}
		if d.Autostart() {
			t.Errorf("running=%v: метка «выключено» снята", running)
		}
		want := []string{
			"  firc (AWGM Route) is left installed, disabled.",
			"  Remove it:  opkg remove firc",
			"  Its web interface is enabled again on port 999.",
			"  Start it:   rm /opt/etc/firc/disabled && /opt/etc/init.d/S99firc start",
		}
		if got := readNote(t, c.note); !slices.Equal(got, want) {
			t.Errorf("running=%v: строки %q", running, got)
		}
	}
}

// Удаление панели переезд не продолжает: незапущенный демон не запускается,
// а уборка не собирает переезд.
func TestCleanup_DoesNotResumeMigration(t *testing.T) {
	c, d := cleanupEnv(t, cleanupCase{installed: true, webOn: true})
	if err := c.do(context.Background()); err != nil {
		t.Fatal(err)
	}
	if len(d.calls) != 0 || d.running {
		t.Errorf("демон тронут: %v", d.calls)
	}
	src, err := os.ReadFile("cleanup.go")
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range []string{"fircmigrate.NewRunner", "fircmigrate.NewAuto", "NewOSSteps", ".Retry(", ".Loop("} {
		if strings.Contains(string(src), s) {
			t.Errorf("cleanup.go собирает переезд: %s", s)
		}
	}
	// Уборка заведена в runCleanup.
	body := string(src)
	start := strings.Index(body, "func runCleanup(")
	if start < 0 || !strings.Contains(body[start:], "fircCleanup{") {
		t.Error("runCleanup не зовёт уборку firc")
	}
}

func TestRemovalNote(t *testing.T) {
	running := []string{
		"  firc (AWGM Route) is left installed and keeps routing.",
		"  Remove it:  opkg remove firc",
	}
	web := "  Its web interface is enabled again on port 1234."
	disabled := []string{
		"  firc (AWGM Route) is left installed, disabled.",
		"  Remove it:  opkg remove firc",
	}
	start := "  Start it:   rm /opt/etc/firc/disabled && /opt/etc/init.d/S99firc start"
	stopped := []string{
		"  firc (AWGM Route) is left installed, stopped.",
		"  Remove it:  opkg remove firc",
	}
	startStopped := "  Start it:   /opt/etc/init.d/S99firc start"
	for _, tc := range []struct {
		name                        string
		disabled, stopped, webAgain bool
		want                        []string
	}{
		{"running", false, false, false, running},
		{"running+web", false, false, true, append(slices.Clone(running), web)},
		{"disabled", true, false, false, append(slices.Clone(disabled), start)},
		{"disabled+web", true, false, true, append(slices.Clone(disabled), web, start)},
		{"stopped", false, true, false, append(slices.Clone(stopped), startStopped)},
		{"stopped+web", false, true, true, append(slices.Clone(stopped), web, startStopped)},
		{"disabled-wins-over-stopped", true, true, false, append(slices.Clone(disabled), start)},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got := fircRemovalNote(tc.disabled, tc.stopped, tc.webAgain, 1234); !slices.Equal(got, tc.want) {
				t.Errorf("got %q\nwant %q", got, tc.want)
			}
		})
	}
}

// Сбои при включении веб-интерфейса обратно.
func TestCleanup_ReenableWebUIFailures(t *testing.T) {
	web := "  Its web interface is enabled again on port 999."
	offByPanel := func(t *testing.T, c fircCleanup) bool {
		t.Helper()
		s, err := c.settings.Get()
		if err != nil {
			t.Fatal(err)
		}
		return s.FircWebUIOffByPanel
	}
	webOn := func(t *testing.T, c fircCleanup) bool {
		t.Helper()
		en, _, err := fircpkg.WebUIEnabled(filepath.Join(c.root, fircConfPath))
		return err == nil && en
	}

	// Остановить не вышло — работающий демон перепишет firc.conf: правки нет.
	t.Run("stop-failed", func(t *testing.T) {
		c, d := cleanupEnv(t, cleanupCase{installed: true, running: true, offByPanel: true})
		d.fail = map[string]error{"Stop": errors.New("stop")}
		if err := c.do(context.Background()); err == nil {
			t.Error("сбой Stop не вернулся")
		}
		if !slices.Equal(d.calls, []string{"Stop:web-off"}) {
			t.Errorf("демон %v", d.calls)
		}
		if webOn(t, c) || !offByPanel(t, c) {
			t.Error("firc.conf исправлен или отметка снята при живом демоне")
		}
		note := readNote(t, c.note)
		if slices.Contains(note, web) || note[0] != "  firc (AWGM Route) is left installed and keeps routing." {
			t.Errorf("строки %q", note)
		}
	})

	// Выключенный демон, запуск после правки упал: метка на месте.
	t.Run("start-failed-disabled", func(t *testing.T) {
		c, d := cleanupEnv(t, cleanupCase{installed: true, running: true, disabled: true, offByPanel: true})
		d.fail = map[string]error{"Start": errors.New("start")}
		if err := c.do(context.Background()); err == nil {
			t.Error("сбой Start не вернулся")
		}
		if d.Autostart() {
			t.Error("метка «выключено» снята")
		}
		if note := readNote(t, c.note); note[0] != "  firc (AWGM Route) is left installed, disabled." {
			t.Errorf("строки %q", note)
		}
	})

	// Правка firc.conf упала: работавший демон всё равно запускается, отметка
	// остаётся, строки о веб-интерфейсе нет.
	t.Run("edit-failed", func(t *testing.T) {
		c, d := cleanupEnv(t, cleanupCase{installed: true, running: true, offByPanel: true})
		if err := os.WriteFile(filepath.Join(c.root, fircConfPath), []byte("app: [\n"), 0o644); err != nil {
			t.Fatal(err)
		}
		if err := c.do(context.Background()); err == nil {
			t.Error("сбой правки не вернулся")
		}
		if !slices.Equal(d.calls, []string{"Stop:conf-err", "Start:conf-err"}) {
			t.Errorf("демон %v", d.calls)
		}
		if !offByPanel(t, c) {
			t.Error("отметка снята без правки")
		}
		if note := readNote(t, c.note); slices.Contains(note, web) {
			t.Errorf("строка о веб-интерфейсе без правки: %q", note)
		}
	})
}

// firc.conf исправлен, а settings.json не записан: это ошибка, но строка о
// веб-интерфейсе печатается — он включён.
func TestCleanup_SettingsWriteFailedStillReportsWeb(t *testing.T) {
	if os.Geteuid() == 0 {
		t.Skip("сбой записи держится на правах каталога, root их обходит")
	}
	c, _ := cleanupEnv(t, cleanupCase{installed: true, offByPanel: true})
	dir := t.TempDir()
	c.settings = storage.NewSettingsStore(dir)
	if err := c.settings.Update(func(s *storage.Settings) error {
		s.FircWebUIOffByPanel = true
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(dir, 0o500); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.Chmod(dir, 0o700) })
	if err := c.do(context.Background()); err == nil {
		t.Error("сбой записи settings.json не вернулся")
	}
	if note := readNote(t, c.note); !slices.Contains(note, "  Its web interface is enabled again on port 999.") {
		t.Errorf("строки о веб-интерфейсе нет: %q", note)
	}
}

// Работавший демон после правки не поднялся: рамка не обещает маршрутизацию.
func TestCleanup_StartFailedNoteSaysStopped(t *testing.T) {
	c, d := cleanupEnv(t, cleanupCase{installed: true, running: true, offByPanel: true})
	d.fail = map[string]error{"Start": errors.New("start")}
	if err := c.do(context.Background()); err == nil {
		t.Error("сбой Start не вернулся")
	}
	want := []string{
		"  firc (AWGM Route) is left installed, stopped.",
		"  Remove it:  opkg remove firc",
		"  Its web interface is enabled again on port 999.",
		"  Start it:   /opt/etc/init.d/S99firc start",
	}
	if got := readNote(t, c.note); !slices.Equal(got, want) {
		t.Errorf("строки %q", got)
	}
}

// Демон без метки упал сам ещё до удаления: рамка не обещает маршрутизацию.
func TestCleanup_DeadBeforeRemovalNoteSaysStopped(t *testing.T) {
	c, d := cleanupEnv(t, cleanupCase{installed: true, webOn: true})
	if err := c.do(context.Background()); err != nil {
		t.Fatal(err)
	}
	if len(d.calls) != 0 {
		t.Errorf("демон тронут: %v", d.calls)
	}
	want := []string{
		"  firc (AWGM Route) is left installed, stopped.",
		"  Remove it:  opkg remove firc",
		"  Start it:   /opt/etc/init.d/S99firc start",
	}
	if got := readNote(t, c.note); !slices.Equal(got, want) {
		t.Errorf("строки %q", got)
	}
}
