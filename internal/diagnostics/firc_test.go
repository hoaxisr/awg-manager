package diagnostics

import (
	"context"
	"encoding/json"
	"errors"
	"reflect"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

type fakeFirc struct {
	brief    []fircpkg.GroupBrief
	briefErr error
	detail   []fircpkg.GroupDetail
	calls    int
}

func (f *fakeFirc) Groups(context.Context) ([]fircpkg.GroupBrief, error) {
	f.calls++
	return f.brief, f.briefErr
}

func (f *fakeFirc) GroupsWithRules(context.Context) ([]fircpkg.GroupDetail, error) {
	return f.detail, nil
}

func readyDetect() (fircpkg.Info, error) {
	return fircpkg.Info{State: fircpkg.StateReady, Version: "0.9.2"}, nil
}

func TestCollectFirc_MergesBriefAndCounts(t *testing.T) {
	f := &fakeFirc{
		brief: []fircpkg.GroupBrief{
			{ID: "g1", Name: "T8", Enable: true, LiveReason: "no-interface", Interface: []string{"nwg1"}},
			{ID: "g2", Name: "Other", Enable: true, Live: true},
		},
		detail: []fircpkg.GroupDetail{
			{ID: "g1", Rules: make([]fircpkg.GroupRule, 2), Lists: make([]fircpkg.GroupList, 1)},
		},
	}
	r := &Runner{deps: Deps{Firc: f, FircDetect: readyDetect}}
	got := r.collectFirc(context.Background())
	want := []FircGroupInfo{
		{Name: "T8", Enabled: true, LiveReason: "no-interface", Interfaces: []string{"nwg1"}, Rules: 2, Lists: 1},
		{Name: "Other", Enabled: true, Live: true},
	}
	if got == nil || !reflect.DeepEqual(got.Groups, want) {
		t.Fatalf("groups = %+v", got)
	}
}

func TestCollectFirc_Unavailable(t *testing.T) {
	r := &Runner{deps: Deps{Firc: &fakeFirc{briefErr: errors.New("boom")}, FircDetect: readyDetect}}
	got := r.collectFirc(context.Background())
	if got == nil || got.Error != "boom" || got.Groups != nil {
		t.Fatalf("got %+v", got)
	}
}

func TestCollectFirc_PackageState(t *testing.T) {
	f := &fakeFirc{}
	r := &Runner{deps: Deps{Firc: f, FircDetect: readyDetect}}
	got := r.collectFirc(context.Background())
	if got.State != "ready" || got.Version != "0.9.2" {
		t.Fatalf("got %+v", got)
	}

	f = &fakeFirc{}
	r = &Runner{deps: Deps{Firc: f, FircDetect: func() (fircpkg.Info, error) {
		return fircpkg.Info{State: fircpkg.StateAbsent}, nil
	}}}
	got = r.collectFirc(context.Background())
	if got.State != "absent" || got.Error != "" || f.calls != 0 {
		t.Fatalf("got %+v, calls %d", got, f.calls)
	}
}

func TestCollectFirc_NilDep(t *testing.T) {
	r := &Runner{}
	if got := r.collectFirc(context.Background()); got != nil {
		t.Fatalf("got %+v", got)
	}
}

func TestAnonymize_FircGroupHostname(t *testing.T) {
	report := &Report{Firc: &FircInfo{Groups: []FircGroupInfo{{Name: "vpn.example.com"}}}}
	anonymize(report)
	b, _ := json.Marshal(report)
	if strings.Contains(string(b), "vpn.example.com") {
		t.Fatalf("hostname leaked: %s", b)
	}
}
