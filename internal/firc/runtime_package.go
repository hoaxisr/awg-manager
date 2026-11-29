package firc

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/opkg"
)

// RuntimePackageName — пакет рантайма (AWGM Route).
const RuntimePackageName = "awgm-route"

// legacyRuntimePackageName — имя пакета в сборках develop до 2.21.0. Стоящий под
// ним рантайм наш: OpkgRuntimeManager читает и снимает его как текущий.
const legacyRuntimePackageName = "awg-firc-runtime"

func isRuntimePackageName(name string) bool {
	return name == RuntimePackageName || name == legacyRuntimePackageName
}

// opkgBin — var для теста.
var opkgBin = "/opt/bin/opkg" //nolint:gochecknoglobals

const maxRuntimeIPKBytes int64 = 32 << 20

var runtimeVersionPattern = regexp.MustCompile(`^[0-9][A-Za-z0-9.+~_-]{0,95}$`)

func validRuntimeVersion(s string) bool { return runtimeVersionPattern.MatchString(s) }

type RuntimePackageManager interface {
	// Refresh обновляет списки пакетов. Зовётся до остановки и снятия рантайма.
	Refresh(context.Context) error
	Install(context.Context, string) error
	Remove(context.Context, string) error
	Version(context.Context, string) (string, error)
}

// OpkgRuntimeManager never forces ownership conflicts and uses opkg's own lock.
// No command, package name or installation URL is accepted from the browser.
type OpkgRuntimeManager struct {
	StatusPath string
}

func (OpkgRuntimeManager) CheckEnvironment() error {
	info, err := os.Stat(opkgBin)
	if err != nil {
		return fmt.Errorf("Entware opkg unavailable: %w", err)
	}
	if !info.Mode().IsRegular() || info.Mode()&0111 == 0 {
		return errors.New("Entware opkg is not an executable file")
	}
	return nil
}

func (OpkgRuntimeManager) Refresh(ctx context.Context) error { return opkg.Update(ctx, opkgBin) }

func readRuntimeIPKControl(ipkPath string) (name, version string, err error) {
	raw, err := os.ReadFile(ipkPath)
	if err != nil {
		return "", "", err
	}
	outer, err := readRuntimeTar(raw, 2*maxRuntimeIPKBytes)
	if err != nil {
		return "", "", err
	}
	ctrlEntry, ok := outer["control.tar.gz"]
	if !ok {
		return "", "", errors.New("missing control.tar.gz in runtime IPK")
	}
	ctrl, err := readRuntimeTar(ctrlEntry.data, 1<<20)
	if err != nil {
		return "", "", err
	}
	for _, line := range strings.Split(string(ctrl["control"].data), "\n") {
		key, val, found := strings.Cut(line, ":")
		switch {
		case found && strings.TrimSpace(key) == "Package":
			name = strings.TrimSpace(val)
		case found && strings.TrimSpace(key) == "Version":
			version = strings.TrimSpace(val)
		}
	}
	if !isRuntimePackageName(name) || version == "" {
		return "", "", errors.New("missing Package or Version in runtime IPK control")
	}
	return name, version, nil
}

// installedName — под каким именем рантайм стоит в базе opkg: новое имя, а если
// его там нет — прежнее. Недоустановленный считается стоящим (verErr).
func (m OpkgRuntimeManager) installedName(ctx context.Context) (name, version string, err error) {
	for _, name := range []string{RuntimePackageName, legacyRuntimePackageName} {
		if v, err := m.packageVersion(ctx, name); v != "" || err != nil {
			return name, v, err
		}
	}
	return "", "", nil
}

