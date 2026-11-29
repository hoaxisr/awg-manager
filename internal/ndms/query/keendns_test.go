package query

import (
	"context"
	"net/http"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
)

// На современной прошивке /show/ndns отдаёт booked + domain раздельно;
// доменом для доступа служит их склейка booked.domain.
func TestKeenDNSFetch_BuildsFQDNFromBookedAndDomain(t *testing.T) {
	g := NewFakeGetter()
	g.SetRaw("/show/ndns", []byte(`{"name":"example","booked":"example","domain":"crazedns.ru","address":"203.0.113.72"}`))
	s := NewKeenDNSStore(g, NopLogger())

	info, err := s.Get(context.Background())
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	if info == nil || info.Domain != "example.crazedns.ru" {
		t.Fatalf("Domain=%v want example.crazedns.ru", info)
	}
}

// Регрессия #376: дёргаем ТОЛЬКО /show/ndns, легаси-пути больше не зондируем
// (иначе они 404'ят и спамят журналы awgm и keenetic).
func TestKeenDNSFetch_OnlyQueriesShowNdns(t *testing.T) {
	g := NewFakeGetter()
	g.SetRaw("/show/ndns", []byte(`{"booked":"","domain":""}`)) // KeenDNS не настроен
	s := NewKeenDNSStore(g, NopLogger())

	info, err := s.Get(context.Background())
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	if info != nil {
		t.Fatalf("info=%v want nil (не настроено)", info)
	}
	if n := g.Calls("/show/sc/ndns"); n != 0 {
		t.Errorf("/show/sc/ndns вызван %d раз, ожидалось 0", n)
	}
	if n := g.Calls("/show/ip/dns/domain"); n != 0 {
		t.Errorf("/show/ip/dns/domain вызван %d раз, ожидалось 0", n)
	}
}

// 404 на /show/ndns = подсистема KeenDNS отсутствует на этой OS → «не
// настроено», а не ошибка (чтобы поллер не сыпал ошибками каждый тик).
func TestKeenDNSFetch_NotFoundIsNotError(t *testing.T) {
	g := NewFakeGetter()
	g.SetError("/show/ndns", &transport.HTTPError{Method: "GET", Path: "/show/ndns", Status: http.StatusNotFound})
	s := NewKeenDNSStore(g, NopLogger())

	info, err := s.Get(context.Background())
	if err != nil {
		t.Fatalf("404 должен трактоваться как nil,nil, получили err: %v", err)
	}
	if info != nil {
		t.Fatalf("info=%v want nil", info)
	}
}

func TestKeenDNSFetch_ExtractsRelayIPsAndDomains(t *testing.T) {
	raw := []byte(`{
		"name": "dacha",
		"booked": "dacha",
		"domain": "crazedns.ru",
		"ttp": {
			"tunnel": [
				{
					"target": "ndns115.omni.ru:80",
					"target-remote": "87.228.71.67:80"
				},
				{
					"target": "ndns113.omni.ru:80",
					"target-remote": "95.213.212.50:80"
				},
				{
					"target": "ndns115.omni.ru:80",
					"target-remote": "87.228.71.67:80"
				}
			]
		}
	}`)
	g := NewFakeGetter()
	g.SetRaw("/show/ndns", raw)
	s := NewKeenDNSStore(g, NopLogger())

	info, err := s.Get(context.Background())
	if err != nil {
		t.Fatalf("unexpected err: %v", err)
	}
	if info == nil {
		t.Fatalf("info is nil")
	}
	if len(info.RelayIPs) != 2 {
		t.Fatalf("expected 2 unique relay IPs, got %d: %+v", len(info.RelayIPs), info.RelayIPs)
	}
	if info.RelayIPs[0] != "87.228.71.67" || info.RelayIPs[1] != "95.213.212.50" {
		t.Errorf("unexpected relay IPs: %+v", info.RelayIPs)
	}
	if len(info.RelayDomains) != 2 {
		t.Fatalf("expected 2 unique relay domains, got %d: %+v", len(info.RelayDomains), info.RelayDomains)
	}
	if info.RelayDomains[0] != "ndns115.omni.ru" || info.RelayDomains[1] != "ndns113.omni.ru" {
		t.Errorf("unexpected relay domains: %+v", info.RelayDomains)
	}
}

