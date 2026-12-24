package managed

import (
	"context"
	"errors"
	"fmt"
	"net"
	"slices"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

const (
	createPrivateKeyReadAttempts = 10
	createPrivateKeyReadDelay    = 200 * time.Millisecond
)

// Create creates a new managed WireGuard server interface and persists it.
// Multiple managed servers may coexist; the only collision check is on the
// allocated NDMS interface name.
//
// Ошибка с ErrASCUnverified приходит вместе с НЕ-nil сервером: он создан и
// сохранён, не сверен только ASC (R44, L4).
func (s *Service) Create(ctx context.Context, req CreateServerRequest) (*storage.ManagedServer, error) {
	switch req.Mode {
	case "":
	case ModeAWG31:
		if !req.ShouldGenerateASC() {
			return nil, fmt.Errorf("сервер AWG 3.1 создаётся только со сгенерированным ASC")
		}
		if !s.supportsASC3() {
			return nil, ErrASC3Unsupported
		}
	default:
		return nil, fmt.Errorf("неизвестный режим сервера %q", req.Mode)
	}
	endpoint, err := NormalizeEndpointHost(req.Endpoint)
	if err != nil {
		return nil, err
	}
	dns, err := normalizeServerDNS(req.DNS)
	if err != nil {
		return nil, err
	}
	// Validate; подсеть занята за этим созданием до выхода (F554).
	release, err := s.reserveServerSubnet(ctx, req.Address, req.Mask, req.ListenPort, "", anyNeighbour)
	if err != nil {
		return nil, err
	}
	defer release()

	// Find free index
	idx, err := s.queries.WGServers.FindFreeIndex(ctx)
	if err != nil {
		return nil, fmt.Errorf("не удалось подобрать свободный номер интерфейса: %w", err)
	}
	ifaceName := fmt.Sprintf("Wireguard%d", idx)

	// Resolve mask to dotted notation for storage
	mask := s.resolveMask(req.Mask)

	// Description: default to ManagedServerDescription when caller omits one,
	// preserving the legacy hardcoded value so existing behaviour is unchanged.
	description := req.Description
	if description == "" {
		description = ManagedServerDescription
	}

	// Create interface via RCI — подтверждение свежим списком на весь поток.
	iface, _, err := s.rciCreateInterface(ctx, ifaceName, false)
	if err != nil {
		return nil, fmt.Errorf("интерфейс не создан: %w", err)
	}

	// Configure all properties in a single RCI call:
	// description, security-level, listen-port, ip address, mtu, name-servers, tcp adjust-mss, up
	if err := s.rciConfigureServer(ctx, iface, description, req.Address, mask, req.ListenPort, effectiveMTU(req.MTU)); err != nil {
		// Configure мог примениться частично (адрес встал), а снос — не пройти:
		// метка «грязно» до снятия резервации, иначе следующая проверка до 2 с
		// берёт память без адреса.
		s.queries.Interfaces.Invalidate(ifaceName)
		s.cleanupInterface(ctx, iface)
		return nil, fmt.Errorf("интерфейс не настроен: %w", err)
	}
	// Адрес и порт — в карту: метка «грязно», следующее чтение (проверка
	// подсети следующего Create) берёт свежий список (П4, F546).
	s.queries.Interfaces.Invalidate(ifaceName)

	// Enable NAT by default
	if err := s.rciSetNAT(ctx, iface, true); err != nil {
		s.cleanupInterface(ctx, iface)
		return nil, fmt.Errorf("NAT не включён: %w", err)
	}

	// Read the auto-generated private key from the kernel and fail-fast if
	// unavailable. A managed server without persisted private key cannot be
	// exported/restored safely, so Create must not succeed in that state.
	privateKey, err := s.readCreatedServerPrivateKey(ctx, ifaceName)
	if err != nil {
		s.cleanupInterface(ctx, iface)
		return nil, fmt.Errorf("приватный ключ сервера не прочитан: %w", err)
	}

	// Generate/apply ASC params by default (backward-compatible) but allow
	// callers to opt out explicitly via generateAsc=false.
	//
	// ASC записан, но сверка не прочиталась (R44) — сервер не откатывается и
	// сохраняется, но Create отвечает ErrASCUnverified ВМЕСТЕ с сервером:
	// успехом это не является, handler говорит об этом пользователю (L4).
	var unverified error
	storedASC := ascDisabled
	if req.ShouldGenerateASC() {
		asc, err := s.generateDefaultASCParams(req.Mode)
		if err != nil {
			s.cleanupInterface(ctx, iface)
			return nil, fmt.Errorf("параметры обфускации не созданы: %w", err)
		}
		if storedASC, err = s.applyASCParams(ctx, iface, asc); err != nil {
			if !s.ascUnverified("create", ifaceName, err) {
				s.cleanupInterface(ctx, iface)
				return nil, fmt.Errorf("параметры обфускации не применены: %w", err)
			}
			unverified = fmt.Errorf("сервер %s создан, но параметры обфускации не сверены: %w", ifaceName, err)
			storedASC = nil // что встало на роутере, неизвестно — дочитает MigrateServerASC
		}
	}

	// Save to storage
	server := storage.ManagedServer{
		InterfaceName: ifaceName,
		Description:   description,
		Address:       req.Address,
		Mask:          mask,
		ListenPort:    req.ListenPort,
		Endpoint:      endpoint,
		DNS:           dns,
		MTU:           req.MTU,
		NATEnabled:    true,
		NATMode:       "full",
		PrivateKey:    privateKey,
		Peers:         []storage.ManagedPeer{},
		ASC:           storedASC,
	}
	if err := s.settings.AddManagedServer(server); err != nil {
		s.cleanupInterface(ctx, iface)
		return nil, fmt.Errorf("настройки сервера не сохранены: %w", err)
	}

	s.log.Info("managed server created", "interface", ifaceName, "address", req.Address, "port", req.ListenPort)
	s.appLog.Info("create", ifaceName, fmt.Sprintf("Managed server created on %s", ifaceName))
	saved := server
	return &saved, unverified
}

// Update updates the managed server's address and/or listen port.
func (s *Service) Update(ctx context.Context, id string, req UpdateServerRequest) error {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("сервер %s не найден", id)
	}

	// Проверяем только изменённое: негодное значение из прежних версий не
	// должно мешать правке остальных полей (F1036).
	if req.Endpoint != nil && *req.Endpoint != server.Endpoint {
		endpoint, err := NormalizeEndpointHost(*req.Endpoint)
		if err != nil {
			return err
		}
		req.Endpoint = &endpoint
	}
	if req.DNS != nil && *req.DNS != server.DNS {
		dns, err := normalizeServerDNS(*req.DNS)
		if err != nil {
			return err
		}
		req.DNS = &dns
	}

	// Новые подсеть и порт — за этой правкой до выхода, как у Create (F554).
	scope := anyNeighbour
	if req.Address == server.Address && s.resolveMask(req.Mask) == s.resolveMask(server.Mask) {
		scope = sameSubnet
	}
	release, err := s.reserveServerSubnet(ctx, req.Address, req.Mask, req.ListenPort, server.InterfaceName, scope)
	if err != nil {
		return err
	}
	defer release()

	mask := s.resolveMask(req.Mask)
	if req.Address != server.Address || mask != server.Mask {
		// Подсеть и адреса пиров — под блокировкой правок пиров до выхода:
		// добавленный параллельно пир остался бы в прежней подсети (F1037).
		defer s.LockPeerSubnets()()
		if server, ok = s.settings.GetManagedServerByID(id); !ok {
			return fmt.Errorf("сервер %s не найден", id)
		}
		if err := peersFitSubnet(server.Peers, req.Address, mask); err != nil {
			return err
		}
	}

	// Build the set of NDMS-side mutations and send them in a single atomic
	// RCI POST. Either every change applies or the whole payload is rejected,
	// so router and storage cannot end up partially diverged on a multi-leg
	// edit. Description's empty current value is treated as the legacy
	// default (ManagedServerDescription) for the changed-check so the first
	// edit on a pre-Description-field server doesn't spuriously emit a
	// no-op rename to the default.
	changes := updateServerChanges{}
	if req.Description != nil {
		currentDesc := server.Description
		if currentDesc == "" {
			currentDesc = ManagedServerDescription
		}
		newDesc := *req.Description
		if newDesc == "" {
			newDesc = ManagedServerDescription
		}
		if newDesc != currentDesc {
			changes.descriptionSet = true
			changes.description = newDesc
		}
	}
	if req.ListenPort != server.ListenPort {
		changes.portSet = true
		changes.port = req.ListenPort
	}
	if req.Address != server.Address || mask != server.Mask {
		changes.addressChanged = true
		changes.oldAddress = server.Address
		changes.oldMask = server.Mask
		changes.newAddress = req.Address
		changes.newMask = mask
	}
	// MTU follows the documented pointer contract: non-nil = set. The set is
	// emitted unconditionally (idempotent) — comparing against storage would
	// skip legacy servers whose interface never had an MTU applied.
	if req.MTU != nil {
		changes.mtuSet = true
		changes.mtu = effectiveMTU(*req.MTU)
	}
	// Интерфейс нужен, только когда есть что слать в NDMS: правка одних
	// полей записи (endpoint, DNS) проходит и у сервера со снятым интерфейсом.
	var iface query.Confirmed
	if changes != (updateServerChanges{}) {
		if iface, err = s.requireServer(ctx, server.InterfaceName); err != nil {
			return err
		}
		if err := s.rciUpdateServer(ctx, iface, changes); err != nil {
			// Ответ мог потеряться после применения (таймаут) — новый адрес на
			// роутере: метка «грязно» до снятия резервации, как в Create (Q1).
			s.queries.Interfaces.Invalidate(server.InterfaceName)
			return fmt.Errorf("новые настройки не применены: %w", err)
		}
		// Новые адрес/порт — в запись кэша: по ней проверяются подсети (П4).
		s.queries.Interfaces.Invalidate(server.InterfaceName)
	}

	// Сменилась подсеть → пересобрать LAN ACL под новую peer-подсеть, иначе
	// AWGM_<iface> продолжит permit'ить старый src-диапазон. Preflight в
	// applyLANSegmentsRaw гарантирует, что невалидный запрос (неизвестный
	// сегмент, недоступный каталог) не начнёт разрушать рабочий ACL.
	if changes.addressChanged && len(server.LANSegments) > 0 {
		// Сети пиров прочитаны под блокировкой их правок (выше; см. SetLANSegments).
		// Строки прежней подсети — наши: без этого они остались бы в списке.
		var former []string
		if old, err := parseManagedSubnet(changes.oldAddress, changes.oldMask); err == nil {
			former = []string{old.String()}
		}
		err := s.applyLANSegmentsRaw(ctx, iface, req.Address, mask, server.LANSegments, serverPeerSubnets(server.Peers), former)
		if err != nil {
			// Роутер уже сменил подсеть (rciUpdateServer выше), но storage ещё
			// хранит старую — рассинхрон до следующего успешного Update. Это
			// fail-closed по доступу (ACL не пересобран → сегмент недоступен),
			// восстановимо повтором Update; явно логируем, чтобы не было тихо.
			s.log.Warn("LAN ACL rebuild failed after subnet change; router/storage out of sync until next Update",
				"error", err, "interface", server.InterfaceName, "newAddress", req.Address)
			return fmt.Errorf("доступ к LAN-сегментам не настроен: %w", err)
		}
	}

	// Update storage. Required fields (Address, Mask, ListenPort) were
	// validated above. Optional fields (Description, Endpoint, DNS, MTU)
	// use pointer semantics: nil = preserve existing, non-nil = set
	// (including empty/zero, which CLEARS the field).
	if err := s.settings.UpdateManagedServer(id, func(sv *storage.ManagedServer) error {
		sv.Address = req.Address
		sv.Mask = mask
		sv.ListenPort = req.ListenPort
		if req.Description != nil {
			sv.Description = *req.Description
		}
		if req.Endpoint != nil {
			sv.Endpoint = *req.Endpoint
		}
		if req.DNS != nil {
			sv.DNS = *req.DNS
		}
		if req.MTU != nil {
			sv.MTU = *req.MTU
		}
		return nil
	}); err != nil {
		return fmt.Errorf("настройки сервера не сохранены: %w", err)
	}

	s.log.Info("managed server updated", "interface", server.InterfaceName, "address", req.Address, "port", req.ListenPort)
	s.appLog.Info("update", server.InterfaceName, fmt.Sprintf("Managed server updated on %s", server.InterfaceName))
	return nil
}

