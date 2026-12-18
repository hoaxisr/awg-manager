package singbox

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/sys/perftrace"
)

// IsInstalled reports whether the sing-box binary exists at the absolute
// path and is executable. Uses os.Stat instead of exec.LookPath so it
// checks our managed path only — not an unrelated user-installed sing-box
// somewhere on PATH.
func (o *Operator) IsInstalled() (bool, string) {
	if !isExecutable(o.binary) {
		return false, ""
	}
	v, _ := o.detectVersionAndFeaturesCached(context.Background())
	return true, v
}

// RequiredVersion is the version this awg-manager build is pinned to.
// Returns empty when the installer is not wired (legacy paths or tests).
func (o *Operator) RequiredVersion() string {
	if o.inst == nil {
		return ""
	}
	return o.inst.RequiredVersion()
}

// GetStatus returns install + run status.
func (o *Operator) GetStatus(ctx context.Context) Status {
	defer perftrace.LogDuration(o.runtimeLogger, "perf", "GetStatus", "total", time.Now())
	frame := o.InstallFrame()
	s := Status{InstallBusy: frame != nil || o.installBusy.Load(), Progress: frame}
	if p, e := o.pendingSync(); e == nil && p != nil && isExecutable(o.binary) {
		s.SyncPending = true
		s.SyncID = o.visibleSyncID(ctx, p)
	}
	removal, markerErr := os.ReadFile(o.removalPath())
	s.RemovalPending = markerErr == nil && string(removal) == "removing-v1"
	if isExecutable(o.binary) {
		s.Installed = true
		if o.inst != nil && !s.SyncPending {
			migration, _ := o.inst.MigrationDigest()
			s.RecoveryAvailable = markerErr == nil && !s.RemovalPending
			if migration != "" && os.IsNotExist(markerErr) {
				if sum, e := o.inst.CurrentSHA256(); e == nil {
					s.CleanupPending = strings.EqualFold(sum, migration)
					s.RecoveryAvailable = !s.CleanupPending
				}
			}
		}
		s.Version, s.Features = o.detectVersionAndFeaturesCached(ctx)
		s.Capabilities = o.capabilities(ctx)
	}
	if running, pid := o.proc.IsRunning(); running {
		s.Running = true
		s.PID = pid
	}
	if cfg, err := o.loadConfig(); err == nil {
		s.TunnelCount = len(cfg.Tunnels())
	}
	s.ProxyComponent = ndmsinfo.HasProxyComponent()
	s.NDMSProxyEnabled = o.isNDMSProxyEnabled()
	if !s.Running {
		s.LastError = o.LastError()
	}
	s.CurrentVersion = s.Version
	s.RequiredVersion = o.RequiredVersion()
	if o.inst != nil && s.CurrentVersion != "" && s.RequiredVersion != "" {
		s.CurrentSHA256, _ = o.inst.CurrentSHA256()
		s.RequiredSHA256 = o.inst.RequiredSHA256()
		s.UpdateAvailable = s.CurrentVersion != s.RequiredVersion || !o.inst.MatchesPinnedBytes(s.CurrentVersion)
	} else {
		s.UpdateAvailable = s.CurrentVersion != "" && s.RequiredVersion != "" && s.CurrentVersion != s.RequiredVersion
	}
	if o.inst != nil {
		s.InstallState = string(o.inst.EvaluateInstallState(s.CurrentVersion))
		s.RequiredBytes = o.inst.RequiredDiskBytes()
		if free, ok := o.inst.FreeBytes(); ok {
			s.FreeBytes = free
		}
	}
	return s
}

// detectVersion — субпроцесс `<binary> version`. Последний фолбэк для
// чужого бинаря до его первого старта; на UPX-сборках с малой RAM может
// падать (стубу нужно ~90 МБ), поэтому все остальные источники — раньше.
func detectVersion(ctx context.Context, binary string) string {
	probeCtx, cancel := context.WithTimeout(ctx, singboxVersionProbeTimeout)
	defer cancel()
	out, err := exec.CommandContext(probeCtx, binary, "version").Output()
	if err != nil {
		return ""
	}
	return parseSingboxVersionOutput(string(out))
}

// versionProbeEmptyRetry — как долго пустой результат пробы отдаётся из кэша.
var versionProbeEmptyRetry = time.Minute

