package managed

import (
	"context"
	"fmt"
	"net"
	"strconv"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/peersubnet"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// rfc1918Networks lists the private IPv4 ranges that are valid for a
// managed WireGuard server. Anything outside these blocks is rejected
// to prevent the user from picking a public-routed range that would
// silently steal traffic destined for the real Internet host.
var rfc1918Networks = []*net.IPNet{
	mustParseCIDR("10.0.0.0/8"),
	mustParseCIDR("172.16.0.0/12"),
	mustParseCIDR("192.168.0.0/16"),
}

func mustParseCIDR(s string) *net.IPNet {
	_, n, err := net.ParseCIDR(s)
	if err != nil {
		panic(err)
	}
	return n
}

// usedSubnet is one occupied address space already configured on the
// router, paired with a label suitable for surfacing in error messages.
type usedSubnet struct {
	id    string // NDMS id интерфейса; пуст у синтетических записей
	label string
	cidr  *net.IPNet
	// off — рабочего адреса у интерфейса нет, подсеть только в настройках: он
	// выключен.
	off bool
}

// neighbourScope — какие соседи по роутеру мешают подсети сервера. Порт занят
// всегда, и у выключенного: роутер назначить его второму не даёт, а подсеть —
// даёт, отказывая лишь включить обоих сразу (KeeneticOS 5.2).
type neighbourScope int

const (
	// anyNeighbour — новая подсеть: занимает её и выключенный интерфейс.
	anyNeighbour neighbourScope = iota
	// workingNeighbour — восстановление: подсеть уже выдана клиентам,
	// выключенный сосед не повод оставить их без сервера.
	workingNeighbour
	// sameSubnet — правка, не меняющая подсеть: пересечение, возникшее раньше,
	// не мешает менять остальное.
	sameSubnet
)

// parseManagedSubnet converts (address, mask) — where mask is either
// a CIDR prefix length or dotted notation — into the CIDR network the
// host belongs to. The returned IPNet has the host bits cleared.
func parseManagedSubnet(address, mask string) (*net.IPNet, error) {
	ip := net.ParseIP(address).To4()
	if ip == nil {
		return nil, fmt.Errorf("invalid IPv4 address: %s", address)
	}
	prefix, err := maskToPrefix(mask)
	if err != nil {
		return nil, err
	}
	cidr := &net.IPNet{
		IP:   ip.Mask(net.CIDRMask(prefix, 32)),
		Mask: net.CIDRMask(prefix, 32),
	}
	return cidr, nil
}

// validatePeerTunnelIP enforces the rules a managed-server peer tunnel IP must
// satisfy: inside the server subnet, not the server's own address, and (for
// subnets larger than /31) not the network or broadcast address. subnet.IP must
// be the masked network address (parseManagedSubnet returns it so). Single
// source of truth — AddPeer, restore preflight and merge preflight all use it,
// so the network/broadcast carve-out can't drift out of one path.
func validatePeerTunnelIP(subnet *net.IPNet, serverIP, ip net.IP) error {
	if !subnet.Contains(ip) {
		return fmt.Errorf("tunnel IP %s is not in server subnet %s", ip, subnet)
	}
	if serverIP != nil && ip.Equal(serverIP) {
		return fmt.Errorf("tunnel IP %s is the server's own address", ip)
	}
	ones, bits := subnet.Mask.Size()
	if ones < bits-1 { // /31 and /32 have no network/broadcast
		if ip.Equal(subnet.IP) {
			return fmt.Errorf("tunnel IP %s is the network address", ip)
		}
		broadcast := make(net.IP, len(subnet.IP))
		for i := range subnet.IP {
			broadcast[i] = subnet.IP[i] | ^subnet.Mask[i]
		}
		if ip.Equal(broadcast) {
			return fmt.Errorf("tunnel IP %s is the broadcast address", ip)
		}
	}
	return nil
}

// maskToPrefix accepts "24" or "255.255.255.0" and returns 24.
func maskToPrefix(mask string) (int, error) {
	if n, err := strconv.Atoi(mask); err == nil {
		if n < 0 || n > 32 {
			return 0, fmt.Errorf("invalid mask: /%d", n)
		}
		return n, nil
	}
	dotted := net.ParseIP(mask).To4()
	if dotted == nil {
		return 0, fmt.Errorf("invalid mask: %s", mask)
	}
	ones, bits := net.IPMask(dotted).Size()
	if bits != 32 {
		return 0, fmt.Errorf("invalid mask: %s", mask)
	}
	return ones, nil
}

// validateRFC1918 rejects addresses outside 10/8, 172.16/12, 192.168/16.
func validateRFC1918(address string) error {
	ip := net.ParseIP(address).To4()
	if ip == nil {
		return fmt.Errorf("invalid IPv4 address: %s", address)
	}
	for _, n := range rfc1918Networks {
		if n.Contains(ip) {
			return nil
		}
	}
	return fmt.Errorf("адрес %s должен быть из приватных диапазонов RFC1918 (10/8, 172.16/12, 192.168/16)", address)
}

// validateHostAddress rejects the network and broadcast addresses of
// the chosen subnet — neither can be assigned to the WireGuard
// interface as a host address.
func validateHostAddress(address string, cidr *net.IPNet) error {
	ip := net.ParseIP(address).To4()
	if ip == nil {
		return fmt.Errorf("invalid IPv4 address: %s", address)
	}
	prefix, _ := cidr.Mask.Size()
	// /31 and /32 don't have meaningful network/broadcast — accept.
	if prefix >= 31 {
		return nil
	}
	if ip.Equal(cidr.IP) {
		return fmt.Errorf("адрес %s — это адрес сети %s, а не хоста", address, cidr.String())
	}
	broadcast := lastIP(cidr)
	if ip.Equal(broadcast) {
		return fmt.Errorf("адрес %s — это broadcast подсети %s, а не хоста", address, cidr.String())
	}
	return nil
}

// lastIP returns the broadcast (last) address of a /n IPv4 network.
func lastIP(cidr *net.IPNet) net.IP {
	ip := cidr.IP.To4()
	mask := cidr.Mask
	out := make(net.IP, 4)
	for i := 0; i < 4; i++ {
		out[i] = ip[i] | ^mask[i]
	}
	return out
}

// subnetsOverlap is true when either network contains the other's
// network address.
func subnetsOverlap(a, b *net.IPNet) bool {
	return peersubnet.Overlaps(a, b)
}

// listUsedSubnets queries every router interface and returns the
// occupied (address, mask) pairs as CIDRs. The interface whose NDMS
// id matches excludeIface is skipped — this lets Update accept the
// server's own current subnet without flagging it as a conflict.
// On RCI failure returns (nil, error); the caller decides whether
// to degrade gracefully.
//
// Снимок, а не карта: адрес/маску нашего только что созданного сервера хуки
// приносят не целиком (ifipchanged — без маски), а Invalidate после команды
// лишь метит карту грязной — снимок по метке читает свежий список (F546).
func (s *Service) listUsedSubnets(ctx context.Context, excludeIface string) ([]usedSubnet, error) {
	snap, err := s.queries.Interfaces.Snapshot(ctx, query.SnapshotRecent)
	if err != nil {
		return nil, err
	}
	return s.usedSubnetsOf(ctx, snap.Records(), excludeIface)
}

// lanBridges — LAN-бриджи роутера, в том числе выключенные: сегмент,
// выбранный у сервера, при их выключении не становится неизвестным.
func (s *Service) lanBridges(ctx context.Context) ([]query.LANBridge, error) {
	ifaces, err := s.queries.Interfaces.List(ctx)
	if err != nil {
		return nil, err
	}
	if ifaces, err = s.queries.WGServers.WithConfiguredAddresses(ctx, ifaces); err != nil {
		return nil, err
	}
	return query.LANBridgesOf(ifaces), nil
}

// reserveServerSubnet — validateServerParams и резервация подсети и порта
// одним шагом (F554): два параллельных создания (или правка) проверяли
// параметры до того, как любое из них ставило адрес на роутере и запись в
// хранилище, и оба проходили с одной подсетью или портом. serverSubnetMu
// делает «проверка + резервация» атомарными: вторая проверка видит
// резервацию первой. Снятие безопасно и без него — проверка снимает
// резервации ДО списка, а release зовётся после Invalidate (адрес на роутере
// или интерфейс снесён) и после записи в хранилище; лок release берёт только
// ради карты. excludeIface — сервер правки ("" — создание). release вызвать
// ровно один раз.
func (s *Service) reserveServerSubnet(ctx context.Context, address, mask string, port int, excludeIface string, scope neighbourScope) (release func(), err error) {
	s.serverSubnetMu.Lock()
	defer s.serverSubnetMu.Unlock()
	subs, ports := s.reservationsLocked()
	if err := s.validateServerParams(ctx, address, mask, port, excludeIface, scope, subs, ports); err != nil {
		return nil, err
	}
	cidr, err := parseManagedSubnet(address, mask)
	if err != nil {
		return nil, err
	}
	// Подпись — описание сервера, а не интерфейса: в тексте ошибки она стоит
	// и после «с интерфейсом», и в сетях за клиентом без префикса.
	label := "создаваемый сервер"
	if excludeIface != "" {
		label = "сервер " + excludeIface + " (правка)"
	}
	u := &usedSubnet{label: label, cidr: cidr}
	pt := &usedPort{owner: label, port: port}
	if s.inflight == nil {
		s.inflight = make(map[*usedSubnet]struct{})
		s.inflightPorts = make(map[*usedPort]struct{})
	}
	s.inflight[u] = struct{}{}
	s.inflightPorts[pt] = struct{}{}
	return func() {
		s.serverSubnetMu.Lock()
		delete(s.inflight, u)
		delete(s.inflightPorts, pt)
		s.serverSubnetMu.Unlock()
	}, nil
}

// reservations — подсети и порты серверов в создании или правке (см.
// reserveServerSubnet).
func (s *Service) reservations() ([]usedSubnet, []usedPort) {
	s.serverSubnetMu.Lock()
	defer s.serverSubnetMu.Unlock()
	return s.reservationsLocked()
}

func (s *Service) reservationsLocked() ([]usedSubnet, []usedPort) {
	subs := make([]usedSubnet, 0, len(s.inflight))
	for u := range s.inflight {
		subs = append(subs, *u)
	}
	ports := make([]usedPort, 0, len(s.inflightPorts))
	for p := range s.inflightPorts {
		ports = append(ports, *p)
	}
	return subs, ports
}

// usedSubnetsOf — разбор listUsedSubnets над уже прочитанным списком.
func (s *Service) usedSubnetsOf(ctx context.Context, all []ndms.Interface, excludeIface string) ([]usedSubnet, error) {
	configured, err := s.queries.WGServers.WithConfiguredAddresses(ctx, all)
	if err != nil {
		return nil, err
	}
	out := make([]usedSubnet, 0, len(all))
	for i, iface := range configured {
		if iface.Address == "" || iface.Mask == "" {
			continue
		}
		if excludeIface != "" && iface.ID == excludeIface {
			continue
		}
		cidr, perr := parseManagedSubnet(iface.Address, iface.Mask)
		if perr != nil {
			continue
		}
		label := iface.Description
		if label == "" {
			label = iface.SystemName
		}
		if label == "" {
			label = iface.ID
		}
		out = append(out, usedSubnet{id: iface.ID, label: label, cidr: cidr, off: all[i].Address == ""})
	}
	return out, nil
}

// findConflict returns the first occupied subnet that overlaps with
// the candidate, or nil if there's no conflict.
func findConflict(candidate *net.IPNet, used []usedSubnet) *usedSubnet {
	for i := range used {
		if subnetsOverlap(candidate, used[i].cidr) {
			return &used[i]
		}
	}
	return nil
}

// usedPort pairs a Wireguard listen port with a description of its owner;
// returned by listUsedListenPorts so the caller can produce a useful error
// message if the candidate collides.
type usedPort struct {
	owner string
	port  int
}

// listUsedListenPorts returns the listen ports already claimed: by other
// AWGM-managed servers (from storage) and by every other WireguardN on the
// router — system servers and nativewg tunnels alike (F1037). The router's
// view of our own servers is not consulted: storage is what we apply, and the
// cached view may still carry the port an edit has just replaced. The
// interface whose name matches excludeIface is skipped so Update can keep its
// current port.
func (s *Service) listUsedListenPorts(ctx context.Context, excludeIface string) ([]usedPort, error) {
	all := s.settings.GetManagedServers()
	out := make([]usedPort, 0, len(all))
	ours := map[string]bool{excludeIface: true}
	for _, sv := range all {
		ours[sv.InterfaceName] = true
		if sv.InterfaceName == excludeIface || sv.ListenPort == 0 {
			continue
		}
		out = append(out, usedPort{owner: "сервер " + sv.InterfaceName, port: sv.ListenPort})
	}
	router, err := s.queries.WGServers.ListenPorts(ctx)
	if err != nil {
		return nil, err
	}
	// Порт, на котором правимый сервер уже стоит вместе с чужим: правке
	// остальных полей это не помеха. KeeneticOS 5.2 такого не допускает,
	// прежние прошивки не проверены.
	shared := 0
	for _, p := range router {
		if p.ID == excludeIface {
			shared = p.Port
		}
	}
	for _, p := range router {
		if ours[p.ID] || p.Port == shared {
			continue
		}
		owner := "интерфейс " + p.ID
		if p.Description != "" {
			owner = fmt.Sprintf("интерфейс «%s» (%s)", p.Description, p.ID)
		}
		out = append(out, usedPort{owner: owner, port: p.Port})
	}
	return out, nil
}

// peersFitSubnet — годятся ли адреса пиров для новой подсети сервера. Роутер
// разрешает пиру только его адрес, а в .conf он уже выдан: за сменой подсети
// он не переедет, и клиент молча перестал бы работать (F1037).
func peersFitSubnet(peers []storage.ManagedPeer, address, mask string) error {
	subnet, err := parseManagedSubnet(address, mask)
	if err != nil {
		return err
	}
	stray := 0
	for _, p := range peers {
		ip, _, err := net.ParseCIDR(p.TunnelIP)
		if err != nil || validatePeerTunnelIP(subnet, net.ParseIP(address), ip) != nil {
			stray++
		}
	}
	if stray > 0 {
		return fmt.Errorf("подсеть не изменена: в %s не помещаются адреса клиентов: %d. Сначала смените эти адреса или удалите клиентов", subnet, stray)
	}
	return nil
}

// findPortConflict returns the first interface that already uses port,
// or nil if free.
func findPortConflict(port int, used []usedPort) *usedPort {
	for i := range used {
		if used[i].port == port {
			return &used[i]
		}
	}
	return nil
}

// SuggestAddress is the exported entry point for the API handler.
func (s *Service) SuggestAddress(ctx context.Context) (string, string, error) {
	return s.suggestAddress(ctx)
}

// suggestAddress walks a deterministic list of /24 candidates from the
// 10/8, 172.16/12 and 192.168/16 private blocks and returns the first
// network whose .1 host is free against the live interface list. The
// preferred order (10.10/16 first, then 10.20…10.250) avoids the
// commonly-occupied 10.0.0.0/24 — many ISPs and Keenetic LAN defaults
// claim it.
//
// Returns address (".1" host) and CIDR prefix as strings. Falls back
// to "10.10.0.1"/"24" when every candidate is taken (effectively never).
func (s *Service) suggestAddress(ctx context.Context) (string, string, error) {
	used, err := s.listUsedSubnets(ctx, "")
	if err != nil {
		s.log.Warn("suggest-address: cannot read interface list, returning fallback", "error", err)
		return "10.10.0.1", "24", nil
	}
	for _, candidate := range candidateNetworks() {
		if findConflict(candidate, used) == nil {
			host := firstHost(candidate)
			return host.String(), "24", nil
		}
	}
	return "10.10.0.1", "24", nil
}

// candidateNetworks builds the deterministic search order for
// suggestAddress. Step-of-10 in 10/8 first (round numbers, rarely
// occupied), then dense scan of 10/8, then 172.16/12, then 192.168/16.
func candidateNetworks() []*net.IPNet {
	out := make([]*net.IPNet, 0, 256+16+256)

	// 10.10.0.0/24, 10.20.0.0/24, ..., 10.250.0.0/24
	for i := 10; i <= 250; i += 10 {
		out = append(out, mustParseCIDR(fmt.Sprintf("10.%d.0.0/24", i)))
	}
	// 10.0.0.0/24 ... 10.255.0.0/24 (skip already enumerated multiples-of-10)
	for i := 0; i <= 255; i++ {
		if i%10 == 0 && i >= 10 && i <= 250 {
			continue
		}
		out = append(out, mustParseCIDR(fmt.Sprintf("10.%d.0.0/24", i)))
	}
	// 172.16.0.0/24 ... 172.31.0.0/24
	for i := 16; i <= 31; i++ {
		out = append(out, mustParseCIDR(fmt.Sprintf("172.%d.0.0/24", i)))
	}
	// 192.168.0.0/24 ... 192.168.255.0/24
	for i := 0; i <= 255; i++ {
		out = append(out, mustParseCIDR(fmt.Sprintf("192.168.%d.0/24", i)))
	}
	return out
}

// firstHost returns the .1 host of an IPv4 network.
func firstHost(cidr *net.IPNet) net.IP {
	ip := cidr.IP.To4()
	out := make(net.IP, 4)
	copy(out, ip)
	out[3]++
	return out
}
