package keendnscloud

import (
	"context"
	"errors"
	"fmt"
	"net/netip"
	"os"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"
)

// Config — настройка модуля: выход — имя сетевого интерфейса ядра.
type Config struct {
	Enabled   bool   `json:"enabled"`
	Interface string `json:"interface"`
}

// Status — наблюдаемое состояние для интерфейса.
type Status struct {
	Enabled bool `json:"enabled"`
	// Active — трафик облака сейчас идёт через выход; false при включённом
	// модуле — выход недоступен и работает резерв на основной канал.
	Active    bool   `json:"active"`
	Addresses int    `json:"addresses"`
	UpdatedAt int64  `json:"updatedAt,omitempty"`
	Error     string `json:"error,omitempty"`
}

// Deps — всё, что модуль делает снаружи; подменяется в тестах.
type Deps struct {
	Run    func(ctx context.Context, stdin, name string, args ...string) error
	Output func(ctx context.Context, name string, args ...string) (string, error)
	// Relays — реле из NDMS: адреса (target-remote) и имена (target);
	// имена разрешаются через Lookup.
	Relays func(ctx context.Context) ([]netip.Addr, []string, error)
	// CloudTargets — адреса серверов облака, с которыми работает агент роутера.
	CloudTargets func(ctx context.Context) ([]netip.Addr, error)
	Lookup       func(ctx context.Context, host string) ([]netip.Addr, error)
	ResetAgent   func(ctx context.Context)
	// Usable — выход поднят и у него есть IPv4: без адреса NAT подставить нечего.
	Usable func(name string) bool
	// HookPath — хук netfilter.d; пусто — хук не пишется (тесты).
	HookPath string
	Warn     func(msg string)
}

const (
	addrRefresh = 10 * time.Minute
	tick        = 10 * time.Second
	verifyEvery = 6 // тиков между полной сверкой правила и маршрута
)

// ErrNoInterface — включение без выбранного выхода.
var ErrNoInterface = errors.New("выберите туннель для облака")

// ErrBadInterface — имя выхода не похоже на имя интерфейса ядра. Имя попадает в
// правила и в скрипт хука, поэтому принимается только безопасная форма.
var ErrBadInterface = errors.New("недопустимое имя интерфейса")

var ifaceName = regexp.MustCompile(`^[A-Za-z0-9._-]{1,15}$`)

// ValidInterface — имя пригодно для выхода.
func ValidInterface(name string) bool { return ifaceName.MatchString(name) }

// Manager применяет настройку и следит за выходом.
type Manager struct {
	d Deps

	mu        sync.Mutex
	installed string // выход, под который стоят правила; "" — не стоят
	cleaned   bool   // после старта уже снимали возможные следы
	active    bool
	addrs     []string
	updatedAt time.Time
	lastErr   string
	ticks     int

	// Последний успешный ответ каждого источника (F990): сбой DNS или RCI не
	// сужает набор. Размер ограничен самими источниками — домены фиксированы,
	// реле и адреса облака приходят одним ответом NDMS. Свой лок: collect идёт без m.mu.
	cacheMu    sync.Mutex
	lastRelays []netip.Addr
	lastNames  []string
	lastCloud  []netip.Addr
	lastLookup map[string][]netip.Addr
}

func New(d Deps) *Manager { return &Manager{d: d} }

func (m *Manager) ipt(ctx context.Context, args ...string) error {
	return m.d.Run(ctx, "", "/opt/sbin/iptables", append([]string{"-w"}, args...)...)
}

func (m *Manager) ip(ctx context.Context, args ...string) error {
	return m.d.Run(ctx, "", "/opt/sbin/ip", args...)
}

// Apply ставит или снимает правила под cfg.
func (m *Manager) Apply(ctx context.Context, cfg Config) error {
	cfg.Interface = strings.TrimSpace(cfg.Interface)
	if !cfg.Enabled || cfg.Interface == "" {
		m.mu.Lock()
		defer m.mu.Unlock()
		// Первое выключение после старта снимает и следы прошлого запуска:
		// установленный выход помнится только в памяти.
		if m.installed == "" && m.cleaned {
			return nil
		}
		hadRules := m.installed != ""
		m.teardownLocked(ctx)
		m.cleaned = true
		if hadRules {
			m.resetFlowsLocked(ctx)
		}
		return nil
	}
	if !ValidInterface(cfg.Interface) {
		return ErrBadInterface
	}
	next := m.collect(ctx) // DNS и RCI — без блокировки
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := m.applySetLocked(ctx, next); err != nil {
		return m.fail(err)
	}
	if err := m.installLocked(ctx, cfg.Interface); err != nil {
		return m.fail(err)
	}
	m.cleaned = true
	m.syncRouteLocked(ctx, true)
	m.lastErr = ""
	return nil
}

func (m *Manager) fail(err error) error {
	m.lastErr = err.Error()
	return err
}

