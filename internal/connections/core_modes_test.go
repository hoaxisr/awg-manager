package connections

import (
	"context"
	"net/netip"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox"
)

func TestIngressTunMuxNormalization(t *testing.T) {
	for _, tc := range []struct {
		in   string
		want string
	}{
		{"tun-mux/tag", "tun"},
		{"TUN-MUX/TAG", "tun"},
		{" tun-mux/tcp ", "tun"},
		{"tun-mux", "tun"},
		{"tun/tag", "tun"},
		{"tun", "tun"},
	} {
		if got := ingress(tc.in); got != tc.want {
			t.Errorf("ingress(%q) = %q, want %q", tc.in, got, tc.want)
		}
	}
}

func TestIngressNoTunSubstringMatches(t *testing.T) {
	for _, in := range []string{
		"tun-mux2/tag",
		"tun-muxer/tag",
		"notun-mux/tag",
		"tun_mux/tag",
		"mixed-tun-mux/tag",
		"unknown/tun-mux",
	} {
		if got := ingress(in); got != "" {
			t.Errorf("ingress(%q) = %q, want no match", in, got)
		}
	}
}

func TestFallbackChainSelection(t *testing.T) {
	if auto, manual := selectionClass("fallback"); !auto || manual {
		t.Fatalf("fallback = auto:%v manual:%v, want automatic selection", auto, manual)
	}
	if auto, manual := selectionClass("urltest"); !auto || manual {
		t.Fatalf("urltest = auto:%v manual:%v, want automatic selection", auto, manual)
	}
	if auto, manual := selectionClass("selector"); auto || !manual {
		t.Fatalf("selector = auto:%v manual:%v, want manual selection", auto, manual)
	}

	r := &routeSnapshot{routing: Routing{
		Active: "singbox",
		Mode:   "policy-tun",
		Types: map[string]string{
			"proxy":   "vless",
			"auto-fb": "fallback",
		},
	}}
	var c Connection
	r.enrich(&c, &singbox.ClashConnection{Chains: []string{"proxy", "auto-fb"}})
	if c.Outbound != "proxy" || c.OutboundType != "vless" {
		t.Fatalf("outbound = %q/%q, want proxy/vless", c.Outbound, c.OutboundType)
	}
	if c.Selection != "auto-fb" || c.SelectionType != "fallback" || c.SelectionKey == "" {
		t.Fatalf("selection = %q/%q/%q, want auto-fb/fallback/key", c.Selection, c.SelectionType, c.SelectionKey)
	}
}

func TestFallbackChainExplanationStep(t *testing.T) {
	r := &routeSnapshot{
		routing: Routing{
			Active: "singbox",
			Mode:   "policy-tun",
			Types: map[string]string{
				"proxy":   "vless",
				"auto-fb": "fallback",
			},
		},
		clash:  map[string][]singbox.ClashConnection{},
		locals: map[string]bool{},
	}
	var b singbox.ClashConnection
	b.Chains = []string{"proxy", "auto-fb"}
	b.Metadata.Network = "tcp"
	b.Metadata.SourceIP = "192.0.2.10"
	b.Metadata.SourcePort = "50000"
	b.Metadata.DestinationIP = "198.51.100.20"
	b.Metadata.DestinationPort = "443"
	b.Metadata.Type = "tun-mux/tag"
	r.clash[clashKey("tcp", "192.0.2.10", "50000")] = []singbox.ClashConnection{b}
	c := Connection{
		Protocol:    "tcp",
		Src:         "192.0.2.10",
		SrcPort:     50000,
		Dst:         "198.51.100.20",
		DstPort:     443,
		Engine:      "singbox",
		Mode:        "tun",
		RouteSource: "singbox_tun",
		Interface:   "tun0",
		evidence:    &Evidence{},
	}
	x := r.explanation(context.Background(), c, nil)
	found := false
	for _, step := range x.Steps {
		if step.Kind == "fallback" && step.Value == "auto-fb" {
			found = true
		}
		if step.Kind == "hop" && step.Value == "auto-fb" {
			t.Fatalf("fallback group emitted as hop: %+v", step)
		}
	}
	if !found {
		t.Fatalf("missing fallback step: %+v", x.Steps)
	}
}

