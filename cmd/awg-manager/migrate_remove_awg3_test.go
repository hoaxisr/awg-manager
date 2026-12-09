package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestMigrateRemoveAWG3(t *testing.T) {
	data, cfg := t.TempDir(), t.TempDir()
	write := func(p, s string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(s), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	store := filepath.Join(data, "awg3.json")
	write(store, `[{"id":"a","tag":"awg3-nl","endpoint":{}}]`)
	write(filepath.Join(cfg, "16-awg3.json"), `{"endpoints":[{"type":"awg","tag":"awg3-nl"}]}`)
	write(filepath.Join(cfg, "disabled", "16-awg3.json"), `{}`)
	router := filepath.Join(cfg, "20-router.json")
	write(router, `{"route":{"rules":[{"domain":["a.com"],"outbound":"awg3-nl"},{"domain":["b.com"],"outbound":"direct"}],"final":"awg3-nl",
		"rule_set":[{"tag":"rs","download_detour":"awg3-nl"}]},
		"dns":{"servers":[{"tag":"d","detour":"awg3-nl"}]},"x_unknown":1}`)
	user := filepath.Join(cfg, "90-user.json")
	write(user, `{"route":{"rules":[{"outbound":"awg3-nl"}]}}`)
	userBefore, _ := os.ReadFile(user)

	var logs []string
	changed, err := migrateRemoveAWG3(data, cfg, func(s string) { logs = append(logs, s) })
	if err != nil || !changed {
		t.Fatalf("changed=%v err=%v", changed, err)
	}
	for _, p := range []string{store, filepath.Join(cfg, "16-awg3.json"), filepath.Join(cfg, "disabled", "16-awg3.json")} {
		if _, err := os.Stat(p); !os.IsNotExist(err) {
			t.Errorf("остался %s", p)
		}
	}
	if !strings.Contains(strings.Join(logs, "\n"), "awg3-nl") {
		t.Errorf("журнал без тега: %v", logs)
	}
	var root map[string]any
	b, _ := os.ReadFile(router)
	if err := json.Unmarshal(b, &root); err != nil {
		t.Fatal(err)
	}
	route := root["route"].(map[string]any)
	if rules := route["rules"].([]any); len(rules) != 1 || rules[0].(map[string]any)["outbound"] != "direct" {
		t.Errorf("rules = %v", rules)
	}
	if route["final"] != "direct" {
		t.Errorf("final = %v", route["final"])
	}
	if _, ok := route["rule_set"].([]any)[0].(map[string]any)["download_detour"]; ok {
		t.Error("download_detour остался")
	}
	if _, ok := root["dns"].(map[string]any)["servers"].([]any)[0].(map[string]any)["detour"]; ok {
		t.Error("dns detour остался")
	}
	if root["x_unknown"] == nil {
		t.Error("чужое поле потеряно")
	}
	if b, _ := os.ReadFile(user); string(b) != string(userBefore) {
		t.Error("слот пользователя изменён")
	}

	// Повтор и чистая установка — без изменений и без ошибки.
	if changed, err := migrateRemoveAWG3(data, cfg, func(string) {}); changed || err != nil {
		t.Fatalf("повтор: changed=%v err=%v", changed, err)
	}
	if changed, err := migrateRemoveAWG3(t.TempDir(), t.TempDir(), func(string) {}); changed || err != nil {
		t.Fatalf("пусто: changed=%v err=%v", changed, err)
	}
}
