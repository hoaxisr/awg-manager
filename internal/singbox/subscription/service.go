package subscription

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/vlink"
	sysfiles "github.com/hoaxisr/awg-manager/internal/sys/files"
	"github.com/hoaxisr/awg-manager/internal/uplink"
)

// ConfigMutator is the narrow contract for committing subscription state to
// sing-box config. The real implementation lives in singbox.Operator.
type ConfigMutator interface {
	AllocListenPort() (uint16, error)
	AllocProxyIndex(ctx context.Context) (int, error)
	AddOutbound(tag string, jsonBody []byte) error
	UpdateOutbound(tag string, jsonBody []byte) error
	RemoveOutbound(tag string) error
	// ReferencedAmong — какие из tags упомянуты в файлах остальных слотов
	// (черновик, активный, выключенный): такую сироту не снимаем (#1081).
	ReferencedAmong(tags []string) (map[string]bool, error)
	AddInbound(tag string, jsonBody []byte) error
	RemoveInbound(tag string) error
	AddRouteRule(jsonBody []byte) error
	RemoveRouteRule(inboundTag, outboundTag string) error
	// EnsureProxy — ProxyN индекса из store: создать, если записи нет, или
	// перенастроить, если запись наша (description == ownedDesc — прежний
	// Label при переименовании); иначе singbox.ErrProxyForeign (F577).
	EnsureProxy(ctx context.Context, idx, port int, description, ownedDesc string) error
	// CreateProxy — создание ProxyN на только что выделенном индексе; индекс
	// занят чужим — ошибка (на ≥5.01, F577); ours — откат вправе снести
	// ProxyN (создан этой командой, F574).
	CreateProxy(ctx context.Context, idx, port int, description string) (ours bool, err error)
	// RemoveProxy снимает ProxyN, только если его description равен desc
	// (Label); иначе singbox.ErrProxyForeign без команд (F577).
	RemoveProxy(ctx context.Context, idx int, desc string) error
	// Reload commits the batch of mutations since the last commit with a
	// single validate+save+reload (#331). Mutations (Add*/Remove*/Update*)
	// only accumulate in memory; nothing reaches sing-box until Reload.
	Reload(ctx context.Context) error
	// PersistSelectorDefault пишет default селектора в файл слота без
	// проверки и reload — для старта движка после смены сервера (F427).
	PersistSelectorDefault(selectorTag, memberTag string) error
	// Rollback discards an uncommitted batch (mutations since the last
	// commit), restoring the last committed config. Used on a failed Create
	// so a partial materialisation can't linger in the in-memory slot.
	Rollback()
	// SelectClashProxy hits the running sing-box Clash API to switch the
	// selector's active member at runtime, without rewriting config or
	// triggering a reload. The config slot's stored selector.default
	// should be updated separately for restart persistence.
	SelectClashProxy(selectorTag, memberTag string) error
	// GetClashSelectorActive reads the currently-active member of a
	// selector/urltest outbound from the running sing-box Clash API.
	// Returns ("", nil) when Clash is unreachable — callers treat this
	// as "no live data" rather than as an error.
	GetClashSelectorActive(selectorTag string) (string, error)
	// DeclaredOutboundTags returns the outbound tags currently present in
	// the working subscriptions slot (including staged changes). The Service
	// reconciles stored MemberTags against this so servers that flush
	// dropped (sing-box rejected) don't linger and get re-introduced as
	// dangling group members on later rebuilds. Empty slice = "can't
	// report" (caller must treat as no-op, not as "drop everything").
	DeclaredOutboundTags() []string
	// SubscriptionOutbounds returns a snapshot of every outbound currently
	// in the subscription config slot (#709).
	SubscriptionOutbounds() []map[string]any
}

// Service is the subscription business-logic facade.
type Service struct {
	store   *Store
	mutator ConfigMutator
	muById  sync.Map // map[string]*sync.Mutex
	// createMu serializes Create across all subscriptions. Allocation
	// (AllocListenPort / AllocProxyIndex) scans the slot without reserving,
	// so two concurrent Creates would hand out the same listen_port / ProxyN
	// — the documented "subscriptions are created one at a time" invariant
	// (issue #287). This lock enforces it.
	createMu  sync.Mutex
	fetchOpts FetchOpts
	log       *logging.ScopedLogger // nil-safe; sing-box journal (runtime)
	appLog    *logging.ScopedLogger // nil-safe; app journal (subscription partition)
	// ndmsProxyEnabled mirrors Settings.CreateNDMSProxyForSingbox. When the
	// closure is nil the service behaves as if enabled (back-compat for
	// tests / legacy bootstrap), mirroring OperatorDeps.IsNDMSProxyEnabled.
	ndmsProxyEnabled func() bool
	// groups — store сводных групп (#372). nil = функциональность выключена
	// (тесты / legacy bootstrap): stageGroups и Group-CRUD становятся no-op.
	groups *GroupStore
	// groupMu сериализует Group-CRUD между собой (у групп нет per-id
	// мьютексов — операций мало, глобальной блокировки достаточно).
	groupMu sync.Mutex
	// txMu сериализует стадию stage→Reload/Rollback общего батча адаптера
	// между конкурентными операциями. Батч в ConfigMutator один на весь слот
	// (beginIfNeeded открывает его лениво при первой мутации), а операции
	// держат разные локи (per-sub lockSub у refresh, groupMu у Group-CRUD) —
	// без сериализации Reload операции A коммитил бы полу-staged мутации
	// операции B, а восстановление снапшота при упавшем flush у A откатывало
	// бы уже застейдженную работу B. Порядок блокировок: lockSub / createMu /
	// groupMu берутся РАНЬШЕ, txMu — ПОСЛЕДНИМ; под txMu нельзя брать другие
	// мьютексы Service и нельзя выполнять сетевой I/O (fetch подписки идёт
	// до applyDiff, вне txMu).
	txMu sync.Mutex
	// bindValidator — optional catalog check for BindInterface (#709).
	bindValidator BindInterfaceValidator
	// detourValidator — проверка цели detour и циклов для подписок и групп.
	detourValidator DetourValidator
	// outboundAvailable — проверка активности внешнего outbound-тега (15-awg и т.д.).
	outboundAvailable func(ctx context.Context, tag string) bool
	// graphChecker — проверка полного графа зависимостей при изменении групп.
	graphChecker func(overrides []EdgeOverride) error
	// egressTransport — резолвер транспорта (bind / SOCKS5-прокси) для скачивания
	// URL подписки через выбранный выход при FetchViaEgress=true.
	egressTransport EgressTransportResolver
	// happKeys — RSA-ключи расшифровки happ://crypt… ссылок. Живут рядом с
	// файлом подписок, состояние принадлежит сервису, не пакету.
	happKeys *happKeys
	// files — песочница чтения файлового источника подписки (#710). Корни
	// те же, что у файлового менеджера (DefaultRoots): путь вне их отбивается
	// ещё до создания строки в store.
	files *sysfiles.Sandbox
}

func NewService(store *Store, mutator ConfigMutator) *Service {
	storePath := ""
	if store != nil {
		storePath = store.path
	}
	return &Service{
		store:    store,
		mutator:  mutator,
		happKeys: newHappKeys(happKeysPath(storePath)),
		files:    sysfiles.NewSandbox(nil),
	}
}

// SetNDMSProxyEnabled wires the global "Create NDMS Proxy for sing-box"
// toggle. When off, Create/Update do not register a ProxyN interface for
// the subscription (ProxyIndex stays -1); SyncProxies (re-)creates them
// when the toggle is turned back on.
func (s *Service) SetNDMSProxyEnabled(fn func() bool) { s.ndmsProxyEnabled = fn }

// SetBindInterfaceValidator wires router bindable-interface validation.
func (s *Service) SetBindInterfaceValidator(v BindInterfaceValidator) { s.bindValidator = v }

// SetEgressTransportResolver подключает резолвер транспорта скачивания URL
// через выбранный исходящий интерфейс или каскадный туннель.
func (s *Service) SetEgressTransportResolver(r EgressTransportResolver) { s.egressTransport = r }

// SetFileSandbox overrides the roots a file-backed subscription may read
// from. Production uses the DefaultRoots sandbox wired in NewService.
func (s *Service) SetFileSandbox(sb *sysfiles.Sandbox) { s.files = sb }

// readFileBody reads a file-backed subscription body through the sandbox.
// Корни, лимит размера, «is a directory» и бинарник — забота ReadFile;
// ошибка приходит наружу как есть, содержимое файла в неё не попадает.
func (s *Service) readFileBody(path string) ([]byte, string, error) {
	content, _, err := s.files.ReadFile(path)
	if err != nil {
		return nil, "", fmt.Errorf("subscription: %w", err)
	}
	return []byte(content), "text/plain; charset=utf-8", nil
}

func (s *Service) proxyEnabled() bool {
	if s.ndmsProxyEnabled == nil {
		return true
	}
	return s.ndmsProxyEnabled()
}

// errProxySyncOff — пока SyncProxies ждал лок, режим NDMS Proxy выключили или
// проход отменили.
var errProxySyncOff = errors.New("proxy sync is off")

// afterWait перечитывает подписку после ожидания локов: nil без ошибки — её
// уже удалили.
func (s *Service) afterWait(ctx context.Context, id string) (*Subscription, error) {
	if ctx.Err() != nil || !s.proxyEnabled() {
		return nil, errProxySyncOff
	}
	sub, err := s.store.Get(id)
	if err != nil {
		return nil, nil
	}
	return sub, nil
}

// proxySkippable — в проходе SyncProxies запись на индексе чужая или
// созданное осталось на роутере (метку отложенного сноса уже поставил
// ProxyManager): Warn и следующий элемент — обрыв лишил бы обслуживания все
// следующие подписки и группы (F577).
func proxySkippable(err error) bool {
	var left *command.LeftCreatedError
	return errors.Is(err, singbox.ErrProxyForeign) || errors.As(err, &left)
}

// SyncProxies ensures every subscription has its NDMS ProxyN interface when
// the global toggle is on. It is the toggle-ON counterpart to the gated
// Create: subscriptions created while the toggle was off carry ProxyIndex=-1
// and get a freshly allocated proxy here; subscriptions that already had one
// (index retained across a toggle-off) are re-registered idempotently.
//
// Allocation is serialized (createMu) against Create. AllocProxyIndex scans
// the live router without a reserved set, so two passes are required: first
// re-register every subscription that already holds an index (occupying its
// router slot), then allocate fresh indices for the proxy-less ones. Without
// pass 1 a fresh allocation could land on a slot a retained subscription still
// owns in the store but hasn't re-registered yet — store.List() is ordered by
// label, which says nothing about proxy state, so the proxy-less subscription
// is not reliably processed last. Within pass 2 each proxy is committed via
// EnsureProxy before the next index is allocated, for the same reason.
func (s *Service) SyncProxies(ctx context.Context) error {
	if !s.proxyEnabled() {
		return nil
	}
	s.createMu.Lock()
	defer s.createMu.Unlock()

	subs := s.store.List()
	// Pass 1: re-register retained indices so their router slots are occupied
	// before pass 2 allocates.
	for _, sub := range subs {
		if sub.ListenPort == 0 || sub.ProxyIndex < 0 {
			continue
		}
		mu := s.lockSub(sub.ID)
		err := func() error {
			mu.Lock()
			defer mu.Unlock()
			cur, err := s.afterWait(ctx, sub.ID)
			if err != nil || cur == nil || cur.ListenPort == 0 || cur.ProxyIndex < 0 {
				return err
			}
			return s.mutator.EnsureProxy(ctx, cur.ProxyIndex, int(cur.ListenPort), cur.Label, cur.Label)
		}()
		if errors.Is(err, errProxySyncOff) {
			return ctx.Err()
		}
		if proxySkippable(err) {
			// Чужая запись на индексе — постоянное состояние: обрыв прохода
			// лишил бы обслуживания все следующие подписки (F577).
			s.logWarn("subscription-sync-proxies", sub.ID, "skipped: "+err.Error())
			continue
		}
		if err != nil {
			return fmt.Errorf("subscription %s: ensure proxy: %w", sub.ID, err)
		}
	}
	// Pass 1 (groups): re-register retained group proxies for the same reason.
	var groups []AggregateGroup
	if s.groups != nil {
		groups = s.groups.List()
	}
	for _, g := range groups {
		if g.ListenPort == 0 || g.ProxyIndex < 0 {
			continue
		}
		if ctx.Err() != nil || !s.proxyEnabled() {
			return ctx.Err()
		}
		err := s.mutator.EnsureProxy(ctx, g.ProxyIndex, int(g.ListenPort), g.Label, g.Label)
		if proxySkippable(err) {
			s.logWarn("subscription-sync-proxies", g.ID, "skipped: "+err.Error())
			continue
		}
		if err != nil {
			return fmt.Errorf("subscription group %s: ensure proxy: %w", g.ID, err)
		}
	}
	// Pass 2: allocate a fresh ProxyN for subscriptions created while the
	// toggle was off (ProxyIndex=-1). The live-router scan now sees the pass-1
	// slots as taken, so no collision with a retained index.
	for _, sub := range subs {
		if sub.ListenPort == 0 || sub.ProxyIndex >= 0 {
			continue
		}
		mu := s.lockSub(sub.ID)
		err := func() error {
			mu.Lock()
			defer mu.Unlock()
			cur, err := s.afterWait(ctx, sub.ID)
			if err != nil || cur == nil || cur.ListenPort == 0 || cur.ProxyIndex >= 0 {
				return err
			}
			idx, err := s.mutator.AllocProxyIndex(ctx)
			if err != nil {
				return fmt.Errorf("alloc proxy index: %w", err)
			}
			if err := s.mutator.EnsureProxy(ctx, idx, int(cur.ListenPort), cur.Label, cur.Label); err != nil {
				return fmt.Errorf("ensure proxy: %w", err)
			}
			if err := s.store.SetProxyIndex(sub.ID, idx); err != nil {
				return fmt.Errorf("persist proxy index: %w", err)
			}
			return nil
		}()
		if errors.Is(err, errProxySyncOff) {
			return ctx.Err()
		}
		if proxySkippable(err) {
			s.logWarn("subscription-sync-proxies", sub.ID, "skipped: "+err.Error())
			continue
		}
		if err != nil {
			return fmt.Errorf("subscription %s: %w", sub.ID, err)
		}
	}
	// Pass 2 (groups): allocate for groups created while the toggle was off.
	for _, g := range groups {
		if g.ListenPort == 0 || g.ProxyIndex >= 0 {
			continue
		}
		if ctx.Err() != nil || !s.proxyEnabled() {
			return ctx.Err()
		}
		idx, err := s.mutator.AllocProxyIndex(ctx)
		if err != nil {
			return fmt.Errorf("subscription group %s: alloc proxy index: %w", g.ID, err)
		}
		err = s.mutator.EnsureProxy(ctx, idx, int(g.ListenPort), g.Label, g.Label)
		if proxySkippable(err) {
			s.logWarn("subscription-sync-proxies", g.ID, "skipped: "+err.Error())
			continue
		}
		if err != nil {
			return fmt.Errorf("subscription group %s: ensure proxy: %w", g.ID, err)
		}
		if err := s.groups.SetProxyIndex(g.ID, idx); err != nil {
			return fmt.Errorf("subscription group %s: persist proxy index: %w", g.ID, err)
		}
	}
	return nil
}

