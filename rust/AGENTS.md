# AGENTS.md — guide for coding agents working in `rust/`

AWG Manager 3.0 is a Rust rewrite of the Go daemon that lives in the repository root
(`cmd/`, `internal/`). It runs on Keenetic routers (MIPS / ARM, 128–256 MB RAM, flash storage) and
is split into a core and separately installed modules. Read `MODULES.md` (module contract) and
`BEHAVIOR-TEMPLATE.md` (behaviour document) before writing module code. Both are in Russian, as are
code comments and behaviour documents — keep that language in what you add there.

## Layout

```
rust/
  Cargo.toml             workspace; release profile (opt-level "z", fat LTO, panic=abort, strip)
  crates/awgm-core/      the core: HTTP API, tunnels, NDMS channel, storage
    src/log.rs           the only place that prints log lines (E / W / I prefixes, stderr)
    src/bus.rs           event bus: modules, the panel, the module supervisor
    src/coresock.rs      core.sock: the API modules call (caller identity, capabilities)
    src/http.rs          public HTTP API, /api/events
    src/guard.rs         request admission: Host, origin, session or API key — before routing
    src/auth/            login (router, Entware), sessions, API key, attempt limits
    src/module/          module supervisor, installer, files on disk, the /api/m/<name>/* proxy
    src/ingress.rs       the KeenDNS entry (127.0.0.1:9009): Host + path prefix to a module target
    src/sys/             exec, /proc, kmod, netdev; nginx.rs raises the router's client_body_timeout
    src/testutil.rs      core-only test helpers (hook captures, source guards)
    src/ndms/            the single channel to the router (RCI), save coordination, hooks
    src/tunnel/          tunnel lifecycle
    src/update/          core updates: feed address in awgm.conf, repository index, checks on events, the tunnel
                         that carries the core's downloads (`via`), installing the new version (`install`)
                         and the script that outlives the core while opkg replaces it (`apply`)
    tests/               integration tests against the built binary
  crates/awgm-fetch/     HTTPS download, module archive unpacking, HTTPS requests for modules and the
                         install package of a Phobos panel, a separate binary so TLS, zstd and tar stay
                         out of the core
  crates/awgm-net/       TCP and DNS bound to a network interface (core, awgm-fetch); PTR and TXT lookups
                         (connections); listening sockets (core, shoes); WireGuard peers and conntrack deletion over
                         netlink; `guard`: is an address outside and
                         not the router's own
  crates/awgm-proto/     the module contract as types: wire formats, manifest, release catalog,
                         environment, exit codes, the `Core` client, module log; `opkg`: package
                         versions, lists and feeds; feature
                         `start` = the frame of a module: open, run, stop, refusals, request
                         body; feature `child` = a process a module keeps
                         running; feature `testkit` = fake core.sock
  crates/awgm-store/     atomic JSON store: owner task, update(|data| …) with a pure mutator
  crates/awgm-devkit/    dev tool and test library: fake RCI, fake /auth, hook spool, temp dir, a
                         module under a fake core (`rig`) and the checks of its frame (`wired`);
                         `up` / `hook` / `ndms` and `stamp` / `catalog` (packaging) commands.
                         Not shipped
  crates/awgm-mod-hello/ sample module, the one to copy from. Not shipped
  crates/awgm-mod-firc/  FIRC module: owner and lifecycle of fircd, package status, /v1 proxy of
                         its API; package HTTP actions are not wired yet
  crates/awgm-mod-terminal/  router shell: session, WebSocket, close; page `/terminal`
  crates/awgm-mod-mcp/   MCP module: wired to the core, settings and key API; request admission and
                         tool catalogue are not served yet (no MCP transport)
  crates/awgm-mod-shoes/     `shoes` engine module: model, TUN interface and routes, runs the `shoes`
                             executor; page `/engine/shoes`: state, tabs for rules, groups (with icons),
                             lists with ready sets, settings
  crates/awgm-mod-autolist/  finds sites that do not open directly: packet filter on the home bridges, checks
                         from the router, the list read by the `shoes` module; page `/autolist`
  crates/awgm-mod-awgserver/  AmneziaWG server on the router: servers, clients with networks behind them, access,
                         restore, taking over a server created in Keenetic; page `/servers/wireguard`
  crates/awgm-mod-backup/  backup file of settings: format, order and result of a restore; parts are read and
                         written by the core; page `/backup`
  crates/awgm-mod-connections/  open connections of the router: one conntrack snapshot in memory, names, kill;
                         page `/connections`
  crates/awgm-mod-phobos/  PhobosWG tunnels: downloads the wg-obfuscator engine, import and processes; no page
  crates/awgm-mod-policies/  router access policies: exits, devices; all writes go through the core;
                         page `/policies`
frontend/src/lib/modules/<name>/                              module pages, pages/ (MODULES.md §6)
scripts/build-rust.sh    cross build (repository root)
scripts/pack-modules.sh  release module archives (MODULES.md §7); test: scripts/pack-modules.test.sh
scripts/package-component.sh  assets of one component release (archives, catalog entry, sums); test:
                         scripts/package-component.test.sh
scripts/fetch-shoes.sh   the `shoes` executor from its pinned release; test: scripts/fetch-shoes.test.sh
scripts/rust-size-gate.sh, scripts/rust-dev-gate.sh   release gates: size, no `dev` feature
scripts/split-ui.mjs     splits one frontend build into the shell and module parts
scripts/file-size-gate.mjs, .jscpd.json   file size and new duplicates (Hard rules); test: scripts/file-size-gate.test.mjs
```