// После 404 подсистемы на этой прошивке нет, и спрашивать её повторно незачем:
// истёкший TTL кэша не должен возвращать нас в RCI. Без защёлки заведомо
// провальный GET уходил раз в минуту и каждый писал ERROR в журнал.
func TestKeenDNSFetch_NotFoundBacksOffAndHeals(t *testing.T) {
	g := NewFakeGetter()
	g.SetError("/show/ndns", &transport.HTTPError{Method: "GET", Path: "/show/ndns", Status: http.StatusNotFound})
	s := NewKeenDNSStore(g, NopLogger())

	if _, err := s.Get(context.Background()); err != nil {
		t.Fatalf("первый Get: %v", err)
	}
	s.InvalidateAll() // эквивалент истёкшего TTL

	info, err := s.Get(context.Background())
	if err != nil {
		t.Fatalf("второй Get: %v", err)
	}
	if info != nil {
		t.Fatalf("info=%v want nil", info)
	}
	if n := g.Calls("/show/ndns"); n != 1 {
		t.Errorf("/show/ndns запрошен %d раз, ожидался 1 (бэкофф)", n)
	}

	// Бэкофф не вечен: прошивка с живой подсистемой обязана вылечиться сама.
	// Вечная защёлка на ложном 404 стартового окна заперла бы KeenDNS до
	// перезапуска демона, и выданные клиентам .conf ушли бы с WAN-адресом.
	s.absentMu.Lock()
	s.absentUntil = time.Now().Add(-time.Second)
	s.absentMu.Unlock()
	g.SetError("/show/ndns", nil) // подсистема отвечает
	g.SetRaw("/show/ndns", []byte(`{"booked":"example","domain":"crazedns.ru"}`))
	s.InvalidateAll()

	info, err = s.Get(context.Background())
	if err != nil {
		t.Fatalf("после истечения бэкоффа: %v", err)
	}
	if info == nil || info.Domain != "example.crazedns.ru" {
		t.Errorf("info=%v — бэкофф не истёк, подсистема заперта навсегда", info)
	}
}

// Режим доступа: имя годится как адрес туннеля или ссылки ТОЛЬКО при прямом
// доступе (F389, F392). Полярность fail-safe — всё, что не `direct`, включая
// незнакомое и пустое, значит «через прокси NDMS, порт не пройдёт».
func TestKeenDNS_AccessGate(t *testing.T) {
	for _, tc := range []struct {
		name string
		raw  string
		want bool
	}{
		{"прямой доступ", `{"booked":"example","domain":"crazedns.ru","access":"direct"}`, true},
		{"через прокси", `{"booked":"example","domain":"crazedns.ru","access":"cloud"}`, false},
		{"режим не пришёл", `{"booked":"example","domain":"crazedns.ru"}`, false},
		{"незнакомое значение", `{"booked":"example","domain":"crazedns.ru","access":"whatever"}`, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			info := parseKeenDNS([]byte(tc.raw))
			if info == nil {
				t.Fatal("разбор вернул nil")
			}
			if got := info.DirectAccess(); got != tc.want {
				t.Errorf("DirectAccess() = %v, want %v (access=%q)", got, tc.want, info.Access)
			}
		})
	}
	// nil-приёмник — тот же ответ: вызывающий не обязан проверять сам.
	var absent *KeenDNSInfo
	if absent.DirectAccess() {
		t.Error("у отсутствующего KeenDNS прямого доступа быть не может")
	}
}

// Keep both ports for a relay which serves more than one cloud transport.
func TestKeenDNSRelayEndpointsPreservePorts(t *testing.T) {
	info := parseKeenDNS([]byte(`{"booked":"test","domain":"keenetic.pro","ttp":{"tunnel":[
		{"target-remote":"87.228.71.67:443"},
		{"target-remote":"87.228.71.67:8090"},
		{"target-remote":"[::ffff:87.228.71.67]:8090"},
		{"target-remote":"87.228.71.67:0"}
	]}}`))
	if info == nil || len(info.RelayEndpoints) != 2 ||
		info.RelayEndpoints[0].Port() != 443 || info.RelayEndpoints[1].Port() != 8090 ||
		len(info.RelayIPs) != 1 {
		t.Fatalf("unexpected relay projection: %+v", info)
	}
}

