package warpscout

import (
	"bytes"
	"context"
	"crypto/ecdh"
	"crypto/ed25519"
	"crypto/sha512"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"sort"
	"strconv"
	"strings"
	"time"
)

// ProtonVPN поверх WARP. Учётную запись Free выдаёт сторонний сервис
// (warp-api.cfd); от него берётся только сессия. Ключи создаются здесь,
// сертификат ключа и список серверов запрашиваются у API Proton напрямую.
// Свой конфиг Proton (платный или бесплатный) даёт ключ без сессии.

const (
	ProtonSourceFree   = "free"
	ProtonSourceCustom = "custom"

	// ProtonTunnelIPv4 — адрес клиента, который сервер Proton ждёт от любого пира.
	ProtonTunnelIPv4 = "10.2.0.2"

	// protonAppVersion — заголовок x-pm-appversion: без него API отвечает 422.
	// ponytail: строка подобрана вручную (официальных версий web-клиента
	// с таким номером нет); если API начнёт отвергать — менять здесь.
	protonAppVersion   = "web-vpn-settings@5.0.999.0"
	protonSessionOrig  = "https://proton-generation.github.io"
	protonCertDuration = "10080 min" // 7 суток, продлевается по RefreshTime
	protonPort         = 51820
	protonMaxServers   = 200
	protonMaxBody      = 4 << 20 // список logicals ≈1,3 МБ
	protonReqTimeout   = 30 * time.Second
	protonServersTTL   = 24 * time.Hour
	protonMaxConfs     = 64

	// protonNetHint — что делать, когда до сервиса или до API Proton не достучаться.
	protonNetHint = "проверьте маршрут запросов: напрямую из России Proton обычно недоступен, выберите туннель WARP"
)

// Адреса API — переменные для тестов.
var (
	protonAPIBase    = "https://api.protonvpn.ch"
	protonSessionURL = "https://warp-api.cfd/api/proton/session"
)

var (
	ErrNoProtonAccount = errors.New("ProtonVPN не подключён")
	ErrNotProton       = errors.New("туннель не является туннелем ProtonVPN")
)

// ProtonServer — сервер Proton, пригодный для подключения.
type ProtonServer struct {
	Name      string `json:"name"`
	Country   string `json:"country"`
	City      string `json:"city,omitempty"`
	Load      int    `json:"load,omitempty"`
	Endpoint  string `json:"endpoint"`
	PublicKey string `json:"publicKey"`
	PingMs    int    `json:"pingMs,omitempty"`
}

// ProtonAccount — ключ клиента Proton и известные ему серверы.
type ProtonAccount struct {
	Source      string         `json:"source"`
	PublicKey   string         `json:"publicKey"`
	CertExpires time.Time      `json:"certExpires,omitzero"`
	CertRefresh time.Time      `json:"certRefresh,omitzero"`
	Servers     []ProtonServer `json:"servers"`
	ServersAt   time.Time      `json:"serversAt,omitzero"`
	// OldKeys — прежние открытые ключи, с которых туннели ещё не переведены
	// на PublicKey. Пишутся вместе с новым ключом, до правки туннелей: сбой
	// посередине не оставит туннель чужим для своей учётной записи.
	OldKeys []string `json:"oldKeys,omitempty"`
	// NeedKey — ключ больше не продлить, а новый зарегистрировать сам AWG
	// Manager не смог: почему. Дальше — только по кнопке «Сменить ключ».
	NeedKey string `json:"needKey,omitempty"`
	sec     protonSecrets
}

// protonSecrets — то, что на диске лежит только шифрованным.
type protonSecrets struct {
	Seed         string `json:"seed,omitempty"` // Ed25519 seed (Free): из него и ключ WG, и ключ сертификата
	PrivateKey   string `json:"privateKey"`
	UID          string `json:"uid,omitempty"`
	AccessToken  string `json:"accessToken,omitempty"`
	RefreshToken string `json:"refreshToken,omitempty"`
}

