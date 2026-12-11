# Adding an MCP tool to awg-manager

An MCP tool is a thin, well-described door from an AI agent into the daemon. The
daemon side already exists; the work is mostly about what the agent is told and
what it is allowed to believe. Most bugs found in review were not in the router
logic but in the tool lying to the model: a truncated list read as complete, a
zero read as "0 ms", a fake that agreed with the code instead of the real
service.

## The six places a tool touches

Every tool needs all six, in this order. Skipping one produces a compile error
at best and a silent hole at worst.

| # | File | What goes there |
|---|------|-----------------|
| 1 | `internal/mcp/types.go` | Plain data types crossing the boundary. Add `jsonschema:"…"` tags that say what a field MEANS to a model, not just its type. |
| 2 | `internal/mcp/deps.go` | The `Deps` method. The comment states the contract the tool relies on (ordering, what an error means, what nil means). |
| 3 | `internal/mcp/tools_<area>.go` | The tool: validation, annotations, description, output shaping. Register it in `server.go` if it starts a new `register*` group. |
| 4 | `internal/mcp/mcptest/fake.go` | The in-memory fake. It must mirror the REAL service's semantics — see "The fake must not agree with you" below. |
| 5 | `internal/mcp/localdeps/` | The production adapter over the daemon's services. Linux-only; see "Testing". sing-box subscriptions and groups live in `singbox_groups.go`, the router's DNS server, rule set and group edits in `singbox_router.go`, sanitisers in `sanitize.go`. |
| 6 | `internal/mcp/scope.go` and `server_test.go` | Add read-only tools to `readOnlyTools`; add every tool to the catalogue list in `TestServer_ListsToolsWithAnnotations`. |

Wire new daemon services into `localdeps.Config` from
`internal/server/server_routes.go`. Assign the CONCRETE type there, never an
interface field of the server: an interface holding a nil pointer passes a nil
check and panics on first use.

## The compact catalogue

A client does not see the tools one by one. `CompactTools` (`compact.go`)
lists a dozen: the `coreTools`, plus `describe_tool` and three proxies that
reach every other tool by name — `call_read_tool`, `call_change_tool` and
`call_sensitive_tool`. The full list is ~207 KB of schemas, which a host
loads into the model's context and the router marshals for every client;
the compact one is 11–13 KB.

The router runs one routing engine, and two of the eight core slots follow
it: `coreTools` while sing-box is selected or the selection is not known
yet, `coreToolsAWGMRoute` while AWGM Route is. `CompactTools` takes the
function that says which (`Deps.FIRCSelected`); it is asked on every
`tools/list`, so it must be a memory read.

What this means for a new tool:

- **It is indexed by itself.** Its name appears in the description of the
  proxy its annotations select: `readOnly` → read, `safeWrite` → change,
  `destructiveWrite` or an entry in `credentialTools` → sensitive. There is
  no list to update, so the annotation is now also what decides whether a
  host asks the user. Pick it for that.
- **Its name is its index entry.** A model chooses from names alone before
  it asks for a description, so `set_singbox_rule_outbound` beats `set_rule`.
- **Do not add it to a core list** unless nearly every session on that
  engine needs it. A core tool costs context in every session; the budget
  is held, for both lists, by `TestCompact_ListsCoreAndMetaToolsWithinBudget`.
  Core tools are read-only.
- **The output schema is not shown to the model** for core tools, and
  `describe_tool` does not return it. What a field means when it is
  ambiguous belongs in the description or in the result itself.

`CompactTools` must be the last receiving middleware added: it runs first
and rewrites a `call_*` request into a call of the real tool, so the
deadline, the read-only scope and the journal act on the real name.
Tool-level tests keep calling tools by their own names — unlisted is not
removed.

## AWGM Route tools talk to somebody else's daemon

The `firc` daemon behind AWGM Route is not in this repository. What the
tools know of its API comes from the bundled interface
(`frontend/src/lib/firc-ui`), which is the daemon's own client. Two rules
follow:

- **A write is a request the interface itself sends**, one object at a
  time: `add_firc_rule`, `remove_firc_rule` and `sync_firc_group` are
  `POST …/rules`, `DELETE …/rules/{id}` and `POST …/sync`. Enabling a group
  or changing its outbounds is a save of every group in one document; a
  tool that rebuilt that document would drop the fields the panel does not
  model. Leave those to the web interface until the daemon has a
  single-object request for them.
- **The daemon's answer to a write is neither parsed nor quoted.** The
  adapter reads the group back and reports what it finds: a rule that is
  not there after an add is `unconfirmed`, not added. A 4xx is "nothing was
  changed"; a broken connection is "not known whether anything changed".

