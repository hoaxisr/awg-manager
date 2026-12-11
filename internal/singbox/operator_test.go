package singbox

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strconv"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// Sentinel error used by preflight tests to assert validator delegation.
var errSyntheticValidator = errors.New("synthetic validator")

func TestParseSingboxVersionOutput(t *testing.T) {
	cases := map[string]string{
		"sing-box version 1.13.8\nEnvironment: go1.25.9 linux/arm64\nTags: with_gvisor,with_quic\n": "1.13.8",
		"sing-box version 1.2.3\n": "1.2.3",
		"awgm-box version 1.15.0-alpha.13-awgm.40\n\nEnvironment: go1.26.8 linux/mipsle\n":                "1.15.0-alpha.13-awgm.40",
		"awgm-box version 41\nbased on sing-box 1.15.0-alpha.13\n\nEnvironment: go1.26.11 linux/mipsle\n": "41",
		"SingBox Version 1.13.11\nTaGs: with_quic\n":                                                      "1.13.11",
		"":                                    "",
		"Environment: go1.25.9 linux/arm64\n": "",
	}
	for in, want := range cases {
		if got := parseSingboxVersionOutput(in); got != want {
			t.Errorf("parse(%q) = %q, want %q", in, got, want)
		}
	}
}

// Теги не пробуются у бинаря: у pinned-версии они известны из embedded.go,
// у любой другой — «неизвестно», и гейты outbound-типов молчат.
func TestFeaturesForVersion(t *testing.T) {
	op := newOperatorForTest(t)
	if got := op.featuresForVersion(installer.RequiredVersion); !reflect.DeepEqual(got, installer.RequiredTags) {
		t.Fatalf("pinned: got %v, want RequiredTags", got)
	}
	if got := op.featuresForVersion("0.0.1"); got != nil {
		t.Fatalf("other version: got %v, want nil", got)
	}
	if got := op.featuresForVersion(""); got != nil {
		t.Fatalf("unknown version: got %v, want nil", got)
	}
	// С установщиком pinned — это spec.Version, а не константа.
	binary := fakeBinary(t, t.TempDir())
	op.SetInstaller(installer.New(binary, "test-arch", installer.BinarySpec{Version: "9.9.9", SHA256: strings.Repeat("a", 64)}, nil))
	if got := op.featuresForVersion("9.9.9"); !reflect.DeepEqual(got, installer.RequiredTags) {
		t.Fatalf("spec pinned: got %v, want RequiredTags", got)
	}
}

func TestOperator_ConfigPaths(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(OperatorDeps{Dir: dir})
	if op.configPath != filepath.Join(dir, "config.d") {
		t.Errorf("configPath: %s", op.configPath)
	}
	if op.pidPath != filepath.Join(dir, "sing-box.pid") {
		t.Errorf("pidPath: %s", op.pidPath)
	}
	if op.tunnelsFile() != filepath.Join(dir, "config.d", "10-tunnels.json") {
		t.Errorf("tunnelsFile: %s", op.tunnelsFile())
	}
}

// Байты совпали с pinned — версия известна без субпроцесса. Скрипт печатает
// ЧУЖУЮ версию: если бы проба запустилась, тест бы это увидел.
func TestDetectVersion_PinnedSHA_NoSubprocess(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	body := []byte("#!/bin/sh\necho 'sing-box version 9.9.9'\n")
	sum := sha256.Sum256(body)
	if err := os.WriteFile(binary, body, 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	op.SetInstaller(installer.New(binary, "test-arch", installer.BinarySpec{Version: "1.2.3", SHA256: hex.EncodeToString(sum[:])}, nil))

	v, f := op.detectVersionAndFeaturesCached(context.Background())
	if v != "1.2.3" {
		t.Fatalf("version = %q, want 1.2.3 (from pinned SHA, not from the script)", v)
	}
	if !reflect.DeepEqual(f, installer.RequiredTags) {
		t.Fatalf("features = %v, want RequiredTags", f)
	}
	meta, ok := readFreshSidecar(binary)
	if !ok || meta.Version != "1.2.3" {
		t.Fatalf("sidecar = %+v ok=%v, want version 1.2.3 persisted", meta, ok)
	}
}

// Процесс запущен, SHA чужой (UPX-копия) — версия из Clash API, субпроцесс
// не нужен (скрипт завершается ошибкой, проба дала бы пустоту).
func TestDetectVersion_FromClashWhenRunning(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("#!/bin/sh\nexit 1\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	op.SetInstaller(installer.New(binary, "test-arch", installer.BinarySpec{Version: "1.2.3", SHA256: strings.Repeat("f", 64)}, nil))
	if err := os.WriteFile(op.pidPath, []byte(strconv.Itoa(os.Getpid())), 0o644); err != nil {
		t.Fatal(err)
	}
	op.proc.matchBinaryFn = func(int) bool { return true }
	op.exeMatches = func(int, string) bool { return true } // /proc/self/exe теста ≠ скрипт
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte(`{"version":"sing-box 1.2.3"}`))
	}))
	defer ts.Close()
	op.clash.SetAddress(strings.TrimPrefix(ts.URL, "http://"))

	v, f := op.detectVersionAndFeaturesCached(context.Background())
	if v != "1.2.3" {
		t.Fatalf("version = %q, want 1.2.3 from Clash API", v)
	}
	if !reflect.DeepEqual(f, installer.RequiredTags) {
		t.Fatalf("features = %v, want RequiredTags (version is pinned)", f)
	}

	// Clash погас, новый Operator без in-memory кэша — версия из sidecar.
	ts.Close()
	op2 := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	if v2, _ := op2.detectVersionAndFeaturesCached(context.Background()); v2 != "1.2.3" {
		t.Fatalf("after restart version = %q, want 1.2.3 from sidecar", v2)
	}
}

// Процесс не запущен, sidecar нет, SHA чужой — единственный оставшийся
// источник: субпроцесс. Версия не pinned ⇒ теги неизвестны.
// Чужой Clash на нашем порту при отсутствии pid-файла НЕ опрашивается.
func TestDetectVersion_SubprocessFallback(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("#!/bin/sh\necho 'sing-box version 0.0.7'\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	foreign := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte(`{"version":"sing-box 1.2.3"}`))
	}))
	defer foreign.Close()
	op.clash.SetAddress(strings.TrimPrefix(foreign.URL, "http://"))

	v, f := op.detectVersionAndFeaturesCached(context.Background())
	if v != "0.0.7" || f != nil {
		t.Fatalf("got %q/%v, want 0.0.7/nil (subprocess, not the foreign Clash)", v, f)
	}
}

// Процесс запущен, но Clash API недоступен (порт закрыт) — цепочка идёт
// дальше к субпроцессу, а не возвращает пустую версию.
func TestDetectVersion_RunningButClashDown_FallsBack(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("#!/bin/sh\necho 'sing-box version 0.0.7'\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	if err := os.WriteFile(op.pidPath, []byte(strconv.Itoa(os.Getpid())), 0o644); err != nil {
		t.Fatal(err)
	}
	op.proc.matchBinaryFn = func(int) bool { return true }
	op.exeMatches = func(int, string) bool { return true }
	dead := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {}))
	addr := strings.TrimPrefix(dead.URL, "http://")
	dead.Close() // адрес остаётся, слушателя нет
	op.clash.SetAddress(addr)

	if v, _ := op.detectVersionAndFeaturesCached(context.Background()); v != "0.0.7" {
		t.Fatalf("version = %q, want 0.0.7 from subprocess", v)
	}
}