func TestKeenDNSStore_GetCloudTargets(t *testing.T) {
	t.Run("hyphenated target-list comma string", func(t *testing.T) {
		g := NewFakeGetter()
		g.SetRaw("/show/cloud", []byte(`{
			"transport": "udp",
			"target-host": "31.135.14.238:4044",
			"target-list": "31.135.14.238, 178.250.154.58, 95.213.212.50, 31.135.14.238"
		}`))
		s := NewKeenDNSStore(g, NopLogger())
		ips, err := s.GetCloudTargets(context.Background())
		if err != nil {
			t.Fatalf("GetCloudTargets err: %v", err)
		}
		want := []string{"31.135.14.238", "178.250.154.58", "95.213.212.50"}
		if len(ips) != len(want) {
			t.Fatalf("got %v, want %v", ips, want)
		}
		for i := range want {
			if ips[i] != want[i] {
				t.Fatalf("ips[%d]=%q, want %q (all=%v)", i, ips[i], want[i], ips)
			}
		}
	})

	t.Run("underscored target_list array", func(t *testing.T) {
		g := NewFakeGetter()
		g.SetRaw("/show/cloud", []byte(`{
			"target_host": "31.135.14.238",
			"target_list": ["185.162.93.96:4044", "5.35.2.42"]
		}`))
		s := NewKeenDNSStore(g, NopLogger())
		ips, err := s.GetCloudTargets(context.Background())
		if err != nil {
			t.Fatalf("GetCloudTargets err: %v", err)
		}
		want := []string{"31.135.14.238", "185.162.93.96", "5.35.2.42"}
		if len(ips) != len(want) {
			t.Fatalf("got %v, want %v", ips, want)
		}
		for i := range want {
			if ips[i] != want[i] {
				t.Fatalf("ips[%d]=%q, want %q", i, ips[i], want[i])
			}
		}
	})

	t.Run("404 backoff", func(t *testing.T) {
		g := NewFakeGetter()
		g.SetError("/show/cloud", &transport.HTTPError{Method: "GET", Path: "/show/cloud", Status: http.StatusNotFound})
		s := NewKeenDNSStore(g, NopLogger())
		ips, err := s.GetCloudTargets(context.Background())
		if err != nil || ips != nil {
			t.Fatalf("expected nil,nil on 404, got %v, %v", ips, err)
		}
		_, err = s.GetCloudTargets(context.Background())
		if err != nil {
			t.Fatalf("second call err: %v", err)
		}
		if n := g.Calls("/show/cloud"); n != 1 {
			t.Fatalf("/show/cloud called %d times, want 1 during backoff", n)
		}
	})
}

// Как #376, но для GetStatus (#1239 вернул запрос /show/rc/ndns): прошивка такого
// пути не знает — 404 и E «not found: "ndns"» в журнале NDMS на каждый вызов.
func TestKeenDNSGetStatus_OnlyQueriesShowNdns(t *testing.T) {
	g := NewFakeGetter()
	g.SetRaw("/show/ndns", []byte(`{"booked":"impod","domain":"netcraze.pro","access":"direct"}`))
	st, err := NewKeenDNSStore(g, NopLogger()).GetStatus(context.Background())
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	if st.FQDN != "impod.netcraze.pro" || st.Mode != "direct" {
		t.Fatalf("status=%+v", st)
	}
	if n := g.Calls("/show/rc/ndns"); n != 0 {
		t.Errorf("/show/rc/ndns вызван %d раз, ожидалось 0", n)
	}
}

func TestKeenDNSGetStatus_IPv6Fields(t *testing.T) {
	g := NewFakeGetter()
	g.SetRaw("/show/ndns", []byte(`{
		"booked": "myhome",
		"domain": "netcraze.pro",
		"address": " 198.51.100.10 ",
		"address6": " 2001:db8::42 ",
		"access": "direct",
		"access6": " Cloud "
	}`))
	st, err := NewKeenDNSStore(g, NopLogger()).GetStatus(context.Background())
	if err != nil {
		t.Fatalf("GetStatus: %v", err)
	}
	if st.Address != "198.51.100.10" || st.Address6 != "2001:db8::42" || st.Access6 != "cloud" {
		t.Fatalf("unexpected IPv6 status fields: %+v", st)
	}
}

func TestQueries_WANInterfaceAddressRejectsIPv6(t *testing.T) {
	ctx := context.Background()
	cases := []struct {
		name    string
		addr    string
		wantIP  string
		wantErr bool
	}{
		{name: "valid IPv4", addr: "198.51.100.10", wantIP: "198.51.100.10"},
		{name: "pure IPv6", addr: "2001:db8::1", wantErr: true},
		{name: "IPv4-mapped IPv6", addr: "::ffff:198.51.100.10", wantErr: true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			g := NewFakeGetter()
			g.SetJSON("/show/ip/route", `[{"destination":"0.0.0.0/0","gateway":"198.51.100.1","interface":"ISP"}]`)
			g.SetJSON("/show/interface/", `{"ISP":{"id":"ISP","type":"GigabitEthernet","state":"up","address":"`+tc.addr+`"}}`)
			q := NewQueries(Deps{Getter: g})
			got, err := q.WANInterfaceAddress(ctx)
			if tc.wantErr {
				if err == nil {
					t.Fatalf("expected error for %q, got %q", tc.addr, got)
				}
				return
			}
			if err != nil || got != tc.wantIP {
				t.Fatalf("got (%q, %v), want (%q, nil)", got, err, tc.wantIP)
			}
		})
	}
}
