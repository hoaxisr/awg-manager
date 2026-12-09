package storage

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

// unmarkedSchema — схема, которую пишет загрузка старого файла, пока шаги
// загрузки 2.22 не отмечены MarkSchemaCurrent.
const unmarkedSchema = CurrentSchemaVersion - 1

func fileSchema(t *testing.T, dir string) int {
	t.Helper()
	var v struct {
		SchemaVersion int `json:"schemaVersion"`
	}
	if err := json.Unmarshal([]byte(readFile(t, filepath.Join(dir, "settings.json"))), &v); err != nil {
		t.Fatal(err)
	}
	return v.SchemaVersion
}

// Решение владельца 08.12, п.13: схема 42 — отметка «шаги загрузки 2.22
// прошли», а не следствие любой записи настроек. 3.0 стартует только на ≥42.
func TestSchema42_StampedOnlyAfterMark(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "settings.json"), []byte(`{"schemaVersion": 41}`), 0o600); err != nil {
		t.Fatal(err)
	}
	s := NewSettingsStore(dir)
	if _, err := s.Load(); err != nil {
		t.Fatal(err)
	}
	if err := s.SetSingboxManuallyStopped(true); err != nil {
		t.Fatal(err)
	}
	if got := fileSchema(t, dir); got != 41 {
		t.Fatalf("запись до отметки: schemaVersion = %d, want 41", got)
	}
	if err := s.MarkSchemaCurrent(); err != nil {
		t.Fatal(err)
	}
	if got := fileSchema(t, dir); got != 42 {
		t.Fatalf("после отметки: schemaVersion = %d, want 42", got)
	}
	if err := s.MarkSchemaCurrent(); err != nil {
		t.Fatalf("повтор отметки: %v", err)
	}

	// Файл на 42 вниз не опускается: следующий старт пишет 42 и без отметки.
	s2 := NewSettingsStore(dir)
	if _, err := s2.Load(); err != nil {
		t.Fatal(err)
	}
	if err := s2.SetSingboxManuallyStopped(false); err != nil {
		t.Fatal(err)
	}
	if got := fileSchema(t, dir); got != 42 {
		t.Fatalf("старт на 42: schemaVersion = %d, want 42", got)
	}
}

// Свежей установке переносить нечего — сразу текущая схема.
func TestSchema42_FreshInstall(t *testing.T) {
	dir := t.TempDir()
	if _, err := NewSettingsStore(dir).Load(); err != nil {
		t.Fatal(err)
	}
	if got := fileSchema(t, dir); got != CurrentSchemaVersion {
		t.Fatalf("schemaVersion = %d, want %d", got, CurrentSchemaVersion)
	}
}
