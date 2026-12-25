package command

import (
	"context"
	"encoding/json"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
)

const (
	sysPSK  = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
	sysPeer = `{"key":"K","comment":"WARP","preshared-key":"` + sysPSK + `","endpoint":{"address":"162.159.192.1:2408"},` +
		`"allow-ips":[{"address":"0.0.0.0","mask":"0.0.0.0"}],"keepalive-interval":{"interval":25},"connect":{"via":"PPPoE0"}}`
	newEP = "162.159.192.9:2408"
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
	c := NewWireguardCommands(p, NewSaveCoordinator(p, nil, time.Hour, time.Hour, 0, nil), query.NewQueries(query.Deps{Getter: f, Logger: query.NopLogger()}))
	err = c.RenewPeerEndpoint(context.Background(), confirmed(t, "Wireguard5"), "K", endpoint,
		func(context.Context) { log = append(log, "wg set") })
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

// Пир системного туннеля ставится заново со всеми своими полями: PSK, сети,
// привязка, описание. keepalive — после адреса в ядре.
func TestRenewPeerEndpoint_KeepsEveryField(t *testing.T) {
	log, err := renew(t, sysPeer, newEP, nil)
	if err != nil {
		t.Fatal(err)
	}
	full := strings.NewReplacer("162.159.192.1:2408", newEP, `"keepalive-interval":{"interval":25},`, "").Replace(sysPeer)
	wantLog(t, log,
		"["+sysCmd(`{"key":"K","no":true}`)+","+sysCmd(full)+"]",
		"wg set",
		"["+sysCmd(`{"key":"K","comment":"WARP","keepalive-interval":{"interval":25}}`)+"]")
}

// Пир прочитан не целиком (PSK скрыт, незнакомое поле, нет привязки), сервер
// прежний или по IPv6 — пира не снимаем, меняется только endpoint.
func TestRenewPeerEndpoint_NotWhole_OnlyEndpoint(t *testing.T) {
	for name, tc := range map[string]struct{ peer, ep string }{
		"PSK скрыт":         {strings.Replace(sysPeer, sysPSK, "***", 1), newEP},
		"незнакомое поле":   {strings.Replace(sysPeer, `"key":"K"`, `"key":"K","new-field":1`, 1), newEP},
		"нет connect":       {strings.Replace(sysPeer, `,"connect":{"via":"PPPoE0"}`, "", 1), newEP},
		"connect выключен":  {strings.Replace(sysPeer, `{"via":"PPPoE0"}`, "false", 1), newEP},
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

// Новый пир отвергнут — прежний возвращается целиком, ошибка наружу. Не
// вернулся и он — ошибка говорит об этом.
func TestRenewPeerEndpoint_Refused_RestoresOld(t *testing.T) {
	for _, both := range []bool{false, true} {
		log, err := renew(t, sysPeer, newEP, func(body string) bool { return both || strings.Contains(body, newEP) })
		if err == nil || strings.Contains(err.Error(), "прежний пир не возвращён") != both {
			t.Fatalf("both=%v: %v", both, err)
		}
		if strings.Contains(err.Error(), sysPSK) {
			t.Fatal("PSK в тексте ошибки")
		}
		if len(log) != 2 {
			t.Fatalf("шаги: %v", log)
		}
		wantLog(t, log[1:], "["+sysCmd(sysPeer)+"]")
	}
}

func TestRenewPeerEndpoint_NoPeer_NoPosts(t *testing.T) {
	log, err := renew(t, strings.Replace(sysPeer, `"key":"K"`, `"key":"OTHER"`, 1), newEP, nil)
	if err == nil || len(log) != 0 {
		t.Fatalf("err=%v log=%v", err, log)
	}
}
