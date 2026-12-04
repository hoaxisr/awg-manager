package api

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
)

type bandwidthPresence struct{ fakePresenceProbe }

func (*bandwidthPresence) SupportsBandwidthTest(context.Context) (bool, error) { return true, nil }

func TestSubscriptionBandwidthRoundTrip(t *testing.T) {
	svc, subID := seedSubscriptionWithGroups(t, 2)
	h := NewSubscriptionHandler(svc, &bandwidthPresence{})
	b := &SubscriptionBandwidthTestDTO{URL: "https://example.org/file", MinKbps: 1200, MaxBytes: 65536, TimeoutSec: 8, IntervalSec: 300}
	tuning := &SubscriptionURLTestDTO{BandwidthTest: b}
	req := CreateSubscriptionGroupRequest{Label: "backup", Mode: "fallback", URLTest: tuning, UseSubscriptionIDs: []string{subID}, Enabled: true}
	check := func(status int, rr *httptest.ResponseRecorder) {
		t.Helper()
		if rr.Code != status {
			t.Fatalf("HTTP %d: %s", rr.Code, rr.Body.String())
		}
	}
	rr := postGroupCreate(t, h, req)
	check(http.StatusOK, rr)
	var group SubscriptionGroupResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &group); err != nil {
		t.Fatal(err)
	}
	if got := group.Data.URLTest.BandwidthTest; got == nil || *got != *b {
		t.Fatalf("group settings: %+v", got)
	}
	g, err := svc.GetGroup(group.Data.ID)
	if err != nil {
		t.Fatal(err)
	}
	verify := func(data json.RawMessage) {
		t.Helper()
		var out struct {
			Bandwidth map[string]any `json:"bandwidth_test"`
		}
		if err := json.Unmarshal(data, &out); err != nil {
			t.Fatal(err)
		}
		bw := out.Bandwidth
		if len(bw) != 5 || bw["url"] != b.URL || bw["min_kbps"] != float64(b.MinKbps) || bw["max_bytes"] != float64(b.MaxBytes) || bw["timeout"] != "8s" || bw["interval"] != "300s" {
			t.Fatalf("engine config: %s", data)
		}
	}
	verify(subscription.BuildAggregateGroupOutbound(*g, []string{"proxy"}))
	mode := "urltest"
	update := func(tuning *SubscriptionURLTestDTO) *httptest.ResponseRecorder {
		t.Helper()
		body, err := json.Marshal(UpdateSubscriptionRequest{Mode: &mode, URLTest: tuning})
		if err != nil {
			t.Fatal(err)
		}
		r := httptest.NewRequest(http.MethodPut, "/?id="+subID, strings.NewReader(string(body)))
		rr := httptest.NewRecorder()
		h.Update(rr, r)
		return rr
	}
	check(http.StatusOK, update(tuning))
	sub, err := svc.Get(subID)
	if err != nil {
		t.Fatal(err)
	}
	verify(subscription.BuildGroupOutbound(*sub, sub.MemberTags, ""))
	if got := urlTestConfigToDTO(sub.EffectiveURLTest()).BandwidthTest; got == nil || *got != *b {
		t.Fatalf("subscription settings: %+v", got)
	}
	b.URL = ""
	check(http.StatusOK, update(tuning))
	sub, err = svc.Get(subID)
	if err != nil {
		t.Fatal(err)
	}
	if got := sub.EffectiveURLTest().BandwidthTest.URL; got != "https://speed.cloudflare.com/__down?bytes=4194304" {
		t.Fatalf("default bandwidth URL: %q", got)
	}
	h.presence = &fakePresenceProbe{installed: true}
	check(http.StatusPreconditionFailed, postGroupCreate(t, h, req))
	check(http.StatusPreconditionFailed, update(tuning))
	b.MaxBytes = 1
	check(http.StatusBadRequest, postGroupCreate(t, h, req))
	if len(svc.ListGroups()) != 1 {
		t.Fatal("rejected group was persisted")
	}
	check(http.StatusOK, update(&SubscriptionURLTestDTO{}))
	sub, err = svc.Get(subID)
	if err != nil {
		t.Fatal(err)
	}
	if raw := subscription.BuildGroupOutbound(*sub, sub.MemberTags, ""); strings.Contains(string(raw), "bandwidth_test") {
		t.Fatalf("disabled option persisted in %s", raw)
	}
}
