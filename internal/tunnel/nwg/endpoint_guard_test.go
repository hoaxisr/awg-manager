package nwg

import (
	"context"
	"github.com/hoaxisr/awg-manager/internal/testutil"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// TestMain отодвигает тикер guardLoop за горизонт любого прогона: каждый
// guardRegister через guardOnce запускает вечный цикл, и с дефолтными 20с
// утёкший цикл раннего теста мог бы выполнить sweep поверх стабов позже
// идущего теста (фантомные wg-вызовы, гонка с восстановлением глобалов).
func TestMain(m *testing.M) {
	guardInterval = time.Hour
	testutil.Main(m)
}

func newGuardTestOperator(t *testing.T) *OperatorNativeWG {
	t.Helper()
	o := &OperatorNativeWG{
		appLog: logging.NewScopedLogger(nil, logging.GroupTunnel, logging.SubOps),
	}
	t.Cleanup(o.Close)
	return o
}

// guardQueries — шлюз чтения для kmod-пересборки: SyncKmodSlot читает
// peer.via через ResolveActiveWAN. Wireguard3 есть в NDMS, via не задан.
func guardQueries() *query.Queries {
	return query.NewQueries(query.Deps{
		Getter: query.NewFakeNDMS(ndms.Interface{ID: "Wireguard3"}),
		Logger: query.NopLogger(),
		IsOS5:  func() bool { return true },
	})
}

// guardHas — «за туннелем следит страж». Живёт в тестах: прод-код после
// перевода sync.go на guardGet его больше не зовёт, а в ассертах он читаемее
// пары с игнорируемым значением.
func (o *OperatorNativeWG) guardHas(id string) bool {
	_, ok := o.guardGet(id)
	return ok
}

// stubGuardLookup подменяет полный резолв имени в sweep; счётчик вызовов
// возвращается для ассертов.
func stubGuardLookup(t *testing.T, ips []string, err error) *int {
	t.Helper()
	orig := guardLookupIPs
	calls := new(int)
	guardLookupIPs = func(string) ([]string, error) {
		*calls++
		return ips, err
	}
	t.Cleanup(func() { guardLookupIPs = orig })
	return calls
}

// stubGuardWG подменяет wg show/set: show отдаёт заданный вывод, set пишется
// в calls.
func stubGuardWG(t *testing.T, showOut string, showErr error) *[][]string {
	t.Helper()
	origLookup, origRun, origOut := wgToolLookup, wgToolRun, wgToolOutput
	var mu sync.Mutex
	var calls [][]string
	wgToolLookup = func() string { return "/opt/bin/wg" }
	wgToolOutput = func(context.Context, string, ...string) (string, error) {
		return showOut, showErr
	}
	wgToolRun = func(_ context.Context, binary string, args ...string) error {
		mu.Lock()
		calls = append(calls, append([]string{binary}, args...))
		mu.Unlock()
		return nil
	}
	t.Cleanup(func() { wgToolLookup, wgToolRun, wgToolOutput = origLookup, origRun, origOut })
	return &calls
}

// Endpoint слетел (NDMS переприменил конфиг — в ядре заглушка) → страж
// возвращает его на место.
func TestGuardSweep_RestoresDriftedEndpoint(t *testing.T) {
	op := newGuardTestOperator(t)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", name: "Wireguard3"})
	calls := stubGuardWG(t, "PUB\t127.0.0.1:1\n", nil)

	op.guardSweep(context.Background())

	if len(*calls) != 1 {
		t.Fatalf("wg set calls = %d, want 1: %v", len(*calls), *calls)
	}
	got := strings.Join((*calls)[0], " ")
	if got != "/opt/bin/wg set nwg3 peer PUB endpoint [2a02::1]:51820" {
		t.Fatalf("unexpected wg set: %q", got)
	}
}

// Endpoint на месте → страж молчит.
func TestGuardSweep_NoopWhenEndpointMatches(t *testing.T) {
	op := newGuardTestOperator(t)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", name: "Wireguard3"})
	calls := stubGuardWG(t, "PUB\t[2a02::1]:51820\n", nil)

	op.guardSweep(context.Background())

	if len(*calls) != 0 {
		t.Fatalf("no wg set expected, got %v", *calls)
	}
}

// После unregister (Stop/Delete) страж туннель не трогает.
func TestGuardSweep_UnregisteredTunnelIgnored(t *testing.T) {
	op := newGuardTestOperator(t)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", name: "Wireguard3"})
	op.guardUnregister("awg20")
	calls := stubGuardWG(t, "PUB\t127.0.0.1:1\n", nil)

	op.guardSweep(context.Background())

	if len(*calls) != 0 {
		t.Fatalf("no wg set expected after unregister, got %v", *calls)
	}
	if op.guardHas("awg20") {
		t.Fatal("guardHas must be false after unregister")
	}
}

// DDNS-имя стало резолвиться в новый адрес (старый выпал из резолва):
// страж обновляет ожидание в реестре и доводит ядро до нового адреса,
// даже если старый endpoint в ядре «на месте».
func TestGuardSweep_ReresolvesDDNSAndUpdatesKernel(t *testing.T) {
	op := newGuardTestOperator(t)
	_ = stubGuardLookup(t, []string{"2a02::feed"}, nil)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", spec: "vpn.example.com:51820", name: "Wireguard3"})
	calls := stubGuardWG(t, "PUB\t[2a02::1]:51820\n", nil)

	op.guardSweep(context.Background())

	if len(*calls) != 1 {
		t.Fatalf("wg set calls = %d, want 1: %v", len(*calls), *calls)
	}
	got := strings.Join((*calls)[0], " ")
	if got != "/opt/bin/wg set nwg3 peer PUB endpoint [2a02::feed]:51820" {
		t.Fatalf("unexpected wg set: %q", got)
	}
	entry, _ := op.guardGet("awg20")
	if entry.endpoint != "[2a02::feed]:51820" {
		t.Fatalf("guard entry endpoint not updated: %+v", entry)
	}
}

// Анти-флап: round-robin DNS отдал записи в другом порядке, но текущий
// адрес всё ещё среди них — endpoint не трогаем, живая сессия не дёргается.
func TestGuardSweep_RoundRobinRotationNoFlap(t *testing.T) {
	op := newGuardTestOperator(t)
	_ = stubGuardLookup(t, []string{"2a02::2", "2a02::1"}, nil)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", spec: "vpn.example.com:51820", name: "Wireguard3"})
	calls := stubGuardWG(t, "PUB\t[2a02::1]:51820\n", nil)

	op.guardSweep(context.Background())

	if len(*calls) != 0 {
		t.Fatalf("rotation must not flap endpoint, got %v", *calls)
	}
	entry, _ := op.guardGet("awg20")
	if entry.endpoint != "[2a02::1]:51820" {
		t.Fatalf("guard entry must be unchanged: %+v", entry)
	}
}

// Dual-stack после переезда: текущий v6 выпал из резолва, у имени остались
// A+AAAA — выбирается v4 (то же предпочтение, что у netutil.ResolveHost).
func TestGuardSweep_DualStackPrefersV4WhenCurrentGone(t *testing.T) {
	op := newGuardTestOperator(t)
	_ = stubGuardLookup(t, []string{"2a02::2", "198.51.100.7"}, nil)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", spec: "vpn.example.com:51820", name: "Wireguard3"})
	calls := stubGuardWG(t, "PUB\t[2a02::1]:51820\n", nil)

	op.guardSweep(context.Background())

	if len(*calls) != 1 {
		t.Fatalf("wg set calls = %d, want 1: %v", len(*calls), *calls)
	}
	got := strings.Join((*calls)[0], " ")
	if got != "/opt/bin/wg set nwg3 peer PUB endpoint 198.51.100.7:51820" {
		t.Fatalf("unexpected wg set: %q", got)
	}
}

// DNS недоступен: страж работает по последнему известному адресу —
// восстановление слетевшего endpoint'а не блокируется сбоем резолва.
func TestGuardSweep_ResolveFailureFallsBackToLastKnown(t *testing.T) {
	op := newGuardTestOperator(t)
	_ = stubGuardLookup(t, nil, context.DeadlineExceeded)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", spec: "vpn.example.com:51820", name: "Wireguard3"})
	calls := stubGuardWG(t, "PUB\t127.0.0.1:1\n", nil)

	op.guardSweep(context.Background())

	if len(*calls) != 1 {
		t.Fatalf("wg set calls = %d, want 1: %v", len(*calls), *calls)
	}
	got := strings.Join((*calls)[0], " ")
	if got != "/opt/bin/wg set nwg3 peer PUB endpoint [2a02::1]:51820" {
		t.Fatalf("unexpected wg set: %q", got)
	}
}

// Литеральный spec не перерезолвливается — резолвер не дёргается вовсе.
func TestGuardSweep_LiteralSpecSkipsResolve(t *testing.T) {
	op := newGuardTestOperator(t)
	lookups := stubGuardLookup(t, nil, context.DeadlineExceeded)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", spec: "[2a02::1]:51820", name: "Wireguard3"})
	_ = stubGuardWG(t, "PUB\t[2a02::1]:51820\n", nil)

	op.guardSweep(context.Background())

	if *lookups != 0 {
		t.Fatalf("resolver must not run for literal spec, ran %d times", *lookups)
	}
}

// Запись заменена/удалена, пока sweep читал wg show: перепроверка перед
// wg set не даёт установить endpoint по устаревшему снапшоту (wg set по
// отсутствующему ключу воскресил бы удалённого пира).
func TestGuardSweep_RecheckBeforeSetSkipsReplacedEntry(t *testing.T) {
	op := newGuardTestOperator(t)
	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "OLDKEY", endpoint: "[2a02::1]:51820", spec: "[2a02::1]:51820", name: "Wireguard3"})

	origLookup, origRun, origOut := wgToolLookup, wgToolRun, wgToolOutput
	var calls [][]string
	wgToolLookup = func() string { return "/opt/bin/wg" }
	wgToolOutput = func(context.Context, string, ...string) (string, error) {
		// Пока sweep «читал» wg show, параллельный SyncPeer заменил пира.
		op.guardReplaceIfPresent("awg20", guardEntry{iface: "nwg3", pubkey: "NEWKEY", endpoint: "[2a02::2]:51820", spec: "[2a02::2]:51820", name: "Wireguard3"})
		return "NEWKEY\t[2a02::2]:51820\n", nil
	}
	wgToolRun = func(_ context.Context, binary string, args ...string) error {
		calls = append(calls, append([]string{binary}, args...))
		return nil
	}
	t.Cleanup(func() { wgToolLookup, wgToolRun, wgToolOutput = origLookup, origRun, origOut })

	op.guardSweep(context.Background())

	if len(calls) != 0 {
		t.Fatalf("stale snapshot must not wg set, got %v", calls)
	}
}

