package managed

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms/events"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// natRouter — выходы (`ip global`) и правила `ip static` роутера; правила
// меняются нашими командами, как на роутере.
type natRouter struct {
	mu     sync.Mutex
	exits  []string
	rules  []string            // цели static NAT сервера
	extra  []map[string]string // правила прочих серверов
	server string
	err    error
	reads  int
}

func (r *natRouter) Get(_ context.Context, path string, _ any) error {
	return errors.New("не ожидалось: " + path)
}

func (r *natRouter) GetRaw(_ context.Context, path string) ([]byte, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.reads++
	switch path {
	case "/show/running-config":
		if r.err != nil {
			return nil, r.err
		}
		var lines []string
		for _, e := range r.exits {
			lines = append(lines, "interface "+e, "    ip global auto", "!")
		}
		return json.Marshal(map[string]any{"message": lines})
	case "/show/rc/ip/static":
		// Проброс порта в той же таблице — не наше правило.
		entries := []map[string]string{{"interface": "PPPoE0", "protocol": "tcp", "port": "22", "to-address": "192.168.0.1"}}
		entries = append(entries, r.extra...)
		for _, t := range r.rules {
			entries = append(entries, map[string]string{"interface": r.server, "to-interface": t})
		}
		return json.Marshal(entries)
	}
	return nil, errors.New("не ожидалось: " + path)
}

func (r *natRouter) Post(context.Context, any) (json.RawMessage, error) {
	return nil, errors.New("не ожидалось")
}

// newNATExitsService — сервис с роутером, у которого выходы и правила exits.
func newNATExitsService(t *testing.T, server string, exits ...string) (*Service, *storage.SettingsStore, *recordingPoster, *natRouter, *stateAwareGetter) {
	t.Helper()
	svc, store, getter := newCreateTestService(t)
	getter.wans = append([]string{server}, exits...)
	// Интерфейс сервера панели узнаётся по ключу (internetOnlyServer).
	getter.foreign = map[string]string{server: liveServerJSON(t, server, validPrivateKey(2))}
	r := &natRouter{server: server, exits: exits, rules: append([]string(nil), exits...)}
	svc.queries.RunningConfig = query.NewRunningConfigStore(r, query.NopLogger())
	svc.queries.StaticNAT = query.NewStaticNATStore(r, query.NopLogger())
	poster := svc.transport.(*recordingPoster)
	apply := poster.onPost
	poster.onPost = func(m map[string]interface{}) {
		apply(m)
		r.mu.Lock()
		defer r.mu.Unlock()
		r.rules = append(r.rules, staticPostTargets([]map[string]interface{}{m}, server, false)...)
	}
	return svc, store, poster, r, getter
}

func liveServerJSON(t *testing.T, id, privateKey string) string {
	return `{"id":"` + id + `","type":"Wireguard","wireguard":{"public-key":"` + mustDerivePublicKey(t, privateKey) + `"}}`
}

func internetOnlyServer(wans ...string) storage.ManagedServer {
	return storage.ManagedServer{InterfaceName: "Wireguard0", Address: "10.66.66.1", Mask: "255.255.255.0",
		ListenPort: 51820, PrivateKey: validPrivateKey(2), Policy: "none", NATMode: "internet-only", NATStaticWANs: wans}
}

