package api

import (
	"net"
	"net/http"
	"strconv"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/connections"
	"github.com/hoaxisr/awg-manager/internal/response"
)

// ── Response DTOs ────────────────────────────────────────────────

// ConnectionProtocolsDTO holds per-protocol connection counts.
type ConnectionProtocolsDTO struct {
	TCP  int `json:"tcp" example:"28"`
	UDP  int `json:"udp" example:"12"`
	ICMP int `json:"icmp" example:"2"`
}

// ConnectionStatsDTO mirrors frontend ConnectionStats.
type ConnectionStatsDTO struct {
	Total     int                    `json:"total" example:"42"`
	Direct    int                    `json:"direct" example:"30"`
	Tunneled  int                    `json:"tunneled" example:"12"`
	Singbox   int                    `json:"singbox" example:"3"`
	Local     int                    `json:"local" example:"5"`
	Protocols ConnectionProtocolsDTO `json:"protocols"`
}

// ConntrackConnectionDTO mirrors frontend ConntrackConnection.
type ConntrackConnectionDTO struct {
	Generation     string   `json:"generation,omitempty"`
	DestinationKey string   `json:"destinationKey,omitempty"`
	PoolRisk       bool     `json:"poolRisk,omitempty"`
	FlowID         string   `json:"flowId,omitempty"`
	Engine         string   `json:"engine,omitempty"`
	Mode           string   `json:"mode,omitempty"`
	Ambiguous      bool     `json:"ambiguous,omitempty"`
	RuleKey        string   `json:"ruleKey,omitempty"`
	RuleLabel      string   `json:"ruleLabel,omitempty"`
	Outbound       string   `json:"outbound,omitempty"`
	OutboundKey    string   `json:"outboundKey,omitempty"`
	OutboundType   string   `json:"outboundType,omitempty"`
	Selection      string   `json:"selection,omitempty"`
	SelectionKey   string   `json:"selectionKey,omitempty"`
	SelectionType  string   `json:"selectionType,omitempty"`
	TargetIP       string   `json:"targetIP,omitempty"`
	ExitType       string   `json:"exitType,omitempty"`
	GroupID        string   `json:"groupId,omitempty"`
	Domain         string   `json:"domain,omitempty"`
	RealIP         string   `json:"realIp,omitempty"`
	FakeIP         string   `json:"fakeIp,omitempty"`
	InRate         *float64 `json:"inRate,omitempty"`
	OutRate        *float64 `json:"outRate,omitempty"`

	ClientKey   string   `json:"clientKey,omitempty"`
	Origin      string   `json:"origin,omitempty"`
	Owner       string   `json:"owner,omitempty"`
	RouteSource string   `json:"routeSource,omitempty"`
	FircGroup   string   `json:"fircGroup,omitempty"`
	Rate        *float64 `json:"rate,omitempty"`
	Observed    int64    `json:"observed,omitempty"`
	Counted     bool     `json:"counted"`
	Panel       bool     `json:"panel,omitempty"`
	Protocol    string   `json:"protocol" example:"tcp"`
	Src         string   `json:"src" example:"192.168.1.100"`
	Dst         string   `json:"dst" example:"8.8.8.8"`
	SrcPort     int      `json:"srcPort" example:"54321"`
	DstPort     int      `json:"dstPort" example:"443"`
	State       string   `json:"state" example:"ESTABLISHED"`
	Packets     int      `json:"packets" example:"15"`
	Bytes       int      `json:"bytes" example:"4096"`
	BytesIn     int      `json:"bytesIn" example:"3072"`
	BytesOut    int      `json:"bytesOut" example:"1024"`
	TTL         int      `json:"ttl" example:"1183"`
	ExitKey     string   `json:"exitKey,omitempty"`
	RouteClass  string   `json:"routeClass" example:"tunnel"`
	Interface   string   `json:"interface" example:"nwg0"`
	TunnelId    string   `json:"tunnelId" example:"tun_abc123"`
	TunnelName  string   `json:"tunnelName" example:"My VPN"`
	ClientMac   string   `json:"clientMac" example:"aa:bb:cc:dd:ee:ff"`
	ClientName  string   `json:"clientName" example:"My Phone"`
}