func (a *ProtonAccount) clone() *ProtonAccount {
	c := *a
	c.Servers = append([]ProtonServer(nil), a.Servers...)
	c.OldKeys = append([]string(nil), a.OldKeys...)
	return &c
}

// tunnelAccount — запись для сборки .conf под сервер srv.
func (a *ProtonAccount) tunnelAccount(srv ProtonServer) *Account {
	return &Account{PrivateKey: a.sec.PrivateKey, PublicKey: a.PublicKey, PeerPublicKey: srv.PublicKey, AddressV4: ProtonTunnelIPv4}
}

func (a *ProtonAccount) server(endpoint string) (ProtonServer, bool) {
	for _, s := range a.Servers {
		if s.Endpoint == endpoint {
			return s, true
		}
	}
	return ProtonServer{}, false
}

// protonKeys выводит из Ed25519 seed ключ WireGuard (X25519 по RFC 8032:
// SHA-512 seed с клампингом — так же делает клиент Proton) и PEM открытого
// ключа Ed25519 для сертификата.
func protonKeys(seed []byte) (wgPriv, wgPub, certPEM string, err error) {
	if len(seed) != ed25519.SeedSize {
		return "", "", "", errors.New("Proton: неверная длина seed")
	}
	der, err := x509.MarshalPKIXPublicKey(ed25519.NewKeyFromSeed(seed).Public())
	if err != nil {
		return "", "", "", err
	}
	sum := sha512.Sum512(seed)
	k := sum[:32]
	k[0] &= 248
	k[31] = k[31]&127 | 64
	priv, err := ecdh.X25519().NewPrivateKey(k)
	if err != nil {
		return "", "", "", err
	}
	return base64.StdEncoding.EncodeToString(priv.Bytes()),
		base64.StdEncoding.EncodeToString(priv.PublicKey().Bytes()),
		string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: der})), nil
}

// Коды API Proton (открытые клиенты: win-app, ResponseCodes.cs).
const (
	protonCodeKeyConflict = 2500 // ключ уже зарегистрирован
	protonCodeOldApp      = 5003
	protonCodeOldAPI      = 5005
)

// protonAPIError — отказ API Proton.
type protonAPIError struct {
	Status int
	Code   int
	Msg    string
}

func (e *protonAPIError) Error() string {
	msg := fmt.Sprintf("API Proton: HTTP %d, код %d: %s", e.Status, e.Code, e.Msg)
	switch {
	case e.Status == http.StatusUnauthorized:
		msg += " — сессия больше не действует, нажмите «Сменить ключ»"
	case e.Code == protonCodeKeyConflict:
		msg += " — ключ занят другой учётной записью, нажмите «Сменить ключ»"
	case e.Code == protonCodeOldApp || e.Code == protonCodeOldAPI:
		msg += " — Proton не принимает эту версию клиента, обновите AWG Manager"
	case e.Status == http.StatusTooManyRequests:
		msg += " — Proton ограничил число запросов, повторите позже"
	}
	return msg
}

func isProtonAuthError(err error) bool {
	var pe *protonAPIError
	return errors.As(err, &pe) && pe.Status == http.StatusUnauthorized
}

// errProtonSessionDead — Proton отверг и токен, и его обновление.
var errProtonSessionDead = errors.New("сессия ProtonVPN больше не действует")

// protonNeedsNewKey — прежним ключом не продлиться: сессии нет, а чужой
// сессии Proton этот ключ уже не отдаст. Остаётся новая запись с новым ключом.
func protonNeedsNewKey(err error) bool {
	var pe *protonAPIError
	return errors.Is(err, errProtonSessionDead) || isProtonAuthError(err) ||
		errors.As(err, &pe) && pe.Code == protonCodeKeyConflict
}

func readLimited(r io.Reader) ([]byte, error) {
	data, err := io.ReadAll(io.LimitReader(r, protonMaxBody+1))
	if err == nil && len(data) > protonMaxBody {
		err = errors.New("ответ больше допустимого")
	}
	return data, err
}

// protonLookup — адреса хоста API (переменная для тестов).
var protonLookup = net.DefaultResolver.LookupIP

