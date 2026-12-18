package fircpkg

import (
	"context"
	"errors"
	"os"
	"testing"
)

func TestDAdopt(t *testing.T) {
	h, _ := unsupportedRunning(t, false)
	h.running = true
	h.autostart = true
	h.installVersion = "9.8.7"
	h.engine.h.SingboxBusy = func(context.Context) bool { return false }
	h.engine.h.CommitSettings = func(_ context.Context, s string) error { h.engineName = s; return nil }
	h.engine.h.ParkForStartup = func(context.Context) error { return errors.New("park failed") }
	m := h.manager()
	path := t.TempDir() + "/test.ipk"
	m.SetVersionedFetch(func(context.Context) (string, string, error) {
		return path, h.installVersion, os.WriteFile(path, []byte("ipk"), 0600)
	})
	for n := range 2 {
		if e := m.StartUpgrade(); e != nil {
			t.Fatal(e)
		}
		h.wait(t)
		if h.engineName != "firc" || m.Status().Pending != (n == 0) || (m.Status().Error != "") != (n == 0) {
			t.Fatal(n, m.Status())
		}
		m = h.manager()
		h.engine.h.ParkForStartup = func(context.Context) error { return nil }
	}
}
func TestDUnsupported(t *testing.T) {
	h, _ := unsupportedRunning(t, false)
	h.installVersion = "1.5"
	m := h.manager()
	path := t.TempDir() + "/test.ipk"
	m.SetVersionedFetch(func(context.Context) (string, string, error) {
		return path, h.installVersion, os.WriteFile(path, []byte("ipk"), 0600)
	})
	for n := range 2 {
		if e := m.StartUpgrade(); e != nil {
			t.Fatal(e)
		}
		h.wait(t)
		if m.Status().Pending || (m.Status().Error != "") != (n == 0) {
			t.Fatal(n, m.Status())
		}
		h.installVersion = "9.8.7"
	}
}

func TestAdoptionOwnership(t *testing.T) {
	h, _ := unsupportedRunning(t, false)
	m := h.manager()
	h.engineName = "firc"
	h.engine.h.OwnsAdoption = func(id string) bool { return id == "42" }
	r := &recovery{ID: 42, Stage: "service", Adopt: true, Target: "2.0", Engine: "sing-box"}
	if !m.ownsAdoption(r) {
		t.Fatal("lost commit")
	}
	r.ID = 43
	r.Adopted = true
	if m.ownsAdoption(r) {
		t.Fatal("accepted foreign commit")
	}
}
func TestConfiguredRequiresSameRecord(t *testing.T) {
	text := "Package: firc\nVersion: 2\nStatus: install ok unpacked\n\nPackage: firc\nVersion: 1\nStatus: install ok installed"
	op := opkgCLI{run: func(context.Context, string, ...string) ([]byte, error) { return []byte(text), nil }}
	if op.Configured(context.Background(), "2") || !op.Configured(context.Background(), "1") {
		t.Fatal(text)
	}
}

func TestPendingStartupPreservesChoice(t *testing.T) {
	h, _ := unsupportedRunning(t, false)
	m := h.manager()
	if err := m.save(&recovery{ID: 42, Adopt: true, Stage: "service", Engine: "sing-box", Target: "2.0"}); err != nil {
		t.Fatal(err)
	}
	parks := 0
	h.engine.h.ParkForStartup = func(context.Context) error { parks++; return nil }
	h.engine.h.CommitSettings = func(context.Context, string) error { t.Fatal("unexpected selection"); return nil }
	for i, engine := range []string{"sing-box", "firc"} {
		h.engineName = engine
		if e := h.manager().Startup(context.Background()); e != nil || parks != i || !m.Status().Pending {
			t.Fatal(engine, e, parks)
		}
	}
}
