package keendnscloud

import (
	"net/netip"
	"slices"
)

// staticSubnets — подсети облака Keenetic/Netcraze (ретрансляторы, CoAP, dialback).
var staticSubnets = []string{
	"185.162.93.0/24", "95.213.212.0/24", "95.213.181.0/24", "87.228.71.0/24",
	"91.92.241.0/24", "193.107.216.0/24", "178.250.154.0/24", "178.72.134.0/24",
	"85.198.119.0/24", "37.0.127.0/24", "5.35.2.0/24", "84.38.177.0/24",
	"49.12.59.0/24", "167.233.7.0/24", "82.202.218.0/24", "31.135.14.0/24",
}

// baseDomains — брокеры и мастера облака; разрешаются в /32.
var baseDomains = []string{
	"broker.keenetic.cloud", "broker.netcraze.cloud", "cloud.keenetic.net",
	"master.keenetic.cloud", "ea.master.keenetic.cloud",
	"master.netcraze.cloud", "ea.master.netcraze.cloud",
}

// disallowed — адреса, которые в набор не попадают: частные, служебные, FakeIP.
var disallowed = []netip.Prefix{
	netip.MustParsePrefix("0.0.0.0/8"), netip.MustParsePrefix("10.0.0.0/8"),
	netip.MustParsePrefix("100.64.0.0/10"), netip.MustParsePrefix("127.0.0.0/8"),
	netip.MustParsePrefix("169.254.0.0/16"), netip.MustParsePrefix("172.16.0.0/12"),
	netip.MustParsePrefix("192.0.0.0/24"), netip.MustParsePrefix("192.168.0.0/16"),
	netip.MustParsePrefix("198.18.0.0/15"), netip.MustParsePrefix("198.51.100.0/24"),
	netip.MustParsePrefix("224.0.0.0/3"),
}

func allowed(a netip.Addr) bool {
	if !a.Is4() {
		return false
	}
	for _, p := range disallowed {
		if p.Contains(a) {
			return false
		}
	}
	return true
}

// addresses — отсортированный набор: подсети облака и отдельные адреса вне них.
func addresses(extra []netip.Addr) []string {
	nets := make([]netip.Prefix, 0, len(staticSubnets))
	for _, s := range staticSubnets {
		nets = append(nets, netip.MustParsePrefix(s))
	}
	out := slices.Clone(staticSubnets)
	seen := map[netip.Addr]bool{}
	for _, a := range extra {
		a = a.Unmap()
		if !allowed(a) || seen[a] {
			continue
		}
		seen[a] = true
		covered := false
		for _, n := range nets {
			if n.Contains(a) {
				covered = true
				break
			}
		}
		if !covered {
			out = append(out, a.String())
		}
	}
	slices.Sort(out)
	return out
}