// SetAppLogger wires UI-visible logging for events outside of the
// success/error envelope returned to the caller — currently used for
// "URL rewritten from web-view to raw" notices that would otherwise
// be invisible to the user.
func (s *Service) SetAppLogger(app logging.AppLogger) {
	s.log = logging.NewScopedLogger(app, logging.GroupSingbox, logging.SubSBRuntime)
	s.appLog = logging.NewScopedLogger(app, logging.GroupRouting, logging.SubSubscription)
}

func (s *Service) logInfo(action, target, msg string) {
	if s.log != nil {
		s.log.Info(action, target, msg)
	}
}

func (s *Service) logDebug(action, target, msg string) {
	if s.log != nil {
		s.log.Debug(action, target, msg)
	}
}

func (s *Service) logWarn(action, target, msg string) {
	if s.log != nil {
		s.log.Warn(action, target, msg)
	}
}

func (s *Service) logPartitionResult(subID string, parts partitionResult) {
	if s.appLog == nil {
		return
	}
	for _, it := range parts.Info {
		s.appLog.Debug("subscription-info", subID,
			fmt.Sprintf("provider banner → info: %q (id=%s)", it.Label, it.ID))
	}
	for _, r := range parts.Rejected {
		if strings.Contains(r.Reason, "info slot full") {
			s.appLog.Debug("subscription-info-full", subID,
				fmt.Sprintf("banner overflow → rejected: %q (%s)", r.Label, r.Reason))
		}
	}
}

// withTx выполняет fn под txMu: весь цикл stage-мутаций → Reload (или
// Rollback) становится одной атомарной секцией относительно других операций
// над общим батчем адаптера. Вложенный withTx запрещён (deadlock);
// см. комментарий у поля txMu про порядок блокировок.
func (s *Service) withTx(fn func() error) error {
	s.txMu.Lock()
	defer s.txMu.Unlock()
	return fn()
}

func (s *Service) lockSub(id string) *sync.Mutex {
	if v, ok := s.muById.Load(id); ok {
		return v.(*sync.Mutex)
	}
	m := &sync.Mutex{}
	actual, _ := s.muById.LoadOrStore(id, m)
	return actual.(*sync.Mutex)
}

func (s *Service) Create(ctx context.Context, in CreateInput) (*Subscription, error) {
	in.Path = strings.TrimSpace(in.Path)
	// Файловая подписка без label рисует пустые заголовки карточек (везде
	// label || url, а url у неё пуст), а мастер создания label не принуждает —
	// подставляем имя файла здесь, до лога и до записи в store.
	if strings.TrimSpace(in.Label) == "" && in.Path != "" {
		in.Label = filepath.Base(in.Path)
	}
	source := "url"
	switch {
	case in.Inline != "":
		source = "inline"
	case in.Path != "":
		source = "file"
	}
	s.logInfo("subscription-create", in.Label, fmt.Sprintf("start source=%s refresh_hours=%d enabled=%v", source, in.RefreshHours, in.Enabled))
	sources := 0
	for _, v := range []string{in.URL, in.Inline, in.Path} {
		if v != "" {
			sources++
		}
	}
	switch sources {
	case 0:
		return nil, fmt.Errorf("%w: URL, inline content or file path is required", ErrInvalidInput)
	case 1:
	default:
		return nil, fmt.Errorf("%w: URL, inline content and file path are mutually exclusive", ErrInvalidInput)
	}
	// Путь проверяется ДО createMu и store: отказ по корням не должен
	// доходить до аллокации listen_port / ProxyN.
	if in.Path != "" {
		if _, _, err := s.files.Resolve(in.Path); err != nil {
			return nil, fmt.Errorf("subscription: %w", err)
		}
	}
	// Regex-фильтры валидируются до создания строки в store: битый шаблон
	// не должен попасть на диск (refreshLocked падал бы на каждом refresh).
	if _, err := CompileMemberFilter(in.FilterInclude, in.FilterExclude); err != nil {
		return nil, fmt.Errorf("subscription: %w", err)
	}
	in.BindInterface = strings.TrimSpace(in.BindInterface)
	in.Detour = strings.TrimSpace(in.Detour)
	if in.BindInterface != "" && in.Detour != "" {
		return nil, fmt.Errorf("%w: нельзя одновременно указать исходящий интерфейс и каскадный туннель (detour)", ErrInvalidInput)
	}
	if err := validateBindInterfaceOptional(ctx, s.bindValidator, in.BindInterface); err != nil {
		return nil, fmt.Errorf("subscription: %w", err)
	}
	if err := validateDetourOptional(ctx, s.detourValidator, nil, in.Detour); err != nil {
		return nil, fmt.Errorf("subscription: %w", err)
	}
	if in.BindInterface == "" && in.Detour == "" {
		in.FetchViaEgress = false
	} else if in.FetchViaEgress && strings.HasPrefix(in.Detour, "awg3-") {
		return nil, fmt.Errorf("%w: загрузка URL подписки через AWG3 не поддерживается", ErrInvalidInput)
	}
	// Serialize the whole Create: allocation scans-without-reserve, so two
	// concurrent Creates must not interleave between allocate and commit
	// (issue #287). Per-subscription locks below don't help — each Create has
	// a fresh random ID, hence a distinct lock.
	s.createMu.Lock()
	defer s.createMu.Unlock()

	sub, err := s.store.Create(in)
	if err != nil {
		s.logWarn("subscription-create", in.Label, "failed to create store row: "+err.Error())
		return nil, err
	}
	mu := s.lockSub(sub.ID)
	mu.Lock()
	defer mu.Unlock()

	port, err := s.mutator.AllocListenPort()
	if err != nil {
		s.store.Delete(sub.ID)
		s.logWarn("subscription-create", sub.ID, "failed to allocate listen port: "+err.Error())
		return nil, fmt.Errorf("subscription: alloc listen port: %w", err)
	}
	if err := s.store.SetListenPort(sub.ID, port); err != nil {
		s.store.Delete(sub.ID)
		return nil, err
	}

	// Исключение по ключу из превью импорта: ключи — identity-суффиксы, не
	// зависящие от subID. Здесь subID уже выделен → достраиваем полный
	// стабильный тег и пишем в ExcludedTags ДО первичного refreshLocked,
	// чтобы исключённые серверы вообще не материализовались при создании.
	if len(in.ExcludedKeys) > 0 {
		subShort := sub.ID
		if len(subShort) > 8 {
			subShort = subShort[:8]
		}
		tags := make([]string, 0, len(in.ExcludedKeys))
		for _, k := range in.ExcludedKeys {
			tags = append(tags, "sub-"+subShort+"-"+k)
		}
		if err := s.store.SetExcludedTags(sub.ID, tags, nil); err != nil {
			s.store.Delete(sub.ID)
			return nil, err
		}
	}

	// NDMS Proxy is only created when the global toggle is on. When off, the
	// subscription stays proxy-less (ProxyIndex=-1) and routes via its mixed
	// inbound + selector through the internal sing-box router; SyncProxies
	// allocates the ProxyN later if the toggle is turned back on.
	proxyIdx := -1
	if s.proxyEnabled() {
		idx, err := s.mutator.AllocProxyIndex(ctx)
		if err != nil {
			s.store.Delete(sub.ID)
			s.logWarn("subscription-create", sub.ID, "failed to allocate proxy index: "+err.Error())
			return nil, fmt.Errorf("subscription: alloc proxy index: %w", err)
		}
		if err := s.store.SetProxyIndex(sub.ID, idx); err != nil {
			s.store.Delete(sub.ID)
			return nil, err
		}
		ours, err := s.mutator.CreateProxy(ctx, idx, int(port), sub.Label)
		if ours {
			proxyIdx = idx
		}
		if err != nil {
			// Best-effort cleanup: CreateProxy may have partially registered
			// the interface before failing. RemoveProxy is idempotent. Снос —
			// только своего: индекс мог занять чужой, ещё не видимый ProxyN
			// (F574).
			if ours {
				_ = s.mutator.RemoveProxy(ctx, idx, sub.Label)
			}
			s.store.Delete(sub.ID)
			s.logWarn("subscription-create", sub.ID, "failed to ensure NDMS proxy: "+err.Error())
			return nil, fmt.Errorf("subscription: register NDMS proxy: %w", err)
		}
	}

	if _, err := s.refreshLocked(ctx, sub.ID); err != nil {
		// refreshLocked accumulates member outbounds / selector / inbound /
		// route into the in-memory slot but commits only at Reload (#331).
		// On a mid-failure nothing was flushed to 13-subscriptions.json, so
		// discard the uncommitted batch — otherwise the partial would linger
		// in memory and get committed by the next operation (issue #287).
		// Ошибки applyDiff уже откатаны внутри его txMu-секции; этот Rollback
		// страхует ранние ошибки (fetch/parse) и потому берёт txMu сам —
		// иначе он мог бы сбросить открытый батч параллельной операции.
		_ = s.withTx(func() error { s.mutator.Rollback(); return nil })
		// CreateProxy succeeded above — the NDMS Proxy interface is now
		// live in the router (proxyIdx >= 0 — только если создан нами).
		// We must roll it back before dropping the
		// storage row; otherwise every failed Create leaks a ProxyN that
		// only the startup cleanup sweep would eventually reap. Swallow
		// the RemoveProxy error: the storage row is going away regardless,
		// and a stranded ProxyN is recoverable via Settings → cleanup.
		if proxyIdx >= 0 {
			_ = s.mutator.RemoveProxy(ctx, proxyIdx, sub.Label)
		}
		s.store.Delete(sub.ID)
		s.logWarn("subscription-create", sub.ID, "initial refresh failed: "+err.Error())
		return nil, fmt.Errorf("subscription: initial fetch failed: %w", err)
	}

	final, _ := s.store.Get(sub.ID)
	s.logInfo("subscription-create", sub.ID, fmt.Sprintf("created mode=%s members=%d listen_port=%d proxy_index=%d", final.EffectiveMode(), len(final.MemberTags), final.ListenPort, final.ProxyIndex))
	return final, nil
}

func (s *Service) Refresh(ctx context.Context, id string) (*RefreshResult, error) {
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()
	return s.refreshLocked(ctx, id)
}

func (s *Service) refreshLocked(ctx context.Context, id string) (*RefreshResult, error) {
	return s.refreshLockedOpts(ctx, id, false)
}

