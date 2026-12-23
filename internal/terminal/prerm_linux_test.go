//go:build linux

package terminal

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// prermBench — настоящий prerm с путями во временном каталоге; S99 вместо
// остановки оставляет след.
func prermBench(t *testing.T) (script, root string) {
	t.Helper()
	root = t.TempDir()
	src, err := os.ReadFile("../../entware/control/prerm")
	if err != nil {
		t.Fatal(err)
	}
	s := strings.NewReplacer("/opt/", root+"/opt/", "/tmp/", root+"/tmp/", "/etc/nginx", root+"/etc/nginx").Replace(string(src))
	script = filepath.Join(root, "prerm")
	for path, body := range map[string]string{
		"prerm":                         s,
		"tmp/awg-manager-firc.note":     "",
		"opt/etc/init.d/S99awg-manager": "#!/bin/sh\necho \"$1\" >> " + root + "/s99.calls\n",
		"opt/bin/awg-manager":           "#!/bin/sh\necho \"$1\" >> " + root + "/s99.calls\n",
		"opt/etc/ndm/netfilter.d/52-awgm-policytun-dns.sh": "",
		"opt/etc/awg-manager/update-snapshots/a.tgz":       "",
	} {
		path = filepath.Join(root, path)
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(body), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	return script, root
}

func prermTree(t *testing.T, root string) string {
	t.Helper()
	var files []string
	err := filepath.WalkDir(root, func(p string, _ os.DirEntry, err error) error {
		files = append(files, p)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return strings.Join(files, "\n")
}

// opkg из терминала панели: prerm отказывает, ничего не остановив и не удалив.
func TestPrerm_RefusesFromPanelTerminal(t *testing.T) {
	ttyd := useStubTtyd(t)
	for _, action := range []string{"upgrade 9.9.9", "remove"} {
		script, root := prermBench(t)
		before := prermTree(t, root)
		cmd := exec.Command(ttyd, ttydArgs(7681, "/bin/login")...)
		cmd.Args[0] = "ttyd"
		// Как в жизни: ttyd → оболочка → opkg → prerm.
		cmd.Env = append(os.Environ(), stubScript+"=sh -c 'sh "+script+" "+action+"; exit $?'; exit $?")
		out, err := cmd.CombinedOutput()
		if err == nil {
			t.Errorf("%s: prerm не отказал:\n%s", action, out)
		}
		if after := prermTree(t, root); after != before {
			t.Errorf("%s: отказ что-то сделал.\nбыло:\n%s\nстало:\n%s", action, before, after)
		}
		if !strings.Contains(string(out), "SSH") {
			t.Errorf("%s: нет объяснения: %q", action, out)
		}
	}
}

// Обновление из панели (скрипт — потомок демона), по SSH и из чужого ttyd проходит.
func TestPrerm_AllowsElsewhere(t *testing.T) {
	ttyd := useStubTtyd(t)
	for name, args := range map[string][]string{
		"не из ttyd":     nil,
		"из чужого ttyd": strings.Fields("--port 8080 --writable /bin/login"),
	} {
		script, root := prermBench(t)
		cmd := exec.Command("sh", script, "upgrade", "9.9.9")
		if args != nil {
			cmd = exec.Command(ttyd, args...)
			cmd.Env = append(os.Environ(), stubScript+"=sh "+script+" upgrade 9.9.9; exit $?")
		}
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("%s: %v\n%s", name, err, out)
		}
		if calls, _ := os.ReadFile(filepath.Join(root, "s99.calls")); string(calls) != "stop\n" {
			t.Errorf("%s: вызовы S99 = %q, want stop", name, calls)
		}
	}
}
