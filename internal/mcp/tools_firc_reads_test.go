package mcp_test

import (
	"errors"
	"fmt"
	"reflect"
	"strings"
	"testing"

	mcpsrv "github.com/hoaxisr/awg-manager/internal/mcp"
)

func TestFIRCGroup_ReturnsOwnRulesAndCountsListRules(t *testing.T) {
	s, _ := newTestSession(t)
	res, out := callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001"})
	if res.IsError {
		t.Fatal(toolText(res))
	}
	rules := out["rules"].([]any)
	if len(rules) != 3 || out["rulesTotal"] != float64(3) || out["rulesMatched"] != float64(3) || out["rulesTruncated"] != false {
		t.Fatalf("rules page: %v", out)
	}
	// List rules are not in the page; the count beside it is what stops
	// "not in rules" from being read as "not routed".
	if out["listRulesTotal"] != float64(1200) {
		t.Fatalf("listRulesTotal = %v", out["listRulesTotal"])
	}
	list := out["lists"].([]any)[0].(map[string]any)
	if list["host"] != "lists.example.net" {
		t.Fatalf("list = %v", list)
	}
	if out["denyDevicesTotal"] != float64(1) || out["allowDevicesTotal"] != float64(0) {
		t.Fatalf("device totals: %v / %v", out["allowDevicesTotal"], out["denyDevicesTotal"])
	}
	for _, key := range []string{"allowDevices", "denyDevices", "configuredOutbounds", "dnsServers"} {
		if _, ok := out[key].([]any); !ok {
			t.Errorf("%s is not a list: %v", key, out[key])
		}
	}
}

func TestFIRCGroup_ContainsFiltersPatternAndComment(t *testing.T) {
	s, _ := newTestSession(t)
	for contains, want := range map[string]string{"GoogleVideo": "d0000002", "youtube cdn": "d0000002", "203.0": "d0000003"} {
		_, out := callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001", "contains": contains})
		rules := out["rules"].([]any)
		if len(rules) != 1 || rules[0].(map[string]any)["id"] != want {
			t.Errorf("contains %q: rules = %v", contains, rules)
		}
		if out["rulesTotal"] != float64(3) || out["rulesMatched"] != float64(1) {
			t.Errorf("contains %q: total %v matched %v", contains, out["rulesTotal"], out["rulesMatched"])
		}
	}
	// Both rules name youtube; the filter is a substring, nothing more.
	_, out := callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001", "contains": "youtube"})
	if out["rulesMatched"] != float64(2) {
		t.Fatalf("matched = %v", out["rulesMatched"])
	}
}

func TestFIRCGroup_PagesPastTheCap(t *testing.T) {
	s, fake := newTestSession(t)
	fake.FIRCRules = nil
	for i := range mcpsrv.MaxFIRCRulesInOutput + 5 {
		fake.FIRCRules = append(fake.FIRCRules, mcpsrv.FIRCRule{ID: fmt.Sprintf("%08x", i), Type: "domain", Rule: fmt.Sprintf("h%d.example", i), Enabled: true})
	}
	_, out := callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001"})
	if len(out["rules"].([]any)) != mcpsrv.MaxFIRCRulesInOutput || out["rulesTruncated"] != true || out["rulesTotal"] != float64(mcpsrv.MaxFIRCRulesInOutput+5) {
		t.Fatalf("first page: %d rules, truncated %v, total %v", len(out["rules"].([]any)), out["rulesTruncated"], out["rulesTotal"])
	}
	_, out = callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001", "offset": mcpsrv.MaxFIRCRulesInOutput})
	rules := out["rules"].([]any)
	if len(rules) != 5 || out["rulesTruncated"] != false || rules[0].(map[string]any)["rule"] != fmt.Sprintf("h%d.example", mcpsrv.MaxFIRCRulesInOutput) {
		t.Fatalf("second page: %v truncated %v", rules, out["rulesTruncated"])
	}
}

