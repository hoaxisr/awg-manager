package subscription

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// Бинарь без bandwidth-test-v1: из групп urltest/fallback уходит
// bandwidth_test, остальное как было; исходные карты не меняются
// (снимок слота — мелкая копия, см. slotSnapshot).
func TestStripUnsupportedGroupFields(t *testing.T) {
	group := map[string]any{"type": "urltest", "tag": "g", "bandwidth_test": map[string]any{"url": "x"}}
	fb := map[string]any{"type": "fallback", "tag": "f", "bandwidth_test": map[string]any{"url": "x"}}
	plain := map[string]any{"type": "vless", "tag": "v"}
	in := []any{group, fb, plain}

	out, changed := stripUnsupportedGroupFields(in, func(string) bool { return false })
	if !changed {
		t.Fatal("changed = false")
	}
	for i, ob := range out[:2] {
		if _, ok := ob.(map[string]any)["bandwidth_test"]; ok {
			t.Fatalf("outbound %d keeps bandwidth_test", i)
		}
		if ob.(map[string]any)["tag"] == nil {
			t.Fatalf("outbound %d lost other fields", i)
		}
	}
	if _, ok := group["bandwidth_test"]; !ok {
		t.Fatal("source map mutated")
	}
	if out[2].(map[string]any)["tag"] != "v" {
		t.Fatal("non-group outbound changed")
	}

	kept, _ := stripUnsupportedGroupFields(in, func(c string) bool { return c == singbox.CapBandwidthTest })
	if _, ok := kept[0].(map[string]any)["bandwidth_test"]; !ok {
		t.Fatal("supported binary must keep bandwidth_test")
	}
}

// flush записывает слот без bandwidth_test, когда бинарь его не умеет,
// и с ним — когда умеет.
func TestFlush_StripsBandwidthTestForOldBinary(t *testing.T) {
	for _, supported := range []bool{false, true} {
		dir := t.TempDir()
		adapter := newTestAdapter(t, dir)
		adapter.SetSingboxCapabilityFn(func(string) bool { return supported })
		if err := adapter.AddOutbound("sub-x-0", validVlessJSON("10.0.0.1")); err != nil {
			t.Fatal(err)
		}
		cfg := DefaultURLTestConfig()
		cfg.BandwidthTest = BandwidthTestConfig{URL: "https://example.com/f", MinKbps: 1000, MaxBytes: 262144, TimeoutSec: 8, IntervalSec: 300}
		if err := adapter.AddOutbound("sub-x", BuildURLTest("sub-x", []string{"sub-x-0"}, cfg)); err != nil {
			t.Fatal(err)
		}
		if err := adapter.Reload(context.Background()); err != nil {
			t.Fatal(err)
		}
		data, err := os.ReadFile(slotPath(dir))
		if err != nil {
			t.Fatal(err)
		}
		if got := strings.Contains(string(data), "bandwidth_test"); got != supported {
			t.Fatalf("supported=%v: bandwidth_test in slot = %v", supported, got)
		}
	}
}

// Зачистка не залипает: после записи без поддержки следующая запись с
// поддержкой возвращает bandwidth_test (в памяти он не стирался).
func TestFlush_BandwidthTestReturnsWhenSupported(t *testing.T) {
	dir := t.TempDir()
	adapter := newTestAdapter(t, dir)
	supported := false
	adapter.SetSingboxCapabilityFn(func(string) bool { return supported })
	if err := adapter.AddOutbound("sub-x-0", validVlessJSON("10.0.0.1")); err != nil {
		t.Fatal(err)
	}
	cfg := DefaultURLTestConfig()
	cfg.BandwidthTest = BandwidthTestConfig{URL: "https://example.com/f", MinKbps: 1000, MaxBytes: 262144, TimeoutSec: 8, IntervalSec: 300}
	if err := adapter.AddOutbound("sub-x", BuildURLTest("sub-x", []string{"sub-x-0"}, cfg)); err != nil {
		t.Fatal(err)
	}
	if err := adapter.Reload(context.Background()); err != nil {
		t.Fatal(err)
	}
	supported = true
	if err := adapter.AddOutbound("sub-x-1", validVlessJSON("10.0.0.2")); err != nil {
		t.Fatal(err)
	}
	if err := adapter.Reload(context.Background()); err != nil {
		t.Fatal(err)
	}
	data, _ := os.ReadFile(slotPath(dir))
	if !strings.Contains(string(data), "bandwidth_test") {
		t.Fatal("bandwidth_test did not return after the binary gained support")
	}
}

// Старт со слотом, записанным при поддержке, на бинаре без неё: файл
// переписывается без bandwidth_test до запуска ядра (иначе FATAL
// `unknown field` у бинаря 50 и все подписки лежат).
func TestLoadFromDisk_StripsBandwidthTestForOldBinary(t *testing.T) {
	dir := t.TempDir()
	slot := `{"inbounds":[],"outbounds":[{"type":"urltest","tag":"g","outbounds":["v"],"bandwidth_test":{"url":"https://x/f"}},{"type":"vless","tag":"v"}],"route":{"rules":[]}}`
	if err := os.WriteFile(slotPath(dir), []byte(slot), 0o644); err != nil {
		t.Fatal(err)
	}
	// Как в singbox_core.go: слоты регистрируются до Bootstrap, иначе
	// оркестратор не видит включённый слот и пишет в disabled/.
	orch := orchestrator.NewWithAppliedPath(dir, nil, filepath.Join(t.TempDir(), "singbox-applied.json"))
	t.Cleanup(orch.Close)
	for _, meta := range orchestrator.KnownSlots() {
		if err := orch.Register(meta); err != nil {
			t.Fatal(err)
		}
	}
	if err := orch.Bootstrap(); err != nil {
		t.Fatal(err)
	}
	adapter := NewOperatorAdapter(orch, nil, nil)
	adapter.SetSingboxCapabilityFn(func(string) bool { return false })
	if err := adapter.LoadFromDisk(dir); err != nil {
		t.Fatal(err)
	}
	data, _ := os.ReadFile(slotPath(dir))
	if strings.Contains(string(data), "bandwidth_test") {
		t.Fatalf("slot on disk keeps bandwidth_test: %s", data)
	}
	if !strings.Contains(string(data), `"tag": "g"`) && !strings.Contains(string(data), `"tag":"g"`) {
		t.Fatalf("group lost: %s", data)
	}
}
