package warpscout

import (
	"bytes"
	"context"
	"crypto/ecdh"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha512"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"sort"
	"strconv"
	"strings"
	"time"
)

// Внешний прокси-API генератора ProtonVPN Free (аналогично proton-generation.github.io).
// Запросы идут через выбранный маршрут/WARP или резервные транспорты, если прямой WAN блокируется.
const (
	protonDefaultAPIBase = "https://warp-api.cfd"
	protonOrigin         = "https://proton-generation.github.io"
	protonReqTimeout     = 20 * time.Second
	protonMaxBody        = 2 << 20

	ProtonDefaultIPv4 = "10.2.0.2"
	ProtonDefaultDNS  = "10.2.0.1"
	ProtonDefaultPort = 51820
)

// protonAPIBase, protonPingTimeout, protonPingCacheTTL переопределяются в модульных тестах.
var (
	protonAPIBase      = protonDefaultAPIBase
	protonPingTimeout  = 5 * time.Second
	protonPingCacheTTL = 10 * time.Minute
)

// ProtonPorts — порты WireGuard, которые принимают серверы ProtonVPN.
var ProtonPorts = []int{51820, 443, 4500, 500, 1194, 80, 88, 123, 1224, 4569, 5060}

var (
	ErrNoProtonAccount       = errors.New("учётная запись ProtonVPN не подключена")
	ErrNoProtonCustomConfigs = errors.New("личные конфиги ProtonVPN не добавлены")
	ErrProtonSessionInvalid  = errors.New("сессия ProtonVPN устарела")
	ErrNotProton             = errors.New("целевой туннель не является туннелем ProtonVPN")
	ErrProtonServerNotFound  = errors.New("подходящий сервер ProtonVPN не найден")
	ErrProtonAPIUnavailable  = errors.New("API ProtonVPN временно недоступен")
)

// ProtonAccount — учётные данные и ключи ProtonVPN Free.
// Приватный ключ WireGuard и объект сессии шифруются на диске (см. proton_store.go).
type ProtonAccount struct {
	ID               string          `json:"id"`
	PrivateKey       string          `json:"-"`
	PublicKey        string          `json:"publicKey"`
	AddressV4        string          `json:"addressV4"`
	DNSV4            string          `json:"dnsV4"`
	Session          json.RawMessage `json:"-"`
	SessionCreatedAt time.Time       `json:"sessionCreatedAt,omitzero"`
	CertExpiration   time.Time       `json:"certExpiration,omitzero"`
	CertRefresh      time.Time       `json:"certRefresh,omitzero"`
	CreatedAt        time.Time       `json:"createdAt,omitzero"`
}

func (a *ProtonAccount) SessionFresh(now time.Time) bool {
	return a != nil && len(a.Session) > 0 && !a.SessionCreatedAt.IsZero() && now.Sub(a.SessionCreatedAt) < 23*time.Hour
}

func (a *ProtonAccount) CertValid(now time.Time) bool {
	if a == nil || a.PrivateKey == "" || a.PublicKey == "" {
		return false
	}
	if !a.CertExpiration.IsZero() && !now.Before(a.CertExpiration.Add(-1*time.Hour)) {
		return false
	}
	return true
}

// ProtonServer — узел ProtonVPN из /api/proton/servers.
type ProtonServer struct {
	ID           string  `json:"id"`
	Name         string  `json:"name"`
	ExitCountry  string  `json:"exitCountry"`
	EntryCountry string  `json:"entryCountry,omitempty"`
	City         string  `json:"city"`
	Tier         int     `json:"tier"`
	Load         int     `json:"load"`
	Score        float64 `json:"score,omitempty"`
	Status       int     `json:"status"`
	EntryIP      string  `json:"entryIp"`
	PublicKey    string  `json:"publicKey"`
	PingMs       int     `json:"pingMs,omitempty"`
}

// ProtonTunnelRecord связывает созданный туннель роутера с ProtonVPN.
type ProtonTunnelRecord struct {
	TunnelMode     TargetMode `json:"tunnelMode"`
	TunnelID       string     `json:"tunnelId"`
	Source         string     `json:"source,omitempty"` // "free" | "custom"
	CustomConfigID string     `json:"customConfigId,omitempty"`
	PublicKey      string     `json:"publicKey,omitempty"`
	ServerID       string     `json:"serverId,omitempty"`
	ServerName     string     `json:"serverName,omitempty"`
	ExitCountry    string     `json:"exitCountry,omitempty"`
	Port           int        `json:"port,omitempty"`
	Protocol       string     `json:"protocol,omitempty"`
}

// ProtonState — снимок состояния ProtonVPN для UI.
type ProtonState struct {
	Account           *ProtonAccount       `json:"account"`
	AccountUnreadable bool                 `json:"accountUnreadable,omitempty"`
	Servers           []ProtonServer       `json:"servers"`
	ServersUpdatedAt  time.Time            `json:"serversUpdatedAt,omitzero"`
	PingIface         string               `json:"pingIface,omitempty"`
	PingAt            time.Time            `json:"pingAt,omitzero"`
	CustomConfigs     []ProtonCustomConfig `json:"customConfigs"`
	CustomUnreadable  bool                 `json:"customUnreadable,omitempty"`
	Ports             []int                `json:"ports"`
}

// ProtonConnectRequest — параметры подключения или обновления списка серверов ProtonVPN.
type ProtonConnectRequest struct {
	Ifname string `json:"ifname,omitempty"`
}

// ProtonApplyRequest — создание или переключение сервера ProtonVPN.
type ProtonApplyRequest struct {
	Action          string     `json:"action"`           // "create" | "swap"
	Source          string     `json:"source,omitempty"` // "" | "free" | "custom"
	CustomConfigID  string     `json:"customConfigId,omitempty"`
	ServerID        string     `json:"serverId,omitempty"`
	ServerName      string     `json:"serverName,omitempty"`
	ExitCountry     string     `json:"exitCountry,omitempty"`
	Endpoint        string     `json:"endpoint,omitempty"`
	PeerPublicKey   string     `json:"peerPublicKey,omitempty"`
	Port            int        `json:"port,omitempty"`
	Mode            TargetMode `json:"mode"`
	TargetID        string     `json:"targetId,omitempty"`
	Name            string     `json:"name,omitempty"`
	Protocol        string     `json:"protocol,omitempty"`
	ViaMode         TargetMode `json:"viaMode,omitempty"`
	ViaID           string     `json:"viaId,omitempty"`
	Ifname          string     `json:"ifname,omitempty"`
	AWG             *AWGParams `json:"awg,omitempty"`
	EnableAutopilot bool       `json:"enableAutopilot"`
	Filters         *Filters   `json:"filters,omitempty"`
}

// ProtonExportRequest — экспорт .conf для выбранного сервера ProtonVPN.
type ProtonExportRequest struct {
	Source         string     `json:"source,omitempty"` // "" | "free" | "custom"
	CustomConfigID string     `json:"customConfigId,omitempty"`
	ServerID       string     `json:"serverId,omitempty"`
	ServerName     string     `json:"serverName,omitempty"`
	Endpoint       string     `json:"endpoint,omitempty"`
	PeerPublicKey  string     `json:"peerPublicKey,omitempty"`
	Port           int        `json:"port,omitempty"`
	Protocol       string     `json:"protocol,omitempty"`
	MTU            int        `json:"mtu,omitempty"`
	AWG            *AWGParams `json:"awg,omitempty"`
}

// GenerateProtonKeyPair создаёт Ed25519-ключ (PEM SPKI для сертификата ProtonVPN)
// и производный X25519 WireGuard ключ (RFC 8032 SHA-512 clamping, совместимо с клиентом Proton).
func GenerateProtonKeyPair() (privB64, pubB64, edPEM string, err error) {
	seed := make([]byte, ed25519.SeedSize)
	if _, err := rand.Read(seed); err != nil {
		return "", "", "", err
	}
	edPriv := ed25519.NewKeyFromSeed(seed)
	edPub, ok := edPriv.Public().(ed25519.PublicKey)
	if !ok || len(edPub) != ed25519.PublicKeySize {
		return "", "", "", errors.New("не удалось получить публичный ключ Ed25519")
	}
	spkiHeader := []byte{0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00}
	der := make([]byte, 0, len(spkiHeader)+len(edPub))
	der = append(der, spkiHeader...)
	der = append(der, edPub...)
	edPEM = string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: der}))

	sum := sha512.Sum512(seed)
	wgPriv := make([]byte, 32)
	copy(wgPriv, sum[:32])
	wgPriv[0] &= 248
	wgPriv[31] &= 127
	wgPriv[31] |= 64

	k, err := ecdh.X25519().NewPrivateKey(wgPriv)
	if err != nil {
		return "", "", "", err
	}
	return base64.StdEncoding.EncodeToString(k.Bytes()),
		base64.StdEncoding.EncodeToString(k.PublicKey().Bytes()),
		edPEM,
		nil
}

type protonErrorEnvelope struct {
	OK    bool   `json:"ok"`
	Error string `json:"error,omitempty"`
}

type protonAPIStatusError struct {
	Code int
	Body string
}

func (e *protonAPIStatusError) Error() string {
	return fmt.Sprintf("Proton API: HTTP %d: %s", e.Code, e.Body)
}

func isProtonSessionError(code int, msg string) bool {
	if code == http.StatusUnauthorized {
		return true
	}
	if code == http.StatusForbidden || code == http.StatusTooManyRequests || code >= 500 {
		return false
	}
	low := strings.ToLower(msg)
	return strings.Contains(low, "token") || strings.Contains(low, "session")
}

func shouldRetryProtonSameTransport(err error) bool {
	var se *protonAPIStatusError
	if errors.As(err, &se) {
		return se.Code == http.StatusBadGateway || se.Code == http.StatusServiceUnavailable || se.Code == http.StatusGatewayTimeout
	}
	return false
}

func shouldRetryProtonFallback(err error) bool {
	if err == nil || errors.Is(err, context.Canceled) || errors.Is(err, ErrProtonSessionInvalid) {
		return false
	}
	var se *protonAPIStatusError
	if errors.As(err, &se) {
		return se.Code == http.StatusForbidden || se.Code == http.StatusTooManyRequests || se.Code >= 500
	}
	return shouldRetryFallback(err)
}