// guardUpdateEndpoint: не воскрешает удалённую запись и не затирает
// заменённую (другой spec) резолвом старого имени.
func TestGuardUpdateEndpoint_StaleTargetsIgnored(t *testing.T) {
	op := newGuardTestOperator(t)

	op.guardRegister("awg20", guardEntry{iface: "nwg3", pubkey: "PUB", endpoint: "[2a02::1]:51820", spec: "b.example.com:51820", name: "Wireguard3"})
	op.guardUpdateEndpoint("awg20", "a.example.com:51820", "[2a02::feed]:51820", false)
	if entry, _ := op.guardGet("awg20"); entry.endpoint != "[2a02::1]:51820" {
		t.Fatalf("update with stale spec must be ignored: %+v", entry)
	}

	op.guardUnregister("awg20")
	op.guardUpdateEndpoint("awg20", "b.example.com:51820", "[2a02::feed]:51820", false)
	if op.guardHas("awg20") {
		t.Fatal("update must not resurrect an unregistered entry")
	}
}

// v4-запись: адрес за именем сменился — страж доводит его не в ядро, а в
// конфиг NDMS, потому что на этом пути конфигом владеет NDMS (#702).
func TestGuardSweep_V4UpdatesNDMSEndpoint(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	_ = stubGuardLookup(t, []string{"203.0.113.9"}, nil)
	// wg-инструмент недоступен: v4-путь обязан работать без него.
	origLookup := wgToolLookup
	wgToolLookup = func() string { return "" }
	t.Cleanup(func() { wgToolLookup = origLookup })
	op.guardRegister("awg10", guardEntry{
		iface:    "nwg1",
		pubkey:   "PUB",
		endpoint: "198.51.100.1:51820", // этого адреса в резолве больше нет
		spec:     "vpn.example.com:51820",
		name:     "Wireguard3",
		mode:     guardNDMS,
	})

	op.guardSweep(context.Background())

	if len(cs.bodies) != 1 {
		t.Fatalf("ожидалась одна RCI-команда, получено %d: %v", len(cs.bodies), cs.bodies)
	}
	if !strings.Contains(cs.bodies[0], "203.0.113.9:51820") {
		t.Fatalf("в NDMS ушёл не тот endpoint: %s", cs.bodies[0])
	}
	if !strings.Contains(cs.bodies[0], "Wireguard3") {
		t.Fatalf("команда адресована не тому интерфейсу: %s", cs.bodies[0])
	}
	entry, _ := op.guardGet("awg10")
	if entry.endpoint != "203.0.113.9:51820" {
		t.Fatalf("реестр стража не обновлён: %+v", entry)
	}
	// F982: команда идёт мимо очереди сохранения — заказ обязателен, иначе
	// новый адрес не переживёт перезагрузку роутера.
	if got := op.commands.Save.Status().PendingCount; got != 1 {
		t.Fatalf("save not requested after endpoint update: PendingCount=%d", got)
	}
}

