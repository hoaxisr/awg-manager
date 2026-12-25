package service

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
)

type nopPublisher struct{}

func (nopPublisher) Publish(string, any) {}

// nwgOperatorOnStub — настоящий оператор, но весь RCI уходит в заглушку:
// нам важен порядок взятия замка, а не ответы роутера.
func nwgOperatorOnStub(t *testing.T) *nwg.OperatorNativeWG {
	return nwgOperatorOnStubPosts(t, func(string) {})
}

// nwgOperatorOnStubPosts — то же, но каждая команда батча видна onCmd.
func nwgOperatorOnStubPosts(t *testing.T, onCmd func(cmd string)) *nwg.OperatorNativeWG {
	t.Helper()
	return nwgOperatorOnStubReplies(t, func(cmd string) string { onCmd(cmd); return "{}" })
}

// nwgOperatorOnStubReplies — то же с ответом на каждую команду. Адрес пира в
// ядре — последний принятый.
func nwgOperatorOnStubReplies(t *testing.T, onCmd func(cmd string) (reply string)) *nwg.OperatorNativeWG {
	t.Helper()
	var mu sync.Mutex
	addr := "127.0.0.1"
	addrRe := regexp.MustCompile(`"address":"([0-9.]+):\d+"`)
	// Интерфейс отвечает «поднят»: иначе Update решит, что синхронизировать
	// нечего, и до ветки под замком не дойдёт.
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// Батч команд (POST массивом) принимается: ответ — массив той же
		// длины. Без этого Start падал на разборе, и тест сохранения адреса
		// зеленел только из-за дефекта F486 (адрес без маршрута).
		// Список интерфейсов: поднятый интерфейс в нём есть, как на роутере —
		// состояние nativewg читается из снимка списка, по имени не
		// спрашивают (F546).
		if r.Method == http.MethodGet && r.URL.Path == "/show/interface/" {
			_, _ = w.Write([]byte(`{"Wireguard0":{"id":"Wireguard0","type":"Wireguard","link":"up","state":"up",
				"summary":{"layer":{"conf":"running","link":"running"}},
				"wireguard":{"status":"up","peer":[{"online":true}]}}}`))
			return
		}
		if strings.HasSuffix(r.URL.Path, "/wireguard/peer") {
			mu.Lock()
			defer mu.Unlock()
			_, _ = w.Write([]byte(`[{"public-key":"PUB","remote-endpoint-address":"` + addr + `"}]`))
			return
		}
		if r.Method == http.MethodPost {
			// Маскировка уходит одиночной командой, остальное — батчем.
			b, _ := io.ReadAll(r.Body)
			var cmds []json.RawMessage
			if json.Unmarshal(b, &cmds) != nil {
				_, _ = w.Write([]byte(onCmd(string(b))))
				return
			}
			replies := make([]string, len(cmds))
			for i, c := range cmds {
				replies[i] = onCmd(string(c))
				if m := addrRe.FindSubmatch(c); m != nil && replies[i] == "{}" {
					mu.Lock()
					addr = string(m[1])
					mu.Unlock()
				}
			}
			_, _ = w.Write([]byte("[" + strings.Join(replies, ",") + "]"))
			return
		}
		_, _ = w.Write([]byte(`{"show":{"interface":{"id":"Wireguard0","link":"up","state":"up",
			"summary":{"layer":{"conf":"running","link":"running"}},
			"wireguard":{"status":"up","peer":[{"online":true}]}}}}`))
	}))
	t.Cleanup(srv.Close)
	tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
	q := query.NewQueries(query.Deps{Getter: tr, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
	sc := command.NewSaveCoordinator(tr, nopPublisher{}, time.Hour, time.Hour, 0, nil)
	sc.SetSaveTimings(command.SaveEventCap, 0, command.SaveAfterRemoval) // без шины событий
	cmds := command.NewCommands(command.Deps{Poster: tr, Save: sc, Queries: q, IsOS5: func() bool { return true }})
	op := nwg.NewOperator(q, cmds, tr, nil)
	t.Cleanup(func() { op.Close(); tr.Close() })
	return op
}

// Правка живого nativewg-туннеля идёт под тем же per-tunnel замком, что и
// действия оркестратора: иначе она переплетается с WAN-up по тому же туннелю,
// и команды в NDMS наезжают друг на друга.
func TestUpdate_NativeWGDiffTakesTunnelLock(t *testing.T) {
	orch := orchestrator.New(nil, nil, nil, nil, nil, nil)
	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: nwgOperatorOnStub(t)}
	s.SetOrchestrator(orch)

	// Замок занят кем-то другим — держим его из соседней горутины, как это
	// делал бы WAN-up; контекст правки отменён, чтобы не ждать таймаут.
	held, release := make(chan struct{}), make(chan struct{})
	go func() {
		_ = orch.WithTunnelLock(context.Background(), "awg20", "wan-up", func() error {
			close(held)
			<-release
			return nil
		})
	}()
	<-held
	defer close(release)
	// Короткий дедлайн вместо отмены: чтение состояния по RCI должно успеть
	// (иначе Update решит, что туннель не запущен, и до замка не дойдёт), а
	// ожидание занятого замка — упереться в дедлайн, не в tunnelLockTimeout.
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()

	old := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface: storage.AWGInterface{Address: "10.0.0.1/32", MTU: 1420},
	}
	updated := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface:  storage.AWGInterface{Address: "10.0.0.1/32", MTU: 1420},
		Obfuscator: &storage.Obfuscator{Flavor: storage.ObfuscatorFlavorPhobos, Target: "203.0.113.9:51820", Key: "k", LocalPort: 39000},
	}

	err := s.Update(ctx, old, updated)
	if err == nil {
		t.Fatal("правка живого туннеля обязана споткнуться о занятый замок")
	}
	if !errors.Is(err, tunnel.ErrOperationInProgress) {
		t.Fatalf("ждали отказ по замку, получили: %v", err)
	}
}

