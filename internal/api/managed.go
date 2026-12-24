package api

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/managed"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// ── Response DTOs ────────────────────────────────────────────────

// ManagedPeerDTO — пир managed-сервера с ключами: ответ добавления пира и
// бэкап (storage.ManagedPeer). Без ключей — ManagedPeerPublicDTO.
type ManagedPeerDTO struct {
	PublicKey    string `json:"publicKey" example:"HHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHH="`
	PrivateKey   string `json:"privateKey" example:"IIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII="`
	PresharedKey string `json:"presharedKey" example:"JJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJJ="`
	Description  string `json:"description" example:"My Phone"`
	TunnelIP     string `json:"tunnelIP" example:"10.10.0.2"`
	DNS          string `json:"dns,omitempty" example:"8.8.8.8"`
	Enabled      bool   `json:"enabled" example:"true"`
	// i1..i5 и signatureProfile — сигнатура имитации этого клиента;
	// попадает в его .conf.
	I1               string `json:"i1,omitempty" example:"<b 0xc0>"`
	I2               string `json:"i2,omitempty"`
	I3               string `json:"i3,omitempty"`
	I4               string `json:"i4,omitempty"`
	I5               string `json:"i5,omitempty"`
	SignatureProfile string `json:"signatureProfile,omitempty" example:"quic_initial"`
	// ClientAllowedIPs — строка AllowedIPs в .conf клиента (CIDR через запятую,
	// пусто — весь трафик). RemoteSubnets — сети за клиентом, IPv4 CIDR (#713).
	ClientAllowedIPs string   `json:"clientAllowedIPs,omitempty" example:"10.10.0.0/24, 192.168.1.0/24"`
	RemoteSubnets    []string `json:"remoteSubnets,omitempty" example:"192.168.77.0/24"`
}

// ManagedServerResponse is the envelope for GET /managed-server.
type ManagedServerResponse struct {
	Success bool             `json:"success" example:"true"`
	Data    ManagedServerDTO `json:"data"`
}

// ManagedServersListResponse is the envelope for GET /managed-servers.
type ManagedServersListResponse struct {
	Success bool               `json:"success" example:"true"`
	Data    []ManagedServerDTO `json:"data"`
}

// ManagedPeerResponse is the envelope for endpoints that return a
// single managed-server peer (POST /managed-servers/{id}/peers).
type ManagedPeerResponse struct {
	Success bool           `json:"success" example:"true"`
	Data    ManagedPeerDTO `json:"data"`
}

// ManagedServerStatsResponse is the envelope for GET /managed-servers/{id}/stats.
// Reuses ManagedServerStatsDTO from servers.go (also referenced by ServersAllData).
type ManagedServerStatsResponse struct {
	Success bool                  `json:"success" example:"true"`
	Data    ManagedServerStatsDTO `json:"data"`
}

// SuggestAddressData carries a free private /24 for the create-server UI.
type SuggestAddressData struct {
	Address string `json:"address" example:"10.10.0.1"`
	Mask    string `json:"mask" example:"255.255.255.0"`
}

// SuggestAddressResponse is the envelope for GET /managed-servers/suggest-address.
type SuggestAddressResponse struct {
	Success bool               `json:"success" example:"true"`
	Data    SuggestAddressData `json:"data"`
}

// PolicyOptionDTO mirrors managed.PolicyOption (router IP Policy profile entry).
type PolicyOptionDTO struct {
	ID          string `json:"id" example:"Policy0"`
	Description string `json:"description" example:"Default policy"`
}

// PoliciesListResponse is the envelope for GET /managed-servers/policies.
type PoliciesListResponse struct {
	Success bool              `json:"success" example:"true"`
	Data    []PolicyOptionDTO `json:"data"`
}

// ASCParamsResponse is the envelope for GET /managed-servers/{id}/asc.
// The data field is the AWG signature/obfuscation params object — its
// shape depends on the active signature preset, so it is intentionally
// an opaque object in OpenAPI.
type ASCParamsResponse struct {
	Success bool                   `json:"success" example:"true"`
	Data    map[string]interface{} `json:"data" swaggertype:"object"`
}

// PeerConfData carries a generated WireGuard client .conf as a string.
type PeerConfData struct {
	Conf string `json:"conf" example:"[Interface]\nPrivateKey = ..."`
}

// PeerConfResponse is the envelope for GET /managed-servers/{id}/peers/{pubkey}/conf.
type PeerConfResponse struct {
	Success bool         `json:"success" example:"true"`
	Data    PeerConfData `json:"data"`
}

// EnabledToggleRequest is the body for endpoints that flip an enabled
// flag (SetEnabled, TogglePeer).
type EnabledToggleRequest struct {
	Enabled bool `json:"enabled" example:"true"`
}

