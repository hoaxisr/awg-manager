package connections

import (
	"context"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"net/netip"
	"strings"
	"testing"
	"time"
)

type sampleFirc struct{ fircpkg.EventsPage }

func (f sampleFirc) Events(ctx context.Context, since int64) (fircpkg.EventsPage, error) {
	if since != 0 {
		return fircpkg.EventsPage{Boot: f.Boot}, nil
	}
	return f.EventsPage, nil
}
func (f sampleFirc) Groups(context.Context) ([]fircpkg.GroupBrief, error) {
	return []fircpkg.GroupBrief{{ID: "g", Name: "Example", Mark: 0x40010000}}, nil
}
func (f sampleFirc) GroupsWithRules(context.Context) ([]fircpkg.GroupDetail, error) {
	return []fircpkg.GroupDetail{{ID: "g", Rules: []fircpkg.GroupRule{{Rule: "example.org", Type: "domain"}}}}, nil
}
func dnsEvent() fircpkg.Event {
	e := fircpkg.Event{Kind: "dns", Seq: 1, At: time.Now().Unix() - 10, Decision: "issued", RCode: "NOERROR", QType: "A", Fake: "198.18.0.5", Client: "10.1.1.1", Name: "example.org", Reals: []string{"192.0.2.3", "192.0.2.1"}}
	e.Group = &struct {
		ID   string `json:"id"`
		Name string `json:"name"`
	}{"g", "Example"}
	return e
}
func TestRouteTimeline(t *testing.T) {
	raw := "ipv4 2 tcp 6 90 ESTABLISHED src=10.1.1.1 dst=198.18.0.5 sport=1111 dport=443 packets=4 bytes=360 src=192.0.2.1 dst=172.16.0.2 sport=8443 dport=3311 packets=2 bytes=320 [ASSURED] mark=1073807361 nmark=5 ifw=999 ifl=2 zone=3 id=11 use=2"
	withConntrack(t, raw)
	svc := NewService(emptyCatalog{}, noNDMS{}, nil)
	f := sampleFirc{fircpkg.EventsPage{Boot: "b", Next: 2, Events: []fircpkg.Event{dnsEvent()}}}
	svc.SetProviders(Providers{Firc: f, Pools: func(context.Context) ([]string, error) { return []string{"198.18.0.0/15"}, nil }, Settings: func() (string, string, []string) { return "firc", "", nil }})
	ctx := context.Background()
	v, err := svc.List(ctx, ListParams{Monitor: true, OnlyFake: true, Engine: "firc", GroupID: "g"})
	if err != nil || len(v.Connections) != 1 {
		t.Fatal(v, err)
	}
	c := v.Connections[0]
	x := svc.Explain(ctx, c.FlowID)
	if c.Domain != "example.org" || c.RealIP != "192.0.2.1" || x.Technical.NMark != 5 || x.Technical.ReplyDP != 3311 || x.Technical.Zone != "3" || x.Technical.ID != "11" || x.Steps[len(x.Steps)-1].Detail != "192.0.2.1:8443" {
		t.Fatal(x)
	}
	var kinds []string
	for _, s := range x.Steps {
		kinds = append(kinds, s.Kind)
	}
	if !strings.Contains(strings.Join(kinds, " "), "dns firc candidate fake dnat") {
		t.Fatal(kinds)
	}
	if svc.Explain(ctx, c.FlowID+"1").Status != "expired" {
		t.Fatal("foreign ID")
	}
	plain, _ := svc.List(ctx, ListParams{})
	if plain.Connections[0].Domain != "" || plain.Connections[0].FlowID != "" {
		t.Fatal("mutated shared snapshot")
	}
}
func TestDNSAttribution(t *testing.T) {
	e := dnsEvent()
	c := Connection{Src: e.Client, Dst: e.Fake, GroupID: "g", RealIP: e.Reals[1]}
	stamp := time.Now()
	newSnap := func() routeSnapshot {
		return routeSnapshot{
			firc:   true,
			stamp:  stamp,
			pools:  []netip.Prefix{netip.MustParsePrefix("198.18.0.0/15")},
			events: map[string][]fircpkg.Event{c.Dst: {e}},
		}
	}
	for _, k := range []string{"other client", "real mismatch", "wrong group", "later DNS", "reassigned", "wrong engine", "custom pool"} {
		t.Run(k, func(t *testing.T) {
			v := newSnap()
			a := c
			switch k {
			case "other client":
				a.Src = "1.2.3.4"
			case "real mismatch":
				a.RealIP = "192.0.2.8"
			case "wrong group":
				a.GroupID = "q"
			case "later DNS":
				a.Observed = 60
			case "reassigned":
				z := e
				z.Name = "other.example"
				v.events = map[string][]fircpkg.Event{a.Dst: {e, z}}
			case "wrong engine":
				v.firc = false
			case "custom pool":
				v.pools = nil
			}
			if v.dns(&a) != nil {
				t.Fatal(k)
			}
		})
	}
	var j dnsJournal
	j.read(context.Background(), sampleFirc{fircpkg.EventsPage{Boot: "one", Events: []fircpkg.Event{e}, Next: 1}})
	j.last = time.Time{}
	if len(j.read(context.Background(), sampleFirc{fircpkg.EventsPage{Boot: "two", Dropped: 1}})) != 0 || !j.partial {
		t.Fatal("restart")
	}
}
func TestClashAttribution(t *testing.T) {
	for _, kind := range []string{"TProxy", "Redirect", "Tun", "HTTP", "Socks5", "Mixed"} {
		var b singbox.ClashConnection
		m := &b.Metadata
		m.Network = "tcp"
		m.Type = kind
		m.SourceIP = "192.168.1.2"
		m.SourcePort = "8976"
		m.DestinationIP = "192.0.2.4"
		m.DestinationPort = "443"
		m.Host = "example.org"
		b.Chains = []string{"Exit", "Selector"}
		c := Connection{Src: m.SourceIP, SrcPort: 8976, Dst: m.DestinationIP, DstPort: 443, Protocol: "tcp", RouteClass: "local", evidence: &Evidence{}}
		k := clashKey("tcp", c.Src, "8976")
		r := &routeSnapshot{stamp: time.Now(), mode: "fakeip-tun", clash: map[string][]singbox.ClashConnection{k: {b}}, pools: []netip.Prefix{netip.MustParsePrefix("198.18.0.0/15")}}
		if kind == "Tun" {
			c.Dst = "198.18.0.3"
		}
		r.annotate(&c)
		if c.Engine != "singbox" || c.Domain != "example.org" || kind == "Tun" && c.FakeIP == "" {
			t.Fatal(kind, c)
		}
		r.clash[k] = append(r.clash[k], b)
		if r.match(&c) != nil {
			t.Fatal("ambiguous")
		}
	}
}
func BenchmarkRouteSnapshot(b *testing.B) {
	for _, size := range []int{200, 3000, 10000} {
		b.Run(fmt.Sprint(size), func(b *testing.B) {
			svc := NewService(emptyCatalog{}, noNDMS{}, nil)
			snap := &listSnapshot{conns: make([]Connection, size)}
			for i := range snap.conns {
				snap.conns[i] = Connection{Src: "192.168.1.1", Dst: "192.0.2.10", Protocol: "tcp", SrcPort: 1000 + i, DstPort: 443, evidence: &Evidence{}}
			}
			b.ResetTimer()
			for i := 0; i < b.N; i++ {
				snap.fetchedAt = time.Now()
				svc.explainSnapshot(context.Background(), snap)
			}
		})
	}
}
func TestOwnedTunMasquerade(t *testing.T) {
	for _, mode := range []string{"fakeip-tun", "policy-tun"} {
		c := Connection{Protocol: "tcp", Src: "10.10.0.42", SrcPort: 44231, Dst: "192.0.2.4", DstPort: 443, Interface: "opkgtun0", Mode: mode, RouteSource: "singbox_tun", RouteClass: "singbox", evidence: &Evidence{ReplyDst: "172.18.0.1", ReplyDP: 52111}}
		var b singbox.ClashConnection
		m := &b.Metadata
		m.Network = "tcp"
		m.Type = "tun/tun-in"
		m.SourceIP = "172.18.0.1"
		m.SourcePort = "52111"
		m.DestinationIP = c.Dst
		m.DestinationPort = "443"
		m.Host = "example.org"
		b.Chains = []string{"direct"}
		if mode == "fakeip-tun" {
			c.Dst = "198.18.0.3"
			c.Mode = "fakeip"
			m.DestinationIP = ""
		}
		k := clashKey("tcp", "172.18.0.1", "52111")
		r := routeSnapshot{mode: mode, stamp: time.Now(), pools: []netip.Prefix{netip.MustParsePrefix("198.18.0.0/15")}, clash: map[string][]singbox.ClashConnection{k: {b}}}
		r.annotate(&c)
		if c.Engine != "singbox" || c.Domain != "example.org" || mode == "fakeip-tun" && c.FakeIP != c.Dst {
			t.Fatal(mode, c)
		}
		c.RouteSource = "ifw"
		if r.match(&c) != nil {
			t.Fatal("joined a foreign interface")
		}
		c.RouteSource = "singbox_tun"
		c.evidence.ReplyDP++
		if r.match(&c) != nil {
			t.Fatal("joined a foreign port")
		}
	}
}