// natStaticTargets отдаёт выходы для static-NAT режима internet-only: ВСЕ
// интерфейсы с `ip global`. Один дефолт-WAN недостаточен: `no ip nat` снимает
// маскарад на каждом выходе сразу, и клиентский трафик сервера, уходящий
// политикой или селективом в VPN-интерфейс, оставался бы с приватным адресом
// источника. OpkgTun сознательно НЕ исключаются (в отличие от
// policyTunSNATTargets): семантика internet-only — «как full, но не в LAN», а
// full подменяет источник во всех OpkgTun и сегодня. running-config не
// прочитался или `ip global` нигде нет → fallback на дефолт-WAN (прежнее
// поведение).
func (s *Service) natStaticTargets(ctx context.Context) ([]string, error) {
	if s.queries != nil && s.queries.RunningConfig != nil {
		exits, err := s.queries.RunningConfig.GlobalEgressInterfaces(ctx)
		if err != nil {
			s.log.Warn("static-NAT цели деградировали до одного WAN: running-config недоступен", "error", err)
			s.appLog.Warn("nat", "internet-only", "running-config недоступен ("+err.Error()+"): static NAT только на WAN по умолчанию")
		}
		if err == nil && len(exits) == 0 {
			s.appLog.Warn("nat", "internet-only", "в running-config нет ни одного `ip global`: static NAT только на WAN по умолчанию")
		}
		if err == nil && len(exits) > 0 {
			return exits, nil
		}
	}
	if s.queries == nil || s.queries.Routes == nil {
		return nil, fmt.Errorf("internet-only требует Routes-провайдер")
	}
	wan, err := s.queries.Routes.GetDefaultGatewayInterface(ctx)
	if err != nil {
		return nil, fmt.Errorf("режиму «Только интернет» нужен выход в интернет, а маршрут по умолчанию не прочитан: %w", err)
	}
	return []string{wan}, nil
}

