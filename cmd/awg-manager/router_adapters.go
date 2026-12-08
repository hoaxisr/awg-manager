package main

import (
	"context"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/accesspolicy"
	"github.com/hoaxisr/awg-manager/internal/diagnostics"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/opkgtun"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	"github.com/hoaxisr/awg-manager/internal/singbox/dnsrewrite"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/tunnel/sysinfo"
)

// Compile-time guarantees that the adapters satisfy their router-side
// interfaces — catches interface drift at the declaration line instead
// of at the wiring callsite in main.go.
var (
	_ router.AccessPolicyProvider = (*routerAccessPolicyAdapter)(nil)
	_ router.KeenDNSInfoProvider  = keenDNSInfoAdapter{}
)

// routerAccessPolicyAdapter projects the accesspolicy.Service surface
// into router.AccessPolicyProvider. main.go owns this projection so
// router doesn't import accesspolicy types directly.
type routerAccessPolicyAdapter struct {
	svc accesspolicy.Service
}

func (a *routerAccessPolicyAdapter) GetPolicyMark(ctx context.Context, name string) (string, error) {
	return a.svc.GetPolicyMark(ctx, name)
}

func (a *routerAccessPolicyAdapter) ListPolicyExits(ctx context.Context, iface string) ([]ndmsquery.PolicyDefaultExit, error) {
	return a.svc.ListPolicyExits(ctx, iface)
}

func (a *routerAccessPolicyAdapter) PermitInterface(ctx context.Context, name, iface string, order int) error {
	return a.svc.PermitInterface(ctx, name, iface, order)
}

func (a *routerAccessPolicyAdapter) DenyInterface(ctx context.Context, name, iface string) error {
	return a.svc.DenyInterface(ctx, name, iface)
}

func (a *routerAccessPolicyAdapter) AssignDevice(ctx context.Context, mac, name string) error {
	return a.svc.AssignDevice(ctx, mac, name)
}

func (a *routerAccessPolicyAdapter) UnassignDevice(ctx context.Context, mac string) error {
	return a.svc.UnassignDevice(ctx, mac)
}

func (a *routerAccessPolicyAdapter) ListDevicesForPolicy(ctx context.Context, policyName string) ([]router.PolicyDevice, error) {
	devices, err := a.svc.ListDevices(ctx)
	if err != nil {
		return nil, err
	}
	out := make([]router.PolicyDevice, 0, len(devices))
	for _, d := range devices {
		out = append(out, router.PolicyDevice{
			MAC:   d.MAC,
			IP:    d.IP,
			Name:  d.Name,
			Bound: d.Policy == policyName,
		})
	}
	return out, nil
}

func (a *routerAccessPolicyAdapter) ListPolicies(ctx context.Context) ([]router.PolicyInfo, error) {
	policies, err := a.svc.List(ctx)
	if err != nil {
		return nil, err
	}
	out := make([]router.PolicyInfo, 0, len(policies))
	for _, p := range policies {
		// Drop NDMS policies that don't belong to the built-in
		// Policy0..PolicyN pool (e.g. HR-NEO creates user-named ones).
		// They share NDMS storage but use a different policy model and
		// must not appear in the singbox-router policy picker.
		if !accesspolicy.IsStandardPolicyName(p.Name) {
			continue
		}
		mark, _ := a.svc.GetPolicyMark(ctx, p.Name) // best-effort; empty is fine
		out = append(out, router.PolicyInfo{
			Name:         p.Name,
			Description:  p.Description,
			Mark:         mark,
			DeviceCount:  p.DeviceCount,
			IsOurDefault: p.Description == "awgm-router",
		})
	}
	return out, nil
}

