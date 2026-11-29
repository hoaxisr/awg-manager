// internal/singbox/process.go
package singbox

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"

	"github.com/hoaxisr/awg-manager/internal/childproc"
)

// Process manages the sing-box process lifecycle (single-process model).
//
// stdout/stderr are written to tmpfs log files (not pipes — an orphaned
// sing-box used to die of SIGPIPE on its first write after awg-manager
// exited) and tailed line-by-line: each line is forwarded to
// OnStdoutLine/OnStderrLine (nil = silently consumed; stderr forwarding
// spans the entire process lifetime, so FATAL messages reach the app log
// even after the startup grace period passes) AND retained on disk so a
// startup failure can include the message in its returned error
// (readLogTail). cmd.Wait is monitored even past the grace window so
// OnExit fires on every post-grace exit (e.g. config-rejection FATAL
// after rule-set fetch).
type Process struct {
	binary     string
	configPath string
	pidPath    string

	// logDir is the directory holding this process's stdout/stderr log
	// files. Defaults to procLogDir (set by NewProcess); zero-value
	// Process{} in tests falls back to the procLogDir var-seam via
	// effectiveLogDir.
	logDir string

	// OnStderrLine is invoked once per newline-terminated line written to
	// sing-box's stderr. Nil = stderr is silently consumed (still scanned,
	// just not forwarded). Set by Operator construction.
	OnStderrLine func(string)

	// OnStdoutLine is invoked once per line written to sing-box's stdout.
	// Nil = stdout is silently consumed. Set by Operator construction.
	OnStdoutLine func(string)

	// OnExit is invoked when cmd.Wait returns AFTER the startup grace
	// period — i.e., a "successful start that died later". The error is
	// the result of cmd.Wait (typically *exec.ExitError). The captured
	// stderr buffer (last ~16KB) is passed as the second argument.
	// deliberate is true when the exit was requested through Stop/Reload
	// (SIGTERM/SIGKILL from us) rather than being a crash — consumers use
	// it to keep crash counters honest (issue #456).
	OnExit func(err error, stderrTail string, deliberate bool)

	// ReloadNeedsRestart reports whether the running config has a tun inbound
	// AND the binary is not the pinned one. When true, Reload does a full
	// Stop+Start instead of SIGHUP: older sing-box re-opened the tun while the
	// old instance still held the fd — "TUNSETIFF: device or resource busy",
	// FATAL (stand 2026-06-17). The pinned build closes first and survives
	// SIGHUP (stand 2026-09-25). Nil = always SIGHUP. Set by Operator.
	ReloadNeedsRestart func() bool
	// StartedLineExpected — печатает ли уровень журнала sing-box строку
	// готовности «sing-box started» (INFO). nil — печатает. Читается при
	// спавне и фиксируется в поколении (уровень из настроек; если записанный
	// конфиг с ними разошёлся, Reload лишь подождёт до таймаута). При
	// warn/error строки нет — Reload шлёт SIGHUP сразу, как до правки (F637).
	StartedLineExpected func() bool

	// startMu serialises Start and Stop so concurrent callers (watchdog tick
	// + manual UI Restart) cannot both pass the IsRunning gate and spawn two
	// processes. IsRunning is intentionally NOT guarded — it is called by the
	// watchdog while a Start is in flight and must never block.
	startMu sync.Mutex

	// stderrMu protects lastStderr so OnExit / GetLastStderr concurrent.
	stderrMu   sync.RWMutex
	lastStderr string

	// curGen is the per-run state holder of the CURRENT process
	// generation; nil before the first spawn. Replaced by every
	// startLocked, flagged by stopLocked. Guarded by startMu (all writers
	// hold it); the exit-monitor goroutine never reads curGen — it closes
	// over ITS OWN generation, so a back-to-back stop→start can neither
	// clear the predecessor's deliberate flag nor leak the flag into the
	// successor run (issue #456 FIX-C: раньше один atomic.Bool на весь
	// Process сбрасывался следующим startLocked раньше, чем предыдущий
	// монитор успевал его прочитать, и наш же рестарт считался падением).
	curGen *processGen

	// tailCancel/tailDone track the CURRENT generation's tail goroutines
	// (see startTails). startLocked joins the PREVIOUS generation's tails
	// — cancel then <-tailDone — before truncating the log files for a new
	// spawn, so no old tail goroutine can ever be alive (mid-poll or about
	// to start one) when the truncate happens. This closes I1 (cross-
	// generation misdelivery) structurally: tailFile's own truncate
	// detection is a size-only heuristic (fi.Size() < offset) and misses a
	// same-size-or-larger replace landing within one poll window (≤500ms —
	// e.g. a quiet log at offset 0 replaying the entire next generation).
	// Only ever written by startLocked/AttachIfRunning (both guarded by
	// startMu); no other goroutine touches these fields.
	tailCancel context.CancelFunc
	tailDone   chan struct{}
	// monWG считает живые exit-мониторы спавненных поколений; Close ждёт их.
	monWG sync.WaitGroup

	// attached is true when the CURRENT generation's tails were raised by
	// AttachIfRunning (adopting a live sing-box from a previous awgm
	// instance) rather than by startLocked spawning a child. Guarded by
	// startMu. Reset to false by startLocked (the adopted process is being
	// superseded by a fresh spawn) and by stopLocked (the adopted process
	// was signalled and its death is confirmed/assumed) — either way the
	// next Start spawns a real child instead of no-op'ing.
	attached bool

	// For tests
	startCmd      func(bin string, args ...string) (*exec.Cmd, error)
	signalFn      func(pid int, sig syscall.Signal) error
	matchBinaryFn func(pid int) bool // nil = matchesBinary
}

