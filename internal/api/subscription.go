package api

import (
	"context"
	"errors"
	"net/http"
	"net/url"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/singbox/vlink"
	sysfiles "github.com/hoaxisr/awg-manager/internal/sys/files"
	tunnelservice "github.com/hoaxisr/awg-manager/internal/tunnel/service"
)

// SingboxPresenceProbe reports whether the managed sing-box binary is
// available on disk. Subscriptions register an NDMS Proxy interface
// pointing at sing-box's inbound listener, so creating one without
// sing-box installed leaves the Proxy slot pointing at nothing.
type SingboxPresenceProbe interface {
	IsPresent() bool
	HasCapability(ctx context.Context, token string) bool
}

// Validate the optional probe before any store or router changes, including
// edits to disabled subscriptions which will only materialize later. A manual
// selector never runs the probe, so its bandwidthTest is dropped, not checked.
func (h *SubscriptionHandler) validateBandwidthTest(w http.ResponseWriter, r *http.Request, mode subscription.SubscriptionMode, tuning *SubscriptionURLTestDTO) bool {
	if tuning == nil || tuning.BandwidthTest == nil {
		return true
	}
	if !mode.AutoSelect() {
		tuning.BandwidthTest = nil
		return true
	}
	b := tuning.BandwidthTest
	if b.URL == "" {
		b.URL = "https://speed.cloudflare.com/__down?bytes=4194304"
	}
	u, err := url.Parse(b.URL)
	var message string
	switch {
	case err != nil || u.Hostname() == "" || (u.Scheme != "https" && u.Scheme != "http") || u.User != nil:
		message = "Укажите HTTP(S) URL тестового файла без данных авторизации"
	case b.MinKbps < 1:
		message = "Минимальная скорость должна быть положительной"
	case b.MaxBytes < 16384 || b.MaxBytes > 4194304:
		message = "Объём проверки должен быть от 16384 до 4194304 байт"
	case b.TimeoutSec < 1 || b.TimeoutSec > 60:
		message = "Тайм-аут проверки должен быть от 1 до 60 секунд"
	case b.IntervalSec < 30 || b.IntervalSec > 86400:
		message = "Интервал проверки должен быть от 30 до 86400 секунд"
	}
	if message != "" {
		response.ErrorWithStatus(w, http.StatusBadRequest, message, "INVALID_BANDWIDTH_TEST")
		return false
	}
	if h.presence != nil && h.presence.HasCapability(r.Context(), singbox.CapBandwidthTest) {
		return true
	}
	response.ErrorWithStatus(w, http.StatusPreconditionFailed, "Для проверки пропускной способности требуется awgm-box с поддержкой bandwidth_test", "BANDWIDTH_TEST_UNSUPPORTED")
	return false
}

// SingboxTunnelCreator promotes a pre-built outbound (for example, a
// subscription member) into a standalone sing-box tunnel with its own
// listen_port and NDMS Proxy/t2s interface.
type SingboxTunnelCreator interface {
	AddTunnelFromOutbound(ctx context.Context, parsed vlink.ParsedOutbound) (singbox.TunnelInfo, error)
}

// SubscriptionHandler exposes /api/singbox/subscriptions/* endpoints.
type SubscriptionHandler struct {
	svc             *subscription.Service
	presence        SingboxPresenceProbe
	tunnelCreator   SingboxTunnelCreator
	log             *logging.ScopedLogger
	leftoverRefs    func(tags []string) []string
	deviceProxyRefs tunnelservice.DeviceProxyRefChecker
	routerRefs      tunnelservice.RouterRefChecker
	cascadeRefs     tunnelservice.CascadeRefChecker
	// settings reads the global "create NDMS Proxy for sing-box" flag.
	// When false, response DTOs surface proxyIndex=-1 so subscription
	// cards hide t2sN/ProxyN labels and disable speedtest — the NDMS
	// composite interfaces those rely on no longer exist. nil ⇒ default
	// to "enabled" (back-compat / tests).
	settings ndmsProxyToggler
}