// detectVersionAndFeaturesCached возвращает (version, features) для managed
// sing-box. Источники версии по убыванию дешевизны (resolveVersionLocked):
//
//  1. In-memory кэш по отпечатку "<mtime>_<size>" бинаря (stat, ~10 µс);
//     пустой результат держится versionProbeEmptyRetry, потом проба снова.
//  2. Sidecar <binary>.meta.json с mtime ≥ mtime бинаря — переживает
//     перезапуски демона и роутера.
//  3. SHA256 бинаря равен pinned ⇒ версия = pinned (SHA уже кэширован
//     установщиком для решения об обновлении).
//  4. Наш процесс запущен и /proc/<pid>/exe — это тот же файл ⇒ Clash
//     API /version. Покрывает UPX-копии и свои сборки без второй
//     распаковки бинаря в RAM (#868). Требует Clash API без secret —
//     наш 00-base.json его не ставит (на том же держится IsHealthy).
//  5. Субпроцесс `<binary> version` — только чужой бинарь до первого
//     старта.
//
// Источники 3–5 пишут sidecar, дальше работает шаг 2. Теги — из
// featuresForVersion, у бинаря не пробуются.
//
// Стоимость на холодном пути: шаг 3 хэширует ~80 МБ (~13 с на softfloat
// MIPS) под versionProbeMu, если кэш SHA установщика пуст и sidecar нет —
// то есть только для подменённого руками бинаря, и один раз на файл.
// Раньше тот же путь тратил до 15 с в субпроцессе.
func (o *Operator) detectVersionAndFeaturesCached(ctx context.Context) (string, []string) {
	fingerprint := binaryFingerprint(o.binary)
	if fingerprint == "" {
		return "", nil
	}

	o.versionProbeMu.Lock()
	defer o.versionProbeMu.Unlock()

	if o.versionProbeFingerprint == fingerprint {
		if o.versionProbeValue != "" {
			return o.versionProbeValue, o.featuresForVersion(o.versionProbeValue)
		}
		if time.Now().Before(o.versionProbeRetryAt) {
			return "", nil
		}
	}
	v := o.resolveVersionLocked(ctx)
	o.versionProbeValue = v
	o.versionProbeFingerprint = fingerprint
	o.versionProbeRetryAt = time.Now().Add(versionProbeEmptyRetry)
	return v, o.featuresForVersion(v)
}

// resolveVersionLocked — шаги 2–5 из detectVersionAndFeaturesCached.
// Вызывается под versionProbeMu.
func (o *Operator) resolveVersionLocked(ctx context.Context) string {
	if meta, ok := readFreshSidecar(o.binary); ok {
		return meta.Version
	}
	if o.inst != nil && o.inst.MatchesPinnedBytes("") {
		v := o.inst.RequiredVersion()
		_ = writeSidecar(o.binary, v)
		return v
	}
	// proc/clash nil у минимальных тестовых Operator'ов (operator_manual_stop_test.go).
	if o.proc != nil && o.clash != nil {
		if running, pid := o.proc.IsRunning(); running && o.exeIs(pid, o.binary) {
			if v, err := o.clash.Version(ctx); err == nil {
				_ = writeSidecar(o.binary, v)
				return v
			}
		}
	}
	v := detectVersion(ctx, o.binary)
	if v != "" {
		_ = writeSidecar(o.binary, v)
	}
	return v
}

// exeIs — шов для тестов поверх processExeIs (в тесте pid = сам тест,
// его /proc/self/exe никогда не совпадёт с фейковым скриптом).
func (o *Operator) exeIs(pid int, binary string) bool {
	if o.exeMatches != nil {
		return o.exeMatches(pid, binary)
	}
	return processExeIs(pid, binary)
}

// processExeIs сообщает, что /proc/<pid>/exe и binary — один и тот же файл
// (inode). Отсекает случай «бинарь подменили при живом процессе»: Clash
// ответил бы версией СТАРОГО процесса, и она осела бы в sidecar НОВОГО
// файла. Для UPX-стуба exe остаётся упакованным файлом — сравнение честное.
func processExeIs(pid int, binary string) bool {
	exe, err := os.Stat(fmt.Sprintf("/proc/%d/exe", pid))
	if err != nil {
		return false
	}
	bin, err := os.Stat(binary)
	return err == nil && os.SameFile(exe, bin)
}

