package main

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Схема уже 42, шаг загрузки не прошёл: строки «схема не поднята» быть не
// должно — она ложная (F1002, M1). При схеме 41 строка остаётся.
func TestMarkSchemaCurrent_FailedStepWarnsOnlyBelowCurrent(t *testing.T) {
	for _, tc := range []struct {
		schema int
		want   bool
	}{{storage.CurrentSchemaVersion, false}, {storage.CurrentSchemaVersion - 1, true}} {
		dir := t.TempDir()
		body := `{"schemaVersion":` + strconv.Itoa(tc.schema) + `}`
		if err := os.WriteFile(filepath.Join(dir, "settings.json"), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
		st := storage.NewSettingsStore(dir)
		if _, err := st.Load(); err != nil {
			t.Fatal(err)
		}
		logSvc := logging.NewService(logOn{})
		t.Cleanup(logSvc.Stop)
		a := &app{settingsStore: st, bootLog: logging.NewScopedLogger(logSvc, "system", "boot")}
		a.bootStepFailed.Store(true)
		a.markSchemaCurrent()
		got, _ := logSvc.GetLogs(logging.BucketApp, "", "", "", time.Time{}, 10, 0)
		found := false
		for _, e := range got {
			found = found || strings.Contains(e.Message, "не поднята")
		}
		if found != tc.want {
			t.Errorf("схема %d: строка «не поднята» = %v, want %v (%+v)", tc.schema, found, tc.want, got)
		}
	}
}
