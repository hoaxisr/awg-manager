//go:build linux

package updater

import (
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
)

const oldVersion, newVersion = "9.9.8", "9.9.9"

// versionScript — подставной бинарь панели.
func versionScript(version string) string {
	return "#!/bin/sh\n[ \"$1\" = --version ] && echo 'awg-manager version " + version + "'\nexit 0\n"
}

// upgradeBench — настоящий скрипт установки и настоящий S99awg-manager (с
// подставленными путями), вокруг них — подставные opkg, logger, pidof,
// start-stop-daemon и «демон».
type upgradeBench struct {
	t                               *testing.T
	dir, stubs                      string
	ipk, bin, init, pidFile, logger string
	log, initBackup, opkgCalls      string
}

func newUpgradeBench(t *testing.T) *upgradeBench {
	t.Helper()
	dir := t.TempDir()
	b := &upgradeBench{
		t: t, dir: dir, stubs: filepath.Join(dir, "stubs"),
		ipk: filepath.Join(dir, "awg-manager_"+newVersion+"_mipsel-3.4-kn.ipk"), bin: filepath.Join(dir, "awg-manager"),
		init: filepath.Join(dir, "S99awg-manager"), pidFile: filepath.Join(dir, "daemon.pid"),
		logger: filepath.Join(dir, "logger.out"), log: filepath.Join(dir, "upgrade.log"),
		initBackup: filepath.Join(dir, "S99.bak"), opkgCalls: filepath.Join(dir, "opkg.calls"),
	}
	if err := os.Mkdir(b.stubs, 0o755); err != nil {
		t.Fatal(err)
	}
	b.write(b.ipk, "ipk")
	b.write(b.bin, versionScript(oldVersion))

	src, err := os.ReadFile("../../entware/files/etc/init.d/S99awg-manager")
	if err != nil {
		t.Fatal(err)
	}
	s := string(src)
	for _, r := range [][2]string{
		// Свой PATH: иначе /sbin/start-stop-daemon машины важнее подставного.
		{`export PATH="/bin:/sbin:/usr/bin:/usr/sbin:/opt/bin:/opt/sbin:$PATH"`, ""},
		{`BIN="/opt/bin/awg-manager"`, `BIN="` + b.bin + `"`},
		{`PID_FILE="/var/run/awg-manager.pid"`, `PID_FILE="` + b.pidFile + `"`},
		{`DATA_DIR="/opt/etc/awg-manager"`, `DATA_DIR="` + dir + `/data"`},
		{`mkdir -p /var/run /opt/var/log`, `mkdir -p`},
	} {
		if !strings.Contains(s, r[0]) {
			t.Fatalf("в S99awg-manager нет %q — поправьте подстановку", r[0])
		}
		s = strings.Replace(s, r[0], r[1], 1)
	}
	b.write(b.init, s)

	// Демон: cmdline содержит «awg-manager», как у настоящего; завершается по TERM.
	daemon := filepath.Join(dir, "awg-manager-daemon")
	b.write(daemon, "#!/bin/sh\ntrap 'kill $!; exit 0' TERM\nsleep 600 & wait\n")
	// Как busybox -b, но дескрипторы НЕ закрывает: журнал обязан закрыть скрипт.
	b.stub("start-stop-daemon", `echo start >> `+dir+`/starts
sh `+daemon+` &
echo $! > `+b.pidFile)
	b.stub("logger", `echo "$@" >> `+b.logger)
	b.stub("pidof", "exit 1")
	t.Cleanup(func() {
		if pid := b.pid(); pid > 0 {
			_ = syscall.Kill(pid, syscall.SIGTERM)
		}
	})
	return b
}

func (b *upgradeBench) write(path, body string) {
	b.t.Helper()
	if err := os.WriteFile(path, []byte(body), 0o755); err != nil {
		b.t.Fatal(err)
	}
}

func (b *upgradeBench) stub(name, body string) {
	b.write(filepath.Join(b.stubs, name), "#!/bin/sh\n"+body+"\n")
}

func (b *upgradeBench) read(path string) string {
	raw, _ := os.ReadFile(path)
	return string(raw)
}

func (b *upgradeBench) pid() int {
	pid, _ := strconv.Atoi(strings.TrimSpace(b.read(b.pidFile)))
	return pid
}

func (b *upgradeBench) env() []string {
	return append(os.Environ(), "PATH="+b.stubs+":"+os.Getenv("PATH"))
}

func (b *upgradeBench) startDaemon() int {
	b.t.Helper()
	cmd := exec.Command("sh", b.init, "start")
	cmd.Env = b.env()
	if err := cmd.Run(); err != nil {
		b.t.Fatalf("S99 start: %v", err)
	}
	if b.pid() == 0 {
		b.t.Fatal("демон не запущен")
	}
	return b.pid()
}

