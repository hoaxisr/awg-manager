package subscription

import (
	"context"
	"encoding/json"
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

// Память адаптера на старте читается со слота. Пережив старт на бинаре без
// bandwidth-test-v1, слот теряет bandwidth_test, и без лечения из store поле
// не возвращалось бы и на новом бинаре — ни у подписки, ни у сводной группы.
// На старом бинаре лечение не трогает слот и не гоняет sing-box check.
func TestHealGroupFields_RestoresBandwidthTestFromStore(t *testing.T) {
	for _, tc := range []struct{ supported, subKeeps bool }{{false, false}, {true, false}, {true, true}} {
		supported := tc.supported
		dir := t.TempDir()
		bw := BandwidthTestConfig{URL: "https://example.com/f", MinKbps: 1000, MaxBytes: 262144, TimeoutSec: 8, IntervalSec: 300}
		store, err := NewStore(filepath.Join(t.TempDir(), "subscriptions.json"))
		if err != nil {
			t.Fatal(err)
		}
		cfg := DefaultURLTestConfig()
		cfg.BandwidthTest = bw
		sub, err := store.Create(CreateInput{Label: "s", Inline: "x", Enabled: true, Mode: ModeURLTest, URLTest: &cfg})
		if err != nil {
			t.Fatal(err)
		}
		member := sub.SelectorTag + "-0"
		if err := store.SetMembers(sub.ID, []MemberInfo{{Tag: member, Protocol: "vless", Server: "10.0.0.1", Port: 443}}, nil); err != nil {
			t.Fatal(err)
		}
		groups, err := NewGroupStore(filepath.Join(t.TempDir(), "groups.json"))
		if err != nil {
			t.Fatal(err)
		}
		g, err := groups.Create(GroupCreateInput{Label: "g", Mode: ModeURLTest, URLTest: &cfg, UseSubscriptionIDs: []string{sub.ID}, Enabled: true})
		if err != nil {
			t.Fatal(err)
		}

		var vless map[string]any
		_ = json.Unmarshal(validVlessJSON("10.0.0.1"), &vless)
		vless["tag"] = member
		slot := map[string]any{
			"inbounds": []any{},
			"outbounds": []any{
				vless,
				map[string]any{"type": "urltest", "tag": sub.SelectorTag, "outbounds": []any{member}},
				map[string]any{"type": "urltest", "tag": g.Tag, "outbounds": []any{member}},
			},
			"route": map[string]any{"rules": []any{}},
		}
		if tc.subKeeps {
			// Поле потеряла только сводная группа.
			slot["outbounds"].([]any)[1].(map[string]any)["bandwidth_test"] = map[string]any{"url": bw.URL}
		}
		data, _ := json.Marshal(slot)
		if err := os.WriteFile(slotPath(dir), data, 0o644); err != nil {
			t.Fatal(err)
		}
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
		validator := &countingValidator{}
		orch.SetValidator(validator)
		has := func(string) bool { return supported }
		adapter := NewOperatorAdapter(orch, nil, nil)
		adapter.SetSingboxCapabilityFn(has)
		if err := adapter.LoadFromDisk(dir); err != nil {
			t.Fatal(err)
		}
		svc := NewService(store, adapter)
		svc.SetGroupStore(groups)

		if err := svc.HealGroupFields(context.Background(), has, false); err != nil {
			t.Fatal(err)
		}
		got, _ := os.ReadFile(slotPath(dir))
		var out slotConfig
		if err := json.Unmarshal(got, &out); err != nil {
			t.Fatal(err)
		}
		for _, tag := range []string{sub.SelectorTag, g.Tag} {
			found := false
			for _, v := range out.Outbounds {
				ob, _ := v.(map[string]any)
				if ob["tag"] != tag {
					continue
				}
				found = true
				if _, ok := ob["bandwidth_test"]; ok != supported {
					t.Fatalf("supported=%v: %s bandwidth_test present = %v", supported, tag, ok)
				}
			}
			if !found {
				t.Fatalf("supported=%v: group %s lost from slot: %s", supported, tag, got)
			}
		}
		if !supported && validator.calls != 0 {
			t.Fatalf("old binary: sing-box check ran %d times", validator.calls)
		}
	}
}

// Старт на старом бинаре вырезает bandwidth_test только с диска — в памяти
// он остаётся. После смены бинаря лечение обязано переписать диск, хотя
// память расхождения не показывает.
func TestHealGroupFields_AfterBinaryChangeRewritesStrippedDisk(t *testing.T) {
	dir := t.TempDir()
	cfg := DefaultURLTestConfig()
	cfg.BandwidthTest = BandwidthTestConfig{URL: "https://example.com/f", MinKbps: 1000, MaxBytes: 262144, TimeoutSec: 8, IntervalSec: 300}
	store, err := NewStore(filepath.Join(t.TempDir(), "subscriptions.json"))
	if err != nil {
		t.Fatal(err)
	}
	sub, err := store.Create(CreateInput{Label: "s", Inline: "x", Enabled: true, Mode: ModeURLTest, URLTest: &cfg})
	if err != nil {
		t.Fatal(err)
	}
	member := sub.SelectorTag + "-0"
	if err := store.SetMembers(sub.ID, []MemberInfo{{Tag: member, Protocol: "vless", Server: "10.0.0.1", Port: 443}}, nil); err != nil {
		t.Fatal(err)
	}
	var vless, group map[string]any
	_ = json.Unmarshal(validVlessJSON("10.0.0.1"), &vless)
	vless["tag"] = member
	_ = json.Unmarshal(BuildGroupOutbound(*sub, []string{member}, ""), &group)
	data, _ := json.Marshal(map[string]any{"inbounds": []any{}, "outbounds": []any{vless, group}, "route": map[string]any{"rules": []any{}}})
	if err := os.WriteFile(slotPath(dir), data, 0o644); err != nil {
		t.Fatal(err)
	}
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
	orch.SetValidator(&countingValidator{})
	supported := false
	has := func(string) bool { return supported }
	adapter := NewOperatorAdapter(orch, nil, nil)
	adapter.SetSingboxCapabilityFn(has)
	if err := adapter.LoadFromDisk(dir); err != nil {
		t.Fatal(err)
	}
	if got, _ := os.ReadFile(slotPath(dir)); strings.Contains(string(got), "bandwidth_test") {
		t.Fatal("precondition: old binary start must strip the disk")
	}
	svc := NewService(store, adapter)

	supported = true
	if err := svc.HealGroupFields(context.Background(), has, true); err != nil {
		t.Fatal(err)
	}
	if got, _ := os.ReadFile(slotPath(dir)); !strings.Contains(string(got), "bandwidth_test") {
		t.Fatalf("bandwidth_test not back on disk after binary change: %s", got)
	}
}
