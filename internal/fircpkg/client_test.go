package fircpkg

import (
	"context"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"reflect"
	"testing"
	"time"
)

// serveSocket — поддельный демон на unix-сокете. Путь короткий: у sun_path
// предел 108 байт, а t.TempDir() бывает длиннее.
func serveSocket(t *testing.T, h http.HandlerFunc) string {
	t.Helper()
	dir, err := os.MkdirTemp("", "fc")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(dir) })
	sock := filepath.Join(dir, "s")
	l, err := net.Listen("unix", sock)
	if err != nil {
		t.Fatal(err)
	}
	srv := &http.Server{Handler: h}
	go func() { _ = srv.Serve(l) }()
	t.Cleanup(func() { _ = srv.Close() })
	return sock
}

func TestClient_Groups_MarkAndLive(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet || r.URL.RequestURI() != "/api/v1/groups" {
			t.Errorf("unexpected %s %s", r.Method, r.URL)
		}
		_, _ = w.Write([]byte(`{"groups":[
			{"id":"a1","name":"VPN","mark":4097,"enable":true,"live":true,"active":"tun1","interface":["tun0","tun1"]},
			{"id":"b2","name":"","enable":false,"live":false,"liveReason":"disabled","interface":"tun2"}
		]}`))
	})
	got, err := NewClient(sock).Groups(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	want := []GroupBrief{
		{ID: "a1", Name: "VPN", Mark: 4097, Enable: true, Live: true, Active: "tun1", Interface: []string{"tun0", "tun1"}},
		{ID: "b2", LiveReason: "disabled", Interface: []string{"tun2"}},
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("groups = %+v, want %+v", got, want)
	}
}

func TestClient_TunnelsAndState(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.RequestURI() {
		case "/api/v1/tunnels":
			_, _ = w.Write([]byte(`{"tunnels":[{"id":"t1","device":"tunvless0","description":"NL","enable":true,"sources":[]}]}`))
		case "/api/v1/tunnels/state":
			_, _ = w.Write([]byte(`{"tunnels":[{"id":"t1","device":"tunvless0","status":"up","nodes":[]}]}`))
		default:
			http.NotFound(w, r)
		}
	})
	c := NewClient(sock)
	tuns, err := c.Tunnels(context.Background())
	if err != nil || !reflect.DeepEqual(tuns, []Tunnel{{ID: "t1", Device: "tunvless0", Description: "NL", Enable: true}}) {
		t.Fatalf("tunnels = %+v, %v", tuns, err)
	}
	states, err := c.TunnelsState(context.Background())
	if err != nil || !reflect.DeepEqual(states, []TunnelState{{ID: "t1", Device: "tunvless0", Status: "up"}}) {
		t.Fatalf("state = %+v, %v", states, err)
	}
}

func TestClient_HTTPErrorIsError(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, _ *http.Request) {
		http.Error(w, `{"error":"boom"}`, http.StatusServiceUnavailable)
	})
	if got, err := NewClient(sock).Groups(context.Background()); err == nil {
		t.Fatalf("want error on 503, got %+v", got)
	}
}

func TestClient_TimeoutIsError(t *testing.T) {
	release := make(chan struct{})
	sock := serveSocket(t, func(_ http.ResponseWriter, r *http.Request) {
		select {
		case <-release:
		case <-r.Context().Done():
		}
	})
	defer close(release)
	c := NewClient(sock)
	c.http.Timeout = 50 * time.Millisecond
	start := time.Now()
	if _, err := c.Tunnels(context.Background()); err == nil {
		t.Fatal("want timeout error")
	}
	if d := time.Since(start); d > 10*time.Second {
		t.Fatalf("call took %s", d)
	}
}

func TestClient_DaemonDownIsError(t *testing.T) {
	sock := filepath.Join(t.TempDir(), "missing.sock")
	c := NewClient(sock)
	if _, err := c.Groups(context.Background()); err == nil {
		t.Fatal("want error when socket is absent")
	}
	if _, err := c.TunnelsState(context.Background()); err == nil {
		t.Fatal("want error when socket is absent")
	}
}
