package singbox

import (
	"context"
	"errors"
	"sync"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hoaxisr/awg-manager/internal/testutil"
)

// DelayChecker.Check спавнит горутину на туннель — все они дёргают эти
// моки параллельно. Без mu любой Check на 2+ туннелях с большой
// вероятностью триггерит data race / concurrent map writes (CI словил
// FATAL ровно так).

type fakeDelayPublisher struct {
	mu     sync.Mutex
	events []delayPublishRecord
}

type delayPublishRecord struct {
	name string
	data any
}

func (f *fakeDelayPublisher) Publish(name string, data any) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.events = append(f.events, delayPublishRecord{name, data})
}

// snapshotEvents возвращает копию events под локом — безопасно читать
// после d.Check вернулся, но и в любой момент жизни теста.
func (f *fakeDelayPublisher) snapshotEvents() []delayPublishRecord {
	f.mu.Lock()
	defer f.mu.Unlock()
	out := make([]delayPublishRecord, len(f.events))
	copy(out, f.events)
	return out
}

type fakeClash struct {
	mu      sync.Mutex
	delays  map[string]int
	errs    map[string]error
	seq     map[string][]delayReply
	calls   map[string]int
	lastURL string
	lastTo  time.Duration
}

type delayReply struct {
	delay int
	err   error
}

func (f *fakeClash) TestDelay(_ context.Context, name, url string, timeout time.Duration) (int, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.calls == nil {
		f.calls = map[string]int{}
	}
	f.calls[name]++
	f.lastURL = url
	f.lastTo = timeout
	if seq, ok := f.seq[name]; ok && len(seq) > 0 {
		r := seq[0]
		f.seq[name] = seq[1:]
		return r.delay, r.err
	}
	if err, ok := f.errs[name]; ok {
		return 0, err
	}
	return f.delays[name], nil
}

func TestDelayChecker_CheckOne_Success(t *testing.T) {
	clash := &fakeClash{delays: map[string]int{"A": 42}}
	pub := &fakeDelayPublisher{}
	d := &DelayChecker{
		clash:     clash,
		publisher: pub,
		testURL:   "https://example.com/",
		timeout:   3 * time.Second,
		inflight:  map[string]bool{},
	}
	got, err := d.CheckOne(context.Background(), "A")
	if err != nil {
		t.Fatal(err)
	}
	if got != 42 {
		t.Errorf("delay: %d want 42", got)
	}
	if len(pub.events) != 1 {
		t.Fatalf("events: %d", len(pub.events))
	}
	if pub.events[0].name != "singbox:delay" {
		t.Errorf("event: %s", pub.events[0].name)
	}
}

func TestDelayChecker_CheckOne_Timeout(t *testing.T) {
	clash := &fakeClash{errs: map[string]error{"A": errors.New("timeout")}}
	pub := &fakeDelayPublisher{}
	d := &DelayChecker{
		clash:     clash,
		publisher: pub,
		testURL:   "https://example.com/",
		timeout:   3 * time.Second,
		inflight:  map[string]bool{},
	}
	got, err := d.CheckOne(context.Background(), "A")
	if err != nil {
		t.Fatal(err)
	}
	if got != 0 {
		t.Errorf("timeout delay should be 0, got %d", got)
	}
	if len(pub.events) != 1 {
		t.Fatalf("events: %d", len(pub.events))
	}
}

type fakeDelayLister struct {
	tunnels []TunnelInfo
}

func (f *fakeDelayLister) ListTunnels(ctx context.Context) ([]TunnelInfo, error) {
	return f.tunnels, nil
}
func (f *fakeDelayLister) ListSubActiveTags() []string { return nil }

// combinedListerStub satisfies the extended tunnelLister interface for tests.
type combinedListerStub struct {
	tunnels []TunnelInfo
	subTags []string
}

func (l *combinedListerStub) ListTunnels(ctx context.Context) ([]TunnelInfo, error) {
	return l.tunnels, nil
}
func (l *combinedListerStub) ListSubActiveTags() []string { return l.subTags }

func TestDelayChecker_Check_AllTunnels(t *testing.T) {
	clash := &fakeClash{delays: map[string]int{"A": 10, "B": 20}}
	lister := &fakeDelayLister{tunnels: []TunnelInfo{{Tag: "A"}, {Tag: "B"}}}
	pub := &fakeDelayPublisher{}
	d := &DelayChecker{
		clash: clash, lister: lister, publisher: pub,
		testURL: "u", timeout: time.Second,
		inflight: map[string]bool{},
	}
	d.Check(context.Background())
	if len(pub.events) != 2 {
		t.Errorf("events: %d want 2", len(pub.events))
	}
}