// Teardown снимает всё, что ставил модуль, независимо от настройки.
func (m *Manager) Teardown(ctx context.Context) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.teardownLocked(ctx)
}

func (m *Manager) installLocked(ctx context.Context, iface string) error {
	if m.installed == "" && m.d.HookPath != "" {
		// Правила прошлого запуска под тот же выход: не дёргать облако заново.
		// Файл хука переживает и перезагрузку роутера, а правило — нет: без
		// него облако уже соединилось мимо туннеля, потоки надо сбросить.
		if cur, err := os.ReadFile(m.d.HookPath); err == nil && string(cur) == hookScript(iface) && m.ruleStandsLocked(ctx) {
			m.installed = iface
			m.active = m.d.Usable(iface)
		}
	}
	if m.installed != iface {
		// Маршрут прежнего выхода снимается до смены NAT: иначе меченые
		// соединения ушли бы в него без подмены адреса.
		_ = m.ip(ctx, "-4", "route", "flush", "table", Table)
		m.installed, m.active = "", false
	}
	for _, table := range []string{"mangle", "nat"} {
		for _, j := range jumps {
			if j.table != table {
				continue
			}
			chain := j.args[1]
			_ = m.ipt(ctx, "-t", table, "-N", chain)
			if err := m.ipt(ctx, "-t", table, "-F", chain); err != nil {
				return err
			}
			for _, r := range rules(iface) {
				if r.table == table && r.chain == chain {
					if err := m.ipt(ctx, append([]string{"-t", table, "-A", chain}, r.args...)...); err != nil {
						return err
					}
				}
			}
			if m.ipt(ctx, append([]string{"-t", table, "-C", j.chain}, j.args...)...) != nil {
				if err := m.ipt(ctx, append([]string{"-t", table, "-I", j.chain, "1"}, j.args...)...); err != nil {
					return err
				}
			}
		}
	}
	if err := m.ensureRuleLocked(ctx); err != nil {
		return err
	}
	if m.d.HookPath != "" {
		if err := os.WriteFile(m.d.HookPath, []byte(hookScript(iface)), 0o755); err != nil {
			return fmt.Errorf("хук netfilter: %w", err)
		}
	}
	m.installed = iface
	return nil
}

// ruleStandsLocked — в ядре ровно одно правило pref 1095.
func (m *Manager) ruleStandsLocked(ctx context.Context) bool {
	if m.d.Output == nil {
		return false
	}
	// Отбор по pref не годится: ip из Entware на KeeneticOS 5.2 отвечает
	// «"ip rule show" does not take any arguments».
	out, err := m.d.Output(ctx, "/opt/sbin/ip", "-4", "rule", "show")
	if err != nil {
		return false
	}
	n := 0
	for line := range strings.Lines(out) {
		if strings.HasPrefix(line, Priority+":") && strings.Contains(line, "lookup "+Table) {
			n++
		}
	}
	return n == 1
}

// ensureRuleLocked держит ровно одно правило pref 1095.
func (m *Manager) ensureRuleLocked(ctx context.Context) error {
	if m.ruleStandsLocked(ctx) {
		return nil
	}
	for range 8 {
		if m.ip(ctx, "-4", "rule", "del", "pref", Priority, "fwmark", markMatch, "lookup", Table) != nil {
			break
		}
	}
	return m.ip(ctx, "-4", "rule", "add", "pref", Priority, "fwmark", markMatch, "lookup", Table)
}

func (m *Manager) teardownLocked(ctx context.Context) {
	if m.d.HookPath != "" {
		_ = os.Remove(m.d.HookPath)
	}
	for _, j := range jumps {
		for range 8 {
			if m.ipt(ctx, append([]string{"-t", j.table, "-D", j.chain}, j.args...)...) != nil {
				break
			}
		}
		_ = m.ipt(ctx, "-t", j.table, "-F", j.args[1])
		_ = m.ipt(ctx, "-t", j.table, "-X", j.args[1])
	}
	for range 8 {
		if m.ip(ctx, "-4", "rule", "del", "pref", Priority, "fwmark", markMatch, "lookup", Table) != nil {
			break
		}
	}
	_ = m.ip(ctx, "-4", "route", "flush", "table", Table)
	_ = m.d.Run(ctx, "", "/opt/sbin/ipset", "destroy", SetName)
	m.installed, m.active = "", false
}

// syncRouteLocked держит маршрут через выход, пока он пригоден, и снимает его,
// когда нет: ядро удаляет маршрут само только при выключенном интерфейсе.
// Смена «через выход / резерв» сбрасывает потоки облака, чтобы они не ждали
// тайм-аутов.
func (m *Manager) syncRouteLocked(ctx context.Context, force bool) {
	if m.installed == "" {
		return
	}
	up := m.d.Usable(m.installed)
	verify := force || m.ticks%verifyEvery == 0
	if up && (verify || !m.active) {
		if err := m.ip(ctx, "-4", "route", "replace", "default", "dev", m.installed, "table", Table); err != nil {
			up = false
		}
	}
	if !up && (verify || m.active) {
		_ = m.ip(ctx, "-4", "route", "flush", "table", Table)
	}
	if verify {
		if err := m.ensureRuleLocked(ctx); err != nil && m.d.Warn != nil {
			m.d.Warn("правило маршрутизации: " + err.Error())
		}
	}
	if up != m.active {
		m.active = up
		m.resetFlowsLocked(ctx)
	}
}