`awgm-core serve` listens on `127.0.0.1` and on the addresses of the interfaces chosen in `core.json`
(`listen`, by default `Bridge0` and port 2222). `--listen <IPv4:port>` replaces all of them with exactly that
address; `0.0.0.0` is refused, and changing the address (`PUT /api/listen`) then answers 409. Everything except `GET /api/health`, the
panel files (`ui.rs`: not under `/api/`), the login endpoints and the `public` paths of modules needs a
session or the API key (`awgm-core api --key-file`).
A new endpoint is protected by itself; the open ones are listed in `guard::class`.
The exception is `ingress.rs` on `127.0.0.1:9009`: it serves published KeenDNS names without a session,
outside `guard`; whatever it forwards is open to the internet and the module target checks its own clients.
No build can turn login off: tests log in or seed a key with `awgm_devkit::seed_key`.

Not in the tree yet (see the status table and §9 in `MODULES.md`): the 3.0 core package. Do not invent
a stand-in for it. A module can be written and run against the core on your machine today —
`MODULES.md` §7.

## Build and checks

The gate CI runs, from the repository root (toolchain pinned to 1.96.0):

```
cargo +1.96.0 test   --locked --manifest-path rust/Cargo.toml
cargo +1.96.0 clippy --locked --manifest-path rust/Cargo.toml --all-targets -- -D warnings
```

CI then repeats both with the `dev` feature of the core, and once more with the devkit end-to-end
test. That test starts ready-made binaries, so build them first. The tests need `zstd`, and packaging
also GNU tar and `jq`.

```
cargo +1.96.0 test   --locked --manifest-path rust/Cargo.toml --features awgm-core/dev
cargo +1.96.0 clippy --locked --manifest-path rust/Cargo.toml --all-targets --features awgm-core/dev -- -D warnings
cargo +1.96.0 build  --locked --manifest-path rust/Cargo.toml -p awgm-core -p awgm-fetch -p awgm-mod-hello -p awgm-mod-firc -p awgm-mod-freevpn -p awgm-mod-terminal -p awgm-mod-mcp -p awgm-mod-autolist -p awgm-mod-awgserver -p awgm-mod-backup -p awgm-mod-connections -p awgm-mod-phobos -p awgm-mod-policies -p awgm-devkit --features awgm-core/dev
bash scripts/pack-modules.test.sh
bash scripts/package-component.test.sh
bash scripts/fetch-shoes.test.sh
cargo +1.96.0 test   --locked --manifest-path rust/Cargo.toml --features awgm-core/dev,awgm-devkit/e2e
cargo +1.96.0 clippy --locked --manifest-path rust/Cargo.toml --all-targets --features awgm-core/dev,awgm-devkit/e2e -- -D warnings
```

