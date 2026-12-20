package connections

import (
	"bufio"
	"io"
	"net"
	"os"
	"strconv"
	"strings"
)

// rawConn extends Connection with internal fields used during parsing.
type rawConn struct {
	Connection
	replySrc              string
	replySP, replyDP, ifl int
	nmark                 uint32
	zone, id              string
	ifw                   int    // output interface index (Keenetic conntrack extension)
	replyDst              string // reply-tuple dst — при SNAT это локальный IP исходящего интерфейса
	mark                  uint32 // conntrack mark (connmark) — сигнал tproxy-политики sb-router
}

// conntrackPath is the default conntrack file. Overridable for testing.
var conntrackPath = "/proc/net/nf_conntrack"

// Do not accept a partial scan, especially when checking uniqueness for reset.
func walkConntrack(visit func(rawConn)) error {
	f, err := os.Open(conntrackPath)
	if err != nil {
		return err
	}
	defer f.Close()
	return scanConntrack(f, visit)
}

func scanConntrack(r io.Reader, visit func(rawConn)) error {
	scanner := bufio.NewScanner(r)
	for scanner.Scan() {
		if c, ok := parseConntrackLine(scanner.Text()); ok {
			visit(c)
		}
	}
	return scanner.Err()
}

// Grow only a pointer index, not a repeatedly copied array of large records.
func readConntrackFile() ([]*rawConn, error) {
	var rows []*rawConn
	var block []rawConn
	err := walkConntrack(func(c rawConn) {
		if len(block) == 0 {
			block = make([]rawConn, 64)
		}
		block[0] = c
		rows = append(rows, &block[0])
		block = block[1:]
	})
	return rows, err
}

