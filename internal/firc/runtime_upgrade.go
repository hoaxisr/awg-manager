package firc

import (
	"context"
	"errors"
	"fmt"
	"os"
	"time"
)

// StartUpgrade reserves an asynchronous upgrade of awg-firc-runtime
// and runs it under the runtime mutation lock so active engines safely restart.
func (i *OnDemandInstaller) StartUpgrade(op *Operator) error {
	if err := i.reserve("upgrade"); err != nil {
		return err
	}
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
		defer cancel()
		i.prewarmIPK(ctx)
		i.runWithRuntimeLock(op, func() {
			i.finish(i.upgradeRuntimeLocked(ctx, op))
		})
	}()
	return nil
}

// Upgrade synchronously upgrades awg-firc-runtime to the configured release spec,
// downloading and verifying the new package before stopping an active daemon.
func (i *OnDemandInstaller) Upgrade(ctx context.Context, op *Operator) error {
	if err := i.reserve("upgrade"); err != nil {
		return err
	}
	i.prewarmIPK(ctx)
	var err error
	i.runWithRuntimeLock(op, func() {
		err = i.upgradeRuntimeLocked(ctx, op)
	})
	i.finish(err)
	return err
}

func (i *OnDemandInstaller) runWithRuntimeLock(op *Operator, fn func()) {
	if i.lockRuntime != nil {
		unlock := i.lockRuntime()
		defer unlock()
	} else if op != nil {
		unlock := op.LockRuntimeMutation()
		defer unlock()
	}
	fn()
}

func (i *OnDemandInstaller) waitRuntimeStopped(ctx context.Context, op *Operator, timeout time.Duration) error {
	deadline := time.Now().Add(timeout)
	for {
		if !i.isCurrentlyRunning(ctx, op) && !i.isTunvlessCurrentlyRunning(ctx) {
			return nil
		}
		if time.Now().After(deadline) {
			return errors.New("AWGM Route or tunvless remained running after stop")
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(100 * time.Millisecond):
		}
	}
}

func (i *OnDemandInstaller) upgradeRuntimeLocked(ctx context.Context, op *Operator) (result error) {
	defer i.cleanRuntimeCache()
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := i.checkNotForeign(); err != nil {
		return err
	}
	if i.packages == nil {
		return errors.New("firc: runtime package manager unavailable")
	}
	if checker, ok := i.packages.(interface{ CheckEnvironment() error }); ok {
		if err := checker.CheckEnvironment(); err != nil {
			return err
		}
	}
	priorOp, journalErr := i.readOperation()
	if journalErr != nil || priorOp.Pending {
		return ErrUpgradeRequiresRepair
	}
	if op != nil && op.IsRecoveryRequired() {
		return ErrUpgradeRequiresRepair
	}
	if i.checkDependenciesFn != nil {
		if _, depErr := i.checkDependenciesFn(ctx); depErr != nil {
			return fmt.Errorf("dependency check: %w", depErr)
		}
	}

	spec := i.spec
	if !spec.IsAvailable() {
		return ErrReleaseUnavailable
	}

	previousVersion, verErr := i.packages.Version(ctx, RuntimePackageName)
	if verErr != nil {
		return fmt.Errorf("%w: %v", ErrUpgradeRequiresRepair, verErr)
	}
	if previousVersion == "" {
		return ErrRuntimeNotInstalled
	}
	if previousVersion == spec.Version {
		return ErrAlreadyUpToDate
	}
	if i.isRuntimeMissingOrBroken(ctx, op) {
		return ErrUpgradeRequiresRepair
	}

	currentlyRunning := i.isCurrentlyRunning(ctx, op)
	tunRunning := i.isTunvlessCurrentlyRunning(ctx)
	wasRunning := currentlyRunning || tunRunning
	if wasRunning && op == nil {
		if currentlyRunning {
			return ErrFircRunning
		}
		return ErrTunvlessRunning
	}

	var wasDisabled bool
	if op != nil {
		wasDisabled = op.ManuallyDisabled()
	} else {
		_, statErr := os.Lstat(i.rootPath("/opt/etc/firc/.awgm-disabled"))
		wasDisabled = !os.IsNotExist(statErr)
	}

	i.setProgress(0.1)
	ipk, err := i.prepareVerifiedRuntimeIPK(ctx, spec)
	if err != nil {
		return err
	}
	i.setProgress(0.35)

	stopped := false
	mutated := false
	verified := false
	defer func() {
		// Пакет не тронут — возвращаем демон, который сами остановили.
		if result != nil && !mutated && stopped && !wasDisabled {
			restartCtx, cancel := context.WithTimeout(context.Background(), time.Minute)
			defer cancel()
			if err := op.startRuntime(restartCtx); err != nil {
				result = errors.Join(result, fmt.Errorf("restart AWGM Route after cancelled upgrade: %w", err))
			}
		}
		// Незавершённой операция остаётся, только если пакет мог встать не целиком.
		j := runtimeOperation{Action: "upgrade", Pending: mutated && !verified}
		if result != nil {
			j.Error = result.Error()
		}
		if err := i.saveOperation(j); err != nil {
			result = errors.Join(result, fmt.Errorf("persist runtime upgrade journal: %w", err))
		}
	}()

	// До остановки рантайма, чтобы не удлинять простой; провал не отменяет
	// обновление (F933).
	refreshErr := i.packages.Refresh(ctx)
	// Загрузка шла минутами: за это время могли поставить сторонний firc.
	if err := i.checkNotForeign(); err != nil {
		return err
	}
	if wasRunning {
		i.setProgress(0.45)
		stopped = true
		if err := op.stopRuntime(ctx); err != nil {
			return fmt.Errorf("stop active AWGM Route before runtime upgrade: %w", err)
		}
		if err := i.waitRuntimeStopped(ctx, op, 10*time.Second); err != nil {
			return err
		}
	}

	// Pending — только перед opkg: прерывание раньше пакет не трогает.
	if err := i.saveOperation(runtimeOperation{Action: "upgrade", Pending: true}); err != nil {
		return err
	}
	mutated = true
	i.setProgress(0.6)
	if err := i.packages.Install(ctx, ipk); err != nil {
		return fmt.Errorf("opkg upgrade failed: %w", errors.Join(err, refreshErr))
	}

	i.setProgress(0.75)
	version, err := i.packages.Version(ctx, RuntimePackageName)
	if err != nil {
		return err
	}
	if version != spec.Version {
		return fmt.Errorf("upgraded runtime version %q, expected %q", version, spec.Version)
	}
	if err := verifyInstalledRuntime(ipk, i.arch, spec.Version, i.layout); err != nil {
		return fmt.Errorf("%w: %v", ErrLayoutIncomplete, err)
	}
	verified = true

	i.setProgress(0.88)
	if wasRunning && !wasDisabled && op != nil {
		if err := op.startRuntime(ctx); err != nil {
			return fmt.Errorf("restart AWGM Route after runtime upgrade: %w", err)
		}
		if !i.isCurrentlyRunning(ctx, op) {
			return errors.New("AWGM Route did not become ready after runtime upgrade")
		}
	}

	return nil
}
