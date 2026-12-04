package main

import (
	"context"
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
	d.running, d.autostart = true, true
	return nil
}
func (d *cleanupFircd) Stop(context.Context) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.rec("Stop")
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
	for _, tc := range []struct {
		name                          string
		installed, disabled, webAgain bool
		want                          []string
	}{
		{"running", true, false, false, running},
		{"running+web", true, false, true, append(slices.Clone(running), web)},
		{"disabled", true, true, false, append(slices.Clone(disabled), start)},
		{"disabled+web", true, true, true, append(slices.Clone(disabled), web, start)},
		{"no-package", false, false, true, nil},
		{"no-package-disabled", false, true, false, nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got := fircRemovalNote(tc.installed, tc.disabled, tc.webAgain, 1234); !slices.Equal(got, tc.want) {
				t.Errorf("got %q\nwant %q", got, tc.want)
			}
		})
	}
}
