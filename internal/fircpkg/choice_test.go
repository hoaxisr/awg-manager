package fircpkg

import (
	"context"
	"os"
	"testing"
)

func TestE1176Choice(t *testing.T) {
	for _, adopted := range []bool{false, true} {
		h, hooks := unsupportedRunning(t, false)
		h.installVersion = "9.8.7"
		if e := h.put(); e != nil {
			t.Fatal(e)
		}
		h.engineName = "firc"
		var rev uint64
		h.engine.h.ChoiceRevision = func() (uint64, error) { return rev, nil }
		owner := "42"
		h.engine.h.ReleaseSingbox = func(context.Context) error { return nil }
		h.engine.h.CommitSettings = func(_ context.Context, s string) error { rev++; owner = ""; h.engineName = s; return nil }
		h.engine.h.CommitAdoption = func(_ context.Context, id string) error { owner = id; h.engineName = "firc"; return nil }
		h.engine.h.OwnsAdoption = func(id string) bool { return owner == id && h.engineName == "firc" }
		m := h.manager()
		if e := m.save(&recovery{ID: 42, Format: 2, Stage: "service", Engine: "sing-box", Old: "1.0", Target: "9.8.7", Adopt: true, Running: true, Auto: true, Adopted: adopted}); e != nil {
			t.Fatal(e)
		}
		if e := h.engine.Disable(context.Background()); e != nil {
			t.Fatal(e)
		}
		t.Log("manual", h.engineName, "owner", owner)
		for i := 0; i < 2; i++ {
			if e := m.StartUpgrade(); e != nil {
				t.Fatal(e)
			}
			h.wait(t)
			if h.engineName != "sing-box" || len(*hooks) > 0 || h.running || h.autostart || m.Status().Pending || m.Status().Error != "" {
				t.Fatal(adopted, i, h.calls, *hooks, m.Status())
			}
			if !m.Status().Pending {
				break
			}
		}
	}
}

type eBad struct {
	reviewStops
	checks int
}

func (b *eBad) Configured(context.Context, string) bool { b.checks++; return false }
func TestE1176Restore(t *testing.T) {
	h := newOpsHost(t, StateReady)
	h.engineName = "firc"
	h.running = true
	h.autostart = true
	m := h.manager()
	b := &eBad{reviewStops{h}, 0}
	m.o = b
	path := t.TempDir() + "/test.ipk"
	m.SetVersionedFetch(func(context.Context) (string, string, error) {
		return path, "9.8.7", os.WriteFile(path, []byte("ipk"), 0600)
	})
	if e := m.StartUpgrade(); e != nil {
		t.Fatal(e)
	}
	h.wait(t)
	if b.checks != 1 || h.running || !m.Status().Pending || m.Status().Error == "" {
		t.Fatal(b.checks, h.calls, m.Status())
	}
	m = h.manager()
	if e := m.StartUpgrade(); e != nil {
		t.Fatal(e)
	}
	h.wait(t)
	if !h.running || !h.autostart || m.Status().Pending || m.Status().Error == "" {
		t.Fatal(h.calls, m.Status())
	}
}

func TestE1176LegacyChoice(t *testing.T) {
	h, _ := unsupportedRunning(t, false)
	m := h.manager()
	r := &recovery{ID: 42, Format: 1, Stage: "service", Engine: "sing-box", Target: "1.0", Adopt: true}
	if e := m.save(r); e != nil {
		t.Fatal(e)
	}
	if e := m.StartKeepChoice("41"); e != nil {
		t.Fatal(e)
	}
	h.wait(t)
	if !m.Status().Pending || m.Status().KeepChoiceID != "42" {
		t.Fatal(m.Status())
	}
	if e := m.StartKeepChoice("42"); e != nil {
		t.Fatal(e)
	}
	h.wait(t)
	if m.Status().Pending || len(h.calls) > 0 {
		t.Fatal(m.Status(), h.calls)
	}
}
func TestE1176StatusRecords(t *testing.T) {
	good := "Package: firc\r\nVersion: 2\r\nStatus: install user installed"
	for _, s := range []string{good, good + "\nVersion: 2", good + "\n\n" + good, "Package: firc\nVersion: 2\nStatus: install ok unpacked"} {
		op := opkgCLI{run: func(context.Context, string, ...string) ([]byte, error) { return []byte(s), nil }}
		if op.Configured(context.Background(), "2") != (s == good) {
			t.Fatal(s)
		}
	}
	op := opkgCLI{run: func(context.Context, string, ...string) ([]byte, error) { return []byte(good), context.Canceled }}
	if op.Configured(context.Background(), "2") {
		t.Fatal("failed status accepted")
	}
}
