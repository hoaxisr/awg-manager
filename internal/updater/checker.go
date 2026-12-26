package updater

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	osexec "os/exec"
	"path"
	"regexp"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/sys/appver"
	"github.com/hoaxisr/awg-manager/internal/sys/opkg"
	"github.com/hoaxisr/awg-manager/internal/sys/semver"
)

const (
	defaultEntwareRepoURL = "http://repo.hoaxisr.ru"
	repoTimeout           = 30 * time.Second
	downloadTimeout       = 5 * time.Minute
	pkgName               = "awg-manager"
)

const (
	channelStable  = "stable"
	channelDevelop = "develop"
)

// entwareRepoURL is a variable so tests can override it with httptest server URL.
var entwareRepoURL = defaultEntwareRepoURL

// downloadDir — куда скачивается пакет. Переменная — тесты подменяют путь.
var downloadDir = "/opt/tmp"

// channelBaseURL возвращает базовый URL репозитория для канала. develop
// отдаётся из подкаталога /develop того же сервера.
func channelBaseURL(channel string) string {
	if channel == channelDevelop {
		return entwareRepoURL + "/develop"
	}
	return entwareRepoURL
}

// versionComparator выбирает сравнялку версий по каналу: develop учитывает
// build-revision (+rN), stable — нет (как было).
func versionComparator(channel string) func(a, b string) int {
	if channel == channelDevelop {
		return semver.CompareWithRevision
	}
	return semver.Compare
}

// checkWithDownloader queries the entware repo's Packages.gz for the latest
// awg-manager version and returns update info including the .ipk download URL
// if a newer version is available.
// stats — заголовки анонимной статистики (Service.statsHeaders), nil — без них.
func checkWithDownloader(ctx context.Context, currentVersion, channel string, dl Downloader, stats http.Header) *UpdateInfo {
	info := &UpdateInfo{
		CurrentVersion: currentVersion,
		CheckedAt:      time.Now(),
	}

	cmp := versionComparator(channel)
	base := channelBaseURL(channel)
	archDir := archSuffixToRepoDir(archSuffix())
	pkgsURL := fmt.Sprintf("%s/%s/Packages.gz", base, archDir)

	pkg, err := fetchLatestPackageWithDownloader(ctx, dl, pkgsURL, pkgName, cmp, stats)
	if err != nil {
		info.Error = fmt.Sprintf("entware repo: %s", err)
		return info
	}

	if cmp(currentVersion, pkg.Version) >= 0 {
		return info
	}

	info.Available = true
	info.LatestVersion = pkg.Version
	info.DownloadURL = fmt.Sprintf("%s/%s/%s", base, archDir, pkg.Filename)
	info.SHA256 = pkg.SHA256
	return info
}

// upgradeLogPath captures the detached opkg output. The old daemon is
// stopped by the package prerm mid-install, so this file is the ONLY
// diagnostic left if opkg fails and the router ends up without awg-manager.
// /tmp — системный tmpfs (RAM): не пишем на накопитель, не переживает ребут.
// Переменная — тесты подменяют путь.
var upgradeLogPath = "/tmp/awg-manager-upgrade.log"

// installedBinPath — куда пакет кладёт бинарь; проверяется после opkg install.
const installedBinPath = "/opt/bin/awg-manager"

// installedInitPath — штатный init-скрипт пакета.
const installedInitPath = "/opt/etc/init.d/S99awg-manager"

// upgradeFailedMark — начало строки, которой скрипт отмечает отказ в журнале.
const upgradeFailedMark = "upgrade FAILED"

// upgradeRepairMark — начало строки с командой починки.
const upgradeRepairMark = "to repair: "

// initBackupPath — копия init-скрипта на время установки.
const initBackupPath = "/tmp/awg-manager-S99.bak"

