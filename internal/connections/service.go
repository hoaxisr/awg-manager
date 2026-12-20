package connections

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/routing"
)

// ndmsClient is the subset of *transport.Client used by this service.
// The endpoint we read (/show/ip/hotspot) is an
// ad-hoc raw RCI read decoded once — GetStream avoids buffering the full
// response body into memory before parsing.
type ndmsClient interface {
	GetStream(ctx context.Context, path string, fn func(io.Reader) error) error
}

// compile-time check: *transport.Client must satisfy ndmsClient
var _ ndmsClient = (*transport.Client)(nil)

// Service provides connection listing with tunnel resolution.
type Service struct {
	origins originCache
	why     explanationCache
	catalog routing.Catalog
	ndms    ndmsClient
	appLog  *logging.ScopedLogger

	// ifaceAddrs перечисляет локальные адреса kernel-интерфейса.
	// Поле, а не прямой вызов net.InterfaceByName — для юнит-тестов.
	ifaceAddrs func(name string) ([]net.Addr, error)

	// sbMarkProvider отдаёт PolicyMark sb-router-политики (hex-строка
	// вида "0xffffaaa"), когда tproxy-движок активен. nil = не подключён.
	sbMarkProvider func(ctx context.Context) (string, bool)

	// Источники имён WG-пиров (issue #639); nil = резолвим только по MAC.
	wgServers      WGServerPeersLister
	managedServers ManagedServersLister

	fircGroupsFn      func(ctx context.Context) map[uint32]string
	fircGroupsMu      sync.Mutex
	fircGroupsCached  map[uint32]string
	fircGroupsFetched time.Time

	markMu      sync.Mutex
	markCached  uint32
	markOK      bool
	markFetched time.Time

	// snapshots кэширует дорогую часть List: разбор всего conntrack и
	// обогащение КАЖДОЙ записи. Агрегаты (stats, byTunnel, byClient, byDst)
	// считаются по всему набору, поэтому «разбирать только страницу» нельзя —
	// экономить можно лишь на повторах. Вкладка обновляется раз в 30 с, но
	// каждая смена фильтра, сортировки и страницы шла тем же путём заново:
	// на роутере с 10k соединений это 10k разборов и 10k структур в мусор
	// на каждый клик.
	snapshots *snapshotCache
}

// snapshotCache — TTL-кэш на один снимок. Свой, а не общий cache.ListStore:
// у того три свойства, каждое из которых для ЗАПРОСНОГО вызывающего — дефект.
//
//  1. При отказе fetch он отдаёт последнее значение БЕЗ срока годности
//     (cache.TTL.Peek игнорирует TTL). Для conntrack это значит: файл перестал
//     читаться — вкладка бессрочно показывает снимок произвольной давности
//     вместо честного 503, который отдавался раньше.
//  2. Его singleflight замыкается на контексте ПЕРВОГО вызывающего, а здесь это
//     контекст HTTP-запроса. Пользователь щёлкает фильтры, браузер рвёт
//     предыдущий запрос — обогащение best-effort вернёт пустое, и такой
//     обеднённый снимок ляжет в кэш всем остальным.
//  3. Запись из него не выселяется никогда: снимок на 10k соединений жил бы
//     в памяти до перезапуска, на устройстве с 256 МБ и флагом isLowMemory.
type snapshotCache struct {
	samples samples
	ttl     time.Duration

	// Сборка идёт ПОД мьютексом: это и коалесцирование (второй запрос дождётся
	// и возьмёт готовое), и защита от параллельного разбора всей таблицы.
	mu  sync.Mutex
	val *listSnapshot
	at  time.Time
}

func (c *snapshotCache) get(ctx context.Context, build func(context.Context) (*listSnapshot, error)) (*listSnapshot, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.val != nil {
		if time.Since(c.at) < c.ttl {
			return c.val, nil
		}
		c.val, c.at = nil, time.Time{} // протухшее не держим в памяти
	}
	v, err := build(ctx)
	if err != nil {
		return nil, err
	}
	v.catalog()
	c.samples.measure(v)
	c.val, c.at = v, time.Now()
	return v, nil
}

func (c *snapshotCache) invalidate() {
	c.mu.Lock()
	c.val, c.at = nil, time.Time{}

	c.mu.Unlock()
}

