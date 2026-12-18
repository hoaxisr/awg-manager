package downloader

import (
	"context"
	"errors"
	"fmt"
	hd "github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"
)

func TestDRemainder(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "ab")
	dir := p.dir + "/replacement"
	if e := os.Mkdir(dir, 0700); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(dir+"/file.part", []byte("abcd"), 0600); e != nil {
		t.Fatal(e)
	}
	if !HasRemainder(r.DestPath, r.Purpose) {
		t.Fatal("hidden")
	}
	if e := DiscardStale(r.DestPath, r.Purpose, "", 0); e != nil {
		t.Fatal(e)
	}
	b, e := os.ReadFile(dir + "/file.part")
	if !os.IsNotExist(e) || len(b) != 0 || HasRemainder(r.DestPath, r.Purpose) {
		t.Fatal(e)
	}
}
func TestDInconsistent(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "abc")
	r.Resume.ExpectedSize = 7
	r.MaxFileBytes = 7
	_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	var f *hd.Failure
	t.Log(e, "structured", errors.As(e, &f), "visible bytes", PartialBytes(r.DestPath, r.Purpose, r.Resume.ExpectedSHA256, 7))
	b, _ := os.ReadFile(p.path())
	if string(b) != "abc" || f == nil || f.Reason != "size_conflict" {
		t.Fatal(e)
	}
}
func TestDWrongTotal(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	r.Resume.ExpectedSize = 0
	r.MaxFileBytes = 12
	p := seed(t, r, "abc")
	var calls atomic.Int32
	r.Resume.wait = func(context.Context, time.Duration) error { return nil }
	r.Resume.MaxAttempts = 2
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		k := calls.Add(1)
		if k == 1 {
			w.Header().Set("Content-Range", "bytes 3-4/5")
			w.WriteHeader(206)
			fmt.Fprint(w, "de")
			return
		}
		if k == 4 {
			if q.Header.Get("Range") != "bytes=3-" {
				t.Error("wrong offset")
			}
			fmt.Fprint(w, "abcdef")
			return
		}
		w.WriteHeader(503)
	}))
	defer s.Close()
	r.URL = s.URL
	_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	b, _ := os.ReadFile(p.path())
	t.Log(e, "retained", string(b))
	r.Resume.ExpectedSize = 6
	_, e = NewService(Deps{}).DownloadFile(context.Background(), r)
	if e != nil {
		t.Fatal(e)
	}
	data, err := os.ReadFile(r.DestPath)
	if err != nil || string(data) != "abcdef" {
		t.Fatal(err, string(data))
	}
}
func TestDRestart(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "abc")
	var calls atomic.Int32
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		if calls.Add(1) == 1 {
			w.WriteHeader(416)
			return
		}
		fmt.Fprint(w, "abcdef")
	}))
	defer s.Close()
	r.URL = s.URL
	res, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	b, _ := os.ReadFile(res.Path)
	if e != nil || string(b) != "abcdef" {
		t.Fatal(e, p.dir)
	}
}
func TestDZero(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	r.Resume.ExpectedSize = 0
	r.MaxFileBytes = 12
	p := seed(t, r, "abc")
	var calls atomic.Int32
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		if calls.Add(1) == 1 {
			w.Header().Set("Content-Length", "9")
			fmt.Fprint(w, "abcd")
			return
		}
		fmt.Fprint(w, "abcdef")
	}))
	defer s.Close()
	r.URL = s.URL
	_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	b, _ := os.ReadFile(p.path())
	t.Log(e, "retained", string(b))
	r.Resume.ExpectedSize = 6
	_, e = NewService(Deps{}).DownloadFile(context.Background(), r)
	if e != nil {
		t.Fatal(e)
	}
	data, err := os.ReadFile(r.DestPath)
	if err != nil || string(data) != "abcdef" {
		t.Fatal(err, string(data))
	}
}
func TestDRepresentation(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "abc")
	var calls atomic.Int32
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		if calls.Add(1) == 1 {
			w.WriteHeader(416)
			return
		}
		w.Header().Set("Content-Length", "6")
		fmt.Fprint(w, "abcde")
	}))
	defer s.Close()
	r.URL = s.URL
	r.Progress = func(n, total int64) { t.Log("progress", n, total) }
	res, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	var f *hd.Failure
	if !errors.As(e, &f) {
		t.Fatal(e)
	}
	b, _ := os.ReadFile(p.path())
	if res.Size != 3 || string(b) != "abc" || f.Downloaded != 3 || strings.Contains(e.Error(), "5 bytes") {
		t.Fatal(e, res.Size, f)
	}
}

func TestIndependentCopyReserve(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "abc")
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { calls.Add(1); w.WriteHeader(416) }))
	defer srv.Close()
	r.URL = srv.URL
	r.Resume.CheckSpace = func(n int64) error {
		if n != 0 {
			t.Fatal(n)
		}
		return syscall.ENOSPC
	}
	_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	b, _ := os.ReadFile(p.path())
	if !errors.Is(e, syscall.ENOSPC) || string(b) != "abc" || calls.Load() != 1 {
		t.Fatal(e, string(b), calls.Load())
	}
}

func TestDLongHTTPPrefix(t *testing.T) {
	r := artifactRequest(t, "abc")
	p := seed(t, r, "abcz")
	if err := p.save(partialMeta{Version: 1, SHA256: r.Resume.ExpectedSHA256, HTTPSize: true, Total: 8}); err != nil {
		t.Fatal(err)
	}
	var requests atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		requests.Add(1)
		if q.Header.Get("Range") != "" {
			t.Error("wrong offset")
		}
		fmt.Fprint(w, "abc")
	}))
	defer srv.Close()
	r.URL = srv.URL
	r.Resume.CheckSpace = func(int64) error { return syscall.ENOSPC }
	_, err := NewService(Deps{}).DownloadFile(context.Background(), r)
	b, _ := os.ReadFile(p.path())
	if !errors.Is(err, syscall.ENOSPC) || requests.Load() != 0 || string(b) != "abcz" || PartialBytes(r.DestPath, r.Purpose, r.Resume.ExpectedSHA256, 3) != 0 {
		t.Fatal(err, string(b))
	}
	r.Resume.CheckSpace = nil
	_, err = NewService(Deps{}).DownloadFile(context.Background(), r)
	b, _ = os.ReadFile(r.DestPath)
	if err != nil || requests.Load() != 1 || string(b) != "abc" {
		t.Fatal(err, string(b))
	}
}
