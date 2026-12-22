# shoes engine: behaviour

Go source (reference): `internal/singbox`, `internal/singbox/router`,
`internal/singbox/dnsrewrite`. Executor: `shoes`, an external Rust proxy; its
behaviour below was read from its source at `6d999799` (branch `awg-manager`),
the controller's (B21-B30) at `85cc3f1c`, groups and B32-B36 at `2b25c66c`. The
reload status of B37, and what B17, B22 and B35 say about shoes, are from the
same branch at `d6d54d69`. The library was run against that build on Linux, in
network namespaces; no router.
Status: Q1-Q15 are decided (2026-12-21 and 2026-12-22). B1-B37 cover the library
part and follow the agreed scope; what a decision adds to shoes or to later parts
is named in it and has no code yet.

## Purpose

shoes is the proxy engine of AWG Manager 3.0. It replaces sing-box, which 3.0 does
not have; sing-box appears below only as the 2.x behaviour to keep or drop. The
module turns the routing model of AWG Manager into a shoes configuration and keeps
one shoes process at it. Traffic enters through a TUN interface, leaves through
tunnel interfaces that already exist, and never passes through the module itself.

## Behaviour

- **B1 - shoes is a manifest executor.** Source: `MODULES.md` §3. The binary
  ships in the module archive (`executors: [{"name": "shoes", "path":
  "bin/shoes"}]`) and runs as a child of the module. The module contains no
  proxy, DNS or TUN code.

- **B2 - The version comes from the binary.** Source: shoes `src/cli.rs`, Q6. The
  first line of `shoes -V` is `shoes <major>.<minor>.<patch>-awgm.<N>[+build]`.
  `-awgm.<N>` with N of 1 or more marks a build made for AWG Manager. States:
  absent, ready (version and build string), unsupported (cannot be executed,
  unrecognized output, no marker whatever the number, version below the minimum
  `0.3.8-awgm.1`). Versions compare by number, the marker's last; the build part
  does not count. Failure: a path that cannot be examined is an error, not
  "absent".
- **B3 - TUN is the only capture method.** Source: agreed scope. No tproxy,
  redirect or socks listener is written.

- **B4 - One process per supervisor.** Source: `internal/singbox/process.go`.
  The previous process is stopped and reaped before the next one starts.

- **B5 - Only a ready engine starts.** The launch value can be made only from the
  "ready" state of B2. Failure: refused with the state, nothing is run.

- **B6 - The live file is replaced in one step.** Source: `MODULES.md` §5. The
  configuration goes to `shoes.yaml.next` in `AWGM_RUN_DIR` with mode 0600 and
  is renamed to `shoes.yaml` after B7. Failure: the live file is unchanged.

- **B7 - shoes checks every configuration first.** Source: shoes `check`,
  `internal/singbox/validate.go`. `shoes check` runs on the staged file. A
  refusal returns the last 20 lines of its output without the secret; the
  running process and the live file are not touched. The check also proves that
  this build knows every option used.
- **B8 - Launch.** Source: shoes `src/cli.rs`. `shoes --no-reload <file>`, stdin
  closed, no new session or process group. `--no-reload` turns off shoes' own
  file watch. Success means the process exists, not that it is ready.

- **B9 - Output goes to the journal.** Source: `MODULES.md` §1. Every line of
  stdout and stderr is passed on as `I shoes: <text>`, cut at 1024 bytes, with
  the secret replaced. After the last line the host is told once that the run
  ended.

- **B10 - A new configuration is applied with the least disturbance.** Source:
  shoes `src/process.rs`, `src/control/runtime.rs`, `src/dns/fake_ip`. Equal:
  nothing happens. The controller, the Fake DNS pools, the TUN device or the
  rule cache directory differ: stop and start, because shoes changes these only on a restart. Anything else:
  SIGHUP, during which the TUN device stays open but its connections close.
  Stopped: start. Failure: after a failed start shoes is stopped; after a failed
  signal the next apply repeats the reload. A refused reload is undone in the
  file (B37).

- **B11 - Stop.** Source: shoes `src/process.rs`. SIGTERM, wait, reap; shoes
  exits with 0. A requested stop is not a crash. Dropping the owner without a
  stop sends SIGTERM and does not wait.

- **B12 - One immediate restart after a crash.** Source: `MODULES.md` §4,
  `rust/AGENTS.md`, Q1. An exit nobody asked for, whatever its status, is
  answered with one restart at once. The first answer of the new run's
  controller renews that attempt, and so does a start on request. The module
  asks when the new run prints `Servers ready` (shoes `src/process.rs`), which
  comes after its controller listens: the question is the status read of B37. A
  second crash before an answer leaves shoes stopped and reports the exit
  status. A reload renews nothing. No timer, no pause. So a shoes that crashes
  again and again, each time after it served, is restarted each time. The
  restart starts from the last accepted configuration (B37).