// signal delivers sig to pid through the signalFn seam, falling back to
// the real syscall when the seam is unset (zero-value Process in tests).
func (p *Process) signal(pid int, sig syscall.Signal) error {
	if p.signalFn != nil {
		return p.signalFn(pid, sig)
	}
	return childproc.Signal(pid, sig)
}

// signalGen delivers sig to a spawned generation's child through its
// *os.Process (race-free against the monitor's cmd.Wait); the signalFn
// test seam still wins when set.
func (p *Process) signalGen(g *processGen, sig syscall.Signal) error {
	if p.signalFn != nil {
		return p.signalFn(g.pid, sig)
	}
	return g.proc.Signal(sig)
}

// processGen holds per-run (per-Start) state. One instance is created by
// each startLocked and captured by that run's exit-monitor goroutine;
// deliberate is atomic because stopLocked (under startMu) and the
// monitor goroutine (lock-free) touch it concurrently.
type processGen struct {
	// deliberate is true when this run's exit was requested via Stop
	// (including the stop phase of Reload/restart) rather than being a
	// crash. Set by stopLocked BEFORE signalling, so it is already
	// observable when cmd.Wait returns.
	deliberate atomic.Bool
	// pid — дочерний процесс этого поколения; reaped закрывается, когда
	// cmd.Wait вернулся (ребёнок пожат). Это единственный источник правды
	// «наш движок ещё жив»: pid-файл и /proc-опознание (IsRunning) могут
	// сказать «не работает» при живом ребёнке (F583), и тогда без этой
	// ссылки его никто не гасил.
	pid    int
	reaped chan struct{}
	// started закрывается, когда хвост stderr видит «sing-box started»: до
	// этой строки SIGHUP процесс убивает (F637, см. waitStarted).
	// expectStarted — печатает ли её уровень журнала, с которым поколение
	// заспавнено (INFO и ниже); при warn/error ждать нечего.
	started       chan struct{}
	expectStarted bool
	// proc — сигналы ребёнку идут через него: os.Process.Signal
	// синхронизирован с wait4 и после пожатия отвечает ErrProcessDone, а не
	// бьёт по переиспользованному pid, как голый kill(pid).
	proc *os.Process
}

// alive reports whether this generation's child has not been reaped yet.
func (g *processGen) alive() bool {
	select {
	case <-g.reaped:
		return false
	default:
		return true
	}
}

func NewProcess(binary, configPath, pidPath string) *Process {
	return &Process{
		binary:     binary,
		configPath: configPath,
		pidPath:    pidPath,
		logDir:     procLogDir,
		startCmd: func(bin string, args ...string) (*exec.Cmd, error) {
			return exec.Command(bin, args...), nil
		},
		// signalFn не задан: nil = настоящие сигналы (signal/signalGen).
	}
}

const (
	stderrBufferSize = 16 * 1024

	defaultSingboxGOMEMLimit = "128MiB"
	defaultSingboxGOGC       = "75"
)

// Переменная ради тестов: «умер сразу» на загруженной машине не укладывается в
// 500 мс. Досрочный выход Start возвращает не дожидаясь срока.
var startupGracePeriod = 500 * time.Millisecond

