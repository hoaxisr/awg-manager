package singbox

import (
	"context"
	"log/slog"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"go.uber.org/goleak"
)

// F583: заглушка как на стенде 30.09 — `run` превращается в sleep (Clash API
// не открывает, а /proc-опознание видит «sleep», не «sing-box», и IsRunning
// отвечает «не работает» при живом ребёнке), `check` отрабатывает и выходит.
func writeEngineStub(t *testing.T) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "sing-box")
	script := "#!/bin/sh\ncase \"$1\" in\n  check) sleep 1; exit 0 ;;\n  run) exec sleep 30 ;;\nesac\n"
	if err := os.WriteFile(path, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return path
}

// newStubEngine — Process на заглушке с настоящими сигналами. Cleanup
// добивает всё, что осталось живым (иначе Close ждал бы мониторы вечно).
func newStubEngine(t *testing.T) (*Process, *[]*processGen) {
	t.Helper()
	dir := t.TempDir()
	p := NewProcess(writeEngineStub(t), filepath.Join(dir, "missing-config.d"), filepath.Join(dir, "sing-box.pid"))
	p.logDir = dir
	gens := &[]*processGen{}
	t.Cleanup(func() {
		for _, g := range *gens {
			if g.alive() {
				_ = syscall.Kill(g.pid, syscall.SIGKILL)
			}
		}
		p.Close()
	})
	return p, gens
}

// noteGen запоминает поколение, заспавненное последним Start.
func noteGen(p *Process, gens *[]*processGen) {
	if p.curGen == nil {
		return
	}
	for _, g := range *gens {
		if g == p.curGen {
			return
		}
	}
	*gens = append(*gens, p.curGen)
}

func liveEngines(gens []*processGen) int {
	n := 0
	for _, g := range gens {
		if g.alive() {
			n++
		}
	}
	return n
}

// startAndWaitOperator — Operator ровно для startAndWait: конфиг объявляет
// clash_api, поэтому гейт готовности включён, а Clash на закрытом порту
// готовым не станет никогда. Каталог конфига нужен preflight'у (F397).
func startAndWaitOperator(t *testing.T, p *Process) *Operator {
	t.Helper()
	if err := os.MkdirAll(p.configPath, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(p.configPath, "00-base.json"),
		[]byte(`{"experimental":{"clash_api":{"external_controller":"127.0.0.1:1"}}}`), 0o644); err != nil {
		t.Fatal(err)
	}
	prev := maxSingboxBootWait
	maxSingboxBootWait = 300 * time.Millisecond
	t.Cleanup(func() { maxSingboxBootWait = prev })
	return &Operator{
		proc:       p,
		configPath: p.configPath,
		clash:      NewClashClient("127.0.0.1:1"),
		log:        slog.Default(),
	}
}

// (a) Старт, признанный неудачным по готовности, гасит и пожинает СВОЕГО
// ребёнка до возврата ошибки, и после Close не остаётся ни одной горутины
// (монитор cmd.Wait в их числе).
func TestStartAndWait_ReadinessFailureReapsChild(t *testing.T) {
	ignore := goleak.IgnoreCurrent()
	p, gens := newStubEngine(t)
	o := startAndWaitOperator(t, p)

	if _, err := o.startAndWait(context.Background()); err == nil {
		t.Fatal("startAndWait = nil, want readiness error (Clash never answers)")
	}
	noteGen(p, gens)
	if len(*gens) != 1 {
		t.Fatalf("spawned generations = %d, want 1", len(*gens))
	}
	if (*gens)[0].alive() {
		t.Fatalf("engine pid %d still alive (not reaped) after failed start", (*gens)[0].pid)
	}
	p.Close()
	goleak.VerifyNone(t, ignore)
}

// (b) Череда неудачных стартов движка — как на стенде: холодный старт
// оркестратора (proc.Start без гейта) вперемешку с авто-рестартом сторожа
// (startAndWait, гейт не проходит) — оставляет не больше одного живого
// движка после каждого шага. До F583 каждый Start при «не работает» от
// IsRunning спавнил ещё одного, не трогая прежнего.
func TestProcess_FailedStartsLeaveAtMostOneEngine(t *testing.T) {
	p, gens := newStubEngine(t)
	o := startAndWaitOperator(t, p)

	for i := 0; i < 4; i++ {
		if err := p.Start(); err != nil {
			t.Fatalf("iter %d: Start: %v", i, err)
		}
		noteGen(p, gens)
		if n := liveEngines(*gens); n > 1 {
			t.Fatalf("iter %d after Start: %d live engines, want ≤1", i, n)
		}
		if _, err := o.startAndWait(context.Background()); err == nil {
			t.Fatalf("iter %d: startAndWait = nil, want readiness error", i)
		}
		noteGen(p, gens)
		if n := liveEngines(*gens); n > 1 {
			t.Fatalf("iter %d after startAndWait: %d live engines, want ≤1", i, n)
		}
	}
	if len(*gens) != 8 {
		t.Fatalf("spawned generations = %d, want 8", len(*gens))
	}
}

