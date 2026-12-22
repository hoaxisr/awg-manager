package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/managed"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/signature"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/netif"
)

func TestPeerTunnelIPInUse(t *testing.T) {
	server := &ndms.WireguardServer{
		Peers: []ndms.WireguardServerPeer{
			{PublicKey: "A=", AllowedIPs: []string{"10.0.0.20/32"}},
			{PublicKey: "B=", AllowedIPs: []string{"10.0.0.3/32"}},
		},
	}
	tests := []struct {
		name     string
		tunnelIP string
		want     bool
	}{
		// Regression: "10.0.0.2" is a string prefix of "10.0.0.20" but a
		// distinct host — the old HasPrefix check wrongly reported it in use.
		{"prefix-overlap is free", "10.0.0.2/32", false},
		{"exact match is in use", "10.0.0.20/32", true},
		{"other exact match in use", "10.0.0.3/32", true},
		{"unrelated free", "10.0.0.99/32", false},
		{"invalid input is not in use", "garbage", false},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if got := peerTunnelIPInUse(server, tt.tunnelIP, nil); got != tt.want {
				t.Errorf("peerTunnelIPInUse(%q) = %v, want %v", tt.tunnelIP, got, tt.want)
			}
		})
	}
	// У пира с записью адрес берётся из неё: allow-ips A= говорят 10.0.0.20, запись — 10.0.0.50.
	stored := func(pub string) string {
		if pub == "A=" {
			return "10.0.0.50"
		}
		return ""
	}
	if !peerTunnelIPInUse(server, "10.0.0.50/32", stored) || peerTunnelIPInUse(server, "10.0.0.20/32", stored) {
		t.Fatal("запись пира обязана перекрывать эвристику по allow-ips")
	}
}

// peerFixturePubKey — публичный ключ, который отдаёт шов genKeyPair в тестах ниже.
// AddServerPeer проверяет его isValidWGKey (44 символа base64 → 32 байта), поэтому
// литерал обязан быть валидным по форме.
const peerFixturePubKey = "AB/CD+EF" + "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" + "="

// stubPeerKeygen подменяет швы генерации ключей: без этого AddServerPeer
// зовёт /opt/bin/wg на хосте.
func stubPeerKeygen(t *testing.T) {
	t.Helper()
	oldPair, oldPSK := genKeyPair, genPSK
	genKeyPair = func(context.Context) (string, string, error) {
		return "PRIV-fixture", peerFixturePubKey, nil
	}
	genPSK = func(context.Context) (string, error) { return "PSK-fixture", nil }
	t.Cleanup(func() { genKeyPair, genPSK = oldPair, oldPSK })
}