// Анти-флап на v4-пути: текущий адрес всё ещё в резолве — ротация записей
// не повод переписывать конфиг NDMS.
func TestGuardSweep_V4RoundRobinNoFlap(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	_ = stubGuardLookup(t, []string{"203.0.113.9", "198.51.100.1"}, nil)
	op.guardRegister("awg10", guardEntry{
		iface:    "nwg1",
		pubkey:   "PUB",
		endpoint: "198.51.100.1:51820",
		spec:     "vpn.example.com:51820",
		name:     "Wireguard3",
		mode:     guardNDMS,
	})

	op.guardSweep(context.Background())

	if len(cs.bodies) != 0 {
		t.Fatalf("при живом адресе команд быть не должно, получено %v", cs.bodies)
	}
}

// Неудачная запись в NDMS не должна терять смену адреса: реестр остаётся
// со старым значением, и следующий проход повторяет команду.
func TestGuardSweep_V4RetriesAfterFailedPost(t *testing.T) {
	var fail bool = true
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if fail {
			w.WriteHeader(http.StatusInternalServerError)
			return
		}
		_, _ = w.Write([]byte(`{}`))
	}))
	t.Cleanup(srv.Close)

	op := newSyncTestOperator(t, srv.URL)
	_ = stubGuardLookup(t, []string{"203.0.113.9"}, nil)
	op.guardRegister("awg10", guardEntry{
		iface:    "nwg1",
		pubkey:   "PUB",
		endpoint: "198.51.100.1:51820",
		spec:     "vpn.example.com:51820",
		name:     "Wireguard3",
		mode:     guardNDMS,
	})

	op.guardSweep(context.Background())

	entry, _ := op.guardGet("awg10")
	if entry.endpoint != "198.51.100.1:51820" {
		t.Fatalf("после неудачного Post реестр не должен меняться, стало %s", entry.endpoint)
	}

	fail = false
	op.guardSweep(context.Background())

	entry, _ = op.guardGet("awg10")
	if entry.endpoint != "203.0.113.9:51820" {
		t.Fatalf("повторный проход должен довести адрес, стало %s", entry.endpoint)
	}
}

