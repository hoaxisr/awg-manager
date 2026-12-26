package nwg

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/netutil"
)

type fakeObfRunner struct {
	mu      sync.Mutex
	started map[string]*storage.Obfuscator
	ips     map[string]string // адрес сервера, отданный релею на Start
	alive   map[string]bool
	starts  map[string]int
	// failStart — настоящий Runner отказывает на занятом loopback-порту и на
	// недокачанном бинаре; без этого пути отказа не проверить.
	failStart error
}

func newFakeObfRunner() *fakeObfRunner {
	return &fakeObfRunner{started: map[string]*storage.Obfuscator{}, ips: map[string]string{}, alive: map[string]bool{}}
}

func (f *fakeObfRunner) Start(_ context.Context, id string, o *storage.Obfuscator, ip string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.failStart != nil {
		return f.failStart
	}
	// Настоящий Runner идемпотентен по СОДЕРЖИМОМУ INI: живой процесс с тем
	// же конфигом он не трогает (runner.go). Фейк обязан это повторять —
	// иначе тест не отличит перезапуск релея от бесплодного повторного Start.
	if f.alive[id] && f.started[id] != nil &&
		obfuscator.RenderConf(f.started[id], f.ips[id]) == obfuscator.RenderConf(o, ip) {
		return nil
	}
	cp := *o
	f.started[id] = &cp
	if f.ips == nil {
		f.ips = map[string]string{}
	}
	f.ips[id] = ip
	f.alive[id] = true
	if f.starts == nil {
		f.starts = map[string]int{}
	}
	f.starts[id]++
	return nil
}

// startCount — сколько раз релей поднимали: перезапуск при смене адреса
// target'а иначе не отличить от «ничего не делали».
func (f *fakeObfRunner) startCount(id string) int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.starts[id]
}

func (f *fakeObfRunner) Stop(id string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	delete(f.alive, id)
	return nil
}

// setFailStart заставляет следующий Start отказать.
func (f *fakeObfRunner) setFailStart(err error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.failStart = err
}

func (f *fakeObfRunner) Alive(id string) bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.alive[id]
}

func (f *fakeObfRunner) Backend(id string) string {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.alive[id] {
		return "process"
	}
	return ""
}

// captureNDMS: GET /show/ip/route → default via ISP0; POST — копит тела и отвечает
// пустым объектом (batch — массивом той же длины). Ходит через transport.Client,
// который реализует и query.Getter, и command.Poster — поэтому и RCI-батч, и
// RouteCommands приходят на этот же сервер.
//
// Запрос состояния интерфейса (POST {"show":…}) в posts не попадает — там
// только команды. Запись Wireguard3 в списке задаёт ifaceResp (состояние
// читается из снимка списка, F546), по умолчанию — голая запись.
type captureNDMS struct {
	srv       *httptest.Server
	mu        sync.Mutex
	posts     []string
	failBatch bool   // RCI-батч (массив команд) отвечает 500
	failRoute bool   // команды маршрута отвечают отказом во вложенном status
	ifaceResp string // запись Wireguard3 в списке /show/interface/
	rcResp    string // её настройки в /show/rc/interface/
	// confLines — строки running-config: по ним снятие host-route находит
	// СВОИ записи (по метке !awgm-) и снимает их парной формой.
	confLines []string
}

func newCaptureNDMS(t *testing.T) *captureNDMS {
	t.Helper()
	c := &captureNDMS{}
	c.srv = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/show/running-config") {
			c.mu.Lock()
			lines := append([]string{}, c.confLines...)
			c.mu.Unlock()
			_ = json.NewEncoder(w).Encode(map[string]any{"message": lines})
			return
		}
		// Список интерфейсов: туннель и WAN'ы, через которые тесты ставят
		// host-route, — команды по ним идут только после подтверждения (F546).
		if r.Method == http.MethodGet && r.URL.Path == "/show/interface/" {
			c.mu.Lock()
			wg3 := c.ifaceResp
			c.mu.Unlock()
			if wg3 == "" {
				wg3 = `{"id":"Wireguard3","type":"Wireguard"}`
			}
			_, _ = w.Write([]byte(`{"Wireguard3":` + wg3 + `,
				"ISP0":{"id":"ISP0"},"ISP1":{"id":"ISP1"},"PPPoE0":{"id":"PPPoE0"}}`))
			return
		}
		if r.Method == http.MethodGet && r.URL.Path == "/show/rc/interface/" {
			c.mu.Lock()
			rc := c.rcResp
			c.mu.Unlock()
			_, _ = w.Write([]byte(`{"Wireguard3":{` + rc + `}}`))
			return
		}
		if r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/show/ip/route") {
			_ = json.NewEncoder(w).Encode([]map[string]any{{"destination": "0.0.0.0/0", "interface": "ISP0"}})
			return
		}
		b, _ := io.ReadAll(r.Body)
		if strings.Contains(string(b), `"show"`) {
			_, _ = w.Write([]byte(`{"show":{"interface":{}}}`))
			return
		}
		c.mu.Lock()
		c.posts = append(c.posts, string(b))
		failBatch, failRoute := c.failBatch, c.failRoute
		c.mu.Unlock()
		if failRoute && strings.Contains(string(b), `"route"`) {
			// Форма отказа роутера: HTTP 200 и ошибка во вложенном status.
			_, _ = w.Write([]byte(`{"ip":{"route":{"status":[{"status":"error","message":"invalid destination host"}]}}}`))
			return
		}
		if strings.HasPrefix(strings.TrimSpace(string(b)), "[") {
			if failBatch {
				http.Error(w, "boom", http.StatusInternalServerError)
				return
			}
			var arr []any
			_ = json.Unmarshal(b, &arr)
			_ = json.NewEncoder(w).Encode(make([]map[string]any, len(arr)))
			return
		}
		_ = json.NewEncoder(w).Encode(map[string]any{})
	}))
	t.Cleanup(c.srv.Close)
	return c
}

