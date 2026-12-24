package warpscout

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"fmt"
	"net/http"
	"slices"
	"strings"
	"time"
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

// protonAuthed выполняет fn с сессией a; на отказе авторизации обновляет
// токен у Proton и повторяет один раз.
func (s *Service) protonAuthed(ctx context.Context, c *http.Client, a *ProtonAccount, fn func() error) error {
	err := fn()
	if !isProtonAuthError(err) {
		return err
	}
	// Отмена посреди ответа потеряла бы новый токен, а прежний уже использован.
	rctx, done := s.protonDetach(ctx)
	defer done()
	if err := protonRefreshToken(rctx, c, &a.sec); err != nil {
		return err
	}
	// Refresh-токен одноразовый: сохраняем до повтора, иначе сбой fn
	// оставил бы на диске уже использованный.
	if err := s.d.Store.SetProton(a); err != nil {
		return err
	}
	return fn()
}

// protonNewAccount — новая запись Free: свежий ключ, новая сессия, сертификат
// и список серверов. Хранилище и туннели не трогает. Ключ всегда новый:
// прежний принадлежит прежней учётной записи, и новой Proton его не отдаст.
func (s *Service) protonNewAccount(ctx context.Context, c *http.Client, refs []TunnelRef) (*ProtonAccount, error) {
	seed := make([]byte, 32)
	if _, err := rand.Read(seed); err != nil {
		return nil, err
	}
	priv, pub, _, err := protonKeys(seed)
	if err != nil {
		return nil, err
	}
	sec, err := protonFreeSession(ctx, c)
	if err != nil {
		return nil, err
	}
	sec.Seed, sec.PrivateKey = base64.StdEncoding.EncodeToString(seed), priv
	a := &ProtonAccount{Source: ProtonSourceFree, PublicKey: pub, sec: sec}
	if err := protonRegisterCert(ctx, c, a, s.d.Now()); err != nil {
		return nil, fmt.Errorf("сертификат ключа: %w", err)
	}
	if err := s.protonLoadServers(ctx, c, a, refs, s.d.Store.Proton()); err != nil {
		return nil, err
	}
	return a, nil
}

// protonLoadServers обновляет список серверов a; refs — туннели, prev — запись,
// на которой они стоят (при продлении — сама a).
func (s *Service) protonLoadServers(ctx context.Context, c *http.Client, a *ProtonAccount, refs []TunnelRef, prev *ProtonAccount) error {
	list, down, err := protonFetchServers(ctx, c, &a.sec)
	if err != nil {
		return fmt.Errorf("список серверов: %w", err)
	}
	if len(list) == 0 {
		return errors.New("список серверов: бесплатных серверов в работе нет — повторите позже")
	}
	if prev != nil && prev.Source == ProtonSourceFree {
		list = keepPing(append(list, protonUsedServers(refs, prev, list, down)...), prev.Servers)
	}
	a.Servers, a.ServersAt = list, s.d.Now()
	return nil
}

// protonReplace регистрирует новую запись Free и переводит на неё туннели.
// Под protonMu. Отказ до сохранения записи ничего не меняет; protonMoveError
// значит, что запись новая, а с туннелем не закончено. byUser — см. protonRenew.
func (s *Service) protonReplace(ctx context.Context, c *http.Client, byUser bool) (*ProtonAccount, error) {
	if _, err := s.protonOwners(ctx, s.d.Store.ProtonKeys()); err != nil {
		return nil, err
	}
	refs, err := s.d.Tunnels.List(ctx)
	if err != nil {
		return nil, err
	}
	// Выданную запись доводим до сохранения и при закрытой вкладке.
	ctx, done := s.protonDetach(ctx)
	defer done()
	a, err := s.protonNewAccount(ctx, c, refs)
	if err == nil {
		err = s.protonAdopt(ctx, a)
	}
	var me *protonMoveError
	if err != nil && !byUser && !errors.As(err, &me) && s.rootCtx.Err() == nil {
		s.protonStopAuto(err)
	}
	if err != nil {
		return nil, err
	}
	s.logInfo("proton", "ProtonVPN", fmt.Sprintf("Зарегистрирован новый ключ ProtonVPN Free: %d серверов, сертификат до %s", len(a.Servers), a.CertExpires.Format("02.01.2006")))
	return a, nil
}

