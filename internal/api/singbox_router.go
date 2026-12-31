package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/storage"
	tunnelservice "github.com/hoaxisr/awg-manager/internal/tunnel/service"
)

// ── Response DTOs ────────────────────────────────────────────────

// ── Request DTOs ─────────────────────────────────────────────────

type SingboxRouterHandler struct {
	svc             router.Service
	log             *logging.ScopedLogger
	deviceProxyRefs tunnelservice.DeviceProxyRefChecker
	routerRefs      tunnelservice.RouterRefChecker
	cascadeRefs     tunnelservice.CascadeRefChecker
	// autolistRunning — «сателлит Autolist сейчас работает» (опционально):
	// teardown объектов при работающем сателлите отвечают 409.
	autolistRunning func(r *http.Request) bool
	bus             *events.Bus
	profiles        desyncProfileCache[SingboxRouterDesyncProfile]
	profiles2       desyncProfileCache[SingboxRouterDesync2Profile]
	scan            desyncScanJob
	caps            capabilityProbe
}

// SetCapabilityProbe — возможности ядра для гейта desync2.
func (h *SingboxRouterHandler) SetCapabilityProbe(p capabilityProbe) { h.caps = p }

// SetEventBus wires the SSE event bus. Нужен странице серверов: она читает
// ingressInterfaces из этих настроек.
func (h *SingboxRouterHandler) SetEventBus(bus *events.Bus) {
	h.bus = bus
}

// Service exposes the router service so other wiring (the MCP adapter)
// works against the same instance the HTTP handlers use, rather than a
// second one with its own view of the staging draft.
func (h *SingboxRouterHandler) Service() router.Service { return h.svc }

func NewSingboxRouterHandler(svc router.Service, appLogger logging.AppLogger) *SingboxRouterHandler {
	return &SingboxRouterHandler{
		svc: svc,
		log: logging.NewScopedLogger(appLogger, logging.GroupRouting, logging.SubSingboxRouter),
	}
}

// SetOutboundRefCheckers wires device-proxy and router reference guards for
// composite-outbound deletion (refuse 409 when the tag is still selected by a
// device-proxy instance).
func (h *SingboxRouterHandler) SetOutboundRefCheckers(dp tunnelservice.DeviceProxyRefChecker, r tunnelservice.RouterRefChecker, c tunnelservice.CascadeRefChecker) {
	h.deviceProxyRefs = dp
	h.routerRefs = r
	h.cascadeRefs = c
}

// GetStatus returns the current sing-box router engine status.
//
//	@Summary		Get sing-box router status
//	@Description	Returns the singbox-router status snapshot (running, mode, policy/iptables state, rule/ruleset/outbound counts).
//	@Tags			singbox-router
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxRouterStatusResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/router/status [get]
func (h *SingboxRouterHandler) GetStatus(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	st, err := h.svc.GetStatus(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, st)
}

