package router

import (
	"context"
	"errors"
	"net"
	"slices"
	"testing"
)

// F702 (хвост): DNS-сервер на собственном адресе роутера под
// auto_detect_interface/default_interface не отвечает вовсе — sing-box биндит
// сокет к интерфейсу-владельцу адреса, на ядре Keenetic такой запрос висит
// (стенд 21.10: exchange4 context deadline exceeded, DNS мёртв целиком).
// Адрес отправителя = тот же адрес снимает автопривязку (стенд: 200).
func TestDNSServer_LocalAddressGetsSelfBind(t *testing.T) {
	svc, _ := newOrchedTestService(t)
	ctx := context.Background()
	local := []string{"192.168.0.1/24", "10.0.20.1/24"}
	stubLocalAddrs(svc, &local)

	add := []DNSServer{
		{Tag: "router", Type: "udp", Server: "192.168.0.1"},                                  // свой адрес → бинд
		{Tag: "lan-host", Type: "udp", Server: "192.168.0.50"},                               // хост LAN — не трогаем
		{Tag: "via-detour", Type: "udp", Server: "192.168.0.1", Detour: "direct"},            // detour — поля подключения игнорируются
		{Tag: "explicit", Type: "udp", Server: "192.168.0.1", Inet4BindAddress: "10.0.20.1"}, // явный выбор пользователя
		{Tag: "doh-router", Type: "https", Server: "192.168.0.1"},                            // не только udp
	}
	for _, s := range add {
		if err := svc.AddDNSServer(ctx, s); err != nil {
			t.Fatalf("add %s: %v", s.Tag, err)
		}
	}
	want := map[string]string{"router": "192.168.0.1", "lan-host": "", "via-detour": "", "explicit": "10.0.20.1", "doh-router": "192.168.0.1"}
	servers, err := svc.ListDNSServers(ctx)
	if err != nil {
		t.Fatal(err)
	}
	for tag, bind := range want {
		i := slices.IndexFunc(servers, func(s DNSServer) bool { return s.Tag == tag })
		if i < 0 {
			t.Errorf("%s missing: %#v", tag, servers)
			continue
		}
		if servers[i].Inet4BindAddress != bind {
			t.Errorf("%s: inet4_bind_address = %q, want %q", tag, servers[i].Inet4BindAddress, bind)
		}
	}

	// Правка сервера, перенаправленного на адрес роутера, получает бинд так же.
	if err := svc.UpdateDNSServer(ctx, "lan-host", DNSServer{Tag: "lan-host", Type: "udp", Server: "10.0.20.1"}); err != nil {
		t.Fatal(err)
	}
	servers, _ = svc.ListDNSServers(ctx)
	if i := slices.IndexFunc(servers, func(s DNSServer) bool { return s.Tag == "lan-host" }); i < 0 || servers[i].Inet4BindAddress != "10.0.20.1" {
		t.Errorf("update to router address: %#v", servers)
	}

	// Сбой чтения адресов не мешает сохранить сервер — подстановка лишь не случится.
	svc.deps.LocalAddrs = func() ([]net.Addr, error) { return nil, errors.New("netlink down") }
	if err := svc.AddDNSServer(ctx, DNSServer{Tag: "later", Type: "udp", Server: "192.168.0.1"}); err != nil {
		t.Fatalf("add with LocalAddrs failure: %v", err)
	}
}

// Выведенный адрес отправителя (равен адресу сервера) — не выбор
// пользователя: окно правки шлёт его обратно, и при смене адреса сервера он
// прилип бы — запросы к публичному резолверу шли бы с LAN-адреса мимо WAN.
// Явный (отличный от адреса сервера) остаётся.
func TestDNSServer_DerivedBindFollowsServer(t *testing.T) {
	svc, _ := newOrchedTestService(t)
	ctx := context.Background()
	local := []string{"192.168.0.1/24", "10.0.20.1/24"}
	stubLocalAddrs(svc, &local)
	bindOf := func(tag string) string {
		t.Helper()
		servers, err := svc.ListDNSServers(ctx)
		if err != nil {
			t.Fatal(err)
		}
		i := slices.IndexFunc(servers, func(s DNSServer) bool { return s.Tag == tag })
		if i < 0 {
			t.Fatalf("server %q missing: %#v", tag, servers)
		}
		return servers[i].Inet4BindAddress
	}

	if err := svc.AddDNSServer(ctx, DNSServer{Tag: "d", Type: "udp", Server: "192.168.0.1"}); err != nil {
		t.Fatal(err)
	}
	// Окно правки шлёт сохранённый адрес отправителя обратно вместе с новым сервером.
	if err := svc.UpdateDNSServer(ctx, "d", DNSServer{Tag: "d", Type: "udp", Server: "1.1.1.1", Inet4BindAddress: "192.168.0.1"}); err != nil {
		t.Fatal(err)
	}
	if b := bindOf("d"); b != "" {
		t.Errorf("derived bind stuck after server → 1.1.1.1: %q", b)
	}

	if err := svc.AddDNSServer(ctx, DNSServer{Tag: "e", Type: "udp", Server: "192.168.0.1", Inet4BindAddress: "10.0.20.1"}); err != nil {
		t.Fatal(err)
	}
	if err := svc.UpdateDNSServer(ctx, "e", DNSServer{Tag: "e", Type: "udp", Server: "1.1.1.1", Inet4BindAddress: "10.0.20.1"}); err != nil {
		t.Fatal(err)
	}
	if b := bindOf("e"); b != "10.0.20.1" {
		t.Errorf("explicit bind lost: %q", b)
	}
}
