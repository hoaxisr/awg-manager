package traffic

import (
	"fmt"
	"os"
	"sync"
	"sync/atomic"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
)

// Publisher receives SSE events. Implemented by *events.Bus in production.
type Publisher interface {
	Publish(eventType string, data any)
}

// HistoryFeeder is the minimal traffic-history surface used by the poller.
// *History satisfies this.
type HistoryFeeder interface {
	Feed(tunnelID string, rxBytes, txBytes int64)
}

// PollerLogger is the narrow logger used for structural errors
// (malformed counter values, permissions). Missing-interface errors
// are expected and silent.
type PollerLogger interface {
	Warnf(format string, args ...any)
}

// SysfsPoller reads /sys/class/net/<iface>/statistics/{rx,tx}_bytes
// for every managed tunnel whose iface is UP every interval, feeds rate points
// into History, and publishes a "tunnel:traffic" SSE event on every
// successful read.
//
// Alignment note (MIPS): no 64-bit atomic fields; ordering constraints
// therefore do not apply.
type SysfsPoller struct {
	lister   IfaceLister
	history  HistoryFeeder
	pub      Publisher
	log      PollerLogger
	appLog   *logging.ScopedLogger
	root     string
	interval time.Duration

	stopCh    chan struct{}
	doneCh    chan struct{}
	started   atomic.Bool
	stopOnce  sync.Once
	startOnce sync.Once

	// idleInterval — шаг, когда панель не открыта ни у кого.
	idleInterval time.Duration

	mu      sync.RWMutex
	clients ClientCounter

	// handshake читает штамп рукопожатия (подменяется в тестах); lastShake —
	// когда читали в последний раз. Оба трогает только горутина run.
	handshake func(backend, iface string) time.Time
	lastShake time.Time
}

// ClientCounter reports the number of open panels (SSE client subscriptions).
type ClientCounter interface {
	ClientCount() int
}

// NewSysfsPoller wires the production poller. 10 s interval, standard sysfs root.
func NewSysfsPoller(lister IfaceLister, history HistoryFeeder, pub Publisher, log PollerLogger, appLogger logging.AppLogger) *SysfsPoller {
	return newSysfsPoller(lister, history, pub, log, appLogger, DefaultSysfsRoot, 10*time.Second)
}

// newSysfsPoller is the test-facing constructor; exposes root and interval.
func newSysfsPoller(lister IfaceLister, history HistoryFeeder, pub Publisher, log PollerLogger, appLogger logging.AppLogger, root string, interval time.Duration) *SysfsPoller {
	if log == nil {
		log = nopPollerLogger{}
	}
	return &SysfsPoller{
		lister:   lister,
		history:  history,
		pub:      pub,
		log:      log,
		appLog:   logging.NewScopedLogger(appLogger, logging.GroupSystem, logging.SubTraffic),
		root:     root,
		interval: interval,
		// Шесть шагов простоя на точку графика: история агрегирует час
		// в 60 точек, то есть точку в минуту.
		idleInterval: 6 * interval,
		handshake:    readHandshake,
		stopCh:       make(chan struct{}),
		doneCh:       make(chan struct{}),
	}
}

// Start launches the ticker goroutine. Safe to call multiple times.
func (p *SysfsPoller) Start() {
	p.startOnce.Do(func() {
		p.started.Store(true)
		go p.run()
	})
}

// Stop halts the ticker and waits for the goroutine to exit. Safe to call multiple times.
func (p *SysfsPoller) Stop() {
	p.stopOnce.Do(func() {
		close(p.stopCh)
	})
	if p.started.Load() {
		<-p.doneCh
	}
}

// SetClientCounter wires the source of "сколько панелей сейчас открыто".
// Optional: без него поллер работает в прежнем темпе всегда.
func (p *SysfsPoller) SetClientCounter(c ClientCounter) {
	p.mu.Lock()
	p.clients = c
	p.mu.Unlock()
}

// nobodyWatching — правда ли, что панель не открыта ни у кого. Считаются только
// клиентские подписки: внутренние живут всё время работы процесса.
func (p *SysfsPoller) nobodyWatching() bool {
	p.mu.RLock()
	c := p.clients
	p.mu.RUnlock()
	return c != nil && c.ClientCount() == 0
}

func (p *SysfsPoller) run() {
	defer close(p.doneCh)
	ticker := time.NewTicker(p.interval)
	defer ticker.Stop()
	// Fire once immediately so callers don't wait the full interval on startup.
	p.tick()
	lastRun := time.Now()
	for {
		select {
		case <-p.stopCh:
			return
		case <-ticker.C:
			// При закрытой панели публикация уходит в никуда, и единственный
			// уцелевший потребитель — часовая история трафика. Её разрешение —
			// точка в минуту, поэтому в простое держим шаг idleInterval:
			// график остаётся верным, а тиков вшестеро меньше.
			if p.nobodyWatching() && time.Since(lastRun) < p.idleInterval {
				continue
			}
			// Отметка ДО тика: отметка после него растягивала бы шаг простоя
			// на длительность тика — часовой график недобирал бы точки.
			//
			// Сторожа на это НЕТ и дёшево не получается: тик короткий (чтение
			// sysfs), поэтому в тесте разница между порядками не наблюдаема без
			// подмены часов. Регресс обратно красным не станет — держать глазами.
			lastRun = time.Now()
			p.tick()
		}
	}
}

func (p *SysfsPoller) tick() {
	items := p.lister.TrafficIfaces()
	if len(items) == 0 {
		return
	}

	// Штамп нужен только открытой панели: при закрытой событие уходит в никуда.
	readShakes := !p.nobodyWatching() && time.Since(p.lastShake) >= shakeEvery
	if readShakes {
		p.lastShake = time.Now()
	}

	for _, rt := range items {
		if rt.IfaceName == "" {
			continue
		}
		// «Работает» — по флагу UP рядом со счётчиками, а не по полному
		// состоянию туннеля (RunningTunnels: снимок NDMS, `awg show` на
		// туннель) — оно стоило 4–7% CPU демона ради одного этого бита.
		// Остановленный kernel-туннель снимает устройство, nativewg — опускает.
		if !ifaceUp(p.root, rt.IfaceName) {
			continue
		}
		rx, tx, err := readSysfsCounters(p.root, rt.IfaceName)
		if err != nil {
			// Iface may legitimately disappear during start/stop.
			// Only log non-existence-neutral errors (malformed values, perm).
			if !os.IsNotExist(err) {
				p.log.Warnf("sysfs %s (%s): %v", rt.ID, rt.IfaceName, err)
				p.appLog.Warn("read-counters", rt.ID, fmt.Sprintf("sysfs %s: %v", rt.IfaceName, err))
			}
			continue
		}
		p.history.Feed(rt.ID, rx, tx)
		ev := map[string]any{
			"id":      rt.ID,
			"rxBytes": rx,
			"txBytes": tx,
		}
		if readShakes {
			if hs := p.handshake(rt.BackendType, rt.IfaceName); !hs.IsZero() {
				ev["lastHandshake"] = hs.UTC().Format(time.RFC3339)
			}
		}
		p.pub.Publish("tunnel:traffic", ev)
	}
}

type nopPollerLogger struct{}

func (nopPollerLogger) Warnf(string, ...any) {}
