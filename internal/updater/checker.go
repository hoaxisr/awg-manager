package updater

import (
	"context"
	"encoding/hex"
	"fmt"
	"net/http"
	"net/url"
	"os"
	osexec "os/exec"
	"path"
	"regexp"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/backup"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/appver"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"github.com/hoaxisr/awg-manager/internal/sys/routerinfo"
	"github.com/hoaxisr/awg-manager/internal/sys/semver"
)

const (
	defaultEntwareRepoURL = "http://repo.hoaxisr.ru"
	repoTimeout           = 30 * time.Second
	downloadTimeout       = downloader.ArtifactTimeout
	downloadDir           = "/opt/tmp"
	pkgName               = "awg-manager"
)

const (
	channelStable  = "stable"
	channelDevelop = "develop"
)

// entwareRepoURL is a variable so tests can override it with httptest server URL.
var entwareRepoURL = defaultEntwareRepoURL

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
	info.packageSize = pkg.Size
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

// buildUpgradeScript собирает detached-скрипт установки: opkg + верификация
// бинаря (не пустой + ELF-магия) + исход в syslog роутера через logger —
// единственный канал, который виден пользователю и без демона, и без нашего
// веба (#571: сбойная запись на накопитель оставила 0-байтный бинарь, а вся
// обвязка молча отчиталась об успехе). IPK удаляется только после успешной
// проверки — иначе остаётся для ручного opkg install.
//
// opkg update перед установкой: зависимости пакета opkg качает по локальному
// списку, а у старого списка файл зависимости на сервере уже заменён новой
// версией (F933). Код update не проверяем — без сети install всё равно
// попробуем: зависимости могут уже стоять. Провал — ненулевой код выхода и
// строка «upgrade FAILED» в логе: демон, если ещё жив, покажет причину в UI.
func buildUpgradeScript(ipkPath, binPath string) string {
	// The real opkg must keep the same open file description if its
	// waiting shell exits. A replacement manager drops only this marked fd.
	return fmt.Sprintf(`sleep 2; opkg update; opkg install "%[1]s"; rc=$?
record(){
 [ -z "$journal" ] && return 0
 [ "$(cat "$journal")" = "install $target $operation" ] || return 1
 umask 077
 echo "$1 $target $operation" > "$journal.next" && mv -f "$journal.next" "$journal"
}
if [ "$rc" = "0" ] && [ -n "$target" ] && [ -x "%[2]s" ] &&
 dd if="%[2]s" bs=4 count=1 2>/dev/null | grep -q ELF &&
 opkg status awg-manager > "$statusfile" &&
 awk -v target="$target" '
 function flush() {
   if (pkg=="awg-manager" && ("v" ver)==("v" target)) {
     matches++
     if (state !~ /^install[ \t]+(ok|hold|user)[ \t]+installed$/) bad=1
   }
   pkg=ver=state=""
   np=nv=ns=0
 }
 { sub(/\r$/, ""); sub(/[ \t]+$/, "") }
 /^$/ { flush();next }
 /^Package:/ { if (++np>1) bad=1;sub(/^Package:[ \t]*/,"");pkg=$0 }
 /^Version:/ { if (++nv>1) bad=1;sub(/^Version:[ \t]*/,"");ver=$0 }
 /^Status:/ { if (++ns>1) bad=1;sub(/^Status:[ \t]*/,"");state=$0 }
 END { flush();exit (bad || matches!=1) }
 ' "$statusfile" &&
 [ "$("%[2]s" -version)" = "awg-manager version $target" ] && record done; then
 rm -f "%[1]s" "$statusfile"
 logger -t awg-manager "upgrade: opkg install OK, binary verified"
else
 record failed
 rm -f "$statusfile"
 echo "upgrade FAILED: opkg rc=$rc; expected version $target not confirmed"
 logger -t awg-manager -p daemon.err "upgrade FAILED: opkg rc=$rc or unconfirmed binary %[2]s; ipk kept: %[1]s"
 exit 1
fi`, ipkPath, binPath)
}

