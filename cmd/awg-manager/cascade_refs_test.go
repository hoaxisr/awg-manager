package main

import (
	"path/filepath"
	"slices"
	"strings"
	"testing"

	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func newCascadeRefs(t *testing.T, orch *singboxorch.Orchestrator, subs ...subscription.CreateInput) cascadeRefs {
	t.Helper()
	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "subs.json"))
	if err != nil {
		t.Fatal(err)
	}
	for _, in := range subs {
		if _, err := store.Create(in); err != nil {
			t.Fatal(err)
		}
	}
	return cascadeRefs{orch: orch, subs: subscription.NewService(store, nil)}
}

// Выключенная подписка держит цель каскада, хотя в config.d её серверов нет:
// ни выход AWG, ни туннель под ней убрать нельзя. Подписка без каскада и
// туннель через другой выход никого не держат.
func TestCascadeRefs_DisabledSubscriptionHoldsTarget(t *testing.T) {
	configDir := t.TempDir()
	writeRel(t, configDir, "10-tunnels.json", `{"outbounds":[{"type":"vless","tag":"T","detour":"de"}]}`)
	orch := newMigrateOrch(t, configDir)
	refs := newCascadeRefs(t, orch,
		subscription.CreateInput{Label: "off", URL: "https://a.example", Detour: "nl"},
		subscription.CreateInput{Label: "plain", URL: "https://b.example", Enabled: true},
	)

	subs, tunnels, err := refs.CascadeUsers([]string{"nl", ""})
	if err != nil || !slices.Equal(subs, []string{"off"}) || len(tunnels) != 0 {
		t.Fatalf("nl: %v %v %v", subs, tunnels, err)
	}
	subs, tunnels, err = refs.CascadeUsers([]string{"de"})
	if err != nil || len(subs) != 0 || !slices.Equal(tunnels, []string{"T"}) {
		t.Fatalf("de: %v %v %v", subs, tunnels, err)
	}
	got, err := awgCRUDReferences(orch, storage.NewSettingsStore(t.TempDir()), nil, refs)([]string{"nl", "us"})
	if err != nil || !got["nl"] || got["us"] {
		t.Fatalf("CRUD: %v %v", got, err)
	}
}

// subscriptions.json не прочитан: кто держит цель, неизвестно — отказ, а не
// «никто» и не падение.
func TestCascadeRefs_SubscriptionsUnread(t *testing.T) {
	a := &app{sbOrch: newMigrateOrch(t, t.TempDir()), subSvc: subscription.NewService(nil, nil)}
	if _, _, err := a.cascade().CascadeUsers([]string{"nl"}); err == nil || !strings.Contains(err.Error(), "subscriptions.json") {
		t.Fatalf("err = %v", err)
	}
}

// Серверы подписки в слоте названы подпиской, а не сотней тегов.
func TestCascadeRefs_MembersNamedAsSubscription(t *testing.T) {
	configDir := t.TempDir()
	orch := newMigrateOrch(t, configDir)
	refs := newCascadeRefs(t, orch, subscription.CreateInput{Label: "S", URL: "https://a.example", Enabled: true})
	selector := refs.subs.List()[0].SelectorTag
	writeRel(t, configDir, "13-subscriptions.json", `{"outbounds":[{"tag":"`+selector+`-1","detour":"nl"},{"tag":"`+selector+`-2","detour":"nl"}]}`)
	subs, tunnels, err := refs.CascadeUsers([]string{"nl"})
	if err != nil || !slices.Equal(subs, []string{"S"}) || len(tunnels) != 0 {
		t.Fatalf("%v %v %v", subs, tunnels, err)
	}
}