func eventually(t *testing.T, what string, ok func() bool) {
	t.Helper()
	deadline := time.Now().Add(30 * time.Second)
	for !ok() {
		if time.Now().After(deadline) {
			t.Fatal("не дождались: " + what)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

// F1038: туннель, поднятый после выбора режима, получает подмену источника по
// хукам своего создания, а удалённый уходит из записи. Диспетчер настоящий:
// заодно проверяется, что хуки сбрасывают кэши, по которым идёт пересчёт.
func TestStaticNAT_FollowsTunnelHooks(t *testing.T) {
	svc, store, poster, r, getter := newNATExitsService(t, "Wireguard0", "PPPoE0")
	if err := store.AddManagedServer(internetOnlyServer("PPPoE0")); err != nil {
		t.Fatal(err)
	}
	d := events.NewDispatcher(svc.queries, nil)
	var runs sync.WaitGroup
	d.SetRoutingChanged(func() {
		runs.Add(1)
		defer runs.Done()
		svc.ReconcileStaticNAT(context.Background())
	})
	d.Start()
	defer func() { d.Stop(); runs.Wait() }()
	svc.ReconcileStaticNAT(context.Background()) // кэши прогреты прежним составом
	stored := func(want ...string) func() bool {
		return func() bool {
			sv, _ := store.GetManagedServerByID("Wireguard0")
			return reflect.DeepEqual(sv.NATStaticWANs, want)
		}
	}
	setRouter := func(names, exits, rules []string) {
		getter.mu.Lock()
		getter.wans = names
		getter.mu.Unlock()
		r.mu.Lock()
		r.exits, r.rules = exits, rules
		r.mu.Unlock()
	}

	setRouter([]string{"PPPoE0", "OpkgTun0"}, []string{"PPPoE0", "OpkgTun0"}, []string{"PPPoE0"})
	d.Enqueue(events.Event{Type: events.EventIfCreated, ID: "OpkgTun0"})
	d.Enqueue(events.Event{Type: events.EventIfLayerChanged, ID: "OpkgTun0", Layer: "conf", Level: "running"})
	eventually(t, "правило на новый туннель", stored("PPPoE0", "OpkgTun0"))
	if got := staticPostTargets(snapshotPosts(poster), "Wireguard0", false); !reflect.DeepEqual(got, []string{"OpkgTun0"}) {
		t.Fatalf("поставлены правила %v, нужно только на новый туннель", got)
	}

	svc.ReconcileStaticNAT(context.Background()) // кэш правил прогрет составом с туннелем
	// Удаление: правило ушло вместе с интерфейсом, команд по нему нет.
	setRouter([]string{"PPPoE0"}, []string{"PPPoE0"}, []string{"PPPoE0"})
	d.Enqueue(events.Event{Type: events.EventIfDestroyed, ID: "OpkgTun0"})
	eventually(t, "удалённый туннель в записи", stored("PPPoE0"))
	if got := staticPostTargets(snapshotPosts(poster), "Wireguard0", true); len(got) != 0 {
		t.Errorf("снятие правила исчезнувшего интерфейса: %v", got)
	}
}

// Пересоздание под тем же именем одной пачкой: запись прежняя, а правило на
// роутере ушло со старым интерфейсом — решает роутер, а не запись.
func TestReconcileStaticNAT_RecreatedTunnel(t *testing.T) {
	svc, store, poster, r, _ := newNATExitsService(t, "Wireguard0", "PPPoE0", "OpkgTun0")
	if err := store.AddManagedServer(internetOnlyServer("PPPoE0", "OpkgTun0")); err != nil {
		t.Fatal(err)
	}
	r.rules = []string{"PPPoE0"}
	svc.ReconcileStaticNAT(context.Background())
	svc.ReconcileStaticNAT(context.Background()) // следующий хук команду не повторяет
	if got := staticPostTargets(snapshotPosts(poster), "Wireguard0", false); !reflect.DeepEqual(got, []string{"OpkgTun0"}) {
		t.Fatalf("правила: %v", got)
	}
}

// Ничего не изменилось — ни команд, ни записи файла; WAN роутер может назвать
// в правиле меткой (`ISP` вместо `GigabitEthernet1`).
func TestReconcileStaticNAT_NoChangeWritesNothing(t *testing.T) {
	svc, store, poster, r, getter := newNATExitsService(t, "Wireguard0", "GigabitEthernet1", "OpkgTun0")
	getter.wans = []string{"OpkgTun0"}
	getter.foreign["GigabitEthernet1"] = `{"id":"GigabitEthernet1","interface-name":"ISP","type":"GigabitEthernet"}`
	r.rules = []string{"ISP", "OpkgTun0"}
	// Второй — запись старой версии с одним выходом: не повод переписывать файл.
	legacy := internetOnlyServer()
	legacy.InterfaceName, legacy.NATStaticWAN = "Wireguard5", "GigabitEthernet1"
	r.exits = []string{"GigabitEthernet1"}
	for _, sv := range []storage.ManagedServer{internetOnlyServer("GigabitEthernet1", "OpkgTun0"), legacy} {
		if err := store.AddManagedServer(sv); err != nil {
			t.Fatal(err)
		}
	}
	r.extra = []map[string]string{{"interface": "Wireguard5", "to-interface": "ISP"}}
	file := filepath.Join(store.DataDir(), "settings.json")
	before, err := os.Stat(file)
	if err != nil {
		t.Fatal(err)
	}
	svc.ReconcileStaticNAT(context.Background())
	after, err := os.Stat(file)
	if err != nil {
		t.Fatal(err)
	}
	if posts := snapshotPosts(poster); len(posts) != 0 {
		t.Errorf("команды без причины: %v", posts)
	}
	if !os.SameFile(before, after) || !before.ModTime().Equal(after.ModTime()) {
		t.Error("настройки переписаны без изменений")
	}
}

// Серверы в прочих режимах пересчёт не касается: ни чтений, ни команд.
func TestReconcileStaticNAT_OtherModesUntouched(t *testing.T) {
	svc, store, poster, r, _ := newNATExitsService(t, "Wireguard0", "PPPoE0")
	sv := internetOnlyServer()
	sv.NATMode, sv.NATEnabled = "full", true
	if err := store.AddManagedServer(sv); err != nil {
		t.Fatal(err)
	}
	r.rules = nil
	svc.ReconcileStaticNAT(context.Background())
	if posts := snapshotPosts(poster); len(posts) != 0 || r.reads != 0 {
		t.Errorf("команды %v, чтений роутера %d", posts, r.reads)
	}
}

// Выходы не прочитались или их нет — состав неизвестен: ничего не менять.
func TestReconcileStaticNAT_UnknownExitsChangeNothing(t *testing.T) {
	for name, spoil := range map[string]func(*natRouter){
		"сбой чтения": func(r *natRouter) { r.err = errors.New("rci down") },
		"пусто":       func(r *natRouter) { r.exits = nil },
	} {
		t.Run(name, func(t *testing.T) {
			svc, store, poster, r, _ := newNATExitsService(t, "Wireguard0", "PPPoE0", "OpkgTun0")
			if err := store.AddManagedServer(internetOnlyServer("PPPoE0", "OpkgTun0")); err != nil {
				t.Fatal(err)
			}
			r.rules = nil
			spoil(r)
			svc.ReconcileStaticNAT(context.Background())
			sv, _ := store.GetManagedServerByID("Wireguard0")
			if posts := snapshotPosts(poster); len(posts) != 0 || len(sv.NATStaticWANs) != 2 {
				t.Errorf("команды %v, запись %v", posts, sv.NATStaticWANs)
			}
		})
	}
}

// Правило не встало — в запись оно не попадает, прежние остаются.
func TestReconcileStaticNAT_FailedRuleNotRecorded(t *testing.T) {
	svc, store, poster, r, getter := newNATExitsService(t, "Wireguard0", "PPPoE0")
	if err := store.AddManagedServer(internetOnlyServer("PPPoE0")); err != nil {
		t.Fatal(err)
	}
	getter.wans = append(getter.wans, "OpkgTun0", "OpkgTun1")
	r.exits = []string{"PPPoE0", "OpkgTun0", "OpkgTun1"}
	poster.failOn = func(m map[string]interface{}) error {
		if b, _ := json.Marshal(m); strings.Contains(string(b), "OpkgTun0") {
			return errors.New("boom")
		}
		return nil
	}
	svc.ReconcileStaticNAT(context.Background())
	sv, _ := store.GetManagedServerByID("Wireguard0")
	if !reflect.DeepEqual(sv.NATStaticWANs, []string{"PPPoE0", "OpkgTun1"}) {
		t.Errorf("запись: %v", sv.NATStaticWANs)
	}
}

// Ни одно правило не встало — запись прежняя: что снимать при уходе из режима,
// по пустому списку не узнать.
func TestReconcileStaticNAT_AllRulesFailedKeepsRecord(t *testing.T) {
	svc, store, poster, r, _ := newNATExitsService(t, "Wireguard0", "PPPoE0")
	if err := store.AddManagedServer(internetOnlyServer("PPPoE0")); err != nil {
		t.Fatal(err)
	}
	r.rules = nil
	poster.failOn = func(map[string]interface{}) error { return errors.New("boom") }
	svc.ReconcileStaticNAT(context.Background())
	if sv, _ := store.GetManagedServerByID("Wireguard0"); !reflect.DeepEqual(sv.NATStaticWANs, []string{"PPPoE0"}) {
		t.Errorf("запись: %v", sv.NATStaticWANs)
	}
	if len(snapshotPosts(poster)) == 0 {
		t.Error("команды не отправлялись — проверять нечего")
	}
}

// После сброса NDMS под именем сервера стоит чужое подключение: ни команд, ни
// записи, в журнале — одна строка на причину, сколько бы хуков ни пришло.
func TestReconcileStaticNAT_ForeignInterfaceUntouched(t *testing.T) {
	system := func(store *storage.SettingsStore) error {
		return store.UpdateServerInterfaceMeta("Wireguard0", func(m *storage.ServerInterfaceMeta) error {
			m.NATStaticWANs = []string{"PPPoE0"}
			return nil
		})
	}
	panel := func(sv storage.ManagedServer) func(*storage.SettingsStore) error {
		return func(store *storage.SettingsStore) error { return store.AddManagedServer(sv) }
	}
	noKey := internetOnlyServer("PPPoE0")
	noKey.PrivateKey = ""
	for name, tc := range map[string]struct {
		seed func(*storage.SettingsStore) error
		why  string
	}{
		"панель: другой ключ":        {panel(internetOnlyServer("PPPoE0")), "другой ключ"},
		"панель: ключа в записи нет": {panel(noKey), "не с чем сверить"},
		"системный: правил нет":      {system, "ни одного правила из записи"},
	} {
		t.Run(name, func(t *testing.T) {
			svc, store, poster, r, getter := newNATExitsService(t, "Wireguard0", "PPPoE0", "OpkgTun0")
			log := &recAppLog{}
			svc.appLog = logging.NewScopedLogger(log, logging.GroupServer, logging.SubManaged)
			getter.foreign["Wireguard0"] = liveServerJSON(t, "Wireguard0", validPrivateKey(9))
			if err := tc.seed(store); err != nil {
				t.Fatal(err)
			}
			r.rules = nil
			svc.ReconcileStaticNAT(context.Background())
			svc.ReconcileStaticNAT(context.Background())
			if posts := snapshotPosts(poster); len(posts) != 0 {
				t.Errorf("команды чужому интерфейсу: %v", posts)
			}
			if len(log.entries) != 1 || !strings.Contains(log.entries[0], tc.why) {
				t.Errorf("журнал: %q, нужна одна строка %q", log.entries, tc.why)
			}
			// Причина ушла и вернулась — это снова новость.
			if tc.why == "другой ключ" {
				getter.mu.Lock()
				getter.foreign["Wireguard0"] = liveServerJSON(t, "Wireguard0", validPrivateKey(2))
				getter.mu.Unlock()
				svc.queries.Interfaces.Invalidate("Wireguard0") // хуки пересоздания
				svc.queries.WGServers.InvalidateAll()
				svc.ReconcileStaticNAT(context.Background())
				if len(snapshotPosts(poster)) != 2 {
					t.Errorf("свой интерфейс вернулся, а правила не поставлены: %v", snapshotPosts(poster))
				}
				if len(svc.natSkipped) != 0 {
					t.Errorf("причина не забыта: %v", svc.natSkipped)
				}
			}
		})
	}
}

// Интерфейса сервера нет в NDMS — ни чтения выходов, ни команд.
func TestReconcileStaticNAT_MissingServerReadsNothing(t *testing.T) {
	svc, store, poster, r, getter := newNATExitsService(t, "Wireguard5", "PPPoE0")
	getter.wans, getter.foreign = []string{"PPPoE0"}, nil
	if err := store.UpdateServerInterfaceMeta("Wireguard5", func(m *storage.ServerInterfaceMeta) error {
		m.NATStaticWANs = []string{"PPPoE0"}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	svc.ReconcileStaticNAT(context.Background())
	if len(snapshotPosts(poster)) != 0 || r.reads != 0 {
		t.Errorf("команды %v, чтений роутера %d", snapshotPosts(poster), r.reads)
	}
}

// Интерфейс сервера не прочитался — сервер пропущен не молча.
func TestReconcileStaticNAT_UnreadServerIsLogged(t *testing.T) {
	f := query.NewFakeNDMS()
	svc := newServiceWithOracle(t, f, nil, internetOnlyServer("PPPoE0"))
	log := &recAppLog{}
	svc.appLog = logging.NewScopedLogger(log, logging.GroupServer, logging.SubManaged)
	f.FailList(errors.New("rci down"))
	svc.ReconcileStaticNAT(context.Background())
	svc.ReconcileStaticNAT(context.Background())
	if len(log.entries) != 1 || !strings.Contains(log.entries[0], "rci down") {
		t.Errorf("журнал: %q, нужна одна строка с причиной", log.entries)
	}
}

// Пачка хуков при занятой блокировке: ждёт один пересчёт, прочие сливаются с
// ним, и срок он отсчитывает от своей очереди, а не от вызова.
func TestReconcileStaticNAT_CoalescesWhileWaiting(t *testing.T) {
	svc, store, _, r, _ := newNATExitsService(t, "Wireguard0", "PPPoE0")
	if err := store.AddManagedServer(internetOnlyServer("PPPoE0")); err != nil {
		t.Fatal(err)
	}
	unlock := svc.LockNATMode()
	var waiting sync.WaitGroup
	waiting.Add(1)
	go func() { defer waiting.Done(); svc.ReconcileStaticNAT(context.Background()) }()
	eventually(t, "первый пересчёт в очереди", svc.natWaiting.Load)
	for range 5 {
		svc.ReconcileStaticNAT(context.Background()) // не ждёт: иначе тест повис бы на своей же блокировке
	}
	if r.reads != 0 {
		t.Errorf("ждущий пересчёт уже читал роутер: %d", r.reads)
	}
	unlock()
	waiting.Wait()
	if r.reads != 2 { // выходы и правила — по разу
		t.Errorf("чтений роутера %d, нужно на один пересчёт", r.reads)
	}
	if svc.natWaiting.Load() {
		t.Error("место в очереди не освобождено")
	}
}

// Системный сервер держит тот же режим тем же механизмом, список — в его meta.
func TestReconcileStaticNAT_SystemServer(t *testing.T) {
	svc, store, poster, r, getter := newNATExitsService(t, "Wireguard5", "PPPoE0")
	if err := store.UpdateServerInterfaceMeta("Wireguard5", func(m *storage.ServerInterfaceMeta) error {
		m.NATStaticWANs, m.Endpoint = []string{"PPPoE0"}, "vpn.example.org"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	getter.wans = append(getter.wans, "OpkgTun0")
	r.exits = []string{"PPPoE0", "OpkgTun0"}
	svc.ReconcileStaticNAT(context.Background())
	if got := staticPostTargets(snapshotPosts(poster), "Wireguard5", false); !reflect.DeepEqual(got, []string{"OpkgTun0"}) {
		t.Fatalf("правила: %v", got)
	}
	if m, _ := store.GetServerInterfaceMeta("Wireguard5"); !reflect.DeepEqual(m.NATStaticWANs, []string{"PPPoE0", "OpkgTun0"}) || m.Endpoint != "vpn.example.org" {
		t.Errorf("meta: %+v", m)
	}
}

// Смена режима и пересчёт идут по одному: иначе пересчёт, начатый до ухода из
// internet-only, вернул бы правило на роутер после его снятия.
func TestNATModeChangesHoldLock(t *testing.T) {
	for name, act := range map[string]func(*Service) error{
		"смена режима": func(s *Service) error { return s.SetNATMode(context.Background(), "Wireguard0", "full") },
		"удаление":     func(s *Service) error { return s.Delete(context.Background(), "Wireguard0") },
		"восстановление": func(s *Service) error {
			sv := internetOnlyServer()
			sv.InterfaceName, sv.Address, sv.ListenPort, sv.PrivateKey = "Wireguard1", "10.67.67.1", 51821, validPrivateKey(3)
			if out := s.Restore(context.Background(), []ManagedServerExport{sv}, RestoreOptions{}); out[0].Action != "created" {
				return fmt.Errorf("итог: %+v", out)
			}
			return nil
		},
		"пересчёт": func(s *Service) error { s.ReconcileStaticNAT(context.Background()); return nil },
	} {
		t.Run(name, func(t *testing.T) {
			svc, store, poster, r, _ := newNATExitsService(t, "Wireguard0", "PPPoE0", "OpkgTun0")
			if err := store.AddManagedServer(internetOnlyServer("PPPoE0")); err != nil {
				t.Fatal(err)
			}
			r.rules = []string{"PPPoE0"}
			apply, seen := poster.onPost, 0
			poster.onPost = func(m map[string]interface{}) {
				seen++
				if !svc.NATModeLocked() {
					t.Errorf("команда без блокировки: %v", m)
				}
				apply(m)
			}
			if err := act(svc); err != nil {
				t.Fatal(err)
			}
			if seen == 0 {
				t.Fatal("команд не было")
			}
		})
	}
}