type switchableFirc struct {
	page fircpkg.EventsPage
}

func (f *switchableFirc) Events(context.Context, int64) (fircpkg.EventsPage, error) {
	return f.page, nil
}
func (f *switchableFirc) Groups(context.Context) ([]fircpkg.GroupBrief, error) {
	return []fircpkg.GroupBrief{{ID: "g", Name: "Example", Mark: 0x40010000}}, nil
}
func (f *switchableFirc) GroupsWithRules(context.Context) ([]fircpkg.GroupDetail, error) {
	return nil, nil
}

func TestLateReadDNSIssued(t *testing.T) {
	ctx := context.Background()
	now := time.Now().Unix()

	t.Run("late-read issued before flow start matches", func(t *testing.T) {
		t0 := time.Unix(now-3, 0)
		t1 := t0.Add(3 * time.Second)
		src := &switchableFirc{page: fircpkg.EventsPage{Boot: "b", Next: 1}}
		svc := NewService(emptyCatalog{}, noNDMS{}, nil)
		svc.SetProviders(Providers{
			Firc:     src,
			Pools:    func(context.Context) ([]string, error) { return []string{"198.18.0.0/15"}, nil },
			Settings: func() (string, string, []string) { return "firc", "", nil },
		})

		base := Connection{Protocol: "tcp", Src: "10.1.1.1", Dst: "198.18.0.5", SrcPort: 1111, DstPort: 443, evidence: &Evidence{Mark: 0x40010001}}
		snap1 := &listSnapshot{fetchedAt: t0, conns: []Connection{base}}
		c1 := svc.resolveSnapshot(ctx, snap1, nil)[0]
		if c1.Domain != "" || c1.FakeIP != "" {
			t.Fatalf("unexpected match before DNS arrived: %+v", c1)
		}

		// Event issued before flow start (e.At = first - 1), delivered on a later poll with Seq > prev since.
		ev := dnsEvent()
		ev.Seq = 2
		ev.At = t0.Unix() - 1
		src.page = fircpkg.EventsPage{Boot: "b", Next: 3, Events: []fircpkg.Event{ev}}

		// Throttle remains active before 3s elapse.
		snapThrottled := &listSnapshot{fetchedAt: t1, conns: []Connection{func() Connection { c := base; c.Observed = 3; return c }()}}
		if c := svc.resolveSnapshot(ctx, snapThrottled, nil)[0]; c.Domain != "" {
			t.Fatalf("expected poll throttle to hold before 3s: %+v", c)
		}

		// After poll throttle expires, late-read event matches the already-observed flow.
		svc.why.journal.last = time.Time{}
		snap2 := &listSnapshot{fetchedAt: t1.Add(time.Millisecond), conns: []Connection{func() Connection { c := base; c.Observed = 3; return c }()}}
		c2 := svc.resolveSnapshot(ctx, snap2, nil)[0]
		if c2.Domain != "example.org" || c2.FakeIP != "198.18.0.5" || c2.Mode != "fakeip" {
			t.Fatalf("expected late-read DNS match, got %+v", c2)
		}
		x := svc.Explain(ctx, c2.FlowID)
		foundDNS := false
		for _, step := range x.Steps {
			if step.Kind == "dns" {
				foundDNS = true
			}
		}
		if !foundDNS {
			t.Fatalf("expected dns step in explanation, got %+v", x.Steps)
		}
	})

	t.Run("new issued event 3s after flow start is rejected", func(t *testing.T) {
		first := now - 4
		t1 := time.Unix(first+4, 0)
		ev := dnsEvent()
		ev.At = first + 3
		c := Connection{Protocol: "tcp", Src: ev.Client, Dst: ev.Fake, GroupID: "g", RealIP: ev.Reals[1], Observed: 4, evidence: &Evidence{Mark: 0x40010001}}
		r := routeSnapshot{
			firc:   true,
			stamp:  t1,
			pools:  []netip.Prefix{netip.MustParsePrefix("198.18.0.0/15")},
			events: map[string][]fircpkg.Event{c.Dst: {ev}},
		}
		if r.dns(&c) != nil {
			t.Fatalf("expected future DNS event to be rejected")
		}
		r.annotate(&c)
		if c.Domain != "" || c.FakeIP != "" {
			t.Fatalf("expected no DNS attribution for future event, got %+v", c)
		}

		// Sanity check: the exact same fixture at the strict +1 boundary (first + 1) matches.
		ev.At = first + 1
		r.events = map[string][]fircpkg.Event{c.Dst: {ev}}
		if r.dns(&c) == nil {
			t.Fatalf("expected boundary DNS event (first+1) to match")
		}
	})
}