// SetNATModeRequest is the body for POST /managed-servers/{id}/nat.
type SetNATModeRequest struct {
	Mode    string `json:"mode,omitempty" example:"internet-only" enums:"full,internet-only,none"`
	Enabled *bool  `json:"enabled,omitempty" example:"true"` // backward-compat: если mode пуст
}

// SetLANSegmentsRequest is the body for POST /managed-servers/{id}/lan-segments.
type SetLANSegmentsRequest struct {
	Segments []string `json:"segments"`
}

// LANSegmentEntryDTO is a single LAN bridge entry returned by the listing endpoint.
type LANSegmentEntryDTO struct {
	Name   string `json:"name" example:"Home"`
	Label  string `json:"label" example:"Home"`
	Subnet string `json:"subnet" example:"192.168.1.0/24"`
}

// LANSegmentsListResponse is the envelope for GET /managed-servers/lan-segments.
type LANSegmentsListResponse struct {
	Success bool                 `json:"success" example:"true"`
	Data    []LANSegmentEntryDTO `json:"data"`
}

// SetServerPolicyRequest is the body for POST /managed-servers/{id}/policy.
type SetServerPolicyRequest struct {
	Policy string `json:"policy" example:"Policy0"`
}

// CreateServerRequestDTO is the swagger-visible body for POST /managed-servers.
type CreateServerRequestDTO struct {
	Address     string `json:"address" example:"10.10.0.1"`
	Mask        string `json:"mask" example:"255.255.255.0"`
	ListenPort  int    `json:"listenPort" example:"51821"`
	Description string `json:"description,omitempty" example:"My WG Server"`
	Endpoint    string `json:"endpoint,omitempty" example:"203.0.113.42"`
	DNS         string `json:"dns,omitempty" example:"8.8.8.8"`
	MTU         int    `json:"mtu,omitempty" example:"1420"`
	GenerateASC *bool  `json:"generateAsc,omitempty" example:"true"`
	Mode        string `json:"mode,omitempty" enums:"3.1" example:"3.1"` // пусто — AWG 2.0; "3.1" — AWG 3.1 (5.02.A.11+)
}

// UpdateServerRequestDTO is the swagger-visible body for PUT /managed-servers/{id}.
type UpdateServerRequestDTO struct {
	Address     string  `json:"address" example:"10.10.0.1"`
	Mask        string  `json:"mask" example:"255.255.255.0"`
	ListenPort  int     `json:"listenPort" example:"51821"`
	Description *string `json:"description,omitempty" example:"My WG Server"`
	Endpoint    *string `json:"endpoint,omitempty" example:"203.0.113.42"`
	DNS         *string `json:"dns,omitempty" example:"8.8.8.8"`
	MTU         *int    `json:"mtu,omitempty" example:"1420"`
}

// isValidWGKey checks that a string is a valid WireGuard key (44-char base64, 32 bytes decoded).
func isValidWGKey(key string) bool {
	if len(key) != 44 || key[43] != '=' {
		return false
	}
	decoded, err := base64.StdEncoding.DecodeString(key)
	return err == nil && len(decoded) == 32
}

// ManagedServerDTO — ответ о managed-сервере: безопасный DTO без приватных
// ключей пиров. Он же — схема swagger: зеркала рядом нет, поле ответа не
// разойдётся с документацией (F291).
type ManagedServerDTO struct {
	InterfaceName string `json:"interfaceName"`
	Description   string `json:"description,omitempty"`
	Address       string `json:"address"`
	Mask          string `json:"mask"`
	ListenPort    int    `json:"listenPort"`
	Endpoint      string `json:"endpoint,omitempty"`
	KeenDNSDomain string `json:"keenDnsDomain,omitempty"`
	// KeenDNSDirect — имя KeenDNS ведёт на сам роутер (прямой доступ): только
	// тогда оно подставляется в .conf клиента (managed.ClientEndpointHost).
	KeenDNSDirect bool     `json:"keenDnsDirect,omitempty"`
	DNS           string   `json:"dns,omitempty"`
	MTU           int      `json:"mtu,omitempty"`
	NATEnabled    bool     `json:"natEnabled"`
	NATMode       string   `json:"natMode,omitempty"`
	LANSegments   []string `json:"lanSegments,omitempty"`
	// ForeignACLs — чужие списки `ip access-group … in` на интерфейсе сервера
	// (кроме нашего AWGM_<iface>), в порядке привязки. Список, привязанный
	// раньше нашего и разрешающий шире, срабатывает до выбора сегментов.
	ForeignACLs []string               `json:"foreignAcls,omitempty"`
	Policy      string                 `json:"policy"`
	Peers       []ManagedPeerPublicDTO `json:"peers"`
}