func TestFIRCGroup_RefusesBadInput(t *testing.T) {
	s, _ := newTestSession(t)
	for _, args := range []map[string]any{
		{"groupId": "VPN"},
		{"groupId": "../a000001"},
		{"groupId": "a0000001", "offset": -1},
		{"groupId": "a0000001", "contains": strings.Repeat("x", 300)},
		{"groupId": "ffffffff"}, // well-formed, but no such group
	} {
		if res, _ := callTool(t, s, "get_firc_group", args); !res.IsError {
			t.Errorf("%v was accepted", args)
		}
	}
}

func TestFIRCTunnels_KeepsUnknownStateApartFromDown(t *testing.T) {
	s, _ := newTestSession(t)
	res, out := callTool(t, s, "list_firc_tunnels", nil)
	if res.IsError {
		t.Fatal(toolText(res))
	}
	tunnels := out["tunnels"].([]any)
	if len(tunnels) != 2 || out["total"] != float64(2) || out["truncated"] != false {
		t.Fatalf("tunnels = %v", out)
	}
	known, unknown := tunnels[0].(map[string]any), tunnels[1].(map[string]any)
	if known["stateKnown"] != true || known["status"] != "up" || known["uplinkOk"] != true {
		t.Fatalf("tun0 = %v", known)
	}
	// Sources are configuration: known without state.
	if unknown["stateKnown"] != false || unknown["subscriptionSources"] != float64(1) {
		t.Fatalf("tun1 = %v", unknown)
	}
	// No state: no status and no uplink claim at all, rather than "off".
	for _, key := range []string{"status", "uplinkOk"} {
		if _, present := unknown[key]; present {
			t.Errorf("a tunnel without state reports %s = %v", key, unknown[key])
		}
	}
	sub := known["subscriptions"].([]any)[0].(map[string]any)
	if sub["lastFetchFailed"] != true {
		t.Fatalf("subscription = %v", sub)
	}
	if res, _ := callTool(t, s, "list_firc_tunnels", map[string]any{"offset": -1}); !res.IsError {
		t.Fatal("a negative offset was accepted")
	}
}

func TestFIRCEvents_NewestFirstWithFilters(t *testing.T) {
	s, _ := newTestSession(t)
	res, out := callTool(t, s, "get_firc_events", nil)
	if res.IsError {
		t.Fatal(toolText(res))
	}
	events := out["events"].([]any)
	if len(events) != 3 || events[0].(map[string]any)["kind"] != "bypass" || events[2].(map[string]any)["name"] != "example.org" {
		t.Fatalf("order: %v", events)
	}
	if out["reachedNewest"] != true || out["matched"] != float64(3) || out["scanned"] != float64(3) {
		t.Fatalf("counters: %v", out)
	}

	_, out = callTool(t, s, "get_firc_events", map[string]any{"contains": "YouTube.com", "kind": "dns"})
	events = out["events"].([]any)
	if len(events) != 1 || events[0].(map[string]any)["decision"] != "issued" || events[0].(map[string]any)["groupName"] != "VPN" {
		t.Fatalf("filtered: %v", events)
	}
	// The device address is searchable too: "what happened for this client".
	_, out = callTool(t, s, "get_firc_events", map[string]any{"contains": "192.168.1.50"})
	if out["matched"] != float64(1) {
		t.Fatalf("by client: %v", out)
	}
	// A real address finds the DNS decision behind it, not only the
	// bypass: explain_route sends the model here with an IP target.
	_, out = callTool(t, s, "get_firc_events", map[string]any{"contains": "198.51.100.7"})
	if out["matched"] != float64(2) {
		t.Fatalf("by real address: %v", out)
	}
	// The limit keeps the NEWEST records and still reports how many matched.
	_, out = callTool(t, s, "get_firc_events", map[string]any{"limit": 1})
	events = out["events"].([]any)
	if len(events) != 1 || events[0].(map[string]any)["kind"] != "bypass" || out["matched"] != float64(3) {
		t.Fatalf("limit 1: %v", out)
	}

	for _, args := range []map[string]any{{"kind": "log"}, {"limit": mcpsrv.MaxFIRCEventsInOutput + 1}, {"limit": -1}} {
		if res, _ := callTool(t, s, "get_firc_events", args); !res.IsError {
			t.Errorf("%v was accepted", args)
		}
	}
}