// Подмена бинаря при живом процессе: pid наш, но /proc/<pid>/exe — другой
// файл. Clash молчит (иначе версия СТАРОГО процесса осела бы в sidecar
// НОВОГО файла), версия — из субпроцесса по новому файлу.
func TestDetectVersion_ExeMismatch_SkipsClash(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("#!/bin/sh\necho 'sing-box version 0.0.7'\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	if err := os.WriteFile(op.pidPath, []byte(strconv.Itoa(os.Getpid())), 0o644); err != nil {
		t.Fatal(err)
	}
	op.proc.matchBinaryFn = func(int) bool { return true }
	op.exeMatches = func(int, string) bool { return false }
	old := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte(`{"version":"sing-box 1.2.3"}`))
	}))
	defer old.Close()
	op.clash.SetAddress(strings.TrimPrefix(old.URL, "http://"))

	if v, _ := op.detectVersionAndFeaturesCached(context.Background()); v != "0.0.7" {
		t.Fatalf("version = %q, want 0.0.7 from the new file, not 1.2.3 from the old process", v)
	}
}

// processExeIs сравнивает inode /proc/<pid>/exe и файла.
func TestProcessExeIs(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("/proc only")
	}
	self, err := os.Executable()
	if err != nil {
		t.Skip(err)
	}
	if !processExeIs(os.Getpid(), self) {
		t.Fatal("own exe must match")
	}
	if processExeIs(os.Getpid(), fakeBinary(t, t.TempDir())) {
		t.Fatal("other file must not match")
	}
}

func TestOperator_GetStatus_NoUpdateForUPXPackedSameVersion(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	body := []byte("#!/bin/sh\n# UPX! marker as in a packed ELF\necho 'sing-box version 1.2.3'\n")
	if err := os.WriteFile(binary, body, 0755); err != nil {
		t.Fatal(err)
	}

	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	op.SetInstaller(installer.New(binary, "test-arch", installer.BinarySpec{
		Version: "1.2.3",
		SHA256:  strings.Repeat("f", 64),
		Size:    100 << 20,
	}, nil))

	status := op.GetStatus(context.Background())
	if status.UpdateAvailable {
		t.Fatal("UpdateAvailable = true, want false for UPX-packed binary of the pinned version")
	}
	if status.InstallState != string(installer.InstallStateInstalled) {
		t.Fatalf("InstallState = %q, want %q", status.InstallState, installer.InstallStateInstalled)
	}
}

func TestOperator_GetStatus_UpdateAvailableWhenSameVersionSHADiffers(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	body := []byte("#!/bin/sh\necho 'sing-box version 1.2.3'\n")
	sum := sha256.Sum256(body)
	currentSHA := hex.EncodeToString(sum[:])
	if err := os.WriteFile(binary, body, 0755); err != nil {
		t.Fatal(err)
	}

	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	op.SetInstaller(installer.New(binary, "test-arch", installer.BinarySpec{
		Version: "1.2.3",
		SHA256:  strings.Repeat("f", 64),
	}, nil))

	status := op.GetStatus(context.Background())
	if !status.UpdateAvailable {
		t.Fatal("UpdateAvailable = false, want true for same version with different SHA")
	}
	if status.CurrentVersion != "1.2.3" || status.RequiredVersion != "1.2.3" {
		t.Fatalf("version pair = %q/%q, want 1.2.3/1.2.3", status.CurrentVersion, status.RequiredVersion)
	}
	if status.CurrentSHA256 != currentSHA {
		t.Errorf("CurrentSHA256 = %q, want %q", status.CurrentSHA256, currentSHA)
	}
	if status.RequiredSHA256 != strings.Repeat("f", 64) {
		t.Errorf("RequiredSHA256 = %q", status.RequiredSHA256)
	}
}

func TestOperator_GetStatus_PopulatesInstallStateAndBytes(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box") // не установлен
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	inst := installer.New(binary, "test-arch", installer.BinarySpec{
		Version: "1.2.3", URL: "u", SHA256: "s", Size: 100 << 20,
	}, nil)
	inst.SetFreeDiskFn(func(string) (int64, bool) { return 50 << 20, true })
	op.SetInstaller(inst)

	s := op.GetStatus(context.Background())

	if s.InstallState != string(installer.InstallStateMissingNoSpace) {
		t.Fatalf("InstallState=%q want %q", s.InstallState, installer.InstallStateMissingNoSpace)
	}
	if s.RequiredBytes == 0 {
		t.Fatalf("RequiredBytes=0, want > 0")
	}
	if s.FreeBytes == 0 {
		t.Fatalf("FreeBytes=0, want > 0")
	}
}

func TestEnsureBaseConfig_FullSkeleton(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	ensureBaseConfig(configDir, "info", "", 0, "")

	raw, err := os.ReadFile(filepath.Join(configDir, "00-base.json"))
	if err != nil {
		t.Fatal(err)
	}
	var base map[string]any
	if err := json.Unmarshal(raw, &base); err != nil {
		t.Fatal(err)
	}

	outbounds, ok := base["outbounds"].([]any)
	if !ok || len(outbounds) != 1 {
		t.Fatalf("outbounds: want 1 (direct), got %#v", base["outbounds"])
	}
	direct := outbounds[0].(map[string]any)
	if direct["tag"] != "direct" || direct["type"] != "direct" {
		t.Errorf("direct outbound: %#v", direct)
	}

	route, ok := base["route"].(map[string]any)
	if !ok {
		t.Fatalf("route block missing: %#v", base["route"])
	}
	if _, has := route["final"]; has {
		t.Errorf("route.final should be absent (owned by 20-router.json), got %v", route["final"])
	}
	// Дефолты обоих условных скаляров живут в 99-defaults.json, а не здесь:
	// в базе они были бы в выигрывающей позиции merge и затеняли бы слот.
	if _, has := route["default_domain_resolver"]; has {
		t.Errorf("default_domain_resolver обязан быть в 99-defaults, а не в базе: %v", route)
	}

	dns, ok := base["dns"].(map[string]any)
	if !ok {
		t.Fatalf("dns block missing: %#v", base["dns"])
	}
	if _, has := dns["strategy"]; has {
		t.Errorf("dns.strategy обязан быть в 99-defaults, а не в базе: %v", dns)
	}
	servers, _ := dns["servers"].([]any)
	if len(servers) != 1 {
		t.Fatalf("dns.servers: want 1 bootstrap, got %d", len(servers))
	}
	bs := servers[0].(map[string]any)
	if bs["tag"] != "dns-bootstrap" || bs["type"] != "udp" || bs["server"] != "1.1.1.1" {
		t.Errorf("bootstrap: %#v", bs)
	}
	if _, has := dns["final"]; has {
		t.Errorf("dns.final should be absent (owned by 20-router.json), got %v", dns["final"])
	}
}

func TestEnsureBaseConfig_Idempotent(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	existing := `{"log":{"level":"debug"}}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(existing), 0644); err != nil {
		t.Fatal(err)
	}
	// First call applies surgical heals (e.g. route.default_domain_resolver
	// for sing-box 1.13+). Second call must be a no-op — same bytes.
	ensureBaseConfig(configDir, "info", "", 0, "")
	first, _ := os.ReadFile(basePath)
	ensureBaseConfig(configDir, "info", "", 0, "")
	second, _ := os.ReadFile(basePath)
	if string(first) != string(second) {
		t.Errorf("ensureBaseConfig not idempotent: first=%s second=%s", first, second)
	}
	// Default desired sing-box level is info (when not explicitly provided).
	var m map[string]any
	_ = json.Unmarshal(second, &m)
	if m["log"].(map[string]any)["level"] != "info" {
		t.Errorf("log.level must be patched to info, got %v", m["log"])
	}
}

func TestEnsureBaseConfig_PatchesStaleClashPort(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	stale := `{"log":{"level":"debug"},"experimental":{"clash_api":{"external_controller":"127.0.0.1:9090"},"cache_file":{"enabled":true}},"dns":{"final":"my-dns"}}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(stale), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	exp := m["experimental"].(map[string]any)
	clash := exp["clash_api"].(map[string]any)
	if clash["external_controller"] != "127.0.0.1:9099" {
		t.Errorf("expected port 9099, got %v", clash["external_controller"])
	}
	// Desired level defaults to info.
	if m["log"].(map[string]any)["level"] != "info" {
		t.Errorf("log.level want info, got %v", m["log"])
	}
	if m["dns"].(map[string]any)["final"] != "my-dns" {
		t.Errorf("dns.final lost: %v", m["dns"])
	}
	// Other experimental fields preserved.
	if _, ok := exp["cache_file"]; !ok {
		t.Errorf("experimental.cache_file lost")
	}
}