// ConnectionBucketDTO mirrors connections.Bucket.
type ConnectionBucketDTO struct {
	Address  string `json:"address,omitempty"`
	Multiple bool   `json:"multiple,omitempty"`
	Key      string `json:"key" example:"@direct"`
	Label    string `json:"label,omitempty" example:"Напрямую"`
	Count    int    `json:"count" example:"12"`
	BytesIn  int    `json:"bytesIn" example:"4096"`
	BytesOut int    `json:"bytesOut" example:"1024"`
}

// ConnectionsPaginationDTO mirrors frontend ConnectionsPagination.
type ConnectionsPaginationDTO struct {
	Total    int `json:"total" example:"42"`
	Offset   int `json:"offset" example:"0"`
	Limit    int `json:"limit" example:"50"`
	Returned int `json:"returned" example:"42"`
}

// TunnelConnectionInfoDTO mirrors frontend TunnelConnectionInfo.
type TunnelConnectionInfoDTO struct {
	Name      string `json:"name" example:"My VPN"`
	Interface string `json:"interface" example:"nwg0"`
	Count     int    `json:"count" example:"12"`
}

type ConnTotalsDTO struct {
	Count    int   `json:"count"`
	Counted  int   `json:"counted"`
	BytesIn  int64 `json:"bytesIn"`
	BytesOut int64 `json:"bytesOut"`
}
type ConnRankDTO struct {
	ConnTotalsDTO
	Key      string `json:"key"`
	Label    string `json:"label,omitempty"`
	Address  string `json:"address,omitempty"`
	Multiple bool   `json:"multiple,omitempty"`
	Fake     bool   `json:"fake,omitempty"`
}
type ConnScopeDTO struct {
	ConnTotalsDTO
	Sources int            `json:"sources"`
	Routes  []ConnRankDTO  `json:"routes"`
	Other   *ConnTotalsDTO `json:"other,omitempty"`
}
type ConnAnalyticsDTO struct {
	Eligible int `json:"eligible"`
	ConnTotalsDTO
	Dimension string         `json:"dimension"`
	Metric    string         `json:"metric"`
	Unique    int            `json:"unique"`
	Offset    int            `json:"offset"`
	Items     []ConnRankDTO  `json:"items"`
	Other     *ConnTotalsDTO `json:"other,omitempty"`
}

type ConnectionMonitorDTO struct {
	Scope      *ConnScopeDTO         `json:"scope,omitempty"`
	Analytics  *ConnAnalyticsDTO     `json:"analytics,omitempty"`
	Engines    []ConnectionBucketDTO `json:"engines"`
	Routing    *RoutingDTO           `json:"routing,omitempty"`
	Rules      []ConnectionBucketDTO `json:"rules,omitempty"`
	Outbounds  []ConnectionBucketDTO `json:"outbounds,omitempty"`
	Selections []ConnectionBucketDTO `json:"selections,omitempty"`
	Groups     []ConnectionBucketDTO `json:"groups"`
	Modes      []ConnectionBucketDTO `json:"modes"`

	Sources    int                   `json:"sources"`
	Clients    []ConnectionBucketDTO `json:"clients"`
	Matches    int                   `json:"matches"`
	Routes     []ConnectionBucketDTO `json:"routes"`
	RateReason string                `json:"rateReason,omitempty"`
	Interval   float64               `json:"interval"`
	Partial    bool                  `json:"partial"`
	Accounting bool                  `json:"accounting"`
	Panel      bool                  `json:"panel"`
}

// ConnectionsData mirrors frontend ConnectionsResponse.
type ConnectionsData struct {
	Monitor *ConnectionMonitorDTO `json:"monitor,omitempty"`
	Stats   ConnectionStatsDTO    `json:"stats"`
	// Tunnels: сводка по маршрутам; ключи — tunnelID и псевдо-классы
	// "@direct" / "@singbox" / "@local".
	Tunnels     map[string]TunnelConnectionInfoDTO `json:"tunnels"`
	ByTunnel    []ConnectionBucketDTO              `json:"byTunnel"`
	ByClient    []ConnectionBucketDTO              `json:"byClient"`
	ByDst       []ConnectionBucketDTO              `json:"byDst"`
	Connections []ConntrackConnectionDTO           `json:"connections"`
	Pagination  ConnectionsPaginationDTO           `json:"pagination"`
	FetchedAt   string                             `json:"fetchedAt" example:"2024-01-15T10:30:00Z"`
}

