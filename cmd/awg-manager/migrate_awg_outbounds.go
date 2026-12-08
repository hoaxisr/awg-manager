package main

import (
	"fmt"
	"path/filepath"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// awgOutboundsMigratedMarker — маркер одноразовой миграции 15-awg.json в
// ручные outbound'ы (2.22) в каталоге данных.
const awgOutboundsMigratedMarker = "awg-outbounds-manual.migrated"

// migrateAWGOutbounds — шаг загрузки до старта sing-box: из 15-awg.json уходят
// outbound'ы без ссылок (awgoutbounds.MigrateUnreferenced). Выбранные выходы
// прокси для устройств — из deviceproxy.json напрямую (сервис прокси ещё не
// поднят); файл не прочитан или битый — отказ, повтор на следующем старте.
func migrateAWGOutbounds(dataDir string, orch *singboxorch.Orchestrator, settings *storage.SettingsStore, log awgoutbounds.AppLogger) (bool, error) {
	// Ссылки ищутся только в зарегистрированных слотах: слот, чей Register
	// упал, невидим, и его ссылка не удержала бы выход (R7).
	for _, m := range singboxorch.KnownSlots() {
		if _, err := orch.ActivePath(m.Slot); err != nil {
			return false, fmt.Errorf("slot %s: %w", m.Slot, err)
		}
	}
	snap, err := deviceproxy.ReadSnapshot(filepath.Join(dataDir, "deviceproxy.json"))
	if err != nil {
		return false, fmt.Errorf("device proxy: %w", err)
	}
	selected := map[string]bool{}
	for _, in := range snap.Instances {
		selected[in.SelectedOutbound] = true
	}
	refs := awgMigrationReferences(orch, settings, func(tag string) bool { return selected[tag] })
	return awgoutbounds.MigrateUnreferenced(orch.ConfigDir(), filepath.Join(dataDir, awgOutboundsMigratedMarker), refs, log)
}
