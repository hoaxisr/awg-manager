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

func (*bandwidthPresence) HasCapability(context.Context, string) bool { return true }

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

func TestValidateBandwidthTestBounds(t *testing.T) {
	h := &SubscriptionHandler{presence: &bandwidthPresence{}}
	valid := func() SubscriptionBandwidthTestDTO {
		return SubscriptionBandwidthTestDTO{URL: "https://example.org/file", MinKbps: 1, MaxBytes: 16384, TimeoutSec: 1, IntervalSec: 30}
	}
	cases := []struct {
		name string
		edit func(*SubscriptionBandwidthTestDTO)
		ok   bool
	}{
		{"lower bounds", func(*SubscriptionBandwidthTestDTO) {}, true},
		{"upper bounds", func(b *SubscriptionBandwidthTestDTO) {
			b.URL, b.MaxBytes, b.TimeoutSec, b.IntervalSec = "http://example.org/file", 4194304, 60, 86400
		}, true},
		{"ftp scheme", func(b *SubscriptionBandwidthTestDTO) { b.URL = "ftp://example.org/file" }, false},
		{"userinfo", func(b *SubscriptionBandwidthTestDTO) { b.URL = "https://user:pass@example.org/file" }, false},
		{"empty host", func(b *SubscriptionBandwidthTestDTO) { b.URL = "https:///file" }, false},
		{"zero min speed", func(b *SubscriptionBandwidthTestDTO) { b.MinKbps = 0 }, false},
		{"timeout 0", func(b *SubscriptionBandwidthTestDTO) { b.TimeoutSec = 0 }, false},
		{"timeout 61", func(b *SubscriptionBandwidthTestDTO) { b.TimeoutSec = 61 }, false},
		{"interval 29", func(b *SubscriptionBandwidthTestDTO) { b.IntervalSec = 29 }, false},
		{"interval 86401", func(b *SubscriptionBandwidthTestDTO) { b.IntervalSec = 86401 }, false},
		{"bytes 16383", func(b *SubscriptionBandwidthTestDTO) { b.MaxBytes = 16383 }, false},
		{"bytes 4194305", func(b *SubscriptionBandwidthTestDTO) { b.MaxBytes = 4194305 }, false},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			b := valid()
			tc.edit(&b)
			rr := httptest.NewRecorder()
			r := httptest.NewRequest(http.MethodPost, "/", nil)
			got := h.validateBandwidthTest(rr, r, subscription.ModeURLTest, &SubscriptionURLTestDTO{BandwidthTest: &b})
			if got != tc.ok {
				t.Fatalf("ok=%v, want %v (HTTP %d: %s)", got, tc.ok, rr.Code, rr.Body.String())
			}
			if !tc.ok && rr.Code != http.StatusBadRequest {
				t.Fatalf("HTTP %d, want 400", rr.Code)
			}
		})
	}
}

// A selector never runs the probe: its bandwidthTest is dropped instead of
// failing with 412 on a binary without the capability.
func TestBandwidthTestIgnoredForSelector(t *testing.T) {
	svc, subID := seedSubscriptionWithGroups(t, 2)
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})
	bad := func() *SubscriptionURLTestDTO {
		return &SubscriptionURLTestDTO{BandwidthTest: &SubscriptionBandwidthTestDTO{URL: "ftp://x", MaxBytes: 1}}
	}
	send := func(method string, handler http.HandlerFunc, query string, body any) {
		t.Helper()
		raw, err := json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
		rr := httptest.NewRecorder()
		handler(rr, httptest.NewRequest(method, "/"+query, strings.NewReader(string(raw))))
		if rr.Code != http.StatusOK {
			t.Fatalf("HTTP %d: %s", rr.Code, rr.Body.String())
		}
	}

	send(http.MethodPost, h.Create, "", CreateSubscriptionRequest{
		Label:   "manual",
		Inline:  "vless://aaaaaaaa-bbbb-cccc-dddd-000000000099@h9.example:443?security=tls#m9",
		Mode:    "selector",
		URLTest: bad(),
	})
	send(http.MethodPut, h.Update, "?id="+subID, UpdateSubscriptionRequest{URLTest: bad()})
	sub, err := svc.Get(subID)
	if err != nil {
		t.Fatal(err)
	}
	if sub.URLTest != nil && sub.URLTest.BandwidthTest.URL != "" {
		t.Fatalf("selector kept bandwidth test: %+v", sub.URLTest.BandwidthTest)
	}

	rr := postGroupCreate(t, h, CreateSubscriptionGroupRequest{Label: "manual", Mode: "selector", URLTest: bad(), UseSubscriptionIDs: []string{subID}, Enabled: true})
	if rr.Code != http.StatusOK {
		t.Fatalf("group create HTTP %d: %s", rr.Code, rr.Body.String())
	}
	var group SubscriptionGroupResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &group); err != nil {
		t.Fatal(err)
	}
	send(http.MethodPut, h.UpdateGroup, "?id="+group.Data.ID, UpdateSubscriptionGroupRequest{URLTest: bad()})
	g, err := svc.GetGroup(group.Data.ID)
	if err != nil {
		t.Fatal(err)
	}
	if g.URLTest != nil && g.URLTest.BandwidthTest.URL != "" {
		t.Fatalf("selector group kept bandwidth test: %+v", g.URLTest.BandwidthTest)
	}
}
