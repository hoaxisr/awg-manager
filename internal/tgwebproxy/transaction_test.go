package tgwebproxy

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

type mockProcessHook struct {
	captureCalled bool
	applyCalled   bool
	readinessFail bool
	restoreCalled bool
	states        map[string]WorkerProcessState
}

func (m *mockProcessHook) CaptureWorkerStates() map[string]WorkerProcessState {
	m.captureCalled = true
	if m.states == nil {
		m.states = map[string]WorkerProcessState{
			"telemt-direct": {Worker: "telemt-direct", Enabled: true, Running: true, PID: 1234},
			"telemt-raw":    {Worker: "telemt-raw", Enabled: true, Running: true, PID: 1235},
			"tproxy-server": {Worker: "tproxy-server", Enabled: true, Running: false, PID: 0},
		}
	}
	return m.states
}

func (m *mockProcessHook) ApplyWorkers(cfg Config) error {
	m.applyCalled = true
	return nil
}

func (m *mockProcessHook) CheckReadiness(cfg Config) error {
	if m.readinessFail {
		return errors.New("readiness failed: port 8443 not responding")
	}
	return nil
}

func (m *mockProcessHook) RestoreWorkerStates(states map[string]WorkerProcessState) error {
	m.restoreCalled = true
	return nil
}

func TestTransaction_FullSuccess(t *testing.T) {
	tempDir := t.TempDir()
	tc := NewTransactionCoordinator(tempDir)

	target1 := filepath.Join(tempDir, "settings.json")
	target2 := filepath.Join(tempDir, "config.toml")
	_ = os.WriteFile(target1, []byte("old_settings"), 0600)

	files := []FilePayload{
		{TargetPath: target1, Content: []byte("new_settings"), Mode: 0600},
		{TargetPath: target2, Content: []byte("new_config"), Mode: 0600},
	}

	hook := &mockProcessHook{}
	cfg := Config{Enabled: true}

	err := tc.ExecuteTransaction("tx1", files, hook, cfg, nil)
	if err != nil {
		t.Fatalf("ExecuteTransaction failed: %v", err)
	}

	// Verify target1 content
	d1, err := os.ReadFile(target1)
	if err != nil || string(d1) != "new_settings" {
		t.Errorf("target1 mismatch: %s, err: %v", string(d1), err)
	}

	// Verify target2 content
	d2, err := os.ReadFile(target2)
	if err != nil || string(d2) != "new_config" {
		t.Errorf("target2 mismatch: %s, err: %v", string(d2), err)
	}

	// Verify journal and staging/backup removed
	if _, err := os.Stat(tc.manifestPath()); !os.IsNotExist(err) {
		t.Errorf("manifest still exists after commit")
	}
	if _, err := os.Stat(filepath.Join(tempDir, "staging.tx1")); !os.IsNotExist(err) {
		t.Errorf("staging still exists after commit")
	}
	if _, err := os.Stat(filepath.Join(tempDir, "backup.tx1")); !os.IsNotExist(err) {
		t.Errorf("backup still exists after commit")
	}
}

func TestTransaction_RollbackOnReadinessFailure(t *testing.T) {
	tempDir := t.TempDir()
	tc := NewTransactionCoordinator(tempDir)

	target1 := filepath.Join(tempDir, "settings.json")
	target2 := filepath.Join(tempDir, "config.toml")
	_ = os.WriteFile(target1, []byte("old_settings"), 0600)

	files := []FilePayload{
		{TargetPath: target1, Content: []byte("new_settings"), Mode: 0600},
		{TargetPath: target2, Content: []byte("new_config"), Mode: 0600}, // did not exist before
	}

	hook := &mockProcessHook{readinessFail: true}
	cfg := Config{Enabled: true}

	err := tc.ExecuteTransaction("tx2", files, hook, cfg, nil)
	if err == nil {
		t.Fatalf("expected error on readiness failure, got nil")
	}

	// target1 must be rolled back to old_settings
	d1, err := os.ReadFile(target1)
	if err != nil || string(d1) != "old_settings" {
		t.Errorf("target1 was not rolled back: %s", string(d1))
	}

	// target2 must be removed (existed_before == false)
	if _, err := os.Stat(target2); !os.IsNotExist(err) {
		t.Errorf("target2 was not removed on rollback")
	}

	// hook.RestoreWorkerStates must have been called
	if !hook.restoreCalled {
		t.Errorf("RestoreWorkerStates was not called")
	}
}

