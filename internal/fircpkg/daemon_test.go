package fircpkg

import (
	"context"
	"errors"
	"net"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func newTestDaemon(t *testing.T, root string, run Runner, flag string) *initDaemon {
	t.Helper()
	d := NewInitDaemon(root, run, func() string { return flag }).(*initDaemon)
	d.readyTimeout = 300 * time.Millisecond
	d.poll = 10 * time.Millisecond
	return d
}

func noRun(t *testing.T) Runner {
	return func(_ context.Context, name string, args ...string) ([]byte, error) {
		t.Errorf("unexpected run %s %v", name, args)
		return nil, nil
	}
}

func exists(t *testing.T, p string) bool {
	t.Helper()
	_, err := os.Lstat(p)
	if err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	return err == nil
}

func touch(t *testing.T, p string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, nil, 0o644); err != nil {
		t.Fatal(err)
	}
}

// listen поднимает сокет демона под root; закрывается в конце теста.
func listen(t *testing.T, root string) net.Listener {
	t.Helper()
	p := filepath.Join(root, SocketPath)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	l, err := net.Listen("unix", p)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { l.Close() })
	return l
}

func TestInitDaemon_AutostartIsFlagFile(t *testing.T) {
	root := t.TempDir()
	d := newTestDaemon(t, root, noRun(t), FlagPath)
	if !d.Autostart() {
		t.Error("Autostart() = false without flag")
	}
	touch(t, filepath.Join(root, FlagPath))
	if d.Autostart() {
		t.Error("Autostart() = true with flag")
	}
}

func TestInitDaemon_SetAutostartCreatesDirAndIsAtomic(t *testing.T) {
	root := t.TempDir()
	d := newTestDaemon(t, root, noRun(t), FlagPath)
	if err := d.SetAutostart(false); err != nil {
		t.Fatalf("SetAutostart(false): %v", err)
	}
	flag := filepath.Join(root, FlagPath)
	fi, err := os.Lstat(flag)
	if err != nil || !fi.Mode().IsRegular() || fi.Size() != 0 {
		t.Fatalf("flag = %v, %v; want empty regular file", fi, err)
	}
	entries, err := os.ReadDir(filepath.Dir(flag))
	if err != nil || len(entries) != 1 {
		t.Fatalf("dir entries = %v, %v; want only the flag (no temp files)", entries, err)
	}
	if d.Autostart() {
		t.Error("Autostart() = true after SetAutostart(false)")
	}
	for range 2 { // повтор — не ошибка
		if err := d.SetAutostart(true); err != nil {
			t.Fatalf("SetAutostart(true): %v", err)
		}
	}
	if exists(t, flag) || !d.Autostart() {
		t.Error("flag left after SetAutostart(true)")
	}
}

func TestInitDaemon_StartRemovesFlagFirstAndRestoresOnFailure(t *testing.T) {
	boom := errors.New("boom")
	cases := []struct {
		name    string
		runErr  error
		ready   bool
		wantErr bool
	}{
		{"ok", nil, true, false},
		{"script fails", boom, false, true},
		{"never ready", nil, false, true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			root := t.TempDir()
			flag := filepath.Join(root, FlagPath)
			touch(t, flag)
			var flagAtStart bool
			var ran []string
			run := func(_ context.Context, name string, args ...string) ([]byte, error) {
				ran = append(ran, name+" "+args[0])
				flagAtStart = exists(t, flag)
				if tc.ready {
					listen(t, root)
				}
				return []byte("out"), tc.runErr
			}
			d := newTestDaemon(t, root, run, FlagPath)
			err := d.Start(context.Background())
			if (err != nil) != tc.wantErr {
				t.Fatalf("Start err = %v, wantErr %v", err, tc.wantErr)
			}
			if tc.runErr != nil && !errors.Is(err, tc.runErr) {
				t.Errorf("err = %v, want wrapping %v", err, tc.runErr)
			}
			if want := filepath.Join(root, initScript) + " start"; len(ran) != 1 || ran[0] != want {
				t.Errorf("ran = %v, want [%s]", ran, want)
			}
			if flagAtStart {
				t.Error("flag still present when S99firc start ran")
			}
			if got := exists(t, flag); got != tc.wantErr {
				t.Errorf("flag present after Start = %v, want %v", got, tc.wantErr)
			}
		})
	}
}

func TestInitDaemon_StartFailureWithoutFlagLeavesNoFlag(t *testing.T) {
	root := t.TempDir()
	run := func(context.Context, string, ...string) ([]byte, error) { return nil, errors.New("boom") }
	d := newTestDaemon(t, root, run, FlagPath)
	if err := d.Start(context.Background()); err == nil {
		t.Fatal("Start: want error")
	}
	if exists(t, filepath.Join(root, FlagPath)) {
		t.Error("flag created by failed Start that had no flag before")
	}
}

func TestInitDaemon_LegacyFlagPath(t *testing.T) {
	root := t.TempDir()
	d := newTestDaemon(t, root, noRun(t), LegacyFlagPath)
	if err := d.SetAutostart(false); err != nil {
		t.Fatal(err)
	}
	if !exists(t, filepath.Join(root, LegacyFlagPath)) || exists(t, filepath.Join(root, FlagPath)) {
		t.Error("flag written to the wrong path")
	}
	if d.Autostart() {
		t.Error("Autostart() = true with legacy flag")
	}
}

