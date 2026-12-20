package connections

import (
	"context"
	"math"
	"net"
	"sort"
	"strings"
)

// Presentation is opt-in. The legacy summary and route classes stay unchanged.
type Presentation struct {
	View, Dimension, Metric                      string
	RuleKey, OutboundKey, SelectionKey, ExitType string
	RouteKey, DestinationKey                     string
	RankOffset                                   int
}

func (p Presentation) Valid() bool {
	if p.View == "" {
		return p == (Presentation{})
	}
	if !validKey(p.RuleKey, "rule") || !validKey(p.OutboundKey, "sb") || !validKey(p.SelectionKey, "choice") {
		return false
	}
	switch p.ExitType {
	case "", "proxy", "vpn", "direct", "unknown", "local":
	default:
		return false
	}
	if p.View != "monitor" && p.View != "analytics" {
		return false
	}
	if p.View == "monitor" && (p.Dimension != "" || p.Metric != "" || p.RankOffset != 0) {
		return false
	}
	if p.View == "analytics" {
		switch p.Dimension {
		case "route", "client", "destination", "engine", "group", "rule", "outbound", "selection":
		default:
			return false
		}
		switch p.Metric {
		case "count", "bytesIn", "bytesOut", "bytes":
		default:
			return false
		}
		if p.RankOffset < 0 || p.RankOffset > 10000000 || p.RankOffset%bucketTopN != 0 {
			return false
		}
	}
	switch p.RouteKey {
	case "", "@estimated", "@direct", "@local", "@singbox", "@sb-unknown", "@unknown":
	default:
		if (p.RouteKey == "t:@direct" || p.RouteKey == "t:@local" || p.RouteKey == "t:@singbox") || !validKey(p.RouteKey, "sb") && (!strings.HasPrefix(p.RouteKey, "t:") || len(p.RouteKey) <= 2 || len(p.RouteKey) > 514) {
			return false
		}
	}
	k := p.DestinationKey
	if k == "" {
		return true
	}
	if strings.HasPrefix(k, "ip:") {
		ip := net.ParseIP(k[3:])
		return ip != nil && ip.String() == k[3:]
	}
	return strings.HasPrefix(k, "dns:") && len(k) > 4 && len(k) <= 257 && !strings.ContainsAny(k, " \r\n\t/") && strings.ToLower(k) == k && !strings.HasSuffix(k, ".")
}

type Totals struct {
	Count    int   `json:"count"`
	Counted  int   `json:"counted"`
	BytesIn  int64 `json:"bytesIn"`
	BytesOut int64 `json:"bytesOut"`
}
type Rank struct {
	Totals
	Key      string `json:"key"`
	Label    string `json:"label,omitempty"`
	Address  string `json:"address,omitempty"`
	Multiple bool   `json:"multiple,omitempty"`
	Fake     bool   `json:"fake,omitempty"`
}
type Scope struct {
	Totals
	Sources int     `json:"sources"`
	Routes  []Rank  `json:"routes"`
	Other   *Totals `json:"other,omitempty"`
}
type Analytics struct {
	Eligible int `json:"eligible"`
	Totals
	Dimension string  `json:"dimension"`
	Metric    string  `json:"metric"`
	Unique    int     `json:"unique"`
	Offset    int     `json:"offset"`
	Items     []Rank  `json:"items"`
	Other     *Totals `json:"other,omitempty"`
}

func safeBytes(a, b int64) int64 {
	if b <= 0 {
		return a
	}
	if math.MaxInt64-a < b {
		return math.MaxInt64
	}
	return a + b
}
func (s *Totals) add(t Totals) {
	s.Count += t.Count
	s.Counted += t.Counted
	s.BytesIn = safeBytes(s.BytesIn, t.BytesIn)
	s.BytesOut = safeBytes(s.BytesOut, t.BytesOut)
}
func (s Totals) value(metric string) int64 {
	switch metric {
	case "bytesIn":
		return s.BytesIn
	case "bytesOut":
		return s.BytesOut
	case "bytes":
		return safeBytes(s.BytesIn, s.BytesOut)
	}
	return int64(s.Count)
}
func exitKey(c *Connection) string {
	if c.Engine == "singbox" {
		if c.OutboundKey != "" {
			return c.OutboundKey
		}
		if c.ExitType != "" {
			return "@sb-unknown"
		}
		return "@singbox"
	}
	if c.RouteSource == "router_route" {
		return "@estimated"
	}
	switch c.RouteClass {
	case "tunnel":
		if c.TunnelID != "" {
			return "t:" + c.TunnelID
		}
	case "singbox":
		return "@singbox"
	case "local":
		if c.Engine == "local" {
			return "@local"
		}
	case "direct":
		if c.Interface != "" {
			return "@direct"
		}
	}
	return "@unknown"
}

