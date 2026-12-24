package opkg

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// Причина провала update — в ошибке; вывод install — только в первом значении,
// иначе вызывающий печатает его дважды.
func TestUpdateAndInstall(t *testing.T) {
	bin := filepath.Join(t.TempDir(), "opkg")
	script := "#!/bin/sh\nif [ \"$1\" = update ]; then echo update-out >&2; exit 1; fi\necho \"out $*\"\n[ \"$2\" = bad ] && exit 2\nexit 0\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := Update(context.Background(), bin); err == nil || !strings.Contains(err.Error(), "opkg update") || !strings.Contains(err.Error(), "update-out") {
		t.Fatalf("err=%v", err)
	}
	if out, err := Install(context.Background(), bin, "--force-downgrade", "x.ipk"); err != nil || out != "out install --force-downgrade x.ipk" {
		t.Fatalf("out=%q err=%v", out, err)
	}
	if out, err := Install(context.Background(), bin, "bad"); err == nil || out != "out install bad" || strings.Contains(err.Error(), "out install") {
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
