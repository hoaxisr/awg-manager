package proxyutil

import (
	"context"
	"net"
	"syscall"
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

func (l loopbackListener) Close() error { return CloseListener(l.Listener) }

// CloseListener закрывает слушатель так, что порт сразу можно занять снова.
// Одного Close мало: дочерний процесс до exec держит копию дескриптора, и порт
// занят, пока она жива. shutdown действует на сам сокет, а не на копию.
func CloseListener(ln net.Listener) error {
	if sc, ok := ln.(syscall.Conn); ok {
		if raw, err := sc.SyscallConn(); err == nil {
			_ = raw.Control(func(fd uintptr) { _ = syscall.Shutdown(int(fd), syscall.SHUT_RDWR) })
		}
	}
	return ln.Close()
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