// applyNATModeRaw applies a NAT mode via RCI (no storage write). Returns the
// list of exits a static-NAT rule was created on (nil for full/none) so the
// caller can persist it for deterministic teardown. prevWANs — previously
// persisted static exits to remove in full/none; empty means the server was
// never in internet-only, so there is no static rule to remove and we skip
// it (no speculative live-WAN lookup). In internet-only prevWANs are the
// tail of the previous enable: targets are re-queried live, and whatever is
// no longer among them gets removed. Reused by restore.
//
// Выходы подтверждаются одним списком (ConfirmEach): `ip static` со ссылкой
// на отсутствующий выход — E в журнале ndm. Отсутствующая цель пропускается с
// предупреждением; не осталось ни одной — отказ до `no ip nat`, иначе
// интерфейс остался бы вовсе без подмены источника.
func (s *Service) applyNATModeRaw(ctx context.Context, iface query.Confirmed, mode string, prevWANs []string) ([]string, error) {
	ifaceName := iface.Name()
	switch mode {
	case "full":
		if err := s.rciSetNAT(ctx, iface, true); err != nil {
			return nil, fmt.Errorf("NAT не включён: %w", err)
		}
		if len(prevWANs) > 0 { // только если ранее реально ставили static (internet-only)
			if err := s.removeStaticNATs(ctx, iface, prevWANs); err != nil {
				// `ip nat` первым — без окна вовсе без подмены источника; static
				// не снят — откатываем его: прежний internet-only был без `ip nat`,
				// иначе роутер полуприменён, а запись не меняется (F555).
				if rbErr := s.rciSetNAT(ctx, iface, false); rbErr != nil {
					s.log.Warn("full rollback: disable NAT failed", "error", rbErr, "interface", ifaceName)
					s.appLog.Warn("nat", ifaceName, "откат `ip nat` не удался: "+rbErr.Error())
					return nil, errors.Join(err, fmt.Errorf("вернуть прежний NAT не удалось: %w", rbErr))
				}
				return nil, err
			}
		}
		return nil, nil
	case "internet-only":
		targets, err := s.natStaticTargets(ctx)
		if err != nil {
			return nil, err
		}
		wans, err := s.confirmWANs(ctx, append(slices.Clone(targets), prevWANs...))
		if err != nil {
			return nil, err
		}
		// Static NAT ПЕРВЫМ: при переходе из full обычный NAT держится
		// включённым до подтверждения static, поэтому сбой static не оставляет
		// iface вовсе без NAT. Откат возвращает состояние ДО вызова, а не
		// пустое: цели из prevWANs уже имели static (re-apply internet-only)
		// и их снятие увело бы интерфейс ниже исходного состояния — при уже
		// снятом `ip nat` они остались бы без подмены источника.
		applied := make([]string, 0, len(targets))
		rollback := func() {
			for _, a := range applied {
				if slices.Contains(prevWANs, a) {
					continue // стоял до вызова — оставляем
				}
				if rbErr := s.rciSetStaticNAT(ctx, iface, wans[a], false); rbErr != nil {
					s.log.Warn("internet-only rollback: remove static NAT failed", "error", rbErr, "interface", ifaceName, "target", a)
				}
			}
		}
		for _, t := range targets {
			wan, ok := wans[t]
			if !ok {
				s.appLog.Warn("nat", ifaceName, "выход "+t+" не найден в NDMS: static NAT на него не ставится")
				continue
			}
			if err := s.rciSetStaticNAT(ctx, iface, wan, true); err != nil {
				rollback()
				return nil, fmt.Errorf("NAT на выходе %s не включён: %w", t, err)
			}
			applied = append(applied, t)
		}
		if len(applied) == 0 {
			return nil, fmt.Errorf("режим «Только интернет»: ни одного из его выходов в интернет на роутере нет")
		}
		if err := s.rciSetNAT(ctx, iface, false); err != nil {
			rollback()
			return nil, fmt.Errorf("NAT не выключен: %w", err)
		}
		// Хвосты прошлого включения, не попавшие в новый список целей.
		for _, w := range prevWANs {
			wan, ok := wans[w]
			if ok && !slices.Contains(applied, w) { // выхода нет — ссылаться не на что
				if rbErr := s.rciSetStaticNAT(ctx, iface, wan, false); rbErr != nil {
					s.log.Warn("internet-only: remove stale static NAT failed", "error", rbErr, "interface", ifaceName, "target", w)
				}
			}
		}
		return applied, nil
	case "none":
		// Static снимается ПЕРВЫМ: список выходов не прочитан — ни одной
		// команды, `no ip nat` не уходит впереди (F555).
		if len(prevWANs) > 0 { // только если ранее реально ставили static (internet-only)
			if err := s.removeStaticNATs(ctx, iface, prevWANs); err != nil {
				return nil, err
			}
		}
		if err := s.rciSetNAT(ctx, iface, false); err != nil {
			return nil, fmt.Errorf("NAT не выключен: %w", err)
		}
		return nil, nil
	default:
		return nil, fmt.Errorf("неизвестный NAT-режим: %q", mode)
	}
}

