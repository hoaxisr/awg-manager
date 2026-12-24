package serveringress

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
	"github.com/hoaxisr/awg-manager/internal/xhttpserver"
)

type mockXray struct {
	mu            sync.Mutex
	cfg           vlessserver.Config
	status        vlessserver.Status
	prepError     error
	commitError   error
	rollbackError error
	finalizeError error
	finalizeCalls []string
	rollbackCalls []string
	commitCalls   []string
}

func (m *mockXray) GetConfig() vlessserver.Config {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.cfg
}

func (m *mockXray) GetStatus() vlessserver.Status {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.status
}

func (m *mockXray) PrepareCandidate(txID string, candidate vlessserver.Config) (string, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.prepError != nil {
		return "", m.prepError
	}
	if txID != "" {
		return txID, nil
	}
	return "xray-tx-123", nil
}

func (m *mockXray) CommitPrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.commitError != nil {
		return m.commitError
	}
	m.commitCalls = append(m.commitCalls, txID)
	return nil
}

func (m *mockXray) FinalizePrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.finalizeCalls = append(m.finalizeCalls, txID)
	if m.finalizeError != nil {
		return m.finalizeError
	}
	return nil
}

func (m *mockXray) RollbackPrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.rollbackCalls = append(m.rollbackCalls, txID)
	if m.rollbackError != nil {
		return m.rollbackError
	}
	return nil
}

func (m *mockXray) Restart() error {
	return nil
}

func (m *mockXray) UpdatePublicDomain(domain string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.cfg.PublicDomain = domain
	return nil
}

type mockDispatcher struct {
	mu            sync.Mutex
	cfg           cdndispatcher.Config
	oldCfg        cdndispatcher.Config
	candidate     cdndispatcher.Candidate
	running       bool
	wasRunning    bool
	reconfError   error
	applyError    error
	applyCalls    []cdndispatcher.Config
	prepError     error
	commitError   error
	rollbackError error
	finalizeError error
	startError    error
	stopError     error
	commitCalls   []string
	rollbackCalls []string
	finalizeCalls []string
}

func (m *mockDispatcher) GetConfig() cdndispatcher.Config {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.cfg
}

func (m *mockDispatcher) IsRunning() bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.running
}

func (m *mockDispatcher) Start() error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.startError != nil {
		return m.startError
	}
	m.running = true
	return nil
}

func (m *mockDispatcher) Stop() error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.stopError != nil {
		return m.stopError
	}
	m.running = false
	return nil
}

func (m *mockDispatcher) Reconfigure(cfg cdndispatcher.Config) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.reconfError != nil {
		return m.reconfError
	}
	m.cfg = cfg
	return nil
}

func (m *mockDispatcher) ApplyConfig(cfg cdndispatcher.Config) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.applyCalls = append(m.applyCalls, cfg)
	if m.applyError != nil {
		return m.applyError
	}
	m.cfg = cfg
	return nil
}

func (m *mockDispatcher) PrepareCandidate(txID string, candidate cdndispatcher.Candidate) (string, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.prepError != nil {
		return "", m.prepError
	}
	if candidate.Enabled && m.startError != nil {
		return "", m.startError
	}
	if m.applyError != nil {
		return "", m.applyError
	}
	if m.reconfError != nil {
		return "", m.reconfError
	}
	m.oldCfg = m.cfg
	m.wasRunning = m.running
	m.candidate = candidate
	if txID != "" {
		return txID, nil
	}
	return "disp-tx-123", nil
}

func (m *mockDispatcher) CommitPrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.commitError != nil {
		return m.commitError
	}
	m.commitCalls = append(m.commitCalls, txID)
	m.cfg = m.candidate.Config
	m.running = m.candidate.Enabled
	return nil
}

func (m *mockDispatcher) RollbackPrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.rollbackCalls = append(m.rollbackCalls, txID)
	if m.rollbackError != nil {
		return m.rollbackError
	}
	m.cfg = m.oldCfg
	m.running = m.wasRunning
	return nil
}

func (m *mockDispatcher) FinalizePrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.finalizeCalls = append(m.finalizeCalls, txID)
	if m.finalizeError != nil {
		return m.finalizeError
	}
	return nil
}

type mockTgWebProxy struct {
	mu            sync.Mutex
	cfg           tgwebproxy.Config
	oldCfg        tgwebproxy.Config
	candidate     tgwebproxy.Config
	status        tgwebproxy.Status
	updateError   error
	applyError    error
	applyCalls    []tgwebproxy.ManagedIngressConfig
	prepError     error
	commitError   error
	rollbackError error
	finalizeError error
	commitCalls   []string
	rollbackCalls []string
	finalizeCalls []string
}

func (m *mockTgWebProxy) GetConfig() tgwebproxy.PublicConfig {
	m.mu.Lock()
	defer m.mu.Unlock()
	return tgwebproxy.PublicConfig{
		Enabled:        m.cfg.Enabled,
		Scenario:       m.cfg.Scenario,
		ListenPort:     m.cfg.ListenPort,
		PublicHostname: m.cfg.PublicHostname,
	}
}

func (m *mockTgWebProxy) GetInternalConfig() tgwebproxy.Config {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.cfg
}

func (m *mockTgWebProxy) GetStatus() tgwebproxy.Status {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.status
}

func (m *mockTgWebProxy) UpdateConfig(cfg tgwebproxy.Config) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.updateError != nil {
		return m.updateError
	}
	m.cfg = cfg
	return nil
}

func (m *mockTgWebProxy) ApplyManagedIngress(cfg tgwebproxy.ManagedIngressConfig) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.applyCalls = append(m.applyCalls, cfg)
	if m.applyError != nil {
		return m.applyError
	}
	m.cfg.Enabled = cfg.Enabled
	m.cfg.ListenPort = cfg.ListenPort
	m.cfg.PublicHostname = cfg.PublicHostname
	return nil
}

func (m *mockTgWebProxy) PrepareCandidate(txID string, candidate tgwebproxy.Config) (string, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.prepError != nil {
		return "", m.prepError
	}
	if m.updateError != nil {
		return "", m.updateError
	}
	if m.applyError != nil {
		return "", m.applyError
	}
	m.oldCfg = m.cfg
	m.candidate = candidate
	if txID != "" {
		return txID, nil
	}
	return "tg-tx-123", nil
}

func (m *mockTgWebProxy) CommitPrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.commitError != nil {
		return m.commitError
	}
	m.commitCalls = append(m.commitCalls, txID)
	m.cfg = m.candidate
	return nil
}

func (m *mockTgWebProxy) RollbackPrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.rollbackCalls = append(m.rollbackCalls, txID)
	if m.rollbackError != nil {
		return m.rollbackError
	}
	m.cfg = m.oldCfg
	return nil
}

func (m *mockTgWebProxy) FinalizePrepared(txID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.finalizeCalls = append(m.finalizeCalls, txID)
	if m.finalizeError != nil {
		return m.finalizeError
	}
	return nil
}

func TestCoordinatorHappyPath(t *testing.T) {
	dataDir := t.TempDir()
	xray := &mockXray{
		cfg: vlessserver.Config{
			Enabled:       true,
			ListenAddress: "127.0.0.1",
			ListenPort:    9008,
			Path:          "/cdn-bridge",
		},
	}
	disp := &mockDispatcher{
		cfg: cdndispatcher.Config{
			ListenAddr: ":9009",
		},
		running: true,
	}
	tg := &mockTgWebProxy{
		cfg: tgwebproxy.Config{
			Enabled:    true,
			ListenPort: 8085,
		},
	}

	coord := New(dataDir, xray, disp, tg)

	desired := IngressTopology{
		DispatcherEnabled: true,
		DispatcherPort:    9009,
		PublicHostname:    "custom.domain.test",
		XrayEnabled:       true,
		XrayAddress:       "127.0.0.1",
		XrayPort:          9008,
		XrayPathPrefix:    "/cdn-bridge",
		TgEnabled:         true,
		TgPort:            8085,
	}

	err := coord.Apply(context.Background(), desired)
	if err != nil {
		t.Fatalf("Apply failed: %v", err)
	}

	if len(xray.commitCalls) != 1 {
		t.Fatalf("expected 1 commit call on xray, got %d", len(xray.commitCalls))
	}

	// Active journal must be archived, not left active
	jPath := coord.journalPath()
	if _, err := os.Stat(jPath); !os.IsNotExist(err) {
		t.Fatalf("active journal should not exist after successful commit")
	}

	// Check committed archive exists
	files, _ := filepath.Glob(jPath + ".committed.*")
	if len(files) != 1 {
		t.Fatalf("expected 1 committed archive, found %d", len(files))
	}
}

func TestCoordinatorPrepareFailureRollback(t *testing.T) {
	dataDir := t.TempDir()
	xray := &mockXray{
		prepError: errors.New("candidate config invalid"),
	}
	disp := &mockDispatcher{}
	tg := &mockTgWebProxy{}

	coord := New(dataDir, xray, disp, tg)

	desired := IngressTopology{
		XrayEnabled: true,
		XrayPort:    9008,
	}

	err := coord.Apply(context.Background(), desired)
	if err == nil {
		t.Fatalf("expected Apply to fail on prepare error")
	}

	// Active journal should not exist
	jPath := coord.journalPath()
	if _, err := os.Stat(jPath); !os.IsNotExist(err) {
		t.Fatalf("active journal should not exist after failure")
	}

	// Failed archive exists
	files, _ := filepath.Glob(jPath + ".failed.*")
	if len(files) != 1 {
		t.Fatalf("expected 1 failed archive, found %d", len(files))
	}
}

func TestCoordinatorCommitFailureRollback(t *testing.T) {
	dataDir := t.TempDir()
	xray := &mockXray{}
	disp := &mockDispatcher{
		startError: errors.New("cannot bind port"),
	}
	tg := &mockTgWebProxy{}

	coord := New(dataDir, xray, disp, tg)

	desired := IngressTopology{
		DispatcherEnabled: true,
		DispatcherPort:    9009,
		XrayEnabled:       true,
		XrayPort:          9008,
	}

	err := coord.Apply(context.Background(), desired)
	if err == nil {
		t.Fatalf("expected Apply to fail when dispatcher fails start")
	}

	// Xray must have been rolled back
	if len(xray.rollbackCalls) != 1 {
		t.Fatalf("expected 1 rollback call on xray, got %d", len(xray.rollbackCalls))
	}
}

func TestCoordinatorStartupRecoveryInterrupted(t *testing.T) {
	dataDir := t.TempDir()
	xray := &mockXray{}
	disp := &mockDispatcher{}
	tg := &mockTgWebProxy{}

	coord := New(dataDir, xray, disp, tg)

	// Simulate a crashed transaction at PhaseCommitting (past point of no return)
	jPath := coord.journalPath()
	j := &TransactionJournal{
		TransactionID: "crashed-tx-1",
		Phase:         PhaseCommitting,
		Affected:      []string{"xray", "dispatcher"},
		ComponentTransactionIDs: map[string]string{
			"xray":       "crashed-tx-1",
			"dispatcher": "crashed-tx-1",
		},
		Previous: IngressTopology{
			DispatcherPort: 9009,
			XrayAddress:    "127.0.0.1",
			XrayPort:       9008,
		},
	}
	if err := writeJournal(jPath, j); err != nil {
		t.Fatal(err)
	}

	err := coord.StartupRecovery(context.Background())
	if err != nil {
		t.Fatalf("StartupRecovery failed: %v", err)
	}

	// At PhaseCommitting, candidate is already active; recovery calls FinalizePrepared (Specification 6)
	if len(xray.finalizeCalls) != 1 || xray.finalizeCalls[0] != "crashed-tx-1" {
		t.Fatalf("expected finalize for crashed-tx-1, got %v", xray.finalizeCalls)
	}

	// Active journal must be archived as committed
	if _, err := os.Stat(jPath); !os.IsNotExist(err) {
		t.Fatalf("active journal should not exist after recovery")
	}
	files, _ := filepath.Glob(jPath + ".committed.*")
	if len(files) != 1 {
		t.Fatalf("expected 1 committed archive, got %d", len(files))
	}
}

