package singbox

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

func TestOperationLockAcrossProcesses(t *testing.T) {
	if dir := os.Getenv("AWGM_TEST_LOCK_DIR"); dir != "" {
		if _, err := lockInstall(dir); !errors.Is(err, ErrInstallInProgress) {
			t.Fatal(err)
		}
		return
	}
	dir := filepath.Join(t.TempDir(), "managed")
	o := &Operator{dir: dir}
	release, err := o.beginInstall()
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	for _, fn := range []func(context.Context) error{o.Install, o.Update, o.Uninstall, func(c context.Context) error { return o.MigrateLegacy(c, nil) }} {
		if e := fn(ctx); !errors.Is(e, ErrInstallInProgress) {
			t.Fatal(e)
		}
	}
	c := exec.Command(os.Args[0], "-test.run=^TestOperationLockAcrossProcesses$")
	c.Env = append(os.Environ(), "AWGM_TEST_LOCK_DIR="+dir)
	if b, e := c.CombinedOutput(); e != nil {
		t.Fatal(e, string(b))
	}
	release()
	unlock, e := o.beginInstall()
	if e != nil {
		t.Fatal(e)
	}
	unlock()
}