- **B13 - The host owns the TUN device.** Source: agreed scope, shoes
  `external_configuration`. shoes opens the named device; address, MTU, link
  state and routes are the host's. The entry repeats the host's MTU. UDP flows
  idle for 300 s are closed (`internal/singbox/router/service_lifecycle.go`).
  Names are sniffed from TLS, HTTP and QUIC. DNS to any resolver through the TUN
  is answered by shoes, as with `dns_mode: hijack`
  (`internal/singbox/router/config_fakeip.go`).

- **B14 - An outbound is a tunnel interface.** Source: agreed scope. Each tunnel
  is a direct client with `bind_interface` whose `name` is the tunnel tag. A tag
  is 1-32 characters of `[A-Za-z0-9_-]`, unique, and not `DIRECT`, `REJECT` or
  `GLOBAL`, which the controller reserves. Rules reach it through a group named
  `via.<tag>`, because a client and a group share one namespace.

- **B15 - Rules keep their order; the first match decides.** Source:
  `internal/singbox/router/types.go`, shoes `src/client_proxy_selector.rs`.
  Source addresses, destination and "is QUIC" must all hold; inside the
  destination, names, suffixes, addresses and rule sets are alternatives. A
  suffix covers the name itself. The fallback is the last rule. A rule that
  looks at addresses does not make shoes resolve the name (`no_resolve`):
  sing-box does not either, and in shoes a failed lookup drops the flow. The one
  rule the module adds itself is B32.

- **B16 - Only diverted names get synthetic addresses.** Source: agreed scope,
  `internal/singbox/router/config_fakeip.go`. The group for
  `only_rule_source_group` holds the names and rule sets of every rule whose
  target is not direct. It always holds one reserved name too: shoes refuses a
  group without names, and a rule-set file may list only addresses. A family
  without a pool answers empty, so a client cannot go around the tunnel over
  it. `HTTPS` and `SVCB` queries for these names answer empty too
  (`https_records: suppress`, Q15): the upstream record carries the real
  address. The number of names is 65536 or what a smaller pool has room for.

- **B17 - Rewrites keep the sing-box meaning.** Source:
  `internal/singbox/dnsrewrite/compile.go`, shoes `src/dns/hosts.rs`.
  `*.x` answers for `x` too, so both keys are written; `*` inside a label is
  passed on. The family without an address answers empty. sing-box takes the
  first matching rewrite, shoes an exact name, then the longest wildcard, then
  the first in sort order: an entry hidden by an earlier one is left out, and
  two overlapping wildcards that shoes would take in the other order are
  refused. An unspecified address (`0.0.0.0`, `::`) is written like any other
  and is the DNS answer (Q5). This needs shoes from `d6d54d69`: earlier builds
  refuse it. The rewrite answers `A` and `AAAA` only; `HTTPS` queries for a
  name outside Fake DNS are still forwarded (Q15).

- **B18 - The controller is a unix socket with a secret.** Source: shoes
  `src/clash_api`. `clash_api_path` points into `AWGM_RUN_DIR`; shoes requires
  that directory to be private (0700, as the core creates it) and the header
  `Authorization: Bearer <secret>` on every request. A secret that cannot travel
  in that header (not printable ASCII, a space at either end) is refused.

- **B19 - An invalid configuration is refused whole.** Source: `MODULES.md` §4.
  The error names the part (and the rule by index). Nothing is dropped or
  altered silently. No file is written.

- **B20 - The secret stays out of sight.** Source: `MODULES.md` §8. It exists in
  the 0600 file only: not in argv, in the journal (B9), in check diagnostics
  (B7) or in `Debug` output.

- **B21 - The controller client.** Source: `internal/singbox/clash.go`, shoes
  `src/clash_api`. One request per connection on the socket of B18, with the
  header and without `Origin`. Names in paths are encoded. Failures are told
  apart: nobody listens; the answer broke off or stayed out for 5 s (a change may
  have been applied); an answer shoes does not give; an error status with shoes'
  message. Nothing is repeated. The 5 s are a limit on one wait, not a pause.

- **B22 - Version of the running process.** Source: `clash.go` (`Version`,
  `IsHealthy`), shoes `src/clash_api/router.rs`. `/version` says
  `shoes <version>` without the build part; it is compared as in B2. It is the
  package version, which carries the marker of B2 since `d6d54d69`.
  Any answer means that the controller is up.