func TestRecoveryFromPhaseCommittingRollForward(t *testing.T) {
	dataDir := t.TempDir()
	xray := &mockXray{}
	disp := &mockDispatcher{}
	tg := &mockTgWebProxy{}

	coord := New(dataDir, xray, disp, tg)

	// Simulate a crashed transaction at PhaseCommitting (past point of no return)
	jPath := coord.journalPath()
	j := &TransactionJournal{
		Version:       CurrentJournalVersion,
		TransactionID: "crashed-tx-rf",
		Phase:         PhaseCommitting,
		Affected:      []string{"xray", "tgwebproxy", "dispatcher"},
		ComponentTransactionIDs: map[string]string{
			"xray":       "tx-xray-1",
			"tgwebproxy": "tx-tg-1",
			"dispatcher": "tx-disp-1",
		},
		Desired: IngressTopology{
			XrayEnabled:        true,
			XrayPort:           9008,
			XrayPublicHostname: "xray.example.org",
			TgEnabled:          true,
			TgScenario:         "dual",
			TgDirectPort:       8443,
			TgWebPort:          8085,
			TgPublicHostname:   "tg.example.org",
			DispatcherPort:     9009,
		},
	}
	if err := writeJournal(jPath, j); err != nil {
		t.Fatal(err)
	}

	err := coord.StartupRecovery(context.Background())
	if err != nil {
		t.Fatalf("StartupRecovery failed: %v", err)
	}

	// At PhaseCommitting, candidates are already active; recovery calls FinalizePrepared (NOT RollbackPrepared or CommitPrepared)
	if len(xray.rollbackCalls) != 0 {
		t.Errorf("expected 0 rollback calls on xray, got %d", len(xray.rollbackCalls))
	}
	if len(xray.commitCalls) != 0 {
		t.Errorf("expected 0 commit calls on xray (already active), got %d", len(xray.commitCalls))
	}
	if len(xray.finalizeCalls) != 1 || xray.finalizeCalls[0] != "tx-xray-1" {
		t.Errorf("expected finalize on xray for tx-xray-1, got %v", xray.finalizeCalls)
	}
	if len(tg.finalizeCalls) != 1 || tg.finalizeCalls[0] != "tx-tg-1" {
		t.Errorf("expected finalize on tg for tx-tg-1, got %v", tg.finalizeCalls)
	}
	if len(disp.finalizeCalls) != 1 || disp.finalizeCalls[0] != "tx-disp-1" {
		t.Errorf("expected finalize on disp for tx-disp-1, got %v", disp.finalizeCalls)
	}

	// Active journal must be archived as committed
	if _, err := os.Stat(jPath); !os.IsNotExist(err) {
		t.Fatalf("active journal should not exist after recovery")
	}
	files, _ := filepath.Glob(jPath + ".committed.*")
	if len(files) != 1 {
		t.Fatalf("expected 1 committed archive, got %d", len(files))
	}
}

func TestCoordinatorStartupRecovery_PriorToCommittingRollsBack(t *testing.T) {
	dataDir := t.TempDir()
	xray := &mockXray{}
	disp := &mockDispatcher{}
	tg := &mockTgWebProxy{}

	coord := New(dataDir, xray, disp, tg)

	// Simulate a crashed transaction at PhaseCandidateActive (before point of no return)
	jPath := coord.journalPath()
	j := &TransactionJournal{
		TransactionID: "crashed-tx-2",
		Phase:         PhaseCandidateActive,
		Affected:      []string{"xray", "dispatcher"},
		ComponentTransactionIDs: map[string]string{
			"xray":       "crashed-tx-2",
			"dispatcher": "crashed-tx-2",
		},
		Previous: IngressTopology{
			DispatcherPort: 9009,
			XrayAddress:    "127.0.0.1",
			XrayPort:       9008,
		},
	}
	if err := writeJournal(jPath, j); err != nil {
		t.Fatal(err)
	}

	err := coord.StartupRecovery(context.Background())
	if err != nil {
		t.Fatalf("StartupRecovery failed: %v", err)
	}

	// Reverse rollback must be called
	if len(xray.rollbackCalls) != 1 || xray.rollbackCalls[0] != "crashed-tx-2" {
		t.Fatalf("expected rollback for crashed-tx-2, got %v", xray.rollbackCalls)
	}

	// Active journal must be archived as failed
	if _, err := os.Stat(jPath); !os.IsNotExist(err) {
		t.Fatalf("active journal should not exist after recovery")
	}
	files, _ := filepath.Glob(jPath + ".failed.*")
	if len(files) != 1 {
		t.Fatalf("expected 1 failed archive, got %d", len(files))
	}
}

func TestCoordinatorStartupRecoveryConflict(t *testing.T) {
	dataDir := t.TempDir()
	xray := &mockXray{
		cfg: vlessserver.Config{ListenPort: 9008},
	}
	coord := New(dataDir, xray, &mockDispatcher{}, &mockTgWebProxy{})

	// Write committed journal with fake fingerprint that won't match
	jPath := coord.journalPath()
	j := &TransactionJournal{
		TransactionID: "conflict-tx",
		Phase:         PhaseCommitted,
		Affected:      []string{"xray"},
		Fingerprints: map[string]string{
			"xray": "wrong-fingerprint-deadbeef",
		},
	}
	if err := writeJournal(jPath, j); err != nil {
		t.Fatal(err)
	}

	err := coord.StartupRecovery(context.Background())
	if !errors.Is(err, ErrRecoveryConflict) {
		t.Fatalf("expected ErrRecoveryConflict, got %v", err)
	}

	req, reason := coord.IsRecoveryRequired()
	if !req {
		t.Fatalf("expected recoveryRequired to be true")
	}
	if reason == "" {
		t.Fatalf("expected recoveryReason to be non-empty")
	}
}

func TestCoordinatorCorruptJournal(t *testing.T) {
	dataDir := t.TempDir()
	coord := New(dataDir, &mockXray{}, &mockDispatcher{}, &mockTgWebProxy{})

	jPath := coord.journalPath()
	_ = os.MkdirAll(filepath.Dir(jPath), 0700)
	_ = os.WriteFile(jPath, []byte("{invalid-json-content"), 0600)

	err := coord.StartupRecovery(context.Background())
	if !errors.Is(err, ErrCorruptJournal) {
		t.Fatalf("expected ErrCorruptJournal, got %v", err)
	}

	req, _ := coord.IsRecoveryRequired()
	if !req {
		t.Fatalf("expected recoveryRequired to be true for corrupt journal")
	}
}

func TestCoordinatorFlockConflict(t *testing.T) {
	dataDir := t.TempDir()
	coord1 := New(dataDir, &mockXray{}, &mockDispatcher{}, &mockTgWebProxy{})
	coord2 := New(dataDir, &mockXray{}, &mockDispatcher{}, &mockTgWebProxy{})

	// Acquire lock with coord1
	if err := coord1.lock.Lock("test-tx-1"); err != nil {
		t.Fatalf("coord1 lock failed: %v", err)
	}
	defer coord1.lock.Unlock()

	// Try to apply with coord2 - must return lock conflict
	err := coord2.Apply(context.Background(), IngressTopology{
		XrayEnabled: true,
		XrayPort:    9008,
	})
	if !errors.Is(err, ErrLockConflict) {
		t.Fatalf("expected ErrLockConflict, got %v", err)
	}
}

func TestCoordinatorRealXrayIntegration_HappyPath(t *testing.T) {
	dataDir := t.TempDir()
	xraySvc := vlessserver.New(dataDir, nil)
	disp := &mockDispatcher{}
	tg := &mockTgWebProxy{}
	coord := New(dataDir, xraySvc, disp, tg)

	desiredCfg := vlessserver.Config{
		Enabled:        false,
		ListenAddress:  "127.0.0.1",
		ListenPort:     9008,
		DispatcherPort: 9009,
		PublicDomain:   "cdn.example.org",
		Path:           "/cdn-bridge/",
		Mode:           "packet-up",
		UplinkMethod:   "GET",
		Clients: []vlessserver.Client{
			{ID: "test-client-uuid-1", Remark: "Client 1", Enabled: true},
		},
	}

	err := coord.ApplyXrayConfig(context.Background(), desiredCfg)
	if err != nil {
		t.Fatalf("ApplyXrayConfig failed: %v", err)
	}

	// Verify real Xray service config updated
	curCfg := xraySvc.GetConfig()
	if curCfg.PublicDomain != "cdn.example.org" {
		t.Errorf("expected cdn.example.org, got %s", curCfg.PublicDomain)
	}
	if len(curCfg.Clients) != 1 || curCfg.Clients[0].ID != "test-client-uuid-1" {
		t.Errorf("expected client test-client-uuid-1, got %v", curCfg.Clients)
	}

	// Verify dispatcher was reconfigured
	dispCfg := disp.GetConfig()
	if dispCfg.PublicHostname != "cdn.example.org" {
		t.Errorf("expected dispatcher host cdn.example.org, got %s", dispCfg.PublicHostname)
	}

	// Verify transaction snapshots were finalized and cleaned up
	txDir := filepath.Join(dataDir, "xray", "transactions")
	entries, _ := os.ReadDir(txDir)
	if len(entries) != 0 {
		t.Errorf("expected 0 leftover snapshot dirs after finalization, got %d", len(entries))
	}
}

func TestCoordinatorRealXrayIntegration_DispatcherFailureRollback(t *testing.T) {
	dataDir := t.TempDir()
	xraySvc := vlessserver.New(dataDir, nil)
	disp := &mockDispatcher{
		reconfError: errors.New("dispatcher bind failure"),
		applyError:  errors.New("dispatcher bind failure"),
	}
	tg := &mockTgWebProxy{}
	coord := New(dataDir, xraySvc, disp, tg)

	// Set initial config on real Xray
	initialCfg := vlessserver.Config{
		Enabled:      false,
		ListenPort:   9008,
		PublicDomain: "initial.domain.org",
		Clients: []vlessserver.Client{
			{ID: "initial-client-uuid", Remark: "Initial", Enabled: true},
		},
	}
	if err := xraySvc.UpdateConfig(initialCfg); err != nil {
		t.Fatal(err)
	}

	// Attempt to apply new config with dispatcher failure
	desiredCfg := initialCfg
	desiredCfg.PublicDomain = "broken.domain.org"
	desiredCfg.Clients = []vlessserver.Client{
		{ID: "new-broken-uuid", Remark: "Broken", Enabled: true},
	}

	err := coord.ApplyXrayConfig(context.Background(), desiredCfg)
	if err == nil {
		t.Fatalf("expected ApplyXrayConfig to fail on dispatcher error")
	}

	// Verify real Xray service was rolled back to initial state
	curCfg := xraySvc.GetConfig()
	if curCfg.PublicDomain != "initial.domain.org" {
		t.Errorf("expected rolled back domain initial.domain.org, got %s", curCfg.PublicDomain)
	}
	if len(curCfg.Clients) != 1 || curCfg.Clients[0].ID != "initial-client-uuid" {
		t.Errorf("expected rolled back client initial-client-uuid, got %v", curCfg.Clients)
	}

	// Verify snapshots were cleaned up after rollback
	txDir := filepath.Join(dataDir, "xray", "transactions")
	entries, _ := os.ReadDir(txDir)
	if len(entries) != 0 {
		t.Errorf("expected 0 leftover snapshot dirs after rollback, got %d", len(entries))
	}
}

func TestCoordinatorRollbackComponentErrorKeepsJournal(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{
		cfg:           vlessserver.Config{ListenPort: 9008},
		rollbackError: errors.New("disk failure during rollback"),
	}
	mockDisp := &mockDispatcher{
		startError: errors.New("dispatcher start failed"),
	}
	coord := New(dataDir, mockX, mockDisp, &mockTgWebProxy{})

	err := coord.Apply(context.Background(), IngressTopology{
		XrayEnabled:       true,
		XrayPort:          9008,
		DispatcherEnabled: true,
	})
	if err == nil {
		t.Fatalf("expected Apply to fail")
	}

	// Because rollback failed, active journal MUST NOT be archived
	jPath := coord.journalPath()
	if _, statErr := os.Stat(jPath); statErr != nil {
		t.Fatalf("active journal should still exist when rollback fails: %v", statErr)
	}

	req, _ := coord.IsRecoveryRequired()
	if !req {
		t.Fatalf("expected recoveryRequired to be true after rollback error")
	}
}

func TestCoordinatorParallelApplyXrayConfig_RaceSafe(t *testing.T) {
	dataDir := t.TempDir()
	xraySvc := vlessserver.New(dataDir, nil)
	disp := &mockDispatcher{}
	tg := &mockTgWebProxy{}
	coord := New(dataDir, xraySvc, disp, tg)

	var wg sync.WaitGroup
	wg.Add(2)

	cfg1 := vlessserver.Config{
		Enabled:      false,
		ListenPort:   9008,
		Path:         "/path1",
		PublicDomain: "cdn1.example.org",
	}
	cfg2 := vlessserver.Config{
		Enabled:      false,
		ListenPort:   9008,
		Path:         "/path2",
		PublicDomain: "cdn2.example.org",
	}

	go func() {
		defer wg.Done()
		_ = coord.ApplyXrayConfig(context.Background(), cfg1)
	}()
	go func() {
		defer wg.Done()
		_ = coord.ApplyXrayConfig(context.Background(), cfg2)
	}()

	wg.Wait()

	finalCfg := xraySvc.GetConfig()
	// Must be either cfg1 or cfg2, NOT a mixture or corrupt state
	if (finalCfg.Path == "/path1" && finalCfg.PublicDomain == "cdn1.example.org") ||
		(finalCfg.Path == "/path2" && finalCfg.PublicDomain == "cdn2.example.org") {
		// Valid candidate applied cleanly without substitution or race corruption
	} else {
		t.Fatalf("corrupted config state after parallel apply: %+v", finalCfg)
	}
}

func TestStartupRecovery_CorruptJournalBlocksServiceStart(t *testing.T) {
	dataDir := t.TempDir()
	xrayDir := filepath.Join(dataDir, "xray")
	_ = os.MkdirAll(xrayDir, 0755)
	jPath := filepath.Join(xrayDir, "server-ingress-transaction.json")
	_ = os.WriteFile(jPath, []byte("NOT_A_VALID_JSON{{{"), 0600)

	mockX := &mockXray{cfg: vlessserver.Config{Enabled: true, ListenPort: 9008}}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{cfg: tgwebproxy.Config{Enabled: true}}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	err := coord.StartupRecovery(context.Background())
	if err == nil {
		t.Fatalf("expected StartupRecovery to return error on corrupt journal")
	}
	req, _ := coord.IsRecoveryRequired()
	if !req {
		t.Fatalf("expected IsRecoveryRequired to be true")
	}

	// Verify fail-closed wiring condition: services must NOT start if recovery failed or is required
	canStart := (err == nil && !req)
	if canStart {
		t.Fatalf("fail-closed violation: canStart must be false")
	}
}

