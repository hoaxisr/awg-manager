// internal/api/awg_outbounds.go
package api

import (
	"context"
	"errors"
	"net/http"

	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	tunnelservice "github.com/hoaxisr/awg-manager/internal/tunnel/service"
)

// AWGOutboundsService is the narrow contract this handler needs.
// Implemented by awgoutbounds.ServiceImpl.
type AWGOutboundsService interface {
	ListTags(ctx context.Context) ([]awgoutbounds.TagInfo, error)
	Interfaces(ctx context.Context) ([]awgoutbounds.Interface, error)
	Create(ctx context.Context, in awgoutbounds.Input) error
	Update(ctx context.Context, tag string, in awgoutbounds.Input) error
	Delete(ctx context.Context, tag string) error
}

// AWGOutboundTagDTO mirrors awgoutbounds.TagInfo for OpenAPI exposure.
type AWGOutboundTagDTO struct {
	Tag             string `json:"tag" example:"nl"`
	Label           string `json:"label" example:"My VPN"`
	Kind            string `json:"kind" example:"managed" enums:"managed,system"`
	Iface           string `json:"iface" example:"nwg0"`
	DNSViaInterface bool   `json:"dnsViaInterface" example:"true"`
}

// AWGOutboundInterfaceDTO mirrors awgoutbounds.Interface for OpenAPI exposure.
type AWGOutboundInterfaceDTO struct {
	Name  string `json:"name" example:"nwg0"`
	Label string `json:"label" example:"My VPN"`
	Kind  string `json:"kind" example:"managed" enums:"managed,system"`
	Up    bool   `json:"up" example:"true"`
}

// AWGOutboundInputDTO mirrors awgoutbounds.Input for OpenAPI exposure.
type AWGOutboundInputDTO struct {
	Tag           string `json:"tag" example:"nl"`
	BindInterface string `json:"bind_interface" example:"nwg0"`
	// DNSViaInterface — домены outbound'а резолвит его DNS-сервер dns-<tag>
	// (DNS туннеля, иначе 1.1.1.1) через сам outbound. В update отсутствие
	// поля сохраняет текущее состояние.
	DNSViaInterface *bool `json:"dns_via_interface,omitempty" example:"true"`
}

// AWGOutboundUpdateRequest — тег правимого outbound'а и его новое содержимое.
type AWGOutboundUpdateRequest struct {
	Tag      string              `json:"tag" example:"nl"`
	Outbound AWGOutboundInputDTO `json:"outbound"`
}

// AWGOutboundDeleteRequest — тег удаляемого outbound'а.
type AWGOutboundDeleteRequest struct {
	Tag string `json:"tag" example:"nl"`
}

// AWGOutboundsHandler — outbound'ы AWG (15-awg.json): каталог тегов для
// пикеров и автолиста, интерфейсы для привязки, CRUD.
type AWGOutboundsHandler struct {
	svc AWGOutboundsService
	// cascade — перечень тех, кто держит выход каскадом, для отказа 409.
	cascade tunnelservice.CascadeRefChecker
}

func NewAWGOutboundsHandler(svc AWGOutboundsService, cascade tunnelservice.CascadeRefChecker) *AWGOutboundsHandler {
	return &AWGOutboundsHandler{svc: svc, cascade: cascade}
}

