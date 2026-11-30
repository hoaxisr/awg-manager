package icmpprobe

import (
	"context"
	"errors"
	"net"
	"net/netip"
	"sync"
	"testing"
	"time"

	"golang.org/x/net/icmp"
	"golang.org/x/net/ipv4"
)

type fakeICMPPacket struct {
	data []byte
	from net.Addr
}

type fakePacketConn struct {
	mu       sync.Mutex
	onWrite  func(b []byte, addr net.Addr, reply func([]byte, net.Addr))
	onRead   func(n int, from net.Addr)
	writeErr error
	rx       chan fakeICMPPacket
	deadline time.Time
	wake     chan struct{}
	closed   bool
}

func newFakePacketConn(onWrite func(b []byte, addr net.Addr, reply func([]byte, net.Addr))) *fakePacketConn {
	return &fakePacketConn{
		onWrite: onWrite,
		rx:      make(chan fakeICMPPacket, 64),
		wake:    make(chan struct{}, 16),
	}
}

func (c *fakePacketConn) ReadFrom(p []byte) (int, net.Addr, error) {
	for {
		c.mu.Lock()
		dl := c.deadline
		closed := c.closed
		c.mu.Unlock()
		if closed {
			return 0, nil, net.ErrClosed
		}
		var timerCh <-chan time.Time
		var timer *time.Timer
		if !dl.IsZero() {
			rem := time.Until(dl)
			if rem <= 0 {
				return 0, nil, context.DeadlineExceeded
			}
			timer = time.NewTimer(rem)
			timerCh = timer.C
		}
		select {
		case pkt := <-c.rx:
			if timer != nil {
				timer.Stop()
			}
			n := copy(p, pkt.data)
			if c.onRead != nil {
				c.onRead(n, pkt.from)
			}
			return n, pkt.from, nil
		case <-timerCh:
			return 0, nil, context.DeadlineExceeded
		case <-c.wake:
			if timer != nil {
				timer.Stop()
			}
		}
	}
}

func (c *fakePacketConn) WriteTo(p []byte, addr net.Addr) (int, error) {
	c.mu.Lock()
	werr := c.writeErr
	c.mu.Unlock()
	if werr != nil {
		return 0, werr
	}
	cp := append([]byte(nil), p...)
	if c.onWrite != nil {
		c.onWrite(cp, addr, func(resp []byte, from net.Addr) {
			c.rx <- fakeICMPPacket{data: resp, from: from}
		})
	}
	return len(p), nil
}

func (c *fakePacketConn) Close() error {
	c.mu.Lock()
	c.closed = true
	c.mu.Unlock()
	select {
	case c.wake <- struct{}{}:
	default:
	}
	return nil
}

func (c *fakePacketConn) LocalAddr() net.Addr              { return &net.IPAddr{IP: net.IPv4(127, 0, 0, 1)} }
func (c *fakePacketConn) SetDeadline(t time.Time) error    { return c.SetReadDeadline(t) }
func (c *fakePacketConn) SetWriteDeadline(time.Time) error { return nil }
func (c *fakePacketConn) SetReadDeadline(t time.Time) error {
	c.mu.Lock()
	c.deadline = t
	c.mu.Unlock()
	select {
	case c.wake <- struct{}{}:
	default:
	}
	return nil
}

func TestBatchOnConn_MeasuresRetriesAndFiltersForeignReplies(t *testing.T) {
	var mu sync.Mutex
	attempts := map[string]int{}

	conn := newFakePacketConn(func(b []byte, addr net.Addr, reply func([]byte, net.Addr)) {
		msg, err := icmp.ParseMessage(protoICMPv4, b)
		if err != nil {
			return
		}
		echo, ok := msg.Body.(*icmp.Echo)
		if !ok {
			return
		}
		dst := addr.(*net.IPAddr).IP.String()
		mu.Lock()
		attempts[dst]++
		att := attempts[dst]
		mu.Unlock()

		// 10.0.0.1 replies immediately; also inject a spoofed wrong-ID packet and wrong-IP packet.
		if dst == "10.0.0.1" {
			wrongID, _ := (&icmp.Message{
				Type: ipv4.ICMPTypeEchoReply,
				Body: &icmp.Echo{ID: echo.ID + 1, Seq: echo.Seq, Data: echo.Data},
			}).Marshal(nil)
			reply(wrongID, addr)

			good, _ := (&icmp.Message{
				Type: ipv4.ICMPTypeEchoReply,
				Body: &icmp.Echo{ID: echo.ID, Seq: echo.Seq, Data: echo.Data},
			}).Marshal(nil)
			// Wrong source IP for seq must be ignored
			reply(good, &net.IPAddr{IP: net.ParseIP("10.0.0.99")})
			reply(good, addr)
			return
		}

		// 10.0.0.2 drops pass 1, replies on pass 2 after 15ms.
		if dst == "10.0.0.2" && att == 2 {
			good, _ := (&icmp.Message{
				Type: ipv4.ICMPTypeEchoReply,
				Body: &icmp.Echo{ID: echo.ID, Seq: echo.Seq, Data: echo.Data},
			}).Marshal(nil)
			tm := time.AfterFunc(15*time.Millisecond, func() {
				reply(good, addr)
			})
			t.Cleanup(func() { tm.Stop() })
		}
		// 10.0.0.3 never replies (timeout).
	})
	defer conn.Close()

	ips := parseUniqueIPv4([]string{"10.0.0.1", "10.0.0.1", "not-an-ip", "2001:db8::1", "10.0.0.2", "10.0.0.3"})
	if len(ips) != 3 {
		t.Fatalf("expected 3 unique IPv4 addresses, got %v", ips)
	}

	res, err := batchOnConn(context.Background(), conn, ips, 80*time.Millisecond, 2*time.Millisecond, 15*time.Millisecond)
	if err != nil {
		t.Fatalf("batchOnConn: %v", err)
	}
	if res["10.0.0.1"] < 1 {
		t.Fatalf("expected reply for 10.0.0.1, got %v", res)
	}
	if res["10.0.0.2"] < 10 {
		t.Fatalf("expected retry reply >= 10ms for 10.0.0.2, got %v", res)
	}
	if _, ok := res["10.0.0.3"]; ok {
		t.Fatalf("did not expect reply for unreachable 10.0.0.3: %v", res)
	}
}

