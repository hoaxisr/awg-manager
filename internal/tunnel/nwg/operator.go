// Package nwg provides OperatorNativeWG — manages tunnels via Keenetic's
// native WireGuard interface + awg_proxy.ko kernel module for obfuscation.
//
// Architecture: NDMS creates/manages the WireGuard interface natively.
// awg_proxy.ko creates a per-tunnel UDP proxy: WG sends to 127.0.0.1:proxy_port,
// the proxy transforms packets and forwards to the real AWG server (and vice versa).
package nwg

import (
	"context"
	"crypto/ecdh"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/payloads"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/config"
	"github.com/hoaxisr/awg-manager/internal/tunnel/netutil"
)

const (
	resolveAttempts       = 3
	resolveAttemptTimeout = 1500 * time.Millisecond
)

// nwgBrokenAfter — сколько интерфейс может стоять без живого пира, прежде
// чем «запускается» превратится в «сломан». За это время NDMS-ping-check
// успевает сделать несколько проверок и рестарт (#702).
const nwgBrokenAfter = 5 * time.Minute

// resolveRetryGap — пауза между попытками резолва. Var ради тестов
// (failing-resolve сценарии не должны спать по 2×300ms).
var resolveRetryGap = 300 * time.Millisecond

// OperatorNativeWG manages tunnels via Keenetic native WireGuard + awg_proxy.ko.
type OperatorNativeWG struct {
	queries   *query.Queries
	commands  *command.Commands
	transport *transport.Client
	kmod      *KmodManager
	appLog    *logging.ScopedLogger

	// resolveFn resolves "host:port" to (ip, port). Defaults to
	// netutil.ResolveEndpoint; overridable in tests.
	resolveFn func(endpoint string) (string, int, error)

	// trackedIP holds the last freshly-resolved endpoint IP per tunnel ID
	// (NOT cache fallbacks). The orchestrator reads it via GetTrackedEndpointIP
	// to persist storage.AWGTunnel.ResolvedEndpointIP.
	trackedMu sync.RWMutex
	trackedIP map[string]string

	// peersTouched — имена NDMS интерфейсов, где после последнего списка мы
	// ставили пира заново (renewPeer): список о пирах больше не говорит,
	// readPeers читает свежий.
	peersTouched sync.Map

	// rcWritten — имя NDMS → время нашей последней записи пиров мимо слоя
	// commands: дерево rc, прочитанное раньше, о них не знает (rcMaxAge).
	rcWritten sync.Map

	// supportsASC reports native ASC firmware support. Default:
	// ndmsinfo.SupportsWireguardASC; overridable in tests.
	supportsASC func() bool

	// supportsASC3 reports whether that ASC understands AWG 3.0/3.1 device
	// params. Default: ndmsinfo.SupportsWireguardASC3; overridable in tests.
	supportsASC3 func() bool

	// Endpoint-страж v6-туннелей на ASC (endpoint_guard.go): реестр
	// «kernel-имя → ожидаемый endpoint», фоновая сверка wg show/set.
	guardMu     sync.Mutex
	guard       map[string]guardEntry
	guardOnce   sync.Once
	guardCtx    context.Context    // контекст guardLoop и его sweep'ов
	guardCancel context.CancelFunc // Close; nil, пока guardLoop не заведён
	guardDone   chan struct{}      // закрывает guardLoop на выходе
	guardNudge  chan struct{}      // внеочередной проход; заводится в guardRegister
	// tunnelLock — per-tunnel замок оркестратора; nil = работать без него
	// (тесты и конфигурации без оркестратора).
	tunnelLock func(ctx context.Context, tunnelID, owner string, work func() error) error
	// persistResolvedIP кладёт адрес target'а в запись туннеля.
	persistResolvedIP func(tunnelID, ip string)
	// hasProxySlot reports a live kmod proxy slot on a listen port. Default:
	// kmod.HasSlotListening; overridable in tests.
	hasProxySlot func(listenPort int) bool

	// tunnelLookup отдаёт свежую запись туннеля по ID. Нужен стражу на
	// proxy-пути: пересборка слота обязана идти по актуальным ключам и
	// параметрам обфускации, а не по снимку времён регистрации (#702).
	tunnelLookup func(tunnelID string) (*storage.AWGTunnel, error)

	// obf — релей wg-obfuscator для туннелей с stored.Obfuscator != nil
	// (obfuscated.go). nil на путях, где обфускация не заведена.
	obf ObfuscatorRunner

	// obfRouteHolders — кто из других туннелей смотрит на ip: у двух обфусцированных туннелей target может резолвиться в
	// один IP, и снятие маршрута на Stop одного обрубало бы второй. nil =
	// прежнее поведение (снимаем безусловно).
	obfRouteHolders func(excludeID, ip string) netutil.RouteHolders

	// obfRouteErr — причина, по которой host-route до target НЕ стоит, по ID
	// туннеля. Start из-за маршрута не валится (на WAN-up оркестратор всё
	// равно перезапустит туннель, а отказ дал бы ложный broken), но состояние
	// обязано это показывать: без маршрута трафик релея уходит в сам туннель.
	obfRouteMu  sync.Mutex
	obfRouteErr map[string]string

	// obfRoutedWAN — WAN (имя NDMS), под которым host-route был поставлен, по
	// ID туннеля. Сверять не с чем другим: запись NDMS ключуется парой
	// (host, interface), а ActiveWAN в сторе держит KERNEL-имя (ResolveActiveWAN
	// переводит peer.via в ppp0) и обновляется по своим правилам. Карта живёт
	// в памяти: после рестарта демона WAN неизвестен, и прежняя запись
	// снимается вслепую — заодно уходит мусор прошлой жизни.
	obfRoutedWAN map[string]string
}

// NewOperator creates a new NativeWG operator.
func NewOperator(queries *query.Queries, commands *command.Commands, tr *transport.Client, appLogger logging.AppLogger) *OperatorNativeWG {
	op := &OperatorNativeWG{
		queries:      queries,
		commands:     commands,
		transport:    tr,
		kmod:         NewKmodManager(appLogger),
		appLog:       logging.NewScopedLogger(appLogger, logging.GroupTunnel, logging.SubOps),
		resolveFn:    netutil.ResolveEndpoint,
		supportsASC:  ndmsinfo.SupportsWireguardASC,
		supportsASC3: ndmsinfo.SupportsWireguardASC3,
	}
	op.hasProxySlot = op.kmod.HasSlotListening
	return op
}

// SetTunnelLookup задаёт доступ к хранилищу туннелей.
func (o *OperatorNativeWG) SetTunnelLookup(fn func(tunnelID string) (*storage.AWGTunnel, error)) {
	o.tunnelLookup = fn
}

// SetTunnelLock подключает per-tunnel замок оркестратора: страж правит
// host-route и состояние релея — то же, что действия оркестратора.
func (o *OperatorNativeWG) SetTunnelLock(fn func(ctx context.Context, tunnelID, owner string, work func() error) error) {
	o.tunnelLock = fn
}

// SetResolvedIPPersister подключает запись адреса target'а в стор туннеля:
// стора у оператора нет, писать умеет только владелец проводки.
func (o *OperatorNativeWG) SetResolvedIPPersister(fn func(tunnelID, ip string)) {
	o.persistResolvedIP = fn
}

// Create creates a NativeWG tunnel in NDMS.
// Returns the assigned NWGIndex.
// Accepts both AWG and plain WireGuard configs — plain WG can be edited later
// to add obfuscation params, but Start() will block until they are set.
func (o *OperatorNativeWG) Create(ctx context.Context, stored *storage.AWGTunnel) (index int, err error) {
	if ndmsinfo.SupportsHRanges() {
		return o.createViaImport(ctx, stored)
	}
	return o.createViaBatch(ctx, stored)
}

// createViaImport creates a tunnel by importing a .conf file (firmware >= 5.01.A.3).
// NDMS fully parses AWG params (Jc, Jmin, S1, H1 etc.) from the .conf file.
func (o *OperatorNativeWG) createViaImport(ctx context.Context, stored *storage.AWGTunnel) (int, error) {
	// Generate .conf with all AWG params. Oversized <r>/<rc>/<rd> tokens in
	// I1-I5 are split here: NDMS parses the file with the strict AmneziaWG
	// parser and rejects the whole import otherwise (see
	// signature_normalize.go).
	confData, splitNote := ndmsImportConf(stored, o.useASC(&stored.Interface))
	o.logSplitNote("create", stored.Name, splitNote)

	// NDMS RCI-импорт отвергает IPv6-endpoint в .conf («"WireguardN": invalid
	// endpoint format») и создание падает целиком, а доменное имя он принимает,
	// но при неудаче своего резолва молча не поднимает интерфейс (#702).
	// Endpoint на этапе create в любом случае временный: Start переставляет его
	// (127.0.0.1:proxy у kmod-пути, реальный у нативного ASC).
	if ep := o.importConfEndpoint(stored); ep != "" {
		confData = replaceConfEndpointLine(confData, ep)
		o.appLog.Info("create", stored.Name, "импорт .conf с endpoint "+ep+" вместо "+stored.Peer.Endpoint)
	}

	// Import via RCI — NDMS creates the interface and parses all params.
	// ImportWireguardConfig is a multipart-upload helper with no new-layer equivalent yet.
	// Импорт сам подтверждает созданный WireguardN по свежему списку.
	res, err := o.commands.Wireguard.ImportWireguardConfig(ctx, []byte(confData), stored.Name+".conf")
	if err != nil {
		return 0, fmt.Errorf("import wireguard config: %w", err)
	}
	iface := res.Created
	ndmsName := iface.Name()

	// The router may create the interface yet report that its config collides
	// with an existing one (same keys) — surface it so the context is not lost.
	if res.Intersects != "" {
		o.appLog.Warn("create", stored.Name,
			fmt.Sprintf("imported %s intersects existing %s; status: %s",
				ndmsName, res.Intersects, strings.Join(res.Messages, "; ")))
	}

	// Extract index from "WireguardN"
	idx, _, err := ParseNDMSCreatedName(`"` + ndmsName + `" interface created`)
	if err != nil {
		// Try direct parse: "Wireguard0" -> 0
		numStr := strings.TrimPrefix(ndmsName, "Wireguard")
		idx, err = strconv.Atoi(numStr)
		if err != nil {
			return 0, fmt.Errorf("parse imported interface name %q: %w", ndmsName, err)
		}
	}

	// Post-import settings that aren't in .conf
	cmds := []any{
		payloads.CmdInterfaceDescription(iface, stored.Name),
		payloads.CmdInterfaceSecurityLevel(iface, "public"),
		payloads.CmdInterfaceIPGlobal(iface, true),
		payloads.CmdInterfaceAdjustMSS(iface, true),
	}

	if _, err := o.postIfaceBatchSaved(ctx, iface, cmds); err != nil {
		o.cleanupCreated(ctx, iface)
		return 0, fmt.Errorf("post-import settings: %w", err)
	}

	o.appLog.Full("create", stored.Name, fmt.Sprintf("Created NDMS interface %s via import", ndmsName))
	o.appLog.Info("create", ndmsName, "via import path")
	return idx, nil
}

