package warpscout

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"fmt"
	"net/http"
	"strings"
)

// ProtonConnectRequest — подключение ProtonVPN Free через сторонний сервис.
type ProtonConnectRequest struct {
	// Ifname — маршрут запросов (обычно туннель WARP: с WAN API Proton может быть недоступен).
	Ifname string `json:"ifname,omitempty"`
	// AcceptThirdParty — пользователь прочитал предупреждение о стороннем сервисе.
	AcceptThirdParty bool `json:"acceptThirdParty"`
}

// ProtonImportRequest — свои конфиги Proton: ключ из первого, серверы из всех.
type ProtonImportRequest struct {
	Confs []string `json:"confs"`
}

// ProtonIfaceRequest — операция, которой нужен только маршрут.
type ProtonIfaceRequest struct {
	Ifname string `json:"ifname,omitempty"`
}

func (s *Service) protonHTTP(ctx context.Context, ifname string) (*http.Client, error) {
	if s.d.HTTP == nil {
		return nil, errors.New("HTTP-клиент не настроен")
	}
	return s.d.HTTP(s.resolveScanIface(ctx, ifname))
}

// protonKeyReplaceable — ключ cur можно заменить другим, только если на нём
// не работает туннель: иначе туннель перестал бы считаться туннелем Proton.
func (s *Service) protonKeyReplaceable(ctx context.Context, cur *ProtonAccount, newPub string) error {
	if cur == nil || cur.PublicKey == newPub {
		return nil
	}
	inUse, owner, err := s.isAccountKeyInUse(ctx, cur.PublicKey)
	if err != nil {
		return err
	}
	if inUse {
		return fmt.Errorf("%w: ключ ProtonVPN использует туннель %q — сначала удалите туннель", ErrInvalidInput, owner)
	}
	return nil
}

// protonAuthed выполняет fn с сессией; на отказе авторизации продлевает
// сессию у Proton, а если и это не вышло — берёт новую у стороннего сервиса.
func protonAuthed(ctx context.Context, c *http.Client, a *ProtonAccount, fn func() error) error {
	err := fn()
	if !isProtonAuthError(err) {
		return err
	}
	if protonRefreshToken(ctx, c, &a.sec) != nil {
		sec, serr := protonFreeSession(ctx, c)
		if serr != nil {
			return fmt.Errorf("%v; новая сессия: %w", err, serr)
		}
		a.sec.UID, a.sec.AccessToken, a.sec.RefreshToken = sec.UID, sec.AccessToken, sec.RefreshToken
	}
	return fn()
}

