//go:build linux

package updater

import (
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"
)

// packageScript — настоящий скрипт пакета с путями во временном каталоге.
// start S99 оставляет след, застал ли он журнал установки.
func packageScript(t *testing.T, name, upgradeLog string) (script, logPath, seen string) {
	t.Helper()
	root := t.TempDir()
	src, err := os.ReadFile("../../entware/control/" + name)
	if err != nil {
		t.Fatal(err)
	}
	script, logPath, seen = filepath.Join(root, name), filepath.Join(root, upgradeLogPath), filepath.Join(root, "seen")
	for path, body := range map[string]string{
		script:  strings.NewReplacer("/opt/", root+"/opt/", "/tmp/", root+"/tmp/", "/etc/nginx", root+"/etc/nginx").Replace(string(src)),
		logPath: upgradeLog,
		filepath.Join(root, "opt/etc/init.d/S99awg-manager"): "#!/bin/sh\n[ \"$1\" = start ] && [ -e " + logPath + " ] && touch " + seen + "\nexit 0\n",
		filepath.Join(root, "stubs/sleep"):                   "#!/bin/sh\n",
	} {
		writeScriptFile(t, path, body)
	}
	return script, logPath, seen
}

func writeScriptFile(t *testing.T, path, body string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o755); err != nil {
		t.Fatal(err)
	}
}

func runPackageScript(t *testing.T, script string, args ...string) {
	t.Helper()
	cmd := exec.Command("sh", append([]string{script}, args...)...)
	cmd.Env = append(os.Environ(), "PATH="+filepath.Join(filepath.Dir(script), "stubs")+":"+os.Getenv("PATH"))
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
}

// Пакет поставлен вручную после неудачи: новая панель не показывает прежний
// отказ. Журнал без отказа ещё пишет живой скрипт установки.
func TestPostinst_DropsOnlyFinishedFailure(t *testing.T) {
	for _, c := range []struct {
		name, log string
		kept      bool
	}{
		{"прежний отказ", "Configuring awg-manager.\nupgrade FAILED: opkg rc=0\n", false},
		{"установка идёт", "Installing awg-manager (2.22.2) to root...\n * opkg_conf: предупреждение\n", true},
	} {
		script, logPath, seen := packageScript(t, "postinst", c.log)
		runPackageScript(t, script, "configure")
		_, err := os.Stat(logPath)
		_, seenErr := os.Stat(seen)
		if (err == nil) != c.kept || (seenErr == nil) != c.kept {
			t.Errorf("%s: журнал остался = %v, застал его запуск панели = %v, want %v", c.name, err == nil, seenErr == nil, c.kept)
		}
	}
}

// Удаление пакета убирает журнал с любым содержимым, обновление — не трогает.
func TestPrerm_UpgradeLog(t *testing.T) {
	for action, kept := range map[string]bool{"remove": false, "upgrade": true} {
		script, logPath, _ := packageScript(t, "prerm", "Installing awg-manager\n")
		runPackageScript(t, script, action)
		if _, err := os.Stat(logPath); (err == nil) != kept {
			t.Errorf("%s: журнал остался = %v, want %v", action, err == nil, kept)
		}
	}
}

// ipkFiles — файлы, которые кладёт в пакет scripts/build-ipk.sh, по его же
// командам копирования. Имена модулей ядра — по одному каждого вида.
func ipkFiles(t *testing.T) []string {
	t.Helper()
	raw, err := os.ReadFile("../../scripts/build-ipk.sh")
	if err != nil {
		t.Fatal(err)
	}
	src := strings.ReplaceAll(string(raw), "\\\n", " ")
	src = strings.NewReplacer("$BUNDLED_DIR", "$IPK_ROOT/opt/etc/awg-manager/modules/bundled",
		"$dest", "$IPK_ROOT/opt/etc/awg-manager/modules").Replace(src)
	var files []string
	for _, m := range regexp.MustCompile(`(?m)^\s*(?:cp|ln -sf|echo) (.*?) (?:> )?"\$IPK_ROOT/(opt/[^"]+)"$`).FindAllStringSubmatch(src, -1) {
		from, to := strings.Trim(m[1], `"`), m[2]
		switch {
		case strings.HasSuffix(to, "init.d/"):
			to += "S99awg-manager"
		case from == "$ko" && strings.HasSuffix(to, "/"):
			to += "amneziawg-KN-1810.ko"
		case strings.HasSuffix(to, "/"):
			to += filepath.Base(from)
		}
		for _, hook := range []string{"iflayerchanged", "ifcreated", "ifdestroyed", "ifipchanged"} {
			for _, name := range []string{"awg_proxy", "awgm_relay"} {
				f := strings.NewReplacer("${hook}", hook, "${name}", name, "${koname}", "mt7628").Replace(to)
				if strings.Contains(f, "$") {
					t.Fatalf("неизвестная подстановка в %q — дополните разбор", f)
				}
				if !slices.Contains(files, f) {
					files = append(files, f)
				}
			}
		}
	}
	// 7 бинарей и ссылок, init, проверка терминала, 4 хука, amneziawg + version,
	// 2×2 модуля.
	if len(files) != 19 {
		t.Fatalf("из build-ipk.sh разобрано %d файлов, want 19: %q", len(files), files)
	}
	return files
}

// Отказ prerm при обновлении оставляет пакет с пустым списком файлов, а
// распаковка не до конца — с обрывком: opkg remove этих файлов не удалит, их
// убирает сам prerm. С целым списком — opkg.
func TestPrerm_RemovesFilesWhenOpkgListIsBroken(t *testing.T) {
	foreign := []string{"opt/bin/opkg", "opt/sbin/ip", "opt/etc/init.d/S99firc", "opt/etc/ndm/ifcreated.d/50-other.sh",
		"opt/etc/awg-manager/settings.json", "opt/etc/awg-manager/modules/amneziawg.ko"}
	for _, c := range []struct {
		action, list string
		kept         bool
	}{
		{"remove", "", false},
		{"remove", "/opt/bin/awg-manager\n", false},
		{"remove", "/opt/bin/awg-manager\n/opt/etc/init.d/S99awg-manager\n", true},
		{"upgrade", "", true},
	} {
		script, _, _ := packageScript(t, "prerm", "")
		root := filepath.Dir(script)
		files := ipkFiles(t)
		for _, f := range append(slices.Clone(files), foreign...) {
			writeScriptFile(t, filepath.Join(root, f), "#!/bin/sh\n")
		}
		writeScriptFile(t, filepath.Join(root, "opt/lib/opkg/info/awg-manager.list"), strings.ReplaceAll(c.list, "/opt/", root+"/opt/"))
		runPackageScript(t, script, c.action)
		for _, f := range files {
			if _, err := os.Lstat(filepath.Join(root, f)); (err == nil) != c.kept {
				t.Errorf("%s, список %q: %s остался = %v, want %v", c.action, c.list, f, err == nil, c.kept)
			}
		}
		for _, f := range foreign {
			if _, err := os.Stat(filepath.Join(root, f)); err != nil {
				t.Errorf("%s, список %q: удалён чужой %s", c.action, c.list, f)
			}
		}
	}
}