func protonAPIDo(ctx context.Context, c *http.Client, endpoint string, body any, out any) error {
	var rawBody []byte
	if body != nil {
		var err error
		rawBody, err = json.Marshal(body)
		if err != nil {
			return err
		}
	} else {
		rawBody = []byte("{}")
	}

	var lastErr error
	for attempt := 0; attempt < 2; attempt++ {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		err := protonAPIDoOnce(ctx, c, endpoint, rawBody, out)
		if err == nil {
			return nil
		}
		lastErr = err
		if !shouldRetryProtonSameTransport(err) {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(300 * time.Millisecond):
		}
	}
	return lastErr
}

func protonAPIDoOnce(ctx context.Context, c *http.Client, endpoint string, rawBody []byte, out any) error {
	if c == nil {
		return errors.New("Proton API: HTTP-клиент не настроен")
	}
	rctx, cancel := context.WithTimeout(ctx, protonReqTimeout)
	defer cancel()
	req, err := http.NewRequestWithContext(rctx, http.MethodPost, protonAPIBase+endpoint, bytes.NewReader(rawBody))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json")
	req.Header.Set("Origin", protonOrigin)
	req.Header.Set("Referer", protonOrigin+"/")
	client := *c
	client.CheckRedirect = func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}
	resp, err := client.Do(req)
	if err != nil {
		return fmt.Errorf("Proton API: %w", err)
	}
	defer resp.Body.Close()
	data, err := io.ReadAll(io.LimitReader(resp.Body, protonMaxBody))
	if err != nil {
		return fmt.Errorf("Proton API: чтение ответа: %w", err)
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		msg := strings.TrimSpace(string(data))
		if len(msg) > 300 {
			msg = msg[:300]
		}
		if isProtonSessionError(resp.StatusCode, msg) {
			return fmt.Errorf("%w: HTTP %d: %s", ErrProtonSessionInvalid, resp.StatusCode, msg)
		}
		return &protonAPIStatusError{Code: resp.StatusCode, Body: msg}
	}
	var env protonErrorEnvelope
	if err := json.Unmarshal(data, &env); err != nil {
		return fmt.Errorf("Proton API: разбор ответа: %w", err)
	}
	if !env.OK {
		msg := strings.TrimSpace(env.Error)
		if msg == "" {
			msg = "неизвестная ошибка API Proton"
		}
		if isProtonSessionError(resp.StatusCode, msg) {
			return fmt.Errorf("%w: %s", ErrProtonSessionInvalid, msg)
		}
		return errors.New("Proton API: " + msg)
	}
	if out != nil {
		if err := json.Unmarshal(data, out); err != nil {
			return fmt.Errorf("Proton API: разбор данных: %w", err)
		}
	}
	return nil
}

// ProtonCreateSession создаёт временную сессию ProtonVPN Free через warp-api.cfd.
func ProtonCreateSession(ctx context.Context, c *http.Client) (json.RawMessage, string, error) {
	var resp struct {
		Session json.RawMessage `json:"session"`
	}
	if err := protonAPIDo(ctx, c, "/api/proton/session", map[string]any{}, &resp); err != nil {
		return nil, "", err
	}
	if len(resp.Session) == 0 || string(resp.Session) == "null" {
		return nil, "", errors.New("Proton API: пустая сессия")
	}
	var meta struct {
		UID string `json:"uid"`
	}
	_ = json.Unmarshal(resp.Session, &meta)
	return resp.Session, strings.TrimSpace(meta.UID), nil
}

// ProtonRegisterCertificate регистрирует клиентский Ed25519-ключ на сервере сертификатов ProtonVPN.
func ProtonRegisterCertificate(ctx context.Context, c *http.Client, session json.RawMessage, edPEM string) (exp, refresh time.Time, updatedSession json.RawMessage, err error) {
	var resp struct {
		Certificate struct {
			ExpirationTime int64 `json:"expirationTime"`
			RefreshTime    int64 `json:"refreshTime"`
		} `json:"certificate"`
		Session json.RawMessage `json:"session"`
	}
	body := map[string]any{
		"session":         json.RawMessage(session),
		"clientPublicKey": edPEM,
		"persistent":      true,
	}
	if err := protonAPIDo(ctx, c, "/api/proton/certificate", body, &resp); err != nil {
		return time.Time{}, time.Time{}, nil, err
	}
	if resp.Certificate.ExpirationTime > 0 {
		exp = time.Unix(resp.Certificate.ExpirationTime, 0).UTC()
	}
	if resp.Certificate.RefreshTime > 0 {
		refresh = time.Unix(resp.Certificate.RefreshTime, 0).UTC()
	}
	updatedSession = resp.Session
	if len(updatedSession) == 0 || string(updatedSession) == "null" {
		updatedSession = session
	}
	return exp, refresh, updatedSession, nil
}

// ProtonFetchServers запрашивает список бесплатных серверов ProtonVPN и отбирает валидные.
func ProtonFetchServers(ctx context.Context, c *http.Client, session json.RawMessage) ([]ProtonServer, error) {
	var resp struct {
		Servers []ProtonServer `json:"servers"`
	}
	if err := protonAPIDo(ctx, c, "/api/proton/servers", map[string]any{"session": json.RawMessage(session)}, &resp); err != nil {
		return nil, err
	}
	out := make([]ProtonServer, 0, len(resp.Servers))
	seenID := make(map[string]bool, len(resp.Servers))
	for _, srv := range resp.Servers {
		srv.ID = strings.TrimSpace(srv.ID)
		srv.Name = strings.TrimSpace(srv.Name)
		srv.ExitCountry = strings.ToUpper(strings.TrimSpace(srv.ExitCountry))
		srv.EntryCountry = strings.ToUpper(strings.TrimSpace(srv.EntryCountry))
		srv.City = strings.TrimSpace(srv.City)
		srv.EntryIP = strings.TrimSpace(srv.EntryIP)
		srv.PublicKey = strings.TrimSpace(srv.PublicKey)
		srv.PingMs = 0
		if srv.EntryIP == "" || srv.PublicKey == "" {
			continue
		}
		if ip, err := netip.ParseAddr(srv.EntryIP); err != nil || !ip.Is4() {
			continue
		}
		if strings.ContainsAny(srv.PublicKey, "\r\n") {
			continue
		}
		canonKey, ok := canonicalBase64(srv.PublicKey, 32)
		if !ok {
			continue
		}
		srv.PublicKey = canonKey
		if srv.ID == "" {
			if srv.Name != "" {
				srv.ID = srv.EntryIP + ":" + srv.Name
			} else {
				srv.ID = srv.EntryIP + ":" + srv.PublicKey[:8]
			}
		}
		if seenID[srv.ID] {
			continue
		}
		seenID[srv.ID] = true
		out = append(out, srv)
	}
	sortProtonServers(out)
	return out, nil
}

func protonLoadPenalty(load int) int {
	if load < 0 {
		load = 0
	}
	if load > 100 {
		load = 100
	}
	if load <= 75 {
		return load / 5
	}
	if load < 95 {
		return 15 + (load - 75)
	}
	return 35 + (load-95)*10
}

func protonServerScore(s ProtonServer) int {
	return s.PingMs + protonLoadPenalty(s.Load)
}

func sortProtonServers(list []ProtonServer) {
	sort.SliceStable(list, func(i, j int) bool {
		if list[i].Status != list[j].Status {
			return list[i].Status > list[j].Status
		}
		hasPingI := list[i].PingMs > 0
		hasPingJ := list[j].PingMs > 0
		if hasPingI != hasPingJ {
			return hasPingI
		}
		if hasPingI {
			si, sj := protonServerScore(list[i]), protonServerScore(list[j])
			if si != sj {
				return si < sj
			}
			if list[i].PingMs != list[j].PingMs {
				return list[i].PingMs < list[j].PingMs
			}
		}
		if list[i].Load != list[j].Load {
			return list[i].Load < list[j].Load
		}
		if list[i].ExitCountry != list[j].ExitCountry {
			return list[i].ExitCountry < list[j].ExitCountry
		}
		return list[i].Name < list[j].Name
	})
}

func applyProtonPingMap(list []ProtonServer, pings map[string]int) int {
	matched := 0
	for i := range list {
		if list[i].Status == 0 {
			list[i].PingMs = 0
			continue
		}
		if ms := pings[list[i].EntryIP]; ms > 0 {
			list[i].PingMs = ms
			matched++
		} else {
			list[i].PingMs = 0
		}
	}
	return matched
}

func hasMeasuredProtonServer(list []ProtonServer) bool {
	for _, srv := range list {
		if srv.Status != 0 && srv.PingMs > 0 {
			return true
		}
	}
	return false
}

// preferProtonMaxRTT поднимает кандидатов с измеренным пингом <= maxRTTMs в начало
// списка (сохраняя порядок рейтинга), оставляя остальных как резерв на случай,
// если ICMP недоступен или все узлы временно превышают порог.
func preferProtonMaxRTT(candidates []ProtonServer, maxRTTMs int) []ProtonServer {
	if maxRTTMs <= 0 || len(candidates) <= 1 {
		return candidates
	}
	within := make([]ProtonServer, 0, len(candidates))
	rest := make([]ProtonServer, 0, len(candidates))
	for _, srv := range candidates {
		if srv.PingMs > 0 && srv.PingMs <= maxRTTMs {
			within = append(within, srv)
		} else {
			rest = append(rest, srv)
		}
	}
	if len(within) == 0 || len(rest) == 0 {
		return candidates
	}
	return append(within, rest...)
}

func validProtonPort(port int) int {
	if port <= 0 || port > 65535 {
		return ProtonDefaultPort
	}
	return port
}

func endpointPortInt(ep string) int {
	_, portStr, err := net.SplitHostPort(strings.TrimSpace(ep))
	if err != nil {
		return 0
	}
	p, err := strconv.Atoi(portStr)
	if err != nil || p <= 0 || p > 65535 {
		return 0
	}
	return p
}