func TestFIRCEventTail_KeepsTheNewest(t *testing.T) {
	tail := mcpsrv.NewFIRCEventTail(3)
	for i := range 8 {
		tail.Add(mcpsrv.FIRCEvent{Name: fmt.Sprint(i)})
	}
	var got []string
	for _, e := range tail.Newest() {
		got = append(got, e.Name)
	}
	if strings.Join(got, " ") != "7 6 5" || tail.Matched != 8 {
		t.Fatalf("newest = %v, matched = %d", got, tail.Matched)
	}
	if empty := mcpsrv.NewFIRCEventTail(3).Newest(); len(empty) != 0 {
		t.Fatalf("empty tail = %v", empty)
	}
	// A zero limit is a caller's zero value: it keeps one record and
	// does not panic.
	for _, limit := range []int{0, -3} {
		zero := mcpsrv.NewFIRCEventTail(limit)
		zero.Add(mcpsrv.FIRCEvent{Name: "a"})
		zero.Add(mcpsrv.FIRCEvent{Name: "b"})
		if got := zero.Newest(); len(got) != 1 || got[0].Name != "b" || zero.Matched != 2 {
			t.Fatalf("limit %d: %v", limit, got)
		}
	}
}

// An empty answer while another engine runs would read as "AWGM Route
// has no groups"; a silent daemon would read as "nothing is routed".
func TestFIRCReads_SayWhyTheyCannotAnswer(t *testing.T) {
	calls := map[string]map[string]any{
		"get_firc_group":    {"groupId": "a0000001"},
		"list_firc_tunnels": nil,
		"get_firc_events":   nil,
	}
	s, fake := newTestSession(t)
	fake.FIRCNotSelected = true
	for name, args := range calls {
		res, _ := callTool(t, s, name, args)
		if !res.IsError || !strings.Contains(toolText(res), "not the selected routing engine") {
			t.Errorf("%s with sing-box selected: %q", name, toolText(res))
		}
	}
	fake.FIRCNotSelected, fake.FIRCDown = false, true
	for name, args := range calls {
		res, _ := callTool(t, s, name, args)
		if !res.IsError || !strings.Contains(toolText(res), "did not answer") {
			t.Errorf("%s with the daemon down: %q", name, toolText(res))
		}
	}
}

func TestFIRCReads_AreOpenToAReadOnlyKey(t *testing.T) {
	s := scopedSession(t, true)
	for name, args := range map[string]map[string]any{
		"get_firc_group":    {"groupId": "a0000001"},
		"list_firc_tunnels": nil,
		"get_firc_events":   nil,
	} {
		if res, _ := callTool(t, s, name, args); res.IsError {
			t.Errorf("%s refused a read-only key: %s", name, toolText(res))
		}
	}
}

