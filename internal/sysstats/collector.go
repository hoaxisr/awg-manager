// Package sysstats — лёгкий сборщик загрузки CPU и памяти для «Обзора».
// Читает четыре файла /proc (без обхода процессов) каждый шаг, копит кольцо
// истории и публикует событие system:stats, только пока открыта хоть одна панель.
package sysstats

import (
	"bufio"
	"math"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/routerinfo"
)

// EventName — тип SSE-события со снимком.
const EventName = "system:stats"

// historyLen — длина кольца истории (старые значения слева).
const historyLen = 53

// wifiEvery — раз в сколько замеров с открытой панелью читается температура
// Wi-Fi (замер раз в 3 с, значит раз в минуту).
const wifiEvery = 20

// measureEvery — сколько секундных тиков между замерами /proc (шаг истории 3 с).
const measureEvery = 3

// Stats — снимок для карточки «Система». CPUPercent нет в первом снимке после
// старта: загрузка считается по разнице двух чтений /proc/stat. В истории
// замер без CPU — 0. Нулевая температура (нет датчика) в JSON не попадает.
type Stats struct {
	CPUPercent      *float64 `json:"cpuPercent,omitempty"`
	MemTotalKB      uint64   `json:"memTotalKb"`
	MemAvailableKB  uint64   `json:"memAvailableKb"`
	DaemonRSSKB     uint64   `json:"daemonRssKb"`
	UptimeSec       int64    `json:"uptimeSec"`
	DaemonUptimeSec int64    `json:"daemonUptimeSec"`
	Model           string   `json:"model,omitempty"`

	CPUTempC    int `json:"cpuTempC,omitempty"`
	WiFi24TempC int `json:"wifi24TempC,omitempty"`
	WiFi5TempC  int `json:"wifi5TempC,omitempty"`

	CPUHistory       []float64 `json:"cpuHistory"`
	MemUsedHistoryKB []uint64  `json:"memUsedHistoryKb"`
	RSSHistoryKB     []uint64  `json:"rssHistoryKb"`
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

// Collector читает /proc каждые interval, а публикует Stats, пока ClientCount() > 0.
type Collector struct {
	pub       Publisher
	clients   ClientCounter
	model     func() string
	wifiTemps func() (int, int)
	root      string
	thermal   string
	interval  time.Duration
	started   time.Time

	// Всё ниже трогает только горутина run (и тесты через tick/second).
	prev        *cpuSample
	cpuHist     []float64
	memHist     []uint64
	rssHist     []uint64
	last        Stats // последний замер, из него собирается публикация
	measured    bool
	watchTicks  int // замеров с открытой панелью подряд
	secs        int // секундных тиков
	prevClients int

	// Температуры Wi-Fi читает отдельная горутина (RCI до 1,5 с), одна за раз.
	wifi24, wifi5 atomic.Int32
	wifiBusy      atomic.Bool
	wifiWG        sync.WaitGroup // Stop ждёт и её: RCI-вызов не переживает остановку

	stopCh    chan struct{}
	doneCh    chan struct{}
	startOnce sync.Once
	stopOnce  sync.Once
	running   atomic.Bool
}

// New — прод: корень /proc, замер раз в 3 с. model и wifiTemps (температуры 2,4 и
// 5 ГГц) могут быть nil.
func New(pub Publisher, clients ClientCounter, model func() string, wifiTemps func() (int, int)) *Collector {
	return newCollector(pub, clients, model, wifiTemps, "/proc", "/sys/devices/virtual/thermal/thermal_zone0/temp", time.Second)
}

func newCollector(pub Publisher, clients ClientCounter, model func() string, wifiTemps func() (int, int), root, thermal string, interval time.Duration) *Collector {
	return &Collector{
		pub: pub, clients: clients, model: model, wifiTemps: wifiTemps, root: root, thermal: thermal, interval: interval,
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
	c.wifiWG.Wait()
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
			c.second()
		}
	}
}