// protonOwners — туннели на ключах keys. Туннель, которому ключ не сменить,
// — ошибка: проверяется до регистрации, чтобы не остаться с двумя ключами.
func (s *Service) protonOwners(ctx context.Context, keys []string) ([]*TunnelRef, error) {
	list, hasInv, err := s.listTunnelKeys(ctx)
	if err != nil {
		return nil, err
	}
	var out []*TunnelRef
	for _, k := range keys {
		for _, o := range s.keyOwnersInList(list, hasInv, k) {
			if o.Mode == TargetSystem {
				return nil, fmt.Errorf("%w: ключ ProtonVPN стоит в системном туннеле %q — сменить его там нельзя, удалите туннель", ErrInvalidInput, o.Name)
			}
			ref, err := s.d.Tunnels.Get(ctx, o.Mode, o.ID)
			if err != nil {
				return nil, fmt.Errorf("туннель %q: %w", o.Name, err)
			}
			if ref.Protected {
				return nil, fmt.Errorf("%w: ключ туннеля %q сменить нельзя: %s — снимите защиту и повторите", ErrInvalidInput, ref.Name, ref.ProtectReason)
			}
			out = append(out, ref)
		}
	}
	return out, nil
}

// protonOldKeys — ключи хранимой записи, которые сменит pub.
func (s *Service) protonOldKeys(pub string) []string {
	return slices.DeleteFunc(s.d.Store.ProtonKeys(), func(k string) bool { return k == pub })
}

// protonAdopt сохраняет новую запись и переводит на её ключ туннели прежней.
func (s *Service) protonAdopt(ctx context.Context, a *ProtonAccount) error {
	a.OldKeys = s.protonOldKeys(a.PublicKey)
	if cur := s.d.Store.Proton(); cur != nil {
		a.Servers = keepPing(a.Servers, cur.Servers)
	}
	if err := s.d.Store.SetProton(a); err != nil {
		return fmt.Errorf("новый ключ не сохранён, остаётся прежний: %w", err)
	}
	s.setProtonResult("", "", nil)
	return s.protonMoveTunnels(ctx, a)
}

// protonMoveError — запись Proton уже новая, но перевод туннелей не закончен.
type protonMoveError struct {
	err     error
	unsaved bool // туннели переведены, не записалось только «переведены»
}

func (e *protonMoveError) Error() string { return e.err.Error() }
func (e *protonMoveError) Unwrap() error { return e.err }

// protonMoveTunnels ставит туннелям на прежних ключах ключ записи a. Запись
// уже сохранена, поэтому отмена запроса (закрытая вкладка) перевод не
// прерывает. Что не удалось, доводит protonFinishMove, когда появится причина.
// Под protonMu.
func (s *Service) protonMoveTunnels(ctx context.Context, a *ProtonAccount) error {
	if len(a.OldKeys) == 0 {
		return nil
	}
	key := s.protonMoveKey()
	s.mu.Lock()
	s.protonMoving = true
	s.mu.Unlock()
	ctx, done := s.protonDetach(ctx)
	defer done()
	err := s.moveProtonTunnels(ctx, a)
	msg := ""
	if err != nil && len(a.OldKeys) > 0 {
		msg = err.Error()
	}
	s.mu.Lock()
	fresh := s.protonMoveErr != msg
	s.protonMoveErr = msg
	s.protonMoveTried, s.protonMoving, s.protonMoveAt = key, false, time.Now()
	s.mu.Unlock()
	if err == nil {
		return nil
	}
	if fresh || msg == "" {
		s.logWarn("proton", "ProtonVPN", err.Error())
	}
	return err
}

func (s *Service) moveProtonTunnels(ctx context.Context, a *ProtonAccount) error {
	refs, err := s.protonOwners(ctx, a.OldKeys)
	if err != nil {
		return &protonMoveError{err: err}
	}
	ids := make([]string, 0, len(refs))
	for _, ref := range refs {
		ids = append(ids, ref.ID)
	}
	s.mu.Lock()
	s.protonMoveIDs = ids
	s.mu.Unlock()
	var left, stalled error
	for _, ref := range refs {
		if s.rootCtx.Err() != nil {
			return &protonMoveError{err: errors.New("панель останавливается — перевод туннеля на новый ключ ProtonVPN продолжится после запуска")}
		}
		if !ref.Running {
			s.protonSeen(ref.ID, false) // его включение — причина, а не след этой правки
		}
		srv := s.protonServerOf(a, ref)
		if err := s.d.Tunnels.SwapEndpoint(ctx, ref.Mode, ref.ID, srv.Endpoint, SwapOptions{PeerPublicKey: srv.PublicKey, PrivateKey: a.sec.PrivateKey}); err != nil {
			if cur, gerr := s.d.Tunnels.Get(ctx, ref.Mode, ref.ID); gerr != nil || cur.LocalPublicKey != a.PublicKey {
				left = errors.Join(left, fmt.Errorf("новый ключ зарегистрирован, но туннель %q остался на прежнем: %w — перевод повторится, когда туннель освободится или включится либо вернётся интернет; чтобы не ждать, переключите в нём сервер", ref.Name, err))
				continue
			}
			// Ключ в туннель записан, не удался только перезапуск.
			stalled = errors.Join(stalled, fmt.Errorf("туннель %q получил новый ключ, но не перезапустился: %w — перезапустите его", ref.Name, err))
		}
		s.noteManualSwap(ref.Mode, ref.ID, srv.Endpoint)
		s.logInfo("proton", ref.Name, "Туннель переведён на новый ключ ProtonVPN, сервер "+srv.Name)
	}
	if left != nil {
		return &protonMoveError{err: errors.Join(left, stalled)}
	}
	old := a.OldKeys
	a.OldKeys = nil
	if err := s.d.Store.SetProton(a); err != nil {
		a.OldKeys = old
		return &protonMoveError{err: fmt.Errorf("туннели переведены на новый ключ ProtonVPN, но запись не сохранена: %w", err), unsaved: true}
	}
	if stalled != nil {
		return &protonMoveError{err: stalled}
	}
	return nil
}

