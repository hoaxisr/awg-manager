package sysstats

import (
	"math"
	"os"
	"path/filepath"
	"sync"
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
	return newCollector(pub, cl, model, root, time.Hour), pub, cl, root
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

func TestTickSkipsWhenNobodyWatching(t *testing.T) {
	c, pub, _, root := newTest(t, 0, nil)
	if err := os.Remove(filepath.Join(root, "stat")); err != nil {
		t.Fatal(err)
	}
	c.tick()
	c.tick()
	if len(pub.events) != 0 {
		t.Fatalf("events = %d, want 0 while no panel is open", len(pub.events))
	}
}

func TestFirstTickAfterIdleHasNoCPU(t *testing.T) {
	c, pub, cl, root := newTest(t, 1, nil)
	c.tick()
	writeProc(t, root, "cpu  150 0 150 850 0 0 0 0\n")
	c.tick()
	cl.n = 0
	c.tick() // простой сбрасывает прежний снимок CPU
	cl.n = 1
	writeProc(t, root, "cpu  300 0 300 900 0 0 0 0\n")
	c.tick()
	writeProc(t, root, "cpu  350 0 350 950 0 0 0 0\n")
	c.tick()
	if len(pub.events) != 4 {
		t.Fatalf("events = %d, want 4", len(pub.events))
	}
	if pub.events[0].CPUPercent != nil {
		t.Fatal("first event after start must have no CPU")
	}
	if pub.events[2].CPUPercent != nil {
		t.Fatal("first event after idle must have no CPU")
	}
	if pub.events[3].CPUPercent == nil {
		t.Fatal("second event after idle must have CPU")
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
