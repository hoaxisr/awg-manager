package service

import (
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
	"github.com/hoaxisr/awg-manager/internal/tunnel/ops"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// === Mock implementations ===

// MockStateManager is a mock state manager.
type MockStateManager struct {
	states map[string]tunnel.StateInfo
}

func NewMockStateManager() *MockStateManager {
	return &MockStateManager{states: make(map[string]tunnel.StateInfo)}
}

func (m *MockStateManager) GetState(ctx context.Context, tunnelID string) tunnel.StateInfo {
	if s, ok := m.states[tunnelID]; ok {
		return s
	}
	return tunnel.StateInfo{State: tunnel.StateNotCreated}
}

func (m *MockStateManager) SetState(tunnelID string, state tunnel.StateInfo) {
	m.states[tunnelID] = state
}

// MockOperator is a mock operator.
type MockOperator struct {
	startError       error
	stopError        error
	deleteError      error
	applyConfigError error
	setMTUError      error

	// SetupEndpointRouteIP is the IP returned by SetupEndpointRoute.
	SetupEndpointRouteIP string
	// TrackedEndpointIPs maps tunnelID -> IP for GetTrackedEndpointIP.
	TrackedEndpointIPs map[string]string

	StartCalls                   []tunnel.Config
	StopCalls                    []string
	DeleteCalls                  []string
	ReconcileCalls               []tunnel.Config
	ApplyConfigCalls             []struct{ ID, Path string }
	SetupEndpointRouteCalls      []struct{ ID, Endpoint, ISP string }
	CleanupEndpointRouteCalls    []string
	RestoreEndpointTrackingCalls []struct{ ID, Endpoint string }
	SetMTUCalls                  []struct {
		ID  string
		MTU int
	}
	UpdateDescriptionCalls []descCall
	// UpdateDescriptionErr — ответ UpdateDescription по prevName (нет ключа — nil).
	UpdateDescriptionErr map[string]error
	SyncDNSCalls         [][]string
	SyncAddressCalls     []struct {
		ID, Addr, IPv6 string
		Prefix         int
	}

	CaptureDescriptionCalls []descCall
}

func (m *MockOperator) ColdStart(ctx context.Context, cfg tunnel.Config) error {
	m.StartCalls = append(m.StartCalls, cfg)
	return m.startError
}

func (m *MockOperator) Stop(ctx context.Context, tunnelID, _ string) error {
	m.StopCalls = append(m.StopCalls, tunnelID)
	return m.stopError
}

func (m *MockOperator) Delete(ctx context.Context, stored *storage.AWGTunnel) error {
	m.DeleteCalls = append(m.DeleteCalls, stored.ID)
	return m.deleteError
}

func (m *MockOperator) Reconcile(ctx context.Context, cfg tunnel.Config) error {
	m.ReconcileCalls = append(m.ReconcileCalls, cfg)
	return nil
}

func (m *MockOperator) ApplyConfig(ctx context.Context, tunnelID, configPath string) error {
	m.ApplyConfigCalls = append(m.ApplyConfigCalls, struct{ ID, Path string }{tunnelID, configPath})
	return m.applyConfigError
}

func (m *MockOperator) SetupEndpointRoute(ctx context.Context, tunnelID, endpoint, ispInterface, _ string) (string, error) {
	m.SetupEndpointRouteCalls = append(m.SetupEndpointRouteCalls, struct{ ID, Endpoint, ISP string }{tunnelID, endpoint, ispInterface})
	return m.SetupEndpointRouteIP, nil
}

func (m *MockOperator) CleanupEndpointRoute(ctx context.Context, tunnelID string) error {
	m.CleanupEndpointRouteCalls = append(m.CleanupEndpointRouteCalls, tunnelID)
	return nil
}

func (m *MockOperator) RestoreEndpointTracking(ctx context.Context, tunnelID, endpoint string) (string, error) {
	m.RestoreEndpointTrackingCalls = append(m.RestoreEndpointTrackingCalls, struct{ ID, Endpoint string }{tunnelID, endpoint})
	return m.SetupEndpointRouteIP, nil
}

func (m *MockOperator) GetTrackedEndpointIP(tunnelID string) string {
	if m.TrackedEndpointIPs != nil {
		return m.TrackedEndpointIPs[tunnelID]
	}
	return m.SetupEndpointRouteIP
}

func (m *MockOperator) SetMTU(ctx context.Context, tunnelID string, mtu int) error {
	m.SetMTUCalls = append(m.SetMTUCalls, struct {
		ID  string
		MTU int
	}{tunnelID, mtu})
	return m.setMTUError
}

func (m *MockOperator) Suspend(ctx context.Context, tunnelID string) error {
	return nil
}

func (m *MockOperator) Resume(ctx context.Context, tunnelID string) error {
	return nil
}

func (m *MockOperator) SetDefaultRoute(ctx context.Context, tunnelID string) error {
	return nil
}

func (m *MockOperator) RemoveDefaultRoute(ctx context.Context, tunnelID string) error {
	return nil
}

// descCall — вызов записи описания: Prev — имя до переименования (по нему
// оператор проверяет владение записью), у захвата пусто.
type descCall struct{ ID, Prev, Desc string }

func (m *MockOperator) UpdateDescription(ctx context.Context, tunnelID, prevName, description string) error {
	m.UpdateDescriptionCalls = append(m.UpdateDescriptionCalls, descCall{tunnelID, prevName, description})
	return m.UpdateDescriptionErr[prevName]
}

func (m *MockOperator) CaptureDescription(ctx context.Context, tunnelID, description string) error {
	m.CaptureDescriptionCalls = append(m.CaptureDescriptionCalls, descCall{ID: tunnelID, Desc: description})
	return nil
}

// SyncDNSCalls / SyncAddressCalls live on the MockOperator instance
// (not as package-level globals) so tests stay safe under t.Parallel().
func (m *MockOperator) SyncDNS(ctx context.Context, tunnelID string, dns []string) error {
	m.SyncDNSCalls = append(m.SyncDNSCalls, dns)
	return nil
}

func (m *MockOperator) SyncAddress(ctx context.Context, tunnelID string, address string, prefix int, ipv6 string) error {
	m.SyncAddressCalls = append(m.SyncAddressCalls, struct {
		ID, Addr, IPv6 string
		Prefix         int
	}{tunnelID, address, ipv6, prefix})
	return nil
}

func (m *MockOperator) GetDefaultGatewayInterface(ctx context.Context) (string, error) {
	return "PPPoE1", nil
}

func (m *MockOperator) GetSystemName(_ context.Context, ndmsID string) string { return ndmsID }

func (m *MockOperator) SetAppLogger(logger logging.AppLogger) {}

// Client VPN routing stubs
func (m *MockOperator) SetupClientRouteTable(ctx context.Context, kernelIface string, tableNum int) error {
	return nil
}
func (m *MockOperator) AddClientRule(ctx context.Context, clientIP string, tableNum int) error {
	return nil
}
func (m *MockOperator) RemoveClientRule(ctx context.Context, clientIP string, tableNum int) error {
	return nil
}
func (m *MockOperator) CleanupClientRouteTable(ctx context.Context, tableNum int) error {
	return nil
}
func (m *MockOperator) ListUsedRoutingTables(ctx context.Context) ([]int, error) {
	return nil, nil
}

// === Update tests (Bug F + diff sanity) ===

// newTestUpdateService spins up a minimal ServiceImpl suitable for
// Update precondition checks. Storage is not wired — we only need the
// branches that fail before any storage access.
func newTestUpdateService() *ServiceImpl {
	return &ServiceImpl{}
}

func TestUpdate_RejectsEmptyAddress(t *testing.T) {
	s := newTestUpdateService()
	old := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "", MTU: 1420}}
	if err := s.Update(context.Background(), old, new_); err == nil {
		t.Fatal("expected error for empty Address")
	}
}