// protonServerOf — сервер туннеля ref в записи a: прежний, а если в списке его
// нет — лучший из стран, разрешённых профилем автопилота этого туннеля.
func (s *Service) protonServerOf(a *ProtonAccount, ref *TunnelRef) ProtonServer {
	if srv, ok := a.server(ref.Endpoint); ok {
		return srv
	}
	for _, p := range s.d.Store.Config().Profiles {
		if p.Provider != ProviderProton || p.TargetMode != ref.Mode || p.TargetID != ref.ID {
			continue
		}
		if c := protonCandidates(a.Servers, p.Filters, ref.Endpoint); len(c) > 0 {
			return c[0]
		}
	}
	return a.Servers[0]
}

// protonFinishMove доводит перевод туннелей, начатый сменой ключа: туннель
// был занят, демон перезапустился. Неудача запоминается: снова — только по
// новой причине (protonRetry, ProtonTunnelFreed), кнопке или после запуска.
func (s *Service) protonFinishMove(ctx context.Context) {
	due := func() bool {
		if ctx.Err() != nil || !s.protonMovePending() {
			return false
		}
		key := s.protonMoveKey()
		s.mu.Lock()
		defer s.mu.Unlock()
		return s.protonMoveTried != key
	}
	if !due() {
		return
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if a := s.d.Store.Proton(); a != nil && due() {
		_ = s.protonMoveTunnels(ctx, a) // неудача — в журнале и в карточке
	}
}

// protonMoveKey — причины, известные к этой минуте. Снимается до попытки:
// причина, пришедшая во время неё, не теряется.
func (s *Service) protonMoveKey() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return fmt.Sprint(s.protonReasons, s.protonFreed)
}

func (s *Service) protonMovePending() bool {
	a := s.d.Store.Proton()
	return a != nil && len(a.OldKeys) > 0
}

// protonSwitch ставит туннелю сервер endpoint и действующий ключ записи. Под
// protonMu: смена, начатая до замены ключа, не вернёт туннелю прежний.
// protonMoveError значит, что сервер сменён, а запись не сохранена.
func (s *Service) protonSwitch(ctx context.Context, mode TargetMode, id, endpoint string) (ProtonServer, error) {
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	if err := ctx.Err(); err != nil {
		return ProtonServer{}, err // пока ждали, туннель удалили: id мог достаться другому
	}
	a, srv, err := s.protonServerFor(endpoint)
	if err != nil {
		return srv, err
	}
	if a.expired(s.d.Now()) {
		return srv, fmt.Errorf("%w: срок ключа ProtonVPN истёк — нажмите «Сменить ключ» и переключите сервер снова", ErrInvalidInput)
	}
	if err := s.d.Tunnels.SwapEndpoint(ctx, mode, id, srv.Endpoint, SwapOptions{PeerPublicKey: srv.PublicKey, PrivateKey: a.sec.PrivateKey}); err != nil {
		return srv, err
	}
	var me *protonMoveError
	if err := s.protonMoveTunnels(ctx, a); errors.As(err, &me) && me.unsaved {
		return srv, err
	}
	return srv, nil
}

// ProtonConnect подключает ProtonVPN Free: новая учётная запись и новый ключ.
// Туннели прежнего ключа переходят на новый.
func (s *Service) ProtonConnect(ctx context.Context, req ProtonConnectRequest) (*ProtonAccount, error) {
	if !req.AcceptThirdParty {
		return nil, fmt.Errorf("%w: нужно согласие на использование стороннего сервиса", ErrInvalidInput)
	}
	s.protonMu.Lock()
	defer s.protonMu.Unlock()
	c, err := s.protonHTTP(ctx, req.Ifname)
	if err != nil {
		return nil, err
	}
	return s.protonReplace(ctx, c, true)
}

