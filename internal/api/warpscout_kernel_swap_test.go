package api

import (
	"bytes"
	"context"
	"encoding/base64"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/ops"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

type fakeKernelStateMgr struct {
	mu      sync.Mutex
	running bool
}

func (m *fakeKernelStateMgr) GetState(_ context.Context, _ string) tunnel.StateInfo {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.running {
		return tunnel.StateInfo{
			State:          tunnel.StateRunning,
			BackendType:    "kernel",
			OpkgTunExists:  true,
			ProcessRunning: true,
			InterfaceUp:    true,
		}
	}
	// На Keenetic OS 5.0+ после Stop запись OpkgTun остаётся в NDMS.
	return tunnel.StateInfo{
		State:         tunnel.StateStopped,
		BackendType:   "kernel",
		OpkgTunExists: true,
	}
}

type fakeKernelOp struct {
	ops.Operator
	stateMgr *fakeKernelStateMgr
	mu       sync.Mutex
	actions  []string
	lastAddr string
}

func (o *fakeKernelOp) ColdStart(_ context.Context, cfg tunnel.Config) error {
	o.stateMgr.mu.Lock()
	o.stateMgr.running = true
	o.stateMgr.mu.Unlock()
	o.mu.Lock()
	o.lastAddr = cfg.Address
	o.actions = append(o.actions, "coldstart:"+cfg.Address)
	o.mu.Unlock()
	return nil
}

func (o *fakeKernelOp) Stop(_ context.Context, id, _ string) error {
	o.stateMgr.mu.Lock()
	o.stateMgr.running = false
	o.stateMgr.mu.Unlock()
	o.mu.Lock()
	o.actions = append(o.actions, "stop:"+id)
	o.mu.Unlock()
	return nil
}

func (o *fakeKernelOp) ApplyConfig(_ context.Context, _, _ string) error { return nil }
func (o *fakeKernelOp) SetupEndpointRoute(_ context.Context, _, endpoint, _, _ string) (string, error) {
	ip, _, _ := strings.Cut(endpoint, ":")
	return ip, nil
}
func (o *fakeKernelOp) CleanupEndpointRoute(_ context.Context, _ string) error { return nil }
func (o *fakeKernelOp) GetTrackedEndpointIP(_ string) string                   { return "" }
func (o *fakeKernelOp) GetDefaultGatewayInterface(_ context.Context) (string, error) {
	return "eth3", nil
}
func (o *fakeKernelOp) GetSystemName(_ context.Context, ndmsID string) string {
	if ndmsID == "ISP" {
		return "eth3"
	}
	return ndmsID
}
func (o *fakeKernelOp) SetMTU(_ context.Context, _ string, _ int) error       { return nil }
func (o *fakeKernelOp) SyncDNS(_ context.Context, _ string, _ []string) error { return nil }
func (o *fakeKernelOp) SyncAddress(_ context.Context, _ string, _ string, _ int, _ string) error {
	return nil
}
func (o *fakeKernelOp) UpdateDescription(_ context.Context, _, _, _ string) error { return nil }

func kernelSwapTestPubKey(b byte) string {
	return base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{b}, 32))
}

