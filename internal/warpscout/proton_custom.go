package warpscout

import (
	"context"
	"fmt"
	"net"
	"net/netip"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/tunnel/config"
)

// ProtonCustomConfig — личный WireGuard-конфиг пользователя (из account.protonvpn.com
// для Plus / Unlimited / Free аккаунтов), сохранённый для запуска через WARP и ротации.
// Секретные поля (PrivateKey, PresharedKey) шифруются на диске и не сериализуются в JSON API.
type ProtonCustomConfig struct {
	ID              string    `json:"id"`
	Name            string    `json:"name"`
	ServerName      string    `json:"serverName,omitempty"`
	ExitCountry     string    `json:"exitCountry,omitempty"`
	PrivateKey      string    `json:"-"`
	PresharedKey    string    `json:"-"`
	HasPresharedKey bool      `json:"hasPresharedKey,omitempty"`
	PublicKey       string    `json:"publicKey"`
	AddressV4       string    `json:"addressV4"`
	DNSV4           string    `json:"dnsV4,omitempty"`
	PeerPublicKey   string    `json:"peerPublicKey"`
	Endpoint        string    `json:"endpoint"`
	EntryIP         string    `json:"entryIp"`
	Port            int       `json:"port"`
	AllowedIPs      []string  `json:"allowedIps,omitempty"`
	Keepalive       int       `json:"keepalive,omitempty"`
	CreatedAt       time.Time `json:"createdAt"`
}

// DisplayServerName возвращает краткую метку сервера или названия конфига для карточек.
func (c ProtonCustomConfig) DisplayServerName() string {
	if s := strings.TrimSpace(c.ServerName); s != "" {
		return s
	}
	return strings.TrimSpace(c.Name)
}

// ProtonCustomImportItem — один .conf в пакетном или одиночном импорте личных конфигов.
type ProtonCustomImportItem struct {
	Name        string `json:"name,omitempty"`
	ExitCountry string `json:"exitCountry,omitempty"`
	Filename    string `json:"filename,omitempty"`
	Conf        string `json:"conf"`
}

// ProtonCustomImportRequest — запрос импорта одного или нескольких .conf ProtonVPN.
type ProtonCustomImportRequest struct {
	Items []ProtonCustomImportItem `json:"items"`
}

// ProtonCustomUpdateRequest — обновление имени и страны для сохранённого личного конфига.
// ExitCountry передаётся указателем, чтобы отсутствие поля в JSON сохраняло текущую страну.
type ProtonCustomUpdateRequest struct {
	ID          string  `json:"id"`
	Name        string  `json:"name,omitempty"`
	ExitCountry *string `json:"exitCountry,omitempty"`
}

// ProtonCustomDeleteRequest — удаление одного сохранённого личного конфига либо сброс повреждённых записей.
type ProtonCustomDeleteRequest struct {
	ID              string `json:"id,omitempty"`
	ClearUnreadable bool   `json:"clearUnreadable,omitempty"`
}

const maxCustomConfBytes = 64 << 10

var validISO2Countries = map[string]bool{
	"AE": true, "AL": true, "AR": true, "AT": true, "AU": true, "AZ": true,
	"BA": true, "BE": true, "BG": true, "BR": true, "CA": true, "CH": true,
	"CL": true, "CO": true, "CR": true, "CY": true, "CZ": true, "DE": true,
	"DK": true, "EC": true, "EE": true, "EG": true, "ES": true, "FI": true,
	"FR": true, "GB": true, "GE": true, "GR": true, "HK": true, "HR": true,
	"HU": true, "ID": true, "IE": true, "IL": true, "IN": true, "IS": true,
	"IT": true, "JP": true, "KR": true, "KZ": true, "LT": true, "LU": true,
	"LV": true, "MD": true, "MK": true, "MX": true, "MY": true, "NG": true,
	"NL": true, "NO": true, "NZ": true, "PE": true, "PH": true, "PK": true,
	"PL": true, "PR": true, "PT": true, "RO": true, "RS": true, "RU": true,
	"SE": true, "SG": true, "SI": true, "SK": true, "TH": true, "TR": true,
	"TW": true, "UA": true, "US": true, "VN": true, "ZA": true,
}