// ConnectionsResponseEnvelope is the envelope for GET /connections.
type ConnectionsResponseEnvelope struct {
	Success bool            `json:"success" example:"true"`
	Data    ConnectionsData `json:"data"`
}

// ConnectionsHandler handles GET /api/connections.
type ConnectionsHandler struct {
	svc *connections.Service
}

// NewConnectionsHandler creates a new connections handler.
func NewConnectionsHandler(svc *connections.Service) *ConnectionsHandler {
	return &ConnectionsHandler{svc: svc}
}

// List returns filtered and paginated conntrack connections.
//
//	@Summary		Connections list
//	@Tags			connections
//	@Produce		json
//	@Security		CookieAuth
//
// @Param hideSystem query bool false "Hide router services"
// @Param hideTransport query bool false "Hide VPN transport"
// @Param presentation query string false "Optional monitor or analytics view"
// @Param dimension query string false "route, client, destination, engine, group, rule, selection or outbound"
// @Param metric query string false "count, bytesIn, bytesOut or bytes"
// @Param rankOffset query int false "Ranking offset, multiple of ten"
// @Param ruleKey query string false "Exact Sing-box condition key"
// @Param outboundKey query string false "Exact Sing-box outbound key"
// @Param selectionKey query string false "Exact Sing-box selection key"
// @Param exitType query string false "direct, proxy, vpn, local or unknown"
// @Param routeKey query string false "Exact exit key"
// @Param destinationKey query string false "Exact dns: or ip: key"
// @Param engine query string false "Engine"
// @Param groupId query string false "FIRC group ID"
// @Param mode query string false "Ingress mode"
// @Param onlyFake query bool false "Attributed FakeIP only"
// @Param onlyDirect query bool false "Direct interface only"
// @Param monitor query bool false "Include source and route summary"
// @Param clients query bool false "Include up to 50 sources"
// @Param clientOffset query int false "Source offset"
// @Param clientSearch query string false "Source catalog query"
// @Param clientKey query string false "Exact source key"
// @Param dstIP query string false "Exact destination address"
// @Param vpn query bool false "Only verified tunnel flows"
// @Param hidePanel query bool false "Exclude this listener"
// @Param hideWait query bool false "Exclude TIME_WAIT"
// @Param active query bool false "Measured positive transfer"
// @Param sortBy query string false "proto, src, dst, iface, state, bytes, bytesIn, bytesOut, packets, rate, inRate, outRate, domain, engine, fircGroup, fakeIp, realIp, rule, selection or outbound"
// @Success 200 {object} ConnectionsResponseEnvelope
//
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/connections [get]
func (h *ConnectionsHandler) List(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}

	q := r.URL.Query()
	params := connections.ListParams{
		Tunnel:   q.Get("tunnel"),
		Protocol: q.Get("protocol"),
		State:    q.Get("state"),
		Search:   q.Get("search"),
		SortBy:   q.Get("sortBy"),
		SortDir:  q.Get("sortDir"),
	}

	for key, flag := range map[string]*bool{"hideSystem": &params.HideSystem, "hideTransport": &params.HideTransport, "onlyFake": &params.OnlyFake, "onlyDirect": &params.OnlyDirect, "monitor": &params.Monitor, "clients": &params.IncludeClients, "vpn": &params.VPN, "hidePanel": &params.HidePanel, "hideWait": &params.HideWait, "active": &params.Active} {
		if q.Has(key) {
			v, err := strconv.ParseBool(q.Get(key))
			if err != nil {
				response.BadRequest(w, "invalid "+key)
				return
			}
			*flag = v
		}
	}
	if q.Has("clientOffset") {
		n, err := strconv.Atoi(q.Get("clientOffset"))
		if err != nil || n < 0 {
			response.BadRequest(w, "invalid clientOffset")
			return
		}
		params.ClientOffset = n
	}
	params.ClientSearch = q.Get("clientSearch")
	params.Presentation = connections.Presentation{View: q.Get("presentation"), RuleKey: q.Get("ruleKey"), SelectionKey: q.Get("selectionKey"), OutboundKey: q.Get("outboundKey"), ExitType: q.Get("exitType"), Dimension: q.Get("dimension"), Metric: q.Get("metric"), RouteKey: q.Get("routeKey"), DestinationKey: q.Get("destinationKey")}
	if q.Has("rankOffset") {
		n, err := strconv.Atoi(q.Get("rankOffset"))
		if err != nil || params.View != "analytics" {
			response.BadRequest(w, "invalid rankOffset")
			return
		}
		params.RankOffset = n
	}
	if !params.Presentation.Valid() || params.View != "" && !params.Monitor {
		response.BadRequest(w, "invalid connection presentation")
		return
	}
	params.Engine = q.Get("engine")
	params.GroupID = q.Get("groupId")
	params.Mode = q.Get("mode")
	if len(params.Engine) > 32 || len(params.GroupID) > 128 || len(params.Mode) > 64 {
		response.BadRequest(w, "invalid filter")
		return
	}
	params.ClientKey = q.Get("clientKey")
	if len(params.ClientSearch) > 512 || len(params.ClientKey) > 64 || len(params.Search) > 1024 {
		response.BadRequest(w, "query too long")
		return
	}
	if key := params.ClientKey; key != "" {
		if ip := net.ParseIP(key); ip != nil {
			params.ClientKey = ip.String()
		} else if mac, err := net.ParseMAC(key); err == nil && len(mac) == 6 {
			params.ClientKey = mac.String()
		} else {
			response.BadRequest(w, "invalid clientKey")
			return
		}
	}
	if dst := q.Get("dstIP"); dst != "" {
		ip := net.ParseIP(dst)
		if ip == nil {
			response.BadRequest(w, "invalid dstIP")
			return
		}
		params.DstIP = ip.String()
	}
	if addr, ok := r.Context().Value(http.LocalAddrContextKey).(*net.TCPAddr); ok && addr.IP != nil && !addr.IP.IsUnspecified() {
		params.PanelIP = addr.IP.String()
		params.PanelPort = addr.Port
	}
	if v := q.Get("offset"); v != "" {
		n, err := strconv.Atoi(v)
		if err != nil {
			response.BadRequest(w, "invalid offset parameter")
			return
		}
		params.Offset = n
	}
	if v := q.Get("limit"); v != "" {
		n, err := strconv.Atoi(v)
		if err != nil {
			response.BadRequest(w, "invalid limit parameter")
			return
		}
		params.Limit = n
	}

	w.Header().Set("Cache-Control", "no-store")
	resp, err := h.svc.List(r.Context(), params)
	if err != nil {
		response.ErrorWithStatus(w, http.StatusServiceUnavailable, "Conntrack not available", "CONNTRACK_UNAVAILABLE")
		return
	}

	response.Success(w, resp)
}