func NewSubscriptionHandler(svc *subscription.Service, presence SingboxPresenceProbe, appLogger ...logging.AppLogger) *SubscriptionHandler {
	var lg logging.AppLogger
	if len(appLogger) > 0 {
		lg = appLogger[0]
	}
	return &SubscriptionHandler{
		svc:      svc,
		presence: presence,
		// Действия пользователя над подписками — в главный app-журнал
		// (routing/subscription), а не в изолированный singbox-бакет.
		log: logging.NewScopedLogger(lg, logging.GroupRouting, logging.SubSubscription),
	}
}

// SetTunnelCreator wires the operator used to promote a subscription member
// into a standalone sing-box tunnel.
func (h *SubscriptionHandler) SetTunnelCreator(tc SingboxTunnelCreator) { h.tunnelCreator = tc }

// Service exposes the subscription service so other wiring (the MCP
// adapter) works against the same instance the HTTP handlers use: a
// second one would have its own locks and reload sing-box on its own.
func (h *SubscriptionHandler) Service() *subscription.Service { return h.svc }

// SetNDMSProxyToggler wires the global NDMS Proxy flag reader. When wired
// and the flag is false, DTO converters surface proxyIndex=-1 so the UI
// (and any other API consumer) sees that the composite NDMS Proxy is
// gone — same shape contract as ListTunnels uses for tunnel ProxyInterface
// fields. Without this setter, every subscription DTO surfaces the stored
// ProxyIndex unconditionally.
func (h *SubscriptionHandler) SetNDMSProxyToggler(s ndmsProxyToggler) { h.settings = s }

// SetLeftoverRefs подключает поиск ссылок на теги в файлах слотов; nil — без него.
func (h *SubscriptionHandler) SetLeftoverRefs(fn func(tags []string) []string) { h.leftoverRefs = fn }

// SetOutboundRefCheckers wires device-proxy and router reference guards for
// subscription deletion (refuse when selector/members are still referenced).
func (h *SubscriptionHandler) SetOutboundRefCheckers(dp tunnelservice.DeviceProxyRefChecker, r tunnelservice.RouterRefChecker, c tunnelservice.CascadeRefChecker) {
	h.deviceProxyRefs = dp
	h.routerRefs = r
	h.cascadeRefs = c
}

// OutboundRefCheckers returns the guards SetOutboundRefCheckers wired, for
// MCP to refuse the same deletions.
func (h *SubscriptionHandler) OutboundRefCheckers() (tunnelservice.DeviceProxyRefChecker, tunnelservice.RouterRefChecker, tunnelservice.CascadeRefChecker) {
	return h.deviceProxyRefs, h.routerRefs, h.cascadeRefs
}

// ndmsProxyEnabled reads the toggler; defaults to true when the toggler
// is not wired (tests, legacy bootstrap paths).
func (h *SubscriptionHandler) ndmsProxyEnabled() bool {
	if h.settings == nil {
		return true
	}
	return h.settings.IsSingboxNDMSProxyEnabled()
}

// respondServiceError отвечает на ошибку мутации subscription.Service по
// таблице subscriptionErrorStatus: ошибки клиента (фильтр, ввод, проверка
// sing-box — 422, состав членов — 409, член не найден — 404, путь вне
// разрешённых) — 4xx со своим кодом, прочее — 500.
//
// Ошибки клиента — Debug: ответ пользователь уже видит в UI, а Warn всегда
// видим и содержит свободный ввод (не сворачивается коалесцером). Warn —
// только для внутренних сбоев. Признак «внутренняя» выводится из той же
// таблицы, а не отдельным списком: два списка расходились бы (F430).
func (h *SubscriptionHandler) respondServiceError(w http.ResponseWriter, action string, err error) {
	status, code := subscriptionErrorStatus(err)
	if status >= http.StatusInternalServerError {
		h.log.Warn(action, "", err.Error())
		response.InternalError(w, err.Error())
		return
	}
	h.log.Debug(action, "", err.Error())
	if refusedByMissingDetour(w, err) {
		return
	}
	response.ErrorWithStatus(w, status, err.Error(), code)
}

