# Fuzzing

Two host fuzz targets feed arbitrary bytes and edit sequences into Blubber. An independent Rust model checks every successful operation and ensures failed calls leave every byte untouched.

## Choose a target

- [`validate`](fuzz_targets/validate.rs) - picks one of 20 representative Wire Format v2 schemas and container families (including the 16-byte account header, unified flat and chunked `List`, `Map`, and `Set`, fixed/padded/variable enums, `[T; N]`, `[bool; 3]`, `FixedOption`, `Option`, and newtypes) via [`tests/fuzz-replay`](../tests/fuzz-replay/src/lib.rs) and checks zero panics plus exact accept/reject and read parity against `blubber-model`.
- [`edit`](fuzz_targets/edit.rs) - runs in two modes chosen by bit 7 of the first byte:
  - **Valid-root differential mode** drives edits across every collection and enum family on an account against an independent Rust model, checking exact logical parity on `Ok`, wrapping `edit_gen` increments, agreement across lazy `open` and full `verify`, and zero byte writes on `Err`.
  - **Corrupt-root mode** starts from arbitrary untrusted bytes and runs `open`, `verify`, and single-op edits across all field families, failing if any call panics or modifies bytes on `Err`.

## Run a target

Every fuzz build needs a host C++ compiler, C++ headers and a linker library, and compiles with AddressSanitizer, debug assertions and overflow checks enabled. Both targets require `cargo-fuzz` 0.12.0 and `libfuzzer-sys` 0.4.13 and pin Rust `nightly-2025-12-08`.

Run a quick smoke check with `-runs=100`, or run a 600-second campaign matching `nightly.yml`, with a 65,536-byte input cap and a 30-second per-input timeout:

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

## Replay or regenerate a case

You do not need `libFuzzer` or the nightly compiler to replay the committed host corpus, seed mutations and generated edit histories. The default workspace member [`tests/fuzz-replay`](../tests/fuzz-replay/) runs them deterministically:

```bash
cargo +1.100.0 test -p blubber-fuzz-replay --locked
# or run the full workspace:
cargo +1.100.0 test --workspace --locked
```

[`fuzz/tests/replay.rs`](tests/replay.rs) shares the same oracle and replay source [`fuzz/tests/support/replay.rs`](tests/support/replay.rs).

To regenerate the directed host seeds (without requiring `libFuzzer` or a host C++ compiler), run:

```bash
cargo +1.100.0 run -p blubber-fuzz-replay --example seed --locked
```

When a fuzz run finds a failure, reduce it to a minimal input and add a named deterministic regression test in [`crates/blubber/tests/handles_collections.rs`](../crates/blubber/tests/handles_collections.rs) or [`tests/fuzz-replay`](../tests/fuzz-replay/) before merging. Leave the rest of the evolving scratch corpus under `target/`.

## Check what the run covered

Lazy open and explicit `verify` follow [`docs/trust-model.md#choose-an-open-mode`](../docs/trust-model.md#choose-an-open-mode) (including untouched corrupt paths on lazy open and multi-step write visibility before rollback).

Fallible iterator probes cap visits at 256 items so a large corrupt count cannot stall a single input. Explicit `verify` (`Account::verify` / `Schema::validate`) still checks the complete selected region. The input layout lives in [`tests/fuzz-replay/src/lib.rs`](../tests/fuzz-replay/src/lib.rs) (re-exported by [`src/lib.rs`](src/lib.rs)).

The host fixtures test 20 representative schemas and containers, and edit histories are capped per input. Because the schemas and histories are bounded, a passing timed run is bounded evidence, not a proof over every schema or history length. Continuous fuzzing runs in `nightly.yml`, and deterministic host replays run on every workspace test pass. See [`ASSURANCE.md#reproduce`](../ASSURANCE.md#reproduce) for proof boundaries and reproduction commands.