func TestUpdate_RejectsZeroMTU(t *testing.T) {
	s := newTestUpdateService()
	old := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 0}}
	if err := s.Update(context.Background(), old, new_); err == nil {
		t.Fatal("expected error for zero MTU")
	}
}

func TestUpdate_RejectsNilStored(t *testing.T) {
	s := newTestUpdateService()
	if err := s.Update(context.Background(), nil, nil); err == nil {
		t.Fatal("expected error for nil snapshots")
	}
}

func TestUpdate_RejectsIDMismatch(t *testing.T) {
	s := newTestUpdateService()
	old := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awg1", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420}}
	if err := s.Update(context.Background(), old, new_); err == nil {
		t.Fatal("expected error for id mismatch")
	}
}

func TestUpdate_KernelAddressChangeBeforeFirstStart(t *testing.T) {
	dir := t.TempDir()
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = dir
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	sm := NewMockStateManager()
	sm.SetState("awg10", tunnel.StateInfo{State: tunnel.StateNotCreated})
	s := &ServiceImpl{state: sm}

	old := &storage.AWGTunnel{ID: "awg10", Backend: "kernel", Interface: storage.AWGInterface{Address: "10.0.0.1/32", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awg10", Backend: "kernel", Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420}}
	if err := s.Update(context.Background(), old, new_); err != nil {
		t.Fatalf("expected address change before first start to succeed, got: %v", err)
	}
}

func TestUpdate_KernelAddressChangeRejectedWhenOpkgTunExists(t *testing.T) {
	sm := NewMockStateManager()
	sm.SetState("awg10", tunnel.StateInfo{State: tunnel.StateStopped, OpkgTunExists: true, BackendType: "kernel"})
	s := &ServiceImpl{state: sm}

	old := &storage.AWGTunnel{ID: "awg10", Backend: "kernel", Interface: storage.AWGInterface{Address: "10.0.0.1/32", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awg10", Backend: "kernel", Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420}}
	if err := s.Update(context.Background(), old, new_); err == nil {
		t.Fatal("expected error when OpkgTun exists")
	}
}

func TestUpdate_KernelAddressChangeRejectedWhenProcessRunning(t *testing.T) {
	sm := NewMockStateManager()
	sm.SetState("awgm0", tunnel.StateInfo{State: tunnel.StateRunning, ProcessRunning: true, BackendType: "kernel"})
	s := &ServiceImpl{state: sm}

	old := &storage.AWGTunnel{ID: "awgm0", Backend: "kernel", Interface: storage.AWGInterface{Address: "10.0.0.1/32", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awgm0", Backend: "kernel", Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420}}
	if err := s.Update(context.Background(), old, new_); err == nil {
		t.Fatal("expected error when backend process is running")
	}
}

func TestUpdate_UserspaceAddressChangeAllowedWhenCreated(t *testing.T) {
	dir := t.TempDir()
	oldConfDir := tunnel.ConfDir
	tunnel.ConfDir = dir
	t.Cleanup(func() { tunnel.ConfDir = oldConfDir })

	sm := NewMockStateManager()
	sm.SetState("awg10", tunnel.StateInfo{State: tunnel.StateStopped, OpkgTunExists: true, BackendType: "userspace"})
	s := &ServiceImpl{state: sm}

	old := &storage.AWGTunnel{ID: "awg10", Interface: storage.AWGInterface{Address: "10.0.0.1/32", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awg10", Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420}}
	if err := s.Update(context.Background(), old, new_); err != nil {
		t.Fatalf("userspace address change must stay allowed (pre-PR behavior), got: %v", err)
	}
}

// === Diff helper tests ===

func TestAWGInterfaceEqual_SameValues(t *testing.T) {
	a := storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "1.1.1.1", AWGObfuscation: storage.AWGObfuscation{Qlen: 1000, Jc: 5}}
	b := a
	if !awgInterfaceEqual(a, b) {
		t.Fatal("expected equal")
	}
}

func TestAWGInterfaceEqual_DifferentDNS(t *testing.T) {
	a := storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "1.1.1.1"}
	b := a
	b.DNS = "8.8.8.8"
	if awgInterfaceEqual(a, b) {
		t.Fatal("expected not equal when DNS differs")
	}
}

func TestAWGPeerEqual_AllowedIPsOrderIgnored(t *testing.T) {
	// AllowedIPs is a set — order does not matter semantically.
	a := storage.AWGPeer{PublicKey: "k", AllowedIPs: []string{"10.0.0.0/24", "192.168.1.0/24"}}
	b := storage.AWGPeer{PublicKey: "k", AllowedIPs: []string{"192.168.1.0/24", "10.0.0.0/24"}}
	if !awgPeerEqual(a, b) {
		t.Fatal("expected equal when AllowedIPs differ only in order")
	}
}

func TestAWGPeerEqual_AllowedIPsContent(t *testing.T) {
	a := storage.AWGPeer{PublicKey: "k", AllowedIPs: []string{"10.0.0.0/24"}}
	b := storage.AWGPeer{PublicKey: "k", AllowedIPs: []string{"192.168.1.0/24"}}
	if awgPeerEqual(a, b) {
		t.Fatal("expected not equal when AllowedIPs content differs")
	}
}

func TestAWGPeerEqual_PSKChange(t *testing.T) {
	a := storage.AWGPeer{PublicKey: "k", PresharedKey: "psk1"}
	b := storage.AWGPeer{PublicKey: "k", PresharedKey: "psk2"}
	if awgPeerEqual(a, b) {
		t.Fatal("expected not equal when PSK differs")
	}
}

func TestAWGParamsEqual_Identical(t *testing.T) {
	a := storage.AWGInterface{AWGObfuscation: storage.AWGObfuscation{Qlen: 1000, Jc: 5, Jmin: 50, Jmax: 1000, S1: 100, H1: "h1"}}
	b := a
	if !awgParamsEqual(a, b) {
		t.Fatal("expected AWG params equal")
	}
}

func TestAWGParamsEqual_DifferentJc(t *testing.T) {
	a := storage.AWGInterface{AWGObfuscation: storage.AWGObfuscation{Qlen: 1000, Jc: 5}}
	b := a
	b.Jc = 7
	if awgParamsEqual(a, b) {
		t.Fatal("expected not equal when Jc differs")
	}
}

func TestAWGParamsEqual_IgnoresNonAWGFields(t *testing.T) {
	// Address/MTU/DNS/PrivateKey differ but AWG params are identical.
	a := storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "1.1.1.1", AWGObfuscation: storage.AWGObfuscation{Jc: 5, Qlen: 1000}}
	b := storage.AWGInterface{Address: "10.0.0.2", MTU: 1280, DNS: "8.8.8.8", AWGObfuscation: storage.AWGObfuscation{Jc: 5, Qlen: 1000}}
	if !awgParamsEqual(a, b) {
		t.Fatal("AWG params helper should ignore Address/MTU/DNS")
	}
}

// === kmodShapingChanged (#234 C-1 Option B) ===
//
// applyDiffNWG calls SyncKmodSlot exactly when one of the kmod-shaping
// fields changes. If a future edit forgets to include a new field that
// reaches /proc/awg_proxy/add, the kmod slot survives Update with stale
// params silently — these tests pin the four current shaping inputs.

func storedWith(privateKey, peerPubKey, endpoint string, obf storage.AWGObfuscation) *storage.AWGTunnel {
	return &storage.AWGTunnel{
		Interface: storage.AWGInterface{
			PrivateKey:     privateKey,
			AWGObfuscation: obf,
		},
		Peer: storage.AWGPeer{
			PublicKey: peerPubKey,
			Endpoint:  endpoint,
		},
	}
}

func TestKmodShapingChanged_PrivateKey(t *testing.T) {
	obf := storage.AWGObfuscation{Jc: 5}
	a := storedWith("priv-A", "pub-1", "1.2.3.4:5060", obf)
	b := storedWith("priv-B", "pub-1", "1.2.3.4:5060", obf)
	if !kmodShapingChanged(a, b) {
		t.Fatal("PrivateKey change must rebuild kmod slot")
	}
}

func TestKmodShapingChanged_PeerPublicKey(t *testing.T) {
	obf := storage.AWGObfuscation{Jc: 5}
	a := storedWith("priv-A", "pub-1", "1.2.3.4:5060", obf)
	b := storedWith("priv-A", "pub-2", "1.2.3.4:5060", obf)
	if !kmodShapingChanged(a, b) {
		t.Fatal("Peer.PublicKey change must rebuild kmod slot")
	}
}

func TestKmodShapingChanged_PeerEndpoint(t *testing.T) {
	obf := storage.AWGObfuscation{Jc: 5}
	a := storedWith("priv-A", "pub-1", "1.2.3.4:5060", obf)
	b := storedWith("priv-A", "pub-1", "9.8.7.6:5060", obf)
	if !kmodShapingChanged(a, b) {
		t.Fatal("Peer.Endpoint change must rebuild kmod slot")
	}
}

func TestKmodShapingChanged_Obfuscation(t *testing.T) {
	a := storedWith("priv-A", "pub-1", "1.2.3.4:5060", storage.AWGObfuscation{Jc: 5})
	b := storedWith("priv-A", "pub-1", "1.2.3.4:5060", storage.AWGObfuscation{Jc: 7})
	if !kmodShapingChanged(a, b) {
		t.Fatal("AWG obfuscation change must rebuild kmod slot")
	}
}

func TestKmodShapingChanged_IgnoresNonShapingFields(t *testing.T) {
	// Address/MTU/DNS and PresharedKey don't reach /proc/awg_proxy/add
	// — they should NOT trigger a slot rebuild.
	obf := storage.AWGObfuscation{Jc: 5}
	a := storedWith("priv-A", "pub-1", "1.2.3.4:5060", obf)
	a.Interface.Address = "10.0.0.1"
	a.Interface.MTU = 1420
	a.Interface.DNS = "1.1.1.1"
	a.Peer.PresharedKey = "psk-A"
	b := storedWith("priv-A", "pub-1", "1.2.3.4:5060", obf)
	b.Interface.Address = "10.0.0.2"
	b.Interface.MTU = 1280
	b.Interface.DNS = "8.8.8.8"
	b.Peer.PresharedKey = "psk-B"
	if kmodShapingChanged(a, b) {
		t.Fatal("Address/MTU/DNS/PSK don't shape the kmod slot; expected no rebuild trigger")
	}
}

// === applyDiffKernel integration tests (Bug A/B/C/D/E coverage) ===
//
// These tests call applyDiffKernel directly with a MockOperator to verify
// that field-level diffs trigger the correct Sync* dispatch. If any
// regression removes a per-field branch, one of these tests fails.

// newDiffTestService builds a minimal ServiceImpl wired to a MockOperator.
// state.Manager and nwgOperator are nil — applyDiffKernel only touches
// legacyOperator + lockTunnel/resolveWAN, which we drive through stub
// fields. resolveWAN is not called for non-endpoint changes.
func newDiffTestService(mockOp *MockOperator) *ServiceImpl {
	return &ServiceImpl{
		legacyOperator: mockOp,
	}
}

func TestApplyDiffKernel_DNSChange_CallsSyncDNS(t *testing.T) {
	mockOp := &MockOperator{}
	s := newDiffTestService(mockOp)
	old := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "1.1.1.1"}}
	new_ := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "8.8.8.8"}}

	if err := s.applyDiffKernel(context.Background(), old, new_); err != nil {
		t.Fatalf("unexpected: %v", err)
	}
	if len(mockOp.SyncDNSCalls) != 1 {
		t.Fatalf("expected 1 SyncDNS call, got %d", len(mockOp.SyncDNSCalls))
	}
	if len(mockOp.SyncDNSCalls[0]) != 1 || mockOp.SyncDNSCalls[0][0] != "8.8.8.8" {
		t.Fatalf("expected SyncDNS([8.8.8.8]), got %v", mockOp.SyncDNSCalls[0])
	}
}

func TestApplyDiffKernel_DNSCleared_CallsSyncDNSWithEmpty(t *testing.T) {
	mockOp := &MockOperator{}
	s := newDiffTestService(mockOp)
	old := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "1.1.1.1"}}
	new_ := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: ""}}

	if err := s.applyDiffKernel(context.Background(), old, new_); err != nil {
		t.Fatalf("unexpected: %v", err)
	}
	if len(mockOp.SyncDNSCalls) != 1 {
		t.Fatalf("expected 1 SyncDNS call, got %d", len(mockOp.SyncDNSCalls))
	}
	if mockOp.SyncDNSCalls[0] != nil {
		t.Fatalf("expected SyncDNS(nil) for cleared DNS, got %v", mockOp.SyncDNSCalls[0])
	}
}

