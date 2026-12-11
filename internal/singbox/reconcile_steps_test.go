package singbox

import (
	"encoding/json"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"testing"
)

// --- фикстуры ---

func writeFixtureJSON(t *testing.T, path string, v any) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := writeJSONFile(path, v); err != nil {
		t.Fatal(err)
	}
}

// --- снапшот дерева ---

func snapshotTree(t *testing.T, root string) map[string]string {
	t.Helper()
	out := map[string]string{}
	err := filepath.WalkDir(root, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		rel, relErr := filepath.Rel(root, p)
		if relErr != nil {
			return relErr
		}
		b, readErr := os.ReadFile(p)
		if readErr != nil {
			return readErr
		}
		out[rel] = string(b)
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func diffTree(t *testing.T, want, got map[string]string) string {
	t.Helper()
	keys := map[string]bool{}
	for k := range want {
		keys[k] = true
	}
	for k := range got {
		keys[k] = true
	}
	names := make([]string, 0, len(keys))
	for k := range keys {
		names = append(names, k)
	}
	sort.Strings(names)
	for _, n := range names {
		if want[n] != got[n] {
			return n + ":\n--- want ---\n" + want[n] + "\n--- got ---\n" + got[n]
		}
	}
	return ""
}

func readJSONMap(t *testing.T, path string) map[string]any {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		if os.IsNotExist(err) {
			return nil
		}
		t.Fatal(err)
	}
	var m map[string]any
	if err := json.Unmarshal(data, &m); err != nil {
		t.Fatalf("parse %s: %v", path, err)
	}
	return m
}

func findReconcileStep(t *testing.T, dir, name string) reconcileStep {
	t.Helper()
	for _, s := range reconcileConfigSteps(filepath.Join(dir, "config.d"), "info", "", 0, "", nil) {
		if s.name == name {
			return s
		}
	}
	t.Fatalf("шаг %q не найден в наборе", name)
	return reconcileStep{}
}

func TestReconcileConfigSteps_EachStepIdempotent(t *testing.T) {
	fixtures := map[string]func(t *testing.T) string{
		stepEnsureBaseConfig: func(t *testing.T) string { // грязный base
			dir := t.TempDir()
			writeFixtureJSON(t, filepath.Join(dir, "config.d", "00-base.json"), map[string]any{
				"log":          map[string]any{"level": "debug"},
				"experimental": map[string]any{"clash_api": map[string]any{"external_controller": "127.0.0.1:9090"}},
				"dns":          map[string]any{"strategy": "ipv4_only"},
				"outbounds":    []any{map[string]any{"type": "block", "tag": "blackhole"}},
			})
			return dir
		},

		stepDerivedDefaults: func(t *testing.T) string { // base с нашими дефолтами + 21-fakeip со своим
			dir := t.TempDir()
			cd := filepath.Join(dir, "config.d")
			writeFixtureJSON(t, filepath.Join(cd, "00-base.json"), map[string]any{
				"dns": map[string]any{"strategy": "prefer_ipv4"},
			})
			writeFixtureJSON(t, filepath.Join(cd, "21-fakeip.json"), map[string]any{
				"dns": map[string]any{"strategy": "ipv4_only"},
			})
			return dir
		},
	}

	for _, s := range reconcileConfigSteps("", "info", "", 0, "", nil) {
		mk, ok := fixtures[s.name]
		if !ok {
			t.Fatalf("шаг %q без фикстуры идемпотентности — дополните таблицу", s.name)
		}
		t.Run(s.name, func(t *testing.T) {
			dir := mk(t)
			step := findReconcileStep(t, dir, s.name)
			step.run()
			first := snapshotTree(t, dir)
			step = findReconcileStep(t, dir, s.name)
			step.run()
			second := snapshotTree(t, dir)
			if d := diffTree(t, first, second); d != "" {
				t.Fatalf("шаг %q не идемпотентен: %s", s.name, d)
			}
		})
	}
}
