package main

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"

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
	root := t.TempDir()
	writeFircState(t, root, state)
	a := &app{settingsStore: storage.NewSettingsStore(t.TempDir()), eventBus: events.NewBus()}
	d := fircpkg.NewInitDaemon(root, nil, func() string { return fircpkg.FlagPath })
	a.wireFircPkg(fircpkg.NewDetector(root), d, nil, filepath.Join(root, "firc.conf"), filepath.Join(root, "firc.sock"))
	return a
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
