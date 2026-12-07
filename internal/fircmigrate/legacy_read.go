package fircmigrate

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"

	"gopkg.in/yaml.v3"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Файлы прежнего рантайма, которые читают разовые переезды панели (KeenDNS,
// снятие Multi-WAN) без internal/firc.
const (
	LegacyExtPath         = "/opt/etc/firc/awgm-ext.json"
	LegacyTunnelsPath     = "/opt/etc/firc/tunnels.yaml"
	LegacyWANInboundsPath = "/opt/etc/firc/.awgm-uplink-inbounds.json"
)

const (
	legacyKeenDNSKey  = "keenDnsCloud"
	legacyDNSOnly     = "dns"
	legacyTunnelsPerm = 0o600
)

// ReadLegacyKeenDNS читает прежнюю настройку KeenDNS из awgm-ext.json. ifaces —
// действующая цепочка: интерфейсы прокси-группы proxyGroupID, если она есть,
// иначе свои; без пустых, повторов и "dns". Нет файла — переносить нечего.
func ReadLegacyKeenDNS(extPath string) (enabled bool, proxyGroupID string, ifaces []string, err error) {
	raw, err := os.ReadFile(extPath)
	if errors.Is(err, os.ErrNotExist) {
		return false, "", nil, nil
	}
	if err != nil {
		return false, "", nil, err
	}
	var ext struct {
		ProxyGroups []struct {
			ID         string   `json:"id"`
			Interfaces []string `json:"interfaces"`
		} `json:"proxyGroups"`
		KeenDNS *struct {
			Enabled      bool     `json:"enabled"`
			ProxyGroupID string   `json:"proxyGroupId"`
			Interfaces   []string `json:"interfaces"`
		} `json:"keenDnsCloud"`
	}
	if err := json.Unmarshal(raw, &ext); err != nil {
		return false, "", nil, err
	}
	k := ext.KeenDNS
	if k == nil {
		return false, "", nil, nil
	}
	chain := k.Interfaces
	if k.ProxyGroupID != "" {
		// Как у прежнего рантайма: id группы сравнивается обрезанным, побеждает последняя.
		for _, pg := range ext.ProxyGroups {
			if strings.TrimSpace(pg.ID) == k.ProxyGroupID {
				chain = pg.Interfaces
			}
		}
	}
	for _, i := range chain {
		if i = strings.TrimSpace(i); i != "" && i != legacyDNSOnly && !slices.Contains(ifaces, i) {
			ifaces = append(ifaces, i)
		}
	}
	return k.Enabled, k.ProxyGroupID, ifaces, nil
}

// ClearLegacyKeenDNS убирает из awgm-ext.json только ключ keenDnsCloud; остальные
// ключи переносятся байт в байт (порядок ключей JSON не сохраняется). Нет файла
// или ключа — файл не трогается.
func ClearLegacyKeenDNS(extPath string) error {
	raw, err := os.ReadFile(extPath)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	var doc map[string]json.RawMessage
	if err := json.Unmarshal(raw, &doc); err != nil {
		return err
	}
	if _, ok := doc[legacyKeenDNSKey]; !ok {
		return nil
	}
	delete(doc, legacyKeenDNSKey)
	out, err := json.MarshalIndent(doc, "", "  ")
	if err != nil {
		return err
	}
	st, err := os.Stat(extPath)
	if err != nil {
		return err
	}
	return storage.AtomicWritePerm(extPath, out, st.Mode().Perm())
}

// ReleaseLegacyWAN убирает из tunnels.yaml прежнего рантайма служебные входы,
// оставленные удалённым Multi-WAN у туннелей refs, затем удаляет файл записей
// портов. Выход туннеля (uplink) и endpointDns остаются. Правится дерево
// yaml.Node: незатронутые ключи, порядок и комментарии сохраняются. Демон не
// перечитывает файл: запущенный прежний рантайм держит входы до перезапуска.
func ReleaseLegacyWAN(tunnelsPath, inboundsPath string, refs []string) error {
	records := map[string]uint16{}
	if raw, err := os.ReadFile(inboundsPath); err == nil {
		_ = json.Unmarshal(raw, &records) // битые записи: опознавать нечем
	}
	if len(refs) > 0 {
		if err := releaseLegacyWANFile(tunnelsPath, refs, records); err != nil {
			return err
		}
	}
	if err := os.Remove(inboundsPath); err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	return nil
}

func releaseLegacyWANFile(path string, refs []string, records map[string]uint16) error {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if strings.TrimSpace(string(raw)) == "" {
		return nil
	}
	var root yaml.Node
	if err := yaml.Unmarshal(raw, &root); err != nil {
		return err
	}
	if len(root.Content) == 0 {
		return nil
	}
	list := root.Content[0]
	if list.Kind == yaml.MappingNode {
		list = mapValue(list, "tunnels")
	}
	if list == nil || list.Kind != yaml.SequenceNode {
		return nil
	}
	changed := false
	for _, t := range list.Content {
		if t.Kind != yaml.MappingNode {
			continue
		}
		id := scalar(mapValue(t, "id"))
		if !slices.Contains(refs, id) || records[id] == 0 {
			continue
		}
		if dropLegacyWANInbounds(t, records[id]) {
			changed = true
		}
	}
	if !changed {
		return nil
	}
	out, err := yaml.Marshal(&root)
	if err != nil {
		return err
	}
	return storage.AtomicWritePerm(path, out, legacyTunnelsPerm)
}

// dropLegacyWANInbounds снимает входы с записанным портом; опустевший список
// уходит вместе с ключом, как omitempty у прежнего рантайма.
func dropLegacyWANInbounds(tunnel *yaml.Node, recorded uint16) bool {
	for i := 0; i+1 < len(tunnel.Content); i += 2 {
		if tunnel.Content[i].Value != "inbounds" || tunnel.Content[i+1].Kind != yaml.SequenceNode {
			continue
		}
		seq := tunnel.Content[i+1]
		kept := seq.Content[:0:0]
		for _, in := range seq.Content {
			if !legacyWANInbound(in, recorded) {
				kept = append(kept, in)
			}
		}
		if len(kept) == len(seq.Content) {
			return false
		}
		if len(kept) == 0 {
			tunnel.Content = append(tunnel.Content[:i:i], tunnel.Content[i+2:]...)
		} else {
			seq.Content = kept
		}
		return true
	}
	return false
}

// legacyWANInbound опознаёт служебный вход Multi-WAN только по записанному порту:
// вход пула на lo без записи может быть пользовательским. Прежние версии
// переносили служебный вход с lo на br0 — порт тот же.
func legacyWANInbound(in *yaml.Node, recorded uint16) bool {
	if in.Kind != yaml.MappingNode {
		return false
	}
	port, err := strconv.ParseUint(scalar(mapValue(in, "port")), 10, 16)
	if err != nil || uint16(port) != recorded {
		return false
	}
	listen := scalar(mapValue(in, "listen"))
	return scalar(mapValue(in, "node")) == "*" && scalar(mapValue(in, "user")) == "" &&
		scalar(mapValue(in, "password")) == "" &&
		(listen == "lo" || listen == "127.0.0.1" || listen == "br0")
}

func mapValue(m *yaml.Node, key string) *yaml.Node {
	for i := 0; i+1 < len(m.Content); i += 2 {
		if m.Content[i].Value == key {
			return m.Content[i+1]
		}
	}
	return nil
}

func scalar(n *yaml.Node) string {
	if n == nil || n.Kind != yaml.ScalarNode {
		return ""
	}
	return n.Value
}

// LegacyFormat — в dir конфигурация прежнего рантайма: awgm-ext.json или
// верхний ключ configVersion в tunnels.yaml (строгий загрузчик mt-c такой файл
// отвергает целиком). Нечитаемый tunnels.yaml — ошибка: ставить пакет поверх
// файла, формат которого не определён, нельзя.
func LegacyFormat(dir string) (bool, error) {
	if _, err := os.Lstat(filepath.Join(dir, "awgm-ext.json")); err == nil {
		return true, nil
	} else if !errors.Is(err, os.ErrNotExist) {
		return false, err
	}
	path := filepath.Join(dir, "tunnels.yaml")
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	var top map[string]yaml.Node
	if err := yaml.Unmarshal(raw, &top); err != nil {
		// Выхода из интерфейса нет: текст говорит, что сделать руками.
		return false, fmt.Errorf("файл %s не читается (%w): исправьте или удалите его и повторите установку", path, err)
	}
	_, ok := top["configVersion"]
	return ok, nil
}