// ManagedPeerPublicDTO is a peer DTO without private/preshared keys.
type ManagedPeerPublicDTO struct {
	PublicKey   string `json:"publicKey"`
	Description string `json:"description"`
	TunnelIP    string `json:"tunnelIP"`
	DNS         string `json:"dns,omitempty"`
	Enabled     bool   `json:"enabled"`
	// I1..I5 и SignatureProfile — сигнатура имитации пира (CONTEXT.md
	// «Владелец сигнатуры»); попадает в .conf этого пира.
	I1               string `json:"i1,omitempty"`
	I2               string `json:"i2,omitempty"`
	I3               string `json:"i3,omitempty"`
	I4               string `json:"i4,omitempty"`
	I5               string `json:"i5,omitempty"`
	SignatureProfile string `json:"signatureProfile,omitempty"`
	// ClientAllowedIPs — строка AllowedIPs в .conf клиента (CIDR через запятую,
	// пусто — весь трафик). RemoteSubnets — сети за клиентом, IPv4 CIDR (#713).
	ClientAllowedIPs string   `json:"clientAllowedIPs,omitempty"`
	RemoteSubnets    []string `json:"remoteSubnets,omitempty"`
}

// toManagedServerResponse converts storage model to a safe response DTO.
func toManagedServerResponse(s *storage.ManagedServer, foreign []string) *ManagedServerDTO {
	peers := make([]ManagedPeerPublicDTO, len(s.Peers))
	for i, p := range s.Peers {
		peers[i] = ManagedPeerPublicDTO{
			PublicKey:        p.PublicKey,
			Description:      p.Description,
			TunnelIP:         p.TunnelIP,
			DNS:              p.DNS,
			Enabled:          p.Enabled,
			I1:               p.I1,
			I2:               p.I2,
			I3:               p.I3,
			I4:               p.I4,
			I5:               p.I5,
			SignatureProfile: p.SignatureProfile,
			ClientAllowedIPs: p.ClientAllowedIPs,
			RemoteSubnets:    p.RemoteSubnets,
		}
	}
	return &ManagedServerDTO{
		InterfaceName: s.InterfaceName,
		Description:   s.Description,
		Address:       s.Address,
		Mask:          s.Mask,
		ListenPort:    s.ListenPort,
		Endpoint:      s.Endpoint,
		DNS:           s.DNS,
		MTU:           s.MTU,
		NATEnabled:    s.NATEnabled,
		NATMode:       s.NATMode,
		LANSegments:   s.LANSegments,
		ForeignACLs:   foreign,
		Policy:        s.Policy,
		Peers:         peers,
	}
}

// serverResponse — DTO сервера вместе с именем KeenDNS, по которому генератор
// .conf выбирает адрес для клиентов.
func (h *ManagedServerHandler) serverResponse(ctx context.Context, s *storage.ManagedServer, foreign []string) *ManagedServerDTO {
	dto := toManagedServerResponse(s, foreign)
	dto.KeenDNSDomain, dto.KeenDNSDirect = h.svc.KeenDNSName(ctx)
	return dto
}

// ManagedServerHandler handles managed WireGuard server operations.
type ManagedServerHandler struct {
	svc     managed.ManagedServerService
	servers *ServersHandler // for shared server:updated publishing
	log     *logging.ScopedLogger
}

// SetServersHandler sets the servers handler for shared SSE publishing.
func (h *ManagedServerHandler) SetServersHandler(s *ServersHandler) { h.servers = s }

// publishServerUpdated delegates to ServersHandler to broadcast a
// resource:invalidated hint so servers polling subscribers refetch.
func (h *ManagedServerHandler) publishServerUpdated() {
	if h.servers != nil {
		h.servers.publishServerInvalidated("managed-mutation")
	}
}

// writeServersSnapshot delegates the composite ServersSnapshot response
// to ServersHandler.writeAll with a nil guard. Mutation handlers use this
// so an isolated-test construction (NewManagedServerHandler without
// SetServersHandler) falls back to a safe error response instead of a
// nil pointer panic.
func (h *ManagedServerHandler) writeServersSnapshot(w http.ResponseWriter, r *http.Request) {
	if h.servers == nil {
		response.Error(w, "servers handler not initialized", "INTERNAL_ERROR")
		return
	}
	h.servers.writeAll(w, r)
}

// NewManagedServerHandler creates a new managed server handler.
func NewManagedServerHandler(svc managed.ManagedServerService, appLogger logging.AppLogger) *ManagedServerHandler {
	return &ManagedServerHandler{
		svc: svc,
		log: logging.NewScopedLogger(appLogger, logging.GroupServer, logging.SubManaged),
	}
}

// foreignACLsFor — чужие привязки для карточки: без нашего AWGM_ (уже вычтен
// службой). `_WEBADMIN_<iface>` здесь ТОЖЕ чужой и показывается: это правила
// межсетевого экрана пользователя из веб-морды роутера, и с #879 мы их больше
// не снимаем — предупреждение на карточке заменило снятие.
// Ошибка чтения running-config → nil: карточка без предупреждения, не без сервера.
func (h *ManagedServerHandler) foreignACLsFor(ctx context.Context, iface string) []string {
	names, err := h.svc.ForeignAccessGroups(ctx, iface)
	if err != nil || len(names) == 0 {
		return nil
	}
	return names
}

