package firc

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"sort"
	"strconv"
	"strings"
)

const (
	// VoWiFiGroupID is the reserved 8-hex FIRC group ID managed for VoWiFi and custom noFakeip direct DNS rules.
	// Note: c100d001 is KeenDNSGroupID and c100d002 is globalGroupID.
	VoWiFiGroupID = "c100d003"

	extBypassChain        = "FEXT_BYPASS"
	fircHandledMark       = "0x40000000/0x40ff0000"
	fircHandledMaskHex    = "0x40ff0000"
	maxBypassGroupIfaces  = 4
	maxBypassPortSlots    = 15
	maxBypassDNSNameBytes = 253
	maxBypassDNSLabelLen  = 63
)

// ErrInvalidBypassConfig indicates invalid bypass presets, ports, subnets, or domains in ExtConfig.
var ErrInvalidBypassConfig = errors.New("firc: invalid bypass config")

var lastFextBypassSig string

type fircBypassPresetDef struct {
	UDP     []int
	TCP     []int
	Domains []string
}

var voWiFiDomains = []string{
	"3gppnetwork.org",
	"3gpp.org",
}

var fircBypassPresets = map[string]fircBypassPresetDef{
	"vowifi": {
		UDP:     []int{500, 4500},
		Domains: voWiFiDomains,
	},
	"l2tp": {
		UDP: []int{500, 4500, 1701},
	},
	"ntp": {
		UDP: []int{123},
	},
	"netbios-smb": {
		UDP: []int{137, 138},
		TCP: []int{139, 445},
	},
	"keendns": {},
}

var detectFircWANInterfacesFn = detectFircWANInterfacesDefault

type bypassPortRange struct {
	From int
	To   int
}

func (pr bypassPortRange) slots() int {
	if pr.From == pr.To {
		return 1
	}
	return 2
}

func (pr bypassPortRange) colonSpec() string {
	if pr.From == pr.To {
		return strconv.Itoa(pr.From)
	}
	return fmt.Sprintf("%d:%d", pr.From, pr.To)
}

func hasExplicitBypassFields(ext ExtConfig) bool {
	return ext.BypassConfigured ||
		ext.BypassPresets != nil ||
		ext.BypassExtraPorts != nil ||
		ext.BypassExtraSubnets != nil ||
		ext.BypassDomains != nil
}

// IsGroupAutolistEligible reports whether a FIRC group can receive autolist rules
// (excludes the managed VoWiFi bypass group, DNS-only groups, block groups, and noFakeip groups).
func IsGroupAutolistEligible(g Group) bool {
	return g.ID != VoWiFiGroupID &&
		strings.TrimSpace(g.Block) == "" &&
		!g.IsBlock() &&
		!g.IsDNSOnly() &&
		!g.Resolve.NoFakeIP
}

func isBypassActiveForRuntime(ext ExtConfig) bool {
	norm := normalizeExtConfig(ext)
	return len(norm.BypassPresets) > 0 ||
		len(norm.BypassExtraPorts) > 0 ||
		len(norm.BypassExtraSubnets) > 0 ||
		len(norm.BypassDomains) > 0
}

func isValidBypassDomain(s string) bool {
	if len(s) == 0 || len(s) > maxBypassDNSNameBytes {
		return false
	}
	labels := strings.Split(s, ".")
	for _, lbl := range labels {
		if len(lbl) == 0 || len(lbl) > maxBypassDNSLabelLen {
			return false
		}
		for i := 0; i < len(lbl); i++ {
			c := lbl[i]
			ok := (c >= 'a' && c <= 'z') ||
				(c >= 'A' && c <= 'Z') ||
				(c >= '0' && c <= '9') ||
				c == '-' || c == '_'
			if !ok {
				return false
			}
		}
	}
	return true
}