func TestCoordinatorFinalizePreparedErrorPreservesState(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{
		cfg:           vlessserver.Config{ListenPort: 9008},
		finalizeError: errors.New("cleanup disk error"),
	}
	mockDisp := &mockDispatcher{}
	coord := New(dataDir, mockX, mockDisp, &mockTgWebProxy{})

	err := coord.Apply(context.Background(), IngressTopology{
		XrayEnabled:       true,
		XrayPort:          9008,
		DispatcherEnabled: true,
		DispatcherPort:    9009,
	})
	if err == nil {
		t.Fatalf("expected Apply to fail on FinalizePrepared error")
	}

	req, _ := coord.IsRecoveryRequired()
	if !req {
		t.Fatalf("expected recoveryRequired to be true after finalize error")
	}

	// Verify active journal is NOT archived, preserved for subsequent cleanup
	jPath := coord.journalPath()
	if _, statErr := os.Stat(jPath); statErr != nil {
		t.Fatalf("active journal should still exist for recovery after finalize error: %v", statErr)
	}
}

func TestCoordinatorRollbackDispatcherStartErrorKeepsJournal(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{
		cfg: vlessserver.Config{ListenPort: 9008},
	}
	mockDisp := &mockDispatcher{
		running:    true,
		startError: errors.New("dispatcher restart failed during rollback"),
	}
	mockTG := &mockTgWebProxy{
		updateError: errors.New("tgwebproxy update failure triggering rollback"),
		applyError:  errors.New("tgwebproxy update failure triggering rollback"),
	}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	// Step 3 will stop dispatcher (setting running = false), then fail on tgwebproxy.
	// Rollback will attempt to restart dispatcher (calling Start()) which will fail with startError!
	err := coord.Apply(context.Background(), IngressTopology{
		XrayEnabled:       true,
		XrayPort:          9008,
		DispatcherEnabled: false,
		TgEnabled:         true,
	})
	if err == nil {
		t.Fatalf("expected Apply to fail")
	}

	req, _ := coord.IsRecoveryRequired()
	if !req {
		t.Fatalf("expected recoveryRequired to be true after rollback dispatcher error")
	}

	jPath := coord.journalPath()
	if _, statErr := os.Stat(jPath); statErr != nil {
		t.Fatalf("active journal should still exist when rollback dispatcher fails: %v", statErr)
	}
}

func TestCoordinatorHostnameClearing(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{
		cfg: vlessserver.Config{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "initial.domain.com",
		},
	}
	mockDisp := &mockDispatcher{
		cfg: cdndispatcher.Config{
			PublicHostname: "initial.domain.com",
		},
		running: true,
	}
	mockTG := &mockTgWebProxy{
		cfg: tgwebproxy.Config{
			Enabled:        true,
			ListenPort:     8085,
			PublicHostname: "initial.domain.com",
		},
	}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	// Apply Xray config with empty PublicDomain
	clearedCfg := vlessserver.Config{
		Enabled:        true,
		ListenPort:     9008,
		PublicDomain:   "", // Cleared domain!
		DispatcherPort: 9009,
	}

	err := coord.ApplyXrayConfig(context.Background(), clearedCfg)
	if err != nil {
		t.Fatalf("ApplyXrayConfig failed: %v", err)
	}

	// Dispatcher config PublicHostname must be empty
	if mockDisp.cfg.PublicHostname != "" {
		t.Errorf("expected dispatcher hostname to be cleared, got %q", mockDisp.cfg.PublicHostname)
	}

	// TG managed config PublicHostname must be empty
	if mockTG.cfg.PublicHostname != "" {
		t.Errorf("expected tgwebproxy hostname to be cleared, got %q", mockTG.cfg.PublicHostname)
	}
}

type mockLocker struct {
	lockErr   error
	unlockErr error
}

func (m *mockLocker) Lock(txID string) error { return m.lockErr }
func (m *mockLocker) Unlock() error          { return m.unlockErr }

func TestCoordinatorWithIngressLock_UnlockFailureSetsRecovery(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	customLock := &mockLocker{
		unlockErr: errors.New("simulated unlock disk sync failure"),
	}
	coord.SetLock(customLock)

	err := coord.Apply(context.Background(), IngressTopology{
		XrayEnabled: true,
		XrayPort:    9008,
	})
	if err == nil {
		t.Fatalf("expected Apply to return error on unlock failure")
	}

	req, reason := coord.IsRecoveryRequired()
	if !req {
		t.Errorf("expected recoveryRequired to be true when unlock fails")
	}
	if reason == "" {
		t.Errorf("expected non-empty recovery reason")
	}
}

func setupTestProcDir(t *testing.T, coord *Coordinator) {
	t.Helper()
	procWithNet := t.TempDir()
	if err := os.MkdirAll(filepath.Join(procWithNet, "net"), 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(procWithNet, "net", "tcp"), []byte(""), 0644); err != nil {
		t.Fatal(err)
	}
	coord.SetProcDir(procWithNet)
}

func TestCoordinator_JournalWriteFailureAfterPrepare_Xray(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	coord.SetJournalSeamsForTest(func(path string, j *TransactionJournal) error {
		if j.Phase == PhaseStaged && j.ComponentTransactionIDs["xray"] != "" {
			return errors.New("simulated disk full after xray prepare")
		}
		return writeJournal(path, j)
	}, nil)

	err := coord.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
		TxID:       "tx-fault-xray",
		ServerKind: "xray",
		Xray: &IngressXrayCandidate{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "xray.example.org",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			OutboundMode: "direct",
			ClientRemark: "Test",
			ClientUUID:   "00000000-0000-0000-0000-000000000001",
		},
	})
	if err == nil {
		t.Fatalf("expected transaction to fail on journal write error")
	}

	if len(mockX.rollbackCalls) != 1 {
		t.Errorf("expected 1 rollback call on xray, got %d", len(mockX.rollbackCalls))
	}
	if len(mockX.commitCalls) != 0 {
		t.Errorf("expected 0 commit calls on xray, got %d", len(mockX.commitCalls))
	}
}

func TestCoordinator_JournalWriteFailureAfterPrepare_Telegram(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	coord.SetJournalSeamsForTest(func(path string, j *TransactionJournal) error {
		if j.Phase == PhaseStaged && j.ComponentTransactionIDs["tgwebproxy"] != "" {
			return errors.New("simulated disk full after tg prepare")
		}
		return writeJournal(path, j)
	}, nil)

	err := coord.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
		TxID:       "tx-fault-tg",
		ServerKind: "tgwebproxy",
		Telegram: &IngressTelegramCandidate{
			Enabled:        true,
			Scenario:       "cdn_http",
			ListenPort:     8085,
			PublicHostname: "tg.example.org",
		},
	})
	if err == nil {
		t.Fatalf("expected transaction to fail on tg journal write error")
	}

	if len(mockTG.rollbackCalls) != 1 {
		t.Errorf("expected 1 rollback call on tg, got %d", len(mockTG.rollbackCalls))
	}
	if len(mockTG.commitCalls) != 0 {
		t.Errorf("expected 0 commit calls on tg, got %d", len(mockTG.commitCalls))
	}
}

func TestCoordinator_JournalWriteFailureAfterPrepare_Dispatcher(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	coord.SetJournalSeamsForTest(func(path string, j *TransactionJournal) error {
		if j.Phase == PhaseStaged && j.ComponentTransactionIDs["dispatcher"] != "" {
			return errors.New("simulated disk full after dispatcher prepare")
		}
		return writeJournal(path, j)
	}, nil)

	err := coord.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
		TxID:       "tx-fault-disp",
		ServerKind: "xray",
		Xray: &IngressXrayCandidate{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "xray.example.org",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			OutboundMode: "direct",
			ClientRemark: "Test",
			ClientUUID:   "00000000-0000-0000-0000-000000000001",
		},
	})
	if err == nil {
		t.Fatalf("expected transaction to fail on dispatcher journal write error")
	}

	if len(mockDisp.rollbackCalls) != 1 {
		t.Errorf("expected 1 rollback call on dispatcher, got %d", len(mockDisp.rollbackCalls))
	}
	if len(mockX.rollbackCalls) != 1 {
		t.Errorf("expected 1 rollback call on xray, got %d", len(mockX.rollbackCalls))
	}
}

func TestCoordinator_PrePointOfNoReturn_PhaseCommittingWriteFailure_RollsBack(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	callbackCalled := false
	coord.SetJournalSeamsForTest(func(path string, j *TransactionJournal) error {
		if j.Phase == PhaseCommitting {
			return errors.New("simulated failure writing PhaseCommitting journal")
		}
		return writeJournal(path, j)
	}, nil)

	err := coord.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
		TxID:       "tx-pre-ponr-fail",
		ServerKind: "xray",
		Xray: &IngressXrayCandidate{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "xray.example.org",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			OutboundMode: "direct",
			ClientRemark: "Test",
			ClientUUID:   "00000000-0000-0000-0000-000000000001",
		},
		OnPointOfNoReturn: func(txID string) error {
			callbackCalled = true
			return nil
		},
	})
	if err == nil {
		t.Fatalf("expected error on PhaseCommitting write failure")
	}

	// Post-boundary callback must NOT have been called
	if callbackCalled {
		t.Errorf("expected OnPointOfNoReturn NOT to be called when PhaseCommitting write fails")
	}

	// Candidates were activated during PhaseCandidateActive, so they must be rolled back!
	if len(mockX.commitCalls) != 1 {
		t.Errorf("expected 1 commit (activation) call on xray, got %d", len(mockX.commitCalls))
	}
	if len(mockX.rollbackCalls) != 1 {
		t.Errorf("expected 1 rollback call on xray after committing write failure, got %d", len(mockX.rollbackCalls))
	}
	if len(mockDisp.rollbackCalls) != 1 {
		t.Errorf("expected 1 rollback call on dispatcher, got %d", len(mockDisp.rollbackCalls))
	}

	// Because rollback and archive succeeded cleanly, no ErrRecoveryRequired is returned
	if errors.Is(err, ErrRecoveryRequired) {
		t.Errorf("expected clean pre-commit rollback error, got ErrRecoveryRequired: %v", err)
	}
}

func TestCoordinator_PrePointOfNoReturn_PhaseCommittingWriteFailure_WithRollbackPersistFailure_TriggersRecovery(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	coord.SetJournalSeamsForTest(func(path string, j *TransactionJournal) error {
		if j.Phase == PhaseCommitting {
			return errors.New("simulated failure writing PhaseCommitting")
		}
		if j.Phase == PhaseRollingBack {
			return errors.New("simulated failure writing PhaseRollingBack")
		}
		return writeJournal(path, j)
	}, func(srcPath, reason, txID string) error {
		return errors.New("simulated failure archiving failed journal")
	})

	err := coord.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
		TxID:       "tx-rollback-persist-fail",
		ServerKind: "xray",
		Xray: &IngressXrayCandidate{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "xray.example.org",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			OutboundMode: "direct",
			ClientRemark: "Test",
			ClientUUID:   "00000000-0000-0000-0000-000000000001",
		},
	})
	if err == nil {
		t.Fatalf("expected error")
	}

	// When rollback persistence fails, recovery is required
	if !errors.Is(err, ErrRecoveryRequired) {
		t.Errorf("expected ErrRecoveryRequired on rollback persistence failure, got: %v", err)
	}
	req, _ := coord.IsRecoveryRequired()
	if !req {
		t.Errorf("expected coord.IsRecoveryRequired() to be true")
	}
}

func TestCoordinator_PostPointOfNoReturn_FinalizeFailure_PreservesCommittedAndTriggersRecovery(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{finalizeError: errors.New("simulated finalize disk failure")}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	callbackCalled := false
	err := coord.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
		TxID:       "tx-post-ponr-fin-fail",
		ServerKind: "xray",
		Xray: &IngressXrayCandidate{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "xray.example.org",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			OutboundMode: "direct",
			ClientRemark: "Test",
			ClientUUID:   "00000000-0000-0000-0000-000000000001",
		},
		OnPointOfNoReturn: func(txID string) error {
			callbackCalled = true
			return nil
		},
	})
	if err == nil {
		t.Fatalf("expected error on finalize failure")
	}

	if !callbackCalled {
		t.Errorf("expected OnPointOfNoReturn to be called before finalize")
	}
	if !errors.Is(err, ErrRecoveryRequired) {
		t.Errorf("expected ErrRecoveryRequired, got %v", err)
	}
	// Past PONR, rollback must NEVER be called
	if len(mockX.rollbackCalls) != 0 {
		t.Errorf("expected 0 rollback calls on xray post-PONR, got %d", len(mockX.rollbackCalls))
	}
}

func TestCoordinator_PostPointOfNoReturn_PhaseCommittedWriteFailure_TriggersRecovery(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	coord.SetJournalSeamsForTest(func(path string, j *TransactionJournal) error {
		if j.Phase == PhaseCommitted {
			return errors.New("simulated failure writing PhaseCommitted")
		}
		return writeJournal(path, j)
	}, nil)

	err := coord.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
		TxID:       "tx-post-ponr-commit-write-fail",
		ServerKind: "xray",
		Xray: &IngressXrayCandidate{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "xray.example.org",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			OutboundMode: "direct",
			ClientRemark: "Test",
			ClientUUID:   "00000000-0000-0000-0000-000000000001",
		},
	})
	if err == nil {
		t.Fatalf("expected error")
	}
	if !errors.Is(err, ErrRecoveryRequired) {
		t.Errorf("expected ErrRecoveryRequired, got %v", err)
	}
}