// snapshotTTL — окно, в котором повторный запрос берёт готовый разбор.
// Две секунды: conntrack меняется непрерывно, и снимок такой давности от
// свежего пользователь не отличит, а листание страниц становится бесплатным.
const snapshotTTL = 2 * time.Second

// snapshotBuildTimeout ограничивает сборку снимка: чтение /proc плюс
// best-effort обогащение через RCI.
const snapshotBuildTimeout = 15 * time.Second

// InvalidateSnapshot сбрасывает кэш разбора. Зовётся после убийства соединения:
// иначе пользователь жмёт «Убить», список перечитывается — и соединение на месте.
func (s *Service) InvalidateSnapshot() {
	s.snapshots.invalidate()
	w := &s.why
	w.mu.Lock()
	w.latest = nil
	w.history = nil
	w.historyBytes = 0
	w.invalidated = time.Now()
	w.mu.Unlock()
}

// listSnapshot — всё, что не зависит от параметров запроса.
type listSnapshot struct {
	clients, routes        []Bucket
	addresses              map[string][]string
	rateReason             string
	interval               float64
	accounting, incomplete bool
	conns                  []Connection
	stats                  ConnectionStats
	tunnelSummary          map[string]TunnelConnectionInfo
	byTunnel               []Bucket
	byClient               []Bucket
	byDst                  []Bucket
	fetchedAt              time.Time
}

// NewService creates a new connections service.
func NewService(catalog routing.Catalog, ndmsClient ndmsClient, appLogger logging.AppLogger) *Service {
	s := &Service{
		catalog: catalog,
		ndms:    ndmsClient,
		appLog:  logging.NewScopedLogger(appLogger, logging.GroupSystem, logging.SubConnections),
		ifaceAddrs: func(name string) ([]net.Addr, error) {
			ifi, err := net.InterfaceByName(name)
			if err != nil {
				return nil, err
			}
			return ifi.Addrs()
		},
	}
	s.snapshots = &snapshotCache{ttl: snapshotTTL}
	return s
}

// SetSingboxMarkProvider wires the sb-router policy-mark source used to
// attribute tproxy-intercepted flows (no ifw in conntrack).
func (s *Service) SetSingboxMarkProvider(fn func(ctx context.Context) (string, bool)) {
	s.sbMarkProvider = fn
}

const markTTL = 60 * time.Second

// fircMarkMask — биты метки fircd: «обработано» и номер группы (mt-c,
// include/firc/mark.h: FIRC_MARK_HANDLED | FIRC_MARK_GROUP_MASK).
const fircMarkMask = 0x40ff0000

// SetFircGroupsProvider подключает источник «метка группы firc → имя группы».
func (s *Service) SetFircGroupsProvider(fn func(ctx context.Context) map[uint32]string) {
	s.fircGroupsFn = fn
}

// fircGroups — карта меток групп firc, кэш на markTTL.
func (s *Service) fircGroups(ctx context.Context) map[uint32]string {
	if s.fircGroupsFn == nil {
		return nil
	}
	s.fircGroupsMu.Lock()
	defer s.fircGroupsMu.Unlock()
	if time.Since(s.fircGroupsFetched) >= markTTL {
		s.fircGroupsCached, s.fircGroupsFetched = s.fircGroupsFn(ctx), time.Now()
	}
	return s.fircGroupsCached
}

// singboxMark returns the numeric sb-router connmark, cached for markTTL.
func (s *Service) singboxMark(ctx context.Context) (uint32, bool) {
	if s.sbMarkProvider == nil {
		return 0, false
	}
	s.markMu.Lock()
	defer s.markMu.Unlock()
	if time.Since(s.markFetched) < markTTL {
		return s.markCached, s.markOK
	}
	s.markFetched = time.Now()
	s.markCached, s.markOK = 0, false
	if raw, ok := s.sbMarkProvider(ctx); ok {
		hex := strings.TrimPrefix(strings.ToLower(raw), "0x")
		if v, err := strconv.ParseUint(hex, 16, 32); err == nil {
			s.markCached, s.markOK = uint32(v), true
		}
	}
	return s.markCached, s.markOK
}