// Движок, у которого pid-файл пропал при живом ребёнке, гасится по ссылке
// на поколение, а не остаётся сиротой: следующий Start пожинает его и
// спавнит одного нового.
func TestProcess_StartReapsEngineWithoutPidFile(t *testing.T) {
	p, gens := newStubEngine(t)
	if err := p.Start(); err != nil {
		t.Fatalf("Start: %v", err)
	}
	noteGen(p, gens)
	if err := os.Remove(p.pidPath); err != nil {
		t.Fatal(err)
	}
	if err := p.Start(); err != nil {
		t.Fatalf("second Start: %v", err)
	}
	noteGen(p, gens)
	if len(*gens) != 2 {
		t.Fatalf("spawned generations = %d, want 2", len(*gens))
	}
	if (*gens)[0].alive() {
		t.Fatalf("first engine pid %d survived the second Start", (*gens)[0].pid)
	}
	if !(*gens)[1].alive() {
		t.Fatal("second engine is not running")
	}
}

// Короткоживущие вызовы бинаря (`check`) — не движок: рестарт движка их не
// трогает, даже когда они идут одновременно.
func TestProcess_EngineRestartSparesConcurrentCheck(t *testing.T) {
	p, gens := newStubEngine(t)
	v := NewValidator(p.binary)
	checkErr := make(chan error, 1)
	go func() { checkErr <- v.Validate(t.TempDir()) }()

	for i := 0; i < 2; i++ {
		if err := p.Start(); err != nil {
			t.Fatalf("Start %d: %v", i, err)
		}
		noteGen(p, gens)
	}
	if n := liveEngines(*gens); n != 1 {
		t.Fatalf("live engines = %d, want 1", n)
	}
	select {
	case err := <-checkErr:
		if err != nil {
			t.Fatalf("concurrent check failed (killed by engine restart?): %v", err)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("check did not finish")
	}
}

// (c) Обычный путь не изменился: живой опознанный движок — повторный Start
// no-op, Stop гасит его, пожинает, снимает pid-файл и метит выход как наш.
func TestProcess_NormalStartStopUnchanged(t *testing.T) {
	dir := t.TempDir()
	p := NewProcess("/bin/sleep", filepath.Join(dir, "config.d"), filepath.Join(dir, "sing-box.pid"))
	p.logDir = dir
	p.startCmd = func(bin string, args ...string) (*exec.Cmd, error) { return exec.Command("/bin/sleep", "30"), nil }
	exited := make(chan bool, 1)
	p.OnExit = func(_ error, _ string, deliberate bool) { exited <- deliberate }
	t.Cleanup(p.Close)

	spawned, err := p.StartSpawned()
	if err != nil || !spawned {
		t.Fatalf("StartSpawned = (%v, %v), want (true, nil)", spawned, err)
	}
	gen := p.curGen
	if spawned, err := p.StartSpawned(); err != nil || spawned {
		t.Fatalf("second StartSpawned = (%v, %v), want (false, nil) no-op", spawned, err)
	}
	if p.curGen != gen {
		t.Fatal("no-op Start replaced the generation")
	}
	if err := p.Stop(); err != nil {
		t.Fatalf("Stop: %v", err)
	}
	if gen.alive() {
		t.Fatal("engine not reaped after Stop")
	}
	if _, err := os.Stat(p.pidPath); !os.IsNotExist(err) {
		t.Fatalf("pid file left after Stop: %v", err)
	}
	select {
	case deliberate := <-exited:
		if !deliberate {
			t.Fatal("OnExit deliberate=false for our own Stop")
		}
	case <-time.After(10 * time.Second):
		t.Fatal("OnExit not called")
	}
}

// Fix round 1, п.1: pid-файл не записался — только что заспавненный ребёнок
// гасится сразу SIGKILL и пожинается до возврата Start (раньше SIGTERM +
// неограниченный Wait под startMu: ребёнок, не умерший от SIGTERM, вешал Start).
func TestProcess_WritePIDFailureKillsChild(t *testing.T) {
	dir := t.TempDir()
	pidPath := filepath.Join(dir, "pid-is-a-dir")
	if err := os.Mkdir(pidPath, 0o755); err != nil { // writePID упадёт с EISDIR
		t.Fatal(err)
	}
	p := NewProcess(writeEngineStub(t), filepath.Join(dir, "config.d"), pidPath)
	p.logDir = dir
	t.Cleanup(p.Close)
	var child *exec.Cmd
	p.startCmd = func(bin string, args ...string) (*exec.Cmd, error) {
		child = exec.Command(bin, args...)
		return child, nil
	}

	if err := p.Start(); err == nil {
		t.Fatal("Start = nil, want writePID error")
	}
	if child == nil || child.ProcessState == nil {
		t.Fatal("child not reaped before Start returned")
	}
	ws, ok := child.ProcessState.Sys().(syscall.WaitStatus)
	if !ok || !ws.Signaled() || ws.Signal() != syscall.SIGKILL {
		t.Fatalf("child exit = %v, want killed by SIGKILL", child.ProcessState)
	}
}

// Fix round 1, п.2: ребёнок пережил SIGKILL (D-state; здесь сигналы гасит
// seam) — Stop возвращает ошибку и оставляет pid-файл, чтобы после рестарта
// демона не заспавнился второй движок.
func TestProcess_StopKeepsPidFileWhenChildSurvivesKill(t *testing.T) {
	p, gens := newStubEngine(t)
	if err := p.Start(); err != nil {
		t.Fatalf("Start: %v", err)
	}
	noteGen(p, gens)
	p.signalFn = func(int, syscall.Signal) error { return nil }

	err := p.Stop()
	if err == nil || !strings.Contains(err.Error(), "survived SIGKILL") {
		t.Fatalf("Stop = %v, want survived SIGKILL error", err)
	}
	if _, err := os.Stat(p.pidPath); err != nil {
		t.Fatalf("pid file removed although engine is alive: %v", err)
	}
}

// Fix round 1, п.3: поколение, чей ребёнок уже умер сам (зомби, монитор ещё
// не пожал — например, упал сразу после SIGHUP в Reload), Stop не метит как
// «наш» выход: это падение. Живого ребёнка метит (см. NormalStartStopUnchanged).
func TestProcess_StopDoesNotMarkZombieDeliberate(t *testing.T) {
	cmd := exec.Command("/bin/true")
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = cmd.Wait() })
	pid := cmd.Process.Pid
	deadline := time.Now().Add(10 * time.Second)
	for !isZombie(pid) {
		if time.Now().After(deadline) {
			t.Fatal("child did not become a zombie")
		}
		time.Sleep(10 * time.Millisecond)
	}
	dir := t.TempDir()
	p := NewProcess("/bin/true", filepath.Join(dir, "config.d"), filepath.Join(dir, "pid"))
	p.logDir = dir
	p.signalFn = func(int, syscall.Signal) error { return nil }
	gen := &processGen{pid: pid, reaped: make(chan struct{}), proc: cmd.Process}
	p.curGen = gen

	_ = p.Stop() // ребёнок «не пожат» до конца — ошибка ожидаема
	if gen.deliberate.Load() {
		t.Fatal("Stop marked an already-dead (zombie) child as a deliberate exit")
	}
}

