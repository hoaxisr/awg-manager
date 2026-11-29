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