func TestWarpTunnelOps_SwapManagedKernelAddressUsesReplaceConfigAndKeepalive(t *testing.T) {
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = t.TempDir()
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	privOld, _, _, err := warpscout.GenerateProtonKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	privNew, _, _, err := warpscout.GenerateProtonKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	peerOld, peerNew := kernelSwapTestPubKey(51), kernelSwapTestPubKey(52)
	pskOld, pskNew := kernelSwapTestPubKey(53), kernelSwapTestPubKey(54)

	if err := store.Create(&storage.AWGTunnel{
		ID:      "awg10",
		Name:    "Proton Custom",
		Enabled: true,
		Backend: "kernel",
		Interface: storage.AWGInterface{
			PrivateKey: privOld,
			Address:    "10.2.0.2/32",
			DNS:        "10.2.0.1",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:           peerOld,
			PresharedKey:        pskOld,
			Endpoint:            "185.1.1.1:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "25",
		},
	}); err != nil {
		t.Fatal(err)
	}

	sm := &fakeKernelStateMgr{running: true}
	kop := &fakeKernelOp{stateMgr: sm}
	wanModel := wan.NewModel()
	wanModel.Populate([]wan.Interface{{Name: "eth3", ID: "ISP", Up: true}})
	svc := service.New(store, nil, kop, sm, wanModel, nil)
	orch := orchestrator.New(store, kop, nil, sm, wanModel, nil)
	orch.LoadState(context.Background())
	svc.SetOrchestrator(orch)

	var th *TunnelsHandler
	th = NewTunnelsHandler(svc, store, nil)
	th.orch = orch
	opsAdapter := &WarpTunnelOps{
		Svc:     svc,
		Store:   store,
		Tunnels: th,
		RotateKernelPort: func(context.Context, string) error {
			return nil
		},
		ProtonLookup: func(mode warpscout.TargetMode, id, _, _ string) (bool, string, string) {
			return mode == warpscout.TargetKernel && id == "awg10", "Proton Custom", "NL"
		},
	}

	opts := warpscout.SwapOptions{
		Protocol:        warpscout.ProtocolAWG,
		AWG:             warpscout.AWGParams{TimingJitter: false, Jc: 3, Jmin: 20, Jmax: 50},
		PeerPublicKey:   peerNew,
		PrivateKey:      privNew,
		AddressV4:       "10.9.0.2/32",
		DNSV4:           "10.9.0.1",
		SetDNS:          true,
		PresharedKey:    pskNew,
		SetPresharedKey: true,
		Keepalive:       15,
		VerifyMode:      warpscout.VerifyModeProton,
	}
	if err := opsAdapter.SwapEndpoint(context.Background(), warpscout.TargetKernel, "awg10", "185.2.2.2:443", opts); err != nil {
		t.Fatalf("SwapEndpoint commit на ServiceImpl: %v", err)
	}
	committed, _ := store.Get("awg10")
	if committed.Interface.Address != "10.9.0.2/32" || committed.Peer.PersistentKeepalive != "15" || committed.Interface.PrivateKey != privNew || !committed.Enabled {
		t.Fatalf("ServiceImpl swap должен зафиксировать 10.9.0.2/32, Keepalive=15 и Enabled=true: %+v %+v enabled=%v", committed.Interface, committed.Peer, committed.Enabled)
	}
	confBytes, err := os.ReadFile(tunnel.NewNames("awg10").ConfPath)
	if err != nil {
		t.Fatal(err)
	}
	confText := string(confBytes)
	if !strings.Contains(confText, "Endpoint = 185.2.2.2:443") || !strings.Contains(confText, "PersistentKeepalive = 15") || !strings.Contains(confText, privNew) {
		t.Fatalf(".conf (awg setconf) не обновился через ReplaceConfig: %s", confText)
	}
	kop.mu.Lock()
	hist := strings.Join(kop.actions, ",")
	kop.mu.Unlock()
	if !strings.Contains(hist, "stop:awg10,coldstart:10.9.0.2") {
		t.Fatalf("kernel address swap обязан сделать Stop -> ColdStart с новым IP, actions=%s", hist)
	}

	// Обратный SwapEndpoint (включая очистку DNS/PSK) возвращает 10.2.0.2/32, Keepalive=25 и исходный ключ.
	rbOpts := warpscout.SwapOptions{
		Protocol:        warpscout.ProtocolAWG,
		PeerPublicKey:   peerOld,
		PrivateKey:      privOld,
		AddressV4:       "10.2.0.2/32",
		DNSV4:           "10.2.0.1",
		SetDNS:          true,
		PresharedKey:    pskOld,
		SetPresharedKey: true,
		Keepalive:       25,
		VerifyMode:      warpscout.VerifyModeProton,
	}
	if err := opsAdapter.SwapEndpoint(context.Background(), warpscout.TargetKernel, "awg10", "185.1.1.1:51820", rbOpts); err != nil {
		t.Fatalf("SwapEndpoint rollback на ServiceImpl: %v", err)
	}
	afterRB, _ := store.Get("awg10")
	if afterRB.Interface.Address != "10.2.0.2/32" || afterRB.Peer.PersistentKeepalive != "25" || afterRB.Interface.PrivateKey != privOld || !afterRB.Enabled {
		t.Fatalf("после обратного swap Address/Keepalive/PrivateKey/Enabled не восстановлены: %+v %+v enabled=%v", afterRB.Interface, afterRB.Peer, afterRB.Enabled)
	}
	if !sm.GetState(context.Background(), "awg10").InterfaceUp {
		t.Fatal("после обратного swap kernel-туннель обязан снова работать")
	}
}

