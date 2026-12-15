package main

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func writeFircState(t *testing.T, root string, state fircpkg.State) {
	t.Helper()
	var rel, body string
	switch state {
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
		d = fircpkg.NewInitDaemon(root, nil)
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

// Вне ready читатель не ходит в сокет: там может отвечать чужой или старый демон.
func TestFircReadyReader_EmptyOutsideReady(t *testing.T) {
	a := wiredFircApp(t, fircpkg.StateUnsupported)
	if _, err := a.fircReader.Groups(context.Background()); !errors.Is(err, errFircNotReady) {
		t.Fatalf("Groups err = %v, want errFircNotReady", err)
	}
	if _, err := a.fircReader.Tunnels(context.Background()); !errors.Is(err, errFircNotReady) {
		t.Fatalf("Tunnels err = %v, want errFircNotReady", err)
	}
}

// 3.0 не переезжает на пакет firc: журнал, копии и кэш пакета переезда 2.22
// удаляются на старте; соседние файлы каталога данных не трогаются.
func TestRemoveFircMigrationLeftovers(t *testing.T) {
	dataDir, cacheDir := t.TempDir(), t.TempDir()
	for _, p := range []string{
		filepath.Join(dataDir, "firc-migration.json"),
		filepath.Join(dataDir, "firc-migration", "20261202T000000Z", "hwid"),
		filepath.Join(cacheDir, "firc-pkg", "firc.ipk"),
		filepath.Join(dataDir, "settings.json"),
	} {
		if err := os.MkdirAll(filepath.Dir(p), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte("x"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if err := removeFircMigrationLeftovers(dataDir, filepath.Join(cacheDir, "firc-pkg")); err != nil {
		t.Fatal(err)
	}
	for _, p := range []string{"firc-migration.json", "firc-migration"} {
		if _, err := os.Lstat(filepath.Join(dataDir, p)); !os.IsNotExist(err) {
			t.Errorf("%s остался: %v", p, err)
		}
	}
	if _, err := os.Lstat(filepath.Join(cacheDir, "firc-pkg")); !os.IsNotExist(err) {
		t.Errorf("кэш пакета остался: %v", err)
	}
	if _, err := os.Stat(filepath.Join(dataDir, "settings.json")); err != nil {
		t.Errorf("settings.json тронут: %v", err)
	}
	if err := removeFircMigrationLeftovers(dataDir, filepath.Join(cacheDir, "firc-pkg")); err != nil {
		t.Errorf("повтор без остатков: %v", err)
	}
}
