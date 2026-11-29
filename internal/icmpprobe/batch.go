package icmpprobe

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/netip"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"golang.org/x/net/icmp"
	"golang.org/x/net/ipv4"
)

const (
	defaultBatchTimeout = 1200 * time.Millisecond
	defaultBatchSpacing = 4 * time.Millisecond
	defaultRetryWait    = 180 * time.Millisecond
	maxBatchTargets     = 1024
)

// BatchByInterface sends ICMPv4 echo probes to all unique IPv4 literal targets
// over a single raw socket bound to ifaceName (SO_BINDTODEVICE) and returns a
// map of ip -> best measured RTT in milliseconds (>= 1).
//
// Targets that do not reply before timeout are omitted from the returned map.
// Non-IPv4 / invalid entries are skipped.
func BatchByInterface(ctx context.Context, ifaceName string, targets []string, timeout time.Duration) (map[string]int, error) {
	ips := parseUniqueIPv4(targets)
	if len(ips) == 0 {
		return map[string]int{}, nil
	}
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	if timeout <= 0 {
		timeout = defaultBatchTimeout
	}
	conn, err := net.ListenPacket("ip4:icmp", "0.0.0.0")
	if err != nil {
		return nil, fmt.Errorf("icmpprobe: raw socket: %w", err)
	}
	defer conn.Close()
	if err := bindToDevice(conn, ifaceName); err != nil {
		return nil, fmt.Errorf("icmpprobe: bind %s: %w", ifaceName, err)
	}
	retryWait := defaultRetryWait
	if timeout < retryWait {
		retryWait = timeout
	}
	return batchOnConn(ctx, conn, ips, timeout, defaultBatchSpacing, retryWait)
}

func parseUniqueIPv4(targets []string) []netip.Addr {
	seen := make(map[netip.Addr]bool, len(targets))
	out := make([]netip.Addr, 0, len(targets))
	for _, raw := range targets {
		addr, err := netip.ParseAddr(strings.TrimSpace(raw))
		if err != nil || !addr.Is4() {
			continue
		}
		if seen[addr] {
			continue
		}
		seen[addr] = true
		out = append(out, addr)
		if len(out) >= maxBatchTargets {
			break
		}
	}
	return out
}

func nextBatchID() int {
	for {
		id := int(echoID.Add(1) & 0xffff)
		if id != 0 {
			return id
		}
	}
}