func TestEnsureBaseConfig_MissingClashApiBlockRestored(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	// Блок clash_api отсутствует — восстанавливаем: им владеем мы, а не
	// пользователь (ADR 0001). Без блока молча слепнут LogForwarder,
	// DelayChecker, /connections и селекторы подписок, причём sing-box
	// стартует нормально и в журнале не будет ни строчки.
	// log.level is "debug" so the log-level heal also leaves it alone.
	// route.default_domain_resolver IS materialised because sing-box 1.13+
	// FATALs without it; that injection is unrelated to clash_api.
	custom := `{"log":{"level":"debug"}}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(custom), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	exp, ok := m["experimental"].(map[string]any)
	if !ok {
		t.Fatalf("experimental block must be restored, got %s", raw)
	}
	clash, ok := exp["clash_api"].(map[string]any)
	if !ok {
		t.Fatalf("clash_api block must be restored, got %s", raw)
	}
	if got := clash["external_controller"]; got != ClashAddr(0) {
		t.Errorf("external_controller want %q, got %v", ClashAddr(0), got)
	}
	if m["log"].(map[string]any)["level"] != "info" {
		t.Errorf("log.level want info, got %v", m["log"])
	}
	// Блок route в БАЗЕ больше не обязателен: sing-box получает его из
	// 99-defaults.json, а ensureBaseConfig существующую базу им не досыпает.
	if route, ok := m["route"].(map[string]any); ok {
		if _, has := route["default_domain_resolver"]; has {
			t.Errorf("резолвер не должен появляться в базе: %v", route)
		}
	}
}

func TestEnsureBaseConfig_PatchesStaleLogLevel(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	stale := `{"log":{"level":"debug","timestamp":true},"experimental":{"clash_api":{"external_controller":"127.0.0.1:9099"}}}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(stale), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatal(err)
	}
	if m["log"].(map[string]any)["level"] != "info" {
		t.Errorf("log.level should be heal-patched to info, got %v", m["log"])
	}
}

func TestEnsureBaseConfig_DefaultDesiredLevelOverridesDebug(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	// ensureBaseConfig force-syncs log.level to the desired default; the
	// settings-driven wiring (NewOperator + SingboxLogLevel) preserves an
	// explicit user choice, this legacy path always applies the default.
	custom := `{"log":{"level":"debug","timestamp":true},"experimental":{"clash_api":{"external_controller":"127.0.0.1:9099"}}}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(custom), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	_ = json.Unmarshal(raw, &m)
	if m["log"].(map[string]any)["level"] != "info" {
		t.Errorf("log.level want info, got %v", m["log"])
	}
}

func TestEnsureBaseConfigWithLogLevel_UsesDesiredLevel(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	ensureBaseConfig(configDir, "warn", "", 0, "")

	raw, err := os.ReadFile(filepath.Join(configDir, "00-base.json"))
	if err != nil {
		t.Fatal(err)
	}
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatal(err)
	}
	logBlock, _ := m["log"].(map[string]any)
	if got, _ := logBlock["level"].(string); got != "warn" {
		t.Fatalf("log.level = %q, want warn", got)
	}
	if ts, ok := logBlock["timestamp"].(bool); !ok || !ts {
		t.Fatalf("log.timestamp missing/false: %#v", logBlock["timestamp"])
	}
}

func TestPatchBaseLogLevel_AppliesDesiredLevel(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0o755)
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(`{"log":{"level":"info"}}`), 0o644); err != nil {
		t.Fatal(err)
	}

	patchBaseLogLevel(basePath, "error")
	raw, err := os.ReadFile(basePath)
	if err != nil {
		t.Fatal(err)
	}
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatal(err)
	}
	logBlock, _ := m["log"].(map[string]any)
	if got, _ := logBlock["level"].(string); got != "error" {
		t.Fatalf("log.level = %q, want error", got)
	}
	if ts, ok := logBlock["timestamp"].(bool); !ok || !ts {
		t.Fatalf("log.timestamp missing/false: %#v", logBlock["timestamp"])
	}
}

func TestOperatorApplyLogLevel_UpdatesBaseConfig(t *testing.T) {
	op, _ := newOrchedOperator(t)
	basePath := filepath.Join(op.ConfigDir(), "00-base.json")
	if err := op.ApplyLogLevel("warn"); err != nil {
		t.Fatalf("ApplyLogLevel: %v", err)
	}
	raw, err := os.ReadFile(basePath)
	if err != nil {
		t.Fatal(err)
	}
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatal(err)
	}
	logBlock, _ := m["log"].(map[string]any)
	if got, _ := logBlock["level"].(string); got != "warn" {
		t.Fatalf("log.level = %q, want warn", got)
	}
}

func TestOperatorApplyLogLevel_BrokenBaseJSONReturnsError(t *testing.T) {
	op, _ := newOrchedOperator(t)
	basePath := filepath.Join(op.ConfigDir(), "00-base.json")
	if err := os.WriteFile(basePath, []byte("{broken"), 0o644); err != nil {
		t.Fatal(err)
	}
	err := op.ApplyLogLevel("warn")
	if err == nil {
		t.Fatal("expected parse error for broken 00-base.json")
	}
	raw, readErr := os.ReadFile(basePath)
	if readErr != nil {
		t.Fatal(readErr)
	}
	if string(raw) != "{broken" {
		t.Fatalf("broken file must remain untouched, got: %s", raw)
	}
}

func TestOperatorApplyLogLevel_UsesOrchestratorSlotBase(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(OperatorDeps{Dir: dir})
	orch := singboxorch.NewWithAppliedPath(op.ConfigDir(), op.Process(), filepath.Join(t.TempDir(), "singbox-applied.json"))
	t.Cleanup(orch.Close)
	for _, meta := range singboxorch.KnownSlots() {
		if meta.Slot == singboxorch.SlotBase {
			if err := orch.Register(meta); err != nil {
				t.Fatalf("register slot base: %v", err)
			}
		}
	}
	if err := orch.Bootstrap(); err != nil {
		t.Fatalf("bootstrap: %v", err)
	}
	op.SetOrch(orch)

	if err := op.ApplyLogLevel("error"); err != nil {
		t.Fatalf("ApplyLogLevel via orch: %v", err)
	}

	// Поллинга здесь быть не должно: Orchestrator.Mutate пишет файл СИНХРОННО,
	// асинхронен только reload. Прежний вариант ждал до 2 с и давал лишний
	// повод для флейка (F38).
	basePath := filepath.Join(op.ConfigDir(), "00-base.json")
	raw, err := os.ReadFile(basePath)
	if err != nil {
		t.Fatalf("read 00-base.json: %v", err)
	}
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatalf("parse 00-base.json: %v", err)
	}
	logBlock, _ := m["log"].(map[string]any)
	if got, _ := logBlock["level"].(string); got != "error" {
		t.Fatalf("log.level = %q, want error (запись через оркестратор синхронна)", got)
	}
}

func TestEnsureBaseConfig_PatchesMissingDomainResolver(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	// Legacy 00-base.json from a pre-1.12 build — has route block (final +
	// rules) but no default_domain_resolver. sing-box 1.13+ FATALs on this.
	stale := `{"log":{"level":"trace","timestamp":true},"experimental":{"clash_api":{"external_controller":"127.0.0.1:9099"}},"route":{"final":"direct","rules":[]}}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(stale), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	route, ok := m["route"].(map[string]any)
	if !ok {
		t.Fatalf("route block lost: %v", m["route"])
	}
	// Резолвер в базу не досыпается: его дефолт живёт в 99-defaults.json.
	if _, has := route["default_domain_resolver"]; has {
		t.Errorf("резолвер не должен появляться в базе: %v", route)
	}
	// ensureBaseConfig preserves existing route.final — removal is done
	// separately by removeFinalFromBase, called after ensureBaseConfig in
	// Operator.New. This test only exercises ensureBaseConfig, so final
	// stays "direct" here.
	if route["final"] != "direct" {
		t.Errorf("route.final lost: %v", route["final"])
	}
}