func TestApplyDiffKernel_NoOpWhenIdentical(t *testing.T) {
	mockOp := &MockOperator{}
	s := newDiffTestService(mockOp)
	old := &storage.AWGTunnel{
		ID:           "awg0",
		Interface:    storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "1.1.1.1"},
		Peer:         storage.AWGPeer{Endpoint: "1.2.3.4:51820"},
		ISPInterface: "PPPoE0",
	}
	new_ := *old // identical

	if err := s.applyDiffKernel(context.Background(), old, &new_); err != nil {
		t.Fatalf("unexpected: %v", err)
	}
	if len(mockOp.SyncDNSCalls) != 0 {
		t.Fatalf("expected 0 SyncDNS for no-op, got %d", len(mockOp.SyncDNSCalls))
	}
	if len(mockOp.SyncAddressCalls) != 0 {
		t.Fatalf("expected 0 SyncAddress for no-op, got %d", len(mockOp.SyncAddressCalls))
	}
	if len(mockOp.ApplyConfigCalls) != 0 {
		t.Fatalf("expected 0 ApplyConfig for no-op, got %d", len(mockOp.ApplyConfigCalls))
	}
	if len(mockOp.SetMTUCalls) != 0 {
		t.Fatalf("expected 0 SetMTU for no-op, got %d", len(mockOp.SetMTUCalls))
	}
	if len(mockOp.SetupEndpointRouteCalls) != 0 {
		t.Fatalf("expected 0 SetupEndpointRoute for no-op, got %d", len(mockOp.SetupEndpointRouteCalls))
	}
	if len(mockOp.CleanupEndpointRouteCalls) != 0 {
		t.Fatalf("expected 0 CleanupEndpointRoute for no-op, got %d", len(mockOp.CleanupEndpointRouteCalls))
	}
}

