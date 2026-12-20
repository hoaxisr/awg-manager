package connections

import (
	"context"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"testing"
	"time"
)

func TestAudit(t *testing.T) {
	s := NewService(emptyCatalog{}, noNDMS{}, nil)
	ctx := context.Background()
	now := time.Now()
	snap := &listSnapshot{fetchedAt: now.Add(-time.Second), conns: []Connection{{Dst: "1.1.1.1", DstPort: 443, RouteSource: "mark", evidence: &Evidence{ReplySrc: "127.0.0.1", ReplySP: 9090}}}}
	f := s.explainSnapshot(ctx, snap)[0]
	x := s.Explain(ctx, f.FlowID)
	if x.Steps[len(x.Steps)-1].Detail != "1.1.1.1:443" {
		t.Error(x)
	}
	snap.fetchedAt = now
	s.explainSnapshot(ctx, snap)
	if s.Explain(ctx, f.FlowID).Status != "snapshot" {
		t.Error("old")
	}
	snap.fetchedAt = now.Add(-time.Second)
	if s.Explain(ctx, s.explainSnapshot(ctx, snap)[0].FlowID).Status != "snapshot" {
		t.Error("late")
	}
	var b singbox.ClashConnection
	m := &b.Metadata
	m.Network = "udp"
	m.SourceIP = "192.168.1.2"
	m.SourcePort = "8976"
	m.DestinationPort = "443"
	m.Type = "TProxy"
	m.Host = "a.test"
	b.Chains = []string{"out"}
	r := routeSnapshot{stamp: now, clash: map[string][]singbox.ClashConnection{clashKey("udp", "192.168.1.2", "8976"): {b}}}
	for _, ip := range []string{"1.1.1.1", "8.8.8.8"} {
		c := Connection{Protocol: "udp", Src: "192.168.1.2", SrcPort: 8976, Dst: ip, DstPort: 443, RouteSource: "mark", evidence: &Evidence{}}
		r.records = append(r.records, c)
	}
	r.checkMatches()
	for i := range r.records {
		c := &r.records[i]
		r.annotate(c)
		if !c.Ambiguous || c.Domain != "" || c.Outbound != "" {
			t.Error(c)
		}
	}
	if ingress("tun/tproxy-tag") != "tun" || ingress("mixed/http-in") != "mixed" {
		t.Error("tag")
	}
}
func TestAuditMore(t *testing.T) {
	snap := listSnapshot{conns: []Connection{{Src: "192.168.1.1", ClientMAC: "02:11:22:33:44:55", BytesIn: 80}, {Src: "192.168.1.2", ClientMAC: "02:11:22:33:44:55", Counted: true, BytesIn: 10}}}
	snap.catalog()
	t.Log("second IP", snap.monitor(ListParams{ClientSearch: "192.168.1.2", IncludeClients: true}).Matches, "client bytes", snap.clients[0].BytesIn)
	m := &Monitor{}
	m.summarize(context.Background(), snap.conns, Presentation{View: "monitor"})
	if snap.monitor(ListParams{ClientSearch: "192.168.1.2"}).Matches != 1 || snap.clients[0].BytesIn != m.Scope.BytesIn {
		t.Error("catalog")
	}
	if destinationKey(&Connection{Domain: "ExAmPle.Org."}) != "dns:example.org" {
		t.Fatal("destination")
	}
}
func BenchmarkAuditEmpty(b *testing.B) {
	x := make([]Connection, 8192)
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if len(applyFilters(x, ListParams{Engine: "firc"})) != 0 {
			b.Fatal()
		}
	}
}
func TestAuditFilters(t *testing.T) {
	c := Connection{RouteClass: "direct", Interface: "eth3", Engine: "system"}
	_, summary := computeStats([]Connection{c})
	if len(summary) != 1 || exitKey(&c) != "@direct" {
		t.Fatal(summary)
	}
	for _, k := range []string{"@direct", "t:@direct"} {
		p := Presentation{View: "monitor", RouteKey: k}
		if p.Valid() != (k == "@direct") || len(applyFilters([]Connection{c}, ListParams{Protocol: "all", Tunnel: "all", Presentation: p})) != map[string]int{"@direct": 1}[k] {
			t.Fatal(k)
		}
	}
}
func TestScopedReset(t *testing.T) {
	withConntrack(t, "ipv4 2 tcp 6 90 ESTABLISHED src=10.1.1.1 dst=1.1.1.1 sport=1111 dport=443 packets=4 bytes=360 src=1.1.1.1 dst=10.1.1.1 sport=443 dport=1111 packets=2 bytes=320 [ASSURED] mark=0 zone=3 id=11 use=2")
	s := NewService(emptyCatalog{}, noNDMS{}, nil)
	v, e := s.List(context.Background(), ListParams{Monitor: true})
	if e != nil || len(v.Connections) != 1 {
		t.Fatal(v, e)
	}
	c := v.Connections[0]
	p := KillParams{Src: c.Src, Dst: c.Dst, SrcPort: c.SrcPort, DstPort: c.DstPort, Protocol: c.Protocol}
	if !s.CheckReset(c.FlowID, &p) || p.ID != 11 || p.Zone != 3 {
		t.Fatal(p)
	}
	p.SrcPort++
	if s.CheckReset(c.FlowID, &p) {
		t.Fatal("tuple substitution")
	}
	p.SrcPort--
	s.InvalidateSnapshot()
	if s.CheckReset(c.FlowID, &p) || s.Explain(context.Background(), c.FlowID).Status != "expired" {
		t.Fatal("stale")
	}
}
func TestNoSyntheticTarget(t *testing.T) {
	s := NewService(emptyCatalog{}, noNDMS{}, nil)
	s.SetProviders(Providers{Settings: func() (string, string, []string) { return "firc", "", nil }, Runtime: func(context.Context) Routing { return Routing{Active: "firc"} }})
	f := s.explainSnapshot(context.Background(), &listSnapshot{fetchedAt: time.Now(), conns: []Connection{{Dst: "10.10.10.1", evidence: &Evidence{}}}})[0]
	if !f.PoolRisk || s.RuleTarget(f.FlowID, "firc", "cidr", "10.10.10.1/32", nil) {
		t.Fatal(f)
	}
	if !portMatches("80,440-445", 443) || portMatches("440-442", 443) {
		t.Fatal("ports")
	}
}