func TestEnsureBaseConfig_RespectsExistingDomainResolver(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	// User picked a custom resolver. Heal must NOT clobber.
	custom := `{"log":{"level":"trace","timestamp":true},"experimental":{"clash_api":{"external_controller":"127.0.0.1:9099"}},"route":{"final":"direct","default_domain_resolver":"my-resolver"}}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(custom), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	_ = json.Unmarshal(raw, &m)
	if m["route"].(map[string]any)["default_domain_resolver"] != "my-resolver" {
		t.Errorf("user resolver clobbered, got %v", m["route"])
	}
}

func TestEnsureBaseConfig_MaterialisesMissingRouteBlock(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	// Real-world shape: legacy 00-base.json from a pre-route-fix awg-manager
	// build. The file has no route block at all. sing-box 1.13+ FATALs on
	// this — we materialise the route block + resolver unconditionally.
	stale := `{"dns":{"final":"dns-doh","servers":[{"server":"1.1.1.1","tag":"dns-bootstrap","type":"udp"}],"strategy":"ipv4_only"},"experimental":{"clash_api":{"external_controller":"127.0.0.1:9099"}},"log":{"level":"trace","timestamp":true}}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(stale), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	// Блок route в базе больше не материализуется — он приходит из
	// 99-defaults.json вместе с дефолтным резолвером.
	if route, ok := m["route"].(map[string]any); ok {
		if _, has := route["default_domain_resolver"]; has {
			t.Errorf("резолвер не должен появляться в базе: %v", route)
		}
	}
	// Легаси-strategy ensureBaseConfig не мигрирует: её выносит из базы
	// reconcileDerivedDefaults (см. TestReconcileDerivedDefaults_*).
	if m["dns"].(map[string]any)["strategy"] != "ipv4_only" {
		t.Errorf("ensureBaseConfig не должен трогать strategy: %v", m["dns"])
	}
	if m["log"].(map[string]any)["level"] != "info" {
		t.Errorf("log.level lost: %v", m["log"])
	}
}

