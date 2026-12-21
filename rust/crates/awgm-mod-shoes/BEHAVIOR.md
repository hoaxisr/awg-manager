# shoes engine: behaviour

Go source (reference): `internal/singbox`, `internal/singbox/router`,
`internal/singbox/dnsrewrite`. Executor: `shoes`, an external Rust proxy; its
behaviour below was read from its source at `6d999799` (branch `awg-manager`).
Status: under decision. B1-B20 cover the library part and follow the scope
agreed with the maintainer; anything that depends on Q1-Q10 has no code.

## Purpose

The module runs shoes in place of sing-box: it turns the routing model of AWG
Manager into a shoes configuration and keeps one shoes process at it. Traffic
enters through a TUN interface, leaves through tunnel interfaces that already
exist, and never passes through the module itself.

## Behaviour

- **B1 - shoes is a manifest executor.** Source: `MODULES.md` §3. The binary
  ships in the module archive (`executors: [{"name": "shoes", "path":
  "bin/shoes"}]`) and runs as a child of the module. The module contains no
  proxy, DNS or TUN code.

- **B2 - The version comes from the binary.** Source: shoes `src/cli.rs`. The
  first line of `shoes -V` is `shoes <major>.<minor>.<patch>[+build]`. States:
  absent, ready (version and build string), unsupported (cannot be executed,
  unrecognized output, version below the minimum). Versions compare by number;
  the build part does not count. Failure: a path that cannot be examined is an
  error, not "absent".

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
  this build knows every option used, which the version cannot (Q6).

- **B8 - Launch.** Source: shoes `src/cli.rs`. `shoes --no-reload <file>`, stdin
  closed, no new session or process group. `--no-reload` turns off shoes' own
  file watch. Success means the process exists, not that it is ready.

- **B9 - Output goes to the journal.** Source: `MODULES.md` §1. Every line of
  stdout and stderr is passed on as `I shoes: <text>`, cut at 1024 bytes, with
  the secret replaced. After the last line the host is told once that the run
  ended.

- **B10 - A new configuration is applied with the least disturbance.** Source:
  shoes `src/process.rs`, `src/control/runtime.rs`, `src/dns/fake_ip`. Equal:
  nothing happens. The controller, the Fake DNS pools or the TUN device differ:
  stop and start, because shoes changes these only on a restart. Anything else:
  SIGHUP, during which the TUN device stays open but its connections close.
  Stopped: start. Failure: after a failed start shoes is stopped; after a failed
  signal the next apply repeats the reload.

- **B11 - Stop.** Source: shoes `src/process.rs`. SIGTERM, wait, reap; shoes
  exits with 0. A requested stop is not a crash. Dropping the owner without a
  stop sends SIGTERM and does not wait.

- **B12 - One immediate restart after a crash.** Source: `MODULES.md` §4,
  `rust/AGENTS.md`. An exit nobody asked for, whatever its status, is answered
  with one restart at once. A second one before the next applied change or start
  leaves shoes stopped and reports the exit status. No timer, no pause (Q1).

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
  sing-box does not either, and in shoes a failed lookup drops the flow. The
  module adds no rules of its own (Q8).

- **B16 - Only diverted names get synthetic addresses.** Source: agreed scope,
  `internal/singbox/router/config_fakeip.go`. The group for
  `only_rule_source_group` holds the names and rule sets of every rule whose
  target is not direct. It always holds one reserved name too: shoes refuses a
  group without names, and a rule-set file may list only addresses. A family
  without a pool answers empty, so a client cannot go around the tunnel over
  it. The number of names is 65536 or what a smaller pool has room for.

- **B17 - Rewrites keep the sing-box meaning.** Source:
  `internal/singbox/dnsrewrite/compile.go`, shoes `src/dns/hosts.rs`.
  `*.x` answers for `x` too, so both keys are written; `*` inside a label is
  passed on. The family without an address answers empty. sing-box takes the
  first matching rewrite, shoes an exact name, then the longest wildcard, then
  the first in sort order: an entry hidden by an earlier one is left out, and
  two overlapping wildcards that shoes would take in the other order are
  refused. An unspecified address (`0.0.0.0`, `::`) is refused, because shoes
  refuses it (Q5).

- **B18 - The controller is a unix socket with a secret.** Source: shoes
  `src/clash_api`. `clash_api_path` points into `AWGM_RUN_DIR`; shoes requires
  that directory to be private (0700, as the core creates it) and the header
  `Authorization: Bearer <secret>` on every request.

- **B19 - An invalid configuration is refused whole.** Source: `MODULES.md` §4.
  The error names the part (and the rule by index). Nothing is dropped or
  altered silently. No file is written.

