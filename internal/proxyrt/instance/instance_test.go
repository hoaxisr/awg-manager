package instance

import (
	"context"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/proxyrt"
	"github.com/hoaxisr/awg-manager/internal/proxyrt/roles"
)

// recordRole — роль, отдающая пустую декларацию и запоминающая конфиги,
// с которыми её звали.
type recordRole struct {
	mu   sync.Mutex
	cfgs []any
}

func (r *recordRole) Resources(_ proxyrt.Intent, cfg any, _ proxyrt.Observations) []proxyrt.Resource {
	r.mu.Lock()
	r.cfgs = append(r.cfgs, cfg)
	r.mu.Unlock()
	return nil
}

// snapshot — копия запомненного под мьютексом: пишет горутина воркера, читает
// горутина теста.
func (r *recordRole) snapshot() []any {
	r.mu.Lock()
	defer r.mu.Unlock()
	return append([]any(nil), r.cfgs...)
}

type memJournal struct {
	mu    sync.Mutex
	lines []string
}

func (m *memJournal) Info(action, target, message string) {
	m.mu.Lock()
	m.lines = append(m.lines, "I:"+action+":"+message)
	m.mu.Unlock()
}

func (m *memJournal) Warn(action, target, message string) {
	m.mu.Lock()
	m.lines = append(m.lines, "W:"+action+":"+message)
	m.mu.Unlock()
}

func (m *memJournal) count() int {
	m.mu.Lock()
	defer m.mu.Unlock()
	return len(m.lines)
}

func contextWithCancel() (context.Context, context.CancelFunc) {
	return context.WithCancel(context.Background())
}

