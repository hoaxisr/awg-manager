package router

import (
	"errors"
	"fmt"
	"net/netip"
	"os"
	"reflect"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// FakeIPTunSpec is the input to ensureFakeIPOverlay — every value the
// fakeip-tun mode needs that the overlay cannot derive on its own. It carries
// the kernel tun device, the fakeip pools and the real upstream resolver.
type FakeIPTunSpec struct {
	Iface      string // kernel iface name, e.g. "opkgtun10"
	TunAddr4   string // e.g. "172.18.0.1/30"
	TunAddr6   string // e.g. "fdfe:dcba:9876::1/126" (empty to omit v6)
	MTU        int    //
	Inet4Range string // fakeip v4 pool
	Inet6Range string // fakeip v6 pool (empty to omit v6)
	CachePath  string //
	RealServer string // real upstream resolver, e.g. "1.1.1.1"
	// Stack selects the sing-tun stack: пусто → ключ не пишется, движок берёт
	// собственный стек sing-tun; legacy — "gvisor", "system", "mixed".
	Stack string
	// UDPTimeout is the UDP-NAT expiration for the tun inbound (Go duration
	// string). Empty → DefaultUDPTimeout via resolveUDPTimeout. Without it
	// sing-box falls back to its built-in C.UDPTimeout (5m), so a user who set a
	// longer timeout still lost UDP sessions at exactly 5 minutes in fakeip mode.
	UDPTimeout string
	// UDPNATMax is the udp_nat_max cap for the tun inbound (sing-box 1.14).
	// 0 → engine auto (4096-16384 by memory), key omitted.
	UDPNATMax int
	// ExternalConfiguration — см. Inbound.ExternalConfiguration; false для
	// бинаря, который ключа не знает (не пиннутый).
	ExternalConfiguration bool
	// Sniff — системное правило sniff первым в route.rules (fakeIPSniffWant).
	Sniff bool
}

// boolPtr returns a pointer to v. The tun inbound's auto_route / auto_redirect /
// strict_route fields are *bool so that an explicit false survives JSON
// marshaling (omitempty on a plain bool would drop it, and sing-box would then
// apply its own non-false defaults — e.g. auto_route true, which is exactly
// what fakeip-tun must NOT enable because NDMS owns routing).
func boolPtr(v bool) *bool { return &v }

// tunDNSMode пишется в tun-инбаунды явно (F634). С hijack sing-box заворачивает
// в свой DNS всё, что идёт на соседний адрес tun (DeriveTunDNS) — так клиенты
// fakeip получают ответы: правило hijack-dns {protocol: dns} без sniff перед ним
// этот трафик не ловит. До 1.15.0-alpha.12 hijack был умолчанием всегда, теперь
// только при auto_route, а он у нас выключен.
const tunDNSMode = "hijack"

// ensureFakeIPOverlay injects/normalizes the ENGINE-LOCKED bits of fakeip-tun
// mode into a user-edited *RouterConfig. It is idempotent: calling it multiple
// times with the same spec produces exactly one of each locked element.
//
// Locked bits (keyed as noted):
//   - tun-in Inbound (upserted by Tag=="tun-in") — all boolPtr flags, stack,
//     address list from spec, InterfaceName ALWAYS refreshed to spec.Iface.
//   - fakeip DNSServer (upserted by Type=="fakeip") — pool ranges from spec.
//   - real DNSServer (upserted by Tag=="real") — upstream from spec.RealServer.
//   - cfg.DNS.Final = "real".
//   - cfg.Route.DefaultDomainResolver = &DomainResolver{Server:"real"}.
//   - cfg.Experimental = &Experimental{CacheFile:{Enabled,StoreFakeIP,Path}}.
//   - system rules lead route.rules: sniff (when spec.Sniff), then
//     hijack-dns, then the ip_is_private bypass; all other user rules keep order.
//
// The caller is responsible for validating spec fields (TunAddr4 etc.) before
// calling. ensureFakeIPOverlay is a pure in-place mutator; it does not validate.
func ensureFakeIPOverlay(cfg *RouterConfig, spec FakeIPTunSpec) {
	// --- tun-in inbound ---
	addrs := []string{spec.TunAddr4}
	if spec.TunAddr6 != "" {
		addrs = append(addrs, spec.TunAddr6)
	}
	udpTimeout := resolveUDPTimeout(spec.UDPTimeout)
	// gso и endpoint_independent_nat здесь больше не выставляются: sing-box
	// ≥1.13 удалил `gso` (true — фатальная ошибка при старте, false молча
	// игнорируется; GSO движок теперь включает сам, и только при
	// flow-outbound'ах вида wireguard/tailscale/bridge с TCP, которых у наших
	// слотов нет), а `endpoint_independent_nat` удалён в 1.14 — по умолчанию
	// `udp_mapping`/`udp_filtering` уже endpoint_independent.
	in := Inbound{
		Type:          "tun",
		Tag:           "tun-in",
		InterfaceName: spec.Iface,
		Address:       addrs,
		MTU:           spec.MTU,
		AutoRoute:     boolPtr(false),
		AutoRedirect:  boolPtr(false),
		StrictRoute:   boolPtr(false),
		Stack:         spec.Stack,
		DNSMode:       tunDNSMode,
		UDPTimeout:    udpTimeout,
		UDPNATMax:     spec.UDPNATMax,

		ExternalConfiguration: spec.ExternalConfiguration,
	}
	upsertInbound(cfg, in)

	// --- fakeip DNS server ---
	fakeip := DNSServer{
		Tag:        "fakeip",
		Type:       "fakeip",
		Inet4Range: spec.Inet4Range,
	}
	if spec.Inet6Range != "" {
		fakeip.Inet6Range = spec.Inet6Range
	}
	upsertDNSServerByType(cfg, fakeip)

	// --- real DNS server ---
	upsertDNSServerByTag(cfg, DNSServer{Tag: "real", Type: "udp", Server: spec.RealServer})

	// --- scalar locked bits ---
	cfg.DNS.Final = "real"
	cfg.Route.DefaultDomainResolver = &DomainResolver{Server: "real"}
	cfg.Experimental = &Experimental{CacheFile: &CacheFile{
		Enabled:     true,
		StoreFakeIP: true,
		StoreDNS:    StoreDNSForCachePath(spec.CachePath),
		Path:        spec.CachePath,
	}}

	// --- hijack-dns ahead of user rules ---
	forceHijackFirst(cfg)

	// --- ip_is_private→direct right after it (mirrors tproxy EnsureSystemRules) ---
	forcePrivateBypassAfterHijack(cfg)

	// --- sniff ahead of everything ---
	forceSniffFirst(cfg, spec.Sniff)

	// --- fakeip DNS rules: restrict query_type to A/AAAA ---
	normalizeFakeIPDNSRules(cfg)

	// --- UDP idle-timeout override (route-options), same as tproxy path ---
	cfg.EnsureUDPTimeoutRule(udpTimeout)
}

// upsertInbound replaces the first Inbound with the same Tag in-place, or
// appends if none exists. Inbound is a value type; the slice element is
// replaced by index to avoid aliasing.
func upsertInbound(cfg *RouterConfig, in Inbound) {
	for i, existing := range cfg.Inbounds {
		if existing.Tag == in.Tag {
			cfg.Inbounds[i] = in
			return
		}
	}
	cfg.Inbounds = append(cfg.Inbounds, in)
}

// upsertDNSServerByTag replaces the first DNSServer with the same Tag
// in-place, or appends if none exists.
func upsertDNSServerByTag(cfg *RouterConfig, sv DNSServer) {
	for i, existing := range cfg.DNS.Servers {
		if existing.Tag == sv.Tag {
			cfg.DNS.Servers[i] = sv
			return
		}
	}
	cfg.DNS.Servers = append(cfg.DNS.Servers, sv)
}

// upsertDNSServerByType replaces the first DNSServer with the same Type
// in-place, or appends if none exists. Used for "fakeip" (there is only
// ever one fakeip server).
func upsertDNSServerByType(cfg *RouterConfig, sv DNSServer) {
	for i, existing := range cfg.DNS.Servers {
		if existing.Type == sv.Type {
			cfg.DNS.Servers[i] = sv
			return
		}
	}
	cfg.DNS.Servers = append(cfg.DNS.Servers, sv)
}

// forceHijackFirst removes every Rule with Action=="hijack-dns" from
// cfg.Route.Rules and prepends exactly one {Action:"hijack-dns",
// Protocol:"dns"} at index 0. All other rules are preserved in order.
func forceHijackFirst(cfg *RouterConfig) {
	filtered := cfg.Route.Rules[:0]
	for _, r := range cfg.Route.Rules {
		if r.Action != "hijack-dns" {
			filtered = append(filtered, r)
		}
	}
	hijack := Rule{Action: "hijack-dns", Protocol: "dns"}
	cfg.Route.Rules = append([]Rule{hijack}, filtered...)
}

// fakeIPSniffRule — системное правило sniff режима FakeIP. Условие «любой
// адрес» отбирает соединения по настоящим адресам: у соединения на адрес из пула
// движок к этому месту уже заменил назначение именем, которое клиент спросил у
// DNS, и условие не совпадает. Сниффить такие нельзя: SNI для доменных правил
// важнее имени из пула, а у клиента с подменным SNI (REALITY, fronting) это
// чужое имя.
func fakeIPSniffRule() Rule {
	return Rule{Action: "sniff", IPCIDR: []string{"0.0.0.0/0", "::/0"}}
}

func isFakeIPSniffRule(r Rule) bool {
	r.Label = ""
	return reflect.DeepEqual(r, fakeIPSniffRule())
}

// forceSniffFirst ставит системное правило sniff первым либо снимает его;
// правила sniff, написанные пользователем, не трогает. По настоящим адресам в
// tun идут клиенты серверов (fakeip_ingress.go), устройства с выходом на туннель
// и маршруты по подсетям: их домен известен только из SNI/Host, протокол (quic,
// bittorrent) — тоже только от сниффера. Раньше hijack-dns — чтобы его
// {protocol: dns} узнавал запрос к любому резолверу.
func forceSniffFirst(cfg *RouterConfig, enabled bool) {
	rules := slices.DeleteFunc(cfg.Route.Rules, isFakeIPSniffRule)
	if enabled {
		rules = slices.Insert(rules, 0, fakeIPSniffRule())
	}
	cfg.Route.Rules = rules
}

// issueFakeIPSniffInert — сниффер включён, но ядро для него старое.
const issueFakeIPSniffInert = "fakeip-sniffer-inert"

// fakeIPSniffWant — ставить ли правило sniff в cfg. Со сниффером правило
// «домен → direct» срабатывает и на соединение по настоящему адресу, ведущему в
// tun; ядро, у которого direct возвращается в свой tun, ушло бы в петлю.
// Версия ядра пока неизвестна — остаётся как есть, иначе правило мигало бы.
func (s *ServiceImpl) fakeIPSniffWant(sr storage.SingboxRouterSettings, cfg *RouterConfig) bool {
	if !sr.SnifferEnabled || s.deps.Singbox == nil {
		return false
	}
	safe, known := s.deps.Singbox.TunLoopSafe()
	if !known {
		return slices.ContainsFunc(cfg.Route.Rules, isFakeIPSniffRule)
	}
	return safe
}

// fakeIPSniffIssue — замечание «сниффер включён, но не действует».
func (s *ServiceImpl) fakeIPSniffIssue(sr storage.SingboxRouterSettings) (Issue, bool) {
	if !sr.Enabled || sr.RoutingMode != stateFakeIPTun || !sr.SnifferEnabled || s.deps.Singbox == nil {
		return Issue{}, false
	}
	if safe, known := s.deps.Singbox.TunLoopSafe(); safe || !known {
		return Issue{}, false
	}
	return Issue{Severity: "warning", Kind: issueFakeIPSniffInert,
		Message: "Сниффер FakeIP включён, но не действует: установленное ядро sing-box старее нужного. Обновите ядро — сниффер заработает сам."}, true
}

// forcePrivateBypassAfterHijack ensures exactly one {ip_is_private:true,
// outbound:"direct"} rule exists in cfg.Route.Rules right after the
// hijack-dns rule (at index 1). Idempotent: if any ip_is_private rule
// already exists anywhere in route.rules, nothing is added. Mirrors the
// private-bypass insertion in EnsureSystemRules (config.go).
func forcePrivateBypassAfterHijack(cfg *RouterConfig) {
	for _, r := range cfg.Route.Rules {
		if r.IPIsPrivate != nil && *r.IPIsPrivate {
			return // already present — don't duplicate
		}
	}
	// Find the hijack-dns rule position (forceHijackFirst already ran, so it
	// is at index 0 in the normal case, but we scan defensively).
	insertPos := 1
	for i, r := range cfg.Route.Rules {
		if r.Action == "hijack-dns" {
			insertPos = i + 1
			break
		}
	}
	truePtr := true
	privateRule := Rule{IPIsPrivate: &truePtr, Outbound: "direct"}
	newRules := make([]Rule, 0, len(cfg.Route.Rules)+1)
	newRules = append(newRules, cfg.Route.Rules[:insertPos]...)
	newRules = append(newRules, privateRule)
	newRules = append(newRules, cfg.Route.Rules[insertPos:]...)
	cfg.Route.Rules = newRules
}

// normalizeFakeIPDNSRules sets QueryType to ["A","AAAA"] on every DNS rule
// whose Server is "fakeip". When QueryType is empty it is set; when it
// contains entries outside {A,AAAA} those are filtered out. This enforces
// the engine invariant that fakeip only handles IP-type queries — HTTPS and
// other record types cause sing-box to log "only IP queries are supported by
// fakeip" and must fall through to dns.final="real" instead.
func normalizeFakeIPDNSRules(cfg *RouterConfig) {
	for i, r := range cfg.DNS.Rules {
		if r.Server != "fakeip" {
			continue
		}
		if len(r.QueryType) == 0 {
			cfg.DNS.Rules[i].QueryType = []string{"A", "AAAA"}
			continue
		}
		// Intersect: keep only A and AAAA.
		filtered := cfg.DNS.Rules[i].QueryType[:0]
		for _, qt := range r.QueryType {
			if qt == "A" || qt == "AAAA" {
				filtered = append(filtered, qt)
			}
		}
		if len(filtered) == 0 {
			cfg.DNS.Rules[i].QueryType = []string{"A", "AAAA"}
		} else {
			cfg.DNS.Rules[i].QueryType = filtered
		}
	}
}

// applyOutboundDomainResolver returns a copy of outbounds in which every
// outbound carrying a HOSTNAME Server (non-empty, not a parseable IP literal)
// is given DomainResolver{Server: resolver} — unless the caller already set a
// resolver, which is preserved. The input slice and its elements are not
// mutated (a fresh slice is returned; Outbound is a value type so element
// copies are independent).
//
// Why: in fakeip-tun mode the system DNS path returns fake addresses for
// hostnames. A proxy endpoint specified by hostname (e.g. server: "vpn.foo.io")
// would otherwise resolve to a fake address and the tunnel could never connect
// — a self-deadlock. Pinning such outbounds to the "real" resolver makes the
// proxy endpoint resolve to its true address.
//
// No-op cases (left untouched): empty Server (the v1 default for IP-bound
// `direct` + `bind_interface` outbounds — they carry no hostname to poison),
// and Server holding a v4 or v6 IP literal (no DNS resolution happens, so no
// fakeip risk).
func applyOutboundDomainResolver(outbounds []Outbound, resolver string) []Outbound {
	out := make([]Outbound, len(outbounds))
	copy(out, outbounds)
	for i := range out {
		if out[i].DomainResolver != nil {
			continue // respect caller's choice
		}
		if isHostname(out[i].Server) {
			out[i].DomainResolver = &DomainResolver{Server: resolver}
		}
	}
	return out
}

// isHostname reports whether s is a non-empty string that is NOT a bare IP
// literal — i.e. something that must go through DNS resolution. An empty string
// (no server) and any parseable v4/v6 address return false.
func isHostname(s string) bool {
	if s == "" {
		return false
	}
	if _, err := netip.ParseAddr(s); err == nil {
		return false // it's an IP literal, not a hostname
	}
	return true
}

// FakeIPPoolCollisions checks every fakeip pool CIDR against every configured
// LAN/tunnel subnet CIDR and returns one human-readable warning per TRUE
// overlap (netip.Prefix.Overlaps — containment in either direction or partial
// overlap, NOT string equality). Both address families are handled; a v4 pool
// never collides with a v6 subnet and vice versa (Overlaps is false across
// families). Empty and malformed entries are skipped silently. Returns nil when
// no overlap is found.
//
// Purpose: the fakeip pool MUST be a synthetic range that does not coincide
// with any real subnet the router serves, otherwise a fake address would shadow
// (or be shadowed by) a real destination and routing would break. The caller
// surfaces these warnings at config time.
func FakeIPPoolCollisions(pools []string, subnets []string) []string {
	parsedPools := parsePrefixes(pools)
	parsedSubnets := parsePrefixes(subnets)

	var warnings []string
	for _, p := range parsedPools {
		for _, sub := range parsedSubnets {
			if p.prefix.Overlaps(sub.prefix) {
				warnings = append(warnings, fmt.Sprintf(
					"fakeip pool %s overlaps configured subnet %s", p.raw, sub.raw))
			}
		}
	}
	return warnings
}

// namedPrefix pairs a parsed prefix with its original (canonicalized) text so
// collision warnings can echo what the caller passed in.
type namedPrefix struct {
	prefix netip.Prefix
	raw    string
}

// parsePrefixes parses each CIDR, skipping empty/malformed entries. Masked()
// canonicalizes (e.g. "10.0.0.5/24" → "10.0.0.0/24") so Overlaps is exact and
// the echoed text is the network form.
func parsePrefixes(cidrs []string) []namedPrefix {
	out := make([]namedPrefix, 0, len(cidrs))
	for _, c := range cidrs {
		if c == "" {
			continue
		}
		p, err := netip.ParsePrefix(c)
		if err != nil {
			continue // skip malformed gracefully
		}
		masked := p.Masked()
		out = append(out, namedPrefix{prefix: masked, raw: masked.String()})
	}
	return out
}

// DeriveTunDNS computes the fakeip-tun client DNS address for a /30, given the
// tun interface's own address in CIDR form (e.g. "172.18.0.1/30", where .1 is
// the router's host on the link). It returns the OTHER usable host of the /30
// (the sing-box tun side), e.g. "172.18.0.2". This is the address surfaced for
// manual client DNS configuration (awg-manager does not push it via DHCP).
//
// A /30 has exactly four addresses: network, two usable hosts, broadcast. The
// router owns one usable host; the DNS address is the other usable host so a
// client DNS pointed at it lands inside the tun where sing-box listens — NOT
// the router's own .1 (which would loop DNS back to the router, bypassing
// fakeip).
//
// Errors on: non-/30 prefixes, IPv6 (the client DNS address is v4), the
// network or broadcast address given as the iface host, a result that equals
// the iface's own host (defensive — should be impossible for a valid /30 host),
// and malformed input.
func DeriveTunDNS(ifaceCIDR string) (string, error) {
	p, err := netip.ParsePrefix(ifaceCIDR)
	if err != nil {
		return "", fmt.Errorf("derive tun dns: parse %q: %w", ifaceCIDR, err)
	}
	if !p.Addr().Is4() {
		return "", fmt.Errorf("derive tun dns: %q is not IPv4", ifaceCIDR)
	}
	if p.Bits() != 30 {
		return "", fmt.Errorf("derive tun dns: %q is not a /30", ifaceCIDR)
	}

	own := p.Addr()
	network := p.Masked().Addr() // .0
	host1 := network.Next()      // .1 (first usable)
	host2 := host1.Next()        // .2 (second usable)
	broadcast := host2.Next()    // .3

	if own == network || own == broadcast {
		return "", fmt.Errorf("derive tun dns: %q is the network or broadcast address", ifaceCIDR)
	}

	var dns netip.Addr
	switch own {
	case host1:
		dns = host2
	case host2:
		dns = host1
	default:
		// Unreachable for a valid /30 host, but guard anyway.
		return "", fmt.Errorf("derive tun dns: %q is not a usable host of its /30", ifaceCIDR)
	}

	if dns == own {
		return "", fmt.Errorf("derive tun dns: derived DNS equals iface address %q", own)
	}
	return dns.String(), nil
}

// FakeIPCacheNeedsReset reports whether the persisted fakeip cache must be
// discarded because the configured pool ranges no longer match the ranges the
// cache was last built with.
//
// fakeip persists a name↔synthetic-address map in sing-box's cache_file
// (store_fakeip). If the pool RANGE changes, the persisted map becomes stale:
// it would hand clients addresses drawn from the OLD pool and resolve them to
// the wrong domains (spec §3.6). Detecting a mismatch lets the caller wipe the
// cache before starting sing-box so the map is rebuilt against the new pool.
//
// Both families are compared (v4 stored-vs-configured AND v6 stored-vs-
// configured); a difference in EITHER returns true. Each non-empty range is
// normalized via netip.ParsePrefix(...).Masked().String() before comparison so
// cosmetically-different-but-equal CIDRs (e.g. "198.18.0.5/15" vs
// "198.18.0.0/15") compare equal. If a value fails to parse, that pair falls
// back to a trimmed exact-string compare (no panic). A family that is empty on
// both sides counts as unchanged; an empty stored side against a non-empty
// configured side (first provision) counts as changed, forcing a clean cache.
func FakeIPCacheNeedsReset(storedInet4, storedInet6, configuredInet4, configuredInet6 string) bool {
	return rangeChanged(storedInet4, configuredInet4) ||
		rangeChanged(storedInet6, configuredInet6)
}

// rangeChanged reports whether stored and configured describe a different pool
// range for one family. See FakeIPCacheNeedsReset for the normalization and
// empty-side semantics.
func rangeChanged(stored, configured string) bool {
	s := strings.TrimSpace(stored)
	c := strings.TrimSpace(configured)
	if s == "" && c == "" {
		return false // family absent on both sides
	}
	if s == "" || c == "" {
		return true // first provision (or removal) — force a clean cache
	}
	return normalizeRange(s) != normalizeRange(c)
}

// normalizeRange canonicalizes a CIDR to its masked network form so equal pools
// written differently compare equal. Unparseable input falls back to the
// trimmed original string (compared verbatim against the other side).
func normalizeRange(cidr string) string {
	p, err := netip.ParsePrefix(strings.TrimSpace(cidr))
	if err != nil {
		return strings.TrimSpace(cidr)
	}
	return p.Masked().String()
}

// ResetFakeIPCache removes the sing-box cache file at path so the next start
// rebuilds fakeip mappings from scratch. Idempotent: a missing file is not an
// error. The caller passes the configured cache path (e.g. the operator's
// defaultCacheDBPath); this helper stays path-agnostic and side-effect-pure
// beyond the single file removal.
func ResetFakeIPCache(path string) error {
	err := os.Remove(path)
	if err == nil || errors.Is(err, os.ErrNotExist) {
		return nil
	}
	return fmt.Errorf("reset fakeip cache %q: %w", path, err)
}