type failOnceReplaceSvc struct {
	TunnelService
	failNextReplace      bool
	failNextStop         bool
	failNextStart        bool
	partialStartThenFail bool
	failStartRemaining   int
	onFailReplace        func()
}

func (f *failOnceReplaceSvc) ReplaceConfig(ctx context.Context, tunnelID, confContent, newName string) error {
	if f.failNextReplace {
		f.failNextReplace = false
		if f.onFailReplace != nil {
			f.onFailReplace()
			f.onFailReplace = nil
		}
		return errors.New("simulated replace failure after Stop")
	}
	return f.TunnelService.ReplaceConfig(ctx, tunnelID, confContent, newName)
}

func (f *failOnceReplaceSvc) Stop(ctx context.Context, tunnelID string) error {
	if f.failNextStop {
		f.failNextStop = false
		_ = f.TunnelService.Stop(ctx, tunnelID)
		return errors.New("simulated non-lock stop failure after PersistStopped")
	}
	return f.TunnelService.Stop(ctx, tunnelID)
}

func (f *failOnceReplaceSvc) Start(ctx context.Context, tunnelID string) error {
	if f.partialStartThenFail {
		f.partialStartThenFail = false
		_ = f.TunnelService.Start(ctx, tunnelID)
		return errors.New("simulated post-start failure after ColdStartKernel")
	}
	if f.failStartRemaining > 0 {
		f.failStartRemaining--
		return errors.New("simulated start failure")
	}
	if f.failNextStart {
		f.failNextStart = false
		return errors.New("simulated start failure after ReplaceConfig")
	}
	return f.TunnelService.Start(ctx, tunnelID)
}