func TestCoordinator_PostPointOfNoReturn_ArchiveFailure_TriggersRecovery(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	coord.SetJournalSeamsForTest(nil, func(srcPath, reason, txID string) error {
		if reason == "committed" {
			return errors.New("simulated failure archiving committed journal")
		}
		return archiveJournal(srcPath, reason, txID)
	})

	err := coord.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
		TxID:       "tx-post-ponr-arch-fail",
		ServerKind: "xray",
		Xray: &IngressXrayCandidate{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "xray.example.org",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			OutboundMode: "direct",
			ClientRemark: "Test",
			ClientUUID:   "00000000-0000-0000-0000-000000000001",
		},
	})
	if err == nil {
		t.Fatalf("expected error")
	}
	if !errors.Is(err, ErrRecoveryRequired) {
		t.Errorf("expected ErrRecoveryRequired, got %v", err)
	}
}

func TestCoordinator_NoDeadlockOnIsRecoveryRequiredUnderLock(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockDisp := &mockDispatcher{}
	mockTG := &mockTgWebProxy{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	done := make(chan struct{})
	go func() {
		defer close(done)
		err := coord.WithIngressLock("tx-deadlock-test", func() error {
			// This must not deadlock!
			needed, _ := coord.IsRecoveryRequired()
			if needed {
				t.Errorf("unexpected recovery needed")
			}
			can, _ := coord.CanAutoStart()
			if !can {
				t.Errorf("unexpected canAutoStart false")
			}
			return nil
		})
		if err != nil {
			t.Errorf("WithIngressLock failed: %v", err)
		}
	}()

	select {
	case <-done:
		// success
	case <-time.After(10 * time.Second):
		t.Fatalf("deadlock detected: WithIngressLock hung when calling IsRecoveryRequired/CanAutoStart")
	}
}

func TestCoordinator_DispatcherHydrationAndApply(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{
		cfg: vlessserver.Config{
			Enabled:      true,
			PublicDomain: "cdn1.example.com, cdn2.example.com",
		},
	}
	mockTG := &mockTgWebProxy{
		cfg: tgwebproxy.Config{
			Enabled:        true,
			PublicHostname: "cdn2.example.com, cdn3.example.com",
		},
	}
	mockDisp := &mockDispatcher{
		cfg: cdndispatcher.Config{
			ListenAddr: ":9009",
		},
	}

	coord := New(dataDir, mockX, mockDisp, mockTG)

	// 1. Test HydrateDispatcherRoutes
	ctx := context.Background()
	if err := coord.HydrateDispatcherRoutes(ctx); err != nil {
		t.Fatalf("failed to hydrate routes: %v", err)
	}

	dispCfg := coord.GetDispatcherConfig()
	if len(dispCfg.Routes) != 3 {
		t.Fatalf("expected 3 deduplicated routes, got %d", len(dispCfg.Routes))
	}

	// Verify route rules: cdn1 has xray, cdn2 has both, cdn3 has tg
	var r1, r2, r3 *cdndispatcher.CDNRouteRule
	for i := range dispCfg.Routes {
		r := &dispCfg.Routes[i]
		switch r.Domain {
		case "cdn1.example.com":
			r1 = r
		case "cdn2.example.com":
			r2 = r
		case "cdn3.example.com":
			r3 = r
		}
	}

	if r1 == nil || !r1.RouteXray || r1.RouteTelegram {
		t.Errorf("unexpected r1 flags: %+v", r1)
	}
	if r2 == nil || !r2.RouteXray || !r2.RouteTelegram {
		t.Errorf("unexpected r2 flags (should have both): %+v", r2)
	}
	if r3 == nil || r3.RouteXray || !r3.RouteTelegram {
		t.Errorf("unexpected r3 flags: %+v", r3)
	}

	// 2. Test ApplyDispatcherConfig with new routes and verify 1-way projection
	newRoutes := []cdndispatcher.CDNRouteRule{
		{
			ID:            "r-new",
			Domain:        "custom.newcdn.org",
			Description:   "New CDN",
			RouteXray:     true,
			RouteTelegram: true,
			Enabled:       true,
		},
	}
	newCfg := cdndispatcher.Config{
		Enabled:       true,
		ListenAddr:    ":9009",
		DefaultAction: "reject",
		Routes:        newRoutes,
	}

	if _, err := coord.ApplyDispatcherConfig(ctx, newCfg, nil); err != nil {
		t.Fatalf("failed to apply dispatcher config: %v", err)
	}

	// Verify projection into Xray
	xCfg := mockX.GetConfig()
	if xCfg.PublicDomain != "custom.newcdn.org" {
		t.Errorf("expected projected public domain 'custom.newcdn.org', got %q", xCfg.PublicDomain)
	}

	// Verify projection into Telegram
	tgCfg := mockTG.GetInternalConfig()
	if tgCfg.PublicHostname != "custom.newcdn.org" {
		t.Errorf("expected projected tg public hostname 'custom.newcdn.org', got %q", tgCfg.PublicHostname)
	}
}

func TestCoordinator_FreshTopologyPopulatesDispatcherRoutesAndDefaultAction(t *testing.T) {
	dataDir := t.TempDir()
	mockX := &mockXray{}
	mockTG := &mockTgWebProxy{}
	mockDisp := &mockDispatcher{}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	ctx := context.Background()
	topo := IngressTopology{
		XrayEnabled:        true,
		TgEnabled:          true,
		TgScenario:         "dual",
		TgDirectAddress:    "connect.example.netcraze.club",
		TgDirectPort:       8443,
		DispatcherEnabled:  true,
		DispatcherPort:     9009,
		PublicHostname:     "connect.example.netcraze.club",
		XrayPublicHostname: "connect.example.netcraze.club",
		TgPublicHostname:   "connect.example.netcraze.club",
		XrayPathPrefix:     "/xhttp-bridge",
	}

	if err := coord.Apply(ctx, topo); err != nil {
		t.Fatalf("Apply failed on clean state: %v", err)
	}

	dispCfg := coord.GetDispatcherConfig()
	if dispCfg.DefaultAction != "404" {
		t.Errorf("expected default_action='404' on fresh topology apply, got %q", dispCfg.DefaultAction)
	}
	if len(dispCfg.Routes) != 1 {
		t.Fatalf("expected 1 populated dispatcher route immediately after apply, got %d (%+v)", len(dispCfg.Routes), dispCfg.Routes)
	}
	r := dispCfg.Routes[0]
	if r.Domain != "connect.example.netcraze.club" || !r.RouteXray || !r.RouteTelegram || !r.Enabled {
		t.Errorf("unexpected hydrated route rule: %+v", r)
	}

	// Disabling Xray via topology updates route flags cleanly instead of leaving stale VLESS route active
	topo.XrayEnabled = false
	topo.XrayPublicHostname = ""
	if err := coord.Apply(ctx, topo); err != nil {
		t.Fatalf("Apply disabling xray failed: %v", err)
	}
	dispCfg2 := coord.GetDispatcherConfig()
	if len(dispCfg2.Routes) != 1 || dispCfg2.Routes[0].RouteXray || !dispCfg2.Routes[0].RouteTelegram || !dispCfg2.Routes[0].Enabled {
		t.Errorf("expected RouteXray cleared and RouteTelegram preserved, got %+v", dispCfg2.Routes)
	}
}

func TestCoordinator_HydrateDispatcherPreservesXrayPathPrefixWhenRoutesEmpty(t *testing.T) {
	dataDir := t.TempDir()
	dispDir := filepath.Join(dataDir, "dispatcher")
	if err := os.MkdirAll(dispDir, 0700); err != nil {
		t.Fatal(err)
	}
	// Simulate persisted config without routes (e.g. upgraded from build before routes hydration)
	legacySaved := `{
  "enabled": true,
  "listen_addr": ":9009",
  "xray_target": "http://127.0.0.1:9008",
  "tg_target": "http://127.0.0.1:8085",
  "public_hostname": "connect.example.netcraze.club",
  "xray_public_host": "connect.example.netcraze.club",
  "tg_public_host": "connect.example.netcraze.club",
  "xray_path_prefix": "/xhttp-bridge"
}`
	if err := os.WriteFile(filepath.Join(dispDir, "config.json"), []byte(legacySaved), 0600); err != nil {
		t.Fatal(err)
	}

	mockX := &mockXray{
		cfg: vlessserver.Config{
			Enabled:      true,
			PublicDomain: "connect.example.netcraze.club",
			Path:         "/xhttp-bridge",
		},
	}
	mockTG := &mockTgWebProxy{
		cfg: tgwebproxy.Config{
			Enabled:        true,
			PublicHostname: "connect.example.netcraze.club",
		},
	}
	// Simulate boot default /cdn-bridge in memory before HydrateDispatcherRoutes runs
	mockDisp := &mockDispatcher{
		cfg: cdndispatcher.Config{
			ListenAddr:     ":9009",
			XrayPathPrefix: "/cdn-bridge",
		},
	}

	coord := New(dataDir, mockX, mockDisp, mockTG)
	if err := coord.HydrateDispatcherRoutes(context.Background()); err != nil {
		t.Fatalf("HydrateDispatcherRoutes failed: %v", err)
	}

	got := coord.GetDispatcherConfig()
	if got.XrayPathPrefix != "/xhttp-bridge" {
		t.Fatalf("expected XrayPathPrefix '/xhttp-bridge' to be preserved across hydration, got %q", got.XrayPathPrefix)
	}
	if len(got.Routes) != 1 || got.Routes[0].Domain != "connect.example.netcraze.club" || !got.Routes[0].RouteXray || !got.Routes[0].RouteTelegram {
		t.Fatalf("expected hydrated route for connect.example.netcraze.club, got %+v", got.Routes)
	}
	if got.DefaultAction != "404" {
		t.Fatalf("expected default_action '404', got %q", got.DefaultAction)
	}
}

type mockTgWithFWSync struct {
	*mockTgWebProxy
	syncCalls int
	syncErr   error
}

func (m *mockTgWithFWSync) SyncDirectWANFirewall() error {
	m.syncCalls++
	return m.syncErr
}

func TestExecuteIngressTransaction_DirectFakeTLS_TopologiesAndRoutes(t *testing.T) {
	ctx := context.Background()

	// 1. Transition dual (tg.example.com) -> direct_fake_tls (Xray disabled):
	// clears PublicHostname, TgPublicHostname, disables and stops dispatcher.
	dataDir := t.TempDir()
	mockX := &mockXray{cfg: vlessserver.Config{Enabled: false, ListenPort: 9008}}
	mockDisp := &mockDispatcher{
		cfg: cdndispatcher.Config{
			Enabled:        true,
			ListenAddr:     ":9009",
			PublicHostname: "tg.example.com",
			Routes: []cdndispatcher.CDNRouteRule{
				{ID: "r-tg", Domain: "tg.example.com", RouteTelegram: true, Enabled: true},
			},
		},
		running: true,
	}
	baseTG := &mockTgWebProxy{
		cfg: tgwebproxy.Config{
			Enabled:        true,
			Scenario:       tgwebproxy.ScenarioDual,
			PublicHostname: "tg.example.com",
			DirectHost:     "203.0.113.10",
			DirectPort:     8443,
			TlsDomain:      "www.google.com",
			ListenPort:     8085,
		},
	}
	mockTG := &mockTgWithFWSync{mockTgWebProxy: baseTG}
	coord := New(dataDir, mockX, mockDisp, mockTG)

	var probedTopo IngressTopology
	err := coord.ExecuteIngressTransaction(ctx, IngressTransactionParams{
		TxID:       "tx-dual-to-direct",
		ServerKind: "tgwebproxy",
		Telegram: &IngressTelegramCandidate{
			Enabled:    true,
			Scenario:   tgwebproxy.ScenarioDirectFakeTLS,
			DirectHost: "203.0.113.10",
			DirectPort: 8443,
			TlsDomain:  "www.google.com",
			ListenPort: 8085,
		},
		ReadinessProbe: func(ctx context.Context, topo IngressTopology) error {
			probedTopo = topo
			return nil
		},
	})
	if err != nil {
		t.Fatalf("dual -> direct_fake_tls failed: %v", err)
	}
	if probedTopo.PublicHostname != "" || probedTopo.TgPublicHostname != "" {
		t.Fatalf("expected empty PublicHostname and TgPublicHostname after direct_fake_tls transition, got %+v", probedTopo)
	}
	if probedTopo.DispatcherEnabled {
		t.Fatalf("expected DispatcherEnabled=false for direct_fake_tls without Xray")
	}
	if mockDisp.IsRunning() {
		t.Fatalf("expected dispatcher to be stopped after dual -> direct_fake_tls")
	}

	// 2. both (Xray vless.example.com + Telegram direct_fake_tls) clears stale RouteTelegram from shared route
	mockDisp.mu.Lock()
	mockDisp.running = true
	mockDisp.cfg.Routes = []cdndispatcher.CDNRouteRule{
		{ID: "r-shared", Domain: "vless.example.com", RouteXray: true, RouteTelegram: true, Enabled: true},
	}
	mockDisp.mu.Unlock()

	err = coord.ExecuteIngressTransaction(ctx, IngressTransactionParams{
		TxID:       "tx-both-direct-tls",
		ServerKind: "both",
		Xray: &IngressXrayCandidate{
			Enabled:      true,
			ListenPort:   9008,
			PublicDomain: "vless.example.com",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			OutboundMode: "direct",
			ClientRemark: "Phone",
			ClientUUID:   "00000000-0000-0000-0000-000000000002",
		},
		Telegram: &IngressTelegramCandidate{
			Enabled:    true,
			Scenario:   tgwebproxy.ScenarioDirectFakeTLS,
			DirectHost: "203.0.113.10",
			DirectPort: 8443,
			TlsDomain:  "www.google.com",
			ListenPort: 8085,
		},
		ReadinessProbe: func(ctx context.Context, topo IngressTopology) error {
			probedTopo = topo
			return nil
		},
	})
	if err != nil {
		t.Fatalf("both + direct_fake_tls failed: %v", err)
	}
	if probedTopo.PublicHostname != "vless.example.com" || probedTopo.TgPublicHostname != "" {
		t.Fatalf("unexpected hostnames in both+direct_fake_tls topology: %+v", probedTopo)
	}
	dispCfg := mockDisp.GetConfig()
	if len(dispCfg.Routes) != 1 || !dispCfg.Routes[0].RouteXray || dispCfg.Routes[0].RouteTelegram {
		t.Fatalf("expected RouteXray=true and RouteTelegram=false on vless.example.com, got %+v", dispCfg.Routes)
	}

	// 3. topologyForTelegramConfig clears TgPublicHostname & PublicHostname on direct_fake_tls when Xray disabled
	mockX.mu.Lock()
	mockX.cfg.Enabled = false
	mockX.cfg.PublicDomain = ""
	mockX.mu.Unlock()
	mockDisp.mu.Lock()
	mockDisp.cfg.PublicHostname = "stale.tg.com"
	mockDisp.mu.Unlock()
	baseTG.mu.Lock()
	baseTG.cfg.PublicHostname = "stale.tg.com"
	baseTG.mu.Unlock()

	topoDirect := coord.topologyForTelegramConfig(tgwebproxy.Config{
		Enabled:        true,
		Scenario:       tgwebproxy.ScenarioDirectFakeTLS,
		PublicHostname: "stale.tg.com",
	})
	if topoDirect.TgPublicHostname != "" || topoDirect.PublicHostname != "" {
		t.Fatalf("expected topologyForTelegramConfig to clear hostnames for direct_fake_tls, got %+v", topoDirect)
	}

	// 4. SyncWANIngressFirewall calls SyncDirectWANFirewall when healthy and is a no-op when recoveryNeeded == true
	syncBeforeHealthy := mockTG.syncCalls
	if err := coord.SyncWANIngressFirewall(); err != nil {
		t.Fatalf("expected SyncWANIngressFirewall to succeed when healthy, got %v", err)
	}
	if mockTG.syncCalls != syncBeforeHealthy+1 {
		t.Fatalf("expected SyncWANIngressFirewall to invoke SyncDirectWANFirewall once when healthy, got delta=%d", mockTG.syncCalls-syncBeforeHealthy)
	}

	mockTG.syncErr = errors.New("simulated cleanup error")
	if err := coord.SyncWANIngressFirewall(); err == nil {
		t.Fatalf("expected SyncWANIngressFirewall to return sync error")
	}
	mockTG.syncErr = nil

	syncBefore := mockTG.syncCalls
	coord.setRecovery(true, "simulated recovery state")
	if err := coord.SyncWANIngressFirewall(); err != nil {
		t.Fatalf("expected SyncWANIngressFirewall under recovery state to be a no-op, got %v", err)
	}
	if mockTG.syncCalls != syncBefore {
		t.Fatalf("expected SyncWANIngressFirewall not to call SyncDirectWANFirewall under recovery state")
	}
}

// PUT /api/servers/vless идёт через ApplyXrayConfig: снятый выход router
// проходит транзакцию как direct (а не «unsupported egress mode»).
func TestCoordinatorRealXrayIntegration_RouterOutboundIsDirect(t *testing.T) {
	dataDir := t.TempDir()
	xraySvc := vlessserver.New(dataDir, nil)
	var modes []string
	xraySvc.SetTestRuntimeHook(func(c xhttpserver.Config) error {
		modes = append(modes, c.Egress.Mode)
		return nil
	})
	coord := New(dataDir, xraySvc, &mockDispatcher{}, &mockTgWebProxy{})

	err := coord.ApplyXrayConfig(context.Background(), vlessserver.Config{
		Enabled:        true,
		ListenAddress:  "127.0.0.1",
		ListenPort:     9008,
		DispatcherPort: 9009,
		PublicDomain:   "cdn.example.org",
		Path:           "/cdn-bridge/",
		OutboundMode:   "router",
		Clients: []vlessserver.Client{
			{ID: "11111111-2222-3333-4444-555555555555", Remark: "Client 1", Enabled: true},
		},
	})
	if err != nil {
		t.Fatalf("ApplyXrayConfig(router): %v", err)
	}
	if got := xraySvc.GetConfig().OutboundMode; got != "direct" {
		t.Fatalf("OutboundMode = %q, want direct", got)
	}
	if len(modes) == 0 || modes[len(modes)-1] != "direct" {
		t.Fatalf("xhttpd egress modes = %v, want last direct", modes)
	}
}

// Тот же контракт через координатор (боевой путь PUT /servers/vless).
func TestApplyXrayConfig_EndpointsAbsentVsEmpty(t *testing.T) {
	dataDir := t.TempDir()
	xraySvc := vlessserver.New(dataDir, nil)
	coord := New(dataDir, xraySvc, &mockDispatcher{}, &mockTgWebProxy{})
	ctx := context.Background()
	ep := vlessserver.EndpointConfig{ID: "ep-1", Enabled: true, PublicDomain: "vless.example.keenetic.pro"}
	if err := coord.ApplyXrayConfig(ctx, vlessserver.Config{ListenPort: 9008, Endpoints: []vlessserver.EndpointConfig{ep}}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	absent := xraySvc.GetConfig()
	absent.Endpoints = nil
	absent.PublicDomain = "other.example" // производное поле: при точках не правится
	if err := coord.ApplyXrayConfig(ctx, absent); err != nil {
		t.Fatalf("absent: %v", err)
	}
	if got := xraySvc.GetConfig(); len(got.Endpoints) != 1 || got.PublicDomain != ep.PublicDomain {
		t.Fatalf("absent endpoints must keep the list, got %d endpoints, domain %q", len(got.Endpoints), got.PublicDomain)
	}

	empty := xraySvc.GetConfig()
	empty.Endpoints = []vlessserver.EndpointConfig{}
	if err := coord.ApplyXrayConfig(ctx, empty); err != nil {
		t.Fatalf("empty: %v", err)
	}
	if got := xraySvc.GetConfig(); len(got.Endpoints) != 0 || got.PublicDomain != "" {
		t.Fatalf("endpoints: [] must delete all, got %d endpoints, domain %q", len(got.Endpoints), got.PublicDomain)
	}
}

// Смена порта мультиплексора: диспетчер ведёт на новый в памяти и в файле, а
// отказ на любом шаге возвращает прежнее. Остановленный диспетчер не запускается.
func TestUpdateTelegramConfig_DispatcherFollowsPort(t *testing.T) {
	const oldTarget, newTarget = "http://127.0.0.1:8085", "http://127.0.0.1:18500"
	updateErr := errors.New("отказ сервиса")
	for _, tc := range []struct {
		name      string
		port      int
		updateErr error
		noDisk    bool
		want      error
		target    string
		updated   bool // сервис менял настройки
		saved     bool // файл диспетчера записан
	}{
		{name: "новый порт", port: 18500, target: newTarget, updated: true, saved: true},
		{name: "порт не прислан", port: 0, target: oldTarget, updated: true},
		{name: "порт прежний", port: 8085, target: oldTarget, updated: true},
		{name: "порт диспетчера", port: 9009, want: ErrListenPortTaken, target: oldTarget},
		{name: "порт VLESS", port: 9008, want: ErrListenPortTaken, target: oldTarget},
		{name: "порт панели", port: 2222, want: ErrListenPortTaken, target: oldTarget},
		{name: "отказ сервиса", port: 18500, updateErr: updateErr, want: updateErr, target: oldTarget, updated: true, saved: true},
		{name: "файл не записан", port: 18500, noDisk: true, target: oldTarget},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dataDir := t.TempDir()
			disp := &mockDispatcher{cfg: cdndispatcher.Config{ListenAddr: ":9009", TgTarget: oldTarget}}
			tg := &mockTgWebProxy{cfg: tgwebproxy.Config{ListenPort: 8085}}
			coord := New(dataDir, &mockXray{}, disp, tg)
			if tc.noDisk {
				// Битая ссылка вместо каталога: каталог не создать.
				if err := os.Symlink(filepath.Join(dataDir, "missing", "dir"), filepath.Join(dataDir, "dispatcher")); err != nil {
					t.Fatal(err)
				}
			}

			updated := false
			err := coord.UpdateTelegramConfig(&tgwebproxy.Config{ListenPort: tc.port}, 2222, func() error {
				updated = true
				return tc.updateErr
			})
			if tc.noDisk {
				if err == nil {
					t.Error("незаписанный файл не дал отказа")
				}
			} else if !errors.Is(err, tc.want) {
				t.Errorf("ошибка %v, ждали %v", err, tc.want)
			}
			if updated != tc.updated {
				t.Errorf("сервис вызван: %v", updated)
			}
			if got := disp.GetConfig().TgTarget; got != tc.target {
				t.Errorf("диспетчер ведёт на %s, ждали %s", got, tc.target)
			}
			if disp.IsRunning() {
				t.Error("остановленный диспетчер запущен")
			}
			data, err := os.ReadFile(coord.dispatcherConfigPath())
			if (err == nil) != tc.saved {
				t.Fatalf("файл диспетчера: %v", err)
			}
			if tc.saved && !strings.Contains(string(data), tc.target) {
				t.Errorf("в файле диспетчера не %s: %s", tc.target, data)
			}
		})
	}
}

