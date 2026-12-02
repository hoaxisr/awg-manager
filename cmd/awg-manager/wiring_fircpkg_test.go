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
	case fircpkg.StateLegacy:
		rel, body = "opt/lib/opkg/info/awgm-route.list", "/opt/sbin/fircd\n"
	case fircpkg.StateReady:
		rel, body = "opt/lib/opkg/info/firc.control", "Package: firc\nVersion: 1.2.3\n"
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
