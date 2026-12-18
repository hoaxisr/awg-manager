package main

import (
	"context"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

func TestCommitChoiceNormalizesEngine(t *testing.T) {
	for _, engine := range []string{"sing-box", "singbox", "mihomo", "Sing-Box", "  SINGBOX  ", "", "firc", "unsupported"} {
		a := &app{settingsStore: storage.NewSettingsStore(t.TempDir())}
		if _, e := a.settingsStore.Load(); e != nil {
			t.Fatal(e)
		}
		if e := a.settingsStore.Update(func(s *storage.Settings) error { s.SingboxRouter.RoutingEngine = engine; return nil }); e != nil {
			t.Fatal(e)
		}
		h := a.buildProductionEngineSwitchHooks()
		c := context.Background()
		got, e := h.GetCurrentEngine(c)
		if e != nil {
			t.Fatal(e)
		}
		rev, e := h.ChoiceRevision()
		if e != nil {
			t.Fatal(e)
		}
		expected := "sing-box"
		if engine == "mihomo" {
			expected = "mihomo"
		}
		allowed := engine != "firc" && engine != "unsupported"
		if h.CommitChoice(c, "wrong", rev, "different") == nil || h.CommitChoice(c, "stale", rev+1, expected) == nil {
			t.Fatal("changed choice accepted", engine)
		}
		e = h.CommitChoice(c, "42", rev, expected)
		if (e == nil) != allowed || h.OwnsAdoption("42") != allowed {
			t.Fatal(engine, got, e)
		}
		if allowed && h.CommitChoice(c, "43", rev, expected) == nil {
			t.Fatal("stale revision accepted")
		}
	}
}
