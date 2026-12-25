package fircpkg

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"reflect"
	"strings"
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
	if err != nil || !reflect.DeepEqual(tuns, []Tunnel{{ID: "t1", Device: "tunvless0", Description: "NL", Enable: true, Sources: []TunnelSource{}}}) {
		t.Fatalf("tunnels = %+v, %v", tuns, err)
	}
	states, err := c.TunnelsState(context.Background())
	if err != nil || !reflect.DeepEqual(states, []TunnelState{{ID: "t1", Device: "tunvless0", Status: "up", Nodes: []TunnelNodeState{}}}) {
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

// Формы ответов — как их разбирает интерфейс firc (frontend/src/lib/firc-ui:
// types.ts GroupSchema и Tunnel, data/events.svelte.ts).
func TestClient_GroupsWithRules(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet || r.URL.RequestURI() != "/api/v1/groups?with_rules=true" {
			t.Errorf("unexpected %s %s", r.Method, r.URL)
		}
		_, _ = w.Write([]byte(`{"groups":[{
			"id":"a0000001","name":"VPN","interface":"tun0","enable":true,
			"devices":{"allow":[],"deny":["192.168.1.50"]},
			"rules":[
				{"id":"d0000001","rule":"youtube.com","type":"namespace"},
				{"id":"d0000002","rule":"203.0.113.0/24","type":"subnet","enable":false,"proto":"tcp","ports":"443","comment":"office"}
			],
			"lists":[{"id":"b0000001","url":"https://lists.example/x","rulesTotal":1200,"lastUpdate":1765274400,"sync":{"state":"error","error":"boom"}}],
			"resolve":{"tunnel":true,"server":"1.1.1.1"}
		}]}`))
	})
	got, err := NewClient(sock).GroupsWithRules(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 1 {
		t.Fatalf("groups = %+v", got)
	}
	g := got[0]
	if g.ID != "a0000001" || !g.Enabled() || !reflect.DeepEqual([]string(g.Interface), []string{"tun0"}) || !reflect.DeepEqual(g.Devices.Deny, []string{"192.168.1.50"}) {
		t.Fatalf("group = %+v", g)
	}
	// Правило без "enable" включено: nil, а не false.
	if len(g.Rules) != 2 || g.Rules[0].Enable != nil || g.Rules[1].Enable == nil || *g.Rules[1].Enable || g.Rules[1].Ports != "443" || g.Rules[1].Comment != "office" {
		t.Fatalf("rules = %+v", g.Rules)
	}
	if len(g.Lists) != 1 || g.Lists[0].RulesTotal != 1200 || g.Lists[0].Sync.State != "error" || g.Lists[0].LastUpdate != 1765274400 {
		t.Fatalf("lists = %+v", g.Lists)
	}
	if !g.ResolvesViaTunnel() || g.Resolve.Server != "1.1.1.1" {
		t.Fatalf("resolve = %+v", g.Resolve)
	}
}

// Отсутствующие enable и resolve значат «включено» и «через туннель», как их
// читает интерфейс firc (types.ts: GroupSchema.enable, DEFAULT_RESOLVE);
// явное false остаётся false.
func TestClient_GroupDefaultsWhenFieldsAreAbsent(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte(`{"groups":[
			{"id":"a0000001","interface":"tun0","rules":[]},
			{"id":"a0000002","interface":"tun0","rules":[],"enable":false,"resolve":{"tunnel":false,"server":""}},
			{"id":"a0000003","interface":"tun0","rules":[],"resolve":{"server":"9.9.9.9"}}
		]}`))
	})
	got, err := NewClient(sock).GroupsWithRules(context.Background())
	if err != nil || len(got) != 3 {
		t.Fatalf("groups = %+v, %v", got, err)
	}
	for i, want := range []struct{ enabled, viaTunnel bool }{{true, true}, {false, false}, {true, true}} {
		if got[i].Enabled() != want.enabled || got[i].ResolvesViaTunnel() != want.viaTunnel {
			t.Errorf("group %s: enabled %v, via tunnel %v", got[i].ID, got[i].Enabled(), got[i].ResolvesViaTunnel())
		}
	}
}

