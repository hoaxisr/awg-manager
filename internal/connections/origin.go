package connections

import (
	"context"
	"encoding/binary"
	"math/bits"
	"net"
	"net/netip"
	"os"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/exec"
)

// Local socket metadata is best effort. Never collect keys or command lines.
type originCache struct {
	mu    sync.Mutex
	until time.Time
	info  originInfo
}
type originInfo struct {
	broadcast map[string]string
	addresses map[string]string
	endpoints map[string]string
	owners    map[string]string
	routes    []kernelRoute
}
type kernelRoute struct {
	network, mask uint32
	iface         string
}

func parseRoutes(text string) []kernelRoute {
	var out []kernelRoute
	for _, line := range strings.Split(text, "\n") {
		f := strings.Fields(line)
		if len(f) < 8 {
			continue
		}
		n, e := strconv.ParseUint(f[1], 16, 32)
		m, me := strconv.ParseUint(f[7], 16, 32)
		flags, fe := strconv.ParseUint(f[3], 16, 32)
		if e == nil && me == nil && fe == nil && flags&1 != 0 {
			out = append(out, kernelRoute{uint32(n), uint32(m), f[0]})
		}
	}
	return out
}

// Only infer an exit if the main route agrees with the local source.
// More specific routes and ties on different interfaces must not be ignored.
func (o originInfo) direct(src, dst string) bool {
	iface := o.addresses[src]
	ip, err := netip.ParseAddr(dst)
	if err != nil || !ip.Is4() || iface == "" || !ip.IsGlobalUnicast() || ip.IsPrivate() || o.addresses[dst] != "" {
		return false
	}
	a := ip.As4()
	n := binary.NativeEndian.Uint32(a[:])
	best := -1
	chosen := ""
	for _, r := range o.routes {
		if n&r.mask != r.network {
			continue
		}
		size := bits.OnesCount32(r.mask)
		if size > best {
			chosen = r.iface
			best = size
		} else if size == best && chosen != r.iface {
			chosen = ""
		}
	}
	return chosen == iface
}
func remember(m map[string]string, k, v string) {
	if old, ok := m[k]; ok && old != v {
		m[k] = ""
	} else {
		m[k] = v
	}
}
func (o originInfo) peers(ports, peers string) {
	byIface := map[string]string{}
	for _, line := range strings.Split(ports, "\n") {
		f := strings.Fields(line)
		if len(f) == 2 && f[1] != "0" {
			byIface[f[0]] = f[1]
		}
	}
	for _, line := range strings.Split(peers, "\n") {
		f := strings.Fields(line)
		if len(f) != 3 || byIface[f[0]] == "" {
			continue
		}
		addr, err := netip.ParseAddrPort(f[2])
		if err != nil {
			continue
		}
		remember(o.endpoints, byIface[f[0]]+" "+addr.String(), f[0])
	}
}
func (o originInfo) sockets(text string) {
	for _, line := range strings.Split(text, "\n") {
		f := strings.Fields(line)
		if len(f) < 6 {
			continue
		}
		proto := strings.TrimSuffix(f[0], "6")
		if proto != "udp" && proto != "tcp" {
			continue
		}
		_, name, ok := strings.Cut(f[len(f)-1], "/")
		if !ok || len(name) > 48 {
			name = ""
		}
		remote := f[4]
		if strings.HasSuffix(remote, ":*") {
			if proto != "udp" {
				continue
			}
			remote = "*"
		}
		remember(o.owners, proto+" "+f[3]+" "+remote, name)
	}
}
func (o originInfo) owner(c *Connection) string {
	p := strconv.Itoa(c.SrcPort)
	peer := net.JoinHostPort(c.Dst, strconv.Itoa(c.DstPort))
	for _, remote := range []string{peer, "*"} {
		for _, host := range []string{c.Src, "0.0.0.0"} {
			if strings.Contains(c.Src, ":") && host == "0.0.0.0" {
				host = "::"
			}
			if n, ok := o.owners[c.Protocol+" "+host+":"+p+" "+remote]; ok {
				return n
			}
		}
	}
	return ""
}
func (cache *originCache) read(ctx context.Context) originInfo {
	cache.mu.Lock()
	defer cache.mu.Unlock()
	if time.Now().Before(cache.until) {
		return cache.info
	}
	o := originInfo{broadcast: map[string]string{}, addresses: map[string]string{}, owners: map[string]string{}, endpoints: map[string]string{}}
	if _, err := os.Stat("/proc/net/route"); err != nil {
		return o
	}
	ifaces, _ := net.Interfaces()
	for _, iface := range ifaces {
		if iface.Flags&net.FlagUp == 0 {
			continue
		}
		addrs, _ := iface.Addrs()
		for _, a := range addrs {
			if ip, ok := a.(*net.IPNet); ok {
				remember(o.addresses, ip.IP.String(), iface.Name)
				if host := ip.IP.To4(); host != nil && len(ip.Mask) == 4 {
					if ones, bits := ip.Mask.Size(); bits == 32 && ones > 0 && ones < 31 {
						b := make(net.IP, 4)
						for j := range b {
							b[j] = host[j] | ^ip.Mask[j]
						}
						o.broadcast[ip.IP.String()] = b.String()
					}
				}
			}
		}
	}
	routes, _ := os.ReadFile("/proc/net/route")
	o.routes = parseRoutes(string(routes))
	ctx, cancel := context.WithTimeout(ctx, 750*time.Millisecond)
	defer cancel()
	run := func(bin string, args ...string) string {
		if ctx.Err() != nil {
			return ""
		}
		r, err := exec.Run(ctx, bin, args...)
		if err != nil {
			return ""
		}
		return r.Stdout
	}
	for _, bin := range []string{"/opt/sbin/awg", "/opt/bin/wg"} {
		if ports := run(bin, "show", "all", "listen-port"); strings.TrimSpace(ports) != "" {
			o.peers(ports, run(bin, "show", "all", "endpoints"))
		}
	}
	o.sockets(run("/opt/bin/netstat", "-antup"))
	cache.info = o
	cache.until = time.Now().Add(5 * time.Second)
	return o
}
func (o originInfo) annotate(c *Connection, tunnels map[string]tunnelInfo, unmarked bool) {
	iface := o.addresses[c.Src]
	if iface == "" {
		if c.ClientMAC != "" || c.ClientName != "" {
			c.Origin = "client"
		} else {
			c.Origin = "unknown"
		}
		return
	}
	c.Origin = "system"
	if c.Protocol == "udp" {
		key := strconv.Itoa(c.SrcPort) + " " + net.JoinHostPort(c.Dst, strconv.Itoa(c.DstPort))
		if tun := o.endpoints[key]; tun != "" {
			c.Origin = "transport"
			c.Owner = tunnels[tun].name
			if c.Owner == "" {
				c.Owner = tun
			}
		}
	}
	if c.Origin == "system" {
		c.Owner = o.owner(c)
	}
	if !unmarked || c.RouteSource != "fallback" {
		return
	}
	// Only broadcasts of the source subnet and link-scoped groups are local.
	// SSDP and WS-Discovery use the administratively scoped discovery group.
	dst, err := netip.ParseAddr(c.Dst)
	if err == nil && (dst.IsLinkLocalMulticast() || c.Dst == "255.255.255.255" || o.broadcast[c.Src] == c.Dst ||
		(c.Dst == "239.255.255.250" && c.Protocol == "udp" && (c.DstPort == 1900 || c.DstPort == 3702))) {
		c.RouteSource = "router_local"
		return
	}
	if o.direct(c.Src, c.Dst) {
		c.RouteSource = "router_route"
		c.RouteClass = "direct"
		c.Interface = iface
		c.TunnelName = "Direct (" + iface + ")"
	}
}
