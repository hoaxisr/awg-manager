package mcp_test

import (
	"strings"
	"testing"

	mcpsrv "github.com/hoaxisr/awg-manager/internal/mcp"
)

// An omitted type is detected in the web interface's order, and the rule
// is sent in one canonical spelling.
func TestNormalizeFIRCRule(t *testing.T) {
	for _, tc := range []struct {
		in         mcpsrv.FIRCNewRule
		typ, rule  string
		proto, pts string
	}{
		{in: mcpsrv.FIRCNewRule{Rule: " YouTube.com. "}, typ: "namespace", rule: "youtube.com"},
		{in: mcpsrv.FIRCNewRule{Rule: "*.Example.com"}, typ: "wildcard", rule: "*.example.com"},
		{in: mcpsrv.FIRCNewRule{Rule: "203.0.113.7/24"}, typ: "subnet", rule: "203.0.113.0/24"},
		{in: mcpsrv.FIRCNewRule{Rule: "203.0.113.7"}, typ: "subnet", rule: "203.0.113.7"},
		{in: mcpsrv.FIRCNewRule{Rule: "2001:DB8::1/64"}, typ: "subnet6", rule: "2001:db8::/64"},
		{in: mcpsrv.FIRCNewRule{Rule: "example.com", Type: "Domain"}, typ: "domain", rule: "example.com"},
		{in: mcpsrv.FIRCNewRule{Rule: "198.51.100.0/24", Proto: "TCP", Ports: "80, 443,1000-2000"}, typ: "subnet", rule: "198.51.100.0/24", proto: "tcp", pts: "80,443,1000-2000"},
	} {
		got, err := mcpsrv.NormalizeFIRCRule(tc.in)
		if err != nil || got.Type != tc.typ || got.Rule != tc.rule || got.Proto != tc.proto || got.Ports != tc.pts {
			t.Errorf("%+v -> %+v %v", tc.in, got, err)
		}
	}
}

// Everything here is refused before the daemon is touched. The last
// group is the point of the guard: a rule that matches everything would
// send all traffic through the group.
func TestNormalizeFIRCRule_Refuses(t *testing.T) {
	for name, in := range map[string]mcpsrv.FIRCNewRule{
		"empty":             {Rule: "  "},
		"not a name":        {Rule: "you tube.com"},
		"a URL":             {Rule: "https://youtube.com/watch"},
		"unknown type":      {Rule: "example.com", Type: "keyword"},
		"regex":             {Rule: `\A.*\z`, Type: "regex"},
		"glob in namespace": {Rule: "*.example.com", Type: "namespace"},
		"v4 as subnet6":     {Rule: "203.0.113.0/24", Type: "subnet6"},
		"bad prefix":        {Rule: "203.0.113.0/33"},
		"ports on a domain": {Rule: "example.com", Ports: "443"},
		"proto on a domain": {Rule: "example.com", Proto: "tcp"},
		"bad proto":         {Rule: "203.0.113.0/24", Proto: "icmp"},
		"port zero":         {Rule: "203.0.113.0/24", Ports: "0"},
		"port order":        {Rule: "203.0.113.0/24", Ports: "2000-1000"},
		"too many ports":    {Rule: "203.0.113.0/24", Ports: "1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16"},
		"two-line comment":  {Rule: "example.com", Comment: "a\nb"},
		"long comment":      {Rule: "example.com", Comment: strings.Repeat("x", mcpsrv.MaxFIRCCommentRunes+1)},
		"every name":        {Rule: "*"},
		"every name, glob":  {Rule: "*.*", Type: "wildcard"},
		"every v4 address":  {Rule: "0.0.0.0/0"},
		"every v6 address":  {Rule: "::/0"},
	} {
		if got, err := mcpsrv.NormalizeFIRCRule(in); err == nil {
			t.Errorf("%s: accepted as %+v", name, got)
		}
	}
}

func TestFIRCRules_AddThenRemove(t *testing.T) {
	s, fake := newTestSession(t)
	before := len(fake.FIRCRules)

	res, out := callTool(t, s, "add_firc_rule", map[string]any{"groupId": "a0000001", "rule": "Kino.Pub", "comment": "cinema"})
	if res.IsError {
		t.Fatalf("add: %s", toolText(res))
	}
	rule := out["rule"].(map[string]any)
	if rule["type"] != "namespace" || rule["rule"] != "kino.pub" || rule["enabled"] != true || rule["comment"] != "cinema" || rule["id"] == "" {
		t.Fatalf("added rule = %v", rule)
	}
	if out["rulesTotal"] != float64(before+1) || out["groupName"] != "VPN" || out["unconfirmed"] != nil {
		t.Fatalf("add = %v", out)
	}
	// The group shows it.
	_, group := callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001", "contains": "kino"})
	if group["rulesMatched"] != float64(1) {
		t.Fatalf("the group after add = %v", group)
	}

	// The same rule again, in another spelling, is refused.
	if res, _ := callTool(t, s, "add_firc_rule", map[string]any{"groupId": "a0000001", "rule": "kino.pub."}); !res.IsError || !strings.Contains(toolText(res), "already has") {
		t.Fatalf("a duplicate: %s", toolText(res))
	}

	res, out = callTool(t, s, "remove_firc_rule", map[string]any{"groupId": "a0000001", "ruleId": rule["id"]})
	if res.IsError {
		t.Fatalf("remove: %s", toolText(res))
	}
	// The removed rule comes back whole: it is what puts it back.
	if removed := out["rule"].(map[string]any); removed["rule"] != "kino.pub" || removed["comment"] != "cinema" || out["rulesTotal"] != float64(before) {
		t.Fatalf("remove = %v", out)
	}
	if res, _ := callTool(t, s, "remove_firc_rule", map[string]any{"groupId": "a0000001", "ruleId": rule["id"]}); !res.IsError || !strings.Contains(toolText(res), "Nothing was changed") {
		t.Fatalf("removing it twice: %s", toolText(res))
	}
}

