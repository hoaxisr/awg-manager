package main

import (
	"context"
	"path/filepath"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
)

type fakeCompositeLister []router.CompositeOutboundView

func (f fakeCompositeLister) ListCompositeOutbounds(context.Context) ([]router.CompositeOutboundView, error) {
	return f, nil
}

// D1: Enable больше не вырезает direct по имени интерфейса — каталог
// device-proxy показывает каждый direct роутера, что лежит в 20-router.json.
func TestDeviceproxyRouterOutbounds_DirectListedRegardlessOfName(t *testing.T) {
	src := fakeCompositeLister{
		{Source: "router", Outbound: router.Outbound{Type: "direct", Tag: "csqtt", BindInterface: "opkgtun7"}},
		{Source: "router", Outbound: router.Outbound{Type: "direct", Tag: "kern", BindInterface: "wg5"}},
	}
	a := &deviceproxyRouterOutboundsAdapter{src: src}
	var got []string
	for _, o := range a.ListDeviceProxyRouterOutbounds() {
		got = append(got, o.Tag)
	}
	if len(got) != 2 || got[0] != "csqtt" || got[1] != "kern" {
		t.Fatalf("got %v, ждали [csqtt kern]", got)
	}
}

func newSubscriptionServiceWithGroups(t *testing.T) (*subscription.Service, *subscription.Store, *subscription.GroupStore) {
	t.Helper()
	dir := t.TempDir()
	subStore, err := subscription.NewStore(filepath.Join(dir, "subscriptions.json"))
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	groupStore, err := subscription.NewGroupStore(filepath.Join(dir, "subscription-groups.json"))
	if err != nil {
		t.Fatalf("NewGroupStore: %v", err)
	}
	svc := subscription.NewService(subStore, nil)
	svc.SetGroupStore(groupStore)
	return svc, subStore, groupStore
}