func TestDelayChecker_TicksTunnelsAndSubActiveTags(t *testing.T) {
	clash := &fakeClash{delays: map[string]int{
		"awg-vpn0":         50,
		"sub-AAA-bbbbcccc": 120,
	}}
	lister := &combinedListerStub{
		tunnels: []TunnelInfo{{Tag: "awg-vpn0"}},
		subTags: []string{"sub-AAA-bbbbcccc"},
	}
	pub := &fakeDelayPublisher{}
	dc := NewDelayChecker(clash, lister, pub)
	dc.Check(context.Background())

	if len(pub.events) != 2 {
		t.Fatalf("expected 2 publish events (tunnel + sub-active), got %d", len(pub.events))
	}
	got := map[string]int{}
	for _, e := range pub.events {
		data, _ := e.data.(map[string]any)
		tag, _ := data["tag"].(string)
		delay, _ := data["delay"].(int)
		got[tag] = delay
	}
	if got["awg-vpn0"] != 50 {
		t.Errorf("awg-vpn0 delay = %d, want 50", got["awg-vpn0"])
	}
	if got["sub-AAA-bbbbcccc"] != 120 {
		t.Errorf("sub-AAA-bbbbcccc delay = %d, want 120", got["sub-AAA-bbbbcccc"])
	}
}

func TestDelayChecker_Run_CancelsOnCtx(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		clash := &fakeClash{}
		lister := &fakeDelayLister{}
		pub := &fakeDelayPublisher{}
		d := &DelayChecker{
			clash: clash, lister: lister, publisher: pub,
			interval: 50 * time.Millisecond,
			testURL:  "u", timeout: time.Second,
			inflight: map[string]bool{},
		}
		ctx, cancel := context.WithTimeout(context.Background(), 120*time.Millisecond)
		defer cancel()
		done := make(chan struct{})
		go func() { d.Run(ctx); close(done) }()
		select {
		case <-done:
		case <-time.After(500 * time.Millisecond):
			t.Fatal("Run did not exit on ctx cancel")
		}
	})
}

func TestDelayChecker_CheckOne_RetryThenSuccess(t *testing.T) {
	clash := &fakeClash{
		seq: map[string][]delayReply{
			"A": {
				{delay: 0, err: errors.New("transient timeout")},
				{delay: 77, err: nil},
			},
		},
	}
	pub := &fakeDelayPublisher{}
	d := &DelayChecker{
		clash:     clash,
		publisher: pub,
		testURL:   "https://example.com/",
		timeout:   3 * time.Second,
		inflight:  map[string]bool{},
	}

	got, err := d.CheckOne(context.Background(), "A")
	if err != nil {
		t.Fatal(err)
	}
	if got != 77 {
		t.Errorf("delay after retry: %d want 77", got)
	}
	if len(pub.events) != 1 {
		t.Fatalf("events: %d", len(pub.events))
	}
	if clash.calls["A"] != 2 {
		t.Fatalf("calls: %d want 2", clash.calls["A"])
	}
}

func TestDelayChecker_CheckOne_RetryThenTimeout(t *testing.T) {
	clash := &fakeClash{
		seq: map[string][]delayReply{
			"A": {
				{delay: 0, err: errors.New("timeout")},
				{delay: 0, err: errors.New("timeout")},
			},
		},
	}
	pub := &fakeDelayPublisher{}
	d := &DelayChecker{
		clash:     clash,
		publisher: pub,
		testURL:   "https://example.com/",
		timeout:   3 * time.Second,
		inflight:  map[string]bool{},
	}

	got, err := d.CheckOne(context.Background(), "A")
	if err != nil {
		t.Fatal(err)
	}
	if got != 0 {
		t.Errorf("delay after retry timeout: %d want 0", got)
	}
	if clash.calls["A"] != 2 {
		t.Fatalf("calls: %d want 2", clash.calls["A"])
	}
	if len(pub.events) != 1 {
		t.Fatalf("events: %d", len(pub.events))
	}
}

