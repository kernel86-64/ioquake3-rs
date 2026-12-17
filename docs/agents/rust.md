# Rust posture

This file is authoritative for this repo: every agent working here reads it
before running a verification step, and it takes precedence over any default
a skill would otherwise assume. Keep it short enough to read in full.

## Detected facts

| Fact | Value | Source |
|---|---|---|
| Edition | 2024 | `[workspace.package].edition` |
| MSRV | 1.100.1 | `[workspace.package].rust-version` |
| Async runtime | none | chosen at setup — no Rust code yet |
| `no_std` | no — std is linked | chosen at setup — no Rust code yet |
| Unsafe policy | allowed with review | `clippy::undocumented_unsafe_blocks` and friends denied, no `#![forbid(unsafe_code)]` |

The workspace is a virtual manifest at the repo root with no members yet.
Future crates live under `crates/<name>/` and inherit `edition` and
`rust-version` with `.workspace = true`; `Cargo.toml` starts with
`[lints] workspace = true`.

## Commands

```bash
cargo test                  # once the first crate exists
cargo clippy --all-targets  # at the level configured in Cargo.toml
cargo fmt --check           # rustfmt.toml uses stable keys only
```

`--all-features` is meaningful: not yet known — no crate or feature set exists
yet; record the answer when the first crate defines features.

Tooling: `cargo audit` — not configured or installed. `cargo hack` — not
installed. `cargo udeps` — not installed. `cargo miri` — unavailable on the
stable toolchain; Miri is not part of verification here. Installed: `clippy`
and `rustfmt`. Pin a named toolchain in `rust-toolchain.toml` only after
`rustup toolchain install 1.100.1` so builds do not trigger downloads.

## Posture

Unsafe is allowed with review. Every `unsafe` block carries a `// SAFETY:`
invariant and every `pub unsafe fn` carries a `# Safety` doc section; the
deny levels in `[workspace.lints.clippy]` enforce both. `clippy.toml` enables
the test carve-outs for `unwrap_used`, `expect_used`, and printing, and sets
`max-fn-params-bools = 0`.

The workspace now has `crates/qcommon` (`ioq3-qcommon`, ported qcommon leaf
modules), `crates/client` (`ioquake3` thin-client window), `crates/botlib`
(`ioq3-botlib`, botlib leaf modules) and `crates/c-reference` (test-only C
reference; `publish = false`).
Library members add library-only lints to their own `[lints]` table (Cargo
cannot merge them with `workspace = true`): `missing_docs`, `exhaustive_enums`,
`missing_panics_doc`, `missing_errors_doc`, `print_stdout`, `print_stderr`.
Binary members omit them. Parity contract: `PARITY-CONTRACT.md`; notes:
`PORTING.md`.
