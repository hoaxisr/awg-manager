package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/obfuscator/install"
	"github.com/hoaxisr/awg-manager/internal/response"
)

// ObfuscatorInstaller — срез install.Service, нужный хендлеру.
type ObfuscatorInstaller interface {
	Status(subsystem string) (install.Status, error)
	EnsureInstalled(ctx context.Context, subsystem string) (string, error)
	Uninstall(subsystem string) error
}

// ObfuscatorInstallHandler — установка и удаление бинарей wg-obfuscator.
type ObfuscatorInstallHandler struct {
	svc ObfuscatorInstaller
	bus *events.Bus
}

func NewObfuscatorInstallHandler(svc ObfuscatorInstaller) *ObfuscatorInstallHandler {
	return &ObfuscatorInstallHandler{svc: svc}
}

// SetEventBus подключает шину инвалидации.
func (h *ObfuscatorInstallHandler) SetEventBus(bus *events.Bus) { h.bus = bus }

// ObfuscatorInstallRequest — тело POST установки и удаления.
type ObfuscatorInstallRequest struct {
	// Subsystem — obf-phobos.
	Subsystem string `json:"subsystem" example:"obf-phobos"`
}

// ObfuscatorInstallStatusResponse — конверт статуса. Тип объявлен ради спеки:
// генератор фронтовых схем ключует валидацию ПУТЁМ и без описанного ответа
// молча пропускает его без проверки.
type ObfuscatorInstallStatusResponse struct {
	Success bool           `json:"success" example:"true"`
	Data    install.Status `json:"data"`
}

// ObfuscatorInstallMessage — тело успеха установки и удаления.
type ObfuscatorInstallMessage struct {
	Message string `json:"message" example:"installed"`
}

// ObfuscatorInstallResponse — конверт установки и удаления.
type ObfuscatorInstallResponse struct {
	Success bool                     `json:"success" example:"true"`
	Data    ObfuscatorInstallMessage `json:"data"`
}

func (h *ObfuscatorInstallHandler) invalidated(reason string) {
	h.bus.PublishInvalidated(events.ResourceObfuscatorBinaries, reason)
}

// Status обслуживает GET /api/obfuscator/install/status?subsystem=obf-phobos.
//
//	@Summary		Статус установки бинаря обфускатора
//	@Tags			obfuscator
//	@Produce		json
//	@Security		CookieAuth
//	@Param			subsystem	query		string	true	"Подсистема: obf-phobos"
//	@Success		200			{object}	ObfuscatorInstallStatusResponse
//	@Failure		400			{object}	APIErrorEnvelope
//	@Failure		405			{object}	APIErrorEnvelope
//	@Router			/obfuscator/install/status [get]
func (h *ObfuscatorInstallHandler) Status(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	st, err := h.svc.Status(r.URL.Query().Get("subsystem"))
	if err != nil {
		response.Error(w, err.Error(), "BAD_REQUEST")
		return
	}
	response.Success(w, st)
}

// Install обслуживает POST /api/obfuscator/install. Синхронный: бинарь
// небольшой; фронт блокирует кнопку по installing из статуса.
//
//	@Summary	Установить бинарь обфускатора
//	@Tags		obfuscator
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Param		request	body		ObfuscatorInstallRequest	true	"Подсистема"
//	@Success	200		{object}	ObfuscatorInstallResponse
//	@Failure	400		{object}	APIErrorEnvelope
//	@Failure	405		{object}	APIErrorEnvelope
//	@Router		/obfuscator/install [post]
func (h *ObfuscatorInstallHandler) Install(w http.ResponseWriter, r *http.Request) {
	sub, ok := h.decodePost(w, r)
	if !ok {
		return
	}
	if _, err := h.svc.EnsureInstalled(r.Context(), sub); err != nil {
		writeDownloadFailure(w, http.StatusBadRequest, err, "OBFUSCATOR_INSTALL_FAILED")
		return
	}
	h.invalidated("install")
	response.Success(w, ObfuscatorInstallMessage{Message: "installed"})
}

// ClearDownload обслуживает POST /api/obfuscator/install/clear.
//
//	@Summary		Очистить незавершённую загрузку обфускатора
//	@Description	Отклоняется, пока существует хоть один туннель с этим обфускатором, включая выключенные.
//	@Tags			obfuscator
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			request	body		ObfuscatorInstallRequest	true	"Подсистема"
//	@Success		200		{object}	ObfuscatorInstallResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		405		{object}	APIErrorEnvelope
//	@Failure		409		{object}	APIErrorEnvelope
//	@Router			/obfuscator/install/clear [post]
func (h *ObfuscatorInstallHandler) ClearDownload(w http.ResponseWriter, r *http.Request) {
	sub, ok := h.decodePost(w, r)
	if !ok {
		return
	}
	cleaner, ok := h.svc.(interface{ ClearDownload(string) error })
	if !ok {
		response.Error(w, "cleanup unavailable", "OBFUSCATOR_CLEAR_FAILED")
		return
	}
	if e := cleaner.ClearDownload(sub); e != nil {
		response.ErrorWithStatus(w, http.StatusConflict, e.Error(), "OBFUSCATOR_CLEAR_FAILED")
		return
	}
	h.invalidated("clear")
	response.Success(w, ObfuscatorInstallMessage{Message: "cleared"})
}

// Uninstall обслуживает POST /api/obfuscator/install/uninstall.
//
//	@Summary		Удалить бинарь обфускатора
//	@Description	Отклоняется, пока существует хоть один туннель с этим обфускатором, включая выключенные.
//	@Tags			obfuscator
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			request	body		ObfuscatorInstallRequest	true	"Подсистема"
//	@Success		200		{object}	ObfuscatorInstallResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		405		{object}	APIErrorEnvelope
//	@Failure		409		{object}	APIErrorEnvelope
//	@Router			/obfuscator/install/uninstall [post]
func (h *ObfuscatorInstallHandler) Uninstall(w http.ResponseWriter, r *http.Request) {
	sub, ok := h.decodePost(w, r)
	if !ok {
		return
	}
	if err := h.svc.Uninstall(sub); err != nil {
		if errors.Is(err, install.ErrInstancesExist) {
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "OBFUSCATOR_IN_USE")
			return
		}
		response.Error(w, err.Error(), "OBFUSCATOR_UNINSTALL_FAILED")
		return
	}
	h.invalidated("uninstall")
	response.Success(w, ObfuscatorInstallMessage{Message: "uninstalled"})
}

// decodePost — общий разбор POST: метод и подсистема. Неизвестная подсистема
// отсекается здесь, чтобы не отдавать её как отказ установки.
func (h *ObfuscatorInstallHandler) decodePost(w http.ResponseWriter, r *http.Request) (string, bool) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return "", false
	}
	var req ObfuscatorInstallRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		response.Error(w, "invalid request body", "BAD_REQUEST")
		return "", false
	}
	if _, err := h.svc.Status(req.Subsystem); err != nil {
		response.Error(w, err.Error(), "BAD_REQUEST")
		return "", false
	}
	return req.Subsystem, true
}
