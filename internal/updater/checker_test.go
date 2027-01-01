package updater

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"runtime"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/sys/opkg"
)

// --- archSuffix sanity check (the function lives in repo.go now) ---

func TestArchSuffix(t *testing.T) {
	got := archSuffix()
	switch runtime.GOARCH {
	case "mipsle":
		if got != "mipsel-3.4" {
			t.Errorf("archSuffix() = %q, want mipsel-3.4", got)
		}
	case "mips":
		if got != "mips-3.4" {
			t.Errorf("archSuffix() = %q, want mips-3.4", got)
		}
	case "arm64":
		if got != "aarch64-3.10" {
			t.Errorf("archSuffix() = %q, want aarch64-3.10", got)
		}
	default:
		if got != runtime.GOARCH {
			t.Errorf("archSuffix() = %q, want %q (fallback)", got, runtime.GOARCH)
		}
	}
}

// --- Check with mock HTTP server returning gzipped Packages ---

// newMockEntwareServer returns an httptest server that serves gzipped Packages
// content for any /<arch>/Packages.gz path. statusCode is the response code
// (use 200 for success cases). packagesContent is the plain (un-gzipped) text
// of the index — gzipBytes is applied here to match the real server.
func newMockEntwareServer(t *testing.T, packagesContent string, statusCode int) *httptest.Server {
	gzData := gzipBytes(t, packagesContent)
	return httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/octet-stream")
		w.WriteHeader(statusCode)
		if statusCode == http.StatusOK {
			w.Write(gzData)
		}
	}))
}

// withMockRepo points entwareRepoURL at srv.URL for the duration of the test.
func withMockRepo(t *testing.T, srv *httptest.Server) {
	t.Helper()
	old := entwareRepoURL
	entwareRepoURL = srv.URL
	t.Cleanup(func() { entwareRepoURL = old })
}

func TestCheck_UpdateAvailable(t *testing.T) {
	arch := archSuffix()
	ipkName := "awg-manager_9.9.9_" + arch + "-kn.ipk"
	body := "Package: awg-manager\nVersion: 9.9.9\nFilename: " + ipkName + "\n"

	srv := newMockEntwareServer(t, body, http.StatusOK)
	defer srv.Close()
	withMockRepo(t, srv)

	info := checkWithDownloader(context.Background(), "2.0.0", newDefaultDownloader(), nil)

	if !info.Available {
		t.Fatal("expected Available=true")
	}
	if info.LatestVersion != "9.9.9" {
		t.Errorf("LatestVersion = %q, want 9.9.9", info.LatestVersion)
	}
	wantURL := srv.URL + "/" + archSuffixToRepoDir(arch) + "/" + ipkName
	if info.DownloadURL != wantURL {
		t.Errorf("DownloadURL = %q, want %q", info.DownloadURL, wantURL)
	}
	if info.Error != "" {
		t.Errorf("unexpected error: %s", info.Error)
	}
}

func TestCheck_PicksHighestOfMultipleBlocks(t *testing.T) {
	arch := archSuffix()
	body := `Package: awg-manager
Version: 2.6.5
Filename: awg-manager_2.6.5_` + arch + `-kn.ipk

Package: awg-manager
Version: 2.7.10
Filename: awg-manager_2.7.10_` + arch + `-kn.ipk

Package: awg-manager
Version: 2.7.3
Filename: awg-manager_2.7.3_` + arch + `-kn.ipk
`
	srv := newMockEntwareServer(t, body, http.StatusOK)
	defer srv.Close()
	withMockRepo(t, srv)

	info := checkWithDownloader(context.Background(), "2.0.0", newDefaultDownloader(), nil)
	if !info.Available {
		t.Fatal("expected Available=true")
	}
	if info.LatestVersion != "2.7.10" {
		t.Errorf("LatestVersion = %q, want 2.7.10", info.LatestVersion)
	}
}