// protonDo — запрос к API Proton с сессией sec (nil — без сессии).
// Адреса хоста перебираются по очереди: у api.protonvpn.ch бывает адрес,
// который принимает TCP, но молчит на TLS (стенд 02.12: 3.66.189.153 на любом
// маршруте), а сам Go после установленного соединения к другому адресу не
// переходит и сортирует их всегда одинаково.
func protonDo(ctx context.Context, c *http.Client, method, path string, sec *protonSecrets, body, out any) error {
	ctx, cancel := context.WithTimeout(ctx, protonReqTimeout)
	defer cancel()
	var raw []byte
	if body != nil {
		var err error
		if raw, err = json.Marshal(body); err != nil {
			return err
		}
	}
	u, err := url.Parse(protonAPIBase + path)
	if err != nil {
		return err
	}
	ips := []string{""} // "" — как резолвит сам клиент
	if net.ParseIP(u.Hostname()) == nil {
		if addrs, lerr := protonLookup(ctx, "ip4", u.Hostname()); lerr == nil && len(addrs) > 0 {
			ips = ips[:0]
			for _, a := range addrs {
				ips = append(ips, a.String())
			}
		}
	}
	var lastErr error
	for _, ip := range ips {
		req, err := http.NewRequestWithContext(ctx, method, u.String(), bytes.NewReader(raw))
		if err != nil {
			return err
		}
		req.Header.Set("x-pm-appversion", protonAppVersion)
		req.Header.Set("Accept", "application/vnd.protonmail.v1+json")
		if body != nil {
			req.Header.Set("Content-Type", "application/json")
		}
		if sec != nil && sec.UID != "" {
			req.Header.Set("x-pm-uid", sec.UID)
			if sec.AccessToken != "" {
				req.Header.Set("Authorization", "Bearer "+sec.AccessToken)
			}
		}
		resp, err := protonClientVia(c, ip).Do(req)
		if err != nil {
			lastErr = fmt.Errorf("API Proton: %w — %s", err, protonNetHint)
			if ctx.Err() != nil {
				break
			}
			continue
		}
		return protonReadResponse(resp, out)
	}
	return lastErr
}

// protonClientVia — клиент c, который соединяется с адресом ip вместо
// резолва хоста (SNI и Host остаются прежними).
func protonClientVia(c *http.Client, ip string) *http.Client {
	rt := c.Transport
	if rt == nil {
		rt = http.DefaultTransport
	}
	tr, ok := rt.(*http.Transport)
	if ip == "" || !ok {
		return c
	}
	t2 := tr.Clone()
	dial := t2.DialContext
	if dial == nil {
		dial = (&net.Dialer{}).DialContext
	}
	t2.DialContext = func(ctx context.Context, network, addr string) (net.Conn, error) {
		_, port, err := net.SplitHostPort(addr)
		if err != nil {
			return nil, err
		}
		return dial(ctx, network, net.JoinHostPort(ip, port))
	}
	c2 := *c
	c2.Transport = t2
	return &c2
}

func protonReadResponse(resp *http.Response, out any) error {
	defer resp.Body.Close()
	data, err := readLimited(resp.Body)
	if err != nil {
		return fmt.Errorf("API Proton: %w", err)
	}
	var env struct {
		Code  int
		Error string
	}
	_ = json.Unmarshal(data, &env)
	if resp.StatusCode != http.StatusOK || env.Code != 1000 {
		return &protonAPIError{Status: resp.StatusCode, Code: env.Code, Msg: env.Error}
	}
	if out == nil {
		return nil
	}
	if err := json.Unmarshal(data, out); err != nil {
		return fmt.Errorf("API Proton: разбор ответа: %w", err)
	}
	return nil
}