// ServeHTTP returns the catalog of AWG-direct outbound tags.
//
//	@Summary		List AWG outbound tags
//	@Description	Returns the AWG outbounds of 15-awg.json (direct + bind_interface on an AWG tunnel interface), created by the user. Used by outbound pickers and the autolist satellite.
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	AWGOutboundTagsResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/awg-outbounds/tags [get]
func (h *AWGOutboundsHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	tags, err := h.svc.ListTags(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	// Wrapped in the standard {success, data} envelope so the frontend
	// request<T>() helper (which always expects the envelope) returns
	// the array correctly.
	response.Success(w, response.MustNotNil(tags))
}

// Interfaces returns AWG tunnel interfaces an AWG outbound can bind to.
//
//	@Summary		List AWG tunnel interfaces for AWG outbounds
//	@Description	Managed AWG tunnels (kernel and NativeWG) and system WireGuard tunnels, without awg-manager servers, with tunnel labels. A failed source is logged and the rest is returned.
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	AWGOutboundInterfacesResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/awg-outbounds/interfaces [get]
func (h *AWGOutboundsHandler) Interfaces(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	list, err := h.svc.Interfaces(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, response.MustNotNil(list))
}

// Create adds an AWG outbound.
//
//	@Summary		Add AWG outbound
//	@Description	Adds a direct outbound bound to an AWG tunnel interface to 15-awg.json; dns_via_interface adds its dns-<tag> server. One outbound per interface and tags taken by other slots (outbounds and DNS servers, every copy) are refused (409); a candidate failing the merged sing-box check is refused (400) and nothing is written.
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		AWGOutboundInputDTO	true	"AWG outbound"
//	@Success		200		{object}	OkResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		409		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/awg-outbounds/add [post]
func (h *AWGOutboundsHandler) Create(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	var in awgoutbounds.Input
	if err := decodeBody(r, &in); err != nil {
		response.BadRequest(w, err.Error())
		return
	}
	h.reply(w, in.Tag, h.svc.Create(r.Context(), in))
}

// Update edits an AWG outbound.
//
//	@Summary		Update AWG outbound
//	@Description	Renames, rebinds or toggles DNS of an AWG outbound. Rename and DNS removal are refused (409) while the old tag or its dns-<tag> is referenced; when a cascade holds it, the body is TunnelReferencedResponse (error=tunnel_referenced); moving onto an interface used by another outbound is refused (409); a candidate failing the merged sing-box check is refused (400).
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		AWGOutboundUpdateRequest	true	"Tag + new outbound"
//	@Success		200		{object}	OkResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		404		{object}	APIErrorEnvelope
//	@Failure		409		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/awg-outbounds/update [post]
func (h *AWGOutboundsHandler) Update(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	var body struct {
		Tag      string             `json:"tag"`
		Outbound awgoutbounds.Input `json:"outbound"`
	}
	if err := decodeBody(r, &body); err != nil {
		response.BadRequest(w, err.Error())
		return
	}
	h.reply(w, body.Tag, h.svc.Update(r.Context(), body.Tag, body.Outbound))
}

// Delete removes an AWG outbound with its DNS server.
//
//	@Summary		Delete AWG outbound
//	@Description	Removes an AWG outbound and its dns-<tag> server; refused (409) while either is referenced; when a cascade holds it, the body is TunnelReferencedResponse (error=tunnel_referenced).
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		AWGOutboundDeleteRequest	true	"Tag"
//	@Success		200		{object}	OkResponse
//	@Failure		404		{object}	APIErrorEnvelope
//	@Failure		409		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/awg-outbounds/delete [post]
func (h *AWGOutboundsHandler) Delete(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	var body struct {
		Tag string `json:"tag"`
	}
	if err := decodeBody(r, &body); err != nil {
		response.BadRequest(w, err.Error())
		return
	}
	h.reply(w, body.Tag, h.svc.Delete(r.Context(), body.Tag))
}

func (h *AWGOutboundsHandler) reply(w http.ResponseWriter, tag string, err error) {
	// Держит каскад — отказ с перечнем; остальные ссылки называет сам сервис.
	if errors.Is(err, awgoutbounds.ErrReferenced) &&
		refusedByReferences(w, tunnelservice.CheckOutboundTagReferences(tag, tag, nil, nil, h.cascade)) {
		return
	}
	switch {
	case err == nil:
		response.Success(w, map[string]bool{"ok": true})
	case errors.Is(err, awgoutbounds.ErrInvalid):
		response.BadRequest(w, err.Error())
	case errors.Is(err, awgoutbounds.ErrNotFound):
		response.ErrorWithStatus(w, http.StatusNotFound, err.Error(), "NOT_FOUND")
	case errors.Is(err, awgoutbounds.ErrTagConflict), errors.Is(err, awgoutbounds.ErrIfaceTaken),
		errors.Is(err, awgoutbounds.ErrReferenced):
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "CONFLICT")
	default:
		response.InternalError(w, err.Error())
	}
}

// AWGOutboundTagsResponse is the envelope shape for /singbox/awg-outbounds/tags.
type AWGOutboundTagsResponse struct {
	Success bool                `json:"success" example:"true"`
	Data    []AWGOutboundTagDTO `json:"data"`
}

// AWGOutboundInterfacesResponse is the envelope for /singbox/awg-outbounds/interfaces.
type AWGOutboundInterfacesResponse struct {
	Success bool                      `json:"success" example:"true"`
	Data    []AWGOutboundInterfaceDTO `json:"data"`
}

// Tags — выходы через AWG для тех, кто не ходит через HTTP (MCP): то же,
// что отдаёт GET /singbox/awg-outbounds/tags.
func (h *AWGOutboundsHandler) Tags(ctx context.Context) ([]awgoutbounds.TagInfo, error) {
	return h.svc.ListTags(ctx)
}
