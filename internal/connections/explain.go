package connections

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"net"
	"net/netip"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/singbox"
)

// Evidence retains the reply tuple, which is not the same as reversing the
// original tuple when a router translates addresses or ports.
type Evidence struct {
	ReplySrc string `json:"replySrc,omitempty"`
	ReplyDst string `json:"replyDst,omitempty"`
	ReplySP  int    `json:"replySrcPort,omitempty"`
	ReplyDP  int    `json:"replyDstPort,omitempty"`
	Ifw      int    `json:"ifw,omitempty"`
	Ifl      int    `json:"ifl,omitempty"`
	Mark     uint32 `json:"mark"`
	NMark    uint32 `json:"nmark"`
	Zone     string `json:"zone,omitempty"`
	ID       string `json:"id,omitempty"`
}
type Step struct {
	Kind       string `json:"kind"`
	Value      string `json:"value,omitempty"`
	Detail     string `json:"detail,omitempty"`
	Source     string `json:"source"`
	Confidence string `json:"confidence"`
}
type Explanation struct {
	FlowID     string    `json:"flowId"`
	Status     string    `json:"status"`
	Steps      []Step    `json:"steps"`
	Technical  *Evidence `json:"technical,omitempty"`
	Addresses  []string  `json:"addresses,omitempty"`
	Start      string    `json:"start,omitempty"`
	Incomplete bool      `json:"incomplete,omitempty"`
	DNSAt      int64     `json:"dnsAt,omitempty"`
}
type FircSource interface {
	Groups(context.Context) ([]fircpkg.GroupBrief, error)
	GroupsWithRules(context.Context) ([]fircpkg.GroupDetail, error)
	Events(context.Context, int64) (fircpkg.EventsPage, error)
}
type Providers struct {
	Runtime  func(context.Context) Routing
	OwnedTun func() (iface, mode, policy string)
	Firc     FircSource
	Pools    func(context.Context) ([]string, error)
	Clash    func(context.Context) ([]singbox.ClashConnection, error)
	Settings func() (engine, mode string, pools []string)
}

func (s *Service) SetProviders(p Providers) { s.why.providers = p }

type explanationCache struct {
	mu           sync.Mutex
	providers    Providers
	latest       *routeSnapshot
	build        sync.Mutex
	history      map[string]archived
	historyBytes int
	invalidated  time.Time
	journal      dnsJournal
	expiry       *time.Timer
}
type routeSnapshot struct {
	dims                                                     sync.Once
	ruleList, outList, choiceList, engines, groupList, modes []Bucket
	summaryOnce                                              sync.Once
	stats                                                    ConnectionStats
	tunnelSummary                                            map[string]TunnelConnectionInfo
	routes, byTunnel                                         []Bucket
	routing                                                  Routing
	stamp                                                    time.Time
	records                                                  []Connection
	prefix                                                   string
	groups                                                   map[uint32]fircpkg.GroupBrief
	events                                                   map[string][]fircpkg.Event
	clash                                                    map[string][]singbox.ClashConnection
	pools                                                    []netip.Prefix
	locals                                                   map[string]bool
	delivered                                                map[string]bool
	conflicts                                                map[string]bool
	unknownPool                                              bool
	mode                                                     string
	dnsBoot                                                  string
	firc, partial                                            bool
}