// F397: startAndWait (холодный старт, watchdog, ручной старт) проходит
// дешёвый preflight — конфиг с коллизией тегов до exec не доезжает, а
// ошибка называет оба файла.
func TestStartAndWait_StaticPreflightBlocksSpawn(t *testing.T) {
	p, gens := newStubEngine(t)
	t.Cleanup(p.Close)
	o := startAndWaitOperator(t, p)
	for _, f := range []string{"01-a.json", "10-tunnels.json"} {
		if err := os.WriteFile(filepath.Join(o.configPath, f),
			[]byte(`{"outbounds":[{"type":"direct","tag":"direct"}]}`), 0o644); err != nil {
			t.Fatal(err)
		}
	}

	_, err := o.startAndWait(context.Background())
	if err == nil || !strings.Contains(err.Error(), "10-tunnels.json") {
		t.Fatalf("startAndWait = %v, want ошибку коллизии с именами файлов", err)
	}
	noteGen(p, gens)
	if len(*gens) != 0 {
		t.Fatalf("движок запущен при коллизии: %d поколений", len(*gens))
	}
}

// F397: холодный старт оркестратора (Reload → Start) идёт через тот же
// дешёвый preflight — его validateLocked коллизию между файлами по имени
// файла не назовёт и протокол вне сборки не увидит.
func TestOrchestratorProcess_StaticPreflightBlocksSpawn(t *testing.T) {
	p, gens := newStubEngine(t)
	t.Cleanup(p.Close)
	o := startAndWaitOperator(t, p)
	for _, f := range []string{"01-a.json", "10-tunnels.json"} {
		if err := os.WriteFile(filepath.Join(o.configPath, f),
			[]byte(`{"outbounds":[{"type":"direct","tag":"direct"}]}`), 0o644); err != nil {
			t.Fatal(err)
		}
	}

	err := o.OrchestratorProcess().Start()
	if err == nil || !strings.Contains(err.Error(), "10-tunnels.json") {
		t.Fatalf("Start = %v, want ошибку коллизии с именами файлов", err)
	}
	noteGen(p, gens)
	if len(*gens) != 0 {
		t.Fatalf("движок запущен при коллизии: %d поколений", len(*gens))
	}
}
