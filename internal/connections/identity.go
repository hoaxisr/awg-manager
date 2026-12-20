package connections

import (
	"context"
	"encoding/json"
	"net/netip"
	"strconv"
	"strings"
	"time"
)

// A conntrack id is scoped to the zone. ICMP's id is an echo identifier.
func identity(c Connection) string {
	if c.evidence == nil || (c.Protocol != "tcp" && c.Protocol != "udp") {
		return ""
	}
	id, err := strconv.ParseUint(c.evidence.ID, 10, 32)
	if err != nil || id == 0 {
		return ""
	}
	z := c.evidence.Zone
	if z == "" {
		z = "0"
	}
	zone, err := strconv.ParseUint(z, 10, 16)
	if err != nil {
		return ""
	}
	return strconv.FormatUint(zone, 10) + ":" + strconv.FormatUint(id, 10)
}

type archived struct {
	at   time.Time
	x    Explanation
	size int
}

// Save only the delivered rows, without retaining the shared table or Clash index.
func (w *explanationCache) archive(r *routeSnapshot) {
	if w.history == nil {
		w.history = map[string]archived{}
	}
	for k, v := range w.history {
		if time.Since(v.at) > 90*time.Second {
			delete(w.history, k)
			w.historyBytes -= v.size
		}
	}
	for i := range r.records {
		c := r.records[i]
		if len(r.records) > 1 && !r.delivered[c.FlowID] {
			continue
		}
		if _, exists := w.history[c.FlowID]; exists {
			continue
		}
		x := r.explanation(context.Background(), c, nil)
		data, _ := json.Marshal(x)
		n := 2*len(data) + 512
		if n > 64<<10 {
			continue
		}
		for w.historyBytes+n > 2<<20 || len(w.history) >= 1500 {
			var key string
			var oldest time.Time
			for k, v := range w.history {
				if key == "" || v.at.Before(oldest) {
					key = k
					oldest = v.at
				}
			}
			w.historyBytes -= w.history[key].size
			delete(w.history, key)
		}
		w.history[c.FlowID] = archived{r.stamp, x, n}
		w.historyBytes += n
	}
}

func (s *Service) CheckReset(id string, p *KillParams) bool {
	w := &s.why
	w.mu.Lock()
	r := w.latest
	w.mu.Unlock()
	if r == nil || time.Since(r.stamp) > 45*time.Second || !strings.HasPrefix(id, r.prefix) {
		return false
	}
	i, err := strconv.Atoi(strings.TrimPrefix(id, r.prefix))
	if err != nil || i < 0 || i >= len(r.records) {
		return false
	}
	c := r.records[i]
	if c.FlowID != id || c.Generation == "" || c.Src != p.Src || c.Dst != p.Dst || c.SrcPort != p.SrcPort || c.DstPort != p.DstPort || c.Protocol != p.Protocol {
		return false
	}
	matches := 0
	err = walkConntrack(func(row rawConn) {
		if row.Src != c.Src || row.Dst != c.Dst || row.SrcPort != c.SrcPort || row.DstPort != c.DstPort || row.Protocol != c.Protocol {
			return
		}
		v := row.Connection
		v.evidence = &Evidence{ID: row.id, Zone: row.zone}
		if identity(v) == c.Generation {
			matches++
		}
	})
	if err != nil || matches != 1 {
		return false
	}
	zone, _, _ := strings.Cut(c.Generation, ":")
	z, _ := strconv.ParseUint(zone, 10, 16)
	n, _ := strconv.ParseUint(c.evidence.ID, 10, 32)
	p.ID = uint32(n)
	p.Zone = uint16(z)
	return true
}

// RuleTarget resolves only evidence from the selected snapshot. A client cannot
// substitute an unrelated IP, prefix or name into a quick-add operation.
func (s *Service) RuleTarget(id, engine, kind, value string, verified func(string, string) bool) bool {
	w := &s.why
	w.mu.Lock()
	r := w.latest
	w.mu.Unlock()
	if r == nil || time.Since(r.stamp) > 45*time.Second || r.routing.Active != engine || !strings.HasPrefix(id, r.prefix) {
		return false
	}
	i, err := strconv.Atoi(strings.TrimPrefix(id, r.prefix))
	if err != nil || i < 0 || i >= len(r.records) {
		return false
	}
	c := r.records[i]
	if c.FlowID != id || c.Ambiguous || c.Engine == "local" {
		return false
	}
	if kind == "domain" || kind == "suffix" {
		return value != "" && strings.EqualFold(host(c.Domain), value)
	}
	if kind != "cidr" {
		return false
	}
	if r.unknownPool {
		return false
	}
	ip := c.TargetIP
	if ip == "" {
		switch c.Mode {
		case "http", "mixed", "socks":
			return false
		case "redirect":
			if c.FakeIP == "" && !c.PoolRisk && !r.pool(c.Dst) {
				ip = c.Dst
			}
		default:
			ip = c.RealIP
		}
		if ip == "" && c.FakeIP == "" && !c.PoolRisk && !r.pool(c.Dst) {
			ip = c.Dst
		}
	}
	a, e := netip.ParseAddr(ip)
	p, e2 := netip.ParsePrefix(value)
	if e != nil || e2 != nil || !p.Contains(a) || r.pool(ip) || r.locals[ip] || !a.IsGlobalUnicast() {
		return false
	}
	for _, pool := range r.pools {
		if pool.Overlaps(p) {
			return false
		}
	}
	return p.IsSingleIP() || verified != nil && verified(ip, value)
}
