package warpscout

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	masqueTailBufBytes    = 2048
	masqueStopGrace       = 3 * time.Second
	masqueIfaceReadyWait  = 8 * time.Second
	masqueIfacePollPeriod = 100 * time.Millisecond
)

var masqueRestartBackoff = []time.Duration{
	2 * time.Second,
	5 * time.Second,
	15 * time.Second,
	30 * time.Second,
}

// MasqueRuntime связывает MasqueManager с пулом OpkgTun и NDMS RCI.
type MasqueRuntime interface {
	Supported() bool
	ReserveIndex(ctx context.Context, id, name string) (idx int, release func(), err error)
	EnsureNDMS(ctx context.Context, ndmsName, ifaceName, desc, prevDesc string) error
	ConfigureNDMS(ctx context.Context, ndmsName, ifaceName, addrV4 string, mtu int) error
	DownNDMS(ctx context.Context, ndmsName, desc, prevDesc string) error
	DeleteNDMS(ctx context.Context, ndmsName, desc, prevDesc string) error
	RenameNDMS(ctx context.Context, ndmsName, newDesc, prevDesc string) error
}

// MasqueCreateRequest описывает создание управляемого туннеля WARP MASQUE.
type MasqueCreateRequest struct {
	Name         string
	AddressV4    string
	Endpoint     string
	Masque       MasqueParams
	ReuseAccount bool
}

type limitedTailBuffer struct {
	mu  sync.Mutex
	buf []byte
}

func (b *limitedTailBuffer) Write(p []byte) (int, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	if len(p) >= masqueTailBufBytes {
		b.buf = append(b.buf[:0], p[len(p)-masqueTailBufBytes:]...)
		return len(p), nil
	}
	if total := len(b.buf) + len(p); total > masqueTailBufBytes {
		drop := total - masqueTailBufBytes
		copy(b.buf, b.buf[drop:])
		b.buf = b.buf[:len(b.buf)-drop]
	}
	b.buf = append(b.buf, p...)
	return len(p), nil
}

func (b *limitedTailBuffer) String() string {
	b.mu.Lock()
	defer b.mu.Unlock()
	return string(b.buf)
}

type masqueProcessHandle interface {
	Done() <-chan struct{}
	Err() error
	Stop(grace time.Duration)
	Output() string
}

type realMasqueProcess struct {
	cmd    *exec.Cmd
	doneCh chan struct{}
	errMu  sync.Mutex
	err    error
	out    *limitedTailBuffer
}

func (p *realMasqueProcess) Done() <-chan struct{} { return p.doneCh }

func (p *realMasqueProcess) Err() error {
	p.errMu.Lock()
	defer p.errMu.Unlock()
	return p.err
}

func (p *realMasqueProcess) Output() string {
	if p.out == nil {
		return ""
	}
	return strings.TrimSpace(p.out.String())
}

func (p *realMasqueProcess) Stop(grace time.Duration) {
	if p.cmd == nil || p.cmd.Process == nil {
		return
	}
	select {
	case <-p.doneCh:
		return
	default:
	}
	_ = terminateMasqueProcess(p.cmd.Process)
	select {
	case <-p.doneCh:
		return
	case <-time.After(grace):
	}
	_ = killMasqueProcess(p.cmd.Process)
	<-p.doneCh
}

type masqueProcState struct {
	opMu      sync.Mutex
	desiredUp bool
	running   bool
	cancel    context.CancelFunc
	done      chan struct{}
	proc      masqueProcessHandle
	startedAt time.Time
	lastError string
}

// MasqueManager управляет жизненным циклом туннелей usque nativetun поверх OpkgTun.
type MasqueManager struct {
	svc *Service

	mu     sync.Mutex
	procs  map[string]*masqueProcState
	closed bool

	// Хуки для юнит-тестов.
	spawnFn     func(usqueBin string, args []string) (masqueProcessHandle, error)
	ifaceWaitFn func(ctx context.Context, iface string, proc masqueProcessHandle) error
	sleepFn     func(ctx context.Context, d time.Duration) error
}

func newMasqueManager(svc *Service) *MasqueManager {
	m := &MasqueManager{
		svc:   svc,
		procs: map[string]*masqueProcState{},
	}
	m.spawnFn = m.defaultSpawn
	m.ifaceWaitFn = waitSysNetIface
	m.sleepFn = sleepWithContext
	return m
}

