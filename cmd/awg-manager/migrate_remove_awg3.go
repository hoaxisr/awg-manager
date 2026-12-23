package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// awg3SlotFile — слот импортированных AWG3-endpoint'ов, удалённых в 2.22.
const awg3SlotFile = "16-awg3.json"

// migrateRemoveAWG3 убирает следы AWG3-endpoint'ов sing-box (удалены в 2.22):
// ссылки на их теги в остальных слотах, на которых проверка конфига отказала
// бы в reload (правила маршрутизации с outbound, route.final, detour
// DNS-серверов и download_detour наборов правил), глобальный выход роутера в
// настройках, затем awg3.json и слот 16-awg3.json (с копиями в disabled/ и
// pending/). Источники тегов удаляются последними и только без сбоев: иначе
// повтор на следующем старте не узнал бы теги, а ссылки остались бы висеть.
// Висячих членов групп вычищает сам оркестратор перед reload
// (pruneDanglingSelectorRefsLocked). Слот эксперт-редактора не трогаем — он
// пользовательский. Идемпотентно.
func migrateRemoveAWG3(dataDir, configDir string, settings *storage.SettingsStore, log func(string)) (bool, error) {
	store := filepath.Join(dataDir, "awg3.json")
	slots := []string{
		filepath.Join(configDir, awg3SlotFile),
		filepath.Join(configDir, "disabled", awg3SlotFile),
		filepath.Join(configDir, "pending", awg3SlotFile),
	}
	tags := awg3Tags(store, slots)

	changed := false
	var failures []error
	if len(tags) > 0 {
		log("AWG3-endpoint'ы удалены: " + strings.Join(tags, ", "))
		for _, pat := range []string{"*.json", "disabled/*.json", "pending/*.json"} {
			matches, _ := filepath.Glob(filepath.Join(configDir, pat))
			for _, p := range matches {
				if filepath.Base(p) == "90-user.json" {
					// Конфиг пользователя не правим — только называем ссылки.
					if body, err := os.ReadFile(p); err == nil {
						for _, tag := range tags {
							if bytes.Contains(body, []byte(`"`+tag+`"`)) {
								log(fmt.Sprintf("%s ссылается на удалённый AWG3-endpoint %s — поправьте вручную", p, tag))
							}
						}
					}
					continue
				}
				if filepath.Base(p) == awg3SlotFile {
					continue
				}
				removed, err := dropTagRefsFile(p, tags)
				if err != nil {
					failures = append(failures, err)
					continue
				}
				for _, r := range removed {
					log(fmt.Sprintf("%s: убрана ссылка на AWG3 — %s", filepath.Base(p), r))
				}
				changed = changed || len(removed) > 0
			}
		}
		cur, err := settings.Get()
		if err != nil {
			failures = append(failures, err)
		} else if g := cur.SingboxRouter.GlobalOutbound; slices.Contains(tags, g) {
			if err := settings.Update(func(s *storage.Settings) error { s.SingboxRouter.GlobalOutbound = ""; return nil }); err != nil {
				failures = append(failures, err)
			} else {
				changed = true
				log("глобальный выход роутера был AWG3-endpoint'ом " + g + " — выключен")
			}
		}
	}
	if len(failures) > 0 {
		return changed, errors.Join(failures...)
	}
	for _, p := range append([]string{store}, slots...) {
		err := os.Remove(p)
		switch {
		case err == nil:
			changed = true
		case !os.IsNotExist(err):
			failures = append(failures, err)
		}
	}
	return changed, errors.Join(failures...)
}

// awg3Tags — теги из store и из самих слотов: store мог быть уже потерян.
func awg3Tags(store string, slots []string) []string {
	var tags []string
	if b, err := os.ReadFile(store); err == nil {
		var recs []struct {
			Tag string `json:"tag"`
		}
		_ = json.Unmarshal(b, &recs)
		for _, r := range recs {
			tags = append(tags, r.Tag)
		}
	}
	for _, p := range slots {
		b, err := os.ReadFile(p)
		if err != nil {
			continue
		}
		var slot struct {
			Endpoints []struct {
				Tag string `json:"tag"`
			} `json:"endpoints"`
		}
		_ = json.Unmarshal(b, &slot)
		for _, e := range slot.Endpoints {
			tags = append(tags, e.Tag)
		}
	}
	tags = slices.DeleteFunc(tags, func(s string) bool { return s == "" })
	slices.Sort(tags)
	return slices.Compact(tags)
}

// dropTagRefsFile правит слот через общий map — поля, которых нет в наших
// структурах, переживают перезапись. Возвращает описания убранного.
func dropTagRefsFile(path string, tags []string) ([]string, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("read %s: %w", path, err)
	}
	var root map[string]any
	if err := json.Unmarshal(data, &root); err != nil {
		return nil, fmt.Errorf("%s: parse: %w", path, err)
	}
	isTag := func(v any) bool { s, ok := v.(string); return ok && slices.Contains(tags, s) }
	var removed []string
	if route, ok := root["route"].(map[string]any); ok {
		if rules, ok := route["rules"].([]any); ok {
			kept := rules[:0:0]
			for _, r := range rules {
				if m, ok := r.(map[string]any); ok && isTag(m["outbound"]) {
					removed = append(removed, fmt.Sprintf("правило → %v", m["outbound"]))
					continue
				}
				kept = append(kept, r)
			}
			route["rules"] = kept
		}
		if isTag(route["final"]) {
			removed = append(removed, fmt.Sprintf("route.final %v → direct", route["final"]))
			route["final"] = "direct"
		}
		dropKey(route["rule_set"], "download_detour", isTag, "rule_set", &removed)
	}
	if dns, ok := root["dns"].(map[string]any); ok {
		dropKey(dns["servers"], "detour", isTag, "dns.servers", &removed)
	}
	if len(removed) == 0 {
		return nil, nil
	}
	out, err := json.MarshalIndent(root, "", "  ")
	if err != nil {
		return nil, fmt.Errorf("%s: marshal: %w", path, err)
	}
	if err := storage.AtomicWrite(path, out); err != nil {
		return nil, err
	}
	return removed, nil
}

// dropKey удаляет key у элементов списка list, если значение — удалённый тег.
func dropKey(list any, key string, isTag func(any) bool, where string, removed *[]string) {
	items, _ := list.([]any)
	for _, it := range items {
		m, ok := it.(map[string]any)
		if !ok || !isTag(m[key]) {
			continue
		}
		*removed = append(*removed, fmt.Sprintf("%s[%v].%s %v", where, m["tag"], key, m[key]))
		delete(m, key)
	}
}