// Start launches sing-box with `sing-box run -c <configPath>` and records PID.
// Returns within startupGracePeriod. If sing-box exits before the grace
// elapses, the returned error includes the last stderr output. If sing-box
// exits AFTER the grace period (the typical way config-validation fails on
// rule-set fetch), p.OnExit is invoked in a background goroutine and the
// PID file is cleaned up — callers must rely on OnExit / IsRunning to
// observe these late deaths.
//
// Start acquires startMu so concurrent callers cannot both pass the IsRunning
// gate and spawn duplicate processes. IsRunning is intentionally lock-free.
// Обёртка над StartSpawned для интерфейсов, которым не нужен признак
// фактического спавна (orchestrator.ProcessController).
func (p *Process) Start() error {
	_, err := p.StartSpawned()
	return err
}

// StartSpawned is Start that additionally reports whether a NEW process
// was actually forked (spawned=false, err=nil — no-op: процесс уже
// работал). Нужен честной атрибуции backoff-бюджета: проигравший гонку
// watchdog/router reconcile не должен жечь Allow за чужой рестарт
// (issue #456 FIX-E) и не должен двигать NoteProcessStart (FIX-I).
func (p *Process) StartSpawned() (spawned bool, err error) {
	p.startMu.Lock()
	defer p.startMu.Unlock()
	return p.startLocked()
}

