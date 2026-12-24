package api

import (
	"crypto/hmac"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/auth"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
)

type TgWebProxyHandler struct {
	svc          *tgwebproxy.Service
	coord        *serveringress.Coordinator
	adminPort    func() int
	sessions     *auth.SessionStore
	authChecker  auth.AuthChecker
	revealMu     sync.Mutex
	revealLimits map[string]time.Time
	bus          *events.Bus
}

// SetEventBus wires the SSE event bus: успешные мутации публикуют
// ResourceServersIngress.
func (h *TgWebProxyHandler) SetEventBus(bus *events.Bus) {
	h.bus = bus
}

// publishIngress безопасна без шины: (*events.Bus)(nil) — no-op.
func (h *TgWebProxyHandler) publishIngress(reason string) {
	h.bus.PublishInvalidated(events.ResourceServersIngress, reason)
}

func NewTgWebProxyHandler(svc *tgwebproxy.Service, sessions *auth.SessionStore) *TgWebProxyHandler {
	return &TgWebProxyHandler{
		svc:          svc,
		sessions:     sessions,
		revealLimits: make(map[string]time.Time),
	}
}

// SetAuthChecker attaches the auth checker used to detect when authentication is disabled.
func (h *TgWebProxyHandler) SetAuthChecker(checker auth.AuthChecker) {
	h.authChecker = checker
}

func (h *TgWebProxyHandler) authDisabled() bool {
	return h.authChecker != nil && !h.authChecker.IsAuthEnabled()
}

// SetCoordinator attaches the shared ingress coordinator so API mutations
// serialize with other ingress transactions.
func (h *TgWebProxyHandler) SetCoordinator(coord *serveringress.Coordinator) {
	h.coord = coord
}

// SetAdminPortProvider даёт порт панели: мультиплексор на него не ставится.
func (h *TgWebProxyHandler) SetAdminPortProvider(fn func() int) {
	h.adminPort = fn
}

func (h *TgWebProxyHandler) withIngressLock(op string, fn func() error) error {
	if h.coord == nil {
		return fn()
	}
	txID := fmt.Sprintf("ing-tg-%s-%d-%d", op, time.Now().UnixNano(), os.Getpid())
	return h.coord.WithIngressLock(txID, fn)
}

func hmacSHA256Bytes(data string, key []byte) string {
	mac := hmac.New(sha256.New, key)
	mac.Write([]byte(data))
	return hex.EncodeToString(mac.Sum(nil))
}

func (h *TgWebProxyHandler) GetCSRFToken(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		WriteError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}

	w.Header().Set("Cache-Control", "no-store, private")
	w.Header().Set("Pragma", "no-cache")

	if !sameOriginRequest(r) {
		WriteError(w, http.StatusForbidden, "cross-origin request")
		return
	}

	var csrfSubject string
	if h.authDisabled() {
		csrfSubject = authDisabledCSRFSubject
	} else {
		cookie, err := r.Cookie(auth.SessionCookie)
		if err != nil || cookie.Value == "" {
			WriteError(w, http.StatusUnauthorized, "session required")
			return
		}

		if h.sessions == nil {
			WriteError(w, http.StatusServiceUnavailable, "session store not available")
			return
		}
		sess := h.sessions.Get(cookie.Value)
		if sess == nil {
			WriteError(w, http.StatusUnauthorized, "session expired or invalid")
			return
		}
		csrfSubject = cookie.Value
	}

	if h.svc == nil {
		WriteError(w, http.StatusServiceUnavailable, "tgwebproxy service not available")
		return
	}

	csrfSecret := h.svc.GetCSRFSecret()
	if len(csrfSecret) == 0 {
		WriteError(w, http.StatusInternalServerError, "csrf secret unavailable")
		return
	}

	token := hmacSHA256Bytes(csrfSubject+":tgwebproxy-csrf-v1", csrfSecret)
	WriteJSON(w, http.StatusOK, map[string]string{
		"csrf_token": token,
	})
}

func (h *TgWebProxyHandler) checkCSRF(r *http.Request) bool {
	if !sameOriginRequest(r) {
		return false
	}

	token := r.Header.Get("X-CSRF-Token")
	if token == "" {
		return false
	}

	var csrfSubject string
	if h.authDisabled() {
		csrfSubject = authDisabledCSRFSubject
	} else {
		cookie, err := r.Cookie(auth.SessionCookie)
		if err != nil || cookie.Value == "" {
			return false
		}

		if h.sessions == nil {
			return false
		}
		sess := h.sessions.Get(cookie.Value)
		if sess == nil {
			return false
		}
		csrfSubject = cookie.Value
	}

	if h.svc == nil {
		return false
	}

	csrfSecret := h.svc.GetCSRFSecret()
	if len(csrfSecret) == 0 {
		return false
	}

	expected := hmacSHA256Bytes(csrfSubject+":tgwebproxy-csrf-v1", csrfSecret)
	return subtle.ConstantTimeCompare([]byte(token), []byte(expected)) == 1
}