// createViaBatch creates a tunnel via RCI batch commands (firmware < 5.01.A.3).
func (o *OperatorNativeWG) createViaBatch(ctx context.Context, stored *storage.AWGTunnel) (int, error) {
	idx, err := o.nextFreeIndex(ctx)
	if err != nil {
		return 0, fmt.Errorf("find free index: %w", err)
	}

	names := NewNWGNames(idx)
	ndmsName := names.NDMSName

	// Resolve endpoint hostname -> IP (for validation only at create time;
	// the actual proxy endpoint is set at Start time). Uses retry + cache fallback.
	endpointIP, endpointPort, err := o.resolveEndpointWithFallback(stored)
	if err != nil {
		return 0, fmt.Errorf("resolve endpoint: %w", err)
	}

	// Создание — отдельной командой, настройки — только по подтверждению из
	// свежего списка: в одном пакете с созданием они шли бы по имени, которого
	// никто не видел. Подтверждение же кладёт запись в карту, и следующий
	// nextFreeIndex видит индекс занятым без хука ifcreated (#255).
	// NDMS не создал запись (индекс занят чужой, ещё не видимой) — ошибка
	// без настроек и сноса (F574). Создание — без save; снос
	// неподтверждённого заказывает его через координатор команд.
	iface, _, err := o.commands.Interfaces.CreateInterface(ctx, []any{payloads.CmdInterfaceCreate(ndmsName)}, ndmsName, false)
	if err != nil {
		return 0, fmt.Errorf("create: %w", err)
	}

	// Маска — из пользовательского CIDR (голый IP → /32): /24 и т.п. дают
	// connected-маршрут на туннельную подсеть (LAN-to-LAN, issue #531).
	ipv4Addr, ipv4Mask := splitAddressMask(extractIPv4(stored.Interface.Address))
	cmds := []any{
		payloads.CmdInterfaceDescription(iface, stored.Name),
		payloads.CmdInterfaceSecurityLevel(iface, "public"),
		payloads.CmdInterfaceIPAddress(iface, ipv4Addr, ipv4Mask),
		payloads.CmdInterfaceMTU(iface, stored.Interface.MTU),
		payloads.CmdInterfaceAdjustMSS(iface, true),
		payloads.CmdInterfaceIPGlobal(iface, true),
		payloads.CmdWireguardPrivateKey(iface, stored.Interface.PrivateKey),
	}

	// DNS
	if stored.Interface.DNS != "" {
		var servers []string
		for _, dns := range strings.Split(stored.Interface.DNS, ",") {
			if d := strings.TrimSpace(dns); d != "" {
				servers = append(servers, d)
			}
		}
		if len(servers) > 0 {
			cmds = append(cmds, payloads.CmdInterfaceDNS(iface, servers))
		}
	}

	// IPv6 if present
	ipv6Addr := extractIPv6(stored.Interface.Address)
	if ipv6Addr != "" {
		cmds = append(cmds, payloads.CmdInterfaceIPv6Address(iface, ipv6Addr))
	}

	// Peer. Endpoint на этапе create — временный (Start переставит его на
	// 127.0.0.1:proxy или реальный); IPv6-литерал NDMS в create-команде не
	// принимает — заглушка, как в createViaImport.
	peerEndpoint := fmt.Sprintf("%s:%d", endpointIP, endpointPort)
	if isV6Literal(endpointIP) {
		peerEndpoint = ndmsEndpointPlaceholder
	}
	peerCfg := payloads.PeerConfig{
		PublicKey:   stored.Peer.PublicKey,
		Endpoint:    peerEndpoint,
		AllowedIPv4: []payloads.AllowedIP{{Address: "0.0.0.0", Mask: "0"}},
	}
	if hasIPv6AllowedIPs(stored.Peer.AllowedIPs) {
		peerCfg.AllowedIPv6 = []payloads.AllowedIP{{Address: "::", Mask: "0"}}
	}
	// NDMS принимает keepalive числом: диапазон AWG 3.0 схлопывается в нижнюю
	// границу. На выключенный и нечитаемый keepalive команда не отправляется
	// вовсе — поле пира в RCI инкрементальное, поэтому в прошивке останется
	// прежнее значение интервала, а не «выключено».
	if n, ok := stored.Peer.PersistentKeepalive.Effective(); ok {
		peerCfg.KeepaliveInterval = n
	}
	if stored.Peer.PresharedKey != "" {
		peerCfg.PresharedKey = stored.Peer.PresharedKey
	}
	cmds = append(cmds, payloads.CmdWireguardPeer(iface, peerCfg))

	if _, err := o.postIfaceBatchSaved(ctx, iface, cmds); err != nil {
		o.cleanupCreated(ctx, iface)
		return 0, fmt.Errorf("create batch: %w", err)
	}

	// Set AWG obfuscation params via RCI (firmware >= 5.1Alpha4).
	// Non-fatal: kmod proxy handles actual obfuscation regardless.
	if o.useASC(&stored.Interface) {
		o.logSignatureSplit("create", stored.Name, &stored.Interface)
		if ascJSON, err := buildASCJSON(&stored.Interface, o.asc3()); err != nil {
			o.appLog.Warn("set-asc-params", stored.Name, err.Error())
		} else if ascJSON != nil {
			if err := o.commands.Wireguard.SetASCParams(ctx, iface, ascJSON); err != nil {
				o.appLog.Warn("set-asc-params", "", "RCI failed (non-fatal): "+err.Error())
			}
		}
	}

	o.appLog.Full("create", stored.Name, fmt.Sprintf("Creating NDMS interface %s", ndmsName))
	o.appLog.Info("create", ndmsName, "interface created")
	return idx, nil
}

// cleanupCreated сносит только что созданный интерфейс, чьи настройки NDMS
// отверг (DeleteOpkgTun: карта забывает снятое сразу).
func (o *OperatorNativeWG) cleanupCreated(ctx context.Context, iface query.Confirmed) {
	_ = o.commands.Interfaces.DeleteOpkgTun(ctx, iface)
}

// confirmIface подтверждает интерфейс туннеля по свежему списку NDMS (F546).
// ok=false — записи нет: любая команда `interface WireguardN …` создала бы
// его заново.
func (o *OperatorNativeWG) confirmIface(ctx context.Context, stored *storage.AWGTunnel) (query.Confirmed, bool, error) {
	c, _, ok, err := o.queries.Interfaces.Confirm(ctx, NewNWGNames(stored.NWGIndex).NDMSName)
	return c, ok, err
}

// RequireIface — confirmIface для действий, которым интерфейс нужен: записи
// нет — tunnel.ErrInterfaceGone с именем. Список не прочитан — ошибка.
func (o *OperatorNativeWG) RequireIface(ctx context.Context, stored *storage.AWGTunnel) (query.Confirmed, error) {
	iface, ok, err := o.confirmIface(ctx, stored)
	if err != nil {
		return query.Confirmed{}, err
	}
	if !ok {
		return query.Confirmed{}, fmt.Errorf("%s: %w — удалите туннель и импортируйте конфиг заново", NewNWGNames(stored.NWGIndex).NDMSName, tunnel.ErrInterfaceGone)
	}
	return iface, nil
}

// useASC сообщает, идёт ли ИМЕННО ЭТОТ туннель нативным путём ASC.
//
// Прошивочный ASC до 5.02.A.11 останавливается на AWG 2.0: параметры 3.0/3.1
// (защита заголовков, случайные хвосты) он не моделирует — туннель встал бы
// как 2.0 против сервера, который ждёт 3.1, и молча не поднялся. Такие
// туннели идут через awg_proxy.ko, который эти параметры умеет, даже если
// прошивка ASC-способная.
func (o *OperatorNativeWG) useASC(iface *storage.AWGInterface) bool {
	// Без явного признака ASC 3.x считаем, что прошивка их не умеет, и уходим
	// на kmod: там параметры хотя бы применяются.
	return ascCoversConfig(iface, o.supportsASC(), o.asc3())
}

// asc3 — ASC прошивки понимает параметры AWG 3.x (ndmsinfo.SupportsWireguardASC3).
func (o *OperatorNativeWG) asc3() bool {
	return o.supportsASC3 != nil && o.supportsASC3()
}

// UsesProxyPath сообщает, идёт ли туннель через awg_proxy.ko на ТЕКУЩЕЙ
// прошивке: либо ASC нет вовсе, либо конфиг 3.x, которого ASC не знает.
// Оркестратору тот же признак нужен без оператора: по нему он решает, надо ли
// поднимать туннель после ребута роутера и снимать слот при падении WAN.
func UsesProxyPath(iface *storage.AWGInterface) bool {
	return !ascCoversConfig(iface, ndmsinfo.SupportsWireguardASC(), ndmsinfo.SupportsWireguardASC3())
}