// getManagedList builds the list of managed server DTOs for the composite
// servers snapshot. Always returns a non-nil slice so callers can json-marshal
// it as `[]` rather than `null`.
func (h *ManagedServerHandler) getManagedList(ctx context.Context) []*ManagedServerDTO {
	servers := h.svc.List()
	out := make([]*ManagedServerDTO, 0, len(servers))
	for i := range servers {
		out = append(out, h.serverResponse(ctx, &servers[i], h.foreignACLsFor(ctx, servers[i].InterfaceName)))
	}
	return out
}

// getManagedStatsMap builds a {id: stats} map for the composite servers
// snapshot. Always returns a non-nil map so callers can json-marshal it
// as `{}` rather than `null`. Errors per-server are skipped (best-effort
// — a single bad server should not blank out the whole snapshot).
func (h *ManagedServerHandler) getManagedStatsMap(ctx context.Context) map[string]*managed.ManagedServerStats {
	servers := h.svc.List()
	out := make(map[string]*managed.ManagedServerStats, len(servers))
	for _, sv := range servers {
		stats, err := h.svc.GetStats(ctx, sv.InterfaceName)
		if err != nil {
			continue
		}
		out[sv.InterfaceName] = stats
	}
	return out
}

// splitPath strips prefix from the escaped URL path, splits the remainder on
// '/', and percent-decodes each segment. The caller MUST pass
// r.URL.EscapedPath() (NOT r.URL.Path) — Go's net/http already
// percent-decodes r.URL.Path, which would let a literal '/' inside a
// segment value (e.g. a base64 WireGuard pubkey containing '/') split the
// path mid-segment and silently truncate downstream values.
//
// Returns ok=false on:
//   - any segment that fails percent-decoding
//   - any decoded segment exactly equal to "." or ".." (path-traversal guard)
//   - any empty segment (e.g. consecutive slashes)
//
// Empty result + ok=true means the path was exactly the prefix (or prefix+slash).
func splitPath(escaped, prefix string) ([]string, bool) {
	rest := strings.TrimPrefix(escaped, prefix)
	rest = strings.Trim(rest, "/")
	if rest == "" {
		return nil, true
	}
	raw := strings.Split(rest, "/")
	parts := make([]string, 0, len(raw))
	for _, seg := range raw {
		if seg == "" {
			return nil, false
		}
		d, err := url.PathUnescape(seg)
		if err != nil {
			return nil, false
		}
		if d == "." || d == ".." {
			return nil, false
		}
		parts = append(parts, d)
	}
	return parts, true
}

// validateID enforces a WireguardN-shaped id and writes the error response
// on failure. Returns true when the id is acceptable.
func (h *ManagedServerHandler) validateID(w http.ResponseWriter, id string) bool {
	if id == "" {
		response.Error(w, "missing managed server id", "MISSING_ID")
		return false
	}
	if !isValidWireguardName(id) {
		response.Error(w, "invalid managed server id", "INVALID_ID")
		return false
	}
	return true
}

// validatePubkey enforces a 44-char base64 WG pubkey and writes the error
// response on failure. Returns true when the pubkey is acceptable.
func (h *ManagedServerHandler) validatePubkey(w http.ResponseWriter, pubkey string) bool {
	if pubkey == "" {
		response.Error(w, "missing pubkey", "MISSING_PUBKEY")
		return false
	}
	if !isValidWGKey(pubkey) {
		response.Error(w, "invalid pubkey format", "INVALID_PUBKEY")
		return false
	}
	return true
}

// Collection dispatches the exact /api/managed-servers endpoint:
//   - GET  → List
//   - POST → Create
func (h *ManagedServerHandler) Collection(w http.ResponseWriter, r *http.Request) {
	switch r.Method {
	case http.MethodGet:
		h.List(w, r)
	case http.MethodPost:
		h.Create(w, r)
	default:
		response.MethodNotAllowed(w)
	}
}

