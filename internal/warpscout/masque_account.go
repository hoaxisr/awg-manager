package warpscout

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/netip"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

const (
	masqueAPIPathSuffix = "/v0a4471"
	masqueClientVer     = "a-6.35-4471"
	masqueUserAgent     = "WARP for Android"
)

type masqueRegResponse struct {
	ID          string      `json:"id"`
	Token       string      `json:"token"`
	WarpEnabled bool        `json:"warp_enabled"`
	Account     accountMeta `json:"account"`
	Config      struct {
		Peers []struct {
			PublicKey string `json:"public_key"`
			Endpoint  struct {
				V4 string `json:"v4"`
				V6 string `json:"v6"`
			} `json:"endpoint"`
		} `json:"peers"`
		Interface struct {
			Addresses struct {
				V4 string `json:"v4"`
				V6 string `json:"v6"`
			} `json:"addresses"`
		} `json:"interface"`
	} `json:"config"`
}

func resolveMasqueAPIBase(baseURL string) string {
	b := resolveAPIBase(baseURL)
	if strings.HasSuffix(b, "/v0a4005") {
		return strings.TrimSuffix(b, "/v0a4005") + masqueAPIPathSuffix
	}
	return b
}

func masqueAPIDo(ctx context.Context, c *http.Client, method, url, token string, body any, out any) error {
	var rdr io.Reader
	if body != nil {
		data, err := json.Marshal(body)
		if err != nil {
			return err
		}
		rdr = bytes.NewReader(data)
	}
	reqCtx, cancel := context.WithTimeout(ctx, apiReqTimeout)
	defer cancel()

	req, err := http.NewRequestWithContext(reqCtx, method, url, rdr)
	if err != nil {
		return err
	}
	req.Header.Set("CF-Client-Version", masqueClientVer)
	req.Header.Set("User-Agent", masqueUserAgent)
	req.Header.Set("Accept", "application/json")
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	if c == nil {
		return errors.New("HTTP-клиент не настроен")
	}
	client := *c
	client.CheckRedirect = func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}
	resp, err := client.Do(req)
	if err != nil {
		return fmt.Errorf("Cloudflare MASQUE API: %w", err)
	}
	defer resp.Body.Close()

	data, _ := io.ReadAll(io.LimitReader(resp.Body, apiMaxBody))
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		cfCode, cfMsg := parseCFAPIError(data)
		msg := strings.TrimSpace(string(data))
		if len(msg) > 300 {
			msg = msg[:300]
		}
		return &apiStatusError{Code: resp.StatusCode, Body: msg, CFCode: cfCode, CFMessage: cfMsg}
	}
	if out != nil && len(bytes.TrimSpace(data)) > 0 {
		if err := json.Unmarshal(data, out); err != nil {
			return fmt.Errorf("Cloudflare MASQUE API: разбор ответа: %w", err)
		}
	}
	return nil
}

func stripEndpointPort(raw string) string {
	s := strings.TrimSpace(raw)
	if s == "" {
		return ""
	}
	if ap, err := netip.ParseAddrPort(s); err == nil {
		return ap.Addr().String()
	}
	if strings.HasPrefix(s, "[") && strings.Contains(s, "]") {
		if end := strings.IndexByte(s, ']'); end > 1 {
			inner := s[1:end]
			if addr, err := netip.ParseAddr(inner); err == nil {
				return addr.String()
			}
		}
	}
	if idx := strings.LastIndexByte(s, ':'); idx > 0 {
		host := s[:idx]
		if addr, err := netip.ParseAddr(host); err == nil {
			return addr.String()
		}
	}
	if addr, err := netip.ParseAddr(s); err == nil {
		return addr.String()
	}
	return ""
}

