package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/logging"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/testutil"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
)

func TestWiringServer_ShutdownHookPreservesEnabledState(t *testing.T) {
	tmpDir := t.TempDir()
	xrayDir := filepath.Join(tmpDir, "xray")
	tgDir := filepath.Join(tmpDir, "tproxy")
	_ = os.MkdirAll(xrayDir, 0755)
	_ = os.MkdirAll(tgDir, 0755)

	// Write VLESS server config with Enabled: true
	vlessCfg := vlessserver.Config{
		Enabled:    true,
		ListenPort: 9008,
	}
	xrayData, _ := json.MarshalIndent(vlessCfg, "", "  ")
	if err := os.WriteFile(filepath.Join(xrayDir, "xray-server-settings.json"), xrayData, 0600); err != nil {
		t.Fatalf("write vless settings: %v", err)
	}

	// Write TG config with Enabled: true
	tgCfg := tgwebproxy.Config{
		Enabled:    true,
		ListenPort: 8085,
	}
	tgData, _ := json.MarshalIndent(tgCfg, "", "  ")
	if err := os.WriteFile(filepath.Join(tgDir, "tgwebproxy-settings.json"), tgData, 0600); err != nil {
		t.Fatalf("write tg settings: %v", err)
	}

	vlessSvc := vlessserver.New(tmpDir, nil)
	tgSvc := tgwebproxy.New(tmpDir, nil)

	if !vlessSvc.GetConfig().Enabled {
		t.Fatalf("initial vless config must be enabled")
	}
	if !tgSvc.GetConfig().Enabled {
		t.Fatalf("initial tgwebproxy config must be enabled")
	}

	a := &app{
		vlessServerService: vlessSvc,
		tgWebProxyService:  tgSvc,
	}

	// Call production shutdown helper exactly as wired in wiring_server.go
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if err := shutdownIngressRuntime(ctx, a.vlessServerService, a.tgWebProxyService, a.cdnDispatcher); err != nil {
		t.Fatalf("shutdownIngressRuntime failed: %v", err)
	}

	// 1. In-memory config must remain enabled (NOT set to false like Stop() would)
	if !vlessSvc.GetConfig().Enabled {
		t.Errorf("expected in-memory vless Enabled to remain true after shutdown hook")
	}
	if !tgSvc.GetConfig().Enabled {
		t.Errorf("expected in-memory tgwebproxy Enabled to remain true after shutdown hook")
	}

	// 2. Persistent disk config must remain enabled when reloaded from scratch
	reloadedVless := vlessserver.New(tmpDir, nil)
	if !reloadedVless.GetConfig().Enabled {
		t.Errorf("expected persistent on-disk vless Enabled to remain true across shutdown/reload")
	}

	reloadedTG := tgwebproxy.New(tmpDir, nil)
	defer reloadedTG.Close()
	if !reloadedTG.GetConfig().Enabled {
		t.Errorf("expected persistent on-disk tgwebproxy Enabled to remain true across shutdown/reload")
	}
}

type tgFirewallSpy struct {
	*tgwebproxy.Service
	syncs int
}

func (s *tgFirewallSpy) SyncDirectWANFirewall() error { s.syncs++; return nil }

// Загрузка приводит файрвол к конфигурации и при выключенном прокси; под
// восстановлением — не трогает.
// Мутации: убрать SyncWANIngressFirewall из startIngressServices; звать его и
// после ошибки автозапуска → красный.
func TestStartIngressServices_SyncsWANFirewall(t *testing.T) {
	dir := t.TempDir()
	tg := tgwebproxy.New(dir, nil)
	t.Cleanup(func() { _ = tg.Close() })
	spy := &tgFirewallSpy{Service: tg}
	a := &app{
		vlessServerService: vlessserver.New(dir, nil),
		tgWebProxyService:  tg,
	}
	a.ingressCoordinator = serveringress.New(dir, a.vlessServerService, nil, spy)

	a.startIngressServices(true, "проверка", false, "")
	if spy.syncs != 0 {
		t.Fatalf("под восстановлением файрвол тронут: %d", spy.syncs)
	}
	a.startIngressServices(false, "", false, "")
	if spy.syncs != 1 {
		t.Fatalf("загрузка: синхронизаций %d, ждали 1", spy.syncs)
	}
}

// Мутация: убрать вызов startIngressServices из setupServer → красный.
func TestSetupServer_StartsIngressServices(t *testing.T) {
	src, err := os.ReadFile("wiring_server.go")
	if err != nil {
		t.Fatal(err)
	}
	body := string(src)
	start := strings.Index(body, "func (a *app) setupServer()")
	end := strings.Index(body[start:], "\n}\n")
	if start < 0 || end < 0 || !strings.Contains(body[start:start+end], "a.startIngressServices(") {
		t.Fatal("setupServer не поднимает серверы")
	}
}