// run выполняет скрипт так же, как startDetachedUpgrade: свой сеанс, вывод в
// файл журнала. opkgInstall — тело `opkg install`.
func (b *upgradeBench) run(opkgInstall string) (exitCode int) {
	b.t.Helper()
	b.stub("opkg", "echo \"$@\" >> "+b.opkgCalls+"\n[ \"$1\" = update ] && exit 0\n"+opkgInstall)
	b.stub("keenetic-sh", "exec sh -c \"$2\"") // /bin/sh Keenetic: аргументы после -c пропадают
	cmd := upgradeCommand(b.ipk, newVersion, b.bin, b.init, b.initBackup)
	cmd.Path = filepath.Join(b.stubs, "keenetic-sh")
	cmd.Args[2] = strings.Replace(cmd.Args[2], "sleep 2;", "", 1)
	cmd.Env = append(cmd.Env, "PATH="+b.stubs+":"+os.Getenv("PATH"))
	logf, err := os.Create(b.log)
	if err != nil {
		b.t.Fatal(err)
	}
	defer logf.Close()
	cmd.Stdout, cmd.Stderr = logf, logf
	setUpgradeDetachedProcess(cmd)
	if err := cmd.Run(); err != nil {
		ee, ok := err.(*exec.ExitError)
		if !ok {
			b.t.Fatal(err)
		}
		return ee.ExitCode()
	}
	return 0
}

func (b *upgradeBench) alive(pid int) bool {
	return pid > 0 && strings.Contains(b.read("/proc/"+strconv.Itoa(pid)+"/cmdline"), "awg-manager")
}

func (b *upgradeBench) starts() int { return strings.Count(b.read(b.dir+"/starts"), "start") }

// opkg отказал после prerm: демон остановлен, старый бинарь цел — скрипт
// поднимает панель, та переживает скрипт и не держит файл журнала.
func TestUpgradeScript_FailureAfterPrermRestartsDaemon(t *testing.T) {
	b := newUpgradeBench(t)
	old := b.startDaemon()
	code := b.run("sh " + b.init + " stop\nexit 255")

	if code == 0 || !strings.Contains(b.read(b.log), "upgrade FAILED: opkg rc=255") {
		t.Errorf("код %d, журнал %q — итог отказа потерян", code, b.read(b.log))
	}
	pid := b.pid()
	if pid == old || !b.alive(pid) {
		t.Fatalf("панель не поднята: pid %d (был %d)", pid, old)
	}
	for _, fd := range []string{"1", "2"} {
		if dst, err := os.Readlink("/proc/" + strconv.Itoa(pid) + "/fd/" + fd); err != nil || dst == b.log {
			t.Errorf("fd %s демона → %q (%v): журнал установки не отпущен", fd, dst, err)
		}
	}
	if !strings.Contains(b.read(b.logger), "FAILED") {
		t.Errorf("syslog = %q, нет строки об отказе", b.read(b.logger))
	}
	if _, err := os.Stat(b.ipk); err != nil {
		t.Error("пакет удалён после отказа")
	}
}

// opkg отказал до prerm: живой демон остаётся один и тот же.
func TestUpgradeScript_FailureBeforePrermKeepsDaemon(t *testing.T) {
	b := newUpgradeBench(t)
	old := b.startDaemon()
	if code := b.run("exit 255"); code == 0 {
		t.Error("код выхода 0 при отказе opkg")
	}
	if b.pid() != old || !b.alive(old) || b.starts() != 1 {
		t.Fatalf("pid %d → %d, запусков %d: живой демон задвоен или потерян", old, b.pid(), b.starts())
	}
}

// `S99awg-manager restart` из терминала панели: вместе с панелью закрывается и
// терминал, скрипт получает HUP (и PIPE, если его вывод читали) посреди
// остановки. Панель обязана подняться, и без унаследованного игнорирования.
func TestInitRestart_SurvivesLosingTerminal(t *testing.T) {
	// Запуск тестов под nohup: игнорируемый HUP скрипт вернуть уже не смог бы.
	sigs := make(chan os.Signal, 1)
	signal.Notify(sigs, syscall.SIGHUP, syscall.SIGPIPE)
	defer signal.Stop(sigs)

	for _, sig := range []syscall.Signal{syscall.SIGHUP, syscall.SIGPIPE} {
		t.Run(sig.String(), func(t *testing.T) {
			b := newUpgradeBench(t)
			old := b.startDaemon()
			realSleep, err := exec.LookPath("sleep")
			if err != nil {
				t.Fatal(err)
			}
			// Первая пауза скрипта — ожидание остановки демона.
			b.stub("sleep", `if [ ! -e `+b.dir+`/sent ]; then : > `+b.dir+`/sent; kill -`+strconv.Itoa(int(sig))+` $PPID; fi
exec `+realSleep+` "$@"`)
			cmd := exec.Command("sh", b.init, "restart")
			cmd.Env = b.env()
			err = cmd.Run()
			if b.starts() != 2 || err != nil {
				t.Fatalf("restart: %v, запусков %d, want 2", err, b.starts())
			}
			pid := b.pid()
			if pid == old || !b.alive(pid) {
				t.Fatalf("панель не поднята: pid %d (был %d)", pid, old)
			}
			_, ignored, _ := strings.Cut(b.read("/proc/"+strconv.Itoa(pid)+"/status"), "SigIgn:\t")
			ignored, _, _ = strings.Cut(ignored, "\n")
			mask, err := strconv.ParseUint(ignored, 16, 64)
			if err != nil {
				t.Fatal(err)
			}
			for _, s := range []syscall.Signal{syscall.SIGHUP, syscall.SIGPIPE} {
				if mask&(1<<(uint(s)-1)) != 0 {
					t.Errorf("демон унаследовал игнорирование %v (SigIgn %s)", s, ignored)
				}
			}
		})
	}
}