// У имени осталась только AAAA-запись: NDMS IPv6 в peer-командах не
// принимает, слать нечего. Молчим и на повторных проходах — иначе бесплодный
// Post и предупреждение в журнале повторялись бы каждые guardInterval (#702).
func TestGuardSweep_V4SkipsIPv6OnlyResolve(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	_ = stubGuardLookup(t, []string{"2a02::feed"}, nil)
	op.guardRegister("awg10", guardEntry{
		iface:    "nwg1",
		pubkey:   "PUB",
		endpoint: "198.51.100.1:51820", // этого адреса в резолве больше нет
		spec:     "vpn.example.com:51820",
		name:     "Wireguard3",
		mode:     guardNDMS,
	})

	op.guardSweep(context.Background())
	op.guardSweep(context.Background())

	if len(cs.bodies) != 0 {
		t.Fatalf("IPv6 в NDMS слать нельзя, ушло %d команд: %v", len(cs.bodies), cs.bodies)
	}
	entry, _ := op.guardGet("awg10")
	if entry.endpoint != "198.51.100.1:51820" {
		t.Fatalf("реестр обязан остаться на последнем годном адресе, стало %s", entry.endpoint)
	}
}

// Продолжение: у имени снова появилась A-запись — страж видит это как смену
// адреса и доводит его в NDMS, а не остаётся замолчавшим навсегда.
func TestGuardSweep_V4RecoversAfterIPv6OnlyPeriod(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	_ = stubGuardLookup(t, []string{"2a02::feed"}, nil)
	op.guardRegister("awg10", guardEntry{
		iface:    "nwg1",
		pubkey:   "PUB",
		endpoint: "198.51.100.1:51820",
		spec:     "vpn.example.com:51820",
		name:     "Wireguard3",
		mode:     guardNDMS,
	})
	op.guardSweep(context.Background())

	// A-запись вернулась (вместе с AAAA — типичный dual-stack).
	_ = stubGuardLookup(t, []string{"203.0.113.9", "2a02::feed"}, nil)
	op.guardSweep(context.Background())

	if len(cs.bodies) != 1 {
		t.Fatalf("ожидалась одна RCI-команда, получено %d: %v", len(cs.bodies), cs.bodies)
	}
	if !strings.Contains(cs.bodies[0], "203.0.113.9:51820") {
		t.Fatalf("в NDMS ушёл не тот endpoint: %s", cs.bodies[0])
	}
	entry, _ := op.guardGet("awg10")
	if entry.endpoint != "203.0.113.9:51820" {
		t.Fatalf("реестр стража не обновлён: %+v", entry)
	}
}