// refreshLockedOpts — тело refresh. forceInlineReparse обходит inline
// short-circuit: сохранённое тело Inline парсится заново, даже когда
// MemberTags уже заполнены. Нужен при смене regex-фильтров — только
// полный re-parse может вернуть/убрать серверы, скрытые фильтром.
// ВНИМАНИЕ: re-parse перестраивает Members из исходного paste, ручные
// правки (add/remove member) при этом перезаписываются.
func (s *Service) refreshLockedOpts(ctx context.Context, id string, forceInlineReparse bool) (*RefreshResult, error) {
	s.logInfo("subscription-refresh", id, "start")
	sub, err := s.store.Get(id)
	if err != nil {
		s.logWarn("subscription-refresh", id, "load failed: "+err.Error())
		return nil, err
	}
	// Фильтр компилируется один раз на refresh. Create/Update валидируют
	// шаблоны, так что сюда битый regex попадает только из руками
	// отредактированного store-файла — падаем с понятной ошибкой, не паникуем.
	flt, err := CompileMemberFilter(sub.FilterInclude, sub.FilterExclude)
	if err != nil {
		err = fmt.Errorf("subscription: %w", err)
		s.store.UpdateState(id, RefreshResult{When: time.Now(), Err: err})
		s.logWarn("subscription-refresh", id, err.Error())
		return nil, err
	}
	var body []byte
	var ct string
	if sub.IsInline() {
		// Inline subscription: paste content is the body. No HTTP, no
		// MaskURL on errors (there's no URL to mask). The same
		// downstream parser (Clash YAML / sing-box JSON / share-links)
		// handles whatever the user pasted.
		//
		// After the initial Create-time parse populates MemberTags,
		// the source of truth for an inline subscription becomes the
		// stored Members slice — manual Add/Remove member CRUD
		// directly mutates that slice, and re-parsing sub.Inline would
		// clobber those edits (Inline is preserved as the original
		// seed only). So skip re-parsing on subsequent Refresh calls.
		// forceInlineReparse (смена фильтров) обходит short-circuit.
		if len(sub.MemberTags) > 0 && !forceInlineReparse {
			res := &RefreshResult{When: time.Now()}
			if err := s.store.UpdateState(id, *res); err != nil {
				return nil, err
			}
			return res, nil
		}
		body = []byte(sub.Inline)
		ct = "text/plain; charset=utf-8"
	} else if sub.IsFile() {
		// Файловый источник: тело — содержимое файла на роутере. MaskURL
		// не нужен (маскировать нечего, URL у такой подписки нет), само
		// содержимое в ошибку не попадает — это ошибки os и лимитов.
		b, fileCT, readErr := s.readFileBody(sub.Path)
		if readErr != nil {
			s.store.UpdateState(id, RefreshResult{When: time.Now(), Err: readErr})
			s.logWarn("subscription-refresh", id, "read failed: "+readErr.Error())
			return nil, readErr
		}
		body, ct = b, fileCT
	} else {
		// Rewrite well-known git-hosting web-view URLs (github blob /
		// gitlab /-/blob/ / gitea src/branch/) to the raw-content URL.
		// Skipping this leg downloads an HTML page whose embedded React
		// payload JSON-escapes the share-links beyond what extractFromHTML
		// can safely recover — at best a hot path of recovery, at worst
		// silently garbled outbounds (see PR adding RewriteForRaw for the
		// HardVPN-bypass-WhiteLists/good_keys.txt regression).
		// happ://crypt… must be decrypted here, not inside RewriteForRaw:
		// that helper swallows the decryption error and would leave the
		// subscription silently fetching the still-encrypted link.
		target := sub.URL
		if IsHappCryptLink(target) {
			dec, decErr := s.DecryptHappLink(target)
			if decErr != nil {
				err := fmt.Errorf("ошибка расшифровки ссылки Happ: %w (проверьте наличие RSA-ключей)", decErr)
				s.store.UpdateState(id, RefreshResult{When: time.Now(), Err: err})
				s.logWarn("subscription-refresh", id, err.Error())
				return nil, err
			}
			target = dec
		}
		fetchURL, rewrote := RewriteForRaw(target)
		if rewrote {
			s.logWarn("subscription-refresh", id,
				"rewrote web-view URL to raw URL")
		}
		var fetched []byte
		var fetchedCT string
		var fetchErr error
		if sub.UplinkBinding != nil {
			fetched, fetchedCT, fetchErr = FetchWithBinding(ctx, fetchURL, sub.Headers, s.fetchOpts, *sub.UplinkBinding)
		} else if sub.FetchViaEgress && (sub.BindInterface != "" || sub.Detour != "") {
			fetched, fetchedCT, fetchErr = s.fetchViaEgress(ctx, sub, fetchURL)
		} else {
			fetched, fetchedCT, fetchErr = FetchWithContext(ctx, fetchURL, sub.Headers, s.fetchOpts)
		}
		if fetchErr != nil {
			masked := fmt.Errorf("%s", MaskURL(fetchErr.Error(), sub.URL))
			s.store.UpdateState(id, RefreshResult{When: time.Now(), Err: masked})
			s.logWarn("subscription-refresh", id, "fetch failed: "+masked.Error())
			return nil, masked
		}
		body = fetched
		ct = fetchedCT
	}
	isClash := vlink.IsClashYAML(body)
	isSbJSON := !isClash && vlink.IsSingboxJSON(body)
	isXrayJSON := !isClash && !isSbJSON && vlink.IsXrayJSON(body)
	// Детект по СЫРОМУ телу: base64-обёрнутый JSON (sing-box или mieru)
	// сюда не попадает — он уйдёт в NormalizeBody/DoubleDecode, где после
	// декодирования строки без share-схем отбрасываются. Ограничение
	// сознательное и симметричное для обоих JSON-форматов.
	isMieruJSON := !isClash && !isSbJSON && !isXrayJSON && vlink.IsMieruClientJSON(body)
	// Body that's valid JSON but not a recognised sing-box subscription
	// (no outbounds key in the right place) or mieru client config (no
	// profiles) gets a precise error rather than a fall-through into
	// share-link parsing — otherwise the user sees "ни одной валидной
	// ссылки" with a meaningless prefix from scanning JSON bytes for "://".
	if !isClash && !isSbJSON && !isXrayJSON && !isMieruJSON && vlink.LooksLikeJSON(body) {
		err := errors.New("subscription: тело подписки выглядит как JSON, но не похоже на sing-box config / Xray config (нет outbounds) или mieru client config (нет profiles). Поддерживаются: sing-box config, Xray JSON config, mieru JSON config, Clash / mihomo YAML, base64 share-links, plain text vless://, trojan://, ss://, hysteria2://, mieru://, mierus://.")
		s.store.UpdateState(id, RefreshResult{When: time.Now(), Err: err})
		s.logWarn("subscription-refresh", id, err.Error())
		return nil, err
	}
	parseRes := parseSubscriptionBody(body, ct)

	parts := partitionParsedOutbounds(id, parseRes.Outbounds)
	s.logPartitionResult(id, parts)
	if len(parts.Valid) == 0 {
		emptyClean := len(parseRes.Errors) == 0 && parseRes.SkippedVmess == 0 && parseRes.SkippedUnsupp == 0 &&
			len(parts.Info) == 0 && len(parts.Rejected) == 0
		var errMsg string
		switch {
		case isClash && emptyClean:
			errMsg = "subscription: " + EmptyFeedMarker + " (proxies: []). Возможно, истекла или ещё не активирована — проверь на стороне провайдера."
		case isSbJSON && emptyClean:
			errMsg = "subscription: " + EmptyFeedMarker + " (outbounds: []). Возможно, истекла или ещё не активирована — проверь на стороне провайдера."
		case len(parseRes.Errors) > 0:
			hint := NoValidLinksMarker + ". Поддерживаются: base64-encoded share-links, HTML с share-link якорями, plain text со ссылками vless://, trojan://, ss://, hysteria2://, mieru://, mierus://, tt:// (TrustTunnel), Clash YAML / mihomo, sing-box JSON (одиночный, массив конфигов, или массив outbounds; типы vless, trojan, ss, hysteria2, mieru), а также mieru JSON config (формат mieru apply config, экспорт панелей), TOML-конфиг TrustTunnel (экспорт endpoint или конфиг клиента). Записи vmess пропускаются."
			errMsg = fmt.Sprintf("subscription: %s Первая ошибка парсера: %s", hint, parseRes.Errors[0].Error())
		default:
			hint := NoValidLinksMarker + ". Поддерживаются: base64-encoded share-links, HTML с share-link якорями, plain text со ссылками vless://, trojan://, ss://, hysteria2://, mieru://, mierus://, tt:// (TrustTunnel), Clash YAML / mihomo, sing-box JSON (одиночный, массив конфигов, или массив outbounds; типы vless, trojan, ss, hysteria2, mieru), а также mieru JSON config (формат mieru apply config, экспорт панелей), TOML-конфиг TrustTunnel (экспорт endpoint или конфиг клиента). Записи vmess пропускаются."
			if len(parts.Info) > 0 {
				hint += fmt.Sprintf(" (инфо-строк провайдера: %d — не являются серверами)", len(parts.Info))
			}
			errMsg = fmt.Sprintf("subscription: %s", hint)
		}
		err := errors.New(errMsg)
		s.store.UpdateState(id, RefreshResult{When: time.Now(), Err: err})
		s.logWarn("subscription-refresh", id, err.Error())
		return nil, err
	}

	diff := ApplyDiff(id, sub.MemberTags, parts.Valid)

	// Сироты, для которых в выдаче есть тот же сервер под новым тегом,
	// забирают свой прежний тег обратно (issue #745). Обязано идти ДО
	// remapStaleTags: тому остаются только по-настоящему протухшие теги.
	diff = reassociateOrphans(diff, sub.Members)

	// Перенос исключений на текущую схему тегов (issues #614/#625). Обязан
	// идти ДО applyDiff: тот читает sub.ExcludedTags (см. ниже) и без переноса
	// применил бы протухшие теги, вернув исключённые серверы в строй.
	// Метаданные берём и у исключённых, и у активных членов — активный член
	// тоже мог протухнуть, а BuildSelector принадлежность набору не проверяет.
	known := make([]MemberInfo, 0, len(sub.ExcludedMembers)+len(sub.Members))
	known = append(known, sub.ExcludedMembers...)
	known = append(known, sub.Members...)
	prevActive := sub.ActiveMember
	tags, active, migrated := remapStaleTags(sub.ExcludedTags, known, diff, sub.ActiveMember, flt.Allows)
	if migrated {
		// В память — сразу (applyDiff читает sub.ExcludedTags), в стор — только
		// после успешного applyDiff: иначе упавший refresh оставил бы на диске
		// новые теги со старыми ExcludedMembers, и вкладка «исключённые»
		// потеряла бы строку восстановления.
		sub.ExcludedTags = tags
		sub.ActiveMember = active
	}

	// applyDiff (stage → Reload) и Rollback-компенсация выполняются одной
	// txMu-секцией: между staged-мутациями и их коммитом/откатом не может
	// вклиниться Reload/Rollback параллельной операции (общий батч слота).
	// Сетевой I/O (fetch) уже позади — под txMu только память и flush.
	if err := s.withTx(func() error {
		err := s.applyDiff(ctx, sub, diff, flt)
		if err != nil {
			// Defense-in-depth: applyDiff мог остановиться после части staged
			// мутаций (ошибка мутатора до Reload). Сбрасываем незакоммиченный
			// батч, чтобы следующий несвязанный Reload не унёс полуфабрикат в
			// конфиг. Rollback идемпотентен (no-op без открытого батча) — при
			// упавшем Reload adapter уже сам восстановил снапшот.
			s.mutator.Rollback()
		}
		return err
	}); err != nil {
		s.store.UpdateState(id, RefreshResult{When: time.Now(), Err: err})
		s.logWarn("subscription-refresh", id, "apply failed: "+err.Error())
		return nil, err
	}

	excluded := make(map[string]bool, len(sub.ExcludedTags))
	for _, t := range sub.ExcludedTags {
		excluded[t] = true
	}
	newMembers := make([]MemberInfo, 0, len(diff.New)+len(diff.Existing))
	excludedMembers := make([]MemberInfo, 0, len(sub.ExcludedTags))
	filteredMembers := []MemberInfo{}
	// Исключение по тегу имеет приоритет над фильтром: сервер попадает
	// ровно в одну из трёх корзин (members / excluded / filtered).
	for _, n := range diff.New {
		mi := toMemberInfo(n.Tag, n.Out)
		switch {
		case excluded[n.Tag]:
			excludedMembers = append(excludedMembers, mi)
		case !flt.Allows(n.Out.Label):
			filteredMembers = append(filteredMembers, mi)
		default:
			newMembers = append(newMembers, mi)
		}
	}
	for _, e := range diff.Existing {
		mi := toMemberInfo(e.Tag, e.Out)
		switch {
		case excluded[e.Tag]:
			excludedMembers = append(excludedMembers, mi)
		case !flt.Allows(e.Out.Label):
			filteredMembers = append(filteredMembers, mi)
		default:
			newMembers = append(newMembers, mi)
		}
	}
	// Reconcile against what actually materialized: flush() may have dropped
	// servers sing-box rejected. Keeping them in MemberTags would re-create
	// dangling group members on the next rebuild (cross-slot unknown-outbound).
	declaredTags := s.mutator.DeclaredOutboundTags()
	declared := make(map[string]bool, len(declaredTags))
	for _, t := range declaredTags {
		declared[t] = true
	}
	newMembers, prunedTags := filterDeclaredMembers(newMembers, declared)
	memberTags := make([]string, len(newMembers))
	for i, m := range newMembers {
		memberTags[i] = m.Tag
	}
	orphans := slotOrphans(sub, declaredTags, memberTags, diff.Orphan)
	// Added считается по членам, реально попавшим в подписку: серверы,
	// скрытые фильтром или исключением, в MemberTags не пишутся и потому
	// приходят из ApplyDiff новыми на КАЖДОМ обновлении. len(diff.New) завышал
	// счётчик в ответе API и держал вечно истинным условие журнала ниже.
	newTags := make(map[string]bool, len(diff.New))
	for _, n := range diff.New {
		newTags[n.Tag] = true
	}
	added := 0
	for _, m := range newMembers {
		if newTags[m.Tag] {
			added++
		}
	}
	rejected := appendRejectedUnique(parts.Rejected, rejectedFromPrunedTags(sub, prunedTags)...)
	info := mergeInfoItems(sub.InfoItems, filterDismissedInfo(parts.Info, sub.DismissedInfoIDs))
	if len(prunedTags) > 0 {
		s.logWarn("subscription-refresh", id, fmt.Sprintf("pruned %d member(s) not materialized (dropped by validation): %s", len(prunedTags), strings.Join(prunedTags, ", ")))
	}
	// Миграция тегов фиксируется здесь — после успешного applyDiff и вместе с
	// пересобранными excludedMembers, чтобы теги и метаданные исключённых
	// уехали на диск согласованными.
	if migrated {
		if err := s.store.SetExcludedTags(id, sub.ExcludedTags, excludedMembers); err != nil {
			return nil, err
		}
		if active != prevActive {
			if err := s.store.SetActiveMember(id, active); err != nil {
				return nil, err
			}
		}
		s.logInfo("subscription-refresh", id, fmt.Sprintf("migrated %d excluded tag(s) to the current identity scheme", len(sub.ExcludedTags)))
	}
	if err := s.store.SetMembersExtras(id, newMembers, orphans, rejected, info, excludedMembers, filteredMembers); err != nil {
		return nil, err
	}

	res := &RefreshResult{
		When:             time.Now(),
		Added:            added,
		Updated:          len(diff.Existing),
		Orphaned:         len(diff.Orphan),
		SkippedVmess:     parseRes.SkippedVmess,
		SkippedOther:     parseRes.SkippedUnsupp,
		SkippedDuplicate: diff.SkippedDuplicate,
	}
	for _, e := range parseRes.Errors {
		res.ParseErrors = append(res.ParseErrors, e.Error())
	}
	if err := s.store.UpdateState(id, *res); err != nil {
		s.logWarn("subscription-refresh", id, "failed to update refresh state: "+err.Error())
		return nil, err
	}
	s.logInfo("subscription-refresh", id, fmt.Sprintf("done added=%d updated=%d orphaned=%d skipped_dup=%d skipped_vmess=%d skipped_other=%d parse_errors=%d", res.Added, res.Updated, res.Orphaned, res.SkippedDuplicate, res.SkippedVmess, res.SkippedOther, len(res.ParseErrors)))
	// Итог с изменениями зеркалится в app-журнал (routing/subscription):
	// подробная строка выше живёт в sing-box бакете, а пользователь смотрит
	// главный журнал. Без изменений не дублируем — иначе плановые тики
	// снова превращаются в шум.
	// Updated = len(diff.Existing) — все члены, пережившие fetch: он >0 на
	// каждом успешном обновлении непустой подписки. Реальные изменения —
	// только Added/Orphaned; иначе плановые тики снова спамят журнал.
	if s.appLog != nil && (res.Added > 0 || res.Orphaned > 0) {
		label := sub.Label
		if label == "" {
			label = id
		}
		s.appLog.Info("refresh", label,
			fmt.Sprintf("Subscription refreshed: +%d new, %d updated, %d removed", res.Added, res.Updated, res.Orphaned))
	}
	return res, nil
}

// filterDeclaredMembers keeps only members whose outbound tag is actually
// declared in the emitted slot, returning the kept members and the dropped
// tags. flush() may silently drop servers sing-box rejects; without this the
// stored MemberTags would keep referencing them and later group rebuilds
// (SetActiveMember / add / replace / re-enable) would re-introduce dangling
// members — the cross-slot unknown-outbound failure. When declared is empty
// (mutator can't report) members pass through unchanged: never nuke
// everything on missing data.
func filterDeclaredMembers(members []MemberInfo, declared map[string]bool) (kept []MemberInfo, dropped []string) {
	if len(declared) == 0 {
		return members, nil
	}
	for _, m := range members {
		if declared[m.Tag] {
			kept = append(kept, m)
		} else {
			dropped = append(dropped, m.Tag)
		}
	}
	return kept, dropped
}

// slotOrphans — outbound'ы подписки, лежащие в слоте вне её состава (issue
// #1081). Считаются по слоту, а не копятся списком: OrphanTags хранил только
// сирот последнего обновления, старые поколения выпадали из учёта и навсегда
// оставались в конфиге. Свои outbound'ы узнаём по префиксу selector-тега —
// все теги членов строит stableTagFromKey, а "sub-" зарезервирован за
// подписками (validateGroupTag). Пустой declared — мутатор не умеет
// отчитаться (как в filterDeclaredMembers): тогда fallback.
func slotOrphans(sub *Subscription, declared, members, fallback []string) []string {
	if len(declared) == 0 {
		return fallback
	}
	keep := make(map[string]bool, len(members))
	for _, t := range members {
		keep[t] = true
	}
	prefix := sub.SelectorTag + "-"
	var out []string
	for _, t := range declared {
		if strings.HasPrefix(t, prefix) && !keep[t] {
			out = append(out, t)
		}
	}
	return out
}

