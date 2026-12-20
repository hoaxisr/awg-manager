package singbox

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func newClashTestServer(t *testing.T, chains [][]string, version http.HandlerFunc) (*httptest.Server, *atomic.Int32) {
	t.Helper()
	var hits atomic.Int32
	mux := http.NewServeMux()
	mux.HandleFunc("/connections", func(w http.ResponseWriter, r *http.Request) {
		conns := make([]ClashConnection, len(chains))
		for i := range chains {
			conns[i].Chains = append([]string{}, chains[i]...)
		}
		_ = json.NewEncoder(w).Encode(map[string]any{"connections": conns})
	})
	mux.HandleFunc("/version", func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		version(w, r)
	})
	srv := httptest.NewServer(mux)
	t.Cleanup(srv.Close)
	return srv, &hits
}

func clashTestAddr(srv *httptest.Server) string {
	return strings.TrimPrefix(srv.URL, "http://")
}

func writeClashTestVersion(w http.ResponseWriter, version string) {
	_ = json.NewEncoder(w).Encode(map[string]string{"version": version})
}

func sameConnectionChains(got []ClashConnection, want [][]string) bool {
	if len(got) != len(want) {
		return false
	}
	for i := range want {
		if !slices.Equal(got[i].Chains, want[i]) {
			return false
		}
	}
	return true
}

func TestGetConnectionsContextVersionAndOrder(t *testing.T) {
	original := [][]string{{"selector", "exit"}}
	reversed := [][]string{{"exit", "selector"}}
	cases := []struct {
		name    string
		version string
		handler http.HandlerFunc
		reverse bool
	}{
		{name: "core exact", version: "awgm-core", reverse: true},
		{name: "core space", version: "awgm-core 1.0", reverse: true},
		{name: "core dash other", version: "awgm-core-other"},
		{name: "core word suffix", version: "awgm-core2"},
		{name: "core dot suffix", version: "awgm-core.1"},
		{name: "sing-box", version: "sing-box 1.14.0"},
		{name: "sing-box core suffix", version: "sing-box 1.14.0-awgm-core.1"},
		{name: "status 500", handler: func(w http.ResponseWriter, r *http.Request) {
			w.WriteHeader(http.StatusInternalServerError)
		}},
		{name: "malformed json", handler: func(w http.ResponseWriter, r *http.Request) {
			_, _ = io.WriteString(w, "{")
		}},
		{name: "oversized", handler: func(w http.ResponseWriter, r *http.Request) {
			writeClashTestVersion(w, "awgm-core "+strings.Repeat("x", connectionVersionLimit))
		}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			handler := tc.handler
			if handler == nil {
				handler = func(w http.ResponseWriter, r *http.Request) {
					writeClashTestVersion(w, tc.version)
				}
			}
			srv, hits := newClashTestServer(t, original, handler)
			got, err := NewClashClient(clashTestAddr(srv)).GetConnectionsContext(context.Background())
			if err != nil {
				t.Fatal(err)
			}
			want := original
			if tc.reverse {
				want = reversed
			}
			if !sameConnectionChains(got, want) {
				t.Fatalf("chains = %v, want %v", got[0].Chains, want[0])
			}
			if hits.Load() != 1 {
				t.Fatalf("version requests = %d, want 1", hits.Load())
			}
		})
	}
}

func TestGetConnectionsContextEngineSwitch(t *testing.T) {
	original := [][]string{{"selector", "exit"}}
	var version atomic.Value
	version.Store("awgm-core")
	srv, hits := newClashTestServer(t, original, func(w http.ResponseWriter, r *http.Request) {
		writeClashTestVersion(w, version.Load().(string))
	})
	c := NewClashClient(clashTestAddr(srv))
	for i, reverse := range []bool{true, false, true} {
		switch i {
		case 1:
			version.Store("sing-box 1.14.0")
		case 2:
			version.Store("awgm-core 2.0")
		}
		got, err := c.GetConnectionsContext(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		want := original
		if reverse {
			want = [][]string{{"exit", "selector"}}
		}
		if !sameConnectionChains(got, want) {
			t.Fatalf("call %d: chains = %v, want %v", i, got[0].Chains, want[0])
		}
	}
	if hits.Load() != 3 {
		t.Fatalf("version requests = %d, want 3", hits.Load())
	}
}

func TestGetConnectionsContextSkipsVersion(t *testing.T) {
	t.Run("short chains", func(t *testing.T) {
		original := [][]string{{}, {"direct"}}
		srv, hits := newClashTestServer(t, original, func(w http.ResponseWriter, r *http.Request) {
			writeClashTestVersion(w, "awgm-core 1.0")
		})
		got, err := NewClashClient(clashTestAddr(srv)).GetConnectionsContext(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		if !sameConnectionChains(got, original) {
			t.Fatalf("chains = %v, want %v", got, original)
		}
		if hits.Load() != 0 {
			t.Fatalf("version requests = %d, want 0", hits.Load())
		}
	})

	t.Run("over 8192 connections", func(t *testing.T) {
		var body strings.Builder
		body.WriteString(`{"connections":[`)
		for i := 0; i < 8193; i++ {
			if i > 0 {
				body.WriteByte(',')
			}
			body.WriteString(`{"chains":["selector","exit"]}`)
		}
		body.WriteString(`]}`)
		var hits atomic.Int32
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path == "/version" {
				hits.Add(1)
				writeClashTestVersion(w, "awgm-core 1.0")
				return
			}
			_, _ = io.WriteString(w, body.String())
		}))
		t.Cleanup(srv.Close)
		got, err := NewClashClient(clashTestAddr(srv)).GetConnectionsContext(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		if len(got) != 8193 || !slices.Equal(got[0].Chains, []string{"selector", "exit"}) {
			t.Fatalf("connections = %d, first chains = %v", len(got), got[0].Chains)
		}
		if hits.Load() != 0 {
			t.Fatalf("version requests = %d, want 0", hits.Load())
		}
	})
}

