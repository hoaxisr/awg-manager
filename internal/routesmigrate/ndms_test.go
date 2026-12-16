package routesmigrate

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
)

// ndmsStand — FakeNDMS (интерфейсы, приём команд, счётчик E) плюс выдачи
// object-group, dns-proxy route и ip route, которых у FakeNDMS нет.
type ndmsStand struct {
	*query.FakeNDMS
	paths map[string]string
	// fail — подмена ответа на POST, тело которого содержит ключ: ошибка
	// транспорта (err) или ответ роутера (reply).
	fail map[string]stubReply
}

type stubReply struct {
	reply string
	err   error
}

func (s *ndmsStand) Post(ctx context.Context, payload any) (json.RawMessage, error) {
	b, _ := json.Marshal(payload)
	for key, r := range s.fail {
		if strings.Contains(string(b), key) {
			s.Posts = append(s.Posts, string(b))
			return json.RawMessage(r.reply), r.err
		}
	}
	return s.FakeNDMS.Post(ctx, payload)
}

func (s *ndmsStand) GetRaw(ctx context.Context, path string) ([]byte, error) {
	if body, ok := s.paths[path]; ok {
		return []byte(body), nil
	}
	return s.FakeNDMS.GetRaw(ctx, path)
}

func (s *ndmsStand) Get(ctx context.Context, path string, dst any) error {
	raw, err := s.GetRaw(ctx, path)
	if err != nil {
		return err
	}
	return json.Unmarshal(raw, dst)
}

func newNDMSStand(t *testing.T, os5 bool, paths map[string]string, ifaces ...string) (*ndmsStand, *NDMSRemover) {
	t.Helper()
	var list []ndms.Interface
	for _, id := range ifaces {
		list = append(list, ndms.Interface{ID: id, Type: "Wireguard"})
	}
	s := &ndmsStand{FakeNDMS: query.NewFakeNDMS(list...), paths: paths}
	isOS5 := func() bool { return os5 }
	q := query.NewQueries(query.Deps{Getter: s, Logger: query.NopLogger(), IsOS5: isOS5})
	sc := command.NewSaveCoordinator(s, nil, time.Hour, time.Hour, 0, nil)
	sc.SetSaveTimings(command.SaveEventCap, 0, command.SaveAfterRemoval) // без шины событий
	c := command.NewCommands(command.Deps{Poster: s, Queries: q, Save: sc, IsOS5: isOS5})
	r := NewNDMSRemover(q, c)
	r.ifaceExists = func(string) bool { return false }
	r.ipRouteDel = func(context.Context, string, string) error {
		t.Fatal("ip route del не ожидался")
		return nil
	}
	return s, r
}

// mutations — отправленные payload без сохранения конфигурации.
func (s *ndmsStand) mutations() []string {
	var out []string
	for _, p := range s.Posts {
		if !strings.Contains(p, `"save"`) {
			out = append(out, p)
		}
	}
	return out
}

func TestRemoveDNSList_RemovesOnlyOwnGroupsRoutesFirst(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{
		"/show/rc/object-group/fqdn": `{"foo_p0":{},"foo_p1":{},"foo_bar_p0":{},"foobar_p0":{},"foo_px":{},"other":{}}`,
		"/show/sc/dns-proxy/route": `[
			{"group":"foo_p0","interface":"Wireguard0"},
			{"group":"foo_p1","interface":"Wireguard0"},
			{"group":"foo_p1","interface":"Wireguard1"},
			{"group":"foobar_p0","interface":"Wireguard0"},
			{"group":"foo_bar_p0","interface":"Wireguard1"}]`,
	}, "Wireguard0", "Wireguard1")

	removed, err := r.RemoveDNSList(context.Background(), "foo")
	if err != nil || !removed {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
	got := s.mutations()
	if len(got) != 2 {
		t.Fatalf("ждали снос строк и групп, posts=%v", got)
	}
	var routes struct {
		DNSProxy struct {
			Route []map[string]any `json:"route"`
		} `json:"dns-proxy"`
	}
	if err := json.Unmarshal([]byte(got[0]), &routes); err != nil || len(routes.DNSProxy.Route) != 3 {
		t.Fatalf("первым — снос трёх строк dns-proxy route: %s", got[0])
	}
	for _, rt := range routes.DNSProxy.Route {
		if g := rt["group"]; g != "foo_p0" && g != "foo_p1" {
			t.Errorf("снесена чужая строка %v", rt)
		}
	}
	var groups struct {
		ObjectGroup struct {
			FQDN map[string]any `json:"fqdn"`
		} `json:"object-group"`
	}
	if err := json.Unmarshal([]byte(got[1]), &groups); err != nil {
		t.Fatal(err)
	}
	if len(groups.ObjectGroup.FQDN) != 2 || groups.ObjectGroup.FQDN["foo_p0"] == nil || groups.ObjectGroup.FQDN["foo_p1"] == nil {
		t.Fatalf("вторым — снос групп foo_p0, foo_p1: %s", got[1])
	}
	if s.E != 0 {
		t.Fatalf("E в журнале: %d", s.E)
	}
}