// List reads conntrack, resolves tunnels and client names, filters, and paginates.
func (s *Service) List(ctx context.Context, params ListParams) (*ListResponse, error) {
	// Normalize params
	if params.Limit <= 0 {
		params.Limit = 50
	}
	if params.Limit > 500 {
		params.Limit = 500
	}
	if params.Offset < 0 {
		params.Offset = 0
	}
	if params.Tunnel == "" {
		params.Tunnel = "all"
	}
	if params.Protocol == "" {
		params.Protocol = "all"
	}

	// Контекст отвязан от запроса: снимок попадёт в кэш и достанется соседям,
	// а браузер рвёт предыдущий запрос на каждом клике по фильтру — отмена
	// одного не должна обеднять данные остальным. Тот же приём, что в
	// internal/tunnel/service/statecache.go.
	buildCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), snapshotBuildTimeout)
	defer cancel()

	snap, err := s.snapshots.get(buildCtx, s.buildSnapshot)
	if err != nil {
		return nil, err
	}

	// 7. Filter
	records := snap.conns
	var routing Routing
	var source *routeSnapshot
	if params.Monitor || params.Engine != "" || params.Mode != "" || params.GroupID != "" || params.OnlyFake || params.OnlyDirect {
		records = s.resolveSnapshot(ctx, snap, &source, &routing)
	}
	filtered := filterIndices(records, params)

	// 7.5. Optional sort over the filtered set (before pagination so sort
	// spans the full dataset, not just the current page).
	//
	// applyFilters ВСЕГДА строит новый срез, поэтому сортировка на месте не
	// достаёт до кэшированного snap.conns. Сторож — TestList_CacheNotReordered.
	if params.View != "analytics" {
		sortIndices(records, filtered, params.SortBy, params.SortDir)
	}

	// 8. Paginate
	total := len(filtered)
	start := params.Offset
	if start > total {
		start = total
	}
	end := start + params.Limit
	if end > total {
		end = total
	}
	page := materialize(records, filtered[start:end], params)

	if page == nil {
		page = []Connection{}
	}
	if params.Monitor {
		w := &s.why
		w.mu.Lock()
		if r := source; r != nil && r.stamp.After(w.invalidated) {
			if r.delivered == nil {
				r.delivered = map[string]bool{}
			}
			for _, c := range page {
				r.delivered[c.FlowID] = true
			}
			if w.latest != r {
				w.archive(r)
			}
		}
		w.mu.Unlock()
	}
	stats := snap.stats
	tunnelSummary := snap.tunnelSummary
	byTunnel := snap.byTunnel
	if source != nil {
		source.summaryOnce.Do(func() {
			source.stats, source.tunnelSummary = computeStats(records)
			for key, info := range snap.tunnelSummary {
				if key != "" && key[0] != '@' {
					if _, exists := source.tunnelSummary[key]; !exists {
						info.Count = 0
						source.tunnelSummary[key] = info
					}
				}
			}
			if info, ok := source.tunnelSummary["@singbox"]; ok && info.Name == "" {
				info.Name = "sing-box"
				source.tunnelSummary["@singbox"] = info
			}
			source.routes = allBuckets(records, tunnelBucketKey)
			source.byTunnel = topBuckets(source.routes)
		})
		stats = source.stats
		tunnelSummary = source.tunnelSummary
		byTunnel = source.byTunnel
	}
	if tunnelSummary == nil {
		tunnelSummary = make(map[string]TunnelConnectionInfo)
	}

	byClient := snap.byClient
	var monitor *Monitor
	if params.Monitor {
		monitor = snap.monitor(params)
		if source != nil {
			monitor.Routes = source.routes
		}
		if params.View != "" {
			monitor.Routing = &routing
			source.dims.Do(func() {
				source.ruleList = allBuckets(records, func(c Connection) (string, string) { return rankKey(&c, "rule") })
				source.outList = allBuckets(records, func(c Connection) (string, string) { return rankKey(&c, "outbound") })
				source.choiceList = allBuckets(records, func(c Connection) (string, string) { return rankKey(&c, "selection") })
				source.engines = allBuckets(records, func(c Connection) (string, string) { return c.Engine, "" })
				source.groupList = allBuckets(records, func(c Connection) (string, string) { return c.GroupID, c.FircGroup })
				source.modes = allBuckets(records, func(c Connection) (string, string) { return c.Mode, "" })
			})
			monitor.Rules = selectedBuckets(source.ruleList, params.RuleKey)
			monitor.Outbounds = selectedBuckets(source.outList, params.OutboundKey, params.RouteKey)
			monitor.Selections = selectedBuckets(source.choiceList, params.SelectionKey)
		}
		if params.View != "" {
			if err := monitor.summarizeIndex(ctx, records, filtered, params.Presentation); err != nil {
				return nil, err
			}
		}
		if source != nil && params.View != "" {
			monitor.Engines = source.engines
			monitor.Groups = source.groupList
			monitor.Modes = source.modes
		} else {
			monitor.Engines = allBuckets(records, func(c Connection) (string, string) { return c.Engine, "" })
			monitor.Groups = allBuckets(records, func(c Connection) (string, string) { return c.GroupID, c.FircGroup })
			monitor.Modes = allBuckets(records, func(c Connection) (string, string) { return c.Mode, "" })
		}
		byClient = topBuckets(snap.clients)
	}
	return &ListResponse{
		Monitor:     monitor,
		Stats:       stats,
		Tunnels:     tunnelSummary,
		ByTunnel:    byTunnel,
		ByClient:    byClient,
		ByDst:       snap.byDst,
		Connections: page,
		Pagination: PaginationInfo{
			Total:    total,
			Offset:   start,
			Limit:    params.Limit,
			Returned: len(page),
		},
		FetchedAt: snap.fetchedAt.Format(time.RFC3339),
	}, nil
}