func (a *routerAccessPolicyAdapter) CreatePolicy(ctx context.Context, description string) (router.PolicyInfo, error) {
	// Выходы политике здесь не выдаются: они зависят от режима захвата и
	// ставятся при его включении (router/policy_wan.go). Прежний permit WAN с
	// order 100 на 5.01 отвергался (order — позиция в списке, на пустой
	// политике допустим только 0) и оставлял политику-сироту, а в policy-tun
	// WAN вторым выходом — обход туннеля (F440). Метку NDMS выдаёт и без permit.
	p, err := a.svc.Create(ctx, description)
	if err != nil {
		return router.PolicyInfo{}, err
	}
	mark, _ := a.svc.GetPolicyMark(ctx, p.Name)
	return router.PolicyInfo{
		Name:         p.Name,
		Description:  p.Description,
		Mark:         mark,
		DeviceCount:  0,
		IsOurDefault: p.Description == "awgm-router",
	}, nil
}

// Compile-time guarantees for the WAN-interface and bindable-interface listers.
var _ router.WANInterfaceLister = (*routerWANInterfaceAdapter)(nil)
var _ router.BindableInterfaceLister = (*routerWANInterfaceAdapter)(nil)

// routerWANInterfaceAdapter bridges ndmsquery.InterfaceStore's ListWAN
// (returns []wan.Interface) into router.WANInterfaceLister (returns
// []router.WANInterfaceInfo). router is decoupled from concrete ndms types
// via consumer-owned interfaces (DIP), so the projection lives in main
// alongside the other router adapters.
type routerWANInterfaceAdapter struct {
	store *ndmsquery.InterfaceStore
	// nativeProxies returns kernel names of KeenOS-native (non-ours) proxy
	// interfaces. Only set on the bindable-interfaces instance; nil on the
	// WAN instance. Used by ListBindable to surface native SOCKS proxies (#323).
	nativeProxies func(context.Context) ([]string, error)
	// foreign — отметки «Сторонний интерфейс»; sysNet — /sys/class/net.
	// Только у экземпляра списка привязки (issue #935).
	foreign func() []string
	sysNet  string
	// awg — интерфейсы AWG-туннелей (каталог awgoutbounds, D1). Только у
	// экземпляра списка привязки.
	awg func(ctx context.Context) ([]awgoutbounds.Interface, error)
}

func (a *routerWANInterfaceAdapter) ListWAN(ctx context.Context) ([]router.WANInterfaceInfo, error) {
	ifaces, err := a.store.ListWAN(ctx)
	if err != nil {
		return nil, err
	}
	out := make([]router.WANInterfaceInfo, 0, len(ifaces))
	for _, iface := range ifaces {
		out = append(out, router.WANInterfaceInfo{
			Name:     iface.Name,
			ID:       iface.ID,
			Label:    iface.Label,
			Up:       iface.Up,
			Priority: iface.Priority,
		})
	}
	return out, nil
}

var _ router.IngressResolver = (*routerIngressResolverAdapter)(nil)

// routerIngressResolverAdapter резолвит "managed:WireguardN" → kernel-имя
// ("nwgN") через InterfaceStore.ResolveSystemName. iface:-ref'ы router
// резолвит сам без адаптера. Живёт в main — router декаплен от конкретных
// типов internal/ndms через consumer-owned контракты (DIP), как и WAN-адаптер.
type routerIngressResolverAdapter struct {
	store *ndmsquery.InterfaceStore
}

func (a *routerIngressResolverAdapter) Resolve(ctx context.Context, ref string) string {
	const prefix = "managed:"
	if !strings.HasPrefix(ref, prefix) {
		return ""
	}
	return a.store.ResolveSystemName(ctx, strings.TrimPrefix(ref, prefix))
}

// Compile-time satisfaction for the directly-wired policy-tun deps: оба
// реализуют router-интерфейсы структурно, без адаптера. OpkgTun, DefaultRoute
// и SegmentNAT идут через адаптеры подтверждения (ndms_confirm_adapters.go).
var (
	_ router.RunningConfigReader = (*ndmsquery.RunningConfigStore)(nil)
	// WAN-цель static-NAT в source-preserve — интерфейс дефолтного маршрута.
	_ router.DefaultGatewayResolver = (*ndmsquery.RouteStore)(nil)
)

var _ router.NATStateReader = (*routerNATStateAdapter)(nil)

// routerNATStateAdapter сводит два независимых стора (/show/rc/ip/nat и
// /show/rc/ip/static) в один router-контракт: имена List разводятся, чтобы
// одна структура могла отдать оба списка.
type routerNATStateAdapter struct {
	nat    *ndmsquery.NATStore
	static *ndmsquery.StaticNATStore
}