func postServerPeer(t *testing.T, h *ServersHandler, body string) *httptest.ResponseRecorder {
	t.Helper()
	req := httptest.NewRequest(http.MethodPost, "/api/servers/Wireguard0/peers", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.AddServerPeer(rr, req, "Wireguard0")
	return rr
}

// Швы обязаны по умолчанию указывать на прод-генераторы: подмена дефолта
// обёрткой означала бы, что прод ходит не туда, куда тест думает.
func TestServerPeerSeams_DefaultToProduction(t *testing.T) {
	if reflect.ValueOf(genKeyPair).Pointer() != reflect.ValueOf(managed.GenerateKeyPair).Pointer() {
		t.Fatal("genKeyPair по умолчанию обязан быть managed.GenerateKeyPair")
	}
	if reflect.ValueOf(genPSK).Pointer() != reflect.ValueOf(managed.GeneratePresharedKey).Pointer() {
		t.Fatal("genPSK по умолчанию обязан быть managed.GeneratePresharedKey")
	}
}

// Успешное добавление: сгенерированные ключи уходят и в payload NDMS, и в
// стор секретов, публикация ровно одна.
func TestServersHandler_AddServerPeer_StoresSecretAndPublishes(t *testing.T) {
	h, store, poster, p, _ := newServersNATHarness(t)
	stubPeerKeygen(t)

	rr := postServerPeer(t, h, `{"description":"Phone","tunnelIP":"10.9.0.7/32"}`)
	if rr.Code != 200 {
		t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
	}
	joined := strings.Join(poster.snapshot(), "\n")
	for _, want := range []string{
		`"key":"` + peerFixturePubKey + `"`,
		`"preshared-key":"PSK-fixture"`,
		`"comment":"Phone"`,
		`"address":"10.9.0.7"`,
		// Пир добавляется сразу включённым: без connect:true запись легла бы в
		// конфиг роутера мёртвой, и клиент не подключился бы молча.
		`"connect":true`,
	} {
		if !strings.Contains(joined, want) {
			t.Fatalf("в payload NDMS нет %s:\n%s", want, joined)
		}
	}
	sec, ok := store.GetServerPeerSecret("Wireguard0", peerFixturePubKey)
	// Сигнатура — предмет TestServersHandler_AddServerPeer_GeneratesSignature;
	// здесь сверяем ключевой материал, чтобы тест не переписывался при каждом
	// изменении генератора.
	if !ok || sec.PrivateKey != "PRIV-fixture" || sec.PresharedKey != "PSK-fixture" ||
		sec.Description != "Phone" || sec.TunnelIP != "10.9.0.7/32" {
		t.Fatalf("секрет = %+v (ok=%v)", sec, ok)
	}
	if got, want := p.invalidated(), []string{"servers/server-peer-added"}; !reflect.DeepEqual(got, want) {
		t.Fatalf("публикации = %v, want %v", got, want)
	}
}

// Отказ NDMS: секрет обязан быть записан ДО обращения к роутеру (иначе
// приватный ключ принятого пира терялся бы навсегда) и снят после отказа
// (иначе в сторе копился бы мусор под ключами, которых на роутере нет).
func TestServersHandler_AddServerPeer_RollsBackSecretOnNDMSRefusal(t *testing.T) {
	h, store, poster, p, _ := newServersNATHarness(t)
	stubPeerKeygen(t)

	secretVisibleDuringRCI := false
	poster.setFailOn(func(payload string) error {
		if !strings.Contains(payload, `"peer"`) {
			return nil
		}
		_, secretVisibleDuringRCI = store.GetServerPeerSecret("Wireguard0", peerFixturePubKey)
		return errors.New("router refused")
	})

	rr := postServerPeer(t, h, `{"description":"Phone","tunnelIP":"10.9.0.7/32"}`)
	if got := decodeJSONBody(t, rr)["code"]; got != "ADD_PEER_FAILED" {
		t.Fatalf("code = %v, want ADD_PEER_FAILED (body=%s)", got, rr.Body.String())
	}
	if !secretVisibleDuringRCI {
		t.Fatal("на момент запроса к роутеру секрет обязан уже лежать в сторе")
	}
	if _, ok := store.GetServerPeerSecret("Wireguard0", peerFixturePubKey); ok {
		t.Fatal("после отказа NDMS секрет обязан быть откачен")
	}
	if pub := p.invalidated(); len(pub) != 0 {
		t.Fatalf("на отказе публикаций быть не должно: %v", pub)
	}
}

// Отказ генерации ключей: ни RCI, ни секрета, ни публикации.
func TestServersHandler_AddServerPeer_KeygenFailureStopsBeforeRCI(t *testing.T) {
	h, store, poster, p, _ := newServersNATHarness(t)
	stubPeerKeygen(t)
	genKeyPair = func(context.Context) (string, string, error) {
		return "", "", errors.New("awg genkey: boom")
	}

	rr := postServerPeer(t, h, `{"description":"Phone","tunnelIP":"10.9.0.7/32"}`)
	if got := decodeJSONBody(t, rr)["code"]; got != "KEYGEN_FAILED" {
		t.Fatalf("code = %v, want KEYGEN_FAILED (body=%s)", got, rr.Body.String())
	}
	if _, ok := store.GetServerPeerSecret("Wireguard0", peerFixturePubKey); ok {
		t.Fatal("секрет не должен появиться при отказе генерации")
	}
	if posts, pub := poster.snapshot(), p.invalidated(); len(posts) != 0 || len(pub) != 0 {
		t.Fatalf("posts=%v pub=%v", posts, pub)
	}
}

// Тот же исход у второго генератора: PSK — отдельный вызов со своей веткой
// ошибки, и её снятие уводило бы пира на роутер с пустым preshared-key.
func TestServersHandler_AddServerPeer_PSKFailureStopsBeforeRCI(t *testing.T) {
	h, store, poster, p, _ := newServersNATHarness(t)
	stubPeerKeygen(t)
	genPSK = func(context.Context) (string, error) {
		return "", errors.New("awg genpsk: boom")
	}

	rr := postServerPeer(t, h, `{"description":"Phone","tunnelIP":"10.9.0.7/32"}`)
	if got := decodeJSONBody(t, rr)["code"]; got != "KEYGEN_FAILED" {
		t.Fatalf("code = %v, want KEYGEN_FAILED (body=%s)", got, rr.Body.String())
	}
	if _, ok := store.GetServerPeerSecret("Wireguard0", peerFixturePubKey); ok {
		t.Fatal("секрет не должен появиться при отказе генерации PSK")
	}
	if posts, pub := poster.snapshot(), p.invalidated(); len(posts) != 0 || len(pub) != 0 {
		t.Fatalf("posts=%v pub=%v", posts, pub)
	}
}

// Фикстура обязана проходить isValidWGKey: AddServerPeer теперь отвергает
// сгенерированный ключ битой формы, и невалидный литерал уводил бы тесты
// успешного пути в отказ вместо успеха.
func TestPeerFixturePubKey_IsValidWGKey(t *testing.T) {
	if !isValidWGKey(peerFixturePubKey) {
		t.Fatalf("фикстура %q не проходит isValidWGKey", peerFixturePubKey)
	}
}

// Шов keygen отдал битый ключ (укороченный base64) — пир НЕ уходит в NDMS и секрет не
// сохраняется: раньше такой ключ доезжал до роутера и стора без проверки.
func TestServersHandler_AddServerPeer_RejectsMalformedGeneratedKey(t *testing.T) {
	h, store, poster, p, _ := newServersNATHarness(t)
	stubPeerKeygen(t)
	oldPair := genKeyPair
	genKeyPair = func(context.Context) (string, string, error) {
		return "PRIV-fixture", "PUB-fixture-0000000000000000000000000=", nil
	}
	t.Cleanup(func() { genKeyPair = oldPair })

	rr := postServerPeer(t, h, `{"tunnelIP":"10.9.0.2/32","description":"phone"}`)
	if rr.Code != http.StatusBadRequest || decodeJSONBody(t, rr)["code"] != "KEYGEN_FAILED" {
		t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
	}
	if got := poster.snapshot(); len(got) != 0 {
		t.Fatalf("RCI POST при битом ключе: %v", got)
	}
	if _, ok := store.GetServerPeerSecret("Wireguard0", "PUB-fixture-0000000000000000000000000="); ok {
		t.Fatal("секрет битого ключа сохранён")
	}
	if inv := p.invalidated(); len(inv) != 0 {
		t.Fatalf("публикации при отказе: %v", inv)
	}
}

// newServersPeerHarness — как newServersNATHarness, но с журналом приложения и
// (при seedPeer) с пиром peerFixturePubKey уже в /show/interface/: FakeGetter
// статичен, пир, добавленный через AddServerPeer, в списке не появится.
func newServersPeerHarness(t *testing.T, seedPeer bool) (*ServersHandler, *storage.SettingsStore, *natPoster, *busProbe, *appLogSpy) {
	t.Helper()
	peers, rc := "", `{}`
	if seedPeer {
		peers = `,"wireguard":{"peer":[{"public-key":"` + peerFixturePubKey + `","comment":"phone"}]}`
		// Правка по ключу проверяет наличие пира свежим rc.
		rc = `{"wireguard":{"peer":[{"key":"` + peerFixturePubKey + `","comment":"phone"}]}}`
	}
	fg := query.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"Wireguard0":{"id":"Wireguard0","type":"Wireguard","description":"Wireguard VPN Server","state":"up","link":"up","address":"10.9.0.1","mask":"255.255.255.0"`+peers+`}}`)
	// Обогащение списка серверов читает rc каждого: без него List — ошибка (F510).
	fg.SetRC("Wireguard0", rc)
	// Удаление пира снимает маршруты с его меткой по свежему чтению (#713).
	fg.SetJSON("/show/rc/ip/route", `[]`)
	fg.SetJSON("/show/running-config", `{"message":["interface PPPoE0","    ip global 32767","!"]}`)
	queries := query.NewQueries(query.Deps{Getter: fg, Logger: query.NopLogger()})
	poster := &natPoster{}
	store := storage.NewSettingsStore(t.TempDir())
	if _, err := store.Load(); err != nil {
		t.Fatal(err)
	}
	spy := &appLogSpy{}
	h := NewServersHandler(queries, store, nil, spy)
	h.SetCommands(ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  poster,
		Queries: queries,
		Save:    ndmscommand.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil),
	}))
	p := newBusProbe(t)
	h.SetEventBus(p.bus())
	return h, store, poster, p, spy
}

func deleteServerPeer(t *testing.T, h *ServersHandler, pubkey string) *httptest.ResponseRecorder {
	t.Helper()
	req := httptest.NewRequest(http.MethodDelete, "/api/servers/Wireguard0/peers/"+pubkey, nil)
	rr := httptest.NewRecorder()
	h.DeleteServerPeer(rr, req, "Wireguard0", pubkey)
	return rr
}

func toggleServerPeer(t *testing.T, h *ServersHandler, pubkey string, enabled bool) *httptest.ResponseRecorder {
	t.Helper()
	body := `{"enabled":false}`
	if enabled {
		body = `{"enabled":true}`
	}
	req := httptest.NewRequest(http.MethodPost, "/api/servers/Wireguard0/peers/"+pubkey+"/toggle", strings.NewReader(body))
	rr := httptest.NewRecorder()
	h.ToggleServerPeer(rr, req, "Wireguard0", pubkey)
	return rr
}

// breakStoreWrites делает любую запись стора отказной, не трогая хост: файл
// settings.json подменяется непустым каталогом, на который rename отказывает.
func breakStoreWrites(t *testing.T, store *storage.SettingsStore) {
	t.Helper()
	path := filepath.Join(store.DataDir(), "settings.json")
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(path, "busy"), 0o755); err != nil {
		t.Fatal(err)
	}
}

// NDMS отверг пира, а откат секрета не смог записать стор — отказ отката раньше
// терялся под `_ =`; теперь он в журнале приложения, ответ остаётся ADD_PEER_FAILED.
func TestServersHandler_AddServerPeer_RollbackFailureIsLogged(t *testing.T) {
	h, store, poster, _, spy := newServersPeerHarness(t, false)
	stubPeerKeygen(t)
	poster.setFailOn(func(payload string) error {
		if strings.Contains(payload, `"peer"`) {
			breakStoreWrites(t, store)
			return errors.New("ndms refused")
		}
		return nil
	})
	rr := postServerPeer(t, h, `{"tunnelIP":"10.9.0.2/32","description":"phone"}`)
	if rr.Code != http.StatusBadRequest || decodeJSONBody(t, rr)["code"] != "ADD_PEER_FAILED" {
		t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
	}
	want := "warn|add-peer|rollback of stranded secret failed: "
	if len(spy.entries) != 1 || !strings.HasPrefix(spy.entries[0], want) {
		t.Fatalf("журнал = %v, ждали префикс %q", spy.entries, want)
	}
}

// Пир снят с роутера, но секрет не удалился из стора — ответ 200 (пира на роутере
// уже нет, отказывать нечем), отказ виден в журнале, а не под `_ =`.
func TestServersHandler_DeleteServerPeer_SecretDeleteFailureIsLogged(t *testing.T) {
	h, store, poster, p, spy := newServersPeerHarness(t, true)
	if err := store.SetServerPeerSecret("Wireguard0", peerFixturePubKey, storage.ServerPeerSecret{PrivateKey: "PRIV-fixture"}); err != nil {
		t.Fatal(err)
	}
	poster.setFailOn(func(payload string) error {
		if strings.Contains(payload, `"no":true`) {
			breakStoreWrites(t, store)
		}
		return nil
	})
	rr := deleteServerPeer(t, h, peerFixturePubKey)
	if rr.Code != http.StatusOK {
		t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
	}
	want := "warn|delete-peer|peer removed from router but its secret stayed in store: "
	if len(spy.entries) != 1 || !strings.HasPrefix(spy.entries[0], want) {
		t.Fatalf("журнал = %v, ждали префикс %q", spy.entries, want)
	}
	if got := p.invalidated(); len(got) != 1 || got[0] != "servers/server-peer-deleted" {
		t.Fatalf("публикации = %v", got)
	}
}

// harnessServerID — имя сервера, которое сеет newServersPeerHarness/newServersNATHarness.
const harnessServerID = "Wireguard0"

func putServerPeer(t *testing.T, h *ServersHandler, pubkey, body string) *httptest.ResponseRecorder {
	t.Helper()
	req := httptest.NewRequest(http.MethodPut, "/api/servers/"+harnessServerID+"/peers/"+pubkey, strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.UpdateServerPeer(rr, req, harnessServerID, pubkey)
	return rr
}

// Сигнатура принадлежит пиру (CONTEXT.md «Сигнатура AWG»): новый пир
// системного сервера получает её сразу, дефолтным профилем.
func TestServersHandler_AddServerPeer_GeneratesSignature(t *testing.T) {
	h, store, _, _, _ := newServersPeerHarness(t, false)
	stubPeerKeygen(t)

	rr := postServerPeer(t, h, `{"description":"phone","tunnelIP":"10.9.0.2/32"}`)
	if rr.Code != http.StatusOK {
		t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
	}
	sec, ok := store.GetServerPeerSecret(harnessServerID, peerFixturePubKey)
	if !ok || sec.SignatureProfile != signature.DefaultProfile || !strings.HasPrefix(sec.I1, "<b 0xc") || sec.I2 != "" {
		t.Fatalf("секрет-сигнатура = %+v (ok=%v)", sec, ok)
	}
}

// PUT без поля signature сигнатуру не трогает; с полем — заменяет все пять
// и канонизирует профиль; мусорный профиль и переросшая сигнатура отвергаются
// ДО обращения к роутеру.
func TestServersHandler_UpdateServerPeer_SignatureOptionalAndValidated(t *testing.T) {
	h, store, _, _, _ := newServersPeerHarness(t, true)
	if err := store.SetServerPeerSecret(harnessServerID, peerFixturePubKey, storage.ServerPeerSecret{
		PrivateKey: "k", TunnelIP: "10.9.0.2/32", I1: "<b 0x01>", SignatureProfile: "dns",
	}); err != nil {
		t.Fatal(err)
	}

	if rr := putServerPeer(t, h, peerFixturePubKey, `{"description":"phone"}`); rr.Code != http.StatusOK {
		t.Fatalf("PUT без signature: code=%d body=%s", rr.Code, rr.Body.String())
	}
	sec, _ := store.GetServerPeerSecret(harnessServerID, peerFixturePubKey)
	if sec.I1 != "<b 0x01>" || sec.SignatureProfile != "dns" {
		t.Fatalf("PUT без signature изменил сигнатуру: %+v", sec)
	}

	body := `{"description":"phone","signature":{"profile":" SIP ","i1":"<b 0x02>","i2":"<rc 3>","i3":"","i4":"","i5":""}}`
	if rr := putServerPeer(t, h, peerFixturePubKey, body); rr.Code != http.StatusOK {
		t.Fatalf("PUT с signature: code=%d body=%s", rr.Code, rr.Body.String())
	}
	sec, _ = store.GetServerPeerSecret(harnessServerID, peerFixturePubKey)
	if sec.I1 != "<b 0x02>" || sec.I2 != "<rc 3>" || sec.SignatureProfile != "sip" {
		t.Fatalf("сигнатура после PUT = %+v", sec)
	}

	rr := putServerPeer(t, h, peerFixturePubKey, `{"description":"phone","signature":{"profile":"tls","i1":"<b 0x03>"}}`)
	if rr.Code != http.StatusBadRequest || decodeJSONBody(t, rr)["code"] != "INVALID_SIGNATURE_PROFILE" {
		t.Fatalf("неизвестный профиль: code=%d body=%s", rr.Code, rr.Body.String())
	}

	huge := `{"description":"phone","signature":{"profile":"sip","i1":"` + strings.Repeat("a", 9000) + `"}}`
	rr = putServerPeer(t, h, peerFixturePubKey, huge)
	if rr.Code != http.StatusBadRequest || decodeJSONBody(t, rr)["code"] != "SIGNATURE_TOO_LARGE" {
		t.Fatalf("переросшая сигнатура: code=%d body=%s", rr.Code, rr.Body.String())
	}

	sec, _ = store.GetServerPeerSecret(harnessServerID, peerFixturePubKey)
	if sec.I1 != "<b 0x02>" || sec.SignatureProfile != "sip" {
		t.Fatalf("отвергнутый PUT изменил сигнатуру: %+v", sec)
	}
}

// Пир без локального секрета (создан в веб-интерфейсе Keenetic): сигнатуре
// негде жить — запись отвергается, обычная правка описания работает как
// работала. Секрет без приватного ключа не заводим.
func TestServersHandler_UpdateServerPeer_SignatureWithoutSecret(t *testing.T) {
	h, store, _, _, _ := newServersPeerHarness(t, true)

	body := `{"description":"phone","signature":{"profile":"sip","i1":"<b 0x02>"}}`
	rr := putServerPeer(t, h, peerFixturePubKey, body)
	if rr.Code != http.StatusBadRequest || decodeJSONBody(t, rr)["code"] != "NO_PEER_SECRET" {
		t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
	}
	if _, ok := store.GetServerPeerSecret(harnessServerID, peerFixturePubKey); ok {
		t.Fatal("отказ завёл секрет без приватного ключа")
	}

	if rr := putServerPeer(t, h, peerFixturePubKey, `{"description":"laptop"}`); rr.Code != http.StatusOK {
		t.Fatalf("PUT без signature: code=%d body=%s", rr.Code, rr.Body.String())
	}
}

// newServerConfHarness — минимальный обработчик для прямых проверок сборщика
// .conf: из RCI нужен только снимок ASC интерфейса.
func newServerConfHarness(t *testing.T, ascJSON string, ndnsJSON ...string) *ServersHandler {
	t.Helper()
	fg := query.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"`+harnessServerID+`":{"id":"`+harnessServerID+`","type":"Wireguard"}}`)
	fg.SetRC(harnessServerID, `{"wireguard":{"asc":`+ascJSON+`}}`)
	// KeenDNS по умолчанию не настроен: Endpoint собирается по WAN.
	if len(ndnsJSON) > 0 {
		fg.SetRaw("/show/ndns", []byte(ndnsJSON[0]))
	}
	queries := query.NewQueries(query.Deps{Getter: fg, Logger: query.NopLogger()})
	store := storage.NewSettingsStore(t.TempDir())
	if _, err := store.Load(); err != nil {
		t.Fatal(err)
	}
	return NewServersHandler(queries, store, nil, &appLogSpy{})
}