// ProtonConnect подключает ProtonVPN Free. Повторный вызов сохраняет ключ:
// берёт новую сессию, перевыпускает сертификат и обновляет список серверов.
func (s *Service) ProtonConnect(ctx context.Context, req ProtonConnectRequest) (*ProtonAccount, error) {
	if !req.AcceptThirdParty {
		return nil, fmt.Errorf("%w: нужно согласие на использование стороннего сервиса", ErrInvalidInput)
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	cur := s.d.Store.Proton()
	a := &ProtonAccount{Source: ProtonSourceFree}
	if cur != nil && cur.Source == ProtonSourceFree {
		a = cur
	} else {
		seed := make([]byte, 32)
		if _, err := rand.Read(seed); err != nil {
			return nil, err
		}
		a.sec.Seed = base64.StdEncoding.EncodeToString(seed)
	}
	seed, err := base64.StdEncoding.DecodeString(a.sec.Seed)
	if err != nil {
		return nil, err
	}
	if a.sec.PrivateKey, a.PublicKey, _, err = protonKeys(seed); err != nil {
		return nil, err
	}
	if err := s.protonKeyReplaceable(ctx, cur, a.PublicKey); err != nil {
		return nil, err
	}
	c, err := s.protonHTTP(ctx, req.Ifname)
	if err != nil {
		return nil, err
	}
	sec, err := protonFreeSession(ctx, c)
	if err != nil {
		return nil, err
	}
	a.sec.UID, a.sec.AccessToken, a.sec.RefreshToken = sec.UID, sec.AccessToken, sec.RefreshToken
	if err := s.protonRenew(ctx, c, a, true); err != nil {
		return nil, err
	}
	s.logInfo("proton", "ProtonVPN", fmt.Sprintf("Подключён ProtonVPN Free: %d серверов, сертификат до %s", len(a.Servers), a.CertExpires.Format("02.01.2006")))
	return a, nil
}

// protonRenew перевыпускает сертификат и обновляет серверы (force — без
// оглядки на сроки) и сохраняет запись. Только для Free, под protonMu.
func (s *Service) protonRenew(ctx context.Context, c *http.Client, a *ProtonAccount, force bool) error {
	now := s.d.Now()
	if force || !now.Before(a.CertRefresh) {
		if err := protonAuthed(ctx, c, a, func() error { return protonRegisterCert(ctx, c, a, now) }); err != nil {
			return fmt.Errorf("сертификат ключа: %w", err)
		}
	}
	if force || now.Sub(a.ServersAt) >= protonServersTTL || len(a.Servers) == 0 {
		var list []ProtonServer
		if err := protonAuthed(ctx, c, a, func() (err error) {
			list, err = protonFetchServers(ctx, c, &a.sec)
			return err
		}); err != nil {
			return fmt.Errorf("список серверов: %w", err)
		}
		if len(list) == 0 {
			return errors.New("список серверов: бесплатных серверов в работе нет")
		}
		a.Servers, a.ServersAt = keepPing(list, a.Servers), now
	}
	return s.d.Store.SetProton(a)
}

// keepPing переносит измеренный пинг на обновлённый список.
func keepPing(fresh, old []ProtonServer) []ProtonServer {
	ping := map[string]int{}
	for _, s := range old {
		ping[s.Endpoint] = s.PingMs
	}
	for i := range fresh {
		fresh[i].PingMs = ping[fresh[i].Endpoint]
	}
	sortProtonServers(fresh)
	return fresh
}

// ProtonRefresh обновляет список серверов и сертификат Free.
func (s *Service) ProtonRefresh(ctx context.Context, req ProtonIfaceRequest) (*ProtonAccount, error) {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	a := s.d.Store.Proton()
	if a == nil {
		return nil, ErrNoProtonAccount
	}
	if a.Source != ProtonSourceFree {
		return nil, fmt.Errorf("%w: серверы своих конфигов задаются импортом", ErrInvalidInput)
	}
	c, err := s.protonHTTP(ctx, req.Ifname)
	if err != nil {
		return nil, err
	}
	if err := s.protonRenew(ctx, c, a, true); err != nil {
		return nil, err
	}
	return a, nil
}

// protonMaintain продлевает сертификат и список серверов Free по срокам —
// из проверки автопилота. Ошибка только в журнал: туннель пока работает.
func (s *Service) protonMaintain(ctx context.Context, ifname string) {
	a := s.d.Store.Proton()
	if a == nil || a.Source != ProtonSourceFree {
		return
	}
	now := s.d.Now()
	if now.Before(a.CertRefresh) && now.Sub(a.ServersAt) < protonServersTTL {
		return
	}
	if !s.protonMu.TryLock() {
		return
	}
	defer s.protonMu.Unlock()
	if a = s.d.Store.Proton(); a == nil || a.Source != ProtonSourceFree {
		return
	}
	c, err := s.protonHTTP(ctx, ifname)
	if err == nil {
		err = s.protonRenew(ctx, c, a, false)
	}
	if err != nil {
		s.logWarn("proton", "ProtonVPN", "Продление не удалось: "+err.Error())
	}
}

// ProtonImport заменяет запись Proton своими конфигами.
func (s *Service) ProtonImport(ctx context.Context, req ProtonImportRequest) (*ProtonAccount, error) {
	if len(req.Confs) == 0 || len(req.Confs) > protonMaxConfs {
		return nil, fmt.Errorf("%w: нужно от 1 до %d конфигов", ErrInvalidInput, protonMaxConfs)
	}
	a := &ProtonAccount{Source: ProtonSourceCustom, ServersAt: s.d.Now()}
	seen := map[string]bool{}
	for i, raw := range req.Confs {
		priv, srv, err := parseProtonConf(raw)
		if err != nil {
			return nil, fmt.Errorf("конфиг %d: %w", i+1, err)
		}
		if i == 0 {
			a.sec.PrivateKey = priv
			if a.PublicKey, err = PublicKeyOf(priv); err != nil {
				return nil, fmt.Errorf("конфиг 1: %w", err)
			}
		}
		if !seen[srv.Endpoint] {
			seen[srv.Endpoint] = true
			a.Servers = append(a.Servers, srv)
		}
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	cur := s.d.Store.Proton()
	if err := s.protonKeyReplaceable(ctx, cur, a.PublicKey); err != nil {
		return nil, err
	}
	if cur != nil && cur.PublicKey == a.PublicKey {
		a.Servers = keepPing(a.Servers, cur.Servers)
	}
	if err := s.d.Store.SetProton(a); err != nil {
		return nil, err
	}
	s.logInfo("proton", "ProtonVPN", fmt.Sprintf("Импортированы свои конфиги ProtonVPN: %d серверов", len(a.Servers)))
	return a, nil
}

// ProtonPing измеряет ICMP-задержку до серверов через маршрут ifname.
func (s *Service) ProtonPing(ctx context.Context, req ProtonIfaceRequest) (*ProtonAccount, error) {
	if s.d.ProtonPinger == nil {
		return nil, errors.New("ICMP-проба недоступна")
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	a := s.d.Store.Proton()
	if a == nil {
		return nil, ErrNoProtonAccount
	}
	ips := make([]string, 0, len(a.Servers))
	for _, srv := range a.Servers {
		ips = append(ips, endpointIPv4(srv.Endpoint))
	}
	rtt, err := s.d.ProtonPinger(ctx, s.resolveScanIface(ctx, req.Ifname), ips)
	if err != nil {
		return nil, err
	}
	for i := range a.Servers {
		a.Servers[i].PingMs = rtt[endpointIPv4(a.Servers[i].Endpoint)]
	}
	sortProtonServers(a.Servers)
	if err := s.d.Store.SetProton(a); err != nil {
		return nil, err
	}
	return a, nil
}

// ProtonDelete удаляет запись Proton, если её ключ не занят туннелем.
func (s *Service) ProtonDelete(ctx context.Context) error {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if err := s.protonKeyReplaceable(ctx, s.d.Store.Proton(), ""); err != nil {
		return err
	}
	return s.d.Store.SetProton(nil)
}

// checkProtonTarget — туннель годится для смены сервера Proton.
func checkProtonTarget(ref *TunnelRef) error {
	if ref == nil {
		return errors.New("туннель не найден")
	}
	if ref.Protected {
		return fmt.Errorf("%w: %s", ErrProtected, ref.ProtectReason)
	}
	if !ref.IsProton {
		return ErrNotProton
	}
	return nil
}

func (s *Service) protonServerFor(endpoint string) (*ProtonAccount, ProtonServer, error) {
	a := s.d.Store.Proton()
	if a == nil {
		return nil, ProtonServer{}, ErrNoProtonAccount
	}
	srv, ok := a.server(strings.TrimSpace(endpoint))
	if !ok {
		return nil, ProtonServer{}, fmt.Errorf("%w: сервера %s нет в списке ProtonVPN", ErrInvalidInput, endpoint)
	}
	return a, srv, nil
}

// createProtonTunnel создаёт туннель на ключе Proton. Ключ на два туннеля
// не делится: сервер меняют в существующем.
func (s *Service) createProtonTunnel(ctx context.Context, mode TargetMode, name string, a *ProtonAccount, conf string, opts CreateOptions) (*TunnelRef, error) {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if cur := s.d.Store.Proton(); cur == nil || cur.PublicKey != a.PublicKey {
		return nil, fmt.Errorf("%w: учётная запись ProtonVPN сменилась — повторите", ErrInvalidInput)
	}
	inUse, owner, err := s.isAccountKeyInUse(ctx, a.PublicKey)
	if err != nil {
		return nil, err
	}
	if inUse {
		return nil, fmt.Errorf("%w: ключ ProtonVPN уже использует туннель %q — смените сервер в нём", ErrInvalidInput, owner)
	}
	return s.d.Tunnels.Create(ctx, mode, name, conf, opts)
}