// applyDiff commits the diff to sing-box config. Selector + mixed inbound +
// route rule are recreated each refresh (they may not exist yet on first
// run). Per-member outbounds are added/updated; orphans — серверы подписки,
// выпавшие из выдачи, — снимаются в том же пакете (#1081): в группе их нет,
// трафик через них не идёт, а без снятия они копились без предела (тысячи
// outbound и мегабайты слота при почасовом обновлении у провайдера с ротацией).
// Сироту, тег которой упомянут в любом другом слоте (включая выключенный и
// черновик), не трогаем (removeUnreferencedOrphans).
//
// Сервер пропускается (а для Existing — снимается из конфига), когда он
// исключён по тегу ИЛИ отвергнут regex-фильтром по имени. Оба механизма
// применяются вместе (composable).
//
// ВНИМАНИЕ: вызывающий обязан держать txMu (withTx) — вся последовательность
// stage-мутаций и финальный Reload работают с общим батчем адаптера.
func (s *Service) applyDiff(ctx context.Context, sub *Subscription, diff DiffResult, flt *MemberFilter) error {
	excluded := make(map[string]bool, len(sub.ExcludedTags))
	for _, t := range sub.ExcludedTags {
		excluded[t] = true
	}
	skip := func(tag, label string) bool { return excluded[tag] || !flt.Allows(label) }

	// Итоговый набор member-тегов считается ЧИСТЫМ вычислением ДО первой
	// мутации: батч мутатора общий на весь слот, и ошибка «фильтр скрывает
	// всё», выданная после staged RemoveOutbound'ов, оставила бы их висеть
	// в открытом батче — следующий несвязанный Reload закоммитил бы снятие
	// всех серверов подписки.
	memberTags := make([]string, 0, len(diff.New)+len(diff.Existing))
	for _, n := range diff.New {
		if !skip(n.Tag, n.Out.Label) {
			memberTags = append(memberTags, n.Tag)
		}
	}
	for _, e := range diff.Existing {
		if !skip(e.Tag, e.Out.Label) {
			memberTags = append(memberTags, e.Tag)
		}
	}
	// Пустой selector sing-box отвергает — не даём фильтру скрыть всё,
	// возвращаем понятную ошибку вместо валидационного отказа при flush.
	if len(memberTags) == 0 {
		return ErrAllMembersFiltered
	}

	inSlot := make(map[string]bool)
	for _, t := range s.mutator.DeclaredOutboundTags() {
		inSlot[t] = true
	}
	effectiveDetour, degraded, degradeReason := s.resolveEffectiveDetour(ctx, sub.Detour)
	if degraded {
		s.logWarn("subscription-detour-degraded", sub.ID, degradeReason)
	}
	for _, n := range diff.New {
		if skip(n.Tag, n.Out.Label) && !inSlot[n.Tag] {
			continue // исключённый / отфильтрованный сервер не материализуем
		}
		// Пропускаемый, но лежащий в слоте (исключён, на него ссылается другой
		// слот, F761) — обновляем тело; снимет его, если нужно, чистка сирот.
		jsonWithTag := materializeMemberOutboundWithEgress(n.Out.Outbound, n.Tag, sub.BindInterface, effectiveDetour, degraded, sub.MLKEMOff, s.logWarn)
		if err := s.mutator.AddOutbound(n.Tag, jsonWithTag); err != nil {
			return err
		}
	}
	for _, e := range diff.Existing {
		if skip(e.Tag, e.Out.Label) {
			// Не снимаем сами: вне состава он — сирота, и ниже его снимет
			// removeUnreferencedOrphans, если на него не ссылается другой слот
			// (F761). Тело на следующих обновлениях освежает ветка New выше.
			continue
		}
		jsonWithTag := materializeMemberOutboundWithEgress(e.Out.Outbound, e.Tag, sub.BindInterface, effectiveDetour, degraded, sub.MLKEMOff, s.logWarn)
		if err := s.mutator.UpdateOutbound(e.Tag, jsonWithTag); err != nil {
			return err
		}
	}

	// Selector / urltest — AddOutbound заменяет его на месте. Снятие перед
	// добавлением уносило селектор в конец слота, и при двух подписках каждое
	// обновление меняло порядок, а с ним — перезагрузка sing-box (#1174).
	// BuildGroupOutbound dispatches by sub.Mode.
	// default = сохранённый активный член (remapStaleTags выше уже перенёс его
	// на текущую схему тегов): иначе selector стартовал бы с memberTags[0],
	// то есть с нового сервера, и refresh молча переключал бы пользователя
	// на другой выход (F424). Выпавший из состава актив → "" (первый член).
	defaultTag := ""
	for _, t := range memberTags {
		if t == sub.ActiveMember {
			defaultTag = t
			break
		}
	}
	if err := s.mutator.AddOutbound(sub.SelectorTag, BuildGroupOutboundWithCascade(*sub, memberTags, defaultTag, degraded)); err != nil {
		return err
	}
	// Сироты — по слоту, как у ручной очистки: все поколения, а не только
	// выпавшие в этом обновлении. Без отчёта мутатора (пустой declared) —
	// не трогаем ничего.
	removed, kept, rerr := s.removeUnreferencedOrphans(slotOrphans(sub, s.mutator.DeclaredOutboundTags(), memberTags, nil))
	if rerr != nil {
		s.logWarn("subscription-refresh", sub.ID, "orphans kept, other slots unreadable: "+rerr.Error())
	}

	// Mixed inbound — add only if not present (first time).
	if sub.ListenPort != 0 {
		s.mutator.AddInbound(sub.InboundTag, BuildMixedInbound(sub.InboundTag, sub.ListenPort))
		if degraded {
			s.mutator.AddRouteRule(BuildRejectRouteRule(sub.InboundTag))
		} else {
			s.mutator.AddRouteRule(BuildRouteRule(sub.InboundTag, sub.SelectorTag))
		}
	}

	// Сводные группы пересобираются в этом же батче. Store ещё хранит
	// СТАРЫЙ состав подписки (SetMembersExtras пишется после flush из-за
	// reconcile по DeclaredOutboundTags), поэтому свежий состав передаём
	// override'ом — группы видят новые member-теги в том же Reload.
	fresh := make([]MemberInfo, 0, len(memberTags))
	for _, n := range diff.New {
		if !skip(n.Tag, n.Out.Label) {
			fresh = append(fresh, MemberInfo{Tag: n.Tag, Label: n.Out.Label})
		}
	}
	for _, e := range diff.Existing {
		if !skip(e.Tag, e.Out.Label) {
			fresh = append(fresh, MemberInfo{Tag: e.Tag, Label: e.Out.Label})
		}
	}
	s.stageGroups(map[string][]MemberInfo{sub.ID: fresh})

	if err := s.mutator.Reload(ctx); err != nil {
		return err
	}
	if removed > 0 {
		s.logInfo("subscription-refresh", sub.ID, fmt.Sprintf("orphans removed: %d, kept: %d (referenced by other slots)", removed, len(kept)))
	}
	return nil
}

// removeUnreferencedOrphans снимает (staged) сирот, которых не упоминает ни
// один другой слот, и возвращает число снятых и оставленные теги. Сирота со
// ссылкой остаётся: группа соседнего слота иначе молча потеряла бы члена —
// висячих членов валидатор вычищает без ошибки, а Reload — на диске (#1081).
// Слоты не прочитаны — не снимаем ничего (по неполному ответу нельзя) и
// возвращаем ошибку: обновление, исключение и удаление члена её глотают
// (outbound остаётся сиротой до следующей попытки), ручная очистка — отдаёт.
func (s *Service) removeUnreferencedOrphans(orphans []string) (removed int, kept []string, err error) {
	if len(orphans) == 0 {
		return 0, nil, nil
	}
	refs, err := s.mutator.ReferencedAmong(orphans)
	if err != nil {
		return 0, orphans, err
	}
	for _, t := range orphans {
		if refs[t] {
			kept = append(kept, t)
			continue
		}
		if s.mutator.RemoveOutbound(t) != nil {
			kept = append(kept, t) // не снят — остаётся сиротой в учёте
			continue
		}
		removed++
	}
	return removed, kept, nil
}

// OwnedOutboundTags — группа подписки, её члены и сироты (slotOrphans: в т.ч.
// исключённые, оставленные из-за ссылок). По ним проверяются ссылки перед
// удалением подписки (F761) — группы и членов мало: остальные лежат в слоте
// именно потому, что на них ссылаются.
func (s *Service) OwnedOutboundTags(sub *Subscription) []string {
	tags := append([]string{sub.SelectorTag}, sub.MemberTags...)
	return append(tags, slotOrphans(sub, s.mutator.DeclaredOutboundTags(), sub.MemberTags, sub.OrphanTags)...)
}

// ResetMemoryAndClearFiles clears subscriptions and aggregate groups both
// on disk and in memory without committing or reloading sing-box (used when
// sing-box itself has been stopped and uninstalled).
func (s *Service) ResetMemoryAndClearFiles() error {
	s.createMu.Lock()
	defer s.createMu.Unlock()
	s.groupMu.Lock()
	defer s.groupMu.Unlock()
	return s.withTx(func() error {
		if r, ok := s.mutator.(interface{ Reset() }); ok {
			r.Reset()
		}
		var errs []error
		if s.store != nil {
			if err := s.store.Clear(); err != nil {
				errs = append(errs, err)
			}
		}
		if s.groups != nil {
			if err := s.groups.Clear(); err != nil {
				errs = append(errs, err)
			}
		}
		return errors.Join(errs...)
	})
}

// ReloadFromDisk reloads subscriptions, aggregate groups, happ keys, and the
// 13-subscriptions.json adapter slot from disk after a snapshot or saved-config
// restore.
func (s *Service) ReloadFromDisk(configDir string) error {
	s.createMu.Lock()
	defer s.createMu.Unlock()
	s.groupMu.Lock()
	defer s.groupMu.Unlock()
	return s.withTx(func() error {
		var errs []error
		if s.store != nil {
			if err := s.store.Reload(); err != nil {
				errs = append(errs, err)
			}
		}
		if s.groups != nil {
			if err := s.groups.Reload(); err != nil {
				errs = append(errs, err)
			}
		}
		if err := s.LoadHappKeys(); err != nil {
			errs = append(errs, err)
		}
		if configDir != "" {
			if rl, ok := s.mutator.(interface{ ReloadFromDisk(string) error }); ok {
				if err := rl.ReloadFromDisk(configDir); err != nil {
					errs = append(errs, err)
				}
			}
		}
		return errors.Join(errs...)
	})
}

// Delete tears down a subscription unconditionally: the NDMS ProxyN, mixed
// inbound, selector outbound, route rule, and per-member outbounds are all
// removed. ConfigMutator errors are non-blocking — sing-box config may have
// drifted; the subscription row still gets removed from storage so the user
// is not stuck with an undeletable entry.
func (s *Service) Delete(ctx context.Context, id string) error {
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()
	return s.deleteLocked(ctx, id)
}

// deleteLocked is the lock-free body of Delete. Callers MUST already hold
// the per-subscription mutex. Used by RemoveMember to drop a subscription
// when its last member is taken out (caller already holds the lock).
func (s *Service) deleteLocked(ctx context.Context, id string) error {
	sub, err := s.store.Get(id)
	if err != nil {
		return err
	}

	// Сводные группы: убрать ID подписки из useSubscriptionIds ДО пересборки
	// групп (stageGroups в reloadWithGroups), иначе группы утащат в конфиг
	// ссылки на только что снятые member-outbound'ы. Сами группы остаются.
	if s.groups != nil {
		if err := s.groups.RemoveSubscriptionRef(id); err != nil {
			s.logWarn("subscription-delete", id, "failed to drop id from aggregate groups: "+err.Error())
		}
	}

	// RemoveProxy — сетевой вызов к NDMS; выполняем ДО txMu-секции, чтобы не
	// держать общий транзакционный мьютекс во время I/O. Ошибка не блокирует
	// удаление (как и раньше) — осиротевший ProxyN подберёт cleanup-свип.
	if sub.ProxyIndex >= 0 {
		if err := s.mutator.RemoveProxy(ctx, sub.ProxyIndex, sub.Label); err != nil {
			s.store.UpdateState(id, RefreshResult{When: time.Now(), Err: err})
		}
	}
	// Teardown-мутации и коммит — одна txMu-секция: иначе параллельная
	// операция могла бы закоммитить/откатить наш полу-staged teardown.
	if err := s.withTx(func() error {
		s.mutator.RemoveRouteRule(sub.InboundTag, sub.SelectorTag)
		s.mutator.RemoveInbound(sub.InboundTag)
		s.mutator.RemoveOutbound(sub.SelectorTag)
		for _, m := range sub.MemberTags {
			s.mutator.RemoveOutbound(m)
		}
		for _, t := range slotOrphans(sub, s.mutator.DeclaredOutboundTags(), sub.MemberTags, sub.OrphanTags) {
			s.mutator.RemoveOutbound(t)
		}
		return s.reloadWithGroups(ctx)
	}); err != nil {
		return fmt.Errorf("subscription: delete reload: %w", err)
	}
	return s.store.Delete(id)
}

// replaceTag patches the "tag" field of a JSON-encoded outbound to match the
// stable tag we're committing under.
func replaceTag(raw []byte, tag string) []byte {
	var ob map[string]any
	_ = json.Unmarshal(raw, &ob)
	ob["tag"] = tag
	out, _ := json.Marshal(ob)
	return out
}

// toMemberInfo extracts user-facing metadata from a parsed outbound so the
// UI can render protocol, server:port, transport, and security badges without
// re-parsing the raw JSON on every render.
func toMemberInfo(tag string, p vlink.ParsedOutbound) MemberInfo {
	mi := MemberInfo{
		Tag:      tag,
		Label:    p.Label,
		Protocol: p.Protocol,
		Server:   p.Server,
		Port:     p.Port,
	}
	var ob map[string]any
	if json.Unmarshal(p.Outbound, &ob) != nil {
		return mi
	}
	if tr, ok := ob["transport"].(map[string]any); ok {
		if t, ok := tr["type"].(string); ok {
			mi.Transport = t
		}
	}
	mi.TransportKey = transportKey(ob)
	if r, ok := ob["realm"].(map[string]any); ok {
		mi.RealmID, _ = r["realm_id"].(string)
	}
	if tls, ok := ob["tls"].(map[string]any); ok {
		if serverName, ok := tls["server_name"].(string); ok {
			mi.SNI = strings.TrimSpace(serverName)
		}
		if _, hasReality := tls["reality"]; hasReality {
			mi.Security = "reality"
		} else if enabled, _ := tls["enabled"].(bool); enabled {
			mi.Security = "tls"
		}
	}
	return mi
}