func TestExplainRoute_SaysAWGMRouteWasNotEvaluated(t *testing.T) {
	s, fake := newTestSession(t)
	// sing-box does not run beside AWGM Route: its verdict must not be
	// in the answer even when its rules could be judged.
	fake.SingboxExplain = &mcpsrv.SingboxRouteExplanation{RoutingMode: "tproxy"}
	_, out := callTool(t, s, "explain_route", map[string]any{"target": "youtube.com"})
	a, ok := out["awgmRoute"].(map[string]any)
	if !ok || a["evaluated"] != false || !strings.Contains(a["note"].(string), "get_firc_events") {
		t.Fatalf("awgmRoute = %v", out["awgmRoute"])
	}
	if out["singbox"] != nil || out["singboxError"] != nil || strings.Contains(strings.ToLower(out["note"].(string)), "sing-box") {
		t.Fatalf("the sing-box part is reported while AWGM Route is selected: %v", out)
	}
	// The note is what gets read first: it must not hand out a verdict
	// that the engine in charge was never asked about.
	if text := out["note"].(string); !strings.HasPrefix(text, "AWGM Route is the selected routing engine") || !strings.Contains(text, "NOT evaluated") || !strings.Contains(text, "awgmRoute.decisions") {
		t.Fatalf("note = %q", text)
	}
	// A daemon that does not answer keeps the field and says the journal
	// was not read: the selection is a setting, not something asked of it.
	fake.FIRCDown = true
	_, out = callTool(t, s, "explain_route", map[string]any{"target": "youtube.com"})
	a, ok = out["awgmRoute"].(map[string]any)
	if !ok || a["journalError"] == nil || a["journalComplete"] != false || len(a["decisions"].([]any)) != 0 || !strings.Contains(a["note"].(string), "could not be read") {
		t.Fatalf("awgmRoute with the daemon down = %v", out["awgmRoute"])
	}
	fake.FIRCDown = false

	for _, off := range []func(){func() { fake.FIRCNotSelected = true }, func() { fake.FIRCNotSelected, fake.FIRCEngineUnknown = false, true }} {
		off()
		_, out = callTool(t, s, "explain_route", map[string]any{"target": "youtube.com"})
		if _, present := out["awgmRoute"]; present {
			t.Fatalf("awgmRoute is reported without AWGM Route selected: %v", out["awgmRoute"])
		}
		if strings.Contains(out["note"].(string), "AWGM Route") {
			t.Fatalf("note = %q", out["note"])
		}
		if out["singbox"] == nil {
			t.Fatalf("the sing-box part is missing without AWGM Route selected: %v", out)
		}
	}
}

// One call answers "where does this go" on an AWGM Route router: the
// daemon's newest decisions for the target ride along.
func TestExplainRoute_CarriesTheDaemonsDecisions(t *testing.T) {
	s, fake := newTestSession(t)
	fake.FIRCJournal = nil
	for i := range 7 {
		fake.FIRCJournal = append(fake.FIRCJournal, mcpsrv.FIRCEvent{
			At: fmt.Sprintf("2026-12-11T09:00:%02dZ", i), Kind: "dns", Name: "rr1.googlevideo.com", Decision: "issued", GroupID: "a0000001", GroupName: "VPN",
		})
	}
	fake.FIRCJournal = append(fake.FIRCJournal, mcpsrv.FIRCEvent{At: "2026-12-11T09:01:00Z", Kind: "dns", Name: "example.org", Decision: "no-match"})

	_, out := callTool(t, s, "explain_route", map[string]any{"target": "googlevideo.com"})
	a := out["awgmRoute"].(map[string]any)
	decisions := a["decisions"].([]any)
	if len(decisions) != 5 || a["decisionsFound"] != float64(7) || a["journalComplete"] != true {
		t.Fatalf("awgmRoute = %v", a)
	}
	if newest := decisions[0].(map[string]any); newest["at"] != "2026-12-11T09:00:06Z" || newest["decision"] != "issued" || newest["groupName"] != "VPN" {
		t.Fatalf("newest decision = %v", newest)
	}
	if !strings.Contains(a["note"].(string), "the name itself and the names under it") {
		t.Fatalf("note = %q", a["note"])
	}

	// Nobody asked for the name: that is not "unrouted".
	_, out = callTool(t, s, "explain_route", map[string]any{"target": "never-asked.example"})
	a = out["awgmRoute"].(map[string]any)
	if len(a["decisions"].([]any)) != 0 || a["decisionsFound"] != float64(0) || !strings.Contains(a["note"].(string), "does NOT mean") {
		t.Fatalf("awgmRoute for a name nobody asked = %v", a)
	}
}

