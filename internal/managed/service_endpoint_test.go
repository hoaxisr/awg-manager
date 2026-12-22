package managed

import (
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

const badEndpointWithPort = "203.0.113.42:51821"

// endpointLine — строка Endpoint клиентского файла.
func endpointLine(t *testing.T, conf string) string {
	t.Helper()
	for _, line := range strings.Split(conf, "\n") {
		if v, ok := strings.CutPrefix(line, "Endpoint = "); ok {
			return v
		}
	}
	t.Fatalf("нет строки Endpoint:\n%s", conf)
	return ""
}

// stubKeenDNS отдаёт сервису заданный ответ /show/ndns.
func stubKeenDNS(svc *Service, raw string) {
	fg := query.NewFakeGetter()
	fg.SetRaw("/show/ndns", []byte(raw))
	svc.queries.KeenDNS = query.NewKeenDNSStore(fg, query.NopLogger())
}

const keenDNSDirect = `{"booked":"router","domain":"keenetic.link","access":"direct"}`

// F1036: порядок источников — явный хост → заданный у сервера → имя KeenDNS,
// и IPv6 всегда в скобках: иначе `host:port` клиент не разберёт.
func TestGenerateConf_EndpointSources(t *testing.T) {
	for _, tc := range []struct {
		name, explicit, stored, want string
	}{
		{"явный хост старше всех", "198.51.100.7", "vpn.example.org", "198.51.100.7:51820"},
		{"явный IPv6", "2001:db8::7", "", "[2001:db8::7]:51820"},
		{"заданный старше KeenDNS", "", "vpn.example.org", "vpn.example.org:51820"},
		{"заданный IPv6", "", "2001:db8::1", "[2001:db8::1]:51820"},
		{"имя KeenDNS при прямом доступе", "", "", "router.keenetic.link:51820"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			svc, store, _ := newCreateTestService(t)
			stubKeenDNS(svc, keenDNSDirect)
			if err := store.AddManagedServer(storage.ManagedServer{InterfaceName: "Wireguard1", Address: "10.0.0.1",
				Mask: "255.255.255.0", ListenPort: 51820, Endpoint: tc.stored, Policy: "none",
				Peers: []storage.ManagedPeer{{PublicKey: "PUB", PrivateKey: "PRIV", TunnelIP: "10.0.0.2/32", Enabled: true}}}); err != nil {
				t.Fatal(err)
			}
			conf, err := svc.GenerateConf(context.Background(), "Wireguard1", "PUB", tc.explicit)
			if err != nil {
				t.Fatal(err)
			}
			if got := endpointLine(t, conf); got != tc.want {
				t.Errorf("Endpoint = %q, нужно %q", got, tc.want)
			}
		})
	}
}

// Адрес для клиентов и DNS уходят в .conf дословно — негодное отвергаем до
// первой команды на роутер.
func TestCreate_RejectsBadEndpointAndDNS(t *testing.T) {
	for name, mut := range map[string]func(*CreateServerRequest){
		"endpoint с портом":  func(r *CreateServerRequest) { r.Endpoint = badEndpointWithPort },
		"endpoint не хост":   func(r *CreateServerRequest) { r.Endpoint = "not a host" },
		"DNS именем":         func(r *CreateServerRequest) { r.DNS = "dns.example.com" },
		"DNS второй строкой": func(r *CreateServerRequest) { r.DNS = "1.1.1.1\nPostUp = id" },
	} {
		t.Run(name, func(t *testing.T) {
			svc, store, _ := newCreateTestService(t)
			req := CreateServerRequest{Address: "10.9.0.1", Mask: "24", ListenPort: 51830}
			mut(&req)
			if _, err := svc.Create(context.Background(), req); err == nil {
				t.Fatal("создание прошло")
			}
			if posts := svc.transport.(*recordingPoster).posts; len(posts) != 0 {
				t.Errorf("до отказа ушли команды: %v", posts)
			}
			if n := len(store.GetManagedServers()); n != 0 {
				t.Errorf("серверов в записи: %d", n)
			}
		})
	}
}

func TestCreate_StoresCanonicalEndpointAndDNS(t *testing.T) {
	svc, store, _ := newCreateTestService(t)
	off := false
	if _, err := svc.Create(context.Background(), CreateServerRequest{Address: "10.9.0.1", Mask: "24", ListenPort: 51830,
		Endpoint: " vpn.example.org ", DNS: "9.9.9.9,2001:DB8::53", GenerateASC: &off}); err != nil {
		t.Fatal(err)
	}
	sv := store.GetManagedServers()[0]
	if sv.Endpoint != "vpn.example.org" || sv.DNS != "9.9.9.9, 2001:db8::53" {
		t.Errorf("endpoint=%q dns=%q", sv.Endpoint, sv.DNS)
	}
}

