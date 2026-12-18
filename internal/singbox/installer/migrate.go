package installer

import (
	"context"
	"encoding/hex"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"os"
	"os/exec"
	"strings"
	"time"
)

// opkgTimeout bounds the opkg calls below: they may run with a background
// context during boot migration, and a wedged opkg (stale lock, hung wget
// child holding our pipe) must not hang the migration forever.
const opkgTimeout = 2 * time.Minute

// Lifecycle is what the installer needs from the running sing-box
// daemon to perform a migration. *singbox.Operator satisfies this via
// a thin adapter in main.go (avoids a circular import here).
type Lifecycle interface {
	Stop(ctx context.Context) error
	Start(ctx context.Context) error
}

// defaultOpkgListInstalled invokes `opkg list-installed`. Overridable
// via Installer.opkgListInstalled for tests.
var defaultOpkgListInstalled = func(ctx context.Context) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, opkgTimeout)
	defer cancel()
	cmd := exec.CommandContext(ctx, "opkg", "list-installed")
	cmd.WaitDelay = 5 * time.Second
	out, err := cmd.Output()
	if ctx.Err() != nil {
		return "", ctx.Err()
	}
	if err != nil {
		return "", err
	}
	return string(out), nil
}

// IsLegacyOpkgInstalled returns true when `sing-box-naive` is recorded
// in the opkg database. False on systems without opkg, on errors, or
// when the package is absent.
func (i *Installer) IsLegacyOpkgInstalled(ctx context.Context) bool {
	ok, _ := i.LegacyInstalled(ctx)
	return ok
}

// LegacyInstalled distinguishes absence from a failed package query.
func (i *Installer) LegacyInstalled(ctx context.Context) (bool, error) {
	list := i.opkgListInstalled
	if list == nil {
		list = defaultOpkgListInstalled
	}
	out, err := list(ctx)
	if err != nil {
		return false, err
	}
	for _, line := range strings.Split(out, "\n") {
		if fields := strings.Fields(line); len(fields) > 0 && fields[0] == "sing-box-naive" {
			return true, nil
		}
	}
	return false, nil
}

// defaultOpkgRemove invokes `opkg remove sing-box-naive`. Overridable
// via Installer.opkgRemove for tests.
var defaultOpkgRemove = func(ctx context.Context) error {
	ctx, cancel := context.WithTimeout(ctx, opkgTimeout)
	defer cancel()
	cmd := exec.CommandContext(ctx, "opkg", "remove", "sing-box-naive")
	cmd.WaitDelay = 5 * time.Second
	out, err := cmd.CombinedOutput()
	if err != nil {
		return fmt.Errorf("opkg remove sing-box-naive: %s: %w", string(out), err)
	}
	return nil
}

// A marker is written before the swap, so even a crash immediately after
// rename can be reconciled. A managed binary alone never authorizes removal.
func (i *Installer) journal() string { return i.binaryPath + ".migration.tmp" }
func (i *Installer) ClearMigration() error {
	e := os.Remove(i.journal())
	if errors.Is(e, os.ErrNotExist) {
		return nil
	}
	return e
}
func (i *Installer) PendingMigration() (bool, error) {
	b, e := os.ReadFile(i.journal())
	if errors.Is(e, os.ErrNotExist) {
		return false, nil
	}
	if e != nil {
		return false, e
	}
	if sum, e := hex.DecodeString(string(b)); e != nil || len(sum) != 32 {
		return false, errors.New("migration candidate changed; verify legacy and managed installations manually")
	}
	return true, nil
}
func (i *Installer) Migrate(ctx context.Context, lc Lifecycle) error {
	pending, e := i.PendingMigration()
	if e != nil {
		return e
	}
	if i.HasManagedBinary() {
		if !pending {
			return nil
		}
		sum, e := httpdownload.Digest(ctx, i.binaryPath)
		if e != nil {
			return e
		}
		record, e := os.ReadFile(i.journal())
		if e != nil {
			return e
		}
		if !strings.EqualFold(sum, string(record)) {
			return errors.New("managed file changed during migration; legacy retained")
		}
	} else {
		tmp, e := i.Download(ctx, nil)
		if e != nil {
			return fmt.Errorf("download: %w", e)
		}
		if e = ctx.Err(); e != nil {
			return e
		}
		if e = storage.AtomicWritePerm(i.journal(), []byte(i.spec.SHA256), 0600); e != nil {
			return e
		}
		if e = maintenance.Commit(ctx); e != nil {
			return e
		}
		if e = i.ActivationSpace(tmp); e != nil {
			return e
		}
		commit, cancel := context.WithTimeout(context.WithoutCancel(ctx), opkgTimeout+time.Minute)
		defer cancel()
		if e = lc.Stop(commit); e != nil {
			return fmt.Errorf("stop before migration: %w", e)
		}
		if e = i.Activate(tmp); e != nil {
			return fmt.Errorf("activate: %w; legacy retained, check its service before retry", e)
		}
		ctx = commit
	}
	if e = maintenance.Commit(ctx); e != nil {
		return e
	}
	finish, cancel := context.WithTimeout(context.WithoutCancel(ctx), opkgTimeout+time.Minute)
	defer cancel()
	// The production lifecycle verifies the executable even on a cleanup retry.
	if e = lc.Start(finish); e != nil {
		return fmt.Errorf("start managed binary (legacy package retained): %w", e)
	}
	remove := i.opkgRemove
	if remove == nil {
		remove = defaultOpkgRemove
	}
	if e = remove(finish); e != nil {
		i.appLog.Warn("migrate", "opkg", "legacy cleanup pending: "+e.Error())
		return nil
	}
	return i.ClearMigration()
}

func (i *Installer) MigrationDigest() (string, error) {
	pending, e := i.PendingMigration()
	if e != nil || !pending {
		return "", e
	}
	b, e := os.ReadFile(i.journal())
	return string(b), e
}
func (i *Installer) BindMigration(previous, target string) error {
	current, e := i.MigrationDigest()
	if e != nil {
		return e
	}
	if current == "" || strings.EqualFold(current, target) {
		return nil
	}
	if !strings.EqualFold(current, previous) {
		return errors.New("migration changed before activation")
	}
	return storage.AtomicWritePerm(i.journal(), []byte(target), 0600)
}
