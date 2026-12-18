package updater

import (
	"errors"
	"github.com/hoaxisr/awg-manager/internal/backup"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestInstallerOwnership(t *testing.T) {
	if dir := os.Getenv("AWGM_TEST_CHILD_DIR"); dir != "" {
		maintenance.ReleaseInherited(dir)
		if err := os.WriteFile(filepath.Join(dir, "daemon"), nil, 0600); err != nil {
			t.Fatal(err)
		}
		until := time.Now().Add(45 * time.Second)
		for {
			if _, e := os.Stat(filepath.Join(dir, "daemon")); os.IsNotExist(e) {
				break
			}
			if time.Now().After(until) {
				t.Fatal("owner test did not release daemon")
			}
			time.Sleep(10 * time.Millisecond)
		}
		return
	}
	dir := t.TempDir()
	script := `#!/bin/sh
 if [ "$1" = update ]; then exit 0; fi
 "$testbin" -test.run '^TestInstallerOwnership$' &
 while [ ! -e "$AWGM_TEST_CHILD_DIR/finish" ]; do sleep .02; done
 `
	if err := os.WriteFile(filepath.Join(dir, "opkg"), []byte(script), 0755); err != nil {
		t.Fatal(err)
	}
	guard, e := backup.LockOperation(dir)
	if e != nil {
		t.Fatal(e)
	}
	defer guard.Close()
	cmd := exec.Command("sh", "-c", strings.Replace(buildUpgradeScript("x.ipk", "absent"), "sleep 2;", ":;", 1))
	ownerDir := maintenance.InstallerGuard(dir)
	if err := os.Mkdir(ownerDir, 0700); err != nil {
		t.Fatal(err)
	}
	owner, e := backup.LockOperation(ownerDir)
	if e != nil {
		t.Fatal(e)
	}
	defer owner.Close()
	cmd.ExtraFiles = []*os.File{guard, owner}
	cmd.Env = append(os.Environ(), "PATH="+dir+":"+os.Getenv("PATH"), "AWGM_INSTALL_GUARD="+dir, "AWGM_TEST_CHILD_DIR="+dir, "testbin="+os.Args[0])
	if e = cmd.Start(); e != nil {
		t.Fatal(e)
	}
	guard.Close()
	owner.Close()
	release := func() { _ = os.WriteFile(filepath.Join(dir, "finish"), nil, 0600) }
	defer release()
	until := time.Now().Add(15 * time.Second)
	for {
		if _, e = os.Stat(filepath.Join(dir, "daemon")); e == nil {
			break
		}
		if time.Now().After(until) {
			t.Fatal("old postinst did not launch replacement")
		}
		time.Sleep(10 * time.Millisecond)
	}
	if e = cmd.Process.Kill(); e != nil {
		t.Fatal(e)
	}
	_ = cmd.Wait()
	if g, e := backup.LockOperation(dir); !errors.Is(e, backup.ErrOperationBusy) {
		if g != nil {
			g.Close()
		}
		t.Fatal("guard lost with shell", e)
	}
	if !maintenance.ExclusiveOwner(ownerDir) {
		t.Fatal("installer identity lost with shell")
	}
	release()
	until = time.Now().Add(15 * time.Second)
	for maintenance.ExclusiveOwner(dir) || maintenance.ExclusiveOwner(ownerDir) {
		if time.Now().After(until) {
			t.Fatal("inherited guard leaked to daemon")
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func TestRestoreAfterInterruptedInstall(t *testing.T) {
	dir := t.TempDir()
	owner := maintenance.InstallerGuard(dir)
	if e := os.Mkdir(owner, 0700); e != nil {
		t.Fatal(e)
	}
	g, e := backup.LockOperation(dir)
	if e != nil {
		t.Fatal(e)
	}
	defer g.Close()
	if e = os.WriteFile(upgradeJournal(dir), []byte("install 4 a"), 0600); e != nil {
		t.Fatal(e)
	}
	s := New("3", nil, nil, dir, nil)
	if s.IsUpgrading() {
		t.Fatal("restore alone is not an installer")
	}
	h, e := backup.LockOperation(owner)
	if e != nil {
		t.Fatal(e)
	}
	defer h.Close()
	if e = os.WriteFile(upgradeJournal(dir), []byte("done 4 a"), 0600); e != nil {
		t.Fatal(e)
	}
	if !s.IsUpgrading() {
		t.Fatal("released installer early")
	}
	h.Close()
	if s.IsUpgrading() {
		t.Fatal("leaked owner")
	}
}
