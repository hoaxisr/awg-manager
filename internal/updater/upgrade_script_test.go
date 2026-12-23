//go:build linux

package updater

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// installs — `opkg install` пакета newVersion: prerm, новый бинарь, postinst.
func (b *upgradeBench) installs(version string) string {
	return "sh " + b.init + " stop\ncat > " + b.bin + " <<'EOF'\n" + versionScript(version) + "EOF\nsh " + b.init + " start >/dev/null 2>&1\n"
}

// Успех — запускается ровно та версия, которую ставили, и init-скрипт на
// месте; код opkg 0 ни о чём не говорит. При отказе пакет остаётся.
func TestUpgradeScript_Outcome(t *testing.T) {
	const (
		noDep   = "echo 'Collected errors:'; echo ' * pkg_hash_check_unresolved: cannot find dependency nosuchpkg for awg-manager'; "
		started = 2 // прежний демон и новый запуск
	)
	for _, c := range []struct {
		name   string
		opkg   func(b *upgradeBench) string
		fault  string // "" — успех
		starts int
	}{
		{"поставлена", func(b *upgradeBench) string { return b.installs(newVersion) + "exit 0" }, "", started},
		{"версия та же, код opkg 255", func(b *upgradeBench) string { return b.installs(newVersion) + "exit 255" }, "opkg rc=255", started},
		{"нет зависимости, осталась прежняя", func(*upgradeBench) string { return noDep + "exit 0" },
			"opkg rc=0, installed version is still " + oldVersion + ", not " + newVersion, 1},
		{"версия с тем же началом", func(b *upgradeBench) string { return b.installs(newVersion+"0") + "exit 0" },
			"opkg rc=0, installed version is still " + newVersion + "0, not " + newVersion, started},
		{"сборка develop вместо выпуска", func(b *upgradeBench) string { return b.installs(newVersion+"+r1") + "exit 0" },
			"opkg rc=0, installed version is still " + newVersion + "+r1, not " + newVersion, started},
		{"init-скрипт удалён, бинарь новый", func(b *upgradeBench) string {
			return "sh " + b.init + " stop\nprintf '%s' '" + strings.ReplaceAll(versionScript(newVersion), "'", `'\''`) + "' > " + b.bin + "\nrm " + b.init + "\nexit 0"
		}, "S99awg-manager is missing", started},
		{"распакован не до конца", func(b *upgradeBench) string {
			return "sh " + b.init + " stop\nprintf '\\177ELFjunk' > " + b.bin + "\nrm " + b.init + "\nexit 0"
		}, "awg-manager does not run, ", 1},
		{"пустой бинарь", func(b *upgradeBench) string { return "sh " + b.init + " stop\n: > " + b.bin + "\nexit 0" },
			"opkg rc=0, ", 1},
	} {
		t.Run(c.name, func(t *testing.T) {
			b := newUpgradeBench(t)
			initBefore := b.read(b.init)
			earlier := filepath.Join(filepath.Dir(b.ipk), "awg-manager_9.9.7_mipsel-3.4-kn.ipk")
			b.write(earlier, "x")
			b.startDaemon()
			code := b.run(c.opkg(b))
			log, syslog := b.read(b.log), b.read(b.logger)

			if (code == 0) != (c.fault == "") || !strings.Contains(syslog, c.fault) || strings.Contains(syslog, "FAILED") != (c.fault != "") {
				t.Errorf("код %d, syslog %q, want %q", code, syslog, c.fault)
			}
			if c.fault != "" && !strings.Contains(log, upgradeFailedMark+": opkg rc=") {
				t.Errorf("журнал без отказа: %q", log)
			}
			for _, ipk := range []string{b.ipk, earlier} { // пакет прежней неудачи — тоже
				if _, err := os.Stat(ipk); (err == nil) != (c.fault != "") {
					t.Errorf("%s остался = %v", filepath.Base(ipk), err == nil)
				}
			}
			if b.starts() != c.starts {
				t.Errorf("запусков %d, want %d", b.starts(), c.starts)
			}
			broken := c.name == "распакован не до конца" || c.name == "пустой бинарь"
			if b.alive(b.pid()) == broken {
				t.Errorf("панель работает = %v", !broken)
			}
			// Пакет распакован не до конца — в syslog и в причине для UI команда
			// починки, которая не запустит уборку туннелей и не тронет настройки.
			repair := broken || c.name == "init-скрипт удалён, бинарь новый"
			if repair != strings.Contains(upgradeFailureReason(log), upgradeRepairMark) || repair != strings.Contains(syslog, "tar xzOf "+b.ipk+" ./data.tar.gz | tar xzf - -C / && sh /opt/lib/opkg/info/awg-manager.postinst") {
				t.Errorf("команда починки: syslog %q", syslog)
			}
			if fi, err := os.Stat(b.init); err != nil || fi.Mode().Perm() != 0o755 || b.read(b.init) != initBefore {
				t.Errorf("init-скрипт не на месте: %v", err)
			}
			if _, err := os.Stat(b.initBackup); err == nil {
				t.Error("копия init-скрипта осталась")
			}
		})
	}
}

// Копия, оставшаяся от прерванной установки, не подменяет нынешний скрипт.
func TestUpgradeScript_StaleInitBackupIsNotUsed(t *testing.T) {
	b := newUpgradeBench(t)
	b.write(b.initBackup, "#!/bin/sh\necho stale\n")
	if err := os.Remove(b.init); err != nil {
		t.Fatal(err)
	}
	if code := b.run("exit 0"); code == 0 {
		t.Error("успех без init-скрипта")
	}
	if strings.Contains(b.read(b.init), "stale") {
		t.Error("возвращена чужая копия")
	}
}

// F933: список пакетов обновляется до установки, иначе зависимости качаются
// по протухшему списку.
func TestUpgradeScript_UpdatesListsBeforeInstall(t *testing.T) {
	b := newUpgradeBench(t)
	b.run("exit 1")
	if got, want := b.read(b.opkgCalls), "update\ninstall "+b.ipk+"\n"; got != want {
		t.Fatalf("opkg calls = %q, want %q", got, want)
	}
}

// Причина отказа без зависимости доходит до UI; шум о лишних файлах — нет.
func TestUpgradeFailureReason_DependencyWithoutNoise(t *testing.T) {
	log := "Collected errors:\n * pkg_hash_check_unresolved: cannot find dependency nosuchpkg for awg-manager\n"
	for _, f := range []string{"a", "b", "c", "d", "e", "f", "g"} {
		log += " * remove_obsolesced_files: unlinking /opt/" + f + " failed: No such file or directory.\n"
	}
	log += "Package awg-manager (9.9.8) installed in root is up to date.\nupgrade FAILED: opkg rc=0, installed version is still 9.9.8, not 9.9.9\n"
	want := "pkg_hash_check_unresolved: cannot find dependency nosuchpkg for awg-manager\n" +
		"upgrade FAILED: opkg rc=0, installed version is still 9.9.8, not 9.9.9"
	if got := upgradeFailureReason(log); got != want {
		t.Fatalf("reason = %q, want %q", got, want)
	}
}

// Скрипт ждёт от --version ровно ту строку, которую печатает демон.
func TestVersionOutputMatchesScript(t *testing.T) {
	src, err := os.ReadFile(filepath.Join("..", "..", "cmd", "awg-manager", "main.go"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(src), `fmt.Printf("awg-manager version %s\n", version)`) || !strings.Contains(upgradeScript, `"awg-manager version "*)`) {
		t.Fatal("вывод --version и проверка в скрипте разошлись")
	}
}
