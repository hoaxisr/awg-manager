package api

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/keendnscloud"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func TestNormalizeKeenDNSCloudInterface(t *testing.T) {
	cases := []struct {
		in   string
		want string
	}{
		{"OpkgTun11", "opkgtun11"},
		{"  OpkgTun0  ", "opkgtun0"},
		{"Proxy0", "t2s0"},
		{"Wireguard2", "nwg2"},
		{"opkgtun10", "opkgtun10"},
		{"t2s0", "t2s0"},
		{"tunvless0", "tunvless0"},
		{"Bridge0", "Bridge0"},
		{"", ""},
	}
	for _, tc := range cases {
		if got := NormalizeKeenDNSCloudInterface(tc.in); got != tc.want {
			t.Errorf("NormalizeKeenDNSCloudInterface(%q) = %q, want %q", tc.in, got, tc.want)
		}
	}
}

func TestKeenDNSCloudHandlerNormalizesLegacyNDMSInterface(t *testing.T) {
	dir := t.TempDir()
	settings := storage.NewSettingsStore(dir)
	if err := settings.Update(func(s *storage.Settings) error {
		s.KeenDNSCloud = &storage.KeenDNSCloudSettings{Enabled: true, Interface: "OpkgTun11"}
		return nil
	}); err != nil {
		t.Fatalf("seed settings: %v", err)
	}

	var (
		mu          sync.Mutex
		usableCalls []string
		runCalls    []string
	)
	mgr := keendnscloud.New(keendnscloud.Deps{
		Run: func(_ context.Context, _ string, name string, args ...string) error {
			mu.Lock()
			runCalls = append(runCalls, name+" "+strings.Join(args, " "))
			mu.Unlock()
			return nil
		},
		Usable: func(name string) bool {
			mu.Lock()
			usableCalls = append(usableCalls, name)
			mu.Unlock()
			return name == "opkgtun11" || name == "t2s0"
		},
	})
	h := NewKeenDNSCloudHandler(settings, mgr, func(context.Context) []KeenDNSCloudCandidate {
		return []KeenDNSCloudCandidate{{Iface: "opkgtun11", Label: "WARP MASQUE DME", Up: true}}
	})

	// MCP Data() and HTTP GET both normalize legacy OpkgTun11 -> opkgtun11.
	if got := h.Data(context.Background()).Interface; got != "opkgtun11" {
		t.Fatalf("Data().Interface = %q, want opkgtun11", got)
	}
	rec := httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodGet, "/api/keendns-cloud", nil)
	h.Handle(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET status = %d: %s", rec.Code, rec.Body.String())
	}
	var getResp KeenDNSCloudResponse
	if err := json.Unmarshal(rec.Body.Bytes(), &getResp); err != nil {
		t.Fatalf("decode GET: %v", err)
	}
	if getResp.Data.Interface != "opkgtun11" {
		t.Fatalf("GET interface = %q, want opkgtun11", getResp.Data.Interface)
	}

	// PUT with enabled:true normalizes NDMS name Proxy0 -> t2s0 before persisting and applying rules.
	recPut := httptest.NewRecorder()
	reqPut := httptest.NewRequest(http.MethodPut, "/api/keendns-cloud", bytes.NewBufferString(`{"enabled":true,"interface":"Proxy0"}`))
	h.Handle(recPut, reqPut)
	if recPut.Code != http.StatusOK {
		t.Fatalf("PUT status = %d: %s", recPut.Code, recPut.Body.String())
	}
	st, err := settings.Get()
	if err != nil {
		t.Fatalf("settings.Get: %v", err)
	}
	if st.KeenDNSCloud == nil || st.KeenDNSCloud.Interface != "t2s0" {
		t.Fatalf("persisted interface = %+v, want t2s0", st.KeenDNSCloud)
	}
	mu.Lock()
	sawT2s0Usable := false
	for _, u := range usableCalls {
		if u == "Proxy0" {
			t.Fatalf("Usable received unnormalized NDMS name %q", u)
		}
		if u == "t2s0" {
			sawT2s0Usable = true
		}
	}
	sawT2s0Rule := false
	for _, rc := range runCalls {
		if strings.Contains(rc, "Proxy0") {
			t.Fatalf("Run received unnormalized NDMS name in %q", rc)
		}
		if strings.Contains(rc, "t2s0") {
			sawT2s0Rule = true
		}
	}
	mu.Unlock()
	if !sawT2s0Usable || !sawT2s0Rule {
		t.Fatalf("expected Usable and Run to receive normalized t2s0 (usable=%v run=%v)", sawT2s0Usable, sawT2s0Rule)
	}
}
