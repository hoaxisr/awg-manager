package router

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/events"
)

// recordFakeIPEvents подключает настоящую шину; drain отдаёт то, что в ней накопилось.
func recordFakeIPEvents(t *testing.T, svc *ServiceImpl) (drain func() []events.Event) {
	t.Helper()
	bus := events.NewBus()
	svc.deps.Events, svc.deps.Bus = bus, bus
	_, ch, unsub := bus.Subscribe()
	t.Cleanup(unsub)
	return func() (out []events.Event) {
		for {
			select {
			case ev := <-ch:
				out = append(out, ev)
			default:
				return out
			}
		}
	}
}

func fakeIPHints(evs []events.Event) (reasons []string) {
	for _, ev := range evs {
		if d, ok := ev.Data.(events.ResourceInvalidatedEvent); ok && d.Resource == events.ResourceSingboxFakeIP {
			reasons = append(reasons, d.Reason)
		}
	}
	return reasons
}

// Правка FakeIP не публикует списков TProxy: фронт кладёт их в стор TProxy, и
// на его странице оказывались чужие правила (F1053).
func TestFakeIPEdit_DoesNotPublishTProxyLists(t *testing.T) {
	svc, _ := newFakeIPTestService(t)
	seedFakeIPLocked(t, svc)
	drain := recordFakeIPEvents(t, svc)

	for _, kind := range []string{"rules", "rulesets", "outbounds", "dns-servers", "dns-rules", "dns-globals", "route"} {
		if err := svc.fakeipWithConfig(context.Background(), kind, func(*RouterConfig) error { return nil }); err != nil {
			t.Fatal(err)
		}
		evs := drain()
		for _, ev := range evs {
			if strings.HasPrefix(ev.Type, "singbox-router:") && ev.Type != "singbox-router:status" {
				t.Errorf("%s: правка FakeIP опубликовала %s", kind, ev.Type)
			}
		}
		if got := fakeIPHints(evs); len(got) != 1 || got[0] != kind {
			t.Errorf("%s: подсказки FakeIP = %q, want одну", kind, got)
		}
	}
}

// Переименованный туннель меняет и слот FakeIP — его страница узнаёт об этом.
func TestRenameExternalOutboundTag_NotifiesFakeIP(t *testing.T) {
	svc, dir := newFakeIPTestService(t)
	drain := recordFakeIPEvents(t, svc)
	path := filepath.Join(dir, "21-fakeip.json")
	if err := os.WriteFile(path, []byte(`{"route":{"rules":[{"action":"route","domain_suffix":["a.b"],"outbound":"old"}]}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := svc.RenameExternalOutboundTag(context.Background(), "old", "new"); err != nil {
		t.Fatal(err)
	}
	if got := fakeIPHints(drain()); len(got) != 1 {
		t.Fatalf("подсказки FakeIP = %q, want одну", got)
	}
	if err := svc.RenameExternalOutboundTag(context.Background(), "old", "new"); err != nil {
		t.Fatal(err)
	}
	if got := fakeIPHints(drain()); len(got) != 0 {
		t.Fatalf("слот не менялся, а подсказки = %q", got)
	}
}