// subscriptionErrorStatus — HTTP-статус и код ответа на ошибку службы
// подписок; 500 без кода — внутренний сбой.
func subscriptionErrorStatus(err error) (int, string) {
	if code := detourErrorCode(err); code != "" {
		return http.StatusBadRequest, code
	}
	var filterErr *subscription.FilterError
	switch {
	case errors.As(err, &filterErr):
		return http.StatusBadRequest, "INVALID_FILTER"
	case errors.Is(err, subscription.ErrInvalidInput):
		return http.StatusBadRequest, "INVALID_INPUT"
	case errors.Is(err, subscription.ErrValidation):
		return http.StatusUnprocessableEntity, "VALIDATION_FAILED"
	case errors.Is(err, subscription.ErrExcludeOnInline):
		return http.StatusBadRequest, "EXCLUDE_ON_INLINE"
	case errors.Is(err, subscription.ErrAllMembersExcluded):
		return http.StatusConflict, "ALL_MEMBERS_EXCLUDED"
	case errors.Is(err, subscription.ErrAllMembersFiltered):
		return http.StatusConflict, "ALL_MEMBERS_FILTERED"
	case errors.Is(err, subscription.ErrMemberNotFound):
		return http.StatusNotFound, "MEMBER_NOT_FOUND"
	case errors.Is(err, sysfiles.ErrPathDenied):
		return http.StatusBadRequest, "PATH_DENIED"
	default:
		return http.StatusInternalServerError, ""
	}
}

// List handles GET /api/singbox/subscriptions
//
//	@Summary		List sing-box subscriptions
//	@Description	Returns configured subscriptions with parsed members. Mocked examples include vless/reality members.
//	@Tags			subscriptions
//	@Produce		json
//	@Success		200	{object}	SubscriptionListResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Router			/singbox/subscriptions [get]
func (h *SubscriptionHandler) List(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	all := []SubscriptionDTO{}
	for _, s := range h.svc.List() {
		all = append(all, toSubscriptionDTO(s, h.ndmsProxyEnabled()))
	}
	response.Success(w, all)
}

// Create handles POST /api/singbox/subscriptions/create
//
//	@Summary		Create sing-box subscription
//	@Description	Creates subscription from URL, inline share links or a file on the router. Returns 422 VALIDATION_FAILED when the merged sing-box config is rejected by `sing-box check` (e.g. reality outbound without uTLS).
//	@Tags			subscriptions
//	@Accept			json
//	@Produce		json
//	@Param			req	body		CreateSubscriptionRequest	true	"create request"
//	@Success		200	{object}	SubscriptionResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		409	{object}	APIErrorEnvelope	"фильтр и исключения скрывают все серверы (ALL_MEMBERS_FILTERED)"
//	@Failure		412	{object}	APIErrorEnvelope
//	@Failure		422	{object}	APIErrorEnvelope	"sing-box validation rejected the subscription"
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/subscriptions/create [post]
func (h *SubscriptionHandler) Create(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if h.presence != nil && !h.presence.IsPresent() {
		h.log.Warn("subscription-create", "", "rejected: sing-box is not installed")
		response.ErrorWithStatus(w, http.StatusPreconditionFailed,
			"Sing-box не установлен — установите перед добавлением подписки",
			"SINGBOX_NOT_INSTALLED")
		return
	}
	var req CreateSubscriptionRequest
	if err := decodeBody(r, &req); err != nil {
		response.ErrorWithStatus(w, http.StatusBadRequest, "bad request body", "INVALID_JSON")
		return
	}
	if err := validateSubscriptionHeaders(req.Headers); err != nil {
		response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "INVALID_HEADERS")
		return
	}
	mode, err := parseSubscriptionMode(req.Mode)
	if err != nil {
		response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "INVALID_MODE")
		return
	}
	if !h.validateBandwidthTest(w, r, mode, req.URLTest) {
		return
	}
	in := subscription.CreateInput{
		Label:         req.Label,
		URL:           req.URL,
		Inline:        req.Inline,
		Path:          req.Path,
		Headers:       fromSubscriptionHeaders(req.Headers),
		RefreshHours:  req.RefreshHours,
		Enabled:       req.Enabled,
		Mode:          mode,
		URLTest:       urlTestDTOToConfig(req.URLTest),
		ExcludedKeys:  req.ExcludedKeys,
		FilterInclude: req.FilterInclude,
		FilterExclude: req.FilterExclude,
		BindInterface: req.BindInterface,
		Detour:        req.Detour,
		MLKEMOff:      req.MLKEMOff,
	}
	sub, err := h.svc.Create(r.Context(), in)
	if err != nil {
		h.respondServiceError(w, "subscription-create", err)
		return
	}
	h.log.Info("subscription-create", sub.Label, "Subscription created: "+sub.Label)
	response.Success(w, toSubscriptionDTO(*sub, h.ndmsProxyEnabled()))
}