func (h *TgWebProxyHandler) GetConfig(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		WriteError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}
	if h.svc == nil {
		WriteError(w, http.StatusServiceUnavailable, "tgwebproxy service not available")
		return
	}
	WriteJSON(w, http.StatusOK, h.svc.GetConfig())
}

func (h *TgWebProxyHandler) UpdateConfig(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPut {
		WriteError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}
	if h.svc == nil {
		WriteError(w, http.StatusServiceUnavailable, "tgwebproxy service not available")
		return
	}
	if !h.checkCSRF(r) {
		WriteError(w, http.StatusForbidden, "CSRF_INVALID: missing or invalid csrf token")
		return
	}
	var body struct {
		tgwebproxy.Config
		DirectHost *string `json:"direct_host"` // nil — не прислали, пустая строка снимает адрес
	}
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		WriteError(w, http.StatusBadRequest, "invalid request body: "+err.Error())
		return
	}
	update := h.svc.UpdateConfig
	if body.DirectHost != nil {
		body.Config.DirectHost = *body.DirectHost
		update = h.svc.UpdateConfigWithDirectHost
	}
	if err := h.updateConfig(&body.Config, func() error {
		return update(body.Config)
	}); err != nil {
		if errors.Is(err, serveringress.ErrListenPortTaken) || errors.Is(err, serveringress.ErrDomainTaken) {
			WriteError(w, http.StatusConflict, err.Error())
			return
		}
		if isTgRecovery(err) {
			h.writeTgRecovery(w, err)
			return
		}
		if errors.Is(err, tgwebproxy.ErrOperationInProgress) {
			WriteError(w, http.StatusConflict, "operation in progress")
			return
		}
		if errors.Is(err, tgwebproxy.ErrInvalidUpstream) || errors.Is(err, tgwebproxy.ErrInvalidDirectPort) {
			WriteError(w, http.StatusBadRequest, err.Error())
			return
		}
		code := http.StatusInternalServerError
		if errors.As(err, new(tgwebproxy.ConfigError)) {
			code = http.StatusBadRequest
		}
		WriteError(w, code, "failed to update config: "+err.Error())
		return
	}
	h.publishIngress("tg-config-updated")
	WriteJSON(w, http.StatusOK, h.svc.GetConfig())
}

// updateConfig выполняет update под общим замком входа; новый порт
// мультиплексора и домены координатор передаёт диспетчеру.
func (h *TgWebProxyHandler) updateConfig(cfg *tgwebproxy.Config, update func() error) error {
	if h.coord == nil {
		return update()
	}
	adminPort := 0
	if h.adminPort != nil {
		adminPort = h.adminPort()
	}
	return h.coord.UpdateTelegramConfig(cfg, adminPort, update)
}

func (h *TgWebProxyHandler) GetStatus(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		WriteError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}
	if h.svc == nil {
		WriteError(w, http.StatusServiceUnavailable, "tgwebproxy service not available")
		return
	}
	WriteJSON(w, http.StatusOK, h.svc.GetStatus())
}

func (h *TgWebProxyHandler) RevealSecret(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		WriteError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}
	if h.svc == nil {
		WriteError(w, http.StatusServiceUnavailable, "tgwebproxy service not available")
		return
	}
	if !h.checkCSRF(r) {
		WriteError(w, http.StatusForbidden, "CSRF_INVALID: missing or invalid csrf token")
		return
	}

	var reqBody struct {
		UserID string `json:"user_id"`
	}
	if r.Body != nil {
		_ = json.NewDecoder(r.Body).Decode(&reqBody)
	}
	userID := strings.TrimSpace(r.URL.Query().Get("user_id"))
	if userID == "" {
		userID = strings.TrimSpace(reqBody.UserID)
	}

	var clientKey string
	if cookie, err := r.Cookie(auth.SessionCookie); !h.authDisabled() && err == nil && cookie.Value != "" {
		clientKey = "sess:" + cookie.Value
	} else {
		host, _, err := net.SplitHostPort(r.RemoteAddr)
		if err != nil {
			host = r.RemoteAddr
		}
		clientKey = "ip:" + host
	}

	// The limiter runs inside the service between target resolution and
	// building the reveal, on the same config snapshot, so the secret that is
	// rate-limited is exactly the one disclosed.
	data, err := h.svc.RevealUserSecretLimited(userID, func(id, revision string) bool {
		return h.allowReveal(revealLimitKey(clientKey, id, revision))
	})
	if errors.Is(err, tgwebproxy.ErrRevealRateLimited) {
		WriteError(w, http.StatusTooManyRequests, "Rate limit exceeded: please wait 5 seconds")
		return
	}
	if err != nil {
		h.writeRevealError(w, err)
		return
	}
	w.Header().Set("Cache-Control", "no-store, no-cache, must-revalidate")
	w.Header().Set("Pragma", "no-cache")
	WriteJSON(w, http.StatusOK, data)
}