func (c *captureNDMS) joined() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	return strings.Join(c.posts, "\n")
}

// firstPostWith — индекс первого тела с подстрокой, -1 если такого нет.
// Нужен для порядка «сначала батч, потом host-route».
func (c *captureNDMS) firstPostWith(sub string) int {
	c.mu.Lock()
	defer c.mu.Unlock()
	for i, p := range c.posts {
		if strings.Contains(p, sub) {
			return i
		}
	}
	return -1
}

// obfIfaceOnRelay — запись интерфейса на нашем релее: conf=running, peer
// смотрит в 127.0.0.1:39000 (LocalPort из obfStored), online — по аргументу.
func obfIfaceOnRelay(online bool) string {
	return `{"id":"Wireguard3","type":"Wireguard","link":"up",
		"summary":{"layer":{"conf":"running"}},
		"wireguard":{"status":"up","peer":[{"online":` + strconv.FormatBool(online) + `,"via":"ISP1",
			"remote-endpoint-address":"127.0.0.1","remote-port":39000}]}}`
}

func newObfOperator(t *testing.T, n *captureNDMS, fr *fakeObfRunner) *OperatorNativeWG {
	t.Helper()
	tr := transport.NewWithURL(n.srv.URL, transport.NewSemaphore(2))
	q := query.NewQueries(query.Deps{Getter: tr, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
	// Save обязателен: mutation.go зовёт save.Request() без nil-гарда.
	sc := command.NewSaveCoordinator(tr, startNopPublisher{}, time.Hour, time.Hour, 0, nil)
	sc.SetSaveTimings(command.SaveEventCap, 0, command.SaveAfterRemoval) // без шины событий
	cmds := command.NewCommands(command.Deps{Poster: tr, Save: sc, Queries: q, IsOS5: func() bool { return true }})
	op := &OperatorNativeWG{
		queries:      q,
		commands:     cmds,
		transport:    tr,
		kmod:         NewKmodManager(nil),
		appLog:       logging.NewScopedLogger(nil, logging.GroupTunnel, logging.SubOps),
		supportsASC:  func() bool { return true },
		supportsASC3: func() bool { return true },
		resolveFn:    func(string) (string, int, error) { return "203.0.113.5", 51824, nil },
	}
	t.Cleanup(op.Close)
	op.SetObfuscator(fr)
	return op
}

func obfStored() *storage.AWGTunnel {
	return &storage.AWGTunnel{
		ID: "awg20", Name: "phobos", Backend: "nativewg", NWGIndex: 3, ISPInterface: "ISP0",
		Interface: storage.AWGInterface{Address: "10.25.0.4/32", MTU: 1420, PrivateKey: "k"},
		Peer:      storage.AWGPeer{PublicKey: "PUB", Endpoint: "127.0.0.1:39000", AllowedIPs: []string{"0.0.0.0/0"}},
		Obfuscator: &storage.Obfuscator{
			Flavor: storage.ObfuscatorFlavorPhobos, Target: "vpn.example.com:51824",
			Key: "k", Masking: "STUN", MaxDummy: 4, LocalPort: 39000,
		},
	}
}

func withObfDirs(t *testing.T) {
	t.Helper()
	oc, orun := obfuscator.ConfDir, obfuscator.RunDir
	obfuscator.ConfDir, obfuscator.RunDir = t.TempDir(), t.TempDir()
	t.Cleanup(func() { obfuscator.ConfDir, obfuscator.RunDir = oc, orun })
}

func TestStartObfuscated_RunnerRouteEndpointUp(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	if err := op.Start(context.Background(), obfStored()); err != nil {
		t.Fatal(err)
	}
	if !fr.Alive("awg20") {
		t.Fatal("runner not started")
	}
	posts := n.joined()
	for _, want := range []string{`"host":"203.0.113.5"`, `"interface":"ISP0"`, `"comment":"awgm-obfuscator awg20"`, `127.0.0.1:39000`, `"PUB"`} {
		if !strings.Contains(posts, want) {
			t.Errorf("missing %q in RCI posts:\n%s", want, posts)
		}
	}
	if op.GetTrackedEndpointIP("awg20") != "203.0.113.5" {
		t.Fatal("target IP must be tracked for ResolvedEndpointIP persist")
	}
	// WAN для host-route читается после подъёма интерфейса — значит и сам
	// маршрут ставится после батча.
	batch, route := n.firstPostWith(`"up":true`), n.firstPostWith(`"host":"203.0.113.5"`)
	if batch < 0 || route < 0 || batch > route {
		t.Fatalf("host-route обязан идти после батча (batch=%d route=%d):\n%s", batch, route, posts)
	}
}

// F482: релей и host-route обязаны смотреть на один и тот же IP — второй
// независимый резолв на round-robin/DDNS давал разные адреса и петлю.
func TestStartObfuscated_SameIPForRelayAndRoute(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	op.resolveFn = sequenceResolver("198.51.100.1", "198.51.100.2")
	if err := op.startObfuscated(context.Background(), obfStored(), ifaceOf(obfStored())); err != nil {
		t.Fatal(err)
	}
	route := n.lastRouteHost()
	if got := fr.ips["awg20"]; got == "" || got != route {
		t.Fatalf("релей на %q, host-route на %q", got, route)
	}
}

// Отказ релея после резолва не должен сдвигать трекер на новый адрес: иначе
// на следующем старте prevIP == новому, и host-route под прежним адресом
// остаётся на роутере сиротой навсегда.
func TestStartObfuscated_RelayFailureKeepsPrevRouteIP(t *testing.T) {
	for _, tc := range []struct {
		name  string
		start func(op *OperatorNativeWG, st *storage.AWGTunnel) error
	}{
		{"Start", func(op *OperatorNativeWG, st *storage.AWGTunnel) error {
			return op.startObfuscated(context.Background(), st, ifaceOf(st))
		}},
		{"SyncObfuscator", func(op *OperatorNativeWG, st *storage.AWGTunnel) error {
			_, err := op.SyncObfuscator(context.Background(), st)
			return err
		}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			withObfDirs(t)
			n := newCaptureNDMS(t)
			fr := newFakeObfRunner()
			op := newObfOperator(t, n, fr)
			op.resolveFn = sequenceResolver("198.51.100.1", "198.51.100.2")
			if err := tc.start(op, obfStored()); err != nil {
				t.Fatal(err)
			}
			fr.setFailStart(errors.New("порт занят"))
			if err := tc.start(op, obfStored()); err == nil {
				t.Fatal("ждали отказ релея")
			}
			fr.setFailStart(nil)
			if err := tc.start(op, obfStored()); err != nil {
				t.Fatal(err)
			}
			if !strings.Contains(n.joined(), `"host":"198.51.100.1","interface":"ISP0","no":true`) {
				t.Fatalf("host-route под прежним адресом не снят:\n%s", n.joined())
			}
		})
	}
}

// F486: то же для отказа RCI-батча — резолв уже сдвинул трекер на новый адрес,
// а маршрут остался под прежним.
func TestStartObfuscated_BatchFailureKeepsPrevRouteIP(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	op.resolveFn = sequenceResolver("198.51.100.1", "198.51.100.2")
	if err := op.startObfuscated(context.Background(), obfStored(), ifaceOf(obfStored())); err != nil {
		t.Fatal(err)
	}
	n.failBatch = true
	if err := op.startObfuscated(context.Background(), obfStored(), ifaceOf(obfStored())); err == nil {
		t.Fatal("ждали отказ батча")
	}
	n.failBatch = false
	if err := op.startObfuscated(context.Background(), obfStored(), ifaceOf(obfStored())); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(n.joined(), `"host":"198.51.100.1","interface":"ISP0","no":true`) {
		t.Fatalf("host-route под прежним адресом не снят:\n%s", n.joined())
	}
}

// sequenceResolver — каждый вызов отдаёт следующий адрес (последний — дальше
// повторяется): так ведёт себя round-robin/DDNS между двумя резолвами.
func sequenceResolver(ips ...string) func(string) (string, int, error) {
	var mu sync.Mutex
	i := 0
	return func(string) (string, int, error) {
		mu.Lock()
		defer mu.Unlock()
		ip := ips[min(i, len(ips)-1)]
		i++
		return ip, 51824, nil
	}
}

// lastRouteHost — host последней постановки нашего host-route ("" — не было).
func (c *captureNDMS) lastRouteHost() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	for i := len(c.posts) - 1; i >= 0; i-- {
		p := c.posts[i]
		if !strings.Contains(p, `"comment":"awgm-obfuscator`) {
			continue
		}
		if _, rest, ok := strings.Cut(p, `"host":"`); ok {
			host, _, _ := strings.Cut(rest, `"`)
			return host
		}
	}
	return ""
}