func TestGetConnectionsMCPDoesNotProbeOrReverse(t *testing.T) {
	original := [][]string{{"selector", "exit"}}
	srv, hits := newClashTestServer(t, original, func(w http.ResponseWriter, r *http.Request) {
		writeClashTestVersion(w, "awgm-core 1.0")
	})
	got, err := NewClashClient(clashTestAddr(srv)).GetConnections()
	if err != nil {
		t.Fatal(err)
	}
	if !sameConnectionChains(got, original) {
		t.Fatalf("chains = %v, want %v", got[0].Chains, original[0])
	}
	if hits.Load() != 0 {
		t.Fatalf("version requests = %d, want 0", hits.Load())
	}
}

type closeCheckTransport struct {
	base      http.RoundTripper
	mu        sync.Mutex
	open      bool
	version   bool
	violation bool
}

func (tr *closeCheckTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	if req.URL.Path == "/version" {
		tr.mu.Lock()
		tr.version = true
		tr.violation = tr.violation || tr.open
		tr.mu.Unlock()
	}
	resp, err := tr.base.RoundTrip(req)
	if err == nil && req.URL.Path == "/connections" {
		tr.mu.Lock()
		tr.open = true
		tr.mu.Unlock()
		resp.Body = &closeCheckBody{ReadCloser: resp.Body, tr: tr}
	}
	return resp, err
}

type closeCheckBody struct {
	io.ReadCloser
	tr *closeCheckTransport
}

func (b *closeCheckBody) Close() error {
	b.tr.mu.Lock()
	b.tr.open = false
	b.tr.mu.Unlock()
	return b.ReadCloser.Close()
}

func TestGetConnectionsContextClosesBodyBeforeVersion(t *testing.T) {
	srv, _ := newClashTestServer(t, [][]string{{"selector", "exit"}}, func(w http.ResponseWriter, r *http.Request) {
		writeClashTestVersion(w, "awgm-core 1.0")
	})
	base := srv.Client().Transport
	if base == nil {
		base = http.DefaultTransport
	}
	tr := &closeCheckTransport{base: base}
	c := NewClashClient(clashTestAddr(srv))
	c.http = &http.Client{Timeout: 5 * time.Second, Transport: tr}
	if _, err := c.GetConnectionsContext(context.Background()); err != nil {
		t.Fatal(err)
	}
	tr.mu.Lock()
	defer tr.mu.Unlock()
	if !tr.version || tr.violation {
		t.Fatalf("version called=%v, body open at version=%v", tr.version, tr.violation)
	}
}

func TestGetConnectionsContextPinsAddressForVersion(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	var coreHits, boxHits atomic.Int32
	coreSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/connections":
			close(started)
			<-release
			_, _ = io.WriteString(w, `{"connections":[{"chains":["selector","exit"]}]}`)
		case "/version":
			coreHits.Add(1)
			writeClashTestVersion(w, "awgm-core 1.0")
		}
	}))
	t.Cleanup(coreSrv.Close)
	boxSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/version" {
			boxHits.Add(1)
			writeClashTestVersion(w, "sing-box 1.14.0")
			return
		}
		http.NotFound(w, r)
	}))
	t.Cleanup(boxSrv.Close)

	c := NewClashClient(clashTestAddr(coreSrv))
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	type result struct {
		conns []ClashConnection
		err   error
	}
	resCh := make(chan result, 1)
	go func() {
		conns, err := c.GetConnectionsContext(ctx)
		resCh <- result{conns, err}
	}()
	select {
	case <-started:
	case <-ctx.Done():
		t.Fatal("connections request did not start")
	}
	c.SetAddress(clashTestAddr(boxSrv))
	close(release)
	var res result
	select {
	case res = <-resCh:
	case <-ctx.Done():
		t.Fatal("GetConnectionsContext did not finish")
	}
	if res.err != nil {
		t.Fatal(res.err)
	}
	if !sameConnectionChains(res.conns, [][]string{{"exit", "selector"}}) {
		t.Fatalf("chains = %v, want [exit selector]", res.conns[0].Chains)
	}
	if coreHits.Load() != 1 || boxHits.Load() != 0 {
		t.Fatalf("version requests = core:%d box:%d, want 1:0", coreHits.Load(), boxHits.Load())
	}
}
