package fircmigrate

import (
	"bytes"
	"encoding/json"
	"fmt"
	"regexp"
	"slices"
	"strings"

	"gopkg.in/yaml.v3"
)

// Группы прежнего рантайма, которых у mt-c нет (спека п. 7.2).
const (
	legacyGlobalGroupID  = "c100d002"
	legacyKeenDNSGroupID = "c100d001"
	legacyXHTTPServerID  = "vless_xhttp_server"
)

// allowedSchemes — протоколы, которые принимает загрузчик mt-c.
var allowedSchemes = []string{"vless", "hysteria2", "hy2", "tt"}

// Convert переводит конфигурацию прежнего рантайма в формат mt-c по таблицам
// п. 7.2 спеки. Правится дерево yaml.Node: порядок и незатронутые ключи
// сохраняются. В отчёт попадают имена и схемы, но не тела ссылок.
func Convert(in Legacy) (Converted, Report, error) {
	var out Converted
	r := Report{VlessServerToDirect: in.VlessRouterMode}

	tunnels, err := parseYAML("tunnels.yaml", in.Tunnels)
	if err != nil {
		return out, r, err
	}
	groups, err := parseYAML("groups.yaml", in.Groups)
	if err != nil {
		return out, r, err
	}
	conf, err := parseYAML("firc.conf", in.Conf)
	if err != nil {
		return out, r, err
	}
	var ext legacyExt
	if len(bytes.TrimSpace(in.Ext)) > 0 {
		if err := json.Unmarshal(in.Ext, &ext); err != nil {
			return out, r, fmt.Errorf("awgm-ext.json: %w", err)
		}
	}

	var droppedDevices []string
	if tunnels != nil {
		droppedDevices, out.TunnelCount = convertTunnels(tunnels, &r)
		if out.Tunnels, err = encodeYAML(tunnels); err != nil {
			return out, r, err
		}
	}
	if groups != nil {
		out.GroupCount = convertGroups(groups, droppedDevices, &r)
		if out.Groups, err = encodeYAML(groups); err != nil {
			return out, r, err
		}
	}
	if conf == nil {
		// Без firc.conf mt-c включит веб-интерфейс по умолчанию: файл пишется всегда.
		conf = &yaml.Node{Kind: yaml.DocumentNode, Content: []*yaml.Node{{Kind: yaml.MappingNode}}}
	}
	convertConf(conf, ext, in.ServerIface, &r)
	if out.Conf, err = encodeYAML(conf); err != nil {
		return out, r, err
	}
	return out, r, nil
}

type legacyExt struct {
	GlobalTarget string `json:"globalTarget"`
	ProxyGroups  []struct {
		ID   string `json:"id"`
		Name string `json:"name"`
	} `json:"proxyGroups"`
	GroupLinks    map[string]string   `json:"groupLinks"`
	ServerRouting legacyServerRouting `json:"serverRouting"`
}

type legacyServerRouting struct {
	EnabledServers   []string `json:"enabledServers"` // nil — ключа нет, [] — пустой список
	AWGServer        bool     `json:"awgServer"`
	WDTTServer       bool     `json:"wdttServer"`
	FreeTurnServer   bool     `json:"freeTurnServer"`
	VlessXHTTPServer bool     `json:"vlessXhttpServer"`
}

// parseYAML: nil или пустой файл — nil; корень обязан быть словарём.
func parseYAML(name string, b []byte) (*yaml.Node, error) {
	if len(bytes.TrimSpace(b)) == 0 {
		return nil, nil
	}
	var doc yaml.Node
	if err := yaml.Unmarshal(b, &doc); err != nil {
		return nil, fmt.Errorf("%s: %w", name, err)
	}
	if len(doc.Content) == 0 {
		return nil, nil
	}
	if doc.Content[0].Kind != yaml.MappingNode {
		return nil, fmt.Errorf("%s: корень не словарь", name)
	}
	return &doc, nil
}

