package api

import (
	"context"
	"encoding/json"
	"errors"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"io"
	"net/http"
)

type FlowEditDTO struct {
	FlowID    string `json:"flowId"`
	Confirmed bool   `json:"confirmed"`
	Mode      string `json:"mode"`
	Revision  string `json:"revision"`
	Kind      string `json:"kind"`
	Value     string `json:"value"`
	Index     int    `json:"index"`
	Insert    bool   `json:"insert"`
	Outbound  string `json:"outbound"`
}
type FlowRuleDTO struct {
	Index    int    `json:"index"`
	Outbound string `json:"outbound"`
	Kind     string `json:"kind"`
	Sample   string `json:"sample"`
}
type FlowOptionsDTO struct {
	Mode      string        `json:"mode"`
	Revision  string        `json:"revision"`
	Outbounds []string      `json:"outbounds"`
	Rules     []FlowRuleDTO `json:"rules"`
	First     int           `json:"first"`
	End       int           `json:"end"`
}

type FlowOptionsResponse struct {
	Success bool           `json:"success"`
	Data    FlowOptionsDTO `json:"data"`
}
type FlowEditResponse struct {
	Success bool `json:"success"`
	Data    bool `json:"data"`
}

// GetConnectionRule returns matching targets for the active routing profile.
// @Summary Get available Sing-box routing targets
// @Tags singbox-router
// @Produce json
// @Success 200 {object} FlowOptionsResponse
// @Router /singbox/router/connection-rule [get]
func (h *SingboxRouterHandler) GetConnectionRule(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	h.connectionRule(w, r)
}

// PostConnectionRule adds one target if the profile revision still matches.
// @Summary Add a connection target to the active Sing-box profile
// @Tags singbox-router
// @Accept json
// @Produce json
// @Param body body FlowEditDTO true "FakeIP requires explicit confirmation"
// @Success 200 {object} FlowEditResponse
// @Router /singbox/router/connection-rule [post]
func (h *SingboxRouterHandler) PostConnectionRule(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	h.connectionRule(w, r)
}
func (h *SingboxRouterHandler) connectionRule(w http.ResponseWriter, r *http.Request) {
	svc, ok := h.svc.(interface {
		ConnectionOptions(context.Context) (router.FlowOptions, error)
		SaveConnectionRule(context.Context, router.FlowEdit) error
	})
	if !ok {
		response.InternalError(w, "unavailable")
		return
	}
	var err error
	switch r.Method {
	case http.MethodGet:
		var options router.FlowOptions
		options, err = svc.ConnectionOptions(r.Context())
		if err == nil {
			response.Success(w, options)
			return
		}
	case http.MethodPost:
		var edit router.FlowEdit
		dec := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4096))
		dec.DisallowUnknownFields()
		if dec.Decode(&edit) != nil || dec.Decode(new(any)) != io.EOF {
			response.BadRequest(w, "invalid rule")
			return
		}
		if h.FlowGuard == nil || !h.FlowGuard(edit.FlowID, "singbox", edit.Kind, edit.Value) {
			response.ErrorWithStatus(w, 409, "refresh flow", "FLOW_CHANGED")
			return
		}
		err = svc.SaveConnectionRule(r.Context(), edit)
		if err == nil {
			response.Success(w, true)
			return
		}
	default:
		response.MethodNotAllowed(w)
		return
	}
	var conflict *router.FlowConflict
	switch {
	case errors.As(err, &conflict):
		code := "FLOW_DUPLICATE"
		if conflict.Shadow {
			code = "FLOW_SHADOW"
		}
		response.ErrorWithData(w, 409, err.Error(), code, conflict)
	case errors.Is(err, router.ErrFlowBusy):
		response.ErrorWithStatus(w, 409, err.Error(), "FLOW_BUSY")
	case errors.Is(err, router.ErrInvalidMatchers):
		response.ErrorWithStatus(w, 400, "invalid target", "FLOW_TARGET")
	case errors.Is(err, router.ErrRuleProtected):
		response.ErrorWithStatus(w, 409, "protected rule", "FLOW_PROTECTED")
	case errors.Is(err, router.ErrFlowChanged):
		response.ErrorWithStatus(w, 409, err.Error(), "FLOW_CHANGED")
	case errors.Is(err, router.ErrFlowDuplicate):
		response.ErrorWithStatus(w, 409, err.Error(), "FLOW_DUPLICATE")
	default:
		if r.Method == "GET" {
			response.ErrorWithStatus(w, 500, "read failed", "FLOW_READ")
		} else {
			response.ErrorWithStatus(w, 500, "verify configuration", "FLOW_UNCERTAIN")
		}
	}
}