// SetNATMode sets the NAT mode (full/internet-only/none) on the managed server.
func (s *Service) SetNATMode(ctx context.Context, id, mode string) error {
	defer s.LockNATMode()()
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("сервер %s не найден", id)
	}
	iface, err := s.requireServer(ctx, server.InterfaceName)
	if err != nil {
		return err
	}
	wans, err := s.applyNATModeRaw(ctx, iface, mode, server.StaticNATList())
	if err != nil {
		return err
	}
	if err := s.settings.UpdateManagedServer(id, func(sv *storage.ManagedServer) error {
		sv.NATMode = mode
		sv.NATEnabled = mode == "full"
		sv.NATStaticWANs = wans
		sv.NATStaticWAN = "" // источник правды теперь список
		return nil
	}); err != nil {
		return fmt.Errorf("настройки сервера не сохранены: %w", err)
	}
	s.log.Info("managed server NAT mode changed", "interface", server.InterfaceName, "mode", mode)
	return nil
}

// confirmWANs — выходы static NAT по одному свежему списку; в ответе только
// существующие.
func (s *Service) confirmWANs(ctx context.Context, names []string) (map[string]query.Confirmed, error) {
	if s.queries == nil || s.queries.Interfaces == nil {
		return nil, fmt.Errorf("interface store not wired")
	}
	return s.queries.Interfaces.ConfirmEach(ctx, names)
}

// removeStaticNATs снимает ip static для интерфейса по сохранённому списку;
// пустой список — fallback на текущий дефолт-WAN (back-compat для серверов
// без сохранённых выходов; дефолт не прочитан — ошибка). Отказ снятия отдельного правила — в журнал.
// Выхода нет в NDMS — правило ушло вместе с ним, ссылка на него дала бы E.
// Список не прочитан — ни одной команды и ошибка: состояние неизвестно, и
// вызывающий не вправе записать «static NAT снят» (иначе правила-сироты).
func (s *Service) removeStaticNATs(ctx context.Context, iface query.Confirmed, storedWANs []string) error {
	wans := storedWANs
	if len(wans) == 0 {
		if s.queries == nil || s.queries.Routes == nil {
			return nil
		}
		// Маршрут не прочитан — выход неизвестен: ошибка, а не «снимать
		// нечего», иначе `ip static` остаются сиротами (F556, решение 4).
		wan, err := s.queries.Routes.GetDefaultGatewayInterface(ctx)
		if err != nil {
			return fmt.Errorf("прежний NAT не снят, выход по умолчанию не прочитан: %w", err)
		}
		if wan == "" {
			return fmt.Errorf("прежний NAT не снят: выход по умолчанию не определён")
		}
		wans = []string{wan}
	}
	present, err := s.confirmWANs(ctx, wans)
	if err != nil {
		return fmt.Errorf("прежний NAT не снят: %w", err)
	}
	for _, w := range wans {
		wan, ok := present[w]
		if !ok {
			continue
		}
		if err := s.rciSetStaticNAT(ctx, iface, wan, false); err != nil {
			s.log.Warn("remove static NAT failed", "error", err, "interface", iface.Name(), "target", w)
		}
	}
	return nil
}

// SetEnabled brings the managed server interface up or down.
func (s *Service) SetEnabled(ctx context.Context, id string, enabled bool) error {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("сервер %s не найден", id)
	}

	iface, ok, err := s.confirmServer(ctx, server.InterfaceName)
	if err != nil {
		return err
	}
	if !ok {
		if !enabled {
			return nil // выключение — снос: опускать нечего (R27)
		}
		return errServerGone(server.InterfaceName)
	}
	// up/down обнуляет счётчики пиров — свежее наблюдение до команды.
	s.observeLive(ctx, server)
	if enabled {
		if err := s.rciInterfaceUp(ctx, iface); err != nil {
			return err
		}
	} else {
		if err := s.rciInterfaceDown(ctx, iface); err != nil {
			return fmt.Errorf("интерфейс не выключен: %w", err)
		}
	}

	s.log.Info("managed server toggled", "interface", server.InterfaceName, "enabled", enabled)
	return nil
}