// Existing installs carry 00-base.json with the legacy dns.strategy
// "ipv4_only" (issue #180 — drops AAAA/IPv6). ensureBaseConfig must migrate
// it to "prefer_ipv4" on startup; a non-legacy strategy is left untouched.
func TestEnsureBaseConfig_MigratesIpv4OnlyStrategy(t *testing.T) {
	configDir := filepath.Join(t.TempDir(), "config.d")
	_ = os.MkdirAll(configDir, 0755)
	basePath := filepath.Join(configDir, "00-base.json")
	stale := `{"dns":{"final":"dns-bootstrap","servers":[{"server":"1.1.1.1","tag":"dns-bootstrap","type":"udp"}],"strategy":"ipv4_only"},"route":{"default_domain_resolver":"dns-bootstrap"},"outbounds":[{"type":"direct","tag":"direct"}]}`
	if err := os.WriteFile(basePath, []byte(stale), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	// ensureBaseConfig легаси-strategy больше не переписывает: её (как и наш
	// prefer_ipv4) выносит из базы reconcileDerivedDefaults — см.
	// TestReconcileDerivedDefaults_MigratesOurValuesOutOfBase.
	if got := m["dns"].(map[string]any)["strategy"]; got != "ipv4_only" {
		t.Errorf("ensureBaseConfig не должен трогать strategy, got %v", got)
	}
}

// A non-legacy strategy in 00-base.json must NOT be rewritten by the migration.
func TestEnsureBaseConfig_KeepsNonLegacyStrategy(t *testing.T) {
	configDir := filepath.Join(t.TempDir(), "config.d")
	_ = os.MkdirAll(configDir, 0755)
	basePath := filepath.Join(configDir, "00-base.json")
	cfg := `{"dns":{"final":"dns-bootstrap","servers":[{"server":"1.1.1.1","tag":"dns-bootstrap","type":"udp"}],"strategy":"ipv6_only"},"route":{"default_domain_resolver":"dns-bootstrap"},"outbounds":[{"type":"direct","tag":"direct"}]}`
	if err := os.WriteFile(basePath, []byte(cfg), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	_ = json.Unmarshal(raw, &m)
	if got := m["dns"].(map[string]any)["strategy"]; got != "ipv6_only" {
		t.Errorf("non-legacy strategy must be preserved, got %v", got)
	}
}

func TestOperator_HandleStdoutLine_RedactsSensitiveHosts(t *testing.T) {
	cap := &captureLogger{}
	op := &Operator{
		processLogger: logging.NewScopedLogger(cap, logging.GroupSingbox, logging.SubSBProcess),
	}

	op.handleStdoutLine("lookup domain node.example.org and dial 203.0.113.77")

	got := cap.snapshot()
	if len(got) != 1 {
		t.Fatalf("expected one log, got %d", len(got))
	}
	msg := got[0].Message
	if strings.Contains(msg, "node.example.org") || strings.Contains(msg, "203.0.113.77") {
		t.Fatalf("raw sensitive value leaked: %q", msg)
	}
	if !strings.Contains(msg, "no************rg") || !strings.Contains(msg, "20********77") {
		t.Fatalf("redacted values missing: %q", msg)
	}
	if got[0].Sub != logging.SubSBProcess {
		t.Fatalf("subgroup = %q, want %q", got[0].Sub, logging.SubSBProcess)
	}
}

func TestOperator_HandleStderrLine_RedactsAndSetsLastError(t *testing.T) {
	op := &Operator{log: slog.New(slog.NewTextHandler(io.Discard, nil))}
	op.handleStderrLine("FATAL[0000] lookup failed for node.example.org: 203.0.113.77")
	last := op.LastError()
	if strings.Contains(last, "node.example.org") || strings.Contains(last, "203.0.113.77") {
		t.Fatalf("raw sensitive value leaked into LastError: %q", last)
	}
	if !strings.Contains(last, "no************rg") || !strings.Contains(last, "20********77") {
		t.Fatalf("redacted values missing in LastError: %q", last)
	}
}

func TestHandleStderrLine_StartedClearsLastError(t *testing.T) {
	op := &Operator{log: slog.New(slog.NewTextHandler(io.Discard, nil))}
	op.handleStderrLine("+0000 2026-06-14 12:00:00 FATAL[0000] start service: boom")
	if op.LastError() == "" {
		t.Fatalf("precondition: expected lastError set after FATAL")
	}
	op.handleStderrLine("+0000 2026-06-14 12:00:01 INFO sing-box started (0.01s)")
	if got := op.LastError(); got != "" {
		t.Errorf("LastError = %q, want empty after successful start", got)
	}
}

func TestOperator_HandleExit_RedactsLastError(t *testing.T) {
	op := &Operator{log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	op.handleExit(errors.New("exit for node.example.org: 203.0.113.77"), "", false)
	last := op.LastError()
	if strings.Contains(last, "node.example.org") || strings.Contains(last, "203.0.113.77") {
		t.Fatalf("raw sensitive value leaked from err: %q", last)
	}
	if !strings.Contains(last, "no************rg") || !strings.Contains(last, "20********77") {
		t.Fatalf("redacted values missing from err: %q", last)
	}

	op.handleExit(errors.New("exit"), "stderr for node.example.org: 203.0.113.77", false)
	last = op.LastError()
	if strings.Contains(last, "node.example.org") || strings.Contains(last, "203.0.113.77") {
		t.Fatalf("raw sensitive value leaked from stderrTail: %q", last)
	}
	if !strings.Contains(last, "no************rg") || !strings.Contains(last, "20********77") {
		t.Fatalf("redacted values missing from stderrTail: %q", last)
	}
}

func TestClassifyProcessLine(t *testing.T) {
	tests := []struct {
		in   string
		want logging.Level
	}{
		{"sing-box version 1.9.3 starting", logging.LevelInfo},
		{"FATAL: failed to bind tproxy", logging.LevelError},
		{"ERROR connecting to outbound", logging.LevelError},
		{"panic: nil dereference", logging.LevelError},
		{"failed to load config", logging.LevelError},
		{"WARN deprecated config field", logging.LevelWarn},
		{"warning: unused outbound", logging.LevelWarn},
		{"INFO route table updated", logging.LevelInfo},
		{"", logging.LevelInfo},
		{"some random output", logging.LevelInfo},
	}
	for _, tc := range tests {
		got := classifyProcessLine(tc.in)
		if got != tc.want {
			t.Errorf("classifyProcessLine(%q) = %q, want %q", tc.in, got, tc.want)
		}
	}
}

func TestFreshBaseConfig_CacheFilePathIsAbsolute(t *testing.T) {
	cfg := freshBaseConfig("info", "", 0, defaultCacheDBPath)
	exp := cfg["experimental"].(map[string]any)
	cf := exp["cache_file"].(map[string]any)
	if cf["enabled"] != true {
		t.Errorf("cache_file.enabled=%v want true", cf["enabled"])
	}
	got := cf["path"]
	want := defaultCacheDBPath
	if got != want {
		t.Errorf("cache_file.path=%q want %q", got, want)
	}
}

func TestEnsureBaseConfig_PreservesExistingDirectOutbound(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "config.d")
	_ = os.MkdirAll(configDir, 0755)
	// User customised direct (e.g. bind to a specific interface). Heal
	// must NOT clobber — bail as soon as a tag=="direct" entry is seen.
	custom := `{"log":{"level":"trace"},"outbounds":[{"type":"direct","tag":"direct","bind_interface":"eth0"}]}`
	basePath := filepath.Join(configDir, "00-base.json")
	if err := os.WriteFile(basePath, []byte(custom), 0644); err != nil {
		t.Fatal(err)
	}
	ensureBaseConfig(configDir, "info", "", 0, "")
	raw, _ := os.ReadFile(basePath)
	var m map[string]any
	_ = json.Unmarshal(raw, &m)
	obs := m["outbounds"].([]any)
	if len(obs) != 1 {
		t.Fatalf("want 1 outbound, got %d", len(obs))
	}
	d := obs[0].(map[string]any)
	if d["bind_interface"] != "eth0" {
		t.Errorf("user bind_interface clobbered: %#v", d)
	}
}

// preflightConfigDir runs our local configmerge first so duplicate
// tags surface with both conflicting slot file names — actionable
// where `sing-box check` alone reports only the tag.
func TestPreflightConfigDir_SurfacesCollisionWithBothFilenames(t *testing.T) {
	configDir := t.TempDir()
	base := `{"outbounds":[{"type":"direct","tag":"direct"}]}`
	dup := `{"outbounds":[{"type":"direct","tag":"direct"}]}`
	if err := os.WriteFile(filepath.Join(configDir, "00-base.json"), []byte(base), 0644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(configDir, "10-tunnels.json"), []byte(dup), 0644); err != nil {
		t.Fatal(err)
	}

	// Validator that would falsely pass — proves preflight stops at
	// configmerge before delegating, so the diagnostic stays ours.
	op := &Operator{
		configPath: configDir,
		validator: &Validator{
			binary: "/nonexistent",
			exec:   func(context.Context, string, ...string) ([]byte, error) { return nil, nil },
		},
	}

	err := op.preflightConfigDir()
	if err == nil {
		t.Fatal("preflightConfigDir: want error, got nil")
	}
	msg := err.Error()
	for _, want := range []string{`outbounds`, `"direct"`, `00-base.json`, `10-tunnels.json`} {
		if !strings.Contains(msg, want) {
			t.Errorf("preflight error missing %q: %s", want, msg)
		}
	}
}

// On a clean tree, preflight falls through to sing-box check — the
// failure path we use to prove the second stage actually runs.
func TestPreflightConfigDir_FallsThroughToValidator(t *testing.T) {
	configDir := t.TempDir()
	// One slot, one direct outbound — no collisions.
	if err := os.WriteFile(filepath.Join(configDir, "00-base.json"),
		[]byte(`{"outbounds":[{"type":"direct","tag":"direct"}]}`), 0644); err != nil {
		t.Fatal(err)
	}

	validatorCalls := 0
	op := &Operator{
		configPath: configDir,
		validator: &Validator{
			binary: "/nonexistent",
			exec: func(context.Context, string, ...string) ([]byte, error) {
				validatorCalls++
				return []byte("synthetic schema failure"), errSyntheticValidator
			},
		},
	}

	err := op.preflightConfigDir()
	if err == nil {
		t.Fatal("want validator error to surface, got nil")
	}
	if validatorCalls != 1 {
		t.Errorf("validator must be called exactly once after configmerge success, got %d", validatorCalls)
	}
	if !strings.Contains(err.Error(), "synthetic schema failure") {
		t.Errorf("validator error must propagate verbatim, got: %s", err)
	}
}

func TestParseProxyIdx_EmptyReturnsSentinel(t *testing.T) {
	idx, err := parseProxyIdx("")
	if err != nil {
		t.Errorf("parseProxyIdx(\"\") err = %v, want nil", err)
	}
	if idx != -1 {
		t.Errorf("parseProxyIdx(\"\") idx = %d, want -1 (sentinel)", idx)
	}
}

func TestParseProxyIdx_ValidProxy(t *testing.T) {
	idx, err := parseProxyIdx("Proxy3")
	if err != nil || idx != 3 {
		t.Errorf("parseProxyIdx(Proxy3) = (%d, %v), want (3, nil)", idx, err)
	}
}

func TestParseProxyIdx_Malformed(t *testing.T) {
	if _, err := parseProxyIdx("garbage"); err == nil {
		t.Error("parseProxyIdx(garbage) should error")
	}
}

// TestRemoveTunnel_EmptyProxyInterface_ParseSentinelSkipsNDMS verifies the
// branch where a tunnel has empty ProxyInterface (NDMS Proxy toggle was off
// when added): the sentinel from parseProxyIdx flows into the
// `if proxyIdx >= 0` guard in RemoveTunnel (~operator.go:1446), skipping
// RemoveProxy without error. End-to-end RemoveTunnel needs a live sing-box
// binary (applyConfig forks it) — covered by manual scenarios in T23 (S4).
// This unit test pins the sentinel contract.
func TestRemoveTunnel_EmptyProxyInterface_ParseSentinelSkipsNDMS(t *testing.T) {
	idx, err := parseProxyIdx("")
	if err != nil {
		t.Fatalf("sentinel broken: parseProxyIdx(\"\") err = %v", err)
	}
	if idx >= 0 {
		t.Errorf("sentinel must be < 0 (so guard skips RemoveProxy), got %d", idx)
	}
}

// TestListTunnels_Running_NDMSDisabled_UsesClash verifies that when the
// NDMS Proxy toggle is off, ListTunnels falls back from the kernel-iface
// probe (which would always return false — no t2sN exists) to the Clash
// /proxies endpoint. It also pins the post-condition that derived
// ProxyInterface/KernelInterface (which Tunnels() computes from
// listenPort regardless of mode) are cleared in the returned slice so
// the API/UI consistently reflect the NDMS-free state.
func TestListTunnels_Running_NDMSDisabled_UsesClash(t *testing.T) {
	// Test config has listen_port = firstPort (= 1080), so Tunnels()
	// parser DOES derive ProxyInterface=Proxy0 / KernelInterface=t2s0
	// from listenPort — we then assert the disabled path clears them.
	tunnelsJSON := `{
		"inbounds":[{"type":"mixed","tag":"us-vless-in","listen":"127.0.0.1","listen_port":1080}],
		"outbounds":[{"type":"vless","tag":"us-vless","server":"x","server_port":443}],
		"route":{"rules":[{"inbound":"us-vless-in","outbound":"us-vless"}]}
	}`

	cases := []struct {
		name         string
		clashHandler func(http.ResponseWriter, *http.Request)
		clashAddr    string // overrides if non-empty
		wantRunning  bool
	}{
		{
			name: "clash reports outbound present → Running true",
			clashHandler: func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Path == "/proxies" {
					_, _ = io.WriteString(w, `{"proxies":{"us-vless":{"name":"us-vless","type":"vless"}}}`)
					return
				}
				http.NotFound(w, r)
			},
			wantRunning: true,
		},
		{
			name:        "clash unreachable → Running false",
			clashAddr:   "127.0.0.1:1", // unused port
			wantRunning: false,
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			configDir := filepath.Join(dir, "config.d")
			if err := os.MkdirAll(configDir, 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(configDir, "10-tunnels.json"), []byte(tunnelsJSON), 0o644); err != nil {
				t.Fatal(err)
			}
			pidPath := filepath.Join(dir, "sing-box.pid")
			if err := os.WriteFile(pidPath, []byte(fmt.Sprintf("%d\n", os.Getpid())), 0o644); err != nil {
				t.Fatal(err)
			}

			op := newOperatorForTest(t, withNDMSProxyEnabled(func() bool { return false }))
			op.dir = dir
			op.configPath = configDir
			op.pidPath = pidPath
			op.proc = NewProcess(op.binary, configDir, pidPath)
			t.Cleanup(op.proc.Close)
			// The pid file holds the test process's own PID to fake "running";
			// bypass the /proc cmdline identity check which would reject it.
			op.proc.matchBinaryFn = func(int) bool { return true }

			var srvAddr string
			if tc.clashHandler != nil {
				srv := httptest.NewServer(http.HandlerFunc(tc.clashHandler))
				defer srv.Close()
				srvAddr = strings.TrimPrefix(srv.URL, "http://")
			} else {
				srvAddr = tc.clashAddr
			}
			op.clash = NewClashClient(srvAddr)

			tuns, err := op.ListTunnels(context.Background())
			if err != nil {
				t.Fatalf("ListTunnels: %v", err)
			}
			if len(tuns) != 1 {
				t.Fatalf("tunnels = %d, want 1", len(tuns))
			}
			if tuns[0].Running != tc.wantRunning {
				t.Errorf("Running = %v, want %v", tuns[0].Running, tc.wantRunning)
			}
			if tuns[0].ProxyInterface != "" {
				t.Errorf("ProxyInterface = %q, want empty in disabled mode", tuns[0].ProxyInterface)
			}
			if tuns[0].KernelInterface != "" {
				t.Errorf("KernelInterface = %q, want empty in disabled mode", tuns[0].KernelInterface)
			}
		})
	}
}

