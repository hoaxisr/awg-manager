package main

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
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