func encodeYAML(doc *yaml.Node) ([]byte, error) {
	var buf bytes.Buffer
	enc := yaml.NewEncoder(&buf)
	enc.SetIndent(2)
	if err := enc.Encode(doc); err != nil {
		return nil, err
	}
	if err := enc.Close(); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

// convertTunnels возвращает устройства снятых туннелей и число оставшихся.
func convertTunnels(doc *yaml.Node, r *Report) (dropped []string, count int) {
	root := doc.Content[0]
	deleteKey(root, "configVersion")
	list := mapValue(root, "tunnels")
	if list == nil || list.Kind != yaml.SequenceNode {
		return nil, 0
	}
	// Элемент-не-словарь загрузчик mt-c отвергает вместе со всем файлом.
	kept := list.Content[:0:0]
	for _, t := range list.Content {
		if t.Kind != yaml.MappingNode {
			continue
		}
		name := tunnelName(t)
		if convertSources(t, name, r) == 0 {
			r.DroppedTunnels = append(r.DroppedTunnels, Dropped{Name: name, Why: "no supported sources"})
			dropped = append(dropped, scalar(mapValue(t, "device")))
			continue
		}
		if v := mapValue(t, "filterExclude"); v != nil {
			deleteKey(t, "filterExclude")
			if scalar(v) != "" {
				r.LostFilterExclude = append(r.LostFilterExclude, name)
			}
		}
		deleteKey(t, "endpointDns")
		if f := mapValue(t, "filter"); f != nil && !portableFilter(scalar(f)) {
			deleteKey(t, "filter")
			r.LostFilters = append(r.LostFilters, name)
		}
		kept = append(kept, t)
	}
	list.Content = kept

	ids := map[string]bool{}
	for _, t := range kept {
		ids[scalar(mapValue(t, "id"))] = true
	}
	for _, t := range kept {
		if id, ok := strings.CutPrefix(scalar(mapValue(t, "uplink")), "tunnel:"); ok && !ids[id] {
			deleteKey(t, "uplink")
			r.DroppedUplinks = append(r.DroppedUplinks, Dropped{Name: tunnelName(t), Why: id})
		}
	}
	return dropped, len(kept)
}

// tunnelName — имя туннеля в отчёте: description, иначе device, иначе id.
func tunnelName(t *yaml.Node) string {
	return firstNonEmpty(t, "description", "device", "id")
}

func firstNonEmpty(m *yaml.Node, keys ...string) string {
	for _, k := range keys {
		if v := scalar(mapValue(m, k)); v != "" {
			return v
		}
	}
	return ""
}

// convertSources снимает выключенные источники и ссылки чужих протоколов,
// возвращает число оставшихся.
func convertSources(t *yaml.Node, name string, r *Report) int {
	seq := mapValue(t, "sources")
	if seq == nil || seq.Kind != yaml.SequenceNode {
		return 0
	}
	kept := seq.Content[:0:0]
	for _, s := range seq.Content {
		if s.Kind != yaml.MappingNode {
			continue
		}
		// Включён только явный !!bool true: прочее без ключа у mt-c включилось бы.
		if en := mapValue(s, "enabled"); en != nil && !isTrue(en) {
			r.DroppedSources = append(r.DroppedSources, Dropped{Name: name, Why: "disabled"})
			continue
		}
		if l := mapValue(s, "link"); l != nil {
			link, scheme := normalizeLink(l.Value)
			if !slices.Contains(allowedSchemes, scheme) {
				r.DroppedSources = append(r.DroppedSources, Dropped{Name: name, Why: reportScheme(scheme)})
				continue
			}
			l.Value = link
		}
		for _, k := range []string{"kind", "name", "enabled"} {
			deleteKey(s, k)
		}
		if id := mapValue(s, "id"); id != nil && scalar(id) == "" {
			deleteKey(s, "id")
		}
		kept = append(kept, s)
	}
	seq.Content = kept
	return len(kept)
}

func isTrue(n *yaml.Node) bool {
	var on bool
	return n.Kind == yaml.ScalarNode && n.ShortTag() == "!!bool" && n.Decode(&on) == nil && on
}

// normalizeLink обрезает пробелы по краям и приводит схему к нижнему регистру.
func normalizeLink(raw string) (link, scheme string) {
	link = strings.TrimSpace(raw)
	s, rest, ok := strings.Cut(link, "://")
	if !ok {
		return link, ""
	}
	scheme = strings.ToLower(s)
	return scheme + "://" + rest, scheme
}

var schemeSyntax = regexp.MustCompile(`^[a-z][a-z0-9+.-]{0,31}$`)

// reportScheme — схема для отчёта; всё, что на схему не похоже (ссылка без
// "://"), может нести секрет и в отчёт не идёт.
func reportScheme(scheme string) string {
	if schemeSyntax.MatchString(scheme) {
		return scheme
	}
	return "unknown"
}

// portableFilter — выражение, которое примет regcomp(REG_EXTENDED) у mt-c.
// CompilePOSIX шире glibc в двух местах: повтор без операнда (`^*`, `(+`) и
// `{`, не образующая границу (`a{1`); их отсекает сканер ниже.
func portableFilter(f string) bool {
	if _, err := regexp.CompilePOSIX(f); err != nil {
		return false
	}
	atomBefore := false // перед текущей позицией стоит то, к чему применим повтор
	for i := 0; i < len(f); i++ {
		switch c := f[i]; c {
		case '\\':
			i++
			atomBefore = true
		case '[':
			i = bracketEnd(f, i)
			atomBefore = true
		case '(', '|', '^':
			atomBefore = false
		case '*', '+', '?':
			if !atomBefore {
				return false
			}
		case '{':
			if !atomBefore {
				return false
			}
			n := boundLen(f[i:])
			if n == 0 {
				return false
			}
			i += n - 1
		default:
			atomBefore = true
		}
	}
	return true
}

// bracketEnd — индекс `]`, закрывающей выражение в скобках, начатое в i.
// Выражение уже прошло CompilePOSIX, значит закрыто.
func bracketEnd(f string, i int) int {
	j := i + 1
	if j < len(f) && f[j] == '^' {
		j++
	}
	if j < len(f) && f[j] == ']' {
		j++
	}
	for ; j < len(f); j++ {
		if f[j] == '[' && j+1 < len(f) && strings.ContainsRune(":.=", rune(f[j+1])) {
			end := strings.Index(f[j+2:], string(f[j+1])+"]")
			if end >= 0 {
				j += 2 + end + 1
				continue
			}
		}
		if f[j] == ']' {
			return j
		}
	}
	return len(f) - 1
}

var boundSyntax = regexp.MustCompile(`^\{[0-9]+(,[0-9]*)?\}`)

// boundLen — длина `{n}`, `{n,}` или `{n,m}` в начале s, 0 — не граница.
func boundLen(s string) int {
	return len(boundSyntax.FindString(s))
}

// convertGroups возвращает число оставшихся групп.
func convertGroups(doc *yaml.Node, droppedDevices []string, r *Report) int {
	list := mapValue(doc.Content[0], "groups")
	if list == nil || list.Kind != yaml.SequenceNode {
		return 0
	}
	kept := list.Content[:0:0]
	for _, g := range list.Content {
		if g.Kind != yaml.MappingNode {
			continue // load_group mt-c отвергает не-словарь вместе с файлом
		}
		name := firstNonEmpty(g, "name", "id")
		switch scalar(mapValue(g, "id")) {
		case legacyGlobalGroupID:
			r.DroppedGroups = append(r.DroppedGroups, Dropped{Name: name, Why: "global"})
			continue
		case legacyKeenDNSGroupID:
			continue
		}
		if mapValue(g, "check") != nil {
			deleteKey(g, "check")
			r.LostGroupChecks = append(r.LostGroupChecks, name)
		}
		convertGroupList(g, name, r)
		var hit []string
		for _, dev := range groupInterfaces(g) {
			if slices.Contains(droppedDevices, dev) && !slices.Contains(hit, dev) {
				hit = append(hit, dev)
				r.GroupsUsingDroppedTunnels = append(r.GroupsUsingDroppedTunnels, Dropped{Name: name, Why: dev})
			}
		}
		kept = append(kept, g)
	}
	list.Content = kept
	return len(kept)
}

// convertGroupList переводит `list` прежнего рантайма в `lists` mt-c.
func convertGroupList(g *yaml.Node, name string, r *Report) {
	idx := keyIndex(g, "list")
	if idx < 0 {
		return
	}
	l := g.Content[idx+1]
	switch {
	case mapValue(g, "lists") != nil:
		deleteKey(g, "list")
		r.DroppedLists = append(r.DroppedLists, Dropped{Name: name, Why: "lists"})
		return
	case l.Kind != yaml.MappingNode || scalar(mapValue(l, "url")) == "":
		deleteKey(g, "list")
		r.DroppedLists = append(r.DroppedLists, Dropped{Name: name, Why: "no url"})
		return
	}
	deleteKey(l, "id") // id выдаст демон
	if i := keyIndex(l, "lastUpdate"); i >= 0 {
		if mapValue(l, "last_update") != nil {
			deleteKey(l, "lastUpdate")
		} else {
			l.Content[i].Value = "last_update"
		}
	}
	g.Content[idx].Value = "lists"
	g.Content[idx+1] = &yaml.Node{Kind: yaml.SequenceNode, Tag: "!!seq", Content: []*yaml.Node{l}}
	r.ListsConverted++
}

func groupInterfaces(g *yaml.Node) []string {
	v := mapValue(g, "interface")
	if v == nil {
		return nil
	}
	if v.Kind == yaml.ScalarNode {
		return []string{v.Value}
	}
	var out []string
	for _, n := range v.Content {
		out = append(out, scalar(n))
	}
	return out
}

func convertConf(doc *yaml.Node, ext legacyExt, serverIface func(string) ([]string, bool), r *Report) {
	app := ensureMap(doc.Content[0], "app")
	web := ensureMap(app, "httpWeb")
	setScalar(web, "enabled", "!!bool", "false")

	link := mapValue(app, "link")
	if link == nil || link.Kind != yaml.SequenceNode {
		// Без ключа mt-c берёт [br0]; явный список обязан его сохранить.
		link = &yaml.Node{Kind: yaml.SequenceNode, Tag: "!!seq", Content: []*yaml.Node{plainStr("br0")}}
		setValue(app, "link", link)
	}
	have := map[string]bool{}
	for _, n := range link.Content {
		have[scalar(n)] = true
	}

	for _, id := range enabledServers(ext.ServerRouting) {
		if id == legacyXHTTPServerID {
			r.LostRouterTraffic = true
			continue
		}
		var ifaces []string
		ok := false
		if serverIface != nil {
			ifaces, ok = serverIface(id)
		}
		ifaces = slices.DeleteFunc(slices.Clone(ifaces), func(s string) bool { return s == "" })
		if !ok || len(ifaces) == 0 {
			r.ServersNotFound = append(r.ServersNotFound, id)
			continue
		}
		for _, iface := range ifaces {
			if !have[iface] {
				have[iface] = true
				link.Content = append(link.Content, plainStr(iface))
				r.LinkAdded = append(r.LinkAdded, iface)
			}
		}
	}

	r.LostGlobal = strings.TrimSpace(ext.GlobalTarget) != ""
	pgName := map[string]string{}
	for _, pg := range ext.ProxyGroups {
		n := pg.Name
		if n == "" {
			n = pg.ID
		}
		pgName[pg.ID] = n
		if !slices.Contains(r.LostProxyGroups, n) {
			r.LostProxyGroups = append(r.LostProxyGroups, n)
		}
	}
	linked := make([]string, 0, len(ext.GroupLinks))
	for _, pgID := range ext.GroupLinks {
		linked = append(linked, pgID)
	}
	slices.Sort(linked)
	for _, pgID := range linked {
		n := pgName[pgID]
		if n == "" {
			n = pgID
		}
		if n != "" && !slices.Contains(r.LostProxyGroups, n) {
			r.LostProxyGroups = append(r.LostProxyGroups, n)
		}
	}
}

// enabledServers — включённые серверы так, как их видел прежний рантайм после
// normalizeServerRouting (internal/firc/ext.go): есть список, хоть пустой, —
// считается только он; нет списка — флаги.
func enabledServers(sr legacyServerRouting) []string {
	var ids []string
	add := func(id string) {
		if id = strings.TrimSpace(id); id != "" && !slices.Contains(ids, id) {
			ids = append(ids, id)
		}
	}
	if sr.EnabledServers != nil {
		for _, id := range sr.EnabledServers {
			add(id)
		}
		return ids
	}
	for _, f := range []struct {
		on bool
		id string
	}{
		{sr.AWGServer, "awg_server"}, {sr.WDTTServer, "wdtt_server"},
		{sr.FreeTurnServer, "freeturn_server"}, {sr.VlessXHTTPServer, legacyXHTTPServerID},
	} {
		if f.on {
			add(f.id)
		}
	}
	return ids
}

func keyIndex(m *yaml.Node, key string) int {
	for i := 0; i+1 < len(m.Content); i += 2 {
		if m.Content[i].Value == key {
			return i
		}
	}
	return -1
}

func deleteKey(m *yaml.Node, key string) {
	if i := keyIndex(m, key); i >= 0 {
		m.Content = append(m.Content[:i:i], m.Content[i+2:]...)
	}
}

func setValue(m *yaml.Node, key string, v *yaml.Node) {
	if i := keyIndex(m, key); i >= 0 {
		m.Content[i+1] = v
		return
	}
	m.Content = append(m.Content, plainStr(key), v)
}

func setScalar(m *yaml.Node, key, tag, value string) {
	if v := mapValue(m, key); v != nil && v.Kind == yaml.ScalarNode {
		v.Tag, v.Value, v.Style = tag, value, 0
		return
	}
	setValue(m, key, &yaml.Node{Kind: yaml.ScalarNode, Tag: tag, Value: value})
}

func ensureMap(m *yaml.Node, key string) *yaml.Node {
	if v := mapValue(m, key); v != nil && v.Kind == yaml.MappingNode {
		return v
	}
	v := &yaml.Node{Kind: yaml.MappingNode, Tag: "!!map"}
	setValue(m, key, v)
	return v
}

func plainStr(s string) *yaml.Node {
	return &yaml.Node{Kind: yaml.ScalarNode, Tag: "!!str", Value: s}
}