// ascCoversConfig — тот же предикат в чистом виде: покрывает ли ASC прошивки
// параметры этого конфига.
func ascCoversConfig(iface *storage.AWGInterface, supportsASC, ascKnowsAWG3 bool) bool {
	if !supportsASC {
		return false
	}
	switch config.ClassifyAWGVersion(iface) {
	case "awg3", "awg3.1":
		return ascKnowsAWG3
	}
	return true
}

// Start starts a NativeWG tunnel.
//
// Requires AWG obfuscation parameters to be set — plain WireGuard configs
// must be edited first to add Jc/H/S/I values before starting.
//
// On firmware >= 5.01.A.4 (native ASC): peer endpoint is set to the real server
// address — NDMS handles obfuscation natively. ASC params are synced from storage
// on every start (they may have been added/changed via the edit form after Create).
//
// On older firmware: awg_proxy.ko creates a local UDP proxy, peer endpoint is
// set to 127.0.0.1:proxy_port, and the proxy forwards obfuscated traffic.
func (o *OperatorNativeWG) Start(ctx context.Context, stored *storage.AWGTunnel) error {
	// Ни одной команды и ни одного слота до подтверждения: снятый WireguardN
	// любая команда создала бы заново, а по непрочитанному списку старт мог
	// бы уйти поверх живого туннеля вслепую (F546, решение 3).
	iface, err := o.RequireIface(ctx, stored)
	if err != nil {
		return fmt.Errorf("start: %w", err)
	}

	// Обфускацию делает userspace-релей, WireGuard под ним обычный — гейт
	// по AWG-параметрам к этому пути не относится.
	//
	// Block plain WireGuard configs — user must add AWG obfuscation params first
	if stored.Obfuscator == nil && !config.IsAWGObfuscated(&stored.Interface) {
		return tunnel.ErrNotObfuscated
	}

	if err := o.ensurePeer(ctx, iface, stored); err != nil {
		return fmt.Errorf("start: %w", err)
	}

	if stored.Obfuscator != nil {
		return o.addressInUse(ctx, stored, iface, o.startObfuscated(ctx, stored, iface))
	}

	if o.useASC(&stored.Interface) {
		return o.addressInUse(ctx, stored, iface, o.startNative(ctx, stored, iface))
	}
	return o.addressInUse(ctx, stored, iface, o.startProxy(ctx, stored, iface))
}

// addressInUse уточняет отказ запуска: адрес туннеля пересекается с другим
// включённым интерфейсом (F1046). Отказ о другом остаётся как есть. Интерфейс
// при таком отказе выключен, поэтому DNS, которые запуск уже записал,
// снимаются, как при остановке.
func (o *OperatorNativeWG) addressInUse(ctx context.Context, stored *storage.AWGTunnel, iface query.Confirmed, err error) error {
	var be *transport.BatchError
	if !errors.As(err, &be) {
		return err
	}
	for _, f := range be.Failures {
		if inUse := command.AddressConflict(ctx, o.queries, f.Message); inUse != nil {
			_ = o.SyncDNS(ctx, iface, tunnel.ParseDNSList(stored.Interface.DNS), nil)
			return inUse
		}
	}
	return err
}

// startNative starts a tunnel on firmware with native ASC support (>= 5.01.A.4).
// No awg_proxy needed — NDMS handles obfuscation via ASC params.
func (o *OperatorNativeWG) startNative(ctx context.Context, stored *storage.AWGTunnel, iface query.Confirmed) error {
	names := NewNWGNames(stored.NWGIndex)
	pubkey := stored.Peer.PublicKey

	// Fail fast ДО каких-либо RCI-команд и резолва: v6-литерал без
	// wireguard-tools стартовать невозможно (hostname→v6 ловится второй
	// проверкой после резолва).
	if EndpointHostIsIPv6(stored.Peer.Endpoint) && wgToolLookup() == "" {
		return errWGToolMissing()
	}

	// Sync ASC params from storage to NDMS — they may have been added/changed
	// via the edit form after the initial Create (e.g. imported as plain WG, then edited).
	o.appLog.Full("start", stored.Name, "Syncing ASC params to NDMS")
	o.logSignatureSplit("start", stored.Name, &stored.Interface)
	// Не собрался ASC — не стартуем: туннель встал бы с прежним ASC из NDMS
	// («запущен, но не работает»).
	ascJSON, err := buildASCJSON(&stored.Interface, o.asc3())
	if err != nil {
		return fmt.Errorf("build ASC params: %w", err)
	}
	if ascJSON != nil {
		if err := o.commands.Wireguard.SetASCParams(ctx, iface, ascJSON); err != nil {
			o.appLog.Warn("sync-asc", names.NDMSName, err.Error())
		}
	}

	// Resolve endpoint (retry + cached IP fallback if DNS unavailable at boot)
	endpointIP, endpointPort, err := o.resolveEndpointWithFallback(stored)
	if err != nil {
		return err
	}
	o.appLog.Full("start", stored.Name, fmt.Sprintf("Resolving endpoint %s -> %s:%d", stored.Peer.Endpoint, endpointIP, endpointPort))

	// На ASC3-прошивке законных слотов awg_proxy нет (KmodManager.DropAllSlots).
	if o.kmod != nil && o.asc3() {
		o.kmod.DropAllSlots()
	}

	// v4 — исторический "%s:%d" через RCI байт-в-байт. v6 через RCI NDMS не
	// принимает вовсе (ни импорт, ни peer-команды — подтверждено автором на
	// устройстве): endpoint выставляется напрямую в ядро через
	// wireguard-tools по kernel-имени nwgN, ПОСЛЕ поднятия интерфейса —
	// up/down у NDMS сбрасывает kernel-endpoint на значение из его конфига.
	endpointIsV6 := false
	if isV6Literal(endpointIP) {
		endpointIsV6 = true
		// hostname→v6-only резолв: прекчек по литералу выше не сработал.
		if wgToolLookup() == "" {
			return errWGToolMissing()
		}
	}
	realEndpoint := fmt.Sprintf("%s:%d", endpointIP, endpointPort)
	if endpointIsV6 {
		realEndpoint = net.JoinHostPort(endpointIP, strconv.Itoa(endpointPort))
	}

	// Sync address/MTU from storage
	if err := o.SyncAddressMTU(ctx, iface, stored); err != nil {
		o.appLog.Warn("sync-address-mtu", names.NDMSName, "on start: "+err.Error())
	}

	// Register DNS servers with the router's DNS proxy
	if err := o.SyncDNS(ctx, iface, nil, tunnel.ParseDNSList(stored.Interface.DNS)); err != nil {
		o.appLog.Warn("apply-dns", names.NDMSName, err.Error())
	}

	o.appLog.Full("start", stored.Name, "Setting peer endpoint, interface up")

	// Batch: endpoint + connect via + up. Для v6 в RCI уходит ЗАГЛУШКА —
	// она перезаписывает возможный устаревший реальный endpoint в конфиге
	// NDMS (например после смены v4→v6 в редакторе: иначе NDMS хранил бы и
	// переприменял старый v4-адрес).
	rciEndpoint := realEndpoint
	if endpointIsV6 {
		rciEndpoint = ndmsEndpointPlaceholder
	}
	cmds := []any{
		payloads.CmdWireguardPeerEndpoint(iface, pubkey, rciEndpoint),
		payloads.CmdWireguardPeerConnect(iface, pubkey, stored.ISPInterface),
	}
	if _, err := o.postUpBatch(ctx, iface, true, cmds); err != nil {
		return fmt.Errorf("start native: %w", err)
	}

	if endpointIsV6 {
		// NDMS применяет up асинхронно и в ходе поднятия сам переписывает
		// kernel-endpoint значением из конфига (заглушкой), поэтому wg set —
		// последним. Ожидание перед ним гонку НЕ закрывает: у IPv6-пира
		// NDMS всегда показывает адрес заглушки, что бы ни стояло в ядре, и
		// чтение лишь подтверждает, что пир есть. Адрес, поставленный сразу
		// после ответа, на KN-1810 держался. Ретраи — на случай ещё не
		// созданного девайса, endpoint-страж — на перезапись адреса и на все
		// дальнейшие переприменения конфига NDMS (ребут, up/down, failover,
		// ping-check).
		if err := o.queries.Peers.WaitEndpoint(ctx, iface, pubkey, ndmsEndpointPlaceholder); err != nil {
			o.appLog.Full("start", names.NDMSName, "пира на роутере не дождались: "+err.Error())
		}
		var setErr error
		for attempt := 0; attempt < 3; attempt++ {
			if attempt > 0 {
				time.Sleep(wgSetRetryDelay)
			}
			if setErr = setKernelPeerEndpoint(ctx, names.IfaceName, pubkey, realEndpoint); setErr == nil {
				break
			}
		}
		if setErr != nil {
			return fmt.Errorf("start native: %w", setErr)
		}
		o.guardRegister(stored.ID, guardEntry{
			iface:    names.IfaceName,
			pubkey:   pubkey,
			endpoint: realEndpoint,
			spec:     stored.Peer.Endpoint,
			name:     names.NDMSName,
		})
		o.appLog.Info("start", names.NDMSName,
			fmt.Sprintf("IPv6 endpoint %s выставлен в ядро через wg set %s (RCI NDMS v6 не принимает); endpoint-страж следит за сбросами NDMS", realEndpoint, names.IfaceName))
	} else if guard, mode := guardModeForEndpoint(stored.Peer.Endpoint, false); guard {
		// Hostname→v4: endpoint в конфиге NDMS — литерал, и NDMS его
		// никогда не перерезолвит. Страж следит за сменой адреса за
		// именем и доводит его в конфиг (#702).
		o.guardRegister(stored.ID, guardEntry{
			iface:    names.IfaceName,
			pubkey:   pubkey,
			endpoint: realEndpoint,
			spec:     stored.Peer.Endpoint,
			name:     names.NDMSName,
			mode:     mode,
		})
	} else {
		o.guardUnregister(stored.ID)
	}

	viaInfo := ""
	if stored.ISPInterface != "" {
		viaInfo = " via " + stored.ISPInterface
	}
	o.appLog.Info("start", names.NDMSName, fmt.Sprintf("native ASC, endpoint %s%s", realEndpoint, viaInfo))
	return nil
}