// protonFreeSession получает сессию новой учётной записи Free у стороннего сервиса.
func protonFreeSession(ctx context.Context, c *http.Client) (protonSecrets, error) {
	ctx, cancel := context.WithTimeout(ctx, protonReqTimeout)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, protonSessionURL, strings.NewReader("{}"))
	if err != nil {
		return protonSecrets{}, err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Origin", protonSessionOrig)
	req.Header.Set("Referer", protonSessionOrig+"/")
	resp, err := c.Do(req)
	if err != nil {
		return protonSecrets{}, fmt.Errorf("сервис учётных записей: %w — %s", err, protonNetHint)
	}
	defer resp.Body.Close()
	data, err := readLimited(resp.Body)
	if err != nil {
		return protonSecrets{}, fmt.Errorf("сервис учётных записей: %w", err)
	}
	var r struct {
		OK      bool   `json:"ok"`
		Error   string `json:"error"`
		Session struct {
			UID          string `json:"uid"`
			AccessToken  string `json:"accessToken"`
			RefreshToken string `json:"refreshToken"`
		} `json:"session"`
	}
	if err := json.Unmarshal(data, &r); err != nil {
		return protonSecrets{}, fmt.Errorf("сервис учётных записей: HTTP %d, ответ не разобран", resp.StatusCode)
	}
	if !r.OK || r.Session.UID == "" || r.Session.AccessToken == "" {
		return protonSecrets{}, fmt.Errorf("сервис учётных записей не выдал запись: HTTP %d: %s — повторите позже или импортируйте свой конфиг ProtonVPN", resp.StatusCode, r.Error)
	}
	return protonSecrets{UID: r.Session.UID, AccessToken: r.Session.AccessToken, RefreshToken: r.Session.RefreshToken}, nil
}

// protonRefreshToken продлевает сессию у Proton по refresh-токену. Отказ
// самого Proton — errProtonSessionDead. Статусы — те же, по которым сессию
// признаёт мёртвой веб-клиент (refreshHandlers.ts); 403, 409, 429, 5xx и
// обрыв связи значат «позже».
func protonRefreshToken(ctx context.Context, c *http.Client, sec *protonSecrets) error {
	if sec.RefreshToken == "" {
		return errProtonSessionDead
	}
	var r struct{ AccessToken, RefreshToken string }
	err := protonDo(ctx, c, http.MethodPost, "/auth/v4/refresh", &protonSecrets{UID: sec.UID}, map[string]string{
		"UID": sec.UID, "RefreshToken": sec.RefreshToken, "ResponseType": "token",
		"GrantType": "refresh_token", "RedirectURI": "https://protonmail.ch",
	}, &r)
	var pe *protonAPIError
	if errors.As(err, &pe) && (pe.Status == http.StatusBadRequest || pe.Status == http.StatusUnauthorized || pe.Status == http.StatusUnprocessableEntity) {
		return fmt.Errorf("%w: %w", errProtonSessionDead, err)
	}
	if err != nil {
		return err
	}
	if r.AccessToken == "" {
		return errors.New("API Proton: пустой токен")
	}
	sec.AccessToken = r.AccessToken
	if r.RefreshToken != "" {
		sec.RefreshToken = r.RefreshToken
	}
	return nil
}

// protonRegisterCert регистрирует ключ сертификата (из seed) на учётную
// запись сессии. Уже зарегистрированный ключ продлевается с Renew — так же
// делает «Extend» на сайте Proton; без него API отвечает, что ключ занят.
func protonRegisterCert(ctx context.Context, c *http.Client, a *ProtonAccount, now time.Time) error {
	seed, err := base64.StdEncoding.DecodeString(a.sec.Seed)
	if err != nil {
		return err
	}
	_, _, certPEM, err := protonKeys(seed)
	if err != nil {
		return err
	}
	body := map[string]any{
		"ClientPublicKey": certPEM, "Mode": "persistent", "DeviceName": "AWG Manager", "Duration": protonCertDuration,
	}
	if !a.CertExpires.IsZero() {
		body["Renew"] = true
	}
	var r struct{ ExpirationTime, RefreshTime int64 }
	if err := protonDo(ctx, c, http.MethodPost, "/vpn/v1/certificate", &a.sec, body, &r); err != nil {
		return err
	}
	a.CertExpires = time.Unix(r.ExpirationTime, 0).UTC()
	a.CertRefresh = time.Unix(r.RefreshTime, 0).UTC()
	if r.ExpirationTime == 0 {
		a.CertExpires = now.Add(7 * 24 * time.Hour)
	}
	if r.RefreshTime == 0 || a.CertRefresh.After(a.CertExpires) {
		a.CertRefresh = a.CertExpires.Add(-24 * time.Hour)
	}
	return nil
}