// Порты VLESS и Telegram хранят они сами. В файле диспетчера и на странице,
// открытой до смены порта, могли остаться прежние: при запуске и при сохранении
// маршрутов диспетчер ведёт на действующие.
func TestDispatcherTargetsFollowServices(t *testing.T) {
	const stale = `{"default_action":"404","xray_target":"http://127.0.0.1:9008","tg_target":"http://127.0.0.1:8085","routes":`
	const route = `[{"id":"r","domain":"tg.example.com","route_telegram":true,"enabled":true,"telegram_target":"http://127.0.0.1:8085"}]}`
	fromFile := func(t *testing.T, coord *Coordinator, saved string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(coord.dispatcherConfigPath()), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(coord.dispatcherConfigPath(), []byte(saved), 0600); err != nil {
			t.Fatal(err)
		}
		if err := coord.HydrateDispatcherRoutes(t.Context()); err != nil {
			t.Fatal(err)
		}
	}
	for name, tc := range map[string]struct {
		saved, domain string
		apply         func(*testing.T, *Coordinator, string)
		onDisk        bool
	}{
		"запуск, маршруты в файле": {saved: stale + route, apply: fromFile, onDisk: true},
		"запуск, устарел только порт Telegram": {
			saved: strings.ReplaceAll(stale+route, ":9008", ":19008"), apply: fromFile, onDisk: true,
		},
		"запуск, устарел только порт VLESS": {
			saved: strings.ReplaceAll(stale+route, ":8085", ":18500"), apply: fromFile, onDisk: true,
		},
		"запуск, маршрутов нет": {saved: stale + `[]}`, domain: "tg.example.com", apply: fromFile, onDisk: true},
		"запуск, нет и доменов": {saved: stale + `[]}`, apply: fromFile},
		"сохранение из карточки": {saved: stale + route, onDisk: true, apply: func(t *testing.T, coord *Coordinator, saved string) {
			var cfg cdndispatcher.Config
			if err := json.Unmarshal([]byte(saved), &cfg); err != nil {
				t.Fatal(err)
			}
			if _, err := coord.ApplyDispatcherConfig(t.Context(), cfg, nil); err != nil {
				t.Fatal(err)
			}
		}},
	} {
		t.Run(name, func(t *testing.T) {
			disp := &mockDispatcher{cfg: cdndispatcher.Config{ListenAddr: ":9009", XrayTarget: "http://127.0.0.1:9008", TgTarget: "http://127.0.0.1:8085"}}
			coord := New(t.TempDir(),
				&mockXray{cfg: vlessserver.Config{ListenPort: 19008}}, disp,
				&mockTgWebProxy{cfg: tgwebproxy.Config{ListenPort: 18500, PublicHostname: tc.domain}})
			tc.apply(t, coord, tc.saved)

			check := func(where string, cfg cdndispatcher.Config) {
				t.Helper()
				if cfg.XrayTarget != "http://127.0.0.1:19008" || cfg.TgTarget != "http://127.0.0.1:18500" {
					t.Errorf("%s: VLESS %s, Telegram %s", where, cfg.XrayTarget, cfg.TgTarget)
				}
				for _, r := range cfg.Routes {
					if r.TelegramTarget != "" && r.TelegramTarget != "http://127.0.0.1:18500" {
						t.Errorf("%s: маршрут ведёт на %s", where, r.TelegramTarget)
					}
				}
			}
			check("в памяти", disp.GetConfig())
			if !tc.onDisk {
				return
			}
			data, err := os.ReadFile(coord.dispatcherConfigPath())
			if err != nil {
				t.Fatal(err)
			}
			var saved cdndispatcher.Config
			if err := json.Unmarshal(data, &saved); err != nil {
				t.Fatal(err)
			}
			check("в файле", saved)
		})
	}
}

