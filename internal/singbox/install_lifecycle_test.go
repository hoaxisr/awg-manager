package singbox

import (
	"context"
	"crypto/sha256"
	"fmt"
	"os"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
)

func lifecycleOperator(t *testing.T) *Operator {
	d := t.TempDir() + "/box"
	bin := d + "/managed"
	b := []byte("#!/bin/sh\nexit 0\n")
	o := NewOperator(OperatorDeps{Dir: d, Binary: bin})
	a := installer.New(bin, "arch", installer.BinarySpec{Version: "1", URL: "dummy", Size: int64(len(b)), SHA256: fmt.Sprintf("%x", sha256.Sum256(b))}, nil)
	a.SetDownloader(fileDownloader{body: b})
	a.SetFreeDiskFn(func(string) (int64, bool) { return 100 << 20, true })
	o.SetInstaller(a)
	return o
}

func TestResumeInterruptedRemoval(t *testing.T) {
	for _, state := range []string{"removing-v1", "removed-v1"} {
		o := lifecycleOperator(t)
		c := context.Background()
		if e := os.WriteFile(o.removalPath(), []byte(state), 0600); e != nil {
			t.Fatal(e)
		}
		if state == "removing-v1" {
			if !o.GetStatus(c).RemovalPending || o.InstallRequest(c, "", false) != ErrSyncChanged || o.inst.HasManagedBinary() {
				t.Fatal("interrupted removal not protected")
			}
			if err := o.Uninstall(c); err != nil {
				t.Fatal(err)
			}
		}
		if o.GetStatus(c).RemovalPending {
			t.Fatal("removal still pending")
		}
		if e := o.InstallRequest(c, "", false); e != nil || !o.inst.HasManagedBinary() {
			t.Fatal(e)
		}
	}
}

func TestUpdateRespectsManualRemoval(t *testing.T) {
	o := lifecycleOperator(t)
	c := context.Background()
	if e := o.Uninstall(c); e != nil {
		t.Fatal(e)
	}
	n := 0
	o.SetPostInstallSync(func(context.Context) error { n++; return nil })
	e := o.Update(c)
	b, _ := os.ReadFile(o.removalPath())
	if e != ErrSyncChanged || o.inst.HasManagedBinary() || string(b) != "removed-v1" || n != 0 || o.Update(c) != ErrSyncChanged {
		t.Fatal(e, string(b), n)
	}
	if err := o.InstallRequest(c, "", false); err != nil || n != 1 {
		t.Fatal(err, n)
	}
}

type drainOnDownload struct {
	gate             *maintenance.Gate
	called, canceled bool
}

func (b *drainOnDownload) DownloadFile(ctx context.Context, _ installer.DownloadFileRequest) (installer.DownloadFileResult, error) {
	b.called = true
	b.gate.Seal()
	b.canceled = ctx.Err() == context.Canceled
	return installer.DownloadFileResult{}, os.ErrInvalid
}

func TestDrainAfterActivationRecovery(t *testing.T) {
	old := maintenance.Default
	defer func() { maintenance.Default = old }()
	for _, pending := range []bool{false, true} {
		o := lifecycleOperator(t)
		g := new(maintenance.Gate)
		maintenance.Default = g
		if pending {
			if err := os.MkdirAll(o.dir, 0755); err != nil {
				t.Fatal(err)
			}
			if e := o.saveSync(&syncWork{NextSHA: o.inst.RequiredSHA256(), Activation: &activation{Manual: true}}); e != nil {
				t.Fatal(e)
			}
		}
		b := &drainOnDownload{gate: g}
		o.inst.SetDownloader(b)
		if err := o.InstallRequest(context.Background(), "", false); err == nil || !b.called || !b.canceled {
			t.Fatal("expected cancellation on drain", pending, err, b)
		}
		maintenance.Default = old
	}
}

func TestReboundSyncIDBeforeFirstRetry(t *testing.T) {
	c := context.Background()
	o := lifecycleOperator(t)
	if err := os.MkdirAll(o.dir, 0755); err != nil {
		t.Fatal(err)
	}
	old := []byte("#!/bin/sh\nexit 1\n")
	before := fmt.Sprintf("%x", sha256.Sum256(old))
	if e := os.WriteFile(o.binary, old, 0755); e != nil {
		t.Fatal(e)
	}
	p := &syncWork{SHA: before, Aux: true, ID: "task-a"}
	if e := o.stageActivation(c, p, false); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(o.binary+".tmp", []byte("#!/bin/sh\nexit 0\n"), 0755); e != nil {
		t.Fatal(e)
	}
	n := 0
	o.SetPostInstallSync(func(context.Context) error { n++; return nil })
	if err := os.Rename(o.binary+".tmp", o.binary); err != nil {
		t.Fatal(err)
	}
	id := o.GetStatus(c).SyncID
	if id == "" || id == "task-a" || o.InstallRequest(c, "task-a", false) != ErrSyncChanged || n != 0 {
		t.Fatal(id, n)
	}
	if err := o.InstallRequest(c, id, false); err != nil || n != 1 || o.GetStatus(c).SyncPending {
		t.Fatal(err, n)
	}
}

func TestCleanupDoesNotReplaceBinary(t *testing.T) {
	o := lifecycleOperator(t)
	c := context.Background()
	if e := o.Install(c); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(o.binary+".migration.tmp", []byte(o.inst.RequiredSHA256()), 0600); e != nil {
		t.Fatal(e)
	}
	for range 2 {
		st := o.GetStatus(c)
		x, _ := os.Stat(o.binary)
		e := o.InstallRequest(c, "", true)
		y, _ := os.Stat(o.binary)
		if !st.CleanupPending || st.RecoveryAvailable || e != nil || x == nil || y == nil || !os.SameFile(x, y) {
			t.Fatal(st, e)
		}
	}
}
