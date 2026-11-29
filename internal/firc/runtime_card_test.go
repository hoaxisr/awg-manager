package firc

import (
	"context"
	"errors"
	"os"
	"strings"
	"testing"
)

// Панель не смогла поставить из-за места, пакет поставили через opkg: старая
// ошибка не должна висеть на карточке установленного рантайма.
func TestInstallStatus_DropsStaleInstallError(t *testing.T) {
	i, pm, blob := runtimeFixture(t)
	ctx := context.Background()
	i.SetFreeDiskFn(func(string) (int64, bool) { return 1 << 20, true })
	err := i.Install(ctx)
	if !errors.Is(err, ErrInsufficientDisk) || !strings.Contains(err.Error(), "free 1.0 MiB") {
		t.Fatalf("disk error: %v", err)
	}
	if st := i.GetInstallStatus(ctx, nil, false); st.Error == "" {
		t.Fatal("failed install must be reported while nothing is installed")
	}
	if err := pm.Install(ctx, writeFixtureIPK(t, blob)); err != nil {
		t.Fatal(err)
	}
	if st := i.GetInstallStatus(ctx, nil, false); st.State != InstallStateInstalled || st.Error != "" {
		t.Fatalf("stale error: %+v", st)
	}
	// Ошибка следующей операции видна, хотя в журнале лежит старая.
	if err := i.Upgrade(ctx, nil); !errors.Is(err, ErrAlreadyUpToDate) {
		t.Fatalf("upgrade: %v", err)
	}
	if st := i.GetInstallStatus(ctx, nil, false); st.Error != ErrAlreadyUpToDate.Error() {
		t.Fatalf("upgrade error hidden: %q", st.Error)
	}
}

// Хватает двух размеров пакета и 2 МиБ; после установки копий не остаётся.
func TestInstall_FitsSmallStorageAndKeepsNoCopy(t *testing.T) {
	i, _, _ := runtimeFixture(t)
	// Свободное место убывает на размер скачанного, как на роутере.
	i.SetFreeDiskFn(func(string) (int64, bool) {
		free := 2*i.spec.PackageSize + 2<<20
		if st, err := os.Stat(i.rootPath(runtimeCacheDir + "/" + downloadedIPKName)); err == nil {
			free -= st.Size()
		}
		return free, true
	})
	if err := i.Install(context.Background()); err != nil {
		t.Fatal(err)
	}
	if left, _ := os.ReadDir(i.rootPath(runtimeCacheDir)); len(left) != 0 {
		t.Fatalf("left in cache: %v", left)
	}
}
