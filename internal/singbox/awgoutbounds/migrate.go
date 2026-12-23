package awgoutbounds

import (
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// SlotFilename — файл слота в config.d.
const SlotFilename = "15-awg.json"

// MigrateUnreferenced — одноразовый шаг загрузки 2.22: до неё 15-awg.json
// генерировался по туннелям, теперь его пишет пользователь. Из файла уходят
// outbound'ы, на теги которых никто не ссылается (referenced: слоты config.d
// кроме 15 и 12, настройки, прокси для устройств, снимок автолиста), вместе
// со своими dns-<tag>; outbound, на чей dns-<tag> ссылаются, остаётся (detour
// сервера). Остальное — как есть, тег тот же. Несколько оставшихся выходов на
// одном интерфейсе не сливаются (их использует кто-то) — предупреждение в
// журнал: правка любого из них потребует развести (один выход на интерфейс).
//
// legacy (nil — нет) получает теги outbound'ов 15-awg.json до поиска ссылок:
// шаг наследия чистит другие файлы (R1), и снятая там копия тега уже не
// удерживает выход здесь. Его отказ — отказ миграции.
//
// Одна атомарная запись одного файла и только при изменении. Маркер ставится
// после успеха: повторный старт файл не читает и не пишет — неиспользуемый
// outbound после 2.22 создан пользователем и не мусор. Ошибка — без записи и
// без маркера, повтор на следующем старте.
func MigrateUnreferenced(configDir, marker string, referenced func(tags []string) (map[string]bool, error), legacy func(awgTags []string) error, log AppLogger) (bool, error) {
	if _, err := os.Stat(marker); err == nil {
		return false, nil
	}
	path := filepath.Join(configDir, SlotFilename)
	raw, err := os.ReadFile(path)
	switch {
	case os.IsNotExist(err):
		if err := runLegacy(legacy, nil); err != nil {
			return false, err
		}
		return false, setMarker(marker)
	case err != nil:
		return false, fmt.Errorf("read %s: %w", SlotFilename, err)
	}
	f, err := parseFile(raw)
	if err != nil {
		return false, err
	}
	var awgTags, tags []string
	for _, o := range f.Outbounds {
		awgTags = append(awgTags, o.Tag)
		tags = append(tags, o.Tag, dnsTag(o.Tag))
	}
	if err := runLegacy(legacy, awgTags); err != nil {
		return false, err
	}
	refs, err := referenced(tags)
	if err != nil {
		return false, err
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
		log.Info("awg-outbounds-migration", "", "outbound'ы AWG без ссылок удалены вместе с их DNS-серверами: "+strings.Join(removed, ", "))
	}
	if len(f.Outbounds) > 0 {
		kept := make([]string, 0, len(f.Outbounds))
		for _, o := range f.Outbounds {
			kept = append(kept, o.Tag)
		}
		log.Info("awg-outbounds-migration", "", "outbound'ы AWG со ссылками перенесены в «Выходы через AWG» (теперь правятся там): "+strings.Join(kept, ", "))
	}
	warnSharedIfaces(f, log)
	return len(removed) > 0, setMarker(marker)
}

// warnSharedIfaces — интерфейсы, на которых осталось больше одного выхода.
func warnSharedIfaces(f fileShape, log AppLogger) {
	byIface := map[string][]string{}
	var order []string
	for _, o := range f.Outbounds {
		if len(byIface[o.BindInterface]) == 0 {
			order = append(order, o.BindInterface)
		}
		byIface[o.BindInterface] = append(byIface[o.BindInterface], o.Tag)
	}
	for _, iface := range order {
		if tags := byIface[iface]; len(tags) > 1 {
			log.Warn("awg-outbounds-migration", iface, fmt.Sprintf(
				"на интерфейсе %s несколько выходов AWG (%s): все используются и сохранены; правка любого из них потребует перенести остальные на другие интерфейсы или удалить",
				iface, strings.Join(tags, ", ")))
		}
	}
}

func runLegacy(legacy func([]string) error, awgTags []string) error {
	if legacy == nil {
		return nil
	}
	return legacy(awgTags)
}

func setMarker(path string) error {
	return storage.AtomicWrite(path, []byte("2.22\n"))
}