func TestApplyDiffKernel_MTUChange_CallsSetMTU(t *testing.T) {
	mockOp := &MockOperator{}
	s := newDiffTestService(mockOp)
	old := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1280}}

	if err := s.applyDiffKernel(context.Background(), old, new_); err != nil {
		t.Fatalf("unexpected: %v", err)
	}
	if len(mockOp.SetMTUCalls) != 1 || mockOp.SetMTUCalls[0].MTU != 1280 {
		t.Fatalf("expected SetMTU(1280), got %v", mockOp.SetMTUCalls)
	}
	if len(mockOp.ApplyConfigCalls) != 1 {
		t.Fatalf("expected 1 ApplyConfig (Interface differs), got %d", len(mockOp.ApplyConfigCalls))
	}
}

func TestApplyDiffKernel_PeerChange_CallsApplyConfig(t *testing.T) {
	mockOp := &MockOperator{}
	s := newDiffTestService(mockOp)
	old := &storage.AWGTunnel{
		ID:        "awg0",
		Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420},
		Peer:      storage.AWGPeer{PublicKey: "k1", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	new_ := &storage.AWGTunnel{
		ID:        "awg0",
		Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420},
		Peer:      storage.AWGPeer{PublicKey: "k1", AllowedIPs: []string{"10.0.0.0/8"}},
	}

	if err := s.applyDiffKernel(context.Background(), old, new_); err != nil {
		t.Fatalf("unexpected: %v", err)
	}
	if len(mockOp.ApplyConfigCalls) != 1 {
		t.Fatalf("expected ApplyConfig on peer change, got %d", len(mockOp.ApplyConfigCalls))
	}
}