// Subtree dispatches every URL under /api/managed-servers/, splitting on '/'
// to extract the id and any further sub-path. See the documented route
// table in this package's package doc / Task 5 plan for the full mapping.
func (h *ManagedServerHandler) Subtree(w http.ResponseWriter, r *http.Request) {
	parts, ok := splitPath(r.URL.EscapedPath(), "/api/managed-servers/")
	if !ok {
		response.Error(w, "invalid path", "INVALID_PATH")
		return
	}
	if len(parts) == 0 {
		// Trailing-slash hit on the collection root — fall through to List/Create.
		h.Collection(w, r)
		return
	}

	// Collection-level non-id endpoints.
	switch parts[0] {
	case "suggest-address":
		if len(parts) != 1 {
			response.Error(w, "unknown path", "UNKNOWN_PATH")
			return
		}
		h.SuggestAddress(w, r)
		return
	case "policies":
		if len(parts) != 1 {
			response.Error(w, "unknown path", "UNKNOWN_PATH")
			return
		}
		h.GetPolicies(w, r)
		return
	case "lan-segments":
		if len(parts) != 1 {
			response.Error(w, "unknown path", "UNKNOWN_PATH")
			return
		}
		h.ListLANSegments(w, r)
		return
	}

	// Everything past this point is an id-scoped path: parts[0] is the id.
	id := parts[0]
	if !h.validateID(w, id) {
		return
	}

	switch len(parts) {
	case 1:
		// /api/managed-servers/{id}
		switch r.Method {
		case http.MethodGet:
			h.Get(w, r, id)
		case http.MethodPut:
			h.Update(w, r, id)
		case http.MethodDelete:
			h.Delete(w, r, id)
		default:
			response.MethodNotAllowed(w)
		}
		return
	case 2:
		// /api/managed-servers/{id}/<sub>
		sub := parts[1]
		switch sub {
		case "stats":
			h.Stats(w, r, id)
		case "policy":
			h.SetPolicy(w, r, id)
		case "nat":
			h.NAT(w, r, id)
		case "lan-segments":
			h.LANSegments(w, r, id)
		case "enabled":
			h.SetEnabled(w, r, id)
		case "restart":
			h.Restart(w, r, id)
		case "asc":
			h.ASC(w, r, id)
		case "peers":
			h.AddPeer(w, r, id)
		default:
			response.Error(w, "unknown path", "UNKNOWN_PATH")
		}
		return
	case 3:
		// /api/managed-servers/{id}/peers/{pubkey}
		if parts[1] != "peers" {
			response.Error(w, "unknown path", "UNKNOWN_PATH")
			return
		}
		if parts[2] == "presets" {
			h.PeerPresets(w, r, id)
			return
		}
		pubkey := parts[2]
		if !h.validatePubkey(w, pubkey) {
			return
		}
		switch r.Method {
		case http.MethodPut:
			h.UpdatePeer(w, r, id, pubkey)
		case http.MethodDelete:
			h.DeletePeer(w, r, id, pubkey)
		default:
			response.MethodNotAllowed(w)
		}
		return
	case 4:
		// /api/managed-servers/{id}/peers/{pubkey}/{leaf}
		if parts[1] != "peers" {
			response.Error(w, "unknown path", "UNKNOWN_PATH")
			return
		}
		pubkey := parts[2]
		if !h.validatePubkey(w, pubkey) {
			return
		}
		switch parts[3] {
		case "conf":
			h.PeerConf(w, r, id, pubkey)
		case "toggle":
			h.TogglePeer(w, r, id, pubkey)
		case "traffic-reset":
			h.ResetPeerTraffic(w, r, id, pubkey)
		default:
			response.Error(w, "unknown path", "UNKNOWN_PATH")
		}
		return
	}

	response.Error(w, "unknown path", "UNKNOWN_PATH")
}

// List returns every managed server. Always emits a JSON array (never null).
// GET /api/managed-servers
//
//	@Summary		List managed servers
//	@Description	Returns every managed server (id, address, listen port, peers, ASC, NAT, enabled flag, ...). Always a JSON array, never null.
//	@Tags			managed-servers
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	ManagedServersListResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Router			/managed-servers [get]
func (h *ManagedServerHandler) List(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	response.Success(w, h.getManagedList(r.Context()))
}

// SuggestAddress returns a free private /24 for the create-server UI.
// GET /api/managed-servers/suggest-address
//
//	@Summary		Suggest managed-server address
//	@Description	Returns a free private /24 (address, mask) for the create-server UI. Avoids collisions with already-used managed-server subnets.
//	@Tags			managed-servers
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SuggestAddressResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/managed-servers/suggest-address [get]
func (h *ManagedServerHandler) SuggestAddress(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	addr, mask, err := h.svc.SuggestAddress(r.Context())
	if err != nil {
		response.Error(w, err.Error(), "SUGGEST_FAILED")
		return
	}
	response.Success(w, map[string]string{"address": addr, "mask": mask})
}

// Get returns a single managed server by id.
// GET /api/managed-servers/{id}
//
//	@Summary		Get managed server
//	@Description	Returns a single managed server by id (Wireguard{N}).
//	@Tags			managed-servers
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id	path		string	true	"Server id (e.g. Wireguard0)"
//	@Success		200	{object}	ManagedServerResponse
//	@Failure		404	{object}	APIErrorEnvelope
//	@Failure		405	{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id} [get]
func (h *ManagedServerHandler) Get(w http.ResponseWriter, r *http.Request, id string) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	server, err := h.svc.Get(id)
	if err != nil {
		response.Error(w, err.Error(), "NOT_FOUND")
		return
	}
	response.Success(w, h.serverResponse(r.Context(), server, h.foreignACLsFor(r.Context(), server.InterfaceName)))
}

