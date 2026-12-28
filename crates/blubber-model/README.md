# `blubber-model`

Independent host reference model for Blubber differential tests.

Implements the 16-byte account header and every Blubber schema type
(`Unsigned`, `Signed`, `Bool`, `F32`, `F64`, `Address`, `Str`, `Array`,
`Newtype`, `Option`, `FixedOption`, `FlatList`, `ChunkedList`, `FlatMap`,
`FlatSet`, `PagedMap` inline + paged B+tree, `PagedSet` inline + paged B+tree,
`Struct`, and `Enum`) without sharing codecs or byte-moving code with
`blubber-core` or `blubber`.