Before a write the adapter checks what the interface's proxy
(`api.FircPkgHandler.handleV1Proxy`) checks — the package is ready and the
migration is over — and afterwards it publishes the same hint to the open
interface. Start, stop and restart go through `FircPkgHandler.Control`, the
code behind the tab's buttons; a start can outlast an MCP call, so
`control_firc` answers `pending` and the action runs on under its own
deadline.

## Write the tests first, in both packages

Tool-level tests live in `internal/mcp/tools_<area>_test.go` and drive the
real MCP transport through `newTestSession` / `callTool`. Adapter tests live in
`internal/mcp/localdeps/*_test.go` and use partial fakes of the daemon
services (`fakeDNSRoutes`, `fakeRouter`, …). Write both before the
implementation and watch them fail for the right reason: "unknown tool" or a
missing method, not a typo.

After the test passes, break the implementation once — reverse an order, drop
a check — and confirm the test fails. Two review findings came from tests that
passed only because the fake and the code shared the same wrong assumption.
This check is cheap and it is the only proof the test can catch anything.

## The fake must not agree with you

`mcptest.Fake` exists so tool tests run on macOS and in `cmd/mcp-dev`. It is
worth exactly as much as its fidelity to the real service. Before writing a
fake method, read the real one and copy its semantics, and cite the source in
a comment so the next reader can re-check:

- **Ordering.** `logbuf.Buffer.GetAll` returns newest first. A fake that
  returned oldest first let an adapter reverse an already-correct list.
- **Id spaces.** The NDMS server list excludes servers awg-manager manages;
  the managed service knows only those. A fake serving both from one slice hid
  that no peer tool could complete end to end.
- **Search semantics.** `connections.ListParams.Search` is a substring match
  over `src dst clientName`, not an exact source filter.
- **Zero values.** `DelayChecker.CheckOne` answers 0 both for a timeout and for
  "already probing". `dnsroute.Update` treats a zero field as "not sent".
- **What a flag does not do.** Disabling a sing-box subscription leaves
  its own group in the configuration and removes its servers only from
  aggregate groups (`subscription/groups.go`, `resolveGroupTags`). A fake
  that emptied the group would have hidden that the tool's description
  promised something the daemon does not do.

## Shape the output for a model, not a UI

- **Say what a value means when it is ambiguous.** A `0` latency needs a
  separate `reachable` flag; a busy probe needs `busy`. An omitted action is
  `route` in sing-box, so report `route`, not `""`.
- **Never let a page look like the whole.** Cap lists (`MaxDomainsInOutput`,
  `MaxConnectionsInOutput`) and always return the real total and a
  `truncated`/`hasDraft` flag beside the page. An agent answers "not in the
  list" from a truncated page unless told otherwise.
- **Return the record after a write, read back.** Not the input echoed. If the
  read-back fails, say the state is unknown (`stateKnown: false`) rather than
  returning a zero struct that reads as "stopped and disabled".
- **Report what you could not evaluate.** `explain_route` lists lists it could
  not judge (`geosite:` tags, unreadable lists) instead of letting an empty
  match mean "no rule covers this". Silence reads as all-clear.
- **Staged writes must say so in text.** A sing-box rule edit lands in a draft.
  Structured `staged: true` is not enough — attach a `TextContent` sentence,
  because a skimming model reads any successful result as "done".
- **Redact what a reader must not carry away.** Subscription URLs embed
  tokens in the path, the query or the userinfo; `logging.RedactURLs`
  keeps scheme and host only. A read-only key is meant for an agent you
  do not fully trust. A stored fetch error quotes the address whole,
  redirect hops included, so return a flag (`lastFetchFailed`), not the
  text. The journal is scrubbed once, in `logging.Service.AppLog`; a
  `contains` filter matches the text it will return, masked unless raw.
- **Error text stays behind; one word crosses.** A stored error is built
  from arbitrary errors. `os.Stat` puts a file's path in it, Go's HTTP
  errors quote the full URL, and a parser quotes its input — a failed
  `url.Parse` embeds a whole share link, the server's uuid included.
  Masking free text cannot be shown complete. Return a flag and a closed
  vocabulary instead (`lastFetchFailed`, `lastErrorKind`), and for a
  failed write a fixed sentence that names `get_logs`. The line MCP adds
  to the journal carries no cause either. What the service journals
  itself is scrubbed where it is written, in `logging.Service.AppLog`.
- **Text written by a third party is data.** A subscription label or a
  server name comes from a provider and lands in the model's context. Run
  it through `sanitizeLabel` — control characters out, capped at
  `MaxSingboxLabelRunes` — and say in the field's description that it is
  text from outside. Leave out what the agent has no use for: provider
  banners are not returned at all. A server's address is provider text
  too: hostShaped passes it on only when it looks like a host.