func TestInitDaemon_RunningBySocketOrPid(t *testing.T) {
	root := t.TempDir()
	d := newTestDaemon(t, root, noRun(t), FlagPath)
	ctx := context.Background()

	writeCmdline := func(pid, cmdline string) {
		t.Helper()
		p := filepath.Join(root, "proc", pid, "cmdline")
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(cmdline), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	// Имя демона в аргументах чужого процесса — не демон.
	writeCmdline("10", "logger\x00-t\x00fircd\x00")
	if d.Running(ctx) {
		t.Fatal("Running() = true with nothing running")
	}

	l := listen(t, root)
	if !d.Running(ctx) {
		t.Error("Running() = false with socket answering")
	}
	l.Close()
	os.Remove(filepath.Join(root, SocketPath))

	writeCmdline("42", "/opt/sbin/fircd\x00--config\x00/opt/etc/firc/firc.conf\x00")
	d.noProcUntil = time.Time{} // ответ «процесса нет» выше ещё в кэше
	if !d.Running(ctx) {
		t.Error("Running() = false with fircd process")
	}
}

// M-5: «процесса fircd нет» запоминается на procCacheTTL — status при
// остановленном демоне не читает /proc на каждый запрос; Start и Stop его
// сбрасывают, положительный ответ не кэшируется.
func TestInitDaemon_NoProcessCachedUntilStartStop(t *testing.T) {
	root := t.TempDir()
	touch(t, filepath.Join(root, initScript))
	run := func(context.Context, string, ...string) ([]byte, error) { return nil, nil }
	d := newTestDaemon(t, root, run, FlagPath)
	ctx := context.Background()
	if d.Running(ctx) {
		t.Fatal("Running() = true with nothing running")
	}
	p := filepath.Join(root, "proc", "42", "cmdline")
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte("fircd\x00"), 0o644); err != nil {
		t.Fatal(err)
	}
	if d.Running(ctx) {
		t.Fatal("/proc scanned again within procCacheTTL")
	}
	if err := d.Stop(ctx); err != nil {
		t.Fatalf("Stop: %v", err)
	}
	if !d.Running(ctx) {
		t.Fatal("Stop did not reset the cached answer")
	}
}

func TestInitDaemon_FlagUnreadableMeansDisabled(t *testing.T) {
	root := t.TempDir()
	// Каталог метки — файл: Lstat отдаёт ENOTDIR, а не «нет файла».
	touch(t, filepath.Join(root, filepath.Dir(FlagPath)))
	d := newTestDaemon(t, root, noRun(t), FlagPath)
	if d.Autostart() {
		t.Error("Autostart() = true when the flag cannot be read")
	}
}

func TestInitDaemon_Stop(t *testing.T) {
	t.Run("runs script, flag untouched", func(t *testing.T) {
		root := t.TempDir()
		touch(t, filepath.Join(root, initScript))
		var ran []string
		run := func(_ context.Context, name string, args ...string) ([]byte, error) {
			ran = append(ran, name+" "+args[0])
			return nil, nil
		}
		d := newTestDaemon(t, root, run, FlagPath)
		if err := d.Stop(context.Background()); err != nil {
			t.Fatalf("Stop: %v", err)
		}
		if want := filepath.Join(root, initScript) + " stop"; len(ran) != 1 || ran[0] != want {
			t.Errorf("ran = %v, want [%s]", ran, want)
		}
		if exists(t, filepath.Join(root, FlagPath)) {
			t.Error("Stop wrote the flag")
		}
	})
	t.Run("socket still answers", func(t *testing.T) {
		root := t.TempDir()
		touch(t, filepath.Join(root, initScript))
		listen(t, root)
		run := func(context.Context, string, ...string) ([]byte, error) { return nil, nil }
		d := newTestDaemon(t, root, run, FlagPath)
		if err := d.Stop(context.Background()); err == nil {
			t.Error("Stop: want error while socket answers")
		}
	})
	t.Run("no script, nothing running", func(t *testing.T) {
		d := newTestDaemon(t, t.TempDir(), noRun(t), FlagPath)
		if err := d.Stop(context.Background()); err != nil {
			t.Errorf("Stop: %v", err)
		}
	})
	t.Run("no script, daemon running", func(t *testing.T) {
		root := t.TempDir()
		listen(t, root)
		d := newTestDaemon(t, root, noRun(t), FlagPath)
		if err := d.Stop(context.Background()); !errors.Is(err, ErrForeignDaemon) {
			t.Errorf("Stop err = %v, want ErrForeignDaemon", err)
		}
	})
}

func TestInitDaemon_StartRestoresFlagWhenRemovalFails(t *testing.T) {
	if os.Geteuid() == 0 {
		t.Skip("root reads a directory without the read bit")
	}
	root := t.TempDir()
	flag := filepath.Join(root, FlagPath)
	touch(t, flag)
	dir := filepath.Dir(flag)
	// Без бита чтения каталога файл удаляется, а синк каталога падает.
	if err := os.Chmod(dir, 0o300); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.Chmod(dir, 0o755) })
	d := newTestDaemon(t, root, noRun(t), FlagPath)
	if err := d.Start(context.Background()); err == nil {
		t.Fatal("Start: want error")
	}
	if !exists(t, flag) {
		t.Error("flag lost after failed removal")
	}
}
