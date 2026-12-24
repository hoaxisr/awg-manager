package localdeps

import (
	"context"
	"errors"
	"fmt"
	"net/url"
	"path"
	"regexp"
	"slices"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/logging"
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
		Outbounds:    []mcpsrv.FIRCOutboundRef{},
		// The package is reported whatever engine is selected: "not
		// installed" and "migration stuck" are the answers when it is not.
		Package: l.fircPackage(ctx),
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
	var ifaces []string
	for _, g := range groups[start:end] {
		out.Groups = append(out.Groups, fircGroupStatus(g))
		ifaces = append(ifaces, g.Interface...)
	}
	out.Outbounds, out.OutboundsIncomplete = l.fircOutbounds(ctx, r, ifaces)
	return out, nil
}

// fircPackage reads the package state the web interface shows. nil when
// it is not wired or could not be read: the groups are still worth
// returning.
func (l *Local) fircPackage(ctx context.Context) *mcpsrv.FIRCPackage {
	if l.c.FIRCPackage == nil {
		return nil
	}
	st, err := l.c.FIRCPackage.Status(ctx)
	if err != nil {
		return nil
	}
	return fircPackageOf(st)
}

func fircPackageOf(st api.FircStatus) *mcpsrv.FIRCPackage {
	out := &mcpsrv.FIRCPackage{
		State: token(st.State), Version: sanitizeLabel(st.Version), MinVersion: sanitizeLabel(st.MinVersion),
		// Reason, the operation error and the migration error are the
		// panel's own sentences, but they can quote opkg or a script.
		Reason: sanitizeText(st.Reason, maxMessageRunes), DaemonRunning: st.Running, Conflict: st.Conflict,
		OperationError: sanitizeText(st.Op.Error, maxMessageRunes),
		LatestVersion:  sanitizeLabel(st.LatestVersion), UpdateAvailable: st.UpdateAvailable,
	}
	if st.Op.Busy {
		out.Operation = token(st.Op.Action)
	}
	if m := st.Migration; m != nil {
		mig := &mcpsrv.FIRCMigration{
			Phase: token(m.Phase), Finished: m.Phase == string(fircmigrate.PhaseDone), Running: m.Running,
			AwaitingStart: m.AwaitingStart, Attempts: m.Attempts, Error: sanitizeText(m.Error, maxMessageRunes),
			Lost: []mcpsrv.FIRCMigrationLoss{},
		}
		if r := m.Report; r != nil {
			mig.Lost, mig.Notes = fircMigrationLosses(r)
		}
		out.Migration = mig
	}
	return out
}

// fircMigrationLosses condenses the migration report: what is dropped by
// kind, with the first few names. The reasons and the full lists are in
// the AWGM Route tab.
func fircMigrationLosses(r *fircmigrate.Report) ([]mcpsrv.FIRCMigrationLoss, []string) {
	lost := []mcpsrv.FIRCMigrationLoss{}
	add := func(what string, names []string) {
		if len(names) == 0 {
			return
		}
		row := mcpsrv.FIRCMigrationLoss{What: what, Count: len(names), NamesTotal: len(names), Names: make([]string, 0, min(len(names), mcpsrv.MaxFIRCMigrationNames))}
		for _, n := range names[:min(len(names), mcpsrv.MaxFIRCMigrationNames)] {
			row.Names = append(row.Names, sanitizeLabel(n))
		}
		lost = append(lost, row)
	}
	dropped := func(in []fircmigrate.Dropped) []string {
		out := make([]string, 0, len(in))
		for _, d := range in {
			out = append(out, d.Name)
		}
		return out
	}
	add("tunnels on protocols firc does not have", dropped(r.DroppedTunnels))
	add("tunnel sources on protocols firc does not have", dropped(r.DroppedSources))
	add("groups", dropped(r.DroppedGroups))
	add("groups that used a dropped tunnel", dropped(r.GroupsUsingDroppedTunnels))
	add("lists", dropped(r.DroppedLists))
	add("uplinks", dropped(r.DroppedUplinks))
	add("proxy groups", r.LostProxyGroups)
	add("group availability checks", r.LostGroupChecks)
	add("node filters", r.LostFilters)
	add("node exclude filters", r.LostFilterExclude)
	add("servers not found", r.ServersNotFound)

	var notes []string
	if r.LostGlobal {
		notes = append(notes, "the Global group and the default target are not carried over")
	}
	if r.LostRouterTraffic {
		notes = append(notes, "routing of the router's own traffic is not carried over")
	}
	if r.VlessServerToDirect {
		notes = append(notes, "a VLESS server that went out through the router now goes out directly")
	}
	return lost, notes
}