// kmod-запись никогда не доходит до ядра: там 127.0.0.1:<порт слота>, и
// wg set увёл бы трафик мимо awg_proxy.ko. Лукапа туннеля у оператора нет
// (страж без доступа к хранилищу) — пересобирать слот не по чему, значит
// проход обязан пройти вхолостую, не двигая реестр (#702).
func TestGuardSweep_ViaKmodEntryNeverTouchesKernel(t *testing.T) {
	op := newGuardTestOperator(t)
	_ = stubGuardLookup(t, []string{"203.0.113.9"}, nil)
	op.guardRegister("awg10", guardEntry{
		iface:    "nwg1",
		pubkey:   "PUB",
		endpoint: "198.51.100.1:51820", // этого адреса в резолве больше нет
		spec:     "vpn.example.com:51820",
		name:     "Wireguard3",
		mode:     guardKmod,
	})
	calls := stubGuardWG(t, "PUB\t127.0.0.1:40001\n", nil)

	op.guardSweep(context.Background())

	if len(*calls) != 0 {
		t.Fatalf("kmod-запись не должна доходить до wg set, получено %v", *calls)
	}
	entry, _ := op.guardGet("awg10")
	if entry.endpoint != "198.51.100.1:51820" {
		t.Fatalf("реестр kmod-записи двигать нельзя, стало %s", entry.endpoint)
	}
}