// fakeRelay — минимальный ObfuscatorRunner: релей нам нужен живым, чтобы Start
// дошёл до резолва target'а и положил адрес в трекер оператора.
// last/lastIP — с чем релей запущен последним: по ним видно, что до него
// доехали параметры правки, а не прежние.
type fakeRelay struct {
	alive  map[string]bool
	last   storage.Obfuscator
	lastIP string
	fail   error
}

func (f *fakeRelay) Start(_ context.Context, id string, o *storage.Obfuscator, targetIP string) error {
	if f.fail != nil {
		return f.fail
	}
	if f.alive == nil {
		f.alive = map[string]bool{}
	}
	f.alive[id] = true
	f.last, f.lastIP = *o, targetIP
	return nil
}
func (f *fakeRelay) Stop(id string) error  { delete(f.alive, id); return nil }
func (f *fakeRelay) Alive(id string) bool  { return f.alive[id] }
func (f *fakeRelay) Backend(string) string { return "" }

// Замена конфигурации обфусцированного туннеля обязана оставить в записи адрес
// target'а: по нему снимается прежний host-route.
func TestReplaceConfig_KeepsObfuscatorTargetIP(t *testing.T) {
	op := nwgOperatorOnStub(t)
	op.SetObfuscator(&fakeRelay{})
	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	s := &ServiceImpl{store: store, state: NewMockStateManager(), nwgOperator: op}

	if err := store.Create(&storage.AWGTunnel{
		ID: "awg20", Name: "obf", Backend: "nativewg", Enabled: true, NWGIndex: 0,
		Interface:          storage.AWGInterface{Address: "10.9.0.2/32", MTU: 1420, PrivateKey: "k"},
		Peer:               storage.AWGPeer{PublicKey: "PUB", Endpoint: "127.0.0.1:39000"},
		ResolvedEndpointIP: "203.0.113.9",
		Obfuscator: &storage.Obfuscator{
			Flavor: storage.ObfuscatorFlavorPhobos, Target: "203.0.113.9:51820",
			Key: "k", Masking: "STUN", MaxDummy: 4, LocalPort: 39000,
		},
	}); err != nil {
		t.Fatalf("подготовка: %v", err)
	}

	if err := s.ReplaceConfig(context.Background(), "awg20", sampleConf, ""); err != nil {
		t.Fatalf("ReplaceConfig: %v", err)
	}

	saved, err := store.Get("awg20")
	if err != nil {
		t.Fatal(err)
	}
	if saved.ResolvedEndpointIP != "203.0.113.9" {
		t.Fatalf("адрес target'а не сохранён: %q", saved.ResolvedEndpointIP)
	}
}

