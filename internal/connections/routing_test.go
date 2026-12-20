package connections

import (
	"context"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestFlowDimensions(t *testing.T) {
	r := routeSnapshot{routing: Routing{Mode: "tproxy", Active: "singbox", Types: map[string]string{"direct": "vless", "auto": "urltest", "main": "selector"}}}
	b := singbox.ClashConnection{Rule: "DomainSuffix", RulePayload: "one.test", Chains: []string{"direct", "auto", "main"}}
	row := Connection{Engine: "singbox", RouteClass: "singbox"}
	r.enrich(&row, &b)
	if row.Selection != "main" || classifyExit(row) != "proxy" || exitKey(&row) == "@direct" {
		t.Fatal(row)
	}
	rows := []Connection{row, {Engine: "singbox", RouteClass: "singbox"}, {Engine: "local"}}
	for _, dim := range []string{"selection", "outbound", "rule"} {
		p := Presentation{View: "analytics", Metric: "count", Dimension: dim}
		m := new(Monitor)
		if !p.Valid() || m.summarize(context.Background(), rows, p) != nil || m.Analytics.Count != 1 || m.Analytics.Eligible != 2 {
			t.Fatal(dim)
		}
		k := m.Analytics.Items[0].Key
		switch dim {
		case "selection":
			p.SelectionKey = k
		case "outbound":
			p.OutboundKey = k
		case "rule":
			p.RuleKey = k
		}
		q := ListParams{Presentation: p, Protocol: "all", Tunnel: "all"}
		if !p.Valid() || len(applyFilters(rows, q)) != 1 {
			t.Fatal(dim)
		}
	}
	b.Chains = []string{"direct", "auto"}
	next := Connection{Engine: "singbox"}
	r.enrich(&next, &b)
	if next.SelectionType != "urltest" || next.Selection != "auto" {
		t.Fatal(next)
	}
	if validKey(row.SelectionKey, "sb") || row.OutboundKey == flowKey("sb", "fakeip-tun", "direct") {
		t.Fatal("key collision")
	}
}

func TestMonitorSnapshotSharedByTabs(t *testing.T) {
	svc := NewService(emptyCatalog{}, noNDMS{}, nil)
	var calls atomic.Int32
	var c singbox.ClashConnection
	c.Metadata.Network = "udp"
	c.Metadata.Type = "TProxy"
	c.Metadata.SourceIP = "2001:db8::1"
	c.Metadata.SourcePort = "8976"
	c.Metadata.DestinationIP = "2001:db8::2"
	c.Metadata.DestinationPort = "443"
	c.Chains = []string{"exit", "auto"}
	rows := []singbox.ClashConnection{c}
	svc.SetProviders(Providers{Runtime: func(context.Context) Routing {
		return Routing{Active: "singbox", Mode: "tproxy", Types: map[string]string{"auto": "urltest", "exit": "direct"}}
	}, Clash: func(context.Context) ([]singbox.ClashConnection, error) { calls.Add(1); return rows, nil }})
	stamp := time.Now()
	snap := &listSnapshot{fetchedAt: stamp, conns: []Connection{{Src: c.Metadata.SourceIP, Dst: c.Metadata.DestinationIP, SrcPort: 8976, DstPort: 443, Protocol: "udp", RouteSource: "mark", evidence: &Evidence{}}}}
	var wg sync.WaitGroup
	for i := 0; i < 2; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			var r Routing
			row := svc.explainSnapshot(context.Background(), snap, &r)[0]
			if !r.AutoOnly || !r.Selection || row.Selection != "auto" || row.TargetIP != c.Metadata.DestinationIP || row.ExitType != "direct" {
				t.Error(row, r)
			}
		}()
	}
	wg.Wait()
	if calls.Load() != 1 {
		t.Fatal("duplicate Clash request")
	}
	rows = append(rows, c)
	snap.fetchedAt = stamp.Add(time.Second)
	row := svc.explainSnapshot(context.Background(), snap)[0]
	if !row.Ambiguous || row.Outbound != "" || row.ExitType != "unknown" {
		t.Fatal(row)
	}
	rows = make([]singbox.ClashConnection, 8193)
	snap.fetchedAt = stamp.Add(2 * time.Second)
	var r Routing
	row = svc.explainSnapshot(context.Background(), snap, &r)[0]
	if r.Clash != "unavailable" || row.Engine != "singbox" || row.RuleKey != "" || row.OutboundKey != "" {
		t.Fatal(row, r)
	}
}