// resetVersionCache забывает версию: после Uninstall файла нет, кэшу
// нечего описывать (раньше это делал refreshVersionProbeAfterSwap,
// получая "" от пробы отсутствующего файла).
func (o *Operator) resetVersionCache() {
	o.versionProbeMu.Lock()
	o.versionProbeValue, o.versionProbeFingerprint = "", ""
	o.versionProbeMu.Unlock()
}

// recordPinnedVersion — после Install/Update на диске лежат байты, SHA
// которых только что проверен: версия известна без пробы.
// Пишет sidecar и кэш, чтобы первый же /singbox/status не хэшировал
// и не спавнил.
func (o *Operator) recordPinnedVersion() {
	if o.inst == nil {
		return
	}
	v := o.inst.RequiredVersion()
	_ = writeSidecar(o.binary, v)
	o.versionProbeMu.Lock()
	o.versionProbeValue = v
	o.versionProbeFingerprint = binaryFingerprint(o.binary)
	o.versionProbeMu.Unlock()
}

// binaryFingerprint returns "<mtime_unixnano>_<size>" for the binary
// (cache key), or "" if stat fails.
func binaryFingerprint(path string) string {
	fi, err := os.Stat(path)
	if err != nil {
		return ""
	}
	return fmt.Sprintf("%d_%d", fi.ModTime().UnixNano(), fi.Size())
}

// featuresForVersion — теги сборки для версии v. Наши сборки известны
// наперёд: pinned-версия ⇒ installer.RequiredTags. Любая другая (своя
// сборка, старый бинарь) ⇒ nil = «неизвестно»; гейты outbound-типов
// в этом случае молчат и оставляют решение самому sing-box.
func (o *Operator) featuresForVersion(v string) []string {
	if v == "" {
		return nil
	}
	pinned := installer.RequiredVersion
	if o.inst != nil {
		pinned = o.inst.RequiredVersion()
	}
	if v != pinned {
		return nil
	}
	return append([]string(nil), installer.RequiredTags...)
}

// metaSidecar — содержимое <binary>.meta.json. Поле features старых
// сайдкаров игнорируется: теги теперь из installer.RequiredTags.
type metaSidecar struct {
	Version string `json:"version"`
	// Size — размер бинаря на момент записи: upx/upx -d на месте и cp -p
	// сохраняют mtime, и подменённый бинарь другой версии иначе отдал бы
	// старую версию из сайдкара (F137). 0 — сайдкар без поля (старый или
	// положенный руками), сверяется только по mtime.
	Size int64 `json:"size,omitempty"`
	// Capabilities — токены строки `Capabilities:`; nil (null или нет поля) =
	// неизвестно, [] = строки нет. Без omitempty: пустой список — тоже знание.
	Capabilities []string `json:"capabilities"`
}

// readFreshSidecar returns the sidecar contents iff the file exists,
// its mtime is ≥ the binary's mtime, the JSON parses and its size (when
// recorded) matches the binary. Any failure
// returns ok=false — caller falls through to the next source in
// resolveVersionLocked.
func readFreshSidecar(binary string) (metaSidecar, bool) {
	biFi, err := os.Stat(binary)
	if err != nil {
		return metaSidecar{}, false
	}
	scPath := binary + singboxMetaSidecarSuffix
	scFi, err := os.Stat(scPath)
	if err != nil {
		return metaSidecar{}, false
	}
	if scFi.ModTime().Before(biFi.ModTime()) {
		return metaSidecar{}, false
	}
	data, err := os.ReadFile(scPath)
	if err != nil {
		return metaSidecar{}, false
	}
	var m metaSidecar
	if err := json.Unmarshal(data, &m); err != nil {
		return metaSidecar{}, false
	}
	if m.Version == "" || (m.Size != 0 && m.Size != biFi.Size()) {
		return metaSidecar{}, false
	}
	return m, true
}

// writeSidecar persists version next to the binary so subsequent reads
// (this process or after restart) skip the subprocess.
// Best-effort: read-only filesystem / permission errors are returned
// for logging but never abort the caller's flow.
func writeSidecar(binary, version string) error {
	return writeSidecarMeta(binary, metaSidecar{Version: version})
}