// Start прилетает на каждый WAN-up и на рестарт демона: если интерфейс уже
// поднят на наш релей, батч по нему — churn. Маршрут ставится всё равно.
func TestStartObfuscated_AlreadyUpOnRelay_SkipsBatch(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	n.ifaceResp = obfIfaceOnRelay(true)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)

	if err := op.Start(context.Background(), obfStored()); err != nil {
		t.Fatal(err)
	}
	if !fr.Alive("awg20") {
		t.Fatal("релей обязан быть запущен и на уже поднятом интерфейсе")
	}
	posts := n.joined()
	for _, forbidden := range []string{`"up":true`, `"connect"`, `127.0.0.1:39000`} {
		if strings.Contains(posts, forbidden) {
			t.Fatalf("батч по живому интерфейсу: %q в постах:\n%s", forbidden, posts)
		}
	}
	if !strings.Contains(posts, `"host":"203.0.113.5"`) {
		t.Fatalf("host-route обязан стоять и без батча:\n%s", posts)
	}
}

// Залипший интерфейс (conf=running, порт релея тот же, но пир offline — KN-1910)
// обязан получить батч: иначе он останется мёртвым навсегда.
func TestStartObfuscated_RunningButPeerOffline_SendsBatch(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	n.ifaceResp = obfIfaceOnRelay(false)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)

	if err := op.Start(context.Background(), obfStored()); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(n.joined(), `"up":true`) {
		t.Fatalf("залипший интерфейс обязан получить батч:\n%s", n.joined())
	}
}