// resetFlowsLocked сбрасывает conntrack до адресов облака и будит агент облака.
func (m *Manager) resetFlowsLocked(ctx context.Context) {
	for _, a := range m.addrs {
		if p, err := netip.ParsePrefix(a); err == nil {
			_ = m.d.Run(ctx, "", "/opt/sbin/conntrack", "-D", "-d", p.Addr().String(), "--mask-dst", prefixMask(p.Bits()).String())
		} else {
			_ = m.d.Run(ctx, "", "/opt/sbin/conntrack", "-D", "-d", a)
		}
	}
	if m.d.ResetAgent != nil {
		m.d.ResetAgent(ctx)
	}
}

func prefixMask(bits int) netip.Addr {
	v := ^uint32(0) << (32 - bits)
	return netip.AddrFrom4([4]byte{byte(v >> 24), byte(v >> 16), byte(v >> 8), byte(v)})
}

// collect собирает адреса облака; медленные запросы — без блокировки модуля.
// Источник, ответивший ошибкой, отдаёт свой прошлый успешный ответ.
func (m *Manager) collect(ctx context.Context) []string {
	m.cacheMu.Lock()
	defer m.cacheMu.Unlock()
	if m.d.Relays != nil {
		if addrs, names, err := m.d.Relays(ctx); err == nil {
			m.lastRelays, m.lastNames = addrs, names
		}
	}
	if m.d.CloudTargets != nil {
		if addrs, err := m.d.CloudTargets(ctx); err == nil {
			m.lastCloud = addrs
		}
	}
	extra := slices.Concat(m.lastRelays, m.lastCloud)
	hosts := append(slices.Clone(baseDomains), m.lastNames...)
	next := make(map[string][]netip.Addr, len(hosts))
	for _, h := range hosts {
		next[h] = m.lastLookup[h]
		if m.d.Lookup != nil {
			lctx, cancel := context.WithTimeout(ctx, 3*time.Second)
			if ips, err := m.d.Lookup(lctx, h); err == nil {
				next[h] = ips
			}
			cancel()
		}
		extra = append(extra, next[h]...)
	}
	// Ушедшие из ответа NDMS имена выпадают вместе со своими адресами.
	m.lastLookup = next
	return addresses(extra)
}

func (m *Manager) applySetLocked(ctx context.Context, next []string) error {
	if slices.Equal(next, m.addrs) && m.installed != "" {
		m.updatedAt = time.Now()
		return nil
	}
	var b strings.Builder
	fmt.Fprintf(&b, "create %s hash:net -exist\nflush %s\n", stagingSet, stagingSet)
	for _, a := range next {
		fmt.Fprintf(&b, "add %s %s\n", stagingSet, a)
	}
	if err := m.d.Run(ctx, b.String(), "/opt/sbin/ipset", "restore", "-exist"); err != nil {
		return fmt.Errorf("ipset: %w", err)
	}
	_ = m.d.Run(ctx, "", "/opt/sbin/ipset", "create", SetName, "hash:net", "-exist")
	if err := m.d.Run(ctx, "", "/opt/sbin/ipset", "swap", stagingSet, SetName); err != nil {
		return fmt.Errorf("ipset swap: %w", err)
	}
	_ = m.d.Run(ctx, "", "/opt/sbin/ipset", "destroy", stagingSet)
	m.addrs, m.updatedAt = next, time.Now()
	return nil
}

// Run следит за выходом и обновляет адреса облака, пока ctx жив.
func (m *Manager) Run(ctx context.Context) {
	t := time.NewTicker(tick)
	defer t.Stop()
	last := time.Now()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
		}
		var next []string
		if time.Since(last) >= addrRefresh && m.Status().Enabled {
			last = time.Now()
			next = m.collect(ctx)
		}
		m.mu.Lock()
		if m.installed != "" {
			m.ticks++
			if next != nil {
				if err := m.applySetLocked(ctx, next); err != nil && m.d.Warn != nil {
					m.d.Warn(err.Error())
				}
			}
			m.syncRouteLocked(ctx, false)
		}
		m.mu.Unlock()
	}
}

func (m *Manager) Status() Status {
	m.mu.Lock()
	defer m.mu.Unlock()
	s := Status{Enabled: m.installed != "", Active: m.active, Addresses: len(m.addrs), Error: m.lastErr}
	if !m.updatedAt.IsZero() {
		s.UpdatedAt = m.updatedAt.Unix()
	}
	return s
}