// startLocked is the lock-free body of Start. Must be called with startMu held.
func (p *Process) startLocked() (spawned bool, err error) {
	if running, _ := p.IsRunning(); running {
		return false, nil
	}
	// Инвариант F583: не больше одного движка (`sing-box run`) на Process.
	// IsRunning мог ответить «нет» при живом ребёнке прошлого поколения
	// (pid-файл снят, /proc-опознание не сошлось, Stop сдался после
	// SIGKILL) — тогда прежде чем спавнить, гасим и пожинаем его штатным
	// stopLocked. Не пожат — не спавним второй.
	if p.curGen != nil && p.curGen.alive() {
		_ = p.stopLocked()
		if p.curGen.alive() {
			return false, fmt.Errorf("previous sing-box pid %d not reaped after SIGKILL", p.curGen.pid)
		}
	}
	if err := os.MkdirAll(filepath.Dir(p.pidPath), 0755); err != nil {
		return false, err
	}
	// Join the previous generation's tail goroutines BEFORE
	// openProcLog(truncate) below truncates the log files (see the
	// tailCancel/tailDone field comment for why this must be a join, not
	// just a cancel). tailFile selects on ctx.Done() in its poll loop, so
	// the join completes in at most one poll cycle — in practice near-
	// instant, since cancellation preempts the poll timer.
	//
	// Tradeoff: the exit-monitor's delayed drain (sleep 2*procLogTailPoll
	// then cancel, below) still runs for the normal death path, giving a
	// dying generation's tail goroutines one extra poll cycle to deliver
	// its last lines. This join overrides that on a rapid restart —
	// losing at most the dead generation's final drain cycle — in
	// exchange for correct attribution (no bytes of the new generation
	// can ever reach the old generation's tail).
	p.joinTailsLocked()
	// Whatever generation held tailCancel/tailDone above (adopted or
	// spawned) is being superseded by this fresh spawn.
	p.attached = false
	cmd, err := p.startCmd(p.binary, "run", "-C", p.configPath)
	if err != nil {
		return false, err
	}
	cmd.Env = singboxRuntimeEnv(os.Environ())

	logDir := p.effectiveLogDir()
	outPath := filepath.Join(logDir, procOutLogName)
	errPath := filepath.Join(logDir, procErrLogName)
	outF, err := openProcLog(outPath, true)
	if err != nil {
		return false, fmt.Errorf("open sing-box stdout log: %w", err)
	}
	errF, err := openProcLog(errPath, true)
	if err != nil {
		_ = outF.Close()
		return false, fmt.Errorf("open sing-box stderr log: %w", err)
	}
	cmd.Stdout = outF
	cmd.Stderr = errF
	childproc.SetProcessGroup(cmd)

	p.setLastStderr("")

	if err := cmd.Start(); err != nil {
		_ = outF.Close()
		_ = errF.Close()
		return false, fmt.Errorf("start sing-box: %w", err)
	}
	// The child holds its own duplicated fds after fork/exec; the
	// parent's copies are no longer needed.
	_ = outF.Close()
	_ = errF.Close()

	// Fresh spawn: tail from the start of the (just-truncated) log files.
	started := make(chan struct{})
	var startedOnce sync.Once
	tailCtx, tailCancel := p.startTails(false, func() { startedOnce.Do(func() { close(started) }) })

	if err := p.writePID(cmd.Process.Pid); err != nil {
		// Ребёнок только что заспавнен и ещё ничего не делал — гасим сразу
		// SIGKILL: SIGTERM + неограниченный Wait под startMu вешал бы Start,
		// если процесс SIGTERM не обработает.
		_ = cmd.Process.Kill()
		_ = cmd.Wait()
		tailCancel()
		return false, err
	}
	// Свежая генерация процесса со своим «not a deliberate stop» флагом;
	// stopLocked взводит его перед сигналом. Монитор ниже замыкается на
	// СВОЮ генерацию, поэтому следующий Start (создающий новую) не может
	// ретроактивно очистить флаг предшественника (FIX-C).
	gen := &processGen{pid: cmd.Process.Pid, reaped: make(chan struct{}), proc: cmd.Process,
		started: started, expectStarted: p.StartedLineExpected == nil || p.StartedLineExpected()}
	p.curGen = gen
	errCh := make(chan error, 1)
	go func() {
		err := cmd.Wait()
		close(gen.reaped)
		errCh <- err
	}()
	select {
	case waitErr := <-errCh:
		// Хвост читаем ДО удаления pidfile: его исчезновение разблокирует
		// Start преемника, который truncate'ит err.log (см. пост-grace ветку).
		msg := strings.TrimSpace(readLogTail(errPath, stderrBufferSize))
		p.cleanupPidIfOurs(cmd.Process.Pid)
		if msg == "" {
			if waitErr != nil {
				msg = waitErr.Error()
			} else {
				msg = "no output on stderr"
			}
		}
		safeMsg := sanitizeSingboxLogText(msg)
		p.setLastStderr(safeMsg)
		// Delay the cancel by one poll cycle so the tail goroutines get a
		// chance to deliver the process's dying lines to OnStderrLine
		// before they stop; the returned error already carries the tail
		// read directly from disk above, so this does not block the
		// caller.
		p.monWG.Add(1)
		go func() {
			defer p.monWG.Done()
			drainTails(tailCtx)
			tailCancel()
		}()
		return true, fmt.Errorf("sing-box exited during startup: %s", safeMsg)
	case <-time.After(startupGracePeriod):
		myPid := cmd.Process.Pid
		p.monWG.Add(1)
		go func() {
			defer p.monWG.Done()
			waitErr := <-errCh
			// Читаем флаг СВОЕЙ генерации: stopLocked взводит его до
			// сигнала, а генерация следующего Start — отдельный объект,
			// так что здесь честный ответ «этот выход был наш» даже при
			// мгновенном stop→start (FIX-C).
			deliberate := gen.deliberate.Load()
			// Capture the tail BEFORE removing the pidfile: cmd.Wait
			// already returned, so this generation's writes are fully
			// visible on disk, while a successor startLocked
			// (tun-restart/watchdog) is unblocked exactly by the pidfile
			// removal and truncates err.log. A read after cleanup raced
			// that truncate (CI flake: empty tail) — phantom lastError
			// overwriting the new gen's setLastError(""), and the OOM
			// heuristic (stderrTail=="" && exitedBySIGKILL) defeated.
			// Mirrors the immediate-exit branch above.
			tail := strings.TrimSpace(readLogTail(errPath, stderrBufferSize))
			p.cleanupPidIfOurs(myPid)
			safeTail := sanitizeSingboxLogText(tail)
			p.setLastStderr(safeTail)
			// Give the tail goroutines one poll cycle to catch the
			// process's last lines before cancelling them.
			drainTails(tailCtx)
			tailCancel()
			if p.OnExit != nil {
				p.OnExit(waitErr, safeTail, deliberate)
			}
		}()
		return true, nil
	}
}

