package mcp_test

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"sort"
	"strings"
	"testing"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	mcpsrv "github.com/hoaxisr/awg-manager/internal/mcp"
	"github.com/hoaxisr/awg-manager/internal/mcp/mcptest"
)

// compactListBudget caps the serialized tools/list of the compact
// catalogue. The full one is ~207 KB; the whole point of the compact
// catalogue is that it does not grow back, so adding a core tool or a
// long description has to be a decision made against this number.
const compactListBudget = 16 * 1024

var callTools = []string{mcpsrv.ToolCallRead, mcpsrv.ToolCallChange, mcpsrv.ToolCallSensitive}

// compactSession mounts the stack in the order the daemon does: scope
// check first, compact catalogue last (outermost). readOnly == nil means
// no authentication at all, as in cmd/mcp-dev.
func compactSession(t *testing.T, readOnly *bool) (*sdk.ClientSession, *mcptest.Fake) {
	t.Helper()
	return compactSessionVia(t, readOnly, http.DefaultTransport)
}

func compactSessionVia(t *testing.T, readOnly *bool, rt http.RoundTripper) (*sdk.ClientSession, *mcptest.Fake) {
	t.Helper()
	fake := mcptest.New()
	srv := mcpsrv.NewServer(fake, "test")
	srv.AddReceivingMiddleware(mcpsrv.RequireWriteScope())
	srv.AddReceivingMiddleware(mcpsrv.CompactTools(fake.FIRCSelected))
	handler := mcpsrv.NewHTTPHandler(srv)
	httpClient := &http.Client{Transport: rt}
	if readOnly != nil {
		handler = mcpsrv.KeyMiddleware(mcpsrv.AuthConfig{
			Enabled: func() bool { return true },
			Verify: func(tok string) (mcpsrv.KeyInfo, bool) {
				return mcpsrv.KeyInfo{ID: "k1", Name: "agent", ReadOnly: *readOnly}, tok == "awgm_good"
			},
		}, handler)
		httpClient.Transport = bearer{rt}
	}
	ts := httptest.NewServer(handler)
	t.Cleanup(ts.Close)
	client := sdk.NewClient(&sdk.Implementation{Name: "test-client", Version: "0"}, nil)
	session, err := client.Connect(context.Background(), &sdk.StreamableClientTransport{
		Endpoint:             ts.URL + "/mcp",
		HTTPClient:           httpClient,
		DisableStandaloneSSE: true,
	}, nil)
	if err != nil {
		t.Fatalf("connect: %v", err)
	}
	t.Cleanup(func() { _ = session.Close() })
	return session, fake
}

func listNames(t *testing.T, s *sdk.ClientSession) (map[string]*sdk.Tool, []string) {
	t.Helper()
	res, err := s.ListTools(context.Background(), nil)
	if err != nil {
		t.Fatal(err)
	}
	byName := map[string]*sdk.Tool{}
	var names []string
	for _, tool := range res.Tools {
		byName[tool.Name] = tool
		names = append(names, tool.Name)
	}
	sort.Strings(names)
	return byName, names
}

// proxied calls inner through one of the call_* tools.
func proxied(t *testing.T, s *sdk.ClientSession, via, inner string, args map[string]any) (*sdk.CallToolResult, map[string]any) {
	t.Helper()
	in := map[string]any{"name": inner}
	if args != nil {
		in["arguments"] = args
	}
	return callTool(t, s, via, in)
}