var (
	protonServerHashRe   = regexp.MustCompile(`(?i)\b([a-z]{2})(?:-[a-z0-9]+)?#(\d+)\b`)
	protonFilenamePrefix = regexp.MustCompile(`(?i)^(?:wg[-_])?([a-z]{2})(?:[-_](?:free|plus|core))?[-_#](\d+)`)
	protonCommentCountry = regexp.MustCompile(`(?im)^[#;]\s*(?:country|страна)\s*[:=]\s*([a-z]{2})\b`)
)

func normalizeProtonCountryCode(raw string, strict bool) (string, error) {
	cc := strings.ToUpper(strings.TrimSpace(raw))
	if cc == "" {
		return "", nil
	}
	if cc == "UK" {
		cc = "GB"
	}
	if strict {
		if len(cc) != 2 || cc[0] < 'A' || cc[0] > 'Z' || cc[1] < 'A' || cc[1] > 'Z' {
			return "", fmt.Errorf("%w: код страны должен состоять из 2 латинских букв (например DE, NL, CH)", ErrInvalidInput)
		}
		return cc, nil
	}
	if validISO2Countries[cc] {
		return cc, nil
	}
	return "", nil
}

func inferProtonMeta(rawConf, filenameHint, host string) (name, serverName, country string) {
	base := strings.TrimSpace(filepath.Base(strings.TrimSpace(filenameHint)))
	if base != "." && base != "" {
		ext := filepath.Ext(base)
		if strings.EqualFold(ext, ".conf") || strings.EqualFold(ext, ".txt") {
			base = strings.TrimSuffix(base, ext)
		}
		base = strings.TrimSpace(base)
	} else {
		base = ""
	}

	// Сначала ищем явные теги Proton в комментариях: "# ... DE#10" или "# Country: NL".
	for _, line := range strings.Split(rawConf, "\n") {
		trim := strings.TrimSpace(line)
		if !strings.HasPrefix(trim, "#") && !strings.HasPrefix(trim, ";") {
			continue
		}
		if m := protonServerHashRe.FindStringSubmatch(trim); len(m) == 3 {
			if cc, _ := normalizeProtonCountryCode(m[1], false); cc != "" {
				country = cc
				serverName = strings.ToUpper(m[1]) + "#" + m[2]
				if strings.EqualFold(m[1], "UK") {
					serverName = "GB#" + m[2]
				}
				break
			}
		}
		if m := protonCommentCountry.FindStringSubmatch(trim); len(m) == 2 && country == "" {
			if cc, _ := normalizeProtonCountryCode(m[1], false); cc != "" {
				country = cc
			}
		}
	}

	if base != "" {
		if serverName == "" {
			if m := protonServerHashRe.FindStringSubmatch(base); len(m) == 3 {
				if cc, _ := normalizeProtonCountryCode(m[1], false); cc != "" {
					if country == "" {
						country = cc
					}
					serverName = cc + "#" + m[2]
				}
			} else if m := protonFilenamePrefix.FindStringSubmatch(base); len(m) == 3 {
				if cc, _ := normalizeProtonCountryCode(m[1], false); cc != "" {
					if country == "" {
						country = cc
					}
					serverName = cc + "#" + m[2]
				}
			}
		}
		name = base
	}

	if serverName != "" && (name == "" || strings.HasPrefix(strings.ToLower(name), "wg-")) {
		name = serverName
	}
	if name == "" {
		if country != "" {
			name = country + " (" + host + ")"
		} else {
			name = host
		}
	}
	if len([]rune(name)) > 64 {
		runes := []rune(name)
		name = string(runes[:64])
	}
	return name, serverName, country
}

