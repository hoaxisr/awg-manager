package api

import (
	"errors"
	"net/http"

	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

func (h *WarpScoutHandler) protonFail(w http.ResponseWriter, action string, err error) {
	h.log.Warn(action, "proton", err.Error())
	switch {
	case errors.Is(err, warpscout.ErrNoProtonAccount):
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "PROTON_NO_ACCOUNT")
	case errors.Is(err, warpscout.ErrNotProton):
		response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "PROTON_NOT_PROTON")
	default:
		h.fail(w, err)
	}
}

// ProtonConnect — подключить ProtonVPN Free через сторонний сервис.
//
//	@Summary	Connect ProtonVPN Free
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/connect [post]
func (h *WarpScoutHandler) ProtonConnect(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonConnectRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	a, err := h.svc.ProtonConnect(r.Context(), req)
	if err != nil {
		h.protonFail(w, "proton-connect", err)
		return
	}
	response.Success(w, a)
}

// ProtonImport — свои конфиги ProtonVPN.
//
//	@Summary	Import own ProtonVPN configs
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/import [post]
func (h *WarpScoutHandler) ProtonImport(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonImportRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	a, err := h.svc.ProtonImport(r.Context(), req)
	if err != nil {
		h.protonFail(w, "proton-import", err)
		return
	}
	response.Success(w, a)
}

// ProtonRefresh — обновить серверы и сертификат ProtonVPN Free.
//
//	@Summary	Refresh ProtonVPN servers and certificate
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/refresh [post]
func (h *WarpScoutHandler) ProtonRefresh(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonIfaceRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	a, err := h.svc.ProtonRefresh(r.Context(), req)
	if err != nil {
		h.protonFail(w, "proton-refresh", err)
		return
	}
	response.Success(w, a)
}

// ProtonPing — ICMP-задержка до серверов ProtonVPN.
//
//	@Summary	Ping ProtonVPN servers
//	@Tags		warpscout
//	@Accept		json
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/ping [post]
func (h *WarpScoutHandler) ProtonPing(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[warpscout.ProtonIfaceRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	a, err := h.svc.ProtonPing(r.Context(), req)
	if err != nil {
		h.protonFail(w, "proton-ping", err)
		return
	}
	response.Success(w, a)
}

// ProtonDelete — забыть учётную запись ProtonVPN.
//
//	@Summary	Delete ProtonVPN account
//	@Tags		warpscout
//	@Produce	json
//	@Security	CookieAuth
//	@Success	200	{object}	map[string]interface{}
//	@Router		/warpscout/proton/delete [post]
func (h *WarpScoutHandler) ProtonDelete(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if err := h.svc.ProtonDelete(r.Context()); err != nil {
		h.protonFail(w, "proton-delete", err)
		return
	}
	response.Success(w, map[string]bool{"ok": true})
}