// Сигнатура пира уходит в .conf только когда у сервера есть ASC (Jc > 0):
// без обфускации это обычный WireGuard, и строки I клиент не поймёт. Байты
// берутся из секрета ПИРА, а не из ASC-параметров интерфейса.
func TestServersHandler_GenerateServerPeerConf_SignatureFromPeerAndOnlyWithASC(t *testing.T) {
	sec := storage.ServerPeerSecret{
		PrivateKey: "PRIV", TunnelIP: "10.9.0.2/32",
		I1: "<b 0x01>", I3: "<r 8>", SignatureProfile: "dns",
	}

	t.Run("с ASC", func(t *testing.T) {
		// i1 интерфейса намеренно чужой: в конфиг обязана попасть сигнатура пира.
		h := newServerConfHarness(t, `{"jc":"3","jmin":"8","jmax":"80","s1":"18","s2":"22","h1":"1","h2":"2","h3":"3","h4":"4","i1":"<b 0xdead>"}`)

		server := &ndms.WireguardServer{ID: harnessServerID, ListenPort: 51820, MTU: 1420}
		conf, err := h.generateServerPeerConf(context.Background(), server, peerFixturePubKey, sec, "1.2.3.4")
		if err != nil {
			t.Fatalf("generateServerPeerConf: %v", err)
		}
		for _, want := range []string{"Jc = 3\n", "I1 = <b 0x01>\n", "I3 = <r 8>\n"} {
			if !strings.Contains(conf, want) {
				t.Fatalf("в конфиге нет %q:\n%s", want, conf)
			}
		}
		for _, unwanted := range []string{"0xdead", "I2 ="} {
			if strings.Contains(conf, unwanted) {
				t.Fatalf("в конфиге лишнее %q:\n%s", unwanted, conf)
			}
		}
	})

	t.Run("без ASC", func(t *testing.T) {
		h := newServerConfHarness(t, `{"jc":"0"}`)

		server := &ndms.WireguardServer{ID: harnessServerID, ListenPort: 51820, MTU: 1420}
		conf, err := h.generateServerPeerConf(context.Background(), server, peerFixturePubKey, sec, "1.2.3.4")
		if err != nil {
			t.Fatalf("generateServerPeerConf: %v", err)
		}
		for _, unwanted := range []string{"Jc =", "I1 ="} {
			if strings.Contains(conf, unwanted) {
				t.Fatalf("сервер без ASC получил %q:\n%s", unwanted, conf)
			}
		}
	})
}

