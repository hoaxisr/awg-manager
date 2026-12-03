package api

import (
	"context"
	"net/http"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/response"
)

// EgressOptionsQuery задаёт контекст фильтрации/проверки циклов для
// GET /api/singbox/egress-options.
type EgressOptionsQuery struct {
	Exclude        string
	ExcludeSub     string
	MemberSubIDs   []string
	HasMemberParam bool
}

// EgressInterfaceOptionDTO описывает физический/WAN/клиентский интерфейс
// роутера для bind_interface (зеркалит SingboxRouterWANInterfaceDTO).
type EgressInterfaceOptionDTO struct {
	Name    string `json:"name" example:"eth3"`
	Label   string `json:"label" example:"ISP2"`
	Up      bool   `json:"up" example:"true"`
	Foreign bool   `json:"foreign,omitempty" example:"false"`
	Absent  bool   `json:"absent,omitempty" example:"false"`
}

// EgressTargetOptionDTO описывает outbound-цель для каскадного detour
// (AWG/WG/AWG3, одиночный туннель sing-box, подписка или сводная группа).
type EgressTargetOptionDTO struct {
	Tag            string `json:"tag" example:"awg-vpn1"`
	Label          string `json:"label" example:"Amsterdam AWG"`
	Kind           string `json:"kind,omitempty" example:"managed"`
	Subtitle       string `json:"subtitle,omitempty" example:"amsterdam.example:51820"`
	Running        bool   `json:"running" example:"true"`
	Enabled        bool   `json:"enabled" example:"true"`
	Disabled       bool   `json:"disabled,omitempty"`
	DisabledReason string `json:"disabledReason,omitempty"`
}

// EgressOptionsData содержит сгруппированный каталог допустимых исходящих
// выходов и пометки вариантов, выбор которых создал бы цикл или коллизию.
type EgressOptionsData struct {
	Interfaces         []EgressInterfaceOptionDTO `json:"interfaces"`
	AWG                []EgressTargetOptionDTO    `json:"awg"`
	Tunnels            []EgressTargetOptionDTO    `json:"tunnels"`
	Subscriptions      []EgressTargetOptionDTO    `json:"subscriptions"`
	SubscriptionGroups []EgressTargetOptionDTO    `json:"subscriptionGroups"`
}

// EgressOptionsResponse is the envelope for GET /api/singbox/egress-options.
type EgressOptionsResponse struct {
	Success bool              `json:"success" example:"true"`
	Data    EgressOptionsData `json:"data"`
}

// SetEgressOptionsProvider подключает провайдер объединённого каталога
// исходящих интерфейсов и каскадных целей.
func (h *SingboxHandler) SetEgressOptionsProvider(fn func(ctx context.Context, q EgressOptionsQuery) (EgressOptionsData, error)) {
	h.egressProvider = fn
}

// EgressOptions handles GET /api/singbox/egress-options.
//
//	@Summary		List egress options (router interfaces + cascade tunnels/subscriptions)
//	@Description	Returns router bindable interfaces and all selectable cascade detour targets (AWG/WG/AWG3, single sing-box tunnels, subscriptions, aggregate groups), marking targets that would create a routing cycle as disabled.
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Param			exclude			query		string	false	"Outbound tag being edited (excluded / used as cycle root)"
//	@Param			excludeSub		query		string	false	"Subscription ID being edited (expands selector + members for cycle detection)"
//	@Param			memberSubIds	query		string	false	"Comma-separated subscription IDs inside an aggregate group being edited"
//	@Success		200				{object}	EgressOptionsResponse
//	@Failure		500				{object}	APIErrorEnvelope
//	@Router			/singbox/egress-options [get]
func (h *SingboxHandler) EgressOptions(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	qv := r.URL.Query()
	rawMembers := strings.TrimSpace(qv.Get("memberSubIds"))
	hasMember := qv.Has("memberSubIds")
	var memberIDs []string
	if rawMembers != "" {
		for _, part := range strings.Split(rawMembers, ",") {
			if p := strings.TrimSpace(part); p != "" {
				memberIDs = append(memberIDs, p)
			}
		}
	}
	q := EgressOptionsQuery{
		Exclude:        strings.TrimSpace(qv.Get("exclude")),
		ExcludeSub:     strings.TrimSpace(qv.Get("excludeSub")),
		MemberSubIDs:   memberIDs,
		HasMemberParam: hasMember,
	}
	if h.egressProvider == nil {
		response.Success(w, EgressOptionsData{
			Interfaces:         []EgressInterfaceOptionDTO{},
			AWG:                []EgressTargetOptionDTO{},
			Tunnels:            []EgressTargetOptionDTO{},
			Subscriptions:      []EgressTargetOptionDTO{},
			SubscriptionGroups: []EgressTargetOptionDTO{},
		})
		return
	}
	data, err := h.egressProvider(r.Context(), q)
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	if data.Interfaces == nil {
		data.Interfaces = []EgressInterfaceOptionDTO{}
	}
	if data.AWG == nil {
		data.AWG = []EgressTargetOptionDTO{}
	}
	if data.Tunnels == nil {
		data.Tunnels = []EgressTargetOptionDTO{}
	}
	if data.Subscriptions == nil {
		data.Subscriptions = []EgressTargetOptionDTO{}
	}
	if data.SubscriptionGroups == nil {
		data.SubscriptionGroups = []EgressTargetOptionDTO{}
	}
	response.Success(w, data)
}
