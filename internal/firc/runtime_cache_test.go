package firc

import (
	"context"
	"os"
	"path/filepath"
	"testing"
)

// Прежние копии IPK стираются, копия настроек от переезда остаётся.
func TestCleanRuntimeCache(t *testing.T) {
	inst := NewOnDemandInstaller("aarch64-3.10", FircBinarySpec{})
	inst.SetPackageLayout(DefaultPackageLayout(t.TempDir()))
	cache := inst.rootPath(runtimeCacheDir)
	for _, d := range []string{filepath.Join(inst.ExternalMigrationBackupDir(), "blobs"), filepath.Join(cache, "stage-1")} {
		if err := os.MkdirAll(d, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	for _, n := range []string{"installed.json", "runtime-aaa.ipk", "verified.ipk"} {
		if err := os.WriteFile(filepath.Join(cache, n), []byte("x"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	inst.cleanRuntimeCache()
	left, err := os.ReadDir(cache)
	if err != nil || len(left) != 1 || left[0].Name() != "external-migration-backup" {
		t.Fatalf("left in cache: %v (%v)", left, err)
	}
}

// F834: IPK скачан до захвата runtime-лока — загрузка не
// держит лок.
func TestInstallDownloadsBeforeRuntimeLock(t *testing.T) {
	root := t.TempDir()
	blob := []byte("runtime-ipk-bytes")
	spec := FircBinarySpec{Version: "0.7.0-1", PackageURL: "https://example.invalid/runtime.ipk", PackageSHA256: sha256HexBytes(blob), PackageSize: int64(len(blob))}
	inst := NewOnDemandInstaller("aarch64-3.10", spec)
	inst.SetPackageLayout(DefaultPackageLayout(root))
	inst.SetDownloader(&mockFircDownloader{blobs: map[string][]byte{spec.PackageURL: blob}})
	inst.SetFreeDiskFn(func(string) (int64, bool) { return 256 << 20, true })
	ipk := inst.rootPath(runtimeCacheDir + "/" + downloadedIPKName)
	var atLock error = os.ErrNotExist
	inst.SetRuntimeLocker(func() func() {
		atLock = VerifyFileSHA256(ipk, spec.PackageSHA256)
		return func() {}
	})
	_ = inst.Install(context.Background())
	if atLock != nil {
		t.Fatalf("IPK not ready when runtime lock taken: %v", atLock)
	}
}
