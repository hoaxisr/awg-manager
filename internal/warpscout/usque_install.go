package warpscout

import (
	"archive/zip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"
)

// UsquePinnedVersion — проверенный релиз Diniboy1123/usque для установки по требованию.
const UsquePinnedVersion = "4.2.1"

// UsqueCandidates — стандартные пути установки бинарника usque на Keenetic / Linux.
var UsqueCandidates = []string{"/opt/sbin/usque", "/opt/bin/usque", "/usr/local/bin/usque", "/usr/bin/usque"}

const (
	// UsqueDefaultInstallPath — путь установки бинарника usque по требованию.
	UsqueDefaultInstallPath = "/opt/sbin/usque"
	usqueMaxZipBytes        = 12 << 20 // 12 MiB
	usqueMaxBinBytes        = 25 << 20 // 25 MiB
	usqueDownloadTimeout    = 3 * time.Minute
)

// ErrUsqueInstalling — установка usque уже выполняется.
var ErrUsqueInstalling = errors.New("установка usque уже выполняется")

// UsqueReleaseSpec описывает закреплённый архив релиза usque для архитектуры.
type UsqueReleaseSpec struct {
	GOARCH string
	URL    string
	SHA256 string
	Size   int64
}

var usqueReleaseSpecs = map[string]UsqueReleaseSpec{
	"arm64": {
		GOARCH: "arm64",
		URL:    "https://github.com/Diniboy1123/usque/releases/download/v4.2.1/usque_4.2.1_linux_arm64.zip",
		SHA256: "c88b061c2a567f30813d7505637d1fb6fe7ec5898b5b61fd05122409fa5ad925",
		Size:   4708652,
	},
	"mipsle": {
		GOARCH: "mipsle",
		URL:    "https://github.com/Diniboy1123/usque/releases/download/v4.2.1/usque_4.2.1_linux_mipsle.zip",
		SHA256: "2e313c8eb34d36c29d61627f16503cf293209fcfb405e8516d9c95137da3771f",
		Size:   4674986,
	},
	"mips": {
		GOARCH: "mips",
		URL:    "https://github.com/Diniboy1123/usque/releases/download/v4.2.1/usque_4.2.1_linux_mips.zip",
		SHA256: "6c125f6679e0549df18e69eab5208278426c00f802aa9733ac6f52b941796ec9",
		Size:   4691715,
	},
	"amd64": {
		GOARCH: "amd64",
		URL:    "https://github.com/Diniboy1123/usque/releases/download/v4.2.1/usque_4.2.1_linux_amd64.zip",
		SHA256: "4117e20695078af9c11edecd1a826c009bbc7ea0b7f64458612b94198910bc313",
		Size:   5132812,
	},
}

// FindUsque ищет исполняемый бинарник usque в стандартных путях или $PATH.
func FindUsque(candidates ...string) (string, bool) {
	if len(candidates) == 0 {
		candidates = UsqueCandidates
	}
	for _, p := range candidates {
		if isExecutableFile(p) {
			return p, true
		}
	}
	if p, err := exec.LookPath("usque"); err == nil && isExecutableFile(p) {
		return p, true
	}
	return "", false
}

func isExecutableFile(path string) bool {
	if strings.TrimSpace(path) == "" {
		return false
	}
	st, err := os.Stat(path)
	if err != nil || !st.Mode().IsRegular() {
		return false
	}
	return st.Mode().Perm()&0o111 != 0
}

// UsqueClientAttempt — один HTTP-клиент для скачивания релиза usque.
type UsqueClientAttempt struct {
	Client *http.Client
	Close  func()
}

// UsqueInstaller управляет поиском и однократной установкой бинарника usque.
type UsqueInstaller struct {
	candidates  []string
	installPath string
	goarch      string
	specs       map[string]UsqueReleaseSpec
	clientsFn   func(ctx context.Context) []UsqueClientAttempt
	supportsTun func() bool
	versionFn   func(ctx context.Context, bin string) string

	mu           sync.Mutex
	installing   bool
	cachedPath   string
	cachedSize   int64
	cachedMtim   time.Time
	cachedVer    string
	cachedProbed bool
}

// NewUsqueInstaller создаёт менеджер установки и поиска usque.
func NewUsqueInstaller(
	clientsFn func(ctx context.Context) []UsqueClientAttempt,
	supportsTun func() bool,
) *UsqueInstaller {
	return &UsqueInstaller{
		candidates:  append([]string(nil), UsqueCandidates...),
		installPath: UsqueDefaultInstallPath,
		goarch:      runtime.GOARCH,
		specs:       usqueReleaseSpecs,
		clientsFn:   clientsFn,
		supportsTun: supportsTun,
		versionFn:   probeUsqueVersion,
	}
}

