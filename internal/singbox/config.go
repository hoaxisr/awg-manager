// internal/singbox/config.go
package singbox

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

const (
	firstPort        = 1080
	proxyIfacePrefix = "Proxy"
)

// Config is an in-memory mutable representation of config.json.
// We use map[string]any because sing-box config has many optional fields
// and we only manipulate inbounds/outbounds/route.rules.
type Config struct {
	raw map[string]any
}

// NewConfig returns the empty slot-shape skeleton for 10-tunnels.json:
// inbounds + outbounds + route only. log/dns/experimental are intentionally
// omitted — those keys belong to 00-base.json (owned by ensureBaseConfig).
// Emitting them here used to pollute 10-tunnels.json on first tunnel-add
// with dns-bootstrap/dns-doh tags that 00-base owns, tripping the
// orchestrator's cross-slot duplicate-tag validator.
func NewConfig() *Config {
	return &Config{
		raw: map[string]any{
			"inbounds":  []any{},
			"outbounds": []any{},
			"route": map[string]any{
				"rules": []any{},
			},
		},
	}
}

// LoadConfig reads a config.json file from disk.
func LoadConfig(path string) (*Config, error) {
	b, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	var m map[string]any
	if err := json.Unmarshal(b, &m); err != nil {
		return nil, fmt.Errorf("parse config.json: %w", err)
	}
	return &Config{raw: m}, nil
}

// MarshalJSON exposes the in-memory config as the same JSON shape Save
// would write. Lets callers (orchestrator slot builders, migrations,
// tests) obtain bytes without going through disk.
func (c *Config) MarshalJSON() ([]byte, error) {
	return json.Marshal(c.raw)
}

// UnmarshalJSON parses a sing-box config document into c. Mirrors
// LoadConfig but for callers that already hold the bytes.
func (c *Config) UnmarshalJSON(data []byte) error {
	var m map[string]any
	if err := json.Unmarshal(data, &m); err != nil {
		return err
	}
	c.raw = m
	return nil
}

// Save atomically writes config.json to disk (tmp file + rename).
func (c *Config) Save(path string) error {
	c.ensureNaiveUDPOverTCPOutbounds()
	c.ensureHysteria2ChromeParrotOutbounds()
	b, err := json.MarshalIndent(c.raw, "", "  ")
	if err != nil {
		return err
	}
	return storage.AtomicWrite(path, b)
}

func (c *Config) inbounds() []any {
	v, _ := c.raw["inbounds"].([]any)
	return v
}

func (c *Config) outbounds() []any {
	v, _ := c.raw["outbounds"].([]any)
	return v
}

func (c *Config) routeRules() []any {
	route, _ := c.raw["route"].(map[string]any)
	rules, _ := route["rules"].([]any)
	return rules
}

func (c *Config) dnsServers() []any {
	dns, _ := c.raw["dns"].(map[string]any)
	v, _ := dns["servers"].([]any)
	return v
}

// setDNSServers пишет dns.servers; пустой список вместе с опустевшим блоком
// dns убирается — слот без своих серверов не несёт ключ dns вовсе.
func (c *Config) setDNSServers(v []any) {
	dns, _ := c.raw["dns"].(map[string]any)
	if len(v) == 0 {
		if dns != nil {
			delete(dns, "servers")
			if len(dns) == 0 {
				delete(c.raw, "dns")
			}
		}
		return
	}
	if dns == nil {
		dns = map[string]any{}
		c.raw["dns"] = dns
	}
	dns["servers"] = v
}

func (c *Config) upsertDNSServer(tag string, server map[string]any) {
	servers := c.dnsServers()
	for i, v := range servers {
		if m, ok := v.(map[string]any); ok && m["tag"] == tag {
			servers[i] = server
			c.setDNSServers(servers)
			return
		}
	}
	c.setDNSServers(append(servers, server))
}

func (c *Config) removeDNSServers(drop func(tag string) bool) {
	servers := c.dnsServers()
	out := make([]any, 0, len(servers))
	for _, v := range servers {
		if m, ok := v.(map[string]any); ok {
			if tag, _ := m["tag"].(string); drop(tag) {
				continue
			}
		}
		out = append(out, v)
	}
	c.setDNSServers(out)
}

func (c *Config) setInbounds(v []any)  { c.raw["inbounds"] = v }
func (c *Config) setOutbounds(v []any) { c.raw["outbounds"] = v }
func (c *Config) setRouteRules(v []any) {
	route, _ := c.raw["route"].(map[string]any)
	if route == nil {
		route = map[string]any{"final": "direct"}
		c.raw["route"] = route
	}
	route["rules"] = v
}

// userOutbounds returns outbounds excluding system ones (direct, block, dns,
// selector) and device-proxy AWG infrastructure outbounds.
// Device-proxy AWG outbounds have type=direct with bind_interface set; they
// are already excluded by the t=="direct" clause below. A tag-prefix filter
// (awg-*) is deliberately not used: it would silently drop any legitimate
// user tunnel whose tag happens to start with "awg-", which is a legal name
// with no validation guard.
func (c *Config) userOutbounds() []map[string]any {
	var out []map[string]any
	for _, v := range c.outbounds() {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		t, _ := ob["type"].(string)
		if t == "direct" || t == "block" || t == "dns" || t == "selector" {
			continue
		}
		out = append(out, ob)
	}
	return out
}