func TestWarpTunnelOps_SwapManagedRestoresEnabledIfStopPrecededReplaceError(t *testing.T) {
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = t.TempDir()
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	privOld, _, _, _ := warpscout.GenerateProtonKeyPair()
	privNew, _, _, _ := warpscout.GenerateProtonKeyPair()
	if err := store.Create(&storage.AWGTunnel{
		ID:      "awg10",
		Name:    "Proton Custom",
		Enabled: true,
		Backend: "kernel",
		Interface: storage.AWGInterface{
			PrivateKey: privOld,
			Address:    "10.2.0.2/32",
			DNS:        "10.2.0.1",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:           kernelSwapTestPubKey(61),
			Endpoint:            "185.1.1.1:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "25",
		},
	}); err != nil {
		t.Fatal(err)
	}

	sm := &fakeKernelStateMgr{running: true}
	baseOp := &fakeKernelOp{stateMgr: sm}
	ctx, cancel := context.WithCancel(context.Background())
	kop := &cancellingStopOp{fakeKernelOp: baseOp}
	wanModel := wan.NewModel()
	wanModel.Populate([]wan.Interface{{Name: "eth3", ID: "ISP", Up: true}})
	realSvc := service.New(store, nil, kop, sm, wanModel, nil)
	orch := orchestrator.New(store, kop, nil, sm, wanModel, nil)
	orch.LoadState(context.Background())
	realSvc.SetOrchestrator(orch)

	// Имитируем сценарий: Stop успешно сбросил Enabled=false, затем ReplaceConfig падает
	// и ctx отменяется, так что Start внутри catch-блока swapManaged не срабатывает,
	// а restoreKernelSwap (с новым undo-контекстом) обязан восстановить Enabled=true и поднять туннель.
	wrappedSvc := &failOnceReplaceSvc{
		TunnelService:   realSvc,
		failNextReplace: true,
		onFailReplace:   cancel,
	}

	opsAdapter := &WarpTunnelOps{
		Svc:   wrappedSvc,
		Store: store,
		Tunnels: func() *TunnelsHandler {
			h := NewTunnelsHandler(wrappedSvc, store, nil)
			h.orch = orch
			return h
		}(),
		ProtonLookup: func(mode warpscout.TargetMode, id, _, _ string) (bool, string, string) {
			return mode == warpscout.TargetKernel && id == "awg10", "Proton Custom", "NL"
		},
	}
	opts := warpscout.SwapOptions{
		Protocol:      warpscout.ProtocolAWG,
		PeerPublicKey: kernelSwapTestPubKey(62),
		PrivateKey:    privNew,
		AddressV4:     "10.9.0.2/32",
		DNSV4:         "10.9.0.1",
		SetDNS:        true,
		VerifyMode:    warpscout.VerifyModeProton,
	}
	swapErr := opsAdapter.SwapEndpoint(ctx, warpscout.TargetKernel, "awg10", "185.2.2.2:443", opts)
	if swapErr == nil {
		t.Fatal("SwapEndpoint должен вернуть ошибку при падении ReplaceConfig")
	}
	restored, _ := store.Get("awg10")
	if !restored.Enabled || restored.Interface.Address != "10.2.0.2/32" {
		t.Fatalf("после отката ReplaceConfig-ошибки туннель обязан остаться Enabled=true с прежним IP: %+v", restored)
	}
	if !sm.GetState(context.Background(), "awg10").InterfaceUp {
		t.Fatalf("после отката kernel-туннель обязан снова работать (InterfaceUp=true), err=%v actions=%v", swapErr, baseOp.actions)
	}
}

func TestWarpTunnelOps_SwapManagedRestoresIfStartFailsAfterAddressSwap(t *testing.T) {
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = t.TempDir()
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	privOld, _, _, _ := warpscout.GenerateProtonKeyPair()
	privNew, _, _, _ := warpscout.GenerateProtonKeyPair()
	if err := store.Create(&storage.AWGTunnel{
		ID:      "awg10",
		Name:    "Proton Custom",
		Enabled: true,
		Backend: "kernel",
		Interface: storage.AWGInterface{
			PrivateKey: privOld,
			Address:    "10.2.0.2/32",
			DNS:        "10.2.0.1",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:           kernelSwapTestPubKey(63),
			PresharedKey:        kernelSwapTestPubKey(64),
			Endpoint:            "185.1.1.1:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "25",
		},
	}); err != nil {
		t.Fatal(err)
	}

	sm := &fakeKernelStateMgr{running: true}
	kop := &fakeKernelOp{stateMgr: sm}
	wanModel := wan.NewModel()
	wanModel.Populate([]wan.Interface{{Name: "eth3", ID: "ISP", Up: true}})
	realSvc := service.New(store, nil, kop, sm, wanModel, nil)
	orch := orchestrator.New(store, kop, nil, sm, wanModel, nil)
	orch.LoadState(context.Background())
	realSvc.SetOrchestrator(orch)

	wrappedSvc := &failOnceReplaceSvc{TunnelService: realSvc, failNextStart: true}
	opsAdapter := &WarpTunnelOps{
		Svc:   wrappedSvc,
		Store: store,
		Tunnels: func() *TunnelsHandler {
			h := NewTunnelsHandler(wrappedSvc, store, nil)
			h.orch = orch
			return h
		}(),
		RotateKernelPort: func(context.Context, string) error { return nil },
		ProtonLookup: func(mode warpscout.TargetMode, id, _, _ string) (bool, string, string) {
			return mode == warpscout.TargetKernel && id == "awg10", "Proton Custom", "NL"
		},
	}
	opts := warpscout.SwapOptions{
		Protocol:        warpscout.ProtocolAWG,
		AWG:             warpscout.AWGParams{Jc: 3, Jmin: 20, Jmax: 50},
		PeerPublicKey:   kernelSwapTestPubKey(65),
		PrivateKey:      privNew,
		AddressV4:       "10.9.0.2/32",
		DNSV4:           "10.9.0.1",
		SetDNS:          true,
		SetPresharedKey: true,
		VerifyMode:      warpscout.VerifyModeProton,
	}
	err := opsAdapter.SwapEndpoint(context.Background(), warpscout.TargetKernel, "awg10", "185.2.2.2:443", opts)
	if err == nil || wrappedSvc.failNextStart {
		t.Fatalf("SwapEndpoint должен дойти до Start и упасть на нём (err=%v failNextStart=%v)", err, wrappedSvc.failNextStart)
	}
	restored, _ := store.Get("awg10")
	if !restored.Enabled || restored.Interface.Address != "10.2.0.2/32" || restored.Peer.Endpoint != "185.1.1.1:51820" {
		t.Fatalf("после падения Start должен восстановиться исходный .conf и store, got=%+v", restored)
	}
	if !sm.GetState(context.Background(), "awg10").InterfaceUp {
		t.Fatalf("после отката Start kernel-туннель обязан снова работать: actions=%v", kop.actions)
	}
}

