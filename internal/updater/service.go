package updater

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/backup"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

const checkInterval = 24 * time.Hour

// Service manages periodic update checks and caches results.
type Service struct {
	version    string
	appLog     *logging.ScopedLogger
	settings   *storage.SettingsStore
	downloader Downloader
	changelog  *changelogFetcher
	mu         sync.RWMutex
	cached     *UpdateInfo
	generation uint64
	lifetime   context.Context
	cancel     context.CancelFunc
	startOnce  sync.Once
	done       chan struct{}

	// Guard against concurrent upgrades
	upgrading bool
	upgradeID uint64
	frame     events.UpdateProgressEvent
	// failure — почему не установилось последнее обновление (под mu); пусто,
	// пока попытки не было или последняя началась заново.
	failure UpgradeFailure
	// ID whose journal produced the cached result. Empty for local failures.
	failureJournal string

	// dataDir is where the auto-install marker file lives.
	dataDir string
	// singboxUpdater lets the auto-install scheduler drive the managed
	// sing-box binary. nil when not wired (e.g. plain unit tests) — the
	// sing-box auto-install path is then simply skipped.
	singboxUpdater SingboxUpdater
	// features — источник флагов для анонимной статистики (stats.go); под mu.
	features func() Features
	// instanceID — ID установки, прочитанный или заведённый первой проверкой; под mu.
	instanceID string
	// snapshot снимает каталог данных перед установкой обновления; spare —
	// сколько места оставить под установку пакета. В тестах подменяется.
	snapshot func(spare int64) (backup.Snapshot, error)
	// bus — SSE-шина: список снимков меняется без участия страницы
	// (автообновление, срок жизни). nil в тестах.
	bus *events.Bus
	// restoring сообщает, идёт ли восстановление; nil — backup.Restoring.
	// В тестах подменяется.
	restoring func() bool
}

// isRestoring — идёт восстановление из резервной копии или снимка.
func (s *Service) isRestoring() bool {
	if s.restoring != nil {
		return s.restoring()
	}
	return backup.Restoring()
}

// New creates a new updater service. dataDir is used for the auto-install
// marker file; singboxUpdater may be nil if sing-box auto-install is not
// wired (the scheduler then only handles awg-manager self-updates).
func New(version string, settings *storage.SettingsStore, appLogger logging.AppLogger, dataDir string, singboxUpdater SingboxUpdater) *Service {
	lifetime, cancel := context.WithCancel(context.Background())
	s := &Service{
		version:        version,
		appLog:         logging.NewScopedLogger(appLogger, logging.GroupSystem, logging.SubUpdate),
		settings:       settings,
		dataDir:        dataDir,
		singboxUpdater: singboxUpdater,
		lifetime:       lifetime, cancel: cancel,
		done: make(chan struct{}),
	}
	s.snapshot = func(spare int64) (backup.Snapshot, error) {
		return backup.TakeUpdateSnapshot(dataDir, version, time.Now(), spare)
	}
	s.downloader = newLoggingDownloader(newDefaultDownloader(), s.appLog)
	s.changelog = newChangelogFetcher(changelogURLForChannel(channelStable), 10*time.Minute, s.downloader)
	return s
}

// channel returns the configured update channel, defaulting to stable.
func (s *Service) channel() string {
	if s.settings != nil {
		if st, err := s.settings.Get(); err == nil && st.Updates.Channel != "" {
			return st.Updates.Channel
		}
	}
	return channelStable
}

// Channel returns the current update channel.
func (s *Service) Channel() string { return s.channel() }

func (s *Service) SetDownloader(dl Downloader) {
	if dl == nil {
		dl = newDefaultDownloader()
	}
	s.downloader = newLoggingDownloader(dl, s.appLog)
	if s.changelog != nil {
		s.changelog.downloader = s.downloader
	}
}

// Start begins periodic update checks.
func (s *Service) Start() {
	s.startOnce.Do(func() { go s.run(5 * time.Minute) })
}

