package nwg

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

// Ответ KN-1810 (5.02, 23.12.2026) на `up` при занятом адресе: отказ лежит в
// interface.up.status[], верх элемента чист.
const upConflictReply = `{"interface":{"up":{"status":[{"status":"error","code":"72220686",
	"ident":"Network::Interface::Ip","message":"\"Wireguard0\": network 10.2.0.2/32 conflicts with interface \"Wireguard2\"."}]}}}`

const upOKReply = `{"interface":{"up":{"status":[{"status":"message","code":"72155286",
	"ident":"Network::Interface::Base","message":"\"Wireguard0\": interface is up."}]}}}`

// replyUp — батч с `up` получает reply на последнем элементе, прочие — {}.
func replyUp(reply string) func(string) (string, bool) {
	return func(body string) (string, bool) {
		var cmds []json.RawMessage
		if !strings.Contains(body, `"up":true`) || json.Unmarshal([]byte(body), &cmds) != nil {
			return "", false
		}
		return "[" + strings.Repeat("{},", len(cmds)-1) + reply + "]", true
	}
}

func conflictStored() *storage.AWGTunnel {
	st := nwgStored(awgObfuscatedIface())
	st.Interface.Address = "10.2.0.2/32"
	st.Interface.DNS = "10.2.0.1"
	return st
}

// F1046: роутер отказал в `up` — адрес держит другой интерфейс. Запуск обязан
// отказать и назвать его, а записанный DNS снять: интерфейс выключен.
// Мутации: «без разбора status[] в postUpBatch» → err nil; «без addressInUse»
// → нет имени; «без SyncDNS» → DNS не снят.
func TestNwg_Start_AddressInUse(t *testing.T) {
	o, _, poster, f, srv := newLifecycleOperator(t, true, false)
	f.Add(ndms.Interface{ID: "Wireguard2", Type: "Wireguard", Description: "Proton"})
	f.SetDetail("Wireguard0", json.RawMessage(`{"link":"down","summary":{"layer":{"conf":"disabled"}},
		"conflict":{"interface":"Wireguard2","address":"10.2.0.2","mask":"255.255.255.255","elapsed":0}}`))
	srv.respond = replyUp(upConflictReply)

	err := o.Start(context.Background(), conflictStored())
	if !errors.Is(err, tunnel.ErrAddressInUse) {
		t.Fatalf("err = %v, ждали ErrAddressInUse", err)
	}
	for _, want := range []string{"10.2.0.2", "«Proton» (Wireguard2)"} {
		if !strings.Contains(err.Error(), want) {
			t.Errorf("в отказе нет %q: %v", want, err)
		}
	}
	if o.queries.Interfaces.ClaimOwnConf("Wireguard0", "running") {
		t.Error("кредит conf=running остался после отказа up")
	}
	var set, cleared bool
	for _, p := range poster.list() {
		if !strings.Contains(p, "10.2.0.1") {
			continue
		}
		if strings.Contains(p, `"no":true`) {
			cleared = set
		} else {
			set = true
		}
	}
	if !set || !cleared {
		t.Errorf("DNS: записан=%v, снят после отказа=%v: %v", set, cleared, poster.list())
	}
}

// Отказ `up` без конфликта в записи — отказ с текстом роутера, а не выдумка
// про адрес. Обычный ответ со status:"message" — успех.
func TestNwg_Start_UpReply(t *testing.T) {
	o, _, _, _, srv := newLifecycleOperator(t, true, false)
	srv.respond = replyUp(upConflictReply)
	err := o.Start(context.Background(), conflictStored())
	if err == nil || errors.Is(err, tunnel.ErrAddressInUse) || !strings.Contains(err.Error(), "conflicts with interface") {
		t.Fatalf("err = %v, ждали текст роутера", err)
	}

	o, _, _, _, srv = newLifecycleOperator(t, true, false)
	srv.respond = replyUp(upOKReply)
	if err := o.Start(context.Background(), conflictStored()); err != nil {
		t.Fatalf("успешный up принят за отказ: %v", err)
	}
}