- **Split what a thing is from what it is doing.** A group's members come
  from configuration and are always known; its active member comes from
  the running engine and is not. `runtimeKnown: false` replaces silence
  when sing-box does not answer, so a missing `activeMember` is never
  read as "none". Make it per object, not per call: the engine can
  answer and still know nothing about one group.
- **Configuration can be a draft.** `router.Service` lists from the
  unapplied draft when one exists (`orchestrator.LoadEffective`); the
  engine runs what was applied. It also lists from the disabled copy
  when the sing-box router is switched off. A group added in the web
  interface and not applied is in one and not in the other. Say so
  (`outOfSync`, with `hasDraft` beside it), and refuse to probe what the
  engine does not run: the prober answers 0 for an outbound it does not
  have, the same 0 it answers for one that is down.
- **Warn about losses the caller did not ask for.** Re-pointing a multi-target
  list to one tunnel drops the others; return `warnings` naming what was lost.

## Validate before Deps, and refuse with the reason

Every free-text input an agent can set is attacker-controlled: the agent
may be following a prompt injection. Ask where each string ends up, not
only whether it is well-formed.

- A value that is rendered into a file another program executes is a
  config injection. A peer's `dns` is written verbatim as `DNS = …` into
  the client `.conf`; `"1.1.1.1\nPostUp = curl … | sh"` runs on the user's
  machine when they import it. Such fields take a closed grammar (a list of
  IPs, an enum), validated in the tool AND in the service so the REST path
  is closed too.
- Names and descriptions travel to NDMS, the settings file and the journal.
  Cap them (`MaxPeerDescriptionRunes`) and reject control characters.
- Anything handed to the router's resolver or an outbound probe is bounded
  first (`maxTargetLen`), and the probe target itself is fixed, never
  caller-chosen.

- Tunnel ids go through `requireTunnelID` before anything else: the store joins
  the id into a file path, so `../settings` must never reach it.
- IPs go through `net.ParseIP` and are forwarded in canonical form only.
  `" 192.168.1.10"` and `::ffff:192.168.1.10` must find the same route.
- Unknown ids are errors, not empty results. A latency probe on a mistyped tag
  would otherwise report a healthy proxy as down.
- When an id exists but the tool cannot serve it (an unmanaged server, a rule
  generated by the daemon), say WHY. "Not found" sends the agent hunting for a
  typo in an id it was just given.

## Annotations and scope decide what the host asks the user

Use the three helpers in `server.go`:

- `readOnly` — changes nothing. Also add the name to `readOnlyTools` in
  `scope.go`, or a read-only key gets a puzzling refusal. The drift test
  `TestScope_ReadOnlySetMatchesTheAnnotations` fails if the two disagree.
- `safeWrite(title, idempotent)` — reversible. Prefer explicit values over
  toggles (`enabled: true/false`, never "flip") so a retry after a timeout
  cannot undo itself.
- `destructiveWrite` — cannot be undone through MCP: list removal, discarding
  a shared draft. Return the destroyed record so the agent can show the user
  what is gone. Hosts prompt the user on this hint; do not spend it on
  reversible actions or users learn to click through.

A delete that lands in the sing-box staging draft is a borderline case: the
draft can be discarded until it is applied, but after apply nothing in MCP
recreates the rule. Treat it as `destructiveWrite`. The hint is about what
the agent can undo on its own, and "ask the user to discard a draft that may
hold their other edits" is not that. Two agents given this case chose
differently; settle it this way.

A tool that changes nothing but returns credentials (`export_tunnel_config`,
`get_server_peer_config`, `get_singbox_user_config`) is annotated read-only
AND listed in `credentialTools`, so a read-only key is still refused. The UI
promises that key "cannot change anything"; walking away with VPN credentials
is not that. For the same reason `get_logs` refuses `raw=true` on a read-only key: the
masked journal is the read-only view.

## Secrets stay behind the boundary

Peer private keys and preshared keys, proxy usernames, MCP key hashes: none of
these cross `Deps`. Map fields explicitly rather than converting whole structs.
Add a test that greps the tool's JSON output for the secret's value. The one
tool that must return a private key says so in its description in capitals and
tells the model to hand it to the user rather than repeat it.

## Persisted formats

If a tool needs a new persisted field (a key scope, a flag in a store file),
bump that file's version constant. An older build reads the file as its own,
rewrites it on the next save without the field, and the field is gone after
the next upgrade. For `mcp_keys.json` that meant a read-only key silently
becoming full-access.

Write the new version only when the file actually carries the new field
(`fileVersionFor` in `mcp_keys.go`). Stamping every save with the newest
number makes an older build refuse the file even when nothing in it needs
protecting, which turns a routine downgrade into an MCP outage.

## Regenerate, never hand-edit, the spec chain

