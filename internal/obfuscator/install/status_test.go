package install

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"os"
	"path/filepath"
	"testing"
)

// fakeDownloader кладёт заданное содержимое по запрошенному пути.
type fakeDownloader struct {
	body  string
	calls int
}

func (f *fakeDownloader) DownloadFile(_ context.Context, _, dest string, _ int64) error {
	f.calls++
	return os.WriteFile(dest, []byte(f.body), 0o644)
}

// newTestService — сервис, чьи бинари лежат во временном каталоге, а пин
// obf-phobos подменён под содержимое body.
func newTestService(t *testing.T, d Deps, body string) *Service {
	t.Helper()
	s := New(d)
	sum := sha256.Sum256([]byte(body))
	for name, sub := range s.subs {
		sub.bin = filepath.Join(t.TempDir(), "awgm-wg-obfuscator-"+name)
		sub.spec = &BinarySpec{Version: "9.9", URL: "http://x/" + name, SHA256: hex.EncodeToString(sum[:]), Size: int64(len(body))}
	}
	return s
}

func writeBin(t *testing.T, path, body string) {
	t.Helper()
	if err := os.WriteFile(path, []byte(body), 0o755); err != nil {
		t.Fatal(err)
	}
}

func TestStatus_NotInstalled(t *testing.T) {
	s := newTestService(t, Deps{Downloader: &fakeDownloader{}}, "bin")
	st, err := s.Status("obf-phobos")
	if err != nil {
		t.Fatal(err)
	}
	want := Status{InstallAvailable: true, InstallVersion: "9.9", UpdateAvailable: true}
	if st != want {
		t.Fatalf("got %+v, want %+v", st, want)
	}
}

func TestStatus_InstalledMatchesPin(t *testing.T) {
	s := newTestService(t, Deps{Downloader: &fakeDownloader{}}, "bin")
	writeBin(t, s.subs["obf-phobos"].bin, "bin")
	st, _ := s.Status("obf-phobos")
	want := Status{BinariesPresent: true, InstallAvailable: true, InstallVersion: "9.9", InstalledVersion: "9.9"}
	if st != want {
		t.Fatalf("got %+v, want %+v", st, want)
	}
}

func TestStatus_StaleBinaryOffersUpdate(t *testing.T) {
	s := newTestService(t, Deps{Downloader: &fakeDownloader{}}, "bin")
	writeBin(t, s.subs["obf-phobos"].bin, "old")
	st, _ := s.Status("obf-phobos")
	if !st.BinariesPresent || !st.UpdateAvailable || st.InstalledVersion != "" {
		t.Fatalf("протухший бинарь: %+v", st)
	}
}

func TestStatus_NoDownloaderNoInstall(t *testing.T) {
	s := newTestService(t, Deps{}, "bin")
	if st, _ := s.Status("obf-phobos"); st.InstallAvailable {
		t.Fatalf("без загрузчика установка недоступна: %+v", st)
	}
}

func TestStatus_UnknownSubsystem(t *testing.T) {
	if _, err := newTestService(t, Deps{}, "bin").Status("nope"); err == nil {
		t.Fatal("ждали отказ")
	}
}

func TestStatus_InstancesAndBusy(t *testing.T) {
	s := newTestService(t, Deps{InstanceCount: func(name string) (int, error) {
		if name == "obf-phobos" {
			return 2, nil
		}
		return 0, nil
	}}, "bin")
	if st, _ := s.Status("obf-phobos"); st.Instances != 2 || st.Installing {
		t.Fatalf("got %+v", st)
	}
	sub := s.subs["obf-phobos"]
	sub.installMu.Lock()
	st, _ := s.Status("obf-phobos")
	sub.installMu.Unlock()
	if !st.Installing {
		t.Fatalf("установка идёт, а Installing=false: %+v", st)
	}
}

func TestEnsureInstalled_DownloadsStale(t *testing.T) {
	d := &fakeDownloader{body: "bin"}
	s := newTestService(t, Deps{Downloader: d}, "bin")
	path, err := s.EnsureInstalled(context.Background(), "obf-phobos")
	if err != nil || path != s.subs["obf-phobos"].bin || d.calls != 1 {
		t.Fatalf("path=%q err=%v calls=%d", path, err, d.calls)
	}
	// Совпавший бинарь не качается заново.
	if _, err := s.EnsureInstalled(context.Background(), "obf-phobos"); err != nil || d.calls != 1 {
		t.Fatalf("повторная докачка: err=%v calls=%d", err, d.calls)
	}
}

