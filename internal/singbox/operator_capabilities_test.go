package singbox

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
)

// Бинарь pinned по SHA — возможности из installer.RequiredCapabilities,
// субпроцесс не нужен (скрипт отвечает чужим набором).
func TestCapabilities_PinnedSHA_NoSubprocess(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	body := []byte("#!/bin/sh\necho 'awgm-box version 9'\necho 'Capabilities: from-script'\n")
	sum := sha256.Sum256(body)
	if err := os.WriteFile(binary, body, 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	op.SetInstaller(installer.New(binary, "test-arch", installer.BinarySpec{Version: "51", SHA256: hex.EncodeToString(sum[:])}, nil))

	if op.HasCapability(context.Background(), "from-script") {
		t.Fatal("pinned binary must not be probed")
	}
	for _, c := range installer.RequiredCapabilities {
		if !op.HasCapability(context.Background(), c) {
			t.Fatalf("pinned binary lacks %q from RequiredCapabilities", c)
		}
	}
}

// Чужой бинарь — разбор строки Capabilities из `version`, токены целиком;
// результат оседает в sidecar и переживает перезапуск без субпроцесса.
func TestCapabilities_SubprocessThenSidecar(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	body := "#!/bin/sh\necho 'awgm-box version 77'\necho 'Tags: bandwidth-test-v1x'\necho 'Capabilities: forkop-desync-v1 bandwidth-test-v1'\n"
	if err := os.WriteFile(binary, []byte(body), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	ctx := context.Background()
	if !op.HasCapability(ctx, CapBandwidthTest) {
		t.Fatal("bandwidth-test-v1 not detected")
	}
	if op.HasCapability(ctx, CapDesync2) || op.HasCapability(ctx, "bandwidth-test") {
		t.Fatal("token match must be exact")
	}
	meta, ok := readFreshSidecar(binary)
	if !ok || meta.Version != "77" || !slices.Equal(meta.Capabilities, []string{"forkop-desync-v1", "bandwidth-test-v1"}) {
		t.Fatalf("sidecar = %+v ok=%v", meta, ok)
	}

	// Скрипт теперь падал бы; mtime/size сохранены — новый Operator берёт sidecar.
	fi, _ := os.Stat(binary)
	broken := "#!/bin/sh\nexit 1\n#"
	broken += strings.Repeat("#", len(body)-len(broken))
	if err := os.WriteFile(binary, []byte(broken), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Chtimes(binary, fi.ModTime(), fi.ModTime()); err != nil {
		t.Fatal(err)
	}
	op2 := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	if !op2.HasCapability(ctx, CapBandwidthTest) {
		t.Fatal("capabilities not taken from sidecar")
	}
}

// Бинарь без строки Capabilities (50 и старше) — возможностей нет, и это
// знание тоже сохраняется: пустой список, а не «неизвестно».
func TestCapabilities_NoLine_KnownEmpty(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("#!/bin/sh\necho 'awgm-box version 41'\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	if op.HasCapability(context.Background(), CapDesync2) {
		t.Fatal("no Capabilities line must mean none")
	}
	meta, ok := readFreshSidecar(binary)
	if !ok || meta.Capabilities == nil || len(meta.Capabilities) != 0 {
		t.Fatalf("sidecar = %+v ok=%v, want known-empty capabilities", meta, ok)
	}
}

// Sidecar от пробы версии (без поля capabilities) — «неизвестно»: идём
// в субпроцесс, а не считаем возможностей нет.
func TestCapabilities_VersionOnlySidecar_Probes(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("#!/bin/sh\necho 'awgm-box version 77'\necho 'Capabilities: desync2'\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := writeSidecar(binary, "77"); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	if !op.HasCapability(context.Background(), CapDesync2) {
		t.Fatal("version-only sidecar must not hide capabilities")
	}
}

// Субпроцесс упал — возможностей нет (материализуем без них).
func TestCapabilities_ProbeFails_None(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("#!/bin/sh\nexit 1\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	if op.HasCapability(context.Background(), CapDesync2) {
		t.Fatal("failed probe must mean none")
	}
	if _, ok := readFreshSidecar(binary); ok {
		t.Fatal("failed probe must not write a sidecar")
	}
}

// Статус отдаёт возможности бинаря фронту — по ним гейтится ручной замер.
func TestGetStatus_ExposesCapabilities(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	body := "#!/bin/sh\necho 'awgm-box version 77'\necho 'Capabilities: bandwidth-test-v1'\n"
	if err := os.WriteFile(binary, []byte(body), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	if got := op.GetStatus(context.Background()).Capabilities; !slices.Equal(got, []string{CapBandwidthTest}) {
		t.Fatalf("capabilities = %v", got)
	}
}