func TestPoolRiskVsDNATRealIP(t *testing.T) {
	ctx := context.Background()
	emptyFirc := sampleFirc{fircpkg.EventsPage{Boot: "b"}}

	t.Run("known pool with confirmed non-pool DNAT realIp", func(t *testing.T) {
		s := NewService(emptyCatalog{}, noNDMS{}, nil)
		s.SetProviders(Providers{
			Firc:     emptyFirc,
			Pools:    func(context.Context) ([]string, error) { return []string{"198.18.0.0/15"}, nil },
			Settings: func() (string, string, []string) { return "firc", "", nil },
			Runtime:  func(context.Context) Routing { return Routing{Active: "firc"} },
		})
		f := s.explainSnapshot(ctx, &listSnapshot{
			fetchedAt: time.Now(),
			conns:     []Connection{{Protocol: "tcp", Src: "10.1.1.1", SrcPort: 12345, Dst: "198.18.0.5", DstPort: 443, evidence: &Evidence{ReplySrc: "192.0.2.1", ReplySP: 443}}},
		})[0]
		if s.why.latest.unknownPool || !s.why.latest.pool("198.18.0.5") {
			t.Fatalf("expected known pool 198.18.0.0/15, got unknownPool=%v pools=%v", s.why.latest.unknownPool, s.why.latest.pools)
		}
		if f.PoolRisk || f.RealIP != "192.0.2.1" {
			t.Fatalf("expected PoolRisk=false and RealIP=192.0.2.1, got %+v", f)
		}
		x := s.Explain(ctx, f.FlowID)
		var hasPool, hasDNAT, hasDst bool
		for _, step := range x.Steps {
			if step.Kind == "pool" && step.Value == "198.18.0.5" && step.Source == "configuration" && step.Confidence == "inferred" {
				hasPool = true
			}
			if step.Kind == "dnat" && step.Source == "conntrack_nat" && step.Confidence == "confirmed" {
				hasDNAT = true
			}
			if step.Kind == "destination" && step.Detail == "192.0.2.1:443" && step.Confidence == "confirmed" {
				hasDst = true
			}
		}
		if !hasPool || !hasDNAT || !hasDst {
			t.Fatalf("expected pool + dnat + confirmed destination steps, got %+v", x.Steps)
		}
		if s.RuleTarget(f.FlowID, "firc", "cidr", "198.18.0.5/32", nil) {
			t.Fatal("must reject pool dst")
		}
		if !s.RuleTarget(f.FlowID, "firc", "cidr", "192.0.2.1/32", nil) {
			t.Fatal("must allow confirmed non-pool realIp")
		}
	})

	t.Run("known pool without DNAT realIp", func(t *testing.T) {
		s := NewService(emptyCatalog{}, noNDMS{}, nil)
		s.SetProviders(Providers{
			Firc:     emptyFirc,
			Pools:    func(context.Context) ([]string, error) { return []string{"198.18.0.0/15"}, nil },
			Settings: func() (string, string, []string) { return "firc", "", nil },
			Runtime:  func(context.Context) Routing { return Routing{Active: "firc"} },
		})
		f := s.explainSnapshot(ctx, &listSnapshot{
			fetchedAt: time.Now(),
			conns:     []Connection{{Protocol: "tcp", Dst: "198.18.0.5", DstPort: 443, evidence: &Evidence{}}},
		})[0]
		if s.why.latest.unknownPool || !s.why.latest.pool("198.18.0.5") {
			t.Fatalf("expected known pool 198.18.0.0/15, got unknownPool=%v pools=%v", s.why.latest.unknownPool, s.why.latest.pools)
		}
		if f.RealIP != "" || !f.PoolRisk || s.RuleTarget(f.FlowID, "firc", "cidr", "198.18.0.5/32", nil) {
			t.Fatalf("expected RealIP=\"\", PoolRisk=true and RuleTarget rejected, got %+v", f)
		}
	})

	for _, tc := range []struct {
		name  string
		pools func(context.Context) ([]string, error)
	}{
		{"unknown pool error with DNAT realIp", func(context.Context) ([]string, error) { return nil, errors.New("boom") }},
		{"unknown pool nil with DNAT realIp", func(context.Context) ([]string, error) { return nil, nil }},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s := NewService(emptyCatalog{}, noNDMS{}, nil)
			called := false
			s.SetProviders(Providers{
				Firc: emptyFirc,
				Pools: func(ctx context.Context) ([]string, error) {
					called = true
					return tc.pools(ctx)
				},
				Settings: func() (string, string, []string) { return "firc", "", nil },
				Runtime:  func(context.Context) Routing { return Routing{Active: "firc"} },
			})
			f := s.explainSnapshot(ctx, &listSnapshot{
				fetchedAt: time.Now(),
				conns:     []Connection{{Protocol: "tcp", Dst: "198.18.0.5", DstPort: 443, evidence: &Evidence{ReplySrc: "192.0.2.1", ReplySP: 443}}},
			})[0]
			if !called || !s.why.latest.unknownPool {
				t.Fatalf("expected Pools called and unknownPool=true, got called=%v unknownPool=%v", called, s.why.latest.unknownPool)
			}
			if !f.PoolRisk {
				t.Fatalf("expected PoolRisk=true when pool is unknown, got %+v", f)
			}
			if s.RuleTarget(f.FlowID, "firc", "cidr", "198.18.0.5/32", nil) || s.RuleTarget(f.FlowID, "firc", "cidr", "192.0.2.1/32", nil) {
				t.Fatalf("must reject both dst and realIp when pool is unknown")
			}
		})
	}

	t.Run("DNAT replySrc inside FakeIP pool is not realIp", func(t *testing.T) {
		s := NewService(emptyCatalog{}, noNDMS{}, nil)
		s.SetProviders(Providers{
			Firc:     emptyFirc,
			Pools:    func(context.Context) ([]string, error) { return []string{"198.18.0.0/15"}, nil },
			Settings: func() (string, string, []string) { return "firc", "", nil },
			Runtime:  func(context.Context) Routing { return Routing{Active: "firc"} },
		})
		f := s.explainSnapshot(ctx, &listSnapshot{
			fetchedAt: time.Now(),
			conns:     []Connection{{Protocol: "tcp", Dst: "198.18.0.5", DstPort: 443, evidence: &Evidence{ReplySrc: "198.18.1.9", ReplySP: 443}}},
		})[0]
		if s.why.latest.unknownPool || !s.why.latest.pool("198.18.1.9") {
			t.Fatalf("expected known pool containing replySrc, got unknownPool=%v pools=%v", s.why.latest.unknownPool, s.why.latest.pools)
		}
		if f.RealIP != "" || !f.PoolRisk {
			t.Fatalf("expected pool replySrc rejected as realIp, got %+v", f)
		}
		if s.RuleTarget(f.FlowID, "firc", "cidr", "198.18.1.9/32", nil) || s.RuleTarget(f.FlowID, "firc", "cidr", "198.18.0.5/32", nil) {
			t.Fatal("must reject pool addresses")
		}
	})

	t.Run("redirect mode rejects FakeIP pool dst", func(t *testing.T) {
		s := NewService(emptyCatalog{}, noNDMS{}, nil)
		s.SetProviders(Providers{
			Settings: func() (string, string, []string) { return "singbox", "fakeip-tun", []string{"198.18.0.0/15"} },
			Runtime:  func(context.Context) Routing { return Routing{Active: "singbox"} },
		})
		f := s.explainSnapshot(ctx, &listSnapshot{
			fetchedAt: time.Now(),
			conns:     []Connection{{Protocol: "tcp", Dst: "198.18.0.5", DstPort: 443, RouteSource: "mark", evidence: &Evidence{ReplySrc: "127.0.0.1", ReplySP: 7891}}},
		})[0]
		if s.why.latest.unknownPool || !s.why.latest.pool("198.18.0.5") {
			t.Fatalf("expected known pool 198.18.0.0/15, got unknownPool=%v pools=%v", s.why.latest.unknownPool, s.why.latest.pools)
		}
		if f.Mode != "redirect" || f.RealIP != "" || !f.PoolRisk {
			t.Fatalf("expected redirect mode with empty RealIP and PoolRisk=true, got %+v", f)
		}
		if s.RuleTarget(f.FlowID, "singbox", "cidr", "198.18.0.5/32", nil) {
			t.Fatal("redirect mode must reject pool dst")
		}
	})
}