// Tunnels derives the UI-facing list from current config state.
func (c *Config) Tunnels() []TunnelInfo {
	userObs := c.userOutbounds()
	// Build maps tag→inbound, tag→port
	tagToPort := map[string]int{}
	for _, v := range c.inbounds() {
		ib, ok := v.(map[string]any)
		if !ok {
			continue
		}
		tag, _ := ib["tag"].(string)
		port, _ := toInt(ib["listen_port"])
		if tag != "" && port > 0 {
			// inbound tag is "<outboundTag>-in" — strip suffix
			if len(tag) > 3 && tag[len(tag)-3:] == "-in" {
				tagToPort[tag[:len(tag)-3]] = port
			}
		}
	}
	// Build list in outbound order (deterministic)
	out := make([]TunnelInfo, 0, len(userObs))
	for _, ob := range userObs {
		tag, _ := ob["tag"].(string)
		listenPort := tagToPort[tag]
		proxyIface := ""
		kernelIface := ""
		if listenPort >= firstPort {
			slot := listenPort - firstPort
			proxyIface = fmt.Sprintf("%s%d", proxyIfacePrefix, slot)
			kernelIface = fmt.Sprintf("t2s%d", slot)
		}
		info := TunnelInfo{
			Tag:             tag,
			Protocol:        strOr(ob["type"], ""),
			Server:          strOr(ob["server"], ""),
			Port:            mustInt(ob["server_port"]),
			ListenPort:      listenPort,
			ProxyInterface:  proxyIface,
			KernelInterface: kernelIface,
			Security:        detectSecurity(ob),
			Transport:       detectTransport(ob),
			SNI:             detectSNI(ob),
			Fingerprint:     detectFingerprint(ob),
			Username:        strOr(ob["username"], ""),
			BindInterface:   strOr(ob["bind_interface"], ""),
			Detour:          strOr(ob["detour"], ""),
		}
		out = append(out, info)
	}
	return out
}

// AddTunnelWithListenPort inserts inbound + outbound + route rule for a new
// tunnel and lets the caller pin the listen_port. Returns error if the tag
// already exists. Pass 0 to pick the listen_port internally via allocPort;
// a non-zero listenPort is rejected if already taken in this config.
func (c *Config) AddTunnelWithListenPort(tag, protocol, server string, port, listenPort int, outbound json.RawMessage) error {
	for _, ob := range c.userOutbounds() {
		if t, _ := ob["tag"].(string); t == tag {
			return fmt.Errorf("tunnel tag %q already exists", tag)
		}
	}
	if listenPort == 0 {
		p, err := c.allocPort()
		if err != nil {
			return err
		}
		listenPort = p
	} else {
		for _, v := range c.inbounds() {
			ib, ok := v.(map[string]any)
			if !ok {
				continue
			}
			if p, ok := toInt(ib["listen_port"]); ok && p == listenPort {
				return fmt.Errorf("listen_port %d already in use", listenPort)
			}
		}
	}

	// Unmarshal outbound and force tag
	var obMap map[string]any
	if err := json.Unmarshal(outbound, &obMap); err != nil {
		return fmt.Errorf("bad outbound json: %w", err)
	}
	obMap["tag"] = tag
	ensureNaiveUDPOverTCP(obMap)
	ensureHysteria2ChromeParrot(obMap)

	// Insert inbound before existing (any order works)
	inbound := map[string]any{
		"type":        "mixed",
		"tag":         tag + "-in",
		"listen":      "127.0.0.1",
		"listen_port": listenPort,
	}
	c.setInbounds(append(c.inbounds(), inbound))

	c.setOutbounds(append(c.outbounds(), obMap))

	// Insert route rule at front (specific-before-general)
	rule := map[string]any{"inbound": tag + "-in", "outbound": tag}
	c.setRouteRules(append([]any{rule}, c.routeRules()...))

	return nil
}

// RemoveTunnel strips inbound, outbound, and route rule with matching tag.
func (c *Config) RemoveTunnel(tag string) error {
	found := false
	// outbounds
	newObs := make([]any, 0, len(c.outbounds()))
	for _, v := range c.outbounds() {
		ob, ok := v.(map[string]any)
		if !ok {
			newObs = append(newObs, v)
			continue
		}
		if t, _ := ob["tag"].(string); t == tag {
			found = true
			continue
		}
		newObs = append(newObs, v)
	}
	if !found {
		return fmt.Errorf("%w: %q", ErrTunnelNotFound, tag)
	}
	c.setOutbounds(newObs)

	// inbounds
	inTag := tag + "-in"
	newIbs := make([]any, 0, len(c.inbounds()))
	for _, v := range c.inbounds() {
		ib, ok := v.(map[string]any)
		if !ok {
			newIbs = append(newIbs, v)
			continue
		}
		if t, _ := ib["tag"].(string); t == inTag {
			continue
		}
		newIbs = append(newIbs, v)
	}
	c.setInbounds(newIbs)

	// route rules
	newRules := make([]any, 0, len(c.routeRules()))
	for _, v := range c.routeRules() {
		r, ok := v.(map[string]any)
		if !ok {
			newRules = append(newRules, v)
			continue
		}
		if ob, _ := r["outbound"].(string); ob == tag {
			continue
		}
		if ruleMatchesInbound(r, inTag) {
			continue
		}
		newRules = append(newRules, v)
	}
	c.setRouteRules(newRules)

	return nil
}