// ListActiveMemberTags returns the active member tag of every enabled
// subscription whose ActiveMember is set. Used by DelayChecker so the
// active outbound of each subscription gets the same periodic latency
// probe as regular sing-box tunnels.
func (s *Service) ListActiveMemberTags() []string {
	subs := s.store.List()
	out := make([]string, 0, len(subs))
	for _, sub := range subs {
		if !sub.Enabled || sub.ActiveMember == "" {
			continue
		}
		out = append(out, sub.ActiveMember)
	}
	return out
}

// === Helpers used by REST handlers (B-Task 5) ===

func (s *Service) List() []Subscription                 { return s.store.List() }
func (s *Service) Get(id string) (*Subscription, error) { return s.store.Get(id) }
func (s *Service) Update(id string, patch UpdatePatch) (*Subscription, error) {
	return s.update(context.Background(), id, patch)
}
func (s *Service) update(ctx context.Context, id string, patch UpdatePatch) (*Subscription, error) {
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()
	current, err := s.store.Get(id)
	if err != nil {
		return nil, err
	}
	if patch.ExpectedBind != nil && current.BindInterface != *patch.ExpectedBind {
		return nil, uplink.ErrConflict
	}
	if patch.UplinkBinding != nil && *patch.UplinkBinding != nil {
		if err := (*patch.UplinkBinding).Validate(); err != nil {
			return nil, err
		}
		if patch.BindInterface == nil || *patch.BindInterface != (*patch.UplinkBinding).Device {
			return nil, fmt.Errorf("strict uplink binding must match subscription device")
		}
	}
	// Взаимоисключаемость bindInterface и detour в одном патче + автоматическая
	// очистка второго поля при смене режима выхода.
	if patch.BindInterface != nil && patch.Detour != nil {
		if strings.TrimSpace(*patch.BindInterface) != "" && strings.TrimSpace(*patch.Detour) != "" {
			return nil, fmt.Errorf("%w: нельзя одновременно указать исходящий интерфейс и каскадный туннель (detour)", ErrInvalidInput)
		}
	}
	if patch.Detour != nil && strings.TrimSpace(*patch.Detour) != "" && patch.BindInterface == nil {
		empty := ""
		patch.BindInterface = &empty
	}
	if patch.BindInterface != nil && strings.TrimSpace(*patch.BindInterface) != "" && patch.Detour == nil {
		empty := ""
		patch.Detour = &empty
	}
	effBind := current.BindInterface
	if patch.BindInterface != nil {
		effBind = strings.TrimSpace(*patch.BindInterface)
	}
	effDetour := current.Detour
	if patch.Detour != nil {
		effDetour = strings.TrimSpace(*patch.Detour)
	}
	effFetch := current.FetchViaEgress
	if patch.FetchViaEgress != nil {
		effFetch = *patch.FetchViaEgress
	}
	if effBind == "" && effDetour == "" {
		if effFetch {
			falseVal := false
			patch.FetchViaEgress = &falseVal
		}
	} else if effFetch && strings.HasPrefix(effDetour, "awg3-") {
		return nil, fmt.Errorf("%w: загрузка URL подписки через AWG3 не поддерживается", ErrInvalidInput)
	}
	// An explicit manual bind or detour change relinquishes strict ownership. If a
	// fallback policy is still enabled, its controller observes the changed
	// device and reports conflict instead of undoing the user's choice.
	if current.UplinkBinding != nil && patch.UplinkBinding == nil &&
		((patch.BindInterface != nil && strings.TrimSpace(*patch.BindInterface) != current.BindInterface) ||
			(patch.Detour != nil && strings.TrimSpace(*patch.Detour) != "" && strings.TrimSpace(*patch.Detour) != current.Detour)) {
		var clear *uplink.Binding
		patch.UplinkBinding = &clear
	}
	releaseUplink := current.UplinkBinding != nil && patch.UplinkBinding != nil && *patch.UplinkBinding == nil
	// Source-type guard: URL-backed and inline subscriptions stay on
	// their original source for life. Reject patches that would clear
	// a URL (would make a URL-backed sub source-less) or that would
	// add a URL to an inline or file sub (would dual-source it). Inline body
	// is not in UpdatePatch at all, so the reverse direction is
	// unreachable from API.
	if patch.URL != nil {
		newURL := *patch.URL
		if current.IsFile() {
			return nil, fmt.Errorf("%w: cannot add URL to a file subscription", ErrInvalidInput)
		}
		if current.IsInline() {
			return nil, fmt.Errorf("%w: cannot add URL to an inline subscription", ErrInvalidInput)
		}
		if newURL == "" {
			return nil, fmt.Errorf("%w: cannot clear URL after creation", ErrInvalidInput)
		}
	}
	// Тот же дефолт, что в Create: файловая подписка без label рисует пустой
	// заголовок карточки (везде label || url, а url у неё пуст), а инпут
	// настроек стирание не запрещает. Для URL/inline пустой label допустим —
	// там фолбэк на url работает.
	if patch.Label != nil && strings.TrimSpace(*patch.Label) == "" && current.IsFile() {
		base := filepath.Base(current.Path)
		patch.Label = &base
	}
	// Валидация regex-фильтров ДО записи в store: битый шаблон не должен
	// сохраниться (refresh падал бы на каждом цикле). Компилируем итоговую
	// пару (patch-значение либо текущее) — ошибка одного поля не должна
	// маскироваться валидностью другого.
	filterChanged := false
	if patch.FilterInclude != nil || patch.FilterExclude != nil {
		newInclude, newExclude := current.FilterInclude, current.FilterExclude
		if patch.FilterInclude != nil {
			newInclude = *patch.FilterInclude
		}
		if patch.FilterExclude != nil {
			newExclude = *patch.FilterExclude
		}
		if _, err := CompileMemberFilter(newInclude, newExclude); err != nil {
			return nil, fmt.Errorf("subscription: %w", err)
		}
		filterChanged = newInclude != current.FilterInclude || newExclude != current.FilterExclude
	}

	bindChanged := false
	if patch.BindInterface != nil {
		newBind := strings.TrimSpace(*patch.BindInterface)
		patch.BindInterface = &newBind
		bindChanged = newBind != current.BindInterface
		if bindChanged && newBind != "" {
			if err := validateBindInterfaceOptional(ctx, s.bindValidator, newBind); err != nil {
				return nil, fmt.Errorf("subscription: %w", err)
			}
		}
	}

	detourChanged := false
	clearDetour := false
	if patch.Detour != nil {
		newDetour := strings.TrimSpace(*patch.Detour)
		patch.Detour = &newDetour
		detourChanged = newDetour != current.Detour
		clearDetour = detourChanged && newDetour == ""
		if detourChanged && newDetour != "" {
			sourceTags := append([]string{current.SelectorTag}, current.MemberTags...)
			if err := validateDetourOptional(ctx, s.detourValidator, sourceTags, newDetour); err != nil {
				return nil, fmt.Errorf("subscription: %w", err)
			}
		}
	}

	mlkemChanged := patch.MLKEMOff != nil && *patch.MLKEMOff != current.MLKEMOff
	mlkemRestore := mlkemChanged && !*patch.MLKEMOff

	modeChanged := patch.Mode != nil || patch.URLTest != nil
	if patch.UplinkBinding != nil {
		bindChanged = true
	}
	enabledChanged := patch.Enabled != nil && *patch.Enabled != current.Enabled

	// Снимок прежних настроек для отката, если применение упадёт (#709).
	// URLTest здесь несёт семантику UpdatePatch «nil = не трогать»: если у
	// подписки его не было, откат вернёт Mode, а осиротевший urltest-конфиг
	// останется — в режиме selector он не читается.
	rollbackPatch := UpdatePatch{
		UplinkBinding:  &current.UplinkBinding,
		FilterInclude:  &current.FilterInclude,
		FilterExclude:  &current.FilterExclude,
		BindInterface:  &current.BindInterface,
		Detour:         &current.Detour,
		FetchViaEgress: &current.FetchViaEgress,
		MLKEMOff:       &current.MLKEMOff,
		Mode:           &current.Mode,
		URLTest:        current.URLTest,
		Enabled:        &current.Enabled,
		Label:          &current.Label,
	}
	// Label ProxyN-подписки — его description на роутере: в store он пишется
	// только после того, как роутер его принял, иначе store и роутер
	// разошлись бы, и владение по description сочло бы ProxyN чужим (F577).
	var proxyLabel *string
	if patch.Label != nil && s.proxyEnabled() && current.ProxyIndex >= 0 {
		proxyLabel, patch.Label = patch.Label, nil
	}
	sub, err := s.store.Update(id, patch)
	if err != nil {
		return nil, err
	}

	rollback := func(err error, action string) (*Subscription, error) {
		if _, rbErr := s.store.Update(id, rollbackPatch); rbErr != nil {
			s.logWarn("subscription-update", id, "failed to restore previous settings after failed "+action+": "+rbErr.Error())
		} else {
			s.logWarn("subscription-update", id, "settings change rolled back ("+action+" failed): "+err.Error())
		}
		return current, fmt.Errorf("subscription: применение настроек: %w", err)
	}

	if (detourChanged || enabledChanged) && s.graphChecker != nil {
		if cErr := s.graphChecker(s.DesiredDetourOverrides()); cErr != nil {
			return rollback(cErr, "graph check")
		}
	}

	// Смена фильтра требует полной ре-материализации набора серверов:
	// URL-подписка — обычный refresh (fetch + diff + rebuild), inline —
	// принудительный re-parse сохранённого paste-тела (обход short-circuit).
	// refresh сам пересобирает group outbound, поэтому mode-ветка ниже
	// в этом случае не нужна.
	if filterChanged {
		forceReparse := sub.IsInline()
		if _, err := s.refreshLockedOpts(context.Background(), id, forceReparse); err != nil {
			return rollback(err, "refresh")
		}
		sub, err = s.store.Get(id)
		if err != nil {
			return nil, err
		}
	} else if bindChanged || detourChanged || mlkemChanged {
		// Ре-материализация из уже сохранённых членов БЕЗ fetch и re-parse: так
		// можно переключить uplink, когда текущий интернет лежит (#709), а у
		// inline не теряются добавленные вручную серверы (F769). Смена mode в
		// том же сохранении едет одной транзакцией и одним SIGHUP — иначе на
		// одно нажатие «Сохранить» приходилось два.
		//
		// Снятие запрета MLKEM — сначала refresh: только источник знает, прислал
		// ли явный отказ сам провайдер. Источник лежит — флаг снимается с
		// сохранённых тел, а провайдерский вернёт следующий refresh: снять опцию
		// должно быть можно и без него. У inline refresh нет: флаг из вставленной
		// ссылки снимается вместе с остальными.
		refreshed := false
		if mlkemRestore && !sub.IsInline() {
			if _, err := s.refreshLockedOpts(context.Background(), id, false); err != nil {
				s.logWarn("subscription-update", id, "refresh after MLKEM opt-out removed failed, clearing stored members: "+err.Error())
			} else {
				refreshed = true
			}
		}
		if !refreshed {
			if err := s.rematerializeMembersBind(ctx, sub, modeChanged || sub.UplinkBinding != nil || releaseUplink, mlkemRestore, releaseUplink, clearDetour); err != nil {
				return rollback(err, "rematerialize")
			}
		}
		sub, err = s.store.Get(id)
		if err != nil {
			return nil, err
		}
	} else if modeChanged {
		// Mode / urltest config changes require a fresh group outbound in
		// sing-box config and a SIGHUP so the new wrapper takes effect.
		// URL / headers / refresh-cadence only mutate metadata.
		// Label changes mutate store AND must propagate to NDMS Proxy
		// description so the rename is visible in the router UI.
		// Stage + Reload — одна txMu-секция (общий батч адаптера).
		if err := s.withTx(func() error {
			if err := s.stageGroupRebuild(ctx, sub); err != nil {
				return err
			}
			if err := s.reloadWithGroups(context.Background()); err != nil {
				return fmt.Errorf("reload after mode change: %w", err)
			}
			return nil
		}); err != nil {
			return rollback(err, "mode change")
		}
	} else if enabledChanged {
		// Включение/выключение подписки меняет состав сводных групп:
		// resolveGroupTags пропускает выключенные подписки, так что без
		// пересборки группы продолжали бы маршрутизировать через членов
		// выключенной подписки (или не подхватывали бы включённую) до
		// первого несвязанного reload. Для самой подписки enabled остаётся
		// метаданными (её селектор в конфиге не трогаем — прежнее поведение).
		if err := s.withTx(func() error { return s.reloadWithGroups(context.Background()) }); err != nil {
			return rollback(err, "enabled change")
		}
	}
	if proxyLabel != nil {
		// EnsureProxy обновляет description ProxyN на месте. Отказ — Label в
		// store остаётся прежним (ошибка наверх, UI покажет); частично
		// применённое повтор примет: EnsureProxy признаёт и прежний, и новый.
		// Слот занят чужим — на роутере переименовывать нечего, Label пишется.
		// Skipped when the toggle is off or the subscription has no ProxyN
		// (created while off): the label goes in with the patch.
		err := s.mutator.EnsureProxy(context.Background(), sub.ProxyIndex, int(sub.ListenPort), *proxyLabel, current.Label)
		if errors.Is(err, singbox.ErrProxyForeign) {
			s.logWarn("subscription-update", id, "proxy description not synced: "+err.Error())
		} else if err != nil {
			return sub, fmt.Errorf("sync proxy description: %w", err)
		}
		if sub, err = s.store.Update(id, UpdatePatch{Label: proxyLabel}); err != nil {
			return nil, err
		}
	}
	return sub, nil
}

func (s *Service) rematerializeMembersBind(ctx context.Context, sub *Subscription, rebuildGroup, clearMLKEM, releaseUplink, clearDetour bool) error {
	return s.withTx(func() error {
		if err := s.stageMemberRematerialize(ctx, sub, rebuildGroup, clearMLKEM, releaseUplink, clearDetour); err != nil {
			// Откат настроек в Update трогает только store: батч с частично
			// обновлёнными телами иначе закоммитил бы следующий Reload.
			s.mutator.Rollback()
			return err
		}
		return s.reloadWithGroups(ctx)
	})
}