All of them must pass. The `dev` feature only allows running a module outside the release catalog
and `file:///` archive links; it must never reach a release binary (`scripts/rust-dev-gate.sh`). Do
not silence clippy with `#[allow]` unless a comment next to it says why.

CI also compares the branch with its base: big files must not grow and new duplicates must not appear
(Hard rules). Commit first — the size check reads commits:

```
B=$(git merge-base HEAD origin/module/30-with-rust)
node scripts/file-size-gate.mjs $B
(cd frontend && npm ci) && frontend/node_modules/.bin/jscpd --baseline-from-ref $B --fail-on-new-clones --new-only
```

Router binaries: `scripts/build-rust.sh <mipsel|mips|aarch64|all>` → `build/rust/<arch>/<bin>`,
static musl. It builds `awgm-core` and `awgm-fetch`, then the release modules (`MODS`) in a separate
cargo call, and selects them with `-p`: in one call, or without `-p`, cargo merges the dependency
features of modules and devkit into the core. Do the same when you measure the size by hand.
Module executors go to `build/rust/<arch>/bin/`, their licence texts to `licenses/<module>/`:
`awgm-warpscout` from `c-core/warpscout/out` (`make -C c-core/warpscout cross`, needs zig), `shoes`
downloaded by `scripts/fetch-shoes.sh` and checked against `scripts/shoes.SHA256SUMS`.
- `aarch64` builds on 1.96.0, the toolchain of the checks, with `rust-lld`.
- `mipsel` / `mips` are tier 3: a pinned nightly (`nightly-2026-12-10`, `-Z build-std`) with the
  `rust-src` component, plus a musl soft-float cross GCC at
  `~/toolchains/<arch>-linux-muslsf-cross/`. If you lack them, say so in the PR; the maintainer
  builds for routers.
- Never run the script for several architectures in parallel.

Size budget: `awgm-core` for mipsel must stay ≤ 5 MiB (5242880 bytes); the script fails otherwise.
Every dependency costs flash and RAM. A new crate needs a stated reason and a measured size delta
in the PR; turn off default features; no TLS, no async runtime other than tokio, nothing that
needs a C toolchain on MIPS (`ring`, `aws-lc`).

Frontend (module pages): `cd frontend && npm run check && npm run test && npm run lint`. Do not run
`prettier --write` — there is no project config, and it reformats whole files. Do not run `cargo fmt`
on existing files either: the tree is not rustfmt-formatted, match the neighbouring code by hand.

## Method

1. **Behaviour document first.** Read the Go subsystem (code and tests) and write down what it
   must do, following `BEHAVIOR-TEMPLATE.md`. For a module: `crates/awgm-mod-<name>/BEHAVIOR.md`.
2. **Contested points go to the maintainer.** A Go bug, an inconsistency, behaviour that breaks a
   rule below — list it as `Q<n>` with options and a recommendation. Do not reproduce it silently
   and do not fix it silently. No code for anything that depends on an open `Q`.
3. **Code from the accepted document.** Go is the reference for *what*, not *how*. No mechanical
   translation: do not carry over Go package structure, interfaces-for-DI, mutex layouts or
   helper names. Write what the behaviour items need in idiomatic Rust.
4. **Tests from the items.** Each test names the `B<n>` it checks. Every Go test of the subsystem
   is accounted for in the document's table (ported or not needed, with a reason).

Stop and ask when the request has several readings, or something is unclear. State assumptions.
"I don't know" and "not verified" are valid answers; a guess presented as fact is not.

## Hard rules

- **No backoff, no timer retries.** A retry or restart happens for a reason — an event, a hook, a
  user action — never because time passed. One immediate retry where the contract says so, then
  report the failure.
- **No TTL caches, no polling.** A cache is dropped by an event. Read at the moment of decision.
- **NDMS only through the core.** A module never talks to RCI or `ndmc` itself; it uses the core's
  `/ndms/*` API. After a timeout the write may have been applied: re-read, do not resend blindly.
