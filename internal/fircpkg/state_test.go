package fircpkg

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// newRoot — корень установки с пустым каталогом opkg.
func newRoot(t *testing.T) string {
	t.Helper()
	root := t.TempDir()
	if err := os.MkdirAll(filepath.Join(root, opkgInfoDir), 0o755); err != nil {
		t.Fatal(err)
	}
	return root
}

func writeFile(t *testing.T, root, p, content string) {
	t.Helper()
	full := filepath.Join(root, p)
	if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func writeInfo(t *testing.T, root, name, content string) {
	t.Helper()
	writeFile(t, root, filepath.Join(opkgInfoDir, name), content)
}

func setMinVersion(t *testing.T, v string) {
	t.Helper()
	old := MinVersion
	MinVersion = v
	t.Cleanup(func() { MinVersion = old })
}

func detect(t *testing.T, root string) Info {
	t.Helper()
	info, err := NewDetector(root).Detect()
	if err != nil {
		t.Fatalf("Detect: %v", err)
	}
	return info
}

func TestDetect_Absent(t *testing.T) {
	t.Parallel()
	root := newRoot(t)
	writeInfo(t, root, "curl.list", "/opt/bin/curl\n")
	if got := detect(t, root); got.State != StateAbsent {
		t.Fatalf("State = %q, want absent", got.State)
	}
}

func TestDetect_Ready(t *testing.T) {
	setMinVersion(t, "0.9.0")
	root := newRoot(t)
	writeInfo(t, root, "firc.list", "/opt/sbin/fircd\t0755\n")
	writeInfo(t, root, "firc.control", "Package: firc\nVersion: 0.9.0-1\nArchitecture: mipsel-3.4\n")
	writeFile(t, root, "/opt/sbin/fircd", "bin")
	got := detect(t, root)
	if got.State != StateReady || got.Version != "0.9.0-1" {
		t.Fatalf("got %+v, want ready 0.9.0-1", got)
	}
}

func TestDetect_UnsupportedOlder(t *testing.T) {
	setMinVersion(t, "0.9.0")
	root := newRoot(t)
	writeInfo(t, root, "firc.list", "/opt/sbin/fircd\t0755\n")
	writeInfo(t, root, "firc.control", "Package: firc\nVersion: 0.8.5-1\n")
	got := detect(t, root)
	if got.State != StateUnsupported || got.Version != "0.8.5-1" {
		t.Fatalf("got %+v, want unsupported 0.8.5-1", got)
	}
	if !strings.Contains(got.Reason, "0.8.5-1") || !strings.Contains(got.Reason, "0.9.0") {
		t.Fatalf("Reason %q must name both versions", got.Reason)
	}
}

func TestDetect_UnsupportedBinaryWithoutPackage(t *testing.T) {
	t.Parallel()
	root := newRoot(t)
	writeFile(t, root, "/opt/bin/fircd", "bin")
	got := detect(t, root)
	if got.State != StateUnsupported || got.Reason == "" {
		t.Fatalf("got %+v, want unsupported with reason", got)
	}
}

func TestDetect_UnreadableInfoDirIsError(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	// Файл на месте каталога: ReadDir падает и под root, в отличие от chmod 000.
	writeFile(t, root, opkgInfoDir, "")
	if info, err := NewDetector(root).Detect(); err == nil {
		t.Fatalf("Detect = %+v, nil; want error", info)
	}
}

func TestSupported(t *testing.T) {
	t.Parallel()
	cases := []struct {
		version, min string
		want         bool
	}{
		{"0.9.0", "0.9.0", true},
		{"0.9.0-2", "0.9.0", true},
		{"0.10.0", "0.9.9", true},
		{"0.8.6~git", "0.8.6", false},
		{"0.8.6~git", "0.8.5", true},
		{"0.8.5", "0.9.0", false},
		{"", "0", false},
		{"", "0.9.0", false},
	}
	for _, c := range cases {
		if got := Supported(c.version, c.min); got != c.want {
			t.Errorf("Supported(%q, %q) = %v, want %v", c.version, c.min, got, c.want)
		}
	}
}

// Минимальная версия — 0.10.0: вендорная копия UI (firc-ui) — с этого выпуска.
// Демон 0.9.x отвергает её PUT /tunnels целиком («unknown key»: select,
// interrupt, checkUrls…), а PUT /groups принимает и молча сбрасывает «скачивать
// через группу» у всех списков (viaGroup → fetchVia); сборки main до него (~git)
// младше выпуска и не проходят.
func TestMinVersion_Pinned(t *testing.T) {
	if MinVersion != "0.10.0" {
		t.Fatalf("MinVersion = %q, want 0.10.0", MinVersion)
	}
	for v, want := range map[string]bool{
		"0.9.1-1":                             false,
		"0.9.2-1":                             false,
		"0.10.0~git20261220140241.4eefeb08-1": false,
		"0.10.0-1":                            true,
		"0.10.1-1":                            true,
	} {
		if got := Supported(v, MinVersion); got != want {
			t.Errorf("Supported(%q) = %v, want %v", v, got, want)
		}
	}
}