// fircControlWait is how long control_firc waits for the action before
// answering "pending". A start waits for the daemon's socket for up to
// fircpkg.ControlTimeout, twice the deadline of an MCP call; the action
// must not be cut short by the call that asked for it — a start aborted
// halfway is rolled back.
var fircControlWait = 45 * time.Second

func (l *Local) FIRCControl(ctx context.Context, action string) (mcpsrv.FIRCControlResult, error) {
	p := l.c.FIRCPackage
	if p == nil {
		return mcpsrv.FIRCControlResult{}, errUnavailable("AWGM Route control")
	}
	// Same as api.FircPkgHandler.handleControl: the action outlives the
	// request that started it.
	runCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), fircpkg.ControlTimeout)
	done := make(chan error, 1)
	go func() {
		defer cancel()
		done <- p.Control(runCtx, action)
	}()
	wait := time.NewTimer(fircControlWait)
	defer wait.Stop()
	select {
	case err := <-done:
		if err != nil {
			werr := fircControlError(err)
			l.fircLog.Warn("firc-"+action, "", "AWGM Route "+action+" failed (MCP): "+werr.Error())
			return mcpsrv.FIRCControlResult{}, werr
		}
		l.fircLog.Info("firc-"+action, "", "AWGM Route "+action+" done (MCP)")
	case <-wait.C:
		l.fircLog.Info("firc-"+action, "", "AWGM Route "+action+" still running when the call ended (MCP)")
		return mcpsrv.FIRCControlResult{Pending: true}, nil
	case <-ctx.Done():
		l.fircLog.Info("firc-"+action, "", "AWGM Route "+action+" still running when the call ended (MCP)")
		return mcpsrv.FIRCControlResult{Pending: true}, nil
	}
	st, err := p.Status(ctx)
	if err != nil {
		return mcpsrv.FIRCControlResult{StateUnknown: "the package state could not be read"}, nil
	}
	return mcpsrv.FIRCControlResult{Selected: st.Selected, DaemonRunning: st.Running}, nil
}

// fircControlError words a failed start, stop or restart. The engine's
// refusals changed nothing and get a sentence each; anything else may
// have left AWGM Route half-switched, and the reader is told so.
func fircControlError(err error) error {
	var notReady fircpkg.ErrNotReady
	switch {
	case errors.Is(err, fircpkg.ErrSingboxActive):
		return errors.New("sing-box is running (its tunnels count too) and only one engine runs: stop sing-box first. Nothing was changed")
	case errors.Is(err, fircpkg.ErrBusy):
		return errors.New("another start or stop, a firc package operation or the migration is in progress: try again when it finishes. Nothing was changed")
	case errors.Is(err, fircpkg.ErrForeignDaemon):
		return errors.New("fircd is running but was not started from the firc package, so the panel cannot stop it. Nothing was changed")
	case errors.Is(err, fircpkg.ErrNoLegacyRuntime):
		return errors.New("the old runtime is gone and the migration to the firc package has not finished: AWGM Route starts after it (get_firc_status, package.migration). Nothing was changed")
	case errors.Is(err, fircpkg.ErrNotSelected):
		return errors.New("AWGM Route is not the selected engine, so there is nothing to restart: use start. Nothing was changed")
	case errors.As(err, &notReady):
		return fmt.Errorf("the firc package is %s, and this action needs it installed and supported (get_firc_status, package). Nothing was changed", token(string(notReady.Info.State)))
	}
	return fmt.Errorf("the action failed and may have left AWGM Route half-switched — read get_firc_status: %s", sanitizeText(err.Error(), maxMessageRunes))
}