- **One writer per file, pure mutator.** All writes go through the store's `update`. The closure
  only assigns precomputed values: no I/O, no RCI, no process spawning, no awaiting inside it.
  A corrupt data file is an error to report, not something to repair, copy or quarantine.
- **Start = converge.** On start, bring the whole system to the desired state idempotently. Never
  resume "from where it crashed".
- **Secrets never leave.** Not in logs, not in API responses, not in events, not in command-line
  arguments. Response types simply have no secret fields — the compiler holds this, not a filter.
- **Prefer shapes the compiler enforces** over conventions a reviewer must remember.
- **Log only through `log::error` / `warn` / `info`**: the core's own `log` module, `awgm_proto::log`
  in a module. No `println!`, `eprintln!` or `dbg!` elsewhere; in a module clippy refuses them
  (`[lints] workspace = true` in its `Cargo.toml`). `E` = failure, `W` = degraded, `I` = information.
- **No backward compatibility in runtime code.** No migrations from 2.x formats, no fallback
  parsers, no "legacy" branches. What Go kept for compatibility goes into the document's
  "dropped" section.
- **Do not gate behaviour on firmware version.**
- **Minimal code.** Nothing speculative: no features beyond the task, no configurability nobody
  asked for, no abstraction for a single use, no handling of impossible cases. If 200 lines could
  be 50, rewrite.
- **No duplicated code.** Look for an existing piece before writing: `awgm-proto`, `awgm-devkit`, the
  crate's neighbours, `frontend/src/lib/components/ui`, `frontend/src/lib/utils`. If something close
  exists, extract the shared part and move both places to it; a second copy is not accepted, in tests
  either. CI rejects a new clone of 60 tokens; imports do not count.
- **A new feature is a new file.** A big file only gets the wiring (route, field, call), and gives up
  at least as many lines as it takes. Limits, in lines: Rust code 500, inline tests 300, a test file
  1000, `.svelte` 300, other `.ts` and `.css` 500. A new file stays within them; a file already over
  a limit must not grow. There is no exception list.
- **Surgical changes.** Touch only what the task requires; do not reformat or refactor neighbours.
  Follow the repository's conventions for naming and layout; follow engineering standards for
  correctness, failure behaviour and secrets even where neighbouring code does not — and say so.
- **Dead code is deleted**, not commented out or kept "for later". Remove only what your change orphaned.
- **Report what you find.** A bug or hole outside your task: state it in the PR (what, where,
  consequence); do not fix it unasked. Security problems are reported privately to the
  maintainer, never described in commits, comments or PR text.
- `unsafe` only for syscalls / FFI, each block with a `// SAFETY:` comment.
- **Tests must be able to fail.** A test that stays green when the implementation is wrong is not
  a test: check the effect (bytes written, requests received, lines logged), not a flag. No
  sleeps to wait for a condition; no wall-clock deadlines. Temp files via the harness temp dir.
- Never hand-edit generated files (`Cargo.lock` by hand, OpenAPI output, embedded assets).

## Commits and PRs

- Commit subject ≤ 60 characters, conventional prefix (`feat(core): …`, `fix(tunnel): …`,
  `test(store): …`), **no body**. No tool or session attribution lines.
- `git add` explicit paths only. Do not commit plans, scratch notes, local scripts or binaries.
- PRs target `module/30-with-rust`, not `develop` (`develop` carries 2.x fixes
  only). One topic each. Do not stack PRs.

PR checklist:

- [ ] Behaviour document present / updated; every `Q` it contains is decided
- [ ] `cargo test` and `cargo clippy -- -D warnings` pass (commands above)
- [ ] Each new behaviour item has a test that fails without the change
- [ ] No timer retry, backoff, TTL cache or polling introduced
- [ ] No secret in any log line, response, event or argv
- [ ] No compatibility or migration code in the runtime path
- [ ] New dependencies justified, with mipsel size delta (or a note that it was not measured)
- [ ] Module: manifest lists every capability, resource and stream the code uses, and every key it reads
      from or opens to other modules (`reads`, `shares`; `MODULES.md` §1)
- [ ] Frontend touched: `npm run check`, `npm run test`, `npm run lint` pass
- [ ] Unverified parts are named (RCI forms not confirmed on a router, builds not run)
