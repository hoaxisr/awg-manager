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

// protonAPIBase переопределяется в модульных тестах.
var protonAPIBase = protonDefaultAPIBase

// ProtonPorts — порты WireGuard, которые принимают серверы ProtonVPN.
var ProtonPorts = []int{51820, 443, 4500, 500, 1194, 80, 88, 123, 1224, 4569, 5060}

var (
	ErrNoProtonAccount      = errors.New("учётная запись ProtonVPN не подключена")
	ErrProtonSessionInvalid = errors.New("сессия ProtonVPN устарела")
	ErrNotProton            = errors.New("целевой туннель не является туннелем ProtonVPN")
	ErrProtonServerNotFound = errors.New("подходящий сервер ProtonVPN не найден")
	ErrProtonAPIUnavailable = errors.New("API ProtonVPN временно недоступен")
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
}

// ProtonTunnelRecord связывает созданный туннель роутера с ProtonVPN.
type ProtonTunnelRecord struct {
	TunnelMode  TargetMode `json:"tunnelMode"`
	TunnelID    string     `json:"tunnelId"`
	PublicKey   string     `json:"publicKey,omitempty"`
	ServerID    string     `json:"serverId,omitempty"`
	ServerName  string     `json:"serverName,omitempty"`
	ExitCountry string     `json:"exitCountry,omitempty"`
	Port        int        `json:"port,omitempty"`
	Protocol    string     `json:"protocol,omitempty"`
}

// ProtonState — снимок состояния ProtonVPN для UI.
type ProtonState struct {
	Account           *ProtonAccount `json:"account"`
	AccountUnreadable bool           `json:"accountUnreadable,omitempty"`
	Servers           []ProtonServer `json:"servers"`
	ServersUpdatedAt  time.Time      `json:"serversUpdatedAt,omitzero"`
	Ports             []int          `json:"ports"`
}

// ProtonConnectRequest — параметры подключения или обновления списка серверов ProtonVPN.
type ProtonConnectRequest struct {
	Ifname string `json:"ifname,omitempty"`
}