// startDetachedUpgrade запускает установку отдельным сеансом. done (может
// быть nil) зовётся с итогом скрипта, если демон его дождался: при успехе
// prerm пакета останавливает демон раньше, так что done(nil) почти не бывает.
var startDetachedUpgrade = func(ipkPath string, done func(error), guard *os.File, target, id string) error {
	cmd := osexec.Command("sh", "-c", buildUpgradeScript(ipkPath, installedBinPath))
	if id == "" {
		id = fmt.Sprint(time.Now().UnixNano())
	}
	journal := ""
	if guard != nil {
		if !safeIPKFilenameRe.MatchString(target) {
			return fmt.Errorf("missing or invalid upgrade target")
		}
		ownerDir := maintenance.InstallerGuard(guard.Name())
		if err := os.Mkdir(ownerDir, 0700); err != nil && !os.IsExist(err) {
			return err
		}
		if st, err := os.Lstat(ownerDir); err != nil || !st.IsDir() {
			return fmt.Errorf("invalid installer guard")
		}
		owner, err := backup.LockOperation(ownerDir)
		if err != nil {
			return err
		}
		cmd.ExtraFiles = []*os.File{guard}
		if owner != nil {
			defer owner.Close()
			cmd.ExtraFiles = append(cmd.ExtraFiles, owner)
		}
		journal = upgradeJournal(guard.Name())
		if err := storage.AtomicWritePerm(journal, []byte("install "+target+" "+id), 0600); err != nil {
			return err
		}
	}
	cmd.Env = append(os.Environ(), "operation="+id, "target="+target, "journal="+journal, "statusfile="+ipkPath+".status.tmp")
	if guard != nil {
		cmd.Env = append(cmd.Env, "AWGM_INSTALL_GUARD="+guard.Name())
	}
	if logf, err := os.OpenFile(upgradeLogPath, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0644); err == nil {
		cmd.Stdout = logf
		cmd.Stderr = logf
		defer logf.Close() // child keeps its own fd after Start
	}
	setUpgradeDetachedProcess(cmd)
	if err := cmd.Start(); err != nil {
		if journal != "" {
			_ = os.Remove(journal)
		}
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

type artifact struct {
	delay     *int64
	url, sha  string
	size      int64
	operation string
	target    string
	validate  func() error
	onCommit  func()
	guard     *os.File
	report    func(phase string, n, total int64)
}

func downloadPackage(ctx context.Context, file artifact, packageName string, dl Downloader) (string, error) {
	return downloadInto(ctx, file, packageName, dl, downloadDir)
}

func downloadInto(ctx context.Context, file artifact, packageName string, dl Downloader, dir string) (string, error) {
	if dl == nil {
		dl = newDefaultDownloader()
	}
	filename, err := ipkFilenameFromURL(file.url, packageName)
	if err != nil {
		return "", err
	}
	if file.size < 0 || file.size > ipkMaxBytes {
		return "", fmt.Errorf("IPK exceeds size limit")
	}
	if file.sha != "" {
		if b, e := hex.DecodeString(file.sha); e != nil || len(b) != 32 {
			return "", fmt.Errorf("invalid IPK SHA256sum")
		}
	}
	ipkPath := dir + "/" + filename
	if err := ctx.Err(); err != nil {
		return "", err
	}
	key := "awgm-update-ipk/" + packageName
	if file.sha != "" {
		if ready, e := downloader.StagedPackage(ctx, ipkPath, key, file.sha, file.size, ipkMaxBytes); e != nil || ready != "" {
			return ready, e
		}
		if valid, e := downloader.LegacyPackage(ctx, ipkPath, file.sha, file.size, ipkMaxBytes); e != nil {
			return "", e
		} else if valid {
			return ipkPath, nil
		}
	}
	if err := downloader.AdoptLegacy(ipkPath, "awgm-update-ipk", key, file.sha, file.size); err != nil {
		return "", err
	}

	// Do not charge a retained prefix twice. Size is compressed package
	// size; opkg still owns the installed-size check during activation.
	if file.size > 0 {

		if free, ok := routerinfo.FreeBytes(dir); ok && free < file.size {
			if err := downloader.DiscardStale(ipkPath, key, file.sha, file.size); err != nil {
				return "", err
			}
			if remaining := file.size - downloader.PartialBytes(ipkPath, key, file.sha, file.size); remaining > 0 {
				if free, ok = routerinfo.FreeBytes(dir); ok && free < remaining {
					return "", fmt.Errorf("no space left for IPK: need %d bytes, have %d", remaining, free)
				}
			}
		}
	}
	var resume *downloader.ResumePolicy
	var progress func(int64, int64)
	// Old indexes without a checksum may still download, but never append.
	if file.sha != "" {
		resume = &downloader.ResumePolicy{StagePackage: true, StorageKey: key, ExpectedSHA256: file.sha, ExpectedSize: file.size}
		if file.report != nil {
			progress = func(n, total int64) { file.report("download", n, total) }
			resume.OnWait = func(_, _, ms int64) {
				if file.delay != nil {
					*file.delay = ms
				}
			}
			resume.OnRetry = func(n, total int64) { file.report("retry", n, total) }
		}
	}
	result, err := dl.DownloadFile(ctx, downloader.FileRequest{
		Resume: resume, ExpectedBytes: file.size,
		Progress: progress,
		Request: downloader.Request{
			Purpose:      "awgm-update-ipk",
			UserAgent:    appver.UA(),
			URL:          file.url,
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
	if file.sha != "" && result.Path == downloader.PackagePath(ipkPath, key) {
		ipkPath = result.Path
	}
	if err := verifyFileSHA256(ctx, ipkPath, file.sha); err != nil {
		if ctx.Err() != nil && file.sha != "" && result.Path == downloader.PackagePath(dir+"/"+filename, key) {
			return "", httpdownload.Ready(err, ipkPath)
		}
		if ctx.Err() == nil {
			os.Remove(ipkPath)
		}
		return "", err
	}
	return ipkPath, nil
}

// beforeInstall (может быть nil) зовётся с путём пакета после скачивания и
// проверки, перед установкой: снимок не пишется, если обновление не дошло до
// установки.
func upgradeWithDownloader(ctx context.Context, file artifact, dl Downloader, beforeInstall func(ipkPath string), done func(error)) error {
	ipkPath, err := downloadPackage(ctx, file, pkgName, dl)
	if err != nil {
		return err
	}
	keep := func(err error) error {
		if file.sha == "" {
			os.Remove(ipkPath)
			return err
		}
		return httpdownload.Ready(err, ipkPath)
	}
	if err := ctx.Err(); err != nil {
		return keep(err)
	}
	if file.report != nil {
		file.report("install", 0, 0)
	}
	if beforeInstall != nil {
		beforeInstall(ipkPath)
	}
	if err := ctx.Err(); err != nil {
		return keep(err)
	}
	if file.validate != nil {
		if e := file.validate(); e != nil {
			return keep(e)
		}
	}
	if e := ctx.Err(); e != nil {
		return keep(e)
	}
	if file.onCommit != nil {
		file.onCommit()
	}
	if err := startDetachedUpgrade(ipkPath, done, file.guard, file.target, file.operation); err != nil {
		return keep(err)
	}
	return nil
}

// verifyFileSHA256 checks path against the hex digest want. Empty want is
// accepted (older repo indexes without SHA256sum) — but when the index does
// provide a digest, a mismatch aborts the root opkg install of the file.
func verifyFileSHA256(ctx context.Context, path, want string) error {
	if want == "" {
		return nil
	}
	got, err := httpdownload.Digest(ctx, path)
	if err != nil {
		return fmt.Errorf("verify IPK: %w", err)
	}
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

// upgradeFailureReason вынимает из лога установки строки ошибок: «* …» из
// «Collected errors» opkg, «wget: …» и итог скрипта «upgrade FAILED: …».
// Повторы схлопываются, берутся последние maxReasonLines.
func upgradeFailureReason(log string) string {
	const maxReasonLines = 6
	var lines []string
	seen := make(map[string]bool)
	for _, l := range strings.Split(log, "\n") {
		l = strings.TrimSpace(l)
		if rest, ok := strings.CutPrefix(l, "* "); ok {
			l = rest
		} else if !strings.HasPrefix(l, "wget: ") && !strings.HasPrefix(l, "upgrade FAILED") {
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