func TestWarpTunnelOps_SwapManagedSyncsOrchestratorWhenRollbackStartFails(t *testing.T) {
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = t.TempDir()
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	privOld, _, _, _ := warpscout.GenerateProtonKeyPair()
	privNew, _, _, _ := warpscout.GenerateProtonKeyPair()
	if err := store.Create(&storage.AWGTunnel{
		ID:      "awg10",
		Name:    "Proton Custom",
		Enabled: true,
		Backend: "kernel",
		Interface: storage.AWGInterface{
			PrivateKey: privOld,
			Address:    "10.2.0.2/32",
			DNS:        "10.2.0.1",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:           kernelSwapTestPubKey(66),
			Endpoint:            "185.1.1.1:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "25",
		},
	}); err != nil {
		t.Fatal(err)
	}

	sm := &fakeKernelStateMgr{running: true}
	kop := &fakeKernelOp{stateMgr: sm}
	wanModel := wan.NewModel()
	wanModel.Populate([]wan.Interface{{Name: "eth3", ID: "ISP", Up: true}})
	realSvc := service.New(store, nil, kop, sm, wanModel, nil)
	orch := orchestrator.New(store, kop, nil, sm, wanModel, nil)
	orch.SetBaseContext(context.Background())
	orch.LoadState(context.Background())
	realSvc.SetOrchestrator(orch)

	// Fail Start TWICE: once on the new config Start, once inside restoreKernelSwap().
	// After SwapEndpoint returns err, store has Enabled=true, AND orchestrator MUST also have
	// Enabled=true synced via RefreshTunnelState so a subsequent EventWANUp recovers the tunnel!
	wrappedSvc := &failOnceReplaceSvc{TunnelService: realSvc, failStartRemaining: 2}
	opsAdapter := &WarpTunnelOps{
		Svc:   wrappedSvc,
		Store: store,
		Tunnels: func() *TunnelsHandler {
			h := NewTunnelsHandler(wrappedSvc, store, nil)
			h.orch = orch
			return h
		}(),
		RotateKernelPort: func(context.Context, string) error { return nil },
		ProtonLookup: func(mode warpscout.TargetMode, id, _, _ string) (bool, string, string) {
			return mode == warpscout.TargetKernel && id == "awg10", "Proton Custom", "NL"
		},
	}
	opts := warpscout.SwapOptions{
		Protocol:      warpscout.ProtocolAWG,
		AWG:           warpscout.AWGParams{Jc: 3, Jmin: 20, Jmax: 50},
		PeerPublicKey: kernelSwapTestPubKey(67),
		PrivateKey:    privNew,
		AddressV4:     "10.9.0.2/32",
		VerifyMode:    warpscout.VerifyModeProton,
	}
	if err := opsAdapter.SwapEndpoint(context.Background(), warpscout.TargetKernel, "awg10", "185.2.2.2:443", opts); err == nil || wrappedSvc.failStartRemaining != 0 {
		t.Fatalf("SwapEndpoint обязан упасть на Start и на Start внутри restoreKernelSwap (err=%v remaining=%d)", err, wrappedSvc.failStartRemaining)
	}
	if sm.GetState(context.Background(), "awg10").InterfaceUp {
		t.Fatal("ожидали остановленный туннель, пока откат Start тоже упал")
	}
	if err := orch.HandleEvent(context.Background(), orchestrator.Event{Type: orchestrator.EventWANUp, WANIface: "eth3"}); err != nil {
		t.Fatalf("HandleEvent EventWANUp: %v", err)
	}
	if !sm.GetState(context.Background(), "awg10").InterfaceUp {
		t.Fatalf("orchestrator обязан поднять восстановленный туннель по EventWANUp (RefreshTunnelState в restoreKernelSwap): actions=%v", kop.actions)
	}
}

