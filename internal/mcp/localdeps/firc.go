package localdeps

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	mcpsrv "github.com/hoaxisr/awg-manager/internal/mcp"
)

const maxFIRCGroups = 32

func (l *Local) FIRCStatus(ctx context.Context, offset int) (mcpsrv.FIRCStatus, error) {
	r := l.c.FIRC
	if r == nil {
		return mcpsrv.FIRCStatus{}, errUnavailable("AWGM Route")
	}

	out := mcpsrv.FIRCStatus{
		Runtime:      "unknown",
		GroupsSource: "unknown",
		Groups:       []mcpsrv.FIRCGroupStatus{},
	}
	if l.c.RoutingEngine != nil {
		if engine, known := l.c.RoutingEngine(); known {
			selected := strings.EqualFold(strings.TrimSpace(engine), "firc")
			out.Selected = &selected
		}
	}
	if out.Selected == nil || !*out.Selected {
		return out, nil
	}

	readCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
	groups, err := r.Groups(readCtx)
	cancel()
	if err := ctx.Err(); err != nil {
		return mcpsrv.FIRCStatus{}, err
	}
	// Пакет не в ready, демон не отвечает или ответ без списка — состав
	// групп неизвестен.
	if err != nil || groups == nil {
		return out, nil
	}
	out.Runtime = "responding"
	out.GroupsSource = "runtime"

	total := len(groups)
	out.GroupsTotal = &total
	start := min(offset, total)
	end := min(start+maxFIRCGroups, total)
	out.GroupsComplete = start == 0 && end == total
	for _, g := range groups[start:end] {
		out.Groups = append(out.Groups, fircGroupStatus(g))
	}
	return out, nil
}

func fircGroupStatus(g fircpkg.GroupBrief) mcpsrv.FIRCGroupStatus {
	row := mcpsrv.FIRCGroupStatus{
		ID: sanitizeLabel(g.ID), Name: sanitizeLabel(g.Name), Enabled: g.Enable,
		ConfiguredOutbounds: make([]string, 0, len(g.Interface)),
	}
	for _, iface := range g.Interface {
		row.ConfiguredOutbounds = append(row.ConfiguredOutbounds, sanitizeLabel(iface))
	}
	// fircd supplies a reason for every non-live group. Older or partial
	// responses lacking both indicators leave liveness unknown.
	if !g.Live && g.LiveReason == "" {
		return row
	}
	row.Live = &g.Live
	// fircd can echo interface[0] as active on a non-live group. The dns,
	// block and blackhole targets are actions and have no egress interface.
	if g.Enable && g.Live && g.Active != "block" && g.Active != "blackhole" && g.Active != "dns" {
		row.ActiveOutbound = sanitizeLabel(g.Active)
	}
	return row
}

// Caps of what one AWGM Route read passes on. The daemon bounds none of
// these itself.
const (
	maxFIRCRuleRunes   = 256
	maxFIRCDevices     = 100
	maxFIRCDNSServers  = 4
	maxFIRCActiveNodes = 8
	maxFIRCReals       = 4
	// maxFIRCEventPages bounds a journal read: 16 pages are 16384
	// records, far above what the daemon's ring is expected to hold. A
	// journal longer than that is reported through ReachedNewest rather
	// than read without end on a router.
	maxFIRCEventPages = 16
)

// fircReader is the gate of every AWGM Route read below. Selection comes
// first: while another engine runs, an answer assembled from the daemon
// would describe routing that carries no traffic.
func (l *Local) fircReader() (FIRCRuntime, error) {
	r := l.c.FIRC
	if r == nil || l.c.RoutingEngine == nil {
		return nil, errUnavailable("AWGM Route")
	}
	engine, known := l.c.RoutingEngine()
	if !known {
		return nil, fmt.Errorf("the selected routing engine is not known yet; try again in a moment")
	}
	if !strings.EqualFold(strings.TrimSpace(engine), "firc") {
		return nil, mcpsrv.ErrFIRCNotSelected
	}
	return r, nil
}

// FIRCSelected reads the cached setting; the daemon is not asked.
func (l *Local) FIRCSelected(context.Context) (selected, known bool) {
	if l.c.RoutingEngine == nil {
		return false, false
	}
	engine, known := l.c.RoutingEngine()
	return known && strings.EqualFold(strings.TrimSpace(engine), "firc"), known
}

