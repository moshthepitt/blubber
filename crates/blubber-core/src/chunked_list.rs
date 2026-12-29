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
    write_u16, Span,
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
                0 <= #[trigger] spec_inner_end(buf@, abs_start as int, false, j) <= split_payload_off,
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
            by {
                lemma_spec_inner_end_eq(buf@, pre, abs_start as int, false, j);
            };
        }
        i += 1;
    }
}

/// Rewrites and compacts right inner ends (`left_n..n - 1`) in place at `old_r_start`,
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
            && !(abs_start + 2 + left_n * (if old_wide { 4int } else { 2int })
                <= p < abs_start + spec_chunk_dir_bytes(n as int, old_wide))
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
        inner_ends_bounded(
            final(buf)@,
            abs_start as int + left_n * (if old_wide { 4int } else { 2int }),
            right_n as int,
            right_wide,
            old_payload_len as int - split_payload_off as int,
        ),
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
                    <= old_payload_len - split_payload_off,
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
        forall|j: int| start_k <= j < end_k ==> {
            let cum = #[trigger] spec_outer_cum(final(buf)@, j);
            let end = spec_outer_end(final(buf)@, j);
            &&& cum == spec_outer_cum(old(buf)@, j)
            &&& end == spec_outer_end(old(buf)@, j) + add_val - sub_val
        },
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
            forall|j: int| start_k <= j < k ==> {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                &&& cum == spec_outer_cum(orig, j)
                &&& end == spec_outer_end(orig, j) + add_val - sub_val
            },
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
            assert forall|j: int| start_k <= j < (k as int + 1) implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                &&& cum == spec_outer_cum(orig, j)
                &&& end == spec_outer_end(orig, j) + add_val - sub_val
            } by {
                lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                if j < k {
                    assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j));
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                } else {
                    lemma_le_word_eq(prev_buf, orig, 8 + j * 8);
                    assert(spec_outer_cum(buf@, j) == spec_outer_cum(prev_buf, j));
                    assert(spec_outer_cum(prev_buf, j) == spec_outer_cum(orig, j));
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
                cum <= max_old_cum && end <= max_old_end
            },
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
        if add_end > 0 {
            write_directory_word(buf, off + 4, old_end + add_end);
        }
        proof {
            assert forall|j: int| (k as int + 1) <= j < end_k implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum <= max_old_cum && end <= max_old_end
            } by {
                lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                assert(spec_outer_cum(prev_buf, j) <= max_old_cum);
                assert(spec_outer_end(prev_buf, j) <= max_old_end);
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
        forall|j: int| #![trigger spec_outer_cum(dst_buf, j)] #![trigger spec_outer_end(dst_buf, j)]
            (chunk_idx as int + 1) <= j < chunk_count as int ==> {
                &&& spec_outer_cum(dst_buf, j) == spec_outer_cum(src_buf, j - 1)
                &&& spec_outer_end(dst_buf, j) == spec_outer_end(src_buf, j - 1)
            },
{
    let r1 = 8 + (chunk_idx as int) * 8;
    assert forall|j: int| #![trigger spec_outer_cum(dst_buf, j)] #![trigger spec_outer_end(dst_buf, j)]
        (chunk_idx as int + 1) <= j < chunk_count as int implies {
        &&& spec_outer_cum(dst_buf, j) == spec_outer_cum(src_buf, j - 1)
        &&& spec_outer_end(dst_buf, j) == spec_outer_end(src_buf, j - 1)
    } by {
        let cpos = 8 + j * 8;
        let epos = cpos + 4;
        assert(r1 + 8 <= cpos && epos + 4 <= r1 + 8 + b1_len as int);
        assert(dst_buf[cpos] == src_buf[cpos - 8]);
        assert(dst_buf[cpos + 1] == src_buf[cpos - 7]);
        assert(dst_buf[cpos + 2] == src_buf[cpos - 6]);
        assert(dst_buf[cpos + 3] == src_buf[cpos - 5]);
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
        forall|j: int| #![trigger spec_outer_cum(final(buf)@, j)] #![trigger spec_outer_end(final(buf)@, j)]
            (chunk_idx as int + 1) <= j < _chunk_count as int ==> {
                &&& spec_outer_cum(final(buf)@, j) == spec_outer_cum(old(buf)@, j - 1)
                &&& spec_outer_end(final(buf)@, j) == spec_outer_end(old(buf)@, j - 1)
            },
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
        assert forall|j: int| #![trigger spec_outer_cum(buf@, j)] #![trigger spec_outer_end(buf@, j)]
            (chunk_idx as int + 1) <= j < _chunk_count as int implies {
            &&& spec_outer_cum(buf@, j) == spec_outer_cum(orig, j - 1)
            &&& spec_outer_end(buf@, j) == spec_outer_end(orig, j - 1)
        } by {
            lemma_le_word_eq(pre_move, orig, 8 + (j - 1) * 8);
            lemma_le_word_eq(pre_move, orig, 8 + (j - 1) * 8 + 4);
        };
    }
}

/// Executes the infallible in-place mutation phase of chunk splitting during [`reserve_insert_item_at`].
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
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
{
    hide(le_word);
    hide(le_u16);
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
    let new_combined_u64 = (new_left_chunk_len as u64) + (new_right_chunk_len as u64);
    let ghost old_total_chunks_len: u32 = (used_len - old_chunks_base) as u32;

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

    let new_left_start = abs_start + 8;
    let new_right_start = new_left_start + new_left_chunk_len;
    let _ = write_u16(buf, new_left_start, encode_chunk_hdr(left_n, left_wide));
    let _ = write_u16(buf, new_right_start, encode_chunk_hdr(right_n, right_wide));
    let new_chunk_count = chunk_count + 1;
    let new_outer_entries = new_chunk_count - 1;
    write_directory_word(buf, 4, new_chunk_count);

    let new_left_cum = prev_cum + (left_n as u32);
    let new_left_end_rel = old_chunk_start_rel + new_left_chunk_len;
    write_directory_word(buf, (8 + chunk_idx * 8) as usize, new_left_cum);
    let ghost after_cum_write = buf@;
    write_directory_word(buf, (8 + chunk_idx * 8 + 4) as usize, new_left_end_rel);
    let ghost pre_patch = buf@;
    proof {
        lemma_le_word_eq(pre_patch, after_cum_write, 8 + (chunk_idx as int) * 8);
        assert(spec_outer_cum(pre_patch, chunk_idx as int) == new_left_cum as int);
        assert(spec_outer_end(pre_patch, chunk_idx as int) == new_left_end_rel as int);
    }

    if chunk_idx + 1 < new_outer_entries {
        proof {
            assert(old_chunk_len <= old_chunk_start_rel + old_dir_bytes + old_payload_len);
            assert forall|j: int| #![trigger spec_outer_cum(buf@, j)] #![trigger spec_outer_end(buf@, j)]
                (chunk_idx as int + 1) <= j < new_outer_entries as int implies {
                let cum = spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum <= max_cum && (old_chunk_len as u64) <= end <= old_total_chunks_len
            } by {
                lemma_le_word_eq(buf@, post_move, 8 + j * 8);
                lemma_le_word_eq(buf@, post_move, 8 + j * 8 + 4);
                assert(spec_outer_cum(post_move, j) == spec_outer_cum(orig, j - 1));
                assert(spec_outer_end(post_move, j) == spec_outer_end(orig, j - 1));
                assert(spec_outer_cum(orig, j - 1) <= max_cum);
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
        assert forall|j: int| 0 <= j < left_n - 1 implies
            0 <= #[trigger] spec_inner_end(buf@, new_left_start as int, left_wide, j) <= left_payload_len
        by {
            assert(8 + new_outer_entries * 8 <= new_left_start);
            lemma_spec_inner_end_eq(buf@, post_move, new_left_start as int, left_wide, j);
            assert(0 <= spec_inner_end(post_move, new_left_start as int, left_wide, j) <= left_payload_len);
        };
        assert forall|j: int| 0 <= j < right_n - 1 implies
            0 <= #[trigger] spec_inner_end(buf@, new_right_start as int, right_wide, j) <= right_payload_len
        by {
            assert(8 + new_outer_entries * 8 <= new_right_start);
            lemma_spec_inner_end_eq(buf@, post_move, new_right_start as int, right_wide, j);
            assert(0 <= spec_inner_end(post_move, new_right_start as int, right_wide, j) <= right_payload_len);
        };
        assert forall|k: int| chunk_idx as int <= k < chunk_count as int implies {
            let cum = #[trigger] spec_outer_cum(buf@, k);
            let end = spec_outer_end(buf@, k);
            cum <= max_cum && end <= new_used_len - (old_chunks_base + 8)
        } by {
            if k == chunk_idx as int {
                lemma_le_word_eq(buf@, pre_patch, 8 + k * 8);
                lemma_le_word_eq(buf@, pre_patch, 8 + k * 8 + 4);
            } else {
                assert(spec_outer_cum(buf@, k) == spec_outer_cum(pre_patch, k));
                assert(spec_outer_cum(pre_patch, k) <= max_cum);
                assert(spec_outer_end(pre_patch, k) <= old_total_chunks_len);
            }
        };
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
) -> (slot: Span)
    requires
        count < u32::MAX,
        chunk_count >= 1,
        cidx < chunk_count,
        chunks_base as int == 8 + (chunk_count as int - 1) * 8,
        chunks_base <= abs_start,
        1 <= n < CHUNK_COUNT_MASK,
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
{
    hide(le_word);
    hide(le_u16);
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
            old_dir as int == spec_chunk_dir_bytes(n as int, old_wide),
            new_dir as int == spec_chunk_dir_bytes(n as int + 1, new_wide),
            forall|p: int| 0 <= p < abs_start ==> #[trigger] buf@[p] == orig[p],
            forall|j: int| 0 <= j < n - 1 ==>
                0 <= #[trigger] spec_inner_end(orig, abs_start as int, old_wide, j) <= old_payload_len,
            forall|j: int| 0 <= j < rem && j < n - 1 ==>
                #[trigger] spec_inner_end(buf@, abs_start as int, old_wide, j)
                    == spec_inner_end(orig, abs_start as int, old_wide, j),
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
        }
    }

    // Write updated chunk header, patch trailing outer entries, and increment `count`.
    let _ = write_u16(buf, abs_start, encode_chunk_hdr(new_n, new_wide));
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
    write_directory_word(buf, 0, count + 1);
    let slot_start = abs_start + new_dir + prefix_len;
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
                && span.end - span.start == item_len,
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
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
        let wide = item_len > NARROW_PAYLOAD_LIMIT;
        write_directory_word(buf, 0, 1);
        write_directory_word(buf, 4, 1);
        let _ = write_u16(buf, 8, encode_chunk_hdr(1, wide));
        return Ok((new_used_len, Span { start: 10, end: new_used_len }));
    }

    // Non-empty list.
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
        );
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
    // Write new outer entry for the previously-last chunk at `8 + last_idx * 8`.
    let outer_off = 8 + (last_idx as usize) * 8;
    write_directory_word(buf, outer_off, count);
    write_directory_word(buf, outer_off + 4, total_chunks_len);
    // Write new 1-item tail chunk header at `used_len + 8`.
    let new_chunk_start = used_len + 8;
    let wide = item_len > NARROW_PAYLOAD_LIMIT;
    let _ = write_u16(buf, new_chunk_start, encode_chunk_hdr(1, wide));
    // Update header `count` and `chunk_count`.
    write_directory_word(buf, 0, count + 1);
    write_directory_word(buf, 4, chunk_count + 1);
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
        forall|p: int| 0 <= p < abs_start ==> #[trigger] final(buf)@[p] == old(buf)@[p],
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
            forall|p: int| 0 <= p < abs_start ==> #[trigger] buf@[p] == orig[p],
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
        write_inner_end_contained(buf, abs_start as usize, false, i, adj);
        i += 1;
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
        forall|p: int| 0 <= p < abs_start ==> #[trigger] final(buf)@[p] == old(buf)@[p],
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    let cnt = n - 1;
    if local >= cnt {
        return;
    }
    let ghost orig = buf@;
    let rem_cnt = (cnt - local) as usize;
    if wide {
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
                write_directory_word(window, off, e + grow);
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
                write_directory_word(window, off, e - shrink);
                off += 4;
                proof { k = k + 1; }
            }
        }
    } else {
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
                write_contained_u16(window, off, e + grow);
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
                write_contained_u16(window, off, e - shrink);
                off += 2;
                proof { k = k + 1; }
            }
        }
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
        if prefix_len > 0 {
            let _ = move_bytes(buf, Span { start: m1_src, end: m1_src + prefix_len }, m1_dst);
        }
        let _ = move_bytes(buf, Span { start: m2_src, end: used_len }, m2_dst);
    } else {
        let _ = move_bytes(buf, Span { start: m2_src, end: used_len }, m2_dst);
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
                && span.end - span.start == new_item_len,
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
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
    let ghost orig = buf@;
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

    // Write updated chunk header.
    let _ = write_u16(buf, abs_start, encode_chunk_hdr(n, new_wide));

    // Patch outer directory `end` entries for `k in chunk_idx .. outer_entries`.
    if chunk_idx < outer_entries {
        proof {
            assert(old_chunk_len <= chunk_end_rel);
            assert forall|j: int| chunk_idx <= j < outer_entries implies
                (old_chunk_len as u64) <= #[trigger] spec_outer_end(buf@, j) <= total_chunks_len
            by {
                assert(spec_outer_cum(orig, j) >= 0);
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
    Ok((new_used_len, Span { start: slot_start, end: slot_start + new_item_len }))
}

/// Case 4a helper for [`reserve_insert_item_at`]: inserts a new 1-item chunk at `insert_pos`
/// when `block_size == 1` (`n == 1`) and not appending at the very tail.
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
) -> (result: Result<(u32, Span)>)
    requires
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
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok((new_used, span)) =>
                new_used as usize <= final(buf).len()
                && span.start <= span.end
                && span.end <= new_used
                && span.end - span.start == item_len,
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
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
    write_directory_word(buf, outer_ins_off as usize, insert_prev_cum + 1);
    write_directory_word(buf, (outer_ins_off + 4) as usize, insert_rel_start + new_chunk_len);
    let new_chunk_start = abs_insert + 8;
    let _ = write_u16(
        buf,
        new_chunk_start,
        encode_chunk_hdr(1, item_len > NARROW_PAYLOAD_LIMIT),
    );
    if insert_pos < outer_entries {
        proof {
            assert forall|j: int| (insert_pos as int + 1) <= j < chunk_count as int implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum <= count && end <= total_chunks_len
            } by {
                let cpos = 8 + j * 8;
                let epos = cpos + 4;
                assert(outer_ins_off + 8 <= cpos && epos + 4 <= abs_insert + 8);
                assert(buf@[cpos] == after_moves[cpos] && after_moves[cpos] == orig[cpos - 8]);
                assert(buf@[cpos + 1] == after_moves[cpos + 1] && after_moves[cpos + 1] == orig[cpos - 7]);
                assert(buf@[cpos + 2] == after_moves[cpos + 2] && after_moves[cpos + 2] == orig[cpos - 6]);
                assert(buf@[cpos + 3] == after_moves[cpos + 3] && after_moves[cpos + 3] == orig[cpos - 5]);
                assert(buf@[epos] == after_moves[epos] && after_moves[epos] == orig[epos - 8]);
                assert(buf@[epos + 1] == after_moves[epos + 1] && after_moves[epos + 1] == orig[epos - 7]);
                assert(buf@[epos + 2] == after_moves[epos + 2] && after_moves[epos + 2] == orig[epos - 6]);
                assert(buf@[epos + 3] == after_moves[epos + 3] && after_moves[epos + 3] == orig[epos - 5]);
                reveal(le_word);
                assert(spec_outer_cum(buf@, j) == spec_outer_cum(orig, j - 1));
                assert(spec_outer_end(buf@, j) == spec_outer_end(orig, j - 1));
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
    write_directory_word(buf, 0, count + 1);
    write_directory_word(buf, 4, chunk_count + 1);
    let slot_start = new_chunk_start + 2;
    Ok((new_used_len, Span { start: slot_start, end: slot_start + item_len }))
}

/// Case 4b helper for [`reserve_insert_item_at`]: preflights total capacity for BOTH split and
/// insert, splits full chunk `chunk_idx`, then inserts into the appropriate half.
#[inline(always)]
#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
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
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        match result {
            Ok((new_used, span)) =>
                new_used as usize <= final(buf).len()
                && span.start <= span.end
                && span.end <= new_used
                && span.end - span.start == item_len,
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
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

    proof {
        assert(chunk_start_rel + old_dir + old_payload_len == chunk_end_rel);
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
        )
    };
    Ok((final_used_len, slot))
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
                && span.end - span.start == item_len,
            Err(_) => true,
        },
{
    hide(le_word);
    hide(le_u16);
    if block_size == 0 || block_size > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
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
        return reserve_push_item(buf, used_len, block_size, item_len);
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
        );
        return Ok((new_used_len, slot));
    }

    // Case 3: Full tail chunk (`n == block_size`) at end (`chunk_idx == outer_entries && local_idx == n`).
    if chunk_idx == rc.outer_entries && local_idx == rc.n {
        return reserve_push_item(buf, used_len, block_size, item_len);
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
        return reserve_insert_solo_chunk(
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
        );
    }

    // Case 4b: Full interior chunk (`n == block_size >= 2`).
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
        result.is_ok() ==> result.unwrap() as usize <= final(buf).len(),
{
    hide(le_word);
    hide(le_u16);
    let rc = match resolve_chunk(buf, used_len, block_size, chunk_idx) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let count = rc.count;
    let chunk_count = rc.chunk_count;
    let outer_entries = rc.outer_entries;
    let ghost chunks_base: u32 = rc.chunks_base;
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
        write_directory_word(buf, 0, 0);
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
        let drop_outer_idx = if chunk_idx < outer_entries { chunk_idx } else { outer_entries - 1 };
        let new_used_len = used_len - 8 - old_chunk_len;

        // Patch subsequent outer entries `(chunk_idx + 1 .. outer_entries)` before shifting left.
        if chunk_idx < outer_entries {
            let mut k = chunk_idx + 1;
            while k < outer_entries
                invariant
                    chunk_idx + 1 <= k <= outer_entries,
                    8 + (outer_entries as int) * 8 <= buf.len(),
                    buf.len() == old(buf).len(),
                    old_chunk_len <= chunk_end_rel,
                    forall|j: int| k <= j < outer_entries ==> {
                        let cum = #[trigger] spec_outer_cum(buf@, j);
                        let end = spec_outer_end(buf@, j);
                        cum >= 1 && chunk_end_rel <= end <= total_chunks_len
                    },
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
                write_directory_word(buf, off + 4, old_end - old_chunk_len);
                proof {
                    assert forall|j: int| (k as int + 1) <= j < outer_entries implies {
                        let cum = #[trigger] spec_outer_cum(buf@, j);
                        let end = spec_outer_end(buf@, j);
                        cum >= 1 && chunk_end_rel <= end <= total_chunks_len
                    } by {
                        lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                        lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                        assert(spec_outer_cum(prev_buf, j) >= 1);
                        assert(chunk_end_rel <= spec_outer_end(prev_buf, j) <= total_chunks_len);
                    };
                }
                k += 1;
            }
        }

        // Shift outer entries after `drop_outer_idx` + chunks before `chunk_idx` left by -8.
        let shift1_src = 8 + (drop_outer_idx + 1) * 8;
        let shift1_dst = 8 + drop_outer_idx * 8;
        if shift1_src < abs_start {
            let _ = move_bytes(buf, Span { start: shift1_src, end: abs_start }, shift1_dst);
        }
        // Shift trailing chunks `[abs_end .. used_len]` left to `abs_start - 8`.
        if abs_end < used_len {
            let _ = move_bytes(buf, Span { start: abs_end, end: used_len }, abs_start - 8);
        }

        write_directory_word(buf, 0, count - 1);
        write_directory_word(buf, 4, chunk_count - 1);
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
    let item_abs_end = abs_start + old_dir + item_end_rel;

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

    let ghost orig = buf@;

    // Rewrite inner directory forwards in-place (`new_dir < old_dir` and `new_w <= old_w`!).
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
        decreases new_inner_count - i,
    {
        let val = if i < local_idx {
            proof {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, old_wide, i as int);
                lemma_inner_end_le_item_start(
                    orig,
                    abs_start as int,
                    n as int,
                    old_wide,
                    old_payload_len as int,
                    local_idx as int,
                    i as int,
                    prefix_len as int,
                );
            }
            read_inner_end_contained(buf, abs_start as usize, old_wide, i)
        } else {
            let src_idx = i + 1;
            proof {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, old_wide, src_idx as int);
                lemma_inner_end_ge_item_end(
                    orig,
                    abs_start as int,
                    n as int,
                    old_wide,
                    old_payload_len as int,
                    local_idx as int,
                    src_idx as int,
                    item_end_rel as int,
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
        write_inner_end_contained(buf, abs_start as usize, new_wide, i, val);
        i += 1;
    }

    // Move chunk payload prefix left, then chunk payload suffix + trailing chunks left.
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

    // Write updated chunk header, patch outer directory entries, and decrement count.
    let _ = write_u16(buf, abs_start, encode_chunk_hdr(new_n, new_wide));
    if chunk_idx < outer_entries {
        proof {
            assert forall|j: int| chunk_idx <= j < outer_entries implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum >= 1 && chunk_end_rel <= end <= total_chunks_len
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
                forall|j: int| k <= j < outer_entries ==> {
                    let cum = #[trigger] spec_outer_cum(buf@, j);
                    let end = spec_outer_end(buf@, j);
                    cum >= 1 && chunk_end_rel <= end <= total_chunks_len
                },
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
            write_directory_word(buf, off + 4, old_end - delta);
            proof {
                assert forall|j: int| (k as int + 1) <= j < outer_entries implies {
                    let cum = #[trigger] spec_outer_cum(buf@, j);
                    let end = spec_outer_end(buf@, j);
                    cum >= 1 && chunk_end_rel <= end <= total_chunks_len
                } by {
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8);
                    lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                    assert(spec_outer_cum(prev_buf, j) >= 1);
                    assert(chunk_end_rel <= spec_outer_end(prev_buf, j) <= total_chunks_len);
                };
            }
            k += 1;
        }
    }
    write_directory_word(buf, 0, count - 1);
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
        result.is_ok() ==> result.unwrap() as usize <= final(buf).len(),
{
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
                &&& new_used as usize <= final(buf).len()
                &&& new_used as int == used_len as int + dir_growth as int
                &&& 0 <= abs_start && abs_start + 2 <= new_used
                &&& le_u16(final(buf)@, abs_start) >= 32768
                &&& le_u16(final(buf)@, abs_start) % 32768 == le_u16(old(buf)@, abs_start) % 32768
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
    if n > 1 {
        let mut rem: u16 = n - 1;
        while rem > 0
            invariant
                rem <= n - 1,
                2 <= n <= CHUNK_COUNT_MASK,
                chunks_base <= abs_start,
                abs_start + new_dir + payload_len <= new_used_len <= buf.len(),
                buf.len() == orig.len(),
                new_dir as int == spec_chunk_dir_bytes(n as int, true),
                forall|p: int| 0 <= p < abs_start ==> #[trigger] buf@[p] == orig[p],
            decreases rem,
        {
            rem -= 1;
            let e = read_inner_end_contained(buf, abs_start as usize, false, rem);
            write_inner_end_contained(buf, abs_start as usize, true, rem, e);
        }
    }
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
    }

    Ok((new_list_len, dir_shrink))
}

}
