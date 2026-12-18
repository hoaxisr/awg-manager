package singbox

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	"os"
	"testing"
)

func TestDSync(t *testing.T) {
	dir := t.TempDir()
	bin := dir + "/box"
	o := NewOperator(OperatorDeps{Dir: dir, Binary: bin})
	set := func(v string) {
		b := []byte("#!/bin/sh\necho " + v + "\n")
		a := installer.New(bin, "arch", installer.BinarySpec{Version: v, URL: "dummy", Size: int64(len(b)), SHA256: fmt.Sprintf("%x", sha256.Sum256(b))}, nil)
		a.SetDownloader(fileDownloader{body: b})
		a.SetFreeDiskFn(func(string) (int64, bool) { return 100 << 20, true })
		o.SetInstaller(a)
	}
	c := context.Background()
	set("1")
	o.SetPostInstallSync(func(context.Context) error { return errors.New("offline") })
	e := o.Install(c)
	t.Log("install 1", e)
	if e == nil {
		t.Fatal()
	}
	o = NewOperator(OperatorDeps{Dir: dir, Binary: bin})
	set("2")
	calls := 0
	o.SetPostInstallSync(func(context.Context) error { calls++; return nil })
	blocked := errors.New("disabled")
	if e = o.UpdateIf(c, func() error { return blocked }); !errors.Is(e, blocked) || calls != 0 {
		t.Fatal(e, calls)
	}
	if _, e = os.Stat(bin + ".tmp"); e != nil {
		t.Fatal(e)
	}
	if e = o.Update(c); e != nil {
		t.Fatal(e)
	}
	if p, e := o.pendingSync(); p != nil || e != nil || calls != 1 {
		t.Fatal(p, e, calls)
	}
	if e = o.Update(c); e != nil || calls != 1 {
		t.Fatal(e, calls)
	}
	if e = o.saveSync(&syncWork{SHA: "old", NextSHA: o.inst.RequiredSHA256(), Subs: true}); e != nil {
		t.Fatal(e)
	}
	if _, e = o.verifiedSync(c); e != nil {
		t.Fatal(e)
	}
	if e = os.WriteFile(bin, []byte("foreign"), 0755); e != nil {
		t.Fatal(e)
	}
	if e = o.Install(c); !errors.Is(e, ErrSyncChanged) {
		t.Fatal(e)
	}
}

func TestSyncRecoveryMatrix(t *testing.T) {
	for _, mask := range []int{1, 2, 3} {
		dir := t.TempDir()
		deps := OperatorDeps{Dir: dir, Binary: dir + "/bin"}
		o := NewOperator(deps)
		if e := os.WriteFile(deps.Binary, []byte("B"), 0755); e != nil {
			t.Fatal(e)
		}
		p := &syncWork{SHA: fmt.Sprintf("%x", sha256.Sum256([]byte("A"))), NextSHA: fmt.Sprintf("%x", sha256.Sum256([]byte("B"))), Aux: mask&1 != 0, Subs: mask&2 != 0}
		if e := o.saveSync(p); e != nil {
			t.Fatal(e)
		}
		ctx := context.Background()
		o = NewOperator(deps)
		w, e := o.verifiedSync(ctx)
		if e != nil || w.SHA != p.NextSHA {
			t.Fatal(e, w)
		}
		if e = o.finishSync(ctx, w); e == nil {
			t.Fatal("missing callbacks lost")
		}
		aux, subs := 0, 0
		for attempt := 0; attempt < 2; attempt++ {
			o = NewOperator(deps)
			w, e = o.verifiedSync(ctx)
			if e != nil || w == nil {
				t.Fatal(e, w)
			}
			o.SetPostInstallSync(func(context.Context) error { aux++; return nil })
			o.SetSubscriptionProxySync(func(context.Context) error {
				subs++
				if attempt == 0 {
					return context.Canceled
				}
				return nil
			})
			e = o.finishSync(ctx, w)
			if attempt == 0 && p.Subs {
				if e == nil {
					t.Fatal("missing subscription failure")
				}
				continue
			}
			if e != nil {
				t.Fatal(e)
			}
			break
		}
		if w, e = o.pendingSync(); e != nil || w != nil || aux != mask&1 || subs != mask&2 {
			t.Fatal(w, e, mask, aux, subs)
		}
		for _, bad := range []string{"{", "{}"} {
			if e = os.WriteFile(o.syncPath(), []byte(bad), 0600); e != nil {
				t.Fatal(e)
			}
			if _, e = o.verifiedSync(ctx); e == nil {
				t.Fatal("corrupt journal accepted")
			}
		}
	}
}