// UpdateTunnel replaces the outbound JSON for an existing tag. Inbound and route stay.
func (c *Config) UpdateTunnel(tag string, outbound json.RawMessage) error {
	var obMap map[string]any
	if err := json.Unmarshal(outbound, &obMap); err != nil {
		return fmt.Errorf("bad outbound json: %w", err)
	}
	obMap["tag"] = tag
	ensureNaiveUDPOverTCP(obMap)
	ensureHysteria2ChromeParrot(obMap)

	found := false
	obs := c.outbounds()
	for i, v := range obs {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ob["tag"].(string); t == tag {
			obs[i] = obMap
			found = true
			break
		}
	}
	if !found {
		return fmt.Errorf("%w: %q", ErrTunnelNotFound, tag)
	}
	c.setOutbounds(obs)
	return nil
}

// RenameTunnel changes a user tunnel tag and all local references owned by
// 10-tunnels.json. It preserves the listen_port, therefore the ProxyN/t2sN
// slot remains stable.
func (c *Config) RenameTunnel(oldTag, newTag string) error {
	oldTag = strings.TrimSpace(oldTag)
	newTag = strings.TrimSpace(newTag)
	if oldTag == "" || newTag == "" {
		return ErrInvalidTunnelTag
	}
	if oldTag == newTag {
		found := false
		for _, ob := range c.userOutbounds() {
			if t, _ := ob["tag"].(string); t == oldTag {
				found = true
				break
			}
		}
		if !found {
			return fmt.Errorf("%w: %q", ErrTunnelNotFound, oldTag)
		}
		return nil
	}

	found := false
	for _, ob := range c.userOutbounds() {
		t, _ := ob["tag"].(string)
		if t == oldTag {
			found = true
		}
	}
	for _, v := range c.outbounds() {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ob["tag"].(string); t == newTag {
			return fmt.Errorf("%w: %q", ErrTunnelTagConflict, newTag)
		}
	}
	if !found {
		return fmt.Errorf("%w: %q", ErrTunnelNotFound, oldTag)
	}

	for _, v := range c.outbounds() {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ob["tag"].(string); t == oldTag {
			ob["tag"] = newTag
		}
		if d, _ := ob["detour"].(string); d == oldTag {
			ob["detour"] = newTag
		}
	}

	oldInTag := oldTag + "-in"
	newInTag := newTag + "-in"
	for _, v := range c.inbounds() {
		ib, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ib["tag"].(string); t == oldInTag {
			ib["tag"] = newInTag
		}
	}

	renameTunnelRouteRefs(c.routeRules(), oldTag, newTag, oldInTag, newInTag)
	return nil
}

func ensureNaiveUDPOverTCP(ob map[string]any) bool {
	if strOr(ob["type"], "") != "naive" {
		return false
	}
	if _, ok := ob["udp_over_tcp"]; ok {
		return false
	}
	ob["udp_over_tcp"] = map[string]any{
		"enabled": true,
		"version": 2,
	}
	return true
}

func (c *Config) ensureNaiveUDPOverTCPOutbounds() bool {
	changed := false
	for _, raw := range c.outbounds() {
		ob, ok := raw.(map[string]any)
		if !ok {
			continue
		}
		if ensureNaiveUDPOverTCP(ob) {
			changed = true
		}
	}
	return changed
}

// tlsFieldSet сообщает, задано ли непустое значение TLS-поля. Listable-поля
// sing-box приезжают из JSON то строкой, то массивом.
func tlsFieldSet(tls map[string]any, key string) bool {
	switch v := tls[key].(type) {
	case string:
		return v != ""
	case []any:
		return len(v) > 0
	}
	return false
}

// ensureHysteria2ChromeParrot выключает chrome-парротинг тем hysteria2, чьи
// TLS-опции он не переживёт. sing-box 1.14.0-beta.7 включил его по умолчанию,
// а его uTLS-хендшейк не игнорирует два клиентских поля, а падает на них:
// колбэк VerifyConnection (его ставит disable_sni, пока имя сервера всё ещё
// сверяется) и клиентский сертификат. Outbound'ы приезжают из подписки, где
// пользователь их не правит, поэтому чиним на своей стороне.
func ensureHysteria2ChromeParrot(ob map[string]any) bool {
	if strOr(ob["type"], "") != "hysteria2" {
		return false
	}
	if _, ok := ob["disable_chrome_parrot"]; ok {
		return false
	}
	tls, ok := ob["tls"].(map[string]any)
	if !ok {
		return false
	}
	disableSNI, _ := tls["disable_sni"].(bool)
	insecure, _ := tls["insecure"].(bool)
	incompatible := disableSNI && !insecure
	if !incompatible {
		for _, key := range []string{"client_certificate", "client_certificate_path", "client_key", "client_key_path"} {
			if tlsFieldSet(tls, key) {
				incompatible = true
				break
			}
		}
	}
	if !incompatible {
		return false
	}
	ob["disable_chrome_parrot"] = true
	return true
}

// EnsureOutboundCompat применяет к одному outbound'у компат-фиксы, обязательные
// для КАЖДОГО продюсера слотов: naive → udp_over_tcp (без него UDP через naive
// мёртв), hysteria2 → disable_chrome_parrot при несовместимых TLS-опциях
// (sing-box 1.14.0-beta.7 включил парротинг по умолчанию). Экспортирован для
// подписочного адаптера; Config.Save применяет те же фиксы через свои
// методы-обёртки.
func EnsureOutboundCompat(ob map[string]any) bool {
	naive := ensureNaiveUDPOverTCP(ob)
	hy2 := ensureHysteria2ChromeParrot(ob)
	return naive || hy2
}