// RestartOrStart restarts a running managed server or starts a stopped one.
// The desired/persisted state is not changed: this only flips the NDMS
// interface state so clients connected through the server can recover without
// requiring a second frontend request.
func (s *Service) RestartOrStart(ctx context.Context, id string) error {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("сервер %s не найден", id)
	}

	iface, err := s.requireServer(ctx, server.InterfaceName)
	if err != nil {
		return err
	}
	// Перезапуск обнуляет счётчики пиров — свежее наблюдение до команд.
	s.observeLive(ctx, server)
	stats, err := s.GetStats(ctx, id)
	wasUp := err == nil && stats != nil && stats.Status == "up"

	if wasUp {
		if err := s.rciInterfaceDown(ctx, iface); err != nil {
			return fmt.Errorf("интерфейс не выключен: %w", err)
		}
		time.Sleep(1200 * time.Millisecond)
	}

	if err := s.rciInterfaceUp(ctx, iface); err != nil {
		return err
	}

	s.log.Info("managed server restart-or-start", "interface", server.InterfaceName, "wasUp", wasUp)
	s.appLog.Info("restart", server.InterfaceName, "Managed server restart/start command completed")
	return nil
}

// Delete removes the managed server and all its peers.
//
// Order matters: NDMS interface deletion happens FIRST. If it fails, storage
// stays intact so the next attempt can retry. Otherwise we'd leak an orphan
// kernel/NDMS interface with no storage entry to clean it up later — which is
// especially bad in the multi-server world (the user might re-create a server
// at the same Wireguard<N> slot and collide with the orphan).
//
// Интерфейс подтверждается одним свежим списком (F546, F547). Список не
// прочитан — отказ без команд, запись остаётся для повтора. Интерфейса нет
// (снят мимо панели) — снимать нечего: ни одной команды (каждая по
// отсутствующему дала бы фантом или E), запись удаляется. Есть — NAT и static
// NAT снимаются best-effort (errors logged via appLog, visible in /logs),
// затем `no interface`; `down` не шлём — интерфейс уходит целиком.
func (s *Service) Delete(ctx context.Context, id string) error {
	defer s.LockNATMode()()
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("сервер %s не найден", id)
	}

	iface, present, err := s.confirmServer(ctx, server.InterfaceName)
	if err != nil {
		return fmt.Errorf("сервер не удалён: %w", err)
	}
	if present {
		// Disable NAT if enabled — best-effort. NAT cleanup is opportunistic;
		// rciDeleteInterface below removes the interface regardless.
		if server.NATMode == "full" {
			if err := s.rciSetNAT(ctx, iface, false); err != nil {
				s.log.Warn("failed to disable NAT during delete", "error", err, "interface", server.InterfaceName)
				s.appLog.Warn("delete", server.InterfaceName, fmt.Sprintf("Failed to disable NAT before delete: %v (continuing)", err))
			}
		}
		if server.NATMode == "internet-only" {
			if err := s.removeStaticNATs(ctx, iface, server.StaticNATList()); err != nil {
				s.appLog.Warn("delete", server.InterfaceName, fmt.Sprintf("Static NAT not removed before delete: %v (continuing)", err))
			}
		}
		if len(server.LANSegments) > 0 {
			// Сервер удаляется вместе с интерфейсом: список снимаем целиком
			// (best-effort), чужим строкам больше не к чему относиться.
			if s.commands != nil && s.commands.Interfaces != nil {
				s.clearLANACL(ctx, iface)
			}
		}

		// Delete interface (removes all peers too). This is the CRITICAL step:
		// if it fails we MUST NOT proceed with the storage delete, otherwise we
		// leak an orphan kernel/NDMS interface that has no storage entry to
		// retry the cleanup from.
		if err := s.rciDeleteInterface(ctx, iface); err != nil {
			s.appLog.Warn("delete", server.InterfaceName, fmt.Sprintf("Failed to delete NDMS interface: %v", err))
			return fmt.Errorf("интерфейс не удалён: %w", err)
		}
	} else {
		s.appLog.Info("delete", server.InterfaceName, "интерфейса нет в NDMS — снимать нечего, удаляем запись")
	}

	// Delete from storage
	if err := s.settings.DeleteManagedServer(id); err != nil {
		return fmt.Errorf("сервер не удалён из настроек: %w", err)
	}
	s.traffic.forgetServer(server.InterfaceName)

	s.log.Info("managed server deleted", "interface", server.InterfaceName)
	s.appLog.Info("delete", server.InterfaceName, "Managed server deleted")
	return nil
}

// DeleteIfExists deletes every persisted managed server. Used by the cleanup
// service on uninstall — best-effort, errors on individual servers are
// returned but later servers still get a chance to be deleted.
func (s *Service) DeleteIfExists(ctx context.Context) error {
	servers := s.settings.GetManagedServers()
	if len(servers) == 0 {
		return nil
	}
	var firstErr error
	for _, sv := range servers {
		if err := s.Delete(ctx, sv.InterfaceName); err != nil && firstErr == nil {
			firstErr = err
		}
	}
	return firstErr
}

// List returns every persisted managed server.
func (s *Service) List() []storage.ManagedServer {
	return s.settings.GetManagedServers()
}

// Get returns the managed server with the given id, or an error if not found.
func (s *Service) Get(id string) (*storage.ManagedServer, error) {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return nil, fmt.Errorf("сервер %s не найден", id)
	}
	return server, nil
}

// GetStats returns runtime statistics for the managed server and its peers from RCI.
func (s *Service) GetStats(ctx context.Context, id string) (*ManagedServerStats, error) {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return nil, fmt.Errorf("сервер %s не найден", id)
	}

	wgServer, err := s.queries.WGServers.Get(ctx, server.InterfaceName)
	if err != nil {
		return nil, fmt.Errorf("состояние сервера не прочитано: %w", err)
	}
	// WGServers.Get — кэш на 30 с; живые поля пиров — из PeerStore, его
	// держит тёплым поллер метрик (тот же класс, что F476 у системных
	// серверов). Сбой чтения оставляет данные кэша и не логируется — поллер
	// пишет ту же ошибку на каждом тике.
	//
	// Накопленный итог (peerTraffic) наблюдается только по пирам живого
	// ответа: цифры кэша списка старые, их наблюдение сочлось бы обнулением.
	// Пир без живых цифр (сбой чтения, нет в ответе) отдаётся последним
	// наблюдённым итогом, без него — цифрами кэша списка; учёт не меняется.
	srv := *wgServer
	var totals map[string]counts
	if s.queries.Peers != nil {
		if live, t, ok := s.liveTotals(ctx, server.InterfaceName); ok {
			srv = query.WithLivePeers(srv, live)
			totals = t
		}
	}
	wgServer = &srv

	peers := make([]ManagedPeerStats, 0, len(wgServer.Peers))
	for _, p := range wgServer.Peers {
		rx, tx := p.RxBytes, p.TxBytes
		t, ok := totals[p.PublicKey]
		if !ok {
			t, ok = s.traffic.total(server.InterfaceName, p.PublicKey)
		}
		if ok {
			rx, tx = t.rx, t.tx
		}
		peers = append(peers, ManagedPeerStats{
			PublicKey:     p.PublicKey,
			Endpoint:      p.Endpoint,
			RxBytes:       rx,
			TxBytes:       tx,
			LastHandshake: p.LastHandshake,
			Online:        p.Online,
		})
	}

	return &ManagedServerStats{
		Status: wgServer.Status,
		Peers:  peers,
	}, nil
}