// ConnectionKillData is the payload for DELETE /connections.
type ConnectionKillData struct {
	OK bool `json:"ok" example:"true"`
}

// ConnectionKillEnvelope is the envelope for DELETE /connections.
type ConnectionKillEnvelope struct {
	Success bool               `json:"success" example:"true"`
	Data    ConnectionKillData `json:"data"`
}

// Kill deletes one conntrack entry by its 5-tuple.
//
//	@Summary		Kill connection
//
// @Param flowId query string false "Snapshot identity for guarded deletion"
//
//	@Tags			connections
//	@Produce		json
//	@Security		CookieAuth
//	@Param			src		query	string	true	"source IP"
//	@Param			dst		query	string	true	"destination IP"
//	@Param			srcPort	query	int		true	"source port"
//	@Param			dstPort	query	int		true	"destination port"
//	@Param			protocol	query	string	true	"tcp | udp"
//	@Success		200	{object}	ConnectionKillEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/connections [delete]
func (h *ConnectionsHandler) Kill(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	p := connections.KillParams{
		Src:      q.Get("src"),
		Dst:      q.Get("dst"),
		Protocol: strings.ToLower(q.Get("protocol")),
	}
	srcPort, err1 := strconv.Atoi(q.Get("srcPort"))
	dstPort, err2 := strconv.Atoi(q.Get("dstPort"))
	if err1 != nil || err2 != nil ||
		srcPort < 0 || srcPort > 65535 || dstPort < 0 || dstPort > 65535 ||
		net.ParseIP(p.Src) == nil || net.ParseIP(p.Dst) == nil {
		response.BadRequest(w, "invalid kill parameters")
		return
	}
	if p.Protocol != "tcp" && p.Protocol != "udp" {
		response.BadRequest(w, "protocol must be tcp or udp")
		return
	}
	p.SrcPort, p.DstPort = srcPort, dstPort

	if q.Has("flowId") && !h.svc.CheckReset(q.Get("flowId"), &p) {
		response.ErrorWithStatus(w, http.StatusConflict, "Connection changed or identity unavailable", "FLOW_CHANGED")
		return
	}
	if err := connections.Kill(p); err != nil {
		response.ErrorWithStatus(w, http.StatusInternalServerError,
			"Failed to kill connection: "+err.Error(), "CONNTRACK_KILL_FAILED")
		return
	}
	// Иначе следующий запрос списка (в пределах TTL снимка) вернёт убитое
	// соединение как живое.
	h.svc.InvalidateSnapshot()
	response.Success(w, ConnectionKillData{OK: true})
}