func writeSidecarMeta(binary string, m metaSidecar) error {
	if fi, err := os.Stat(binary); err == nil {
		m.Size = fi.Size()
	}
	data, err := json.Marshal(m)
	if err != nil {
		return err
	}
	return os.WriteFile(binary+singboxMetaSidecarSuffix, data, 0o644)
}

// parseSingboxVersionOutput возвращает версию (третье поле строки
// `sing-box version …` или, у форка с awgm.40, `awgm-box version …`; регистр
// и дефис в имени не важны). Строка `Tags:` больше не разбирается — теги
// известны из installer.RequiredTags.
func parseSingboxVersionOutput(out string) string {
	versionRe := regexp.MustCompile(`(?i)\b(?:sing|awgm)-?box\b\s+version\b\s+([^\s]+)`)
	for _, line := range strings.Split(out, "\n") {
		if m := versionRe.FindStringSubmatch(strings.TrimSpace(line)); len(m) == 2 {
			return strings.TrimSpace(m[1])
		}
	}
	return ""
}

// IsPresent reports whether the managed sing-box binary exists and is executable.
// Fast path for UI/system probes that must not block on `sing-box version`.
func (o *Operator) IsPresent() bool {
	return isExecutable(o.binary)
}

// Install downloads the managed sing-box binary, verifies SHA256, and
// places it at /opt/etc/awg-manager/singbox/awgm-box. Used by the UI
// "Install" action when sing-box is not yet present.
func (o *Operator) Install(ctx context.Context) error { return o.InstallRequest(ctx, "", true) }

var ErrRecoveryRunning = errors.New("stop sing-box before reinstalling")

// A non-empty task ID means sync only. Never fall through to activation.
func (o *Operator) InstallRequest(ctx context.Context, task string, reinstall bool) (result error) {
	ctx, leave, err := maintenance.Default.Begin(ctx, true)
	if errors.Is(err, maintenance.Busy) {
		return ErrInstallInProgress
	}
	if err != nil {
		return err
	}
	defer leave()
	release, err := o.beginInstall()
	if err != nil {
		return err
	}
	defer release()
	if o.inst == nil {
		return fmt.Errorf("installer not wired")
	}
	pending, e := o.pendingSync()
	if e != nil {
		return e
	}
	if b, e := os.ReadFile(o.removalPath()); e == nil && string(b) == "removing-v1" {
		return ErrSyncChanged
	} else if e != nil && !os.IsNotExist(e) {
		return e
	}
	if task == "" && reinstall && pending == nil && isExecutable(o.binary) {
		if _, err := os.Lstat(o.removalPath()); os.IsNotExist(err) {
			marker, err := o.inst.MigrationDigest()
			if err != nil {
				return err
			}
			if marker != "" {
				sum, err := httpdownload.Digest(ctx, o.binary)
				if err != nil {
					return err
				}
				if strings.EqualFold(sum, marker) {
					return nil
				}
			}
		}
	}
	if task == "" && !reinstall && isExecutable(o.binary) {
		return ErrSyncChanged
	}
	if task != "" {
		if pending == nil {
			return nil
		}
		if o.visibleSyncID(ctx, pending) != task {
			return ErrSyncChanged
		}
	}
	o.installFrame.Store(&events.SingboxInstallProgressEvent{OperationID: events.OperationID(), Sequence: 1, Op: "install", Phase: "download"})
	defer o.closeFrame("install", &result)

	if pending != nil {
		if e = o.reconcileActivation(ctx, pending); e != nil {
			return e
		}
		p, e := o.verifiedSync(ctx)
		if e != nil {
			return e
		}
		if p != nil {
			if task != "" && p.ID != task {
				return ErrSyncChanged
			}
			if e = maintenance.Commit(ctx); e != nil {
				return e
			}
			retry, cancel := context.WithTimeout(context.WithoutCancel(ctx), time.Minute)
			defer cancel()
			return o.finishSync(retry, p)
		}
		if isExecutable(o.binary) {
			return nil
		}
	}
	if task != "" {
		return nil
	}
	if isExecutable(o.binary) {
		if running, _ := o.proc.IsRunning(); running {
			return ErrRecoveryRunning
		}
	}
	ctx = httpdownload.VerificationScope(ctx)
	if err := o.inst.Prepare(ctx); err != nil {
		return err
	}
	if o.inst.EvaluateInstallState("").NoSpace() {
		// Текст ошибки пустой: кадр только закрывает прогресс, а локализованную
		// причину UI берёт из кода NO_SPACE в ответе.
		if o.installProgress != nil {
			o.emitInstall("install", "error", 0, 0, "", 0)
		}
		return o.inst.SpaceFailure(ctx)
	}
	report := func(phase string, downloaded, total int64, errMsg string) {
		if o.installProgress != nil {
			o.emitInstall("install", phase, downloaded, total, errMsg, 0)
		}
	}
	bytesProgress := func(downloaded, total int64) {
		report("download", downloaded, total, "")
	}
	tmp, err := o.inst.DownloadWithRetry(ctx, bytesProgress, func(n, total, delay int64) {
		if o.installProgress != nil {
			o.emitInstall("install", "retry", n, total, "", delay)
		}
	})
	if err != nil {
		report("error", 0, 0, progressErrText(err))
		return fmt.Errorf("download sing-box: %w", err)
	}
	if err := o.inst.ActivationSpace(tmp); err != nil {
		report("error", 0, 0, "")
		return err
	}
	if err := maintenance.Commit(ctx); err != nil {
		report("error", 0, 0, err.Error())
		return httpdownload.Ready(err, tmp)
	}
	// Commit starts here. Client disconnect must not interrupt proxy restoration.
	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), time.Minute)
	defer cancel()
	p := &syncWork{SHA: o.inst.RequiredSHA256(), Aux: o.postInstallSync != nil, Subs: o.subProxySync != nil}
	if running, _ := o.proc.IsRunning(); running {
		return ErrRecoveryRunning
	}
	if e := o.stageActivation(ctx, p, true); e != nil {
		return httpdownload.Ready(e, tmp)
	}
	report("activate", 0, 0, "")
	if err := o.inst.Activate(tmp); err != nil {
		report("error", 0, 0, err.Error())

		return fmt.Errorf("activate sing-box: %w", err)
	}
	if e := o.completeActivation(p); e != nil {
		return e
	}
	if err := o.finishSync(ctx, p); err != nil {
		report("error", 0, 0, err.Error())
		return err
	}
	report("done", 0, 0, "")
	return nil
}

