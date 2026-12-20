package api

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/netip"
	"strings"
	"sync"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
)

type FlowGuard func(id, engine, kind, value string) bool
type FircFlowStore interface {
	GroupsWithRules(context.Context) ([]fircpkg.GroupDetail, error)
	AddGroupRule(context.Context, string, fircpkg.NewRule) error
}
type FircFlowHandler struct {
	Store  FircFlowStore
	Active func(context.Context) bool
	Guard  FlowGuard
	mu     sync.Mutex
}
type FlowGroup struct {
	ID        string   `json:"id"`
	Name      string   `json:"name"`
	Interface []string `json:"interface"`
	Enable    bool     `json:"enable"`
	Limited   bool     `json:"limited"`
	Revision  string   `json:"revision"`
}
type FlowGroupsResponse struct {
	Success bool        `json:"success"`
	Data    []FlowGroup `json:"data"`
}
type FircFlowEdit struct {
	FlowID    string `json:"flowId"`
	Group     string `json:"group"`
	Revision  string `json:"revision"`
	Kind      string `json:"kind"`
	Value     string `json:"value"`
	Confirmed bool   `json:"confirmed"`
}

func flowGroup(g fircpkg.GroupDetail) FlowGroup {
	// Deliberately omit resolver health, sync counters and runtime status.
	listIDs := []string{}
	for _, l := range g.Lists {
		listIDs = append(listIDs, l.ID, l.URL)
	}
	// Normalize omitted lists and explicit empty lists, plus the default
	// enabled state. The daemon may materialize defaults on save.
	rules := make([]fircpkg.GroupRule, len(g.Rules))
	copy(rules, g.Rules)
	for i := range rules {
		if rules[i].Enable != nil && *rules[i].Enable {
			rules[i].Enable = nil
		}
	}
	if len(g.Devices.Allow) == 0 {
		g.Devices.Allow = nil
	}
	if len(g.Devices.Deny) == 0 {
		g.Devices.Deny = nil
	}
	if g.Resolve.Tunnel != nil && *g.Resolve.Tunnel {
		g.Resolve.Tunnel = nil
	}
	if g.Interface == nil {
		g.Interface = []string{}
	}
	data, _ := json.Marshal([]any{g.ID, g.Name, g.Enabled(), g.Interface, g.Devices, g.Resolve, rules, listIDs, g.Block, g.Cloudflare})
	return FlowGroup{g.ID, g.Name, g.Interface, g.Enabled(), len(g.Devices.Allow)+len(g.Devices.Deny) > 0, fmt.Sprintf("%x", sha256.Sum256(data))}
}
func groupConflict(g fircpkg.GroupDetail, rule fircpkg.NewRule) string {
	conflict := ""
	for _, v := range g.Rules {
		a, b := strings.TrimSuffix(strings.ToLower(strings.TrimSpace(v.Rule)), "."), rule.Rule
		same := a == b && rule.Type == v.Type
		covered := same || v.Type == "namespace" && (rule.Type == "domain" || rule.Type == "namespace") && (b == a || strings.HasSuffix(b, "."+a))
		overlap := rule.Type == "namespace" && (v.Type == "domain" || v.Type == "namespace") && (a == b || strings.HasSuffix(a, "."+b))
		if (v.Type == "subnet" || v.Type == "subnet6") && v.Type == rule.Type {
			x, e := netip.ParsePrefix(a)
			y, f := netip.ParsePrefix(b)
			if e == nil && f == nil {
				overlap = x.Overlaps(y)
				covered = overlap && x.Bits() <= y.Bits()
			}
		}
		if v.Enable != nil && !*v.Enable {
			if same && conflict == "" {
				conflict = "FLOW_DISABLED"
			}
			continue
		}
		if covered && v.Ports == "" && v.Proto == "" {
			return "FLOW_DUPLICATE"
		}
		if covered || overlap {
			conflict = "FLOW_PARTIAL"
		}
	}
	return conflict
}