// stageMemberRematerialize переписывает тела из уже сохранённых. Кроме состава
// обходит и сирот, оставленных в слоте ссылкой другого слота (F761): без
// fetch их тела обновить больше некому, а у inline refresh не приходит вовсе.
func (s *Service) stageMemberRematerialize(ctx context.Context, sub *Subscription, rebuildGroup, clearMLKEM, releaseUplink, clearDetour bool) error {
	tagSet := make(map[string]bool, len(sub.MemberTags))
	for _, tag := range sub.MemberTags {
		tagSet[tag] = true
	}
	for _, tag := range slotOrphans(sub, s.mutator.DeclaredOutboundTags(), sub.MemberTags, nil) {
		tagSet[tag] = true
	}
	effectiveDetour, degraded, _ := s.resolveEffectiveDetour(ctx, sub.Detour)
	if degraded {
		clearDetour = true
	}
	for _, ob := range s.mutator.SubscriptionOutbounds() {
		tag, _ := ob["tag"].(string)
		if !tagSet[tag] {
			continue
		}
		if releaseUplink {
			ob = releaseUplinkDialFields(ob)
		}
		raw, err := json.Marshal(ob)
		if err != nil {
			return fmt.Errorf("marshal outbound %s: %w", tag, err)
		}
		if clearMLKEM {
			raw = clearRealityMLKEM(raw)
		}
		jsonWithTag := materializeMemberOutboundWithEgress(raw, tag, sub.BindInterface, effectiveDetour, clearDetour, sub.MLKEMOff, s.logWarn)
		if err := s.mutator.UpdateOutbound(tag, jsonWithTag); err != nil {
			return err
		}
	}
	if sub.ListenPort != 0 {
		if degraded {
			_ = s.mutator.AddRouteRule(BuildRejectRouteRule(sub.InboundTag))
		} else {
			_ = s.mutator.AddRouteRule(BuildRouteRule(sub.InboundTag, sub.SelectorTag))
		}
	}
	if rebuildGroup || sub.Detour != "" || clearDetour || sub.UplinkBinding != nil || releaseUplink {
		return s.stageGroupRebuild(ctx, sub)
	}
	return nil
}

// stageGroupRebuild пересобирает group outbound подписки в открытом батче
// (без reload — его делает вызывающий, чтобы SIGHUP был один на операцию).
func (s *Service) stageGroupRebuild(ctx context.Context, sub *Subscription) error {
	_, degraded, _ := s.resolveEffectiveDetour(ctx, sub.Detour)
	if err := s.mutator.AddOutbound(sub.SelectorTag, BuildGroupOutboundWithCascade(*sub, sub.MemberTags, sub.ActiveMember, degraded)); err != nil {
		return fmt.Errorf("rebuild group outbound: %w", err)
	}
	return nil
}

// ErrActiveMemberOnURLTest is returned by SetActiveMember when the
// caller tries to pin a member on an auto-select subscription (urltest,
// fallback). Sing-box's Clash-compat API only exposes
// member-selection on `selector` outbounds — auto-select groups and reject the switch with a runtime
// error. Callers (HTTP handlers) should map this to 409 Conflict so the
// UI can hide the picker rather than spam errors.
var ErrActiveMemberOnURLTest = errors.New("subscription: SetActiveMember not supported in auto-select modes")

// SetActiveMember updates the selector's "default" pointer to memberTag.
// It persists the active member in the store and in the slot file (no
// reload), then hits the Clash API for an instant runtime switch — no SIGHUP,
// no connection drop.
func (s *Service) SetActiveMember(ctx context.Context, id, memberTag string) error {
	s.logInfo("subscription-active-member", id, "set requested: "+memberTag)
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()

	sub, err := s.store.Get(id)
	if err != nil {
		return err
	}
	if sub.EffectiveMode().AutoSelect() {
		return ErrActiveMemberOnURLTest
	}
	found := false
	for _, m := range sub.MemberTags {
		if m == memberTag {
			found = true
			break
		}
	}
	if !found {
		return fmt.Errorf("member %q not in subscription", memberTag)
	}

	// Persist the choice in the store — the source of truth for the active
	// member; refresh rebuilds selector.default from it (F424).
	if err := s.store.SetActiveMember(id, memberTag); err != nil {
		return err
	}
	// И в файл слота — без проверки и reload: иначе рестарт sing-box или ребут
	// до ближайшего refresh поднимал подписку на прежнем сервере, хотя UI
	// показывает новый (F427). Отказ записи не фатален: store уже держит выбор,
	// refresh его применит.
	if err := s.mutator.PersistSelectorDefault(sub.SelectorTag, memberTag); err != nil {
		s.logWarn("subscription-active-member", id, "persist selector default failed: "+err.Error())
	}

	// Switch the live selector via the Clash API — instant, no SIGHUP, no
	// connection drop. If clash is unreachable (sing-box not running) we return
	// the error, but the store already holds the new active member.
	if err := s.mutator.SelectClashProxy(sub.SelectorTag, memberTag); err != nil {
		s.logWarn("subscription-active-member", id, "clash switch failed: "+err.Error())
		return fmt.Errorf("subscription: clash select: %w", err)
	}

	s.logInfo("subscription-active-member", id, "set to "+memberTag)
	return nil
}

// ErrManualMemberOnURLSub is returned by AddManualMember / RemoveMember
// when called on a URL-backed (non-inline) subscription. Manual member
// CRUD is currently scoped to inline subscriptions because the URL diff
// pipeline owns the truth of which members exist; mixing manual entries
// in would race the next refresh.
var ErrManualMemberOnURLSub = errors.New("subscription: member CRUD is only allowed on inline subscriptions")

// ErrExcludeOnInline is returned by ExcludeMembers when called on an inline
// subscription. Exclusion survives refresh by keeping the member in the URL
// diff truth but skipping materialization — inline subs have no refresh truth,
// so inline removal uses RemoveMember (destructive) instead.
var ErrExcludeOnInline = errors.New("subscription: exclude is only allowed on URL subscriptions")

// ErrAllMembersExcluded is returned by ExcludeMembers when excluding the given
// tags would leave the subscription with no active members. At least one member
// must remain so the selector has something to route to.
var ErrAllMembersExcluded = errors.New("subscription: cannot exclude all members; at least one must remain active")

// ErrAllMembersFiltered возвращается applyDiff, когда regex-фильтр вместе с
// исключениями скрывает все серверы подписки. Проверяется ДО первой мутации
// (батч остаётся чистым); HTTP-обработчики маппят через errors.Is на 409
// ALL_MEMBERS_FILTERED — зеркально ErrAllMembersExcluded.
var ErrAllMembersFiltered = errors.New("subscription: фильтр и исключения скрывают все серверы подписки; ослабьте фильтр в настройках")

// ErrInvalidInput wraps refusals caused by the caller's payload: a create
// without a source or with two of them, a patch that would add a URL to a
// non-URL subscription or clear the URL of a URL-backed one. HTTP handlers
// map it via errors.Is to 400 INVALID_INPUT instead of 500 (F425).
var ErrInvalidInput = errors.New("subscription: invalid input")

// ErrValidation wraps subscription-save failures produced by the Pass-2
// `sing-box check` gate when the merged config is rejected. Callers can
// use errors.Is to surface a 422 instead of 500 — the user's payload is
// the problem, not the daemon.
var ErrValidation = errors.New("subscription: validation failed")

// Маркеры текста LastError, по которым MCP различает вид отказа обновления
// (localdeps.lastErrorKind). Константы, а не договорённость о формулировке:
// правка текста здесь же правит и классификатор (MC14).
const (
	EmptyFeedMarker    = "подписка пуста"
	NoValidLinksMarker = "ни одной валидной ссылки"
)

// ErrShareLinkInvalid is returned when AddManualMember could not parse
// the supplied share-link into exactly one outbound.
var ErrShareLinkInvalid = errors.New("subscription: share-link did not parse to a single outbound")

// ErrMemberDuplicate is returned when AddManualMember is given a server the
// subscription already has: same outbound body by the widest identity key
// (credentials, cipher and ports included), or, for a member without a body
// in the config slot, the same metadata.
var ErrMemberDuplicate = errors.New("subscription: member already exists")

// ErrMemberNotFound is returned by RemoveMember when the supplied tag
// does not match any of the subscription's current members.
var ErrMemberNotFound = errors.New("subscription: member not found")

// AddManualMember parses a single share-link, validates it, and adds it
// to an inline subscription as a new member. Adding a server the
// subscription already has short-circuits with ErrMemberDuplicate.
//
// On selector-mode subs the new member becomes available for picking;
// on urltest-mode subs it joins the auto-test pool. Active member is
// preserved (caller chooses whether to switch).
func (s *Service) AddManualMember(ctx context.Context, id, shareLink string) (*Subscription, error) {
	s.logInfo("subscription-member-add", id, "add requested")
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()

	sub, err := s.store.Get(id)
	if err != nil {
		return nil, err
	}
	if !sub.IsInline() {
		return nil, ErrManualMemberOnURLSub
	}

	parsed := vlink.ParseBatch([]string{shareLink})
	if len(parsed.Outbounds) != 1 {
		return nil, ErrShareLinkInvalid
	}
	parts := partitionParsedOutbounds(sub.ID, parsed.Outbounds)
	s.logPartitionResult(sub.ID, parts)
	if len(parts.Valid) == 0 {
		rejected := appendRejectedUnique(sub.RejectedMembers, parts.Rejected...)
		info := mergeInfoItems(sub.InfoItems, filterDismissedInfo(parts.Info, sub.DismissedInfoIDs))
		if len(rejected) == len(sub.RejectedMembers) && len(info) == len(sub.InfoItems) {
			if len(parts.Rejected) > 0 {
				return nil, fmt.Errorf("subscription: %s", parts.Rejected[0].Reason)
			}
			if len(parts.Info) > 0 {
				return nil, errors.New("subscription: info banner (not a server); use «Перенести в info» after refresh or add a valid share-link")
			}
			return nil, ErrShareLinkInvalid
		}
		if err := s.store.SetRejectedAndInfo(id, rejected, info); err != nil {
			return nil, err
		}
		updated, err := s.store.Get(id)
		if err != nil {
			return nil, err
		}
		s.logInfo("subscription-member-add", id, fmt.Sprintf("stored extras rejected=%d info=%d (no valid member)", len(parts.Rejected), len(parts.Info)))
		return updated, nil
	}
	out := parts.Valid[0]
	// Набор для chooseKeys недоступен, поэтому тег считаем по самому широкому
	// ключу: два эндпоинта одного сервера, различающиеся только транспортом
	// (issue #625), логином при общем пароле (F734), шифром (F737) или портами
	// (F738/F739), обязаны получить РАЗНЫЕ теги, иначе второй outbound
	// перезаписал бы первый.
	//
	// Повтор ловим по телам существующих членов из слота конфига — тем же
	// широким ключом, с учётными данными. Их теги могли быть посчитаны на
	// любом уровне ключа, поэтому сравниваются тела, а не теги. Члена без
	// тела в слоте (сброшен flush'ем) сравниваем по метаданным, как раньше:
	// TransportKey закрывает разные ws-пути, у записей до появления поля он
	// пуст — для них грубое сравнение, иначе точный повтор проскочил бы.
	keys := keysOf(out)
	tag := stableTagFromKey(sub.ID, keys.ports)
	mi := toMemberInfo(tag, out)
	bodies := make(map[string]map[string]any)
	for _, ob := range s.mutator.SubscriptionOutbounds() {
		bodies[outboundTag(ob)] = ob
	}
	for _, existing := range sub.Members {
		if ob, ok := bodies[existing.Tag]; ok {
			if keysFromOutbound(existing.Protocol, existing.Server, existing.Port, ob).ports == keys.ports {
				return nil, ErrMemberDuplicate
			}
			continue
		}
		if existing.Server != mi.Server || existing.Port != mi.Port ||
			existing.Protocol != mi.Protocol || existing.SNI != mi.SNI {
			continue
		}
		if existing.TransportKey != "" && existing.TransportKey != mi.TransportKey {
			continue
		}
		return nil, ErrMemberDuplicate
	}
	// Тот же тег при других метаданных — коллизия 4-байтового хэша тега:
	// AddOutbound пишет по тегу и молча перезаписал бы чужой сервер (F733).
	if slices.Contains(sub.MemberTags, tag) {
		return nil, fmt.Errorf("%w: tag %s collides with an existing member", ErrMemberDuplicate, tag)
	}

	// Fail-closed write order: mutate sing-box config (idempotent
	// upserts) BEFORE persisting to storage. If either AddOutbound
	// call fails, roll back any partial config change so storage and
	// sing-box stay aligned.
	newTags := append([]string{}, sub.MemberTags...)
	newTags = append(newTags, tag)
	subForBuild := *sub
	subForBuild.MemberTags = newTags
	effectiveDetour, degraded, _ := s.resolveEffectiveDetour(ctx, sub.Detour)
	groupBody := BuildGroupOutboundWithCascade(subForBuild, newTags, sub.ActiveMember, degraded)

	// Stage-мутации, запись в store и Reload — одна txMu-секция: общий батч
	// адаптера не должен коммититься/откатываться параллельной операцией
	// между нашим staging и нашим Reload.
	if err := s.withTx(func() error {
		if err := s.mutator.AddOutbound(tag, materializeMemberOutboundWithEgress(out.Outbound, tag, sub.BindInterface, effectiveDetour, degraded, sub.MLKEMOff, s.logWarn)); err != nil {
			s.logWarn("subscription-member-add", id, "failed to add outbound: "+err.Error())
			return fmt.Errorf("add outbound: %w", err)
		}
		if err := s.mutator.AddOutbound(sub.SelectorTag, groupBody); err != nil {
			// Rollback the partial member add. If rollback itself fails
			// the config slot now contains an unreferenced member outbound
			// (sing-box runs fine, but no code path will reap it). Surface
			// that explicitly so the caller can advise a full subscription
			// refresh/delete to clean the slot.
			if rbErr := s.mutator.RemoveOutbound(tag); rbErr != nil {
				s.logWarn("subscription-member-add", id, "failed to rebuild selector and rollback member outbound")
				return fmt.Errorf("rebuild group outbound: %w (rollback also failed, leaving orphan outbound %q in sing-box config: %v)", err, tag, rbErr)
			}
			s.logWarn("subscription-member-add", id, "failed to rebuild selector outbound: "+err.Error())
			return fmt.Errorf("rebuild group outbound: %w", err)
		}

		newMembers := append([]MemberInfo{}, sub.Members...)
		newMembers = append(newMembers, toMemberInfo(tag, out))
		rejected := appendRejectedUnique(sub.RejectedMembers, parts.Rejected...)
		info := mergeInfoItems(sub.InfoItems, filterDismissedInfo(parts.Info, sub.DismissedInfoIDs))
		if err := s.store.SetMembersExtras(id, newMembers, sub.OrphanTags, rejected, info, nil, sub.FilteredMembers); err != nil {
			return err
		}

		// Запись подписки — к прежнему составу, когда новый член в конфиг не
		// попал: иначе UI показал бы сервер, которого в селекторе нет, а выбор
		// его падал бы на Clash (F652).
		restore := func() error {
			return s.store.SetMembersExtras(id, sub.Members, sub.OrphanTags, sub.RejectedMembers, sub.InfoItems, sub.ExcludedMembers, sub.FilteredMembers)
		}
		if err := s.reloadWithGroups(ctx); err != nil {
			// Адаптер откатил пакет к снимку — без члена.
			s.logWarn("subscription-member-add", id, "reload failed: "+err.Error())
			if rErr := restore(); rErr != nil {
				return fmt.Errorf("reload: %w (store rollback: %v)", err, rErr)
			}
			return fmt.Errorf("reload: %w", err)
		}
		// Flush мог отбросить сервер (тег сборки, отказ sing-box check) и снять
		// ссылки на него. Сверка — та же, что у Refresh (filterDeclaredMembers:
		// пустой список объявленных — «неизвестно», не сверяем).
		declared := make(map[string]bool)
		for _, t := range s.mutator.DeclaredOutboundTags() {
			declared[t] = true
		}
		if _, dropped := filterDeclaredMembers(newMembers, declared); slices.Contains(dropped, tag) {
			if err := restore(); err != nil {
				return err
			}
			s.logWarn("subscription-member-add", id, "member dropped by validation: "+tag)
			return fmt.Errorf("%w: сервер отброшен при применении конфигурации sing-box", ErrValidation)
		}
		return nil
	}); err != nil {
		return nil, err
	}
	updated, err := s.store.Get(id)
	if err != nil {
		s.logWarn("subscription-member-add", id, "post-add read failed: "+err.Error())
		return nil, err
	}
	s.logInfo("subscription-member-add", id, "member added: "+tag)
	return updated, nil
}