// Маршруты сменили, пока карточка была открыта: сохранение отклоняется целиком.
// Смена порта мультиплексора маршрутов не меняет и сохранению не мешает.
func TestApplyDispatcherConfig_ExpectedRoutes(t *testing.T) {
	a := cdndispatcher.CDNRouteRule{ID: "a", Domain: "a.example.com", RouteTelegram: true, TelegramTarget: "http://127.0.0.1:8085", Enabled: true}
	moved, b := a, a
	moved.TelegramTarget = "http://127.0.0.1:18500"
	b.ID, b.Domain = "b", "b.example.com"
	other := a
	other.TelegramTarget = "http://127.0.0.1:9099"
	type rules = []cdndispatcher.CDNRouteRule
	for name, tc := range map[string]struct {
		current, expected rules
		refused           bool
	}{
		"совпали, порт сменился":  {current: rules{moved}, expected: rules{a}},
		"не прислали":             {current: rules{moved, b}},
		"появился домен":          {current: rules{moved, b}, expected: rules{a}, refused: true},
		"открывали пустой список": {current: rules{moved}, expected: rules{}, refused: true},
		"пусто и там, и там":      {expected: rules{}},
		"сменилась цель маршрута": {current: rules{other}, expected: rules{a}, refused: true},
	} {
		t.Run(name, func(t *testing.T) {
			disp := &mockDispatcher{cfg: cdndispatcher.Config{ListenAddr: ":9009", TgTarget: "http://127.0.0.1:18500", Routes: tc.current}}
			coord := New(t.TempDir(), &mockXray{}, disp, &mockTgWebProxy{cfg: tgwebproxy.Config{ListenPort: 18500}})
			_, err := coord.ApplyDispatcherConfig(t.Context(), cdndispatcher.Config{TgTarget: "http://127.0.0.1:8085", Routes: rules{a}, DefaultAction: "reject"}, tc.expected)
			if tc.refused != errors.Is(err, ErrRoutesChanged) || (!tc.refused && err != nil) {
				t.Fatalf("ошибка %v", err)
			}
			want := rules{moved}
			if tc.refused {
				want = tc.current
			}
			if got := disp.GetConfig(); !slices.Equal(got.Routes, want) || (got.DefaultAction == "reject") == tc.refused {
				t.Errorf("настройка %+v", got)
			}
			if _, err := os.Stat(coord.dispatcherConfigPath()); (err == nil) == tc.refused {
				t.Errorf("файл диспетчера: %v", err)
			}
		})
	}
}

// Со сменой порта переезжают маршруты, у которых своей целью указан именно
// мультиплексор; прочие цели чужие. Отказ возвращает всё, как было.
func TestUpdateTelegramConfig_RouteTargets(t *testing.T) {
	targets := map[string]string{ // прежняя цель маршрута → цель после смены
		"":                             "",
		"http://127.0.0.1:8085":        "http://127.0.0.1:18500",
		"http://localhost:8085/":       "http://127.0.0.1:18500",
		"http://127.0.0.1:9099":        "http://127.0.0.1:9099",
		"http://192.168.1.5:8085":      "http://192.168.1.5:8085",
		"http://127.0.0.1:8085/custom": "http://127.0.0.1:8085/custom",
	}
	var routes []cdndispatcher.CDNRouteRule
	for old := range targets {
		routes = append(routes, cdndispatcher.CDNRouteRule{ID: old, TelegramTarget: old})
	}
	disp := &mockDispatcher{cfg: cdndispatcher.Config{ListenAddr: ":9009", TgTarget: "http://127.0.0.1:8085", Routes: routes}}
	coord := New(t.TempDir(), &mockXray{}, disp, &mockTgWebProxy{cfg: tgwebproxy.Config{ListenPort: 8085}})

	failed := errors.New("отказ")
	if err := coord.UpdateTelegramConfig(&tgwebproxy.Config{ListenPort: 18500}, 2222, func() error { return failed }); !errors.Is(err, failed) {
		t.Fatalf("отказ сервиса: %v", err)
	}
	for _, r := range disp.GetConfig().Routes {
		if r.TelegramTarget != r.ID {
			t.Errorf("после отказа цель %q стала %q", r.ID, r.TelegramTarget)
		}
	}
	if err := coord.UpdateTelegramConfig(&tgwebproxy.Config{ListenPort: 18500}, 2222, func() error { return nil }); err != nil {
		t.Fatal(err)
	}
	for _, r := range disp.GetConfig().Routes {
		if r.TelegramTarget != targets[r.ID] {
			t.Errorf("цель %q стала %q, ждали %q", r.ID, r.TelegramTarget, targets[r.ID])
		}
	}
}

// Правка VLESS сверяется с портами, которые заняты на самом деле: у нашего
// домена — оба, у внешнего бэкенда — его собственный.
func TestApplyXrayConfig_TelegramEndpointPorts(t *testing.T) {
	ep := func(port, admin int, enabled, external bool) tgwebproxy.WebProxyEndpoint {
		return tgwebproxy.WebProxyEndpoint{ID: "e", Hostname: "e.example.com", ListenPort: port, AdminPort: admin, Enabled: enabled, ExternalBackend: external}
	}
	own, external := ep(8084, 8086, true, false), ep(18500, 0, true, true)
	for name, tc := range map[string]struct {
		endpoints []tgwebproxy.WebProxyEndpoint
		port      int
		conflict  bool
	}{
		"порт нашего домена":              {[]tgwebproxy.WebProxyEndpoint{own}, 8084, true},
		"admin-порт нашего домена":        {[]tgwebproxy.WebProxyEndpoint{own}, 8086, true},
		"наш первый домен выключен":       {[]tgwebproxy.WebProxyEndpoint{ep(8084, 8086, false, false)}, 8084, true},
		"доменов нет":                     {nil, 8084, true},
		"порт второго домена":             {[]tgwebproxy.WebProxyEndpoint{external, ep(18087, 18089, true, false)}, 18087, true},
		"порт выключенного второго":       {[]tgwebproxy.WebProxyEndpoint{own, ep(18087, 18089, false, false)}, 18087, false},
		"порт внешнего бэкенда":           {[]tgwebproxy.WebProxyEndpoint{external}, 18500, true},
		"8084 при внешнем первом":         {[]tgwebproxy.WebProxyEndpoint{external}, 8084, false},
		"8086 при внешнем первом":         {[]tgwebproxy.WebProxyEndpoint{external}, 8086, false},
		"порт выключенного внешнего":      {[]tgwebproxy.WebProxyEndpoint{ep(18500, 0, false, true)}, 18500, false},
		"порт mtproto raw при любом виде": {[]tgwebproxy.WebProxyEndpoint{external}, tgwebproxy.DefaultRawPort, true},
	} {
		t.Run(name, func(t *testing.T) {
			tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, Endpoints: tc.endpoints}}
			coord := New(t.TempDir(), &mockXray{}, &mockDispatcher{}, tg)
			err := coord.ApplyXrayConfig(t.Context(), vlessserver.Config{Enabled: true, ListenPort: tc.port})
			if conflict := err != nil && (strings.Contains(err.Error(), "port conflict") || errors.Is(err, ErrListenPortTaken)); conflict != tc.conflict || (err != nil) != tc.conflict {
				t.Errorf("порт %d: %v, отказ ожидался: %v", tc.port, err, tc.conflict)
			}
		})
	}
}

// Домен не ведёт на порт панели, диспетчера и VLESS; сайтом прикрытия VLESS быть
// может. Отказ — до правки настроек.
func TestUpdateTelegramConfig_BackendPorts(t *testing.T) {
	external := func(port int, enabled bool) tgwebproxy.WebProxyEndpoint {
		return tgwebproxy.WebProxyEndpoint{Hostname: "ext.example.com", ListenPort: port, Enabled: enabled, ExternalBackend: true}
	}
	own := func(upstream string, enabled bool) tgwebproxy.WebProxyEndpoint {
		return tgwebproxy.WebProxyEndpoint{Hostname: "own.example.com", ListenPort: 8084, AdminPort: 8086, Enabled: enabled, PublicUpstream: upstream}
	}
	for name, tc := range map[string]struct {
		endpoints []tgwebproxy.WebProxyEndpoint
		owner     string // пусто — принято
	}{
		"бэкенд: диспетчер":            {[]tgwebproxy.WebProxyEndpoint{external(9009, true)}, "диспетчер"},
		"бэкенд: VLESS":                {[]tgwebproxy.WebProxyEndpoint{external(9008, true)}, "VLESS"},
		"бэкенд: панель":               {[]tgwebproxy.WebProxyEndpoint{external(2222, true)}, "панель"},
		"бэкенд второго домена":        {[]tgwebproxy.WebProxyEndpoint{own("", true), external(2222, true)}, "панель"},
		"бэкенд: RCI роутера":          {[]tgwebproxy.WebProxyEndpoint{external(79, true)}, "роутера"},
		"бэкенд: веб роутера":          {[]tgwebproxy.WebProxyEndpoint{own("", true), external(80, true)}, "роутера"},
		"бэкенд: порт не прислан":      {[]tgwebproxy.WebProxyEndpoint{external(0, true)}, ""},
		"прикрытие: RCI роутера":       {[]tgwebproxy.WebProxyEndpoint{own("http://127.0.0.1:79", true)}, "роутера"},
		"бэкенд: свободный":            {[]tgwebproxy.WebProxyEndpoint{external(18500, true)}, ""},
		"бэкенд выключен":              {[]tgwebproxy.WebProxyEndpoint{external(2222, false)}, ""},
		"прикрытие: диспетчер":         {[]tgwebproxy.WebProxyEndpoint{own("http://127.0.0.1:9009", true)}, "диспетчер"},
		"прикрытие: панель":            {[]tgwebproxy.WebProxyEndpoint{own("http://127.0.0.1:2222", true)}, "панель"},
		"прикрытие: VLESS":             {[]tgwebproxy.WebProxyEndpoint{own("http://127.0.0.1:9008", true)}, ""},
		"прикрытие выключенного":       {[]tgwebproxy.WebProxyEndpoint{own("http://127.0.0.1:2222", false)}, "панель"},
		"прикрытие выключ. не первого": {[]tgwebproxy.WebProxyEndpoint{own("", true), own("http://127.0.0.1:2222", false)}, ""},
		"доменов не прислали":          {nil, ""},
	} {
		t.Run(name, func(t *testing.T) {
			coord := New(t.TempDir(), &mockXray{}, &mockDispatcher{cfg: cdndispatcher.Config{ListenAddr: ":9009"}}, &mockTgWebProxy{cfg: tgwebproxy.Config{ListenPort: 8085}})
			updated := false
			err := coord.UpdateTelegramConfig(&tgwebproxy.Config{Endpoints: tc.endpoints}, 2222, func() error { updated = true; return nil })
			if updated != (tc.owner == "") {
				t.Errorf("настройки изменены: %v (%v)", updated, err)
			}
			if tc.owner != "" && (!errors.Is(err, ErrListenPortTaken) || !strings.Contains(err.Error(), tc.owner)) {
				t.Errorf("ждали отказ с владельцем %q, получили %v", tc.owner, err)
			}
		})
	}
}

// Диспетчер и VLESS не занимают порт, на который уже ведёт домен Telegram, —
// с какой бы стороны их ни двигали и включён ли Telegram.
func TestMovedServicePort_TelegramBackend(t *testing.T) {
	const backend, cover = 18500, 18600
	vless := func(cfg vlessserver.Config) func(*Coordinator) error {
		return func(c *Coordinator) error { return c.ApplyXrayConfig(t.Context(), cfg) }
	}
	card := func(addr string) func(*Coordinator) error {
		return func(c *Coordinator) error {
			_, err := c.ApplyDispatcherConfig(t.Context(), cdndispatcher.Config{ListenAddr: addr}, nil)
			return err
		}
	}
	for name, tc := range map[string]struct {
		run    func(*Coordinator) error
		refuse bool
	}{
		"VLESS на бэкенд":                    {vless(vlessserver.Config{Enabled: true, ListenPort: backend}), true},
		"выключенный VLESS на бэкенд":        {vless(vlessserver.Config{ListenPort: backend}), true},
		"VLESS на сайт прикрытия":            {vless(vlessserver.Config{Enabled: true, ListenPort: cover}), false},
		"диспетчер из VLESS на бэкенд":       {vless(vlessserver.Config{Enabled: true, ListenPort: 9008, DispatcherPort: backend}), true},
		"диспетчер из VLESS на прикрытие":    {vless(vlessserver.Config{Enabled: true, ListenPort: 9008, DispatcherPort: cover}), true},
		"диспетчер из VLESS на свободный":    {vless(vlessserver.Config{Enabled: true, ListenPort: 9008, DispatcherPort: 18700}), false},
		"диспетчер из карточки на бэкенд":    {card(":18500"), true},
		"диспетчер из карточки на свободный": {card(":18700"), false},
		"мастер": {func(c *Coordinator) error {
			return c.ExecuteIngressTransaction(t.Context(), IngressTransactionParams{ServerKind: "xray", Xray: &IngressXrayCandidate{Enabled: true, ListenPort: backend}})
		}, true},
	} {
		for _, enabled := range []bool{true, false} {
			t.Run(fmt.Sprintf("%s, Telegram включён: %v", name, enabled), func(t *testing.T) {
				disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009"}}
				tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Enabled: enabled, Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, Endpoints: []tgwebproxy.WebProxyEndpoint{
					{Hostname: "own.example.com", ListenPort: 8084, AdminPort: 8086, Enabled: true, PublicUpstream: "http://127.0.0.1:18600"},
					{Hostname: "ext.example.com", ListenPort: backend, Enabled: true, ExternalBackend: true},
				}}}
				xray := &mockXray{cfg: vlessserver.Config{ListenPort: 9008}}
				err := tc.run(New(t.TempDir(), xray, disp, tg))
				if errors.Is(err, ErrListenPortTaken) != tc.refuse || (err != nil) != tc.refuse {
					t.Fatalf("отказ ожидался: %v, получили %v", tc.refuse, err)
				}
				if moved := disp.GetConfig().ListenAddr != ":9009" || xray.GetConfig().ListenPort != 9008; tc.refuse && moved {
					t.Errorf("после отказа порт сменился: %s, VLESS %d", disp.GetConfig().ListenAddr, xray.GetConfig().ListenPort)
				}
			})
		}
	}
}