func (a *routerNATStateAdapter) ListNAT(ctx context.Context) ([]ndmsquery.NATEntry, error) {
	return a.nat.List(ctx)
}

func (a *routerNATStateAdapter) ListStaticNAT(ctx context.Context) ([]ndmsquery.StaticNATEntry, error) {
	return a.static.List(ctx)
}

var _ router.StaticRouteProvider = (*routerStaticRouteAdapter)(nil)

// routerStaticRouteAdapter translates router.StaticRouteSpec (router-local
// mirror) into ndmscommand.StaticRouteSpec field-for-field. The router keeps
// its own spec to stay decoupled from concrete ndms command types (DIP), so
// it's duplicated and bridged here. Интерфейс подтверждается свежим списком
// (F546): постановка на отсутствующий — ошибка, снятие — nil.
type routerStaticRouteAdapter struct {
	routes *ndmscommand.RouteCommands
	ifaces *ndmsquery.InterfaceStore
}

// toNDMSRoute translates the router-local StaticRouteSpec mirror into the
// concrete ndmscommand.StaticRouteSpec field-for-field (including V6);
// Interface — подтверждённый iface с именем r.Interface.
func toNDMSRoute(r router.StaticRouteSpec, iface ndmsquery.Confirmed) ndmscommand.StaticRouteSpec {
	return ndmscommand.StaticRouteSpec{
		Interface: iface,
		Host:      r.Host,
		Network:   r.Network,
		Mask:      r.Mask,
		Reject:    r.Reject,
		Comment:   r.Comment,
		V6:        r.V6,
	}
}

func (a *routerStaticRouteAdapter) AddStaticRoute(ctx context.Context, r router.StaticRouteSpec) error {
	return confirmSet(ctx, a.ifaces, r.Interface, func(c ndmsquery.Confirmed) error { return a.routes.AddStaticRoute(ctx, toNDMSRoute(r, c)) })
}

func (a *routerStaticRouteAdapter) RemoveStaticRoute(ctx context.Context, r router.StaticRouteSpec) error {
	return confirmTeardown(ctx, a.ifaces, r.Interface, func(c ndmsquery.Confirmed) error { return a.routes.RemoveStaticRoute(ctx, toNDMSRoute(r, c)) })
}

// ForInterface — одно подтверждение на серию маршрутов по iface (циклы CIDR
// fakeip). Подтверждение живёт в замыканиях, не в поле структуры.
func (a *routerStaticRouteAdapter) ForInterface(ctx context.Context, iface string) (router.BoundStaticRoutes, bool, error) {
	c, _, ok, err := a.ifaces.Confirm(ctx, iface)
	if err != nil || !ok {
		return nil, false, err
	}
	do := func(r router.StaticRouteSpec, send func(ndmscommand.StaticRouteSpec) error) error {
		if r.Interface != c.Name() {
			return fmt.Errorf("маршрут на %s через подтверждение %s", r.Interface, c.Name())
		}
		return send(toNDMSRoute(r, c))
	}
	return boundStaticRoutes{
		add: func(ctx context.Context, r router.StaticRouteSpec) error {
			return do(r, func(s ndmscommand.StaticRouteSpec) error { return a.routes.AddStaticRoute(ctx, s) })
		},
		remove: func(ctx context.Context, r router.StaticRouteSpec) error {
			return do(r, func(s ndmscommand.StaticRouteSpec) error { return a.routes.RemoveStaticRoute(ctx, s) })
		},
	}, true, nil
}

// boundStaticRoutes — router.BoundStaticRoutes из ForInterface.
type boundStaticRoutes struct {
	add, remove func(context.Context, router.StaticRouteSpec) error
}

func (b boundStaticRoutes) AddStaticRoute(ctx context.Context, r router.StaticRouteSpec) error {
	return b.add(ctx, r)
}

func (b boundStaticRoutes) RemoveStaticRoute(ctx context.Context, r router.StaticRouteSpec) error {
	return b.remove(ctx, r)
}