func TestApplyDiffKernel_AggregatesErrors(t *testing.T) {
	mockOp := &MockOperator{
		setMTUError:      errStub("mtu boom"),
		applyConfigError: errStub("apply boom"),
	}
	s := newDiffTestService(mockOp)
	old := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420}}
	new_ := &storage.AWGTunnel{ID: "awg0", Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1280}}

	err := s.applyDiffKernel(context.Background(), old, new_)
	if err == nil {
		t.Fatal("expected aggregated error")
	}
	// Both ApplyConfig and SetMTU should have run despite errors.
	if len(mockOp.ApplyConfigCalls) != 1 || len(mockOp.SetMTUCalls) != 1 {
		t.Fatalf("expected all dispatches to run; got ApplyConfig=%d SetMTU=%d",
			len(mockOp.ApplyConfigCalls), len(mockOp.SetMTUCalls))
	}
}

// errStub builds a sentinel error for mocked failures.
type errStub string

func (e errStub) Error() string { return string(e) }

// TestNew_NativeWGStateWiring пинует шов присваивания svc.nwgState (RT76):
// New гардирует typed-nil явной проверкой `nwgOp != nil` — без гарда
// *nwg.OperatorNativeWG(nil), упакованный в интерфейс nativeWGStateReader,
// дал бы non-nil интерфейс, и последующий код читал бы состояние через
// nil-указатель.
func TestNew_NativeWGStateWiring(t *testing.T) {
	store := &storage.AWGTunnelStore{}
	legacyOp := &MockOperator{}
	stateMgr := NewMockStateManager()
	wanModel := wan.NewModel()

	t.Run("nil operator", func(t *testing.T) {
		var nwgOp *nwg.OperatorNativeWG
		svc := New(store, nwgOp, legacyOp, stateMgr, wanModel, nil)
		if svc.nwgState != nil {
			t.Error("nwgState должен остаться nil при nil-операторе")
		}
	})

	t.Run("live operator", func(t *testing.T) {
		svc := New(store, &nwg.OperatorNativeWG{}, legacyOp, stateMgr, wanModel, nil)
		if svc.nwgState == nil {
			t.Error("nwgState должен быть установлен при живом операторе")
		}
	})
}

