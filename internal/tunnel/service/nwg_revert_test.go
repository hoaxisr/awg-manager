package service

import (
	"context"
	"encoding/json"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// Отказ правки живого NativeWG возвращает прежние настройки: запись не
// сменится, и роутер обязан с ней сойтись.

// Отказ и в верхнем status (его видит батч), и в глубине (там его держит пир).
const peerRefused = `{"status":"error","message":"no input","interface":{"wireguard":{"peer":{"status":[{"status":"error","message":"no input"}]}}}}`

func ascFirmware(t *testing.T) {
	t.Helper()
	ndmsinfo.Reset()
	t.Cleanup(ndmsinfo.Reset)
	fg := query.NewFakeGetter()
	fg.SetJSON("/show/version", `{"release":"5.01.C.6.0-0","title":"5.1.6"}`)
	if err := ndmsinfo.Init(context.Background(), query.NewSystemInfoStore(fg, nil), 10*time.Second); err != nil {
		t.Fatal(err)
	}
}

func revertEdit() (old, upd *storage.AWGTunnel) {
	old, upd = renewTunnel()
	old.Interface.PrivateKey, upd.Interface.PrivateKey = "old-private", "new-private"
	old.Peer.PublicKey, upd.Peer.PublicKey = "PUB", "PUB"
	old.Peer.PersistentKeepalive, upd.Peer.PersistentKeepalive = "25", "30"
	upd.Interface.Jc = 9
	return old, upd
}

// refusing — оператор над роутером, отвергающим команды, где встретилась любая
// из подстрок; sent — все команды по порядку.
func refusing(t *testing.T, sent *[]string, bad ...string) *ServiceImpl {
	t.Helper()
	op := nwgOperatorOnStubReplies(t, func(cmd string) string {
		*sent = append(*sent, cmd)
		for _, b := range bad {
			if strings.Contains(cmd, b) {
				return peerRefused
			}
		}
		return "{}"
	})
	return &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
}

func lastWith(sent []string, sub string) string {
	for i := len(sent) - 1; i >= 0; i-- {
		if strings.Contains(sent[i], sub) {
			return sent[i]
		}
	}
	return ""
}

// wantOnRouter — последние слова роутеру: прежние ключ, маскировка и пир.
func wantOnRouter(t *testing.T, sent []string) {
	t.Helper()
	for sub, want := range map[string]string{
		`"private-key"`:        "old-private",
		`"asc"`:                `"jc":4,`,
		`"endpoint"`:           "198.51.100.1:51820",
		`"keepalive-interval"`: `25`,
	} {
		if got := lastWith(sent, sub); !strings.Contains(got, want) {
			t.Errorf("%s: последним ушло %s, ожидалось %s", sub, got, want)
		}
	}
	if got := lastWith(sent, `"PUB"`); !strings.Contains(got, `"allow-ips"`) {
		t.Errorf("пир остался без сетей: %s", got)
	}
}

func TestApplyDiffNWG_PeerRefused_PreviousRestored(t *testing.T) {
	ascFirmware(t)
	for name, bad := range map[string]string{
		"пир":  `"address":"198.51.100.2:51820"`,
		"сети": `"interval":30`,
	} {
		t.Run(name, func(t *testing.T) {
			var sent []string
			s := refusing(t, &sent, bad)
			old, upd := revertEdit()
			renewed, err := s.applyDiffNWG(context.Background(), old, upd)
			if err == nil || strings.Contains(err.Error(), "без пира") || strings.Contains(err.Error(), "не полностью") {
				t.Fatalf("ошибка: %v", err)
			}
			wantOnRouter(t, sent)
			if !renewed {
				t.Error("прежний пир поставлен заново, а об этом не сказано")
			}
		})
	}
}

// Не вернулся и прежний — ошибка говорит, что пира нет и что делать.
func TestApplyDiffNWG_NothingAccepted_SaysNoPeer(t *testing.T) {
	ascFirmware(t)
	var sent []string
	s := refusing(t, &sent, `"address"`)
	old, upd := revertEdit()
	renewed, err := s.applyDiffNWG(context.Background(), old, upd)
	if err == nil || renewed || !strings.Contains(err.Error(), "туннель без пира, перезапустите его") {
		t.Fatalf("ошибка: %v, пир заново: %v", err, renewed)
	}
	if !strings.Contains(lastWith(sent, `"address"`), "198.51.100.1:51820") {
		t.Fatalf("прежнего пира не пробовали вернуть: %v", sent)
	}
}

// Правка полей пира без замены: отвергнутая команда могла лечь частью, и прежние
// значения досылаются. Пир при этом на месте.
func TestApplyDiffNWG_PeerFieldsRefused_PreviousResent(t *testing.T) {
	ascFirmware(t)
	var sent []string
	s := refusing(t, &sent, `"interval":30`)
	old, upd := revertEdit()
	upd.Peer.Endpoint = old.Peer.Endpoint
	renewed, err := s.applyDiffNWG(context.Background(), old, upd)
	if err == nil || renewed || strings.Contains(err.Error(), "без пира") {
		t.Fatalf("ошибка: %v, пир заново: %v", err, renewed)
	}
	wantOnRouter(t, sent)
}

// Релей успел уйти на новый сервер, а пир не встал: релей и адрес для
// host-route возвращаются прежние.
func TestApplyDiffNWG_ObfuscatorPeerRefused_RelayRestored(t *testing.T) {
	s, store, relay, old := obfTunnelInStore(t)
	var relayAt []string
	s.nwgOperator = nwgOperatorOnStubReplies(t, func(cmd string) string {
		if strings.Contains(cmd, `"address":"127.0.0.1:39000"`) {
			relayAt = append(relayAt, relay.last.Target)
			if len(relayAt) == 1 {
				return peerRefused
			}
		}
		return "{}"
	})
	s.nwgOperator.SetObfuscator(relay)
	upd := *old
	o := *old.Obfuscator
	o.Target = "203.0.113.10:51820"
	upd.Obfuscator = &o
	if err := s.Update(context.Background(), old, &upd); err == nil {
		t.Fatal("ожидался отказ")
	}
	if len(relayAt) != 2 || relayAt[0] != "203.0.113.10:51820" || relayAt[1] != "203.0.113.9:51820" {
		t.Fatalf("релей при постановке пира: %v", relayAt)
	}
	saved, err := store.Get("awg20")
	if err != nil || saved.ResolvedEndpointIP != "203.0.113.9" {
		t.Fatalf("адрес сервера в записи: %+v, %v", saved, err)
	}
}

func TestSyncKeyAndPeer_Refused_PreviousRestored(t *testing.T) {
	ascFirmware(t)
	for name, bad := range map[string]string{
		"пир":  `"address":"198.51.100.2:51820"`,
		"ключ": "new-private",
	} {
		t.Run(name, func(t *testing.T) {
			var sent []string
			s := refusing(t, &sent, bad)
			old, upd := revertEdit()
			if err := s.syncKeyAndPeer(context.Background(), old, upd); err == nil {
				t.Fatal("ожидался отказ")
			}
			if got := lastWith(sent, `"endpoint"`); !strings.Contains(got, "198.51.100.1:51820") {
				t.Fatalf("прежний пир не возвращён: %s", got)
			}
			if got := lastWith(sent, `"private-key"`); !strings.Contains(got, "old-private") {
				t.Fatalf("прежний ключ не возвращён: %s", got)
			}
		})
	}
}

// Новый пир встал, но правку отвергли по другой причине, а прежний назад не
// встал: туннель без пира, ждать рукопожатия не от кого.
func TestApplyDiffNWG_RenewedThenLost_NotRenewed(t *testing.T) {
	ascFirmware(t)
	var sent []string
	s := refusing(t, &sent, "new-private", `"address":"198.51.100.1:51820"`)
	old, upd := revertEdit()
	renewed, err := s.applyDiffNWG(context.Background(), old, upd)
	if err == nil || renewed || !strings.Contains(err.Error(), "без пира") {
		t.Fatalf("ошибка: %v, пир заново: %v", err, renewed)
	}
}

// Правка полей у туннеля, чей пир с роутера пропал, ставит его заново; пир на
// месте — не ставит.
func TestApplyDiffNWG_LostPeer_Renewed(t *testing.T) {
	ascFirmware(t)
	for detail, want := range map[string]bool{
		`{"wireguard":{"status":"up","peer":[]}}`:                    true,
		`{"wireguard":{"status":"up","peer":[{"public-key":"pk"}]}}`: false,
	} {
		op, f, _ := nwgOnOracle(t)
		f.SetDetail("Wireguard0", json.RawMessage(detail))
		s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
		old, _ := renewTunnel()
		upd := *old
		upd.Peer.PersistentKeepalive = "30"
		if renewed, err := s.applyDiffNWG(context.Background(), old, &upd); err != nil || renewed != want {
			t.Errorf("%s: пир заново %v, %v", detail, renewed, err)
		}
	}
}

// Смена пути туннеля — перезапуск: рукопожатие начинается заново.
func TestApplyDiffNWG_PathSwitch_Renewed(t *testing.T) {
	ascFirmware(t)
	op, _, _ := nwgOnOracle(t)
	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	upd, old := renewTunnel()
	old.Peer = upd.Peer
	old.Interface.HeaderProtectionKey = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY="
	if renewed, err := s.applyDiffNWG(context.Background(), old, upd); err != nil || !renewed {
		t.Fatalf("пир заново %v, %v", renewed, err)
	}
}

// Правка отвергнута, прежний пир возвращён — оркестратор узнаёт и об этом.
func TestUpdate_NativeWG_PeerRestored_NotesOrchestrator(t *testing.T) {
	ascFirmware(t)
	var sent []string
	s := refusing(t, &sent, `"address":"198.51.100.2:51820"`)
	_, store, _, rec := obfTunnelInStore(t)
	old, upd := revertEdit()
	if err := store.Update(rec.ID, func(r *storage.AWGTunnel) error { *r = *old; r.Enabled = true; return nil }); err != nil {
		t.Fatal(err)
	}
	orch := orchestrator.New(store, nil, s.nwgOperator, nil, wan.NewModel(), nil)
	orch.LoadState(context.Background())
	s.SetOrchestrator(orch)
	if err := s.Update(context.Background(), old, upd); err == nil {
		t.Fatal("ожидался отказ")
	}
	if orch.QuiescentUntil("awg20").IsZero() {
		t.Fatal("окно подъёма не открыто")
	}
}

// Пир поставлен заново — оркестратор узнаёт об этом: туннель поднимается, а не
// сломан, и о рукопожатии сообщат (I3).
func TestUpdate_NativeWG_PeerRenewed_NotesOrchestrator(t *testing.T) {
	for _, renewed := range []bool{true, false} {
		s, store, relay, old := obfTunnelInStore(t)
		relay.alive = map[string]bool{"awg20": true}
		orch := orchestrator.New(store, nil, s.nwgOperator, nil, wan.NewModel(), nil)
		orch.LoadState(context.Background())
		s.SetOrchestrator(orch)
		upd := *old
		o := *old.Obfuscator
		if renewed {
			o.Target = "203.0.113.10:51820"
		} else {
			o.Key = "k2"
		}
		upd.Obfuscator = &o
		if err := s.Update(context.Background(), old, &upd); err != nil {
			t.Fatal(err)
		}
		if got := !orch.QuiescentUntil("awg20").IsZero(); got != renewed {
			t.Fatalf("окно подъёма %v, ожидалось %v", got, renewed)
		}
	}
}
