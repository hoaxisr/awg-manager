package main

import (
	"context"
	"errors"
	"path/filepath"
	"slices"
	"strconv"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/opkgtun"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// mipsCeiling — потолок прошивки mips. Берётся из канонической карты, а не
// числом, и по имени архитектуры, а не от runtime.GOARCH: тест не должен
// зависеть от машины, на которой его запустили.
func mipsCeiling(t *testing.T) int {
	t.Helper()
	return opkgtun.Ceiling("mipsle")
}

// occEnv — окружение формулы занятости: хранилище AWG-туннелей и настройки;
// живая половина и записи NDMS подставляются фейками.
type occEnv struct {
	dir      string
	awg      *storage.AWGTunnelStore
	settings *storage.SettingsStore
}

func newOccEnv(t *testing.T) *occEnv {
	t.Helper()
	dir := t.TempDir()
	awgDir := filepath.Join(dir, "tunnels")
	settings := storage.NewSettingsStore(dir)
	if _, err := settings.Load(); err != nil {
		t.Fatalf("settings.Load: %v", err)
	}
	return &occEnv{
		dir:      dir,
		awg:      storage.NewAWGTunnelStoreWithLockDir(awgDir, filepath.Join(dir, "lock")),
		settings: settings,
	}
}

func noNDMSPins(context.Context) (map[int]string, error) { return nil, nil }

// pool — БОЕВОЙ состав источников поверх потолка mips.
func (e *occEnv) pool(t *testing.T, live map[int]bool, ndmsPins func(context.Context) (map[int]string, error)) *opkgtun.Pool {
	t.Helper()
	return opkgtun.NewPool(mipsCeiling(t), e.owners(live, ndmsPins).all()...)
}

// owners — БОЕВОЙ состав поставщиков: настоящие записи туннелей, запись режима
// роутера и сторонние отметки, плюс две подставленные половины, зависящие от
// роутера. Состав собирает прод-функция, иначе проверялся бы не он.
func (e *occEnv) owners(live map[int]bool, ndmsPins func(context.Context) (map[int]string, error)) opkgTunOwners {
	ndms := opkgtun.Source{Name: "записи NDMS", Read: func(ctx context.Context) (opkgtun.Taken, error) {
		pins, err := ndmsPins(ctx)
		if err != nil {
			return nil, err
		}
		out := make(opkgtun.Taken, len(pins))
		for idx, name := range pins {
			out[idx] = opkgtun.AnonHolder(name)
		}
		return out, nil
	}}
	liveSrc := opkgtun.Source{Name: "живые интерфейсы", Read: func(context.Context) (opkgtun.Taken, error) {
		out := make(opkgtun.Taken, len(live))
		for idx := range live {
			out[idx] = opkgtun.LiveHolder(idx)
		}
		return out, nil
	}}
	return newOpkgTunOwners(ndms, liveSrc, e.awg, e.settings, nil)
}

type numberReq struct {
	key     string
	pinned  int
	havePin bool
}

// reserveAll — все заявки ОДНОЙ резервацией. Резервация закрывается сразу:
// номера держит либо занятость источников, либо ничего — тестам нужен ИСХОД
// выбора, а не удержание.
func reserveAll(pool *opkgtun.Pool, want []numberReq) ([]int, error) {
	reqs := make([]opkgtun.Request, 0, len(want))
	for _, w := range want {
		self := opkgtun.TunnelHolder(w.key, "")
		if w.havePin {
			reqs = append(reqs, opkgtun.WantPinned(self, w.pinned))
			continue
		}
		reqs = append(reqs, opkgtun.Want(self))
	}
	res, err := pool.Reserve(context.Background(), reqs...)
	if err != nil {
		return nil, err
	}
	defer res.Close()
	return res.Numbers(), nil
}

// manyReqs — n беспиновых заявок разных владельцев. Пул выдаёт «всё или
// ничего», поэтому n — ровно число СВОБОДНЫХ номеров: окно mips это 2..16,
// минус один занятый.
func manyReqs(n int) []numberReq {
	out := make([]numberReq, 0, n)
	for i := 0; i < n; i++ {
		out = append(out, numberReq{key: "req-" + strconv.Itoa(i)})
	}
	return out
}

// Ф1: запись AWG-туннеля держит номер с момента СОЗДАНИЯ, интерфейс появится
// только при первом включении. Без этого поставщика другой проситель занял бы
// номер выключенного туннеля, а первое же его включение усыновило бы чужой
// интерфейс по номеру.
func TestNumberRespectsAwgRecordWithoutLiveInterface(t *testing.T) {
	e := newOccEnv(t)
	if err := e.awg.Create(&storage.AWGTunnel{ID: "awg12", Name: "vpn", Backend: "kernel"}); err != nil {
		t.Fatalf("awg.Create: %v", err)
	}
	nums, err := reserveAll(e.pool(t, nil, noNDMSPins), manyReqs(14))
	if err != nil {
		t.Fatal(err)
	}
	if slices.Contains(nums, 12) {
		t.Fatalf("выдан номер записи AWG-туннеля без живого интерфейса: %v", nums)
	}
}

// nativewg живёт как Wireguard<N> и OpkgTun не создаёт: его идентификатор
// пула номеров не отнимает.
func TestNumberIgnoresNativeWGRecord(t *testing.T) {
	e := newOccEnv(t)
	if err := e.awg.Create(&storage.AWGTunnel{ID: "awg5", Name: "nwg", Backend: "nativewg"}); err != nil {
		t.Fatalf("awg.Create: %v", err)
	}
	got, err := reserveAll(e.pool(t, nil, noNDMSPins), []numberReq{{key: "x", pinned: 5, havePin: true}})
	if err != nil {
		t.Fatalf("Reserve: %v", err)
	}
	if got[0] != 5 {
		t.Fatalf("nativewg-запись отняла номер: got %d, want 5", got[0])
	}
}

// Резерв 0..1 — правило ВЫДАЧИ нового номера, а не владения: владелец, занявший
// OpkgTun0 на прошлых версиях, обязан его удержать. Переезд переименовал бы
// интерфейс, а его имя стоит в permit'ах политики пользователя.
func TestNumberKeepsPinBelowIssueRange(t *testing.T) {
	e := newOccEnv(t)
	got, err := reserveAll(e.pool(t, nil, noNDMSPins), []numberReq{{key: "x", pinned: 0, havePin: true}})
	if err != nil {
		t.Fatalf("Reserve: %v", err)
	}
	if got[0] != 0 {
		t.Fatalf("выдан %d: пин OpkgTun0 перепинован, permit'ы пользователя повиснут", got[0])
	}
}

// Запись NDMS без устройства в /sys держит номер: `ip link del opkgtunN`
// оставляет её живой со state error, и выданный по ней номер отдал бы
// интерфейс с чужой записью.
func TestNumberRespectsNdmsRecordPin(t *testing.T) {
	e := newOccEnv(t)
	pool := e.pool(t, nil, func(context.Context) (map[int]string, error) {
		return map[int]string{9: "запись NDMS OpkgTun9"}, nil
	})
	for i := 0; i <= 15; i++ {
		got, err := reserveAll(pool, []numberReq{{key: "owner-" + string(rune('a'+i))}})
		if err != nil {
			break
		}
		if got[0] == 9 {
			t.Fatal("выдан номер, который держит запись NDMS")
		}
	}
}

// Удерживающая запись настроек занимает номер, даже когда интерфейса нет и
// Provisioned=false. Ноль — законный номер режимов роутера.
func TestNumberRespectsSettingsHoldAtZero(t *testing.T) {
	e := newOccEnv(t)
	if err := e.settings.SetOpkgTunState(&storage.OpkgTunState{Mode: "policy-tun", Index: 0}); err != nil {
		t.Fatalf("SetOpkgTunState: %v", err)
	}
	got, err := reserveAll(e.pool(t, nil, noNDMSPins), []numberReq{{key: "x"}})
	if err != nil {
		t.Fatalf("Reserve: %v", err)
	}
	if got[0] == 0 {
		t.Fatal("выдан номер, удержанный записью настроек")
	}
}

// Fail-closed: «не смогли посмотреть» обязано быть отказом. Неполная картина
// читается как «номер свободен» — единственное направление ошибки, дающее
// коллизию.
func TestNumberFailsClosedOnOccupancyError(t *testing.T) {
	e := newOccEnv(t)
	pool := e.pool(t, nil, func(context.Context) (map[int]string, error) {
		return nil, errors.New("NDMS недоступен")
	})
	if _, err := reserveAll(pool, []numberReq{{key: "x"}}); err == nil {
		t.Fatal("отказ поставщика занятости обязан отказывать аллокацию")
	}
}

func TestOwners_ForeignMarkHoldsNumber(t *testing.T) {
	e := newOccEnv(t)
	if err := e.settings.MarkForeignInterface("opkgtun12"); err != nil {
		t.Fatal(err)
	}
	res, err := e.pool(t, nil, noNDMSPins).Reserve(context.Background(), opkgtun.WantPinned(opkgtun.TunnelHolder("awg12", "дом"), 12))
	if err != nil {
		t.Fatal(err)
	}
	defer res.Close()
	if res.Numbers()[0] == 12 {
		t.Fatal("номер отмеченного opkgtun12 выдан туннелю")
	}
}

// ownedIndices отдаёт номера ТОЛЬКО наших владельцев (туннели, режим
// роутера): сторонние отметки и анонимы (записи NDMS, живые интерфейсы)
// каталогу маршрутизации не наши (F496).
func TestOwners_OwnedIndicesExcludeForeignAndAnon(t *testing.T) {
	e := newOccEnv(t)
	_ = e.settings.MarkForeignInterface("opkgtun12")
	if err := e.awg.Create(&storage.AWGTunnel{ID: "awg13", Name: "vpn", Backend: "kernel"}); err != nil {
		t.Fatal(err)
	}
	noPins := func(context.Context) (map[int]string, error) {
		return map[int]string{14: "запись NDMS OpkgTun14"}, nil
	}
	got, err := e.owners(map[int]bool{15: true}, noPins).ownedIndices(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if !got[13] || got[12] || got[14] || got[15] {
		t.Fatalf("ownedIndices = %v, ждали только 13", got)
	}
}