// fircWriter is the gate of the AWGM Route writes: the reads' gate, then
// the two things the web interface's proxy to the daemon checks before
// it lets a mutation through.
func (l *Local) fircWriter() (FIRCRuntime, FIRCWrites, error) {
	r, err := l.fircReader()
	if err != nil {
		return nil, nil, err
	}
	if l.c.FIRCWrites == nil {
		return nil, nil, errUnavailable("changing AWGM Route rules")
	}
	if l.c.FIRCPackage != nil && l.c.FIRCPackage.MigrationUnfinished() {
		return nil, nil, errors.New("the migration to the firc package is still under way and AWGM Route is not changed meanwhile (get_firc_status, package.migration). Nothing was changed")
	}
	return r, l.c.FIRCWrites, nil
}

// fircGroupByID reads every group with its rules and picks one. The
// daemon has no read of a single group.
func fircGroupByID(ctx context.Context, r FIRCRuntime, id string) (*fircpkg.GroupDetail, error) {
	groups, err := r.GroupsWithRules(ctx)
	if err != nil || groups == nil {
		return nil, fircFailure(ctx, err)
	}
	for i := range groups {
		if groups[i].ID == id {
			return &groups[i], nil
		}
	}
	return nil, fmt.Errorf("no AWGM Route group has id %q; get_firc_status lists them", id)
}

// fircWriteError words a write the daemon did not carry out: it refused,
// with its reason (nothing changed), or could not be reached (unknown).
// The reason is the daemon's sentence and can quote the group, so any
// address in it loses its path and query.
func fircWriteError(ctx context.Context, err error, what string) error {
	// The call ended with the request already sent: the daemon may have
	// carried it out. The bare context error would not say so.
	if cerr := ctx.Err(); cerr != nil {
		return fmt.Errorf("the call ended before the AWGM Route daemon confirmed it could %s (%w); it is NOT known whether anything changed — read get_firc_group", what, cerr)
	}
	var status *fircpkg.StatusError
	if errors.As(err, &status) && status.Code >= 400 && status.Code < 500 {
		reason := sanitizeText(logging.RedactURLs(status.Reason), maxMessageRunes)
		if reason != "" {
			reason = ": " + reason
		}
		return fmt.Errorf("the AWGM Route daemon refused to %s (HTTP %d)%s. Nothing was changed", what, status.Code, reason)
	}
	return fmt.Errorf("the AWGM Route daemon did not confirm it could %s; it is NOT known whether anything changed — read get_firc_group", what)
}

// fircRuleStrategy is the pinned desync strategy of a rule, nil without one.
func fircRuleStrategy(s *fircpkg.RuleStrategy) *mcpsrv.FIRCRuleStrategy {
	if s == nil {
		return nil
	}
	return &mcpsrv.FIRCRuleStrategy{TCP: sanitizeLabel(s.TCP), QUIC: sanitizeLabel(s.QUIC)}
}

func fircRuleOf(r fircpkg.GroupRule) mcpsrv.FIRCRule {
	return mcpsrv.FIRCRule{
		ID: sanitizeLabel(r.ID), Type: token(r.Type), Rule: sanitizeText(r.Rule, maxFIRCRuleRunes),
		Enabled: r.Enable == nil || *r.Enable,
		Proto:   token(r.Proto), Ports: sanitizeText(r.Ports, maxSettingRunes), Comment: sanitizeText(r.Comment, maxFIRCRuleRunes),
		Answer: sanitizeText(r.Answer, maxFIRCRuleRunes), Strategy: fircRuleStrategy(r.Strategy),
	}
}

