package main

import (
	"context"
	"log/slog"
	"net"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/fpclient"
	"github.com/hoaxisr/awg-manager/internal/logging"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// singboxCoreDeps — всё, что нужно ядру sing-box-рантайма и что обязан
// предоставить вызывающий (демон или cleanup).
type singboxCoreDeps struct {
	queries  *ndmsquery.Queries
	commands *ndmscommand.Commands
	settings *storage.SettingsStore // источник замыканий OperatorDeps
	appLog   *logging.Service       // AppLogger + логгер оркестратора
	bus      *events.Bus
	bootLog  *logging.ScopedLogger
	dataDir  string // awg3.json, deviceproxy.json, маркер — только для миграций
	// dir — каталог управляемого sing-box; пусто = singboxDataDir (applyDataDir), в проде — дефолт оператора
	// (каталог рядом с бинарём).
	dir string
	// awgIfaces — каталог интерфейсов AWG для предупреждений шага наследия
	// миграции 15-awg.json (R1); nil — без предупреждений (cleanup).
	awgIfaces func(context.Context) ([]awgoutbounds.Interface, error)
	// initialManuallyStopped / initialStoppedByEngine — снимки флагов
	// из Settings, прочитанные вызывающим (демон держит их в a.settings).
	initialManuallyStopped bool
	initialStoppedByEngine bool
}

type singboxCore struct {
	op   *singbox.Operator
	orch *singboxorch.Orchestrator
	// stepFailed — шаг загрузки 2.22 (cache.db, AWG3, AWG-outbound'ы) не прошёл.
	stepFailed bool
	migrated   bool // миграции (ruleset-URL, address-or, device-proxy, порядок слотов) переписали файлы — runtime решает про reload
}

// buildSingboxCore собирает общую для демона и cleanup часть sing-box-рантайма:
// оператор и оркестратор config.d со всеми слотами.
func buildSingboxCore(d singboxCoreDeps) singboxCore {
	var stepFailed bool
	// Sing-box integration
	dir := d.dir
	if dir == "" {
		dir = singboxDataDir
	}
	// Небоевой каталог — и бинарь там же: установка и обновление из песочницы
	// иначе переписывали бы боевой sing-box (F305). Пусто — умолчание оператора.
	binary := ""
	if dir != "" {
		binary = filepath.Join(dir, filepath.Base(installer.DefaultBinaryPath))
	}
	// До NewOperator: его стартовое примирение переносит путь cache.db по
	// настройке, которую ставит шаг.
	if _, err := migrateCacheFileToTmp(dir, d.settings, func(msg string) {
		d.bootLog.Info("cachedb-tmp", "", msg)
	}); err != nil {
		d.bootLog.Warn("cachedb-tmp", "", err.Error())
		stepFailed = true
	}
	op := singbox.NewOperator(singbox.OperatorDeps{
		Log:               slog.Default().With("component", "singbox"),
		Dir:               dir,
		Binary:            binary,
		Queries:           d.queries,
		Commands:          d.commands,
		AppLogger:         d.appLog,
		SingboxLogLevel:   d.settings.GetSingboxLogLevel,
		BootstrapDNS:      d.settings.GetSingboxBootstrapDNS,
		ClashPort:         d.settings.GetSingboxClashPort,
		CacheFileLocation: d.settings.GetSingboxCacheFileLocation,
		// Seed the sticky-stop flag from disk so the watchdog respects
		// a user-pressed Stop across awgm restarts. SetManuallyStopped
		// writes the new intent back through a single-field updater so
		// concurrent writers on other Settings fields (e.g. router
		// service toggling SingboxRouter) cannot silently overwrite it.
		InitialManuallyStopped: d.initialManuallyStopped,
		SetManuallyStopped:     d.settings.SetSingboxManuallyStopped,
		InitialStoppedByEngine: d.initialStoppedByEngine,
		SetStoppedByEngine:     d.settings.SetSingboxStoppedByEngine,
		IsNDMSProxyEnabled:     d.settings.IsSingboxNDMSProxyEnabled,
		Bus:                    d.bus,
	})
	// Если на старте флаг disabled — orphan-cleanup (после возможного
	// обрыва прошлой MigrateOff в любой момент). Сигнал подберёт первый
	// тик watchdog'а.
	if !d.settings.IsSingboxNDMSProxyEnabled() {
		op.MarkNeedsOrphanCleanup()
	}

	// config.d orchestrator — the single writer of slot files (00-base /
	// 10-tunnels / 12-deviceproxy / 15-awg / 20-router / …). Producers route
	// their writes through Save / SetEnabled so a "disabled" domain
	// actually moves the file out of sing-box's view (config.d/disabled/)
	// instead of leaving stale content behind.
	singboxConfigDir := op.ConfigDir()
	// Слоты привязок (F701) переименовал уже NewOperator — до своих шагов
	// примирения; здесь только флаг для reload.
	bindingSlotsMigrated := op.BindingSlotsMigrated()
	deviceProxyMigrated, err := singbox.MigrateDeviceProxyOutOfTunnels(singboxConfigDir)
	if err != nil {
		d.bootLog.Warn("deviceproxy-migration", "", err.Error())
	}
	ruleSetURLsMigrated, err := singbox.MigrateRuleSetURLsToFork(singboxConfigDir)
	if err != nil {
		d.bootLog.Warn("ruleset-fork-migration", "", err.Error())
	}
	addressOrMigrated, err := router.MigrateAddressOrRules(singboxConfigDir)
	if err != nil {
		d.bootLog.Warn("address-or-migration", "", err.Error())
	}
	dnsMatchSourceMigrated, err := router.MigrateDNSRuleSetMatchSource(singboxConfigDir)
	if err != nil {
		d.bootLog.Warn("dns-matchsource-migration", "", err.Error())
	}
	localDNSBindMigrated, err := router.MigrateLocalDNSBind(singboxConfigDir, net.InterfaceAddrs)
	if err != nil {
		d.bootLog.Warn("local-dns-bind-migration", "", err.Error())
	}
	groupMembersMigrated, err := router.MigrateDuplicateGroupMembers(singboxConfigDir)
	if err != nil {
		d.bootLog.Warn("group-members-migration", "", err.Error())
	}
	awg3Removed, err := migrateRemoveAWG3(d.dataDir, singboxConfigDir, d.settings, func(msg string) {
		d.bootLog.Info("awg3-removal", "", msg)
	})
	if err != nil {
		d.bootLog.Warn("awg3-removal", "", err.Error())
		stepFailed = true
	}
	orch := singboxorch.New(singboxConfigDir, op.OrchestratorProcess())
	orch.SetLogger(func(level, msg string) {
		switch level {
		case "warn":
			d.appLog.AppLog(logging.LevelWarn, logging.GroupSingbox, logging.SubSBProcess, "orchestrator", "", msg)
		case "error":
			d.appLog.AppLog(logging.LevelError, logging.GroupSingbox, logging.SubSBProcess, "orchestrator", "", msg)
		default:
			d.appLog.AppLog(logging.LevelInfo, logging.GroupSingbox, logging.SubSBProcess, "orchestrator", "", msg)
		}
	})
	orch.SetValidator(&orchValidatorAdapter{v: singbox.NewValidator(op.Binary())})
	// Propagate the sticky-stop intent so reload-triggered cold-starts
	// (slot-file writes from router/deviceproxy/subscriptions) respect a
	// user-pressed Stop in the same way the watchdog does. Удалённый движок
	// тоже не стартуем — гард сторожа по той же причине (F722).
	orch.SetShouldRun(func() bool {
		installed, _ := op.IsInstalled()
		return installed && !op.IsAutoStartSuppressed()
	})
	for _, meta := range singboxorch.KnownSlots() {
		// SlotTunnels is AlwaysOn but only counts as "active work" when
		// the user has defined sing-box tunnels — wire HasContent so
		// the daemon stops running for an empty 10-tunnels.json.
		if meta.Slot == singboxorch.SlotTunnels {
			meta.HasContent = func() bool {
				return op.HasUserTunnels()
			}
		}
		if err := orch.Register(meta); err != nil {
			d.bootLog.Error("singbox-orchestrator", string(meta.Slot), "register failed: "+err.Error())
		}
	}
	// Миграция ищет ссылки через ReferencedAmong (нужны только
	// зарегистрированные слоты) и пишет 15-awg.json до Bootstrap и старта
	// sing-box, как прочие шаги выше.
	awgOutboundsMigrated, err := migrateAWGOutbounds(d.dataDir, orch, d.settings, d.awgIfaces, d.bootLog)
	if err != nil {
		d.bootLog.Warn("awg-outbounds-migration", "", err.Error())
		stepFailed = true
	}
	if err := orch.Bootstrap(); err != nil {
		d.bootLog.Error("singbox-orchestrator", "bootstrap", err.Error())
	}

	// Wire orchestrator into Operator so ApplyConfig writes 10-tunnels.json
	// through SlotTunnels rather than an in-place write that bypasses
	// the orchestrator's validate / debounced reload.
	op.SetOrch(orch)
	// Предикат перезапуска для watchdog/Reconcile (#456): упавший sing-box
	// поднимается и когда легаси-туннелей нет, но активны orchestrator-слоты
	// (router / deviceproxy / subscriptions / пользовательские туннели).
	op.SetActiveWorkFn(orch.HasActiveWork)

	return singboxCore{
		op:         op,
		orch:       orch,
		stepFailed: stepFailed,
		migrated:   ruleSetURLsMigrated || addressOrMigrated || deviceProxyMigrated || dnsMatchSourceMigrated || bindingSlotsMigrated || localDNSBindMigrated || groupMembersMigrated || awg3Removed || awgOutboundsMigrated,
	}
}

// setupSingboxRuntime собирает демонский sing-box-рантайм: ядро
// (buildSingboxCore), подписочный слой и managed-binary
// installer. Присваивает поля *app; периферия (handlers / фоновые
// воркеры / updater) остаётся в setupSingbox.
func (a *app) setupSingboxRuntime() {
	var err error
	core := buildSingboxCore(singboxCoreDeps{
		queries:                a.ndmsQueries,
		commands:               a.ndmsCommands,
		settings:               a.settingsStore,
		appLog:                 a.loggingService,
		bus:                    a.eventBus,
		bootLog:                a.bootLog,
		dataDir:                a.dataDir,
		dir:                    a.singboxDir,
		initialManuallyStopped: a.settings.SingboxManuallyStopped,
		initialStoppedByEngine: a.settings.SingboxStoppedByEngine,
		awgIfaces:              a.awgIfaceCatalog,
	})
	a.singboxOp = core.op
	a.sbOrch = core.orch
	if core.stepFailed {
		a.bootStepFailed.Store(true)
	}
	// Endpoint awgm-fpc создаётся при разборе ссылки, а сверяется здесь: после
	// reload усыпляем те, на чей socks-порт не ссылается ни слот sing-box, ни
	// конфиг FIRC, и будим вернувшиеся.
	a.sbOrch.SetAfterReload(func() {
		// Конфиги пакета firc всегда в /opt/etc/firc, при любом каталоге данных.
		roots := []string{a.sbOrch.ConfigDir(), fircmigrate.LiveDir}
		if err := fpclient.ReconcileReferenced(roots, 2*time.Minute); err != nil {
			a.bootLog.Warn("fpclient-reconcile", "", err.Error())
		}
	})
	singboxConfigDir := a.singboxOp.ConfigDir()
	// Миграция URL rule-set'ов переписала файлы мимо оркестратора: переживший
	// рестарт awgm sing-box иначе держит старые (заблокированные) URL в памяти
	// до случайного reload по другому поводу. Холодный старт (процесс не
	// запущен) прочитает новые файлы сам — reload не нужен.
	// То же и для нормализации правил «пресет ИЛИ свои адреса» (#699).
	if core.migrated {
		if running, _ := a.singboxOp.IsRunning(); running {
			a.bootLog.Info("ruleset-fork-migration", "", "правила/URL мигрированы — перечитываем конфиг живого sing-box")
			if err := a.sbOrch.ReloadNow(); err != nil {
				a.bootLog.Warn("ruleset-fork-migration", "reload", err.Error())
			}
		}
	}
	// Legacy download-proxy slot (35-download-proxy.json) is no longer used
	// by the downloader, but disable it on boot in case a previous awgm
	// process crashed with the slot still enabled.
	if err := a.sbOrch.SetEnabledSilent(singboxorch.SlotDownloadProxy, false); err != nil {
		a.bootLog.Warn("singbox-orchestrator", "downloadproxy-disable", err.Error())
	}
	// Reflect Settings into orchestrator slot enabled-state. router /
	// deviceproxy / subscriptions are content-driven; tunnels / awg
	// are AlwaysOn (registered as such above) and cannot be toggled
	// here — Register already marked them enabled. deviceproxy is
	// reflected after deviceProxySvc is constructed below.
	if curSettings, err := a.settingsStore.Load(); err == nil && curSettings != nil {
		mode := curSettings.SingboxRouter.RoutingMode
		fircActive := strings.EqualFold(strings.TrimSpace(curSettings.SingboxRouter.RoutingEngine), "firc")
		_ = a.sbOrch.SetEnabled(router.RouterSlotForMode(mode), curSettings.SingboxRouter.Enabled && !fircActive)
		_ = a.sbOrch.SetEnabled(router.OtherRouterSlot(mode), false)
		// Повторное примирение base здесь больше не нужно: разметка слотов
		// меняет владельца dns.strategy, но дефолт лежит в 99-defaults.json —
		// в проигрывающей позиции merge, — и перекрывается активным слотом
		// сам. Раньше рассинхрон base пережил бы бут и не лечился периодическим
		// Reconcile (его drift-heal берётся только при запаркованном слоте, а
		// он здесь уже распаркован).
	}

	// Subscription service — owns 13-subscriptions.json in config.d.
	// Слот регистрирует цикл KnownSlots внутри buildSingboxCore, до
	// Bootstrap; Register внутри NewOperatorAdapter — no-op дубль с той же
	// meta (ErrSlotAlreadyRegistered там глотается, см. его докстринг).
	// А вот LoadFromDisk обязан идти ПОСЛЕ Bootstrap: он приводит память
	// адаптера в соответствие с тем, что оказалось на диске.
	subStorePath := filepath.Join(a.dataDir, "subscriptions.json")
	subsChanged := func() {
		a.eventBus.PublishInvalidated(events.ResourceSingboxSubscriptions, "subscriptions")
	}
	a.subStore, err = subscription.NewStore(subStorePath)
	if err != nil {
		a.bootLog.Error("subscription-store", "", err.Error())
	} else {
		// Любая запись подписки — подсказка фронту вместо 30-секундного
		// опроса (MC9); прокси для устройств по ней сверяет свои выходы.
		a.subStore.SetOnChange(subsChanged)
	}
	subProxyMgr := singbox.NewProxyManager(a.ndmsQueries, a.ndmsCommands)
	a.subAdapter = subscription.NewOperatorAdapter(a.sbOrch, a.singboxOp.SubscriptionProxyRegistrar(subProxyMgr), a.singboxOp.Clash())
	// Wire the Operator's sing-box build tags into the subscription
	// adapter so flush() Pass 1 can cheaply pre-filter outbounds whose
	// type requires a missing optional build tag (naive). Tags come from
	// installer.RequiredTags for the pinned version; the version is cached
	// by binary mtime+size — common path is ~10µs per call (stat only).
	a.subAdapter.SetSingboxFeaturesFn(a.singboxOp.SingboxFeatures)
	a.subAdapter.SetSingboxCapabilityFn(func(c string) bool {
		return a.singboxOp.HasCapability(context.Background(), c)
	})
	if err := a.subAdapter.LoadFromDisk(singboxConfigDir); err != nil {
		// Не предупреждение: пока слот не прочитан, адаптер отказывает в
		// записи (иначе первая же операция стёрла бы все подписки), значит
		// подписки не работают до устранения причины.
		a.bootLog.Error("subscription-adapter", "load-from-disk", err.Error())
	}
	a.subSvc = subscription.NewService(a.subStore, a.subAdapter)
	a.subSvc.SetAppLogger(a.loggingService)
	// Gate subscription ProxyN creation on the global toggle (same flag the
	// Operator uses for tunnels) so disabling it stops subscriptions from
	// creating NDMS Proxy interfaces too.
	a.subSvc.SetNDMSProxyEnabled(func() bool {
		return a.settingsStore.IsSingboxNDMSProxyEnabled() && (a.singboxOp == nil || !a.singboxOp.AreProxiesParked())
	})
	if err := a.subSvc.LoadHappKeys(); err != nil {
		a.bootLog.Warn("subscription-happ-keys", "load-from-disk", err.Error())
	}

	// Сводные группы (#372) — отдельный JSON-файл рядом с subscriptions.json.
	subGroupStorePath := filepath.Join(a.dataDir, "subscription-groups.json")
	a.subGroupStore, err = subscription.NewGroupStore(subGroupStorePath)
	if err != nil {
		// Битый файл групп: карантиним (<path>.corrupt — данные сохраняются
		// для ручного восстановления, как у других store) и пересоздаём
		// пустой store. Иначе функциональность групп молча выключалась бы,
		// а их ProxyN оставались бы без владельца до конца аптайма.
		a.bootLog.Error("subscription-group-store", "", err.Error()+" — quarantining and recreating empty store")
		storage.QuarantineCorrupt(subGroupStorePath, err)
		a.subGroupStore, err = subscription.NewGroupStore(subGroupStorePath)
		if err != nil {
			a.bootLog.Error("subscription-group-store", "", "recreate after quarantine failed: "+err.Error())
		}
	}
	if a.subGroupStore != nil {
		a.subGroupStore.SetOnChange(subsChanged)
		a.subSvc.SetGroupStore(a.subGroupStore)
	}

	// Let NDMS-proxy enable/disable + orphan cleanup manage subscription
	// composite proxies (a set separate from Tunnels()).
	a.singboxOp.SetSubscriptionProxySet(subProxySet{store: a.subStore, groups: a.subGroupStore})
	// On MigrateOn, reconcile subscription proxies through the service so
	// subscriptions created while the toggle was off get a freshly allocated
	// ProxyN (not just the already-indexed ones).
	a.singboxOp.SetSubscriptionProxySync(a.subSvc.SyncProxies)

	// Wire managed-binary installer into Operator. The installer is keyed
	// by the build-time arch string (e.g. "mipsel-3.4") so it can resolve
	// the correct download URL and SHA256 from EmbeddedBinaries.
	arch := detectArch()
	if arch == "" {
		a.bootLog.Warn("managed-singbox", runtime.GOARCH, "could not derive arch — install/update disabled")
	} else {
		spec, ok := installer.EmbeddedBinaries[arch]
		if !ok {
			a.bootLog.Warn("managed-singbox", arch, "no embedded BinarySpec — install/update disabled")
		} else {
			// Путь — оператора: в песочнице -data-dir установка не трогает боевой бинарь (F305).
			a.singboxInstaller = installer.New(a.singboxOp.Binary(), arch, spec, a.loggingService)
			a.singboxOp.SetInstaller(a.singboxInstaller)

			// Stream sing-box install/update lifecycle over SSE so the UI
			// can render a live progress bar instead of a blocking spinner.
			a.singboxOp.SetInstallProgressReporter(func(op, phase string, downloaded, total int64, errMsg string) {
				a.eventBus.Publish("singbox:install-progress", events.SingboxInstallProgressEvent{
					Op:         op,
					Phase:      phase,
					Downloaded: downloaded,
					Total:      total,
					Error:      errMsg,
				})
			})

		}
	}

	// Память адаптера читается со слота, а слот мог потерять поля групп на
	// старте при старом бинаре: возвращаем их из store сейчас и после смены
	// бинаря.
	if a.subStore != nil {
		has := func(c string) bool { return a.singboxOp.HasCapability(context.Background(), c) }
		if err := a.subSvc.HealGroupFields(context.Background(), has, false); err != nil {
			a.bootLog.Warn("subscription-adapter", "heal-group-fields", err.Error())
		}
		a.singboxOp.SetBinaryChangedHook(func(ctx context.Context) error {
			return a.subSvc.HealGroupFields(ctx, has, true)
		})
	}
}
