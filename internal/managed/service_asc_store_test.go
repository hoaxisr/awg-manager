package managed

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
)

const storedASC31 = `{"jc":4,"jmin":10,"jmax":50,"s1":15,"s2":25,"s3":35,"s4":45,"h1":"5-10","h2":"15-20","h3":"25-30","h4":"35-40","header-protection-key":"HPKEY-test","random-trailers":1}`

// newDriftService — сервис, у которого sv записан в настройки, а интерфейсы
// роутера заданы live: сброс NDMS — запись есть, интерфейса нет.
func newDriftService(t *testing.T, live map[string]restoreLiveEntry, servers ...storage.ManagedServer) (*Service, *storage.SettingsStore, *restoreLiveGetter, *fakePoster, string) {
	t.Helper()
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	if _, err := store.Load(); err != nil {
		t.Fatal(err)
	}
	for _, sv := range servers {
		if err := store.AddManagedServer(sv); err != nil {
			t.Fatal(err)
		}
	}
	getter := &restoreLiveGetter{live: live}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries),
		log: slog.New(slog.NewTextHandler(io.Discard, nil)), supportsASC3: func() bool { return true }}
	return s, store, getter, poster, dir
}

func driftedServer(asc string) storage.ManagedServer {
	return storage.ManagedServer{
		InterfaceName: "Wireguard0", Description: "Drifted", Address: "10.40.0.1", Mask: "255.255.255.0",
		ListenPort: 51830, PrivateKey: validPrivateKey(2), Policy: "none", Peers: []storage.ManagedPeer{},
		ASC: json.RawMessage(asc),
	}
}

// postedASC — ASC, отправленный на интерфейс name последним.
func postedASC(posts []map[string]interface{}, name string) map[string]interface{} {
	var out map[string]interface{}
	for _, p := range posts {
		iface, _ := p["interface"].(map[string]interface{})
		cfg, _ := iface[name].(map[string]interface{})
		wg, _ := cfg["wireguard"].(map[string]interface{})
		if asc, ok := wg["asc"].(map[string]interface{}); ok {
			out = asc
		}
	}
	return out
}

func ascMap(t *testing.T, raw json.RawMessage) map[string]any {
	t.Helper()
	out := map[string]any{}
	if len(raw) == 0 {
		return out
	}
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatalf("ASC %q: %v", raw, err)
	}
	return out
}