func isValidBypassInterfaceName(s string) bool {
	if len(s) == 0 || len(s) > 15 || s == "." || s == ".." {
		return false
	}
	for i := 0; i < len(s); i++ {
		c := s[i]
		ok := (c >= 'a' && c <= 'z') ||
			(c >= 'A' && c <= 'Z') ||
			(c >= '0' && c <= '9') ||
			c == '.' || c == '_' || c == '-' || c == '@'
		if !ok {
			return false
		}
	}
	return true
}

func normalizeExtBypassConfig(ext ExtConfig) ExtConfig {
	if !hasExplicitBypassFields(ext) {
		return ext
	}
	// Only preserve explicit/configured presets; initial router VoWiFi defaults are seeded
	// on runtime start (ensureDefaultBypassExtConfig) so pure ServerRouting ExtConfig values
	// in callers/tests do not unexpectedly synthesize a VoWiFi group.
	if ext.BypassPresets == nil {
		ext.BypassPresets = []string{}
	}

	seenPresets := make(map[string]bool)
	cleanedPresets := make([]string, 0, len(ext.BypassPresets))
	for _, raw := range ext.BypassPresets {
		name := strings.ToLower(strings.TrimSpace(raw))
		if _, ok := fircBypassPresets[name]; !ok || seenPresets[name] {
			continue
		}
		seenPresets[name] = true
		cleanedPresets = append(cleanedPresets, name)
	}
	ext.BypassPresets = cleanedPresets

	seenPorts := make(map[string]bool)
	cleanedPorts := make([]string, 0, len(ext.BypassExtraPorts))
	for _, raw := range ext.BypassExtraPorts {
		for _, part := range strings.FieldsFunc(raw, func(r rune) bool { return r == ',' || r == ';' || r == '\n' }) {
			p := strings.TrimSpace(part)
			if p == "" {
				continue
			}
			key := strings.ToLower(p)
			if !seenPorts[key] {
				seenPorts[key] = true
				cleanedPorts = append(cleanedPorts, p)
			}
		}
	}
	ext.BypassExtraPorts = cleanedPorts

	if cidrs, err := resolveBypassSubnets(ext.BypassExtraSubnets); err == nil {
		if cidrs == nil {
			cidrs = []string{}
		}
		ext.BypassExtraSubnets = cidrs
	} else {
		cleanedSubnets := make([]string, 0, len(ext.BypassExtraSubnets))
		for _, raw := range ext.BypassExtraSubnets {
			if s := strings.TrimSpace(raw); s != "" {
				cleanedSubnets = append(cleanedSubnets, s)
			}
		}
		ext.BypassExtraSubnets = cleanedSubnets
	}

	seenDomains := make(map[string]bool)
	cleanedDomains := make([]string, 0, len(ext.BypassDomains))
	for _, raw := range ext.BypassDomains {
		d := strings.TrimPrefix(strings.ToLower(strings.TrimSpace(raw)), ".")
		if d == "" || seenDomains[d] || !isValidBypassDomain(d) {
			continue
		}
		seenDomains[d] = true
		cleanedDomains = append(cleanedDomains, d)
	}
	ext.BypassDomains = cleanedDomains
	return ext
}

// ValidateExtBypassConfig verifies all user-configured bypass presets, ports, subnets, and domains.
func ValidateExtBypassConfig(ext ExtConfig) error {
	for _, raw := range ext.BypassPresets {
		name := strings.ToLower(strings.TrimSpace(raw))
		if name == "" {
			continue
		}
		if _, ok := fircBypassPresets[name]; !ok {
			return fmt.Errorf("%w: unknown bypass preset %q", ErrInvalidBypassConfig, raw)
		}
	}
	if _, _, err := parseBypassPorts(ext.BypassExtraPorts); err != nil {
		return fmt.Errorf("%w: %v", ErrInvalidBypassConfig, err)
	}
	if _, err := resolveBypassSubnets(ext.BypassExtraSubnets); err != nil {
		return fmt.Errorf("%w: %v", ErrInvalidBypassConfig, err)
	}
	for _, raw := range ext.BypassDomains {
		d := strings.TrimPrefix(strings.ToLower(strings.TrimSpace(raw)), ".")
		if d == "" || !isValidBypassDomain(d) {
			return fmt.Errorf("%w: invalid bypass domain %q", ErrInvalidBypassConfig, raw)
		}
	}
	return nil
}