// obfTunnelInStore — работающий обфусцированный nativewg-туннель в сторе
// (target 203.0.113.9) и сервис поверх заглушки RCI с живым релеем.
func obfTunnelInStore(t *testing.T) (*ServiceImpl, *storage.AWGTunnelStore, *fakeRelay, *storage.AWGTunnel) {
	t.Helper()
	relay := &fakeRelay{}
	op := nwgOperatorOnStub(t)
	op.SetObfuscator(relay)
	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	s := &ServiceImpl{store: store, state: NewMockStateManager(), nwgOperator: op}
	rec := &storage.AWGTunnel{
		ID: "awg20", Name: "obf", Backend: "nativewg", Enabled: true, NWGIndex: 0,
		Interface:          storage.AWGInterface{Address: "10.9.0.2/32", MTU: 1420, PrivateKey: "k"},
		Peer:               storage.AWGPeer{PublicKey: "PUB", Endpoint: "127.0.0.1:39000"},
		ResolvedEndpointIP: "203.0.113.9",
		Obfuscator: &storage.Obfuscator{
			Flavor: storage.ObfuscatorFlavorPhobos, Target: "203.0.113.9:51820",
			Key: "k", Masking: "STUN", MaxDummy: 4, LocalPort: 39000,
		},
	}
	if err := store.Create(rec); err != nil {
		t.Fatalf("подготовка: %v", err)
	}
	return s, store, relay, rec
}

// Правка параметров релея у работающего туннеля перезапускает релей с новыми
// параметрами (без рестарта туннеля) и сохраняет адрес нового target'а сама:
// handler на ошибке до записи не дойдёт, а host-route уже переставлен.
func TestUpdate_ObfuscatorDiffRestartsRelayAndPersistsTarget(t *testing.T) {
	s, store, relay, old := obfTunnelInStore(t)
	updated := *old
	o := *old.Obfuscator
	o.Target, o.Key, o.Masking = "203.0.113.10:51820", "k2", "AUTO"
	updated.Obfuscator = &o

	if err := s.Update(context.Background(), old, &updated); err != nil {
		t.Fatalf("Update: %v", err)
	}

	if relay.last.Target != "203.0.113.10:51820" || relay.last.Key != "k2" || relay.last.Masking != "AUTO" {
		t.Fatalf("релей запущен не с новыми параметрами: %+v", relay.last)
	}
	if relay.lastIP != "203.0.113.10" {
		t.Fatalf("релей получил адрес target'а %q", relay.lastIP)
	}
	if updated.ResolvedEndpointIP != "203.0.113.10" {
		t.Fatalf("адрес target'а не отдан handler'у: %q", updated.ResolvedEndpointIP)
	}
	saved, err := store.Get("awg20")
	if err != nil {
		t.Fatal(err)
	}
	if saved.ResolvedEndpointIP != "203.0.113.10" {
		t.Fatalf("адрес target'а не сохранён в стор: %q", saved.ResolvedEndpointIP)
	}
}