func extractProtonIPv4Address(raw string) (string, error) {
	for _, part := range strings.Split(raw, ",") {
		p := strings.TrimSpace(part)
		if p == "" {
			continue
		}
		if pfx, err := netip.ParsePrefix(p); err == nil && pfx.Addr().Is4() {
			return pfx.String(), nil
		}
		if addr, err := netip.ParseAddr(p); err == nil && addr.Is4() {
			return addr.String() + "/32", nil
		}
	}
	return "", fmt.Errorf("%w: в [Interface] Address не найден корректный IPv4-адрес", ErrInvalidInput)
}

func extractProtonDNS(raw string) string {
	var ips []string
	for _, part := range strings.Split(raw, ",") {
		p := strings.TrimSpace(part)
		if p == "" {
			continue
		}
		if addr, err := netip.ParseAddr(p); err == nil && addr.Is4() {
			ips = append(ips, addr.String())
		}
	}
	if len(ips) == 0 {
		return ProtonDefaultDNS
	}
	return strings.Join(ips, ", ")
}

// ParseProtonCustomConf разбирает WireGuard .conf (выгруженный из личного кабинета ProtonVPN)
// в ProtonCustomConfig с проверкой ключей и нормализацией IPv4/DNS/Endpoint.
func ParseProtonCustomConf(raw, filenameHint, nameHint, countryHint string) (ProtonCustomConfig, error) {
	if len(raw) > maxCustomConfBytes {
		return ProtonCustomConfig{}, fmt.Errorf("%w: размер .conf превышает %d КБ", ErrInvalidInput, maxCustomConfBytes>>10)
	}
	if strings.TrimSpace(raw) == "" {
		return ProtonCustomConfig{}, fmt.Errorf("%w: текст .conf пуст", ErrInvalidInput)
	}
	parsed, err := config.Parse(raw)
	if err != nil {
		return ProtonCustomConfig{}, fmt.Errorf("%w: некорректный .conf: %v", ErrInvalidInput, err)
	}
	priv := strings.TrimSpace(parsed.Interface.PrivateKey)
	pub, err := PublicKeyOf(priv)
	if err != nil {
		return ProtonCustomConfig{}, fmt.Errorf("%w: PrivateKey: %v", ErrInvalidInput, err)
	}
	peerPub := strings.TrimSpace(parsed.Peer.PublicKey)
	if len(decodeB64(peerPub)) != 32 {
		return ProtonCustomConfig{}, fmt.Errorf("%w: [Peer] PublicKey должен быть 32-байтным ключом WireGuard в base64", ErrInvalidInput)
	}
	psk := strings.TrimSpace(parsed.Peer.PresharedKey)
	if psk != "" && len(decodeB64(psk)) != 32 {
		return ProtonCustomConfig{}, fmt.Errorf("%w: PresharedKey должен быть 32-байтным ключом WireGuard в base64", ErrInvalidInput)
	}
	addrV4, err := extractProtonIPv4Address(parsed.Interface.Address)
	if err != nil {
		return ProtonCustomConfig{}, err
	}
	dnsV4 := extractProtonDNS(parsed.Interface.DNS)

	host, portStr, err := net.SplitHostPort(parsed.Peer.Endpoint)
	if err != nil || strings.TrimSpace(host) == "" {
		return ProtonCustomConfig{}, fmt.Errorf("%w: некорректный Endpoint в [Peer]", ErrInvalidInput)
	}
	host = strings.Trim(strings.TrimSpace(host), "[]")
	if ip, perr := netip.ParseAddr(host); perr == nil {
		host = ip.String()
	}
	if err := validEndpoint(parsed.Peer.Endpoint); err != nil {
		return ProtonCustomConfig{}, err
	}
	port, err := strconv.Atoi(portStr)
	if err != nil || port < 1 || port > 65535 {
		return ProtonCustomConfig{}, fmt.Errorf("%w: некорректный порт Endpoint %q", ErrInvalidInput, portStr)
	}

	allowed := make([]string, 0, len(parsed.Peer.AllowedIPs))
	for _, aip := range parsed.Peer.AllowedIPs {
		s := strings.TrimSpace(aip)
		if s == "" {
			continue
		}
		if _, err := netip.ParsePrefix(s); err == nil {
			allowed = append(allowed, s)
		}
	}
	if len(allowed) == 0 {
		allowed = []string{"0.0.0.0/0"}
	}

	ka := 25
	if n, ok := parsed.Peer.PersistentKeepalive.Effective(); ok && n > 0 && n <= 65535 {
		ka = n
	}

	autoName, srvName, autoCC := inferProtonMeta(raw, filenameHint, host)
	name := strings.TrimSpace(nameHint)
	if name == "" {
		name = autoName
	}
	if len([]rune(name)) > 64 {
		runes := []rune(name)
		name = string(runes[:64])
	}
	cc := autoCC
	if strings.TrimSpace(countryHint) != "" {
		normCC, err := normalizeProtonCountryCode(countryHint, true)
		if err != nil {
			return ProtonCustomConfig{}, err
		}
		cc = normCC
	}

	return ProtonCustomConfig{
		Name:            name,
		ServerName:      srvName,
		ExitCountry:     cc,
		PrivateKey:      priv,
		PresharedKey:    psk,
		HasPresharedKey: psk != "",
		PublicKey:       pub,
		AddressV4:       addrV4,
		DNSV4:           dnsV4,
		PeerPublicKey:   peerPub,
		Endpoint:        parsed.Peer.Endpoint,
		EntryIP:         host,
		Port:            port,
		AllowedIPs:      allowed,
		Keepalive:       ka,
		CreatedAt:       time.Now().UTC(),
	}, nil
}

