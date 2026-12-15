package main

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/accesspolicy"
	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/autolistdetect"
	"github.com/hoaxisr/awg-manager/internal/cleanup"
	"github.com/hoaxisr/awg-manager/internal/clientroute"
	"github.com/hoaxisr/awg-manager/internal/dnscheck"
	"github.com/hoaxisr/awg-manager/internal/dnsroute"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/keendnscloud"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/managed"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsevents "github.com/hoaxisr/awg-manager/internal/ndms/events"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	ndmstransport "github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/netdev"
	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/realityserver"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/env"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
	"github.com/hoaxisr/awg-manager/internal/sys/kmod"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/sys/osdetect"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/tunnel/backend"
	"github.com/hoaxisr/awg-manager/internal/tunnel/firewall"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
	"github.com/hoaxisr/awg-manager/internal/tunnel/ops"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/state"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wg"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// configSaver adapts *ndmscommand.SaveCoordinator to the cleanup.ConfigSaver
// interface (Save(ctx) error). Flush forces the debounced NDMS save to run
// synchronously, matching the contract expected by the cleanup service.
type configSaver struct {
	sc *ndmscommand.SaveCoordinator
}

func (c configSaver) Save(ctx context.Context) error {
	return c.sc.Flush(ctx)
}

// runCleanup removes all awg-manager resources and config files.
// Called during package uninstall (opkg remove).
func runCleanup(dataDir string) {
	fmt.Println("awg-manager cleanup: removing all managed resources...")

	settingsStore := storage.NewSettingsStore(dataDir)
	// Настройки читаются ради SingboxManuallyStopped (см. ниже). Отказ не
	// останавливает снос — но и не глотается: на битом settings.json cleanup
	// молча уходил на дефолты, и понять это было нельзя (F37). Журнала здесь
	// ещё нет — он строится строкой ниже от этого же стора.
	cleanupSettings, err := settingsStore.Load()
	if err != nil {
		fmt.Fprintf(os.Stderr, "Cleanup: settings load failed, using defaults: %v\n", err)
	}

	loggingService := logging.NewService(settingsStore)
	defer loggingService.Stop()
	bootLog := logging.NewScopedLogger(loggingService, logging.GroupSystem, logging.SubCleanup)

	awgStore := storage.NewAWGTunnelStore(filepath.Join(dataDir, "tunnels"))

	// Build minimal NDMS CQRS layer first — state.Manager consumes
	// Queries.Interfaces, and ProxyManager / dnsroute / accesspolicy share
	// the same transport + commands further down.
	cleanupEventBus := events.NewBus()
	cleanupNDMSTransport := ndmstransport.New(ndmstransport.NewSemaphore(4))
	// Свой барьер подмены устройства (D-N1): уборка — отдельный процесс со
	// своими списками и своим бэкендом.
	gate := &netdev.SwapGate{}
	cleanupNDMSQueries := ndmsquery.NewQueries(ndmsquery.Deps{
		Getter:   cleanupNDMSTransport,
		Logger:   nil,
		IsOS5:    osdetect.Is5,
		SwapGate: gate,
	})

	// Init NDMS info (needed for OS detection). Каналы (ndmc, RCI, файл)
	// живут внутри Init, так что деинсталляция получает их даром.
	//
	// В отличие от демона, здесь НЕ ждём: повиснуть в деинсталляции хуже, чем
	// прибрать по умолчанию. Цена известна и названа в сообщении — если
	// молчат оба канала, часть остатков может пережить удаление пакета.
	if err := ndmsinfo.Init(context.Background(), cleanupNDMSQueries.SystemInfo, 10*time.Second); err != nil {
		// Init сам пробует и ndmc, и /etc/components.xml, поэтому досюда
		// доходит только случай «версии нет ниоткуда». Уборка продолжится по
		// умолчанию osdetect — с недавних пор это 5.x, и на роутере 4.x она
		// пойдёт не тем оператором. Повиснуть в `opkg remove` всё равно хуже,
		// поэтому цену называем вслух и идём дальше.
		bootLog.Warn("ndms-version", "",
			"версия NDMS не определена ни через RCI, ни через ndmc, ни из файла ("+err.Error()+
				") — уборка идёт по умолчанию "+string(osdetect.Get())+", часть остатков может уцелеть")
	} else if ndmsinfo.Source() != ndmsinfo.SourceNdmc {
		bootLog.Info("ndms-version", "",
			"ndmc не ответил, версия получена каналом "+ndmsinfo.Source()+": "+osdetect.ReleaseString())
	}

	// Create service components
	wgClient := wg.New()
	backendImpl := backend.NewKernel(gate)
	stateMgr := state.New(cleanupNDMSQueries.Interfaces, wgClient, backendImpl, nil)
	firewallMgr := firewall.New(true /* mssClamp */, osdetect.Is5(), nil)

	// Build NDMS Commands early so the Operator can consume them.
	cleanupNDMSSave := ndmscommand.NewSaveCoordinator(
		cleanupNDMSTransport,
		cleanupEventBus,
		3*time.Second,
		10*time.Second,
		env.DurationDefault("AWG_NDMS_SAVE_SETTLE_DELAY", 2*time.Second),
		cleanupNDMSQueries.RunningConfig,
	)
	// Шина событий ndm — как у демона (M2 финального ревью F595): уборка
	// сносит записи (туннели, managed `no interface` после сохранения
	// dnsRoutes.CleanupAll), и `no` во время записи — D-N3. ndm при `opkg
	// remove` жив; сокета нет — сохранения ждут saveFallback (fail-closed).
	cleanupBus := ndmsevents.NewSaveBusReader(ndmsevents.DefaultBusPath, cleanupNDMSSave, eventsLogger(loggingService))
	if err := cleanupBus.Start(); err != nil {
		bootLog.Warn("ndm-event-bus", "", err.Error())
	} else {
		defer cleanupBus.Stop()
	}
	cleanupNDMSCommands := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  cleanupNDMSTransport,
		Save:    cleanupNDMSSave,
		Queries: cleanupNDMSQueries,
		IsOS5:   osdetect.Is5,
	})

	operator := ops.NewOperator(cleanupNDMSQueries, cleanupNDMSCommands, wgClient, backendImpl, firewallMgr)

	nwgOp := nwg.NewOperator(cleanupNDMSQueries, cleanupNDMSCommands, cleanupNDMSTransport, nil)
	// Без раннера снос туннеля не гасит релей: процесс пережил бы удаление
	// пакета. Бинарь тут только с диска — качать на удалении нечего. Ядро
	// диспетчер не выбирает никогда: Stop без выбора гасит оба бэкенда, а
	// модуль на удалении грузить незачем.
	cleanupRelayKmod := nwg.NewRelayKmod(loggingService, nil, nil)
	cleanupKernel := obfuscator.NewKernelRunner(obfuscator.KernelDeps{
		Ensure:    func(context.Context) error { return errors.New("cleanup: модуль не грузим") },
		ProcWrite: func(p string, b []byte) error { return os.WriteFile(p, b, 0) },
		ProcRead:  kmod.ReadProc,
	})
	nwgOp.SetObfuscator(obfuscator.NewDispatcher(
		obfuscator.NewRunner(obfuscator.RunnerDeps{
			BinaryFor: func(_ context.Context, flavor string) (string, error) {
				return filepath.Join(obfuscator.BinDir, obfuscator.BinaryName(flavor)), nil
			},
			Log: logging.NewScopedLogger(loggingService, logging.GroupTunnel, logging.SubOps),
		}),
		cleanupKernel,
		func(*storage.Obfuscator, string) bool { return false },
		nil,
	))
	tunnelService := service.New(awgStore, nwgOp, operator, stateMgr, wan.NewModel(), nil)

	// Wire orchestrator for lifecycle operations (Delete needs it)
	cleanupOrch := orchestrator.New(awgStore, operator, nwgOp, stateMgr, wan.NewModel(), nil)
	tunnelService.SetOrchestrator(cleanupOrch)

	// Create auxiliary services
	dnsStore := dnsroute.NewStore(dataDir)
	dnsStore.Load()
	// dnsSvc is constructed later, after cleanup NDMS CQRS layer is built.

	// Client route service for cleanup
	clientRouteStore := storage.NewClientRouteStore(dataDir)
	clientRouteSvc := clientroute.New(clientRouteStore, operator, nil, nil)

	// Managed WireGuard server — wired to the cleanup-path NDMS CQRS layer.
	managedSvc := managed.New(
		cleanupNDMSTransport,
		cleanupNDMSSave,
		cleanupNDMSQueries,
		cleanupNDMSCommands,
		settingsStore,
		slog.Default(),
		nil,
	)

	// DNS route service wired to cleanup NDMS CQRS layer (OS5 only — OS4
	// short-circuits inside reconcile via ErrNotSupportedOnOS4).
	dnsSvc := dnsroute.NewService(dnsStore, cleanupNDMSQueries, cleanupNDMSCommands, nil, nil)

	// Cleanup собирает то же sing-box-ядро тем же конструктором, что демон
	// (buildSingboxCore); сам cleanup зовёт только singboxOp.Cleanup.
	core := buildSingboxCore(singboxCoreDeps{
		queries:                cleanupNDMSQueries,
		commands:               cleanupNDMSCommands,
		settings:               settingsStore,
		appLog:                 loggingService,
		bus:                    cleanupEventBus,
		bootLog:                bootLog,
		dataDir:                dataDir,
		initialManuallyStopped: cleanupSettings != nil && cleanupSettings.SingboxManuallyStopped,
	})
	singboxOp := core.op
	// Прокси подписок и сводных групп — тот же набор, что видит демон: без
	// него Cleanup снимал только ProxyN туннелей (F724). Сбой чтения — уборка
	// без них, как раньше.
	subStore, err := subscription.NewStore(filepath.Join(dataDir, "subscriptions.json"))
	if err != nil {
		fmt.Fprintf(os.Stderr, "  Warning: subscriptions: %v\n", err)
	}
	subGroupStore, err := subscription.NewGroupStore(filepath.Join(dataDir, "subscription-groups.json"))
	if err != nil {
		fmt.Fprintf(os.Stderr, "  Warning: subscription groups: %v\n", err)
	}
	singboxOp.SetSubscriptionProxySet(subProxySet{store: subStore, groups: subGroupStore})

	accessPolicySvc := accesspolicy.New(cleanupNDMSCommands.Policies, cleanupNDMSCommands.Interfaces, cleanupNDMSQueries, settingsStore, nil, ndmsquery.NewPolicyMarkStore(cleanupNDMSTransport, nil))

	// Перехват sb-router живёт в ядре и переживает и остановку sing-box, и
	// снос хука в prerm (F623). ДО CleanupAll: тот первым шагом гасит
	// sing-box, и до конца уборки (до 60 с) трафик устройств политики уходил
	// бы в порты без слушателя; так он эти секунды идёт мимо sing-box. Хук 50
	// правил не вернёт: Uninstall удаляет их файлы. Свой бюджет — общий
	// принадлежит CleanupAll.
	fmt.Println("  Removing sb-router netfilter...")
	nfCtx, nfCancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer nfCancel()
	router.ReleaseNetfilterForRemoval(nfCtx, router.Deps{AppLog: loggingService})
	// Облако KeenDNS: правила и хук модуля и следы прежних реализаций.
	fmt.Println("  Removing KeenDNS cloud routing...")
	keendnscloud.New(keendnscloud.Deps{
		Run: func(ctx context.Context, _ string, name string, args ...string) error {
			_, err := exec.Run(ctx, name, args...)
			return err
		},
		HookPath: keendnsCloudHookPath,
	}).Teardown(nfCtx)

	// Пакет firc остаётся (спека п. 8): снять следы прежнего рантайма, вернуть
	// веб-интерфейс, если его выключала панель, и оставить строки для рамки prerm.
	fmt.Println("  Removing legacy AWGM Route rules...")
	fircDet := fircpkg.NewDetector("")
	fircCtx, fircCancel := context.WithTimeout(context.Background(), 2*fircpkg.ControlTimeout)
	defer fircCancel()
	if err := (fircCleanup{
		run:      fircExecRunner,
		daemon:   fircpkg.NewInitDaemon("", fircExecRunner, fircFlagPath(fircDet)),
		settings: settingsStore,
		note:     fircNotePath,
	}).do(fircCtx); err != nil {
		fmt.Fprintf(os.Stderr, "  Warning: firc: %v\n", err)
	}

	// Открытые нами порты на WAN: правила живут в ядре и переживают удаление
	// пакета, снятие хуков их не убирает.
	realityserver.SyncWANFirewall(0, false)
	vlessserver.ReleaseNginxBodyTimeout()
	if err := tgwebproxy.SyncDirectWANFirewall(0, false); err != nil {
		fmt.Fprintf(os.Stderr, "  Warning: telegram wan firewall: %v\n", err)
	}

	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()

	// Single cleanup call — all business logic in CleanupService
	probeHostSvc := dnscheck.NewProbeHost(cleanupNDMSTransport, cleanupNDMSQueries.IPHost, loggingService)
	cleanupSvc := cleanup.New(tunnelService, awgStore, dnsSvc, managedSvc, accessPolicySvc, clientRouteSvc, singboxOp, probeHostSvc, configSaver{sc: cleanupNDMSSave})
	wsCleanupStore, wsErr := warpscout.NewStore(dataDir, warpscout.NewLocalCipher(dataDir))
	if wsErr != nil {
		fmt.Fprintf(os.Stderr, "  Warning: warpscout store: %v\n", wsErr)
	}
	masqueCleanupRT := api.NewWarpMasqueRuntime(nil, cleanupNDMSCommands, cleanupNDMSQueries)
	cleanupSvc.SetMasqueCleaner(warpscout.NewMasqueCleaner(dataDir, wsCleanupStore, masqueCleanupRT, warpscout.UsqueDefaultInstallPath))
	if err := cleanupSvc.CleanupAll(ctx); err != nil {
		fmt.Fprintf(os.Stderr, "Cleanup error: %v\n", err)
	}

	// Слоты awgm_relay и сам модуль переживают удаление файлов пакета (§4.6).
	// Свой бюджет: CleanupAll мог съесть общие 60 с целиком, а с истёкшим
	// контекстом rmmod не запустился бы — повторить снятие некому.
	kmodCtx, kmodCancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer kmodCancel()
	if err := cleanupRelayKmod.Unload(kmodCtx); err != nil {
		fmt.Fprintf(os.Stderr, "awgm_relay unload: %v\n", err)
	}

	// Интерфейс policy-tun живёт в NDMS и переживает удаление файлов: снимаем
	// его отдельно, вместе с записанным NAT сегментов и NDMS-дефолтом.
	//
	// СВОЙ бюджет, а не остаток общего: при большом числе туннелей CleanupAll
	// съедает 60 секунд целиком, и снятие не успело бы даже начаться — а
	// повторить его некому, демона после удаления пакета уже нет.
	ptCtx, ptCancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer ptCancel()
	tunDeps := router.Deps{
		AppLog:       loggingService,
		Settings:     settingsStore,
		OpkgTun:      confirmingOpkgTun{cleanupNDMSCommands.Interfaces, cleanupNDMSQueries.Interfaces},
		DefaultRoute: confirmingDefaultRoute{cleanupNDMSCommands.Routes, cleanupNDMSQueries.Interfaces},
		SegmentNAT:   confirmingSegmentNAT{cleanupNDMSCommands.NAT, cleanupNDMSQueries.Interfaces},
		NATState:     &routerNATStateAdapter{nat: cleanupNDMSQueries.NAT, static: cleanupNDMSQueries.StaticNAT},
		// Скан по описанию: без него снятие шло бы по индексу вслепую и на
		// удалении пакета разобрало бы ЧУЖОЙ OpkgTun, занявший наш номер.
		OpkgTunScan: opkgTunScanner(cleanupNDMSQueries.Interfaces),
		SwapGate:    gate,
	}
	if err := router.ReleasePolicyTunForRemoval(ptCtx, tunDeps); err != nil {
		fmt.Fprintf(os.Stderr, "policy-tun cleanup error: %v\n", err)
	}
	// Запись владения одна на оба режима: сработает ровно один из двух снятий.
	if err := router.ReleaseFakeIPTunForRemoval(ptCtx, tunDeps); err != nil {
		fmt.Fprintf(os.Stderr, "fakeip-tun cleanup error: %v\n", err)
	}
	// Снятия выше только ставят сохранение конфигурации в очередь (debounce),
	// а процесс сейчас завершится: без явного сброса удаление интерфейса не
	// доехало бы до startup-config и вернулось бы после перезагрузки роутера.
	// CleanupAll свой сброс уже сделал — до этих снятий.
	// Свой бюджет (R1 ревью F595): снятия выше могли съесть ptCtx, а с шиной
	// сохранение ждёт конец записи — отказ до POST оставил бы сирот.
	saveCtx, saveCancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer saveCancel()
	if err := (configSaver{sc: cleanupNDMSSave}).Save(saveCtx); err != nil {
		fmt.Fprintf(os.Stderr, "save config after tun cleanup: %v\n", err)
	}

	// Токен RCI — последним: всё выше ходит в RCI с ним.
	if err := ndmstransport.RevokeToken(ndmsinfo.KnownWithoutRCIToken()); err != nil {
		fmt.Fprintf(os.Stderr, "revoke rci token: %v\n", err)
	}

	// Remove all config/runtime files
	fmt.Println("Cleaning up files...")
	os.RemoveAll(filepath.Join(dataDir, "tunnels"))
	files, _ := filepath.Glob(filepath.Join(dataDir, "*.conf"))
	for _, f := range files {
		os.Remove(f)
	}
	os.Remove(filepath.Join(dataDir, "port"))
	os.Remove(filepath.Join(dataDir, "dns-routes.json"))
	os.RemoveAll(obfuscator.ConfDir)
	os.RemoveAll(obfuscator.RunDir)
	os.Remove(autolistdetect.KeyFile)

	fmt.Println("Done.")
}