// protonRenew продлевает сертификат и обновляет серверы, сохраняя каждый шаг.
// Если прежний ключ продлить нельзя, регистрирует новый. byUser — нажата
// кнопка: без оглядки на сроки. Сам AWG Manager регистрирует один раз: не
// вышло — ждёт кнопки, иначе заводил бы запись за записью. Только для Free,
// под protonMu.
func (s *Service) protonRenew(ctx context.Context, c *http.Client, a *ProtonAccount, byUser bool) (*ProtonAccount, error) {
	now := s.d.Now()
	err := func() error {
		if byUser || !now.Before(a.CertRefresh) {
			if err := s.protonAuthed(ctx, c, a, func() error { return protonRegisterCert(ctx, c, a, now) }); err != nil {
				return fmt.Errorf("сертификат ключа: %w", err)
			}
			a.NeedKey = ""
			if err := s.d.Store.SetProton(a); err != nil {
				return err
			}
		}
		if byUser || now.Sub(a.ServersAt) >= protonServersTTL || len(a.Servers) == 0 {
			refs, err := s.d.Tunnels.List(ctx)
			if err != nil {
				return err
			}
			if err := s.protonAuthed(ctx, c, a, func() error { return s.protonLoadServers(ctx, c, a, refs, a) }); err != nil {
				return err
			}
			return s.d.Store.SetProton(a)
		}
		return nil
	}()
	if protonNeedsNewKey(err) {
		s.logWarn("proton", "ProtonVPN", "Прежний ключ продлить нельзя, регистрирую новый: "+err.Error())
		return s.protonReplace(ctx, c, byUser)
	}
	return a, err
}

// protonUsedServers — серверы наших туннелей на записи Free prev, которых нет в
// свежем списке fresh. Proton каждый раз отдаёт другую часть серверов: без них
// смена ключа уводила бы туннель с рабочего сервера на случайный. Сервер, давно
// выпавший и из prev, берётся из самого туннеля. Снятые с работы (down) — нет.
func protonUsedServers(refs []TunnelRef, prev *ProtonAccount, fresh []ProtonServer, down map[string]bool) []ProtonServer {
	have := &ProtonAccount{Servers: slices.Clone(fresh)}
	var out []ProtonServer
	for _, r := range refs {
		if _, ok := have.server(r.Endpoint); ok || !r.IsProton || down[r.Endpoint] {
			continue
		}
		srv, ok := prev.server(r.Endpoint)
		if !ok {
			if r.LocalPublicKey != prev.PublicKey || r.PeerPublicKey == "" {
				continue // туннель ещё на ключе другой записи: её сервер Free не подойдёт
			}
			srv = ProtonServer{Name: r.Endpoint, Endpoint: r.Endpoint, PublicKey: r.PeerPublicKey}
		}
		out, have.Servers = append(out, srv), append(have.Servers, srv)
	}
	return out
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
	if a, err = s.protonRenew(ctx, c, a, true); err != nil {
		return nil, err
	}
	s.setProtonResult("", "", nil)
	return a, s.protonMoveTunnels(ctx, a)
}

// ProtonImport заменяет запись Proton своими конфигами; туннели прежнего
// ключа переходят на новый.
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
	if _, err := s.protonOwners(ctx, s.protonOldKeys(a.PublicKey)); err != nil {
		return nil, err
	}
	if err := s.protonAdopt(ctx, a); err != nil {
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
	for _, k := range s.d.Store.ProtonKeys() {
		inUse, owner, err := s.isAccountKeyInUse(ctx, k)
		if err != nil {
			return err
		}
		if inUse {
			return fmt.Errorf("%w: ключ ProtonVPN использует туннель %q — сначала удалите туннель; для нового ключа удалять ничего не нужно, нажмите «Сменить ключ»", ErrInvalidInput, owner)
		}
	}
	if err := s.d.Store.SetProton(nil); err != nil {
		return err
	}
	s.setProtonResult("", "", nil)
	return nil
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
	} else if cur.expired(s.d.Now()) {
		return nil, fmt.Errorf("%w: срок ключа ProtonVPN истёк — нажмите «Сменить ключ» и создайте туннель снова", ErrInvalidInput)
	}
	for _, k := range s.d.Store.ProtonKeys() {
		inUse, owner, err := s.isAccountKeyInUse(ctx, k)
		if err != nil {
			return nil, err
		}
		if !inUse {
			continue
		}
		return nil, fmt.Errorf("%w: ключ ProtonVPN уже использует туннель %q — смените сервер в нём", ErrInvalidInput, owner)
	}
	return s.d.Tunnels.Create(ctx, mode, name, conf, opts)
}