func probeUsqueVersion(ctx context.Context, bin string) string {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	out, err := exec.CommandContext(ctx, bin, "version").CombinedOutput()
	if err != nil && len(out) == 0 {
		return ""
	}
	line := strings.TrimSpace(string(out))
	if idx := strings.IndexByte(line, '\n'); idx >= 0 {
		line = strings.TrimSpace(line[:idx])
	}
	if len(line) > 64 {
		line = line[:64]
	}
	return line
}

// Info возвращает текущее состояние usque (быстро, версия кэшируется по mtime+size).
func (u *UsqueInstaller) Info() UsqueInfo {
	u.mu.Lock()
	installing := u.installing
	_, canInstall := u.specs[u.goarch]
	supportsTun := u.supportsTun != nil && u.supportsTun()
	cands := append([]string(nil), u.candidates...)
	if u.installPath != "" {
		cands = append([]string{u.installPath}, cands...)
	}
	u.mu.Unlock()

	path, ok := u.findInstalled(cands)
	ver := ""
	if ok {
		ver = u.cachedVersion(path)
	}
	return UsqueInfo{
		Available:        ok,
		Path:             path,
		Version:          ver,
		PinnedVersion:    UsquePinnedVersion,
		InstallAvailable: canInstall,
		Installing:       installing,
		SupportsTun:      supportsTun,
	}
}

func (u *UsqueInstaller) findInstalled(cands []string) (string, bool) {
	for _, p := range cands {
		if isExecutableFile(p) {
			return p, true
		}
	}
	return "", false
}

func (u *UsqueInstaller) cachedVersion(path string) string {
	st, err := os.Stat(path)
	if err != nil {
		return ""
	}
	u.mu.Lock()
	if u.cachedProbed && u.cachedPath == path && u.cachedSize == st.Size() && u.cachedMtim.Equal(st.ModTime()) {
		ver := u.cachedVer
		u.mu.Unlock()
		return ver
	}
	fn := u.versionFn
	u.mu.Unlock()

	ver := ""
	if fn != nil {
		ver = fn(context.Background(), path)
	}
	u.mu.Lock()
	u.cachedPath = path
	u.cachedSize = st.Size()
	u.cachedMtim = st.ModTime()
	u.cachedVer = ver
	u.cachedProbed = true
	u.mu.Unlock()
	return ver
}

// Install скачивает закреплённый релиз usque, проверяет SHA256 и устанавливает его.
func (u *UsqueInstaller) Install(ctx context.Context) (UsqueInfo, error) {
	u.mu.Lock()
	if u.installing {
		u.mu.Unlock()
		return u.Info(), ErrUsqueInstalling
	}
	spec, ok := u.specs[u.goarch]
	if !ok {
		arch := u.goarch
		u.mu.Unlock()
		return u.Info(), fmt.Errorf("установка usque не поддерживается для архитектуры %s", arch)
	}
	u.installing = true
	dstPath := u.installPath
	clientsFn := u.clientsFn
	u.mu.Unlock()

	defer func() {
		u.mu.Lock()
		u.installing = false
		u.mu.Unlock()
	}()
	finish := func(err error) (UsqueInfo, error) {
		u.mu.Lock()
		u.installing = false
		u.mu.Unlock()
		return u.Info(), err
	}

	var attempts []UsqueClientAttempt
	if clientsFn != nil {
		attempts = clientsFn(ctx)
	}
	if len(attempts) == 0 {
		attempts = []UsqueClientAttempt{{Client: &http.Client{Timeout: usqueDownloadTimeout}}}
	}
	defer func() {
		for i := range attempts {
			if attempts[i].Close != nil {
				attempts[i].Close()
				attempts[i].Close = nil
			}
		}
	}()

	tmpDir := filepath.Dir(dstPath)
	if err := os.MkdirAll(tmpDir, 0o755); err != nil {
		return finish(fmt.Errorf("создать каталог %s: %w", tmpDir, err))
	}

	zipTmp, err := os.CreateTemp(tmpDir, ".usque-download-*.zip")
	if err != nil {
		return finish(fmt.Errorf("создать временный файл архива: %w", err))
	}
	zipPath := zipTmp.Name()
	_ = zipTmp.Close()
	defer os.Remove(zipPath)

	var lastErr error
	downloaded := false
	for i := range attempts {
		c := attempts[i].Client
		if c == nil {
			if attempts[i].Close != nil {
				attempts[i].Close()
				attempts[i].Close = nil
			}
			continue
		}
		err := downloadAndVerifyZip(ctx, c, spec, zipPath)
		if attempts[i].Close != nil {
			attempts[i].Close()
			attempts[i].Close = nil
		}
		if err == nil {
			downloaded = true
			break
		}
		lastErr = err
		if ctx.Err() != nil {
			break
		}
	}
	if !downloaded {
		if lastErr == nil {
			lastErr = errors.New("нет доступного HTTP-клиента для скачивания usque")
		}
		return finish(lastErr)
	}

	if err := extractUsqueBinaryFromZip(zipPath, dstPath); err != nil {
		return finish(err)
	}

	u.mu.Lock()
	u.cachedPath = ""
	u.cachedVer = ""
	u.cachedProbed = false
	u.mu.Unlock()

	return finish(nil)
}

