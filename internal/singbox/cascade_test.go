package singbox

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"testing"

	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

func TestCascadeStore_RoundtripAndRename(t *testing.T) {
	dir := t.TempDir()
	cs := openCascadeStore(dir)
	if err := cs.set("tun-a", "awg-1"); err != nil {
		t.Fatal(err)
	}
	if err := cs.set("tun-b", "tun-a"); err != nil {
		t.Fatal(err)
	}
	// Перезагрузка с диска сохраняет значения.
	cs2 := openCascadeStore(dir)
	if got := cs2.get("tun-a"); got != "awg-1" {
		t.Fatalf("get(tun-a)=%q want awg-1", got)
	}
	if refs := cs2.referencing("tun-a"); !slices.Equal(refs, []string{"tun-b"}) {
		t.Fatalf("referencing(tun-a)=%v want [tun-b]", refs)
	}
	// Переименование tun-a -> tun-a2 обновляет и ключ, и ссылку.
	if err := cs2.renameTagAndTarget("tun-a", "tun-a2"); err != nil {
		t.Fatal(err)
	}
	if got := cs2.get("tun-a2"); got != "awg-1" {
		t.Fatalf("get(tun-a2)=%q want awg-1", got)
	}
	if got := cs2.get("tun-b"); got != "tun-a2" {
		t.Fatalf("get(tun-b)=%q want tun-a2", got)
	}
	// Очистка удаляет файл или оставляет пустую мапу.
	if err := cs2.reset(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(dir, tunnelCascadesFilename)); !os.IsNotExist(err) {
		t.Fatalf("expected cascade file removed after reset, got err=%v", err)
	}
}

func TestConfigRenameTunnel_UpdatesDetourRefs(t *testing.T) {
	cfg := NewConfig()
	rawA := json.RawMessage(`{"type":"vless","tag":"a","server":"1.2.3.4","server_port":443}`)
	rawB := json.RawMessage(`{"type":"vless","tag":"b","server":"5.6.7.8","server_port":443,"detour":"a"}`)
	if err := cfg.AddTunnelWithListenPort("a", "vless", "1.2.3.4", 443, 11001, rawA); err != nil {
		t.Fatal(err)
	}
	if err := cfg.AddTunnelWithListenPort("b", "vless", "5.6.7.8", 443, 11002, rawB); err != nil {
		t.Fatal(err)
	}
	if err := cfg.RenameTunnel("a", "a-new"); err != nil {
		t.Fatal(err)
	}
	gotB, err := cfg.GetOutbound("b")
	if err != nil {
		t.Fatal(err)
	}
	var m map[string]any
	if err := json.Unmarshal(gotB, &m); err != nil {
		t.Fatal(err)
	}
	if m["detour"] != "a-new" {
		t.Fatalf("b.detour=%v want a-new", m["detour"])
	}
}

