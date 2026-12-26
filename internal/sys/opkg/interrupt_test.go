package opkg

import (
	"context"
	"errors"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/exec"
	"github.com/hoaxisr/awg-manager/internal/testutil"
)

// Прерванные установка, удаление и обновление успевают записать базу; чтения
// и загрузка снимаются сразу.
func TestInterruptedChangesWriteStatus(t *testing.T) {
	// Прогон из фона оболочки наследует игнорирование SIGINT, а sh такой сигнал
	// перехватить не может. Notify возвращает потомкам действие по умолчанию.
	sig := make(chan os.Signal, 1)
	signal.Notify(sig, syscall.SIGINT)
	defer signal.Stop(sig)

	for _, tc := range []struct {
		name  string
		call  func(ctx context.Context, bin, dir string)
		saved bool
	}{
		{"Install", func(ctx context.Context, bin, _ string) { _, _ = Install(ctx, bin, "--force-reinstall", "ip-full") }, true},
		{"InstallFresh", func(ctx context.Context, bin, _ string) { _, _ = InstallFresh(ctx, bin, "ttyd") }, true},
		{"Remove", func(ctx context.Context, bin, _ string) { _, _ = Remove(ctx, bin, "firc") }, true},
		{"Client install", func(ctx context.Context, bin, _ string) { _, _, _ = (&Client{Bin: bin}).run(ctx, "install", "x") }, true},
		{"Client remove", func(ctx context.Context, bin, _ string) { _, _, _ = (&Client{Bin: bin}).run(ctx, "remove", "x") }, true},
		{"Client upgrade", func(ctx context.Context, bin, _ string) { _, _, _ = (&Client{Bin: bin}).run(ctx, "upgrade") }, true},
		{"Client list-installed", func(ctx context.Context, bin, _ string) { _, _, _ = (&Client{Bin: bin}).run(ctx, "list-installed") }, false},
		{"Download", func(ctx context.Context, bin, dir string) { _, _ = Download(ctx, bin, "firc", dir) }, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			ready, status := filepath.Join(dir, "ready"), filepath.Join(dir, "status")
			bin := filepath.Join(dir, "opkg")
			script := "#!/bin/sh\n[ \"$1\" = update ] && exit 0\n" +
				"trap 'echo saved > " + status + "; exit 130' INT\n: > " + ready + "\nwhile :; do sleep 0.05; done\n"
			if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			done := make(chan struct{})
			go func() { defer close(done); tc.call(ctx, bin, t.TempDir()) }()
			testutil.WaitFor(t, func() bool { _, err := os.Stat(ready); return err == nil }, "opkg не запустился")
			cancel()
			select {
			case <-done:
			case <-time.After(30 * time.Second):
				t.Fatal("opkg не снят")
			}
			if _, err := os.Stat(status); (err == nil) != tc.saved {
				t.Fatalf("база записана: %v, want %v", err == nil, tc.saved)
			}
		})
	}
}

// Пять минут — только у команд, меняющих пакеты: остальные держат замок
// клиента, и за ними ждут и чтения, и установка.
func TestClientTimeouts(t *testing.T) {
	for cmd, want := range map[string]time.Duration{
		"install": 5 * time.Minute, "remove": 5 * time.Minute, "upgrade": 5 * time.Minute,
		"update":         time.Minute,
		"list-installed": 30 * time.Second, "list-upgradable": 30 * time.Second,
		"list": 30 * time.Second, "find": 30 * time.Second,
	} {
		if got := clientTimeout(cmd); got != want {
			t.Errorf("%s: срок %s, want %s", cmd, got, want)
		}
	}
}

// Зависшее чтение снимается по общему сроку коротких команд и отпускает замок.
func TestClientReadTimesOut(t *testing.T) {
	old := exec.DefaultTimeout
	exec.DefaultTimeout = 50 * time.Millisecond
	defer func() { exec.DefaultTimeout = old }()

	bin := filepath.Join(t.TempDir(), "opkg")
	if err := os.WriteFile(bin, []byte("#!/bin/sh\nexec sleep 60\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := (&Client{Bin: bin}).ListUpgradable(); !errors.Is(err, exec.ErrTimeout) {
		t.Fatalf("err = %v, want ErrTimeout", err)
	}
}

// Срок команд клиента — свой, а не общий срок коротких команд.
func TestClientOutlivesDefaultTimeout(t *testing.T) {
	old := exec.DefaultTimeout
	exec.DefaultTimeout = 50 * time.Millisecond
	defer func() { exec.DefaultTimeout = old }()

	bin := filepath.Join(t.TempDir(), "opkg")
	if err := os.WriteFile(bin, []byte("#!/bin/sh\nsleep 0.3\necho Configuring firc.\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	out, err := (&Client{Bin: bin}).Install([]string{"firc"})
	if err != nil || !strings.Contains(out, "Configuring firc") {
		t.Fatalf("out=%q err=%v", out, err)
	}
}