// ISPInterface пуст: WAN берётся из peer.via, прочитанного после батча.
func TestStartObfuscated_HostRouteViaFreshPeerVia(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	// conf не running → батч уходит, а peer.via читается для маршрута.
	n.ifaceResp = `{"id":"Wireguard3","type":"Wireguard","link":"up",
		"wireguard":{"status":"up","peer":[{"online":true,"via":"PPPoE0"}]}}`
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ISPInterface = ""

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(n.joined(), `"interface":"PPPoE0"`) {
		t.Fatalf("host-route обязан идти через свежий peer.via:\n%s", n.joined())
	}
}

// Привязку сняли («авто») вместе с target: на роутере via ещё прежний, но это
// снятая привязка, а не выбор NDMS, — маршрут идёт через дефолтный шлюз. Так же,
// если той же правкой сменился ключ: на роутере пир ещё с прежним.
func TestSyncObfuscator_BindingRemoved_IgnoresStaleVia(t *testing.T) {
	for _, key := range []string{"PUB", "OLD"} {
		t.Run(key, func(t *testing.T) { bindingRemoved(t, key) })
	}
}

func bindingRemoved(t *testing.T, routerKey string) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	n.ifaceResp = `{"id":"Wireguard3","type":"Wireguard","link":"up",
		"wireguard":{"status":"up","peer":[{"online":true,"via":"PPPoE0"}]}}`
	n.rcResp = `"wireguard":{"peer":[{"key":"` + routerKey + `","connect":{"via":"PPPoE0"}}]}`
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()
	st.ISPInterface = ""
	if _, err := op.SyncObfuscator(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(n.joined(), `"interface":"ISP0"`) {
		t.Fatalf("host-route не через дефолтный шлюз:\n%s", n.joined())
	}
}

// ISPInterface пуст и peer.via в RCI нет — WAN берётся у дефолтного шлюза.
func TestStartObfuscated_HostRouteViaDefaultGateway(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ISPInterface = ""
	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(n.joined(), `"interface":"ISP0"`) {
		t.Fatalf("host route must go via default gateway ISP0:\n%s", n.joined())
	}
}

// Туннель, ставший обфусцированным на ходу, мог оставить запись endpoint-стража:
// в режиме viaNDMS она переписала бы loopback-endpoint реальным адресом сервера.
func TestStartObfuscated_DropsEndpointGuardEntry(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	op.guardRegister(st.ID, guardEntry{
		iface: "nwg3", pubkey: "PUB", endpoint: "203.0.113.5:51824",
		spec: "vpn.example.com:51824", name: "Wireguard3", mode: guardNDMS,
	})

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	// Прежняя запись (viaNDMS) переписала бы loopback-endpoint реальным
	// адресом сервера. На её место встаёт запись про target релея: она
	// endpoint не трогает вовсе, а следит за DDNS у самого обфускатора.
	e, ok := op.guardGet(st.ID)
	if !ok {
		t.Fatal("за target'ом релея никто не следит")
	}
	if e.mode != guardRelay {
		t.Fatalf("режим стража не тот: %+v", e)
	}
	if e.spec != st.Obfuscator.Target {
		t.Fatalf("страж следит не за target'ом: %q", e.spec)
	}
}

// Литеральный адрес в target'е резолвить нечего — записи стража быть не должно.
func TestStartObfuscated_LiteralTargetNeedsNoGuard(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()
	st.Obfuscator.Target = "203.0.113.5:51824"

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	if op.guardHas(st.ID) {
		t.Fatal("за литералом следить нечего")
	}
}

// Остановленный туннель страж чинить не должен: рестарт релея поднял бы
// процесс, который только что погасили.
func TestStopObfuscated_DropsGuardEntry(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	if !op.guardHas(st.ID) {
		t.Fatal("подготовка: записи стража нет")
	}
	op.stopObfuscated(context.Background(), st)

	if op.guardHas(st.ID) {
		t.Fatal("после Stop страж обязан забыть туннель")
	}
}

// WAN совпал с собственным интерфейсом туннеля — маршрут был бы петлёй.
// Start не валится, но причина обязана доехать до пользователя через Details.
func TestStartObfuscated_RouteLoopRefused_ShowsInDetails(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ISPInterface = "Wireguard3" // == NewNWGNames(st.NWGIndex).NDMSName

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatalf("Start не должен валиться из-за маршрута: %v", err)
	}
	if strings.Contains(n.joined(), `"route"`) {
		t.Fatalf("маршрут через сам туннель ставить нельзя:\n%s", n.joined())
	}

	info := tunnel.StateInfo{State: tunnel.StateRunning}
	op.overlayObfuscatorState(st, &info)
	if info.State != tunnel.StateRunning {
		t.Fatalf("состояние менять не надо: %+v", info)
	}
	if !strings.HasPrefix(info.Details, obfRouteDetailsPrefix) || !strings.Contains(info.Details, "Wireguard3") {
		t.Fatalf("Details не объясняет отсутствие маршрута: %q", info.Details)
	}
}