// buildSnapshot делает всё, что не зависит от параметров запроса: читает
// conntrack, обогащает каждую запись и считает агрегаты. Зовётся через
// s.snapshots, то есть не чаще раза в snapshotTTL.
func (s *Service) buildSnapshot(ctx context.Context) (*listSnapshot, error) {
	// 1. Read conntrack
	rawConns, err := readConntrackFile()
	if err != nil {
		s.appLog.Warn("read-conntrack", "", err.Error())
		return nil, fmt.Errorf("read conntrack: %w", err)
	}

	// 2. Build ifindex map
	ifMap := buildIfindexMap()

	// 3. Build reverse tunnel lookup: kernel iface → (tunnelID, tunnelName)
	tunnelByIface := s.buildTunnelMap(ctx)

	// 4. Resolve client MACs
	clientNames, hosts := s.resolveClientNames(ctx)
	var tun, mode, policy string
	if p := s.why.providers.OwnedTun; p != nil {
		tun, mode, policy = p()
	}

	// 5. Enrich connections. Записи без ifw НЕ отбрасываются — классифицируются.
	localIPs := s.tunnelLocalIPs(tunnelByIface)
	wanIPs := s.wanLocalIPs(s.wanIfaces(ctx))
	sbMark, sbMarkOK := s.singboxMark(ctx)
	fircGroups := s.fircGroups(ctx)

	origins := s.origins.read(ctx)
	conns := make([]Connection, 0, len(rawConns))
	for _, rc := range rawConns {
		c := s.classify(*rc, ifMap, tunnelByIface, localIPs, wanIPs, sbMark, sbMarkOK)
		c.evidence = &Evidence{ReplySrc: rc.replySrc, ReplyDst: rc.replyDst, ReplySP: rc.replySP, ReplyDP: rc.replyDP, Ifw: rc.ifw, Ifl: rc.ifl, Mark: rc.mark, NMark: rc.nmark, Zone: rc.zone, ID: rc.id}

		if tun != "" && c.Interface == tun && c.RouteSource == "ifw" {
			c.RouteClass = "singbox"
			c.RouteSource = "singbox_tun"
			c.TunnelID = ""
			c.TunnelName = "Sing-box"
			c.Mode = mode
			if mode == "fakeip-tun" {
				c.Mode = "fakeip"
			}
		}
		if sbMarkOK && rc.mark == sbMark && c.RouteClass == "singbox" {
			c.policy = policy
		}
		if c.ClientMAC == "" {
			c.ClientMAC = hosts[c.Src]
		}
		if c.ClientMAC != "" {
			c.ClientName = clientNames[strings.ToLower(c.ClientMAC)]
		}
		if name, ok := fircGroups[rc.mark&fircMarkMask]; ok {
			c.FircGroup = name
		}
		origins.annotate(&c, tunnelByIface, rc.mark == 0 && rc.nmark == 0 && rc.replyDst == c.Src && rc.replySrc == c.Dst)
		conns = append(conns, c)
	}

	// 5.5. Клиенты из туннелей приходят без MAC — доименовываем их по IP
	// из описаний WG-пиров, чтобы они выглядели как LAN-устройства (#639).
	applyPeerNames(conns, s.resolvePeerNames(ctx))

	// 6. Compute stats (over ALL connections, before filtering)
	stats, tunnelSummary := computeStats(conns)

	routes := allBuckets(conns, tunnelBucketKey)
	byTunnel := topBuckets(routes)
	byClient := computeBuckets(conns, clientBucketKey)
	byDst := computeBuckets(conns, dstBucketKey)

	// 6.5. Ensure all running tunnels appear in the summary even with 0 connections.
	for iface, ti := range tunnelByIface {
		if _, exists := tunnelSummary[ti.id]; !exists {
			tunnelSummary[ti.id] = TunnelConnectionInfo{
				Name:      ti.name,
				Interface: iface,
				Count:     0,
			}
		}
	}

	return &listSnapshot{
		conns:         conns,
		stats:         stats,
		tunnelSummary: tunnelSummary,
		routes:        routes, byTunnel: byTunnel,
		byClient:  byClient,
		byDst:     byDst,
		fetchedAt: time.Now(),
	}, nil
}