// BuildCustomProtonConf собирает .conf на основе сохранённого личного конфига ProtonVPN
// (сохраняя его PrivateKey, Address, DNS, PresharedKey и добавляя MTU/AWG-маскировку).
func BuildCustomProtonConf(cc ProtonCustomConfig, endpoint string, awg AWGParams, protocol string, opts ConfOptions) string {
	opts.PresharedKey = cc.PresharedKey
	if len(opts.AllowedIPs) == 0 && len(cc.AllowedIPs) > 0 {
		opts.AllowedIPs = cc.AllowedIPs
	}
	if opts.Keepalive <= 0 {
		opts.Keepalive = cc.Keepalive
	}
	return buildPeerConf(cc.PrivateKey, cc.AddressV4, cc.DNSV4, cc.PeerPublicKey, endpoint, awg, protocol, opts)
}

const maxProtonCustomBatch = 32

// ProtonImportCustomConfigs валидирует и шифрованно сохраняет один или несколько личных .conf ProtonVPN.
func (s *Service) ProtonImportCustomConfigs(req ProtonCustomImportRequest) (ProtonState, error) {
	if len(req.Items) == 0 {
		return ProtonState{}, fmt.Errorf("%w: передайте хотя бы один файл .conf", ErrInvalidInput)
	}
	if len(req.Items) > maxProtonCustomBatch {
		return ProtonState{}, fmt.Errorf("%w: за один раз можно импортировать не более %d конфигов", ErrInvalidInput, maxProtonCustomBatch)
	}
	if s.d.Store.Frozen != nil && s.d.Store.Frozen() {
		return ProtonState{}, ErrFrozen
	}
	parsed := make([]ProtonCustomConfig, 0, len(req.Items))
	now := s.d.Now()
	for idx, it := range req.Items {
		cc, err := ParseProtonCustomConf(it.Conf, it.Filename, it.Name, it.ExitCountry)
		if err != nil {
			label := strings.TrimSpace(it.Filename)
			if label == "" {
				label = strings.TrimSpace(it.Name)
			}
			if label == "" {
				label = fmt.Sprintf("конфиг #%d", idx+1)
			}
			return ProtonState{}, fmt.Errorf("%s: %w", label, err)
		}
		cc.CreatedAt = now
		parsed = append(parsed, cc)
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if _, err := s.d.Store.UpsertProtonCustomConfigs(parsed); err != nil {
		return ProtonState{}, err
	}
	s.logInfo("proton", "custom", fmt.Sprintf("Импортировано личных конфигов ProtonVPN: %d", len(parsed)))
	return s.protonState(), nil
}

// ProtonUpdateCustomConfig обновляет метку и страну у личного конфига ProtonVPN.
func (s *Service) ProtonUpdateCustomConfig(req ProtonCustomUpdateRequest) (ProtonState, error) {
	id := strings.TrimSpace(req.ID)
	if id == "" {
		return ProtonState{}, fmt.Errorf("%w: укажите ID конфига", ErrInvalidInput)
	}
	if s.d.Store.Frozen != nil && s.d.Store.Frozen() {
		return ProtonState{}, ErrFrozen
	}
	cc := ""
	setCountry := req.ExitCountry != nil
	if setCountry {
		var err error
		cc, err = normalizeProtonCountryCode(*req.ExitCountry, true)
		if err != nil {
			return ProtonState{}, err
		}
	}
	name := strings.TrimSpace(req.Name)
	if len([]rune(name)) > 64 {
		runes := []rune(name)
		name = string(runes[:64])
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if _, err := s.d.Store.UpdateProtonCustomConfig(id, name, cc, setCountry); err != nil {
		return ProtonState{}, err
	}
	return s.protonState(), nil
}

// ProtonDeleteCustomConfig удаляет личный конфиг ProtonVPN из пула или сбрасывает нечитаемые записи.
func (s *Service) ProtonDeleteCustomConfig(req ProtonCustomDeleteRequest) (ProtonState, error) {
	id := strings.TrimSpace(req.ID)
	if id == "" && !req.ClearUnreadable {
		return ProtonState{}, fmt.Errorf("%w: укажите ID конфига", ErrInvalidInput)
	}
	if s.d.Store.Frozen != nil && s.d.Store.Frozen() {
		return ProtonState{}, ErrFrozen
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if req.ClearUnreadable {
		if err := s.d.Store.ClearUnreadableProtonCustomConfigs(); err != nil {
			return ProtonState{}, err
		}
		if id == "" {
			s.logInfo("delete", "proton-custom", "Очищены повреждённые записи личных конфигов ProtonVPN")
			return s.protonState(), nil
		}
	}
	if err := s.d.Store.DeleteProtonCustomConfig(id); err != nil {
		return ProtonState{}, err
	}
	s.logInfo("delete", "proton-custom", "Удалён личный конфиг ProtonVPN "+id)
	return s.protonState(), nil
}

func filterProtonCustomConfigs(configs []ProtonCustomConfig, allowedCountries []string, excludeEndpoints []string, preferredID string) []ProtonCustomConfig {
	if preferredID != "" {
		for _, cc := range configs {
			if cc.ID == preferredID {
				return []ProtonCustomConfig{cc}
			}
		}
		return nil
	}
	exclHost := make(map[string]bool, len(excludeEndpoints))
	for _, ep := range excludeEndpoints {
		if h := endpointHost(ep); h != "" {
			exclHost[h] = true
		}
	}
	allowed := make(map[string]bool, len(allowedCountries))
	for _, code := range allowedCountries {
		if c := strings.ToUpper(strings.TrimSpace(code)); c != "" {
			allowed[c] = true
		}
	}
	var out []ProtonCustomConfig
	for _, cc := range configs {
		if len(allowed) > 0 && !allowed[strings.ToUpper(strings.TrimSpace(cc.ExitCountry))] {
			continue
		}
		if exclHost[cc.EntryIP] {
			continue
		}
		out = append(out, cc)
	}
	return out
}

func customTunnelDisplayName(cc ProtonCustomConfig) string {
	if cc.Name != "" {
		if strings.Contains(strings.ToLower(cc.Name), "proton") {
			return cc.Name
		}
		return "Proton " + cc.Name
	}
	if cc.ExitCountry != "" {
		return "Proton " + cc.ExitCountry
	}
	return "ProtonVPN"
}

type protonSecretsSnapshot struct {
	PrivateKey   string
	PresharedKey string
	AddressV4    string
	DNSV4        string
	Keepalive    int
}

// lookupCurrentProtonSecrets пытается найти полные клиентские секреты (включая PrivateKey)
// текущего активного Proton-туннеля — нужно для безопасного отката смены PrivateKey на TargetSystem.
func (s *Service) lookupCurrentProtonSecrets(cur *TunnelRef, rec ProtonTunnelRecord) protonSecretsSnapshot {
	snap, _ := s.lookupCurrentProtonSecretsWithMeta(cur, rec)
	return snap
}

func (s *Service) lookupCurrentProtonSecretsWithMeta(cur *TunnelRef, rec ProtonTunnelRecord) (protonSecretsSnapshot, bool) {
	if s == nil || s.d.Store == nil || cur == nil {
		return protonSecretsSnapshot{}, false
	}
	if rec.CustomConfigID != "" {
		if cc, ok := s.d.Store.FindProtonCustomConfig(rec.CustomConfigID); ok &&
			(cur.LocalPublicKey == "" || cc.PublicKey == cur.LocalPublicKey) {
			return protonSecretsSnapshot{
				PrivateKey:   cc.PrivateKey,
				PresharedKey: cc.PresharedKey,
				AddressV4:    cc.AddressV4,
				DNSV4:        cc.DNSV4,
				Keepalive:    cc.Keepalive,
			}, true
		}
	}
	if cc, specific, ok := s.d.Store.MatchProtonCustomConfig(cur.LocalPublicKey, cur.PeerPublicKey, cur.Endpoint, cur.AddressV4); ok {
		if !specific {
			return protonSecretsSnapshot{PrivateKey: cc.PrivateKey}, false
		}
		return protonSecretsSnapshot{
			PrivateKey:   cc.PrivateKey,
			PresharedKey: cc.PresharedKey,
			AddressV4:    cc.AddressV4,
			DNSV4:        cc.DNSV4,
			Keepalive:    cc.Keepalive,
		}, true
	}
	if acct := s.d.Store.ProtonAccount(); acct != nil && acct.PrivateKey != "" &&
		(cur.LocalPublicKey == "" || acct.PublicKey == cur.LocalPublicKey) {
		return protonSecretsSnapshot{
			PrivateKey: acct.PrivateKey,
			AddressV4:  acct.AddressV4,
			DNSV4:      acct.DNSV4,
		}, true
	}
	return protonSecretsSnapshot{}, false
}

// lookupBaselineProtonSecrets возвращает (снимок секретов, authoritative).
// Для Native WG и Kernel через ProtonSecretReader читает фактические секреты из стора роутера,
// поэтому откат полностью сохраняет ключи/PSK/DNS даже после удаления .conf или Free-аккаунта.
func (s *Service) lookupBaselineProtonSecrets(ctx context.Context, cur *TunnelRef, rec ProtonTunnelRecord) (protonSecretsSnapshot, bool) {
	if s != nil && s.d.Tunnels != nil && cur != nil {
		if reader, ok := s.d.Tunnels.(ProtonSecretReader); ok {
			if sec, found := reader.ReadProtonSecrets(ctx, cur.Mode, cur.ID); found {
				return protonSecretsSnapshot{
					PrivateKey:   sec.PrivateKey,
					PresharedKey: sec.PresharedKey,
					AddressV4:    sec.AddressV4,
					DNSV4:        sec.DNSV4,
					Keepalive:    sec.Keepalive,
				}, true
			}
		}
	}
	return s.lookupCurrentProtonSecretsWithMeta(cur, rec)
}
