package fircpkg

import (
	"context"
	"errors"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"os"
	"path/filepath"
	"testing"
)

type cOp struct {
	*opsHost
	failAfter bool
}

func (o cOp) Install(ctx context.Context, p string) error {
	if e := o.put(); e != nil {
		return e
	}
	o.running = false
	if o.failAfter {
		return errors.New("postinst failure")
	}
	return nil
}

type cDaemon struct{ *opsHost }

func (o cDaemon) Start(context.Context) error { return errors.New("start failed") }
func TestAuditFirc(t *testing.T) {
	for _, failure := range []bool{false, true} {
		h := newOpsHost(t, StateReady)
		h.engineName = "firc"
		h.running = true
		h.autostart = true
		h.installVersion = "9.8.7"
		m := h.manager()
		m.o = cOp{h, failure}
		m.d = cDaemon{h}
		path := filepath.Join(t.TempDir(), "candidate.ipk")
		m.SetVersionedFetch(func(context.Context) (string, string, error) {
			return path, h.installVersion, os.WriteFile(path, []byte("ipk"), 0600)
		})
		for i := 1; i <= 2; i++ {
			if e := m.StartUpgrade(); e != nil {
				t.Fatal(e)
			}
			h.wait(t)
			_, e := os.Stat(path)
			if m.Status().Error == "" || e != nil {
				t.Errorf("postinst failure=%t attempt=%d running=%t staged=%t err=%q", failure, i, h.running, e == nil, m.Status().Error)
			}
		}
	}
}

func TestRetryOnlyStartsConfirmedPackage(t *testing.T) {
	h := newOpsHost(t, StateReady)
	h.engineName = "firc"
	h.running = true
	h.autostart = true
	h.installVersion = "9.8.7"
	path := filepath.Join(t.TempDir(), "candidate.ipk")
	m := h.manager()
	m.o = cOp{h, false}
	m.d = cDaemon{h}
	m.SetVersionedFetch(func(context.Context) (string, string, error) {
		return path, h.installVersion, os.WriteFile(path, []byte("ipk"), 0600)
	})
	if e := m.StartUpgrade(); e != nil {
		t.Fatal(e)
	}
	h.wait(t)
	m = h.manager()
	m.SetVersionedFetch(func(context.Context) (string, string, error) { t.Error("redownload"); return "", "", os.ErrInvalid })
	if !m.Status().Pending {
		t.Fatal("lost journal")
	}
	if e := m.StartUpgrade(); e != nil {
		t.Fatal(e)
	}
	h.wait(t)
	if !h.running || m.Status().Pending || m.Status().Error != "" {
		t.Fatal(m.Status())
	}
	if _, e := os.Stat(path); !os.IsNotExist(e) {
		t.Fatal(e)
	}
}

func TestTransferStatusSnapshot(t *testing.T) {
	h := newOpsHost(t, StateReady)
	m := h.manager()
	m.SetVersionedFetch(func(context.Context) (string, string, error) {
		return "", "", &httpdownload.Failure{Cause: os.ErrInvalid, Reason: "http", HTTPStatus: 503, Downloaded: 3, Total: 6, Retained: "partial", Retryable: true, RetryAfterSeconds: 300}
	})
	if e := m.StartUpgrade(); e != nil {
		t.Fatal(e)
	}
	h.wait(t)
	d := m.Status().Download
	if d == nil || d.Downloaded != 3 || d.HTTPStatus != 503 || d.RetryAfterSeconds != 300 {
		t.Fatal(d)
	}
	d.Downloaded = 0
	if m.Status().Download.Downloaded != 3 {
		t.Fatal("shared failure")
	}
	m.SetChangedFetch(func(_ context.Context, current string) (string, string, error) { return "", current, nil })
	if e := m.StartUpgrade(); e != nil {
		t.Fatal(e)
	}
	h.wait(t)
	if v := m.Status(); v.Error != "" || v.Download != nil {
		t.Fatal(v)
	}
}