// fircFailure turns a failed daemon read into what crosses the boundary.
// The daemon's error can quote a path or a response body, so only the
// caller's own cancellation is passed on as it is, and an answer too
// large to read is told apart from a daemon that is down.
func fircFailure(ctx context.Context, err error) error {
	if cerr := ctx.Err(); cerr != nil {
		return cerr
	}
	if errors.Is(err, fircpkg.ErrResponseTooLarge) {
		return mcpsrv.ErrFIRCTooLarge
	}
	return mcpsrv.ErrFIRCNoAnswer
}

func (l *Local) FIRCGroup(ctx context.Context, id, contains string, offset int) (mcpsrv.FIRCGroupDetail, error) {
	r, err := l.fircReader()
	if err != nil {
		return mcpsrv.FIRCGroupDetail{}, err
	}
	groups, err := r.GroupsWithRules(ctx)
	if err != nil || groups == nil {
		return mcpsrv.FIRCGroupDetail{}, fircFailure(ctx, err)
	}
	for i := range groups {
		if groups[i].ID == id {
			return fircGroupDetail(&groups[i], contains, offset), nil
		}
	}
	return mcpsrv.FIRCGroupDetail{}, fmt.Errorf("no AWGM Route group has id %q; get_firc_status lists them", id)
}

func fircGroupDetail(g *fircpkg.GroupDetail, contains string, offset int) mcpsrv.FIRCGroupDetail {
	out := mcpsrv.FIRCGroupDetail{
		ID: sanitizeLabel(g.ID), Name: sanitizeLabel(g.Name), Enabled: g.Enabled(),
		ConfiguredOutbounds: make([]string, 0, len(g.Interface)),
		AllowDevices:        fircDevices(g.Devices.Allow),
		AllowDevicesTotal:   len(g.Devices.Allow),
		DenyDevices:         fircDevices(g.Devices.Deny),
		DenyDevicesTotal:    len(g.Devices.Deny),
		ResolveViaTunnel:    g.ResolvesViaTunnel(),
		DNSServers:          fircDNSServers(g.Resolve.Server),
		Lists:               make([]mcpsrv.FIRCRuleList, 0, len(g.Lists)),
	}
	for _, iface := range g.Interface {
		out.ConfiguredOutbounds = append(out.ConfiguredOutbounds, sanitizeLabel(iface))
	}
	rules := make([]mcpsrv.FIRCRule, 0, len(g.Rules))
	for _, r := range g.Rules {
		rules = append(rules, mcpsrv.FIRCRule{
			ID: sanitizeLabel(r.ID), Type: token(r.Type),
			// A rule is the user's text. It is cleaned here and cut only
			// after the filter ran: a search must see the whole pattern
			// and the whole comment, not the part that fits the output.
			Rule:    sanitizeText(r.Rule, maxSettingRunes),
			Enabled: r.Enable == nil || *r.Enable,
			// A port list cut short would read as "these ports only".
			Proto: token(r.Proto), Ports: sanitizeText(r.Ports, maxSettingRunes), Comment: sanitizeText(r.Comment, maxSettingRunes),
		})
	}
	out.RulesTotal = len(rules)
	out.Rules, out.RulesMatched, out.RulesTruncated = mcpsrv.PageFIRCRules(rules, contains, offset)
	for i := range out.Rules {
		out.Rules[i].Rule = sanitizeText(out.Rules[i].Rule, maxFIRCRuleRunes)
		out.Rules[i].Comment = sanitizeText(out.Rules[i].Comment, maxFIRCRuleRunes)
	}
	for _, list := range g.Lists {
		row := mcpsrv.FIRCRuleList{
			// The address of a list can carry a token in its path or query.
			ID: sanitizeLabel(list.ID), Host: hostOf(list.URL), RulesTotal: max(list.RulesTotal, 0), SyncState: token(list.Sync.State),
			LastUpdate: fircTime(list.LastUpdate),
		}
		out.ListRulesTotal += row.RulesTotal
		out.Lists = append(out.Lists, row)
	}
	return out
}