func (c *Config) ensureHysteria2ChromeParrotOutbounds() bool {
	changed := false
	for _, raw := range c.outbounds() {
		ob, ok := raw.(map[string]any)
		if !ok {
			continue
		}
		if ensureHysteria2ChromeParrot(ob) {
			changed = true
		}
	}
	return changed
}

func renameTunnelRouteRefs(values []any, oldOut, newOut, oldIn, newIn string) {
	for _, v := range values {
		r, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if ob, _ := r["outbound"].(string); ob == oldOut {
			r["outbound"] = newOut
		}
		switch in := r["inbound"].(type) {
		case string:
			if in == oldIn {
				r["inbound"] = newIn
			}
		case []any:
			for i, raw := range in {
				if s, _ := raw.(string); s == oldIn {
					in[i] = newIn
				}
			}
		}
		if nested, ok := r["rules"].([]any); ok {
			renameTunnelRouteRefs(nested, oldOut, newOut, oldIn, newIn)
		}
	}
}

// GetOutbound returns the raw outbound JSON for a tag.
func (c *Config) GetOutbound(tag string) (json.RawMessage, error) {
	for _, v := range c.outbounds() {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ob["tag"].(string); t == tag {
			b, err := json.Marshal(ob)
			return b, err
		}
	}
	return nil, fmt.Errorf("%w: %q", ErrTunnelNotFound, tag)
}

// allocPort finds the lowest free port starting from firstPort.
func (c *Config) allocPort() (int, error) {
	used := map[int]bool{}
	for _, v := range c.inbounds() {
		ib, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if p, ok := toInt(ib["listen_port"]); ok {
			used[p] = true
		}
	}
	// Find lowest free
	ports := make([]int, 0, len(used))
	for p := range used {
		ports = append(ports, p)
	}
	sort.Ints(ports)
	cand := firstPort
	for _, p := range ports {
		if cand < p {
			break
		}
		cand = p + 1
	}
	if cand > 65535 {
		return 0, fmt.Errorf("no free listen_port available (exhausted range %d-65535)", firstPort)
	}
	return cand, nil
}

// Helpers
func toInt(v any) (int, bool) {
	switch x := v.(type) {
	case float64:
		return int(x), true
	case int:
		return x, true
	case int64:
		return int(x), true
	}
	return 0, false
}
func mustInt(v any) int { n, _ := toInt(v); return n }
func strOr(v any, def string) string {
	if s, ok := v.(string); ok {
		return s
	}
	return def
}

func detectSecurity(ob map[string]any) string {
	tls, ok := ob["tls"].(map[string]any)
	if !ok {
		return "none"
	}
	if _, ok := tls["reality"].(map[string]any); ok {
		return "reality"
	}
	if enabled, _ := tls["enabled"].(bool); enabled {
		return "tls"
	}
	return "none"
}

func detectTransport(ob map[string]any) string {
	switch strOr(ob["type"], "") {
	case "hysteria2":
		return "quic"
	case "naive", "trusttunnel":
		return "https"
	case "mieru":
		return strings.ToLower(strOr(ob["transport"], "tcp"))
	}
	if tr, ok := ob["transport"].(map[string]any); ok {
		return strOr(tr["type"], "tcp")
	}
	return "tcp"
}

func detectSNI(ob map[string]any) string {
	tls, ok := ob["tls"].(map[string]any)
	if !ok {
		return ""
	}
	return strOr(tls["server_name"], "")
}

func detectFingerprint(ob map[string]any) string {
	tls, ok := ob["tls"].(map[string]any)
	if !ok {
		return ""
	}
	utls, ok := tls["utls"].(map[string]any)
	if !ok {
		return ""
	}
	return strOr(utls["fingerprint"], "")
}

// outboundRequiresFeature maps a sing-box outbound "type" value to the
// build-tag name that a sing-box binary must declare in its `Tags:` line
// (from `sing-box version`) for that outbound type to be available at
// runtime. Empty string means no feature-tag is required (the type is
// compiled into the core binary unconditionally).
//
// Список закрыт намеренно: имя тега нельзя выводить из соглашения
// `with_<type>_outbound`. В нашем форке (include/registry.go, файл без
// build-тегов) mieru регистрируется безусловно, тега with_mieru_outbound
// не существует — и вывод такого тега из соглашения отбраковывал бы
// рабочие mieru-подключения. Здесь только теги, подтверждённые файлом
// include/<type>_outbound.go в исходниках sing-box.
func outboundRequiresFeature(obType string) string {
	switch obType {
	case "naive":
		return "with_naive_outbound"
	case "trusttunnel":
		return "with_trusttunnel"
	}
	return ""
}

// MissingBuildTagMsg — хвост отказа «протокол вне сборки бинаря». Один на
// все места (F408): фронт переводит его по регулярке `missing sing-box build
// tag "…"` (linkImportError.ts), и переформулировка одной копии молча
// вернула бы перевод к общему правилу.
func MissingBuildTagMsg(tag, obType string) string {
	return fmt.Sprintf("missing sing-box build tag %q, update sing-box to a version supporting %s", tag, obType)
}

// OutboundTypeRequiresFeature exposes outboundRequiresFeature for
// cross-package callers (Operator, orchestrator, subscription layer).
func OutboundTypeRequiresFeature(obType string) string {
	return outboundRequiresFeature(obType)
}

