package api

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// ASC сервера лежит в настройках (F1035) и несёт ключ защиты заголовков: ни
// один ответ о сервере его не отдаёт. Исключение — файл бэкапа, он и нужен
// для переноса сервера целиком.
func TestManagedServerASC_NotInResponses(t *testing.T) {
	const secret = "hpkey-test-GGGG="
	sh, store, _, _, svc := newServersNATHarness(t)
	if err := store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard7", Address: "10.66.66.1", Mask: "255.255.255.0", ListenPort: 51820,
		Peers: []storage.ManagedPeer{}, ASC: json.RawMessage(ascWithKey(secret)),
	}); err != nil {
		t.Fatal(err)
	}
	h := NewManagedServerHandler(svc, nil)
	h.SetServersHandler(sh)
	sh.SetManagedHandler(h)
	b := NewManagedServerBackupHandler(svc)

	get := func(call http.HandlerFunc) string {
		rr := httptest.NewRecorder()
		call(rr, httptest.NewRequest(http.MethodGet, "/", nil))
		if rr.Code != http.StatusOK || !strings.Contains(rr.Body.String(), "Wireguard7") {
			t.Fatalf("ответ %d: %s", rr.Code, rr.Body.String())
		}
		return rr.Body.String()
	}
	for name, call := range map[string]http.HandlerFunc{
		"список":    h.List,
		"карточка":  func(w http.ResponseWriter, r *http.Request) { h.Get(w, r, "Wireguard7") },
		"снимок":    sh.writeAll,
		"пропавшие": b.Drift,
	} {
		if body := get(call); strings.Contains(body, secret) || strings.Contains(body, `"asc"`) {
			t.Errorf("%s отдаёт ASC сервера: %s", name, body)
		}
	}
	// Списку пропавших хватает имени: остальное баннер не показывает.
	if body, want := get(b.Drift), `"drift":[{"interfaceName":"Wireguard7"}]`; !strings.Contains(body, want) {
		t.Errorf("пропавшие: %s, нужно %s", body, want)
	}

	// Интерфейса нет, живой ASC не прочитать — в файл идут параметры из записи,
	// и предупреждать о потере нечего: предупреждение одно — о ключе.
	const noKey = `"warnings":[{"interfaceName":"Wireguard7","message":"нет приватного ключа, из этой копии сервер не восстановить"}]`
	if body := get(b.Export); !strings.Contains(body, secret) || !strings.Contains(body, noKey) {
		t.Errorf("бэкап без сохранённого ASC: %s", body)
	}

	// Нет параметров и в записи — они потеряны, о чём и сказано.
	if err := store.UpdateManagedServer("Wireguard7", func(s *storage.ManagedServer) error {
		s.ASC, s.PrivateKey = nil, "K"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	const noASC = `"warnings":[{"interfaceName":"Wireguard7","message":"параметры обфускации не вошли в копию, сервер восстановится без них"}]`
	if body := get(b.Export); !strings.Contains(body, noASC) {
		t.Errorf("бэкап без параметров обфускации: %s", body)
	}
}

func ascWithKey(key string) string {
	return `{"jc":4,"jmin":10,"jmax":50,"s1":15,"s2":25,"s3":35,"s4":45,"h1":"5","h2":"6","h3":"7","h4":"8","header-protection-key":"` + key + `"}`
}