func TestCheck_AlreadyUpToDate(t *testing.T) {
	arch := archSuffix()
	body := "Package: awg-manager\nVersion: 2.3.11\nFilename: awg-manager_2.3.11_" + arch + "-kn.ipk\n"

	srv := newMockEntwareServer(t, body, http.StatusOK)
	defer srv.Close()
	withMockRepo(t, srv)

	info := checkWithDownloader(context.Background(), "2.3.11", newDefaultDownloader(), nil)
	if info.Available {
		t.Fatal("expected Available=false (same version)")
	}
	if info.Error != "" {
		t.Errorf("unexpected error: %s", info.Error)
	}
}

func TestCheck_BuildRevisionSameAsRepoRelease(t *testing.T) {
	arch := archSuffix()
	body := "Package: awg-manager\nVersion: 2.11.2\nFilename: awg-manager_2.11.2_" + arch + "-kn.ipk\n"

	srv := newMockEntwareServer(t, body, http.StatusOK)
	defer srv.Close()
	withMockRepo(t, srv)

	info := checkWithDownloader(context.Background(), "2.11.2+r70", newDefaultDownloader(), nil)
	if info.Available {
		t.Fatal("expected Available=false when repo release matches base of build revision")
	}
	if info.LatestVersion != "" {
		t.Errorf("LatestVersion = %q, want empty", info.LatestVersion)
	}
}

func TestCheck_NewerThanRepo(t *testing.T) {
	arch := archSuffix()
	body := "Package: awg-manager\nVersion: 2.3.10\nFilename: awg-manager_2.3.10_" + arch + "-kn.ipk\n"

	srv := newMockEntwareServer(t, body, http.StatusOK)
	defer srv.Close()
	withMockRepo(t, srv)

	info := checkWithDownloader(context.Background(), "2.3.11", newDefaultDownloader(), nil)
	if info.Available {
		t.Fatal("expected Available=false (current is newer)")
	}
}

func TestCheck_PackageMissing(t *testing.T) {
	body := "Package: curl\nVersion: 8.0.1\nFilename: curl_8.0.1.ipk\n"

	srv := newMockEntwareServer(t, body, http.StatusOK)
	defer srv.Close()
	withMockRepo(t, srv)

	info := checkWithDownloader(context.Background(), "2.0.0", newDefaultDownloader(), nil)
	if info.Available {
		t.Fatal("expected Available=false when package not found in index")
	}
	if info.Error == "" {
		t.Fatal("expected error mentioning missing package")
	}
}

func TestCheck_HTTPError(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusInternalServerError)
		w.Write([]byte("internal error"))
	}))
	defer srv.Close()
	withMockRepo(t, srv)

	info := checkWithDownloader(context.Background(), "2.0.0", newDefaultDownloader(), nil)
	if info.Available {
		t.Fatal("expected Available=false on HTTP 500")
	}
	if info.Error == "" {
		t.Fatal("expected error message")
	}
}

// Роутер с последней тестовой сборкой получает выпуск из общего каталога.
func TestCheck_DevBuildGetsRelease(t *testing.T) {
	archDir := archSuffixToRepoDir(archSuffix())
	ipk := "awg-manager_2.22.3_" + archSuffix() + "-kn.ipk"
	packages := "Package: awg-manager\nVersion: 2.22.3\nFilename: " + ipk + "\n"
	dl := &fakeDownloader{
		readAllFn: func(_ context.Context, req downloader.Request) ([]byte, downloader.ResponseMeta, error) {
			if want := entwareRepoURL + "/" + archDir + "/Packages.gz"; req.URL != want {
				t.Errorf("index URL = %q, want %q", req.URL, want)
			}
			return gzipBytes(t, packages), downloader.ResponseMeta{StatusCode: http.StatusOK}, nil
		},
	}
	info := checkWithDownloader(context.Background(), "2.22.2+r1", dl, nil)
	if want := entwareRepoURL + "/" + archDir + "/" + ipk; !info.Available || info.DownloadURL != want {
		t.Fatalf("info = %+v, want %q", info, want)
	}
}