func TestMissingGenerationKeepsResetClosed(t *testing.T) {
	ctx := context.Background()
	cases := []struct {
		name string
		line string
	}{
		{"missing id", "ipv4 2 tcp 6 90 ESTABLISHED src=10.1.1.1 dst=1.1.1.1 sport=1111 dport=443 packets=4 bytes=360 src=1.1.1.1 dst=10.1.1.1 sport=443 dport=1111 packets=2 bytes=320 [ASSURED] mark=0 zone=3 use=2"},
		{"zero id", "ipv4 2 tcp 6 90 ESTABLISHED src=10.1.1.1 dst=1.1.1.1 sport=1111 dport=443 packets=4 bytes=360 src=1.1.1.1 dst=10.1.1.1 sport=443 dport=1111 packets=2 bytes=320 [ASSURED] mark=0 zone=3 id=0 use=2"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			withConntrack(t, tc.line)
			s := NewService(emptyCatalog{}, noNDMS{}, nil)
			v, err := s.List(ctx, ListParams{Monitor: true})
			if err != nil || len(v.Connections) != 1 {
				t.Fatal(v, err)
			}
			c := v.Connections[0]
			if c.Generation != "" {
				t.Fatalf("expected empty Generation, got %q", c.Generation)
			}
			p := KillParams{Src: c.Src, Dst: c.Dst, SrcPort: c.SrcPort, DstPort: c.DstPort, Protocol: c.Protocol}
			if s.CheckReset(c.FlowID, &p) {
				t.Fatal("expected CheckReset to stay closed")
			}
		})
	}

	t.Run("changed id after snapshot", func(t *testing.T) {
		withConntrack(t, "ipv4 2 tcp 6 90 ESTABLISHED src=10.1.1.1 dst=1.1.1.1 sport=1111 dport=443 packets=4 bytes=360 src=1.1.1.1 dst=10.1.1.1 sport=443 dport=1111 packets=2 bytes=320 [ASSURED] mark=0 zone=3 id=11 use=2")
		s := NewService(emptyCatalog{}, noNDMS{}, nil)
		v, err := s.List(ctx, ListParams{Monitor: true})
		if err != nil || len(v.Connections) != 1 {
			t.Fatal(v, err)
		}
		c := v.Connections[0]
		if c.Generation != "3:11" {
			t.Fatalf("unexpected Generation %q", c.Generation)
		}
		// Same 5-tuple reused with a new conntrack id.
		withConntrack(t, "ipv4 2 tcp 6 90 ESTABLISHED src=10.1.1.1 dst=1.1.1.1 sport=1111 dport=443 packets=4 bytes=360 src=1.1.1.1 dst=10.1.1.1 sport=443 dport=1111 packets=2 bytes=320 [ASSURED] mark=0 zone=3 id=12 use=2")
		p := KillParams{Src: c.Src, Dst: c.Dst, SrcPort: c.SrcPort, DstPort: c.DstPort, Protocol: c.Protocol}
		if s.CheckReset(c.FlowID, &p) {
			t.Fatal("expected CheckReset to reject reused 5-tuple")
		}
	})
}
func TestEmptySelectionAndCounters(t *testing.T) {
	v, _ := parseConntrackLine("ipv4 2 tcp 6 90 ESTABLISHED src=10.1.1.1 dst=1.1.1.1 sport=1111 dport=443 bytes=oops src=1.1.1.1 dst=10.1.1.1 sport=443 dport=1111 bytes=5")
	if v.Counted {
		t.Fatal(v)
	}
	m := &Monitor{}
	if err := m.summarizeIndex(context.Background(), []Connection{{Counted: true}}, []int{}, Presentation{View: "monitor"}); err != nil || m.Scope.Count != 0 {
		t.Fatal(m)
	}
	list := make([]Bucket, 12)
	list[11] = Bucket{Key: "selected", Label: "lost"}
	if selectedBuckets(list, "selected")[10].Label != "lost" {
		t.Fatal("selection")
	}
}