// validateServerParams — проверка параметров сервера. inflight/inflightPorts —
// резервации серверов в создании или правке (F554), снятые ДО чтения списка:
// операция, снявшая резервацию после этого, уже поставила адрес на роутере
// (Invalidate) и запись в хранилище, и список и хранилище её видят.
func (s *Service) validateServerParams(ctx context.Context, address, mask string, port int, excludeIface string, scope neighbourScope, inflight []usedSubnet, inflightPorts []usedPort) error {
	if net.ParseIP(address) == nil {
		return fmt.Errorf("неверный IP-адрес: %s", address)
	}
	if port < 1 || port > 65535 {
		return fmt.Errorf("неверный порт: %d (нужен от 1 до 65535)", port)
	}
	prefix, err := maskToPrefix(mask)
	if err != nil {
		return err
	}
	if prefix < 16 || prefix > 30 {
		return fmt.Errorf("неверная маска: /%d (нужна от /16 до /30)", prefix)
	}

	if err := validateRFC1918(address); err != nil {
		return err
	}

	cidr, err := parseManagedSubnet(address, mask)
	if err != nil {
		return err
	}
	if err := validateHostAddress(address, cidr); err != nil {
		return err
	}

	usedPorts, err := s.listUsedListenPorts(ctx, excludeIface)
	if err != nil {
		// Занятость не проверить — отказ, а не пропуск (как подсеть, F573).
		return fmt.Errorf("проверка занятости порта: %w", err)
	}
	if portConflict := findPortConflict(port, append(usedPorts, inflightPorts...)); portConflict != nil {
		return fmt.Errorf("порт %d уже используется: %s", port, portConflict.owner)
	}

	if scope == sameSubnet {
		return nil
	}
	used, err := s.listUsedSubnets(ctx, excludeIface)
	if err != nil {
		// Пересечение не проверить — отказ, а не пропуск (F573, решение 4).
		return fmt.Errorf("проверка пересечения подсети: список интерфейсов: %w", err)
	}
	if scope == workingNeighbour {
		used = slices.DeleteFunc(used, func(u usedSubnet) bool { return u.off })
	}
	used = append(used, inflight...)
	if conflict := findConflict(cidr, used); conflict != nil {
		return fmt.Errorf("подсеть %s пересекается с интерфейсом «%s» (%s)", cidr.String(), conflict.label, conflict.cidr.String())
	}
	return nil
}

func (s *Service) resolveMask(mask string) string {
	if prefix, err := maskToPrefix(mask); err == nil {
		m := net.CIDRMask(prefix, 32)
		return net.IP(m).String()
	}
	return mask
}

func (s *Service) cleanupInterface(ctx context.Context, iface query.Confirmed) {
	_ = s.rciDeleteInterface(ctx, iface)
}

func (s *Service) readCreatedServerPrivateKey(ctx context.Context, ifaceName string) (string, error) {
	var lastErr error
	for attempt := 1; attempt <= createPrivateKeyReadAttempts; attempt++ {
		kernelName := s.resolveKernelName(ctx, ifaceName)
		if kernelName == "" {
			lastErr = fmt.Errorf("имя интерфейса в ядре ещё неизвестно")
		} else {
			pk, err := readKernelPrivateKeyWith(ctx, kernelName, s.wgRun)
			if err != nil {
				lastErr = err
			} else if strings.TrimSpace(pk) == "" {
				lastErr = fmt.Errorf("ключ интерфейса %s пуст", kernelName)
			} else {
				return strings.TrimSpace(pk), nil
			}
		}

		if attempt == createPrivateKeyReadAttempts {
			break
		}
		select {
		case <-ctx.Done():
			return "", ctx.Err()
		case <-time.After(createPrivateKeyReadDelay):
		}
	}
	return "", fmt.Errorf("попыток %d: %w", createPrivateKeyReadAttempts, lastErr)
}

// permitRule — одно правило permit (src→dst) для ACL; seg — имя сегмента dst.
type permitRule struct {
	srcSub, srcMask, dstSub, dstMask, seg string
}

// line — правило в форме строки running-config.
func (r permitRule) line() string {
	return fmt.Sprintf("permit ip %s %s %s %s", r.srcSub, r.srcMask, r.dstSub, r.dstMask)
}

// resolveLANSegmentsPlan валидирует peer-подсеть и каждый запрошенный сегмент
// против каталога бриджей БЕЗ обращения к роутеру. Возвращает правила permit
// или ошибку, если сегмент неизвестен/подсеть не парсится. Вызывать ДО
// удаления существующего ACL — тогда плохой запрос не ломает рабочий доступ.
//
// Источники: подсеть сервера, затем сети за клиентом (peerNets, CIDR) —
// интерфейс сервера private, и без своего permit трафик из них в LAN режет
// isolate-private (#713). Порядок правил: источник × сегмент, как переданы.
func resolveLANSegmentsPlan(addr, mask string, peerNets, segments []string, bridges []query.LANBridge) ([]permitRule, error) {
	srcs, err := lanACLSources(addr, mask, peerNets)
	if err != nil {
		return nil, err
	}
	return segmentRules(srcs, segments, bridges)
}