// AttachIfRunning adopts a live sing-box left running by a previous awgm
// instance (e.g. after an in-place update/restart of the daemon itself):
// if the pid file names a live, identity-matched process, it raises this
// generation's tail goroutines with fromEnd=true (so the pre-adoption
// history already on disk is not replayed into the app log) and returns
// (true, pid). A no-op process — already attached, or a generation already
// spawned/attached (tailCancel != nil) — returns (false, 0), so a repeat
// call or a call after StartSpawned never raises a second tail set.
//
// The adopted process is NOT under our direct control the way a spawned
// child is: there is no cmd.Wait, so OnExit never fires for it and no
// exit-code/deliberate flag is ever known. Its death is observed
// indirectly — the next watchdog IsRunning tick sees the pid gone — and
// only the tail of its err-log (not a captured stderr buffer) is
// available for diagnostics. Lifecycle control (skip/SIGHUP/stop) works
// by pid exactly as for a spawned process (orchestrator, Stop, Reload all
// go through readPID/signal, which do not care who forked the pid).
func (p *Process) AttachIfRunning() (bool, int) {
	p.startMu.Lock()
	defer p.startMu.Unlock()
	if p.attached || p.tailCancel != nil {
		return false, 0
	}
	running, pid := p.IsRunning()
	if !running {
		return false, 0
	}
	// Транзиционный шим #562: sing-box, заспавненный сборкой до фикса
	// O_APPEND в openProcLog, держит ПОЗИЦИОННЫЙ fd лога — после
	// self-ротации каждая его запись оставляет растущую NUL-дыру,
	// которую tail вынужден перечитывать. Такой процесс не адоптируем:
	// гасим, boot-путь заспавнит свежий с O_APPEND-fd.
	if logFdNeedsRespawn(pid) {
		_ = p.stopLocked()
		return false, 0
	}
	p.startTails(true, nil)
	p.attached = true
	return true, pid
}

// logFdNeedsRespawn сообщает, пишет ли процесс stderr в ОБЫЧНЫЙ ФАЙЛ
// позиционным fd (без O_APPEND в /proc/<pid>/fdinfo/2; flags там в
// восьмеричной записи). Только эта комбинация — след спавна сборкой до
// фикса #562; пайп/терминал (тесты, ручной запуск) и любая ошибка
// чтения/парсинга — fail-open (false): адопции не мешаем.
func logFdNeedsRespawn(pid int) bool {
	fi, err := os.Stat(fmt.Sprintf("/proc/%d/fd/2", pid))
	if err != nil || !fi.Mode().IsRegular() {
		return false
	}
	b, err := os.ReadFile(fmt.Sprintf("/proc/%d/fdinfo/2", pid))
	if err != nil {
		return false
	}
	for _, ln := range strings.Split(string(b), "\n") {
		rest, ok := strings.CutPrefix(ln, "flags:")
		if !ok {
			continue
		}
		flags, err := strconv.ParseUint(strings.TrimSpace(rest), 8, 64)
		if err != nil {
			return false
		}
		return flags&syscall.O_APPEND == 0
	}
	return false
}

// effectiveLogDir returns p.logDir, falling back to the procLogDir
// var-seam for zero-value Process{} constructed directly (tests).
func (p *Process) effectiveLogDir() string {
	if p.logDir != "" {
		return p.logDir
	}
	return procLogDir
}

func (p *Process) errLogPath() string {
	return filepath.Join(p.effectiveLogDir(), procErrLogName)
}

// startTails запускает tail-горутины логов текущего поколения, кладёт
// cancel/done в p.tailCancel/p.tailDone (см. комментарий у полей — join
// следующим startLocked) и возвращает cancel для локального использования
// вызывающим (delayed drain на нормальном пути смерти процесса).
// fromEnd=true — адопция (не реиграть историю). done закрывается только
// когда ОБЕ tail-горутины вернулись (WaitGroup), так что join в
// startLocked не может проскочить, пока одна из них ещё дочитывает файл.
// onStarted (может быть nil) зовётся на строке готовности «sing-box started».
func (p *Process) startTails(fromEnd bool, onStarted func()) (context.Context, context.CancelFunc) {
	logDir := p.effectiveLogDir()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	var wg sync.WaitGroup
	wg.Add(2)
	go func() {
		defer wg.Done()
		tailFile(ctx, filepath.Join(logDir, procOutLogName), fromEnd, func(l string) {
			if p.OnStdoutLine != nil {
				p.OnStdoutLine(l)
			}
		})
	}()
	go func() {
		defer wg.Done()
		tailFile(ctx, filepath.Join(logDir, procErrLogName), fromEnd, func(l string) {
			if onStarted != nil && strings.Contains(l, "sing-box started") {
				onStarted()
			}
			if p.OnStderrLine != nil {
				p.OnStderrLine(l)
			}
		})
	}()
	go func() {
		wg.Wait()
		close(done)
	}()
	p.tailCancel = cancel
	p.tailDone = done
	return ctx, cancel
}

// drainTails — пауза перед отменой tail'ов после смерти процесса, чтобы они
// дочитали предсмертные строки. Обрывается, если tail'ы уже сняты (Close или
// join следующего поколения): ждать больше нечего.
func drainTails(tailCtx context.Context) {
	select {
	case <-time.After(2 * procLogTailPoll):
	case <-tailCtx.Done():
	}
}