type brokenDNS struct{ sampleFirc }

func (b brokenDNS) Events(context.Context, int64) (fircpkg.EventsPage, error) {
	return fircpkg.EventsPage{}, context.DeadlineExceeded
}

func TestJournalRecovers(t *testing.T) {
	good := sampleFirc{fircpkg.EventsPage{Boot: "one", Next: 1, Events: []fircpkg.Event{dnsEvent()}}}
	ctx := context.Background()
	j := dnsJournal{}
	if len(j.read(ctx, good)) != 1 {
		t.Fatal("first")
	}
	j.last = time.Time{}
	if j.read(ctx, brokenDNS{}) != nil || !j.partial || j.read(ctx, good) != nil {
		t.Fatal("stale")
	}
	j.last = time.Time{}
	if len(j.read(ctx, good)) != 1 || j.partial {
		t.Fatal("transient read failure persisted")
	}
	j.lostUntil = time.Now().Add(time.Hour)
	j.last = time.Time{}
	j.read(ctx, good)
	if !j.partial {
		t.Fatal("gap hidden")
	}
	j.lostUntil = time.Now().Add(-time.Second)
	j.last = time.Time{}
	j.read(ctx, good)
	if j.partial {
		t.Fatal("gap persisted")
	}
}
func TestTwoTabsAndCanceledWaiter(t *testing.T) {
	s := NewService(emptyCatalog{}, noNDMS{}, nil)
	s.SetProviders(Providers{Runtime: func(ctx context.Context) Routing {
		if ctx.Err() != nil {
			t.Fatal("shared work inherited caller cancellation")
		}
		return Routing{Active: "singbox"}
	}})
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	old := &listSnapshot{fetchedAt: time.Now().Add(-3 * time.Second), conns: []Connection{{Dst: "1.1.1.1", evidence: &Evidence{}}, {Dst: "8.8.8.8", evidence: &Evidence{}}}}
	var ref *routeSnapshot
	first := s.resolveSnapshot(ctx, old, &ref)[1]
	ref.delivered = map[string]bool{first.FlowID: true}
	id := first.FlowID
	if !s.RuleTarget(id, "singbox", "cidr", "8.8.8.8/32", nil) || s.RuleTarget(id, "singbox", "cidr", "8.8.0.0/16", nil) || s.RuleTarget(id, "firc", "cidr", "8.8.8.8/32", nil) {
		t.Fatal("target")
	}
	s.explainSnapshot(context.Background(), &listSnapshot{fetchedAt: time.Now()})
	if s.Explain(ctx, id).Status != "snapshot" || s.RuleTarget(id, "singbox", "cidr", "8.8.8.8/32", nil) {
		t.Fatal("historical view must be read only")
	}
}