// RemoveMember drops a single member from an inline subscription. When
// the removed member is the last one, the entire subscription tears
// down (proxy/inbound/selector teardown) — there is no meaningful empty
// subscription. When the removed member was the active selector member,
// the active selector is auto-bumped to the next remaining member and a
// Clash API switch is issued so traffic does not stall on a dangling
// reference.
//
// Returns (nil, nil) when the subscription was deleted (last-member case);
// returns (updatedSub, nil) otherwise.
func (s *Service) RemoveMember(ctx context.Context, id, memberTag string) (*Subscription, error) {
	s.logInfo("subscription-member-remove", id, "remove requested: "+memberTag)
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()

	sub, err := s.store.Get(id)
	if err != nil {
		return nil, err
	}
	if !sub.IsInline() {
		return nil, ErrManualMemberOnURLSub
	}

	idx := -1
	for i, m := range sub.Members {
		if m.Tag == memberTag {
			idx = i
			break
		}
	}
	if idx < 0 {
		return nil, ErrMemberNotFound
	}

	// Last member → full subscription teardown.
	if len(sub.Members) == 1 {
		if err := s.deleteLocked(ctx, id); err != nil {
			s.logWarn("subscription-member-remove", id, "last-member delete failed: "+err.Error())
			return nil, err
		}
		s.logInfo("subscription-member-remove", id, "removed last member, subscription deleted")
		return nil, nil
	}

	// Fail-closed: rebuild the selector pointing at the SHRUNK member
	// list FIRST. If that AddOutbound fails, the original member outbound
	// is still in config and the original selector is unchanged — no
	// orphan, no storage write happened, caller can retry safely.
	newTags := append([]string{}, sub.MemberTags[:idx]...)
	newTags = append(newTags, sub.MemberTags[idx+1:]...)
	newActive := sub.ActiveMember
	if newActive == memberTag {
		newActive = newTags[0] // SetMembers will mirror this; pre-compute for the rebuild
	}
	_, degraded, _ := s.resolveEffectiveDetour(ctx, sub.Detour)
	groupBody := BuildGroupOutboundWithCascade(*sub, newTags, newActive, degraded)

	// Stage + store + Reload — одна txMu-секция (общий батч адаптера).
	var updated *Subscription
	if err := s.withTx(func() error {
		if err := s.mutator.AddOutbound(sub.SelectorTag, groupBody); err != nil {
			s.logWarn("subscription-member-remove", id, "failed to rebuild selector outbound: "+err.Error())
			return fmt.Errorf("rebuild group outbound: %w", err)
		}

		// Selector now references newTags only; safe to drop the old member
		// outbound — кроме упомянутого в другом слоте: соседняя группа иначе
		// молча потеряла бы члена (F761), такой остаётся сиротой.
		if _, _, err := s.removeUnreferencedOrphans([]string{memberTag}); err != nil {
			s.logWarn("subscription-member-remove", id, "member outbound kept, other slots unreadable: "+err.Error())
		}

		newMembers := append([]MemberInfo{}, sub.Members[:idx]...)
		newMembers = append(newMembers, sub.Members[idx+1:]...)
		if err := s.store.SetMembers(id, newMembers, sub.OrphanTags); err != nil {
			return err
		}

		var err error
		updated, err = s.store.Get(id)
		if err != nil {
			return err
		}

		// SetMembers auto-bumps ActiveMember to the first remaining tag if
		// the prior active was removed. Mirror that to the live Clash API
		// for selector mode so connections don't stall on a missing tag.
		// urltest mode auto-routes by latency — Clash API is not used.
		if sub.ActiveMember == memberTag && updated.EffectiveMode() == ModeSelector && updated.ActiveMember != "" {
			_ = s.mutator.SelectClashProxy(updated.SelectorTag, updated.ActiveMember)
		}

		if err := s.reloadWithGroups(ctx); err != nil {
			s.logWarn("subscription-member-remove", id, "reload failed: "+err.Error())
			return fmt.Errorf("reload: %w", err)
		}
		return nil
	}); err != nil {
		return updated, err
	}
	s.logInfo("subscription-member-remove", id, "member removed: "+memberTag)
	return updated, nil
}

// ExcludeMembers помечает теги исключёнными: пересобирает селектор без них,
// снимает их outbounds, переносит в ExcludedTags/ExcludedMembers. Обратимо
// через RestoreMembers. Только для URL-подписок.
func (s *Service) ExcludeMembers(ctx context.Context, id string, tags []string) (*Subscription, error) {
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()

	sub, err := s.store.Get(id)
	if err != nil {
		return nil, err
	}
	if sub.IsInline() {
		return nil, ErrExcludeOnInline
	}
	exSet := make(map[string]bool, len(tags))
	for _, t := range tags {
		exSet[t] = true
	}

	keep := make([]MemberInfo, 0, len(sub.Members))
	moved := make([]MemberInfo, 0, len(tags))
	keepTags := make([]string, 0, len(sub.Members))
	for _, m := range sub.Members {
		if exSet[m.Tag] {
			moved = append(moved, m)
		} else {
			keep = append(keep, m)
			keepTags = append(keepTags, m.Tag)
		}
	}
	if len(moved) == 0 {
		return nil, ErrMemberNotFound
	}
	if len(keep) == 0 {
		return nil, ErrAllMembersExcluded
	}

	newActive := sub.ActiveMember
	if exSet[newActive] {
		newActive = keepTags[0]
	}

	_, degraded, _ := s.resolveEffectiveDetour(ctx, sub.Detour)

	// Stage + store + Reload — одна txMu-секция (общий батч адаптера).
	var updated *Subscription
	if err := s.withTx(func() error {
		// (1) fail-closed: пересобрать селектор на сокращённый набор ПЕРВЫМ.
		if err := s.mutator.AddOutbound(sub.SelectorTag, BuildGroupOutboundWithCascade(*sub, keepTags, newActive, degraded)); err != nil {
			return fmt.Errorf("rebuild group outbound: %w", err)
		}
		// (2) снять outbounds исключённых (идемпотентно) — кроме упомянутых в
		// других слотах: группа соседнего слота иначе молча потеряла бы члена
		// (F761). Такой остаётся в слоте сиротой; слоты не прочитаны — тоже.
		movedTags := make([]string, len(moved))
		for i, m := range moved {
			movedTags[i] = m.Tag
		}
		if _, _, err := s.removeUnreferencedOrphans(movedTags); err != nil {
			s.logWarn("subscription-exclude", id, "excluded outbounds kept, other slots unreadable: "+err.Error())
		}
		// (3) union ExcludedTags + ExcludedMembers, atomic store-write.
		excludedTags := append(append([]string{}, sub.ExcludedTags...), tags...)
		excludedMembers := append(append([]MemberInfo{}, sub.ExcludedMembers...), moved...)
		if err := s.store.MoveToExcluded(id, keep, excludedTags, excludedMembers); err != nil {
			return err
		}
		var err error
		updated, err = s.store.Get(id)
		if err != nil {
			return err
		}
		// (4) синхр. Clash для selector-режима, если active сдвинулся.
		if sub.ActiveMember != updated.ActiveMember && updated.EffectiveMode() == ModeSelector && updated.ActiveMember != "" {
			_ = s.mutator.SelectClashProxy(updated.SelectorTag, updated.ActiveMember)
		}
		if err := s.reloadWithGroups(ctx); err != nil {
			return fmt.Errorf("reload: %w", err)
		}
		return nil
	}); err != nil {
		return updated, err
	}
	return updated, nil
}

// RestoreMembers убирает теги из ExcludedTags и запускает refresh — вернувшиеся
// серверы материализуются. Стоимость = один обычный refresh (редкая операция).
func (s *Service) RestoreMembers(ctx context.Context, id string, tags []string) (*Subscription, error) {
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()

	sub, err := s.store.Get(id)
	if err != nil {
		return nil, err
	}
	rm := make(map[string]bool, len(tags))
	for _, t := range tags {
		rm[t] = true
	}
	newExcludedTags := make([]string, 0, len(sub.ExcludedTags))
	for _, t := range sub.ExcludedTags {
		if !rm[t] {
			newExcludedTags = append(newExcludedTags, t)
		}
	}
	newExcludedMembers := make([]MemberInfo, 0, len(sub.ExcludedMembers))
	for _, m := range sub.ExcludedMembers {
		if !rm[m.Tag] {
			newExcludedMembers = append(newExcludedMembers, m)
		}
	}
	if err := s.store.SetExcludedTags(id, newExcludedTags, newExcludedMembers); err != nil {
		return nil, err
	}
	if _, err := s.refreshLocked(ctx, id); err != nil {
		return nil, err
	}
	return s.store.Get(id)
}

// PreviewMember — display-метаданные одного сервера из read-only превью URL-подписки.
// Key — subID-независимый суффикс тега (узкий, либо расширенный при коллизии маскировки); по нему исключают при создании.
type PreviewMember struct {
	Key       string `json:"key"`
	Label     string `json:"label,omitempty"`
	Protocol  string `json:"protocol"`
	Server    string `json:"server"`
	Port      uint16 `json:"port"`
	SNI       string `json:"sni,omitempty"`
	Transport string `json:"transport,omitempty"`
	Security  string `json:"security,omitempty"`
}

// PreviewURL качает и парсит URL-подписку БЕЗ создания/записи — для шага превью
// при импорте. Key — subID-независимый суффикс тега (узкий, либо расширенный при коллизии маскировки); по нему исключают при создании.
// ponytail: small read-only dup of fetch+detect — safer than refactoring tested refreshLocked.
func parseSubscriptionBody(body []byte, ct string) vlink.BatchResult {
	switch {
	case vlink.IsClashYAML(body):
		return vlink.ParseClashBody(body)
	case vlink.IsSingboxJSON(body):
		return vlink.ParseSingboxBody(body)
	case vlink.IsXrayJSON(body):
		return vlink.ParseXrayBody(body)
	case vlink.IsMieruClientJSON(body):
		return vlink.ParseMieruClientJSON(body)
	case vlink.IsTrustTunnelTOML(body):
		return vlink.ParseTrustTunnelTOML(body)
	default:
		links, unsupported := normalizeBodyCounted(body, ct)
		res := vlink.ParseBatch(links)
		res.SkippedUnsupp += unsupported
		return res
	}
}

func (s *Service) PreviewURL(ctx context.Context, url string, headers []Header) ([]PreviewMember, error) {
	if url == "" {
		return nil, errors.New("subscription: preview requires a URL")
	}
	if IsHappCryptLink(url) {
		dec, err := s.DecryptHappLink(url)
		if err != nil {
			return nil, fmt.Errorf("ошибка расшифровки ссылки Happ: %w (проверьте наличие RSA-ключей)", err)
		}
		url = dec
	}
	fetchURL, _ := RewriteForRaw(url)

	body, ct, err := FetchWithContext(ctx, fetchURL, headers, s.fetchOpts)
	if err != nil {
		return nil, fmt.Errorf("%s", MaskURL(err.Error(), url))
	}
	return s.previewBody(body, ct)
}

// PreviewPath is PreviewURL for a file-backed source: the body comes from
// the sandbox instead of the network (#710).
func (s *Service) PreviewPath(ctx context.Context, path string) ([]PreviewMember, error) {
	if path == "" {
		return nil, errors.New("subscription: preview requires a file path")
	}
	body, ct, err := s.readFileBody(path)
	if err != nil {
		return nil, err
	}
	return s.previewBody(body, ct)
}

// previewBody — общий хвост превью: разбор тела в список участников.
func (s *Service) previewBody(body []byte, ct string) ([]PreviewMember, error) {
	parseRes := parseSubscriptionBody(body, ct)
	parts := partitionParsedOutbounds("preview", parseRes.Outbounds)

	out := make([]PreviewMember, 0, len(parts.Valid))
	if len(parts.Valid) == 0 {
		return out, nil
	}

	keys := chooseKeys(parts.Valid)
	// Dedupe by exclusion key, mirroring ApplyDiff's SkippedDuplicate: a
	// byte-identical duplicate in the feed becomes ONE member on refresh, so
	// the preview must not list it twice either. Issue #428: duplicate keys
	// also crash the frontend's keyed list (each_key_duplicate) and freeze
	// the add-subscription wizard on «Загрузка...».
	seen := make(map[string]int, len(parts.Valid))
	labelRank := make([]int, 0, len(parts.Valid))
	for i, p := range parts.Valid {
		key := suffixOf(keys[i])
		if j, dup := seen[key]; dup {
			// Как в ApplyDiff: имя дубликата вытесняет выдуманное
			// «<профиль> #N» из сводного профиля подписки.
			if betterLabel(p.LabelRank, labelRank[j]) {
				out[j].Label, labelRank[j] = p.Label, p.LabelRank
			}
			continue
		}
		seen[key] = len(out)
		labelRank = append(labelRank, p.LabelRank)
		mi := toMemberInfo(StableTag("preview00", p), p) // tag игнорируется, берём поля
		out = append(out, PreviewMember{
			Key: key, Label: mi.Label, Protocol: mi.Protocol,
			Server: mi.Server, Port: mi.Port, SNI: mi.SNI,
			Transport: mi.Transport, Security: mi.Security,
		})
	}
	return out, nil
}

// DetectedProfile describes the automatically probed headers profile for a URL.
type DetectedProfile struct {
	Kind string `json:"kind"`
	// DecryptedURL is set only for happ://crypt… links.
	DecryptedURL string `json:"decryptedUrl,omitempty"`
	// NormalizedURL is the URL the input should be replaced with: wrapper
	// schemes stripped, happ://crypt… decrypted. The UI shows it instead of
	// re-implementing NormalizeSubscriptionURL in TypeScript.
	NormalizedURL string   `json:"normalizedUrl,omitempty"`
	IsEncrypted   bool     `json:"isEncrypted,omitempty"`
	Headers       []Header `json:"headers"`
	HeadersText   string   `json:"headersText"`
	Label         string   `json:"label"`
	ServerCount   int      `json:"serverCount"`
}