// OutboundSupportedByFeatures returns true when the given sing-box build
// tags (Features slice from InstallStatus) include the optional build tag
// required for outboundType. Returns true for built-in types (no required
// tag) and for unknown types — callers still get an error from
// `sing-box check` in that case.
//
// Prefer this to direct Features-contains checks: callers don't need to
// remember the exact tag name for every protocol, and unknown protocols
// are treated as "probably supported" so sing-box itself gets to decide.
func OutboundSupportedByFeatures(features []string, outboundType string) bool {
	required := outboundRequiresFeature(outboundType)
	if required == "" {
		return true
	}
	for _, f := range features {
		if f == required {
			return true
		}
	}
	return false
}

// DeviceProxySpec is the externally-supplied description of the
// user-facing proxy. Each EnsureDeviceProxy call recomputes the
// inbound + selector outbound from this spec. AWG-direct outbounds
// are NOT created here — they live in 15-awg.json owned by the
// awgoutbounds package. Spec only references their tags.
type DeviceProxySpec struct {
	Enabled         bool
	ListenAddr      string // already resolved to an IP literal
	Port            int
	Auth            DeviceProxyAuth
	SelectedTag     string   // member tag that becomes selector.default
	AWGTags         []string // canonical tags from awgoutbounds (e.g. "awg-foo", "awg-sys-Wireguard0")
	SBTags          []string // sing-box tunnel tags (user outbounds)
	CascadeDegraded bool
}

func ruleMatchesInbound(r map[string]any, inboundTag string) bool {
	if inboundTag == "" || r == nil {
		return false
	}
	switch v := r["inbound"].(type) {
	case string:
		return v == inboundTag
	case []any:
		for _, item := range v {
			if s, _ := item.(string); s == inboundTag {
				return true
			}
		}
	case []string:
		for _, s := range v {
			if s == inboundTag {
				return true
			}
		}
	}
	return false
}

// IsTunnelCascadeRejected проверяет, переведено ли правило локального
// inbound'а туннеля tag ("<tag>-in") в режим action: "reject".
func (c *Config) IsTunnelCascadeRejected(tag string) bool {
	inTag := tag + "-in"
	for _, v := range c.routeRules() {
		r, ok := v.(map[string]any)
		if !ok || !ruleMatchesInbound(r, inTag) {
			continue
		}
		if act, _ := r["action"].(string); act == "reject" {
			return true
		}
	}
	return false
}

// DeviceProxyInstanceSpec describes one user-facing proxy instance.
// ID controls generated inbound/selector tags. ID "default" keeps the
// legacy tags device-proxy-in / device-proxy-selector for compatibility.
type DeviceProxyInstanceSpec struct {
	ID              string
	Enabled         bool
	ListenAddr      string
	Port            int
	Auth            DeviceProxyAuth
	SelectedTag     string
	AWGTags         []string
	SBTags          []string
	CascadeDegraded bool
}

type DeviceProxyAuth struct {
	Enabled  bool
	Username string
	Password string
}

const (
	deviceProxyInboundTag  = "device-proxy-in"
	deviceProxySelectorTag = "device-proxy-selector"
	deviceProxyAWGPrefix   = "awg-"
)

func deviceProxyInstanceTags(id string) (inboundTag, selectorTag string) {
	if id == "" || id == "default" {
		return deviceProxyInboundTag, deviceProxySelectorTag
	}
	return "device-proxy-" + id + "-in", "device-proxy-" + id + "-selector"
}

func isDeviceProxyInboundTag(tag string) bool {
	return tag == deviceProxyInboundTag ||
		(strings.HasPrefix(tag, "device-proxy-") && strings.HasSuffix(tag, "-in"))
}

// deviceProxyLANTag — direct-outbound инстанса для LAN-адресов (F702).
func deviceProxyLANTag(id string) string {
	if id == "" || id == "default" {
		return "device-proxy-lan"
	}
	return "device-proxy-" + id + "-lan"
}

// deviceProxyLANDNSTag — DNS-сервер инстанса: резолвер роутера на 127.0.0.1,
// им device-proxy-lan резолвит LAN-имена (публичный резолвер их не знает).
func deviceProxyLANDNSTag(id string) string { return deviceProxyLANTag(id) + "-dns" }

func isDeviceProxyDNSServerTag(tag string) bool {
	return strings.HasPrefix(tag, "device-proxy-") && strings.HasSuffix(tag, "-lan-dns")
}

// deviceProxyLANSuffixes / deviceProxyLANNameRegex — имена, которые
// резолвятся только в LAN: зоны для локальных сетей, однословные имена и
// собственные имена роутера (my.keenetic.net резолвится в адрес роутера,
// не обязательно частный — ip_is_private его не ловит). Узко намеренно
// (решение владельца 21.10): без .local (mDNS) и .internal — корпоративные
// имена должны уходить в выбранный туннель.
var deviceProxyLANSuffixes = []any{"lan", "home.arpa", "my.keenetic.net", "my.netcraze.net"}

const deviceProxyLANNameRegex = "^[^.]+$"

// isDeviceProxyOutboundTag — outbound'ы, которые слот прокси для устройств
// создаёт сам: селектор и LAN-direct инстанса.
func isDeviceProxyOutboundTag(tag string) bool {
	return tag == deviceProxySelectorTag ||
		(strings.HasPrefix(tag, "device-proxy-") &&
			(strings.HasSuffix(tag, "-selector") || strings.HasSuffix(tag, "-lan")))
}