func TestFIRCRules_RefuseBadInputBeforeTheDaemon(t *testing.T) {
	s, fake := newTestSession(t)
	before := len(fake.FIRCRules)
	for name, args := range map[string]map[string]any{
		"no group":        {"groupId": "", "rule": "example.com"},
		"path in group":   {"groupId": "../tunnels", "rule": "example.com"},
		"upper-case id":   {"groupId": "A0000001", "rule": "example.com"},
		"unknown group":   {"groupId": "ffffffff", "rule": "example.com"},
		"catch-all":       {"groupId": "a0000001", "rule": "0.0.0.0/0"},
		"regex":           {"groupId": "a0000001", "rule": ".*", "type": "regex"},
		"ports on a name": {"groupId": "a0000001", "rule": "example.com", "ports": "443"},
	} {
		if res, _ := callTool(t, s, "add_firc_rule", args); !res.IsError {
			t.Errorf("%s: accepted", name)
		}
	}
	for name, args := range map[string]map[string]any{
		"path in rule id": {"groupId": "a0000001", "ruleId": "x/../../y"},
		"no rule id":      {"groupId": "a0000001", "ruleId": ""},
		"a list's id":     {"groupId": "a0000001", "ruleId": "b0000001"},
	} {
		if res, _ := callTool(t, s, "remove_firc_rule", args); !res.IsError {
			t.Errorf("%s: accepted", name)
		}
	}
	if len(fake.FIRCRules) != before {
		t.Fatalf("a refused call changed the rules: %v", fake.FIRCRules)
	}
}

func TestFIRCSyncGroup(t *testing.T) {
	s, fake := newTestSession(t)
	res, out := callTool(t, s, "sync_firc_group", map[string]any{"groupId": "a0000001"})
	if res.IsError || fake.FIRCSynced != 1 {
		t.Fatalf("sync: %s (started %d)", toolText(res), fake.FIRCSynced)
	}
	list := out["lists"].([]any)[0].(map[string]any)
	if list["syncState"] != "queued" || !strings.Contains(out["note"].(string), "get_firc_group") {
		t.Fatalf("sync = %v", out)
	}
	if res, _ := callTool(t, s, "sync_firc_group", map[string]any{"groupId": "ffffffff"}); !res.IsError {
		t.Fatal("an unknown group was synced")
	}
}

// The writes share the reads' gate and add the migration to it; each
// refusal leaves the daemon untouched.
func TestFIRCWrites_SayWhyTheyCannotRun(t *testing.T) {
	calls := map[string]map[string]any{
		"add_firc_rule":    {"groupId": "a0000001", "rule": "example.com"},
		"remove_firc_rule": {"groupId": "a0000001", "ruleId": "d0000001"},
		"sync_firc_group":  {"groupId": "a0000001"},
	}
	for state, want := range map[string]string{"notSelected": "not the selected", "down": "did not answer", "migrating": "migration"} {
		s, fake := newTestSession(t)
		before := len(fake.FIRCRules)
		switch state {
		case "notSelected":
			fake.FIRCNotSelected = true
		case "down":
			fake.FIRCDown = true
		case "migrating":
			fake.FIRCMigrating = true
		}
		for name, args := range calls {
			res, _ := callTool(t, s, name, args)
			if !res.IsError || !strings.Contains(toolText(res), want) {
				t.Errorf("%s with AWGM Route %s: %s", name, state, toolText(res))
			}
		}
		if len(fake.FIRCRules) != before || fake.FIRCSynced != 0 {
			t.Errorf("%s: a refused write changed something", state)
		}
	}
}

func TestFIRCWrites_AreClosedToAReadOnlyKey(t *testing.T) {
	s := scopedSession(t, true)
	for name, args := range map[string]map[string]any{
		"add_firc_rule":    {"groupId": "a0000001", "rule": "example.com"},
		"remove_firc_rule": {"groupId": "a0000001", "ruleId": "d0000001"},
		"sync_firc_group":  {"groupId": "a0000001"},
	} {
		if res, _ := callTool(t, s, name, args); !res.IsError {
			t.Errorf("%s ran with a read-only key", name)
		}
	}
	_, group := callTool(t, s, "get_firc_group", map[string]any{"groupId": "a0000001", "contains": "example.com"})
	if group["rulesMatched"] != float64(0) {
		t.Fatalf("a read-only key added a rule: %v", group)
	}
}