func destinationKey(c *Connection) string {
	if name := strings.TrimSuffix(strings.ToLower(c.Domain), "."); name != "" {
		return "dns:" + name
	}
	if c.TargetIP != "" {
		return "ip:" + c.TargetIP
	}
	if c.Mode == "http" || c.Mode == "mixed" || c.Mode == "socks" {
		return ""
	}
	return "ip:" + canonIP(c.Dst)
}
func rankKey(c *Connection, dim string) (string, string) {
	switch dim {
	case "destination":
		return destinationKey(c), ""
	case "client":
		return c.ClientKey, c.ClientName
	case "engine":
		if c.Engine == "" {
			return "unknown", ""
		}
		return c.Engine, ""
	case "rule":
		return c.RuleKey, c.RuleLabel
	case "outbound":
		return c.OutboundKey, c.Outbound
	case "selection":
		return c.SelectionKey, c.Selection
	case "group":
		return c.GroupID, c.FircGroup
	}
	if c.Engine == "singbox" {
		return exitKey(c), c.Outbound
	}
	return exitKey(c), c.TunnelName
}

// Only the requested ranking is materialized. Each page and its complement
// are recomputed together; the browser never merges different snapshots.
func (m *Monitor) summarize(ctx context.Context, rows []Connection, p Presentation) error {
	return m.summarizeIndex(ctx, rows, nil, p)
}
func (m *Monitor) summarizeIndex(ctx context.Context, rows []Connection, idx []int, p Presentation) error {
	scope := &Scope{Routes: []Rank{}}
	m.Scope = scope
	a := &Analytics{Dimension: p.Dimension, Metric: p.Metric, Offset: p.RankOffset}
	if p.View == "analytics" {
		m.Analytics = a
	} else {
		a.Dimension = "route"
		a.Metric = "count"
	}
	clients := make(map[string]struct{})
	index := make(map[string]*Rank)
	n := len(rows)
	if idx != nil {
		n = len(idx)
	}
	for i := 0; i < n; i++ {
		if i%256 == 0 && ctx.Err() != nil {
			return ctx.Err()
		}
		j := i
		if idx != nil {
			j = idx[i]
		}
		c := &rows[j]
		t := Totals{Count: 1}
		if c.Counted {
			t.Counted = 1
			t.BytesIn = c.BytesIn
			t.BytesOut = c.BytesOut
		}
		scope.add(t)
		clients[c.ClientKey] = struct{}{}
		if c.Engine == "singbox" {
			a.Eligible++
		}
		key, label := rankKey(c, a.Dimension)
		if key == "" {
			continue
		}
		a.add(t)
		b := index[key]
		if b == nil {
			b = &Rank{Key: key}
			index[key] = b
		}
		b.add(t)
		if b.Label == "" {
			b.Label = label
		}
		if a.Dimension == "client" {
			if b.Address == "" {
				b.Address = c.Src
			} else if b.Address != c.Src {
				b.Multiple = true
			}
		}
		if a.Dimension == "destination" && c.FakeIP != "" && c.Domain == "" {
			b.Fake = true
		}
	}
	scope.Sources = len(clients)
	list := make([]*Rank, 0, len(index))
	for _, b := range index {
		list = append(list, b)
	}
	sort.Slice(list, func(i, j int) bool {
		x, y := list[i], list[j]
		vx, vy := x.value(a.Metric), y.value(a.Metric)
		if vx == vy {
			return x.Key < y.Key
		}
		return vx > vy
	})
	a.Unique = len(list)
	if a.Offset >= a.Unique {
		a.Offset = 0
	}
	a.Items = make([]Rank, 0, bucketTopN)
	for i, b := range list {
		if i >= a.Offset && i < a.Offset+bucketTopN {
			a.Items = append(a.Items, *b)
		} else {
			if a.Other == nil {
				a.Other = &Totals{}
			}
			a.Other.add(b.Totals)
		}
	}
	if m.Analytics == nil {
		scope.Routes = a.Items
		scope.Other = a.Other
	}
	return ctx.Err()
}