func sleepWithContext(ctx context.Context, d time.Duration) error {
	t := time.NewTimer(d)
	defer t.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-t.C:
		return nil
	}
}

func (m *MasqueManager) stateFor(id string) *masqueProcState {
	m.mu.Lock()
	defer m.mu.Unlock()
	st, ok := m.procs[id]
	if !ok {
		st = &masqueProcState{}
		m.procs[id] = st
	}
	return st
}

func (m *MasqueManager) pruneIdleStateLocked(id string, st *masqueProcState) {
	m.mu.Lock()
	if cur, ok := m.procs[id]; ok && cur == st && !st.running && st.cancel == nil && st.done == nil {
		delete(m.procs, id)
	}
	m.mu.Unlock()
}

func (m *MasqueManager) runtimeConfigPath(id string) string {
	safe := strings.Map(func(r rune) rune {
		if (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9') || r == '-' || r == '_' {
			return r
		}
		return '-'
	}, id)
	return filepath.Join(m.svc.d.Store.DataDir(), "run", "usque", safe+".json")
}

func (m *MasqueManager) removeRuntimeConfig(id string) {
	if m.svc == nil || m.svc.d.Store == nil {
		return
	}
	_ = os.Remove(m.runtimeConfigPath(id))
}

func (m *MasqueManager) defaultSpawn(usqueBin string, args []string) (masqueProcessHandle, error) {
	cmd := exec.Command(usqueBin, args...)
	setMasqueCmdAttr(cmd)
	out := &limitedTailBuffer{}
	cmd.Stdout = out
	cmd.Stderr = out
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	p := &realMasqueProcess{
		cmd:    cmd,
		doneCh: make(chan struct{}),
		out:    out,
	}
	go func() {
		waitErr := cmd.Wait()
		p.errMu.Lock()
		p.err = waitErr
		p.errMu.Unlock()
		close(p.doneCh)
	}()
	return p, nil
}

func waitSysNetIface(ctx context.Context, iface string, proc masqueProcessHandle) error {
	sysPath := filepath.Join("/sys/class/net", iface)
	timer := time.NewTimer(masqueIfaceReadyWait)
	defer timer.Stop()
	tick := time.NewTicker(masqueIfacePollPeriod)
	defer tick.Stop()

	for {
		if _, err := os.Stat(sysPath); err == nil {
			return nil
		}
		select {
		case <-proc.Done():
			if msg := proc.Output(); msg != "" {
				return fmt.Errorf("usque завершился до поднятия %s: %s", iface, msg)
			}
			return fmt.Errorf("usque завершился до поднятия %s: %v", iface, proc.Err())
		case <-timer.C:
			return fmt.Errorf("интерфейс %s не появился в системе за %s", iface, masqueIfaceReadyWait)
		case <-ctx.Done():
			return ctx.Err()
		case <-tick.C:
		}
	}
}

func buildMasqueNativetunArgs(cfgPath, iface string, p MasqueParams) ([]string, error) {
	tr, err := ValidateMasqueTransport(p.Transport)
	if err != nil {
		return nil, err
	}
	if err := ValidateMasqueSNI(p.SNI); err != nil {
		return nil, err
	}
	port, err := ValidateMasquePort(p.Port)
	if err != nil {
		return nil, err
	}
	args := []string{
		"-c", cfgPath,
		"nativetun",
		"--interface-name", iface,
		"--no-iproute2",
		"--always-reconnect",
		"-m", strconv.Itoa(DefaultMTU),
		"-S",
		"-s", strings.TrimSpace(p.SNI),
		"-P", strconv.Itoa(port),
		"-r", "1s",
		"-k", "30s",
	}
	if tr == MasqueTransportHTTP2 {
		args = append(args, "--http2")
	}
	return args, nil
}

func newMasqueTunnelID() string {
	var b [4]byte
	_, _ = rand.Read(b[:])
	return "masque-" + hex.EncodeToString(b[:])
}

func normalizeMasqueParams(in MasqueParams) (MasqueParams, error) {
	tr, err := ValidateMasqueTransport(in.Transport)
	if err != nil {
		return MasqueParams{}, err
	}
	sni := strings.ToLower(strings.TrimSpace(in.SNI))
	if sni == "" {
		sni = MasqueDefaultSNI
	}
	if err := ValidateMasqueSNI(sni); err != nil {
		return MasqueParams{}, err
	}
	port, err := ValidateMasquePort(in.Port)
	if err != nil {
		return MasqueParams{}, err
	}
	return MasqueParams{Transport: tr, SNI: sni, Port: port}, nil
}