func TestOutboundFingerprint(t *testing.T) {
	tests := []struct {
		name string
		ob   map[string]any
		want string
	}{
		{
			"vless full",
			map[string]any{"type": "vless", "server": "ex.com", "server_port": 443, "uuid": "uuid-1"},
			"vless|ex.com|443|uuid-1",
		},
		{
			"trojan password",
			map[string]any{"type": "trojan", "server": "ex.com", "server_port": 443, "password": "secret"},
			"trojan|ex.com|443|secret",
		},
		{
			"hysteria2 password",
			map[string]any{"type": "hysteria2", "server": "ex.com", "server_port": 8443, "password": "p"},
			"hysteria2|ex.com|8443|p",
		},
		{
			"naive concat",
			map[string]any{"type": "naive", "server": "ex.com", "server_port": 443, "username": "u", "password": "p"},
			"naive|ex.com|443|u:p",
		},
		{
			"unknown type → empty",
			map[string]any{"type": "wireguard", "server": "ex.com", "server_port": 443},
			"",
		},
		{
			"missing server → empty",
			map[string]any{"type": "vless", "server_port": 443, "uuid": "x"},
			"",
		},
		{
			"missing port → empty",
			map[string]any{"type": "vless", "server": "ex.com", "uuid": "x"},
			"",
		},
		{
			"missing uuid → empty (для vless)",
			map[string]any{"type": "vless", "server": "ex.com", "server_port": 443},
			"",
		},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			if got := outboundFingerprint(tc.ob); got != tc.want {
				t.Errorf("outboundFingerprint = %q, want %q", got, tc.want)
			}
		})
	}
}

// ---------------------------------------------------------------------------
// Helpers for constructing a minimal Operator in tests.
// ---------------------------------------------------------------------------

type operatorOpt func(*OperatorDeps)

func withNDMSProxyEnabled(fn func() bool) operatorOpt {
	return func(d *OperatorDeps) { d.IsNDMSProxyEnabled = fn }
}

func newOperatorForTest(t *testing.T, opts ...operatorOpt) *Operator {
	t.Helper()
	d := OperatorDeps{
		Log: slog.New(slog.NewTextHandler(io.Discard, nil)),
		Dir: t.TempDir(),
	}
	for _, o := range opts {
		o(&d)
	}
	op := NewOperator(d)
	t.Cleanup(op.Process().Close)
	return op
}

// TestNextFreeListenPortSlot covers the NDMS-free slot allocator used by
// AddTunnels when the NDMS Proxy toggle is off. Сам AddTunnels пинуется юнитом —
// см. TestAddTunnels_RejectsDuplicateOfExistingTunnel.
func TestNextFreeListenPortSlot(t *testing.T) {
	tests := []struct {
		name     string
		existing []int // existing listen ports
		reserved map[int]bool
		want     int
	}{
		{"empty config, no reserved", nil, nil, 0},
		{"one tunnel at slot 0", []int{firstPort}, nil, 1},
		{"gap reuse: slot 1 free", []int{firstPort, firstPort + 2}, nil, 1},
		{"reserved within batch", nil, map[int]bool{0: true, 1: true}, 2},
		{"existing + reserved", []int{firstPort}, map[int]bool{1: true}, 2},
		{"sub-firstPort port ignored", []int{1000, firstPort}, nil, 1},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			cfg := newTestConfigWithListenPorts(t, tc.existing)
			got := nextFreeListenPortSlot(cfg, tc.reserved)
			if got != tc.want {
				t.Errorf("nextFreeListenPortSlot = %d, want %d", got, tc.want)
			}
		})
	}
}