// Новый target — новый сервер, хотя endpoint пира (петля релея) прежний: пир
// ставится заново, как у туннеля без релея (F1079), и к этому времени релей уже
// смотрит на новый сервер. Без смены target'а и при отказе релея пир не тронут.
func TestUpdate_ObfuscatorTargetChanged_RenewsPeer(t *testing.T) {
	for _, tc := range []struct {
		name  string
		mut   func(*storage.Obfuscator)
		fail  error
		renew bool
	}{
		{"target", func(o *storage.Obfuscator) { o.Target = "203.0.113.10:51820" }, nil, true},
		{"только ключ", func(o *storage.Obfuscator) { o.Key = "k2" }, nil, false},
		{"релей отказал", func(o *storage.Obfuscator) { o.Target = "203.0.113.10:51820" }, errors.New("нет"), false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s, _, relay, old := obfTunnelInStore(t)
			relay.fail = tc.fail
			var peer []string
			targets := map[string]bool{}
			s.nwgOperator = nwgOperatorOnStubPosts(t, func(cmd string) {
				if strings.Contains(cmd, `"PUB"`) {
					peer = append(peer, cmd)
					targets[relay.last.Target] = true
				}
			})
			s.nwgOperator.SetObfuscator(relay)
			updated := *old
			o := *old.Obfuscator
			tc.mut(&o)
			updated.Obfuscator = &o

			if err := s.Update(context.Background(), old, &updated); (err != nil) != (tc.fail != nil) {
				t.Fatalf("Update: %v", err)
			}
			if !tc.renew {
				if len(peer) != 0 {
					t.Fatalf("пир тронут: %v", peer)
				}
				return
			}
			if len(peer) != 4 || !strings.Contains(peer[0], `"no":true`) ||
				!strings.Contains(peer[1], `"address":"127.0.0.1:39000"`) || !strings.Contains(peer[2], `"connect"`) {
				t.Fatalf("пир не поставлен заново: %v", peer)
			}
			if len(targets) != 1 || !targets["203.0.113.10:51820"] {
				t.Fatalf("релей при замене пира: %v", targets)
			}
		})
	}
}

// [instance] в новом .conf обновляет пользовательские поля релея; Flavor и
// LocalPort остаются прежними, пир по-прежнему смотрит на loopback.
func TestReplaceConfig_InstanceUpdatesRelayParams(t *testing.T) {
	s, store, relay, _ := obfTunnelInStore(t)
	conf := sampleConf + `
[instance]
mode = wireguard
target = 203.0.113.10:51820
key = k2
masking = media
max-dummy = 8
idle-timeout = 300
obfuscate-bytes = 16
`
	if err := s.ReplaceConfig(context.Background(), "awg20", conf, ""); err != nil {
		t.Fatalf("ReplaceConfig: %v", err)
	}

	saved, err := store.Get("awg20")
	if err != nil {
		t.Fatal(err)
	}
	want := storage.Obfuscator{
		Flavor: storage.ObfuscatorFlavorPhobos, Target: "203.0.113.10:51820", Key: "k2",
		Masking: "MEDIA", MaxDummy: 8, IdleTimeout: 300, ObfuscateBytes: 16, LocalPort: 39000,
	}
	if saved.Obfuscator == nil || *saved.Obfuscator != want {
		t.Fatalf("параметры релея в записи: %+v, ждали %+v", saved.Obfuscator, want)
	}
	if saved.Peer.Endpoint != "127.0.0.1:39000" {
		t.Fatalf("пир обязан остаться на loopback релея: %q", saved.Peer.Endpoint)
	}
	if saved.Peer.PublicKey != "hOPHc7ZBk0dGrLLDFrCG7WHYzZ8SS5xBWMzOJ9CkNFo=" {
		t.Fatalf("пир не из нового .conf: %q", saved.Peer.PublicKey)
	}
	if relay.lastIP != "" {
		t.Fatalf("замена сама запустила релей: %+v", relay.last)
	}
}