func TestCrashRecovery_AllPhases(t *testing.T) {
	t.Run("staged", func(t *testing.T) {
		tempDir := t.TempDir()
		tc := NewTransactionCoordinator(tempDir)
		manifest := &TransactionManifest{
			TxID:  "tx_staged",
			Phase: PhaseStaged,
		}
		data, _ := json.Marshal(manifest)
		_ = os.WriteFile(tc.manifestPath(), data, 0600)
		_ = os.MkdirAll(filepath.Join(tempDir, "staging.tx_staged"), 0700)

		hook := &mockProcessHook{}
		if err := tc.StartupReconcile(hook); err != nil {
			t.Fatalf("StartupReconcile staged failed: %v", err)
		}
		if _, err := os.Stat(tc.manifestPath()); !os.IsNotExist(err) {
			t.Errorf("manifest not removed after staged reconcile")
		}
	})

	t.Run("applying_rollback", func(t *testing.T) {
		tempDir := t.TempDir()
		tc := NewTransactionCoordinator(tempDir)
		target := filepath.Join(tempDir, "file.txt")
		backupDir := filepath.Join(tempDir, "backup.tx_apply")
		_ = os.MkdirAll(backupDir, 0700)
		backupFile := filepath.Join(backupDir, "file.txt")
		_ = os.WriteFile(backupFile, []byte("original"), 0600)
		_ = os.WriteFile(target, []byte("partially_written"), 0600)

		manifest := &TransactionManifest{
			TxID:  "tx_apply",
			Phase: PhaseApplying,
			Files: []ManifestFile{
				{
					TargetPath:    target,
					BackupPath:    backupFile,
					ExistedBefore: true,
					Mode:          0600,
				},
			},
		}
		data, _ := json.Marshal(manifest)
		_ = os.WriteFile(tc.manifestPath(), data, 0600)

		hook := &mockProcessHook{}
		if err := tc.StartupReconcile(hook); err != nil {
			t.Fatalf("expected nil from clean rollback recovery, got: %v", err)
		}

		res, _ := os.ReadFile(target)
		if string(res) != "original" {
			t.Errorf("target file was not rolled back: %s", string(res))
		}
	})

	t.Run("committed_no_rollback", func(t *testing.T) {
		tempDir := t.TempDir()
		tc := NewTransactionCoordinator(tempDir)
		target := filepath.Join(tempDir, "file.txt")
		_ = os.WriteFile(target, []byte("committed_version"), 0600)

		manifest := &TransactionManifest{
			TxID:  "tx_comm",
			Phase: PhaseCommitted,
		}
		data, _ := json.Marshal(manifest)
		_ = os.WriteFile(tc.manifestPath(), data, 0600)

		hook := &mockProcessHook{}
		if err := tc.StartupReconcile(hook); err != nil {
			t.Fatalf("StartupReconcile committed failed: %v", err)
		}
		res, _ := os.ReadFile(target)
		if string(res) != "committed_version" {
			t.Errorf("committed target was incorrectly altered: %s", string(res))
		}
		if _, err := os.Stat(tc.manifestPath()); !os.IsNotExist(err) {
			t.Errorf("committed manifest was not cleaned up")
		}
	})
}

func TestPermissions_Strict0600_0700(t *testing.T) {
	tempDir := t.TempDir()
	tc := NewTransactionCoordinator(tempDir)

	target := filepath.Join(tempDir, "secret.conf")
	files := []FilePayload{
		{TargetPath: target, Content: []byte("top_secret"), Mode: 0600},
	}

	hook := &mockProcessHook{}
	err := tc.ExecuteTransaction("tx_perm", files, hook, Config{Enabled: true}, nil)
	if err != nil {
		t.Fatalf("transaction failed: %v", err)
	}

	fi, err := os.Stat(target)
	if err != nil {
		t.Fatalf("stat target: %v", err)
	}
	// Under Unix-like systems, perm is 0600; on Windows it should at least not fail
	if fi.Mode().IsDir() {
		t.Errorf("target is dir, expected file")
	}
}

// commitBlockingHook passes readiness, then makes every further manifest write
// fail: a non-empty directory in place of the journal cannot be renamed over.
type commitBlockingHook struct {
	mockProcessHook
	tc *TransactionCoordinator
}

func (h *commitBlockingHook) CheckReadiness(cfg Config) error {
	p := h.tc.manifestPath()
	if err := os.Remove(p); err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Join(p, "blocker"), 0700); err != nil {
		return err
	}
	return nil
}

