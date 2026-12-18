package main

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/childproc"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"
)

// Exercise Installer.Download's cleanup on both sides of a process restart.
// The installer deletes its .tmp. The retained .part must survive.
func TestSingboxResumeThroughAdapter(t *testing.T) {
	dir := t.TempDir()
	dest := filepath.Join(dir, "awgm-box")
	if err := os.WriteFile(dest, []byte("old"), 0755); err != nil {
		t.Fatal(err)
	}
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if calls.Add(1) == 1 {
			w.Header().Set("Content-Length", "6")
			io.WriteString(w, "abc")
			return
		}
		if r.Header.Get("Range") != "bytes=3-" {
			t.Error("expected Range")
		}
		w.Header().Set("Content-Range", "bytes 3-5/6")
		w.WriteHeader(206)
		io.WriteString(w, "def")
	}))
	defer srv.Close()
	spec := installer.BinarySpec{URL: srv.URL, SHA256: fmt.Sprintf("%x", sha256.Sum256([]byte("abcdef"))), Size: 6}
	makeInstaller := func() *installer.Installer {
		i := installer.New(dest, "test", spec, nil)
		i.SetDownloader(&installerDownloaderAdapter{svc: downloader.NewService(downloader.Deps{})})
		return i
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	_, err := makeInstaller().DownloadWithRetry(ctx, nil, func(n, total, delayMs int64) {
		if delayMs <= 0 {
			t.Error("missing delay")
		}
		cancel()
	})
	if !errors.Is(err, context.Canceled) || !errors.Is(err, downloader.ErrPartial) {
		t.Fatal(err)
	}
	if _, err = os.Stat(dest + ".tmp"); !os.IsNotExist(err) {
		t.Fatal(err)
	}
	tmp, err := makeInstaller().Download(context.Background(), nil)
	if err != nil {
		t.Fatal(err)
	}
	b, e := os.ReadFile(tmp)
	old, _ := os.ReadFile(dest)
	if e != nil || string(b) != "abcdef" || string(old) != "old" || calls.Load() != 2 {
		t.Fatal(e, string(b), string(old))
	}
}

func TestPinnedChildRejectsChecksumMismatch(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { io.WriteString(w, "xyz") }))
	defer srv.Close()
	d := obfBinaryDownloader{svc: downloader.NewService(downloader.Deps{})}
	target := filepath.Join(t.TempDir(), "binary")
	err := childproc.Install(context.Background(), d, target, srv.URL, fmt.Sprintf("%x", sha256.Sum256([]byte("abc"))), 3)
	var mismatch *childproc.ChecksumError
	if !errors.As(err, &mismatch) {
		t.Fatal(err)
	}
	if _, e := os.Stat(target); !os.IsNotExist(e) {
		t.Fatal(e)
	}
}