// Правка: новое негодное значение отвергается до команд на роутер, а уже
// сохранённое (прежний пример API нёс порт) не мешает менять остальное.
func TestUpdate_EndpointAndDNSValidation(t *testing.T) {
	str := func(s string) *string { return &s }
	newSvc := func(t *testing.T) (*Service, *storage.SettingsStore) {
		svc, store, _ := newCreateTestService(t)
		if err := store.AddManagedServer(storage.ManagedServer{InterfaceName: "Wireguard1", Address: "10.0.0.1",
			Mask: "255.255.255.0", ListenPort: 51820, Endpoint: badEndpointWithPort, DNS: "dns.old", Policy: "none"}); err != nil {
			t.Fatal(err)
		}
		return svc, store
	}
	base := UpdateServerRequest{Address: "10.0.0.1", Mask: "24", ListenPort: 51821}

	for name, mut := range map[string]func(*UpdateServerRequest){
		"endpoint": func(r *UpdateServerRequest) { r.Endpoint = str("198.51.100.1:1") },
		"DNS":      func(r *UpdateServerRequest) { r.DNS = str("dns.example.com") },
	} {
		t.Run("негодное новое: "+name, func(t *testing.T) {
			svc, store := newSvc(t)
			req := base
			mut(&req)
			if err := svc.Update(context.Background(), "Wireguard1", req); err == nil {
				t.Fatal("правка прошла")
			}
			if posts := svc.transport.(*recordingPoster).posts; len(posts) != 0 {
				t.Errorf("до отказа ушли команды: %v", posts)
			}
			if sv, _ := store.GetManagedServerByID("Wireguard1"); sv.ListenPort != 51820 {
				t.Errorf("запись изменена: %+v", sv)
			}
		})
	}

	t.Run("сохранённое негодное не мешает", func(t *testing.T) {
		svc, store := newSvc(t)
		req := base
		req.Endpoint, req.DNS = str(badEndpointWithPort), str("dns.old")
		if err := svc.Update(context.Background(), "Wireguard1", req); err != nil {
			t.Fatal(err)
		}
		if sv, _ := store.GetManagedServerByID("Wireguard1"); sv.ListenPort != 51821 {
			t.Errorf("порт не сменился: %+v", sv)
		}
	})

	t.Run("пустое снимает", func(t *testing.T) {
		svc, store := newSvc(t)
		req := base
		req.Endpoint, req.DNS = str(""), str("")
		if err := svc.Update(context.Background(), "Wireguard1", req); err != nil {
			t.Fatal(err)
		}
		if sv, _ := store.GetManagedServerByID("Wireguard1"); sv.Endpoint != "" || sv.DNS != "" {
			t.Errorf("endpoint=%q dns=%q", sv.Endpoint, sv.DNS)
		}
	})
}

func TestNormalizeEndpointHost(t *testing.T) {
	for in, want := range map[string]string{
		"": "", "  ": "",
		" 203.0.113.42 ":            "203.0.113.42",
		"2001:db8::1":               "2001:db8::1",
		"[2001:db8::1]":             "2001:db8::1", // скобки ставит генератор .conf
		"router.keenetic.pro":       "router.keenetic.pro",
		"vpn.xn--e1afmkfd.xn--p1ai": "vpn.xn--e1afmkfd.xn--p1ai",
	} {
		if got, err := NormalizeEndpointHost(in); err != nil || got != want {
			t.Errorf("NormalizeEndpointHost(%q) = %q, %v; нужно %q", in, got, err, want)
		}
	}
	for _, in := range []string{"not a host!", "bad..domain", badEndpointWithPort, "vpn.example.com:51820",
		"[2001:db8::1]:51820", "[2001:db8::1", "[203.0.113.42]", "999.999.999.999", "vpn.xn--"} {
		if _, err := NormalizeEndpointHost(in); !errors.Is(err, ErrInvalidEndpointHost) {
			t.Errorf("NormalizeEndpointHost(%q): err=%v, нужен отказ", in, err)
		}
	}
}

// Файл бэкапа — ввод пользователя: негодный адрес или DNS из него в запись не
// попадает (уходит в .conf дословно), сервер восстанавливается с пояснением.
func TestRestore_DropsBadEndpointAndDNS(t *testing.T) {
	sv := driftedServer("")
	sv.Endpoint, sv.DNS = badEndpointWithPort, "1.1.1.1\nPostUp = id"
	sv.Peers = []storage.ManagedPeer{{PublicKey: validPrivateKey(9), PrivateKey: validPrivateKey(8), TunnelIP: "10.40.0.2/32", Enabled: true, DNS: "dns.example.com"}}
	s, store, _, _, _ := newDriftService(t, nil)
	out := s.Restore(context.Background(), []ManagedServerExport{sv}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}
	for _, want := range []string{"адрес для подключения", "DNS", "обфускации"} {
		if !strings.Contains(out[0].Warning, want) {
			t.Errorf("итог не называет %q: %q", want, out[0].Warning)
		}
	}
	got, _ := store.GetManagedServerByID("Wireguard0")
	if got.Endpoint != "" || got.DNS != "" || len(got.Peers) != 1 || got.Peers[0].DNS != "" {
		t.Errorf("негодное значение записано: endpoint=%q dns=%q peers=%+v", got.Endpoint, got.DNS, got.Peers)
	}
	if sv.Peers[0].DNS != "dns.example.com" {
		t.Error("изменён срез вызывающего")
	}
}