// second — секундный тик: каждый measureEvery-й делает замер (tick), на
// остальных публикует последний замер сразу, если панелей стало больше
// (новый зритель не ждёт до 3 с).
func (c *Collector) second() {
	n := 0
	if c.clients != nil {
		n = c.clients.ClientCount()
	}
	grew := n > c.prevClients
	c.prevClients = n
	due := c.secs%measureEvery == 0
	c.secs++
	switch {
	case due || !c.measured:
		c.tick()
	case grew && n > 0:
		c.publish()
	}
}

// tick: всегда читает /proc и дописывает кольцо истории (prev не сбрасывается),
// публикует только при открытой панели. Температуры Wi-Fi запрашиваются на
// первом и каждом 20-м замере с открытой панелью: источник — RCI, дёргать его
// впустую нельзя.
// ponytail: ошибки чтения /proc не журналируются — поле остаётся нулём; файлы
// есть на любом Linux, а отказ ничего не даёт сделать.
func (c *Collector) tick() {
	s := Stats{}
	cpu := 0.0
	if cur, ok := c.readCPU(); ok {
		if c.prev != nil && cur.total > c.prev.total {
			dt := cur.total - c.prev.total
			// iowait может уменьшаться (proc(5)): idle назад или больше dt —
			// замер пропускаем, иначе uint64 переполняется.
			if cur.idle >= c.prev.idle && cur.idle-c.prev.idle <= dt {
				pct := float64(dt-(cur.idle-c.prev.idle)) / float64(dt) * 100
				s.CPUPercent = &pct
				cpu = pct
			}
		}
		c.prev = &cur
	}
	mem := c.readKB("meminfo", "MemTotal:", "MemAvailable:")
	s.MemTotalKB, s.MemAvailableKB = mem[0], mem[1]
	s.DaemonRSSKB = c.readKB(filepath.Join("self", "status"), "VmRSS:")[0]
	var used uint64
	if mem[0] > mem[1] {
		used = mem[0] - mem[1]
	}
	// До 0.1: график точнее не рисует, а payload SSE вдвое короче.
	c.cpuHist = pushRing(c.cpuHist, math.Round(cpu*10)/10)
	c.memHist = pushRing(c.memHist, used)
	c.rssHist = pushRing(c.rssHist, s.DaemonRSSKB)
	c.last, c.measured = s, true

	if c.clients != nil && c.clients.ClientCount() == 0 {
		c.watchTicks = 0
		return
	}
	if c.wifiTemps != nil && c.watchTicks%wifiEvery == 0 {
		c.startWifi()
	}
	c.watchTicks++
	c.publish()
}

// startWifi читает температуры в горутине; пока прошлая не вернулась — пропуск.
func (c *Collector) startWifi() {
	if !c.wifiBusy.CompareAndSwap(false, true) {
		return
	}
	c.wifiWG.Add(1)
	go func() {
		defer c.wifiWG.Done()
		defer c.wifiBusy.Store(false)
		w24, w5 := c.wifiTemps()
		c.wifi24.Store(int32(w24))
		c.wifi5.Store(int32(w5))
	}()
}

// publish отправляет последний замер с текущими uptime, моделью и температурами.
func (c *Collector) publish() {
	s := c.last
	s.DaemonUptimeSec = int64(time.Since(c.started).Seconds())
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
	s.CPUTempC = routerinfo.ThermalZoneC(c.thermal)
	s.WiFi24TempC, s.WiFi5TempC = int(c.wifi24.Load()), int(c.wifi5.Load())
	s.CPUHistory = append([]float64(nil), c.cpuHist...)
	s.MemUsedHistoryKB = append([]uint64(nil), c.memHist...)
	s.RSSHistoryKB = append([]uint64(nil), c.rssHist...)
	c.pub.Publish(EventName, s)
}

// pushRing дописывает v справа; сверх historyLen старое слева отбрасывается.
func pushRing[T any](r []T, v T) []T {
	if len(r) == historyLen {
		copy(r, r[1:])
		r[historyLen-1] = v
		return r
	}
	if r == nil {
		r = make([]T, 0, historyLen)
	}
	return append(r, v)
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