func TestTProxyTCPRedirectAttribution(t *testing.T) {
	withConntrack(t, "ipv4 2 tcp 6 90 ESTABLISHED src=192.168.1.10 dst=192.0.2.50 sport=44111 dport=443 packets=4 bytes=360 src=127.0.0.1 dst=192.168.1.10 sport=7891 dport=44111 packets=2 bytes=320 [ASSURED] mark=0 ifw=0 id=42 use=2")
	var clashConn singbox.ClashConnection
	clashConn.Metadata.Network = "tcp"
	clashConn.Metadata.Type = "Redirect/redirect-in"
	clashConn.Metadata.SourceIP = "192.168.1.10"
	clashConn.Metadata.SourcePort = "44111"
	clashConn.Metadata.DestinationIP = "192.0.2.50"
	clashConn.Metadata.DestinationPort = "443"
	clashConn.Chains = []string{"direct"}

	svc := NewService(emptyCatalog{}, noNDMS{}, nil)
	svc.SetProviders(Providers{
		Runtime: func(context.Context) Routing {
			return Routing{Active: "singbox", Mode: "tproxy", Types: map[string]string{"direct": "direct"}}
		},
		Clash: func(context.Context) ([]singbox.ClashConnection, error) {
			return []singbox.ClashConnection{clashConn}, nil
		},
	})
	ctx := context.Background()
	res, err := svc.List(ctx, ListParams{Monitor: true, Presentation: Presentation{View: "monitor"}})
	if err != nil || len(res.Connections) != 1 {
		t.Fatalf("unexpected list result: %v %v", res, err)
	}
	c := res.Connections[0]
	if c.Engine != "singbox" || c.Mode != "redirect" || c.RouteClass != "singbox" || c.TunnelName != "" ||
		c.Outbound != "direct" || c.OutboundType != "direct" || c.ExitType != "direct" || c.ExitKey != c.OutboundKey {
		t.Fatalf("unexpected attributed connection: %+v", c)
	}
	if res.Stats.Local != 0 || res.Stats.Singbox != 1 {
		t.Fatalf("unexpected stats: %+v", res.Stats)
	}
	if _, ok := res.Tunnels["@local"]; ok {
		t.Fatalf("unexpected @local bucket in tunnels summary: %+v", res.Tunnels)
	}
	if sb := res.Tunnels["@singbox"]; sb.Count != 1 || sb.Name != "sing-box" {
		t.Fatalf("unexpected @singbox summary: %+v", sb)
	}
	if len(res.Monitor.Routes) != 1 || res.Monitor.Routes[0].Key != "@singbox" {
		t.Fatalf("unexpected monitor routes: %+v", res.Monitor.Routes)
	}

	checks := []struct {
		name string
		p    ListParams
		want int
	}{
		{"tunnel=local", ListParams{Monitor: true, Tunnel: "local", Presentation: Presentation{View: "monitor"}}, 0},
		{"tunnel=singbox", ListParams{Monitor: true, Tunnel: "singbox", Presentation: Presentation{View: "monitor"}}, 1},
		{"routeKey=@local", ListParams{Monitor: true, Presentation: Presentation{View: "monitor", RouteKey: "@local"}}, 0},
		{"routeKey=@direct", ListParams{Monitor: true, Presentation: Presentation{View: "monitor", RouteKey: "@direct"}}, 0},
		{"routeKey=@singbox", ListParams{Monitor: true, Presentation: Presentation{View: "monitor", RouteKey: "@singbox"}}, 1},
		{"routeKey=outboundKey", ListParams{Monitor: true, Presentation: Presentation{View: "monitor", RouteKey: c.OutboundKey}}, 1},
		{"outboundKey", ListParams{Monitor: true, Presentation: Presentation{View: "monitor", OutboundKey: c.OutboundKey}}, 1},
		{"exitType=direct", ListParams{Monitor: true, Presentation: Presentation{View: "monitor", ExitType: "direct"}}, 1},
		{"onlyDirect legacy", ListParams{Monitor: true, OnlyDirect: true, Presentation: Presentation{View: "monitor"}}, 0},
		{"mode=redirect", ListParams{Monitor: true, Mode: "redirect", Presentation: Presentation{View: "monitor"}}, 1},
		{"engine=singbox", ListParams{Monitor: true, Engine: "singbox", Presentation: Presentation{View: "monitor"}}, 1},
	}
	for _, tc := range checks {
		t.Run(tc.name, func(t *testing.T) {
			r, err := svc.List(ctx, tc.p)
			if err != nil || len(r.Connections) != tc.want {
				t.Fatalf("%s: got %d (err=%v), want %d", tc.name, len(r.Connections), err, tc.want)
			}
		})
	}

	// Analytics: route dimension uses OutboundKey ("direct"), not @local.
	routeA, err := svc.List(ctx, ListParams{Monitor: true, Presentation: Presentation{View: "analytics", Dimension: "route", Metric: "count"}})
	if err != nil || len(routeA.Monitor.Analytics.Items) != 1 || routeA.Monitor.Analytics.Items[0].Key != c.OutboundKey || routeA.Monitor.Analytics.Items[0].Label != "direct" {
		t.Fatalf("unexpected route analytics: %+v err=%v", routeA.Monitor.Analytics, err)
	}
	outA, err := svc.List(ctx, ListParams{Monitor: true, Presentation: Presentation{View: "analytics", Dimension: "outbound", Metric: "count"}})
	if err != nil || len(outA.Monitor.Analytics.Items) != 1 || outA.Monitor.Analytics.Items[0].Key != c.OutboundKey || outA.Monitor.Analytics.Items[0].Count != 1 {
		t.Fatalf("unexpected outbound analytics: %+v err=%v", outA.Monitor.Analytics, err)
	}
	engA, err := svc.List(ctx, ListParams{Monitor: true, Presentation: Presentation{View: "analytics", Dimension: "engine", Metric: "count"}})
	if err != nil || len(engA.Monitor.Analytics.Items) != 1 || engA.Monitor.Analytics.Items[0].Key != "singbox" || engA.Monitor.Analytics.Items[0].Count != 1 {
		t.Fatalf("unexpected engine analytics: %+v err=%v", engA.Monitor.Analytics, err)
	}

	// Explain includes singbox(redirect), dnat (local interception), outbound(direct), destination.
	x := svc.Explain(ctx, c.FlowID)
	var hasSB, hasDNAT, hasOut, hasDst bool
	for _, s := range x.Steps {
		if s.Kind == "singbox" && s.Value == "redirect" && s.Source == "singbox_clash" {
			hasSB = true
		}
		if s.Kind == "dnat" && s.Confidence == "confirmed" && s.Source == "conntrack_nat" && s.Detail == "127.0.0.1:7891" {
			hasDNAT = true
		}
		if s.Kind == "outbound" && s.Value == "direct" && s.Source == "singbox_clash" {
			hasOut = true
		}
		if s.Kind == "destination" && s.Source == "singbox_clash" {
			hasDst = true
		}
	}
	if !hasSB || !hasDNAT || !hasOut || !hasDst {
		t.Fatalf("missing expected explanation steps: %+v", x.Steps)
	}
}