- **B23 - Nodes and latency.** Source: `clash.go` (`GetProxies`, `HasOutbound`,
  `SelectorActive`), `internal/monitoring/clashstate.go`. Clients and groups come
  by name with kind, members, selected member and up to ten delay tests. The
  latency is the last test; after a failed one there is none. An unknown name is
  "none", not an error. A reload empties the history. A selector's own history
  has only tests made by its own name.

- **B24 - Testing one node.** Source: `delaychecker.go`, shoes
  `src/control/probes.rs`. Outcomes: milliseconds; timed out (504); failed (503:
  the node refused at once, or shoes was changing its configuration - shoes does
  not say which). None is an error of the controller, and none is repeated: Go's
  second attempt after 150 ms is dropped. shoes runs 16 tests at a time and lets
  the others wait at the cost of their own timeout. So the client sends 16 at
  most and holds the rest back, and each test has its whole timeout. Group tests
  (B25) use the same 16 places in shoes and are not counted here: beside a large
  one, 504 may still mean "was not reached".

- **B25 - Testing a group.** Source: `internal/api/singbox_proxies.go`. The result
  names the members that answered. 504 means that every member failed: an empty
  result, not an error.

- **B26 - Selecting and closing.** Source: `clash.go` (`SetSelector`). Selecting a
  member applies to new connections. shoes refuses it for anything but a selector
  and for a foreign member. One connection or all of them can be closed; one that
  is gone already is not an error.

- **B27 - Connections.** Source: `clash.go` (`GetConnections`),
  `frontend/src/lib/types/singboxConnections.ts`, shoes `src/control/flows.rs`.
  Read once, or from the WebSocket on which shoes pushes the whole list at once
  and then every second. `chains` starts with the last hop's client, then its
  groups, then the hop before it. So `chains[0]` is the tunnel the traffic leaves
  through: with B14 its tag, or `DIRECT`. A tunnel of several hops has to carry
  its tag as the name of the last hop. `rule` shows a target as `via.<tag>`.

- **B28 - Traffic by tag.** Source: `internal/singbox/traffic.go`. Every name in a
  chain is credited with the connection's bytes, once per connection. The
  `via.<tag>` groups are left out. These sums cover open connections and fall
  when one closes; the process totals include closed ones and only grow.

- **B29 - No size limit on the list.** Source: `traffic.go` (`SetReadLimit`). Go
  drops the stream when a list exceeds 1 MiB, about 1300 connections. Here the
  list is decoded from the socket while it arrives, and one record is held at a
  time. Memory depends on the longest record (shoes cuts rule texts at 4 KiB) and
  on the number of tags, not on the number of connections. shoes itself sends no
  list above 32 MiB; that is reported as such.

- **B30 - End of the stream.** Source: `traffic.go` (`Run`). It ends when shoes
  stops, or when its owner closes it, from another thread too, which also wakes a
  waiting read. The client does not reconnect: Go's 3 s pause is dropped. The
  owner opens a new stream when shoes has started.

- **B31 - Groups and 2.x features of shoes.** Source: shoes
  `src/config/types/groups.rs`, `src/control/url_test.rs`, checked live. shoes has
  selector, url-test, load balancing and fallback groups. A fallback group
  (`type: fallback`) takes `url`, `interval` (whole seconds), `timeout` (ms) and
  `lazy`, and sends new connections through the first member, in order, whose
  latest check succeeded. When every member is down it keeps the last one used.
  The controller shows it as `Fallback` with `now`, `all` and `history`;
  selecting a member is refused (400). `tolerance`, `default`,
  `interrupt_exist_connections` and `bandwidth_test` are refused by
  `shoes check`. Two differences from awg-manager's sing-box fork remain (Q11):
  - Open connections stay on their member when the choice changes; the fork
    closes them. After a failure they wait for their own timeout, and after the
    first member returns they stay on the later one until they end.
  - There is no choice ranked by bandwidth.

  With `lazy: true`, shoes' default, a group stops checking after one interval
  without new connections, so a quiet group left on a later member learns that the
  first one is back only with the next connection.

  shoes lacks two other 2.x features (Q11): clearing desync state (`/desync`) and
  the bandwidth test (`POST /proxies/<tag>/bandwidth`), both 404. 2.x shows the
  test only when the binary lists `bandwidth-test-v1`, which shoes does not.

