# shoes engine: behaviour

Go source (reference): `internal/singbox`, `internal/singbox/router`,
`internal/singbox/dnsrewrite`. Executor: `shoes`, an external Rust proxy; its
behaviour below was read from its source at `6d999799` (branch `awg-manager`),
the controller's (B21-B30) at `85cc3f1c`, groups and B32-B36 at `2b25c66c`. The
reload status of B37, and what B17, B22 and B35 say about shoes, are from the
same branch at `d6d54d69`; `close_on_failure` and `dns_https_records` are at
`9ca464dd`, version `0.3.8-awgm.2`; `--ready-fd` is at `dd291094` and belongs
to `0.3.8-awgm.3` (B58). The first two were
checked through the module in the devkit: `shoes check` takes them, a reload
switches the DNS setting, and `HTTPS` for a name rewritten to `0.0.0.0` then
answers empty. The library was run against that build on Linux, in
network namespaces; no router.
The names of the lists and their ranges are from `0aa3b8a7`, the released
`0.3.8-awgm.3` (B48, B59), checked through the module in the devkit.
`0.3.8-awgm.4` (`8ead05f9`) keeps the dials of shoes out of its own TUN (Q24)
and makes the TUN before the first downloads (Q25). The module was run with it
in the devkit and in network namespaces.
`0.3.8-awgm.5` (`1665c5b0`) adds one fix, for big-endian `mips` only: there
`0.3.8-awgm.4` can take a dead default route as the way around its TUN (Q24). It
is built for `mipsel`, `mips` and `aarch64`
(https://github.com/AYastrebov/shoes/releases/tag/awgm-0.3.8-5); each binary
takes a configuration of the module, starts and carries a connection, the MIPS
ones under QEMU.
`0.3.8-awgm.6` (`98274cc1`, branch `awgm` of our fork `hoaxisr/shoes`, which is
the author's `1665c5b0` with fixes on top) says on `GET /shoes/health` what does
not work while it serves (B102), and a reload that changes only the rules keeps
the connections of the TUN
(https://github.com/hoaxisr/shoes/releases/tag/awgm-0.3.8-6).
`0.3.8-awgm.7` (`7aed7cb1`, same branch) makes room for a new UDP flow at the
limit instead of refusing it (B105)
(https://github.com/hoaxisr/shoes/releases/tag/awgm-0.3.8-7). The two were run
together in network namespaces on Linux and on the KN-1810 (2027-01-02).
`0.3.8-awgm.8` (`20dc8b3e`, same branch) counts the traffic of each exit (B106)
and makes the list of connections only while it is read
(https://github.com/hoaxisr/shoes/releases/tag/awgm-0.3.8-8). It is the oldest
the module runs; not tried on a router.
Status: Q1-Q26 are decided (2026-12-21 to 2026-12-24); the route of Q21 is the
core's and not there yet. The module was run on a KN-1810 (`mipsel`, 5.02.C.2)
with `0.3.8-awgm.5` on 2026-12-24: enable, disable, Fake DNS, each kind of
target, a rule list, a shoes that is killed, a tunnel that stops; ready in 2 s at
a first start without lists. **Not tried on a router:** `mips` and `aarch64`, the
IPv6 pool, a reboot, the limit of 2000 routes (B62), a start from kept lists
without the network (B56), a first start with a list to download (B58), and
`right.lock` before an enable (B49). That `reject` acts only while nothing holds
the TUN was checked there without shoes (Q17).
B1-B37 cover the library part, B38-B65 the module; both follow the agreed scope.
What a decision adds to shoes or to later parts is named in it and has no code
yet.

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
  `0.3.8-awgm.8`: `0.3.8-awgm.7` has no `/shoes/traffic` (B106), `0.3.8-awgm.6` refuses new UDP at the limit of B105,
  `0.3.8-awgm.5` has no `/shoes/health` (B102),
  `0.3.8-awgm.3` sends its own dials back into its TUN (Q24)
  and fetches the lists before the TUN exists (Q25), `0.3.8-awgm.2` has no
  `--ready-fd` (B58), and `0.3.8-awgm.1` also refuses `close_on_failure` (B34) and `dns_https_records`
  (B17) as unknown fields). Versions compare by number, the marker's last; the build part
  does not count. `-V` is run once while the file of the binary is the same one
  (device, inode, size, change times), so an updated binary is asked again; a
  binary that could not be run is tried again. Failure: a path that cannot be
  examined is an error, not "absent".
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
- **B8 - Launch.** Source: shoes `src/cli.rs`. `shoes --no-reload --ready-fd
  <fd> <file>`, stdin closed, no new session or process group. `--no-reload`
  turns off shoes' own file watch. Success means the process exists, not that it
  is ready: B58 tells that.

- **B9 - Output goes to the journal.** Source: `MODULES.md` §1. Every line of
  stdout and stderr is passed on as `<level> shoes: <text>` (B104), cut at 1024
  bytes, with the secret replaced; failures of checks are left out (B107). After the last line the host is told once that the run
  ended.

  The module sets no `RUST_LOG`: by itself shoes logs errors only, and nothing
  the module waits for is a line of that log. `src/engine_lines.txt` has what the
  pinned shoes prints where the module reads its lines (B37, B48, B58), and the
  tests read them from it; a new release needs `scripts/record-shoes-lines.sh`.

- **B10 - A new configuration is applied with the least disturbance.** Source:
  shoes `src/process.rs`, `src/control/runtime.rs`, `src/dns/fake_ip`. Equal:
  nothing happens. The controller, the Fake DNS pools, the TUN device or the
  rule cache directory differ: stop and start, because shoes changes these only on a restart. Anything else:
  SIGHUP, during which the TUN device stays open and so do its connections, each by the rule it began with
  (shoes `src/tun/live.rs`; one of them is ended by B103). The page warns beside "Save" only before a restart.
  Stopped: start. Failure: after a failed start shoes is stopped; after a failed
  signal the next apply repeats the reload. A refused reload is undone in the
  file (B37).

- **B11 - Stop.** Source: shoes `src/process.rs`. SIGTERM, wait, reap; shoes
  exits with 0. A shoes that has not left 3 s after SIGTERM gets SIGKILL, and
  what it left holding its output is not waited for. The one bound serves every
  stop of the module: disable, restart, SIGTERM to the module (the core gives
  the module's group 5 s, `MODULES.md` §4) and uninstall, before which the core
  stops the module. A requested stop is not a crash. Dropping the owner without
  a stop sends SIGTERM and does not wait.

- **B12 - One immediate restart after a crash.** Source: `MODULES.md` §4,
  `rust/AGENTS.md`, Q1. An exit nobody asked for, whatever its status, is
  answered with one restart at once. The first answer of the new run's
  controller renews that attempt, and so does a start on request. The module
  asks when the new run says it is ready (B58), which comes after its controller
  listens: the question is the status read of B37. A
  second crash before an answer leaves shoes stopped and reports the exit
  status. A reload renews nothing. No timer, no pause. So a shoes that crashes
  again and again, each time after it served, is restarted each time. The
  restart starts from the last accepted configuration (B37).
- **B13 - The host owns the TUN device.** Source: agreed scope, shoes
  `external_configuration`. shoes opens the named device; address, MTU, link
  state and routes are the host's. The entry repeats the host's MTU. UDP flows
  idle for 300 s are closed (`internal/singbox/router/service_lifecycle.go`);
  how many there can be: B105.
  Names are sniffed from TLS, HTTP and QUIC. DNS to any resolver through the TUN
  is answered by shoes, as with `dns_mode: hijack`
  (`internal/singbox/router/config_fakeip.go`).

- **B14 - An outbound is a tunnel interface.** Source: agreed scope. Each tunnel
  is a direct client with `bind_interface` whose `name` is the tunnel tag. A tag
  is 1-32 characters of `[A-Za-z0-9_-]`, unique, and not `DIRECT`, `REJECT` or
  `GLOBAL`, which the controller reserves. Rules reach it through a group named
  `via.<tag>`, because a client and a group share one namespace.
  A connection of the router is an outbound of the same kind (B89). The other one
  is a proxy: B71.

- **B15 - Rules keep their order; the first match decides.** Source:
  `internal/singbox/router/types.go`, shoes `src/client_proxy_selector.rs`.
  Source addresses, destination and "is QUIC" must all hold. **A rule by source
  address may not match a LAN client**: by default the router masquerades
  clients into the TUN, so they arrive as `172.18.0.1` (Q26). Inside the
  destination, names, suffixes, addresses and rule sets are alternatives. A
  suffix covers the name itself. The last rule is the module's own: what no rule
  matches goes direct (2026-12-30), for a site outside the rules gets its real
  address and never reaches the TUN (B16). Only with `policy.enabled`, when whole
  devices come in, does it lead to `policy.rest` (B99). A rule that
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
  address. For the names outside Fake DNS see B17. The number of names is 65536 or what a smaller pool has room for.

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
  name outside Fake DNS, a name rewritten to `0.0.0.0` included, are forwarded
  unless "suppress HTTPS" is on (Q15). That is one boolean of the model, off by
  default. On, `dns_https_records: suppress` is written into the single
  `global_settings` entry, and every `HTTPS` and `SVCB` query that shoes answers
  is answered empty, for all names; off, nothing is written. A change of it needs
  a reload only.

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
  (B7) or in `Debug` output. The servers and credentials of proxies: B87.

- **B104 - Why shoes ended.** Source: shoes `src/logging.rs`, `src/cli.rs`. The
  level of a line (B9) is the one shoes wrote: `ERROR` and `WARN` of its logger are
  `E` and `W`. What ends shoes is printed without a level, in three forms, and is
  `E`: `shoes: <error>` ahead of exit status 1, a panic with the line after it,
  `memory allocation of <n> bytes failed`. A refused reload, `Reload rejected; …:
  <error>` (B37), is `W`: shoes goes on. Any other line is `I`.

  The last line of those three forms in a run is added to the message of
  `shoes.exited` (`lastError`, B49), and so to its `W` line in the journal, after
  the exit status. The page shows its own words first and the message under
  "Details". An error of the logger is not added: it is of one connection or
  query, maybe hours old. A list that could not be downloaded keeps its own
  message (B48). Failure: a shoes that was killed or said nothing leaves the
  status alone.

  The error of a refused reload is added to `shoes.refused` after the stage and the
  kind: `…; shoes said: <error>`. It is not a last word: a later exit does not
  repeat it. Every attempt to reload ends in one line, so the module numbers them
  in the run and adds an error only to the outcome of the attempt with the same
  number (`attempts` of B37). Failure: when the status is read ahead of the line of
  its attempt, the message has the stage and the kind alone.

  What is added is cleaned as B20 and B87 say. Of a configuration it refuses,
  shoes `98274cc` quotes single values: a uuid, a short id, a server name, the
  address of a DNS server, a path, the name of a list. Of passwords, keys and the
  addresses of lists it says what is wrong without the value.

- **B21 - The controller client.** Source: `internal/singbox/clash.go`, shoes
  `src/clash_api`. One request per connection on the socket of B18, with the
  header and without `Origin`. Names in paths are encoded. Failures are told
  apart: nobody listens; the answer broke off or stayed out for 5 s (a change may
  have been applied); an answer shoes does not give; an error status with shoes'
  message. Nothing is repeated. The 5 s are a limit on one wait, not a pause.

- **B22 - Version of the running process.** Not used: a start that serves is
  reported by the descriptor (B58), and the version is that of the binary (B2).
  The call was removed after the review of 2026-12-23.

- **B23 - Nodes and latency.** Source: `clash.go` (`GetProxies`, `HasOutbound`,
  `SelectorActive`), `internal/monitoring/clashstate.go`. Clients and groups come
  by name with kind, members, selected member and up to ten delay tests. The
  latency is the last test; after a failed one there is none. A reload empties
  the history; `applied` of the state (B49) tells when. A selector's own history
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

- **B26 - Selecting.** Source: `clash.go` (`SetSelector`). Selecting a member
  applies to new connections. shoes refuses it for anything but a selector and
  for a foreign member.

- **B27 - The connections for other modules.** `shares`: `shoes.connections`,
  read through the core on `GET /shared/shoes.connections` (`MODULES.md` §1), by
  the connections module when the user opens its page; the panel does not reach it.
  `{"connections":[{"proto","src","dst","host"?,"rule"?,"exit"}],"rules","exits"}`: the source as
  it enters the TUN, the destination the client sent it to, the site shoes knows and
  the numbers of the rule and of the way out. Nothing else of `/connections` is told: no address of a server, no secret.
  - `exits` is a list of `{"name","groups"?}` or `null`, each way once. shoes tells it in `chains`, in names the
    module wrote: the client, then the groups it was chosen through, from the nearest. `["DIRECT"]` is "Direct";
    `["<tunnel>","via.<tunnel>"]` the name of the tunnel, or of the connection of the router;
    `["px.<id>.<key>","px.<id>"]` the name of the node, with the title of its proxy in `groups`; the title of a group of the
    user is the last in `groups`. A nameless node is kept under its address: it is called by the title of the proxy.
    What is not among the tunnels and proxies of now is `null`, and so are the tunnels when the core does not tell them.
    shoes does not list a blocked connection, nor one into a tunnel without a link. Tried with `0.3.8-awgm.6` under
    qemu in network namespaces, 2027-01-02: each of these chains, and those through a selector, url-test and fallback.
  - `rules` are the names of the page: the rule's own title, else "Autolist" (B107), else up to three lists, else sites, else
    ranges; "All QUIC", "No sites or addresses" and, last, "Everything else" in both languages.
    They are of the model shoes runs, not of a saved one it refused.
  - shoes gives a connection no number of its rule, only the text. The module finds the text
    among those of `GET /rules` of the TUN, which stand in the order of the
    model, after the rule of the private networks and before that of the rest. A connection
    begun before a reload keeps its text: with the rule gone or changed it has no number. Of two rules with the same
    text it has the first, as shoes does. With another count of rules than the model has nothing is numbered.
  - The answer, some 700 bytes a connection and up to 8 KiB more with long rules, is read entry by entry and the rest dropped: for
    3000 connections, 2 MB, the process grows by 2.2 MB at its peak.
  - shoes that does not serve: three empty lists. One that does not answer in 4 s: 502
    `shoes.engine_error`.

- **B28, B29 - Traffic by tunnel, closing connections.** Not in the module but for the
  ending of one connection (B103) and the traffic of proxies (B106). Nothing read them, so the stream of `/connections`, the sums by tag and the
  closing of all connections were removed after the review of 2026-12-23. They come
  back with the page that shows them (Q9, Q12), from `clash.go`
  (`GetConnections`) and `internal/singbox/traffic.go`.

- **B103 - Ending a connection.** Source: shoes `src/clash_api/router.rs`, `src/tun/mod.rs` and `src/tun/udp_manager.rs` at
  `98274cc1`. `POST connections/close` ends the connections of shoes with this protocol, source and destination, the ones
  B27 tells: the page of the connections sends it, then removes the entry of the router. Without the first the device
  goes on through the flow shoes has, by the rule it began with.
  - The connection is found now, not by an id told before: shoes answers 204 to any id, also to one it does not know, so
    an old one would pass for success. No id leaves the module.
  - No such connection, and a shoes that does not serve, is a success: there is nothing to end.
  - A reload on its way is waited for first, for the device opens the connection anew at once and the rule just saved is
    to decide. What shoes has refused is not waited for: the rules that run decide.
  - All of it within 4 s, else 502 `shoes.engine_error`. Nothing is taken back then: the connection may have ended.
  - Tried with `0.3.8-awgm.6` under qemu in network namespaces, 2027-01-02. A reload with another rule leaves the
    connection, its id and its way. Ending it sends a TCP client an RST at once and leaves its neighbour; a UDP client is
    told nothing, and its next packet goes by the rules of now. Not tried: a router.
  - QUIC to a real address, known by its SNI, has no name after the ending until the client opens it anew: its next packets
    carry none, so they go by the rules of addresses. With Fake DNS the name stays.

- **B30 - End of a stream.** Source: `traffic.go` (`Run`). The streams of
  notices, of the rule lists (B59) and of the health (B102), are read the same
  way, each by a thread of its own. One ends when shoes stops, or when its owner
  closes it from another thread, which also wakes a waiting read. The client does
  not reconnect: Go's 3 s pause is dropped.

- **B31 - Groups and 2.x features of shoes.** Source: shoes
  `src/config/types/groups.rs`, `src/control/url_test.rs`, checked live. shoes has
  selector, url-test, load balancing and fallback groups. A fallback group
  (`type: fallback`) takes `url`, `interval` (whole seconds), `timeout` (ms) and
  `lazy`, and sends new connections through the first member, in order, whose
  latest check succeeded. When every member is down it keeps the last one used.
  With `close_on_failure: true`, leaving a member because its check failed
  closes the TCP connections and UDP flows that use it through this group;
  returning to a recovered member closes nothing, and connections left on a
  member that fails only after the group has returned stay (shoes
  `docs/.../routing/clash-controller.md`).
  The controller shows it as `Fallback` with `now`, `all` and `history`;
  selecting a member is refused (400). `tolerance`, `default`,
  `interrupt_exist_connections` and `bandwidth_test` are refused by
  `shoes check`. One difference from awg-manager's sing-box fork remains (Q11):
  there is no choice ranked by bandwidth.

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

- **B33 - What the binary lacks.** Source: Q11. Fallback groups, with the
  closing of a failed member's connections, desync clearing and the bandwidth
  test move into shoes. Every build the module runs has the first two (B2); the
  library and the module's API report the other two as missing, which no version
  has yet.

- **B34 - Groups.** Source: Q14, `internal/singbox/subscription/types.go`
  (`DefaultURLTestConfig`) and `materialize.go` (`BuildSelector`, `BuildURLTest`,
  `BuildFallback`). Selector, url-test and fallback groups of tunnels and proxies
  in one order, the user's (B72); a rule may name one. The
  members are the `via.<tag>` groups of B14 and the `px.<id>` groups of B71, so
  the controller lists those names in `all` and `now`, and selecting takes one of
  them (checked live with `via.`). url-test and fallback check
  `https://www.gstatic.com/generate_204` every 60 s with `lazy: false`; url-test
  has a tolerance of 50 ms. A fallback group is always written with
  `close_on_failure: true` (Q11); there is no setting for it. 2.x lets the user
  change these three and starts a group made in the router editor with 3m
  (`internal/mcp/localdeps/singbox_router.go`); neither is carried over yet. A
  selector starts at its first member. A group tag follows the rules of a tunnel
  tag and shares its namespace; the user's name of the group is its `title` (B41). Failure: refused for a group without members, a
  repeated or unknown member or a taken tag. Load balancing is not a kind of
  the model. Not supported yet:
  `direct` or another group as a member, which 2.x allows.

  A selection: 2.x keeps it in `cache.db` (`experimental.cache_file` is always
  on, `internal/singbox/operator_baseconfig.go`). Here `cache_file_path` is
  `selections.json` in `AWGM_RUN_DIR` (Q14), which the core empties before every
  start of the module (`MODULES.md` §4). The choice is what the user wants, so
  `select` also writes it to the data file, by the tag of the group and the
  member, and the module writes `selections.json` from there, mode 0600, before
  it starts shoes; a shoes that is restarted by itself keeps its own file. The
  node chosen in a proxy whose `pick` is `manual` (`chosen`, B72) is written there
  too, as `px.<id>.<key>` of the group `px.<id>`. It
  survives a restart of the module and a reboot. A choice whose group or member
  is gone from the model stays in the data file, as in that of shoes. Choices
  are made one at a time. Failure: when the data file is not written, shoes is
  given the previous member again and the answer is 500 `internal`: nothing has
  changed. When shoes does not take that either, the answer is 500
  `shoes.choice_not_kept`: the new member is in use until routing is disabled
  and enabled again or the module is restarted, and the state names the previous
  one meanwhile. The file holds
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
  start. The sets live in shoes' memory, with copies on disk where
  `global_settings.rule_cache_dir` says (B56). Failure: a URL that is not
  `http(s)://` or a route through a block or a group refuses the configuration.

  Consequences of shoes at `d6d54d69`:
  - `shoes check` never downloads and accepts a remote set it has no cached copy
    of, so B7 does not prove that the list can be had. A cached copy that is
    invalid is refused.
  - Without a cache, or before it is filled, a start needs the network: when a list cannot be downloaded,
    shoes does not start, the one restart of B12 fails too and routing is off.
    Accepted by the maintainer on 2026-12-22, as in 2.x: the user has to see the
    error, and the remedy is to download the list through a tunnel.
    A reload that cannot download is refused and the old lists keep serving
    (B37).
  - Adding, changing or removing the cache directory takes a restart (B10).

- **B36 - Synthetic addresses survive a restart.** Source: Q7, shoes
  `src/dns/fake_ip/persistence.rs`. `fake_ip.state_file` is `fake-ip.json` in
  `AWGM_RUN_DIR` (tmpfs): a restart of shoes keeps the addresses; a restart of
  the module, before which the core empties the directory (`MODULES.md` §4),
  and a reboot of the router do not. shoes writes the file every 60 s,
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
  cannot be read leaves the outcome unknown until the next such line or the next
  reason to converge, which reads it again (B45).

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

## Module

- **B38 - Manifest.** Source: `MODULES.md` §2, §3, Q3. Name `shoes`, executor
  `shoes` at `bin/shoes`, exclusion group `routing` with the lock
  `/tmp/firc/fircd.lock` titled `FIRC`, capabilities `tunnels.read`, `ndms.read`
  and `ndms.write`, resources `shoes.model`, `shoes.state`, `shoes.proxies`, `shoes.ifaces` (B91) and `shoes.card` with a `card`, `traffic` (B106), no streams, no
  public paths, schema 3. `shares` `shoes.connections` (B27) and `shoes.entry`, `reads` `autolist.sites` (B107). Two menu items: `engine` in the section `rules` and `proxy` in
  the section `internet` (`/engine/shoes/proxy`). One UI route prefix,
  `/engine/shoes`: another engine gets `/engine/<name>`. The title of the
  module is the label of the item with the engine in brackets, "Маршрутизация
  (shoes)": the set of components shows several engines, and one is chosen
  (ADR-0025). `/routing` is not
  used: `ui.routes` are prefixes, and it would cover the page of 2.x.

- **B39 - Start and stop.** Source: `MODULES.md` §4. Environment, data file,
  module socket (0600), `GET /events` up to `connected`, convergence (B45), then
  `POST /ready`. SIGTERM stops shoes and exits with 0; NDMS objects and the
  right stay. A change that has begun is waited for (B66), another request in
  flight is not. Exit 78: a variable of
  §0 is missing, the socket cannot be bound, the data file is broken or newer,
  `ready` answered 409. Exit 75: the event stream is gone or `ready` failed in
  another way. An engine that cannot start is not a reason to exit: the state
  tells.

- **B40 - Journal.** Source: `MODULES.md` §1. Lines of the module and of shoes go
  through `awgm_proto::log`; a line of shoes reads `<level> shoes: <text>` (B9).

- **B41 - Data file.** Source: `MODULES.md` §5, Q2. Schema 3: `model`, which
  has `rules`, `groups`, `ruleSets` (remote lists, B35), `rewrites`,
  `dnsServers`, `fakeIp`, `suppressHttps`, `ruleCacheDir` (B56) and `policy`
  (B99; a file without it has the switch off and `rest` direct),
  `proxies` (B72), `owned` (the interface, the routes and the time servers, B50,
  B51, B68), `choices` (the selectors, B34) and, while a rule has `autolist`, the sites of it (`autolist`, B107). A group and a rule set may have a `title`, the name the user reads: 1-64
  characters, none of them a control one, and no key when there is none; the
  spaces around it are taken off. A rule may have a `title` by the same rule,
  except that a blank one is none. A group may have an `icon`, the name of the
  picture the page shows: 1-64 characters of `A-Za-z0-9._+&!-`, the rule of the
  icon catalog of FIRC, and no key when there is none; the module does not know
  which names have a picture.
  Neither is in the configuration of shoes, so changing them alone does not touch
  shoes (B10); the tag stays the name in the model, in the API and in shoes. A tunnel
  is named by its core id. A target is `direct`, `block`, a tunnel, a connection of
  the router (B89), a proxy or a group; a member of a
  group and a choice are a tunnel, a connection or a proxy: `{"tunnel": id}`,
  `{"iface": id}`, `{"proxy": id}`; a
  rule set names the tunnel or the connection its list is downloaded through, or none. Defaults: no
  rules, groups, sets or rewrites, the upstreams
  `https://1.1.1.1/dns-query` and `https://8.8.8.8/dns-query` (B67)
  and Fake DNS on with the pools `198.18.0.0/15` and `fc00::/18`
  (`DefaultFakeIPTunParams`, `singbox/router/fakeip_provision.go`), and no rule
  list cache. No file is
  written before the first change. A file of schema 1, where a
  member and a choice were the id of a tunnel, and one of schema 2, where the model
  had `fallback`, the chosen direction of what no rule matches (B15), are
  upgraded at the start and written once: the choice is dropped, whatever it was,
  and nothing else of the file changes. An unknown field, a broken file, a
  newer schema or a file that cannot be upgraded: exit 78 with the path, the file
  untouched. An upgraded file that cannot be written is a warning: the module
  works, and the next change writes it.

- **B42 - A model is accepted whole or not at all.** Source: `MODULES.md` §4,
  B19. `PUT` is refused with 400 and the file is not written when a field is
  unknown, a tunnel id is malformed, a tunnel is neither known to the core nor
  already in the stored model, a connection of the router is not one of B90, a proxy is not there, a rule names a missing group or rule set, a tag is
  repeated, a second rule has `autolist` (B107), a title is empty, too long or has a control character, an icon is not a name (B41), the configuration does not render, or `shoes check` refuses it (when
  the binary is ready). A stored tunnel that the user has deleted since stays
  valid (B47), and so does a stored connection that is of no use now.

  The answer is `shoes.invalid_model` with `details.field`, the place in the model
  by its own names and zero-based indices:

  | Refused | `field` |
  |---|---|
  | an unknown group | `rules[i].target`, `policy.rest` |
  | an unknown proxy | `rules[i].target`, `policy.rest`, `groups[i].members` |
  | an unknown tunnel, a connection of the router that cannot be used (B90) | `rules[i].target`, `policy.rest`, `groups[i].members`, `ruleSets[i].via` |
  | a rule without a condition | `rules[i]` |
  | a wrong value or an unknown rule set in a condition | `rules[i].domains`, `.domainSuffixes`, `.ipCidrs`, `.sources`, `.ruleSets` |
  | a group without members, a member twice, a wrong or taken tag | `groups[i]`, of two with one tag the later |
  | a title | `rules[i].title`, `groups[i].title`, `ruleSets[i].title` |
  | an icon | `groups[i].icon` |
  | a tag or a URL of a rule set, two ways to fetch one URL (B48) | `ruleSets[i]` |
  | a short interval while lists are kept (B56) | `ruleSets[i].updateInterval` |
  | no upstream, one that is not a DNS server URL, an encrypted one by an IPv6 address (B67) | `dnsServers` |
  | a Fake DNS pool | `fakeIp.ipv4Range`, `fakeIp.ipv6Range` |
  | a rewrite: its pattern, no address, an order shoes cannot keep (B17) | `rewrites[i]`, of two the later |
  | what is not an IP address in a rewrite | `rewrites[i].addresses` |
  | the directory of the lists (B56) | `ruleCacheDir` |

  shoes names no place, so what `shoes check` refuses has `details.stage`,
  `"check"`, and no `field`. A body that is not a model is `invalid_body`.

- **B43 - The right is the only "enabled".** Source: `MODULES.md` §2, "Manifest"
  below. Before every start of shoes the module asks `GET /exclusive`; it starts
  only as the holder. 409 `details.lock` and 500: not started, the state shows
  the reason. Not the holder: shoes is stopped and the module's NDMS objects are
  removed. Without the right the module keeps running and serves its API.

- **B44 - Enable and disable.** Enable: a binary that is not ready refuses with
  409 and the right is not taken, and so does a router without `iptables` (B98); else, after B55, `POST /exclusive`, 409 (`details.holder`
  or `details.lock`) and 500 are passed on; then the engine is started. A start
  that fails keeps the right, and the state shows why. Disable: take the DNS
  rules off (B94), stop shoes, remove the routes and the interface (with
  `policy.enabled` the interface stays, B99), then `DELETE
  /exclusive`. When the removal fails the right is not given back and the answer
  is 502; when it is that of the DNS rules, which lead to shoes, shoes runs on; when `DELETE
  /exclusive` fails the core's answer is passed on. After a disable that did not
  complete, at either step, events do not start shoes: the right may still be
  held. That ends when the user enables or disables once more, when the module
  starts again, or when the right turns out to be gone, which is then the normal
  loss of it (B43). The state keeps why: `shoes.not_ready` with what the binary
  is for a refused enable, `shoes.right_not_freed` with the core's answer for a
  right that was not given back.

- **B45 - Convergence.** Source: `MODULES.md` §4 step 4, `rust/AGENTS.md`. On
  start, on `connected`, on `tunnel.changed` and `tunnel.deleted`, on
  `iface.changed` of a connection in use (B91), and after a
  change of the model the module asks for the right, reads the tunnels, and the
  interfaces of the router when a connection of it is in use, and brings
  interface, configuration and routes to what they give. shoes is touched only
  when the rendered configuration differs (B10). When the read of the status
  failed, after a start or after a reload, the next of these reasons that finds
  the configuration unchanged reads it once more. There is no timer and no
  polling.

  A model counts as taken when the status that says so was read, not when the
  signal was sent. Until then, and after a refusal or a given-up reload (B37),
  routes and lists (B51, B59) follow the last model known to be taken, at each of
  these reasons and each status that is read. Without a shoes that answers the
  routes follow the wanted model, for then they only reject (B63). Failure: when
  shoes took a file and its status could not be read, shoes runs the new model
  and the routes are those of the one before until the status is read: addresses
  only the new model has go direct, and those only the old one had are routed by
  the new rules.

  `lastError` tells why the wanted model failed for as long as it is wanted and
  shoes serves another one. Neither an event, a line that shoes prints for
  another attempt nor a crash that shoes comes back from takes that away, and an
  error of the interface, the core or the controller meanwhile is in the journal
  only. While shoes does not serve, `lastError` tells why that is so. When a
  model saved later could not be sent, because the core gave no tunnels for
  instance, it tells that, and what becomes of an older one meanwhile does not
  replace it. With a shoes that serves the wanted model it has `shoes.ndms` for
  time servers that are still to be added (B68) and, before it,
  `shoes.policy_failed` (B99). Routes have an error of their own
  whatever the model (B61).

- **B46 - A configuration that failed is not sent again by itself.** Source: B12,
  B37. After a refused check or reload, a given-up reload, or shoes stopped by a
  second exit, events do not start or reload with the same configuration: a
  tunnel reports changes for as long as it lives, and each would be another
  attempt. A change of the model, a tunnel change that alters the configuration,
  or enable sends it. A configuration that did not pass the check stays the
  failed one when shoes then refuses an older one that waited. One exception: the
  clock of the router was set since the last try (B69).

- **B47 - A tunnel that cannot be used never means direct.** Source: task, core
  `link` (`MODULES.md` §1). The kernel name of a tunnel is `link.kernel`. A
  tunnel without a link (stopped, not created yet, or deleted) is bound to
  `awgm.nolink`, a device that does not exist: what rules, groups and list
  downloads send to it fails, as through a tunnel that is down. Nothing else in
  the configuration changes. A stopped tunnel whose device exists stays bound to
  that device. A connection of the router without a device is treated the same way
  (B89). The state lists the tunnels and the connections of the model, and those
  that proxies are reached through, that have no link (`unavailableTunnels`). A proxy that cannot be used is never direct
  either (B71).

- **B48 - A rule list that cannot be downloaded is named.** Source: decision of
  2026-12-22 (B35, Q18), shoes `src/rule_updater/bootstrap.rs` and
  `src/rule_set/mod.rs` at `0aa3b8a7`. Every list is written with a `name`: its
  tag, which is a valid name as it is. shoes takes one name for one source, and
  a source is its URL whatever the format, so lists with one URL share the first
  of their tags in byte order. A start or a rejected reload that fails for a
  list prints `rule bootstrap <name>: <error>`. The state then gives the tag,
  the URL without credentials, query and fragment, the tunnel it was tried
  through, the error and what may help: for a direct download, a tunnel. An
  error `the route to <address> is refused: <why>; no direct fallback` is what
  shoes says when the router's table keeps its dial out, after it has waited for
  the route (B58), and `the route to <address> leads into shoes' own TUN and no
  default route avoids it` when a rejecting route stands beside the one into the
  TUN (Q17); then the state also names a direct rule with that address before
  the rules that route or block it, which takes the route away. For a
  shared name it is the list of that tag. The next start or reload that succeeds
  clears it. shoes refuses two lists that have one URL and format and differ in
  tunnel or interval, so the module refuses such a model itself (B42): shoes
  would see it only for lists that rules use, and only while it is ready.

- **B49 - State.** `GET /api/m/shoes/state`: the binary (absent, unsupported,
  ready with version and build), what the build lacks (B33), the right (holder,
  lock, error), the member of each selector (`choices`), whether shoes runs and
  has answered, whether it is on its way (`starting`), the number of its
  configuration (`applied`), the interface, the DNS
  address for clients (`clientDns`, B52, always there), the tunnels and the
  connections of the router without a link (B47) and the last error, the number of routes still to be written and why some
  cannot be (B61), what became of each rule list that sends its addresses
  somewhere (B60, B62) and why the lists are not followed, if they are not (B59), or not kept (B56), the DNS servers that do not
  answer (`silentDns`, B102), the lists the route limit leaves out
  (`listsOverLimit`, B62) and the limit (`listRouteLimit`),
  the addresses of rules that get no route (`unrouted`, B65) and
  the destinations rejected while shoes does not run (`blocked`, B63), and whether
  the router's DNS address leads here (`dnsRedirect`, B98). A change is published as `shoes.state`, a change of the model as `shoes.model`.
  `GET /diagnostics`, the module's section of the diagnostics report (`MODULES.md`
  §6), answers the same, with the counts of B88.

  `right.lock` is the name of a service outside AWGM that has its lock, `FIRC`.
  For the holder it comes from the core (`MODULES.md` §2: 409 `details.lock`): the
  engine is not on. The core looks at no lock while the right is nobody's, so
  then the module looks itself, for a page has to say that FIRC runs before the
  user enables: it finds the inode of `/tmp/firc/fircd.lock` in `/proc/locks`.
  Nothing is taken, neither the right nor the lock, which a `fircd` starting at
  that moment would find busy, and `fircd --release` is not run. While that
  command runs for an enable (B55) the lock is its own, and `lock` is `null`; its
  end is published, also after a disable. With another
  module as the holder `lock` is `null`: `holder` says who. FIRC starting or
  stopping is no event: the state is read anew by each `GET`. What could not be
  read is `right.error`.

  `starting` is true from the moment an enable goes for the right until shoes has
  answered or is known not to: the interface, the check and the process take their
  time, and until there is one `running` is false as after a failure. `lastError`
  of the attempt before is gone meanwhile. With the right held, neither
  `running` nor `starting` means that shoes does not run, whether `lastError`
  says why or not. A restart after a crash (B12) is `starting` too, and so is an
  enable of a shoes that runs, until it is answered.

  `applied` is another number when a status that was read shows another run of
  shoes or another `generation` (`shoesReload`, shoes `src/control/reload.rs`)
  than the one before. shoes makes a generation at a start and at each reload it
  takes, an older file while a newer one waits and a reload of its own included;
  a refused reload makes none. The delay history belongs to the generation
  (B23), and a reload may change nothing else of the state: the new number is
  what publishes it and tells the page to test the tunnels again. Failure: when
  the status could not be read, the number follows with the read that succeeds
  (B45); until then the page may find no delays. Numbers are compared for
  equality only; they begin at the time of the module's start, so that one
  started again does not repeat them.

  `choices` gives, for each selector of the model, the member it uses (B34): the
  user's choice while the group has it, else the first. It comes from the data
  file, so it is there when shoes does not run and `nodes` answers 409.

  `ruleListsError`, `ruleCacheError` and `routesError` are `null` or `{"code",
  "message", "list"}`: a code for the page, English text for the details, and the
  tag of the list when it is about one (`null` in `routesError`).

- **B50 - The TUN interface is an `OpkgTun`.** Source:
  `singbox/router/fakeip_enable.go`, `fakeip_provision.go`,
  `ndms/command/interfaces.go`, `acl.go`. Asked for with
  `POST /ndms/interfaces` and the id `tun`: the core creates it, or refuses with
  409 and names the one that is there. Its interface list is not used for this:
  hooks keep it, and after a removal it can still hold the old entry. The module
  remembers the interface until it removes it or `iface.changed` reports
  `ifdestroyed`; a removal takes the recorded id and the labelled ones, and one
  that is no longer the module's stays, with its routes: a data file restored
  from a backup of another router names an interface that is somebody else's
  here (`b50_a_record_of_another_router_is_dropped_without_the_right`). Then,
  as 2.x configures it: `security-level public`, the address `172.18.0.1/30` and
  `fdfe:dcba:9876::1`, permit-all ACLs for IPv4 and IPv6, MTU 1500 with MSS by
  path MTU, up, in three writes: the IPv4 settings, the IPv6 ACL, the rest.
  Firmware without IPv6 ACLs answers `no such command`, which is tolerated of
  the IPv6 write only. A permit rule is not added to a list that the
  configuration of the interface (`GET /ndms/rci/show/rc/interface/<id>`,
  `ip.access-group` and `ipv6.access-group`) shows as bound: the rule is added
  before the binding, and adding it again makes the router log an error line.
  When the read fails or has another form, the rule is added and the answer
  `a duplicate was found` tolerated; that answer is not confirmed on a router.
  shoes creates the kernel device `opkgtunN` itself, as sing-box
  does in 2.x (shoes `docs/.../config/tun.md`). When the interface is destroyed
  from outside, shoes is stopped and both are made again. The router took the
  forms (KN-1810, 2026-12-24).

- **B51 - Routes lead into the TUN.** Source: `fakeip_enable.go`,
  `fakeip_cidr_routes.go` (`desiredTunCIDRs`). Static routes to the interface:
  the Fake DNS pools when Fake DNS is on, and the addresses of rules that send
  them to a tunnel, group or block and have no source or QUIC condition. Left
  out, because shoes itself would dial them into its own TUN: private ranges
  (B32), `/0`, ranges with an upstream DNS server, ranges that overlap the
  addresses of an earlier direct rule, and everything after a direct rule that
  has a rule set or no destination, since it may take any address (Q17).
  **What these exclusions do not cover** (a rule that goes direct by name while
  a routed address carries the name, a route that outlives its rule or list
  entry, a hostname shoes itself resolves to a routed address) shoes handles
  from `0.3.8-awgm.4` (Q24): such a dial leaves by the default route and does
  not come back. 2.x has the same gap from its code: `desiredTunCIDRs` does not
  look at direct rules and fakeip-tun binds no interface. The
  addresses inside rule lists get routes under the same exclusions (B60). Routes
  are written to `owned` before they are sent, reject (B63) and follow the model:
  while a shoes answers, once it has taken the configuration; while none does,
  at once.
  Every route carries the comment `awgm shoes` (2.x comments IPv4 routes only;
  its stand has NDMS keeping a comment on IPv6). By it the module takes over
  the routes the data file does not know, after "Reset module settings" for one
  (`MODULES.md` §4): when the interface is new to a run of the module, and
  before a disable or an uninstall removes it, it reads `GET /ndms/rci/ip/route`
  and `ipv6/route` and counts the entries to the interface with that comment as
  recorded. So they are written again while wanted and removed once not. A route
  somebody else added to the interface has no such comment and stays. Failure:
  a read that fails is a warning and the record is all there is. 2.x reads the
  same entries under `show/rc/ip/route`, which the core refuses to a module;
  that the paths without `show` answer was seen on a KN-1810 (2026-12-24: a
  disable goes through only then, B64), the form of the entries was not looked
  at.

- **B52 - Clients reach shoes by DNS.** Source: `DeriveTunDNS`
  (`singbox/router/config_fakeip.go`). With Fake DNS on, the router's own DNS address leads to shoes (B92), and no
  client setting is needed: no page offers `172.18.0.2` as a server to set. A client that was given it by hand, as in
  2.x, works as before. The state gives the address whether routing is on or off, for a page to name the server such a
  user has to take off the router. Before routing is switched off the page asks `router-dns` and, when the router names
  the address, confirms first. 2.x also redirects the DNS of chosen VPN server interfaces with netfilter rules
  (`fakeip_ingress.go`); that belongs to the servers module and is not here (Q19). Changed 2026-12-29 (R106).

- **B53 - Nodes, delay tests and selection.** Source: B23-B26. `nodes` lists the
  tunnels and the connections of the router (`iface:<id>`, B89) by id and the groups with their members and choice; `delay` tests a
  tunnel, a connection or a group; `select` chooses a member of a selector and publishes
  `shoes.state` once the choice is written, so that other windows read it. Not
  running: 409. `delayMs` of a tunnel is its latest test, `null` when that one
  failed. shoes keeps a test under the name it was made by: `POST delay` with a
  tunnel uses the tag, a group's own checks and `POST delay` with a group use
  `via.<tag>` (B34), so the module takes the later of the two.
  `members` and `now` of a group are ids of tunnels and of proxies; proxies and
  their nodes are B83-B86. The `via.<tag>` and `px.…` names and the controller
  secret do not leave the module.

- **B54 - Version of the caller.** `MODULES.md` §4: a request without the
  module's own `Awgm-Core-Version` is answered 409 `version_mismatch`.

- **B55 - FIRC is released before the right is taken.** Source: core
  `awgm-mod-firc` B25 and B28, `docs/release.md` in `hoaxisr/firc`, decision of
  the maintainer. A stopped or killed `fircd` leaves rules that no other engine
  may start on top of. In enable, before `POST /exclusive`: `GET /exclusive`, and
  when anybody holds the right, shoes included, nothing is run. When it is free
  and `/opt/bin/fircd` exists, the module runs
  `/opt/bin/fircd --config /opt/etc/firc/firc.conf --release` and takes the right
  only after status 0. Every other outcome refuses the enable; the answer and the
  state give the reason, and nothing is repeated by itself. Status 1 is in the
  answer only: FIRC can stop at any time and that is no event, so the state would
  go on naming a reason that is past; that FIRC runs is `right.lock` (B49).

  | Outcome | Answer |
  |---|---|
  | status 1: `fircd` still runs, or not everything is removed | 409 `shoes.firc_not_released`; enable can be repeated |
  | status 2: a `fircd` without the command | 409 `shoes.firc_outdated`, `FIRC has no --release command: update FIRC` |
  | another status, a signal, a failed start of the command | 502 `shoes.firc_release_failed` |

  The command is never run after the right is taken, when the core holds the lock
  of FIRC, and never with `--purge`. What it prints goes to the module's journal
  as `fircd: <line>`.

  It has no time limit and nothing polls it. The API answers meanwhile; a second
  enable waits for the same run. A disable answers the waiting enables with 409
  `shoes.enable_cancelled` and lets the command finish: stopped halfway it would
  leave part of what it removes, and its result then changes nothing. On SIGTERM
  the module does not wait: it ends, the enables are answered 503 or their
  connection closes, and the core kills the process group (`MODULES.md` §4),
  `fircd --release` included. The next enable runs it again. No FIRC release has
  the command yet: an installed FIRC without it refuses every enable until it is
  updated.

- **B56 - Rule lists are kept on disk only when the user sets it.** Source:
  decision of 2026-12-23, which replaces that of 2026-12-22 (Q20), shoes
  `src/rule_updater` and `docs/.../routing/remote-sources.md` at `0aa3b8a7`.
  `ruleCacheDir` is `null` unless the model says otherwise: a path without a
  leading `/` is inside the directory of `AWGM_DATA_FILE`, an absolute one is
  used as written, and `..` is refused. Without it a start without the network
  fails and the list is named (B48); the maintainer accepts that. With it shoes
  creates the directory (0700), and on a start takes a list from it, whatever
  its age, without the network; a list older than `update_interval` is then
  fetched in the background, and a failure keeps the copy. The first start with
  a list, and the first after a change of its URL or format, still needs the
  network. A change of the directory takes a restart (B10).

  - Disk use: one file per list, of the size of the download (at most 64 MiB,
    a limit of shoes), and empty lock files of shoes.
  - Writes: every refresh writes what it downloaded to a second file beside the
    copy, so for that moment a list takes twice its size, and renames it over
    the copy when it changed. So flash is written at every `update_interval`,
    changed or not.
  - While lists are kept, an `updateInterval` below 6 h is refused with the model
    (B42). Four writes of each list a day is what is left; the
    default of shoes and of 2.x is 24 h. Without the cache any interval goes.
  - **What the module can guarantee about space.** shoes writes the copies, not
    the module. Before it starts or reconfigures shoes with a cache, the module
    looks at the free space of the directory's file system: 16 MiB and the size
    of the largest copy there have to be free, or shoes is started without the
    cache and `ruleCacheError` says so. It looks again only when the
    configuration is otherwise another one. It cannot bound what a refresh
    writes, a first download included, nor what others put on the disk later.
    Without the cache shoes does not read the copies that are there either: on a
    disk that short a start without the network fails although they exist, and
    `ruleCacheError` says so. Reading them without writing is not something the
    configuration of shoes can ask for.
    While a list is not saved `ruleCacheError` names it, by what shoes says
    (B102): until a later refresh is saved, or the list is not needed any more.
    The list works from memory and the old copy stays.
  - Codes of `ruleCacheError` (B49): `noSpace`, too little free space, so no list
    is kept; `notSaved`, shoes could not save the list `list`; of several the
    first is named. While there is no space only that is said.
  - A list that leaves the model: shoes deletes nothing. The module removes its
    files from `shoes-rules` when shoes has settled on the model without it, at
    the next start at the latest. When the model keeps no lists there, `null` or
    another directory, the module removes at that moment all that shoes put into
    `shoes-rules`, and the directory when that leaves it empty. What else is
    there stays, a directory the model names inside it included. Files in a
    directory the model names stay until the user deletes them.
  - "Reset module settings" removes the data file only: the lists stay until
    shoes settles on the model without the cache.
  - A list's `name` (B48) is not part of these file names: giving or changing one
    fetches nothing.

- **B57 - Uninstall.** Source: `MODULES.md` §9. The core stops the module, so
  shoes is stopped too, and runs `bin uninstall` with the module's environment
  and access to `core.sock`; the limit of 60 s is the core's. What the module
  changed outside its own directories is undone:

  - first the chain `AWGM_SHOES_DNS` with every way into it, and the hook of B96;
  - the routes it added, that of B99 too, then every interface that carries its label and the
    one in `owned`; `owned` is cleared;
  - the time servers in `owned` (B68), whatever became of the interface;
  - in `shoes-rules` beside the data file, all that shoes put there, and the
    directory when that leaves it empty;
  - in a directory the model names, the files of the model's lists only: what
    else is there, files of removed lists included, stays.

  Routes are removed in writes of 100, and each write that succeeded leaves
  `owned` at once; then the interfaces go. The 2000 routes of lists (B62) take
  about 40 s at the rate 2.x measured, close to the core's 60 s, and written
  addresses add to it. When the core stops the hook there, the interface, the
  routes not yet removed, `shoes-rules` and the module's record of them stay, and
  the module stays installed (`MODULES.md` §9). A repeated uninstall goes on from
  the record and finishes. The interface is not removed first: that would rest on
  NDMS dropping its routes (2.x says so in `fakeip_disable.go`, not confirmed on
  a router), and if it kept them, no write could name them any more. Disable
  removes the routes the same way, with no such limit. When the router does not
  say which routes it has, the interface stays (B64).

  Exit 0: all of it is gone or there was nothing. Exit 1: something stays, each
  thing in a line of the log, and the rest is removed anyway. Repeating it, and
  running it after a cleanup that was cut short, is safe. A data file that cannot
  be read does not stop it: the interface is found by its label and the default
  directory by its name; a directory the model named is then not known, and
  neither are the time servers of the module (B68): the journal says that the
  record was not read and which of them may stay, and the exit code is that of the
  rest. The right of the group is not given back: the removal of the module erases
  it (`MODULES.md` §2). `fircd --release` is not undone: FIRC takes its traffic
  back when it starts.

- **B58 - A start is reported on a descriptor.** Source: decision of
  2026-12-22, shoes `src/ready.rs` and `docs/.../operations/cli.md` at
  `dd291094`. The module gives shoes the write end of a pipe as `--ready-fd`.
  The byte `1` means the start serves; then the controller is asked (B12, B37).
  A pipe closed without it means the start failed: it is noted in the journal,
  and the exit of shoes is handled as B12 says. A first start with a list to
  download can take up to 15 s longer: shoes waits that long, once, for the
  router to open the way to the server. A start that fails after the wait is
  tried once more (B12), so it gives up after about 30 s (31 s measured).
  Nothing of the module cuts it off: it
  sets no time on a start, and it answers the core's `POST /ready` (60 s) when
  its own start is done, without waiting for shoes. The module sends no signal
  for it: shoes closes the pipe on its way out and may still be saying why. Nothing
  of the output is read for the start; a reload writes nothing to the
  descriptor, and its end is still read from the output (B37, Q22). The end of
  the pipe is close-on-exec in the module and cleared in the child of shoes
  alone, so `shoes check`, `shoes -V` and `fircd` do not get it, and shoes does
  not pass it on. Failure: a shoes that neither writes nor closes stays not
  ready until a stop, with no time limit, as before with a line that did not
  come.

- **B59 - The ranges of the lists are followed.** Source: decision of
  2026-12-22 (Q16), shoes `src/control/rule_sets.rs` and `src/clash_api` at
  `0aa3b8a7`. While a rule that does not go direct has a rule list, the module
  holds `GET /shoes/rule-sets/changes` open as a WebSocket, once shoes has
  answered. A thread of its own reads it, and reads `GET /shoes/rule-sets` when a
  notice has another revision; the first notice comes at once. Lists are matched
  by name (B48), so two formats of one URL count as one list. There is no timer,
  no polling and no pause. The stream is closed on disable, loss of the right,
  SIGTERM, a restart or end of shoes, and when no rule needs it.

  Until the first answer of a run of the module, no route of a model with such
  lists is removed: the recorded ones stay and are added again, together with
  those of the written addresses (B63). Which of them a list no longer holds is
  learnt with the answer.

  A shoes that goes on can still end the stream or fail a read: the module waits
  5 s for it, and shoes answers 503 while it has no configuration. That is no
  event, so the stream is opened once more at once. A second loss is left alone
  unless there was a reason to converge or the lists changed since the first: a
  stream that ends each time would else be opened on and on. Failure: shoes keeps
  running and the state says why the lists are not followed. The ranges last read
  keep their routes; with none read yet, what is recorded stays. The next reason
  to converge (B45), or the next start or reload of shoes, opens the stream again,
  and its first notice brings the module back in step. Until then a list that
  shoes refreshed is routed as it was. Codes of `ruleListsError` (B49):
  `notOpened`, the stream could not be opened; `lost`, it ended or the ranges
  could not be read.

- **B60 - Addresses of lists get routes.** Source: Q16,
  `fakeip_cidr_remote.go`, `fakeip_cidr_routes.go`. The ranges of a list used by
  a rule that sends to a tunnel, group or block are routed into the TUN under
  the exclusions of B51, each range left out whole, as a written one. A list in
  several rules is judged by the first of them that can have routes; a list only
  in direct rules gets none. A direct rule with a list still ends the routing of
  everything after it: knowing what its list holds would allow to route what
  lies outside it, which is not done yet.

  Ranges of lists are merged where that leaves the same addresses, never into a
  default route, and a range that a written address or a pool covers adds no
  route. Written addresses and pools are routed as before, so no change of a list
  touches their routes. A merged route is less specific than its parts: where the
  router has a route of its own between the two lengths, that one now wins.

  A refreshed list, a changed model and a removed list write only the difference,
  removals first. shoes has changed its rules by then: until an obsolete route is
  removed, a connection to its address enters the TUN, matches no list and goes
  where the other rules say, which for direct means back into the TUN. Measured
  as in B51: a connection made then grows by hundreds of connections a second
  (debug build) until the route is removed; the growth then ends and the client's
  connection is lost.

  `omitted` counts the entries shoes cannot give as plain ranges: domains, ports,
  compound and inverted rules. A list of domains is normal and has nothing else,
  so it is shown per list in the state and raises no warning.

- **B61 - Routes are written a batch at a time.** Source: 2.x
  `ndms/command/routes.go` (`routeBatchSize`: 100, about 2 s on a KN-1810).
  Between two writes the module takes the next command or event, so an enable,
  a disable or a stop waits for one write and not for all of them, and the API
  answers. Each route is in `owned` before it is sent, and removals and
  additions go in separate writes, removals first. A write can fail after a part
  of it was applied, so routes of a failed addition count as there: they are
  removed once unwanted and added again while wanted. A removal is taken as done
  when the router answers `no such interface`, `no such route` or `file exists`
  (B51): 2.x `toleratesRouteRemoval`. Nothing is tolerated of an addition, where
  `file exists` is a real refusal (core `tolerate_file_exists`, rci B10).
  Failure: `routesError` of the state (B49) and only it: `lastError` has
  `shoes.ndms` for the interface and the time servers, not for routes.
  `notAdded`, the addresses of some routes go direct; `notRemoved`, some that are not wanted any more still go
  into the TUN; `notRecorded`, the routes are right and the data file is not.
  When removals and additions both failed it is `notAdded`. It is `null` once the
  routes are what they should be and while they are written again. With it, routes
  of `pendingRoutes` wait for the next reason to converge; without it all of them
  are being written. When the core says which commands of a write the router
  refused (`details.errors`), the others of that write are done, the writing goes on with the rest, and the refused routes wait for the
  next reason to converge; so one refused route holds no other back. An addition
  that fails without saying which ends the writing. A failed removal holds back
  the other removals, not the additions. The core logs each write, one line of
  up to 10 KB.

- **B62 - Lists have at most 2000 routes.** Source: Q23, decided; 2.x has no
  limit and only warns (`CHANGELOG.md`, the list `rknasnblock`). One constant,
  `LIST_ROUTE_LIMIT`, counts the routes of all lists after merging, not those of
  written addresses or pools. Lists are taken whole, in the order of the rules
  and of the tags in a rule. One that does not fit gets no route, and a smaller
  one after it may still fit. A list that outgrows the limit on a refresh loses
  all its routes. Its addresses go direct then unless the connection enters the
  TUN for another reason. The state has `overLimit: true` and the number of
  routes it needs (`routes`) in its entry of `ruleLists`, and the limit as a
  number, `listRouteLimit`; the journal warns with the same in words. `listsOverLimit` gives the same without
  reading `ruleLists`: the tag of each such list and the number of routes it
  needs, empty when the limit leaves nothing out.

  **Requirement for the page** (decision on Q23): the warning is noticeable,
  since that traffic goes past the tunnel. While `listsOverLimit` is not empty
  the page says so where the state of the module is shown, not only beside the
  list, and names the lists and the routes each needs.

- **B63 - What is routed is rejected rather than sent direct.** Source:
  decision of 2026-12-23 on Q17; 2.x `internal/ndms/command/routes.go`
  (`addRoutePayload`). Every route is added with `reject: true`, in both
  families, from the moment it is added, so that nothing has to be rewritten when
  shoes goes. One constant, `REJECT` in `tun.rs`, decides it. A removal names
  the route without `reject`, as `removeRoutePayload` of 2.x does. The routes
  are set as soon as there is an interface, whether or not shoes can be started:
  after a start that failed, a binary that is not usable any more, a list that
  did not download. A route written without `reject` by an earlier version is
  added again at the next start, which updates it in place (2.x says so of an
  identical route). The routes of `block` rules and of the Fake DNS pools reject
  too: for the first it is what the rule asked for, and clients of the pools have
  no DNS server while shoes is down anyway (B52). State: `blocked` lists the
  recorded destinations while no shoes answers; it is empty while one does. Not
  covered:

  - ranges that get no route (B51, B62) go direct as before;
  - ranges of a list that was never read, so never recorded;
  - what the rejecting routes mean for the router's own programs, tunnel
    endpoints among them, is part of Q21. A destination shoes
    dials direct inside a routed range leaves by the default route once the TUN
    exists (Q24, Q25), unless a rejecting route stays beside the route into the
    TUN (Q17).

  The link is set up before shoes is started and the routes are written right
  after, not when shoes says it is ready (B58): shoes may be waiting for them.

  Failure: a route the router refuses is not there, and its traffic goes direct;
  `routesError` of the state tells it, whichever model runs (B61).

- **B64 - Disable and uninstall take the routes off first.** A route goes, then
  the interface: an interface removed under a rejecting route can leave
  `unreachable` in the kernel until a reboot, which NDMS cannot remove (2.x
  commit `2a7c031fe`, F758, seen on a KN-1810 with 5.02.B.1). After a disable
  the traffic is direct again. When a removal fails, or the routes of the router
  cannot be read, the interface stays: disable answers 502
  `shoes.teardown_failed` and keeps the right (B44), uninstall leaves the
  interface, says so and exits 1 (B57). After a reset of the settings only the
  router knows the routes, so the record does not stand in for the read. One
  refusal is not a failure: `ndms_rejected` for `ipv6/route`, the answer to a
  path that firmware without IPv6 does not have. The routes that stay keep
  rejecting until a repeated run removes them. An `OpkgTun` that the user removes
  in the router's own interface goes before its routes: their `unreachable` stays
  in the kernel until a reboot. While the module holds the right it makes the
  interface and the routes again (B50); whether that ends the refusal was not
  checked.

- **B65 - A range without a route is said.** Source: review of 2026-12-23. A
  model is accepted although some of its addresses cannot be routed: with the
  default upstream `1.1.1.1`, a rule that sends `1.0.0.0/8` to a tunnel routes
  nothing and the traffic goes direct. State: `unrouted` lists, for each rule
  that does not go direct, the ranges that no route covers, with the index of
  the rule in `rules`, the tag of the list they come from if any, their number
  and why: a default route, a private range, a DNS server, an overlap with an
  earlier direct rule, a direct rule before it that may take any address, or a
  source or QUIC condition (B51). `code` says which: `defaultRoute`, `private`,
  `dnsServer`, `directOverlap`, `afterDirect`, `source`, `quic`; `by` is the index
  of the direct rule for `directOverlap` and `afterDirect`, else `null`; `reason`
  is the same in English for the details. The ranges written in the rule are all named,
  of a list the first 10. A range that another rule's route covers is not
  listed. What a list over the limit loses is said by `ruleLists` (B62). The
  journal warns when an entry appears or changes. The state follows the routes:
  it is computed when they are.

- **B101 - One value into one rule.** `POST model/rule-match` adds a name to
  `domainSuffixes` or a range to `ipCidrs` of the rule at `index`, checked and
  written as `PUT model` does it. The rule has to be `expected`, both when the
  request is read and when the model is written, else 409 `shoes.rules_changed`.
  A value the rule has is not added again. A rule without a name, a range, a
  list or the autolist takes every destination and is refused, 400 `shoes.rule_takes_all`: one
  more would narrow it.

- **B66 - A change does not need its client.** Source: `MODULES.md` (a broken
  connection does not interrupt an operation). `PUT model` and `POST select`,
  once their body is read, run to the end when the client goes away: the file is
  written, the resource is published, and shoes gets the new configuration.
  `POST enable` and `POST disable` run in the manager, which does not look at the
  client. A module that stops takes no new `PUT model` or `POST select`
  (503 `unavailable`), stops shoes and waits for those that have begun, which
  answer as ever; an enable that waits for `fircd --release` is not waited for
  (B55).

- **B67 - The default upstreams are encrypted, and two.** Source: acceptance of
  2026-12-25 on a KN-1810. The provider answered `A` and `AAAA` of
  `youtube.com`, asked of `1.1.1.1` in plain DNS, with a forged NXDOMAIN, so the
  site did not open although its rule led into a tunnel; with DNS over HTTPS or
  TLS it did. They are named by address, so that no name is looked up first.
  Several upstreams without options of their own are one pool (shoes
  `src/dns/builder.rs`, `try_build_hickory_pool_from_plans`): two are asked at a
  time and the first answer to the question is taken, whatever its code
  (`src/dns/exchange.rs`, `exchange_inner`, `check_answer`). So the other
  upstream helps when one cannot be reached, is silent or has a wrong
  certificate, and does not when one answers SERVFAIL or REFUSED first. A forged
  NXDOMAIN is an answer too: a plain upstream beside an encrypted one brings the
  forgery back, for it is the faster. A stored model keeps its upstreams.

  Checked with shoes `0.3.8-awgm.5` through an HTTP listener: with one of two
  unreachable or silent names resolve, with a forging `udp://` beside DNS over
  HTTPS they do not. Queries of clients come through the TUN and take
  `exchange_inner`, which was only read, as was what SERVFAIL and REFUSED do.

  An encrypted upstream by an IPv6 address is refused with the model: shoes
  takes the name for TLS from the URL with its brackets (`src/dns/parsed.rs`,
  `parse_with_server_name`), `[::1]` is no name, and every query fails while
  shoes runs. A stored model with one, even beside an upstream that works, does
  not start (`shoes.config`) until it is taken out; no 3.0 was released with
  such a model.

  Limits: a certificate needs the right time, and the clock of the router is at
  1970 from a reboot until NTP; until then such an upstream answers nothing. Not
  checked on a router. B68 is there so that the router can set its clock.

- **B68 - The router gets time servers by address.** Source: R063, decision of
  the maintainer of 2026-12-25. The router's own time servers are names. When its
  DNS is shoes (B52), they are looked up through encrypted upstreams, which need
  the right time: after a reboot neither comes first. So an enable that has taken
  the right reads `GET /ndms/rci/ntp` and, before shoes is started, adds
  `89.109.251.21` and `194.190.168.1`. Any server of the configuration replaces
  the router's own ones, so when the user has none, `1.ntp.keenetic.ru` and
  `2.ntp.keenetic.ru` are added after them. What is there already is not added
  again and not recorded: the router logs an error for it, and it is the user's.

  What the module adds is in `owned.ntp`, written before the command, as with the
  routes (B51). After a write that failed the servers are read once more and what
  is recorded is what the router has of it, without those it refused by name,
  which somebody added in between. A refusal of the whole request names its first
  command only, so the numbers alone do not tell. When that read fails too, all
  that was asked for stays recorded until the next one.

  An adding is done when the router has all that was asked for, whatever its answer
  was. One that had no answer (the time ran out, the connection broke, the core or
  RCI was not there) is done again on the next reason to converge (B45), and on no
  timer. One that the router answered with a refusal, or in a form that is not
  known, is not: as in B46 each event would be the same command after the same
  refusal, with a save of the router's settings and two writes of the data file. It
  is tried again by an enable and at a start of the module. `owned.ntpUnfinished`
  keeps an unfinished adding over a restart of the module and of the router, and a
  state that did not change is not written again. Until it is done, `lastError` of a
  shoes that serves is `shoes.ndms`. Once it is done only another enable adds: a server the user removed
  is not put back by an event or by a restart of the module, which ask the router
  for nothing here and keep the record. A disable or the loss of the right ends an
  unfinished adding.

  Once the right is given back or found gone, the module reads the servers again
  and removes those that are recorded and there. A disable that fails before that
  leaves them with the right. After a refused removal the record is what is still
  there.

  A removal is `{"ntp":{"server":[{"server":"<address>","no":true}]}}`, one
  command for each. The key is the point: `no` without `server`, or with the name
  under another key, removes ALL the servers of the router, the user's included.

  "No servers" is an object without `server` or an empty one: a KN-1810 with 5.2.2
  answers `{}`, or `{"sync-period":{"period":1440}}` when only the period is set.
  What is not an object, or has a `server` that is not a list of strings, or a
  `status`, by which RCI tells of an error, is a form that is not known: nothing is
  added or removed, the record stays, and what is said has the kind of the value and
  names of keys, not the settings in it.

  Failure: routing is switched on or off as ever, whatever the router says to this;
  the journal has a warning. What a disable could not remove stays recorded and
  goes on the next reason to converge, at the next disable or at uninstall, which
  counts it as left behind (B57).

  Accepted (R063). An entry of the router has no label, so a server of the module
  and one of the user's with the same address cannot be told apart:

  - after "Reset module settings" the servers stay in the router, and the module
    takes them for the user's from then on;
  - when the module dies between the record and the command, or neither the write
    nor the read after it is answered, an address that the user then adds by hand
    is removed by a disable;
  - when the user removes a server of the module while routing is on and later adds
    the same one, a disable removes it.

  Also accepted: that an adding is to be done is in the data file from its first
  read of the servers on. When the module ends between taking the right and that
  read, a moment later unless the core does not answer, the right is held without
  the servers until the next enable. To record it before the right is taken would
  cost each enable a third write of the file, and one more for a right that is
  refused.

  Known limits. A write without an answer that the router carries out only after
  the module has read the servers again leaves servers that are not recorded, and
  no disable removes them. And the addresses of the two servers are not taken out
  of the routes, as those of the DNS servers are. A rule of the user's with a range that has
  `89.109.251.21` or `194.190.168.1` in it, to a tunnel or to `block`, takes the
  time of the router along: into a tunnel that itself needs the right time, or
  nowhere, and also while shoes does not run (B63).

- **B69 - A start that failed before the clock was set gets one more try.**
  Source: R063, decision of the maintainer of 2026-12-25. From a reboot until NTP
  no list can be downloaded over https, so without copies on disk (B56) shoes
  gives up (B12), and by B46 nothing would start it once the time is right. The
  module notes the clock at each start of shoes. When shoes does not run and the
  clock was set since its last start, B46 does not hold: `clock.set` of the core
  sends the same configuration again, and so does any other reason to converge
  (B45). The clock is also looked at when shoes exits for the second time, since it
  can be set, and the event come, while shoes is failing.

  That is one start, with its one restart (B12), for one setting of the clock,
  whatever the start failed for: whether the time was the reason is not known. The
  router reports every NTP update, not the first only; one that leaves the clock as
  it was, or finds shoes running or routing off, does nothing.

  A clock was set when, against the time that passed, it moved by more than an
  hour, in either direction. An update of a clock that is right moves it by
  seconds. No date is compared: what a router starts with, 1970, the date of its
  firmware or a saved time, does not matter. Failure: a clock that was wrong by
  less than an hour gives no try.

- **B70 - The card of the overview.** Source: `MODULES.md` §6. `GET card`: the
  state of the page (off, working, DNS not answering (B102), starting, not working) with its tone and, with
  the right, the number of rules and, while shoes serves, a row per group. The
  proxies are not here: the overview has a card of theirs (R105). A group has
  the server it uses and its delay, none for a tunnel without a connection; of a
  proxy the server is said as its title and the node in use (`Title: node`), with
  the delay of that node, or as the title alone while it has none. Without
  the right it is the one row, and shoes is not asked. The groups are waited for
  2 s; a shoes that is silent or broken leaves the card without them. A long name
  or title is cut so that the delay stays. More groups than rows left end in a
  row that counts them. `shoes.card` is published with a saved model, a choice
  (B34, B85), a saved change of proxies or sources, a command, a change or a
  removal of a tunnel of the model while shoes
  serves, and a change of what the card shows of the state (running, starting,
  ready, the code of the last error, a reload, the tunnels without a connection, whether DNS servers answer).
  Nothing is polled: a choice an url-test group makes by itself and a new delay
  are shown at the next of these, and a lock of another service that appears or
  goes has no event of its own, so it too is seen at the next of these.

- **B71 - A proxy is a group of its nodes.** Source: R104, shoes
  `src/config/types/client.rs`, `quic_client.rs`, `transport.rs` and `xhttp.rs`
  at `1665c5b0`. The group is `px.<id>`, of a kind of B34 with the same check; a
  node is a client `px.<id>.<key>` in it. Ids and keys follow the rules of a tag
  (B14). The key is made of the source and the name of the node, not of its
  credentials, so a server that changes its keys stays the same node. The nodes
  are in the order of the proxy: those the user put first (`order`, their keys),
  then the others as they came; the answer of B73 has the same order
  (`nodeOrder` beside it), whatever `pick`. A node goes out by the router's own routing,
  or with `bind_interface` through a tunnel or a connection of the router (B89). A TCP protocol is written inside its
  transport and that inside TLS or REALITY; Hysteria2 and TUIC have
  `quic_settings` beside them. A pinned certificate is written with
  `verify: false`: shoes would ask for a known authority as well. An empty value
  is left out. `pick` gives the kind: `manual` a selector, `fastest` a url-test and
  `first` a fallback group.

  AnyTLS, NaiveProxy and ShadowTLS (engine `0.3.8-awgm.5`; on 2027-01-01 its
  `mipsel` build under QEMU carried connections to sing-box 1.14.11 over each).
  AnyTLS (`anytls://`, Clash `type: anytls`) and NaiveProxy
  (`naive+https://`) are written inside TLS or REALITY like any TCP protocol,
  NaiveProxy always with ALPN `h2`. The three idle-session settings of AnyTLS are
  written when they are numbers; the engine takes 30 s for one of 5 s or less.
  ShadowTLS is version 3 around Shadowsocks alone: the `shadow-tls` plugin of a
  link or of a Clash entry, with `host` (the name of the handshake), `password`
  and `version=3`; another version, plugin or option makes the node unsupported,
  and so does `shadow-tls` or `v2ray-plugin` as a parameter of its own, as
  Shadowrocket writes them.
  The engine checks no certificate there, the password proves the server, and it
  sends a hello of no browser (note `fp`). UDP of such a node is UDP over TCP
  (UoT v2) inside the Shadowsocks stream, as of a plain Shadowsocks node: the
  server has to speak it. AnyTLS carries UDP the same way over its own stream;
  NaiveProxy carries none. NaiveProxy over QUIC (`naive+quic://`) is unsupported
  (`naive_quic`); `extra-headers` is not sent (note `extra_headers`).

  shoes gets every proxy, named by a rule or not, with the nodes that can be used:
  read, on, and not at an address of a Fake DNS range, for which shoes refuses the
  whole file (`src/config/fake_dns.rs`; an IPv4 address inside an IPv6 one
  counts). Of two nodes with one key the first is written. A proxy that is off, has
  no such node, or has an uplink without a link has one member on `awgm.nolink`:
  what goes to it fails and is never direct (B47). With a lost uplink the nodes are
  not bound to `awgm.nolink` instead: shoes opens the socket of a Hysteria2 or TUIC
  node when it takes the file, and without the device refuses all of it (`No such
  device`), though `shoes check` does not. When the uplink is back, the reload finds
  the chosen node again (tried as below).

  A server named by a domain is looked up when it is dialled: for a client by the
  DNS servers of the model, which shoes dials past the rules (`src/dns/builder.rs`),
  and for a check of a group or of `POST delay` by the resolver of the system, that
  is the router's own (`src/process.rs`; shoes has no setting for it). Neither gives
  a Fake DNS address: such an answer is refused. So the two can differ: a name the
  router does not resolve fails its checks, and before the clock is set the default
  DNS servers do not answer (B67, B69), so a node with a name can be alive in the
  checks and give clients nothing. A node without an uplink whose address the router
  sends into the TUN is dialled by the interface of the default route
  (`src/loop_guard.rs`). Tried with `0.3.8-awgm.5` under qemu in a network
  namespace, TCP and QUIC; the refusal of a Fake DNS answer is read, not tried.

  The name and the notes of a node are not
  written, and a change of them alone reloads nothing. Nor is the node the user
  chose: like the member of a group it is told to the running shoes (B34), as
  another file would mean a reload. Failure: refused for an id or a key that is
  taken or is no tag, and for an uplink that is no interface name. A reload is
  for a change of the nodes shoes gets, of `pick`, `uplink` or `enabled`; one of the
  title, the icon, the chosen node or the notes is none (B10).

- **B72 - Proxies in the data file.** Source: R104. A proxy: `id`, which is a tag
  (B14), `title` and `icon` (B41), `enabled`, `pick` (`manual`, `fastest` or
  `first`), `uplink` (the tunnel its servers are reached through, or none),
  `sources`, `disabled` (the keys of the nodes that are off, B71) and `chosen`, the
  key of the node the user chose. A source has an `id`, its `nodes`, each with a name and
  the link or the Clash entry as it came, and a `subscription`, `null` for pasted
  links: `url`, `profile` (`clash`, `v2rayN`, `happ`), `headers`, `hwid`, the
  conditions `keep` and `drop`, `refreshHours` (24 unless the user says otherwise,
  0 for only when asked) and `fetchedAt`. The nodes of a subscription are those its
  conditions took, so they are there after a reboot without the network.

  A proxy is refused with `details.field`, a place in it, as in B42:

  | Code | Refused |
  |---|---|
  | 400 `shoes.invalid_proxy` | the id, the title, the icon |
  | 400 `shoes.invalid_source` | an id that is no tag or is there twice, an address that is not `https://`, a name of a header that is wrong, set by the module or there twice, a value of a header that is not printable ASCII, an empty condition |
  | 400 `shoes.sub_https_only` | a subscription at `http://` |
  | 409 `shoes.sub_none_kept` | conditions that leave no node of a subscription |
  | 409 `shoes.too_many_nodes` | more than 200 nodes in a proxy after the conditions; `details` has `nodes` and `limit` and no `field` |

  The address, the values of the headers, `hwid`, the links and the Clash entries
  are secrets: they are in the data file (0600) and not in the journal, a refusal
  or an answer. A proxy that a rule or a group names is in
  use (`usedIn`).

- **B73 - What is answered of a proxy.** Source: R104. Another type than what is
  kept, without its secrets: of a subscription the host alone, its settings,
  whether it has headers of its own (`hasHeaders`, no name and no value), and
  what the last download told (`error`, `usage`, `skipped`; B82); of a
  node its key, source, name, protocol, host, whether it is on, why shoes does not
  get it (`unsupported`: what shoes cannot do, `bad_link`, or `fake_range` for an
  address of a Fake DNS range, B71) and what of it is not applied (`notes`). A choice
  whose node is gone is not answered.

- **B74 - A proxy is made, edited and removed.** Source: R104. A new one has its
  name and icon, is on, chooses by hand and goes out as the router does; the
  module gives the id, random, never one used before. An edit assigns what it
  sends and nothing else; `null` takes `icon` or `uplink` away, `order` is the new
  place in the list, from 0, past the end meaning the end. `nodeOrder` is the
  whole list of the keys of the nodes to put first: a key twice, or one that is
  neither of a node of the proxy nor in the order before, is refused
  (`details.field` `nodeOrder[i]`); the keys without a node are then dropped, so
  the list does not grow. A download leaves it: a server that comes back takes
  its place again. A removed source takes the keys of its nodes with it. An
  `uplink` the core
  does not know, or a connection of the router that B90 leaves out, is refused
  (`details.field` `uplink`), one that is stored and gone
  since holds no edit up, as in B42. A proxy in use (B72) is not removed: 409
  `shoes.proxy_in_use` with `details.rules` (indices), `details.groups` (tags) and
  `details.rest` (B99),
  asked in the mutator that removes, so that a model written
  meanwhile is seen. Every change is checked whole (B72) in its mutator, then
  published as `shoes.proxies` and converged as a saved model is.
  Why a configuration failed (B45) is said of the model and the proxies it was
  made of: an edit of either takes it off `lastError`, unless the configuration
  comes out the same.

- **B75 - Pasted links.** Source: R104. The text is read as the body of a
  subscription. Every link of a known scheme is kept, a broken one too: it is a
  node with `unsupported` `bad_link`. The answer of the paste says how many lines
  held no such link (`skipped`) and their numbers from 1 (`skippedLines`, empty
  for Clash YAML), and quotes none. A text without a single one is 400
  `shoes.no_links` and nothing is written.

- **B76 - Sources are added, edited and removed.** Source: R104. A subscription
  is added and gets another address by a preview (B79). An edit keeps what it does
  not send. New `keep` or `drop` are applied at once, without a download, to the
  nodes that are there: what they let in comes with the next one. The limit of B72
  is counted after them. A node that goes takes its switch and the choice with it.
  A body here is refused with a fixed text: the text of the parser would quote it.
  The journal gets the ids and the number of nodes. `GET .../reveal`, asked for by
  name, answers `{url, headers}` or `{links}` with `Cache-Control: no-store`.

- **B77 - A subscription is downloaded.** Source: R104, 2.x
  `subscription/fetch.go`, `header_profiles.go`. `awgm-fetch request` asks, with
  the address in its stdin and not in its arguments: https, 30 s, 16 MiB, at most
  5 redirects, as the router goes out itself and through no tunnel. The
  `User-Agent` is that of the profile. `happ` has also the device headers of 2.x
  and `X-HWID`, made once for a source: a panel counts devices by it. A header of the
  user replaces one of the profile, whatever the case. `Subscription-Userinfo`
  gives `usage`; a body is read as in B75. A failure has a code and
  quotes nothing, neither what the server said nor what `awgm-fetch` did:

  | Code (502) | The download |
  |---|---|
  | `shoes.sub_unavailable` | got no answer, or one over a limit |
  | `shoes.sub_tls` | met a certificate that is not valid |
  | `shoes.sub_clock` | met one that is not valid yet: the clock is not set |
  | `shoes.sub_status` | was answered another status than 2xx, `details.status` |
  | `shoes.sub_format` | got neither Clash YAML nor links nor their base64 |
  | `shoes.sub_empty` | got a list without a server |

- **B78 - A subscription is shown before it is saved.** Source: R104, decision
  of the maintainer: all is downloaded and shown, the user chooses, then it is saved.
  `POST sources/preview` takes one of:

  - `{url, profile?, headers?, keep?, drop?}`: a new subscription;
  - `{proxy, source, url?, profile?, headers?, keep?, drop?}`: a kept one; what is
    not sent is that of the file;
  - `{preview, keep?, drop?}`: other conditions for what is downloaded, without
    another download.

  The answer is `preview`, an id, `usage`, `skipped` and all `nodes`: `name`,
  `protocol`, `server`, `unsupported` and `notes` as in B73, `countries` as the
  conditions see them, and `state`: `in`, `dropped` or `not_kept`. Nothing is written.
  The last preview is kept, in memory. The request ends with its client, and the
  download with it: `awgm-fetch` runs one at a time.

- **B79 - A subscription is saved by its preview.** Source: as B78.
  `POST proxies/{id}/sources` takes `preview`, `PUT .../sources/{sid}` too:
  the address, the profile, the headers and the device are those it was
  downloaded with and come in no other way, so that what is saved is what was
  shown. The conditions are sent again: without them a new source has none and a
  kept one its own. A saved preview is gone. So is one that another took the
  place of, that a start of the module lost, or that is of another source: 409
  `shoes.preview_gone`.

- **B80 - A download is applied when it changed something.** Source: R104. The
  same path for `POST .../refresh` and the schedule. The conditions, as they are
  when it ends, are applied, and the nodes compared with the kept ones. Others:
  the file is written, `shoes.proxies` published, and B45 follows. The same:
  nothing is written and shoes is left alone; `shoes.proxies` is published for
  the time and `usage`. A failure, also 409 `shoes.sub_none_kept` or
  `shoes.too_many_nodes`, leaves the nodes there are and is said in
  `error` until a download that is none. A source is downloaded once at a time: 409
  `shoes.sub_busy`. When the source was given another address, profile or headers
  meanwhile, the download is thrown away. The journal gets ids, the number of
  nodes or the code. A stop of the module ends a download.

- **B81 - Subscriptions are downloaded by themselves.** Source: R104; 2.x looked
  each minute. Each `refreshHours` from the begin of the last download, whether
  it failed or not: there is no try before the next period. One timer is set to
  the source that is due first. A change of the data, a set clock and a new
  connection to the core set it anew. 0 is never. A proxy that is off is
  downloaded for too, and without the right to route.

  After a start the time in the file counts, and an overdue source is
  downloaded at once. A router without a clock of its own starts with a time of
  the past. A `fetchedAt` in the future means that, and the source waits for
  `clock.set`; when it is still in the future then, the source is due. A download
  that failed before the clock was set, as told in B69, gets one more try when
  it is, also when `refreshHours` is 0. Failure: a router that starts without a
  network and with a clock that is off by less than an hour waits a period.

- **B82 - What of a download is written.** Source: R104; the flash of a router
  wears. With other nodes the file has `fetchedAt` too. Otherwise it stays in
  memory, is answered from there, and is written once, when the module stops, so
  that a start does not download again. `error`, `usage`, `skipped` and the
  preview are in memory alone and gone after a start. Failure: a module that is
  killed, or a power cut, leaves the older time: one download more.

- **B83 - The nodes of proxies.** Source: R104, shoes `src/clash_api/dto.rs`.
  `nodes` has `proxies`: each proxy of the data file with its `id`, `name` (the
  title), `now` (the key of the node in use), `udpNow` (that of an automatic
  group for UDP) and the nodes shoes has, in its order: `key`, `name`, `delayMs`
  (the latest test, `null` when there is none or it failed), `failed` (there was one
  and it did not get through) and `udp`. A node that
  is off, cannot be used or is not yet with shoes is not listed (B73 has all);
  the stand-in of a group without nodes (B71) is no node.

- **B84 - Testing the nodes of a proxy.** Source: R104, B24. `delay`
  `{proxy, node}` tests one and answers as of a tunnel; `{proxy}` tests every
  node shoes has of it, 16 at most at a time, and answers as of a group:
  `members` by key, those that did not answer absent. So a node that is off or
  cannot be used is never tested. A node the proxy does not have is 404
  `shoes.no_node`; one that is off, cannot be used or is not with shoes now is
  400 `shoes.node_unused`. A failure of the controller is the answer; a test
  that met it starts no other. Nothing is tested on a timer.

- **B85 - The node the user chooses.** Source: R104, B34. `select`
  `{proxy, node}` in a proxy whose `pick` is `manual` (else 400
  `shoes.not_selectable`): the node has to be on and usable (B84's codes). shoes
  is told, the key is written as `chosen` and `shoes.proxies` is published; a
  choice that is not written is taken back as in B34. While the group of shoes
  does not have the node (the uplink of the proxy has no link, the proxy is off,
  a reload is on the way) only the file is written. A running shoes goes by what
  it was told, not by the data file, so after each reload and start the module
  tells it the chosen node of every manual proxy that has it in the configuration
  shoes runs. A selector of the user takes a proxy among its members:
  `{group, proxy}`.

- **B86 - A choice is no configuration.** `chosen` does not count when the module
  asks whether the data is still that of a configuration that failed (B45): a
  choice leaves `lastError` as it is.

- **B87 - The journal and the state do not name the servers of proxies.** Source:
  P43, P45. A line of shoes (B9) and the words of a failure (`lastError`, the
  refusal of `shoes check`) are cleaned of what the module gave shoes of the
  nodes: the server, the TLS or REALITY name, the host of WebSocket and XHTTP
  become `px.<id>.<key>`; uuid, passwords, keys, the path and headers of the transport,
  of 6 characters or more, become `***`. The address a name was resolved to is
  not known to the module: every public address goes from a line that names a
  server, and from what follows `TCP connect to`. What was learned stays until
  the module ends, so a removed node stays hidden. Not covered: shorter values;
  another spelling of a value; an address shoes says in other words and without
  the name; a value cut in two by the end of a line of 1024 bytes. Of a DNS
  server given with a path (`https://`, `h3://`) the path and what follows it go,
  for they can be personal; the host stays, as in the module's own words. Rule
  lists and tunnels are not touched.

- **B88 - The proxies in the diagnostics report.** Source: P45. `proxyCounts` of
  `GET state`: the number of proxies and sources, of nodes by protocol (of an
  unknown type as `other`), of those shoes does not get by the reason, and the
  codes of the refused downloads (B82). No name, server or address.

- **B89 - A connection of the router is an exit like a tunnel.** Source: R119. What
  the user made in the router itself (WireGuard, OpenVPN, SSTP, L2TP, PPPoE) can be
  a target, a member of a group, the way a list is downloaded (`via`) and the way to
  the servers of a proxy (`uplink`). Its name is the id of the NDMS interface,
  `Wireguard0` or `WifiMaster0/WifiStation0`: `{"iface": id}` where a tunnel is
  `{"tunnel": id}`, and `iface:<id>` where a tunnel is its bare id (`via`, `uplink`,
  `unavailableTunnels`, the nodes) and in the configuration of shoes. An id is a
  letter, then letters, digits, `/`, `.`, `_` and `-`, 64 in all; no tag has a
  colon. The values of tunnels keep their form, so a file from before is read as it
  is and they did not change the schema.

  The device is the `kernel` of `GET /ndms/interfaces` and nothing else: it is not
  made from the id (`PPPoE0` is `ppp0`, `Wireguard0` is `nwg0`) and is not written
  to the data file. Without one, without the interface, or without the device
  in `/sys/class/net`, B47 holds: `awgm.nolink`, never direct. A device whose flags
  do not suit (B90) counts as none.

  The interfaces are read only while a connection of the router is in use: a
  module that uses tunnels alone does not depend on the answer of the router.

  The router says nothing when `ip global` or the description of an interface
  changes, so the list of the core keeps the old one. `GET ifaces?fresh=true` has
  it read anew. The panel asks so when a person opens the routing page or a proxy
  page, comes back to its tab, opens a rule or a window of it, or presses retry;
  never for an event (`shoes.ifaces` comes with every burst of hooks). If the
  router does not answer, the core gives the list it has.

- **B90 - Which connections can be chosen.** Source: R119. An interface with
  `global` that is not `own` (`MODULES.md`, "Чтение": tunnels of the core,
  interfaces of modules and of FIRC) and whose device has `IFF_POINTOPOINT` (0x10) or
  `IFF_NOARP` (0x80) in `/sys/class/net/<kernel>/flags`. The kind and the name are
  not looked at. shoes sends UDP from a socket that is bound and not connected, and
  through Ethernet such a datagram does not find the gateway of the interface
  (measured in network namespaces, 2026-12-29), so Ethernet, VLAN and a Wi-Fi
  client are left out.

  `GET ifaces` lists them, `{"id","name","state"}`: `name` is the description, or
  the id without one; `state` is in the words of a tunnel: `stopped` for an
  interface that is switched off, `error` for a device that does not suit, `running`
  with a device and a link, `starting` otherwise. One in use is listed for as long
  as the router has it, whatever became of it. Another one in a model (B42) or an
  uplink (B74) is refused with the reason in the message.

- **B91 - Events of the router's interfaces.** Source: R119, B46. The hooks of every
  interface arrive as `iface.changed`. Those of an interface nobody uses do
  nothing: no reads, no reload, no write, no publication; only the addresses of the
  router are read again for B95, when shoes serves with Fake DNS. One of a connection in use, any
  hook, converges (B45) and publishes `shoes.ifaces`; shoes is reloaded only when
  the device is another one, as after the connection was made again. There is no
  hook for a new description, and none is told of a connection that was just
  made: the page reads the list again when the user returns to it.

- **B92 - The router's DNS address is answered by the module.** Source: R106, fircd `src/netfilter/port_remap.c`.
  While the rules stand, a query to port 53 of a LAN address of the router, UDP or TCP, from any interface, has its port
  rewritten to one the module listens on at that same address. LAN addresses are the IPv4 addresses of the `Bridge`
  interfaces in `GET /ndms/interfaces` without `ip global` (`global`), which is a way to the internet. The rules live
  in the chain `AWGM_SHOES_DNS` of `nat`, entered from the first line of `PREROUTING`. A client needs no DNS setting.
  The core learns of `ip global` from no event, so an enable has the list read from the router itself; a bridge that
  becomes a way to the internet while the rules stand keeps them until the next enable, or until the core has read the
  list for another reason and an interface changes. Not covered: a device that asks another resolver, DNS over TLS or
  HTTPS, queries over IPv6, the router's own queries. A bridge whose address is `0.0.0.0` has none.

- **B93 - shoes judges every name, the router answers what no rule names.** Source: R106. The module passes the query
  to shoes on `judge.sock`: a group whose resolver is the router at `127.0.0.1:53`, with the rewrites of the model and a
  Fake DNS pool nobody routes, `240.0.0.0/8` and, when the model has an IPv6 pool, `100::/64`. An answer from that pool
  means a rule names the query: the module asks `fake.sock`, which shares the pool of the TUN, and sends that answer.
  Any other answer is sent as it is. An address of the judging pool is never sent. Nothing is cached. A range, a
  rewrite or a resolver of the model inside the judging pools is refused.
  The judging group asks the router over UDP, and over TCP when that answer is truncated or does not come within 3 s:
  shoes does not retry a truncated answer over TCP unless that server is named, and passes it on as it is. When TCP
  fails too, the truncated answer is what the client gets. A silent router is `SERVFAIL` after 5 s.
  shoes hands some queries to its resolver without looking at the rules, and the answer would be the real address. The
  module answers these `NOTIMP` itself: `ANY`, a class other than `IN`, a query with `TC`, with a non-zero RCODE (that
  of EDNS too), or with any record besides the question and `OPT`. Before every start of shoes the module removes both
  sockets an earlier run left: shoes retires one only with an answer of `unix_diag`, which KeeneticOS does not have,
  and would refuse to start.
  The servers of the settings are a group of their own, `awgm-dns`, which the TUN and `fake.sock` use, and the router is
  `awgm-judge`: by these names shoes says whose servers are silent (B102). Without Fake DNS there is only the first.

- **B94 - The rules outlive a restart of shoes.** Source: R106, B12. They are set when shoes is ready for the first
  time (B58) with Fake DNS on, and stay through a crash and its restart (B12), a reload and a stop-and-start of B10.
  While shoes does not answer, a query waits for it to be ready, no longer than 6 s, then is answered `SERVFAIL`; no
  real address is given meanwhile. The first query that waited in vain for a shoes that is still starting ends that:
  the rules go, the router answers, and they are set again when this shoes, or one started after it, is ready. It is
  looked at once for each start; no query, no change. The 6 s are those of a module that is not in the middle of a call
  to the core: while the TUN is made again and NDMS does not answer, the rules go when that call has ended. A shoes
  that hangs after it was ready keeps its rules: all the traffic to its TUN stands still then as well. Once shoes is
  stopped for good nobody waits. The rules are removed when shoes is stopped for good or on request, on disable, when
  Fake DNS goes off, when the module ends, and by the uninstall hook: then the router answers. A start of the module
  removes what an earlier run left, before anything else. They go before shoes is told to leave, and the state says
  that it is stopped after that. An interface of the module that is made again is a restart as well. Rules that cannot
  be taken off lead to sockets that stay open, the state says that they stay (B98), and every event of the core or of
  shoes tries again until they are gone, a query that has no answer from a shoes that is stopped too; when the module
  ends with such rules its exit code is 1, for the core to call `bin release` (B96).

- **B95 - Addresses follow the router.** Source: R106. On every `iface.changed`, whatever the interface (B91 is about
  exits), the list is read again: new sockets and lines first, then the old ones go. A read that fails keeps what stands
  and is a warning; the next convergence (B45) reads again. When the lines do not fit what is in the table, because the
  firmware has just reset it, the whole chain is set anew, and once more when that is refused: the reset can come in the
  middle of it, or the kernel be busy. The same of a removal. An `iptables` without an answer in 5 s is not run again
  for the same, neither is the whole chain after a change.

- **B96 - The firmware's reset is answered by a script.** Source: R106.
  `/opt/etc/ndm/netfilter.d/50-awgm-shoes-dns.sh` knows no rule: it applies the lines of `dns-redirect` in the run
  directory when the file exists and the process named in it is alive and is the module. It is put there
  ahead of the first rules of a process, unless it is as it should be, looked at again with every read of the
  addresses (B95), and removed on disable and by the uninstall hook, both times ahead of the interface: the firmware
  resets netfilter when that goes. The firmware calls it without a reset too: while
  the chain is entered from the first line of `PREROUTING` and has all its rules it is left alone, for an empty one
  would let queries past the module. Lines that were refused are run once more. The module changes the file before the
  table, and the hook reads it again after its lines, and after a removal: whoever comes last leaves what the file
  says. When the module ends and is not restarted, the core calls `bin release`, which removes the chain; with nothing
  to remove it writes nothing and exits with 0. `iptables` has 50 s there and in the uninstall hook, of the 60 s of
  the core. Without `iptables` both say in the log that rules may stay, and that is no failure; so does a start of the
  module, which looks for them as soon as there is one.

- **B97 - Limits.** Source: R106. 64 queries at work and 32 TCP clients; at the limit the module stops reading and the
  kernel queues or drops. A UDP answer larger than the client's EDNS size (512 without it, 1232 at most) is sent
  truncated with `TC`. A TCP client silent for 10 s is closed: that is the time for a whole query, however slowly it
  comes, and for taking an answer. While all 32 places are taken, a client is closed as soon as it has no further query
  waiting, so that nobody keeps a place for nothing.
  One address has 48 of the 64 queries and 16 of the 32 clients at most. Above that a UDP query is dropped, a client is
  closed as it comes, and one that asks over TCP is closed. An answer that cannot be sent over UDP at once is dropped.
  That a limit was reached is one line in the log for as long as the proxy lives. shoes closes the connection on a query it cannot read: when it does so twice in a row, the answer
  is `SERVFAIL` at once, not after the wait of B94. A packet shorter than a header, or a response, is dropped.

- **B98 - What the state says and what is not there.** Source: R106. `dnsRedirect`:
  `{"active": bool, "addresses": [..], "reason"?, "message"?}`, `reason` one of `off`, `no_fake_dns`, `not_running`, `no_iptables`,
  `no_addresses`, `slow_start`, `failed`; `ipv6: false`. `off` is also said after a disable that did not complete, once
  the rules are gone. `slow_start`: shoes takes longer than 6 s to start, and the router answers until it is ready (B94). `iptables` missing: enable is refused with `shoes.no_iptables`;
  rules that this process has set before are not taken for removed. A rule the
  kernel refuses: shoes keeps running, all the rules are taken off, `reason` is `failed` and `message` has the line of
  `iptables`; nothing is retried by itself, the next change of an interface or start of shoes sets them again. When
  the removal is refused, `message` says that the rules stay on the router. A
  device behind an access policy with a DNS profile loses that profile while the rules stand; the page says so, in the
  words of the FIRC page.

- **B99 - The interface can be allowed in an access policy.** Source: Q23; forms and behaviour: KN-1810, 5.02.C.2,
  2027-01-01. `policy` of the model is `{"enabled": bool, "rest": target}`. With the switch on the interface gets `ip
  global` with the priority 1 and an IPv4 default route with the comment `awgm shoes`. The router then offers it in its
  access policies, and a device of a policy that allows only it is sent through shoes whole: by the same rules, and by
  `rest` where none matches. The default route of the router itself stays where it is. The module writes to no policy.
  - **Compared, not repeated.** At every reason to converge (B45) with the switch on the module reads
    `show/rc/interface/<id>` and `ip/route` and writes only what is missing; another priority counts as missing, another
    comment too. With the switch off it looks once for each run and interface.
  - **Taking off.** The route first. The router answers its removal with `file exists` although it is gone, so that is
    tolerated and the table read again; a route that still stands is the failure. Then `ip global`, which makes the router
    forget the interface in every policy of the user.
  - **So a disable keeps the interface**, with both lines, while the switch is on: a loss of the right too. The static
    routes go as ever (B64), `owned.tun` stays. The router then has no way out for a device of such a policy and it has no
    internet, unless the policy allows another connection. Switching off with the module disabled removes the interface.
    The removal of the module takes all of it (B57). An interface in `owned` that is somebody else's is dropped from the
    record as without the switch (B50).
  - **`rest`** is checked as the target of a rule (B42), switch on or off, and a proxy it names is in use (`usedIn.rest`,
    B74). Its tunnel is given to shoes and can be unavailable (B47) only while the switch is on. Names get synthetic
    addresses from rules only (B16).
  - **No `reject`**: without a shoes the default route is not there and the policy ends in a blackhole; on 5.01 `reject`
    acted always. **No IPv6**: where the provider gives none, such a route would become the default of the whole router. In the
    policy IPv6 ends in the blackhole.
  - **Failure**: `lastError` is `shoes.policy_failed` while shoes serves and nothing worse is there; the next reason to
    converge tries again.
  - Tried on a KN-1810 with a client of an AmneziaWG server in the policy, 2027-01-01: rules, `rest`, a killed shoes, a
    disable, the switch, the removal. Not tried: a device of the home network, and the loss of the main connection (then the
    default route of the router can be the TUN; shoes refuses such a dial, Q24).

- **B100 - DNS of the devices of a policy.** Source: B92; KN-1810, 2027-01-01. Each policy has an `ndnproxy` of its own, to
  which the firmware redirects by the mark. The chain of B92 is the first line of `PREROUTING` and its rules name only the
  protocol, the address and the port, neither a mark nor an interface, so a query of such a device to the router's address
  comes to the module before the firmware's redirect. What no rule names is answered by the main resolver of the router
  (B93), not by that of the policy. A query to another resolver enters the TUN with the rest of the device's traffic and
  shoes answers it (`dns_hijack`).

- **B102 - What does not work although shoes serves.** Source: R061, shoes `docs/.../routing/clash-controller.md` and `src/clash_api/streams.rs` at
  `74dbb123`. Once shoes has answered, the module holds `GET /shoes/health` open as a WebSocket (B30) for as long as it
  serves, whatever the model. The first notice is the state and each further one a change of it:
  `{"dns":[{"name","error"}],"ruleCache":[{"name","error"}]}`. `dns` has the groups none of whose servers answers,
  `ruleCache` the lists that are not on the disk (B56). `error` is a word of a fixed set; one the module does not know
  is passed on, and a field it does not know is left out.

  - `silentDns` of the state (B49) is `[{"servers","cause"}]`, in this order: `model`, the servers of the settings
    (`awgm-dns`), and `router`, the router's resolver (`awgm-judge`, B93). Another group is not the module's and is not
    shown. `cause` is the word of shoes.
  - shoes asks nobody by itself: a group is silent from a query no server answered until one that was answered. So one
    lost query of an idle group stays until the next one, and the page says it as something that may pass.
  - What stops with `model`: shoes asks these servers for the address of a site that goes through a tunnel or a
    connection of the router, so such a site does not open, by a rule with a name as well. Names of rules keep getting
    Fake DNS addresses, for which nobody is asked, and through a proxy the name goes to its server. Without Fake DNS the
    devices that ask shoes get no address.
  - What stops with `router`: names outside the rules are not resolved, on the devices whose queries come here (B92).
  - The page shows a warning and "DNS is not answering" instead of "Working", and so does the card (B70); shoes serves,
    so neither is an error and nothing is stopped. A change is published as `shoes.state`, and `shoes.card` when
    servers begin or cease to answer.
  - The stream that ends while shoes serves is opened once more at once if something was told, or there was a reason to
    converge, since the last time that was done; else at the next reason (B45), a change or a start of shoes. There is no
    timer and no pause. While none is open nothing is said, neither silent DNS nor a list that is not kept: nobody would
    take it back. The reason is in the journal.
  - A restart, a stop, a disable and the loss of the right forget the state; the first notice of the next run is the state
    of that run. A reload keeps the stream, and shoes says itself what it changed.
  - Tried with shoes at `74dbb123` in network namespaces, 2027-01-02: both groups silent and answering again, a directory
    of copies without the right to write and with it, a shoes killed while its DNS was silent, both with and without Fake
    DNS. Not tried: a router, and a site through a proxy while the servers are silent.

- **B105 - UDP flows leave room for TCP.** Source: KN-1810, 2027-01-02; shoes `src/tun/udp_manager.rs`. A flow is one client port
  talking to one address. Each takes a descriptor of shoes, or a connection to the server of a proxy, for the 300 s of
  B13. A torrent client opens a thousand in seconds: on the router all 1024 descriptors were taken and no site opened for
  about 5 minutes, while the page said "Working". So the TUN has at most 512 flows (`max_udp_destinations`), for all
  clients together, and the other half is left to TCP.

  - 1024 is the soft limit shoes inherits; the core raises it only when it needs more itself. The module does not raise
    it: it bounds the memory of TCP too, about 45 KB for each idle connection and up to 512 KB for a busy one.
  - At the limit shoes closes the flow that has been silent for longest, first those whose client did not send again after a
    reply. `0.3.8-awgm.6` refused the new flow instead, until an old one had been silent for 300 s: a DNS query through
    the TUN is such a flow too, one for each port it comes from, so a few hundred queries were enough to stop new UDP of
    every client. Hence the version of B2.
  - Tried in network namespaces on `x86_64` with 1024 descriptors, 400 new addresses a second. Without the limit: 1024 taken, 18
    of 73 connections opened after 3000 addresses. With it and `0.3.8-awgm.7`: 528 taken, 73 of 73, and a flow that is silent
    for 15 s at a time keeps its port. Not tried: a router.

- **B106 - The traffic of the proxies beside that of the tunnels.** Source: R142; `traffic` of the manifest,
  `MODULES.md` §6. On `GET /traffic` of its socket, which only the core asks, every 10 s with a viewer and every minute
  without, the module answers each proxy of B72, in their order: `id`, `name`, its title, `rx` and `tx`, and `uplink`, the
  device of the tunnel its servers are reached through, when it has a link. `href` is `/engine/shoes/proxy`. The module
  has no timer and keeps nothing.

  - The bytes are those of `GET /shoes/traffic`: shoes adds them up for each `chains` a connection had, closed
    connections included, so nothing is lost between two reads and the connections are not listed. The proxy has what
    went through its group `px.<id>`, whichever node was used and whichever group of the user chose the proxy.
  - They are of what the clients sent and got: no overhead of the protocol, no delay tests and no downloads of lists.
  - A reload, and with it another title, node or group, goes on counting. A start of shoes begins at 0: the numbers
    fall, the core leaves that interval out, and "Total" begins anew, as with an interface made again.
  - shoes keeps 4096 different `chains`; what goes through later ones is in no proxy until it is started again.
  - Of the traffic through a tunnel of the panel the counters of the tunnel have it already: by `uplink` the panel
    counts it once. A connection of the router (B89) has no counters in the panel and is not named. A proxy without an
    uplink goes as the router goes; if that is a tunnel, both are counted.
  - Without proxies there is nothing to ask and the list is empty. shoes that does not serve: 409 `shoes.not_running`;
    one that does not answer in 4 s or not in this form: 502 `shoes.engine_error`. The core keeps the history then.
  - At most 32 proxies, the first in order: the core refuses a longer list whole.
  - Not tried: a router.

- **B107 - The rule by the autolist.** Source: plan of beta 7. A rule with `"autolist": true` has for a condition the sites the
  component "Autolist" holds, each with everything below it. It is a kind of condition of its own: no list to download, no tag, and nothing
  on the tab of the lists. The component never writes the model. Only one rule can have it; a second is refused (B42) at
  `rules[i].autolist`. Other conditions may stand beside it and mean what they mean in any rule.

  - **The sites** are `{"domains":[…]}` of `GET /shared/autolist.sites`, read after `ready`, at every `connected`, at `shared.changed`
    of that key and after a change of the model, and only while there is such a rule. A read waits until shoes has taken what was
    sent before: any number of events in the meantime is one more read, so a burst is one reload, or two when it begins before
    the first read. Reading is bounded by 10 s.
  - **What is taken.** Up to 2000 entries; more are refused whole. An entry is written in lower case without the root dot; one that is no
    domain of ASCII labels, has a single label (`com` would take the whole zone) or is an address is left out. The journal has
    their number, never a site. Another order of the same sites is the same list.
  - **Kept.** The last list is in the data file, written only when it is another one, so shoes starts with it while the component does not run.
    Without an answer, with a wrong one or while the component is stopped (503) the rule goes on with it. An empty list
    of a component that runs is taken: the person removed the last site.
  - **The component is removed** (404): the rule and its sites stay and go on working. Otherwise sites a person had added
    would stop opening without a word, after an action that says nothing of them. `GET state` has `absent`, so that the page says
    whose list it is; the person removes the rule when it is not needed, and the sites go from the file with it. The same holds for a
    backup restored on a router without the component: nothing is refused.
  - **`GET state`** has `autolist`: `{"sites","absent"}`, or `null` without such a rule. It is the diagnostics report too: the number, no sites.
  - **In shoes** the sites are `domain_suffix` of the rule, and of the group of Fake DNS unless it goes direct. An empty list is the reserved name
    `awgm-autolist.invalid`: the rule keeps its number and takes nothing. A change is a reload, without a break of connections (B10). Without such a
    rule the file is, byte for byte, what it was before there was one. A connection begun before a change of the list has no rule in B27 from then on.
  - **`model/autolist`** sets where the sites go with one request: the rule there is gets the target, else a new one is added after all others. `rev`
    stands for all the rules; one that is of others now, when the request is read or when the model is written, is 409 `shoes.rules_changed`.
  - **`shoes.entry`** on `GET /shared/shoes.entry` is what the component needs to find out whether a site opens:
    `{"serving","fakeIps"?,"dns"?,"exit"?,"checkPort"?}`. A change of any field is published as `{"shared":"shoes.entry"}`.
    It is of the configuration shoes runs.
    - `serving` is `ready` of the state. Without it there is no other field.
    - `fakeIps` are the pools; none while Fake DNS is off.
    - `dns` is an address of the home network with the port the module itself listens on (B92), not 53: the redirect takes only what comes from the
      network, and the router's own query to port 53 is answered by the router. None while there is no redirect.
    - `exit` and `checkPort` are both there or both absent. Absent: no such rule, or one that goes `direct` or blocks. `title` is the name of the
      tunnel, of the connection, of the group or of the proxy.
  - **The entry for checks** is a SOCKS5 server of shoes on 127.0.0.1, without a password and without UDP, with one rule: everything to the
    exit of the autolist rule. The home network does not reach it; a program on the router does. It uses the DNS of the TUN.
    The port is 41080, or a free one when another program has it: shoes refuses the whole configuration for a port it
    cannot have. It is chosen while shoes does not have it, and then stays. Its connections are not in B27.
    What shoes says of one that failed (`127.0.0.1:<port> finished with error: …`) is not passed to the journal: it is the answer of a
    check, and it names the site.
  - Tried with `0.3.8-awgm.6` on `x86_64` in network namespaces, 2027-01-02, with files of this module and 2000 sites. The entry led to a tunnel, a group and a
    SOCKS node, past the rules: a site of another rule, one of this one, one of none and an address. It listened on 127.0.0.1 only. It came and
    went, and 2000 sites came, with a reload while a connection through the TUN stayed open. `shoes check` passes while the port is taken;
    a reload then is refused with `Address already in use`. Not tried: a router, `dns` asked from the router itself.

## Start, stop, removal

- Start: B39, B45. The run directory is tmpfs; the configuration is written anew
  and the Fake DNS state of B36 is kept or deleted. What the module owns is found
  by label and by `owned`.
- Stop: a download ends, the DNS rules go (B94), and shoes is stopped (B11); the times of B82 are written.
  The interface, the routes and the right stay; the
  next start converges. Meanwhile the routes lead to a device that is gone and
  reject what they match (B63).
- Disable and loss of the right: the DNS rules (B94), shoes, routes, then the interface (B44), which stays with
  `policy.enabled` (B99), then the time servers (B68).
- Removal of the module: B57.
- Exit codes: B39. When the core is gone shoes is stopped before the exit.

## Data

- Data file, `owned` by this module (Q2): see B41. By `MODULES.md` §4 the model
  cannot be edited while the module is `failed` or `waiting`, and resetting its
  settings deletes it; the module then finds its interface by the label, and
  routes bound to it go with it. Its time servers stay (B68).
- Beside the data file: `shoes-rules`, the copies of the rule lists (B56).
- In the run directory: `shoes.yaml`, the controller socket, `fake-ip.json`,
  `selections.json` and its lock, `judge.sock` and `fake.sock` (B93),
  `dns-redirect` (B96).
- In memory only: the port of B107, process, exit status, last applied configuration, last error,
  the tunnels as last read, downloaded rule sets (in shoes), the last preview and
  what the downloads told (B82).
- Secrets: the controller secret, new on every start of the module, and those of
  the proxies (B72). Never shown.

## Manifest

The manifest declares the module's exclusion group (`exclusive`, `MODULES.md` §2
and §3, Q3). One engine module of a group is installed (ADR-0025): another
replaces it, and the rules are not carried over. Two run side by side only where
both were installed before that rule; the right to have the engine on is held by
one of them. This module takes the right (`POST /exclusive`) before it
starts shoes, asks for it (`GET /exclusive`) on every start, and gives it back
(`DELETE /exclusive`) only when shoes has stopped and its rules are gone. The
holder is the user's choice of engine; the module keeps no "enabled" of its own.
`exclusive.locks` names `/tmp/firc/fircd.lock`, so a `fircd` outside AWGM does not
start beside shoes.

## API and events

Under `/api/m/shoes`:

| Request | Answer | Domain errors |
|---|---|---|
| `GET state`, `GET /diagnostics` | B49 | |
| `GET card` | B70 | |
| `POST enable`, `POST disable` | 204 (B44) | 409 `shoes.not_ready`, 409 `shoes.no_iptables` (B98), 409 `conflict` with `details.holder` or `details.lock`, 502 `shoes.teardown_failed`, the codes of B55 |
| `GET model`, `PUT model` | the model / 204 (B42) | 400 `invalid_body`, 400 `shoes.invalid_model` with `details.field` or `details.stage` (B42) |
| `POST model/rule-match` `{"index","expected","domainSuffix"}` or `{"index","expected","ipCidr"}` | the model (B101) | as `PUT model`, 409 `shoes.rules_changed`, 400 `shoes.rule_takes_all` |
| `GET model/autolist` | `{"rev","index","target"}` of the rule by the autolist, the last two `null` without one (B107) | |
| `PUT model/autolist` `{"rev","target"}` | the same, as it is afterwards (B107) | as `PUT model`, 409 `shoes.rules_changed` |
| `GET nodes` | B53, B83 | 409 `shoes.not_running`, 502 `shoes.engine_error` |
| `GET router-dns` | `{"listed"}`: the router's `ip name-server` has the address of B52; read on every request | 503 and 504 of the core |
| `GET ifaces` | the connections of the router to choose from and those in use (B90) | |
| `POST delay` `{"tunnel"\|"iface"\|"group"\|"proxy", "node"?, "url"?}` (`node` with `proxy` only) | `{"outcome","delayMs"?}` or `{"members":{…}}` | 409 `shoes.not_running`, 502 `shoes.engine_error`, 404, 404 `shoes.no_proxy`, `shoes.no_node`, 400 `shoes.node_unused` (B84) |
| `POST select` `{"group","tunnel"}`, `{"group","iface"}` or `{"group","proxy"}` | 204, `shoes.state` is published | 409 `shoes.not_running`, 502 `shoes.engine_error`, 404, 400 `shoes.not_selectable`, 500 `shoes.choice_not_kept` (B34) |
| `POST connections/close` `{"proto","src","dst"}`: `tcp` or `udp`, `address:port` | 204, also when there is no such connection (B103) | 502 `shoes.engine_error` |
| `POST select` `{"proxy","node"}` | 204, `shoes.proxies` is published | as above, 404 `shoes.no_proxy`, `shoes.no_node`, 400 `shoes.node_unused` (B85) |

| `GET proxies` | the proxies (B73) | |
| `POST proxies` `{"title","icon"?}` | 201, the proxy | 400 `invalid_body`, 400 `shoes.invalid_proxy` |
| `PUT proxies/{id}` `{"title"?,"icon"?,"enabled"?,"pick"?,"uplink"?,"order"?,"nodeOrder"?}` | the proxy (B74) | 404 `shoes.no_proxy`, 400 `shoes.invalid_proxy` |
| `DELETE proxies/{id}` | 204 | 404, 409 `shoes.proxy_in_use` (B74) |
| `POST sources/preview` `{"url","profile"?,"headers"?,"keep"?,"drop"?}`, `{"proxy","source",…}` or `{"preview","keep"?,"drop"?}` | `{"preview","usage","skipped","nodes"}` (B78) | 400 `invalid_body`, `shoes.sub_https_only`, `shoes.invalid_source`, 404 `shoes.no_proxy`, `shoes.no_source`, 409 `shoes.preview_gone`, the 502 of B77 |
| `POST proxies/{id}/sources` `{"kind":"subscription","preview","keep"?,"drop"?,"refreshHours"?}` or `{"kind":"links","text"}` | 201, the proxy; for links with `skipped`, `skippedLines` | 404, 400 `invalid_body`, `shoes.invalid_source`, `shoes.no_links`, 409 `shoes.preview_gone`, `shoes.sub_none_kept`, `shoes.too_many_nodes` |
| `PUT proxies/{id}/sources/{sid}` `{"preview"?,"keep"?,"drop"?,"refreshHours"?}` or `{"text"}` | the proxy, as above (B76, B79) | as above, 404 `shoes.no_source` |
| `POST proxies/{id}/sources/{sid}/refresh` | the proxy (B80) | 404, 400 `shoes.invalid_source` for links, 409 `shoes.sub_busy`, `shoes.sub_none_kept`, `shoes.too_many_nodes`, the 502 of B77 |
| `DELETE proxies/{id}/sources/{sid}` | the proxy | 404 |
| `GET proxies/{id}/sources/{sid}/reveal` | `{"url","headers"}` or `{"links"}` (B76) | 404 |
| `PUT proxies/{id}/nodes/{key}` `{"enabled"}` | the proxy | 404 `shoes.no_proxy`, `shoes.no_node` |

Resources: `shoes.state`, `shoes.model`, `shoes.card` (B70), `shoes.proxies` (B74), `shoes.ifaces` (B91). Streams: none. `public`: none.

## What the core has to provide

- `tunnels.read` for tunnels and their kernel names; `ndms.read` for the
  connections of the router (`global`, `own`, `kernel`, B90), to find the
  module's interface, its routes (`ip/route`, `ipv6/route`) and the time servers
  (`ntp`); `ndms.write` to create it, set it up and route to it, and for the time
  servers.
- RCI forms (taken by a KN-1810 with 5.02.C.2, those of the IPv6 pool not
  tried): interface settings and ACL commands of
  B50; `ip route` and `ipv6 route` of B51 with `auto` and `reject` (B63; 2.x
  notes that its stand with 5.01 took `ipv6 route ... auto reject`), removal
  with `no` and no `reject` (B64), tolerating
  `no such interface`, `no such route` (the message a stand note of 2.x gives
  for a route that is not there; whether the router sends it as an error is not
  known) and `file exists` (2.x `toleratesRouteRemoval`); nothing is tolerated
  of an addition. The forms of B68 are those of a KN-1810 with 5.2.2, which
  answers `GET /ndms/rci/ntp` with `{"server":["<name>","<name>"]}`, an object without `server`
  when there is none.
- `AWGM_FETCH`: `awgm-fetch request` for the subscriptions (B77). `clock.set` for
  B69 and B81.
- Files outside the module's directories: the hook of B96 is written. `iptables`
  of the package's dependency is run for the table `nat` (B92). `fircd` of another
  package is run (B55), and whether its lock is held is read (B49); so are the
  flags of a device (B90).
- Executor `shoes`: configuration and secret in a 0600 file, no TCP ports but the one of B107 on 127.0.0.1.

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
  enabled engine, not the module's process; see Manifest. Made stricter on
  2026-12-28 (ADR-0025): one engine module of a group is installed, the other
  replaces it.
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
  pool changes. Decision: yes, B36. The directory is emptied at every start of
  the module (2026-12-23): the addresses last over restarts of shoes only, and
  stay where they are.
- **Q8 - Private destinations.** Go always inserts "private address goes direct"
  before the user's rules. Options: (a) the owner of the model adds that rule;
  (b) this module always does. Recommendation: (b). Decision: (b), with exactly
  the ranges of `ip_is_private`, B32.
- **Q9 - Traffic numbers.** Per-tunnel traffic comes from `/connections`. Reading it
  on a timer is polling; as a WebSocket, shoes pushes it every second.
  Recommendation: WebSocket, open only while `viewers.present`. Decision:
  accepted. Opening it comes with the page; the module has no client for it now
  (B28). The proxies need no stream: shoes adds up itself, and the core reads the sums (B106).
- **Q10 - Rule-set files.** Who downloads them, and where they live. Decision:
  shoes downloads remote sets and keeps them in memory; a cache directory only
  when the user sets one, B35, B56.
- **Q11 - 2.x features missing from shoes.** With sing-box gone, what shoes lacks
  (B31) is missing from the product.
  - Fallback, desync and the bandwidth test. Recommendation was to drop them.
    Decision: they are added to shoes; meanwhile the module's own API says what
    the binary lacks (b), because it follows the version of the binary, B33.
  - Closing open connections when a fallback group changes its choice: 2.x always
    does it. Options: (a) accept that they stay; (b) add it to shoes, closing them
    only when their member fails, not when the first member returns.
    Recommendation: (b), because after a failure they hang until their own
    timeout. Decision: (b); done in shoes `0.3.8-awgm.2`, B34.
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
  DNS rule can. Done with shoes `0.3.8-awgm.2`, B17.

- **Q16 - Addresses inside rule sets get no route.** 2.x reads local and remote
  rule sets for `ip_cidr` entries and routes them to the TUN
  (`fakeip_cidr_remote.go`). Here shoes downloads the lists (Q10) and the module
  does not see their content, so a list of addresses catches only connections
  that enter the TUN for another reason. Risk: such a list, sent to a tunnel,
  goes direct by the router's routes. Options: (a) accept and say so in the
  panel; (b) shoes reports the address ranges of its sets through the controller;
  (c) the module downloads the lists too. Recommendation: (b). Decision
  (2026-12-22, by the author of the PR): (b) - shoes reports the ranges through its controller and the
  module adds routes. Done with shoes `0.3.8-awgm.3`, B59-B62.
- **Q17 - Traffic of routed addresses while shoes is down.** A static route to a
  missing device is inactive, so tunnel traffic by address would go direct while
  shoes is stopped, failed or restarting. 2.x adds these routes without `reject`
  too. Options: (a) accept, as 2.x; (b) block with `reject`. Decision
  (2026-12-23): while shoes does not run, that traffic must not go direct; the
  routes get `reject` (B63).

  **Checked on a KN-1810 with 5.2.2** (maintainer, 2026-12-24), without shoes: a
  temporary `OpkgTun` and a process that holds the TUN.

  - The process lives: the route leads into the TUN in every table, packets
    enter it, and no `unreachable` stands beside it.
  - The process has ended: `unreachable` everywhere, nothing leaves the router.
  - The process is back: the route leads into the TUN again by itself.
  - A route without `reject` disappears with the process, and the traffic goes
    out by the WAN.
  - An interface removed before its route leaves `unreachable` in the kernel, and
    NDMS does not remove it any more (F758, B64).

  So `reject` acts as the decision needs. Not checked: 5.0 and 5.1. A comment of
  2.x says of its stand that `reject` on an `OpkgTun` route is unconditional
  (`internal/singbox/router/fakeip_disable.go` before `2a7c031fe`; F244 notes a
  difference on 5.02). The maintainer saw that on 5.01 in June; the interface may
  have had no carrier then. Where it holds, all routed traffic is blocked while
  shoes runs, and `REJECT` in `tun.rs` is what to change.

  A rejecting route beside the one into the TUN, which that router does not have,
  would do harm of its own: a socket bound to the WAN cannot pass it, so shoes
  refuses direct dials to routed addresses, and a first start with a list whose
  server is routed fails after 15 s. Measured in network namespaces with an
  `unreachable` route of a higher metric: so it is for IPv4; an IPv6 dial and
  list download passed. shoes says `Refused a direct TCP connection to
  <address>: its route leads into shoes' own TUN <name> and no default route
  avoids it`, or for a list `the route to <address> is refused` or `the route to
  <address> leads into shoes' own TUN and no default route avoids it`.

  Fallback, not built: add the routes without `reject` and rewrite them with it
  when shoes dies, without it when shoes answers again. Costs: every change of
  state rewrites all routes, about 40 s for the 2000 of lists (B61, B62), and
  traffic goes direct until its route is rewritten; a module that is killed, and
  a router that reboots before the module runs, stay uncovered, since nobody
  rewrites.

- **Q18 - How a failed list is named.** shoes identifies a list by a hash, and the
  module computes the same hash from the URL and the format (B48), which ties it
  to shoes' internals. Options: (a) keep, with a test against shoes' output;
  (b) shoes prints the URL, without query, or reports it in `shoesReload`.
  Recommendation: (b). Decision
  (2026-12-22, by the author of the PR): shoes names a failed list by a tag
  from the configuration or by a URL without secrets. Done with shoes
  `0.3.8-awgm.3`, B48.
- **Q19 - Which clients use the engine.** As in 2.x Fake DNS mode, a client is
  covered when its DNS server is `172.18.0.2`, and the router's access policy
  lets it reach the interface. Nothing sets this up, and VPN server clients need
  the redirect of 2.x. Options: (a) leave it to the user, as now; (b) the core
  or the module offers to set the DNS server of a segment or policy; this is a new
  behaviour, not a port. Recommendation: (a) until the servers module, which
  brings the redirect. Decision (2026-12-23): (a), it stays as it is; the page of
  the module will need a hint with the address. Changed 2026-12-29 (R106):
  B92–B98.

- **Q20 - A start before the network is there.** The right is kept across a
  reboot and the core starts modules without waiting for WAN, so shoes can start
  first. With a remote list, no cache (B35, the default) and no network, the
  download fails, the one restart of B12 fails at once too, and by B46 no event
  sends that configuration again: routing stays off until the user acts. Seen in
  the devkit with a list server that started later: two attempts, then tunnel
  events caused no request, and enable recovered. Not seen on a router. The
  exception is an event that changes the configuration, such as a tunnel of the
  model getting its `link` after the failure. 2.x covered this by restarting on
  its watchdog; it also kept `cache.db`, where sing-box holds downloaded lists,
  on flash by default (`operator_baseconfig.go`). Options:
  (a) accept. Costs nothing; after a power cut routing can stay off until the
  user notices.
  (b) after a failed list download, and only then, let an event that can mean new
  connectivity allow one new start: `iface.changed` with `ifipchanged` or
  `iflayerchanged`, or `tunnel.changed` of the tunnel the list goes through. The
  core publishes `iface.changed` for every NDMS hook of every interface, each
  layer separately, and the module is not told which interface is WAN: dozens at
  boot, then one group for each client VPN connect, Wi-Fi or lease change (read
  from the code and `MODULES.md`, not counted on a router). A `nativewg` tunnel
  also sends `tunnel.changed` when its handshake is lost (about 3 minutes
  without one) or regained. A list that is simply gone costs two downloads and a
  start of shoes on each of them, for ever; and an address can appear before DNS
  or the clock is good, which may spend the attempt.
  (c) a cache directory by default, beside the data file. shoes then starts from
  the last good copy, whatever its age, without the network, and refreshes it
  later. Costs space and writes on the router's storage, about the size of the
  lists each time one changes; the first start with a new list still needs the
  network, when the user is there to see it; a list can be stale until it is
  refreshed.
  Recommendation: (c). It covers the reboot without any new rule about events.
  Decision (2026-12-22, by the author of the PR): (c). Replaced on 2026-12-23
  after the review: the cache is only where the user sets one, off by default,
  so (a) is what holds without it: the start fails and the list is named, which
  the maintainer accepts. B56.
- **Q21 - A routed range can contain a tunnel's endpoint.** B51 then routes the
  encrypted packets of that tunnel towards the TUN too. For a `kernel` tunnel
  the core puts a host route to the endpoint past the tunnel into main
  (`tunnel/route.rs`, core B16 and B18), and the longer prefix wins over the
  range. It does not help when the range is exactly that `/32` or `/128`: the
  module's NDMS route and the core's line then have the same prefix, and which
  stays is not known. For a `nativewg` tunnel the core adds no route
  (`tunnel/native.rs` has none), and no code here shows that NDMS adds one for a
  peer's endpoint. If it does not, a range sent to that tunnel is a loop: its own
  packets enter the TUN and shoes sends them into the tunnel again, so it never
  connects; the endpoint of another tunnel in the range ends up inside this one.
  2.x was the same: host routes for kernel tunnels only (`SetupEndpointRoute`),
  and `desiredTunCIDRs` leaves out private ranges, not endpoints. Seen on a
  KN-1810 (2026-12-24): a `nativewg` tunnel with its server inside a range is
  dead, and the module says nothing of it. How policy tables treat the router's
  own packets was not checked. Options:
  (a) accept, as 2.x; (b) the module routes such a range without the endpoint
  addresses that `GET /tunnels` gives, split into the prefixes around them, again
  on `tunnel.changed`, and says so in the state; (c) the module leaves the whole
  range out, or refuses it, and the rest of the range goes direct; (d) the core
  puts the host route for `nativewg` too, which also covers routes the user adds.
  With the ranges of lists routed (B60) this is more likely: the user does not
  see what a list holds, and a refresh can bring an endpoint in without any
  change of the model.
  Recommendation: (d), or (b) without it, because lists cannot be checked by
  hand. Decision (2026-12-24, maintainer): (d). The router adds no route to the
  endpoint of its own, so such a range does take the packets of the tunnel; the
  core will put the route past the tunnel. Until it does, a rule or a list with
  the endpoint of a `nativewg` tunnel in it is a loop. Nothing to do in the
  module.
- **Q22 - The end of a reload is read from the log.** `--ready-fd` of shoes
  tells about the first start only. At a reload the module still takes the lines
  `Servers ready` and `Reload rejected;` as the sign that an attempt ended and
  then reads `shoesReload` (B37), so their wording is a contract between the two
  programs that only tests hold. Options: (a) keep it; (b) shoes gives a signal
  for a finished reload too. Decision
  (2026-12-23): (a), on the condition that the fork of shoes has a test for both
  lines. It has one since shoes `0.3.8-awgm.4` (`9823911e`,
  `every_reload_ends_in_one_of_two_exact_lines`).

- **Q23 - How many routes the lists may have.** A list can hold tens of
  thousands of ranges, each a static route of NDMS that lands in the saved router
  configuration. 2.x has no limit. Measured in the devkit, with a fake router and
  25000 ranges that cannot merge: 250 writes, all routes in 8.4 s, the state
  answering within 4 ms meanwhile, the module's memory from 7 to 15 MB (debug
  build), that of shoes from 45 to 54 MB, the data file 616 KB, 2.2 MB of
  journal, disable 11 s. Not measured, estimated from the note of 2.x for a
  KN-1810, about 50 route commands a second: 25000 routes take about 8 minutes,
  add about 1.4 MB to the saved configuration, which the core saves again and
  again meanwhile, and cannot be removed one by one within the 60 s of an
  uninstall. Options: (a) at most 2000 routes for lists: about 40 s to write,
  disable and uninstall unchanged. (b) another number. (c) no limit, as 2.x;
  then disable and uninstall only delete the interface and rest on NDMS dropping
  its routes, which no router has confirmed. Recommendation: (a). Decision
  (2026-12-23, maintainer): (a), 2000 stays (B62). Measured by the maintainer on
  a KN-1810: 2251 routes took about 45 s to write; 25000 would take about
  8 minutes and swell the router's configuration. The warning about a list over
  the limit has to be noticeable. For larger lists there is the mode through an
  access policy (2027-01-01, B99), which needs no route for any list.

- **Q24 - What shoes dials direct can come back to it.** B51 says when and what
  was measured; written addresses have the loop as routes of lists do. Measured
  on Linux arm64 with shoes `0.3.8-awgm.3` in network namespaces (debug build,
  so the rates are not those of a router): one TCP connection, 2000 sockets and
  1.1 GB in under 4 s, closing the client does not end it; one UDP datagram,
  2300 sessions and 240 MB within 1 s, and with a limit of 512 descriptors they
  hold all of it until the idle timeout of 300 s while other connections are
  reset. Options:

  - (A) No routes for lists (or any address) after a `direct` rule by name.
    Module only. With the usual order, direct names first and then a list of
    addresses to a tunnel, those addresses go direct. Does not cover a route
    that outlives its entry.
  - (B) Bind all that shoes dials direct, private ranges excepted, to the WAN
    interface. Tried by hand in the configuration: every case is closed and the
    server is reached. The core has to name the interface and report changes,
    each of which reloads shoes, and direct traffic no longer follows static
    routes, other VPNs or several WANs.
  - (C) A rule that refuses what comes from the TUN's own address where it
    would be dialled direct. Tried the same way: every loop stops, the
    connections fail. **Not usable**: the router masquerades clients into the
    TUN, so all of them have that address, unless their segment is on static
    NAT (2.x `CHANGELOG.md:1050`, `internal/storage/types.go:314`), and all
    direct traffic would be refused. Not checked on a router. For the same
    reason a rule by source address does not match a LAN client here.
  - (D) A change of shoes: it knows its own dial when it comes back, or binds
    direct dials to the interface of the default route by itself. Needs a new
    release; the second costs the routing that (B) costs.
  - (E) A change of shoes: before a direct dial ask the kernel where it would
    go, and only if into the TUN bind that one dial to the interface of the
    default route, or refuse it when there is none. All other direct traffic
    keeps the routing of the router. Needs a new release. Checked by hand with a
    script, not in shoes. A UDP socket connected to the destination has the
    TUN's address as its own in every loop case, IPv4 and IPv6, and never for an
    address that is not routed into the TUN; one lookup takes about 2 µs, with
    25000 routes too. That test by address misses the loop when the TUN has no
    usable address of the family (IPv6 then takes the WAN's) or the route names
    a source of its own; asking for the output interface (`RTM_GETROUTE`) got
    both right. Neither sees a mark set by netfilter in `OUTPUT`: tried, the
    lookup says WAN and the packet enters the TUN. Policy rules must be asked
    with the protocol, port and mark of the dial (a rule by protocol misled the
    UDP socket for a TCP dial). A route added between lookup and dial is not
    seen. A synthetic address has no server and is refused, which shoes does
    already.

  Decision: (E), and it also refuses its own dial when that comes back into the
  TUN. **Solved in shoes `0.3.8-awgm.4`**, which the module requires. Before a
  direct dial shoes asks the kernel for the output interface; a route into its
  own TUN makes it bind that one dial to the interface of a default route that
  avoids the TUN, or refuse it with the line `Refused a direct TCP connection to
  <address>: its route leads into shoes' own TUN <name> and no default route
  avoids it`, at most once in 10 s. Everything else is routed as before. The
  module reads none of these lines; they reach its journal. Run through the
  module in network namespaces, a direct name rule before an address rule, TCP
  and QUIC, IPv4 and IPv6: `0.3.8-awgm.3` loops in all four (2400-28000
  descriptors), `0.3.8-awgm.4` answers in all four. Not tried on a router.

- **Q25 - `reject` can keep shoes from starting.** shoes fetches the rule lists
  before it makes its TUN, and the routes of B63 stay in the router's
  configuration, over a reboot too. So a list whose server lies in a routed
  range cannot be fetched, shoes does not start, the TUN does not appear and
  `reject` does not end: without a cache, the default (B56), every start and
  restart fails the same way, though before `reject` such a start worked. An
  ordinary setup does it: a list on
  `raw.githubusercontent.com` and a rule that sends GitHub's addresses to a
  tunnel. Measured on Linux arm64 with shoes `0.3.8-awgm.3` in network
  namespaces, an `unreachable` route standing in for the rejecting one (that the
  router's `reject` is such a route is not known):

  - direct download: shoes ends with `rule bootstrap <name>: configured rule
    download chain failed; no direct fallback`, no TUN, IPv4 and IPv6. The
    error does not name the address;
  - through a tunnel (`via`, bound to the device): IPv4 passes, also when the
    device has no route at all, since the kernel takes the destination of a
    bound socket whose lookup failed for on link. IPv6 is refused then, and
    passes when the device has an IPv6 route (tried with a default one);
  - a DNS upstream given by name is looked up before the TUN, by the resolver of
    the system, and a name that does not resolve stops the start. An upstream
    whose address is rejected does not: it is not dialled before the TUN exists.
    Were the router's own resolver to ask a server in a routed range, names
    would not resolve while shoes is down (inferred, not tried). The module's
    tunnels name no server; the name of a proxy server is looked up when it is
    dialled, not at the start (B71).

  The routes are written beside the start of shoes, not before it. So even a
  first enable can lose to them, and a change that takes a route away can need
  one more `enable`.

  Options:

  - (a) shoes makes its TUN before it fetches the lists: the routes lead into
    it, and the loop protection of `0.3.8-awgm.4` binds the dial to the default
    interface. What the router sends into the TUN waits and does not go direct.
    Needs a change of shoes and a release; not tried.
  - (b) A direct rule with the server's addresses before the rules that route
    them. Works today: the module makes no route that overlaps a direct rule.
    But the addresses of a CDN change, and the whole of an overlapping range
    then goes direct.
  - (c) The cache (B56): with a copy a start needs no download. Not the first
    one, nor the first after a change of the URL, and it writes flash.
  - (d) Download through a tunnel: IPv4 as measured, IPv6 needs a route on the
    tunnel. Not checked on a router.
  - (e) The module looks the names up and leaves their addresses out of its
    routes: a mechanism of its own, behind a CDN always late.

  Recommendation: (a), together with the protection of `0.3.8-awgm.4`, which it
  rests on; until then (b) or (d), which the state names (B48).

  Decision (2026-12-23, maintainer): (a). **Solved in shoes `0.3.8-awgm.4`**,
  which the module requires. shoes opens the TUN before the first downloads and
  leaves its link and routes to the module. A download the kernel refused waits
  for a change of links or routes, at most 15 s from when the device exists, and
  is tried again when the route is no longer refused. So the routes of B63 lead
  into the TUN and the dial leaves by the default route (Q24). What the router
  sends into the TUN meanwhile waits in the queue of the device or is dropped;
  it does not go direct. A route that keeps refusing gives `rule bootstrap
  <name>: the route to <address> is refused: <why>; no direct fallback` (B48). A
  DNS upstream given by name and asked through the system resolver is still not
  covered: such a resolver behind a rejecting route fails the start. How NDMS
  brings `opkgtunN` up and installs the routes, and how long it takes, is not
  known.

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
| `TestUDPNATMax_AppliedToEveryEngineInbound`, `TestNormalizeSettings_UDPNATMax` | another limit, not of the settings: B105 |
| `TestEnsureFakeIPOverlay_DNSModeHijack`, `TestEnsureFakeIPOverlay_HijackDNSForcedFirst` | ported: B13 |
| `TestEnsureFakeIPOverlay_OmitV6`, `TestEnsureFakeIPOverlay_FakeIPRuleRestrictedToAAAA` | B16; shoes synthesizes A and AAAA only |
| `TestEnsureFakeIPOverlay_RefreshesTunName` | B10, B13 |
| `TestEnsureFakeIPOverlay_PrivateBypassAfterHijack`, `TestEnsureSystemRules_PrivateBypassMustComeAfterHijack` | ported: B32 |
| `TestEnsureSystemRules_PreservesCustomPrivateBypass`, `_JSONOmitsUnsetIPIsPrivate`, `TestNormalizeAddressOrRule_IgnoresFalseIPIsPrivate`, `TestInspect_IPIsPrivateJoinsAddressGroup` | not needed: the model has no such condition of its own |
| `TestEnsureSystemRules`, `_SnifferDisabled`, `_LegacyHijackRecognized`, `_EnforcesFinal`, `_PreservesCustomFinal` | B13, B15; the file is always written whole and there is no sniffer switch |
| `TestFakeIPCacheNeedsReset_*`, `TestResetFakeIPCache_*` | ported: B36 |
| `TestEnsureFakeIPOverlay_StoreDNSFollowsCachePath` | not needed: shoes keeps no DNS answers on disk |
| `TestEnsureFakeIPOverlay_*` TUN addresses, `TestDeriveTunDNS_*` | ported: B50, B52, with fixed addresses |
| `TestFakeIPCIDR*`, `TestDesiredTunCIDRs*` | B51, B60; what 2.x decides by the shape of a rule set, shoes reports as ranges and `omitted` |
| `TestRemoteTunCIDRs*`, `TestRuleSetCIDRs_InlineLoopSafety`, `TestLoopSafeProxyRule_AllMatchersCovered` | B60; downloading and decompiling are shoes' (B35, B59) |
| `TestSyncTunCIDRRoutes_*`, `TestReconcileFakeIPTun_*CIDR*`, `TestReconcileFakeIPTun_Prune*`, `TestFakeIPDisable_RemovesAllTunRoutes` | B59-B61 and B57; no reconcile on a timer |
| `TestBuildSelector`, `_DefaultsToFirstWhenEmpty`, `TestBuildURLTest`, `_AppliesDefaultsForZeroValues`, `TestBuildFallback`, `TestBuildGroupOutbound_DispatchesByMode` | ported: B34 |
| `TestBuildURLTest_AcceptsZeroToleranceAsMeaningful` | not ported: the tolerance is not configurable yet, B34 |
| `TestBuildGroupOutbound_CollapsesDuplicateMembers` | B34: refused, not collapsed (B19) |
| `TestAggregateFallbackDirectFirst` | not ported: `direct` is no member, B34 |
| `TestCompositeOutboundIdleTimeoutGuard` | not needed: shoes has no idle timeout for groups |
| `TestBuildMixedInbound`, `TestBuildRouteRule` | not needed: a proxy is a group of shoes that rules name, without a local port and a rule of its own |
| `TestBuildGroupOutboundPreservesInputAcrossWANRebuilds` | not needed: the configuration is made anew from the data and changes none of it; of two nodes with one key the first is written |
| `TestEnsureFakeIPOverlay_StackNoGSOOrEIN`, `TestEnsureFakeIPOverlay_ScalarLockedBits`, `TestEnsureFakeIPOverlay_Idempotent` | not needed: sing-box keys; the file is always written whole |
| `TestApplyOutboundDomainResolver_*` | not needed: shoes looks a server up by the DNS servers of the TUN, past the rules, B71 |
| `TestFakeIPPoolCollisions_*` | not ported: the pools are not checked against the router's networks |
| `TestFakeipWithConfig_*`, `TestFakeipGuard_*`, `TestGetStatus_FakeIPMode_*` | not needed: one configuration, written whole; the state is B49 |
| `TestEnsurePolicyTunInbound`, `TestFilterPolicyTunInbound` | B13; merging of slots is dropped |
| `TestClashClient_GetProxies`, `TestClashClient_HasOutbound`, `TestClashClient_SelectorActive` | ported: B23 |
| `TestClashClient_HasOutbound_ClashDown`, `TestClashClient_IsHealthy` | B21: "not reachable" is an error of its own, not "no such node" |
| `TestClashClient_DelayTest` | ported: B24 |
| `TestClashClient_DelayTestHonorsContext` | not ported: a running test cannot be cancelled; it ends with its timeout |
| `TestClashClient_Version` | not needed: B22 |
| `TestClashClient_SetSelector` | ported: B26 |
| `TestClashClient_GetConnections` | ported: B27 |
| `TestClashClient_SetAddressConcurrent`, `TestClashPort_ReachesBaseConfig`, `TestSetClashController`, `TestOperator_ApplyClashPort`, `TestEffectiveClashPort` | not needed: a unix socket, no port to change |
| `TestTrafficAggregator_Ingest`, `_IngestEmptyChains`, `_IngestCreditsEveryChainHop`, `_IngestDedupsWithinSingleConnection`, `_IngestAccumulatesAcrossConnections` | not ported: B28, with the page that shows traffic |
| `TestTrafficAggregator_IngestBadJSON` | not ported: B28; an error ends a stream of shoes, B30 |
| `TestTrafficAggregator_Publish*`, `_WatchedPublishes`, `_IdleSkipsPublishButFeedsHistory` | later: publishing needs the core socket; Q12 |
| `TestDelayChecker_CheckOne_Success`, `_CheckOne_Timeout`, `_Check_AllTunnels` | ported in part: B24 |
| `TestDelayChecker_CheckOne_Retry*`, `_CheckOne_CtxCanceledDuringBackoff` | not needed: pauses are forbidden, B24 |
| `TestDelayChecker_Run_*`, `_TicksTunnelsAndSubActiveTags`, `_ProbeReportsInFlightDistinctly` | not needed: no regular tests, Q13 |
| `TestClashState_LatencyForOutbound_HappyPath`, `_Unreachable`, `_ZeroDelay` | ported: B21, B23 |
| `TestClashState_CacheHit`, `_CacheExpiry` | not needed: caches by age are forbidden |
| `TestSingboxProxiesHandler_*` | B23, B25, B26, B53 |
| `TestFetch_HappyPath`, `_5xxError`, `_AppliesCustomHeaders`, `_SkipsForbiddenHeaders` | ported: B77; a header that may not be set is refused (B72), not skipped |
| `TestFetch_BodyLimit`, `_FollowsRedirect`, `_RedirectLimitFive`, `_RejectsNonHTTPScheme` | with `awgm-fetch`, which has the limits; the module sends them, B77 |
| `TestFetch_BlocksInternalAddress` | not ported: `awgm-fetch` connects to any address; it takes https with a valid certificate only |
| `TestScheduler_TickerCallsRefreshOnDue`, `_SkipsInFlightRefresh` | ported: B81, B80; one timer and no tick |
| `TestScheduler_SkipsDisabled` | B81: 0 is never; a proxy that is off is downloaded for |