func (s *Service) explainSnapshot(ctx context.Context, snap *listSnapshot, out ...*Routing) []Connection {
	return s.resolveSnapshot(ctx, snap, nil, out...)
}
func (s *Service) resolveSnapshot(ctx context.Context, snap *listSnapshot, ref **routeSnapshot, out ...*Routing) []Connection {
	w := &s.why
	w.build.Lock()
	defer w.build.Unlock()
	w.mu.Lock()
	if w.latest != nil && w.latest.stamp.Equal(snap.fetchedAt) {
		if len(out) > 0 {
			*out[0] = w.latest.routing
		}
		if ref != nil {
			*ref = w.latest
		}
		rows := w.latest.records
		w.mu.Unlock()
		return rows
	}
	w.mu.Unlock()
	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 1500*time.Millisecond)
	defer cancel()
	var nonce [12]byte
	rand.Read(nonce[:])
	r := &routeSnapshot{stamp: snap.fetchedAt, prefix: hex.EncodeToString(nonce[:]) + "-", groups: make(map[uint32]fircpkg.GroupBrief), clash: make(map[string][]singbox.ClashConnection)}
	if ref != nil {
		*ref = r
	}
	r.locals = map[string]bool{}
	if addrs, err := net.InterfaceAddrs(); err == nil {
		for _, a := range addrs {
			if v, ok := a.(*net.IPNet); ok {
				r.locals[v.IP.String()] = true
			}
		}
	}
	p := w.providers
	var engine string
	var pools []string
	if p.Settings != nil {
		engine, r.mode, pools = p.Settings()
	}
	r.firc = engine == "firc"
	if r.firc {
		pools = nil
	}
	if r.firc && p.Firc != nil {
		g, err := p.Firc.Groups(ctx)
		r.partial = err != nil
		for _, v := range g {
			if v.Mark != 0 {
				r.groups[v.Mark] = v
			}
		}
		if p.Pools != nil {
			pools, err = p.Pools(ctx)
			r.unknownPool = err != nil
			r.partial = r.partial || err != nil
		}
		r.events = w.journal.read(ctx, p.Firc)
		r.dnsBoot = w.journal.boot
		r.partial = r.partial || w.journal.partial
	} else {
		w.journal = dnsJournal{}
	}
	for _, v := range pools {
		if prefix, e := netip.ParsePrefix(v); e == nil {
			r.pools = append(r.pools, prefix)
		} else if v != "" {
			r.unknownPool = true
		}
	}
	r.unknownPool = (r.firc || r.mode == "fakeip-tun") && (len(r.pools) == 0 || r.unknownPool)
	r.partial = r.partial || r.unknownPool
	clashStatus := "unavailable"
	if p.Clash != nil {
		list, err := p.Clash(ctx)
		if err == nil && len(list) <= 8192 {
			if list != nil {
				clashStatus = "available"
			}
			for _, v := range list {
				m := v.Metadata
				k := clashKey(m.Network, m.SourceIP, string(m.SourcePort))
				r.clash[k] = append(r.clash[k], v)
			}
		} else {
			if err == singbox.ErrClashLimit {
				r.routing.ClashReason = "bytes"
			} else if len(list) > 8192 {
				r.routing.ClashReason = "count"
			} else {
				r.routing.ClashReason = "read"
			}
			r.partial = true
		}
	}
	if p.Runtime != nil {
		reason := r.routing.ClashReason
		r.routing = p.Runtime(ctx)
		r.routing.ClashReason = reason
	}
	if p.Settings != nil {
		endEngine, endMode, _ := p.Settings()
		if endEngine != engine || endMode != r.mode {
			r.routing.Active = ""
			r.routing.State = "unavailable"
			r.partial = true
		}
	}
	r.routing.Clash = clashStatus
	r.routing.DNSReason = w.journal.reason
	var auto, manual bool
	if r.routing.Active == "singbox" {
		for _, typ := range r.routing.Types {
			a, m := selectionClass(typ)
			auto = auto || a
			manual = manual || m
		}
	}
	var firstEngine string
	r.records = append([]Connection(nil), snap.conns...)
	r.checkMatches()
	for i := range r.records {
		c := &r.records[i]
		c.FlowID = r.prefix + strconv.Itoa(i)
		r.annotate(c)
		c.ExitType = classifyExit(*c)
		c.Generation = identity(*c)
		c.DestinationKey = destinationKey(c)
		c.ExitKey = exitKey(c)
		r.routing.Firc = r.routing.Firc || c.Engine == "firc"
		r.routing.Singbox = r.routing.Singbox || c.Engine == "singbox"
		if firstEngine == "" {
			firstEngine = c.Engine
		} else if firstEngine != c.Engine {
			r.routing.Mixed = true
		}
		a, m := selectionClass(c.SelectionType)
		auto = auto || a
		manual = manual || m
	}
	r.routing.Selection = auto || manual
	r.routing.AutoOnly = auto && !manual
	if len(out) > 0 {
		*out[0] = r.routing
	}
	w.mu.Lock()
	defer w.mu.Unlock()
	if !r.stamp.After(w.invalidated) {
		return r.records
	}
	if w.latest != nil && !r.stamp.Before(w.latest.stamp) {
		w.archive(w.latest)
	}
	if w.latest == nil || !r.stamp.Before(w.latest.stamp) {
		w.latest = r
		// Do not keep a user's DNS history or Clash metadata after the page stops refreshing.
		if w.expiry != nil {
			w.expiry.Stop()
		}
		stamp := r.stamp
		w.expiry = time.AfterFunc(95*time.Second, func() {
			w.build.Lock()
			defer w.build.Unlock()
			w.mu.Lock()
			defer w.mu.Unlock()
			if w.latest != nil && w.latest.stamp.Equal(stamp) {
				w.latest = nil
				w.history = nil
				w.historyBytes = 0
				w.journal = dnsJournal{}
			}
		})
	} else if ref == nil {
		w.archive(r)
	}
	return r.records
}
func (r *routeSnapshot) pool(ip string) bool {
	a, e := netip.ParseAddr(ip)
	if e != nil {
		return false
	}
	for _, p := range r.pools {
		if p.Contains(a) {
			return true
		}
	}
	return false
}
func (r *routeSnapshot) annotate(c *Connection) {
	c.Engine = "unknown"
	t := c.evidence
	if t == nil {
		return
	}
	if t.ReplySrc != "" && t.ReplySrc != c.Dst && !r.locals[t.ReplySrc] && !r.pool(t.ReplySrc) {
		c.RealIP = t.ReplySrc
	}
	if c.RouteSource == "singbox_tun" {
		c.Engine = "singbox"
		if c.Mode == "fakeip" && r.pool(c.Dst) {
			c.FakeIP = c.Dst
		}
	}
	if c.RouteSource == "mark" {
		c.Engine = "singbox"
		c.Mode = "tproxy"
		if t.ReplySP > 0 && t.ReplySP != c.DstPort && r.locals[t.ReplySrc] {
			c.Mode = "redirect"
		}
	}
	if c.FircGroup != "" || t.Mark&0x40000000 != 0 && r.firc {
		c.Mode = ""
		c.Engine = "firc"
		if g, ok := r.groups[t.Mark&fircMarkMask]; ok {
			c.GroupID = g.ID
			c.FircGroup = g.Name
			if c.FircGroup == "" {
				c.FircGroup = g.ID
			}
		}
	}
	if r.firc && r.pool(c.Dst) {
		if e := r.dns(c); e != nil {
			c.Engine = "firc"
			c.Domain = host(e.Name)
			c.FakeIP = c.Dst
			c.Mode = "fakeip"
		}
	}
	if c.Engine != "firc" {
		if b := r.matchUnique(c, &c.Ambiguous); b != nil {
			c.Engine = "singbox"
			if c.RouteClass == "local" {
				c.RouteClass = "singbox"
			}
			if c.RouteSource == "fallback" && c.TunnelName == "Локально" {
				c.TunnelName = ""
			}
			r.enrich(c, b)
			c.Domain = host(b.Metadata.Host)
			c.Mode = ingress(b.Metadata.Type)
			proxy := c.Mode == "http" || c.Mode == "socks" || c.Mode == "mixed"
			if proxy && c.Domain != "" && r.mode == "fakeip-tun" && !r.firc {
				if ip, err := netip.ParseAddr(b.Metadata.DestinationIP); err == nil && r.pool(ip.String()) {
					c.FakeIP = ip.String()
				}
			}
			if c.Mode == "tun" && r.mode == "fakeip-tun" && !r.firc && r.pool(c.Dst) {
				c.FakeIP = c.Dst
				c.Mode = "fakeip"
			}
			if c.Mode == "tun" && r.mode == "policy-tun" && !r.firc {
				c.Mode = "policy-tun"
			}
		}
	}
	c.PoolRisk = c.FakeIP == "" && (r.unknownPool || (r.pool(c.Dst) && c.RealIP == "" && c.TargetIP == ""))
	if c.Engine == "unknown" {
		if c.RouteSource == "router_route" || c.RouteSource == "wan" || c.RouteSource == "ifw" && c.Interface != "" || c.RouteClass == "tunnel" {
			c.Engine = "system"
		}
		if c.RouteClass == "local" && (c.RouteSource == "router_local" || r.locals[c.Dst] || localPair(c.Src, c.Dst)) && c.RealIP == "" {
			c.Engine = "local"
		}
	}
}
func localPair(src, dst string) bool {
	a, _ := netip.ParseAddr(src)
	b, _ := netip.ParseAddr(dst)
	return a.IsLoopback() && b.IsLoopback()
}
func (s *Service) Explain(ctx context.Context, id string) Explanation {
	w := &s.why
	w.mu.Lock()
	r := w.latest
	old, ok := w.history[id]
	w.mu.Unlock()
	if ok && time.Since(old.at) <= 90*time.Second {
		return old.x
	}
	x := Explanation{FlowID: id, Status: "expired", Steps: []Step{}}
	if r == nil || !strings.HasPrefix(id, r.prefix) || time.Since(r.stamp) > 90*time.Second {
		return x
	}
	i, err := strconv.Atoi(strings.TrimPrefix(id, r.prefix))
	if err != nil || i < 0 || i >= len(r.records) || r.records[i].FlowID != id {
		return x
	}
	c := r.records[i]
	firc := w.providers.Firc
	if c.Generation == "" && r.firc && c.Engine == "firc" && c.GroupID != "" && c.FakeIP == "" && c.Domain == "" && r.pool(c.Dst) && !r.unknownPool && r.dns(&c) == nil && firc != nil {
		w.build.Lock()
		w.mu.Lock()
		stillLatest := w.latest == r && r.stamp.After(w.invalidated) && time.Since(r.stamp) <= 90*time.Second
		origBoot := r.dnsBoot
		journalBroken := w.journal.partial || w.journal.failed || w.journal.reason != "" || time.Now().Before(w.journal.lostUntil) || w.journal.boot != origBoot
		healthy := !journalBroken && origBoot != ""
		w.mu.Unlock()
		if !stillLatest || !healthy {
			w.build.Unlock()
			if !stillLatest {
				w.mu.Lock()
				old, ok := w.history[id]
				w.mu.Unlock()
				if ok && time.Since(old.at) <= 90*time.Second {
					return old.x
				}
				return x
			}
			res := r.explanation(ctx, c, firc)
			if journalBroken {
				res.Incomplete = true
			}
			return res
		}
		readCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 1500*time.Millisecond)
		freshEvents := w.journal.read(readCtx, firc)
		cancel()
		sameBoot := w.journal.boot == origBoot
		failed := w.journal.failed
		partial := w.journal.partial
		reason := w.journal.reason
		w.mu.Lock()
		stillCurrent := w.latest == r && r.stamp.After(w.invalidated) && time.Since(r.stamp) <= 90*time.Second
		old, archived := w.history[id]
		w.mu.Unlock()
		w.build.Unlock()
		if !stillCurrent {
			if archived && time.Since(old.at) <= 90*time.Second {
				return old.x
			}
			return x
		}
		if !sameBoot || failed || partial || reason != "" || freshEvents == nil {
			res := r.explanation(ctx, c, firc)
			res.Incomplete = true
			return res
		}
		overlay := &routeSnapshot{
			routing:     r.routing,
			stamp:       r.stamp,
			prefix:      r.prefix,
			groups:      r.groups,
			events:      freshEvents,
			clash:       r.clash,
			pools:       r.pools,
			locals:      r.locals,
			conflicts:   r.conflicts,
			unknownPool: r.unknownPool,
			mode:        r.mode,
			dnsBoot:     r.dnsBoot,
			firc:        r.firc,
			partial:     r.partial,
		}
		if ev := overlay.dns(&c); ev != nil {
			cCopy := c
			cCopy.Domain = host(ev.Name)
			cCopy.FakeIP = c.Dst
			cCopy.Mode = "fakeip"
			return overlay.explanation(ctx, cCopy, firc)
		}
	}
	return r.explanation(ctx, c, firc)
}
func (r *routeSnapshot) explanation(ctx context.Context, c Connection, firc FircSource) Explanation {
	x := Explanation{FlowID: c.FlowID, Status: "expired", Steps: []Step{}}
	t := c.evidence
	if t == nil {
		return x
	}
	x.Status = "snapshot"
	x.Technical = t
	x.Incomplete = r.partial
	add := func(kind, v, d, src, q string) { x.Steps = append(x.Steps, Step{kind, v, d, src, q}) }
	add("client", c.ClientName, addr(c.Src, c.SrcPort), "conntrack", "confirmed")
	if c.Engine == "firc" {
		ev := r.dns(&c)
		if ev != nil {
			add("dns", ev.Name, ev.QType+" · "+ev.RCode, "firc_dns_event", "correlated")
			x.Addresses = ev.Reals
			x.DNSAt = ev.At
		}
		g := r.groups[t.Mark&fircMarkMask]
		add("firc", c.FircGroup, c.GroupID, "conntrack_mark", "confirmed")
		if g.ID != "" && firc != nil {
			ctx, cancel := context.WithTimeout(ctx, 850*time.Millisecond)
			defer cancel()
			rules, e := firc.GroupsWithRules(ctx)
			if e == nil {
				if rule := candidate(c, rules); rule != "" {
					add("candidate", rule, "", "configuration", "inferred")
				}
			} else {
				x.Incomplete = true
			}
			if len(g.Interface) > 1 && g.Active != "" {
				add("active", g.Active, strings.Join(g.Interface, ", "), "firc_group", "inferred")
			}
		}
	} else if c.Engine == "singbox" {
		if c.policy != "" {
			add("policy", c.policy, "", "configuration", "inferred")
		}
		if c.RouteSource == "singbox_tun" {
			add("tun", c.Interface, "", "ifw", "confirmed")
			add("singbox", c.Mode, "", "singbox_tun", "confirmed")
		} else if c.RouteSource == "mark" {
			add("singbox", c.Mode, "", "conntrack_mark", "confirmed")
		} else {
			add("singbox", c.Mode, "", "singbox_clash", "correlated")
		}
	} else {
		q := "inferred"
		if c.Engine == "unknown" {
			q = "unknown"
		}
		add(c.Engine, "", "", "conntrack", q)
	}
	if c.FakeIP != "" {
		src := "firc_dns_event"
		if c.Engine == "singbox" {
			if c.Mode == "http" || c.Mode == "socks" || c.Mode == "mixed" {
				src = "singbox_clash"
			} else {
				src = "singbox_tun"
			}
		}
		add("fake", c.FakeIP, "", src, "correlated")
	} else if r.pool(c.Dst) {
		add("pool", c.Dst, "", "configuration", "inferred")
	}
	target, port := c.Dst, c.DstPort
	if c.Mode == "redirect" && r.locals[t.ReplySrc] {
		add("dnat", addr(c.Dst, c.DstPort), addr(t.ReplySrc, t.ReplySP), "conntrack_nat", "confirmed")
	} else if c.RealIP != "" || t.ReplySP > 0 && t.ReplySP != port {
		if c.RealIP != "" {
			target = c.RealIP
		}
		if t.ReplySP > 0 {
			port = t.ReplySP
		}
		add("dnat", addr(c.Dst, c.DstPort), addr(target, port), "conntrack_nat", "confirmed")
	}
	var matched *singbox.ClashConnection
	if c.Engine == "singbox" {
		matched = r.match(&c)
		if matched != nil {
			if _, err := time.Parse(time.RFC3339Nano, matched.Start); err == nil {
				x.Start = matched.Start
			}
			if matched.Rule != "" {
				add("rule", safe(matched.Rule), safe(matched.RulePayload), "singbox_clash", "correlated")
			}
			for j := len(matched.Chains) - 1; j >= 0; j-- {
				kind := r.routing.Types[matched.Chains[j]]
				if auto, manual := selectionClass(kind); !auto && !manual {
					kind = "hop"
				}
				if j == 0 {
					kind = "outbound"
				}
				add(kind, safe(matched.Chains[j]), "", "singbox_clash", "correlated")
			}
		}
	}
	if c.RouteSource != "singbox_tun" && (c.Interface != "" || c.TunnelName != "" && c.RouteClass == "tunnel") {
		q := "correlated"
		if c.RouteSource == "router_route" {
			q = "inferred"
		}
		if c.RouteSource == "ifw" {
			q = "confirmed"
		}
		add("interface", c.TunnelName, c.Interface, c.RouteSource, q)
	} else if c.Engine != "local" && (c.Engine != "singbox" || matched == nil || len(matched.Chains) == 0) {
		detail := ""
		if c.Engine == "singbox" {
			switch {
			case c.Ambiguous:
				detail = "clash_ambiguous"
			case r.routing.Clash != "available":
				detail = "clash_unavailable"
			case matched == nil && strings.EqualFold(c.Protocol, "udp"):
				detail = "udp_unmatched"
			default:
				detail = "clash_missing"
			}
		}
		add("unknownExit", "", detail, "conntrack", "unknown")
	}
	if matched != nil {
		dst := matched.Metadata.DestinationIP
		if _, err := netip.ParseAddr(dst); err == nil && !r.pool(dst) && !r.locals[dst] && dst != "0.0.0.0" && dst != "::" {
			target = dst
		} else if c.FakeIP != "" || c.Mode == "http" || c.Mode == "socks" || c.Mode == "mixed" {
			target = ""
		}
		if n, err := strconv.Atoi(string(matched.Metadata.DestinationPort)); err == nil && n > 0 && n <= 65535 {
			port = n
		}
		d := addr(target, port)
		if target == "" {
			d = strings.ToUpper(c.Protocol) + " · " + strconv.Itoa(port)
		}
		add("destination", c.Domain, d, "singbox_clash", "correlated")
		return x
	}
	if c.Mode == "redirect" || c.FakeIP != "" && c.RealIP == "" {
		add("destination", c.Domain, addr(c.Dst, c.DstPort), "conntrack", "inferred")
	} else {
		add("destination", c.Domain, addr(target, port), "conntrack", "confirmed")
	}
	return x
}
func addr(ip string, p int) string {
	if p <= 0 {
		return ip
	}
	if strings.Contains(ip, ":") {
		ip = "[" + ip + "]"
	}
	return ip + ":" + strconv.Itoa(p)
}
