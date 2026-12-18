# Fuzzing

Two host fuzz targets feed corrupted bytes and edit sequences into Blubber. An independent owned implementation (`blubber-model`) computes the expected values and bytes as a ground-truth model. Each differential test feeds the same inputs to the model and to production `&mut [u8]` sessions, then compares the results.

## Choose a target

- [`validate`](fuzz_targets/validate.rs) - picks one of 24 representative schemas (up to depth 8, including full account headers, fixed/padded/variable enums, `[T; N]`, `[bool; 3]` `Fixed` decoding where only `0x00`/`0x01` are valid per byte, and `Address` maps), compares checked validity and canonical round-tripping against `blubber-model`, and probes lazy `ListRef`/`MapRef` readers (`get`, `iter`, `range`, `keys`, `first_key_value`, `last_key_value`).
- [`edit`](fuzz_targets/edit.rs) - runs in two modes chosen by bit 7 of the first byte: valid-root differential mode executes up to 32 three-byte edit commands across 24 v0.5 mutation ops (including `extend_sorted`, `remove_sorted`, `remove_if`, `entry_or_insert`, `into_variant_record` and `get_disjoint_by_index_mut`), checking exact active bytes against `blubber-model` on `Ok` and checking that zero bytes changed on `Err`; corrupt-root mode starts from arbitrary untrusted bytes and runs `read`, `read_unchecked` and `edit_unchecked`, failing if any call panics or modifies bytes on `Err`.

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

When a fuzz run finds a failure, reduce it to a minimal input and add a named deterministic regression test in [`crates/blubber/tests/session_05.rs`](../crates/blubber/tests/session_05.rs) or [`crates/blubber/tests/v05_differential.rs`](../crates/blubber/tests/v05_differential.rs) before merging. Leave the rest of the evolving scratch corpus under `target/`.

## Check what the run covered

An unchecked load checks the 12-byte header up front and validates each variable field as you touch it. When a target runs a fallible read or edit on an invalid root, corrupt bytes outside the touched path can stay untouched. Earlier edits that succeeded before a later error also remain in storage unless the transaction rolls back or the caller restores the bytes.

Fallible iterator probes cap visits at 256 items so a large corrupt count cannot stall a single input. Strict validation still checks the complete selected region. The input layout is in [`src/lib.rs`](src/lib.rs).

The host fixtures test 24 representative schemas up to depth 8, and edit histories are capped at 32 commands. Because the schemas and histories are bounded, a passing timed run is bounded evidence, not a proof over every schema or history length. Continuous fuzzing runs in `nightly.yml`, while deterministic differential tests live in [`crates/blubber/tests/v05_differential.rs`](../crates/blubber/tests/v05_differential.rs). See [`ASSURANCE.md#reproduce`](../ASSURANCE.md#reproduce) for proof boundaries and reproduction commands.