type tunnelInfo struct {
	id   string
	name string
}

// buildTunnelMap creates kernel iface name → tunnel info mapping.
func (s *Service) buildTunnelMap(ctx context.Context) map[string]tunnelInfo {
	result := make(map[string]tunnelInfo)

	entries := s.catalog.ListAll(ctx)
	for _, e := range entries {
		if e.Type == "wan" {
			continue
		}
		kernelIface, running := s.catalog.GetKernelIface(ctx, e.ID)
		if !running || kernelIface == "" {
			continue
		}
		result[kernelIface] = tunnelInfo{
			id:   e.ID,
			name: e.Name,
		}
	}

	return result
}

// localIPHit — атрибуция локального IP к туннелю и его kernel-интерфейсу.
type localIPHit struct {
	iface string
	info  tunnelInfo
}

// tunnelLocalIPs maps each running tunnel's local interface IPs to the
// tunnel — the attribution signal for conntrack entries without ifw:
// src ∈ map — эгресс, привязанный к туннелю; reply-dst ∈ map — SNAT-выход.
func (s *Service) tunnelLocalIPs(tunnelByIface map[string]tunnelInfo) map[string]localIPHit {
	out := make(map[string]localIPHit)
	for iface, ti := range tunnelByIface {
		addrs, err := s.ifaceAddrs(iface)
		if err != nil {
			continue
		}
		for _, a := range addrs {
			ipn, ok := a.(*net.IPNet)
			if !ok || ipn.IP == nil {
				continue
			}
			out[ipn.IP.String()] = localIPHit{iface: iface, info: ti}
		}
	}
	return out
}

// wanIfaces returns kernel iface names of WAN catalog entries (buildTunnelMap
// их пропускает). Нужны, чтобы форвардный SNAT-трафик в WAN без ifw
// классифицировался как direct, а не «Локально».
func (s *Service) wanIfaces(ctx context.Context) []string {
	var out []string
	for _, e := range s.catalog.ListAll(ctx) {
		if e.Type != "wan" {
			continue
		}
		if iface, running := s.catalog.GetKernelIface(ctx, e.ID); running && iface != "" {
			out = append(out, iface)
		}
	}
	return out
}

// wanLocalIPs maps local IPs of WAN interfaces to the iface name.
func (s *Service) wanLocalIPs(ifaces []string) map[string]string {
	out := make(map[string]string)
	for _, iface := range ifaces {
		addrs, err := s.ifaceAddrs(iface)
		if err != nil {
			continue
		}
		for _, a := range addrs {
			if ipn, ok := a.(*net.IPNet); ok && ipn.IP != nil {
				out[ipn.IP.String()] = iface
			}
		}
	}
	return out
}