// newTestConfigWithListenPorts builds a minimal *Config whose Tunnels()
// reports tunnels with the given listenPorts. Used by TestNextFreeListenPortSlot.
func newTestConfigWithListenPorts(t *testing.T, ports []int) *Config {
	t.Helper()
	cfg := NewConfig()
	for i, p := range ports {
		tag := fmt.Sprintf("test-%d", i)
		ob := json.RawMessage(fmt.Sprintf(`{"type":"vless","server":"x","server_port":443,"tag":%q}`, tag))
		if err := cfg.AddTunnelWithListenPort(tag, "vless", "x", 443, p, ob); err != nil {
			t.Fatalf("seed tunnel listenPort=%d: %v", p, err)
		}
	}
	return cfg
}

func TestGetStatus_NDMSProxyEnabled_Mirrors(t *testing.T) {
	tests := []struct {
		name    string
		enabled bool
	}{
		{"enabled true", true},
		{"enabled false", false},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			op := newOperatorForTest(t, withNDMSProxyEnabled(func() bool { return tc.enabled }))
			got := op.GetStatus(context.Background())
			if got.NDMSProxyEnabled != tc.enabled {
				t.Errorf("NDMSProxyEnabled = %v, want %v", got.NDMSProxyEnabled, tc.enabled)
			}
		})
	}
}

// --- removeFinalFromBase tests ---

// --- freshBaseConfig DNS (#445) ---

func TestFreshBaseConfig_OmitsDNSFinal_KeepsStrategy(t *testing.T) {
	cfg := freshBaseConfig("info", "", 0, defaultCacheDBPath)
	dns, ok := cfg["dns"].(map[string]any)
	if !ok {
		t.Fatalf("dns block missing/wrong type: %v", cfg["dns"])
	}
	if _, has := dns["final"]; has {
		t.Errorf("dns.final must be omitted (owned by 20-router.json), got %v", dns["final"])
	}
	// strategy ушла в 99-defaults вместе с резолвером — см.
	// TestFreshBaseConfig_OmitsDerivedScalars.
	if _, has := dns["strategy"]; has {
		t.Errorf("dns.strategy must live in 99-defaults, got %v", dns["strategy"])
	}
	servers, _ := dns["servers"].([]any)
	if len(servers) != 1 {
		t.Fatalf("dns.servers: want 1 bootstrap server, got %v", dns["servers"])
	}
	first, _ := servers[0].(map[string]any)
	if first["tag"] != "dns-bootstrap" {
		t.Errorf("first dns server tag: want dns-bootstrap, got %v", first["tag"])
	}
}

// --- removeDNSFinalFromBase tests (#445) ---

func TestOperator_Install_NoSpace_ReturnsErrNoSpace(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box") // не существует
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	inst := installer.New(binary, "test-arch", installer.BinarySpec{
		Version: "1.2.3", URL: "u", SHA256: "s", Size: 100 << 20,
	}, nil)
	inst.SetFreeDiskFn(func(string) (int64, bool) { return 50 << 20, true })
	op.SetInstaller(inst)

	if err := op.Install(context.Background()); !errors.Is(err, ErrNoSpace) {
		t.Fatalf("Install = %v, want ErrNoSpace", err)
	}
	if got := inst.EvaluateInstallState(""); got != installer.InstallStateMissingNoSpace {
		t.Fatalf("EvaluateInstallState=%q, want %q", got, installer.InstallStateMissingNoSpace)
	}
}

func TestOperator_Update_NoSpace_ReturnsErrNoSpace(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("old-content"), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	inst := installer.New(binary, "test-arch", installer.BinarySpec{
		Version: "1.2.3", URL: "u", SHA256: "different-sha", Size: 100 << 20,
	}, nil)
	inst.SetFreeDiskFn(func(string) (int64, bool) { return 50 << 20, true })
	op.SetInstaller(inst)

	if err := op.Update(context.Background()); !errors.Is(err, ErrNoSpace) {
		t.Fatalf("Update = %v, want ErrNoSpace", err)
	}
	if got := inst.EvaluateInstallState(""); got != installer.InstallStateOutdatedNoSpace {
		t.Fatalf("EvaluateInstallState=%q, want %q", got, installer.InstallStateOutdatedNoSpace)
	}
}

// Install поверх устаревшего бинаря и Update без бинаря — тот же гейт места:
// раньше каждый метод сверял только «своё» NoSpace-состояние и скачивал.
func TestOperator_InstallUpdate_CrossStateNoSpace(t *testing.T) {
	for _, c := range []struct {
		name    string
		present bool
		call    func(*Operator) error
	}{
		{"Install поверх старого", true, func(o *Operator) error { return o.Install(context.Background()) }},
		{"Update без бинаря", false, func(o *Operator) error { return o.Update(context.Background()) }},
	} {
		t.Run(c.name, func(t *testing.T) {
			dir := t.TempDir()
			binary := filepath.Join(dir, "sing-box")
			if c.present {
				if err := os.WriteFile(binary, []byte("old-content"), 0o755); err != nil {
					t.Fatal(err)
				}
			}
			op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
			inst := installer.New(binary, "test-arch", installer.BinarySpec{
				Version: "1.2.3", URL: "u", SHA256: "different-sha", Size: 100 << 20,
			}, nil)
			inst.SetFreeDiskFn(func(string) (int64, bool) { return 50 << 20, true })
			op.SetInstaller(inst)
			if err := c.call(op); !errors.Is(err, ErrNoSpace) {
				t.Fatalf("got %v, want ErrNoSpace", err)
			}
		})
	}
}

// Брошенный оборванным скачиванием .tmp съедает место. Install/Update сносят
// его до гейта, иначе отказ «нет места» был бы вечным.
func TestOperator_InstallUpdate_DiscardStaleTmpBeforeGate(t *testing.T) {
	for _, c := range []struct {
		name    string
		present bool
		call    func(*Operator) error
	}{
		{"Install", false, func(o *Operator) error { return o.Install(context.Background()) }},
		{"Update", true, func(o *Operator) error { return o.Update(context.Background()) }},
	} {
		t.Run(c.name, func(t *testing.T) {
			dir := t.TempDir()
			binary := filepath.Join(dir, "sing-box")
			if c.present {
				if err := os.WriteFile(binary, []byte("old-content"), 0o755); err != nil {
					t.Fatal(err)
				}
			}
			tmp := binary + ".tmp"
			if err := os.WriteFile(tmp, []byte("half"), 0o644); err != nil {
				t.Fatal(err)
			}
			op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
			inst := installer.New(binary, "test-arch", installer.BinarySpec{
				Version: "1.2.3", URL: "u", SHA256: "different-sha", Size: 100 << 20,
			}, nil)
			// Места хватает, только пока tmp удалён.
			inst.SetFreeDiskFn(func(string) (int64, bool) {
				if _, err := os.Stat(tmp); err == nil {
					return 50 << 20, true
				}
				return 1 << 30, true
			})
			op.SetInstaller(inst)
			// Downloader не подключён — дальше гейта упадёт с другой ошибкой.
			if err := c.call(op); errors.Is(err, ErrNoSpace) {
				t.Fatalf("got ErrNoSpace: брошенный tmp не снесён до гейта")
			}
		})
	}
}