// lanACLSources — подсеть сервера и сети nets: источники правил списка.
func lanACLSources(addr, mask string, nets []string) ([]*net.IPNet, error) {
	cidr, err := parseManagedSubnet(addr, mask)
	if err != nil {
		return nil, fmt.Errorf("подсеть сервера: %w", err)
	}
	parsed, err := parseCIDRs(nets)
	if err != nil {
		return nil, err
	}
	return append([]*net.IPNet{cidr}, parsed...), nil
}

// segmentRules — permit каждого источника в каждый сегмент (сегменты
// резолвятся по каталогу бриджей; неизвестный — ошибка до RCI).
func segmentRules(srcs []*net.IPNet, segments []string, bridges []query.LANBridge) ([]permitRule, error) {
	byName := make(map[string]query.LANBridge, len(bridges))
	for _, b := range bridges {
		byName[b.Name] = b
	}
	dsts := make([]*net.IPNet, 0, len(segments))
	for _, seg := range segments {
		b, ok := byName[seg]
		if !ok {
			return nil, fmt.Errorf("%w: %q", ErrUnknownLANSegment, seg)
		}
		segCidr, err := parseManagedSubnet(b.Address, b.Mask)
		if err != nil {
			return nil, fmt.Errorf("подсеть сегмента «%s»: %w", seg, err)
		}
		dsts = append(dsts, segCidr)
	}
	rules := make([]permitRule, 0, len(srcs)*len(dsts))
	for _, src := range srcs {
		for i, dst := range dsts {
			rules = append(rules, permitRule{
				srcSub:  src.IP.String(),
				srcMask: net.IP(src.Mask).String(),
				dstSub:  dst.IP.String(),
				dstMask: net.IP(dst.Mask).String(),
				seg:     segments[i],
			})
		}
	}
	return rules, nil
}

func parseCIDRs(cidrs []string) ([]*net.IPNet, error) {
	out := make([]*net.IPNet, 0, len(cidrs))
	for _, c := range cidrs {
		_, n, err := net.ParseCIDR(c)
		if err != nil {
			return nil, fmt.Errorf("сеть за клиентом %s: %w", c, err)
		}
		out = append(out, n)
	}
	return out, nil
}

// serverPeerSubnets — сети за клиентом всех пиров сервера, в порядке пиров.
func serverPeerSubnets(peers []storage.ManagedPeer) []string {
	var out []string
	for _, p := range peers {
		out = append(out, p.RemoteSubnets...)
	}
	return out
}

// applyLANSegmentsRaw приводит список `AWGM_<iface>` к плану, не трогая storage.
// План и чтение списка — до первой мутации: плохой запрос и нечитаемый
// running-config не меняют рабочий доступ.
//
// Список сверяется, а не пересобирается. Веб-морда роутера пишет правила
// межсетевого экрана в первый привязанный `in`-список (и лишь без привязки — в
// `_WEBADMIN_<iface>`), то есть в наш: снос списка на каждом старте демона
// уносил их (#1159; бандл 5.02.B.2 + стенд 05.11). Своей считается только строка
// `permit ip <сеть сервера или пира> → <подсеть LAN-бриджа>`, остальные не наши.
// Цена решения владельца: такая же строка, написанная руками в невыбранный
// сегмент, снимется — выбор сегментов и есть весь доступ абонента в LAN.
//
// Чужой `_WEBADMIN_<iface>` не трогаем вовсе (#879), показываем в карточке
// (`foreignAcls`).
//
// peerNets — сети за клиентом пиров сервера: получают permit в те же сегменты.
// formerNets — прежние источники (старая подсеть сервера, сети до правки пира):
// их строки — тоже наши, и в плане их уже нет.
//
// Empty segments = снятие: нет чужих строк — unbind и remove, есть — только наши
// строки, список и привязка остаются пользователю.
func (s *Service) applyLANSegmentsRaw(ctx context.Context, iface query.Confirmed, addr, mask string, segments, peerNets, formerNets []string) error {
	acl := "AWGM_" + iface.Name()
	if s.commands == nil || s.commands.Interfaces == nil {
		// Снятие без подключённых команд: снимать нечем (тестовые литералы
		// Service / деградация) — прежнее поведение сохраняем.
		if len(segments) == 0 {
			return nil
		}
		return fmt.Errorf("ndms commands not wired")
	}
	aclCmd := s.commands.Interfaces

	// Preflight — собрать план до единой мутации на роутере.
	exists, bound, rules, err := s.lanACLState(ctx, iface.Name())
	if err != nil {
		return err // чьи строки в списке, неизвестно: вслепую не снимаем
	}
	if len(segments) == 0 && !exists && !bound {
		return nil
	}
	if s.queries.Interfaces == nil {
		return fmt.Errorf("interface store not wired")
	}
	bridges, err := s.lanBridges(ctx)
	if err != nil {
		return fmt.Errorf("список LAN-сегментов не прочитан: %w", err)
	}
	plan, err := resolveLANSegmentsPlan(addr, mask, peerNets, segments, bridges)
	if err != nil {
		return err // старый ACL не тронут
	}
	srcs, err := lanACLSources(addr, mask, slices.Concat(peerNets, formerNets))
	if err != nil {
		return err
	}

	inPlan := make(map[string]bool, len(plan))
	for _, r := range plan {
		inPlan[r.line()] = true
	}
	own := ownLANRules(srcs, bridges)
	var stale []permitRule
	foreign := false
	for _, line := range rules {
		if inPlan[line] {
			continue
		}
		if r, ok := own[line]; ok {
			stale = append(stale, r)
		} else {
			foreign = true
		}
	}

	if len(plan) == 0 && !foreign {
		s.clearLANACL(ctx, iface)
		return nil
	}
	// Сначала permit, потом снятие: смена сегментов не даёт разрыва доступа.
	for _, r := range plan {
		if slices.Contains(rules, r.line()) {
			continue
		}
		// Дубль толерируем (как SetPermitAllACL): чтение могло отстать от
		// записи — состояние роутера уже совпадает с планом, падать не за что.
		if err := aclCmd.ACLPermitIP(ctx, acl, r.srcSub, r.srcMask, r.dstSub, r.dstMask); err != nil && !command.IsACLDuplicate(err) {
			return fmt.Errorf("доступ %s/%s → %s не открыт: %w", r.srcSub, r.srcMask, r.seg, err)
		}
	}
	for _, r := range stale {
		if err := aclCmd.ACLRemovePermitIP(ctx, acl, r.srcSub, r.srcMask, r.dstSub, r.dstMask); err != nil {
			return fmt.Errorf("доступ %s/%s → %s не закрыт: %w", r.srcSub, r.srcMask, r.seg, err)
		}
	}
	if len(plan) == 0 || (exists && bound) {
		return nil
	}
	if err := aclCmd.ACLBind(ctx, iface, acl); err != nil {
		return err
	}
	// auto-delete: NDMS снимает список вместе с последним ссылающимся
	// интерфейсом (стенд 5.01, 2026-09-06: `no interface` унёс привязанный
	// auto-delete-список; без него после удаления сервера AWGM_OpkgTunN
	// оставались в running-config — ресурс доступа у удаляемого инстанса
	// ничего не доводит). Ставится ТОЛЬКО после bind («cannot enable
	// auto-deletion for unreferenced lists»). Отказ — не отказ применения:
	// список привязан и работает, остаток лишь переживёт интерфейс.
	if err := aclCmd.ACLAutoDelete(ctx, acl); err != nil {
		s.appLog.Warn("lan-acl", iface.Name(), "auto-delete списка "+acl+" не включён: "+err.Error())
	}
	return nil
}