func (l *Local) FIRCAddRule(ctx context.Context, groupID string, rule mcpsrv.FIRCNewRule) (mcpsrv.FIRCRuleChange, error) {
	r, w, err := l.fircWriter()
	if err != nil {
		return mcpsrv.FIRCRuleChange{}, err
	}
	g, err := fircGroupByID(ctx, r, groupID)
	if err != nil {
		return mcpsrv.FIRCRuleChange{}, err
	}
	// The daemon takes only rules with an answer there, and add_firc_rule has none.
	if slices.Contains(g.Interface, "hosts") {
		return mcpsrv.FIRCRuleChange{}, errors.New("the group answers its names itself (outbound hosts): every rule of it needs its own answer, which add_firc_rule does not take. Add it in the web interface, or pick a group that routes. Nothing was changed")
	}
	before := make(map[string]bool, len(g.Rules))
	for _, have := range g.Rules {
		before[have.ID] = true
		if mcpsrv.SameFIRCRule(fircRuleOf(have), rule) {
			return mcpsrv.FIRCRuleChange{}, fmt.Errorf("the group already has this rule (id %s); nothing was added", sanitizeLabel(have.ID))
		}
	}
	err = w.AddGroupRule(ctx, groupID, fircpkg.NewRule{
		Type: rule.Type, Rule: rule.Rule, Enable: !rule.Disable, Proto: rule.Proto, Ports: rule.Ports, Comment: rule.Comment,
	})
	if err != nil {
		return mcpsrv.FIRCRuleChange{}, fircWriteError(ctx, err, "add the rule")
	}
	l.publish(events.ResourceFirc, "mcp-rule-added")
	l.fircLog.Info("firc-rule-add", groupID, "AWGM Route rule added to group, type "+rule.Type+" (MCP)")

	out := mcpsrv.FIRCRuleChange{
		GroupID: sanitizeLabel(g.ID), GroupName: sanitizeLabel(g.Name), RulesTotal: len(g.Rules) + 1,
		// What was sent, in case the read back fails: the id is then empty.
		Rule: mcpsrv.FIRCRule{Type: rule.Type, Rule: rule.Rule, Enabled: !rule.Disable, Proto: rule.Proto, Ports: rule.Ports, Comment: rule.Comment},
	}
	after, err := fircGroupByID(ctx, r, groupID)
	if err != nil {
		out.Unconfirmed = "the group could not be read back"
		return out, nil
	}
	out.RulesTotal = len(after.Rules)
	for _, have := range after.Rules {
		if got := fircRuleOf(have); !before[have.ID] && mcpsrv.SameFIRCRule(got, rule) {
			out.Rule = got
			return out, nil
		}
	}
	out.Unconfirmed = "the rule is not among the group's rules as read back"
	return out, nil
}

func (l *Local) FIRCRemoveRule(ctx context.Context, groupID, ruleID string) (mcpsrv.FIRCRuleChange, error) {
	r, w, err := l.fircWriter()
	if err != nil {
		return mcpsrv.FIRCRuleChange{}, err
	}
	g, err := fircGroupByID(ctx, r, groupID)
	if err != nil {
		return mcpsrv.FIRCRuleChange{}, err
	}
	var removed *fircpkg.GroupRule
	for i := range g.Rules {
		if g.Rules[i].ID == ruleID {
			removed = &g.Rules[i]
			break
		}
	}
	if removed == nil {
		return mcpsrv.FIRCRuleChange{}, fmt.Errorf("the group has no rule of its own with id %q; get_firc_group lists them, and rules of subscribed lists are not removed here. Nothing was changed", ruleID)
	}
	// Only what add_firc_rule can put back: the tool promises that undo.
	if !mcpsrv.FIRCRuleAddable(removed.Type) {
		return mcpsrv.FIRCRuleChange{}, fmt.Errorf("rule %q is a %s rule, which add_firc_rule could not put back; remove it in the web interface. Nothing was changed", ruleID, token(removed.Type))
	}
	if removed.Answer != "" || removed.Strategy != nil {
		return mcpsrv.FIRCRuleChange{}, fmt.Errorf("rule %q has an answer of its own or a pinned desync strategy, which add_firc_rule could not put back; remove it in the web interface. Nothing was changed", ruleID)
	}
	if err := w.DeleteGroupRule(ctx, groupID, ruleID); err != nil {
		return mcpsrv.FIRCRuleChange{}, fircWriteError(ctx, err, "remove the rule")
	}
	l.publish(events.ResourceFirc, "mcp-rule-removed")
	l.fircLog.Info("firc-rule-remove", groupID, "AWGM Route rule "+ruleID+" removed from group (MCP)")

	// The removed rule goes back whole, not cut for display: it is what
	// add_firc_rule needs to restore it.
	rule := fircRuleOf(*removed)
	rule.Rule, rule.Comment = sanitizeText(removed.Rule, maxSettingRunes), sanitizeText(removed.Comment, maxSettingRunes)
	out := mcpsrv.FIRCRuleChange{GroupID: sanitizeLabel(g.ID), GroupName: sanitizeLabel(g.Name), Rule: rule, RulesTotal: len(g.Rules) - 1}
	after, err := fircGroupByID(ctx, r, groupID)
	if err != nil {
		out.Unconfirmed = "the group could not be read back"
		return out, nil
	}
	out.RulesTotal = len(after.Rules)
	for _, have := range after.Rules {
		if have.ID == ruleID {
			out.Unconfirmed = "the rule is still among the group's rules as read back"
			break
		}
	}
	return out, nil
}