// The two slots that belong to the routing engine follow the selected
// one. Whatever is listed, every tool stays callable by its own name: a
// client that listed before a switch must not lose a tool.
func TestCompact_CoreToolsFollowTheEngine(t *testing.T) {
	s, fake := compactSession(t, nil)
	listed := func() map[string]bool {
		_, names := listNames(t, s)
		set := map[string]bool{}
		for _, n := range names {
			set[n] = true
		}
		return set
	}
	engineOnly := map[bool][]string{
		true:  {"get_firc_group", "get_firc_events"},
		false: {"get_singbox_router_status"},
	}
	for _, state := range []struct {
		name      string
		set       func()
		awgmRoute bool
	}{
		{"AWGM Route", func() { fake.FIRCNotSelected, fake.FIRCEngineUnknown = false, false }, true},
		{"sing-box", func() { fake.FIRCNotSelected, fake.FIRCEngineUnknown = true, false }, false},
		// Not known yet: the default set, not a guess.
		{"unknown", func() { fake.FIRCNotSelected, fake.FIRCEngineUnknown = false, true }, false},
	} {
		state.set()
		got := listed()
		for _, name := range engineOnly[state.awgmRoute] {
			if !got[name] {
				t.Errorf("%s: %s is not listed", state.name, name)
			}
		}
		for _, name := range engineOnly[!state.awgmRoute] {
			if got[name] {
				t.Errorf("%s: %s is listed", state.name, name)
			}
		}
		if len(got) != len(mcpsrv.CoreTools(state.awgmRoute))+4 {
			t.Errorf("%s: %d tools listed", state.name, len(got))
		}
	}
	// With AWGM Route selected get_singbox_router_status is no longer
	// listed; it still runs, under its own name and through the proxy.
	fake.FIRCNotSelected, fake.FIRCEngineUnknown = false, false
	if res, _ := callTool(t, s, "get_singbox_router_status", nil); res.IsError {
		t.Fatalf("an unlisted core tool by its own name: %s", toolText(res))
	}
	if res, _ := proxied(t, s, mcpsrv.ToolCallRead, "get_singbox_router_status", nil); res.IsError {
		t.Fatalf("an unlisted core tool through the proxy: %s", toolText(res))
	}
}

func TestCompact_ListsCoreAndMetaToolsWithinBudget(t *testing.T) {
	for _, awgmRoute := range []bool{true, false} {
		t.Run(map[bool]string{true: "AWGM Route", false: "default"}[awgmRoute], func(t *testing.T) {
			compactListWithinBudget(t, awgmRoute)
		})
	}
}

func compactListWithinBudget(t *testing.T, awgmRoute bool) {
	s, fake := compactSession(t, nil)
	fake.FIRCNotSelected = !awgmRoute
	byName, names := listNames(t, s)

	want := append([]string{mcpsrv.ToolDescribe}, callTools...)
	want = append(want, mcpsrv.CoreTools(awgmRoute)...)
	sort.Strings(want)
	if strings.Join(names, " ") != strings.Join(want, " ") {
		t.Fatalf("listed tools\n got %v\nwant %v", names, want)
	}
	for name, tool := range byName {
		if tool.Annotations == nil {
			t.Errorf("%s has no annotations", name)
		}
		if tool.OutputSchema != nil {
			t.Errorf("%s carries an output schema: they are over half of the full catalogue", name)
		}
	}
	if a := byName[mcpsrv.ToolCallRead].Annotations; !a.ReadOnlyHint {
		t.Errorf("%s must be annotated read-only, hosts auto-approve on it", mcpsrv.ToolCallRead)
	}
	if a := byName[mcpsrv.ToolCallChange].Annotations; a.ReadOnlyHint || a.DestructiveHint == nil || *a.DestructiveHint {
		t.Errorf("%s must be a non-destructive write", mcpsrv.ToolCallChange)
	}
	if a := byName[mcpsrv.ToolCallSensitive].Annotations; a.ReadOnlyHint || a.DestructiveHint == nil || !*a.DestructiveHint {
		t.Errorf("%s must be annotated destructive, hosts ask the user on it", mcpsrv.ToolCallSensitive)
	}

	res, err := s.ListTools(context.Background(), nil)
	if err != nil {
		t.Fatal(err)
	}
	raw, err := json.Marshal(res.Tools)
	if err != nil {
		t.Fatal(err)
	}
	if len(raw) > compactListBudget {
		t.Fatalf("compact tools/list is %d bytes, budget is %d", len(raw), compactListBudget)
	}
	t.Logf("compact tools/list: %d bytes for %d tools", len(raw), len(names))
}