// Stop stops the periodic checker.
func (s *Service) Stop() {
	s.cancel()
	s.startOnce.Do(func() { close(s.done) })
	<-s.done
}

func (s *Service) run(initialDelay time.Duration) {
	defer close(s.done)

	// Initial check after short delay (let the system settle)
	select {
	case <-time.After(initialDelay):
	case <-s.lifetime.Done():
		return
	}

	// Report the outcome of any auto-install attempt made before this
	// process started (the in-memory app log does not survive a restart).
	s.autoInstallRetrospective()
	s.pruneExpiredSnapshots()

	s.doCheck()

	// One-shot catch-up for a managed sing-box binary that fell behind
	// while auto-install was enabled (e.g. it was installed after the
	// last scheduled slot, or awgm was down at the scheduled time).
	if s.lifetime.Err() != nil {
		return
	}
	s.autoInstallStartupCatchUp(s.lifetime)

	ticker := time.NewTicker(checkInterval)
	defer ticker.Stop()

	autoTicker := time.NewTicker(autoInstallTick)
	defer autoTicker.Stop()

	for {
		select {
		case <-ticker.C:
			s.doCheck()
		case <-autoTicker.C:
			s.runAutoInstallSlot()
			s.pruneExpiredSnapshots()
		case <-s.lifetime.Done():
			return
		}
	}
}

func (s *Service) doCheck() {
	// Check if auto-updates are enabled
	if s.settings != nil {
		if st, err := s.settings.Get(); err == nil && !st.Updates.CheckEnabled {
			return
		}
	}

	info := s.check(s.lifetime, false)
	if info.Error != "" {
		s.appLog.Warn("check", "", "Update check failed: "+info.Error)
	} else if info.Available {
		s.appLog.Info("check", "", fmt.Sprintf("Update available: %s → %s", s.version, info.LatestVersion))
	} else {
		s.appLog.Debug("check", "", fmt.Sprintf("Up to date (%s)", s.version))
	}
}

// GetCached returns the last check result without triggering a new check.
func (s *Service) GetCached() *UpdateInfo {
	s.mu.RLock()
	defer s.mu.RUnlock()

	if s.cached == nil {
		return &UpdateInfo{
			CurrentVersion: s.version,
		}
	}
	v := *s.cached
	return &v
}

