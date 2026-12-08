package router

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// routerSlotCopies — все копии слотов маршрутизатора и fakeip в config.d.
var routerSlotCopies = []string{
	"20-router.json", "disabled/20-router.json", "pending/20-router.json",
	"21-fakeip.json", "disabled/21-fakeip.json", "pending/21-fakeip.json",
}

// StripLegacyAWGDirects — одноразовый шаг миграции 2.22 (R1): версии до 2.22
// писали AWG-direct в 20/21, а вырезание при Enable убрано, поэтому копии в
// disabled/ и pending/ при включении дали бы дубль тега с 15-awg.json. Из
// всех копий 20/21 снимаются direct-выходы с тегом из awgTags (теги
// 15-awg.json): ссылки слота на тот же тег разрешатся в 15. Direct на
// интерфейс каталога AWG (isAWGIface, nil — не проверять) с другим тегом
// остаётся — его могут использовать — и попадает в kept для предупреждения.
//
// Сначала разбираются все копии: битая — ошибка без записи в какую-либо
// (повтор на следующем старте). Пишутся только изменённые копии; поля, не
// известные нашим структурам, переживают перезапись (общий map).
// removed/kept — «копия: тег» и «копия: тег (интерфейс)».
func StripLegacyAWGDirects(configDir string, awgTags []string, isAWGIface func(string) bool) (removed, kept []string, err error) {
	type change struct {
		path string
		data []byte
	}
	var writes []change
	for _, rel := range routerSlotCopies {
		path := filepath.Join(configDir, rel)
		data, err := os.ReadFile(path)
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			return nil, nil, fmt.Errorf("read %s: %w", rel, err)
		}
		var root map[string]any
		if err := json.Unmarshal(data, &root); err != nil {
			return nil, nil, fmt.Errorf("parse %s: %w", rel, err)
		}
		outbounds, _ := root["outbounds"].([]any)
		var next []any
		changed := false
		for _, entry := range outbounds {
			obj, _ := entry.(map[string]any)
			tag, _ := obj["tag"].(string)
			bind, _ := obj["bind_interface"].(string)
			if obj["type"] == "direct" {
				if slices.Contains(awgTags, tag) {
					removed = append(removed, rel+": "+tag)
					changed = true
					continue
				}
				if bind != "" && isAWGIface != nil && isAWGIface(bind) {
					kept = append(kept, fmt.Sprintf("%s: %s (%s)", rel, tag, bind))
				}
			}
			next = append(next, entry)
		}
		if !changed {
			continue
		}
		if next == nil {
			next = []any{}
		}
		root["outbounds"] = next
		out, err := json.MarshalIndent(root, "", "  ")
		if err != nil {
			return nil, nil, fmt.Errorf("marshal %s: %w", rel, err)
		}
		writes = append(writes, change{path, out})
	}
	for _, w := range writes {
		if err := storage.AtomicWrite(w.path, w.data); err != nil {
			return removed, kept, err
		}
	}
	return removed, kept, nil
}