// Every registered tool must be named in exactly one call_* description:
// that list is the only index the model has. A tool in none is
// unreachable, a tool in two has an ambiguous approval tier.
func TestCompact_EveryToolIsIndexedUnderExactlyOneTier(t *testing.T) {
	full, _ := newTestSession(t)
	_, all := listNames(t, full)

	s, _ := compactSession(t, nil)
	byName, _ := listNames(t, s)
	seen := map[string]string{}
	for _, via := range callTools {
		desc := byName[via].Description
		i := strings.LastIndex(desc, ": ")
		if i < 0 {
			t.Fatalf("%s description has no tool list: %q", via, desc)
		}
		for _, name := range strings.Fields(desc[i+2:]) {
			if prev, dup := seen[name]; dup {
				t.Errorf("%s is listed under both %s and %s", name, prev, via)
			}
			seen[name] = via
		}
	}
	for _, name := range all {
		if seen[name] == "" {
			t.Errorf("%s is not listed under any call_* tool", name)
		}
	}
	if len(seen) != len(all) {
		t.Errorf("call_* tools index %d names, the server registers %d", len(seen), len(all))
	}

	// The tier is a safety property for these, not just bookkeeping.
	for name, via := range map[string]string{
		"list_access_policies":    mcpsrv.ToolCallRead,
		"control_tunnel":          mcpsrv.ToolCallChange,
		"delete_access_policy":    mcpsrv.ToolCallSensitive,
		"export_tunnel_config":    mcpsrv.ToolCallSensitive, // a read, but it hands out a private key
		"get_server_peer_config":  mcpsrv.ToolCallSensitive,
		"get_singbox_user_config": mcpsrv.ToolCallSensitive,
	} {
		if seen[name] != via {
			t.Errorf("%s is indexed under %q, want %s", name, seen[name], via)
		}
	}
}

func TestCompact_ProxiedCallRunsTheRealTool(t *testing.T) {
	s, _ := compactSession(t, nil)

	res, out := proxied(t, s, mcpsrv.ToolCallRead, "get_tunnel", map[string]any{"tunnelId": "tn-1"})
	if res.IsError {
		t.Fatalf("get_tunnel through %s: %s", mcpsrv.ToolCallRead, toolText(res))
	}
	_, direct := callTool(t, s, "get_tunnel", map[string]any{"tunnelId": "tn-1"})
	a, _ := json.Marshal(out)
	b, _ := json.Marshal(direct)
	if string(a) != string(b) || len(out) == 0 {
		t.Fatalf("proxied result differs from the direct one\nproxied %s\n direct %s", a, b)
	}

	// A tool with no arguments must not need an "arguments" field.
	res, _ = proxied(t, s, mcpsrv.ToolCallRead, "list_access_policies", nil)
	if res.IsError {
		t.Fatalf("list_access_policies without arguments: %s", toolText(res))
	}

	res, _ = proxied(t, s, mcpsrv.ToolCallChange, "update_access_policy", map[string]any{"policy": "Policy0", "description": "Renamed"})
	if res.IsError {
		t.Fatalf("update_access_policy through %s: %s", mcpsrv.ToolCallChange, toolText(res))
	}
	if d := policy0Description(t, s); d != "Renamed" {
		t.Fatalf("the proxied write did not reach the router: description %q", d)
	}
}

func TestCompact_WrongTierIsRefusedAndNothingRuns(t *testing.T) {
	s, _ := compactSession(t, nil)

	for _, via := range []string{mcpsrv.ToolCallRead, mcpsrv.ToolCallChange} {
		res, _ := proxied(t, s, via, "delete_access_policy", map[string]any{"policy": "Policy0"})
		if !res.IsError {
			t.Fatalf("delete_access_policy ran through %s", via)
		}
		if text := toolText(res); !strings.Contains(text, mcpsrv.ToolCallSensitive) || !strings.Contains(text, "Nothing was run") {
			t.Errorf("refusal through %s does not name the right tool: %q", via, text)
		}
	}
	if d := policy0Description(t, s); d == "" {
		t.Fatal("the policy is gone after refused removals")
	}

	res, _ := proxied(t, s, mcpsrv.ToolCallRead, "export_tunnel_config", map[string]any{"tunnelId": "tn-1"})
	if !res.IsError || !strings.Contains(toolText(res), mcpsrv.ToolCallSensitive) {
		t.Fatalf("a credential export went through %s: %q", mcpsrv.ToolCallRead, toolText(res))
	}
	// Downgrading is refused too: an approval for a destructive call must
	// not be spent on something else than what the host showed the user.
	res, _ = proxied(t, s, mcpsrv.ToolCallSensitive, "list_tunnels", nil)
	if !res.IsError || !strings.Contains(toolText(res), mcpsrv.ToolCallRead) {
		t.Fatalf("a read went through %s: %q", mcpsrv.ToolCallSensitive, toolText(res))
	}
}