func BenchmarkPresentation(b *testing.B) {
	for _, n := range []int{1000, 8192, 8193, 20000} {
		for _, view := range []string{"monitor", "analytics"} {
			for _, rare := range []bool{false, true} {
				b.Run(fmt.Sprintf("%d/%s/empty=%v", n, view, rare), func(b *testing.B) {
					s := NewService(emptyCatalog{}, noNDMS{}, nil)
					snap := &listSnapshot{fetchedAt: time.Now(), conns: make([]Connection, n)}
					for i := range snap.conns {
						snap.conns[i] = Connection{Protocol: "tcp", Src: "10.1.1.1", SrcPort: i + 1000, Dst: "1.1.1.1", DstPort: 443, Counted: true, evidence: &Evidence{}}
					}
					snap.catalog()
					s.snapshots.val = snap
					s.snapshots.at = time.Now()
					s.snapshots.ttl = time.Hour
					p := ListParams{Monitor: true, Limit: 200, Presentation: Presentation{View: view}}
					if rare {
						p.Engine = "firc"
					}
					if view == "analytics" {
						p.Dimension = "route"
						p.Metric = "count"
						p.Limit = 1
					}
					if _, err := s.List(context.Background(), p); err != nil {
						b.Fatal(err)
					}
					b.ResetTimer()
					for i := 0; i < b.N; i++ {
						if _, err := s.List(context.Background(), p); err != nil {
							b.Fatal(err)
						}
					}
				})
			}
		}
	}
}
