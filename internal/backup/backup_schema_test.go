package backup

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// 3.x не мигрирует настройки старше 2.22.0: архив с такой схемой отвергается
// до замены каталога данных, иначе демон после восстановления не поднимется.
func TestRestoreRejectsSchemaBelow42(t *testing.T) {
	manifest := `{"version":1,"type":"awg-manager-full-backup"}`
	for title, settings := range map[string]string{
		"схема 41":   `{"schemaVersion":41}`,
		"без схемы":  `{"version":32}`,
		"битый json": `{"schemaVersion":`,
	} {
		t.Run(title, func(t *testing.T) {
			dataDir := filepath.Join(t.TempDir(), "awg-manager")
			err := Restore(dataDir, bytes.NewReader(forgedArchive(t, map[string]string{
				ManifestName:    manifest,
				"settings.json": settings,
			})))
			if err == nil {
				t.Fatal("архив принят")
			}
			if !strings.Contains(err.Error(), "2.22.0") {
				t.Fatalf("err = %v, ждали подсказку про 2.22.0", err)
			}
			if _, err := os.Stat(dataDir); !os.IsNotExist(err) {
				t.Fatalf("каталог данных создан отвергнутым архивом: err=%v", err)
			}
		})
	}
}

func TestRestoreAcceptsSchema42(t *testing.T) {
	dataDir := filepath.Join(t.TempDir(), "awg-manager")
	err := Restore(dataDir, bytes.NewReader(forgedArchive(t, map[string]string{
		ManifestName:    `{"version":1,"type":"awg-manager-full-backup"}`,
		"settings.json": `{"schemaVersion":42}`,
	})))
	if err != nil {
		t.Fatalf("Restore: %v", err)
	}
}