func (m OpkgRuntimeManager) Install(ctx context.Context, path string) error {
	if !filepath.IsAbs(path) {
		return errors.New("runtime package path must be absolute")
	}
	targetName, targetVer, err := readRuntimeIPKControl(path)
	if err != nil {
		return fmt.Errorf("inspect runtime package before opkg install: %w", err)
	}
	installedName, installedVer, verErr := m.installedName(ctx)
	if verErr != nil || (installedName != "" && (installedName != targetName || installedVer == targetVer)) {
		// Same-version repair, half-installed recovery or the pre-rename package
		// owning the same files: remove it first (conffiles is empty so user
		// /opt/etc/firc/* configs are untouched) instead of prohibited reinstall
		// flags, while keeping file-clash checks active.
		if rmOut, rmErr := exec.CommandContext(ctx, opkgBin, "remove", installedName).CombinedOutput(); rmErr != nil && verErr == nil {
			return fmt.Errorf("opkg runtime remove before install: %w: %.2048s", rmErr, rmOut)
		}
	}
	out, err := exec.CommandContext(ctx, opkgBin, "install", "--force-downgrade", path).CombinedOutput()
	if err != nil {
		return fmt.Errorf("opkg runtime install: %w: %.2048s", err, out)
	}
	return nil
}
func (m OpkgRuntimeManager) Remove(ctx context.Context, name string) error {
	if name != RuntimePackageName {
		return errors.New("refusing to remove unrelated package")
	}
	if installed, _, _ := m.installedName(ctx); installed != "" {
		name = installed
	}
	out, err := exec.CommandContext(ctx, opkgBin, "remove", name).CombinedOutput()
	if err != nil {
		return fmt.Errorf("opkg runtime remove: %w: %.2048s", err, out)
	}
	return nil
}

func parseOpkgStatusTuple(statusRaw, version string) (string, error) {
	tokens := strings.Fields(statusRaw)
	if len(tokens) != 3 {
		return "", fmt.Errorf("runtime package requires recovery: %s", statusRaw)
	}
	want, eflag, state := tokens[0], tokens[1], tokens[2]
	if strings.Contains(eflag, "reinstreq") {
		return "", fmt.Errorf("runtime package requires recovery: %s", statusRaw)
	}
	switch state {
	case "installed":
		if want == "install" || want == "hold" {
			return version, nil
		}
	case "not-installed", "config-files":
		return "", nil
	}
	return "", fmt.Errorf("runtime package requires recovery: %s", statusRaw)
}

// Version — версия установленного рантайма, в том числе под прежним именем.
func (m OpkgRuntimeManager) Version(ctx context.Context, name string) (string, error) {
	if name != RuntimePackageName {
		return m.packageVersion(ctx, name)
	}
	_, version, err := m.installedName(ctx)
	return version, err
}

func (m OpkgRuntimeManager) packageVersion(ctx context.Context, name string) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	statusPath := strings.TrimSpace(m.StatusPath)
	if statusPath == "" {
		statusPath = "/opt/lib/opkg/status"
	}
	data, err := os.ReadFile(statusPath)
	if os.IsNotExist(err) {
		return "", nil
	}
	if err != nil {
		return "", err
	}
	for _, block := range strings.Split(strings.ReplaceAll(string(data), "\r\n", "\n"), "\n\n") {
		fields := map[string]string{}
		for _, line := range strings.Split(block, "\n") {
			key, value, ok := strings.Cut(line, ":")
			if ok {
				fields[key] = strings.TrimSpace(value)
			}
		}
		if fields["Package"] == name {
			return parseOpkgStatusTuple(fields["Status"], fields["Version"])
		}
	}
	return "", nil
}

func (i *OnDemandInstaller) SetPackageManager(p RuntimePackageManager) { i.packages = p }
func (i *OnDemandInstaller) operationPath() string {
	return i.rootPath(runtimeOperationFile)
}

type runtimeOperation struct {
	Action  string `json:"action"`
	Pending bool   `json:"pending"`
	Error   string `json:"error,omitempty"`
}

func (i *OnDemandInstaller) readOperation() (runtimeOperation, error) {
	var journal runtimeOperation
	b, err := os.ReadFile(i.operationPath())
	if os.IsNotExist(err) {
		return journal, nil
	}
	if err != nil {
		return journal, err
	}
	err = json.Unmarshal(b, &journal)
	return journal, err
}
func (i *OnDemandInstaller) saveOperation(j runtimeOperation) error {
	b, err := json.Marshal(j)
	if err != nil {
		return err
	}
	return atomicWriteYAMLFile(i.operationPath(), b, 0600)
}