func TestCompact_ReadOnlyKeyStillCannotWriteThroughTheProxies(t *testing.T) {
	ro := true
	s, _ := compactSession(t, &ro)

	if res, _ := proxied(t, s, mcpsrv.ToolCallRead, "get_tunnel", map[string]any{"tunnelId": "tn-1"}); res.IsError {
		t.Fatalf("a read-only key must still read through the proxy: %s", toolText(res))
	}
	res, _ := proxied(t, s, mcpsrv.ToolCallChange, "update_access_policy", map[string]any{"policy": "Policy0", "description": "Renamed"})
	if !res.IsError || !strings.Contains(toolText(res), "read-only") {
		t.Fatalf("a read-only key wrote through the proxy: %q", toolText(res))
	}
	if d := policy0Description(t, s); d != "Amsterdam only" {
		t.Fatalf("the refused write was applied: description %q", d)
	}
	res, _ = proxied(t, s, mcpsrv.ToolCallSensitive, "delete_access_policy", map[string]any{"policy": "Policy0"})
	if !res.IsError || !strings.Contains(toolText(res), "read-only") {
		t.Fatalf("a read-only key removed a policy through the proxy: %q", toolText(res))
	}
	res, _ = proxied(t, s, mcpsrv.ToolCallSensitive, "export_tunnel_config", map[string]any{"tunnelId": "tn-1"})
	if !res.IsError || !strings.Contains(toolText(res), "credentials") {
		t.Fatalf("a read-only key exported credentials through the proxy: %q", toolText(res))
	}
}

func TestCompact_DescribeToolReturnsInputSchemaAndTier(t *testing.T) {
	s, _ := compactSession(t, nil)

	res, _ := callTool(t, s, mcpsrv.ToolDescribe, map[string]any{"names": []string{"delete_access_policy", "get_tunnel", "no_such_tool"}})
	if res.IsError {
		t.Fatalf("describe_tool: %s", toolText(res))
	}
	var out struct {
		Tools []struct {
			Name        string         `json:"name"`
			CallWith    string         `json:"callWith"`
			Description string         `json:"description"`
			InputSchema map[string]any `json:"inputSchema"`
			Output      any            `json:"outputSchema"`
		} `json:"tools"`
		Unknown []string `json:"unknown"`
	}
	if err := json.Unmarshal([]byte(toolText(res)), &out); err != nil {
		t.Fatalf("describe_tool text is not JSON: %v\n%s", err, toolText(res))
	}
	if len(out.Tools) != 2 || out.Tools[0].Name != "delete_access_policy" || out.Tools[1].Name != "get_tunnel" {
		t.Fatalf("tools = %+v", out.Tools)
	}
	if out.Tools[0].CallWith != mcpsrv.ToolCallSensitive || out.Tools[1].CallWith != mcpsrv.ToolCallRead {
		t.Errorf("callWith = %s, %s", out.Tools[0].CallWith, out.Tools[1].CallWith)
	}
	for _, tool := range out.Tools {
		if tool.Description == "" || tool.InputSchema["properties"] == nil {
			t.Errorf("%s: description or input schema is missing", tool.Name)
		}
		if tool.Output != nil {
			t.Errorf("%s: describe_tool returned the output schema", tool.Name)
		}
	}
	if len(out.Unknown) != 1 || out.Unknown[0] != "no_such_tool" {
		t.Errorf("unknown = %v", out.Unknown)
	}

	many := make([]string, mcpsrv.MaxDescribeTools+1)
	for i := range many {
		many[i] = "get_tunnel"
	}
	if res, _ := callTool(t, s, mcpsrv.ToolDescribe, map[string]any{"names": many}); !res.IsError {
		t.Fatalf("describe_tool accepted %d names", len(many))
	}
	if res, _ := callTool(t, s, mcpsrv.ToolDescribe, map[string]any{}); !res.IsError {
		t.Fatal("describe_tool accepted no names")
	}
}