// classify enriches one raw conntrack entry with route attribution.
// Записи без ifw НЕ отбрасываются (fix: невидимые sing-box/nwg потоки):
// они классифицируются по локальным IP туннелей/WAN и connmark sb-router.
func (s *Service) classify(rc rawConn, ifMap map[int]string,
	tunnelByIface map[string]tunnelInfo, localIPs map[string]localIPHit,
	wanIPs map[string]string, sbMark uint32, sbMarkOK bool) Connection {

	c := rc.Connection
	if rc.ifw != 0 {
		c.RouteSource = "ifw"
		c.Interface = ifMap[rc.ifw]
		if info, ok := tunnelByIface[c.Interface]; ok {
			c.TunnelID, c.TunnelName, c.RouteClass = info.id, info.name, "tunnel"
		} else if c.Interface != "" {
			c.TunnelName = fmt.Sprintf("Direct (%s)", c.Interface)
			c.RouteClass = "direct"
		} else {
			c.TunnelName = "Direct"
			c.RouteClass = "direct"
		}
		return c
	}
	if hit, ok := localIPs[c.Src]; ok {
		c.RouteSource = "source"
		c.Interface = hit.iface
		c.TunnelID, c.TunnelName, c.RouteClass = hit.info.id, hit.info.name, "tunnel"
		return c
	}
	if hit, ok := localIPs[rc.replyDst]; ok {
		c.RouteSource = "reply"
		c.Interface = hit.iface
		c.TunnelID, c.TunnelName, c.RouteClass = hit.info.id, hit.info.name, "tunnel"
		return c
	}
	// Форвардный SNAT в WAN без ifw — это трафик клиента напрямую, не «Локально».
	if iface, ok := wanIPs[rc.replyDst]; ok {
		c.RouteSource = "wan"
		c.Interface = iface
		c.TunnelName = fmt.Sprintf("Direct (%s)", iface)
		c.RouteClass = "direct"
		return c
	}
	if sbMarkOK && rc.mark == sbMark {
		c.RouteSource = "mark"
		c.TunnelName = "sing-box"
		c.RouteClass = "singbox"
		return c
	}
	c.RouteSource = "fallback"
	c.TunnelName = "Локально"
	c.RouteClass = "local"
	return c
}

// resolveClientNames queries NDMS hotspot for MAC → device name mapping.
func (s *Service) resolveClientNames(ctx context.Context) (map[string]string, map[string]string) {
	hosts := map[string]string{}
	result := make(map[string]string)

	var resp struct {
		Host []struct {
			MAC      string `json:"mac"`
			IP       string `json:"ip"`
			Active   any    `json:"active"`
			Name     string `json:"name"`
			Hostname string `json:"hostname"`
		} `json:"host"`
	}
	err := s.ndms.GetStream(ctx, "/show/ip/hotspot", func(r io.Reader) error {
		return json.NewDecoder(r).Decode(&resp)
	})
	if err != nil {
		s.appLog.Warn("resolve-clients", "ndms.hotspot", err.Error())
		return result, hosts
	}
	for _, h := range resp.Host {
		mac := strings.ToLower(h.MAC)
		if h.IP != "" && mac != "" && (h.Active == true || h.Active == "yes" || h.Active == "true" || h.Active == float64(1)) {
			if existing, ok := hosts[h.IP]; ok && existing != mac {
				hosts[h.IP] = ""
			} else {
				hosts[h.IP] = mac
			}
		}
		name := h.Name
		if name == "" {
			name = h.Hostname
		}
		if name != "" {
			result[mac] = name
		}
	}

	return result, hosts
}

// computeStats calculates aggregate statistics and per-tunnel counts.
func computeStats(conns []Connection) (ConnectionStats, map[string]TunnelConnectionInfo) {
	var stats ConnectionStats
	tunnels := make(map[string]TunnelConnectionInfo)

	for _, c := range conns {
		stats.Total++

		switch strings.ToLower(c.Protocol) {
		case "tcp":
			stats.Protocols.TCP++
		case "udp":
			stats.Protocols.UDP++
		case "icmp", "icmpv6":
			stats.Protocols.ICMP++
		}

		switch c.RouteClass {
		case "tunnel":
			stats.Tunneled++
		case "singbox":
			stats.Singbox++
		case "local":
			stats.Local++
		default:
			stats.Direct++
		}

		key := c.TunnelID
		if key == "" {
			key = "@" + c.RouteClass // "@direct" / "@singbox" / "@local"
		}
		info := tunnels[key]
		info.Count++
		if info.Name == "" {
			info.Name = c.TunnelName
			info.Interface = c.Interface
		}
		tunnels[key] = info
	}

	return stats, tunnels
}

