package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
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
	changed, err := migrateRemoveAWG3(data, cfg, storage.NewSettingsStore(data), func(s string) { logs = append(logs, s) })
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
	if changed, err := migrateRemoveAWG3(data, cfg, storage.NewSettingsStore(data), func(string) {}); changed || err != nil {
		t.Fatalf("повтор: changed=%v err=%v", changed, err)
	}
	if changed, err := migrateRemoveAWG3(t.TempDir(), t.TempDir(), storage.NewSettingsStore(t.TempDir()), func(string) {}); changed || err != nil {
		t.Fatalf("пусто: changed=%v err=%v", changed, err)
	}
}

// Сбой записи ссылок: источники тегов остаются, повтор на следующем старте
// вычистит ссылки (иначе теги терялись, а ссылки висели).
func TestMigrateRemoveAWG3_RefFailureKeepsSources(t *testing.T) {
	if os.Getuid() == 0 {
		t.Skip("root пишет в каталог 0o500")
	}
	data, cfg := t.TempDir(), t.TempDir()
	store := filepath.Join(data, "awg3.json")
	slot := filepath.Join(cfg, "16-awg3.json")
	ro := filepath.Join(cfg, "pending")
	for p, s := range map[string]string{
		store:                               `[{"tag":"awg3-nl"}]`,
		slot:                                `{"endpoints":[{"tag":"awg3-nl"}]}`,
		filepath.Join(ro, "20-router.json"): `{"route":{"final":"awg3-nl"}}`,
	} {
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(s), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.Chmod(ro, 0o500); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.Chmod(ro, 0o755) })

	if _, err := migrateRemoveAWG3(data, cfg, storage.NewSettingsStore(data), func(string) {}); err == nil {
		t.Fatal("сбой записи не вернул ошибку")
	}
	for _, p := range []string{store, slot} {
		if _, err := os.Stat(p); err != nil {
			t.Errorf("источник тегов удалён при сбое: %s", p)
		}
	}
}

// Глобальный выход на теге AWG3 сбрасывается: иначе reload падал бы раз в 10 мин.
func TestMigrateRemoveAWG3_ClearsGlobalOutbound(t *testing.T) {
	for _, tc := range []struct{ global, want string }{{"awg3-nl", ""}, {"vless-1", "vless-1"}} {
		data, cfg := t.TempDir(), t.TempDir()
		if err := os.WriteFile(filepath.Join(data, "awg3.json"), []byte(`[{"tag":"awg3-nl"}]`), 0o644); err != nil {
			t.Fatal(err)
		}
		st := storage.NewSettingsStore(data)
		if err := st.Update(func(s *storage.Settings) error { s.SingboxRouter.GlobalOutbound = tc.global; return nil }); err != nil {
			t.Fatal(err)
		}
		if _, err := migrateRemoveAWG3(data, cfg, st, func(string) {}); err != nil {
			t.Fatal(err)
		}
		got, _ := st.Get()
		if got.SingboxRouter.GlobalOutbound != tc.want {
			t.Errorf("global %q → %q, want %q", tc.global, got.SingboxRouter.GlobalOutbound, tc.want)
		}
	}
}

// 90-user.json — конфиг пользователя, его не правим, но ссылку на удалённый
// AWG3-тег называем в журнале: иначе reload падает без подсказки (F1002, M4).
func TestMigrateRemoveAWG3_UserSlotRefLogged(t *testing.T) {
	data, cfg := t.TempDir(), t.TempDir()
	if err := os.WriteFile(filepath.Join(data, "awg3.json"), []byte(`[{"tag":"awg3-nl"}]`), 0o644); err != nil {
		t.Fatal(err)
	}
	user := filepath.Join(cfg, "90-user.json")
	body := []byte(`{"route":{"final":"awg3-nl"}}`)
	if err := os.WriteFile(user, body, 0o644); err != nil {
		t.Fatal(err)
	}
	var logs []string
	if _, err := migrateRemoveAWG3(data, cfg, storage.NewSettingsStore(data), func(s string) { logs = append(logs, s) }); err != nil {
		t.Fatal(err)
	}
	if got, _ := os.ReadFile(user); string(got) != string(body) {
		t.Errorf("90-user.json изменён: %s", got)
	}
	joined := strings.Join(logs, "\n")
	if !strings.Contains(joined, "90-user.json") || !strings.Contains(joined, "awg3-nl") {
		t.Errorf("журнал не называет ссылку в 90-user.json:\n%s", joined)
	}
}
