package api

import (
	"encoding/json"
	"errors"
	"net/http"

	"github.com/hoaxisr/awg-manager/internal/response"
	tunnelservice "github.com/hoaxisr/awg-manager/internal/tunnel/service"
)

// WriteTunnelReferenced responds with HTTP 409 and the structured payload
// the frontend uses for TunnelReferencedModal.
func WriteTunnelReferenced(w http.ResponseWriter, err tunnelservice.ErrTunnelReferenced) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(http.StatusConflict)
	_ = json.NewEncoder(w).Encode(TunnelReferencedResponse{
		Error: "tunnel_referenced",
		Details: TunnelReferencedDetails{
			TunnelID:       err.TunnelID,
			DeviceProxy:    err.DeviceProxy,
			RouterRules:    err.RouterRules,
			RouterOther:    err.RouterOther,
			Subscriptions:  err.Subscriptions,
			SingboxTunnels: err.SingboxTunnels,
		},
	})
}

// refusedByReferences отвечает на результат CheckOutboundTag(s)Referenc*: есть
// ссылки — 409 с перечнем, ссылки не прочитаны — 500. false — ссылок нет, можно
// продолжать.
func refusedByReferences(w http.ResponseWriter, err error) bool {
	var refErr tunnelservice.ErrTunnelReferenced
	switch {
	case err == nil:
		return false
	case errors.As(err, &refErr):
		WriteTunnelReferenced(w, refErr)
	default:
		response.InternalError(w, err.Error())
	}
	return true
}