func TestDelayChecker_CheckOne_CtxCanceledDuringBackoff(t *testing.T) {
	clash := &fakeClash{
		seq: map[string][]delayReply{
			"A": {
				{delay: 0, err: errors.New("timeout")},
			},
		},
	}
	pub := &fakeDelayPublisher{}
	d := &DelayChecker{
		clash:     clash,
		publisher: pub,
		testURL:   "https://example.com/",
		timeout:   3 * time.Second,
		inflight:  map[string]bool{},
	}

	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	got, err := d.CheckOne(ctx, "A")
	if err == nil {
		t.Fatal("expected context cancellation error")
	}
	if got != 0 {
		t.Errorf("delay on canceled context: %d want 0", got)
	}
	if len(pub.events) != 0 {
		t.Fatalf("events should not be published on canceled context, got %d", len(pub.events))
	}
}

// TestDelayChecker_ProbeReportsInFlightDistinctly — ревью нашло: CheckOne
// отвечает (0, nil) и на таймаут, и на «проба этого тега уже идёт». Для
// карточки в UI это одно и то же, а для вызова по запросу — нет: MCP,
// попав в окно периодической проверки (до ~10 с на медленном прокси),
// отчитывался бы «не ответил» о живом прокси. Probe различает эти случаи;
// CheckOne сохраняет прежнее поведение для UI.
func TestDelayChecker_ProbeReportsInFlightDistinctly(t *testing.T) {
	clash := &fakeClash{delays: map[string]int{"A": 120}}
	d := &DelayChecker{
		clash:    clash,
		testURL:  "https://example.com/",
		timeout:  3 * time.Second,
		inflight: map[string]bool{"A": true},
	}

	if _, err := d.Probe(context.Background(), "A"); !errors.Is(err, ErrProbeInFlight) {
		t.Fatalf("Probe during an in-flight probe = %v, want ErrProbeInFlight", err)
	}
	if got, err := d.CheckOne(context.Background(), "A"); err != nil || got != 0 {
		t.Fatalf("CheckOne must keep answering (0, nil) for the UI, got (%d, %v)", got, err)
	}
	if clash.calls["A"] != 0 {
		t.Fatalf("a busy tag must not be probed twice, got %d calls", clash.calls["A"])
	}

	delete(d.inflight, "A")
	got, err := d.Probe(context.Background(), "A")
	if err != nil || got != 120 {
		t.Fatalf("Probe when free = (%d, %v), want (120, nil)", got, err)
	}
}

// fakeClients — сколько панелей «открыто».
type fakeDelayClients struct{ n atomic.Int64 }

func (f *fakeDelayClients) ClientCount() int { return int(f.n.Load()) }

// Тик меряет задержку КАЖДОГО выхода и каждого активного тега подписки — по
// исходящему запросу через каждый прокси в минуту. Единственный потребитель
// результата — SSE-событие, поэтому при закрытой панели измерять некому и тик
// обязан пропускаться целиком.
func TestDelayChecker_Run_SkipsWhenNobodyWatching(t *testing.T) {
	clash := &fakeClash{delays: map[string]int{"A": 10, "B": 20}}
	lister := &fakeDelayLister{tunnels: []TunnelInfo{{Tag: "A"}, {Tag: "B"}}}
	d := &DelayChecker{
		clash: clash, lister: lister, publisher: &fakeDelayPublisher{},
		interval: 20 * time.Millisecond, timeout: time.Second,
		testURL: "http://example.invalid", inflight: map[string]bool{},
	}
	d.SetClientCounter(&fakeDelayClients{}) // ноль зрителей

	ctx, cancel := context.WithCancel(context.Background())
	go d.Run(ctx)
	time.Sleep(200 * time.Millisecond)
	cancel()

	clash.mu.Lock()
	calls := len(clash.calls)
	clash.mu.Unlock()
	if calls != 0 {
		t.Errorf("проб %d, ожидалось 0 при закрытой панели", calls)
	}
}

// Открытая панель возвращает измерения.
func TestDelayChecker_Run_ProbesWhenWatched(t *testing.T) {
	clash := &fakeClash{delays: map[string]int{"A": 10}}
	lister := &fakeDelayLister{tunnels: []TunnelInfo{{Tag: "A"}}}
	d := &DelayChecker{
		clash: clash, lister: lister, publisher: &fakeDelayPublisher{},
		interval: 20 * time.Millisecond, timeout: time.Second,
		testURL: "http://example.invalid", inflight: map[string]bool{},
	}
	clients := &fakeDelayClients{}
	clients.n.Store(1)
	d.SetClientCounter(clients)

	ctx, cancel := context.WithCancel(context.Background())
	go d.Run(ctx)
	defer cancel()
	testutil.WaitFor(t, func() bool {
		clash.mu.Lock()
		defer clash.mu.Unlock()
		return clash.calls["A"] >= 2
	}, "при открытой панели ожидалось ≥2 проб")
}
