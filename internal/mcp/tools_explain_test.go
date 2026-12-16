package mcp_test

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/mcp/mcptest"
)

// resolvingFake answers DNS from a table instead of the network.
type resolvingFake struct {
	*mcptest.Fake
	table map[string][]string
	err   error
}

func (f resolvingFake) ResolveDomain(_ context.Context, domain string) ([]string, error) {
	if f.err != nil {
		return nil, f.err
	}
	return f.table[domain], nil
}

func explainFake(t *testing.T) (resolvingFake, *mcptest.Fake) {
	t.Helper()
	fake := mcptest.New()
	return resolvingFake{Fake: fake, table: map[string][]string{
		"www.youtube.com": {"142.250.1.1"},
		"lab.corp.local":  {"10.20.5.7"},
	}}, fake
}

// TestTools_ExplainRouteCoversDevices — маршрут устройства перекрывает весь
// его трафик, независимо от адресата.
func TestTools_ExplainRouteCoversDevices(t *testing.T) {
	deps, _ := explainFake(t)
	s := connectDeps(t, deps)
	if res, _ := callTool(t, s, "set_client_route", map[string]any{"clientIp": "192.168.1.20", "tunnelId": "tn-2"}); res.IsError {
		t.Fatal("setup")
	}

	_, out := callTool(t, s, "explain_route", map[string]any{"target": "lab.corp.local", "clientIp": "192.168.1.20"})
	cr, _ := out["clientRoute"].(map[string]any)
	if cr == nil || cr["tunnelId"] != "tn-2" {
		t.Fatalf("clientRoute = %v", out["clientRoute"])
	}
	if note, _ := out["note"].(string); !strings.Contains(note, "192.168.1.20") {
		t.Fatalf("note = %q, want the device route explained", note)
	}
}

// TestTools_ExplainRouteWithALiteralIP — цель может быть адресом: тогда
// резолвить нечего.
func TestTools_ExplainRouteWithALiteralIP(t *testing.T) {
	deps, _ := explainFake(t)
	s := connectDeps(t, deps)

	res, out := callTool(t, s, "explain_route", map[string]any{"target": "10.20.5.7"})
	if res.IsError {
		t.Fatal(toolText(res))
	}
	if out["isIp"] != true || fmt.Sprint(out["resolvedIps"]) != "[10.20.5.7]" {
		t.Fatalf("isIp = %v, resolvedIps = %v", out["isIp"], out["resolvedIps"])
	}
	if err, ok := out["resolveError"]; ok {
		t.Fatalf("resolveError = %v, want none — nothing needed resolving", err)
	}
}

// TestTools_ExplainRouteSurvivesAFailedLookup — без резолва адреса
// неизвестны, но остальной ответ — есть. Ошибка резолва не должна топить
// весь ответ.
func TestTools_ExplainRouteSurvivesAFailedLookup(t *testing.T) {
	deps, _ := explainFake(t)
	deps.err = fmt.Errorf("no such host")
	s := connectDeps(t, deps)

	res, out := callTool(t, s, "explain_route", map[string]any{"target": "www.youtube.com"})
	if res.IsError {
		t.Fatalf("a failed lookup must not fail the whole call: %s", toolText(res))
	}
	if out["resolveError"] == nil || out["resolveError"] == "" {
		t.Fatal("the failure must be reported, not hidden")
	}
}

func TestTools_ExplainRouteRejectsBadInput(t *testing.T) {
	deps, _ := explainFake(t)
	s := connectDeps(t, deps)

	if res, _ := callTool(t, s, "explain_route", map[string]any{"target": "  "}); !res.IsError {
		t.Error("a blank target must be a tool error")
	}
	if res, _ := callTool(t, s, "explain_route", map[string]any{"target": "youtube.com", "clientIp": "999.1.1.1"}); !res.IsError {
		t.Error("an invalid clientIp must be a tool error")
	}
}

// TestTools_ExplainRouteMentionsSingboxRules — на установке, где
// маршрутизацией занимается sing-box, остальной разбор — это
// половина ответа. Промолчать о второй половине значит уверенно назвать
// не тот туннель.
func TestTools_ExplainRouteMentionsSingboxRules(t *testing.T) {
	deps, fake := explainFake(t)
	fake.FIRCNotSelected = true
	fake.SingboxExplainErr = errors.New("rules are being rewritten")
	s := connectDeps(t, deps)

	_, out := callTool(t, s, "explain_route", map[string]any{"target": "www.youtube.com"})
	note, _ := out["note"].(string)
	if !strings.Contains(strings.ToLower(note), "sing-box") {
		t.Fatalf("note = %q, want it to point at the sing-box rules as well", note)
	}
	if !strings.Contains(note, "list_singbox_rules") {
		t.Fatalf("note = %q, want it to name the tool that shows them", note)
	}

	// No sing-box router at all: there is no second half to point at.
	fake.SingboxExplainErr = nil
	_, out = callTool(t, s, "explain_route", map[string]any{"target": "www.youtube.com"})
	if note, _ := out["note"].(string); strings.Contains(strings.ToLower(note), "sing-box") {
		t.Fatalf("note = %q, want no word of sing-box on a router without it", note)
	}
}

// TestTools_ExplainRouteCapsTheTarget — цель уходит в резолвер роутера.
// Имя длиннее допустимого для DNS нечего резолвить.
func TestTools_ExplainRouteCapsTheTarget(t *testing.T) {
	deps, _ := explainFake(t)
	s := connectDeps(t, deps)
	long := strings.Repeat("a", 254) + ".example"
	if res, _ := callTool(t, s, "explain_route", map[string]any{"target": long}); !res.IsError {
		t.Fatal("a target longer than a DNS name must be refused before resolving")
	}
}

// The defaultRoute flag marks every tunnel registered as an internet
// connection. With several flagged, naming one as "the default route"
// was a guess — the last one listed.
func TestExplainRoute_SeveralDefaultRouteTunnelsAreCandidatesNotAVerdict(t *testing.T) {
	s, fake := newTestSession(t)
	fake.FIRCNotSelected = true
	fake.Tunnels[1].DefaultRoute = true
	_, out := callTool(t, s, "explain_route", map[string]any{"target": "unrouted.example"})
	candidates := out["defaultRouteCandidates"].([]any)
	if len(candidates) != 2 {
		t.Fatalf("defaultRouteCandidates = %v", candidates)
	}
	for _, gone := range []string{"defaultRouteTunnelId", "defaultRouteTunnelName"} {
		if _, present := out[gone]; present {
			t.Errorf("%s still names a single tunnel: %v", gone, out[gone])
		}
	}
	if note := out["note"].(string); !strings.Contains(note, "does not know") {
		t.Fatalf("note = %q", note)
	}
}
