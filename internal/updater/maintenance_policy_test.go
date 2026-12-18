package updater

import (
	"context"
	"os"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func TestAutoDisabledDuringIndex(t *testing.T) {
	s := New("1.0.0", newAutoInstallTestSettings(t, true), nil, t.TempDir(), nil)
	n := 0
	d := managerUpdateDownloader(t, "9.9.9", func(context.Context, downloader.FileRequest) (downloader.FileResult, error) {
		n++
		return downloader.FileResult{}, os.ErrInvalid
	})
	read := d.readAllFn
	d.readAllFn = func(c context.Context, r downloader.Request) ([]byte, downloader.ResponseMeta, error) {
		if e := s.settings.Update(func(v *storage.Settings) error { v.Updates.AutoInstallEnabled = false; return nil }); e != nil {
			t.Fatal(e)
		}
		return read(c, r)
	}
	s.SetDownloader(d)
	s.runAutoInstallActions(context.Background())
	if n != 0 || s.autoAllowed() == nil || s.readAutoInstallMarker() != nil {
		t.Fatal(n, s.readAutoInstallMarker())
	}
}

func TestSharedMaintenanceConflict(t *testing.T) {
	c := context.Background()
	dir := t.TempDir()
	old := maintenance.Default
	maintenance.Configure(dir)
	defer func() { maintenance.Default = old }()
	s := New("1.0.0", nil, nil, dir, nil)
	n := 0
	d := managerUpdateDownloader(t, "9.9.9", func(context.Context, downloader.FileRequest) (downloader.FileResult, error) {
		n++
		return downloader.FileResult{}, os.ErrInvalid
	})
	s.SetDownloader(d)
	id := s.CheckNow(c).CandidateID
	_, end, e := maintenance.Default.Begin(c, true)
	if e != nil {
		t.Fatal(e)
	}
	for i := range 3 {
		if i == 2 {
			end()
		}
		_, e = s.ApplyCandidate(c, id)
		busy, frame, _, op := s.UpgradeState()
		if busy || frame != nil || op != "" || (i < 2 && (e != ErrMaintenanceBusy || n != 0)) || (i == 2 && n != 1) {
			t.Fatal(i, e, busy, frame, op, n)
		}
	}
}

func TestDisableWhileDownloadingPreservesPreviousAttempt(t *testing.T) {
	s := New("1.0.0", newAutoInstallTestSettings(t, true), nil, t.TempDir(), nil)
	s.writeAutoInstallMarker(&autoInstallMarker{ToVersion: "previous"})
	calls := 0
	d := managerUpdateDownloader(t, "9.9.9", func(context.Context, downloader.FileRequest) (downloader.FileResult, error) {
		calls++
		if err := s.settings.Update(func(v *storage.Settings) error { v.Updates.AutoInstallEnabled = false; return nil }); err != nil {
			t.Fatal(err)
		}
		return downloader.FileResult{}, os.ErrInvalid
	})
	s.SetDownloader(d)
	s.runAutoInstallActions(context.Background())
	if marker := s.readAutoInstallMarker(); calls != 1 || marker == nil || marker.ToVersion != "previous" {
		t.Fatal(calls, marker)
	}
}