// Успешный маршрут стирает прежнюю причину: перезапуск после почившего WAN
// не должен вечно показывать старую жалобу.
func TestStartObfuscated_SuccessfulRouteClearsDetails(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ISPInterface = "Wireguard3"
	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}

	st.ISPInterface = "ISP0"
	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	info := tunnel.StateInfo{State: tunnel.StateRunning}
	op.overlayObfuscatorState(st, &info)
	if info.Details != "" {
		t.Fatalf("причина должна быть снята: %q", info.Details)
	}
}

// После рестарта демона trackedIP пуст, а в записи лежит прежний IP target'а:
// маршрут под ним обязан быть снят, иначе останется сиротой навсегда.
func TestStartObfuscated_RemovesStaleTargetRoute(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ResolvedEndpointIP = "198.51.100.1"
	// Прежняя запись живёт в конфигурации роутера с нашей меткой — по ней её
	// и находят: слепой залп по адресу снёс бы заодно чужие записи.
	n.confLines = []string{"ip route 198.51.100.1 ISP0 auto !awgm-obfuscator awg20"}

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(n.joined(), `"host":"198.51.100.1","interface":"ISP0","no":true`) {
		t.Fatalf("прежний host-route не снят:\n%s", n.joined())
	}
	if !strings.Contains(n.joined(), `"host":"203.0.113.5"`) {
		t.Fatalf("новый host-route не поставлен:\n%s", n.joined())
	}
}

func TestStartObfuscated_BatchFailureRollsBack(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	n.failBatch = true
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	if err := op.Start(context.Background(), obfStored()); err == nil {
		t.Fatal("expected error")
	}
	if fr.Alive("awg20") {
		t.Fatal("relay must be stopped after failed batch")
	}
	// Маршрут ставится после батча — снимать на откате нечего.
	if strings.Contains(n.joined(), `"host":"203.0.113.5"`) {
		t.Fatalf("host-route не должен ни ставиться, ни сниматься при отказе батча:\n%s", n.joined())
	}
}