func fakeProxySnapshot() *routeSnapshot {
	return &routeSnapshot{
		mode: "fakeip-tun",
		routing: Routing{
			Active: "singbox",
			Mode:   "fakeip-tun",
			Types:  map[string]string{"node": "vless"},
		},
		pools:  []netip.Prefix{netip.MustParsePrefix("198.18.0.0/15")},
		locals: map[string]bool{"127.0.0.1": true},
		clash:  map[string][]singbox.ClashConnection{},
	}
}

func fakeProxyConnection() Connection {
	return Connection{
		Protocol:    "tcp",
		Src:         "192.0.2.10",
		SrcPort:     50000,
		Dst:         "127.0.0.1",
		DstPort:     2080,
		RouteClass:  "local",
		RouteSource: "mark",
		evidence:    &Evidence{ReplySrc: "203.0.113.7"},
	}
}

func addFakeProxyClash(r *routeSnapshot, typ, domain, destinationIP string) {
	var b singbox.ClashConnection
	b.Chains = []string{"node"}
	b.Metadata.Network = "tcp"
	b.Metadata.Type = typ
	b.Metadata.SourceIP = "192.0.2.10"
	b.Metadata.SourcePort = "50000"
	b.Metadata.DestinationIP = destinationIP
	b.Metadata.DestinationPort = "443"
	b.Metadata.Host = domain
	b.Metadata.InboundIP = "127.0.0.1"
	b.Metadata.InboundPort = "2080"
	k := clashKey("tcp", "192.0.2.10", "50000")
	r.clash[k] = append(r.clash[k], b)
}

func TestProxyFakeIPFromKnownPool(t *testing.T) {
	for _, typ := range []string{"http", "socks", "mixed"} {
		t.Run(typ, func(t *testing.T) {
			r := fakeProxySnapshot()
			addFakeProxyClash(r, typ, "probe.test", "198.18.0.2")
			c := fakeProxyConnection()
			r.annotate(&c)
			if c.FakeIP != "198.18.0.2" {
				t.Fatalf("fakeIp = %q, want 198.18.0.2", c.FakeIP)
			}
			if c.Mode != typ {
				t.Fatalf("mode = %q, want ingress %q", c.Mode, typ)
			}
			if c.Domain != "probe.test" || c.RealIP != "203.0.113.7" {
				t.Fatalf("domain/realIp = %q/%q, want probe.test/203.0.113.7", c.Domain, c.RealIP)
			}
			x := r.explanation(context.Background(), c, nil)
			found := false
			for _, step := range x.Steps {
				if step.Kind == "fake" && step.Value == "198.18.0.2" {
					found = true
					if step.Source != "singbox_clash" {
						t.Fatalf("fake source = %q, want singbox_clash", step.Source)
					}
				}
			}
			if !found {
				t.Fatalf("missing fake step: %+v", x.Steps)
			}
		})
	}
}

func TestProxyFakeIPRejectsForeignPool(t *testing.T) {
	r := fakeProxySnapshot()
	addFakeProxyClash(r, "mixed", "probe.test", "203.0.113.9")
	c := fakeProxyConnection()
	r.annotate(&c)
	if c.FakeIP != "" {
		t.Fatalf("fakeIp = %q, want empty for address outside pool", c.FakeIP)
	}
	if c.Mode != "mixed" || c.Domain != "probe.test" || c.RealIP != "203.0.113.7" {
		t.Fatalf("connection changed: mode=%q domain=%q real=%q", c.Mode, c.Domain, c.RealIP)
	}
}

func TestProxyFakeIPRequiresDomain(t *testing.T) {
	for _, domain := range []string{"", "bad/host"} {
		t.Run(domain, func(t *testing.T) {
			r := fakeProxySnapshot()
			addFakeProxyClash(r, "mixed", domain, "198.18.0.2")
			c := fakeProxyConnection()
			r.annotate(&c)
			if c.FakeIP != "" {
				t.Fatalf("fakeIp = %q, want empty without valid domain", c.FakeIP)
			}
			x := r.explanation(context.Background(), c, nil)
			for _, step := range x.Steps {
				if step.Kind == "fake" {
					t.Fatalf("unexpected fake step: %+v", step)
				}
			}
		})
	}
}
