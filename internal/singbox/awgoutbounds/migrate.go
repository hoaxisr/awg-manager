package awgoutbounds

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// SlotFilename — файл слота в config.d.
const SlotFilename = "15-awg.json"

// deviceProxySlot — селектор прокси для устройств перечисляет ВСЕ теги
// 15-awg.json; ссылка прокси — только выбранный выход (настройка инстанса),
// её вызывающий кладёт в extra.
const deviceProxySlot = "12-deviceproxy.json"

// refKeys — ключи, значение которых (строка или массив строк) — тег outbound'а
// или DNS-сервера: правила (outbound/server), route.final, dns.final, члены и
// default групп, detour'ы, download_detour, domain_resolver (строка или
// объект с server). Значения прочих ключей (домены, адреса) ссылкой не
// считаются, хоть и совпадают с тегом.
var refKeys = map[string]bool{
	"outbound": true, "outbounds": true, "final": true, "default": true,
	"detour": true, "download_detour": true, "server": true,
	"domain_resolver": true, "default_domain_resolver": true,
}

// FindReferences — какие из tags упомянуты ссылкой в слотах config.d: активных,
// disabled/ и pending/ (черновики включатся позже со своей ссылкой), кроме
// самого 15-awg.json и слота прокси для устройств. Невалидный JSON (черновик
// сохраняется без проверки) ищется консервативно — тег в кавычках. Ошибка —
// когда каталог или файл не прочитан: вызывающий отказывает.
func FindReferences(configDir string, tags []string) (map[string]bool, error) {
	found := map[string]bool{}
	want := map[string]bool{}
	for _, t := range tags {
		want[t] = true
	}
	if len(want) == 0 {
		return found, nil
	}
	for _, sub := range []string{"", "disabled", "pending"} {
		dir := filepath.Join(configDir, sub)
		entries, err := os.ReadDir(dir)
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			return nil, fmt.Errorf("read %s: %w", dir, err)
		}
		for _, e := range entries {
			name := e.Name()
			if e.IsDir() || !strings.HasSuffix(name, ".json") || name == SlotFilename || name == deviceProxySlot {
				continue
			}
			data, err := os.ReadFile(filepath.Join(dir, name))
			if err != nil {
				return nil, fmt.Errorf("read %s: %w", filepath.Join(sub, name), err)
			}
			var doc any
			if json.Unmarshal(data, &doc) != nil {
				for t := range want {
					if bytes.Contains(data, []byte(strconv.Quote(t))) {
						found[t] = true
					}
				}
				continue
			}
			collectRefs(doc, "", want, found)
		}
	}
	return found, nil
}

func collectRefs(v any, key string, want, found map[string]bool) {
	switch x := v.(type) {
	case string:
		if refKeys[key] && want[x] {
			found[x] = true
		}
	case []any:
		for _, it := range x {
			collectRefs(it, key, want, found)
		}
	case map[string]any:
		for k, it := range x {
			// domain_resolver: {"server": "<tag>"} — server уже в refKeys.
			collectRefs(it, k, want, found)
		}
	}
}

// MigrateUnreferenced — одноразовый шаг загрузки 2.22: до неё 15-awg.json
// генерировался по туннелям, теперь его пишет пользователь. Из файла уходят
// outbound'ы, на теги которых никто не ссылается (FindReferences + extra:
// настройки маршрутизатора, загрузчика, выбранные выходы прокси для
// устройств), вместе со своими dns-<tag>; outbound, на чей dns-<tag>
// ссылаются, остаётся (detour сервера). Остальное — как есть, тег тот же.
//
// Одна атомарная запись одного файла и только при изменении. Маркер ставится
// после успеха: повторный старт файл не читает и не пишет — неиспользуемый
// outbound после 2.22 создан пользователем и не мусор. Ошибка — без записи и
// без маркера, повтор на следующем старте.
func MigrateUnreferenced(configDir, marker string, extra []string, log func(string)) (bool, error) {
	if _, err := os.Stat(marker); err == nil {
		return false, nil
	}
	path := filepath.Join(configDir, SlotFilename)
	raw, err := os.ReadFile(path)
	switch {
	case os.IsNotExist(err):
		return false, setMarker(marker)
	case err != nil:
		return false, fmt.Errorf("read %s: %w", SlotFilename, err)
	}
	f, err := parseFile(raw)
	if err != nil {
		return false, err
	}
	var tags []string
	for _, o := range f.Outbounds {
		tags = append(tags, o.Tag, dnsTag(o.Tag))
	}
	refs, err := FindReferences(configDir, tags)
	if err != nil {
		return false, err
	}
	for _, t := range extra {
		refs[t] = true
	}
	var removed []string
	for _, o := range slices.Clone(f.Outbounds) {
		if refs[o.Tag] || (f.ownServerIndex(o.Tag) >= 0 && refs[dnsTag(o.Tag)]) {
			continue
		}
		_ = f.remove(o.Tag)
		removed = append(removed, o.Tag)
	}
	if len(removed) > 0 {
		out, err := f.marshal()
		if err != nil {
			return false, err
		}
		if err := storage.AtomicWrite(path, out); err != nil {
			return false, fmt.Errorf("write %s: %w", SlotFilename, err)
		}
		log("outbound'ы AWG без ссылок удалены вместе с их DNS-серверами: " + strings.Join(removed, ", "))
	}
	return len(removed) > 0, setMarker(marker)
}

func setMarker(path string) error {
	return storage.AtomicWrite(path, []byte("2.22\n"))
}