// The decisions are about the target, not about whatever contains its
// text: "x.com" is inside "netflix.com", and a literal address must not
// turn into "every record".
func TestExplainRoute_DecisionsAreAboutTheTargetItself(t *testing.T) {
	s, fake := newTestSession(t)
	fake.FIRCJournal = nil
	for i := range 6 {
		fake.FIRCJournal = append(fake.FIRCJournal, mcpsrv.FIRCEvent{
			At: fmt.Sprintf("2026-12-11T09:00:%02dZ", i), Kind: "dns", Name: "netflix.com", Decision: "no-match", Reals: []string{"198.51.100.70"},
		})
	}
	fake.FIRCJournal = append([]mcpsrv.FIRCEvent{
		{At: "2026-12-11T08:00:00Z", Kind: "dns", Name: "X.com.", Decision: "issued", GroupName: "VPN", Reals: []string{"198.51.100.7"}},
		{At: "2026-12-11T08:00:01Z", Kind: "dns", Name: "api.x.com", Decision: "issued", GroupName: "VPN"},
		{At: "2026-12-11T08:00:02Z", Kind: "bypass", Client: "198.51.100.7", Dst: "203.0.113.9", How: "addr"},
	}, fake.FIRCJournal...)

	_, out := callTool(t, s, "explain_route", map[string]any{"target": "x.com"})
	a := out["awgmRoute"].(map[string]any)
	decisions := a["decisions"].([]any)
	if len(decisions) != 2 || a["decisionsFound"] != float64(2) {
		t.Fatalf("x.com: %v", a)
	}
	for _, d := range decisions {
		if name := d.(map[string]any)["name"]; name != "X.com." && name != "api.x.com" {
			t.Fatalf("a record about another name: %v", d)
		}
	}

	// A literal address: the DNS answer that resolved to it, and nothing
	// else — not the device with that address, not an address it is the
	// beginning of.
	_, out = callTool(t, s, "explain_route", map[string]any{"target": "198.51.100.7"})
	a = out["awgmRoute"].(map[string]any)
	decisions = a["decisions"].([]any)
	if len(decisions) != 1 || decisions[0].(map[string]any)["name"] != "X.com." {
		t.Fatalf("198.51.100.7: %v", a)
	}
	_, out = callTool(t, s, "explain_route", map[string]any{"target": "203.0.113.9"})
	a = out["awgmRoute"].(map[string]any)
	if decisions = a["decisions"].([]any); len(decisions) != 1 || decisions[0].(map[string]any)["kind"] != "bypass" {
		t.Fatalf("203.0.113.9: %v", a)
	}
	_, out = callTool(t, s, "explain_route", map[string]any{"target": "192.0.2.200"})
	a = out["awgmRoute"].(map[string]any)
	if len(a["decisions"].([]any)) != 0 || a["decisionsFound"] != float64(0) {
		t.Fatalf("an address nobody met: %v", a)
	}
}

// Groups name interfaces. Both reads carry the table that says which
// tunnel each interface is, and get_firc_group says where rules come from.
func TestFIRCReads_NameOutboundsAndRuleSource(t *testing.T) {
	s, fake := newTestSession(t)
	_, status := callTool(t, s, "get_firc_status", nil)
	refs := status["outbounds"].([]any)
	if len(refs) != 2 {
		t.Fatalf("status outbounds = %v", refs)
	}
	first := refs[0].(map[string]any)
	if first["interface"] != "tun0" || first["kind"] != "awgm-route-tunnel" || first["tunnelId"] != "c0000001" || first["name"] != "Main" {
		t.Fatalf("outbound = %v", first)
	}

	_, group := callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001"})
	if len(group["outbounds"].([]any)) != 2 || group["rulesSource"] != "both" {
		t.Fatalf("group outbounds = %v, rulesSource = %v", group["outbounds"], group["rulesSource"])
	}
	if list := group["lists"].([]any)[0].(map[string]any); list["file"] != "video.lst" {
		t.Fatalf("list = %v", list)
	}

	// A group fed only by lists has an empty rules array; rulesSource is
	// what keeps that from reading as an empty group.
	fake.FIRCRules = nil
	_, listOnly := callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001"})
	if listOnly["rulesSource"] != "lists" || len(listOnly["rules"].([]any)) != 0 {
		t.Fatalf("list-only group = %v", listOnly)
	}
}

