package connections

import (
	"context"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"net/netip"
	"strconv"
	"strings"
	"time"
)

type dnsJournal struct {
	boot      string
	since     int64
	partial   bool
	failed    bool
	lostUntil time.Time
	reason    string
	last      time.Time
	items     []fircpkg.Event
}

func (j *dnsJournal) read(ctx context.Context, p FircSource) map[string][]fircpkg.Event {
	if time.Since(j.last) >= 3*time.Second {
		j.last = time.Now()
		j.partial = j.last.Before(j.lostUntil)
		j.failed = false
		j.reason = ""
		if j.partial {
			j.reason = "gap"
		}
		for page := 0; page < 3; page++ {
			batch, err := p.Events(ctx, j.since)
			if err != nil {
				j.partial = true
				j.failed = true
				j.reason = "read"
				return nil
			}
			if j.boot != "" && batch.Boot != j.boot {
				*j = dnsJournal{boot: batch.Boot, last: time.Now()}
				continue
			}
			j.boot = batch.Boot
			if batch.Dropped > 0 {
				j.partial = true
				j.reason = "gap"
				j.lostUntil = j.last.Add(time.Hour)
			}
			for _, e := range batch.Events {
				if e.Kind != "dns" || e.Decision != "issued" || e.Fake == "" || e.Group == nil || e.RCode != "NOERROR" || host(e.Name) == "" || len(e.Reals) > 32 {
					continue
				}
				if e.Seq > 0 && e.Seq <= j.since {
					continue
				}
				e.Name = host(e.Name)
				e.Fake = canonIP(e.Fake)
				e.Client = canonIP(e.Client)
				j.items = append(j.items, e)
			}
			if batch.Next <= j.since {
				break
			}
			j.since = batch.Next
			if len(batch.Events) < fircpkg.EventsPageSize {
				break
			}
			if page == 2 {
				j.reason = "backlog"
				j.partial = true
			}
		}
	}
	// Bound retained history, including variable-length resolver replies.
	if j.failed {
		return nil
	}
	n := 0
	for i := len(j.items) - 1; i >= 0; i-- {
		e := j.items[i]
		n += 480 + len(e.Name) + len(e.Fake) + len(e.Client) + len(e.Resolver) + len(e.Group.Name) + len(e.Group.ID)
		for _, v := range e.Reals {
			n += 16 + len(v)
		}
		if len(j.items)-i > 2048 || n > 2<<20 || time.Now().Unix()-e.At > 3600 {
			if until := time.Unix(e.At, 0).Add(time.Hour); until.After(time.Now()) && until.After(j.lostUntil) {
				j.lostUntil = until
				j.partial = true
				j.reason = "evicted"
			}
			j.items = append([]fircpkg.Event(nil), j.items[i+1:]...)
			break
		}
	}
	m := map[string][]fircpkg.Event{}
	for _, e := range j.items {
		m[e.Fake] = append(m[e.Fake], e)
	}
	return m
}
func (r *routeSnapshot) dns(c *Connection) *fircpkg.Event {
	if !r.firc || c.GroupID == "" || !r.pool(c.Dst) {
		return nil
	}
	var best *fircpkg.Event
	for _, e := range r.events[c.Dst] {
		if e.Client != c.Src || e.Group == nil || e.Group.ID != c.GroupID || e.At > r.stamp.Unix()+1 || e.At < r.stamp.Unix()-3600 {
			continue
		}
		if c.Observed > 0 && e.At > r.stamp.Unix()-c.Observed+1 {
			continue
		}
		if c.RealIP != "" {
			ok := false
			for _, a := range e.Reals {
				if canonIP(a) == c.RealIP {
					ok = true
					break
				}
			}
			if !ok {
				continue
			}
		}
		if best != nil && !strings.EqualFold(best.Name, e.Name) {
			return nil
		}
		copy := e
		best = &copy
	}
	return best
}
func safe(s string) string {
	if len(s) > 256 || strings.ContainsAny(s, "@\r\n\x00") || strings.Contains(s, "://") {
		return ""
	}
	return strings.TrimSpace(s)
}
func host(s string) string {
	s = strings.TrimSuffix(safe(s), ".")
	if strings.ContainsAny(s, " /?#:") || len(s) > 253 {
		return ""
	}
	return s
}
func clashKey(proto, ip, port string) string {
	return strings.ToLower(proto) + "|" + canonIP(ip) + "|" + port
}
func ingress(t string) string {
	kind, _, _ := strings.Cut(strings.ToLower(strings.TrimSpace(t)), "/")
	switch kind {
	case "tproxy", "redirect", "http", "tun", "mixed", "socks":
		return kind
	case "tun-mux":
		return "tun"
	case "socks5", "socks4":
		return "socks"
	}
	return ""
}

