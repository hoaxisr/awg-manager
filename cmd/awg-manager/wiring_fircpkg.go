package main

import (
	"context"
	"errors"
	"os/exec"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

const (
	fircConfPath   = "/opt/etc/firc/firc.conf"
	fircSocketPath = "/tmp/firc/firc.sock"
	fircOpkgBin    = "/opt/bin/opkg"
	// fircStartupTimeout — запуск демона ждёт сокета до START_BUDGET S99firc
	// (60 с) и ещё 65 с своего ожидания: меньший срок оборвал бы законный старт.
	fircStartupTimeout = 125 * time.Second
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

// fircFlagPath — путь метки «выключено» по состоянию пакета: у прежнего
// рантайма своя метка. Состояние не прочитано — метка пакета firc.
func fircFlagPath(det *fircpkg.Detector) func() string {
	return func() string {
		if info, err := det.Detect(); err == nil && info.State == fircpkg.StateLegacy {
			return fircpkg.LegacyFlagPath
		}
		return fircpkg.FlagPath
	}
}

// setupFirc собирает ядро пакета firc на самом роутере и сверяет его на старте.
func (a *app) setupFirc() {
	det := fircpkg.NewDetector("")
	a.wireFircPkg(det,
		fircpkg.NewInitDaemon("", fircExecRunner, fircFlagPath(det)),
		fircpkg.NewOpkg("", fircOpkgBin, fircExecRunner),
		fircConfPath, fircSocketPath)
	a.completeFircStartup()
}

// wireFircPkg собирает ядро, его API и читателя демона из готовых состояния,
// демона и opkg (тесты подставляют свои).
func (a *app) wireFircPkg(det *fircpkg.Detector, daemon fircpkg.Daemon, o fircpkg.Opkg, confPath, socket string) {
	a.fircDetector = det
	a.fircDaemon = daemon
	a.fircEngine = fircpkg.NewEngine(det, daemon, a.buildProductionEngineSwitchHooks())
	a.fircManager = fircpkg.NewManager(a.fircEngine, det, daemon, o, confPath, a.markFircWebUIOff, func() {
		a.eventBus.PublishInvalidated(events.ResourceFirc, "package-operation-finished")
	})
	a.fircClient = fircpkg.NewClient(socket)
	a.fircReader = &fircReadyReader{det: det, c: a.fircClient}
	a.fircPkgHandler = api.NewFircPkgHandler(det, a.fircEngine, a.fircManager, daemon, confPath, socket)
	a.fircPkgHandler.SetEventBus(a.eventBus)
	a.legacyFircHold = newLegacyFircHold(a.fircEngine, det)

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

// newLegacyFircHold — гард уборки Multi-WAN (uplink_retire.go): лок ядра,
// общий с операциями пакета и переездом, и состояние пакета под ним.
func newLegacyFircHold(engine *fircpkg.Engine, det *fircpkg.Detector) legacyFircHold {
	return func() (func(), bool, error) {
		unlock, ok := engine.TryLock()
		if !ok {
			return nil, false, errors.New("идёт операция с пакетом firc")
		}
		info, err := det.Detect()
		if err != nil {
			unlock()
			return nil, false, err
		}
		if info.State != fircpkg.StateLegacy {
			unlock()
			return nil, false, nil
		}
		return unlock, true, nil
	}
}

// completeFircStartup — сверка AWGM Route на старте панели (Engine.Startup).
func (a *app) completeFircStartup() {
	// Блокировка sing-box без выбранного AWGM Route — след прежнего выбора
	// ядра: снять её больше нечем, кнопка запуска от неё отказывает.
	if !a.isFircEngineActive() && a.singboxOp != nil && a.singboxOp.IsStoppedByEngine() {
		if err := a.singboxOp.SetStoppedByEngine(false); err != nil && a.bootLog != nil {
			a.bootLog.Warn("firc-startup", "release-singbox", err.Error())
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), fircStartupTimeout)
	defer cancel()
	err := a.fircEngine.Startup(ctx)
	if errors.Is(err, fircpkg.ErrBusy) {
		// Лок держит переезд. Крючок Task 12: переезд по завершении повторяет
		// сверку сам; до него переезда нет, и лок на старте свободен.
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