// SwitchMode orchestrates a routing-mode transition (off↔tproxy↔fakeip-tun↔policy-tun)
// with directional fail-closed rollback. Progress is reported out-of-band as
// "singbox-router:transition" events on the existing events SSE stream
// (GET /events) — no new stream endpoint.
//
//	@Summary		Switch singbox-router routing mode
//	@Description	Orchestrates a routing-mode transition (off↔tproxy↔fakeip-tun↔policy-tun): tears down the old mode then brings up the new one, with directional fail-closed rollback. Per-step progress is published as "singbox-router:transition" events on the existing GET /events SSE stream (see SingboxRouterTransitionData). Returns 400 INVALID_MODE for an unknown mode.
//	@Tags			singbox-router
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		SingboxRouterModeRequest	true	"Target routing mode"
//	@Success		200		{object}	OkResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		405		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/router/mode [post]
func (h *SingboxRouterHandler) SwitchMode(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	var body SingboxRouterModeRequest
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		response.BadRequest(w, "invalid request body: "+err.Error())
		return
	}
	switch body.Mode {
	case "off", "tproxy", "fakeip-tun", "policy-tun":
	default:
		response.ErrorWithStatus(w, http.StatusBadRequest,
			"invalid routing mode (want off|tproxy|fakeip-tun|policy-tun)", "INVALID_MODE")
		return
	}
	mode := body.Mode
	if mode != "off" {
		sr, err := h.svc.GetSettings(r.Context())
		if err != nil {
			h.handleErr(w, "mode-switch", err)
			return
		}
		if strings.EqualFold(sr.RoutingEngine, "firc") {
			h.handleErr(w, "mode-switch", router.ErrExternalRoutingEngineActive)
			return
		}
	}
	go func() {
		if err := h.svc.SwitchRoutingMode(context.Background(), mode); err != nil {
			// Terminal errors are also emitted as singbox-router:transition SSE
			// events, but the bus silently drops them with zero subscribers —
			// this log line is the only guaranteed trace of a failed switch.
			h.log.Warn("mode-switch", mode, "SwitchRoutingMode failed: "+err.Error())
		}
	}()
	// Keep the documented OkResponse shape ({"ok":true}); 200 here means
	// "transition accepted and started", progress/terminal state arrives via
	// the singbox-router:transition SSE events.
	h.log.Info("mode-switch", mode, "mode switch requested: "+mode)
	response.Success(w, map[string]bool{"ok": true})
}

// GetSettings reads singbox-router settings (policy-mode, defaults, etc.).
//
//	@Summary		Get singbox-router settings
//	@Description	Reads the current singbox-router settings (policy mode, defaults, ...).
//	@Tags			singbox-router
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxRouterSettingsResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/router/settings [get]
func (h *SingboxRouterHandler) GetSettings(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	s, err := h.svc.GetSettings(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, s)
}

// PutSettings persists singbox-router settings.
//
//	@Summary		Update singbox-router settings
//	@Description	Persists singbox-router settings. The router is restarted only when fields that affect the running config change. `routingMode`/`enabled` in the body are ignored — the routing mode is changed only via POST /singbox/router/mode.
//	@Tags			singbox-router
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		SingboxRouterSettingsData	true	"Singbox-router settings payload"
//	@Success		200		{object}	OkResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		405		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/router/settings [post]
//	@Router			/singbox/router/settings [put]
func (h *SingboxRouterHandler) PutSettings(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost && r.Method != http.MethodPut {
		response.MethodNotAllowed(w)
		return
	}
	// Теневой указатель различает «поле не прислано» и «прислано пустым»:
	// пустой fakeipPool6 ЗНАЧИМ (выключает v6), и Go zero "" от отсутствующего
	// ключа молча выключал бы его (узор дефекта PR #757, routingMode). Правило
	// encoding/json: поле меньшей глубины перехватывает ключ у embedded-
	// структуры — body.FakeIPPool6 видит JSON, embedded-поле остаётся "".
	//
	// interceptFamily — тот же узор: клиент, не знающий поля (старый фронтенд,
	// скрипт), прислал бы "" и молча выключил перехват IPv6.
	//
	// fakeipTunAddr4 — тоже: "" нормализуется в дефолт, и такой клиент молча
	// вернул бы адрес, конфликтующий с WAN, а при поднятом tun уронил бы
	// любую правку настроек отказом TUN_ADDR_LOCKED.
	var body struct {
		storage.SingboxRouterSettings
		FakeIPPool6     *string `json:"fakeipPool6"`
		InterceptFamily *string `json:"interceptFamily"`
		FakeIPTunAddr4  *string `json:"fakeipTunAddr4"`
	}
	if err := decodeBody(r, &body); err != nil {
		response.BadRequest(w, err.Error())
		return
	}
	sr := body.SingboxRouterSettings
	cur, err := h.svc.GetSettings(r.Context())
	if err != nil {
		h.handleErr(w, "request", err)
		return
	}
	sr.FakeIPPool6 = cur.FakeIPPool6
	sr.InterceptFamily = cur.InterceptFamily
	sr.FakeIPTunAddr4 = cur.FakeIPTunAddr4
	if body.FakeIPPool6 != nil {
		sr.FakeIPPool6 = *body.FakeIPPool6
	}
	if body.InterceptFamily != nil {
		sr.InterceptFamily = *body.InterceptFamily
	}
	if body.FakeIPTunAddr4 != nil {
		sr.FakeIPTunAddr4 = *body.FakeIPTunAddr4
	}
	if err := h.svc.UpdateSettings(r.Context(), sr); err != nil {
		h.handleErr(w, "request", err)
		return
	}
	if !slices.Equal(cur.IngressInterfaces, sr.IngressInterfaces) {
		h.bus.PublishInvalidated(events.ResourceServersIngress, "ingress-interfaces-changed")
	}
	h.log.Info("settings", "", "Sing-box router settings updated")
	response.Success(w, map[string]bool{"ok": true})
}