// BuildProtonConf собирает .conf для туннеля ProtonVPN с необязательной обфускацией AWG.
func BuildProtonConf(acct *ProtonAccount, peerPubKey, endpoint string, awg AWGParams, protocol string, opts ConfOptions) string {
	addr := ProtonDefaultIPv4
	dns := ProtonDefaultDNS
	priv := ""
	if acct != nil {
		if strings.TrimSpace(acct.AddressV4) != "" {
			addr = acct.AddressV4
		}
		if strings.TrimSpace(acct.DNSV4) != "" {
			dns = acct.DNSV4
		}
		priv = acct.PrivateKey
	}
	return buildPeerConf(priv, addr, dns, peerPubKey, endpoint, awg, protocol, opts)
}

func (s *Service) protonState() ProtonState {
	ports := append([]int(nil), ProtonPorts...)
	if s == nil || s.d.Store == nil {
		return ProtonState{Servers: []ProtonServer{}, CustomConfigs: []ProtonCustomConfig{}, Ports: ports}
	}
	servers, updatedAt, pingIface, pingAt := s.d.Store.ProtonServersWithPing()
	if servers == nil {
		servers = []ProtonServer{}
	}
	customs := s.d.Store.ProtonCustomConfigs()
	if customs == nil {
		customs = []ProtonCustomConfig{}
	}
	return ProtonState{
		Account:           s.d.Store.ProtonAccount(),
		AccountUnreadable: s.d.Store.ProtonAccountUnreadable(),
		Servers:           servers,
		ServersUpdatedAt:  updatedAt,
		PingIface:         pingIface,
		PingAt:            pingAt,
		CustomConfigs:     customs,
		CustomUnreadable:  s.d.Store.ProtonCustomUnreadable(),
		Ports:             ports,
	}
}

func closeFallbackClient(c FallbackClient) {
	if c.Close != nil {
		c.Close()
	} else if c.Client != nil {
		c.Client.CloseIdleConnections()
	}
}

func (s *Service) primaryProtonClients(ctx context.Context, preferredIface, excludeIface string) ([]FallbackClient, map[string]bool) {
	var out []FallbackClient
	tried := map[string]bool{}
	excludeIface = sanitizeIfaceName(excludeIface)
	if excludeIface != "" {
		tried[excludeIface] = true
	}
	addHTTP := func(iface string) {
		if s.d.HTTP == nil {
			return
		}
		if iface != "" {
			if tried[iface] {
				return
			}
			tried[iface] = true
		}
		if hc, err := s.d.HTTP(iface); err == nil && hc != nil {
			out = append(out, FallbackClient{Client: hc, Close: hc.CloseIdleConnections, Iface: iface})
		}
	}
	preferredIface = sanitizeIfaceName(preferredIface)
	if preferredIface != "" && !tried[preferredIface] {
		addHTTP(preferredIface)
	} else {
		scanIface := s.resolveScanIface(ctx, "")
		if scanIface != "" && tried[scanIface] {
			// Исключённый интерфейс (например, сломанный целевой Proton-туннель)
			// совпадает с Config.ScanInterface: идём по основному маршруту вместо петли.
			scanIface = ""
		}
		addHTTP(scanIface)
	}
	return out, tried
}

func (s *Service) doProtonOp(ctx context.Context, preferredIface string, fn func(*http.Client) error) error {
	_, err := s.doProtonOpWithIface(ctx, preferredIface, "", fn)
	return err
}

func (s *Service) doProtonOpExcluding(ctx context.Context, preferredIface, excludeIface string, fn func(*http.Client) error) error {
	_, err := s.doProtonOpWithIface(ctx, preferredIface, excludeIface, fn)
	return err
}

func (s *Service) doProtonOpWithIface(ctx context.Context, preferredIface, excludeIface string, fn func(*http.Client) error) (string, error) {
	primary, triedIfaces := s.primaryProtonClients(ctx, preferredIface, excludeIface)
	defer func() {
		for _, c := range primary {
			closeFallbackClient(c)
		}
	}()

	var firstErr error
	ranAny := false
	for _, c := range primary {
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		ranAny = true
		err := fn(c.Client)
		if err == nil {
			return sanitizeIfaceName(c.Iface), nil
		}
		if !shouldRetryProtonFallback(err) {
			return "", err
		}
		if firstErr == nil {
			firstErr = err
		}
	}

	var fallbacks []FallbackClient
	if s.d.ProtonHTTPFallbacks != nil {
		fallbacks = s.d.ProtonHTTPFallbacks(ctx)
	} else if s.d.HTTPFallbacks != nil {
		fallbacks = s.d.HTTPFallbacks(ctx)
	}
	defer func() {
		for _, fb := range fallbacks {
			closeFallbackClient(fb)
		}
	}()

	for _, fb := range fallbacks {
		if fb.Client == nil {
			continue
		}
		if iface := sanitizeIfaceName(fb.Iface); iface != "" {
			if triedIfaces[iface] {
				continue
			}
			triedIfaces[iface] = true
		}
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		ranAny = true
		err := fn(fb.Client)
		if err == nil {
			return sanitizeIfaceName(fb.Iface), nil
		}
		if !shouldRetryProtonFallback(err) {
			return "", err
		}
		if firstErr == nil {
			firstErr = err
		}
	}
	if !ranAny {
		return "", errors.New("HTTP-клиент не настроен")
	}
	if firstErr != nil {
		return "", fmt.Errorf("%w: %w", ErrProtonAPIUnavailable, firstErr)
	}
	return "", nil
}

// resolveDirectProtonProbeIface выбирает интерфейс для замера пинга прямого
// (не каскадного) Proton-туннеля: принимает только живые WAN-маршруты (пропуская
// VPN/WARP, удалённые интерфейсы и упавшие резервные WAN) и падает на основной WAN.
func (s *Service) resolveDirectProtonProbeIface(ctx context.Context, preferredIface, excludeIface string) string {
	excl := sanitizeIfaceName(excludeIface)
	pref := sanitizeIfaceName(preferredIface)
	scan := sanitizeIfaceName(s.d.Store.Config().ScanInterface)

	var (
		routesLoaded bool
		routes       []RouteRef
		hasWANRoutes bool
		hasUpWAN     bool
		tunnelsOnce  bool
		tunnelIfaces map[string]bool
	)
	isUsableWAN := func(iface string) bool {
		if iface == "" || iface == excl {
			return false
		}
		if !routesLoaded {
			routesLoaded = true
			if s.d.Routes != nil {
				routes = s.d.Routes(ctx)
				for _, r := range routes {
					if r.Kind == "wan" {
						hasWANRoutes = true
						if r.Up {
							hasUpWAN = true
						}
					}
				}
			}
		}
		if hasWANRoutes {
			for _, r := range routes {
				if r.Name == iface && r.Kind == "wan" {
					return !hasUpWAN || r.Up
				}
			}
			return false
		}
		if !tunnelsOnce {
			tunnelsOnce = true
			tunnelIfaces = map[string]bool{}
			if s.d.Tunnels != nil {
				if list, err := s.d.Tunnels.List(ctx); err == nil {
					for _, t := range list {
						if t.Iface != "" {
							tunnelIfaces[t.Iface] = true
						}
					}
				}
			}
		}
		return !tunnelIfaces[iface]
	}

	if pref != "" && isUsableWAN(pref) {
		return pref
	}
	if scan != "" && scan != pref && isUsableWAN(scan) {
		return scan
	}
	wan, _ := s.d.WAN(ctx)
	if w := sanitizeIfaceName(wan); w != "" && w != excl {
		return w
	}
	return ""
}

func (s *Service) resolveProtonProbeIface(ctx context.Context, preferredIface, excludeIface string) string {
	excl := sanitizeIfaceName(excludeIface)
	if pref := sanitizeIfaceName(preferredIface); pref != "" && pref != excl {
		return pref
	}
	if scan := sanitizeIfaceName(s.d.Store.Config().ScanInterface); scan != "" && scan != excl {
		return scan
	}
	wan, _ := s.d.WAN(ctx)
	if w := sanitizeIfaceName(wan); w != "" && w != excl {
		return w
	}
	return ""
}

func (s *Service) probeProtonIPs(ctx context.Context, probeIface string, servers []ProtonServer) (map[string]int, error) {
	if s.d.ProtonPinger == nil {
		return nil, nil
	}
	ips := make([]string, 0, len(servers))
	seen := make(map[string]bool, len(servers))
	for _, srv := range servers {
		if srv.Status == 0 || srv.EntryIP == "" || seen[srv.EntryIP] {
			continue
		}
		seen[srv.EntryIP] = true
		ips = append(ips, srv.EntryIP)
	}
	if len(ips) == 0 {
		return map[string]int{}, nil
	}
	pctx, cancel := context.WithTimeout(ctx, protonPingTimeout)
	defer cancel()
	pings, err := s.d.ProtonPinger(pctx, sanitizeIfaceName(probeIface), ips)
	if err != nil && errors.Is(err, context.DeadlineExceeded) && ctx.Err() == nil {
		// Внутренний дедлайн замера истёк без ответов при живом контексте запроса —
		// трактуем как 0 ответов, чтобы не отдавать сырое "context deadline exceeded".
		return map[string]int{}, nil
	}
	return pings, err
}

func (s *Service) probeAndSortProtonBestEffort(ctx context.Context, preferredIface, usedIface, excludeIface string, servers []ProtonServer) (pingIface string, pingAt time.Time) {
	if s.d.ProtonPinger == nil || len(servers) == 0 || ctx.Err() != nil {
		return "", time.Time{}
	}
	excl := sanitizeIfaceName(excludeIface)
	used := sanitizeIfaceName(usedIface)
	primary := sanitizeIfaceName(preferredIface)
	if primary == "" || primary == excl {
		if used != "" && used != excl {
			primary = used
		} else {
			primary = s.resolveProtonProbeIface(ctx, "", excl)
		}
	}
	candidates := []string{primary}
	if used != "" && used != excl && used != primary {
		candidates = append(candidates, used)
	}
	var lastErr error
	for _, iface := range candidates {
		if ctx.Err() != nil {
			return "", time.Time{}
		}
		pings, err := s.probeProtonIPs(ctx, iface, servers)
		if err != nil {
			lastErr = err
			continue
		}
		if len(pings) == 0 {
			continue
		}
		if applyProtonPingMap(servers, pings) > 0 {
			sortProtonServers(servers)
			return iface, s.d.Now()
		}
	}
	if lastErr != nil && ctx.Err() == nil {
		s.logWarn("ping", "proton", "Не удалось замерить пинг серверов ProtonVPN: "+lastErr.Error())
	}
	return "", time.Time{}
}

