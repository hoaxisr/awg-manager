package connections

import (
	"net"
	"sort"
	"strings"
	"time"
)

// Monitor is an opt-in view over the same snapshot as the connection page.
type Monitor struct {
	Scope      *Scope     `json:"scope,omitempty"`
	Analytics  *Analytics `json:"analytics,omitempty"`
	Engines    []Bucket   `json:"engines"`
	Routing    *Routing   `json:"routing,omitempty"`
	Rules      []Bucket   `json:"rules,omitempty"`
	Outbounds  []Bucket   `json:"outbounds,omitempty"`
	Selections []Bucket   `json:"selections,omitempty"`
	Groups     []Bucket   `json:"groups"`
	Modes      []Bucket   `json:"modes"`

	Sources    int      `json:"sources"`
	Clients    []Bucket `json:"clients"`
	Matches    int      `json:"matches"`
	Routes     []Bucket `json:"routes"`
	RateReason string   `json:"rateReason,omitempty"`
	Interval   float64  `json:"interval"`
	Partial    bool     `json:"partial"`
	Accounting bool     `json:"accounting"`
	Panel      bool     `json:"panel"`
}

func sourceKey(c Connection) string {
	if c.ClientMAC != "" {
		if mac, err := net.ParseMAC(c.ClientMAC); err == nil && len(mac) == 6 && mac[0]&1 == 0 && mac.String() != "00:00:00:00:00:00" {
			return mac.String()
		}
	}
	return c.Src
}

func (s *listSnapshot) monitor(p ListParams) *Monitor {
	m := &Monitor{Sources: len(s.clients), Routes: s.routes, RateReason: s.rateReason, Interval: s.interval, Accounting: s.accounting, Partial: s.accounting && s.incomplete, Panel: p.PanelIP != "", Clients: []Bucket{}}
	query := strings.ToLower(p.ClientSearch)
	for _, b := range s.clients {
		if query != "" && !strings.Contains(strings.ToLower(b.Label+" "+b.Key+" "+b.Address+" "+strings.Join(s.addresses[b.Key], " ")), query) {
			continue
		}
		if m.Matches >= p.ClientOffset && len(m.Clients) < 50 && p.IncludeClients {
			m.Clients = append(m.Clients, b)
		}
		m.Matches++
	}
	return m
}

func (s *listSnapshot) catalog() {
	s.clients = []Bucket{}
	s.addresses = map[string][]string{}
	seen := map[[2]string]bool{}
	macs := make(map[string]string)
	idx := make(map[string]int)
	for i := range s.conns {
		c := &s.conns[i]
		key := macs[c.ClientMAC]
		if key == "" {
			key = sourceKey(*c)
			if key != c.Src {
				macs[c.ClientMAC] = key
			}
		}
		c.ClientKey = key
		s.incomplete = s.incomplete || !c.Counted
		s.accounting = s.accounting || c.Counted
		j, ok := idx[c.ClientKey]
		if !ok {
			j = len(s.clients)
			idx[c.ClientKey] = j
			s.clients = append(s.clients, Bucket{Key: c.ClientKey, Label: c.ClientName, Address: c.Src})
		}
		b := &s.clients[j]
		b.Count++
		if c.Counted {
			b.BytesIn = safeBytes(b.BytesIn, c.BytesIn)
			b.BytesOut = safeBytes(b.BytesOut, c.BytesOut)
		}
		if b.Label == "" {
			b.Label = c.ClientName
		}
		if c.Src != b.Address {
			b.Multiple = true
			pair := [2]string{key, c.Src}
			if !seen[pair] {
				seen[pair] = true
				s.addresses[key] = append(s.addresses[key], c.Src)
			}
		}
	}
	sort.Slice(s.clients, func(i, j int) bool {
		a, b := s.clients[i], s.clients[j]
		if a.Count != b.Count {
			return a.Count > b.Count
		}
		if a.Label != b.Label {
			return a.Label < b.Label
		}
		return a.Key < b.Key
	})
}

// Updated under snapshotCache.mu only. Keep counters, never full snapshots.
// When the table exceeds the budget, omit rates rather than filter a partial sample.
const sampleLimit = 8192

type flow struct {
	src, dst, proto, generation string
	sport, dport                int
}
type counters struct {
	in, out   int64
	first     time.Time
	duplicate bool
}
type samples struct {
	at   time.Time
	prev map[flow]counters
}

func (h *samples) measure(s *listSnapshot) {
	if len(s.conns) > sampleLimit || !s.accounting {
		s.rateReason = "accounting"
		if len(s.conns) > sampleLimit {
			s.rateReason = "limit"
		}
		*h = samples{}
		return
	}
	dt := s.fetchedAt.Sub(h.at)
	s.rateReason = "changed"
	switch {
	case h.at.IsZero():
		s.rateReason = "first"
	case dt < time.Second:
		s.rateReason = "short"
	case dt > 90*time.Second:
		s.rateReason = "gap"
	}
	fresh := dt >= time.Second && dt <= 90*time.Second
	next := make(map[flow]counters, len(s.conns))
	for _, c := range s.conns {
		if !c.Counted || (c.Protocol != "tcp" && c.Protocol != "udp") {
			continue
		}
		k := flow{c.Src, c.Dst, c.Protocol, identity(c), c.SrcPort, c.DstPort}
		_, dup := next[k]
		v := counters{c.BytesIn, c.BytesOut, s.fetchedAt, dup}
		if old, ok := h.prev[k]; fresh && ok && !dup && !old.duplicate && v.in >= old.in && v.out >= old.out {
			v.first = old.first
		}
		next[k] = v
	}
	for i := range s.conns {
		c := &s.conns[i]
		k := flow{c.Src, c.Dst, c.Protocol, identity(*c), c.SrcPort, c.DstPort}
		v, ok := next[k]
		if !ok || !c.Counted || v.duplicate || v.first.Equal(s.fetchedAt) {
			continue
		}
		old := h.prev[k]
		s.rateReason = ""
		s.interval = dt.Seconds()
		rate := (float64(v.in-old.in) + float64(v.out-old.out)) / s.interval
		c.Rate = &rate
		in, out := float64(v.in-old.in)/s.interval, float64(v.out-old.out)/s.interval
		c.InRate = &in
		c.OutRate = &out
		c.Observed = int64(s.fetchedAt.Sub(v.first).Seconds())
	}
	h.at, h.prev = s.fetchedAt, next
}