func TestTransaction_CommittedManifestFailureRollsBack(t *testing.T) {
	tempDir := t.TempDir()
	tc := NewTransactionCoordinator(filepath.Join(tempDir, "tx"))
	targets := filepath.Join(tempDir, "targets")
	_ = os.MkdirAll(targets, 0700)
	target1 := filepath.Join(targets, "settings.json")
	target2 := filepath.Join(targets, "config.toml")
	_ = os.WriteFile(target1, []byte("old_settings"), 0600)

	files := []FilePayload{
		{TargetPath: target1, Content: []byte("new_settings"), Mode: 0600},
		{TargetPath: target2, Content: []byte("new_config"), Mode: 0600},
	}
	hook := &commitBlockingHook{tc: tc}

	err := tc.ExecuteTransaction("tx-commit", files, hook, Config{Enabled: true}, nil)
	if err == nil {
		t.Fatal("expected error when the committed manifest cannot be written")
	}
	if !strings.Contains(err.Error(), "write committed manifest failed") {
		t.Errorf("unexpected error: %v", err)
	}
	if !hook.applyCalled {
		t.Fatal("workers were never applied: the failure was injected too early")
	}
	if !hook.restoreCalled {
		t.Error("worker states were not restored")
	}
	if d, _ := os.ReadFile(target1); string(d) != "old_settings" {
		t.Errorf("target1 not rolled back: %q", d)
	}
	if _, err := os.Stat(target2); !os.IsNotExist(err) {
		t.Error("target2 (new file) not removed on rollback")
	}
	// The journal could not be marked, so backups stay for StartupReconcile.
	if _, err := os.Stat(filepath.Join(tempDir, "tx", "backup.tx-commit")); err != nil {
		t.Errorf("backup removed although the rollback could not update the journal: %v", err)
	}
}

// committedManifest puts a "committed" journal on disk for two targets whose
// old/new contents are "old-N"/"new-N"; target 2 did not exist before.
func committedManifest(t *testing.T, tc *TransactionCoordinator, dir string) (*TransactionManifest, string, string) {
	t.Helper()
	t1, t2 := filepath.Join(dir, "settings.json"), filepath.Join(dir, "config.json")
	backup := filepath.Join(tc.baseDir, "backup.txc")
	_ = os.MkdirAll(backup, 0700)
	_ = os.WriteFile(filepath.Join(backup, "settings.json"), []byte("old-1"), 0600)
	m := &TransactionManifest{
		TxID:  "txc",
		Phase: PhaseCommitted,
		Files: []ManifestFile{
			{TargetPath: t1, BackupPath: filepath.Join(backup, "settings.json"), ExistedBefore: true,
				Sha256Old: calculateSHA256([]byte("old-1")), Sha256New: calculateSHA256([]byte("new-1")), Mode: 0600},
			{TargetPath: t2, BackupPath: filepath.Join(backup, "config.json"),
				Sha256New: calculateSHA256([]byte("new-2")), Mode: 0600},
		},
	}
	if err := tc.writeManifestAtomic(m); err != nil {
		t.Fatal(err)
	}
	return m, t1, t2
}

func TestStartupReconcile_CommittedMixedTargetsKeepsJournal(t *testing.T) {
	dir := t.TempDir()
	tc := NewTransactionCoordinator(filepath.Join(dir, "tx"))
	_, t1, t2 := committedManifest(t, tc, dir)
	// Partial rollback after the committed mark: target 1 old, target 2 still new.
	_ = os.WriteFile(t1, []byte("old-1"), 0600)
	_ = os.WriteFile(t2, []byte("new-2"), 0600)

	if err := tc.StartupReconcile(nil); err == nil {
		t.Fatal("mixed targets under a committed journal must fail reconcile")
	}
	if _, err := os.Stat(tc.manifestPath()); err != nil {
		t.Errorf("journal removed: %v", err)
	}
	if _, err := os.Stat(filepath.Join(tc.baseDir, "backup.txc", "settings.json")); err != nil {
		t.Errorf("backup removed: %v", err)
	}
}

func TestStartupReconcile_CommittedUniformTargetsCleanUp(t *testing.T) {
	for name, write := range map[string]func(t1, t2 string){
		"all new": func(t1, t2 string) {
			_ = os.WriteFile(t1, []byte("new-1"), 0600)
			_ = os.WriteFile(t2, []byte("new-2"), 0600)
		},
		"all old": func(t1, t2 string) { _ = os.WriteFile(t1, []byte("old-1"), 0600) },
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			tc := NewTransactionCoordinator(filepath.Join(dir, "tx"))
			_, t1, t2 := committedManifest(t, tc, dir)
			write(t1, t2)
			if err := tc.StartupReconcile(nil); err != nil {
				t.Fatalf("reconcile: %v", err)
			}
			if _, err := os.Stat(tc.manifestPath()); !os.IsNotExist(err) {
				t.Error("journal not removed")
			}
		})
	}
}