func TestDeviceproxySubscriptionOutboundsAdapter_IncludesAggregateGroups(t *testing.T) {
	svc, subStore, groupStore := newSubscriptionServiceWithGroups(t)

	enabledSub, err := subStore.Create(subscription.CreateInput{Label: "Основная", Enabled: true})
	if err != nil {
		t.Fatalf("create enabled subscription: %v", err)
	}
	if err := subStore.SetMembers(enabledSub.ID, []subscription.MemberInfo{
		{Tag: "m-de", Label: "DE-1"},
		{Tag: "m-nl", Label: "NL-1"},
	}, nil); err != nil {
		t.Fatalf("SetMembers(enabled): %v", err)
	}
	disabledSub, err := subStore.Create(subscription.CreateInput{Label: "Выключенная", Enabled: false})
	if err != nil {
		t.Fatalf("create disabled subscription: %v", err)
	}
	if err := subStore.SetMembers(disabledSub.ID, []subscription.MemberInfo{
		{Tag: "m-off", Label: "OFF-1"},
	}, nil); err != nil {
		t.Fatalf("SetMembers(disabled): %v", err)
	}

	urltestGroup, err := groupStore.Create(subscription.GroupCreateInput{
		Label:              "  Европа  ",
		Mode:               subscription.ModeURLTest,
		UseSubscriptionIDs: []string{enabledSub.ID},
		Enabled:            true,
	})
	if err != nil {
		t.Fatalf("create urltest group: %v", err)
	}
	fallbackGroup, err := groupStore.Create(subscription.GroupCreateInput{
		Label:              "Fallback DE",
		Mode:               subscription.ModeFallback,
		DirectFirst:        true,
		FilterInclude:      "DE",
		UseSubscriptionIDs: []string{enabledSub.ID},
		Enabled:            true,
	})
	if err != nil {
		t.Fatalf("create fallback group: %v", err)
	}
	unlabeledGroup, err := groupStore.Create(subscription.GroupCreateInput{
		Label:              "   ",
		Mode:               subscription.ModeSelector,
		UseSubscriptionIDs: []string{enabledSub.ID},
		Enabled:            true,
	})
	if err != nil {
		t.Fatalf("create unlabeled group: %v", err)
	}

	type skipCase struct {
		name string
		in   subscription.GroupCreateInput
	}
	skipCases := []skipCase{
		{
			name: "disabled group",
			in: subscription.GroupCreateInput{
				Label:              "Disabled",
				UseSubscriptionIDs: []string{enabledSub.ID},
				Enabled:            false,
			},
		},
		{
			name: "no resolved members",
			in: subscription.GroupCreateInput{
				Label:              "Empty",
				FilterInclude:      "NO-MATCH",
				UseSubscriptionIDs: []string{enabledSub.ID},
				Enabled:            true,
			},
		},
		{
			name: "bad filter",
			in: subscription.GroupCreateInput{
				Label:              "Bad filter",
				FilterInclude:      "(",
				UseSubscriptionIDs: []string{enabledSub.ID},
				Enabled:            true,
			},
		},
		{
			name: "only disabled source",
			in: subscription.GroupCreateInput{
				Label:              "Disabled source",
				UseSubscriptionIDs: []string{disabledSub.ID},
				Enabled:            true,
			},
		},
	}
	skippedTags := make([]string, 0, len(skipCases))
	for _, tc := range skipCases {
		g, err := groupStore.Create(tc.in)
		if err != nil {
			t.Fatalf("create %s group: %v", tc.name, err)
		}
		skippedTags = append(skippedTags, g.Tag)
	}

	a := &deviceproxySubscriptionOutboundsAdapter{src: svc}
	got := a.ListDeviceProxyOutbounds()
	byTag := make(map[string]deviceproxy.SubscriptionOutboundInfo, len(got))
	for _, ob := range got {
		byTag[ob.Tag] = ob
	}

	if _, ok := byTag[disabledSub.SelectorTag]; ok {
		t.Errorf("disabled subscription %q leaked into outbounds", disabledSub.SelectorTag)
	}
	subEntry, ok := byTag[enabledSub.SelectorTag]
	if !ok {
		t.Fatalf("subscription %q not listed; outbounds=%+v", enabledSub.SelectorTag, got)
	}
	if subEntry.Kind != "subscription" {
		t.Errorf("subscription kind = %q, want subscription", subEntry.Kind)
	}

	wantGroups := []struct {
		tag    string
		label  string
		detail string
	}{
		{tag: urltestGroup.Tag, label: "Европа", detail: "urltest · 2"},
		{tag: fallbackGroup.Tag, label: "Fallback DE", detail: "fallback · 1 (+direct)"},
		{tag: unlabeledGroup.Tag, label: unlabeledGroup.Tag, detail: "selector · 2"},
	}
	for _, want := range wantGroups {
		ob, ok := byTag[want.tag]
		if !ok {
			t.Errorf("group %q not listed; outbounds=%+v", want.tag, got)
			continue
		}
		if ob.Kind != "group" {
			t.Errorf("group %q kind = %q, want group", want.tag, ob.Kind)
		}
		if ob.Label != want.label {
			t.Errorf("group %q label = %q, want %q", want.tag, ob.Label, want.label)
		}
		if ob.Detail != want.detail {
			t.Errorf("group %q detail = %q, want %q", want.tag, ob.Detail, want.detail)
		}
	}
	for _, tag := range skippedTags {
		if _, ok := byTag[tag]; ok {
			t.Errorf("group %q must not be listed", tag)
		}
	}
	wantLen := 1 + len(wantGroups)
	if len(got) != wantLen {
		t.Errorf("outbounds count = %d, want %d (%+v)", len(got), wantLen, got)
	}
}

// Название нужно как раз тогда, когда выхода в списке уже нет.
func TestDeviceproxySubscriptionOutboundsAdapter_OutboundLabel(t *testing.T) {
	svc, subStore, groupStore := newSubscriptionServiceWithGroups(t)
	sub, err := subStore.Create(subscription.CreateInput{Label: "Основная"})
	if err != nil {
		t.Fatal(err)
	}
	g, err := groupStore.Create(subscription.GroupCreateInput{Label: " Европа ", UseSubscriptionIDs: []string{sub.ID}, Enabled: true})
	if err != nil {
		t.Fatal(err)
	}
	a := &deviceproxySubscriptionOutboundsAdapter{src: svc}
	if listed := a.ListDeviceProxyOutbounds(); len(listed) != 0 {
		t.Fatalf("пустые выходы в списке: %+v", listed)
	}
	for tag, want := range map[string]string{g.Tag: "Европа", sub.SelectorTag: "Основная", "awg-x": "", "": ""} {
		if got := a.OutboundLabel(tag); got != want {
			t.Errorf("OutboundLabel(%q) = %q, want %q", tag, got, want)
		}
	}
}