func protonPingFresh(now, pingAt time.Time, pingIface, targetIface string) bool {
	if pingAt.IsZero() || sanitizeIfaceName(pingIface) != sanitizeIfaceName(targetIface) {
		return false
	}
	age := now.Sub(pingAt)
	return age >= 0 && age < protonPingCacheTTL
}

func (s *Service) maybeProbeProtonCandidates(ctx context.Context, candidates []ProtonServer, probeIface string, persistFull bool, serversAt time.Time, storedPingIface string, storedPingAt time.Time) []ProtonServer {
	out := append([]ProtonServer(nil), candidates...)
	probeIface = sanitizeIfaceName(probeIface)
	storedPingIface = sanitizeIfaceName(storedPingIface)
	sameIface := storedPingIface == probeIface
	if protonPingFresh(s.d.Now(), storedPingAt, storedPingIface, probeIface) && hasMeasuredProtonServer(out) {
		sortProtonServers(out)
		return out
	}
	if !sameIface {
		for i := range out {
			out[i].PingMs = 0
		}
	}
	if s.d.ProtonPinger != nil && len(out) > 0 && ctx.Err() == nil {
		pings, err := s.probeProtonIPs(ctx, probeIface, out)
		if err == nil && len(pings) > 0 {
			probed := append([]ProtonServer(nil), out...)
			if applyProtonPingMap(probed, pings) > 0 {
				out = probed
				if persistFull {
					_, _ = s.d.Store.ApplyProtonPings(pings, probeIface, s.d.Now(), serversAt)
				}
			}
		}
	}
	sortProtonServers(out)
	return out
}

// ProtonPingServers измеряет ICMP RTT до кэшированных серверов ProtonVPN через выбранный маршрут,
// пересортировывает кэш по рейтингу (пинг + нагрузка) и возвращает обновлённый снимок.
func (s *Service) ProtonPingServers(ctx context.Context, preferredIface string) (ProtonState, error) {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if s.d.Store.Frozen != nil && s.d.Store.Frozen() {
		return ProtonState{}, ErrFrozen
	}
	if s.d.Store.ProtonAccount() == nil {
		return ProtonState{}, ErrNoProtonAccount
	}
	servers, serversAt, _, _ := s.d.Store.ProtonServersWithPing()
	if len(servers) == 0 {
		return ProtonState{}, ErrProtonServerNotFound
	}
	if s.d.ProtonPinger == nil {
		return ProtonState{}, errors.New("ICMP-пингер недоступен")
	}
	probeIface := s.resolveProtonProbeIface(ctx, preferredIface, "")
	pings, err := s.probeProtonIPs(ctx, probeIface, servers)
	if err != nil {
		return ProtonState{}, err
	}
	matched := applyProtonPingMap(servers, pings)
	if matched == 0 {
		routeHint := ""
		if probeIface != "" {
			routeHint = " (" + probeIface + ")"
		}
		return ProtonState{}, fmt.Errorf("ни один сервер ProtonVPN не ответил на ICMP-пинг%s", routeHint)
	}
	now := s.d.Now()
	if _, err := s.d.Store.ApplyProtonPings(pings, probeIface, now, serversAt); err != nil {
		return ProtonState{}, err
	}
	routeLabel := probeIface
	if routeLabel == "" {
		routeLabel = "default"
	}
	s.logInfo("ping", "proton", fmt.Sprintf("Замерен пинг %d серверов ProtonVPN (%s)", matched, routeLabel))
	return s.protonState(), nil
}

// ProtonConnect подключает (или восстанавливает) временный аккаунт ProtonVPN Free и загружает серверы.
func (s *Service) ProtonConnect(ctx context.Context, preferredIface string) (ProtonState, error) {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if s.d.Store.Frozen != nil && s.d.Store.Frozen() {
		return ProtonState{}, ErrFrozen
	}
	now := s.d.Now()
	acct := s.d.Store.ProtonAccount()
	if acct != nil && acct.CertValid(now) {
		_, err := s.refreshProtonServersLocked(ctx, acct, preferredIface)
		if err == nil {
			return s.protonState(), nil
		}
		if !errors.Is(err, ErrProtonSessionInvalid) {
			return ProtonState{}, err
		}
	}
	if _, err := s.provisionProtonAccountLocked(ctx, preferredIface); err != nil {
		return ProtonState{}, err
	}
	return s.protonState(), nil
}

// ProtonReissue принудительно создаёт новую ключевую пару и сертификат ProtonVPN Free.
func (s *Service) ProtonReissue(ctx context.Context, preferredIface string) (ProtonState, error) {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if s.d.Store.Frozen != nil && s.d.Store.Frozen() {
		return ProtonState{}, ErrFrozen
	}
	if _, err := s.provisionProtonAccountLocked(ctx, preferredIface); err != nil {
		return ProtonState{}, err
	}
	return s.protonState(), nil
}

// ProtonRefreshServers обновляет список серверов ProtonVPN (при истечении 24ч сессии перевыпускает сессию автоматически, сохраняя 1-летний сертификат).
func (s *Service) ProtonRefreshServers(ctx context.Context, preferredIface string) (ProtonState, error) {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if s.d.Store.Frozen != nil && s.d.Store.Frozen() {
		return ProtonState{}, ErrFrozen
	}
	acct := s.d.Store.ProtonAccount()
	if acct == nil || !acct.CertValid(s.d.Now()) {
		if _, err := s.provisionProtonAccountLocked(ctx, preferredIface); err != nil {
			return ProtonState{}, err
		}
		return s.protonState(), nil
	}
	if _, err := s.refreshProtonServersLocked(ctx, acct, preferredIface); err != nil {
		return ProtonState{}, err
	}
	return s.protonState(), nil
}

// ProtonDeleteAccount удаляет сохранённые ключи и кэш серверов ProtonVPN.
func (s *Service) ProtonDeleteAccount() error {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if s.d.Store.Frozen != nil && s.d.Store.Frozen() {
		return ErrFrozen
	}
	if err := s.d.Store.SetProtonAccount(nil); err != nil {
		return err
	}
	if err := s.d.Store.SetProtonServers(nil, time.Time{}); err != nil {
		return err
	}
	s.logInfo("delete", "proton", "Учётная запись ProtonVPN удалена")
	return nil
}

func (s *Service) provisionProtonAccountLocked(ctx context.Context, preferredIface string) (*ProtonAccount, error) {
	privB64, pubB64, edPEM, err := GenerateProtonKeyPair()
	if err != nil {
		return nil, err
	}
	now := s.d.Now()
	var (
		sess    json.RawMessage
		uid     string
		exp     time.Time
		refresh time.Time
		servers []ProtonServer
	)
	usedIface, err := s.doProtonOpWithIface(ctx, preferredIface, "", func(hc *http.Client) error {
		var e error
		sess, uid, e = ProtonCreateSession(ctx, hc)
		if e != nil {
			return e
		}
		exp, refresh, sess, e = ProtonRegisterCertificate(ctx, hc, sess, edPEM)
		if e != nil {
			return e
		}
		servers, e = ProtonFetchServers(ctx, hc, sess)
		return e
	})
	if err != nil {
		return nil, err
	}
	if uid == "" {
		uid = pubB64[:min(12, len(pubB64))]
	}
	acct := &ProtonAccount{
		ID:               uid,
		PrivateKey:       privB64,
		PublicKey:        pubB64,
		AddressV4:        ProtonDefaultIPv4,
		DNSV4:            ProtonDefaultDNS,
		Session:          sess,
		SessionCreatedAt: now,
		CertExpiration:   exp,
		CertRefresh:      refresh,
		CreatedAt:        now,
	}
	if err := s.d.Store.SetProtonAccount(acct); err != nil {
		return nil, err
	}
	pingIface, pingAt := s.probeAndSortProtonBestEffort(ctx, preferredIface, usedIface, "", servers)
	if err := s.d.Store.SetProtonServersWithPing(servers, now, pingIface, pingAt); err != nil {
		return nil, err
	}
	s.logInfo("register", "proton", fmt.Sprintf("Подключена сессия ProtonVPN Free (%d серверов)", len(servers)))
	return acct, nil
}

type protonServersSnapshot struct {
	servers   []ProtonServer
	updatedAt time.Time
	pingIface string
	pingAt    time.Time
}

func (s *Service) refreshProtonServersLocked(ctx context.Context, acct *ProtonAccount, preferredIface string) ([]ProtonServer, error) {
	snap, err := s.refreshProtonServersSnapshotLockedExcluding(ctx, acct, preferredIface, "")
	return snap.servers, err
}