func TestWarpTunnelOps_SwapManagedClearingPSKClearsStaleEndpointState(t *testing.T) {
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = t.TempDir()
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	privOld, _, _, _ := warpscout.GenerateProtonKeyPair()
	if err := store.Create(&storage.AWGTunnel{
		ID:                 "awg10",
		Name:               "Proton Custom",
		Enabled:            false,
		Backend:            "kernel",
		ResolvedEndpointIP: "185.1.1.1",
		ActiveWAN:          "eth3",
		Interface: storage.AWGInterface{
			PrivateKey: privOld,
			Address:    "10.2.0.2/32",
			DNS:        "10.2.0.1",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:           kernelSwapTestPubKey(68),
			PresharedKey:        kernelSwapTestPubKey(69),
			Endpoint:            "185.1.1.1:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "25",
		},
	}); err != nil {
		t.Fatal(err)
	}

	sm := &fakeKernelStateMgr{running: false}
	kop := &fakeKernelOp{stateMgr: sm}
	wanModel := wan.NewModel()
	wanModel.Populate([]wan.Interface{{Name: "eth3", ID: "ISP", Up: true}})
	realSvc := service.New(store, nil, kop, sm, wanModel, nil)
	orch := orchestrator.New(store, kop, nil, sm, wanModel, nil)
	orch.LoadState(context.Background())
	realSvc.SetOrchestrator(orch)

	opsAdapter := &WarpTunnelOps{
		Svc:   realSvc,
		Store: store,
		Tunnels: func() *TunnelsHandler {
			h := NewTunnelsHandler(realSvc, store, nil)
			h.orch = orch
			return h
		}(),
		ProtonLookup: func(mode warpscout.TargetMode, id, _, _ string) (bool, string, string) {
			return mode == warpscout.TargetKernel && id == "awg10", "Proton Free", "NL"
		},
	}
	err := opsAdapter.SwapEndpoint(context.Background(), warpscout.TargetKernel, "awg10", "185.2.2.2:443", warpscout.SwapOptions{
		Protocol:        warpscout.ProtocolAWG,
		AWG:             warpscout.AWGParams{Jc: 3, Jmin: 20, Jmax: 50},
		PeerPublicKey:   kernelSwapTestPubKey(70),
		SetPresharedKey: true,
		PresharedKey:    "",
		VerifyMode:      warpscout.VerifyModeProton,
	})
	if err != nil {
		t.Fatalf("SwapEndpoint clearing PSK failed: %v", err)
	}
	got, err := store.Get("awg10")
	if err != nil {
		t.Fatal(err)
	}
	if got.Peer.PresharedKey != "" || got.Peer.Endpoint != "185.2.2.2:443" {
		t.Fatalf("expected cleared PSK and new endpoint, got %+v", got.Peer)
	}
	if got.ResolvedEndpointIP != "" || got.ActiveWAN != "" {
		t.Fatalf("stopped tunnel endpoint change in clearingPSK must clear stale ResolvedEndpointIP/ActiveWAN: resolved=%q wan=%q", got.ResolvedEndpointIP, got.ActiveWAN)
	}
}

