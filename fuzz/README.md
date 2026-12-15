# Fuzzing

Four fuzz targets feed corrupted bytes and edit sequences into Blubber. An independent owned implementation computes the expected values and bytes as a ground truth model. Each differential test feeds the same inputs to the model and to production storage, then compares the results.

## Choose a target

Two targets run on the host against slice and vector storage. Two run through SBF across both architectures, v0 and v3. SBF is Solana's on-chain bytecode target. The SDK runs use real borrow guards and runtime memory profiles, including direct mapping. Direct mapping maps account data straight into guest memory without copying.

- [`validate`](fuzz_targets/validate.rs) - picks one of 43 representative schemas, probes a byte offset and compares checked validity against the model for raw bytes and for bytes wrapped in a valid header. A checked load scans all used bytes against the schema before returning a view or running an edit callback.
- [`edit`](fuzz_targets/edit.rs) - runs up to 32 edit commands of 8 bytes each using up to 8,192 input bytes for the initial state. On valid roots it compares full logical values, used bytes and the untouched regions before the write, in sibling fields, in spare capacity and in any shrunk tail. On invalid roots it runs fallible selected reads and edits and fails on any panic.
- [`policy_read`](fuzz_targets/policy_read.rs) - runs authenticated reads on v0 and v3 SBF fixtures across memory profiles and compares the return status and read digest with host replay. The read digest is a hash of every observed value and error.
- [`policy_edit`](fuzz_targets/policy_edit.rs) - runs up to 32 authenticated edit commands of 8 bytes each with real guards on v0 and v3 SBF fixtures. It compares return status, read digest, session poison and full physical bytes before `Drop` against host replay, and checks decodable roots against the model. A detected fault that poisons the session blocks ordinary typed reuse, and a closed session has ended its borrow.

## Run a target

Every fuzz build needs a host C++ compiler, C++ headers and a linker library, and compiles with AddressSanitizer, debug assertions and overflow checks enabled. Both host and SDK targets require `cargo-fuzz` 0.12.0 and `libfuzzer-sys` 0.4.13.

Host targets (`validate` and `edit`) pin Rust `nightly-2025-12-08`. Run a quick smoke check with `-runs=100`, or run a 600-second campaign matching `nightly.yml` for `validate` and `edit`, with a 65,536-byte input cap and a 30-second per-input timeout:

```bash
# Quick smoke check
cargo +nightly-2025-12-08 fuzz run validate --fuzz-dir fuzz -- -runs=100 -max_len=65536 -timeout=30

# 600-second runs matching nightly.yml
cargo +nightly-2025-12-08 fuzz run validate --fuzz-dir fuzz -- -max_total_time=600 -max_len=65536 -timeout=30
cargo +nightly-2025-12-08 fuzz run edit --fuzz-dir fuzz -- -max_total_time=600 -max_len=65536 -timeout=30
```

To run a longer host campaign into a scratch corpus under `target/`, pass the corpus directory and raise `-max_total_time`:

```bash
cargo +nightly-2025-12-08 fuzz run validate target/fuzz-corpus/validate --fuzz-dir fuzz -- -max_total_time=3600 -max_len=65536 -timeout=30
```

SDK targets (`policy_read` and `policy_edit`) pin Rust 1.100.0 with `RUSTC_BOOTSTRAP=1`. First build `programs/policy` with `--features corrupt` for SBF v0 and v3 using `cargo-build-sbf` and `platform-tools` v1.53, then run the target with `BLUBBER_POLICY_ELF` and `BLUBBER_POLICY_ELF_V3` pointing to the built program stems:

```bash
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v0 \
  --manifest-path programs/policy/Cargo.toml --sbf-out-dir target/fuzz-sbf/v0 --features corrupt -- --locked
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path programs/policy/Cargo.toml --sbf-out-dir target/fuzz-sbf/v3 --features corrupt -- --locked

RUSTC_BOOTSTRAP=1 \
  BLUBBER_POLICY_ELF=target/fuzz-sbf/v0/blubber_policy \
  BLUBBER_POLICY_ELF_V3=target/fuzz-sbf/v3/blubber_policy \
  cargo +1.100.0 fuzz run policy_read --fuzz-dir fuzz --features sdk-fuzz -- -max_total_time=600 -max_len=65536 -timeout=30

RUSTC_BOOTSTRAP=1 \
  BLUBBER_POLICY_ELF=target/fuzz-sbf/v0/blubber_policy \
  BLUBBER_POLICY_ELF_V3=target/fuzz-sbf/v3/blubber_policy \
  cargo +1.100.0 fuzz run policy_edit --fuzz-dir fuzz --features sdk-fuzz -- -max_total_time=600 -max_len=65536 -timeout=30
```

## Replay or regenerate a case

You do not need `libFuzzer` or the nightly compiler to replay the committed host corpus, seed mutations and generated edit histories. The default workspace member [`tests/fuzz-replay`](../tests/fuzz-replay/) runs them deterministically:

```bash
cargo +1.100.0 test -p blubber-fuzz-replay --locked
# or run the full workspace:
cargo +1.100.0 test --workspace --locked
```

[`fuzz/tests/replay.rs`](tests/replay.rs) shares the same oracle and replay source [`fuzz/tests/support/replay.rs`](tests/support/replay.rs).

To regenerate the directed host seeds, run:

```bash
cargo +1.100.0 run --manifest-path fuzz/Cargo.toml --example seed --locked
```

To regenerate the SDK seeds without colliding with workspace build artefacts, set a separate target directory:

```bash
CARGO_TARGET_DIR=target/fuzz-seed cargo +1.100.0 run --manifest-path fuzz/Cargo.toml --example seed --locked --features sdk-fuzz
```

When a fuzz run finds a failure, reduce it to a minimal input and add a named deterministic regression test in [`crates/blubber/tests/adversarial.rs`](../crates/blubber/tests/adversarial.rs) before merging. Leave the rest of the evolving scratch corpus under `target/`.

## Check what the run covered

With `verify-on-load` off, a lazy load checks the account header up front and checks only the fields you touch. When a target runs a fallible read or edit on an invalid root, corrupt bytes outside the touched path can stay untouched. Earlier edits completed before a callback error also remain in storage unless the instruction rolls back or the caller restores the bytes.

Fallible iterator probes cap visits at 256 items on the host and 32 items in the SDK targets so a large corrupt count cannot stall a single input. Strict validation still checks the complete selected region.

The SDK targets cover checked rejection, lazy touched faults, interrupted encoders, partial progress inside callbacks, CPI handoff and reopen, and checked recovery via `load_checked_mut`. Reopening starts a session with a fresh in-memory poison flag and leaves any underlying corruption subject to the selected load policy. The input layouts are in [`src/lib.rs`](src/lib.rs) for the host targets and [`src/corrupt.rs`](src/corrupt.rs) for the SDK targets.

The host fixtures test 43 representative schemas up to depth 8. Host edit and SDK histories are capped at 32 commands. Because the schemas and histories are bounded, a passing timed run is bounded evidence, not a proof over every schema or history length. Continuous fuzzing runs in the nightly workflow (`nightly.yml`), while deterministic host corrupt-history assertions live in [`crates/blubber/tests/adversarial.rs`](../crates/blubber/tests/adversarial.rs) and [`crates/blubber/tests/it/corrupt_histories.rs`](../crates/blubber/tests/it/corrupt_histories.rs). See [`ASSURANCE.md#corrupted-byte-qa-evidence`](../ASSURANCE.md#corrupted-byte-qa-evidence) and [`ASSURANCE.md#reproduce`](../ASSURANCE.md#reproduce) for proof boundaries and reproduction commands.