// На бутe DNS может быть ещё не готов: отказ резолва не имеет права оставить
// интерфейс поднятым без релея — до RCI-команд дело не доходит вовсе.
func TestStartObfuscated_ResolveFailure_LeavesNDMSUntouched(t *testing.T) {
	withObfDirs(t)
	stubResolveGap(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	op.resolveFn = func(string) (string, int, error) { return "", 0, errors.New("no DNS") }

	if err := op.Start(context.Background(), obfStored()); err == nil {
		t.Fatal("Start обязан упасть на отказе резолва")
	}
	if fr.Alive("awg20") {
		t.Fatal("релей обязан быть погашен")
	}
	if n.joined() != "" {
		t.Fatalf("NDMS-команд быть не должно:\n%s", n.joined())
	}
}

// RestartObfuscatorRelay — смена выключателя «ядро/процесс»: перезапуск идёт
// под тем же per-tunnel замком, что и действия оркестратора.
func TestRestartObfuscatorRelay_RestartsUnderLock(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	stored := obfStored()
	op.tunnelLookup = func(id string) (*storage.AWGTunnel, error) { return stored, nil }
	var owners []string
	op.tunnelLock = func(ctx context.Context, id, owner string, work func() error) error {
		owners = append(owners, owner)
		return work()
	}
	if err := op.RestartObfuscatorRelay(context.Background(), stored.ID); err != nil {
		t.Fatal(err)
	}
	if len(owners) != 1 || owners[0] != "obfuscator-backend" || fr.starts[stored.ID] != 1 {
		t.Fatalf("owners=%v starts=%v", owners, fr.starts)
	}
}

func TestSyncKmodSlot_NoopForObfuscated(t *testing.T) {
	op := &OperatorNativeWG{appLog: logging.NewScopedLogger(nil, logging.GroupTunnel, logging.SubOps)}
	t.Cleanup(op.Close)
	if err := op.SyncKmodSlot(context.Background(), obfStored()); err != nil {
		t.Fatal(err)
	}
	if err := op.RestoreKmodTunnel(context.Background(), obfStored()); err != nil {
		t.Fatal(err)
	}
}

func TestStopObfuscated_StopsRunnerAndRemovesRoute(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ResolvedEndpointIP = "203.0.113.5"
	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	// Без сброса ассерт ниже удовлетворяла бы слепая уборка со СТАРТА, и тест
	// оставался бы зелёным, даже если Stop маршрут не трогает вовсе.
	n.reset()
	if err := op.Stop(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	if fr.Alive("awg20") {
		t.Fatal("runner still alive")
	}
	// WAN записи известен (его запомнил Start), поэтому снятие идёт парной
	// формой: соседний маршрут на тот же адрес через другой канал — не наш.
	if !strings.Contains(n.joined(), `"host":"203.0.113.5","interface":"ISP0","no":true`) {
		t.Fatalf("host route not removed:\n%s", n.joined())
	}
}

// У двух туннелей target может резолвиться в один IP: host-route до него общий,
// и Stop одного не имеет права обрубить второй.
func TestStopObfuscated_SharedHostRouteKeptForNeighbour(t *testing.T) {
	for _, tc := range []struct {
		name        string
		held        netutil.RouteHolders
		wantRemoved bool
	}{
		{"обфусцированный сосед держит запись", netutil.RouteHolders{Obfuscated: true, Any: true}, false},
		{"строка kernel-соседа своя", netutil.RouteHolders{Kernel: true, Any: true}, true},
		{"соседа нет", netutil.RouteHolders{}, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			withObfDirs(t)
			n := newCaptureNDMS(t)
			fr := newFakeObfRunner()
			op := newObfOperator(t, n, fr)
			var gotID, gotIP string
			op.SetObfuscatorRouteSharing(func(excludeID, ip string) netutil.RouteHolders {
				gotID, gotIP = excludeID, ip
				return tc.held
			})
			st := obfStored()
			st.ResolvedEndpointIP = "203.0.113.5"
			n.confLines = []string{"ip route 203.0.113.5 ISP0 auto !awgm-obfuscator awg20"}

			if err := op.Stop(context.Background(), st); err != nil {
				t.Fatal(err)
			}
			if gotID != st.ID || gotIP != "203.0.113.5" {
				t.Fatalf("шов вызван с (%q, %q)", gotID, gotIP)
			}
			removed := n.firstPostWith(`"host":"203.0.113.5"`) >= 0
			if removed != tc.wantRemoved {
				t.Fatalf("removed = %v, want %v:\n%s", removed, tc.wantRemoved, n.joined())
			}
		})
	}
}

func TestDeleteObfuscated_RemovesConf(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	if err := obfuscator.WriteConf(st.ID, st.Obfuscator, "203.0.113.5"); err != nil {
		t.Fatal(err)
	}
	if err := op.Delete(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(obfuscator.ConfPath(st.ID)); !os.IsNotExist(err) {
		t.Fatalf("conf must be removed, stat err = %v", err)
	}
}

func TestGetState_ObfuscatorDown_IsBrokenWithDetails(t *testing.T) {
	// Полный GetState требует RCI show interface; проверяем чистый оверлей.
	fr := newFakeObfRunner()
	op := &OperatorNativeWG{appLog: logging.NewScopedLogger(nil, logging.GroupTunnel, logging.SubOps)}
	t.Cleanup(op.Close)
	op.SetObfuscator(fr)
	info := tunnel.StateInfo{State: tunnel.StateRunning}
	op.overlayObfuscatorState(obfStored(), &info)
	if info.State != tunnel.StateBroken || info.Details != obfuscator.DetailsNotRunning {
		t.Fatalf("%+v", info)
	}
	info = tunnel.StateInfo{State: tunnel.StateStopped}
	op.overlayObfuscatorState(obfStored(), &info)
	if info.State != tunnel.StateStopped || info.Details != "" {
		t.Fatalf("stopped must not be overlaid: %+v", info)
	}
}

func TestObfSlotPredicate_LiveRelayCountsAsSlot(t *testing.T) {
	fr := newFakeObfRunner()
	op := &OperatorNativeWG{appLog: logging.NewScopedLogger(nil, logging.GroupTunnel, logging.SubOps)}
	t.Cleanup(op.Close)
	op.SetObfuscator(fr)
	st := obfStored()
	pred := op.obfSlotPredicate(st)
	if pred(39000) {
		t.Fatal("релея нет — слота нет")
	}
	_ = fr.Start(context.Background(), st.ID, st.Obfuscator, "203.0.113.5")
	if !pred(39000) {
		t.Fatal("живой релей на своём порту = слот")
	}
	if pred(39001) {
		t.Fatal("чужой порт слотом быть не может")
	}
}

func TestSyncObfuscator_MovesHostRouteToNewTarget(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ResolvedEndpointIP = "198.51.100.1" // маршрут стоит под прежним адресом target
	n.confLines = []string{"ip route 198.51.100.1 ISP0 auto !awgm-obfuscator awg20"}

	targetIP, err := op.SyncObfuscator(context.Background(), st)
	if err != nil {
		t.Fatal(err)
	}
	if targetIP != "203.0.113.5" {
		t.Fatalf("targetIP = %q", targetIP)
	}
	if !fr.Alive(st.ID) {
		t.Fatal("релей должен быть перезапущен")
	}
	posts := n.joined()
	if !strings.Contains(posts, `"host":"198.51.100.1","interface":"ISP0","no":true`) {
		t.Fatalf("старый host-route не снят:\n%s", posts)
	}
	if !strings.Contains(posts, `"host":"203.0.113.5"`) {
		t.Fatalf("новый host-route не поставлен:\n%s", posts)
	}
}

// Петля могла осесть в ЗАПИСИ туннеля под прежними версиями (трекер её не
// принимает с F230). Маршрута под этим адресом никогда не было: Start не имеет
// права слать в NDMS no-route на собственный loopback.
//
// Состояние готовим именно записью: через trackEndpointIP оно больше не
// создаётся, и тест, оставленный на прежней подготовке, проходил бы при любом
// содержимом obfRouteIP — то есть сторожил бы пустоту.
func TestStartObfuscated_LoopbackTrackedIPIsNotRemoved(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ResolvedEndpointIP = "127.0.0.1" // наследство прежней версии в записи
	// Запись в конфигурации есть — значит если фильтр loopback пропадёт,
	// снятие реально уйдёт в роутер, и тест это увидит.
	n.confLines = []string{"ip route 127.0.0.1 ISP0 auto !awgm-obfuscator awg20"}

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	posts := n.joined()
	if strings.Contains(posts, `"host":"127.0.0.1"`) {
		t.Fatalf("маршрут на loopback не трогаем:\n%s", posts)
	}
	// И не снимаем ничего вовсе: отброшенный prevIP не должен превращаться
	// в no-route (в том числе с пустым host).
	if rm := n.routeRemovals(); len(rm) > 0 {
		t.Fatalf("снятие на пустом prevIP: %v", rm)
	}
	if !strings.Contains(posts, `"host":"203.0.113.5"`) {
		t.Fatalf("новый host-route не поставлен:\n%s", posts)
	}
}

// Не только петля: в записи туннеля мог осесть и «неуказанный» 0.0.0.0 —
// фильтрующий DNS отдаёт его на заблокированный домен. Маршрута под ним не
// было, снимать нечего.
func TestStartObfuscated_UnroutableStoredIPIsNotRemoved(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	fr := newFakeObfRunner()
	op := newObfOperator(t, n, fr)
	st := obfStored()
	st.ResolvedEndpointIP = "0.0.0.0"
	// Как и у loopback: запись в конфигурации есть, чтобы пропажа фильтра
	// была видна — снятие ушло бы в роутер.
	n.confLines = []string{"ip route 0.0.0.0 ISP0 auto !awgm-obfuscator awg20"}

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	posts := n.joined()
	if strings.Contains(posts, `"host":"0.0.0.0"`) {
		t.Fatalf("маршрут на «неуказанный» адрес не трогаем:\n%s", posts)
	}
	if !strings.Contains(posts, `"host":"203.0.113.5"`) {
		t.Fatalf("новый host-route не поставлен:\n%s", posts)
	}
}

func TestStartPlainWG_WithoutObfuscator_StillRejected(t *testing.T) {
	op := newObfOperator(t, newCaptureNDMS(t), newFakeObfRunner())
	st := obfStored()
	st.Obfuscator = nil
	if err := op.Start(context.Background(), st); err != tunnel.ErrNotObfuscated {
		t.Fatalf("got %v", err)
	}
}

// F236: у v6-таргета host-route выражается формой ipv6 с prefix /128. Без
// флага V6 запрос уходил v4-формой, роутер отвечал «invalid destination host»,
// и маршрута не было вовсе — трафик релея уходил в сам туннель.
func TestAddObfHostRoute_V6TargetUsesIPv6Form(t *testing.T) {
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, &fakeObfRunner{})
	stored := obfStored()

	if err := op.addObfHostRoute(context.Background(), stored, "2001:db8::5", "ISP0"); err != nil {
		t.Fatalf("addObfHostRoute: %v", err)
	}

	if n.firstPostWith(`"prefix":"2001:db8::5/128"`) < 0 {
		t.Fatalf("v6 host-route ушёл не той формой: %v", n.posts)
	}
	if n.firstPostWith(`"host":"2001:db8::5"`) >= 0 {
		t.Fatalf("v4-форма с v6-адресом отвергается роутером: %v", n.posts)
	}
	// Без WAN маршрут бессмыслен (трафик релея уйдёт в сам туннель), без
	// метки владения его не отличить от чужого при уборке.
	if n.firstPostWith(`"interface":"ISP0"`) < 0 {
		t.Fatalf("v6 host-route без WAN: %v", n.posts)
	}
	if n.firstPostWith(`"comment":"awgm-obfuscator awg20"`) < 0 {
		t.Fatalf("v6 host-route без метки владения: %v", n.posts)
	}
}

// v4-таргет как был.
func TestAddObfHostRoute_V4TargetUsesIPv4Form(t *testing.T) {
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, &fakeObfRunner{})
	stored := obfStored()

	if err := op.addObfHostRoute(context.Background(), stored, "203.0.113.5", "ISP0"); err != nil {
		t.Fatalf("addObfHostRoute: %v", err)
	}

	if n.firstPostWith(`"host":"203.0.113.5"`) < 0 {
		t.Fatalf("v4 host-route ушёл не той формой: %v", n.posts)
	}
}