// EnsureDeviceProxy writes (or overwrites) the inbound + selector
// outbound + route rule described by spec. Idempotent. Callers that
// toggle Enabled=false should use RemoveDeviceProxy.
//
// AWG-direct outbounds are NOT created or touched by this function —
// awgoutbounds owns 15-awg.json and tags from spec.AWGTags must
// resolve to outbounds already declared there. Legacy awg-* outbounds
// from pre-refactor builds are stripped on every call (idempotent).
func (c *Config) EnsureDeviceProxy(spec DeviceProxySpec) error {
	return c.EnsureDeviceProxyInstance(DeviceProxyInstanceSpec{
		ID:          "default",
		Enabled:     spec.Enabled,
		ListenAddr:  spec.ListenAddr,
		Port:        spec.Port,
		Auth:        spec.Auth,
		SelectedTag: spec.SelectedTag,
		AWGTags:     spec.AWGTags,
		SBTags:      spec.SBTags,
	})
}

// EnsureDeviceProxyInstance writes or overwrites one device-proxy instance.
// Non-default instances use unique tags derived from spec.ID.
func (c *Config) EnsureDeviceProxyInstance(spec DeviceProxyInstanceSpec) error {
	if !spec.Enabled {
		c.RemoveDeviceProxyInstance(spec.ID)
		return nil
	}

	// Inbound
	inboundTag, selectorTag := deviceProxyInstanceTags(spec.ID)

	inbound := map[string]any{
		"type":        "mixed",
		"tag":         inboundTag,
		"listen":      spec.ListenAddr,
		"listen_port": spec.Port,
	}
	if spec.Auth.Enabled {
		inbound["users"] = []any{
			map[string]any{
				"username": spec.Auth.Username,
				"password": spec.Auth.Password,
			},
		}
	}
	c.upsertInbound(inboundTag, inbound)

	// Strip any legacy awg-* outbounds left over from the pre-15-awg.json
	// era. AWG outbounds now live in 15-awg.json.
	c.pruneAWGOutbounds(nil)

	tags := append([]string{"direct"}, spec.SBTags...)
	awgTagsCopy := append([]string(nil), spec.AWGTags...)
	sort.Strings(awgTagsCopy)
	tags = append(tags, awgTagsCopy...)
	// Источники членов независимы: тег композита маршрутизатора не сверяется
	// с тегами туннелей и с "direct", — повтор свёртываем, с ним sing-box
	// не стартует (F731).
	members := []any{}
	for _, tag := range router.UniqueMemberTags(tags) {
		members = append(members, tag)
	}

	selector := map[string]any{
		"type":      "selector",
		"tag":       selectorTag,
		"outbounds": members,
	}
	if spec.SelectedTag != "" {
		selector["default"] = spec.SelectedTag
	}
	c.upsertOutbound(selectorTag, selector)

	// Любой *_bind_address отключает автопривязку sing-box к интерфейсу
	// (common/dialer/default.go, disableDefaultBind): под auto_detect_interface
	// сокет к собственному адресу роутера привязывается к его интерфейсу, и
	// на ядре Keenetic соединение висит до таймаута (F702, стенд 21.10).
	lanTag := deviceProxyLANTag(spec.ID)
	lanDNSTag := deviceProxyLANDNSTag(spec.ID)
	// udp на 127.0.0.1, а не type:local: тот уводит .local в mDNS мультикастом
	// во все интерфейсы, включая WAN. Адрес отправителя не нужен: к loopback
	// sing-box сокет к интерфейсу не привязывает (control/bind.go, IsVirtual).
	c.upsertDNSServer(lanDNSTag, map[string]any{"type": "udp", "tag": lanDNSTag, "server": "127.0.0.1"})
	c.upsertOutbound(lanTag, map[string]any{
		"type":               "direct",
		"tag":                lanTag,
		"inet4_bind_address": "0.0.0.0",
		"domain_resolver":    lanDNSTag,
	})

	c.ensureDeviceProxyInstanceRouteRule(inboundTag, selectorTag, lanTag, spec.CascadeDegraded)
	return nil
}

// RemoveDeviceProxy strips every artefact EnsureDeviceProxy adds.
// Idempotent — safe on a config that never had the proxy.
func (c *Config) RemoveDeviceProxy() {
	c.RemoveDeviceProxyInstance("default")
}

// RemoveDeviceProxyInstance strips every artefact created for one instance.
func (c *Config) RemoveDeviceProxyInstance(id string) {
	inboundTag, selectorTag := deviceProxyInstanceTags(id)
	c.removeInbound(inboundTag)
	c.removeOutbound(selectorTag)
	c.removeOutbound(deviceProxyLANTag(id))
	lanDNSTag := deviceProxyLANDNSTag(id)
	c.removeDNSServers(func(tag string) bool { return tag == lanDNSTag })
	c.pruneAWGOutbounds(nil)
	c.removeDeviceProxyInstanceRouteRule(inboundTag)
}