// randomHex returns n hex characters (n/2 random bytes).
func randomHex(n int) string {
	b := make([]byte, n/2)
	if _, err := rand.Read(b); err != nil {
		return strings.Repeat("0", n)
	}
	return hex.EncodeToString(b)
}

// mergeHeaders returns base with override applied on top: same-name headers
// (case-insensitive, as HTTP defines them) take the override value, the rest
// of base is preserved.
func mergeHeaders(base, override []Header) []Header {
	out := make([]Header, 0, len(base)+len(override))
	taken := make(map[string]struct{}, len(override))
	for _, h := range override {
		taken[strings.ToLower(h.Name)] = struct{}{}
	}
	for _, h := range base {
		if _, dup := taken[strings.ToLower(h.Name)]; dup {
			continue
		}
		out = append(out, h)
	}
	return append(out, override...)
}

// DetectHeaders probes the given URL with different client header profiles and returns
// the one that successfully delivers valid proxy nodes. userHeaders are the headers
// already configured by the user: probe profiles are merged ON TOP of them, so a
// provider-required auth header survives the probe instead of being replaced by it.
func (s *Service) DetectHeaders(ctx context.Context, rawUrl string, userHeaders []Header) (DetectedProfile, error) {
	if rawUrl == "" {
		fallback := defaultHeaderProfile()
		return DetectedProfile{
			Kind:        fallback.Kind,
			HeadersText: fallback.HeadersText(),
			Label:       fallback.Label + " (по умолчанию)",
			ServerCount: 0,
		}, nil
	}

	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()

	isEnc := IsHappCryptLink(rawUrl)
	decryptedURL := ""
	if isEnc {
		dec, err := s.DecryptHappLink(rawUrl)
		if errors.Is(err, ErrHappKeysNotConfigured) {
			// Not an error the user can act on by retrying: the UI turns this
			// answer into the «нужны ключи RSA» prompt. Returning an error here
			// would surface as a bare 502 and hide the prompt.
			return DetectedProfile{IsEncrypted: true, Label: "HAPP Crypt (нужны ключи RSA)"}, nil
		}
		if err != nil {
			return DetectedProfile{}, fmt.Errorf("happ: %w", err)
		}
		decryptedURL = dec
		rawUrl = dec
	}

	normalizedURL, _ := NormalizeSubscriptionURL(rawUrl)
	if normalizedURL == "" {
		normalizedURL = rawUrl
	}
	fetchURL, _ := RewriteForRaw(rawUrl)

	for _, prof := range HeaderProfiles() {
		hdrs := mergeHeaders(userHeaders, prof.Headers)
		fetchOpts := s.fetchOpts
		fetchOpts.Timeout = 5 * time.Second
		body, ct, err := FetchWithContext(ctx, fetchURL, hdrs, fetchOpts)
		if err != nil {
			continue
		}
		parseRes := parseSubscriptionBody(body, ct)
		parts := partitionParsedOutbounds("detect", parseRes.Outbounds)
		if len(parts.Valid) > 0 {
			label := prof.Label
			if isEnc {
				label = "HAPP Crypt (расшифровано: " + prof.Label + ")"
			}
			return DetectedProfile{
				Kind:          prof.Kind,
				DecryptedURL:  decryptedURL,
				NormalizedURL: normalizedURL,
				IsEncrypted:   isEnc,
				Headers:       hdrs,
				HeadersText:   HeaderProfile{Headers: hdrs}.HeadersText(),
				Label:         label,
				ServerCount:   len(parts.Valid),
			}, nil
		}
	}

	fallback := defaultHeaderProfile()
	label := fallback.Label + " (по умолчанию)"
	if isEnc {
		label = "HAPP Crypt (расшифровано)"
	}

	return DetectedProfile{
		Kind:          fallback.Kind,
		DecryptedURL:  decryptedURL,
		NormalizedURL: normalizedURL,
		IsEncrypted:   isEnc,
		HeadersText:   fallback.HeadersText(),
		Label:         label,
		ServerCount:   0,
	}, nil
}

// GetActiveNow returns the currently-active member tag as reported by the
// running sing-box Clash API. For urltest-mode subscriptions this reflects
// the auto-selected fastest member, which can drift from the persisted
// ActiveMember. Returns ("", nil) when Clash is unreachable so callers can
// fall back to stored ActiveMember.
func (s *Service) GetActiveNow(_ context.Context, id string) (string, error) {
	sub, err := s.store.Get(id)
	if err != nil {
		s.logWarn("subscription-active-now", id, "load failed: "+err.Error())
		return "", err
	}
	now, err := s.mutator.GetClashSelectorActive(sub.SelectorTag)
	if err != nil {
		s.logWarn("subscription-active-now", id, "clash query failed: "+err.Error())
		return "", err
	}
	// Debug, не Info: ручку дёргает опрос карточек подписок — раз в 30 с на
	// главной и раз в 5 с на странице подписки. Парную строку в обработчике
	// (internal/api/subscription_members.go) понизили, а эту пропустили, и
	// журнал по-прежнему получал запись на каждый вызов.
	if now == "" {
		s.logDebug("subscription-active-now", id, "no live active member (clash unavailable or not selected yet)")
	} else {
		s.logDebug("subscription-active-now", id, "live active member: "+now)
	}
	return now, nil
}

// ErrInfoItemsFull is returned when MoveRejectedToInfo would exceed MaxSubscriptionInfoItems.
var ErrInfoItemsFull = errors.New("subscription: info block is full (max 4 items)")

// ErrRejectedMemberNotFound is returned when the tag is not in RejectedMembers.
var ErrRejectedMemberNotFound = errors.New("subscription: rejected member not found")

// ErrInfoItemNotFound is returned when RemoveInfoItem cannot find the id.
var ErrInfoItemNotFound = errors.New("subscription: info item not found")

// MoveRejectedToInfo promotes one rejected entry to the pinned info block (user source).
func (s *Service) MoveRejectedToInfo(ctx context.Context, id, memberTag string) (*Subscription, error) {
	s.logInfo("subscription-rejected-to-info", id, "move requested: "+memberTag)
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()
	sub, err := s.store.Get(id)
	if err != nil {
		return nil, err
	}
	idx := findRejected(sub.RejectedMembers, memberTag)
	if idx < 0 {
		return nil, ErrRejectedMemberNotFound
	}
	if len(sub.InfoItems) >= MaxSubscriptionInfoItems {
		return nil, ErrInfoItemsFull
	}
	r := sub.RejectedMembers[idx]
	label := strings.TrimSpace(r.Label)
	if label == "" {
		label = r.Tag
	}
	item := SubscriptionInfoItem{
		ID:     infoItemID(r.Tag, label),
		Label:  label,
		Tag:    r.Tag,
		Source: "auto",
	}
	for _, existing := range sub.InfoItems {
		if existing.ID == item.ID {
			return nil, fmt.Errorf("subscription: info item %q already present", item.ID)
		}
	}
	rejected := append(sub.RejectedMembers[:idx], sub.RejectedMembers[idx+1:]...)
	info := append(sub.InfoItems, item)
	if err := s.store.SetRejectedAndInfo(id, rejected, info); err != nil {
		return nil, err
	}
	if item.ID != "" {
		_ = s.store.UnmarkDismissedInfoID(id, item.ID)
	}
	return s.store.Get(id)
}

// RemoveInfoItem moves a provider info line to rejectedMembers; refresh won't re-add it to info.
func (s *Service) RemoveInfoItem(ctx context.Context, id, itemID string) (*Subscription, error) {
	s.logInfo("subscription-info-remove", id, "remove requested: "+itemID)
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()
	if err := s.store.RemoveInfoItem(id, itemID); err != nil {
		return nil, err
	}
	return s.store.Get(id)
}

// DeleteOrphans removes the subscription's orphan outbounds from sing-box
// config. Сироты считаются по слоту на момент вызова (slotOrphans), а не по
// сохранённому списку; упомянутые в других слотах остаются в слоте и в
// OrphanTags (removeUnreferencedOrphans), не прочитаны слоты — отказ.
func (s *Service) DeleteOrphans(ctx context.Context, id string) error {
	s.logInfo("subscription-orphans-delete", id, "delete requested")
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()
	sub, err := s.store.Get(id)
	if err != nil {
		return err
	}
	var orphans []string
	removed, keptCount := 0, 0
	// Stage + store + Reload — одна txMu-секция (общий батч адаптера).
	if err := s.withTx(func() error {
		orphans = slotOrphans(sub, s.mutator.DeclaredOutboundTags(), sub.MemberTags, sub.OrphanTags)
		// Refresh may commit the slot before failing to persist MemberTags.
		// Refuse before staging any deletion: the live group is newer than
		// the store, and removing its members would cascade into its route.
		if used := orphansUsedBySelector(sub, s.mutator.SubscriptionOutbounds(), orphans); len(used) > 0 {
			err := fmt.Errorf("%w: очистка отменена: состав подписки расходится с конфигом — серверы %s используются группой %q", ErrValidation, strings.Join(used, ", "), sub.SelectorTag)
			s.logWarn("subscription-orphans-delete", id, err.Error())
			return err
		}
		// Та же проверка ссылок, что у автоудаления: член группы соседнего
		// слота иначе вычистился бы на диске молча (#1081).
		var kept []string
		var rerr error
		if removed, kept, rerr = s.removeUnreferencedOrphans(orphans); rerr != nil {
			err := fmt.Errorf("%w: очистка отменена: не удалось прочитать конфигурацию других слотов, проверить ссылки на серверы нельзя: %v", ErrValidation, rerr)
			s.logWarn("subscription-orphans-delete", id, err.Error())
			return err
		}
		keptCount = len(kept)
		if err := s.store.SetMembership(id, sub.MemberTags, kept); err != nil {
			s.logWarn("subscription-orphans-delete", id, "failed to clear orphan list in store: "+err.Error())
			return err
		}
		if err := s.reloadWithGroups(ctx); err != nil {
			s.logWarn("subscription-orphans-delete", id, "reload failed: "+err.Error())
			return err
		}
		return nil
	}); err != nil {
		return err
	}
	s.logInfo("subscription-orphans-delete", id, fmt.Sprintf("deleted %d orphan outbounds, kept %d", removed, keptCount))
	return nil
}

// orphansUsedBySelector checks the group's reference fields that
// cleanReferencesToTag would prune during a flush. Only the subscription's
// own group is considered; this is not a general cross-slot reference check.
func orphansUsedBySelector(sub *Subscription, outbounds []map[string]any, orphans []string) []string {
	if len(orphans) == 0 {
		return nil
	}
	refs := make(map[string]bool)
	for _, ob := range outbounds {
		if outboundTag(ob) != sub.SelectorTag {
			continue
		}
		members, _ := ob["outbounds"].([]any)
		for _, member := range members {
			refs[stringOf(member)] = true
		}
		if def := stringOf(ob["default"]); def != "" {
			refs[def] = true
		}
	}
	var used []string
	for _, tag := range orphans {
		if refs[tag] {
			used = append(used, tag)
		}
	}
	return used
}

// GetMemberOutbound extracts a standalone-ready copy of the member's
// sing-box outbound JSON together with metadata needed to promote it into a
// dedicated tunnel (10-tunnels.json). Only active subscription members present
// in both store and the subscriptions config slot can be promoted.
func (s *Service) GetMemberOutbound(id, memberTag string) (vlink.ParsedOutbound, error) {
	memberTag = strings.TrimSpace(memberTag)
	if memberTag == "" {
		return vlink.ParsedOutbound{}, fmt.Errorf("%w: member tag is required", ErrInvalidInput)
	}

	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()

	sub, err := s.store.Get(id)
	if err != nil {
		return vlink.ParsedOutbound{}, err
	}

	var member MemberInfo
	foundMember := false
	for _, m := range sub.Members {
		if m.Tag == memberTag {
			member = m
			foundMember = true
			break
		}
	}
	if !foundMember || !slices.Contains(sub.MemberTags, memberTag) {
		return vlink.ParsedOutbound{}, ErrMemberNotFound
	}

	var obMap map[string]any
	for _, ob := range s.mutator.SubscriptionOutbounds() {
		if outboundTag(ob) == memberTag {
			obMap = ob
			break
		}
	}
	if obMap == nil {
		return vlink.ParsedOutbound{}, fmt.Errorf("%w: outbound %q is missing in slot", ErrMemberNotFound, memberTag)
	}

	// detour указывает на тег из слота подписки: отдельный туннель с такой
	// ссылкой сломал бы общий конфиг при удалении подписки.
	// Но если detour материализован из настройки самой подписки (sub.Detour
	// или fail-closed "block"), отдельный туннель её не наследует, как и
	// bind_interface.
	obMap = maps.Clone(obMap)
	if detour := stringOf(obMap["detour"]); detour != "" {
		if sub.Detour != "" && (detour == sub.Detour || detour == "block") {
			delete(obMap, "detour")
		} else {
			return vlink.ParsedOutbound{}, fmt.Errorf("%w: member %q dials through %q and cannot become a standalone tunnel", ErrInvalidInput, memberTag, detour)
		}
	}
	// bind_interface в слоте — настройка подписки, а не сервера
	// (materializeMemberOutbound); туннель её не наследует. Копия: карта из
	// слота общая с мутатором.
	delete(obMap, "bind_interface")

	raw, err := json.Marshal(obMap)
	if err != nil {
		return vlink.ParsedOutbound{}, fmt.Errorf("marshal outbound: %w", err)
	}

	proto := member.Protocol
	if proto == "" {
		proto = stringOf(obMap["type"])
	}
	server := member.Server
	if server == "" {
		server = stringOf(obMap["server"])
	}
	port := int(member.Port)
	if port <= 0 {
		switch p := obMap["server_port"].(type) {
		case float64:
			port = int(p)
		case int:
			port = p
		}
	}
	var portU16 uint16
	if port > 0 && port <= 65535 {
		portU16 = uint16(port)
	}

	return vlink.ParsedOutbound{
		Tag:      sanitizeMemberTunnelTag(member.Label, proto, server, port),
		Protocol: proto,
		Server:   server,
		Port:     portU16,
		Outbound: raw,
		Label:    member.Label,
	}, nil
}

func sanitizeMemberTunnelTag(label, proto, server string, port int) string {
	clean := strings.NewReplacer("\r", " ", "\n", " ", "\t", " ").Replace(label)
	clean = strings.TrimSpace(clean)
	if clean != "" {
		return clean
	}
	if proto != "" && server != "" && port > 0 {
		return fmt.Sprintf("%s-%s-%d", proto, server, port)
	}
	if server != "" {
		return server
	}
	if proto != "" {
		return proto
	}
	return "tunnel"
}

// ParseSubscriptionBody parses a subscription body into sing-box outbounds.
func ParseSubscriptionBody(body []byte, ct string) vlink.BatchResult {
	return parseSubscriptionBody(body, ct)
}