func TestUninstall_RemovesOnlyOwnBinary(t *testing.T) {
	s := newTestService(t, Deps{InstanceCount: func(string) (int, error) { return 0, nil }}, "bin")
	a := s.subs["obf-phobos"]
	other := filepath.Join(filepath.Dir(a.bin), "awgm-other")
	writeBin(t, a.bin, "bin")
	writeBin(t, other, "bin")
	if err := s.Uninstall("obf-phobos"); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(a.bin); !os.IsNotExist(err) {
		t.Fatalf("бинарь пережил удаление: %v", err)
	}
	if _, err := os.Stat(other); err != nil {
		t.Fatalf("снесён чужой бинарь: %v", err)
	}
	if err := s.Uninstall("obf-phobos"); err != nil {
		t.Fatalf("повторное удаление обязано быть идемпотентным: %v", err)
	}
}

func TestUninstall_RefusedWhileTunnelsExist(t *testing.T) {
	s := newTestService(t, Deps{InstanceCount: func(string) (int, error) { return 1, nil }}, "bin")
	sub := s.subs["obf-phobos"]
	writeBin(t, sub.bin, "bin")
	if err := s.Uninstall("obf-phobos"); !errors.Is(err, ErrInstancesExist) {
		t.Fatalf("err = %v, ждали ErrInstancesExist", err)
	}
	if _, err := os.Stat(sub.bin); err != nil {
		t.Fatalf("бинарь снесён вопреки гейту: %v", err)
	}
}

func TestUninstall_FailClosed(t *testing.T) {
	t.Run("без счётчика", func(t *testing.T) {
		s := newTestService(t, Deps{}, "bin")
		writeBin(t, s.subs["obf-phobos"].bin, "bin")
		if err := s.Uninstall("obf-phobos"); err == nil {
			t.Fatal("ждали отказ")
		}
		if _, err := os.Stat(s.subs["obf-phobos"].bin); err != nil {
			t.Fatalf("бинарь снесён без гейта: %v", err)
		}
	})
	t.Run("счётчик не прочитался", func(t *testing.T) {
		s := newTestService(t, Deps{InstanceCount: func(string) (int, error) { return 0, errors.New("boom") }}, "bin")
		writeBin(t, s.subs["obf-phobos"].bin, "bin")
		if err := s.Uninstall("obf-phobos"); err == nil {
			t.Fatal("ждали отказ")
		}
		if _, err := os.Stat(s.subs["obf-phobos"].bin); err != nil {
			t.Fatalf("бинарь снесён без ответа гейта: %v", err)
		}
	})
}

type reviewCleaner struct{ fakeDownloader }

func (*reviewCleaner) HasRemainder(p string) bool { _, e := os.Stat(p); return e == nil }
func (*reviewCleaner) DiscardPartial(p string) error {
	e := os.Remove(p)
	if os.IsNotExist(e) {
		return nil
	}
	return e
}
func TestClearOnlyDownload(t *testing.T) {
	n := 1
	s := newTestService(t, Deps{Downloader: &reviewCleaner{}, InstanceCount: func(string) (int, error) { return n, nil }}, "x")
	const key = "obf-phobos"
	bin := s.subs[key].bin
	if e := os.WriteFile(bin+".tmp", []byte("x"), 0600); e != nil {
		t.Fatal(e)
	}
	st, e := s.Status(key)
	if e != nil || !st.HasDownload || s.ClearDownload(key) == nil {
		t.Fatal(st, e)
	}
	n = 0
	if e = s.ClearDownload(key); e != nil {
		t.Fatal(e)
	}
	if e = s.ClearDownload(key); e != nil {
		t.Fatal(e)
	}
	if e = os.WriteFile(bin, []byte("x"), 0755); e != nil {
		t.Fatal(e)
	}
	if s.ClearDownload(key) == nil {
		t.Fatal("stale clear accepted")
	}
	if _, e = os.Stat(bin); e != nil {
		t.Fatal(e)
	}
}