type RouteEvidenceDTO struct {
	ReplySrc string `json:"replySrc,omitempty"`
	ReplyDst string `json:"replyDst,omitempty"`
	ReplySP  int    `json:"replySrcPort,omitempty"`
	ReplyDP  int    `json:"replyDstPort,omitempty"`
	Ifw      int    `json:"ifw,omitempty"`
	Ifl      int    `json:"ifl,omitempty"`
	Mark     uint32 `json:"mark"`
	NMark    uint32 `json:"nmark"`
	Zone     string `json:"zone,omitempty"`
	ID       string `json:"id,omitempty"`
}
type RouteStepDTO struct {
	Kind       string `json:"kind"`
	Value      string `json:"value,omitempty"`
	Detail     string `json:"detail,omitempty"`
	Source     string `json:"source"`
	Confidence string `json:"confidence"`
}
type RouteExplanationDTO struct {
	FlowID     string            `json:"flowId"`
	Status     string            `json:"status"`
	Steps      []RouteStepDTO    `json:"steps"`
	Technical  *RouteEvidenceDTO `json:"technical,omitempty"`
	Addresses  []string          `json:"addresses,omitempty"`
	Start      string            `json:"start,omitempty"`
	Incomplete bool              `json:"incomplete,omitempty"`
	DNSAt      int64             `json:"dnsAt,omitempty"`
}

type ConnectionExplanationEnvelope struct {
	Success bool                `json:"success"`
	Data    RouteExplanationDTO `json:"data"`
}

// Explain returns evidence for one opaque snapshot identifier.
// @Summary Explain a connection route
// @Tags connections
// @Produce json
// @Param id query string true "Flow identifier from the monitor snapshot"
// @Success 200 {object} ConnectionExplanationEnvelope
// @Router /connections/explain [get]
func (h *ConnectionsHandler) Explain(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	id := r.URL.Query().Get("id")
	if len(id) < 26 || len(id) > 40 || strings.Trim(id, "0123456789abcdef-") != "" {
		response.BadRequest(w, "invalid flow id")
		return
	}
	w.Header().Set("Cache-Control", "no-store")
	response.Success(w, h.svc.Explain(r.Context(), id))
}

type RoutingDTO struct {
	AutoOnly    bool   `json:"autoOnly,omitempty"`
	Mixed       bool   `json:"mixed,omitempty"`
	Configured  string `json:"configured"`
	Active      string `json:"active"`
	State       string `json:"state"`
	Mode        string `json:"mode"`
	ClashReason string `json:"clashReason,omitempty"`
	DNSReason   string `json:"dnsReason,omitempty"`
	Clash       string `json:"clash"`
	Firc        bool   `json:"firc"`
	Singbox     bool   `json:"singbox"`
	Selection   bool   `json:"selection"`
}
