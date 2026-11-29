package testing

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestIsValidIPv4(t *testing.T) {
	valid := []string{"1.1.1.1", "198.51.100.10", "10.0.0.1"}
	for _, s := range valid {
		if !isValidIPv4(s) {
			t.Errorf("isValidIPv4(%q) = false, want true", s)
		}
	}
	invalid := []string{"", "not-an-ip", "2001:db8::1", "::1", "::ffff:198.51.100.10"}
	for _, s := range invalid {
		if isValidIPv4(s) {
			t.Errorf("isValidIPv4(%q) = true, want false", s)
		}
	}
}

func TestGetWANIPBound_RejectsIPv6AndUsesIPv4Service(t *testing.T) {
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

func TestGetWANIPBound_RejectsIPv6Fallback(t *testing.T) {
	v6Srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte("2001:db8::1"))
	}))
	defer v6Srv.Close()

	orig := defaultIPCheckServices
	defaultIPCheckServices = []IPCheckService{{Label: "v6-only", URL: v6Srv.URL}}
	t.Cleanup(func() { defaultIPCheckServices = orig })

	if got, err := GetWANIPBound(context.Background(), "", func(context.Context) (string, error) {
		return "2001:db8::2", nil
	}); err == nil {
		t.Fatalf("expected error when both probe and fallback return IPv6, got %q", got)
	}

	got, err := GetWANIPBound(context.Background(), "", func(context.Context) (string, error) {
		return "203.0.113.7", nil
	})
	if err != nil || got != "203.0.113.7" {
		t.Fatalf("expected IPv4 fallback 203.0.113.7, got %q err=%v", got, err)
	}
}
