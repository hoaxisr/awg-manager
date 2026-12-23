package opkg

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// Провал update установку не отменяет; при провале install в ошибке видны обе причины.
func TestInstallFresh(t *testing.T) {
	dir := t.TempDir()
	log := filepath.Join(dir, "log")
	fake := func(updateRC, installRC string) string {
		p := filepath.Join(dir, "opkg"+updateRC+installRC)
		script := "#!/bin/sh\necho \"$*\" >> " + log +
			"\nif [ \"$1\" = update ]; then echo update-out >&2; exit " + updateRC + "; fi\necho install-out\nexit " + installRC + "\n"
		if err := os.WriteFile(p, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
		return p
	}

	out, err := InstallFresh(context.Background(), fake("1", "0"), "--force-downgrade", "x.ipk")
	if err != nil || out != "install-out" {
		t.Fatalf("out=%q err=%v", out, err)
	}
	if b, _ := os.ReadFile(log); string(b) != "update\ninstall --force-downgrade x.ipk\n" {
		t.Fatalf("calls=%q", b)
	}

	_, err = InstallFresh(context.Background(), fake("1", "2"), "ttyd")
	if err == nil || !strings.Contains(err.Error(), "opkg update") || !strings.Contains(err.Error(), "update-out") {
		t.Fatalf("err=%v", err)
	}
	// Вывод install — только в out, иначе вызывающий печатает его дважды.
	out, err = InstallFresh(context.Background(), fake("0", "2"), "ttyd")
	if err == nil || out != "install-out" || strings.Contains(err.Error(), "opkg update") || strings.Contains(err.Error(), "install-out") {
		t.Fatalf("out=%q err=%v", out, err)
	}
}

// Remove передаёт opkg ровно одно имя; вывод — в первом значении.
func TestRemove(t *testing.T) {
	dir := t.TempDir()
	log := filepath.Join(dir, "log")
	bin := filepath.Join(dir, "opkg")
	script := "#!/bin/sh\necho \"$*\" >> " + log + "\necho out-$1\n[ \"$2\" = bad ] && exit 1\nexit 0\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	if out, err := Remove(context.Background(), bin, "firc"); err != nil || out != "out-remove" {
		t.Fatalf("Remove out=%q err=%v", out, err)
	}
	if _, err := Remove(context.Background(), bin, "bad"); err == nil {
		t.Fatal("Remove bad: want error")
	}
	if b, _ := os.ReadFile(log); string(b) != "remove firc\nremove bad\n" {
		t.Fatalf("calls=%q", b)
	}
}

// Download качает в dir (opkg download пишет в текущий каталог) и отдаёт путь;
// прежние копии пакета в dir убираются до загрузки.
func TestDownload(t *testing.T) {
	dir := t.TempDir()
	bin := filepath.Join(t.TempDir(), "opkg")
	script := "#!/bin/sh\n[ \"$1 $2\" = 'download firc' ] || exit 9\n" +
		"[ -e firc_0.1_all.ipk ] && exit 7\necho x > firc_0.2-1_mipsel-3.4.ipk\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "firc_0.1_all.ipk"), nil, 0o644); err != nil {
		t.Fatal(err)
	}
	keep := filepath.Join(dir, "firc-extra_1_all.ipk")
	if err := os.WriteFile(keep, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	path, err := Download(context.Background(), bin, "firc", dir)
	if err != nil || path != filepath.Join(dir, "firc_0.2-1_mipsel-3.4.ipk") {
		t.Fatalf("path=%q err=%v", path, err)
	}
	if _, err := os.Stat(keep); err != nil {
		t.Fatalf("foreign file removed: %v", err)
	}

	fail := filepath.Join(t.TempDir(), "opkg")
	if err := os.WriteFile(fail, []byte("#!/bin/sh\necho 'unknown sub-command' >&2\nexit 1\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := Download(context.Background(), fail, "firc", t.TempDir()); err == nil || !strings.Contains(err.Error(), "unknown sub-command") {
		t.Fatalf("err=%v", err)
	}
	// Entware opkg без пакета в фидах выходит с 0 и пишет причину в вывод:
	// она обязана дойти до ошибки, иначе причина не видна.
	quiet := filepath.Join(t.TempDir(), "opkg")
	if err := os.WriteFile(quiet, []byte("#!/bin/sh\necho ' * opkg_download_cmd: Cannot find package firc.' >&2\nexit 0\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := Download(context.Background(), quiet, "firc", t.TempDir()); err == nil || !strings.Contains(err.Error(), "Cannot find package firc") {
		t.Fatalf("no file: err=%v", err)
	}
}

// opkg не нашёл зависимость, оставил прежнюю версию и вышел с 0: это отказ.
// Та же строка о другом кандидате при состоявшейся установке — не отказ.
func TestInstall_KeptOldVersionIsFailure(t *testing.T) {
	const noDep = "echo 'Collected errors:' >&2; echo ' * pkg_hash_check_unresolved: cannot find dependency nosuchpkg for firc' >&2\n"
	for _, c := range []struct {
		name, body string
		fail       bool
	}{
		{"осталась прежняя", noDep + "echo 'Package firc (1.4.0) installed in root is up to date.'", true},
		{"поставлена", noDep + "echo 'Configuring firc.'", false},
		{"прежним остался другой пакет", noDep + "echo 'Package firc-extra (1.4.0) installed in root is up to date.'", false},
		{"новее нет", "echo 'Package firc (1.4.0) installed in root is up to date.'", false},
	} {
		bin := filepath.Join(t.TempDir(), "opkg")
		if err := os.WriteFile(bin, []byte("#!/bin/sh\n"+c.body+"\nexit 0\n"), 0o755); err != nil {
			t.Fatal(err)
		}
		_, err := Install(context.Background(), bin, "firc")
		client := &Client{Bin: bin, listCache: []Package{{Name: "firc"}}}
		_, clientErr := client.Install([]string{"firc"})
		if client.listCache != nil {
			t.Errorf("%s: список пакетов остался прежним", c.name)
		}
		if _, err := client.Remove([]string{"firc"}); err != nil {
			t.Errorf("%s: remove судит об установке: %v", c.name, err)
		}
		for who, err := range map[string]error{"Install": err, "Client.Install": clientErr} {
			if (err != nil) != c.fail || c.fail && !strings.Contains(err.Error(), "nosuchpkg") {
				t.Errorf("%s, %s: err = %v, want отказ %v", who, c.name, err, c.fail)
			}
		}
	}
}
