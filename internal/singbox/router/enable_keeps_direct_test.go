package router

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// D1: Enable не вырезает direct-выходы по имени интерфейса и не переписывает
// ими 20-router.json — запрет живёт на сохранении (awgBindErr).
func TestEnable_KeepsDirectOnTunnelNamedIface(t *testing.T) {
	stubEnsureKernelModule(t)
	svc, dir := newQoSSlotTestService(t)
	cfg := `{"outbounds":[{"tag":"via-wg","type":"direct","bind_interface":"wg0"}],"route":{"rules":[]}}`
	if err := os.WriteFile(filepath.Join(dir, "20-router.json"), []byte(cfg), 0644); err != nil {
		t.Fatal(err)
	}
	svc.deps.Settings = newTestSettingsStore(t, storage.SingboxRouterSettings{
		RoutingMode: "tproxy", DeviceMode: "all", WANAutoDetect: true,
	})
	svc.deps.Singbox = &fakeSingbox{dir: dir, isRunningFn: func() (bool, int) { return true, 1234 }}
	stubListeningProbe(t, func() bool { return true })
	svc.deps.Policies = &fakeAccessPolicyProvider{}
	svc.deps.IPTables = newStubIPTables(func(_ context.Context, _ string) error { return nil })
	svc.deps.WANIPCollector = &fakeWANIPCollector{}
	svc.deps.NetfilterPreflight = func(context.Context) error { return nil }

	if err := svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	raw, err := os.ReadFile(filepath.Join(dir, "20-router.json"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(raw), `"via-wg"`) {
		t.Fatalf("direct на wg0 вырезан при Enable:\n%s", raw)
	}
}