func (s *Service) refreshProtonServersSnapshotLockedExcluding(ctx context.Context, acct *ProtonAccount, preferredIface, excludeIface string) (protonServersSnapshot, error) {
	now := s.d.Now()
	var servers []ProtonServer
	if acct.SessionFresh(now) {
		usedIface, err := s.doProtonOpWithIface(ctx, preferredIface, excludeIface, func(hc *http.Client) error {
			var e error
			servers, e = ProtonFetchServers(ctx, hc, acct.Session)
			return e
		})
		if err == nil {
			pingIface, pingAt := s.probeAndSortProtonBestEffort(ctx, preferredIface, usedIface, excludeIface, servers)
			if serr := s.d.Store.SetProtonServersWithPing(servers, now, pingIface, pingAt); serr != nil {
				return protonServersSnapshot{}, serr
			}
			return protonServersSnapshot{
				servers:   servers,
				updatedAt: now,
				pingIface: pingIface,
				pingAt:    pingAt,
			}, nil
		}
		if !errors.Is(err, ErrProtonSessionInvalid) {
			return protonServersSnapshot{}, err
		}
	}
	// Сессия старше 23 ч или отклонена сервером — обновляем сессию и забираем свежий список серверов,
	// сохраняя действующий 1-летний WireGuard-сертификат и приватный ключ.
	var newSess json.RawMessage
	usedIface, err := s.doProtonOpWithIface(ctx, preferredIface, excludeIface, func(hc *http.Client) error {
		var e error
		newSess, _, e = ProtonCreateSession(ctx, hc)
		if e != nil {
			return e
		}
		servers, e = ProtonFetchServers(ctx, hc, newSess)
		return e
	})
	if err != nil {
		return protonServersSnapshot{}, err
	}
	updated := cloneProtonAccount(acct)
	updated.Session = newSess
	updated.SessionCreatedAt = now
	if err := s.d.Store.SetProtonAccount(updated); err != nil {
		return protonServersSnapshot{}, err
	}
	pingIface, pingAt := s.probeAndSortProtonBestEffort(ctx, preferredIface, usedIface, excludeIface, servers)
	if err := s.d.Store.SetProtonServersWithPing(servers, now, pingIface, pingAt); err != nil {
		return protonServersSnapshot{}, err
	}
	return protonServersSnapshot{
		servers:   servers,
		updatedAt: now,
		pingIface: pingIface,
		pingAt:    pingAt,
	}, nil
}

