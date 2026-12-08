package main

import (
	"fmt"
	"path/filepath"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// awgOutboundsMigratedMarker — маркер одноразовой миграции 15-awg.json в
// ручные outbound'ы (2.22) в каталоге данных.
const awgOutboundsMigratedMarker = "awg-outbounds-manual.migrated"

// migrateAWGOutbounds — шаг загрузки до старта sing-box: из 15-awg.json уходят
// outbound'ы без ссылок (awgoutbounds.MigrateUnreferenced). Ссылки вне
// config.d — настройки маршрутизатора и загрузчика, выбранные выходы прокси
// для устройств; настройки не прочитаны — отказ, повтор на следующем старте.
func migrateAWGOutbounds(dataDir, configDir string, settings *storage.SettingsStore, log func(string)) (bool, error) {
	st, err := settings.Get()
	if err != nil {
		return false, fmt.Errorf("settings: %w", err)
	}
	extra := awgOutboundSettingsRefs(st)
	for _, in := range deviceproxy.NewStore(filepath.Join(dataDir, "deviceproxy.json")).Snapshot().Instances {
		extra = append(extra, in.SelectedOutbound)
	}
	return awgoutbounds.MigrateUnreferenced(configDir, filepath.Join(dataDir, awgOutboundsMigratedMarker), extra, log)
}