func downloadAndVerifyZip(ctx context.Context, client *http.Client, spec UsqueReleaseSpec, dstZipPath string) error {
	reqCtx, cancel := context.WithTimeout(ctx, usqueDownloadTimeout)
	defer cancel()

	req, err := http.NewRequestWithContext(reqCtx, http.MethodGet, spec.URL, nil)
	if err != nil {
		return err
	}
	req.Header.Set("User-Agent", "awg-manager")
	resp, err := client.Do(req)
	if err != nil {
		return fmt.Errorf("скачать usque: %w", err)
	}
	defer resp.Body.Close()

	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("скачать usque: HTTP %d", resp.StatusCode)
	}

	f, err := os.OpenFile(dstZipPath, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	h := sha256.New()
	n, copyErr := io.Copy(io.MultiWriter(f, h), io.LimitReader(resp.Body, usqueMaxZipBytes+1))
	closeErr := f.Close()
	if copyErr != nil {
		return fmt.Errorf("загрузить архив usque: %w", copyErr)
	}
	if closeErr != nil {
		return fmt.Errorf("закрыть архив usque: %w", closeErr)
	}
	if n > usqueMaxZipBytes {
		return errors.New("архив usque превышает допустимый размер")
	}
	if spec.Size > 0 && n != spec.Size {
		return fmt.Errorf("размер архива usque %d != ожидаемого %d", n, spec.Size)
	}
	gotHash := hex.EncodeToString(h.Sum(nil))
	if !strings.EqualFold(gotHash, spec.SHA256) {
		return fmt.Errorf("контрольная сумма SHA256 usque не совпала (получено %s)", gotHash)
	}
	return nil
}

func extractUsqueBinaryFromZip(zipPath, dstPath string) error {
	st, err := os.Stat(zipPath)
	if err != nil {
		return err
	}
	zf, err := os.Open(zipPath)
	if err != nil {
		return err
	}
	defer zf.Close()

	zr, err := zip.NewReader(zf, st.Size())
	if err != nil {
		return fmt.Errorf("открыть zip-архив usque: %w", err)
	}

	var target *zip.File
	for _, f := range zr.File {
		clean := filepath.ToSlash(filepath.Clean(f.Name))
		if strings.HasPrefix(clean, "/") || strings.Contains(clean, "..") {
			return fmt.Errorf("небезопасный путь в архиве usque: %q", f.Name)
		}
		if f.FileInfo().IsDir() || f.Mode()&os.ModeSymlink != 0 {
			continue
		}
		if filepath.Base(clean) == "usque" {
			target = f
			break
		}
	}
	if target == nil {
		return errors.New("в архиве не найден бинарник usque")
	}
	if target.Mode()&os.ModeSymlink != 0 {
		return errors.New("в архиве usque оказался симлинком")
	}
	if target.UncompressedSize64 > usqueMaxBinBytes {
		return errors.New("бинарник usque в архиве превышает допустимый размер")
	}

	rc, err := target.Open()
	if err != nil {
		return fmt.Errorf("открыть бинарник в архиве: %w", err)
	}
	defer rc.Close()

	tmp, err := os.CreateTemp(filepath.Dir(dstPath), ".usque-bin-*")
	if err != nil {
		return fmt.Errorf("создать временный файл бинарника: %w", err)
	}
	tmpPath := tmp.Name()
	cleanup := true
	defer func() {
		_ = tmp.Close()
		if cleanup {
			_ = os.Remove(tmpPath)
		}
	}()

	written, err := io.Copy(tmp, io.LimitReader(rc, usqueMaxBinBytes+1))
	if err != nil {
		return fmt.Errorf("распаковать usque: %w", err)
	}
	if written == 0 || written > usqueMaxBinBytes {
		return errors.New("недопустимый размер распакованного usque")
	}
	if err := tmp.Chmod(0o755); err != nil {
		return err
	}
	if err := tmp.Sync(); err != nil {
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	if err := os.Rename(tmpPath, dstPath); err != nil {
		return fmt.Errorf("установить usque в %s: %w", dstPath, err)
	}
	cleanup = false
	return nil
}