// wireTap хранит тело последнего ответа как оно пришло по сети: resultType
// из CallToolResult SDK наружу не отдаёт. legacy отвечает 404 на
// server/discover — клиент SDK откатывается на прежний протокол.
type wireTap struct {
	legacy bool
	last   []byte
}

func (w *wireTap) RoundTrip(r *http.Request) (*http.Response, error) {
	if w.legacy && r.Header.Get("Mcp-Method") == "server/discover" {
		return &http.Response{StatusCode: http.StatusNotFound, Body: http.NoBody, Header: http.Header{}, Request: r}, nil
	}
	res, err := http.DefaultTransport.RoundTrip(r)
	if err != nil {
		return nil, err
	}
	body, err := io.ReadAll(res.Body)
	_ = res.Body.Close()
	if err != nil {
		return nil, err
	}
	res.Body = io.NopCloser(bytes.NewReader(body))
	// Ответ приходит событием SSE: полезная нагрузка — в строке data.
	if _, data, ok := bytes.Cut(body, []byte("data: ")); ok {
		body, _, _ = bytes.Cut(data, []byte("\n"))
	}
	w.last = body
	return res, nil
}

// Ответы, которые каталог собирает сам, минуют сервер SDK, а поле resultType
// ставит он: клиенту 2026-07-28 оно обязательно, прежним версиям не шлётся
// (#1456). Образец — ответ настоящего инструмента в той же сессии.
func TestCompact_ResultTypeMatchesTheServer(t *testing.T) {
	for version, want := range map[string]string{"2026-07-28": "complete", "2025-11-25": ""} {
		t.Run(version, func(t *testing.T) {
			wire := &wireTap{legacy: want == ""}
			s, _ := compactSessionVia(t, nil, wire)
			if got := s.InitializeResult().ProtocolVersion; got != version {
				t.Fatalf("версия протокола %s, ждали %s", got, version)
			}
			for name, args := range map[string]map[string]any{
				"list_tunnels":           nil,
				mcpsrv.ToolDescribe:      {"names": []string{"get_tunnel"}},
				mcpsrv.ToolCallRead:      {"name": "no_such_tool"},
				mcpsrv.ToolCallChange:    {"name": "list_tunnels"},
				mcpsrv.ToolCallSensitive: {},
			} {
				callTool(t, s, name, args)
				var reply struct {
					Result struct {
						ResultType string `json:"resultType"`
					} `json:"result"`
				}
				if err := json.Unmarshal(wire.last, &reply); err != nil {
					t.Fatalf("%s: %v\n%s", name, err, wire.last)
				}
				if reply.Result.ResultType != want {
					t.Errorf("%s: resultType = %q, ждали %q", name, reply.Result.ResultType, want)
				}
			}
		})
	}
}

// Отказ по ключу только для чтения тоже собирает не сервер SDK (#1456).
func TestScope_RefusalCarriesResultType(t *testing.T) {
	wire := &wireTap{}
	readOnly := true
	s, _ := compactSessionVia(t, &readOnly, wire)
	for via, inner := range map[string]string{
		mcpsrv.ToolCallChange:    "control_tunnel",
		mcpsrv.ToolCallSensitive: "export_tunnel_config",
	} {
		if res, _ := proxied(t, s, via, inner, map[string]any{}); !res.IsError {
			t.Fatalf("%s прошёл с ключом только для чтения", inner)
		}
		if !bytes.Contains(wire.last, []byte(`"resultType":"complete"`)) {
			t.Errorf("%s: отказ без resultType: %s", inner, wire.last)
		}
	}
}