// Create регистрирует отдельный MASQUE-аккаунт (или переиспользует основной), резервирует
// OpkgTunN в общем пуле и запускает туннель без создания маршрута по умолчанию.
func (m *MasqueManager) Create(ctx context.Context, req MasqueCreateRequest) (*MasqueTunnel, LicenseWarning, bool, error) {
	if m.svc.d.MasqueRuntime == nil || !m.svc.d.MasqueRuntime.Supported() {
		return nil, "", false, errors.New("MASQUE OpkgTun поддерживается только на Keenetic OS 5+")
	}
	info := m.svc.usqueInfo()
	if !info.Available || info.Path == "" {
		return nil, "", false, errors.New("бинарник usque не установлен")
	}
	rawParams := req.Masque
	ep := strings.TrimSpace(req.Endpoint)
	var epAddr netip.Addr
	if ep != "" {
		if err := validEndpoint(ep); err != nil {
			return nil, "", false, err
		}
		ap, perr := netip.ParseAddrPort(ep)
		if perr != nil || !ap.Addr().Is4() {
			return nil, "", false, fmt.Errorf("%w: для MASQUE поддерживаются только IPv4 endpoint'ы (%q)", ErrInvalidInput, ep)
		}
		epAddr = ap.Addr()
		if rawParams.Port == 0 && ap.Port() != 0 {
			rawParams.Port = int(ap.Port())
		}
	}
	params, err := normalizeMasqueParams(rawParams)
	if err != nil {
		return nil, "", false, err
	}
	if ep != "" {
		ep = netip.AddrPortFrom(epAddr, uint16(params.Port)).String()
	} else {
		host := MasqueDefaultH3Endpoint
		if params.Transport == MasqueTransportHTTP2 {
			host = MasqueDefaultH2Endpoint
		}
		ep = fmt.Sprintf("%s:%d", host, params.Port)
	}

	var explicitAddrV4 string
	if rawAddr := strings.TrimSpace(req.AddressV4); rawAddr != "" {
		norm, nerr := NormalizeTunnelIPv4(rawAddr)
		if nerr != nil {
			return nil, "", false, nerr
		}
		explicitAddrV4 = bareIPHost(norm)
	}

	name := strings.TrimSpace(req.Name)
	if name == "" {
		name = "WARP MASQUE"
	}

	var (
		acct          *MasqueAccount
		licWarn       LicenseWarning
		accountReused bool
	)
	if req.ReuseAccount {
		acct = m.svc.d.Store.MasqueAccount()
		if acct == nil || acct.PrivateKey == "" || acct.EndpointPubKey == "" {
			return nil, "", false, errors.New("нет сохранённого основного MASQUE-аккаунта")
		}
		accountReused = true
	} else {
		lic := ""
		if primary := m.svc.d.Store.Account(); primary != nil && primary.WarpPlus && primary.License != "" {
			lic = primary.License
		}
		acct, licWarn, err = m.svc.enrollMasqueAccount(ctx, lic)
		if err != nil {
			return nil, "", false, fmt.Errorf("регистрация учётной записи MASQUE: %w", err)
		}
	}

	addrV4 := explicitAddrV4
	if addrV4 == "" {
		pref := bareIPHost(acct.AddressV4)
		if pref == "" {
			pref = "172.16.0.2"
		}
		addrV4 = bareIPHost(m.svc.pickNonCollidingIPv4(ctx, pref))
	}
	if parsed, perr := netip.ParseAddr(addrV4); perr != nil || !parsed.Is4() {
		return nil, "", false, fmt.Errorf("%w: некорректный IPv4 адрес туннеля %q", ErrInvalidInput, req.AddressV4)
	}

	id := newMasqueTunnelID()
	idx, release, err := m.svc.d.MasqueRuntime.ReserveIndex(ctx, id, name)
	if err != nil {
		return nil, "", false, fmt.Errorf("выделение индекса OpkgTun: %w", err)
	}

	iface := fmt.Sprintf("opkgtun%d", idx)
	ndmsName := fmt.Sprintf("OpkgTun%d", idx)
	tun := MasqueTunnel{
		ID:        id,
		Name:      name,
		Enabled:   true,
		OpkgIndex: idx,
		Iface:     iface,
		NDMSName:  ndmsName,
		NDMSDesc:  name,
		AddressV4: addrV4,
		Endpoint:  ep,
		Masque:    params,
		Account:   *acct,
		CreatedAt: m.svc.d.Now(),
	}

	st := m.stateFor(tun.ID)
	st.opMu.Lock()
	if err := m.svc.d.Store.SaveMasqueTunnel(tun); err != nil {
		m.pruneIdleStateLocked(tun.ID, st)
		st.opMu.Unlock()
		release()
		return nil, "", false, err
	}
	// После сохранения в хранилище номер удерживается источником masque в пуле.
	release()

	if err := m.startLocked(ctx, tun.ID, st, false, true); err != nil {
		m.stopSupervisorLocked(st)
		delCtx, delCancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
		_ = m.svc.d.MasqueRuntime.DeleteNDMS(delCtx, tun.NDMSName, masqueNDMSDesc(&tun), "")
		delCancel()
		m.removeRuntimeConfig(tun.ID)
		_ = m.svc.d.Store.DeleteMasqueTunnel(tun.ID)
		m.mu.Lock()
		delete(m.procs, tun.ID)
		m.mu.Unlock()
		st.opMu.Unlock()
		return nil, "", false, err
	}
	st.opMu.Unlock()
	saved, ok := m.svc.d.Store.GetMasqueTunnel(tun.ID)
	if !ok {
		return &tun, licWarn, accountReused, nil
	}
	return saved, licWarn, accountReused, nil
}