// API callers reserve before returning 202; competing requests cannot both be accepted.
func (i *OnDemandInstaller) reserve(action string) error {
	i.mu.Lock()
	defer i.mu.Unlock()
	if i.busy {
		return ErrInstallBusy
	}
	i.busy = true
	i.busyAction = action
	i.lastError = ""
	i.progress = 0
	return nil
}
func (i *OnDemandInstaller) finish(err error) {
	i.mu.Lock()
	i.busy = false
	i.busyAction = ""
	if err != nil {
		i.lastError = err.Error()
	} else {
		i.progress = 1
	}
	fn := i.onFinished
	i.mu.Unlock()
	if fn != nil {
		fn()
	}
}

// SetOnFinished задаёт подписчика на завершение установки, обновления
// или удаления рантайма — с любым исходом.
func (i *OnDemandInstaller) SetOnFinished(fn func()) {
	i.mu.Lock()
	i.onFinished = fn
	i.mu.Unlock()
}
func (i *OnDemandInstaller) StartInstall() error { return i.startAsync("install", nil, false, false) }
func (i *OnDemandInstaller) StartInstallWithOperator(op *Operator) error {
	return i.startAsync("install", op, false, false)
}
func (i *OnDemandInstaller) StartUninstall(op *Operator, selected, purge bool) error {
	return i.startAsync("uninstall", op, selected, purge)
}
func (i *OnDemandInstaller) startAsync(action string, op *Operator, selected, purge bool) error {
	if err := i.reserve(action); err != nil {
		return err
	}
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
		defer cancel()
		i.finish(i.packageOperation(ctx, action, op, selected, purge))
	}()
	return nil
}

func (i *OnDemandInstaller) runtimeFilePaths() []string {
	return []string{
		i.layout.FircdBin,
		i.layout.TunvlessBin,
		i.rootPath("/opt/bin/fircd"),
		i.rootPath("/opt/bin/tunvless"),
		i.layout.InitScript,
		i.layout.NDMNetfilterHook,
		i.layout.NDMIfLayerHook,
	}
}

func (i *OnDemandInstaller) cleanupOrphanedRuntimeFiles() error {
	paths := append(i.runtimeFilePaths(), i.layout.ChecksumManifest)
	for _, p := range paths {
		if err := os.Remove(p); err != nil && !os.IsNotExist(err) {
			return fmt.Errorf("remove orphaned AWGM Route runtime file %s: %w", p, err)
		}
	}
	return nil
}

func (i *OnDemandInstaller) isRuntimeMissingOrBroken(ctx context.Context, op *Operator) bool {
	if priorOp, jErr := i.readOperation(); jErr != nil || priorOp.Pending {
		return true
	}
	if op != nil && op.IsRecoveryRequired() {
		return true
	}
	if i.packages != nil {
		if ver, err := i.packages.Version(ctx, RuntimePackageName); err != nil || ver == "" {
			return true
		}
	}
	if _, err := os.Stat(i.layout.FircdBin); err != nil {
		return true
	}
	if _, err := os.Stat(i.layout.TunvlessBin); err != nil {
		return true
	}
	if _, err := os.Stat(i.layout.InitScript); err != nil {
		return true
	}
	if _, err := os.Stat(i.layout.NDMNetfilterHook); err != nil {
		return true
	}
	if _, err := os.Lstat(i.layout.NDMIfLayerHook); err != nil {
		return true
	}
	if _, err := os.Stat(i.layout.ConfigFile); err != nil {
		return true
	}
	return false
}