// joinTailsLocked снимает tail-горутины текущего поколения и ждёт их; поля
// обнуляются — поколение закрыто. Только под startMu.
func (p *Process) joinTailsLocked() {
	if p.tailCancel == nil {
		return
	}
	p.tailCancel()
	<-p.tailDone
	p.tailCancel, p.tailDone = nil, nil
}

func singboxRuntimeEnv(base []string) []string {
	env := append([]string(nil), base...)
	env = appendEnvDefault(env, "GOMEMLIMIT", defaultSingboxGOMEMLimit)
	env = appendEnvDefault(env, "GOGC", defaultSingboxGOGC)
	return env
}

func appendEnvDefault(env []string, key, value string) []string {
	prefix := key + "="
	for _, item := range env {
		if strings.HasPrefix(item, prefix) {
			return env
		}
	}
	return append(env, prefix+value)
}

// Binary returns the path to the sing-box executable used by this
// process. Inspector and other tools shell out to it for rule-set match.
func (p *Process) Binary() string {
	return p.binary
}

// LastStderr returns the most recent captured stderr tail (~16KB) from the
// last sing-box run. Empty when there has been no exit since process start.
func (p *Process) LastStderr() string {
	p.stderrMu.RLock()
	defer p.stderrMu.RUnlock()
	return p.lastStderr
}

func (p *Process) setLastStderr(s string) {
	p.stderrMu.Lock()
	p.lastStderr = s
	p.stderrMu.Unlock()
}

// Stop sends SIGTERM, then SIGKILL after grace period.
// Stop acquires startMu so it cannot interleave with an in-flight Start.
func (p *Process) Stop() error {
	p.startMu.Lock()
	defer p.startMu.Unlock()
	return p.stopLocked()
}

// Close снимает tail-горутины текущего поколения и ждёт exit-мониторы
// спавненных поколений. Сам процесс не трогает — это teardown владельца
// (тесты зовут в t.Cleanup), а не Stop: монитор живого процесса вернётся
// только с его смертью. Без Close tail'ы переживают тест и читают чужое
// состояние (race-job CI 07.09, F127). monWG ждём вне startMu: монитор
// зовёт OnExit, которому startMu может понадобиться.
func (p *Process) Close() {
	p.startMu.Lock()
	p.joinTailsLocked()
	p.startMu.Unlock()
	p.monWG.Wait()
}

// stopLocked is the lock-free body of Stop. Must be called with startMu held.
func (p *Process) stopLocked() error {
	// Живой ребёнок текущего поколения — цель независимо от pid-файла:
	// файл мог быть уже снят или указывать на чужой pid, а ребёнок жив
	// (F583). Его смерть наблюдаем по reaped (cmd.Wait вернулся), а не по
	// kill(0), который проходит и на незапожатом зомби. Без живого
	// поколения — прежний путь по pid-файлу (адоптированный процесс).
	gen := p.curGen
	if gen != nil && !gen.alive() {
		gen = nil
	}
	var pid int
	if gen != nil {
		pid = gen.pid
	} else {
		var err error
		if pid, err = p.readPID(); err != nil {
			return nil // nothing to stop
		}
	}
	alive := func() bool {
		if gen != nil {
			return gen.alive()
		}
		return isAlive(pid)
	}
	sig := func(s syscall.Signal) {
		if gen != nil {
			_ = p.signalGen(gen, s)
			return
		}
		_ = p.signal(pid, s)
	}
	// Mark the upcoming exit of the CURRENT generation as deliberate
	// BEFORE the signal lands so its exit-monitor goroutine never
	// mistakes our own SIGTERM/SIGKILL for a crash. Метим только живого
	// ребёнка: уже пожатое поколение или зомби (умер сам, монитор ещё не
	// пожал — например, упал сразу после SIGHUP в Reload) — это падение,
	// а не наш стоп. Процесс из pid-файла, спавненный не нами (предыдущий
	// awgm), монитора не имеет — метить нечего.
	if gen != nil && !isZombie(pid) {
		gen.deliberate.Store(true)
	}
	sig(syscall.SIGTERM)
	// Wait up to 3s
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		if !alive() {
			break
		}
		time.Sleep(100 * time.Millisecond)
	}
	if alive() {
		sig(syscall.SIGKILL)
		// Brief poll for the kernel to reap the SIGKILL'd process before
		// removing the pid record. Without this, a follow-up Start that
		// sees a missing pidfile could spawn a second process alongside
		// a not-yet-dead-but-being-killed one.
		killDeadline := time.Now().Add(500 * time.Millisecond)
		for time.Now().Before(killDeadline) {
			if !alive() {
				break
			}
			time.Sleep(50 * time.Millisecond)
		}
	}
	// Пережил SIGKILL (D-state) — процесс не остановлен: pid-файл
	// оставляем, чтобы IsRunning (и демон после своего рестарта) видел
	// живой движок и не спавнил второй, и честно возвращаем ошибку.
	if alive() {
		return fmt.Errorf("sing-box pid %d survived SIGKILL", pid)
	}
	// Whether this pid was ours (spawned) or adopted, it is gone — the
	// next Start must spawn a real child rather than treating a stale
	// attached=true as "already running". No-op for a spawned process
	// (already false).
	p.attached = false
	_ = os.Remove(p.pidPath)
	return nil
}