// Proxy-путь: адрес за именем сменился — страж пересобирает kmod-слот,
// в конфиг NDMS реальный адрес при этом не уходит (#702).
func TestGuardSweep_KmodRebuildsSlotOnAddressChange(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	op.queries = guardQueries()
	op.supportsASC = func() bool { return false }
	op.resolveFn = func(string) (string, int, error) { return "203.0.113.9", 51820, nil }
	km, stub := newKmodManagerForTest()
	op.kmod = km
	_ = stubGuardLookup(t, []string{"203.0.113.9"}, nil)

	var lookedUp int
	op.SetTunnelLookup(func(id string) (*storage.AWGTunnel, error) {
		lookedUp++
		return &storage.AWGTunnel{
			ID:       id,
			NWGIndex: 3,
			Peer:     storage.AWGPeer{PublicKey: "PUB", Endpoint: "vpn.example.com:51820"},
		}, nil
	})

	op.guardRegister("awg10", guardEntry{
		iface:    "nwg3",
		pubkey:   "PUB",
		endpoint: "198.51.100.1:51820",
		spec:     "vpn.example.com:51820",
		name:     "Wireguard3",
		mode:     guardKmod,
	})

	op.guardSweep(context.Background())

	if lookedUp != 1 {
		t.Fatalf("ожидался один лукап туннеля, было %d", lookedUp)
	}
	if !strings.Contains(stub.listBody, "203.0.113.9:51820") {
		t.Fatalf("слот не пересобран на новый адрес:\n%s", stub.listBody)
	}
	joined := strings.Join(cs.bodies, "\n")
	if strings.Contains(joined, "203.0.113.9") {
		t.Fatalf("реальный адрес не должен уходить в NDMS на proxy-пути: %s", joined)
	}
	if !strings.Contains(joined, "127.0.0.1:") {
		t.Fatalf("в NDMS должен уйти адрес слота: %s", joined)
	}
	entry, _ := op.guardGet("awg10")
	if entry.endpoint != "203.0.113.9:51820" {
		t.Fatalf("реестр стража не обновлён: %s", entry.endpoint)
	}
}

// Пересборка упала — реестр не двигаем, следующий проход повторит.
func TestGuardSweep_KmodRetriesAfterFailedRebuild(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	op.queries = guardQueries()
	op.supportsASC = func() bool { return false }
	op.resolveFn = func(string) (string, int, error) { return "203.0.113.9", 51820, nil }
	km, stub := newKmodManagerForTest()
	stub.failAddOnce = syscall.ENOSPC // первая пересборка падает
	op.kmod = km
	_ = stubGuardLookup(t, []string{"203.0.113.9"}, nil)
	op.SetTunnelLookup(func(id string) (*storage.AWGTunnel, error) {
		return &storage.AWGTunnel{ID: id, NWGIndex: 3,
			Peer: storage.AWGPeer{PublicKey: "PUB", Endpoint: "vpn.example.com:51820"}}, nil
	})
	op.guardRegister("awg10", guardEntry{
		iface: "nwg3", pubkey: "PUB", endpoint: "198.51.100.1:51820",
		spec: "vpn.example.com:51820", name: "Wireguard3", mode: guardKmod,
	})

	op.guardSweep(context.Background())

	entry, _ := op.guardGet("awg10")
	if entry.endpoint != "198.51.100.1:51820" {
		t.Fatalf("после неудачной пересборки реестр не должен меняться: %s", entry.endpoint)
	}
}

// Адрес не менялся — слот не трогаем: пересборка рвёт соединение.
func TestGuardSweep_KmodNoRebuildWhenAddressStable(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	op.supportsASC = func() bool { return false }
	_ = stubGuardLookup(t, []string{"198.51.100.1"}, nil)

	var lookedUp int
	op.SetTunnelLookup(func(id string) (*storage.AWGTunnel, error) {
		lookedUp++
		return &storage.AWGTunnel{ID: id}, nil
	})

	op.guardRegister("awg10", guardEntry{
		iface: "nwg3", pubkey: "PUB", endpoint: "198.51.100.1:51820",
		spec: "vpn.example.com:51820", name: "Wireguard3", mode: guardKmod,
	})

	op.guardSweep(context.Background())

	if lookedUp != 0 {
		t.Fatalf("при неизменном адресе слот трогать не надо, лукапов: %d", lookedUp)
	}
}

// Доменное имя, съехавшее в v6: слот пересобирается на v6-адрес.
func TestGuardSweep_KmodRebuildsSlotOnV6Address(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	op.queries = guardQueries()
	op.supportsASC = func() bool { return false }
	op.resolveFn = func(string) (string, int, error) { return "2001:db8::2", 51820, nil }
	km, stub := newKmodManagerForTest()
	stub.version = "1.3.0" // по умолчанию стаб отдаёт 1.1.10 — v6 не пройдёт гейт
	op.kmod = km
	_ = stubGuardLookup(t, []string{"2001:db8::2"}, nil)
	op.SetTunnelLookup(func(id string) (*storage.AWGTunnel, error) {
		return &storage.AWGTunnel{ID: id, NWGIndex: 3,
			Peer: storage.AWGPeer{PublicKey: "PUB", Endpoint: "vpn.example.com:51820"}}, nil
	})
	op.guardRegister("awg10", guardEntry{
		iface: "nwg3", pubkey: "PUB", endpoint: "[2001:db8::1]:51820",
		spec: "vpn.example.com:51820", name: "Wireguard3", mode: guardKmod,
	})

	op.guardSweep(context.Background())

	if !strings.Contains(stub.listBody, "[2001:db8::2]:51820") {
		t.Fatalf("слот не пересобран на v6-адрес:\n%s", stub.listBody)
	}
}