func parsePortRangeToken(tok string) (bypassPortRange, error) {
	var sep string
	if strings.Contains(tok, "-") {
		sep = "-"
	} else if strings.Contains(tok, ":") {
		sep = ":"
	}
	if sep == "" {
		p, err := strconv.Atoi(tok)
		if err != nil || p < 1 || p > 65535 {
			return bypassPortRange{}, fmt.Errorf("invalid port %q: must be 1-65535", tok)
		}
		return bypassPortRange{From: p, To: p}, nil
	}
	left, right, ok := strings.Cut(tok, sep)
	if !ok || strings.ContainsAny(right, "-:") {
		return bypassPortRange{}, fmt.Errorf("invalid port range %q", tok)
	}
	from, err := strconv.Atoi(left)
	if err != nil || from < 1 || from > 65535 {
		return bypassPortRange{}, fmt.Errorf("invalid start port %q in %q", left, tok)
	}
	to, err := strconv.Atoi(right)
	if err != nil || to < 1 || to > 65535 {
		return bypassPortRange{}, fmt.Errorf("invalid end port %q in %q", right, tok)
	}
	if from > to {
		return bypassPortRange{}, fmt.Errorf("invalid port range %q: start > end", tok)
	}
	return bypassPortRange{From: from, To: to}, nil
}

func parseBypassPorts(entries []string) (udp, tcp []bypassPortRange, err error) {
	for _, item := range entries {
		for _, entry := range strings.FieldsFunc(item, func(r rune) bool { return r == ',' || r == ';' || r == '\n' }) {
			entry = strings.TrimSpace(entry)
			if entry == "" {
				continue
			}
			lower := strings.ToLower(entry)
			var proto, portToken string
			switch {
			case strings.HasPrefix(lower, "udp:") || strings.HasPrefix(lower, "tcp:"):
				proto = lower[:3]
				portToken = strings.TrimSpace(lower[4:])
			default:
				fields := strings.Fields(lower)
				switch len(fields) {
				case 1:
					proto = "both"
					portToken = fields[0]
				case 2:
					portToken = fields[0]
					proto = fields[1]
				default:
					return nil, nil, fmt.Errorf("invalid bypass port entry %q", entry)
				}
			}
			pr, perr := parsePortRangeToken(portToken)
			if perr != nil {
				return nil, nil, fmt.Errorf("%v in %q", perr, entry)
			}
			switch proto {
			case "udp":
				udp = append(udp, pr)
			case "tcp":
				tcp = append(tcp, pr)
			case "both":
				udp = append(udp, pr)
				tcp = append(tcp, pr)
			default:
				return nil, nil, fmt.Errorf("invalid protocol %q in %q: must be udp or tcp", proto, entry)
			}
		}
	}
	return udp, tcp, nil
}

func resolveBypassSubnets(entries []string) ([]string, error) {
	var out []string
	seen := make(map[string]bool)
	for _, item := range entries {
		for _, field := range strings.FieldsFunc(item, func(r rune) bool { return r == ',' || r == ' ' || r == '\t' || r == '\n' || r == ';' }) {
			s := strings.TrimSpace(field)
			if s == "" {
				continue
			}
			if strings.Contains(s, ":") {
				return nil, fmt.Errorf("IPv6 subnet not supported in bypass: %q", s)
			}
			var canonical string
			if _, ipnet, err := net.ParseCIDR(s); err == nil {
				ones, bits := ipnet.Mask.Size()
				if ipnet.IP.To4() == nil || bits != 32 || ones == 0 {
					return nil, fmt.Errorf("IPv6 or /0 subnet not supported in bypass: %q", s)
				}
				canonical = ipnet.String()
			} else if ip := net.ParseIP(s); ip != nil && ip.To4() != nil {
				canonical = ip.String() + "/32"
			} else {
				return nil, fmt.Errorf("invalid IPv4 IP/CIDR in bypass: %q", s)
			}
			if !seen[canonical] {
				seen[canonical] = true
				out = append(out, canonical)
			}
		}
	}
	return out, nil
}