func TestWarpTunnelOps_SwapManagedRestoresEnabledWhenStopFailsNonLockAndReadsSecrets(t *testing.T) {
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = t.TempDir()
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	privOld, _, _, _ := warpscout.GenerateProtonKeyPair()
	privNew, _, _, _ := warpscout.GenerateProtonKeyPair()
	pskOld := kernelSwapTestPubKey(71)
	if err := store.Create(&storage.AWGTunnel{
		ID:      "awg10",
		Name:    "Proton Custom",
		Enabled: true,
		Backend: "kernel",
		Interface: storage.AWGInterface{
			PrivateKey: privOld,
			Address:    "10.2.0.2/32",
			DNS:        "10.2.0.1",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:           kernelSwapTestPubKey(72),
			PresharedKey:        pskOld,
			Endpoint:            "185.1.1.1:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "25",
		},
	}); err != nil {
		t.Fatal(err)
	}

	sm := &fakeKernelStateMgr{running: true}
	kop := &fakeKernelOp{stateMgr: sm}
	wanModel := wan.NewModel()
	wanModel.Populate([]wan.Interface{{Name: "eth3", ID: "ISP", Up: true}})
	realSvc := service.New(store, nil, kop, sm, wanModel, nil)
	orch := orchestrator.New(store, kop, nil, sm, wanModel, nil)
	orch.SetBaseContext(context.Background())
	orch.LoadState(context.Background())
	realSvc.SetOrchestrator(orch)

	wrappedSvc := &failOnceReplaceSvc{TunnelService: realSvc, failNextStop: true}
	opsAdapter := &WarpTunnelOps{
		Svc:   wrappedSvc,
		Store: store,
		Tunnels: func() *TunnelsHandler {
			h := NewTunnelsHandler(wrappedSvc, store, nil)
			h.orch = orch
			return h
		}(),
		ProtonLookup: func(mode warpscout.TargetMode, id, _, _ string) (bool, string, string) {
			return mode == warpscout.TargetKernel && id == "awg10", "Proton Custom", "NL"
		},
	}

	sec, ok := opsAdapter.ReadProtonSecrets(context.Background(), warpscout.TargetKernel, "awg10")
	if !ok || sec.PrivateKey != privOld || sec.PresharedKey != pskOld || sec.DNSV4 != "10.2.0.1" || sec.Keepalive != 25 {
		t.Fatalf("ReadProtonSecrets вернул неполные секреты: ok=%v sec=%+v", ok, sec)
	}

	err := opsAdapter.SwapEndpoint(context.Background(), warpscout.TargetKernel, "awg10", "185.2.2.2:443", warpscout.SwapOptions{
		Protocol:      warpscout.ProtocolAWG,
		AWG:           warpscout.AWGParams{Jc: 3, Jmin: 20, Jmax: 50},
		PeerPublicKey: kernelSwapTestPubKey(73),
		PrivateKey:    privNew,
		AddressV4:     "10.9.0.2/32",
		VerifyMode:    warpscout.VerifyModeProton,
	})
	if err == nil || wrappedSvc.failNextStop {
		t.Fatalf("expected non-lock Stop failure, got err=%v failNextStop=%v", err, wrappedSvc.failNextStop)
	}
	got, _ := store.Get("awg10")
	if !got.Enabled {
		t.Fatalf("при не-lock ошибке Stop туннель должен остаться Enabled=true в store: %+v", got)
	}
	if !sm.GetState(context.Background(), "awg10").InterfaceUp {
		t.Fatalf("при не-lock ошибке Stop туннель должен подняться обратно через Restart: actions=%v", kop.actions)
	}
}