- **B20 - The secret stays out of sight.** Source: `MODULES.md` §8. It exists in
  the 0600 file only: not in argv, in the journal (B9), in check diagnostics
  (B7) or in `Debug` output.

## Start, stop, removal

- Start: detect (B2), then apply the wanted configuration (B10). The run
  directory is tmpfs and written anew. The TUN interface has to exist before
  shoes starts: shoes would otherwise create a device of that name itself.
- Stop: shoes is stopped (B11). It leaves no rules or routes; a TUN device that
  the host made persistent stays.
- Removal: nothing beyond the module's own files and its `OpkgTun` interface.
- Exit codes: not in this part; the module binary waits for the core socket.

## Data

- Data file, `owned`: not designed (Q2).
- In memory only: process, exit status, last applied configuration.
- Secret: the controller secret. Never shown to the user.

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
  acts, and a second crash weeks after the first is not restarted either, as
  nothing between them renews the attempt. Options: (a) keep the contract rule;
  (b) renew the attempt when the controller of the new run answers, the
  counterpart of a module's `ready`; (c) allow backoff for executors.
  Recommendation: (b). Decision: - .
- **Q2 - Owner of the routing model.** Rules, rewrites and Fake DNS settings have
  no place in 3.0 yet. Options: (a) this module's data file; (b) a routing module
  or the core, shared by engines. With (b) the contract needs a way to read it.
  Recommendation: (b), or switching engines loses the rules. Decision: - .
- **Q3 - Arbitration between engines.** The contract has no way to say that only
  one of sing-box, FIRC and shoes routes at a time (Q1 of `awgm-mod-firc`).
  Recommendation: the core owns the choice. Decision: - .
- **Q4 - Outcome of a reload.** SIGHUP has no answer: when shoes refuses a
  configuration that passed the check, the old one keeps running and only a log
  line says so. Options: (a) accept; (b) shoes reports the active generation
  through the controller. Recommendation: (b). Decision: - .
- **Q5 - Blocking a name with `0.0.0.0`.** Go accepts such a rewrite, shoes does
  not. Options: (a) refuse with a message, as now; (b) translate into a block
  rule for the name, which changes the DNS answer; (c) allow it in shoes.
  Recommendation: (c). Decision: - .
- **Q6 - Telling builds apart.** The options used here are on a branch that still
  reports 0.3.8, as releases without them do. B7 catches such a binary only when
  a configuration is applied. Recommendation: a shoes release with its own
  version, then raise the minimum. Decision: - .
- **Q7 - Synthetic addresses after a restart.** Go keeps them in `cache.db`. Here a
  restart forgets them, and clients fail until their DNS answer expires (60 s).
  Option: `state_file` in `AWGM_RUN_DIR`; it has to be deleted when a pool
  changes. Recommendation: add it. Decision: - .
- **Q8 - Private destinations.** Go always inserts "private address goes direct"
  before the user's rules. Options: (a) the owner of the model adds that rule;
  (b) this module always does. Recommendation: (b), once the exact address list
  is agreed. Decision: - .
- **Q9 - Traffic numbers.** Per-tunnel traffic comes from `/connections`. Reading it
  on a timer is polling; as a WebSocket, shoes pushes it every second. The
  module would need a WebSocket client. Recommendation: WebSocket, open only
  while `viewers.present`. Decision: - .
- **Q10 - Rule-set files.** Who downloads them, and where they live (flash or tmpfs)
  is open. This part needs only that a changed list comes under a new path.
  Decision: - .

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
| `TestEnsureFakeIPOverlay_PrivateBypassAfterHijack` | open: Q8 |
| `TestEnsureFakeIPOverlay_StoreDNSFollowsCachePath`, `TestFakeIPCacheNeedsReset_*`, `TestResetFakeIPCache_*` | open: Q7 |
| `TestEnsureFakeIPOverlay_StackNoGSOOrEIN`, `TestEnsureFakeIPOverlay_ScalarLockedBits`, `TestEnsureFakeIPOverlay_Idempotent` | not needed: sing-box keys; the file is always written whole |
| `TestApplyOutboundDomainResolver_*` | not needed: outbounds have no server name |
| `TestFakeIPPoolCollisions_*`, `TestDeriveTunDNS_*`, `TestFakeipWithConfig_*`, `TestFakeipGuard_*`, `TestGetStatus_FakeIPMode_*` | later: interface setup and the owner of the model, Q2 |
| `TestEnsurePolicyTunInbound`, `TestFilterPolicyTunInbound` | B13; merging of slots is dropped |