// waitFor — поллинг условия со сроком: тест, который «висит», обязан упасть сам.
func waitFor(t *testing.T, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for {
		if cond() {
			return
		}
		if time.Now().After(deadline) {
			t.Fatal("условие не наступило за 10 с")
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func TestCfgReadPerRunNotAtConstruction(t *testing.T) {
	// Конфиг живёт у писателя (план 5) и меняется между прогонами; движковый
	// Reconciler держит cfg константой — обёртка обязана перечитывать.
	// current — под мьютексом (M-1 ревью-2): воркер читает Cfg() из своей
	// горутины (движок зовёт Resources дважды за проход), и голая запись из
	// теста честно валит -race.
	role := &recordRole{}
	var mu sync.Mutex
	current := "v1"
	setCfg := func(v string) { mu.Lock(); current = v; mu.Unlock() }
	getCfg := func() any { mu.Lock(); defer mu.Unlock(); return current }
	j := &memJournal{}
	inst := New(Config{
		ID: "i1", Role: role,
		Cfg:     getCfg,
		Intent:  func() proxyrt.Intent { return proxyrt.IntentEnabled },
		States:  proxyrt.NewStateStore(nil, nil),
		Journal: j,
	})
	ctx, cancel := contextWithCancel()
	defer cancel()
	inst.Start(ctx)
	inst.Post(proxyrt.EventBoot)
	waitFor(t, func() bool { return len(role.snapshot()) >= 1 })

	setCfg("v2")
	inst.Post(proxyrt.EventIntentChanged)
	waitFor(t, func() bool {
		cfgs := role.snapshot()
		return len(cfgs) > 0 && cfgs[len(cfgs)-1] == "v2"
	})
	inst.Stop()
}

// TestCfgSnapshotOncePerRun — конфиг снимается РОВНО раз в прогон.
//
// Движок держит состав ресурсов стабильным для пары (intent, cfg) на всём
// прогоне: проверку дублей ID он делает по ПЕРВОМУ списку, а Plan и Apply
// работают по второму (reconcile.go). Обёртка, перечитывающая Cfg() на каждый
// Resources, отдавала бы разные списки, смени писатель конфиг посреди прохода.
// Единственный per-run-хук движка — замыкание intent, там снимок и берётся.
func TestCfgSnapshotOncePerRun(t *testing.T) {
	role := &recordRole{}
	var cfgCalls atomic.Int32
	j := &memJournal{}
	inst := New(Config{ID: "i1", Role: role,
		Cfg:     func() any { cfgCalls.Add(1); return "v1" },
		Intent:  func() proxyrt.Intent { return proxyrt.IntentEnabled },
		States:  proxyrt.NewStateStore(nil, nil),
		Journal: j,
	})
	ctx, cancel := contextWithCancel()
	defer cancel()
	inst.Start(ctx)
	inst.Post(proxyrt.EventBoot)
	waitFor(t, func() bool { return j.count() >= 1 })
	inst.Stop() // терминален и ждёт горутину воркера: числа окончательные

	// Проверка не вырождена только пока движок зовёт Resources несколько раз
	// за прогон — иначе «один снимок» выполнялось бы само собой.
	if calls := len(role.snapshot()); calls < 2 {
		t.Fatalf("движок звал Resources %d раз — проверке нечего ловить", calls)
	}
	if got := cfgCalls.Load(); got != 1 {
		t.Fatalf("на один прогон обязан быть один снимок конфига, снят %d раз", got)
	}
}

func TestOneJournalLinePerReconcile(t *testing.T) {
	role := &recordRole{}
	j := &memJournal{}
	inst := New(Config{ID: "i1", Role: role,
		Cfg:     func() any { return nil },
		Intent:  func() proxyrt.Intent { return proxyrt.IntentEnabled },
		States:  proxyrt.NewStateStore(nil, nil),
		Journal: j,
	})
	ctx, cancel := contextWithCancel()
	defer cancel()
	inst.Start(ctx)
	inst.Post(proxyrt.EventBoot)
	waitFor(t, func() bool { return j.count() >= 1 })
	// Stop терминален и дожидается горутины воркера, так что после него число
	// строк окончательное. Событие было одно, прогон один — строка обязана
	// быть РОВНО одна: запас «не больше двух» съедал всю проверку, и мутация
	// «писать в журнал дважды» проходила незамеченной. Начальный прогон
	// воркер не делает (worker.go: прогон только по будильнику), отменённый
	// прогон не публикуется и не пишет.
	inst.Stop()
	if j.count() != 1 {
		t.Fatalf("на один прогон обязана быть одна строка (§8), получили %d: %v", j.count(), j.lines)
	}
}

func TestSummarize(t *testing.T) {
	res := proxyrt.Result{
		Steps: []proxyrt.Step{{Resource: "ndms_address", Op: "set-address", Reason: "адрес не тот"}},
		States: []proxyrt.ResourceState{
			{ID: "process", Status: proxyrt.StatusOK},
			{ID: "ndms_address", Status: proxyrt.StatusFailed, Error: "rci отказал"},
			{ID: "ndms_admin_state", Status: proxyrt.StatusBlocked},
			{ID: "nat_rules", Status: proxyrt.StatusUnknown, Error: "провайдер не ответил"},
		},
		Passes: 2,
	}
	// RT26: строка сверяется ЦЕЛИКОМ, а не по подстрокам. Поиск «проход» и
	// «failed» не различал ни числа (`Passes=0` проходил зелёным), ни состав
	// отказавших — а сводка и есть то единственное, что о прогоне остаётся в
	// журнале. Blocked в список отказов НЕ входит намеренно: заблокированный
	// ресурс ждёт чужого шага, это не отказ. Unknown — входит: наблюдение не
	// состоялось, и молчать об этом нельзя (ветка нашлась ревью — без
	// Unknown в фикстуре её выпил из условия был зелёным).
	line := Summarize(res, proxyrt.PhaseFailed)
	want := "фаза failed, проходов 2, шагов 1; ndms_address: failed (rci отказал); " +
		"nat_rules: unknown (провайдер не ответил)"
	if line != want {
		t.Fatalf("сводка:\n%s\nждали:\n%s", line, want)
	}
}

func TestSweepLabelsAndDeclaredNames(t *testing.T) {
	labels := SweepLabels()
	if len(labels) != 3 {
		t.Fatalf("меток три (сервер WG, сервер raw, клиент-префикс): %v", labels)
	}
	names := DeclaredNDMSNames([]NDMSNamed{
		roles.WdttServerConfig{NdmsIface: "OpkgTun17", RawNdmsIface: "OpkgTun19"},
		// ВЫКЛЮЧЕННЫЙ клиент тоже объявляет свои имена: sweep не сносит
		// ресурсы disabled-инстансов (спека §4.2).
		roles.WdttClientConfig{Mode: "raw", NdmsIface: "OpkgTun18"},
		roles.FreeTurnClientConfig{}, // NDMS-имён не имеет
	})
	for _, want := range []string{"OpkgTun17", "OpkgTun19", "OpkgTun18"} {
		if !names[want] {
			t.Fatalf("ведомость потеряла %s: %v", want, names)
		}
	}
	if len(names) != 3 {
		t.Fatalf("лишние имена: %v", names)
	}
}

// Все четыре конфига ролей обязаны объявлять свои NDMS-имена САМИ. Тип, который
// метод не объявил, в ведомость не попадёт — но и не соберётся: это и есть
// защита от «нового конфига, о котором ведомость не знает». Пример отказа
// сборки:
//
//	type новыйКонфиг struct{}
//	DeclaredNDMSNames([]NDMSNamed{новыйКонфиг{}})
//	// cannot use новыйКонфиг{} … as NDMSNamed value … missing method NDMSNames
var (
	_ NDMSNamed = roles.WdttClientConfig{}
	_ NDMSNamed = roles.WdttServerConfig{}
	_ NDMSNamed = roles.FreeTurnClientConfig{}
	_ NDMSNamed = roles.FreeTurnServerConfig{}
)

func TestDeclaredNDMSNamesPointerConfigSameAsValue(t *testing.T) {
	// Указатель на конфиг обязан дать ТЕ ЖЕ имена, что значение: старая
	// ведомость на []any молча роняла указатель, и sweeper сносил живой
	// интерфейс. Методы на значении — метод-сет *T их включает, поэтому
	// расхождение здесь означало бы, что кто-то завёл метод на указателе.
	val := roles.WdttServerConfig{NdmsIface: "OpkgTun17", RawNdmsIface: "OpkgTun19"}
	byValue := DeclaredNDMSNames([]NDMSNamed{val})
	byPointer := DeclaredNDMSNames([]NDMSNamed{&val})
	if len(byPointer) != len(byValue) {
		t.Fatalf("указатель дал другую ведомость: %v против %v", byPointer, byValue)
	}
	for name := range byValue {
		if !byPointer[name] {
			t.Fatalf("указатель потерял %s: %v", name, byPointer)
		}
	}
	cli := roles.WdttClientConfig{Mode: "raw", NdmsIface: "OpkgTun18"}
	if names := DeclaredNDMSNames([]NDMSNamed{&cli}); !names["OpkgTun18"] {
		t.Fatalf("указатель на клиента потерял имя: %v", names)
	}
}

// resettableRole — роль с процессом. Сброс паузы повторного старта обязан
// доезжать от инстанса до роли, иначе единая точка правки записи снимает её «в
// никуда».
type resettableRole struct {
	recordRole
	resets atomic.Int32
}

func (r *resettableRole) ResetStartBackoff() { r.resets.Add(1) }

func TestResetStartBackoffReachesRole(t *testing.T) {
	role := &resettableRole{}
	inst := New(Config{ID: "i1", Role: role,
		Cfg:     func() any { return nil },
		Intent:  func() proxyrt.Intent { return proxyrt.IntentEnabled },
		States:  proxyrt.NewStateStore(nil, nil),
		Journal: &memJournal{},
	})
	inst.ResetStartBackoff()
	inst.ResetStartBackoff()
	if got := role.resets.Load(); got != 2 {
		t.Fatalf("сбросов дошло до роли %d, ожидали 2", got)
	}
}

// Роль без процесса паузы не имеет: сбрасывать нечего, и это тихий no-op, а не
// паника — иначе единая точка правки записи роняла бы демон на такой роли.
func TestResetStartBackoffOnRoleWithoutProcess(t *testing.T) {
	inst := New(Config{ID: "i1", Role: &recordRole{},
		Cfg:     func() any { return nil },
		Intent:  func() proxyrt.Intent { return proxyrt.IntentEnabled },
		States:  proxyrt.NewStateStore(nil, nil),
		Journal: &memJournal{},
	})
	inst.ResetStartBackoff()
}

// RT24: прогон обязан опубликовать состояние в StateStore.
//
// Удаление `States.Update` из onState проходило зелёным, а его цена двойная:
// статус в API слепнет (карточка инстанса показывает прочерк навсегда), и
// `WaitDisabled` при Delete висит полный таймаут — он ждёт публикации фазы,
// которой уже никто не делает.
func TestOnState_PublishesToStateStore(t *testing.T) {
	states := proxyrt.NewStateStore(nil, nil)
	inst := New(Config{ID: "i1", Role: &recordRole{},
		Cfg:     func() any { return nil },
		Intent:  func() proxyrt.Intent { return proxyrt.IntentEnabled },
		States:  states,
		Journal: &memJournal{},
	})
	ctx, cancel := contextWithCancel()
	defer cancel()
	inst.Start(ctx)
	inst.Post(proxyrt.EventBoot)
	defer inst.Stop()

	waitFor(t, func() bool { _, ok := states.Get("i1"); return ok })
}

// RT25: тяжесть записи в журнале следует фазе.
//
// Безусловный Info проходил зелёным: в журнале различали только число строк,
// не их вид. Отказавший прогон, записанный как Info, теряется среди штатных —
// а это ровно та строка, ради которой в журнал и смотрят.
func TestOnState_SeverityFollowsPhase(t *testing.T) {
	for _, tc := range []struct {
		phase  proxyrt.Phase
		prefix string
	}{
		{proxyrt.PhaseSettled, "I:"},
		{proxyrt.PhaseFailed, "W:"},
		{proxyrt.PhaseStuck, "W:"},
	} {
		j := &memJournal{}
		inst := New(Config{ID: "i1", Role: &recordRole{},
			Cfg:     func() any { return nil },
			Intent:  func() proxyrt.Intent { return proxyrt.IntentEnabled },
			States:  proxyrt.NewStateStore(nil, nil),
			Journal: j,
		})
		inst.onState(proxyrt.Result{}, tc.phase)
		j.mu.Lock()
		lines := append([]string(nil), j.lines...)
		j.mu.Unlock()
		if len(lines) != 1 || !strings.HasPrefix(lines[0], tc.prefix) {
			t.Fatalf("фаза %s: ждали строку %s…, получили %v", tc.phase, tc.prefix, lines)
		}
	}
}

type restartableRole struct {
	recordRole
	reasons []string
}

func (r *restartableRole) RequestRestart(reason string) { r.reasons = append(r.reasons, reason) }

// Роль без процесса перезапуск не умеет: Restart обязан это сказать (ручка
// отвечает 409), а не делать вид, что запрос принят.
func TestRestartReachesRoleOrReportsUnsupported(t *testing.T) {
	newInst := func(role proxyrt.Role) *Instance {
		return New(Config{ID: "i1", Role: role,
			Cfg:     func() any { return nil },
			Intent:  func() proxyrt.Intent { return proxyrt.IntentEnabled },
			States:  proxyrt.NewStateStore(nil, nil),
			Journal: &memJournal{},
		})
	}
	role := &restartableRole{}
	if !newInst(role).Restart("запрос") || len(role.reasons) != 1 || role.reasons[0] != "запрос" {
		t.Fatalf("перезапуск не дошёл до роли: %v", role.reasons)
	}
	if newInst(&recordRole{}).Restart("запрос") {
		t.Fatal("роль без RestartRequester: Restart обязан вернуть false")
	}
}