func TestOperatorTunnelCascade_UpdateDegradeAndReconcile(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(OperatorDeps{Dir: dir, Binary: fakeBinary(t, dir)})
	t.Cleanup(op.Process().Close)
	slotPath := filepath.Join(op.ConfigDir(), "10-tunnels.json")
	// Регистрируем SlotAwg в оркестраторе как в проде (15-awg.json), чтобы
	// при включении awg-1 оркестратор видел объявленный тег outbound'а.
	orch := singboxorch.NewWithAppliedPath(op.ConfigDir(), op.Process(), filepath.Join(t.TempDir(), "singbox-applied.json"))
	t.Cleanup(orch.Close)
	for _, meta := range singboxorch.KnownSlots() {
		switch meta.Slot {
		case singboxorch.SlotBase, singboxorch.SlotTunnels, singboxorch.SlotAwg, singboxorch.SlotRouter:
		default:
			continue
		}
		if err := orch.Register(meta); err != nil {
			t.Fatalf("register %s: %v", meta.Slot, err)
		}
	}
	if err := orch.Bootstrap(); err != nil {
		t.Fatalf("bootstrap: %v", err)
	}
	op.SetOrch(orch)
	ctx := context.Background()

	// Seed one tunnel in 10-tunnels.json.
	cfg := NewConfig()
	raw := json.RawMessage(`{"type":"vless","tag":"t1","server":"1.2.3.4","server_port":443}`)
	if err := cfg.AddTunnelWithListenPort("t1", "vless", "1.2.3.4", 443, 11001, raw); err != nil {
		t.Fatal(err)
	}
	if err := op.writeTunnelsSlot(cfg, false); err != nil {
		t.Fatal(err)
	}

	available := false
	op.SetCascadeAvailability(func(_ context.Context, tag string) bool {
		if tag == "awg-1" {
			return available
		}
		return true
	})
	op.SetCascadeValidator(func(_ context.Context, tag, detour string) error {
		if detour == "bad-loop" {
			return errors.New("cycle detected")
		}
		return nil
	})

	// Ошибка при одновременном bind_interface и detour.
	err := op.UpdateTunnel(ctx, "t1", json.RawMessage(`{"type":"vless","server":"1.2.3.4","server_port":443,"bind_interface":"eth0","detour":"awg-1"}`))
	if !errors.Is(err, ErrInvalidTunnelEgress) {
		t.Fatalf("expected ErrInvalidTunnelEgress for bind+detour, got %v", err)
	}

	// Ошибка на self-loop.
	err = op.UpdateTunnel(ctx, "t1", json.RawMessage(`{"type":"vless","server":"1.2.3.4","server_port":443,"detour":"t1"}`))
	if !errors.Is(err, ErrInvalidTunnelEgress) {
		t.Fatalf("expected ErrInvalidTunnelEgress for self-loop, got %v", err)
	}

	// Ошибка валидатора каскада (цикл).
	err = op.UpdateTunnel(ctx, "t1", json.RawMessage(`{"type":"vless","server":"1.2.3.4","server_port":443,"detour":"bad-loop"}`))
	if !errors.Is(err, ErrInvalidTunnelEgress) {
		t.Fatalf("expected ErrInvalidTunnelEgress for validator error, got %v", err)
	}

	// Сохранение detour на остановленный awg-1 → fail-closed через route action:reject без "detour" в 10-tunnels.json.
	if err := op.UpdateTunnel(ctx, "t1", json.RawMessage(`{"type":"vless","server":"1.2.3.4","server_port":443,"detour":"awg-1"}`)); err != nil {
		t.Fatalf("UpdateTunnel failed: %v", err)
	}
	diskCfg, err := LoadConfig(slotPath)
	if err != nil {
		t.Fatal(err)
	}
	diskObRaw, err := diskCfg.GetOutbound("t1")
	if err != nil {
		t.Fatal(err)
	}
	var diskOb map[string]any
	if err := json.Unmarshal(diskObRaw, &diskOb); err != nil {
		t.Fatal(err)
	}
	if _, hasDetour := diskOb["detour"]; hasDetour {
		t.Fatalf("expected stripped detour on degraded tunnel on disk, got %v", diskOb["detour"])
	}
	if !diskCfg.IsTunnelCascadeRejected("t1") {
		t.Fatalf("expected route action:reject for degraded tunnel t1 in 10-tunnels.json")
	}

	// GetTunnel и ListTunnels видят желаемый detour="awg-1" и degraded-статус.
	editRaw, err := op.GetTunnel(ctx, "t1")
	if err != nil {
		t.Fatal(err)
	}
	var editOb map[string]any
	if err := json.Unmarshal(editRaw, &editOb); err != nil {
		t.Fatal(err)
	}
	if editOb["detour"] != "awg-1" {
		t.Fatalf("GetTunnel should return desired awg-1, got %v", editOb["detour"])
	}
	list, err := op.ListTunnels(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if len(list) != 1 || list[0].Detour != "awg-1" || !list[0].CascadeDegraded {
		t.Fatalf("unexpected ListTunnels result: %+v", list)
	}
	if refs := op.TunnelsReferencing("awg-1"); !slices.Equal(refs, []string{"t1"}) {
		t.Fatalf("TunnelsReferencing=%v want [t1]", refs)
	}

	// Запуск awg-1 + ReconcileCascadeDetours восстанавливает "awg-1" на диске.
	available = true
	if res, err := orch.SaveAndValidate(singboxorch.SlotAwg, []byte(`{"outbounds":[{"type":"direct","tag":"awg-1"}]}`)); err != nil || !res.Ok() {
		t.Fatalf("seed 15-awg.json: res=%v err=%v", res, err)
	}
	if err := op.ReconcileCascadeDetours(ctx); err != nil {
		t.Fatalf("ReconcileCascadeDetours: %v", err)
	}
	diskCfg2, err := LoadConfig(slotPath)
	if err != nil {
		t.Fatal(err)
	}
	diskObRaw2, _ := diskCfg2.GetOutbound("t1")
	var diskOb2 map[string]any
	_ = json.Unmarshal(diskObRaw2, &diskOb2)
	if diskOb2["detour"] != "awg-1" {
		t.Fatalf("after reconcile expected detour=awg-1 on disk, got %v", diskOb2["detour"])
	}
	if diskCfg2.IsTunnelCascadeRejected("t1") {
		t.Fatalf("expected action:reject cleared after reconcile")
	}
	list2, _ := op.ListTunnels(ctx)
	if list2[0].CascadeDegraded {
		t.Fatalf("expected CascadeDegraded=false after reconcile, got %+v", list2[0])
	}
}

func TestCascadeStore_CopyOnWriteOnPersistError(t *testing.T) {
	dir := t.TempDir()
	cs := openCascadeStore(dir)
	if err := cs.set("t1", "awg-1"); err != nil {
		t.Fatal(err)
	}
	// Replace tunnel-cascades.json with a non-empty directory so atomic rename fails.
	cascadePath := filepath.Join(dir, tunnelCascadesFilename)
	if err := os.Remove(cascadePath); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(cascadePath, "lock"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(cascadePath, "lock", "keep"), []byte("x"), 0o600); err != nil {
		t.Fatal(err)
	}

	if err := cs.set("t1", "awg-2"); err == nil {
		t.Fatal("expected persist error on set, got nil")
	}
	if got := cs.get("t1"); got != "awg-1" {
		t.Fatalf("set mutated memory despite persist error: got %q want awg-1", got)
	}

	if err := cs.renameTagAndTarget("t1", "t2"); err == nil {
		t.Fatal("expected persist error on renameTagAndTarget, got nil")
	}
	if got := cs.get("t1"); got != "awg-1" || cs.get("t2") != "" {
		t.Fatalf("renameTagAndTarget mutated memory despite persist error: t1=%q t2=%q", cs.get("t1"), cs.get("t2"))
	}

	if err := cs.restore(map[string]string{"x": "y"}); err == nil {
		t.Fatal("expected persist error on restore, got nil")
	}
	if got := cs.get("t1"); got != "awg-1" || cs.get("x") != "" {
		t.Fatalf("restore mutated memory despite persist error: t1=%q x=%q", cs.get("t1"), cs.get("x"))
	}
}

type mockOutboundRefRenamer struct {
	renameFn func(ctx context.Context, oldTag, newTag string) error
	calls    []string
}

func (m *mockOutboundRefRenamer) IsOutboundTagInUse(_ context.Context, _ string) bool { return false }
func (m *mockOutboundRefRenamer) RenameExternalOutboundTag(ctx context.Context, oldTag, newTag string) error {
	m.calls = append(m.calls, oldTag+"->"+newTag)
	if m.renameFn != nil {
		return m.renameFn(ctx, oldTag, newTag)
	}
	return nil
}

func TestOperatorRenameTunnel_WithRefs_OrderingAndRollback(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(OperatorDeps{
		Dir:                dir,
		Binary:             fakeBinary(t, dir),
		IsNDMSProxyEnabled: func() bool { return false },
	})
	t.Cleanup(op.Process().Close)
	orch := singboxorch.NewWithAppliedPath(op.ConfigDir(), op.Process(), filepath.Join(t.TempDir(), "singbox-applied.json"))
	t.Cleanup(orch.Close)
	for _, meta := range singboxorch.KnownSlots() {
		switch meta.Slot {
		case singboxorch.SlotBase, singboxorch.SlotTunnels, singboxorch.SlotRouter, singboxorch.SlotSubscriptions:
		default:
			continue
		}
		if err := orch.Register(meta); err != nil {
			t.Fatalf("register %s: %v", meta.Slot, err)
		}
	}
	if err := orch.Bootstrap(); err != nil {
		t.Fatalf("bootstrap: %v", err)
	}
	op.SetOrch(orch)
	ctx := context.Background()

	slotPath := filepath.Join(op.ConfigDir(), "10-tunnels.json")
	cfg := NewConfig()
	raw := json.RawMessage(`{"type":"vless","tag":"t1","server":"1.2.3.4","server_port":443}`)
	if err := cfg.AddTunnelWithListenPort("t1", "vless", "1.2.3.4", 443, 11001, raw); err != nil {
		t.Fatal(err)
	}
	if err := op.writeTunnelsSlot(cfg, false); err != nil {
		t.Fatal(err)
	}

	routerRefTarget := "t1"
	saveRouter := func(target string) error {
		routerJSON, _ := json.Marshal(map[string]any{
			"route": map[string]any{
				"rules": []any{
					map[string]any{"inbound": []string{"br0"}, "outbound": target},
				},
			},
		})
		res, err := orch.SaveAndValidate(singboxorch.SlotRouter, routerJSON)
		if err != nil {
			return err
		}
		if !res.Ok() {
			return errors.New("router validate failed")
		}
		return nil
	}
	if err := saveRouter(routerRefTarget); err != nil {
		t.Fatal(err)
	}

	// 1. Ошибка при переименовании внешних ссылок откатывает 10-tunnels.json к t1.
	refsErr := &mockOutboundRefRenamer{
		renameFn: func(_ context.Context, oldTag, newTag string) error {
			diskCfg, err := LoadConfig(slotPath)
			if err != nil {
				return err
			}
			if _, err := diskCfg.GetOutbound(newTag); err != nil {
				t.Fatalf("expected 10-tunnels.json to already contain %s before RenameExternalOutboundTag, err=%v", newTag, err)
			}
			return errors.New("sub rename failed")
		},
	}
	op.SetOutboundReferenceRenamer(refsErr)
	if err := op.RenameTunnel(ctx, "t1", "t2"); err == nil {
		t.Fatal("expected error from failing outboundRefs")
	}
	afterErrCfg, err := LoadConfig(slotPath)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := afterErrCfg.GetOutbound("t1"); err != nil {
		t.Fatalf("expected t1 restored in 10-tunnels.json after rollback, err=%v", err)
	}

	// 2. Успешный сценарий: 10-tunnels.json записывается первым (t2), затем router/subs переключаются на t2, затем Validate проходит.
	refsOK := &mockOutboundRefRenamer{
		renameFn: func(_ context.Context, oldTag, newTag string) error {
			diskCfg, err := LoadConfig(slotPath)
			if err != nil {
				return err
			}
			if _, err := diskCfg.GetOutbound(newTag); err != nil {
				t.Fatalf("expected %s already on disk before updating refs: %v", newTag, err)
			}
			routerJSON, _ := json.Marshal(map[string]any{
				"route": map[string]any{
					"rules": []any{
						map[string]any{"inbound": []string{"br0"}, "outbound": newTag},
					},
				},
			})
			return orch.Save(singboxorch.SlotRouter, routerJSON)
		},
	}
	op.SetOutboundReferenceRenamer(refsOK)
	if err := op.RenameTunnel(ctx, "t1", "t2"); err != nil {
		t.Fatalf("RenameTunnel success path failed: %v", err)
	}
	afterOKCfg, err := LoadConfig(slotPath)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := afterOKCfg.GetOutbound("t2"); err != nil {
		t.Fatalf("expected t2 on disk after rename, err=%v", err)
	}
	if _, err := afterOKCfg.GetOutbound("t1"); err == nil {
		t.Fatal("expected old tag t1 removed after rename")
	}
}

func TestBuildDeviceProxyInstancesConfig_CascadeDegradedReject(t *testing.T) {
	degradedBytes, err := BuildDeviceProxyInstancesConfig([]DeviceProxyInstanceSpec{
		{
			ID:              "office",
			Enabled:         true,
			ListenAddr:      "127.0.0.1",
			Port:            1099,
			SelectedTag:     "t1",
			SBTags:          []string{"t1"},
			CascadeDegraded: true,
		},
	})
	if err != nil {
		t.Fatalf("BuildDeviceProxyInstancesConfig (degraded): %v", err)
	}
	var cfgDegraded struct {
		Route struct {
			Rules []map[string]any `json:"rules"`
		} `json:"route"`
	}
	if err := json.Unmarshal(degradedBytes, &cfgDegraded); err != nil {
		t.Fatal(err)
	}
	foundReject := false
	for _, r := range cfgDegraded.Route.Rules {
		// Skip loopback SSRF guard (ip_cidr) and LAN bypass rule (domain_suffix/domain_regex).
		if _, ok := r["ip_cidr"]; ok {
			continue
		}
		if _, ok := r["domain_suffix"]; ok {
			continue
		}
		if _, ok := r["domain_regex"]; ok {
			continue
		}
		if r["action"] == "reject" {
			foundReject = true
		}
		if ob, hasOb := r["outbound"]; hasOb && ob == "device-proxy-office-selector" {
			t.Fatalf("degraded deviceproxy catch-all rule must not route to selector: %+v", r)
		}
	}
	if !foundReject {
		t.Fatalf("expected action:reject rule in degraded deviceproxy config: %s", string(degradedBytes))
	}

	restoredBytes, err := BuildDeviceProxyInstancesConfig([]DeviceProxyInstanceSpec{
		{
			ID:              "office",
			Enabled:         true,
			ListenAddr:      "127.0.0.1",
			Port:            1099,
			SelectedTag:     "t1",
			SBTags:          []string{"t1"},
			CascadeDegraded: false,
		},
	})
	if err != nil {
		t.Fatalf("BuildDeviceProxyInstancesConfig (restored): %v", err)
	}
	var cfgRestored struct {
		Route struct {
			Rules []map[string]any `json:"rules"`
		} `json:"route"`
	}
	if err := json.Unmarshal(restoredBytes, &cfgRestored); err != nil {
		t.Fatal(err)
	}
	foundOutbound := false
	for _, r := range cfgRestored.Route.Rules {
		// Skip loopback SSRF guard (ip_cidr) and LAN bypass rule.
		if _, ok := r["ip_cidr"]; ok {
			continue
		}
		if _, ok := r["domain_suffix"]; ok {
			continue
		}
		if _, ok := r["domain_regex"]; ok {
			continue
		}
		if r["action"] == "reject" {
			t.Fatalf("restored deviceproxy catch-all rule must not keep reject: %+v", r)
		}
		if ob, _ := r["outbound"].(string); ob == "device-proxy-office-selector" {
			foundOutbound = true
		}
	}
	if !foundOutbound {
		t.Fatalf("expected normal outbound rule after restore: %s", string(restoredBytes))
	}
}
