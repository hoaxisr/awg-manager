package connections

import (
	"encoding/binary"
	"fmt"
	"net"
	"testing"
)

func TestRouterOrigin(t *testing.T) {
	o := originInfo{addresses: map[string]string{"10.20.0.1": "eth3"}, endpoints: map[string]string{}, owners: map[string]string{}, routes: parseRoutes("eth3 00000000 00000000 0003 0 0 1 00000000")}
	o.peers("opkgtun10 51001", "opkgtun10 peer 203.0.113.17:1014")
	o.sockets("udp 0 0 0.0.0.0:51002 0.0.0.0:* 554/coalagent\nudp 0 0 10.20.0.1:51003 0.0.0.0:* 268/ndm")
	tunnels := map[string]tunnelInfo{"opkgtun10": {name: "Test VPN"}}
	base := Connection{Src: "10.20.0.1", Dst: "203.0.113.17", Protocol: "udp", SrcPort: 51001, DstPort: 1014, RouteSource: "fallback"}
	var rows []Connection
	for _, p := range []struct {
		port          int
		owner, origin string
	}{{51001, "Test VPN", "transport"}, {51002, "coalagent", "system"}, {51003, "ndm", "system"}} {
		c := base
		c.SrcPort = p.port
		o.annotate(&c, tunnels, true)
		if c.Origin != p.origin || c.Owner != p.owner || c.Interface != "eth3" || c.RouteSource != "router_route" {
			t.Fatal(c)
		}
		rows = append(rows, c)
	}
	c := base
	c.Src = "10.10.0.42"
	c.ClientMAC = "aa"
	o.annotate(&c, tunnels, true)
	if c.Origin != "client" || c.Owner != "" || c.Interface != "" {
		t.Fatal(c)
	}
	rows = append(rows, c)
	for _, p := range []ListParams{{HideTransport: true}, {HideSystem: true}, {HideSystem: true, HideTransport: true}} {
		p.Tunnel = "all"
		p.Protocol = "all"
		out := applyFilters(rows, p)
		expected := 4
		if p.HideTransport {
			expected--
		}
		if p.HideSystem {
			expected -= 2
		}
		if len(out) != expected {
			t.Fatal(p, len(out))
		}
	}
	c = base
	c.DstPort++
	o.annotate(&c, tunnels, false)
	if c.Origin == "transport" || c.Interface != "" {
		t.Fatal(c)
	}
	n := binary.NativeEndian.Uint32(net.ParseIP(c.Dst).To4())
	o.routes = append(o.routes, parseRoutes(fmt.Sprintf("opkgtun1 %08X 0 0007 0 0 0 FFFFFFFF", n))...)
	if o.direct(c.Src, c.Dst) {
		t.Fatal("ignored more specific route")
	}
}

func TestRouterLocalGroups(t *testing.T) {
	o := originInfo{addresses: map[string]string{"10.10.0.1": "br0", "fe80::1": "br0"}, broadcast: map[string]string{"10.10.0.1": "10.10.0.255"}}
	for _, tc := range []struct {
		dst   string
		port  int
		local bool
	}{
		{"10.10.0.255", 3517, true}, {"10.10.1.255", 3517, false}, {"224.0.0.1", 0, true}, {"239.255.255.250", 3702, true}, {"239.255.255.250", 8000, false}, {"ff02::1:2", 547, true}, {"ff0e::1", 547, false},
	} {
		c := Connection{Protocol: "udp", Src: "10.10.0.1", Dst: tc.dst, DstPort: tc.port, RouteSource: "fallback", RouteClass: "local", evidence: &Evidence{ReplySrc: tc.dst}}
		if tc.dst[0] == 'f' {
			c.Src = "fe80::1"
		}
		o.annotate(&c, nil, true)
		r := routeSnapshot{}
		r.annotate(&c)
		if (exitKey(&c) == "@local") != tc.local {
			t.Fatalf("%s: %s", tc.dst, exitKey(&c))
		}
	}
}