// routeRemovals — посты, снимающие маршрут (снятие адреса интерфейса под эту
// проверку не подпадает: там нет ключа "route").
func (c *captureNDMS) routeRemovals() []string {
	c.mu.Lock()
	defer c.mu.Unlock()
	var out []string
	for _, p := range c.posts {
		if strings.Contains(p, `"route"`) && strings.Contains(p, `"no":true`) {
			out = append(out, p)
		}
	}
	return out
}

// reset забывает накопленные посты: нужен, когда проверяется ВТОРОЙ Start,
// а первый только готовит состояние.
func (c *captureNDMS) reset() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.posts = nil
}

// Смена WAN при неизменном адресе: запись NDMS ключуется парой (host, interface),
// и без снятия прежней их становится две — одна через мёртвый канал (стенд 5.01).
// Состояние готовится настоящим Start, а не выставленным полем: сверка идёт с
// тем, что оператор сам отправил в NDMS.
func TestStartObfuscated_WANChanged_ClearsRouteOnOldWAN(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored() // ISPInterface = ISP0

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	n.reset()

	// Тот же адрес (резолв даёт 203.0.113.5), но WAN сменился.
	st.ResolvedEndpointIP = "203.0.113.5"
	st.ISPInterface = "ISP1"
	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}

	posts := n.joined()
	// Снятие адресуется парой (host, interface) прежнего WAN: соседняя запись
	// на тот же адрес через другой канал не наша и остаться обязана.
	if !strings.Contains(posts, `"host":"203.0.113.5","interface":"ISP0","no":true`) {
		t.Fatalf("запись на прежнем WAN не снята точной формой:\n%s", posts)
	}
	if n.firstPostWith(`"interface":"ISP0","no":true`) > n.firstPostWith(`"interface":"ISP1"`) {
		t.Fatalf("снятие обязано идти до добавления:\n%s", posts)
	}
}