// allowReveal implements the reveal rate limit: 1 disclosure of a given secret
// per 5 seconds per authenticated session (or remote IP). Keys include the
// user and its secret revision: an explicit user_id cannot bypass the limit
// applied to the default reveal, and a secret that was just edited or
// regenerated can be revealed immediately.
func (h *TgWebProxyHandler) allowReveal(limitKey string) bool {
	h.revealMu.Lock()
	defer h.revealMu.Unlock()
	now := time.Now()
	// Prune expired entries older than 1 minute to prevent unbounded growth
	for k, last := range h.revealLimits {
		if now.Sub(last) > 1*time.Minute {
			delete(h.revealLimits, k)
		}
	}
	if last, exists := h.revealLimits[limitKey]; exists && now.Sub(last) < 5*time.Second {
		return false
	}
	h.revealLimits[limitKey] = now
	return true
}

// codeRecoveryRequired: changes are blocked until a reset. A code, not the
// message text: the client shows its own localized message.
const codeRecoveryRequired = "RECOVERY_REQUIRED"

// isTgRecovery: the service refuses changes until a reset (ErrRecoveryRequired,
// also via the ingress coordinator), or this very call has just put it there
// (failed rollback, pending journal).
func isTgRecovery(err error) bool {
	return errors.Is(err, tgwebproxy.ErrRecoveryRequired) ||
		errors.Is(err, serveringress.ErrRecoveryRequired) ||
		errors.Is(err, tgwebproxy.ErrRollbackFailed) ||
		errors.Is(err, tgwebproxy.ErrJournalPending)
}

// writeTgRecovery: если отказ сам перевёл сервис в восстановление (сбой
// отката, журнал), подсказка servers.ingress уходит до ответа, чтобы страница
// показала плашку сразу. Обычный отказ уже в восстановлении ничего не меняет —
// без подсказки, иначе каждое чтение (reveal) перечитывало бы все вкладки.
func (h *TgWebProxyHandler) writeTgRecovery(w http.ResponseWriter, err error) {
	if errors.Is(err, tgwebproxy.ErrRollbackFailed) || errors.Is(err, tgwebproxy.ErrJournalPending) {
		h.publishIngress("tg-recovery")
	}
	response.ErrorWithStatus(w, http.StatusServiceUnavailable, err.Error(), codeRecoveryRequired)
}

func (h *TgWebProxyHandler) writeRevealError(w http.ResponseWriter, err error) {
	switch {
	case isTgRecovery(err):
		h.writeTgRecovery(w, err)
	case errors.Is(err, tgwebproxy.ErrUserNotFound):
		WriteError(w, http.StatusNotFound, err.Error())
	default:
		WriteError(w, http.StatusInternalServerError, err.Error())
	}
}

func revealLimitKey(clientKey, userID, revision string) string {
	return clientKey + "|user:" + userID + "|rev:" + revision
}

