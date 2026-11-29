package firc

import (
	"context"
	"crypto/sha256"
	"debug/elf"
	"encoding/hex"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"
)

type mockFircDownloader struct {
	blobs map[string][]byte
	errOn string
}

func (m *mockFircDownloader) DownloadFile(_ context.Context, r DownloadFileRequest) (DownloadFileResult, error) {
	if m.errOn != "" {
		return DownloadFileResult{}, errors.New("network failure")
	}
	b, ok := m.blobs[r.URL]
	if !ok {
		return DownloadFileResult{}, errors.New("not found")
	}
	if int64(len(b)) > r.MaxFileBytes {
		return DownloadFileResult{}, errors.New("download limit")
	}
	if err := os.WriteFile(r.DestPath, b, r.Mode); err != nil {
		return DownloadFileResult{}, err
	}
	return DownloadFileResult{Path: r.DestPath, Size: int64(len(b))}, nil
}
func sha256HexBytes(b []byte) string { sum := sha256.Sum256(b); return hex.EncodeToString(sum[:]) }

type mockRuntimePackages struct {
	mu                      sync.Mutex
	root, version           string
	versions                map[string]string
	installs, removes       int
	failInstall, failRemove bool
	failNextInstall         bool
	entered, release        chan struct{}
}

func (m *mockRuntimePackages) Version(_ context.Context, name string) (string, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.versions != nil {
		return m.versions[name], nil
	}
	if name == RuntimePackageName {
		return m.version, nil
	}
	return "", nil
}
func (m *mockRuntimePackages) Refresh(context.Context) error { return nil }