// progressErrText — текст ошибки для кадра прогресса. Для ErrNoSpace пустой:
// причину UI локализует по коду NO_SPACE из ответа, русский текст бэкенда
// в кадре обошёл бы перевод.
func progressErrText(err error) string {
	if errors.Is(err, ErrNoSpace) {
		return ""
	}
	return err.Error()
}

func (o *Operator) removalPath() string { return filepath.Clean(o.dir) + ".removed" }
func (o *Operator) confirmManualInstall() error {
	if _, e := os.Lstat(o.removalPath()); os.IsNotExist(e) {
		return nil
	} else if e != nil {
		return e
	}
	return os.Remove(o.removalPath())
}

// Uninstall снимает установленный движок: останавливает процесс и удаляет
// каталог движка целиком (бинарь, слоты config.d, кэш FakeIP, pid) вместе с
// журналами процесса.
//
// Каталог принадлежит нам целиком — это подкаталог singbox в данных AWGM, а не
// общее место, — поэтому сносим его одним движением, без разбора файлов по
// именам. Настройки AWGM (подписки, правила маршрутизации, device-proxy) живут
// в settings.json и здесь не трогаются: повторная установка возвращает рабочее
// состояние.
//
// Идемпотентно: отсутствующий каталог не ошибка. Гейт «маршрутизация включена»
// стоит выше, на уровне API: снимать за пользователя правила iptables и
// OpkgTun эта функция не умеет и не должна.
func (o *Operator) Uninstall(ctx context.Context) error {
	ctx, leave, err := maintenance.Default.Begin(ctx, true)
	if errors.Is(err, maintenance.Busy) {
		return ErrInstallInProgress
	}
	if err != nil {
		return err
	}
	defer leave()
	release, err := o.beginInstall()
	if err != nil {
		return err
	}
	defer release()

	if err := maintenance.Commit(ctx); err != nil {
		return err
	}
	// This preference survives deletion of the managed directory and is backed up with settings.
	if err := storage.AtomicWritePerm(o.removalPath(), []byte("removing-v1"), 0600); err != nil {
		return fmt.Errorf("persist manual removal: %w", err)
	}
	o.cancelProxyRestore()
	if err := o.removeEngineProxies(ctx); err != nil {
		return err
	}

	// Стоп до удаления файлов: работающий процесс держал бы конфиг и pid, а
	// снесённый под ним бинарь оставил бы демона-сироту без возможности
	// перезапуска.
	if err := o.proc.Stop(); err != nil {
		return fmt.Errorf("stop sing-box: %w", err)
	}

	if err := os.Remove(o.syncPath()); err != nil && !os.IsNotExist(err) {
		return err
	}
	logDir := o.proc.effectiveLogDir()
	targets := []string{
		o.dir,
		filepath.Join(logDir, procOutLogName),
		filepath.Join(logDir, procErrLogName),
	}
	var errs []error
	for _, path := range targets {
		if err := os.RemoveAll(path); err != nil {
			errs = append(errs, fmt.Errorf("remove %s: %w", path, err))
		}
	}
	if len(errs) > 0 {
		return errors.Join(errs...)
	}
	o.resetVersionCache()
	return storage.AtomicWritePerm(o.removalPath(), []byte("removed-v1"), 0600)
}