func TestGuardModeForEndpoint(t *testing.T) {
	cases := []struct {
		name     string
		endpoint string
		kernelV6 bool
		guard    bool
		mode     guardMode
	}{
		{"v6 в ядро", "[2001:db8::1]:51820", true, true, guardKernel},
		{"hostname через NDMS", "vpn.example.com:51820", false, true, guardNDMS},
		{"v4-литерал без стража", "203.0.113.1:51820", false, false, guardKernel},
		{"пустой endpoint", "", false, false, guardKernel},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			guard, mode := guardModeForEndpoint(tc.endpoint, tc.kernelV6)
			if guard != tc.guard || mode != tc.mode {
				t.Fatalf("guardModeForEndpoint(%q, %v) = (%v, %v), want (%v, %v)",
					tc.endpoint, tc.kernelV6, guard, mode, tc.guard, tc.mode)
			}
		})
	}
}

func TestWGShowHasEndpoint(t *testing.T) {
	out := "OTHER\t1.2.3.4:51820\nPUB\t[2a02::1]:51820\n"
	if !wgShowHasEndpoint(out, "PUB", "[2a02::1]:51820") {
		t.Fatal("must find matching endpoint")
	}
	if wgShowHasEndpoint(out, "PUB", "[2a02::2]:51820") {
		t.Fatal("mismatched endpoint must be reported")
	}
	if wgShowHasEndpoint(out, "MISSING", "[2a02::1]:51820") {
		t.Fatal("missing peer must be reported as mismatch")
	}
}

// Выдержка общая для дорогих операций: пересборка слота рвёт соединение
// (новый listen-порт) ровно так же, как рестарт релея. Резолвер, отдающий
// ротирующее подмножество A-записей, без неё гонял бы её каждый проход.
func TestGuardSweep_KmodRebuildRespectsCooldown(t *testing.T) {
	cs := newCaptureServer(t)
	op := newSyncTestOperator(t, cs.srv.URL)
	op.queries = guardQueries()
	op.supportsASC = func() bool { return false }
	op.resolveFn = func(string) (string, int, error) { return "203.0.113.9", 51820, nil }
	km, stub := newKmodManagerForTest()
	op.kmod = km
	op.SetTunnelLookup(func(id string) (*storage.AWGTunnel, error) {
		return &storage.AWGTunnel{
			ID: id, NWGIndex: 3,
			Peer: storage.AWGPeer{PublicKey: "PUB", Endpoint: "vpn.example.com:51820"},
		}, nil
	})
	op.guardRegister("awg10", guardEntry{
		iface: "nwg3", pubkey: "PUB", endpoint: "198.51.100.1:51820",
		spec: "vpn.example.com:51820", name: "Wireguard3", mode: guardKmod,
	})

	_ = stubGuardLookup(t, []string{"203.0.113.9"}, nil)
	op.guardSweep(context.Background()) // первая пересборка — штатная
	if !strings.Contains(stub.listBody, "203.0.113.9:51820") {
		t.Fatalf("подготовка: слот не пересобран:\n%s", stub.listBody)
	}
	before := stub.countWrites("/proc/awg_proxy/add")

	// Резолвер «передумал» — без выдержки слот пересобрался бы снова.
	_ = stubGuardLookup(t, []string{"198.51.100.1"}, nil)
	op.guardSweep(context.Background())

	if got := stub.countWrites("/proc/awg_proxy/add"); got != before {
		t.Fatalf("пересборка внутри выдержки: сборок %d, было %d", got, before)
	}
}
