package downloader

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"testing"
)

func TestChunkedReplacementIgnoresOldHTTPSize(t *testing.T) {
	for _, n := range []int64{0, 4, 8} {
		r := artifactRequest(t, "abcdef")
		r.Resume.ExpectedSize = 0
		r.MaxFileBytes = 16
		p := seed(t, r, "abc")
		meta := p.meta
		meta.HTTPSize = true
		meta.Total = n
		if e := p.save(meta); e != nil {
			t.Fatal(e)
		}
		s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
			w.(http.Flusher).Flush()
			_, _ = io.WriteString(w, "abcdef")
		}))
		r.URL = s.URL
		res, e := NewService(Deps{}).DownloadFile(context.Background(), r)
		s.Close()
		b, err := os.ReadFile(res.Path)
		if e != nil || err != nil || res.Size != 6 || string(b) != "abcdef" {
			t.Fatal(n, res, e, err)
		}
	}
}