// startProxy starts a tunnel on older firmware via awg_proxy.ko.
// Peer endpoint is redirected to 127.0.0.1:proxy_port.
func (o *OperatorNativeWG) startProxy(ctx context.Context, stored *storage.AWGTunnel, iface query.Confirmed) error {
	names := NewNWGNames(stored.NWGIndex)
	pubkey := stored.Peer.PublicKey

	// Resolve endpoint — kmod proxy connects to this IP.
	// Retry + cached IP fallback if DNS unavailable at boot.
	endpointIP, endpointPort, err := o.resolveEndpointWithFallback(stored)
	if err != nil {
		return err
	}

	// Снять параметры ASC, если они там есть: на прошивке с ASC туннель мог
	// стоять на нативном пути (2.0), а теперь уезжает на awg_proxy — иначе
	// прошивка обфусцирует сама, а kmod наложит свою обфускацию поверх.
	if o.supportsASC() {
		// Fail-closed: не сняли — не поднимаем. Туннель с оставшимися
		// параметрами ASC прошивка обфусцирует сама, а kmod наложит свою
		// обфускацию поверх; на выходе мусор, который снаружи выглядит как
		// живой туннель без единого прошедшего пакета.
		if err := o.commands.Wireguard.ResetASCParams(ctx, iface); err != nil {
			return fmt.Errorf("снять параметры ASC перед переходом на awg_proxy: %w", err)
		}
	}

	// Ensure kernel module is loaded
	o.appLog.Full("start", stored.Name, "Loading kmod proxy")
	if err := o.kmod.EnsureLoaded(); err != nil {
		return fmt.Errorf("kmod: %w", err)
	}

	bindIface := o.bindIface(ctx, stored)

	// Add tunnel to kernel module -> creates proxy, returns listen_port
	kmodCfg, err := buildKmodConfigResolved(stored, endpointIP, endpointPort, bindIface)
	if err != nil {
		return fmt.Errorf("build kmod config: %w", err)
	}
	result, err := o.kmod.AddTunnel(stored.ID, kmodCfg)
	if err != nil {
		return fmt.Errorf("kmod add: %w", err)
	}
	if result.Adopted {
		o.appLog.Full("start", stored.Name, fmt.Sprintf("Using existing kmod proxy, listen port %d", result.ListenPort))
	} else {
		o.appLog.Full("start", stored.Name, fmt.Sprintf("Adding tunnel to kmod, listen port %d", result.ListenPort))
	}
	o.appLog.Debug("start", stored.Name, fmt.Sprintf("Kmod proxy %s:%d -> 127.0.0.1:%d, bind=%s", endpointIP, endpointPort, result.ListenPort, bindIface))

	proxyEndpoint := fmt.Sprintf("127.0.0.1:%d", result.ListenPort)

	// Sync address/MTU from storage
	if err := o.SyncAddressMTU(ctx, iface, stored); err != nil {
		o.appLog.Warn("sync-address-mtu", names.NDMSName, "on start: "+err.Error())
	}

	// Register DNS servers with the router's DNS proxy
	if err := o.SyncDNS(ctx, iface, nil, tunnel.ParseDNSList(stored.Interface.DNS)); err != nil {
		o.appLog.Warn("apply-dns", names.NDMSName, err.Error())
	}

	// Batch: set proxy endpoint + connect + up
	cmds := []any{
		payloads.CmdWireguardPeerEndpoint(iface, pubkey, proxyEndpoint),
		payloads.CmdWireguardPeerConnect(iface, pubkey, stored.ISPInterface),
	}
	if _, err := o.postUpBatch(ctx, iface, true, cmds); err != nil {
		_ = o.kmod.RemoveTunnel(stored.ID)
		return fmt.Errorf("start proxy: %w", err)
	}

	// Слот собран, туннель поднят — берём адрес сервера под стража.
	o.guardSyncKmodEntry(stored, endpointIP, endpointPort)

	viaInfo := ""
	if stored.ISPInterface != "" {
		viaInfo = " via " + stored.ISPInterface
	}
	o.appLog.Info("start", names.NDMSName, fmt.Sprintf("proxy %s -> %s:%d%s", proxyEndpoint, endpointIP, endpointPort, viaInfo))
	return nil
}

// SuspendProxy disconnects the peer and removes kmod proxy entry.
// Called on WAN down for firmware < 5.01.A.3 (proxy mode).
// Preserves NDMS intent (conf stays "running") — peer goes to link: pending.
// Does NOT call InterfaceDown (that would set conf: disabled, losing user intent).
// Does NOT clear DNS (interface stays up in NDMS, DNS binding is intact).
// Resume path: call Start() which routes through startProxy().
func (o *OperatorNativeWG) SuspendProxy(ctx context.Context, stored *storage.AWGTunnel) error {
	names := NewNWGNames(stored.NWGIndex)
	pubkey := stored.Peer.PublicKey

	// 1. Remove kmod proxy entry (socket is dead after WAN down anyway).
	// Module stays loaded — only the tunnel entry is removed.
	_ = o.kmod.RemoveTunnel(stored.ID)

	// Слота больше нет — стражу нечего доводить. Оставленная запись при
	// смене адреса пересобрала бы слот и переписала конфиг NDMS, нарушив
	// инвариант приостановки; возобновление идёт через Start → startProxy,
	// который зарегистрирует запись заново.
	o.guardUnregister(stored.ID)

	iface, ok, err := o.confirmIface(ctx, stored)
	if err != nil {
		return fmt.Errorf("suspend %s: %w", names.NDMSName, err)
	}
	if !ok {
		o.appLog.Info("suspend", names.NDMSName, "интерфейса нет в NDMS — отключать нечего")
		return nil
	}

	// 2. Disconnect peer — NDMS sets link: pending, connected: no.
	// conf stays "running" so NDMS knows the tunnel wants to be up.
	cmds := []any{
		payloads.CmdWireguardPeerDisconnect(iface, pubkey),
	}
	if _, err := o.postIfaceBatch(ctx, iface, cmds); err != nil {
		o.appLog.Warn("suspend", names.NDMSName, "peer disconnect: "+err.Error())
		return fmt.Errorf("peer disconnect: %w", err)
	}

	o.appLog.Info("suspend", stored.Name, "Proxy suspended (WAN down)")
	o.appLog.Info("suspend", names.NDMSName, "proxy suspended")
	return nil
}

// Stop stops a NativeWG tunnel: interface down -> kmod remove (proxy only).
// Peer binding is not reset here — Start sets it fresh via WireguardPeerConnect.
func (o *OperatorNativeWG) Stop(ctx context.Context, stored *storage.AWGTunnel) error {
	names := NewNWGNames(stored.NWGIndex)

	// Локальные шаги (слот, страж, релей) — всегда; NDMS-часть — только по
	// подтверждённому интерфейсу (F546, решение 4).
	iface, ok, err := o.confirmIface(ctx, stored)
	if err != nil {
		o.stopLocal(ctx, stored)
		return fmt.Errorf("stop %s: %w", names.NDMSName, err)
	}
	if !ok {
		o.stopLocal(ctx, stored)
		o.appLog.Info("stop", names.NDMSName, "интерфейса нет в NDMS — останавливать нечего")
		return nil
	}

	o.appLog.Full("stop", stored.Name, "Interface down")

	_, _ = o.postUpBatch(ctx, iface, false, nil)
	o.commands.Save.Request() // на обоих путях, как postIfaceBatchSaved

	// Clear DNS servers from the router's DNS proxy
	if err := o.SyncDNS(ctx, iface, tunnel.ParseDNSList(stored.Interface.DNS), nil); err != nil {
		o.appLog.Warn("clear-dns", names.NDMSName, err.Error())
	}
	o.appLog.Full("stop", stored.Name, "DNS cleared")

	o.stopLocal(ctx, stored)

	o.appLog.Info("stop", names.NDMSName, "tunnel stopped")
	return nil
}

// stopLocal — шаги остановки вне NDMS: слот kmod, страж, релей.
//
// Слот снимаем всегда: на ASC-прошивке туннель мог идти через прокси
// (конфиг 3.x, см. useASC), а конфиг с тех пор мог смениться — гейт по
// текущему конфигу оставил бы слот-сироту. Для туннеля без слота
// RemoveTunnel — безопасный no-op, а брошенный слот держит порт, ест пул
// из kmodMaxSlots и навсегда откладывает апгрейд модуля: EnsureLoaded не
// делает rmmod, пока в /proc есть живые слоты.
func (o *OperatorNativeWG) stopLocal(ctx context.Context, stored *storage.AWGTunnel) {
	_ = o.kmod.RemoveTunnel(stored.ID)
	o.guardUnregister(stored.ID)

	if stored.Obfuscator != nil {
		o.stopObfuscated(ctx, stored)
	}
}

