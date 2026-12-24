package storage

import (
	"fmt"
	"os"
	"path/filepath"
	"testing"
)

// Файл уже на 41 (шаги загрузки 2.22 ещё не прошли): Load не переписывает
// его — иначе каждый Load (reconcile-тики роутера) пишет флеш, пока схема
// не поднята (F1002, M6). Ниже 41 миграция идёт и файл пишется.
func TestLoad_Schema41NotRewritten(t *testing.T) {
	for _, tc := range []struct {
		schema    int
		wantWrite bool
	}{{CurrentSchemaVersion - 1, false}, {CurrentSchemaVersion - 2, true}} {
		dir := t.TempDir()
		path := filepath.Join(dir, "settings.json")
		body := []byte(fmt.Sprintf(`{"schemaVersion":%d,"sessionTtlHours":%d,"usageLevel":"basic"}`, tc.schema, DefaultSessionTTLHours))
		if err := os.WriteFile(path, body, 0o644); err != nil {
			t.Fatal(err)
		}
		if _, err := NewSettingsStore(dir).Load(); err != nil {
			t.Fatal(err)
		}
		got, _ := os.ReadFile(path)
		if written := string(got) != string(body); written != tc.wantWrite {
			t.Errorf("схема %d: файл переписан = %v, want %v", tc.schema, written, tc.wantWrite)
		}
	}
}