// CheckNow triggers an immediate check and returns the result.
func (s *Service) CheckNow(ctx context.Context) *UpdateInfo {
	return s.check(ctx, true)
}
func (s *Service) check(ctx context.Context, force bool) *UpdateInfo {
	s.mu.Lock()
	s.generation++
	gen := s.generation
	ch := s.channel()
	v := UpdateInfo{CurrentVersion: s.version}
	if s.cached != nil && s.cached.channel == ch {
		v = *s.cached
	}
	v.Checking = true
	s.cached = &v
	s.changelog.SetURL(changelogURLForChannel(ch))
	s.mu.Unlock()
	info := checkWithDownloader(ctx, s.version, ch, s.downloader, s.statsHeaders())
	info.channel = ch
	info.generation = gen
	if info.Available && info.Error == "" && info.DownloadURL != "" {
		info.CandidateID = fmt.Sprintf("%x", sha256.Sum256([]byte(fmt.Sprintf("%q %q %q %q %q %d %q", ch, pkgName, archSuffix(), info.LatestVersion, info.DownloadURL, info.packageSize, info.SHA256))))
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if ch != s.channel() {
		info = &UpdateInfo{CurrentVersion: s.version, Error: "update channel changed"}
	}
	if gen == s.generation {
		if force {
			s.changelog.Invalidate()
		}
		snapshot := *info
		s.cached = &snapshot
	}
	return info
}

// LatestPackageVersion — версия пакета в стабильном канале репозитория, тем
// же разбором Packages.gz, что у проверки самой панели. Заголовки статистики
// не шлются: это не проверка обновления панели.
func (s *Service) LatestPackageVersion(ctx context.Context, packageName string) (string, error) {
	pkgsURL := fmt.Sprintf("%s/%s/Packages.gz", channelBaseURL(channelStable), archSuffixToRepoDir(archSuffix()))
	pkg, err := fetchLatestPackageWithDownloader(ctx, s.downloader, pkgsURL, packageName, versionComparator(channelStable), nil)
	if err != nil {
		return "", fmt.Errorf("entware repo: %w", err)
	}
	return pkg.Version, nil
}

// DownloadPackage downloads a package from the selected channel and verifies
// its checksum. The caller owns the returned file and must remove it.
func (s *Service) DownloadPackage(ctx context.Context, channel, packageName string) (string, error) {
	path, _, err := s.DownloadVersionedPackage(ctx, channel, packageName)
	return path, err
}

// DownloadVersionedPackage returns the version from the exact entry used to select the file.
func (s *Service) DownloadVersionedPackage(ctx context.Context, channel, packageName string) (string, string, error) {
	return s.DownloadChangedPackage(ctx, channel, packageName, "")
}

// DownloadChangedPackage skips the body if the selected package is already installed.
func (s *Service) DownloadChangedPackage(ctx context.Context, channel, packageName, current string) (string, string, error) {
	path, pkg, e := s.FetchChangedPackage(ctx, channel, packageName, current)
	return path, pkg.Version, e
}

// FetchChangedPackage returns the exact index entry used for verification.
func (s *Service) FetchChangedPackage(ctx context.Context, channel, packageName, current string) (string, PackageEntry, error) {
	base := channelBaseURL(channel)
	archDir := archSuffixToRepoDir(archSuffix())
	pkgsURL := fmt.Sprintf("%s/%s/Packages.gz", base, archDir)
	pkg, err := fetchLatestPackageWithDownloader(ctx, s.downloader, pkgsURL, packageName, versionComparator(channel), s.statsHeaders())
	if err != nil {
		return "", PackageEntry{}, fmt.Errorf("entware repo: %w", err)
	}
	if current != "" && current == pkg.Version {
		return "", pkg, nil
	}
	downloadURL := fmt.Sprintf("%s/%s/%s", base, archDir, pkg.Filename)
	path, err := downloadPackage(ctx, artifact{url: downloadURL, sha: pkg.SHA256, size: pkg.Size}, packageName, s.downloader)
	return path, pkg, err
}

// ApplyUpgrade downloads and installs the update from the entware repo.
// Returns error if upgrade is already in progress or no download URL cached.
func (s *Service) ApplyUpgrade(ctx context.Context) error {
	return s.applyUpgrade(ctx, *s.GetCached(), nil)
}
func (s *Service) applyUpgrade(ctx context.Context, selected UpdateInfo, onCommit func()) error {
	return s.reserveUpgrade(ctx, selected, onCommit, nil)
}

// ApplyCandidate never accepts a URL from a browser. Bind the confirmation
// to the same snapshot used to reserve the operation.
func (s *Service) ApplyCandidate(ctx context.Context, id string) (Accepted, error) {
	a := Accepted{CandidateID: id}
	err := s.reserveUpgrade(ctx, UpdateInfo{}, nil, &a)
	return a, err
}
func (s *Service) reserveUpgrade(ctx context.Context, selected UpdateInfo, onCommit func(), manual *Accepted) error {
	ctx, leave, err := maintenance.Default.Begin(ctx, false)
	if errors.Is(err, maintenance.Busy) {
		return ErrRestoreInProgress
	}
	if err != nil {
		return err
	}
	defer leave()
	// Восстановление и opkg с его postinst боролись бы за одни и те же данные.
	if s.isRestoring() {
		return ErrRestoreInProgress
	}
	s.mu.Lock()
	if s.upgrading {
		s.mu.Unlock()
		return ErrUpgradeInProgress
	}

	if manual != nil {
		if s.cached == nil || manual.CandidateID == "" || manual.CandidateID != s.cached.CandidateID || !s.cached.Available || s.cached.Error != "" || s.cached.Checking || s.cached.channel != s.channel() {
			s.mu.Unlock()
			return ErrCandidateChanged
		}
		selected = *s.cached
	}
	file := artifact{url: selected.DownloadURL, size: selected.packageSize, sha: selected.SHA256, target: selected.LatestVersion}
	policy := func() error {
		if selected.channel != "" && s.channel() != selected.channel {
			return errPolicyChanged
		}
		if onCommit != nil && s.settings != nil {
			if enabled, _, _ := s.autoInstallSettings(); !enabled {
				return errPolicyChanged
			}
		}
		return nil
	}
	file.validate = func() error {
		if e := maintenance.Commit(ctx); e != nil {
			return e
		}
		return policy()
	}
	if err := policy(); err != nil {
		s.mu.Unlock()
		return err
	}
	if file.url == "" {
		s.mu.Unlock()
		return fmt.Errorf("no download URL available, run check first")
	}
	s.upgrading = true
	s.frame = events.UpdateProgressEvent{OperationID: events.OperationID(), Phase: "download", Total: file.size, Sequence: 1}
	file.operation = s.frame.OperationID
	s.upgradeID++
	id := s.upgradeID
	if manual != nil {
		manual.OperationID = file.operation
		manual.Version = file.target
	}
	s.mu.Unlock()
	guard, lockErr := backup.LockOperation(s.dataDir)
	if lockErr != nil {
		s.mu.Lock()
		s.upgrading = false
		s.mu.Unlock()
		if errors.Is(lockErr, backup.ErrOperationBusy) {
			if s.isRestoring() {
				return ErrRestoreInProgress
			}
			if running, _, _, _ := s.UpgradeState(); running {
				return ErrUpgradeInProgress
			}
			return ErrMaintenanceBusy
		}
		return lockErr
	}
	if guard != nil {
		defer guard.Close()
	}
	if e := policy(); e != nil {
		s.mu.Lock()
		s.upgrading = false
		s.mu.Unlock()
		return e
	}
	s.mu.Lock()
	s.failureJournal = ""
	s.failure = UpgradeFailure{}
	s.mu.Unlock()
	file.guard = guard
	file.onCommit = onCommit
	file.delay = new(int64)
	file.report = func(phase string, n, total int64) {
		s.mu.Lock()
		if s.upgradeID != id || !s.upgrading {
			s.mu.Unlock()
			return
		}
		s.frame.Phase = phase
		s.frame.Downloaded = n
		s.frame.Total = total
		s.frame.Sequence++
		s.frame.RetryUntil = 0
		if phase == "retry" && file.delay != nil {
			s.frame.RetryUntil = time.Now().UnixMilli() + *file.delay
		}
		frame := s.frame
		s.mu.Unlock()
		if s.bus != nil {
			s.bus.Publish("update:progress", frame)
		}
	}
	if err := upgradeWithDownloader(ctx, file, s.downloader, s.snapshotBeforeInstall, func(e error) { s.finishOperation(id, file.operation, e) }); err != nil {
		file.report("error", 0, 0)
		s.mu.Lock()
		s.upgrading = false
		s.mu.Unlock()
		return err
	}
	// The child owns the inherited lock until exit. A timer cannot establish exit.
	return nil
}

// finishUpgrade — итог скрипта установки, который демон дождался. Ненулевой
// код при живом демоне значит, что opkg отказал до prerm и старая версия
// продолжает работать: причину берём из лога установки и отдаём в UI.
func (s *Service) finishOperation(id uint64, operation string, err error) {
	if err == nil {
		s.mu.Lock()
		if s.upgradeID == id && s.frame.OperationID == operation {
			s.upgrading = false
		}
		s.mu.Unlock()
		return
	}
	s.mu.Lock()
	if s.upgradeID != id || s.frame.OperationID != operation {
		s.mu.Unlock()
		return
	}
	s.mu.Unlock()
	raw, _ := os.ReadFile(upgradeLogPath)
	f := UpgradeFailure{Reason: upgradeFailureReason(string(raw)), At: time.Now()}
	f.Hint = upgradeFailureHint(f.Reason)
	s.mu.Lock()
	if s.upgradeID != id || s.frame.OperationID != operation {
		s.mu.Unlock()
		return
	}
	s.upgrading = false
	// A different launcher can have replaced the journal and the shared
	// diagnostic log between Wait and this callback.
	if s.dataDir != "" {
		if data, e := os.ReadFile(upgradeJournal(s.dataDir)); e == nil {
			fields := strings.Fields(string(data))
			if len(fields) == 3 && (fields[0] == "done" || ((fields[0] == "failed" || fields[0] == "install") && fields[2] != operation)) {
				s.mu.Unlock()
				return
			}
		}
	}
	s.failure = f
	s.failureJournal = operation
	s.mu.Unlock()
	s.appLog.Warn("apply", "", "Upgrade not installed: "+f.Reason)
}

// LastUpgradeFailure — причина, по которой не установилось последнее
// обновление; нулевое значение, если такой нет.
func (s *Service) LastUpgradeFailure() UpgradeFailure {
	_, _, failure := s.UpgradeSnapshot()
	return failure
}

// SetEventBus подключает SSE-шину для подсказки «список снимков изменился».
func (s *Service) SetEventBus(bus *events.Bus) { s.bus = bus }

// IsUpgrading сообщает, идёт ли установка обновления: восстановление данных
// в это время запрещено.
func upgradeJournal(dir string) string { return filepath.Clean(dir) + ".upgrade.tmp" }

// Reconcile the detached result on demand, including an early postinst start.
func (s *Service) IsUpgrading() bool { busy, _, _ := s.UpgradeSnapshot(); return busy }

// UpgradeSnapshot reads the terminal result only after the installer releases
// its guard. A historical success says nothing about a later manual version.
func (s *Service) UpgradeSnapshot() (bool, *events.UpdateProgressEvent, UpgradeFailure) {
	busy, frame, failure, _ := s.UpgradeState()
	return busy, frame, failure
}

// UpgradeState includes the ID even for a detached installer with no frame.
func (s *Service) UpgradeState() (bool, *events.UpdateProgressEvent, UpgradeFailure, string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.upgrading {
		var frame *events.UpdateProgressEvent
		if s.frame.OperationID != "" {
			v := s.frame
			frame = &v
		}
		return true, frame, UpgradeFailure{}, s.frame.OperationID
	}
	if s.dataDir == "" {
		return false, nil, s.failure, s.failureJournal
	}
	owner := maintenance.InstallerGuard(s.dataDir)
	unknown := func() (bool, *events.UpdateProgressEvent, UpgradeFailure, string) {
		if maintenance.ExclusiveOwner(owner) {
			return true, nil, UpgradeFailure{}, ""
		}
		return false, nil, s.failure, s.failureJournal
	}
	path := upgradeJournal(s.dataDir)
	f, e := os.Open(path)
	if e != nil {
		return unknown()
	}
	defer f.Close()
	st, e := f.Stat()
	if e != nil || st.Size() > 4096 {
		return unknown()
	}
	data, e := io.ReadAll(io.LimitReader(f, 4097))
	if e != nil {
		return unknown()
	}
	fields := strings.Fields(string(data))
	if len(fields) != 3 {
		return unknown()
	}
	if fields[0] == "done" || fields[0] == "failed" || fields[0] == "install" {
		if current, e := os.Stat(path); e != nil || !os.SameFile(st, current) {
			return unknown()
		}
		if s.failureJournal != "" && (s.failureJournal != fields[2] || fields[0] == "done") {
			s.failureJournal = ""
			s.failure = UpgradeFailure{}
		}
	}
	if fields[0] != "install" && fields[0] != "failed" && fields[0] != "done" {
		return unknown()
	}
	// Older launchers only held the common lock. Once the dedicated
	// guard exists a restore cannot make an interrupted installation busy.

	if maintenance.ExclusiveOwner(owner) {
		return true, nil, UpgradeFailure{}, fields[2]
	}
	if _, err := os.Lstat(owner); os.IsNotExist(err) && fields[0] == "install" && maintenance.ExclusiveOwner(s.dataDir) {
		return true, nil, UpgradeFailure{}, fields[2]
	}
	if fields[0] == "done" {
		return false, nil, s.failure, fields[2]
	}
	if s.failure.Reason == "" {
		s.failureJournal = fields[2]
		s.failure = UpgradeFailure{Reason: "Upgrade not confirmed: " + fields[1], At: st.ModTime()}
	}
	return false, nil, s.failure, fields[2]
}

// snapshotSpare — сколько места оставить после снимка под установку пакета
// ipkPath. Оценка: opkg распаковывает пакет на тот же раздел и до замены
// держит старые файлы рядом с новыми, а сжатый бинарь Go распаковывается
// примерно в два-три раза. Не меньше backup.MinSnapshotSpare.
func snapshotSpare(ipkPath string) int64 {
	info, err := os.Stat(ipkPath)
	if err != nil {
		return backup.MinSnapshotSpare
	}
	return max(3*info.Size(), backup.MinSnapshotSpare)
}

// pruneExpiredSnapshots удаляет снимки старше backup.SnapshotTTL.
func (s *Service) pruneExpiredSnapshots() {
	if s.dataDir == "" {
		return
	}
	if n := backup.PruneExpiredSnapshots(s.dataDir, time.Now()); n > 0 {
		s.appLog.Info("snapshot", "", fmt.Sprintf("удалено просроченных снимков перед обновлением: %d", n))
		s.bus.PublishInvalidated(events.ResourceUpdateSnapshots, "expired")
	}
}

// snapshotBeforeInstall снимает каталог данных перед установкой пакета
// ipkPath. Неудача не останавливает обновление: снимок — страховка, а не
// условие установки.
//
// Дочерние процессы не останавливаются, в отличие от ручного экспорта:
// обновление по замыслу не трогает туннели (prerm при upgrade останавливает
// только демон), и остановка ради снимка добавила бы обрыв, которого само
// обновление не делает. Файлы каталога данных пишутся атомарно.
func (s *Service) snapshotBeforeInstall(ipkPath string) {
	if s.snapshot == nil {
		return
	}
	if s.settings != nil {
		if st, err := s.settings.Get(); err == nil && st.Updates.SnapshotDisabled {
			s.appLog.Info("snapshot", "", "снимок настроек перед обновлением отключён в настройках")
			return
		}
	}
	snap, err := s.snapshot(snapshotSpare(ipkPath))
	if err != nil {
		s.appLog.Warn("snapshot", "", "снимок настроек перед обновлением не сохранён: "+err.Error())
		return
	}
	s.appLog.Info("snapshot", snap.ID, fmt.Sprintf("снимок настроек перед обновлением сохранён (%d КБ)", snap.Size>>10))
	s.bus.PublishInvalidated(events.ResourceUpdateSnapshots, "created")
}

// GetChangelog fetches the monolithic CHANGELOG.md from the repo server,
// parses it, and returns the slice of entries strictly newer than fromVer
// and no newer than toVer. Result is sorted newest-first.
func (s *Service) GetChangelog(ctx context.Context, fromVer, toVer string) ([]Entry, error) {
	entries, err := s.changelog.Fetch(ctx)
	if err != nil {
		return nil, err
	}
	return Slice(entries, fromVer, toVer), nil
}

// GetChangelogMinor returns all CHANGELOG entries for the same major.minor
// as version up to and including that release (e.g. 2.11.0–2.11.2 on 2.11.2+r70).
func (s *Service) GetChangelogMinor(ctx context.Context, version string) ([]Entry, error) {
	entries, err := s.changelog.Fetch(ctx)
	if err != nil {
		return nil, err
	}
	return MinorLine(entries, version), nil
}

func (s *Service) Progress() *events.UpdateProgressEvent {
	s.mu.RLock()
	defer s.mu.RUnlock()
	if !s.upgrading || s.frame.OperationID == "" {
		return nil
	}
	frame := s.frame
	return &frame
}
