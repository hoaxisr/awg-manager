package proxyutil

import (
	"context"
	"net"
	"time"
)

// LoopbackBufBytes — буфер сокета на loopback; ядро удваивает заданное (~256
// КиБ). Без предела автонастройка доводит очередь до 16 МиБ на соединение.
const LoopbackBufBytes = 128 * 1024

func isLoopbackAddr(addr net.Addr) bool {
	ta, ok := addr.(*net.TCPAddr)
	return ok && ta != nil && ta.IP.IsLoopback()
}

func tuneLoopback(conn net.Conn) {
	tc, ok := conn.(*net.TCPConn)
	if !ok || !isLoopbackAddr(tc.RemoteAddr()) {
		return
	}
	_ = tc.SetReadBuffer(LoopbackBufBytes)
	_ = tc.SetWriteBuffer(LoopbackBufBytes)
}

type loopbackListener struct {
	net.Listener
}

func (l loopbackListener) Accept() (net.Conn, error) {
	conn, err := l.Listener.Accept()
	if err != nil {
		return nil, err
	}
	tuneLoopback(conn)
	return conn, nil
}

// Listen — слушатель TCP, ограничивающий буферы соединений с loopback;
// внешним соединениям буферы не меняет.
func Listen(addr string) (net.Listener, error) {
	ln, err := net.Listen("tcp", addr)
	if err != nil {
		return nil, err
	}
	return loopbackListener{ln}, nil
}

var dialer = &net.Dialer{Timeout: 5 * time.Second, KeepAlive: 30 * time.Second}

// DialContext соединяется с теми же буферами, что и Listen.
func DialContext(ctx context.Context, network, addr string) (net.Conn, error) {
	conn, err := dialer.DialContext(ctx, network, addr)
	if err != nil {
		return nil, err
	}
	tuneLoopback(conn)
	return conn, nil
}