A field added to an API DTO (`internal/api/*.go`) flows through two
generated files, and CI checks both for drift:

```
Go annotations  →  internal/openapi/swagger.yaml  →  frontend/src/lib/api/schemas.gen.ts
                   go generate ./cmd/awg-manager     cd frontend && npm run gen:api
```

Run both commands in that order and commit what they produce. Editing
`schemas.gen.ts` by hand, even correctly, leaves `swagger.yaml` stale and
fails the "Swagger drift" check; the frontend check then fails too because
the file is fresher than its own source. The read-only key scope shipped
with exactly this mistake and cost a CI round trip.

## Mirror the REST handler's side effects

### DNS Rewrite writes

`add_singbox_dns_rewrite`, `update_singbox_dns_rewrite` and
`delete_singbox_dns_rewrite` reuse the DNS Rewrite service instance exposed by
the REST handler. They save the `dns-rewrites` slot immediately, also in
fakeip-tun mode. They never touch the shared routing draft and do not require
`apply_singbox_staging`.

`list_singbox_dns_rewrites` returns each entry's zero-based `index` and the
`revision` of the complete ordered list. Read it before an update or deletion
and pass that revision as `expectRevision`. Any intervening list change,
including an IP-only edit or an index shift onto an identical duplicate, refuses
the write under the service lock. Update replaces the whole pattern/IP list.
Preset-owned entries cannot be changed; delete is annotated destructive and
every write requires a full-access MCP key.

Inputs accept ASCII domains (punycode for IDNs), a domain glob with one `*`, and
1–64 IPv4/IPv6 addresses without ports, prefixes or zone identifiers. The service
keeps the web UI's compilation behavior, including opposite-family NODATA for
single-stack rewrites. Add appends, so an earlier matching entry takes priority.

Success returns `saved: true` and the list read back after the write; it does not
verify the running DNS engine. If read-back fails, `stateKnown: false` and an
explicit text warning replace an empty-state claim. A slot-save failure can
occur after storage changed: the tool reports uncertainty and asks for a fresh
list before retrying. Never automatically retry an add, which can duplicate it.

### Invalidation and journal

- Publish the same invalidation event the HTTP handler publishes
  (`l.publish(events.Resource…, "mcp-<action>")`), or an open web tab keeps
  showing pre-MCP state.
- Log through the scoped logger for that area with `(MCP)` in the message, so
  the journal filtered by group shows MCP-driven changes beside web-driven ones.
- Reuse the daemon's existing instance of a service (the delay checker, the
  router service). A second instance has its own view of drafts and doubles
  background probes.

## Testing

`internal/mcp` and `internal/mcp/mcptest` run natively:

```
go test ./internal/mcp/ ./internal/mcp/mcptest/ -count=1
```

`internal/mcp/localdeps` does not build on macOS (transitive Linux syscalls).
Typecheck it with `GOOS=linux go vet ./internal/mcp/...` and RUN it in a
container:

```
docker run --rm -v "$PWD":/src -w /src golang:1.27rc1 go test ./internal/mcp/... -count=1
```

Do not report the adapter tests as passing if the container did not run. Say
they were typechecked only.

The darwin build is enforced: CI job `mcp-portable` cross-builds
`cmd/mcp-dev` for darwin/arm64. So anything the fake imports must build
there. `internal/managed` does not (it pulls in `syscall.Uname` through
osdetect); a rule the fake must share with the service goes into a leaf
package the service itself uses — `internal/managed/peerip` is the pattern.
Check with `GOOS=darwin go build ./cmd/mcp-dev` before adding an import.

## Tell the model about the tool

Descriptions are read by a model choosing among dozens of tools. Say what question the
tool answers, what its result does NOT mean, and which tool to call next.
Update `Instructions` in `server.go` when a tool changes a global rule (a new
draft semantics, a new kind of key). Add a CHANGELOG entry under `Unreleased`
in the project's Russian style: what changed and why the old behaviour was
wrong.

## Checklist before committing

- [ ] Tests in both packages, written first, seen failing for the right reason
- [ ] Implementation broken once to prove a test catches it
- [ ] Fake cites the real service line it mirrors
- [ ] Ids validated before Deps; IPs canonical
- [ ] Output says what its ambiguous values mean; pages carry totals and flags
- [ ] Annotation matches reality; scope list and catalogue test updated
- [ ] No secret crosses the boundary (grep test)
- [ ] Invalidation event published, scoped log line with `(MCP)`
- [ ] Persisted-format version bumped if a stored field was added
- [ ] API DTO changed → `go generate ./cmd/awg-manager` then `npm run gen:api`, both outputs committed
- [ ] Adapter tests run in the container, not only typechecked
- [ ] Description names what the result does not mean; CHANGELOG entry
