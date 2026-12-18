package updater

import (
	"context"
	"encoding/json"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"strings"
	"sync"
	"testing"
)

func TestAuditCachedRace(t *testing.T) {
	s := New("1", nil, nil, t.TempDir(), nil)
	s.SetDownloader(&fakeDownloader{readAllFn: func(context.Context, downloader.Request) ([]byte, downloader.ResponseMeta, error) {
		return nil, downloader.ResponseMeta{}, context.Canceled
	}})
	s.CheckNow(context.Background())
	var wg sync.WaitGroup
	wg.Add(1)
	go func() {
		defer wg.Done()
		for i := 0; i < 1000; i++ {
			s.CheckNow(context.Background())
		}
	}()
	var n int
	for i := 0; i < 5000; i++ {
		info := s.GetCached()
		_, _ = json.Marshal(info)
		if info.Checking {
			n++
		}
	}
	wg.Wait()
	t.Log(n)
}
func TestCacheIsPrivate(t *testing.T) {
	s := New("1", nil, nil, t.TempDir(), nil)
	s.cached = &UpdateInfo{packageSize: 37}
	s.GetCached().packageSize = 0
	if s.GetCached().packageSize != 37 {
		t.Fatal("shared cache")
	}
}
func TestAuditStamp(t *testing.T) {
	ctx := context.Background()
	s := New("1.0", nil, nil, t.TempDir(), nil)
	var got string
	fn := func(_ context.Context, r downloader.FileRequest) (downloader.FileResult, error) {
		got = r.URL
		return downloader.FileResult{}, context.DeadlineExceeded
	}
	s.SetDownloader(managerUpdateDownloader(t, "2.0.0", fn))
	n := 0
	s.restoring = func() bool {
		n++
		if n == 2 {
			s.SetDownloader(managerUpdateDownloader(t, "3.0.0", fn))
			s.CheckNow(ctx)
		}
		return false
	}
	s.runAutoInstallActions(ctx)
	if !strings.Contains(got, "_2.0.0_") || s.readAutoInstallMarker().ToVersion != "2.0.0" {
		t.Fatal(got)
	}
}