func (l *Local) FIRCSyncGroup(ctx context.Context, groupID string) (mcpsrv.FIRCSyncResult, error) {
	r, w, err := l.fircWriter()
	if err != nil {
		return mcpsrv.FIRCSyncResult{}, err
	}
	g, err := fircGroupByID(ctx, r, groupID)
	if err != nil {
		return mcpsrv.FIRCSyncResult{}, err
	}
	if len(g.Lists) == 0 {
		return mcpsrv.FIRCSyncResult{}, errors.New("the group subscribes to no lists, so there is nothing to download. Nothing was changed")
	}
	if err := w.SyncGroup(ctx, groupID); err != nil {
		return mcpsrv.FIRCSyncResult{}, fircWriteError(ctx, err, "start the download")
	}
	l.publish(events.ResourceFirc, "mcp-group-sync")
	l.fircLog.Info("firc-group-sync", groupID, "AWGM Route group lists queued for download (MCP)")

	out := mcpsrv.FIRCSyncResult{
		GroupID: sanitizeLabel(g.ID), GroupName: sanitizeLabel(g.Name),
		Note: "the download was started and runs on; read get_firc_group in a little while for each list's syncState and lastUpdate",
	}
	// The lists as they are right after the request; a failed read back
	// leaves the ones from before it, which is still what the group has.
	if after, err := fircGroupByID(ctx, r, groupID); err == nil {
		g = after
	}
	out.Lists = fircGroupDetail(g, "", 0).Lists
	return out, nil
}

// maxFIRCOutboundRefs bounds the interface → tunnel table of one answer.
const maxFIRCOutboundRefs = 64

// fircOutbounds says which tunnel each interface a group routes through
// is. It is a convenience on top of the answer: a source that fails
// leaves its interfaces unnamed and the read still succeeds. The daemon
// is asked for its own tunnels only when an interface is left over after
// the AWG ones, which on most routers is never.
func (l *Local) fircOutbounds(ctx context.Context, r FIRCRuntime, ifaces []string) (out []mcpsrv.FIRCOutboundRef, incomplete bool) {
	out = []mcpsrv.FIRCOutboundRef{}
	want := make(map[string]bool, len(ifaces))
	var order []string
	for _, iface := range ifaces {
		switch iface {
		case "", "dns", "hosts", "block", "blackhole":
			continue
		}
		if !want[iface] {
			want[iface] = true
			order = append(order, iface)
		}
	}
	if len(order) == 0 {
		return out, false
	}
	found := make(map[string]mcpsrv.FIRCOutboundRef, len(order))
	if l.c.Tunnels != nil {
		list, err := l.c.Tunnels.List(ctx)
		// A list that could not be read leaves interfaces unnamed, and
		// "unnamed" reads as "not a tunnel": say that it is not known.
		incomplete = incomplete || err != nil
		for _, t := range list {
			if want[t.InterfaceName] {
				found[t.InterfaceName] = mcpsrv.FIRCOutboundRef{Kind: "awg-tunnel", TunnelID: sanitizeLabel(t.ID), Name: sanitizeLabel(t.Name)}
			}
		}
	}
	if len(found) < len(order) && r != nil {
		readCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
		own, err := r.Tunnels(readCtx)
		cancel()
		incomplete = incomplete || err != nil
		if err == nil {
			for _, t := range own {
				if _, taken := found[t.Device]; want[t.Device] && !taken {
					found[t.Device] = mcpsrv.FIRCOutboundRef{Kind: "awgm-route-tunnel", TunnelID: sanitizeLabel(t.ID), Name: sanitizeLabel(t.Description)}
				}
			}
		}
	}
	for _, iface := range order {
		ref, ok := found[iface]
		if !ok {
			continue
		}
		if len(out) == maxFIRCOutboundRefs {
			incomplete = true
			break
		}
		ref.Interface = sanitizeLabel(iface)
		out = append(out, ref)
	}
	return out, incomplete
}

