package service

import (
	"context"
	"errors"
	"fmt"
	"os"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms/cache"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/opkgtun"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/traffic"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/config"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
	"github.com/hoaxisr/awg-manager/internal/tunnel/ops"
	"github.com/hoaxisr/awg-manager/internal/tunnel/state"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// nativeWGStateReader — срез nwg.OperatorNativeWG для чтения состояния:
// service-тестам не собрать настоящий оператор без роутера.
type nativeWGStateReader interface {
	GetState(ctx context.Context, stored *storage.AWGTunnel) tunnel.StateInfo
}

// ServiceImpl is the concrete implementation of Service.
type ServiceImpl struct {
	store          *storage.AWGTunnelStore
	state          state.Manager         // state detection for kernel tunnels only
	nwgOperator    *nwg.OperatorNativeWG // NativeWG backend (nil if unavailable)
	nwgState       nativeWGStateReader   // шов чтения состояния nativewg (nil, если оператора нет)
	legacyOperator ops.Operator          // Kernel backend (OS5/OS4)
	appLog         *logging.ScopedLogger // UI-visible logging

	// opkgPool — общий пул номеров OpkgTun. Нужен только kernel-ветке выдачи
	// идентификатора: номер kernel-туннеля одновременно является номером
	// интерфейса, и пул делится с режимами роутера, прокси и записями NDMS.
	opkgPool *opkgtun.Pool
	// opkgTunSupported — поддерживает ли прошивка интерфейсы OpkgTun. Решение
	// принимается в МОМЕНТ ВЫЗОВА, а не при сборке: определение версии ОС
	// best-effort, NDMS поднимается минутами, и зафиксированный на старте
	// ответ «это 4.x» пережил бы саму 4.x.
	opkgTunSupported func() bool

	// tunnelMu provides per-tunnel mutexes for lifecycle operations.
	// Key: tunnelID (string), Value: *sync.Mutex
	tunnelMu sync.Map

	// importIDMu — выбор идентификатора импорта и запись туннеля одной
	// критической секцией (F318). У NativeWG между выбором (NextAvailableID)
	// и store.Create стоит RCI-импорт, и два импорта внахлёст брали один
	// awg<N>; проигравший откатывал kmod/guard по ИДЕНТИФИКАТОРУ — то есть
	// записи победителя. На OS 4.x kernel-путь берёт awgm<N> тем же перебором
	// без резервации, поэтому замок держит и его.
	// ponytail: один замок на все импорты; они редки и ручные.
	importIDMu sync.Mutex

	// wan is the unified WAN state model (up/down tracking).
	wan *wan.Model

	// orch is the orchestrator for lifecycle operations (Start/Stop/Restart/Delete).
	orch *orchestrator.Orchestrator

	// bus is the event bus for SSE publishing.
	bus *events.Bus

	// stateCache dedups raw state reads across read paths (TTL 2s +
	// singleflight). nil in bare test constructions.
	stateCache      *cache.KeyedStore[string, tunnel.StateInfo]
	invalidatorOnce sync.Once
	invalidatorStop func() // unsubscribe шины; nil, пока инвалидатор не поднят

	awgSyncer AWGSyncer

	deviceProxyRefs DeviceProxyRefChecker
	routerRefs      RouterRefChecker
	uplinkMutation  func(context.Context, string, string) (func(), error)
}

type AWGSyncer interface {
	SyncAWGOutbounds(ctx context.Context) error
}

func (s *ServiceImpl) SetAWGSyncer(sync AWGSyncer) { s.awgSyncer = sync }

// SetOpkgTunPool задаёт пул номеров OpkgTun и предикат поддержки прошивкой.
func (s *ServiceImpl) SetOpkgTunPool(pool *opkgtun.Pool, supported func() bool) {
	s.opkgPool, s.opkgTunSupported = pool, supported
}

func (s *ServiceImpl) SetDeviceProxyRefChecker(c DeviceProxyRefChecker) { s.deviceProxyRefs = c }
func (s *ServiceImpl) SetRouterRefChecker(c RouterRefChecker)           { s.routerRefs = c }

func (s *ServiceImpl) notifyAWGSyncer(ctx context.Context) {
	if s.awgSyncer == nil {
		return
	}
	if err := s.awgSyncer.SyncAWGOutbounds(ctx); err != nil {
		s.appLog.Warn("awg-sync", "", err.Error())
	}
}

// New creates a new TunnelService.
func New(
	store *storage.AWGTunnelStore,
	nwgOp *nwg.OperatorNativeWG,
	legacyOp ops.Operator,
	stateMgr state.Manager,
	wanModel *wan.Model,
	appLogger logging.AppLogger,
) *ServiceImpl {
	svc := &ServiceImpl{
		store:          store,
		state:          stateMgr,
		nwgOperator:    nwgOp,
		legacyOperator: legacyOp,
		appLog:         logging.NewScopedLogger(appLogger, logging.GroupTunnel, logging.SubLifecycle),
		wan:            wanModel,
	}
	// Присваивать только при живом операторе: nil-указатель в интерфейсе
	// даёт non-nil интерфейс, и проверка `!= nil` перестала бы работать.
	if nwgOp != nil {
		svc.nwgState = nwgOp
	}
	svc.stateCache = cache.NewKeyedStore[string, tunnel.StateInfo](
		stateCacheTTL, nil, "tunnel state", svc.fetchRawStateByID)
	return svc
}

// WANModel returns the WAN state model for direct access by API handlers.
func (s *ServiceImpl) WANModel() *wan.Model { return s.wan }

// GetResolvedISP returns the resolved ISP interface name for a running tunnel.
func (s *ServiceImpl) GetResolvedISP(tunnelID string) string {
	stored, err := s.store.Get(tunnelID)
	if err != nil {
		return ""
	}
	return stored.ActiveWAN
}

// SetOrchestrator sets the orchestrator for lifecycle delegation.
func (s *ServiceImpl) SetOrchestrator(orch *orchestrator.Orchestrator) {
	s.orch = orch
}

// SetEventBus sets the event bus for SSE publishing.
func (s *ServiceImpl) SetEventBus(bus *events.Bus) {
	s.bus = bus
	s.startStateInvalidator(bus)
}

// RunningTunnels returns the list of currently running tunnels (connectivity,
// monitoring); the sysfs traffic poller uses the cheaper TrafficIfaces.
//
// Per-tunnel GetState вызовы идут в горутинах: each ждёт NDMS RCI ~150ms,
// последовательно = O(N×150ms). Параллельные сабмиты прилетают в
// transport batcher одновременно (за <1ms) и объединяются в один HTTP
// POST с массивом запросов → O(150ms) total независимо от N.
func (s *ServiceImpl) RunningTunnels(ctx context.Context) []traffic.RunningTunnel {
	stored, err := s.store.List()
	if err != nil {
		return nil
	}
	type slot struct {
		idx int
		rt  traffic.RunningTunnel
		ok  bool
	}
	slots := make([]slot, len(stored))
	var wg sync.WaitGroup
	for i := range stored {
		t := stored[i]
		if t.Backend != "wdtt-raw" && !t.Enabled {
			continue
		}
		wg.Add(1)
		go func(i int, t storage.AWGTunnel) {
			defer wg.Done()
			si := s.rawState(ctx, &t)
			if si.State != tunnel.StateRunning {
				return
			}
			ifaceName, ndmsName, ok := trafficIfaceNames(&t)
			if !ok {
				return
			}
			slots[i] = slot{
				idx: i,
				ok:  true,
				rt: traffic.RunningTunnel{
					ID:            t.ID,
					BackendType:   s.backendLabel(&t),
					IfaceName:     ifaceName,
					NDMSName:      ndmsName,
					RxBytes:       si.RxBytes,
					TxBytes:       si.TxBytes,
					LastHandshake: si.LastHandshake,
					ConnectedAt:   si.ConnectedAt,
				},
			}
		}(i, t)
	}
	wg.Wait()
	result := make([]traffic.RunningTunnel, 0, len(stored))
	for _, s := range slots {
		if s.ok {
			result = append(result, s.rt)
		}
	}
	return result
}

// TrafficIfaces — включённые туннели (и зеркала wdtt-raw) с kernel-именем
// для sysfs-поллера трафика (traffic.IfaceLister). Без резолва состояния:
// поллер сам проверяет флаг UP интерфейса, а полный rawState на каждый тик
// (снимок NDMS, `awg show`) стоил 4–7% CPU демона в простое. Отбор и имена —
// те же, что у RunningTunnels.
func (s *ServiceImpl) TrafficIfaces() []traffic.RunningTunnel {
	stored, err := s.store.List()
	if err != nil {
		return nil
	}
	out := make([]traffic.RunningTunnel, 0, len(stored))
	for i := range stored {
		t := &stored[i]
		if t.Backend != "wdtt-raw" && !t.Enabled {
			continue
		}
		if ifaceName, _, ok := trafficIfaceNames(t); ok {
			out = append(out, traffic.RunningTunnel{ID: t.ID, IfaceName: ifaceName})
		}
	}
	return out
}

// trafficIfaceNames — kernel- и NDMS-имя интерфейса туннеля для сборщиков
// трафика; ok=false у зеркала wdtt-raw без kernel-имени.
func trafficIfaceNames(t *storage.AWGTunnel) (ifaceName, ndmsName string, ok bool) {
	switch t.Backend {
	case "nativewg":
		names := nwg.NewNWGNames(t.NWGIndex)
		return names.IfaceName, names.NDMSName, true
	case "wdtt-raw":
		ifaceName = strings.TrimSpace(t.RawKernelIface)
		return ifaceName, strings.TrimSpace(t.RawNdmsIface), ifaceName != ""
	default:
		names := tunnel.NewNames(t.ID)
		return names.IfaceName, names.NDMSName, true
	}
}

// lockTunnel acquires the per-tunnel mutex.
func (s *ServiceImpl) lockTunnel(tunnelID string) {
	mu, _ := s.tunnelMu.LoadOrStore(tunnelID, &sync.Mutex{})
	mu.(*sync.Mutex).Lock()
}

// unlockTunnel releases the per-tunnel mutex.
func (s *ServiceImpl) unlockTunnel(tunnelID string) {
	if mu, ok := s.tunnelMu.Load(tunnelID); ok {
		mu.(*sync.Mutex).Unlock()
	}
}

// === CRUD Operations ===

// storedIfaceNames resolves kernel and NDMS interface names for a stored
// tunnel. Kernel tunnels do have an NDMS name (awgN -> OpkgTunN); only OS4
// awgmN and raw clients without a live iface legitimately have none.
func storedIfaceNames(t *storage.AWGTunnel) (ifaceName, ndmsName string) {
	switch t.Backend {
	case "nativewg":
		names := nwg.NewNWGNames(t.NWGIndex)
		return names.IfaceName, names.NDMSName
	case "wdtt-raw":
		return strings.TrimSpace(t.RawKernelIface), strings.TrimSpace(t.RawNdmsIface)
	default:
		names := tunnel.NewNames(t.ID)
		return names.IfaceName, names.NDMSName
	}
}

// Get returns a tunnel with its current state.
func (s *ServiceImpl) Get(ctx context.Context, tunnelID string) (*TunnelWithStatus, error) {
	stored, err := s.store.Get(tunnelID)
	if err != nil {
		return nil, tunnel.ErrNotFound
	}

	stateInfo := s.stateForStored(ctx, stored)

	ifaceName, ndmsName := storedIfaceNames(stored)

	return &TunnelWithStatus{
		ID:            stored.ID,
		Name:          stored.Name,
		Config:        orchestrator.StoredToConfig(stored),
		State:         stateInfo.State,
		StateInfo:     stateInfo,
		Enabled:       stored.Enabled,
		AutoStart:     stored.Enabled, // AutoStart == Enabled in current design
		PingCheckOn:   stored.PingCheck != nil && stored.PingCheck.Enabled,
		DefaultRoute:  stored.DefaultRoute,
		ISPInterface:  stored.ISPInterface,
		InterfaceName: ifaceName,
		NDMSName:      ndmsName,
		Backend:       s.backendLabel(stored),
	}, nil
}

// List returns all tunnels with their current states.
//
// Per-tunnel GetState вызовы идут параллельно: каждый блокируется на
// NDMS RCI ~150ms, последовательно = O(N×150ms). Параллельные сабмиты
// объединяются transport batcher'ом в один HTTP POST → O(150ms) total
// независимо от N туннелей.
func (s *ServiceImpl) List(ctx context.Context) ([]TunnelWithStatus, error) {
	stored, err := s.store.List()
	if err != nil {
		return nil, fmt.Errorf("list tunnels: %w", err)
	}

	result := make([]TunnelWithStatus, len(stored))
	var wg sync.WaitGroup
	for i := range stored {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			t := stored[i]
			stateInfo := s.stateForStored(ctx, &t)

			ifaceName, ndmsName := storedIfaceNames(&t)
			result[i] = TunnelWithStatus{
				ID:            t.ID,
				Name:          t.Name,
				Config:        orchestrator.StoredToConfig(&t),
				State:         stateInfo.State,
				StateInfo:     stateInfo,
				Enabled:       t.Enabled,
				AutoStart:     t.Enabled,
				PingCheckOn:   t.PingCheck != nil && t.PingCheck.Enabled,
				DefaultRoute:  t.DefaultRoute,
				ISPInterface:  t.ISPInterface,
				InterfaceName: ifaceName,
				NDMSName:      ndmsName,
				Backend:       s.backendLabel(&t),
			}
		}(i)
	}
	wg.Wait()
	return result, nil
}