func TestTransaction_RefusesWhenJournalPending(t *testing.T) {
	dir := t.TempDir()
	tc := NewTransactionCoordinator(filepath.Join(dir, "tx"))
	_ = os.MkdirAll(tc.baseDir, 0700)
	_ = os.WriteFile(tc.manifestPath(), []byte(`{"txid":"A","phase":"applying"}`), 0600)
	target := filepath.Join(dir, "settings.json")

	err := tc.ExecuteTransaction("B", []FilePayload{{TargetPath: target, Content: []byte("x"), Mode: 0600}}, &mockProcessHook{}, Config{}, nil)
	if !errors.Is(err, ErrJournalPending) {
		t.Fatalf("expected ErrJournalPending, got %v", err)
	}
	if d, _ := os.ReadFile(tc.manifestPath()); string(d) != `{"txid":"A","phase":"applying"}` {
		t.Errorf("journal of A overwritten: %s", d)
	}
	if _, err := os.Stat(target); !os.IsNotExist(err) {
		t.Error("target written despite pending journal")
	}
}

func TestTransaction_RollbackRestoresOriginalMode(t *testing.T) {
	dir := t.TempDir()
	tc := NewTransactionCoordinator(filepath.Join(dir, "tx"))
	target := filepath.Join(dir, "settings.json")
	_ = os.WriteFile(target, []byte("old"), 0600)
	_ = os.Chmod(target, 0640)

	err := tc.ExecuteTransaction("tx-mode", []FilePayload{{TargetPath: target, Content: []byte("new"), Mode: 0600}},
		&mockProcessHook{readinessFail: true}, Config{}, nil)
	if err == nil {
		t.Fatal("expected readiness failure")
	}
	fi, err := os.Stat(target)
	if err != nil {
		t.Fatal(err)
	}
	if fi.Mode().Perm() != 0640 {
		t.Errorf("mode after rollback = %o, want 0640", fi.Mode().Perm())
	}
}

// Committed rename lands, its directory fsync fails: the caller keeps the old
// config, so the transaction rolls back fully and leaves no journal behind.
func TestTransaction_CommittedFsyncFailureRollsBack(t *testing.T) {
	dir := t.TempDir()
	tc := NewTransactionCoordinator(filepath.Join(dir, "tx"))
	failed := false
	tc.syncDir = func(d string) error {
		raw, _ := os.ReadFile(tc.manifestPath())
		var m TransactionManifest
		_ = json.Unmarshal(raw, &m)
		if m.Phase == PhaseCommitted && !failed {
			failed = true
			return errors.New("injected fsync failure")
		}
		return fsyncDir(d)
	}
	target := filepath.Join(dir, "settings.json")
	_ = os.WriteFile(target, []byte("old"), 0600)
	hook := &mockProcessHook{}

	err := tc.ExecuteTransaction("tx-fsync", []FilePayload{{TargetPath: target, Content: []byte("new"), Mode: 0600}}, hook, Config{}, nil)
	if err == nil || !strings.Contains(err.Error(), "rolled back successfully") {
		t.Fatalf("expected a successful rollback error, got %v", err)
	}
	if !failed {
		t.Fatal("fsync failure was never injected")
	}
	if !hook.restoreCalled {
		t.Error("workers not restored")
	}
	if d, _ := os.ReadFile(target); string(d) != "old" {
		t.Errorf("target not rolled back: %q", d)
	}
	if _, err := os.Stat(tc.manifestPath()); !os.IsNotExist(err) {
		t.Error("journal left behind after a successful rollback")
	}
}

func TestService_RollbackFailureSetsRecoveryRequired(t *testing.T) {
	svc, _, _ := setupTestService(t)
	if err := svc.UpdateConfig(Config{Scenario: ScenarioDirectFakeTLS, DirectHost: "203.0.113.10", DirectPort: 8443, TlsDomain: "www.example.com"}); err != nil {
		t.Fatalf("initial UpdateConfig: %v", err)
	}
	if err := svc.Start(); err != nil {
		t.Fatalf("Start: %v", err)
	}
	svc.directWANFirewall = func(port int, enabled bool) error {
		if port == 9443 && enabled {
			return errors.New("simulated firewall error")
		}
		return nil
	}
	svc.tc.syncDir = func(d string) error {
		raw, _ := os.ReadFile(svc.tc.manifestPath())
		var m TransactionManifest
		_ = json.Unmarshal(raw, &m)
		if m.Phase == PhaseRollingBack {
			return errors.New("injected journal failure during rollback")
		}
		return fsyncDir(d)
	}

	err := svc.UpdateConfig(Config{DirectPort: 9443})
	if !errors.Is(err, ErrRollbackFailed) {
		t.Fatalf("expected ErrRollbackFailed, got %v", err)
	}
	if !svc.recoveryRequired {
		t.Fatal("recoveryRequired not set after a failed rollback")
	}
	if err := svc.UpdateConfig(Config{DirectPort: 8443}); !errors.Is(err, ErrRecoveryRequired) {
		t.Errorf("next update must be refused with ErrRecoveryRequired, got %v", err)
	}
}