func (s *Service) ensureProtonServersSnapshotExcluding(ctx context.Context, preferredIface, excludeIface string, maxAge time.Duration) (protonServersSnapshot, error) {
	servers, at, pingIface, pingAt := s.d.Store.ProtonServersWithPing()
	if len(servers) > 0 && (maxAge <= 0 || s.d.Now().Sub(at) < maxAge) {
		return protonServersSnapshot{servers: servers, updatedAt: at, pingIface: pingIface, pingAt: pingAt}, nil
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	servers, at, pingIface, pingAt = s.d.Store.ProtonServersWithPing()
	if len(servers) > 0 && (maxAge <= 0 || s.d.Now().Sub(at) < maxAge) {
		return protonServersSnapshot{servers: servers, updatedAt: at, pingIface: pingIface, pingAt: pingAt}, nil
	}
	acct := s.d.Store.ProtonAccount()
	if acct == nil || !acct.CertValid(s.d.Now()) {
		return protonServersSnapshot{}, ErrNoProtonAccount
	}
	fresh, err := s.refreshProtonServersSnapshotLockedExcluding(ctx, acct, preferredIface, excludeIface)
	if err != nil && len(servers) > 0 {
		// При временной недоступности warp-api.cfd не блокируем переключение по кэшу серверов.
		return protonServersSnapshot{servers: servers, updatedAt: at, pingIface: pingIface, pingAt: pingAt}, nil
	}
	return fresh, err
}

func filterProtonCandidates(servers []ProtonServer, allowedCountries []string, excludeEndpoints []string, preferredID string) []ProtonServer {
	excl := make(map[string]bool, len(excludeEndpoints))
	for _, ep := range excludeEndpoints {
		ep = strings.TrimSpace(ep)
		if ep != "" {
			excl[ep] = true
			if h := endpointHost(ep); h != "" {
				excl[h] = true
			}
		}
	}
	allowed := make(map[string]bool, len(allowedCountries))
	for _, cc := range allowedCountries {
		cc = strings.ToUpper(strings.TrimSpace(cc))
		if cc != "" {
			allowed[cc] = true
		}
	}
	var out []ProtonServer
	for _, srv := range servers {
		if preferredID != "" && srv.ID == preferredID {
			if !excl[srv.EntryIP] {
				out = append(out, srv)
			}
			continue
		}
		if srv.Status == 0 {
			continue
		}
		if len(allowed) > 0 && !allowed[strings.ToUpper(srv.ExitCountry)] {
			continue
		}
		if excl[srv.EntryIP] {
			continue
		}
		out = append(out, srv)
	}
	sortProtonServers(out)
	if preferredID != "" {
		for i := range out {
			if out[i].ID == preferredID {
				picked := out[i]
				copy(out[1:i+1], out[:i])
				out[0] = picked
				break
			}
		}
	}
	return out
}

func resolveProtonSourceForExport(req ProtonExportRequest, s *Service) string {
	switch strings.ToLower(strings.TrimSpace(req.Source)) {
	case ProtonSourceCustom:
		return ProtonSourceCustom
	case ProtonSourceFree:
		return ProtonSourceFree
	}
	if strings.TrimSpace(req.CustomConfigID) != "" {
		return ProtonSourceCustom
	}
	if acct := s.d.Store.ProtonAccount(); acct == nil || acct.PrivateKey == "" {
		if len(s.d.Store.ProtonCustomConfigs()) > 0 {
			return ProtonSourceCustom
		}
	}
	return ProtonSourceFree
}

func sanitizeProtonExportFilename(raw, fallback string) string {
	clean := strings.Map(func(r rune) rune {
		if (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9') || r == '-' || r == '_' {
			return r
		}
		if r == '#' || r == ' ' {
			return '_'
		}
		return -1
	}, strings.TrimSpace(raw))
	if clean == "" {
		return fallback
	}
	return clean
}

// ProtonExport формирует .conf для выбранного сервера или личного конфига ProtonVPN без создания туннеля.
func (s *Service) ProtonExport(_ context.Context, req ProtonExportRequest) (*ExportResult, error) {
	protocol := strings.ToLower(strings.TrimSpace(req.Protocol))
	if protocol != ProtocolWG {
		protocol = ProtocolAWG
	}
	mtu := req.MTU
	if mtu < 576 || mtu > 1500 {
		mtu = DefaultMTU
	}
	awg := s.awgForUse()
	if req.AWG != nil {
		var err error
		awg, err = validateOverrideAWG(*req.AWG)
		if err != nil {
			return nil, err
		}
	}
	confOpts := ConfOptions{
		MTU:            mtu,
		IncludeAWG3:    true,
		IncludeAWG31:   true,
		RangeKeepalive: true,
	}

	if resolveProtonSourceForExport(req, s) == ProtonSourceCustom {
		customs := s.d.Store.ProtonCustomConfigs()
		if len(customs) == 0 {
			return nil, ErrNoProtonCustomConfigs
		}
		var chosen *ProtonCustomConfig
		cid := strings.TrimSpace(req.CustomConfigID)
		if cid != "" {
			for i := range customs {
				if customs[i].ID == cid {
					chosen = &customs[i]
					break
				}
			}
			if chosen == nil {
				return nil, fmt.Errorf("%w: личный конфиг %s не найден", ErrNotFound, cid)
			}
		} else {
			chosen = &customs[0]
		}
		port := validProtonPort(chosen.Port)
		if req.Port > 0 {
			port = validProtonPort(req.Port)
		}
		endpoint := strings.TrimSpace(req.Endpoint)
		if endpoint == "" {
			endpoint = net.JoinHostPort(chosen.EntryIP, strconv.Itoa(port))
		} else if p := endpointPortInt(endpoint); p > 0 {
			port = p
		}
		if err := validEndpoint(endpoint); err != nil {
			return nil, err
		}
		content := BuildCustomProtonConf(*chosen, endpoint, awg, protocol, confOpts)
		label := chosen.Name
		if strings.TrimSpace(req.ServerName) != "" {
			label = req.ServerName
		}
		baseName := sanitizeProtonExportFilename(label, "proton-custom")
		return &ExportResult{
			Filename: fmt.Sprintf("%s-%d.conf", baseName, port),
			Content:  content,
		}, nil
	}

	acct := s.d.Store.ProtonAccount()
	if acct == nil || acct.PrivateKey == "" || !acct.CertValid(s.d.Now()) {
		return nil, ErrNoProtonAccount
	}
	port := validProtonPort(req.Port)
	if req.Endpoint != "" {
		if p := endpointPortInt(req.Endpoint); p > 0 {
			port = p
		}
	}
	peerKey := strings.TrimSpace(req.PeerPublicKey)
	endpoint := strings.TrimSpace(req.Endpoint)
	serverName := strings.TrimSpace(req.ServerName)

	if endpoint == "" || peerKey == "" {
		servers, _ := s.d.Store.ProtonServers()
		srvID := strings.TrimSpace(req.ServerID)
		var matched *ProtonServer
		for i := range servers {
			if srvID != "" && servers[i].ID == srvID {
				matched = &servers[i]
				break
			}
			if srvID == "" && servers[i].Status != 0 {
				matched = &servers[i]
				break
			}
		}
		if matched == nil {
			return nil, ErrProtonServerNotFound
		}
		endpoint = net.JoinHostPort(matched.EntryIP, strconv.Itoa(port))
		peerKey = matched.PublicKey
		if serverName == "" {
			serverName = matched.Name
		}
	}
	if err := validEndpoint(endpoint); err != nil {
		return nil, err
	}
	if strings.ContainsAny(peerKey, "\r\n") {
		return nil, fmt.Errorf("%w: укажите публичный ключ сервера ProtonVPN", ErrInvalidInput)
	}
	canonKey, ok := canonicalBase64(peerKey, 32)
	if !ok {
		return nil, fmt.Errorf("%w: укажите публичный ключ сервера ProtonVPN", ErrInvalidInput)
	}
	peerKey = canonKey
	content := BuildProtonConf(acct, peerKey, endpoint, awg, protocol, confOpts)
	baseName := sanitizeProtonExportFilename(serverName, "proton")
	return &ExportResult{
		Filename: fmt.Sprintf("%s-%d.conf", baseName, port),
		Content:  content,
	}, nil
}

func protonTunnelDisplayName(srv ProtonServer) string {
	if srv.Name != "" {
		clean := strings.ReplaceAll(srv.Name, "-FREE#", " ")
		clean = strings.ReplaceAll(clean, "#", " ")
		return "Proton " + strings.TrimSpace(clean)
	}
	if srv.ExitCountry != "" {
		return "Proton " + srv.ExitCountry
	}
	return "ProtonVPN"
}

type protonAttemptCandidate struct {
	Source         string
	CustomConfigID string
	Server         ProtonServer
	Endpoint       string
	Port           int
	PrivateKey     string
	LocalPublicKey string
	PresharedKey   string
	SetPSK         bool
	AddressV4      string
	DNSV4          string
	AllowedIPs     []string
	Keepalive      int
}

func freeServerToCandidate(srv ProtonServer, ep string, port int, acct *ProtonAccount, setPSK bool) protonAttemptCandidate {
	cand := protonAttemptCandidate{
		Source:   ProtonSourceFree,
		Server:   srv,
		Endpoint: ep,
		Port:     port,
		SetPSK:   setPSK,
	}
	if acct != nil {
		cand.PrivateKey = acct.PrivateKey
		cand.LocalPublicKey = acct.PublicKey
		cand.AddressV4 = acct.AddressV4
		cand.DNSV4 = acct.DNSV4
	}
	return cand
}

func customConfigToCandidate(cc ProtonCustomConfig, port int, ep string) protonAttemptCandidate {
	return protonAttemptCandidate{
		Source:         ProtonSourceCustom,
		CustomConfigID: cc.ID,
		Server: ProtonServer{
			ID:          cc.ID,
			Name:        cc.DisplayServerName(),
			ExitCountry: cc.ExitCountry,
			EntryIP:     cc.EntryIP,
			PublicKey:   cc.PeerPublicKey,
			Status:      1,
		},
		Endpoint:       ep,
		Port:           port,
		PrivateKey:     cc.PrivateKey,
		LocalPublicKey: cc.PublicKey,
		PresharedKey:   cc.PresharedKey,
		SetPSK:         strings.TrimSpace(cc.PresharedKey) != "",
		AddressV4:      cc.AddressV4,
		DNSV4:          cc.DNSV4,
		AllowedIPs:     cc.AllowedIPs,
		Keepalive:      cc.Keepalive,
	}
}

func (s *Service) resolveProtonSource(req ProtonApplyRequest, cur *TunnelRef) (string, error) {
	switch strings.ToLower(strings.TrimSpace(req.Source)) {
	case "":
	case ProtonSourceFree:
		return ProtonSourceFree, nil
	case ProtonSourceCustom:
		return ProtonSourceCustom, nil
	default:
		return "", fmt.Errorf("%w: неизвестный источник ProtonVPN %q", ErrInvalidInput, req.Source)
	}
	if strings.TrimSpace(req.CustomConfigID) != "" {
		return ProtonSourceCustom, nil
	}
	if strings.TrimSpace(req.ServerID) != "" {
		return ProtonSourceFree, nil
	}
	if req.Action == "swap" && cur != nil {
		if rec, ok := s.d.Store.FindProtonTunnel(req.Mode, req.TargetID); ok && rec.Source == ProtonSourceCustom {
			return ProtonSourceCustom, nil
		}
		if _, ok := s.d.Store.FindProtonCustomByPublicKey(cur.LocalPublicKey); ok && s.d.Store.ProtonAccount() == nil {
			return ProtonSourceCustom, nil
		}
		return ProtonSourceFree, nil
	}
	if s.d.Store.ProtonAccount() == nil && len(s.d.Store.ProtonCustomConfigs()) > 0 {
		return ProtonSourceCustom, nil
	}
	return ProtonSourceFree, nil
}

func normalizeAddrCIDR(raw string) string {
	s := strings.TrimSpace(raw)
	if s == "" {
		return ""
	}
	if !strings.Contains(s, "/") {
		s += "/32"
	}
	return s
}

func applyProtonCandidateSwapOpts(base SwapOptions, cand protonAttemptCandidate, cur *TunnelRef, prev protonSecretsSnapshot, mode TargetMode) (SwapOptions, error) {
	opts := base
	opts.VerifyMode = VerifyModeProton
	opts.PeerPublicKey = cand.Server.PublicKey
	prevAddr := prev.AddressV4
	if prevAddr == "" && cur != nil {
		prevAddr = cur.AddressV4
	}
	keyChanged := cand.PrivateKey != "" && cand.LocalPublicKey != "" && (cur == nil || cand.LocalPublicKey != cur.LocalPublicKey)
	if keyChanged {
		if mode == TargetSystem && prev.PrivateKey == "" {
			return SwapOptions{}, fmt.Errorf("%w: нельзя сменить приватный ключ системного интерфейса без исходного конфига — используйте Native WG или создайте новый туннель из «Моих конфигов»", ErrInvalidInput)
		}
		opts.PrivateKey = cand.PrivateKey
		opts.PrevPrivateKey = prev.PrivateKey
	}
	addrDiffers := cand.AddressV4 != "" && (prevAddr == "" || normalizeAddrCIDR(cand.AddressV4) != normalizeAddrCIDR(prevAddr))
	if keyChanged || addrDiffers || cand.Source == ProtonSourceCustom {
		if cand.AddressV4 != "" {
			opts.AddressV4 = cand.AddressV4
			opts.PrevAddressV4 = prevAddr
		}
	}
	if keyChanged || cand.Source == ProtonSourceCustom || (prev.DNSV4 != "" && cand.DNSV4 != prev.DNSV4) {
		if cand.DNSV4 != "" || prev.DNSV4 != "" {
			opts.DNSV4 = cand.DNSV4
			opts.SetDNS = true
			opts.PrevDNSV4 = prev.DNSV4
		}
	}
	peerSwitched := cur != nil && cur.PeerPublicKey != "" && cur.PeerPublicKey != cand.Server.PublicKey
	if keyChanged || cand.SetPSK || prev.PresharedKey != cand.PresharedKey ||
		((cand.Source == ProtonSourceFree || cand.Source == ProtonSourceCustom) && peerSwitched) {
		opts.PresharedKey = cand.PresharedKey
		opts.SetPresharedKey = cand.SetPSK || cand.Source == ProtonSourceFree || (cand.Source == ProtonSourceCustom && (keyChanged || peerSwitched)) || prev.PresharedKey != ""
		opts.PrevPresharedKey = prev.PresharedKey
	}
	if keyChanged || cand.Source == ProtonSourceCustom || cand.Keepalive > 0 || prev.Keepalive > 0 {
		opts.Keepalive = cand.Keepalive
		opts.PrevKeepalive = prev.Keepalive
	}
	return opts, nil
}

func (s *Service) resolveProtonCustomCandidates(req ProtonApplyRequest, cur *TunnelRef) ([]protonAttemptCandidate, error) {
	customs := s.d.Store.ProtonCustomConfigs()
	if len(customs) == 0 {
		return nil, ErrNoProtonCustomConfigs
	}
	var allowed []string
	if req.Filters != nil {
		allowed = append(allowed, req.Filters.AllowedCountries...)
	}
	if len(allowed) == 0 && strings.TrimSpace(req.ExitCountry) != "" {
		allowed = []string{strings.ToUpper(strings.TrimSpace(req.ExitCountry))}
	}
	cid := strings.TrimSpace(req.CustomConfigID)
	var exclude []string
	if cur != nil && cur.Endpoint != "" && cid == "" {
		exclude = append(exclude, cur.Endpoint)
	}
	matched := filterProtonCustomConfigs(customs, allowed, exclude, cid)
	if len(matched) == 0 && len(exclude) > 0 {
		// Единственный сервер/IP — оставляем его, чтобы перебрать альтернативные порты.
		matched = filterProtonCustomConfigs(customs, allowed, nil, cid)
	}
	if len(matched) == 0 {
		if cid != "" {
			return nil, fmt.Errorf("%w: личный конфиг %s не найден", ErrNotFound, cid)
		}
		return nil, ErrProtonServerNotFound
	}

	if cid != "" || strings.TrimSpace(req.Endpoint) != "" {
		cc := matched[0]
		port := validProtonPort(cc.Port)
		if req.Port > 0 {
			port = validProtonPort(req.Port)
		}
		ep := strings.TrimSpace(req.Endpoint)
		if ep == "" {
			ep = net.JoinHostPort(cc.EntryIP, strconv.Itoa(port))
		} else {
			if err := validEndpoint(ep); err != nil {
				return nil, err
			}
			if p := endpointPortInt(ep); p > 0 {
				port = p
			}
		}
		return []protonAttemptCandidate{customConfigToCandidate(cc, port, ep)}, nil
	}

	var attempts []protonAttemptCandidate
	seenEp := map[string]bool{}
	if req.Action == "swap" && cur != nil && cur.Endpoint != "" {
		seenEp[cur.Endpoint] = true
	}
	addCand := func(cc ProtonCustomConfig, port int) {
		if len(attempts) >= 5 {
			return
		}
		ep := net.JoinHostPort(cc.EntryIP, strconv.Itoa(port))
		if seenEp[ep] {
			return
		}
		seenEp[ep] = true
		attempts = append(attempts, customConfigToCandidate(cc, port, ep))
	}

	if req.Action == "create" {
		for _, cc := range matched {
			port := validProtonPort(cc.Port)
			if req.Port > 0 {
				port = validProtonPort(req.Port)
			}
			addCand(cc, port)
			if len(attempts) >= 3 {
				break
			}
		}
		return attempts, nil
	}

	curPort := 0
	if cur != nil {
		curPort = endpointPortInt(cur.Endpoint)
	}
	var reqPorts []int
	if req.Filters != nil {
		reqPorts = req.Filters.Ports
	}
	appendCustomSwapCandidates(matched, reqPorts, req.Port, func() string {
		if cur != nil {
			return cur.Endpoint
		}
		return ""
	}(), curPort, addCand)
	if len(attempts) == 0 {
		// Единственный личный конфиг на единственном доступном порте: разрешаем явное переприменение.
		cc := matched[0]
		port := validProtonPort(cc.Port)
		if req.Port > 0 {
			port = validProtonPort(req.Port)
		} else if len(reqPorts) > 0 {
			port = validProtonPort(reqPorts[0])
		}
		attempts = append(attempts, customConfigToCandidate(cc, port, net.JoinHostPort(cc.EntryIP, strconv.Itoa(port))))
	}
	return attempts, nil
}

// appendCustomSwapCandidates наполняет попытки ротации для личных .conf-конфигов.
// В режиме «Авто» резервирует слоты не только под основной порт разных серверов, но и под
// резервные порты (443, 4500, 500), чтобы при >=5 конфигах на 51820 блокировка UDP 51820 обходилась.
func appendCustomSwapCandidates(
	matched []ProtonCustomConfig,
	filterPorts []int,
	explicitPort int,
	curEndpoint string,
	curPort int,
	add func(ProtonCustomConfig, int),
) {
	if len(matched) == 0 {
		return
	}
	effectiveFilter := filterPorts
	if explicitPort > 0 {
		effectiveFilter = []int{validProtonPort(explicitPort)}
	}
	ports := protonSwapPorts(effectiveFilter, curPort)
	curHost := endpointHost(curEndpoint)
	if len(effectiveFilter) == 0 && len(ports) > 1 {
		primaryTried := 0
		for _, cc := range matched {
			if curHost == "" || curHost != cc.EntryIP {
				add(cc, validProtonPort(cc.Port))
				primaryTried++
				if primaryTried >= 2 {
					break
				}
			}
		}
		for pi := 1; pi < len(ports); pi++ {
			cc := matched[(pi-1)%len(matched)]
			add(cc, ports[pi])
		}
		for _, cc := range matched {
			if curHost == "" || curHost != cc.EntryIP {
				add(cc, validProtonPort(cc.Port))
			}
		}
		for _, port := range ports {
			for _, cc := range matched {
				add(cc, port)
			}
		}
		return
	}
	for _, port := range ports {
		for _, cc := range matched {
			add(cc, port)
		}
	}
}

// ProtonApply создаёт новый туннель ProtonVPN (в т.ч. каскад через внешний WARP)
// или подменяет сервер/личный конфиг в существующем Proton-туннеле.
func (s *Service) ProtonApply(ctx context.Context, req ProtonApplyRequest) (*ApplyResult, error) {
	if s.d.Tunnels == nil {
		return nil, errors.New("операции с туннелями недоступны")
	}
	if !req.Mode.Valid() {
		return nil, fmt.Errorf("%w: тип туннеля", ErrInvalidInput)
	}
	var cur *TunnelRef
	var err error
	if req.Action == "swap" {
		req.TargetID = strings.TrimSpace(req.TargetID)
		if req.TargetID == "" {
			return nil, fmt.Errorf("%w: укажите целевой туннель ProtonVPN", ErrInvalidInput)
		}
		cur, err = s.d.Tunnels.Get(ctx, req.Mode, req.TargetID)
		if err != nil {
			return nil, err
		}
		if err := checkProtonTarget(cur); err != nil {
			return nil, err
		}
	} else if req.Action != "create" {
		return nil, fmt.Errorf("%w: action должен быть create или swap", ErrInvalidInput)
	}

	source, err := s.resolveProtonSource(req, cur)
	if err != nil {
		return nil, err
	}
	var acct *ProtonAccount
	if source == ProtonSourceFree {
		acct = s.d.Store.ProtonAccount()
		if acct == nil || acct.PrivateKey == "" {
			return nil, ErrNoProtonAccount
		}
	}

	port := validProtonPort(req.Port)
	if req.Endpoint != "" {
		if p := endpointPortInt(req.Endpoint); p > 0 {
			port = p
		}
	}

	switch req.Action {
	case "create":
		if source == ProtonSourceFree && !acct.CertValid(s.d.Now()) {
			return nil, ErrNoProtonAccount
		}
		protocol := req.Protocol
		if protocol != ProtocolWG {
			protocol = ProtocolAWG
		}
		if req.Mode == TargetNative && protocol == ProtocolWG {
			return nil, fmt.Errorf("%w: тип Native WG требует протокол AmneziaWG — выберите протокол AmneziaWG или тип «Системный»", ErrInvalidInput)
		}
		awg := s.awgForUse()
		if req.AWG != nil {
			awg, err = validateOverrideAWG(*req.AWG)
			if err != nil {
				return nil, err
			}
		}
		mtu := DefaultMTU
		createOpts := CreateOptions{VerifyMode: VerifyModeProton}
		var outer *TunnelRef
		viaID := strings.TrimSpace(req.ViaID)
		if viaID != "" {
			if req.Mode == TargetKernel {
				return nil, fmt.Errorf("%w: для каскада через WARP выберите тип Native WG или Системный", ErrInvalidInput)
			}
			viaMode := req.ViaMode
			if viaMode == "" {
				if list, lerr := s.d.Tunnels.List(ctx); lerr == nil {
					for _, t := range list {
						if t.ID == viaID {
							viaMode = t.Mode
							break
						}
					}
				}
			}
			if !viaMode.Valid() {
				return nil, fmt.Errorf("%w: не указан тип внешнего туннеля", ErrInvalidInput)
			}
			outer, err = s.d.Tunnels.Get(ctx, viaMode, viaID)
			if err != nil {
				return nil, err
			}
			if err := checkTarget(outer); err != nil {
				return nil, err
			}
			if outer.ViaIface != "" {
				return nil, fmt.Errorf("%w: внешний туннель «%s» уже является каскадным", ErrInvalidInput, outer.Name)
			}
			mtu = NestedWarpMTU
			if protocol != ProtocolWG {
				if awg, err = fitSignature(awg, nestedSignatureMax); err != nil {
					return nil, err
				}
			}
			createOpts.ViaMode = outer.Mode
			createOpts.ViaID = outer.ID
		}

		var chosen protonAttemptCandidate
		if source == ProtonSourceCustom {
			candidates, cerr := s.resolveProtonCustomCandidates(req, nil)
			if cerr != nil {
				return nil, cerr
			}
			chosen = candidates[0]
		} else {
			servers, serr := s.resolveProtonCandidates(ctx, req, outer, "", "")
			if serr != nil {
				return nil, serr
			}
			srv := servers[0]
			ep := net.JoinHostPort(srv.EntryIP, strconv.Itoa(port))
			if strings.TrimSpace(req.Endpoint) != "" {
				ep = strings.TrimSpace(req.Endpoint)
			}
			chosen = freeServerToCandidate(srv, ep, port, acct, false)
		}
		name := strings.TrimSpace(req.Name)
		if name == "" {
			if chosen.Source == ProtonSourceCustom {
				name = customTunnelDisplayName(ProtonCustomConfig{Name: chosen.Server.Name, ExitCountry: chosen.Server.ExitCountry})
			} else {
				name = protonTunnelDisplayName(chosen.Server)
			}
		}
		includeAWG3 := req.Mode == TargetKernel || s.supportsASC3()
		includeAWG31 := (req.Mode == TargetKernel && s.supportsKernelAWG31()) || (req.Mode != TargetKernel && s.supportsASC3())
		conf := buildPeerConf(chosen.PrivateKey, chosen.AddressV4, chosen.DNSV4, chosen.Server.PublicKey, chosen.Endpoint, awg, protocol, ConfOptions{
			MTU:            mtu,
			IncludeAWG3:    includeAWG3,
			IncludeAWG31:   includeAWG31,
			RangeKeepalive: req.Mode == TargetKernel,
			PresharedKey:   chosen.PresharedKey,
			AllowedIPs:     chosen.AllowedIPs,
			Keepalive:      chosen.Keepalive,
		})
		created, err := s.d.Tunnels.Create(ctx, req.Mode, name, conf, createOpts)
		if err != nil {
			return nil, err
		}
		if err := s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
			TunnelMode:     created.Mode,
			TunnelID:       created.ID,
			Source:         chosen.Source,
			CustomConfigID: chosen.CustomConfigID,
			PublicKey:      chosen.LocalPublicKey,
			ServerID:       chosen.Server.ID,
			ServerName:     chosen.Server.Name,
			ExitCountry:    chosen.Server.ExitCountry,
			Port:           chosen.Port,
			Protocol:       protocol,
		}); err != nil {
			s.logWarn("apply", name, "Метаданные ProtonVPN не сохранены: "+err.Error())
		}
		created.IsProton = true
		created.ProtonServer = chosen.Server.Name
		created.ProtonCountry = chosen.Server.ExitCountry
		s.logInfo("apply", name, fmt.Sprintf("Создан туннель ProtonVPN (%s, %s)", chosen.Server.Name, chosen.Endpoint))
		return s.finalizeProtonApply(ctx, created, req, protocol, chosen)

	case "swap":
		protocol := req.Protocol
		if protocol != "" && protocol != ProtocolWG {
			protocol = ProtocolAWG
		}
		if req.Mode == TargetNative && protocol == ProtocolWG {
			return nil, fmt.Errorf("%w: тип Native WG требует протокол AmneziaWG — выберите протокол AmneziaWG или тип «Системный»", ErrInvalidInput)
		}
		awg := s.awgForUse()
		if req.AWG != nil {
			awg, err = validateOverrideAWG(*req.AWG)
			if err != nil {
				return nil, err
			}
		}
		var outer *TunnelRef
		if cur.ViaIface != "" || strings.TrimSpace(cur.ViaTunnelID) != "" {
			outer = &TunnelRef{Iface: cur.ViaIface}
		}
		var chosen protonAttemptCandidate
		if source == ProtonSourceCustom {
			candidates, cerr := s.resolveProtonCustomCandidates(req, cur)
			if cerr != nil {
				return nil, cerr
			}
			chosen = candidates[0]
		} else {
			servers, serr := s.resolveProtonCandidates(ctx, req, outer, cur.Endpoint, cur.Iface)
			if serr != nil {
				return nil, serr
			}
			srv := servers[0]
			ep := net.JoinHostPort(srv.EntryIP, strconv.Itoa(port))
			if strings.TrimSpace(req.Endpoint) != "" {
				ep = strings.TrimSpace(req.Endpoint)
			}
			chosen = freeServerToCandidate(srv, ep, port, acct, false)
		}
		var baseOpts SwapOptions
		if protocol != "" {
			baseOpts, err = buildSwapOptions(protocol, awg, cur.ViaIface != "")
			if err != nil {
				return nil, err
			}
		}
		prevRec, _ := s.d.Store.FindProtonTunnel(req.Mode, req.TargetID)
		prevSecrets := s.lookupCurrentProtonSecrets(cur, prevRec)
		swapOpts, err := applyProtonCandidateSwapOpts(baseOpts, chosen, cur, prevSecrets, req.Mode)
		if err != nil {
			return nil, err
		}
		s.protonSwapMu.Lock()
		swapErr := s.d.Tunnels.SwapEndpoint(ctx, req.Mode, req.TargetID, chosen.Endpoint, swapOpts)
		if swapErr == nil {
			localPubKey := strings.TrimSpace(chosen.LocalPublicKey)
			if localPubKey == "" {
				localPubKey = strings.TrimSpace(cur.LocalPublicKey)
			}
			if localPubKey == "" {
				localPubKey = prevRec.PublicKey
			}
			recProtocol := protocol
			if recProtocol == "" {
				recProtocol = prevRec.Protocol
			}
			if err := s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
				TunnelMode:     req.Mode,
				TunnelID:       req.TargetID,
				Source:         chosen.Source,
				CustomConfigID: chosen.CustomConfigID,
				PublicKey:      localPubKey,
				ServerID:       chosen.Server.ID,
				ServerName:     chosen.Server.Name,
				ExitCountry:    chosen.Server.ExitCountry,
				Port:           chosen.Port,
				Protocol:       recProtocol,
			}); err != nil {
				s.logWarn("apply", cur.Name, "Метаданные ProtonVPN не обновлены: "+err.Error())
			}
			s.noteManualSwap(req.Mode, req.TargetID, chosen.Endpoint)
		}
		s.protonSwapMu.Unlock()
		if swapErr != nil {
			return nil, swapErr
		}
		s.logInfo("apply", cur.Name, fmt.Sprintf("Сервер ProtonVPN заменён: %s → %s (%s)", cur.Endpoint, chosen.Server.Name, chosen.Endpoint))
		ref, _ := s.d.Tunnels.Get(ctx, req.Mode, req.TargetID)
		if ref == nil {
			ref = cur
			ref.Endpoint = chosen.Endpoint
		}
		ref.IsProton = true
		ref.ProtonServer = chosen.Server.Name
		ref.ProtonCountry = chosen.Server.ExitCountry
		return s.finalizeProtonApply(ctx, ref, req, protocol, chosen)
	}
	return nil, fmt.Errorf("%w: action должен быть create или swap", ErrInvalidInput)
}