// Имя файла firc в репозитории — как на стенде 10.12; проверка имени раньше
// знала только awg-manager_ и awgmautolist_ и роняла «Обновить» firc.
func TestDownloadPackage_StableFirc(t *testing.T) {
	arch := archSuffix()
	ipk := "firc_0.9.1-1_entware_" + arch + "_kn.ipk"
	packages := "Package: firc\nVersion: 0.9.1-1\nFilename: " + ipk + "\nSHA256sum: " + fakeIPKSum + "\n"
	var fileReq downloader.FileRequest
	download := fakeIPKDownload(t)
	dl := &fakeDownloader{
		readAllFn: func(_ context.Context, _ downloader.Request) ([]byte, downloader.ResponseMeta, error) {
			return gzipBytes(t, packages), downloader.ResponseMeta{StatusCode: http.StatusOK}, nil
		},
		downloadFileFn: func(ctx context.Context, req downloader.FileRequest) (downloader.FileResult, error) {
			fileReq = req
			return download(ctx, req)
		},
	}
	svc := &Service{downloader: dl}
	path, err := svc.DownloadPackage(context.Background(), "firc")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasSuffix(fileReq.URL, "/"+ipk) || path != downloadDir+"/"+ipk {
		t.Fatalf("URL=%q path=%q", fileReq.URL, path)
	}
}

// Без контрольной суммы в индексе пакет не скачивается — ни панель, ни модули.
func TestDownloadPackage_RefusesWithoutChecksum(t *testing.T) {
	packages := "Package: firc\nVersion: 0.9.1-1\nFilename: firc_0.9.1-1.ipk\n"
	svc := &Service{downloader: &fakeDownloader{
		readAllFn: func(_ context.Context, _ downloader.Request) ([]byte, downloader.ResponseMeta, error) {
			return gzipBytes(t, packages), downloader.ResponseMeta{StatusCode: http.StatusOK}, nil
		},
		downloadFileFn: func(_ context.Context, _ downloader.FileRequest) (downloader.FileResult, error) {
			t.Error("пакет без суммы скачан")
			return downloader.FileResult{}, nil
		},
	}}
	if _, err := svc.DownloadPackage(context.Background(), "firc"); !errors.Is(err, opkg.ErrNoChecksum) || !strings.Contains(err.Error(), "firc") {
		t.Fatalf("err = %v, want отказ с причиной", err)
	}
}

// Индекс, подсунувший под именем пакета чужой файл, отвергается.
func TestDownloadPackage_RejectsForeignFilename(t *testing.T) {
	packages := "Package: firc\nVersion: 0.9.1-1\nFilename: awg-manager_9.9.9_x.ipk\nSHA256sum: " + fakeIPKSum + "\n"
	dl := &fakeDownloader{
		readAllFn: func(_ context.Context, _ downloader.Request) ([]byte, downloader.ResponseMeta, error) {
			return gzipBytes(t, packages), downloader.ResponseMeta{StatusCode: http.StatusOK}, nil
		},
		downloadFileFn: func(_ context.Context, _ downloader.FileRequest) (downloader.FileResult, error) {
			t.Fatal("foreign file downloaded")
			return downloader.FileResult{}, nil
		},
	}
	svc := &Service{downloader: dl}
	if _, err := svc.DownloadPackage(context.Background(), "firc"); err == nil {
		t.Fatal("want error for foreign filename")
	}
}

// F998: версия стороннего пакета (firc) — тем же разбором Packages.gz, по
// стабильному каналу и без заголовков статистики панели.
func TestLatestPackageVersion(t *testing.T) {
	body := "Package: awg-manager\nVersion: 9.9.9\nFilename: a.ipk\n\nPackage: firc\nVersion: 0.9.0-1\nFilename: firc_0.9.0-1.ipk\n\nPackage: firc\nVersion: 0.8.8-1\nFilename: firc_0.8.8-1.ipk\n"
	srv := newMockEntwareServer(t, body, http.StatusOK)
	defer srv.Close()
	withMockRepo(t, srv)
	s := &Service{downloader: newDefaultDownloader()}
	v, err := s.LatestPackageVersion(context.Background(), "firc")
	if err != nil || v != "0.9.0-1" {
		t.Fatalf("v=%q err=%v", v, err)
	}
}
