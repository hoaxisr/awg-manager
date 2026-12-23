package updater

import (
	"context"
	"errors"
	"path/filepath"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/logging"
)

func TestServiceApplyUpgrade_ResetsUpgradingAfterDownloadError(t *testing.T) {
	svc := &Service{
		downloader: &fakeDownloader{
			downloadFileFn: func(context.Context, downloader.FileRequest) (downloader.FileResult, error) {
				return downloader.FileResult{}, errors.New("download failed")
			},
		},
		cached: &UpdateInfo{
			DownloadURL: "http://repo.local/awg-manager_2.12.0_aarch64-3.10-kn.ipk",
			SHA256:      fakeIPKSum,
			CheckedAt:   time.Now(),
		},
	}

	err1 := svc.ApplyUpgrade(context.Background(), "")
	if err1 == nil || !strings.Contains(err1.Error(), "download IPK") {
		t.Fatalf("first ApplyUpgrade error = %v, want download error", err1)
	}
	err2 := svc.ApplyUpgrade(context.Background(), "")
	if err2 == nil || !strings.Contains(err2.Error(), "download IPK") {
		t.Fatalf("second ApplyUpgrade error = %v, want download error (not ErrUpgradeInProgress)", err2)
	}
}

func TestServiceApplyUpgrade_NoDownloadURLDoesNotSetUpgrading(t *testing.T) {
	svc := &Service{
		downloader: newDefaultDownloader(),
	}

	err1 := svc.ApplyUpgrade(context.Background(), "")
	if !errors.Is(err1, ErrCheckRequired) {
		t.Fatalf("first ApplyUpgrade error = %v, want ErrCheckRequired", err1)
	}
	err2 := svc.ApplyUpgrade(context.Background(), "")
	if !errors.Is(err2, ErrCheckRequired) {
		t.Fatalf("second ApplyUpgrade error = %v, want ErrCheckRequired (not ErrUpgradeInProgress)", err2)
	}
}

// Ставится ровно та версия, которую подтвердил человек.
func TestApplyUpgrade_OnlyConfirmedVersion(t *testing.T) {
	var installed []string
	oldStart := startDetachedUpgrade
	startDetachedUpgrade = func(ipkPath, version string, done func(error)) error {
		installed = append(installed, version+" "+filepath.Base(ipkPath))
		done(nil)
		return nil
	}
	t.Cleanup(func() { startDetachedUpgrade = oldStart })
	svc := &Service{
		downloader: &fakeDownloader{downloadFileFn: fakeIPKDownload(t)},
		cached:     &UpdateInfo{LatestVersion: "2.22.3", DownloadURL: "http://repo.local/awg-manager_2.22.3.ipk", SHA256: fakeIPKSum},
	}

	if err := svc.ApplyUpgrade(context.Background(), "2.22.2"); !errors.Is(err, ErrVersionChanged) {
		t.Fatalf("err = %v, want ErrVersionChanged", err)
	}
	if len(installed) != 0 || svc.isUpgrading() {
		t.Fatalf("installed %v, upgrading %v после отказа", installed, svc.isUpgrading())
	}
	for _, v := range []string{"2.22.3", ""} {
		if err := svc.ApplyUpgrade(context.Background(), v); err != nil {
			t.Fatalf("version %q: %v", v, err)
		}
	}
	if len(installed) != 2 || installed[0] != "2.22.3 awg-manager_2.22.3.ipk" {
		t.Fatalf("installed = %v", installed)
	}
}

// «Идёт обновление» держится, пока жив скрипт, сколько бы он ни шёл, и
// снимается при любом его исходе.
func TestApplyUpgrade_FlagLivesWithScript(t *testing.T) {
	oldStart := startDetachedUpgrade
	t.Cleanup(func() { startDetachedUpgrade = oldStart })
	download := fakeIPKDownload(t)
	for name, exit := range map[string]error{"успех": nil, "отказ": errors.New("exit status 1")} {
		synctest.Test(t, func(t *testing.T) {
			var finish func(error)
			startDetachedUpgrade = func(_, _ string, done func(error)) error { finish = done; return nil }
			svc := &Service{
				downloader: &fakeDownloader{downloadFileFn: download},
				cached:     &UpdateInfo{DownloadURL: "http://repo.local/awg-manager_2.22.3.ipk", SHA256: fakeIPKSum},
				appLog:     logging.NewScopedLogger(nil, logging.GroupSystem, logging.SubUpdate),
			}
			if err := svc.ApplyUpgrade(context.Background(), ""); err != nil {
				t.Fatal(err)
			}
			time.Sleep(time.Hour)
			if err := svc.ApplyUpgrade(context.Background(), ""); !errors.Is(err, ErrUpgradeInProgress) {
				t.Fatalf("%s: вторая установка при живом скрипте: err = %v", name, err)
			}
			finish(exit)
			if svc.isUpgrading() {
				t.Fatalf("%s: флаг остался после конца скрипта", name)
			}
		})
	}
}

// Скрипт не запустился (ошибка или паника) — флаг не остаётся навсегда.
func TestApplyUpgrade_FlagClearedWhenScriptNotStarted(t *testing.T) {
	oldStart := startDetachedUpgrade
	t.Cleanup(func() { startDetachedUpgrade = oldStart })
	svc := &Service{
		downloader: &fakeDownloader{downloadFileFn: fakeIPKDownload(t)},
		cached:     &UpdateInfo{DownloadURL: "http://repo.local/awg-manager_2.22.3.ipk", SHA256: fakeIPKSum},
	}
	startDetachedUpgrade = func(string, string, func(error)) error { return errors.New("fork failed") }
	if err := svc.ApplyUpgrade(context.Background(), ""); err == nil || svc.isUpgrading() {
		t.Fatalf("err = %v, upgrading = %v", err, svc.isUpgrading())
	}
	startDetachedUpgrade = func(string, string, func(error)) error { panic("boom") }
	func() {
		defer func() { _ = recover() }()
		_ = svc.ApplyUpgrade(context.Background(), "")
	}()
	if svc.isUpgrading() {
		t.Fatal("флаг остался после паники")
	}
}

// Проверка ещё не прошла или упала: другой версии нет, нужна сама проверка.
func TestApplyUpgrade_NoCheckResultIsNotVersionChange(t *testing.T) {
	for name, cached := range map[string]*UpdateInfo{"кэш пуст": nil, "проверка упала": {Error: "timeout"}} {
		svc := &Service{cached: cached}
		err := svc.ApplyUpgrade(context.Background(), "2.22.2")
		if !errors.Is(err, ErrCheckRequired) {
			t.Errorf("%s: err = %v", name, err)
		}
	}
}

// Отданный результат проверки не меняется под читающим его запросом.
func TestCachedInfoIsCopy(t *testing.T) {
	svc := &Service{cached: &UpdateInfo{LatestVersion: "2.22.2"}}
	got := svc.GetCached()
	got.Checking = true
	if svc.cached.Checking {
		t.Fatal("GetCached отдал сам кэш")
	}

	svc = New("2.22.1", nil, nil, t.TempDir(), nil)
	svc.SetDownloader(&fakeDownloader{readAllFn: func(context.Context, downloader.Request) ([]byte, downloader.ResponseMeta, error) {
		return nil, downloader.ResponseMeta{}, errors.New("no network")
	}})
	got = svc.CheckNow(context.Background())
	got.Checking = true
	if svc.cached.Checking {
		t.Fatal("CheckNow отдал сам кэш")
	}
}