// Правка обфусцированного туннеля обязана доехать до релея и без рукопожатия:
// без ASC такой туннель висит в Starting, с ASC уезжает в Broken, упавший
// релей — тоже Broken (Q21). NativeWG без рукопожатия (Starting/Broken —
// интерфейс NDMS поднят) синхронизируется целиком (F658); kernel — только
// запущенным.
func TestShouldSyncRuntime(t *testing.T) {
	obf := &storage.AWGTunnel{Obfuscator: &storage.Obfuscator{Flavor: storage.ObfuscatorFlavorPhobos}}
	plain := &storage.AWGTunnel{Backend: "kernel"}
	nwg := &storage.AWGTunnel{Backend: "nativewg"}
	cases := []struct {
		name   string
		stored *storage.AWGTunnel
		state  tunnel.State
		want   bool
	}{
		{"обычный Running", plain, tunnel.StateRunning, true},
		{"обычный Starting", plain, tunnel.StateStarting, false},
		{"обычный Broken", plain, tunnel.StateBroken, false},
		{"обычный Stopped", plain, tunnel.StateStopped, false},
		{"NativeWG Running", nwg, tunnel.StateRunning, true},
		{"NativeWG Starting", nwg, tunnel.StateStarting, true},
		{"NativeWG Broken", nwg, tunnel.StateBroken, true},
		{"NativeWG Unknown", nwg, tunnel.StateUnknown, false},
		{"NativeWG Stopped", nwg, tunnel.StateStopped, false},
		{"обфускатор Running", obf, tunnel.StateRunning, true},
		{"обфускатор Starting", obf, tunnel.StateStarting, true},
		{"обфускатор Broken", obf, tunnel.StateBroken, true},
		{"обфускатор Stopped", obf, tunnel.StateStopped, false},
		{"обфускатор NotCreated", obf, tunnel.StateNotCreated, false},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if got := ShouldSyncRuntime(c.stored, tunnel.StateInfo{State: c.state}); got != c.want {
				t.Errorf("ShouldSyncRuntime(%v) = %v, want %v", c.state, got, c.want)
			}
		})
	}
}