func TestSingboxUnknownExitDetails(t *testing.T) {
	cases := []struct {
		name       string
		engine     string
		proto      string
		clash      string
		ambiguous  bool
		wantDetail string
	}{
		{"udp unmatched", "singbox", "udp", "available", false, "udp_unmatched"},
		{"clash unavailable", "singbox", "udp", "unavailable", false, "clash_unavailable"},
		{"clash ambiguous", "singbox", "udp", "available", true, "clash_ambiguous"},
		{"tcp clash missing", "singbox", "tcp", "available", false, "clash_missing"},
		{"non-singbox empty detail", "system", "udp", "available", false, ""},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			c := Connection{
				FlowID:      "test-flow",
				Engine:      tc.engine,
				Protocol:    tc.proto,
				Src:         "192.168.1.10",
				SrcPort:     40000,
				Dst:         "192.0.2.9",
				DstPort:     443,
				RouteClass:  "singbox",
				RouteSource: "mark",
				Ambiguous:   tc.ambiguous,
				evidence:    &Evidence{},
			}
			c.ExitType = classifyExit(c)
			c.ExitKey = exitKey(&c)
			if tc.engine == "singbox" {
				if c.Outbound != "" || c.RuleKey != "" || c.Domain != "" || c.ExitType != "unknown" || c.ExitKey != "@sb-unknown" {
					t.Fatalf("unexpected guessed fields: %+v", c)
				}
			}
			r := routeSnapshot{stamp: time.Now(), routing: Routing{Active: "singbox", Clash: tc.clash}}
			x := r.explanation(context.Background(), c, nil)
			var got *Step
			for i := range x.Steps {
				if x.Steps[i].Kind == "unknownExit" {
					got = &x.Steps[i]
					break
				}
			}
			if got == nil {
				t.Fatalf("expected unknownExit step, got %+v", x.Steps)
			}
			if got.Detail != tc.wantDetail {
				t.Fatalf("unknownExit detail = %q, want %q", got.Detail, tc.wantDetail)
			}
		})
	}

	t.Run("matched udp without chains is clash_missing", func(t *testing.T) {
		var b singbox.ClashConnection
		b.Rule = "Final"
		b.Metadata.Network = "udp"
		b.Metadata.Type = "TProxy"
		b.Metadata.SourceIP = "192.168.1.10"
		b.Metadata.SourcePort = "40000"
		b.Metadata.DestinationIP = "192.0.2.9"
		b.Metadata.DestinationPort = "443"
		c := Connection{
			FlowID:      "test-flow-empty-chains",
			Engine:      "singbox",
			Protocol:    "udp",
			Src:         b.Metadata.SourceIP,
			SrcPort:     40000,
			Dst:         b.Metadata.DestinationIP,
			DstPort:     443,
			RouteClass:  "singbox",
			RouteSource: "mark",
			evidence:    &Evidence{},
		}
		k := clashKey("udp", c.Src, "40000")
		r := routeSnapshot{
			stamp:   time.Now(),
			routing: Routing{Active: "singbox", Clash: "available"},
			clash:   map[string][]singbox.ClashConnection{k: {b}},
		}
		x := r.explanation(context.Background(), c, nil)
		var hasRule bool
		var gotUnknown *Step
		for i := range x.Steps {
			if x.Steps[i].Kind == "rule" && x.Steps[i].Value == "Final" {
				hasRule = true
			}
			if x.Steps[i].Kind == "unknownExit" {
				gotUnknown = &x.Steps[i]
			}
		}
		if !hasRule {
			t.Fatalf("expected rule step for Final, got %+v", x.Steps)
		}
		if gotUnknown == nil || gotUnknown.Detail != "clash_missing" {
			t.Fatalf("expected unknownExit clash_missing, got %+v (steps=%+v)", gotUnknown, x.Steps)
		}
	})
}