// PolicyTunNATPreview lists router segments with their current NAT mode.
//
//	@Summary		Preview policy-tun source-preserve segments
//	@Description	Returns router segments with their current NAT mode (dynamic `ip nat` / static `ip static <seg> <wan>` / none) — the editable "what will change" preview behind the policy-tun source-preserve toggle. Port-forwarding `ip static` entries (no to-interface) and the manager's own OpkgTun interfaces are excluded.
//	@Tags			singbox-router
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxRouterNATPreviewResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/router/policy-tun/nat-preview [get]
func (h *SingboxRouterHandler) PolicyTunNATPreview(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	preview, err := h.svc.PolicyTunNATPreview(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	if preview.Segments == nil {
		preview.Segments = []router.NATSegmentInfo{}
	}
	response.Success(w, map[string]any{
		"segments": preview.Segments,
		"egresses": preview.Egresses,
	})
}

// ── Staging DTOs ──────────────────────────────────────────────────

func (h *SingboxRouterHandler) handleErr(w http.ResponseWriter, action string, err error) {
	h.log.Warn(action, "", err.Error())
	switch {
	case errors.Is(err, router.ErrExternalRoutingEngineActive):
		response.ErrorWithStatus(w, http.StatusConflict, stopFircFirst, "FIRC_ACTIVE")
	case errors.Is(err, router.ErrNetfilterComponentMissing),
		errors.Is(err, router.ErrIPTablesModTProxyMissing):
		response.Error(w, err.Error(), "NETFILTER_MISSING")
	case errors.Is(err, router.ErrEntryChanged):
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "ENTRY_CHANGED")
	case errors.Is(err, router.ErrRuleSetReferenced),
		errors.Is(err, router.ErrOutboundReferenced),
		errors.Is(err, router.ErrRuleSetTagConflict),
		errors.Is(err, router.ErrOutboundTagConflict),
		errors.Is(err, router.ErrDNSServerTagConflict),
		errors.Is(err, router.ErrDNSServerReferenced):
		response.Error(w, err.Error(), "CONFLICT")
	case errors.Is(err, router.ErrRuleIndexOutOfRange),
		errors.Is(err, router.ErrDNSRuleIndexOutOfRange),
		errors.Is(err, router.ErrDNSServerIndexOutOfRange),
		errors.Is(err, router.ErrDNSServerNotFound),
		errors.Is(err, router.ErrRuleSetNotFound),
		errors.Is(err, router.ErrOutboundNotFound):
		response.Error(w, err.Error(), "NOT_FOUND")
	case errors.Is(err, router.ErrRuleSetTagUnsafe):
		// 400: тег inline-набора именует файл его артефакта — иначе два набора
		// делят один файл и затирают правила друг друга (F434, #941).
		response.Error(w, err.Error(), "RULE_SET_TAG_UNSAFE")
	case errors.Is(err, router.ErrBulkEmptyIndices),
		errors.Is(err, router.ErrBulkEmptyTags):
		// 400: empty selection for a bulk rule/ruleset mutation — nothing to do.
		response.Error(w, err.Error(), "BULK_EMPTY_SELECTION")
	case errors.Is(err, router.ErrBulkInvalidSelection):
		// 400: non-empty but invalid bulk selection (duplicate index/tag,
		// non-route rule, unknown outbound tag, non-remote rule set).
		response.Error(w, err.Error(), "BULK_INVALID_SELECTION")
	case errors.Is(err, router.ErrTransitionInProgress):
		response.Error(w, err.Error(), "TRANSITION_IN_PROGRESS")
	case errors.Is(err, router.ErrTunAddrLocked):
		response.Error(w, err.Error(), "TUN_ADDR_LOCKED")
	case errors.Is(err, router.ErrCompositeMemberUnknown):
		// 400: member-тег композита не существует ни в одном каталоге (#567).
		response.Error(w, router.ClientMessage(err, router.ErrCompositeMemberUnknown), "COMPOSITE_MEMBER_UNKNOWN")
	case errors.Is(err, router.ErrCompositeOwnedBySubscription):
		response.Error(w, router.ClientMessage(err, router.ErrCompositeOwnedBySubscription), "COMPOSITE_OWNED_BY_SUBSCRIPTION")
	case errors.Is(err, router.ErrOutboundInvalid):
		// 400: форма outbound не прошла проверку — ошибка ввода, не сбой.
		response.Error(w, err.Error(), "OUTBOUND_INVALID")
	case errors.Is(err, router.ErrInvalidMatchers),
		errors.Is(err, router.ErrDNSInvalidServer):
		response.Error(w, err.Error(), "INVALID_MATCHERS")
	case errors.Is(err, router.ErrQoSClassesInvalid):
		// 400 with the detailed Russian message (DSCP range/duplicate/limit/
		// outbound) intact so the settings UI can surface it verbatim.
		response.Error(w, err.Error(), "QOS_CLASSES_INVALID")
	case errors.Is(err, router.ErrIP6TablesMissing):
		// 400: выбран перехват IPv6, а пакета ip6tables на роутере нет.
		response.Error(w, err.Error(), "IP6TABLES_MISSING")
	case errors.Is(err, router.ErrIPv6BypassInactive):
		// 400: IPv6-подсети в исключениях при неработающем перехвате IPv6.
		response.Error(w, err.Error(), "IPV6_BYPASS_INACTIVE")
	case errors.Is(err, router.ErrDNSChainTagReserved):
		// 400: пространство тегов awgm-dns-* принадлежит оверлею DNS-пресета —
		// занять его пользовательским правилом нельзя.
		response.Error(w, err.Error(), "DNS_TAG_RESERVED")
	case errors.Is(err, router.ErrDNSRuleManaged):
		// 400: правило принадлежит оверлею DNS-пресета — править/двигать его
		// пользователь не может.
		response.Error(w, err.Error(), "DNS_RULE_MANAGED")
	case errors.Is(err, router.ErrBindNotSelectable):
		// 400: bind_interface вне каталога — ввод пользователя, не сбой (F429).
		response.Error(w, err.Error(), "BIND_NOT_SELECTABLE")
	case errors.Is(err, router.ErrBindAWGIface):
		// 400: direct на интерфейс AWG-туннеля — создаётся в «Выходах через AWG» (D1).
		response.Error(w, err.Error(), "BIND_AWG_IFACE")
	case errors.Is(err, router.ErrDNSBindAddress):
		// 400: адрес отправителя DNS-сервера — ввод пользователя, не сбой.
		response.Error(w, err.Error(), "DNS_BIND_ADDRESS_INVALID")
	case errors.Is(err, router.ErrDNSServerInvalid):
		// 400: поля DNS-сервера не прошли проверку — ввод, не сбой (F671).
		response.Error(w, err.Error(), "DNS_SERVER_INVALID")
	case errors.Is(err, router.ErrReservedInboundTag):
		// 400: user rules must not claim the reserved qos-* inbound namespace
		// (they'd be inert shadow rules — the managed slot merges first).
		response.Error(w, err.Error(), "RESERVED_INBOUND_TAG")
	default:
		response.InternalError(w, err.Error())
	}
}
