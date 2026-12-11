package storage

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// 3.x работает только на данных 2.22.0 и новее (схема ≥ 42): миграций со
// старых схем в 3.x нет, старый файл отклоняется и остаётся как был.
func TestLoad_RejectsSchemaBelow42(t *testing.T) {
	for _, raw := range []string{`{"schemaVersion": 41}`, `{"schemaVersion": 7}`, `{}`} {
		dir := t.TempDir()
		path := filepath.Join(dir, "settings.json")
		if err := os.WriteFile(path, []byte(raw), 0o600); err != nil {
			t.Fatal(err)
		}
		_, err := NewSettingsStore(dir).Load()
		if !errors.Is(err, ErrSchemaTooOld) {
			t.Fatalf("%s: err = %v, want ErrSchemaTooOld", raw, err)
		}
		if !strings.Contains(err.Error(), "2.22.0") {
			t.Fatalf("%s: текст без версии, до которой обновиться: %v", raw, err)
		}
		if got := readFile(t, path); got != raw {
			t.Fatalf("%s: файл переписан: %s", raw, got)
		}
	}
}

func TestLoad_AcceptsSchema42(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "settings.json"), []byte(`{"schemaVersion": 42, "sessionTtlHours": 24}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := NewSettingsStore(dir).Load(); err != nil {
		t.Fatal(err)
	}
}

// Свежая установка: файла нет — умолчания на текущей схеме, cache.db sing-box
// в RAM (раньше это делал разовый шаг загрузки 2.22).
func TestLoad_FreshInstallDefaults(t *testing.T) {
	dir := t.TempDir()
	s := NewSettingsStore(dir)
	got, err := s.Load()
	if err != nil {
		t.Fatal(err)
	}
	if got.SchemaVersion != CurrentSchemaVersion {
		t.Fatalf("schemaVersion = %d", got.SchemaVersion)
	}
	if got.SingboxRouter.CacheFileLocation != CacheFileLocationTmp {
		t.Fatalf("cacheFileLocation = %q, want %q", got.SingboxRouter.CacheFileLocation, CacheFileLocationTmp)
	}
}
