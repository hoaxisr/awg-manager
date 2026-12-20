package connections

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"testing"
	"time"
)

func TestMonitorPages(t *testing.T) {
	for _, n := range []int{0, 1, 45, 200, 201, 501, 3000} {
		t.Run(fmt.Sprint(n), func(t *testing.T) {
			lines := make([]string, n)
			for i := range lines {
				lines[i] = strings.Replace(connLine(fmt.Sprintf("10.0.%d.%d", i/250, i%250+1), i), "b0:4a:b4:74:80:f8", "00:00:00:00:00:00", 1)
			}
			withConntrack(t, lines...)
			svc := NewService(emptyCatalog{}, noNDMS{}, nil)
			p := ListParams{Monitor: true, IncludeClients: true, Limit: 200, SortBy: "bytesOut", SortDir: "desc"}
			res, err := svc.List(context.Background(), p)
			if err != nil || res.Monitor.Sources != n || len(res.Monitor.Clients) != min(n, 50) || len(res.Connections) != min(n, 200) {
				t.Fatalf("n=%d err=%v sources=%d", n, err, res.Monitor.Sources)
			}
			if n > 200 {
				p.Offset = 200
				p.ClientOffset = 50
				r, _ := svc.List(context.Background(), p)
				if len(r.Connections) != min(200, n-200) || r.Connections[0].BytesOut != int64(n-201) || r.Monitor.Clients[0].Key == res.Monitor.Clients[0].Key {
					t.Fatal("pagination")
				}
				p.Offset = 0
				p.ClientOffset = 0
				p.ClientKey = res.Monitor.Clients[0].Key
				p.ClientSearch = "10.0.0.10"
				r, _ = svc.List(context.Background(), p)
				if len(r.Connections) != 1 || r.Stats.Total != n || r.Monitor.Matches != 11 || len(r.ByClient) != 11 {
					t.Fatal("filter dimensions")
				}
			}
		})
	}
}
func TestSampleQuality(t *testing.T) {
	var h samples
	step := func(sec, n, count int) Connection {
		s := &listSnapshot{fetchedAt: time.Unix(int64(sec), 0), accounting: true, conns: make([]Connection, count)}
		for i := range s.conns {
			s.conns[i] = Connection{Protocol: "tcp", Counted: true, BytesIn: int64(n), BytesOut: 10}
		}
		h.measure(s)
		return s.conns[0]
	}
	if step(1, 1, 1).Rate != nil {
		t.Fatal("first")
	}
	if c := step(3, 9, 1); c.Rate == nil || *c.Rate != 4 || c.Observed != 2 {
		t.Fatal(c)
	}
	if step(5, 2, 1).Rate != nil || step(100, 10, 1).Rate != nil || step(102, 12, 2).Rate != nil || step(104, 14, 1).Rate != nil || step(106, 15, sampleLimit+1).Rate != nil || h.prev != nil {
		t.Fatal("ambiguous rate")
	}
}
func TestMonitorFilters(t *testing.T) {
	rate := 1.0
	c := Connection{Protocol: "tcp", ClientName: "same", Src: "10.0.0.1", Dst: "2001:db8::1", DstPort: 2222, RouteClass: "tunnel", Rate: &rate}
	d := c
	d.Src = "10.0.0.2"
	d.State = "TIME_WAIT"
	d.RouteClass = "singbox"
	d.Dst = "2001:db8::2"
	d.Rate = nil
	s := listSnapshot{conns: []Connection{c, d}}
	s.catalog()
	if len(s.clients) != 2 {
		t.Fatal("same names merged")
	}
	for _, p := range []ListParams{{VPN: true}, {HideWait: true}, {ClientKey: c.Src}, {DstIP: c.Dst}, {State: "none"}, {Active: true}, {HidePanel: true, PanelIP: d.Dst, PanelPort: 2222}} {
		p.Protocol = "all"
		p.Tunnel = "all"
		if v := applyFilters(s.conns, p); len(v) != 1 || v[0].Src != c.Src {
			t.Fatal(p, v)
		}
	}
}
func BenchmarkListMonitor(b *testing.B) {
	lines := make([]string, 3000)
	for i := range lines {
		lines[i] = connLine(fmt.Sprintf("10.0.%d.%d", i/250, i%250+1), i)
	}
	path := b.TempDir() + "/ct"
	if err := os.WriteFile(path, []byte(strings.Join(lines, "\n")+"\n"), 0600); err != nil {
		b.Fatal(err)
	}
	prev := conntrackPath
	conntrackPath = path
	defer func() { conntrackPath = prev }()
	for _, cold := range []bool{false, true} {
		b.Run(fmt.Sprint("cold=", cold), func(b *testing.B) {
			svc := NewService(emptyCatalog{}, noNDMS{}, nil)
			p := ListParams{Limit: 200, Monitor: true, IncludeClients: true}
			r, _ := svc.List(context.Background(), p)
			raw, _ := json.Marshal(r)
			b.ResetTimer()
			b.ReportMetric(float64(len(raw)), "json-B")
			for i := 0; i < b.N; i++ {
				if cold {
					svc = NewService(emptyCatalog{}, noNDMS{}, nil)
				}
				if _, err := svc.List(context.Background(), p); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}