func fircDevices(in []string) []string {
	out := make([]string, 0, min(len(in), maxFIRCDevices))
	for _, d := range in {
		if len(out) == maxFIRCDevices {
			break
		}
		out = append(out, sanitizeLabel(d))
	}
	return out
}

// fircDNSServers names a group's resolvers. The daemon keeps one to four
// of them in one comma-separated field, plain addresses and
// https://…/dns-query mixed (firc-ui resolve-choice.ts): an address
// passes as it is, a DoH address by its host only.
func fircDNSServers(s string) []string {
	out := []string{}
	for _, entry := range strings.Split(s, ",") {
		if len(out) == maxFIRCDNSServers {
			break
		}
		entry = strings.TrimSpace(entry)
		host := hostOf(entry)
		if host == "" {
			host = hostShaped(entry)
		}
		if host != "" {
			out = append(out, host)
		}
	}
	return out
}

// fircTime renders the daemon's unix seconds; zero and negative mean
// "never" and are left out.
func fircTime(unix int64) string {
	if unix <= 0 {
		return ""
	}
	return time.Unix(unix, 0).UTC().Format(time.RFC3339)
}

func (l *Local) FIRCTunnels(ctx context.Context, offset int) (mcpsrv.FIRCTunnels, error) {
	r, err := l.fircReader()
	if err != nil {
		return mcpsrv.FIRCTunnels{}, err
	}
	tunnels, err := r.Tunnels(ctx)
	if err != nil || tunnels == nil {
		return mcpsrv.FIRCTunnels{}, fircFailure(ctx, err)
	}
	// State is a second read and can fail on its own. The configuration
	// is still worth returning; each tunnel then says its state is
	// unknown instead of looking stopped.
	states, err := r.TunnelsState(ctx)
	if err != nil {
		if cerr := ctx.Err(); cerr != nil {
			return mcpsrv.FIRCTunnels{}, cerr
		}
		states = nil
	}
	// Joined by id, then by device, as the panel's own target list does
	// (server.listFircEgressTunnels): the daemon's state record can come
	// without the id or with another one, and the device still names it.
	byID := make(map[string]*fircpkg.TunnelState, len(states))
	byDevice := make(map[string]*fircpkg.TunnelState, len(states))
	for i := range states {
		if id := strings.TrimSpace(states[i].ID); id != "" {
			byID[id] = &states[i]
		}
		if dev := strings.TrimSpace(states[i].Device); dev != "" {
			byDevice[dev] = &states[i]
		}
	}
	stateOf := func(t fircpkg.Tunnel) *fircpkg.TunnelState {
		if st := byID[strings.TrimSpace(t.ID)]; st != nil {
			return st
		}
		return byDevice[strings.TrimSpace(t.Device)]
	}
	out := mcpsrv.FIRCTunnels{Total: len(tunnels), Tunnels: []mcpsrv.FIRCTunnel{}}
	start := min(offset, len(tunnels))
	end := min(start+mcpsrv.MaxFIRCTunnelsInOutput, len(tunnels))
	out.Truncated = end < len(tunnels)
	for _, t := range tunnels[start:end] {
		out.Tunnels = append(out.Tunnels, fircTunnel(t, stateOf(t)))
	}
	return out, nil
}

func fircTunnel(t fircpkg.Tunnel, st *fircpkg.TunnelState) mcpsrv.FIRCTunnel {
	row := mcpsrv.FIRCTunnel{ID: sanitizeLabel(t.ID), Device: sanitizeLabel(t.Device), Description: sanitizeLabel(t.Description), Enabled: t.Enable}
	// Sources come from configuration, so they are known with or without
	// runtime state: a subscription-fed tunnel whose state is missing must
	// not look like a tunnel with no servers.
	for _, src := range t.Sources {
		switch src.Kind {
		case "link":
			row.LinkSources++
		case "subscription":
			row.SubscriptionSources++
		}
	}
	if st == nil {
		return row
	}
	row.StateKnown = true
	row.Status = token(st.Status)
	uplink := st.UplinkOk
	row.UplinkOK = &uplink
	for _, g := range st.Groups {
		row.Groups = append(row.Groups, sanitizeLabel(g))
	}
	row.NodesTotal = len(st.Nodes)
	for _, n := range st.Nodes {
		if n.State != "active" {
			continue
		}
		row.NodesActive++
		if len(row.ActiveNodes) < maxFIRCActiveNodes {
			// A server name is written by a provider.
			row.ActiveNodes = append(row.ActiveNodes, sanitizeLabel(n.Name))
		}
	}
	for _, sub := range st.Subscriptions {
		row.Subscriptions = append(row.Subscriptions, mcpsrv.FIRCTunnelSubscription{
			Name: sanitizeLabel(sub.Name), Nodes: max(sub.Nodes, 0), LastOK: fircTime(sub.LastOk),
			// The error text quotes the subscription address: a flag crosses, the text does not.
			LastFetchFailed: sub.Error != "",
		})
	}
	row.RxBps, row.TxBps = st.RxBps, st.TxBps
	return row
}

