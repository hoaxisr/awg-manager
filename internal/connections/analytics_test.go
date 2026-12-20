package connections

import (
	"context"
	"fmt"
	"math"
	"testing"
)

func TestRankDrillDown(t *testing.T) {
	rows := []Connection{
		{ClientKey: "pc", ClientName: "A", Src: "10.0.0.1", Dst: "1.2.3.4", Domain: "EXAMPLE.org.", Engine: "firc", GroupID: "g", RouteClass: "tunnel", TunnelID: "@other", Counted: true, BytesIn: 12, BytesOut: 4},
		{ClientKey: "pc", Src: "10.0.0.2", Dst: "1.2.3.4", Domain: "example.org", Engine: "system", RouteClass: "direct", Interface: "eth3", Counted: true, BytesOut: 5},
		{ClientKey: "b", ClientName: "A", Dst: "1.2.3.4", Engine: "unknown", RouteClass: "local"},
		{ClientKey: "c", Dst: "198.18.0.2", FakeIP: "198.18.0.2", Engine: "singbox", RouteClass: "singbox", Counted: true},
		{ClientKey: "c", Dst: "2001:db8::1", Engine: "local", RouteClass: "local", Counted: true},
	}
	for _, dim := range []string{"route", "client", "destination", "engine", "group"} {
		for _, metric := range []string{"count", "bytesIn", "bytesOut", "bytes"} {
			p := Presentation{View: "analytics", Metric: metric, Dimension: dim}
			m := new(Monitor)
			if !p.Valid() || m.summarize(context.Background(), rows, p) != nil || m.Scope.Sources != 3 || m.Scope.Counted != 4 || m.Scope.BytesIn != 12 {
				t.Fatal(m)
			}
			a := m.Analytics
			if dim == "group" && a.Count != 1 || dim != "group" && a.Count != 5 {
				t.Fatal(a)
			}
			for _, item := range a.Items {
				q := ListParams{Presentation: p, Protocol: "all", Tunnel: "all"}
				switch dim {
				case "route":
					q.RouteKey = item.Key
				case "client":
					q.ClientKey = item.Key
				case "destination":
					q.DestinationKey = item.Key
				case "engine":
					q.Engine = item.Key
				case "group":
					q.GroupID = item.Key
				}
				sub := applyFilters(rows, q)
				got := new(Monitor)
				if !q.Presentation.Valid() || got.summarize(context.Background(), sub, p) != nil || got.Scope.Totals != item.Totals {
					t.Fatal(q, item, got.Scope)
				}
				if item.Key == "dns:example.org" && item.Count != 2 || item.Key == "pc" && !item.Multiple {
					t.Fatal(item)
				}
			}
		}
	}
	if exitKey(&rows[2]) != "@unknown" || exitKey(&rows[0]) != "t:@other" || exitKey(&rows[4]) != "@local" {
		t.Fatal("exit")
	}
}
func TestRankPages(t *testing.T) {
	var rows []Connection
	for i := 0; i < 11; i++ {
		c := Connection{ClientKey: fmt.Sprint(i), Counted: true, BytesIn: 1}
		rows = append(rows, c, c)
	}
	rows = append(rows, Connection{ClientKey: "leader", Counted: true, BytesIn: 100})
	p := Presentation{View: "analytics", Metric: "bytesIn", Dimension: "client"}
	for _, n := range []int{0, 10, 20} {
		p.RankOffset = n
		m := new(Monitor)
		if err := m.summarize(context.Background(), rows, p); err != nil {
			t.Fatal(err)
		}
		a := m.Analytics
		if a.Other == nil || a.Unique != 12 || a.Offset == 0 && a.Items[0].Key != "leader" || n == 10 && len(a.Items) != 2 {
			t.Fatal(a)
		}
		sum := *a.Other
		for _, r := range a.Items {
			sum.add(r.Totals)
		}
		if sum != a.Totals {
			t.Fatal(sum)
		}
	}
	if safeBytes(math.MaxInt64, 1) != math.MaxInt64 {
		t.Fatal("overflow")
	}
	for _, p := range []Presentation{{View: "bad"}, {View: "monitor", RouteKey: "all"}, {View: "monitor", DestinationKey: "ip:bogus"}, {View: "analytics", Metric: "count", Dimension: "client", RankOffset: -10}, {View: "analytics", Metric: "bad", Dimension: "client"}} {
		if p.Valid() {
			t.Fatal(p)
		}
	}
}
func BenchmarkAnalytics(b *testing.B) {
	for _, n := range []int{100, 1000, 8192, 20000} {
		rows := make([]Connection, n)
		for i := range rows {
			rows[i] = Connection{Domain: fmt.Sprintf("d%d.test", i), ClientKey: "pc", Counted: true, BytesIn: int64(i)}
		}
		b.Run(fmt.Sprint(n), func(b *testing.B) {
			for i := 0; i < b.N; i++ {
				if err := new(Monitor).summarize(context.Background(), rows, Presentation{View: "analytics", Dimension: "destination", Metric: "bytesIn"}); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}
