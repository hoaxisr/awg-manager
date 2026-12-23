//go:build linux

package updater

import (
	"os"
	"os/exec"
	"path/filepath"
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
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(body), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	return script, logPath, seen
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