// Delete removes a NativeWG tunnel from NDMS completely.
func (o *OperatorNativeWG) Delete(ctx context.Context, stored *storage.AWGTunnel) error {
	names := NewNWGNames(stored.NWGIndex)

	// 1. Remove kmod proxy entry (before interface deletion) — безусловно,
	// по той же причине, что и в Stop.
	_ = o.kmod.RemoveTunnel(stored.ID)
	o.guardUnregister(stored.ID)

	if stored.Obfuscator != nil {
		o.stopObfuscated(ctx, stored)
		obfuscator.RemoveConf(stored.ID)
	}

	// 2. NDMS-часть — только по подтверждённому интерфейсу. Список не
	// прочитан — ошибка: запись туннеля остаётся для повтора (решение 4).
	iface, ok, err := o.confirmIface(ctx, stored)
	if err != nil {
		return fmt.Errorf("delete %s: %w", names.NDMSName, err)
	}
	pingCheck := stored.PingCheck != nil && stored.PingCheck.Enabled
	if !ok {
		// Профиль ping-check живёт отдельно от интерфейса и переживает его.
		if pingCheck {
			_ = o.commands.PingCheck.RemoveOrphanProfile(ctx, pingCheckProfile(stored.ID))
		}
		o.appLog.Info("delete", names.NDMSName, "интерфейса нет в NDMS — снимать нечего")
		return nil
	}

	// 3. Remove ping-check profile (before interface deletion)
	if pingCheck {
		_ = o.commands.PingCheck.RemoveProfile(ctx, pingCheckProfile(stored.ID), iface)
	}

	// 4. Remove NDMS interface — cleans everything:
	//    peer, DNS (ip + ipv6 name-server), ASC params, kernel Wireguard interface.
	//    Снято или уже не было — карта забывает запись сразу, индекс свободен
	//    без рестарта (issue #255); отказ — живая запись остаётся в карте:
	//    освободившийся индекс следующий Create занял бы поверх неё.
	if err := o.commands.Interfaces.DeleteOpkgTun(ctx, iface); err != nil {
		o.appLog.Warn("delete", names.NDMSName, "no interface: "+err.Error())
		return fmt.Errorf("delete %s: %w", names.NDMSName, err)
	}

	o.appLog.Info("delete", names.NDMSName, "tunnel deleted")
	return nil
}

// classifyNWGState decides the tunnel State for a NativeWG interface from parsed
// RCI state. For the awg_proxy path (no ASC), conf=running with an offline peer is
// StateBroken when the config is incoherent — NDMS peer not pointing at 127.0.0.1
// or no live kmod slot on the peer's remote-port — otherwise StateStarting.
// hasProxySlot is only consulted on the proxy path with an offline peer.
// On the ASC path an offline peer stays Starting only while the interface is
// young — see nwgStalled.
func classifyNWGState(rci NWGState, supportsASC bool, hasProxySlot func(listenPort int) bool, now time.Time) tunnel.State {
	switch {
	case rci.ConfLayer == "running" && rci.PeerOnline:
		return tunnel.StateRunning
	case rci.ConfLayer == "running" && !rci.PeerOnline:
		if supportsASC {
			if nwgStalled(rci, now) {
				return tunnel.StateBroken
			}
			return tunnel.StateStarting
		}
		if rci.PeerRemoteAddr != "127.0.0.1" || !hasProxySlot(rci.PeerRemotePort) {
			return tunnel.StateBroken
		}
		return tunnel.StateStarting
	case rci.ConfLayer == "disabled":
		return tunnel.StateStopped
	default:
		return tunnel.StateUnknown
	}
}

// nwgStalled — пир не отвечает, и это не похоже на нормальный подъём.
// Два случая: хендшейка не было ни разу — либо интерфейс поднят дольше
// nwgBrokenAfter и хендшейк за это время протух.
//
// Для «не было ни разу» якоря времени в RCI нет вовсе: у недостижимого
// endpoint интерфейс не поднимается (link=down), поле connected приходит
// флагом "no", а uptime отсутствует — ждать нечего и нечем. Окно подъёма
// «прямо сейчас» держит оркестратор, и его учитывает overlay статуса в
// api.overlayPendingStatus (#702).
func nwgStalled(rci NWGState, now time.Time) bool {
	if rci.LastHandshake >= neverHandshake {
		return true
	}
	if rci.Connected == "" {
		return false
	}
	up, err := time.Parse(time.RFC3339, rci.Connected)
	if err != nil {
		return false
	}
	if now.Sub(up) < nwgBrokenAfter {
		return false
	}
	if rci.LastHandshake >= 0 && rci.LastHandshake < neverHandshake {
		// 0 — «хендшейк только что», а не «не было»: sentinel для «не было»
		// один, neverHandshake. Граница >= 0, иначе свежий хендшейк
		// проваливался бы в Broken вместе с отсутствующим.
		return time.Duration(rci.LastHandshake)*time.Second >= nwgBrokenAfter
	}
	return true
}

// postIfaceBatch — батч команд по интерфейсу iface мимо слоя commands, поэтому
// карту интерфейсов метит грязной сам — и при ошибке: часть пакета могла
// примениться. Следующий снимок (GetState, peer.via) читает свежий список, а
// не состояние до батча (F546).
func (o *OperatorNativeWG) postIfaceBatch(ctx context.Context, iface query.Confirmed, cmds []any) ([]json.RawMessage, error) {
	res, err := o.transport.PostBatch(ctx, cmds)
	o.queries.Interfaces.Invalidate(iface.Name())
	o.rcWritten.Store(iface.Name(), time.Now())
	return res, err
}

// postUpBatch — батч cmds с `up` последним элементом: ЕДИНСТВЕННОЕ место
// `up` в батчах nwg (сканер TestUpPayload_OnlyInSetUp). Кредит своей грани
// conf — до POST (ExpectConf, только действующей команды); снимается, только
// если `up` не применён или это неизвестно (upRefused, R68-2): NDMS применяет
// батч поэлементно, и отказ соседнего элемента `up` не отменяет.
func (o *OperatorNativeWG) postUpBatch(ctx context.Context, iface query.Confirmed, up bool, cmds []any) ([]json.RawMessage, error) {
	refused := o.queries.Interfaces.ExpectConf(iface.Name(), up)
	cmds = append(cmds, payloads.CmdInterfaceUp(iface, up))
	res, err := o.postIfaceBatch(ctx, iface, cmds)
	// Отказ `up` NDMS кладёт в interface.up.status[] (стенд 5.02, F1046), а
	// PostBatch смотрит только верх элемента: без этой проверки туннель
	// считался бы запущенным при выключенном интерфейсе. Отказ соседнего
	// элемента отказ самого `up` не заслоняет.
	last := len(cmds) - 1
	if last < len(res) && !(err != nil && upRefused(res, err, last)) {
		if msgs := command.StatusErrors(res[last]); len(msgs) > 0 {
			be := &transport.BatchError{Total: len(res)}
			errors.As(err, &be)
			be.Failures = append(be.Failures, transport.BatchElementError{Index: last, Message: strings.Join(msgs, "; ")})
			err = be
		}
	}
	if err != nil && upRefused(res, err, last) {
		refused()
	}
	return res, err
}

// upRefused — ошибка батча касается элемента up (индекс upIdx): ответа нет
// (транспорт — применение неизвестно), ошибка не поэлементная, ответ короче
// батча или среди отказов есть сам up.
func upRefused(res []json.RawMessage, err error, upIdx int) bool {
	var be *transport.BatchError
	if res == nil || !errors.As(err, &be) || upIdx >= len(res) {
		return true
	}
	for _, f := range be.Failures {
		if f.Index == upIdx {
			return true
		}
	}
	return false
}

// postIfaceBatchSaved — postIfaceBatch, применённое которого обязано попасть в
// startup-config: сохранение заказывает координатор команд (П24, save в
// батче шёл бы мимо него) — на ОБОИХ путях, как postChecked: NDMS применяет
// батч поэлементно, отказ одного элемента не отменяет применённые.
func (o *OperatorNativeWG) postIfaceBatchSaved(ctx context.Context, iface query.Confirmed, cmds []any) ([]json.RawMessage, error) {
	res, err := o.postIfaceBatch(ctx, iface, cmds)
	o.commands.Save.Request()
	return res, err
}

// fetchInterfaceRCI — запись интерфейса из снимка полного списка не старше
// maxAge: поля те же, что у точечного `show interface`, но по имени NDMS не
// спрашивают — запрос, долетевший между снятием записи и хуком ifdestroyed,
// пишет E «unable to find» в журнал ndm (F546, K2). После наших батчей карта
// помечена грязной (postIfaceBatch), поэтому query.SnapshotRecent и внутри
// потока старта видит состояние после батча. Записи в снимке нет — `{}`:
// parseRCIInterfaceResponse даёт Exists=false → StateNotCreated. Список не
// прочитан — ошибка (решение 4).
func (o *OperatorNativeWG) fetchInterfaceRCI(ctx context.Context, ndmsName string, maxAge time.Duration) ([]byte, error) {
	snap, err := o.queries.Interfaces.Snapshot(ctx, maxAge)
	if err != nil {
		return nil, err
	}
	raw, ok := snap.Raw(ndmsName)
	if !ok {
		return []byte("{}"), nil
	}
	return raw, nil
}

// GetState returns the state of a NativeWG tunnel via RCI.
// KmodManager does NOT participate in state detection — RCI is the single source of truth.
func (o *OperatorNativeWG) GetState(ctx context.Context, stored *storage.AWGTunnel) tunnel.StateInfo {
	names := NewNWGNames(stored.NWGIndex)

	body, err := o.fetchInterfaceRCI(ctx, names.NDMSName, query.SnapshotRecent)
	if err != nil {
		return tunnel.StateInfo{State: tunnel.StateNotCreated}
	}

	rciState, err := parseRCIInterfaceResponse(body)
	if err != nil || !rciState.Exists {
		return tunnel.StateInfo{State: tunnel.StateNotCreated}
	}

	info := tunnel.StateInfo{
		OpkgTunExists: true,
		InterfaceUp:   rciState.LinkUp,
		HasPeer:       true, // always configured for nativewg
		RxBytes:       rciState.RxBytes,
		TxBytes:       rciState.TxBytes,
		BackendType:   "nativewg",
		ConnectedAt:   rciState.Connected,
		PeerVia:       rciState.PeerVia,
	}

	// Parse handshake: RCI returns seconds since last handshake, not unix timestamp.
	if rciState.LastHandshake > 0 && rciState.LastHandshake < neverHandshake {
		info.HasHandshake = true
		info.LastHandshake = time.Now().Add(-time.Duration(rciState.LastHandshake) * time.Second)
	}

	o.appLog.Debug("state", stored.Name, fmt.Sprintf("RCI state: conf=%s link=%v peer=%v", rciState.ConfLayer, rciState.LinkUp, rciState.PeerOnline))

	// State (see classifyNWGState):
	//   running & peer online                         -> Running
	//   running & peer offline & proxy & incoherent   -> Broken
	//   running & peer offline & ASC & stalled        -> Broken
	//   running & peer offline (coherent / ASC young) -> Starting
	//   disabled                                       -> Stopped
	info.State = classifyNWGState(rciState, o.useASC(&stored.Interface), o.obfSlotPredicate(stored), time.Now())
	o.overlayObfuscatorState(stored, &info)

	return info
}