// ProtonApplyRequest — создание или переключение сервера ProtonVPN.
type ProtonApplyRequest struct {
	Action          string     `json:"action"` // "create" | "swap"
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
	ServerID      string     `json:"serverId,omitempty"`
	ServerName    string     `json:"serverName,omitempty"`
	Endpoint      string     `json:"endpoint,omitempty"`
	PeerPublicKey string     `json:"peerPublicKey,omitempty"`
	Port          int        `json:"port,omitempty"`
	Protocol      string     `json:"protocol,omitempty"`
	MTU           int        `json:"mtu,omitempty"`
	AWG           *AWGParams `json:"awg,omitempty"`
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

func sortProtonServers(list []ProtonServer) {
	sort.SliceStable(list, func(i, j int) bool {
		if list[i].Status != list[j].Status {
			return list[i].Status > list[j].Status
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
		return ProtonState{Servers: []ProtonServer{}, Ports: ports}
	}
	servers, updatedAt := s.d.Store.ProtonServers()
	if servers == nil {
		servers = []ProtonServer{}
	}
	return ProtonState{
		Account:           s.d.Store.ProtonAccount(),
		AccountUnreadable: s.d.Store.ProtonAccountUnreadable(),
		Servers:           servers,
		ServersUpdatedAt:  updatedAt,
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
	return s.doProtonOpExcluding(ctx, preferredIface, "", fn)
}

func (s *Service) doProtonOpExcluding(ctx context.Context, preferredIface, excludeIface string, fn func(*http.Client) error) error {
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
			return ctx.Err()
		}
		ranAny = true
		err := fn(c.Client)
		if err == nil || !shouldRetryProtonFallback(err) {
			return err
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
			return ctx.Err()
		}
		ranAny = true
		err := fn(fb.Client)
		if err == nil || !shouldRetryProtonFallback(err) {
			return err
		}
		if firstErr == nil {
			firstErr = err
		}
	}
	if !ranAny {
		return errors.New("HTTP-клиент не настроен")
	}
	if firstErr != nil {
		return fmt.Errorf("%w: %w", ErrProtonAPIUnavailable, firstErr)
	}
	return nil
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
	if err := s.doProtonOp(ctx, preferredIface, func(hc *http.Client) error {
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
	}); err != nil {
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
	if err := s.d.Store.SetProtonServers(servers, now); err != nil {
		return nil, err
	}
	s.logInfo("register", "proton", fmt.Sprintf("Подключена сессия ProtonVPN Free (%d серверов)", len(servers)))
	return acct, nil
}

func (s *Service) refreshProtonServersLocked(ctx context.Context, acct *ProtonAccount, preferredIface string) ([]ProtonServer, error) {
	return s.refreshProtonServersLockedExcluding(ctx, acct, preferredIface, "")
}

func (s *Service) refreshProtonServersLockedExcluding(ctx context.Context, acct *ProtonAccount, preferredIface, excludeIface string) ([]ProtonServer, error) {
	now := s.d.Now()
	var servers []ProtonServer
	if acct.SessionFresh(now) {
		err := s.doProtonOpExcluding(ctx, preferredIface, excludeIface, func(hc *http.Client) error {
			var e error
			servers, e = ProtonFetchServers(ctx, hc, acct.Session)
			return e
		})
		if err == nil {
			if serr := s.d.Store.SetProtonServers(servers, now); serr != nil {
				return nil, serr
			}
			return servers, nil
		}
		if !errors.Is(err, ErrProtonSessionInvalid) {
			return nil, err
		}
	}
	// Сессия старше 23 ч или отклонена сервером — обновляем сессию и забираем свежий список серверов,
	// сохраняя действующий 1-летний WireGuard-сертификат и приватный ключ.
	var newSess json.RawMessage
	if err := s.doProtonOpExcluding(ctx, preferredIface, excludeIface, func(hc *http.Client) error {
		var e error
		newSess, _, e = ProtonCreateSession(ctx, hc)
		if e != nil {
			return e
		}
		servers, e = ProtonFetchServers(ctx, hc, newSess)
		return e
	}); err != nil {
		return nil, err
	}
	updated := cloneProtonAccount(acct)
	updated.Session = newSess
	updated.SessionCreatedAt = now
	if err := s.d.Store.SetProtonAccount(updated); err != nil {
		return nil, err
	}
	if err := s.d.Store.SetProtonServers(servers, now); err != nil {
		return nil, err
	}
	return servers, nil
}

func (s *Service) ensureProtonServers(ctx context.Context, preferredIface string, maxAge time.Duration) ([]ProtonServer, error) {
	return s.ensureProtonServersExcluding(ctx, preferredIface, "", maxAge)
}

func (s *Service) ensureProtonServersExcluding(ctx context.Context, preferredIface, excludeIface string, maxAge time.Duration) ([]ProtonServer, error) {
	servers, at := s.d.Store.ProtonServers()
	if len(servers) > 0 && (maxAge <= 0 || s.d.Now().Sub(at) < maxAge) {
		return servers, nil
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	servers, at = s.d.Store.ProtonServers()
	if len(servers) > 0 && (maxAge <= 0 || s.d.Now().Sub(at) < maxAge) {
		return servers, nil
	}
	acct := s.d.Store.ProtonAccount()
	if acct == nil || !acct.CertValid(s.d.Now()) {
		return nil, ErrNoProtonAccount
	}
	fresh, err := s.refreshProtonServersLockedExcluding(ctx, acct, preferredIface, excludeIface)
	if err != nil && len(servers) > 0 {
		// При временной недоступности warp-api.cfd не блокируем переключение по кэшу серверов.
		return servers, nil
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

// ProtonExport формирует .conf для выбранного сервера ProtonVPN без создания туннеля.
func (s *Service) ProtonExport(_ context.Context, req ProtonExportRequest) (*ExportResult, error) {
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
	endpoint := strings.TrimSpace(req.Endpoint)
	peerKey := strings.TrimSpace(req.PeerPublicKey)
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
	protocol := req.Protocol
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
	content := BuildProtonConf(acct, peerKey, endpoint, awg, protocol, ConfOptions{
		MTU:            mtu,
		IncludeAWG3:    true,
		IncludeAWG31:   true,
		RangeKeepalive: true,
	})
	baseName := "proton"
	if serverName != "" {
		clean := strings.Map(func(r rune) rune {
			if (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9') || r == '-' || r == '_' {
				return r
			}
			if r == '#' || r == ' ' {
				return '_'
			}
			return -1
		}, serverName)
		if clean != "" {
			baseName = clean
		}
	}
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

// ProtonApply создаёт новый туннель ProtonVPN (в т.ч. каскад через внешний WARP)
// или подменяет сервер (ключ пира + endpoint) в существующем Proton-туннеле.
func (s *Service) ProtonApply(ctx context.Context, req ProtonApplyRequest) (*ApplyResult, error) {
	if s.d.Tunnels == nil {
		return nil, errors.New("операции с туннелями недоступны")
	}
	if !req.Mode.Valid() {
		return nil, fmt.Errorf("%w: тип туннеля", ErrInvalidInput)
	}
	acct := s.d.Store.ProtonAccount()
	if acct == nil || acct.PrivateKey == "" {
		return nil, ErrNoProtonAccount
	}
	port := validProtonPort(req.Port)
	if req.Endpoint != "" {
		if p := endpointPortInt(req.Endpoint); p > 0 {
			port = p
		}
	}

	switch req.Action {
	case "create":
		if !acct.CertValid(s.d.Now()) {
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
			var err error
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
			var err error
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

		candidates, err := s.resolveProtonCandidates(ctx, req, outer, "", "")
		if err != nil {
			return nil, err
		}
		chosen := candidates[0]
		ep := net.JoinHostPort(chosen.EntryIP, strconv.Itoa(port))
		if strings.TrimSpace(req.Endpoint) != "" {
			ep = strings.TrimSpace(req.Endpoint)
		}
		name := strings.TrimSpace(req.Name)
		if name == "" {
			name = protonTunnelDisplayName(chosen)
		}
		includeAWG3 := req.Mode == TargetKernel || s.supportsASC3()
		includeAWG31 := (req.Mode == TargetKernel && s.supportsKernelAWG31()) || (req.Mode != TargetKernel && s.supportsASC3())
		conf := BuildProtonConf(acct, chosen.PublicKey, ep, awg, protocol, ConfOptions{
			MTU:            mtu,
			IncludeAWG3:    includeAWG3,
			IncludeAWG31:   includeAWG31,
			RangeKeepalive: req.Mode == TargetKernel,
		})
		created, err := s.d.Tunnels.Create(ctx, req.Mode, name, conf, createOpts)
		if err != nil {
			return nil, err
		}
		if err := s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
			TunnelMode:  created.Mode,
			TunnelID:    created.ID,
			PublicKey:   acct.PublicKey,
			ServerID:    chosen.ID,
			ServerName:  chosen.Name,
			ExitCountry: chosen.ExitCountry,
			Port:        port,
			Protocol:    protocol,
		}); err != nil {
			s.logWarn("apply", name, "Метаданные ProtonVPN не сохранены: "+err.Error())
		}
		created.IsProton = true
		created.ProtonServer = chosen.Name
		created.ProtonCountry = chosen.ExitCountry
		s.logInfo("apply", name, fmt.Sprintf("Создан туннель ProtonVPN (%s, %s)", chosen.Name, ep))
		return s.finalizeProtonApply(ctx, created, req, protocol, chosen, port)

	case "swap":
		req.TargetID = strings.TrimSpace(req.TargetID)
		if req.TargetID == "" {
			return nil, fmt.Errorf("%w: укажите целевой туннель ProtonVPN", ErrInvalidInput)
		}
		cur, err := s.d.Tunnels.Get(ctx, req.Mode, req.TargetID)
		if err != nil {
			return nil, err
		}
		if err := checkProtonTarget(cur); err != nil {
			return nil, err
		}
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
		if cur.ViaIface != "" {
			outer = &TunnelRef{Iface: cur.ViaIface}
		}
		candidates, err := s.resolveProtonCandidates(ctx, req, outer, cur.Endpoint, cur.Iface)
		if err != nil {
			return nil, err
		}
		chosen := candidates[0]
		ep := net.JoinHostPort(chosen.EntryIP, strconv.Itoa(port))
		if strings.TrimSpace(req.Endpoint) != "" {
			ep = strings.TrimSpace(req.Endpoint)
		}
		var swapOpts SwapOptions
		if protocol != "" {
			swapOpts, err = buildSwapOptions(protocol, awg, cur.ViaIface != "")
			if err != nil {
				return nil, err
			}
		}
		swapOpts.PeerPublicKey = chosen.PublicKey
		swapOpts.VerifyMode = VerifyModeProton
		s.protonSwapMu.Lock()
		swapErr := s.d.Tunnels.SwapEndpoint(ctx, req.Mode, req.TargetID, ep, swapOpts)
		if swapErr == nil {
			prevRec, _ := s.d.Store.FindProtonTunnel(req.Mode, req.TargetID)
			localPubKey := strings.TrimSpace(cur.LocalPublicKey)
			if localPubKey == "" {
				localPubKey = prevRec.PublicKey
			}
			recProtocol := protocol
			if recProtocol == "" {
				recProtocol = prevRec.Protocol
			}
			if err := s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
				TunnelMode:  req.Mode,
				TunnelID:    req.TargetID,
				PublicKey:   localPubKey,
				ServerID:    chosen.ID,
				ServerName:  chosen.Name,
				ExitCountry: chosen.ExitCountry,
				Port:        port,
				Protocol:    recProtocol,
			}); err != nil {
				s.logWarn("apply", cur.Name, "Метаданные ProtonVPN не обновлены: "+err.Error())
			}
			s.noteManualSwap(req.Mode, req.TargetID, ep)
		}
		s.protonSwapMu.Unlock()
		if swapErr != nil {
			return nil, swapErr
		}
		s.logInfo("apply", cur.Name, fmt.Sprintf("Сервер ProtonVPN заменён: %s → %s (%s)", cur.Endpoint, chosen.Name, ep))
		ref, _ := s.d.Tunnels.Get(ctx, req.Mode, req.TargetID)
		if ref == nil {
			ref = cur
			ref.Endpoint = ep
		}
		ref.IsProton = true
		ref.ProtonServer = chosen.Name
		ref.ProtonCountry = chosen.ExitCountry
		return s.finalizeProtonApply(ctx, ref, req, protocol, chosen, port)

	default:
		return nil, fmt.Errorf("%w: action должен быть create или swap", ErrInvalidInput)
	}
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
	servers, err := s.ensureProtonServersExcluding(ctx, prefIface, excludeIface, 12*time.Hour)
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
	candidates := filterProtonCandidates(servers, allowed, excl, srvID)
	if len(candidates) == 0 {
		return nil, ErrProtonServerNotFound
	}
	if srvID != "" {
		// Если выбран конкретный сервер, оставляем только его — никогда не подменяем другим узлом.
		for _, c := range candidates {
			if c.ID == srvID {
				return []ProtonServer{c}, nil
			}
		}
		return nil, ErrProtonServerNotFound
	}
	return candidates, nil
}

func (s *Service) finalizeProtonApply(ctx context.Context, ref *TunnelRef, req ProtonApplyRequest, protocol string, chosen ProtonServer, port int) (*ApplyResult, error) {
	res := &ApplyResult{Tunnel: ref}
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
		explicitScope := req.Filters == nil || strings.TrimSpace(req.ServerID) != "" || strings.TrimSpace(req.ExitCountry) != ""
		if len(filters.AllowedCountries) == 0 && chosen.ExitCountry != "" && explicitScope {
			filters.AllowedCountries = []string{strings.ToUpper(chosen.ExitCountry)}
		}
		if len(filters.Ports) == 0 {
			filters.Ports = []int{port}
		}
		p := Profile{
			ID:         newID(),
			Name:       ref.Name,
			Provider:   ProviderProton,
			Enabled:    true,
			TargetMode: req.Mode,
			TargetID:   ref.ID,
			Filters:    filters,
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
	}
	return res, nil
}
