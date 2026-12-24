// Package peerip allocates client addresses inside a managed WireGuard
// server's subnet. It is the one implementation of that rule on the Go
// side: managed.AddPeer applies it when a request names no address, and
// the MCP fake mirrors the service through the same function.
//
// It is a leaf package rather than part of internal/managed because CI
// cross-builds cmd/mcp-dev for darwin (job "mcp-portable"), and
// internal/managed pulls in Linux syscalls through osdetect.
package peerip

import (
	"encoding/binary"
	"errors"
	"net"
	"strings"
)

// ErrNoFree is returned when no host address is left to allocate, or the
// server address is not an IPv4 address the allocator understands.
var ErrNoFree = errors.New("no free address left in the server subnet")

// NextFree returns the first unused host address of the server's subnet as
// "x.y.z.n/32": neither the network nor the broadcast address, nor the
// server's own. It mirrors suggestNextPeerIP in the web UI
// (frontend/src/lib/utils/serverPeerOptions.ts): the search starts at the
// second host, the first — usually the server itself — is tried last. used
// addresses may carry a prefix, which is ignored when comparing.
//
// An empty result means the subnet is full or not IPv4; the caller must then
// ask the user rather than invent one.
func NextFree(server net.IP, subnet *net.IPNet, used []string) string {
	server = server.To4()
	if server == nil || subnet == nil || subnet.IP.To4() == nil {
		return ""
	}
	prefix, bits := subnet.Mask.Size()
	if bits != 32 {
		return ""
	}
	taken := map[string]bool{server.String(): true}
	for _, u := range used {
		host, _, _ := strings.Cut(strings.TrimSpace(u), "/")
		if ip := net.ParseIP(host).To4(); ip != nil {
			taken[ip.String()] = true
		}
	}
	// uint64: у 0.0.0.0/0 последний адрес +1 не влезает в uint32.
	first := uint64(binary.BigEndian.Uint32(subnet.IP.Mask(subnet.Mask).To4()))
	last := first + 1<<(32-prefix) - 1
	if prefix < 31 { // у /31 и /32 адресов сети и широковещательного нет
		first, last = first+1, last-1
	}
	free := func(n uint64) string {
		ip := make(net.IP, 4)
		binary.BigEndian.PutUint32(ip, uint32(n))
		if taken[ip.String()] {
			return ""
		}
		return ip.String() + "/32"
	}
	// Перебор короткий: свободный найдётся не дальше len(taken) шагов.
	for n := first + 1; n <= last; n++ {
		if ip := free(n); ip != "" {
			return ip
		}
	}
	return free(first)
}
