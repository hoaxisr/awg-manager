package mcp

import (
	"context"
	"fmt"
	"net/netip"
	"regexp"
	"slices"
	"strings"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// AWGM Route (the firc daemon) reads. The status tool, get_firc_status,
// lives in tools_system.go; these go one level down: a group's rules,
// the tunnels, and the daemon's own record of what it decided.
//
// There are no writes. The daemon's code is not in this repository, and
// a write tool whose fake only agrees with our guess of its semantics is
// exactly what README.md warns against.

var fircGroupID = regexp.MustCompile(`^[0-9a-f]{8}$`)

// maxFIRCFilterLen bounds the contains filters: they are compared
// against every rule or journal record on the router.
const maxFIRCFilterLen = 253

type fircGroupIn struct {
	GroupID  string `json:"groupId" jsonschema:"group id from get_firc_status"`
	Contains string `json:"contains,omitempty" jsonschema:"return only rules whose pattern or comment contains this text, case-insensitive; a plain substring, so it finds the rule that names a domain but does not evaluate wildcards or regular expressions"`
	Offset   int    `json:"offset,omitempty" jsonschema:"index of the first matching rule returned"`
}

type fircTunnelsIn struct {
	Offset int `json:"offset,omitempty" jsonschema:"index of the first tunnel returned"`
}

type fircEventsIn struct {
	Kind     string `json:"kind,omitempty" jsonschema:"dns or bypass; both when omitted"`
	Contains string `json:"contains,omitempty" jsonschema:"return only records whose domain, device address, destination, real address or group name contains this text, case-insensitive"`
	Limit    int    `json:"limit,omitempty" jsonschema:"how many of the newest matching records to return, 50 by default, at most 200"`
}

type fircControlIn struct {
	Action string `json:"action" jsonschema:"start, stop or restart"`
}

func registerFIRCTools(s *mcp.Server, d Deps) {
	mcp.AddTool(s, &mcp.Tool{
		Name: "control_firc",
		Description: "Start, stop or restart AWGM Route, as the buttons of its tab do. Reversible, but each one interrupts routing, so do it only when the user asked. " +
			"stop: the daemon stops and no longer starts with the router; every device then goes out directly, past all groups, and sing-box does NOT start by itself. " +
			"start: makes AWGM Route the routing engine and waits for the daemon; refused while sing-box runs (its tunnels count), because only one engine runs. " +
			"restart: restarts the daemon of a selected AWGM Route; connections through its groups drop for a few seconds. " +
			"A start can take up to two minutes: pending true means it is still running, not that it worked.",
		Annotations: safeWrite("Control AWGM Route", false),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in fircControlIn) (*mcp.CallToolResult, FIRCControlResult, error) {
		switch in.Action {
		case FIRCActionStart, FIRCActionStop, FIRCActionRestart:
		default:
			return nil, FIRCControlResult{}, fmt.Errorf("action %q is not one of start|stop|restart", in.Action)
		}
		out, err := d.FIRCControl(ctx, in.Action)
		if err != nil {
			return nil, FIRCControlResult{}, err
		}
		out.Action = in.Action
		// The zero value of the two flags reads as "off and down". When
		// they were not read, say so in a text block the model cannot miss.
		switch {
		case out.Pending:
			return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{
				Text: fmt.Sprintf("Action %q on AWGM Route was started and is STILL RUNNING on the router. It is not known to have worked: call get_firc_status in a minute before telling the user anything.", in.Action),
			}}}, out, nil
		case out.StateUnknown != "":
			return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{
				Text: fmt.Sprintf("Action %q on AWGM Route was done, but the state could not be read back: %s. The resulting state is UNKNOWN — call get_firc_status.", in.Action, out.StateUnknown),
			}}}, out, nil
		}
		return nil, out, nil
	})

	mcp.AddTool(s, &mcp.Tool{
		Name: "get_firc_group",
		Description: "One AWGM Route group: outbound order, device filter, DNS handling, and its own rules, up to 100 per call (page with offset, narrow with contains). outbounds says which tunnel each interface is; rulesSource says whether rules come from the group, from lists, or both. " +
			"Rules that come from the group's subscribed lists are counted in listRulesTotal and not returned: when it is above zero, a name missing from rules may still be routed by this group, and get_firc_events shows what the daemon actually decided. " +
			"The rule types are the daemon's own and are not evaluated here. Fails when AWGM Route is not the selected engine.",
		Annotations: readOnly("AWGM Route group"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in fircGroupIn) (*mcp.CallToolResult, FIRCGroupDetail, error) {
		id := strings.TrimSpace(in.GroupID)
		if !fircGroupID.MatchString(id) {
			return nil, FIRCGroupDetail{}, fmt.Errorf("groupId %q is not an AWGM Route group id (8 hex digits, from get_firc_status)", in.GroupID)
		}
		if in.Offset < 0 {
			return nil, FIRCGroupDetail{}, fmt.Errorf("offset must not be negative")
		}
		contains, err := fircFilter(in.Contains)
		if err != nil {
			return nil, FIRCGroupDetail{}, err
		}
		out, err := d.FIRCGroup(ctx, id, contains, in.Offset)
		if err != nil {
			return nil, FIRCGroupDetail{}, err
		}
		out.ConfiguredOutbounds = orEmpty(out.ConfiguredOutbounds)
		out.AllowDevices = orEmpty(out.AllowDevices)
		out.DenyDevices = orEmpty(out.DenyDevices)
		out.DNSServers = orEmpty(out.DNSServers)
		out.Rules = orEmpty(out.Rules)
		out.Lists = orEmpty(out.Lists)
		return nil, out, nil
	})

	mcp.AddTool(s, &mcp.Tool{
		Name: "list_firc_tunnels",
		Description: "AWGM Route tunnels, up to 32 per call (page with offset): interface name, whether enabled, the daemon's status, which groups use each, the servers carrying traffic now and the subscriptions feeding it. " +
			"These are AWGM Route's own tunnels (VLESS, Hysteria2, TrustTunnel), separate from list_tunnels (AWG/WireGuard) and list_singbox_tunnels. An empty list is normal: groups usually go out through AWG tunnels, and the outbounds of get_firc_status say which. stateKnown false means the daemon reported nothing for that tunnel, not that it is down. " +
			"Server links and subscription addresses are never returned. Fails when AWGM Route is not the selected engine.",
		Annotations: readOnly("AWGM Route tunnels"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in fircTunnelsIn) (*mcp.CallToolResult, FIRCTunnels, error) {
		if in.Offset < 0 {
			return nil, FIRCTunnels{}, fmt.Errorf("offset must not be negative")
		}
		out, err := d.FIRCTunnels(ctx, in.Offset)
		if err != nil {
			return nil, FIRCTunnels{}, err
		}
		out.Tunnels = orEmpty(out.Tunnels)
		return nil, out, nil
	})

	mcp.AddTool(s, &mcp.Tool{
		Name: "get_firc_events",
		Description: "What AWGM Route actually decided, from the daemon's journal, newest first: for each DNS question which group took the name (decision issued) or why none did, and connections that went past a group straight to the real address (kind bypass). " +
			"This is the evidence for \"why does this site not go through the tunnel\": filter with contains=<domain> or a device address. " +
			"The journal is a short ring: no record means the name was not asked recently, not that it is not routed — have the device open the site and ask again. Check reachedNewest before relying on the answer. " +
			"Fails when AWGM Route is not the selected engine.",
		Annotations: readOnly("AWGM Route decisions"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in fircEventsIn) (*mcp.CallToolResult, FIRCEvents, error) {
		kind := strings.ToLower(strings.TrimSpace(in.Kind))
		if kind != "" && kind != "dns" && kind != "bypass" {
			return nil, FIRCEvents{}, fmt.Errorf("kind %q is not one of dns|bypass", in.Kind)
		}
		if in.Limit < 0 || in.Limit > MaxFIRCEventsInOutput {
			return nil, FIRCEvents{}, fmt.Errorf("limit must be between 1 and %d", MaxFIRCEventsInOutput)
		}
		limit := in.Limit
		if limit == 0 {
			limit = DefaultFIRCEvents
		}
		contains, err := fircFilter(in.Contains)
		if err != nil {
			return nil, FIRCEvents{}, err
		}
		out, err := d.FIRCEvents(ctx, FIRCEventsQuery{Kind: kind, Contains: contains, Limit: limit})
		if err != nil {
			return nil, FIRCEvents{}, err
		}
		out.Events = orEmpty(out.Events)
		return nil, out, nil
	})
}

// fircFilter normalises a contains filter: trimmed, lower-cased, bounded.
func fircFilter(s string) (string, error) {
	s = strings.ToLower(strings.TrimSpace(s))
	if len(s) > maxFIRCFilterLen {
		return "", fmt.Errorf("contains is longer than %d characters", maxFIRCFilterLen)
	}
	return s, nil
}

// ErrFIRCNotSelected is what the AWGM Route reads answer while another
// engine is selected: there is nothing of AWGM Route's that carries
// traffic then, and an empty list would read as "no groups".
var ErrFIRCNotSelected = fmt.Errorf("AWGM Route is not the selected routing engine (get_firc_status); the sing-box tools describe the routing instead")

// ErrFIRCTooLarge is a daemon that answered with more than the router
// reads into memory. It is not ErrFIRCNoAnswer: the daemon is healthy.
var ErrFIRCTooLarge = fmt.Errorf("the AWGM Route daemon's answer is too large to read here; the web interface shows it")

// ErrFIRCNoAnswer is a daemon that did not answer, in one fixed sentence:
// the cause stays in the router's journal.
var ErrFIRCNoAnswer = fmt.Errorf("the AWGM Route daemon did not answer; its state is unknown. get_firc_status and get_logs may say why")

// PageFIRCRules filters a group's rules by a lower-cased substring of
// the pattern or the comment and cuts one page. The adapter and the fake
// share it so that they cannot disagree on what a filter matches.
func PageFIRCRules(rules []FIRCRule, contains string, offset int) (page []FIRCRule, matched int, truncated bool) {
	page = []FIRCRule{}
	for _, r := range rules {
		if contains != "" && !strings.Contains(strings.ToLower(r.Rule), contains) && !strings.Contains(strings.ToLower(r.Comment), contains) {
			continue
		}
		if matched >= offset && len(page) < MaxFIRCRulesInOutput {
			page = append(page, r)
		}
		matched++
	}
	return page, matched, offset+len(page) < matched
}

// FIRCEventMatches reports whether a journal record passes q. Contains
// is compared, lower-cased, against the name, the device, the
// destination, the group's name and the real addresses behind a DNS
// answer — explain_route sends the model here with an IP target too.
func FIRCEventMatches(e FIRCEvent, q FIRCEventsQuery) bool {
	if q.Kind != "" && e.Kind != q.Kind {
		return false
	}
	if q.Target != "" {
		return fircEventAbout(e, q.Target)
	}
	if q.Contains == "" {
		return true
	}
	for _, field := range []string{e.Name, e.Client, e.Dst, e.GroupName} {
		if strings.Contains(strings.ToLower(field), q.Contains) {
			return true
		}
	}
	for _, real := range e.Reals {
		if strings.Contains(strings.ToLower(real), q.Contains) {
			return true
		}
	}
	return false
}

// fircEventAbout reports whether a record is about target itself. A
// substring will not do here: "x.com" is inside "netflix.com", and an
// address is inside every longer one that starts the same.
func fircEventAbout(e FIRCEvent, target string) bool {
	if addr, err := netip.ParseAddr(target); err == nil {
		same := func(s string) bool {
			got, err := netip.ParseAddr(strings.TrimSpace(s))
			return err == nil && got.Unmap() == addr.Unmap()
		}
		return same(e.Dst) || slices.ContainsFunc(e.Reals, same)
	}
	name := strings.TrimSuffix(strings.ToLower(e.Name), ".")
	return name == target || strings.HasSuffix(name, "."+target)
}

// FIRCEventTail keeps the newest limit records of a journal read oldest
// first, without holding the whole journal: Add every matching record in
// order, then Newest returns them newest first.
type FIRCEventTail struct {
	limit   int
	ring    []FIRCEvent
	next    int
	Matched int
}

// NewFIRCEventTail keeps at least one record: a limit below 1 is a
// caller's zero value, not a request for nothing.
func NewFIRCEventTail(limit int) *FIRCEventTail {
	limit = max(limit, 1)
	return &FIRCEventTail{limit: limit, ring: make([]FIRCEvent, 0, limit)}
}

func (t *FIRCEventTail) Add(e FIRCEvent) {
	t.Matched++
	if len(t.ring) < t.limit {
		t.ring = append(t.ring, e)
		return
	}
	t.ring[t.next] = e
	t.next = (t.next + 1) % t.limit
}

func (t *FIRCEventTail) Newest() []FIRCEvent {
	out := make([]FIRCEvent, 0, len(t.ring))
	for i := len(t.ring) - 1; i >= 0; i-- {
		out = append(out, t.ring[(t.next+i)%len(t.ring)])
	}
	return out
}
