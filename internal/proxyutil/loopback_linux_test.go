package proxyutil

import (
	"context"
	"net"
	"syscall"
	"testing"
)

func sockBufs(t *testing.T, conn net.Conn) (rcv, snd int) {
	t.Helper()
	raw, err := conn.(*net.TCPConn).SyscallConn()
	if err != nil {
		t.Fatal(err)
	}
	var rerr, serr error
	if err := raw.Control(func(fd uintptr) {
		rcv, rerr = syscall.GetsockoptInt(int(fd), syscall.SOL_SOCKET, syscall.SO_RCVBUF)
		snd, serr = syscall.GetsockoptInt(int(fd), syscall.SOL_SOCKET, syscall.SO_SNDBUF)
	}); err != nil || rerr != nil || serr != nil {
		t.Fatal(err, rerr, serr)
	}
	return rcv, snd
}

// Буферы ограничены у обеих сторон соединения; проверяется то, что стоит в ядре.
// Мутация: убрать SetReadBuffer или SetWriteBuffer из tuneLoopback → красный.
func TestLoopbackBuffers(t *testing.T) {
	ln, err := Listen("127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	client, err := DialContext(context.Background(), "tcp", ln.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer client.Close()
	server, err := ln.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer server.Close()

	const want = 2 * LoopbackBufBytes // Linux хранит удвоенное
	for name, conn := range map[string]net.Conn{"Listen": server, "DialContext": client} {
		if rcv, snd := sockBufs(t, conn); rcv != want || snd != want {
			t.Errorf("%s: приём %d, отправка %d; ждали %d", name, rcv, snd, want)
		}
	}
}