// Start поднимает MASQUE-туннель (EnsureNDMS ДО спавна usque, ConfigureNDMS ПОСЛЕ появления opkgtunN).
func (m *MasqueManager) Start(ctx context.Context, id string) error {
	return m.start(ctx, id, false, false)
}

func (m *MasqueManager) start(ctx context.Context, id string, keepSupervisorOnErr, suppressErrNotify bool) error {
	id = strings.TrimSpace(id)
	if id == "" {
		return fmt.Errorf("%w: не указан id туннеля", ErrInvalidInput)
	}
	st := m.stateFor(id)
	st.opMu.Lock()
	defer st.opMu.Unlock()
	return m.startLocked(ctx, id, st, keepSupervisorOnErr, suppressErrNotify)
}

func (m *MasqueManager) startLocked(ctx context.Context, id string, st *masqueProcState, keepSupervisorOnErr, suppressErrNotify bool) error {

	m.mu.Lock()
	closed := m.closed
	alreadyRunning := st.running
	hasSup := st.cancel != nil
	m.mu.Unlock()
	if closed {
		m.pruneIdleStateLocked(id, st)
		return errors.New("сервис остановлен")
	}
	if alreadyRunning {
		return nil
	}

	tun, ok := m.svc.d.Store.GetMasqueTunnel(id)
	if !ok {
		m.pruneIdleStateLocked(id, st)
		return fmt.Errorf("MASQUE-туннель %q не найден", id)
	}
	if m.svc.d.MasqueRuntime == nil || !m.svc.d.MasqueRuntime.Supported() {
		return errors.New("MASQUE OpkgTun поддерживается только на Keenetic OS 5+")
	}
	info := m.svc.usqueInfo()
	if !info.Available || info.Path == "" {
		return errors.New("бинарник usque не установлен")
	}

	if hasSup {
		// Прерываем активный backoff-супервизор, чтобы не запустить второй экземпляр процесса.
		m.stopSupervisorLocked(st)
	}

	prevEnabled := tun.Enabled
	if !prevEnabled {
		tun.Enabled = true
		if err := m.svc.d.Store.SaveMasqueTunnel(*tun); err != nil {
			return err
		}
	}

	proc, err := m.startProcessOnce(ctx, info.Path, tun)
	if err != nil {
		if hasSup || keepSupervisorOnErr {
			m.launchSupervisorLocked(tun.ID, st, nil, err.Error())
		} else {
			if !prevEnabled {
				tun.Enabled = false
				_ = m.svc.d.Store.SaveMasqueTunnel(*tun)
			}
			m.setProcError(st, err.Error(), !suppressErrNotify)
		}
		return err
	}

	m.launchSupervisorLocked(tun.ID, st, proc, "")
	return nil
}

func (m *MasqueManager) notifyTunnelsChanged() {
	if m == nil || m.svc == nil || m.svc.d.OnWatchChanged == nil {
		return
	}
	m.svc.d.OnWatchChanged()
}

