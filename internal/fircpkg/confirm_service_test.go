package fircpkg

import (
	"context"
	"os"
	"testing"
)

type unconfiguredPackage struct {
	*opsHost
	checks int
}

func (a *unconfiguredPackage) Configured(context.Context, string) bool { a.checks++; return false }

func (a *unconfiguredPackage) Install(c context.Context, path string) error {
	e := a.opsHost.Install(c, path)
	a.running = false
	return e
}

func TestServiceRequiresConfirmedPackage(t *testing.T) {
	for _, stage := range []string{"", "package", "service"} {
		h := newOpsHost(t, StateReady)
		h.engineName = "firc"
		h.autostart = true
		h.installVersion = "9.8.7"
		op := &unconfiguredPackage{h, 0}
		m := h.manager()
		m.o = op
		if stage != "" {
			if e := h.put(); e != nil {
				t.Fatal(e)
			}
			h.running = false
			if e := m.save(&recovery{ID: 1, Format: 2, Old: "1.0", Target: "9.8.7", Stage: stage, Engine: "firc", Running: true, Auto: true}); e != nil {
				t.Fatal(e)
			}
		}
		m.SetVersionedFetch(func(context.Context) (string, string, error) {
			p := t.TempDir() + "/a.ipk"
			return p, "9.8.7", os.WriteFile(p, []byte("ok"), 0600)
		})
		if e := m.StartUpgrade(); e != nil {
			t.Fatal(e)
		}
		h.wait(t)
		if op.checks != 1 || h.running || !m.Status().Pending || m.Status().Error == "" {
			t.Fatal(stage, op.checks, h.calls, m.Status())
		}
	}
}

func TestFreshInstallRequiresConfirmedPackage(t *testing.T) {
	h := newOpsHost(t, StateAbsent)
	h.engineName = "firc"
	m := h.manager()
	op := &unconfiguredPackage{opsHost: h}
	m.o = op
	if err := m.StartInstall(); err != nil {
		t.Fatal(err)
	}
	h.wait(t)
	if op.checks != 1 || h.running || m.Status().Error == "" {
		t.Fatal(h.calls, op.checks, m.Status())
	}
}

func TestAdoptFromLegacyEngineSnapshot(t *testing.T) {
	for _, engine := range []string{"mihomo", "SingBox"} {
		h, _ := unsupportedRunning(t, false)
		h.engineName = engine
		h.installVersion = "9.8.7"
		h.engine.h.SingboxBusy = func(context.Context) bool { return false }
		h.engine.h.ParkForStartup = func(context.Context) error { return nil }
		h.engine.h.ChoiceRevision = func() (uint64, error) { return 12, nil }
		var seen string
		var rev uint64
		h.engine.h.CommitChoice = func(_ context.Context, _ string, r uint64, expected string) error {
			seen, rev = expected, r
			h.engineName = "firc"
			return nil
		}
		m := h.manager()
		path := t.TempDir() + "/test.ipk"
		m.SetVersionedFetch(func(context.Context) (string, string, error) {
			return path, h.installVersion, os.WriteFile(path, []byte("ipk"), 0600)
		})
		if e := m.StartUpgrade(); e != nil {
			t.Fatal(e)
		}
		h.wait(t)
		want, _ := NormalizeEngine(engine)
		if seen != want || rev != 12 || h.engineName != "firc" || m.Status().Pending || m.Status().Error != "" {
			t.Fatal(engine, seen, rev, h.calls, m.Status())
		}
	}
}
