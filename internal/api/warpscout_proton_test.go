package api

import (
	"context"
	"errors"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// Смена сервера Proton меняет endpoint и ключ пира штатной правкой — только
// у туннеля на ключе Proton; туннелю WARP ключ сервера не подменить.
func TestWarpOps_ProtonSwapChangesPeerKey(t *testing.T) {
	ctx := context.Background()
	ops, svc, store, _ := newWarpOpsHarness(t, map[string]tunnel.State{"awg11": tunnel.StateRunning, "awg12": tunnel.StateRunning})
	seedWarpTunnel(t, store, "awg11", "nativewg") // WARP
	seedWarpTunnel(t, store, "awg12", "nativewg")
	const localPriv = "gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=" // ключ обоих из seedWarpTunnel
	pub, _ := warpscout.PublicKeyOf(localPriv)
	const oldKey, newKey = "p3GNfkhyld5v3cODG9SVHjYCgFAzXfF4717xTxs6n3o=", "agoivyLoPqor8MxA/s6UWJSMcA2pMl+ajO3vy/q3oWQ="
	if err := store.Update("awg12", func(t *storage.AWGTunnel) error { t.Peer.PublicKey = oldKey; return nil }); err != nil {
		t.Fatal(err)
	}
	opts := warpscout.SwapOptions{PeerPublicKey: newKey}

	// Без учётной записи Proton туннель не считается туннелем Proton.
	if err := ops.SwapEndpoint(ctx, warpscout.TargetNative, "awg12", "103.125.235.18:51820", opts); !errors.Is(err, warpscout.ErrNotProton) {
		t.Fatalf("ключ сервера сменён без учётной записи Proton: %v", err)
	}
	ops.ProtonKeys = func() []string { return []string{pub} }
	ref, _ := ops.Get(ctx, warpscout.TargetNative, "awg12")
	if !ref.IsProton {
		t.Fatal("туннель на ключе Proton не распознан")
	}
	var seen *storage.AWGTunnel
	svc.updateFn = func(_ context.Context, _, neu *storage.AWGTunnel) error { seen = neu; return nil }
	if err := ops.SwapEndpoint(ctx, warpscout.TargetNative, "awg12", "103.125.235.18:51820", opts); err != nil {
		t.Fatal(err)
	}
	got, _ := store.Get("awg12")
	if got.Peer.PublicKey != newKey || got.Peer.Endpoint != "103.125.235.18:51820" || seen == nil || seen.Peer.PublicKey != newKey {
		t.Fatalf("смена сервера: peer=%+v передано в Update=%v", got.Peer, seen != nil && seen.Peer.PublicKey == newKey)
	}
	// Тот же endpoint, другой ключ — тоже правка.
	seen = nil
	if err := ops.SwapEndpoint(ctx, warpscout.TargetNative, "awg12", "103.125.235.18:51820", warpscout.SwapOptions{PeerPublicKey: oldKey}); err != nil || seen == nil {
		t.Fatalf("смена ключа при прежнем endpoint не применена: %v", err)
	}
	// Туннель WARP на другом локальном ключе ключ сервера Proton не получает.
	if err := store.Update("awg11", func(t *storage.AWGTunnel) error {
		t.Interface.PrivateKey = "YFmVSyo8bxtcEEd5mPZtOIEMT2x9HIQSRx2LXVW58GA="
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := ops.SwapEndpoint(ctx, warpscout.TargetNative, "awg11", "103.125.235.18:51820", opts); !errors.Is(err, warpscout.ErrNotProton) {
		t.Fatalf("ключ сервера Proton подменён в WARP: %v", err)
	}
	// Endpoint WARP туннелю Proton не ставится.
	if err := ops.SwapEndpoint(ctx, warpscout.TargetNative, "awg12", "162.159.192.1:2408", warpscout.SwapOptions{}); !errors.Is(err, warpscout.ErrNotWarp) {
		t.Fatalf("endpoint WARP поставлен туннелю Proton: %v", err)
	}
}

// Смена ключа ProtonVPN меняет ключ туннеля и у прежней записи ключа (OldKeys);
// прочие поля остаются. Kernel-туннель без рукопожатия (так выглядит истёкший
// ключ) правка в интерфейс не кладёт — его перезапускают.
func TestWarpOps_ProtonSwapChangesPrivateKey(t *testing.T) {
	ctx := context.Background()
	ops, svc, store, _ := newWarpOpsHarness(t, map[string]tunnel.State{"awg11": tunnel.StateStarting, "awg12": tunnel.StateRunning})
	seedWarpTunnel(t, store, "awg11", "kernel")
	seedWarpTunnel(t, store, "awg12", "nativewg")
	const oldPriv, newPriv = "gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=", "YFmVSyo8bxtcEEd5mPZtOIEMT2x9HIQSRx2LXVW58GA="
	oldPub, _ := warpscout.PublicKeyOf(oldPriv)
	ops.ProtonKeys = func() []string { return []string{"новый", oldPub} }
	for id, mode := range map[string]warpscout.TargetMode{"awg11": warpscout.TargetKernel, "awg12": warpscout.TargetNative} {
		before, _ := store.Get(id)
		opts := warpscout.SwapOptions{PeerPublicKey: before.Peer.PublicKey, PrivateKey: newPriv}
		if err := ops.SwapEndpoint(ctx, mode, id, before.Peer.Endpoint, opts); err != nil {
			t.Fatalf("%s: %v", id, err)
		}
		got, _ := store.Get(id)
		if got.Interface.PrivateKey != newPriv {
			t.Fatalf("%s: ключ туннеля не сменён", id)
		}
		want := before.Interface
		want.PrivateKey = newPriv
		if got.Interface != want || got.Peer.Endpoint != before.Peer.Endpoint || got.Peer.PublicKey != before.Peer.PublicKey {
			t.Fatalf("%s: вместе с ключом изменилось лишнее", id)
		}
	}
	if svc.restartCalls != 1 {
		t.Fatalf("перезапусков %d, нужен один — у зависшего kernel-туннеля", svc.restartCalls)
	}
}
