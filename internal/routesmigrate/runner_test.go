package routesmigrate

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

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type fakeFirc struct {
	mu          sync.Mutex
	ifaces      []fircpkg.Iface
	groups      []fircpkg.GroupBrief
	createErr   map[string]error // по имени группы
	hideCreated bool             // Groups не видит созданные (провал чтения обратно)
	// createdThenErr — по имени группы: демон создал и сохранил группу, а
	// клиент получил ошибку (таймаут).
	createdThenErr map[string]error
	sawCancelled   bool
	created        []fircpkg.NewGroup
	addedRules     int
	saves          int
	deleted        []string
	nextID         int
}

func (f *fakeFirc) Interfaces(context.Context) ([]fircpkg.Iface, error) { return f.ifaces, nil }

func (f *fakeFirc) Groups(context.Context) ([]fircpkg.GroupBrief, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	return append([]fircpkg.GroupBrief(nil), f.groups...), nil
}

func (f *fakeFirc) CreateGroup(ctx context.Context, g fircpkg.NewGroup) (string, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if ctx.Err() != nil {
		f.sawCancelled = true
	}
	if err := f.createErr[g.Name]; err != nil {
		return "", err
	}
	f.nextID++
	id := fmt.Sprintf("%08x", f.nextID)
	f.created = append(f.created, g)
	if !f.hideCreated {
		f.groups = append(f.groups, fircpkg.GroupBrief{ID: id, Name: g.Name})
	}
	if err := f.createdThenErr[g.Name]; err != nil {
		return "", err
	}
	return id, nil
}

func (f *fakeFirc) AddGroupRuleNoSave(context.Context, string, fircpkg.NewRule) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.addedRules++
	return nil
}

func (f *fakeFirc) SaveConfig(context.Context) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.saves++
	return nil
}

func (f *fakeFirc) DeleteGroup(_ context.Context, id string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.deleted = append(f.deleted, id)
	for i, g := range f.groups {
		if g.ID == id {
			f.groups = append(f.groups[:i], f.groups[i+1:]...)
			break
		}
	}
	return nil
}

type staticRemoval struct {
	ndmsName string
	subnets  []string
}

type fakeNDMS struct {
	mu           sync.Mutex
	dnsErr       error
	dnsPartial   bool // при dnsErr часть объектов уже снята
	sawCancelled bool
	dns          []string
	static       []staticRemoval
	callCount    int
}

func (n *fakeNDMS) RemoveDNSList(ctx context.Context, slug string) (bool, error) {
	n.mu.Lock()
	defer n.mu.Unlock()
	n.callCount++
	if ctx.Err() != nil {
		n.sawCancelled = true
	}
	if n.dnsErr != nil {
		return n.dnsPartial, n.dnsErr
	}
	n.dns = append(n.dns, slug)
	return true, nil
}

func (n *fakeNDMS) RemoveStaticList(ctx context.Context, ndmsName string, subnets []string) (bool, error) {
	n.mu.Lock()
	defer n.mu.Unlock()
	n.callCount++
	if ctx.Err() != nil {
		n.sawCancelled = true
	}
	n.static = append(n.static, staticRemoval{ndmsName, subnets})
	return true, nil
}

var testNames = fakeNames{
	resolve: map[string]string{"awg10": "OpkgTun10", "awg11": "OpkgTun11"},
	exists:  map[string]bool{"awg10": true, "awg12": true},
}

