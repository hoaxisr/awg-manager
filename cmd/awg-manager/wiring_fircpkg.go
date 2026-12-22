package main

import (
	"context"
	"errors"
	"os/exec"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/iproute2"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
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

// fircFlagPath — путь метки «выключено» по состоянию пакета: у прежнего
// рантайма своя метка. Состояние не прочитано — метка прежнего успешного
// чтения (первое делается сразу); не было ни одного — метка пакета firc.
func fircFlagPath(det *fircpkg.Detector) func() string {
	var mu sync.Mutex
	last := fircpkg.FlagPath
	flag := func() string {
		mu.Lock()
		defer mu.Unlock()
		if info, err := det.Detect(); err == nil {
			last = fircpkg.FlagPath
			if info.State == fircpkg.StateLegacy {
				last = fircpkg.LegacyFlagPath
			}
		}
		return last
	}
	flag()
	return flag
}

// setupFirc собирает ядро пакета firc на самом роутере. Сверку на старте
// запускает startFircInBackground: запуск демона ждёт до ControlTimeout.
func (a *app) setupFirc() {
	det := fircpkg.NewDetector("")
	daemon := fircpkg.NewInitDaemon("", fircExecRunner, fircFlagPath(det))
	o := fircpkg.NewOpkg("", fircOpkgBin, fircExecRunner)
	a.wireFircPkg(det, daemon, o, fircConfPath, fircpkg.SocketPath)
	a.fircSweep = func(ctx context.Context) error {
		return fircmigrate.SweepLegacy(ctx, fircExecRunner, "", func(msg string) {
			if a.bootLog != nil {
				a.bootLog.Warn("firc", "sweep", msg)
			}
		})
	}
	a.wireFircMigration(fircmigrate.JournalPath, fircmigrate.LiveDir,
		func(stamp string) string { return fircmigrate.CopyConfigDir("", stamp) },
		fircmigrate.NewOSSteps(fircmigrate.OSConfig{
			Opkg:              o,
			OpkgBin:           fircOpkgBin,
			CheckIP:           iproute2.Check,
			Daemon:            daemon,
			API:               a.fircClient,
			Run:               fircExecRunner,
			Enable:            a.fircEngine.EnableHeld,
			DisableAndRelease: a.fircEngine.DisableHeld,
			MarkWebUIOff:      a.markFircWebUIOff,
			VlessToDirect:     a.vlessRouterToDirect,
			Warn: func(msg string) {
				if a.bootLog != nil {
					a.bootLog.Warn("firc-migration", "", msg)
				}
			},
		}))
	// Снять устаревшую блокировку надо до бута sing-box, не дожидаясь сверки.
	a.releaseStaleSingboxBlock()
}

// wireFircPkg собирает ядро, его API и читателя демона из готовых состояния,
// демона и opkg (тесты подставляют свои).
// fetchFircPackage — ipk firc из стабильного канала репозитория панели:
// «Обновить» ставит ту версию, которую показала проверка
// (LatestPackageVersion читает тот же канал). firc публикуется только в нём.
func (a *app) fetchFircPackage(ctx context.Context) (string, error) {
	if a.updaterService == nil {
		return "", errors.New("репозиторий панели недоступен")
	}
	return a.updaterService.DownloadPackage(ctx, "stable", fircpkg.PackageName)
}

func (a *app) wireFircPkg(det *fircpkg.Detector, daemon fircpkg.Daemon, o fircpkg.Opkg, confPath, socket string) {
	a.fircDetector = det
	a.fircEngine = fircpkg.NewEngine(det, daemon, a.buildProductionEngineSwitchHooks())
	a.fircManager = fircpkg.NewManager(a.fircEngine, det, daemon, o, confPath, a.markFircWebUIOff, func() {
		a.eventBus.PublishInvalidated(events.ResourceFirc, "package-operation-finished")
	}, a.fetchFircPackage)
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

// startFircInBackground — уборка следов прежнего рантайма, сверка на старте и
// за ними переезд на пакет firc, в фоне, чтобы HTTP-сервер не ждал запуска
// демона; ctx — жизнь демона панели. Одна горутина: ни сверка, ни переезд не
// спорят с уборкой и друг с другом за лок ядра. Канал закрывается с её концом.
func (a *app) startFircInBackground(ctx context.Context) <-chan struct{} {
	done := make(chan struct{})
	go func() {
		defer close(done)
		a.sweepLegacyOnStartup(ctx)
		a.completeFircStartup(ctx)
		a.runFircMigration(ctx)
	}()
	return done
}

// sweepTimeout — срок уборки на старте: iptables -w ждёт чужой лок без срока.
const sweepTimeout = time.Minute

// sweepLegacyOnStartup снимает следы прежнего рантайма на старте панели, когда
// его нет (выключили и сняли раньше) и переезд не застрял посередине (спека
// п. 8): при legacy правила нужны работающему рантайму, незаконченный переезд
// уберёт их своим шагом cutover. Под локом ядра: операция пакета и
// «Повторить» переезда одновременно не идут. Сбой — строка в журнал.
func (a *app) sweepLegacyOnStartup(ctx context.Context) {
	if a.fircSweep == nil {
		return
	}
	warn := func(msg string) {
		if a.bootLog != nil {
			a.bootLog.Warn("firc", "sweep", msg)
		}
	}
	unlock, ok := a.fircEngine.TryLock()
	if !ok {
		warn("уборка прежних правил AWGM Route пропущена до следующего старта: идёт операция с пакетом firc")
		return
	}
	defer unlock()
	info, err := a.fircDetector.Detect()
	if err != nil {
		warn("уборка прежних правил AWGM Route пропущена: " + err.Error())
		return
	}
	if info.State == fircpkg.StateLegacy || (a.fircRunner != nil && a.fircRunner.Unfinished()) {
		return
	}
	ctx, cancel := context.WithTimeout(ctx, sweepTimeout)
	defer cancel()
	if err := a.fircSweep(ctx); err != nil {
		warn("прежние правила AWGM Route сняты не полностью: " + err.Error())
	}
}

// completeFircStartup — сверка AWGM Route на старте панели (Engine.Startup).
func (a *app) completeFircStartup(ctx context.Context) {
	a.releaseStaleSingboxBlock()
	ctx, cancel := context.WithTimeout(ctx, fircpkg.ControlTimeout)
	defer cancel()
	err := a.fircEngine.Startup(ctx)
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

// wireFircMigration собирает переезд с прежнего рантайма (тесты подставляют
// свои пути и шаги). Ядро уже собрано wireFircPkg.
func (a *app) wireFircMigration(journal, liveDir string, copyDir func(string) string, steps fircmigrate.Steps) {
	a.fircRunner = fircmigrate.NewRunner(fircmigrate.Deps{
		JournalPath: journal,
		Read:        a.readLegacyFirc,
		LiveDir:     liveDir,
		CopyDir:     copyDir,
		Steps:       steps,
		WasEnabled:  func() bool { return a.fircEngine.Selected(context.Background()) },
		Supported: func(v string) (string, bool) {
			return fircpkg.MinVersion, fircpkg.Supported(v, fircpkg.MinVersion)
		},
		TryLock: a.fircEngine.TryLock,
	})
	a.fircDetector.SetMigrated(a.fircRunner.Migrated)
	a.fircManager.SetMigrationHooks(a.fircRunner.Unfinished, a.fircRunner.Reset)
	a.fircMigration = fircmigrate.NewAuto(a.fircRunner, a.fircLegacy, time.After, a.onFircMigrationChange)
	a.fircPkgHandler.SetMigration(fircMigrationAPI{a.fircRunner, a.fircMigration, a.kickFircMigration})
}

// fircLegacy — стоит прежний рантайм; ошибка — состояние не прочитано (Loop
// повторит проверку по лестнице).
func (a *app) fircLegacy() (bool, error) {
	info, err := a.fircDetector.Detect()
	if err != nil {
		return false, err
	}
	// Legacy по одним файлам до «Перенести настройки» — «переезжать нечего».
	return info.State == fircpkg.StateLegacy && !a.fircMigration.AwaitsUser(info.NoRuntime), nil
}

// setFircMigrationContext — жизнь демона панели для перезапуска цикла переезда.
func (a *app) setFircMigrationContext(ctx context.Context) { a.fircMigCtx.Store(&ctx) }

// kickFircMigration — «Повторить». Цикл уже вышел (пакет был в ready, после
// снятия снова legacy) — запускается заново, а не будит пустоту. TryKick и
// выход цикла атомарны: пинок у выхода не теряется.
func (a *app) kickFircMigration() {
	if a.fircMigration.TryKick() {
		return
	}
	// Пинок в буфер: его подберёт стартовый или новый цикл, в том числе в
	// ручном ожидании verify.
	a.fircMigration.Kick()
	if ctx := a.fircMigCtx.Load(); ctx != nil {
		go a.runFircMigration(*ctx)
	}
}

// fircMigrationAPI — переезд для API: «Повторить» через kickFircMigration.
type fircMigrationAPI struct {
	*fircmigrate.Runner
	*fircmigrate.Auto
	kick func()
}

func (m fircMigrationAPI) Kick() { m.kick() }

// Start — «Перенести настройки».
func (m fircMigrationAPI) Start() {
	m.Auto.MarkUserStarted()
	m.kick()
}

// runFircMigration — переезд после сверки на старте и после миграций: KeenDNS
// переносится до serve (setupShutdown), уборка Multi-WAN идёт в фоне — её ждём.
// Доведённый переезд повторяет сверку: теперь на пакете firc.
func (a *app) runFircMigration(ctx context.Context) {
	if a.fircMigration == nil {
		return
	}
	if a.uplinkRetired != nil {
		select {
		case <-a.uplinkRetired:
		case <-ctx.Done():
			return
		}
	}
	// ctx — только перед стартовым Loop: до него «Повторить» лишь копит пинок
	// (сверка и уборка ещё держат лок ядра), а не запускает второй цикл.
	a.setFircMigrationContext(ctx)
	before := a.fircRunner.Journal().Phase
	a.fircMigration.Loop(ctx)
	if ctx.Err() == nil && before != fircmigrate.PhaseDone && a.fircRunner.Journal().Phase == fircmigrate.PhaseDone {
		a.completeFircStartup(ctx)
	}
}

// fircMigrationLog — последняя записанная в журнал приложения фаза и причина:
// время следующей попытки само по себе строку не пишет.
type fircMigrationLog struct {
	mu   sync.Mutex
	last string
}

// onFircMigrationChange — смена журнала переезда: строка в журнал приложения
// и подсказка вкладке.
func (a *app) onFircMigrationChange() {
	j := a.fircRunner.Journal()
	a.fircMigLog.mu.Lock()
	key := string(j.Phase) + "\x00" + j.Error
	fresh := key != a.fircMigLog.last
	a.fircMigLog.last = key
	a.fircMigLog.mu.Unlock()
	if fresh && a.bootLog != nil {
		switch {
		case j.Phase == "":
			// Журнала ещё нет: сменился только признак «идёт», шага нет.
		case j.Error != "":
			a.bootLog.Warn("firc-migration", string(j.Phase), j.Error)
		case j.Phase == fircmigrate.PhaseDone:
			a.bootLog.Info("firc-migration", string(j.Phase), "переезд на пакет firc завершён")
		default:
			a.bootLog.Info("firc-migration", string(j.Phase), "переезд на пакет firc: шаг "+string(j.Phase))
		}
	}
	a.eventBus.PublishInvalidated(events.ResourceFirc, "migration")
}

// readLegacyFirc — конфигурация прежнего рантайма и состояние панели, нужное
// конвертации. Серверы собираются при первом обращении: без awgm-ext.json не нужны.
func (a *app) readLegacyFirc(dir string) (fircmigrate.Legacy, error) {
	leg, err := fircmigrate.ReadLegacy(dir)
	if err != nil {
		return leg, err
	}
	var once sync.Once
	var servers fircServerSet
	leg.ServerIface = func(id string) ([]string, bool) {
		once.Do(func() { servers = a.collectFircServers() })
		return servers.iface(id)
	}
	leg.VlessRouterMode = a.vlessServerService != nil && a.vlessServerService.LoadedRouterMode()
	return leg, nil
}

// fircServerSet — серверы VPN панели для app.link (решение Task 2): managed —
// NDMS-имена managed-серверов, system — системные WG-серверы.
type fircServerSet struct {
	managed []string
	system  []fircSystemServer
}

// fircSystemServer — системный WG-сервер, который прежний рантайм звал wg:<id>.
type fircSystemServer struct {
	id, kernel string
	builtIn    bool
}

// fircSystemServers — отбор как у прежнего listDynamicFircWGServers: встроенный
// или помеченный сервером, не managed и не исходящий NativeWG панели.
func fircSystemServers(list []ndms.WireguardServer, marked, managed, outgoing []string) []fircSystemServer {
	var out []fircSystemServer
	for _, w := range list {
		builtIn := w.Description == ndms.BuiltInVPNServerDescription
		if slices.Contains(managed, w.ID) || slices.Contains(outgoing, w.ID) || (!builtIn && !slices.Contains(marked, w.ID)) {
			continue
		}
		if k := kernelOr(w.InterfaceName, w.ID); k != "" {
			out = append(out, fircSystemServer{id: w.ID, kernel: k, builtIn: builtIn})
		}
	}
	return out
}

// iface — интерфейсы ядра сервера по id из awgm-ext.json прежнего рантайма.
// Серверов WDTT и FreeTurn в панели больше нет (#1369): wdtt_server и
// freeturn_server не найдены и уходят в отчёт.
func (s fircServerSet) iface(id string) ([]string, bool) {
	var out []string
	switch {
	case strings.HasPrefix(id, "managed:"):
		if name := strings.TrimPrefix(id, "managed:"); slices.Contains(s.managed, name) {
			out = kernelNames(name)
		}
	case strings.HasPrefix(id, "wg:"):
		for _, srv := range s.system {
			if srv.id == strings.TrimPrefix(id, "wg:") {
				out = []string{srv.kernel}
			}
		}
	case id == "awg_server":
		// Как прежний рантайм: Wireguard2, а без него — все managed-серверы.
		names := s.managed
		for _, n := range s.managed {
			if strings.EqualFold(n, "Wireguard2") {
				names = []string{n}
				break
			}
		}
		out = kernelNames(names...)
	case id == "keenetic_wg":
		for _, srv := range s.system {
			if srv.builtIn {
				out = append(out, srv.kernel)
			}
		}
	}
	return out, len(out) > 0
}

func kernelNames(ndmsNames ...string) []string {
	var out []string
	for _, n := range ndmsNames {
		if k, ok := ndms.KernelName(n); ok {
			out = append(out, k)
		}
	}
	return out
}

// kernelOr — интерфейс ядра: записанный, иначе выведенный из NDMS-имени.
func kernelOr(kernel, ndmsName string) string {
	if k := strings.TrimSpace(kernel); k != "" {
		return k
	}
	k, _ := ndms.KernelName(ndmsName)
	return k
}

// collectFircServers собирает серверы из настроек и NDMS.
// Недоступный источник — его серверы не найдены и попадут в отчёт.
func (a *app) collectFircServers() fircServerSet {
	var s fircServerSet
	if a.settingsStore != nil {
		for _, ms := range a.settingsStore.GetManagedServers() {
			if n := strings.TrimSpace(ms.InterfaceName); n != "" {
				s.managed = append(s.managed, n)
			}
		}
	}
	if a.ndmsQueries != nil && a.ndmsQueries.WGServers != nil {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		list, err := a.ndmsQueries.WGServers.List(ctx)
		cancel()
		if err == nil {
			s.system = a.fircSystemFromList(list, s.managed)
		}
	}
	return s
}

// vlessRouterToDirect — VLESS-сервер с выходом «через роутер» переводится на
// прямой: пакет firc трафик сервера не направляет (решение владельца 02.12).
// В памяти сервис уже читает router как direct (и так же его видит координатор),
// поэтому достаточно записать direct в файл.
func (a *app) vlessRouterToDirect(context.Context) error {
	if a.vlessServerService == nil || !a.vlessServerService.LoadedRouterMode() {
		return nil
	}
	if err := a.vlessServerService.DropLoadedRouterMode(); err != nil {
		return err
	}
	a.eventBus.PublishInvalidated(events.ResourceServersIngress, "vless-config-updated")
	if a.bootLog != nil {
		a.bootLog.Info("firc-migration", "vless", "VLESS-сервер переведён на прямой выход: пакет firc его трафик не направляет")
	}
	return nil
}

// fircSystemFromList — отбор системных серверов; без настроек панели помеченных
// нет, встроенный остаётся.
func (a *app) fircSystemFromList(list []ndms.WireguardServer, managed []string) []fircSystemServer {
	var marked []string
	if a.settingsStore != nil {
		marked = a.settingsStore.GetServerInterfaces()
	}
	return fircSystemServers(list, marked, managed, a.outgoingNativeWG())
}

// outgoingNativeWG — NDMS-имена исходящих NativeWG-туннелей панели.
func (a *app) outgoingNativeWG() []string {
	if a.awgStore == nil {
		return nil
	}
	tunnels, err := a.awgStore.List()
	if err != nil {
		return nil
	}
	var names []string
	for _, t := range tunnels {
		if t.Backend == "nativewg" {
			names = append(names, nwg.NewNWGNames(t.NWGIndex).NDMSName)
		}
	}
	return names
}
