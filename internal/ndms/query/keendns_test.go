package query

import (
	"context"
	"net/http"
	"net/netip"
	"slices"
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

// Форма ответа /show/cloud — с роутера 5.02, адреса документационные.
func TestKeenDNSStore_GetCloudTargets(t *testing.T) {
	g := NewFakeGetter()
	g.SetError("/show/cloud", &transport.HTTPError{Method: "GET", Path: "/show/cloud", Status: http.StatusNotFound})
	s := NewKeenDNSStore(g, NopLogger())
	if _, err := s.GetCloudTargets(context.Background()); err == nil {
		t.Fatal("404 принят за пустой список")
	}

	// Сразу после 404 — свежее чтение, без паузы.
	g.SetError("/show/cloud", nil)
	g.SetRaw("/show/cloud", []byte(`{"agent":{"service":{"state":"ACTIVE","transport":"udp","target_list":"203.0.113.1, 203.0.113.2","target_host":"203.0.113.3","target_port":"4044"},"domain":"example.io"}}`))
	got, err := s.GetCloudTargets(context.Background())
	want := []netip.Addr{netip.MustParseAddr("203.0.113.1"), netip.MustParseAddr("203.0.113.2"), netip.MustParseAddr("203.0.113.3")}
	if err != nil || !slices.Equal(got, want) {
		t.Fatalf("адреса %v, ошибка %v; ждали %v", got, err, want)
	}

	// Пустой target_list — адресов нет, это ответ.
	g.SetRaw("/show/cloud", []byte(`{"agent":{"service":{"state":"DISABLED","target_list":""}}}`))
	if got, err := s.GetCloudTargets(context.Background()); err != nil || len(got) != 0 {
		t.Errorf("пустой список: %v, %v", got, err)
	}
	// Нечитаемый ответ — ошибка источника, а не «адресов нет».
	for _, raw := range []string{`{"agent":`, `{}`, `{"agent":{"domain":"example.io"}}`, `{"agent":{"service":{"state":"ACTIVE"}}}`, `{"agent":{"service":{"target_list":["203.0.113.1"]}}}`} {
		g.SetRaw("/show/cloud", []byte(raw))
		if got, err := s.GetCloudTargets(context.Background()); err == nil {
			t.Errorf("%s принят за ответ: %v", raw, got)
		}
	}
}

func TestKeenDNSGetFresh_BadAnswerIsError(t *testing.T) {
	g := NewFakeGetter()
	s := NewKeenDNSStore(g, NopLogger())
	g.SetRaw("/show/ndns", []byte(`{"booked":`))
	if _, err := s.GetFresh(context.Background()); err == nil {
		t.Error("битый ответ принят за «реле нет»")
	}
	g.SetRaw("/show/ndns", []byte(`{}`)) // имя не зарегистрировано
	if info, err := s.GetFresh(context.Background()); err != nil || info != nil {
		t.Errorf("без имени: %+v, %v", info, err)
	}
}

// Свежее чтение не попадает под паузу после 404 и саму паузу не меняет.
func TestKeenDNSGetFresh_IgnoresAbsentBackoff(t *testing.T) {
	g := NewFakeGetter()
	g.SetError("/show/ndns", &transport.HTTPError{Method: "GET", Path: "/show/ndns", Status: http.StatusNotFound})
	s := NewKeenDNSStore(g, NopLogger())
	ctx := context.Background()
	if _, err := s.GetFresh(ctx); err == nil {
		t.Fatal("404 принят за «реле нет»")
	}
	if s.absentNow() {
		t.Error("свежее чтение поставило паузу остальным")
	}
	_, _ = s.Get(ctx) // ставит паузу

	g.SetError("/show/ndns", nil)
	g.SetRaw("/show/ndns", []byte(`{"booked":"example","domain":"example.io","ttp":{"tunnel":[{"target-remote":"203.0.113.4:443"}]}}`))
	info, err := s.GetFresh(ctx)
	if err != nil || info == nil || !slices.Equal(info.RelayIPs, []string{"203.0.113.4"}) {
		t.Fatalf("info=%+v err=%v", info, err)
	}
	if cached, _ := s.Get(ctx); cached != nil {
		t.Errorf("кэш остальных потребителей изменился: %+v", cached)
	}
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
