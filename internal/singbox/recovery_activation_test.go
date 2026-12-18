package singbox

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	"os"
	"slices"
	"testing"
)

func TestE1176Manual(t *testing.T) {
	dir := t.TempDir() + "/managed"
	bin := dir + "/box"
	o := NewOperator(OperatorDeps{Dir: dir, Binary: bin})
	b := []byte("#!/bin/sh\necho 1\n")
	sha := fmt.Sprintf("%x", sha256.Sum256(b))
	a := installer.New(bin, "arch", installer.BinarySpec{Version: "1", URL: "dummy", Size: int64(len(b)), SHA256: sha}, nil)
	a.SetDownloader(fileDownloader{body: b})
	a.SetFreeDiskFn(func(string) (int64, bool) { return 100 << 20, true })
	o.SetInstaller(a)
	for _, e := range []error{os.MkdirAll(dir, 0755), os.WriteFile(bin, b, 0755), o.saveSync(&syncWork{ID: "first", NextSHA: sha, Aux: true, Activation: &activation{Manual: true, Removed: true}}), os.WriteFile(o.removalPath(), []byte("removed-v1"), 0600)} {
		if e != nil {
			t.Fatal(e)
		}
	}
	var frames []string
	o.SetInstallProgressReporter(func(_, phase string, _, _ int64, _ string, _ int64) { frames = append(frames, phase) })
	calls := 0
	o.SetPostInstallSync(func(context.Context) error { calls++; return nil })
	for i := 0; i < 2; i++ {
		old, _ := os.Stat(bin)
		if i == 0 {
			if e := o.InstallRequest(context.Background(), "other", false); !errors.Is(e, ErrSyncChanged) {
				t.Fatal(e)
			}
		}
		e := o.InstallRequest(context.Background(), "first", false)
		now, _ := os.Stat(bin)
		p, pe := o.pendingSync()
		_, st := os.Stat(o.removalPath())
		if e != nil || calls != 1 || p != nil || pe != nil || !os.IsNotExist(st) || !os.SameFile(old, now) {
			t.Fatal(i, e, calls, p, pe, st)
		}
		if !slices.Equal(frames, []string{"done"}) {
			t.Fatal("duplicate or unrelated sync emitted progress", frames)
		}
		if e = o.InstallRequest(context.Background(), "", false); !errors.Is(e, ErrSyncChanged) {
			t.Fatal(e)
		}
	}
}
func TestE1176Migration(t *testing.T) {
	dir := t.TempDir() + "/managed"
	bin := dir + "/box"
	o := NewOperator(OperatorDeps{Dir: dir, Binary: bin})
	b := []byte("#!/bin/sh\necho 1\n")
	sha := fmt.Sprintf("%x", sha256.Sum256(b))
	a := installer.New(bin, "arch", installer.BinarySpec{Version: "1", URL: "dummy", Size: int64(len(b)), SHA256: sha}, nil)
	a.SetDownloader(fileDownloader{body: b})
	a.SetFreeDiskFn(func(string) (int64, bool) { return 100 << 20, true })
	o.SetInstaller(a)

	old := fmt.Sprintf("%x", sha256.Sum256([]byte("A")))
	for _, e := range []error{os.MkdirAll(dir, 0755), os.WriteFile(bin, b, 0755), os.WriteFile(bin+".migration.tmp", []byte(old), 0600)} {
		if e != nil {
			t.Fatal(e)
		}
	}
	ctx := context.Background()
	for range 2 {
		e := o.Update(ctx)
		if !errors.Is(e, ErrSyncChanged) || a.Migrate(ctx, dLifecycle{}) == nil {
			t.Fatal(e)
		}
	}
}
func TestE1176Terminal(t *testing.T) {
	dir := t.TempDir() + "/managed"
	bin := dir + "/box"
	o := NewOperator(OperatorDeps{Dir: dir, Binary: bin})
	b := []byte("#!/bin/sh\necho 1\n")
	sha := fmt.Sprintf("%x", sha256.Sum256(b))
	a := installer.New(bin, "arch", installer.BinarySpec{Version: "1", URL: "dummy", Size: int64(len(b)), SHA256: sha}, nil)
	a.SetDownloader(fileDownloader{body: b})
	a.SetFreeDiskFn(func(string) (int64, bool) { return 100 << 20, true })
	o.SetInstaller(a)

	if e := os.WriteFile(o.removalPath(), []byte("removed-v1"), 0600); e != nil {
		t.Fatal(e)
	}
	var frames []string
	o.SetInstallProgressReporter(func(_, phase string, _, _ int64, _ string, _ int64) {
		frames = append(frames, phase)
		// Fail finalization after staging, not marker validation before download.
		if phase == "activate" {
			if e := os.Remove(o.removalPath()); e != nil {
				t.Fatal(e)
			}
			if e := os.MkdirAll(o.removalPath()+"/busy", 0755); e != nil {
				t.Fatal(e)
			}
		}
	})
	o.SetPostInstallSync(func(context.Context) error { return nil })
	e := o.Install(context.Background())
	if e == nil || !slices.Equal(frames, []string{"activate", "error"}) || o.InstallFrame() != nil {
		t.Fatal(e, frames)
	}
}

func TestE1176ActivationRecovery(t *testing.T) {
	for _, state := range []string{"before", "after", "rebound", "foreign", "same-before", "same-after"} {
		t.Run(state, func(t *testing.T) {
			dir := t.TempDir()
			bin := dir + "/box"
			ctx := context.Background()
			hash := func(b string) string { return fmt.Sprintf("%x", sha256.Sum256([]byte(b))) }
			prev := "A"
			if state == "same-before" || state == "same-after" {
				prev = "B"
			}
			makeOp := func() *Operator {
				o := NewOperator(OperatorDeps{Dir: dir, Binary: bin})
				o.SetInstaller(installer.New(bin, "arch", installer.BinarySpec{SHA256: hash("B"), Version: "2"}, nil))
				return o
			}
			o := makeOp()
			for path, b := range map[string]string{bin: prev, bin + ".migration.tmp": hash(prev), bin + ".tmp": "B"} {
				if e := os.WriteFile(path, []byte(b), 0755); e != nil {
					t.Fatal(e)
				}
			}
			if prev == "B" && candidateInode(bin) == 0 {
				t.Skip("Linux rename identity")
			}
			p := &syncWork{SHA: hash(prev), Subs: true}
			if e := o.stageActivation(ctx, p, false); e != nil {
				t.Fatal(e)
			}
			want := hash(prev)
			if state != "before" && state != "same-before" {
				if e := os.Rename(bin+".tmp", bin); e != nil {
					t.Fatal(e)
				}
				want = hash("B")
			}
			if state == "rebound" {
				if e := o.inst.BindMigration(hash(prev), want); e != nil {
					t.Fatal(e)
				}
			}
			if state == "foreign" {
				if e := os.WriteFile(bin, []byte("C"), 0755); e != nil {
					t.Fatal(e)
				}
			}
			for range 2 {
				o = makeOp()
				v, e := o.pendingSync()
				if e != nil || v == nil {
					t.Fatal(e, v)
				}
				e = o.reconcileActivation(ctx, v)
				if state == "foreign" {
					if !errors.Is(e, ErrSyncChanged) {
						t.Fatal(e)
					}
					continue
				}
				if e != nil || v.Activation != nil || v.SHA != want || !v.Subs || v.ID == "" {
					t.Fatal(e, v)
				}
				if got, e := o.inst.MigrationDigest(); e != nil || got != want {
					t.Fatal(got, e)
				}
			}
		})
	}
}
