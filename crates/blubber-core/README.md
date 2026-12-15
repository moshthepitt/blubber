# `blubber-core`

`blubber-core` is the low-level, allocator-free validation and byte-moving crate underneath `blubber`. Most Solana programs should depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/main/crates/blubber/README.md#what-this-crate-gives-you) instead.

## Depend on `blubber` in program code

Calling `blubber-core` directly requires you to uphold bounds, layout and offset preconditions yourself. `blubber` wraps these routines in generated typed readers and editors that uphold those preconditions for you.

## Work with encoded bytes

`blubber-core` exposes `validate`, `validate_utf8`, `Error` and `ErrorKind`; each error reports the `ErrorKind` and failing byte offset. `validate_utf8` checks a byte slice in constant space without allocating. See the validation example in [crate rustdoc](https://docs.rs/blubber-core/latest/blubber_core/#validate-bytes).

## Verification scope

[Verus](https://github.com/verus-lang/verus) formally checks this crate's byte-moving and validation routines against their preconditions and proves that `validate` accepts exactly the specified encoding. SDK behaviour, compiler code generation, custom codecs and application authority sit outside those proofs.

See [`SPEC.md#wire-formats`](https://github.com/moshthepitt/blubber/blob/main/SPEC.md#wire-formats) for the wire format rules and [`ASSURANCE.md#production-proofs-and-bounds`](https://github.com/moshthepitt/blubber/blob/main/ASSURANCE.md#production-proofs-and-bounds) for the proof scope.
