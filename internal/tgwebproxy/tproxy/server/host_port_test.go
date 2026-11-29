package server

import (
	"bytes"
	"encoding/hex"
	"net/http"
	"net/http/httptest"
	"net/url"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/tgwebproxy/tproxy/config"
)

func TestMatchPublicHost(t *testing.T) {
	cases := []struct {
		reqHost string
		pubHost string
		want    bool
	}{
		{testHost, testHost, true},
		{testHost + ":443", testHost, true},
		{testHost + ":8443", testHost, true},
		{testHost + ":5443", testHost, true},
		{testHost + ":1", testHost, true},
		{testHost + ":65535", testHost, true},
		{testHost + ":0", testHost, false},
		{testHost + ":0443", testHost, false},
		{testHost + ":65536", testHost, false},
		{testHost + ":999999", testHost, false},
		{testHost + ":", testHost, false},
		{testHost + ":abc", testHost, false},
		{testHost + ".", testHost, false},
		{"PROXY.EXAMPLE.COM", testHost, false},
		{"PROXY.EXAMPLE.COM:8443", testHost, false},
		{"wrong.example:8443", testHost, false},
		{"", testHost, false},
		{testHost, "", false},
		{"", "", false},
	}
	for _, tc := range cases {
		if got := matchPublicHost(tc.reqHost, tc.pubHost); got != tc.want {
			t.Errorf("matchPublicHost(%q, %q) = %v, want %v", tc.reqHost, tc.pubHost, got, tc.want)
		}
	}
}

func TestBridgeAcceptsNonDefaultPortHostHeader(t *testing.T) {
	backend := startEchoBackend(t)
	application, _ := newTestServer(t, backend)
	defer application.Shutdown()
	hosted := httptest.NewServer(application.Handler())
	defer hosted.Close()

	secret, _ := hex.DecodeString("000102030405060708090a0b0c0d0e0f")
	capability := config.CapabilityString(config.DeriveCapability(testHost, "", secret))
	targetURL := hosted.URL + "/?bridge=" + url.QueryEscape(capability)

	// Valid non-443 Host header (e.g. Keenetic ip http ssl port 8443 with preserve-host).
	reqOK := request(t, http.MethodGet, targetURL, nil, "")
	reqOK.Host = testHost + ":8443"
	respOK := perform(t, hosted.Client(), reqOK)
	bodyOK := readResponse(t, respOK)
	if respOK.StatusCode != http.StatusOK || !bytes.Contains(bodyOK, []byte("tproxy-init")) {
		t.Fatalf("expected 200 bridge page for Host %q, got status=%d", reqOK.Host, respOK.StatusCode)
	}

	// Uppercase / invalid port / wrong host remain rejected with 404.
	for _, badHost := range []string{"PROXY.EXAMPLE.COM:8443", testHost + ":0", testHost + ":0443", "wrong.example:8443"} {
		reqBad := request(t, http.MethodGet, targetURL, nil, "")
		reqBad.Host = badHost
		respBad := perform(t, hosted.Client(), reqBad)
		_ = readResponse(t, respBad)
		if respBad.StatusCode != http.StatusNotFound {
			t.Fatalf("expected 404 for Host %q, got %d", badHost, respBad.StatusCode)
		}
	}
}