// Настройку, где внешний бэкенд уже стоит на порту нашей службы, сохранила
// прежняя версия: остальные домены запускаются, прочие правки проходят.
func TestSavedBackendOnServicePort(t *testing.T) {
	for _, port := range []int{9009, 9008, 79} {
		for name, run := range map[string]func(*Coordinator) error{
			"запуск Telegram":    func(c *Coordinator) error { return c.SetTelegramEnabled(t.Context(), true) },
			"остановка Telegram": func(c *Coordinator) error { return c.SetTelegramEnabled(t.Context(), false) },
			"выключение VLESS":   func(c *Coordinator) error { return c.SetXrayEnabled(t.Context(), false) },
			"маршруты диспетчера": func(c *Coordinator) error {
				_, err := c.ApplyDispatcherConfig(t.Context(), c.GetDispatcherConfig(), nil)
				return err
			},
			"мастер Telegram": func(c *Coordinator) error {
				return c.ExecuteIngressTransaction(t.Context(), IngressTransactionParams{ServerKind: "tgwebproxy", Telegram: &IngressTelegramCandidate{Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, PublicHostname: "own.example.com"}})
			},
		} {
			t.Run(fmt.Sprintf("%d, %s", port, name), func(t *testing.T) {
				tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, PublicHostname: "own.example.com", Endpoints: []tgwebproxy.WebProxyEndpoint{
					{Hostname: "own.example.com", ListenPort: 8084, AdminPort: 8086, Enabled: true},
					{Hostname: "ext.example.com", ListenPort: port, Enabled: true, ExternalBackend: true},
				}}}
				xray := &mockXray{cfg: vlessserver.Config{Enabled: true, ListenPort: 9008}}
				disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009"}}
				if err := run(New(t.TempDir(), xray, disp, tg)); err != nil {
					t.Error(err)
				}
			})
		}
	}

	// Включение VLESS занимает порт заново.
	tg := &mockTgWebProxy{cfg: tgwebproxy.Config{ListenPort: 8085, Endpoints: []tgwebproxy.WebProxyEndpoint{{Hostname: "ext.example.com", ListenPort: 9008, Enabled: true, ExternalBackend: true}}}}
	coord := New(t.TempDir(), &mockXray{cfg: vlessserver.Config{ListenPort: 9008}}, &mockDispatcher{}, tg)
	if err := coord.SetXrayEnabled(t.Context(), true); !errors.Is(err, ErrListenPortTaken) {
		t.Errorf("VLESS встал на порт внешнего бэкенда: %v", err)
	}
}

// Панель не встаёт на порт внешнего бэкенда; выключенный домен не мешает.
func TestValidatePanelPort(t *testing.T) {
	tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Endpoints: []tgwebproxy.WebProxyEndpoint{
		{Hostname: "ext.example.com", ListenPort: 9443, Enabled: true, ExternalBackend: true},
		{Hostname: "off.example.com", ListenPort: 9444, ExternalBackend: true},
	}}}
	coord := New(t.TempDir(), nil, nil, tg)
	if err := coord.ValidatePanelPort(9443); !errors.Is(err, ErrListenPortTaken) || !strings.Contains(err.Error(), "ext.example.com, и панель") {
		t.Errorf("порт внешнего бэкенда: %v", err)
	}
	for _, port := range []int{9444, 2222, 80} {
		if err := coord.ValidatePanelPort(port); err != nil {
			t.Errorf("порт %d: %v", port, err)
		}
	}
	if err := New(t.TempDir(), nil, nil, nil).ValidatePanelPort(9443); err != nil {
		t.Errorf("без Telegram-прокси: %v", err)
	}
}

// tgRoutes — домены, чьи запросы диспетчер отдаёт Telegram-прокси.
func tgRoutes(d *mockDispatcher) string {
	var out []string
	for _, r := range d.GetConfig().Routes {
		if r.Enabled && r.RouteTelegram {
			out = append(out, r.Domain)
		}
	}
	slices.Sort(out)
	return strings.Join(out, " ")
}