type protonLogical struct {
	Name        string
	ExitCountry string
	City        string
	Tier        int
	Status      int
	Load        int
	Servers     []struct {
		EntryIP         string
		X25519PublicKey string
		Status          int
	}
}

// protonFetchServers — бесплатные серверы Proton в работе, по одному
// адресу входа на логический сервер.
// Второй ответ — адреса, которые Proton сам отметил неработающими.
func protonFetchServers(ctx context.Context, c *http.Client, sec *protonSecrets) ([]ProtonServer, map[string]bool, error) {
	var r struct{ LogicalServers []protonLogical }
	if err := protonDo(ctx, c, http.MethodGet, "/vpn/v1/logicals?WithEntriesForProtocols=WireGuardUDP", sec, nil, &r); err != nil {
		return nil, nil, err
	}
	list, down := freeServers(r.LogicalServers)
	return list, down, nil
}

func freeServers(logicals []protonLogical) ([]ProtonServer, map[string]bool) {
	out := []ProtonServer{}
	working, down := map[string]bool{}, map[string]bool{}
	seen := map[string]bool{}
	for _, l := range logicals {
		for _, s := range l.Servers {
			// Один адрес бывает у нескольких записей: снят, только если не работает ни одна.
			ep := net.JoinHostPort(strings.TrimSpace(s.EntryIP), strconv.Itoa(protonPort))
			if up := l.Status == 1 && s.Status == 1; up || !working[ep] {
				working[ep], down[ep] = up, !up
			}
		}
		if l.Tier != 0 || l.Status != 1 {
			continue
		}
		for _, s := range l.Servers {
			ip, err := netip.ParseAddr(strings.TrimSpace(s.EntryIP))
			key, okKey := canonicalBase64(s.X25519PublicKey, 32)
			if s.Status != 1 || err != nil || !ip.Is4() || IsDisallowedRelayIP(ip) || !okKey {
				continue
			}
			ep := net.JoinHostPort(ip.String(), strconv.Itoa(protonPort))
			if seen[ep] {
				break
			}
			seen[ep] = true
			out = append(out, ProtonServer{Name: strings.TrimSpace(l.Name), Country: strings.ToUpper(strings.TrimSpace(l.ExitCountry)),
				City: strings.TrimSpace(l.City), Load: l.Load, Endpoint: ep, PublicKey: key})
			break
		}
	}
	sortProtonServers(out)
	if len(out) > protonMaxServers {
		out = out[:protonMaxServers]
	}
	return out, down
}

// sortProtonServers — сначала измеренные по пингу (быстрые выше), затем по нагрузке.
func sortProtonServers(list []ProtonServer) {
	sort.SliceStable(list, func(i, j int) bool {
		a, b := list[i], list[j]
		if (a.PingMs > 0) != (b.PingMs > 0) {
			return a.PingMs > 0
		}
		if a.PingMs != b.PingMs {
			return a.PingMs < b.PingMs
		}
		return a.Load < b.Load
	})
}