// enrollMasqueWithBase регистрирует MASQUE-устройство и выполняет enrollment ECDSA P-256 (secp256r1).
func enrollMasqueWithBase(ctx context.Context, c *http.Client, baseURL string) (*MasqueAccount, error) {
	base := resolveMasqueAPIBase(baseURL)

	// Шаг 1: первичная регистрация устройства (POST /reg).
	_, wgPub, err := GenerateKeyPair()
	if err != nil {
		return nil, fmt.Errorf("генерация временного ключа: %w", err)
	}
	regBody := map[string]any{
		"key":         wgPub,
		"install_id":  "",
		"fcm_token":   "",
		"tos":         time.Now().UTC().Format(time.RFC3339),
		"model":       "PC",
		"type":        "Android",
		"locale":      "en_US",
		"key_type":    "curve25519",
		"tunnel_type": "wireguard",
	}
	var reg masqueRegResponse
	if err := masqueAPIDo(ctx, c, http.MethodPost, base+"/reg", "", regBody, &reg); err != nil {
		return nil, err
	}
	if reg.ID == "" || reg.Token == "" {
		return nil, errors.New("Cloudflare MASQUE API: в ответе нет id/token")
	}
	if !importedIDRe.MatchString(reg.ID) {
		return nil, errors.New("Cloudflare MASQUE API: некорректный id регистрации")
	}

	// Шаг 1 уже создал регистрацию в Cloudflare — при любой ошибке до успешного завершения
	// best-effort снимаем её, чтобы не плодить «осиротевшие» устройства.
	committed := false
	defer func() {
		if !committed {
			cleanupCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
			defer cancel()
			_ = deregisterMasqueWithBase(cleanupCtx, c, reg.ID, reg.Token, baseURL)
		}
	}()

	// Шаг 2: генерируем P-256 ECDSA и переводим регистрацию в secp256r1 / masque.
	ecKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return nil, fmt.Errorf("генерация ключа ECDSA P-256: %w", err)
	}
	privDER, err := x509.MarshalECPrivateKey(ecKey)
	if err != nil {
		return nil, fmt.Errorf("сериализация приватного ключа ECDSA: %w", err)
	}
	pubDER, err := x509.MarshalPKIXPublicKey(&ecKey.PublicKey)
	if err != nil {
		return nil, fmt.Errorf("сериализация публичного ключа ECDSA: %w", err)
	}
	privB64 := base64.StdEncoding.EncodeToString(privDER)
	pubB64 := base64.StdEncoding.EncodeToString(pubDER)

	patchBody := map[string]any{
		"key":          pubB64,
		"key_type":     "secp256r1",
		"tunnel_type":  "masque",
		"warp_enabled": true,
	}
	var enrolled masqueRegResponse
	if err := masqueAPIDo(ctx, c, http.MethodPatch, base+"/reg/"+reg.ID, reg.Token, patchBody, &enrolled); err != nil {
		return nil, err
	}
	if enrolled.ID == "" {
		enrolled.ID = reg.ID
	}
	if enrolled.Token == "" {
		enrolled.Token = reg.Token
	}

	peerPub := ""
	epV4 := MasqueDefaultH3Endpoint
	epV6 := MasqueDefaultH3V6
	if len(enrolled.Config.Peers) > 0 {
		p := enrolled.Config.Peers[0]
		peerPub = strings.TrimSpace(p.PublicKey)
		if host := stripEndpointPort(p.Endpoint.V4); host != "" {
			epV4 = host
		}
		if host6 := stripEndpointPort(p.Endpoint.V6); host6 != "" {
			epV6 = host6
		}
	}
	if peerPub == "" {
		return nil, errors.New("Cloudflare MASQUE API: в ответе отсутствует публичный ключ сервера")
	}

	addrV4 := strings.TrimSpace(enrolled.Config.Interface.Addresses.V4)
	if addrV4 == "" {
		addrV4 = "172.16.0.2"
	} else if parsed, err := netip.ParseAddr(addrV4); err != nil || !parsed.Is4() {
		return nil, errors.New("Cloudflare MASQUE API: некорректный IPv4-адрес интерфейса")
	}
	addrV6, err := normalizeImportedIPv6(enrolled.Config.Interface.Addresses.V6)
	if err != nil {
		addrV6 = ""
	}

	isPlus := enrolled.Account.isWarpPlus()
	lic := ""
	if isPlus {
		lic = strings.TrimSpace(enrolled.Account.License)
	}
	committed = true
	return &MasqueAccount{
		ID:             enrolled.ID,
		Token:          enrolled.Token,
		PrivateKey:     privB64,
		License:        lic,
		EndpointPubKey: peerPub,
		EndpointV4:     epV4,
		EndpointV6:     epV6,
		EndpointH2V4:   MasqueDefaultH2Endpoint,
		EndpointH2V6:   MasqueDefaultH2V6,
		AddressV4:      addrV4,
		AddressV6:      addrV6,
		AccountType:    enrolled.Account.AccountType,
		WarpPlus:       isPlus,
		HasToken:       enrolled.ID != "" && enrolled.Token != "",
		CreatedAt:      time.Now().UTC(),
	}, nil
}

