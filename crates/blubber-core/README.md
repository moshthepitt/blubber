# `blubber-core`

`blubber-core` is the low-level, allocation-free, Verus-verified byte engine underneath `blubber`. Most Solana programs should depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/v0.6.0/crates/blubber/README.md#what-this-crate-gives-you) instead.

## Depend on `blubber` in program code

Calling `blubber-core` directly means you have to uphold bounds, header and offset preconditions yourself. `blubber` wraps `blubber-core`'s primitives in generated `Ref` and `Mut` handles that uphold those preconditions for you.

## What's inside

`blubber-core` is `#![no_std]` and `#![forbid(unsafe_code)]`, with no runtime layout interpreter. It exposes verified primitives for:

- 16-byte account headers (`envelope`: parse, init, `[0xFF; 8]` + `FLAG_CLOSED` tombstone, `FLAG_CPI_LOCK`, `edit_gen`)
- Overlap-safe directional byte moves (`move_bytes`) and strided directory splicing (`splice`)
- Blocked variable lists (`chunked_list`) and inline/paged B+tree maps and sets (`paged_map`)
- Sorted-map batch operations (`map_ops`), pairwise-disjoint index checks (`disjoint`), key search (`search`), UTF-8 validation (`validate_utf8`), and panic-free word/byte encoding (`encode`, `words`, `Error`, `ErrorKind`)

See the example in [crate rustdoc](https://docs.rs/blubber-core/0.6.0/blubber_core/).

## Verification scope

[Verus](https://github.com/verus-lang/verus) checks `blubber-core` under `--no-cheating --rlimit 60` (**669 verified items**, 0 errors, 0 skipped proofs). It proves that verified operations never unwind (`no_unwind`), leave `used_len` and account bytes untouched on `Err`, place every replacement, suffix and tail byte accurately, and preserve unbounded-depth (`<= MAX_DEPTH`) schema validity end-to-end across `splice_region` and `splice_indexed`.

SDK behaviour, compiler code generation and application authority sit outside those proofs.

See [`SPEC.md#wire-formats`](https://github.com/moshthepitt/blubber/blob/v0.6.0/SPEC.md#wire-formats) for the wire format rules and [`ASSURANCE.md#production-proofs-and-bounds`](https://github.com/moshthepitt/blubber/blob/v0.6.0/ASSURANCE.md#production-proofs-and-bounds) for the full proof scope.
