# Contributing

## Report a problem

If you find a security issue, use [`SECURITY.md#report-privately`](SECURITY.md#report-privately) so a fix can ship before the bug is public.

For an ordinary bug, use the [Bug form](https://github.com/moshthepitt/blubber/issues/new?template=bug.yml). Include the crate, `blubber-codegen` or `blubber-client` version, feature flags or Node version, SBF architecture where it applies, a minimal schema and steps, expected and observed results, and the account bytes. That lets me reproduce the failure without guessing your setup.

For a gap in a proof or test claim, use the [Proof or assurance gap form](https://github.com/moshthepitt/blubber/issues/new?template=assurance.yml). Quote the exact claim from [`ASSURANCE.md#find-a-claim`](ASSURANCE.md#find-a-claim) and give a counterexample or missing case. Proofs cover `blubber-core` under its stated preconditions; SDK behaviour, compiler code generation, custom codecs and application authority sit outside them.

## Check a patch

Run `bash scripts/reproduce.sh test` for the fast local check (`scripts/verify.py dev`, which needs Rust and Node, plus Verus if `crates/blubber-core/` changed) or `bash scripts/reproduce.sh ci` for the full CI suite (which needs the pinned Verus, SBF v1.53, Rust 1.89.0, Miri, `cargo-mutants` and Node tools in [`ASSURANCE.md#pinned-toolchain`](ASSURANCE.md#pinned-toolchain)). Paste the commands and results into the pull request description:

```bash
bash scripts/reproduce.sh test
```

If Node isn't installed, run the Rust checks directly instead:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
```

If you change `clients/typescript/`, also run:

```bash
(cd clients/typescript && npm ci --ignore-scripts && npm test && npm run lint:pkg)
```

If you change `tools/blubber-codegen/`, install and build the TypeScript client first and run:

```bash
(cd clients/typescript && npm ci --ignore-scripts && npm run build)
cargo fmt --manifest-path tools/blubber-codegen/Cargo.toml -- --check
cargo clippy --manifest-path tools/blubber-codegen/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path tools/blubber-codegen/Cargo.toml --locked
```

If you change documentation or rustdoc comments, also run:

```bash
bash scripts/reproduce.sh docs
cargo test -p blubber-doc-examples --doc --locked
python3 .github/check-links.py
```

Keep `#![forbid(unsafe_code)]` in crate roots because published crates stay in safe Rust.

If you change `blubber-core`, run `bash scripts/reproduce.sh verus` (`cargo verus verify -p blubber-core --locked --fwd-verus-args-to roots -- --no-cheating --rlimit 60`). Keep `--no-cheating` enabled so Verus rejects unproven assumptions. See [`ASSURANCE.md#reproduce`](ASSURANCE.md#reproduce).

To reproduce a byte or edit mismatch, replay a fuzz input via [`fuzz/README.md#run-a-target`](fuzz/README.md#run-a-target) or run the differential suite in [`crates/blubber/tests/v05_differential.rs`](crates/blubber/tests/v05_differential.rs) (`cargo test -p blubber --features alloc,derive --test v05_differential --locked`). A differential test feeds the same edits to an independent reference model and to production `&mut [u8]` sessions, then compares the bytes.

## How patches land

I build Blubber by directing coding agents and checking their work with proofs, model checks, fuzzing and runtime tests.

The public repository is exported from my working repository. Accepted pull requests enter the working repository and appear in the next public export with your attribution.
