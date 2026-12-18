package main

import (
	"context"
	"errors"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"os"
	"os/exec"
	"path/filepath"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

const (
	fircConfPath = "/opt/etc/firc/firc.conf"
	fircOpkgBin  = "/opt/bin/opkg"
)

// fircExecRunner — боевой fircpkg.Runner. fircd, запущенный скриптом, может
// унаследовать трубы вывода: WaitDelay не даёт ждать его жизни, а
// ErrWaitDelay в этом случае — не сбой скрипта.
func fircExecRunner(ctx context.Context, name string, args ...string) ([]byte, error) {
	cmd := exec.CommandContext(ctx, name, args...)
	cmd.WaitDelay = 5 * time.Second
	out, err := cmd.CombinedOutput()
	if errors.Is(err, exec.ErrWaitDelay) {
		err = nil
	}
	return out, err
}

// setupFirc собирает ядро пакета firc на самом роутере. Сверку на старте
// запускает startFircInBackground: запуск демона ждёт до ControlTimeout.
func (a *app) setupFirc() {
	det := fircpkg.NewDetector("")
	daemon := fircpkg.NewInitDaemon("", fircExecRunner)
	o := fircpkg.NewOpkg("", fircOpkgBin, fircExecRunner)
	a.wireFircPkg(det, daemon, o, fircConfPath, fircpkg.SocketPath)
	if err := removeFircMigrationLeftovers(a.dataDir, fircMigrationPkgCache); err != nil && a.bootLog != nil {
		a.bootLog.Warn("firc", "migration-leftovers", err.Error())
	}
	// Снять устаревшую блокировку надо до бута sing-box, не дожидаясь сверки.
	a.releaseStaleSingboxBlock()
}

// fircMigrationPkgCache — куда переезд 2.22 скачивал пакет firc.
const fircMigrationPkgCache = "/opt/var/cache/awg-manager/firc-pkg"

// removeFircMigrationLeftovers удаляет журнал, копии и кэш пакета переезда на
// пакет firc из 2.22: 3.0 не переезжает, а незаконченный переезд не пускает
// её поставить preinst.
// ponytail: удалить вместе с проверкой firc в preinst, когда уйдут установки 2.22.
func removeFircMigrationLeftovers(dataDir, pkgCache string) error {
	var errs []error
	for _, p := range []string{
		filepath.Join(dataDir, "firc-migration.json"),
		filepath.Join(dataDir, "firc-migration"),
		pkgCache,
	} {
		errs = append(errs, os.RemoveAll(p))
	}
	return errors.Join(errs...)
}

// wireFircPkg собирает ядро, его API и читателя демона из готовых состояния,
// демона и opkg (тесты подставляют свои).
// fetchFircPackage — ipk firc из стабильного канала репозитория панели:
// «Обновить» ставит ту версию, которую показала проверка
// (LatestPackageVersion читает тот же канал). firc публикуется только в нём.
func (a *app) fetchFircPackage(ctx context.Context) (string, string, error) {
	if a.updaterService == nil {
		return "", "", errors.New("репозиторий панели недоступен")
	}
	return a.updaterService.DownloadVersionedPackage(ctx, "stable", fircpkg.PackageName)
}

func (a *app) wireFircPkg(det *fircpkg.Detector, daemon fircpkg.Daemon, o fircpkg.Opkg, confPath, socket string) {
	a.fircDetector = det
	a.fircEngine = fircpkg.NewEngine(det, daemon, a.buildProductionEngineSwitchHooks())
	a.fircManager = fircpkg.NewManager(a.fircEngine, det, daemon, o, confPath, a.markFircWebUIOff, func() {
		a.eventBus.PublishInvalidated(events.ResourceFirc, "package-operation-finished")
	}, nil)
	a.fircManager.SetCandidateFetch(func(ctx context.Context, current string) (fircpkg.Candidate, error) {
		if a.updaterService == nil {
			return fircpkg.Candidate{}, errors.New("репозиторий панели недоступен")
		}
		path, pkg, e := a.updaterService.FetchChangedPackage(ctx, "stable", fircpkg.PackageName, current)
		return fircpkg.Candidate{Path: path, Version: pkg.Version, SHA: pkg.SHA256, Size: pkg.Size}, e
	})
	maintenance.Default.OnDrain(a.fircManager.Shutdown)
	a.fircManager.SetOnProgress(func() { a.eventBus.PublishInvalidated(events.ResourceFirc, "op") })
	a.fircManager.SetWarn(func(action, msg string) {
		if a.bootLog != nil {
			a.bootLog.Warn(action, "firc", msg)
		}
	})
	a.fircClient = fircpkg.NewClient(socket)
	a.fircReader = &fircReadyReader{det: det, c: a.fircClient}
	a.fircPkgHandler = api.NewFircPkgHandler(det, a.fircEngine, a.fircManager, daemon, confPath, socket)
	a.fircPkgHandler.SetEventBus(a.eventBus)
	if a.updaterService != nil {
		a.fircPkgHandler.SetUpdateChecker(a.updaterService)
	}

	if a.singboxOp != nil {
		a.singboxOp.SetPostInstallSync(func(ctx context.Context) error {
			return a.syncSingboxAuxiliarySlots(ctx)
		})
	}
}

// markFircWebUIOff — отметка Manager'а «веб-интерфейс firc выключила панель».
func (a *app) markFircWebUIOff(off bool) error {
	if a.settingsStore == nil {
		return errors.New("settings store is not initialized")
	}
	return a.settingsStore.Update(func(s *storage.Settings) error {
		s.FircWebUIOffByPanel = off
		return nil
	})
}

// releaseStaleSingboxBlock — блокировка sing-box без выбранного AWGM Route —
// след прежнего выбора ядра: снять её больше нечем, кнопка запуска от неё
// отказывает.
func (a *app) releaseStaleSingboxBlock() {
	if !a.isFircEngineActive() && a.singboxOp != nil && a.singboxOp.IsStoppedByEngine() {
		if err := a.singboxOp.SetStoppedByEngine(false); err != nil && a.bootLog != nil {
			a.bootLog.Warn("firc-startup", "release-singbox", err.Error())
		}
	}
}

// startFircInBackground — сверка на старте в фоне, чтобы HTTP-сервер не ждал
// запуска демона; ctx — жизнь демона панели.
func (a *app) startFircInBackground(ctx context.Context) {
	go a.completeFircStartup(ctx)
}

// completeFircStartup — сверка AWGM Route на старте панели (Engine.Startup).
func (a *app) completeFircStartup(ctx context.Context) {
	a.releaseStaleSingboxBlock()
	ctx, cancel := context.WithTimeout(ctx, fircpkg.ControlTimeout)
	defer cancel()
	startup := a.fircEngine.Startup
	if a.fircManager != nil {
		startup = a.fircManager.Startup
	}
	err := startup(ctx)
	if errors.Is(err, fircpkg.ErrBusy) {
		err = errors.New("сверка AWGM Route отложена: идёт операция с пакетом firc")
	}
	if err != nil && a.bootLog != nil {
		a.bootLog.Warn("firc", "startup", err.Error())
	}
}

// fircReadyReader — читатель демона для страниц панели: вне ready (прежний
// рантайм, чужая или старая версия, пакета нет) ответ пустой, как раньше при
// стороннем firc; неработающий демон — ошибка сокета, тоже пустой ответ.
type fircReadyReader struct {
	det *fircpkg.Detector
	c   *fircpkg.Client
}

var errFircNotReady = errors.New("пакет firc не готов")

func (r fircReadyReader) ready() error {
	info, err := r.det.Detect()
	if err != nil {
		return err
	}
	if info.State != fircpkg.StateReady {
		return errFircNotReady
	}
	return nil
}

func (r fircReadyReader) Tunnels(ctx context.Context) ([]fircpkg.Tunnel, error) {
	if err := r.ready(); err != nil {
		return nil, err
	}
	return r.c.Tunnels(ctx)
}

func (r fircReadyReader) TunnelsState(ctx context.Context) ([]fircpkg.TunnelState, error) {
	if err := r.ready(); err != nil {
		return nil, err
	}
	return r.c.TunnelsState(ctx)
}

func (r fircReadyReader) Groups(ctx context.Context) ([]fircpkg.GroupBrief, error) {
	if err := r.ready(); err != nil {
		return nil, err
	}
	return r.c.Groups(ctx)
}

func (r fircReadyReader) GroupsWithRules(ctx context.Context) ([]fircpkg.GroupDetail, error) {
	if err := r.ready(); err != nil {
		return nil, err
	}
	return r.c.GroupsWithRules(ctx)
}

func (r fircReadyReader) Events(ctx context.Context, since int64) (fircpkg.EventsPage, error) {
	if err := r.ready(); err != nil {
		return fircpkg.EventsPage{}, err
	}
	return r.c.Events(ctx, since)
}

// Записи идут за тем же ready(): вне его запрос до сокета не доходит, как у
// прозрачного прокси /api/firc/v1/.
func (r fircReadyReader) AddGroupRule(ctx context.Context, groupID string, rule fircpkg.NewRule) error {
	if err := r.ready(); err != nil {
		return err
	}
	return r.c.AddGroupRule(ctx, groupID, rule)
}

func (r fircReadyReader) DeleteGroupRule(ctx context.Context, groupID, ruleID string) error {
	if err := r.ready(); err != nil {
		return err
	}
	return r.c.DeleteGroupRule(ctx, groupID, ruleID)
}

func (r fircReadyReader) SyncGroup(ctx context.Context, groupID string) error {
	if err := r.ready(); err != nil {
		return err
	}
	return r.c.SyncGroup(ctx, groupID)
}