// Регулярные символы слага не расширяют выбор.
func TestRemoveDNSList_SlugIsLiteral(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{
		"/show/rc/object-group/fqdn": `{"axb_p0":{}}`,
		"/show/sc/dns-proxy/route":   `[{"group":"axb_p0","interface":"Wireguard0"}]`,
	}, "Wireguard0")
	removed, err := r.RemoveDNSList(context.Background(), "a.b")
	if err != nil || removed || len(s.mutations()) != 0 {
		t.Fatalf("removed=%v err=%v posts=%v", removed, err, s.mutations())
	}
}

// Выключенный список: групп и строк нет — команд нет, removedAny=false.
func TestRemoveDNSList_AbsentSendsNothing(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{
		"/show/rc/object-group/fqdn": `[]`,
		"/show/sc/dns-proxy/route":   `[]`,
	})
	removed, err := r.RemoveDNSList(context.Background(), "foo")
	if err != nil || removed || len(s.mutations()) != 0 {
		t.Fatalf("removed=%v err=%v posts=%v", removed, err, s.mutations())
	}
}

// Группа без строк маршрута — снимается одна группа.
func TestRemoveDNSList_GroupWithoutRoutes(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{
		"/show/rc/object-group/fqdn": `{"foo_p0":{}}`,
		"/show/sc/dns-proxy/route":   `[]`,
	})
	removed, err := r.RemoveDNSList(context.Background(), "foo")
	if err != nil || !removed {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
	if got := s.mutations(); len(got) != 1 || !strings.Contains(got[0], `"object-group"`) {
		t.Fatalf("posts=%v", got)
	}
}

func TestRemoveDNSList_OS4Nothing(t *testing.T) {
	s, r := newNDMSStand(t, false, map[string]string{
		"/show/rc/object-group/fqdn": `{"foo_p0":{}}`,
	})
	removed, err := r.RemoveDNSList(context.Background(), "foo")
	if err != nil || removed || len(s.mutations()) != 0 {
		t.Fatalf("removed=%v err=%v posts=%v", removed, err, s.mutations())
	}
}

const liveRoutes = `[
	{"network":"10.0.0.0","mask":"255.0.0.0","interface":"Wireguard0","auto":true},
	{"host":"1.2.3.4","interface":"Wireguard0","auto":true},
	{"network":"10.0.0.0","mask":"255.0.0.0","interface":"Wireguard1","auto":true},
	{"network":"192.168.0.0","mask":"255.255.0.0","interface":"Wireguard0","auto":true}]`

func TestRemoveStaticList_OnlyPresentOnIface(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{"/show/rc/ip/route": liveRoutes}, "Wireguard0", "Wireguard1")
	removed, err := r.RemoveStaticList(context.Background(), "Wireguard0",
		[]string{"10.0.0.0/8", "1.2.3.4/32", "172.16.0.0/12"})
	if err != nil || !removed {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
	got := s.mutations()
	if len(got) != 1 {
		t.Fatalf("ждали один пакет, posts=%v", got)
	}
	var batch []struct {
		IP struct {
			Route map[string]any `json:"route"`
		} `json:"ip"`
	}
	if err := json.Unmarshal([]byte(got[0]), &batch); err != nil || len(batch) != 2 {
		t.Fatalf("ждали два сноса: %s", got[0])
	}
	want := map[string]bool{"10.0.0.0/255.0.0.0": true, "h:1.2.3.4": true}
	for _, b := range batch {
		rt := b.IP.Route
		if rt["interface"] != "Wireguard0" || rt["no"] != true {
			t.Errorf("снос %v", rt)
		}
		key := "h:" + str(rt["host"])
		if rt["host"] == nil {
			key = str(rt["network"]) + "/" + str(rt["mask"])
		}
		if !want[key] {
			t.Errorf("лишний снос %v", rt)
		}
		delete(want, key)
	}
	if len(want) != 0 {
		t.Errorf("не снесены %v", want)
	}
	if s.E != 0 {
		t.Fatalf("E в журнале: %d", s.E)
	}
}