// parseConntrackLine parses a single /proc/net/nf_conntrack line.
// Accepts both ipv4 and ipv6 families. Returns (_, false) for entries
// that should be skipped (loopback pairs).
//
// Zero-copy: walks the line once via splitField and takes field values
// as substrings of the input. Avoids the strings.Fields allocation that
// dominated profiles on active routers (10k+ lines per read). Returns
// rawConn by value so the local doesn't escape to the heap.
func parseConntrackLine(line string) (rawConn, bool) {
	// Field 0: "ipv4" / "ipv6".
	f0, rest := splitField(line)
	if f0 != "ipv4" && f0 != "ipv6" {
		return rawConn{}, false
	}
	// Field 1: L3 proto number — skip.
	_, rest = splitField(rest)
	// Field 2: L4 proto name (tcp/udp/icmp/…).
	proto, rest := splitField(rest)
	if proto == "" {
		return rawConn{}, false
	}

	var conn rawConn
	conn.Protocol = proto

	// Key=value pairs + two bare numeric words (protonum, timeout→TTL) +
	// optional TCP state word (tcp only). Only FIRST occurrence of src/sport/dport
	// is taken (original direction); dst appears twice (first = original, second = replyDst).
	// The two packets/bytes pairs (original + reply) are summed.
	var packets1, packets2, bytes1, bytes2 int64
	var packetsSeen, bytesSeen, bareNums int
	var srcSeen, dstSeen, sportSeen, dportSeen bool

	for {
		var f string
		f, rest = splitField(rest)
		if f == "" {
			break
		}
		idx := strings.IndexByte(f, '=')
		if idx < 0 {
			// Bare word. Первые два числовых — номер протокола и timeout;
			// далее для tcp — слово состояния. Остальные bare-слова
			// ([ASSURED], флаги) игнорируются.
			if bareNums < 2 {
				if n, err := strconv.ParseInt(f, 10, 64); err == nil {
					if bareNums == 1 {
						conn.TTL = n
					}
					bareNums++
					continue
				}
			}
			if proto == "tcp" && conn.State == "" {
				switch f {
				case "ESTABLISHED", "SYN_SENT", "SYN_RECV", "FIN_WAIT",
					"CLOSE_WAIT", "LAST_ACK", "TIME_WAIT", "CLOSE":
					conn.State = f
				}
			}
			continue
		}
		key := f[:idx]
		val := f[idx+1:]
		switch key {
		case "src":
			if !srcSeen {
				conn.Src = val
				srcSeen = true
			} else {
				conn.replySrc = val
			}
		case "dst":
			if !dstSeen {
				conn.Dst = val
				dstSeen = true
			} else if conn.replyDst == "" {
				conn.replyDst = val
			}
		case "nmark":
			n, _ := strconv.ParseUint(val, 10, 32)
			conn.nmark = uint32(n)
		case "ifl":
			conn.ifl, _ = strconv.Atoi(val)
		case "zone":
			conn.zone = val
		case "id":
			conn.id = val
		case "mark":
			if n, err := strconv.ParseUint(val, 10, 32); err == nil {
				conn.mark = uint32(n)
			}
		case "sport":
			if !sportSeen {
				conn.SrcPort, _ = strconv.Atoi(val)
				sportSeen = true
			} else {
				conn.replySP, _ = strconv.Atoi(val)
			}
		case "dport":
			if !dportSeen {
				conn.DstPort, _ = strconv.Atoi(val)
				dportSeen = true
			} else {
				conn.replyDP, _ = strconv.Atoi(val)
			}
		case "packets":
			if packetsSeen == 0 {
				packets1, _ = strconv.ParseInt(val, 10, 64)
			} else if packetsSeen == 1 {
				packets2, _ = strconv.ParseInt(val, 10, 64)
			}
			packetsSeen++
		case "bytes":
			n, err := strconv.ParseInt(val, 10, 64)
			if err != nil || n < 0 {
				bytesSeen = 3
				continue
			}
			if bytesSeen == 0 {
				bytes1 = n
			} else if bytesSeen == 1 {
				bytes2 = n
			}
			bytesSeen++
		case "ifw":
			conn.ifw, _ = strconv.Atoi(val)
		case "mac":
			conn.ClientMAC = val
		}
	}

	conn.Packets = packets1 + packets2
	conn.Counted = bytesSeen == 2
	conn.BytesOut = bytes1
	conn.BytesIn = bytes2
	conn.Bytes = safeBytes(bytes1, bytes2)

	// nf_conntrack печатает v6 развёрнуто (fe80:0000:...), а обе lookup-карты
	// (object-group rules и локальные IP интерфейсов) — в сжатой RFC 5952
	// форме. Нормализуем, иначе все v6-матчи молча промахиваются.
	if f0 == "ipv6" {
		conn.Src = canonIP(conn.Src)
		conn.Dst = canonIP(conn.Dst)
		conn.replyDst = canonIP(conn.replyDst)
		conn.replySrc = canonIP(conn.replySrc)
	}

	if srcIP, dstIP := net.ParseIP(conn.Src), net.ParseIP(conn.Dst); srcIP != nil && dstIP != nil &&
		srcIP.IsLoopback() && dstIP.IsLoopback() {
		return rawConn{}, false
	}
	return conn, true
}

// splitField returns the first whitespace-delimited token in s plus the
// remainder. Returned token is a substring of s (no copy). Treats runs
// of ' ' or '\t' as a single separator; empty or all-space input yields
// ("", "").
func splitField(s string) (token, rest string) {
	start := 0
	for start < len(s) && (s[start] == ' ' || s[start] == '\t') {
		start++
	}
	if start >= len(s) {
		return "", ""
	}
	end := start
	for end < len(s) && s[end] != ' ' && s[end] != '\t' {
		end++
	}
	return s[start:end], s[end:]
}

// canonIP normalizes an IPv6 textual form to RFC 5952. IPv4 и мусор
// возвращаются как есть (v4 не трогаем ради перфа горячего пути).
func canonIP(s string) string {
	if strings.IndexByte(s, ':') < 0 || s == "" {
		return s
	}
	if ip := net.ParseIP(s); ip != nil {
		return ip.String()
	}
	return s
}
