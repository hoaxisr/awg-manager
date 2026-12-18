package main

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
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

func TestE1176Adapter(t *testing.T) {
	for _, spare := range []int64{-1, 0, 3} {
		dir := t.TempDir()
		dest := filepath.Join(dir, "awgm-box")
		var calls atomic.Int32
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			n := calls.Add(1)
			t.Log("request", n, r.Header.Get("Range"))
			if n == 2 {
				w.WriteHeader(416)
				return
			}
			w.Header().Set("Content-Length", "6")
			switch n {
			case 1:
				io.WriteString(w, "ab")
			case 3:
				io.WriteString(w, "abcde")
			default:
				io.WriteString(w, "abcdef")
			}
		}))
		spec := installer.BinarySpec{URL: srv.URL, SHA256: fmt.Sprintf("%x", sha256.Sum256([]byte("abcdef"))), Size: 6}
		i := installer.New(dest, "test", spec, nil)
		a := &installerDownloaderAdapter{svc: downloader.NewService(downloader.Deps{})}
		i.SetDownloader(a)
		ctx, cancel := context.WithCancel(context.Background())
		_, e := i.DownloadWithRetry(ctx, nil, func(_, _, _ int64) { cancel() })
		cancel()
		if !errors.Is(e, downloader.ErrPartial) {
			t.Fatal(e)
		}
		i.SetFreeDiskFn(func(string) (int64, bool) {
			paths, _ := filepath.Glob(dir + "/.awgm-part-*/replacement/file.part")
			n := int64(0)
			if len(paths) > 0 {
				if st, e := os.Stat(paths[0]); e == nil {
					n = st.Size()
				}
			}
			return (21 << 20) + 6 + spare - n, true
		})
		p, e := i.Download(context.Background(), nil)
		b, _ := os.ReadFile(p)
		srv.Close()
		if spare < 0 {
			if e == nil || a.PartialBytes(dest+".tmp", spec.SHA256, 6) != 2 {
				t.Fatal(spare, e)
			}
		} else if e != nil || string(b) != "abcdef" {
			t.Fatal(spare, e, string(b))
		}
	}
}
