package mcp

import (
	"context"
	"fmt"
	"net"
	"strings"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// maxTargetLen is the longest DNS name (RFC 1035), the upper bound on
// what explain_route hands to the resolver.
const maxTargetLen = 253

type explainIn struct {
	Target   string `json:"target" jsonschema:"a domain (e.g. \"www.youtube.com\") or a literal IPv4 address to explain"`
	ClientIP string `json:"clientIp,omitempty" jsonschema:"optional LAN device IPv4: include the device's own route in the answer"`
}

type explainOut struct {
	Target      string   `json:"target"`
	IsIP        bool     `json:"isIp" jsonschema:"true when the target was given as a literal address"`
	ResolvedIPs []string `json:"resolvedIps" jsonschema:"IPv4 addresses the target resolves to right now; the router may resolve it differently later"`
	// ResolveError is set when the lookup failed; the address-based
	// verdicts below are then made without the addresses.
	ResolveError string       `json:"resolveError,omitempty"`
	ClientRoute  *ClientRoute `json:"clientRoute,omitempty" jsonschema:"the device's own route, when clientIp was given"`
	// DefaultRouteCandidates replaced a single "default route tunnel": the
	// flag marks every tunnel registered as an internet connection, and
	// naming one of several as THE default was a guess (the last listed).
	DefaultRouteCandidates []explainTunnelRef `json:"defaultRouteCandidates,omitempty" jsonschema:"tunnels registered as internet connections the router may choose for traffic no rule matches. Which one it uses, or the WAN, is the router's own ranking and is NOT known here"`
	Note                   string             `json:"note" jsonschema:"how the matches above relate to each other in plain words"`
	// Singbox is the sing-box router's side: its rules decide for traffic
	// the router hands to sing-box.
	Singbox      *SingboxRouteExplanation `json:"singbox,omitempty" jsonschema:"how the sing-box router's rules treat the target; absent when there is no sing-box router"`
	SingboxError string                   `json:"singboxError,omitempty" jsonschema:"why the sing-box rules could not be judged"`
	// AWGMRoute is set when AWGM Route is the selected engine. Its groups
	// are not judged here, and saying nothing would read as "no AWGM
	// Route rule covers this".
	AWGMRoute *explainAWGMRoute `json:"awgmRoute,omitempty" jsonschema:"present when AWGM Route is the selected routing engine: its groups decide the routing and this tool did NOT evaluate them"`
}

type explainTunnelRef struct {
	TunnelID string `json:"tunnelId"`
	Name     string `json:"name"`
}

type explainAWGMRoute struct {
	Evaluated bool   `json:"evaluated" jsonschema:"always false: AWGM Route rules are not evaluated by explain_route; decisions is what its daemon was SEEN to decide"`
	Note      string `json:"note"`
	// Decisions come from the daemon's journal: observations, not a
	// judgement of the rules. They are what get_firc_events would return
	// for the target, here so that one call answers the question.
	Decisions       []FIRCEvent `json:"decisions" jsonschema:"the daemon's newest journal records mentioning the target (as a substring of a name, or among the addresses), newest first, at most 5. issued with a group means that group routed the name; no-match means no group took it. A record for a longer name that merely contains the target is not about the target"`
	DecisionsFound  int         `json:"decisionsFound" jsonschema:"journal records mentioning the target, before the cap of 5"`
	JournalComplete bool        `json:"journalComplete" jsonschema:"false when the journal could not be read or not to its end: an empty decisions is then not evidence of anything"`
	JournalError    string      `json:"journalError,omitempty" jsonschema:"why the journal could not be read"`
}

// explainAWGMDecisions is how many journal records explain_route carries.
// The newest few show the current treatment; the journal itself is
// get_firc_events.
const explainAWGMDecisions = 5

const explainAWGMRoutePrefix = "AWGM Route is the selected routing engine and its rules were NOT evaluated, so this is not a verdict on how the target is routed: "

const explainAWGMOutside = ". Outside its groups: "

// explainAWGMRouteNote words what the journal read brought back. An
// empty journal is the easy one to misread: nobody asking for a name
// says nothing about how it would be routed.
func explainAWGMRouteNote(a *explainAWGMRoute) string {
	const rules = " get_firc_group shows a group's rules and get_firc_events the whole journal."
	switch {
	case a.JournalError != "":
		return "AWGM Route is the selected routing engine and decides the routing, but its journal could not be read (journalError), so nothing here says how it treats the target." + rules
	case a.DecisionsFound > 0:
		return "AWGM Route is the selected routing engine. decisions is what its daemon last decided for the target — for a domain, the name itself and the names under it; for an address, connections to it and DNS answers that resolved to it. Read each record's decision and group." + rules
	case !a.JournalComplete:
		return "AWGM Route is the selected routing engine. No journal record read mentions the target, but the journal was not read to its end, so that is not evidence." + rules
	default:
		return "AWGM Route is the selected routing engine. Its journal has no record mentioning the target: no device asked for it while the journal lasted. That does NOT mean the target is unrouted — a group may still cover it." + rules
	}
}

// normalizeDomain lowercases and strips the root dot so "WWW.Example.COM."
// and "www.example.com" compare equal.
func normalizeDomain(s string) string {
	return strings.TrimSuffix(strings.ToLower(strings.TrimSpace(s)), ".")
}

// explainNote states in words how the parts of the answer relate. It
// names no single winner: the device rule captures everything that device
// sends, the default connection is the router's own ranking, and which
// rule decides is up to the router's priorities, not this tool.
func explainNote(out *explainOut, awgmRoute bool) string {
	var parts []string
	if out.ClientRoute != nil && out.ClientRoute.Enabled {
		parts = append(parts, fmt.Sprintf("the device %s has its own route through tunnel %s, which covers everything it sends, whatever the destination", out.ClientRoute.ClientIP, out.ClientRoute.TunnelID))
	}
	parts = append(parts, "traffic no rule takes goes out the router's default connection — the WAN or one of defaultRouteCandidates, by the router's own ranking, which this tool does not know")
	// Wherever sing-box does the routing its rules are judged separately,
	// under singbox. Saying so on every answer beats confidently naming a
	// tunnel that sing-box then overrides; without that section the rules
	// were not read at all.
	switch {
	case awgmRoute:
		// sing-box does not run beside AWGM Route: its rules were not
		// judged and there is nothing to say about them.
	case out.Singbox != nil:
		parts = append(parts, "the sing-box router's own verdict is under singbox; which of the two carries a flow depends on how the router hands traffic to sing-box (get_singbox_router_status)")
	case out.SingboxError != "":
		parts = append(parts, "the sing-box router's rules could not be judged (singboxError) — check list_singbox_rules")
	}
	return strings.Join(parts, "; ")
}

func registerExplainTools(s *mcp.Server, d Deps) {
	mcp.AddTool(s, &mcp.Tool{
		Name: "explain_route",
		Description: "Explain which routing rules cover a domain or IP: the device's own route when clientIp is given, and the default route it falls back to. " +
			"When AWGM Route is the selected engine the answer has awgmRoute: its rules are NOT evaluated, but awgmRoute.decisions carries what its daemon was last seen to decide for the target, from its journal, and the sing-box part is left out because sing-box does not run then. " +
			"Reports the candidates and how they relate; it does not simulate the router's rule priorities. " +
			"The singbox part judges the sing-box router's rules in order: the first route or reject rule that certainly matches, and the earlier ones that may (a port, a sniffed protocol or a downloaded rule set cannot be checked here). " +
			"sniff, resolve, DNS hijack and route-options rules do not decide the route themselves; sniff and resolve change what sing-box knows of the destination for the rules below, as singbox.notes says.",
		Annotations: readOnly("Explain route"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in explainIn) (*mcp.CallToolResult, explainOut, error) {
		target := normalizeDomain(in.Target)
		if target == "" {
			return nil, explainOut{}, fmt.Errorf("target is required (a domain or an IPv4 address)")
		}
		// A DNS name is at most 253 octets; anything longer is not a name
		// the router's resolver should be asked about.
		if len(target) > maxTargetLen {
			return nil, explainOut{}, fmt.Errorf("target is longer than %d characters", maxTargetLen)
		}
		out := explainOut{Target: target, ResolvedIPs: []string{}}

		if ip := net.ParseIP(target); ip != nil && ip.To4() != nil {
			// A literal address: nothing to resolve, and no domain to
			// compare against rules.
			out.IsIP = true
			out.ResolvedIPs = []string{ip.To4().String()}
			target = ""
		} else {
			addrs, err := d.ResolveDomain(ctx, target)
			if err != nil {
				// Address-based verdicts are lost, name-based ones are not —
				// so report the failure and carry on rather than fail the call.
				out.ResolveError = err.Error()
			}
			for _, a := range addrs {
				if ip := net.ParseIP(a); ip != nil && ip.To4() != nil {
					out.ResolvedIPs = append(out.ResolvedIPs, ip.To4().String())
				}
			}
		}

		if in.ClientIP != "" {
			ip := net.ParseIP(strings.TrimSpace(in.ClientIP))
			if ip == nil || ip.To4() == nil {
				return nil, explainOut{}, fmt.Errorf("clientIp %q is not a valid IPv4 address", in.ClientIP)
			}
			routes, err := d.ListClientRoutes(ctx)
			if err != nil {
				return nil, explainOut{}, err
			}
			want := ip.To4().String()
			for i := range routes {
				if routes[i].ClientIP == want {
					out.ClientRoute = &routes[i]
					break
				}
			}
		}

		tunnels, err := d.ListTunnels(ctx)
		if err != nil {
			return nil, explainOut{}, err
		}
		for _, t := range tunnels {
			if t.DefaultRoute {
				out.DefaultRouteCandidates = append(out.DefaultRouteCandidates, explainTunnelRef{TunnelID: t.ID, Name: t.Name})
			}
		}

		// The sing-box router's rules: judged for the same target, and
		// reported beside the rest rather than merged into it — whether it
		// carries a flow depends on how the router hands traffic
		// to sing-box (get_singbox_router_status).
		clientIP := ""
		if in.ClientIP != "" {
			clientIP = net.ParseIP(strings.TrimSpace(in.ClientIP)).To4().String()
		}
		// Unknown selection is treated as not selected: the AWGM Route part
		// is a claim about the engine, made only when known.
		selected, known := d.FIRCSelected(ctx)
		awgmRoute := known && selected
		// Only one engine runs. While it is AWGM Route, sing-box carries
		// nothing and a verdict of its rules would only mislead.
		if !awgmRoute {
			if sb, err := d.ExplainSingboxRoute(ctx, target, out.ResolvedIPs, clientIP); err == nil {
				out.Singbox = &sb
			} else if !strings.Contains(err.Error(), "not available") {
				out.SingboxError = err.Error()
			}
		}
		out.Note = explainNote(&out, awgmRoute)
		if awgmRoute {
			a := &explainAWGMRoute{Decisions: []FIRCEvent{}}
			// target is empty for a literal address (it has no domain
			// to compare with lists); the journal is asked about the
			// address itself, never about "everything".
			journalTarget := target
			if out.IsIP && len(out.ResolvedIPs) > 0 {
				journalTarget = out.ResolvedIPs[0]
			}
			events, err := d.FIRCEvents(ctx, FIRCEventsQuery{Target: journalTarget, Limit: explainAWGMDecisions})
			switch {
			case err == nil:
				a.Decisions, a.DecisionsFound, a.JournalComplete = events.Events, events.Matched, events.ReachedNewest
				if a.Decisions == nil {
					a.Decisions = []FIRCEvent{}
				}
			case ctx.Err() != nil:
				return nil, explainOut{}, ctx.Err()
			default:
				// The adapter's errors are fixed sentences (ErrFIRCNoAnswer
				// and the like), safe to pass on.
				a.JournalError = err.Error()
			}
			a.Note = explainAWGMRouteNote(a)
			out.AWGMRoute = a
			// note is what a skimming model reads first. Left as it was it
			// would say "goes out the default connection" right beside a
			// field saying the engine that decides was not consulted.
			out.Note = explainAWGMRoutePrefix + "see awgmRoute.decisions for what its daemon was seen to decide" + explainAWGMOutside + out.Note
		}
		return nil, out, nil
	})
}