- **B32 - Private destinations go direct, first.** Source: `EnsureSystemRules`
  in `internal/singbox/router/config.go` (the rule follows hijack-dns, ahead of
  every user rule), `forcePrivateBypassAfterHijack` in `config_fakeip.go`, Q8.
  The first policy sends these destinations direct, whatever the user's rules
  and fallback say. DNS to them through the TUN is still answered by shoes
  (B13). The ranges are those of `ip_is_private`: the fork `hoaxisr/awgm-box`
  (`86824717`, `route/rule/rule_item_ip_is_private.go`) matches
  `!N.IsPublicAddr`, and `hoaxisr/sing` `v0.9.7-awgm.4`
  (`common/network/addr.go`), which its `go.mod` uses, defines that as the
  `netip` predicates private, loopback, multicast, link-local unicast,
  interface-local multicast and unspecified:
  `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `127.0.0.0/8`,
  `169.254.0.0/16`, `224.0.0.0/4`, `0.0.0.0/32`, `fc00::/7`, `::1/128`,
  `fe80::/10`, `ff00::/8`, `::/128`. CGNAT `100.64.0.0/10` and
  `255.255.255.255` are not among them. The rule does not resolve names. A Fake
  DNS address is turned back into its name before the rules, so a pool inside
  `fc00::/7` is not caught.

- **B33 - What the binary lacks.** Source: Q11. Fallback groups, desync clearing
  and the bandwidth test move into shoes. The library says which of them a given
  version lacks: fallback groups are in every build from `0.3.8-awgm.1`, which
  has to be cut from a source that has them (B31); desync clearing and
  the bandwidth test are in no version yet. The module's API will report it
  (not in this part).

- **B34 - Groups.** Source: Q14, `internal/singbox/subscription/types.go`
  (`DefaultURLTestConfig`) and `materialize.go` (`BuildSelector`, `BuildURLTest`,
  `BuildFallback`). Selector, url-test and fallback groups of tunnels, in the
  user's order; a rule or the fallback target may name one. The members are the
  `via.<tag>` groups of B14, so the controller lists `via.<tag>` in `all` and
  `now`, and selecting takes that name (checked live). url-test and fallback check
  `https://www.gstatic.com/generate_204` every 60 s with `lazy: false`; url-test
  has a tolerance of 50 ms. 2.x lets the user change these three and starts a
  group made in the router editor with 3m
  (`internal/mcp/localdeps/singbox_router.go`); neither is carried over yet. A
  selector starts at its first member. A group tag follows the rules of a tunnel
  tag and shares its namespace. Failure: refused for a group without members, a
  repeated or unknown member, a taken tag, and load balancing. Not supported yet:
  `direct` or another group as a member, which 2.x allows.

  A selection: 2.x keeps it in `cache.db` (`experimental.cache_file` is always
  on, `internal/singbox/operator_baseconfig.go`). Here `cache_file_path` is
  `selections.json` in `AWGM_RUN_DIR` (Q14): the choice survives a restart of
  shoes or of the module, not a reboot of the router, as in B36. The file holds
  only the choices made by the user, by group and member name (shoes
  `src/control/store.rs`). It is kept when groups change: shoes ignores a choice
  for a group or a member that is gone and takes the first member
  (`src/control/selection.rs`), and a group that comes back under the same tag
  finds its old choice (checked live).