// isZombie reports whether pid has exited but is not reaped yet (state Z
// in /proc/<pid>/stat). Ошибка чтения — false: считаем живым, как раньше.
func isZombie(pid int) bool {
	b, err := os.ReadFile(fmt.Sprintf("/proc/%d/stat", pid))
	if err != nil {
		return false
	}
	i := strings.LastIndexByte(string(b), ')')
	return i >= 0 && i+2 < len(b) && b[i+2] == 'Z'
}

// reloadReadyWait — сколько Reload ждёт строки готовности свежего поколения
// перед SIGHUP: столько же, сколько проект вообще даёт загрузке движка
// (maxSingboxBootWait). Var — шов для тестов.
var reloadReadyWait = maxSingboxBootWait

// Reload acquires startMu for the entire stop+start sequence so callers
// to concurrent Start/Stop see a single atomic transition. Worst-case
// hold time is ~3.65s on the SIGHUP-failure path (3s SIGTERM poll +
// 500ms startup grace + overhead). Callers waiting on the mutex during
// a stuck Reload may appear hung — that is the price of "Reload is
// atomic w.r.t. concurrent restarts".
//
// Before taking startMu, Reload waits (up to reloadReadyWait) for a fresh
// generation to print «sing-box started» — see waitStarted (F637); the
// call may therefore take as long as a boot, while the lock is not held.
//
// Reload sends SIGHUP; on failure, falls back to stop + start.
// The lock-free helpers startLocked/stopLocked are used internally to
// avoid a reentrant-lock deadlock.
func (p *Process) Reload() error {
	for {
		g, wasAlive, died := p.waitStarted()
		p.startMu.Lock()
		if p.curGen != g {
			// Пока ждали без лока, появилось новое поколение (параллельный
			// Reload ушёл в stop+start): ждём уже его готовности.
			p.startMu.Unlock()
			continue
		}
		if died || (g != nil && (g.deliberate.Load() || (wasAlive && !g.alive()))) {
			// Процесс умер или был намеренно остановлен, пока мы ждали
			// (или до/во время удержания startMu в Stop()): поднимать
			// его здесь — значит отменить более поздний Stop.
			p.startMu.Unlock()
			return nil
		}
		break
	}
	defer p.startMu.Unlock()

	pid, err := p.readPID()
	if err != nil {
		_, err := p.startLocked() // no process, start fresh
		return err
	}
	// Не пиннутый бинарь не переживает SIGHUP с tun-инбаундом (см.
	// ReloadNeedsRestart) — full restart instead. Covers every reload path
	// (scheduler rule-set refresh, tunnel ApplyConfig, orchestrator) since they
	// all funnel through here.
	if p.ReloadNeedsRestart != nil && p.ReloadNeedsRestart() {
		_ = p.stopLocked()
		_, err := p.startLocked()
		return err
	}
	if err := p.signal(pid, syscall.SIGHUP); err != nil {
		// SIGHUP failed; full restart
		_ = p.stopLocked()
		_, err := p.startLocked()
		return err
	}
	time.Sleep(150 * time.Millisecond)
	// Full liveness+identity check, not a bare kill(0): if the SIGHUP'd process
	// exited and its pid was recycled within the window, isAlive alone would
	// pass on a foreign process. pidMatch closes that stale-pid hazard.
	if !isAlive(pid) || !p.pidMatch(pid) {
		_, err := p.startLocked()
		return err
	}
	return nil
}