// same-version+same-sha → MatchesPinnedBytes==true → Update должен быть no-op
// без обращения к gate (gate стоит ПОСЛЕ этого early-return).
// UPX-копия pinned-версии: Update — no-op, скачивания нет. Downloader не
// сконфигурирован, поэтому попытка скачать вернула бы ошибку.
func TestOperator_Update_UPXPinned_NoOp(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	body := []byte("#!/bin/sh\n# UPX! marker as in a packed ELF\necho 'sing-box version 1.2.3'\n")
	if err := os.WriteFile(binary, body, 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	inst := installer.New(binary, "test-arch", installer.BinarySpec{
		Version: "1.2.3", URL: "u", SHA256: strings.Repeat("f", 64), Size: 100 << 20,
	}, nil)
	inst.SetFreeDiskFn(func(string) (int64, bool) { return 200 << 20, true })
	op.SetInstaller(inst)

	if err := op.Update(context.Background()); err != nil {
		t.Fatalf("Update = %v, want nil no-op for UPX copy of pinned version", err)
	}
}

func TestOperator_Update_SameVersionSameSHA_NoOp(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	// Скрипт, выводящий точный version-format, который парсит installer.versionRe.
	body := []byte("#!/bin/sh\necho 'sing-box version 1.2.3'\n")
	sum := sha256.Sum256(body)
	sha := hex.EncodeToString(sum[:])
	if err := os.WriteFile(binary, body, 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Dir: dir, Binary: binary})
	inst := installer.New(binary, "test-arch", installer.BinarySpec{
		Version: "1.2.3", URL: "u", SHA256: sha, Size: 100 << 20,
	}, nil)
	// freeDisk специально мал — gate сработал бы, если бы достигся
	inst.SetFreeDiskFn(func(string) (int64, bool) { return 1 << 10, true })
	op.SetInstaller(inst)

	if err := op.Update(context.Background()); err != nil {
		t.Fatalf("Update returned error, expected no-op nil: %v", err)
	}
	// Бинарь не тронут — Update вернулся через MatchesPinnedBytes до gate'а.
	if _, err := os.Stat(binary); err != nil {
		t.Fatalf("binary disappeared: %v", err)
	}
}

// TestParseTunnelLinksInput covers the whole-body detection step of
// AddTunnels: канонический mieru client config JSON (экспорт панелей)
// парсится целиком, а не построчно; обычные share-link'и идут прежним
// line-split путём. Full AddTunnels integration requires a live sing-box
// binary — see TestNextFreeListenPortSlot comment above.
func TestParseTunnelLinksInput(t *testing.T) {
	mieruJSON := `{
		"profiles": [
			{
				"profileName": "default",
				"user": { "name": "baozi", "password": "manlianpenfen" },
				"servers": [
					{
						"ipAddress": "12.34.56.78",
						"portBindings": [
							{ "port": 6666, "protocol": "TCP" },
							{ "port": 6489, "protocol": "UDP" }
						]
					}
				]
			}
		],
		"activeProfile": "default"
	}`
	res := ParseTunnelLinksInput(mieruJSON)
	if len(res.Errors) != 0 {
		t.Fatalf("errors: %+v", res.Errors)
	}
	if len(res.Outbounds) != 2 {
		t.Fatalf("outbounds=%d want 2 (TCP+UDP)", len(res.Outbounds))
	}
	for _, p := range res.Outbounds {
		if p.Protocol != "mieru" || p.Server != "12.34.56.78" {
			t.Fatalf("unexpected outbound: %+v", p)
		}
	}

	// Обычные share-link'и — прежний построчный путь.
	res = ParseTunnelLinksInput("vless://3a3b1c2e-9999-4321-aaaa-1234567890ab@h.example:443?security=tls&sni=h#A\ntrojan://p@h.example:444?security=tls&sni=h#B")
	if len(res.Errors) != 0 {
		t.Fatalf("errors: %+v", res.Errors)
	}
	if len(res.Outbounds) != 2 {
		t.Fatalf("outbounds=%d want 2", len(res.Outbounds))
	}
}

func TestNewOperator_WiresEventBus(t *testing.T) {
	// Проверяем, что конструктор корректно присваивает Bus из OperatorDeps.
	bus := events.NewBus()
	op := NewOperator(OperatorDeps{
		Dir: t.TempDir(),
		Bus: bus,
	})
	if op.bus != bus {
		t.Fatalf("bus mismatch: got %p, want %p", op.bus, bus)
	}
}

// F487: Cleanup сносит СВОЙ каталог, а не каталог бинаря. В проде это один
// путь; в песочнице (-data-dir) бинарь боевой, и его каталог не наш.
func TestCleanup_RemovesOwnDirNotBinaryDir(t *testing.T) {
	own := t.TempDir()
	binDir := t.TempDir()
	bin := filepath.Join(binDir, "sing-box")
	if err := os.WriteFile(bin, []byte("x"), 0o755); err != nil {
		t.Fatal(err)
	}
	op := NewOperator(OperatorDeps{Log: slog.New(slog.NewTextHandler(io.Discard, nil)), Dir: own, Binary: bin})
	t.Cleanup(op.Process().Close)
	if err := op.Cleanup(context.Background()); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(bin); err != nil {
		t.Fatalf("Cleanup снёс чужой каталог бинаря: %v", err)
	}
	if _, err := os.Stat(own); !os.IsNotExist(err) {
		t.Fatalf("свой каталог не снесён: %v", err)
	}
}

// Кэш sing-box в RAM (2.22) — вне своего каталога: удаление пакета убирает и
// его, иначе файл держит память до перезагрузки.
func TestCleanup_RemovesTmpCacheDB(t *testing.T) {
	cache := filepath.Join(t.TempDir(), "singbox-cache.db")
	if err := os.WriteFile(cache, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	prev := tempCacheDBPath
	tempCacheDBPath = cache
	t.Cleanup(func() { tempCacheDBPath = prev })
	op := NewOperator(OperatorDeps{Log: slog.New(slog.NewTextHandler(io.Discard, nil)), Dir: t.TempDir(), Binary: filepath.Join(t.TempDir(), "sing-box")})
	t.Cleanup(op.Process().Close)
	if err := op.Cleanup(context.Background()); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(cache); !os.IsNotExist(err) {
		t.Fatalf("кэш в /tmp не убран: %v", err)
	}
}

// upx на месте и cp -p сохраняют mtime: подменённый бинарь другого размера
// с прежним mtime сайдкаром больше не верится (F137). Сайдкар без размера
// (старый или положенный руками) — по-прежнему по mtime.
func TestReadFreshSidecar_SizeMismatchIsStale(t *testing.T) {
	dir := t.TempDir()
	binary := filepath.Join(dir, "sing-box")
	if err := os.WriteFile(binary, []byte("v1-binary"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := writeSidecar(binary, "1.0.0"); err != nil {
		t.Fatal(err)
	}
	if m, ok := readFreshSidecar(binary); !ok || m.Version != "1.0.0" {
		t.Fatalf("свежий сайдкар: %+v %v", m, ok)
	}
	// Подмена с сохранением mtime.
	fi, _ := os.Stat(binary)
	if err := os.WriteFile(binary, []byte("v2-binary-other-size"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Chtimes(binary, fi.ModTime(), fi.ModTime()); err != nil {
		t.Fatal(err)
	}
	if _, ok := readFreshSidecar(binary); ok {
		t.Fatal("сайдкар поверили при другом размере бинаря")
	}
	// Сайдкар без размера — сверка только по mtime.
	if err := os.WriteFile(binary+singboxMetaSidecarSuffix, []byte(`{"version":"1.0.0"}`), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, ok := readFreshSidecar(binary); !ok {
		t.Fatal("сайдкар без размера отвергнут")
	}
}