func batchOnConn(ctx context.Context, conn net.PacketConn, ips []netip.Addr, timeout, spacing, retryWait time.Duration) (map[string]int, error) {
	n := len(ips)
	if n == 0 {
		return map[string]int{}, nil
	}
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}

	id := nextBatchID()
	epoch := time.Now()
	sentAt := make([]atomic.Int64, 2*n+1)
	bestMs := make([]atomic.Int64, n)
	var repliedCount atomic.Int32

	allDone := make(chan struct{})
	var allDoneOnce sync.Once
	markAllDone := func() {
		allDoneOnce.Do(func() { close(allDone) })
	}

	// Apply caller's deadline if present; otherwise the reader is unblocked
	// deterministically by cancelDone (ctx.Done/allDone) and post-wait SetReadDeadline.
	if d, ok := ctx.Deadline(); ok {
		_ = conn.SetReadDeadline(d)
	}

	readDone := make(chan struct{})
	go func() {
		defer close(readDone)
		buf := make([]byte, 1500)
		for {
			rn, peer, err := conn.ReadFrom(buf)
			if err != nil {
				return
			}
			peerAddr, ok := peer.(*net.IPAddr)
			if !ok || peerAddr.IP == nil {
				continue
			}
			ip4 := peerAddr.IP.To4()
			if ip4 == nil {
				continue
			}
			msg, err := icmp.ParseMessage(protoICMPv4, buf[:rn])
			if err != nil || msg.Type != ipv4.ICMPTypeEchoReply {
				continue
			}
			echo, ok := msg.Body.(*icmp.Echo)
			if !ok || echo.ID != id || echo.Seq < 1 || echo.Seq > 2*n {
				continue
			}
			idx := (echo.Seq - 1) % n
			want := ips[idx].As4()
			if ip4[0] != want[0] || ip4[1] != want[1] || ip4[2] != want[2] || ip4[3] != want[3] {
				continue
			}
			sentNs := sentAt[echo.Seq].Load()
			if sentNs <= 0 {
				continue
			}
			elapsedNs := time.Since(epoch).Nanoseconds() + 1 - sentNs
			ms := elapsedNs / int64(time.Millisecond)
			if ms < 1 {
				ms = 1
			}
			for {
				prev := bestMs[idx].Load()
				if prev > 0 && prev <= ms {
					break
				}
				if bestMs[idx].CompareAndSwap(prev, ms) {
					if prev == 0 && int(repliedCount.Add(1)) >= n {
						markAllDone()
					}
					break
				}
			}
		}
	}()

	cancelStop := make(chan struct{})
	cancelDone := make(chan struct{})
	go func() {
		defer close(cancelDone)
		select {
		case <-ctx.Done():
			_ = conn.SetReadDeadline(time.Now())
		case <-allDone:
			_ = conn.SetReadDeadline(time.Now())
		case <-cancelStop:
		}
	}()

	sendOne := func(idx, seq int) error {
		wb, err := (&icmp.Message{
			Type: ipv4.ICMPTypeEcho,
			Body: &icmp.Echo{ID: id, Seq: seq, Data: echoPayload},
		}).Marshal(nil)
		if err != nil {
			return err
		}
		dst := &net.IPAddr{IP: net.IP(ips[idx].AsSlice())}
		sentAt[seq].Store(time.Since(epoch).Nanoseconds() + 1)
		_, err = conn.WriteTo(wb, dst)
		return err
	}

	waitShort := func(d time.Duration) bool {
		if d <= 0 {
			return ctx.Err() == nil && !isClosed(allDone)
		}
		t := time.NewTimer(d)
		defer t.Stop()
		select {
		case <-ctx.Done():
			return false
		case <-allDone:
			return false
		case <-t.C:
			return true
		}
	}

	// Pass 1: probe every target once with gentle pacing.
	sentOK := 0
	var firstWriteErr error
	for i := 0; i < n; i++ {
		if ctx.Err() != nil || isClosed(allDone) {
			break
		}
		if err := sendOne(i, i+1); err != nil {
			if firstWriteErr == nil {
				firstWriteErr = err
			}
			continue
		}
		sentOK++
		if i+1 < n && !waitShort(spacing) {
			break
		}
	}

	// Pass 2: retry targets that did not reply to pass 1.
	if sentOK > 0 && ctx.Err() == nil && !isClosed(allDone) && waitShort(retryWait) {
		sentRetry := false
		for i := 0; i < n; i++ {
			if ctx.Err() != nil || isClosed(allDone) {
				break
			}
			if bestMs[i].Load() > 0 {
				continue
			}
			if sentRetry && !waitShort(spacing) {
				break
			}
			if err := sendOne(i, n+i+1); err == nil {
				sentRetry = true
			}
		}
	}

	// Wait remaining timeout for outstanding replies (waitShort already selects on ctx.Done() and allDone).
	if sentOK > 0 && ctx.Err() == nil && !isClosed(allDone) && timeout > 0 {
		waitShort(timeout)
	}

	close(cancelStop)
	<-cancelDone
	_ = conn.SetReadDeadline(time.Now())
	<-readDone

	out := make(map[string]int, n)
	for i, ip := range ips {
		if ms := bestMs[i].Load(); ms > 0 {
			out[ip.String()] = int(ms)
		}
	}
	if errors.Is(ctx.Err(), context.Canceled) {
		return nil, ctx.Err()
	}
	if sentOK == 0 && firstWriteErr != nil {
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		return nil, fmt.Errorf("icmpprobe: send: %w", firstWriteErr)
	}
	if ctx.Err() != nil && len(out) == 0 {
		return nil, ctx.Err()
	}
	return out, nil
}

func isClosed(ch <-chan struct{}) bool {
	select {
	case <-ch:
		return true
	default:
		return false
	}
}
