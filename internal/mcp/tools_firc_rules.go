package mcp

import (
	"context"
	"fmt"
	"net/netip"
	"regexp"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// The AWGM Route writes are the three single-object requests the daemon's
// own interface sends: add one rule, delete one rule, re-download a
// group's lists. Everything else there is a whole-document save of every
// group, and is left to the web interface.

// AWGM Route rule types an agent may add. regex is left out on purpose:
// the daemon reads PCRE2, and a pattern that matches more than was meant
// routes everything.
const (
	FIRCRuleNamespace = "namespace"
	FIRCRuleDomain    = "domain"
	FIRCRuleWildcard  = "wildcard"
	FIRCRuleSubnet    = "subnet"
	FIRCRuleSubnet6   = "subnet6"
)

// MaxFIRCCommentRunes caps the note of a rule added here.
const MaxFIRCCommentRunes = 128

// maxFIRCPortSlots is the daemon interface's limit on a rule's port list:
// a single port takes one slot, a range two (firc-ui PORTS_MAX_SLOTS).
const maxFIRCPortSlots = 15

// FIRCNewRule is a rule to add to an AWGM Route group.
type FIRCNewRule struct {
	Type    string
	Rule    string
	Disable bool
	Proto   string
	Ports   string
	Comment string
}

// FIRCRuleChange reports an added or removed rule.
type FIRCRuleChange struct {
	GroupID   string `json:"groupId"`
	GroupName string `json:"groupName" jsonschema:"user supplied group name"`
	// Rule is the rule as the daemon holds it after add_firc_rule, or as
	// it was before remove_firc_rule.
	Rule        FIRCRule `json:"rule" jsonschema:"add_firc_rule: the rule as saved, with the id the daemon gave it. remove_firc_rule: the rule that was removed — pass its type, rule, proto, ports and comment to add_firc_rule to put it back"`
	RulesTotal  int      `json:"rulesTotal" jsonschema:"the group's own rules after the change"`
	Unconfirmed string   `json:"unconfirmed,omitempty" jsonschema:"set when the daemon accepted the request but the result could not be confirmed by reading the group back; rule.id may then be empty — read get_firc_group before telling the user it worked"`
}

// FIRCSyncResult reports a started list download.
type FIRCSyncResult struct {
	GroupID   string         `json:"groupId"`
	GroupName string         `json:"groupName" jsonschema:"user supplied group name"`
	Lists     []FIRCRuleList `json:"lists" jsonschema:"the group's lists as read right after the request: syncState queued or fetching means the download is still under way"`
	Note      string         `json:"note"`
}

var (
	fircNameLabel     = regexp.MustCompile(`^[a-z0-9_-]+$`)
	fircWildcardLabel = regexp.MustCompile(`^[a-z0-9_*?-]+$`)
	fircPortToken     = regexp.MustCompile(`^([0-9]{1,5})(?:-([0-9]{1,5}))?$`)
	fircIDShape       = regexp.MustCompile(`^[0-9a-f]{8}$`)
)

// ValidFIRCID reports whether s has the shape of a daemon id (group, rule
// or list): eight lower-case hex digits.
func ValidFIRCID(s string) bool { return fircIDShape.MatchString(s) }

// fircName folds a domain pattern the way a DNS name compares: case and
// the root dot do not matter.
func fircName(s string) string {
	return strings.TrimSuffix(strings.ToLower(strings.TrimSpace(s)), ".")
}

// validFIRCName mirrors firc-ui's isValidNamePattern.
func validFIRCName(name string, glob bool) bool {
	if name == "" || len(name) > 253 {
		return false
	}
	shape := fircNameLabel
	if glob {
		shape = fircWildcardLabel
	}
	for _, label := range strings.Split(name, ".") {
		if label == "" || len(label) > 63 || !shape.MatchString(label) {
			return false
		}
	}
	return true
}

// fircSubnet reads an address or a prefix of the wanted family and
// returns it in canonical text. ok is false for anything else.
func fircSubnet(s string, v6 bool) (text string, bits int, ok bool) {
	if p, err := netip.ParsePrefix(s); err == nil {
		if p.Addr().Is6() != v6 || p.Addr().Zone() != "" {
			return "", 0, false
		}
		return p.Masked().String(), p.Bits(), true
	}
	a, err := netip.ParseAddr(s)
	if err != nil || a.Is6() != v6 || a.Zone() != "" {
		return "", 0, false
	}
	return a.String(), a.BitLen(), true
}

// validFIRCPorts mirrors firc-ui's isValidPorts: comma-separated ports
// and ranges, each 1..65535, at most 15 slots.
func validFIRCPorts(ports string) bool {
	slots := 0
	for _, tok := range strings.Split(ports, ",") {
		m := fircPortToken.FindStringSubmatch(tok)
		if m == nil {
			return false
		}
		from, _ := strconv.Atoi(m[1])
		to := from
		if m[2] != "" {
			to, _ = strconv.Atoi(m[2])
		}
		if from < 1 || to > 65535 || from > to {
			return false
		}
		if from == to {
			slots++
		} else {
			slots += 2
		}
	}
	return slots <= maxFIRCPortSlots
}

// NormalizeFIRCRule checks a rule before it is sent to the daemon and
// returns it in the form it is sent in. An omitted type is detected in
// the daemon interface's order (subnet6, subnet, namespace, wildcard).
// Everything refused here is refused before the daemon is touched.
func NormalizeFIRCRule(in FIRCNewRule) (FIRCNewRule, error) {
	out := FIRCNewRule{Disable: in.Disable}
	raw := strings.TrimSpace(in.Rule)
	if raw == "" {
		return out, fmt.Errorf("rule is required: a domain, a wildcard or a subnet")
	}
	if len(raw) > 253 || !utf8.ValidString(raw) {
		return out, fmt.Errorf("rule is too long or not valid text")
	}
	typ := strings.ToLower(strings.TrimSpace(in.Type))
	if typ == "" {
		switch {
		case isFIRCSubnet(raw, true):
			typ = FIRCRuleSubnet6
		case isFIRCSubnet(raw, false):
			typ = FIRCRuleSubnet
		case validFIRCName(fircName(raw), false):
			typ = FIRCRuleNamespace
		case validFIRCName(fircName(raw), true):
			typ = FIRCRuleWildcard
		default:
			return out, fmt.Errorf("rule %q is not a domain, a wildcard or a subnet", raw)
		}
	}
	out.Type = typ
	switch typ {
	case FIRCRuleNamespace, FIRCRuleDomain:
		out.Rule = fircName(raw)
		if !validFIRCName(out.Rule, false) {
			return out, fmt.Errorf("rule %q is not a domain name; a %s rule takes letters, digits, - and _ in dot-separated labels", raw, typ)
		}
	case FIRCRuleWildcard:
		out.Rule = fircName(raw)
		if !validFIRCName(out.Rule, true) {
			return out, fmt.Errorf("rule %q is not a wildcard; it takes a domain name with * and ? in its labels", raw)
		}
		if strings.Trim(out.Rule, "*?.") == "" {
			return out, fmt.Errorf("rule %q matches every name and would send all traffic through the group; that is not added from here", raw)
		}
	case FIRCRuleSubnet, FIRCRuleSubnet6:
		text, bits, ok := fircSubnet(raw, typ == FIRCRuleSubnet6)
		if !ok {
			return out, fmt.Errorf("rule %q is not an %s address or prefix", raw, map[bool]string{false: "IPv4", true: "IPv6"}[typ == FIRCRuleSubnet6])
		}
		if bits == 0 {
			return out, fmt.Errorf("rule %q covers every address and would send all traffic through the group; that is not added from here", raw)
		}
		out.Rule = text
	case "regex":
		return out, fmt.Errorf("regex rules are not added from here: the daemon reads them as PCRE2 and a loose pattern routes everything. Add it in the web interface")
	default:
		return out, fmt.Errorf("type %q is not one of namespace|domain|wildcard|subnet|subnet6", in.Type)
	}

	out.Proto = strings.ToLower(strings.TrimSpace(in.Proto))
	out.Ports = strings.ReplaceAll(strings.TrimSpace(in.Ports), " ", "")
	if out.Proto != "" || out.Ports != "" {
		if typ != FIRCRuleSubnet && typ != FIRCRuleSubnet6 {
			return out, fmt.Errorf("proto and ports apply to subnet rules only")
		}
		// firc-ui's ruleIsInvalid: a rule limited to ports names its
		// protocol.
		if out.Proto == "" {
			return out, fmt.Errorf("ports need proto: say tcp or udp (two rules for both)")
		}
		if out.Proto != "tcp" && out.Proto != "udp" {
			return out, fmt.Errorf("proto %q is not tcp or udp", in.Proto)
		}
		if out.Ports != "" && !validFIRCPorts(out.Ports) {
			return out, fmt.Errorf("ports %q is not a list of ports and ranges (443 or 80,443 or 1000-2000), each 1..65535, at most %d slots where a range takes two", in.Ports, maxFIRCPortSlots)
		}
	}

	comment := strings.TrimSpace(in.Comment)
	if strings.ContainsAny(comment, "\r\n\t") || !utf8.ValidString(comment) {
		return out, fmt.Errorf("comment must be one line of text")
	}
	if utf8.RuneCountInString(comment) > MaxFIRCCommentRunes {
		return out, fmt.Errorf("comment is longer than %d characters", MaxFIRCCommentRunes)
	}
	out.Comment = comment
	return out, nil
}

func isFIRCSubnet(s string, v6 bool) bool {
	_, _, ok := fircSubnet(s, v6)
	return ok
}

// SameFIRCRule reports whether an existing rule is the one a new rule
// would add: the same type, pattern, protocol and ports. want is
// normalized; have is as somebody typed it in the web interface, so it is
// read the way the daemon reads it — no type is namespace, an address is
// its own /32 or /128, spaces in ports mean nothing.
func SameFIRCRule(have FIRCRule, want FIRCNewRule) bool {
	typ := have.Type
	if typ == "" {
		typ = FIRCRuleNamespace
	}
	if typ != want.Type || !strings.EqualFold(have.Proto, want.Proto) || strings.ReplaceAll(have.Ports, " ", "") != want.Ports {
		return false
	}
	if a, ok := fircPrefix(have.Rule); ok {
		b, ok := fircPrefix(want.Rule)
		return ok && a == b
	}
	return strings.EqualFold(strings.TrimSuffix(strings.TrimSpace(have.Rule), "."), want.Rule)
}

// fircPrefix reads an address or a prefix as a masked prefix.
func fircPrefix(s string) (netip.Prefix, bool) {
	s = strings.TrimSpace(s)
	if p, err := netip.ParsePrefix(s); err == nil {
		return p.Masked(), true
	}
	if a, err := netip.ParseAddr(s); err == nil {
		return netip.PrefixFrom(a, a.BitLen()), true
	}
	return netip.Prefix{}, false
}

// FIRCRuleAddable reports whether add_firc_rule can add a rule of this
// type — and so whether a removed one can be put back.
func FIRCRuleAddable(typ string) bool {
	switch typ {
	case "", FIRCRuleNamespace, FIRCRuleDomain, FIRCRuleWildcard, FIRCRuleSubnet, FIRCRuleSubnet6:
		return true
	}
	return false
}

type fircAddRuleIn struct {
	GroupID string `json:"groupId" jsonschema:"group id from get_firc_status"`
	Rule    string `json:"rule" jsonschema:"what to route through the group: a domain (youtube.com), a wildcard (*.example.com), an IPv4 or IPv6 address or prefix (203.0.113.0/24)"`
	Type    string `json:"type,omitempty" jsonschema:"namespace, domain, wildcard, subnet or subnet6. Omit it: a plain domain becomes namespace, as in the web interface, a pattern with * or ? wildcard, an address subnet or subnet6"`
	Proto   string `json:"proto,omitempty" jsonschema:"subnet rules only: tcp or udp to limit the rule to one protocol; required with ports"`
	Ports   string `json:"ports,omitempty" jsonschema:"subnet rules only, with proto: ports the rule is limited to, e.g. 443 or 80,443 or 1000-2000"`
	Comment string `json:"comment,omitempty" jsonschema:"a short note shown next to the rule"`
	Disable bool   `json:"disable,omitempty" jsonschema:"true adds the rule switched off"`
}

type fircRemoveRuleIn struct {
	GroupID string `json:"groupId" jsonschema:"group id from get_firc_status"`
	RuleID  string `json:"ruleId" jsonschema:"rule id from get_firc_group"`
}

type fircSyncIn struct {
	GroupID string `json:"groupId" jsonschema:"group id from get_firc_status"`
}

func requireFIRCID(what, id string) error {
	if !ValidFIRCID(id) {
		return fmt.Errorf("%s %q is not an id: eight lower-case hex digits, as get_firc_status and get_firc_group return them", what, id)
	}
	return nil
}

func registerFIRCRuleTools(s *mcp.Server, d Deps) {
	mcp.AddTool(s, &mcp.Tool{
		Name: "add_firc_rule",
		Description: "Add one rule to an AWGM Route group, so that a domain or a subnet is routed through the group's outbounds. It takes effect and is saved at once, as in the web interface; remove_firc_rule takes it back. " +
			"A domain is added as namespace, the type the web interface picks for it; get_firc_events shows afterwards whether the group takes the name. " +
			"Refused, with nothing changed: a rule the group already has, a regex, a rule that would match everything, and any rule for a group whose outbound is hosts (its rules need an answer of their own, given in the web interface). Rules of subscribed lists are not touched. " +
			"Fails when AWGM Route is not the selected engine.",
		Annotations: safeWrite("Add AWGM Route rule", false),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in fircAddRuleIn) (*mcp.CallToolResult, FIRCRuleChange, error) {
		if err := requireFIRCID("groupId", in.GroupID); err != nil {
			return nil, FIRCRuleChange{}, err
		}
		rule, err := NormalizeFIRCRule(FIRCNewRule{Type: in.Type, Rule: in.Rule, Disable: in.Disable, Proto: in.Proto, Ports: in.Ports, Comment: in.Comment})
		if err != nil {
			return nil, FIRCRuleChange{}, err
		}
		out, err := d.FIRCAddRule(ctx, in.GroupID, rule)
		if err != nil {
			return nil, FIRCRuleChange{}, err
		}
		return fircUnconfirmed("add_firc_rule", out), out, nil
	})

	mcp.AddTool(s, &mcp.Tool{
		Name: "remove_firc_rule",
		Description: "Remove one of an AWGM Route group's own rules; what it matched is no longer routed through the group, at once. DESTRUCTIVE: confirm with the user first. " +
			"The answer carries the removed rule, and add_firc_rule with its fields puts it back (under a new id). Rules of subscribed lists cannot be removed here, and neither can a regex rule or a rule with its own answer or a pinned desync strategy, which could not be put back: all are edited in the web interface. " +
			"Fails when AWGM Route is not the selected engine.",
		Annotations: destructiveWrite("Remove AWGM Route rule", false),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in fircRemoveRuleIn) (*mcp.CallToolResult, FIRCRuleChange, error) {
		if err := requireFIRCID("groupId", in.GroupID); err != nil {
			return nil, FIRCRuleChange{}, err
		}
		if err := requireFIRCID("ruleId", in.RuleID); err != nil {
			return nil, FIRCRuleChange{}, err
		}
		out, err := d.FIRCRemoveRule(ctx, in.GroupID, in.RuleID)
		if err != nil {
			return nil, FIRCRuleChange{}, err
		}
		return fircUnconfirmed("remove_firc_rule", out), out, nil
	})

	mcp.AddTool(s, &mcp.Tool{
		Name: "sync_firc_group",
		Description: "Download an AWGM Route group's subscribed lists again, as the group's sync button does. The download runs after the answer: " +
			"read get_firc_group a little later — syncState error means a list could not be fetched and the group keeps the rules it had. " +
			"Refused for a group without lists. Fails when AWGM Route is not the selected engine.",
		Annotations: safeWrite("Sync AWGM Route lists", true),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in fircSyncIn) (*mcp.CallToolResult, FIRCSyncResult, error) {
		if err := requireFIRCID("groupId", in.GroupID); err != nil {
			return nil, FIRCSyncResult{}, err
		}
		out, err := d.FIRCSyncGroup(ctx, in.GroupID)
		if err != nil {
			return nil, FIRCSyncResult{}, err
		}
		if out.Lists == nil {
			out.Lists = []FIRCRuleList{}
		}
		return nil, out, nil
	})
}

// fircUnconfirmed adds a text block when a write could not be read back:
// structured output alone would read as a plain success.
func fircUnconfirmed(tool string, out FIRCRuleChange) *mcp.CallToolResult {
	if out.Unconfirmed == "" {
		return nil
	}
	return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{
		Text: fmt.Sprintf("%s: the daemon accepted the request, but the result is UNCONFIRMED: %s. Read get_firc_group before telling the user it worked.", tool, out.Unconfirmed),
	}}}
}