func (i *OnDemandInstaller) packageOperation(ctx context.Context, action string, op *Operator, selected, purge bool) (result error) {
	defer i.cleanRuntimeCache()
	if action == "install" {
		i.prewarmIPK(ctx)
	}
	if i.lockRuntime != nil {
		unlock := i.lockRuntime()
		defer unlock()
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := i.checkNotForeign(); err != nil {
		return err
	}
	if i.engineActiveFn != nil {
		selected = i.engineActiveFn()
	}
	running := op != nil && op.IsRunning(ctx)
	if i.fircRunningFn != nil {
		running = i.fircRunningFn(ctx)
	}
	if running {
		return ErrFircRunning
	}
	if i.tunvlessRunningFn != nil && i.tunvlessRunningFn(ctx) {
		return ErrTunvlessRunning
	}
	missingOrBroken := action == "install" && i.isRuntimeMissingOrBroken(ctx, op)
	if selected && !missingOrBroken {
		return ErrFircActive
	}
	if !missingOrBroken && i.checkDependenciesFn != nil {
		deps, err := i.checkDependenciesFn(ctx)
		if err != nil {
			return fmt.Errorf("dependency check: %w", err)
		}
		if len(deps) > 0 {
			return fmt.Errorf("%w: %s", ErrFircDependencies, strings.Join(deps, ", "))
		}
	}
	if i.packages == nil {
		return errors.New("firc: runtime package manager unavailable")
	}
	if checker, ok := i.packages.(interface{ CheckEnvironment() error }); ok {
		if err := checker.CheckEnvironment(); err != nil {
			return err
		}
	}
	if purge {
		return errors.New("firc: runtime removal preserves configuration; full data purge is not supported")
	}
	spec := i.spec
	if action == "install" && !spec.IsAvailable() {
		return ErrReleaseUnavailable
	}
	priorOperation, journalErr := i.readOperation()
	if journalErr != nil {
		return fmt.Errorf("cannot read runtime recovery journal: %w", journalErr)
	}
	mutated := false
	defer func() {
		j := runtimeOperation{Action: action, Pending: result != nil && (mutated || priorOperation.Pending)}
		if result != nil {
			j.Error = result.Error()
		}
		if err := i.saveOperation(j); err != nil {
			result = errors.Join(result, fmt.Errorf("persist runtime operation result: %w", err))
		}
	}()
	if action == "uninstall" {
		if err := i.saveOperation(runtimeOperation{Action: action, Pending: true}); err != nil {
			return err
		}
		mutated = true
		pkgVer, verErr := i.packages.Version(ctx, RuntimePackageName)
		if verErr != nil || pkgVer != "" {
			if err := i.packages.Remove(ctx, RuntimePackageName); err != nil {
				return err
			}
		}
		cleanupExtNetfilter(ctx, i.layout.RootDir)
		cleanupPoolRejectBarrierForRoot(ctx, i.layout.RootDir)
		version, err := i.packages.Version(ctx, RuntimePackageName)
		if err != nil {
			return err
		}
		if version != "" {
			return errors.New("runtime remains installed after removal")
		}
		if err := i.cleanupOrphanedRuntimeFiles(); err != nil {
			return err
		}
		for _, p := range i.runtimeFilePaths() {
			if _, err := os.Lstat(p); !os.IsNotExist(err) {
				return fmt.Errorf("runtime file remains or cannot be checked: %s", p)
			}
		}
		return nil
	}
	previousVersion, verErr := i.packages.Version(ctx, RuntimePackageName)
	if verErr != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		previousVersion = ""
	}
	i.setProgress(.1)
	ipk, err := i.prepareVerifiedRuntimeIPK(ctx, spec)
	if err != nil {
		return err
	}
	i.setProgress(.5)
	// Провал не отменяет установку: зависимости могут уже стоять (F933).
	refreshErr := i.packages.Refresh(ctx)
	// Загрузка шла минутами: за это время могли поставить сторонний firc.
	if err := i.checkNotForeign(); err != nil {
		return err
	}
	if err := i.saveOperation(runtimeOperation{Action: action, Pending: true}); err != nil {
		return err
	}
	mutated = true
	if previousVersion == "" {
		if err := i.cleanupOrphanedRuntimeFiles(); err != nil {
			return err
		}
		if _, err := i.setAsideForeignConfig(); err != nil {
			return err
		}
	}
	if err := i.packages.Install(ctx, ipk); err != nil {
		return fmt.Errorf("opkg failed; verified reinstall required: %w", errors.Join(err, refreshErr))
	}
	i.setProgress(.85)
	version, err := i.packages.Version(ctx, RuntimePackageName)
	if err != nil {
		return err
	}
	if version != spec.Version {
		return fmt.Errorf("installed runtime version %q, expected %q", version, spec.Version)
	}
	if err := verifyInstalledRuntime(ipk, i.arch, spec.Version, i.layout); err != nil {
		return fmt.Errorf("%w: %v", ErrLayoutIncomplete, err)
	}
	return nil
}

