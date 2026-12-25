package command

import (
	"context"
	"encoding/json"
	"errors"
	"reflect"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
)

const (
	sysPSK  = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
	sysVia  = `,"connect":{"via":"PPPoE0"}`
	sysPeer = `{"key":"K","comment":"WARP","preshared-key":"` + sysPSK + `","endpoint":{"address":"162.159.192.1:2408"},` +
		`"keepalive-interval":{"interval":25},"allow-ips":[{"address":"0.0.0.0","mask":"0.0.0.0"}]` + sysVia + `}`
	newEP = "162.159.192.9:2408"
	// unreadEP — с ним чтение адреса пира отказывает.
	unreadEP = "162.159.192.77:2408"
)

// refusingPoster записывает POST'ы и отвечает вложенным отказом на те, что
// отобрал refuse.
type refusingPoster struct {
	log    *[]string
	refuse func(body string) bool
}

func (p refusingPoster) Post(_ context.Context, payload any) (json.RawMessage, error) {
	b, _ := json.Marshal(payload)
	*p.log = append(*p.log, string(b))
	if p.refuse != nil && p.refuse(string(b)) {
		return json.RawMessage(`[{},{"interface":{"Wireguard5":{"wireguard":{"peer":{"status":[{"status":"error","message":"no input"}]}}}}}]`), nil
	}
	return json.RawMessage(`[{}]`), nil
}

func renew(t *testing.T, peer, endpoint string, refuse func(string) bool) (log []string, err error) {
	t.Helper()
	f := query.NewFakeNDMS(ndms.Interface{ID: "Wireguard5", Type: "Wireguard"})
	f.SetRC("Wireguard5", json.RawMessage(`{"wireguard":{"peer":[`+peer+`]}}`))
	p := refusingPoster{log: &log, refuse: refuse}
	f.OnPeerRead(func(n int) (json.RawMessage, error) {
		if endpoint == unreadEP {
			return nil, errors.New("нет такой команды")
		}
		addr := "0.0.0.0"
		if n > 1 {
			addr = "162.159.192.9"
		}
		log = append(log, "адрес "+addr)
		return json.RawMessage(`[{"public-key":"K","remote-endpoint-address":"` + addr + `"}]`), nil
	})
	c := NewWireguardCommands(p, NewSaveCoordinator(p, nil, time.Hour, time.Hour, 0, nil), query.NewQueries(query.Deps{Getter: f, Logger: query.NopLogger()}))
	err = c.RenewPeerEndpoint(context.Background(), confirmed(t, "Wireguard5"), "K", endpoint,
		func(err error) { log = append(log, "warn "+err.Error()) })
	return log, err
}

func wantLog(t *testing.T, got []string, want ...string) {
	t.Helper()
	if len(got) != len(want) {
		t.Fatalf("шагов %d, ожидалось %d:\n%s", len(got), len(want), strings.Join(got, "\n"))
	}
	for i := range want {
		var g, w any
		if json.Unmarshal([]byte(got[i]), &g) != nil || json.Unmarshal([]byte(want[i]), &w) != nil {
			g, w = got[i], want[i]
		}
		if !reflect.DeepEqual(g, w) {
			t.Fatalf("шаг %d:\n%s\nожидался:\n%s", i, got[i], want[i])
		}
	}
}

func sysCmd(peer string) string {
	return `{"interface":{"Wireguard5":{"wireguard":{"peer":[` + peer + `]}}}}`
}

// Пир системного туннеля ставится заново со всеми своими полями: PSK, привязка и
// описание — сразу, сети и keepalive — когда адрес сервера уже в ядре. Без
// привязки поля connect в rc нет, но подключить пира надо.
func TestRenewPeerEndpoint_KeepsEveryField(t *testing.T) {
	for name, tc := range map[string]struct{ peer, connect string }{
		"с привязкой":  {sysPeer, `{"via":"PPPoE0"}`},
		"без привязки": {strings.Replace(sysPeer, sysVia, "", 1), `{"via":""}`},
	} {
		t.Run(name, func(t *testing.T) {
			log, err := renew(t, tc.peer, newEP, nil)
			if err != nil {
				t.Fatal(err)
			}
			wantLog(t, log,
				"["+sysCmd(`{"key":"K","no":true}`)+","+
					sysCmd(`{"key":"K","comment":"WARP","preshared-key":"`+sysPSK+`","endpoint":{"address":"`+newEP+`"},"connect":`+tc.connect+`}`)+"]",
				"адрес 0.0.0.0", "адрес 162.159.192.9",
				"["+sysCmd(`{"key":"K","comment":"WARP","allow-ips":[{"address":"0.0.0.0","mask":"0.0.0.0"}],"keepalive-interval":{"interval":25}}`)+"]")
		})
	}
}

// Запись, снятая с KN-1810 (NDMS 5.2.2): без PSK, описания и привязки.
func TestRenewPeerEndpoint_StandForm_Renewed(t *testing.T) {
	log, err := renew(t, `{"key":"K","comment":"","endpoint":{"address":"8.39.204.237:880"},"keepalive-interval":{"interval":25},`+
		`"allow-ips":[{"address":"0.0.0.0","mask":"0.0.0.0"}]}`, newEP, nil)
	if err != nil || len(log) != 4 || !strings.Contains(log[0], `"no":true`) {
		t.Fatalf("err=%v log=%v", err, log)
	}
}

