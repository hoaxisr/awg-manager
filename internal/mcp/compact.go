package mcp

import (
	"context"
	"encoding/json"
	"fmt"
	"sort"
	"strings"
	"sync"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// The compact catalogue.
//
// The server registers over a hundred tools, and their schemas come to
// ~207 KB of tools/list — some 55k tokens a host loads into the model's
// context before the first question, and 207 KB the router marshals for
// every client that connects. CompactTools lists a dozen instead: the
// few tools nearly every session starts with, plus four meta tools that
// reach the rest by name.
//
//	describe_tool        description and input schema of named tools
//	call_read_tool       runs a tool that changes nothing
//	call_change_tool     runs a reversible write
//	call_sensitive_tool  runs a destructive write or a credential export
//
// Three call tools rather than one, because a host decides whether to
// ask the user from the annotations of the tool it sees. One catch-all
// would be either always asked about or never; three keep the tiers the
// real tools are annotated with.
//
// Nothing is registered twice and nothing is copied: the meta tools are
// answered by a receiving middleware that rewrites a call_* request into
// a call of the real tool and passes it on. Validation, output shaping
// and redaction are therefore the real tool's own.
const (
	ToolDescribe      = "describe_tool"
	ToolCallRead      = "call_read_tool"
	ToolCallChange    = "call_change_tool"
	ToolCallSensitive = "call_sensitive_tool"
)

// MaxDescribeTools caps one describe_tool call. Several names at once
// save round trips to the router; the cap keeps one answer from growing
// back into the catalogue it replaces.
const MaxDescribeTools = 8

// Core tools stay listed under their own names: the reads a session
// almost always opens with. Each one costs context in every session, so
// the lists are short on purpose — TestCompact_ListsCoreAndMetaToolsWithinBudget
// holds the total. Only read-only tools belong here.
//
// The router runs one routing engine, and the two slots that belong to
// the engine follow it: on an AWGM Route router the sing-box router's
// status and the firmware's domain lists answer nothing, while a group's
// rules and the daemon's decisions are what every routing question needs.
var (
	coreTools = []string{
		"get_system_status",
		"list_tunnels",
		"list_routing_targets",
		"list_dns_routes",
		"explain_route",
		"get_singbox_router_status",
		"get_firc_status",
		"get_logs",
	}
	coreToolsAWGMRoute = []string{
		"get_system_status",
		"list_tunnels",
		"list_routing_targets",
		"explain_route",
		"get_firc_status",
		"get_firc_group",
		"get_firc_events",
		"get_logs",
	}
)

// CoreTools returns the names listed directly by the compact catalogue:
// with awgmRoute, the list served while AWGM Route is the selected engine.
func CoreTools(awgmRoute bool) []string {
	if awgmRoute {
		return append([]string(nil), coreToolsAWGMRoute...)
	}
	return append([]string(nil), coreTools...)
}

// EngineFunc reports whether AWGM Route is the selected routing engine;
// known is false until settings were read. It is asked on every
// tools/list, so it must be a memory read (Deps.FIRCSelected is).
type EngineFunc func(ctx context.Context) (awgmRoute, known bool)

// compactInstructions is appended to the server's instructions: without
// it a model sees a dozen tools and concludes that is all there is.
const compactInstructions = " Only the most used tools are listed directly. Every other tool named here or in the descriptions of " +
	ToolCallRead + ", " + ToolCallChange + " and " + ToolCallSensitive + " is run through the one of those three that names it; " +
	ToolDescribe + " returns a tool's description and arguments first."

// tierOf picks the call_* tool a real tool runs through. A credential
// export is a read by its annotation and sensitive here: a user who lets
// the host run reads without asking has not agreed to hand out private
// keys. A tool without annotations is treated as the worst case.
func tierOf(t *mcp.Tool) string {
	a := t.Annotations
	switch {
	case a == nil, credentialTools[t.Name]:
		return ToolCallSensitive
	case a.ReadOnlyHint:
		return ToolCallRead
	case a.DestructiveHint == nil || *a.DestructiveHint:
		// The protocol's default for an absent hint is "destructive".
		return ToolCallSensitive
	default:
		return ToolCallChange
	}
}

// compactCatalogue is built once from the server's own tools/list. It
// holds pointers to the registered tools, not copies of their schemas.
type compactCatalogue struct {
	byName map[string]*mcp.Tool
	tier   map[string]string
	// listed and listedAWGMRoute differ in their core tools only; the
	// meta tools are the same four pointers in both.
	listed          []*mcp.Tool
	listedAWGMRoute []*mcp.Tool
}

func buildCompactCatalogue(all []*mcp.Tool) *compactCatalogue {
	c := &compactCatalogue{byName: make(map[string]*mcp.Tool, len(all)), tier: make(map[string]string, len(all))}
	names := map[string][]string{}
	for _, t := range all {
		c.byName[t.Name] = t
		via := tierOf(t)
		c.tier[t.Name] = via
		names[via] = append(names[via], t.Name)
	}
	index := func(via string) string {
		sort.Strings(names[via])
		return strings.Join(names[via], " ")
	}
	// Output schemas are over half of the full catalogue and tell the
	// model little the description does not. The copy is shallow: the
	// input schema stays shared with the registered tool. A tool in both
	// lists is copied once.
	slim := map[string]*mcp.Tool{}
	core := func(names []string) []*mcp.Tool {
		var out []*mcp.Tool
		for _, name := range names {
			t, ok := c.byName[name]
			if !ok {
				continue
			}
			if slim[name] == nil {
				listed := *t
				listed.OutputSchema = nil
				slim[name] = &listed
			}
			out = append(out, slim[name])
		}
		return out
	}
	meta := []*mcp.Tool{
		{
			Name: ToolDescribe,
			Description: "Description and arguments of tools that are not listed directly. Their names are in the descriptions of " +
				ToolCallRead + ", " + ToolCallChange + " and " + ToolCallSensitive + ". Ask for several names in one call.",
			Annotations: readOnly("Describe tools"),
			InputSchema: map[string]any{
				"type": "object",
				"properties": map[string]any{
					"names": map[string]any{
						"type": "array", "items": map[string]any{"type": "string"}, "minItems": 1, "maxItems": MaxDescribeTools,
						"description": "tool names",
					},
				},
				"required":             []string{"names"},
				"additionalProperties": false,
			},
		},
		callTool(ToolCallRead, readOnly("Run a read-only tool"),
			"Run a tool that changes nothing on the router. Get its arguments from "+ToolDescribe+" first. Tools: "+index(ToolCallRead)),
		callTool(ToolCallChange, safeWrite("Run a tool that changes the router", false),
			"Run a tool that changes the router's configuration or state in a reversible way. Get its arguments from "+ToolDescribe+" first. Tools: "+index(ToolCallChange)),
		callTool(ToolCallSensitive, destructiveWrite("Run a destructive or credential tool", false),
			"Run a tool that destroys data the tools cannot restore (remove_*, delete_*, discard_*), or one that returns credentials such as private keys. "+
				"Call it only when the user asked for exactly that. Get its arguments from "+ToolDescribe+" first. Tools: "+index(ToolCallSensitive)),
	}
	c.listed = append(core(coreTools), meta...)
	c.listedAWGMRoute = append(core(coreToolsAWGMRoute), meta...)
	return c
}

func callTool(name string, ann *mcp.ToolAnnotations, description string) *mcp.Tool {
	return &mcp.Tool{
		Name:        name,
		Description: description,
		Annotations: ann,
		InputSchema: map[string]any{
			"type": "object",
			"properties": map[string]any{
				"name":      map[string]any{"type": "string", "description": "name of the tool to run, from this tool's list"},
				"arguments": map[string]any{"type": "object", "description": "the tool's own arguments; omit when it takes none"},
			},
			"required":             []string{"name"},
			"additionalProperties": false,
		},
	}
}

// CompactTools replaces the server's tool list with the compact
// catalogue and serves its meta tools. Every real tool stays callable
// under its own name; it is only no longer listed.
//
// Add it LAST, after CallDeadline, RequireWriteScope and any logging:
// the last middleware added runs first, and it has to, because the
// others must see the real tool's name, not call_change_tool. Added
// earlier it fails closed rather than open — a read-only key is then
// refused every proxied call, reads included.
//
// engine picks which core tools are listed; nil, or a selection not known
// yet, lists the default set. A client that listed tools before the
// engine was switched loses nothing: every tool stays callable under its
// own name and through call_*, listed or not.
func CompactTools(engine EngineFunc) mcp.Middleware {
	return func(next mcp.MethodHandler) mcp.MethodHandler {
		// Not sync.Once, for lazyHandler's reason: a failed build must be
		// retried by the next request, not remembered as done.
		var (
			mu  sync.Mutex
			cat *compactCatalogue
		)
		catalogue := func(ctx context.Context, session *mcp.ServerSession) (*compactCatalogue, error) {
			mu.Lock()
			defer mu.Unlock()
			if cat != nil {
				return cat, nil
			}
			var all []*mcp.Tool
			params := &mcp.ListToolsParams{}
			for {
				res, err := next(ctx, "tools/list", &mcp.ListToolsRequest{Session: session, Params: params})
				if err != nil {
					return nil, err
				}
				page, ok := res.(*mcp.ListToolsResult)
				if !ok {
					return nil, fmt.Errorf("tools/list returned %T", res)
				}
				all = append(all, page.Tools...)
				if page.NextCursor == "" {
					break
				}
				params = &mcp.ListToolsParams{Cursor: page.NextCursor}
			}
			cat = buildCompactCatalogue(all)
			return cat, nil
		}

		return func(ctx context.Context, method string, req mcp.Request) (mcp.Result, error) {
			switch method {
			case "initialize", "server/discover":
				res, err := next(ctx, method, req)
				switch r := res.(type) {
				case *mcp.InitializeResult:
					if err == nil && r != nil {
						r.Instructions += compactInstructions
					}
				case *mcp.DiscoverResult:
					if err == nil && r != nil {
						r.Instructions += compactInstructions
					}
				}
				return res, err

			case "tools/list":
				session, _ := req.GetSession().(*mcp.ServerSession)
				c, err := catalogue(ctx, session)
				if err != nil {
					return nil, err
				}
				// The server's own answer carries the protocol defaults
				// (caching hints); only its tools are swapped. The compact
				// list is one page whatever cursor was asked for.
				res, err := next(ctx, method, &mcp.ListToolsRequest{Session: session, Params: &mcp.ListToolsParams{}})
				if err != nil {
					return nil, err
				}
				list, ok := res.(*mcp.ListToolsResult)
				if !ok {
					return nil, fmt.Errorf("tools/list returned %T", res)
				}
				list.Tools = c.listed
				if engine != nil {
					if awgmRoute, known := engine(ctx); known && awgmRoute {
						list.Tools = c.listedAWGMRoute
					}
				}
				list.NextCursor = ""
				return list, nil

			case "tools/call":
				call, ok := req.(*mcp.CallToolRequest)
				if !ok || call.Params == nil {
					return next(ctx, method, req)
				}
				switch call.Params.Name {
				case ToolDescribe:
					c, err := catalogue(ctx, call.Session)
					if err != nil {
						return nil, err
					}
					return describeTools(call.Session, c, call.Params.Arguments), nil
				case ToolCallRead, ToolCallChange, ToolCallSensitive:
					c, err := catalogue(ctx, call.Session)
					if err != nil {
						return nil, err
					}
					return proxyCall(ctx, next, c, call)
				}
			}
			return next(ctx, method, req)
		}
	}
}

func compactError(session *mcp.ServerSession, format string, args ...any) *mcp.CallToolResult {
	res := compactText(session, fmt.Sprintf(format, args...))
	res.IsError = true
	return res
}

// compactText is an answer the catalogue gives itself, past the SDK's
// server. That server is what stamps resultType, which clients on the
// 2026-07-28 protocol require and older ones do not get (#1456). The SDK
// keeps the field private; decoding the result is the one way to set it.
func compactText(session *mcp.ServerSession, text string) *mcp.CallToolResult {
	res := &mcp.CallToolResult{}
	if p := session.InitializeParams(); p == nil || p.ProtocolVersion >= "2026-07-28" {
		_ = json.Unmarshal([]byte(`{"resultType":"complete"}`), res)
	}
	res.Content = []mcp.Content{&mcp.TextContent{Text: text}}
	return res
}

type describedTool struct {
	Name        string `json:"name"`
	CallWith    string `json:"callWith"`
	Description string `json:"description"`
	InputSchema any    `json:"inputSchema"`
}

// describeTools answers describe_tool. The answer is text only: a
// structured copy beside it would put every schema on the wire twice.
func describeTools(session *mcp.ServerSession, c *compactCatalogue, raw json.RawMessage) *mcp.CallToolResult {
	var in struct {
		Names []string `json:"names"`
	}
	if err := json.Unmarshal(raw, &in); err != nil || len(in.Names) == 0 {
		return compactError(session, "%s needs \"names\": a list of tool names from the descriptions of %s, %s and %s.",
			ToolDescribe, ToolCallRead, ToolCallChange, ToolCallSensitive)
	}
	if len(in.Names) > MaxDescribeTools {
		return compactError(session, "%s takes at most %d names per call, got %d.", ToolDescribe, MaxDescribeTools, len(in.Names))
	}
	out := struct {
		Tools   []describedTool `json:"tools"`
		Unknown []string        `json:"unknown,omitempty"`
	}{Tools: []describedTool{}}
	for _, name := range in.Names {
		t, ok := c.byName[name]
		if !ok {
			out.Unknown = append(out.Unknown, name)
			continue
		}
		out.Tools = append(out.Tools, describedTool{Name: name, CallWith: c.tier[name], Description: t.Description, InputSchema: t.InputSchema})
	}
	text, err := json.Marshal(out)
	if err != nil {
		return compactError(session, "%s could not encode the answer.", ToolDescribe)
	}
	return compactText(session, string(text))
}

// proxyCall turns a call_* request into a call of the real tool. The
// request is rewritten in place and handed to next, so the deadline, the
// read-only scope and the journal all act on the real tool's name.
func proxyCall(ctx context.Context, next mcp.MethodHandler, c *compactCatalogue, call *mcp.CallToolRequest) (mcp.Result, error) {
	session, via := call.Session, call.Params.Name
	var in struct {
		Name      string          `json:"name"`
		Arguments json.RawMessage `json:"arguments"`
	}
	if err := json.Unmarshal(call.Params.Arguments, &in); err != nil || in.Name == "" {
		return compactError(session, "%s needs \"name\" (a tool from its list) and, when the tool takes any, \"arguments\" (an object). Nothing was run.", via), nil
	}
	tool, ok := c.byName[in.Name]
	if !ok {
		return compactError(session, "There is no tool %q. The names are in the descriptions of %s, %s and %s. Nothing was run.",
			in.Name, ToolCallRead, ToolCallChange, ToolCallSensitive), nil
	}
	// Exact tier, both ways. Up: a write must not run on an approval the
	// host gave for a read. Down: what the host showed the user as a
	// destructive call must not turn out to be something else.
	if want := c.tier[in.Name]; want != via {
		return compactError(session, "Tool %q runs through %s, not %s. Nothing was run.", in.Name, want, via), nil
	}
	args := in.Arguments
	switch {
	case len(args) == 0, string(args) == "null":
		args = nil
	case args[0] != '{':
		return compactError(session, "\"arguments\" of %s must be an object with the arguments of %q. Nothing was run.", via, in.Name), nil
	}
	call.Params.Name = in.Name
	call.Params.Arguments = args

	res, err := next(ctx, "tools/call", call)
	if r, ok := res.(*mcp.CallToolResult); ok && err == nil && r != nil && r.IsError && isArgumentError(r) {
		// The model guessed the arguments instead of asking describe_tool.
		// Hand it the schema with the refusal: one retry, not two trips.
		if schema, merr := json.Marshal(tool.InputSchema); merr == nil {
			r.Content = append(r.Content, &mcp.TextContent{Text: "Nothing was run. Arguments of " + in.Name + ": " + string(schema)})
		}
	}
	return res, err
}

// isArgumentError recognises the SDK's refusal of arguments that do not
// fit the input schema (go-sdk mcp.AddTool, "validating \"arguments\"").
// It is matched by text because the SDK reports it no other way;
// TestCompact_ValidationFailureReturnsTheInputSchema fails if an SDK
// update rewords it.
func isArgumentError(r *mcp.CallToolResult) bool {
	if len(r.Content) == 0 {
		return false
	}
	tc, ok := r.Content[0].(*mcp.TextContent)
	return ok && strings.HasPrefix(tc.Text, `validating "arguments"`)
}