func isInternalTunnelOrVirtualIface(name string) bool {
	if name == "" || name == "lo" || strings.HasPrefix(name, "br") {
		return true
	}
	for _, prefix := range []string{"tunvless", "opkgtun", "nwg", "wg", "sstp", "l2tp", "xfrms", "oc"} {
		if strings.HasPrefix(name, prefix) {
			return true
		}
	}
	return false
}

func detectFircWANInterfacesDefault() []string {
	data, err := os.ReadFile("/proc/net/route")
	if err == nil {
		var ifaces []string
		seen := make(map[string]bool)
		for i, line := range strings.Split(string(data), "\n") {
			if i == 0 {
				continue
			}
			fields := strings.Fields(line)
			if len(fields) < 4 {
				continue
			}
			iface := strings.TrimSpace(fields[0])
			dst := strings.TrimSpace(fields[1])
			flagsHex := strings.TrimSpace(fields[3])
			if dst != "00000000" || isInternalTunnelOrVirtualIface(iface) {
				continue
			}
			flags, ferr := strconv.ParseUint(flagsHex, 16, 32)
			if ferr != nil || (flags&0x1) == 0 {
				continue
			}
			if !seen[iface] && isValidBypassInterfaceName(iface) {
				seen[iface] = true
				ifaces = append(ifaces, iface)
				if len(ifaces) >= maxBypassGroupIfaces {
					break
				}
			}
		}
		if len(ifaces) > 0 {
			return ifaces
		}
	}
	return []string{"eth3"}
}

func collectBypassDomains(ext ExtConfig) []string {
	if !isBypassActiveForRuntime(ext) {
		return nil
	}
	norm := normalizeExtConfig(ext)
	var out []string
	seen := make(map[string]bool)
	add := func(dom string) {
		dom = strings.TrimPrefix(strings.ToLower(strings.TrimSpace(dom)), ".")
		if dom == "" || seen[dom] || !isValidBypassDomain(dom) {
			return
		}
		seen[dom] = true
		out = append(out, dom)
	}
	for _, pName := range norm.BypassPresets {
		if ps, ok := fircBypassPresets[pName]; ok {
			for _, d := range ps.Domains {
				add(d)
			}
		}
	}
	for _, d := range norm.BypassDomains {
		add(d)
	}
	return out
}

func buildVoWiFiGroup(ifaces, domains []string) Group {
	rules := make([]Rule, 0, len(domains))
	for i, dom := range domains {
		rules = append(rules, Rule{
			ID:     fmt.Sprintf("c3%06x", i+1),
			Type:   "namespace",
			Rule:   dom,
			Enable: true,
		})
	}
	tunnelOff := false
	return Group{
		ID:        VoWiFiGroupID,
		Name:      "VoWiFi / Обход DNS (Direct)",
		Interface: GroupInterface(ifaces),
		Enable:    true,
		Color:     "#22c55e",
		Devices: GroupDevices{
			Allow: []string{},
			Deny:  []string{},
		},
		Resolve: GroupResolve{
			Tunnel:   &tunnelOff,
			NoFakeIP: true,
		},
		Rules: rules,
	}
}

func boolPtrVal(p *bool, def bool) bool {
	if p == nil {
		return def
	}
	return *p
}

func groupResolveEqual(a, b GroupResolve) bool {
	return boolPtrVal(a.Tunnel, true) == boolPtrVal(b.Tunnel, true) &&
		strings.TrimSpace(a.Server) == strings.TrimSpace(b.Server) &&
		boolPtrVal(a.Fallback, true) == boolPtrVal(b.Fallback, true) &&
		a.NoFakeIP == b.NoFakeIP
}