// RemoveAllDeviceProxyInstances strips every device-proxy inbound/selector/rule
// (default and named instances). Idempotent.
func (c *Config) RemoveAllDeviceProxyInstances() {
	inbounds := c.inbounds()
	nextInbounds := make([]any, 0, len(inbounds))
	for _, v := range inbounds {
		ib, ok := v.(map[string]any)
		if !ok {
			nextInbounds = append(nextInbounds, v)
			continue
		}
		tag, _ := ib["tag"].(string)
		if isDeviceProxyInboundTag(tag) {
			continue
		}
		nextInbounds = append(nextInbounds, v)
	}
	c.setInbounds(nextInbounds)

	outbounds := c.outbounds()
	nextOutbounds := make([]any, 0, len(outbounds))
	for _, v := range outbounds {
		ob, ok := v.(map[string]any)
		if !ok {
			nextOutbounds = append(nextOutbounds, v)
			continue
		}
		tag, _ := ob["tag"].(string)
		if isDeviceProxyOutboundTag(tag) {
			continue
		}
		nextOutbounds = append(nextOutbounds, v)
	}
	c.setOutbounds(nextOutbounds)
	c.removeDNSServers(isDeviceProxyDNSServerTag)

	rules := c.routeRules()
	nextRules := make([]any, 0, len(rules))
	for _, v := range rules {
		r, ok := v.(map[string]any)
		if !ok {
			nextRules = append(nextRules, v)
			continue
		}
		inbound, _ := r["inbound"].(string)
		if isDeviceProxyInboundTag(inbound) {
			continue
		}
		nextRules = append(nextRules, v)
	}
	c.setRouteRules(nextRules)

	c.pruneAWGOutbounds(nil)
}

// HasDeviceProxy reports whether the config contains the device-proxy
// inbound (tag = deviceProxyInboundTag). Used by the slot migration
// to detect legacy single-file layouts where device-proxy lived inside
// 10-tunnels.json.
func (c *Config) HasDeviceProxy() bool {
	for _, v := range c.inbounds() {
		ib, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ib["tag"].(string); t == deviceProxyInboundTag {
			return true
		}
	}
	return false
}

// ExtractDeviceProxy returns a NEW *Config containing ONLY the
// device-proxy artefacts (inbound, selector outbound, route rule)
// pulled from the receiver. The receiver is NOT modified — callers
// that want to strip the artefacts from the source must call
// RemoveDeviceProxy on it afterwards.
//
// The returned config is slot-shaped: it has inbounds/outbounds/route
// keys but NO log/dns/experimental defaults, so it can safely live in
// its own config.d slot file without colliding with 00-base.json.
func (c *Config) ExtractDeviceProxy() *Config {
	out := &Config{raw: map[string]any{
		"inbounds":  []any{},
		"outbounds": []any{},
		"route":     map[string]any{"rules": []any{}},
	}}
	for _, v := range c.inbounds() {
		ib, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ib["tag"].(string); isDeviceProxyInboundTag(t) {
			out.upsertInbound(t, ib)
		}
	}
	for _, v := range c.outbounds() {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ob["tag"].(string); isDeviceProxyOutboundTag(t) {
			out.upsertOutbound(t, ob)
		}
	}
	for _, v := range c.dnsServers() {
		if m, ok := v.(map[string]any); ok {
			if t, _ := m["tag"].(string); isDeviceProxyDNSServerTag(t) {
				out.upsertDNSServer(t, m)
			}
		}
	}
	for _, v := range c.routeRules() {
		r, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if inbound, _ := r["inbound"].(string); isDeviceProxyInboundTag(inbound) {
			out.setRouteRules(append(out.routeRules(), r))
		}
	}
	return out
}

// upsertInbound replaces the inbound whose tag matches, or appends if
// none matches. Preserves the order of existing inbounds.
func (c *Config) upsertInbound(tag string, inbound map[string]any) {
	inbounds := c.inbounds()
	for i, v := range inbounds {
		ib, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ib["tag"].(string); t == tag {
			inbounds[i] = inbound
			c.setInbounds(inbounds)
			return
		}
	}
	c.setInbounds(append(inbounds, inbound))
}

func (c *Config) removeInbound(tag string) {
	inbounds := c.inbounds()
	out := make([]any, 0, len(inbounds))
	for _, v := range inbounds {
		ib, ok := v.(map[string]any)
		if !ok {
			out = append(out, v)
			continue
		}
		if t, _ := ib["tag"].(string); t == tag {
			continue
		}
		out = append(out, v)
	}
	c.setInbounds(out)
}

// upsertOutbound replaces or appends by tag. Inserts before the trailing
// `direct` outbound so the route.final direct-fallback stays at the end.
func (c *Config) upsertOutbound(tag string, outbound map[string]any) {
	obs := c.outbounds()
	for i, v := range obs {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ob["tag"].(string); t == tag {
			obs[i] = outbound
			c.setOutbounds(obs)
			return
		}
	}
	insertAt := len(obs)
	for i, v := range obs {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if t, _ := ob["tag"].(string); t == "direct" {
			insertAt = i
			break
		}
	}
	obs = append(obs[:insertAt], append([]any{outbound}, obs[insertAt:]...)...)
	c.setOutbounds(obs)
}

func (c *Config) removeOutbound(tag string) {
	obs := c.outbounds()
	out := make([]any, 0, len(obs))
	for _, v := range obs {
		ob, ok := v.(map[string]any)
		if !ok {
			out = append(out, v)
			continue
		}
		if t, _ := ob["tag"].(string); t == tag {
			continue
		}
		out = append(out, v)
	}
	c.setOutbounds(out)
}

