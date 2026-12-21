package sysstats

import (
	"encoding/json"
	"math"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

type pubRec struct {
	mu     sync.Mutex
	events []Stats
}

func (p *pubRec) Publish(eventType string, data any) {
	if eventType != EventName {
		return
	}
	p.mu.Lock()
	p.events = append(p.events, data.(Stats))
	p.mu.Unlock()
}

type clients struct{ n int }

func (c *clients) ClientCount() int { return c.n }

func writeProc(t *testing.T, root, stat string) {
	t.Helper()
	must := func(err error) {
		if err != nil {
			t.Fatal(err)
		}
	}
	must(os.MkdirAll(filepath.Join(root, "self"), 0o755))
	must(os.WriteFile(filepath.Join(root, "stat"), []byte(stat), 0o644))
	must(os.WriteFile(filepath.Join(root, "meminfo"), []byte("MemTotal:         245760 kB\nMemFree:           10000 kB\nMemAvailable:      81920 kB\n"), 0o644))
	must(os.WriteFile(filepath.Join(root, "uptime"), []byte("90000.55 170000.10\n"), 0o644))
	must(os.WriteFile(filepath.Join(root, "self", "status"), []byte("Name:\tawg-manager\nVmRSS:\t  31248 kB\nThreads:\t9\n"), 0o644))
}

func newTest(t *testing.T, n int, model func() string) (*Collector, *pubRec, *clients, string) {
	root := t.TempDir()
	writeProc(t, root, "cpu  100 0 100 800 0 0 0 0\ncpu0 1 1 1 1\n")
	pub := &pubRec{}
	cl := &clients{n: n}
	c := newCollector(pub, cl, model, nil, root, filepath.Join(root, "thermal_zone0", "temp"), time.Hour)
	return c, pub, cl, root
}

func TestCPUPercentFromDelta(t *testing.T) {
	c, pub, _, root := newTest(t, 1, nil)
	c.tick()
	writeProc(t, root, "cpu  150 0 150 850 0 0 0 0\n")
	c.tick()
	if len(pub.events) != 2 {
		t.Fatalf("events = %d, want 2", len(pub.events))
	}
	got := pub.events[1].CPUPercent
	if got == nil || math.Abs(*got-66.67) > 0.01 {
		t.Fatalf("cpu = %v, want 66.67", got)
	}
}

func TestParseMeminfo(t *testing.T) {
	c, pub, _, _ := newTest(t, 1, nil)
	c.tick()
	e := pub.events[0]
	if e.MemTotalKB != 245760 || e.MemAvailableKB != 81920 {
		t.Fatalf("mem = %d/%d, want 245760/81920", e.MemTotalKB, e.MemAvailableKB)
	}
	if e.UptimeSec != 90000 {
		t.Fatalf("uptime = %d, want 90000", e.UptimeSec)
	}
}

func TestParseVmRSS(t *testing.T) {
	c, pub, _, _ := newTest(t, 1, nil)
	c.tick()
	if got := pub.events[0].DaemonRSSKB; got != 31248 {
		t.Fatalf("rss = %d, want 31248", got)
	}
}

// Закрытая панель: читаем и копим историю, но не публикуем; prev не сбрасывается,
// поэтому первая публикация после подключения уже с CPU и полной историей.
func TestTickCollectsWithoutClients(t *testing.T) {
	c, pub, cl, root := newTest(t, 0, nil)
	c.tick()
	writeProc(t, root, "cpu  150 0 150 850 0 0 0 0\n")
	c.tick()
	writeProc(t, root, "cpu  200 0 200 900 0 0 0 0\n")
	c.tick()
	if len(pub.events) != 0 {
		t.Fatalf("events = %d, want 0 while no panel is open", len(pub.events))
	}
	cl.n = 1
	writeProc(t, root, "cpu  250 0 250 950 0 0 0 0\n")
	c.tick()
	if len(pub.events) != 1 {
		t.Fatalf("events = %d, want 1", len(pub.events))
	}
	e := pub.events[0]
	if len(e.CPUHistory) != 4 || len(e.MemUsedHistoryKB) != 4 || len(e.RSSHistoryKB) != 4 {
		t.Fatalf("history lens = %d/%d/%d, want 4", len(e.CPUHistory), len(e.MemUsedHistoryKB), len(e.RSSHistoryKB))
	}
	if e.CPUPercent == nil {
		t.Fatal("first publish after idle must have CPU")
	}
	if e.CPUHistory[0] != 0 {
		t.Fatalf("first sample has no CPU, history[0] = %v, want 0", e.CPUHistory[0])
	}
	if e.MemUsedHistoryKB[0] != 245760-81920 || e.RSSHistoryKB[0] != 31248 {
		t.Fatalf("mem/rss history = %d/%d", e.MemUsedHistoryKB[0], e.RSSHistoryKB[0])
	}
}

func TestHistoryCappedAt53(t *testing.T) {
	c, pub, _, root := newTest(t, 1, nil)
	for i := 1; i <= 60; i++ {
		// RSS = номер замера, чтобы опознать первый элемент
		if err := os.WriteFile(filepath.Join(root, "self", "status"), []byte("VmRSS:\t"+strconv.Itoa(i)+" kB\n"), 0o644); err != nil {
			t.Fatal(err)
		}
		c.tick()
	}
	e := pub.events[len(pub.events)-1]
	if len(e.CPUHistory) != 53 || len(e.MemUsedHistoryKB) != 53 || len(e.RSSHistoryKB) != 53 {
		t.Fatalf("history lens = %d/%d/%d, want 53", len(e.CPUHistory), len(e.MemUsedHistoryKB), len(e.RSSHistoryKB))
	}
	if e.RSSHistoryKB[0] != 8 || e.RSSHistoryKB[52] != 60 {
		t.Fatalf("rss history = %d..%d, want 8..60", e.RSSHistoryKB[0], e.RSSHistoryKB[52])
	}
}

func waitWifiIdle(t *testing.T, c *Collector) {
	t.Helper()
	deadline := time.Now().Add(2 * time.Second)
	for c.wifiBusy.Load() {
		if time.Now().After(deadline) {
			t.Fatal("wifi goroutine did not finish")
		}
		time.Sleep(time.Millisecond)
	}
}

// 20 замеров по 3 с = раз в минуту; без панели температуры не читаются.
func TestWiFiTempsEvery20MeasuresOnlyWithClients(t *testing.T) {
	c, pub, _, _ := newTest(t, 1, nil)
	var calls atomic.Int32
	c.wifiTemps = func() (int, int) { n := int(calls.Add(1)); return 50 + n, 60 + n }
	for i := 0; i < 40; i++ {
		c.tick()
		waitWifiIdle(t, c)
	}
	if got := calls.Load(); got != 2 {
		t.Fatalf("calls = %d, want 2", got)
	}
	if e := pub.events[5]; e.WiFi24TempC != 51 || e.WiFi5TempC != 61 {
		t.Fatalf("between calls temps = %d/%d, want 51/61", e.WiFi24TempC, e.WiFi5TempC)
	}
	if e := pub.events[39]; e.WiFi24TempC != 52 || e.WiFi5TempC != 62 {
		t.Fatalf("after second call temps = %d/%d, want 52/62", e.WiFi24TempC, e.WiFi5TempC)
	}

	c2, _, _, _ := newTest(t, 0, nil)
	var calls2 atomic.Int32
	c2.wifiTemps = func() (int, int) { calls2.Add(1); return 1, 1 }
	for i := 0; i < 40; i++ {
		c2.tick()
	}
	waitWifiIdle(t, c2)
	if got := calls2.Load(); got != 0 {
		t.Fatalf("calls with no panel = %d, want 0", got)
	}
}

// Медленный wifiTemps не задерживает tick; пока он не вернулся, второй не
// запускается; значения появляются в следующей публикации.
func TestWiFiTempsDoNotBlockTick(t *testing.T) {
	c, pub, _, _ := newTest(t, 1, nil)
	release := make(chan struct{})
	var calls atomic.Int32
	c.wifiTemps = func() (int, int) { calls.Add(1); <-release; return 41, 52 }
	done := make(chan struct{})
	go func() {
		for i := 0; i < wifiEvery+1; i++ {
			c.tick()
		}
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(10 * time.Second):
		t.Fatal("tick blocked by slow wifiTemps")
	}
	// Горутина могла ещё не дойти до вызова: ждём первый, потом проверяем,
	// что второго не было.
	deadline := time.Now().Add(10 * time.Second)
	for calls.Load() == 0 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if got := calls.Load(); got != 1 {
		t.Fatalf("calls while first is running = %d, want 1", got)
	}
	if e := pub.events[0]; e.WiFi24TempC != 0 {
		t.Fatalf("first publish wifi = %d, want 0 (not ready)", e.WiFi24TempC)
	}
	close(release)
	waitWifiIdle(t, c)
	c.tick()
	if e := pub.events[len(pub.events)-1]; e.WiFi24TempC != 41 || e.WiFi5TempC != 52 {
		t.Fatalf("temps = %d/%d, want 41/52", e.WiFi24TempC, e.WiFi5TempC)
	}
}

// Тик 1 с: замер каждый 3-й; новый зритель получает публикацию на ближайшем
// тике без нового замера в кольце.
func TestSecondPublishesImmediatelyForNewClient(t *testing.T) {
	c, pub, cl, _ := newTest(t, 0, nil)
	c.second() // замер, зрителей нет
	if len(pub.events) != 0 || len(c.cpuHist) != 1 {
		t.Fatalf("events=%d ring=%d, want 0/1", len(pub.events), len(c.cpuHist))
	}
	c.second() // не замер, зрителей нет
	cl.n = 1
	c.second() // не замер, зритель появился
	if len(pub.events) != 1 {
		t.Fatalf("events = %d, want 1 right after client appears", len(pub.events))
	}
	if len(c.cpuHist) != 1 || len(pub.events[0].CPUHistory) != 1 {
		t.Fatalf("ring grew: %d", len(c.cpuHist))
	}
	c.second() // замер
	if len(pub.events) != 2 || len(c.cpuHist) != 2 {
		t.Fatalf("events=%d ring=%d, want 2/2", len(pub.events), len(c.cpuHist))
	}
}

// Нет датчиков — температур нет в JSON.
func TestNoSensorsOmittedFromJSON(t *testing.T) {
	c, pub, _, _ := newTest(t, 1, nil)
	c.tick()
	b, err := json.Marshal(pub.events[0])
	if err != nil {
		t.Fatal(err)
	}
	for _, k := range []string{"cpuTempC", "wifi24TempC", "wifi5TempC"} {
		if strings.Contains(string(b), k) {
			t.Fatalf("%s present in %s", k, b)
		}
	}
}

func TestCPUTempFromThermalZone(t *testing.T) {
	c, pub, _, _ := newTest(t, 1, nil)
	c.tick()
	if pub.events[0].CPUTempC != 0 {
		t.Fatalf("no sensor: cpuTemp = %d, want 0", pub.events[0].CPUTempC)
	}
	if err := os.MkdirAll(filepath.Dir(c.thermal), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(c.thermal, []byte("79000\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	c.tick()
	if got := pub.events[1].CPUTempC; got != 79 {
		t.Fatalf("cpuTemp = %d, want 79", got)
	}
}

func TestModelFromFunc(t *testing.T) {
	c, pub, _, _ := newTest(t, 1, func() string { return "KN-1810" })
	c.tick()
	if pub.events[0].Model != "KN-1810" {
		t.Fatalf("model = %q", pub.events[0].Model)
	}
	c2, pub2, _, _ := newTest(t, 1, nil)
	c2.tick()
	if pub2.events[0].Model != "" {
		t.Fatalf("model = %q, want empty", pub2.events[0].Model)
	}
}

// iowait в /proc/stat может уменьшаться (proc(5)) — idle меньше прошлого не
// должен давать переполнение и мусорный процент.
func TestCPUIdleDecreaseStaysInRange(t *testing.T) {
	c, pub, _, root := newTest(t, 1, nil)
	writeProc(t, root, "cpu  100 0 100 800 50 0 0 0\n")
	c.tick()
	writeProc(t, root, "cpu  160 0 100 800 40 0 0 0\n")
	c.tick()
	got := pub.events[1].CPUPercent
	if got != nil && (*got < 0 || *got > 100) {
		t.Fatalf("cpu = %v, want within [0,100] or absent", *got)
	}
}

func TestCPUHistoryRoundedToTenth(t *testing.T) {
	c, pub, _, root := newTest(t, 1, nil)
	c.tick()
	writeProc(t, root, "cpu  150 0 150 850 0 0 0 0\n")
	c.tick()
	e := pub.events[1]
	if got := e.CPUHistory[1]; got != 66.7 {
		t.Fatalf("history[1] = %v, want 66.7", got)
	}
	if e.CPUPercent == nil || math.Abs(*e.CPUPercent-66.67) > 0.01 {
		t.Fatalf("CPUPercent = %v, want unrounded 66.67", e.CPUPercent)
	}
}

func TestStopWaitsForWiFiGoroutine(t *testing.T) {
	c, _, _, _ := newTest(t, 1, nil)
	release := make(chan struct{})
	c.wifiTemps = func() (int, int) { <-release; return 1, 1 }
	c.tick()
	stopped := make(chan struct{})
	go func() { c.Stop(); close(stopped) }()
	select {
	case <-stopped:
		t.Fatal("Stop returned while wifiTemps is still running")
	case <-time.After(100 * time.Millisecond):
	}
	close(release)
	select {
	case <-stopped:
	case <-time.After(10 * time.Second):
		t.Fatal("Stop did not return after wifiTemps finished")
	}
}
