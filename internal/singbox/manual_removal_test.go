package singbox

import (
	"context"
	"crypto/sha256"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	"os"
	"runtime"
	"strings"
	"testing"
)

type dLifecycle struct{}

func (dLifecycle) Stop(context.Context) error  { return nil }
func (dLifecycle) Start(context.Context) error { return nil }
func TestDUninstall(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("Linux fake opkg")
	}
	base := t.TempDir()
	dir := base + "/box"
	bin := dir + "/managed"
	c := context.Background()
	if e := os.WriteFile(base+"/opkg", []byte("#!/bin/sh\nif [ \"$1\" = list-installed ];then echo 'sing-box-naive - 1';exit 0;fi;exit 1\n"), 0755); e != nil {
		t.Fatal(e)
	}
	t.Setenv("PATH", base)
	b := []byte("#!/bin/sh\nexit 0\n")
	makeOp := func() *Operator {
		o := NewOperator(OperatorDeps{Dir: dir, Binary: bin})
		a := installer.New(bin, "arch", installer.BinarySpec{Version: "1", URL: "dummy", Size: int64(len(b)), SHA256: fmt.Sprintf("%x", sha256.Sum256(b))}, nil)
		a.SetDownloader(fileDownloader{body: b})
		a.SetFreeDiskFn(func(string) (int64, bool) { return 100 << 20, true })
		o.SetInstaller(a)
		return o
	}
	o := makeOp()
	if e := o.MigrateLegacy(c, dLifecycle{}); e != nil {
		t.Fatal(e)
	}
	pending, e := o.inst.PendingMigration()
	if !pending || e != nil {
		t.Fatal(pending, e)
	}
	if e = o.Uninstall(c); e != nil {
		t.Fatal(e)
	}
	if o.inst.HasManagedBinary() {
		t.Fatal("not removed")
	}
	for range 2 {
		o = makeOp()
		e = o.MigrateLegacy(c, dLifecycle{})
		if e != nil || o.inst.HasManagedBinary() {
			t.Fatal("reinstalled", e)
		}
	}
	if e = o.Install(c); e != nil {
		t.Fatal(e)
	}
	if _, e = os.Stat(o.removalPath()); !os.IsNotExist(e) {
		t.Fatal(e)
	}
	if e = os.WriteFile(base+"/opkg", []byte("#!/bin/sh\nexit 2\n"), 0755); e != nil {
		t.Fatal(e)
	}
	if e = os.Remove(bin); e != nil {
		t.Fatal(e)
	}
	if e = o.MigrateLegacy(c, dLifecycle{}); e == nil || !strings.Contains(e.Error(), "query legacy") {
		t.Fatal(e)
	}

}