func (m *MasqueManager) launchSupervisorLocked(id string, st *masqueProcState, proc masqueProcessHandle, errMsg string) {
	m.mu.Lock()
	if m.closed {
		m.mu.Unlock()
		if proc != nil {
			proc.Stop(masqueStopGrace)
		}
		m.removeRuntimeConfig(id)
		return
	}
	supCtx, supCancel := context.WithCancel(m.svc.rootCtx)
	done := make(chan struct{})
	st.desiredUp = true
	st.done = done
	st.cancel = supCancel
	if proc != nil {
		st.running = true
		st.proc = proc
		st.startedAt = m.svc.d.Now()
		st.lastError = ""
	} else {
		st.running = false
		st.proc = nil
		if errMsg != "" {
			st.lastError = errMsg
		}
	}
	m.mu.Unlock()
	m.notifyTunnelsChanged()

	go m.supervise(id, st, supCtx, proc, done)
}

func masqueNDMSDesc(tun *MasqueTunnel) string {
	if tun == nil {
		return ""
	}
	if tun.NDMSDesc != "" {
		return tun.NDMSDesc
	}
	return tun.Name
}

func (m *MasqueManager) startProcessOnce(ctx context.Context, usqueBin string, tun *MasqueTunnel) (masqueProcessHandle, error) {
	// Шаг 1 (F569): запись OpkgTunN в NDMS обязана существовать ДО создания opkgtunN в ядре.
	desc := masqueNDMSDesc(tun)
	if err := m.svc.d.MasqueRuntime.EnsureNDMS(ctx, tun.NDMSName, tun.Iface, desc, ""); err != nil {
		return nil, err
	}

	cfgPath := m.runtimeConfigPath(tun.ID)
	runtimeDir := filepath.Dir(cfgPath)
	if err := os.MkdirAll(runtimeDir, 0o700); err != nil {
		return nil, fmt.Errorf("создание каталога runtime usque: %w", err)
	}
	_ = os.Chmod(runtimeDir, 0o700)

	epHost := stripEndpointPort(tun.Endpoint)
	acctCopy := tun.Account
	acctCopy.AddressV4 = tun.AddressV4
	h3Ovr, h2Ovr := "", ""
	if tun.Masque.Transport == MasqueTransportHTTP2 {
		h2Ovr = epHost
	} else {
		h3Ovr = epHost
	}
	if err := WriteUsqueConfig(cfgPath, &acctCopy, h3Ovr, h2Ovr); err != nil {
		return nil, fmt.Errorf("запись конфига usque: %w", err)
	}

	args, err := buildMasqueNativetunArgs(cfgPath, tun.Iface, tun.Masque)
	if err != nil {
		_ = os.Remove(cfgPath)
		return nil, err
	}

	proc, err := m.spawnFn(usqueBin, args)
	if err != nil {
		_ = os.Remove(cfgPath)
		return nil, fmt.Errorf("запуск usque nativetun: %w", err)
	}

	if err := m.ifaceWaitFn(ctx, tun.Iface, proc); err != nil {
		proc.Stop(masqueStopGrace)
		_ = os.Remove(cfgPath)
		return nil, err
	}

	// Шаг 2: настройка OpkgTunN в NDMS (ip global + default route в таблице интерфейса для каскадов и политик).
	if err := m.svc.d.MasqueRuntime.ConfigureNDMS(ctx, tun.NDMSName, tun.Iface, tun.AddressV4, DefaultMTU); err != nil {
		proc.Stop(masqueStopGrace)
		_ = os.Remove(cfgPath)
		return nil, fmt.Errorf("настройка %s в NDMS: %w", tun.NDMSName, err)
	}

	return proc, nil
}