type countingFirc struct {
	page     fircpkg.EventsPage
	err      error
	calls    int
	onEvents func()
}

func (f *countingFirc) Events(context.Context, int64) (fircpkg.EventsPage, error) {
	f.calls++
	if f.onEvents != nil {
		f.onEvents()
	}
	if f.err != nil {
		return fircpkg.EventsPage{}, f.err
	}
	return f.page, nil
}
func (f *countingFirc) Groups(context.Context) ([]fircpkg.GroupBrief, error) {
	return []fircpkg.GroupBrief{{ID: "g", Name: "Example", Mark: 0x40010000}}, nil
}
func (f *countingFirc) GroupsWithRules(context.Context) ([]fircpkg.GroupDetail, error) {
	return nil, nil
}

func TestExplainLateReadDNSReadOnly(t *testing.T) {
	ctx := context.Background()
	newFixture := func() (*Service, *countingFirc, Connection, int64) {
		now := time.Now().Unix()
		first := now - 4
		src := &countingFirc{page: fircpkg.EventsPage{Boot: "b", Next: 1}}
		svc := NewService(emptyCatalog{}, noNDMS{}, nil)
		svc.SetProviders(Providers{
			Firc:     src,
			Pools:    func(context.Context) ([]string, error) { return []string{"198.18.0.0/15"}, nil },
			Settings: func() (string, string, []string) { return "firc", "", nil },
			Runtime:  func(context.Context) Routing { return Routing{Active: "firc"} },
		})
		snap := &listSnapshot{
			fetchedAt: time.Unix(now, 0),
			conns: []Connection{{
				Protocol: "tcp",
				Src:      "10.1.1.1",
				Dst:      "198.18.0.5",
				SrcPort:  1111,
				DstPort:  443,
				Observed: 4,
				evidence: &Evidence{Mark: 0x40010001},
			}},
		}
		c := svc.resolveSnapshot(ctx, snap, nil)[0]
		if c.Generation != "" || c.Domain != "" || c.FakeIP != "" || !c.PoolRisk || c.GroupID != "g" {
			t.Fatalf("unexpected initial fixture record: %+v", c)
		}
		return svc, src, c, first
	}
	stepOf := func(x Explanation, kind string) *Step {
		for i := range x.Steps {
			if x.Steps[i].Kind == kind {
				return &x.Steps[i]
			}
		}
		return nil
	}

	t.Run("late-read DNS overlays explanation read-only and respects throttle", func(t *testing.T) {
		svc, src, c, first := newFixture()
		x0 := svc.Explain(ctx, c.FlowID)
		if stepOf(x0, "pool") == nil || stepOf(x0, "dns") != nil {
			t.Fatalf("expected pool and no dns initially, got %+v", x0.Steps)
		}

		ev := dnsEvent()
		ev.Seq = 2
		ev.At = first - 1
		src.page = fircpkg.EventsPage{Boot: "b", Next: 3, Events: []fircpkg.Event{ev}}
		svc.why.journal.last = time.Time{}
		src.calls = 0

		x1 := svc.Explain(ctx, c.FlowID)
		if src.calls != 1 {
			t.Fatalf("expected 1 journal read, got %d", src.calls)
		}
		if s := stepOf(x1, "dns"); s == nil || s.Value != "example.org" {
			t.Fatalf("expected dns step for example.org, got %+v", x1.Steps)
		}
		if s := stepOf(x1, "fake"); s == nil || s.Value != "198.18.0.5" {
			t.Fatalf("expected fake step for 198.18.0.5, got %+v", x1.Steps)
		}
		if stepOf(x1, "pool") != nil {
			t.Fatalf("did not expect pool step after fakeip overlay, got %+v", x1.Steps)
		}
		if s := stepOf(x1, "destination"); s == nil || s.Value != "example.org" {
			t.Fatalf("expected destination step with domain example.org, got %+v", x1.Steps)
		}

		// Snapshot record must remain untouched and RuleTarget must stay closed.
		stored := svc.why.latest.records[0]
		if stored.Domain != "" || stored.FakeIP != "" || !stored.PoolRisk {
			t.Fatalf("Explain mutated latest snapshot record: %+v", stored)
		}
		if svc.RuleTarget(c.FlowID, "firc", "domain", "example.org", nil) ||
			svc.RuleTarget(c.FlowID, "firc", "suffix", "example.org", nil) ||
			svc.RuleTarget(c.FlowID, "firc", "cidr", "198.18.0.5/32", nil) {
			t.Fatal("RuleTarget must reject late-read DNS domain/suffix and pool IP")
		}

		// Second call inside 3s throttle must not poll Firc.Events again.
		src.calls = 0
		x2 := svc.Explain(ctx, c.FlowID)
		if src.calls != 0 || stepOf(x2, "dns") == nil {
			t.Fatalf("expected throttled read with cached dns overlay, calls=%d steps=%+v", src.calls, x2.Steps)
		}
	})

	t.Run("strict +1 check rejects event issued after flow start", func(t *testing.T) {
		svc, src, c, first := newFixture()
		ev := dnsEvent()
		ev.Seq = 2
		ev.At = first + 3
		src.page = fircpkg.EventsPage{Boot: "b", Next: 3, Events: []fircpkg.Event{ev}}
		svc.why.journal.last = time.Time{}

		x := svc.Explain(ctx, c.FlowID)
		if stepOf(x, "dns") != nil || stepOf(x, "pool") == nil {
			t.Fatalf("expected future DNS event rejected, got %+v", x.Steps)
		}
	})

	t.Run("boot change rejects overlay and marks incomplete even on repeat Explain", func(t *testing.T) {
		svc, src, c, first := newFixture()
		ev := dnsEvent()
		ev.Seq = 2
		ev.At = first - 1
		src.page = fircpkg.EventsPage{Boot: "other", Next: 3, Events: []fircpkg.Event{ev}}
		svc.why.journal.last = time.Time{}

		x1 := svc.Explain(ctx, c.FlowID)
		if !x1.Incomplete || stepOf(x1, "dns") != nil || stepOf(x1, "pool") == nil {
			t.Fatalf("expected incomplete without dns on first boot change, got %+v", x1)
		}
		// Even after journal.boot becomes "other", a repeat Explain on the original
		// snapshot (r.dnsBoot == "b") must still reject events from "other".
		svc.why.journal.last = time.Time{}
		src.calls = 0
		x2 := svc.Explain(ctx, c.FlowID)
		if src.calls != 0 || !x2.Incomplete || stepOf(x2, "dns") != nil || stepOf(x2, "pool") == nil {
			t.Fatalf("expected repeat Explain after restart to reject new boot without reading journal, calls=%d x=%+v", src.calls, x2)
		}
	})

	t.Run("flow with generation skips late Explain journal read", func(t *testing.T) {
		now := time.Now().Unix()
		first := now - 4
		src := &countingFirc{page: fircpkg.EventsPage{Boot: "b", Next: 1}}
		svc := NewService(emptyCatalog{}, noNDMS{}, nil)
		svc.SetProviders(Providers{
			Firc:     src,
			Pools:    func(context.Context) ([]string, error) { return []string{"198.18.0.0/15"}, nil },
			Settings: func() (string, string, []string) { return "firc", "", nil },
			Runtime:  func(context.Context) Routing { return Routing{Active: "firc"} },
		})
		snap := &listSnapshot{
			fetchedAt: time.Unix(now, 0),
			conns: []Connection{{
				Protocol: "tcp",
				Src:      "10.1.1.1",
				Dst:      "198.18.0.5",
				SrcPort:  1111,
				DstPort:  443,
				Observed: 4,
				evidence: &Evidence{Mark: 0x40010001, Zone: "0", ID: "42"},
			}},
		}
		c := svc.resolveSnapshot(ctx, snap, nil)[0]
		if c.Generation == "" {
			t.Fatalf("expected non-empty generation, got %+v", c)
		}
		ev := dnsEvent()
		ev.Seq = 2
		ev.At = first - 1
		src.page = fircpkg.EventsPage{Boot: "b", Next: 3, Events: []fircpkg.Event{ev}}
		svc.why.journal.last = time.Time{}
		src.calls = 0

		x := svc.Explain(ctx, c.FlowID)
		if src.calls != 0 || stepOf(x, "dns") != nil || stepOf(x, "pool") == nil {
			t.Fatalf("flow with generation must not poll journal in Explain, calls=%d x=%+v", src.calls, x)
		}
	})

	t.Run("snapshot invalidated during journal read returns expired", func(t *testing.T) {
		svc, src, c, first := newFixture()
		ev := dnsEvent()
		ev.Seq = 2
		ev.At = first - 1
		src.page = fircpkg.EventsPage{Boot: "b", Next: 3, Events: []fircpkg.Event{ev}}
		src.onEvents = func() {
			svc.InvalidateSnapshot()
		}
		svc.why.journal.last = time.Time{}
		src.calls = 0

		x := svc.Explain(ctx, c.FlowID)
		if src.calls != 1 || x.Status != "expired" || stepOf(x, "dns") != nil {
			t.Fatalf("expected expired when invalidated during read, calls=%d x=%+v", src.calls, x)
		}
	})

	t.Run("gap rejects overlay and marks incomplete", func(t *testing.T) {
		svc, src, c, first := newFixture()
		ev := dnsEvent()
		ev.Seq = 2
		ev.At = first - 1
		src.page = fircpkg.EventsPage{Boot: "b", Dropped: 1, Next: 3, Events: []fircpkg.Event{ev}}
		svc.why.journal.last = time.Time{}

		x := svc.Explain(ctx, c.FlowID)
		if !x.Incomplete || stepOf(x, "dns") != nil || stepOf(x, "pool") == nil {
			t.Fatalf("expected incomplete without dns on gap, got %+v", x)
		}
	})

	t.Run("read failure rejects overlay and marks incomplete", func(t *testing.T) {
		svc, src, c, _ := newFixture()
		src.err = errors.New("read failed")
		svc.why.journal.last = time.Time{}

		x := svc.Explain(ctx, c.FlowID)
		if !x.Incomplete || stepOf(x, "dns") != nil || stepOf(x, "pool") == nil {
			t.Fatalf("expected incomplete without dns on read error, got %+v", x)
		}
	})

	t.Run("archived snapshot makes zero journal reads", func(t *testing.T) {
		svc, src, c, first := newFixture()
		ev := dnsEvent()
		ev.Seq = 2
		ev.At = first - 1
		src.page = fircpkg.EventsPage{Boot: "b", Next: 3, Events: []fircpkg.Event{ev}}
		// Advance latest snapshot so original flow moves into w.history.
		svc.resolveSnapshot(ctx, &listSnapshot{fetchedAt: time.Now().Add(time.Second)}, nil)
		svc.why.journal.last = time.Time{}
		src.calls = 0

		x := svc.Explain(ctx, c.FlowID)
		if src.calls != 0 || x.Status != "snapshot" || stepOf(x, "dns") != nil {
			t.Fatalf("archived snapshot must stay read-only, calls=%d x=%+v", src.calls, x)
		}
	})

	t.Run("expired snapshot makes zero journal reads", func(t *testing.T) {
		svc, src, c, _ := newFixture()
		svc.why.latest.stamp = time.Now().Add(-91 * time.Second)
		svc.why.journal.last = time.Time{}
		src.calls = 0

		x := svc.Explain(ctx, c.FlowID)
		if src.calls != 0 || x.Status != "expired" {
			t.Fatalf("expired snapshot must not read journal, calls=%d x=%+v", src.calls, x)
		}
	})

	t.Run("invalidated snapshot makes zero journal reads", func(t *testing.T) {
		svc, src, c, _ := newFixture()
		svc.InvalidateSnapshot()
		svc.why.journal.last = time.Time{}
		src.calls = 0

		x := svc.Explain(ctx, c.FlowID)
		if src.calls != 0 || x.Status != "expired" {
			t.Fatalf("invalidated snapshot must not read journal, calls=%d x=%+v", src.calls, x)
		}
	})
}
