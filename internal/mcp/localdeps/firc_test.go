package localdeps

import (
	"context"
	"errors"
	"fmt"
	"reflect"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

type fakeFIRC struct {
	groups []fircpkg.GroupBrief
	err    error
	calls  int
}

func (f *fakeFIRC) Groups(context.Context) ([]fircpkg.GroupBrief, error) {
	f.calls++
	return f.groups, f.err
}

func TestFIRCStatusUnavailableWithoutReader(t *testing.T) {
	if _, err := New(Config{}).FIRCStatus(t.Context(), 0); err == nil {
		t.Fatal("want unavailable error without a firc reader")
	}
}

func TestFIRCStatusSources(t *testing.T) {
	for _, tc := range []struct {
		name                    string
		engine                  string
		groups                  []fircpkg.GroupBrief
		err                     error
		wantCalls               int
		wantSource, wantRuntime string
		wantTotal               *int
	}{
		{"empty live inventory", "firc", []fircpkg.GroupBrief{}, nil, 1, "runtime", "responding", ptr(0)},
		{"missing live inventory", "firc", nil, nil, 1, "unknown", "unknown", nil},
		{"not ready or unreachable", "firc", nil, errors.New("down"), 1, "unknown", "unknown", nil},
		{"other engine", "sing-box", nil, nil, 0, "unknown", "unknown", nil},
		{"unknown selection", "", nil, nil, 0, "unknown", "unknown", nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			r := &fakeFIRC{groups: tc.groups, err: tc.err}
			out, err := New(Config{FIRC: r, RoutingEngine: func() (string, bool) { return tc.engine, tc.engine != "" }}).FIRCStatus(t.Context(), 0)
			if err != nil {
				t.Fatal(err)
			}
			var selected *bool
			if tc.engine != "" {
				selected = ptr(tc.engine == "firc")
			}
			if r.calls != tc.wantCalls || !reflect.DeepEqual(out.Selected, selected) || out.Runtime != tc.wantRuntime || out.GroupsSource != tc.wantSource {
				t.Fatalf("observation %+v (calls %d)", out, r.calls)
			}
			if !reflect.DeepEqual(out.GroupsTotal, tc.wantTotal) || out.GroupsComplete != (tc.wantTotal != nil) || len(out.Groups) != 0 {
				t.Fatalf("inventory %+v", out)
			}
		})
	}
}

func TestFIRCStatusLivePage(t *testing.T) {
	groups := []fircpkg.GroupBrief{
		{ID: "fallback", Enable: true, Live: true, Active: "tun1", Interface: []string{"tun0", "tun1"}},
		{ID: "down", Enable: true, LiveReason: "not-enabled", Active: "tun0", Interface: []string{"tun0"}},
		{ID: "unobserved", Enable: true, Interface: []string{"tun0"}},
		{ID: "dns", Enable: true, Live: true, Active: "dns", Interface: []string{"dns"}},
		{ID: "block", Enable: true, Live: true, Active: "block", Interface: []string{"block"}},
		{ID: "no-active", Enable: true, Live: true, Interface: []string{"tun0"}},
		{ID: "blackhole", Enable: true, Live: true, Active: "blackhole", Interface: []string{"blackhole"}},
	}
	for len(groups) <= maxFIRCGroups {
		groups = append(groups, fircpkg.GroupBrief{ID: fmt.Sprint(len(groups))})
	}
	local := New(Config{FIRC: &fakeFIRC{groups: groups}, RoutingEngine: func() (string, bool) { return "firc", true }})
	out, err := local.FIRCStatus(t.Context(), 0)
	if err != nil {
		t.Fatal(err)
	}
	if out.GroupsComplete || !reflect.DeepEqual(out.GroupsTotal, ptr(len(groups))) || len(out.Groups) != maxFIRCGroups {
		t.Fatalf("group page %+v", out)
	}
	for i, want := range []struct {
		live   *bool
		active string
	}{{ptr(true), "tun1"}, {ptr(false), ""}, {nil, ""}, {ptr(true), ""}, {ptr(true), ""}, {ptr(true), ""}, {ptr(true), ""}} {
		got := out.Groups[i]
		if !reflect.DeepEqual(got.Live, want.live) || got.ActiveOutbound != want.active || !reflect.DeepEqual(got.ConfiguredOutbounds, []string(groups[i].Interface)) {
			t.Errorf("group %+v", got)
		}
	}
	tail, err := local.FIRCStatus(t.Context(), maxFIRCGroups)
	if err != nil || tail.GroupsComplete || len(tail.Groups) != 1 || tail.Groups[0].ID != groups[maxFIRCGroups].ID {
		t.Fatalf("second page %+v %v", tail, err)
	}
	past, err := local.FIRCStatus(t.Context(), len(groups)+1)
	if err != nil || len(past.Groups) != 0 {
		t.Fatalf("page past the end %+v %v", past, err)
	}
}