// enrollMasqueAccount через существующую цепочку обхода ТСПУ (WAN -> TLS-split -> fallback proxy/VPN).
func (s *Service) enrollMasqueAccount(ctx context.Context, license string) (*MasqueAccount, LicenseWarning, error) {
	var enrolled *MasqueAccount
	if err := s.doAccountOpWithBase(ctx, RegisterOptions{}, func(hc *http.Client, base string) error {
		acct, err := enrollMasqueWithBase(ctx, hc, base)
		if err != nil {
			return err
		}
		enrolled = acct
		return nil
	}); err != nil {
		return nil, "", err
	}

	var licWarn LicenseWarning
	license = strings.TrimSpace(license)
	if license != "" {
		// Привязываем ключ WARP+ поверх отдельной учётной записи MASQUE (best-effort).
		tmpAcct := &Account{ID: enrolled.ID, Token: enrolled.Token}
		licErr := s.doAccountOpWithBase(ctx, RegisterOptions{}, func(hc *http.Client, base string) error {
			return applyLicenseWithBase(ctx, hc, tmpAcct, license, base)
		})
		if licErr != nil {
			licWarn = licenseWarningFor(licErr)
			s.logWarn("masque-license", enrolled.ID, "не удалось привязать лицензию WARP+: "+licErr.Error())
		} else {
			enrolled.License = license
			enrolled.WarpPlus = tmpAcct.WarpPlus
			enrolled.AccountType = tmpAcct.AccountType
			if !enrolled.WarpPlus {
				licWarn = LicenseWarnUnverified
			}
		}
	}
	return enrolled, licWarn, nil
}

// deregisterMasqueWithBase снимает регистрацию MASQUE-устройства (DELETE /reg/{id}).
// HTTP 404 считается успехом (устройство уже удалено у Cloudflare).
func deregisterMasqueWithBase(ctx context.Context, c *http.Client, id, token, baseURL string) error {
	id = strings.TrimSpace(id)
	token = strings.TrimSpace(token)
	if id == "" || token == "" {
		return nil
	}
	if !importedIDRe.MatchString(id) {
		return nil
	}
	base := resolveMasqueAPIBase(baseURL)
	err := masqueAPIDo(ctx, c, http.MethodDelete, base+"/reg/"+id, token, nil, nil)
	if err != nil && isAccountNotFound(err) {
		return nil
	}
	return err
}

const masqueDeregisterTimeout = 8 * time.Second

// deregisterMasqueAccount снимает выделенную регистрацию MASQUE-устройства у Cloudflare (best-effort).
// Никогда не вызывается для общей учётной записи, используемой другими туннелями или сканером.
func (s *Service) deregisterMasqueAccount(ctx context.Context, acct *MasqueAccount) {
	if s == nil || acct == nil || strings.TrimSpace(acct.ID) == "" || strings.TrimSpace(acct.Token) == "" {
		return
	}
	dctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), masqueDeregisterTimeout)
	defer cancel()
	err := s.doAccountOpWithBase(dctx, RegisterOptions{}, func(hc *http.Client, base string) error {
		return deregisterMasqueWithBase(dctx, hc, acct.ID, acct.Token, base)
	})
	if err != nil {
		s.logWarn("masque-deregister", acct.ID, "не удалось снять регистрацию MASQUE в Cloudflare: "+err.Error())
	}
}

// usqueConfigFile соответствует JSON-конфигу Diniboy1123/usque v4.2.1.
type usqueConfigFile struct {
	PrivateKey     string `json:"private_key"`
	EndpointV4     string `json:"endpoint_v4"`
	EndpointV6     string `json:"endpoint_v6,omitempty"`
	EndpointH2V4   string `json:"endpoint_h2_v4"`
	EndpointH2V6   string `json:"endpoint_h2_v6,omitempty"`
	EndpointPubKey string `json:"endpoint_pub_key"`
	License        string `json:"license,omitempty"`
	ID             string `json:"id"`
	AccessToken    string `json:"access_token"`
	IPv4           string `json:"ipv4"`
	IPv6           string `json:"ipv6,omitempty"`
}