// parseProtonConf разбирает конфиг Proton: ключ клиента и сервер из [Peer].
// Имя сервера — первый комментарий секции [Peer] («# NL-FREE#149»).
func parseProtonConf(raw string) (priv string, srv ProtonServer, err error) {
	section := ""
	for _, line := range strings.Split(raw, "\n") {
		line = strings.TrimSpace(line)
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			section = strings.ToLower(strings.TrimSpace(line[1 : len(line)-1]))
			continue
		}
		if strings.HasPrefix(line, "#") {
			if section == "peer" && srv.Name == "" {
				srv.Name = strings.TrimSpace(strings.TrimLeft(line, "#"))
			}
			continue
		}
		k, v, ok := strings.Cut(line, "=")
		if !ok {
			continue
		}
		key, val := strings.ToLower(strings.TrimSpace(k)), trimConfValue(v)
		switch {
		case section == "interface" && key == "privatekey":
			priv = val
		case section == "peer" && key == "publickey":
			srv.PublicKey = val
		case section == "peer" && key == "endpoint":
			srv.Endpoint = val
		}
	}
	var ok bool
	if priv, ok = canonicalBase64(priv, 32); !ok {
		return "", srv, fmt.Errorf("%w: в конфиге нет PrivateKey", ErrInvalidInput)
	}
	if srv.PublicKey, ok = canonicalBase64(srv.PublicKey, 32); !ok {
		return "", srv, fmt.Errorf("%w: в конфиге нет PublicKey сервера", ErrInvalidInput)
	}
	if endpointIPv4(srv.Endpoint) == "" {
		return "", srv, fmt.Errorf("%w: Endpoint сервера должен быть IPv4-адресом с портом", ErrInvalidInput)
	}
	if err := validEndpoint(srv.Endpoint); err != nil {
		return "", srv, err
	}
	if srv.Name == "" {
		srv.Name = srv.Endpoint
	}
	// «NL-FREE#149», «CH#12» — код страны в начале имени.
	if f := strings.FieldsFunc(srv.Name, func(r rune) bool { return r == '-' || r == '#' || r == ' ' }); len(f) > 0 && len(f[0]) == 2 {
		srv.Country = strings.ToUpper(f[0])
	}
	return priv, srv, nil
}

// protonDisk — запись Proton в warpscout.json: секреты одним шифротекстом.
type protonDisk struct {
	ProtonAccount
	SecretsCipher string `json:"secretsCipher"`
}

func (s *Store) decryptProton(d *protonDisk) *ProtonAccount {
	if d == nil {
		return nil
	}
	plain, err := s.cipher.Decrypt(d.SecretsCipher)
	if err != nil {
		return nil
	}
	a := d.ProtonAccount
	if json.Unmarshal([]byte(plain), &a.sec) != nil || a.sec.PrivateKey == "" {
		return nil
	}
	return a.clone()
}

// Proton — копия учётной записи Proton или nil.
func (s *Store) Proton() *ProtonAccount {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.proton == nil {
		return nil
	}
	return s.proton.clone()
}

// ProtonKeys — открытые ключи учётной записи Proton: действующий и прежние, с
// которых туннели ещё не переведены. Есть и у записи, которую не удалось
// расшифровать: по ним туннель находит новую запись.
func (s *Store) ProtonKeys() []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Proton == nil {
		return nil
	}
	return append([]string{s.state.Proton.PublicKey}, s.state.Proton.OldKeys...)
}

// ProtonUnreadable — запись на диске есть, но не расшифровывается (секрет устройства сменился).
func (s *Store) ProtonUnreadable() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state.Proton != nil && s.proton == nil
}

// SetProton шифрует и сохраняет запись Proton (nil — удалить). Не
// записалось на диск — в памяти остаётся прежняя, но с новыми токенами:
// refresh-токен одноразовый, прежний Proton уже погасил.
func (s *Store) SetProton(a *ProtonAccount) (err error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	prevDisk, prev := s.state.Proton, s.proton
	defer func() {
		if err == nil {
			return
		}
		if next := s.state.Proton; a != nil && prev != nil && next != prevDisk && prev.PublicKey == a.PublicKey {
			d, p := *prevDisk, prev.clone()
			d.SecretsCipher, p.sec = next.SecretsCipher, a.sec
			prevDisk, prev = &d, p
		}
		s.state.Proton, s.proton = prevDisk, prev
	}()
	if a == nil {
		s.state.Proton, s.proton = nil, nil
		return s.saveLocked()
	}
	plain, err := json.Marshal(a.sec)
	if err != nil {
		return err
	}
	ct, err := s.cipher.Encrypt(string(plain))
	if err != nil {
		return err
	}
	c := a.clone()
	s.state.Proton = &protonDisk{ProtonAccount: *c, SecretsCipher: ct}
	s.proton = c
	return s.saveLocked()
}