- **B35 - shoes downloads remote rule sets.** Source: Q10, shoes
  `src/rule_updater`, `docs/.../routing/remote-sources.md`. A remote set is
  written with its `url`, `format`, `update_interval` (shoes: 24h) and
  `download`: the route (direct, or bound to a tunnel's interface) and
  `bootstrap_url: system`. shoes does not accept a group on the route it needs at
  start. The sets live in shoes' memory; `global_settings.rule_cache_dir` is
  written only when the user sets a directory. Failure: a URL that is not
  `http(s)://` or a route through a block or a group refuses the configuration.

  Consequences of shoes at `d6d54d69`:
  - `shoes check` never downloads and accepts a remote set it has no cached copy
    of, so B7 does not prove that the list can be had. A cached copy that is
    invalid is refused.
  - Without a cache a start needs the network: when a list cannot be downloaded,
    shoes does not start, the one restart of B12 fails too and routing is off.
    Accepted by the maintainer on 2026-12-22, as in 2.x: the user has to see the
    error, and the remedy is to download the list through a tunnel.
    A reload that cannot download is refused and the old lists keep serving
    (B37).
  - Adding, changing or removing the cache directory takes a restart (B10).

- **B36 - Synthetic addresses survive a restart.** Source: Q7, shoes
  `src/dns/fake_ip/persistence.rs`. `fake_ip.state_file` is `fake-ip.json` in
  `AWGM_RUN_DIR` (tmpfs): a restart of shoes or of the module keeps the
  addresses, a reboot of the router does not. shoes writes the file every 60 s,
  on a reload and when it is stopped (`src/dns/builder.rs`). After a crash the
  addresses given since the last write are gone: a client that still holds one
  fails until it asks again (60 s TTL), and the address is not given to another
  name. shoes refuses to start with a file
  made for other pools or another TUN device, so before a start the module
  deletes it unless the live configuration file shows the same device, ranges and
  number of names.

- **B37 - The outcome of a reload.** Source: Q4, shoes `src/control/reload.rs`,
  `src/process.rs`. `shoesReload` of `GET /configs` has the SHA-256 of the file of
  the accepted configuration, the number of finished attempts and the latest one:
  applied or not, the hash of what it read, and on refusal a stage (`read`,
  `parse`, `prepare`, `activate`) and a kind of error, without text. Nothing is
  polled: `Servers ready` or a line starting `Reload rejected;` ends an attempt,
  and the module then reads the status once; shoes stores it before the line
  (`reject_reload` and `applied` in `src/process.rs`). Applied: the accepted
  hash is the file's. Refused: a later attempt than the ones finished before the
  signal read this file, or could not read the files, and failed. Otherwise the
  attempt was for an older file and the next line is waited for. A reload that
  shoes defers prints neither line until it is over; it defers only while it
  watches the underlay, which takes `auto_route`, so not with this module's
  configuration (`src/desktop/linux/spec.rs`). Failure: a status that
  cannot be read leaves the outcome unknown until the next such line.

  A refused file does not stay live. The module keeps the last configuration
  shoes accepted (the started one, then each applied one, an older one too when
  shoes took it while a newer one waited) and on a refusal writes its file back
  as in B6, without a signal: shoes runs it already, and `--no-reload` turns off
  its file watch (`ConfigWatches` in `src/process.rs`). shoes still re-reads the
  file by itself, after a remote rule update or a network recovery, and so finds
  the accepted one. While a newer reload waits, the outcome of an older one
  restores nothing. Applying the refused configuration again sends it. Failure:
  when the file cannot be written back, the module reports that together with
  the refusal; the file keeps the refused configuration until the module writes
  it again: on the next apply, whatever it asks for, or before the restart after
  a crash, as below.

  A crash before the outcome is known is not answered from the wanted file: it
  passed `check` (B7), which does not prove that shoes can start with it. Within
  the one restart of B12 the module first writes the last accepted file back,
  starts from it and reports that the waiting reload was given up; with several
  waiting, all are. That holds too when shoes had taken the file and the status
  was not read yet. A refused file that could not be written back is tried
  again the same way. Applying the given-up configuration again sends it.
  Failure: when the file cannot be written back, shoes is still restarted, from
  the file as it is, and the error carries the exit status; the next apply
  writes the file again. A second exit (B12) starts nothing and leaves the file.

## Start, stop, removal

- Start: detect (B2), then apply the wanted configuration (B10). The run
  directory is tmpfs; the configuration is written anew and the Fake DNS state
  of B36 is kept or deleted. The TUN interface has to exist before
  shoes starts: shoes would otherwise create a device of that name itself.
- Stop: shoes is stopped (B11). It leaves no rules or routes; a TUN device that
  the host made persistent stays.
- Removal: nothing beyond the module's own files and its `OpkgTun` interface.
- Exit codes: not in this part; the module binary waits for the core socket.

## Data

- Data file, `owned` by this module (Q2): the routing rules, the DNS rewrites and
  the Fake DNS settings live here, beside whatever else the engine is told
  (groups, rule sets, the cache directory). The module is the only writer and
  reader. Fields and schema version are not designed yet; the store and its API
  come with `awgm-store`, and until then this part takes the model as a value.
  By `MODULES.md` §4 the rules cannot be edited while the module is `failed` or
  `waiting`, and resetting its settings deletes them.
- In the run directory: `shoes.yaml`, the controller socket, `fake-ip.json`,
  `selections.json` and its lock.
- In memory only: process, exit status, last applied configuration, downloaded
  rule sets (in shoes).
- Secret: the controller secret. Never shown to the user.

## Manifest

The manifest declares the module's exclusion group (`exclusive`, `MODULES.md` §2
and §3, Q3). Engine modules of one group all run; one of them holds the right to
have its engine on. This module takes the right (`POST /exclusive`) before it
starts shoes, asks for it (`GET /exclusive`) on every start, and gives it back
(`DELETE /exclusive`) only when shoes has stopped and its rules are gone. The
holder is the user's choice of engine; the module keeps no "enabled" of its own.
`exclusive.locks` names `/tmp/firc/fircd.lock`, so a `fircd` outside AWGM does not
start beside shoes.