// Get handles GET /api/singbox/subscriptions/get?id=
//
//	@Summary		Get sing-box subscription
//	@Tags			subscriptions
//	@Produce		json
//	@Param			id	query		string	true	"subscription id"
//	@Success		200	{object}	SubscriptionResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		404	{object}	APIErrorEnvelope
//	@Router			/singbox/subscriptions/get [get]
func (h *SubscriptionHandler) Get(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	sub, err := h.svc.Get(id)
	if err != nil {
		response.ErrorWithStatus(w, http.StatusNotFound, err.Error(), "NOT_FOUND")
		return
	}
	response.Success(w, toSubscriptionDTO(*sub, h.ndmsProxyEnabled()))
}

// Update handles PUT /api/singbox/subscriptions/update?id=
//
//	@Summary		Update sing-box subscription
//	@Description	Updates subscription metadata or refreshes from a new URL. Returns 422 VALIDATION_FAILED when the new merged config is rejected by `sing-box check`.
//	@Tags			subscriptions
//	@Accept			json
//	@Produce		json
//	@Param			id	query		string						true	"subscription id"
//	@Param			req	body		UpdateSubscriptionRequest	true	"update request"
//	@Success		200	{object}	SubscriptionResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		409	{object}	APIErrorEnvelope	"фильтр и исключения скрывают все серверы (ALL_MEMBERS_FILTERED)"
//	@Failure		412	{object}	APIErrorEnvelope	"installed awgm-box does not support bandwidth tests"
//	@Failure		422	{object}	APIErrorEnvelope	"sing-box validation rejected the subscription"
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/subscriptions/update [put]
func (h *SubscriptionHandler) Update(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPut {
		response.MethodNotAllowed(w)
		return
	}
	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	var req UpdateSubscriptionRequest
	if err := decodeBody(r, &req); err != nil {
		response.ErrorWithStatus(w, http.StatusBadRequest, "bad request body", "INVALID_JSON")
		return
	}
	if req.Headers != nil {
		if err := validateSubscriptionHeaders(*req.Headers); err != nil {
			response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "INVALID_HEADERS")
			return
		}
	}
	patch := subscription.UpdatePatch{
		Label:         req.Label,
		URL:           req.URL,
		RefreshHours:  req.RefreshHours,
		Enabled:       req.Enabled,
		FilterInclude: req.FilterInclude,
		FilterExclude: req.FilterExclude,
		BindInterface: req.BindInterface,
		Detour:        req.Detour,
		MLKEMOff:      req.MLKEMOff,
	}
	if req.Headers != nil {
		hh := fromSubscriptionHeaders(*req.Headers)
		patch.Headers = &hh
	}
	if req.Mode != nil {
		mode, err := parseSubscriptionMode(*req.Mode)
		if err != nil {
			response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "INVALID_MODE")
			return
		}
		patch.Mode = &mode
	}
	if req.URLTest != nil {
		mode := subscription.ModeSelector // unknown subscription: Update answers 404
		if patch.Mode != nil {
			mode = *patch.Mode
		} else if cur, err := h.svc.Get(id); err == nil {
			mode = cur.EffectiveMode()
		}
		if !h.validateBandwidthTest(w, r, mode, req.URLTest) {
			return
		}
		patch.URLTest = urlTestDTOToConfig(req.URLTest)
	}
	sub, err := h.svc.Update(id, patch)
	if err != nil {
		h.respondServiceError(w, "subscription-update", err)
		return
	}
	h.log.Info("subscription-update", sub.Label, "Subscription updated: "+sub.Label)
	response.Success(w, toSubscriptionDTO(*sub, h.ndmsProxyEnabled()))
}