func (l *Local) FIRCEvents(ctx context.Context, q mcpsrv.FIRCEventsQuery) (mcpsrv.FIRCEvents, error) {
	r, err := l.fircReader()
	if err != nil {
		return mcpsrv.FIRCEvents{}, err
	}
	// The daemon serves its ring oldest first, a page at a time, and has
	// no way to ask for the tail. So the whole ring is walked and only
	// the newest q.Limit matches are kept.
	tail := mcpsrv.NewFIRCEventTail(q.Limit)
	out := mcpsrv.FIRCEvents{}
	var since int64
	boot := ""
	for page := 0; page < maxFIRCEventPages; page++ {
		res, err := r.Events(ctx, since)
		if err != nil {
			if page == 0 {
				return mcpsrv.FIRCEvents{}, fircFailure(ctx, err)
			}
			if cerr := ctx.Err(); cerr != nil {
				return mcpsrv.FIRCEvents{}, cerr
			}
			break // what was read stands; ReachedNewest stays false
		}
		if page == 0 {
			boot, out.Dropped = res.Boot, max(res.Dropped, 0)
		} else if res.Boot != boot {
			// The daemon restarted mid-read: its cursor is void and the
			// pages already read belong to the previous run.
			break
		}
		for i := range res.Events {
			e, ok := fircEvent(&res.Events[i])
			if !ok {
				continue
			}
			out.Scanned++
			if mcpsrv.FIRCEventMatches(e, q) {
				tail.Add(e)
			}
		}
		if len(res.Events) < fircpkg.EventsPageSize {
			out.ReachedNewest = true
			break
		}
		if res.Next <= since {
			break // a full page that does not advance the cursor would loop
		}
		since = res.Next
	}
	out.Events, out.Matched = tail.Newest(), tail.Matched
	return out, nil
}

// fircEvent maps a dns or bypass record; a log line is skipped, its text
// is never read (fircpkg.Event). The domain and the device address come
// from whatever a LAN device chose to ask, so they pass only when
// host-shaped.
func fircEvent(e *fircpkg.Event) (mcpsrv.FIRCEvent, bool) {
	if e.Kind != "dns" && e.Kind != "bypass" {
		return mcpsrv.FIRCEvent{}, false
	}
	out := mcpsrv.FIRCEvent{
		At: fircTime(e.At), Kind: e.Kind, Client: hostShaped(e.Client), Name: hostShaped(e.Name),
	}
	if e.Group != nil {
		out.GroupID, out.GroupName = sanitizeLabel(e.Group.ID), sanitizeLabel(e.Group.Name)
	}
	if e.Kind == "dns" {
		out.Decision, out.Resolver = token(e.Decision), token(e.Resolver)
		out.QType, out.RCode = strings.ToUpper(token(e.QType)), strings.ToUpper(token(e.RCode))
		for _, real := range e.Reals {
			if len(out.Reals) == maxFIRCReals {
				break
			}
			if host := hostShaped(real); host != "" {
				out.Reals = append(out.Reals, host)
			}
		}
		return out, true
	}
	out.Dst, out.Proto, out.How = hostShaped(e.Dst), token(e.Proto), token(e.How)
	if e.Port > 0 && e.Port < 65536 {
		out.Port = e.Port
	}
	out.Repeats = max(e.Repeats, 0)
	return out, true
}