// ownedEngineProxies — NDMS ProxyN движка: туннелей из 10-tunnels.json и
// подписок со сводными группами (description = тег / Label). Отказ чтения
// туннелей возвращается вместе с прокси подписок — уборка пакета снимает хотя
// бы их (F724).
func (o *Operator) ownedEngineProxies() ([]ProxyMark, error) {
	var owned []ProxyMark
	cfg, err := o.loadConfig()
	if err != nil && !os.IsNotExist(err) {
		err = fmt.Errorf("read tunnels: %w", err)
	} else {
		err = nil
	}
	if cfg != nil {
		for _, t := range cfg.Tunnels() {
			owned = append(owned, ProxyMark{Name: t.ProxyInterface, Desc: t.Tag})
		}
	}
	for _, sp := range o.subscriptionProxies() {
		owned = append(owned, ProxyMark{Name: proxyName(sp.Index), Desc: sp.Label})
	}
	return owned, err
}

// removeEngineProxies снимает NDMS ProxyN туннелей из 10-tunnels.json и
// подписок: без движка все они — прокси на мёртвый порт. Туннели к тому же
// исчезают вместе с каталогом, и их прокси остались бы сиротами, неудаляемыми
// из панели (F723); прокси подписок возвращает Install. Снимается только своё
// (description = тег / Label), как в RemoveTunnel. Метку отложенного сноса
// здесь не ставим: файл меток лежит в том же каталоге и сносится вместе с ним,
// — поэтому отказ NDMS прерывает удаление до того, как что-то стёрто, и его
// можно повторить.
func (o *Operator) removeEngineProxies(ctx context.Context) error {
	o.migrationMu.Lock()
	defer o.migrationMu.Unlock()
	owned, err := o.ownedEngineProxies()
	if err != nil {
		return err
	}
	for _, m := range owned {
		idx, err := parseProxyIdx(m.Name)
		if err != nil || idx < 0 {
			continue
		}
		err = o.proxyMgr.RemoveProxy(ctx, idx, m.Desc)
		if errors.Is(err, ErrProxyForeign) {
			o.log.Warn("uninstall: proxy skipped, not ours", "name", m.Name, "err", err)
			continue
		}
		if err != nil {
			return fmt.Errorf("remove %s (%s): %w", m.Name, m.Desc, err)
		}
	}
	return nil
}

// Update replaces an installed managed binary with the version this
// awg-manager build is pinned to. Stops sing-box, swaps the binary, restarts.
// No-op when current binary matches both the required version and SHA256.
func (o *Operator) Update(ctx context.Context) error {
	return o.UpdateIf(ctx, nil)
}