// Update applies the difference between oldStored and newStored to the
// running tunnel via RCI commands. Storage save is the handler's
// responsibility — this method does NOT persist anything.
//
// Per-field Sync* operations are dispatched only for fields that actually
// changed, minimising RCI traffic. Pre-condition validation rejects empty
// Address or non-positive MTU.
func (s *ServiceImpl) Update(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error {
	if oldStored == nil || newStored == nil {
		return fmt.Errorf("oldStored and newStored must not be nil")
	}
	tunnelID := newStored.ID
	if tunnelID == "" || tunnelID != oldStored.ID {
		return fmt.Errorf("tunnel id mismatch")
	}
	operation := "metadata"
	if !storage.SameUplinkTransport(oldStored, newStored) {
		operation = "transport"
	}
	release, err := s.beginUplinkMutation(ctx, tunnelID, operation)
	if err != nil {
		return err
	}
	defer release()

	s.lockTunnel(tunnelID)
	defer s.unlockTunnel(tunnelID)

	if newStored.Interface.Address == "" {
		return fmt.Errorf("address must not be empty")
	}
	if newStored.Interface.MTU <= 0 {
		return fmt.Errorf("MTU must be > 0")
	}
	// Только на переименовании: имя, заведённое до предела, не должно
	// блокировать правку остальных полей карточки.
	if oldStored.Name != newStored.Name {
		if err := tunnel.ValidateName(newStored.Name); err != nil {
			return err
		}
	}

	// Block address change in kernel mode once OpkgTun or the backend process
	// exists — NDMS/kernel cannot rename the live interface. Before first
	// start (not_created / no iface) only the .conf is updated.
	if !s.isNativeWG(newStored) && newStored.Interface.Address != oldStored.Interface.Address {
		stateInfo := s.state.GetState(ctx, tunnelID)
		if stateInfo.BackendType == "kernel" && (stateInfo.OpkgTunExists || stateInfo.ProcessRunning) {
			return fmt.Errorf("address change is not supported in kernel mode")
		}
	}

	// Regenerate kernel .conf if any conf-affecting field changed.
	confChanged := !awgInterfaceEqual(oldStored.Interface, newStored.Interface) ||
		!awgPeerEqual(oldStored.Peer, newStored.Peer)
	if confChanged && !s.isNativeWG(newStored) {
		if err := config.WriteFile(newStored); err != nil {
			return fmt.Errorf("write config: %w", err)
		}
	}

	// Состояние — до любой записи в NDMS: отказ смены пути (F658) обязан
	// случиться раньше переименования ниже, иначе описание в NDMS уехало бы
	// на новое имя, а запись осталась бы прежней.
	var stateInfo tunnel.StateInfo
	if s.isNativeWG(newStored) && s.nwgOperator != nil {
		stateInfo = s.nwgOperator.GetState(ctx, newStored)
	} else {
		stateInfo = s.state.GetState(ctx, tunnelID)
	}
	pathSwitch := nwg.UsesProxyPath(&oldStored.Interface) != nwg.UsesProxyPath(&newStored.Interface)
	if refusePathSwitch(newStored, stateInfo, pathSwitch) {
		return tunnel.ErrPathSwitchNotRunning
	}

	// Description rename — cheap, dispatch on change.
	if oldStored.Name != newStored.Name {
		s.syncDescription(ctx, "update", newStored, oldStored.Name, newStored.Name)
	}

	// Below this point we only act on the running interface. Skip if not.
	if !shouldSyncRuntime(newStored, stateInfo) {
		// Ключ, адрес, DNS и пир NativeWG живут в конфигурации интерфейса NDMS, а Start
		// их частично или вовсе не шлёт (например PrivateKey и пересоздание Peer при смене PSK) —
		// правка на остановленном или зависшем туннеле иначе осталась бы только в записи (F650).
		if s.isNativeWG(newStored) && s.nwgOperator != nil {
			if err := s.withTunnelLock(ctx, tunnelID, "update", func() error {
				return s.syncStoppedNWGUpdate(ctx, oldStored, newStored)
			}); err != nil {
				return err
			}
		}
		s.logInfo("update", tunnelID, "Tunnel updated (not running, runtime sync skipped)")
		return nil
	}

	if s.isNativeWG(newStored) && s.nwgOperator != nil {
		// Под per-tunnel замком оркестратора целиком: правка живого туннеля
		// шлёт в NDMS ключ, адрес, DNS, пира и параметры релея, а при смене
		// пути ASC↔awg_proxy — ещё Stop и Start. Всё это переплетается с
		// WAN-up по тому же туннелю, если идёт мимо замка.
		if err := s.withTunnelLock(ctx, tunnelID, "update", func() error {
			return s.applyDiffNWG(ctx, oldStored, newStored)
		}); err != nil {
			return err
		}
	} else {
		if err := s.applyDiffKernel(ctx, oldStored, newStored); err != nil {
			return err
		}
	}

	s.logInfo("update", tunnelID, "Tunnel updated")
	s.notifyAWGSyncer(ctx)
	s.invalidateState(newStored.ID)
	return nil
}

// shouldSyncRuntime — пускать ли правку в живой интерфейс. Kernel-туннель
// синхронизируется только запущенным. У NativeWG Starting и Broken — это
// conf=running без рукопожатия: интерфейс NDMS поднят, и правка обязана
// доехать целиком — частый случай как раз починка неверного ключа у туннеля,
// который не может сделать рукопожатие (решение владельца 14.10, F658). Для
// обфусцированного это же нужно релею: без ASC он висит в Starting, с ASC и
// при упавшем релее — Broken, и «Сохранить» с новым ключом обязано его
// перезапустить (Q21). Набор состояний — как у ReplaceConfig.
func shouldSyncRuntime(stored *storage.AWGTunnel, stateInfo tunnel.StateInfo) bool {
	if stateInfo.State == tunnel.StateRunning {
		return true
	}
	return (stored.Backend == "nativewg" || stored.Obfuscator != nil) &&
		(stateInfo.State == tunnel.StateStarting || stateInfo.State == tunnel.StateBroken)
}

// refusePathSwitch — правку, меняющую путь ASC ↔ awg_proxy (это Stop+Start),
// у обычного NativeWG в Starting/Broken отклонить (решение владельца 14.10,
// F658): такой туннель мог быть подвешен на WAN-down (SuspendProxy, conf
// остался running → Broken) — перезапуск обошёл бы приостановку, а
// отложенная смена разводила бы кэш оркестратора и NDMS. Остановленный идёт
// прежней веткой (ключ и пир, путь — со стартом); запущенный и
// обфусцированный перезапускаются, как прежде.
func refusePathSwitch(newStored *storage.AWGTunnel, stateInfo tunnel.StateInfo, pathSwitch bool) bool {
	return pathSwitch && newStored.Backend == "nativewg" && newStored.Obfuscator == nil &&
		(stateInfo.State == tunnel.StateStarting || stateInfo.State == tunnel.StateBroken)
}

// syncDescription ставит описание записи туннеля в NDMS = name. Инвариант
// F517: запись kernel-туннеля признаётся нашей по равенству её описания имени
// туннеля, поэтому КАЖДЫЙ путь, меняющий имя, обязан звать это. Оператор
// пишет только в НАШУ запись — по тому же правилу, проверенному с prevName
// (имя до переименования); чужую не трогает. Провал или чужая запись — Warn,
// как у переименования всегда: запись остаётся со старым описанием, и после
// ребута (живого amneziawg под ней нет) F517 откажет туннелю в старте.
func (s *ServiceImpl) syncDescription(ctx context.Context, scope string, stored *storage.AWGTunnel, prevName, name string) {
	var err error
	if s.isNativeWG(stored) && s.nwgOperator != nil {
		var iface query.Confirmed
		if iface, err = s.nwgOperator.RequireIface(ctx, stored); err == nil {
			err = s.nwgOperator.UpdateDescription(ctx, iface, name)
		}
	} else if s.legacyOperator != nil {
		err = s.legacyOperator.UpdateDescription(ctx, stored.ID, prevName, name)
		// Прошлое переименование могло не дописать описание (F535): в записи
		// NDMS тогда ещё более раннее имя — оно в stored.PrevName. Один повтор
		// с ним, иначе цепочка переименований навсегда оставит запись «чужой».
		var foreign *ops.ForeignRecordError
		if errors.As(err, &foreign) && stored.PrevName != "" && stored.PrevName != prevName {
			err = s.legacyOperator.UpdateDescription(ctx, stored.ID, stored.PrevName, name)
		}
	}
	if err != nil {
		s.logWarn(scope, stored.ID, "Failed to update description: "+err.Error())
	}
}

// SyncDescription — syncDescription для путей, меняющих имя мимо Update
// (усыновление wdttlink, переименование инстанса прокси). Такие пути пишут
// стор ДО синхронизации, и PrevName в нём уже равен prevName: повтор F535
// (запись NDMS с ещё более ранним именем) остался бы мёртвым. Поэтому раннее
// имя вызывающий снимает в мутаторе до перезаписи и передаёт earlierName.
func (s *ServiceImpl) SyncDescription(ctx context.Context, tunnelID, prevName, name, earlierName string) {
	stored, err := s.store.Get(tunnelID)
	if err != nil {
		s.logWarn("update_description", tunnelID, "Failed to update description: "+err.Error())
		return
	}
	cp := *stored
	cp.PrevName = earlierName
	s.syncDescription(ctx, "update_description", &cp, prevName, name)
}

// CaptureDescription — описание записи kernel-туннеля без проверки владения:
// взятие стороннего туннеля (Adopt) забирает его запись осознанно. Больше его
// не зовёт никто: любой другой путь переписал бы описание чужой записи, и
// F517 взял бы её как свою. Провал — Warn (после ребута F517 откажет).
func (s *ServiceImpl) CaptureDescription(ctx context.Context, tunnelID, name string) {
	if s.legacyOperator == nil {
		return
	}
	if err := s.legacyOperator.CaptureDescription(ctx, tunnelID, name); err != nil {
		s.logWarn("adopt", tunnelID, "Failed to set description: "+err.Error())
	}
}

// applyDiffKernel applies field-level diffs to a running kernel-backend
// tunnel via the legacy operator.
//
// Each Sync* failure is logged AND collected into the returned error so
// the handler can fail-closed (reject the storage save). All Sync*
// dispatches still run regardless — one field's failure does not block
// reconciliation of the others. Returns nil only if every dispatch
// succeeded.
func (s *ServiceImpl) applyDiffKernel(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error {
	ctx = query.WithActionList(ctx) // один список на SetMTU/SyncDNS/SyncAddress (F557)
	tunnelID := newStored.ID
	confPath := tunnel.NewNames(tunnelID).ConfPath
	var errs []error

	if !awgInterfaceEqual(oldStored.Interface, newStored.Interface) ||
		!awgPeerEqual(oldStored.Peer, newStored.Peer) {
		if err := s.legacyOperator.ApplyConfig(ctx, tunnelID, confPath); err != nil {
			s.logWarn("update", tunnelID, "Failed to apply config: "+err.Error())
			errs = append(errs, fmt.Errorf("apply config: %w", err))
		}
	}

	if oldStored.Interface.MTU != newStored.Interface.MTU {
		if err := s.legacyOperator.SetMTU(ctx, tunnelID, newStored.Interface.MTU); err != nil {
			s.logWarn("update", tunnelID, "Failed to apply MTU: "+err.Error())
			errs = append(errs, fmt.Errorf("set MTU: %w", err))
		}
	}

	if oldStored.Interface.DNS != newStored.Interface.DNS {
		if err := s.legacyOperator.SyncDNS(ctx, tunnelID, tunnel.ParseDNSList(newStored.Interface.DNS)); err != nil {
			s.logWarn("update", tunnelID, "Failed to sync DNS: "+err.Error())
			errs = append(errs, fmt.Errorf("sync DNS: %w", err))
		}
	}

	if oldStored.Interface.Address != newStored.Interface.Address {
		ipv4, ipv6 := orchestrator.SplitAddresses(newStored.Interface.Address)
		prefix := orchestrator.AddressPrefixOf(newStored.Interface.Address)
		if err := s.legacyOperator.SyncAddress(ctx, tunnelID, ipv4, prefix, ipv6); err != nil {
			s.logWarn("update", tunnelID, "Failed to sync address: "+err.Error())
			errs = append(errs, fmt.Errorf("sync address: %w", err))
		}
	}

	if oldStored.Peer.Endpoint != newStored.Peer.Endpoint || oldStored.ISPInterface != newStored.ISPInterface {
		_ = s.legacyOperator.CleanupEndpointRoute(ctx, tunnelID)
		resolvedWAN, resolveErr := s.resolveWAN(ctx, newStored.ISPInterface)
		if resolveErr != nil {
			s.logWarn("update", tunnelID, "Failed to resolve WAN: "+resolveErr.Error())
			errs = append(errs, fmt.Errorf("resolve WAN: %w", resolveErr))
		} else if routeDev, routeISP, devErr := orchestrator.RouteDevice(s.store, newStored.ISPInterface, resolvedWAN); devErr != nil {
			s.logWarn("update", tunnelID, "Failed to resolve WAN: "+devErr.Error())
			errs = append(errs, fmt.Errorf("resolve WAN: %w", devErr))
		} else if ip, err := s.legacyOperator.SetupEndpointRoute(ctx, tunnelID, newStored.Peer.Endpoint, routeDev, routeISP); err != nil {
			s.logWarn("update", tunnelID, "Failed to setup endpoint route: "+err.Error())
			errs = append(errs, fmt.Errorf("setup endpoint route: %w", err))
		} else {
			newStored.ResolvedEndpointIP = ip
			newStored.ActiveWAN = resolvedWAN
		}
	}

	if oldStored.DefaultRoute != newStored.DefaultRoute {
		s.logInfo("update", tunnelID, fmt.Sprintf("DefaultRoute changed to %v (apply via /api/control/toggle-default-route)", newStored.DefaultRoute))
	}

	return errors.Join(errs...)
}

// applyDiffNWG applies field-level diffs to a running NativeWG tunnel.
// See applyDiffKernel for the error-collection contract.
func (s *ServiceImpl) applyDiffNWG(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error {
	ctx = query.WithActionList(ctx) // один список на правку, включая SyncKmodSlot и Stop/Start (F557)
	tunnelID := newStored.ID
	var errs []error

	// Правка через границу 2.0↔3.x меняет сам путь туннеля: ASC прошивки или
	// awg_proxy. Посинхронно этот переход не применяется — половина параметров
	// осталась бы у прошивки, половина у kmod, обе обфускации легли бы друг на
	// друга, и туннель выглядел бы живым, не пропуская ни пакета. Только
	// полный перезапуск: Stop снимает слот и параметры прежнего пути, Start
	// поднимает по новому.
	if nwg.UsesProxyPath(&oldStored.Interface) != nwg.UsesProxyPath(&newStored.Interface) {
		s.logInfo("update", tunnelID, "путь туннеля меняется (ASC ↔ awg_proxy) — перезапуск")
		if err := s.nwgOperator.Stop(ctx, oldStored); err != nil {
			s.logWarn("update", tunnelID, "Failed to stop on path switch: "+err.Error())
			return fmt.Errorf("stop on path switch: %w", err)
		}
		// Start применяет адрес, DNS, ASC и endpoint, но не приватный ключ и
		// не поля пира: правка, сменившая их вместе с путём, иначе осталась бы
		// только в записи (F650). Досылаем ПОСЛЕ Stop: до него при переходе
		// proxy → ASC настоящий endpoint встал бы на ещё живой proxy-путь, и
		// рукопожатия ушли бы без обфускации. Отказ (резолв при смене ключа
		// пира — до любой отправки, см. syncKeyAndPeer) возвращает туннель на
		// прежнюю запись: handler fail-closed её и не сменит.
		if err := s.syncKeyAndPeer(ctx, oldStored, newStored); err != nil {
			if sErr := s.nwgOperator.Start(ctx, oldStored); sErr != nil {
				s.logWarn("update", tunnelID, "Failed to restore tunnel after key/peer sync failure: "+sErr.Error())
				return errors.Join(err, fmt.Errorf("restore after failed sync: %w", sErr))
			}
			return err
		}
		if !obfuscator.Equal(oldStored.Obfuscator, newStored.Obfuscator) {
			ip, err := s.nwgOperator.SyncObfuscator(ctx, newStored)
			if ip != "" {
				newStored.ResolvedEndpointIP = ip
				s.persistObfuscatorTargetIP(tunnelID, ip)
			}
			if err != nil {
				s.logWarn("update", tunnelID, "Failed to sync obfuscator on path switch: "+err.Error())
				return fmt.Errorf("sync obfuscator on path switch: %w", err)
			}
		}
		if err := s.nwgOperator.Start(ctx, newStored); err != nil {
			s.logWarn("update", tunnelID, "Failed to start on path switch: "+err.Error())
			return fmt.Errorf("start on path switch: %w", err)
		}
		return nil
	}

	// Интерфейс подтверждается один раз на правку и только если в NDMS есть
	// что слать. Снят — явная ошибка: handler fail-closed не сохранит
	// карточку, а команды по нему создали бы его заново (F546).
	// Каждая Sync-ветка ниже гейтится своим флагом, а флаги — вместе с
	// подтверждением: ветка без флага здесь не получила бы Confirmed.
	keyChanged := oldStored.Interface.PrivateKey != newStored.Interface.PrivateKey
	addrChanged := oldStored.Interface.Address != newStored.Interface.Address ||
		oldStored.Interface.MTU != newStored.Interface.MTU
	dnsChanged := oldStored.Interface.DNS != newStored.Interface.DNS
	peerChanged := !awgPeerEqual(oldStored.Peer, newStored.Peer)
	ascChanged := !awgParamsEqual(oldStored.Interface, newStored.Interface)
	var iface query.Confirmed
	if keyChanged || addrChanged || dnsChanged || peerChanged || ascChanged {
		var err error
		if iface, err = s.nwgOperator.RequireIface(ctx, newStored); err != nil {
			s.logWarn("update", tunnelID, "NDMS sync: "+err.Error())
			return err
		}
	}

	if keyChanged {
		if err := s.nwgOperator.SyncPrivateKey(ctx, iface, newStored); err != nil {
			s.logWarn("update", tunnelID, "Failed to sync NWG private-key: "+err.Error())
			errs = append(errs, fmt.Errorf("sync private-key: %w", err))
		}
	}

	if addrChanged {
		if err := s.nwgOperator.SyncAddressMTU(ctx, iface, newStored); err != nil {
			s.logWarn("update", tunnelID, "Failed to sync NWG address/MTU: "+err.Error())
			errs = append(errs, fmt.Errorf("sync address/MTU: %w", err))
		}
	}

	if dnsChanged {
		oldList := tunnel.ParseDNSList(oldStored.Interface.DNS)
		newList := tunnel.ParseDNSList(newStored.Interface.DNS)
		if err := s.nwgOperator.SyncDNS(ctx, iface, oldList, newList); err != nil {
			s.logWarn("update", tunnelID, "Failed to sync NWG DNS: "+err.Error())
			errs = append(errs, fmt.Errorf("sync DNS: %w", err))
		}
	}

	if peerChanged {
		forceReplace := oldStored.Peer.PresharedKey != newStored.Peer.PresharedKey
		if err := s.nwgOperator.SyncPeerReplace(ctx, iface, newStored, oldStored.Peer.PublicKey, forceReplace); err != nil {
			s.logWarn("update", tunnelID, "Failed to sync NWG peer: "+err.Error())
			errs = append(errs, fmt.Errorf("sync peer: %w", err))
		}
	}

	if ascChanged {
		if err := s.nwgOperator.SyncAWGParams(ctx, iface, newStored); err != nil {
			// AWG params may need restart on some firmware — log Warn but
			// don't fail the entire Update; user gets the rest of the diff
			// applied and a restart hint.
			s.logWarn("update", tunnelID, "Failed to sync NWG AWG params (restart may be required): "+err.Error())
		}
	}

	if !obfuscator.Equal(oldStored.Obfuscator, newStored.Obfuscator) {
		ip, err := s.nwgOperator.SyncObfuscator(ctx, newStored)
		if ip != "" {
			// Handler после svc.Update fail-closed: на ошибке до store.Update
			// он не доходит (tunnels_crud.go:513) — а host-route до нового
			// адреса УЖЕ переставлен, и без записи после рестарта демона снять
			// его будет не по чему. Поэтому пишем сами, узкой транзакцией;
			// присваивание в newStored остаётся для handler-пути успеха
			// (tunnels_crud.go:525-527).
			newStored.ResolvedEndpointIP = ip
			s.persistObfuscatorTargetIP(tunnelID, ip)
		}
		if err != nil {
			s.logWarn("update", tunnelID, "Failed to sync obfuscator: "+err.Error())
			errs = append(errs, fmt.Errorf("sync obfuscator: %w", err))
		}
	}

	// Rebuild the kmod proxy slot when fields that shape it change. Without
	// this, the slot keeps pre-Update keys/obfuscation silently, and the
	// next daemon-restart's RestoreTunnel adopts the stale slot — handshake
	// fails forever with no log line beyond "adopt-tunnel". SyncKmodSlot
	// is a no-op on ASC-native firmware (no kmod slot exists).
	//
	// У обфусцированного туннеля kmod-слота нет по построению: пир смотрит на
	// loopback, и слот увёл бы WG в awg_proxy мимо релея.
	//
	// Пересобирается только существующий слот: его нет — туннель подвешен
	// на WAN-down (SuspendProxy снял слот, conf остался running → Broken) или
	// не поднят, и слот строит Start. Иначе «Сохранить» у Starting/Broken
	// (F658) обходило бы приостановку, а без связи падало бы на резолве.
	if newStored.Obfuscator == nil && s.nwgOperator.HasKmodSlot(newStored.ID) {
		if kmodShapingChanged(oldStored, newStored) {
			if err := s.nwgOperator.SyncKmodSlot(ctx, newStored); err != nil {
				s.logWarn("update", tunnelID, "Failed to sync kmod slot: "+err.Error())
				errs = append(errs, fmt.Errorf("sync kmod slot: %w", err))
			}
		}
	}

	if oldStored.ISPInterface != newStored.ISPInterface {
		s.logInfo("update", tunnelID, "ISPInterface changed; restart tunnel to apply route changes")
	}

	if oldStored.DefaultRoute != newStored.DefaultRoute {
		s.logInfo("update", tunnelID, fmt.Sprintf("DefaultRoute changed to %v (apply via NDMS toggle)", newStored.DefaultRoute))
	}

	return errors.Join(errs...)
}

// syncKeyAndPeer — приватный ключ и пир NativeWG, если правка их меняет.
// Start ни ключа, ни пира не шлёт (F650), поэтому досылаются они там, где
// посинхронной правки нет: на остановленном туннеле и на смене пути
// (ASC ↔ awg_proxy, Stop+Start). Интерфейса в NDMS нет — слать некуда и не
// нужно: правка остановленного туннеля не должна от этого отказывать.
func (s *ServiceImpl) syncKeyAndPeer(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error {
	keyChanged := oldStored.Interface.PrivateKey != newStored.Interface.PrivateKey
	peerChanged := !awgPeerEqual(oldStored.Peer, newStored.Peer)
	if !keyChanged && !peerChanged {
		return nil
	}
	iface, err := s.nwgOperator.RequireIface(ctx, newStored)
	if errors.Is(err, tunnel.ErrInterfaceGone) {
		s.logInfo("update", newStored.ID, "NDMS sync of key/peer skipped: interface absent")
		return nil
	}
	if err != nil {
		s.logWarn("update", newStored.ID, "NDMS sync of key/peer: "+err.Error())
		return err
	}
	// Пир первым: его ожидаемый отказ (резолв при смене ключа пира) случается
	// до любой отправки, и тогда приватный ключ тоже не уходит — роутер и
	// запись не расходятся. Сбой самого RCI-батча после этого может оставить
	// частичное состояние, как и в посинхронной правке.
	if peerChanged {
		forceReplace := oldStored.Peer.PresharedKey != newStored.Peer.PresharedKey
		if err := s.nwgOperator.SyncPeerReplace(ctx, iface, newStored, oldStored.Peer.PublicKey, forceReplace); err != nil {
			s.logWarn("update", newStored.ID, "Failed to sync NWG peer: "+err.Error())
			return fmt.Errorf("sync peer: %w", err)
		}
	}
	if keyChanged {
		if err := s.nwgOperator.SyncPrivateKey(ctx, iface, newStored); err != nil {
			s.logWarn("update", newStored.ID, "Failed to sync NWG private-key: "+err.Error())
			return fmt.Errorf("sync private-key: %w", err)
		}
	}
	return nil
}

func (s *ServiceImpl) syncStoppedNWGUpdate(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error {
	keyChanged := oldStored.Interface.PrivateKey != newStored.Interface.PrivateKey
	addrChanged := oldStored.Interface.Address != newStored.Interface.Address || oldStored.Interface.MTU != newStored.Interface.MTU
	dnsChanged := oldStored.Interface.DNS != newStored.Interface.DNS
	peerChanged := !awgPeerEqual(oldStored.Peer, newStored.Peer)
	if !keyChanged && !addrChanged && !dnsChanged && !peerChanged {
		return nil
	}
	iface, err := s.nwgOperator.RequireIface(ctx, newStored)
	if errors.Is(err, tunnel.ErrInterfaceGone) {
		s.logInfo("update", newStored.ID, "NDMS sync skipped: interface absent")
		return nil
	}
	if err != nil {
		s.logWarn("update", newStored.ID, "NDMS sync: "+err.Error())
		return err
	}
	if peerChanged {
		forceReplace := oldStored.Peer.PresharedKey != newStored.Peer.PresharedKey
		if err := s.nwgOperator.SyncPeerReplace(ctx, iface, newStored, oldStored.Peer.PublicKey, forceReplace); err != nil {
			s.logWarn("update", newStored.ID, "Failed to sync NWG peer: "+err.Error())
			return fmt.Errorf("sync peer: %w", err)
		}
	}
	if dnsChanged {
		if err := s.nwgOperator.SyncDNS(ctx, iface, tunnel.ParseDNSList(oldStored.Interface.DNS), tunnel.ParseDNSList(newStored.Interface.DNS)); err != nil {
			s.logWarn("update", newStored.ID, "Failed to sync NWG DNS: "+err.Error())
			return fmt.Errorf("sync DNS: %w", err)
		}
	}
	if keyChanged {
		if err := s.nwgOperator.SyncPrivateKey(ctx, iface, newStored); err != nil {
			s.logWarn("update", newStored.ID, "Failed to sync NWG private-key: "+err.Error())
			return fmt.Errorf("sync private-key: %w", err)
		}
	}
	if addrChanged {
		if err := s.nwgOperator.SyncAddressMTU(ctx, iface, newStored); err != nil {
			s.logWarn("update", newStored.ID, "Failed to sync NWG address/MTU: "+err.Error())
			return fmt.Errorf("sync address/MTU: %w", err)
		}
	}
	return nil
}

// awgInterfaceEqual returns true when two AWGInterface structs are
// identical. Used to skip redundant config regeneration.
func awgInterfaceEqual(a, b storage.AWGInterface) bool {
	return a == b
}

// awgPeerEqual returns true when two AWGPeer structs hold the same data.
// AllowedIPs is treated as a set (order-independent) — WireGuard itself
// has no semantic ordering for allowed-ips, so [0.0.0.0/0, ::/0] and
// [::/0, 0.0.0.0/0] are the same peer config.
func awgPeerEqual(a, b storage.AWGPeer) bool {
	if a.PublicKey != b.PublicKey ||
		a.PresharedKey != b.PresharedKey ||
		a.Endpoint != b.Endpoint ||
		a.PersistentKeepalive != b.PersistentKeepalive {
		return false
	}
	if len(a.AllowedIPs) != len(b.AllowedIPs) {
		return false
	}
	if len(a.AllowedIPs) == 0 {
		return true
	}
	aSorted := append([]string(nil), a.AllowedIPs...)
	bSorted := append([]string(nil), b.AllowedIPs...)
	sort.Strings(aSorted)
	sort.Strings(bSorted)
	for i := range aSorted {
		if aSorted[i] != bSorted[i] {
			return false
		}
	}
	return true
}

// awgParamsEqual reports whether AmneziaWG obfuscation parameters are
// identical between two interfaces. Comparison is delegated to the
// embedded AWGObfuscation value type — `==` automatically picks up
// new obfuscation fields without manual enumeration.
func awgParamsEqual(a, b storage.AWGInterface) bool {
	return a.AWGObfuscation == b.AWGObfuscation
}

// kmodShapingChanged reports whether any field that shapes the awg_proxy.ko
// slot differs between the old and new stored configs: PrivateKey,
// Peer.PublicKey, Peer.Endpoint, and obfuscation parameters. When true,
// applyDiffNWG must rebuild the slot — otherwise it keeps pre-Update
// values silently and the next daemon-restart's RestoreTunnel adopts the
// stale slot. PresharedKey is NOT included: it's WG-side only, the kmod
// proxy does not see it.
func kmodShapingChanged(old, neu *storage.AWGTunnel) bool {
	return old.Interface.PrivateKey != neu.Interface.PrivateKey ||
		old.Peer.PublicKey != neu.Peer.PublicKey ||
		old.Peer.Endpoint != neu.Peer.Endpoint ||
		old.Interface.AWGObfuscation != neu.Interface.AWGObfuscation
}

// SetEnabled changes the enabled/autostart state of a tunnel.
func (s *ServiceImpl) SetEnabled(ctx context.Context, tunnelID string, enabled bool) error {
	release, guardErr := s.beginUplinkMutation(ctx, tunnelID, "lifecycle")
	if guardErr != nil {
		return guardErr
	}
	defer release()
	s.lockTunnel(tunnelID)
	defer s.unlockTunnel(tunnelID)

	if err := s.store.Update(tunnelID, func(t *storage.AWGTunnel) error {
		t.Enabled = enabled
		return nil
	}); err != nil {
		if errors.Is(err, storage.ErrNotFound) {
			return tunnel.ErrNotFound
		}
		return fmt.Errorf("save tunnel: %w", err)
	}

	s.logInfo("set-enabled", tunnelID, fmt.Sprintf("Enabled set to %v", enabled))
	s.invalidateState(tunnelID)
	// Кэш оркестратора решает по Enabled на WAN-up/WAN-down/reconnect:
	// без обновления выключенный автостарт поднимался бы на ближайшем WAN-up,
	// а включённый — не поднимался (F668).
	if s.orch != nil {
		s.orch.RefreshTunnelState(tunnelID)
	}
	return nil
}

// SetDefaultRoute changes the default route setting.
// If tunnel is running, immediately applies route changes.
func (s *ServiceImpl) SetDefaultRoute(ctx context.Context, tunnelID string, enabled bool) error {
	release, guardErr := s.beginUplinkMutation(ctx, tunnelID, "metadata")
	if guardErr != nil {
		return guardErr
	}
	defer release()
	s.lockTunnel(tunnelID)
	defer s.unlockTunnel(tunnelID)

	stored, err := s.store.Get(tunnelID)
	if err != nil {
		return tunnel.ErrNotFound
	}
	// Зеркальная запись raw-выхода: её маршрутами распоряжается прокси-рантайм.
	// Отказ здесь — не косметика: NewNames считает NDMS-имя из идентификатора,
	// а у "wdttraw-*" цифр нет, и фолбэк даёт OpkgTun0 — ЧУЖОЙ интерфейс.
	// Дальше по коду это ушло бы в legacyOperator.SetDefaultRoute и увело
	// маршрут по умолчанию на посторонний объект роутера.
	if stored.Backend == "wdtt-raw" {
		return fmt.Errorf("маршрутом raw-выхода распоряжается инстанс WDTT — меняйте в его настройках")
	}

	oldValue := stored.DefaultRoute

	if err := s.store.Update(tunnelID, func(t *storage.AWGTunnel) error {
		t.DefaultRoute = enabled
		t.DefaultRouteSet = true
		return nil
	}); err != nil {
		if errors.Is(err, storage.ErrNotFound) {
			return tunnel.ErrNotFound
		}
		return fmt.Errorf("save tunnel: %w", err)
	}

	// If tunnel is running and value changed, apply default route changes.
	// NativeWG: NDMS manages routes natively, no action needed here.
	// Kernel: endpoint route is always present (set up in Start), only default route toggles.
	if !s.isNativeWG(stored) {
		stateInfo := s.state.GetState(ctx, tunnelID)
		if stateInfo.State == tunnel.StateRunning && oldValue != enabled {
			if enabled {
				if err := s.legacyOperator.SetDefaultRoute(ctx, tunnelID); err != nil {
					s.logWarn("set-default-route", tunnelID, "Failed to set default route: "+err.Error())
				}
			} else {
				if err := s.legacyOperator.RemoveDefaultRoute(ctx, tunnelID); err != nil {
					s.logWarn("set-default-route", tunnelID, "Failed to remove default route: "+err.Error())
				}
			}
		}
	}

	s.logInfo("set-default-route", tunnelID, fmt.Sprintf("DefaultRoute set to %v", enabled))
	return nil
}

// Import parses a WireGuard .conf file and creates a tunnel.
func (s *ServiceImpl) Import(ctx context.Context, confContent, name, backend string, link ImportLink) (*TunnelWithStatus, error) {
	// Секция [instance] — не WireGuard: parsePeerField принял бы её ключи за
	// поля пира. Параметры релея приезжают отдельно, в link.Obfuscator.
	confContent = obfuscator.StripInstance(confContent)

	// Parse config
	parsed, err := config.Parse(confContent)
	if err != nil {
		return nil, fmt.Errorf("%w: %w", tunnel.ErrParseConf, err)
	}

	// Тот же гейт, что и на create/update: чужой .conf с битым
	// HeaderProtectionKey или коротким S1-S4 иначе доедет до ядра и туннель
	// встанет с выключенной header protection — молча.
	if err := config.ValidateObfuscation(&parsed.Interface.AWGObfuscation); err != nil {
		return nil, err
	}

	// Set name
	if name != "" {
		parsed.Name = name
	}
	if parsed.Name == "" {
		parsed.Name = "Imported Tunnel"
	}
	if err := tunnel.ValidateName(parsed.Name); err != nil {
		return nil, err
	}

	// Determine backend
	if backend == "" {
		backend = "kernel" // default for backwards compat
	}
	parsed.Backend = backend

	// Связь — ДО обеих веток создания: она обязана лечь в запись тем же
	// Create, что и сам туннель. Дописанная вторым шагом, она оставляла окно
	// «туннель есть, связи нет», а такой туннель для уборки связанных
	// невидим.
	parsed.WdttClientID = strings.TrimSpace(link.WdttClientID)
	parsed.FreeTurnClientID = strings.TrimSpace(link.FreeTurnClientID)

	if link.Obfuscator != nil {
		// Ручной ClusterM принимает любой .conf, а AWG-параметры легли бы
		// ASC-обфускацией поверх обфускации релея — правка туннеля это уже
		// отвергает (applyTunnelUpdate), импорт был несимметричен (F119 5.7).
		if link.Obfuscator.Flavor == storage.ObfuscatorFlavorClusterM && config.IsAWGObfuscated(&parsed.Interface) {
			return nil, fmt.Errorf("параметры AWG несовместимы с обфускатором ClusterM: уберите Jc/Jmin/Jmax/S1–S4/H1–H4/I1–I5 из .conf")
		}
		// Выбор порта и запись — под одним importIDMu: иначе два параллельных
		// импорта видят один свободный порт по стору и оба его занимают (F119 4.1).
		s.importIDMu.Lock()
		defer s.importIDMu.Unlock()
		if err := prepareObfuscatorImport(parsed, link.Obfuscator, s.obfuscatorPortTaken); err != nil {
			return nil, err
		}
		return s.importNativeWGLocked(ctx, parsed)
	}

	if backend == "nativewg" {
		return s.importNativeWG(ctx, parsed)
	}

	// Kernel path.
	s.importIDMu.Lock()
	tunnelID, res, err := s.kernelID(ctx, parsed.Name)
	if err != nil {
		s.importIDMu.Unlock()
		return nil, fmt.Errorf("generate ID: %w", err)
	}
	// Резервация держит номер до записи: без неё между выбором и Create
	// соседняя подсистема успевает увести его (#891). Close на ЛЮБОМ исходе —
	// после записи номер держит уже сама запись.
	defer res.Close()
	parsed.ID = tunnelID
	parsed.Type = "awg"
	parsed.CreatedAt = time.Now().UTC().Format(time.RFC3339)
	parsed.Enabled = false

	err = s.store.Create(parsed)
	s.importIDMu.Unlock()
	if err != nil {
		return nil, fmt.Errorf("save tunnel: %w", err)
	}
	if err := config.WriteFile(parsed); err != nil {
		_ = s.store.Delete(tunnelID)
		return nil, fmt.Errorf("write config: %w", err)
	}

	s.logInfo("import", tunnelID, "Tunnel imported: "+parsed.Name)
	// Legacy tunnel:created publish removed (Task 14 sweep); import
	// handler emits resource:invalidated via publishTunnelList.
	return s.Get(ctx, tunnelID)
}

// prepareObfuscatorImport — обфусцированный туннель: валидация, loopback-порт
// из пула, Peer.Endpoint = 127.0.0.1:<port>, бэкенд принудительно nativewg (Q10).
// Чистая функция: сервисный harness без nwg-оператора её не поднимет, поэтому
// она и тестируется отдельно.
func prepareObfuscatorImport(parsed *storage.AWGTunnel, o *storage.Obfuscator, taken func(int) bool) error {
	if err := obfuscator.Validate(o); err != nil {
		return err
	}
	port, err := obfuscator.PickLocalPort(taken)
	if err != nil {
		return err
	}
	cp := *o
	cp.LocalPort = port
	parsed.Obfuscator = &cp
	parsed.Peer.Endpoint = fmt.Sprintf("127.0.0.1:%d", port)
	parsed.ResolvedEndpointIP = ""
	parsed.Backend = "nativewg"
	return nil
}

// withTunnelLock выполняет fn под per-tunnel замком оркестратора. Замка может
// не быть (тесты сервиса) — тогда работаем как раньше.
func (s *ServiceImpl) withTunnelLock(ctx context.Context, tunnelID, owner string, fn func() error) error {
	if s.orch == nil {
		return fn()
	}
	return s.orch.WithTunnelLock(ctx, tunnelID, owner, fn)
}

// PersistObfuscatorTargetIP экспортирован для endpoint-стража (nwg): у
// оператора нет стора, а адрес target'а обязан пережить рестарт демона.
func (s *ServiceImpl) PersistObfuscatorTargetIP(tunnelID, ip string) {
	s.persistObfuscatorTargetIP(tunnelID, ip)
}

// persistObfuscatorTargetIP кладёт в запись адрес, под которым стоит host-route
// до target'а релея. Транзакция узкая: единственное поле, ErrNoChange на
// совпадении — файл не трогается. Отказ записи только логируется: маршрут уже
// стоит, и валить из-за него правку туннеля нечестно.
func (s *ServiceImpl) persistObfuscatorTargetIP(tunnelID, ip string) {
	if ip == "" {
		return
	}
	if err := s.store.Update(tunnelID, func(t *storage.AWGTunnel) error {
		if t.ResolvedEndpointIP == ip {
			return storage.ErrNoChange
		}
		t.ResolvedEndpointIP = ip
		return nil
	}); err != nil {
		s.logWarn("obfuscator", tunnelID, "Failed to save target IP: "+err.Error())
	}
}

// obfuscatorPortTaken — порт занят другим туннелем (снимок стора; окончательно
// занятость проверяет bind-проба в PickLocalPort).
func (s *ServiceImpl) obfuscatorPortTaken(port int) bool {
	list, err := s.store.List()
	if err != nil {
		return false
	}
	for _, t := range list {
		if t.Obfuscator != nil && t.Obfuscator.LocalPort == port {
			return true
		}
	}
	return false
}

// kernelID — идентификатор kernel-туннеля и резервация его номера.
//
// На OS 4.x интерфейсов OpkgTun нет вовсе: номер там ничей, идентификатор
// awgm<N> выдаёт хранилище, а резервация возвращается nil — Close на ней
// безопасен, поэтому вызывающему развилка не нужна.
//
// На OS 5.x номер выдаёт общий пул. Занятые ИДЕНТИФИКАТОРЫ уходят туда
// отдельным вето: awg<N> — ключ хранилища, и легаси NativeWG на awg12 занимает
// его, не занимая номера OpkgTun12 (#891). Выдать такой номер значит получить
// ErrAlreadyExists на записи.
func (s *ServiceImpl) kernelID(ctx context.Context, name string) (string, *opkgtun.Reservation, error) {
	if s.opkgTunSupported == nil || s.opkgPool == nil {
		return "", nil, fmt.Errorf("пул номеров OpkgTun не подключён")
	}
	if !s.opkgTunSupported() {
		id, err := s.store.NextAvailableOS4ID()
		return id, nil, err
	}
	// Прощающее чтение — ради карантина: битый JSON не чинится ожиданием, и
	// строгое перечисление отказывало бы на нём вечно, запирая выдачу номеров.
	// List() выводит повреждённую запись из обращения переименованием и
	// сообщает об этом пользователю, а его же вывод — уже вычищенный список
	// для вето. Второе, строгое, чтение здесь было бы третьим обходом каталога
	// за одну выдачу и не давало бы ничего: класс «временно нечитаемый файл»
	// закрывает поставщик занятости (fail-closed), а столкновение
	// идентификаторов — сам Create.
	tunnels, err := s.store.List()
	if err != nil {
		return "", nil, fmt.Errorf("перечислить туннели: %w", err)
	}
	res, err := s.opkgPool.Reserve(ctx,
		opkgtun.Want(opkgtun.TunnelHolder("", name)).Excluding(identifierHolders(tunnels)))
	if err != nil {
		return "", nil, err
	}
	if c := res.Conflicts(); len(c) > 0 {
		s.logWarn("import", "", "спорные номера OpkgTun: "+c.String())
	}
	return "awg" + strconv.Itoa(res.Numbers()[0]), res, nil
}

// identifierHolders — номера, чьи ИДЕНТИФИКАТОРЫ awg<N> уже заняты. Это другое
// множество, чем занятость: nativewg номер OpkgTun не занимает, но ключ
// хранилища держит, и наоборот — прокси держит номер, не занимая ключа.
func identifierHolders(tunnels []storage.AWGTunnel) opkgtun.Taken {
	out := make(opkgtun.Taken, len(tunnels))
	for _, t := range tunnels {
		num, ok := storage.AWGIdentifierNum(t.ID)
		if !ok {
			continue
		}
		if t.Backend == "nativewg" {
			out[num] = opkgtun.SystemTunnelHolder(t.ID, t.Name)
			continue
		}
		out[num] = opkgtun.TunnelHolder(t.ID, t.Name)
	}
	return out
}

// importNativeWG creates a tunnel using the NativeWG backend.
func (s *ServiceImpl) importNativeWG(ctx context.Context, parsed *storage.AWGTunnel) (*TunnelWithStatus, error) {
	s.importIDMu.Lock()
	defer s.importIDMu.Unlock()
	return s.importNativeWGLocked(ctx, parsed)
}

// importNativeWGLocked — importNativeWG под уже взятым importIDMu.
func (s *ServiceImpl) importNativeWGLocked(ctx context.Context, parsed *storage.AWGTunnel) (*TunnelWithStatus, error) {
	if s.nwgOperator == nil {
		return nil, fmt.Errorf("NativeWG backend not available")
	}

	// Generate tunnel ID. Диапазон NativeWG начинается ВЫШЕ потолка OpkgTun
	// этой архитектуры, поэтому с выдачей kernel-туннелей он не пересекается
	// вовсе (storage.nwgFloor). Пересечение было бы гонкой, а не просто
	// чересполосицей: номер kernel'а выдаёт пул, и открытую резервацию этот
	// перебор не видит — проигравший получил бы «tunnel already exists» без
	// ретрая (F317). importIDMu держит вызывающий.
	tunnelID, err := s.store.NextAvailableID("nativewg")
	if err != nil {
		return nil, fmt.Errorf("generate ID: %w", err)
	}
	parsed.ID = tunnelID
	parsed.Type = "awg"
	parsed.CreatedAt = time.Now().UTC().Format(time.RFC3339)
	parsed.Enabled = false
	parsed.Backend = "nativewg"

	// Create NDMS WireGuard interface via NativeWG operator
	index, err := s.nwgOperator.Create(ctx, parsed)
	if err != nil {
		return nil, fmt.Errorf("create NativeWG interface: %w", err)
	}
	parsed.NWGIndex = index

	// Save to storage
	if err := s.store.Create(parsed); err != nil {
		_ = s.nwgOperator.Delete(ctx, parsed)
		return nil, fmt.Errorf("save tunnel: %w", err)
	}

	s.logInfo("import", tunnelID, "NativeWG tunnel imported: "+parsed.Name)
	// Legacy tunnel:created publish removed (Task 14 sweep); import
	// handler emits resource:invalidated via publishTunnelList.
	return s.Get(ctx, tunnelID)
}

// ReplaceConfig replaces a tunnel's Interface and Peer from a parsed .conf,
// preserving identity, routing, monitoring, and all other metadata.
func (s *ServiceImpl) ReplaceConfig(ctx context.Context, tunnelID, confContent, newName string) error {
	release, guardErr := s.beginUplinkMutation(ctx, tunnelID, "transport")
	if guardErr != nil {
		return guardErr
	}
	defer release()
	s.lockTunnel(tunnelID)
	defer s.unlockTunnel(tunnelID)
	ctx = query.WithActionList(ctx) // один список на замену: RequireIface, Stop, Start (F557)

	stored, err := s.store.Get(tunnelID)
	if err != nil {
		return tunnel.ErrNotFound
	}
	// Имя до замены: ниже stored.Name перезаписывается. Предел и описание
	// записи — только если имя действительно меняют (как в Update).
	prevName := stored.Name
	renamed := newName != "" && newName != prevName
	if renamed {
		if err := tunnel.ValidateName(newName); err != nil {
			return err
		}
	}

	// Секция [instance] читается ДО Strip: дальше config.Parse видит чистый
	// .conf, а её ключи не уезжают в поля пира.
	var inst *storage.Obfuscator
	var instPresent bool
	if stored.Obfuscator != nil {
		var err error
		if inst, _, instPresent, err = obfuscator.ParseInstance(confContent); err != nil {
			return fmt.Errorf("%w: %w", tunnel.ErrParseConf, err)
		}
	}
	confContent = obfuscator.StripInstance(confContent)

	parsed, err := config.Parse(confContent)
	if err != nil {
		return fmt.Errorf("%w: %w", tunnel.ErrParseConf, err)
	}
	// Тот же гейт, что у импорта, create и update: модуль такой конфиг всё
	// равно отвергнет на setconf, отказать здесь — честнее.
	if err := config.ValidateObfuscation(&parsed.Interface.AWGObfuscation); err != nil {
		return fmt.Errorf("%w: %w", tunnel.ErrValidateConf, err)
	}

	// Обфусцированный туннель: endpoint остаётся loopback, [instance] из
	// нового файла обновляет пользовательские поля (Flavor/LocalPort — прежние).
	if stored.Obfuscator != nil {
		parsed.Peer.Endpoint = stored.Peer.Endpoint
		o := *stored.Obfuscator
		if instPresent {
			o.Target, o.Key, o.Masking, o.MaxDummy, o.IdleTimeout, o.ObfuscateBytes =
				inst.Target, inst.Key, inst.Masking, inst.MaxDummy, inst.IdleTimeout, inst.ObfuscateBytes
			if err := obfuscator.Validate(&o); err != nil {
				return err
			}
		}
		parsed.Obfuscator = &o
	}

	wasNativeRunning := false
	wasKernelRunning := false
	switch {
	case s.nwgOperator != nil && s.isNativeWG(stored):
		stateInfo := s.nwgOperator.GetState(ctx, stored)
		wasNativeRunning = stateInfo.State == tunnel.StateRunning ||
			stateInfo.State == tunnel.StateStarting ||
			// A stalled ASC tunnel is Broken now (#702), and replacing the
			// .conf is exactly how it gets fixed — restart it too.
			stateInfo.State == tunnel.StateBroken
	case s.legacyOperator != nil:
		stateInfo := s.state.GetState(ctx, tunnelID)
		wasKernelRunning = stateInfo.State == tunnel.StateRunning || stateInfo.State == tunnel.StateStarting
	}

	// Capture the old peer's public key BEFORE overwriting Interface/Peer.
	// SyncPeer needs it to remove the orphan peer entry from NDMS when the
	// new conf carries a different PublicKey — without this the interface
	// ends up with both old and new peers (NDMS indexes by key).
	oldPublicKey := stored.Peer.PublicKey
	oldPresharedKey := stored.Peer.PresharedKey

	// Capture old DNS/Obfuscator before overwriting stored fields: both Stop (running)
	// and non-running DNS sync need oldDNS so previous DNS servers are cleared from NDMS.
	oldDNS := stored.Interface.DNS
	oldObf := stored.Obfuscator

	// Replace Interface + Peer entirely
	stored.Interface = parsed.Interface
	stored.Peer = parsed.Peer
	stored.Obfuscator = parsed.Obfuscator

	// Optionally update name
	if newName != "" {
		stored.Name = newName
	}

	// Clear runtime state (will be re-populated on next start). У
	// обфусцированного туннеля ResolvedEndpointIP — адрес target'а релея, а не
	// пира (пир на loopback): обнулить его здесь значит потерять адрес, по
	// которому снимается прежний host-route. Его переставит SyncObfuscator ниже.
	if stored.Obfuscator == nil {
		stored.ResolvedEndpointIP = ""
	}
	stored.ActiveWAN = ""
	stored.StartedAt = ""

	// Доказательство интерфейса nativewg — ДО сохранения записи (F546): список
	// не прочитан — отказ, запись прежняя и в NDMS не уходит ничего; иначе
	// замена молча разошлась бы с роутером под видом успеха. Интерфейс снят —
	// запись сохраняется, синхронизация ниже пропускается (как и было).
	var iface query.Confirmed
	var nwgIfaceErr error
	if s.nwgOperator != nil && s.isNativeWG(stored) {
		iface, nwgIfaceErr = s.nwgOperator.RequireIface(ctx, stored)
		if nwgIfaceErr != nil && !errors.Is(nwgIfaceErr, tunnel.ErrInterfaceGone) {
			return fmt.Errorf("ndms: %w", nwgIfaceErr)
		}
	}

	// Save to storage. Мутатор присваивает уже вычисленные выше поля свежей
	// записи под локом — сброс runtime-полей здесь осознанная часть замены
	// конфига, а не затирание чужой параллельной правки.
	if err := s.store.Update(tunnelID, func(t *storage.AWGTunnel) error {
		t.Interface = stored.Interface
		t.Peer = stored.Peer
		// Имя — только если его действительно меняли: иначе сюда уехало бы
		// имя из снимка, снятого до GetState (для nativewg это RCI-обмен), и
		// параллельное переименование волной wdttlink молча откатилось бы.
		if newName != "" {
			t.Name = newName
		}
		if stored.Obfuscator != nil {
			t.Obfuscator = stored.Obfuscator
		}
		t.ResolvedEndpointIP = stored.ResolvedEndpointIP
		t.ActiveWAN = stored.ActiveWAN
		t.StartedAt = stored.StartedAt
		return nil
	}); err != nil {
		if errors.Is(err, storage.ErrNotFound) {
			return tunnel.ErrNotFound
		}
		return fmt.Errorf("save tunnel: %w", err)
	}

	// Перезаписываем .conf только для kernel-пути: его читает `awg setconf`.
	// У NativeWG конфигурация уезжает в NDMS байтами через RCI, а экспорт
	// пользователю регенерируется из записи — файл на диске не читает никто.
	if !s.isNativeWG(stored) {
		if err := config.WriteFile(stored); err != nil {
			s.logWarn("replace-config", tunnelID, "Failed to write config file: "+err.Error())
		}
	}

	// NativeWG: sync peer + address/MTU to NDMS.
	// If the tunnel was running, perform a soft restart so runtime/kmod state
	// is rebuilt from the new peer config.
	if s.nwgOperator != nil && s.isNativeWG(stored) {
		if wasNativeRunning {
			stopTarget := *stored
			stopTarget.Interface.DNS = oldDNS
			stopTarget.Obfuscator = oldObf
			if err := s.nwgOperator.Stop(ctx, &stopTarget); err != nil {
				s.logWarn("replace-config", tunnelID, "Stop before peer sync failed: "+err.Error())
			}
		}
		// Один список на все синхронизации ниже (взят до сохранения). Интерфейс
		// снят — в NDMS не шлём ничего (F546); запись уже сохранена.
		if nwgIfaceErr != nil {
			s.logWarn("replace-config", tunnelID, "NDMS sync skipped: "+nwgIfaceErr.Error())
		} else {
			if !wasNativeRunning && oldDNS != stored.Interface.DNS {
				// Tunnel was not running — handler skipped Stop (which would
				// clear OLD DNS) and will skip Start (which would set NEW DNS).
				// Sync DNS here so NDMS doesn't keep orphan entries from the
				// previous conf.
				oldList := tunnel.ParseDNSList(oldDNS)
				newList := tunnel.ParseDNSList(stored.Interface.DNS)
				if err := s.nwgOperator.SyncDNS(ctx, iface, oldList, newList); err != nil {
					s.logWarn("replace-config", tunnelID, "SyncDNS failed: "+err.Error())
				}
			}
			if err := s.nwgOperator.SyncPrivateKey(ctx, iface, stored); err != nil {
				s.logWarn("replace-config", tunnelID, "SyncPrivateKey failed: "+err.Error())
			}
			if err := s.nwgOperator.SyncPeerReplace(ctx, iface, stored, oldPublicKey, oldPresharedKey != stored.Peer.PresharedKey); err != nil {
				s.logWarn("replace-config", tunnelID, "SyncPeer failed: "+err.Error())
			}
			if err := s.nwgOperator.SyncAddressMTU(ctx, iface, stored); err != nil {
				s.logWarn("replace-config", tunnelID, "SyncAddressMTU failed: "+err.Error())
			}
			// Update description if name changed
			if newName != "" {
				if err := s.nwgOperator.UpdateDescription(ctx, iface, newName); err != nil {
					s.logWarn("replace-config", tunnelID, "UpdateDescription failed: "+err.Error())
				}
			}
		}
		if wasNativeRunning {
			if err := s.nwgOperator.Start(ctx, stored); err != nil {
				s.logWarn("replace-config", tunnelID, "Start after peer sync failed: "+err.Error())
			}
		}
		// Адрес target'а: без записи в стор после рестарта демона снимать
		// прежний host-route будет не по чему. Берём тот, что оператор
		// зарезолвил в Start выше — второй проход (SyncObfuscator) делал бы
		// ту же работу заново: снял бы только что поставленный маршрут и
		// поставил его снова, в одном запросе add → remove → add.
		if stored.Obfuscator != nil && wasNativeRunning {
			s.persistObfuscatorTargetIP(tunnelID, s.nwgOperator.GetTrackedEndpointIP(tunnelID))
		}
	}

	// Имя у kernel-туннеля — описание его записи OpkgTun (F517); у nativewg
	// описание переписано выше, между синхронизациями пира.
	if renamed && !s.isNativeWG(stored) {
		s.syncDescription(ctx, "replace-config", stored, prevName, newName)
	}

	// Kernel-backend tunnels: hot-apply the new conf to a running interface
	// via `awg setconf`. setconf carries WGDEVICE_REPLACE_PEERS, so the
	// kernel atomically swaps the entire peer set — no orphan-peer cleanup
	// needed (unlike NDMS). When the tunnel is stopped, skip — the new
	// conf will be applied on next Start.
	if !s.isNativeWG(stored) && s.legacyOperator != nil && wasKernelRunning {
		confPath := tunnel.NewNames(tunnelID).ConfPath
		if err := s.legacyOperator.ApplyConfig(ctx, tunnelID, confPath); err != nil {
			s.logWarn("replace-config", tunnelID, "ApplyConfig failed: "+err.Error())
		}
	}

	s.logInfo("replace-config", tunnelID, "Configuration replaced: "+stored.Name)
	// Legacy tunnel:updated publish removed (Task 14 sweep); the
	// ReplaceConfig handler emits resource:invalidated via publishTunnelList.

	s.invalidateState(tunnelID)
	return nil
}

// === Validation ===

// CheckAddressConflicts returns warnings if the tunnel's address
// conflicts with any other stored tunnel.
func (s *ServiceImpl) CheckAddressConflicts(_ context.Context, tunnelID string) []string {
	stored, err := s.store.Get(tunnelID)
	if err != nil {
		return nil
	}
	return StoredAddressConflicts(s.store, stored.Interface.Address, tunnelID)
}

// GetState returns the current state of a tunnel.
func (s *ServiceImpl) GetState(ctx context.Context, tunnelID string) tunnel.StateInfo {
	stored, err := s.store.Get(tunnelID)
	if err != nil {
		return tunnel.StateInfo{State: tunnel.StateUnknown}
	}
	return s.stateForStored(ctx, stored)
}

// stateForStored is the single source of truth for a tunnel's canonical state.
// It reads the raw state (nativewg RCI or kernel matrix), then applies the
// Enabled-correction: a tunnel we disabled (Enabled=false) reads as Disabled
// regardless of backend or a lingering interface — this also normalizes the
// nativewg path (classifyNWGState reports Stopped for conf=disabled) to the
// same "disabled" the kernel matrix reports. An out-of-band bring-up
// (Intent=UP while Enabled=false) still surfaces its real state, so the user
// sees the divergence. Get, List and GetState all route through here.
func (s *ServiceImpl) stateForStored(ctx context.Context, stored *storage.AWGTunnel) tunnel.StateInfo {
	info := s.rawState(ctx, stored)

	if !stored.Enabled {
		switch info.State {
		case tunnel.StateNeedsStop, tunnel.StateStopped, tunnel.StateDisabled:
			info.State = tunnel.StateDisabled
		}
	}

	return info
}

// === Helper Methods ===

// resolveWAN resolves the tunnel's ISPInterface to a kernel interface name.
// Auto mode (empty): uses WAN model priority or NDMS default gateway.
// Tunnel chaining (tunnel:xxx): resolves to parent tunnel's WAN.
// Explicit: returns as-is (after migration, stores kernel name).
func (s *ServiceImpl) resolveWAN(ctx context.Context, ispInterface string) (string, error) {
	if ispInterface == "" {
		// Auto mode: prefer WAN model (priority-based, returns kernel name)
		if iface, ok := s.wan.PreferredUp(); ok {
			return iface, nil
		}
		// Fallback: wan.Model not yet populated (early boot)
		// GetDefaultGatewayInterface returns NDMS ID → translate to kernel name
		ndmsID, err := s.legacyOperator.GetDefaultGatewayInterface(ctx)
		if err != nil {
			return "", fmt.Errorf("no default gateway available: %w", err)
		}
		// Try model reverse lookup first
		if kernelName := s.wan.NameForID(ndmsID); kernelName != "" {
			return kernelName, nil
		}
		// Model not populated — direct NDMS lookup
		return s.legacyOperator.GetSystemName(ctx, ndmsID), nil
	}

	if tunnel.IsTunnelRoute(ispInterface) {
		// Tunnel chaining: resolve to parent's persisted WAN
		parentID := tunnel.TunnelRouteID(ispInterface)
		parentStored, err := s.store.Get(parentID)
		if err != nil {
			return "", fmt.Errorf("parent tunnel %s not found", parentID)
		}
		if parentStored.ActiveWAN != "" {
			return parentStored.ActiveWAN, nil
		}
		// Fallback: ActiveWAN empty (first start or upgrade from old version)
		// Родитель не поднят или сам в цепочке — WAN неизвестен, и это не
		// отказ: маршрут ребёнка идёт в интерфейс родителя (RouteDevice), а
		// не в WAN, и встанет с подъёмом родителя (refreshChainedChildren).
		// Отказ здесь ронял старт ребёнка, поднятого раньше родителя (F806).
		parentState := s.state.GetState(ctx, parentID)
		if parentState.State != tunnel.StateRunning || tunnel.IsTunnelRoute(parentStored.ISPInterface) {
			return "", nil
		}
		s.logInfo("resolve-wan", parentID, "ActiveWAN empty, resolving from stored config")
		return s.resolveWAN(ctx, parentStored.ISPInterface)
	}

	// Explicit WAN — after migration this is already a kernel name
	return ispInterface, nil
}

// logInfo logs an info message via the UI-visible scoped logger.
func (s *ServiceImpl) logInfo(action, target, message string) {
	s.appLog.Info(action, target, message)
}

// logWarn logs a warning message via the UI-visible scoped logger.
func (s *ServiceImpl) logWarn(action, target, message string) {
	s.appLog.Warn(action, target, message)
}

// MigrateISPInterfaceNone converts legacy "none" ISPInterface values to "" (auto).
func (s *ServiceImpl) MigrateISPInterfaceNone() {
	tunnels, err := s.store.List()
	if err != nil {
		return
	}
	for _, t := range tunnels {
		if t.ISPInterface != "none" {
			continue
		}
		// Снимок List выбирает кандидатов; решение о записи мутатор
		// принимает заново по свежей записи под локом.
		migrated := false
		err := s.store.Update(t.ID, func(fresh *storage.AWGTunnel) error {
			if fresh.ISPInterface != "none" {
				return storage.ErrNoChange
			}
			fresh.ISPInterface = ""
			migrated = true
			return nil
		})
		// Update отдаёт nil и на ErrNoChange, поэтому «мигрировали» решает
		// флаг из мутатора, а не отсутствие ошибки: иначе строка печаталась бы
		// и тогда, когда свежая запись кандидата не подтвердила.
		if err == nil && migrated {
			s.logInfo("migrate", t.ID, "Migrated ISPInterface from 'none' to auto")
		}
	}
}

// MigrateEmptyBackend sets Backend="kernel" on all tunnels with empty Backend field.
// Legacy tunnels (created before per-tunnel backend) are kernel-mode by definition.
func (s *ServiceImpl) MigrateEmptyBackend() {
	tunnels, err := s.store.List()
	if err != nil {
		return
	}
	for _, t := range tunnels {
		if t.Backend != "" {
			continue
		}
		_ = s.store.Update(t.ID, func(fresh *storage.AWGTunnel) error {
			if fresh.Backend != "" {
				return storage.ErrNoChange
			}
			fresh.Backend = "kernel"
			return nil
		})
	}
}

// MigrateISPInterfaceToKernel converts legacy NDMS ID values (e.g., "PPPoE0", "ISP")
// in ISPInterface and ActiveWAN to kernel names (e.g., "ppp0", "eth3").
// Called once at startup after WAN model is populated.
func (s *ServiceImpl) MigrateISPInterfaceToKernel() {
	if !s.wan.IsPopulated() {
		return
	}
	tunnels, err := s.store.List()
	if err != nil {
		return
	}
	for _, t := range tunnels {
		// NativeWG tunnels store NDMS names — skip kernel migration
		if t.Backend == "nativewg" {
			continue
		}
		var ispFrom, ispTo, wanFrom, wanTo string
		err := s.store.Update(t.ID, func(fresh *storage.AWGTunnel) error {
			changed := false
			// Migrate ISPInterface — условие и значение пересчитаны по
			// свежей записи, а не по снимку List.
			if fresh.ISPInterface != "" && !tunnel.IsTunnelRoute(fresh.ISPInterface) {
				if kernelName := s.wan.NameForID(fresh.ISPInterface); kernelName != "" {
					ispFrom, ispTo = fresh.ISPInterface, kernelName
					fresh.ISPInterface = kernelName
					changed = true
				}
			}
			// Migrate ActiveWAN
			if fresh.ActiveWAN != "" && !tunnel.IsTunnelRoute(fresh.ActiveWAN) {
				if kernelName := s.wan.NameForID(fresh.ActiveWAN); kernelName != "" {
					wanFrom, wanTo = fresh.ActiveWAN, kernelName
					fresh.ActiveWAN = kernelName
					changed = true
				}
			}
			if !changed {
				return storage.ErrNoChange
			}
			return nil
		})
		if err != nil {
			continue
		}
		if ispTo != "" {
			s.logInfo("migrate", t.ID, fmt.Sprintf("ISPInterface: %s → %s", ispFrom, ispTo))
		}
		if wanTo != "" {
			s.logInfo("migrate", t.ID, fmt.Sprintf("ActiveWAN: %s → %s", wanFrom, wanTo))
		}
	}
}

// HealStaleActiveWAN clears stored.ActiveWAN entries that are not real
// kernel interface names. NativeWG tunnels persist ResolveActiveWAN's
// return value into storage; on certain Keenetic firmwares the resolver
// used to short-circuit on a cached `interface-name` field that held a
// logical NDMS label (e.g. "ISP") instead of the kernel device. The
// resolver itself is now hardened, but historical garbage stays in
// storage until next successful resolve — which never happens for
// disabled tunnels. UI labels and tunnel chaining (resolves via
// parent.ActiveWAN) keep seeing the stale value.
//
// Called once at startup. The next ResolveActiveWAN call after Heal
// will populate the empty field with the correct kernel name.
func (s *ServiceImpl) HealStaleActiveWAN() {
	tunnels, err := s.store.List()
	if err != nil {
		return
	}
	for _, t := range tunnels {
		if t.ActiveWAN == "" || tunnel.IsTunnelRoute(t.ActiveWAN) {
			continue
		}
		if kernelIfaceExists(t.ActiveWAN) {
			continue
		}
		var staleWAN string
		err := s.store.Update(t.ID, func(fresh *storage.AWGTunnel) error {
			if fresh.ActiveWAN == "" || tunnel.IsTunnelRoute(fresh.ActiveWAN) || kernelIfaceExists(fresh.ActiveWAN) {
				return storage.ErrNoChange
			}
			staleWAN = fresh.ActiveWAN
			fresh.ActiveWAN = ""
			return nil
		})
		// staleWAN непуст только когда мутатор реально чистил поле: на
		// ErrNoChange Update тоже возвращает nil, и строка врала бы пустым %q.
		if err == nil && staleWAN != "" {
			s.logInfo("migrate", t.ID, fmt.Sprintf("Clearing stale ActiveWAN=%q (not a kernel interface)", staleWAN))
		}
	}
}

// kernelIfaceExists reports whether a Linux network interface with the
// given name is present in the running kernel. Kept inline (rather than
// shared with internal/ndms/query) because the dependency is one syscall;
// a separate helper package would be premature. Stored as a package-level
// variable so tests can override it without touching /sys/class/net.
var kernelIfaceExists = func(name string) bool {
	if name == "" {
		return false
	}
	_, err := os.Stat("/sys/class/net/" + name)
	return err == nil
}

// isNativeWG returns true if the tunnel uses the NativeWG backend.
func (s *ServiceImpl) isNativeWG(stored *storage.AWGTunnel) bool {
	return stored.Backend == "nativewg"
}

// backendLabel returns the backend label for a stored tunnel.
func (s *ServiceImpl) backendLabel(stored *storage.AWGTunnel) string {
	if s.isNativeWG(stored) {
		return "nativewg"
	}
	if stored.Backend != "" {
		return stored.Backend
	}
	return "kernel"
}

// Ensure ServiceImpl implements Service interface.
var _ Service = (*ServiceImpl)(nil)