// Stats returns runtime statistics for one managed server's peers.
// GET /api/managed-servers/{id}/stats
//
//	@Summary		Get managed-server peer stats
//	@Description	Returns per-peer runtime stats (handshake, rx/tx) for the named managed server.
//	@Tags			managed-servers
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id	path		string	true	"Server id"
//	@Success		200	{object}	ManagedServerStatsResponse
//	@Failure		404	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id}/stats [get]
func (h *ManagedServerHandler) Stats(w http.ResponseWriter, r *http.Request, id string) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	stats, err := h.svc.GetStats(r.Context(), id)
	if err != nil {
		response.Error(w, err.Error(), "STATS_ERROR")
		return
	}
	response.Success(w, stats)
}

// Create creates a new managed WireGuard server. The id is allocated by the
// service (next free Wireguard{N} slot) — the request body has no id.
// POST /api/managed-servers
//
//	@Summary		Create managed server
//	@Description	Creates a new managed WireGuard server. The id is allocated server-side (next free Wireguard{N} slot).
//	@Tags			managed-servers
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		CreateServerRequestDTO	true	"Address, mask, port, ASC, name"
//	@Success		200		{object}	ManagedServerResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/managed-servers [post]
func (h *ManagedServerHandler) Create(w http.ResponseWriter, r *http.Request) {
	req, ok := parseJSON[managed.CreateServerRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	server, err := h.svc.Create(r.Context(), req)
	if err != nil {
		if server == nil || !errors.Is(err, managed.ErrASCUnverified) {
			response.Error(w, err.Error(), "CREATE_FAILED")
			return
		}
		// Сервер создан и сохранён, не сверен только ASC: состояние изменилось —
		// публикуем, но успехом не отвечаем (R44, как правка ASC).
		h.svc.InvalidateCache(server.InterfaceName)
		h.publishServerUpdated()
		response.Error(w, err.Error(), "ASC_UNVERIFIED")
		return
	}
	h.svc.InvalidateCache(server.InterfaceName)
	response.Success(w, h.serverResponse(r.Context(), server, nil))
	h.publishServerUpdated()
}

// Update updates a managed server's address and/or listen port.
// PUT /api/managed-servers/{id}
//
//	@Summary		Update managed server
//	@Description	Updates a managed server's address, listen port, name, and/or other top-level fields. Returns the fresh ServersSnapshot.
//	@Tags			managed-servers
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id		path		string						true	"Server id"
//	@Param			body	body		UpdateServerRequestDTO	true	"Update payload"
//	@Success		200		{object}	ServersAllResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		404		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id} [put]
func (h *ManagedServerHandler) Update(w http.ResponseWriter, r *http.Request, id string) {
	req, ok := parseJSON[managed.UpdateServerRequest](w, r, http.MethodPut)
	if !ok {
		return
	}
	if err := h.svc.Update(r.Context(), id, req); err != nil {
		response.Error(w, err.Error(), "UPDATE_FAILED")
		return
	}
	h.svc.InvalidateCache(id)
	h.publishServerUpdated()
	h.writeServersSnapshot(w, r)
}

// Delete removes a managed server and all its peers.
// DELETE /api/managed-servers/{id}
//
//	@Summary		Delete managed server
//	@Description	Removes the named managed server along with all its peers. Returns the fresh ServersSnapshot.
//	@Tags			managed-servers
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id	path		string	true	"Server id"
//	@Success		200	{object}	ServersAllResponse
//	@Failure		404	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id} [delete]
func (h *ManagedServerHandler) Delete(w http.ResponseWriter, r *http.Request, id string) {
	if r.Method != http.MethodDelete {
		response.MethodNotAllowed(w)
		return
	}
	if err := h.svc.Delete(r.Context(), id); err != nil {
		response.Error(w, err.Error(), "DELETE_FAILED")
		return
	}
	h.svc.InvalidateCache(id)
	h.publishServerUpdated()
	h.writeServersSnapshot(w, r)
}

// SetPolicy updates the ip hotspot policy for one managed server interface.
// POST /api/managed-servers/{id}/policy
//
//	@Summary		Set managed-server IP policy
//	@Description	Updates the IP hotspot policy bound to the managed server interface. The policy must exist (see /managed-servers/policies).
//	@Tags			managed-servers
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id		path		string					true	"Server id"
//	@Param			body	body		SetServerPolicyRequest	true	"Policy id (router-side)"
//	@Success		200		{object}	ServersAllResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id}/policy [post]
func (h *ManagedServerHandler) SetPolicy(w http.ResponseWriter, r *http.Request, id string) {
	req, ok := parseJSON[SetServerPolicyRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	if err := h.svc.SetPolicy(r.Context(), id, req.Policy); err != nil {
		response.Error(w, err.Error(), "POLICY_FAILED")
		return
	}
	h.svc.InvalidateCache(id)
	h.publishServerUpdated()
	h.writeServersSnapshot(w, r)
}

// GetPolicies returns every IP Policy profile available on the router.
// This is a global catalog — not per-server — so it lives at the
// collection level even though the consumer is a per-server dropdown.
// GET /api/managed-servers/policies
//
//	@Summary		List IP Policy profiles
//	@Description	Returns the global router catalog of IP Policy profiles for use by the per-server policy dropdown. Always a JSON array, never null.
//	@Tags			managed-servers
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	PoliciesListResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/managed-servers/policies [get]
func (h *ManagedServerHandler) GetPolicies(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	opts, err := h.svc.ListPolicies(r.Context())
	if err != nil {
		response.Error(w, err.Error(), "POLICIES_FAILED")
		return
	}
	if opts == nil {
		opts = []managed.PolicyOption{}
	}
	response.Success(w, opts)
}

// NAT enables or disables NAT on one managed server interface.
// POST /api/managed-servers/{id}/nat
//
//	@Summary		Toggle managed-server NAT
//	@Description	Enables or disables NAT (masquerade) on the named managed server interface.
//	@Tags			managed-servers
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id		path		string					true	"Server id"
//	@Param			body	body		SetNATModeRequest	true	"NAT mode"
//	@Success		200		{object}	ServersAllResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id}/nat [post]
func (h *ManagedServerHandler) NAT(w http.ResponseWriter, r *http.Request, id string) {
	req, ok := parseJSON[SetNATModeRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	mode := req.Mode
	if mode == "" && req.Enabled != nil { // backward-compat
		if *req.Enabled {
			mode = "full"
		} else {
			mode = "none"
		}
	}
	if mode == "" {
		response.BadRequest(w, "NAT mode required")
		return
	}
	switch mode {
	case "full", "internet-only", "none":
	default:
		response.BadRequest(w, "invalid NAT mode: "+mode)
		return
	}
	if err := h.svc.SetNATMode(r.Context(), id, mode); err != nil {
		response.Error(w, err.Error(), "NAT_FAILED")
		return
	}
	h.svc.InvalidateCache(id)
	h.publishServerUpdated()
	h.writeServersSnapshot(w, r)
}

// SetEnabled enables or disables one managed server interface.
// POST /api/managed-servers/{id}/enabled
//
//	@Summary		Toggle managed-server enabled
//	@Description	Brings the named managed server interface up or down in NDMS. awg-manager stores nothing for this toggle.
//	@Tags			managed-servers
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id		path		string					true	"Server id"
//	@Param			body	body		EnabledToggleRequest	true	"Enabled flag"
//	@Success		200		{object}	ServersAllResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id}/enabled [post]
func (h *ManagedServerHandler) SetEnabled(w http.ResponseWriter, r *http.Request, id string) {
	req, ok := parseJSON[EnabledToggleRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	if err := h.svc.SetEnabled(r.Context(), id, req.Enabled); err != nil {
		response.Error(w, err.Error(), "SET_ENABLED_FAILED")
		return
	}
	h.svc.InvalidateCache(id)
	h.publishServerUpdated()
	h.writeServersSnapshot(w, r)
}

// managedRestartDelay — пауза перед рестартом, чтобы HTTP-ответ успел уйти с роутера
// до опускания интерфейса; шов для тестов.
var managedRestartDelay = 300 * time.Millisecond

// Restart accepts a restart/start command for one managed server.
// POST /api/managed-servers/{id}/restart
//
//	@Summary		Restart or start managed server
//	@Description	If the managed server is up, restarts it with down -> pause -> up. If it is down, starts it. The command is accepted quickly and executed in background so a client connected through this server does not cancel the operation.
//	@Tags			managed-servers
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id	path	string	true	"Server id"
//	@Success		200	{object}	APIEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		404	{object}	APIErrorEnvelope
//	@Failure		405	{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id}/restart [post]
func (h *ManagedServerHandler) Restart(w http.ResponseWriter, r *http.Request, id string) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}

	if _, err := h.svc.Get(id); err != nil {
		response.Error(w, err.Error(), "NOT_FOUND")
		return
	}

	ctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), 20*time.Second)

	go func() {
		defer cancel()

		// Give the HTTP response a small window to leave the router before the
		// interface is brought down. This keeps same-server restart from being
		// cancelled by the browser connection disappearing mid-request.
		time.Sleep(managedRestartDelay)

		if err := h.svc.RestartOrStart(ctx, id); err != nil {
			h.log.Warn("restart", id, "restart failed: "+err.Error())
			// Карточка перерисуется свежим (не изменившимся) состоянием вместо
			// вечного «перезапускается».
			h.publishServerUpdated()
			return
		}

		h.svc.InvalidateCache(id)
		h.publishServerUpdated()
	}()

	response.Success(w, map[string]any{
		"id":       id,
		"accepted": true,
	})
}