func (h *TgWebProxyHandler) Action(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		WriteError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}
	if h.svc == nil {
		WriteError(w, http.StatusServiceUnavailable, "tgwebproxy service not available")
		return
	}
	if !h.checkCSRF(r) {
		WriteError(w, http.StatusForbidden, "CSRF_INVALID: missing or invalid csrf token")
		return
	}

	var req struct {
		Action           string `json:"action"`
		UserID           string `json:"user_id,omitempty"`
		Remark           string `json:"remark,omitempty"`
		Enabled          *bool  `json:"enabled,omitempty"`
		Secret           string `json:"secret,omitempty"`
		RegenerateSecret bool   `json:"regenerate_secret,omitempty"`
	}
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		WriteError(w, http.StatusBadRequest, "invalid request body")
		return
	}

	var err error
	switch req.Action {
	case "start":
		if h.coord != nil {
			err = h.coord.SetTelegramEnabled(r.Context(), true)
		} else {
			err = h.svc.Start()
		}
	case "stop":
		if h.coord != nil {
			err = h.coord.SetTelegramEnabled(r.Context(), false)
		} else {
			err = h.svc.Stop()
		}
	case "restart", "rotate_secret", "revoke_legacy", "clear_scanner_cache", "create_user", "update_user", "delete_user":
		err = h.withIngressLock(req.Action, func() error {
			switch req.Action {
			case "restart":
				return h.svc.Restart()
			case "rotate_secret":
				return h.svc.RotateSecret()
			case "revoke_legacy":
				return h.svc.RevokeLegacySecret()
			case "clear_scanner_cache":
				return h.svc.ClearScannerCache()
			case "create_user":
				return h.svc.CreateUserWithSecret(req.Remark, req.Secret)
			case "update_user":
				return h.svc.UpdateUserWithOptions(req.UserID, tgwebproxy.UpdateUserOptions{
					Remark:           req.Remark,
					Enabled:          req.Enabled,
					Secret:           req.Secret,
					RegenerateSecret: req.RegenerateSecret,
				})
			case "delete_user":
				return h.svc.DeleteUser(req.UserID)
			default:
				return nil
			}
		})
	default:
		WriteError(w, http.StatusBadRequest, "unknown action: "+req.Action)
		return
	}

	if err != nil {
		if isTgRecovery(err) {
			h.writeTgRecovery(w, err)
			return
		}
		if errors.Is(err, tgwebproxy.ErrOperationInProgress) {
			WriteError(w, http.StatusConflict, "operation in progress")
			return
		}
		if errors.Is(err, tgwebproxy.ErrInvalidSecret) || errors.Is(err, tgwebproxy.ErrDuplicateSecret) || errors.Is(err, tgwebproxy.ErrInvalidUpstream) || errors.Is(err, tgwebproxy.ErrInvalidDirectPort) {
			WriteError(w, http.StatusBadRequest, err.Error())
			return
		}
		if errors.Is(err, tgwebproxy.ErrUserNotFound) {
			WriteError(w, http.StatusNotFound, err.Error())
			return
		}
		WriteError(w, http.StatusInternalServerError, err.Error())
		return
	}
	h.publishIngress("tg-action")
	WriteJSON(w, http.StatusOK, h.svc.GetStatus())
}

// RetryRecovery handles POST /api/servers/tgwebproxy/retry-recovery: the
// non-destructive way out of recovery — the startup journal reconcile, run
// again in process. Recovery stays if it does not help.
func (h *TgWebProxyHandler) RetryRecovery(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		WriteError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}
	if h.svc == nil {
		WriteError(w, http.StatusServiceUnavailable, "tgwebproxy service not available")
		return
	}
	if !h.checkCSRF(r) {
		WriteError(w, http.StatusForbidden, "CSRF_INVALID: missing or invalid csrf token")
		return
	}
	err := h.withIngressLock("retry-recovery", h.svc.RetryRecovery)
	// Снят флаг или сменилась причина — страница перечитывает в обоих случаях.
	h.publishIngress("tg-recovery-retry")
	if err != nil {
		if isTgRecovery(err) {
			response.ErrorWithStatus(w, http.StatusServiceUnavailable, err.Error(), codeRecoveryRequired)
			return
		}
		WriteError(w, http.StatusInternalServerError, err.Error())
		return
	}
	WriteJSON(w, http.StatusOK, h.svc.GetStatus())
}

// FactoryReset handles POST /api/servers/tgwebproxy/reset.
func (h *TgWebProxyHandler) FactoryReset(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		WriteError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}
	if h.svc == nil {
		WriteError(w, http.StatusServiceUnavailable, "tgwebproxy service not available")
		return
	}
	if !h.checkCSRF(r) {
		WriteError(w, http.StatusForbidden, "CSRF_INVALID: missing or invalid csrf token")
		return
	}

	var opts serveringress.ResetOptions
	if r.Body != nil {
		if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&opts); err != nil && !errors.Is(err, io.EOF) {
			WriteError(w, http.StatusBadRequest, "invalid request body: "+err.Error())
			return
		}
	}

	var res serveringress.ResetResult
	var err error
	if h.coord != nil {
		res, err = h.coord.ResetTelegram(r.Context(), opts)
	} else {
		err = h.svc.FactoryReset(r.Context())
		res = serveringress.ResetResult{Server: "tgwebproxy", Reset: err == nil}
	}
	if err != nil {
		WriteError(w, http.StatusInternalServerError, err.Error())
		return
	}
	h.publishIngress("tg-reset")
	WriteJSON(w, http.StatusOK, res)
}
