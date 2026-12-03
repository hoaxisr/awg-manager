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

	// Сохранение detour на остановленный awg-1 → в 10-tunnels.json пишется "block".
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
	if diskOb["detour"] != "block" {
		t.Fatalf("expected fail-closed detour=block on disk, got %v", diskOb["detour"])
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
	list2, _ := op.ListTunnels(ctx)
	if list2[0].CascadeDegraded {
		t.Fatalf("expected CascadeDegraded=false after reconcile, got %+v", list2[0])
	}
}