func TestBatchOnConn_CancelReturnsPromptly(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	conn := newFakePacketConn(func([]byte, net.Addr, func([]byte, net.Addr)) {
		cancel()
	})
	defer conn.Close()

	start := time.Now()
	_, err := batchOnConn(ctx, conn, []netip.Addr{netip.MustParseAddr("10.0.0.1")}, 5*time.Second, time.Millisecond, 50*time.Millisecond)
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("expected context.Canceled, got %v", err)
	}
	if time.Since(start) > 500*time.Millisecond {
		t.Fatalf("cancel took too long: %v", time.Since(start))
	}
}

func TestBatchOnConn_CancelWithPartialRepliesReturnsCanceled(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	var cancelOnce sync.Once
	conn := newFakePacketConn(func(b []byte, addr net.Addr, reply func([]byte, net.Addr)) {
		msg, err := icmp.ParseMessage(protoICMPv4, b)
		if err != nil {
			return
		}
		echo, ok := msg.Body.(*icmp.Echo)
		if !ok {
			return
		}
		if addr.(*net.IPAddr).IP.String() == "10.0.0.1" {
			good, _ := (&icmp.Message{
				Type: ipv4.ICMPTypeEchoReply,
				Body: &icmp.Echo{ID: echo.ID, Seq: echo.Seq, Data: echo.Data},
			}).Marshal(nil)
			reply(good, addr)
		}
	})
	conn.onRead = func(_ int, from net.Addr) {
		if from.(*net.IPAddr).IP.String() == "10.0.0.1" {
			cancelOnce.Do(cancel)
		}
	}
	defer conn.Close()

	ips := []netip.Addr{netip.MustParseAddr("10.0.0.1"), netip.MustParseAddr("10.0.0.2")}
	res, err := batchOnConn(ctx, conn, ips, 5*time.Second, time.Millisecond, 50*time.Millisecond)
	if !errors.Is(err, context.Canceled) || res != nil {
		t.Fatalf("expected (nil, context.Canceled) on cancel with partial reply, got res=%v err=%v", res, err)
	}
}

func TestBatchOnConn_WriteErrorsFailFast(t *testing.T) {
	errNetDown := errors.New("network is down")
	conn := newFakePacketConn(nil)
	conn.writeErr = errNetDown
	defer conn.Close()

	ips := []netip.Addr{netip.MustParseAddr("10.0.0.1"), netip.MustParseAddr("10.0.0.2"), netip.MustParseAddr("10.0.0.3")}
	start := time.Now()
	res, err := batchOnConn(context.Background(), conn, ips, 5*time.Second, 50*time.Millisecond, 200*time.Millisecond)
	if !errors.Is(err, errNetDown) || res != nil {
		t.Fatalf("expected fail-fast write error %v, got res=%v err=%v", errNetDown, res, err)
	}
	if time.Since(start) > 250*time.Millisecond {
		t.Fatalf("all-WriteTo-fail took too long (did not fail fast): %v", time.Since(start))
	}
}

func TestBatchOnConn_DeadlineExceededReturnsPartialOrError(t *testing.T) {
	// Partial reply before deadline -> returns partial map and nil error.
	connPartial := newFakePacketConn(func(b []byte, addr net.Addr, reply func([]byte, net.Addr)) {
		msg, err := icmp.ParseMessage(protoICMPv4, b)
		if err != nil {
			return
		}
		echo, ok := msg.Body.(*icmp.Echo)
		if !ok {
			return
		}
		if addr.(*net.IPAddr).IP.String() == "10.0.0.1" {
			good, _ := (&icmp.Message{
				Type: ipv4.ICMPTypeEchoReply,
				Body: &icmp.Echo{ID: echo.ID, Seq: echo.Seq, Data: echo.Data},
			}).Marshal(nil)
			reply(good, addr)
		}
	})
	defer connPartial.Close()

	ctx1, cancel1 := context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer cancel1()
	ips := []netip.Addr{netip.MustParseAddr("10.0.0.1"), netip.MustParseAddr("10.0.0.2")}
	res, err := batchOnConn(ctx1, connPartial, ips, 5*time.Second, time.Millisecond, 20*time.Millisecond)
	if err != nil || res["10.0.0.1"] < 1 || res["10.0.0.2"] != 0 {
		t.Fatalf("expected partial map with 10.0.0.1 and nil error on deadline, got res=%v err=%v", res, err)
	}

	// Zero replies before deadline -> returns (nil, context.DeadlineExceeded).
	connEmpty := newFakePacketConn(nil)
	defer connEmpty.Close()
	ctx2, cancel2 := context.WithTimeout(context.Background(), 40*time.Millisecond)
	defer cancel2()
	res2, err2 := batchOnConn(ctx2, connEmpty, ips, 5*time.Second, time.Millisecond, 20*time.Millisecond)
	if !errors.Is(err2, context.DeadlineExceeded) || res2 != nil {
		t.Fatalf("expected (nil, context.DeadlineExceeded) with 0 replies, got res=%v err=%v", res2, err2)
	}
}