// upgradeScript — detached-скрипт установки: opkg, проверка результата и исход в
// syslog роутера через logger — единственный канал, который виден пользователю
// и без демона, и без нашего веба (#571).
//
// opkg update перед установкой: зависимости пакета opkg качает по локальному
// списку, а у старого списка файл зависимости на сервере уже заменён новой
// версией (F933). Код update не проверяем — без сети install всё равно
// попробуем: зависимости могут уже стоять.
//
// Коду opkg install верить нельзя: он выходит с 0, когда не нашёл зависимость и
// оставил прежнюю версию и когда распаковал пакет не до конца — а opkg status
// тогда уже показывает новую. Поэтому успех — запускается именно та версия,
// которую ставили, и init-скрипт на месте: недораспакованный он удаляется как
// лишний. Провал — ненулевой код выхода и строка «upgrade FAILED» в журнале:
// демон покажет причину в UI; пакет остаётся для ручной установки.
//
// Отказ мог случиться уже после prerm, то есть при остановленной панели. Поэтому
// запускающийся бинарь любой версии поднимает init-скрипт; живой демон он не
// задваивает. Вывод — в /dev/null: демон не должен держать файл журнала. sh —
// права на запуск ставит postinst, а он мог не выполниться.
//
// Нет бинаря или init-скрипта — пакет распакован не до конца, хотя панель и могла
// подняться. Команда починки распаковывает его файлы поверх: повторный opkg install той
// же версии ничего не делает («up to date»), а --force-reinstall сперва удаляет
// пакет — вместе со снимком настроек, который тут и нужен. Права ставит и панель
// запускает postinst.
const upgradeScript = `ipk=$AWGM_IPK want=$AWGM_VERSION bin=$AWGM_BIN init=$AWGM_INIT initbak=$AWGM_INIT_BACKUP
sleep 2; rm -f "$initbak"; cp -p "$init" "$initbak"
opkg update; opkg install "$ipk"; rc=$?
got=$("$bin" --version 2>/dev/null)
case "$got" in
	"awg-manager version "*) got=${got#awg-manager version } ;;
	*) got= ;;
esac
fault= broken=
if [ -z "$got" ]; then
	fault=", $bin does not run" broken=1
elif [ "$got" != "$want" ]; then
	fault=", installed version is still $got, not $want"
fi
if [ ! -s "$init" ]; then
	fault="$fault, $init is missing" broken=1
	cp -p "$initbak" "$init"
fi
rm -f "$initbak"
if [ "$rc" = 0 ] && [ -z "$fault" ]; then
	rm -f "${ipk%/*}"/awg-manager_*.ipk # и пакеты прежних неудач
	logger -t awg-manager "upgrade: opkg install OK, version $got runs"
	exit 0
fi
echo "upgrade FAILED: opkg rc=$rc$fault"
logger -t awg-manager -p daemon.err "upgrade FAILED: opkg rc=$rc$fault; ipk kept: $ipk"
if [ -n "$broken" ]; then
	fix="to repair: check free space, then run over SSH: tar xzOf $ipk ./data.tar.gz | tar xzf - -C / && sh /opt/lib/opkg/info/awg-manager.postinst"
	echo "$fix"
	logger -t awg-manager -p daemon.err "$fix"
fi
[ -z "$got" ] || sh "$init" start </dev/null >/dev/null 2>&1
exit 1`

// upgradeCommand — команда скрипта установки. Значения идут через окружение:
// системный /bin/sh Keenetic отбрасывает аргументы после -c.
func upgradeCommand(ipkPath, version, binPath, initPath, initBackup string) *osexec.Cmd {
	cmd := osexec.Command("sh", "-c", upgradeScript)
	cmd.Env = append(os.Environ(), "AWGM_IPK="+ipkPath, "AWGM_VERSION="+version,
		"AWGM_BIN="+binPath, "AWGM_INIT="+initPath, "AWGM_INIT_BACKUP="+initBackup)
	return cmd
}

// startDetachedUpgrade запускает установку отдельным сеансом. done (может
// быть nil) зовётся с итогом скрипта, если демон его дождался: при успехе
// prerm пакета останавливает демон раньше, так что done(nil) почти не бывает.
var startDetachedUpgrade = func(ipkPath, version string, done func(error)) error {
	cmd := upgradeCommand(ipkPath, version, installedBinPath, installedInitPath, initBackupPath)
	if logf, err := os.OpenFile(upgradeLogPath, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0644); err == nil {
		cmd.Stdout = logf
		cmd.Stderr = logf
		defer logf.Close() // child keeps its own fd after Start
	}
	setUpgradeDetachedProcess(cmd)
	if err := cmd.Start(); err != nil {
		return err
	}
	go func() {
		err := cmd.Wait()
		if done != nil {
			done(err)
		}
	}()
	return nil
}

func downloadPackage(ctx context.Context, downloadURL, wantSHA256, packageName string, dl Downloader) (string, error) {
	if wantSHA256 == "" {
		return "", fmt.Errorf("%s: %w", packageName, opkg.ErrNoChecksum)
	}
	if dl == nil {
		dl = newDefaultDownloader()
	}
	filename, err := ipkFilenameFromURL(downloadURL, packageName)
	if err != nil {
		return "", err
	}
	ipkPath := downloadDir + "/" + filename

	_, err = dl.DownloadFile(ctx, downloader.FileRequest{
		Request: downloader.Request{
			Purpose:      "awgm-update-ipk",
			UserAgent:    appver.UA(),
			URL:          downloadURL,
			Method:       http.MethodGet,
			Timeout:      downloadTimeout,
			MaxBodyBytes: ipkMaxBytes,
		},
		DestPath:     ipkPath,
		MaxFileBytes: ipkMaxBytes,
		Mode:         0o644,
		Atomic:       true,
	})
	if err != nil {
		return "", fmt.Errorf("download IPK: %w", err)
	}
	if err := verifyFileSHA256(ipkPath, wantSHA256); err != nil {
		os.Remove(ipkPath)
		return "", err
	}
	return ipkPath, nil
}