// A model may skip describe_tool and guess the arguments. When the guess
// fails validation the answer carries the schema, so the retry costs one
// round trip to the router instead of two.
func TestCompact_ValidationFailureReturnsTheInputSchema(t *testing.T) {
	s, _ := compactSession(t, nil)

	res, _ := proxied(t, s, mcpsrv.ToolCallRead, "get_tunnel", map[string]any{"tunnelId": 5})
	if !res.IsError {
		t.Fatal("a numeric tunnelId passed validation")
	}
	var texts []string
	for _, c := range res.Content {
		if tc, ok := c.(*sdk.TextContent); ok {
			texts = append(texts, tc.Text)
		}
	}
	all := strings.Join(texts, "\n")
	if !strings.Contains(all, `"properties"`) || !strings.Contains(all, "tunnel id from list_tunnels") {
		t.Fatalf("the validation error does not carry the input schema: %q", all)
	}

	// An error from the tool itself is not a schema problem: no schema.
	res, _ = proxied(t, s, mcpsrv.ToolCallRead, "get_tunnel", map[string]any{"tunnelId": "no-such"})
	if !res.IsError {
		t.Fatal("an unknown tunnel was found")
	}
	if len(res.Content) != 1 || strings.Contains(toolText(res), `"properties"`) {
		t.Fatalf("a tool error carries the schema: %q", toolText(res))
	}
}

func TestCompact_BadProxyRequestsAreRefused(t *testing.T) {
	s, _ := compactSession(t, nil)

	res, _ := proxied(t, s, mcpsrv.ToolCallRead, "no_such_tool", nil)
	if !res.IsError || !strings.Contains(toolText(res), "no_such_tool") {
		t.Fatalf("unknown inner tool: %q", toolText(res))
	}
	for _, inner := range append([]string{mcpsrv.ToolDescribe}, callTools...) {
		if res, _ := proxied(t, s, mcpsrv.ToolCallRead, inner, nil); !res.IsError {
			t.Fatalf("%s was called through a proxy", inner)
		}
	}
	if res, _ := callTool(t, s, mcpsrv.ToolCallRead, map[string]any{}); !res.IsError {
		t.Fatal("a proxy call without a name succeeded")
	}
	if res, _ := callTool(t, s, mcpsrv.ToolCallRead, map[string]any{"name": "get_tunnel", "arguments": "tn-1"}); !res.IsError {
		t.Fatal("non-object arguments were accepted")
	}
}

// Unlisted is not removed: a script or a saved prompt that calls a tool
// by its own name keeps working.
func TestCompact_UnlistedToolIsStillCallableByName(t *testing.T) {
	s, _ := compactSession(t, nil)
	res, out := callTool(t, s, "get_tunnel", map[string]any{"tunnelId": "tn-1"})
	if res.IsError || len(out) == 0 {
		t.Fatalf("direct get_tunnel: %s", toolText(res))
	}
}

func TestCompact_InstructionsExplainTheCatalogue(t *testing.T) {
	s, _ := compactSession(t, nil)
	got := s.InitializeResult().Instructions
	for _, want := range append([]string{mcpsrv.ToolDescribe}, callTools...) {
		if !strings.Contains(got, want) {
			t.Errorf("instructions do not mention %s", want)
		}
	}
	if !strings.Contains(got, "list_tunnels") {
		t.Error("the server's own instructions were lost")
	}
}

// policy0Description reads Policy0 through the read proxy; "" when it is
// gone.
func policy0Description(t *testing.T, s *sdk.ClientSession) string {
	t.Helper()
	_, out := proxied(t, s, mcpsrv.ToolCallRead, "list_access_policies", nil)
	policies, _ := out["policies"].([]any)
	for _, p := range policies {
		if m := p.(map[string]any); m["name"] == "Policy0" {
			d, _ := m["description"].(string)
			return d
		}
	}
	return ""
}
