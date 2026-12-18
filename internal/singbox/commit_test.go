package singbox

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/backup"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"os"
	"path/filepath"
	"testing"
)

func TestAuditCommit(t *testing.T) {
	for _, mode := range []string{"sync", "reserve", "ready", "restore"} {
		dir := t.TempDir()
		maintenance.Configure(dir)
		defer func() { maintenance.Default = nil }()
		bin := filepath.Join(dir, "awgm-box")
		b := []byte("#!/bin/sh\nexit 0\n")
		i := installer.New(bin, "arch", installer.BinarySpec{Version: "1.0", URL: "dummy", Size: int64(len(b)), SHA256: fmt.Sprintf("%x", sha256.Sum256(b))}, nil)
		i.SetDownloader(fileDownloader{body: b})
		o := NewOperator(OperatorDeps{Dir: dir, Binary: bin})
		o.SetInstaller(i)
		free := int64(100 << 20)
		i.SetFreeDiskFn(func(string) (int64, bool) { return free, true })
		if mode == "ready" {
			os.WriteFile(bin+".tmp", b, 0644)
			free = 1
		}
		if mode == "sync" {
			o.SetPostInstallSync(func(context.Context) error { return errors.New("sync failed") })
		}
		o.SetInstallProgressReporter(func(_, phase string, _, _ int64, _ string, _ int64) {
			if phase == "activate" && mode == "restore" {
				g, e := backup.LockOperation(dir)
				if !errors.Is(e, backup.ErrOperationBusy) {
					t.Fatal(e)
				}
				if g != nil {
					g.Close()
				}
			}
		})
		if mode == "reserve" {
			i.SetDownloader(cDown{fileDownloader{body: b}, func() { free = 1 }})
		}
		state := i.EvaluateInstallState("")
		e := o.Install(context.Background())
		_, stat := os.Stat(bin)
		if mode == "sync" {
			var pending *SyncIncomplete
			if !errors.As(e, &pending) || !pending.Installed || !pending.Auxiliary {
				t.Fatal(e)
			}
			o.SetPostInstallSync(func(context.Context) error { return nil })
			i.SetDownloader(nil)
			if e = o.Install(context.Background()); e != nil {
				t.Fatal(e)
			}
			if p, e := o.pendingSync(); e != nil || p != nil {
				t.Fatal(p, e)
			}
		}
		var f *httpdownload.Failure
		reason := ""
		if errors.As(e, &f) {
			reason = fmt.Sprintf("%s retryable=%t", f.Reason, f.Retryable)
		}
		if mode == "ready" || mode == "reserve" {
			if !errors.Is(e, ErrNoSpace) || stat == nil || f == nil || f.Reason != "no_space" || f.Retryable || f.Retained != "ready" {
				t.Fatal(mode, e, stat, f)
			}
			if mode == "ready" && !state.NoSpace() {
				t.Fatal(state)
			}
		}
		t.Logf("mode=%s status=%s installed=%t free=%d err=%v failure=%s", mode, state, stat == nil, free, e, reason)
	}
}

type cDown struct {
	fileDownloader
	after func()
}

func (d cDown) DownloadFile(ctx context.Context, r installer.DownloadFileRequest) (installer.DownloadFileResult, error) {
	if e := r.CheckSpace(0); e != nil {
		return installer.DownloadFileResult{}, e
	}
	res, e := d.fileDownloader.DownloadFile(ctx, r)
	d.after()
	return res, e
}