// UpdateIf checks the automatic update policy at the commit boundary.
// Once the managed process has stopped, activation must finish.
func (o *Operator) UpdateIf(ctx context.Context, allowed func() error) (result error) {
	commit := func(c context.Context) error {
		if allowed != nil {
			if e := allowed(); e != nil {
				return e
			}
		}
		return maintenance.Commit(c)
	}
	ctx, leave, err := maintenance.Default.Begin(ctx, true)
	if errors.Is(err, maintenance.Busy) {
		return ErrInstallInProgress
	}
	if err != nil {
		return err
	}
	defer leave()
	release, err := o.beginInstall()
	if err != nil {
		return err
	}
	defer release()
	o.installFrame.Store(&events.SingboxInstallProgressEvent{OperationID: events.OperationID(), Sequence: 1, Op: "update", Phase: "download"})
	defer o.closeFrame("update", &result)

	if o.inst == nil {
		return fmt.Errorf("installer not wired")
	}
	if _, e := os.Lstat(o.removalPath()); e == nil {
		return ErrSyncChanged
	} else if !os.IsNotExist(e) {
		return e
	}
	prior, e := o.pendingSync()
	if e != nil {
		return e
	}
	if prior != nil && prior.Activation != nil {
		if allowed != nil {
			if e = allowed(); e != nil {
				return e
			}
		}
		if e = o.reconcileActivation(ctx, prior); e != nil {
			return e
		}
	}
	pending, e := o.verifiedSync(ctx)
	if e != nil {
		return e
	}
	ctx = httpdownload.VerificationScope(ctx)
	if err := o.inst.Prepare(ctx); err != nil {
		return err
	}
	// MatchesPinnedBytes сам требует версию pinned, когда SHA не совпал
	// (UPX-копия); при совпавшем SHA версия не важна — байты уже наши.
	cur, _ := o.detectVersionAndFeaturesCached(ctx)
	if o.inst.MatchesPinnedBytes(cur) {
		if marker, err := o.inst.MigrationDigest(); err != nil {
			return err
		} else if marker != "" {
			sum, err := httpdownload.Digest(ctx, o.binary)
			if err != nil {
				return err
			}
			if !strings.EqualFold(sum, marker) {
				return ErrSyncChanged
			}
		}
		if pending != nil {
			if e := commit(ctx); e != nil {
				return e
			}
			retry, cancel := context.WithTimeout(context.WithoutCancel(ctx), time.Minute)
			defer cancel()
			return o.finishSync(retry, pending)
		}
		return nil
	}
	// "" — UPX-копия pinned-версии уже отсечена проверкой выше,
	// версия на решение гейта больше не влияет.
	if o.inst.EvaluateInstallState("").NoSpace() {
		if o.installProgress != nil {
			o.emitInstall("update", "error", 0, 0, "", 0)
		}
		return o.inst.SpaceFailure(ctx)
	}
	report := func(phase string, downloaded, total int64, errMsg string) {
		if o.installProgress != nil {
			o.emitInstall("update", phase, downloaded, total, errMsg, 0)
		}
	}
	bytesProgress := func(downloaded, total int64) {
		report("download", downloaded, total, "")
	}
	tmp, err := o.inst.DownloadWithRetry(ctx, bytesProgress, func(n, total, delay int64) {
		if o.installProgress != nil {
			o.emitInstall("update", "retry", n, total, "", delay)
		}
	})
	if err != nil {
		report("error", 0, 0, progressErrText(err))
		return fmt.Errorf("download sing-box: %w", err)
	}
	if err := o.inst.ActivationSpace(tmp); err != nil {
		report("error", 0, 0, "")
		return err
	}
	if err := commit(ctx); err != nil {
		report("error", 0, 0, err.Error())
		return httpdownload.Ready(err, tmp)
	}
	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), time.Minute)
	defer cancel()
	if pending == nil {
		pending = &syncWork{}
	}
	if e := o.stageActivation(ctx, pending, false); e != nil {
		return httpdownload.Ready(e, tmp)
	}
	wasRunning, _ := o.proc.IsRunning()
	if wasRunning {
		report("stop", 0, 0, "")
		if err := o.proc.Stop(); err != nil {

			report("error", 0, 0, err.Error())
			return fmt.Errorf("stop: %w", err)
		}
	}
	report("activate", 0, 0, "")
	if err := o.inst.Activate(tmp); err != nil {
		// Activate already removed the tmp on failure; we now have an
		// awkward state — daemon stopped, old binary still in place,
		// no swap. Surface the terminal "error" event first so the SSE
		// stream closes from the UI's perspective immediately, then do
		// the best-effort restart in the background — startAndWait can
		// take up to 15s and we don't want it to hold the progress bar
		// hostage on a stale "activate" frame.
		report("error", 0, 0, err.Error())
		if wasRunning {
			if _, startErr := o.startAndWait(ctx); startErr != nil {
				o.log.Warn("update: failed to restart after Activate error", "err", startErr)
			}
		}
		return fmt.Errorf("activate: %w", err)
	}
	if e := o.completeActivation(pending); e != nil {
		if wasRunning {
			_, restart := o.startAndWait(ctx)
			return errors.Join(e, restart)
		}
		return e
	}
	if wasRunning {
		report("start", 0, 0, "")
		if _, err := o.startAndWait(ctx); err != nil {
			report("error", 0, 0, err.Error())
			return fmt.Errorf("start: %w", err)
		}
	}
	if e := o.finishSync(ctx, pending); e != nil {
		return e
	}
	report("done", 0, 0, "")
	return nil
}