// pingCheckProfile returns the profile name for a tunnel: "awgm-<tunnelID>".
func pingCheckProfile(tunnelID string) string {
	return "awgm-" + tunnelID
}

// ConfigurePingCheck creates/updates a ping-check profile for a tunnel.
func (o *OperatorNativeWG) ConfigurePingCheck(ctx context.Context, stored *storage.AWGTunnel, cfg ndms.PingCheckConfig) error {
	profile := pingCheckProfile(stored.ID)
	ifaceName := NewNWGNames(stored.NWGIndex).NDMSName
	iface, err := o.RequireIface(ctx, stored)
	if err != nil {
		o.appLog.Warn("configure-pingcheck", profile, err.Error())
		return err
	}
	o.appLog.Info("configure-pingcheck", profile, fmt.Sprintf("iface=%s host=%s mode=%s", ifaceName, cfg.Host, cfg.Mode))
	if err := o.commands.PingCheck.ConfigureProfile(ctx, profile, iface, cfg); err != nil {
		o.appLog.Warn("configure-pingcheck", profile, err.Error())
		return err
	}
	return nil
}

// RemovePingCheck removes the ping-check profile for a tunnel. Интерфейса
// нет — снимается только профиль: отвязывать не от чего.
func (o *OperatorNativeWG) RemovePingCheck(ctx context.Context, stored *storage.AWGTunnel) error {
	profile := pingCheckProfile(stored.ID)
	iface, ok, err := o.confirmIface(ctx, stored)
	if err != nil {
		return fmt.Errorf("remove ping-check %s: %w", profile, err)
	}
	if !ok {
		return o.commands.PingCheck.RemoveOrphanProfile(ctx, profile)
	}
	return o.commands.PingCheck.RemoveProfile(ctx, profile, iface)
}

// GetPingCheckStatus returns the current ping-check status for a tunnel.
//
// The return type is the legacy (nested, profile-oriented) PingCheckStatus
// kept for API compatibility with callers in api/pingcheck.go and
// pingcheck/facade.go. Internally we compose it from the new flattened
// query stores (PingCheckProfile.List + PingCheckStatus.List).
func (o *OperatorNativeWG) GetPingCheckStatus(ctx context.Context, stored *storage.AWGTunnel) (*ndms.PingCheckProfileStatus, error) {
	profile := pingCheckProfile(stored.ID)
	ifaceName := NewNWGNames(stored.NWGIndex).NDMSName

	status := &ndms.PingCheckProfileStatus{Exists: false}

	profiles, perr := o.queries.PingCheckProfile.List(ctx)
	if perr != nil {
		o.appLog.Warn("list-profiles", "", perr.Error())
	} else {
		for _, p := range profiles {
			if p.Profile == profile {
				status.Exists = true
				if len(p.Host) > 0 {
					status.Host = p.Host[0]
				}
				status.Mode = p.Mode
				status.Interval = p.UpdateInterval
				status.MaxFails = p.MaxFails
				status.MinSuccess = p.MinSuccess
				status.Timeout = p.Timeout
				status.Port = p.Port
				break
			}
		}
	}

	if status.Exists {
		statuses, serr := o.queries.PingCheckStatus.List(ctx)
		if serr != nil {
			o.appLog.Warn("list-statuses", "", serr.Error())
		} else {
			for _, s := range statuses {
				if s.Profile == profile && s.Interface == ifaceName {
					status.Bound = true
					status.Status = s.Status
					status.SuccessCount = s.SuccessCount
					status.FailCount = s.FailCount
					break
				}
			}
		}
	}

	// Restart and MinSuccess: use storage as source of truth.
	// NDMS /show/ping-check/ doesn't expose these fields in a reliable way
	// (min-success is simply omitted from the profile response even when
	// applied — confirmed on live router), and we already persist both
	// settings when configuring ping-check.
	//
	// When the NDMS profile doesn't exist (monitoring disabled), also
	// overlay the rest of the fields from storage so the settings modal
	// can pre-fill with the user's last-saved values on re-enable.
	// When Exists=true we leave NDMS values alone — it's the live source
	// of truth if anyone edited the profile via the router's web UI.
	if stored.PingCheck != nil {
		status.Restart = stored.PingCheck.Restart
		status.MinSuccess = stored.PingCheck.MinSuccess
		if !status.Exists {
			status.Host = stored.PingCheck.Target
			status.Mode = stored.PingCheck.Method
			status.Interval = stored.PingCheck.Interval
			status.MaxFails = stored.PingCheck.FailThreshold
			status.Timeout = stored.PingCheck.Timeout
			status.Port = stored.PingCheck.Port
		}
	}
	return status, nil
}

// EnsureKmodLoaded loads awg_proxy.ko (or reloads if version changed).
func (o *OperatorNativeWG) EnsureKmodLoaded() error {
	return o.kmod.EnsureLoaded()
}

// RestoreKmodTunnel adds a tunnel entry to the already-loaded kmod and updates
// the NDMS peer endpoint to use the proxy address (127.0.0.1:listen_port).
// Called at boot for enabled tunnels that are already running in NDMS.
func (o *OperatorNativeWG) RestoreKmodTunnel(ctx context.Context, stored *storage.AWGTunnel) error {
	if stored.Obfuscator != nil {
		return nil // релей вместо kmod-слота; слот на loopback увёл бы WG в awg_proxy
	}
	// Слот под снятый интерфейс не собираем: endpoint в NDMS ставить некуда.
	iface, err := o.RequireIface(ctx, stored)
	if err != nil {
		return fmt.Errorf("restore kmod: %w", err)
	}
	if err := o.ensurePeer(ctx, iface, stored); err != nil {
		return fmt.Errorf("restore kmod: %w", err)
	}
	bindIface := o.bindIface(ctx, stored)

	// Resolve with retry + cached IP fallback — boot DNS on the router may be
	// slow/uncached (this is the path that previously failed hard).
	endpointIP, endpointPort, err := o.resolveEndpointWithFallback(stored)
	if err != nil {
		return fmt.Errorf("build kmod config: %w", err)
	}
	kmodCfg, err := buildKmodConfigResolved(stored, endpointIP, endpointPort, bindIface)
	if err != nil {
		return fmt.Errorf("build kmod config: %w", err)
	}
	result, err := o.kmod.RestoreTunnel(stored.ID, kmodCfg)
	if err != nil {
		return err
	}

	// Update NDMS peer endpoint to proxy address
	names := NewNWGNames(stored.NWGIndex)
	proxyEndpoint := fmt.Sprintf("127.0.0.1:%d", result.ListenPort)
	_, err = o.transport.Post(ctx, payloads.CmdWireguardPeerEndpoint(iface, stored.Peer.PublicKey, proxyEndpoint))
	if err != nil {
		o.appLog.Warn("restore-kmod", names.NDMSName, "failed to update endpoint to "+proxyEndpoint+": "+err.Error())
	}

	// Страж обязан пережить рестарт демона: работающий proxy-туннель
	// поднимается этим путём, а не startProxy, и без регистрации защита от
	// протухшего DDNS-адреса жила бы до первого рестарта awgm (#702).
	o.guardSyncKmodEntry(stored, endpointIP, endpointPort)

	return nil
}

// SyncKmodSlot rebuilds the awg_proxy.ko slot from the freshly-stored
// config and pushes the resulting listen port to the NDMS peer endpoint.
// Used by Service.applyDiffNWG when an Update changes a kmod-shaping
// field (PrivateKey, Peer.PublicKey, Peer.Endpoint, obfuscation) on a
// running tunnel — without this the slot keeps the pre-Update params
// silently, and the next daemon-restart RestoreTunnel would adopt the
// stale slot. AddTunnel always installs a fresh slot, EEXIST'ing the
// existing one out of the way; that's the rebuild we need.
//
// No-op on ASC-native firmware (no kmod slot exists).
func (o *OperatorNativeWG) SyncKmodSlot(ctx context.Context, stored *storage.AWGTunnel) error {
	if stored.Obfuscator != nil {
		return nil // релей вместо kmod-слота; слот на loopback увёл бы WG в awg_proxy
	}
	if o.useASC(&stored.Interface) {
		return nil
	}
	iface, err := o.RequireIface(ctx, stored)
	if err != nil {
		return fmt.Errorf("sync kmod slot: %w", err)
	}
	proxyEndpoint, err := o.rebuildKmodSlot(ctx, stored)
	if err != nil {
		return err
	}
	// listen port likely changed on rebuild — push it to NDMS so the
	// kernel WG peer points at the new local proxy.
	if _, err := o.transport.Post(ctx, payloads.CmdWireguardPeerEndpoint(iface, stored.Peer.PublicKey, proxyEndpoint)); err != nil {
		o.appLog.Warn("sync-kmod-slot", iface.Name(), "update peer endpoint to "+proxyEndpoint+": "+err.Error())
	}
	return nil
}

