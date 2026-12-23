package main

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// awgOutboundsMigratedMarker — маркер одноразовой миграции 15-awg.json в
// ручные outbound'ы (2.22) в каталоге данных.
const awgOutboundsMigratedMarker = "awg-outbounds-manual.migrated"

// migrateAWGOutbounds — шаг загрузки до старта sing-box: из копий 20/21 уходят
// direct-выходы прежних версий с тегом из 15-awg.json (R1), затем из
// 15-awg.json — outbound'ы без ссылок (awgoutbounds.MigrateUnreferenced).
// Выбранные выходы прокси для устройств — из deviceproxy.json напрямую (сервис
// прокси ещё не поднят); файл не прочитан или битый — отказ, повтор на
// следующем старте. awgIfaces — каталог интерфейсов AWG только для
// предупреждений о direct на них с другим тегом; nil или сбой — без них.
func migrateAWGOutbounds(dataDir string, orch *singboxorch.Orchestrator, settings *storage.SettingsStore, awgIfaces func(context.Context) ([]awgoutbounds.Interface, error), log awgoutbounds.AppLogger) (bool, error) {
	marker := filepath.Join(dataDir, awgOutboundsMigratedMarker)
	// Перенос уже прошёл — входы (слоты, deviceproxy.json) не нужны: их сбой
	// иначе ронял бы шаг загрузки на каждом старте (F999).
	if _, err := os.Stat(marker); err == nil {
		return false, nil
	}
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
	stripped := false
	legacy := func(awgTags []string) error {
		removed, kept, err := router.StripLegacyAWGDirects(orch.ConfigDir(), awgTags, awgIfaceMatcher(awgIfaces, log))
		if err != nil {
			return fmt.Errorf("legacy directs: %w", err)
		}
		if len(removed) > 0 {
			stripped = true
			log.Info("awg-outbounds-migration", "", "из 20/21 сняты direct-выходы прежних версий с тегом из 15-awg.json (ссылки на тег теперь ведут в 15): "+strings.Join(removed, ", "))
		}
		for _, k := range kept {
			log.Warn("awg-outbounds-migration", "", "direct-выход на интерфейс AWG-туннеля оставлен — может использоваться; правка невозможна, перенесите его в «Выходы через AWG»: "+k)
		}
		return nil
	}
	refs := awgMigrationReferences(orch, settings, func(tag string) bool { return selected[tag] })
	changed, err := awgoutbounds.MigrateUnreferenced(orch.ConfigDir(), marker, refs, legacy, log)
	return changed || stripped, err
}

// awgIfaceMatcher — членство в каталоге AWG для шага наследия; каталог не
// задан или не ответил ни один источник — nil (без предупреждений), сбой в
// журнал.
func awgIfaceMatcher(awgIfaces func(context.Context) ([]awgoutbounds.Interface, error), log awgoutbounds.AppLogger) func(string) bool {
	if awgIfaces == nil {
		return nil
	}
	list, err := awgIfaces(context.Background())
	if err != nil {
		log.Warn("awg-outbounds-migration", "", "каталог интерфейсов AWG недоступен, direct на них не проверены: "+err.Error())
	}
	if len(list) == 0 {
		return nil
	}
	set := make(map[string]bool, len(list))
	for _, i := range list {
		set[i.Name] = true
	}
	return func(n string) bool { return set[n] }
}
