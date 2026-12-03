package testing

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestParseIPv4(t *testing.T) {
	valid := []string{"1.1.1.1", "198.51.100.10", "10.0.0.1"}
	for _, s := range valid {
		if got, ok := parseIPv4(s); !ok || got != s {
			t.Errorf("parseIPv4(%q) = (%q, %v), want (%q, true)", s, got, ok, s)
		}
	}
	invalid := []string{"", "not-an-ip", "2001:db8::1", "::1", "::ffff:198.51.100.10"}
	for _, s := range invalid {
		if got, ok := parseIPv4(s); ok {
			t.Errorf("parseIPv4(%q) = (%q, true), want false", s, got)
		}
	}
}

func TestGetWANIPBound_PrefersIPv4OverIPv6(t *testing.T) {
	v6Srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte("2001:db8::1\n"))
	}))
	defer v6Srv.Close()

	v4Srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte("198.51.100.42\n"))
	}))
	defer v4Srv.Close()

	orig := defaultIPCheckServices
	defaultIPCheckServices = []IPCheckService{
		{Label: "v6-only", URL: v6Srv.URL},
		{Label: "v4-ok", URL: v4Srv.URL},
	}
	t.Cleanup(func() { defaultIPCheckServices = orig })

	got, err := GetWANIPBound(context.Background(), "", nil)
	if err != nil {
		t.Fatalf("GetWANIPBound returned error: %v", err)
	}
	if got != "198.51.100.42" {
		t.Fatalf("GetWANIPBound = %q, want 198.51.100.42", got)
	}
}

func TestGetWANIPBound_IPv4FallbackAndIPv6OnlyWAN(t *testing.T) {
	v6Srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte("2001:db8::1"))
	}))
	defer v6Srv.Close()

	orig := defaultIPCheckServices
	defaultIPCheckServices = []IPCheckService{{Label: "v6-only", URL: v6Srv.URL}}
	t.Cleanup(func() { defaultIPCheckServices = orig })

	// 1. When IPv4 probe fails but local NDMS fallback has IPv4, prefer IPv4 over IPv6 probe.
	got, err := GetWANIPBound(context.Background(), "", func(context.Context) (string, error) {
		return "203.0.113.7", nil
	})
	if err != nil || got != "203.0.113.7" {
		t.Fatalf("expected IPv4 fallback 203.0.113.7, got %q err=%v", got, err)
	}

	// 2. On IPv6-only WAN (no IPv4 from probes or NDMS fallback), fall back to dual-stack probe IPv6.
	gotV6, err := GetWANIPBound(context.Background(), "", func(context.Context) (string, error) {
		return "", errors.New("interface ISP has no IPv4 address")
	})
	if err != nil || gotV6 != "2001:db8::1" {
		t.Fatalf("expected IPv6-only WAN fallback 2001:db8::1, got %q err=%v", gotV6, err)
	}

	// 3. When external probes fail completely, a pure IPv6 fallback address is accepted (but ::ffff: mapped is not).
	defaultIPCheckServices = nil
	gotV6FB, err := GetWANIPBound(context.Background(), "", func(context.Context) (string, error) {
		return "2001:db8::2", nil
	})
	if err != nil || gotV6FB != "2001:db8::2" {
		t.Fatalf("expected IPv6 fallback 2001:db8::2, got %q err=%v", gotV6FB, err)
	}
	if bad, err := GetWANIPBound(context.Background(), "", func(context.Context) (string, error) {
		return "::ffff:203.0.113.7", nil
	}); err == nil {
		t.Fatalf("expected error for IPv4-mapped IPv6 fallback, got %q", bad)
	}
}
