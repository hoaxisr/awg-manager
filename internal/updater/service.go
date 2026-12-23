package updater

import (
	"context"
	"fmt"
	"os"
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
	stop       chan struct{}
	done       chan struct{}

	// Guard against concurrent upgrades
	upgrading bool
	// failure — почему не установилось последнее обновление (под mu); пусто,
	// пока попытки не было или последняя началась заново.
	failure UpgradeFailure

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
	s := &Service{
		version:        version,
		appLog:         logging.NewScopedLogger(appLogger, logging.GroupSystem, logging.SubUpdate),
		settings:       settings,
		dataDir:        dataDir,
		singboxUpdater: singboxUpdater,
		stop:           make(chan struct{}),
		done:           make(chan struct{}),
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
	// Отказ после prerm: демона остановил opkg, а этот процесс поднял скрипт
	// установки — причину видно только из журнала.
	if f, failed := takeUpgradeFailure(); failed {
		s.setUpgradeFailure(f)
	}
	go s.run()
}

// Stop stops the periodic checker.
func (s *Service) Stop() {
	close(s.stop)
	<-s.done
}

func (s *Service) run() {
	defer close(s.done)

	// Initial check after short delay (let the system settle)
	select {
	case <-time.After(5 * time.Minute):
	case <-s.stop:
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
	s.autoInstallStartupCatchUp(context.Background())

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
		case <-s.stop:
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

	s.mu.Lock()
	if s.cached == nil {
		s.cached = &UpdateInfo{CurrentVersion: s.version, Checking: true}
	} else {
		s.cached.Checking = true
	}
	s.mu.Unlock()

	s.appLog.Debug("check", "", "Checking for updates")

	ctx := context.Background()
	ch := s.channel()
	s.changelog.SetURL(changelogURLForChannel(ch))
	info := checkWithDownloader(ctx, s.version, ch, s.downloader, s.statsHeaders())

	s.mu.Lock()
	s.cached = info
	s.mu.Unlock()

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
	// Копия: Checking в кэше меняет следующая проверка.
	info := *s.cached
	return &info
}

// CheckNow triggers an immediate check and returns the result.
func (s *Service) CheckNow(ctx context.Context) *UpdateInfo {
	s.mu.Lock()
	if s.cached == nil {
		s.cached = &UpdateInfo{CurrentVersion: s.version, Checking: true}
	} else {
		s.cached.Checking = true
	}
	s.mu.Unlock()

	ch := s.channel()
	s.changelog.SetURL(changelogURLForChannel(ch))
	info := checkWithDownloader(ctx, s.version, ch, s.downloader, s.statsHeaders())

	// A user-forced refresh should also invalidate the changelog cache so
	// the next "Что нового" click hits the repo server for fresh content.
	s.changelog.Invalidate()

	cached := *info // копия: см. GetCached
	s.mu.Lock()
	s.cached = &cached
	s.mu.Unlock()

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
	base := channelBaseURL(channel)
	archDir := archSuffixToRepoDir(archSuffix())
	pkgsURL := fmt.Sprintf("%s/%s/Packages.gz", base, archDir)
	pkg, err := fetchLatestPackageWithDownloader(ctx, s.downloader, pkgsURL, packageName, versionComparator(channel), s.statsHeaders())
	if err != nil {
		return "", fmt.Errorf("entware repo: %w", err)
	}
	downloadURL := fmt.Sprintf("%s/%s/%s", base, archDir, pkg.Filename)
	return downloadPackage(ctx, downloadURL, pkg.SHA256, packageName, s.downloader)
}

// ApplyUpgrade ставит обновление, найденное последней проверкой. version —
// версия, которую подтвердил человек; фоновая проверка могла найти уже другую,
// тогда ErrVersionChanged. Пустая version — поставить ту, что есть. Проверка не
// нашла никакой (упала или ещё не шла) — отказ applyUpgrade «сначала проверка».
func (s *Service) ApplyUpgrade(ctx context.Context, version string) error {
	info := s.GetCached()
	if version != "" && info.LatestVersion != "" && info.LatestVersion != version {
		return ErrVersionChanged
	}
	return s.applyUpgrade(ctx, info)
}

// applyUpgrade скачивает и ставит ровно info, что бы ни оказалось в кэше.
func (s *Service) applyUpgrade(ctx context.Context, info *UpdateInfo) error {
	// Восстановление и opkg с его postinst боролись бы за одни и те же данные.
	if s.isRestoring() {
		return ErrRestoreInProgress
	}
	if info.DownloadURL == "" {
		return fmt.Errorf("no download URL available, run check first")
	}
	s.mu.Lock()
	if s.upgrading {
		s.mu.Unlock()
		return ErrUpgradeInProgress
	}
	s.upgrading = true
	s.failure = UpgradeFailure{}
	s.mu.Unlock()

	// Флаг живёт, пока жив скрипт установки: снимает его onUpgradeExit, а если
	// до запуска скрипта не дошло — здесь.
	started := false
	defer func() {
		if !started {
			s.clearUpgrading()
		}
	}()
	if err := upgradeWithDownloader(ctx, info.DownloadURL, info.SHA256, s.downloader, s.snapshotBeforeInstall, s.onUpgradeExit); err != nil {
		return err
	}
	started = true
	return nil
}

func (s *Service) clearUpgrading() {
	s.mu.Lock()
	s.upgrading = false
	s.mu.Unlock()
}

// onUpgradeExit — итог скрипта установки, который демон дождался. Ненулевой
// код при живом демоне значит, что opkg отказал до prerm и старая версия
// продолжает работать: причину берём из лога установки и отдаём в UI.
func (s *Service) onUpgradeExit(err error) {
	if err == nil {
		s.clearUpgrading()
		return
	}
	f, _ := takeUpgradeFailure()
	s.setUpgradeFailure(f)
}

func (s *Service) setUpgradeFailure(f UpgradeFailure) {
	s.mu.Lock()
	s.upgrading = false
	s.failure = f
	s.mu.Unlock()
	s.appLog.Warn("apply", "", "Upgrade not installed: "+f.Reason)
}

// LastUpgradeFailure — причина, по которой не установилось последнее
// обновление; нулевое значение, если такой нет.
func (s *Service) LastUpgradeFailure() UpgradeFailure {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return s.failure
}

// SetEventBus подключает SSE-шину для подсказки «список снимков изменился».
func (s *Service) SetEventBus(bus *events.Bus) { s.bus = bus }

// IsUpgrading сообщает, идёт ли установка обновления: восстановление данных
// в это время запрещено.
func (s *Service) IsUpgrading() bool { return s.isUpgrading() }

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
