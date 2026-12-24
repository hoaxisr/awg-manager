package api

import (
	"context"
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/managed"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Карточка сервера отдаёт чужие привязки ACL интерфейса (foreignAcls): наш
// AWGM_ вычтен службой, `_WEBADMIN_` показывается — с #879 мы его не снимаем,
// и предупреждение на карточке заменило снятие.
func TestManagedList_ForeignACLs(t *testing.T) {
	_, store, _, _, svc := newServersNATHarness(t) // см. правку возврата харнесса
	if err := store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard1", Address: "10.66.66.1", Mask: "255.255.255.0", ListenPort: 51820,
	}); err != nil {
		t.Fatal(err)
	}
	h := NewManagedServerHandler(svc, nil)
	rr := httptest.NewRecorder()
	h.List(rr, httptest.NewRequest(http.MethodGet, "/api/managed-servers", nil))
	var env struct {
		Data []struct {
			ForeignAcls []string `json:"foreignAcls"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil || len(env.Data) != 1 {
		t.Fatalf("ответ: %v %s", err, rr.Body.String())
	}
	// AWGM_ — наш, вычтен службой; остальные показываем как есть.
	if want := []string{"GUEST_ACL", "_WEBADMIN_Wireguard1"}; !slices.Equal(env.Data[0].ForeignAcls, want) {
		t.Fatalf("foreignAcls = %v, want %v", env.Data[0].ForeignAcls, want)
	}
}

// Без чужих привязок (пустой список после вычета наших) поле опускается
// целиком — omitempty, а не пустой массив.
func TestManagedList_NoForeignACLs_OmitsField(t *testing.T) {
	_, store, _, _, svc := newServersNATHarness(t)
	// Wireguard2 уже есть в running-config харнесса (для NAT-тестов), но без
	// каких-либо `ip access-group … in` — список чужих привязок пуст.
	if err := store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard2", Address: "10.77.77.1", Mask: "255.255.255.0", ListenPort: 51821,
	}); err != nil {
		t.Fatal(err)
	}
	h := NewManagedServerHandler(svc, nil)
	rr := httptest.NewRecorder()
	h.List(rr, httptest.NewRequest(http.MethodGet, "/api/managed-servers", nil))
	if strings.Contains(rr.Body.String(), "foreignAcls") {
		t.Fatalf("foreignAcls не должен появляться без чужих ACL: %s", rr.Body.String())
	}
}

// Панель собирает .conf и сама (ConfGeneratorModal), поэтому имя KeenDNS в ответе
// обязано совпадать с адресом, который ставит генератор, а в облачном режиме — не
// годиться в .conf там же, где его не берёт генератор.
// Мутации: читать имя мимо KeenDNSName; не заполнять признак прямого доступа.
func TestManagedList_KeenDNSMatchesConf(t *testing.T) {
	for access, direct := range map[string]bool{"direct": true, "cloud": false} {
		t.Run(access, func(t *testing.T) {
			fg := query.NewFakeGetter()
			fg.SetJSON("/show/interface/", `{"Wireguard1":{"id":"Wireguard1","type":"Wireguard","wireguard":{"public-key":"SRV","peer":[]}}}`)
			fg.SetRC("Wireguard1", `{"wireguard":{"asc":{"jc":"0"}}}`)
			fg.SetRaw("/show/ndns", []byte(`{"booked":"router","domain":"keenetic.link","access":"`+access+`"}`))
			queries := query.NewQueries(query.Deps{Getter: fg, Logger: query.NopLogger()})
			store := storage.NewSettingsStore(t.TempDir())
			if _, err := store.Load(); err != nil {
				t.Fatal(err)
			}
			if err := store.AddManagedServer(storage.ManagedServer{InterfaceName: "Wireguard1", Address: "10.0.0.1",
				Mask: "255.255.255.0", ListenPort: 51820, Policy: "none",
				Peers: []storage.ManagedPeer{{PublicKey: "PUB", PrivateKey: "PRIV", TunnelIP: "10.0.0.2/32", DNS: "10.0.0.1", Enabled: true}}}); err != nil {
				t.Fatal(err)
			}
			svc := managed.New(&natPoster{}, nil, queries, nil, store, slog.New(slog.DiscardHandler), nil)
			h := NewManagedServerHandler(svc, nil)

			for name, rr := range map[string]*httptest.ResponseRecorder{
				"список": perform(h.List, http.MethodGet, "/api/managed-servers", ""),
				"один":   perform(h.Subtree, http.MethodGet, "/api/managed-servers/Wireguard1", ""),
			} {
				body := rr.Body.String()
				if !strings.Contains(body, `"keenDnsDomain":"router.keenetic.link"`) || strings.Contains(body, `"keenDnsDirect":true`) != direct {
					t.Errorf("%s: %s", name, body)
				}
			}
			if !direct {
				// Дальше генератор спросил бы внешний IP — сети в тесте нет.
				if host := managed.ClientEndpointHost(context.Background(), queries, ""); host != "" {
					t.Errorf("облачное имя ушло в .conf: %q", host)
				}
				return
			}
			conf, err := svc.GenerateConf(context.Background(), "Wireguard1", "PUB", "")
			if err != nil {
				t.Fatal(err)
			}
			if !strings.Contains(conf, "Endpoint = router.keenetic.link:51820\n") {
				t.Errorf("Endpoint в .conf не имя KeenDNS:\n%s", conf)
			}
		})
	}
}

// Сигнатура пира доезжает до UI: карточка сервера отдаёт i1..i5 и профиль,
// приватный ключ при этом не утекает.
func TestToManagedServerResponse_PeerCarriesSignature(t *testing.T) {
	sv := &storage.ManagedServer{InterfaceName: "Wireguard1", Peers: []storage.ManagedPeer{
		{PublicKey: "P", PrivateKey: "secret", I1: "<b 0x01>", I2: "<r 3>", SignatureProfile: "stun"},
	}}
	resp := toManagedServerResponse(sv, nil)
	p := resp.Peers[0]
	if p.I1 != "<b 0x01>" || p.I2 != "<r 3>" || p.SignatureProfile != "stun" {
		t.Fatalf("%+v", p)
	}
	raw, err := json.Marshal(resp)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(raw), "secret") {
		t.Fatal("приватный ключ не должен утекать")
	}
	if !strings.Contains(string(raw), `"signatureProfile":"stun"`) {
		t.Fatalf("json: %s", raw)
	}
}
