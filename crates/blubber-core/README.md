# `blubber-core`

The allocation-free, Verus-verified byte engine underneath `blubber`. Most Solana programs depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/main/crates/blubber/README.md#what-this-crate-gives-you) directly, or pull `blubber-core` alongside `#[blubber::account(verus)]` to prove protocol transitions straight on `&mut [u8]`.

## Why programs depend on `blubber`

Calling `blubber-core` primitives directly means upholding their bounds, header and offset preconditions yourself. `blubber` wraps them in generated `Ref`, `Mut` and `Handle` types that enforce those rules automatically.

## What's inside

`blubber-core` is `#![no_std]` and `#![forbid(unsafe_code)]`, with no runtime layout interpreter. Every core operation compiles directly to static Rust calls and verifies under Verus:

- **Account envelope (`envelope`)**: 16-byte header parse/init, permanent closed tombstone (`[0xFF; 8]` + `FLAG_CLOSED`), 2-phase fail-closed CPI lock (`FLAG_CPI_LOCK`), and wrapping `edit_gen` commits.
- **Verified codecs (`codec`)**: Unaligned LE codecs, canonical NaN `f32`/`f64`, `WireAddress`, `FixedOption<T>`, and offset-indexed `WireFixed` / `WireKey` traits backing `#[blubber::account(verus)]`.
- **Overlap-safe byte splicing (`moves`, `splice`, `struct_dir`)**: `vstd`-verified `slice::copy_within` mover, recursive narrow/wide directory patching, `sol_memmove` struct-directory parking, and unbounded-depth schema preservation proofs (`proofs/preservation.rs`).
- **32-item chunked collections (`chunked_list`, `utf8`)**: Compact 2-byte inner offsets auto-widening to 4-byte offsets past 32,767 B, chunk-batched UTF-8 checks, and full 2-layer item-preservation framing across every mutator.
- **Sorted fixed collections, migrations & rent maths (`strided`, `map_ops`, `transform`, `rent_math`, `disjoint`, `search`, `words`, `encode`, `arithmetic`, `error`)**: Canonical wire-key strided `List`/`Map`/`Set` operations, stale-byte-proof zero-filling account migrations, 2-band surplus-safe rent refund caps, disjoint index checks, and 33 contiguous `ErrorKind` codes (`0xB101..=0xB121`).

See the [crate rustdoc](https://docs.rs/blubber-core/0.8.0/blubber_core/) for module-level API examples.

## Auditor scope

- **Proved in [Verus](https://github.com/verus-lang/verus):** `--no-cheating --rlimit 60` verifies **699 items** in `blubber-core` plus **128 consumer proof items** in `tests/verus-consumer` (**827 total**, `0` errors, `0` skipped, `0` `assume`/`admit`/`external_body`): zero bytes written and `used_len` unchanged on `Err`, exact byte placement across edits, full `chunked_list` preservation, and schema validity preserved up to `MAX_DEPTH` (16). Backed by **37 Kani harnesses** and 6-shard Miri (Stacked and Tree Borrows).
- **Outside the proofs:** Pinocchio runtime syscalls, `rustc` / LLVM lowering, and your handler's application authority rules.

See the [account byte format spec](https://github.com/moshthepitt/blubber/blob/main/SPEC.md#wire-formats) and the [full proof inventory](https://github.com/moshthepitt/blubber/blob/main/ASSURANCE.md#production-proofs-and-bounds).
