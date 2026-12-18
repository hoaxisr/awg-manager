package downloader

import (
	"context"
	"errors"
	"fmt"
	hd "github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"sync/atomic"
	"syscall"
	"testing"
	"time"
)

func TestE1176Prefix(t *testing.T) {
	for _, code := range []int{200, 416} {
		r := artifactRequest(t, "abcdef")
		r.Resume.ExpectedSize = 0
		r.MaxFileBytes = 12
		p := seed(t, r, "abc")
		var calls atomic.Int32
		r.Resume.wait = func(context.Context, time.Duration) error { return nil }
		r.Resume.MaxAttempts = 2
		s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
			t.Log(code, q.Header.Get("Range"))
			if calls.Add(1) == 1 {
				if code == 200 {
					fmt.Fprint(w, "abc")
				} else {
					w.Header().Set("Content-Range", "bytes */3")
					w.WriteHeader(416)
				}
				return
			}
			w.WriteHeader(503)
		}))
		r.URL = s.URL
		res, e := NewService(Deps{}).DownloadFile(context.Background(), r)
		s.Close()
		b, stat := os.ReadFile(p.path())
		if stat != nil || string(b) != "abc" || res.Size != 3 || e == nil {
			t.Fatal(code, res, e, stat)
		}
		next := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
			if q.Header.Get("Range") != "bytes=3-" || q.Header.Get("If-Range") != "\"v1\"" {
				t.Error(q.Header)
			}
			w.Header().Set("Content-Range", "bytes 3-5/6")
			w.WriteHeader(206)
			fmt.Fprint(w, "def")
		}))
		r.URL = next.URL
		_, e = NewService(Deps{}).DownloadFile(context.Background(), r)
		next.Close()
		if e != nil {
			t.Fatal(e)
		}
	}
}
func TestE1176Long(t *testing.T) {
	r := artifactRequest(t, "abc")
	p := seed(t, r, "abcz")
	if err := p.save(partialMeta{Version: 1, SHA256: r.Resume.ExpectedSHA256, HTTPSize: true, Total: 8}); err != nil {
		t.Fatal(err)
	}
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		w.Header().Set("Content-Length", "3")
		fmt.Fprint(w, "ab")
	}))
	defer s.Close()
	r.URL = s.URL
	res, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	var f *hd.Failure
	if !errors.Is(e, io.ErrUnexpectedEOF) || errors.Is(e, ErrPartial) || res.Size != 0 || !errors.As(e, &f) || f.Retained != "" || f.Downloaded != 0 {
		t.Fatal(res, e, f)
	}
}
func TestE1176Budget(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "ab")
	var calls atomic.Int32
	r.Resume.MaxAttempts = 3
	r.Resume.wait = func(context.Context, time.Duration) error { return nil }
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		n := calls.Add(1)
		t.Log("GET", n, q.Header.Get("Range"))
		if n == 1 {
			w.WriteHeader(416)
			return
		}
		w.Header().Set("Content-Length", "6")
		if n == 2 {
			fmt.Fprint(w, "abcde")
			return
		}
		fmt.Fprint(w, "abcdef")
	}))
	defer s.Close()
	r.URL = s.URL
	free := func() int64 { v, _ := os.ReadFile(p.dir + "/replacement/file.part"); return int64(6 - len(v)) }
	r.Resume.CheckSpace = func(n int64) error {
		if free() < 6-n {
			return syscall.ENOSPC
		}
		return nil
	}
	res, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	if e != nil || res.Size != 6 {
		t.Fatal(e, res)
	}
}