func str(v any) string { s, _ := v.(string); return s }

func TestRemoveStaticList_AbsentSendsNothing(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{"/show/rc/ip/route": liveRoutes}, "Wireguard0", "Wireguard2")
	removed, err := r.RemoveStaticList(context.Background(), "Wireguard2", []string{"10.0.0.0/8"})
	if err != nil || removed || len(s.mutations()) != 0 {
		t.Fatalf("removed=%v err=%v posts=%v", removed, err, s.mutations())
	}
}

// Интерфейса нет ни в NDMS, ни в ядре — маршруты ушли вместе с ним.
func TestRemoveStaticList_NoIfaceNothing(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{"/show/rc/ip/route": liveRoutes}, "Wireguard0")
	removed, err := r.RemoveStaticList(context.Background(), "OpkgTun5", []string{"10.0.0.0/8"})
	if err != nil || removed || len(s.mutations()) != 0 {
		t.Fatalf("removed=%v err=%v posts=%v", removed, err, s.mutations())
	}
}

// OS4: интерфейс ядра вне NDMS — ip route del; «No such process» — маршрута
// уже нет, не ошибка.
func TestRemoveStaticList_KernelIface(t *testing.T) {
	s, r := newNDMSStand(t, false, map[string]string{"/show/rc/ip/route": `[]`})
	r.ifaceExists = func(name string) bool { return name == "awg0" }
	var calls []string
	r.ipRouteDel = func(_ context.Context, cidr, dev string) error {
		calls = append(calls, cidr+" "+dev)
		if cidr == "172.16.0.0/12" {
			return errors.New("exit status 2 (exit 2, stderr: RTNETLINK answers: No such process)")
		}
		return nil
	}
	removed, err := r.RemoveStaticList(context.Background(), "awg0", []string{"10.0.0.0/8", "172.16.0.0/12"})
	if err != nil || !removed {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
	if len(calls) != 2 || calls[0] != "10.0.0.0/8 awg0" {
		t.Fatalf("calls=%v", calls)
	}
	if len(s.mutations()) != 0 {
		t.Fatalf("RCI для ядра: %v", s.mutations())
	}
}

func TestRemoveStaticList_KernelAllAbsent(t *testing.T) {
	_, r := newNDMSStand(t, false, map[string]string{"/show/rc/ip/route": `[]`})
	r.ifaceExists = func(string) bool { return true }
	r.ipRouteDel = func(context.Context, string, string) error {
		return errors.New("RTNETLINK answers: No such process")
	}
	removed, err := r.RemoveStaticList(context.Background(), "awg0", []string{"10.0.0.0/8"})
	if err != nil || removed {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
}

// Отказ до первого снятия — removedAny=false и ошибка.
func TestRemoveStaticList_KernelFailNothingRemoved(t *testing.T) {
	_, r := newNDMSStand(t, false, map[string]string{"/show/rc/ip/route": `[]`})
	r.ifaceExists = func(string) bool { return true }
	r.ipRouteDel = func(context.Context, string, string) error { return errors.New("Operation not permitted") }
	removed, err := r.RemoveStaticList(context.Background(), "awg0", []string{"10.0.0.0/8"})
	if err == nil || removed {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
}

// После сноса sc-вид устарел до сохранения: следующий список читает его
// только после сохранения (F568), иначе снёс бы уже снесённое.
func TestRemoveDNSList_SavesBeforeNextRead(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{
		"/show/rc/object-group/fqdn": `{"foo_p0":{}}`,
		"/show/sc/dns-proxy/route":   `[{"group":"foo_p0","interface":"Wireguard0"}]`,
	}, "Wireguard0")
	if _, err := r.RemoveDNSList(context.Background(), "foo"); err != nil {
		t.Fatal(err)
	}
	before := len(s.Posts)
	if _, err := r.RemoveDNSList(context.Background(), "bar"); err != nil {
		t.Fatal(err)
	}
	if len(s.Posts) == before || !strings.Contains(s.Posts[before], `"save"`) {
		t.Fatalf("сохранения перед чтением нет: %v", s.Posts[before:])
	}
}

// Ошибка сноса строк dns-proxy route — снятым считается: исход команды не
// известен, удалять группу firc нельзя.
func TestRemoveDNSList_DeleteRoutesErrorCountsRemoved(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{
		"/show/rc/object-group/fqdn": `{"foo_p0":{}}`,
		"/show/sc/dns-proxy/route":   `[{"group":"foo_p0","interface":"Wireguard0"}]`,
	}, "Wireguard0")
	s.fail = map[string]stubReply{`"dns-proxy"`: {err: errors.New("EOF")}}
	removed, err := r.RemoveDNSList(context.Background(), "foo")
	if err == nil || !removed || !strings.Contains(err.Error(), "dns-proxy route") {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
	for _, p := range s.mutations() {
		if strings.Contains(p, `"object-group"`) {
			t.Fatalf("группы снесены после отказа строк: %v", s.mutations())
		}
	}
}

// Пакет маршрутов ушёл без ответа — исход неизвестен, считается снятым.
func TestRemoveStaticList_OutcomeUnknownCountsRemoved(t *testing.T) {
	s, r := newNDMSStand(t, true, map[string]string{"/show/rc/ip/route": liveRoutes}, "Wireguard0")
	s.fail = map[string]stubReply{`"route"`: {err: errors.New("EOF")}}
	removed, err := r.RemoveStaticList(context.Background(), "Wireguard0", []string{"10.0.0.0/8", "1.2.3.4/32"})
	if err == nil || !removed || !errors.Is(err, command.ErrRouteOutcomeUnknown) {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
}

// Роутер отверг каждый элемент — ничего не снято, ошибка.
func TestRemoveStaticList_RouterRejectsAllNotRemoved(t *testing.T) {
	rej := `{"status":[{"status":"error","code":"1","message":"permission denied"}]}`
	s, r := newNDMSStand(t, true, map[string]string{"/show/rc/ip/route": liveRoutes}, "Wireguard0")
	s.fail = map[string]stubReply{`"route"`: {reply: "[" + rej + "," + rej + "]"}}
	removed, err := r.RemoveStaticList(context.Background(), "Wireguard0", []string{"10.0.0.0/8", "1.2.3.4/32"})
	if err == nil || removed || !strings.Contains(err.Error(), "2 из 2") {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
}

// Один элемент снят, другой отвергнут — снято хоть что-то.
func TestRemoveStaticList_PartialRejectCountsRemoved(t *testing.T) {
	rej := `{"status":[{"status":"error","code":"1","message":"permission denied"}]}`
	s, r := newNDMSStand(t, true, map[string]string{"/show/rc/ip/route": liveRoutes}, "Wireguard0")
	s.fail = map[string]stubReply{`"route"`: {reply: "[{}," + rej + "]"}}
	removed, err := r.RemoveStaticList(context.Background(), "Wireguard0", []string{"10.0.0.0/8", "1.2.3.4/32"})
	if err == nil || !removed || !strings.Contains(err.Error(), "1 из 2") {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
}

// Пакет за пакетом (> routeBatchSize): обрыв первого — следующие не
// отправлены (ErrRouteNotSent, не снято), но первый мог примениться.
func TestRemoveStaticList_NotSentAfterUnknown(t *testing.T) {
	var rows []string
	var subnets []string
	for i := 0; i < 150; i++ {
		ip := fmt.Sprintf("10.1.%d.%d", i/250, i%250)
		rows = append(rows, fmt.Sprintf(`{"host":%q,"interface":"Wireguard0","auto":true}`, ip))
		subnets = append(subnets, ip+"/32")
	}
	s, r := newNDMSStand(t, true, map[string]string{"/show/rc/ip/route": "[" + strings.Join(rows, ",") + "]"}, "Wireguard0")
	s.fail = map[string]stubReply{`"route"`: {err: errors.New("EOF")}}
	removed, err := r.RemoveStaticList(context.Background(), "Wireguard0", subnets)
	if err == nil || !removed || !strings.Contains(err.Error(), "150 из 150") {
		t.Fatalf("removed=%v err=%v", removed, err)
	}
	if n := len(s.mutations()); n != 1 {
		t.Fatalf("ждали один отправленный пакет, отправлено %d", n)
	}
}