func (s *Service) resolveProtonCandidates(ctx context.Context, req ProtonApplyRequest, outer *TunnelRef, excludeEp, excludeIface string) ([]ProtonServer, error) {
	if strings.TrimSpace(req.Endpoint) != "" {
		if err := validEndpoint(strings.TrimSpace(req.Endpoint)); err != nil {
			return nil, err
		}
		if strings.ContainsAny(req.PeerPublicKey, "\r\n") {
			return nil, fmt.Errorf("%w: укажите публичный ключ сервера ProtonVPN", ErrInvalidInput)
		}
		canonKey, ok := canonicalBase64(req.PeerPublicKey, 32)
		if !ok {
			return nil, fmt.Errorf("%w: укажите публичный ключ сервера ProtonVPN", ErrInvalidInput)
		}
		host, _, _ := net.SplitHostPort(strings.TrimSpace(req.Endpoint))
		return []ProtonServer{{
			ID:          strings.TrimSpace(req.ServerID),
			Name:        strings.TrimSpace(req.ServerName),
			ExitCountry: strings.ToUpper(strings.TrimSpace(req.ExitCountry)),
			EntryIP:     host,
			PublicKey:   canonKey,
			Status:      1,
		}}, nil
	}
	prefIface := strings.TrimSpace(req.Ifname)
	if prefIface == "" && outer != nil {
		prefIface = outer.Iface
	}
	snap, err := s.ensureProtonServersSnapshotExcluding(ctx, prefIface, excludeIface, 12*time.Hour)
	if err != nil {
		return nil, err
	}
	var allowed []string
	if req.Filters != nil {
		allowed = append(allowed, req.Filters.AllowedCountries...)
	}
	if len(allowed) == 0 && strings.TrimSpace(req.ExitCountry) != "" {
		allowed = []string{strings.ToUpper(strings.TrimSpace(req.ExitCountry))}
	}
	srvID := strings.TrimSpace(req.ServerID)
	var excl []string
	if excludeEp != "" && srvID == "" {
		excl = append(excl, excludeEp)
	}
	candidates := filterProtonCandidates(snap.servers, allowed, excl, srvID)
	if len(candidates) == 0 {
		return nil, ErrProtonServerNotFound
	}
	var targetIface string
	hasTargetIface := true
	if outer != nil {
		targetIface = sanitizeIfaceName(outer.Iface)
		hasTargetIface = targetIface != ""
	} else {
		targetIface = s.resolveDirectProtonProbeIface(ctx, req.Ifname, excludeIface)
	}
	if srvID != "" {
		// Если выбран конкретный сервер, оставляем только его — никогда не подменяем другим узлом.
		for _, c := range candidates {
			if c.ID == srvID {
				if !hasTargetIface || !protonPingFresh(s.d.Now(), snap.pingAt, snap.pingIface, targetIface) {
					c.PingMs = 0
				}
				return []ProtonServer{c}, nil
			}
		}
		return nil, ErrProtonServerNotFound
	}
	persistFull := len(allowed) == 0 && len(excl) == 0
	if !hasTargetIface {
		for i := range candidates {
			candidates[i].PingMs = 0
		}
		sortProtonServers(candidates)
	} else {
		candidates = s.maybeProbeProtonCandidates(ctx, candidates, targetIface, persistFull, snap.updatedAt, snap.pingIface, snap.pingAt)
	}
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	if req.Filters != nil && req.Filters.MaxRTTMs > 0 {
		candidates = preferProtonMaxRTT(candidates, req.Filters.MaxRTTMs)
	}
	return candidates, nil
}

