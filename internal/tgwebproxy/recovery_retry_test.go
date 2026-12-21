package tgwebproxy

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

// recoveryFixture: работающий прокси с пользователем; снимок пользователей и
// секрета — чтобы убедиться, что выход из восстановления их не теряет.
func recoveryFixture(t *testing.T) (*Service, Config) {
	t.Helper()
	svc, cfg, _ := recoveryFixtureEngines(t)
	return svc, cfg
}

func recoveryFixtureEngines(t *testing.T) (*Service, Config, *fakeEngines) {
	t.Helper()
	svc, _, engines := setupTestService(t)
	t.Cleanup(func() { _ = svc.Close() })
	if err := svc.UpdateConfig(Config{Scenario: ScenarioDirectFakeTLS, DirectHost: "203.0.113.10", DirectPort: 8443, TlsDomain: "www.example.com"}); err != nil {
		t.Fatalf("initial UpdateConfig: %v", err)
	}
	if err := svc.Start(); err != nil {
		t.Fatalf("Start: %v", err)
	}
	if err := svc.CreateUser("alice"); err != nil {
		t.Fatalf("CreateUser: %v", err)
	}
	return svc, svc.GetInternalConfig(), engines
}

func journalPhase(tc *TransactionCoordinator) string {
	raw, _ := os.ReadFile(tc.manifestPath())
	var m TransactionManifest
	_ = json.Unmarshal(raw, &m)
	return m.Phase
}

// expectRetryClears: «Повторить восстановление» снимает флаг, не трогая
// пользователей и секреты, и правки снова проходят.
func expectRetryClears(t *testing.T, svc *Service, want Config) {
	t.Helper()
	if !svc.GetStatus().RecoveryRequired {
		t.Fatal("precondition: service is not in recovery")
	}
	if err := svc.RetryRecovery(); err != nil {
		t.Fatalf("RetryRecovery: %v", err)
	}
	if svc.GetStatus().RecoveryRequired {
		t.Fatal("recovery not cleared")
	}
	got := svc.GetInternalConfig()
	if !reflect.DeepEqual(got.Users, want.Users) || got.Secret != want.Secret || got.DirectPort != want.DirectPort {
		t.Fatalf("config changed by recovery:\n got %+v\nwant %+v", got, want)
	}
	if _, err := os.Stat(svc.tc.manifestPath()); !os.IsNotExist(err) {
		t.Errorf("journal left after recovery: %v", err)
	}
	if err := svc.UpdateConfig(Config{TlsDomain: "www.example.org"}); err != nil {
		t.Fatalf("update after recovery: %v", err)
	}
}

// Отметки журнала не пишутся до изменения любого целевого файла.
func TestRetryRecovery_MarksFailBeforeFileChange(t *testing.T) {
	svc, before := recoveryFixture(t)
	faulty := true
	svc.tc.syncDir = func(d string) error {
		if p := journalPhase(svc.tc); faulty && (p == PhaseApplying || p == PhaseRollingBack) {
			return errors.New("injected journal mark failure")
		}
		return fsyncDir(d)
	}
	settingsBefore, _ := os.ReadFile(svc.cfgPath())

	if err := svc.UpdateConfig(Config{TlsDomain: "www.example.net"}); !errors.Is(err, ErrRollbackFailed) {
		t.Fatalf("expected ErrRollbackFailed, got %v", err)
	}
	if after, _ := os.ReadFile(svc.cfgPath()); string(after) != string(settingsBefore) {
		t.Fatal("settings file changed")
	}
	faulty = false
	expectRetryClears(t, svc, before)
}

// Коммит прошёл, журнал не удалился: следующая правка сама убирает
// согласованный журнал, а не уводит сервис в восстановление.
func TestCommittedJournalUnlinkFailure_NextOpReconciles(t *testing.T) {
	svc, _ := recoveryFixture(t)
	failOnce := true
	svc.tc.removeJournal = func(p string) error {
		if failOnce {
			failOnce = false
			return errors.New("injected unlink failure")
		}
		return os.Remove(p)
	}
	if err := svc.UpdateConfig(Config{TlsDomain: "www.example.net"}); err != nil {
		t.Fatalf("commit must succeed: %v", err)
	}
	if journalPhase(svc.tc) != PhaseCommitted {
		t.Fatal("precondition: committed journal not left on disk")
	}
	if err := svc.UpdateConfig(Config{TlsDomain: "www.example.org"}); err != nil {
		t.Fatalf("next update: %v", err)
	}
	if svc.GetStatus().RecoveryRequired {
		t.Fatal("service went into recovery")
	}
}

