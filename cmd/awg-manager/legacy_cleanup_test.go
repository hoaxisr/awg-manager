package main

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func writeFile(t *testing.T, path string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
}

func exists(path string) bool {
	_, err := os.Lstat(path)
	return err == nil
}

func TestCleanRemovedIntegrations(t *testing.T) {
	root := t.TempDir()
	d := removedIntegrationDeps{
		dataDir:  filepath.Join(root, "data"),
		binDir:   filepath.Join(root, "bin"),
		runDir:   filepath.Join(root, "run-awgm"),
		hookPath: filepath.Join(root, "netfilter.d", "hook.sh"),
	}
	lockDir := filepath.Join(root, "locks")
	d.tunnels = storage.NewAWGTunnelStoreWithLockDir(filepath.Join(d.dataDir, "tunnels"), lockDir)

	if err := d.tunnels.Create(&storage.AWGTunnel{ID: "wdttraw-de", Name: "raw", Backend: "wdtt-raw"}); err != nil {
		t.Fatal(err)
	}
	if err := d.tunnels.Create(&storage.AWGTunnel{ID: "awg1", Name: "keep", Backend: "kernel"}); err != nil {
		t.Fatal(err)
	}

	gone := []string{
		filepath.Join(d.binDir, "wdtt-client"), filepath.Join(d.binDir, "freeturn-server"),
		filepath.Join(d.dataDir, "proxy-instances.json"), filepath.Join(d.dataDir, "wdtt.json"),
		filepath.Join(d.dataDir, "freeturn-version.json"),
		filepath.Join(d.dataDir, "run", "wdtt-de.pid"),
		filepath.Join(d.dataDir, "wdtt", "server", "x", "passwords.json"),
		filepath.Join(d.dataDir, "freeturn", "links-x.json"),
		filepath.Join(d.runDir, "x.sock"), d.hookPath,
	}
	kept := []string{
		filepath.Join(d.binDir, "awgm-wg-obfuscator-phobos"),
		filepath.Join(d.dataDir, "settings.json"),
		filepath.Join(d.dataDir, "run", "app.pid"),
	}
	for _, f := range append(append([]string{}, gone...), kept...) {
		writeFile(t, f)
	}

	// Живой процесс с именем интеграции: копия sleep под нужным argv0.
	sleepBin, err := exec.LookPath("sleep")
	if err != nil {
		t.Skip("нет sleep")
	}
	data, err := os.ReadFile(sleepBin)
	if err != nil {
		t.Fatal(err)
	}
	fake := filepath.Join(d.binDir, "wdtt-server")
	if err := os.WriteFile(fake, data, 0o755); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(fake, "60")
	if err := cmd.Start(); err != nil {
		t.Skipf("не удалось запустить копию sleep: %v", err)
	}
	exited := make(chan error, 1)
	go func() { exited <- cmd.Wait() }()
	t.Cleanup(func() { _ = cmd.Process.Kill() })

	deleted := []string{}
	d.listIfaces = func(context.Context) ([]ndms.Interface, error) {
		return []ndms.Interface{
			{ID: "OpkgTun17", Description: "AWGM WDTT Raw Client: de"},
			{ID: "OpkgTun3", Description: "AWGM WG Server"},
			{ID: "Wireguard0", Description: "AWGM WDTT"},
		}, nil
	}
	d.deleteIface = func(_ context.Context, name string) error {
		deleted = append(deleted, name)
		return nil
	}
	var warns []string
	d.warn = func(step, msg string) { warns = append(warns, step+": "+msg) }

	cleanRemovedIntegrationsIn(context.Background(), d)

	if len(warns) != 0 {
		t.Fatalf("предупреждения: %v", warns)
	}
	select {
	case <-exited:
	case <-time.After(15 * time.Second):
		t.Fatal("процесс интеграции не остановлен")
	}
	for _, f := range gone {
		if exists(f) {
			t.Errorf("остался %s", f)
		}
	}
	if exists(d.runDir) {
		t.Error("остался runtime-каталог")
	}
	for _, f := range kept {
		if !exists(f) {
			t.Errorf("удалён чужой файл %s", f)
		}
	}
	if _, err := d.tunnels.Get("wdttraw-de"); err == nil {
		t.Error("запись wdtt-raw не удалена")
	}
	if _, err := d.tunnels.Get("awg1"); err != nil {
		t.Errorf("обычный туннель пропал: %v", err)
	}
	if len(deleted) != 1 || deleted[0] != "OpkgTun17" {
		t.Errorf("снесено в NDMS: %v, ждали только OpkgTun17", deleted)
	}

	// Повторный прогон на уже чистой системе — без ошибок и без побочек.
	deleted = nil
	d.listIfaces = func(context.Context) ([]ndms.Interface, error) { return nil, nil }
	cleanRemovedIntegrationsIn(context.Background(), d)
	if len(warns) != 0 || len(deleted) != 0 {
		t.Fatalf("повторный прогон: warns=%v deleted=%v", warns, deleted)
	}
}

// Отказ NDMS не должен ронять чистку: остальное сделано, ошибка в журнал.
func TestCleanRemovedIntegrations_NDMSFailureOnlyLogs(t *testing.T) {
	root := t.TempDir()
	var warns []string
	cleanRemovedIntegrationsIn(context.Background(), removedIntegrationDeps{
		dataDir: root, binDir: root, runDir: filepath.Join(root, "run"),
		hookPath:   filepath.Join(root, "hook.sh"),
		listIfaces: func(context.Context) ([]ndms.Interface, error) { return nil, errors.New("rci down") },
		warn:       func(step, msg string) { warns = append(warns, step) },
	})
	if len(warns) != 1 || warns[0] != "ndms list" {
		t.Fatalf("warns = %v", warns)
	}
}