// fircPolicyPrefix marks a device filter entry that names an access
// policy instead of an address (firc-ui: "policy:Policy0").
const fircPolicyPrefix = "policy:"

// fircPolicies names the access policies a device filter refers to.
// Like fircOutbounds it only adds names: NDMS not answering leaves the
// entries as they are.
func (l *Local) fircPolicies(ctx context.Context, entries ...[]string) []mcpsrv.FIRCPolicyRef {
	want := map[string]bool{}
	var order []string
	for _, list := range entries {
		for _, e := range list {
			name, ok := strings.CutPrefix(e, fircPolicyPrefix)
			if !ok || name == "" || want[name] {
				continue
			}
			want[name] = true
			order = append(order, name)
		}
	}
	if len(order) == 0 || l.c.Policies == nil {
		return nil
	}
	readCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	list, err := l.c.Policies.List(readCtx)
	if err != nil {
		return nil
	}
	names := make(map[string]string, len(list))
	for _, p := range list {
		names[p.Name] = p.Description
	}
	var out []mcpsrv.FIRCPolicyRef
	for _, name := range order {
		if len(out) == maxFIRCDevices {
			break
		}
		if desc, ok := names[name]; ok && strings.TrimSpace(desc) != "" {
			out = append(out, mcpsrv.FIRCPolicyRef{Entry: sanitizeLabel(fircPolicyPrefix + name), Name: sanitizeLabel(desc)})
		}
	}
	return out
}

// listFileShape is a file name plain enough to be a list's title: a
// short base and one of the extensions lists are published under.
var listFileShape = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,47}\.(txt|lst|list|json|srs|dat|conf|csv)$`)

// longRun is an unbroken stretch of letters and digits long enough to be
// a token rather than a word.
var longRun = regexp.MustCompile(`[A-Za-z0-9]{16,}`)

// listFile is the last path segment of a list's address when it reads as
// a file name ("youtube.lst"). The rest of the address stays withheld,
// and so does a segment that could be a key: anything without a known
// extension or with a long unbroken run of letters and digits.
func listFile(raw string) string {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || hostOf(raw) == "" {
		return ""
	}
	name := path.Base(u.Path)
	if !listFileShape.MatchString(name) || longRun.MatchString(name) {
		return ""
	}
	return name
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
	// hosts, block and blackhole targets are actions and have no egress
	// interface.
	if g.Enable && g.Live && !slices.Contains([]string{"dns", "hosts", "block", "blackhole"}, g.Active) {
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
			out := fircGroupDetail(&groups[i], contains, offset)
			out.Outbounds, out.OutboundsIncomplete = l.fircOutbounds(ctx, r, groups[i].Interface)
			out.DevicePolicies = l.fircPolicies(ctx, groups[i].Devices.Allow, groups[i].Devices.Deny)
			return out, nil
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
			Answer: sanitizeText(r.Answer, maxFIRCRuleRunes), Strategy: fircRuleStrategy(r.Strategy),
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
			ID: sanitizeLabel(list.ID), Host: hostOf(list.URL), File: listFile(list.URL), RulesTotal: max(list.RulesTotal, 0), SyncState: token(list.Sync.State),
			LastUpdate: fircTime(list.LastUpdate),
		}
		out.ListRulesTotal += row.RulesTotal
		out.Lists = append(out.Lists, row)
	}
	out.Outbounds = []mcpsrv.FIRCOutboundRef{}
	switch own, lists := len(g.Rules) > 0, len(g.Lists) > 0; {
	case own && lists:
		out.RulesSource = "both"
	case own:
		out.RulesSource = "own"
	case lists:
		out.RulesSource = "lists"
	default:
		out.RulesSource = "none"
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
// of them in one comma-separated field, plain addresses,
// https://…/dns-query and tls://host[:port][#sni] mixed (firc-ui
// resolve-choice.ts): an address passes as it is, a DoH or DoT address
// by its host only.
func fircDNSServers(s string) []string {
	out := []string{}
	for _, entry := range strings.Split(s, ",") {
		if len(out) == maxFIRCDNSServers {
			break
		}
		entry = strings.TrimSpace(entry)
		host := hostOf(entry)
		if host == "" {
			if len(entry) > 6 && strings.EqualFold(entry[:6], "tls://") {
				entry, _, _ = strings.Cut(entry[6:], "#")
			}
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
