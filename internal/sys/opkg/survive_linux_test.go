//go:build linux

package opkg

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/testutil"
)

// panelOp — операция, которую тестовый бинарь, запущенный как панель,
// выполняет вместо тестов (TestPanelProcess).
const panelOp = "AWGM_TEST_PANEL_OP"

var panelOps = map[string]func(bin string){
	"Install":        func(bin string) { _, _ = Install(context.Background(), bin, "x") },
	"Remove":         func(bin string) { _, _ = Remove(context.Background(), bin, "x") },
	"Client upgrade": func(bin string) { _, _ = (&Client{Bin: bin}).Upgrade() },
}

func TestPanelProcess(t *testing.T) {
	op := panelOps[os.Getenv(panelOp)]
	if op == nil {
		t.Skip("только дочерним процессом TestOpkgOutlivesPanel")
	}
	op(os.Getenv("AWGM_TEST_OPKG"))
}

// Панель убита посреди opkg: дальше opkg печатает в оба вывода и всё равно
// записывает базу.
func TestOpkgOutlivesPanel(t *testing.T) {
	for name := range panelOps {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			bin := filepath.Join(dir, "opkg")
			script := "#!/bin/sh\ncd " + dir + "\necho start; : > ready\n" +
				"while [ ! -e go ]; do [ -d " + dir + " ] || exit; sleep 0.05; done\n" +
				"echo Configuring x.\necho warning >&2\necho saved > status\n"
			if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
				t.Fatal(err)
			}
			panel := exec.Command(os.Args[0], "-test.run=^TestPanelProcess$")
			panel.Env = append(os.Environ(), panelOp+"="+name, "AWGM_TEST_OPKG="+bin)
			if err := panel.Start(); err != nil {
				t.Fatal(err)
			}
			exists := func(name string) func() bool {
				return func() bool { _, err := os.Stat(filepath.Join(dir, name)); return err == nil }
			}
			testutil.WaitFor(t, exists("ready"), "opkg не запустился")
			_ = panel.Process.Kill()
			_ = panel.Wait() // после него труб панели уже нет
			if err := os.WriteFile(filepath.Join(dir, "go"), nil, 0o644); err != nil {
				t.Fatal(err)
			}
			testutil.WaitFor(t, exists("status"), "opkg оборвался вместе с панелью, база не записана")
		})
	}
}

// Вывод обоих потоков доходит до панели, файлы вывода имени не имеют. Чтения
// остаются на трубах.
func TestOpkgOutputFiles(t *testing.T) {
	bin := filepath.Join(t.TempDir(), "opkg")
	script := "#!/bin/sh\nreadlink /proc/$$/fd/1\necho err: `readlink /proc/$$/fd/2` >&2\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	for cmd, file := range map[string]bool{"install": true, "remove": true, "upgrade": true, "list": false, "download": false} {
		res, err := runOpkg(context.Background(), bin, "", installTimeout, []string{cmd})
		if err != nil {
			t.Fatal(err)
		}
		for _, s := range []string{res.Stdout, res.Stderr} {
			s = strings.TrimSpace(s)
			ok := strings.Contains(s, "pipe:")
			if file {
				ok = strings.Contains(s, "/tmp/awgm-exec-") && strings.HasSuffix(s, " (deleted)")
			}
			if !ok {
				t.Errorf("%s: вывод в %q, в файл: %v", cmd, s, file)
			}
		}
		if !strings.HasPrefix(res.Stderr, "err: ") || strings.HasPrefix(res.Stdout, "err: ") {
			t.Errorf("%s: потоки перепутаны: %q, %q", cmd, res.Stdout, res.Stderr)
		}
	}
}
