package deviceproxy

import (
	"context"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
)

func europeCatalog() *fakeSubscriptionOutboundsCatalog {
	return &fakeSubscriptionOutboundsCatalog{
		items:  []SubscriptionOutboundInfo{{Tag: "agg-eu", Kind: "group", Label: "Европа"}},
		labels: map[string]string{"agg-eu": "Европа"},
	}
}

func kidsVia(outbound string) Instance {
	return Instance{ID: "kids", Name: "Kids", Enabled: true, ListenAll: true, Port: 1100, SelectedOutbound: outbound}
}

func newLostOutboundService(t *testing.T, cat *fakeSubscriptionOutboundsCatalog, bus *events.Bus) (*Service, *fakeSingboxOperator) {
	t.Helper()
	sb := &fakeSingboxOperator{running: true}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	return NewService(Deps{Store: store, Singbox: sb, SubscriptionOutbounds: cat, Bus: bus}), sb
}

func storedInstance(t *testing.T, s *Service, id string) Instance {
	t.Helper()
	in, ok := s.d.Store.GetInstance(id)
	if !ok {
		t.Fatalf("инстанс %q не найден", id)
	}
	return in
}

// Группа опустела после обновления подписки: по событию подписок прокси
// выключается, а не уходит напрямую, и хранит название выхода для карточки.
func TestSubscribeBus_EmptiedGroupDisablesProxy(t *testing.T) {
	cat := europeCatalog()
	bus := events.NewBus()
	s, sb := newLostOutboundService(t, cat, bus)
	if err := s.SaveInstance(context.Background(), kidsVia("agg-eu")); err != nil {
		t.Fatalf("SaveInstance: %v", err)
	}
	cat.items = nil

	_, evCh, unsubEv := bus.Subscribe()
	defer unsubEv()
	unsub := s.SubscribeBus(context.Background())
	defer unsub()
	bus.PublishInvalidated(events.ResourceSingboxSubscriptions, "test")

	timeout := time.After(10 * time.Second)
	for done := false; !done; {
		select {
		case ev := <-evCh:
			done = ev.Type == "deviceproxy:missing-target"
		case <-timeout:
			t.Fatal("событие подписок не выключило прокси с пропавшим выходом")
		}
	}
	got := storedInstance(t, s, "kids")
	if got.Enabled || got.SelectedOutbound != "" || got.MissingOutbound != "Европа" {
		t.Fatalf("инстанс = %+v, want выключен с причиной «Европа»", got)
	}
	// missing-target публикуется до применения конфига, но под s.mu: взяв
	// замок после события, дожидаемся конца Reconcile.
	s.mu.Lock()
	specs := sb.lastInstanceSpecs
	s.mu.Unlock()
	if spec, ok := findInstanceSpec(specs, "kids"); ok && spec.Enabled {
		t.Fatalf("прокси остался в применённом конфиге: %+v", spec)
	}
}

func TestEnableProxy_LostOutboundRefused(t *testing.T) {
	ctx := context.Background()
	for _, tc := range []struct {
		name    string
		prepare func(t *testing.T, s *Service, cat *fakeSubscriptionOutboundsCatalog)
		enable  func(s *Service) error
	}{
		{
			name: "выход пропал, пока прокси был выключен",
			prepare: func(_ *testing.T, _ *Service, cat *fakeSubscriptionOutboundsCatalog) {
				cat.items = nil
			},
			enable: func(s *Service) error { return s.SaveInstance(ctx, kidsVia("agg-eu")) },
		},
		{
			name: "выход уже снят, новый не выбран",
			prepare: func(t *testing.T, s *Service, _ *fakeSubscriptionOutboundsCatalog) {
				if err := s.d.Store.SaveInstance(Instance{ID: "kids", Name: "Kids", ListenAll: true, Port: 1100, MissingOutbound: "Европа"}); err != nil {
					t.Fatal(err)
				}
			},
			enable: func(s *Service) error { return s.SaveInstance(ctx, kidsVia("")) },
		},
		{
			name: "основной прокси",
			prepare: func(_ *testing.T, _ *Service, cat *fakeSubscriptionOutboundsCatalog) {
				cat.items = nil
			},
			enable: func(s *Service) error {
				return s.SaveConfig(ctx, Config{Enabled: true, ListenAll: true, Port: 1099, SelectedOutbound: "agg-eu"})
			},
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			cat := europeCatalog()
			s, sb := newLostOutboundService(t, cat, nil)
			tc.prepare(t, s, cat)
			err := tc.enable(s)
			if err == nil || !strings.Contains(err.Error(), "«Европа»") {
				t.Fatalf("err = %v, want отказ с названием выхода", err)
			}
			if sb.lastSpec != nil || sb.applyInstancesCalls != 0 {
				t.Fatal("отказ не помешал применить конфиг")
			}
			for _, in := range s.d.Store.Snapshot().Instances {
				if in.Enabled {
					t.Fatalf("отказ не помешал сохранить включённый прокси: %+v", in)
				}
			}
		})
	}
}

// Правка порта причину выключения не снимает, выбор нового выхода — снимает.
func TestMissingOutbound_KeptUntilNewOutboundChosen(t *testing.T) {
	ctx := context.Background()
	s, _ := newLostOutboundService(t, europeCatalog(), nil)
	for _, in := range []Instance{
		{ID: "default", Name: "Main", ListenAll: true, Port: 1099, MissingOutbound: "Европа"},
		{ID: "kids", Name: "Kids", ListenAll: true, Port: 1100, MissingOutbound: "Европа"},
	} {
		if err := s.d.Store.SaveInstance(in); err != nil {
			t.Fatal(err)
		}
	}
	save := func(port int, outbound string) {
		t.Helper()
		if err := s.SaveConfig(ctx, Config{ListenAll: true, Port: port, SelectedOutbound: outbound}); err != nil {
			t.Fatal(err)
		}
		in := kidsVia(outbound)
		in.Enabled, in.Port = false, port+1
		if err := s.SaveInstance(ctx, in); err != nil {
			t.Fatal(err)
		}
	}
	for _, step := range []struct {
		port           int
		outbound, want string
	}{{1199, "", "Европа"}, {1199, "agg-eu", ""}} {
		save(step.port, step.outbound)
		for _, id := range []string{"default", "kids"} {
			if got := storedInstance(t, s, id).MissingOutbound; got != step.want {
				t.Fatalf("%s, выход %q: MissingOutbound = %q, want %q", id, step.outbound, got, step.want)
			}
		}
	}
}