// Адрес прочитать не вышло: предупреждение, а сети всё равно уходят.
func TestRenewPeerEndpoint_AddressUnread_NotAnError(t *testing.T) {
	log, err := renew(t, sysPeer, unreadEP, nil)
	if err != nil || len(log) != 3 || log[1] != "warn роутер не отдаёт адрес пира Wireguard5: нет такой команды" || !strings.Contains(log[2], "allow-ips") {
		t.Fatalf("err=%v log=%v", err, log)
	}
}

// Пир прочитан не целиком (PSK скрыт, незнакомое поле, нет сетей) или отключён
// пользователем (включать его нельзя), сервер прежний или по IPv6 — пира не
// снимаем, меняется только endpoint.
func TestRenewPeerEndpoint_NotWhole_OnlyEndpoint(t *testing.T) {
	for name, tc := range map[string]struct{ peer, ep string }{
		"PSK скрыт":         {strings.Replace(sysPeer, sysPSK, "***", 1), newEP},
		"незнакомое поле":   {strings.Replace(sysPeer, `"key":"K"`, `"key":"K","new-field":1`, 1), newEP},
		"отключён":          {strings.Replace(sysPeer, `{"via":"PPPoE0"}`, `{"no":true}`, 1), newEP},
		"connect пуст":      {strings.Replace(sysPeer, `{"via":"PPPoE0"}`, `{}`, 1), newEP},
		"нет сетей":         {strings.Replace(sysPeer, `[{"address":"0.0.0.0","mask":"0.0.0.0"}]`, "[]", 1), newEP},
		"сервер прежний":    {sysPeer, "162.159.192.1:2408"},
		"новый сервер IPv6": {sysPeer, "[2001:db8::1]:2408"},
	} {
		t.Run(name, func(t *testing.T) {
			log, err := renew(t, tc.peer, tc.ep, nil)
			if err != nil {
				t.Fatal(err)
			}
			wantLog(t, log, sysCmd(`{"key":"K","comment":"WARP","endpoint":{"address":"`+tc.ep+`"}}`))
		})
	}
}

// Отвергнут новый пир или его сети — прежний возвращается целиком, ошибка
// наружу. Не вернулся и он — ошибка говорит об этом.
func TestRenewPeerEndpoint_Refused_RestoresOld(t *testing.T) {
	for name, tc := range map[string]struct {
		refuse func(string) bool
		steps  int
		lost   bool
	}{
		"пир":       {func(b string) bool { return strings.Contains(b, newEP) }, 2, false},
		"сети":      {func(b string) bool { return strings.Contains(b, "allow-ips") && !strings.Contains(b, "endpoint") }, 5, false},
		"и прежний": {func(string) bool { return true }, 2, true},
	} {
		t.Run(name, func(t *testing.T) {
			log, err := renew(t, sysPeer, newEP, tc.refuse)
			if err == nil || strings.Contains(err.Error(), "прежний пир не возвращён") != tc.lost {
				t.Fatalf("ошибка: %v", err)
			}
			if strings.Contains(err.Error(), sysPSK) {
				t.Fatal("PSK в тексте ошибки")
			}
			if len(log) != tc.steps {
				t.Fatalf("шаги: %v", log)
			}
			wantLog(t, log[len(log)-1:], "["+sysCmd(sysPeer)+"]")
		})
	}
}

// hungPoster — RCI завис: ответа нет, пока ждёт вызывающий.
type hungPoster struct{ n int }

func (p *hungPoster) Post(ctx context.Context, _ any) (json.RawMessage, error) {
	p.n++
	<-ctx.Done()
	return nil, ctx.Err()
}

// RCI завис: предел один на замену и один на возврат, отмена запроса их не
// обрывает.
func TestRenewPeerEndpoint_HungRCI_Bounded(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		f := query.NewFakeNDMS(ndms.Interface{ID: "Wireguard5", Type: "Wireguard"})
		f.SetRC("Wireguard5", json.RawMessage(`{"wireguard":{"peer":[`+sysPeer+`]}}`))
		p := &hungPoster{}
		c := NewWireguardCommands(p, NewSaveCoordinator(p, nil, time.Hour, time.Hour, 0, nil), query.NewQueries(query.Deps{Getter: f, Logger: query.NopLogger()}))
		iface := confirmed(t, "Wireguard5")
		ctx, cancel := context.WithTimeout(context.Background(), time.Second)
		defer cancel()
		start := time.Now()
		err := c.RenewPeerEndpoint(ctx, iface, "K", newEP, func(error) {})
		if took := time.Since(start); err == nil || p.n != 2 || took != 2*renewPeerLimit {
			t.Fatalf("POST'ов %d за %s: %v", p.n, took, err)
		}
	})
}

func TestRenewPeerEndpoint_NoPeer_NoPosts(t *testing.T) {
	log, err := renew(t, strings.Replace(sysPeer, `"key":"K"`, `"key":"OTHER"`, 1), newEP, nil)
	if err == nil || len(log) != 0 {
		t.Fatalf("err=%v log=%v", err, log)
	}
}
