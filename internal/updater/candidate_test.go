package updater

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/downloader"
)

func TestReuseIPKOnlyAfterVerification(t *testing.T) {
	dir := t.TempDir()
	name := "awg-manager_1_mipsel.ipk"
	p := filepath.Join(dir, name)
	file := artifact{url: "http://repo.local/" + name, sha: fmt.Sprintf("%x", sha256.Sum256([]byte("ready"))), size: 5}
	if e := os.WriteFile(p, []byte("ready"), 0644); e != nil {
		t.Fatal(e)
	}
	called := 0
	stop := errors.New("transfer requested")
	dl := &fakeDownloader{downloadFileFn: func(context.Context, downloader.FileRequest) (downloader.FileResult, error) {
		called++
		return downloader.FileResult{}, stop
	}}
	if got, e := downloadInto(context.Background(), file, pkgName, dl, dir); e != nil || got != p || called != 0 {
		t.Fatal(got, e, called)
	}
	if e := os.WriteFile(p, []byte("stale"), 0644); e != nil {
		t.Fatal(e)
	}
	if _, e := downloadInto(context.Background(), file, pkgName, dl, dir); !errors.Is(e, stop) {
		t.Fatal(e)
	}
	file.sha = ""
	if _, e := downloadInto(context.Background(), file, pkgName, dl, dir); !errors.Is(e, stop) || called != 2 {
		t.Fatal(e, called)
	}
}
func TestCancelAfterSnapshot(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	old := startDetachedUpgrade
	defer func() { startDetachedUpgrade = old }()
	startDetachedUpgrade = func(string, func(error), *os.File, string, string) error {
		t.Fatal("started after cancellation")
		return nil
	}
	dl := &fakeDownloader{downloadFileFn: func(context.Context, downloader.FileRequest) (downloader.FileResult, error) {
		return downloader.FileResult{}, nil
	}}
	if e := upgradeWithDownloader(ctx, artifact{url: "http://repo.local/awg-manager_test-cancel.ipk"}, dl, func(string) { cancel() }, nil); !errors.Is(e, context.Canceled) {
		t.Fatal(e)
	}
}

func TestRealPackageRetrySkipsBody(t *testing.T) {
	var calls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { calls.Add(1); fmt.Fprint(w, "ready") }))
	defer server.Close()
	dir := t.TempDir()
	file := artifact{url: server.URL + "/awg-manager_1_mipsel.ipk", sha: fmt.Sprintf("%x", sha256.Sum256([]byte("ready"))), size: 5}
	first, e := downloadInto(context.Background(), file, pkgName, nil, dir)
	if e != nil {
		t.Fatal(e)
	}
	next, e := downloadInto(context.Background(), file, pkgName, nil, dir)
	if e != nil || first != next || calls.Load() != 1 {
		t.Fatal(e, first, next, calls.Load())
	}
	if e = os.WriteFile(first, []byte("wrong"), 0644); e != nil {
		t.Fatal(e)
	}
	if _, e = downloadInto(context.Background(), file, pkgName, nil, dir); e != nil || calls.Load() != 2 {
		t.Fatal(e, calls.Load())
	}
}

func TestStopInterruptsBackgroundCheck(t *testing.T) {
	s := New("1", nil, nil, t.TempDir(), nil)
	entered := make(chan struct{})
	s.SetDownloader(&fakeDownloader{readAllFn: func(ctx context.Context, _ downloader.Request) ([]byte, downloader.ResponseMeta, error) {
		close(entered)
		<-ctx.Done()
		return nil, downloader.ResponseMeta{}, ctx.Err()
	}})
	s.startOnce.Do(func() { go s.run(0) })
	select {
	case <-entered:
	case <-time.After(10 * time.Second):
		t.Fatal("check not started")
	}
	done := make(chan struct{})
	go func() { s.Stop(); s.Stop(); close(done) }()
	select {
	case <-done:
	case <-time.After(10 * time.Second):
		t.Fatal("background check ignored shutdown")
	}
}

func TestIndexConflictPreservesReadyPackage(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { calls.Add(1); fmt.Fprint(w, "ready") }))
	defer srv.Close()
	dir := t.TempDir()
	f := artifact{url: srv.URL + "/awg-manager_1_mipsel.ipk", sha: fmt.Sprintf("%x", sha256.Sum256([]byte("ready"))), size: 5}
	get := func(a artifact) (string, error) { return downloadInto(context.Background(), a, pkgName, nil, dir) }
	first, e := get(f)
	if e != nil {
		t.Fatal(e)
	}
	for _, bad := range []artifact{{url: f.url, sha: f.sha, size: 6}, {url: f.url, sha: "bad", size: 5}} {
		if _, e = get(bad); e == nil {
			t.Fatal("bad entry accepted")
		}
	}
	if p, e := get(f); e != nil || p != first || calls.Load() != 1 {
		t.Fatal(e, calls.Load())
	}
}
func TestUnpinnedSize(t *testing.T) {
	for _, chunked := range []bool{false, true} {
		for _, body := range []string{"ab", "abcde", "abcdef"} {
			dir := t.TempDir()
			s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
				if chunked {
					w.(http.Flusher).Flush()
				}
				fmt.Fprint(w, body)
			}))
			_, e := downloadInto(context.Background(), artifact{url: s.URL + "/awg-manager_1_mipsel.ipk", size: 5}, pkgName, nil, dir)
			s.Close()
			if (e == nil) != (len(body) == 5) {
				t.Fatal(body, e)
			}
			if e != nil {
				entries, _ := os.ReadDir(dir)
				if len(entries) != 0 {
					t.Fatal(entries)
				}
			}
		}
	}
}