// Тот же WAN и тот же адрес — снимать нечего: лишний no-route оставил бы окно
// без маршрута на каждом WAN-up соседнего канала.
func TestStartObfuscated_SameWAN_KeepsRoute(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	n.reset()

	st.ResolvedEndpointIP = "203.0.113.5"
	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}

	if rm := n.routeRemovals(); len(rm) > 0 {
		t.Fatalf("маршрут не менялся, снятие лишнее: %v", rm)
	}
}

// Рестарт демона: реестр WAN пуст, а адрес в записи есть. Под каким WAN стоит
// запись, оператор не помнит — зато помнит роутер: запись ищется в его
// конфигурации по нашей метке и снимается парой (host, interface). Слепой залп
// по адресу остаётся только на случай, когда конфигурацию не прочитать.
func TestStartObfuscated_WANUnknownAfterRestart_RemovesByConfigEntry(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()
	st.ResolvedEndpointIP = "203.0.113.5"
	n.confLines = []string{
		"ip route 203.0.113.5 PPPoE0 auto !awgm-obfuscator awg20",
		"ip route 203.0.113.5 Bridge0 auto !чужой маршрут",
	}

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}

	if n.firstPostWith(`"host":"203.0.113.5","interface":"PPPoE0","no":true`) < 0 {
		t.Fatalf("своя запись не снята парной формой:\n%s", n.joined())
	}
	if n.firstPostWith(`"interface":"Bridge0","no":true`) >= 0 {
		t.Fatalf("снята чужая запись на том же адресе:\n%s", n.joined())
	}
}

// Stop снимает маршрут — значит и память о его WAN обязана уйти, иначе
// следующий Start на том же WAN решит, что снимать нечего.
func TestStopObfuscated_ForgetsRoutedWAN(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}
	st.ResolvedEndpointIP = "203.0.113.5"
	op.stopObfuscated(context.Background(), st)

	if wan := op.obfRoutedWANFor(st.ID); wan != "" {
		t.Fatalf("после Stop WAN маршрута обязан быть забыт, а помним %q", wan)
	}
}

// Петля (дефолт через сам туннель) при живом прежнем маршруте: поставить новый
// нечем, значит и снимать старый нельзя — иначе трафик релея уйдёт в туннель,
// ради чего маршрут и существует.
func TestStartObfuscated_RouteLoopRefused_KeepsPreviousRoute(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()
	st.ISPInterface = "Wireguard3"        // == NewNWGNames(st.NWGIndex).NDMSName
	st.ResolvedEndpointIP = "203.0.113.5" // адрес не менялся: снимать нечего и незачем

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatalf("Start не должен валиться из-за маршрута: %v", err)
	}

	if rm := n.routeRemovals(); len(rm) > 0 {
		t.Fatalf("прежний маршрут снят, а новый поставить нечем: %v", rm)
	}
	if op.obfRouteErrFor(st.ID) == "" {
		t.Fatal("причина отсутствия маршрута обязана попасть в реестр")
	}
}

// У v6 своя форма и на СНЯТИИ: v4-форму с v6-адресом роутер отвергает
// («invalid destination host»), и запись осталась бы висеть.
func TestStopObfuscated_V6TargetUsesIPv6RemovalForm(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()
	st.ResolvedEndpointIP = "2001:db8::5"
	op.setObfRoutedWAN(st.ID, "ISP0")

	op.stopObfuscated(context.Background(), st)

	if n.firstPostWith(`"prefix":"2001:db8::5/128"`) < 0 {
		t.Fatalf("v6 host-route снят не той формой:\n%s", n.joined())
	}
	if n.firstPostWith(`"host":"2001:db8::5"`) >= 0 {
		t.Fatalf("v4-форма с v6-адресом роутером отвергается:\n%s", n.joined())
	}
}

// Отказ постановки маршрута не должен запоминаться как «маршрут стоит под этим
// WAN»: следующий Start решил бы, что снимать нечего, и запись на прежнем
// канале осталась бы навсегда.
func TestStartObfuscated_RouteAddFailed_DoesNotRememberWAN(t *testing.T) {
	withObfDirs(t)
	n := newCaptureNDMS(t)
	n.failRoute = true
	op := newObfOperator(t, n, newFakeObfRunner())
	st := obfStored()

	if err := op.Start(context.Background(), st); err != nil {
		t.Fatal(err)
	}

	if wan := op.obfRoutedWANFor(st.ID); wan != "" {
		t.Fatalf("WAN %q запомнен, хотя маршрут не встал", wan)
	}
	if op.obfRouteErrFor(st.ID) == "" {
		t.Fatal("причина отсутствия маршрута обязана попасть в реестр")
	}
}