// fircNotePath — строки о пакете firc для заключительной рамки prerm; prerm
// выводит файл и удаляет.
const fircNotePath = "/tmp/awg-manager-firc.note"

// fircCleanup — часть удаления панели, касающаяся firc (спека п. 8).
type fircCleanup struct {
	root     string // "" — сам роутер
	run      fircmigrate.Cmd
	daemon   fircpkg.Daemon
	settings *storage.SettingsStore
	note     string
}

// do снимает следы прежнего рантайма той же функцией, что переезд и старт.
// Если стоит пакет firc: веб-интерфейс включается обратно, только если его
// выключила панель (стоп → правка → запуск, если работал); метка «выключено»
// остаётся как была; переезд не продолжается. Строки для рамки пишутся в
// c.note; без пакета файла нет.
func (c fircCleanup) do(ctx context.Context) error {
	errs := []error{fircmigrate.SweepLegacy(ctx, c.run, c.root, func(msg string) {
		fmt.Fprintf(os.Stderr, "  Warning: firc: %s\n", msg)
	})}
	// Признак неснятого конфликта — наш файл в каталоге пакета.
	if err := os.Remove(filepath.Join(c.root, fircpkg.ConflictMarkPath)); err != nil && !errors.Is(err, os.ErrNotExist) {
		errs = append(errs, err)
	}
	if _, err := os.Stat(filepath.Join(c.root, "/opt/lib/opkg/info", fircpkg.PackageName+".control")); err != nil {
		return errors.Join(errs...)
	}
	conf := filepath.Join(c.root, fircConfPath)
	disabled := !c.daemon.Autostart()
	webAgain, err := c.reenableWebUI(ctx, conf, disabled)
	errs = append(errs, err)
	// Итог — по демону в конце: упал сам до удаления или не поднялся после
	// перезапуска — маршрутизации нет.
	stopped := !c.daemon.Running(ctx)
	port := 0
	if webAgain {
		if _, port, err = fircpkg.WebUIEnabled(conf); err != nil {
			webAgain = false
			errs = append(errs, err)
		}
	}
	note := strings.Join(fircRemovalNote(disabled, stopped, webAgain, port), "\n") + "\n\n"
	errs = append(errs, os.WriteFile(c.note, []byte(note), 0o644))
	return errors.Join(errs...)
}