// pruneAWGOutbounds removes every `awg-*` outbound whose tag is not in
// keep. Pass nil to remove all.
func (c *Config) pruneAWGOutbounds(keep map[string]string) {
	obs := c.outbounds()
	out := make([]any, 0, len(obs))
	for _, v := range obs {
		ob, ok := v.(map[string]any)
		if !ok {
			out = append(out, v)
			continue
		}
		tag, _ := ob["tag"].(string)
		if strings.HasPrefix(tag, deviceProxyAWGPrefix) {
			if _, stay := keep[tag]; !stay {
				continue
			}
		}
		out = append(out, v)
	}
	c.setOutbounds(out)
}

func (c *Config) ensureDeviceProxyInstanceRouteRule(inboundTag, selectorTag, lanTag string, cascadeDegraded bool) {
	// LAN-адреса — мимо туннеля. Слот грузится раньше правил маршрутизатора
	// (F701), и его системное ip_is_private → direct до этого входа не доходит.
	privateDirect := map[string]any{
		"inbound":       inboundTag,
		"ip_is_private": true,
		"outbound":      lanTag,
	}
	// Loopback и unspecified-адреса роутера — не назначение для клиентов
	// прокси (ip_is_private ниже включает и те, и другие).
	rejectLoopback := map[string]any{
		"inbound": inboundTag,
		"ip_cidr": []any{"127.0.0.0/8", "::1/128", "0.0.0.0/32", "::/128"},
		"action":  "reject",
	}
	rejectLocalhost := map[string]any{
		"inbound":       inboundTag,
		"domain_suffix": []any{"localhost"},
		"action":        "reject",
	}
	// SOCKS5h/HTTP передают имя — ip_is_private по нему не сработает.
	lanNames := map[string]any{
		"inbound":       inboundTag,
		"domain_suffix": deviceProxyLANSuffixes,
		"domain_regex":  []any{deviceProxyLANNameRegex},
		"outbound":      lanTag,
	}
	rule := map[string]any{
		"inbound":  inboundTag,
		"outbound": selectorTag,
	}
	if cascadeDegraded {
		rule = map[string]any{
			"inbound": inboundTag,
			"action":  "reject",
		}
	}
	rules := c.routeRules()
	filtered := make([]any, 0, len(rules))
	for _, v := range rules {
		r, ok := v.(map[string]any)
		if !ok {
			filtered = append(filtered, v)
			continue
		}
		if r["inbound"] == inboundTag {
			continue
		}
		filtered = append(filtered, v)
	}
	c.setRouteRules(append([]any{rejectLoopback, rejectLocalhost, lanNames, privateDirect, rule}, filtered...))
}

func (c *Config) removeDeviceProxyInstanceRouteRule(inboundTag string) {
	rules := c.routeRules()
	out := make([]any, 0, len(rules))
	for _, v := range rules {
		r, ok := v.(map[string]any)
		if !ok {
			out = append(out, v)
			continue
		}
		if r["inbound"] == inboundTag {
			continue
		}
		out = append(out, v)
	}
	c.setRouteRules(out)
}

// MigrateLegacyConfigDir splits an old monolithic config.json into the
// new config.d/ layout (00-base.json + 10-tunnels.json) on first run.
// No-op when config.d already exists. Used by Operator.New to handle
// upgrades from pre-router-engine builds.
//
// It splits AND deletes config.json in one pass: doing the tunnels split
// here (not delegating to ensureLegacyConfigMigrated) keeps the two
// migration paths mutually exclusive. Delegating the tunnels half while
// leaving config.json behind makes ensureLegacyConfigMigrated ALSO run and
// copy the legacy dns block into 10-tunnels.json, colliding with the dns
// block this function writes into 00-base.json (configmerge rejects
// duplicate dns.servers tags → sing-box dead after upgrade). It also
// narrows route to {rules} only, dropping route.final/rule_set. Keep the
// blind full-split here.
func MigrateLegacyConfigDir(dir string) error {
	configDir := filepath.Join(dir, "config.d")
	if _, err := os.Stat(configDir); err == nil {
		return nil
	}

	legacyPath := filepath.Join(dir, "config.json")
	raw, err := os.ReadFile(legacyPath)
	if err != nil {
		if os.IsNotExist(err) {
			return os.MkdirAll(configDir, 0755)
		}
		return err
	}

	var cfg map[string]json.RawMessage
	if err := json.Unmarshal(raw, &cfg); err != nil {
		return fmt.Errorf("parse legacy config: %w", err)
	}

	if err := os.MkdirAll(configDir, 0755); err != nil {
		return err
	}

	base := map[string]json.RawMessage{}
	for _, k := range []string{"log", "experimental", "dns"} {
		if v, ok := cfg[k]; ok {
			base[k] = v
		}
	}
	if err := writeJSONFile(filepath.Join(configDir, "00-base.json"), base); err != nil {
		return err
	}

	tunnels := map[string]json.RawMessage{}
	for _, k := range []string{"inbounds", "outbounds", "route"} {
		if v, ok := cfg[k]; ok {
			tunnels[k] = v
		}
	}
	if err := writeJSONFile(filepath.Join(configDir, "10-tunnels.json"), tunnels); err != nil {
		return err
	}

	return os.Remove(legacyPath)
}

// writeJSONFile is the shared atomic JSON writer used by
// MigrateLegacyConfigDir + ensureBaseConfig. Marshals with indent for
// human-editable fragments. Uses the fsync'ed temp+rename writer so a power
// loss mid-write cannot leave a truncated config fragment behind.
func writeJSONFile(path string, data any) error {
	raw, err := json.MarshalIndent(data, "", "  ")
	if err != nil {
		return err
	}
	return storage.AtomicWrite(path, raw)
}