// ASC сервера не прочитались — .conf не отдаётся: файл без строк Jc/H1…
// выглядит правильным, а клиент с обфускацией не подключится (F549).
func TestServersHandler_GenerateServerPeerConf_ASCReadFailure(t *testing.T) {
	fg := query.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"`+harnessServerID+`":{"id":"`+harnessServerID+`","type":"Wireguard"}}`)
	fg.SetError("/show/rc/interface/", errors.New("rci down"))
	queries := query.NewQueries(query.Deps{Getter: fg, Logger: query.NopLogger()})
	store := storage.NewSettingsStore(t.TempDir())
	if _, err := store.Load(); err != nil {
		t.Fatal(err)
	}
	h := NewServersHandler(queries, store, nil, &appLogSpy{})

	server := &ndms.WireguardServer{ID: harnessServerID, ListenPort: 51820, MTU: 1420}
	sec := storage.ServerPeerSecret{PrivateKey: "PRIV", TunnelIP: "10.9.0.2/32"}
	conf, err := h.generateServerPeerConf(context.Background(), server, peerFixturePubKey, sec, "1.2.3.4")
	if err == nil {
		t.Fatalf("сбой чтения ASC проглочен, отдан конфиг:\n%s", conf)
	}
	if conf != "" {
		t.Fatalf("при ошибке конфиг не пуст:\n%s", conf)
	}
}

// Резолвер пира WG-сервера роутера: свой → LAN-адрес роутера → строки нет.
// Зашитого `1.1.1.1, 8.8.8.8` тут больше нет (#933): абонент ходил в туннель, а
// имена резолвил у Cloudflare с Google — мимо роутера и мимо всех его правил.
func TestServersHandler_GenerateServerPeerConf_DNSChain(t *testing.T) {
	for _, tc := range []struct {
		name     string
		peerDNS  string
		routerIP string
		want     string // "" — строки DNS быть не должно
	}{
		{"свой у пира", "9.9.9.9", "192.168.1.1", "DNS = 9.9.9.9"},
		{"LAN-адрес роутера", "", "192.168.1.1", "DNS = 192.168.1.1"},
		{"роутер не определился", "", "", ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			old := netif.RouterLANIP
			netif.RouterLANIP = func(string) string { return tc.routerIP }
			t.Cleanup(func() { netif.RouterLANIP = old })

			h := newServerConfHarness(t, `{"jc":"0"}`)
			server := &ndms.WireguardServer{ID: harnessServerID, ListenPort: 51820, MTU: 1420}
			sec := storage.ServerPeerSecret{PrivateKey: "PRIV", TunnelIP: "10.9.0.2/32", DNS: tc.peerDNS}

			conf, err := h.generateServerPeerConf(context.Background(), server, peerFixturePubKey, sec, "1.2.3.4")
			if err != nil {
				t.Fatalf("generateServerPeerConf: %v", err)
			}
			if strings.Contains(conf, "1.1.1.1") || strings.Contains(conf, "8.8.8.8") {
				t.Errorf("зашитый публичный резолвер вернулся в файл:\n%s", conf)
			}
			if tc.want == "" {
				if strings.Contains(conf, "DNS =") {
					t.Errorf("резолвера нет — строки быть не должно:\n%s", conf)
				}
				return
			}
			if !strings.Contains(conf, tc.want) {
				t.Errorf("нет %q:\n%s", tc.want, conf)
			}
		})
	}
}

// Резолвер пира доезжает до секрета при создании и переживает правку; имя
// хоста отвергается тем же правилом, что у managed (своей копии правила нет).
func TestServersHandler_ServerPeerDNS_StoredValidatedAndSurfaced(t *testing.T) {
	t.Run("создание сохраняет", func(t *testing.T) {
		h, store, _, _, _ := newServersNATHarness(t)
		stubPeerKeygen(t)
		rr := postServerPeer(t, h, `{"description":"Phone","tunnelIP":"10.9.0.7/32","dns":"192.168.1.1, 9.9.9.9"}`)
		if rr.Code != 200 {
			t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
		}
		sec, ok := store.GetServerPeerSecret("Wireguard0", peerFixturePubKey)
		if !ok || sec.DNS != "192.168.1.1, 9.9.9.9" {
			t.Fatalf("DNS в секрете = %q (ok=%v)", sec.DNS, ok)
		}
	})

	t.Run("имя хоста отвергается", func(t *testing.T) {
		h, store, _, _, _ := newServersNATHarness(t)
		stubPeerKeygen(t)
		rr := postServerPeer(t, h, `{"description":"Phone","tunnelIP":"10.9.0.7/32","dns":"dns.example.org"}`)
		if rr.Code == 200 {
			t.Fatalf("имя хоста в DNS обязано быть отвергнуто: %s", rr.Body.String())
		}
		if !strings.Contains(rr.Body.String(), "INVALID_PEER_DNS") {
			t.Errorf("код отказа обязан называть причину: %s", rr.Body.String())
		}
		// Отказ обязан быть чистым: пира на роутере нет, секрета в сторе нет.
		if _, ok := store.GetServerPeerSecret("Wireguard0", peerFixturePubKey); ok {
			t.Error("после отказа валидации секрет остался в сторе")
		}
	})
}

// Правка резолвера у пира без секрета обязана быть ОТКАЗОМ, а не тишиной:
// хранить значение негде, а ответ «обновлено» уверял бы в обратном. Пустое
// значение при этом законно — им правят описание чужого пира.
func TestServersHandler_UpdateServerPeer_DNSWithoutSecret(t *testing.T) {
	h, _, _, _, _ := newServersPeerHarness(t, true)

	rr := putServerPeer(t, h, peerFixturePubKey, `{"description":"phone","dns":"9.9.9.9"}`)
	if rr.Code != http.StatusBadRequest || decodeJSONBody(t, rr)["code"] != "NO_PEER_SECRET" {
		t.Fatalf("правка DNS без секрета обязана быть отвергнута: code=%d body=%s", rr.Code, rr.Body.String())
	}

	// Пустое значение — законно: им правят описание чужого пира, снимать нечего.
	if rr := putServerPeer(t, h, peerFixturePubKey, `{"description":"laptop"}`); rr.Code != http.StatusOK {
		t.Fatalf("PUT без dns: code=%d body=%s", rr.Code, rr.Body.String())
	}
}

// Резолвер переживает правку соседних полей: семантика «прислали → присвоили»
// касается ТОЛЬКО присланного значения, а модалка шлёт dns всегда.
func TestServersHandler_UpdateServerPeer_DNSSurvivesDescriptionEdit(t *testing.T) {
	h, store, _, _, _ := newServersPeerHarness(t, true)
	if err := store.SetServerPeerSecret(harnessServerID, peerFixturePubKey, storage.ServerPeerSecret{
		PrivateKey: "k", TunnelIP: "10.9.0.2/32", DNS: "9.9.9.9",
	}); err != nil {
		t.Fatal(err)
	}

	if rr := putServerPeer(t, h, peerFixturePubKey,
		`{"description":"laptop","tunnelIP":"10.9.0.2/32","dns":"9.9.9.9"}`); rr.Code != http.StatusOK {
		t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
	}
	sec, _ := store.GetServerPeerSecret(harnessServerID, peerFixturePubKey)
	if sec.DNS != "9.9.9.9" || sec.Description != "laptop" {
		t.Fatalf("секрет = %+v", sec)
	}
}

// Имя KeenDNS годится Endpoint'ом ТОЛЬКО при прямом доступе: в прочих режимах
// оно ведёт на прокси NDMS, который проксирует HTTP, а не порт WireGuard, —
// конфигурация выглядит правильной и не подключается (F392).
func TestServersHandler_ResolveServerEndpoint_KeenDNSOnlyWhenDirect(t *testing.T) {
	for _, tc := range []struct {
		name string
		ndns string
		want string
	}{
		{"прямой доступ — имя", `{"booked":"router","domain":"keenetic.link","access":"direct"}`, "router.keenetic.link"},
		{"через прокси — не имя", `{"booked":"router","domain":"keenetic.link","access":"cloud"}`, ""},
		{"режим не пришёл — не имя", `{"booked":"router","domain":"keenetic.link"}`, ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			h := newServerConfHarness(t, `{"jc":"0"}`, tc.ndns)
			got, err := h.resolveServerEndpoint(context.Background(), harnessServerID)
			if tc.want != "" {
				if err != nil || got != tc.want {
					t.Fatalf("endpoint=%q err=%v, want %q", got, err, tc.want)
				}
				return
			}
			// Не-direct обязан уйти на измеренный WAN: в тесте его взять
			// неоткуда, поэтому важно лишь одно — имя НЕ подставлено.
			if got == "router.keenetic.link" {
				t.Fatalf("имя подставлено при access=%q", tc.ndns)
			}
		})
	}
}

// W2-P5 п.10: проверка адреса и serverSubnetOf считают подсеть из одного места.
func TestValidateServerPeerTunnelIP(t *testing.T) {
	h := &ServersHandler{}
	srv := &ndms.WireguardServer{Address: "10.9.0.1", Mask: "255.255.255.0"}
	for ip, want := range map[string]string{
		"10.9.0.2/32":   "",
		"10.9.1.2/32":   "not in server subnet 10.9.0.0/24",
		"10.9.0.1/32":   "server's own address",
		"10.9.0.0/32":   "network address",
		"10.9.0.255/32": "broadcast address",
		"10.9.0.2":      "invalid tunnel IP",
		"10.9.0.2/24":   "must be a host address", // F296: на роутер уходит голый хост
	} {
		err := h.validateServerPeerTunnelIP(srv, ip)
		if want == "" && err != nil || want != "" && (err == nil || !strings.Contains(err.Error(), want)) {
			t.Errorf("%s: err = %v, want %q", ip, err, want)
		}
	}
	// Подсеть неизвестна — проверить не с чем: отказ (F1037).
	if err := h.validateServerPeerTunnelIP(&ndms.WireguardServer{}, "10.9.1.2/32"); err == nil {
		t.Error("адрес принят при неизвестной подсети сервера")
	}
}

// F296: пир, записанный до проверки маски с /24, остаётся правимым — форма
// эхом шлёт сохранённый адрес, и правка описания не упирается в маску. Новый
// адрес с не-хостовой маской отвергается.
func TestServersHandler_UpdateServerPeer_LegacyMaskEditable(t *testing.T) {
	h, store, _, _, _ := newServersPeerHarness(t, true)
	if err := store.SetServerPeerSecret(harnessServerID, peerFixturePubKey, storage.ServerPeerSecret{
		PrivateKey: "k", TunnelIP: "10.9.0.2/24",
	}); err != nil {
		t.Fatal(err)
	}
	if rr := putServerPeer(t, h, peerFixturePubKey, `{"description":"phone2","tunnelIP":"10.9.0.2/24"}`); rr.Code != http.StatusOK {
		t.Fatalf("правка описания у пира с /24: code=%d body=%s", rr.Code, rr.Body.String())
	}
	if rr := putServerPeer(t, h, peerFixturePubKey, `{"description":"phone2","tunnelIP":"10.9.0.3/24"}`); rr.Code != http.StatusBadRequest {
		t.Fatalf("новый адрес с /24: code=%d body=%s", rr.Code, rr.Body.String())
	}
	// Тот же хост, маска хоста — старый /24 чинится до /32.
	if rr := putServerPeer(t, h, peerFixturePubKey, `{"description":"phone2","tunnelIP":"10.9.0.2/32"}`); rr.Code != http.StatusOK {
		t.Fatalf("починка /24 → /32: code=%d body=%s", rr.Code, rr.Body.String())
	}
	if sec, _ := store.GetServerPeerSecret(harnessServerID, peerFixturePubKey); sec.TunnelIP != "10.9.0.2/32" {
		t.Fatalf("в записи %q, ждали 10.9.0.2/32", sec.TunnelIP)
	}
	// Тот же хост, /24 поверх /32 — мимо проверки адреса в запись не попадает.
	putServerPeer(t, h, peerFixturePubKey, `{"description":"phone2","tunnelIP":"10.9.0.2/24"}`)
	if sec, _ := store.GetServerPeerSecret(harnessServerID, peerFixturePubKey); sec.TunnelIP != "10.9.0.2/32" {
		t.Fatalf("/24 доехал до записи мимо проверки: %q", sec.TunnelIP)
	}
}

// Выключенный сервер: `show interface` отдаёт его без address и mask (стенд
// 5.2) — подсеть берётся из конфигурации, пир добавляется. Нет её и там —
// отказ: проверить адрес не с чем.
func TestAddServerPeer_DisabledServer(t *testing.T) {
	for name, tc := range map[string]struct {
		rc   string
		code int
	}{
		"адрес в конфигурации": {`{"ip":{"address":{"address":"172.16.6.1","mask":"255.255.255.0"}}}`, http.StatusOK},
		"адреса нет нигде":     {`{"ip":{}}`, http.StatusBadRequest},
	} {
		t.Run(name, func(t *testing.T) {
			stubPeerKeygen(t)
			fg := query.NewFakeGetter()
			fg.SetJSON("/show/interface/", `{"Wireguard0":{"id":"Wireguard0","type":"Wireguard","description":"Wireguard VPN Server","state":"down","link":"down"}}`)
			fg.SetRC("Wireguard0", tc.rc)
			fg.SetJSON("/show/running-config", `{"message":[]}`)
			queries := query.NewQueries(query.Deps{Getter: fg, Logger: query.NopLogger()})
			poster := &natPoster{}
			store := storage.NewSettingsStore(t.TempDir())
			if _, err := store.Load(); err != nil {
				t.Fatal(err)
			}
			h := NewServersHandler(queries, store, nil, &appLogSpy{})
			h.SetCommands(ndmscommand.NewCommands(ndmscommand.Deps{Poster: poster, Queries: queries,
				Save: ndmscommand.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil)}))
			rr := postServerPeer(t, h, `{"description":"Phone","tunnelIP":"172.16.6.2/32"}`)
			if rr.Code != tc.code {
				t.Fatalf("code=%d body=%s", rr.Code, rr.Body.String())
			}
			sec, ok := store.GetServerPeerSecret("Wireguard0", peerFixturePubKey)
			if ok != (tc.code == http.StatusOK) || ok && sec.TunnelIP != "172.16.6.2/32" {
				t.Errorf("секрет пира: %v %+v", ok, sec)
			}
			// Карточка пира читает сервер по имени — там адрес тот же.
			if srv, err := queries.WGServers.Get(context.Background(), "Wireguard0"); err != nil || (srv.Address == "172.16.6.1") != (tc.code == http.StatusOK) {
				t.Errorf("сервер по имени: %+v, %v", srv, err)
			}
		})
	}
}

// Имя KeenDNS остаётся и при облачном доступе (ссылка на карточке), а годность
// для .conf — отдельным признаком: тем же, по которому хост выбирает генератор.
func TestEnrichServerDTO_KeenDNSDirect(t *testing.T) {
	for access, direct := range map[string]bool{"direct": true, "cloud": false} {
		h := newServerConfHarness(t, `{"jc":"0"}`, `{"booked":"router","domain":"keenetic.link","access":"`+access+`"}`)
		dto := h.enrichServerDTO(context.Background(), ndms.WireguardServer{ID: harnessServerID})
		if dto.KeenDNSDomain != "router.keenetic.link" || dto.KeenDNSDirect != direct {
			t.Errorf("%s: domain=%q direct=%v", access, dto.KeenDNSDomain, dto.KeenDNSDirect)
		}
		raw, _ := json.Marshal(dto)
		if strings.Contains(string(raw), `"keenDnsDirect":true`) != direct {
			t.Errorf("%s: %s", access, raw)
		}
	}
}
