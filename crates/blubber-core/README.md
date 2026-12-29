# `blubber-core`

The low-level, allocation-free, Verus-verified byte engine underneath `blubber`. Most Solana programs should depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/main/crates/blubber/README.md#what-this-crate-gives-you) instead.

## Why programs depend on `blubber`

Calling `blubber-core` directly means upholding every bounds, header and offset precondition yourself. `blubber` wraps these primitives in generated `Ref` and `Mut` handles that enforce those rules for you.

## What's inside

`blubber-core` is `#![no_std]` and `#![forbid(unsafe_code)]`, with no runtime layout interpreter. It provides verified primitives for:

- 16-byte account headers — parse, init, permanent closed marker (`[0xFF; 8]` + `FLAG_CLOSED`), CPI (cross-program call) lock flag (`FLAG_CPI_LOCK`), and edit counter (`edit_gen`)
- Overlap-safe byte shifts (`move_bytes`) and in-place single byte shifts across offset directories
- Blocked variable lists (`chunked_list`) and paged B+tree maps and sets (`paged_map`)
- Sorted-map batch edits (`map_ops`), non-overlapping index checks (`disjoint`), binary key search (`compare_keys`, `Search`), UTF-8 validation (`validate_utf8`), and panic-free integer encoding (`encode`, `Error`, `ErrorKind`)

See the [crate rustdoc](https://docs.rs/blubber-core/0.6.0/blubber_core/) for module-level API examples.

## Auditor scope

- **Proved in [Verus](https://github.com/verus-lang/verus):** `--no-cheating --rlimit 60` verifies **669 items** (0 errors, 0 skipped proofs) — no panics or unwinds (`no_unwind`), zero bytes written and `used_len` unchanged on `Err`, exact byte placement across edits, and schema validity preserved up to `MAX_DEPTH` (16).
- **Outside the proofs:** SDK wrappers, `rustc` / LLVM code generation, and your program's authority checks. There is no external security audit yet.

See the [account byte format spec](https://github.com/moshthepitt/blubber/blob/main/SPEC.md#wire-formats) and the [full proof inventory](https://github.com/moshthepitt/blubber/blob/main/ASSURANCE.md#production-proofs-and-bounds).