type chanPoster chan any

func (p chanPoster) Post(_ context.Context, payload any) (json.RawMessage, error) {
	p <- payload
	return json.RawMessage(`{}`), nil
}

// Собранный диспетчер на старте сам доводит публикацию до preserve-host.
// Мутация: убрать SetHTTPProxies из newCDNDispatcher → красный.
func TestNewCDNDispatcher_ChecksPublications(t *testing.T) {
	port := testutil.FreePort(t)
	g := ndmsquery.NewFakeGetter()
	g.SetRaw("/show/rc/ip/http", fmt.Appendf(nil, `{"proxy":{"vless":{"upstream":{"proto":"http","upstream":"127.0.0.1","port":"%d"}}}}`, port))
	q := ndmsquery.NewQueries(ndmsquery.Deps{Getter: g, Logger: ndmsquery.NopLogger(), IsOS5: func() bool { return true }})
	poster := make(chanPoster, 8)
	save := ndmscommand.NewSaveCoordinator(poster, nopPublisher{}, time.Hour, time.Hour, 0, nil)
	a := &app{
		loggingService: logging.NewService(nil),
		ndmsQueries:    q,
		ndmsCommands:   ndmscommand.NewCommands(ndmscommand.Deps{Poster: poster, Save: save, Queries: q, IsOS5: func() bool { return true }}),
	}
	t.Cleanup(a.loggingService.Stop)
	d := a.newCDNDispatcher()
	d.UpdateConfig(cdndispatcher.Config{ListenAddr: fmt.Sprintf("127.0.0.1:%d", port), Enabled: true})
	if err := d.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = d.Stop() })
	select {
	case got := <-poster:
		if want := map[string]any{"parse": "ip http proxy vless preserve-host"}; !reflect.DeepEqual(got, want) {
			t.Errorf("команда %v, ждали %v", got, want)
		}
	case <-time.After(30 * time.Second):
		t.Fatal("публикация не проверена")
	}
}

// Собранный Telegram-прокси отдаёт диспетчеру мультиплексор: запрос идёт в
// процессе. По 127.0.0.2 мультиплексор не слушает, поэтому обход через TCP
// ответил бы 503.
// Мутация: убрать SetInProcessTgMux из newTgWebProxy → красный.
func TestNewTgWebProxy_ConnectsMuxToDispatcher(t *testing.T) {
	backend := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = io.WriteString(w, "tg")
	}))
	defer backend.Close()
	port := testutil.FreePort(t)
	dir := t.TempDir()
	cfg, err := json.Marshal(tgwebproxy.Config{
		Enabled:    true,
		Scenario:   tgwebproxy.ScenarioCDNHTTP,
		ListenPort: port,
		Secret:     "0123456789abcdef0123456789abcdef",
		Endpoints: []tgwebproxy.WebProxyEndpoint{{
			ID: "ep-1", Hostname: "edge.example.test", Enabled: true,
			ListenPort: backend.Listener.Addr().(*net.TCPAddr).Port, ExternalBackend: true,
		}},
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(dir, "tproxy"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "tproxy", "tgwebproxy-settings.json"), cfg, 0o600); err != nil {
		t.Fatal(err)
	}
	a := &app{
		dataDir:        dir,
		loggingService: logging.NewService(nil),
		cdnDispatcher:  cdndispatcher.NewWithDataDir(t.TempDir(), cdndispatcher.Config{TgTarget: fmt.Sprintf("http://127.0.0.2:%d", port)}),
	}
	t.Cleanup(a.loggingService.Stop)
	svc := a.newTgWebProxy(nil)
	t.Cleanup(func() { _ = svc.Close() })

	w := httptest.NewRecorder()
	a.cdnDispatcher.ServeHTTP(w, httptest.NewRequest(http.MethodGet, "http://edge.example.test/health", nil))
	if w.Code != http.StatusOK || w.Body.String() != "tg" {
		t.Fatalf("код %d, ответ %q; ждали 200 от мультиплексора в процессе", w.Code, w.Body.String())
	}
}