// Ответ длиннее потолка — отдельная ошибка, а не «не разобрался JSON»:
// демон при этом здоров.
func TestClient_ResponseTooLargeIsItsOwnError(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte(`{"groups":[],"pad":"`))
		_, _ = w.Write(bytes.Repeat([]byte("x"), maxResponseBytes))
		_, _ = w.Write([]byte(`"}`))
	})
	if _, err := NewClient(sock).Groups(context.Background()); !errors.Is(err, ErrResponseTooLarge) {
		t.Fatalf("err = %v", err)
	}
}

func TestClient_Events(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet || r.URL.RequestURI() != "/api/v1/system/events?since=42" {
			t.Errorf("unexpected %s %s", r.Method, r.URL)
		}
		_, _ = w.Write([]byte(`{"next":45,"dropped":3,"boot":"b1","events":[
			{"seq":43,"at":1765274400,"kind":"log","level":"warn","source":"sub","message":"GET https://sub.example/SECRET failed"},
			{"seq":44,"at":1765274405,"kind":"dns","client":"192.168.1.10","name":"youtube.com","qtype":"A","rcode":"NOERROR","decision":"issued","resolver":"group","group":{"id":"a0000001","name":"VPN"},"fake":"198.18.0.5","reals":["198.51.100.7"]},
			{"seq":45,"at":1765274409,"kind":"bypass","client":"192.168.1.50","dst":"198.51.100.7","port":443,"proto":"tcp","how":"sni","name":"youtube.com","repeats":2}
		]}`))
	})
	got, err := NewClient(sock).Events(context.Background(), 42)
	if err != nil {
		t.Fatal(err)
	}
	if got.Next != 45 || got.Dropped != 3 || got.Boot != "b1" || len(got.Events) != 3 {
		t.Fatalf("page = %+v", got)
	}
	// Текст строки журнала не разбирается вовсе: в Event его негде держать.
	if raw := fmt.Sprintf("%+v", got.Events[0]); got.Events[0].Kind != "log" || strings.Contains(raw, "SECRET") {
		t.Fatalf("log event = %s", raw)
	}
	dns, by := got.Events[1], got.Events[2]
	if dns.Decision != "issued" || dns.Group == nil || dns.Group.Name != "VPN" || dns.QType != "A" || !reflect.DeepEqual(dns.Reals, []string{"198.51.100.7"}) {
		t.Fatalf("dns = %+v", dns)
	}
	if by.Dst != "198.51.100.7" || by.Port != 443 || by.How != "sni" || by.Repeats != 2 || by.Group != nil {
		t.Fatalf("bypass = %+v", by)
	}
}