var _ router.OpkgTunIndexLister = (*routerOpkgTunIndexAdapter)(nil)

// routerOpkgTunIndexAdapter отвечает на ДВА разных вопроса, и их нельзя
// смешивать в одной карте.
//
// LiveOpkgTunIndices — что существует в ядре ПРЯМО СЕЙЧАС. Этой картой
// проверяются «жив ли мой прежний интерфейс» и «можно ли переиспользовать свой
// удержанный номер», поэтому запись NDMS без устройства сюда попадать не
// должна: иначе смерть интерфейса после краха читалась бы как жизнь.
//
// Номера, удерживаемые ЗАПИСЯМИ NDMS, собирает отдельный поставщик занятости
// (ndmsHolders) поверх того же store. Проверено на стенде 5.01.C.3.0-1:
// `ndmc -c "interface OpkgTun12"` создаёт и запись, и устройство, но после
// `ip link del opkgtun12` запись живёт дальше со `state: error`, а в /sys
// устройства нет. Такой номер занят — выдать его нельзя, хотя интерфейс мёртв.
type routerOpkgTunIndexAdapter struct {
	store *ndmsquery.InterfaceStore
	// listSys — чтение kernel-половины; поле ради тестируемости отказа.
	listSys func() ([]int, error)
}

func (a *routerOpkgTunIndexAdapter) LiveOpkgTunIndices(context.Context) (map[int]bool, error) {
	listSys := a.listSys
	if listSys == nil {
		listSys = sysinfo.ListSystemInterfaces
	}
	sysNums, err := listSys()
	if err != nil {
		// Недосчёт занятых номеров — единственное направление, дающее
		// коллизию, поэтому отказ, а не пустая карта: пустая читается как
		// «все номера свободны».
		return nil, fmt.Errorf("list system interfaces: %w", err)
	}
	live := make(map[int]bool, len(sysNums))
	for _, n := range sysNums {
		live[n] = true
	}
	return live, nil
}

// opkgTunScanner returns the router Deps.OpkgTunScan hook: NDMS OpkgTun
// interface IDs stamped with the given description — the reap's persist-less
// fakeip-orphan fallback. "OpkgTun" is the NDMS (CamelCase) ID prefix, the
// same convention tunNDMSName produces on the router side.
func opkgTunScanner(store *ndmsquery.InterfaceStore) func(ctx context.Context, description string) ([]string, error) {
	return func(ctx context.Context, description string) ([]string, error) {
		all, err := store.List(ctx)
		if err != nil {
			return nil, err
		}
		var ids []string
		for _, i := range all {
			if strings.HasPrefix(i.ID, "OpkgTun") && i.Description == description {
				ids = append(ids, i.ID)
			}
		}
		return ids, nil
	}
}

// ListBindable returns router interfaces a user can bind an outbound to:
// egress-capable (security-level "public"), minus our own auto-managed
// interfaces — except KeenOS-native proxies (kernel t2sN whose NDMS ProxyN is
// not ours), which are rescued from the auto-managed exclusion (#323).
// Interfaces already bound by an outbound are kept (#709, #961).
func (a *routerWANInterfaceAdapter) ListBindable(ctx context.Context) ([]router.WANInterfaceInfo, error) {
	ifaces, err := a.store.ListAll(ctx)
	if err != nil {
		return nil, err
	}
	// On lookup error, leave native empty (fail-safe: don't offer a proxy we
	// can't prove is non-ours, avoiding a routing loop through our own t2s).
	native := map[string]bool{}
	if a.nativeProxies != nil {
		if names, e := a.nativeProxies(ctx); e == nil {
			for _, n := range names {
				native[n] = true
			}
		}
	}
	return a.withForeign(ctx, filterBindable(ifaces, native, a.awgMatcher(ctx))), nil
}

