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
// Мутации: «без разбора status[] в postUpBatch» → err nil; «без AddressConflict»
// → нет имени; «без SyncDNS» → DNS не снят.
func TestNwg_Start_AddressInUse(t *testing.T) {
	o, _, poster, f, srv := newLifecycleOperator(t, true, false)
	f.Add(ndms.Interface{ID: "Wireguard2", Type: "Wireguard", Description: "Proton"})
	srv.respond = replyUp(upConflictReply)

	err := o.Start(context.Background(), conflictStored())
	if !errors.Is(err, tunnel.ErrAddressInUse) {
		t.Fatalf("err = %v, ждали ErrAddressInUse", err)
	}
	for _, want := range []string{"10.2.0.2/32", "«Proton» (Wireguard2)"} {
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

// Отказ `up` о другом — текст роутера, даже если в записи висит прежний
// конфликт: поле conflict остаётся и после того, как держатель выключен.
// Обычный ответ со status:"message" — успех.
func TestNwg_Start_UpReply(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, false)
	f.SetDetail("Wireguard0", json.RawMessage(`{"link":"down","summary":{"layer":{"conf":"disabled"}},
		"conflict":{"interface":"Wireguard2","address":"10.2.0.2","mask":"255.255.255.255","elapsed":16}}`))
	srv.respond = replyUp(`{"interface":{"up":{"status":[{"status":"error","message":"system failed"}]}}}`)
	err := o.Start(context.Background(), conflictStored())
	if err == nil || errors.Is(err, tunnel.ErrAddressInUse) || !strings.Contains(err.Error(), "system failed") {
		t.Fatalf("err = %v, ждали текст роутера", err)
	}

	o, _, _, _, srv = newLifecycleOperator(t, true, false)
	srv.respond = replyUp(upOKReply)
	if err := o.Start(context.Background(), conflictStored()); err != nil {
		t.Fatalf("успешный up принят за отказ: %v", err)
	}
}

// Отказали и соседний элемент батча, и сам `up`: причина — адрес, кредит грани
// снят. Мутация: разбирать up только при err == nil → красный.
func TestNwg_Start_NeighbourAndUpRefused(t *testing.T) {
	o, _, _, _, srv := newLifecycleOperator(t, true, false)
	srv.respond = func(body string) (string, bool) {
		if !strings.Contains(body, `"up":true`) {
			return "", false
		}
		return `[{"status":"error","message":"no such peer"},{},` + upConflictReply + `]`, true
	}
	if err := o.Start(context.Background(), conflictStored()); !errors.Is(err, tunnel.ErrAddressInUse) {
		t.Fatalf("err = %v, ждали ErrAddressInUse", err)
	}
	if o.queries.Interfaces.ClaimOwnConf("Wireguard0", "running") {
		t.Error("кредит conf=running остался после отказа up")
	}
}

// Путь awg_proxy: отказ `up` снимает слот — иначе он держал бы порт и место.
func TestNwg_StartProxy_AddressInUse_DropsSlot(t *testing.T) {
	o, stub, _, _, srv := newLifecycleOperator(t, false, false)
	o.kmod.isLoadedFn = func() bool { return true }
	stub.version = ExpectedKmodVersion
	srv.respond = replyUp(upConflictReply)
	if err := o.Start(context.Background(), conflictStored()); !errors.Is(err, tunnel.ErrAddressInUse) {
		t.Fatalf("err = %v, ждали ErrAddressInUse", err)
	}
	var added bool
	for _, w := range stub.writes {
		added = added || w.path == "/proc/awg_proxy/add"
	}
	if !added || stub.listBody != "" {
		t.Fatalf("слот: заведён=%v, остался %q", added, stub.listBody)
	}
}

// Путь обфускатора: отказ `up` гасит релей и возвращает прежний адрес сервера.
func TestNwg_StartObfuscated_AddressInUse_StopsRelay(t *testing.T) {
	withObfDirs(t)
	o, _, _, _, srv := newLifecycleOperator(t, true, false)
	fr := newFakeObfRunner()
	o.SetObfuscator(fr)
	srv.respond = replyUp(upConflictReply)
	st := obfStored()
	st.NWGIndex = 0
	st.ResolvedEndpointIP = "198.51.100.1"
	if err := o.Start(context.Background(), st); !errors.Is(err, tunnel.ErrAddressInUse) {
		t.Fatalf("err = %v, ждали ErrAddressInUse", err)
	}
	if fr.Alive(st.ID) {
		t.Error("релей остался после отказа запуска")
	}
	if got := o.GetTrackedEndpointIP(st.ID); got != "198.51.100.1" {
		t.Errorf("адрес сервера = %q, ждали прежний", got)
	}
}

// Stop с отказом `up:false` доводит остановку до конца: слот и DNS сняты.
func TestNwg_Stop_DownRefused_StillCleans(t *testing.T) {
	o, stub, poster, _, srv := newLifecycleOperator(t, false, false)
	if _, err := o.kmod.AddTunnel("awg0", defaultCfg()); err != nil {
		t.Fatal(err)
	}
	srv.respond = func(body string) (string, bool) {
		return `[{"interface":{"up":{"status":[{"status":"error","message":"system failed"}]}}}]`, strings.Contains(body, `"up":false`)
	}
	if err := o.Stop(context.Background(), conflictStored()); err != nil {
		t.Fatal(err)
	}
	if stub.listBody != "" {
		t.Errorf("слот остался: %q", stub.listBody)
	}
	if !poster.has(`"no":true`) {
		t.Errorf("DNS не снят: %v", poster.list())
	}
}
