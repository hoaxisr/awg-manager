package subscription

import (
	"context"
	"os"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox"
)

// Бинарь без bandwidth-test-v1: из групп urltest/fallback уходит
// bandwidth_test, остальное как было; исходные карты не меняются
// (снимок слота — мелкая копия, см. slotSnapshot).
func TestStripUnsupportedGroupFields(t *testing.T) {
	group := map[string]any{"type": "urltest", "tag": "g", "bandwidth_test": map[string]any{"url": "x"}}
	fb := map[string]any{"type": "fallback", "tag": "f", "bandwidth_test": map[string]any{"url": "x"}}
	plain := map[string]any{"type": "vless", "tag": "v"}
	in := []any{group, fb, plain}

	out := stripUnsupportedGroupFields(in, func(string) bool { return false })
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

	kept := stripUnsupportedGroupFields(in, func(c string) bool { return c == singbox.CapBandwidthTest })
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