// Смена пути у обычного NativeWG без рукопожатия отклоняется: он мог быть
// подвешен на WAN-down, и Stop+Start обошёл бы приостановку (F658).
// Остановленный идёт прежней веткой, запущенный и обфусцированный — как раньше.
func TestRefusePathSwitch(t *testing.T) {
	plain := &storage.AWGTunnel{Backend: "nativewg"}
	obf := &storage.AWGTunnel{Backend: "nativewg", Obfuscator: &storage.Obfuscator{Flavor: storage.ObfuscatorFlavorPhobos}}
	for _, c := range []struct {
		name    string
		stored  *storage.AWGTunnel
		state   tunnel.State
		switch_ bool
		want    bool
	}{
		{"обычный Broken, смена пути", plain, tunnel.StateBroken, true, true},
		{"обычный Starting, смена пути", plain, tunnel.StateStarting, true, true},
		{"обычный Running, смена пути", plain, tunnel.StateRunning, true, false},
		{"обычный Stopped, смена пути", plain, tunnel.StateStopped, true, false},
		{"обычный Broken, путь тот же", plain, tunnel.StateBroken, false, false},
		{"обфусцированный Broken, смена пути", obf, tunnel.StateBroken, true, false},
	} {
		if got := refusePathSwitch(c.stored, tunnel.StateInfo{State: c.state}, c.switch_); got != c.want {
			t.Errorf("%s: %v, want %v", c.name, got, c.want)
		}
	}
}