// WriteUsqueConfig записывает JSON-конфиг usque с правами 0600.
func WriteUsqueConfig(path string, acct *MasqueAccount, overrideV4, overrideH2V4 string) error {
	if acct == nil || acct.PrivateKey == "" || acct.EndpointPubKey == "" {
		return errors.New("неполная учётная запись MASQUE")
	}
	epV4 := strings.TrimSpace(overrideV4)
	if epV4 == "" {
		epV4 = strings.TrimSpace(acct.EndpointV4)
	}
	if epV4 == "" {
		epV4 = MasqueDefaultH3Endpoint
	}
	epH2V4 := strings.TrimSpace(overrideH2V4)
	if epH2V4 == "" {
		epH2V4 = strings.TrimSpace(acct.EndpointH2V4)
	}
	if epH2V4 == "" {
		epH2V4 = MasqueDefaultH2Endpoint
	}
	ipv4 := strings.TrimSpace(acct.AddressV4)
	if ipv4 == "" {
		ipv4 = "172.16.0.2"
	}

	doc := usqueConfigFile{
		PrivateKey:     acct.PrivateKey,
		EndpointV4:     epV4,
		EndpointV6:     acct.EndpointV6,
		EndpointH2V4:   epH2V4,
		EndpointH2V6:   acct.EndpointH2V6,
		EndpointPubKey: acct.EndpointPubKey,
		License:        acct.License,
		ID:             acct.ID,
		AccessToken:    acct.Token,
		IPv4:           ipv4,
		IPv6:           acct.AddressV6,
	}
	data, err := json.MarshalIndent(doc, "", "  ")
	if err != nil {
		return err
	}
	return storage.AtomicWritePerm(path, data, 0o600)
}

// ValidateMasqueSNI проверяет допустимость SNI-имени перед передачей в CLI usque.
func ValidateMasqueSNI(sni string) error {
	s := strings.TrimSpace(sni)
	if s == "" || len(s) > 253 {
		return fmt.Errorf("%w: пустой или слишком длинный SNI", ErrInvalidInput)
	}
	if strings.HasPrefix(s, "-") || strings.HasPrefix(s, ".") || strings.HasSuffix(s, ".") || strings.Contains(s, "..") {
		return fmt.Errorf("%w: некорректный SNI %q", ErrInvalidInput, s)
	}
	labels := strings.Split(s, ".")
	if len(labels) < 2 {
		return fmt.Errorf("%w: SNI должен быть доменным именем (%q)", ErrInvalidInput, s)
	}
	for _, lbl := range labels {
		if len(lbl) == 0 || len(lbl) > 63 || strings.HasPrefix(lbl, "-") || strings.HasSuffix(lbl, "-") {
			return fmt.Errorf("%w: некорректный домен SNI %q", ErrInvalidInput, s)
		}
		for i := 0; i < len(lbl); i++ {
			c := lbl[i]
			ok := (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-'
			if !ok {
				return fmt.Errorf("%w: недопустимый символ в SNI %q", ErrInvalidInput, s)
			}
		}
	}
	return nil
}

// ValidateMasqueTransport нормализует транспорт MASQUE ("http3" | "http2").
func ValidateMasqueTransport(t string) (string, error) {
	switch strings.ToLower(strings.TrimSpace(t)) {
	case "", MasqueTransportHTTP3:
		return MasqueTransportHTTP3, nil
	case MasqueTransportHTTP2:
		return MasqueTransportHTTP2, nil
	default:
		return "", fmt.Errorf("%w: неизвестный транспорт MASQUE %q", ErrInvalidInput, t)
	}
}

// ValidateMasquePort проверяет порт подключения MASQUE (0 -> 443).
func ValidateMasquePort(p int) (int, error) {
	if p == 0 {
		return MasqueDefaultPort, nil
	}
	if p < 1 || p > 65535 {
		return 0, fmt.Errorf("%w: некорректный порт MASQUE %d", ErrInvalidInput, p)
	}
	return p, nil
}
