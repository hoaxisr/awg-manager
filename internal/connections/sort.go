package connections

import (
	"net"
	"sort"
	"strings"
)

// validSortColumns is the whitelist of accepted SortBy values. Anything else
// is silently ignored by applySort (no-op, preserve conntrack order).
var validSortColumns = map[string]bool{
	"engine": true, "domain": true, "rule": true, "outbound": true, "selection": true, "fircGroup": true, "fakeIp": true, "realIp": true, "inRate": true, "outRate": true,
	"bytesIn": true, "bytesOut": true, "rate": true, "packets": true,
	"proto": true,
	"src":   true,
	"dst":   true,
	"iface": true,
	"state": true,
	"bytes": true,
}

// applySort sorts conns in place by the requested column. Empty or unknown
// sortBy is a no-op. sortDir defaults to "asc"; only "desc" reverses.
//
// Stable sort guarantees that connections with equal sort keys preserve their
// conntrack order — important for grouping use cases like "show all connections
// to one destination in their natural arrival order".
func applySort(conns []Connection, sortBy, sortDir string) {
	if !validSortColumns[sortBy] {
		return
	}
	idx := make([]int, len(conns))
	for i := range idx {
		idx[i] = i
	}
	sortIndices(conns, idx, sortBy, sortDir)
	copy(conns, materialize(conns, idx, ListParams{}))
}
func sortIndices(conns []Connection, idx []int, sortBy, sortDir string) {
	if !validSortColumns[sortBy] {
		return
	}
	desc := sortDir == "desc"
	less := lessFor(sortBy)
	sort.SliceStable(idx, func(i, j int) bool {
		if (sortBy == "rate" || sortBy == "inRate" || sortBy == "outRate") && (conns[idx[i]].Rate == nil || conns[idx[j]].Rate == nil) {
			return conns[idx[i]].Rate != nil
		}
		if (sortBy == "rule" || sortBy == "selection" || sortBy == "outbound") && !less(conns[idx[i]], conns[idx[j]]) && !less(conns[idx[j]], conns[idx[i]]) {
			a, b := conns[idx[i]], conns[idx[j]]
			if a.Src != b.Src || a.SrcPort != b.SrcPort {
				return ipPortLess(a.Src, a.SrcPort, b.Src, b.SrcPort)
			}
			if a.Dst != b.Dst || a.DstPort != b.DstPort {
				return ipPortLess(a.Dst, a.DstPort, b.Dst, b.DstPort)
			}
			return a.Protocol < b.Protocol
		}
		if desc {
			return less(conns[idx[j]], conns[idx[i]])
		}
		return less(conns[idx[i]], conns[idx[j]])
	})
}

// lessFor returns the strict-less comparator for the given column.
func lessFor(col string) func(a, b Connection) bool {
	switch col {
	case "proto":
		return func(a, b Connection) bool {
			return strings.ToLower(a.Protocol) < strings.ToLower(b.Protocol)
		}
	case "state":
		return func(a, b Connection) bool { return a.State < b.State }
	case "iface":
		return func(a, b Connection) bool { return a.Outbound+a.TunnelName < b.Outbound+b.TunnelName }
	case "engine":
		return func(a, b Connection) bool { return a.Engine < b.Engine }
	case "domain":
		return func(a, b Connection) bool { return a.Domain < b.Domain }
	case "rule":
		return func(a, b Connection) bool { return a.RuleLabel < b.RuleLabel }
	case "outbound":
		return func(a, b Connection) bool { return a.Outbound < b.Outbound }
	case "selection":
		return func(a, b Connection) bool { return a.Selection < b.Selection }
	case "fircGroup":
		return func(a, b Connection) bool { return a.FircGroup < b.FircGroup }
	case "fakeIp":
		return func(a, b Connection) bool { return ipPortLess(a.FakeIP, 0, b.FakeIP, 0) }
	case "realIp":
		return func(a, b Connection) bool { return ipPortLess(a.RealIP, 0, b.RealIP, 0) }
	case "inRate":
		return func(a, b Connection) bool { return a.InRate != nil && b.InRate != nil && *a.InRate < *b.InRate }
	case "outRate":
		return func(a, b Connection) bool { return a.OutRate != nil && b.OutRate != nil && *a.OutRate < *b.OutRate }
	case "bytesIn":
		return func(a, b Connection) bool { return a.BytesIn < b.BytesIn }
	case "bytesOut":
		return func(a, b Connection) bool { return a.BytesOut < b.BytesOut }
	case "packets":
		return func(a, b Connection) bool { return a.Packets < b.Packets }
	case "rate":
		return func(a, b Connection) bool { return a.Rate != nil && b.Rate != nil && *a.Rate < *b.Rate }
	case "bytes":
		return func(a, b Connection) bool { return a.Bytes < b.Bytes }
	case "src":
		return func(a, b Connection) bool {
			return ipPortLess(a.Src, a.SrcPort, b.Src, b.SrcPort)
		}
	case "dst":
		return func(a, b Connection) bool {
			aIP, aPort := dstSortKey(a)
			bIP, bPort := dstSortKey(b)
			return ipPortLess(aIP, aPort, bIP, bPort)
		}
	}
	// Unreachable: applySort already validated col against validSortColumns.
	return func(a, b Connection) bool { return false }
}

// dstSortKey returns the visible destination used to order the dst column.
// In proxy modes Dst/DstPort is the local listener, so the visible target is
// the domain, then TargetIP, then an empty key (all equal, stable order).
// Other modes keep sorting by Dst/DstPort.
func dstSortKey(c Connection) (string, int) {
	switch c.Mode {
	case "http", "mixed", "socks":
		if c.Domain != "" {
			return c.Domain, 0
		}
		if c.TargetIP != "" {
			return c.TargetIP, 0
		}
		return "", 0
	}
	return c.Dst, c.DstPort
}

// ipPortLess compares two host:port pairs. IPv4 addresses parse to uint32
// and compare numerically; non-IPv4 strings (IPv6 or malformed) fall back
// to lexical comparison on the address string. Within equal addresses,
// port is the tiebreaker.
func ipPortLess(aIP string, aPort int, bIP string, bPort int) bool {
	aNum, aOK := ipv4ToUint32(aIP)
	bNum, bOK := ipv4ToUint32(bIP)
	switch {
	case aOK && bOK:
		if aNum != bNum {
			return aNum < bNum
		}
		return aPort < bPort
	case aOK && !bOK:
		// IPv4 sorts ahead of IPv6/malformed for deterministic ordering.
		return true
	case !aOK && bOK:
		return false
	default:
		// Both non-IPv4 — lexical fallback on the address, then port.
		if aIP != bIP {
			return aIP < bIP
		}
		return aPort < bPort
	}
}

// ipv4ToUint32 parses an IPv4 dotted-quad string into a uint32. Returns
// (0, false) for IPv6 or any non-IPv4 input.
func ipv4ToUint32(s string) (uint32, bool) {
	ip := net.ParseIP(s)
	if ip == nil {
		return 0, false
	}
	v4 := ip.To4()
	if v4 == nil {
		return 0, false
	}
	return uint32(v4[0])<<24 | uint32(v4[1])<<16 | uint32(v4[2])<<8 | uint32(v4[3]), true
}
