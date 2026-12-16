// Package sysstats — лёгкий сборщик загрузки CPU и памяти для «Обзора».
// Читает четыре файла /proc (без обхода процессов) и публикует событие
// system:stats, только пока открыта хоть одна панель.
package sysstats

import (
	"bufio"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// EventName — тип SSE-события со снимком.
const EventName = "system:stats"

// Stats — снимок для карточки «Система». CPUPercent нет в первом снимке после
// старта или простоя: загрузка считается по разнице двух чтений /proc/stat.
type Stats struct {
	CPUPercent      *float64 `json:"cpuPercent,omitempty"`
	MemTotalKB      uint64   `json:"memTotalKb"`
	MemAvailableKB  uint64   `json:"memAvailableKb"`
	DaemonRSSKB     uint64   `json:"daemonRssKb"`
	UptimeSec       int64    `json:"uptimeSec"`
	DaemonUptimeSec int64    `json:"daemonUptimeSec"`
	Model           string   `json:"model,omitempty"`
}

// Publisher — шина событий (*events.Bus).
type Publisher interface {
	Publish(eventType string, data any)
}

// ClientCounter — сколько панелей открыто (*events.Bus).
type ClientCounter interface {
	ClientCount() int
}

type cpuSample struct{ total, idle uint64 }

// Collector публикует Stats раз в interval, пока ClientCount() > 0.
type Collector struct {
	pub      Publisher
	clients  ClientCounter
	model    func() string
	root     string
	interval time.Duration
	started  time.Time

	prev *cpuSample // трогает только горутина run (и тесты через tick)

	stopCh    chan struct{}
	doneCh    chan struct{}
	startOnce sync.Once
	stopOnce  sync.Once
	running   atomic.Bool
}

// New — прод: корень /proc, шаг 3 с. model может быть nil.
func New(pub Publisher, clients ClientCounter, model func() string) *Collector {
	return newCollector(pub, clients, model, "/proc", 3*time.Second)
}

func newCollector(pub Publisher, clients ClientCounter, model func() string, root string, interval time.Duration) *Collector {
	return &Collector{
		pub: pub, clients: clients, model: model, root: root, interval: interval,
		started: time.Now(),
		stopCh:  make(chan struct{}),
		doneCh:  make(chan struct{}),
	}
}

// Start запускает таймер. Повторный вызов ничего не делает.
func (c *Collector) Start() {
	c.startOnce.Do(func() {
		c.running.Store(true)
		go c.run()
	})
}

// Stop останавливает таймер и ждёт выхода горутины. Повторный вызов безопасен.
func (c *Collector) Stop() {
	c.stopOnce.Do(func() { close(c.stopCh) })
	if c.running.Load() {
		<-c.doneCh
	}
}

func (c *Collector) run() {
	defer close(c.doneCh)
	t := time.NewTicker(c.interval)
	defer t.Stop()
	for {
		select {
		case <-c.stopCh:
			return
		case <-t.C:
			c.tick()
		}
	}
}

// tick: при закрытой панели ничего не читает и сбрасывает снимок CPU, чтобы
// первая загрузка после простоя не усреднялась за всё время простоя.
// ponytail: ошибки чтения /proc не журналируются — поле остаётся нулём; файлы
// есть на любом Linux, а отказ ничего не даёт сделать.
func (c *Collector) tick() {
	if c.clients != nil && c.clients.ClientCount() == 0 {
		c.prev = nil
		return
	}
	s := Stats{DaemonUptimeSec: int64(time.Since(c.started).Seconds())}
	if cur, ok := c.readCPU(); ok {
		if c.prev != nil && cur.total > c.prev.total {
			dt := cur.total - c.prev.total
			// iowait может уменьшаться (proc(5)): idle назад или больше dt —
			// замер пропускаем, иначе uint64 переполняется.
			if cur.idle >= c.prev.idle && cur.idle-c.prev.idle <= dt {
				pct := float64(dt-(cur.idle-c.prev.idle)) / float64(dt) * 100
				s.CPUPercent = &pct
			}
		}
		c.prev = &cur
	}
	mem := c.readKB("meminfo", "MemTotal:", "MemAvailable:")
	s.MemTotalKB, s.MemAvailableKB = mem[0], mem[1]
	s.DaemonRSSKB = c.readKB(filepath.Join("self", "status"), "VmRSS:")[0]
	if b, err := os.ReadFile(filepath.Join(c.root, "uptime")); err == nil {
		if f := strings.Fields(string(b)); len(f) > 0 {
			if v, err := strconv.ParseFloat(f[0], 64); err == nil {
				s.UptimeSec = int64(v)
			}
		}
	}
	if c.model != nil {
		s.Model = c.model()
	}
	c.pub.Publish(EventName, s)
}

// readCPU — первая строка /proc/stat: busy = всё, кроме idle и iowait.
func (c *Collector) readCPU() (cpuSample, bool) {
	f, err := os.Open(filepath.Join(c.root, "stat"))
	if err != nil {
		return cpuSample{}, false
	}
	defer f.Close()
	sc := bufio.NewScanner(f)
	if !sc.Scan() {
		return cpuSample{}, false
	}
	fields := strings.Fields(sc.Text())
	if len(fields) < 5 || fields[0] != "cpu" {
		return cpuSample{}, false
	}
	var s cpuSample
	for i, v := range fields[1:] {
		n, err := strconv.ParseUint(v, 10, 64)
		if err != nil {
			return cpuSample{}, false
		}
		s.total += n
		if i == 3 || i == 4 { // idle, iowait
			s.idle += n
		}
	}
	return s, true
}

// readKB возвращает значения строк «Ключ: N kB» в порядке keys (нет строки — 0).
func (c *Collector) readKB(name string, keys ...string) []uint64 {
	out := make([]uint64, len(keys))
	b, err := os.ReadFile(filepath.Join(c.root, name))
	if err != nil {
		return out
	}
	for _, line := range strings.Split(string(b), "\n") {
		f := strings.Fields(line)
		if len(f) < 2 {
			continue
		}
		for i, k := range keys {
			if f[0] == k {
				out[i], _ = strconv.ParseUint(f[1], 10, 64)
			}
		}
	}
	return out
}