// awgMatcher — «это интерфейс AWG-туннеля»: членство в каталоге awgoutbounds
// (D1). Каталог не ответил — прежние префиксы имён туннелей, как у отказа на
// сохранении (router.awgBindErr): не предлагать то, что сохранение отклонит.
func (a *routerWANInterfaceAdapter) awgMatcher(ctx context.Context) func(string) bool {
	if a.awg == nil {
		return func(string) bool { return false }
	}
	list, err := a.awg(ctx)
	if err != nil {
		return router.IsTunnelIfaceName
	}
	set := map[string]bool{}
	for _, i := range list {
		set[i.Name] = true
	}
	return func(n string) bool { return set[n] }
}

// withForeign дописывает отмеченные сторонние интерфейсы (issue #935) в
// список привязки: foreign задан только у экземпляра списка привязки, ошибка
// NDMS не прячет отметки — они показываются без подписи.
func (a *routerWANInterfaceAdapter) withForeign(ctx context.Context, out []router.WANInterfaceInfo) []router.WANInterfaceInfo {
	if a.foreign == nil {
		return out
	}
	marked := a.foreign()
	if len(marked) == 0 {
		return out
	}
	list, err := a.store.List(ctx)
	if err != nil {
		list = nil // отмеченные всё равно показываем — без подписи NDMS
	}
	return append(out, foreignBindable(marked, list, a.sysNet)...)
}

// foreignBindable — отмеченные сторонние интерфейсы для списка привязки
// (issue #935). ListAll их не отдаёт (opkgtun* режет isOwnTunnel, интерфейса
// ядра NDMS не знает), поэтому добавляем отдельно. Состояние: OpkgTun — по
// link из NDMS (connected события не обновляют — OnLayerChanged ведёт только
// Link/State/IPv4), интерфейс ядра — по /sys/class/net.
func foreignBindable(marked []string, list []ndms.Interface, sysNet string) []router.WANInterfaceInfo {
	// Запись NDMS для opkgtunN ищется по НОМЕРУ (IndexOf от ID записи):
	// SystemName бывает пустым — wireToInterface обнуляет непохожее имя, а
	// батч-резолвер молча пропускает сбои.
	byIdx := make(map[int]ndms.Interface, len(list))
	for _, i := range list {
		if n, ok := opkgtun.IndexOf(i.ID); ok {
			byIdx[n] = i
		}
	}
	out := make([]router.WANInterfaceInfo, 0, len(marked))
	for _, name := range marked {
		info := router.WANInterfaceInfo{Name: name, Label: name, Foreign: true}
		n, isOpkg := opkgtun.IndexOf(name)
		if rec, ok := byIdx[n]; isOpkg && ok {
			info.ID = rec.ID
			info.Type = rec.Type
			if rec.Description != "" {
				info.Label = rec.Description
			}
			info.Up = rec.Link == "up"
		} else if _, err := os.Stat(filepath.Join(sysNet, name)); err != nil {
			info.Absent = true
		} else {
			info.Up = sysCarrier(sysNet, name)
		}
		out = append(out, info)
	}
	return out
}

// filterBindable keeps egress interfaces (security-level "public") minus AWG
// tunnel interfaces (isAWG — каталог awgoutbounds) and names of the panel and
// firmware, rescuing KeenOS-native proxies in the native set.
func filterBindable(ifaces []ndms.AllInterface, native map[string]bool, isAWG func(string) bool) []router.WANInterfaceInfo {
	out := make([]router.WANInterfaceInfo, 0, len(ifaces))
	for _, iface := range ifaces {
		// Egress only: drops LAN bridges, switch ports, LAN VLANs.
		if iface.SecurityLevel != "public" {
			continue
		}
		// Точка доступа (и радио под ней) — не выход в интернет, хотя NDMS
		// ставит ей security-level public (стенд 5.02.A.11: AccessPoint0
		// public). После детерминированного дедупа ListAll (F475) ra0 шёл
		// бы в список привязки всегда. Wi-Fi-клиент (WifiStation) — выход,
		// его оставляем.
		if iface.Type == "AccessPoint" || iface.Type == "WifiMaster" {
			continue
		}
		// Интерфейс AWG-туннеля определяет каталог awgoutbounds (D1): выход
		// через него — только в 15-awg.json (список «Выходы через AWG»).
		if isAWG(iface.Name) {
			continue
		}
		// Имена панели и прошивки (isPanelIfaceName: opkgtun/awgm/nwg — туннели,
		// серверы, tun sing-box; прокси t2s/proxy), кроме спасённых
		// KeenOS-native прокси (#323). wg*/awg* вне каталога — userland-программы,
		// обычные интерфейсы.
		if isPanelIfaceName(iface.Name) && !native[iface.Name] {
			continue
		}
		out = append(out, router.WANInterfaceInfo{
			Name:  iface.Name,
			Label: iface.Label,
			Up:    iface.Up,
			Type:  iface.Type,
		})
	}
	return out
}