// Delete handles DELETE /api/singbox/subscriptions/delete?id=  Always performs full cleanup (no cascade flag).
//
//	@Summary		Delete sing-box subscription
//	@Tags			subscriptions
//	@Produce		json
//	@Param			id	query		string	true	"subscription id"
//	@Success		200	{object}	APIEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/subscriptions/delete [delete]
func (h *SubscriptionHandler) Delete(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodDelete {
		response.MethodNotAllowed(w)
		return
	}
	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	label := id
	var owned []string
	if sub, err := h.svc.Get(id); err == nil {
		if sub.Label != "" {
			label = sub.Label
		}
		if h.refusedReferenced(w, "subscription-delete", id, h.svc.OwnedOutboundTags(sub)) {
			return
		}
		owned = h.svc.OwnedOutboundTags(sub)
	}
	if err := h.svc.Delete(r.Context(), id); err != nil {
		response.InternalError(w, err.Error())
		return
	}
	// Черновик или выключенная копия со ссылкой отказом не блокируются: их
	// не поправить из этого окна. Предупреждение остаётся в журнале (F761).
	if h.leftoverRefs != nil {
		if tags := h.leftoverRefs(owned); len(tags) > 0 {
			h.log.Warn("subscription-delete", id, "В файлах слотов остались ссылки на удалённые outbound: "+strings.Join(tags, ", "))
		}
	}
	h.log.Info("subscription-delete", id, "Subscription deleted: "+label)
	response.Success(w, struct {
		OK bool `json:"ok"`
	}{true})
}

// refusedReferenced отвечает 409, если на outbound'ы tags подписки или сводной
// группы есть ссылки. У подписки это все её outbound'ы в слоте
// (OwnedOutboundTags), а не только группа и члены: сироты и исключённые
// остаются там именно из-за ссылок (F761).
func (h *SubscriptionHandler) refusedReferenced(w http.ResponseWriter, op, id string, tags []string) bool {
	err := tunnelservice.CheckOutboundTagsReferenced(id, tags, h.deviceProxyRefs, h.routerRefs, h.cascadeRefs)
	if !refusedByReferences(w, err) {
		return false
	}
	h.log.Info(op, id, "Refused: "+err.Error())
	return true
}

// SubscriptionRefreshData mirrors subscription.RefreshResult for swagger
// (the subscription package is outside swag's parse dirs).
type SubscriptionRefreshData struct {
	When             string   `json:"when" example:"2026-07-20T12:00:00Z"`
	Added            int      `json:"added" example:"1"`
	Updated          int      `json:"updated" example:"2"`
	Orphaned         int      `json:"orphaned" example:"0"`
	SkippedVmess     int      `json:"skippedVmess" example:"0"`
	SkippedOther     int      `json:"skippedOther" example:"0"`
	SkippedDuplicate int      `json:"skippedDuplicate" example:"0"`
	ParseErrors      []string `json:"parseErrors,omitempty"`
}

// Refresh handles POST /api/singbox/subscriptions/refresh?id=
//
//	@Summary		Refresh sing-box subscription
//	@Description	Re-fetches the provider URL and re-runs Pass 1 / Pass 2 validation. Returns 422 VALIDATION_FAILED when the refreshed config is rejected by `sing-box check`.
//	@Tags			subscriptions
//	@Produce		json
//	@Param			id	query		string	false	"subscription id"
//	@Success		200	{object}	APIEnvelope{data=SubscriptionRefreshData}
//	@Failure		409	{object}	APIErrorEnvelope	"фильтр и исключения скрывают все серверы (ALL_MEMBERS_FILTERED)"
//	@Failure		422	{object}	APIErrorEnvelope	"sing-box validation rejected the refreshed subscription"
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/subscriptions/refresh [post]
func (h *SubscriptionHandler) Refresh(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	id := r.URL.Query().Get("id")
	h.log.Info("subscription-refresh", id, "requested via API")
	res, err := h.svc.Refresh(r.Context(), id)
	if err != nil {
		h.respondServiceError(w, "subscription-refresh", err)
		return
	}
	response.Success(w, res)
}