## API and events

None in this part. `public`: none.

## What the core has to provide

- `tunnels.read` for tags and kernel interface names; `ndms.read` and
  `ndms.write` for the `OpkgTun` interface and its routes.
- RCI forms: none in this part.
- Files outside the module's directories: none.
- Executor `shoes`: configuration and secret in a 0600 file, no TCP ports.

## Dropped

- Watchdog tick and exponential pauses (`watchdog.go`, `restart_backoff.go`):
  forbidden by `rust/AGENTS.md` (Q1).
- Adopting a running engine, pid files and orphan sweep (`process.go`,
  `watchdog.go`): the core kills the whole process group.
- Restart instead of reload when a TUN is present (`process.go`): shoes keeps
  the device open.
- DNS evaluate/match rules, tproxy/redirect, in-engine AmneziaWG, slot merge,
  mieru, trusttunnel, `source_mac_address`, gRPC and HTTPUpgrade: out of the
  agreed scope.

## Contested points

- **Q1 - Restart with a pause.** The task for this module asked for a restart
  with backoff; `MODULES.md` §4 and `rust/AGENTS.md` forbid it. Risk: a transient
  fault that lasts longer than one restart leaves routing down until the user
  acts. Options: (a) keep the contract rule; (b) renew the attempt when the
  controller of the new run answers, the counterpart of a module's `ready`;
  (c) allow backoff for executors. Recommendation: (b). Decision: (b), B12.
- **Q2 - Owner of the routing model.** Rules, rewrites and Fake DNS settings have
  no place in 3.0 yet. FIRC keeps its own rules (B2 of `awgm-mod-firc`), so shoes
  is the only reader. Options: (a) this module's data file, which needs nothing
  new; (b) a routing module or the core, and then the contract needs a way to read
  it. Risk of (a): by `MODULES.md` §4 the rules cannot be read or edited while the
  module is `failed` or `waiting`, and resetting the module's settings to get it
  running deletes them. Recommendation: (b), for that reason. Decision: (a), see
  Data.
- **Q3 - Arbitration between FIRC and shoes.** Both route the clients' traffic, and
  only one may do so at a time; the contract has no way to say it. Recommendation:
  the core owns the choice, by one mechanism for both modules. Decision: mutual
  exclusion of modules: each declares an exclusion group in its manifest and the
  core enforces it. Made precise on 2026-12-22: what is excluded is a second
  enabled engine, not the module's process; see Manifest.
- **Q4 - Outcome of a reload.** SIGHUP has no answer: when shoes refuses a
  configuration that passed the check, the old one keeps running and only a log
  line says so. Options: (a) accept; (b) shoes reports the active generation
  through the controller. Recommendation: (b). Decision: (b), B37.
- **Q5 - Blocking a name with `0.0.0.0`.** Go accepts such a rewrite, shoes does
  not. Options: (a) refuse with a message; (b) translate into a block rule for
  the name, which changes the DNS answer; (c) allow it in shoes. Recommendation:
  (c). Decision: (c), B17.
- **Q6 - Telling builds apart.** The options used here are on a branch that still
  reports 0.3.8, as releases without them do. Recommendation: a shoes release
  with its own version, then raise the minimum. Decision: yes, B2.
- **Q7 - Synthetic addresses after a restart.** Go keeps them in `cache.db`. A
  restart without a file forgets them, and clients fail until their DNS answer
  expires (60 s). Recommendation: `state_file` in `AWGM_RUN_DIR`, deleted when a
  pool changes. Decision: yes, B36.
- **Q8 - Private destinations.** Go always inserts "private address goes direct"
  before the user's rules. Options: (a) the owner of the model adds that rule;
  (b) this module always does. Recommendation: (b). Decision: (b), with exactly
  the ranges of `ip_is_private`, B32.
- **Q9 - Traffic numbers.** Per-tunnel traffic comes from `/connections`. Reading it
  on a timer is polling; as a WebSocket, shoes pushes it every second.
  Recommendation: WebSocket, open only while `viewers.present`. Decision:
  accepted. The client is here (B27-B30); opening it waits for the core socket.
- **Q10 - Rule-set files.** Who downloads them, and where they live. Decision:
  shoes downloads remote sets and keeps them in memory; a cache directory only
  when the user sets one, B35.