func (m *MasqueManager) supervise(id string, st *masqueProcState, supCtx context.Context, proc masqueProcessHandle, done chan struct{}) {
	defer close(done)
	defer m.removeRuntimeConfig(id)

	curProc := proc
	attempt := 0
	for {
		errMsg := ""
		if curProc != nil {
			select {
			case <-supCtx.Done():
				curProc.Stop(masqueStopGrace)
				return
			case <-curProc.Done():
			}

			// Процесс завершился сам: проверяем, нужно ли перезапускать.
			if supCtx.Err() != nil {
				return
			}
			errMsg = "usque завершился"
			if out := curProc.Output(); out != "" {
				errMsg = out
			} else if exitErr := curProc.Err(); exitErr != nil {
				errMsg = exitErr.Error()
			}
			curProc = nil
			m.svc.logWarn("masque", id, "Процесс usque перезапускается: "+errMsg)
		}

		wait := masqueRestartBackoff[min(attempt, len(masqueRestartBackoff)-1)]
		attempt++
		m.setProcStateDown(st, errMsg)

		if err := m.sleepFn(supCtx, wait); err != nil {
			return
		}

		tun, ok := m.svc.d.Store.GetMasqueTunnel(id)
		if !ok || !tun.Enabled {
			return
		}
		info := m.svc.usqueInfo()
		if !info.Available || info.Path == "" {
			continue
		}

		nextProc, startErr := m.startProcessOnce(supCtx, info.Path, tun)
		if startErr != nil {
			if supCtx.Err() != nil {
				return
			}
			m.setProcError(st, startErr.Error(), true)
			continue
		}
		attempt = 0
		curProc = nextProc
		m.mu.Lock()
		st.running = true
		st.proc = curProc
		st.startedAt = m.svc.d.Now()
		st.lastError = ""
		m.mu.Unlock()
		m.notifyTunnelsChanged()
	}
}

func (m *MasqueManager) setProcError(st *masqueProcState, msg string, notify bool) {
	m.mu.Lock()
	st.lastError = msg
	m.mu.Unlock()
	if notify {
		m.notifyTunnelsChanged()
	}
}

func (m *MasqueManager) setProcStateDown(st *masqueProcState, msg string) {
	m.mu.Lock()
	st.running = false
	st.proc = nil
	st.startedAt = time.Time{}
	if msg != "" {
		st.lastError = msg
	}
	m.mu.Unlock()
	m.notifyTunnelsChanged()
}

// Stop останавливает туннель и снимает Enabled=false (на ребуте он сам не поднимется).
func (m *MasqueManager) Stop(ctx context.Context, id string) error {
	id = strings.TrimSpace(id)
	if id == "" {
		return fmt.Errorf("%w: не указан id туннеля", ErrInvalidInput)
	}
	st := m.stateFor(id)
	st.opMu.Lock()
	defer st.opMu.Unlock()

	tun, ok := m.svc.d.Store.GetMasqueTunnel(id)
	if ok && tun.Enabled {
		tun.Enabled = false
		if err := m.svc.d.Store.SaveMasqueTunnel(*tun); err != nil {
			return err
		}
	}

	m.stopSupervisorLocked(st)
	m.mu.Lock()
	st.lastError = ""
	m.mu.Unlock()
	m.removeRuntimeConfig(id)

	if ok && m.svc.d.MasqueRuntime != nil {
		_ = m.svc.d.MasqueRuntime.DownNDMS(ctx, tun.NDMSName, masqueNDMSDesc(tun), "")
	}
	if !ok {
		m.pruneIdleStateLocked(id, st)
		return fmt.Errorf("MASQUE-туннель %q не найден", id)
	}
	m.notifyTunnelsChanged()
	return nil
}

func (m *MasqueManager) stopSupervisorLocked(st *masqueProcState) {
	st.desiredUp = false
	m.mu.Lock()
	cancel := st.cancel
	st.cancel = nil
	m.mu.Unlock()
	done := st.done
	if cancel != nil {
		cancel()
	}
	if done != nil {
		<-done
		st.done = nil
	}
	m.mu.Lock()
	st.running = false
	st.proc = nil
	st.startedAt = time.Time{}
	m.mu.Unlock()
}

// Delete останавливает туннель, удаляет NDMS OpkgTunN, временный конфиг и запись в хранилище.
func (m *MasqueManager) Delete(ctx context.Context, id string) error {
	id = strings.TrimSpace(id)
	if id == "" {
		return fmt.Errorf("%w: не указан id туннеля", ErrInvalidInput)
	}
	st := m.stateFor(id)
	st.opMu.Lock()
	defer st.opMu.Unlock()

	tun, ok := m.svc.d.Store.GetMasqueTunnel(id)
	if !ok {
		m.pruneIdleStateLocked(id, st)
		return fmt.Errorf("MASQUE-туннель %q не найден", id)
	}

	m.stopSupervisorLocked(st)
	m.mu.Lock()
	st.lastError = ""
	m.mu.Unlock()
	m.removeRuntimeConfig(id)

	if m.svc.d.MasqueRuntime != nil {
		if err := m.svc.d.MasqueRuntime.DeleteNDMS(ctx, tun.NDMSName, masqueNDMSDesc(tun), ""); err != nil {
			if tun.Enabled {
				tun.Enabled = false
				_ = m.svc.d.Store.SaveMasqueTunnel(*tun)
			}
			m.setProcError(st, err.Error(), true)
			return err
		}
	}
	if err := m.svc.d.Store.DeleteMasqueTunnel(id); err != nil {
		if tun.Enabled {
			tun.Enabled = false
			_ = m.svc.d.Store.SaveMasqueTunnel(*tun)
		}
		m.setProcError(st, err.Error(), true)
		return err
	}
	m.mu.Lock()
	delete(m.procs, id)
	m.mu.Unlock()
	m.notifyTunnelsChanged()
	return nil
}