// Сервер создан, NDMS сброшен, «Восстановить» — на роутер уходит ТОТ ЖЕ ASC,
// иначе клиенты с прежними .conf не подключатся (F1035). ASC переживает
// перезапуск демона: читается из файла настроек.
func TestRestoreDrift_AppliesASCSavedAtCreate(t *testing.T) {
	svc, store, _ := newCreateTestService(t)
	svc.supportsASC3 = func() bool { return true }
	created, err := svc.Create(context.Background(), CreateServerRequest{Address: "10.40.0.1", Mask: "24", ListenPort: 51830, Mode: ModeAWG31})
	if err != nil {
		t.Fatal(err)
	}
	want := postedASC(svc.transport.(*recordingPoster).posts, created.InterfaceName)
	if want == nil || want["header-protection-key"] == nil {
		t.Fatalf("создание не отправило ASC 3.1: %v", want)
	}
	stored, _ := store.GetManagedServerByID(created.InterfaceName)
	// Ключ сервера в тесте создания — нулевой; для восстановления годен любой.
	raw, err := json.Marshal(storage.Settings{ManagedServers: []storage.ManagedServer{*stored}})
	if err != nil {
		t.Fatal(err)
	}
	var reread storage.Settings
	if err := json.Unmarshal(raw, &reread); err != nil {
		t.Fatal(err)
	}

	s, _, _, poster, _ := newDriftService(t, nil, reread.ManagedServers[0])
	drift, err := s.Drift(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	out := s.RestoreDrift(context.Background(), drift, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" || out[0].Warning != "" {
		t.Fatalf("outcomes: %+v", out)
	}
	got := postedASC(poster.posts, created.InterfaceName)
	wantJSON, _ := json.Marshal(want)
	gotJSON, _ := json.Marshal(got)
	if string(gotJSON) != string(wantJSON) {
		t.Fatalf("восстановлен ASC %s, при создании был %s", gotJSON, wantJSON)
	}
}

// Параметров в записи нет (сервер старше поля) — сервер восстановлен, но итог
// говорит, что обфускация потеряна.
func TestRestoreDrift_WithoutASCWarns(t *testing.T) {
	s, store, _, poster, _ := newDriftService(t, nil, driftedServer(""))
	drift, _ := s.Drift(context.Background())
	out := s.RestoreDrift(context.Background(), drift, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}
	if !strings.Contains(out[0].Warning, "обфускации") || !strings.Contains(out[0].Warning, "новые конфигурации") {
		t.Fatalf("итог не предупреждает о потере обфускации: %+v", out[0])
	}
	if asc := postedASC(poster.posts, "Wireguard0"); asc != nil {
		t.Fatalf("ASC придуман: %v", asc)
	}
	if sv, _ := store.GetManagedServerByID("Wireguard0"); len(sv.ASC) != 0 {
		t.Fatalf("ASC записан: %s", sv.ASC)
	}
}

// Сервер без обфускации (generateAsc=false) восстанавливается без
// предупреждения и без команд ASC: снимать на новом интерфейсе нечего.
func TestRestoreDrift_PlainServerNoWarning(t *testing.T) {
	svc, store, _ := newCreateTestService(t)
	off := false
	created, err := svc.Create(context.Background(), CreateServerRequest{Address: "10.40.0.1", Mask: "24", ListenPort: 51830, GenerateASC: &off})
	if err != nil {
		t.Fatal(err)
	}
	stored, _ := store.GetManagedServerByID(created.InterfaceName)
	s, _, _, poster, _ := newDriftService(t, nil, *stored)
	drift, _ := s.Drift(context.Background())
	out := s.RestoreDrift(context.Background(), drift, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" || out[0].Warning != "" {
		t.Fatalf("outcomes: %+v", out)
	}
	for _, p := range poster.posts {
		if b, _ := json.Marshal(p); strings.Contains(string(b), "asc") {
			t.Fatalf("команда ASC на сервере без обфускации: %s", b)
		}
	}
}

// Восстановление кладёт ASC в запись без сигнатуры I1–I5: она принадлежит пиру.
func TestRestore_StoresASCWithoutSignature(t *testing.T) {
	s, _, _, _, dir := newDriftService(t, nil)
	sv := driftedServer(strings.TrimSuffix(storedASC31, "}") + `,"i1":"SIGNATURE-1"}`)
	out := s.Restore(context.Background(), []ManagedServerExport{sv}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" || out[0].Warning != "" {
		t.Fatalf("outcomes: %+v", out)
	}
	raw, err := os.ReadFile(filepath.Join(dir, "settings.json"))
	if err != nil {
		t.Fatal(err)
	}
	var file struct {
		ManagedServers []struct {
			ASC map[string]any `json:"asc"`
		} `json:"managedServers"`
	}
	if err := json.Unmarshal(raw, &file); err != nil || len(file.ManagedServers) != 1 {
		t.Fatalf("settings.json: %v\n%s", err, raw)
	}
	asc := file.ManagedServers[0].ASC
	if asc["jc"] != 4.0 || asc["header-protection-key"] != "HPKEY-test" || strings.Contains(string(raw), "SIGNATURE-1") {
		t.Fatalf("ASC в файле: %v", asc)
	}
}

// Мерж в живой сервер применяет ASC бэкапа — запись обязана его повторить.
func TestRestore_MergeStoresASC(t *testing.T) {
	existing := driftedServer("")
	s, store, _, _, _ := newDriftService(t, map[string]restoreLiveEntry{"Wireguard0": {
		Present: true, Address: "10.40.0.1", PublicKey: mustDerivePublicKey(t, existing.PrivateKey),
	}}, existing)
	out := s.Restore(context.Background(), []ManagedServerExport{driftedServer(storedASC31)}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "merged" {
		t.Fatalf("outcomes: %+v", out)
	}
	sv, _ := store.GetManagedServerByID("Wireguard0")
	if asc := ascMap(t, sv.ASC); asc["header-protection-key"] != "HPKEY-test" {
		t.Fatalf("ASC в записи: %s", sv.ASC)
	}
}

// Правка ASC: в записи — то, что применено на роутере, включая параметры 3.x,
// которых форма не присылает. Запись, судьба которой неизвестна, стирает
// сохранённое: восстановление с прежними параметрами было бы молчаливой ложью.
func TestSetASCParams_KeepsRecordInSync(t *testing.T) {
	svc, store, getter := newCreateTestService(t)
	svc.supportsASC3 = func() bool { return true }
	server, err := svc.Create(context.Background(), CreateServerRequest{Address: "10.43.0.1", Mask: "24", ListenPort: 52043, Mode: ModeAWG31})
	if err != nil {
		t.Fatal(err)
	}
	hp := ascMap(t, server.ASC)["header-protection-key"]
	if hp == nil {
		t.Fatalf("ASC после создания: %s", server.ASC)
	}
	edit := json.RawMessage(`{"jc":77,"jmin":64,"jmax":256,"s1":15,"s2":16,"s3":17,"s4":18,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004","i1":"SIG"}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, edit); err != nil {
		t.Fatal(err)
	}
	sv, _ := store.GetManagedServerByID(server.InterfaceName)
	asc := ascMap(t, sv.ASC)
	if _, sig := asc["i1"]; sig || asc["jc"] != 77.0 || asc["header-protection-key"] != hp {
		t.Fatalf("ASC в записи после правки: %s", sv.ASC)
	}

	// Сверка после записи не читается — ErrASCUnverified.
	reads := 0
	getter.rcHook = func() error {
		if reads++; reads > 1 { // первое чтение — ASC3Fields до записи
			return errors.New("rci down")
		}
		return nil
	}
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, edit); !errors.Is(err, ErrASCUnverified) {
		t.Fatalf("err = %v, want ErrASCUnverified", err)
	}
	if sv, _ = store.GetManagedServerByID(server.InterfaceName); len(sv.ASC) != 0 {
		t.Fatalf("в записи остался непроверенный ASC: %s", sv.ASC)
	}
}

// Исход записи ASC неизвестен или она отвергнута, а роутер читается — в записи
// то, что на роутере, а не пусто: годные параметры терять незачем.
func TestASCWriteFailure_RecordFollowsRouter(t *testing.T) {
	sv := driftedServer(storedASC31)
	router := map[string]string{"jc": "4", "jmin": "10", "jmax": "50", "s1": "15", "s2": "25", "s3": "35", "s4": "45",
		"h1": "5", "h2": "6", "h3": "7", "h4": "8", "header-protection-key": "HPKEY-router"}
	edit := strings.Replace(storedASC31, "HPKEY-test", "HPKEY-edit", 1)
	for name, act := range map[string]func(*Service){
		"правка": func(s *Service) {
			err := s.SetASCParams(context.Background(), "Wireguard0", json.RawMessage(edit))
			if !errors.Is(err, ErrASCNotApplied) {
				t.Fatalf("err = %v", err)
			}
		},
		"мерж бэкапа": func(s *Service) {
			out := s.Restore(context.Background(), []ManagedServerExport{driftedServer(edit)}, RestoreOptions{})
			if out[0].Action != "failed" {
				t.Fatalf("итог: %+v", out)
			}
		},
	} {
		t.Run(name, func(t *testing.T) {
			s, store, getter, poster, _ := newDriftService(t, map[string]restoreLiveEntry{"Wireguard0": {
				Present: true, Address: "10.40.0.1", PublicKey: mustDerivePublicKey(t, sv.PrivateKey),
			}}, sv)
			getter.asc = map[string]map[string]string{"Wireguard0": router}
			poster.onPost = nil // роутер принял запись, но ничего не применил
			act(s)
			got, _ := store.GetManagedServerByID("Wireguard0")
			if asc := ascMap(t, got.ASC); asc["header-protection-key"] != "HPKEY-router" {
				t.Errorf("в записи %s, на роутере HPKEY-router", got.ASC)
			}
		})
	}
}

// Отмена запроса срывает сверку — запись всё равно приводится к роутеру.
func TestResyncASC_SurvivesCancelledRequest(t *testing.T) {
	sv := driftedServer(`{"jc":9}`)
	s, store, getter, _, _ := newDriftService(t, map[string]restoreLiveEntry{"Wireguard0": {
		Present: true, PublicKey: mustDerivePublicKey(t, sv.PrivateKey),
	}}, sv)
	getter.honorCtx = true
	getter.asc = map[string]map[string]string{"Wireguard0": {"jc": "4", "jmin": "10", "jmax": "50", "s1": "15", "s2": "25",
		"s3": "35", "s4": "45", "h1": "5", "h2": "6", "h3": "7", "h4": "8"}}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	s.resyncASC(ctx, sv)
	got, _ := store.GetManagedServerByID("Wireguard0")
	if ascMap(t, got.ASC)["jc"] != 4.0 {
		t.Errorf("в записи %s", got.ASC)
	}
}

// ASC сняли мимо панели или его и не было — «обфускации нет» записывается,
// только если остальная конфигурация сервера на месте: на загрузке роутер мог
// применить её ещё не целиком.
func TestMigrateServerASC_NoASCOnRouter(t *testing.T) {
	const (
		addr = `"ip":{"address":{"address":"10.40.0.1","mask":"255.255.255.0"}}`
		port = `"listen-port":{"port":51830}`
		peer = `"peer":[{"key":"PEER-1"}]`
	)
	for name, tc := range map[string]struct {
		rc       string
		complete bool
	}{
		"конфигурация целиком": {`{` + addr + `,"wireguard":{` + port + `,` + peer + `}}`, true},
		"пиров ещё нет":        {`{` + addr + `,"wireguard":{` + port + `}}`, false},
		"порта ещё нет":        {`{` + addr + `,"wireguard":{` + peer + `}}`, false},
		"адреса ещё нет":       {`{"wireguard":{` + port + `,` + peer + `}}`, false},
		"пусто":                {`{}`, false},
	} {
		for _, stored := range []string{"", storedASC31} {
			t.Run(name+"/в записи "+stored, func(t *testing.T) {
				sv := driftedServer(stored)
				sv.Peers = []storage.ManagedPeer{{PublicKey: "PEER-1", TunnelIP: "10.40.0.2/32"}}
				s, store, _, _, _ := newDriftService(t, map[string]restoreLiveEntry{"Wireguard0": {
					Present: true, PublicKey: mustDerivePublicKey(t, sv.PrivateKey), RC: tc.rc,
				}}, sv)
				s.MigrateServerASC(context.Background())
				got, _ := store.GetManagedServerByID("Wireguard0")
				if tc.complete {
					if len(got.ASC) == 0 || !isASCDisabledRaw(got.ASC) {
						t.Errorf("в записи %q, на роутере обфускации нет", got.ASC)
					}
				} else if len(got.ASC) == 0 != (stored == "") || len(got.ASC) > 0 && ascMap(t, got.ASC)["jc"] != 4.0 {
					t.Errorf("неполная конфигурация изменила запись: %q", got.ASC)
				}
			})
		}
	}
}

// Параметры те же, но записаны иначе (числа и строки, опущенные нули) — файл
// настроек не переписывается.
func TestMigrateServerASC_SameParamsNoWrite(t *testing.T) {
	sv := driftedServer(`{"jc":4,"jmin":10,"jmax":50,"s1":15,"s2":25,"h1":"5","h2":"6","h3":"7","h4":"8"}`)
	s, store, getter, _, _ := newDriftService(t, map[string]restoreLiveEntry{"Wireguard0": {
		Present: true, PublicKey: mustDerivePublicKey(t, sv.PrivateKey),
	}}, sv)
	getter.asc = map[string]map[string]string{"Wireguard0": {"jc": "4", "jmin": "10", "jmax": "50", "s1": "15", "s2": "25",
		"h1": "5", "h2": "6", "h3": "7", "h4": "8", "random-trailers": "0"}}
	before, _ := store.GetManagedServerByID("Wireguard0")
	s.MigrateServerASC(context.Background())
	after, _ := store.GetManagedServerByID("Wireguard0")
	if string(before.ASC) != string(after.ASC) {
		t.Errorf("запись переписана: %s → %s", before.ASC, after.ASC)
	}
}

// Правка пользователя между чтением роутера и записью не затирается прежним.
func TestMigrateServerASC_KeepsConcurrentEdit(t *testing.T) {
	sv := driftedServer(`{"jc":9}`)
	s, store, getter, _, _ := newDriftService(t, map[string]restoreLiveEntry{"Wireguard0": {
		Present: true, PublicKey: mustDerivePublicKey(t, sv.PrivateKey),
	}}, sv)
	getter.asc = map[string]map[string]string{"Wireguard0": {"jc": "4", "jmin": "10", "jmax": "50", "s1": "15", "s2": "25",
		"s3": "35", "s4": "45", "h1": "5", "h2": "6", "h3": "7", "h4": "8"}}
	getter.onRC = func() {
		if err := s.storeASC("Wireguard0", json.RawMessage(storedASC31)); err != nil {
			t.Error(err)
		}
	}
	s.MigrateServerASC(context.Background())
	if got, _ := store.GetManagedServerByID("Wireguard0"); ascMap(t, got.ASC)["header-protection-key"] != "HPKEY-test" {
		t.Errorf("правка затёрта: %s", got.ASC)
	}
}

// Сервер старше поля: ASC дочитывается с роутера; изменённый мимо панели —
// обновляется. Чужой интерфейс под
// тем же именем (сброс NDMS и новый сервер в веб-морде) — не наш ASC.
func TestMigrateServerASC(t *testing.T) {
	// 5.01: чтение ASC отдаёт и поля I1–I5.
	ndmsinfo.Reset()
	t.Cleanup(ndmsinfo.Reset)
	sys := query.NewSystemInfoStore(nil, nil)
	sys.Adopt(ndms.Version{Release: "5.01.C.6.0-0"}, "test")
	if err := ndmsinfo.Init(context.Background(), sys, time.Second); err != nil {
		t.Fatal(err)
	}
	own := driftedServer("")
	foreign := driftedServer("")
	foreign.InterfaceName, foreign.PrivateKey, foreign.ListenPort = "Wireguard1", validPrivateKey(3), 51831
	gone := driftedServer("")
	gone.InterfaceName, gone.PrivateKey, gone.ListenPort = "Wireguard2", validPrivateKey(4), 51832
	filled := driftedServer(`{"jc":9}`)
	filled.InterfaceName, filled.PrivateKey, filled.ListenPort = "Wireguard3", validPrivateKey(5), 51833
	s, store, getter, _, _ := newDriftService(t, map[string]restoreLiveEntry{
		"Wireguard0": {Present: true, PublicKey: mustDerivePublicKey(t, own.PrivateKey)},
		"Wireguard1": {Present: true, PublicKey: "ANOTHER"},
		"Wireguard3": {Present: true, PublicKey: mustDerivePublicKey(t, filled.PrivateKey)},
	}, own, foreign, gone, filled)
	router := map[string]string{"jc": "4", "jmin": "10", "jmax": "50", "s1": "15", "s2": "25", "s3": "35", "s4": "45",
		"h1": "5", "h2": "6", "h3": "7", "h4": "8", "i1": "SIG", "header-protection-key": "HPKEY-test"}
	getter.asc = map[string]map[string]string{"Wireguard0": router, "Wireguard1": router, "Wireguard3": router}

	getter.rcErr = errors.New("rci down")
	s.MigrateServerASC(context.Background())
	if sv, _ := store.GetManagedServerByID("Wireguard0"); len(sv.ASC) != 0 {
		t.Fatalf("роутер не прочитан, а ASC записан: %s", sv.ASC)
	}

	getter.rcErr = nil
	s.MigrateServerASC(context.Background())
	sv, _ := store.GetManagedServerByID("Wireguard0")
	asc := ascMap(t, sv.ASC)
	if _, sig := asc["i1"]; sig || asc["jc"] != 4.0 || asc["header-protection-key"] != "HPKEY-test" {
		t.Fatalf("Wireguard0: %s", sv.ASC)
	}
	for _, id := range []string{"Wireguard1", "Wireguard2"} {
		if sv, _ := store.GetManagedServerByID(id); len(sv.ASC) != 0 {
			t.Errorf("%s: чужой или отсутствующий интерфейс дал ASC %s", id, sv.ASC)
		}
	}
	if sv, _ := store.GetManagedServerByID("Wireguard3"); ascMap(t, sv.ASC)["jc"] != 4.0 {
		t.Errorf("ASC, изменённый мимо панели, не обновлён: %s", sv.ASC)
	}
}

// Ключ защиты заголовков не уходит в текст ошибки «не применено», а с ним —
// в журнал, ответ API и MCP.
func TestASCNotApplied_ErrorHasNoValues(t *testing.T) {
	svc, _, getter := newCreateTestService(t)
	svc.supportsASC3 = func() bool { return true }
	log := &recAppLog{}
	svc.appLog = logging.NewScopedLogger(log, logging.GroupServer, logging.SubManaged)
	server, err := svc.Create(context.Background(), CreateServerRequest{Address: "10.43.0.1", Mask: "24", ListenPort: 52043, Mode: ModeAWG31})
	if err != nil {
		t.Fatal(err)
	}
	// Роутер принял запись, но ничего не применил.
	svc.transport.(*recordingPoster).onPost = nil
	getter.mu.Lock()
	getter.asc[server.InterfaceName] = map[string]string{"jc": "1", "header-protection-key": "HPKEY-router"}
	getter.mu.Unlock()
	err = svc.SetASCParams(context.Background(), server.InterfaceName, json.RawMessage(storedASC31))
	if !errors.Is(err, ErrASCNotApplied) {
		t.Fatalf("err = %v, want ErrASCNotApplied", err)
	}
	text := err.Error() + strings.Join(log.entries, "\n")
	if strings.Contains(text, "HPKEY") {
		t.Fatalf("ключ защиты заголовков в тексте: %s", text)
	}
	if !strings.Contains(err.Error(), "header-protection-key") {
		t.Fatalf("не названо несовпавшее поле: %v", err)
	}
}

// Конфигурацию роутера сохранили мимо панели: ASC в записи догоняет роутер, хотя
// дерево rc уже в кэше, а хука о смене ASC нет. Пока идёт восстановление или
// правка пиров, сверка ждёт — одна, сколько бы сохранений ни было.
func TestSyncServerASC_ForeignSave(t *testing.T) {
	sv := driftedServer(`{"jc":9}`)
	s, store, getter, _, _ := newDriftService(t, map[string]restoreLiveEntry{"Wireguard0": {
		Present: true, PublicKey: mustDerivePublicKey(t, sv.PrivateKey),
	}}, sv)
	router := func(jc string) {
		getter.asc = map[string]map[string]string{"Wireguard0": {"jc": jc, "jmin": "10", "jmax": "50", "s1": "15", "s2": "25",
			"s3": "35", "s4": "45", "h1": "5", "h2": "6", "h3": "7", "h4": "8"}}
	}
	router("4")
	s.MigrateServerASC(context.Background()) // дерево rc — в кэше
	router("5")
	reads := 0
	getter.onRC = func() {
		reads++
		if !s.PeerSubnetsLocked() {
			t.Error("сверка без блокировки: увидит недовосстановленный сервер")
		}
	}

	unlock := s.LockPeerSubnets()
	done := make(chan struct{})
	go func() { s.SyncServerASC(context.Background()); close(done) }()
	eventually(t, "сверка ждёт блокировку", s.ascWaiting.Load)
	s.SyncServerASC(context.Background()) // вторая слилась с ждущей: не виснет
	unlock()
	<-done
	if got, _ := store.GetManagedServerByID("Wireguard0"); ascMap(t, got.ASC)["jc"] != 5.0 {
		t.Errorf("в записи прежний ASC: %s", got.ASC)
	}
	if reads != 1 {
		t.Errorf("чтений конфигурации %d, нужно 1", reads)
	}

	router("6")
	s.SyncServerASC(context.Background()) // сверка не одноразовая
	if got, _ := store.GetManagedServerByID("Wireguard0"); ascMap(t, got.ASC)["jc"] != 6.0 {
		t.Errorf("вторая сверка не прошла: %s", got.ASC)
	}
}