// applyFilters returns connections matching the given params.
func applyFilters(conns []Connection, params ListParams) []Connection {
	return materialize(conns, filterIndices(conns, params), params)
}
func materialize(conns []Connection, idx []int, p ListParams) []Connection {
	out := make([]Connection, len(idx))
	for j, i := range idx {
		c := conns[i]
		c.Panel = p.PanelIP != "" && c.Protocol == "tcp" && c.Dst == p.PanelIP && c.DstPort == p.PanelPort
		if p.View != "" {
			c.ExitKey = exitKey(&c)
		}
		out[j] = c
	}
	return out
}
func filterIndices(conns []Connection, params ListParams) []int {
	result := []int{}

	search := strings.ToLower(params.Search)

	for i, c := range conns {
		if params.HideTransport && c.Origin == "transport" || params.HideSystem && c.Origin == "system" {
			continue
		}
		if params.View != "" {
			c.ExitKey = exitKey(&c)
			if params.RuleKey != "" && params.RuleKey != c.RuleKey || params.OutboundKey != "" && params.OutboundKey != c.OutboundKey || params.SelectionKey != "" && params.SelectionKey != c.SelectionKey || params.ExitType != "" && params.ExitType != c.ExitType {
				continue
			}
			if params.RouteKey != "" && params.RouteKey != c.ExitKey && !(params.RouteKey == "@singbox" && (c.Engine == "singbox" || c.RouteClass == "singbox")) || params.DestinationKey != "" && params.DestinationKey != destinationKey(&c) {
				continue
			}
		}
		c.Panel = params.PanelIP != "" && c.Protocol == "tcp" && c.Dst == params.PanelIP && c.DstPort == params.PanelPort
		if (params.HidePanel && c.Panel) || (params.HideWait && c.State == "TIME_WAIT") || (params.VPN && c.RouteClass != "tunnel") || (params.ClientKey != "" && c.ClientKey != params.ClientKey) || (params.DstIP != "" && c.Dst != params.DstIP) || (params.Active && (c.Rate == nil || *c.Rate <= 0)) {
			continue
		}
		if (params.Engine != "" && c.Engine != params.Engine) || (params.GroupID != "" && c.GroupID != params.GroupID) || (params.Mode != "" && c.Mode != params.Mode) || (params.OnlyFake && c.FakeIP == "") || (params.OnlyDirect && (c.RouteClass != "direct" || c.Interface == "")) {
			continue
		}
		// Tunnel filter
		switch params.Tunnel {
		case "all":
			// pass
		case "direct":
			if c.RouteClass != "direct" {
				continue
			}
		case "singbox":
			if c.RouteClass != "singbox" {
				continue
			}
		case "local":
			if c.RouteClass != "local" {
				continue
			}
		default:
			if c.TunnelID != params.Tunnel {
				continue
			}
		}

		// State filter (точное совпадение; "all"/"" = любое).
		if params.State == "none" && c.State != "" {
			continue
		}
		if params.State != "none" && params.State != "" && params.State != "all" && c.State != params.State {
			continue
		}

		// Protocol filter
		if params.Protocol != "all" {
			if !strings.EqualFold(c.Protocol, params.Protocol) {
				// icmp filter also matches icmpv6
				if !(params.Protocol == "icmp" && strings.EqualFold(c.Protocol, "icmpv6")) {
					continue
				}
			}
		}

		// Search filter — matches src/dst IPs, client name, and either port
		// (rendered as decimal so "443" or ":443" both hit).
		if search != "" {
			haystack := strings.ToLower(
				c.Src + ":" + strconv.Itoa(c.SrcPort) + " " +
					c.Dst + ":" + strconv.Itoa(c.DstPort) + " " +
					c.RuleLabel + " " + c.Selection + " " + c.Outbound + " " + c.OutboundType + " " + c.TargetIP + " " + c.Owner + " " + c.Domain + " " + c.RealIP + " " + c.FakeIP + " " + c.FircGroup + " " + c.ClientName + " " + c.Interface + " " + c.TunnelName,
			)
			if !strings.Contains(haystack, search) {
				continue
			}
		}

		result = append(result, i)
	}

	return result
}
