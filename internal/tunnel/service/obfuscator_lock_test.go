package service

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
)

type nopPublisher struct{}

func (nopPublisher) Publish(string, any) {}

// nwgOperatorOnStub — настоящий оператор, но весь RCI уходит в заглушку:
// нам важен порядок взятия замка, а не ответы роутера.
func nwgOperatorOnStub(t *testing.T) *nwg.OperatorNativeWG {
	t.Helper()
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
		if r.Method == http.MethodPost {
			var cmds []json.RawMessage
			if json.NewDecoder(r.Body).Decode(&cmds) == nil {
				_, _ = w.Write([]byte("[" + strings.TrimSuffix(strings.Repeat("{},", len(cmds)), ",") + "]"))
				return
			}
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

func TestUpdate_NativeWGStalledOrStoppedPeerKeyChangeSyncsPeer(t *testing.T) {
	var mu sync.Mutex
	var batches []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet && r.URL.Path == "/show/interface/" {
			_, _ = w.Write([]byte(`{"Wireguard0":{"id":"Wireguard0","type":"Wireguard"}}`))
			return
		}
		if r.Method == http.MethodPost {
			var buf strings.Builder
			tmp := make([]byte, 4096)
			for {
				n, err := r.Body.Read(tmp)
				if n > 0 {
					buf.Write(tmp[:n])
				}
				if err != nil {
					break
				}
			}
			body := buf.String()
			var cmds []json.RawMessage
			if json.Unmarshal([]byte(body), &cmds) == nil {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("[" + strings.TrimSuffix(strings.Repeat("{},", len(cmds)), ",") + "]"))
				return
			}
			if !strings.Contains(body, `"show"`) {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("{}"))
				return
			}
		}
		// Зависший интерфейс без рукопожатия (conf=running, online=false -> StateBroken/StateStarting).
		_, _ = w.Write([]byte(`{"show":{"interface":{"id":"Wireguard0","link":"down","state":"up",
			"summary":{"layer":{"conf":"running","link":"down"}},
			"wireguard":{"status":"up","peer":[{"online":false}]}}}}`))
	}))
	t.Cleanup(srv.Close)
	tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
	q := query.NewQueries(query.Deps{Getter: tr, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
	sc := command.NewSaveCoordinator(tr, nopPublisher{}, 500*time.Millisecond, 5*time.Second, 0, nil)
	cmds := command.NewCommands(command.Deps{Poster: tr, Save: sc, Queries: q, IsOS5: func() bool { return true }})
	op := nwg.NewOperator(q, cmds, tr, nil)
	t.Cleanup(func() { op.Close(); tr.Close() })

	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	s.SetOrchestrator(orchestrator.New(nil, nil, nil, nil, nil, nil))

	oldKey := "oldkey0000000000000000000000000000000000000Y="
	newKey := "newkey0000000000000000000000000000000000000c="
	old := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface: storage.AWGInterface{Address: "10.2.0.2/32", MTU: 1220},
		Peer:      storage.AWGPeer{PublicKey: oldKey, Endpoint: "185.1.1.1:51820", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	updated := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface: storage.AWGInterface{Address: "10.2.0.2/32", MTU: 1220},
		Peer:      storage.AWGPeer{PublicKey: newKey, Endpoint: "185.2.2.2:443", AllowedIPs: []string{"0.0.0.0/0"}},
	}

	if err := s.Update(context.Background(), old, updated); err != nil {
		t.Fatalf("Update stalled nativewg peer key: %v", err)
	}
	mu.Lock()
	joined := strings.Join(batches, "\n")
	mu.Unlock()
	if !strings.Contains(joined, oldKey) || !strings.Contains(joined, `"no":true`) || !strings.Contains(joined, newKey) {
		t.Fatalf("при смене Peer.PublicKey на зависшем NativeWG обязан вызываться SyncPeer (peer-no + новый пир), batches=%s", joined)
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
}

func (f *fakeRelay) Start(_ context.Context, id string, o *storage.Obfuscator, targetIP string) error {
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

// Замена конфигурации у работающего обфусцированного туннеля обязана оставить
// в записи адрес target'а: по нему после рестарта демона снимается host-route.
// Раньше адрес возвращал второй проход SyncObfuscator — теперь он берётся у
// оператора, и без этой проверки правку можно было бы молча выбросить.
func TestReplaceConfig_PersistsObfuscatorTargetIP(t *testing.T) {
	op := nwgOperatorOnStub(t)
	op.SetObfuscator(&fakeRelay{})
	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	s := &ServiceImpl{store: store, state: NewMockStateManager(), nwgOperator: op}

	if err := store.Create(&storage.AWGTunnel{
		ID: "awg20", Name: "obf", Backend: "nativewg", Enabled: true, NWGIndex: 0,
		Interface: storage.AWGInterface{Address: "10.9.0.2/32", MTU: 1420, PrivateKey: "k"},
		Peer:      storage.AWGPeer{PublicKey: "PUB", Endpoint: "127.0.0.1:39000"},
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
	if relay.last != want || relay.lastIP != "203.0.113.10" {
		t.Fatalf("релей перезапущен с %+v / %q", relay.last, relay.lastIP)
	}
	if saved.ResolvedEndpointIP != "203.0.113.10" {
		t.Fatalf("адрес нового target'а не сохранён: %q", saved.ResolvedEndpointIP)
	}
}

func TestServiceUpdate_BrokenNativeWGSyncsPrivateKeyDNSAndMTU(t *testing.T) {
	var (
		mu      sync.Mutex
		batches []string
	)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		if r.Method == http.MethodGet && r.URL.Path == "/show/interface/" {
			_, _ = w.Write([]byte(`{"Wireguard0":{"id":"Wireguard0","type":"Wireguard"}}`))
			return
		}
		if r.Method == http.MethodPost {
			var buf strings.Builder
			tmp := make([]byte, 4096)
			for {
				n, err := r.Body.Read(tmp)
				if n > 0 {
					buf.Write(tmp[:n])
				}
				if err != nil {
					break
				}
			}
			body := buf.String()
			var cmds []json.RawMessage
			if json.Unmarshal([]byte(body), &cmds) == nil {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("[" + strings.TrimSuffix(strings.Repeat("{},", len(cmds)), ",") + "]"))
				return
			}
			if !strings.Contains(body, `"show"`) {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("{}"))
				return
			}
		}
		_, _ = w.Write([]byte(`{"show":{"interface":{"id":"Wireguard0","link":"down","state":"up",
			"summary":{"layer":{"conf":"running","link":"down"}},
			"wireguard":{"status":"up","peer":[{"online":false}]}}}}`))
	}))
	t.Cleanup(srv.Close)
	tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
	q := query.NewQueries(query.Deps{Getter: tr, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
	sc := command.NewSaveCoordinator(tr, nopPublisher{}, 500*time.Millisecond, 5*time.Second, 0, nil)
	cmds := command.NewCommands(command.Deps{Poster: tr, Save: sc, Queries: q, IsOS5: func() bool { return true }})
	op := nwg.NewOperator(q, cmds, tr, nil)
	t.Cleanup(func() { op.Close(); tr.Close() })

	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	s.SetOrchestrator(orchestrator.New(nil, nil, nil, nil, nil, nil))

	old := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface: storage.AWGInterface{PrivateKey: "oldpriv=", Address: "10.2.0.2/32", DNS: "10.2.0.1", MTU: 1220},
		Peer:      storage.AWGPeer{PublicKey: "oldpeer=", Endpoint: "185.1.1.1:51820", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	updated := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface: storage.AWGInterface{PrivateKey: "newpriv=", Address: "10.9.0.2/32", DNS: "10.9.0.1", MTU: 1280},
		Peer:      storage.AWGPeer{PublicKey: "newpeer=", Endpoint: "185.2.2.2:443", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	if err := s.Update(context.Background(), old, updated); err != nil {
		t.Fatalf("Update broken nativewg full swap: %v", err)
	}
	mu.Lock()
	joined := strings.Join(batches, "\n")
	mu.Unlock()
	for _, want := range []string{"newpriv=", "10.9.0.2", "10.9.0.1", "1280", "newpeer=", `"no":true`} {
		if !strings.Contains(joined, want) {
			t.Fatalf("Broken NativeWG обязан синхронизировать %q при полном свапе, batches=%s", want, joined)
		}
	}
}

func TestServiceUpdate_NativeWGClearingPresharedKeyForcesPeerReplace(t *testing.T) {
	var (
		mu      sync.Mutex
		link    = "up"
		confSt  = "running"
		linkSt  = "running"
		wgSt    = "up"
		online  = true
		batches []string
	)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		if r.Method == http.MethodGet && r.URL.Path == "/show/interface/" {
			_, _ = w.Write([]byte(`{"Wireguard0":{"id":"Wireguard0","type":"Wireguard"}}`))
			return
		}
		if r.Method == http.MethodPost {
			var buf strings.Builder
			tmp := make([]byte, 4096)
			for {
				n, err := r.Body.Read(tmp)
				if n > 0 {
					buf.Write(tmp[:n])
				}
				if err != nil {
					break
				}
			}
			body := buf.String()
			var cmds []json.RawMessage
			if json.Unmarshal([]byte(body), &cmds) == nil {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("[" + strings.TrimSuffix(strings.Repeat("{},", len(cmds)), ",") + "]"))
				return
			}
		}
		mu.Lock()
		l, c, ls, wg, on := link, confSt, linkSt, wgSt, online
		mu.Unlock()
		resp, _ := json.Marshal(map[string]any{
			"show": map[string]any{
				"interface": map[string]any{
					"id":      "Wireguard0",
					"link":    l,
					"state":   "up",
					"summary": map[string]any{"layer": map[string]any{"conf": c, "link": ls}},
					"wireguard": map[string]any{
						"status": wg,
						"peer":   []map[string]any{{"online": on}},
					},
				},
			},
		})
		_, _ = w.Write(resp)
	}))
	t.Cleanup(srv.Close)
	tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
	q := query.NewQueries(query.Deps{Getter: tr, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
	sc := command.NewSaveCoordinator(tr, nopPublisher{}, 500*time.Millisecond, 5*time.Second, 0, nil)
	cmds := command.NewCommands(command.Deps{Poster: tr, Save: sc, Queries: q, IsOS5: func() bool { return true }})
	op := nwg.NewOperator(q, cmds, tr, nil)
	t.Cleanup(func() { op.Close(); tr.Close() })

	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	s.SetOrchestrator(orchestrator.New(nil, nil, nil, nil, nil, nil))

	samePeerKey := "c2FtZS1wZWVyLXB1YmxpYy1rZXktMzItYnl0ZXMtb2s="
	old := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface: storage.AWGInterface{PrivateKey: "priv=", Address: "10.2.0.2/32", MTU: 1220},
		Peer:      storage.AWGPeer{PublicKey: samePeerKey, PresharedKey: "cHNrLXNlY3JldC0zMi1ieXRlcy1wYWRkaW5nLXh4eHg=", Endpoint: "185.1.1.1:51820", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	clearedSameEP := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface: storage.AWGInterface{PrivateKey: "priv=", Address: "10.2.0.2/32", MTU: 1220},
		Peer:      storage.AWGPeer{PublicKey: samePeerKey, PresharedKey: "", Endpoint: "185.1.1.1:51820", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	if err := s.Update(context.Background(), old, clearedSameEP); err != nil {
		t.Fatalf("Update running clearing PSK failed: %v", err)
	}
	mu.Lock()
	runningJoined := strings.Join(batches, "\n")
	batches = nil
	link, linkSt, online = "down", "down", false
	mu.Unlock()
	if !strings.Contains(runningJoined, `"no":true`) || !strings.Contains(runningJoined, samePeerKey) || strings.Contains(runningJoined, `"preshared-key"`) {
		t.Fatalf("running NativeWG: удаление PresharedKey без смены Peer.PublicKey обязано отправлять no:true и не содержать preshared-key, batches=%s", runningJoined)
	}

	clearedNewEP := &storage.AWGTunnel{
		ID: "awg20", Backend: "nativewg",
		Interface: storage.AWGInterface{PrivateKey: "priv=", Address: "10.2.0.2/32", MTU: 1220},
		Peer:      storage.AWGPeer{PublicKey: samePeerKey, PresharedKey: "", Endpoint: "185.2.2.2:443", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	if err := s.Update(context.Background(), old, clearedNewEP); err != nil {
		t.Fatalf("Update broken clearing PSK failed: %v", err)
	}
	mu.Lock()
	brokenJoined := strings.Join(batches, "\n")
	mu.Unlock()
	if !strings.Contains(brokenJoined, `"no":true`) || !strings.Contains(brokenJoined, samePeerKey) || strings.Contains(brokenJoined, `"preshared-key"`) {
		t.Fatalf("broken NativeWG: удаление PresharedKey обязано отправлять no:true и пересоздавать пир без preshared-key, batches=%s", brokenJoined)
	}
}

func TestServiceUpdate_ProxyPathPreserve127001AndBrokenKeepaliveAllowedIPsAndReplaceDNS(t *testing.T) {
	var (
		mu       sync.Mutex
		link     = "up"
		linkSt   = "running"
		online   = true
		rciPeerE = `"remote-endpoint-address":"127.0.0.1","remote-port":49495`
		batches  []string
	)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		if r.Method == http.MethodGet && r.URL.Path == "/show/interface/" {
			mu.Lock()
			l, ls, on, ep := link, linkSt, online, rciPeerE
			mu.Unlock()
			onStr := "false"
			if on {
				onStr = "true"
			}
			_, _ = w.Write([]byte(`{"Wireguard0":{"id":"Wireguard0","type":"Wireguard","link":"` + l + `","state":"up",
				"summary":{"layer":{"conf":"running","link":"` + ls + `"}},
				"wireguard":{"status":"up","peer":[{"public-key":"c2FtZS1wZWVyLXB1YmxpYy1rZXktMzItYnl0ZXMtb2s=","online":` + onStr + `,` + ep + `}]}}}`))
			return
		}
		if r.Method == http.MethodPost {
			var buf strings.Builder
			tmp := make([]byte, 4096)
			for {
				n, err := r.Body.Read(tmp)
				if n > 0 {
					buf.Write(tmp[:n])
				}
				if err != nil {
					break
				}
			}
			body := buf.String()
			var cmds []json.RawMessage
			if json.Unmarshal([]byte(body), &cmds) == nil {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("[" + strings.TrimSuffix(strings.Repeat("{},", len(cmds)), ",") + "]"))
				return
			}
			if !strings.Contains(body, `"show"`) {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("{}"))
				return
			}
		}
		mu.Lock()
		l, ls, on, ep := link, linkSt, online, rciPeerE
		mu.Unlock()
		_, _ = w.Write([]byte(`{"show":{"interface":{"id":"Wireguard0","link":"` + l + `","state":"up",
			"summary":{"layer":{"conf":"running","link":"` + ls + `"}},
			"wireguard":{"status":"up","peer":[{"public-key":"c2FtZS1wZWVyLXB1YmxpYy1rZXktMzItYnl0ZXMtb2s=","online":` + func() string {
			if on {
				return "true"
			}
			return "false"
		}() + `,` + ep + `}]}}}}`))
	}))
	t.Cleanup(srv.Close)
	tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
	q := query.NewQueries(query.Deps{Getter: tr, Logger: query.NopLogger(), IsOS5: func() bool { return false }})
	sc := command.NewSaveCoordinator(tr, nopPublisher{}, 500*time.Millisecond, 5*time.Second, 0, nil)
	cmds := command.NewCommands(command.Deps{Poster: tr, Save: sc, Queries: q, IsOS5: func() bool { return false }})
	op := nwg.NewOperator(q, cmds, tr, nil)
	t.Cleanup(func() { op.Close(); tr.Close() })

	store := storage.NewAWGTunnelStoreWithLockDir(t.TempDir(), filepath.Join(t.TempDir(), "locks"))
	samePeerKey := "c2FtZS1wZWVyLXB1YmxpYy1rZXktMzItYnl0ZXMtb2s="
	base := &storage.AWGTunnel{
		ID: "awg20", Name: "NWG Proxy", Backend: "nativewg",
		Interface: storage.AWGInterface{PrivateKey: "gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=", Address: "10.2.0.2/32", DNS: "10.2.0.1", MTU: 1220},
		Peer:      storage.AWGPeer{PublicKey: samePeerKey, PresharedKey: "cHNrLXNlY3JldC0zMi1ieXRlcy1wYWRkaW5nLXh4eHg=", Endpoint: "185.1.1.1:51820", AllowedIPs: []string{"0.0.0.0/0"}, PersistentKeepalive: "25"},
	}
	if err := store.Create(base); err != nil {
		t.Fatal(err)
	}
	s := &ServiceImpl{store: store, state: NewMockStateManager(), nwgOperator: op}
	s.SetOrchestrator(orchestrator.New(store, nil, op, nil, nil, nil))

	// R2 #1: на proxy-пути (!useASC) при очистке PresharedKey без смены endpoint сохраняется 127.0.0.1:49495.
	cleared := *base
	cleared.Peer.PresharedKey = ""
	if err := s.Update(context.Background(), base, &cleared); err != nil {
		t.Fatalf("proxy Update clearing PSK failed: %v", err)
	}
	mu.Lock()
	joinedProxy := strings.Join(batches, "\n")
	batches = nil
	link, linkSt, online = "down", "down", false
	mu.Unlock()
	if !strings.Contains(joinedProxy, `"no":true`) || !strings.Contains(joinedProxy, `"address":"127.0.0.1:49495"`) {
		t.Fatalf("proxy SyncPeerReplace обязан сохранять 127.0.0.1:49495 при пересоздании пира: %s", joinedProxy)
	}
	if strings.Contains(joinedProxy, `"via":""`) || !strings.Contains(joinedProxy, `"connect":true`) {
		t.Fatalf("direct SyncPeerReplace обязан отправлять connect:true вместо пустого via: %s", joinedProxy)
	}

	// R2 #5: на Broken NativeWG при неизменных PublicKey/PresharedKey синхронизируются Keepalive и AllowedIPs.
	changedKA := cleared
	changedKA.Peer.PersistentKeepalive = "15"
	changedKA.Peer.AllowedIPs = []string{"10.0.0.0/8"}
	if err := s.Update(context.Background(), &cleared, &changedKA); err != nil {
		t.Fatalf("broken Update keepalive/allowedIPs failed: %v", err)
	}
	mu.Lock()
	joinedBroken := strings.Join(batches, "\n")
	batches = nil
	link, linkSt, online = "up", "running", true
	mu.Unlock()
	if !strings.Contains(joinedBroken, `"interval":15`) || !strings.Contains(joinedBroken, `"10.0.0.0"`) {
		t.Fatalf("broken NativeWG обязан синхронизировать PersistentKeepalive=15 и AllowedIPs=10.0.0.0/8: %s", joinedBroken)
	}

	// R2 #6: ReplaceConfig на живом NativeWG при Stop обязан снимать ПРЕЖНИЙ DNS (10.2.0.1), а не новый (10.9.0.1).
	replaceConf := "[Interface]\nPrivateKey = gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=\nAddress = 10.9.0.2/32\nDNS = 10.9.0.1\n\n[Peer]\nPublicKey = " + samePeerKey + "\nAllowedIPs = 0.0.0.0/0\nEndpoint = 185.2.2.2:443\n"
	_ = s.ReplaceConfig(context.Background(), "awg20", replaceConf, "")
	mu.Lock()
	joinedReplace := strings.Join(batches, "\n")
	mu.Unlock()
	if !strings.Contains(joinedReplace, `"no":true`) || !strings.Contains(joinedReplace, `10.2.0.1`) {
		t.Fatalf("ReplaceConfig на живом NativeWG обязан очистить прежний DNS 10.2.0.1 в Stop: %s", joinedReplace)
	}

	// R3 #1: на не-ASC прошивке для обфусцированного туннеля (Obfuscator != nil,
	// Peer.Endpoint = 127.0.0.1:<LocalPort>) пересоздание пира при очистке PSK
	// обязано сохранять 127.0.0.1:<LocalPort> в RCI.
	obfOld := &storage.AWGTunnel{
		ID: "awg21", Name: "NWG Obf", Backend: "nativewg",
		Interface:  storage.AWGInterface{PrivateKey: "gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=", Address: "10.2.0.2/32", MTU: 1220},
		Peer:       storage.AWGPeer{PublicKey: samePeerKey, PresharedKey: "cHNrLXNlY3JldC0zMi1ieXRlcy1wYWRkaW5nLXh4eHg=", Endpoint: "127.0.0.1:41234", AllowedIPs: []string{"0.0.0.0/0"}, PersistentKeepalive: "25"},
		Obfuscator: &storage.Obfuscator{Flavor: "relay", Target: "185.1.1.1:51820", LocalPort: 41234},
	}
	obfNew := *obfOld
	obfNew.Peer.PresharedKey = ""
	mu.Lock()
	batches = nil
	mu.Unlock()
	if err := s.Update(context.Background(), obfOld, &obfNew); err != nil {
		t.Fatalf("obfuscated Update clearing PSK failed: %v", err)
	}
	mu.Lock()
	joinedObf := strings.Join(batches, "\n")
	mu.Unlock()
	if !strings.Contains(joinedObf, `"no":true`) || !strings.Contains(joinedObf, `"address":"127.0.0.1:41234"`) {
		t.Fatalf("obfuscated SyncPeerReplace на non-ASC обязан сохранять 127.0.0.1:41234: %s", joinedObf)
	}
}

func TestServiceUpdate_ProxyPathSwitchSyncsPrivateKeyAndPeer(t *testing.T) {
	var (
		mu      sync.Mutex
		batches []string
	)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		if r.Method == http.MethodGet && r.URL.Path == "/show/interface/" {
			_, _ = w.Write([]byte(`{"Wireguard0":{"id":"Wireguard0","type":"Wireguard"}}`))
			return
		}
		if r.Method == http.MethodPost {
			var buf strings.Builder
			tmp := make([]byte, 4096)
			for {
				n, err := r.Body.Read(tmp)
				if n > 0 {
					buf.Write(tmp[:n])
				}
				if err != nil {
					break
				}
			}
			body := buf.String()
			var cmds []json.RawMessage
			if json.Unmarshal([]byte(body), &cmds) == nil {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("[" + strings.TrimSuffix(strings.Repeat("{},", len(cmds)), ",") + "]"))
				return
			}
			if !strings.Contains(body, `"show"`) {
				mu.Lock()
				batches = append(batches, body)
				mu.Unlock()
				_, _ = w.Write([]byte("{}"))
				return
			}
		}
		_, _ = w.Write([]byte(`{"show":{"interface":{"id":"Wireguard0","link":"up","state":"up",
			"summary":{"layer":{"conf":"running","link":"running"}},
			"wireguard":{"status":"up","peer":[{"online":true}]}}}}`))
	}))
	t.Cleanup(srv.Close)

	tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
	q := query.NewQueries(query.Deps{Getter: tr, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
	// Имитируем KeenOS 5.01 (ASC 2.0 без ASC 3.0): CPS/I1 требует awg_proxy, а обычный AWG 2.0 идёт нативным ASC.
	q.SystemInfo.Adopt(ndms.Version{Release: "5.01.03.0-0"}, "test")
	if err := ndmsinfo.Init(context.Background(), q.SystemInfo, time.Second); err != nil {
		t.Fatalf("ndmsinfo.Init: %v", err)
	}
	t.Cleanup(ndmsinfo.Reset)

	sc := command.NewSaveCoordinator(tr, nopPublisher{}, 500*time.Millisecond, 5*time.Second, 0, nil)
	cmds := command.NewCommands(command.Deps{Poster: tr, Save: sc, Queries: q, IsOS5: func() bool { return true }})
	op := nwg.NewOperator(q, cmds, tr, nil)
	t.Cleanup(func() { op.Close(); tr.Close() })

	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	s.SetOrchestrator(orchestrator.New(nil, nil, op, nil, nil, nil))

	oldPeerKey := "b2xkLXBlZXIta2V5LTMyLWJ5dGVzLXBhZGRpbmctMDE="
	newPeerKey := "bmV3LXBlZXIta2V5LTMyLWJ5dGVzLXBhZGRpbmctMDI="
	newPrivKey := "bmV3LXByaXYta2V5LTMyLWJ5dGVzLXBhZGRpbmctMDM="
	newPSK := "bmV3LXBzay1rZXktMzItYnl0ZXMtcGFkZGluZy0wMDA0="

	// old: I1 задан -> UsesProxyPath=true на 5.01.
	old := &storage.AWGTunnel{
		ID: "awg20", Name: "Proxy->ASC", Backend: "nativewg",
		Interface: storage.AWGInterface{
			PrivateKey:     "b2xkLXByaXYta2V5LTMyLWJ5dGVzLXBhZGRpbmctMDA=",
			Address:        "10.2.0.2/32",
			MTU:            1220,
			AWGObfuscation: storage.AWGObfuscation{Jc: 3, Jmin: 20, Jmax: 50, H1: "1", H2: "2", H3: "3", H4: "4", I1: "<b 0102>"},
		},
		Peer: storage.AWGPeer{PublicKey: oldPeerKey, Endpoint: "185.1.1.1:51820", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	// updated: I1 снят -> UsesProxyPath=false на 5.01 (ASC 2.0), при этом меняются PrivateKey, Peer.PublicKey и PSK.
	updated := &storage.AWGTunnel{
		ID: "awg20", Name: "Proxy->ASC", Backend: "nativewg",
		Interface: storage.AWGInterface{
			PrivateKey:     newPrivKey,
			Address:        "10.9.0.2/32",
			DNS:            "10.9.0.1",
			MTU:            1220,
			AWGObfuscation: storage.AWGObfuscation{Jc: 3, Jmin: 20, Jmax: 50, H1: "1", H2: "2", H3: "3", H4: "4"},
		},
		Peer: storage.AWGPeer{PublicKey: newPeerKey, PresharedKey: newPSK, Endpoint: "185.2.2.2:443", AllowedIPs: []string{"0.0.0.0/0"}},
	}
	if err := s.Update(context.Background(), old, updated); err != nil {
		t.Fatalf("Update across UsesProxyPath flip failed: %v", err)
	}
	mu.Lock()
	joined := strings.Join(batches, "\n")
	mu.Unlock()
	for _, want := range []string{newPrivKey, `"no":true`, oldPeerKey, newPeerKey, newPSK, "185.2.2.2:443", "10.9.0.2", "10.9.0.1"} {
		if !strings.Contains(joined, want) {
			t.Fatalf("переход UsesProxyPath (awg_proxy -> ASC) обязан синхронизировать %q до Start: batches=%s", want, joined)
		}
	}
}