// The operation lock always precedes the shorter download-slot lock.
func (o *Operator) beginInstall() (func(), error) {
	if !o.installBusy.CompareAndSwap(false, true) {
		return nil, ErrInstallInProgress
	}
	unlock, err := lockInstall(o.dir)
	if err != nil {
		o.installBusy.Store(false)
		return nil, err
	}
	return func() { unlock(); o.installBusy.Store(false) }, nil
}

// StartMigrated also handles a retry after cleanup failed. A running
// process is sufficient only if its executable is the published inode.
func (o *Operator) StartMigrated(ctx context.Context) error {
	if o.IsStoppedByEngine() || o.IsManuallyStopped() {
		return fmt.Errorf("sing-box startup suppressed")
	}
	if running, _ := o.IsRunning(); !running {
		if _, err := o.startAndWait(ctx); err != nil {
			return err
		}
	}
	running, pid := o.IsRunning()
	if !running || !o.exeIs(pid, o.binary) {
		return fmt.Errorf("managed sing-box process not confirmed; legacy retained")
	}
	return nil
}

func (o *Operator) MigrateLegacy(ctx context.Context, lc installer.Lifecycle) error {
	ctx, leave, err := maintenance.Default.Begin(ctx, true)
	if errors.Is(err, maintenance.Busy) {
		return ErrInstallInProgress
	}
	if err != nil {
		return err
	}
	defer leave()
	release, err := o.beginInstall()
	if err != nil {
		return err
	}
	defer release()
	if o.inst == nil {
		return nil
	}
	work, err := o.pendingSync()
	if err != nil {
		return err
	}
	if err = o.reconcileActivation(ctx, work); err != nil {
		return err
	}
	if _, e := os.Lstat(o.removalPath()); e == nil {
		return nil
	} else if !os.IsNotExist(e) {
		return e
	}
	pending, err := o.inst.PendingMigration()
	if err != nil {
		return err
	}
	if o.inst.HasManagedBinary() && !pending {
		return nil
	}
	legacy, err := o.inst.LegacyInstalled(ctx)
	if err != nil {
		if pending {
			return fmt.Errorf("migration pending: %w", err)
		}
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return fmt.Errorf("query legacy package: %w", err)
	}
	if !legacy {
		if pending {
			return o.inst.ClearMigration()
		}
		return nil
	}
	if o.IsStoppedByEngine() || o.IsManuallyStopped() {
		return fmt.Errorf("automatic migration deferred while sing-box is disabled")
	}
	if o.inst.HasManagedBinary() {
		return o.inst.Migrate(ctx, lc)
	}
	ctx = httpdownload.VerificationScope(ctx)
	if err := o.inst.Prepare(ctx); err != nil {
		return err
	}
	if o.inst.EvaluateInstallState("").NoSpace() {
		return o.inst.SpaceFailure(ctx)
	}
	return o.inst.Migrate(ctx, lc)
}

func (o *Operator) InstallFrame() *events.SingboxInstallProgressEvent {
	if frame := o.installFrame.Load(); frame != nil {
		copy := *frame
		return &copy
	}
	return nil
}
func (o *Operator) emitInstall(op, phase string, n, total int64, msg string, delay int64) {
	f := o.InstallFrame()
	if f == nil {
		return
	}
	f.Sequence++
	f.Phase = phase
	f.Downloaded = n
	f.Total = total
	f.Error = msg
	f.RetryDelayMs = delay
	f.RetryUntil = 0
	if delay > 0 {
		f.RetryUntil = time.Now().UnixMilli() + delay
	}
	o.installFrame.Store(f)
	o.installProgress(op, phase, n, total, msg, delay)
}
