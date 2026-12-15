package fircpkg

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// mtcDefaultConf — firc.conf пакета mt-c по умолчанию (files/common/etc/firc/firc.conf).
const mtcDefaultConf = `# firc's daemon settings, in YAML. Groups and rules live in groups.yaml next to it.
configVersion: 0.7.0
app:
  httpWeb:
    enabled: true
    # The WebUI always requires a login with a system account (/opt/etc/shadow or /opt/etc/passwd).
    host:
      address: "[::]"
      port: 666
  dnsProxy:
    host:
      address: "[::]"
      port: 3553
    upstream:
      address: 127.0.0.1
      port: 53
    disableRemap53: false
    timeout: 5s
  link:
    - br0
  update:
    check: false
`

func writeConf(t *testing.T, body string, perm os.FileMode) string {
	t.Helper()
	p := filepath.Join(t.TempDir(), "firc.conf")
	if err := os.WriteFile(p, []byte(body), perm); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(p, perm); err != nil {
		t.Fatal(err)
	}
	return p
}

func readText(t *testing.T, p string) string {
	t.Helper()
	b, err := os.ReadFile(p)
	if err != nil {
		t.Fatal(err)
	}
	return string(b)
}

func TestSetWebUIEnabled_ChangesOnlyThatLine(t *testing.T) {
	p := writeConf(t, mtcDefaultConf, 0o640)
	if err := SetWebUIEnabled(p, false); err != nil {
		t.Fatal(err)
	}
	before := strings.Split(mtcDefaultConf, "\n")
	after := strings.Split(readText(t, p), "\n")
	if len(before) != len(after) {
		t.Fatalf("lines %d -> %d", len(before), len(after))
	}
	var diff []int
	for i := range before {
		if before[i] != after[i] {
			diff = append(diff, i)
		}
	}
	if len(diff) != 1 || after[diff[0]] != "    enabled: false" {
		t.Fatalf("diff lines %v: %q", diff, after)
	}
	if fi, _ := os.Stat(p); fi.Mode().Perm() != 0o640 {
		t.Errorf("perm = %v, want 0640", fi.Mode().Perm())
	}
	on, port, err := WebUIEnabled(p)
	if err != nil || on || port != 666 {
		t.Fatalf("WebUIEnabled = %v %d %v", on, port, err)
	}
	if err := SetWebUIEnabled(p, true); err != nil {
		t.Fatal(err)
	}
	if got := readText(t, p); got != mtcDefaultConf {
		t.Fatalf("round trip:\n%s", got)
	}
}

func TestSetWebUIEnabled_KeepsTrailingComment(t *testing.T) {
	p := writeConf(t, "app:\n  httpWeb:\n    enabled: true   # keep me\n", 0o644)
	if err := SetWebUIEnabled(p, false); err != nil {
		t.Fatal(err)
	}
	if got := readText(t, p); got != "app:\n  httpWeb:\n    enabled: false   # keep me\n" {
		t.Fatalf("got %q", got)
	}
}

func TestSetWebUIEnabled_AddsKeyWhenAbsent(t *testing.T) {
	cases := []struct{ name, in, want string }{
		{"no enabled",
			"configVersion: 0.7.0\napp:\n  httpWeb:\n    # c\n    host:\n      port: 667\n  link:\n    - br0\n",
			"configVersion: 0.7.0\napp:\n  httpWeb:\n    enabled: false\n    # c\n    host:\n      port: 667\n  link:\n    - br0\n"},
		{"no httpWeb",
			"app:\n    link:\n        - br0\n",
			"app:\n    httpWeb:\n        enabled: false\n    link:\n        - br0\n"},
		{"null httpWeb",
			"app:\n  httpWeb:\n  link: []\n",
			"app:\n  httpWeb:\n    enabled: false\n  link: []\n"},
		{"no app",
			"configVersion: 0.7.0",
			"configVersion: 0.7.0\napp:\n  httpWeb:\n    enabled: false\n"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			p := writeConf(t, c.in, 0o644)
			if err := SetWebUIEnabled(p, false); err != nil {
				t.Fatal(err)
			}
			if got := readText(t, p); got != c.want {
				t.Fatalf("got\n%s\nwant\n%s", got, c.want)
			}
		})
	}
}