// Swap обновляет параметры MASQUE (транспорт/SNI/порт/endpoint) и перезапускает процесс при работе.
func (m *MasqueManager) Swap(ctx context.Context, id, endpoint string, rawParams MasqueParams) error {
	id = strings.TrimSpace(id)
	if id == "" {
		return fmt.Errorf("%w: не указан id туннеля", ErrInvalidInput)
	}
	st := m.stateFor(id)
	st.opMu.Lock()
	defer st.opMu.Unlock()

	tun, ok := m.svc.d.Store.GetMasqueTunnel(id)
	if !ok {
		m.pruneIdleStateLocked(id, st)
		return fmt.Errorf("MASQUE-туннель %q не найден", id)
	}
	ep := strings.TrimSpace(endpoint)
	var epAddr netip.Addr
	if ep != "" {
		if err := validEndpoint(ep); err != nil {
			return err
		}
		ap, perr := netip.ParseAddrPort(ep)
		if perr != nil || !ap.Addr().Is4() {
			return fmt.Errorf("%w: для MASQUE поддерживаются только IPv4 endpoint'ы (%q)", ErrInvalidInput, ep)
		}
		epAddr = ap.Addr()
		if rawParams.Port == 0 && ap.Port() != 0 {
			rawParams.Port = int(ap.Port())
		}
	}
	params, err := normalizeMasqueParams(rawParams)
	if err != nil {
		return err
	}
	if ep != "" {
		tun.Endpoint = netip.AddrPortFrom(epAddr, uint16(params.Port)).String()
	} else {
		host := MasqueDefaultH3Endpoint
		if params.Transport == MasqueTransportHTTP2 {
			host = MasqueDefaultH2Endpoint
		}
		tun.Endpoint = fmt.Sprintf("%s:%d", host, params.Port)
	}
	tun.Masque = params

	if err := m.svc.d.Store.SaveMasqueTunnel(*tun); err != nil {
		return err
	}

	m.mu.Lock()
	closed := m.closed
	wasActive := st.running || st.cancel != nil
	m.mu.Unlock()
	if (!wasActive && !tun.Enabled) || closed {
		m.notifyTunnelsChanged()
		return nil
	}

	m.stopSupervisorLocked(st)
	var startErr error
	if m.svc.d.MasqueRuntime == nil || !m.svc.d.MasqueRuntime.Supported() {
		startErr = errors.New("MASQUE OpkgTun недоступен")
	} else if info := m.svc.usqueInfo(); !info.Available || info.Path == "" {
		startErr = errors.New("бинарник usque не установлен")
	} else {
		var proc masqueProcessHandle
		proc, startErr = m.startProcessOnce(ctx, info.Path, tun)
		if startErr == nil {
			m.launchSupervisorLocked(tun.ID, st, proc, "")
			return nil
		}
	}
	m.setProcError(st, startErr.Error(), true)
	if tun.Enabled {
		m.launchSupervisorLocked(tun.ID, st, nil, startErr.Error())
	}
	return startErr
}