// Сохранение настроек Telegram меняет маршруты вместе с доменами, а остановка и
// запуск возвращают то же самое. Тело — как у формы: public_hostname в нём только
// первый домен. Правка: в UpdateTelegramConfig оставить присланный
// public_hostname; в getCurrentTopology и SetTelegramEnabled брать его из файла.
func TestUpdateTelegramConfig_DomainRoutes(t *testing.T) {
	ep := func(host string) tgwebproxy.WebProxyEndpoint {
		port := 18000 + 3*int(host[0])
		return tgwebproxy.WebProxyEndpoint{ID: host, Hostname: host, ListenPort: port, AdminPort: port + 1, Enabled: true}
	}
	off, ext := ep("b.example.com"), ep("b.example.com")
	off.Enabled = false
	ext.ExternalBackend, ext.ListenPort = true, 18443
	a, b, c := ep("a.example.com"), ep("b.example.com"), ep("c.example.com")
	tgRule := func(host string) cdndispatcher.CDNRouteRule {
		return cdndispatcher.CDNRouteRule{ID: host, Domain: host, RouteTelegram: true, Enabled: true}
	}
	vless := cdndispatcher.CDNRouteRule{ID: "v", Domain: "b.example.com", RouteXray: true, Enabled: true}
	both := vless
	both.RouteTelegram = true

	type eps = []tgwebproxy.WebProxyEndpoint
	type rules = []cdndispatcher.CDNRouteRule
	for name, tc := range map[string]struct {
		stopped bool
		before  eps
		public  string
		routes  rules
		body    tgwebproxy.Config
		want    string // сразу после сохранения
		restart string // после остановки и запуска, пусто — то же, что want
	}{
		"новый домен":                            {before: eps{a}, public: "a.example.com", routes: rules{tgRule("a.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "a.example.com b.example.com"},
		"новый внешний бэкенд":                   {before: eps{a}, public: "a.example.com", routes: rules{tgRule("a.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, ext}, PublicHostname: "a.example.com"}, want: "a.example.com b.example.com"},
		"новый выключенный":                      {before: eps{a}, public: "a.example.com", routes: rules{tgRule("a.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, off}, PublicHostname: "a.example.com"}, want: "a.example.com"},
		"домен включён":                          {before: eps{a, off}, public: "a.example.com", routes: rules{tgRule("a.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "a.example.com b.example.com"},
		"домен выключен":                         {before: eps{a, b}, public: "a.example.com,b.example.com", routes: rules{tgRule("a.example.com"), tgRule("b.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, off}, PublicHostname: "a.example.com"}, want: "a.example.com"},
		"домены не менялись":                     {before: eps{a, b}, public: "a.example.com,b.example.com", routes: rules{tgRule("a.example.com"), tgRule("b.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "a.example.com b.example.com"},
		"прежнее сохранение сузило список":       {before: eps{a, b}, public: "a.example.com", routes: rules{tgRule("a.example.com"), tgRule("b.example.com")}, body: tgwebproxy.Config{CarrierMode: "websocket"}, want: "a.example.com b.example.com"},
		"маршрут снят намеренно":                 {before: eps{a, b}, public: "a.example.com", routes: rules{tgRule("a.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "a.example.com"},
		"маршрут снят с первого":                 {before: eps{a, b}, public: "b.example.com", routes: rules{tgRule("b.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "b.example.com"},
		"переименован":                           {before: eps{a, b}, public: "a.example.com,b.example.com", routes: rules{tgRule("a.example.com"), tgRule("b.example.com")}, body: tgwebproxy.Config{Endpoints: eps{a, c}, PublicHostname: "a.example.com"}, want: "a.example.com c.example.com"},
		"удалён первый":                          {before: eps{a, b}, public: "a.example.com,b.example.com", routes: rules{tgRule("a.example.com"), tgRule("b.example.com")}, body: tgwebproxy.Config{Endpoints: eps{b}, PublicHostname: "b.example.com"}, want: "b.example.com"},
		"рядом с VLESS":                          {before: eps{a}, public: "a.example.com", routes: rules{tgRule("a.example.com"), vless}, body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "a.example.com b.example.com"},
		"добавлен при остановленном прокси":      {stopped: true, before: eps{a}, public: "a.example.com", routes: rules{{ID: "a", Domain: "a.example.com"}}, body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "", restart: "a.example.com b.example.com"},
		"удалён при остановленном прокси":        {stopped: true, before: eps{a, b}, public: "a.example.com,b.example.com", routes: rules{{ID: "a", Domain: "a.example.com"}, both}, body: tgwebproxy.Config{Endpoints: eps{a}, PublicHostname: "a.example.com"}, want: "", restart: "a.example.com"},
		"только public_hostname через API":       {before: nil, public: "a.example.com", routes: rules{tgRule("a.example.com")}, body: tgwebproxy.Config{PublicHostname: "c.example.com"}, want: "c.example.com"},
		"записи удалены, домен работал по имени": {before: eps{a}, public: "a.example.com", body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "a.example.com b.example.com"},
		"маршрутов ещё нет":                      {before: nil, public: "", body: tgwebproxy.Config{Endpoints: eps{a, b}, PublicHostname: "a.example.com"}, want: "a.example.com b.example.com"},
	} {
		t.Run(name, func(t *testing.T) {
			tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Enabled: !tc.stopped, Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, PublicHostname: tc.public, Endpoints: tc.before}}
			disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009", TgTarget: "http://127.0.0.1:8085", Routes: tc.routes}}
			coord := New(t.TempDir(), &mockXray{}, disp, tg)
			body := tc.body
			if err := coord.UpdateTelegramConfig(&body, 2222, func() error {
				next := tg.GetInternalConfig()
				if body.Endpoints != nil {
					next.Endpoints = body.Endpoints
				}
				if body.PublicHostname != "" {
					next.PublicHostname = body.PublicHostname
				}
				return tg.UpdateConfig(next)
			}); err != nil {
				t.Fatal(err)
			}
			if got := tgRoutes(disp); got != tc.want {
				t.Errorf("маршруты после сохранения: %q, ждали %q", got, tc.want)
			}
			if data, err := os.ReadFile(coord.dispatcherConfigPath()); err == nil {
				var onDisk cdndispatcher.Config
				if err := json.Unmarshal(data, &onDisk); err != nil || !slices.Equal(onDisk.Routes, disp.GetConfig().Routes) {
					t.Errorf("в файле другие маршруты: %s", data)
				}
			}
			for _, old := range tc.routes {
				if i := routeIndex(disp.GetConfig().Routes, old.Domain); i < 0 || disp.GetConfig().Routes[i].RouteXray != old.RouteXray || (old.RouteXray && !disp.GetConfig().Routes[i].Enabled) {
					t.Errorf("маршрут %s испорчен: %+v", old.Domain, disp.GetConfig().Routes)
				}
			}
			for _, enabled := range []bool{false, true} {
				if err := coord.SetTelegramEnabled(t.Context(), enabled); err != nil {
					t.Fatal(err)
				}
			}
			want := cmp.Or(tc.restart, tc.want)
			if got := tgRoutes(disp); got != want {
				t.Errorf("маршруты после остановки и запуска: %q, ждали %q", got, want)
			}
		})
	}
}

// Настройка, где прежнее сохранение свело public_hostname к первому домену:
// остановка и запуск маршрут второго не снимают, намеренно снятый — не возвращают.
func TestSetTelegramEnabled_KeepsRoutedDomains(t *testing.T) {
	tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, PublicHostname: "a.example.com", Endpoints: []tgwebproxy.WebProxyEndpoint{
		{ID: "a", Hostname: "a.example.com", ListenPort: 8084, AdminPort: 8086, Enabled: true},
		{ID: "b", Hostname: "b.example.com", ListenPort: 18084, AdminPort: 18086, Enabled: true},
		{ID: "c", Hostname: "c.example.com", ListenPort: 18087, AdminPort: 18089, Enabled: true},
	}}}
	disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009", Routes: []cdndispatcher.CDNRouteRule{
		{ID: "wizard-a", Domain: "a.example.com", RouteTelegram: true, Enabled: true},
		{ID: "b", Domain: "B.example.com", RouteTelegram: true, Enabled: true},
		{ID: "c", Domain: "c.example.com"},
		{ID: "old", Domain: "old.example.com", RouteTelegram: true, Enabled: true},
	}}}
	coord := New(t.TempDir(), &mockXray{}, disp, tg)
	for _, enabled := range []bool{false, true} {
		if err := coord.SetTelegramEnabled(t.Context(), enabled); err != nil {
			t.Fatal(err)
		}
	}
	if got := tgRoutes(disp); got != "B.example.com a.example.com" {
		t.Errorf("маршруты после остановки и запуска: %q", got)
	}
}

// Диспетчер уже работает для VLESS: запуск Telegram всё равно ставит маршруты
// доменам, добавленным, пока прокси стоял.
func TestSetTelegramEnabled_RoutesBesideVless(t *testing.T) {
	tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, PublicHostname: "a.example.com,b.example.com", Endpoints: []tgwebproxy.WebProxyEndpoint{
		{ID: "a", Hostname: "a.example.com", ListenPort: 8084, AdminPort: 8086, Enabled: true},
		{ID: "b", Hostname: "b.example.com", ListenPort: 18084, AdminPort: 18086, Enabled: true},
	}}}
	vless := cdndispatcher.CDNRouteRule{ID: "v", Domain: "v.example.com", RouteXray: true, Enabled: true}
	disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009", Routes: []cdndispatcher.CDNRouteRule{vless}}}
	coord := New(t.TempDir(), &mockXray{cfg: vlessserver.Config{Enabled: true, ListenPort: 9008, PublicDomain: "v.example.com"}}, disp, tg)
	if err := coord.SetTelegramEnabled(t.Context(), true); err != nil {
		t.Fatal(err)
	}
	if got := tgRoutes(disp); got != "a.example.com b.example.com" {
		t.Errorf("маршруты после запуска: %q", got)
	}
	if got := disp.GetConfig().Routes; got[0] != vless {
		t.Errorf("маршрут VLESS изменился: %+v", got[0])
	}
}

// Мастер, карточка диспетчера и запуск называют домены списком: у каждого своя запись
// и маршрут, и то и другое переживает остановку. Не названный мастером домен
// остаётся, переименованный — теряет маршрут.
func TestTelegramDomainList_EndpointsAndRoutes(t *testing.T) {
	ep := func(id, host string, port int) tgwebproxy.WebProxyEndpoint {
		return tgwebproxy.WebProxyEndpoint{ID: id, Hostname: host, ListenPort: port, AdminPort: port + 2, Enabled: true}
	}
	two := []tgwebproxy.WebProxyEndpoint{ep("a", "a.example.com", 8084), ep("b", "b.example.com", 18084)}
	rule := func(host string) cdndispatcher.CDNRouteRule {
		return cdndispatcher.CDNRouteRule{ID: host, Domain: host, RouteTelegram: true, Enabled: true}
	}
	wizard := func(host string) func(*Coordinator) error {
		return func(c *Coordinator) error {
			return c.ExecuteIngressTransaction(t.Context(), IngressTransactionParams{ServerKind: "tgwebproxy", Telegram: &IngressTelegramCandidate{Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, PublicHostname: host}})
		}
	}
	for name, tc := range map[string]struct {
		cfg    tgwebproxy.Config
		routes []cdndispatcher.CDNRouteRule
		run    func(*Coordinator) error
		want   string
	}{
		"мастер, первый запуск списком": {run: wizard("a.example.com, B.example.com"), want: "a.example.com b.example.com"},
		"мастер добавляет домен": {
			cfg:    tgwebproxy.Config{Enabled: true, PublicHostname: "a.example.com", Endpoints: two[:1]},
			routes: []cdndispatcher.CDNRouteRule{rule("a.example.com")},
			run:    wizard("a.example.com, b.example.com"), want: "a.example.com b.example.com",
		},
		"мастер переименовывает первый": {
			cfg:    tgwebproxy.Config{Enabled: true, PublicHostname: "a.example.com,b.example.com", Endpoints: two},
			routes: []cdndispatcher.CDNRouteRule{rule("a.example.com"), rule("b.example.com")},
			run:    wizard("c.example.com"), want: "b.example.com c.example.com",
		},
		"мастер на остановленном прокси": {
			cfg:    tgwebproxy.Config{PublicHostname: "a.example.com,b.example.com", Endpoints: two},
			routes: []cdndispatcher.CDNRouteRule{{ID: "a", Domain: "a.example.com"}, {ID: "b", Domain: "b.example.com"}},
			run:    wizard("a.example.com"), want: "a.example.com b.example.com",
		},
		"запуск со списком без записей": {
			cfg: tgwebproxy.Config{PublicHostname: "a.example.com,b.example.com"},
			run: func(c *Coordinator) error { return c.SetTelegramEnabled(t.Context(), true) }, want: "a.example.com b.example.com",
		},
		"второй домен в карточке диспетчера": {
			cfg:    tgwebproxy.Config{Enabled: true, PublicHostname: "a.example.com"},
			routes: []cdndispatcher.CDNRouteRule{rule("a.example.com")},
			run: func(c *Coordinator) error {
				cfg := c.GetDispatcherConfig()
				cfg.Routes = append(slices.Clone(cfg.Routes), rule("b.example.com"))
				_, err := c.ApplyDispatcherConfig(t.Context(), cfg, nil)
				return err
			}, want: "a.example.com b.example.com",
		},
	} {
		t.Run(name, func(t *testing.T) {
			tc.cfg.Scenario, tc.cfg.ListenPort = tgwebproxy.ScenarioCDNHTTP, 8085
			tg := &mockTgWebProxy{cfg: tc.cfg}
			disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009", TgTarget: "http://127.0.0.1:8085", Routes: tc.routes}}
			coord := New(t.TempDir(), &mockXray{}, disp, tg)
			if err := tc.run(coord); err != nil {
				t.Fatal(err)
			}
			for _, step := range []string{"сразу", "после остановки", "после запуска"} {
				if step != "сразу" {
					if err := coord.SetTelegramEnabled(t.Context(), step == "после запуска"); err != nil {
						t.Fatal(err)
					}
				}
				if got := tgRoutes(disp); step != "после остановки" && got != tc.want {
					t.Errorf("%s маршруты %q, ждали %q", step, got, tc.want)
				}
				var hosts []string
				for _, ep := range tg.GetInternalConfig().Endpoints {
					hosts = append(hosts, ep.Hostname)
				}
				slices.Sort(hosts)
				if got := strings.Join(hosts, " "); got != tc.want {
					t.Errorf("%s записи доменов %q, ждали %q", step, got, tc.want)
				}
			}
		})
	}
}

// Пути Telegram на имени уже отданы другому: отказ до записи. VLESS в выключенной
// записи никого не держит, но и вместе с Telegram не включается.
func TestUpdateTelegramConfig_DomainConflict(t *testing.T) {
	for name, tc := range map[string]struct {
		rule   cdndispatcher.CDNRouteRule
		prefix string
		reason string
	}{
		"своя цель Telegram":             {rule: cdndispatcher.CDNRouteRule{RouteTelegram: true, TelegramTarget: "http://127.0.0.1:9099", Enabled: true}, reason: "http://127.0.0.1:9099"},
		"цель — мультиплексор":           {rule: cdndispatcher.CDNRouteRule{RouteTelegram: true, TelegramTarget: "http://127.0.0.1:8085", Enabled: true}},
		"VLESS на пути Telegram":         {rule: cdndispatcher.CDNRouteRule{RouteXray: true, Enabled: true}, prefix: "/api/v1", reason: "/api/v1"},
		"VLESS на своём пути":            {rule: cdndispatcher.CDNRouteRule{RouteXray: true, Enabled: true}, prefix: "/cdn-bridge"},
		"выключенная запись":             {rule: cdndispatcher.CDNRouteRule{RouteXray: true, RouteTelegram: true, TelegramTarget: "http://127.0.0.1:8085"}, prefix: "/api/v1"},
		"выключенная со своей целью":     {rule: cdndispatcher.CDNRouteRule{TelegramTarget: "http://127.0.0.1:9099"}, reason: "http://127.0.0.1:9099"},
		"путь занят, но на другом имени": {rule: cdndispatcher.CDNRouteRule{Domain: "v.example.com", RouteXray: true, Enabled: true}, prefix: "/api"},
	} {
		t.Run(name, func(t *testing.T) {
			tc.rule.ID, tc.rule.Domain = "r", cmp.Or(tc.rule.Domain, "b.example.com")
			first := tgwebproxy.WebProxyEndpoint{Hostname: "a.example.com", Enabled: true}
			tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, PublicHostname: "a.example.com", Endpoints: []tgwebproxy.WebProxyEndpoint{first}}}
			disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009", TgTarget: "http://127.0.0.1:8085", XrayPathPrefix: tc.prefix, Routes: []cdndispatcher.CDNRouteRule{{Domain: "a.example.com", RouteTelegram: true, Enabled: true}, tc.rule}}}
			coord := New(t.TempDir(), &mockXray{}, disp, tg)

			updated := false
			err := coord.UpdateTelegramConfig(&tgwebproxy.Config{Endpoints: []tgwebproxy.WebProxyEndpoint{first, {Hostname: "b.example.com", Enabled: true}}}, 2222, func() error { updated = true; return nil })
			if tc.reason != "" {
				if !errors.Is(err, ErrDomainTaken) || !strings.Contains(err.Error(), "b.example.com") || !strings.Contains(err.Error(), tc.reason) {
					t.Errorf("отказ без причины: %v", err)
				}
				if updated || disp.GetConfig().Routes[1] != tc.rule {
					t.Errorf("после отказа записано: %v %+v", updated, disp.GetConfig().Routes)
				}
				return
			}
			if err != nil || !updated || tgRoutes(disp) != "a.example.com b.example.com" {
				t.Fatalf("ждали маршрут: %v, %+v", err, disp.GetConfig().Routes)
			}
			i := routeIndex(disp.GetConfig().Routes, "b.example.com")
			if r := disp.GetConfig().Routes[i]; !tc.rule.Enabled && r.RouteXray {
				t.Errorf("вместе с Telegram включилось чужое: %+v", r)
			}
		})
	}
}

// Отказ сервиса возвращает маршруты в памяти и на диске.
func TestUpdateTelegramConfig_DomainRoutesRollback(t *testing.T) {
	tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, PublicHostname: "a.example.com"}}
	disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009", TgTarget: "http://127.0.0.1:8085", Routes: []cdndispatcher.CDNRouteRule{{Domain: "a.example.com", RouteTelegram: true, Enabled: true}}}}
	coord := New(t.TempDir(), &mockXray{}, disp, tg)
	failed := errors.New("отказ")
	during := ""
	err := coord.UpdateTelegramConfig(&tgwebproxy.Config{PublicHostname: "b.example.com"}, 2222, func() error {
		during = tgRoutes(disp)
		return failed
	})
	if !errors.Is(err, failed) || during != "b.example.com" {
		t.Errorf("ошибка %v, маршруты при правке %q", err, during)
	}
	if got := tgRoutes(disp); got != "a.example.com" {
		t.Errorf("после отказа маршруты %q", got)
	}
	if data, err := os.ReadFile(coord.dispatcherConfigPath()); err != nil || strings.Contains(string(data), "b.example.com") {
		t.Errorf("на диске не возвращено: %v %s", err, data)
	}
}

// Мастер и правка топологии меняют порт мультиплексора тем же порядком: цель
// маршрута, указывавшая на прежний порт, едет следом.
func TestIngressTransactions_MoveRouteTargets(t *testing.T) {
	for name, run := range map[string]func(*Coordinator) error{
		"топология": func(c *Coordinator) error {
			topo := c.getCurrentTopology()
			topo.TgWebPort, topo.TgPort = 18500, 18500
			return c.Apply(context.Background(), topo)
		},
		"мастер": func(c *Coordinator) error {
			return c.ExecuteIngressTransaction(context.Background(), IngressTransactionParams{
				ServerKind: "tgwebproxy",
				Telegram:   &IngressTelegramCandidate{Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 18500, PublicHostname: "tg.example.com"},
			})
		},
	} {
		t.Run(name, func(t *testing.T) {
			disp := &mockDispatcher{running: true, cfg: cdndispatcher.Config{ListenAddr: ":9009", TgTarget: "http://127.0.0.1:8085", Routes: []cdndispatcher.CDNRouteRule{
				{ID: "r", Domain: "tg.example.com", RouteTelegram: true, Enabled: true, TelegramTarget: "http://127.0.0.1:8085"},
			}}}
			tg := &mockTgWebProxy{cfg: tgwebproxy.Config{Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, ListenPort: 8085, PublicHostname: "tg.example.com"}}
			if err := run(New(t.TempDir(), &mockXray{}, disp, tg)); err != nil {
				t.Fatal(err)
			}
			got := disp.GetConfig()
			if got.TgTarget != "http://127.0.0.1:18500" || len(got.Routes) != 1 || got.Routes[0].TelegramTarget != "http://127.0.0.1:18500" {
				t.Errorf("диспетчер: %s, маршруты %+v", got.TgTarget, got.Routes)
			}
		})
	}
}