// reenableWebUI включает веб-интерфейс firc, если его выключила панель, и
// снимает отметку. Демон переписывает firc.conf сам, поэтому правка идёт при
// остановленном; работавший запускается и при сбое правки. Start снимает
// метку «выключено» — у выключенного она возвращается. webAgain — firc.conf
// исправлен (сбой записи отметки — только ошибка).
func (c fircCleanup) reenableWebUI(ctx context.Context, conf string, disabled bool) (webAgain bool, err error) {
	s, err := c.settings.Get()
	if err != nil || !s.FircWebUIOffByPanel {
		return false, err
	}
	running := c.daemon.Running(ctx)
	if running {
		if err := c.daemon.Stop(ctx); err != nil {
			return false, err
		}
	}
	err = fircpkg.SetWebUIEnabled(conf, true)
	if err == nil {
		webAgain = true
		err = c.settings.Update(func(s *storage.Settings) error {
			s.FircWebUIOffByPanel = false
			return nil
		})
	}
	if running {
		err = errors.Join(err, c.daemon.Start(ctx))
		if disabled {
			err = errors.Join(err, c.daemon.SetAutostart(false))
		}
	}
	return webAgain, err
}

// fircRemovalNote — строки об установленном пакете firc для рамки prerm
// (спека п. 8). disabled — есть метка «выключено» (важнее stopped); stopped —
// демон на конец уборки не работает.
func fircRemovalNote(disabled, stopped, webAgain bool, port int) []string {
	head, start := "  firc (AWGM Route) is left installed and keeps routing.", ""
	switch {
	case disabled:
		head = "  firc (AWGM Route) is left installed, disabled."
		start = "  Start it:   rm /opt/etc/firc/disabled && /opt/etc/init.d/S99firc start"
	case stopped:
		head = "  firc (AWGM Route) is left installed, stopped."
		start = "  Start it:   /opt/etc/init.d/S99firc start"
	}
	lines := []string{head, "  Remove it:  opkg remove firc"}
	if webAgain {
		lines = append(lines, fmt.Sprintf("  Its web interface is enabled again on port %d.", port))
	}
	if start != "" {
		lines = append(lines, start)
	}
	return lines
}