// rebuildKmodSlot пересобирает слот awg_proxy.ko по записи и возвращает его
// адрес 127.0.0.1:<порт>; пиру в NDMS адрес ставит вызывающий.
func (o *OperatorNativeWG) rebuildKmodSlot(ctx context.Context, stored *storage.AWGTunnel) (string, error) {
	bindIface := o.bindIface(ctx, stored)

	endpointIP, endpointPort, err := o.resolveEndpointWithFallback(stored)
	if err != nil {
		return "", fmt.Errorf("resolve endpoint: %w", err)
	}

	// IPv6 на старом kmod не поставится (гейт в addFreshLocked). Уронить
	// живой слот ради заведомо провальной пересборки нельзя.
	if strings.Contains(endpointIP, ":") && !o.kmod.SupportsIPv6() {
		return "", fmt.Errorf("sync kmod slot: IPv6-endpoint %s требует awg_proxy.ko >= %s", endpointIP, kmodVersionIPv6)
	}

	// То же и для AWG 3.1: старый парсер молча проглотит HP_KEY/RT.
	if (stored.Interface.HeaderProtectionKey != "" || stored.Interface.RandomTrailers) && !o.kmod.SupportsAWG31() {
		return "", fmt.Errorf("sync kmod slot: AWG 3.1 требует awg_proxy.ko >= %s", kmodVersionAWG31)
	}

	kmodCfg, err := buildKmodConfigResolved(stored, endpointIP, endpointPort, bindIface)
	if err != nil {
		return "", fmt.Errorf("build kmod config: %w", err)
	}

	names := NewNWGNames(stored.NWGIndex)

	// Слот старого адреса иначе останется в ядре: addFreshLocked снимает
	// только совпадающий по ключу (EEXIST), а при смене адреса ключ
	// другой. km.tunnels перезапишется новой записью, и RemoveTunnel уже
	// не найдёт старый слот — при флапающем DDNS так съедаются все 16.
	if err := o.kmod.RemoveTunnel(stored.ID); err != nil {
		o.appLog.Warn("sync-kmod-slot", names.NDMSName, "снятие прежнего слота не удалось: "+err.Error())
	}

	result, err := o.kmod.AddTunnel(stored.ID, kmodCfg)
	if err != nil {
		return "", fmt.Errorf("kmod add: %w", err)
	}

	// Слот только что собран — значит туннель жив, и регистрация стража
	// здесь безопасна (в отличие от безусловной регистрации на путях, где
	// возможна гонка со Stop). Это единственное место, где запись
	// появляется при правке endpoint'а с литерала на доменное имя.
	o.guardSyncKmodEntry(stored, endpointIP, endpointPort)

	proxyEndpoint := fmt.Sprintf("127.0.0.1:%d", result.ListenPort)
	o.appLog.Info("sync-kmod-slot", names.NDMSName, "slot rebuilt → "+proxyEndpoint)
	return proxyEndpoint, nil
}

// ResolveActiveWAN reads the peer "via" field from RCI and resolves the
// NDMS WAN name (e.g. "PPPoE0") to a kernel interface name (e.g. "ppp0").
// Returns empty string if no peer.via is set (= default routing) or if
// the RCI query fails. Used for ActiveWAN tracking in the orchestrator and,
// for a tunnel without its own binding, for SO_BINDTODEVICE (bindIface).
func (o *OperatorNativeWG) ResolveActiveWAN(ctx context.Context, stored *storage.AWGTunnel) string {
	names := NewNWGNames(stored.NWGIndex)

	body, err := o.fetchInterfaceRCI(ctx, names.NDMSName, query.SnapshotRecent)
	if err != nil {
		return ""
	}
	rciState, err := parseRCIInterfaceResponse(body)
	if err != nil || !rciState.Exists || rciState.PeerVia == "" {
		return ""
	}
	return o.wanKernelName(ctx, names.NDMSName, rciState.PeerVia)
}

// bindIface — интерфейс ядра, к которому awg_proxy привяжет свой сокет.
// Привязка — из записи: via на роутере меняется позже слота, той же правкой, а
// у пропавшего пира его нет вовсе. Без привязки via называет выбранный самим
// NDMS WAN — кроме случая, когда на роутере ещё стоит прежняя привязка.
func (o *OperatorNativeWG) bindIface(ctx context.Context, stored *storage.AWGTunnel) string {
	ndmsName := NewNWGNames(stored.NWGIndex).NDMSName
	if stored.ISPInterface != "" {
		return o.wanKernelName(ctx, ndmsName, stored.ISPInterface)
	}
	if o.boundOnRouter(ctx, ndmsName) {
		return ""
	}
	return o.ResolveActiveWAN(ctx, stored)
}

// wanKernelName — имя ядра для привязки via пира; "" — не известно.
func (o *OperatorNativeWG) wanKernelName(ctx context.Context, ndmsName, via string) string {
	sysName := o.queries.Interfaces.ResolveSystemName(ctx, via)
	if sysName == "" || sysName == via {
		// Имени ядра в памяти нет (класс не из ndms.KernelName, ни хук, ни
		// резолвер вслед за списком его не назвали). Return "" so the kmod
		// proxy socket uses the default route instead of crashing with ENODEV.
		o.appLog.Warn("resolve-wan", ndmsName, "peer via "+via+": could not resolve kernel name")
		return ""
	}
	o.appLog.Info("resolve-wan", ndmsName, fmt.Sprintf("peer via %s -> kernel %s", via, sysName))
	return sysName
}

// nextFreeIndex — свободный WireguardN по своему свежему списку
// (InterfaceStore.FreeIndex, F574). Cold path — only at tunnel creation.
func (o *OperatorNativeWG) nextFreeIndex(ctx context.Context) (int, error) {
	idx, ok, err := o.queries.Interfaces.FreeIndex(ctx, "Wireguard", MaxTunnels, nil)
	if err != nil {
		return 0, err
	}
	if ok {
		return idx, nil
	}
	return 0, fmt.Errorf("достигнут максимум NativeWG-туннелей (%d): все интерфейсы Wireguard0..%d в NDMS заняты", MaxTunnels, MaxTunnels-1)
}

// buildKmodConfigResolved builds a KmodConfig with a pre-resolved endpoint IP.
// bindIface is the kernel interface name for SO_BINDTODEVICE (empty = no binding).
func buildKmodConfigResolved(stored *storage.AWGTunnel, endpointIP string, endpointPort int, bindIface string) (KmodConfig, error) {
	// S1-S4 pass through verbatim: header protection needs them >= 12 (the
	// ChaCha20 nonce length), but that is enforced fail-closed by
	// config.ValidateAWG3 at create/update — and these bytes must byte-match
	// the server config, so this is not the place to silently adjust them.
	return KmodConfig{
		EndpointIP:   endpointIP,
		EndpointPort: endpointPort,
		H1:           stored.Interface.H1, H2: stored.Interface.H2,
		H3: stored.Interface.H3, H4: stored.Interface.H4,
		S1: stored.Interface.S1, S2: stored.Interface.S2,
		S3: stored.Interface.S3, S4: stored.Interface.S4,
		Jc: stored.Interface.Jc, Jmin: stored.Interface.Jmin, Jmax: stored.Interface.Jmax,
		PubServerHex: pubKeyToHex(stored.Peer.PublicKey),
		PubClientHex: pubKeyToHex(clientPubKeyFromPrivate(stored.Interface.PrivateKey)),
		I1:           stored.Interface.I1, I2: stored.Interface.I2,
		I3: stored.Interface.I3, I4: stored.Interface.I4, I5: stored.Interface.I5,
		BindIface:              bindIface,
		HeaderProtectionKeyHex: pubKeyToHex(stored.Interface.HeaderProtectionKey),
		RandomTrailers:         stored.Interface.RandomTrailers,
	}, nil
}

// fallbackResolve uses the cached ResolvedEndpointIP from storage when DNS is unavailable
// (e.g. at boot when another tunnel's default route breaks DNS).
func (o *OperatorNativeWG) fallbackResolve(stored *storage.AWGTunnel, resolveErr error) (string, int, error) {
	if stored.ResolvedEndpointIP == "" {
		return "", 0, fmt.Errorf("resolve endpoint: %w (no cached IP)", resolveErr)
	}
	_, portStr, err := net.SplitHostPort(stored.Peer.Endpoint)
	if err != nil {
		return "", 0, fmt.Errorf("resolve endpoint: %w", resolveErr)
	}
	port, _ := strconv.Atoi(portStr)
	o.appLog.Warn("resolve-endpoint", stored.Peer.Endpoint, "DNS failed, using cached IP "+stored.ResolvedEndpointIP)
	return stored.ResolvedEndpointIP, port, nil
}

// resolveEndpointFresh — как resolveEndpointWithFallback, но БЕЗ фолбэка на
// кэшированный ResolvedEndpointIP. Вызывающему нужно живое состояние DNS
// (SyncPeer по результату решает судьбу endpoint-стража), а кэш может нести
// адрес ПРЕЖНЕГО endpoint'а — «подтверждённый» им v4/v6 снял бы стража или
// увёз в ядро чужой адрес.
func (o *OperatorNativeWG) resolveEndpointFresh(endpoint string) (string, int, error) {
	var lastErr error
	for attempt := 1; attempt <= resolveAttempts; attempt++ {
		ip, port, err := o.resolveOnce(endpoint, resolveAttemptTimeout)
		if err == nil {
			return ip, port, nil
		}
		lastErr = err
		if attempt < resolveAttempts {
			time.Sleep(resolveRetryGap)
		}
	}
	return "", 0, lastErr
}