// beforeInstall (может быть nil) зовётся с путём пакета после скачивания и
// проверки, перед установкой: снимок не пишется, если обновление не дошло до
// установки.
func upgradeWithDownloader(ctx context.Context, downloadURL, version, wantSHA256 string, dl Downloader, beforeInstall func(ipkPath string), done func(error)) error {
	ipkPath, err := downloadPackage(ctx, downloadURL, wantSHA256, pkgName, dl)
	if err != nil {
		return err
	}
	if beforeInstall != nil {
		beforeInstall(ipkPath)
	}
	if err := startDetachedUpgrade(ipkPath, version, done); err != nil {
		os.Remove(ipkPath)
		return err
	}
	return nil
}

// verifyFileSHA256 checks path against the hex digest want: a mismatch aborts
// the root opkg install of the file.
func verifyFileSHA256(path, want string) error {
	f, err := os.Open(path)
	if err != nil {
		return fmt.Errorf("verify IPK: %w", err)
	}
	defer f.Close()
	h := sha256.New()
	if _, err := io.Copy(h, f); err != nil {
		return fmt.Errorf("verify IPK: %w", err)
	}
	got := hex.EncodeToString(h.Sum(nil))
	if !strings.EqualFold(got, want) {
		return fmt.Errorf("IPK checksum mismatch: got %s, want %s", got, want)
	}
	return nil
}

func ipkFilenameFromURL(raw, packageName string) (string, error) {
	u, err := url.Parse(raw)
	if err != nil {
		return "", fmt.Errorf("invalid download URL: %w", err)
	}
	if strings.Contains(u.Path, "..") || strings.Contains(u.EscapedPath(), "..") || strings.Contains(strings.ToLower(u.EscapedPath()), "%2e") {
		return "", fmt.Errorf("invalid download URL path: %q", raw)
	}
	name := path.Base(u.Path)
	if name == "" || name == "." || name == "/" {
		return "", fmt.Errorf("invalid download URL path: %q", raw)
	}
	if !isSafeIPKFilename(name, packageName) {
		return "", fmt.Errorf("invalid package filename %q", name)
	}
	return name, nil
}

var safeIPKFilenameRe = regexp.MustCompile(`^[A-Za-z0-9._+-]+$`)

// isSafeIPKFilename — имя файла пакета packageName: «<packageName>_…ipk».
func isSafeIPKFilename(name, packageName string) bool {
	if name == "" || name == "." || name == "/" || packageName == "" {
		return false
	}
	if !strings.HasPrefix(name, packageName+"_") {
		return false
	}
	if !strings.HasSuffix(strings.ToLower(name), ".ipk") {
		return false
	}
	return safeIPKFilenameRe.MatchString(name)
}

// takeUpgradeFailure читает причину отказа из журнала установки. failed — скрипт
// записал отказ; тогда журнал удаляется, чтобы причина не всплыла после
// следующего запуска. Без этой записи журнал не трогаем: его может писать
// живой скрипт.
func takeUpgradeFailure() (f UpgradeFailure, failed bool) {
	raw, _ := os.ReadFile(upgradeLogPath)
	f = UpgradeFailure{Reason: upgradeFailureReason(string(raw)), At: time.Now()}
	f.Hint = upgradeFailureHint(f.Reason)
	if !strings.Contains(string(raw), upgradeFailedMark) {
		return f, false
	}
	if fi, err := os.Stat(upgradeLogPath); err == nil {
		f.At = fi.ModTime()
	}
	_ = os.Remove(upgradeLogPath)
	return f, true
}

// upgradeFailureReason вынимает из лога установки строки ошибок: «* …» из
// «Collected errors» opkg, «wget: …», итог скрипта «upgrade FAILED: …» и команду
// починки.
// Повторы схлопываются, берутся последние maxReasonLines.
func upgradeFailureReason(log string) string {
	const maxReasonLines = 6
	var lines []string
	seen := make(map[string]bool)
	for _, l := range strings.Split(log, "\n") {
		l = strings.TrimSpace(l)
		if rest, ok := strings.CutPrefix(l, "* "); ok {
			// По строке на каждый лишний файл прежней версии — вытеснили бы причину.
			if strings.HasPrefix(rest, "remove_obsolesced_files:") {
				continue
			}
			l = rest
		} else if !strings.HasPrefix(l, "wget: ") && !strings.HasPrefix(l, upgradeFailedMark) && !strings.HasPrefix(l, upgradeRepairMark) {
			continue
		}
		if !seen[l] {
			seen[l] = true
			lines = append(lines, l)
		}
	}
	if len(lines) == 0 {
		return "opkg install failed, see " + upgradeLogPath
	}
	if len(lines) > maxReasonLines {
		lines = lines[len(lines)-maxReasonLines:]
	}
	return strings.Join(lines, "\n")
}

// upgradeFailureHint узнаёт частые причины: DNS (busybox wget «bad address»,
// GNU wget «unable to resolve»), нет места, opkg занят другой установкой.
func upgradeFailureHint(reason string) string {
	r := strings.ToLower(reason)
	switch {
	case strings.Contains(r, "bad address"), strings.Contains(r, "unable to resolve"):
		return "dns"
	case strings.Contains(r, "no space left"):
		return "space"
	case strings.Contains(r, "could not lock"):
		return "lock"
	}
	return ""
}