func TestClient_TunnelsCarrySourcesWithoutAddresses(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/api/v1/tunnels":
			_, _ = w.Write([]byte(`{"tunnels":[{"id":"c0000001","device":"tun0","description":"Main","enable":true,
				"sources":[{"id":"s1","kind":"subscription","name":"provider","url":"https://sub.example/SECRET","headers":{"X-Token":"SECRET"}},{"id":"s2","kind":"link","link":"vless://SECRET@host:443"}],
				"inbounds":[{"port":1080,"user":"u","password":"SECRET"}]}]}`))
		case "/api/v1/tunnels/state":
			_, _ = w.Write([]byte(`{"tunnels":[{"id":"c0000001","device":"tun0","status":"up","uplinkOk":true,"groups":["a0000001"],
				"nodes":[{"key":"k1","name":"nl-1","source":"s1","state":"active","since":1}],
				"subscriptions":[{"name":"provider","nodes":3,"fetching":false,"lastOk":1765274400,"lastTry":1765274400,"error":""}],"rxBps":1200,"txBps":300}]}`))
		}
	})
	c := NewClient(sock)
	tunnels, err := c.Tunnels(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(tunnels) != 1 || !reflect.DeepEqual(tunnels[0].Sources, []TunnelSource{{Kind: "subscription"}, {Kind: "link"}}) {
		t.Fatalf("tunnels = %+v", tunnels)
	}
	if raw := fmt.Sprintf("%+v", tunnels); strings.Contains(raw, "SECRET") {
		t.Fatalf("a source address or password was decoded: %s", raw)
	}
	states, err := c.TunnelsState(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	st := states[0]
	if st.Status != "up" || !st.UplinkOk || !reflect.DeepEqual(st.Groups, []string{"a0000001"}) || st.Nodes[0].Name != "nl-1" || st.Nodes[0].State != "active" ||
		st.Subscriptions[0].Nodes != 3 || st.Subscriptions[0].LastOk != 1765274400 || st.RxBps != 1200 {
		t.Fatalf("state = %+v", st)
	}
}

// The three writes are the requests firc-ui sends: same method, path,
// query and body. The answer's body is not read into anything.
func TestClient_WritesSendWhatTheInterfaceSends(t *testing.T) {
	type seen struct{ method, uri, contentType, body string }
	var got []seen
	c := NewClient(serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		got = append(got, seen{r.Method, r.URL.RequestURI(), r.Header.Get("Content-Type"), string(body)})
		_, _ = w.Write([]byte(`{"lists":[{"id":"b0000001","sync":{"state":"queued"}}]}`))
	}))
	ctx := context.Background()
	if err := c.AddGroupRule(ctx, "a0000001", NewRule{Type: "subnet", Rule: "203.0.113.0/24", Enable: true, Proto: "tcp", Ports: "443", Comment: "note"}); err != nil {
		t.Fatal(err)
	}
	if err := c.AddGroupRule(ctx, "a0000001", NewRule{Type: "namespace", Rule: "example.com"}); err != nil {
		t.Fatal(err)
	}
	if err := c.DeleteGroupRule(ctx, "a0000001", "d0000002"); err != nil {
		t.Fatal(err)
	}
	if err := c.SyncGroup(ctx, "a0000001"); err != nil {
		t.Fatal(err)
	}
	want := []seen{
		{"POST", "/api/v1/groups/a0000001/rules?save=true", "application/json", `{"type":"subnet","rule":"203.0.113.0/24","enable":true,"proto":"tcp","ports":"443","comment":"note"}`},
		// A rule switched off still says so: "enable" is never left out.
		{"POST", "/api/v1/groups/a0000001/rules?save=true", "application/json", `{"type":"namespace","rule":"example.com","enable":false}`},
		{"DELETE", "/api/v1/groups/a0000001/rules/d0000002?save=true", "", ""},
		{"POST", "/api/v1/groups/a0000001/sync", "application/json", `{}`},
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("requests:\n got %+v\nwant %+v", got, want)
	}
}

// A proxy page or an empty body has no reason in it, and that is not an error.
func TestClient_WriteRefusalWithoutJSON(t *testing.T) {
	c := NewClient(serveSocket(t, func(w http.ResponseWriter, _ *http.Request) {
		http.Error(w, "<html>", http.StatusBadGateway)
	}))
	var status *StatusError
	if err := c.SyncGroup(context.Background(), "a0000001"); !errors.As(err, &status) || status.Code != http.StatusBadGateway || status.Reason != "" {
		t.Fatalf("err = %v", err)
	}
}

// An id goes into the request path: anything but eight hex digits never
// reaches the daemon.
func TestClient_WritesRefuseMalformedIDs(t *testing.T) {
	requests := 0
	c := NewClient(serveSocket(t, func(http.ResponseWriter, *http.Request) { requests++ }))
	ctx := context.Background()
	for _, id := range []string{"", "a000001", "A0000001", "a0000001/../x", "../tunnels", "a0000001?save=false", "a000 001"} {
		for name, err := range map[string]error{
			"add":         c.AddGroupRule(ctx, id, NewRule{Type: "namespace", Rule: "example.com"}),
			"delete":      c.DeleteGroupRule(ctx, id, "d0000001"),
			"delete rule": c.DeleteGroupRule(ctx, "a0000001", id),
			"sync":        c.SyncGroup(ctx, id),
		} {
			if !errors.Is(err, ErrBadID) {
				t.Errorf("%s with id %q: %v", name, id, err)
			}
		}
	}
	if requests != 0 {
		t.Fatalf("%d requests reached the daemon", requests)
	}
}

// A refusal carries its status and the daemon's reason, but the error's own
// text does not quote it: it can repeat the request.
func TestClient_WriteRefusalIsAStatusError(t *testing.T) {
	c := NewClient(serveSocket(t, func(w http.ResponseWriter, _ *http.Request) {
		http.Error(w, `{"error":"rule SECRET-BODY is invalid"}`, http.StatusUnprocessableEntity)
	}))
	err := c.AddGroupRule(context.Background(), "a0000001", NewRule{Type: "namespace", Rule: "example.com"})
	var status *StatusError
	if !errors.As(err, &status) || status.Code != http.StatusUnprocessableEntity || status.Reason != "rule SECRET-BODY is invalid" || strings.Contains(err.Error(), "SECRET-BODY") {
		t.Fatalf("err = %v", err)
	}
}