// F535: прошлое переименование не дописало описание — в записи NDMS ещё более
// раннее имя (stored.PrevName). Переименование повторяется с ним, иначе
// цепочка переименований навсегда оставила бы запись «чужой».
func TestSyncDescription_RetriesWithPrevName(t *testing.T) {
	foreign := &ops.ForeignRecordError{NDMSName: "OpkgTun10", Description: "A", Want: "B"}
	for _, tc := range []struct {
		name      string
		prevStore string
		want      []string
	}{
		{"повтор с прежним именем", "A", []string{"B", "A"}},
		{"прежнего имени нет — без повтора", "", []string{"B"}},
		{"прежнее имя то же — без повтора", "B", []string{"B"}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			op := &MockOperator{UpdateDescriptionErr: map[string]error{"B": foreign}}
			s := &ServiceImpl{legacyOperator: op, state: NewMockStateManager()}
			stored := &storage.AWGTunnel{ID: "awg10", Name: "C", PrevName: tc.prevStore}
			s.syncDescription(context.Background(), "update", stored, "B", "C")
			var got []string
			for _, c := range op.UpdateDescriptionCalls {
				got = append(got, c.Prev)
			}
			if strings.Join(got, ",") != strings.Join(tc.want, ",") {
				t.Fatalf("prevName вызовов = %v, want %v", got, tc.want)
			}
		})
	}
}

// F535: повтор — только на «запись чужая»; транспортный отказ не повод
// переименовывать по прежнему имени.
func TestSyncDescription_NoRetryOnOtherErrors(t *testing.T) {
	op := &MockOperator{UpdateDescriptionErr: map[string]error{"B": errors.New("rci down")}}
	s := &ServiceImpl{legacyOperator: op, state: NewMockStateManager()}
	s.syncDescription(context.Background(), "update", &storage.AWGTunnel{ID: "awg10", Name: "C", PrevName: "A"}, "B", "C")
	if len(op.UpdateDescriptionCalls) != 1 {
		t.Fatalf("вызовов %d, want 1", len(op.UpdateDescriptionCalls))
	}
}