// waitStarted — до SIGHUP свежее поколение должно дойти до «sing-box
// started» (F637). Раньше SIGHUP убивает процесс двумя путями: до
// signal.Notify в run() — действием по умолчанию («signal: hangup»), а во
// время create()/Start — отменой старта (выход со статусом 1).
//
// Ждём ДО захвата startMu: держать его минуту значило бы блокировать Stop,
// Close и старт. По таймауту не перезапускаем, а шлём SIGHUP как раньше —
// перезапуск убил бы честно грузящийся движок, и поток reload'ов не дал бы
// ему подняться никогда. Ждём только поколение, у которого строку обещал
// уровень журнала НА МОМЕНТ СПАВНА (expectStarted); принятый извне процесс
// (AttachIfRunning) curGen не заводит — он давно работает.
// Возвращает поколение, которое ждали (Reload сверит его с curGen под
// локом), и died — умерло ли оно за время ожидания.
func (p *Process) waitStarted() (g *processGen, wasAlive, died bool) {
	p.startMu.Lock()
	g = p.curGen
	wasAlive = g != nil && g.alive()
	p.startMu.Unlock()
	if g == nil || !g.expectStarted {
		return g, wasAlive, false
	}
	// Уже умершее ДО вызова поколение (curGen после Stop/краша не
	// обнуляется) и уже готовое — без ожидания и без died: проверки
	// по отдельности, иначе select между двумя закрытыми каналами выбирал бы
	// исход случайно. died — ровно «умерло, пока ждали».
	select {
	case <-g.reaped:
		return g, wasAlive, false
	default:
	}
	select {
	case <-g.started:
		return g, wasAlive, false
	default:
	}
	select {
	case <-g.started:
	case <-g.reaped:
		return g, wasAlive, true
	case <-time.After(reloadReadyWait):
	}
	return g, wasAlive, false
}

// IsRunning checks if the PID in file is alive.
func (p *Process) IsRunning() (bool, int) {
	pid, err := p.readPID()
	if err != nil {
		return false, 0
	}
	if !isAlive(pid) {
		return false, pid
	}
	if !p.pidMatch(pid) {
		return false, pid
	}
	return true, pid
}

// pidMatch reports whether pid is our sing-box, using the test seam
// (matchBinaryFn) when set, otherwise the real /proc cmdline check.
func (p *Process) pidMatch(pid int) bool {
	match := p.matchBinaryFn
	if match == nil {
		match = p.matchesBinary
	}
	return match(pid)
}

// matchesBinary reports whether pid's /proc cmdline actually names our
// binary. The pid file lives on persistent flash, so after a power loss the
// recorded pid can belong to an arbitrary recycled process — without this
// check the watchdog thinks sing-box is up (tunnels stay down) and
// Stop/Reload would signal an innocent process. It also catches zombies
// (empty cmdline): a reaper lost to a self-restart exec leaves sing-box as a
// permanent zombie that still passes kill(pid,0).
func (p *Process) matchesBinary(pid int) bool {
	if p.binary == "" {
		return true // tests construct Process without a binary
	}
	b, err := os.ReadFile(fmt.Sprintf("/proc/%d/cmdline", pid))
	if err != nil {
		// Cannot verify identity: the pid vanished between the kill(0) probe
		// and the read (ENOENT), or the cmdline is unreadable (a permission
		// error — which for a daemon we spawn as our own user means the pid was
		// recycled to a foreign process). Neither is provably ours, so fail
		// closed: report not-ours rather than suppress a restart or signal an
		// unverified pid.
		return false
	}
	argv0, _, _ := strings.Cut(string(b), "\x00")
	if argv0 == "" {
		return false // zombie: cmdline is empty
	}
	return filepath.Base(argv0) == filepath.Base(p.binary)
}

// cleanupPidIfOurs removes the pid file ONLY if it currently contains the
// given pid. Best-effort ownership check: a successor Start can still race
// in between the readPID and os.Remove below, but the window is now
// microseconds rather than seconds — small enough that issue #40 process
// accumulation no longer reproduces in practice.
func (p *Process) cleanupPidIfOurs(myPid int) {
	curPid, err := p.readPID()
	if err != nil {
		return
	}
	if curPid != myPid {
		return
	}
	_ = os.Remove(p.pidPath)
}

// readPID parses the PID file.
func (p *Process) readPID() (int, error) {
	b, err := os.ReadFile(p.pidPath)
	if err != nil {
		return 0, err
	}
	return strconv.Atoi(strings.TrimSpace(string(b)))
}

func (p *Process) writePID(pid int) error {
	return os.WriteFile(p.pidPath, []byte(strconv.Itoa(pid)), 0644)
}

func isAlive(pid int) bool {
	if pid <= 0 {
		return false
	}
	return childproc.IsAlive(pid)
}