func (s *Service) finalizeProtonApply(ctx context.Context, ref *TunnelRef, req ProtonApplyRequest, protocol string, chosen protonAttemptCandidate) (*ApplyResult, error) {
	res := &ApplyResult{Tunnel: ref, PingMs: chosen.Server.PingMs}
	if req.EnableAutopilot && ref != nil {
		cfg := s.d.Store.Config()
		var prevProf *Profile
		kept := cfg.Profiles[:0]
		hasOtherEnabled := false
		for _, old := range cfg.Profiles {
			if old.TargetMode == req.Mode && old.TargetID == ref.ID {
				cp := old
				prevProf = &cp
				continue
			}
			if old.Enabled {
				hasOtherEnabled = true
			}
			kept = append(kept, old)
		}
		filters := Filters{Protocol: ProtocolAWG}
		if req.Filters != nil {
			filters = normalizeFilters(*req.Filters)
		}
		if protocol == ProtocolWG {
			filters.Protocol = ProtocolWG
		} else if protocol != "" {
			filters.Protocol = ProtocolAWG
		} else if req.Filters == nil || strings.TrimSpace(req.Filters.Protocol) == "" {
			if prevProf != nil && prevProf.Filters.Protocol != "" {
				filters.Protocol = prevProf.Filters.Protocol
			} else if rec, ok := s.d.Store.FindProtonTunnel(req.Mode, ref.ID); ok && rec.Protocol != "" {
				filters.Protocol = rec.Protocol
			}
		}
		filters.ExcludeColos = nil
		if chosen.Source == ProtonSourceCustom {
			if len(filters.AllowedCountries) == 0 && chosen.Server.ExitCountry != "" && len(s.d.Store.ProtonCustomConfigs()) <= 1 {
				filters.AllowedCountries = []string{strings.ToUpper(chosen.Server.ExitCountry)}
			}
		} else {
			explicitScope := req.Filters == nil || strings.TrimSpace(req.ServerID) != "" || strings.TrimSpace(req.ExitCountry) != ""
			if len(filters.AllowedCountries) == 0 && chosen.Server.ExitCountry != "" && explicitScope {
				filters.AllowedCountries = []string{strings.ToUpper(chosen.Server.ExitCountry)}
			}
			if len(filters.Ports) == 0 && chosen.Port > 0 {
				filters.Ports = []int{chosen.Port}
			}
		}
		p := Profile{
			ID:           newID(),
			Name:         ref.Name,
			Provider:     ProviderProton,
			ProtonSource: chosen.Source,
			Enabled:      true,
			TargetMode:   req.Mode,
			TargetID:     ref.ID,
			Filters:      filters,
		}
		cfg.Profiles = append(kept, p)
		if cfg.ProfileMode == ProfileModeSingle {
			if (strings.TrimSpace(req.ViaID) != "" || ref.ViaIface != "") && hasOtherEnabled {
				cfg.ProfileMode = ProfileModeMulti
				cfg.ActiveProfileID = ""
			} else {
				cfg.ActiveProfileID = p.ID
			}
		}
		if _, err := s.SaveConfig(ctx, cfg); err != nil {
			s.logWarn("apply", ref.Name, "Туннель ProtonVPN готов, но автопилот не включён: "+err.Error())
		} else {
			res.ProfileID = p.ID
		}
	} else if req.Action == "swap" && ref != nil {
		// При явном переключении источника вручную (Free <-> Мои конфиги) синхронизируем существующий профиль автопилота.
		cfg := s.d.Store.Config()
		changed := false
		for i := range cfg.Profiles {
			pr := &cfg.Profiles[i]
			if pr.TargetMode == req.Mode && pr.TargetID == ref.ID &&
				(pr.Provider == "" || pr.Provider == ProviderProton) {
				if pr.ProtonSource != chosen.Source {
					pr.Provider = ProviderProton
					pr.ProtonSource = chosen.Source
					changed = true
				}
				if req.Filters != nil && len(req.Filters.Ports) > 0 {
					pr.Filters.Ports = normalizeFilters(*req.Filters).Ports
					changed = true
				}
			}
		}
		if changed {
			_, _ = s.SaveConfig(ctx, cfg)
		}
	}
	return res, nil
}
