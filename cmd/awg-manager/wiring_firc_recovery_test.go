package main

import (
	"context"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/firc"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type fakeStartupRuntimeManager struct {
	ver string
}

func (f *fakeStartupRuntimeManager) Refresh(context.Context) error { return nil }

func (f *fakeStartupRuntimeManager) Install(context.Context, string) error {
	f.ver = "0.7.0-1"
	return nil
}

func (f *fakeStartupRuntimeManager) Remove(context.Context, string) error {
	f.ver = ""
	return nil
}

func (f *fakeStartupRuntimeManager) Version(context.Context, string) (string, error) {
	return f.ver, nil
}

func TestFircStartupRecoveryGate_BlocksOnCorruptPendingMigrationAndRespectsManualDisable(t *testing.T) {
	t.Run("unrecoverable_pending_package_operation_blocks_startup", func(t *testing.T) {
		root := t.TempDir()
		dataDir := filepath.Join(root, "opt/etc/awg-manager")
		if err := os.MkdirAll(dataDir, 0755); err != nil {
			t.Fatal(err)
		}
		settingsStore := storage.NewSettingsStore(dataDir)
		if err := settingsStore.Update(func(s *storage.Settings) error {
			s.SingboxRouter.RoutingEngine = "firc"
			return nil
		}); err != nil {
			t.Fatal(err)
		}
		loggingService := logging.NewService(settingsStore)
		t.Cleanup(loggingService.Stop)

		var started atomic.Int32
		fircOp := firc.NewOperator(firc.Options{
			ConfigDir:   filepath.Join(root, "opt/etc/firc"),
			FircdBinary: filepath.Join(root, "opt/sbin/fircd"),
			TunvlessBin: filepath.Join(root, "opt/sbin/tunvless"),
			InitScript:  filepath.Join(root, "opt/etc/init.d/S99firc"),
		})
		fircOp.SetLifecycleHooks(
			func(context.Context) error { started.Add(1); return nil },
			func(context.Context) error { return nil },
		)

		inst := firc.NewOnDemandInstaller("aarch64-3.10", firc.FircBinarySpec{
			Version:       "0.7.0-1",
			PackageURL:    "https://example.invalid/runtime.ipk",
			PackageSHA256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
			PackageSize:   1024,
		})
		inst.SetPackageLayout(firc.DefaultPackageLayout(root))
		inst.SetPackageManager(&fakeStartupRuntimeManager{})
		inst.SetRuntimeLocker(fircOp.LockRuntimeMutation)

		// Write a pending migrate_legacy operation: the action is no longer recognised and must fail closed.
		opJournalPath := filepath.Join(root, "opt/etc/awg-manager/firc-runtime-operation.json")
		if err := os.WriteFile(opJournalPath, []byte(`{"action":"migrate_legacy","pending":true}`), 0600); err != nil {
			t.Fatal(err)
		}

		a := &app{
			dataDir:        dataDir,
			settingsStore:  settingsStore,
			loggingService: loggingService,
			bootLog:        logging.NewScopedLogger(loggingService, logging.GroupSystem, logging.SubCleanup),
			fircOp:         fircOp,
			fircInstaller:  inst,
		}
		a.completeFircStartup()

		if started.Load() != 0 {
			t.Fatalf("expected FIRC auto-start to be blocked by pending unrecoverable package migration, got starts=%d", started.Load())
		}
	})

	t.Run("clean_startup_respects_manual_disable_marker", func(t *testing.T) {
		root := t.TempDir()
		dataDir := filepath.Join(root, "opt/etc/awg-manager")
		if err := os.MkdirAll(dataDir, 0755); err != nil {
			t.Fatal(err)
		}
		settingsStore := storage.NewSettingsStore(dataDir)
		if err := settingsStore.Update(func(s *storage.Settings) error {
			s.SingboxRouter.RoutingEngine = "firc"
			return nil
		}); err != nil {
			t.Fatal(err)
		}
		loggingService := logging.NewService(settingsStore)
		t.Cleanup(loggingService.Stop)

		var started atomic.Int32
		fircOp := firc.NewOperator(firc.Options{
			ConfigDir:   filepath.Join(root, "opt/etc/firc"),
			FircdBinary: filepath.Join(root, "opt/sbin/fircd"),
			TunvlessBin: filepath.Join(root, "opt/sbin/tunvless"),
			InitScript:  filepath.Join(root, "opt/etc/init.d/S99firc"),
		})
		fircOp.SetLifecycleHooks(
			func(context.Context) error { started.Add(1); return nil },
			func(context.Context) error { return nil },
		)
		if err := fircOp.StopByUser(context.Background()); err != nil {
			t.Fatal(err)
		}

		inst := firc.NewOnDemandInstaller("aarch64-3.10", firc.FircBinarySpec{})
		inst.SetPackageLayout(firc.DefaultPackageLayout(root))
		inst.SetPackageManager(&fakeStartupRuntimeManager{})
		inst.SetRuntimeLocker(fircOp.LockRuntimeMutation)

		a := &app{
			dataDir:        dataDir,
			settingsStore:  settingsStore,
			loggingService: loggingService,
			bootLog:        logging.NewScopedLogger(loggingService, logging.GroupSystem, logging.SubCleanup),
			fircOp:         fircOp,
			fircInstaller:  inst,
		}
		a.completeFircStartup()

		if started.Load() != 0 {
			t.Fatalf("expected manually disabled FIRC not to auto-start on boot, got starts=%d", started.Load())
		}
	})
}