func dedupeBypassPorts(in []bypassPortRange) []bypassPortRange {
	if len(in) == 0 {
		return nil
	}
	sorted := append([]bypassPortRange(nil), in...)
	sort.Slice(sorted, func(i, j int) bool {
		if sorted[i].From != sorted[j].From {
			return sorted[i].From < sorted[j].From
		}
		return sorted[i].To < sorted[j].To
	})
	var out []bypassPortRange
	for _, pr := range sorted {
		if len(out) == 0 {
			out = append(out, pr)
			continue
		}
		last := &out[len(out)-1]
		if pr.From <= last.To+1 {
			if pr.To > last.To {
				last.To = pr.To
			}
			continue
		}
		out = append(out, pr)
	}
	return out
}

func appendBypassPortMarkRules(rules []string, proto string, ports []bypassPortRange) []string {
	if len(ports) == 0 {
		return rules
	}
	var chunk []bypassPortRange
	slots := 0
	flushChunk := func() {
		if len(chunk) == 0 {
			return
		}
		if len(chunk) == 1 && chunk[0].From == chunk[0].To {
			rules = append(rules, fmt.Sprintf("-p %s -m %s --dport %d -j MARK --set-xmark %s",
				proto, proto, chunk[0].From, fircHandledMark))
		} else {
			specs := make([]string, 0, len(chunk))
			for _, pr := range chunk {
				specs = append(specs, pr.colonSpec())
			}
			rules = append(rules, fmt.Sprintf("-p %s -m multiport --dports %s -j MARK --set-xmark %s",
				proto, strings.Join(specs, ","), fircHandledMark))
		}
		chunk = nil
		slots = 0
	}
	for _, pr := range ports {
		w := pr.slots()
		if slots+w > maxBypassPortSlots && len(chunk) > 0 {
			flushChunk()
		}
		chunk = append(chunk, pr)
		slots += w
	}
	flushChunk()
	return rules
}

func desiredBypassChainRules(ext ExtConfig) []string {
	if !isBypassActiveForRuntime(ext) {
		return nil
	}
	norm := normalizeExtConfig(ext)
	var udp, tcp []bypassPortRange
	for _, pName := range norm.BypassPresets {
		if ps, ok := fircBypassPresets[pName]; ok {
			for _, p := range ps.UDP {
				udp = append(udp, bypassPortRange{From: p, To: p})
			}
			for _, p := range ps.TCP {
				tcp = append(tcp, bypassPortRange{From: p, To: p})
			}
		}
	}
	for _, raw := range norm.BypassExtraPorts {
		for _, entry := range strings.FieldsFunc(raw, func(r rune) bool { return r == ',' || r == ';' || r == '\n' }) {
			tok := strings.TrimSpace(entry)
			if tok == "" {
				continue
			}
			if eu, et, err := parseBypassPorts([]string{tok}); err == nil {
				udp = append(udp, eu...)
				tcp = append(tcp, et...)
			}
		}
	}
	udp = dedupeBypassPorts(udp)
	tcp = dedupeBypassPorts(tcp)
	var cidrs []string
	seenCIDRs := make(map[string]bool)
	for _, raw := range norm.BypassExtraSubnets {
		for _, field := range strings.FieldsFunc(raw, func(r rune) bool { return r == ',' || r == ' ' || r == '\t' || r == '\n' || r == ';' }) {
			tok := strings.TrimSpace(field)
			if tok == "" {
				continue
			}
			if resolved, err := resolveBypassSubnets([]string{tok}); err == nil {
				for _, c := range resolved {
					if !seenCIDRs[c] {
						seenCIDRs[c] = true
						cidrs = append(cidrs, c)
					}
				}
			}
		}
	}

	if len(udp) == 0 && len(tcp) == 0 && len(cidrs) == 0 {
		return nil
	}

	rules := []string{
		fmt.Sprintf("-m connmark --mark %s -j CONNMARK --restore-mark --nfmask %s --ctmask %s",
			fircHandledMark, fircHandledMaskHex, fircHandledMaskHex),
		fmt.Sprintf("-m mark --mark %s -j RETURN", fircHandledMark),
		"-m conntrack --ctdir REPLY -j RETURN",
	}
	for _, cidr := range cidrs {
		rules = append(rules, fmt.Sprintf("-d %s -j MARK --set-xmark %s", cidr, fircHandledMark))
	}
	rules = appendBypassPortMarkRules(rules, "udp", udp)
	rules = appendBypassPortMarkRules(rules, "tcp", tcp)
	rules = append(rules, fmt.Sprintf("-m mark --mark %s -j CONNMARK --save-mark --nfmask %s --ctmask %s",
		fircHandledMark, fircHandledMaskHex, fircHandledMaskHex))
	return rules
}