func TestWiringServer_InProcessDispatcherToMuxWebSocketSpliceE2E(t *testing.T) {
	var (
		mu      sync.Mutex
		gotHops []string
		gotXFF  string
		gotHost string
	)
	backend := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		gotHops = append([]string(nil), r.Header.Values("X-Awgm-Proxy-Hop")...)
		gotXFF = r.Header.Get("X-Forwarded-For")
		gotHost = r.Host
		mu.Unlock()

		conn, rw, err := http.NewResponseController(w).Hijack()
		if err != nil {
			http.Error(w, "hijack failed", http.StatusInternalServerError)
			return
		}
		defer conn.Close()
		_, _ = rw.WriteString(
			"HTTP/1.1 101 Switching Protocols\r\n" +
				"Upgrade: websocket\r\n" +
				"Connection: Upgrade\r\n" +
				"Cache-Control: no-store\r\n" +
				"Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
		)
		_ = rw.Flush()
		_, _ = io.Copy(conn, rw.Reader)
	}))
	defer backend.Close()

	bu, err := url.Parse(backend.URL)
	if err != nil {
		t.Fatal(err)
	}
	backPort, err := strconv.Atoi(bu.Port())
	if err != nil {
		t.Fatal(err)
	}

	// Pick a free port for the real Mux listener so Dispatcher's in-process check matches dynamically.
	muxPort := testutil.FreePort(t)

	mux := tgwebproxy.NewMux()
	if err := mux.Start(muxPort, []tgwebproxy.WebProxyEndpoint{
		{ID: "ep-e2e", Hostname: "edge.example.test", ListenPort: backPort, Enabled: true},
	}, "0123456789abcdef0123456789abcdef"); err != nil {
		t.Fatalf("mux start: %v", err)
	}
	defer mux.Stop()

	disp := cdndispatcher.NewWithDataDir(t.TempDir(), cdndispatcher.Config{
		ListenAddr: ":9009",
		TgTarget:   fmt.Sprintf("http://127.0.0.1:%d", muxPort),
		Routes: []cdndispatcher.CDNRouteRule{
			{ID: "r-e2e", Domain: "edge.example.test", RouteTelegram: true, Enabled: true},
		},
	})
	var inProcHits atomic.Int32
	disp.SetInProcessTgMux(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		inProcHits.Add(1)
		mux.ServeHTTP(w, r)
	}), mux.ListenPort)

	dispSrv := httptest.NewServer(disp)
	defer dispSrv.Close()

	conn, err := net.Dial("tcp", dispSrv.Listener.Addr().String())
	if err != nil {
		t.Fatalf("dial dispatcher: %v", err)
	}
	defer conn.Close()
	_ = conn.SetDeadline(time.Now().Add(30 * time.Second))

	_, _ = conn.Write([]byte(
		"GET /api/v1/ws HTTP/1.1\r\n" +
			"Host: edge.example.test\r\n" +
			"Connection: Upgrade, X-Awgm-Proxy-Hop\r\n" +
			"Upgrade: websocket\r\n" +
			"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n" +
			"Sec-WebSocket-Version: 13\r\n" +
			"X-Forwarded-For: 203.0.113.42, 198.51.100.1\r\n\r\n",
	))

	br := bufio.NewReader(conn)
	resp, err := http.ReadResponse(br, &http.Request{Method: http.MethodGet})
	if err != nil {
		t.Fatalf("read 101: %v", err)
	}
	if resp.StatusCode != http.StatusSwitchingProtocols {
		t.Fatalf("expected 101, got %d", resp.StatusCode)
	}
	if inProcHits.Load() != 1 {
		t.Fatalf("expected in-process Mux fast path (inProcHits=1), got %d", inProcHits.Load())
	}
	if resp.Header.Get("X-CDN-Route") != "tgwebproxy" ||
		resp.Header.Get("X-Accel-Buffering") != "no" ||
		resp.Header.Get("Pragma") != "no-cache" ||
		resp.Header.Get("Expires") != "0" ||
		!strings.Contains(resp.Header.Get("Cache-Control"), "no-transform") {
		t.Fatalf("expected all 5 Dispatcher headers overriding backend on 101, got %v", resp.Header)
	}

	mu.Lock()
	hopsJoined := strings.Join(gotHops, ",")
	xff, host := gotXFF, gotHost
	mu.Unlock()
	if !strings.Contains(hopsJoined, "dispatcher::9009") || !strings.Contains(hopsJoined, fmt.Sprintf("mux:%d", muxPort)) {
		t.Fatalf("expected both dispatcher and mux hops, got %q", hopsJoined)
	}
	if xff != "203.0.113.42" || host != "edge.example.test" {
		t.Fatalf("unexpected backend metadata: xff=%q host=%q", xff, host)
	}

	payload := bytes.Repeat([]byte("E2E-SPLICE-DATA!"), 4096) // 64 KiB
	go func() {
		_, _ = conn.Write(payload)
		if tc, ok := conn.(*net.TCPConn); ok {
			_ = tc.CloseWrite()
		}
	}()
	echoed, err := io.ReadAll(br)
	if err != nil {
		t.Fatalf("read echoed bytes: %v", err)
	}
	if !bytes.Equal(echoed, payload) {
		t.Fatalf("echoed bytes mismatch: got %d, want %d", len(echoed), len(payload))
	}
}
