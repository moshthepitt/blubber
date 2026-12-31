//! Blubber binary format chunked variable `List`/`Map`/`Set` primitives (default `B = 32`).
//!
//! Layout:
//! - Empty list (`count == 0`): exact 4 bytes `[0u32 LE]`.
//! - Non-empty list (`count > 0`):
//!   `[count: u32 LE][chunk_count: u32 LE][(chunk_count - 1) × (cum_items: u32 LE, end: u32 LE)][chunk_0 .. chunk_{M-1}]`
//! - Each chunk (`1 <= n <= max_chunk_items`):
//!   `[hdr: u16 LE]` (`n = hdr & 0x7FFF`, `wide = (hdr & 0x8000) != 0`),
//!   `(n - 1)` relative inner ends (`u16 LE` if `!wide`, `u32 LE` if `wide`, final end elided `== chunk_payload_len`),
//!   followed by contiguous item payload bytes.
//! - Canonical narrow/wide rule: `wide == false` iff `chunk_payload_len <= 32_767`.

#![cfg_attr(verus_only, allow(missing_docs))]
#![allow(clippy::question_mark)] // Verus has no `no_unwind` contract for `FromResidual`.

use crate::encode::encode_bytes;
use crate::error::{Error, ErrorKind, Result};
use crate::moves::move_bytes;
use crate::splice::{patch_dir_runs, preflight_dir_runs};
use crate::struct_dir::{park_suffix, struct_anc_run, unpark_suffix, var_field_span};
#[cfg(verus_only)]
pub use crate::utf8::is_utf8_boundary_byte;
use crate::utf8::validate_utf8_u16_boundaries;
#[cfg(verus_only)]
use crate::utf8::{
    encoded_boundaries_valid, encoded_boundary_at, encoded_segment_end, encoded_segment_start,
    utf8_valid,
};
#[cfg(verus_only)]
pub use crate::words::le_u16;
#[cfg(verus_only)]
use crate::words::{le_word, u16_subrange, word_subrange};
use crate::words::{
    read_contained_u16, read_contained_word, read_u32, write_contained_u16, write_directory_word,
    Span,
};
use vstd::prelude::*;

/// Expands to a zero-initialized 64-byte array literal so Verus preserves `no_unwind`
/// without invoking `vstd::array::array_fill_for_copy_types`.
macro_rules! zero_array_64 {
    () => {
        zero_array_64!(@4 0u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    };
    (@4 $($z:expr),*) => {
        [$($z,)* $($z,)* $($z,)* $($z),*]
    };
}

verus! {

/// Default maximum items per chunk (`B = 32`).
pub const DEFAULT_CHUNK_SIZE: u16 = 32;

/// Bit 15 of the 2-byte chunk header: `1` selects 4-byte `u32` LE inner ends,
/// `0` selects 2-byte `u16` LE inner ends.
pub const WIDE_CHUNK_FLAG: u16 = 0x8000;

/// Bits `0..=14` of the 2-byte chunk header storing the chunk item count `n`.
pub const CHUNK_COUNT_MASK: u16 = 0x7FFF;

/// Maximum chunk payload byte length that uses canonical narrow (`u16` LE) inner ends.
pub const NARROW_PAYLOAD_LIMIT: u32 = 32_767;

/// Resolved wire coordinates for an item inside a chunked variable `List`/`Map`/`Set`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkLocation {
    /// Zero-based index of the containing chunk (`0 <= chunk_idx < chunk_count`).
    pub chunk_idx: u32,
    /// Byte span of the entire containing chunk relative to the list region.
    pub chunk_span: Span,
    /// Zero-based index of the item within its chunk (`0 <= item_in_chunk < chunk_items`).
    pub item_in_chunk: u16,
    /// Byte span of the item payload relative to the list region.
    pub item_span: Span,
    /// Total number of items stored in the containing chunk (`1 <= chunk_items <= max_chunk_items`).
    pub chunk_items: u16,
    /// Whether the containing chunk uses wide (`u32` LE) inner end offsets.
    pub chunk_wide: bool,
}

/// Decoded metadata for one chunk inside a chunked variable `List`/`Map`/`Set`, obtained in `O(1)` time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkMeta {
    /// Absolute byte offset of the chunk start inside the list region.
    pub chunk_start: u32,
    /// Absolute byte offset of the chunk end inside the list region.
    pub chunk_end: u32,
    /// Number of items stored in this chunk (`1 <= n_items <= block_size`).
    pub n_items: u16,
    /// Whether this chunk uses wide (`u32` LE) inner end offsets (`payload_len > 32_767`).
    pub wide: bool,
    /// Absolute byte offset of the inner end directory (`chunk_start + 2`).
    pub inner_dir_off: u32,
    /// Absolute byte offset of the chunk payload (`chunk_start + dir_bytes`).
    pub payload_start: u32,
    /// Total payload byte length of this chunk (`chunk_end - payload_start`).
    pub payload_len: u32,
}

// ===========================================================================
// Specifications
// ===========================================================================

/// Directory byte width (header + `(n - 1)` inner ends) for a chunk of `n` items.
pub open spec fn spec_chunk_dir_bytes(n: int, wide: bool) -> int {
    if n <= 1 {
        2
    } else if wide {
        2 + (n - 1) * 4
    } else {
        2 + (n - 1) * 2
    }
}

/// Inner end offset `idx` (`0 <= idx < n - 1`) inside the chunk starting at `chunk_start`.
pub open spec fn spec_inner_end(bytes: Seq<u8>, chunk_start: int, wide: bool, idx: int) -> int {
    if wide {
        le_word(bytes, chunk_start + 2 + idx * 4)
    } else {
        le_u16(bytes, chunk_start + 2 + idx * 2)
    }
}

/// Outer directory cumulative item count for chunk `idx` (`0 <= idx < chunk_count - 1`).
pub open spec fn spec_outer_cum(bytes: Seq<u8>, idx: int) -> int {
    le_word(bytes, 8 + idx * 8)
}

/// Outer directory relative chunk end for chunk `idx` (`0 <= idx < chunk_count - 1`).
pub open spec fn spec_outer_end(bytes: Seq<u8>, idx: int) -> int {
    le_word(bytes, 8 + idx * 8 + 4)
}

/// Cumulative item count before chunk `c`.
pub open spec fn spec_chunk_prev_cum(bytes: Seq<u8>, c: int) -> int {
    if c == 0 { 0 } else { spec_outer_cum(bytes, c - 1) }
}

/// Cumulative item count through chunk `c`.
pub open spec fn spec_chunk_cum(bytes: Seq<u8>, count: int, chunk_count: int, c: int) -> int {
    if c < chunk_count - 1 { spec_outer_cum(bytes, c) } else { count }
}

/// Relative start offset of chunk `c` inside the chunk payload area.
pub open spec fn spec_chunk_rel_start(bytes: Seq<u8>, c: int) -> int {
    if c == 0 { 0 } else { spec_outer_end(bytes, c - 1) }
}

/// Relative end offset of chunk `c` inside the chunk payload area.
pub open spec fn spec_chunk_rel_end(
    bytes: Seq<u8>,
    total_chunks_len: int,
    chunk_count: int,
    c: int,
) -> int {
    if c < chunk_count - 1 { spec_outer_end(bytes, c) } else { total_chunks_len }
}

/// Absolute byte offset of chunk `chunk_idx`'s 2-byte header inside a non-empty chunked collection.
pub open spec fn spec_chunk_abs_start(bytes: Seq<u8>, chunk_idx: int) -> int {
    8 + (le_word(bytes, 4) - 1) * 8 + spec_chunk_rel_start(bytes, chunk_idx)
}

/// Payload byte length of chunk `chunk_idx` inside a non-empty chunked collection of length `list_len`.
pub open spec fn spec_chunk_payload_len(bytes: Seq<u8>, list_len: int, chunk_idx: int) -> int {
    let chunk_count = le_word(bytes, 4);
    let chunks_base = 8 + (chunk_count - 1) * 8;
    let total_chunks_len = list_len - chunks_base;
    let rel_start = spec_chunk_rel_start(bytes, chunk_idx);
    let rel_end = spec_chunk_rel_end(bytes, total_chunks_len, chunk_count, chunk_idx);
    let hdr = le_u16(bytes, chunks_base + rel_start);
    (rel_end - rel_start) - spec_chunk_dir_bytes(hdr % 32768, hdr >= 32768)
}

/// Payload-relative start offset of item `local` within a chunk.
pub open spec fn spec_item_rel_start(
    bytes: Seq<u8>,
    chunk_start: int,
    wide: bool,
    local: int,
) -> int {
    if local == 0 { 0 } else { spec_inner_end(bytes, chunk_start, wide, local - 1) }
}

/// Payload-relative end offset of item `local` within a chunk of `n` items.
pub open spec fn spec_item_rel_end(
    bytes: Seq<u8>,
    chunk_start: int,
    wide: bool,
    n: int,
    payload_len: int,
    local: int,
) -> int {
    if local + 1 == n { payload_len } else { spec_inner_end(bytes, chunk_start, wide, local) }
}

/// Structural validity of a single chunk occupying `bytes[start..end]`.
pub open spec fn chunk_valid(
    bytes: Seq<u8>,
    start: int,
    end: int,
    expected_n: int,
    max_chunk_items: u16,
) -> bool {
    &&& 0 <= start < end <= bytes.len()
    &&& end - start >= 2
    &&& {
        let hdr = le_u16(bytes, start);
        let n = hdr % 32768;
        let wide = hdr >= 32768;
        let dir_bytes = spec_chunk_dir_bytes(n, wide);
        &&& 1 <= n <= max_chunk_items as int
        &&& n == expected_n
        &&& dir_bytes <= end - start
        &&& {
            let payload_len = (end - start) - dir_bytes;
            &&& wide == (payload_len > NARROW_PAYLOAD_LIMIT as int)
            &&& forall|i: int| 0 <= i < n - 1 ==> {
                let cur = #[trigger] spec_inner_end(bytes, start, wide, i);
                &&& 0 <= cur <= payload_len
                &&& (i == 0 || spec_inner_end(bytes, start, wide, i - 1) <= cur)
            }
        }
    }
}

/// Structural validity of outer chunk slot `c` inside a non-empty chunked variable collection.
pub open spec fn chunk_entry_valid(
    bytes: Seq<u8>,
    count: int,
    chunk_count: int,
    chunks_base: int,
    total_chunks_len: int,
    max_chunk_items: u16,
    c: int,
) -> bool {
    let prev_cum = spec_chunk_prev_cum(bytes, c);
    let cum = spec_chunk_cum(bytes, count, chunk_count, c);
    let rel_start = spec_chunk_rel_start(bytes, c);
    let rel_end = spec_chunk_rel_end(bytes, total_chunks_len, chunk_count, c);
    &&& prev_cum < cum
    &&& (c < chunk_count - 1 ==> cum < count)
    &&& rel_start < rel_end <= total_chunks_len
    &&& chunk_valid(
        bytes,
        chunks_base + rel_start,
        chunks_base + rel_end,
        cum - prev_cum,
        max_chunk_items,
    )
}

/// Structural validity of a chunked variable `List`/`Map`/`Set` byte region.
pub open spec fn chunked_list_valid(bytes: Seq<u8>, max_chunk_items: u16) -> bool {
    &&& 1 <= max_chunk_items <= CHUNK_COUNT_MASK
    &&& 4 <= bytes.len() <= u32::MAX
    &&& {
        let count = le_word(bytes, 0);
        if count == 0 {
            bytes.len() == 4
        } else {
            &&& bytes.len() >= 8
            &&& {
                let chunk_count = le_word(bytes, 4);
                &&& chunk_count >= 1
                &&& {
                    let chunks_base = 8 + (chunk_count - 1) * 8;
                    &&& chunks_base <= bytes.len()
                    &&& {
                        let total_chunks_len = bytes.len() - chunks_base;
                        forall|c: int| 0 <= c < chunk_count ==> #[trigger] chunk_entry_valid(
                            bytes,
                            count,
                            chunk_count,
                            chunks_base,
                            total_chunks_len,
                            max_chunk_items,
                            c,
                        )
                    }
                }
            }
        }
    }
}

/// Structural validity of a single chunk allowing a transiently over-wide header
/// (`wide == true` while `payload_len <= 32_767`, as produced by [`widen_chunk_in_place`]
/// and restored to canonical narrow by [`narrow_chunk_in_place`]).
pub open spec fn chunk_valid_relaxed(
    bytes: Seq<u8>,
    start: int,
    end: int,
    expected_n: int,
    max_chunk_items: u16,
) -> bool {
    &&& 0 <= start < end <= bytes.len()
    &&& end - start >= 2
    &&& {
        let hdr = le_u16(bytes, start);
        let n = hdr % 32768;
        let wide = hdr >= 32768;
        let dir_bytes = spec_chunk_dir_bytes(n, wide);
        &&& 1 <= n <= max_chunk_items as int
        &&& n == expected_n
        &&& dir_bytes <= end - start
        &&& {
            let payload_len = (end - start) - dir_bytes;
            &&& (!wide ==> payload_len <= NARROW_PAYLOAD_LIMIT as int)
            &&& forall|i: int| 0 <= i < n - 1 ==> {
                let cur = #[trigger] spec_inner_end(bytes, start, wide, i);
                &&& 0 <= cur <= payload_len
                &&& (i == 0 || spec_inner_end(bytes, start, wide, i - 1) <= cur)
            }
        }
    }
}

/// Outer chunk slot validity allowing chunk `relaxed_c` to be transiently over-wide.
pub open spec fn chunk_entry_valid_relaxed(
    bytes: Seq<u8>,
    count: int,
    chunk_count: int,
    chunks_base: int,
    total_chunks_len: int,
    max_chunk_items: u16,
    relaxed_c: int,
    c: int,
) -> bool {
    if c == relaxed_c {
        let prev_cum = spec_chunk_prev_cum(bytes, c);
        let cum = spec_chunk_cum(bytes, count, chunk_count, c);
        let rel_start = spec_chunk_rel_start(bytes, c);
        let rel_end = spec_chunk_rel_end(bytes, total_chunks_len, chunk_count, c);
        &&& prev_cum < cum
        &&& (c < chunk_count - 1 ==> cum < count)
        &&& rel_start < rel_end <= total_chunks_len
        &&& chunk_valid_relaxed(
            bytes,
            chunks_base + rel_start,
            chunks_base + rel_end,
            cum - prev_cum,
            max_chunk_items,
        )
    } else {
        chunk_entry_valid(
            bytes,
            count,
            chunk_count,
            chunks_base,
            total_chunks_len,
            max_chunk_items,
            c,
        )
    }
}

/// Structural validity of a chunked variable collection where chunk `relaxed_c` is allowed
/// to be transiently over-wide (used for [`widen_chunk_in_place`] / [`narrow_chunk_in_place`]).
pub open spec fn chunked_list_valid_relaxed_at(
    bytes: Seq<u8>,
    max_chunk_items: u16,
    relaxed_c: int,
) -> bool {
    &&& 1 <= max_chunk_items <= CHUNK_COUNT_MASK
    &&& 4 <= bytes.len() <= u32::MAX
    &&& {
        let count = le_word(bytes, 0);
        if count == 0 {
            bytes.len() == 4
        } else {
            &&& bytes.len() >= 8
            &&& {
                let chunk_count = le_word(bytes, 4);
                &&& chunk_count >= 1
                &&& {
                    let chunks_base = 8 + (chunk_count - 1) * 8;
                    &&& chunks_base <= bytes.len()
                    &&& {
                        let total_chunks_len = bytes.len() - chunks_base;
                        forall|c: int| 0 <= c < chunk_count ==> #[trigger] chunk_entry_valid_relaxed(
                            bytes,
                            count,
                            chunk_count,
                            chunks_base,
                            total_chunks_len,
                            max_chunk_items,
                            relaxed_c,
                            c,
                        )
                    }
                }
            }
        }
    }
}

/// Ordered sequence of raw item byte slices stored in a single chunk `bytes[start..end]`.
#[verifier::opaque]
pub open spec fn spec_chunk_items(bytes: Seq<u8>, start: int, end: int) -> Seq<Seq<u8>> {
    if 0 <= start < end <= bytes.len() && end - start >= 2 {
        let hdr = le_u16(bytes, start);
        let n = hdr % 32768;
        let wide = hdr >= 32768;
        let dir_bytes = spec_chunk_dir_bytes(n, wide);
        let payload_start = start + dir_bytes;
        let payload_len = (end - start) - dir_bytes;
        if n >= 1 && dir_bytes <= end - start {
            Seq::new(n as nat, |i: int| {
                let is = spec_item_rel_start(bytes, start, wide, i);
                let ie = spec_item_rel_end(bytes, start, wide, n, payload_len, i);
                if 0 <= is <= ie <= payload_len {
                    bytes.subrange(payload_start + is, payload_start + ie)
                } else {
                    Seq::empty()
                }
            })
        } else {
            Seq::empty()
        }
    } else {
        Seq::empty()
    }
}

/// Concatenated item byte sequences for chunks `[c .. chunk_count)`.
pub open spec fn spec_chunks_concat(
    bytes: Seq<u8>,
    chunk_count: int,
    chunks_base: int,
    total_chunks_len: int,
    c: int,
) -> Seq<Seq<u8>>
    decreases if chunk_count > c { chunk_count - c } else { 0 },
{
    if c < 0 || c >= chunk_count {
        Seq::empty()
    } else {
        let rs = spec_chunk_rel_start(bytes, c);
        let re = spec_chunk_rel_end(bytes, total_chunks_len, chunk_count, c);
        spec_chunk_items(bytes, chunks_base + rs, chunks_base + re)
            + spec_chunks_concat(bytes, chunk_count, chunks_base, total_chunks_len, c + 1)
    }
}

/// Ordered sequence of all item byte slices stored in a chunked variable collection.
#[verifier::opaque]
pub open spec fn spec_chunked_list_items(bytes: Seq<u8>) -> Seq<Seq<u8>> {
    if bytes.len() < 4 {
        Seq::empty()
    } else {
        let count = le_word(bytes, 0);
        if count == 0 || bytes.len() < 8 {
            Seq::empty()
        } else {
            let chunk_count = le_word(bytes, 4);
            let chunks_base = 8 + (chunk_count - 1) * 8;
            if chunk_count < 1 || chunks_base > bytes.len() {
                Seq::empty()
            } else {
                let total_chunks_len = bytes.len() - chunks_base;
                spec_chunks_concat(bytes, chunk_count, chunks_base, total_chunks_len, 0)
            }
        }
    }
}

/// Layer-1 opaque chunk frame lemma: relocating or preserving a chunk's exact bytes
/// preserves both [`chunk_valid`] and [`spec_chunk_items`].
#[verifier::spinoff_prover]
pub proof fn lemma_chunk_frame(
    a: Seq<u8>,
    b: Seq<u8>,
    s1: int,
    e1: int,
    s2: int,
    e2: int,
    expected_n: int,
    max_chunk_items: u16,
)
    requires
        0 <= s1 < e1 <= a.len(),
        0 <= s2 < e2 <= b.len(),
        e1 - s1 == e2 - s2,
        a.subrange(s1, e1) == b.subrange(s2, e2),
    ensures
        chunk_valid(a, s1, e1, expected_n, max_chunk_items)
            == chunk_valid(b, s2, e2, expected_n, max_chunk_items),
        spec_chunk_items(a, s1, e1) == spec_chunk_items(b, s2, e2),
{
    hide(le_word);
    hide(le_u16);
    reveal(spec_chunk_items);
    let sa = a.subrange(s1, e1);
    let sb = b.subrange(s2, e2);
    if e1 - s1 >= 2 {
        assert(sa[0] == sb[0] && sa[1] == sb[1]);
        assert(a[s1] == b[s2] && a[s1 + 1] == b[s2 + 1]);
        assert(le_u16(a, s1) == le_u16(b, s2)) by {
            reveal(le_u16);
        };
        let hdr = le_u16(a, s1);
        let n = hdr % 32768;
        let wide = hdr >= 32768;
        let dir_bytes = spec_chunk_dir_bytes(n, wide);
        if n >= 1 && dir_bytes <= e1 - s1 {
            assert forall|i: int| 0 <= i < n - 1 implies
                #[trigger] spec_inner_end(a, s1, wide, i) == spec_inner_end(b, s2, wide, i)
            by {
                if wide {
                    let off = 2 + i * 4;
                    assert(sa[off] == sb[off] && sa[off + 1] == sb[off + 1]
                        && sa[off + 2] == sb[off + 2] && sa[off + 3] == sb[off + 3]);
                    reveal(le_word);
                } else {
                    let off = 2 + i * 2;
                    assert(sa[off] == sb[off] && sa[off + 1] == sb[off + 1]);
                    reveal(le_u16);
                }
            };
            let payload_len = (e1 - s1) - dir_bytes;
            let p1 = s1 + dir_bytes;
            let p2 = s2 + dir_bytes;
            assert(chunk_valid(a, s1, e1, expected_n, max_chunk_items)
                == chunk_valid(b, s2, e2, expected_n, max_chunk_items)) by {
                if chunk_valid(a, s1, e1, expected_n, max_chunk_items) {
                    assert forall|i: int| 0 <= i < n - 1 implies {
                        let cur = #[trigger] spec_inner_end(b, s2, wide, i);
                        &&& 0 <= cur <= payload_len
                        &&& (i == 0 || spec_inner_end(b, s2, wide, i - 1) <= cur)
                    } by {
                        assert(spec_inner_end(b, s2, wide, i) == spec_inner_end(a, s1, wide, i));
                        if i > 0 {
                            assert(spec_inner_end(b, s2, wide, i - 1) == spec_inner_end(a, s1, wide, i - 1));
                        }
                    };
                }
                if chunk_valid(b, s2, e2, expected_n, max_chunk_items) {
                    assert forall|i: int| 0 <= i < n - 1 implies {
                        let cur = #[trigger] spec_inner_end(a, s1, wide, i);
                        &&& 0 <= cur <= payload_len
                        &&& (i == 0 || spec_inner_end(a, s1, wide, i - 1) <= cur)
                    } by {
                        assert(spec_inner_end(a, s1, wide, i) == spec_inner_end(b, s2, wide, i));
                        if i > 0 {
                            assert(spec_inner_end(a, s1, wide, i - 1) == spec_inner_end(b, s2, wide, i - 1));
                        }
                    };
                }
            };
            let seq1 = spec_chunk_items(a, s1, e1);
            let seq2 = spec_chunk_items(b, s2, e2);
            assert(seq1.len() == seq2.len());
            assert forall|i: int| 0 <= i < n implies #[trigger] seq1[i] == seq2[i] by {
                let is1 = spec_item_rel_start(a, s1, wide, i);
                let ie1 = spec_item_rel_end(a, s1, wide, n, payload_len, i);
                let is2 = spec_item_rel_start(b, s2, wide, i);
                let ie2 = spec_item_rel_end(b, s2, wide, n, payload_len, i);
                if i > 0 {
                    assert(spec_inner_end(a, s1, wide, i - 1) == spec_inner_end(b, s2, wide, i - 1));
                }
                if i + 1 < n {
                    assert(spec_inner_end(a, s1, wide, i) == spec_inner_end(b, s2, wide, i));
                }
                assert(is1 == is2 && ie1 == ie2);
                if 0 <= is1 <= ie1 <= payload_len {
                    let s_a = a.subrange(p1 + is1, p1 + ie1);
                    let s_b = b.subrange(p2 + is2, p2 + ie2);
                    assert(s_a =~= s_b) by {
                        assert forall|k: int| 0 <= k < ie1 - is1 implies
                            #[trigger] s_a[k] == s_b[k]
                        by {
                            let rel = dir_bytes + is1 + k;
                            assert(sa[rel] == sb[rel]);
                        };
                    };
                }
            };
            assert(seq1 =~= seq2);
        }
    }
}

/// Single-chunk validity & item-preservation lemma for re-encoding inner ends
/// (covers both narrow->wide widening and wide->narrow narrowing with identical payload bytes).
#[verifier::spinoff_prover]
pub proof fn lemma_chunk_reencode_items(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
    max_chunk_items: u16,
)
    requires
        1 <= n <= max_chunk_items as int,
        max_chunk_items <= CHUNK_COUNT_MASK,
        0 <= start < old_end <= before.len(),
        0 <= start < new_end <= after.len(),
        ({
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let new_dir = spec_chunk_dir_bytes(n, new_wide);
            let payload_len = (old_end - start) - old_dir;
            &&& old_dir <= old_end - start
            &&& new_dir + payload_len == new_end - start
            &&& le_u16(before, start) == (if old_wide { 32768 + n } else { n })
            &&& le_u16(after, start) == (if new_wide { 32768 + n } else { n })
            &&& forall|i: int| 0 <= i < n - 1 ==> {
                let cur = #[trigger] spec_inner_end(before, start, old_wide, i);
                &&& 0 <= cur <= payload_len
                &&& (i == 0 || spec_inner_end(before, start, old_wide, i - 1) <= cur)
                &&& spec_inner_end(after, start, new_wide, i) == cur
            }
            &&& after.subrange(start + new_dir, new_end) == before.subrange(start + old_dir, old_end)
        }),
    ensures
        spec_chunk_items(after, start, new_end) == spec_chunk_items(before, start, old_end),
        (new_wide || ((new_end - start) - spec_chunk_dir_bytes(n, new_wide)) <= NARROW_PAYLOAD_LIMIT as int)
            ==> chunk_valid_relaxed(after, start, new_end, n, max_chunk_items),
        (new_wide == (((new_end - start) - spec_chunk_dir_bytes(n, new_wide)) > NARROW_PAYLOAD_LIMIT as int))
            ==> chunk_valid(after, start, new_end, n, max_chunk_items),
{
    hide(le_word);
    hide(le_u16);
    reveal(spec_chunk_items);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let new_dir = spec_chunk_dir_bytes(n, new_wide);
    let payload_len = (old_end - start) - old_dir;
    let p_before = before.subrange(start + old_dir, old_end);
    let p_after = after.subrange(start + new_dir, new_end);
    let seq1 = spec_chunk_items(before, start, old_end);
    let seq2 = spec_chunk_items(after, start, new_end);
    assert(seq1.len() == n && seq2.len() == n);
    assert forall|i: int| 0 <= i < n implies #[trigger] seq2[i] == seq1[i] by {
        let is1 = spec_item_rel_start(before, start, old_wide, i);
        let ie1 = spec_item_rel_end(before, start, old_wide, n, payload_len, i);
        let is2 = spec_item_rel_start(after, start, new_wide, i);
        let ie2 = spec_item_rel_end(after, start, new_wide, n, payload_len, i);
        assert(is1 == is2 && ie1 == ie2);
        assert(0 <= is1 <= ie1 <= payload_len) by {
            if i > 0 && i + 1 < n {
                assert(spec_inner_end(before, start, old_wide, i - 1) <= spec_inner_end(before, start, old_wide, i));
            }
        };
        let s_a = after.subrange(start + new_dir + is2, start + new_dir + ie2);
        let s_b = before.subrange(start + old_dir + is1, start + old_dir + ie1);
        assert(s_a =~= s_b) by {
            assert forall|k: int| 0 <= k < ie1 - is1 implies
                #[trigger] s_a[k] == s_b[k]
            by {
                assert(p_after[is1 + k] == p_before[is1 + k]);
            };
        };
    };
    assert(seq2 =~= seq1);
    if new_wide || payload_len <= NARROW_PAYLOAD_LIMIT as int {
        assert(chunk_valid_relaxed(after, start, new_end, n, max_chunk_items)) by {
            assert forall|i: int| 0 <= i < n - 1 implies {
                let cur = #[trigger] spec_inner_end(after, start, new_wide, i);
                &&& 0 <= cur <= payload_len
                &&& (i == 0 || spec_inner_end(after, start, new_wide, i - 1) <= cur)
            } by {
                assert(spec_inner_end(after, start, new_wide, i)
                    == spec_inner_end(before, start, old_wide, i));
                if i > 0 {
                    assert(spec_inner_end(after, start, new_wide, i - 1)
                        == spec_inner_end(before, start, old_wide, i - 1));
                }
            };
        };
    }
    if new_wide == (((new_end - start) - spec_chunk_dir_bytes(n, new_wide)) > NARROW_PAYLOAD_LIMIT as int) {
        assert(chunk_valid(after, start, new_end, n, max_chunk_items)) by {
            assert forall|i: int| 0 <= i < n - 1 implies {
                let cur = #[trigger] spec_inner_end(after, start, new_wide, i);
                &&& 0 <= cur <= payload_len
                &&& (i == 0 || spec_inner_end(after, start, new_wide, i - 1) <= cur)
            } by {
                assert(spec_inner_end(after, start, new_wide, i)
                    == spec_inner_end(before, start, old_wide, i));
                if i > 0 {
                    assert(spec_inner_end(after, start, new_wide, i - 1)
                        == spec_inner_end(before, start, old_wide, i - 1));
                }
            };
        };
    }
}


/// Helper: copies `p_a[off_a .. off_a + len]` == `p_b[off_b .. off_b + len]` given equal parent slices.
proof fn lemma_subrange_eq_in_window(
    a: Seq<u8>,
    b: Seq<u8>,
    base_a: int,
    base_b: int,
    win_len: int,
    rel: int,
    item_len: int,
)
    requires
        0 <= base_a && base_a + win_len <= a.len(),
        0 <= base_b && base_b + win_len <= b.len(),
        0 <= rel && rel + item_len <= win_len,
        0 <= item_len,
        a.subrange(base_a, base_a + win_len) == b.subrange(base_b, base_b + win_len),
    ensures
        a.subrange(base_a + rel, base_a + rel + item_len)
            == b.subrange(base_b + rel, base_b + rel + item_len),
{
    let sa = a.subrange(base_a + rel, base_a + rel + item_len);
    let sb = b.subrange(base_b + rel, base_b + rel + item_len);
    let wa = a.subrange(base_a, base_a + win_len);
    let wb = b.subrange(base_b, base_b + win_len);
    assert(sa =~= sb) by {
        assert forall|k: int| 0 <= k < item_len implies #[trigger] sa[k] == sb[k] by {
            assert(wa[rel + k] == wb[rel + k]);
        };
    };
}

/// Constructs `chunk_valid` from pointwise inner-end facts without ever unfolding `chunk_valid(before)`.
proof fn lemma_build_chunk_valid(
    bytes: Seq<u8>,
    start: int,
    end: int,
    n: int,
    wide: bool,
    max_chunk_items: u16,
)
    requires
        0 <= start < end <= bytes.len(),
        end - start >= 2,
        1 <= n <= max_chunk_items as int,
        max_chunk_items <= CHUNK_COUNT_MASK,
        le_u16(bytes, start) == (if wide { 32768 + n } else { n }),
        spec_chunk_dir_bytes(n, wide) <= end - start,
        wide == (((end - start) - spec_chunk_dir_bytes(n, wide)) > NARROW_PAYLOAD_LIMIT as int),
        forall|i: int| 0 <= i < n - 1 ==> {
            let cur = #[trigger] spec_inner_end(bytes, start, wide, i);
            &&& 0 <= cur <= (end - start) - spec_chunk_dir_bytes(n, wide)
            &&& (i == 0 || spec_inner_end(bytes, start, wide, i - 1) <= cur)
        },
    ensures
        chunk_valid(bytes, start, end, n, max_chunk_items),
{
}

/// Pointwise extractor from `chunk_valid` so callers never expose the `i -> i - 1` quantifier loop to Z3.
proof fn lemma_valid_chunk_end(
    bytes: Seq<u8>,
    start: int,
    end: int,
    n: int,
    wide: bool,
    max_chunk_items: u16,
    i: int,
)
    requires
        chunk_valid(bytes, start, end, n, max_chunk_items),
        le_u16(bytes, start) == (if wide { 32768 + n } else { n }),
        0 <= i < n - 1,
    ensures
        0 <= spec_inner_end(bytes, start, wide, i) <= (end - start) - spec_chunk_dir_bytes(n, wide),
        i > 0 ==> spec_inner_end(bytes, start, wide, i - 1) <= spec_inner_end(bytes, start, wide, i),
{
}

/// Transitive monotonicity between any two inner ends `a <= b` of a valid chunk (no quantifier loop).
proof fn lemma_valid_chunk_end_mono(
    bytes: Seq<u8>,
    start: int,
    end: int,
    n: int,
    wide: bool,
    max_chunk_items: u16,
    a: int,
    b: int,
)
    requires
        chunk_valid(bytes, start, end, n, max_chunk_items),
        le_u16(bytes, start) == (if wide { 32768 + n } else { n }),
        0 <= a <= b < n - 1,
    ensures
        spec_inner_end(bytes, start, wide, a) <= spec_inner_end(bytes, start, wide, b),
    decreases b - a,
{
    hide(chunk_valid);
    if a < b {
        lemma_valid_chunk_end_mono(bytes, start, end, n, wide, max_chunk_items, a, b - 1);
        lemma_valid_chunk_end(bytes, start, end, n, wide, max_chunk_items, b);
    }
}

/// Length of [`spec_chunk_items`] for a valid chunk (keeps [`spec_chunk_items`] opaque at callers).
proof fn lemma_chunk_items_len(
    bytes: Seq<u8>,
    start: int,
    end: int,
    n: int,
    max_chunk_items: u16,
)
    requires
        chunk_valid(bytes, start, end, n, max_chunk_items),
    ensures
        spec_chunk_items(bytes, start, end).len() == n,
{
    reveal(spec_chunk_items);
}

/// Pointwise element accessor for [`spec_chunk_items`] on a valid chunk, keeping `Seq::new` opaque.
proof fn lemma_chunk_items_index(
    bytes: Seq<u8>,
    start: int,
    end: int,
    n: int,
    wide: bool,
    max_chunk_items: u16,
    i: int,
)
    requires
        chunk_valid(bytes, start, end, n, max_chunk_items),
        le_u16(bytes, start) == (if wide { 32768 + n } else { n }),
        0 <= i < n,
    ensures
        spec_chunk_items(bytes, start, end).len() == n,
        ({
            let dir = spec_chunk_dir_bytes(n, wide);
            let payload_len = (end - start) - dir;
            let is = spec_item_rel_start(bytes, start, wide, i);
            let ie = spec_item_rel_end(bytes, start, wide, n, payload_len, i);
            &&& 0 <= is <= ie <= payload_len
            &&& spec_chunk_items(bytes, start, end)[i]
                == bytes.subrange(start + dir + is, start + dir + ie)
        }),
{
    reveal(spec_chunk_items);
    if i > 0 {
        lemma_valid_chunk_end(bytes, start, end, n, wide, max_chunk_items, i - 1);
    }
    if i + 1 < n {
        lemma_valid_chunk_end(bytes, start, end, n, wide, max_chunk_items, i);
    }
}

/// Wrapper for clean trigger isolation in `lemma_chunk_insert_items`.
pub open spec fn spec_end_eq_inserted(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_wide: bool,
    new_wide: bool,
    n: int,
    local: int,
    item_len: int,
    prefix_len: int,
    old_payload: int,
) -> bool {
    forall|j: int| 0 <= j < n ==> #[trigger] spec_inner_end(after, start, new_wide, j) == (
        if j > local { spec_inner_end(before, start, old_wide, j - 1) + item_len }
        else if j == local { prefix_len + item_len }
        else if j == n - 1 { old_payload }
        else { spec_inner_end(before, start, old_wide, j) }
    )
}

proof fn lemma_end_eq_inserted_at(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_wide: bool,
    new_wide: bool,
    n: int,
    local: int,
    item_len: int,
    prefix_len: int,
    old_payload: int,
    j: int,
)
    requires
        spec_end_eq_inserted(before, after, start, old_wide, new_wide, n, local, item_len, prefix_len, old_payload),
        0 <= j < n,
    ensures
        spec_inner_end(after, start, new_wide, j) == (
            if j > local { spec_inner_end(before, start, old_wide, j - 1) + item_len }
            else if j == local { prefix_len + item_len }
            else if j == n - 1 { old_payload }
            else { spec_inner_end(before, start, old_wide, j) }
        ),
{
}

/// Helper: proves `chunk_valid` after inserting one item slot at `local`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_chunk_insert_valid(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
    local: int,
    item_len: int,
    prefix_len: int,
    max_chunk_items: u16,
)
    requires
        1 <= n < max_chunk_items as int,
        max_chunk_items <= CHUNK_COUNT_MASK,
        0 <= local <= n,
        0 <= item_len,
        chunk_valid(before, start, old_end, n, max_chunk_items),
        0 <= start < new_end <= after.len(),
        ({
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let old_payload = (old_end - start) - old_dir;
            let new_payload = old_payload + item_len;
            let new_dir = spec_chunk_dir_bytes(n + 1, new_wide);
            &&& le_u16(before, start) == (if old_wide { 32768 + n } else { n })
            &&& new_wide == (new_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& prefix_len == (if local == 0 { 0int }
                else if local == n { old_payload }
                else { spec_inner_end(before, start, old_wide, local - 1) })
            &&& new_end - start == new_dir + new_payload
            &&& le_u16(after, start) == (if new_wide { 32768 + (n + 1) } else { n + 1 })
            &&& spec_end_eq_inserted(
                before, after, start, old_wide, new_wide, n, local, item_len, prefix_len, old_payload,
            )
        }),
    ensures
        chunk_valid(after, start, new_end, n + 1, max_chunk_items),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(spec_end_eq_inserted);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let old_payload = (old_end - start) - old_dir;
    let new_payload = old_payload + item_len;
    assert(0 <= start < old_end <= before.len() && old_dir <= old_end - start) by {
        reveal(chunk_valid);
    };
    if 0 < local < n {
        lemma_valid_chunk_end(before, start, old_end, n, old_wide, max_chunk_items, local - 1);
    }
    assert forall|j: int| 0 <= j < n implies {
        let cur = #[trigger] spec_inner_end(after, start, new_wide, j);
        &&& 0 <= cur <= new_payload
        &&& (j == 0 || spec_inner_end(after, start, new_wide, j - 1) <= cur)
    } by {
        lemma_end_eq_inserted_at(
            before, after, start, old_wide, new_wide, n, local, item_len, prefix_len, old_payload, j,
        );
        if j > 0 {
            lemma_end_eq_inserted_at(
                before, after, start, old_wide, new_wide, n, local, item_len, prefix_len, old_payload, j - 1,
            );
        }
        if j > local {
            lemma_valid_chunk_end(before, start, old_end, n, old_wide, max_chunk_items, j - 1);
        } else if j < local && j < n - 1 {
            lemma_valid_chunk_end(before, start, old_end, n, old_wide, max_chunk_items, j);
        }
        if j > 0 && j < local && j == n - 1 {
            lemma_valid_chunk_end(before, start, old_end, n, old_wide, max_chunk_items, j - 1);
        }
    };
    lemma_build_chunk_valid(after, start, new_end, n + 1, new_wide, max_chunk_items);
}

/// Single-chunk validity & item-preservation lemma for inserting one item slot at `local` (`0 <= local <= n`).
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub proof fn lemma_chunk_insert_items(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
    local: int,
    item_len: int,
    prefix_len: int,
    max_chunk_items: u16,
)
    requires
        1 <= n < max_chunk_items as int,
        max_chunk_items <= CHUNK_COUNT_MASK,
        0 <= local <= n,
        0 <= item_len,
        chunk_valid(before, start, old_end, n, max_chunk_items),
        0 <= start < new_end <= after.len(),
        ({
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let old_payload = (old_end - start) - old_dir;
            let new_payload = old_payload + item_len;
            let new_dir = spec_chunk_dir_bytes(n + 1, new_wide);
            &&& le_u16(before, start) == (if old_wide { 32768 + n } else { n })
            &&& new_wide == (new_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& prefix_len == (if local == 0 { 0int }
                else if local == n { old_payload }
                else { spec_inner_end(before, start, old_wide, local - 1) })
            &&& new_end - start == new_dir + new_payload
            &&& le_u16(after, start) == (if new_wide { 32768 + (n + 1) } else { n + 1 })
            &&& spec_end_eq_inserted(
                before, after, start, old_wide, new_wide, n, local, item_len, prefix_len, old_payload,
            )
            &&& after.subrange(start + new_dir, start + new_dir + prefix_len)
                == before.subrange(start + old_dir, start + old_dir + prefix_len)
            &&& after.subrange(start + new_dir + prefix_len + item_len, new_end)
                == before.subrange(start + old_dir + prefix_len, old_end)
        }),
    ensures
        chunk_valid(after, start, new_end, n + 1, max_chunk_items),
        ({
            let new_dir = spec_chunk_dir_bytes(n + 1, new_wide);
            let slot = after.subrange(start + new_dir + prefix_len, start + new_dir + prefix_len + item_len);
            let old_items = spec_chunk_items(before, start, old_end);
            let new_items = spec_chunk_items(after, start, new_end);
            &&& old_items.len() == n
            &&& new_items.len() == n + 1
            &&& new_items == old_items.take(local) + seq![slot] + old_items.skip(local)
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(spec_end_eq_inserted);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let old_payload = (old_end - start) - old_dir;
    let new_payload = old_payload + item_len;
    let new_dir = spec_chunk_dir_bytes(n + 1, new_wide);
    assert(0 <= start < old_end <= before.len() && old_dir <= old_end - start) by {
        reveal(chunk_valid);
    };
    if 0 < local < n {
        lemma_valid_chunk_end(before, start, old_end, n, old_wide, max_chunk_items, local - 1);
    }
    lemma_chunk_insert_valid(
        before, after, start, old_end, new_end, n, old_wide, new_wide, local, item_len, prefix_len, max_chunk_items,
    );

    lemma_chunk_items_len(before, start, old_end, n, max_chunk_items);
    lemma_chunk_items_len(after, start, new_end, n + 1, max_chunk_items);
    let old_items = spec_chunk_items(before, start, old_end);
    let new_items = spec_chunk_items(after, start, new_end);
    let slot = after.subrange(start + new_dir + prefix_len, start + new_dir + prefix_len + item_len);
    let left = old_items.take(local);
    let mid = seq![slot];
    let right = old_items.skip(local);
    let left_mid = left + mid;
    let expected = left_mid + right;
    assert(left.len() == local && mid.len() == 1 && right.len() == n - local);
    assert(left_mid.len() == local + 1 && expected.len() == n + 1);
    assert(new_items.len() == expected.len());
    assert forall|i: int| 0 <= i < n + 1 implies #[trigger] new_items[i] == expected[i] by {
        lemma_chunk_items_index(after, start, new_end, n + 1, new_wide, max_chunk_items, i);
        if i > 0 {
            lemma_end_eq_inserted_at(
                before, after, start, old_wide, new_wide, n, local, item_len, prefix_len, old_payload, i - 1,
            );
        }
        if i < n {
            lemma_end_eq_inserted_at(
                before, after, start, old_wide, new_wide, n, local, item_len, prefix_len, old_payload, i,
            );
        }
        if i < local {
            assert(expected[i] == left_mid[i] && left_mid[i] == left[i] && left[i] == old_items[i]);
            lemma_chunk_items_index(before, start, old_end, n, old_wide, max_chunk_items, i);
            let is_old = spec_item_rel_start(before, start, old_wide, i);
            let ie_old = spec_item_rel_end(before, start, old_wide, n, old_payload, i);
            if local < n && i < local - 1 {
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, i, local - 1);
            }
            lemma_subrange_eq_in_window(
                after, before, start + new_dir, start + old_dir, prefix_len, is_old, ie_old - is_old,
            );
        } else if i == local {
            assert(expected[i] == left_mid[local] && left_mid[local] == mid[0] && mid[0] == slot);
            let is_new = spec_item_rel_start(after, start, new_wide, local);
            let ie_new = spec_item_rel_end(after, start, new_wide, n + 1, new_payload, local);
            assert(is_new == prefix_len && ie_new == prefix_len + item_len);
        } else {
            let oi = i - 1;
            assert(expected[i] == right[i - (local + 1)] && right[i - (local + 1)] == old_items[oi]);
            lemma_chunk_items_index(before, start, old_end, n, old_wide, max_chunk_items, oi);
            let is_old = spec_item_rel_start(before, start, old_wide, oi);
            let ie_old = spec_item_rel_end(before, start, old_wide, n, old_payload, oi);
            if local > 0 && oi > local {
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, local - 1, oi - 1);
            }
            lemma_subrange_eq_in_window(
                after,
                before,
                start + new_dir + prefix_len + item_len,
                start + old_dir + prefix_len,
                old_payload - prefix_len,
                is_old - prefix_len,
                ie_old - is_old,
            );
        }
    };
    assert(new_items =~= expected);
}

/// Wrapper for clean trigger isolation in `lemma_chunk_remove_items`.
pub open spec fn spec_end_eq_removed(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_wide: bool,
    new_wide: bool,
    n: int,
    local: int,
    item_len: int,
) -> bool {
    forall|j: int| 0 <= j < n - 2 ==> #[trigger] spec_inner_end(after, start, new_wide, j) == (
        if j < local { spec_inner_end(before, start, old_wide, j) }
        else { spec_inner_end(before, start, old_wide, j + 1) - item_len }
    )
}

proof fn lemma_end_eq_removed_at(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_wide: bool,
    new_wide: bool,
    n: int,
    local: int,
    item_len: int,
    j: int,
)
    requires
        spec_end_eq_removed(before, after, start, old_wide, new_wide, n, local, item_len),
        0 <= j < n - 2,
    ensures
        spec_inner_end(after, start, new_wide, j) == (
            if j < local { spec_inner_end(before, start, old_wide, j) }
            else { spec_inner_end(before, start, old_wide, j + 1) - item_len }
        ),
{
}

/// Single-chunk validity & item-preservation lemma for removing one item at `local` (`n >= 2`).
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub proof fn lemma_chunk_remove_items(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
    local: int,
    item_s: int,
    item_e: int,
    max_chunk_items: u16,
)
    requires
        2 <= n <= max_chunk_items as int,
        max_chunk_items <= CHUNK_COUNT_MASK,
        0 <= local < n,
        chunk_valid(before, start, old_end, n, max_chunk_items),
        0 <= start < new_end <= after.len(),
        ({
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let old_payload = (old_end - start) - old_dir;
            let item_len = item_e - item_s;
            let new_payload = old_payload - item_len;
            let new_dir = spec_chunk_dir_bytes(n - 1, new_wide);
            &&& le_u16(before, start) == (if old_wide { 32768 + n } else { n })
            &&& item_s == spec_item_rel_start(before, start, old_wide, local)
            &&& item_e == spec_item_rel_end(before, start, old_wide, n, old_payload, local)
            &&& 0 <= item_s <= item_e <= old_payload
            &&& new_wide == (new_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& new_end - start == new_dir + new_payload
            &&& le_u16(after, start) == (if new_wide { 32768 + (n - 1) } else { n - 1 })
            &&& spec_end_eq_removed(before, after, start, old_wide, new_wide, n, local, item_len)
            &&& after.subrange(start + new_dir, start + new_dir + item_s)
                == before.subrange(start + old_dir, start + old_dir + item_s)
            &&& after.subrange(start + new_dir + item_s, new_end)
                == before.subrange(start + old_dir + item_e, old_end)
        }),
    ensures
        chunk_valid(after, start, new_end, n - 1, max_chunk_items),
        ({
            let old_items = spec_chunk_items(before, start, old_end);
            let new_items = spec_chunk_items(after, start, new_end);
            &&& old_items.len() == n
            &&& new_items.len() == n - 1
            &&& new_items == old_items.remove(local)
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(spec_end_eq_removed);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let old_payload = (old_end - start) - old_dir;
    let item_len = item_e - item_s;
    let new_payload = old_payload - item_len;
    let new_dir = spec_chunk_dir_bytes(n - 1, new_wide);
    assert(0 <= start < old_end <= before.len() && old_dir <= old_end - start) by {
        reveal(chunk_valid);
    };

    assert(chunk_valid(after, start, new_end, n - 1, max_chunk_items)) by {
        assert forall|j: int| 0 <= j < n - 2 implies {
            let cur = #[trigger] spec_inner_end(after, start, new_wide, j);
            &&& 0 <= cur <= new_payload
            &&& (j == 0 || spec_inner_end(after, start, new_wide, j - 1) <= cur)
        } by {
            lemma_end_eq_removed_at(before, after, start, old_wide, new_wide, n, local, item_len, j);
            if j > 0 {
                lemma_end_eq_removed_at(before, after, start, old_wide, new_wide, n, local, item_len, j - 1);
            }
            if j < local {
                lemma_valid_chunk_end(before, start, old_end, n, old_wide, max_chunk_items, j);
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, j, local - 1);
            } else {
                lemma_valid_chunk_end(before, start, old_end, n, old_wide, max_chunk_items, j + 1);
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, local, j + 1);
            }
        };
        lemma_build_chunk_valid(after, start, new_end, n - 1, new_wide, max_chunk_items);
    };

    lemma_chunk_items_len(before, start, old_end, n, max_chunk_items);
    lemma_chunk_items_len(after, start, new_end, n - 1, max_chunk_items);
    let old_items = spec_chunk_items(before, start, old_end);
    let new_items = spec_chunk_items(after, start, new_end);
    let expected = old_items.remove(local);
    assert(new_items.len() == expected.len());
    assert forall|i: int| 0 <= i < n - 1 implies #[trigger] new_items[i] == expected[i] by {
        lemma_chunk_items_index(after, start, new_end, n - 1, new_wide, max_chunk_items, i);
        if i > 0 {
            lemma_end_eq_removed_at(before, after, start, old_wide, new_wide, n, local, item_len, i - 1);
        }
        if i + 1 < n - 1 {
            lemma_end_eq_removed_at(before, after, start, old_wide, new_wide, n, local, item_len, i);
        }
        if i < local {
            assert(expected[i] == old_items[i]);
            lemma_chunk_items_index(before, start, old_end, n, old_wide, max_chunk_items, i);
            let is_old = spec_item_rel_start(before, start, old_wide, i);
            let ie_old = spec_item_rel_end(before, start, old_wide, n, old_payload, i);
            if i < local - 1 {
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, i, local - 1);
            }
            lemma_subrange_eq_in_window(
                after, before, start + new_dir, start + old_dir, item_s, is_old, ie_old - is_old,
            );
        } else {
            let oi = i + 1;
            assert(expected[i] == old_items[oi]);
            lemma_chunk_items_index(before, start, old_end, n, old_wide, max_chunk_items, oi);
            let is_old = spec_item_rel_start(before, start, old_wide, oi);
            let ie_old = spec_item_rel_end(before, start, old_wide, n, old_payload, oi);
            if oi > local + 1 {
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, local, oi - 1);
            }
            lemma_subrange_eq_in_window(
                after,
                before,
                start + new_dir + item_s,
                start + old_dir + item_e,
                old_payload - item_e,
                is_old - item_e,
                ie_old - is_old,
            );
        }
    };
    assert(new_items =~= expected);
}

/// Wrapper for clean trigger isolation in `lemma_chunk_replace_items`.
pub open spec fn spec_end_eq_replaced(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_wide: bool,
    new_wide: bool,
    n: int,
    local: int,
    delta: int,
) -> bool {
    forall|j: int| 0 <= j < n - 1 ==> #[trigger] spec_inner_end(after, start, new_wide, j) == (
        if j < local { spec_inner_end(before, start, old_wide, j) }
        else { spec_inner_end(before, start, old_wide, j) + delta }
    )
}

proof fn lemma_end_eq_replaced_at(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_wide: bool,
    new_wide: bool,
    n: int,
    local: int,
    delta: int,
    j: int,
)
    requires
        spec_end_eq_replaced(before, after, start, old_wide, new_wide, n, local, delta),
        0 <= j < n - 1,
    ensures
        spec_inner_end(after, start, new_wide, j) == (
            if j < local { spec_inner_end(before, start, old_wide, j) }
            else { spec_inner_end(before, start, old_wide, j) + delta }
        ),
{
}

/// Single-chunk validity & item-preservation lemma for replacing one item at `local` (`0 <= local < n`).
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub proof fn lemma_chunk_replace_items(
    before: Seq<u8>,
    after: Seq<u8>,
    start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
    local: int,
    item_s: int,
    item_e: int,
    new_item_len: int,
    max_chunk_items: u16,
)
    requires
        1 <= n <= max_chunk_items as int,
        max_chunk_items <= CHUNK_COUNT_MASK,
        0 <= local < n,
        0 <= new_item_len,
        chunk_valid(before, start, old_end, n, max_chunk_items),
        0 <= start < new_end <= after.len(),
        ({
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let old_payload = (old_end - start) - old_dir;
            let old_item_len = item_e - item_s;
            let delta = new_item_len - old_item_len;
            let new_payload = old_payload + delta;
            let new_dir = spec_chunk_dir_bytes(n, new_wide);
            &&& le_u16(before, start) == (if old_wide { 32768 + n } else { n })
            &&& item_s == spec_item_rel_start(before, start, old_wide, local)
            &&& item_e == spec_item_rel_end(before, start, old_wide, n, old_payload, local)
            &&& 0 <= item_s <= item_e <= old_payload
            &&& new_wide == (new_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& new_end - start == new_dir + new_payload
            &&& le_u16(after, start) == (if new_wide { 32768 + n } else { n })
            &&& spec_end_eq_replaced(before, after, start, old_wide, new_wide, n, local, delta)
            &&& after.subrange(start + new_dir, start + new_dir + item_s)
                == before.subrange(start + old_dir, start + old_dir + item_s)
            &&& after.subrange(start + new_dir + item_s + new_item_len, new_end)
                == before.subrange(start + old_dir + item_e, old_end)
        }),
    ensures
        chunk_valid(after, start, new_end, n, max_chunk_items),
        ({
            let new_dir = spec_chunk_dir_bytes(n, new_wide);
            let slot = after.subrange(start + new_dir + item_s, start + new_dir + item_s + new_item_len);
            let old_items = spec_chunk_items(before, start, old_end);
            let new_items = spec_chunk_items(after, start, new_end);
            &&& old_items.len() == n
            &&& new_items.len() == n
            &&& new_items == old_items.update(local, slot)
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(spec_end_eq_replaced);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let old_payload = (old_end - start) - old_dir;
    let old_item_len = item_e - item_s;
    let delta = new_item_len - old_item_len;
    let new_payload = old_payload + delta;
    let new_dir = spec_chunk_dir_bytes(n, new_wide);
    assert(0 <= start < old_end <= before.len() && old_dir <= old_end - start) by {
        reveal(chunk_valid);
    };

    assert(chunk_valid(after, start, new_end, n, max_chunk_items)) by {
        assert forall|j: int| 0 <= j < n - 1 implies {
            let cur = #[trigger] spec_inner_end(after, start, new_wide, j);
            &&& 0 <= cur <= new_payload
            &&& (j == 0 || spec_inner_end(after, start, new_wide, j - 1) <= cur)
        } by {
            lemma_end_eq_replaced_at(before, after, start, old_wide, new_wide, n, local, delta, j);
            if j > 0 {
                lemma_end_eq_replaced_at(before, after, start, old_wide, new_wide, n, local, delta, j - 1);
            }
            lemma_valid_chunk_end(before, start, old_end, n, old_wide, max_chunk_items, j);
            if j < local {
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, j, local - 1);
            } else {
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, local, j);
            }
        };
        lemma_build_chunk_valid(after, start, new_end, n, new_wide, max_chunk_items);
    };

    lemma_chunk_items_len(before, start, old_end, n, max_chunk_items);
    lemma_chunk_items_len(after, start, new_end, n, max_chunk_items);
    let old_items = spec_chunk_items(before, start, old_end);
    let new_items = spec_chunk_items(after, start, new_end);
    let slot = after.subrange(start + new_dir + item_s, start + new_dir + item_s + new_item_len);
    let expected = old_items.update(local, slot);
    assert(new_items.len() == expected.len());
    assert forall|i: int| 0 <= i < n implies #[trigger] new_items[i] == expected[i] by {
        lemma_chunk_items_index(after, start, new_end, n, new_wide, max_chunk_items, i);
        if i > 0 {
            lemma_end_eq_replaced_at(before, after, start, old_wide, new_wide, n, local, delta, i - 1);
        }
        if i + 1 < n {
            lemma_end_eq_replaced_at(before, after, start, old_wide, new_wide, n, local, delta, i);
        }
        if i < local {
            assert(expected[i] == old_items[i]);
            lemma_chunk_items_index(before, start, old_end, n, old_wide, max_chunk_items, i);
            let is_old = spec_item_rel_start(before, start, old_wide, i);
            let ie_old = spec_item_rel_end(before, start, old_wide, n, old_payload, i);
            if i < local - 1 {
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, i, local - 1);
            }
            lemma_subrange_eq_in_window(
                after, before, start + new_dir, start + old_dir, item_s, is_old, ie_old - is_old,
            );
        } else if i == local {
            assert(expected[i] == slot);
        } else {
            assert(expected[i] == old_items[i]);
            lemma_chunk_items_index(before, start, old_end, n, old_wide, max_chunk_items, i);
            let is_old = spec_item_rel_start(before, start, old_wide, i);
            let ie_old = spec_item_rel_end(before, start, old_wide, n, old_payload, i);
            if i > local + 1 {
                lemma_valid_chunk_end_mono(before, start, old_end, n, old_wide, max_chunk_items, local, i - 1);
            }
            lemma_subrange_eq_in_window(
                after,
                before,
                start + new_dir + item_s + new_item_len,
                start + old_dir + item_e,
                old_payload - item_e,
                is_old - item_e,
                ie_old - is_old,
            );
        }
    };
    assert(new_items =~= expected);
}

/// Outer-list concatenation framing: replacing only chunk `target_c` preserves every other chunk's items.
#[verifier::spinoff_prover]
pub proof fn lemma_chunks_concat_replace_one(
    before: Seq<u8>,
    after: Seq<u8>,
    chunk_count: int,
    chunks_base: int,
    old_total: int,
    new_total: int,
    target_c: int,
    c: int,
)
    requires
        0 <= c <= chunk_count,
        0 <= target_c < chunk_count,
        forall|k: int| c <= k < chunk_count && k != target_c ==> {
            let rs1 = #[trigger] spec_chunk_rel_start(before, k);
            let re1 = spec_chunk_rel_end(before, old_total, chunk_count, k);
            let rs2 = spec_chunk_rel_start(after, k);
            let re2 = spec_chunk_rel_end(after, new_total, chunk_count, k);
            spec_chunk_items(after, chunks_base + rs2, chunks_base + re2)
                == spec_chunk_items(before, chunks_base + rs1, chunks_base + re1)
        },
    ensures
        c > target_c ==>
            spec_chunks_concat(after, chunk_count, chunks_base, new_total, c)
                == spec_chunks_concat(before, chunk_count, chunks_base, old_total, c),
        c <= target_c ==> {
            let rs1 = spec_chunk_rel_start(before, target_c);
            let re1 = spec_chunk_rel_end(before, old_total, chunk_count, target_c);
            let rs2 = spec_chunk_rel_start(after, target_c);
            let re2 = spec_chunk_rel_end(after, new_total, chunk_count, target_c);
            let old_c = spec_chunk_items(before, chunks_base + rs1, chunks_base + re1);
            let new_c = spec_chunk_items(after, chunks_base + rs2, chunks_base + re2);
            let tail_old = spec_chunks_concat(before, chunk_count, chunks_base, old_total, target_c + 1);
            let pre_len = spec_chunks_concat(before, chunk_count, chunks_base, old_total, c).len()
                - old_c.len() - tail_old.len();
            &&& pre_len >= 0
            &&& spec_chunks_concat(before, chunk_count, chunks_base, old_total, c)
                == spec_chunks_concat(before, chunk_count, chunks_base, old_total, c).take(pre_len)
                    + old_c + tail_old
            &&& spec_chunks_concat(after, chunk_count, chunks_base, new_total, c)
                == spec_chunks_concat(before, chunk_count, chunks_base, old_total, c).take(pre_len)
                    + new_c + tail_old
        },
    decreases chunk_count - c,
{
    if c < chunk_count {
        lemma_chunks_concat_replace_one(
            before, after, chunk_count, chunks_base, old_total, new_total, target_c, c + 1,
        );
        if c < target_c {
            let rs1 = spec_chunk_rel_start(before, c);
            let re1 = spec_chunk_rel_end(before, old_total, chunk_count, c);
            let rs2 = spec_chunk_rel_start(after, c);
            let re2 = spec_chunk_rel_end(after, new_total, chunk_count, c);
            let head = spec_chunk_items(before, chunks_base + rs1, chunks_base + re1);
            assert(spec_chunk_items(after, chunks_base + rs2, chunks_base + re2) == head);
            let b_next = spec_chunks_concat(before, chunk_count, chunks_base, old_total, c + 1);
            let a_next = spec_chunks_concat(after, chunk_count, chunks_base, new_total, c + 1);
            let b_cur = spec_chunks_concat(before, chunk_count, chunks_base, old_total, c);
            let a_cur = spec_chunks_concat(after, chunk_count, chunks_base, new_total, c);
            let rs_t1 = spec_chunk_rel_start(before, target_c);
            let re_t1 = spec_chunk_rel_end(before, old_total, chunk_count, target_c);
            let rs_t2 = spec_chunk_rel_start(after, target_c);
            let re_t2 = spec_chunk_rel_end(after, new_total, chunk_count, target_c);
            let old_c = spec_chunk_items(before, chunks_base + rs_t1, chunks_base + re_t1);
            let new_c = spec_chunk_items(after, chunks_base + rs_t2, chunks_base + re_t2);
            let tail_old = spec_chunks_concat(before, chunk_count, chunks_base, old_total, target_c + 1);
            let sub_pre = b_next.len() - old_c.len() - tail_old.len();
            assert(b_cur.take(head.len() + sub_pre) =~= head + b_next.take(sub_pre));
            assert(b_cur =~= (head + b_next.take(sub_pre)) + old_c + tail_old);
            assert(a_cur =~= (head + b_next.take(sub_pre)) + new_c + tail_old);
        } else if c == target_c {
            let b_cur = spec_chunks_concat(before, chunk_count, chunks_base, old_total, c);
            let a_cur = spec_chunks_concat(after, chunk_count, chunks_base, new_total, c);
            assert(b_cur.take(0) =~= Seq::empty());
            assert(b_cur =~= Seq::empty() + b_cur);
            assert(a_cur =~= Seq::empty() + a_cur);
        }
    }
}

/// For any valid non-empty chunked list, `spec_chunks_concat(..., c).len()` equals `count - prev_cum(c)`.
#[verifier::spinoff_prover]
pub proof fn lemma_chunks_concat_len(
    bytes: Seq<u8>,
    max_chunk_items: u16,
    c: int,
)
    requires
        chunked_list_valid(bytes, max_chunk_items),
        le_word(bytes, 0) > 0,
        0 <= c <= le_word(bytes, 4),
    ensures
        ({
            let count = le_word(bytes, 0);
            let chunk_count = le_word(bytes, 4);
            let chunks_base = 8 + (chunk_count - 1) * 8;
            let total_chunks_len = bytes.len() - chunks_base;
            let prev = if c == chunk_count { count } else { spec_chunk_prev_cum(bytes, c) };
            spec_chunks_concat(bytes, chunk_count, chunks_base, total_chunks_len, c).len()
                == count - prev
        }),
    decreases le_word(bytes, 4) - c,
{
    hide(le_word);
    hide(le_u16);
    let count = le_word(bytes, 0);
    let chunk_count = le_word(bytes, 4);
    let chunks_base = 8 + (chunk_count - 1) * 8;
    let total_chunks_len = bytes.len() - chunks_base;
    if c < chunk_count {
        assert(chunk_entry_valid(bytes, count, chunk_count, chunks_base, total_chunks_len, max_chunk_items, c));
        let rs = spec_chunk_rel_start(bytes, c);
        let re = spec_chunk_rel_end(bytes, total_chunks_len, chunk_count, c);
        let prev_cum = spec_chunk_prev_cum(bytes, c);
        let cum = spec_chunk_cum(bytes, count, chunk_count, c);
        lemma_chunk_items_len(bytes, chunks_base + rs, chunks_base + re, cum - prev_cum, max_chunk_items);
        lemma_chunks_concat_len(bytes, max_chunk_items, c + 1);
    }
}

/// For any valid chunked list (empty or non-empty), `spec_chunked_list_items(bytes).len() == count`.
#[verifier::spinoff_prover]
pub proof fn lemma_chunked_list_items_len(bytes: Seq<u8>, max_chunk_items: u16)
    requires
        chunked_list_valid(bytes, max_chunk_items),
    ensures
        spec_chunked_list_items(bytes).len() == le_word(bytes, 0),
{
    hide(le_word);
    hide(le_u16);
    reveal(spec_chunked_list_items);
    assert(le_word(bytes, 0) >= 0) by {
        reveal(le_word);
    };
    if le_word(bytes, 0) > 0 {
        lemma_chunks_concat_len(bytes, max_chunk_items, 0);
    }
}

/// Monotonicity of outer `rel_end` and `cum` offsets inside a valid non-empty chunked list.
proof fn lemma_outer_rel_end_mono(
    bytes: Seq<u8>,
    max_chunk_items: u16,
    a: int,
    b: int,
)
    requires
        chunked_list_valid(bytes, max_chunk_items),
        le_word(bytes, 0) > 0,
        0 <= a <= b < le_word(bytes, 4),
    ensures
        ({
            let count = le_word(bytes, 0);
            let chunk_count = le_word(bytes, 4);
            let chunks_base = 8 + (chunk_count - 1) * 8;
            let total = bytes.len() - chunks_base;
            &&& spec_chunk_rel_start(bytes, a) < spec_chunk_rel_end(bytes, total, chunk_count, a)
            &&& spec_chunk_rel_end(bytes, total, chunk_count, a) <= spec_chunk_rel_end(bytes, total, chunk_count, b)
            &&& (a < b ==> spec_chunk_rel_end(bytes, total, chunk_count, a) <= spec_chunk_rel_start(bytes, b))
            &&& spec_chunk_prev_cum(bytes, a) < spec_chunk_cum(bytes, count, chunk_count, a)
            &&& (a < b ==> spec_chunk_cum(bytes, count, chunk_count, a) <= spec_chunk_prev_cum(bytes, b))
        }),
    decreases b - a,
{
    hide(le_word);
    hide(le_u16);
    let count = le_word(bytes, 0);
    let chunk_count = le_word(bytes, 4);
    let chunks_base = 8 + (chunk_count - 1) * 8;
    let total = bytes.len() - chunks_base;
    assert(chunk_entry_valid(bytes, count, chunk_count, chunks_base, total, max_chunk_items, a));
    if a < b {
        assert(chunk_entry_valid(bytes, count, chunk_count, chunks_base, total, max_chunk_items, b));
        if a + 1 < b {
            assert(chunk_entry_valid(bytes, count, chunk_count, chunks_base, total, max_chunk_items, b - 1));
            lemma_outer_rel_end_mono(bytes, max_chunk_items, a, b - 1);
        }
    }
}

/// Layer-2 outer-list framing theorem for replacing a single chunk `target_c` (same `chunk_count`).
///
/// Proves exact `spec_chunked_list_items` preservation unconditionally and `chunked_list_valid`
/// whenever the replacement chunk itself satisfies `chunk_valid`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub proof fn lemma_chunked_list_replace_chunk(
    before: Seq<u8>,
    after: Seq<u8>,
    max_chunk_items: u16,
    target_c: int,
    count_delta: int,
    len_delta: int,
)
    requires
        chunked_list_valid(before, max_chunk_items),
        le_word(before, 0) > 0,
        ({
            let old_count = le_word(before, 0);
            let chunk_count = le_word(before, 4);
            let chunks_base = 8 + (chunk_count - 1) * 8;
            let old_total = before.len() - chunks_base;
            let new_count = old_count + count_delta;
            let new_total = old_total + len_delta;
            let rs_t = spec_chunk_rel_start(before, target_c);
            let re_t1 = spec_chunk_rel_end(before, old_total, chunk_count, target_c);
            let re_t2 = re_t1 + len_delta;
            &&& 0 <= target_c < chunk_count
            &&& 1 <= new_count <= u32::MAX
            &&& after.len() == before.len() + len_delta
            &&& chunks_base <= after.len() <= u32::MAX
            &&& 0 <= rs_t
            &&& re_t2 > rs_t
            &&& re_t2 <= new_total
            &&& le_word(after, 0) == new_count
            &&& le_word(after, 4) == chunk_count
            &&& forall|k: int| 0 <= k < target_c ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(before, k)
            &&& forall|k: int| 0 <= k < target_c ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(before, k)
            &&& forall|k: int| target_c <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(before, k) + count_delta
            &&& forall|k: int| target_c <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(before, k) + len_delta
            &&& after.subrange(chunks_base, chunks_base + rs_t)
                == before.subrange(chunks_base, chunks_base + rs_t)
            &&& after.subrange(chunks_base + re_t2, after.len() as int)
                == before.subrange(chunks_base + re_t1, before.len() as int)
        }),
    ensures
        ({
            let old_count = le_word(before, 0);
            let chunk_count = le_word(before, 4);
            let chunks_base = 8 + (chunk_count - 1) * 8;
            let old_total = before.len() - chunks_base;
            let new_total = old_total + len_delta;
            let rs_t = spec_chunk_rel_start(before, target_c);
            let re_t1 = spec_chunk_rel_end(before, old_total, chunk_count, target_c);
            let re_t2 = re_t1 + len_delta;
            let prev_cum = spec_chunk_prev_cum(before, target_c);
            let old_cum = spec_chunk_cum(before, old_count, chunk_count, target_c);
            let new_target_n = (old_cum - prev_cum) + count_delta;
            let old_all = spec_chunked_list_items(before);
            let new_all = spec_chunked_list_items(after);
            let old_c = spec_chunk_items(before, chunks_base + rs_t, chunks_base + re_t1);
            let new_c = spec_chunk_items(after, chunks_base + rs_t, chunks_base + re_t2);
            let tail = spec_chunks_concat(before, chunk_count, chunks_base, old_total, target_c + 1);
            &&& old_all.len() == old_count
            &&& prev_cum + old_c.len() + tail.len() == old_all.len()
            &&& old_all == old_all.take(prev_cum) + old_c + tail
            &&& new_all == old_all.take(prev_cum) + new_c + tail
            &&& (chunk_valid(after, chunks_base + rs_t, chunks_base + re_t2, new_target_n, max_chunk_items)
                && new_target_n >= 1
                ==> chunked_list_valid(after, max_chunk_items))
            &&& (chunk_valid_relaxed(after, chunks_base + rs_t, chunks_base + re_t2, new_target_n, max_chunk_items)
                && new_target_n >= 1
                ==> chunked_list_valid_relaxed_at(after, max_chunk_items, target_c))
        }),
{
    hide(le_word);
    hide(le_u16);
    reveal(spec_chunked_list_items);
    let old_count = le_word(before, 0);
    let chunk_count = le_word(before, 4);
    let chunks_base = 8 + (chunk_count - 1) * 8;
    let old_total = before.len() - chunks_base;
    let new_count = old_count + count_delta;
    let new_total = old_total + len_delta;
    let rs_t = spec_chunk_rel_start(before, target_c);
    let re_t1 = spec_chunk_rel_end(before, old_total, chunk_count, target_c);
    let re_t2 = re_t1 + len_delta;
    let prev_cum = spec_chunk_prev_cum(before, target_c);
    let old_cum = spec_chunk_cum(before, old_count, chunk_count, target_c);
    let new_target_n = (old_cum - prev_cum) + count_delta;
    assert(chunk_entry_valid(before, old_count, chunk_count, chunks_base, old_total, max_chunk_items, target_c));
    if target_c > 0 {
        lemma_outer_rel_end_mono(before, max_chunk_items, 0, target_c);
    }

    assert forall|k: int| 0 <= k < chunk_count && k != target_c implies {
        let rs1 = #[trigger] spec_chunk_rel_start(before, k);
        let re1 = spec_chunk_rel_end(before, old_total, chunk_count, k);
        let rs2 = spec_chunk_rel_start(after, k);
        let re2 = spec_chunk_rel_end(after, new_total, chunk_count, k);
        &&& spec_chunk_items(after, chunks_base + rs2, chunks_base + re2)
            == spec_chunk_items(before, chunks_base + rs1, chunks_base + re1)
        &&& chunk_valid(
            after,
            chunks_base + rs2,
            chunks_base + re2,
            spec_chunk_cum(after, new_count, chunk_count, k) - spec_chunk_prev_cum(after, k),
            max_chunk_items,
        )
    } by {
        assert(chunk_entry_valid(before, old_count, chunk_count, chunks_base, old_total, max_chunk_items, k));
        let rs1 = spec_chunk_rel_start(before, k);
        let re1 = spec_chunk_rel_end(before, old_total, chunk_count, k);
        let rs2 = spec_chunk_rel_start(after, k);
        let re2 = spec_chunk_rel_end(after, new_total, chunk_count, k);
        let n_k = spec_chunk_cum(before, old_count, chunk_count, k) - spec_chunk_prev_cum(before, k);
        if k < target_c {
            if k > 0 {
                lemma_outer_rel_end_mono(before, max_chunk_items, 0, k);
            }
            lemma_outer_rel_end_mono(before, max_chunk_items, k, target_c);
            assert(rs2 == rs1 && re2 == re1);
            assert(spec_chunk_cum(after, new_count, chunk_count, k) - spec_chunk_prev_cum(after, k) == n_k);
            lemma_subrange_eq_in_window(after, before, chunks_base, chunks_base, rs_t, rs1, re1 - rs1);
            lemma_chunk_frame(
                before, after, chunks_base + rs1, chunks_base + re1, chunks_base + rs2, chunks_base + re2, n_k, max_chunk_items,
            );
        } else {
            lemma_outer_rel_end_mono(before, max_chunk_items, target_c, k);
            assert(rs2 == rs1 + len_delta && re2 == re1 + len_delta);
            assert(spec_chunk_cum(after, new_count, chunk_count, k) - spec_chunk_prev_cum(after, k) == n_k);
            lemma_subrange_eq_in_window(
                after, before, chunks_base + re_t2, chunks_base + re_t1, old_total - re_t1, rs1 - re_t1, re1 - rs1,
            );
            lemma_chunk_frame(
                before, after, chunks_base + rs1, chunks_base + re1, chunks_base + rs2, chunks_base + re2, n_k, max_chunk_items,
            );
        }
    };

    lemma_chunks_concat_replace_one(
        before, after, chunk_count, chunks_base, old_total, new_total, target_c, 0,
    );
    lemma_chunks_concat_len(before, max_chunk_items, 0);
    lemma_chunks_concat_len(before, max_chunk_items, target_c);
    lemma_chunks_concat_len(before, max_chunk_items, target_c + 1);
    assert(chunk_entry_valid(before, old_count, chunk_count, chunks_base, old_total, max_chunk_items, target_c));
    lemma_chunk_items_len(before, chunks_base + rs_t, chunks_base + re_t1, old_cum - prev_cum, max_chunk_items);

    if chunk_valid_relaxed(after, chunks_base + rs_t, chunks_base + re_t2, new_target_n, max_chunk_items)
        && new_target_n >= 1
    {
        assert forall|c: int| 0 <= c < chunk_count implies #[trigger] chunk_entry_valid_relaxed(
            after, new_count, chunk_count, chunks_base, new_total, max_chunk_items, target_c, c,
        ) by {
            assert(chunk_entry_valid(before, old_count, chunk_count, chunks_base, old_total, max_chunk_items, c));
            if c < target_c {
                lemma_outer_rel_end_mono(before, max_chunk_items, c, target_c);
                assert(spec_chunk_cum(before, old_count, chunk_count, c) <= prev_cum) by {
                    if c + 1 < target_c {
                        assert(chunk_entry_valid(before, old_count, chunk_count, chunks_base, old_total, max_chunk_items, c + 1));
                    }
                };
            } else if c > target_c {
                lemma_outer_rel_end_mono(before, max_chunk_items, target_c, c);
            }
        };
    }
    if chunk_valid(after, chunks_base + rs_t, chunks_base + re_t2, new_target_n, max_chunk_items)
        && new_target_n >= 1
    {
        assert forall|c: int| 0 <= c < chunk_count implies #[trigger] chunk_entry_valid(
            after, new_count, chunk_count, chunks_base, new_total, max_chunk_items, c,
        ) by {
            assert(chunk_entry_valid(before, old_count, chunk_count, chunks_base, old_total, max_chunk_items, c));
            if c < target_c {
                lemma_outer_rel_end_mono(before, max_chunk_items, c, target_c);
                assert(spec_chunk_cum(before, old_count, chunk_count, c) <= prev_cum) by {
                    // Follows from strict monotonicity of cum across [c..target_c].
                    if c + 1 < target_c {
                        assert(chunk_entry_valid(before, old_count, chunk_count, chunks_base, old_total, max_chunk_items, c + 1));
                    }
                };
            } else if c > target_c {
                lemma_outer_rel_end_mono(before, max_chunk_items, target_c, c);
            }
        };
    }
}

/// Bridges full-buffer byte facts from `widen_chunk_in_place` / `narrow_chunk_in_place`
/// onto active subranges and invokes `lemma_chunk_reencode_items` + `lemma_chunked_list_replace_chunk`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_reencode_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    max_chunk_items: u16,
    chunk_idx: int,
    chunks_base: int,
    abs_start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
)
    requires
        8 <= old_len <= orig.len(),
        8 <= new_len <= after.len(),
        chunked_list_valid(orig.subrange(0, old_len), max_chunk_items),
        le_word(orig, 0) > 0,
        ({
            let chunk_count = le_word(orig, 4);
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let new_dir = spec_chunk_dir_bytes(n, new_wide);
            let dir_delta = new_dir - old_dir;
            let payload_len = (old_end - abs_start) - old_dir;
            &&& 0 <= chunk_idx < chunk_count
            &&& chunks_base == 8 + (chunk_count - 1) * 8
            &&& 8 <= chunks_base <= abs_start < old_end <= old_len
            &&& abs_start == chunks_base + spec_chunk_rel_start(orig, chunk_idx)
            &&& old_end == chunks_base + spec_chunk_rel_end(orig, old_len - chunks_base, chunk_count, chunk_idx)
            &&& new_len == old_len + dir_delta
            &&& new_end == old_end + dir_delta
            &&& chunks_base <= new_len <= u32::MAX
            &&& abs_start < new_end <= new_len
            &&& 1 <= n <= max_chunk_items as int
            &&& old_dir <= old_end - abs_start
            &&& le_u16(orig, abs_start) == (if old_wide { 32768 + n } else { n })
            &&& le_u16(after, abs_start) == (if new_wide { 32768 + n } else { n })
            &&& le_word(after, 0) == le_word(orig, 0)
            &&& le_word(after, 4) == chunk_count
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k) + dir_delta
            &&& inner_ends_monotonic(orig, abs_start, n, old_wide, payload_len)
            &&& forall|i: int| 0 <= i < n - 1 ==>
                #[trigger] spec_inner_end(after, abs_start, new_wide, i)
                    == spec_inner_end(orig, abs_start, old_wide, i)
            &&& after.subrange(chunks_base, abs_start) == orig.subrange(chunks_base, abs_start)
            &&& after.subrange(abs_start + new_dir, new_len) == orig.subrange(abs_start + old_dir, old_len)
        }),
    ensures
        spec_chunked_list_items(after.subrange(0, new_len))
            == spec_chunked_list_items(orig.subrange(0, old_len)),
        (new_wide || ((new_end - abs_start) - spec_chunk_dir_bytes(n, new_wide)) <= NARROW_PAYLOAD_LIMIT as int)
            ==> chunked_list_valid_relaxed_at(after.subrange(0, new_len), max_chunk_items, chunk_idx),
        (new_wide == (((new_end - abs_start) - spec_chunk_dir_bytes(n, new_wide)) > NARROW_PAYLOAD_LIMIT as int))
            ==> chunked_list_valid(after.subrange(0, new_len), max_chunk_items),
{
    hide(le_word);
    hide(le_u16);
    hide(inner_ends_monotonic);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let chunk_count = le_word(orig, 4);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let new_dir = spec_chunk_dir_bytes(n, new_wide);
    let dir_delta = new_dir - old_dir;
    let payload_len = (old_end - abs_start) - old_dir;
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(orig, 0, old_len, abs_start);
    u16_subrange(after, 0, new_len, abs_start);

    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k) + dir_delta
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k) + dir_delta);
    };

    assert(spec_chunk_items(a, abs_start, new_end) == spec_chunk_items(b, abs_start, old_end)
        && ((new_wide || ((new_end - abs_start) - new_dir) <= NARROW_PAYLOAD_LIMIT as int)
            ==> chunk_valid_relaxed(a, abs_start, new_end, n, max_chunk_items))
        && (new_wide == (((new_end - abs_start) - new_dir) > NARROW_PAYLOAD_LIMIT as int)
            ==> chunk_valid(a, abs_start, new_end, n, max_chunk_items))) by {
        reveal(inner_ends_monotonic);
        assert forall|i: int| 0 <= i < n - 1 implies {
            let cur = #[trigger] spec_inner_end(b, abs_start, old_wide, i);
            &&& 0 <= cur <= payload_len
            &&& (i == 0 || spec_inner_end(b, abs_start, old_wide, i - 1) <= cur)
            &&& spec_inner_end(a, abs_start, new_wide, i) == cur
        } by {
            if old_wide {
                word_subrange(orig, 0, old_len, abs_start + 2 + i * 4);
                if i > 0 { word_subrange(orig, 0, old_len, abs_start + 2 + (i - 1) * 4); }
            } else {
                u16_subrange(orig, 0, old_len, abs_start + 2 + i * 2);
                if i > 0 { u16_subrange(orig, 0, old_len, abs_start + 2 + (i - 1) * 2); }
            }
            if new_wide {
                word_subrange(after, 0, new_len, abs_start + 2 + i * 4);
            } else {
                u16_subrange(after, 0, new_len, abs_start + 2 + i * 2);
            }
            assert(spec_inner_end(orig, abs_start, old_wide, i) == spec_inner_end(b, abs_start, old_wide, i));
            assert(spec_inner_end(after, abs_start, new_wide, i) == spec_inner_end(a, abs_start, new_wide, i));
        };
        assert(a.subrange(abs_start + new_dir, new_end) == b.subrange(abs_start + old_dir, old_end)) by {
            lemma_subrange_eq_in_window(
                after, orig, abs_start + new_dir, abs_start + old_dir, old_len - (abs_start + old_dir), 0, payload_len,
            );
            assert(a.subrange(abs_start + new_dir, new_end) =~= after.subrange(abs_start + new_dir, new_end));
            assert(b.subrange(abs_start + old_dir, old_end) =~= orig.subrange(abs_start + old_dir, old_end));
        };
        lemma_chunk_reencode_items(b, a, abs_start, old_end, new_end, n, old_wide, new_wide, max_chunk_items);
    };

    assert(a.subrange(chunks_base, abs_start) == b.subrange(chunks_base, abs_start)) by {
        assert(a.subrange(chunks_base, abs_start) =~= after.subrange(chunks_base, abs_start));
        assert(b.subrange(chunks_base, abs_start) =~= orig.subrange(chunks_base, abs_start));
    };
    assert(a.subrange(new_end, new_len) == b.subrange(old_end, old_len)) by {
        lemma_subrange_eq_in_window(
            after, orig, abs_start + new_dir, abs_start + old_dir, old_len - (abs_start + old_dir),
            payload_len, old_len - old_end,
        );
        assert(a.subrange(new_end, new_len) =~= after.subrange(new_end, new_len));
        assert(b.subrange(old_end, old_len) =~= orig.subrange(old_end, old_len));
    };
    assert(le_word(b, 0) <= u32::MAX) by { reveal(le_word); };
    assert(chunk_entry_valid(b, le_word(b, 0), chunk_count, chunks_base, old_len - chunks_base, max_chunk_items, chunk_idx));
    if chunk_idx > 0 {
        word_subrange(orig, 0, old_len, 8 + (chunk_idx - 1) * 8 + 4);
        assert(spec_outer_end(b, chunk_idx - 1) == spec_outer_end(orig, chunk_idx - 1));
    }
    if chunk_idx < chunk_count - 1 {
        word_subrange(orig, 0, old_len, 8 + chunk_idx * 8 + 4);
        assert(spec_outer_end(b, chunk_idx) == spec_outer_end(orig, chunk_idx));
    }
    lemma_chunked_list_replace_chunk(b, a, max_chunk_items, chunk_idx, 0, dir_delta);
}

/// Bridges full-buffer byte facts from `narrow_chunk_in_place` on a transiently over-wide chunk
/// to full `chunked_list_valid` restoration and `spec_chunked_list_items` preservation.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_narrow_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    max_chunk_items: u16,
    chunk_idx: int,
    chunks_base: int,
    abs_start: int,
    old_end: int,
    new_end: int,
    n: int,
)
    requires
        8 <= old_len <= orig.len(),
        8 <= new_len <= after.len(),
        chunked_list_valid_relaxed_at(orig.subrange(0, old_len), max_chunk_items, chunk_idx),
        le_word(orig, 0) > 0,
        ({
            let chunk_count = le_word(orig, 4);
            let old_dir = spec_chunk_dir_bytes(n, true);
            let new_dir = spec_chunk_dir_bytes(n, false);
            let dir_delta = new_dir - old_dir;
            let payload_len = (old_end - abs_start) - old_dir;
            &&& 0 <= chunk_idx < chunk_count
            &&& chunks_base == 8 + (chunk_count - 1) * 8
            &&& 8 <= chunks_base <= abs_start < old_end <= old_len
            &&& abs_start == chunks_base + spec_chunk_rel_start(orig, chunk_idx)
            &&& old_end == chunks_base + spec_chunk_rel_end(orig, old_len - chunks_base, chunk_count, chunk_idx)
            &&& new_len == old_len + dir_delta
            &&& new_end == old_end + dir_delta
            &&& chunks_base <= new_len <= u32::MAX
            &&& abs_start < new_end <= new_len
            &&& 1 <= n <= max_chunk_items as int
            &&& old_dir <= old_end - abs_start
            &&& payload_len <= NARROW_PAYLOAD_LIMIT as int
            &&& le_u16(orig, abs_start) == 32768 + n
            &&& le_u16(after, abs_start) == n
            &&& le_word(after, 0) == le_word(orig, 0)
            &&& le_word(after, 4) == chunk_count
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k) + dir_delta
            &&& inner_ends_monotonic(orig, abs_start, n, true, payload_len)
            &&& forall|i: int| 0 <= i < n - 1 ==>
                #[trigger] spec_inner_end(after, abs_start, false, i)
                    == spec_inner_end(orig, abs_start, true, i)
            &&& after.subrange(chunks_base, abs_start) == orig.subrange(chunks_base, abs_start)
            &&& after.subrange(abs_start + new_dir, new_len) == orig.subrange(abs_start + old_dir, old_len)
        }),
    ensures
        chunked_list_valid(after.subrange(0, new_len), max_chunk_items),
        spec_chunked_list_items(after.subrange(0, new_len))
            == spec_chunked_list_items(orig.subrange(0, old_len)),
{
    hide(le_word);
    hide(le_u16);
    hide(inner_ends_monotonic);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let count = le_word(orig, 0);
    let chunk_count = le_word(orig, 4);
    let old_dir = spec_chunk_dir_bytes(n, true);
    let new_dir = spec_chunk_dir_bytes(n, false);
    let dir_delta = new_dir - old_dir;
    let payload_len = (old_end - abs_start) - old_dir;
    let old_total = old_len - chunks_base;
    let new_total = new_len - chunks_base;
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(orig, 0, old_len, abs_start);
    u16_subrange(after, 0, new_len, abs_start);

    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k) + dir_delta
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k) + dir_delta);
    };

    assert(spec_chunk_items(a, abs_start, new_end) == spec_chunk_items(b, abs_start, old_end)
        && chunk_valid(a, abs_start, new_end, n, max_chunk_items)) by {
        reveal(inner_ends_monotonic);
        assert forall|i: int| 0 <= i < n - 1 implies {
            let cur = #[trigger] spec_inner_end(b, abs_start, true, i);
            &&& 0 <= cur <= payload_len
            &&& (i == 0 || spec_inner_end(b, abs_start, true, i - 1) <= cur)
            &&& spec_inner_end(a, abs_start, false, i) == cur
        } by {
            word_subrange(orig, 0, old_len, abs_start + 2 + i * 4);
            if i > 0 { word_subrange(orig, 0, old_len, abs_start + 2 + (i - 1) * 4); }
            u16_subrange(after, 0, new_len, abs_start + 2 + i * 2);
            assert(spec_inner_end(orig, abs_start, true, i) == spec_inner_end(b, abs_start, true, i));
            assert(spec_inner_end(after, abs_start, false, i) == spec_inner_end(a, abs_start, false, i));
        };
        assert(a.subrange(abs_start + new_dir, new_end) == b.subrange(abs_start + old_dir, old_end)) by {
            lemma_subrange_eq_in_window(
                after, orig, abs_start + new_dir, abs_start + old_dir, old_len - (abs_start + old_dir), 0, payload_len,
            );
            assert(a.subrange(abs_start + new_dir, new_end) =~= after.subrange(abs_start + new_dir, new_end));
            assert(b.subrange(abs_start + old_dir, old_end) =~= orig.subrange(abs_start + old_dir, old_end));
        };
        lemma_chunk_reencode_items(b, a, abs_start, old_end, new_end, n, true, false, max_chunk_items);
    };

    // Every other chunk k != chunk_idx is unchanged & valid; chunk_idx is now canonically valid.
    let rs_t = abs_start - chunks_base;
    let re_t1 = old_end - chunks_base;
    let re_t2 = new_end - chunks_base;
    if chunk_idx > 0 {
        word_subrange(orig, 0, old_len, 8 + (chunk_idx - 1) * 8 + 4);
        assert(spec_outer_end(b, chunk_idx - 1) == spec_outer_end(orig, chunk_idx - 1));
    }
    if chunk_idx < chunk_count - 1 {
        word_subrange(orig, 0, old_len, 8 + chunk_idx * 8 + 4);
        assert(spec_outer_end(b, chunk_idx) == spec_outer_end(orig, chunk_idx));
    }
    assert(a.subrange(chunks_base, abs_start) == b.subrange(chunks_base, abs_start)) by {
        assert(a.subrange(chunks_base, abs_start) =~= after.subrange(chunks_base, abs_start));
        assert(b.subrange(chunks_base, abs_start) =~= orig.subrange(chunks_base, abs_start));
    };
    assert(a.subrange(new_end, new_len) == b.subrange(old_end, old_len)) by {
        lemma_subrange_eq_in_window(
            after, orig, abs_start + new_dir, abs_start + old_dir, old_len - (abs_start + old_dir),
            payload_len, old_len - old_end,
        );
        assert(a.subrange(new_end, new_len) =~= after.subrange(new_end, new_len));
        assert(b.subrange(old_end, old_len) =~= orig.subrange(old_end, old_len));
    };

    // Reverse trick: a is valid! Show every chunk k != chunk_idx in a is valid from b (rel_end monotone in a!),
    // or directly verify every chunk_entry_valid(a, ...) by induction on rel_end of b!
    assert forall|k: int| 0 <= k < chunk_count && k != chunk_idx implies {
        let rs1 = #[trigger] spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, chunk_count, k);
        let rs2 = spec_chunk_rel_start(a, k);
        let re2 = spec_chunk_rel_end(a, new_total, chunk_count, k);
        &&& chunk_entry_valid(a, count, chunk_count, chunks_base, new_total, max_chunk_items, k)
        &&& spec_chunk_items(a, chunks_base + rs2, chunks_base + re2)
            == spec_chunk_items(b, chunks_base + rs1, chunks_base + re1)
    } by {
        assert(chunk_entry_valid_relaxed(b, count, chunk_count, chunks_base, old_total, max_chunk_items, chunk_idx, k));
        let rs1 = spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, chunk_count, k);
        let rs2 = spec_chunk_rel_start(a, k);
        let re2 = spec_chunk_rel_end(a, new_total, chunk_count, k);
        let n_k = spec_chunk_cum(b, count, chunk_count, k) - spec_chunk_prev_cum(b, k);
        if k < chunk_idx {
            // Bounded within [0 .. rs_t]
            lemma_outer_rel_end_mono_relaxed(b, max_chunk_items, chunk_idx, 0, k);
            lemma_outer_rel_end_mono_relaxed(b, max_chunk_items, chunk_idx, k, chunk_idx);
            lemma_subrange_eq_in_window(a, b, chunks_base, chunks_base, rs_t, rs1, re1 - rs1);
            lemma_chunk_frame(
                b, a, chunks_base + rs1, chunks_base + re1, chunks_base + rs2, chunks_base + re2, n_k, max_chunk_items,
            );
        } else {
            lemma_outer_rel_end_mono_relaxed(b, max_chunk_items, chunk_idx, chunk_idx, k);
            lemma_subrange_eq_in_window(
                a, b, chunks_base + re_t2, chunks_base + re_t1, old_total - re_t1, rs1 - re_t1, re1 - rs1,
            );
            lemma_chunk_frame(
                b, a, chunks_base + rs1, chunks_base + re1, chunks_base + rs2, chunks_base + re2, n_k, max_chunk_items,
            );
        }
    };
    assert(chunk_entry_valid_relaxed(b, count, chunk_count, chunks_base, old_total, max_chunk_items, chunk_idx, chunk_idx));
    assert(chunk_entry_valid(a, count, chunk_count, chunks_base, new_total, max_chunk_items, chunk_idx));
    assert(chunked_list_valid(a, max_chunk_items)) by {
        assert forall|k: int| 0 <= k < chunk_count implies
            #[trigger] chunk_entry_valid(a, count, chunk_count, chunks_base, new_total, max_chunk_items, k)
        by {
            if k != chunk_idx {
                let _ = spec_chunk_rel_start(b, k);
            }
        };
    };
    reveal(spec_chunked_list_items);
    lemma_chunks_concat_replace_one(b, a, chunk_count, chunks_base, old_total, new_total, chunk_idx, 0);
}

/// Monotonicity of outer `rel_end` offsets for `chunked_list_valid_relaxed_at`.
proof fn lemma_outer_rel_end_mono_relaxed(
    bytes: Seq<u8>,
    max_chunk_items: u16,
    relaxed_c: int,
    a: int,
    b: int,
)
    requires
        chunked_list_valid_relaxed_at(bytes, max_chunk_items, relaxed_c),
        le_word(bytes, 0) > 0,
        0 <= a <= b < le_word(bytes, 4),
    ensures
        ({
            let chunk_count = le_word(bytes, 4);
            let chunks_base = 8 + (chunk_count - 1) * 8;
            let total = bytes.len() - chunks_base;
            &&& 0 <= spec_chunk_rel_start(bytes, a)
            &&& spec_chunk_rel_start(bytes, a) < spec_chunk_rel_end(bytes, total, chunk_count, a)
            &&& spec_chunk_rel_end(bytes, total, chunk_count, a) <= spec_chunk_rel_end(bytes, total, chunk_count, b)
            &&& (a < b ==> spec_chunk_rel_end(bytes, total, chunk_count, a) <= spec_chunk_rel_start(bytes, b))
        }),
    decreases b,
{
    hide(le_word);
    hide(le_u16);
    let count = le_word(bytes, 0);
    let chunk_count = le_word(bytes, 4);
    let chunks_base = 8 + (chunk_count - 1) * 8;
    let total = bytes.len() - chunks_base;
    assert(chunk_entry_valid_relaxed(bytes, count, chunk_count, chunks_base, total, max_chunk_items, relaxed_c, a));
    assert(chunk_entry_valid_relaxed(bytes, count, chunk_count, chunks_base, total, max_chunk_items, relaxed_c, b));
    if a < b {
        if a + 1 < b {
            assert(chunk_entry_valid_relaxed(bytes, count, chunk_count, chunks_base, total, max_chunk_items, relaxed_c, b - 1));
            lemma_outer_rel_end_mono_relaxed(bytes, max_chunk_items, relaxed_c, a, b - 1);
        } else if a > 0 {
            lemma_outer_rel_end_mono_relaxed(bytes, max_chunk_items, relaxed_c, 0, a);
        }
    } else if a > 0 {
        lemma_outer_rel_end_mono_relaxed(bytes, max_chunk_items, relaxed_c, 0, a - 1);
    }
}

/// Pure sequence-algebra helper: replacing `old_c` with `old_c.update(local, slot)`
/// inside `pre + old_c + tail` equals `(pre + old_c + tail).update(pre.len() + local, slot)`.
proof fn lemma_concat_update_item(
    old_all: Seq<Seq<u8>>,
    new_all: Seq<Seq<u8>>,
    pre: Seq<Seq<u8>>,
    old_c: Seq<Seq<u8>>,
    tail: Seq<Seq<u8>>,
    local: int,
    slot: Seq<u8>,
)
    requires
        0 <= local < old_c.len(),
        old_all == pre + old_c + tail,
        new_all == pre + old_c.update(local, slot) + tail,
    ensures
        0 <= pre.len() + local < old_all.len(),
        new_all == old_all.update(pre.len() + local, slot),
{
    assert(new_all =~= old_all.update(pre.len() + local, slot));
}

/// Pure sequence-algebra helper: inserting `slot` at `local` inside `old_c`
/// within `pre + old_c + tail` equals `old_all.take(g) + seq![slot] + old_all.skip(g)`.
proof fn lemma_concat_insert_item(
    old_all: Seq<Seq<u8>>,
    new_all: Seq<Seq<u8>>,
    pre: Seq<Seq<u8>>,
    old_c: Seq<Seq<u8>>,
    tail: Seq<Seq<u8>>,
    local: int,
    slot: Seq<u8>,
)
    requires
        0 <= local <= old_c.len(),
        old_all == pre + old_c + tail,
        new_all == pre + (old_c.take(local) + seq![slot] + old_c.skip(local)) + tail,
    ensures
        0 <= pre.len() + local <= old_all.len(),
        new_all == old_all.take(pre.len() + local) + seq![slot] + old_all.skip(pre.len() + local),
{
    let g = pre.len() + local;
    let lhs = old_all.take(g);
    let rhs = old_all.skip(g);
    assert(lhs =~= pre + old_c.take(local));
    assert(rhs =~= old_c.skip(local) + tail);
    assert(new_all =~= lhs + seq![slot] + rhs);
}

/// Pure sequence-algebra helper: removing `local` inside `old_c`
/// within `pre + old_c + tail` equals `old_all.remove(pre.len() + local)`.
proof fn lemma_concat_remove_item(
    old_all: Seq<Seq<u8>>,
    new_all: Seq<Seq<u8>>,
    pre: Seq<Seq<u8>>,
    old_c: Seq<Seq<u8>>,
    tail: Seq<Seq<u8>>,
    local: int,
)
    requires
        0 <= local < old_c.len(),
        old_all == pre + old_c + tail,
        new_all == pre + old_c.remove(local) + tail,
    ensures
        0 <= pre.len() + local < old_all.len(),
        new_all == old_all.remove(pre.len() + local),
{
    let g = pre.len() + local;
    assert(new_all =~= old_all.remove(g));
}

/// Bridges full-buffer byte facts from `reserve_replace_chunk_item` onto active subranges
/// and proves `chunked_list_valid` + `spec_chunked_list_items(new) == old.update(g, slot)`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_replace_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    max_chunk_items: u16,
    chunk_idx: int,
    local_idx: int,
    chunks_base: int,
    abs_start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
    item_s: int,
    item_e: int,
    new_item_len: int,
)
    requires
        8 <= old_len <= orig.len(),
        8 <= new_len <= after.len(),
        chunked_list_valid(orig.subrange(0, old_len), max_chunk_items),
        le_word(orig, 0) > 0,
        ({
            let chunk_count = le_word(orig, 4);
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let new_dir = spec_chunk_dir_bytes(n, new_wide);
            let old_payload = (old_end - abs_start) - old_dir;
            let old_item_len = item_e - item_s;
            let delta = new_item_len - old_item_len;
            let new_payload = old_payload + delta;
            let len_delta = (new_dir + new_payload) - (old_dir + old_payload);
            &&& 0 <= chunk_idx < chunk_count
            &&& 1 <= n <= max_chunk_items as int
            &&& 0 <= local_idx < n
            &&& 0 <= new_item_len
            &&& chunks_base == 8 + (chunk_count - 1) * 8
            &&& 8 <= chunks_base <= abs_start < old_end <= old_len
            &&& abs_start == chunks_base + spec_chunk_rel_start(orig, chunk_idx)
            &&& old_end == chunks_base + spec_chunk_rel_end(orig, old_len - chunks_base, chunk_count, chunk_idx)
            &&& new_len == old_len + len_delta
            &&& new_end == old_end + len_delta
            &&& chunks_base <= new_len <= u32::MAX
            &&& abs_start < new_end <= new_len
            &&& old_dir <= old_end - abs_start
            &&& item_s == spec_item_rel_start(orig, abs_start, old_wide, local_idx)
            &&& item_e == spec_item_rel_end(orig, abs_start, old_wide, n, old_payload, local_idx)
            &&& 0 <= item_s <= item_e <= old_payload
            &&& new_wide == (new_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& le_u16(orig, abs_start) == (if old_wide { 32768 + n } else { n })
            &&& le_u16(after, abs_start) == (if new_wide { 32768 + n } else { n })
            &&& le_word(after, 0) == le_word(orig, 0)
            &&& le_word(after, 4) == chunk_count
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k) + len_delta
            &&& spec_end_eq_replaced(orig, after, abs_start, old_wide, new_wide, n, local_idx, delta)
            &&& after.subrange(chunks_base, abs_start) == orig.subrange(chunks_base, abs_start)
            &&& after.subrange(abs_start + new_dir, abs_start + new_dir + item_s)
                == orig.subrange(abs_start + old_dir, abs_start + old_dir + item_s)
            &&& after.subrange(abs_start + new_dir + item_s + new_item_len, new_len)
                == orig.subrange(abs_start + old_dir + item_e, old_len)
        }),
    ensures
        ({
            let b = orig.subrange(0, old_len);
            let a = after.subrange(0, new_len);
            let g = spec_chunk_prev_cum(b, chunk_idx) + local_idx;
            let new_dir = spec_chunk_dir_bytes(n, new_wide);
            let slot = after.subrange(abs_start + new_dir + item_s, abs_start + new_dir + item_s + new_item_len);
            &&& chunked_list_valid(a, max_chunk_items)
            &&& 0 <= g < spec_chunked_list_items(b).len()
            &&& spec_chunked_list_items(a) == spec_chunked_list_items(b).update(g, slot)
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(spec_end_eq_replaced);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let chunk_count = le_word(orig, 4);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let new_dir = spec_chunk_dir_bytes(n, new_wide);
    let old_payload = (old_end - abs_start) - old_dir;
    let old_item_len = item_e - item_s;
    let delta = new_item_len - old_item_len;
    let new_payload = old_payload + delta;
    let len_delta = (new_dir + new_payload) - (old_dir + old_payload);
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(orig, 0, old_len, abs_start);
    u16_subrange(after, 0, new_len, abs_start);
    assert(le_word(b, 0) <= u32::MAX) by { reveal(le_word); };

    if chunk_idx > 0 {
        word_subrange(orig, 0, old_len, 8 + (chunk_idx - 1) * 8 + 4);
        assert(spec_outer_end(b, chunk_idx - 1) == spec_outer_end(orig, chunk_idx - 1));
    }
    if chunk_idx < chunk_count - 1 {
        word_subrange(orig, 0, old_len, 8 + chunk_idx * 8 + 4);
        assert(spec_outer_end(b, chunk_idx) == spec_outer_end(orig, chunk_idx));
    }
    assert(chunk_entry_valid(b, le_word(b, 0), chunk_count, chunks_base, old_len - chunks_base, max_chunk_items, chunk_idx));
    assert(n == spec_chunk_cum(b, le_word(b, 0), chunk_count, chunk_idx) - spec_chunk_prev_cum(b, chunk_idx)) by {
        reveal(chunk_valid);
    };

    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k) + len_delta
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k) + len_delta);
    };

    assert(spec_end_eq_replaced(b, a, abs_start, old_wide, new_wide, n, local_idx, delta)) by {
        reveal(spec_end_eq_replaced);
        assert forall|j: int| 0 <= j < n - 1 implies
            #[trigger] spec_inner_end(a, abs_start, new_wide, j) == (
                if j < local_idx { spec_inner_end(b, abs_start, old_wide, j) }
                else { spec_inner_end(b, abs_start, old_wide, j) + delta }
            )
        by {
            if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + j * 4); }
            else { u16_subrange(orig, 0, old_len, abs_start + 2 + j * 2); }
            if new_wide { word_subrange(after, 0, new_len, abs_start + 2 + j * 4); }
            else { u16_subrange(after, 0, new_len, abs_start + 2 + j * 2); }
            lemma_end_eq_replaced_at(orig, after, abs_start, old_wide, new_wide, n, local_idx, delta, j);
        };
    };
    if local_idx > 0 {
        if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + (local_idx - 1) * 4); }
        else { u16_subrange(orig, 0, old_len, abs_start + 2 + (local_idx - 1) * 2); }
    }
    if local_idx + 1 < n {
        if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + local_idx * 4); }
        else { u16_subrange(orig, 0, old_len, abs_start + 2 + local_idx * 2); }
    }
    assert(a.subrange(abs_start + new_dir, abs_start + new_dir + item_s)
        == b.subrange(abs_start + old_dir, abs_start + old_dir + item_s)) by {
        assert(a.subrange(abs_start + new_dir, abs_start + new_dir + item_s)
            =~= after.subrange(abs_start + new_dir, abs_start + new_dir + item_s));
        assert(b.subrange(abs_start + old_dir, abs_start + old_dir + item_s)
            =~= orig.subrange(abs_start + old_dir, abs_start + old_dir + item_s));
    };
    assert(a.subrange(abs_start + new_dir + item_s + new_item_len, new_end)
        == b.subrange(abs_start + old_dir + item_e, old_end)) by {
        lemma_subrange_eq_in_window(
            after, orig,
            abs_start + new_dir + item_s + new_item_len,
            abs_start + old_dir + item_e,
            old_len - (abs_start + old_dir + item_e),
            0,
            old_payload - item_e,
        );
        assert(a.subrange(abs_start + new_dir + item_s + new_item_len, new_end)
            =~= after.subrange(abs_start + new_dir + item_s + new_item_len, new_end));
        assert(b.subrange(abs_start + old_dir + item_e, old_end)
            =~= orig.subrange(abs_start + old_dir + item_e, old_end));
    };
    lemma_chunk_replace_items(
        b, a, abs_start, old_end, new_end, n, old_wide, new_wide, local_idx, item_s, item_e, new_item_len, max_chunk_items,
    );

    assert(a.subrange(chunks_base, abs_start) == b.subrange(chunks_base, abs_start)) by {
        assert(a.subrange(chunks_base, abs_start) =~= after.subrange(chunks_base, abs_start));
        assert(b.subrange(chunks_base, abs_start) =~= orig.subrange(chunks_base, abs_start));
    };
    assert(a.subrange(new_end, new_len) == b.subrange(old_end, old_len)) by {
        lemma_subrange_eq_in_window(
            after, orig,
            abs_start + new_dir + item_s + new_item_len,
            abs_start + old_dir + item_e,
            old_len - (abs_start + old_dir + item_e),
            old_payload - item_e,
            old_len - old_end,
        );
        assert(a.subrange(new_end, new_len) =~= after.subrange(new_end, new_len));
        assert(b.subrange(old_end, old_len) =~= orig.subrange(old_end, old_len));
    };
    lemma_chunked_list_replace_chunk(b, a, max_chunk_items, chunk_idx, 0, len_delta);

    let prev_cum = spec_chunk_prev_cum(b, chunk_idx);
    let old_all = spec_chunked_list_items(b);
    let new_all = spec_chunked_list_items(a);
    let old_c = spec_chunk_items(b, abs_start, old_end);
    let tail = spec_chunks_concat(b, chunk_count, chunks_base, old_len - chunks_base, chunk_idx + 1);
    let slot = after.subrange(abs_start + new_dir + item_s, abs_start + new_dir + item_s + new_item_len);
    assert(a.subrange(abs_start + new_dir + item_s, abs_start + new_dir + item_s + new_item_len) =~= slot);
    lemma_concat_update_item(old_all, new_all, old_all.take(prev_cum), old_c, tail, local_idx, slot);
}

/// Bridges full-buffer byte facts from `insert_into_chunk_apply` onto active subranges
/// and proves `chunked_list_valid` + `spec_chunked_list_items(new) == old.take(g) + seq![slot] + old.skip(g)`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_insert_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    max_chunk_items: u16,
    chunk_idx: int,
    local_idx: int,
    chunks_base: int,
    abs_start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
    prefix_len: int,
    item_len: int,
)
    requires
        8 <= old_len <= orig.len(),
        8 <= new_len <= after.len(),
        chunked_list_valid(orig.subrange(0, old_len), max_chunk_items),
        le_word(orig, 0) > 0,
        le_word(orig, 0) < u32::MAX,
        ({
            let chunk_count = le_word(orig, 4);
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let new_dir = spec_chunk_dir_bytes(n + 1, new_wide);
            let old_payload = (old_end - abs_start) - old_dir;
            let new_payload = old_payload + item_len;
            let len_delta = (new_dir - old_dir) + item_len;
            &&& 0 <= chunk_idx < chunk_count
            &&& 1 <= n < max_chunk_items as int
            &&& 0 <= local_idx <= n
            &&& 0 <= item_len
            &&& chunks_base == 8 + (chunk_count - 1) * 8
            &&& 8 <= chunks_base <= abs_start < old_end <= old_len
            &&& abs_start == chunks_base + spec_chunk_rel_start(orig, chunk_idx)
            &&& old_end == chunks_base + spec_chunk_rel_end(orig, old_len - chunks_base, chunk_count, chunk_idx)
            &&& new_len == old_len + len_delta
            &&& new_end == old_end + len_delta
            &&& chunks_base <= new_len <= u32::MAX
            &&& abs_start < new_end <= new_len
            &&& old_dir <= old_end - abs_start
            &&& prefix_len == (if local_idx == 0 { 0int }
                else if local_idx == n { old_payload }
                else { spec_inner_end(orig, abs_start, old_wide, local_idx - 1) })
            &&& 0 <= prefix_len <= old_payload
            &&& new_wide == (new_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& le_u16(orig, abs_start) == (if old_wide { 32768 + n } else { n })
            &&& le_u16(after, abs_start) == (if new_wide { 32768 + (n + 1) } else { n + 1 })
            &&& le_word(after, 0) == le_word(orig, 0) + 1
            &&& le_word(after, 4) == chunk_count
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k) + 1
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k) + len_delta
            &&& spec_end_eq_inserted(
                orig, after, abs_start, old_wide, new_wide, n, local_idx, item_len, prefix_len, old_payload,
            )
            &&& after.subrange(chunks_base, abs_start) == orig.subrange(chunks_base, abs_start)
            &&& after.subrange(abs_start + new_dir, abs_start + new_dir + prefix_len)
                == orig.subrange(abs_start + old_dir, abs_start + old_dir + prefix_len)
            &&& after.subrange(abs_start + new_dir + prefix_len + item_len, new_len)
                == orig.subrange(abs_start + old_dir + prefix_len, old_len)
        }),
    ensures
        ({
            let b = orig.subrange(0, old_len);
            let a = after.subrange(0, new_len);
            let g = spec_chunk_prev_cum(b, chunk_idx) + local_idx;
            let new_dir = spec_chunk_dir_bytes(n + 1, new_wide);
            let slot = after.subrange(abs_start + new_dir + prefix_len, abs_start + new_dir + prefix_len + item_len);
            &&& chunked_list_valid(a, max_chunk_items)
            &&& 0 <= g <= spec_chunked_list_items(b).len()
            &&& spec_chunked_list_items(a)
                == spec_chunked_list_items(b).take(g) + seq![slot] + spec_chunked_list_items(b).skip(g)
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(spec_end_eq_inserted);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let chunk_count = le_word(orig, 4);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let new_dir = spec_chunk_dir_bytes(n + 1, new_wide);
    let old_payload = (old_end - abs_start) - old_dir;
    let len_delta = (new_dir - old_dir) + item_len;
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(orig, 0, old_len, abs_start);
    u16_subrange(after, 0, new_len, abs_start);

    if chunk_idx > 0 {
        word_subrange(orig, 0, old_len, 8 + (chunk_idx - 1) * 8 + 4);
        assert(spec_outer_end(b, chunk_idx - 1) == spec_outer_end(orig, chunk_idx - 1));
    }
    if chunk_idx < chunk_count - 1 {
        word_subrange(orig, 0, old_len, 8 + chunk_idx * 8 + 4);
        assert(spec_outer_end(b, chunk_idx) == spec_outer_end(orig, chunk_idx));
    }
    assert(chunk_entry_valid(b, le_word(b, 0), chunk_count, chunks_base, old_len - chunks_base, max_chunk_items, chunk_idx));
    assert(n == spec_chunk_cum(b, le_word(b, 0), chunk_count, chunk_idx) - spec_chunk_prev_cum(b, chunk_idx)) by {
        reveal(chunk_valid);
    };

    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k) + 1
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k) + 1);
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k) + len_delta
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k) + len_delta);
    };

    assert(spec_end_eq_inserted(
        b, a, abs_start, old_wide, new_wide, n, local_idx, item_len, prefix_len, old_payload,
    )) by {
        reveal(spec_end_eq_inserted);
        assert forall|j: int| 0 <= j < n implies
            #[trigger] spec_inner_end(a, abs_start, new_wide, j) == (
                if j > local_idx { spec_inner_end(b, abs_start, old_wide, j - 1) + item_len }
                else if j == local_idx { prefix_len + item_len }
                else if j == n - 1 { old_payload }
                else { spec_inner_end(b, abs_start, old_wide, j) }
            )
        by {
            if new_wide { word_subrange(after, 0, new_len, abs_start + 2 + j * 4); }
            else { u16_subrange(after, 0, new_len, abs_start + 2 + j * 2); }
            if j > local_idx {
                if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + (j - 1) * 4); }
                else { u16_subrange(orig, 0, old_len, abs_start + 2 + (j - 1) * 2); }
            } else if j < local_idx && j < n - 1 {
                if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + j * 4); }
                else { u16_subrange(orig, 0, old_len, abs_start + 2 + j * 2); }
            }
            lemma_end_eq_inserted_at(
                orig, after, abs_start, old_wide, new_wide, n, local_idx, item_len, prefix_len, old_payload, j,
            );
        };
    };
    if 0 < local_idx < n {
        if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + (local_idx - 1) * 4); }
        else { u16_subrange(orig, 0, old_len, abs_start + 2 + (local_idx - 1) * 2); }
    }
    assert(a.subrange(abs_start + new_dir, abs_start + new_dir + prefix_len)
        == b.subrange(abs_start + old_dir, abs_start + old_dir + prefix_len)) by {
        assert(a.subrange(abs_start + new_dir, abs_start + new_dir + prefix_len)
            =~= after.subrange(abs_start + new_dir, abs_start + new_dir + prefix_len));
        assert(b.subrange(abs_start + old_dir, abs_start + old_dir + prefix_len)
            =~= orig.subrange(abs_start + old_dir, abs_start + old_dir + prefix_len));
    };
    assert(a.subrange(abs_start + new_dir + prefix_len + item_len, new_end)
        == b.subrange(abs_start + old_dir + prefix_len, old_end)) by {
        lemma_subrange_eq_in_window(
            after, orig,
            abs_start + new_dir + prefix_len + item_len,
            abs_start + old_dir + prefix_len,
            old_len - (abs_start + old_dir + prefix_len),
            0,
            old_payload - prefix_len,
        );
        assert(a.subrange(abs_start + new_dir + prefix_len + item_len, new_end)
            =~= after.subrange(abs_start + new_dir + prefix_len + item_len, new_end));
        assert(b.subrange(abs_start + old_dir + prefix_len, old_end)
            =~= orig.subrange(abs_start + old_dir + prefix_len, old_end));
    };
    lemma_chunk_insert_items(
        b, a, abs_start, old_end, new_end, n, old_wide, new_wide, local_idx, item_len, prefix_len, max_chunk_items,
    );

    assert(a.subrange(chunks_base, abs_start) == b.subrange(chunks_base, abs_start)) by {
        assert(a.subrange(chunks_base, abs_start) =~= after.subrange(chunks_base, abs_start));
        assert(b.subrange(chunks_base, abs_start) =~= orig.subrange(chunks_base, abs_start));
    };
    assert(a.subrange(new_end, new_len) == b.subrange(old_end, old_len)) by {
        lemma_subrange_eq_in_window(
            after, orig,
            abs_start + new_dir + prefix_len + item_len,
            abs_start + old_dir + prefix_len,
            old_len - (abs_start + old_dir + prefix_len),
            old_payload - prefix_len,
            old_len - old_end,
        );
        assert(a.subrange(new_end, new_len) =~= after.subrange(new_end, new_len));
        assert(b.subrange(old_end, old_len) =~= orig.subrange(old_end, old_len));
    };
    lemma_chunked_list_replace_chunk(b, a, max_chunk_items, chunk_idx, 1, len_delta);

    let prev_cum = spec_chunk_prev_cum(b, chunk_idx);
    let old_all = spec_chunked_list_items(b);
    let new_all = spec_chunked_list_items(a);
    let old_c = spec_chunk_items(b, abs_start, old_end);
    let tail = spec_chunks_concat(b, chunk_count, chunks_base, old_len - chunks_base, chunk_idx + 1);
    let slot = after.subrange(abs_start + new_dir + prefix_len, abs_start + new_dir + prefix_len + item_len);
    assert(a.subrange(abs_start + new_dir + prefix_len, abs_start + new_dir + prefix_len + item_len) =~= slot);
    lemma_concat_insert_item(old_all, new_all, old_all.take(prev_cum), old_c, tail, local_idx, slot);
}

/// Proves validity and item sequence `[slot]` for a freshly constructed 1-item chunked list.
#[verifier::spinoff_prover]
proof fn lemma_empty_push_valid(
    after: Seq<u8>,
    new_len: int,
    item_len: int,
    max_chunk_items: u16,
)
    requires
        1 <= max_chunk_items <= CHUNK_COUNT_MASK,
        0 <= item_len,
        new_len == 10 + item_len,
        new_len <= after.len(),
        new_len <= u32::MAX,
        le_word(after, 0) == 1,
        le_word(after, 4) == 1,
        le_u16(after, 8) == (if item_len > NARROW_PAYLOAD_LIMIT as int { 32769int } else { 1int }),
    ensures
        chunked_list_valid(after.subrange(0, new_len), max_chunk_items),
        spec_chunked_list_items(after.subrange(0, new_len))
            == seq![after.subrange(10, new_len)],
{
    hide(le_word);
    hide(le_u16);
    let a = after.subrange(0, new_len);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(after, 0, new_len, 8);
    assert(chunk_valid(a, 8, new_len, 1, max_chunk_items));
    assert(chunk_entry_valid(a, 1, 1, 8, new_len - 8, max_chunk_items, 0));
    assert(chunked_list_valid(a, max_chunk_items));
    reveal(spec_chunked_list_items);
    reveal(spec_chunk_items);
    let c0 = spec_chunk_items(a, 8, new_len);
    assert(c0.len() == 1);
    assert(c0[0] =~= after.subrange(10, new_len));
    assert(spec_chunks_concat(a, 1, 8, new_len - 8, 1) == Seq::<Seq<u8>>::empty());
    assert(spec_chunked_list_items(a) == c0 + Seq::<Seq<u8>>::empty());
    assert(spec_chunked_list_items(a) =~= seq![after.subrange(10, new_len)]);
}

/// Concatenation framing for appending one new chunk at the tail (`chunk_count -> chunk_count + 1`).
proof fn lemma_chunks_concat_append_one(
    before: Seq<u8>,
    after: Seq<u8>,
    old_cc: int,
    old_base: int,
    old_total: int,
    new_base: int,
    new_total: int,
    c: int,
)
    requires
        1 <= old_cc,
        0 <= c <= old_cc,
        forall|k: int| c <= k < old_cc ==> {
            let rs1 = #[trigger] spec_chunk_rel_start(before, k);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, k);
            let rs2 = spec_chunk_rel_start(after, k);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, k);
            spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1)
        },
    ensures
        spec_chunks_concat(after, old_cc + 1, new_base, new_total, c)
            == spec_chunks_concat(before, old_cc, old_base, old_total, c)
                + spec_chunk_items(
                    after,
                    new_base + spec_chunk_rel_start(after, old_cc),
                    new_base + new_total,
                ),
    decreases old_cc - c,
{
    if c == old_cc {
        assert(spec_chunks_concat(after, old_cc + 1, new_base, new_total, old_cc + 1) == Seq::<Seq<u8>>::empty());
        assert(spec_chunks_concat(before, old_cc, old_base, old_total, old_cc) == Seq::<Seq<u8>>::empty());
        assert(spec_chunks_concat(after, old_cc + 1, new_base, new_total, old_cc)
            =~= spec_chunk_items(after, new_base + spec_chunk_rel_start(after, old_cc), new_base + new_total));
    } else {
        lemma_chunks_concat_append_one(before, after, old_cc, old_base, old_total, new_base, new_total, c + 1);
        let rs1 = spec_chunk_rel_start(before, c);
        let re1 = spec_chunk_rel_end(before, old_total, old_cc, c);
        let rs2 = spec_chunk_rel_start(after, c);
        let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, c);
        assert(spec_chunk_items(after, new_base + rs2, new_base + re2)
            == spec_chunk_items(before, old_base + rs1, old_base + re1));
        assert(spec_chunks_concat(after, old_cc + 1, new_base, new_total, c)
            =~= spec_chunks_concat(before, old_cc, old_base, old_total, c)
                + spec_chunk_items(after, new_base + spec_chunk_rel_start(after, old_cc), new_base + new_total));
    }
}

/// Bridges full-buffer byte facts from `reserve_push_item` Case 3 (new 1-item tail chunk)
/// to `chunked_list_valid` + `spec_chunked_list_items(new) == old.push(slot)`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_append_solo_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    item_len: int,
    max_chunk_items: u16,
)
    requires
        8 <= old_len <= orig.len(),
        0 <= item_len,
        new_len == old_len + 10 + item_len,
        new_len <= after.len(),
        new_len <= u32::MAX,
        chunked_list_valid(orig.subrange(0, old_len), max_chunk_items),
        le_word(orig, 0) > 0,
        le_word(orig, 0) < u32::MAX,
        le_word(orig, 4) < u32::MAX,
        ({
            let old_count = le_word(orig, 0);
            let old_cc = le_word(orig, 4);
            let old_base = 8 + (old_cc - 1) * 8;
            let old_total = old_len - old_base;
            let new_chunk_start = old_len + 8;
            &&& le_word(after, 0) == old_count + 1
            &&& le_word(after, 4) == old_cc + 1
            &&& forall|k: int| 0 <= k < old_cc - 1 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < old_cc - 1 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& spec_outer_cum(after, old_cc - 1) == old_count
            &&& spec_outer_end(after, old_cc - 1) == old_total
            &&& after.subrange(old_base + 8, new_chunk_start) == orig.subrange(old_base, old_len)
            &&& le_u16(after, new_chunk_start) == (if item_len > NARROW_PAYLOAD_LIMIT as int { 32769int } else { 1int })
        }),
    ensures
        chunked_list_valid(after.subrange(0, new_len), max_chunk_items),
        spec_chunked_list_items(after.subrange(0, new_len))
            == spec_chunked_list_items(orig.subrange(0, old_len)).push(after.subrange(old_len + 10, new_len)),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let old_count = le_word(orig, 0);
    let old_cc = le_word(orig, 4);
    let old_base = 8 + (old_cc - 1) * 8;
    let new_base = old_base + 8;
    let old_total = old_len - old_base;
    let new_total = new_len - new_base;
    let new_chunk_start = old_len + 8;
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(after, 0, new_len, new_chunk_start);

    assert forall|k: int| 0 <= k < old_cc - 1 implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < old_cc - 1 implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    word_subrange(after, 0, new_len, 8 + (old_cc - 1) * 8);
    word_subrange(after, 0, new_len, 8 + (old_cc - 1) * 8 + 4);
    assert(spec_outer_cum(a, old_cc - 1) == old_count);
    assert(spec_outer_end(a, old_cc - 1) == old_total);

    assert(a.subrange(new_base, new_chunk_start) == b.subrange(old_base, old_len)) by {
        assert(a.subrange(new_base, new_chunk_start) =~= after.subrange(new_base, new_chunk_start));
        assert(b.subrange(old_base, old_len) =~= orig.subrange(old_base, old_len));
    };
    assert forall|k: int| 0 <= k < old_cc implies {
        let rs1 = #[trigger] spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let rs2 = spec_chunk_rel_start(a, k);
        let re2 = spec_chunk_rel_end(a, new_total, old_cc + 1, k);
        &&& chunk_entry_valid(a, old_count + 1, old_cc + 1, new_base, new_total, max_chunk_items, k)
        &&& spec_chunk_items(a, new_base + rs2, new_base + re2)
            == spec_chunk_items(b, old_base + rs1, old_base + re1)
    } by {
        assert(chunk_entry_valid(b, old_count, old_cc, old_base, old_total, max_chunk_items, k));
        if k > 0 {
            lemma_outer_rel_end_mono(b, max_chunk_items, 0, k);
        }
        let rs1 = spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let n_k = spec_chunk_cum(b, old_count, old_cc, k) - spec_chunk_prev_cum(b, k);
        lemma_subrange_eq_in_window(a, b, new_base, old_base, old_total, rs1, re1 - rs1);
        lemma_chunk_frame(b, a, old_base + rs1, old_base + re1, new_base + rs1, new_base + re1, n_k, max_chunk_items);
    };
    assert(chunk_valid(a, new_chunk_start, new_len, 1, max_chunk_items)) by {
        reveal(chunk_valid);
    };
    assert(chunk_entry_valid(a, old_count + 1, old_cc + 1, new_base, new_total, max_chunk_items, old_cc));
    assert(chunked_list_valid(a, max_chunk_items)) by {
        assert forall|k: int| 0 <= k < old_cc + 1 implies
            #[trigger] chunk_entry_valid(a, old_count + 1, old_cc + 1, new_base, new_total, max_chunk_items, k)
        by {
            if k < old_cc {
                let _ = spec_chunk_rel_start(b, k);
            }
        };
    };

    reveal(spec_chunked_list_items);
    lemma_chunks_concat_append_one(b, a, old_cc, old_base, old_total, new_base, new_total, 0);
    let tail_items = spec_chunk_items(a, new_chunk_start, new_len);
    assert(tail_items =~= seq![after.subrange(old_len + 10, new_len)]) by {
        reveal(spec_chunk_items);
        assert(tail_items.len() == 1);
        assert(tail_items[0] =~= after.subrange(old_len + 10, new_len));
    };
    assert(spec_chunked_list_items(a) =~= spec_chunked_list_items(b).push(after.subrange(old_len + 10, new_len)));
}

/// Concatenation framing for dropping one 1-item chunk `drop_c` (`old_cc >= 2`, `new_cc = old_cc - 1`).
proof fn lemma_chunks_concat_drop_one(
    before: Seq<u8>,
    after: Seq<u8>,
    old_cc: int,
    old_base: int,
    old_total: int,
    new_base: int,
    new_total: int,
    drop_c: int,
    c: int,
)
    requires
        2 <= old_cc,
        0 <= drop_c < old_cc,
        0 <= c <= old_cc,
        forall|k: int| c <= k < drop_c ==> {
            let rs1 = #[trigger] spec_chunk_rel_start(before, k);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, k);
            let rs2 = spec_chunk_rel_start(after, k);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc - 1, k);
            spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1)
        },
        forall|k: int| c <= k < old_cc && k > drop_c ==> {
            let rs1 = #[trigger] spec_chunk_rel_start(before, k);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, k);
            let rs2 = spec_chunk_rel_start(after, k - 1);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc - 1, k - 1);
            spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1)
        },
    ensures
        c > drop_c ==>
            spec_chunks_concat(after, old_cc - 1, new_base, new_total, c - 1)
                == spec_chunks_concat(before, old_cc, old_base, old_total, c),
        c <= drop_c ==> {
            let rs_d = spec_chunk_rel_start(before, drop_c);
            let re_d = spec_chunk_rel_end(before, old_total, old_cc, drop_c);
            let drop_items = spec_chunk_items(before, old_base + rs_d, old_base + re_d);
            let tail_old = spec_chunks_concat(before, old_cc, old_base, old_total, drop_c + 1);
            let b_cur = spec_chunks_concat(before, old_cc, old_base, old_total, c);
            let a_cur = spec_chunks_concat(after, old_cc - 1, new_base, new_total, c);
            let pre_len = b_cur.len() - drop_items.len() - tail_old.len();
            &&& pre_len >= 0
            &&& b_cur == b_cur.take(pre_len) + drop_items + tail_old
            &&& a_cur == b_cur.take(pre_len) + tail_old
        },
    decreases old_cc - c,
{
    if c < old_cc {
        lemma_chunks_concat_drop_one(before, after, old_cc, old_base, old_total, new_base, new_total, drop_c, c + 1);
        if c < drop_c {
            let rs1 = spec_chunk_rel_start(before, c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, c);
            let rs2 = spec_chunk_rel_start(after, c);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc - 1, c);
            let head = spec_chunk_items(before, old_base + rs1, old_base + re1);
            assert(spec_chunk_items(after, new_base + rs2, new_base + re2) == head);
            let b_next = spec_chunks_concat(before, old_cc, old_base, old_total, c + 1);
            let b_cur = spec_chunks_concat(before, old_cc, old_base, old_total, c);
            let a_cur = spec_chunks_concat(after, old_cc - 1, new_base, new_total, c);
            let rs_d = spec_chunk_rel_start(before, drop_c);
            let re_d = spec_chunk_rel_end(before, old_total, old_cc, drop_c);
            let drop_items = spec_chunk_items(before, old_base + rs_d, old_base + re_d);
            let tail_old = spec_chunks_concat(before, old_cc, old_base, old_total, drop_c + 1);
            let sub_pre = b_next.len() - drop_items.len() - tail_old.len();
            assert(b_cur.take(head.len() + sub_pre) =~= head + b_next.take(sub_pre));
            assert(b_cur =~= (head + b_next.take(sub_pre)) + drop_items + tail_old);
            assert(a_cur =~= (head + b_next.take(sub_pre)) + tail_old);
        } else if c == drop_c {
            let b_cur = spec_chunks_concat(before, old_cc, old_base, old_total, c);
            let a_cur = spec_chunks_concat(after, old_cc - 1, new_base, new_total, c);
            assert(b_cur.take(0) =~= Seq::empty());
            assert(b_cur =~= Seq::empty() + b_cur);
            assert(a_cur =~= Seq::empty() + a_cur);
        } else {
            let rs1 = spec_chunk_rel_start(before, c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, c);
            let rs2 = spec_chunk_rel_start(after, c - 1);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc - 1, c - 1);
            assert(spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1));
        }
    }
}

/// Bridges full-buffer byte facts from `remove_chunk_item` Case 2 (drop 1-item chunk)
/// to `chunked_list_valid` + `spec_chunked_list_items(new) == old.remove(prev_cum)`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_drop_solo_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    max_chunk_items: u16,
    drop_c: int,
    chunks_base: int,
    abs_start: int,
    abs_end: int,
)
    requires
        8 <= old_len <= orig.len(),
        8 <= new_len <= after.len(),
        chunked_list_valid(orig.subrange(0, old_len), max_chunk_items),
        le_word(orig, 0) >= 2,
        le_word(orig, 4) >= 2,
        ({
            let old_count = le_word(orig, 0);
            let old_cc = le_word(orig, 4);
            let old_chunk_len = abs_end - abs_start;
            let new_base = chunks_base - 8;
            &&& 0 <= drop_c < old_cc
            &&& chunks_base == 8 + (old_cc - 1) * 8
            &&& 16 <= chunks_base <= abs_start < abs_end <= old_len
            &&& abs_start == chunks_base + spec_chunk_rel_start(orig, drop_c)
            &&& abs_end == chunks_base + spec_chunk_rel_end(orig, old_len - chunks_base, old_cc, drop_c)
            &&& spec_chunk_cum(orig, old_count, old_cc, drop_c) - spec_chunk_prev_cum(orig, drop_c) == 1
            &&& new_len == old_len - 8 - old_chunk_len
            &&& new_base <= new_len <= u32::MAX
            &&& le_word(after, 0) == old_count - 1
            &&& le_word(after, 4) == old_cc - 1
            &&& forall|k: int| 0 <= k < drop_c && k < old_cc - 2 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < drop_c && k < old_cc - 2 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& forall|k: int| drop_c <= k < old_cc - 2 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k + 1) - 1
            &&& forall|k: int| drop_c <= k < old_cc - 2 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k + 1) - old_chunk_len
            &&& after.subrange(new_base, abs_start - 8) == orig.subrange(chunks_base, abs_start)
            &&& after.subrange(abs_start - 8, new_len) == orig.subrange(abs_end, old_len)
        }),
    ensures
        ({
            let b = orig.subrange(0, old_len);
            let a = after.subrange(0, new_len);
            let g = spec_chunk_prev_cum(b, drop_c);
            &&& chunked_list_valid(a, max_chunk_items)
            &&& 0 <= g < spec_chunked_list_items(b).len()
            &&& spec_chunked_list_items(a) == spec_chunked_list_items(b).remove(g)
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let old_count = le_word(orig, 0);
    let old_cc = le_word(orig, 4);
    let new_base = chunks_base - 8;
    let old_total = old_len - chunks_base;
    let new_total = new_len - new_base;
    let old_chunk_len = abs_end - abs_start;
    let rs_d = abs_start - chunks_base;
    let re_d = abs_end - chunks_base;
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    if drop_c > 0 {
        word_subrange(orig, 0, old_len, 8 + (drop_c - 1) * 8);
        word_subrange(orig, 0, old_len, 8 + (drop_c - 1) * 8 + 4);
    }
    if drop_c < old_cc - 1 {
        word_subrange(orig, 0, old_len, 8 + drop_c * 8);
        word_subrange(orig, 0, old_len, 8 + drop_c * 8 + 4);
    }
    assert(chunk_entry_valid(b, old_count, old_cc, chunks_base, old_total, max_chunk_items, drop_c));
    assert(a.subrange(new_base, abs_start - 8) == b.subrange(chunks_base, abs_start)) by {
        assert(a.subrange(new_base, abs_start - 8) =~= after.subrange(new_base, abs_start - 8));
        assert(b.subrange(chunks_base, abs_start) =~= orig.subrange(chunks_base, abs_start));
    };
    assert(a.subrange(abs_start - 8, new_len) == b.subrange(abs_end, old_len)) by {
        assert(a.subrange(abs_start - 8, new_len) =~= after.subrange(abs_start - 8, new_len));
        assert(b.subrange(abs_end, old_len) =~= orig.subrange(abs_end, old_len));
    };

    assert forall|k: int| 0 <= k < drop_c && k < old_cc - 2 implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < drop_c && k < old_cc - 2 implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    assert forall|k: int| drop_c <= k < old_cc - 2 implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k + 1) - 1
    by {
        word_subrange(orig, 0, old_len, 8 + (k + 1) * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k + 1) - 1);
    };
    assert forall|k: int| drop_c <= k < old_cc - 2 implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k + 1) - old_chunk_len
    by {
        word_subrange(orig, 0, old_len, 8 + (k + 1) * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k + 1) - old_chunk_len);
    };

    assert forall|k: int| 0 <= k < drop_c implies {
        let rs1 = #[trigger] spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let rs2 = spec_chunk_rel_start(a, k);
        let re2 = spec_chunk_rel_end(a, new_total, old_cc - 1, k);
        &&& chunk_entry_valid(a, old_count - 1, old_cc - 1, new_base, new_total, max_chunk_items, k)
        &&& spec_chunk_items(a, new_base + rs2, new_base + re2)
            == spec_chunk_items(b, chunks_base + rs1, chunks_base + re1)
    } by {
        assert(chunk_entry_valid(b, old_count, old_cc, chunks_base, old_total, max_chunk_items, k));
        if k > 0 { lemma_outer_rel_end_mono(b, max_chunk_items, 0, k); }
        lemma_outer_rel_end_mono(b, max_chunk_items, k, drop_c);
        let rs1 = spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let rs2 = spec_chunk_rel_start(a, k);
        let re2 = spec_chunk_rel_end(a, new_total, old_cc - 1, k);
        let n_k = spec_chunk_cum(b, old_count, old_cc, k) - spec_chunk_prev_cum(b, k);
        if k == old_cc - 2 {
            assert(drop_c == old_cc - 1);
            assert(re1 == rs_d && rs_d == new_total);
            assert(spec_chunk_cum(b, old_count, old_cc, k) == old_count - 1);
        } else if drop_c == old_cc - 1 {
            lemma_outer_rel_end_mono(b, max_chunk_items, k, drop_c - 1);
            assert(chunk_entry_valid(b, old_count, old_cc, chunks_base, old_total, max_chunk_items, drop_c - 1));
        }
        assert(rs2 == rs1 && re2 == re1);
        assert(spec_chunk_cum(a, old_count - 1, old_cc - 1, k) - spec_chunk_prev_cum(a, k) == n_k);
        lemma_subrange_eq_in_window(a, b, new_base, chunks_base, rs_d, rs1, re1 - rs1);
        lemma_chunk_frame(b, a, chunks_base + rs1, chunks_base + re1, new_base + rs1, new_base + re1, n_k, max_chunk_items);
    };
    assert forall|k: int| drop_c < k < old_cc implies {
        let rs1 = #[trigger] spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let rs2 = spec_chunk_rel_start(a, k - 1);
        let re2 = spec_chunk_rel_end(a, new_total, old_cc - 1, k - 1);
        &&& chunk_entry_valid(a, old_count - 1, old_cc - 1, new_base, new_total, max_chunk_items, k - 1)
        &&& spec_chunk_items(a, new_base + rs2, new_base + re2)
            == spec_chunk_items(b, chunks_base + rs1, chunks_base + re1)
    } by {
        assert(chunk_entry_valid(b, old_count, old_cc, chunks_base, old_total, max_chunk_items, k));
        lemma_outer_rel_end_mono(b, max_chunk_items, drop_c, k);
        let rs1 = spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let n_k = spec_chunk_cum(b, old_count, old_cc, k) - spec_chunk_prev_cum(b, k);
        lemma_subrange_eq_in_window(
            a, b, abs_start - 8, abs_end, old_total - re_d, rs1 - re_d, re1 - rs1,
        );
        lemma_chunk_frame(
            b, a, chunks_base + rs1, chunks_base + re1,
            new_base + (rs1 - old_chunk_len), new_base + (re1 - old_chunk_len), n_k, max_chunk_items,
        );
    };
    assert(chunked_list_valid(a, max_chunk_items)) by {
        assert forall|c: int| 0 <= c < old_cc - 1 implies
            #[trigger] chunk_entry_valid(a, old_count - 1, old_cc - 1, new_base, new_total, max_chunk_items, c)
        by {
            if c < drop_c {
                let _ = spec_chunk_rel_start(b, c);
            } else {
                let _ = spec_chunk_rel_start(b, c + 1);
            }
        };
    };

    reveal(spec_chunked_list_items);
    lemma_chunks_concat_drop_one(b, a, old_cc, chunks_base, old_total, new_base, new_total, drop_c, 0);
    lemma_chunks_concat_len(b, max_chunk_items, 0);
    lemma_chunks_concat_len(b, max_chunk_items, drop_c);
    lemma_chunks_concat_len(b, max_chunk_items, drop_c + 1);
    lemma_chunk_items_len(b, abs_start, abs_end, 1, max_chunk_items);
    let old_all = spec_chunked_list_items(b);
    let new_all = spec_chunked_list_items(a);
    let prev_cum = spec_chunk_prev_cum(b, drop_c);
    let drop_items = spec_chunk_items(b, abs_start, abs_end);
    let tail = spec_chunks_concat(b, old_cc, chunks_base, old_total, drop_c + 1);
    assert(drop_items.remove(0) =~= Seq::<Seq<u8>>::empty());
    lemma_concat_remove_item(old_all, new_all, old_all.take(prev_cum), drop_items, tail, 0);
}

/// Bridges full-buffer byte facts from `remove_chunk_item` Case 3 (`n >= 2`) onto active subranges
/// and proves `chunked_list_valid` + `spec_chunked_list_items(new) == old.remove(g)`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_remove_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    max_chunk_items: u16,
    chunk_idx: int,
    local_idx: int,
    chunks_base: int,
    abs_start: int,
    old_end: int,
    new_end: int,
    n: int,
    old_wide: bool,
    new_wide: bool,
    item_s: int,
    item_e: int,
)
    requires
        8 <= old_len <= orig.len(),
        8 <= new_len <= after.len(),
        chunked_list_valid(orig.subrange(0, old_len), max_chunk_items),
        le_word(orig, 0) >= 2,
        ({
            let chunk_count = le_word(orig, 4);
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let new_dir = spec_chunk_dir_bytes(n - 1, new_wide);
            let old_payload = (old_end - abs_start) - old_dir;
            let item_len = item_e - item_s;
            let new_payload = old_payload - item_len;
            let len_delta = (new_dir + new_payload) - (old_dir + old_payload);
            &&& 0 <= chunk_idx < chunk_count
            &&& 2 <= n <= max_chunk_items as int
            &&& 0 <= local_idx < n
            &&& chunks_base == 8 + (chunk_count - 1) * 8
            &&& 8 <= chunks_base <= abs_start < old_end <= old_len
            &&& abs_start == chunks_base + spec_chunk_rel_start(orig, chunk_idx)
            &&& old_end == chunks_base + spec_chunk_rel_end(orig, old_len - chunks_base, chunk_count, chunk_idx)
            &&& new_len == old_len + len_delta
            &&& new_end == old_end + len_delta
            &&& chunks_base <= new_len <= u32::MAX
            &&& abs_start < new_end <= new_len
            &&& old_dir <= old_end - abs_start
            &&& item_s == spec_item_rel_start(orig, abs_start, old_wide, local_idx)
            &&& item_e == spec_item_rel_end(orig, abs_start, old_wide, n, old_payload, local_idx)
            &&& 0 <= item_s <= item_e <= old_payload
            &&& new_wide == (new_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& le_u16(orig, abs_start) == (if old_wide { 32768 + n } else { n })
            &&& le_u16(after, abs_start) == (if new_wide { 32768 + (n - 1) } else { n - 1 })
            &&& le_word(after, 0) == le_word(orig, 0) - 1
            &&& le_word(after, 4) == chunk_count
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < chunk_idx ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k) - 1
            &&& forall|k: int| chunk_idx <= k < chunk_count - 1 ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k) + len_delta
            &&& spec_end_eq_removed(orig, after, abs_start, old_wide, new_wide, n, local_idx, item_len)
            &&& after.subrange(chunks_base, abs_start) == orig.subrange(chunks_base, abs_start)
            &&& after.subrange(abs_start + new_dir, abs_start + new_dir + item_s)
                == orig.subrange(abs_start + old_dir, abs_start + old_dir + item_s)
            &&& after.subrange(abs_start + new_dir + item_s, new_len)
                == orig.subrange(abs_start + old_dir + item_e, old_len)
        }),
    ensures
        ({
            let b = orig.subrange(0, old_len);
            let a = after.subrange(0, new_len);
            let g = spec_chunk_prev_cum(b, chunk_idx) + local_idx;
            &&& chunked_list_valid(a, max_chunk_items)
            &&& 0 <= g < spec_chunked_list_items(b).len()
            &&& spec_chunked_list_items(a) == spec_chunked_list_items(b).remove(g)
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(spec_end_eq_removed);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let chunk_count = le_word(orig, 4);
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let new_dir = spec_chunk_dir_bytes(n - 1, new_wide);
    let old_payload = (old_end - abs_start) - old_dir;
    let item_len = item_e - item_s;
    let new_payload = old_payload - item_len;
    let len_delta = (new_dir + new_payload) - (old_dir + old_payload);
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(orig, 0, old_len, abs_start);
    u16_subrange(after, 0, new_len, abs_start);
    assert(le_word(b, 0) <= u32::MAX) by { reveal(le_word); };

    if chunk_idx > 0 {
        word_subrange(orig, 0, old_len, 8 + (chunk_idx - 1) * 8 + 4);
        assert(spec_outer_end(b, chunk_idx - 1) == spec_outer_end(orig, chunk_idx - 1));
    }
    if chunk_idx < chunk_count - 1 {
        word_subrange(orig, 0, old_len, 8 + chunk_idx * 8 + 4);
        assert(spec_outer_end(b, chunk_idx) == spec_outer_end(orig, chunk_idx));
    }
    assert(chunk_entry_valid(b, le_word(b, 0), chunk_count, chunks_base, old_len - chunks_base, max_chunk_items, chunk_idx));
    assert(n == spec_chunk_cum(b, le_word(b, 0), chunk_count, chunk_idx) - spec_chunk_prev_cum(b, chunk_idx)) by {
        reveal(chunk_valid);
    };

    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < chunk_idx implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k) - 1
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k) - 1);
    };
    assert forall|k: int| chunk_idx <= k < chunk_count - 1 implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k) + len_delta
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k) + len_delta);
    };

    assert(spec_end_eq_removed(b, a, abs_start, old_wide, new_wide, n, local_idx, item_len)) by {
        reveal(spec_end_eq_removed);
        assert forall|j: int| 0 <= j < n - 2 implies
            #[trigger] spec_inner_end(a, abs_start, new_wide, j) == (
                if j < local_idx { spec_inner_end(b, abs_start, old_wide, j) }
                else { spec_inner_end(b, abs_start, old_wide, j + 1) - item_len }
            )
        by {
            if new_wide { word_subrange(after, 0, new_len, abs_start + 2 + j * 4); }
            else { u16_subrange(after, 0, new_len, abs_start + 2 + j * 2); }
            if j < local_idx {
                if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + j * 4); }
                else { u16_subrange(orig, 0, old_len, abs_start + 2 + j * 2); }
            } else {
                if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + (j + 1) * 4); }
                else { u16_subrange(orig, 0, old_len, abs_start + 2 + (j + 1) * 2); }
            }
            lemma_end_eq_removed_at(orig, after, abs_start, old_wide, new_wide, n, local_idx, item_len, j);
        };
    };
    if local_idx > 0 {
        if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + (local_idx - 1) * 4); }
        else { u16_subrange(orig, 0, old_len, abs_start + 2 + (local_idx - 1) * 2); }
    }
    if local_idx + 1 < n {
        if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + local_idx * 4); }
        else { u16_subrange(orig, 0, old_len, abs_start + 2 + local_idx * 2); }
    }
    assert(a.subrange(abs_start + new_dir, abs_start + new_dir + item_s)
        == b.subrange(abs_start + old_dir, abs_start + old_dir + item_s)) by {
        assert(a.subrange(abs_start + new_dir, abs_start + new_dir + item_s)
            =~= after.subrange(abs_start + new_dir, abs_start + new_dir + item_s));
        assert(b.subrange(abs_start + old_dir, abs_start + old_dir + item_s)
            =~= orig.subrange(abs_start + old_dir, abs_start + old_dir + item_s));
    };
    assert(a.subrange(abs_start + new_dir + item_s, new_end)
        == b.subrange(abs_start + old_dir + item_e, old_end)) by {
        lemma_subrange_eq_in_window(
            after, orig,
            abs_start + new_dir + item_s,
            abs_start + old_dir + item_e,
            old_len - (abs_start + old_dir + item_e),
            0,
            old_payload - item_e,
        );
        assert(a.subrange(abs_start + new_dir + item_s, new_end)
            =~= after.subrange(abs_start + new_dir + item_s, new_end));
        assert(b.subrange(abs_start + old_dir + item_e, old_end)
            =~= orig.subrange(abs_start + old_dir + item_e, old_end));
    };
    lemma_chunk_remove_items(
        b, a, abs_start, old_end, new_end, n, old_wide, new_wide, local_idx, item_s, item_e, max_chunk_items,
    );

    assert(a.subrange(chunks_base, abs_start) == b.subrange(chunks_base, abs_start)) by {
        assert(a.subrange(chunks_base, abs_start) =~= after.subrange(chunks_base, abs_start));
        assert(b.subrange(chunks_base, abs_start) =~= orig.subrange(chunks_base, abs_start));
    };
    assert(a.subrange(new_end, new_len) == b.subrange(old_end, old_len)) by {
        lemma_subrange_eq_in_window(
            after, orig,
            abs_start + new_dir + item_s,
            abs_start + old_dir + item_e,
            old_len - (abs_start + old_dir + item_e),
            old_payload - item_e,
            old_len - old_end,
        );
        assert(a.subrange(new_end, new_len) =~= after.subrange(new_end, new_len));
        assert(b.subrange(old_end, old_len) =~= orig.subrange(old_end, old_len));
    };
    lemma_chunked_list_replace_chunk(b, a, max_chunk_items, chunk_idx, -1, len_delta);

    let prev_cum = spec_chunk_prev_cum(b, chunk_idx);
    let old_all = spec_chunked_list_items(b);
    let new_all = spec_chunked_list_items(a);
    let old_c = spec_chunk_items(b, abs_start, old_end);
    let tail = spec_chunks_concat(b, chunk_count, chunks_base, old_len - chunks_base, chunk_idx + 1);
    lemma_concat_remove_item(old_all, new_all, old_all.take(prev_cum), old_c, tail, local_idx);
}

/// Concatenation framing for inserting one new 1-item chunk at `ins_c` (`0 <= ins_c < old_cc`, `new_cc = old_cc + 1`).
proof fn lemma_chunks_concat_insert_one(
    before: Seq<u8>,
    after: Seq<u8>,
    old_cc: int,
    old_base: int,
    old_total: int,
    new_base: int,
    new_total: int,
    ins_c: int,
    c: int,
)
    requires
        1 <= old_cc,
        0 <= ins_c < old_cc,
        0 <= c <= old_cc,
        forall|k: int| c <= k < ins_c ==> {
            let rs1 = #[trigger] spec_chunk_rel_start(before, k);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, k);
            let rs2 = spec_chunk_rel_start(after, k);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, k);
            spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1)
        },
        forall|k: int| c <= k < old_cc && k >= ins_c ==> {
            let rs1 = #[trigger] spec_chunk_rel_start(before, k);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, k);
            let rs2 = spec_chunk_rel_start(after, k + 1);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, k + 1);
            spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1)
        },
    ensures
        c >= ins_c ==>
            spec_chunks_concat(after, old_cc + 1, new_base, new_total, c + 1)
                == spec_chunks_concat(before, old_cc, old_base, old_total, c),
        c <= ins_c ==> {
            let rs_i = spec_chunk_rel_start(after, ins_c);
            let re_i = spec_chunk_rel_end(after, new_total, old_cc + 1, ins_c);
            let ins_items = spec_chunk_items(after, new_base + rs_i, new_base + re_i);
            let tail_old = spec_chunks_concat(before, old_cc, old_base, old_total, ins_c);
            let b_cur = spec_chunks_concat(before, old_cc, old_base, old_total, c);
            let a_cur = spec_chunks_concat(after, old_cc + 1, new_base, new_total, c);
            let pre_len = b_cur.len() - tail_old.len();
            &&& pre_len >= 0
            &&& b_cur == b_cur.take(pre_len) + tail_old
            &&& a_cur == b_cur.take(pre_len) + ins_items + tail_old
        },
    decreases old_cc - c,
{
    if c < old_cc {
        lemma_chunks_concat_insert_one(before, after, old_cc, old_base, old_total, new_base, new_total, ins_c, c + 1);
        if c < ins_c {
            let rs1 = spec_chunk_rel_start(before, c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, c);
            let rs2 = spec_chunk_rel_start(after, c);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, c);
            let head = spec_chunk_items(before, old_base + rs1, old_base + re1);
            assert(spec_chunk_items(after, new_base + rs2, new_base + re2) == head);
            let b_next = spec_chunks_concat(before, old_cc, old_base, old_total, c + 1);
            let b_cur = spec_chunks_concat(before, old_cc, old_base, old_total, c);
            let a_cur = spec_chunks_concat(after, old_cc + 1, new_base, new_total, c);
            let rs_i = spec_chunk_rel_start(after, ins_c);
            let re_i = spec_chunk_rel_end(after, new_total, old_cc + 1, ins_c);
            let ins_items = spec_chunk_items(after, new_base + rs_i, new_base + re_i);
            let tail_old = spec_chunks_concat(before, old_cc, old_base, old_total, ins_c);
            let sub_pre = b_next.len() - tail_old.len();
            assert(b_cur.take(head.len() + sub_pre) =~= head + b_next.take(sub_pre));
            assert(b_cur =~= (head + b_next.take(sub_pre)) + tail_old);
            assert(a_cur =~= (head + b_next.take(sub_pre)) + ins_items + tail_old);
        } else if c == ins_c {
            let b_cur = spec_chunks_concat(before, old_cc, old_base, old_total, c);
            let a_cur = spec_chunks_concat(after, old_cc + 1, new_base, new_total, c);
            let rs1 = spec_chunk_rel_start(before, c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, c);
            let rs2 = spec_chunk_rel_start(after, c + 1);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, c + 1);
            assert(spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1));
            assert(b_cur.take(0) =~= Seq::empty());
            assert(b_cur =~= Seq::empty() + b_cur);
            assert(a_cur =~= Seq::empty() + a_cur);
        } else {
            let rs1 = spec_chunk_rel_start(before, c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, c);
            let rs2 = spec_chunk_rel_start(after, c + 1);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, c + 1);
            assert(spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1));
        }
    }
}

/// Bridges full-buffer byte facts from `reserve_insert_solo_chunk` (`0 <= ins_c < old_cc`)
/// to `chunked_list_valid` + `spec_chunked_list_items(new) == old.take(g) + seq![slot] + old.skip(g)`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_insert_solo_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    max_chunk_items: u16,
    ins_c: int,
    chunks_base: int,
    abs_insert: int,
    item_len: int,
)
    requires
        8 <= old_len <= orig.len(),
        0 <= item_len,
        chunked_list_valid(orig.subrange(0, old_len), max_chunk_items),
        le_word(orig, 0) > 0,
        le_word(orig, 0) < u32::MAX,
        le_word(orig, 4) < u32::MAX,
        ({
            let old_count = le_word(orig, 0);
            let old_cc = le_word(orig, 4);
            let new_chunk_len = 2 + item_len;
            let total_grow = 8 + new_chunk_len;
            let new_base = chunks_base + 8;
            let ins_rel = abs_insert - chunks_base;
            let ins_prev_cum = spec_chunk_prev_cum(orig, ins_c);
            &&& 0 <= ins_c < old_cc
            &&& chunks_base == 8 + (old_cc - 1) * 8
            &&& 8 <= chunks_base <= abs_insert < old_len
            &&& ins_rel == spec_chunk_rel_start(orig, ins_c)
            &&& new_len == old_len + total_grow
            &&& new_len <= after.len()
            &&& new_len <= u32::MAX
            &&& le_word(after, 0) == old_count + 1
            &&& le_word(after, 4) == old_cc + 1
            &&& forall|k: int| 0 <= k < ins_c ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < ins_c ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& spec_outer_cum(after, ins_c) == ins_prev_cum + 1
            &&& spec_outer_end(after, ins_c) == ins_rel + new_chunk_len
            &&& forall|k: int| ins_c + 1 <= k < old_cc ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k - 1) + 1
            &&& forall|k: int| ins_c + 1 <= k < old_cc ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k - 1) + new_chunk_len
            &&& le_u16(after, abs_insert + 8)
                == (if item_len > NARROW_PAYLOAD_LIMIT as int { 32769int } else { 1int })
            &&& after.subrange(new_base, abs_insert + 8) == orig.subrange(chunks_base, abs_insert)
            &&& after.subrange(abs_insert + total_grow, new_len) == orig.subrange(abs_insert, old_len)
        }),
    ensures
        ({
            let b = orig.subrange(0, old_len);
            let a = after.subrange(0, new_len);
            let g = spec_chunk_prev_cum(b, ins_c);
            let slot = after.subrange(abs_insert + 10, abs_insert + 10 + item_len);
            &&& chunked_list_valid(a, max_chunk_items)
            &&& 0 <= g <= spec_chunked_list_items(b).len()
            &&& spec_chunked_list_items(a)
                == spec_chunked_list_items(b).take(g) + seq![slot] + spec_chunked_list_items(b).skip(g)
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let old_count = le_word(orig, 0);
    let old_cc = le_word(orig, 4);
    let new_chunk_len = 2 + item_len;
    let total_grow = 8 + new_chunk_len;
    let new_base = chunks_base + 8;
    let old_total = old_len - chunks_base;
    let new_total = new_len - new_base;
    let ins_rel = abs_insert - chunks_base;
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(after, 0, new_len, abs_insert + 8);
    if ins_c > 0 {
        word_subrange(orig, 0, old_len, 8 + (ins_c - 1) * 8);
        word_subrange(orig, 0, old_len, 8 + (ins_c - 1) * 8 + 4);
    }
    word_subrange(after, 0, new_len, 8 + ins_c * 8);
    word_subrange(after, 0, new_len, 8 + ins_c * 8 + 4);
    assert(chunk_entry_valid(b, old_count, old_cc, chunks_base, old_total, max_chunk_items, ins_c));

    assert forall|k: int| 0 <= k < ins_c implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < ins_c implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    assert forall|k: int| ins_c + 1 <= k < old_cc implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k - 1) + 1
    by {
        word_subrange(orig, 0, old_len, 8 + (k - 1) * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k - 1) + 1);
    };
    assert forall|k: int| ins_c + 1 <= k < old_cc implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k - 1) + new_chunk_len
    by {
        word_subrange(orig, 0, old_len, 8 + (k - 1) * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k - 1) + new_chunk_len);
    };

    assert(a.subrange(new_base, abs_insert + 8) == b.subrange(chunks_base, abs_insert)) by {
        assert(a.subrange(new_base, abs_insert + 8) =~= after.subrange(new_base, abs_insert + 8));
        assert(b.subrange(chunks_base, abs_insert) =~= orig.subrange(chunks_base, abs_insert));
    };
    assert(a.subrange(abs_insert + total_grow, new_len) == b.subrange(abs_insert, old_len)) by {
        assert(a.subrange(abs_insert + total_grow, new_len) =~= after.subrange(abs_insert + total_grow, new_len));
        assert(b.subrange(abs_insert, old_len) =~= orig.subrange(abs_insert, old_len));
    };

    assert forall|k: int| 0 <= k < ins_c implies {
        let rs1 = #[trigger] spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let rs2 = spec_chunk_rel_start(a, k);
        let re2 = spec_chunk_rel_end(a, new_total, old_cc + 1, k);
        &&& chunk_entry_valid(a, old_count + 1, old_cc + 1, new_base, new_total, max_chunk_items, k)
        &&& spec_chunk_items(a, new_base + rs2, new_base + re2)
            == spec_chunk_items(b, chunks_base + rs1, chunks_base + re1)
    } by {
        assert(chunk_entry_valid(b, old_count, old_cc, chunks_base, old_total, max_chunk_items, k));
        if k > 0 { lemma_outer_rel_end_mono(b, max_chunk_items, 0, k); }
        lemma_outer_rel_end_mono(b, max_chunk_items, k, ins_c);
        let rs1 = spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let n_k = spec_chunk_cum(b, old_count, old_cc, k) - spec_chunk_prev_cum(b, k);
        lemma_subrange_eq_in_window(a, b, new_base, chunks_base, ins_rel, rs1, re1 - rs1);
        lemma_chunk_frame(b, a, chunks_base + rs1, chunks_base + re1, new_base + rs1, new_base + re1, n_k, max_chunk_items);
    };
    assert forall|k: int| ins_c <= k < old_cc implies {
        let rs1 = #[trigger] spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let rs2 = spec_chunk_rel_start(a, k + 1);
        let re2 = spec_chunk_rel_end(a, new_total, old_cc + 1, k + 1);
        &&& chunk_entry_valid(a, old_count + 1, old_cc + 1, new_base, new_total, max_chunk_items, k + 1)
        &&& spec_chunk_items(a, new_base + rs2, new_base + re2)
            == spec_chunk_items(b, chunks_base + rs1, chunks_base + re1)
    } by {
        assert(chunk_entry_valid(b, old_count, old_cc, chunks_base, old_total, max_chunk_items, k));
        if k > ins_c { lemma_outer_rel_end_mono(b, max_chunk_items, ins_c, k); }
        let rs1 = spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let n_k = spec_chunk_cum(b, old_count, old_cc, k) - spec_chunk_prev_cum(b, k);
        lemma_subrange_eq_in_window(
            a, b, abs_insert + total_grow, abs_insert, old_total - ins_rel, rs1 - ins_rel, re1 - rs1,
        );
        lemma_chunk_frame(
            b, a, chunks_base + rs1, chunks_base + re1,
            new_base + rs1 + new_chunk_len, new_base + re1 + new_chunk_len, n_k, max_chunk_items,
        );
    };
    assert(chunk_valid(a, abs_insert + 8, abs_insert + total_grow, 1, max_chunk_items)) by {
        reveal(chunk_valid);
    };
    assert(chunk_entry_valid(a, old_count + 1, old_cc + 1, new_base, new_total, max_chunk_items, ins_c));
    assert(chunked_list_valid(a, max_chunk_items)) by {
        assert forall|c: int| 0 <= c < old_cc + 1 implies
            #[trigger] chunk_entry_valid(a, old_count + 1, old_cc + 1, new_base, new_total, max_chunk_items, c)
        by {
            if c < ins_c { let _ = spec_chunk_rel_start(b, c); }
            else if c > ins_c { let _ = spec_chunk_rel_start(b, c - 1); }
        };
    };

    reveal(spec_chunked_list_items);
    lemma_chunks_concat_insert_one(b, a, old_cc, chunks_base, old_total, new_base, new_total, ins_c, 0);
    lemma_chunks_concat_len(b, max_chunk_items, 0);
    lemma_chunks_concat_len(b, max_chunk_items, ins_c);
    let slot = after.subrange(abs_insert + 10, abs_insert + 10 + item_len);
    let ins_items = spec_chunk_items(a, abs_insert + 8, abs_insert + total_grow);
    assert(ins_items =~= seq![slot]) by {
        reveal(spec_chunk_items);
        assert(ins_items.len() == 1 && ins_items[0] =~= slot);
    };
    let old_all = spec_chunked_list_items(b);
    let new_all = spec_chunked_list_items(a);
    let g = spec_chunk_prev_cum(b, ins_c);
    let tail_old = spec_chunks_concat(b, old_cc, chunks_base, old_total, ins_c);
    assert(old_all.skip(g) =~= tail_old);
    assert(new_all =~= old_all.take(g) + seq![slot] + old_all.skip(g));
}

/// Single-chunk split theorem: splitting one valid chunk of `n >= 2` items at `left_n = n / 2`
/// produces two canonically valid chunks whose items concatenate to the original chunk's items.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub proof fn lemma_chunk_split_items(
    before: Seq<u8>,
    after: Seq<u8>,
    old_start: int,
    old_end: int,
    left_start: int,
    left_end: int,
    right_start: int,
    right_end: int,
    n: int,
    left_n: int,
    old_wide: bool,
    left_wide: bool,
    right_wide: bool,
    split_off: int,
    max_chunk_items: u16,
)
    requires
        2 <= n <= max_chunk_items as int,
        max_chunk_items <= CHUNK_COUNT_MASK,
        1 <= left_n < n,
        chunk_valid(before, old_start, old_end, n, max_chunk_items),
        0 <= left_start < left_end <= right_start < right_end <= after.len(),
        ({
            let right_n = n - left_n;
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let old_payload = (old_end - old_start) - old_dir;
            let left_dir = spec_chunk_dir_bytes(left_n, left_wide);
            let right_dir = spec_chunk_dir_bytes(right_n, right_wide);
            let right_payload = old_payload - split_off;
            &&& le_u16(before, old_start) == (if old_wide { 32768 + n } else { n })
            &&& split_off == spec_inner_end(before, old_start, old_wide, left_n - 1)
            &&& 0 <= split_off <= old_payload
            &&& left_wide == (split_off > NARROW_PAYLOAD_LIMIT as int)
            &&& right_wide == (right_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& left_end - left_start == left_dir + split_off
            &&& right_end - right_start == right_dir + right_payload
            &&& le_u16(after, left_start) == (if left_wide { 32768 + left_n } else { left_n })
            &&& le_u16(after, right_start) == (if right_wide { 32768 + right_n } else { right_n })
            &&& forall|j: int| 0 <= j < left_n - 1 ==>
                #[trigger] spec_inner_end(after, left_start, left_wide, j)
                    == spec_inner_end(before, old_start, old_wide, j)
            &&& forall|j: int| 0 <= j < right_n - 1 ==>
                #[trigger] spec_inner_end(after, right_start, right_wide, j)
                    == spec_inner_end(before, old_start, old_wide, left_n + j) - split_off
            &&& after.subrange(left_start + left_dir, left_end)
                == before.subrange(old_start + old_dir, old_start + old_dir + split_off)
            &&& after.subrange(right_start + right_dir, right_end)
                == before.subrange(old_start + old_dir + split_off, old_end)
        }),
    ensures
        chunk_valid(after, left_start, left_end, left_n, max_chunk_items),
        chunk_valid(after, right_start, right_end, n - left_n, max_chunk_items),
        spec_chunk_items(after, left_start, left_end)
            + spec_chunk_items(after, right_start, right_end)
            == spec_chunk_items(before, old_start, old_end),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    let right_n = n - left_n;
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let old_payload = (old_end - old_start) - old_dir;
    let left_dir = spec_chunk_dir_bytes(left_n, left_wide);
    let right_dir = spec_chunk_dir_bytes(right_n, right_wide);
    let right_payload = old_payload - split_off;
    assert(0 <= old_start < old_end <= before.len() && old_dir <= old_end - old_start) by {
        reveal(chunk_valid);
    };

    assert(chunk_valid(after, left_start, left_end, left_n, max_chunk_items)) by {
        assert forall|j: int| 0 <= j < left_n - 1 implies {
            let cur = #[trigger] spec_inner_end(after, left_start, left_wide, j);
            &&& 0 <= cur <= split_off
            &&& (j == 0 || spec_inner_end(after, left_start, left_wide, j - 1) <= cur)
        } by {
            lemma_valid_chunk_end(before, old_start, old_end, n, old_wide, max_chunk_items, j);
            lemma_valid_chunk_end_mono(before, old_start, old_end, n, old_wide, max_chunk_items, j, left_n - 1);
        };
        lemma_build_chunk_valid(after, left_start, left_end, left_n, left_wide, max_chunk_items);
    };
    assert(chunk_valid(after, right_start, right_end, right_n, max_chunk_items)) by {
        assert forall|j: int| 0 <= j < right_n - 1 implies {
            let cur = #[trigger] spec_inner_end(after, right_start, right_wide, j);
            &&& 0 <= cur <= right_payload
            &&& (j == 0 || spec_inner_end(after, right_start, right_wide, j - 1) <= cur)
        } by {
            lemma_valid_chunk_end(before, old_start, old_end, n, old_wide, max_chunk_items, left_n + j);
            lemma_valid_chunk_end_mono(before, old_start, old_end, n, old_wide, max_chunk_items, left_n - 1, left_n + j);
        };
        lemma_build_chunk_valid(after, right_start, right_end, right_n, right_wide, max_chunk_items);
    };

    lemma_chunk_items_len(before, old_start, old_end, n, max_chunk_items);
    lemma_chunk_items_len(after, left_start, left_end, left_n, max_chunk_items);
    lemma_chunk_items_len(after, right_start, right_end, right_n, max_chunk_items);
    let old_items = spec_chunk_items(before, old_start, old_end);
    let l_items = spec_chunk_items(after, left_start, left_end);
    let r_items = spec_chunk_items(after, right_start, right_end);
    let comb = l_items + r_items;
    assert(comb.len() == old_items.len());
    assert forall|i: int| 0 <= i < n implies #[trigger] comb[i] == old_items[i] by {
        lemma_chunk_items_index(before, old_start, old_end, n, old_wide, max_chunk_items, i);
        let is_old = spec_item_rel_start(before, old_start, old_wide, i);
        let ie_old = spec_item_rel_end(before, old_start, old_wide, n, old_payload, i);
        if i < left_n {
            lemma_chunk_items_index(after, left_start, left_end, left_n, left_wide, max_chunk_items, i);
            if i < left_n - 1 {
                lemma_valid_chunk_end_mono(before, old_start, old_end, n, old_wide, max_chunk_items, i, left_n - 1);
            }
            lemma_subrange_eq_in_window(
                after, before, left_start + left_dir, old_start + old_dir, split_off, is_old, ie_old - is_old,
            );
        } else {
            let ri = i - left_n;
            lemma_chunk_items_index(after, right_start, right_end, right_n, right_wide, max_chunk_items, ri);
            if ri > 0 {
                lemma_valid_chunk_end_mono(before, old_start, old_end, n, old_wide, max_chunk_items, left_n - 1, i - 1);
            }
            lemma_subrange_eq_in_window(
                after, before,
                right_start + right_dir, old_start + old_dir + split_off,
                right_payload, is_old - split_off, ie_old - is_old,
            );
        }
    };
    assert(comb =~= old_items);
}

/// Concatenation framing for splitting chunk `split_c` into two adjacent chunks (`split_c`, `split_c + 1`)
/// whose items concatenate identically to the original chunk's items.
proof fn lemma_chunks_concat_split_one(
    before: Seq<u8>,
    after: Seq<u8>,
    old_cc: int,
    old_base: int,
    old_total: int,
    new_base: int,
    new_total: int,
    split_c: int,
    c: int,
)
    requires
        1 <= old_cc,
        0 <= split_c < old_cc,
        0 <= c <= old_cc,
        forall|k: int| c <= k < split_c ==> {
            let rs1 = #[trigger] spec_chunk_rel_start(before, k);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, k);
            let rs2 = spec_chunk_rel_start(after, k);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, k);
            spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1)
        },
        ({
            let rs1 = spec_chunk_rel_start(before, split_c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, split_c);
            let rs_l = spec_chunk_rel_start(after, split_c);
            let re_l = spec_chunk_rel_end(after, new_total, old_cc + 1, split_c);
            let rs_r = spec_chunk_rel_start(after, split_c + 1);
            let re_r = spec_chunk_rel_end(after, new_total, old_cc + 1, split_c + 1);
            spec_chunk_items(after, new_base + rs_l, new_base + re_l)
                + spec_chunk_items(after, new_base + rs_r, new_base + re_r)
                == spec_chunk_items(before, old_base + rs1, old_base + re1)
        }),
        forall|k: int| c <= k < old_cc && k > split_c ==> {
            let rs1 = #[trigger] spec_chunk_rel_start(before, k);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, k);
            let rs2 = spec_chunk_rel_start(after, k + 1);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, k + 1);
            spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1)
        },
    ensures
        c > split_c ==>
            spec_chunks_concat(after, old_cc + 1, new_base, new_total, c + 1)
                == spec_chunks_concat(before, old_cc, old_base, old_total, c),
        c <= split_c ==>
            spec_chunks_concat(after, old_cc + 1, new_base, new_total, c)
                == spec_chunks_concat(before, old_cc, old_base, old_total, c),
    decreases old_cc - c,
{
    if c < old_cc {
        lemma_chunks_concat_split_one(before, after, old_cc, old_base, old_total, new_base, new_total, split_c, c + 1);
        if c < split_c {
            let rs1 = spec_chunk_rel_start(before, c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, c);
            let rs2 = spec_chunk_rel_start(after, c);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, c);
            assert(spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1));
        } else if c == split_c {
            let rs1 = spec_chunk_rel_start(before, split_c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, split_c);
            let rs_l = spec_chunk_rel_start(after, split_c);
            let re_l = spec_chunk_rel_end(after, new_total, old_cc + 1, split_c);
            let rs_r = spec_chunk_rel_start(after, split_c + 1);
            let re_r = spec_chunk_rel_end(after, new_total, old_cc + 1, split_c + 1);
            let l = spec_chunk_items(after, new_base + rs_l, new_base + re_l);
            let r = spec_chunk_items(after, new_base + rs_r, new_base + re_r);
            let tail = spec_chunks_concat(before, old_cc, old_base, old_total, split_c + 1);
            assert(l + (r + tail) =~= (l + r) + tail);
        } else {
            let rs1 = spec_chunk_rel_start(before, c);
            let re1 = spec_chunk_rel_end(before, old_total, old_cc, c);
            let rs2 = spec_chunk_rel_start(after, c + 1);
            let re2 = spec_chunk_rel_end(after, new_total, old_cc + 1, c + 1);
            assert(spec_chunk_items(after, new_base + rs2, new_base + re2)
                == spec_chunk_items(before, old_base + rs1, old_base + re1));
        }
    }
}

/// Extracts `hdr % 32768 == n` from `chunk_valid` without unfolding `chunk_valid`'s inner quantifier in the caller.
proof fn lemma_chunk_valid_hdr_n(
    bytes: Seq<u8>,
    start: int,
    end: int,
    n: int,
    max_chunk_items: u16,
)
    requires
        chunk_valid(bytes, start, end, n, max_chunk_items),
    ensures
        le_u16(bytes, start) % 32768 == n,
{
    reveal(chunk_valid);
}

/// Proves `chunked_list_valid(a)` and `spec_chunked_list_items(a) == spec_chunked_list_items(b)`
/// given active-subrange outer directory & split-chunk facts (isolates Z3 from full-buffer `orig`/`after`).
#[verifier::spinoff_prover]
proof fn lemma_split_active_preserve(
    b: Seq<u8>,
    a: Seq<u8>,
    max_chunk_items: u16,
    split_c: int,
    old_count: int,
    old_cc: int,
    old_base: int,
    old_total: int,
    new_base: int,
    new_total: int,
    rs_s: int,
    re_s: int,
    new_left_len: int,
    new_combined: int,
    old_chunk_len: int,
    left_n: int,
    right_n: int,
)
    requires
        chunked_list_valid(b, max_chunk_items),
        1 <= max_chunk_items <= CHUNK_COUNT_MASK,
        1 <= old_count,
        1 <= old_cc < u32::MAX,
        0 <= split_c < old_cc,
        1 <= left_n,
        1 <= right_n,
        left_n + right_n <= max_chunk_items as int,
        old_base == 8 + (old_cc - 1) * 8,
        new_base == old_base + 8,
        0 <= old_base <= b.len(),
        old_total == b.len() - old_base,
        0 <= new_base <= a.len() <= u32::MAX,
        new_total == a.len() - new_base,
        new_total == old_total + new_combined - old_chunk_len,
        0 <= rs_s < re_s <= old_total,
        re_s - rs_s == old_chunk_len,
        rs_s == spec_chunk_rel_start(b, split_c),
        re_s == spec_chunk_rel_end(b, old_total, old_cc, split_c),
        left_n + right_n == spec_chunk_cum(b, old_count, old_cc, split_c) - spec_chunk_prev_cum(b, split_c),
        0 < new_left_len < new_combined,
        le_word(b, 0) == old_count,
        le_word(b, 4) == old_cc,
        le_word(a, 0) == old_count,
        le_word(a, 4) == old_cc + 1,
        forall|k: int| 0 <= k < split_c ==> #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k),
        forall|k: int| 0 <= k < split_c ==> #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k),
        spec_outer_cum(a, split_c) == spec_chunk_prev_cum(b, split_c) + left_n,
        spec_outer_end(a, split_c) == rs_s + new_left_len,
        forall|k: int| split_c + 1 <= k < old_cc ==> #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k - 1),
        forall|k: int| split_c + 1 <= k < old_cc ==>
            #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k - 1) + new_combined - old_chunk_len,
        chunk_valid(a, new_base + rs_s, new_base + rs_s + new_left_len, left_n, max_chunk_items),
        chunk_valid(a, new_base + rs_s + new_left_len, new_base + rs_s + new_combined, right_n, max_chunk_items),
        spec_chunk_items(a, new_base + rs_s, new_base + rs_s + new_left_len)
            + spec_chunk_items(a, new_base + rs_s + new_left_len, new_base + rs_s + new_combined)
            == spec_chunk_items(b, old_base + rs_s, old_base + re_s),
        a.subrange(new_base, new_base + rs_s) == b.subrange(old_base, old_base + rs_s),
        a.subrange(new_base + rs_s + new_combined, a.len() as int) == b.subrange(old_base + re_s, b.len() as int),
    ensures
        chunked_list_valid(a, max_chunk_items),
        spec_chunked_list_items(a) == spec_chunked_list_items(b),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    assert forall|k: int| 0 <= k < split_c implies {
        let rs1 = #[trigger] spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let rs2 = spec_chunk_rel_start(a, k);
        let re2 = spec_chunk_rel_end(a, new_total, old_cc + 1, k);
        &&& chunk_entry_valid(a, old_count, old_cc + 1, new_base, new_total, max_chunk_items, k)
        &&& spec_chunk_items(a, new_base + rs2, new_base + re2)
            == spec_chunk_items(b, old_base + rs1, old_base + re1)
    } by {
        assert(chunk_entry_valid(b, old_count, old_cc, old_base, old_total, max_chunk_items, k)) by {
            reveal(chunked_list_valid);
        };
        if k > 0 { lemma_outer_rel_end_mono(b, max_chunk_items, 0, k); }
        lemma_outer_rel_end_mono(b, max_chunk_items, k, split_c);
        let rs1 = spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let n_k = spec_chunk_cum(b, old_count, old_cc, k) - spec_chunk_prev_cum(b, k);
        lemma_subrange_eq_in_window(a, b, new_base, old_base, rs_s, rs1, re1 - rs1);
        lemma_chunk_frame(b, a, old_base + rs1, old_base + re1, new_base + rs1, new_base + re1, n_k, max_chunk_items);
    };
    assert forall|k: int| split_c < k < old_cc implies {
        let rs1 = #[trigger] spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let rs2 = spec_chunk_rel_start(a, k + 1);
        let re2 = spec_chunk_rel_end(a, new_total, old_cc + 1, k + 1);
        &&& chunk_entry_valid(a, old_count, old_cc + 1, new_base, new_total, max_chunk_items, k + 1)
        &&& spec_chunk_items(a, new_base + rs2, new_base + re2)
            == spec_chunk_items(b, old_base + rs1, old_base + re1)
    } by {
        assert(chunk_entry_valid(b, old_count, old_cc, old_base, old_total, max_chunk_items, k)) by {
            reveal(chunked_list_valid);
        };
        lemma_outer_rel_end_mono(b, max_chunk_items, split_c, k);
        let rs1 = spec_chunk_rel_start(b, k);
        let re1 = spec_chunk_rel_end(b, old_total, old_cc, k);
        let n_k = spec_chunk_cum(b, old_count, old_cc, k) - spec_chunk_prev_cum(b, k);
        lemma_subrange_eq_in_window(
            a, b, new_base + rs_s + new_combined, old_base + re_s,
            old_total - re_s, rs1 - re_s, re1 - rs1,
        );
        lemma_chunk_frame(
            b, a, old_base + rs1, old_base + re1,
            new_base + rs1 + new_combined - old_chunk_len, new_base + re1 + new_combined - old_chunk_len,
            n_k, max_chunk_items,
        );
    };
    assert(chunk_entry_valid(b, old_count, old_cc, old_base, old_total, max_chunk_items, split_c)) by {
        reveal(chunked_list_valid);
    };
    assert(chunk_entry_valid(a, old_count, old_cc + 1, new_base, new_total, max_chunk_items, split_c));
    assert(chunk_entry_valid(a, old_count, old_cc + 1, new_base, new_total, max_chunk_items, split_c + 1));
    assert(chunked_list_valid(a, max_chunk_items)) by {
        reveal(chunked_list_valid);
        assert forall|c: int| 0 <= c < old_cc + 1 implies
            #[trigger] chunk_entry_valid(a, old_count, old_cc + 1, new_base, new_total, max_chunk_items, c)
        by {
            if c < split_c { let _ = spec_chunk_rel_start(b, c); }
            else if c > split_c + 1 { let _ = spec_chunk_rel_start(b, c - 1); }
        };
    };

    reveal(spec_chunked_list_items);
    lemma_chunks_concat_split_one(b, a, old_cc, old_base, old_total, new_base, new_total, split_c, 0);
}

/// Bridges full-buffer byte facts from `split_chunk_apply` onto active subranges
/// and proves `chunked_list_valid` + identical `spec_chunked_list_items`.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_split_list_preserve(
    orig: Seq<u8>,
    after: Seq<u8>,
    old_len: int,
    new_len: int,
    max_chunk_items: u16,
    split_c: int,
    old_base: int,
    abs_start: int,
    old_end: int,
    n: int,
    left_n: int,
    old_wide: bool,
    left_wide: bool,
    right_wide: bool,
    split_off: int,
)
    requires
        8 <= old_len <= orig.len(),
        8 <= new_len <= after.len(),
        chunked_list_valid(orig.subrange(0, old_len), max_chunk_items),
        le_word(orig, 0) > 0,
        le_word(orig, 4) < u32::MAX,
        ({
            let old_count = le_word(orig, 0);
            let old_cc = le_word(orig, 4);
            let right_n = n - left_n;
            let old_dir = spec_chunk_dir_bytes(n, old_wide);
            let old_payload = (old_end - abs_start) - old_dir;
            let left_dir = spec_chunk_dir_bytes(left_n, left_wide);
            let right_dir = spec_chunk_dir_bytes(right_n, right_wide);
            let right_payload = old_payload - split_off;
            let old_chunk_len = old_dir + old_payload;
            let new_left_len = left_dir + split_off;
            let new_right_len = right_dir + right_payload;
            let new_combined = new_left_len + new_right_len;
            let new_base = old_base + 8;
            let left_start = abs_start + 8;
            let left_end = left_start + new_left_len;
            let right_start = left_end;
            let right_end = right_start + new_right_len;
            let prev_cum = spec_chunk_prev_cum(orig, split_c);
            let rs_s = abs_start - old_base;
            &&& 0 <= split_c < old_cc
            &&& 2 <= n <= max_chunk_items as int
            &&& 1 <= left_n < n
            &&& old_base == 8 + (old_cc - 1) * 8
            &&& 8 <= old_base <= abs_start < old_end <= old_len
            &&& abs_start == old_base + spec_chunk_rel_start(orig, split_c)
            &&& old_end == old_base + spec_chunk_rel_end(orig, old_len - old_base, old_cc, split_c)
            &&& new_len == old_len + 8 + new_combined - old_chunk_len
            &&& new_base <= new_len <= u32::MAX
            &&& old_dir <= old_end - abs_start
            &&& split_off == spec_inner_end(orig, abs_start, old_wide, left_n - 1)
            &&& 0 <= split_off <= old_payload
            &&& left_wide == (split_off > NARROW_PAYLOAD_LIMIT as int)
            &&& right_wide == (right_payload > NARROW_PAYLOAD_LIMIT as int)
            &&& le_u16(orig, abs_start) == (if old_wide { 32768 + n } else { n })
            &&& le_u16(after, left_start) == (if left_wide { 32768 + left_n } else { left_n })
            &&& le_u16(after, right_start) == (if right_wide { 32768 + right_n } else { right_n })
            &&& le_word(after, 0) == old_count
            &&& le_word(after, 4) == old_cc + 1
            &&& forall|k: int| 0 <= k < split_c ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k)
            &&& forall|k: int| 0 <= k < split_c ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k)
            &&& spec_outer_cum(after, split_c) == prev_cum + left_n
            &&& spec_outer_end(after, split_c) == rs_s + new_left_len
            &&& forall|k: int| split_c + 1 <= k < old_cc ==>
                #[trigger] spec_outer_cum(after, k) == spec_outer_cum(orig, k - 1)
            &&& forall|k: int| split_c + 1 <= k < old_cc ==>
                #[trigger] spec_outer_end(after, k) == spec_outer_end(orig, k - 1) + new_combined - old_chunk_len
            &&& forall|j: int| 0 <= j < left_n - 1 ==>
                #[trigger] spec_inner_end(after, left_start, left_wide, j)
                    == spec_inner_end(orig, abs_start, old_wide, j)
            &&& forall|j: int| 0 <= j < right_n - 1 ==>
                #[trigger] spec_inner_end(after, right_start, right_wide, j)
                    == spec_inner_end(orig, abs_start, old_wide, left_n + j) - split_off
            &&& after.subrange(new_base, left_start) == orig.subrange(old_base, abs_start)
            &&& after.subrange(left_start + left_dir, left_end)
                == orig.subrange(abs_start + old_dir, abs_start + old_dir + split_off)
            &&& after.subrange(right_start + right_dir, new_len)
                == orig.subrange(abs_start + old_dir + split_off, old_len)
        }),
    ensures
        chunked_list_valid(after.subrange(0, new_len), max_chunk_items),
        spec_chunked_list_items(after.subrange(0, new_len))
            == spec_chunked_list_items(orig.subrange(0, old_len)),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    let b = orig.subrange(0, old_len);
    let a = after.subrange(0, new_len);
    let old_count = le_word(orig, 0);
    let old_cc = le_word(orig, 4);
    let right_n = n - left_n;
    let old_dir = spec_chunk_dir_bytes(n, old_wide);
    let old_payload = (old_end - abs_start) - old_dir;
    let left_dir = spec_chunk_dir_bytes(left_n, left_wide);
    let right_dir = spec_chunk_dir_bytes(right_n, right_wide);
    let right_payload = old_payload - split_off;
    let old_chunk_len = old_dir + old_payload;
    let new_left_len = left_dir + split_off;
    let new_right_len = right_dir + right_payload;
    let new_combined = new_left_len + new_right_len;
    let new_base = old_base + 8;
    let old_total = old_len - old_base;
    let new_total = new_len - new_base;
    let left_start = abs_start + 8;
    let left_end = left_start + new_left_len;
    let right_start = left_end;
    let right_end = right_start + new_right_len;
    let rs_s = abs_start - old_base;
    let re_s = old_end - old_base;
    word_subrange(orig, 0, old_len, 0);
    word_subrange(orig, 0, old_len, 4);
    word_subrange(after, 0, new_len, 0);
    word_subrange(after, 0, new_len, 4);
    u16_subrange(orig, 0, old_len, abs_start);
    u16_subrange(after, 0, new_len, left_start);
    u16_subrange(after, 0, new_len, right_start);
    if split_c > 0 {
        word_subrange(orig, 0, old_len, 8 + (split_c - 1) * 8);
        word_subrange(orig, 0, old_len, 8 + (split_c - 1) * 8 + 4);
    }
    if split_c < old_cc - 1 {
        word_subrange(orig, 0, old_len, 8 + split_c * 8);
        word_subrange(orig, 0, old_len, 8 + split_c * 8 + 4);
    }
    word_subrange(after, 0, new_len, 8 + split_c * 8);
    word_subrange(after, 0, new_len, 8 + split_c * 8 + 4);
    assert(1 <= max_chunk_items <= CHUNK_COUNT_MASK) by {
        reveal(chunked_list_valid);
    };
    assert(chunk_entry_valid(b, old_count, old_cc, old_base, old_total, max_chunk_items, split_c)) by {
        reveal(chunked_list_valid);
    };
    assert(old_base + spec_chunk_rel_start(b, split_c) == abs_start);
    assert(old_base + spec_chunk_rel_end(b, old_total, old_cc, split_c) == old_end);
    let orig_n = spec_chunk_cum(b, old_count, old_cc, split_c) - spec_chunk_prev_cum(b, split_c);
    lemma_chunk_valid_hdr_n(b, abs_start, old_end, orig_n, max_chunk_items);
    assert(n == orig_n);

    assert forall|k: int| 0 <= k < split_c implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k));
    };
    assert forall|k: int| 0 <= k < split_c implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k)
    by {
        word_subrange(orig, 0, old_len, 8 + k * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k));
    };
    assert forall|k: int| split_c + 1 <= k < old_cc implies
        #[trigger] spec_outer_cum(a, k) == spec_outer_cum(b, k - 1)
    by {
        word_subrange(orig, 0, old_len, 8 + (k - 1) * 8);
        word_subrange(after, 0, new_len, 8 + k * 8);
        assert(spec_outer_cum(after, k) == spec_outer_cum(orig, k - 1));
    };
    assert forall|k: int| split_c + 1 <= k < old_cc implies
        #[trigger] spec_outer_end(a, k) == spec_outer_end(b, k - 1) + new_combined - old_chunk_len
    by {
        word_subrange(orig, 0, old_len, 8 + (k - 1) * 8 + 4);
        word_subrange(after, 0, new_len, 8 + k * 8 + 4);
        assert(spec_outer_end(after, k) == spec_outer_end(orig, k - 1) + new_combined - old_chunk_len);
    };

    if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + (left_n - 1) * 4); }
    else { u16_subrange(orig, 0, old_len, abs_start + 2 + (left_n - 1) * 2); }
    assert forall|j: int| 0 <= j < left_n - 1 implies
        #[trigger] spec_inner_end(a, left_start, left_wide, j) == spec_inner_end(b, abs_start, old_wide, j)
    by {
        if left_wide { word_subrange(after, 0, new_len, left_start + 2 + j * 4); }
        else { u16_subrange(after, 0, new_len, left_start + 2 + j * 2); }
        if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + j * 4); }
        else { u16_subrange(orig, 0, old_len, abs_start + 2 + j * 2); }
        assert(spec_inner_end(after, left_start, left_wide, j) == spec_inner_end(orig, abs_start, old_wide, j));
    };
    assert forall|j: int| 0 <= j < right_n - 1 implies
        #[trigger] spec_inner_end(a, right_start, right_wide, j)
            == spec_inner_end(b, abs_start, old_wide, left_n + j) - split_off
    by {
        if right_wide { word_subrange(after, 0, new_len, right_start + 2 + j * 4); }
        else { u16_subrange(after, 0, new_len, right_start + 2 + j * 2); }
        if old_wide { word_subrange(orig, 0, old_len, abs_start + 2 + (left_n + j) * 4); }
        else { u16_subrange(orig, 0, old_len, abs_start + 2 + (left_n + j) * 2); }
        assert(spec_inner_end(after, right_start, right_wide, j)
            == spec_inner_end(orig, abs_start, old_wide, left_n + j) - split_off);
    };
    assert(a.subrange(left_start + left_dir, left_end)
        == b.subrange(abs_start + old_dir, abs_start + old_dir + split_off)) by {
        assert(a.subrange(left_start + left_dir, left_end) =~= after.subrange(left_start + left_dir, left_end));
        assert(b.subrange(abs_start + old_dir, abs_start + old_dir + split_off)
            =~= orig.subrange(abs_start + old_dir, abs_start + old_dir + split_off));
    };
    assert(a.subrange(right_start + right_dir, right_end)
        == b.subrange(abs_start + old_dir + split_off, old_end)) by {
        lemma_subrange_eq_in_window(
            after, orig,
            right_start + right_dir, abs_start + old_dir + split_off,
            old_len - (abs_start + old_dir + split_off), 0, right_payload,
        );
        assert(a.subrange(right_start + right_dir, right_end) =~= after.subrange(right_start + right_dir, right_end));
        assert(b.subrange(abs_start + old_dir + split_off, old_end)
            =~= orig.subrange(abs_start + old_dir + split_off, old_end));
    };
    lemma_chunk_split_items(
        b, a, abs_start, old_end, left_start, left_end, right_start, right_end,
        n, left_n, old_wide, left_wide, right_wide, split_off, max_chunk_items,
    );

    assert(a.subrange(new_base, left_start) == b.subrange(old_base, abs_start)) by {
        assert(a.subrange(new_base, left_start) =~= after.subrange(new_base, left_start));
        assert(b.subrange(old_base, abs_start) =~= orig.subrange(old_base, abs_start));
    };
    assert(a.subrange(right_end, new_len) == b.subrange(old_end, old_len)) by {
        lemma_subrange_eq_in_window(
            after, orig,
            right_start + right_dir, abs_start + old_dir + split_off,
            old_len - (abs_start + old_dir + split_off), right_payload, old_len - old_end,
        );
        assert(a.subrange(right_end, new_len) =~= after.subrange(right_end, new_len));
        assert(b.subrange(old_end, old_len) =~= orig.subrange(old_end, old_len));
    };

    lemma_split_active_preserve(
        b, a, max_chunk_items, split_c, old_count, old_cc,
        old_base, old_total, new_base, new_total,
        rs_s, re_s, new_left_len, new_combined, old_chunk_len, left_n, right_n,
    );
}

/// Item `item` inside a chunk starting at `start` is valid UTF-8.
pub open spec fn chunk_item_utf8(
    bytes: Seq<u8>,
    start: int,
    wide: bool,
    n: int,
    payload_start: int,
    payload_len: int,
    item: int,
) -> bool {
    let is = spec_item_rel_start(bytes, start, wide, item);
    let ie = spec_item_rel_end(bytes, start, wide, n, payload_len, item);
    0 <= is <= ie <= payload_len
        && utf8_valid(bytes.subrange(payload_start + is, payload_start + ie), 0)
}

/// Every item stored in chunk `bytes[start..end]` is a valid UTF-8 byte sequence.
pub open spec fn chunk_all_items_utf8(bytes: Seq<u8>, start: int, end: int) -> bool {
    &&& 0 <= start < end <= bytes.len()
    &&& end - start >= 2
    &&& {
        let hdr = le_u16(bytes, start);
        let n = hdr % 32768;
        let wide = hdr >= 32768;
        let dir_bytes = spec_chunk_dir_bytes(n, wide);
        &&& dir_bytes <= end - start
        &&& {
            let payload_start = start + dir_bytes;
            let payload_len = (end - start) - dir_bytes;
            forall|item: int| 0 <= item < n ==> #[trigger] chunk_item_utf8(
                bytes,
                start,
                wide,
                n,
                payload_start,
                payload_len,
                item,
            )
        }
    }
}

/// UTF-8 validity of all items inside outer chunk `c`.
pub open spec fn chunk_entry_utf8(
    bytes: Seq<u8>,
    chunk_count: int,
    chunks_base: int,
    total_chunks_len: int,
    c: int,
) -> bool {
    let rel_start = spec_chunk_rel_start(bytes, c);
    let rel_end = spec_chunk_rel_end(bytes, total_chunks_len, chunk_count, c);
    chunk_all_items_utf8(bytes, chunks_base + rel_start, chunks_base + rel_end)
}

/// Structural + UTF-8 validity for a chunked variable `List<Str>`/`Set<Str>` region: structurally valid and
/// every string element in every chunk is valid UTF-8.
pub open spec fn chunked_str_list_all_utf8(bytes: Seq<u8>, max_chunk_items: u16) -> bool {
    &&& chunked_list_valid(bytes, max_chunk_items)
    &&& {
        let count = le_word(bytes, 0);
        count == 0 || {
            let chunk_count = le_word(bytes, 4);
            let chunks_base = 8 + (chunk_count - 1) * 8;
            let total_chunks_len = bytes.len() - chunks_base;
            forall|c: int| 0 <= c < chunk_count ==> #[trigger] chunk_entry_utf8(
                bytes,
                chunk_count,
                chunks_base,
                total_chunks_len,
                c,
            )
        }
    }
}

// ===========================================================================
// UTF-8 Chunk-Batching Bridge Lemma (delegating to `crate::utf8`)
// ===========================================================================

proof fn lemma_encoded_boundary_eq(
    bytes: Seq<u8>,
    start: int,
    payload_start: int,
    wide: bool,
    end_words_le: Seq<u8>,
    i: int,
)
    requires
        0 <= start,
        0 <= i,
        start + 2 + (i + 1) * (if wide { 4int } else { 2int }) <= payload_start <= bytes.len(),
        end_words_le =~= bytes.subrange(start + 2, payload_start),
    ensures
        spec_inner_end(bytes, start, wide, i) == encoded_boundary_at(end_words_le, i, wide),
{
    if wide {
        let off = i * 4;
        assert(end_words_le[off] == bytes[start + 2 + off]);
        assert(end_words_le[off + 1] == bytes[start + 2 + off + 1]);
        assert(end_words_le[off + 2] == bytes[start + 2 + off + 2]);
        assert(end_words_le[off + 3] == bytes[start + 2 + off + 3]);
    } else {
        let off = i * 2;
        assert(end_words_le[off] == bytes[start + 2 + off]);
        assert(end_words_le[off + 1] == bytes[start + 2 + off + 1]);
    }
}

#[verifier::spinoff_prover]
proof fn lemma_encoded_boundaries_to_chunk_utf8(
    bytes: Seq<u8>,
    start: int,
    end: int,
    expected_n: int,
    max_chunk_items: u16,
    end_words_le: Seq<u8>,
    payload_slice: Seq<u8>,
)
    requires
        0 <= start < end <= bytes.len(),
        end - start >= 2,
        ({
            let hdr = le_u16(bytes, start);
            let n = hdr % 32768;
            let wide = hdr >= 32768;
            let dir_bytes = spec_chunk_dir_bytes(n, wide);
            let payload_start = start + dir_bytes;
            let payload_len = (end - start) - dir_bytes;
            &&& 1 <= n <= max_chunk_items as int
            &&& n == expected_n
            &&& dir_bytes <= end - start
            &&& wide == (payload_len > NARROW_PAYLOAD_LIMIT as int)
            &&& end_words_le =~= bytes.subrange(start + 2, payload_start)
            &&& payload_slice =~= bytes.subrange(payload_start, end)
            &&& encoded_boundaries_valid(payload_slice, end_words_le, (n - 1) as u32, wide)
            &&& forall|seg: int| 0 <= seg <= n - 1 ==> {
                let s = #[trigger] encoded_segment_start(end_words_le, wide, seg);
                let e = encoded_segment_end(payload_slice.len() as int, end_words_le, (n - 1) as u32, wide, seg);
                0 <= s <= e <= payload_slice.len()
                    && utf8_valid(payload_slice.subrange(s, e), 0)
            }
        }),
    ensures
        chunk_valid(bytes, start, end, expected_n, max_chunk_items),
        chunk_all_items_utf8(bytes, start, end),
{
    hide(le_word);
    hide(le_u16);
    let hdr = le_u16(bytes, start);
    let n = hdr % 32768;
    let wide = hdr >= 32768;
    let dir_bytes = spec_chunk_dir_bytes(n, wide);
    let payload_start = start + dir_bytes;
    let payload_len = (end - start) - dir_bytes;

    assert forall|i: int| 0 <= i < n - 1 implies
        #[trigger] spec_inner_end(bytes, start, wide, i)
            == encoded_boundary_at(end_words_le, i, wide)
    by {
        lemma_encoded_boundary_eq(bytes, start, payload_start, wide, end_words_le, i);
    };

    assert(chunk_valid(bytes, start, end, expected_n, max_chunk_items)) by {
        assert forall|i: int| 0 <= i < n - 1 implies {
            let cur = #[trigger] spec_inner_end(bytes, start, wide, i);
            &&& 0 <= cur <= payload_len
            &&& (i == 0 || spec_inner_end(bytes, start, wide, i - 1) <= cur)
        } by {
            let eb = encoded_boundary_at(end_words_le, i, wide);
            assert(eb == spec_inner_end(bytes, start, wide, i));
            if i > 0 {
                assert(encoded_boundary_at(end_words_le, i - 1, wide)
                    == spec_inner_end(bytes, start, wide, i - 1));
            }
        };
    };

    assert(chunk_all_items_utf8(bytes, start, end)) by {
        assert forall|item: int| 0 <= item < n implies #[trigger] chunk_item_utf8(
            bytes, start, wide, n, payload_start, payload_len, item,
        ) by {
            let s = encoded_segment_start(end_words_le, wide, item);
            let e = encoded_segment_end(payload_len, end_words_le, (n - 1) as u32, wide, item);
            assert(s == spec_item_rel_start(bytes, start, wide, item));
            assert(e == spec_item_rel_end(bytes, start, wide, n, payload_len, item));
            assert(payload_slice.subrange(s, e) =~= bytes.subrange(payload_start + s, payload_start + e));
        };
    };
}

// ===========================================================================
// Low-Level Thin Adapters over `crate::words` & `crate::encode`
// ===========================================================================

#[inline(always)]
fn copy_slice_into(dst: &mut [u8], at: usize, src: &[u8])
    requires at + src.len() <= old(dst).len(),
    ensures
        final(dst).len() == old(dst).len(),
        forall|p: int| 0 <= p < old(dst).len() ==> #[trigger] final(dst)@[p] ==
            if at <= p < at + src.len() { src@[p - at] } else { old(dst)@[p] },
    no_unwind
{
    let ghost before = dst@;
    let (_, tail) = dst.split_at_mut(at);
    let (target, _) = tail.split_at_mut(src.len());
    encode_bytes(src, target);
    proof {
        assert forall|p: int| 0 <= p < before.len() implies #[trigger] dst@[p] ==
            if at <= p < at + src.len() { src@[p - at] } else { before[p] }
        by {
            if at <= p < at + src.len() {
                assert(target@[p - at] == src@[p - at]);
            }
        };
    }
}


#[inline(always)]
fn decode_chunk_hdr(hdr: u16) -> (res: (u16, bool))
    ensures
        res.0 as int == hdr as int % 32768,
        res.1 == (hdr as int >= 32768),
        res.0 <= CHUNK_COUNT_MASK,
    no_unwind
{
    let n = hdr & CHUNK_COUNT_MASK;
    let wide = (hdr & WIDE_CHUNK_FLAG) != 0;
    proof {
        assert((hdr & 0x7FFFu16) as int == hdr as int % 32768) by(bit_vector);
        assert(((hdr & 0x8000u16) != 0u16) == (hdr >= 32768u16)) by(bit_vector);
    }
    (n, wide)
}

#[inline(always)]
fn encode_chunk_hdr(n: u16, wide: bool) -> (hdr: u16)
    requires 1 <= n <= CHUNK_COUNT_MASK,
    ensures
        hdr as int % 32768 == n as int,
        (hdr as int >= 32768) == wide,
    no_unwind
{
    let hdr = if wide { n | WIDE_CHUNK_FLAG } else { n };
    proof {
        if wide {
            assert(((n | 0x8000u16) as int) == n as int + 32768) by(bit_vector)
                requires n <= 0x7FFFu16;
        }
    }
    hdr
}

#[inline(always)]
fn chunk_dir_bytes(n: u16, wide: bool) -> (dir: u32)
    requires 1 <= n <= CHUNK_COUNT_MASK,
    ensures dir as int == spec_chunk_dir_bytes(n as int, wide),
    no_unwind
{
    let entries = (n - 1) as u32;
    if wide {
        2u32 + entries * 4u32
    } else {
        2u32 + entries * 2u32
    }
}

#[inline(always)]
fn read_inner_end_contained(bytes: &[u8], chunk_start: usize, wide: bool, idx: u16) -> (val: u32)
    requires
        chunk_start + 2 + (idx as int + 1) * (if wide { 4int } else { 2int }) <= bytes.len(),
    ensures
        val as int == spec_inner_end(bytes@, chunk_start as int, wide, idx as int),
        !wide ==> val <= u16::MAX,
    no_unwind
{
    if wide {
        read_contained_word(bytes, chunk_start + 2 + (idx as usize) * 4)
    } else {
        read_contained_u16(bytes, chunk_start + 2 + (idx as usize) * 2) as u32
    }
}

#[inline(always)]
fn write_inner_end_contained(bytes: &mut [u8], chunk_start: usize, wide: bool, idx: u16, value: u32)
    requires
        chunk_start + 2 + (idx as int + 1) * (if wide { 4int } else { 2int }) <= old(bytes).len(),
        chunk_start + 2 + (idx as int + 1) * (if wide { 4int } else { 2int }) <= u32::MAX,
        !wide ==> value <= u16::MAX,
    ensures
        final(bytes).len() == old(bytes).len(),
        spec_inner_end(final(bytes)@, chunk_start as int, wide, idx as int) == value as int,
        forall|p: int| 0 <= p < old(bytes).len()
            && !(chunk_start + 2 + idx * (if wide { 4int } else { 2int })
                <= p < chunk_start + 2 + (idx + 1) * (if wide { 4int } else { 2int }))
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    if wide {
        write_directory_word(bytes, chunk_start + 2 + (idx as usize) * 4, value);
    } else {
        write_contained_u16(bytes, chunk_start + 2 + (idx as usize) * 2, value as u16);
    }
}

/// Computes `chunks_base = 8 + (chunk_count - 1) * 8` and verifies it fits in `limit`.
#[inline(always)]
fn checked_chunks_base(chunk_count: u32, limit: u32) -> (res: Result<u32>)
    requires chunk_count >= 1,
    ensures
        match res {
            Ok(base) => base as int == 8 + (chunk_count as int - 1) * 8 && base <= limit,
            Err(_) => 8 + (chunk_count as int - 1) * 8 > limit,
        },
    no_unwind
{
    let outer_entries = chunk_count - 1;
    let outer_bytes = match outer_entries.checked_mul(8) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 4)),
    };
    let chunks_base = match 8u32.checked_add(outer_bytes) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 4)),
    };
    if chunks_base > limit {
        return Err(Error::new(ErrorKind::Truncated, 4));
    }
    Ok(chunks_base)
}

/// Validates and decodes the header of a chunk occupying `bytes[start..end]`.
#[inline(always)]
fn parse_chunk_header(
    bytes: &[u8],
    start: u32,
    end: u32,
    max_chunk_items: u16,
) -> (res: Result<(u16, bool, u32, u32)>)
    requires
        1 <= max_chunk_items <= CHUNK_COUNT_MASK,
        start <= end <= bytes.len(),
    ensures
        match res {
            Ok((n, wide, dir_bytes, payload_len)) => {
                &&& end - start >= 2
                &&& n as int == le_u16(bytes@, start as int) % 32768
                &&& wide == (le_u16(bytes@, start as int) >= 32768)
                &&& 1 <= n <= max_chunk_items
                &&& dir_bytes as int == spec_chunk_dir_bytes(n as int, wide)
                &&& dir_bytes <= end - start
                &&& payload_len == (end - start) - dir_bytes
                &&& wide == (payload_len > NARROW_PAYLOAD_LIMIT)
            },
            Err(_) => {
                !(end - start >= 2 && {
                    let hdr = le_u16(bytes@, start as int);
                    let n = hdr % 32768;
                    let wide = hdr >= 32768;
                    let dir = spec_chunk_dir_bytes(n, wide);
                    1 <= n <= max_chunk_items as int
                        && dir <= end - start
                        && wide == ((end - start) - dir > NARROW_PAYLOAD_LIMIT as int)
                })
            },
        },
    no_unwind
{
    let chunk_len = end - start;
    if chunk_len < 2 {
        return Err(Error::new(ErrorKind::InvalidBoundary, start));
    }
    let hdr = read_contained_u16(bytes, start as usize);
    let (n, wide) = decode_chunk_hdr(hdr);
    if n == 0 || n > max_chunk_items {
        return Err(Error::new(ErrorKind::InvalidBoundary, start));
    }
    let dir_bytes = chunk_dir_bytes(n, wide);
    if dir_bytes > chunk_len {
        return Err(Error::new(ErrorKind::Truncated, start));
    }
    let payload_len = chunk_len - dir_bytes;
    let expected_wide = payload_len > NARROW_PAYLOAD_LIMIT;
    if wide != expected_wide {
        return Err(Error::new(ErrorKind::InvalidBoundary, start));
    }
    Ok((n, wide, dir_bytes, payload_len))
}

/// Validates and decodes the header of a chunk occupying `bytes[start..end]`, accepting
/// transiently over-wide chunks (`wide && payload_len <= NARROW_PAYLOAD_LIMIT`) that are
/// about to be demoted by [`narrow_chunk_in_place`]. Still rejects impossible narrow headers
/// (`!wide && payload_len > NARROW_PAYLOAD_LIMIT`).
#[inline(always)]
fn parse_chunk_header_relaxed(
    bytes: &[u8],
    start: u32,
    end: u32,
    max_chunk_items: u16,
) -> (res: Result<(u16, bool, u32, u32)>)
    requires
        1 <= max_chunk_items <= CHUNK_COUNT_MASK,
        start <= end <= bytes.len(),
    ensures
        match res {
            Ok((n, wide, dir_bytes, payload_len)) => {
                &&& end - start >= 2
                &&& n as int == le_u16(bytes@, start as int) % 32768
                &&& wide == (le_u16(bytes@, start as int) >= 32768)
                &&& 1 <= n <= max_chunk_items
                &&& dir_bytes as int == spec_chunk_dir_bytes(n as int, wide)
                &&& dir_bytes <= end - start
                &&& payload_len == (end - start) - dir_bytes
                &&& (!wide ==> payload_len <= NARROW_PAYLOAD_LIMIT)
            },
            Err(_) => true,
        },
    no_unwind
{
    let chunk_len = end - start;
    if chunk_len < 2 {
        return Err(Error::new(ErrorKind::InvalidBoundary, start));
    }
    let hdr = read_contained_u16(bytes, start as usize);
    let (n, wide) = decode_chunk_hdr(hdr);
    if n == 0 || n > max_chunk_items {
        return Err(Error::new(ErrorKind::InvalidBoundary, start));
    }
    let dir_bytes = chunk_dir_bytes(n, wide);
    if dir_bytes > chunk_len {
        return Err(Error::new(ErrorKind::Truncated, start));
    }
    let payload_len = chunk_len - dir_bytes;
    if !wide && payload_len > NARROW_PAYLOAD_LIMIT {
        return Err(Error::new(ErrorKind::InvalidBoundary, start));
    }
    Ok((n, wide, dir_bytes, payload_len))
}

/// Boundedness of a chunk's `(n - 1)` inner end offsets within `[0, payload_len]`.
pub open spec fn inner_ends_bounded(
    bytes: Seq<u8>,
    chunk_start: int,
    n: int,
    wide: bool,
    payload_len: int,
) -> bool {
    forall|j: int| 0 <= j < n - 1 ==>
        0 <= #[trigger] spec_inner_end(bytes, chunk_start, wide, j) <= payload_len
}

/// Monotonicity of a chunk's `(n - 1)` inner end offsets within `[0, payload_len]`.
pub open spec fn inner_ends_monotonic(
    bytes: Seq<u8>,
    chunk_start: int,
    n: int,
    wide: bool,
    payload_len: int,
) -> bool {
    forall|i: int| 0 <= i < n - 1 ==> {
        let cur = #[trigger] spec_inner_end(bytes, chunk_start, wide, i);
        &&& 0 <= cur <= payload_len
        &&& (i == 0 || spec_inner_end(bytes, chunk_start, wide, i - 1) <= cur)
    }
}

/// Two sequences agreeing on `[at .. at + 4)` have the same `le_word`.
proof fn lemma_le_word_eq(a: Seq<u8>, b: Seq<u8>, at: int)
    requires
        0 <= at,
        at + 4 <= a.len(),
        at + 4 <= b.len(),
        a[at] == b[at],
        a[at + 1] == b[at + 1],
        a[at + 2] == b[at + 2],
        a[at + 3] == b[at + 3],
    ensures
        le_word(a, at) == le_word(b, at),
{
}

/// Two sequences agreeing on `[at .. at + 2)` have the same `le_u16`.
proof fn lemma_le_u16_eq(a: Seq<u8>, b: Seq<u8>, at: int)
    requires
        0 <= at,
        at + 2 <= a.len(),
        at + 2 <= b.len(),
        a[at] == b[at],
        a[at + 1] == b[at + 1],
    ensures
        le_u16(a, at) == le_u16(b, at),
{
}

/// Two sequences agreeing on the bytes of inner end `idx` have the same `spec_inner_end`.
proof fn lemma_spec_inner_end_eq(a: Seq<u8>, b: Seq<u8>, chunk_start: int, wide: bool, idx: int)
    requires
        0 <= chunk_start,
        0 <= idx,
        ({
            let w = if wide { 4int } else { 2int };
            let off = chunk_start + 2 + idx * w;
            &&& off + w <= a.len()
            &&& off + w <= b.len()
            &&& a[off] == b[off]
            &&& a[off + 1] == b[off + 1]
            &&& (wide ==> a[off + 2] == b[off + 2] && a[off + 3] == b[off + 3])
        }),
    ensures
        spec_inner_end(a, chunk_start, wide, idx) == spec_inner_end(b, chunk_start, wide, idx),
{
}

/// Helper lemma assembling `chunk_entry_valid` for one chunk `c` without unfolding quantifiers.
proof fn lemma_establish_chunk_entry_valid(
    bytes: Seq<u8>,
    count: int,
    chunk_count: int,
    chunks_base: int,
    total_chunks_len: int,
    max_chunk_items: u16,
    c: int,
)
    requires
        0 <= c < chunk_count,
        ({
            let prev_cum = spec_chunk_prev_cum(bytes, c);
            let cum = spec_chunk_cum(bytes, count, chunk_count, c);
            let rel_start = spec_chunk_rel_start(bytes, c);
            let rel_end = spec_chunk_rel_end(bytes, total_chunks_len, chunk_count, c);
            &&& prev_cum < cum
            &&& (c < chunk_count - 1 ==> cum < count)
            &&& rel_start < rel_end <= total_chunks_len
            &&& chunk_valid(
                bytes,
                chunks_base + rel_start,
                chunks_base + rel_end,
                cum - prev_cum,
                max_chunk_items,
            )
        }),
    ensures
        chunk_entry_valid(bytes, count, chunk_count, chunks_base, total_chunks_len, max_chunk_items, c),
{
}

/// Validates that all `(n - 1)` inner ends of a chunk are monotonic and `<= payload_len`.
#[inline(always)]
fn check_inner_ends_monotonic(
    bytes: &[u8],
    chunk_start: u32,
    n: u16,
    wide: bool,
    payload_len: u32,
) -> (res: Result<()>)
    requires
        1 <= n <= CHUNK_COUNT_MASK,
        chunk_start as int + spec_chunk_dir_bytes(n as int, wide) + payload_len as int <= bytes.len(),
        chunk_start as int + spec_chunk_dir_bytes(n as int, wide) + payload_len as int <= u32::MAX,
    ensures
        res.is_ok() == inner_ends_monotonic(bytes@, chunk_start as int, n as int, wide, payload_len as int),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    let inner_count = n - 1;
    if inner_count == 0 {
        return Ok(());
    }
    let dir_start = chunk_start + 2;
    let (_, tail) = bytes.split_at(dir_start as usize);
    if wide {
        let dir_len = (inner_count as u32) * 4;
        let dir_end = dir_start + dir_len;
        let (mut rem, _) = tail.split_at(dir_len as usize);
        let mut prev: u32 = 0;
        let ghost mut idx: int = 0;
        while rem.len() >= 4
            invariant
                wide,
                0 <= idx <= inner_count,
                inner_count == n - 1,
                1 <= n <= CHUNK_COUNT_MASK,
                dir_start == chunk_start + 2,
                dir_len == inner_count * 4,
                dir_end == dir_start + dir_len,
                dir_end as int + payload_len as int <= bytes.len(),
                dir_end as int + payload_len as int <= u32::MAX,
                rem@ == bytes@.subrange(dir_start as int + idx * 4, dir_end as int),
                rem.len() == (inner_count as int - idx) * 4,
                prev <= payload_len,
                idx > 0 ==> prev as int == spec_inner_end(bytes@, chunk_start as int, true, idx - 1),
                idx == 0 ==> prev == 0,
                forall|j: int| 0 <= j < idx ==> {
                    let cur = #[trigger] spec_inner_end(bytes@, chunk_start as int, true, j);
                    &&& 0 <= cur <= payload_len
                    &&& (j == 0 || spec_inner_end(bytes@, chunk_start as int, true, j - 1) <= cur)
                },
            decreases inner_count as int - idx,
        {
            proof {
                word_subrange(bytes@, dir_start as int + idx * 4, dir_end as int, 0);
            }
            let cur = read_contained_word(rem, 0);
            if cur < prev || cur > payload_len {
                let err_off = dir_end - (rem.len() as u32);
                proof {
                    assert(0 <= idx < n - 1);
                    assert(spec_inner_end(bytes@, chunk_start as int, wide, idx) == cur);
                    if idx > 0 {
                        assert(spec_inner_end(bytes@, chunk_start as int, wide, idx - 1) == prev);
                    }
                    assert(!inner_ends_monotonic(bytes@, chunk_start as int, n as int, wide, payload_len as int));
                }
                return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
            }
            prev = cur;
            let (_, next) = rem.split_at(4);
            rem = next;
            proof {
                assert(rem@ =~= bytes@.subrange(dir_start as int + (idx + 1) * 4, dir_end as int));
                idx = idx + 1;
            }
        }
        Ok(())
    } else {
        let dir_len = (inner_count as u32) * 2;
        let dir_end = dir_start + dir_len;
        let (mut rem, _) = tail.split_at(dir_len as usize);
        let mut prev: u32 = 0;
        let ghost mut idx: int = 0;
        while rem.len() >= 2
            invariant
                !wide,
                0 <= idx <= inner_count,
                inner_count == n - 1,
                1 <= n <= CHUNK_COUNT_MASK,
                dir_start == chunk_start + 2,
                dir_len == inner_count * 2,
                dir_end == dir_start + dir_len,
                dir_end as int + payload_len as int <= bytes.len(),
                dir_end as int + payload_len as int <= u32::MAX,
                rem@ == bytes@.subrange(dir_start as int + idx * 2, dir_end as int),
                rem.len() == (inner_count as int - idx) * 2,
                prev <= payload_len,
                idx > 0 ==> prev as int == spec_inner_end(bytes@, chunk_start as int, false, idx - 1),
                idx == 0 ==> prev == 0,
                forall|j: int| 0 <= j < idx ==> {
                    let cur = #[trigger] spec_inner_end(bytes@, chunk_start as int, false, j);
                    &&& 0 <= cur <= payload_len
                    &&& (j == 0 || spec_inner_end(bytes@, chunk_start as int, false, j - 1) <= cur)
                },
            decreases inner_count as int - idx,
        {
            proof {
                u16_subrange(bytes@, dir_start as int + idx * 2, dir_end as int, 0);
            }
            let cur = read_contained_u16(rem, 0) as u32;
            if cur < prev || cur > payload_len {
                let err_off = dir_end - (rem.len() as u32);
                proof {
                    assert(0 <= idx < n - 1);
                    assert(spec_inner_end(bytes@, chunk_start as int, wide, idx) == cur);
                    if idx > 0 {
                        assert(spec_inner_end(bytes@, chunk_start as int, wide, idx - 1) == prev);
                    }
                    assert(!inner_ends_monotonic(bytes@, chunk_start as int, n as int, wide, payload_len as int));
                }
                return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
            }
            prev = cur;
            let (_, next) = rem.split_at(2);
            rem = next;
            proof {
                assert(rem@ =~= bytes@.subrange(dir_start as int + (idx + 1) * 2, dir_end as int));
                idx = idx + 1;
            }
        }
        Ok(())
    }
}

/// In-place reversal of `buf[start..end]` with zero stack array.
fn reverse_range(buf: &mut [u8], start: usize, end: usize)
    requires start <= end <= old(buf).len(),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len() ==> final(buf)@[p] ==
            if start <= p < end { old(buf)@[start + end - 1 - p] } else { old(buf)@[p] },
    no_unwind
{
    let ghost before = buf@;
    if end - start <= 1 {
        return;
    }
    let mut lo = start;
    let mut hi = end - 1;
    while lo < hi
        invariant
            start <= lo <= end,
            start <= hi < end,
            lo + hi == start + end - 1,
            lo <= hi + 1,
            end <= buf.len(),
            buf.len() == before.len(),
            forall|p: int| 0 <= p < before.len() ==> buf@[p] ==
                if (start <= p < lo) || (hi < p < end) {
                    before[start + end - 1 - p]
                } else {
                    before[p]
                },
        decreases end - lo,
    {
        let a = buf[lo];
        let b = buf[hi];
        buf[lo] = b;
        buf[hi] = a;
        lo += 1;
        hi -= 1;
    }
}

/// Rotates `buf[start..end]` left by `mid - start` bytes in-place so that
/// `[start..mid]` and `[mid..end]` swap positions. Uses zero stack array.
fn rotate_left_bytes(buf: &mut [u8], start: usize, mid: usize, end: usize)
    requires start <= mid <= end <= old(buf).len(),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len() ==> final(buf)@[p] ==
            if start <= p < start + (end - mid) {
                old(buf)@[mid + (p - start)]
            } else if start + (end - mid) <= p < end {
                old(buf)@[start + (p - (start + (end - mid)))]
            } else {
                old(buf)@[p]
            },
    no_unwind
{
    if start == mid || mid == end {
        return;
    }
    let ghost before = buf@;
    reverse_range(buf, start, mid);
    reverse_range(buf, mid, end);
    reverse_range(buf, start, end);
    proof {
        assert forall|p: int| 0 <= p < before.len() implies buf@[p] ==
            if start <= p < start + (end - mid) {
                before[mid + (p - start)]
            } else if start + (end - mid) <= p < end {
                before[start + (p - (start + (end - mid)))]
            } else {
                before[p]
            }
        by {};
    }
}

/// Helper predicate: `a[a_start..a_start + len] == b[b_start..b_start + len]`.
spec fn block_eq(a: Seq<u8>, a_start: int, b: Seq<u8>, b_start: int, len: int) -> bool {
    forall|p: int| a_start <= p < a_start + len ==> a[p] == b[b_start + (p - a_start)]
}

/// Swaps `[dir_start .. dir_start + dir_len]` (followed by optional dead gap up to `payload_start`)
/// with `[payload_start .. payload_start + payload_len]`, leaving:
/// - payload at `[dir_start .. dir_start + payload_len]`
/// - dir at `[dir_start + payload_len .. dir_start + payload_len + dir_len]`
/// Uses a fast 64-byte stack buffer when `dir_len <= 64` (all `B <= 32`) and falls back to
/// in-place 3-reversal rotation for larger chunks (`B > 32`).
#[inline(never)]
fn swap_dir_and_left_payload(
    buf: &mut [u8],
    dir_start: u32,
    dir_len: u32,
    payload_start: u32,
    payload_len: u32,
)
    requires
        dir_start as int + dir_len as int <= payload_start as int,
        payload_start as int + payload_len as int <= old(buf).len(),
        payload_start as int + payload_len as int <= u32::MAX,
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len() && !(dir_start <= p < payload_start + payload_len)
            ==> final(buf)@[p] == old(buf)@[p],
        block_eq(final(buf)@, dir_start as int, old(buf)@, payload_start as int, payload_len as int),
        block_eq(
            final(buf)@,
            dir_start as int + payload_len as int,
            old(buf)@,
            dir_start as int,
            dir_len as int,
        ),
{
    let ghost before = buf@;
    if dir_len == 0 {
        if payload_len > 0 && dir_start != payload_start {
            let _ = move_bytes(
                buf,
                Span { start: payload_start, end: payload_start + payload_len },
                dir_start,
            );
        }
        return;
    }
    if payload_len == 0 {
        return;
    }
    if dir_len <= 64 {
        let mut tmp: [u8; 64] = zero_array_64!();
        let dl = dir_len as usize;
        {
            let (_, tail) = buf.split_at(dir_start as usize);
            let (dir_src, _) = tail.split_at(dl);
            let (tmp_dst, _) = tmp.split_at_mut(dl);
            encode_bytes(dir_src, tmp_dst);
        }
        let _ = move_bytes(
            buf,
            Span { start: payload_start, end: payload_start + payload_len },
            dir_start,
        );
        let (tmp_src, _) = tmp.split_at_mut(dl);
        copy_slice_into(buf, (dir_start + payload_len) as usize, tmp_src);
        proof {
            assert forall|p: int| 0 <= p < before.len() && !(dir_start <= p < payload_start + payload_len)
                implies #[trigger] buf@[p] == before[p]
            by {};
            assert(block_eq(buf@, dir_start as int, before, payload_start as int, payload_len as int));
            assert(block_eq(
                buf@,
                dir_start as int + payload_len as int,
                before,
                dir_start as int,
                dir_len as int,
            )) by {
                assert forall|p: int|
                    dir_start + payload_len <= p < dir_start + payload_len + dir_len
                    implies buf@[p] == before[dir_start + (p - (dir_start + payload_len))]
                by {
                    let k = p - (dir_start + payload_len);
                    assert(tmp_src@[k] == before[dir_start + k]);
                };
            };
        }
    } else {
        if dir_start + dir_len < payload_start {
            let _ = move_bytes(
                buf,
                Span { start: payload_start, end: payload_start + payload_len },
                dir_start + dir_len,
            );
        }
        rotate_left_bytes(
            buf,
            dir_start as usize,
            (dir_start + dir_len) as usize,
            (dir_start + dir_len + payload_len) as usize,
        );
    }
}

/// Moves 4 disjoint ordered source blocks to 4 disjoint ordered destination blocks in-place
/// with zero temporary buffer using the 2-pass (left-movers ascending, right-movers descending)
/// schedule.
#[inline(never)]
fn move_4_ordered_blocks(
    buf: &mut [u8],
    s: [u32; 4],
    t: [u32; 4],
    l: [u32; 4],
)
    requires
        s[0] as int + l[0] as int <= s[1] as int,
        s[1] as int + l[1] as int <= s[2] as int,
        s[2] as int + l[2] as int <= s[3] as int,
        s[3] as int + l[3] as int <= old(buf).len(),
        s[3] as int + l[3] as int <= u32::MAX,
        t[0] as int + l[0] as int <= t[1] as int,
        t[1] as int + l[1] as int <= t[2] as int,
        t[2] as int + l[2] as int <= t[3] as int,
        t[3] as int + l[3] as int <= old(buf).len(),
        t[3] as int + l[3] as int <= u32::MAX,
    ensures
        final(buf).len() == old(buf).len(),
        block_eq(final(buf)@, t[0] as int, old(buf)@, s[0] as int, l[0] as int),
        block_eq(final(buf)@, t[1] as int, old(buf)@, s[1] as int, l[1] as int),
        block_eq(final(buf)@, t[2] as int, old(buf)@, s[2] as int, l[2] as int),
        block_eq(final(buf)@, t[3] as int, old(buf)@, s[3] as int, l[3] as int),
        forall|p: int| 0 <= p < old(buf).len()
            && !(t[0] <= p < t[0] + l[0])
            && !(t[1] <= p < t[1] + l[1])
            && !(t[2] <= p < t[2] + l[2])
            && !(t[3] <= p < t[3] + l[3])
            ==> final(buf)@[p] == old(buf)@[p],
{
    let ghost before = buf@;

    // Pass 1 (ascending): move every block with `t[k] < s[k]` left.
    let mut k: usize = 0;
    while k < 4
        invariant
            k <= 4,
            buf.len() == before.len(),
            s[0] as int + l[0] as int <= s[1] as int,
            s[1] as int + l[1] as int <= s[2] as int,
            s[2] as int + l[2] as int <= s[3] as int,
            s[3] as int + l[3] as int <= before.len(),
            s[3] as int + l[3] as int <= u32::MAX,
            t[0] as int + l[0] as int <= t[1] as int,
            t[1] as int + l[1] as int <= t[2] as int,
            t[2] as int + l[2] as int <= t[3] as int,
            t[3] as int + l[3] as int <= before.len(),
            t[3] as int + l[3] as int <= u32::MAX,
            // Blocks j < k with t[j] < s[j] are already at their destination.
            (0 < k && t[0] < s[0]) ==> block_eq(buf@, t[0] as int, before, s[0] as int, l[0] as int),
            (1 < k && t[1] < s[1]) ==> block_eq(buf@, t[1] as int, before, s[1] as int, l[1] as int),
            (2 < k && t[2] < s[2]) ==> block_eq(buf@, t[2] as int, before, s[2] as int, l[2] as int),
            (3 < k && t[3] < s[3]) ==> block_eq(buf@, t[3] as int, before, s[3] as int, l[3] as int),
            // Every block j not yet moved (j >= k, or t[j] >= s[j]) is still intact at s[j].
            (0 >= k || t[0] >= s[0]) ==> block_eq(buf@, s[0] as int, before, s[0] as int, l[0] as int),
            (1 >= k || t[1] >= s[1]) ==> block_eq(buf@, s[1] as int, before, s[1] as int, l[1] as int),
            (2 >= k || t[2] >= s[2]) ==> block_eq(buf@, s[2] as int, before, s[2] as int, l[2] as int),
            (3 >= k || t[3] >= s[3]) ==> block_eq(buf@, s[3] as int, before, s[3] as int, l[3] as int),
            // Outside all destinations of moved blocks, buffer is unchanged.
            forall|p: int| 0 <= p < before.len()
                && !((0 < k && t[0] < s[0]) && t[0] <= p < t[0] + l[0])
                && !((1 < k && t[1] < s[1]) && t[1] <= p < t[1] + l[1])
                && !((2 < k && t[2] < s[2]) && t[2] <= p < t[2] + l[2])
                && !((3 < k && t[3] < s[3]) && t[3] <= p < t[3] + l[3])
                ==> #[trigger] buf@[p] == before[p],
        decreases 4 - k,
    {
        if t[k] < s[k] && l[k] > 0 {
            let _ = move_bytes(buf, Span { start: s[k], end: s[k] + l[k] }, t[k]);
        }
        k += 1;
    }

    // Pass 2 (descending): move every block with `t[k] > s[k]` right.
    let mut r: usize = 4;
    while r > 0
        invariant
            0 <= r <= 4,
            buf.len() == before.len(),
            s[0] as int + l[0] as int <= s[1] as int,
            s[1] as int + l[1] as int <= s[2] as int,
            s[2] as int + l[2] as int <= s[3] as int,
            s[3] as int + l[3] as int <= before.len(),
            s[3] as int + l[3] as int <= u32::MAX,
            t[0] as int + l[0] as int <= t[1] as int,
            t[1] as int + l[1] as int <= t[2] as int,
            t[2] as int + l[2] as int <= t[3] as int,
            t[3] as int + l[3] as int <= before.len(),
            t[3] as int + l[3] as int <= u32::MAX,
            // Blocks j >= r OR with t[j] <= s[j] are already at their final destination.
            (0 >= r || t[0] <= s[0]) ==> block_eq(buf@, t[0] as int, before, s[0] as int, l[0] as int),
            (1 >= r || t[1] <= s[1]) ==> block_eq(buf@, t[1] as int, before, s[1] as int, l[1] as int),
            (2 >= r || t[2] <= s[2]) ==> block_eq(buf@, t[2] as int, before, s[2] as int, l[2] as int),
            (3 >= r || t[3] <= s[3]) ==> block_eq(buf@, t[3] as int, before, s[3] as int, l[3] as int),
            // Blocks j < r with t[j] > s[j] are still intact at s[j].
            (0 < r && t[0] > s[0]) ==> block_eq(buf@, s[0] as int, before, s[0] as int, l[0] as int),
            (1 < r && t[1] > s[1]) ==> block_eq(buf@, s[1] as int, before, s[1] as int, l[1] as int),
            (2 < r && t[2] > s[2]) ==> block_eq(buf@, s[2] as int, before, s[2] as int, l[2] as int),
            (3 < r && t[3] > s[3]) ==> block_eq(buf@, s[3] as int, before, s[3] as int, l[3] as int),
            // Outside all 4 destinations, buffer is unchanged.
            forall|p: int| 0 <= p < before.len()
                && !(t[0] <= p < t[0] + l[0])
                && !(t[1] <= p < t[1] + l[1])
                && !(t[2] <= p < t[2] + l[2])
                && !(t[3] <= p < t[3] + l[3])
                ==> #[trigger] buf@[p] == before[p],
        decreases r,
    {
        r -= 1;
        if t[r] > s[r] && l[r] > 0 {
            let _ = move_bytes(buf, Span { start: s[r], end: s[r] + l[r] }, t[r]);
        }
    }
}

// ===========================================================================
// Public Validation & Read Primitives
// ===========================================================================

/// Validates the complete wire structure of a chunked variable `List`/`Map`/`Set` region.
///
/// Returns `Ok(count)` iff `bytes` is structurally valid for `max_chunk_items`:
/// - `1 <= max_chunk_items <= CHUNK_COUNT_MASK` (`32_767`),
/// - `count == 0` has exact length 4,
/// - `count > 0` has `chunk_count >= 1`, strictly increasing `cum_items` summing to `count`,
///   strictly increasing outer `end` offsets `<= total_chunks_len`,
/// - every chunk has `1 <= n <= max_chunk_items`, canonical narrow/wide flag
///   (`wide == (payload_len > 32_767)`), and monotonic inner ends `<= payload_len`.
#[inline(never)]
pub fn validate_chunked_list_structure(
    bytes: &[u8],
    max_chunk_items: u16,
) -> (result: Result<u32>)
    ensures
        result.is_ok() == chunked_list_valid(bytes@, max_chunk_items),
        result.is_ok() ==> result.unwrap() as int == le_word(bytes@, 0),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunk_entry_valid);
    if max_chunk_items == 0 || max_chunk_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let len = bytes.len() as u32;
    let count = match read_u32(bytes, 0) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if count == 0 {
        if len != 4 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
        return Ok(0);
    }
    let chunk_count = match read_u32(bytes, 4) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if chunk_count == 0 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    let chunks_base = match checked_chunks_base(chunk_count, len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let outer_entries = chunk_count - 1;
    let total_chunks_len = len - chunks_base;

    let mut prev_cum: u32 = 0;
    let mut prev_end: u32 = 0;
    let mut c: u32 = 0;

    while c < chunk_count
        invariant
            1 <= max_chunk_items <= CHUNK_COUNT_MASK,
            len == bytes.len() <= u32::MAX,
            count == le_word(bytes@, 0),
            count > 0,
            chunk_count == le_word(bytes@, 4),
            chunk_count >= 1,
            outer_entries == chunk_count - 1,
            chunks_base as int == 8 + (chunk_count as int - 1) * 8,
            chunks_base <= len,
            total_chunks_len == len - chunks_base,
            c <= chunk_count,
            c < chunk_count ==> prev_cum as int == spec_chunk_prev_cum(bytes@, c as int),
            c < chunk_count ==> prev_end as int == spec_chunk_rel_start(bytes@, c as int),
            prev_end <= total_chunks_len,
            forall|k: int| 0 <= k < c ==> #[trigger] chunk_entry_valid(
                bytes@,
                count as int,
                chunk_count as int,
                chunks_base as int,
                total_chunks_len as int,
                max_chunk_items,
                k,
            ),
        decreases chunk_count - c,
    {
        let (cum, end) = if c < outer_entries {
            let off = 8 + (c as usize) * 8;
            (read_contained_word(bytes, off), read_contained_word(bytes, off + 4))
        } else {
            (count, total_chunks_len)
        };
        if cum <= prev_cum || (c < outer_entries && cum >= count) {
            let err_off = if c < outer_entries { 8 + c * 8 } else { 0 };
            proof {
                reveal(chunk_entry_valid);
                assert(!chunk_entry_valid(
                    bytes@, count as int, chunk_count as int, chunks_base as int,
                    total_chunks_len as int, max_chunk_items, c as int,
                ));
                assert(!chunked_list_valid(bytes@, max_chunk_items));
            }
            return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
        }
        if end <= prev_end || end > total_chunks_len {
            let err_off = if c < outer_entries { 8 + c * 8 + 4 } else { chunks_base };
            proof {
                reveal(chunk_entry_valid);
                assert(!chunk_entry_valid(
                    bytes@, count as int, chunk_count as int, chunks_base as int,
                    total_chunks_len as int, max_chunk_items, c as int,
                ));
                assert(!chunked_list_valid(bytes@, max_chunk_items));
            }
            return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
        }

        let abs_start = chunks_base + prev_end;
        let abs_end = chunks_base + end;
        let expected_n = cum - prev_cum;

        let (n, wide, _dir_bytes, payload_len) = match parse_chunk_header(bytes, abs_start, abs_end, max_chunk_items) {
            Ok(v) => v,
            Err(e) => {
                proof {
                    reveal(chunk_valid);
                    reveal(chunk_entry_valid);
                    assert(!chunk_valid(bytes@, abs_start as int, abs_end as int, expected_n as int, max_chunk_items));
                    assert(!chunk_entry_valid(
                        bytes@, count as int, chunk_count as int, chunks_base as int,
                        total_chunks_len as int, max_chunk_items, c as int,
                    ));
                    assert(!chunked_list_valid(bytes@, max_chunk_items));
                }
                return Err(e);
            },
        };
        if (n as u32) != expected_n {
            proof {
                reveal(chunk_valid);
                reveal(chunk_entry_valid);
                assert(!chunk_valid(bytes@, abs_start as int, abs_end as int, expected_n as int, max_chunk_items));
                assert(!chunk_entry_valid(
                    bytes@, count as int, chunk_count as int, chunks_base as int,
                    total_chunks_len as int, max_chunk_items, c as int,
                ));
                assert(!chunked_list_valid(bytes@, max_chunk_items));
            }
            return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
        }
        match check_inner_ends_monotonic(bytes, abs_start, n, wide, payload_len) {
            Ok(()) => {},
            Err(e) => {
                proof {
                    reveal(chunk_valid);
                    reveal(chunk_entry_valid);
                    assert(!chunk_valid(bytes@, abs_start as int, abs_end as int, expected_n as int, max_chunk_items));
                    assert(!chunk_entry_valid(
                        bytes@, count as int, chunk_count as int, chunks_base as int,
                        total_chunks_len as int, max_chunk_items, c as int,
                    ));
                    assert(!chunked_list_valid(bytes@, max_chunk_items));
                }
                return Err(e);
            },
        }

        proof {
            assert(chunk_valid(bytes@, abs_start as int, abs_end as int, expected_n as int, max_chunk_items)) by {
                reveal(chunk_valid);
            };
            lemma_establish_chunk_entry_valid(
                bytes@, count as int, chunk_count as int, chunks_base as int,
                total_chunks_len as int, max_chunk_items, c as int,
            );
        }

        prev_cum = cum;
        prev_end = end;
        c += 1;
    }

    Ok(count)
}

/// Validates a chunked variable `List<Str>`/`Set<Str>` region by checking complete list structure and
/// delegating per-chunk batched UTF-8 + inner boundary validation to
/// `validate_utf8_u16_boundaries` (one UTF-8 scan per chunk payload).
///
/// On `Ok(count)`, every string element in every chunk is proven to be valid UTF-8.
#[inline(never)]
pub fn validate_chunked_str_list(
    bytes: &[u8],
    max_chunk_items: u16,
) -> (result: Result<u32>)
    ensures
        result.is_ok() ==> chunked_str_list_all_utf8(bytes@, max_chunk_items),
        result.is_ok() ==> result.unwrap() as int == le_word(bytes@, 0),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunk_entry_valid);
    hide(chunk_all_items_utf8);
    hide(chunk_entry_utf8);
    if max_chunk_items == 0 || max_chunk_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let len = bytes.len() as u32;
    let count = match read_u32(bytes, 0) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if count == 0 {
        if len != 4 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
        return Ok(0);
    }
    let chunk_count = match read_u32(bytes, 4) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if chunk_count == 0 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    let chunks_base = match checked_chunks_base(chunk_count, len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let outer_entries = chunk_count - 1;
    let total_chunks_len = len - chunks_base;

    let mut prev_cum: u32 = 0;
    let mut prev_end: u32 = 0;
    let mut c: u32 = 0;

    while c < chunk_count
        invariant
            1 <= max_chunk_items <= CHUNK_COUNT_MASK,
            len == bytes.len() <= u32::MAX,
            count == le_word(bytes@, 0),
            count > 0,
            chunk_count == le_word(bytes@, 4),
            chunk_count >= 1,
            outer_entries == chunk_count - 1,
            chunks_base as int == 8 + (chunk_count as int - 1) * 8,
            chunks_base <= len,
            total_chunks_len == len - chunks_base,
            c <= chunk_count,
            c < chunk_count ==> prev_cum as int == spec_chunk_prev_cum(bytes@, c as int),
            c < chunk_count ==> prev_end as int == spec_chunk_rel_start(bytes@, c as int),
            prev_end <= total_chunks_len,
            forall|k: int| 0 <= k < c ==> #[trigger] chunk_entry_valid(
                bytes@,
                count as int,
                chunk_count as int,
                chunks_base as int,
                total_chunks_len as int,
                max_chunk_items,
                k,
            ),
            forall|k: int| 0 <= k < c ==> #[trigger] chunk_entry_utf8(
                bytes@,
                chunk_count as int,
                chunks_base as int,
                total_chunks_len as int,
                k,
            ),
        decreases chunk_count - c,
    {
        let (cum, end) = if c < outer_entries {
            let off = 8 + (c as usize) * 8;
            (read_contained_word(bytes, off), read_contained_word(bytes, off + 4))
        } else {
            (count, total_chunks_len)
        };
        if cum <= prev_cum || (c < outer_entries && cum >= count) {
            let err_off = if c < outer_entries { 8 + c * 8 } else { 0 };
            return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
        }
        if end <= prev_end || end > total_chunks_len {
            let err_off = if c < outer_entries { 8 + c * 8 + 4 } else { chunks_base };
            return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
        }

        let abs_start = chunks_base + prev_end;
        let abs_end = chunks_base + end;
        let expected_n = cum - prev_cum;

        let (n, wide, dir_bytes, payload_len) = match parse_chunk_header(bytes, abs_start, abs_end, max_chunk_items) {
            Ok(v) => v,
            Err(e) => return Err(e),
        };
        if (n as u32) != expected_n {
            return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
        }

        let payload_start = abs_start + dir_bytes;
        let (_, after_hdr) = bytes.split_at((abs_start + 2) as usize);
        let (end_words_le, after_dir) = after_hdr.split_at((dir_bytes - 2) as usize);
        let (payload_slice, _) = after_dir.split_at(payload_len as usize);
        match validate_utf8_u16_boundaries(payload_slice, end_words_le, (n - 1) as u32, wide) {
            Ok(()) => {},
            Err(e) => return Err(e.rebase(payload_start)),
        }

        proof {
            assert(end_words_le@ =~= bytes@.subrange(abs_start as int + 2, payload_start as int));
            assert(payload_slice@ =~= bytes@.subrange(payload_start as int, abs_end as int));
            lemma_encoded_boundaries_to_chunk_utf8(
                bytes@,
                abs_start as int,
                abs_end as int,
                expected_n as int,
                max_chunk_items,
                end_words_le@,
                payload_slice@,
            );
            lemma_establish_chunk_entry_valid(
                bytes@, count as int, chunk_count as int, chunks_base as int,
                total_chunks_len as int, max_chunk_items, c as int,
            );
            assert(chunk_entry_utf8(bytes@, chunk_count as int, chunks_base as int, total_chunks_len as int, c as int)) by {
                reveal(chunk_entry_utf8);
            };
        }

        prev_cum = cum;
        prev_end = end;
        c += 1;
    }

    Ok(count)
}

/// Reads and validates the outer header of a chunked variable `List`/`Map`/`Set` region, returning `(count, chunk_count)`.
///
/// - When `count == 0`, validates exact length `4` and returns `Ok((0, 0))`.
/// - When `count > 0`, validates `chunk_count >= 1` and that the outer directory fits inside `bytes`.
#[inline(always)]
pub fn read_outer_header(bytes: &[u8]) -> (result: Result<(u32, u32)>)
    ensures
        match result {
            Ok((count, chunk_count)) => {
                &&& 4 <= bytes@.len() <= u32::MAX
                &&& count as int == le_word(bytes@, 0)
                &&& if count == 0 {
                    chunk_count == 0 && bytes@.len() == 4
                } else {
                    &&& bytes@.len() >= 8
                    &&& chunk_count as int == le_word(bytes@, 4)
                    &&& chunk_count >= 1
                    &&& 8 + (chunk_count as int - 1) * 8 <= bytes@.len()
                }
            },
            Err(_) => true,
        },
    no_unwind
{
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let len = bytes.len() as u32;
    let count = match read_u32(bytes, 0) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if count == 0 {
        if len != 4 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
        return Ok((0, 0));
    }
    let chunk_count = match read_u32(bytes, 4) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if chunk_count == 0 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    let _chunks_base = match checked_chunks_base(chunk_count, len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    Ok((count, chunk_count))
}

/// Reads and validates metadata for chunk `chunk_idx` in `O(1)` time (zero loops).
///
/// Validates chunk bounds, chunk header, `1 <= n_items <= block_size`, canonical narrow/wide flag,
/// and inner directory containment.
#[inline(always)]
pub fn read_chunk_meta(
    bytes: &[u8],
    block_size: u16,
    chunk_idx: u32,
) -> (result: Result<ChunkMeta>)
    ensures
        match result {
            Ok(meta) => {
                let chunk_count = le_word(bytes@, 4);
                let chunks_base = 8 + (chunk_count - 1) * 8;
                let dir_bytes = spec_chunk_dir_bytes(meta.n_items as int, meta.wide);
                &&& 1 <= block_size <= CHUNK_COUNT_MASK
                &&& 8 <= bytes@.len() <= u32::MAX
                &&& le_word(bytes@, 0) > 0
                &&& chunk_count >= 1
                &&& chunk_idx < chunk_count
                &&& chunks_base <= meta.chunk_start
                &&& meta.chunk_start < meta.chunk_end
                &&& meta.chunk_end <= bytes@.len()
                &&& 1 <= meta.n_items <= block_size
                &&& meta.inner_dir_off == meta.chunk_start + 2
                &&& meta.payload_start as int == meta.chunk_start as int + dir_bytes
                &&& meta.payload_start <= meta.chunk_end
                &&& meta.payload_len == meta.chunk_end - meta.payload_start
                &&& meta.wide == (meta.payload_len > NARROW_PAYLOAD_LIMIT)
                &&& meta.n_items as int == le_u16(bytes@, meta.chunk_start as int) % 32768
                &&& meta.wide == (le_u16(bytes@, meta.chunk_start as int) >= 32768)
            },
            Err(_) => true,
        },
    no_unwind
{
    if block_size == 0 || block_size > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let (count, chunk_count) = match read_outer_header(bytes) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if count == 0 || chunk_idx >= chunk_count {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let len = bytes.len() as u32;
    let outer_entries = chunk_count - 1;
    let chunks_base = 8 + outer_entries * 8;
    let total_chunks_len = len - chunks_base;

    let rel_start = if chunk_idx == 0 {
        0u32
    } else {
        read_contained_word(bytes, 8 + ((chunk_idx - 1) as usize) * 8 + 4)
    };
    let rel_end = if chunk_idx == outer_entries {
        total_chunks_len
    } else {
        read_contained_word(bytes, 8 + (chunk_idx as usize) * 8 + 4)
    };
    if rel_start >= rel_end || rel_end > total_chunks_len {
        let err_off = if chunk_idx < outer_entries { 8 + chunk_idx * 8 + 4 } else { chunks_base };
        return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
    }
    let abs_start = chunks_base + rel_start;
    let abs_end = chunks_base + rel_end;
    let (n_items, wide, dir_bytes, payload_len) =
        match parse_chunk_header(bytes, abs_start, abs_end, block_size) {
            Ok(v) => v,
            Err(e) => return Err(e),
        };
    Ok(ChunkMeta {
        chunk_start: abs_start,
        chunk_end: abs_end,
        n_items,
        wide,
        inner_dir_off: abs_start + 2,
        payload_start: abs_start + dir_bytes,
        payload_len,
    })
}

/// Returns the exact byte `Span` of item `local_idx` inside the chunk described by `meta` in `O(1)` time.
///
/// Validates `local_idx < meta.n_items`, `meta` geometry against `bytes`, and monotonic inner bounds.
#[inline(always)]
pub fn chunk_item_span(
    bytes: &[u8],
    meta: ChunkMeta,
    local_idx: u16,
) -> (result: Result<Span>)
    ensures
        match result {
            Ok(span) => {
                &&& 1 <= meta.n_items <= CHUNK_COUNT_MASK
                &&& local_idx < meta.n_items
                &&& meta.payload_start <= span.start
                &&& span.start <= span.end
                &&& span.end <= meta.chunk_end
                &&& meta.chunk_end <= bytes@.len()
                &&& span.start as int == meta.payload_start as int
                    + spec_item_rel_start(bytes@, meta.chunk_start as int, meta.wide, local_idx as int)
                &&& span.end as int == meta.payload_start as int
                    + spec_item_rel_end(
                        bytes@,
                        meta.chunk_start as int,
                        meta.wide,
                        meta.n_items as int,
                        meta.payload_len as int,
                        local_idx as int,
                    )
            },
            Err(_) => true,
        },
    no_unwind
{
    if meta.n_items == 0 || meta.n_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidBoundary, meta.chunk_start));
    }
    if local_idx >= meta.n_items {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let dir_bytes = chunk_dir_bytes(meta.n_items, meta.wide);
    let expected_payload_start = match meta.chunk_start.checked_add(dir_bytes) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, meta.chunk_start)),
    };
    let expected_chunk_end = match expected_payload_start.checked_add(meta.payload_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, meta.chunk_start)),
    };
    if meta.inner_dir_off != meta.chunk_start + 2
        || meta.payload_start != expected_payload_start
        || meta.chunk_end != expected_chunk_end
        || (meta.chunk_end as usize) > bytes.len()
    {
        return Err(Error::new(ErrorKind::InvalidBoundary, meta.chunk_start));
    }
    let rel_start = if local_idx == 0 {
        0u32
    } else {
        read_inner_end_contained(bytes, meta.chunk_start as usize, meta.wide, local_idx - 1)
    };
    let rel_end = if local_idx + 1 == meta.n_items {
        meta.payload_len
    } else {
        read_inner_end_contained(bytes, meta.chunk_start as usize, meta.wide, local_idx)
    };
    if rel_start > rel_end || rel_end > meta.payload_len {
        return Err(Error::new(ErrorKind::InvalidBoundary, meta.chunk_start));
    }
    Ok(Span {
        start: meta.payload_start + rel_start,
        end: meta.payload_start + rel_end,
    })
}

/// Locates item `index` via `O(log(chunk_count))` outer binary search and `O(1)`
/// intra-chunk directory indexing.
#[inline(never)]
pub fn lookup_item(
    bytes: &[u8],
    index: u32,
    max_chunk_items: u16,
) -> (result: Result<ChunkLocation>)
    ensures
        match result {
            Ok(loc) => {
                let dir_bytes = spec_chunk_dir_bytes(loc.chunk_items as int, loc.chunk_wide);
                let chunk_len = loc.chunk_span.end as int - loc.chunk_span.start as int;
                let payload_len = chunk_len - dir_bytes;
                let chunk_count = le_word(bytes@, 4);
                let chunks_base = 8 + (chunk_count - 1) * 8;
                &&& bytes@.len() >= 8
                &&& bytes@.len() <= u32::MAX
                &&& le_word(bytes@, 0) > 0
                &&& chunk_count >= 1
                &&& loc.chunk_idx < chunk_count
                &&& chunks_base <= loc.chunk_span.start
                &&& loc.chunk_span.start < loc.chunk_span.end
                &&& dir_bytes <= chunk_len
                &&& loc.chunk_span.start + dir_bytes <= loc.item_span.start
                &&& loc.item_span.start <= loc.item_span.end
                &&& loc.item_span.end <= loc.chunk_span.end
                &&& loc.chunk_span.end <= bytes@.len()
                &&& 1 <= loc.chunk_items <= max_chunk_items
                &&& loc.item_in_chunk < loc.chunk_items
                &&& loc.chunk_wide == (payload_len > NARROW_PAYLOAD_LIMIT as int)
                &&& loc.item_span.start as int == loc.chunk_span.start as int + dir_bytes
                    + spec_item_rel_start(bytes@, loc.chunk_span.start as int, loc.chunk_wide, loc.item_in_chunk as int)
                &&& loc.item_span.end as int == loc.chunk_span.start as int + dir_bytes
                    + spec_item_rel_end(bytes@, loc.chunk_span.start as int, loc.chunk_wide, loc.chunk_items as int, payload_len, loc.item_in_chunk as int)
                &&& spec_chunk_prev_cum(bytes@, loc.chunk_idx as int) + loc.item_in_chunk as int == index as int
            },
            Err(_) => true,
        },
    no_unwind
{
    if max_chunk_items == 0 || max_chunk_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let len = bytes.len() as u32;
    let count = match read_u32(bytes, 0) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if count == 0 {
        if len != 4 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    if index >= count {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let chunk_count = match read_u32(bytes, 4) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if chunk_count == 0 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    let chunks_base = match checked_chunks_base(chunk_count, len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let outer_entries = chunk_count - 1;
    let total_chunks_len = len - chunks_base;

    let mut lo: u32 = 0;
    let mut hi: u32 = outer_entries;
    while lo < hi
        invariant
            lo <= hi <= outer_entries,
            outer_entries == chunk_count - 1,
            chunks_base as int == 8 + (outer_entries as int) * 8,
            chunks_base <= len == bytes.len(),
        decreases hi - lo,
    {
        let mid = lo + (hi - lo) / 2;
        let cum = read_contained_word(bytes, 8 + (mid as usize) * 8);
        if cum <= index {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let chunk_idx = lo;

    let (prev_cum, rel_start) = if chunk_idx == 0 {
        (0u32, 0u32)
    } else {
        let p = 8 + ((chunk_idx - 1) as usize) * 8;
        (read_contained_word(bytes, p), read_contained_word(bytes, p + 4))
    };
    let (next_cum, rel_end) = if chunk_idx == outer_entries {
        (count, total_chunks_len)
    } else {
        let p = 8 + (chunk_idx as usize) * 8;
        (read_contained_word(bytes, p), read_contained_word(bytes, p + 4))
    };

    if rel_start >= rel_end || rel_end > total_chunks_len || prev_cum >= next_cum || index < prev_cum || index >= next_cum {
        let err_off = if chunk_idx < outer_entries { 8 + chunk_idx * 8 } else { chunks_base };
        return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
    }

    let abs_start = chunks_base + rel_start;
    let abs_end = chunks_base + rel_end;
    let (n, wide, dir_bytes, payload_len) = match parse_chunk_header(bytes, abs_start, abs_end, max_chunk_items) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if next_cum - prev_cum != n as u32 {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }
    let local_u32 = index - prev_cum;
    if local_u32 >= n as u32 {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }
    let local = local_u32 as u16;
    let item_start = if local == 0 {
        0u32
    } else {
        read_inner_end_contained(bytes, abs_start as usize, wide, local - 1)
    };
    let item_end = if local + 1 == n {
        payload_len
    } else {
        read_inner_end_contained(bytes, abs_start as usize, wide, local)
    };
    if item_start > item_end || item_end > payload_len {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }
    let payload_abs = abs_start + dir_bytes;
    Ok(ChunkLocation {
        chunk_idx,
        chunk_span: Span { start: abs_start, end: abs_end },
        item_in_chunk: local,
        item_span: Span { start: payload_abs + item_start, end: payload_abs + item_end },
        chunk_items: n,
        chunk_wide: wide,
    })
}

// ===========================================================================
// Public In-Place Mutation Primitives (zero writes on error: Zero Writes on `Err`)
// ===========================================================================

/// Validates that all outer directory `end` entries in `[start_k .. outer_entries)` satisfy
/// `min_end <= end <= total_chunks_len` and `min_cum <= cum <= max_cum`.
#[inline(always)]
fn check_outer_suffix(
    buf: &[u8],
    start_k: u32,
    outer_entries: u32,
    min_end: u32,
    total_chunks_len: u32,
    min_cum: u32,
    max_cum: u32,
) -> (res: Result<()>)
    requires
        start_k <= outer_entries,
        8 + (outer_entries as int) * 8 <= buf.len(),
        min_end <= total_chunks_len,
    ensures
        res.is_ok() ==> forall|k: int| start_k <= k < outer_entries ==> {
            let cum = #[trigger] spec_outer_cum(buf@, k);
            let end = spec_outer_end(buf@, k);
            min_cum <= cum <= max_cum && min_end <= end <= total_chunks_len
        },
    no_unwind
{
    let mut k = start_k;
    while k < outer_entries
        invariant
            start_k <= k <= outer_entries,
            8 + (outer_entries as int) * 8 <= buf.len(),
            min_end <= total_chunks_len,
            forall|j: int| start_k <= j < k ==> {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                min_cum <= cum <= max_cum && min_end <= end <= total_chunks_len
            },
        decreases outer_entries - k,
    {
        let off = 8 + (k as usize) * 8;
        let cum = read_contained_word(buf, off);
        let end = read_contained_word(buf, off + 4);
        if cum < min_cum || cum > max_cum || end < min_end || end > total_chunks_len {
            return Err(Error::new(ErrorKind::InvalidBoundary, off as u32));
        }
        k += 1;
    }
    Ok(())
}

/// Compacts left inner ends (`0..left_n - 1`) in place from wide `u32` to narrow `u16`.
#[inline(always)]
fn split_compact_left_ends(
    buf: &mut [u8],
    abs_start: u32,
    left_n: u16,
    Ghost(n): Ghost<u16>,
    Ghost(old_payload_len): Ghost<u32>,
    Ghost(split_payload_off): Ghost<u32>,
)
    requires
        1 <= left_n < n <= CHUNK_COUNT_MASK,
        split_payload_off <= NARROW_PAYLOAD_LIMIT,
        abs_start as int + spec_chunk_dir_bytes(n as int, true) + old_payload_len as int <= old(buf).len(),
        abs_start as int + spec_chunk_dir_bytes(n as int, true) + old_payload_len as int <= u32::MAX,
        forall|j: int| 0 <= j < left_n - 1 ==>
            0 <= #[trigger] spec_inner_end(old(buf)@, abs_start as int, true, j) <= split_payload_off,
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(abs_start + 2 <= p < abs_start + 2 + (left_n - 1) * 2)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        inner_ends_bounded(final(buf)@, abs_start as int, left_n as int, false, split_payload_off as int),
        forall|j: int| 0 <= j < left_n - 1 ==>
            #[trigger] spec_inner_end(final(buf)@, abs_start as int, false, j)
                == spec_inner_end(old(buf)@, abs_start as int, true, j),
    no_unwind
{
    let ghost orig = buf@;
    let cnt = left_n - 1;
    let mut i: u16 = 0;
    while i < cnt
        invariant
            i <= cnt,
            cnt == left_n - 1,
            1 <= left_n < n <= CHUNK_COUNT_MASK,
            split_payload_off <= NARROW_PAYLOAD_LIMIT,
            abs_start as int + spec_chunk_dir_bytes(n as int, true) + old_payload_len as int <= buf.len(),
            abs_start as int + spec_chunk_dir_bytes(n as int, true) + old_payload_len as int <= u32::MAX,
            buf.len() == orig.len(),
            forall|j: int| 0 <= j < left_n - 1 ==>
                0 <= #[trigger] spec_inner_end(orig, abs_start as int, true, j) <= split_payload_off,
            forall|p: int| 0 <= p < orig.len()
                && !(abs_start + 2 <= p < abs_start + 2 + i * 2)
                ==> #[trigger] buf@[p] == orig[p],
            forall|j: int| 0 <= j < i ==>
                0 <= #[trigger] spec_inner_end(buf@, abs_start as int, false, j) <= split_payload_off
                && spec_inner_end(buf@, abs_start as int, false, j) == spec_inner_end(orig, abs_start as int, true, j),
        decreases cnt - i,
    {
        let ghost pre = buf@;
        proof {
            assert(abs_start + 2 + i * 2 <= abs_start + 2 + i * 4);
            assert(le_word(buf@, abs_start as int + 2 + i as int * 4)
                == le_word(orig, abs_start as int + 2 + i as int * 4));
            assert(spec_inner_end(orig, abs_start as int, true, i as int) <= split_payload_off);
        }
        let e = read_inner_end_contained(buf, abs_start as usize, true, i);
        write_inner_end_contained(buf, abs_start as usize, false, i, e);
        proof {
            assert forall|j: int| 0 <= j < i implies
                0 <= #[trigger] spec_inner_end(buf@, abs_start as int, false, j) <= split_payload_off
                && spec_inner_end(buf@, abs_start as int, false, j) == spec_inner_end(orig, abs_start as int, true, j)
            by {
                lemma_spec_inner_end_eq(buf@, pre, abs_start as int, false, j);
            };
        }
        i += 1;
    }
}

/// Rewrites and compacts right inner ends (`left_n..n - 1`) in place at `old_r_start`,
spec fn spec_entry_width(wide: bool) -> int {
    if wide { 4 } else { 2 }
}

/// Compacts right-half inner directory ends in place,
/// subtracting `split_payload_off` from every entry.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn split_compact_right_ends(
    buf: &mut [u8],
    abs_start: u32,
    left_n: u16,
    right_n: u16,
    old_wide: bool,
    right_wide: bool,
    split_payload_off: u32,
    Ghost(n): Ghost<u16>,
    Ghost(old_payload_len): Ghost<u32>,
)
    requires
        1 <= left_n < n <= CHUNK_COUNT_MASK,
        left_n + right_n == n,
        !old_wide ==> !right_wide,
        split_payload_off <= old_payload_len,
        !right_wide ==> old_payload_len - split_payload_off <= NARROW_PAYLOAD_LIMIT,
        abs_start as int + spec_chunk_dir_bytes(n as int, old_wide) + old_payload_len as int <= old(buf).len(),
        abs_start as int + spec_chunk_dir_bytes(n as int, old_wide) + old_payload_len as int <= u32::MAX,
        forall|j: int| left_n <= j < n - 1 ==>
            split_payload_off <= #[trigger] spec_inner_end(old(buf)@, abs_start as int, old_wide, j) <= old_payload_len,
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(abs_start + 2 + left_n * spec_entry_width(old_wide)
                <= p < abs_start + spec_chunk_dir_bytes(n as int, old_wide))
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        inner_ends_bounded(
            final(buf)@,
            abs_start as int + left_n * spec_entry_width(old_wide),
            right_n as int,
            right_wide,
            old_payload_len as int - split_payload_off as int,
        ),
        forall|j: int| 0 <= j < right_n - 1 ==>
            #[trigger] spec_inner_end(
                final(buf)@,
                abs_start as int + left_n * spec_entry_width(old_wide),
                right_wide,
                j,
            ) == spec_inner_end(old(buf)@, abs_start as int, old_wide, left_n as int + j) - split_payload_off,
    no_unwind
{
    let ghost orig = buf@;
    let old_w: u32 = if old_wide { 4 } else { 2 };
    let ghost right_w: u32 = if right_wide { 4 } else { 2 };
    let old_r_start = abs_start + 2 + (left_n as u32) * old_w;
    let cnt = right_n - 1;
    let mut i: u16 = 0;
    while i < cnt
        invariant
            i <= cnt,
            cnt == right_n - 1,
            1 <= left_n < n <= CHUNK_COUNT_MASK,
            left_n + right_n == n,
            !old_wide ==> !right_wide,
            old_w == (if old_wide { 4u32 } else { 2u32 }),
            right_w == (if right_wide { 4u32 } else { 2u32 }),
            right_w <= old_w,
            old_r_start == abs_start + 2 + (left_n as u32) * old_w,
            split_payload_off <= old_payload_len,
            !right_wide ==> old_payload_len - split_payload_off <= NARROW_PAYLOAD_LIMIT,
            abs_start as int + spec_chunk_dir_bytes(n as int, old_wide) + old_payload_len as int <= buf.len(),
            abs_start as int + spec_chunk_dir_bytes(n as int, old_wide) + old_payload_len as int <= u32::MAX,
            buf.len() == orig.len(),
            forall|j: int| left_n <= j < n - 1 ==>
                split_payload_off <= #[trigger] spec_inner_end(orig, abs_start as int, old_wide, j) <= old_payload_len,
            forall|p: int| 0 <= p < orig.len()
                && !(old_r_start <= p < old_r_start + i * right_w)
                ==> #[trigger] buf@[p] == orig[p],
            forall|j: int| 0 <= j < i ==>
                0 <= #[trigger] spec_inner_end(buf@, old_r_start as int - 2, right_wide, j)
                    <= old_payload_len - split_payload_off
                && spec_inner_end(buf@, old_r_start as int - 2, right_wide, j)
                    == spec_inner_end(orig, abs_start as int, old_wide, left_n as int + j) - split_payload_off,
        decreases cnt - i,
    {
        let ghost pre = buf@;
        let src_idx = left_n + i;
        proof {
            assert(old_r_start + i * right_w <= abs_start + 2 + src_idx * old_w);
            assert(spec_inner_end(buf@, abs_start as int, old_wide, src_idx as int)
                == spec_inner_end(orig, abs_start as int, old_wide, src_idx as int));
            assert(split_payload_off <= spec_inner_end(orig, abs_start as int, old_wide, src_idx as int) <= old_payload_len);
        }
        let e = read_inner_end_contained(buf, abs_start as usize, old_wide, src_idx);
        let rel_e = e - split_payload_off;
        if right_wide {
            write_directory_word(buf, (old_r_start + (i as u32) * 4) as usize, rel_e);
        } else {
            write_contained_u16(buf, (old_r_start + (i as u32) * 2) as usize, rel_e as u16);
        }
        proof {
            assert(spec_inner_end(buf@, old_r_start as int - 2, right_wide, i as int) == rel_e as int);
            assert forall|j: int| 0 <= j < i implies
                0 <= #[trigger] spec_inner_end(buf@, old_r_start as int - 2, right_wide, j)
                    <= old_payload_len - split_payload_off
                && spec_inner_end(buf@, old_r_start as int - 2, right_wide, j)
                    == spec_inner_end(orig, abs_start as int, old_wide, left_n as int + j) - split_payload_off
            by {
                lemma_spec_inner_end_eq(buf@, pre, old_r_start as int - 2, right_wide, j);
            };
        }
        i += 1;
    }
    proof {
        assert(old_r_start as int - 2 == abs_start as int + left_n * (if old_wide { 4int } else { 2int }));
    }
}

/// Patches outer directory `end` entries `[start_k .. end_k)` by adding `add_val` and subtracting `sub_val`.
#[inline(always)]
fn patch_outer_ends_delta(
    buf: &mut [u8],
    start_k: u32,
    end_k: u32,
    add_val: u64,
    sub_val: u64,
    Ghost(max_old_end): Ghost<u32>,
)
    requires
        start_k <= end_k,
        8 + (end_k as int) * 8 <= old(buf).len(),
        add_val <= u32::MAX as u64 + 131_072,
        sub_val <= max_old_end as u64,
        (max_old_end as u64) + add_val - sub_val <= u32::MAX as u64,
        forall|j: int| start_k <= j < end_k ==>
            sub_val <= #[trigger] spec_outer_end(old(buf)@, j) <= max_old_end,
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(8 + start_k * 8 <= p < 8 + end_k * 8)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        forall|j: int| start_k <= j < end_k ==>
            #[trigger] spec_outer_cum(final(buf)@, j) == spec_outer_cum(old(buf)@, j),
        forall|j: int| start_k <= j < end_k ==>
            #[trigger] spec_outer_end(final(buf)@, j) == spec_outer_end(old(buf)@, j) + add_val - sub_val,
    no_unwind
{
    let ghost orig = buf@;
    let mut k = start_k;
    while k < end_k
        invariant
            start_k <= k <= end_k,
            8 + (end_k as int) * 8 <= buf.len(),
            buf.len() == orig.len(),
            add_val <= u32::MAX as u64 + 131_072,
            sub_val <= max_old_end as u64,
            (max_old_end as u64) + add_val - sub_val <= u32::MAX as u64,
            forall|p: int| 0 <= p < orig.len()
                && !(8 + start_k * 8 <= p < 8 + k * 8)
                ==> #[trigger] buf@[p] == orig[p],
            forall|j: int| k <= j < end_k ==> {
                let oe = #[trigger] spec_outer_end(buf@, j);
                oe == spec_outer_end(orig, j) && sub_val <= oe <= max_old_end
            },
            forall|j: int| start_k <= j < k ==>
                #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j),
            forall|j: int| start_k <= j < k ==>
                #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j) + add_val - sub_val,
        decreases end_k - k,
    {
        let off = 8 + (k as usize) * 8 + 4;
        let old_e = read_contained_word(buf, off);
        proof {
            assert(old_e as int == spec_outer_end(buf@, k as int));
        }
        let ghost prev_buf = buf@;
        let new_e = ((old_e as u64) + add_val - sub_val) as u32;
        write_directory_word(buf, off, new_e);
        proof {
            assert(spec_outer_end(buf@, k as int) == new_e as int);
            assert(old_e as int == spec_outer_end(orig, k as int));
            assert forall|j: int| (k as int + 1) <= j < end_k implies {
                let oe = #[trigger] spec_outer_end(buf@, j);
                oe == spec_outer_end(orig, j) && sub_val <= oe <= max_old_end
            } by {
                lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j));
                assert(sub_val <= spec_outer_end(prev_buf, j) <= max_old_end);
            };
            assert forall|j: int| start_k <= j < (k as int + 1) implies
                #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j)
            by {
                lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                if j < k {
                    assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j));
                } else {
                    lemma_le_word_eq(prev_buf, orig, 8 + j * 8);
                }
            };
            assert forall|j: int| start_k <= j < (k as int + 1) implies
                #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j) + add_val - sub_val
            by {
                if j < k {
                    assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j) + add_val - sub_val);
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                } else {
                    assert(spec_outer_end(buf@, j) == new_e as int);
                }
            };
        }
        k += 1;
    }
}

/// Patches outer directory entries `[start_k .. end_k)` by adding `add_cum` to `cum_items`
/// and `add_end` to `end`.
#[inline(always)]
fn patch_outer_cum_and_end_add(
    buf: &mut [u8],
    start_k: u32,
    end_k: u32,
    add_cum: u32,
    add_end: u32,
    Ghost(max_old_cum): Ghost<u32>,
    Ghost(max_old_end): Ghost<u32>,
)
    requires
        start_k <= end_k,
        8 + (end_k as int) * 8 <= old(buf).len(),
        max_old_cum as int + add_cum as int <= u32::MAX,
        max_old_end as int + add_end as int <= u32::MAX,
        forall|j: int| start_k <= j < end_k ==> {
            let cum = #[trigger] spec_outer_cum(old(buf)@, j);
            let end = spec_outer_end(old(buf)@, j);
            cum <= max_old_cum && end <= max_old_end
        },
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(8 + start_k * 8 <= p < 8 + end_k * 8)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        forall|j: int| start_k <= j < end_k ==>
            #[trigger] spec_outer_cum(final(buf)@, j) == spec_outer_cum(old(buf)@, j) + add_cum,
        forall|j: int| start_k <= j < end_k ==>
            #[trigger] spec_outer_end(final(buf)@, j) == spec_outer_end(old(buf)@, j) + add_end,
    no_unwind
{
    let ghost orig = buf@;
    let mut k = start_k;
    while k < end_k
        invariant
            start_k <= k <= end_k,
            8 + (end_k as int) * 8 <= buf.len(),
            buf.len() == orig.len(),
            max_old_cum as int + add_cum as int <= u32::MAX,
            max_old_end as int + add_end as int <= u32::MAX,
            forall|p: int| 0 <= p < orig.len()
                && !(8 + start_k * 8 <= p < 8 + k * 8)
                ==> #[trigger] buf@[p] == orig[p],
            forall|j: int| k <= j < end_k ==> {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                &&& cum == spec_outer_cum(orig, j)
                &&& end == spec_outer_end(orig, j)
                &&& cum <= max_old_cum
                &&& end <= max_old_end
            },
            forall|j: int| start_k <= j < k ==>
                #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j) + add_cum,
            forall|j: int| start_k <= j < k ==>
                #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j) + add_end,
        decreases end_k - k,
    {
        let off = 8 + (k as usize) * 8;
        let old_cum = read_contained_word(buf, off);
        let old_end = read_contained_word(buf, off + 4);
        proof {
            assert(old_cum as int == spec_outer_cum(buf@, k as int));
            assert(old_end as int == spec_outer_end(buf@, k as int));
        }
        let ghost prev_buf = buf@;
        if add_cum > 0 {
            write_directory_word(buf, off, old_cum + add_cum);
        }
        let ghost mid_buf = buf@;
        if add_end > 0 {
            write_directory_word(buf, off + 4, old_end + add_end);
        }
        proof {
            assert(spec_outer_cum(buf@, k as int) == old_cum as int + add_cum as int) by {
                lemma_le_word_eq(buf@, mid_buf, off as int);
                if add_cum == 0 {
                    lemma_le_word_eq(mid_buf, prev_buf, off as int);
                }
            };
            assert(spec_outer_end(buf@, k as int) == old_end as int + add_end as int) by {
                if add_end == 0 {
                    lemma_le_word_eq(buf@, prev_buf, off as int + 4);
                }
            };
            assert forall|j: int| (k as int + 1) <= j < end_k implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                &&& cum == spec_outer_cum(orig, j)
                &&& end == spec_outer_end(orig, j)
                &&& cum <= max_old_cum
                &&& end <= max_old_end
            } by {
                lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j));
                assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j));
            };
            assert forall|j: int| start_k <= j < (k as int + 1) implies
                #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j) + add_cum
            by {
                if j < k {
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                    assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j) + add_cum);
                }
            };
            assert forall|j: int| start_k <= j < (k as int + 1) implies
                #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j) + add_end
            by {
                if j < k {
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                    assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j) + add_end);
                }
            };
        }
        k += 1;
    }
}

/// Transfers `inner_ends_bounded` across a `block_eq` relocation.
proof fn lemma_block_eq_inner_ends_bounded(
    dst_buf: Seq<u8>,
    src_buf: Seq<u8>,
    dst_base: int,
    src_base: int,
    dst_chunk_start: int,
    src_chunk_start: int,
    n: int,
    wide: bool,
    payload_len: int,
    len: int,
)
    requires
        1 <= n,
        0 <= dst_base,
        0 <= src_base,
        dst_base <= dst_chunk_start + 2,
        dst_chunk_start + 2 + (n - 1) * (if wide { 4int } else { 2int }) <= dst_base + len,
        src_chunk_start + 2 == src_base + (dst_chunk_start + 2 - dst_base),
        dst_base + len <= dst_buf.len(),
        src_base + len <= src_buf.len(),
        block_eq(dst_buf, dst_base, src_buf, src_base, len),
        inner_ends_bounded(src_buf, src_chunk_start, n, wide, payload_len),
    ensures
        inner_ends_bounded(dst_buf, dst_chunk_start, n, wide, payload_len),
{
    let w: int = if wide { 4 } else { 2 };
    assert forall|j: int| 0 <= j < n - 1 implies
        0 <= #[trigger] spec_inner_end(dst_buf, dst_chunk_start, wide, j) <= payload_len
    by {
        let d = dst_chunk_start + 2 + j * w;
        let s = src_chunk_start + 2 + j * w;
        assert(dst_base <= d && d + w <= dst_base + len);
        assert(dst_buf[d] == src_buf[s]);
        assert(dst_buf[d + 1] == src_buf[s + 1]);
        if wide {
            assert(dst_buf[d + 2] == src_buf[s + 2]);
            assert(dst_buf[d + 3] == src_buf[s + 3]);
        }
        assert(spec_inner_end(dst_buf, dst_chunk_start, wide, j)
            == spec_inner_end(src_buf, src_chunk_start, wide, j));
    };
}

/// Transfers pointwise `spec_inner_end` equality across a `block_eq` relocation.
proof fn lemma_block_eq_inner_ends_eq(
    dst_buf: Seq<u8>,
    src_buf: Seq<u8>,
    dst_base: int,
    src_base: int,
    dst_chunk_start: int,
    src_chunk_start: int,
    n: int,
    wide: bool,
    len: int,
)
    requires
        1 <= n,
        0 <= dst_base,
        0 <= src_base,
        dst_base <= dst_chunk_start + 2,
        dst_chunk_start + 2 + (n - 1) * (if wide { 4int } else { 2int }) <= dst_base + len,
        src_chunk_start + 2 == src_base + (dst_chunk_start + 2 - dst_base),
        dst_base + len <= dst_buf.len(),
        src_base + len <= src_buf.len(),
        block_eq(dst_buf, dst_base, src_buf, src_base, len),
    ensures
        forall|j: int| 0 <= j < n - 1 ==>
            #[trigger] spec_inner_end(dst_buf, dst_chunk_start, wide, j)
                == spec_inner_end(src_buf, src_chunk_start, wide, j),
{
    let w: int = if wide { 4 } else { 2 };
    assert forall|j: int| 0 <= j < n - 1 implies
        #[trigger] spec_inner_end(dst_buf, dst_chunk_start, wide, j)
            == spec_inner_end(src_buf, src_chunk_start, wide, j)
    by {
        let dp = dst_chunk_start + 2 + j * w;
        let sp = src_chunk_start + 2 + j * w;
        assert(dst_buf[dp] == src_buf[sp]);
        assert(dst_buf[dp + 1] == src_buf[sp + 1]);
        if wide {
            assert(dst_buf[dp + 2] == src_buf[sp + 2]);
            assert(dst_buf[dp + 3] == src_buf[sp + 3]);
        }
    };
}

/// Transfers shifted outer directory entries across a `block_eq` +8 relocation.
proof fn lemma_block_eq_shifted_outer(
    dst_buf: Seq<u8>,
    src_buf: Seq<u8>,
    chunk_idx: u32,
    chunk_count: u32,
    b1_len: u32,
)
    requires
        chunk_count >= 1,
        chunk_idx < chunk_count,
        8 + (chunk_count as int) * 8 <= 8 + (chunk_idx as int) * 8 + 8 + b1_len as int,
        8 + (chunk_idx as int) * 8 + 8 + b1_len as int <= dst_buf.len(),
        8 + (chunk_idx as int) * 8 + b1_len as int <= src_buf.len(),
        block_eq(dst_buf, 8 + (chunk_idx as int) * 8 + 8, src_buf, 8 + (chunk_idx as int) * 8, b1_len as int),
    ensures
        forall|j: int| (chunk_idx as int + 1) <= j < chunk_count as int ==>
            #[trigger] spec_outer_cum(dst_buf, j) == spec_outer_cum(src_buf, j - 1),
        forall|j: int| (chunk_idx as int + 1) <= j < chunk_count as int ==>
            #[trigger] spec_outer_end(dst_buf, j) == spec_outer_end(src_buf, j - 1),
{
    let r1 = 8 + (chunk_idx as int) * 8;
    assert forall|j: int| (chunk_idx as int + 1) <= j < chunk_count as int implies
        #[trigger] spec_outer_cum(dst_buf, j) == spec_outer_cum(src_buf, j - 1)
    by {
        let cpos = 8 + j * 8;
        assert(r1 + 8 <= cpos && cpos + 4 <= r1 + 8 + b1_len as int);
        assert(dst_buf[cpos] == src_buf[cpos - 8]);
        assert(dst_buf[cpos + 1] == src_buf[cpos - 7]);
        assert(dst_buf[cpos + 2] == src_buf[cpos - 6]);
        assert(dst_buf[cpos + 3] == src_buf[cpos - 5]);
    };
    assert forall|j: int| (chunk_idx as int + 1) <= j < chunk_count as int implies
        #[trigger] spec_outer_end(dst_buf, j) == spec_outer_end(src_buf, j - 1)
    by {
        let epos = 8 + j * 8 + 4;
        assert(r1 + 8 <= epos && epos + 4 <= r1 + 8 + b1_len as int);
        assert(dst_buf[epos] == src_buf[epos - 8]);
        assert(dst_buf[epos + 1] == src_buf[epos - 7]);
        assert(dst_buf[epos + 2] == src_buf[epos - 6]);
        assert(dst_buf[epos + 3] == src_buf[epos - 5]);
    };
}

/// Phase A of [`split_chunk_apply`]: compacts inner ends, swaps right directory past left payload,
/// and relocates the 4 ordered blocks into their post-split positions.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn split_chunk_move_blocks(
    buf: &mut [u8],
    used_len: u32,
    chunk_idx: u32,
    _chunk_count: u32,
    abs_start: u32,
    n: u16,
    old_wide: bool,
    old_dir_bytes: u32,
    old_payload_len: u32,
    split_payload_off: u32,
    Ghost(old_chunks_base): Ghost<u32>,
    Ghost(new_used_len): Ghost<u32>,
)
    requires
        _chunk_count >= 1,
        _chunk_count < u32::MAX,
        chunk_idx < _chunk_count,
        old_chunks_base as int == 8 + (_chunk_count as int - 1) * 8,
        old_chunks_base <= abs_start,
        2 <= n <= CHUNK_COUNT_MASK,
        old_dir_bytes as int == spec_chunk_dir_bytes(n as int, old_wide),
        abs_start as int + old_dir_bytes as int + old_payload_len as int <= used_len <= old(buf).len(),
        split_payload_off <= old_payload_len,
        split_payload_off as int == spec_inner_end(old(buf)@, abs_start as int, old_wide, (n / 2) as int - 1),
        !old_wide ==> old_payload_len <= NARROW_PAYLOAD_LIMIT,
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, old_wide, old_payload_len as int),
        ({
            let left_n = (n / 2) as u16;
            let right_n = (n - left_n) as u16;
            let left_wide = split_payload_off > NARROW_PAYLOAD_LIMIT;
            let right_wide = (old_payload_len - split_payload_off) > NARROW_PAYLOAD_LIMIT;
            let left_dir = spec_chunk_dir_bytes(left_n as int, left_wide);
            let right_dir = spec_chunk_dir_bytes(right_n as int, right_wide);
            let old_chunk_len = old_dir_bytes as int + old_payload_len as int;
            let new_combined = left_dir + split_payload_off as int + right_dir + (old_payload_len - split_payload_off) as int;
            &&& new_used_len as int == used_len as int + 8 + new_combined - old_chunk_len
            &&& new_used_len <= old(buf).len()
        }),
    ensures
        final(buf).len() == old(buf).len(),
        inner_ends_bounded(
            final(buf)@,
            abs_start as int + 8,
            (n / 2) as int,
            split_payload_off > NARROW_PAYLOAD_LIMIT,
            split_payload_off as int,
        ),
        inner_ends_bounded(
            final(buf)@,
            abs_start as int + 8
                + spec_chunk_dir_bytes((n / 2) as int, split_payload_off > NARROW_PAYLOAD_LIMIT)
                + split_payload_off as int,
            n as int - (n / 2) as int,
            (old_payload_len - split_payload_off) > NARROW_PAYLOAD_LIMIT,
            old_payload_len as int - split_payload_off as int,
        ),
        forall|j: int| (chunk_idx as int + 1) <= j < _chunk_count as int ==>
            #[trigger] spec_outer_cum(final(buf)@, j) == spec_outer_cum(old(buf)@, j - 1),
        forall|j: int| (chunk_idx as int + 1) <= j < _chunk_count as int ==>
            #[trigger] spec_outer_end(final(buf)@, j) == spec_outer_end(old(buf)@, j - 1),
        forall|p: int| 0 <= p < 8 + (chunk_idx as int) * 8 ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        ({
            let left_n = (n / 2) as int;
            let right_n = n as int - left_n;
            let left_wide = split_payload_off > NARROW_PAYLOAD_LIMIT;
            let right_wide = (old_payload_len - split_payload_off) > NARROW_PAYLOAD_LIMIT;
            let left_dir = spec_chunk_dir_bytes(left_n, left_wide);
            let right_dir = spec_chunk_dir_bytes(right_n, right_wide);
            let new_left_start = abs_start as int + 8;
            let new_right_start = new_left_start + left_dir + split_payload_off as int;
            &&& final(buf)@.subrange(old_chunks_base as int + 8, new_left_start)
                == old(buf)@.subrange(old_chunks_base as int, abs_start as int)
            &&& final(buf)@.subrange(new_left_start + left_dir, new_right_start)
                == old(buf)@.subrange(abs_start as int + old_dir_bytes as int, abs_start as int + old_dir_bytes as int + split_payload_off as int)
            &&& final(buf)@.subrange(new_right_start + right_dir, new_used_len as int)
                == old(buf)@.subrange(abs_start as int + old_dir_bytes as int + split_payload_off as int, used_len as int)
            &&& forall|j: int| 0 <= j < left_n - 1 ==>
                #[trigger] spec_inner_end(final(buf)@, new_left_start, left_wide, j)
                    == spec_inner_end(old(buf)@, abs_start as int, old_wide, j)
            &&& forall|j: int| 0 <= j < right_n - 1 ==>
                #[trigger] spec_inner_end(final(buf)@, new_right_start, right_wide, j)
                    == spec_inner_end(old(buf)@, abs_start as int, old_wide, left_n + j) - split_payload_off
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(inner_ends_bounded);
    let ghost orig = buf@;
    let left_n: u16 = n / 2;
    let right_n: u16 = n - left_n;
    let left_payload_len = split_payload_off;
    let right_payload_len = old_payload_len - split_payload_off;
    let left_wide = left_payload_len > NARROW_PAYLOAD_LIMIT;
    let right_wide = right_payload_len > NARROW_PAYLOAD_LIMIT;
    let left_dir_bytes = chunk_dir_bytes(left_n, left_wide);
    let right_dir_bytes = chunk_dir_bytes(right_n, right_wide);
    let new_left_chunk_len = left_dir_bytes + left_payload_len;

    let old_w: u32 = if old_wide { 4 } else { 2 };
    let left_w: u32 = if left_wide { 4 } else { 2 };
    let right_w: u32 = if right_wide { 4 } else { 2 };
    let left_dir_entries_bytes = ((left_n - 1) as u32) * left_w;
    let right_dir_entries_bytes = ((right_n - 1) as u32) * right_w;
    let old_r_start = abs_start + 2 + (left_n as u32) * old_w;

    if old_wide && !left_wide {
        proof {
            assert forall|j: int| 0 <= j < left_n - 1 implies
                0 <= #[trigger] spec_inner_end(buf@, abs_start as int, true, j) <= split_payload_off
            by {
                lemma_inner_ends_monotone_pair(
                    orig, abs_start as int, n as int, true, old_payload_len as int, j, left_n as int - 1,
                );
            };
        }
        split_compact_left_ends(
            buf,
            abs_start,
            left_n,
            Ghost(n),
            Ghost(old_payload_len),
            Ghost(split_payload_off),
        );
    } else {
        proof {
            assert(old_wide == left_wide);
            assert(inner_ends_bounded(buf@, abs_start as int, left_n as int, left_wide, split_payload_off as int)) by {
                reveal(inner_ends_bounded);
                assert forall|j: int| 0 <= j < left_n - 1 implies
                    0 <= #[trigger] spec_inner_end(buf@, abs_start as int, left_wide, j) <= split_payload_off
                by {
                    lemma_inner_ends_monotone_pair(
                        orig, abs_start as int, n as int, old_wide, old_payload_len as int, j, left_n as int - 1,
                    );
                };
            };
        }
    }
    let ghost after_left_compact = buf@;

    proof {
        assert forall|j: int| left_n <= j < n - 1 implies
            split_payload_off <= #[trigger] spec_inner_end(buf@, abs_start as int, old_wide, j) <= old_payload_len
        by {
            lemma_spec_inner_end_eq(buf@, orig, abs_start as int, old_wide, j);
            lemma_inner_ends_monotone_pair(
                orig, abs_start as int, n as int, old_wide, old_payload_len as int, left_n as int - 1, j,
            );
        };
    }
    split_compact_right_ends(
        buf,
        abs_start,
        left_n,
        right_n,
        old_wide,
        right_wide,
        split_payload_off,
        Ghost(n),
        Ghost(old_payload_len),
    );
    let ghost after_right_compact = buf@;
    proof {
        assert(old_r_start as int - 2 == abs_start as int + left_n * spec_entry_width(old_wide));
    }

    swap_dir_and_left_payload(
        buf,
        old_r_start,
        right_dir_entries_bytes,
        abs_start + old_dir_bytes,
        left_payload_len,
    );

    let r1_start: u32 = 8 + chunk_idx * 8;
    let new_left_start = abs_start + 8;
    let new_left_payload_start = new_left_start + left_dir_bytes;
    let new_right_start = new_left_start + new_left_chunk_len;
    let new_right_payload_start = new_right_start + right_dir_bytes;

    let b1_len = (abs_start - r1_start) + 2 + left_dir_entries_bytes;
    let b4_start = abs_start + old_dir_bytes + left_payload_len;
    let b4_len = used_len - b4_start;

    let ghost pre_move = buf@;
    proof {
        assert(forall|p: int| 0 <= p < abs_start ==> #[trigger] pre_move[p] == orig[p]);
        assert(new_right_payload_start as int + b4_len as int == new_used_len as int);
        lemma_block_eq_inner_ends_bounded(
            pre_move,
            after_left_compact,
            abs_start as int + 2,
            abs_start as int + 2,
            abs_start as int,
            abs_start as int,
            left_n as int,
            left_wide,
            left_payload_len as int,
            left_dir_entries_bytes as int,
        );
        lemma_block_eq_inner_ends_bounded(
            pre_move,
            after_right_compact,
            old_r_start as int + left_payload_len as int,
            old_r_start as int,
            old_r_start as int + left_payload_len as int - 2,
            old_r_start as int - 2,
            right_n as int,
            right_wide,
            right_payload_len as int,
            right_dir_entries_bytes as int,
        );
    }

    move_4_ordered_blocks(
        buf,
        [r1_start, old_r_start, old_r_start + left_payload_len, b4_start],
        [r1_start + 8, new_left_payload_start, new_right_start + 2, new_right_payload_start],
        [b1_len, left_payload_len, right_dir_entries_bytes, b4_len],
    );

    proof {
        lemma_block_eq_inner_ends_bounded(
            buf@,
            pre_move,
            r1_start as int + 8,
            r1_start as int,
            new_left_start as int,
            abs_start as int,
            left_n as int,
            left_wide,
            left_payload_len as int,
            b1_len as int,
        );
        lemma_block_eq_inner_ends_bounded(
            buf@,
            pre_move,
            new_right_start as int + 2,
            old_r_start as int + left_payload_len as int,
            new_right_start as int,
            old_r_start as int + left_payload_len as int - 2,
            right_n as int,
            right_wide,
            right_payload_len as int,
            right_dir_entries_bytes as int,
        );
        lemma_block_eq_shifted_outer(buf@, pre_move, chunk_idx, _chunk_count, b1_len);
        lemma_block_eq_inner_ends_eq(
            buf@, pre_move, r1_start as int + 8, r1_start as int,
            new_left_start as int, abs_start as int, left_n as int, left_wide, b1_len as int,
        );
        lemma_block_eq_inner_ends_eq(
            pre_move, after_left_compact, abs_start as int + 2, abs_start as int + 2,
            abs_start as int, abs_start as int, left_n as int, left_wide, left_dir_entries_bytes as int,
        );
        lemma_block_eq_inner_ends_eq(
            buf@, pre_move, new_right_start as int + 2, old_r_start as int + left_payload_len as int,
            new_right_start as int, old_r_start as int + left_payload_len as int - 2,
            right_n as int, right_wide, right_dir_entries_bytes as int,
        );
        lemma_block_eq_inner_ends_eq(
            pre_move, after_right_compact, old_r_start as int + left_payload_len as int, old_r_start as int,
            old_r_start as int + left_payload_len as int - 2, old_r_start as int - 2,
            right_n as int, right_wide, right_dir_entries_bytes as int,
        );
        assert forall|j: int| 0 <= j < left_n - 1 implies
            #[trigger] spec_inner_end(buf@, new_left_start as int, left_wide, j)
                == spec_inner_end(orig, abs_start as int, old_wide, j)
        by {
            if !(old_wide && !left_wide) {
                assert(after_left_compact == orig);
            }
        };
        assert forall|j: int| 0 <= j < right_n - 1 implies
            #[trigger] spec_inner_end(buf@, new_right_start as int, right_wide, j)
                == spec_inner_end(orig, abs_start as int, old_wide, left_n as int + j) - split_payload_off
        by {
            assert(spec_inner_end(after_left_compact, abs_start as int, old_wide, left_n as int + j)
                == spec_inner_end(orig, abs_start as int, old_wide, left_n as int + j)) by {
                lemma_spec_inner_end_eq(after_left_compact, orig, abs_start as int, old_wide, left_n as int + j);
            };
        };
        assert(buf@.subrange(old_chunks_base as int + 8, new_left_start as int)
            =~= orig.subrange(old_chunks_base as int, abs_start as int));
        assert(buf@.subrange(new_left_payload_start as int, new_right_start as int)
            =~= orig.subrange(abs_start as int + old_dir_bytes as int, abs_start as int + old_dir_bytes as int + split_payload_off as int));
        assert(buf@.subrange(new_right_payload_start as int, new_used_len as int)
            =~= orig.subrange(abs_start as int + old_dir_bytes as int + split_payload_off as int, used_len as int));
        assert forall|j: int| (chunk_idx as int + 1) <= j < _chunk_count as int implies
            #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j - 1)
        by {
            lemma_le_word_eq(pre_move, orig, 8 + (j - 1) * 8);
        };
        assert forall|j: int| (chunk_idx as int + 1) <= j < _chunk_count as int implies
            #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j - 1)
        by {
            lemma_le_word_eq(pre_move, orig, 8 + (j - 1) * 8 + 4);
        };
    }
}


/// Phase B of [`split_chunk_apply`]: writes the split chunk headers, updated `chunk_count`,
/// left outer entry, and patches trailing outer directory ends.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(verus_only), allow(unused_variables))]
fn split_chunk_patch_headers(
    buf: &mut [u8],
    used_len: u32,
    chunk_idx: u32,
    chunk_count: u32,
    prev_cum: u32,
    old_chunk_start_rel: u32,
    abs_start: u32,
    n: u16,
    left_n: u16,
    right_n: u16,
    left_wide: bool,
    right_wide: bool,
    left_dir_bytes: u32,
    right_dir_bytes: u32,
    left_payload_len: u32,
    right_payload_len: u32,
    old_chunk_len: u32,
    Ghost(old_chunks_base): Ghost<u32>,
    Ghost(new_used_len): Ghost<u32>,
    Ghost(max_cum): Ghost<u32>,
)
    requires
        chunk_count >= 1,
        chunk_count < u32::MAX,
        chunk_idx < chunk_count,
        old_chunks_base as int == 8 + (chunk_count as int - 1) * 8,
        old_chunks_base <= used_len <= old(buf).len(),
        abs_start == old_chunks_base + old_chunk_start_rel,
        2 <= n <= CHUNK_COUNT_MASK,
        left_n == n / 2,
        right_n == n - left_n,
        left_dir_bytes as int == spec_chunk_dir_bytes(left_n as int, left_wide),
        right_dir_bytes as int == spec_chunk_dir_bytes(right_n as int, right_wide),
        old_chunk_len <= old_chunk_start_rel + old_chunk_len,
        abs_start as int + old_chunk_len as int <= used_len,
        prev_cum as int + left_n as int <= max_cum,
        ({
            let new_left_len = left_dir_bytes as int + left_payload_len as int;
            let new_right_len = right_dir_bytes as int + right_payload_len as int;
            let new_combined = new_left_len + new_right_len;
            &&& new_left_len <= u32::MAX
            &&& new_right_len <= u32::MAX
            &&& old_chunk_start_rel as int + new_left_len <= u32::MAX
            &&& new_used_len as int == used_len as int + 8 + new_combined - old_chunk_len as int
            &&& new_used_len <= old(buf).len()
        }),
        forall|j: int| (chunk_idx as int + 1) <= j < chunk_count as int ==>
            #[trigger] spec_outer_cum(old(buf)@, j) <= max_cum,
        forall|j: int| (chunk_idx as int + 1) <= j < chunk_count as int ==>
            (old_chunk_len as u64) <= #[trigger] spec_outer_end(old(buf)@, j) <= used_len - old_chunks_base,
    ensures
        final(buf).len() == old(buf).len(),
        ({
            let new_left_len = left_dir_bytes as int + left_payload_len as int;
            let new_right_len = right_dir_bytes as int + right_payload_len as int;
            let new_combined = new_left_len + new_right_len;
            let new_left_start = abs_start as int + 8;
            let new_right_start = new_left_start + new_left_len;
            &&& le_word(final(buf)@, 0) == le_word(old(buf)@, 0)
            &&& le_word(final(buf)@, 4) == chunk_count as int + 1
            &&& le_u16(final(buf)@, new_left_start) == (if left_wide { 32768 + left_n as int } else { left_n as int })
            &&& le_u16(final(buf)@, new_right_start) == (if right_wide { 32768 + right_n as int } else { right_n as int })
            &&& spec_outer_cum(final(buf)@, chunk_idx as int) == prev_cum as int + left_n as int
            &&& spec_outer_end(final(buf)@, chunk_idx as int) == old_chunk_start_rel as int + new_left_len
            &&& forall|k: int| 0 <= k < chunk_idx as int ==>
                #[trigger] spec_outer_cum(final(buf)@, k) == spec_outer_cum(old(buf)@, k)
            &&& forall|k: int| 0 <= k < chunk_idx as int ==>
                #[trigger] spec_outer_end(final(buf)@, k) == spec_outer_end(old(buf)@, k)
            &&& forall|k: int| (chunk_idx as int + 1) <= k < chunk_count as int ==>
                #[trigger] spec_outer_cum(final(buf)@, k) == spec_outer_cum(old(buf)@, k)
            &&& forall|k: int| (chunk_idx as int + 1) <= k < chunk_count as int ==>
                #[trigger] spec_outer_end(final(buf)@, k) == spec_outer_end(old(buf)@, k) + new_combined - old_chunk_len as int
            &&& forall|p: int| 0 <= p < old(buf).len()
                && !(4 <= p < 8)
                && !(8 + (chunk_idx as int) * 8 <= p < 8 + (chunk_count as int) * 8)
                && !(new_left_start <= p < new_left_start + 2)
                && !(new_right_start <= p < new_right_start + 2)
                ==> #[trigger] final(buf)@[p] == old(buf)@[p]
        }),
{
    hide(le_word);
    hide(le_u16);
    let ghost post_move = buf@;
    let new_left_chunk_len = left_dir_bytes + left_payload_len;
    let new_right_chunk_len = right_dir_bytes + right_payload_len;
    let new_combined_u64 = (new_left_chunk_len as u64) + (new_right_chunk_len as u64);
    let ghost old_total_chunks_len: u32 = (used_len - old_chunks_base) as u32;
    let new_left_start = abs_start + 8;
    let new_right_start = new_left_start + new_left_chunk_len;
    write_contained_u16(buf, new_left_start as usize, encode_chunk_hdr(left_n, left_wide));
    let ghost after_lhdr = buf@;
    write_contained_u16(buf, new_right_start as usize, encode_chunk_hdr(right_n, right_wide));
    let ghost after_rhdr = buf@;
    let new_chunk_count = chunk_count + 1;
    let new_outer_entries = new_chunk_count - 1;
    write_directory_word(buf, 4, new_chunk_count);
    let ghost after_cc = buf@;

    let new_left_cum = prev_cum + (left_n as u32);
    let new_left_end_rel = old_chunk_start_rel + new_left_chunk_len;
    write_directory_word(buf, (8 + chunk_idx * 8) as usize, new_left_cum);
    let ghost after_cum_write = buf@;
    write_directory_word(buf, (8 + chunk_idx * 8 + 4) as usize, new_left_end_rel);
    let ghost pre_patch = buf@;

    if chunk_idx + 1 < new_outer_entries {
        proof {
            assert forall|j: int| (chunk_idx as int + 1) <= j < new_outer_entries as int implies
                #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(post_move, j)
                && spec_outer_cum(buf@, j) <= max_cum
            by {
                assert(8 + j * 8 + 8 <= new_left_start);
                lemma_le_word_eq(buf@, post_move, 8 + j * 8);
            };
            assert forall|j: int| (chunk_idx as int + 1) <= j < new_outer_entries as int implies
                #[trigger] spec_outer_end(buf@, j) == spec_outer_end(post_move, j)
                && (old_chunk_len as u64) <= spec_outer_end(buf@, j) <= old_total_chunks_len
            by {
                assert(8 + j * 8 + 8 <= new_left_start);
                lemma_le_word_eq(buf@, post_move, 8 + j * 8 + 4);
                assert((old_chunk_len as u64) <= spec_outer_end(post_move, j) <= old_total_chunks_len);
            };
        }
        patch_outer_ends_delta(
            buf,
            chunk_idx + 1,
            new_outer_entries,
            new_combined_u64,
            old_chunk_len as u64,
            Ghost(old_total_chunks_len),
        );
    }

    proof {
        lemma_le_word_eq(buf@, post_move, 0);
        lemma_le_word_eq(buf@, after_cc, 4);
        lemma_le_u16_eq(buf@, after_lhdr, new_left_start as int);
        lemma_le_u16_eq(buf@, after_rhdr, new_right_start as int);
        lemma_le_word_eq(buf@, after_cum_write, 8 + (chunk_idx as int) * 8);
        lemma_le_word_eq(buf@, pre_patch, 8 + (chunk_idx as int) * 8 + 4);
        assert forall|k: int| 0 <= k < chunk_idx implies
            #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(post_move, k)
        by { lemma_le_word_eq(buf@, post_move, 8 + k * 8); };
        assert forall|k: int| 0 <= k < chunk_idx implies
            #[trigger] spec_outer_end(buf@, k) == spec_outer_end(post_move, k)
        by { lemma_le_word_eq(buf@, post_move, 8 + k * 8 + 4); };
    }
}

/// Executes the infallible in-place mutation phase of chunk splitting during [`reserve_insert_item_at`].
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(verus_only), allow(unused_variables))]
fn split_chunk_apply(
    buf: &mut [u8],
    used_len: u32,
    chunk_idx: u32,
    chunk_count: u32,
    prev_cum: u32,
    old_chunk_start_rel: u32,
    abs_start: u32,
    n: u16,
    old_wide: bool,
    old_dir_bytes: u32,
    old_payload_len: u32,
    split_payload_off: u32,
    Ghost(old_chunks_base): Ghost<u32>,
    Ghost(new_used_len): Ghost<u32>,
    Ghost(max_cum): Ghost<u32>,
)
    requires
        chunk_count >= 1,
        chunk_count < u32::MAX,
        chunk_idx < chunk_count,
        old_chunks_base as int == 8 + (chunk_count as int - 1) * 8,
        old_chunks_base <= used_len <= old(buf).len(),
        abs_start == old_chunks_base + old_chunk_start_rel,
        old_chunk_start_rel as int == spec_chunk_rel_start(old(buf)@, chunk_idx as int),
        (old_chunk_start_rel as int + old_dir_bytes as int + old_payload_len as int)
            == spec_chunk_rel_end(old(buf)@, (used_len - old_chunks_base) as int, chunk_count as int, chunk_idx as int),
        2 <= n <= CHUNK_COUNT_MASK,
        old_dir_bytes as int == spec_chunk_dir_bytes(n as int, old_wide),
        abs_start as int + old_dir_bytes as int + old_payload_len as int <= used_len,
        prev_cum as int + (n / 2) as int <= max_cum,
        split_payload_off <= old_payload_len,
        split_payload_off as int == spec_inner_end(old(buf)@, abs_start as int, old_wide, (n / 2) as int - 1),
        !old_wide ==> old_payload_len <= NARROW_PAYLOAD_LIMIT,
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, old_wide, old_payload_len as int),
        ({
            let left_n = (n / 2) as u16;
            let right_n = (n - left_n) as u16;
            let left_wide = split_payload_off > NARROW_PAYLOAD_LIMIT;
            let right_wide = (old_payload_len - split_payload_off) > NARROW_PAYLOAD_LIMIT;
            let left_dir = spec_chunk_dir_bytes(left_n as int, left_wide);
            let right_dir = spec_chunk_dir_bytes(right_n as int, right_wide);
            let old_chunk_len = old_dir_bytes as int + old_payload_len as int;
            let new_combined = left_dir + split_payload_off as int + right_dir + (old_payload_len - split_payload_off) as int;
            &&& new_used_len as int == used_len as int + 8 + new_combined - old_chunk_len
            &&& new_used_len <= old(buf).len()
        }),
        forall|k: int| chunk_idx as int <= k < (chunk_count as int - 1) ==> {
            let cum = #[trigger] spec_outer_cum(old(buf)@, k);
            let end = spec_outer_end(old(buf)@, k);
            cum <= max_cum
                && (old_chunk_start_rel + old_dir_bytes + old_payload_len) <= end
                && end <= used_len - old_chunks_base
        },
    ensures
        final(buf).len() == old(buf).len(),
        inner_ends_bounded(
            final(buf)@,
            abs_start as int + 8,
            (n / 2) as int,
            split_payload_off > NARROW_PAYLOAD_LIMIT,
            split_payload_off as int,
        ),
        inner_ends_bounded(
            final(buf)@,
            abs_start as int + 8
                + spec_chunk_dir_bytes((n / 2) as int, split_payload_off > NARROW_PAYLOAD_LIMIT)
                + split_payload_off as int,
            n as int - (n / 2) as int,
            (old_payload_len - split_payload_off) > NARROW_PAYLOAD_LIMIT,
            old_payload_len as int - split_payload_off as int,
        ),
        forall|k: int| chunk_idx as int <= k < chunk_count as int ==> {
            let cum = #[trigger] spec_outer_cum(final(buf)@, k);
            let end = spec_outer_end(final(buf)@, k);
            cum <= max_cum && end <= new_used_len - (old_chunks_base + 8)
        },
        ({
            let left_n = (n / 2) as int;
            let right_n = n as int - left_n;
            let left_wide = split_payload_off > NARROW_PAYLOAD_LIMIT;
            let right_wide = (old_payload_len - split_payload_off) > NARROW_PAYLOAD_LIMIT;
            let left_dir = spec_chunk_dir_bytes(left_n, left_wide);
            let right_dir = spec_chunk_dir_bytes(right_n, right_wide);
            let new_left_start = abs_start as int + 8;
            let new_right_start = new_left_start + left_dir + split_payload_off as int;
            let new_base = old_chunks_base as int + 8;
            let new_total = new_used_len as int - new_base;
            &&& le_word(final(buf)@, 0) == le_word(old(buf)@, 0)
            &&& le_word(final(buf)@, 4) == chunk_count as int + 1
            &&& le_u16(final(buf)@, new_left_start) == (if left_wide { 32768 + left_n } else { left_n })
            &&& le_u16(final(buf)@, new_right_start) == (if right_wide { 32768 + right_n } else { right_n })
            &&& forall|k: int| 0 <= k < chunk_idx as int ==>
                #[trigger] spec_outer_cum(final(buf)@, k) == spec_outer_cum(old(buf)@, k)
            &&& forall|k: int| 0 <= k < chunk_idx as int ==>
                #[trigger] spec_outer_end(final(buf)@, k) == spec_outer_end(old(buf)@, k)
            &&& spec_outer_cum(final(buf)@, chunk_idx as int) == prev_cum as int + left_n
            &&& spec_outer_end(final(buf)@, chunk_idx as int) == old_chunk_start_rel as int + left_dir + split_payload_off as int
            &&& new_left_start == new_base + spec_chunk_rel_start(final(buf)@, chunk_idx as int)
            &&& new_right_start == new_base + spec_chunk_rel_end(final(buf)@, new_total, chunk_count as int + 1, chunk_idx as int)
            &&& new_right_start == new_base + spec_chunk_rel_start(final(buf)@, chunk_idx as int + 1)
            &&& (new_right_start + right_dir + (old_payload_len - split_payload_off) as int)
                == new_base + spec_chunk_rel_end(final(buf)@, new_total, chunk_count as int + 1, chunk_idx as int + 1)
            &&& (chunked_list_valid(old(buf)@.subrange(0, used_len as int), n)
                && le_word(old(buf)@, 0) > 0
                && le_word(old(buf)@, 4) == chunk_count
                && prev_cum as int == spec_chunk_prev_cum(old(buf)@, chunk_idx as int)
                && old_chunk_start_rel as int == spec_chunk_rel_start(old(buf)@, chunk_idx as int)
                && (old_chunk_start_rel as int + old_dir_bytes as int + old_payload_len as int)
                    == spec_chunk_rel_end(old(buf)@, (used_len - old_chunks_base) as int, chunk_count as int, chunk_idx as int)
                && le_u16(old(buf)@, abs_start as int) == (if old_wide { 32768 + n as int } else { n as int })
            ) ==> (
                chunked_list_valid(final(buf)@.subrange(0, new_used_len as int), n)
                && spec_chunked_list_items(final(buf)@.subrange(0, new_used_len as int))
                    == spec_chunked_list_items(old(buf)@.subrange(0, used_len as int))
            )
        }),
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    hide(inner_ends_monotonic);
    let ghost orig = buf@;
    let left_n: u16 = n / 2;
    let right_n: u16 = n - left_n;
    let left_payload_len = split_payload_off;
    let right_payload_len = old_payload_len - split_payload_off;
    let left_wide = left_payload_len > NARROW_PAYLOAD_LIMIT;
    let right_wide = right_payload_len > NARROW_PAYLOAD_LIMIT;
    let left_dir_bytes = chunk_dir_bytes(left_n, left_wide);
    let right_dir_bytes = chunk_dir_bytes(right_n, right_wide);
    let old_chunk_len = old_dir_bytes + old_payload_len;
    let new_left_chunk_len = left_dir_bytes + left_payload_len;
    let new_right_chunk_len = right_dir_bytes + right_payload_len;
    let new_left_start = abs_start + 8;
    let new_right_start = new_left_start + new_left_chunk_len;

    split_chunk_move_blocks(
        buf,
        used_len,
        chunk_idx,
        chunk_count,
        abs_start,
        n,
        old_wide,
        old_dir_bytes,
        old_payload_len,
        split_payload_off,
        Ghost(old_chunks_base),
        Ghost(new_used_len),
    );
    let ghost post_move = buf@;
    proof {
        assert forall|j: int| (chunk_idx as int + 1) <= j < chunk_count as int implies
            #[trigger] spec_outer_cum(post_move, j) <= max_cum
        by {
            assert(spec_outer_cum(orig, j - 1) <= max_cum);
        };
        assert forall|j: int| (chunk_idx as int + 1) <= j < chunk_count as int implies
            (old_chunk_len as u64) <= #[trigger] spec_outer_end(post_move, j) <= used_len - old_chunks_base
        by {
            assert(spec_outer_cum(orig, j - 1) <= max_cum);
        };
    }

    split_chunk_patch_headers(
        buf,
        used_len,
        chunk_idx,
        chunk_count,
        prev_cum,
        old_chunk_start_rel,
        abs_start,
        n,
        left_n,
        right_n,
        left_wide,
        right_wide,
        left_dir_bytes,
        right_dir_bytes,
        left_payload_len,
        right_payload_len,
        old_chunk_len,
        Ghost(old_chunks_base),
        Ghost(new_used_len),
        Ghost(max_cum),
    );

    proof {
        lemma_le_word_eq(post_move, orig, 0);
        assert forall|k: int| 0 <= k < chunk_idx implies
            #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
        by { lemma_le_word_eq(post_move, orig, 8 + k * 8); };
        assert forall|k: int| 0 <= k < chunk_idx implies
            #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
        by { lemma_le_word_eq(post_move, orig, 8 + k * 8 + 4); };
        assert forall|j: int| 0 <= j < left_n - 1 implies
            0 <= #[trigger] spec_inner_end(buf@, new_left_start as int, left_wide, j) <= left_payload_len
            && spec_inner_end(buf@, new_left_start as int, left_wide, j)
                == spec_inner_end(orig, abs_start as int, old_wide, j)
        by {
            assert(8 + chunk_count * 8 <= new_left_start);
            lemma_spec_inner_end_eq(buf@, post_move, new_left_start as int, left_wide, j);
            assert(0 <= spec_inner_end(post_move, new_left_start as int, left_wide, j) <= left_payload_len);
        };
        assert forall|j: int| 0 <= j < right_n - 1 implies
            0 <= #[trigger] spec_inner_end(buf@, new_right_start as int, right_wide, j) <= right_payload_len
            && spec_inner_end(buf@, new_right_start as int, right_wide, j)
                == spec_inner_end(orig, abs_start as int, old_wide, left_n as int + j) - split_payload_off
        by {
            assert(8 + chunk_count * 8 <= new_right_start);
            lemma_spec_inner_end_eq(buf@, post_move, new_right_start as int, right_wide, j);
            assert(0 <= spec_inner_end(post_move, new_right_start as int, right_wide, j) <= right_payload_len);
        };
        assert forall|k: int| (chunk_idx as int + 1) <= k < chunk_count as int implies
            #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k - 1)
            && spec_outer_cum(buf@, k) <= max_cum
        by {
            assert(spec_outer_cum(post_move, k) == spec_outer_cum(orig, k - 1));
        };
        assert forall|k: int| (chunk_idx as int + 1) <= k < chunk_count as int implies
            #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k - 1) + new_left_chunk_len + new_right_chunk_len - old_chunk_len
            && spec_outer_end(buf@, k) <= new_used_len - (old_chunks_base + 8)
        by {
            assert(spec_outer_end(post_move, k) == spec_outer_end(orig, k - 1));
        };
        assert forall|k: int| chunk_idx as int <= k < chunk_count as int implies {
            let cum = #[trigger] spec_outer_cum(buf@, k);
            let end = spec_outer_end(buf@, k);
            cum <= max_cum && end <= new_used_len - (old_chunks_base + 8)
        } by {};
        if chunked_list_valid(orig.subrange(0, used_len as int), n)
            && le_word(orig, 0) > 0
            && le_word(orig, 4) == chunk_count
            && prev_cum as int == spec_chunk_prev_cum(orig, chunk_idx as int)
            && old_chunk_start_rel as int == spec_chunk_rel_start(orig, chunk_idx as int)
            && (old_chunk_start_rel as int + old_dir_bytes as int + old_payload_len as int)
                == spec_chunk_rel_end(orig, (used_len - old_chunks_base) as int, chunk_count as int, chunk_idx as int)
            && le_u16(orig, abs_start as int) == (if old_wide { 32768 + n as int } else { n as int })
        {
            assert(buf@.subrange(old_chunks_base as int + 8, new_left_start as int)
                =~= post_move.subrange(old_chunks_base as int + 8, new_left_start as int));
            assert(buf@.subrange(new_left_start as int + left_dir_bytes as int, new_right_start as int)
                =~= post_move.subrange(new_left_start as int + left_dir_bytes as int, new_right_start as int));
            assert(buf@.subrange(new_right_start as int + right_dir_bytes as int, new_used_len as int)
                =~= post_move.subrange(new_right_start as int + right_dir_bytes as int, new_used_len as int));
            lemma_split_list_preserve(
                orig,
                buf@,
                used_len as int,
                new_used_len as int,
                n,
                chunk_idx as int,
                old_chunks_base as int,
                abs_start as int,
                abs_start as int + old_chunk_len as int,
                n as int,
                left_n as int,
                old_wide,
                left_wide,
                right_wide,
                split_payload_off as int,
            );
        }
    }
}


proof fn lemma_inner_ends_monotone_pair(
    bytes: Seq<u8>,
    chunk_start: int,
    n: int,
    wide: bool,
    payload_len: int,
    a: int,
    b: int,
)
    requires
        0 <= a <= b < n - 1,
        forall|i: int| 0 <= i < n - 1 ==> {
            let cur = #[trigger] spec_inner_end(bytes, chunk_start, wide, i);
            &&& 0 <= cur <= payload_len
            &&& (i == 0 || spec_inner_end(bytes, chunk_start, wide, i - 1) <= cur)
        },
    ensures
        spec_inner_end(bytes, chunk_start, wide, a) <= spec_inner_end(bytes, chunk_start, wide, b),
    decreases b - a,
{
    if a < b {
        lemma_inner_ends_monotone_pair(bytes, chunk_start, n, wide, payload_len, a, b - 1);
        assert(spec_inner_end(bytes, chunk_start, wide, b - 1) <= spec_inner_end(bytes, chunk_start, wide, b));
    }
}

/// Executes an infallible in-place slot insertion at `local` (`0 <= local <= n`) inside
/// a non-full chunk `cidx` (`1 <= n < CHUNK_COUNT_MASK`), handling narrow->narrow,
/// narrow->wide promotion, and wide->wide, plus outer directory patching and `count += 1`.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn insert_into_chunk_apply(
    buf: &mut [u8],
    used_len: u32,
    count: u32,
    chunk_count: u32,
    cidx: u32,
    local: u16,
    abs_start: u32,
    n: u16,
    old_wide: bool,
    old_dir: u32,
    old_payload_len: u32,
    item_len: u32,
    Ghost(chunks_base): Ghost<u32>,
    Ghost(new_used_len): Ghost<u32>,
    Ghost(block_size): Ghost<u16>,
) -> (slot: Span)
    requires
        count >= 1,
        count < u32::MAX,
        chunk_count >= 1,
        cidx < chunk_count,
        chunks_base as int == 8 + (chunk_count as int - 1) * 8,
        chunks_base <= abs_start,
        1 <= n < block_size <= CHUNK_COUNT_MASK,
        local <= n,
        old_wide == (old_payload_len > NARROW_PAYLOAD_LIMIT),
        old_dir as int == spec_chunk_dir_bytes(n as int, old_wide),
        abs_start as int + old_dir as int + old_payload_len as int <= used_len <= old(buf).len(),
        old_payload_len as int + item_len as int <= u32::MAX,
        ({
            let new_payload_len = old_payload_len as int + item_len as int;
            let new_wide = new_payload_len > NARROW_PAYLOAD_LIMIT as int;
            let new_dir = spec_chunk_dir_bytes(n as int + 1, new_wide);
            &&& new_used_len as int == used_len as int + (new_dir - old_dir as int) + item_len as int
            &&& new_used_len <= old(buf).len()
        }),
        inner_ends_bounded(old(buf)@, abs_start as int, n as int, old_wide, old_payload_len as int),
        forall|k: int| cidx as int <= k < (chunk_count as int - 1) ==> {
            let cum = #[trigger] spec_outer_cum(old(buf)@, k);
            let end = spec_outer_end(old(buf)@, k);
            cum <= count && end <= used_len - chunks_base
        },
    ensures
        final(buf).len() == old(buf).len(),
        slot.start <= slot.end <= new_used_len,
        slot.end - slot.start == item_len,
        (chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size)
            && le_word(old(buf)@, 0) == count
            && le_word(old(buf)@, 4) == chunk_count
            && abs_start as int == chunks_base as int + spec_chunk_rel_start(old(buf)@, cidx as int)
            && (abs_start as int + old_dir as int + old_payload_len as int)
                == chunks_base as int + spec_chunk_rel_end(old(buf)@, (used_len - chunks_base) as int, chunk_count as int, cidx as int)
            && le_u16(old(buf)@, abs_start as int) == (if old_wide { 32768 + n as int } else { n as int })
        ) ==> {
            let old_active = old(buf)@.subrange(0, used_len as int);
            let new_active = final(buf)@.subrange(0, new_used_len as int);
            let g = spec_chunk_prev_cum(old_active, cidx as int) + local as int;
            let s = final(buf)@.subrange(slot.start as int, slot.end as int);
            &&& chunked_list_valid(new_active, block_size)
            &&& 0 <= g <= spec_chunked_list_items(old_active).len()
            &&& spec_chunked_list_items(new_active)
                == spec_chunked_list_items(old_active).take(g) + seq![s] + spec_chunked_list_items(old_active).skip(g)
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    hide(spec_end_eq_inserted);
    let ghost orig = buf@;
    let new_n = n + 1;
    let new_payload_len = old_payload_len + item_len;
    let new_wide = new_payload_len > NARROW_PAYLOAD_LIMIT;
    let new_dir = chunk_dir_bytes(new_n, new_wide);
    let dir_grow = new_dir - old_dir;
    let chunk_grow = dir_grow + item_len;
    let outer_entries = chunk_count - 1;

    let prefix_len = if local == 0 {
        0u32
    } else if local == n {
        old_payload_len
    } else {
        read_inner_end_contained(buf, abs_start as usize, old_wide, local - 1)
    };
    proof {
        assert(prefix_len <= old_payload_len);
    }

    // Shift payload suffix + trailing chunks right, then payload prefix right.
    let m2_src = abs_start + old_dir + prefix_len;
    let m2_dst = abs_start + new_dir + prefix_len + item_len;
    if m2_src < used_len {
        let _ = move_bytes(buf, Span { start: m2_src, end: used_len }, m2_dst);
    }
    if prefix_len > 0 {
        let _ = move_bytes(
            buf,
            Span { start: abs_start + old_dir, end: m2_src },
            abs_start + new_dir,
        );
    }
    let ghost after_moves = buf@;
    proof {
        assert(forall|p: int| 0 <= p < abs_start + old_dir ==> #[trigger] after_moves[p] == orig[p]);
        assert(after_moves.subrange(abs_start as int + new_dir as int, abs_start as int + new_dir as int + prefix_len as int)
            =~= orig.subrange(abs_start as int + old_dir as int, abs_start as int + old_dir as int + prefix_len as int));
        assert(after_moves.subrange(m2_dst as int, new_used_len as int)
            =~= orig.subrange(m2_src as int, used_len as int));
        assert forall|j: int| 0 <= j < n - 1 implies
            #[trigger] spec_inner_end(buf@, abs_start as int, old_wide, j)
                == spec_inner_end(orig, abs_start as int, old_wide, j)
        by {
            lemma_spec_inner_end_eq(buf@, orig, abs_start as int, old_wide, j);
        };
    }

    // Rewrite `n` new inner ends backwards in-place (`new_w >= old_w` guarantees zero clobber!).
    let ghost old_w: int = if old_wide { 4 } else { 2 };
    let ghost new_w: int = if new_wide { 4 } else { 2 };
    let mut rem: u16 = n;
    while rem > 0
        invariant
            rem <= n,
            1 <= n < CHUNK_COUNT_MASK,
            local <= n,
            old_w == (if old_wide { 4int } else { 2int }),
            new_w == (if new_wide { 4int } else { 2int }),
            old_w <= new_w,
            !new_wide ==> new_payload_len <= NARROW_PAYLOAD_LIMIT,
            new_payload_len == old_payload_len + item_len,
            prefix_len <= old_payload_len,
            chunks_base <= abs_start,
            abs_start + new_dir + new_payload_len <= new_used_len <= buf.len(),
            buf.len() == orig.len(),
            after_moves.len() == orig.len(),
            old_dir as int == spec_chunk_dir_bytes(n as int, old_wide),
            new_dir as int == spec_chunk_dir_bytes(n as int + 1, new_wide),
            forall|p: int| 0 <= p < abs_start ==> #[trigger] buf@[p] == orig[p],
            forall|p: int| (abs_start + new_dir) as int <= p < new_used_len as int
                ==> #[trigger] buf@[p] == after_moves[p],
            forall|j: int| 0 <= j < n - 1 ==>
                0 <= #[trigger] spec_inner_end(orig, abs_start as int, old_wide, j) <= old_payload_len,
            forall|j: int| 0 <= j < rem && j < n - 1 ==>
                #[trigger] spec_inner_end(buf@, abs_start as int, old_wide, j)
                    == spec_inner_end(orig, abs_start as int, old_wide, j),
            forall|j: int| rem <= j < n ==>
                #[trigger] spec_inner_end(buf@, abs_start as int, new_wide, j) == (
                    if j > local { spec_inner_end(orig, abs_start as int, old_wide, j - 1) + item_len }
                    else if j == local { prefix_len + item_len }
                    else if j == n - 1 { old_payload_len as int }
                    else { spec_inner_end(orig, abs_start as int, old_wide, j) }
                ),
        decreases rem,
    {
        rem -= 1;
        let ghost pre_step = buf@;
        let val = if rem > local {
            let e = read_inner_end_contained(buf, abs_start as usize, old_wide, rem - 1);
            proof {
                assert(e as int == spec_inner_end(orig, abs_start as int, old_wide, rem as int - 1));
                assert(e <= old_payload_len);
            }
            e + item_len
        } else if rem == local {
            prefix_len + item_len
        } else if rem == n - 1 {
            old_payload_len
        } else {
            let e = read_inner_end_contained(buf, abs_start as usize, old_wide, rem);
            proof {
                assert(e as int == spec_inner_end(orig, abs_start as int, old_wide, rem as int));
                assert(e <= old_payload_len);
            }
            e
        };
        write_inner_end_contained(buf, abs_start as usize, new_wide, rem, val);
        proof {
            assert forall|j: int| 0 <= j < rem && j < n - 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, old_wide, j)
                    == spec_inner_end(orig, abs_start as int, old_wide, j)
            by {
                assert(abs_start + 2 + (j + 1) * old_w <= abs_start + 2 + rem * new_w);
                lemma_spec_inner_end_eq(buf@, pre_step, abs_start as int, old_wide, j);
            };
            assert forall|j: int| rem <= j < n implies
                #[trigger] spec_inner_end(buf@, abs_start as int, new_wide, j) == (
                    if j > local { spec_inner_end(orig, abs_start as int, old_wide, j - 1) + item_len }
                    else if j == local { prefix_len + item_len }
                    else if j == n - 1 { old_payload_len as int }
                    else { spec_inner_end(orig, abs_start as int, old_wide, j) }
                )
            by {
                if j > rem {
                    lemma_spec_inner_end_eq(buf@, pre_step, abs_start as int, new_wide, j);
                }
            };
        }
    }
    let ghost after_ends = buf@;

    // Write updated chunk header, patch trailing outer entries, and increment `count`.
    write_contained_u16(buf, abs_start as usize, encode_chunk_hdr(new_n, new_wide));
    let ghost after_hdr = buf@;
    if cidx < outer_entries {
        let ghost total_chunks_len: u32 = (used_len - chunks_base) as u32;
        proof {
            assert forall|j: int| cidx <= j < outer_entries implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum <= count && end <= total_chunks_len
            } by {
                lemma_le_word_eq(buf@, orig, 8 + j * 8);
                lemma_le_word_eq(buf@, orig, 8 + j * 8 + 4);
                assert(spec_outer_cum(orig, j) <= count);
                assert(spec_outer_end(orig, j) <= total_chunks_len);
            };
        }
        patch_outer_cum_and_end_add(
            buf,
            cidx,
            outer_entries,
            1,
            chunk_grow,
            Ghost(count),
            Ghost(total_chunks_len),
        );
    }
    let ghost after_outer = buf@;
    write_directory_word(buf, 0, count + 1);
    let slot_start = abs_start + new_dir + prefix_len;
    proof {
        if chunked_list_valid(orig.subrange(0, used_len as int), block_size)
            && le_word(orig, 0) == count
            && le_word(orig, 4) == chunk_count
            && abs_start as int == chunks_base as int + spec_chunk_rel_start(orig, cidx as int)
            && (abs_start as int + old_dir as int + old_payload_len as int)
                == chunks_base as int + spec_chunk_rel_end(orig, (used_len - chunks_base) as int, chunk_count as int, cidx as int)
            && le_u16(orig, abs_start as int) == (if old_wide { 32768 + n as int } else { n as int })
        {
            lemma_le_word_eq(buf@, orig, 4);
            lemma_le_u16_eq(after_outer, after_hdr, abs_start as int);
            lemma_le_u16_eq(buf@, after_outer, abs_start as int);
            assert forall|k: int| 0 <= k < cidx implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8); };
            assert forall|k: int| 0 <= k < cidx implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4); };
            assert forall|k: int| cidx <= k < outer_entries implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k) + 1
            by {
                lemma_le_word_eq(after_hdr, orig, 8 + k * 8);
                assert(spec_outer_cum(after_outer, k) == spec_outer_cum(after_hdr, k) + 1);
                lemma_le_word_eq(buf@, after_outer, 8 + k * 8);
            };
            assert forall|k: int| cidx <= k < outer_entries implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k) + chunk_grow
            by {
                lemma_le_word_eq(after_hdr, orig, 8 + k * 8 + 4);
                assert(spec_outer_end(after_outer, k) == spec_outer_end(after_hdr, k) + chunk_grow);
                lemma_le_word_eq(buf@, after_outer, 8 + k * 8 + 4);
            };
            assert(spec_end_eq_inserted(
                orig, buf@, abs_start as int, old_wide, new_wide, n as int, local as int,
                item_len as int, prefix_len as int, old_payload_len as int,
            )) by {
                reveal(spec_end_eq_inserted);
                assert forall|j: int| 0 <= j < n implies
                    #[trigger] spec_inner_end(buf@, abs_start as int, new_wide, j) == (
                        if j > local { spec_inner_end(orig, abs_start as int, old_wide, j - 1) + item_len }
                        else if j == local { prefix_len + item_len }
                        else if j == n - 1 { old_payload_len as int }
                        else { spec_inner_end(orig, abs_start as int, old_wide, j) }
                    )
                by {
                    lemma_spec_inner_end_eq(after_hdr, after_ends, abs_start as int, new_wide, j);
                    lemma_spec_inner_end_eq(after_outer, after_hdr, abs_start as int, new_wide, j);
                    lemma_spec_inner_end_eq(buf@, after_outer, abs_start as int, new_wide, j);
                };
            };
            assert(buf@.subrange(chunks_base as int, abs_start as int)
                =~= orig.subrange(chunks_base as int, abs_start as int));
            assert(buf@.subrange(abs_start as int + new_dir as int, slot_start as int)
                =~= orig.subrange(abs_start as int + old_dir as int, abs_start as int + old_dir as int + prefix_len as int));
            assert(buf@.subrange(slot_start as int + item_len as int, new_used_len as int)
                =~= orig.subrange(m2_src as int, used_len as int));
            lemma_insert_list_preserve(
                orig,
                buf@,
                used_len as int,
                new_used_len as int,
                block_size,
                cidx as int,
                local as int,
                chunks_base as int,
                abs_start as int,
                abs_start as int + old_dir as int + old_payload_len as int,
                abs_start as int + new_dir as int + new_payload_len as int,
                n as int,
                old_wide,
                new_wide,
                prefix_len as int,
                item_len as int,
            );
        }
    }
    Span { start: slot_start, end: slot_start + item_len }
}

/// Reserves a zero-copy `item_len`-byte slot at the end of a chunked variable `List`/`Map`/`Set` in-place,
/// returning `(new_used_len, item_slot_span)`.
///
/// The caller writes `item_len` payload bytes into `item_slot_span` immediately.
/// Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
#[verifier::spinoff_prover]
pub fn reserve_push_item(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    item_len: u32,
) -> (result: Result<(u32, Span)>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok((new_used, span)) =>
                new_used as usize <= final(buf).len()
                && span.start <= span.end
                && span.end <= new_used
                && span.end - span.start == item_len
                && (chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
                    let old_active = old(buf)@.subrange(0, used_len as int);
                    let new_active = final(buf)@.subrange(0, new_used as int);
                    let s = final(buf)@.subrange(span.start as int, span.end as int);
                    &&& chunked_list_valid(new_active, block_size)
                    &&& spec_chunked_list_items(new_active) == spec_chunked_list_items(old_active).push(s)
                }),
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    if block_size == 0 || block_size > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let (count, chunk_count) = {
        let (active, _) = buf.split_at(used_len as usize);
        match read_outer_header(active) {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    };
    if count == u32::MAX {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 0));
    }

    // Case 1: Empty list (`count == 0`).
    if count == 0 {
        let new_used_len = match 10u32.checked_add(item_len) {
            Some(v) => v,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        };
        if (new_used_len as usize) > buf.len() {
            return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
        }
        let ghost orig = buf@;
        let wide = item_len > NARROW_PAYLOAD_LIMIT;
        write_directory_word(buf, 0, 1);
        let ghost b1 = buf@;
        write_directory_word(buf, 4, 1);
        let ghost b2 = buf@;
        write_contained_u16(buf, 8, encode_chunk_hdr(1, wide));
        proof {
            if chunked_list_valid(orig.subrange(0, used_len as int), block_size) {
                lemma_le_word_eq(b2, b1, 0);
                lemma_le_word_eq(buf@, b2, 0);
                lemma_le_word_eq(buf@, b2, 4);
                lemma_empty_push_valid(buf@, new_used_len as int, item_len as int, block_size);
                reveal(spec_chunked_list_items);
                assert(spec_chunked_list_items(orig.subrange(0, used_len as int)) == Seq::<Seq<u8>>::empty());
                assert(Seq::<Seq<u8>>::empty().push(buf@.subrange(10, new_used_len as int))
                    =~= seq![buf@.subrange(10, new_used_len as int)]);
            }
        }
        return Ok((new_used_len, Span { start: 10, end: new_used_len }));
    }

    // Non-empty list.
    let ghost orig = buf@;
    proof {
        word_subrange(orig, 0, used_len as int, 0);
        word_subrange(orig, 0, used_len as int, 4);
    }
    let last_idx = chunk_count - 1;
    let chunks_base = 8 + last_idx * 8;
    let total_chunks_len = used_len - chunks_base;
    let (prev_cum, last_start_rel) = if last_idx == 0 {
        (0u32, 0u32)
    } else {
        let p = 8 + ((last_idx - 1) as usize) * 8;
        (read_contained_word(buf, p), read_contained_word(buf, p + 4))
    };
    if last_start_rel >= total_chunks_len || prev_cum >= count {
        return Err(Error::new(ErrorKind::InvalidBoundary, chunks_base));
    }
    let abs_last = chunks_base + last_start_rel;
    let (n, old_wide, old_dir, old_payload) =
        match parse_chunk_header(buf, abs_last, used_len, block_size) {
            Ok(v) => v,
            Err(e) => return Err(e),
        };
    if count - prev_cum != n as u32 {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_last));
    }

    // Case 2: Append into tail chunk (`n < block_size`).
    if n < block_size {
        match check_inner_ends_monotonic(buf, abs_last, n, old_wide, old_payload) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
        let new_n = n + 1;
        let new_payload = match old_payload.checked_add(item_len) {
            Some(v) => v,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        };
        let new_wide = new_payload > NARROW_PAYLOAD_LIMIT;
        let new_dir = chunk_dir_bytes(new_n, new_wide);
        let dir_grow = new_dir - old_dir;
        let new_used_len = match used_len.checked_add(dir_grow) {
            Some(v) => match v.checked_add(item_len) {
                Some(v2) => v2,
                None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
            },
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        };
        if (new_used_len as usize) > buf.len() {
            return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
        }
        proof {
            assert(0 <= le_u16(orig, abs_last as int) < 65536) by { reveal(le_u16); };
        }
        let slot = insert_into_chunk_apply(
            buf,
            used_len,
            count,
            chunk_count,
            last_idx,
            n,
            abs_last,
            n,
            old_wide,
            old_dir,
            old_payload,
            item_len,
            Ghost(chunks_base),
            Ghost(new_used_len),
            Ghost(block_size),
        );
        proof {
            let old_active = orig.subrange(0, used_len as int);
            if chunked_list_valid(old_active, block_size) {
                if last_idx > 0 {
                    word_subrange(orig, 0, used_len as int, 8 + (last_idx as int - 1) * 8);
                }
                lemma_chunked_list_items_len(old_active, block_size);
                let old_items = spec_chunked_list_items(old_active);
                let s = buf@.subrange(slot.start as int, slot.end as int);
                assert(old_items.take(old_items.len() as int) + seq![s] + old_items.skip(old_items.len() as int)
                    =~= old_items.push(s));
            }
        }
        return Ok((new_used_len, slot));
    }

    // Case 3: Tail chunk is full (`n == block_size`) -> append a new 1-item tail chunk.
    if chunk_count == u32::MAX {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 4));
    }
    let new_used_len = match used_len.checked_add(10) {
        Some(v) => match v.checked_add(item_len) {
            Some(v2) => v2,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        },
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (new_used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }

    // Shift all existing chunks `[chunks_base .. used_len]` right by +8 for the new outer entry.
    let _ = move_bytes(
        buf,
        Span { start: chunks_base, end: used_len },
        chunks_base + 8,
    );
    let ghost after_move = buf@;
    // Write new outer entry for the previously-last chunk at `8 + last_idx * 8`.
    let outer_off = 8 + (last_idx as usize) * 8;
    write_directory_word(buf, outer_off, count);
    let ghost after_cum = buf@;
    write_directory_word(buf, outer_off + 4, total_chunks_len);
    let ghost after_end = buf@;
    // Write new 1-item tail chunk header at `used_len + 8`.
    let new_chunk_start = used_len + 8;
    let wide = item_len > NARROW_PAYLOAD_LIMIT;
    write_contained_u16(buf, new_chunk_start as usize, encode_chunk_hdr(1, wide));
    let ghost after_hdr = buf@;
    // Update header `count` and `chunk_count`.
    write_directory_word(buf, 0, count + 1);
    let ghost after_cnt = buf@;
    write_directory_word(buf, 4, chunk_count + 1);
    proof {
        if chunked_list_valid(orig.subrange(0, used_len as int), block_size) {
            lemma_le_word_eq(buf@, after_cnt, 0);
            lemma_le_word_eq(buf@, after_cum, outer_off as int);
            lemma_le_word_eq(buf@, after_end, outer_off as int + 4);
            lemma_le_u16_eq(buf@, after_hdr, new_chunk_start as int);
            assert forall|k: int| 0 <= k < last_idx implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8); };
            assert forall|k: int| 0 <= k < last_idx implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4); };
            assert(buf@.subrange(chunks_base as int + 8, new_chunk_start as int)
                =~= orig.subrange(chunks_base as int, used_len as int));
            lemma_append_solo_list_preserve(
                orig, buf@, used_len as int, new_used_len as int, item_len as int, block_size,
            );
        }
    }
    Ok((new_used_len, Span { start: new_chunk_start + 2, end: new_used_len }))
}

/// Updates inner ends during [`reserve_replace_chunk_item`] when promoting `u16 -> u32`.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn replace_ends_widen(
    buf: &mut [u8],
    abs_start: u32,
    n: u16,
    local: u16,
    grow: u32,
    Ghost(old_payload_len): Ghost<u32>,
    Ghost(new_payload_len): Ghost<u32>,
)
    requires
        1 <= n <= CHUNK_COUNT_MASK,
        local < n,
        new_payload_len as int == old_payload_len as int + grow as int,
        abs_start as int + spec_chunk_dir_bytes(n as int, true) + new_payload_len as int <= old(buf).len(),
        abs_start as int + spec_chunk_dir_bytes(n as int, true) + new_payload_len as int <= u32::MAX,
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, false, old_payload_len as int),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(abs_start + 2 <= p < abs_start + spec_chunk_dir_bytes(n as int, true))
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        spec_end_eq_replaced(old(buf)@, final(buf)@, abs_start as int, false, true, n as int, local as int, grow as int),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    let ghost orig = buf@;
    let mut rem: u16 = n - 1;
    while rem > 0
        invariant
            rem <= n - 1,
            1 <= n <= CHUNK_COUNT_MASK,
            local < n,
            new_payload_len as int == old_payload_len as int + grow as int,
            abs_start as int + spec_chunk_dir_bytes(n as int, true) + new_payload_len as int <= buf.len(),
            abs_start as int + spec_chunk_dir_bytes(n as int, true) + new_payload_len as int <= u32::MAX,
            buf.len() == orig.len(),
            inner_ends_monotonic(orig, abs_start as int, n as int, false, old_payload_len as int),
            forall|j: int| 0 <= j < rem ==>
                #[trigger] spec_inner_end(buf@, abs_start as int, false, j)
                    == spec_inner_end(orig, abs_start as int, false, j),
            forall|j: int| rem <= j < n - 1 ==>
                #[trigger] spec_inner_end(buf@, abs_start as int, true, j) == (
                    if j < local { spec_inner_end(orig, abs_start as int, false, j) }
                    else { spec_inner_end(orig, abs_start as int, false, j) + grow }
                ),
            forall|p: int| 0 <= p < orig.len()
                && !(abs_start + 2 <= p < abs_start + spec_chunk_dir_bytes(n as int, true))
                ==> #[trigger] buf@[p] == orig[p],
        decreases rem,
    {
        rem -= 1;
        let e = read_inner_end_contained(buf, abs_start as usize, false, rem);
        proof {
            assert(e as int == spec_inner_end(orig, abs_start as int, false, rem as int));
            assert(e <= old_payload_len);
        }
        let ghost prev_buf = buf@;
        let adj = if rem >= local { e + grow } else { e };
        write_inner_end_contained(buf, abs_start as usize, true, rem, adj);
        proof {
            assert forall|j: int| 0 <= j < rem implies
                #[trigger] spec_inner_end(buf@, abs_start as int, false, j)
                    == spec_inner_end(orig, abs_start as int, false, j)
            by {
                assert(abs_start + 2 + (j + 1) * 2 <= abs_start + 2 + rem * 4);
                lemma_spec_inner_end_eq(buf@, prev_buf, abs_start as int, false, j);
                assert(spec_inner_end(prev_buf, abs_start as int, false, j)
                    == spec_inner_end(orig, abs_start as int, false, j));
            };
            assert forall|j: int| rem <= j < n - 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, true, j) == (
                    if j < local { spec_inner_end(orig, abs_start as int, false, j) }
                    else { spec_inner_end(orig, abs_start as int, false, j) + grow }
                )
            by {
                if j > rem {
                    lemma_spec_inner_end_eq(buf@, prev_buf, abs_start as int, true, j);
                }
            };
        }
    }
}

/// Updates inner ends during [`reserve_replace_chunk_item`] when demoting `u32 -> u16`.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn replace_ends_narrow(
    buf: &mut [u8],
    abs_start: u32,
    n: u16,
    local: u16,
    shrink: u32,
    Ghost(old_payload_len): Ghost<u32>,
    Ghost(new_payload_len): Ghost<u32>,
    Ghost(prefix_len): Ghost<u32>,
    Ghost(old_item_len): Ghost<u32>,
)
    requires
        1 <= n <= CHUNK_COUNT_MASK,
        local < n,
        new_payload_len as int + shrink as int == old_payload_len as int,
        new_payload_len <= NARROW_PAYLOAD_LIMIT,
        shrink <= old_item_len,
        prefix_len as int + old_item_len as int <= old_payload_len as int,
        prefix_len <= new_payload_len,
        abs_start as int + spec_chunk_dir_bytes(n as int, true) + old_payload_len as int <= old(buf).len(),
        abs_start as int + spec_chunk_dir_bytes(n as int, true) + old_payload_len as int <= u32::MAX,
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, true, old_payload_len as int),
        prefix_len as int == spec_item_rel_start(old(buf)@, abs_start as int, true, local as int),
        (prefix_len as int + old_item_len as int)
            == spec_item_rel_end(old(buf)@, abs_start as int, true, n as int, old_payload_len as int, local as int),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(abs_start + 2 <= p < abs_start + spec_chunk_dir_bytes(n as int, false))
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        spec_end_eq_replaced(old(buf)@, final(buf)@, abs_start as int, true, false, n as int, local as int, -(shrink as int)),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    let ghost orig = buf@;
    let cnt = n - 1;
    let mut i: u16 = 0;
    while i < cnt
        invariant
            i <= cnt,
            cnt == n - 1,
            1 <= n <= CHUNK_COUNT_MASK,
            local < n,
            new_payload_len as int + shrink as int == old_payload_len as int,
            new_payload_len <= NARROW_PAYLOAD_LIMIT,
            shrink <= old_item_len,
            prefix_len as int + old_item_len as int <= old_payload_len as int,
            prefix_len <= new_payload_len,
            abs_start as int + spec_chunk_dir_bytes(n as int, true) + old_payload_len as int <= buf.len(),
            abs_start as int + spec_chunk_dir_bytes(n as int, true) + old_payload_len as int <= u32::MAX,
            buf.len() == orig.len(),
            inner_ends_monotonic(orig, abs_start as int, n as int, true, old_payload_len as int),
            prefix_len as int == spec_item_rel_start(orig, abs_start as int, true, local as int),
            (prefix_len as int + old_item_len as int)
                == spec_item_rel_end(orig, abs_start as int, true, n as int, old_payload_len as int, local as int),
            forall|p: int| 0 <= p < orig.len()
                && !(abs_start + 2 <= p < abs_start + 2 + i * 2)
                ==> #[trigger] buf@[p] == orig[p],
            forall|j: int| 0 <= j < i ==>
                #[trigger] spec_inner_end(buf@, abs_start as int, false, j) == (
                    if j < local { spec_inner_end(orig, abs_start as int, true, j) }
                    else { spec_inner_end(orig, abs_start as int, true, j) - shrink }
                ),
        decreases cnt - i,
    {
        proof {
            assert(abs_start + 2 + i * 2 <= abs_start + 2 + i * 4);
            lemma_spec_inner_end_eq(buf@, orig, abs_start as int, true, i as int);
        }
        let e = read_inner_end_contained(buf, abs_start as usize, true, i);
        let adj = if i >= local {
            proof {
                lemma_inner_end_ge_item_end(
                    orig, abs_start as int, n as int, true, old_payload_len as int,
                    local as int, i as int, (prefix_len as int + old_item_len as int),
                );
                assert(e >= prefix_len + old_item_len);
                assert(e <= old_payload_len);
                assert(e - shrink <= new_payload_len);
            }
            e - shrink
        } else {
            proof {
                lemma_inner_end_le_item_start(
                    orig, abs_start as int, n as int, true, old_payload_len as int,
                    local as int, i as int, prefix_len as int,
                );
                assert(e <= prefix_len <= new_payload_len);
            }
            e
        };
        let ghost prev_buf = buf@;
        write_inner_end_contained(buf, abs_start as usize, false, i, adj);
        proof {
            assert forall|j: int| 0 <= j < i + 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, false, j) == (
                    if j < local { spec_inner_end(orig, abs_start as int, true, j) }
                    else { spec_inner_end(orig, abs_start as int, true, j) - shrink }
                )
            by {
                if j < i {
                    lemma_spec_inner_end_eq(buf@, prev_buf, abs_start as int, false, j);
                }
            };
        }
        i += 1;
    }
}

/// Updates wide (`u32`) inner ends during [`reserve_replace_chunk_item`] when width is unchanged.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn replace_ends_same_width_wide(
    buf: &mut [u8],
    abs_start: u32,
    n: u16,
    local: u16,
    old_item_len: u32,
    new_item_len: u32,
    Ghost(old_payload_len): Ghost<u32>,
    Ghost(new_payload_len): Ghost<u32>,
    Ghost(prefix_len): Ghost<u32>,
)
    requires
        2 <= n <= CHUNK_COUNT_MASK,
        local < n - 1,
        new_payload_len as int == old_payload_len as int - old_item_len as int + new_item_len as int,
        prefix_len as int + old_item_len as int <= old_payload_len as int,
        abs_start as int + spec_chunk_dir_bytes(n as int, true) <= old(buf).len(),
        abs_start as int + spec_chunk_dir_bytes(n as int, true) <= u32::MAX,
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, true, old_payload_len as int),
        (prefix_len as int + old_item_len as int)
            == spec_item_rel_end(old(buf)@, abs_start as int, true, n as int, old_payload_len as int, local as int),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(abs_start + 2 <= p < abs_start + spec_chunk_dir_bytes(n as int, true))
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        spec_end_eq_replaced(
            old(buf)@, final(buf)@, abs_start as int, true, true, n as int, local as int,
            new_item_len as int - old_item_len as int,
        ),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    let cnt = n - 1;
    let ghost orig = buf@;
    let rem_cnt = (cnt - local) as usize;
    let start_off = (abs_start as usize) + 2 + (local as usize) * 4;
    let win_len = rem_cnt * 4;
    let (_, tail) = buf.split_at_mut(start_off);
    let (window, _) = tail.split_at_mut(win_len);
    let ghost orig_win = window@;
    if new_item_len > old_item_len {
        let grow = new_item_len - old_item_len;
        let mut off: usize = 0;
        let ghost mut k: int = 0;
        while off + 4 <= window.len()
            invariant
                0 <= k <= rem_cnt,
                off == k * 4,
                win_len == rem_cnt * 4,
                window.len() == win_len,
                orig_win.len() == win_len,
                start_off as int + win_len as int <= orig.len(),
                orig_win == orig.subrange(start_off as int, start_off as int + win_len as int),
                start_off == abs_start as int + 2 + local as int * 4,
                rem_cnt == cnt - local,
                cnt == n - 1,
                new_payload_len as int == old_payload_len as int - old_item_len as int + new_item_len as int,
                grow == new_item_len - old_item_len,
                inner_ends_monotonic(orig, abs_start as int, n as int, true, old_payload_len as int),
                forall|p: int| off <= p < window.len() ==> #[trigger] window@[p] == orig_win[p],
                forall|m: int| 0 <= m < k ==>
                    #[trigger] le_word(window@, m * 4) == spec_inner_end(orig, abs_start as int, true, local as int + m) + grow,
            decreases rem_cnt - k,
        {
            proof {
                word_subrange(orig, start_off as int, start_off as int + win_len as int, off as int);
                lemma_le_word_eq(window@, orig_win, off as int);
                assert(le_word(window@, off as int)
                    == spec_inner_end(orig, abs_start as int, true, local as int + k));
                assert(le_word(window@, off as int) <= old_payload_len);
            }
            let e = read_contained_word(window, off);
            let ghost prev_win = window@;
            write_directory_word(window, off, e + grow);
            proof {
                assert forall|m: int| 0 <= m < k + 1 implies
                    #[trigger] le_word(window@, m * 4) == spec_inner_end(orig, abs_start as int, true, local as int + m) + grow
                by {
                    if m < k {
                        lemma_le_word_eq(window@, prev_win, m * 4);
                    }
                };
            }
            off += 4;
            proof { k = k + 1; }
        }
    } else {
        let shrink = old_item_len - new_item_len;
        let mut off: usize = 0;
        let ghost mut k: int = 0;
        while off + 4 <= window.len()
            invariant
                0 <= k <= rem_cnt,
                off == k * 4,
                win_len == rem_cnt * 4,
                window.len() == win_len,
                orig_win.len() == win_len,
                start_off as int + win_len as int <= orig.len(),
                orig_win == orig.subrange(start_off as int, start_off as int + win_len as int),
                start_off == abs_start as int + 2 + local as int * 4,
                rem_cnt == cnt - local,
                cnt == n - 1,
                shrink == old_item_len - new_item_len,
                prefix_len as int + old_item_len as int <= old_payload_len as int,
                inner_ends_monotonic(orig, abs_start as int, n as int, true, old_payload_len as int),
                (prefix_len as int + old_item_len as int)
                    == spec_item_rel_end(orig, abs_start as int, true, n as int, old_payload_len as int, local as int),
                forall|p: int| off <= p < window.len() ==> #[trigger] window@[p] == orig_win[p],
                forall|m: int| 0 <= m < k ==>
                    #[trigger] le_word(window@, m * 4) == spec_inner_end(orig, abs_start as int, true, local as int + m) - shrink,
            decreases rem_cnt - k,
        {
            proof {
                word_subrange(orig, start_off as int, start_off as int + win_len as int, off as int);
                lemma_le_word_eq(window@, orig_win, off as int);
                assert(le_word(window@, off as int)
                    == spec_inner_end(orig, abs_start as int, true, local as int + k));
                lemma_inner_end_ge_item_end(
                    orig, abs_start as int, n as int, true, old_payload_len as int,
                    local as int, local as int + k, (prefix_len as int + old_item_len as int),
                );
            }
            let e = read_contained_word(window, off);
            let ghost prev_win = window@;
            write_directory_word(window, off, e - shrink);
            proof {
                assert forall|m: int| 0 <= m < k + 1 implies
                    #[trigger] le_word(window@, m * 4) == spec_inner_end(orig, abs_start as int, true, local as int + m) - shrink
                by {
                    if m < k {
                        lemma_le_word_eq(window@, prev_win, m * 4);
                    }
                };
            }
            off += 4;
            proof { k = k + 1; }
        }
    }
    let ghost final_win = window@;
    proof {
        assert forall|j: int| 0 <= j < n - 1 implies
            #[trigger] spec_inner_end(buf@, abs_start as int, true, j) == (
                if j < local { spec_inner_end(orig, abs_start as int, true, j) }
                else { spec_inner_end(orig, abs_start as int, true, j) + (new_item_len as int - old_item_len as int) }
            )
        by {
            if j < local {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, true, j);
            } else {
                let m = j - local;
                word_subrange(buf@, start_off as int, start_off as int + win_len as int, m * 4);
                assert(buf@.subrange(start_off as int, start_off as int + win_len as int) =~= final_win);
                assert(le_word(final_win, m * 4) == spec_inner_end(orig, abs_start as int, true, local as int + m) + (new_item_len as int - old_item_len as int));
            }
        };
    }
}

/// Updates narrow (`u16`) inner ends during [`reserve_replace_chunk_item`] when width is unchanged.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn replace_ends_same_width_narrow(
    buf: &mut [u8],
    abs_start: u32,
    n: u16,
    local: u16,
    old_item_len: u32,
    new_item_len: u32,
    Ghost(old_payload_len): Ghost<u32>,
    Ghost(new_payload_len): Ghost<u32>,
    Ghost(prefix_len): Ghost<u32>,
)
    requires
        2 <= n <= CHUNK_COUNT_MASK,
        local < n - 1,
        old_payload_len <= NARROW_PAYLOAD_LIMIT,
        new_payload_len <= NARROW_PAYLOAD_LIMIT,
        new_payload_len as int == old_payload_len as int - old_item_len as int + new_item_len as int,
        prefix_len as int + old_item_len as int <= old_payload_len as int,
        abs_start as int + spec_chunk_dir_bytes(n as int, false) <= old(buf).len(),
        abs_start as int + spec_chunk_dir_bytes(n as int, false) <= u32::MAX,
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, false, old_payload_len as int),
        (prefix_len as int + old_item_len as int)
            == spec_item_rel_end(old(buf)@, abs_start as int, false, n as int, old_payload_len as int, local as int),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(abs_start + 2 <= p < abs_start + spec_chunk_dir_bytes(n as int, false))
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        spec_end_eq_replaced(
            old(buf)@, final(buf)@, abs_start as int, false, false, n as int, local as int,
            new_item_len as int - old_item_len as int,
        ),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    let cnt = n - 1;
    let ghost orig = buf@;
    let rem_cnt = (cnt - local) as usize;
    let start_off = (abs_start as usize) + 2 + (local as usize) * 2;
    let win_len = rem_cnt * 2;
    let (_, tail) = buf.split_at_mut(start_off);
    let (window, _) = tail.split_at_mut(win_len);
    let ghost orig_win = window@;
    if new_item_len > old_item_len {
        let grow = (new_item_len - old_item_len) as u16;
        let mut off: usize = 0;
        let ghost mut k: int = 0;
        while off + 2 <= window.len()
            invariant
                0 <= k <= rem_cnt,
                off == k * 2,
                win_len == rem_cnt * 2,
                window.len() == win_len,
                orig_win.len() == win_len,
                start_off as int + win_len as int <= orig.len(),
                orig_win == orig.subrange(start_off as int, start_off as int + win_len as int),
                start_off == abs_start as int + 2 + local as int * 2,
                rem_cnt == cnt - local,
                cnt == n - 1,
                old_payload_len <= NARROW_PAYLOAD_LIMIT,
                new_payload_len <= NARROW_PAYLOAD_LIMIT,
                new_payload_len as int == old_payload_len as int - old_item_len as int + new_item_len as int,
                grow as int == new_item_len as int - old_item_len as int,
                inner_ends_monotonic(orig, abs_start as int, n as int, false, old_payload_len as int),
                forall|p: int| off <= p < window.len() ==> #[trigger] window@[p] == orig_win[p],
                forall|m: int| 0 <= m < k ==>
                    #[trigger] le_u16(window@, m * 2) == spec_inner_end(orig, abs_start as int, false, local as int + m) + grow,
            decreases rem_cnt - k,
        {
            proof {
                u16_subrange(orig, start_off as int, start_off as int + win_len as int, off as int);
                lemma_le_u16_eq(window@, orig_win, off as int);
                assert(le_u16(window@, off as int)
                    == spec_inner_end(orig, abs_start as int, false, local as int + k));
                assert(le_u16(window@, off as int) <= old_payload_len);
            }
            let e = read_contained_u16(window, off);
            let ghost prev_win = window@;
            write_contained_u16(window, off, e + grow);
            proof {
                assert forall|m: int| 0 <= m < k + 1 implies
                    #[trigger] le_u16(window@, m * 2) == spec_inner_end(orig, abs_start as int, false, local as int + m) + grow
                by {
                    if m < k {
                        lemma_le_u16_eq(window@, prev_win, m * 2);
                    }
                };
            }
            off += 2;
            proof { k = k + 1; }
        }
    } else {
        let shrink = (old_item_len - new_item_len) as u16;
        let mut off: usize = 0;
        let ghost mut k: int = 0;
        while off + 2 <= window.len()
            invariant
                0 <= k <= rem_cnt,
                off == k * 2,
                win_len == rem_cnt * 2,
                window.len() == win_len,
                orig_win.len() == win_len,
                start_off as int + win_len as int <= orig.len(),
                orig_win == orig.subrange(start_off as int, start_off as int + win_len as int),
                start_off == abs_start as int + 2 + local as int * 2,
                rem_cnt == cnt - local,
                cnt == n - 1,
                old_payload_len <= NARROW_PAYLOAD_LIMIT,
                shrink as int == old_item_len as int - new_item_len as int,
                prefix_len as int + old_item_len as int <= old_payload_len as int,
                inner_ends_monotonic(orig, abs_start as int, n as int, false, old_payload_len as int),
                (prefix_len as int + old_item_len as int)
                    == spec_item_rel_end(orig, abs_start as int, false, n as int, old_payload_len as int, local as int),
                forall|p: int| off <= p < window.len() ==> #[trigger] window@[p] == orig_win[p],
                forall|m: int| 0 <= m < k ==>
                    #[trigger] le_u16(window@, m * 2) == spec_inner_end(orig, abs_start as int, false, local as int + m) - shrink,
            decreases rem_cnt - k,
        {
            proof {
                u16_subrange(orig, start_off as int, start_off as int + win_len as int, off as int);
                lemma_le_u16_eq(window@, orig_win, off as int);
                assert(le_u16(window@, off as int)
                    == spec_inner_end(orig, abs_start as int, false, local as int + k));
                lemma_inner_end_ge_item_end(
                    orig, abs_start as int, n as int, false, old_payload_len as int,
                    local as int, local as int + k, (prefix_len as int + old_item_len as int),
                );
            }
            let e = read_contained_u16(window, off);
            let ghost prev_win = window@;
            write_contained_u16(window, off, e - shrink);
            proof {
                assert forall|m: int| 0 <= m < k + 1 implies
                    #[trigger] le_u16(window@, m * 2) == spec_inner_end(orig, abs_start as int, false, local as int + m) - shrink
                by {
                    if m < k {
                        lemma_le_u16_eq(window@, prev_win, m * 2);
                    }
                };
            }
            off += 2;
            proof { k = k + 1; }
        }
    }
    let ghost final_win = window@;
    proof {
        assert forall|j: int| 0 <= j < n - 1 implies
            #[trigger] spec_inner_end(buf@, abs_start as int, false, j) == (
                if j < local { spec_inner_end(orig, abs_start as int, false, j) }
                else { spec_inner_end(orig, abs_start as int, false, j) + (new_item_len as int - old_item_len as int) }
            )
        by {
            if j < local {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, false, j);
            } else {
                let m = j - local;
                u16_subrange(buf@, start_off as int, start_off as int + win_len as int, m * 2);
                assert(buf@.subrange(start_off as int, start_off as int + win_len as int) =~= final_win);
                assert(le_u16(final_win, m * 2) == spec_inner_end(orig, abs_start as int, false, local as int + m) + (new_item_len as int - old_item_len as int));
            }
        };
    }
}

/// Updates inner ends during [`reserve_replace_chunk_item`] when directory width is unchanged (`n > 1`).
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn replace_ends_same_width(
    buf: &mut [u8],
    abs_start: u32,
    n: u16,
    wide: bool,
    local: u16,
    old_item_len: u32,
    new_item_len: u32,
    Ghost(old_payload_len): Ghost<u32>,
    Ghost(new_payload_len): Ghost<u32>,
    Ghost(prefix_len): Ghost<u32>,
)
    requires
        2 <= n <= CHUNK_COUNT_MASK,
        local < n,
        !wide ==> old_payload_len <= NARROW_PAYLOAD_LIMIT,
        !wide ==> new_payload_len <= NARROW_PAYLOAD_LIMIT,
        new_payload_len as int == old_payload_len as int - old_item_len as int + new_item_len as int,
        prefix_len as int + old_item_len as int <= old_payload_len as int,
        abs_start as int + spec_chunk_dir_bytes(n as int, wide) <= old(buf).len(),
        abs_start as int + spec_chunk_dir_bytes(n as int, wide) <= u32::MAX,
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, wide, old_payload_len as int),
        (prefix_len as int + old_item_len as int)
            == spec_item_rel_end(old(buf)@, abs_start as int, wide, n as int, old_payload_len as int, local as int),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(abs_start + 2 <= p < abs_start + spec_chunk_dir_bytes(n as int, wide))
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        spec_end_eq_replaced(
            old(buf)@,
            final(buf)@,
            abs_start as int,
            wide,
            wide,
            n as int,
            local as int,
            new_item_len as int - old_item_len as int,
        ),
    no_unwind
{
    let cnt = n - 1;
    if local >= cnt {
        return;
    }
    if wide {
        replace_ends_same_width_wide(
            buf, abs_start, n, local, old_item_len, new_item_len,
            Ghost(old_payload_len), Ghost(new_payload_len), Ghost(prefix_len),
        );
    } else {
        replace_ends_same_width_narrow(
            buf, abs_start, n, local, old_item_len, new_item_len,
            Ghost(old_payload_len), Ghost(new_payload_len), Ghost(prefix_len),
        );
    }
}

/// Executes the 3-branch payload-move + inner-directory update of [`reserve_replace_chunk_item`].
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn replace_chunk_body(
    buf: &mut [u8],
    used_len: u32,
    abs_start: u32,
    n: u16,
    old_wide: bool,
    local: u16,
    old_dir: u32,
    new_dir: u32,
    prefix_len: u32,
    old_item_len: u32,
    new_item_len: u32,
    Ghost(new_wide): Ghost<bool>,
    Ghost(old_payload_len): Ghost<u32>,
    Ghost(new_payload_len): Ghost<u32>,
    Ghost(new_used_len): Ghost<u32>,
)
    requires
        1 <= n <= CHUNK_COUNT_MASK,
        local < n,
        old_wide == (old_payload_len > NARROW_PAYLOAD_LIMIT),
        new_wide == (new_payload_len > NARROW_PAYLOAD_LIMIT),
        old_dir as int == spec_chunk_dir_bytes(n as int, old_wide),
        new_dir as int == spec_chunk_dir_bytes(n as int, new_wide),
        prefix_len as int + old_item_len as int <= old_payload_len as int,
        new_payload_len as int == old_payload_len as int - old_item_len as int + new_item_len as int,
        abs_start as int + old_dir as int + old_payload_len as int <= used_len <= old(buf).len(),
        new_used_len as int == used_len as int + (new_dir as int + new_payload_len as int)
            - (old_dir as int + old_payload_len as int),
        new_used_len <= old(buf).len(),
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, old_wide, old_payload_len as int),
        prefix_len as int == spec_item_rel_start(old(buf)@, abs_start as int, old_wide, local as int),
        (prefix_len as int + old_item_len as int)
            == spec_item_rel_end(old(buf)@, abs_start as int, old_wide, n as int, old_payload_len as int, local as int),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < abs_start ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        spec_end_eq_replaced(
            old(buf)@,
            final(buf)@,
            abs_start as int,
            old_wide,
            new_wide,
            n as int,
            local as int,
            new_item_len as int - old_item_len as int,
        ),
        final(buf)@.subrange(abs_start as int + new_dir as int, abs_start as int + new_dir as int + prefix_len as int)
            == old(buf)@.subrange(abs_start as int + old_dir as int, abs_start as int + old_dir as int + prefix_len as int),
        final(buf)@.subrange(abs_start as int + new_dir as int + prefix_len as int + new_item_len as int, new_used_len as int)
            == old(buf)@.subrange(abs_start as int + old_dir as int + prefix_len as int + old_item_len as int, used_len as int),
{
    hide(le_word);
    hide(le_u16);
    let ghost orig = buf@;
    let m1_src = abs_start + old_dir;
    let m1_dst = abs_start + new_dir;
    let m2_src = m1_src + prefix_len + old_item_len;
    let m2_dst = m1_dst + prefix_len + new_item_len;

    if new_dir > old_dir {
        let _ = move_bytes(buf, Span { start: m2_src, end: used_len }, m2_dst);
        if prefix_len > 0 {
            let _ = move_bytes(buf, Span { start: m1_src, end: m1_src + prefix_len }, m1_dst);
        }
        let ghost post_moves = buf@;
        proof {
            assert forall|j: int| 0 <= j < n - 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, false, j)
                    == spec_inner_end(orig, abs_start as int, false, j)
            by {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, false, j);
            };
        }
        replace_ends_widen(
            buf,
            abs_start,
            n,
            local,
            new_item_len - old_item_len,
            Ghost(old_payload_len),
            Ghost(new_payload_len),
        );
        proof {
            assert(buf@.subrange(m1_dst as int, m1_dst as int + prefix_len as int)
                =~= orig.subrange(m1_src as int, m1_src as int + prefix_len as int));
            assert(buf@.subrange(m2_dst as int, new_used_len as int)
                =~= orig.subrange(m2_src as int, used_len as int));
            assert forall|j: int| 0 <= j < n - 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, true, j) == (
                    if j < local { spec_inner_end(orig, abs_start as int, false, j) }
                    else { spec_inner_end(orig, abs_start as int, false, j) + (new_item_len as int - old_item_len as int) }
                )
            by {
                lemma_end_eq_replaced_at(
                    post_moves, buf@, abs_start as int, false, true, n as int, local as int,
                    new_item_len as int - old_item_len as int, j,
                );
            };
        }
    } else if new_dir < old_dir {
        replace_ends_narrow(
            buf,
            abs_start,
            n,
            local,
            old_item_len - new_item_len,
            Ghost(old_payload_len),
            Ghost(new_payload_len),
            Ghost(prefix_len),
            Ghost(old_item_len),
        );
        let ghost post_ends = buf@;
        if prefix_len > 0 {
            let _ = move_bytes(buf, Span { start: m1_src, end: m1_src + prefix_len }, m1_dst);
        }
        let _ = move_bytes(buf, Span { start: m2_src, end: used_len }, m2_dst);
        proof {
            assert(buf@.subrange(m1_dst as int, m1_dst as int + prefix_len as int)
                =~= orig.subrange(m1_src as int, m1_src as int + prefix_len as int));
            assert(buf@.subrange(m2_dst as int, new_used_len as int)
                =~= orig.subrange(m2_src as int, used_len as int));
            assert forall|j: int| 0 <= j < n - 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, false, j) == (
                    if j < local { spec_inner_end(orig, abs_start as int, true, j) }
                    else { spec_inner_end(orig, abs_start as int, true, j) + (new_item_len as int - old_item_len as int) }
                )
            by {
                lemma_spec_inner_end_eq(buf@, post_ends, abs_start as int, false, j);
                lemma_end_eq_replaced_at(
                    orig, post_ends, abs_start as int, true, false, n as int, local as int,
                    new_item_len as int - old_item_len as int, j,
                );
            };
        }
    } else {
        let _ = move_bytes(buf, Span { start: m2_src, end: used_len }, m2_dst);
        let ghost post_moves = buf@;
        if n > 1 {
            proof {
                assert(old_wide == new_wide);
                assert forall|j: int| 0 <= j < n - 1 implies
                    #[trigger] spec_inner_end(buf@, abs_start as int, old_wide, j)
                        == spec_inner_end(orig, abs_start as int, old_wide, j)
                by {
                    lemma_spec_inner_end_eq(buf@, orig, abs_start as int, old_wide, j);
                };
            }
            replace_ends_same_width(
                buf,
                abs_start,
                n,
                old_wide,
                local,
                old_item_len,
                new_item_len,
                Ghost(old_payload_len),
                Ghost(new_payload_len),
                Ghost(prefix_len),
            );
            proof {
                assert forall|j: int| 0 <= j < n - 1 implies
                    #[trigger] spec_inner_end(buf@, abs_start as int, new_wide, j) == (
                        if j < local { spec_inner_end(orig, abs_start as int, old_wide, j) }
                        else { spec_inner_end(orig, abs_start as int, old_wide, j) + (new_item_len as int - old_item_len as int) }
                    )
                by {
                    lemma_end_eq_replaced_at(
                        post_moves, buf@, abs_start as int, old_wide, new_wide, n as int, local as int,
                        new_item_len as int - old_item_len as int, j,
                    );
                };
            }
        }
        proof {
            assert(buf@.subrange(m1_dst as int, m1_dst as int + prefix_len as int)
                =~= orig.subrange(m1_src as int, m1_src as int + prefix_len as int));
            assert(buf@.subrange(m2_dst as int, new_used_len as int)
                =~= orig.subrange(m2_src as int, used_len as int));
        }
    }
}

/// Internal preflight resolution of a chunk's outer and header metadata for mutators.
struct ResolvedChunk {
    count: u32,
    chunk_count: u32,
    outer_entries: u32,
    chunks_base: u32,
    total_chunks_len: u32,
    prev_cum: u32,
    cur_cum: u32,
    chunk_start_rel: u32,
    chunk_end_rel: u32,
    abs_start: u32,
    abs_end: u32,
    n: u16,
    wide: bool,
    dir: u32,
    payload_len: u32,
}

#[inline(always)]
fn resolve_chunk_inner(
    buf: &[u8],
    used_len: u32,
    block_size: u16,
    chunk_idx: u32,
    check_canonical: bool,
) -> (result: Result<ResolvedChunk>)
    ensures
        match result {
            Ok(rc) => {
                &&& 1 <= block_size <= CHUNK_COUNT_MASK
                &&& used_len as usize <= buf@.len()
                &&& rc.count >= 1
                &&& rc.chunk_count >= 1
                &&& rc.outer_entries == rc.chunk_count - 1
                &&& chunk_idx < rc.chunk_count
                &&& rc.chunks_base as int == 8 + (rc.outer_entries as int) * 8
                &&& rc.chunks_base <= used_len
                &&& rc.total_chunks_len == used_len - rc.chunks_base
                &&& rc.prev_cum < rc.cur_cum
                &&& rc.cur_cum <= rc.count
                &&& rc.prev_cum as int == spec_chunk_prev_cum(buf@, chunk_idx as int)
                &&& rc.cur_cum as int == spec_chunk_cum(buf@, rc.count as int, rc.chunk_count as int, chunk_idx as int)
                &&& rc.chunk_start_rel < rc.chunk_end_rel <= rc.total_chunks_len
                &&& rc.chunk_start_rel as int == spec_chunk_rel_start(buf@, chunk_idx as int)
                &&& rc.chunk_end_rel as int == spec_chunk_rel_end(
                    buf@,
                    rc.total_chunks_len as int,
                    rc.chunk_count as int,
                    chunk_idx as int,
                )
                &&& rc.abs_start == rc.chunks_base + rc.chunk_start_rel
                &&& rc.abs_end == rc.chunks_base + rc.chunk_end_rel
                &&& 1 <= rc.n <= block_size
                &&& rc.n as int == le_u16(buf@, rc.abs_start as int) % 32768
                &&& rc.wide == (le_u16(buf@, rc.abs_start as int) >= 32768)
                &&& rc.cur_cum - rc.prev_cum == rc.n as u32
                &&& rc.dir as int == spec_chunk_dir_bytes(rc.n as int, rc.wide)
                &&& rc.dir + rc.payload_len == rc.abs_end - rc.abs_start
                &&& (check_canonical ==> rc.wide == (rc.payload_len > NARROW_PAYLOAD_LIMIT))
                &&& (!rc.wide ==> rc.payload_len <= NARROW_PAYLOAD_LIMIT)
                &&& rc.count as int == le_word(buf@, 0)
                &&& rc.chunk_count as int == le_word(buf@, 4)
            },
            Err(_) => true,
        },
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    if block_size == 0 || block_size > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let (active, _) = buf.split_at(used_len as usize);
    let (count, chunk_count) = match read_outer_header(active) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if count == 0 || chunk_idx >= chunk_count {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    proof {
        word_subrange(buf@, 0, used_len as int, 0);
        word_subrange(buf@, 0, used_len as int, 4);
    }
    let outer_entries = chunk_count - 1;
    let chunks_base = 8 + outer_entries * 8;
    let total_chunks_len = used_len - chunks_base;

    let (prev_cum, chunk_start_rel) = if chunk_idx == 0 {
        (0u32, 0u32)
    } else {
        let p = 8 + ((chunk_idx - 1) as usize) * 8;
        (read_contained_word(buf, p), read_contained_word(buf, p + 4))
    };
    let (cur_cum, chunk_end_rel) = if chunk_idx == outer_entries {
        (count, total_chunks_len)
    } else {
        let p = 8 + (chunk_idx as usize) * 8;
        (read_contained_word(buf, p), read_contained_word(buf, p + 4))
    };
    if chunk_start_rel >= chunk_end_rel
        || chunk_end_rel > total_chunks_len
        || cur_cum <= prev_cum
        || cur_cum > count
    {
        let err_off = if chunk_idx < outer_entries { 8 + chunk_idx * 8 } else { chunks_base };
        return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
    }
    let abs_start = chunks_base + chunk_start_rel;
    let abs_end = chunks_base + chunk_end_rel;
    let (n, wide, dir, payload_len) = if check_canonical {
        match parse_chunk_header(buf, abs_start, abs_end, block_size) {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    } else {
        match parse_chunk_header_relaxed(buf, abs_start, abs_end, block_size) {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    };
    if cur_cum - prev_cum != n as u32 {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }
    Ok(ResolvedChunk {
        count,
        chunk_count,
        outer_entries,
        chunks_base,
        total_chunks_len,
        prev_cum,
        cur_cum,
        chunk_start_rel,
        chunk_end_rel,
        abs_start,
        abs_end,
        n,
        wide,
        dir,
        payload_len,
    })
}

#[inline(always)]
fn resolve_chunk(
    buf: &[u8],
    used_len: u32,
    block_size: u16,
    chunk_idx: u32,
) -> (result: Result<ResolvedChunk>)
    ensures
        match result {
            Ok(rc) => {
                &&& 1 <= block_size <= CHUNK_COUNT_MASK
                &&& used_len as usize <= buf@.len()
                &&& rc.count >= 1
                &&& rc.chunk_count >= 1
                &&& rc.outer_entries == rc.chunk_count - 1
                &&& chunk_idx < rc.chunk_count
                &&& rc.chunks_base as int == 8 + (rc.outer_entries as int) * 8
                &&& rc.chunks_base <= used_len
                &&& rc.total_chunks_len == used_len - rc.chunks_base
                &&& rc.prev_cum < rc.cur_cum
                &&& rc.cur_cum <= rc.count
                &&& rc.prev_cum as int == spec_chunk_prev_cum(buf@, chunk_idx as int)
                &&& rc.cur_cum as int == spec_chunk_cum(buf@, rc.count as int, rc.chunk_count as int, chunk_idx as int)
                &&& rc.chunk_start_rel < rc.chunk_end_rel <= rc.total_chunks_len
                &&& rc.chunk_start_rel as int == spec_chunk_rel_start(buf@, chunk_idx as int)
                &&& rc.chunk_end_rel as int == spec_chunk_rel_end(
                    buf@,
                    rc.total_chunks_len as int,
                    rc.chunk_count as int,
                    chunk_idx as int,
                )
                &&& rc.abs_start == rc.chunks_base + rc.chunk_start_rel
                &&& rc.abs_end == rc.chunks_base + rc.chunk_end_rel
                &&& 1 <= rc.n <= block_size
                &&& rc.n as int == le_u16(buf@, rc.abs_start as int) % 32768
                &&& rc.wide == (le_u16(buf@, rc.abs_start as int) >= 32768)
                &&& rc.cur_cum - rc.prev_cum == rc.n as u32
                &&& rc.dir as int == spec_chunk_dir_bytes(rc.n as int, rc.wide)
                &&& rc.dir + rc.payload_len == rc.abs_end - rc.abs_start
                &&& rc.wide == (rc.payload_len > NARROW_PAYLOAD_LIMIT)
                &&& rc.count as int == le_word(buf@, 0)
                &&& rc.chunk_count as int == le_word(buf@, 4)
            },
            Err(_) => true,
        },
    no_unwind
{
    resolve_chunk_inner(buf, used_len, block_size, chunk_idx, true)
}

/// Infallible post-preflight apply helper for [`reserve_replace_chunk_item`].
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(verus_only), allow(unused_variables))]
fn replace_chunk_apply(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    chunk_idx: u32,
    local_idx: u16,
    chunks_base: u32,
    outer_entries: u32,
    total_chunks_len: u32,
    chunk_end_rel: u32,
    abs_start: u32,
    abs_end: u32,
    n: u16,
    old_wide: bool,
    old_dir: u32,
    new_dir: u32,
    prefix_len: u32,
    old_item_len: u32,
    new_item_len: u32,
    new_chunk_len: u32,
    new_wide: bool,
    Ghost(old_payload_len): Ghost<u32>,
    Ghost(new_payload_len): Ghost<u32>,
    Ghost(new_used_len): Ghost<u32>,
) -> (slot: Span)
    requires
        1 <= block_size <= CHUNK_COUNT_MASK,
        1 <= n <= block_size,
        local_idx < n,
        8 <= used_len <= old(buf).len(),
        le_word(old(buf)@, 0) > 0,
        le_word(old(buf)@, 4) == outer_entries as int + 1,
        chunk_idx <= outer_entries,
        chunks_base as int == 8 + (outer_entries as int) * 8,
        chunks_base <= abs_start < abs_end <= used_len,
        total_chunks_len == used_len - chunks_base,
        abs_start as int == chunks_base as int + spec_chunk_rel_start(old(buf)@, chunk_idx as int),
        abs_end as int == chunks_base as int + spec_chunk_rel_end(
            old(buf)@, total_chunks_len as int, outer_entries as int + 1, chunk_idx as int,
        ),
        chunk_end_rel == abs_end - chunks_base,
        old_wide == (old_payload_len > NARROW_PAYLOAD_LIMIT),
        new_wide == (new_payload_len > NARROW_PAYLOAD_LIMIT),
        old_dir as int == spec_chunk_dir_bytes(n as int, old_wide),
        new_dir as int == spec_chunk_dir_bytes(n as int, new_wide),
        old_dir + old_payload_len == abs_end - abs_start,
        new_dir + new_payload_len == new_chunk_len,
        prefix_len as int + old_item_len as int <= old_payload_len as int,
        new_payload_len as int == old_payload_len as int - old_item_len as int + new_item_len as int,
        new_used_len as int == used_len as int + new_chunk_len as int - (abs_end - abs_start) as int,
        chunks_base <= new_used_len <= old(buf).len(),
        le_u16(old(buf)@, abs_start as int) == (if old_wide { 32768 + n as int } else { n as int }),
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, old_wide, old_payload_len as int),
        prefix_len as int == spec_item_rel_start(old(buf)@, abs_start as int, old_wide, local_idx as int),
        (prefix_len as int + old_item_len as int)
            == spec_item_rel_end(old(buf)@, abs_start as int, old_wide, n as int, old_payload_len as int, local_idx as int),
        forall|k: int| chunk_idx as int <= k < outer_entries as int ==> {
            let cum = #[trigger] spec_outer_cum(old(buf)@, k);
            let end = spec_outer_end(old(buf)@, k);
            cum <= u32::MAX && chunk_end_rel <= end <= total_chunks_len
        },
    ensures
        final(buf).len() == old(buf).len(),
        slot.start <= slot.end <= new_used_len,
        slot.end - slot.start == new_item_len,
        chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
            let old_active = old(buf)@.subrange(0, used_len as int);
            let new_active = final(buf)@.subrange(0, new_used_len as int);
            let g = spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int;
            let s = final(buf)@.subrange(slot.start as int, slot.end as int);
            &&& chunked_list_valid(new_active, block_size)
            &&& 0 <= g < spec_chunked_list_items(old_active).len()
            &&& spec_chunked_list_items(new_active) == spec_chunked_list_items(old_active).update(g, s)
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    hide(inner_ends_monotonic);
    hide(spec_end_eq_replaced);
    let ghost orig = buf@;
    let old_chunk_len = abs_end - abs_start;
    let m1_dst = abs_start + new_dir;
    replace_chunk_body(
        buf,
        used_len,
        abs_start,
        n,
        old_wide,
        local_idx,
        old_dir,
        new_dir,
        prefix_len,
        old_item_len,
        new_item_len,
        Ghost(new_wide),
        Ghost(old_payload_len),
        Ghost(new_payload_len),
        Ghost(new_used_len),
    );
    let ghost after_body = buf@;
    write_contained_u16(buf, abs_start as usize, encode_chunk_hdr(n, new_wide));
    let ghost after_hdr = buf@;

    if chunk_idx < outer_entries {
        proof {
            assert(old_chunk_len <= chunk_end_rel);
            assert forall|j: int| chunk_idx <= j < outer_entries implies
                (old_chunk_len as u64) <= #[trigger] spec_outer_end(buf@, j) <= total_chunks_len
            by {
                assert(spec_outer_cum(orig, j) <= u32::MAX);
                lemma_le_word_eq(buf@, orig, 8 + j * 8 + 4);
                assert(spec_outer_end(buf@, j) == spec_outer_end(orig, j));
            };
        }
        patch_outer_ends_delta(
            buf,
            chunk_idx,
            outer_entries,
            new_chunk_len as u64,
            old_chunk_len as u64,
            Ghost(total_chunks_len),
        );
    }

    let slot_start = m1_dst + prefix_len;
    proof {
        if chunked_list_valid(orig.subrange(0, used_len as int), block_size) {
            lemma_le_word_eq(buf@, orig, 0);
            lemma_le_word_eq(buf@, orig, 4);
            lemma_le_u16_eq(buf@, after_hdr, abs_start as int);
            let ghost len_delta: int = (new_chunk_len as int) - (old_chunk_len as int);
            assert forall|k: int| 0 <= k < chunk_idx implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8); };
            assert forall|k: int| 0 <= k < chunk_idx implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4); };
            assert forall|k: int| chunk_idx <= k < outer_entries implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by { lemma_le_word_eq(after_hdr, orig, 8 + k * 8); };
            assert forall|k: int| chunk_idx <= k < outer_entries implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k) + len_delta
            by {
                lemma_le_word_eq(after_hdr, orig, 8 + k * 8 + 4);
                assert(spec_outer_cum(buf@, k) == spec_outer_cum(after_hdr, k));
            };
            assert(spec_end_eq_replaced(
                orig, buf@, abs_start as int, old_wide, new_wide, n as int, local_idx as int,
                new_item_len as int - old_item_len as int,
            )) by {
                reveal(spec_end_eq_replaced);
                assert forall|j: int| 0 <= j < n - 1 implies
                    #[trigger] spec_inner_end(buf@, abs_start as int, new_wide, j) == (
                        if j < local_idx { spec_inner_end(orig, abs_start as int, old_wide, j) }
                        else { spec_inner_end(orig, abs_start as int, old_wide, j) + (new_item_len as int - old_item_len as int) }
                    )
                by {
                    lemma_spec_inner_end_eq(after_hdr, after_body, abs_start as int, new_wide, j);
                    lemma_spec_inner_end_eq(buf@, after_hdr, abs_start as int, new_wide, j);
                    lemma_end_eq_replaced_at(
                        orig, after_body, abs_start as int, old_wide, new_wide, n as int, local_idx as int,
                        new_item_len as int - old_item_len as int, j,
                    );
                };
            };
            assert(buf@.subrange(chunks_base as int, abs_start as int)
                =~= orig.subrange(chunks_base as int, abs_start as int));
            assert(buf@.subrange(m1_dst as int, slot_start as int)
                =~= orig.subrange(abs_start as int + old_dir as int, abs_start as int + old_dir as int + prefix_len as int));
            assert(buf@.subrange(slot_start as int + new_item_len as int, new_used_len as int)
                =~= orig.subrange(abs_start as int + old_dir as int + prefix_len as int + old_item_len as int, used_len as int));
            lemma_replace_list_preserve(
                orig,
                buf@,
                used_len as int,
                new_used_len as int,
                block_size,
                chunk_idx as int,
                local_idx as int,
                chunks_base as int,
                abs_start as int,
                abs_end as int,
                abs_start as int + new_chunk_len as int,
                n as int,
                old_wide,
                new_wide,
                prefix_len as int,
                (prefix_len + old_item_len) as int,
                new_item_len as int,
            );
        }
    }
    Span { start: slot_start, end: slot_start + new_item_len }
}

/// Reserves a zero-copy `new_item_len`-byte replacement slot at `(chunk_idx, local_idx)`
/// in-place, returning `(new_used_len, item_slot_span)`.
///
/// Uses a zero-shift, zero-write fast path when `new_item_len == old_item_len`.
/// Handles arbitrary growth/shrinkage, canonical narrow/wide promotion/demotion,
/// and outer directory patching.
/// Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
#[verifier::spinoff_prover]
pub fn reserve_replace_chunk_item(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    chunk_idx: u32,
    local_idx: u16,
    new_item_len: u32,
) -> (result: Result<(u32, Span)>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok((new_used, span)) =>
                new_used as usize <= final(buf).len()
                && span.start <= span.end
                && span.end <= new_used
                && span.end - span.start == new_item_len
                && (chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
                    let old_active = old(buf)@.subrange(0, used_len as int);
                    let new_active = final(buf)@.subrange(0, new_used as int);
                    let g = spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int;
                    let slot = final(buf)@.subrange(span.start as int, span.end as int);
                    &&& chunked_list_valid(new_active, block_size)
                    &&& 0 <= g < spec_chunked_list_items(old_active).len()
                    &&& spec_chunked_list_items(new_active)
                        == spec_chunked_list_items(old_active).update(g, slot)
                }),
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    hide(inner_ends_monotonic);
    hide(spec_end_eq_replaced);
    let rc = match resolve_chunk(buf, used_len, block_size, chunk_idx) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let n = rc.n;
    let old_wide = rc.wide;
    let old_dir = rc.dir;
    let old_payload_len = rc.payload_len;
    let abs_start = rc.abs_start;
    let abs_end = rc.abs_end;
    let outer_entries = rc.outer_entries;
    let total_chunks_len = rc.total_chunks_len;
    let chunk_end_rel = rc.chunk_end_rel;

    if local_idx >= n {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let item_start_rel = if local_idx == 0 {
        0u32
    } else {
        read_inner_end_contained(buf, abs_start as usize, old_wide, local_idx - 1)
    };
    let item_end_rel = if local_idx + 1 == n {
        old_payload_len
    } else {
        read_inner_end_contained(buf, abs_start as usize, old_wide, local_idx)
    };
    if item_start_rel > item_end_rel || item_end_rel > old_payload_len {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }

    let old_item_len = item_end_rel - item_start_rel;
    let prefix_len = item_start_rel;

    // Fast path: equal-length slot in place (zero shifts, zero writes!).
    if old_item_len == new_item_len {
        let slot_start = abs_start + old_dir + prefix_len;
        proof {
            let orig = buf@;
            if chunked_list_valid(orig.subrange(0, used_len as int), block_size) {
                assert(0 <= le_u16(orig, abs_start as int) < 65536) by { reveal(le_u16); };
                assert(spec_end_eq_replaced(
                    orig, orig, abs_start as int, old_wide, old_wide, n as int, local_idx as int, 0,
                )) by {
                    reveal(spec_end_eq_replaced);
                };
                lemma_replace_list_preserve(
                    orig,
                    orig,
                    used_len as int,
                    used_len as int,
                    block_size,
                    chunk_idx as int,
                    local_idx as int,
                    rc.chunks_base as int,
                    abs_start as int,
                    abs_end as int,
                    abs_end as int,
                    n as int,
                    old_wide,
                    old_wide,
                    item_start_rel as int,
                    item_end_rel as int,
                    new_item_len as int,
                );
            }
        }
        return Ok((used_len, Span { start: slot_start, end: slot_start + new_item_len }));
    }

    let old_chunk_len = abs_end - abs_start;

    // Validate all inner ends in chunk `chunk_idx` and all outer suffix ends BEFORE mutating!
    match check_inner_ends_monotonic(buf, abs_start, n, old_wide, old_payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if chunk_idx < outer_entries {
        match check_outer_suffix(buf, chunk_idx, outer_entries, chunk_end_rel, total_chunks_len, 0, u32::MAX) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
    }

    let base_payload = old_payload_len - old_item_len;
    let new_payload_len = match base_payload.checked_add(new_item_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let new_wide = new_payload_len > NARROW_PAYLOAD_LIMIT;
    let new_dir = chunk_dir_bytes(n, new_wide);
    let new_chunk_len = match new_dir.checked_add(new_payload_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let new_used_u64 = (used_len as u64) + (new_chunk_len as u64) - (old_chunk_len as u64);
    if new_used_u64 > u32::MAX as u64 {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let new_used_len = new_used_u64 as u32;
    if (new_used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }

    // All preconditions verified — infallible mutation begins here!
    proof {
        assert(0 <= le_u16(buf@, abs_start as int) < 65536) by { reveal(le_u16); };
    }
    let slot = replace_chunk_apply(
        buf,
        used_len,
        block_size,
        chunk_idx,
        local_idx,
        rc.chunks_base,
        outer_entries,
        total_chunks_len,
        chunk_end_rel,
        abs_start,
        abs_end,
        n,
        old_wide,
        old_dir,
        new_dir,
        prefix_len,
        old_item_len,
        new_item_len,
        new_chunk_len,
        new_wide,
        Ghost(old_payload_len),
        Ghost(new_payload_len),
        Ghost(new_used_len),
    );
    Ok((new_used_len, slot))
}

/// Case 4a helper for [`reserve_insert_item_at`]: inserts a new 1-item chunk at `insert_pos`
/// when `block_size == 1` (`n == 1`) and not appending at the very tail.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(verus_only), allow(unused_variables))]
fn insert_solo_chunk_apply(
    buf: &mut [u8],
    used_len: u32,
    count: u32,
    chunk_count: u32,
    outer_entries: u32,
    chunks_base: u32,
    total_chunks_len: u32,
    insert_pos: u32,
    insert_prev_cum: u32,
    insert_rel_start: u32,
    item_len: u32,
    new_chunk_len: u32,
    total_grow: u32,
    new_used_len: u32,
    Ghost(block_size): Ghost<u16>,
) -> (slot: Span)
    requires
        1 <= block_size <= CHUNK_COUNT_MASK,
        count >= 1,
        count < u32::MAX,
        chunk_count >= 1,
        chunk_count < u32::MAX,
        outer_entries == chunk_count - 1,
        chunks_base as int == 8 + (outer_entries as int) * 8,
        chunks_base <= used_len <= old(buf).len(),
        total_chunks_len == used_len - chunks_base,
        insert_pos <= outer_entries,
        insert_prev_cum <= count,
        insert_rel_start <= total_chunks_len,
        new_chunk_len as int == 2 + item_len as int,
        total_grow as int == 8 + new_chunk_len as int,
        new_used_len as int == used_len as int + total_grow as int,
        new_used_len <= old(buf).len(),
        le_word(old(buf)@, 0) == count,
        le_word(old(buf)@, 4) == chunk_count,
        insert_prev_cum as int == spec_chunk_prev_cum(old(buf)@, insert_pos as int),
        insert_rel_start as int == spec_chunk_rel_start(old(buf)@, insert_pos as int),
        forall|j: int| insert_pos as int <= j < outer_entries as int ==> {
            let cum = #[trigger] spec_outer_cum(old(buf)@, j);
            let end = spec_outer_end(old(buf)@, j);
            cum <= count && insert_rel_start <= end <= total_chunks_len
        },
    ensures
        final(buf).len() == old(buf).len(),
        slot.start <= slot.end <= new_used_len,
        slot.end - slot.start == item_len,
        chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
            let old_active = old(buf)@.subrange(0, used_len as int);
            let new_active = final(buf)@.subrange(0, new_used_len as int);
            let g = spec_chunk_prev_cum(old_active, insert_pos as int);
            let s = final(buf)@.subrange(slot.start as int, slot.end as int);
            &&& chunked_list_valid(new_active, block_size)
            &&& 0 <= g <= spec_chunked_list_items(old_active).len()
            &&& spec_chunked_list_items(new_active)
                == spec_chunked_list_items(old_active).take(g) + seq![s] + spec_chunked_list_items(old_active).skip(g)
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    let ghost orig = buf@;
    let abs_insert = chunks_base + insert_rel_start;
    if abs_insert < used_len {
        let _ = move_bytes(
            buf,
            Span { start: abs_insert, end: used_len },
            abs_insert + total_grow,
        );
    }
    let outer_ins_off = 8 + insert_pos * 8;
    if outer_ins_off < abs_insert {
        let _ = move_bytes(
            buf,
            Span { start: outer_ins_off, end: abs_insert },
            outer_ins_off + 8,
        );
    }
    let ghost after_moves = buf@;
    proof {
        if insert_pos < outer_entries {
            assert(block_eq(
                after_moves,
                8 + (insert_pos as int) * 8 + 8,
                orig,
                8 + (insert_pos as int) * 8,
                (abs_insert - outer_ins_off) as int,
            )) by {
                reveal(block_eq);
            };
            lemma_block_eq_shifted_outer(
                after_moves, orig, insert_pos, chunk_count, (abs_insert - outer_ins_off) as u32,
            );
        }
    }
    write_directory_word(buf, outer_ins_off as usize, insert_prev_cum + 1);
    let ghost after_ins_cum = buf@;
    write_directory_word(buf, (outer_ins_off + 4) as usize, insert_rel_start + new_chunk_len);
    let ghost after_ins_end = buf@;
    let new_chunk_start = abs_insert + 8;
    write_contained_u16(
        buf,
        new_chunk_start as usize,
        encode_chunk_hdr(1, item_len > NARROW_PAYLOAD_LIMIT),
    );
    let ghost after_hdr = buf@;
    if insert_pos < outer_entries {
        proof {
            assert forall|j: int| (insert_pos as int + 1) <= j < chunk_count as int implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum == spec_outer_cum(orig, j - 1) && end == spec_outer_end(orig, j - 1)
                    && cum <= count && end <= total_chunks_len
            } by {
                assert(8 + j * 8 + 8 <= new_chunk_start);
                lemma_le_word_eq(buf@, after_moves, 8 + j * 8);
                lemma_le_word_eq(buf@, after_moves, 8 + j * 8 + 4);
                assert(spec_outer_cum(after_moves, j) == spec_outer_cum(orig, j - 1));
                assert(spec_outer_end(after_moves, j) == spec_outer_end(orig, j - 1));
                assert(spec_outer_cum(orig, j - 1) <= count);
            };
        }
        patch_outer_cum_and_end_add(
            buf,
            insert_pos + 1,
            chunk_count,
            1,
            new_chunk_len,
            Ghost(count),
            Ghost(total_chunks_len),
        );
    }
    let ghost after_outer = buf@;
    write_directory_word(buf, 0, count + 1);
    let ghost after_cnt = buf@;
    write_directory_word(buf, 4, chunk_count + 1);
    let slot_start = new_chunk_start + 2;
    proof {
        if chunked_list_valid(orig.subrange(0, used_len as int), block_size) {
            lemma_le_word_eq(buf@, after_cnt, 0);
            lemma_le_word_eq(buf@, after_ins_cum, outer_ins_off as int);
            lemma_le_word_eq(buf@, after_ins_end, outer_ins_off as int + 4);
            lemma_le_u16_eq(buf@, after_hdr, new_chunk_start as int);
            assert forall|k: int| 0 <= k < insert_pos implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8); };
            assert forall|k: int| 0 <= k < insert_pos implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4); };
            assert forall|k: int| (insert_pos as int + 1) <= k < chunk_count as int implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k - 1) + 1
            by {
                assert(spec_outer_cum(after_outer, k) == spec_outer_cum(after_hdr, k) + 1);
                lemma_le_word_eq(buf@, after_outer, 8 + k * 8);
            };
            assert forall|k: int| (insert_pos as int + 1) <= k < chunk_count as int implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k - 1) + new_chunk_len
            by {
                assert(spec_outer_cum(after_hdr, k) == spec_outer_cum(orig, k - 1));
                assert(spec_outer_end(after_outer, k) == spec_outer_end(after_hdr, k) + new_chunk_len);
                lemma_le_word_eq(buf@, after_outer, 8 + k * 8 + 4);
            };
            assert(buf@.subrange(chunks_base as int + 8, abs_insert as int + 8)
                =~= orig.subrange(chunks_base as int, abs_insert as int));
            assert(buf@.subrange(abs_insert as int + total_grow as int, new_used_len as int)
                =~= orig.subrange(abs_insert as int, used_len as int));
            let old_active = orig.subrange(0, used_len as int);
            assert(insert_rel_start < total_chunks_len) by {
                reveal(chunked_list_valid);
                word_subrange(orig, 0, used_len as int, 0);
                word_subrange(orig, 0, used_len as int, 4);
                if insert_pos > 0 {
                    word_subrange(orig, 0, used_len as int, 8 + (insert_pos as int - 1) * 8 + 4);
                }
                assert(chunk_entry_valid(
                    old_active, count as int, chunk_count as int, chunks_base as int, total_chunks_len as int,
                    block_size, insert_pos as int,
                ));
            };
            lemma_insert_solo_list_preserve(
                orig, buf@, used_len as int, new_used_len as int, block_size,
                insert_pos as int, chunks_base as int, abs_insert as int, item_len as int,
            );
        }
    }
    Span { start: slot_start, end: slot_start + item_len }
}

#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
fn reserve_insert_solo_chunk(
    buf: &mut [u8],
    used_len: u32,
    count: u32,
    chunk_count: u32,
    outer_entries: u32,
    chunks_base: u32,
    total_chunks_len: u32,
    insert_pos: u32,
    insert_prev_cum: u32,
    insert_rel_start: u32,
    item_len: u32,
    Ghost(block_size): Ghost<u16>,
) -> (result: Result<(u32, Span)>)
    requires
        1 <= block_size <= CHUNK_COUNT_MASK,
        count >= 1,
        count < u32::MAX,
        chunk_count >= 1,
        chunk_count < u32::MAX,
        outer_entries == chunk_count - 1,
        chunks_base as int == 8 + (outer_entries as int) * 8,
        chunks_base <= used_len <= old(buf).len(),
        total_chunks_len == used_len - chunks_base,
        insert_pos <= outer_entries,
        insert_prev_cum <= count,
        insert_rel_start <= total_chunks_len,
        le_word(old(buf)@, 0) == count,
        le_word(old(buf)@, 4) == chunk_count,
        insert_prev_cum as int == spec_chunk_prev_cum(old(buf)@, insert_pos as int),
        insert_rel_start as int == spec_chunk_rel_start(old(buf)@, insert_pos as int),
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok((new_used, span)) =>
                new_used as usize <= final(buf).len()
                && span.start <= span.end
                && span.end <= new_used
                && span.end - span.start == item_len
                && (chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
                    let old_active = old(buf)@.subrange(0, used_len as int);
                    let new_active = final(buf)@.subrange(0, new_used as int);
                    let g = spec_chunk_prev_cum(old_active, insert_pos as int);
                    let s = final(buf)@.subrange(span.start as int, span.end as int);
                    &&& chunked_list_valid(new_active, block_size)
                    &&& 0 <= g <= spec_chunked_list_items(old_active).len()
                    &&& spec_chunked_list_items(new_active)
                        == spec_chunked_list_items(old_active).take(g) + seq![s] + spec_chunked_list_items(old_active).skip(g)
                }),
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    if insert_pos < outer_entries {
        match check_outer_suffix(buf, insert_pos, outer_entries, insert_rel_start, total_chunks_len, 0, count) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
    }
    let new_chunk_len = match 2u32.checked_add(item_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let total_grow = match 8u32.checked_add(new_chunk_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let new_used_len = match used_len.checked_add(total_grow) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (new_used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }
    let slot = insert_solo_chunk_apply(
        buf, used_len, count, chunk_count, outer_entries, chunks_base, total_chunks_len,
        insert_pos, insert_prev_cum, insert_rel_start, item_len, new_chunk_len, total_grow, new_used_len,
        Ghost(block_size),
    );
    Ok((new_used_len, slot))
}

/// Case 4b helper for [`reserve_insert_item_at`]: preflights total capacity for BOTH split and
/// insert, splits full chunk `chunk_idx`, then inserts into the appropriate half.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(verus_only), allow(unused_variables))]
fn reserve_insert_split_chunk(
    buf: &mut [u8],
    used_len: u32,
    rc: ResolvedChunk,
    chunk_idx: u32,
    local_idx: u16,
    item_len: u32,
) -> (result: Result<(u32, Span)>)
    requires
        rc.count < u32::MAX,
        rc.chunk_count >= 1,
        rc.chunk_count < u32::MAX,
        rc.outer_entries == rc.chunk_count - 1,
        chunk_idx < rc.chunk_count,
        rc.chunks_base as int == 8 + (rc.outer_entries as int) * 8,
        rc.chunks_base <= used_len <= old(buf).len(),
        rc.total_chunks_len == used_len - rc.chunks_base,
        rc.prev_cum < rc.cur_cum,
        rc.cur_cum <= rc.count,
        rc.chunk_start_rel < rc.chunk_end_rel <= rc.total_chunks_len,
        rc.abs_start == rc.chunks_base + rc.chunk_start_rel,
        rc.abs_end == rc.chunks_base + rc.chunk_end_rel,
        2 <= rc.n <= CHUNK_COUNT_MASK,
        local_idx <= rc.n,
        rc.cur_cum - rc.prev_cum == rc.n as u32,
        rc.dir as int == spec_chunk_dir_bytes(rc.n as int, rc.wide),
        rc.dir + rc.payload_len == rc.abs_end - rc.abs_start,
        rc.wide == (rc.payload_len > NARROW_PAYLOAD_LIMIT),
        rc.count >= 1,
        le_word(old(buf)@, 0) == rc.count,
        le_word(old(buf)@, 4) == rc.chunk_count,
        rc.prev_cum as int == spec_chunk_prev_cum(old(buf)@, chunk_idx as int),
        rc.chunk_start_rel as int == spec_chunk_rel_start(old(buf)@, chunk_idx as int),
        rc.chunk_end_rel as int == spec_chunk_rel_end(old(buf)@, rc.total_chunks_len as int, rc.chunk_count as int, chunk_idx as int),
        le_u16(old(buf)@, rc.abs_start as int) == (if rc.wide { 32768 + rc.n as int } else { rc.n as int }),
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok((new_used, span)) =>
                new_used as usize <= final(buf).len()
                && span.start <= span.end
                && span.end <= new_used
                && span.end - span.start == item_len
                && (chunked_list_valid(old(buf)@.subrange(0, used_len as int), rc.n) ==> {
                    let old_active = old(buf)@.subrange(0, used_len as int);
                    let new_active = final(buf)@.subrange(0, new_used as int);
                    let g = spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int;
                    let s = final(buf)@.subrange(span.start as int, span.end as int);
                    &&& chunked_list_valid(new_active, rc.n)
                    &&& 0 <= g <= spec_chunked_list_items(old_active).len()
                    &&& spec_chunked_list_items(new_active)
                        == spec_chunked_list_items(old_active).take(g) + seq![s] + spec_chunked_list_items(old_active).skip(g)
                }),
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    let ghost orig = buf@;
    let count = rc.count;
    let chunk_count = rc.chunk_count;
    let outer_entries = rc.outer_entries;
    let ghost chunks_base: u32 = rc.chunks_base;
    let total_chunks_len = rc.total_chunks_len;
    let prev_cum = rc.prev_cum;
    let chunk_start_rel = rc.chunk_start_rel;
    let chunk_end_rel = rc.chunk_end_rel;
    let abs_start = rc.abs_start;
    let n = rc.n;
    let old_wide = rc.wide;
    let old_dir = rc.dir;
    let old_payload_len = rc.payload_len;

    match check_inner_ends_monotonic(buf, abs_start, n, old_wide, old_payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if chunk_idx < outer_entries {
        match check_outer_suffix(buf, chunk_idx, outer_entries, chunk_end_rel, total_chunks_len, 0, count) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
    }

    let left_n: u16 = n / 2;
    let right_n: u16 = n - left_n;
    let split_payload_off = read_inner_end_contained(buf, abs_start as usize, old_wide, left_n - 1);
    let left_payload_len = split_payload_off;
    let right_payload_len = old_payload_len - split_payload_off;
    let left_wide = left_payload_len > NARROW_PAYLOAD_LIMIT;
    let right_wide = right_payload_len > NARROW_PAYLOAD_LIMIT;
    let left_dir_bytes = chunk_dir_bytes(left_n, left_wide);
    let right_dir_bytes = chunk_dir_bytes(right_n, right_wide);
    let old_chunk_len = old_dir + old_payload_len;
    let new_left_chunk_len = left_dir_bytes + left_payload_len;
    let new_right_chunk_len = right_dir_bytes + right_payload_len;
    let split_combined_u64 = (new_left_chunk_len as u64) + (new_right_chunk_len as u64);
    let after_split_u64 = (used_len as u64) + 8u64 + split_combined_u64 - (old_chunk_len as u64);
    if after_split_u64 > u32::MAX as u64 {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let after_split_used = after_split_u64 as u32;

    let insert_in_left = local_idx <= left_n;
    let (t_n, t_dir, t_payload) = if insert_in_left {
        (left_n, left_dir_bytes, left_payload_len)
    } else {
        (right_n, right_dir_bytes, right_payload_len)
    };
    let ins_payload = match t_payload.checked_add(item_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let ins_wide = ins_payload > NARROW_PAYLOAD_LIMIT;
    let ins_dir = chunk_dir_bytes(t_n + 1, ins_wide);
    let ins_dir_grow = ins_dir - t_dir;
    let final_used_len = match after_split_used.checked_add(ins_dir_grow) {
        Some(v) => match v.checked_add(item_len) {
            Some(v2) => v2,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        },
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (final_used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }

    let slot = reserve_insert_split_chunk_apply(
        buf,
        used_len,
        rc,
        chunk_idx,
        local_idx,
        item_len,
        split_payload_off,
        after_split_used,
        final_used_len,
    );
    Ok((final_used_len, slot))
}

#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(verus_only), allow(unused_variables))]
fn reserve_insert_split_chunk_apply(
    buf: &mut [u8],
    used_len: u32,
    rc: ResolvedChunk,
    chunk_idx: u32,
    local_idx: u16,
    item_len: u32,
    split_payload_off: u32,
    after_split_used: u32,
    final_used_len: u32,
) -> (slot: Span)
    requires
        rc.count >= 1,
        rc.count < u32::MAX,
        rc.chunk_count >= 1,
        rc.chunk_count < u32::MAX,
        rc.outer_entries == rc.chunk_count - 1,
        chunk_idx < rc.chunk_count,
        rc.chunks_base as int == 8 + (rc.outer_entries as int) * 8,
        rc.chunks_base <= used_len <= old(buf).len(),
        rc.total_chunks_len == used_len - rc.chunks_base,
        rc.prev_cum < rc.cur_cum,
        rc.cur_cum <= rc.count,
        rc.chunk_start_rel < rc.chunk_end_rel <= rc.total_chunks_len,
        rc.abs_start == rc.chunks_base + rc.chunk_start_rel,
        rc.abs_end == rc.chunks_base + rc.chunk_end_rel,
        2 <= rc.n <= CHUNK_COUNT_MASK,
        local_idx <= rc.n,
        rc.cur_cum - rc.prev_cum == rc.n as u32,
        rc.dir as int == spec_chunk_dir_bytes(rc.n as int, rc.wide),
        rc.dir + rc.payload_len == rc.abs_end - rc.abs_start,
        rc.wide == (rc.payload_len > NARROW_PAYLOAD_LIMIT),
        le_word(old(buf)@, 0) == rc.count,
        le_word(old(buf)@, 4) == rc.chunk_count,
        rc.prev_cum as int == spec_chunk_prev_cum(old(buf)@, chunk_idx as int),
        rc.chunk_start_rel as int == spec_chunk_rel_start(old(buf)@, chunk_idx as int),
        rc.chunk_end_rel as int == spec_chunk_rel_end(old(buf)@, rc.total_chunks_len as int, rc.chunk_count as int, chunk_idx as int),
        le_u16(old(buf)@, rc.abs_start as int) == (if rc.wide { 32768 + rc.n as int } else { rc.n as int }),
        split_payload_off <= rc.payload_len,
        split_payload_off as int == spec_inner_end(old(buf)@, rc.abs_start as int, rc.wide, (rc.n / 2) as int - 1),
        inner_ends_monotonic(old(buf)@, rc.abs_start as int, rc.n as int, rc.wide, rc.payload_len as int),
        forall|k: int| chunk_idx as int <= k < rc.outer_entries as int ==> {
            let cum = #[trigger] spec_outer_cum(old(buf)@, k);
            let end = spec_outer_end(old(buf)@, k);
            cum <= rc.count && rc.chunk_end_rel <= end <= rc.total_chunks_len
        },
        ({
            let left_n = (rc.n / 2) as int;
            let right_n = rc.n as int - left_n;
            let left_payload = split_payload_off as int;
            let right_payload = rc.payload_len as int - left_payload;
            let left_wide = left_payload > NARROW_PAYLOAD_LIMIT as int;
            let right_wide = right_payload > NARROW_PAYLOAD_LIMIT as int;
            let left_dir = spec_chunk_dir_bytes(left_n, left_wide);
            let right_dir = spec_chunk_dir_bytes(right_n, right_wide);
            let old_chunk_len = rc.dir as int + rc.payload_len as int;
            let new_combined = left_dir + left_payload + right_dir + right_payload;
            let in_left = local_idx as int <= left_n;
            let t_n = if in_left { left_n } else { right_n };
            let t_dir = if in_left { left_dir } else { right_dir };
            let t_payload = if in_left { left_payload } else { right_payload };
            let ins_payload = t_payload + item_len as int;
            let ins_wide = ins_payload > NARROW_PAYLOAD_LIMIT as int;
            let ins_dir = spec_chunk_dir_bytes(t_n + 1, ins_wide);
            &&& after_split_used as int == used_len as int + 8 + new_combined - old_chunk_len
            &&& ins_payload <= u32::MAX
            &&& final_used_len as int == after_split_used as int + (ins_dir - t_dir) + item_len as int
            &&& final_used_len <= old(buf).len()
        }),
    ensures
        final(buf).len() == old(buf).len(),
        slot.start <= slot.end <= final_used_len,
        slot.end - slot.start == item_len,
        chunked_list_valid(old(buf)@.subrange(0, used_len as int), rc.n) ==> {
            let old_active = old(buf)@.subrange(0, used_len as int);
            let new_active = final(buf)@.subrange(0, final_used_len as int);
            let g = spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int;
            let s = final(buf)@.subrange(slot.start as int, slot.end as int);
            &&& chunked_list_valid(new_active, rc.n)
            &&& 0 <= g <= spec_chunked_list_items(old_active).len()
            &&& spec_chunked_list_items(new_active)
                == spec_chunked_list_items(old_active).take(g) + seq![s] + spec_chunked_list_items(old_active).skip(g)
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    let ghost orig = buf@;
    let count = rc.count;
    let chunk_count = rc.chunk_count;
    let ghost chunks_base: u32 = rc.chunks_base;
    let prev_cum = rc.prev_cum;
    let chunk_start_rel = rc.chunk_start_rel;
    let abs_start = rc.abs_start;
    let n = rc.n;
    let old_wide = rc.wide;
    let old_dir = rc.dir;
    let old_payload_len = rc.payload_len;
    let left_n: u16 = n / 2;
    let right_n: u16 = n - left_n;
    let left_payload_len = split_payload_off;
    let right_payload_len = old_payload_len - split_payload_off;
    let left_wide = left_payload_len > NARROW_PAYLOAD_LIMIT;
    let right_wide = right_payload_len > NARROW_PAYLOAD_LIMIT;
    let left_dir_bytes = chunk_dir_bytes(left_n, left_wide);
    let right_dir_bytes = chunk_dir_bytes(right_n, right_wide);
    let new_left_chunk_len = left_dir_bytes + left_payload_len;
    let insert_in_left = local_idx <= left_n;

    proof {
        assert(chunk_start_rel + old_dir + old_payload_len == rc.chunk_end_rel);
        assert(prev_cum + left_n <= count);
        assert(after_split_used <= final_used_len <= buf.len());
    }
    split_chunk_apply(
        buf,
        used_len,
        chunk_idx,
        chunk_count,
        prev_cum,
        chunk_start_rel,
        abs_start,
        n,
        old_wide,
        old_dir,
        old_payload_len,
        split_payload_off,
        Ghost(chunks_base),
        Ghost(after_split_used),
        Ghost(count),
    );

    let ghost after_split = buf@;
    let new_chunk_count = chunk_count + 1;
    let ghost new_chunks_base: u32 = (chunks_base + 8) as u32;
    let new_left_start = abs_start + 8;
    let new_right_start = new_left_start + new_left_chunk_len;
    let slot = if insert_in_left {
        insert_into_chunk_apply(
            buf,
            after_split_used,
            count,
            new_chunk_count,
            chunk_idx,
            local_idx,
            new_left_start,
            left_n,
            left_wide,
            left_dir_bytes,
            left_payload_len,
            item_len,
            Ghost(new_chunks_base),
            Ghost(final_used_len),
            Ghost(n),
        )
    } else {
        insert_into_chunk_apply(
            buf,
            after_split_used,
            count,
            new_chunk_count,
            chunk_idx + 1,
            local_idx - left_n,
            new_right_start,
            right_n,
            right_wide,
            right_dir_bytes,
            right_payload_len,
            item_len,
            Ghost(new_chunks_base),
            Ghost(final_used_len),
            Ghost(n),
        )
    };
    proof {
        if chunked_list_valid(orig.subrange(0, used_len as int), n) {
            if chunk_idx > 0 {
                word_subrange(orig, 0, used_len as int, 8 + (chunk_idx as int - 1) * 8);
                word_subrange(after_split, 0, after_split_used as int, 8 + (chunk_idx as int - 1) * 8);
                assert(spec_outer_cum(after_split, chunk_idx as int - 1) == spec_outer_cum(orig, chunk_idx as int - 1));
            }
            if !insert_in_left {
                word_subrange(after_split, 0, after_split_used as int, 8 + (chunk_idx as int) * 8);
            }
        }
    }
    slot
}

/// Reserves a zero-copy `item_len`-byte insertion slot at `(chunk_idx, local_idx)` in-place,
/// returning `(new_used_len, item_slot_span)`.
///
/// - Case 1 (`count == 0`, `chunk_idx == 0 && local_idx == 0`): allocates the initial 1-item chunk.
/// - Case 2 (`n_items < block_size`, `local_idx <= n_items`): inserts inside `chunk_idx`
///   (handling narrow->narrow, narrow->wide promotion, and wide->wide).
/// - Case 3 (`n_items == block_size`, tail `chunk_idx == chunk_count - 1 && local_idx == n_items`):
///   appends a new 1-item tail chunk.
/// - Case 4 (`n_items == block_size`, interior): preflights total capacity for BOTH split and
///   insert before writing a single byte, splits `chunk_idx`, and inserts into the appropriate half.
///
/// Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
#[verifier::spinoff_prover]
pub fn reserve_insert_item_at(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    chunk_idx: u32,
    local_idx: u16,
    item_len: u32,
) -> (result: Result<(u32, Span)>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok((new_used, span)) =>
                new_used as usize <= final(buf).len()
                && span.start <= span.end
                && span.end <= new_used
                && span.end - span.start == item_len
                && (chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
                    let old_active = old(buf)@.subrange(0, used_len as int);
                    let new_active = final(buf)@.subrange(0, new_used as int);
                    let g = if le_word(old_active, 0) == 0 {
                        0int
                    } else {
                        spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int
                    };
                    let s = final(buf)@.subrange(span.start as int, span.end as int);
                    &&& chunked_list_valid(new_active, block_size)
                    &&& 0 <= g <= spec_chunked_list_items(old_active).len()
                    &&& spec_chunked_list_items(new_active)
                        == spec_chunked_list_items(old_active).take(g) + seq![s] + spec_chunked_list_items(old_active).skip(g)
                }),
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    if block_size == 0 || block_size > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let ghost orig = buf@;
    let (hdr_count, _hdr_chunk_count) = {
        let (active, _) = buf.split_at(used_len as usize);
        match read_outer_header(active) {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    };
    if hdr_count == u32::MAX {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 0));
    }

    // Case 1: Empty list (`count == 0`).
    if hdr_count == 0 {
        if chunk_idx != 0 || local_idx != 0 {
            return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
        }
        let r = reserve_push_item(buf, used_len, block_size, item_len);
        proof {
            let old_active = orig.subrange(0, used_len as int);
            if r.is_ok() && chunked_list_valid(old_active, block_size) {
                reveal(spec_chunked_list_items);
                let old_items = spec_chunked_list_items(old_active);
                let (_, span) = r.unwrap();
                let s = buf@.subrange(span.start as int, span.end as int);
                assert(old_items == Seq::<Seq<u8>>::empty());
                assert(old_items.push(s) =~= old_items.take(0) + seq![s] + old_items.skip(0));
            }
        }
        return r;
    }

    let rc = match resolve_chunk(buf, used_len, block_size, chunk_idx) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if rc.count == u32::MAX {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 0));
    }
    if local_idx > rc.n {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }

    // Case 2: Non-full chunk (`n < block_size`) -> insert directly into `chunk_idx`.
    if rc.n < block_size {
        match check_inner_ends_monotonic(buf, rc.abs_start, rc.n, rc.wide, rc.payload_len) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
        if chunk_idx < rc.outer_entries {
            match check_outer_suffix(buf, chunk_idx, rc.outer_entries, rc.chunk_end_rel, rc.total_chunks_len, 0, rc.count) {
                Ok(()) => {},
                Err(e) => return Err(e),
            }
        }
        let new_n = rc.n + 1;
        let new_payload_len = match rc.payload_len.checked_add(item_len) {
            Some(v) => v,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        };
        let new_wide = new_payload_len > NARROW_PAYLOAD_LIMIT;
        let new_dir = chunk_dir_bytes(new_n, new_wide);
        let dir_grow = new_dir - rc.dir;
        let new_used_len = match used_len.checked_add(dir_grow) {
            Some(v) => match v.checked_add(item_len) {
                Some(v2) => v2,
                None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
            },
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        };
        if (new_used_len as usize) > buf.len() {
            return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
        }
        proof {
            assert(0 <= le_u16(orig, rc.abs_start as int) < 65536) by { reveal(le_u16); };
        }
        let slot = insert_into_chunk_apply(
            buf,
            used_len,
            rc.count,
            rc.chunk_count,
            chunk_idx,
            local_idx,
            rc.abs_start,
            rc.n,
            rc.wide,
            rc.dir,
            rc.payload_len,
            item_len,
            Ghost(rc.chunks_base),
            Ghost(new_used_len),
            Ghost(block_size),
        );
        return Ok((new_used_len, slot));
    }

    // Case 3: Full tail chunk (`n == block_size`) at end (`chunk_idx == outer_entries && local_idx == n`).
    if chunk_idx == rc.outer_entries && local_idx == rc.n {
        let r = reserve_push_item(buf, used_len, block_size, item_len);
        proof {
            let old_active = orig.subrange(0, used_len as int);
            if r.is_ok() && chunked_list_valid(old_active, block_size) {
                word_subrange(orig, 0, used_len as int, 0);
                if chunk_idx > 0 {
                    word_subrange(orig, 0, used_len as int, 8 + (chunk_idx as int - 1) * 8);
                }
                lemma_chunked_list_items_len(old_active, block_size);
                let old_items = spec_chunked_list_items(old_active);
                let (_, span) = r.unwrap();
                let s = buf@.subrange(span.start as int, span.end as int);
                let g = spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int;
                assert(g == old_items.len());
                assert(old_items.push(s) =~= old_items.take(g) + seq![s] + old_items.skip(g));
            }
        }
        return r;
    }

    if rc.chunk_count == u32::MAX {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 4));
    }

    // Case 4a: `block_size == 1` interior insert.
    if rc.n < 2 {
        let insert_pos = if local_idx == 0 { chunk_idx } else { chunk_idx + 1 };
        let (insert_prev_cum, insert_rel_start) = if local_idx == 0 {
            (rc.prev_cum, rc.chunk_start_rel)
        } else {
            (rc.cur_cum, rc.chunk_end_rel)
        };
        let r = reserve_insert_solo_chunk(
            buf,
            used_len,
            rc.count,
            rc.chunk_count,
            rc.outer_entries,
            rc.chunks_base,
            rc.total_chunks_len,
            insert_pos,
            insert_prev_cum,
            insert_rel_start,
            item_len,
            Ghost(block_size),
        );
        proof {
            let old_active = orig.subrange(0, used_len as int);
            if r.is_ok() && chunked_list_valid(old_active, block_size) {
                word_subrange(orig, 0, used_len as int, 0);
                if chunk_idx > 0 {
                    word_subrange(orig, 0, used_len as int, 8 + (chunk_idx as int - 1) * 8);
                }
                if local_idx > 0 {
                    word_subrange(orig, 0, used_len as int, 8 + (chunk_idx as int) * 8);
                    assert(spec_chunk_prev_cum(old_active, insert_pos as int)
                        == spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int);
                }
            }
        }
        return r;
    }

    // Case 4b: Full interior chunk (`n == block_size >= 2`).
    proof {
        assert(0 <= le_u16(orig, rc.abs_start as int) < 65536) by { reveal(le_u16); };
    }
    reserve_insert_split_chunk(buf, used_len, rc, chunk_idx, local_idx, item_len)
}

proof fn lemma_inner_end_ge_item_end(
    bytes: Seq<u8>,
    chunk_start: int,
    n: int,
    wide: bool,
    payload_len: int,
    local: int,
    i: int,
    item_end_rel: int,
)
    requires
        0 <= local <= i < n - 1,
        item_end_rel == spec_inner_end(bytes, chunk_start, wide, local),
        forall|j: int| 0 <= j < n - 1 ==> {
            let cur = #[trigger] spec_inner_end(bytes, chunk_start, wide, j);
            &&& 0 <= cur <= payload_len
            &&& (j == 0 || spec_inner_end(bytes, chunk_start, wide, j - 1) <= cur)
        },
    ensures
        spec_inner_end(bytes, chunk_start, wide, i) >= item_end_rel,
{
    lemma_inner_ends_monotone_pair(bytes, chunk_start, n, wide, payload_len, local, i);
}

proof fn lemma_inner_end_le_item_start(
    bytes: Seq<u8>,
    chunk_start: int,
    n: int,
    wide: bool,
    payload_len: int,
    local: int,
    i: int,
    prefix_len: int,
)
    requires
        0 <= i < local < n,
        prefix_len == spec_inner_end(bytes, chunk_start, wide, local - 1),
        forall|j: int| 0 <= j < n - 1 ==> {
            let cur = #[trigger] spec_inner_end(bytes, chunk_start, wide, j);
            &&& 0 <= cur <= payload_len
            &&& (j == 0 || spec_inner_end(bytes, chunk_start, wide, j - 1) <= cur)
        },
    ensures
        spec_inner_end(bytes, chunk_start, wide, i) <= prefix_len,
{
    lemma_inner_ends_monotone_pair(bytes, chunk_start, n, wide, payload_len, i, local - 1);
}

/// Infallible Case 2 apply helper for [`remove_chunk_item`] (drop 1-item chunk in multi-chunk list).
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(verus_only), allow(unused_variables))]
fn remove_drop_solo_chunk_apply(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    count: u32,
    chunk_count: u32,
    outer_entries: u32,
    chunks_base: u32,
    total_chunks_len: u32,
    chunk_idx: u32,
    chunk_end_rel: u32,
    abs_start: u32,
    abs_end: u32,
    Ghost(new_used_len): Ghost<u32>,
)
    requires
        1 <= block_size <= CHUNK_COUNT_MASK,
        count >= 2,
        chunk_count >= 2,
        outer_entries == chunk_count - 1,
        chunk_idx < chunk_count,
        chunks_base as int == 8 + (outer_entries as int) * 8,
        chunks_base <= abs_start < abs_end <= used_len <= old(buf).len(),
        total_chunks_len == used_len - chunks_base,
        chunk_end_rel == abs_end - chunks_base,
        abs_start as int == chunks_base as int + spec_chunk_rel_start(old(buf)@, chunk_idx as int),
        abs_end as int == chunks_base as int + spec_chunk_rel_end(
            old(buf)@, total_chunks_len as int, chunk_count as int, chunk_idx as int,
        ),
        le_word(old(buf)@, 0) == count,
        le_word(old(buf)@, 4) == chunk_count,
        spec_chunk_cum(old(buf)@, count as int, chunk_count as int, chunk_idx as int)
            - spec_chunk_prev_cum(old(buf)@, chunk_idx as int) == 1,
        new_used_len as int == used_len as int - 8 - (abs_end - abs_start) as int,
        forall|k: int| (chunk_idx as int + 1) <= k < outer_entries as int ==> {
            let cum = #[trigger] spec_outer_cum(old(buf)@, k);
            let end = spec_outer_end(old(buf)@, k);
            cum >= 1 && chunk_end_rel <= end <= total_chunks_len
        },
    ensures
        final(buf).len() == old(buf).len(),
        chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
            let old_active = old(buf)@.subrange(0, used_len as int);
            let new_active = final(buf)@.subrange(0, new_used_len as int);
            let g = spec_chunk_prev_cum(old_active, chunk_idx as int);
            &&& chunked_list_valid(new_active, block_size)
            &&& 0 <= g < spec_chunked_list_items(old_active).len()
            &&& spec_chunked_list_items(new_active) == spec_chunked_list_items(old_active).remove(g)
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    let ghost orig = buf@;
    let old_chunk_len = abs_end - abs_start;
    let drop_outer_idx = if chunk_idx < outer_entries { chunk_idx } else { outer_entries - 1 };

    if chunk_idx < outer_entries {
        let mut k = chunk_idx + 1;
        while k < outer_entries
            invariant
                chunk_idx + 1 <= k <= outer_entries,
                8 + (outer_entries as int) * 8 <= buf.len(),
                buf.len() == orig.len(),
                old_chunk_len <= chunk_end_rel,
                forall|p: int| 0 <= p < orig.len()
                    && !(8 + (chunk_idx + 1) * 8 <= p < 8 + k * 8)
                    ==> #[trigger] buf@[p] == orig[p],
                forall|j: int| k <= j < outer_entries ==> {
                    let cum = #[trigger] spec_outer_cum(buf@, j);
                    let end = spec_outer_end(buf@, j);
                    cum == spec_outer_cum(orig, j) && end == spec_outer_end(orig, j)
                        && cum >= 1 && chunk_end_rel <= end <= total_chunks_len
                },
                forall|j: int| (chunk_idx + 1) <= j < k ==>
                    #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j) - 1,
                forall|j: int| (chunk_idx + 1) <= j < k ==>
                    #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j) - old_chunk_len,
            decreases outer_entries - k,
        {
            let off = 8 + (k as usize) * 8;
            let old_cum = read_contained_word(buf, off);
            let old_end = read_contained_word(buf, off + 4);
            proof {
                assert(old_cum as int == spec_outer_cum(buf@, k as int));
                assert(old_end as int == spec_outer_end(buf@, k as int));
            }
            let ghost prev_buf = buf@;
            write_directory_word(buf, off, old_cum - 1);
            let ghost mid_buf = buf@;
            write_directory_word(buf, off + 4, old_end - old_chunk_len);
            proof {
                lemma_le_word_eq(buf@, mid_buf, off as int);
                assert forall|j: int| (k as int + 1) <= j < outer_entries implies {
                    let cum = #[trigger] spec_outer_cum(buf@, j);
                    let end = spec_outer_end(buf@, j);
                    cum == spec_outer_cum(orig, j) && end == spec_outer_end(orig, j)
                        && cum >= 1 && chunk_end_rel <= end <= total_chunks_len
                } by {
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                    assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j));
                    assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j));
                };
                assert forall|j: int| (chunk_idx + 1) <= j < (k as int + 1) implies
                    #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j) - 1
                by {
                    if j < k {
                        lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                        assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j) - 1);
                    }
                };
                assert forall|j: int| (chunk_idx + 1) <= j < (k as int + 1) implies
                    #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j) - old_chunk_len
                by {
                    if j < k {
                        lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                        assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j) - old_chunk_len);
                    }
                };
            }
            k += 1;
        }
    }
    let ghost after_patch = buf@;

    let shift1_src = 8 + (drop_outer_idx + 1) * 8;
    let shift1_dst = 8 + drop_outer_idx * 8;
    if shift1_src < abs_start {
        let _ = move_bytes(buf, Span { start: shift1_src, end: abs_start }, shift1_dst);
    }
    let ghost after_s1 = buf@;
    if abs_end < used_len {
        let _ = move_bytes(buf, Span { start: abs_end, end: used_len }, abs_start - 8);
    }
    let ghost after_s2 = buf@;

    write_directory_word(buf, 0, count - 1);
    let ghost after_cnt = buf@;
    write_directory_word(buf, 4, chunk_count - 1);
    proof {
        if chunked_list_valid(orig.subrange(0, used_len as int), block_size) {
            lemma_le_word_eq(buf@, after_cnt, 0);
            assert forall|k: int| 0 <= k < chunk_idx && k < chunk_count - 2 implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8); };
            assert forall|k: int| 0 <= k < chunk_idx && k < chunk_count - 2 implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4); };
            assert forall|k: int| chunk_idx <= k < chunk_count - 2 implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k + 1) - 1
            by {
                let d_off = 8 + k * 8;
                let s_off = 8 + (k + 1) * 8;
                assert(after_s1[d_off] == after_patch[s_off]
                    && after_s1[d_off + 1] == after_patch[s_off + 1]
                    && after_s1[d_off + 2] == after_patch[s_off + 2]
                    && after_s1[d_off + 3] == after_patch[s_off + 3]);
                assert(le_word(after_s1, d_off) == le_word(after_patch, s_off)) by {
                    reveal(le_word);
                };
                assert(spec_outer_cum(after_patch, k + 1) == spec_outer_cum(orig, k + 1) - 1);
                lemma_le_word_eq(buf@, after_s1, d_off);
            };
            assert forall|k: int| chunk_idx <= k < chunk_count - 2 implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k + 1) - old_chunk_len
            by {
                let d_off = 8 + k * 8 + 4;
                let s_off = 8 + (k + 1) * 8 + 4;
                assert(after_s1[d_off] == after_patch[s_off]
                    && after_s1[d_off + 1] == after_patch[s_off + 1]
                    && after_s1[d_off + 2] == after_patch[s_off + 2]
                    && after_s1[d_off + 3] == after_patch[s_off + 3]);
                assert(le_word(after_s1, d_off) == le_word(after_patch, s_off)) by {
                    reveal(le_word);
                };
                assert(spec_outer_end(after_patch, k + 1) == spec_outer_end(orig, k + 1) - old_chunk_len);
                lemma_le_word_eq(buf@, after_s1, d_off);
            };
            assert(buf@.subrange(chunks_base as int - 8, abs_start as int - 8)
                =~= orig.subrange(chunks_base as int, abs_start as int));
            assert(buf@.subrange(abs_start as int - 8, new_used_len as int)
                =~= orig.subrange(abs_end as int, used_len as int));
            lemma_drop_solo_list_preserve(
                orig, buf@, used_len as int, new_used_len as int, block_size,
                chunk_idx as int, chunks_base as int, abs_start as int, abs_end as int,
            );
        }
    }
}

/// Infallible Case 3 apply helper for [`remove_chunk_item`] (`n >= 2`, shrink chunk).
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(verus_only), allow(unused_variables))]
fn remove_shrink_chunk_apply(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    count: u32,
    chunk_count: u32,
    outer_entries: u32,
    chunks_base: u32,
    total_chunks_len: u32,
    chunk_idx: u32,
    local_idx: u16,
    chunk_end_rel: u32,
    abs_start: u32,
    abs_end: u32,
    n: u16,
    old_wide: bool,
    old_dir: u32,
    old_payload_len: u32,
    prefix_len: u32,
    item_end_rel: u32,
    new_wide: bool,
    new_dir: u32,
    delta: u32,
    Ghost(new_used_len): Ghost<u32>,
)
    requires
        1 <= block_size <= CHUNK_COUNT_MASK,
        2 <= n <= block_size,
        local_idx < n,
        count >= 2,
        chunk_count >= 1,
        outer_entries == chunk_count - 1,
        chunk_idx < chunk_count,
        chunks_base as int == 8 + (outer_entries as int) * 8,
        chunks_base <= abs_start < abs_end <= used_len <= old(buf).len(),
        total_chunks_len == used_len - chunks_base,
        chunk_end_rel == abs_end - chunks_base,
        abs_start as int == chunks_base as int + spec_chunk_rel_start(old(buf)@, chunk_idx as int),
        abs_end as int == chunks_base as int + spec_chunk_rel_end(
            old(buf)@, total_chunks_len as int, chunk_count as int, chunk_idx as int,
        ),
        le_word(old(buf)@, 0) == count,
        le_word(old(buf)@, 4) == chunk_count,
        old_wide == (old_payload_len > NARROW_PAYLOAD_LIMIT),
        old_dir as int == spec_chunk_dir_bytes(n as int, old_wide),
        old_dir + old_payload_len == abs_end - abs_start,
        prefix_len <= item_end_rel <= old_payload_len,
        new_wide == ((old_payload_len - (item_end_rel - prefix_len)) > NARROW_PAYLOAD_LIMIT),
        new_dir as int == spec_chunk_dir_bytes(n as int - 1, new_wide),
        delta as int == (abs_end - abs_start) as int - (new_dir as int + (old_payload_len - (item_end_rel - prefix_len)) as int),
        new_used_len as int == used_len as int - delta as int,
        le_u16(old(buf)@, abs_start as int) == (if old_wide { 32768 + n as int } else { n as int }),
        inner_ends_monotonic(old(buf)@, abs_start as int, n as int, old_wide, old_payload_len as int),
        prefix_len as int == spec_item_rel_start(old(buf)@, abs_start as int, old_wide, local_idx as int),
        item_end_rel as int == spec_item_rel_end(old(buf)@, abs_start as int, old_wide, n as int, old_payload_len as int, local_idx as int),
        forall|k: int| chunk_idx as int <= k < outer_entries as int ==> {
            let cum = #[trigger] spec_outer_cum(old(buf)@, k);
            let end = spec_outer_end(old(buf)@, k);
            cum >= 1 && chunk_end_rel <= end <= total_chunks_len
        },
    ensures
        final(buf).len() == old(buf).len(),
        chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
            let old_active = old(buf)@.subrange(0, used_len as int);
            let new_active = final(buf)@.subrange(0, new_used_len as int);
            let g = spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int;
            &&& chunked_list_valid(new_active, block_size)
            &&& 0 <= g < spec_chunked_list_items(old_active).len()
            &&& spec_chunked_list_items(new_active) == spec_chunked_list_items(old_active).remove(g)
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    hide(spec_end_eq_removed);
    let ghost orig = buf@;
    let item_len = item_end_rel - prefix_len;
    let item_abs_end = abs_start + old_dir + item_end_rel;
    let new_n = n - 1;
    let new_payload_len = old_payload_len - item_len;
    let old_chunk_len = abs_end - abs_start;

    let new_inner_count = new_n - 1;
    let mut i: u16 = 0;
    while i < new_inner_count
        invariant
            i <= new_inner_count,
            new_inner_count == new_n - 1,
            new_n == n - 1,
            2 <= n <= CHUNK_COUNT_MASK,
            local_idx < n,
            (!old_wide ==> !new_wide),
            chunks_base as int == 8 + (outer_entries as int) * 8,
            chunks_base <= abs_start,
            abs_start + old_dir + old_payload_len == abs_end <= used_len <= buf.len(),
            buf.len() == orig.len(),
            old_dir as int == spec_chunk_dir_bytes(n as int, old_wide),
            new_dir as int == spec_chunk_dir_bytes(new_n as int, new_wide),
            !new_wide ==> new_payload_len <= NARROW_PAYLOAD_LIMIT,
            new_payload_len + item_len == old_payload_len,
            prefix_len <= new_payload_len,
            item_end_rel == prefix_len + item_len,
            inner_ends_monotonic(orig, abs_start as int, n as int, old_wide, old_payload_len as int),
            prefix_len as int == spec_item_rel_start(orig, abs_start as int, old_wide, local_idx as int),
            item_end_rel as int
                == spec_item_rel_end(orig, abs_start as int, old_wide, n as int, old_payload_len as int, local_idx as int),
            forall|p: int| 0 <= p < orig.len()
                && !(abs_start + 2 <= p < abs_start + 2 + i * (if new_wide { 4int } else { 2int }))
                ==> #[trigger] buf@[p] == orig[p],
            forall|j: int| 0 <= j < i ==>
                #[trigger] spec_inner_end(buf@, abs_start as int, new_wide, j) == (
                    if j < local_idx { spec_inner_end(orig, abs_start as int, old_wide, j) }
                    else { spec_inner_end(orig, abs_start as int, old_wide, j + 1) - item_len }
                ),
        decreases new_inner_count - i,
    {
        let val = if i < local_idx {
            proof {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, old_wide, i as int);
                lemma_inner_end_le_item_start(
                    orig, abs_start as int, n as int, old_wide, old_payload_len as int,
                    local_idx as int, i as int, prefix_len as int,
                );
            }
            read_inner_end_contained(buf, abs_start as usize, old_wide, i)
        } else {
            let src_idx = i + 1;
            proof {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, old_wide, src_idx as int);
                lemma_inner_end_ge_item_end(
                    orig, abs_start as int, n as int, old_wide, old_payload_len as int,
                    local_idx as int, src_idx as int, item_end_rel as int,
                );
            }
            let e = read_inner_end_contained(buf, abs_start as usize, old_wide, src_idx);
            proof {
                assert(e >= prefix_len + item_len);
                assert(e <= old_payload_len);
                assert(e - item_len <= new_payload_len);
            }
            e - item_len
        };
        let ghost prev_buf = buf@;
        write_inner_end_contained(buf, abs_start as usize, new_wide, i, val);
        proof {
            assert forall|j: int| 0 <= j < i + 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, new_wide, j) == (
                    if j < local_idx { spec_inner_end(orig, abs_start as int, old_wide, j) }
                    else { spec_inner_end(orig, abs_start as int, old_wide, j + 1) - item_len }
                )
            by {
                if j < i {
                    lemma_spec_inner_end_eq(buf@, prev_buf, abs_start as int, new_wide, j);
                }
            };
        }
        i += 1;
    }
    let ghost after_ends = buf@;

    if prefix_len > 0 {
        let _ = move_bytes(
            buf,
            Span { start: abs_start + old_dir, end: abs_start + old_dir + prefix_len },
            abs_start + new_dir,
        );
    }
    if item_abs_end < used_len {
        let _ = move_bytes(
            buf,
            Span { start: item_abs_end, end: used_len },
            abs_start + new_dir + prefix_len,
        );
    }
    let ghost after_moves = buf@;

    write_contained_u16(buf, abs_start as usize, encode_chunk_hdr(new_n, new_wide));
    let ghost after_hdr = buf@;
    if chunk_idx < outer_entries {
        proof {
            assert forall|j: int| chunk_idx <= j < outer_entries implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum == spec_outer_cum(orig, j) && end == spec_outer_end(orig, j)
                    && cum >= 1 && chunk_end_rel <= end <= total_chunks_len
            } by {
                assert(spec_outer_cum(orig, j) >= 1);
                lemma_le_word_eq(buf@, orig, 8 + j * 8);
                lemma_le_word_eq(buf@, orig, 8 + j * 8 + 4);
            };
        }
        let mut k = chunk_idx;
        while k < outer_entries
            invariant
                chunk_idx <= k <= outer_entries,
                8 + (outer_entries as int) * 8 <= buf.len(),
                buf.len() == orig.len(),
                delta <= old_chunk_len <= chunk_end_rel,
                forall|p: int| 0 <= p < orig.len()
                    && !(8 + chunk_idx * 8 <= p < 8 + k * 8)
                    ==> #[trigger] buf@[p] == after_hdr[p],
                forall|j: int| k <= j < outer_entries ==> {
                    let cum = #[trigger] spec_outer_cum(buf@, j);
                    let end = spec_outer_end(buf@, j);
                    cum == spec_outer_cum(orig, j) && end == spec_outer_end(orig, j)
                        && cum >= 1 && chunk_end_rel <= end <= total_chunks_len
                },
                forall|j: int| chunk_idx <= j < k ==>
                    #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j) - 1,
                forall|j: int| chunk_idx <= j < k ==>
                    #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j) - delta,
            decreases outer_entries - k,
        {
            let off = 8 + (k as usize) * 8;
            let old_cum = read_contained_word(buf, off);
            let old_end = read_contained_word(buf, off + 4);
            proof {
                assert(old_cum as int == spec_outer_cum(buf@, k as int));
                assert(old_end as int == spec_outer_end(buf@, k as int));
            }
            let ghost prev_buf = buf@;
            write_directory_word(buf, off, old_cum - 1);
            let ghost mid_buf = buf@;
            write_directory_word(buf, off + 4, old_end - delta);
            proof {
                lemma_le_word_eq(buf@, mid_buf, off as int);
                assert forall|j: int| (k as int + 1) <= j < outer_entries implies {
                    let cum = #[trigger] spec_outer_cum(buf@, j);
                    let end = spec_outer_end(buf@, j);
                    cum == spec_outer_cum(orig, j) && end == spec_outer_end(orig, j)
                        && cum >= 1 && chunk_end_rel <= end <= total_chunks_len
                } by {
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                    assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j));
                    assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j));
                };
                assert forall|j: int| chunk_idx <= j < (k as int + 1) implies
                    #[trigger] spec_outer_cum(buf@, j) == spec_outer_cum(orig, j) - 1
                by {
                    if j < k {
                        lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                        assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j) - 1);
                    }
                };
                assert forall|j: int| chunk_idx <= j < (k as int + 1) implies
                    #[trigger] spec_outer_end(buf@, j) == spec_outer_end(orig, j) - delta
                by {
                    if j < k {
                        lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                        assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j) - delta);
                    }
                };
            }
            k += 1;
        }
    }
    let ghost after_outer = buf@;
    write_directory_word(buf, 0, count - 1);
    proof {
        if chunked_list_valid(orig.subrange(0, used_len as int), block_size) {
            lemma_le_word_eq(buf@, orig, 4);
            lemma_le_u16_eq(after_outer, after_hdr, abs_start as int);
            lemma_le_u16_eq(buf@, after_outer, abs_start as int);
            assert forall|k: int| 0 <= k < chunk_idx implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8); };
            assert forall|k: int| 0 <= k < chunk_idx implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
            by { lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4); };
            assert forall|k: int| chunk_idx <= k < outer_entries implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k) - 1
            by {
                assert(spec_outer_cum(after_outer, k) == spec_outer_cum(orig, k) - 1);
                lemma_le_word_eq(buf@, after_outer, 8 + k * 8);
            };
            assert forall|k: int| chunk_idx <= k < outer_entries implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k) - delta
            by {
                assert(spec_outer_end(after_outer, k) == spec_outer_end(orig, k) - delta);
                lemma_le_word_eq(buf@, after_outer, 8 + k * 8 + 4);
            };
            assert(spec_end_eq_removed(
                orig, buf@, abs_start as int, old_wide, new_wide, n as int, local_idx as int, item_len as int,
            )) by {
                reveal(spec_end_eq_removed);
                assert forall|j: int| 0 <= j < n - 2 implies
                    #[trigger] spec_inner_end(buf@, abs_start as int, new_wide, j) == (
                        if j < local_idx { spec_inner_end(orig, abs_start as int, old_wide, j) }
                        else { spec_inner_end(orig, abs_start as int, old_wide, j + 1) - item_len }
                    )
                by {
                    lemma_spec_inner_end_eq(after_moves, after_ends, abs_start as int, new_wide, j);
                    lemma_spec_inner_end_eq(after_hdr, after_moves, abs_start as int, new_wide, j);
                    lemma_spec_inner_end_eq(after_outer, after_hdr, abs_start as int, new_wide, j);
                    lemma_spec_inner_end_eq(buf@, after_outer, abs_start as int, new_wide, j);
                };
            };
            assert(buf@.subrange(chunks_base as int, abs_start as int)
                =~= orig.subrange(chunks_base as int, abs_start as int));
            assert(buf@.subrange(abs_start as int + new_dir as int, abs_start as int + new_dir as int + prefix_len as int)
                =~= orig.subrange(abs_start as int + old_dir as int, abs_start as int + old_dir as int + prefix_len as int));
            assert(buf@.subrange(abs_start as int + new_dir as int + prefix_len as int, new_used_len as int)
                =~= orig.subrange(item_abs_end as int, used_len as int));
            lemma_remove_list_preserve(
                orig,
                buf@,
                used_len as int,
                new_used_len as int,
                block_size,
                chunk_idx as int,
                local_idx as int,
                chunks_base as int,
                abs_start as int,
                abs_end as int,
                abs_end as int - delta as int,
                n as int,
                old_wide,
                new_wide,
                prefix_len as int,
                item_end_rel as int,
            );
        }
    }
}

/// Removes item `(chunk_idx, local_idx)` from a chunked variable `List`/`Map`/`Set` directly in-place without
/// walking the outer `cum_items` directory.
///
/// - Collapses to the exact 4-byte empty list `[0u32 LE]` when removing the final item.
/// - Drops the containing chunk and its outer directory entry when removing the last item
///   of a multi-chunk list's chunk.
/// - Otherwise shrinks the chunk (including wide `u32` -> narrow `u16` demotion when
///   remaining payload drops to `<= 32_767` bytes) and patches outer directory entries.
///
/// Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
#[verifier::spinoff_prover]
pub fn remove_chunk_item(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    chunk_idx: u32,
    local_idx: u16,
) -> (result: Result<u32>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok(new_used) =>
                new_used as usize <= final(buf).len()
                && (chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
                    let old_active = old(buf)@.subrange(0, used_len as int);
                    let new_active = final(buf)@.subrange(0, new_used as int);
                    let g = spec_chunk_prev_cum(old_active, chunk_idx as int) + local_idx as int;
                    &&& chunked_list_valid(new_active, block_size)
                    &&& 0 <= g < spec_chunked_list_items(old_active).len()
                    &&& spec_chunked_list_items(new_active) == spec_chunked_list_items(old_active).remove(g)
                }),
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    hide(chunk_valid);
    hide(chunked_list_valid);
    let rc = match resolve_chunk(buf, used_len, block_size, chunk_idx) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let count = rc.count;
    let chunk_count = rc.chunk_count;
    let outer_entries = rc.outer_entries;
    let chunks_base = rc.chunks_base;
    let total_chunks_len = rc.total_chunks_len;
    let chunk_end_rel = rc.chunk_end_rel;
    let abs_start = rc.abs_start;
    let abs_end = rc.abs_end;
    let old_chunk_len = abs_end - abs_start;
    let n = rc.n;
    let old_wide = rc.wide;
    let old_dir = rc.dir;
    let old_payload_len = rc.payload_len;
    if local_idx >= n {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }

    // Case 1: Removing the final item in the entire list -> 4-byte empty list!
    if count == 1 {
        if chunk_count != 1 || n != 1 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
        let ghost orig = buf@;
        write_directory_word(buf, 0, 0);
        proof {
            let old_active = orig.subrange(0, used_len as int);
            if chunked_list_valid(old_active, block_size) {
                let new_active = buf@.subrange(0, 4);
                word_subrange(orig, 0, used_len as int, 0);
                word_subrange(buf@, 0, 4, 0);
                reveal(chunked_list_valid);
                lemma_chunked_list_items_len(old_active, block_size);
                reveal(spec_chunked_list_items);
                assert(spec_chunked_list_items(old_active).len() == 1);
                assert(spec_chunked_list_items(new_active) == Seq::<Seq<u8>>::empty());
                assert(spec_chunked_list_items(old_active).remove(0) =~= Seq::<Seq<u8>>::empty());
            }
        }
        return Ok(4);
    }

    // Case 2: Chunk has only 1 item (`n == 1`) in a multi-chunk list -> drop the entire chunk.
    if n == 1 {
        if chunk_count <= 1 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
        if chunk_idx < outer_entries {
            match check_outer_suffix(buf, chunk_idx + 1, outer_entries, chunk_end_rel, total_chunks_len, 1, u32::MAX) {
                Ok(()) => {},
                Err(e) => return Err(e),
            }
        }
        let new_used_len = used_len - 8 - old_chunk_len;
        remove_drop_solo_chunk_apply(
            buf,
            used_len,
            block_size,
            count,
            chunk_count,
            outer_entries,
            chunks_base,
            total_chunks_len,
            chunk_idx,
            chunk_end_rel,
            abs_start,
            abs_end,
            Ghost(new_used_len),
        );
        return Ok(new_used_len);
    }

    // Case 3: Chunk keeps remaining items (`n >= 2`).
    let item_start_rel = if local_idx == 0 {
        0u32
    } else {
        read_inner_end_contained(buf, abs_start as usize, old_wide, local_idx - 1)
    };
    let item_end_rel = if local_idx + 1 == n {
        old_payload_len
    } else {
        read_inner_end_contained(buf, abs_start as usize, old_wide, local_idx)
    };
    if item_start_rel > item_end_rel || item_end_rel > old_payload_len {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }
    let item_len = item_end_rel - item_start_rel;
    let prefix_len = item_start_rel;

    // Validate all inner ends in chunk `chunk_idx` and all outer suffix entries BEFORE mutating!
    match check_inner_ends_monotonic(buf, abs_start, n, old_wide, old_payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if chunk_idx < outer_entries {
        match check_outer_suffix(buf, chunk_idx, outer_entries, chunk_end_rel, total_chunks_len, 1, u32::MAX) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
    }

    let new_n = n - 1;
    let new_payload_len = old_payload_len - item_len;
    let new_wide = new_payload_len > NARROW_PAYLOAD_LIMIT;
    let new_dir = chunk_dir_bytes(new_n, new_wide);
    let new_chunk_len = new_dir + new_payload_len;
    let delta = old_chunk_len - new_chunk_len;
    let new_used_len = used_len - delta;
    proof {
        assert(0 <= le_u16(buf@, abs_start as int) < 65536) by { reveal(le_u16); };
    }
    remove_shrink_chunk_apply(
        buf,
        used_len,
        block_size,
        count,
        chunk_count,
        outer_entries,
        chunks_base,
        total_chunks_len,
        chunk_idx,
        local_idx,
        chunk_end_rel,
        abs_start,
        abs_end,
        n,
        old_wide,
        old_dir,
        old_payload_len,
        prefix_len,
        item_end_rel,
        new_wide,
        new_dir,
        delta,
        Ghost(new_used_len),
    );
    Ok(new_used_len)
}

/// Removes item `index` from a chunked variable `List`/`Map`/`Set` in-place.
///
/// Thin wrapper over [`lookup_item`] and [`remove_chunk_item`].
/// Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
pub fn remove_item(
    buf: &mut [u8],
    used_len: u32,
    index: u32,
    max_chunk_items: u16,
) -> (result: Result<u32>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok(new_used) =>
                new_used as usize <= final(buf).len()
                && (chunked_list_valid(old(buf)@.subrange(0, used_len as int), max_chunk_items) ==> {
                    let old_active = old(buf)@.subrange(0, used_len as int);
                    let new_active = final(buf)@.subrange(0, new_used as int);
                    &&& chunked_list_valid(new_active, max_chunk_items)
                    &&& (index as int) < spec_chunked_list_items(old_active).len()
                    &&& spec_chunked_list_items(new_active)
                        == spec_chunked_list_items(old_active).remove(index as int)
                }),
            Err(_) => true,
        },
{
    hide(chunked_list_valid);
    if max_chunk_items == 0 || max_chunk_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let loc = {
        let (active, _) = buf.split_at(used_len as usize);
        match lookup_item(active, index, max_chunk_items) {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    };
    remove_chunk_item(buf, used_len, max_chunk_items, loc.chunk_idx, loc.item_in_chunk)
}

/// Widens a narrow (`u16` LE) chunk at `chunk_idx` to wide (`u32` LE) inner ends in-place,
/// returning `(new_used_len, dir_growth_bytes)`.
///
/// Intended for callers promoting a narrow chunk immediately before a nested `at_mut` splice
/// that will grow the chunk's payload past `32_767` bytes.
/// - If chunk `chunk_idx` is already wide, returns `Ok((used_len, 0))` with zero writes.
/// - Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
#[verifier::spinoff_prover]
pub fn widen_chunk_in_place(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    chunk_idx: u32,
) -> (result: Result<(u32, u32)>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok((new_used, dir_growth)) => {
                let abs_start = spec_chunk_abs_start(old(buf)@, chunk_idx as int);
                let n = le_u16(old(buf)@, abs_start) % 32768;
                let was_wide = le_u16(old(buf)@, abs_start) >= 32768;
                &&& new_used as usize <= final(buf).len()
                &&& new_used as int == used_len as int + dir_growth as int
                &&& dir_growth as int == (if was_wide { 0int } else { (n - 1) * 2 })
                &&& 0 <= abs_start && abs_start + 2 <= new_used
                &&& le_u16(final(buf)@, abs_start) >= 32768
                &&& le_u16(final(buf)@, abs_start) % 32768 == n
                &&& (was_wide ==> final(buf)@ == old(buf)@)
                &&& (forall|p: int| new_used as int <= p < old(buf).len() ==> #[trigger] final(buf)@[p] == old(buf)@[p])
                &&& (chunked_list_valid(old(buf)@.subrange(0, used_len as int), block_size) ==> {
                    let new_active = final(buf)@.subrange(0, new_used as int);
                    let old_active = old(buf)@.subrange(0, used_len as int);
                    &&& chunked_list_valid_relaxed_at(new_active, block_size, chunk_idx as int)
                    &&& spec_chunked_list_items(new_active) == spec_chunked_list_items(old_active)
                })
            },
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    let rc = match resolve_chunk(buf, used_len, block_size, chunk_idx) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let outer_entries = rc.outer_entries;
    let ghost chunks_base: u32 = rc.chunks_base;
    let total_chunks_len = rc.total_chunks_len;
    let chunk_end_rel = rc.chunk_end_rel;
    let abs_start = rc.abs_start;
    let n = rc.n;
    let old_wide = rc.wide;
    let old_dir = rc.dir;
    let payload_len = rc.payload_len;

    // Already wide -> exact no-op with zero writes.
    if old_wide {
        proof {
            if chunked_list_valid(buf@.subrange(0, used_len as int), block_size) {
                word_subrange(buf@, 0, used_len as int, 0);
                word_subrange(buf@, 0, used_len as int, 4);
                reveal(chunked_list_valid);
                reveal(chunked_list_valid_relaxed_at);
                reveal(chunk_valid);
                let active = buf@.subrange(0, used_len as int);
                assert forall|c: int| 0 <= c < rc.chunk_count as int implies
                    #[trigger] chunk_entry_valid_relaxed(
                        active, rc.count as int, rc.chunk_count as int,
                        chunks_base as int, total_chunks_len as int, block_size, chunk_idx as int, c,
                    )
                by {
                    assert(chunk_entry_valid(
                        active, rc.count as int, rc.chunk_count as int,
                        chunks_base as int, total_chunks_len as int, block_size, c,
                    ));
                };
            }
        }
        return Ok((used_len, 0));
    }

    match check_inner_ends_monotonic(buf, abs_start, n, false, payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if chunk_idx < outer_entries {
        match check_outer_suffix(buf, chunk_idx, outer_entries, chunk_end_rel, total_chunks_len, 0, u32::MAX) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
    }

    let new_dir = chunk_dir_bytes(n, true);
    let dir_growth = new_dir - old_dir;
    let new_used_len = match used_len.checked_add(dir_growth) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (new_used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }

    let ghost orig = buf@;
    if dir_growth > 0 && abs_start + old_dir < used_len {
        let _ = move_bytes(
            buf,
            Span { start: abs_start + old_dir, end: used_len },
            abs_start + new_dir,
        );
    }
    let ghost after_move = buf@;
    proof {
        assert(after_move.subrange(abs_start as int + new_dir as int, new_used_len as int)
            =~= orig.subrange(abs_start as int + old_dir as int, used_len as int));
        assert forall|j: int| 0 <= j < n - 1 implies
            #[trigger] spec_inner_end(buf@, abs_start as int, false, j)
                == spec_inner_end(orig, abs_start as int, false, j)
        by {
            lemma_spec_inner_end_eq(buf@, orig, abs_start as int, false, j);
        };
    }
    if n > 1 {
        let mut rem: u16 = n - 1;
        while rem > 0
            invariant
                rem <= n - 1,
                2 <= n <= CHUNK_COUNT_MASK,
                chunks_base <= abs_start,
                abs_start + new_dir + payload_len <= new_used_len <= buf.len(),
                buf.len() == orig.len(),
                after_move.len() == orig.len(),
                old_dir as int == spec_chunk_dir_bytes(n as int, false),
                new_dir as int == spec_chunk_dir_bytes(n as int, true),
                forall|p: int| 0 <= p < abs_start ==> #[trigger] buf@[p] == orig[p],
                forall|p: int| (abs_start + new_dir) as int <= p < new_used_len as int
                    ==> #[trigger] buf@[p] == after_move[p],
                forall|p: int| new_used_len as int <= p < orig.len()
                    ==> #[trigger] buf@[p] == orig[p],
                forall|j: int| 0 <= j < rem ==>
                    #[trigger] spec_inner_end(buf@, abs_start as int, false, j)
                        == spec_inner_end(orig, abs_start as int, false, j),
                forall|j: int| rem <= j < n - 1 ==>
                    #[trigger] spec_inner_end(buf@, abs_start as int, true, j)
                        == spec_inner_end(orig, abs_start as int, false, j),
            decreases rem,
        {
            rem -= 1;
            let e = read_inner_end_contained(buf, abs_start as usize, false, rem);
            let ghost prev_buf = buf@;
            write_inner_end_contained(buf, abs_start as usize, true, rem, e);
            proof {
                assert(e as int == spec_inner_end(orig, abs_start as int, false, rem as int));
                assert forall|j: int| 0 <= j < rem implies
                    #[trigger] spec_inner_end(buf@, abs_start as int, false, j)
                        == spec_inner_end(orig, abs_start as int, false, j)
                by {
                    lemma_spec_inner_end_eq(buf@, prev_buf, abs_start as int, false, j);
                };
                assert forall|j: int| rem <= j < n - 1 implies
                    #[trigger] spec_inner_end(buf@, abs_start as int, true, j)
                        == spec_inner_end(orig, abs_start as int, false, j)
                by {
                    if j > rem {
                        lemma_spec_inner_end_eq(buf@, prev_buf, abs_start as int, true, j);
                    }
                };
            }
        }
    }
    let ghost before_hdr = buf@;
    let new_hdr = encode_chunk_hdr(n, true);
    write_contained_u16(buf, abs_start as usize, new_hdr);
    let ghost after_hdr = buf@;
    if chunk_idx < outer_entries && dir_growth > 0 {
        proof {
            assert forall|j: int| chunk_idx <= j < outer_entries implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum <= u32::MAX && end <= total_chunks_len
            } by {
                assert(spec_outer_cum(orig, j) <= u32::MAX);
                lemma_le_word_eq(buf@, orig, 8 + j * 8);
                lemma_le_word_eq(buf@, orig, 8 + j * 8 + 4);
                assert(spec_outer_end(orig, j) <= total_chunks_len);
            };
        }
        patch_outer_cum_and_end_add(
            buf,
            chunk_idx,
            outer_entries,
            0,
            dir_growth,
            Ghost(u32::MAX),
            Ghost(total_chunks_len),
        );
    }
    proof {
        lemma_le_u16_eq(buf@, after_hdr, abs_start as int);
        if chunked_list_valid(orig.subrange(0, used_len as int), block_size) {
            lemma_le_word_eq(buf@, orig, 0);
            lemma_le_word_eq(buf@, orig, 4);
            assert(0 <= le_u16(orig, abs_start as int) < 65536) by { reveal(le_u16); };
            assert(le_u16(orig, abs_start as int) == n as int);
            assert(le_u16(buf@, abs_start as int) == 32768 + n as int) by {
                assert(new_hdr as int == 32768 + n as int);
            };
            assert forall|k: int| 0 <= k < chunk_idx implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by {
                lemma_le_word_eq(buf@, orig, 8 + k * 8);
            };
            assert forall|k: int| 0 <= k < chunk_idx implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
            by {
                lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4);
            };
            assert forall|k: int| chunk_idx <= k < outer_entries implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by {
                lemma_le_word_eq(after_hdr, orig, 8 + k * 8);
                if dir_growth == 0 {
                    lemma_le_word_eq(buf@, orig, 8 + k * 8);
                }
            };
            assert forall|k: int| chunk_idx <= k < outer_entries implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k) + dir_growth
            by {
                lemma_le_word_eq(after_hdr, orig, 8 + k * 8 + 4);
                if dir_growth == 0 {
                    lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4);
                }
            };
            assert forall|i: int| 0 <= i < n - 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, true, i)
                    == spec_inner_end(orig, abs_start as int, false, i)
            by {
                lemma_spec_inner_end_eq(after_hdr, before_hdr, abs_start as int, true, i);
                lemma_spec_inner_end_eq(buf@, after_hdr, abs_start as int, true, i);
            };
            assert(buf@.subrange(chunks_base as int, abs_start as int)
                =~= orig.subrange(chunks_base as int, abs_start as int));
            assert(buf@.subrange(abs_start as int + new_dir as int, new_used_len as int)
                =~= orig.subrange(abs_start as int + old_dir as int, used_len as int));
            lemma_reencode_list_preserve(
                orig,
                buf@,
                used_len as int,
                new_used_len as int,
                block_size,
                chunk_idx as int,
                chunks_base as int,
                abs_start as int,
                rc.abs_end as int,
                rc.abs_end as int + dir_growth as int,
                n as int,
                false,
                true,
            );
        }
    }
    Ok((new_used_len, dir_growth))
}

/// Read-only preflight for [`widen_chunk_in_place`], returning the directory growth
/// `dir_growth = 2 * (n_items - 1)` (or `0` if the chunk is already wide).
///
/// Validates `list_len <= buf.len()`, `1 <= max_chunk_items <= CHUNK_COUNT_MASK`,
/// outer header, `chunk_idx < chunk_count`, canonical chunk metadata, inner ends
/// monotonicity, outer directory suffix, and `list_len + dir_growth <= u32::MAX`
/// WITHOUT requiring `buf.len() >= list_len + dir_growth` (since callers reserve
/// `dir_growth` bytes at `list_end` after preflighting all ancestor chunks).
#[inline(never)]
#[verifier::spinoff_prover]
pub fn preflight_widen_chunk(
    buf: &[u8],
    list_len: u32,
    max_chunk_items: u16,
    chunk_idx: u32,
) -> (out: Result<u32>)
    ensures
        match out {
            Ok(dir_growth) => {
                &&& 1 <= max_chunk_items <= CHUNK_COUNT_MASK
                &&& list_len as usize <= buf@.len()
                &&& list_len as int + dir_growth as int <= u32::MAX
                &&& dir_growth as int <= 2 * (max_chunk_items as int - 1)
            },
            Err(_) => true,
        },
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    let rc = match resolve_chunk(buf, list_len, max_chunk_items, chunk_idx) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if rc.wide {
        return Ok(0);
    }
    match check_inner_ends_monotonic(buf, rc.abs_start, rc.n, false, rc.payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if chunk_idx < rc.outer_entries {
        match check_outer_suffix(
            buf,
            chunk_idx,
            rc.outer_entries,
            rc.chunk_end_rel,
            rc.total_chunks_len,
            0,
            u32::MAX,
        ) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
    }
    let new_dir = chunk_dir_bytes(rc.n, true);
    let dir_growth = new_dir - rc.dir;
    if list_len.checked_add(dir_growth).is_none() {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    Ok(dir_growth)
}

/// Read-only preflight for [`narrow_chunk_in_place`], returning the directory shrink
/// `dir_shrink = 2 * (n_items - 1)` (or `0` if the chunk is already narrow).
///
/// Exact mirror of [`preflight_widen_chunk`]:
/// - Validates `1 <= max_chunk_items <= CHUNK_COUNT_MASK`, `list_len <= buf.len()`,
///   outer header, `chunk_idx < chunk_count`, chunk metadata (accepting both canonical
///   wide chunks before a shrink and transiently over-wide chunks after a shrink, while
///   still rejecting impossible `!wide && payload_len > NARROW_PAYLOAD_LIMIT`),
///   inner ends monotonicity, and the outer directory suffix.
/// - If chunk `chunk_idx` is already narrow (`!wide`), returns `Ok(0)`.
/// - Otherwise returns `Ok(2 * (n_items - 1))` (`<= 62` for `DEFAULT_CHUNK_SIZE = 32`).
#[inline(never)]
#[verifier::spinoff_prover]
pub fn preflight_narrow_chunk(
    buf: &[u8],
    list_len: u32,
    max_chunk_items: u16,
    chunk_idx: u32,
) -> (out: Result<u32>)
    ensures
        match out {
            Ok(dir_shrink) => {
                let abs_start = spec_chunk_abs_start(buf@, chunk_idx as int);
                let n_items = le_u16(buf@, abs_start) % 32768;
                &&& 1 <= max_chunk_items <= CHUNK_COUNT_MASK
                &&& list_len as usize <= buf@.len()
                &&& 0 <= abs_start && abs_start + 2 <= list_len
                &&& 1 <= n_items <= max_chunk_items as int
                &&& dir_shrink as int <= (n_items - 1) * 2
                &&& dir_shrink as int <= 2 * (max_chunk_items as int - 1)
                &&& dir_shrink <= list_len
            },
            Err(_) => true,
        },
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    let rc = match resolve_chunk_inner(buf, list_len, max_chunk_items, chunk_idx, false) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if !rc.wide {
        return Ok(0);
    }
    match check_inner_ends_monotonic(buf, rc.abs_start, rc.n, true, rc.payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if chunk_idx < rc.outer_entries {
        match check_outer_suffix(
            buf,
            chunk_idx,
            rc.outer_entries,
            rc.chunk_end_rel,
            rc.total_chunks_len,
            0,
            u32::MAX,
        ) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
    }
    let new_dir = chunk_dir_bytes(rc.n, false);
    let dir_shrink = rc.dir - new_dir;
    Ok(dir_shrink)
}

/// Narrows a transiently over-wide (`u32` LE) chunk at `chunk_idx` whose payload has shrunk
/// to `<= 32_767` bytes back to canonical narrow (`u16` LE) inner ends in-place, returning
/// `(new_list_len, dir_shrink_bytes)`.
///
/// Exact verified mirror of [`widen_chunk_in_place`], intended for callers demoting a wide
/// chunk immediately after a nested `at_mut` shrink brings its payload to `<= 32_767` bytes.
/// - Accepts a non-canonical wide chunk header (`wide && payload_len <= NARROW_PAYLOAD_LIMIT`).
/// - If chunk `chunk_idx` is already narrow (`!wide`) or still exceeds `NARROW_PAYLOAD_LIMIT`,
///   returns `Ok((list_len, 0))` with zero writes.
/// - Validates all existing wide inner ends (`<= payload_len <= 32_767`, proving lossless
///   `u32 -> u16` narrowing) and the outer directory suffix BEFORE mutating a single byte.
/// - Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
#[verifier::spinoff_prover]
pub fn narrow_chunk_in_place(
    buf: &mut [u8],
    list_len: u32,
    max_chunk_items: u16,
    chunk_idx: u32,
) -> (out: Result<(u32, u32)>)
    ensures
        final(buf).len() == old(buf).len(),
        out.is_err() ==> final(buf)@ == old(buf)@,
        match out {
            Ok((new_len, shrink)) => {
                let abs_start = spec_chunk_abs_start(old(buf)@, chunk_idx as int);
                &&& new_len as int + shrink as int == list_len as int
                &&& new_len as usize <= final(buf).len()
                &&& 0 <= abs_start && abs_start + 2 <= new_len
                &&& le_u16(final(buf)@, abs_start) % 32768 == le_u16(old(buf)@, abs_start) % 32768
                &&& (spec_chunk_payload_len(old(buf)@, list_len as int, chunk_idx as int)
                    <= NARROW_PAYLOAD_LIMIT as int
                    ==> le_u16(final(buf)@, abs_start) < 32768)
                &&& (shrink > 0 ==> le_u16(final(buf)@, abs_start) < 32768)
                &&& forall|p: int| list_len as int <= p < old(buf).len()
                    ==> #[trigger] final(buf)@[p] == old(buf)@[p]
                &&& (chunked_list_valid_relaxed_at(old(buf)@.subrange(0, list_len as int), max_chunk_items, chunk_idx as int) ==> (
                    chunked_list_valid(final(buf)@.subrange(0, new_len as int), max_chunk_items)
                    && spec_chunked_list_items(final(buf)@.subrange(0, new_len as int))
                        == spec_chunked_list_items(old(buf)@.subrange(0, list_len as int))
                ))
            },
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    let rc = match resolve_chunk_inner(buf, list_len, max_chunk_items, chunk_idx, false) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let outer_entries = rc.outer_entries;
    let ghost chunks_base: u32 = rc.chunks_base;
    let total_chunks_len = rc.total_chunks_len;
    let chunk_end_rel = rc.chunk_end_rel;
    let abs_start = rc.abs_start;
    let n = rc.n;
    let old_wide = rc.wide;
    let old_dir = rc.dir;
    let payload_len = rc.payload_len;

    // Already narrow, or still exceeds NARROW_PAYLOAD_LIMIT -> exact no-op with zero writes.
    if !old_wide || payload_len > NARROW_PAYLOAD_LIMIT {
        proof {
            let b = buf@.subrange(0, list_len as int);
            if chunked_list_valid_relaxed_at(b, max_chunk_items, chunk_idx as int) {
                word_subrange(buf@, 0, list_len as int, 0);
                word_subrange(buf@, 0, list_len as int, 4);
                u16_subrange(buf@, 0, list_len as int, abs_start as int);
                let chunk_count = rc.chunk_count as int;
                let total = rc.total_chunks_len as int;
                if chunk_idx > 0 {
                    word_subrange(buf@, 0, list_len as int, 8 + (chunk_idx as int - 1) * 8 + 4);
                }
                if chunk_idx < outer_entries {
                    word_subrange(buf@, 0, list_len as int, 8 + (chunk_idx as int) * 8 + 4);
                }
                assert(chunk_entry_valid_relaxed(b, rc.count as int, chunk_count, chunks_base as int, total, max_chunk_items, chunk_idx as int, chunk_idx as int));
                assert(chunk_entry_valid(b, rc.count as int, chunk_count, chunks_base as int, total, max_chunk_items, chunk_idx as int));
                assert forall|c: int| 0 <= c < chunk_count implies
                    #[trigger] chunk_entry_valid(b, rc.count as int, chunk_count, chunks_base as int, total, max_chunk_items, c)
                by {
                    assert(chunk_entry_valid_relaxed(b, rc.count as int, chunk_count, chunks_base as int, total, max_chunk_items, chunk_idx as int, c));
                };
                assert(chunked_list_valid(b, max_chunk_items));
            }
        }
        return Ok((list_len, 0));
    }

    // Validate all wide inner ends (proves every end <= payload_len <= 32_767) and outer suffix
    // BEFORE mutating a single byte.
    match check_inner_ends_monotonic(buf, abs_start, n, true, payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if chunk_idx < outer_entries {
        match check_outer_suffix(
            buf,
            chunk_idx,
            outer_entries,
            chunk_end_rel,
            total_chunks_len,
            0,
            u32::MAX,
        ) {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
    }

    let new_dir = chunk_dir_bytes(n, false);
    let dir_shrink = old_dir - new_dir;
    let new_list_len = list_len - dir_shrink;

    let ghost orig = buf@;

    // 1. Clear WIDE_CHUNK_FLAG in the 2-byte chunk header.
    let new_hdr = encode_chunk_hdr(n, false);
    write_contained_u16(buf, abs_start as usize, new_hdr);

    // 2. Rewrite (n - 1) inner ends forwards from wide u32 -> narrow u16 (lossless: <= 32_767).
    if n > 1 {
        let cnt = n - 1;
        let mut i: u16 = 0;
        while i < cnt
            invariant
                i <= cnt,
                cnt == n - 1,
                2 <= n <= CHUNK_COUNT_MASK,
                chunks_base <= abs_start,
                abs_start + old_dir + payload_len <= list_len <= buf.len(),
                buf.len() == orig.len(),
                old_dir as int == spec_chunk_dir_bytes(n as int, true),
                new_dir as int == spec_chunk_dir_bytes(n as int, false),
                payload_len <= NARROW_PAYLOAD_LIMIT,
                le_u16(buf@, abs_start as int) == new_hdr as int,
                inner_ends_monotonic(orig, abs_start as int, n as int, true, payload_len as int),
                forall|p: int| 0 <= p < orig.len()
                    && !(abs_start as int <= p < abs_start as int + 2 + (i as int) * 2)
                    ==> #[trigger] buf@[p] == orig[p],
                forall|j: int| 0 <= j < i ==>
                    #[trigger] spec_inner_end(buf@, abs_start as int, false, j)
                        == spec_inner_end(orig, abs_start as int, true, j),
            decreases cnt - i,
        {
            proof {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, true, i as int);
                assert(0 <= spec_inner_end(orig, abs_start as int, true, i as int) <= payload_len);
            }
            let e = read_inner_end_contained(buf, abs_start as usize, true, i);
            let ghost prev_buf = buf@;
            write_inner_end_contained(buf, abs_start as usize, false, i, e);
            proof {
                lemma_le_u16_eq(buf@, prev_buf, abs_start as int);
                assert(e as int == spec_inner_end(orig, abs_start as int, true, i as int));
                assert forall|j: int| 0 <= j < i + 1 implies
                    #[trigger] spec_inner_end(buf@, abs_start as int, false, j)
                        == spec_inner_end(orig, abs_start as int, true, j)
                by {
                    if j < i {
                        lemma_spec_inner_end_eq(buf@, prev_buf, abs_start as int, false, j);
                    }
                };
            }
            i += 1;
        }
    }

    // 3. Shift [abs_start + old_dir .. list_len) left by dir_shrink into abs_start + new_dir.
    let ghost before_move = buf@;
    if dir_shrink > 0 && abs_start + old_dir < list_len {
        let _ = move_bytes(
            buf,
            Span { start: abs_start + old_dir, end: list_len },
            abs_start + new_dir,
        );
    }
    proof {
        lemma_le_u16_eq(buf@, before_move, abs_start as int);
    }

    // 4. Patch outer ends [chunk_idx .. outer_entries) by -dir_shrink.
    let ghost before_patch = buf@;
    if chunk_idx < outer_entries && dir_shrink > 0 {
        proof {
            assert forall|j: int| chunk_idx <= j < outer_entries implies
                dir_shrink as u64 <= #[trigger] spec_outer_end(buf@, j) <= total_chunks_len
            by {
                assert(spec_outer_cum(orig, j) <= u32::MAX);
                lemma_le_word_eq(buf@, orig, 8 + j * 8 + 4);
                assert(chunk_end_rel <= spec_outer_end(orig, j) <= total_chunks_len);
            };
        }
        patch_outer_ends_delta(
            buf,
            chunk_idx,
            outer_entries,
            0,
            dir_shrink as u64,
            Ghost(total_chunks_len),
        );
    }
    proof {
        lemma_le_u16_eq(buf@, before_patch, abs_start as int);
        if chunked_list_valid_relaxed_at(orig.subrange(0, list_len as int), max_chunk_items, chunk_idx as int) {
            lemma_le_word_eq(buf@, orig, 0);
            lemma_le_word_eq(buf@, orig, 4);
            assert(0 <= le_u16(orig, abs_start as int) < 65536) by { reveal(le_u16); };
            assert(le_u16(orig, abs_start as int) == 32768 + n as int);
            assert(le_u16(buf@, abs_start as int) == n as int);
            assert forall|k: int| 0 <= k < chunk_idx implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by {
                lemma_le_word_eq(buf@, orig, 8 + k * 8);
            };
            assert forall|k: int| 0 <= k < chunk_idx implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k)
            by {
                lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4);
            };
            assert forall|k: int| chunk_idx <= k < outer_entries implies
                #[trigger] spec_outer_cum(buf@, k) == spec_outer_cum(orig, k)
            by {
                lemma_le_word_eq(before_patch, orig, 8 + k * 8);
                if dir_shrink == 0 {
                    lemma_le_word_eq(buf@, orig, 8 + k * 8);
                }
            };
            assert forall|k: int| chunk_idx <= k < outer_entries implies
                #[trigger] spec_outer_end(buf@, k) == spec_outer_end(orig, k) - dir_shrink
            by {
                lemma_le_word_eq(before_patch, orig, 8 + k * 8 + 4);
                if dir_shrink == 0 {
                    lemma_le_word_eq(buf@, orig, 8 + k * 8 + 4);
                } else {
                    assert(spec_outer_cum(buf@, k) == spec_outer_cum(before_patch, k));
                }
            };
            assert forall|i: int| 0 <= i < n - 1 implies
                #[trigger] spec_inner_end(buf@, abs_start as int, false, i)
                    == spec_inner_end(orig, abs_start as int, true, i)
            by {
                lemma_spec_inner_end_eq(before_patch, before_move, abs_start as int, false, i);
                lemma_spec_inner_end_eq(buf@, before_patch, abs_start as int, false, i);
            };
            assert(buf@.subrange(chunks_base as int, abs_start as int)
                =~= orig.subrange(chunks_base as int, abs_start as int));
            assert(buf@.subrange(abs_start as int + new_dir as int, new_list_len as int)
                =~= orig.subrange(abs_start as int + old_dir as int, list_len as int));
            lemma_narrow_list_preserve(
                orig,
                buf@,
                list_len as int,
                new_list_len as int,
                max_chunk_items,
                chunk_idx as int,
                chunks_base as int,
                abs_start as int,
                rc.abs_end as int,
                rc.abs_end as int - dir_shrink as int,
                n as int,
            );
        }
    }

    Ok((new_list_len, dir_shrink))
}

/// Isolated field-level push helper so [`chunked_push_in_struct`] keeps a minimal SMT context.
#[inline(always)]
fn chunked_push_field_inner(
    field_buf: &mut [u8],
    old_field_len: u32,
    block_size: u16,
    item: &[u8],
) -> (res: Result<u32>)
    requires
        item.len() <= u32::MAX,
    ensures
        final(field_buf).len() == old(field_buf).len(),
        res.is_err() ==> final(field_buf)@ == old(field_buf)@,
        res.is_ok() ==> res.unwrap() as usize <= final(field_buf).len(),
{
    hide(chunked_list_valid);
    match reserve_push_item(field_buf, old_field_len, block_size, item.len() as u32) {
        Ok((new_field_len, slot)) => {
            if !item.is_empty() {
                let (_, s_tail) = field_buf.split_at_mut(slot.start as usize);
                let (dst, _) = s_tail.split_at_mut(item.len());
                encode_bytes(item, dst);
            }
            Ok(new_field_len)
        },
        Err(e) => Err(e),
    }
}

/// Appends one whole variable-length `item` into a top-level chunked collection field at
/// variable ordinal `ord` inside a struct account buffer (`fixed_base` includes the 16-byte header).
///
/// Uses Verus-verified `park_suffix` (`sol_memmove`) + [`reserve_push_item`] + `unpark_suffix`
/// + [`patch_dir_runs`]. Active bytes preserved on error; fixed prefix `[0 .. fixed_base)` untouched.
#[inline]
#[allow(clippy::too_many_arguments)]
#[verifier::spinoff_prover]
pub fn chunked_push_in_struct(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    block_size: u16,
    item: &[u8],
) -> (result: Result<u32>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => *final(used_len) == *old(used_len)
                && forall|i: int| 0 <= i < *old(used_len) as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i],
            Ok(next_used) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    if bytes.len() > u32::MAX as usize || item.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if (fixed_base as usize) > bytes.len() || *used_len < fixed_base || (*used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = *used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let cap = var.len() as u32;
    let field_span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let old_field_len = field_span.end - field_span.start;
    let spare = cap - var_used;
    let run_opt = match struct_anc_run(0, ord, var_count, var_used) {
        Ok(r) => r,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    if let Some(run) = run_opt {
        let runs = [run];
        if old_field_len > 0 {
            match preflight_dir_runs(var, &runs, -(old_field_len as i64), field_span.start, None) {
                Ok(()) => {},
                Err(e) => return Err(e.rebase(fixed_base)),
            }
        }
        if spare > 0 {
            match preflight_dir_runs(var, &runs, spare as i64, field_span.start, None) {
                Ok(()) => {},
                Err(e) => return Err(e.rebase(fixed_base)),
            }
        }
    }
    let ghost orig_var = var@;
    let parked = match park_suffix(var, field_span.end, var_used) {
        Ok(p) => p,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let ghost after_park = var@;
    let op_res = {
        let (_, tail) = var.split_at_mut(field_span.start as usize);
        let (field_buf, _) = tail.split_at_mut((old_field_len + spare) as usize);
        chunked_push_field_inner(field_buf, old_field_len, block_size, item)
    };
    match op_res {
        Ok(new_field_len) => {
            let new_field_end = field_span.start + new_field_len;
            let _ = unpark_suffix(var, parked, new_field_end);
            let delta: i64 = (new_field_len as i64) - (old_field_len as i64);
            if delta != 0 {
                if let Some(run) = run_opt {
                    let runs = [run];
                    let _ = patch_dir_runs(var, &runs, delta, field_span.start);
                }
            }
            let next_var_used = (var_used as i64 + delta) as u32;
            let next_used = fixed_base + next_var_used;
            *used_len = next_used;
            Ok(next_used)
        },
        Err(e) => {
            proof {
                assert(var@.subrange(0, field_span.end as int) =~= after_park.subrange(0, field_span.end as int));
                assert(var@.subrange(parked as int, cap as int) =~= after_park.subrange(parked as int, cap as int));
            }
            let _unpark_res = unpark_suffix(var, parked, field_span.end);
            proof {
                assert(_unpark_res.is_ok());
                assert forall|i: int| 0 <= i < var_used as int implies
                    #[trigger] var@[i] == orig_var[i]
                by {
                    if i < field_span.end as int {
                        assert(var@.subrange(0, field_span.end as int)[i] == orig_var.subrange(0, field_span.end as int)[i]);
                    } else {
                        let rel = i - field_span.end as int;
                        assert(var@.subrange(field_span.end as int, var_used as int)[rel]
                            == orig_var.subrange(field_span.end as int, var_used as int)[rel]);
                    }
                };
            }
            Err(e.rebase(fixed_base + field_span.start))
        },
    }
}

/// Replaces whole variable-length item `index` inside a top-level chunked collection field at
/// variable ordinal `ord` inside a struct account buffer. Active bytes preserved on error.
#[inline]
#[allow(clippy::too_many_arguments)]
#[verifier::spinoff_prover]
pub fn chunked_replace_in_struct(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    block_size: u16,
    index: u32,
    item: &[u8],
) -> (result: Result<u32>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => *final(used_len) == *old(used_len)
                && forall|i: int| 0 <= i < *old(used_len) as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i],
            Ok(next_used) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    hide(chunked_list_valid);
    if bytes.len() > u32::MAX as usize || item.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if (fixed_base as usize) > bytes.len() || *used_len < fixed_base || (*used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = *used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let cap = var.len() as u32;
    let field_span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let old_field_len = field_span.end - field_span.start;
    let loc = {
        let (_, tail) = var.split_at(field_span.start as usize);
        let (field_ro, _) = tail.split_at(old_field_len as usize);
        match lookup_item(field_ro, index, block_size) {
            Ok(l) => l,
            Err(e) => return Err(e.rebase(fixed_base + field_span.start)),
        }
    };
    let spare = cap - var_used;
    let run_opt = match struct_anc_run(0, ord, var_count, var_used) {
        Ok(r) => r,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    if let Some(run) = run_opt {
        let runs = [run];
        if old_field_len > 0 {
            match preflight_dir_runs(var, &runs, -(old_field_len as i64), field_span.start, None) {
                Ok(()) => {},
                Err(e) => return Err(e.rebase(fixed_base)),
            }
        }
        if spare > 0 {
            match preflight_dir_runs(var, &runs, spare as i64, field_span.start, None) {
                Ok(()) => {},
                Err(e) => return Err(e.rebase(fixed_base)),
            }
        }
    }
    let ghost orig_var = var@;
    let parked = match park_suffix(var, field_span.end, var_used) {
        Ok(p) => p,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let ghost after_park = var@;
    let op_res = {
        let (_, tail) = var.split_at_mut(field_span.start as usize);
        let (field_buf, _) = tail.split_at_mut((old_field_len + spare) as usize);
        match reserve_replace_chunk_item(
            field_buf,
            old_field_len,
            block_size,
            loc.chunk_idx,
            loc.item_in_chunk,
            item.len() as u32,
        ) {
            Ok((new_field_len, slot)) => {
                if !item.is_empty() {
                    let (_, s_tail) = field_buf.split_at_mut(slot.start as usize);
                    let (dst, _) = s_tail.split_at_mut(item.len());
                    encode_bytes(item, dst);
                }
                Ok(new_field_len)
            },
            Err(e) => Err(e),
        }
    };
    match op_res {
        Ok(new_field_len) => {
            let new_field_end = field_span.start + new_field_len;
            let _ = unpark_suffix(var, parked, new_field_end);
            let delta: i64 = (new_field_len as i64) - (old_field_len as i64);
            if delta != 0 {
                if let Some(run) = run_opt {
                    let runs = [run];
                    let _ = patch_dir_runs(var, &runs, delta, field_span.start);
                }
            }
            let next_var_used = (var_used as i64 + delta) as u32;
            let next_used = fixed_base + next_var_used;
            *used_len = next_used;
            Ok(next_used)
        },
        Err(e) => {
            proof {
                assert(var@.subrange(0, field_span.end as int) =~= after_park.subrange(0, field_span.end as int));
                assert(var@.subrange(parked as int, cap as int) =~= after_park.subrange(parked as int, cap as int));
            }
            let _unpark_res = unpark_suffix(var, parked, field_span.end);
            proof {
                assert(_unpark_res.is_ok());
                assert forall|i: int| 0 <= i < var_used as int implies
                    #[trigger] var@[i] == orig_var[i]
                by {
                    if i < field_span.end as int {
                        assert(var@.subrange(0, field_span.end as int)[i] == orig_var.subrange(0, field_span.end as int)[i]);
                    } else {
                        let rel = i - field_span.end as int;
                        assert(var@.subrange(field_span.end as int, var_used as int)[rel]
                            == orig_var.subrange(field_span.end as int, var_used as int)[rel]);
                    }
                };
            }
            Err(e.rebase(fixed_base + field_span.start))
        },
    }
}

/// Removes item `index` from a top-level chunked collection field at variable ordinal `ord`
/// inside a struct account buffer. Active bytes preserved on error.
#[inline]
#[allow(clippy::too_many_arguments)]
#[verifier::spinoff_prover]
pub fn chunked_remove_in_struct(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    block_size: u16,
    index: u32,
) -> (result: Result<u32>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => *final(used_len) == *old(used_len)
                && forall|i: int| 0 <= i < *old(used_len) as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i],
            Ok(next_used) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if (fixed_base as usize) > bytes.len() || *used_len < fixed_base || (*used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = *used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let field_span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let old_field_len = field_span.end - field_span.start;
    let run_opt = match struct_anc_run(0, ord, var_count, var_used) {
        Ok(r) => r,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    if old_field_len > 0 {
        if let Some(run) = run_opt {
            let runs = [run];
            match preflight_dir_runs(var, &runs, -(old_field_len as i64), field_span.start, None) {
                Ok(()) => {},
                Err(e) => return Err(e.rebase(fixed_base)),
            }
        }
    }
    let new_field_len = {
        let (_, tail) = var.split_at_mut(field_span.start as usize);
        let (field_buf, _) = tail.split_at_mut(old_field_len as usize);
        match remove_item(field_buf, old_field_len, index, block_size) {
            Ok(n) => n,
            Err(e) => return Err(e.rebase(fixed_base + field_span.start)),
        }
    };
    if new_field_len < old_field_len {
        let shrink = old_field_len - new_field_len;
        if field_span.end < var_used {
            let _ = move_bytes(
                var,
                Span { start: field_span.end, end: var_used },
                field_span.start + new_field_len,
            );
        }
        if let Some(run) = run_opt {
            let runs = [run];
            let _ = patch_dir_runs(var, &runs, -(shrink as i64), field_span.start);
        }
        let next_var_used = var_used - shrink;
        let next_used = fixed_base + next_var_used;
        *used_len = next_used;
        Ok(next_used)
    } else {
        Ok(*used_len)
    }
}

}
