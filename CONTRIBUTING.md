# Contributing

## Report a problem

If you find a security issue, use [`SECURITY.md#report-privately`](SECURITY.md#report-privately) so a fix can ship before the bug is public.

For an ordinary bug, use the [Bug form](https://github.com/moshthepitt/blubber/issues/new?template=bug.yml). Include the crate, `blubber-codegen` or `blubber-client` version, feature flags or Node version, SBF architecture where it applies, a minimal schema and steps, expected and observed results, and the account bytes.

For a gap in a proof or test claim, use the [Proof or assurance gap form](https://github.com/moshthepitt/blubber/issues/new?template=assurance.yml). Quote the exact claim from [`ASSURANCE.md#find-a-claim`](ASSURANCE.md#find-a-claim) and give a counterexample or missing case. Proofs cover `blubber-core` under its stated preconditions; SDK behaviour, compiler codegen, custom codecs and application authority sit outside them.

## Check a patch

Run `python3 scripts/verify.py dev` (or `bash scripts/reproduce.sh test`) for the fast local check, or `python3 scripts/verify.py ci` for the full PR suite (toolchain pins in [`ASSURANCE.md#pinned-toolchain`](ASSURANCE.md#pinned-toolchain)). See [`AGENTS.md`](AGENTS.md) for the Verus, SBF and docs lanes, and paste your commands and results into the pull request description.

If you need targeted checks without the full runner:

```bash
# Rust-only (without Node)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked

# TypeScript client (`clients/typescript/`)
(cd clients/typescript && npm ci --ignore-scripts && npm test && npm run lint:pkg)

# Codegen (`tools/blubber-codegen/`, after building `clients/typescript`)
cargo fmt --manifest-path tools/blubber-codegen/Cargo.toml -- --check
cargo clippy --manifest-path tools/blubber-codegen/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path tools/blubber-codegen/Cargo.toml --locked
```

Keep `#![forbid(unsafe_code)]` in crate roots because published crates stay in safe Rust. For `blubber-core` changes, run `python3 scripts/verify.py verus` with `--no-cheating` enabled ([`ASSURANCE.md#reproduce`](ASSURANCE.md#reproduce)).

To reproduce a byte or edit mismatch, replay a fuzz input via [`fuzz/README.md#run-a-target`](fuzz/README.md#run-a-target) or run `cargo test -p blubber-fuzz-replay --locked`. The differential oracle feeds the same edits to an independent Rust model and to production `&mut [u8]` account handles, then compares bytes and logical values.

## How patches land

I build Blubber by directing coding agents and checking their work with proofs, model checks, fuzzing and runtime tests.

The public repository is exported from my working repository. Accepted pull requests enter the working repository and appear in the next public export with your attribution.