// ASC handles GET/PUT for ASC parameters of a managed server.
//
// GET /api/managed-servers/{id}/asc — read params
// PUT /api/managed-servers/{id}/asc — write params
//
//	@Summary		Get/set managed-server ASC params
//	@Description	GET returns ASCParamsResponse with the current AWG signature/obfuscation params object. PUT writes new params (raw object whose shape depends on the active signature preset) and returns the fresh ServersSnapshot.
//	@Tags			managed-servers
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id		path		string	true	"Server id"
//	@Param			body	body		object	false	"ASC params object (PUT only)"
//	@Success		200		{object}	ASCParamsResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id}/asc [get]
//	@Router			/managed-servers/{id}/asc [put]
func (h *ManagedServerHandler) ASC(w http.ResponseWriter, r *http.Request, id string) {
	switch r.Method {
	case http.MethodGet:
		params, err := h.svc.GetASCParams(r.Context(), id)
		if err != nil {
			response.Error(w, err.Error(), "GET_ASC_FAILED")
			return
		}
		response.Success(w, params)
	case http.MethodPut:
		var params json.RawMessage
		if err := json.NewDecoder(r.Body).Decode(&params); err != nil {
			response.Error(w, "invalid request body", "INVALID_BODY")
			return
		}
		if err := h.svc.SetASCParams(r.Context(), id, params); err != nil {
			if errors.Is(err, managed.ErrASCNotApplied) {
				// Запись принята, сверка не сошлась: часть могла примениться —
				// фронту есть что перечитать (F601).
				h.svc.InvalidateCache(id)
				h.publishServerUpdated()
			}
			if !errors.Is(err, managed.ErrASCUnverified) {
				response.Error(w, err.Error(), "SET_ASC_FAILED")
				return
			}
			// Роутер запись принял, сверка не прочиталась: состояние изменилось —
			// публикуем, но успехом не отвечаем (R44).
			h.svc.InvalidateCache(id)
			h.publishServerUpdated()
			response.Error(w, err.Error(), "ASC_UNVERIFIED")
			return
		}
		// Без InvalidateCache (F600): кэш сбросила сама запись (rciAfter), а
		// сверка положила в него дерево rc, прочитанное ПОСЛЕ записи. Сброс
		// здесь выкинул бы его, и снимок ответа читал бы третье дерево.
		h.publishServerUpdated()
		h.writeServersSnapshot(w, r)
	default:
		response.MethodNotAllowed(w)
	}
}