// get_firc_status carries the package whatever engine is selected: "is
// it installed, does the daemon run" is asked exactly when it is not.
func TestFIRCStatus_ReportsThePackage(t *testing.T) {
	s, fake := newTestSession(t)
	for _, selected := range []bool{true, false} {
		fake.FIRCNotSelected = !selected
		_, out := callTool(t, s, "get_firc_status", nil)
		pkg, ok := out["package"].(map[string]any)
		if !ok || pkg["state"] != "ready" || pkg["version"] != "0.9.1" || pkg["daemonRunning"] != true {
			t.Fatalf("selected=%v: package = %v", selected, out["package"])
		}
	}
}

func TestControlFIRC_StopsAndStarts(t *testing.T) {
	s, fake := newTestSession(t)
	res, out := callTool(t, s, "control_firc", map[string]any{"action": "stop"})
	if res.IsError || out["action"] != "stop" || out["selected"] != false || out["daemonRunning"] != false || out["pending"] != false {
		t.Fatalf("stop = %v", out)
	}
	// Restart is the daemon of a SELECTED AWGM Route: after stop there is
	// nothing to restart, and nothing is done.
	if res, _ := callTool(t, s, "control_firc", map[string]any{"action": "restart"}); !res.IsError {
		t.Fatal("restart was accepted with AWGM Route stopped")
	}
	_, out = callTool(t, s, "control_firc", map[string]any{"action": "start"})
	if out["selected"] != true || out["daemonRunning"] != true {
		t.Fatalf("start = %v", out)
	}
	if !reflect.DeepEqual(fake.FIRCControlled, []string{"stop", "start"}) {
		t.Fatalf("carried out: %v", fake.FIRCControlled)
	}
}

// A start can outlast the call. "pending" must not read as "started":
// the zero flags beside it would say "off and down".
func TestControlFIRC_PendingIsNotSuccess(t *testing.T) {
	s, fake := newTestSession(t)
	fake.FIRCControlPending = true
	res, out := callTool(t, s, "control_firc", map[string]any{"action": "start"})
	if res.IsError || out["pending"] != true {
		t.Fatalf("out = %v", out)
	}
	text := toolText(res)
	if !strings.Contains(text, "STILL RUNNING") || !strings.Contains(text, "get_firc_status") {
		t.Fatalf("text = %q", text)
	}
}

func TestControlFIRC_Refusals(t *testing.T) {
	s, fake := newTestSession(t)
	for _, action := range []string{"", "enable", "keep-firc", "START"} {
		if res, _ := callTool(t, s, "control_firc", map[string]any{"action": action}); !res.IsError {
			t.Errorf("action %q was accepted", action)
		}
	}
	fake.FIRCControlErr = errors.New("sing-box is running (its tunnels count too) and only one engine runs: stop sing-box first. Nothing was changed")
	res, _ := callTool(t, s, "control_firc", map[string]any{"action": "start"})
	if !res.IsError || !strings.Contains(toolText(res), "Nothing was changed") {
		t.Fatalf("refusal = %+v", res.Content)
	}
	if len(fake.FIRCControlled) != 0 {
		t.Fatalf("carried out: %v", fake.FIRCControlled)
	}
}

// Stopping the routing engine is a change: a read-only key must not.
func TestControlFIRC_IsClosedToAReadOnlyKey(t *testing.T) {
	s := scopedSession(t, true)
	res, _ := callTool(t, s, "control_firc", map[string]any{"action": "stop"})
	if !res.IsError {
		t.Fatal("a read-only key stopped AWGM Route")
	}
	_, status := callTool(t, s, "get_firc_status", nil)
	if status["selected"] != true || status["package"].(map[string]any)["daemonRunning"] != true {
		t.Fatalf("the refused stop changed something: %v", status)
	}
}