func TestWarpTunnelOps_SwapManagedRestoreStopsIfStartPartiallyStartedKernel(t *testing.T) {
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = t.TempDir()
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	privOld, _, _, _ := warpscout.GenerateProtonKeyPair()
	privNew, _, _, _ := warpscout.GenerateProtonKeyPair()
	if err := store.Create(&storage.AWGTunnel{
		ID:      "awg10",
		Name:    "Proton Custom",
		Enabled: true,
		Backend: "kernel",
		Interface: storage.AWGInterface{
			PrivateKey: privOld,
			Address:    "10.2.0.2/32",
			DNS:        "10.2.0.1",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:           kernelSwapTestPubKey(74),
			Endpoint:            "185.1.1.1:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "25",
		},
	}); err != nil {
		t.Fatal(err)
	}

	sm := &fakeKernelStateMgr{running: true}
	kop := &fakeKernelOp{stateMgr: sm}
	wanModel := wan.NewModel()
	wanModel.Populate([]wan.Interface{{Name: "eth3", ID: "ISP", Up: true}})
	realSvc := service.New(store, nil, kop, sm, wanModel, nil)
	orch := orchestrator.New(store, kop, nil, sm, wanModel, nil)
	orch.SetBaseContext(context.Background())
	orch.LoadState(context.Background())
	realSvc.SetOrchestrator(orch)

	wrappedSvc := &failOnceReplaceSvc{TunnelService: realSvc, partialStartThenFail: true}
	opsAdapter := &WarpTunnelOps{
		Svc:   wrappedSvc,
		Store: store,
		Tunnels: func() *TunnelsHandler {
			h := NewTunnelsHandler(wrappedSvc, store, nil)
			h.orch = orch
			return h
		}(),
		RotateKernelPort: func(context.Context, string) error { return nil },
		ProtonLookup: func(mode warpscout.TargetMode, id, _, _ string) (bool, string, string) {
			return mode == warpscout.TargetKernel && id == "awg10", "Proton Custom", "NL"
		},
	}

	err := opsAdapter.SwapEndpoint(context.Background(), warpscout.TargetKernel, "awg10", "185.2.2.2:443", warpscout.SwapOptions{
		Protocol:      warpscout.ProtocolAWG,
		AWG:           warpscout.AWGParams{Jc: 3, Jmin: 20, Jmax: 50},
		PeerPublicKey: kernelSwapTestPubKey(75),
		PrivateKey:    privNew,
		AddressV4:     "10.9.0.2/32",
		VerifyMode:    warpscout.VerifyModeProton,
	})
	if err == nil || wrappedSvc.partialStartThenFail {
		t.Fatalf("expected post-start error, got err=%v partialStartThenFail=%v", err, wrappedSvc.partialStartThenFail)
	}
	kop.mu.Lock()
	lastAddr := kop.lastAddr
	actions := append([]string(nil), kop.actions...)
	kop.mu.Unlock()
	if lastAddr != "10.2.0.2" {
		t.Fatalf("restoreKernelSwap обязан остановить частично поднятый интерфейс и перезапустить исходный IP 10.2.0.2: lastAddr=%q actions=%v", lastAddr, actions)
	}
	if !sm.GetState(context.Background(), "awg10").InterfaceUp {
		t.Fatalf("ожидали живой восстановленный kernel-туннель: actions=%v", actions)
	}
}

type cancellingStopOp struct {
	*fakeKernelOp
}

func (c *cancellingStopOp) ColdStart(ctx context.Context, cfg tunnel.Config) error {
	if ctx.Err() != nil {
		return ctx.Err()
	}
	return c.fakeKernelOp.ColdStart(ctx, cfg)
}