// List returns versioned AWGM Route targets.
// @Tags connections
// @Success 200 {object} FlowGroupsResponse
// @Router /connections/groups [get]
func (h *FircFlowHandler) List(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	if r.Method != "GET" {
		response.MethodNotAllowed(w)
		return
	}
	if !h.Active(r.Context()) {
		response.ErrorWithStatus(w, 409, "engine changed", "FLOW_CHANGED")
		return
	}
	groups, err := h.Store.GroupsWithRules(r.Context())
	if err != nil {
		response.ErrorWithStatus(w, 502, "read failed", "FLOW_READ")
		return
	}
	out := []FlowGroup{}
	for _, g := range groups {
		out = append(out, flowGroup(g))
	}
	response.Success(w, out)
}

// Save adds one rule, verifying the result of the daemon call.
// @Tags connections
// @Param edit body FircFlowEdit true "Versioned group edit"
// @Success 200 {object} FlowEditResponse
// @Router /connections/groups [post]
func (h *FircFlowHandler) Save(w http.ResponseWriter, r *http.Request) {
	if r.Method != "POST" {
		response.MethodNotAllowed(w)
		return
	}
	var v FircFlowEdit
	d := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4096))
	d.DisallowUnknownFields()
	if d.Decode(&v) != nil || d.Decode(new(any)) != io.EOF || !router.ValidFlowTarget(v.Kind, v.Value) {
		response.ErrorWithStatus(w, 400, "invalid target", "FLOW_TARGET")
		return
	}
	reject := func(code string) { response.ErrorWithStatus(w, 409, "check group before saving", code) }
	if !h.mu.TryLock() {
		reject("FLOW_BUSY")
		return
	}
	defer h.mu.Unlock()
	ctx := r.Context()
	if !h.Active(ctx) {
		reject("FLOW_CHANGED")
		return
	}
	groups, err := h.Store.GroupsWithRules(ctx)
	if err != nil {
		response.ErrorWithStatus(w, 502, "read failed", "FLOW_READ")
		return
	}
	for _, g := range groups {
		if g.ID != v.Group {
			continue
		}
		if !g.Enabled() || flowGroup(g).Revision != v.Revision {
			reject("FLOW_CHANGED")
			return
		}
		rule := fircpkg.NewRule{Enable: true, Rule: v.Value, Type: v.Kind}
		switch v.Kind {
		case "suffix":
			rule.Type = "namespace"
		case "cidr":
			for _, iface := range g.Interface {
				if iface == "dns" {
					reject("FLOW_TARGET")
					return
				}
			}
			rule.Type = "subnet"
			if strings.Contains(v.Value, ":") {
				rule.Type = "subnet6"
			}
		}
		if code := groupConflict(g, rule); code != "" && !(code == "FLOW_PARTIAL" && v.Confirmed) {
			reject(code)
			return
		}
		if !h.Guard(v.FlowID, "firc", v.Kind, v.Value) || !h.Active(ctx) {
			reject("FLOW_CHANGED")
			return
		}
		writeErr := h.Store.AddGroupRule(ctx, g.ID, rule)
		after, e := h.Store.GroupsWithRules(ctx)
		if e == nil && writeErr == nil && h.Active(ctx) {
			for _, a := range after {
				if a.ID != g.ID || len(a.Rules) != len(g.Rules)+1 {
					continue
				}
				for i, x := range a.Rules {
					if x.Rule != rule.Rule || x.Type != rule.Type || x.Proto != "" || x.Ports != "" || x.Enable != nil && !*x.Enable {
						continue
					}
					a.Rules = append(a.Rules[:i:i], a.Rules[i+1:]...)
					if flowGroup(a).Revision == v.Revision {
						response.Success(w, true)
						return
					}
					break
				}
			}
		}
		reject("FLOW_UNCERTAIN")
		return
	}
	reject("FLOW_CHANGED")
}