func writeLegacy(t *testing.T, dir string, dns []DNSList, static []StaticList) {
	t.Helper()
	if dns != nil {
		raw, _ := json.Marshal(map[string]any{"lists": dns})
		if err := os.WriteFile(filepath.Join(dir, "dns-routes.json"), raw, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if static != nil {
		raw, _ := json.Marshal(map[string]any{"routeLists": static})
		if err := os.WriteFile(filepath.Join(dir, "static-routes.json"), raw, 0o644); err != nil {
			t.Fatal(err)
		}
	}
}

func newTestRunner(t *testing.T, dns []DNSList, static []StaticList) (*Runner, *fakeFirc, *fakeNDMS, *storage.SettingsStore, string) {
	t.Helper()
	dir := t.TempDir()
	writeLegacy(t, dir, dns, static)
	f := &fakeFirc{ifaces: []fircpkg.Iface{{ID: "nwg0", NDMSName: "Wireguard0"}}}
	n := &fakeNDMS{}
	st := storage.NewSettingsStore(dir)
	r := NewRunner(dir, f, n, testNames, st)
	r.fetch = func(context.Context, string) ([]byte, error) { return []byte("a.com\n"), nil }
	return r, f, n, st, dir
}

var (
	dnsYT = DNSList{
		ID: "list_1", Name: "Ютуб", Enabled: true,
		ManualDomains: []string{"youtube.com"},
		Routes:        []RouteTarget{{Interface: "Wireguard0"}},
	}
	staticOffice = StaticList{
		ID: "s1", Name: "Office", TunnelID: "awg10", Enabled: true,
		Subnets: []string{"10.0.0.0/8 !офис"},
	}
)

// legacySnapshot — содержимое файлов правил до переноса.
func legacySnapshot(t *testing.T, dir string) map[string][]byte {
	t.Helper()
	out := map[string][]byte{}
	for _, f := range []string{"dns-routes.json", "static-routes.json"} {
		if raw, err := os.ReadFile(filepath.Join(dir, f)); err == nil {
			out[f] = raw
		}
	}
	return out
}

// assertFinished: файлы правил переименованы в .bak с прежним содержимым
// (before — legacySnapshot до вызова), флаг стоит, отчёт сохранён.
func assertFinished(t *testing.T, r *Runner, st *storage.SettingsStore, dir, outcome string, before map[string][]byte) {
	t.Helper()
	for _, f := range []string{"dns-routes.json", "static-routes.json"} {
		if _, err := os.Stat(filepath.Join(dir, f)); !os.IsNotExist(err) {
			t.Errorf("%s не переименован: %v", f, err)
		}
		raw, err := os.ReadFile(filepath.Join(dir, f+".bak"))
		if want, ok := before[f]; ok && (err != nil || string(raw) != string(want)) {
			t.Errorf("%s.bak = %q, %v; ждали %q", f, raw, err, want)
		}
	}
	s, err := st.Get()
	if err != nil || !s.RoutesMigrationOffered {
		t.Errorf("флаг не поставлен: %v", err)
	}
	if r.Pending() {
		t.Error("Pending после завершения")
	}
	rep, err := r.LastReport()
	if err != nil || rep == nil || rep.Outcome != outcome {
		t.Fatalf("LastReport = %+v, %v; ждали outcome %q", rep, err, outcome)
	}
}

func TestRun_MovesAndRemovesNDMS(t *testing.T) {
	r, f, n, st, dir := newTestRunner(t, []DNSList{dnsYT}, []StaticList{staticOffice})
	before := legacySnapshot(t, dir)
	if !r.Pending() {
		t.Fatal("Pending = false при непустых файлах")
	}
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if rep.Outcome != "moved" || len(rep.Rules) != 2 {
		t.Fatalf("report = %+v", rep)
	}
	for _, rr := range rep.Rules {
		if !rr.Moved || rr.Reason != "" {
			t.Errorf("правило не перенесено: %+v", rr)
		}
	}
	if len(f.created) != 2 {
		t.Fatalf("создано групп %d", len(f.created))
	}
	if !reflect.DeepEqual(rep.Rules[0].Interfaces, []string{"nwg0"}) || !reflect.DeepEqual(rep.Rules[1].Interfaces, []string{"opkgtun10"}) {
		t.Errorf("interfaces = %v / %v", rep.Rules[0].Interfaces, rep.Rules[1].Interfaces)
	}
	if g := f.created[0]; g.Name != "Ютуб" || !reflect.DeepEqual(g.Interface, []string{"nwg0"}) || g.Lists == nil {
		t.Errorf("dns-группа = %+v", g)
	}
	if g := f.created[1]; g.Name != "Office" || g.Rules[0].Rule != "10.0.0.0/8" || g.Rules[0].Comment != "офис" {
		t.Errorf("static-группа = %+v", g)
	}
	if !reflect.DeepEqual(n.dns, []string{"yutub"}) {
		t.Errorf("снос dns = %v, ждали [yutub]", n.dns)
	}
	want := []staticRemoval{{"OpkgTun10", []string{"10.0.0.0/8"}}}
	if !reflect.DeepEqual(n.static, want) {
		t.Errorf("снос static = %+v, ждали %+v", n.static, want)
	}
	if len(f.deleted) != 0 {
		t.Errorf("лишний DeleteGroup: %v", f.deleted)
	}
	assertFinished(t, r, st, dir, "moved", before)
}

func TestRun_DNSSlugStoredWins(t *testing.T) {
	l := dnsYT
	l.GroupSlug = "yutub_1"
	r, _, n, _, _ := newTestRunner(t, []DNSList{l}, nil)
	if _, err := r.Run(context.Background()); err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(n.dns, []string{"yutub_1"}) {
		t.Errorf("снос dns = %v", n.dns)
	}
}

func TestRun_NameTakenGetsSuffix(t *testing.T) {
	r, f, _, _, _ := newTestRunner(t, nil, []StaticList{staticOffice})
	f.groups = []fircpkg.GroupBrief{{ID: "0000aaaa", Name: "Office"}}
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if f.created[0].Name != "Office (NDMS)" || rep.Rules[0].GroupName != "Office (NDMS)" {
		t.Errorf("имя группы = %q / %q", f.created[0].Name, rep.Rules[0].GroupName)
	}
}

func TestRun_SameNameTwiceInRun(t *testing.T) {
	d := dnsYT
	d.Name = "Office"
	r, f, _, _, _ := newTestRunner(t, []DNSList{d}, []StaticList{staticOffice})
	if _, err := r.Run(context.Background()); err != nil {
		t.Fatal(err)
	}
	if f.created[0].Name != "Office" || f.created[1].Name != "Office (NDMS)" {
		t.Errorf("имена = %q, %q", f.created[0].Name, f.created[1].Name)
	}
}

func TestRun_NDMSRemoveFailsRollsBackGroup(t *testing.T) {
	r, f, n, st, dir := newTestRunner(t, []DNSList{dnsYT}, nil)
	before := legacySnapshot(t, dir)
	n.dnsErr = errors.New("rci down")
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	rr := rep.Rules[0]
	if rr.Moved || !strings.Contains(rr.Reason, "rci down") {
		t.Errorf("правило = %+v", rr)
	}
	if !reflect.DeepEqual(f.deleted, []string{"00000001"}) {
		t.Errorf("DeleteGroup = %v", f.deleted)
	}
	assertFinished(t, r, st, dir, "moved", before)
}

func TestRun_ReadBackMissingRollsBack(t *testing.T) {
	r, f, n, _, _ := newTestRunner(t, []DNSList{dnsYT}, nil)
	f.hideCreated = true
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if rep.Rules[0].Moved || rep.Rules[0].Reason == "" {
		t.Errorf("правило = %+v", rep.Rules[0])
	}
	if len(f.deleted) != 1 || n.callCount != 0 {
		t.Errorf("deleted=%v ndms calls=%d", f.deleted, n.callCount)
	}
}

func TestRun_OneRuleFailsOthersMove(t *testing.T) {
	r, f, n, _, _ := newTestRunner(t, []DNSList{dnsYT}, []StaticList{staticOffice})
	f.createErr = map[string]error{"Ютуб": &fircpkg.StatusError{Path: "/api/v1/groups", Code: 400, Reason: "bad rule", Quote: true}}
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if rr := rep.Rules[0]; rr.Moved || !strings.Contains(rr.Reason, "bad rule") {
		t.Errorf("первое = %+v", rr)
	}
	if rr := rep.Rules[1]; !rr.Moved {
		t.Errorf("второе = %+v", rr)
	}
	if len(n.dns) != 0 || len(n.static) != 1 {
		t.Errorf("снос dns=%v static=%v", n.dns, n.static)
	}
}

func TestRun_UnresolvedTargetStaysInNDMS(t *testing.T) {
	d := dnsYT
	d.Routes = []RouteTarget{{Interface: "Missing0"}}
	r, f, n, _, _ := newTestRunner(t, []DNSList{d}, nil)
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	rr := rep.Rules[0]
	if rr.Moved || rr.Reason == "" || len(rr.Losses) == 0 {
		t.Errorf("правило = %+v", rr)
	}
	if len(f.created) != 0 || n.callCount != 0 {
		t.Errorf("created=%d ndms calls=%d", len(f.created), n.callCount)
	}
}

// Туннель удалён: группа указала бы на несуществующий выход, а снос NDMS
// заблокировал бы то, что шло через провайдера.
func TestRun_DeletedTunnelStaysInNDMS(t *testing.T) {
	s := staticOffice
	s.TunnelID = "awg11" // ResolveInterface знает, записи туннеля нет
	d := dnsYT
	d.Routes = []RouteTarget{{Interface: "OpkgTun11", TunnelID: "awg11"}, {TunnelID: "wan:ppp9"}}
	r, f, n, _, _ := newTestRunner(t, []DNSList{d}, []StaticList{s})
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	for _, rr := range rep.Rules {
		text := strings.Join(rr.Losses, "\n")
		if rr.Moved || rr.Reason == "" || !strings.Contains(text, "11") {
			t.Errorf("правило = %+v", rr)
		}
	}
	if !strings.Contains(strings.Join(rep.Rules[0].Losses, "\n"), "wan:ppp9") {
		t.Errorf("нет потери wan:ppp9: %v", rep.Rules[0].Losses)
	}
	if len(f.created) != 0 || n.callCount != 0 {
		t.Errorf("created=%d ndms calls=%d", len(f.created), n.callCount)
	}
}

func TestRun_StaticNDMSNameUnresolvedStays(t *testing.T) {
	s := staticOffice
	s.TunnelID = "awg12" // туннель есть, ResolveInterface не знает
	r, f, n, _, _ := newTestRunner(t, nil, []StaticList{s})
	if pv, _ := r.Preview(context.Background()); pv[0].Reason == "" || pv[0].GroupName != "" {
		t.Errorf("preview = %+v", pv[0])
	}
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if rep.Rules[0].Moved || rep.Rules[0].Reason == "" {
		t.Errorf("правило = %+v", rep.Rules[0])
	}
	if len(f.created) != 0 || n.callCount != 0 {
		t.Errorf("created=%d ndms calls=%d", len(f.created), n.callCount)
	}
}

func TestRun_SplitsLargeGroup(t *testing.T) {
	d := dnsYT
	d.ManualDomains = nil
	for i := 0; i < 40000; i++ {
		d.ManualDomains = append(d.ManualDomains, fmt.Sprintf("host-%06d.example.com", i))
	}
	r, f, _, _, _ := newTestRunner(t, []DNSList{d}, nil)
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if !rep.Rules[0].Moved {
		t.Fatalf("правило = %+v", rep.Rules[0])
	}
	if f.addedRules == 0 || f.saves != 1 || len(f.created[0].Rules)+f.addedRules != 40000 {
		t.Errorf("first=%d added=%d saves=%d", len(f.created[0].Rules), f.addedRules, f.saves)
	}
}

func TestRun_SecondCallNotPending(t *testing.T) {
	r, _, _, _, _ := newTestRunner(t, []DNSList{dnsYT}, nil)
	if _, err := r.Run(context.Background()); err != nil {
		t.Fatal(err)
	}
	if _, err := r.Run(context.Background()); !errors.Is(err, ErrNotPending) {
		t.Errorf("второй Run: %v", err)
	}
	if _, err := r.Decline(context.Background()); !errors.Is(err, ErrNotPending) {
		t.Errorf("Decline после Run: %v", err)
	}
}

func TestRun_ParallelExactlyOne(t *testing.T) {
	r, f, _, _, _ := newTestRunner(t, []DNSList{dnsYT}, []StaticList{staticOffice})
	var wg sync.WaitGroup
	errs := make([]error, 2)
	for i := range errs {
		wg.Add(1)
		go func() {
			defer wg.Done()
			_, errs[i] = r.Run(context.Background())
		}()
	}
	wg.Wait()
	ok, notPending := 0, 0
	for _, err := range errs {
		switch {
		case err == nil:
			ok++
		case errors.Is(err, ErrNotPending):
			notPending++
		}
	}
	if ok != 1 || notPending != 1 {
		t.Errorf("errs = %v", errs)
	}
	if len(f.created) != 2 {
		t.Errorf("создано групп %d", len(f.created))
	}
}

func TestDecline_KeepsNDMSRenamesFiles(t *testing.T) {
	r, f, n, st, dir := newTestRunner(t, []DNSList{dnsYT}, []StaticList{staticOffice})
	if err := os.WriteFile(filepath.Join(dir, "dns-routes.json.bak"), []byte("старый"), 0o644); err != nil {
		t.Fatal(err)
	}
	before := legacySnapshot(t, dir)
	rep, err := r.Decline(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if rep.Outcome != "declined" || len(rep.Rules) != 2 || rep.Rules[0].Moved {
		t.Errorf("report = %+v", rep)
	}
	if n.callCount != 0 || len(f.created) != 0 {
		t.Errorf("ndms calls=%d created=%d", n.callCount, len(f.created))
	}
	assertFinished(t, r, st, dir, "declined", before)
}

func TestPending_NoFilesOrOffered(t *testing.T) {
	r, _, _, _, _ := newTestRunner(t, nil, nil)
	if r.Pending() {
		t.Error("Pending без файлов")
	}
	if rep, err := r.LastReport(); rep != nil || err != nil {
		t.Errorf("LastReport без отчёта = %v, %v", rep, err)
	}
	r2, _, _, st2, _ := newTestRunner(t, []DNSList{dnsYT}, nil)
	if err := st2.Update(func(s *storage.Settings) error { s.RoutesMigrationOffered = true; return nil }); err != nil {
		t.Fatal(err)
	}
	if r2.Pending() {
		t.Error("Pending при поставленном флаге")
	}
}

func TestPreview_DoesNotChangeAnything(t *testing.T) {
	r, f, n, _, dir := newTestRunner(t, []DNSList{dnsYT}, []StaticList{staticOffice})
	f.groups = []fircpkg.GroupBrief{{ID: "0000aaaa", Name: "Office"}}
	rules, err := r.Preview(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(rules) != 2 || rules[1].GroupName != "Office (NDMS)" || !rules[1].Stricter ||
		!reflect.DeepEqual(rules[0].Interfaces, []string{"nwg0"}) {
		t.Errorf("preview = %+v", rules)
	}
	if len(f.created) != 0 || n.callCount != 0 || !r.Pending() {
		t.Error("Preview что-то поменял")
	}
	if _, err := os.Stat(filepath.Join(dir, "dns-routes.json")); err != nil {
		t.Error(err)
	}
}

func TestRun_SubscriptionOnlyListSendsEmptyRules(t *testing.T) {
	d := dnsYT
	d.ManualDomains = nil
	d.Subscriptions = []Subscription{{URL: "http://example.invalid/list.txt"}}
	r, f, _, _, _ := newTestRunner(t, []DNSList{d}, nil)
	if _, err := r.Run(context.Background()); err != nil {
		t.Fatal(err)
	}
	raw, _ := json.Marshal(f.created[0])
	if !strings.Contains(string(raw), `"rules":[]`) {
		t.Errorf("тело группы = %s", raw)
	}
}

func TestRun_NDMSPartialRemoveKeepsGroup(t *testing.T) {
	r, f, n, _, _ := newTestRunner(t, []DNSList{dnsYT}, nil)
	n.dnsErr = errors.New("rci down")
	n.dnsPartial = true
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	rr := rep.Rules[0]
	if !rr.Moved || len(f.deleted) != 0 {
		t.Errorf("правило = %+v, DeleteGroup = %v", rr, f.deleted)
	}
	text := rr.Reason + strings.Join(rr.Losses, "\n")
	if !strings.Contains(text, "yutub") || !strings.Contains(text, "rci down") {
		t.Errorf("нет строки о частичном сносе: reason=%q losses=%v", rr.Reason, rr.Losses)
	}
}

func TestRun_CancelledCtxStillMovesAll(t *testing.T) {
	r, f, n, st, dir := newTestRunner(t, []DNSList{dnsYT}, []StaticList{staticOffice})
	before := legacySnapshot(t, dir)
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	rep, err := r.Run(ctx)
	if err != nil {
		t.Fatal(err)
	}
	for _, rr := range rep.Rules {
		if !rr.Moved {
			t.Errorf("правило = %+v", rr)
		}
	}
	if f.sawCancelled || n.sawCancelled {
		t.Errorf("фейки видели отменённый ctx: firc=%v ndms=%v", f.sawCancelled, n.sawCancelled)
	}
	assertFinished(t, r, st, dir, "moved", before)
}

func TestRun_CreateErrAfterDaemonCreatedRecovers(t *testing.T) {
	r, f, n, _, _ := newTestRunner(t, []DNSList{dnsYT}, nil)
	f.groups = []fircpkg.GroupBrief{{ID: "0000aaaa", Name: "Другая"}}
	f.createdThenErr = map[string]error{"Ютуб": errors.New("context deadline exceeded")}
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	rr := rep.Rules[0]
	if rr.Moved || !strings.Contains(rr.Reason, "deadline") {
		t.Errorf("правило = %+v", rr)
	}
	if !reflect.DeepEqual(f.deleted, []string{"00000001"}) {
		t.Errorf("DeleteGroup = %v", f.deleted)
	}
	if n.callCount != 0 {
		t.Errorf("ndms calls = %d", n.callCount)
	}
}

// 2.22 хранил списки «Без туннеля»: в NDMS они ничего не направляли, их
// подсети живут только в файле — он остаётся в .bak, причина это говорит.
func TestRun_NoTargetRuleKeptInBak(t *testing.T) {
	s := staticOffice
	s.TunnelID = ""
	d := dnsYT
	d.Routes = nil
	for _, decline := range []bool{false, true} {
		r, f, n, _, dir := newTestRunner(t, []DNSList{d}, []StaticList{s})
		pv, err := r.Preview(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		run := r.Run
		if decline {
			run = r.Decline
		}
		rep, err := run(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		want := map[string]string{
			"dns":    "цель не задана: правило не действовало в NDMS; исходный список сохранён в dns-routes.json.bak",
			"static": "цель не задана: правило не действовало в NDMS; исходный список сохранён в static-routes.json.bak",
		}
		for i, rr := range rep.Rules {
			if rr.Moved || rr.Reason != want[rr.Kind] || len(rr.Losses) != 0 {
				t.Errorf("decline=%v правило = %+v", decline, rr)
			}
			if !decline && (pv[i].Reason != want[pv[i].Kind] || pv[i].GroupName != "") {
				t.Errorf("прогноз = %+v", pv[i])
			}
		}
		if len(f.created) != 0 || n.callCount != 0 {
			t.Errorf("created=%d ndms calls=%d", len(f.created), n.callCount)
		}
		if _, err := os.Stat(filepath.Join(dir, "static-routes.json.bak")); err != nil {
			t.Error(err)
		}
	}
}

type failingSettings struct{}

func (failingSettings) Get() (*storage.Settings, error) { return nil, errors.New("settings.json: EIO") }
func (failingSettings) Update(func(*storage.Settings) error) error {
	return errors.New("settings.json: EIO")
}

// Нечитаемые настройки внутри Run/Decline — ошибка, а не «не ожидается».
func TestRun_SettingsReadErrorIsError(t *testing.T) {
	dir := t.TempDir()
	writeLegacy(t, dir, []DNSList{dnsYT}, nil)
	r := NewRunner(dir, &fakeFirc{}, &fakeNDMS{}, testNames, failingSettings{})
	for name, call := range map[string]func(context.Context) (Report, error){"Run": r.Run, "Decline": r.Decline} {
		if _, err := call(context.Background()); err == nil || errors.Is(err, ErrNotPending) || !strings.Contains(err.Error(), "EIO") {
			t.Errorf("%s: %v", name, err)
		}
	}
	if r.Pending() {
		t.Error("Pending при нечитаемых настройках")
	}
}

func TestRemoveFiles(t *testing.T) {
	dir := t.TempDir()
	names := []string{"dns-routes.json", "static-routes.json", "dns-routes.json.bak",
		"static-routes.json.bak", "routes-migration-report.json"}
	for _, f := range append(names, "settings.json") {
		if err := os.WriteFile(filepath.Join(dir, f), []byte("{}"), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	RemoveFiles(dir)
	for _, f := range names {
		if _, err := os.Stat(filepath.Join(dir, f)); !os.IsNotExist(err) {
			t.Errorf("%s остался: %v", f, err)
		}
	}
	if _, err := os.Stat(filepath.Join(dir, "settings.json")); err != nil {
		t.Errorf("чужой файл снесён: %v", err)
	}
}