func downloadRuntimeArtifact(ctx context.Context, dl Downloader, spec FircBinarySpec, destPath string) error {
	if dl == nil {
		return ErrNoDownloader
	}
	urls := []string{spec.PackageURL}
	if validHTTPSURL(spec.MirrorURL) && spec.MirrorURL != spec.PackageURL {
		urls = append(urls, spec.MirrorURL)
	}
	var lastErr error
	for _, u := range urls {
		_ = os.Remove(destPath)
		if _, err := dl.DownloadFile(ctx, DownloadFileRequest{
			URL:          u,
			DestPath:     destPath,
			Timeout:      5 * time.Minute,
			MaxFileBytes: spec.PackageSize,
			Mode:         0600,
		}); err == nil {
			return nil
		} else {
			lastErr = err
		}
	}
	return lastErr
}

const (
	runtimeCacheDir   = "/opt/var/cache/awg-manager/firc-runtime"
	downloadedIPKName = "runtime.ipk"
)

// prepareVerifiedRuntimeIPK отдаёт путь к проверенному IPK рантайма: скачанный
// заранее, иначе качает.
func (i *OnDemandInstaller) prepareVerifiedRuntimeIPK(ctx context.Context, spec FircBinarySpec) (string, error) {
	cache := i.rootPath(runtimeCacheDir)
	ipk := filepath.Join(cache, downloadedIPKName)
	if VerifyFileSHA256(ipk, spec.PackageSHA256) != nil {
		// Место проверяется до загрузки: сам IPK входит в требование.
		i.cleanRuntimeCache()
		if err := i.checkFreeSpace(filepath.Dir(i.layout.FircdBin), requiredInstallBytes(spec)); err != nil {
			return "", err
		}
		if err := os.MkdirAll(cache, 0700); err != nil {
			return "", err
		}
		if err := downloadRuntimeArtifact(ctx, i.downloader, spec, ipk); err != nil {
			return "", err
		}
		if err := VerifyFileSHA256(ipk, spec.PackageSHA256); err != nil {
			return "", fmt.Errorf("%w: %v", ErrSHA256Mismatch, err)
		}
	}
	return ipk, VerifyRuntimeIPK(ipk, i.arch, spec.Version)
}

// cleanRuntimeCache стирает всё из каталога загрузки, кроме копии настроек от прежнего переезда: IPK между операциями не храним.
func (i *OnDemandInstaller) cleanRuntimeCache() {
	cache := i.rootPath(runtimeCacheDir)
	entries, err := os.ReadDir(cache)
	if err != nil {
		return
	}
	backup := filepath.Base(i.ExternalMigrationBackupDir())
	for _, e := range entries {
		if e.Name() != backup {
			_ = os.RemoveAll(filepath.Join(cache, e.Name()))
		}
	}
}

// prewarmIPK скачивает IPK рантайма ДО runtime-лока: загрузка идёт до 10 минут,
// и держать на ней лок значило бы блокировать старт/стоп FIRC и правки
// маршрутизации. От параллельных операций установщика защищает reserve().
// Ошибка здесь не важна: путь под локом повторит загрузку и покажет её.
func (i *OnDemandInstaller) prewarmIPK(ctx context.Context) {
	spec := i.spec
	if !spec.IsAvailable() || i.checkNotForeign() != nil {
		return
	}
	_, _ = i.prepareVerifiedRuntimeIPK(ctx, spec)
}