- **Q11 - 2.x features missing from shoes.** With sing-box gone, what shoes lacks
  (B31) is missing from the product.
  - Fallback, desync and the bandwidth test. Recommendation was to drop them.
    Decision: they are added to shoes; meanwhile the module's own API says what
    the binary lacks (b), because it follows the version of the binary, B33.
  - Closing open connections when a fallback group changes its choice: 2.x always
    does it. Options: (a) accept that they stay; (b) add it to shoes, closing them
    only when their member fails, not when the first member returns.
    Recommendation: (b), because after a failure they hang until their own
    timeout. Decision: (b); the change belongs to shoes.
- **Q12 - Traffic history with the panel closed.** Go reads the stream all the time
  and feeds the speed graphs even when nobody watches (`traffic.go`). With Q9 the
  graph is empty when the panel opens. Options: (a) accept; (b) keep the stream
  open always. Recommendation: (a). Decision: (a).
- **Q13 - Regular delay tests.** Go tests every node each minute while the panel is
  open (`delaychecker.go`). By `rust/AGENTS.md` a timer is no reason to act.
  Options: (a) test on user action and when the panel opens; (b) url-test groups,
  which shoes tests by itself. Recommendation: (a), and (b) where the user has
  such a group. Decision: (a) and (b).
- **Q14 - Groups.** Selecting (B26) and group tests (B25) need groups in the
  configuration. Decision: selector, url-test and fallback as in 2.x, with the
  2.x check address, interval and tolerance where shoes has them, B34. Tunnels
  are enough as members; `direct` and nested groups are not carried over.

- **Q15 - `HTTPS` answers give away real addresses.** shoes forwards `HTTPS` and
  `SVCB` queries by default (`fake_ip.https_records: forward`), so a name that
  gets a synthetic address still gets the upstream record with its real address
  hints (seen live). A connection to such an address follows the name rule only
  when shoes can read the name from TLS, HTTP or QUIC; with ECH or another
  protocol it follows the address rules, past the tunnel. 2.x limits Fake DNS to
  `A` and `AAAA` too (`TestEnsureFakeIPOverlay_FakeIPRuleRestrictedToAAAA`).
  Options: (a) accept; (b) `https_records: suppress`, which answers empty for the
  names Fake DNS covers, tunnelled and blocked, not for a `0.0.0.0` rewrite of a
  name Fake DNS does not cover; (c) (b) and a shoes change for rewritten names.
  Recommendation: (b) now, (c) if blocking by rewrite has to be complete.
  Decision: (b), B16; for the other names the maintainer suggests one global
  setting, "suppress HTTPS", which answers every such query empty, as a sing-box
  DNS rule can. It needs a shoes option and a setting in the model.

## Go tests

Accounted for here: the files this part draws from. The other tests of
`internal/singbox` (operator, orchestrator, NDMS, router service, subscriptions)
are not reviewed yet and belong to later parts.