// LANSegments sets the LAN bridge segments accessible to peers of one managed server.
// POST /api/managed-servers/{id}/lan-segments
//
//	@Summary		Set managed-server LAN segments
//	@Description	Configures which LAN bridge segments (by NDMS interface name) peers of the managed server are allowed to reach via ACL-based forwarding.
//	@Tags			managed-servers
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id		path		string					true	"Server id"
//	@Param			body	body		SetLANSegmentsRequest	true	"LAN segment names"
//	@Success		200		{object}	ServersAllResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/managed-servers/{id}/lan-segments [post]
func (h *ManagedServerHandler) LANSegments(w http.ResponseWriter, r *http.Request, id string) {
	req, ok := parseJSON[SetLANSegmentsRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	if err := h.svc.SetLANSegments(r.Context(), id, req.Segments); err != nil {
		response.Error(w, err.Error(), "LAN_SEGMENTS_FAILED")
		return
	}
	h.svc.InvalidateCache(id)
	h.publishServerUpdated()
	h.writeServersSnapshot(w, r)
}

// ListLANSegments returns the router LAN bridge catalog for the UI picker.
// GET /api/managed-servers/lan-segments
//
//	@Summary		List router LAN segments
//	@Description	Returns the router's LAN bridge catalog (name, label, subnet) for use by the per-server LAN segment picker. Always a JSON array, never null.
//	@Tags			managed-servers
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	LANSegmentsListResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/managed-servers/lan-segments [get]
func (h *ManagedServerHandler) ListLANSegments(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	segs, err := h.svc.ListLANSegments(r.Context())
	if err != nil {
		response.Error(w, err.Error(), "LAN_SEGMENTS_FAILED")
		return
	}
	out := make([]LANSegmentEntryDTO, 0, len(segs))
	for _, s := range segs {
		out = append(out, LANSegmentEntryDTO{Name: s.Name, Label: s.Label, Subnet: s.Subnet})
	}
	response.Success(w, out)
}
