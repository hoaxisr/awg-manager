package main

import (
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Умолчание переезжает в RAM настройкой (источник правды — она), повтор и
// явная настройка ничего не пишут.
func TestMigrateCacheFileToTmp(t *testing.T) {
	settings := storage.NewSettingsStore(t.TempDir())
	var logs []string
	log := func(m string) { logs = append(logs, m) }

	moved, err := migrateCacheFileToTmp(t.TempDir(), settings, log)
	if err != nil || !moved {
		t.Fatalf("moved=%v err=%v", moved, err)
	}
	if got := settings.GetSingboxCacheFileLocation(); got != storage.CacheFileLocationTmp {
		t.Fatalf("настройка %q", got)
	}
	if len(logs) != 1 {
		t.Fatalf("logs=%v", logs)
	}
	moved, err = migrateCacheFileToTmp(t.TempDir(), settings, log)
	if err != nil || moved || len(logs) != 1 {
		t.Fatalf("повтор: moved=%v err=%v logs=%v", moved, err, logs)
	}
}
