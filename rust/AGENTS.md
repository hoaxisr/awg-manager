# AGENTS.md — guide for coding agents working in `rust/`

awg-manager 3.0 is a Rust rewrite of the Go daemon that lives in the repository root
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
    src/store.rs         atomic JSON store: owner task, update(|data| …) with a pure mutator
    src/testutil.rs      test harness: temp dir, fake RCI, hook spool, source guards
    src/ndms/            the single channel to the router (RCI), save coordination, hooks
    src/tunnel/          tunnel lifecycle
    tests/               integration tests against the built binary
  crates/awgm-fetch/     HTTPS download helper, a separate binary so TLS stays out of the core
scripts/build-rust.sh    cross build (repository root)
scripts/rust-size-gate.sh
```

Not in the tree yet (planned, see the status table in `MODULES.md`): `awgm-proto`, `awgm-store`,
`awgm-devkit`, `awgm-mod-hello`, `core.sock`, the module supervisor. Do not invent stand-ins for
them. What you can do today: the behaviour document, and module logic that does not need the
socket (config parsing and rendering, RCI payload builders, data types, validation), with tests.

## Build and checks

The gate CI runs, from the repository root (toolchain pinned to 1.96.0):

```
cargo +1.96.0 test   --locked --manifest-path rust/Cargo.toml
cargo +1.96.0 clippy --locked --manifest-path rust/Cargo.toml --all-targets -- -D warnings
```

Both must pass. Do not silence clippy with `#[allow]` unless a comment next to it says why.

Router binaries: `scripts/build-rust.sh <mipsel|mips|aarch64|all>` → `build/rust/<bin>-<arch>`,
static musl.
- `aarch64` builds on stable with `rust-lld`.
- `mipsel` / `mips` are tier 3: a pinned nightly (`nightly-2026-12-10`, `-Z build-std`) with the
  `rust-src` component, plus a musl soft-float cross GCC at
  `~/toolchains/<arch>-linux-muslsf-cross/`. If you lack them, say so in the PR; the maintainer
  builds for routers.
- Never run the script for several architectures in parallel.

Size budget: `awgm-core` for mipsel must stay ≤ 3 MiB (3145728 bytes); the script fails otherwise.
Every dependency costs flash and RAM. A new crate needs a stated reason and a measured size delta
in the PR; turn off default features; no TLS, no async runtime other than tokio, nothing that
needs a C toolchain on MIPS (`ring`, `aws-lc`).

Frontend (module pages): `cd frontend && npm run check && npm run test && npm run lint`. Do not run
`prettier --write` — there is no project config, and it reformats whole files.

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
- **Log only through the crate's `log` module** (`log::error` / `warn` / `info`). No `println!`,
  `eprintln!` or `dbg!` elsewhere. `E` = failure, `W` = degraded, `I` = information.
- **No backward compatibility in runtime code.** No migrations from 2.x formats, no fallback
  parsers, no "legacy" branches. What Go kept for compatibility goes into the document's
  "dropped" section.
- **Do not gate behaviour on firmware version.**
- **Minimal code.** Nothing speculative: no features beyond the task, no configurability nobody
  asked for, no abstraction for a single use, no handling of impossible cases. If 200 lines could
  be 50, rewrite.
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
- PRs target the 3.0 branch the maintainer names, not `develop` (`develop` carries 2.x fixes
  only). One topic each. Do not stack PRs.

PR checklist:

- [ ] Behaviour document present / updated; every `Q` it contains is decided
- [ ] `cargo test` and `cargo clippy -- -D warnings` pass (commands above)
- [ ] Each new behaviour item has a test that fails without the change
- [ ] No timer retry, backoff, TTL cache or polling introduced
- [ ] No secret in any log line, response, event or argv
- [ ] No compatibility or migration code in the runtime path
- [ ] New dependencies justified, with mipsel size delta (or a note that it was not measured)
- [ ] Module: manifest lists every capability, resource and stream the code uses
- [ ] Frontend touched: `npm run check`, `npm run test`, `npm run lint` pass
- [ ] Unverified parts are named (RCI forms not confirmed on a router, builds not run)