// Тот же журнал, но сервис уже в восстановлении (поднят до правки): повтор
// сверки снимает его.
func TestRetryRecovery_CommittedJournalLeft(t *testing.T) {
	svc, _ := recoveryFixture(t)
	svc.tc.removeJournal = func(p string) error { return errors.New("injected unlink failure") }
	if err := svc.UpdateConfig(Config{TlsDomain: "www.example.net"}); err != nil {
		t.Fatalf("commit must succeed: %v", err)
	}
	want := svc.GetInternalConfig()
	svc.mu.Lock()
	svc.recoveryRequired = true
	svc.lastStartupError = "transaction failed: " + ErrJournalPending.Error()
	svc.mu.Unlock()
	svc.tc.removeJournal = nil
	expectRetryClears(t, svc, want)
}

// Файлы и воркеры восстановлены, не удалась только уборка журнала.
func TestRetryRecovery_RestoreOkCleanupFails(t *testing.T) {
	svc, before := recoveryFixture(t)
	svc.directWANFirewall = func(port int, enabled bool) error {
		if port == 9443 && enabled {
			return errors.New("simulated firewall error")
		}
		return nil
	}
	svc.tc.removeJournal = func(p string) error {
		if journalPhase(svc.tc) == PhaseRollingBack {
			return errors.New("injected cleanup failure")
		}
		return os.Remove(p)
	}
	if err := svc.UpdateConfig(Config{DirectPort: 9443}); !errors.Is(err, ErrRollbackFailed) {
		t.Fatalf("expected ErrRollbackFailed, got %v", err)
	}
	svc.tc.removeJournal = nil
	expectRetryClears(t, svc, before)
}

// Сверка не помогла (журнал без бэкапа): восстановление остаётся с причиной.
func TestRetryRecovery_FailureKeepsRecovery(t *testing.T) {
	svc, _ := recoveryFixture(t)
	if err := os.WriteFile(svc.tc.manifestPath(), []byte(`{"txid":"A","phase":"applying","files":[{"target_path":"/nonexistent/x","backup_path":"/nonexistent/b","existed_before":true}]}`), 0600); err != nil {
		t.Fatal(err)
	}
	svc.mu.Lock()
	svc.recoveryRequired = true
	svc.mu.Unlock()
	err := svc.RetryRecovery()
	if !errors.Is(err, ErrRecoveryRequired) {
		t.Fatalf("expected ErrRecoveryRequired, got %v", err)
	}
	st := svc.GetStatus()
	if !st.RecoveryRequired || st.LastStartupError == "" {
		t.Fatalf("recovery must stay with a reason: %+v", st)
	}
}

// Сверка при повторе не помогла (журнал испорчен или откатить нечем):
// восстановление остаётся, работающие воркеры не гасятся (ruling T7).
func TestRetryRecovery_FailureKeepsWorkersRunning(t *testing.T) {
	for name, journal := range map[string]string{
		"corrupt":        `{`,
		"missing backup": `{"txid":"A","phase":"applying","files":[{"target_path":"/nonexistent/x","backup_path":"/nonexistent/b","existed_before":true}]}`,
	} {
		t.Run(name, func(t *testing.T) {
			svc, _, engines := recoveryFixtureEngines(t)
			if !engines.direct {
				t.Fatal("precondition: MTProto worker not running")
			}
			if err := os.WriteFile(svc.tc.manifestPath(), []byte(journal), 0600); err != nil {
				t.Fatal(err)
			}
			svc.mu.Lock()
			svc.recoveryRequired = true
			svc.mu.Unlock()
			if err := svc.RetryRecovery(); !errors.Is(err, ErrRecoveryRequired) {
				t.Fatalf("expected ErrRecoveryRequired, got %v", err)
			}
			if !engines.IsDirect() {
				t.Fatalf("running worker stopped by failed retry: %v", engines.log())
			}
		})
	}
}

// Сброс после восстановления, пришедшего со старта: фоновая проверка
// апстримов запускается, как при обычном старте.
func TestFactoryReset_AfterStartupRecoveryStartsHealthWorker(t *testing.T) {
	dir := t.TempDir()
	if err := os.MkdirAll(filepath.Join(dir, "tproxy"), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "tproxy", "transaction.json"), []byte(`{`), 0600); err != nil {
		t.Fatal(err)
	}
	svc := New(dir, nil)
	t.Cleanup(func() { _ = svc.Close() })
	svc.SetRuntimeDCProbeForTest(func(string) bool { return true })
	if !svc.GetStatus().RecoveryRequired {
		t.Fatal("precondition: not in startup recovery")
	}
	if err := svc.FactoryReset(context.Background()); err != nil {
		t.Fatalf("FactoryReset: %v", err)
	}
	svc.mu.Lock()
	started := svc.healthStarted
	svc.mu.Unlock()
	if !started {
		t.Fatal("background upstream check not started after reset")
	}
}

func (f *fakeEngines) IsDirect() bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.direct
}