// Enforce reverse uniqueness before pagination, including translated TUN tuples.
func (r *routeSnapshot) checkMatches() {
	if len(r.clash) == 0 {
		return
	}
	seen := map[string]bool{}
	r.conflicts = map[string]bool{}
	for i := range r.records {
		c := &r.records[i]
		r.scanMatches(c, nil, func(b *singbox.ClashConnection) {
			k := matchID(b)
			if seen[k] {
				r.conflicts[k] = true
			}
			seen[k] = true
		})
	}
}
func matchID(b *singbox.ClashConnection) string {
	if b.ID != "" {
		return "id:" + b.ID
	}
	m := b.Metadata
	return clashKey(m.Network, m.SourceIP, string(m.SourcePort)) + "|" + m.DestinationIP + "|" + string(m.DestinationPort) + "|" + m.Host + "|" + m.Type
}
func (r *routeSnapshot) match(c *Connection) *singbox.ClashConnection {
	return r.matchUnique(c, nil)
}
func (r *routeSnapshot) matchUnique(c *Connection, ambiguous *bool) *singbox.ClashConnection {
	return r.scanMatches(c, ambiguous, nil)
}
func (r *routeSnapshot) scanMatches(c *Connection, ambiguous *bool, visit func(*singbox.ClashConnection)) *singbox.ClashConnection {
	if len(r.clash) == 0 || c.SrcPort <= 0 || c.DstPort <= 0 {
		return nil
	}
	var hit *singbox.ClashConnection
	rows := r.clash[clashKey(c.Protocol, c.Src, strconv.Itoa(c.SrcPort))]
	// A managed TUN with masquerade exposes the reverse conntrack destination
	// as the source in Clash. Never join arbitrary WAN flows by port alone.
	if t := c.evidence; c.RouteSource == "singbox_tun" && t != nil && t.ReplyDst != "" && t.ReplyDP > 0 && (t.ReplyDst != c.Src || t.ReplyDP != c.SrcPort) {
		translated := r.clash[clashKey(c.Protocol, t.ReplyDst, strconv.Itoa(t.ReplyDP))]
		rows = append(rows[:len(rows):len(rows)], translated...)
	}
	if len(rows) > 128 {
		if ambiguous != nil {
			*ambiguous = true
		}
		return nil
	}
	for _, b := range rows {
		m := b.Metadata
		kind := ingress(m.Type)
		if kind == "" {
			continue
		}
		if c.RouteSource == "singbox_tun" && kind != "tun" {
			continue
		}
		proxy := kind == "http" || kind == "socks" || kind == "mixed"
		if !proxy && string(m.DestinationPort) != strconv.Itoa(c.DstPort) {
			continue
		}
		if proxy && (m.InboundPort != "" && string(m.InboundPort) != strconv.Itoa(c.DstPort) || m.InboundIP != "" && m.InboundIP != "0.0.0.0" && m.InboundIP != "::" && canonIP(m.InboundIP) != c.Dst) {
			continue
		}
		if proxy && (c.RouteClass != "local" && c.RouteClass != "singbox" || r.locals != nil && !r.locals[c.Dst]) {
			continue
		}
		if !proxy && canonIP(m.DestinationIP) != c.Dst && !(c.RouteSource == "mark" && m.DestinationIP == "" && host(m.Host) != "") && !(kind == "tun" && r.mode == "fakeip-tun" && !r.firc && r.pool(c.Dst) && host(m.Host) != "") {
			continue
		}
		if t, err := time.Parse(time.RFC3339Nano, b.Start); err == nil && t.After(r.stamp.Add(time.Second-time.Duration(c.Observed)*time.Second)) {
			continue
		}
		if visit != nil {
			visit(&b)
			continue
		}
		if hit != nil {
			if ambiguous != nil {
				*ambiguous = true
			}
			return nil
		}
		copy := b
		hit = &copy
	}
	if hit != nil && r.conflicts[matchID(hit)] {
		if ambiguous != nil {
			*ambiguous = true
		}
		return nil
	}
	return hit
}
func candidate(c Connection, groups []fircpkg.GroupDetail) string {
	for _, g := range groups {
		if g.ID != c.GroupID || g.Enable != nil && !*g.Enable || len(g.Devices.Allow)+len(g.Devices.Deny) > 0 {
			continue
		}
		for _, v := range g.Rules {
			if v.Enable != nil && !*v.Enable || !portMatches(v.Ports, c.DstPort) || v.Proto != "" && !strings.EqualFold(v.Proto, c.Protocol) {
				continue
			}
			k := strings.ToLower(strings.TrimSuffix(v.Rule, "."))
			d := strings.ToLower(strings.TrimSuffix(c.Domain, "."))
			switch v.Type {
			case "domain", "namespace", "wildcard":
				if d != "" && (d == k && v.Type != "wildcard" || v.Type != "domain" && strings.HasSuffix(d, "."+strings.TrimPrefix(k, "*."))) {
					return safe(v.Rule)
				}
			case "subnet", "subnet6":
				p, err := netip.ParsePrefix(k)
				a, _ := netip.ParseAddr(c.Dst)
				if err == nil && p.Contains(a) && c.FakeIP == "" {
					return safe(v.Rule)
				}
			}
		}
	}
	return ""
}

func portMatches(list string, port int) bool {
	if list == "" {
		return true
	}
	for _, part := range strings.Split(list, ",") {
		a, b, ok := strings.Cut(strings.TrimSpace(part), "-")
		if !ok {
			b = a
		}
		min, e := strconv.Atoi(strings.TrimSpace(a))
		max, f := strconv.Atoi(strings.TrimSpace(b))
		if e == nil && f == nil && min > 0 && max <= 65535 && min <= port && port <= max {
			return true
		}
	}
	return false
}