| Go test | Result |
|---|---|
| `TestCompileRewriteExact`, `TestCompileRewriteSuffix`, `TestCompileRewriteInLabelRegex`, `TestCompileRewriteLeadingStarWithPrefix` | ported: B17 |
| `TestCompileRewriteIPv6OnlySuppressesA`, `TestCompileRewriteDualStackSplit` | B17; shoes itself answers empty for the missing family |
| `TestCompileRewrite4in6` | ported: B17 |
| `TestCompileRewriteRejects` | ported: B17, B19; an address that does not parse is ruled out by the type |
| `TestRestartBackoff_*` (10 tests) | not needed: pauses are forbidden, B12, Q1 |
| `TestFakeIPTunInboundUDPTimeout` | ported in part: B13, fixed at 300 s |
| `TestEnsureUDPTimeoutRule` | not needed: shoes has one timeout for all UDP flows |
| `TestUDPNATMax_AppliedToEveryEngineInbound`, `TestNormalizeSettings_UDPNATMax` | not needed: no such limit is set |
| `TestEnsureFakeIPOverlay_DNSModeHijack`, `TestEnsureFakeIPOverlay_HijackDNSForcedFirst` | ported: B13 |
| `TestEnsureFakeIPOverlay_OmitV6`, `TestEnsureFakeIPOverlay_FakeIPRuleRestrictedToAAAA` | B16; shoes synthesizes A and AAAA only |
| `TestEnsureFakeIPOverlay_RefreshesTunName` | B10, B13 |
| `TestEnsureFakeIPOverlay_PrivateBypassAfterHijack`, `TestEnsureSystemRules_PrivateBypassMustComeAfterHijack` | ported: B32 |
| `TestEnsureSystemRules_PreservesCustomPrivateBypass`, `_JSONOmitsUnsetIPIsPrivate`, `TestNormalizeAddressOrRule_IgnoresFalseIPIsPrivate`, `TestInspect_IPIsPrivateJoinsAddressGroup` | not needed: the model has no such condition of its own |
| `TestEnsureSystemRules`, `_SnifferDisabled`, `_LegacyHijackRecognized`, `_EnforcesFinal`, `_PreservesCustomFinal` | B13, B15; the file is always written whole and there is no sniffer switch |
| `TestFakeIPCacheNeedsReset_*`, `TestResetFakeIPCache_*` | ported: B36 |
| `TestEnsureFakeIPOverlay_StoreDNSFollowsCachePath` | not needed: shoes keeps no DNS answers on disk |
| `TestBuildSelector`, `_DefaultsToFirstWhenEmpty`, `TestBuildURLTest`, `_AppliesDefaultsForZeroValues`, `TestBuildFallback`, `TestBuildGroupOutbound_DispatchesByMode` | ported: B34 |
| `TestBuildURLTest_AcceptsZeroToleranceAsMeaningful` | not ported: the tolerance is not configurable yet, B34 |
| `TestBuildGroupOutbound_CollapsesDuplicateMembers` | B34: refused, not collapsed (B19) |
| `TestAggregateFallbackDirectFirst` | not ported: only tunnels are members, B34 |
| `TestCompositeOutboundIdleTimeoutGuard` | not needed: shoes has no idle timeout for groups |
| `TestBuildMixedInbound`, `TestBuildRouteRule`, `TestBuildGroupOutboundPreservesInputAcrossWANRebuilds` | later: subscriptions |
| `TestEnsureFakeIPOverlay_StackNoGSOOrEIN`, `TestEnsureFakeIPOverlay_ScalarLockedBits`, `TestEnsureFakeIPOverlay_Idempotent` | not needed: sing-box keys; the file is always written whole |
| `TestApplyOutboundDomainResolver_*` | not needed: outbounds have no server name |
| `TestFakeIPPoolCollisions_*`, `TestDeriveTunDNS_*`, `TestFakeipWithConfig_*`, `TestFakeipGuard_*`, `TestGetStatus_FakeIPMode_*` | later: interface setup and the owner of the model, Q2 |
| `TestEnsurePolicyTunInbound`, `TestFilterPolicyTunInbound` | B13; merging of slots is dropped |
| `TestClashClient_GetProxies`, `TestClashClient_HasOutbound`, `TestClashClient_SelectorActive` | ported: B23 |
| `TestClashClient_HasOutbound_ClashDown`, `TestClashClient_IsHealthy` | B21, B22: "not reachable" is an error of its own, not "no such node" |
| `TestClashClient_DelayTest` | ported: B24 |
| `TestClashClient_DelayTestHonorsContext` | not ported: a running test cannot be cancelled; it ends with its timeout |
| `TestClashClient_Version` | ported: B22 |
| `TestClashClient_SetSelector` | ported: B26 |
| `TestClashClient_GetConnections` | ported: B27; ports as numbers are not needed, shoes sends text |
| `TestClashClient_SetAddressConcurrent`, `TestClashPort_ReachesBaseConfig`, `TestSetClashController`, `TestOperator_ApplyClashPort`, `TestEffectiveClashPort` | not needed: a unix socket, no port to change |
| `TestTrafficAggregator_Ingest`, `_IngestEmptyChains`, `_IngestCreditsEveryChainHop`, `_IngestDedupsWithinSingleConnection`, `_IngestAccumulatesAcrossConnections` | ported: B28 |
| `TestTrafficAggregator_IngestBadJSON` | B30: an error that ends the stream, not a skipped message |
| `TestTrafficAggregator_Publish*`, `_WatchedPublishes`, `_IdleSkipsPublishButFeedsHistory` | later: publishing needs the core socket; Q12 |
| `TestDelayChecker_CheckOne_Success`, `_CheckOne_Timeout`, `_Check_AllTunnels` | ported in part: B24 |
| `TestDelayChecker_CheckOne_Retry*`, `_CheckOne_CtxCanceledDuringBackoff` | not needed: pauses are forbidden, B24 |
| `TestDelayChecker_Run_*`, `_TicksTunnelsAndSubActiveTags`, `_ProbeReportsInFlightDistinctly` | not needed: no regular tests, Q13 |
| `TestClashState_LatencyForOutbound_HappyPath`, `_Unreachable`, `_ZeroDelay` | ported: B21, B23 |
| `TestClashState_CacheHit`, `_CacheExpiry` | not needed: caches by age are forbidden |
| `TestSingboxProxiesHandler_*` | B23, B25, B26; the API itself comes later |
