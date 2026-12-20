package connections

import "testing"

func TestSortDstProxyDomain(t *testing.T) {
	for _, mode := range []string{"http", "mixed", "socks"} {
		conns := []Connection{
			{Mode: mode, Domain: "b.example", TargetIP: "10.0.0.1", Dst: "10.0.0.1", DstPort: 1},
			{Mode: mode, Domain: "a.example", TargetIP: "10.0.0.9", Dst: "10.0.0.9", DstPort: 9},
		}
		idx := []int{0, 1}
		sortIndices(conns, idx, "dst", "asc")
		if conns[idx[0]].Domain != "a.example" || conns[idx[1]].Domain != "b.example" {
			t.Fatalf("mode %s: got %q, %q", mode, conns[idx[0]].Domain, conns[idx[1]].Domain)
		}
	}
}

func TestSortDstProxyIPNumeric(t *testing.T) {
	for _, mode := range []string{"http", "mixed", "socks"} {
		conns := []Connection{
			{Mode: mode, TargetIP: "10.0.0.10", Dst: "127.0.0.1", DstPort: 1000},
			{Mode: mode, TargetIP: "10.0.0.2", Dst: "127.0.0.1", DstPort: 1000},
		}
		idx := []int{0, 1}
		sortIndices(conns, idx, "dst", "asc")
		if conns[idx[0]].TargetIP != "10.0.0.2" || conns[idx[1]].TargetIP != "10.0.0.10" {
			t.Fatalf("mode %s: got %q, %q", mode, conns[idx[0]].TargetIP, conns[idx[1]].TargetIP)
		}
	}
}

func TestSortDstProxyUnknownTargetIgnoresListener(t *testing.T) {
	for _, mode := range []string{"http", "mixed", "socks"} {
		conns := []Connection{
			{Mode: mode, Dst: "10.0.0.10", DstPort: 1000},
			{Mode: mode, Dst: "10.0.0.2", DstPort: 2000},
		}
		for _, dir := range []string{"asc", "desc"} {
			idx := []int{0, 1}
			sortIndices(conns, idx, "dst", dir)
			if idx[0] != 0 || idx[1] != 1 {
				t.Fatalf("mode %s dir %s: got %v, want [0 1]", mode, dir, idx)
			}
		}
	}
}

func TestFilterIndicesSearchFakeIP(t *testing.T) {
	conns := []Connection{
		{Src: "192.168.1.10", SrcPort: 40000, Dst: "198.51.100.1", DstPort: 443, Protocol: "tcp", FakeIP: "198.18.0.7", TunnelName: "Direct", RouteClass: "direct"},
		{Src: "192.168.1.11", SrcPort: 40001, Dst: "198.51.100.2", DstPort: 80, Protocol: "tcp", FakeIP: "198.18.0.8", TunnelName: "Direct", RouteClass: "direct"},
	}
	got := filterIndices(conns, ListParams{Search: "198.18.0.7", Protocol: "all", Tunnel: "all"})
	if len(got) != 1 || got[0] != 0 {
		t.Fatalf("got %v, want [0]", got)
	}
}