func reconcileBypassNetfilter(ctx context.Context, ext ExtConfig) error {
	desired := desiredBypassChainRules(ext)
	sig := strings.Join(desired, "\n")

	hookExists, hookErr := checkIptablesRuleExists(ctx, "mangle", "PREROUTING", "-j", extBypassChain)
	var recErr error
	recErr = errors.Join(recErr, hookErr)

	if len(desired) == 0 {
		if hookExists {
			recErr = errors.Join(recErr, runIptables(ctx, "-t", "mangle", "-D", "PREROUTING", "-j", extBypassChain))
		}
		if lastFextBypassSig != "" || hasChainRules(ctx, "mangle", extBypassChain) {
			if _, err := readChainRuleList(ctx, "mangle", extBypassChain); err == nil {
				recErr = errors.Join(recErr, runIptables(ctx, "-t", "mangle", "-F", extBypassChain))
			}
			if recErr == nil {
				lastFextBypassSig = ""
			}
		}
		return recErr
	}

	ensureHookTop := func() {
		if !hookExists {
			recErr = errors.Join(recErr, runIptables(ctx, "-t", "mangle", "-I", "PREROUTING", "1", "-j", extBypassChain))
			return
		}
		if prRules, err := readChainRuleList(ctx, "mangle", "PREROUTING"); err == nil && len(prRules) > 0 && prRules[0] != "-j "+extBypassChain {
			_ = runIptables(ctx, "-t", "mangle", "-D", "PREROUTING", "-j", extBypassChain)
			recErr = errors.Join(recErr, runIptables(ctx, "-t", "mangle", "-I", "PREROUTING", "1", "-j", extBypassChain))
		}
	}

	if sig == lastFextBypassSig && hasChainRules(ctx, "mangle", extBypassChain) {
		ensureHookTop()
		return recErr
	}

	if err := runIptables(ctx, "-t", "mangle", "-N", extBypassChain); err != nil {
		return errors.Join(recErr, err)
	}
	existing, listErr := readChainRuleList(ctx, "mangle", extBypassChain)
	if listErr != nil {
		return errors.Join(recErr, listErr)
	}
	if !equalStringSlices(existing, desired) {
		if len(existing) > 0 {
			recErr = errors.Join(recErr, runIptables(ctx, "-t", "mangle", "-F", extBypassChain))
		}
		for _, ruleSpec := range desired {
			recErr = errors.Join(recErr, runIptables(ctx, append([]string{"-t", "mangle", "-A", extBypassChain}, strings.Fields(ruleSpec)...)...))
		}
		if vErr := verifyChainExactOrder(ctx, "mangle", extBypassChain, desired); vErr != nil {
			recErr = errors.Join(recErr, vErr)
		}
	}

	ensureHookTop()
	if recErr == nil {
		lastFextBypassSig = sig
	} else {
		lastFextBypassSig = ""
	}
	return recErr
}
