# `blubber-core`

`blubber-core` is the low-level, allocation-free validation and byte-moving crate underneath `blubber`. Most Solana programs should depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/v0.5.0/crates/blubber/README.md#what-this-crate-gives-you) instead.

## Depend on `blubber` in program code

Calling `blubber-core` directly means you have to uphold bounds, layout and offset preconditions yourself. `blubber` wraps `blubber_core::splice` and `blubber_core::validate` in generated readers and editors that uphold those preconditions for you.

## Work with encoded bytes

`blubber-core` exposes `validate`, `validate_utf8`, the `splice` module, `Error` and `ErrorKind`; each error reports the `ErrorKind` and failing byte offset. `validate_utf8` checks a byte slice in constant space without allocating. See the validation example in [crate rustdoc](https://docs.rs/blubber-core/0.5.0/blubber_core/#validate-bytes).

## Verification scope

[Verus](https://github.com/verus-lang/verus) checks `blubber-core` with no skipped proofs (`--no-cheating`). It proves that all five `splice` functions never panic or unwind and leave `used_len` and account bytes untouched on `Err`, that `splice` and directional byte moves place every replacement, suffix and tail byte accurately, and that `validate` accepts exactly the format 1 wire encoding.

End-to-end schema-validity preservation across patched offset-table and count words is checked by Kani and `blubber-model` differential tests. SDK behaviour, compiler code generation, custom codecs and application authority sit outside those proofs.

See [`SPEC.md#wire-formats`](https://github.com/moshthepitt/blubber/blob/v0.5.0/SPEC.md#wire-formats) for the wire format rules and [`ASSURANCE.md#production-proofs-and-bounds`](https://github.com/moshthepitt/blubber/blob/v0.5.0/ASSURANCE.md#production-proofs-and-bounds) for the proof scope.