func (m *mockRuntimePackages) Install(ctx context.Context, p string) error {
	m.mu.Lock()
	m.installs++
	fail := m.failInstall
	if m.failNextInstall {
		fail = true
		m.failNextInstall = false
	}
	m.mu.Unlock()
	if m.entered != nil {
		close(m.entered)
		select {
		case <-m.release:
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	if fail {
		return errors.New("opkg install failed")
	}
	entries, err := runtimePackageContents(p, "aarch64-3.10", "0.7.0-1")
	if err != nil {
		return err
	}
	preserved := map[string][]byte{}
	for _, rel := range []string{"opt/etc/firc/firc.conf", "opt/etc/firc/groups.yaml"} {
		if b, err := os.ReadFile(filepath.Join(m.root, rel)); err == nil {
			preserved[rel] = b
		}
	}
	// Simulate opkg replacing existing package-owned files.
	_ = os.Remove(filepath.Join(m.root, "opt/etc/ndm/iflayerchanged.d/100-firc"))
	if err := stageRuntimePayload(entries, m.root); err != nil {
		return err
	}
	for rel, b := range preserved {
		if err := os.WriteFile(filepath.Join(m.root, rel), b, 0600); err != nil {
			return err
		}
	}
	if err := writeOwnRuntimeList(m.root); err != nil {
		return err
	}
	m.mu.Lock()
	m.version = "0.7.0-1"
	if m.versions != nil {
		m.versions[RuntimePackageName] = "0.7.0-1"
	}
	m.mu.Unlock()
	return nil
}
func (m *mockRuntimePackages) Remove(_ context.Context, name string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.removes++
	if m.failRemove {
		return errors.New("opkg remove failed")
	}
	if name != RuntimePackageName {
		return errors.New("wrong package")
	}
	for rel := range runtimePayload {
		if rel == "opt/etc/firc/firc.conf" || rel == "opt/etc/firc/groups.yaml" {
			continue
		}
		if err := os.Remove(filepath.Join(m.root, rel)); err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	if err := removeOwnRuntimeList(m.root); err != nil {
		return err
	}
	m.version = ""
	if m.versions != nil {
		m.versions[RuntimePackageName] = ""
	}
	return nil
}

// writeOwnRuntimeList — то, что делает opkg: список файлов установленного пакета.
func writeOwnRuntimeList(root string) error {
	var list strings.Builder
	for rel := range runtimePayload {
		list.WriteString("/" + rel + "\n")
	}
	p := filepath.Join(root, "opt", "lib", "opkg", "info", RuntimePackageName+".list")
	if err := os.MkdirAll(filepath.Dir(p), 0755); err != nil {
		return err
	}
	return os.WriteFile(p, []byte(list.String()), 0644)
}

func removeOwnRuntimeList(root string) error {
	err := os.Remove(filepath.Join(root, "opt", "lib", "opkg", "info", RuntimePackageName+".list"))
	if os.IsNotExist(err) {
		return nil
	}
	return err
}

func runtimeFixture(t *testing.T) (*OnDemandInstaller, *mockRuntimePackages, []byte) {
	t.Helper()
	source := t.TempDir()
	root := t.TempDir()
	t.Setenv("FIRC_SOURCE_ROOT", source)
	files := map[string]string{
		"LICENSE":                             "GPL-3.0-or-later test fixture\n",
		"files/entware_kn/etc/init.d/S99firc": "#!/bin/sh\n[ -e /opt/etc/firc/.awgm-disabled ] && exit 8\nexit 0\n",
		"files/entware_kn/etc/ndm/netfilter.d/100-firc": "#!/bin/sh\nexit 0\n",
		"files/common/etc/firc/firc.conf":               "configVersion: 0.7.0\n",
		"files/common/etc/firc/groups.yaml":             "groups: []\n",
	}
	for rel, s := range files {
		p := filepath.Join(source, rel)
		if err := os.MkdirAll(filepath.Dir(p), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(s), 0755); err != nil {
			t.Fatal(err)
		}
	}
	fircd := filepath.Join(source, "fircd")
	tun := filepath.Join(source, "tunvless")
	for p, tag := range map[string]string{fircd: "fircd", tun: "tunvless"} {
		if err := os.WriteFile(p, makeMinimalELF(elf.ELFCLASS64, elf.ELFDATA2LSB, elf.EM_AARCH64, tag), 0755); err != nil {
			t.Fatal(err)
		}
	}
	ipk := filepath.Join(source, "runtime.ipk")
	if err := BuildRuntimeIPK(source, fircd, tun, "aarch64-3.10", "0.7.0-1", ipk); err != nil {
		t.Fatal(err)
	}
	b, err := os.ReadFile(ipk)
	if err != nil {
		t.Fatal(err)
	}
	spec := FircBinarySpec{Version: "0.7.0-1", PackageURL: "https://example.invalid/runtime.ipk", PackageSHA256: sha256HexBytes(b), PackageSize: int64(len(b))}
	inst := NewOnDemandInstaller("aarch64-3.10", spec)
	inst.SetPackageLayout(DefaultPackageLayout(root))
	pm := &mockRuntimePackages{root: root}
	inst.SetPackageManager(pm)
	inst.SetDownloader(&mockFircDownloader{blobs: map[string][]byte{spec.PackageURL: b}})
	inst.SetFreeDiskFn(func(string) (int64, bool) { return 256 << 20, true })
	return inst, pm, b
}

func TestOnDemandInstaller_PackagedLifecycle(t *testing.T) {
	i, pm, _ := runtimeFixture(t)
	ctx := context.Background()
	if err := i.Install(ctx); err != nil {
		t.Fatal(err)
	}
	if st := i.GetInstallStatus(ctx, nil, false); st.State != InstallStateInstalled || st.InstalledVersion != "0.7.0-1" {
		t.Fatalf("status: %+v", st)
	}
	config := []byte("user configuration\n")
	if err := os.WriteFile(i.layout.ConfigFile, config, 0600); err != nil {
		t.Fatal(err)
	}
	if err := i.Uninstall(ctx, nil, false, false); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(i.layout.ConfigFile); string(b) != string(config) {
		t.Fatal("config lost")
	}
	if err := i.Install(ctx); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(i.layout.ConfigFile); string(b) != string(config) {
		t.Fatal("reinstall overwrote config")
	}
	if pm.installs != 2 || pm.removes != 1 {
		t.Fatal("wrong package operations")
	}
}

func TestOnDemandInstaller_VerificationPrecedesOpkg(t *testing.T) {
	i, pm, _ := runtimeFixture(t)
	i.spec.PackageSHA256 = strings.Repeat("0", 64)
	if err := i.Install(context.Background()); !errors.Is(err, ErrSHA256Mismatch) {
		t.Fatalf("checksum: %v", err)
	}
	if pm.installs != 0 {
		t.Fatal("unverified artifact installed")
	}
	i.spec.PackageURL = "http://example.invalid/runtime.ipk"
	if err := i.Install(context.Background()); !errors.Is(err, ErrReleaseUnavailable) {
		t.Fatalf("URL: %v", err)
	}
}

func TestOnDemandInstaller_InterruptedOperationRequiresRecovery(t *testing.T) {
	i, pm, _ := runtimeFixture(t)
	pm.failInstall = true
	if err := i.Install(context.Background()); err == nil {
		t.Fatal("expected package failure")
	}
	fresh := NewOnDemandInstaller(i.arch, i.spec)
	fresh.SetPackageLayout(i.layout)
	fresh.SetPackageManager(pm)
	if st := fresh.GetInstallStatus(context.Background(), nil, false); st.State != InstallStateRecoveryNeeded {
		t.Fatalf("lost recovery journal: %+v", st)
	}
	pm.failInstall = false
	if err := i.Install(context.Background()); err != nil {
		t.Fatal(err)
	}
	if st := i.GetInstallStatus(context.Background(), nil, false); st.State != InstallStateInstalled {
		t.Fatalf("repair failed: %+v", st)
	}
}

func TestOnDemandInstaller_AsyncReservation(t *testing.T) {
	i, pm, _ := runtimeFixture(t)
	pm.entered = make(chan struct{})
	pm.release = make(chan struct{})
	if err := i.StartInstall(); err != nil {
		t.Fatal(err)
	}
	select {
	case <-pm.entered:
	case <-time.After(10 * time.Second):
		t.Fatal("job did not start")
	}
	if err := i.StartInstall(); !errors.Is(err, ErrInstallBusy) {
		close(pm.release)
		t.Fatalf("second job accepted: %v", err)
	}
	close(pm.release)
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if !i.GetInstallStatus(context.Background(), nil, false).Busy {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("job remained busy")
}

func TestOnDemandInstaller_ActiveAndDependenciesRefuseMutation(t *testing.T) {
	i, pm, _ := runtimeFixture(t)
	ctx := context.Background()
	if err := i.Install(ctx); err != nil {
		t.Fatalf("initial install: %v", err)
	}
	i.SetEngineActiveChecker(func() bool { return true })
	if err := i.Install(ctx); !errors.Is(err, ErrFircActive) {
		t.Fatalf("active upgrade/install while healthy: %v", err)
	}
	if err := i.Uninstall(ctx, nil, false, false); !errors.Is(err, ErrFircActive) {
		t.Fatalf("active uninstall: %v", err)
	}
	i.SetEngineActiveChecker(func() bool { return false })
	i.SetTunvlessRunningChecker(func(context.Context) bool { return true })
	if err := i.Uninstall(ctx, nil, false, false); !errors.Is(err, ErrTunvlessRunning) {
		t.Fatalf("running tunnel: %v", err)
	}
	if pm.installs != 1 || pm.removes != 0 {
		t.Fatalf("unexpected package mutation: installs=%d removes=%d", pm.installs, pm.removes)
	}
}

func TestOnDemandInstaller_ActiveEngineAllowsInstallAndRepairWhenStoppedAndBroken(t *testing.T) {
	ctx := context.Background()

	// 1. Active engine + stopped + not_installed -> Install succeeds.
	instMissing, pmMissing, _ := runtimeFixture(t)
	instMissing.SetEngineActiveChecker(func() bool { return true })
	instMissing.SetFircRunningChecker(func(context.Context) bool { return false })
	instMissing.SetTunvlessRunningChecker(func(context.Context) bool { return false })
	if err := instMissing.Install(ctx); err != nil {
		t.Fatalf("active+stopped+missing Install failed: %v", err)
	}
	if pmMissing.installs != 1 {
		t.Fatalf("expected 1 install for missing active engine, got %d", pmMissing.installs)
	}

	// 2. Active engine + stopped + recovery_required (missing binary + dependents) -> Repair succeeds; running or uninstall rejected.
	instBroken, pmBroken, _ := runtimeFixture(t)
	if err := instBroken.Install(ctx); err != nil {
		t.Fatalf("seed install: %v", err)
	}
	if err := os.Remove(instBroken.layout.FircdBin); err != nil {
		t.Fatalf("remove fircd to simulate broken runtime: %v", err)
	}
	var fircRunning, tunRunning bool
	instBroken.SetEngineActiveChecker(func() bool { return true })
	instBroken.SetFircRunningChecker(func(context.Context) bool { return fircRunning })
	instBroken.SetTunvlessRunningChecker(func(context.Context) bool { return tunRunning })
	instBroken.SetDependencyChecker(func(context.Context) ([]string, error) {
		return []string{"awg_server"}, nil
	})

	fircRunning = true
	if err := instBroken.Install(ctx); !errors.Is(err, ErrFircRunning) {
		t.Fatalf("expected ErrFircRunning while daemon running on broken install, got: %v", err)
	}
	fircRunning = false
	tunRunning = true
	if err := instBroken.Install(ctx); !errors.Is(err, ErrTunvlessRunning) {
		t.Fatalf("expected ErrTunvlessRunning while tunvless running on broken install, got: %v", err)
	}
	tunRunning = false

	if err := instBroken.Uninstall(ctx, nil, false, false); !errors.Is(err, ErrFircActive) {
		t.Fatalf("expected ErrFircActive on active+broken Uninstall, got: %v", err)
	}
	if err := instBroken.Install(ctx); err != nil {
		t.Fatalf("active+stopped+broken repair Install failed: %v", err)
	}
	if st := instBroken.GetInstallStatus(ctx, nil, true); st.State != InstallStateInstalled {
		t.Fatalf("expected installed status after repair, got %+v", st)
	}
	if pmBroken.installs != 2 {
		t.Fatalf("expected 2 installs (initial + repair), got %d", pmBroken.installs)
	}
}

func TestOnDemandInstaller_OrphanedLeftoversRepairAndUninstall(t *testing.T) {
	ctx := context.Background()

	// 1. Partial leftovers (S99firc + tunvless, no .list, existing firc.conf) -> Install repairs cleanly.
	instRepair, pmRepair, _ := runtimeFixture(t)
	rootRepair := instRepair.layout.RootDir
	for rel, content := range map[string]string{
		"opt/bin/tunvless":       "stale-tunvless-binary",
		"opt/etc/init.d/S99firc": "#!/bin/sh\nexit 0\n",
		"opt/etc/firc/firc.conf": "user-conf\n",
	} {
		p := filepath.Join(rootRepair, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(p), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(content), 0755); err != nil {
			t.Fatal(err)
		}
	}
	if err := instRepair.Install(ctx); err != nil {
		t.Fatalf("repair over partial orphaned leftovers failed: %v", err)
	}
	if pmRepair.installs != 1 {
		t.Fatalf("expected 1 package install, got %d", pmRepair.installs)
	}
	if target, err := os.Readlink(filepath.Join(rootRepair, "opt/bin/fircd")); err != nil || filepath.ToSlash(target) != "../sbin/fircd" {
		t.Fatalf("expected /opt/bin/fircd symlink to ../sbin/fircd, got %q (err=%v)", target, err)
	}
	if cfg, err := os.ReadFile(instRepair.layout.ConfigFile); err != nil || string(cfg) != "user-conf\n" {
		t.Fatalf("expected firc.conf preserved after repair, got %q (err=%v)", string(cfg), err)
	}

	// 2. Partial leftovers with no awg-firc-runtime in opkg -> Uninstall cleans leftovers without opkg remove.
	instClean, pmClean, _ := runtimeFixture(t)
	rootClean := instClean.layout.RootDir
	for rel, content := range map[string]string{
		"opt/bin/tunvless":                 "stale-tunvless-binary",
		"opt/etc/init.d/S99firc":           "#!/bin/sh\nexit 0\n",
		"opt/etc/ndm/netfilter.d/100-firc": "#!/bin/sh\nexit 0\n",
		"opt/etc/firc/firc.conf":           "keep-me\n",
	} {
		p := filepath.Join(rootClean, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(p), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(content), 0755); err != nil {
			t.Fatal(err)
		}
	}
	if err := instClean.Uninstall(ctx, nil, false, false); err != nil {
		t.Fatalf("uninstall of orphaned leftovers failed: %v", err)
	}
	if pmClean.removes != 0 {
		t.Fatalf("expected 0 opkg remove calls when awg-firc-runtime absent, got %d", pmClean.removes)
	}
	for _, rel := range []string{"opt/bin/tunvless", "opt/etc/init.d/S99firc", "opt/etc/ndm/netfilter.d/100-firc"} {
		if _, err := os.Lstat(filepath.Join(rootClean, filepath.FromSlash(rel))); !os.IsNotExist(err) {
			t.Fatalf("expected %s to be removed, stat err=%v", rel, err)
		}
	}
	if cfg, err := os.ReadFile(instClean.layout.ConfigFile); err != nil || string(cfg) != "keep-me\n" {
		t.Fatalf("expected firc.conf preserved on orphan uninstall, got %q (err=%v)", string(cfg), err)
	}
	if st := instClean.GetInstallStatus(ctx, nil, false); st.State != InstallStateNotInstalled {
		t.Fatalf("expected State=%q after orphan uninstall, got %+v", InstallStateNotInstalled, st)
	}
}

func TestRuntimeUpgradeFailureRestoresPreviousPackage(t *testing.T) {
	i, pm, _ := runtimeFixture(t)
	if err := i.Install(context.Background()); err != nil {
		t.Fatal(err)
	}
	pm.failNextInstall = true
	if err := i.Install(context.Background()); err == nil {
		t.Fatal("expected upgrade failure")
	}
	if st := i.GetInstallStatus(context.Background(), nil, false); st.State != InstallStateInstalled || st.InstalledVersion != "0.7.0-1" {
		t.Fatalf("previous runtime not restored: %+v", st)
	}
	if pm.installs != 3 {
		t.Fatalf("expected initial install, failed upgrade and rollback; got %d", pm.installs)
	}
}

func TestOpkgRuntimeManager_ReadsInstalledVersion(t *testing.T) {
	statusPath := filepath.Join(t.TempDir(), "status")
	statusBody := strings.Join([]string{
		"Package: busybox",
		"Version: 1.36.1-1",
		"Status: install ok installed",
		"",
		"Package: " + RuntimePackageName,
		"Version: 0.8.2-1",
		"Depends: libc, libssp",
		"Status: install user installed",
		"Architecture: mipsel-3.4",
		"",
	}, "\n")
	if err := os.WriteFile(statusPath, []byte(statusBody), 0644); err != nil {
		t.Fatal(err)
	}

	pm := OpkgRuntimeManager{StatusPath: statusPath}
	if ver, err := pm.Version(context.Background(), RuntimePackageName); err != nil || ver != "0.8.2-1" {
		t.Fatalf("Version(%s) = %q, %v", RuntimePackageName, ver, err)
	}
	if ver, err := pm.Version(context.Background(), "absent"); err != nil || ver != "" {
		t.Fatalf("Version(absent) = %q, %v", ver, err)
	}
}

// Рантайм под прежним именем пакета: виден как установленный, снимается под своим
// именем, а установка нового сначала снимает его — файлы у обоих одни.
func TestOpkgRuntimeManager_LegacyPackageName(t *testing.T) {
	dir := t.TempDir()
	log := filepath.Join(dir, "opkg.log")
	fake := filepath.Join(dir, "opkg")
	if err := os.WriteFile(fake, []byte("#!/bin/sh\necho \"$@\" >> "+log+"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	orig := opkgBin
	opkgBin = fake
	t.Cleanup(func() { opkgBin = orig })
	status := filepath.Join(dir, "status")
	setStatus := func(name, version, state string) {
		t.Helper()
		body := "Package: busybox\nVersion: 1\nStatus: install ok installed\n\n"
		if name != "" {
			body += "Package: " + name + "\nVersion: " + version + "\nStatus: " + state + "\n"
		}
		if err := os.WriteFile(status, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	calls := func() []string {
		t.Helper()
		b, _ := os.ReadFile(log)
		_ = os.Remove(log)
		return strings.Fields(strings.ReplaceAll(strings.TrimSpace(string(b)), " ", "_"))
	}
	_, ipk := buildTestRuntimeIPKVersion(t, t.TempDir(), "aarch64-3.10", "0.8.0-1", "https://example.invalid/r.ipk")
	path := filepath.Join(dir, "r.ipk")
	if err := os.WriteFile(path, ipk, 0o644); err != nil {
		t.Fatal(err)
	}
	pm := OpkgRuntimeManager{StatusPath: status}
	ctx := context.Background()
	install := "install_--force-downgrade_" + path
	const ok = "install user installed"

	for name, c := range map[string]struct {
		pkg, version, state string
		want                []string
	}{
		"не стоит":              {"", "", "", []string{install}},
		"прежнее имя":           {legacyRuntimePackageName, "0.7.0-1", ok, []string{"remove_" + legacyRuntimePackageName, install}},
		"прежнее, битое":        {legacyRuntimePackageName, "0.7.0-1", "install reinstreq half-installed", []string{"remove_" + legacyRuntimePackageName, install}},
		"новое, старше":         {RuntimePackageName, "0.7.0-1", ok, []string{install}},
		"новое, та же версия":   {RuntimePackageName, "0.8.0-1", ok, []string{"remove_" + RuntimePackageName, install}},
		"прежнее, та же версия": {legacyRuntimePackageName, "0.8.0-1", ok, []string{"remove_" + legacyRuntimePackageName, install}},
	} {
		setStatus(c.pkg, c.version, c.state)
		if err := pm.Install(ctx, path); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		if got := calls(); !reflect.DeepEqual(got, c.want) {
			t.Errorf("%s: opkg %v, want %v", name, got, c.want)
		}
	}

	setStatus(legacyRuntimePackageName, "0.7.0-1", ok)
	if v, err := pm.Version(ctx, RuntimePackageName); err != nil || v != "0.7.0-1" {
		t.Errorf("Version = %q, %v", v, err)
	}
	if err := pm.Remove(ctx, RuntimePackageName); err != nil {
		t.Fatal(err)
	}
	if got := calls(); !reflect.DeepEqual(got, []string{"remove_" + legacyRuntimePackageName}) {
		t.Errorf("Remove: opkg %v", got)
	}
	if err := pm.Remove(ctx, "busybox"); err == nil {
		t.Error("чужой пакет снимается")
	}
}

// Файлы снятого стороннего firc откладываются целиком, умолчания кладёт postinst.
// Свои файлы после снятия рантайма и файлы под стоящим рантаймом не трогаем.
func TestInstall_SetsAsideForeignConfig(t *testing.T) {
	ctx := context.Background()
	const (
		ownTunnels     = "tunnels:\n- id: t\n  filterExclude: x\n"
		ownGroups      = "configVersion: 0.8.0\ngroups:\n- id: g\n  list:\n    url: https://example.invalid\n"
		foreignTunnels = "tunnels:\n- id: t\n  failback: false\n"
		foreignGroups  = "groups:\n- id: g\n  lists:\n  - id: l\n"
	)
	for name, c := range map[string]struct {
		tunnels, groups string
		runtime, aside  bool
	}{
		"свои":                   {ownTunnels, ownGroups, false, false},
		"failback":               {foreignTunnels, ownGroups, false, true},
		"lists":                  {ownTunnels, foreignGroups, false, true},
		"битый yaml":             {"tunnels: [", foreignGroups[:9] + "[", false, false},
		"рантайм уже стоит":      {foreignTunnels, foreignGroups, true, false},
		"файлов туннелей нет":    {"", foreignGroups, false, true},
		"совсем нет файлов firc": {"", "", false, false},
	} {
		t.Run(name, func(t *testing.T) {
			i, pm, _ := runtimeFixture(t)
			if c.runtime {
				if err := i.Install(ctx); err != nil {
					t.Fatal(err)
				}
			}
			want := map[string]string{}
			for p, body := range map[string]string{
				i.rootPath(DefaultTunnelsFilePath): c.tunnels,
				i.layout.GroupsFile:                c.groups,
				i.layout.ConfigFile:                "httpWeb: {}\n",
			} {
				if body == "" {
					continue
				}
				if err := os.MkdirAll(filepath.Dir(p), 0o700); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(p, []byte(body), 0o600); err != nil {
					t.Fatal(err)
				}
				want[filepath.Base(p)] = body
			}
			if err := i.Install(ctx); err != nil {
				t.Fatal(err)
			}
			_ = pm
			dir := i.GetInstallStatus(ctx, nil, false).ForeignConfigDir
			if (dir != "") != c.aside {
				t.Fatalf("ForeignConfigDir = %q, want отложено=%v", dir, c.aside)
			}
			src := dir
			if !c.aside {
				src = filepath.Dir(i.layout.GroupsFile)
			}
			for base, body := range want {
				got, err := os.ReadFile(filepath.Join(src, base))
				if err != nil || string(got) != body {
					t.Errorf("%s: %q, %v", base, got, err)
				}
			}
			if c.aside {
				if _, err := os.Stat(i.rootPath(DefaultTunnelsFilePath)); !os.IsNotExist(err) {
					t.Errorf("tunnels.yaml остался: %v", err)
				}
			}
		})
	}
}