// Rename переименовывает туннель в хранилище и NDMS (без перезапуска usque).
func (m *MasqueManager) Rename(ctx context.Context, id, newName string) error {
	id = strings.TrimSpace(id)
	if id == "" {
		return fmt.Errorf("%w: не указан id туннеля", ErrInvalidInput)
	}
	newName = strings.TrimSpace(newName)
	if newName == "" {
		return fmt.Errorf("%w: пустое имя туннеля", ErrInvalidInput)
	}
	st := m.stateFor(id)
	st.opMu.Lock()
	defer st.opMu.Unlock()

	tun, ok := m.svc.d.Store.GetMasqueTunnel(id)
	if !ok {
		m.pruneIdleStateLocked(id, st)
		return fmt.Errorf("MASQUE-туннель %q не найден", id)
	}
	prevDesc := masqueNDMSDesc(tun)
	renamedNDMS := false
	if m.svc.d.MasqueRuntime != nil {
		if err := m.svc.d.MasqueRuntime.RenameNDMS(ctx, tun.NDMSName, newName, prevDesc); err != nil {
			return err
		}
		renamedNDMS = true
	}
	tun.Name = newName
	tun.NDMSDesc = newName
	if err := m.svc.d.Store.SaveMasqueTunnel(*tun); err != nil {
		if renamedNDMS {
			undoCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
			_ = m.svc.d.MasqueRuntime.RenameNDMS(undoCtx, tun.NDMSName, prevDesc, newName)
			cancel()
		}
		return err
	}
	m.notifyTunnelsChanged()
	return nil
}

// StartAllEnabled поднимает все включённые MASQUE-туннели (при старте демона).
func (m *MasqueManager) StartAllEnabled(ctx context.Context) {
	if m == nil || m.svc == nil || m.svc.d.Store == nil {
		return
	}
	for _, tun := range m.svc.d.Store.MasqueTunnels() {
		if ctx.Err() != nil {
			return
		}
		if !tun.Enabled {
			continue
		}
		if err := m.start(ctx, tun.ID, true, false); err != nil {
			m.svc.logWarn("masque", tun.Name, "Автозапуск MASQUE не удался: "+err.Error())
		}
	}
}

// StopAll корректно завершает процессы usque при выключении демона, сохраняя Enabled=true в хранилище.
func (m *MasqueManager) StopAll() {
	if m == nil {
		return
	}
	m.mu.Lock()
	m.closed = true
	ids := make([]string, 0, len(m.procs))
	for id := range m.procs {
		ids = append(ids, id)
	}
	m.mu.Unlock()

	for _, id := range ids {
		st := m.stateFor(id)
		st.opMu.Lock()
		m.stopSupervisorLocked(st)
		st.opMu.Unlock()
	}
}

// Statuses возвращает публичные статусы всех MASQUE-туннелей (для UI).
func (m *MasqueManager) Statuses() []MasqueTunnelStatus {
	if m == nil || m.svc == nil || m.svc.d.Store == nil {
		return []MasqueTunnelStatus{}
	}
	list := m.svc.d.Store.MasqueTunnels()
	out := make([]MasqueTunnelStatus, 0, len(list))
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, t := range list {
		st := m.procs[t.ID]
		s := MasqueTunnelStatus{
			ID:        t.ID,
			Name:      t.Name,
			Enabled:   t.Enabled,
			OpkgIndex: t.OpkgIndex,
			Iface:     t.Iface,
			NDMSName:  t.NDMSName,
			AddressV4: t.AddressV4,
			Endpoint:  t.Endpoint,
			Masque:    t.Masque,
			WarpPlus:  t.Account.WarpPlus,
			CreatedAt: t.CreatedAt,
		}
		if st != nil {
			s.Running = st.running
			s.LastError = st.lastError
			if st.running {
				s.StartedAt = st.startedAt
			}
		}
		out = append(out, s)
	}
	return out
}

// TunnelRefs возвращает представления MASQUE-туннелей для Targets/автопилота.
func (m *MasqueManager) TunnelRefs() []TunnelRef {
	statuses := m.Statuses()
	out := make([]TunnelRef, 0, len(statuses))
	for _, s := range statuses {
		out = append(out, TunnelRef{
			Mode:      TargetMasque,
			ID:        s.ID,
			Name:      s.Name,
			Iface:     s.Iface,
			Endpoint:  s.Endpoint,
			AddressV4: s.AddressV4,
			IsWarp:    true,
			Running:   s.Running || s.Enabled,
			Masque:    &MasqueParams{Transport: s.Masque.Transport, SNI: s.Masque.SNI, Port: s.Masque.Port},
		})
	}
	return out
}

// GetRef возвращает TunnelRef одного MASQUE-туннеля.
func (m *MasqueManager) GetRef(id string) (*TunnelRef, error) {
	for _, r := range m.TunnelRefs() {
		if r.ID == id {
			c := r
			return &c, nil
		}
	}
	return nil, fmt.Errorf("MASQUE-туннель %q не найден", id)
}