func TestClient_CreateGroupReturnsID(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.URL.RequestURI() != "/api/v1/groups?save=true" {
			t.Errorf("unexpected %s %s", r.Method, r.URL)
		}
		body, _ := io.ReadAll(r.Body)
		if !strings.Contains(string(body), `"interval":86400`) || !strings.Contains(string(body), `"interface":["nwg0"]`) {
			t.Errorf("body = %s", body)
		}
		_, _ = w.Write([]byte(`{"id":"0a1b2c3d","name":"VPN"}`))
	})
	id, err := NewClient(sock).CreateGroup(context.Background(), NewGroup{
		Name: "VPN", Enable: true, Interface: []string{"nwg0"},
		Lists: []NewList{{URL: "https://x/l.txt", Interval: 86400}},
	})
	if err != nil || id != "0a1b2c3d" {
		t.Fatalf("id=%q err=%v", id, err)
	}
}

func TestClient_CreateGroupErrorCarriesDaemonText(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusBadRequest)
		_, _ = w.Write([]byte(`{"error":"bad rule"}`))
	})
	_, err := NewClient(sock).CreateGroup(context.Background(), NewGroup{Name: "x"})
	if err == nil || !strings.Contains(err.Error(), "bad rule") {
		t.Fatalf("err = %v", err)
	}
	var se *StatusError
	if !errors.As(err, &se) || se.Code != 400 {
		t.Fatalf("not a StatusError 400: %v", err)
	}
}

func TestClient_Interfaces(t *testing.T) {
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		if r.URL.RequestURI() != "/api/v1/system/interfaces" {
			t.Errorf("unexpected %s", r.URL)
		}
		_, _ = w.Write([]byte(`{"interfaces":[{"id":"nwg0","name":"x","ndmsName":"Wireguard0","role":"tunnel"},{"id":"blackhole"}]}`))
	})
	got, err := NewClient(sock).Interfaces(context.Background())
	want := []Iface{{ID: "nwg0", NDMSName: "Wireguard0"}, {ID: "blackhole"}}
	if err != nil || !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v err %v", got, err)
	}
}

func TestClient_GroupWritesPaths(t *testing.T) {
	var seen []string
	sock := serveSocket(t, func(w http.ResponseWriter, r *http.Request) {
		seen = append(seen, r.Method+" "+r.URL.RequestURI())
	})
	c := NewClient(sock)
	ctx := context.Background()
	if err := c.AddGroupRuleNoSave(ctx, "0a1b2c3d", NewRule{Type: "namespace", Rule: "a.b", Enable: true}); err != nil {
		t.Fatal(err)
	}
	if err := c.SaveConfig(ctx); err != nil {
		t.Fatal(err)
	}
	if err := c.DeleteGroup(ctx, "0a1b2c3d"); err != nil {
		t.Fatal(err)
	}
	if err := c.DeleteGroup(ctx, "../x"); !errors.Is(err, ErrBadID) {
		t.Fatalf("bad id err = %v", err)
	}
	want := []string{
		"POST /api/v1/groups/0a1b2c3d/rules",
		"POST /api/v1/system/config/save",
		"DELETE /api/v1/groups/0a1b2c3d?save=true",
	}
	if !reflect.DeepEqual(seen, want) {
		t.Fatalf("seen %v", seen)
	}
}

// Новые методы переноса показывают причину отказа из поля error и ничего
// сверх него.
func TestClient_AddGroupRuleNoSaveRefusalText(t *testing.T) {
	body := `{"error":"bad rule X"}`
	c := NewClient(serveSocket(t, func(w http.ResponseWriter, _ *http.Request) {
		http.Error(w, body, http.StatusUnprocessableEntity)
	}))
	err := c.AddGroupRuleNoSave(context.Background(), "a0000001", NewRule{Type: "namespace", Rule: "x"})
	if err == nil || !strings.Contains(err.Error(), "bad rule X") {
		t.Fatalf("err = %v", err)
	}
	body = "echo of SECRET-BODY"
	err = c.AddGroupRuleNoSave(context.Background(), "a0000001", NewRule{Type: "namespace", Rule: "x"})
	var se *StatusError
	if !errors.As(err, &se) || se.Code != 422 || strings.Contains(err.Error(), "SECRET-BODY") {
		t.Fatalf("err = %v", err)
	}
}