// ownLANRules — строки, которые считаются нашими: каждый источник srcs в каждый
// LAN-бридж, в форме running-config. Бридж с неразбираемой подсетью пропускается:
// наших строк на него быть не может.
func ownLANRules(srcs []*net.IPNet, bridges []query.LANBridge) map[string]permitRule {
	own := make(map[string]permitRule)
	for _, b := range bridges {
		rules, err := segmentRules(srcs, []string{b.Name}, bridges)
		if err != nil {
			continue
		}
		for _, r := range rules {
			own[r.line()] = r
		}
	}
	return own
}

// clearLANACL снимает привязку и список AWGM_<iface> целиком — только когда
// чужих строк в нём нет или интерфейс удаляется — и только то, что есть: unbind без привязки и `no access-list`
// без списка NDMS отвергает `argument parse error`, и это E в журнале роутера
// (стенд 05.09, 28.09). С auto-delete unbind уносит список сам (стенд 05.09),
// поэтому после него наличие списка читается заново.
//
// Состояние не прочитано — снимаем вслепую, как до этой правки: ради ACL в
// running-config не ходим обязательно (#879), слепое снятие вредно лишь E в
// журнале. Отказы команд — Debug: пересборка идёт дальше.
func (s *Service) clearLANACL(ctx context.Context, iface query.Confirmed) {
	acl := "AWGM_" + iface.Name()
	exists, bound, _, err := s.lanACLState(ctx, iface.Name())
	if err != nil {
		s.log.Debug("ACL state unreadable, clearing blindly", "error", err, "iface", iface.Name())
		exists, bound = true, true
	}
	if bound {
		if err := s.commands.Interfaces.ACLUnbind(ctx, iface, acl); err != nil {
			s.log.Debug("unbind ACL", "error", err, "iface", iface.Name())
		}
		if exists {
			if e, _, _, err := s.lanACLState(ctx, iface.Name()); err == nil {
				exists = e
			}
		}
	}
	if exists {
		if err := s.commands.Interfaces.ACLRemove(ctx, acl); err != nil {
			s.log.Debug("remove ACL", "error", err, "iface", iface.Name())
		}
	}
}

// ListLANSegments returns the router's LAN bridge catalog for the UI picker.
func (s *Service) ListLANSegments(ctx context.Context) ([]LANSegmentDTO, error) {
	if s.queries == nil || s.queries.Interfaces == nil {
		return nil, fmt.Errorf("interface store not wired")
	}
	bridges, err := s.lanBridges(ctx)
	if err != nil {
		return nil, err
	}
	out := make([]LANSegmentDTO, 0, len(bridges))
	for _, b := range bridges {
		subnet := b.Address
		if cidr, err := parseManagedSubnet(b.Address, b.Mask); err == nil {
			subnet = cidr.String() // network CIDR, e.g. 10.10.10.0/24
		}
		// Human-readable name = NDMS description (e.g. "LAN"); fall back to
		// the NDMS id (e.g. "Bridge0") when the bridge has no description.
		label := b.Description
		if label == "" {
			label = b.Name
		}
		out = append(out, LANSegmentDTO{Name: b.Name, Label: label, Subnet: subnet})
	}
	return out, nil
}

// SetLANSegments sets the LAN segments (by NDMS bridge name) that peers of
// the managed server are allowed to reach via ACL-based forwarding.
func (s *Service) SetLANSegments(ctx context.Context, id string, segments []string) error {
	// Под блокировкой правок сетей: сети пиров для плана и запись сегментов
	// согласованы с точечными правками ACL в AddPeer/UpdatePeer/DeletePeer.
	defer s.LockPeerSubnets()()
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("сервер %s не найден", id)
	}
	iface, err := s.requireServer(ctx, server.InterfaceName)
	if err != nil {
		return err
	}
	if err := s.applyLANSegmentsRaw(ctx, iface, server.Address, server.Mask, segments, serverPeerSubnets(server.Peers), nil); err != nil {
		return err
	}
	if err := s.settings.UpdateManagedServer(id, func(sv *storage.ManagedServer) error {
		sv.LANSegments = segments
		return nil
	}); err != nil {
		return fmt.Errorf("настройки сервера не сохранены: %w", err)
	}
	s.log.Info("managed server LAN segments changed", "interface", server.InterfaceName, "segments", segments)
	segs := strings.Join(segments, ", ")
	if segs == "" {
		segs = "none"
	}
	s.appLog.Info("lan-segments", server.InterfaceName, "LAN segments changed: "+segs)
	return nil
}