func TestSetWebUIEnabled_MalformedConfIsError(t *testing.T) {
	for name, body := range map[string]string{
		"syntax":    "app:\n  httpWeb: [\n",
		"type":      "app:\n  httpWeb: 5\n",
		"flow":      "app: {httpWeb: {enabled: true}}\n",
		"duplicate": "app:\n  httpWeb:\n    enabled: true\n    enabled: true\n",
	} {
		t.Run(name, func(t *testing.T) {
			p := writeConf(t, body, 0o644)
			if err := SetWebUIEnabled(p, false); err == nil {
				t.Fatal("want error")
			}
			if got := readText(t, p); got != body {
				t.Fatalf("file changed: %q", got)
			}
			if ents, _ := os.ReadDir(filepath.Dir(p)); len(ents) != 1 {
				t.Errorf("leftovers: %v", ents)
			}
		})
	}
}

func TestWebUIEnabled_Defaults(t *testing.T) {
	p := writeConf(t, "configVersion: 0.7.0\n", 0o644)
	on, port, err := WebUIEnabled(p)
	if err != nil || !on || port != 666 {
		t.Fatalf("WebUIEnabled = %v %d %v", on, port, err)
	}
	if _, _, err := WebUIEnabled(filepath.Join(t.TempDir(), "none")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("missing file err = %v", err)
	}
}

func TestSetWebUI_StopsEditsStartsOnlyIfWasRunning(t *testing.T) {
	for _, running := range []bool{true, false} {
		t.Run(map[bool]string{true: "running", false: "stopped"}[running], func(t *testing.T) {
			h := newOpsHost(t, StateReady)
			h.running = running
			h.writeConf(t, mtcDefaultConf)
			m := h.manager()
			h.onStop = func() {
				// Правка идёт только при остановленном демоне.
				if on, _, _ := WebUIEnabled(h.conf); !on {
					t.Error("conf edited before stop")
				}
			}
			if err := m.SetWebUI(context.Background(), false); err != nil {
				t.Fatal(err)
			}
			want := []string{"stop", "start"}
			if !running {
				want = nil
			}
			if !slices.Equal(h.calls, want) {
				t.Fatalf("calls = %v, want %v", h.calls, want)
			}
			if on, _, _ := WebUIEnabled(h.conf); on {
				t.Fatal("web UI still enabled")
			}
			if !slices.Equal(h.marks, []bool{true}) {
				t.Errorf("marks on turning off = %v, want [true]", h.marks)
			}
			h.onStop = nil
			if err := m.SetWebUI(context.Background(), true); err != nil {
				t.Fatal(err)
			}
			if !slices.Equal(h.marks, []bool{true, false}) {
				t.Errorf("marks = %v, want [true false]", h.marks)
			}
		})
	}
}

func TestSetWebUI_EditFailureStillRestarts(t *testing.T) {
	h := newOpsHost(t, StateReady)
	h.running = true
	h.writeConf(t, "app:\n  httpWeb: [\n")
	if err := h.manager().SetWebUI(context.Background(), false); err == nil {
		t.Fatal("want error")
	}
	if !slices.Equal(h.calls, []string{"stop", "start"}) {
		t.Fatalf("calls = %v", h.calls)
	}
}

func TestClip_KeepsValidUTF8(t *testing.T) {
	if got := clip("abж", 3); got != "ab" {
		t.Fatalf("clip = %q", got)
	}
	if got := clip("abc", 5); got != "abc" {
		t.Fatalf("clip = %q", got)
	}
}

func TestSetWebUI_RefusedUnlessReadyOrBusy(t *testing.T) {
	h := newOpsHost(t, StateUnsupported)
	var nr ErrNotReady
	if err := h.manager().SetWebUI(context.Background(), false); !errors.As(err, &nr) {
		t.Fatalf("unsupported err = %v", err)
	}
	h = newOpsHost(t, StateReady)
	m := h.manager()
	unlock, _ := h.engine.TryLock()
	defer unlock()
	if err := m.SetWebUI(context.Background(), false); !errors.Is(err, ErrBusy) {
		t.Fatalf("busy err = %v", err)
	}
	if len(h.calls) != 0 {
		t.Fatalf("calls = %v", h.calls)
	}
}