// resolveEndpointWithFallback resolves the tunnel's endpoint with a short retry
// budget, then falls back to the cached ResolvedEndpointIP. On a fresh DNS
// success it records the IP via trackEndpointIP (cache fallbacks are NOT tracked).
func (o *OperatorNativeWG) resolveEndpointWithFallback(stored *storage.AWGTunnel) (string, int, error) {
	var lastErr error
	for attempt := 1; attempt <= resolveAttempts; attempt++ {
		ip, port, err := o.resolveOnce(stored.Peer.Endpoint, resolveAttemptTimeout)
		if err == nil {
			o.trackEndpointIP(stored.ID, ip)
			return ip, port, nil
		}
		lastErr = err
		o.appLog.Debug("resolve-endpoint", stored.Peer.Endpoint,
			fmt.Sprintf("attempt %d/%d failed: %v", attempt, resolveAttempts, err))
		if attempt < resolveAttempts {
			time.Sleep(resolveRetryGap)
		}
	}
	return o.fallbackResolve(stored, lastErr)
}

// resolveOnce runs the injected resolver under a per-attempt timeout. A resolver
// that outlives the timeout is abandoned (its goroutine finishes and the result
// is discarded) and the attempt is reported as a timeout failure.
func (o *OperatorNativeWG) resolveOnce(endpoint string, timeout time.Duration) (string, int, error) {
	type result struct {
		ip   string
		port int
		err  error
	}
	ch := make(chan result, 1)
	go func() {
		ip, port, err := o.resolveFn(endpoint)
		ch <- result{ip, port, err}
	}()
	select {
	case r := <-ch:
		return r.ip, r.port, r.err
	case <-time.After(timeout):
		return "", 0, fmt.Errorf("resolve %s: timeout after %s", endpoint, timeout)
	}
}

// trackEndpointIP records a freshly-resolved endpoint IP for a tunnel.
// Lazy-inits the map so struct-literal construction (tests) is safe.
//
// Адрес, до которого host-route не ставят, не трекаем. Туда попадает
// Peer.Endpoint обфусцированного туннеля (127.0.0.1:<порт> локального релея —
// его резолвит createViaBatch). Оркестратор сохраняет
// GetTrackedEndpointIP в ResolvedEndpointIP (execute.go), а это поле означает
// адрес, до которого ставится host-route: петля затирала бы там адрес target'а
// релея. F230.
//
// Прежнее значение при этом сохраняется: карта отражает последний адрес, под
// которым маршрут действительно ставился.
func (o *OperatorNativeWG) trackEndpointIP(tunnelID, ip string) {
	if netutil.SkipHostRoute(ip) {
		return
	}
	o.trackedMu.Lock()
	defer o.trackedMu.Unlock()
	if o.trackedIP == nil {
		o.trackedIP = make(map[string]string)
	}
	o.trackedIP[tunnelID] = ip
}

// GetTrackedEndpointIP returns the last freshly-resolved endpoint IP for a
// tunnel, or "" if none has been resolved this process lifetime.
func (o *OperatorNativeWG) GetTrackedEndpointIP(tunnelID string) string {
	o.trackedMu.RLock()
	defer o.trackedMu.RUnlock()
	return o.trackedIP[tunnelID]
}

// splitAddressMask splits a CIDR or bare IP into (address, mask).
// - "10.0.0.2/32" → ("10.0.0.2", "255.255.255.255")
// - "10.0.0.2"    → ("10.0.0.2", "255.255.255.255")  (defaults to /32)
// Returns the original input as-is with a /32 mask if parsing fails.
func splitAddressMask(addr string) (string, string) {
	if addr == "" {
		return "", ""
	}
	cidr := addr
	if !strings.Contains(cidr, "/") {
		cidr += "/32"
	}
	ip, ipNet, err := net.ParseCIDR(cidr)
	if err != nil {
		return addr, "255.255.255.255"
	}
	return ip.String(), net.IP(ipNet.Mask).String()
}

// extractIPv4 extracts the IPv4 entry from a WireGuard Address field which
// may contain comma-separated IPv4 and IPv6 (e.g. "172.16.0.2/24, 2606::1/128").
// The CIDR suffix is PRESERVED ("172.16.0.2/24") — callers pass the result
// through splitAddressMask to get (ip, mask) for RCI. Раньше суффикс срезался
// здесь, и splitAddressMask всегда получал голый IP → пользовательская маска
// молча превращалась в /32 (issue #531).
func extractIPv4(addr string) string {
	for _, part := range strings.Split(addr, ",") {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		// Strip existing CIDR for the family check only.
		host := part
		if idx := strings.Index(part, "/"); idx != -1 {
			host = part[:idx]
		}
		// Skip IPv6
		if strings.Contains(host, ":") {
			continue
		}
		return part
	}
	return addr
}

// extractIPv6 extracts the IPv6 address from a WireGuard Address field
// which may contain comma-separated IPv4 and IPv6 (e.g. "172.16.0.2, 2606::1/128").
// Returns the bare IPv6 address WITHOUT CIDR suffix (SetIPv6Address adds /128).
func extractIPv6(addr string) string {
	for _, part := range strings.Split(addr, ",") {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		// Strip CIDR suffix
		host := part
		if idx := strings.Index(part, "/"); idx != -1 {
			host = part[:idx]
		}
		// IPv6 contains ":"
		if strings.Contains(host, ":") {
			return host
		}
	}
	return ""
}

// hasIPv6AllowedIPs checks if AllowedIPs contains any IPv6 entry (e.g. "::/0").
func hasIPv6AllowedIPs(allowedIPs []string) bool {
	for _, ip := range allowedIPs {
		if strings.Contains(ip, ":") {
			return true
		}
	}
	return false
}

// buildASCJSON builds a json.RawMessage for SetASCParams from stored interface fields.
// Returns nil if the config is plain WireGuard (no obfuscation).
// asc3 — прошивка понимает ASC 3.x: только тогда конфиг 3.x несёт параметры
// устройства (без ASC3 они ушли бы на прошивку, которая их не знает).
func buildASCJSON(iface *storage.AWGInterface, asc3 bool) (json.RawMessage, error) {
	if !config.IsAWGObfuscated(iface) {
		return nil, nil
	}
	// Same per-tag limit as the import path: this payload goes to the very
	// same NDMS parser, so an oversized token would be rejected here too.
	split, _ := splitSignatureTags(iface)
	iface = &split

	ver := config.ClassifyAWGVersion(iface)
	if ver == "awg1.5" || ver == "awg2.0" || ver == "awg3" || ver == "awg3.1" {
		params := ndms.ASCParamsExtended{
			ASCParams: ndms.ASCParams{
				Jc: iface.Jc, Jmin: iface.Jmin, Jmax: iface.Jmax,
				S1: iface.S1, S2: iface.S2,
				H1: iface.H1, H2: iface.H2, H3: iface.H3, H4: iface.H4,
			},
			S3: iface.S3, S4: iface.S4,
			I1: iface.I1, I2: iface.I2, I3: iface.I3, I4: iface.I4, I5: iface.I5,
		}
		if asc3 && (ver == "awg3" || ver == "awg3.1") {
			return ascAWG3JSON(params, iface)
		}
		return json.Marshal(params)
	}

	params := ndms.ASCParams{
		Jc: iface.Jc, Jmin: iface.Jmin, Jmax: iface.Jmax,
		S1: iface.S1, S2: iface.S2,
		H1: iface.H1, H2: iface.H2, H3: iface.H3, H4: iface.H4,
	}
	return json.Marshal(params)
}

// ascAWG3JSON дополняет ASC параметрами устройства 3.0/3.1: "N" или "N-M"
// (config.ValidateObfuscation), незаданное — ноль.
func ascAWG3JSON(base ndms.ASCParamsExtended, iface *storage.AWGInterface) (json.RawMessage, error) {
	p := ndms.ASCParamsAWG3{ASCParamsExtended: base, HeaderProtectionKey: iface.HeaderProtectionKey}
	for _, f := range []struct {
		name       string
		v          string
		start, end *int
	}{
		{"ContentPaddingAddition", iface.ContentPaddingAddition, &p.ContentPaddingStart, &p.ContentPaddingEnd},
		{"RekeyAfterTime", iface.RekeyAfterTime, &p.RekeyAfterTimeStart, &p.RekeyAfterTimeEnd},
		{"RekeyTimeout", iface.RekeyTimeout, &p.RekeyTimeoutStart, &p.RekeyTimeoutEnd},
		{"RejectAfterTime", iface.RejectAfterTime, &p.RejectAfterTimeStart, &p.RejectAfterTimeEnd},
		{"KeepaliveTimeout", iface.KeepaliveTimeout, &p.KeepaliveTimeoutStart, &p.KeepaliveTimeoutEnd},
		{"MaxHandshakeAttempts", iface.MaxHandshakeAttempts, &p.MaxHandshakeAttemptsStart, &p.MaxHandshakeAttemptsEnd},
	} {
		if f.v == "" {
			continue
		}
		lo, hi, isRange := strings.Cut(f.v, "-")
		if !isRange {
			hi = lo
		}
		var err1, err2 error
		*f.start, err1 = strconv.Atoi(strings.TrimSpace(lo))
		*f.end, err2 = strconv.Atoi(strings.TrimSpace(hi))
		if err1 != nil || err2 != nil {
			return nil, fmt.Errorf("%s: неверное значение %q", f.name, f.v)
		}
	}
	if iface.RandomTrailers {
		p.RandomTrailers = 1
	}
	if iface.DisableCookies {
		p.DisableCookies = 1
	}
	return json.Marshal(p)
}

// clientPubKeyFromPrivate derives WireGuard public key from a base64 private key.
// Uses crypto/ecdh (Go 1.20+) with X25519.
func clientPubKeyFromPrivate(privKeyBase64 string) string {
	privBytes, err := base64.StdEncoding.DecodeString(privKeyBase64)
	if err != nil || len(privBytes) != 32 {
		return ""
	}

	curve := ecdh.X25519()
	privKey, err := curve.NewPrivateKey(privBytes)
	if err != nil {
		return ""
	}

	return base64.StdEncoding.EncodeToString(privKey.PublicKey().Bytes())
}