// keenDNSInfoAdapter собирает данные пресета keendns с самого роутера: FQDN
// из /show/ndns и IPv4, к которым роутер направляет свои KeenDNS-имена —
// статические записи ndnproxy по зонам KeenDNS плюс адрес доступа в режиме
// direct, где статической записи нет вовсе (issue #729).
type keenDNSInfoAdapter struct {
	keendns  *ndmsquery.KeenDNSStore
	dnsProxy *ndmsquery.DNSProxyStatusStore
}

func (a keenDNSInfoAdapter) KeenDNSInfo(ctx context.Context) (string, []string, error) {
	var fqdn string
	var addrs []string
	if a.keendns != nil {
		info, err := a.keendns.Get(ctx)
		if err != nil {
			return "", nil, err
		}
		if info != nil && info.Enabled {
			fqdn = info.Domain
			if ip := net.ParseIP(info.Address); ip != nil && ip.To4() != nil {
				addrs = append(addrs, ip.String())
			}
			if ip := net.ParseIP(info.Address6); ip != nil && ip.To4() == nil {
				addrs = append(addrs, ip.String())
			}
		}
	}
	if a.dnsProxy != nil {
		raw, err := a.dnsProxy.List(ctx)
		if err != nil {
			return "", nil, err
		}
		proxies, err := diagnostics.ParseDNSProxy(raw)
		if err != nil {
			return "", nil, err
		}
		zones := keenDNSBypassZones(fqdn)
		static := diagnostics.StaticIPv4InZones(proxies,
			dnsrewrite.KeenDNSHosts(), zones)
		// IPv6-адреса тех же имён — для правил перехвата IPv6. Семейства идут
		// одним списком; router раскладывает их сам (setKeenDNSBypass).
		static = append(static, diagnostics.StaticIPv6InZones(proxies,
			dnsrewrite.KeenDNSHosts(), zones)...)
		for _, ip := range static {
			if !slices.Contains(addrs, ip) {
				addrs = append(addrs, ip)
			}
		}
	}
	return fqdn, addrs, nil
}

// keenDNSBypassZones returns the known KeenDNS/NetcrazeDNS zones plus the
// router's own FQDN (when non-empty and not already in the list) so static
// ndnproxy records for the router and its 4th-level subdomains are collected
// even for unlisted zones.
func keenDNSBypassZones(fqdn string) []string {
	zones := dnsrewrite.KeenDNSZones()
	fqdn = strings.TrimSuffix(strings.ToLower(strings.TrimSpace(fqdn)), ".")
	if fqdn == "" {
		return zones
	}
	for _, z := range zones {
		if fqdn == z || strings.HasSuffix(fqdn, "."+z) {
			return zones
		}
	}
	return append(zones, fqdn)
}

// routerSegmentDetailsAdapter отдаёт router описание и адресацию сегмента по
// NDMS-имени: экран source-preserve показывает сети человеку, а системные
// `Home`/`Wireguard1` он знает только по веб-морде роутера.
type routerSegmentDetailsAdapter struct {
	store *ndmsquery.InterfaceStore
}

func (a *routerSegmentDetailsAdapter) SegmentInfo(ctx context.Context, ndmsName string) (router.SegmentInfo, error) {
	iface, err := a.store.Get(ctx, ndmsName)
	if err != nil {
		return router.SegmentInfo{}, err
	}
	if iface == nil {
		return router.SegmentInfo{}, nil
	}
	return router.SegmentInfo{
		Label:   iface.Description,
		Address: iface.Address,
		Mask:    iface.Mask,
	}, nil
}
