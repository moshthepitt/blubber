//! Blubber binary format blocked variable list (`ChunkedList<B=32>`) primitives.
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
use crate::words::le_word;
use crate::words::{
    read_contained_u16, read_contained_word, read_u32, write_directory_word, write_u16, Span,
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

/// Resolved wire coordinates for an item inside a `ChunkedList`.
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

/// Structural validity of outer chunk slot `c` inside a non-empty `ChunkedList`.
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

/// Structural validity of a `ChunkedList` byte region.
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

/// Structural + UTF-8 validity for a `ChunkedList<Str>` region: structurally valid and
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
        let _ = write_u16(bytes, (chunk_start + 2 + (idx as usize) * 2) as u32, value as u16);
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
    let mut prev: u32 = 0;
    let mut i: u16 = 0;
    while i < inner_count
        invariant
            0 <= i <= inner_count,
            inner_count == n - 1,
            1 <= n <= CHUNK_COUNT_MASK,
            chunk_start as int + spec_chunk_dir_bytes(n as int, wide) + payload_len as int <= bytes.len(),
            chunk_start as int + spec_chunk_dir_bytes(n as int, wide) + payload_len as int <= u32::MAX,
            prev <= payload_len,
            i > 0 ==> prev as int == spec_inner_end(bytes@, chunk_start as int, wide, i as int - 1),
            i == 0 ==> prev == 0,
            forall|j: int| 0 <= j < i ==> {
                let cur = #[trigger] spec_inner_end(bytes@, chunk_start as int, wide, j);
                &&& 0 <= cur <= payload_len
                &&& (j == 0 || spec_inner_end(bytes@, chunk_start as int, wide, j - 1) <= cur)
            },
        decreases inner_count - i,
    {
        let cur = read_inner_end_contained(bytes, chunk_start as usize, wide, i);
        if cur < prev || cur > payload_len {
            let elem_w: u32 = if wide { 4 } else { 2 };
            let err_off = chunk_start + 2 + (i as u32) * elem_w;
            proof {
                assert(!(0 <= spec_inner_end(bytes@, chunk_start as int, wide, i as int) <= payload_len
                    && (i == 0 || spec_inner_end(bytes@, chunk_start as int, wide, i as int - 1)
                        <= spec_inner_end(bytes@, chunk_start as int, wide, i as int))));
            }
            return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
        }
        prev = cur;
        i += 1;
    }
    Ok(())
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
    no_unwind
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
    no_unwind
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

/// Validates the complete wire structure of a `ChunkedList` region.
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

/// Validates a `ChunkedList<Str>` region by checking complete list structure and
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

/// Returns the byte span of chunk `chunk_idx` inside a `ChunkedList` region.
#[inline(never)]
pub fn chunk_span(bytes: &[u8], chunk_idx: u32) -> (result: Result<Span>)
    ensures
        match result {
            Ok(span) => span.start < span.end && span.end <= bytes@.len(),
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
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let chunk_count = match read_u32(bytes, 4) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if chunk_count == 0 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    if chunk_idx >= chunk_count {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let chunks_base = match checked_chunks_base(chunk_count, len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let outer_entries = chunk_count - 1;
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
    Ok(Span {
        start: chunks_base + rel_start,
        end: chunks_base + rel_end,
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
/// `min_end <= end <= total_chunks_len` (and optionally `cum >= min_cum`).
#[inline(always)]
fn check_outer_suffix(
    buf: &[u8],
    start_k: u32,
    outer_entries: u32,
    min_end: u32,
    total_chunks_len: u32,
    min_cum: u32,
) -> (res: Result<()>)
    requires
        start_k <= outer_entries,
        8 + (outer_entries as int) * 8 <= buf.len(),
        min_end <= total_chunks_len,
    ensures
        res.is_ok() ==> forall|k: int| start_k <= k < outer_entries ==> {
            let cum = #[trigger] spec_outer_cum(buf@, k);
            let end = spec_outer_end(buf@, k);
            cum >= min_cum && min_end <= end <= total_chunks_len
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
                cum >= min_cum && min_end <= end <= total_chunks_len
            },
        decreases outer_entries - k,
    {
        let off = 8 + (k as usize) * 8;
        let cum = read_contained_word(buf, off);
        let end = read_contained_word(buf, off + 4);
        if cum < min_cum || end < min_end || end > total_chunks_len {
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
        decreases cnt - i,
    {
        proof {
            assert(abs_start + 2 + i * 2 <= abs_start + 2 + i * 4);
            assert(le_word(buf@, abs_start as int + 2 + i as int * 4)
                == le_word(orig, abs_start as int + 2 + i as int * 4));
            assert(spec_inner_end(orig, abs_start as int, true, i as int) <= split_payload_off);
        }
        let e = read_inner_end_contained(buf, abs_start as usize, true, i);
        write_inner_end_contained(buf, abs_start as usize, false, i, e);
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
        decreases cnt - i,
    {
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
            let _ = write_u16(buf, old_r_start + (i as u32) * 2, rel_e as u16);
        }
        i += 1;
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
            forall|j: int| k <= j < end_k ==> {
                let oe = #[trigger] spec_outer_end(buf@, j);
                oe == spec_outer_end(orig, j) && sub_val <= oe <= max_old_end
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
            assert forall|j: int| (k as int + 1) <= j < end_k implies {
                let oe = #[trigger] spec_outer_end(buf@, j);
                oe == spec_outer_end(orig, j) && sub_val <= oe <= max_old_end
            } by {
                lemma_le_word_eq(buf@, prev_buf, 8 + j * 8 + 4);
                assert(spec_outer_end(prev_buf, j) == spec_outer_end(orig, j));
                assert(sub_val <= spec_outer_end(prev_buf, j) <= max_old_end);
            };
        }
        k += 1;
    }
}

/// Executes the infallible in-place mutation phase of [`split_chunk_in_place`].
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
        prev_cum as int + (n / 2) as int <= u32::MAX,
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
        forall|k: int| chunk_idx as int <= k < (chunk_count as int - 1) ==>
            (old_chunk_start_rel + old_dir_bytes + old_payload_len) <= #[trigger] spec_outer_end(old(buf)@, k)
                <= used_len - old_chunks_base,
    ensures
        final(buf).len() == old(buf).len(),
    no_unwind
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
    }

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
    }

    move_4_ordered_blocks(
        buf,
        [r1_start, old_r_start, old_r_start + left_payload_len, b4_start],
        [r1_start + 8, new_left_payload_start, new_right_start + 2, new_right_payload_start],
        [b1_len, left_payload_len, right_dir_entries_bytes, b4_len],
    );

    let ghost post_move = buf@;
    let _ = write_u16(buf, new_left_start, encode_chunk_hdr(left_n, left_wide));
    let _ = write_u16(buf, new_right_start, encode_chunk_hdr(right_n, right_wide));
    let new_chunk_count = chunk_count + 1;
    let new_outer_entries = new_chunk_count - 1;
    write_directory_word(buf, 4, new_chunk_count);

    let new_left_cum = prev_cum + (left_n as u32);
    let new_left_end_rel = old_chunk_start_rel + new_left_chunk_len;
    write_directory_word(buf, (8 + chunk_idx * 8) as usize, new_left_cum);
    write_directory_word(buf, (8 + chunk_idx * 8 + 4) as usize, new_left_end_rel);

    if chunk_idx + 1 < new_outer_entries {
        proof {
            assert(old_chunk_len <= old_chunk_start_rel + old_dir_bytes + old_payload_len);
            assert forall|j: int| (chunk_idx as int + 1) <= j < new_outer_entries as int
                implies (old_chunk_len as u64) <= #[trigger] spec_outer_end(buf@, j) <= old_total_chunks_len
            by {
                let pos = 8 + j * 8 + 4;
                assert(r1_start + 8 <= pos && pos + 4 <= r1_start + 8 + b1_len);
                assert(pos + 4 <= new_left_start);
                assert(pos >= 8 + chunk_idx * 8 + 8);
                assert(buf@[pos] == post_move[pos] && post_move[pos] == pre_move[pos - 8] && pre_move[pos - 8] == orig[pos - 8]);
                assert(buf@[pos + 1] == post_move[pos + 1] && post_move[pos + 1] == pre_move[pos - 7] && pre_move[pos - 7] == orig[pos - 7]);
                assert(buf@[pos + 2] == post_move[pos + 2] && post_move[pos + 2] == pre_move[pos - 6] && pre_move[pos - 6] == orig[pos - 6]);
                assert(buf@[pos + 3] == post_move[pos + 3] && post_move[pos + 3] == pre_move[pos - 5] && pre_move[pos - 5] == orig[pos - 5]);
                reveal(le_word);
                assert(spec_outer_end(buf@, j) == spec_outer_end(orig, j - 1));
                assert((old_chunk_start_rel + old_dir_bytes + old_payload_len) <= spec_outer_end(orig, j - 1) <= old_total_chunks_len);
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
}

/// Splits chunk `chunk_idx` (which must hold `n >= 2` items) into two chunks of
/// `left_n = n / 2` and `right_n = n - left_n` items completely in-place.
///
/// Supports all 5 canonical width transitions (`u16 -> (u16, u16)`, `u32 -> (u16, u16)`,
/// `u32 -> (u32, u16)`, `u32 -> (u16, u32)`, `u32 -> (u32, u32)`).
/// Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
#[verifier::spinoff_prover]
pub fn split_chunk_in_place(
    buf: &mut [u8],
    used_len: u32,
    chunk_idx: u32,
    max_chunk_items: u16,
) -> (result: Result<u32>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        result.is_ok() ==> result.unwrap() as usize <= final(buf).len(),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    if max_chunk_items == 0 || max_chunk_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    if used_len < 8 {
        return Err(Error::new(ErrorKind::Truncated, used_len));
    }
    let count = read_contained_word(buf, 0);
    let chunk_count = read_contained_word(buf, 4);
    if count == 0 || chunk_count == 0 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    if chunk_count == u32::MAX {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 4));
    }
    if chunk_idx >= chunk_count {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let old_chunks_base = match checked_chunks_base(chunk_count, used_len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let old_outer_entries = chunk_count - 1;
    let old_total_chunks_len = used_len - old_chunks_base;

    let (prev_cum, old_chunk_start_rel) = if chunk_idx == 0 {
        (0u32, 0u32)
    } else {
        let p = 8 + ((chunk_idx - 1) as usize) * 8;
        (read_contained_word(buf, p), read_contained_word(buf, p + 4))
    };
    let (cur_cum, old_chunk_end_rel) = if chunk_idx == old_outer_entries {
        (count, old_total_chunks_len)
    } else {
        let p = 8 + (chunk_idx as usize) * 8;
        (read_contained_word(buf, p), read_contained_word(buf, p + 4))
    };

    if old_chunk_start_rel >= old_chunk_end_rel || old_chunk_end_rel > old_total_chunks_len || cur_cum <= prev_cum {
        let err_off = if chunk_idx < old_outer_entries { 8 + chunk_idx * 8 } else { old_chunks_base };
        return Err(Error::new(ErrorKind::InvalidBoundary, err_off));
    }

    let abs_start = old_chunks_base + old_chunk_start_rel;
    let abs_end = old_chunks_base + old_chunk_end_rel;
    let (n, old_wide, old_dir_bytes, old_payload_len) =
        match parse_chunk_header(buf, abs_start, abs_end, max_chunk_items) {
            Ok(v) => v,
            Err(e) => return Err(e),
        };
    if n < 2 || cur_cum - prev_cum != n as u32 {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }
    match check_inner_ends_monotonic(buf, abs_start, n, old_wide, old_payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }

    // Validate subsequent outer entries BEFORE mutating anything.
    if chunk_idx < old_outer_entries {
        match check_outer_suffix(buf, chunk_idx, old_outer_entries, old_chunk_end_rel, old_total_chunks_len, 0) {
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

    let old_chunk_len = old_dir_bytes + old_payload_len;
    let new_left_chunk_len = left_dir_bytes + left_payload_len;
    let new_right_chunk_len = right_dir_bytes + right_payload_len;
    let new_combined_u64 = (new_left_chunk_len as u64) + (new_right_chunk_len as u64);
    let new_used_u64 = (used_len as u64) + 8u64 + new_combined_u64 - (old_chunk_len as u64);
    if new_used_u64 > u32::MAX as u64 {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let new_used_len = new_used_u64 as u32;
    if (new_used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }

    proof {
        assert(old_chunk_start_rel + old_dir_bytes + old_payload_len == old_chunk_end_rel);
        assert(new_used_len as int == used_len as int + 8
            + (left_dir_bytes as int + left_payload_len as int + right_dir_bytes as int + right_payload_len as int)
            - (old_dir_bytes as int + old_payload_len as int));
        assert forall|k: int| chunk_idx as int <= k < (chunk_count as int - 1) implies
            (old_chunk_start_rel + old_dir_bytes + old_payload_len) <= #[trigger] spec_outer_end(buf@, k)
                <= used_len - old_chunks_base
        by {
            assert(spec_outer_cum(buf@, k) >= 0);
        };
    }
    split_chunk_apply(
        buf,
        used_len,
        chunk_idx,
        chunk_count,
        prev_cum,
        old_chunk_start_rel,
        abs_start,
        n,
        old_wide,
        old_dir_bytes,
        old_payload_len,
        split_payload_off,
        Ghost(old_chunks_base),
        Ghost(new_used_len),
    );
    Ok(new_used_len)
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

/// Appends `item` to the end of a `ChunkedList` in-place.
///
/// - When `count == 0` (`used_len == 4`), creates the initial 1-item chunk.
/// - When the tail chunk has `n < max_chunk_items`, appends into the tail chunk
///   (automatically promoting narrow `u16` to wide `u32` if payload exceeds `32_767` bytes).
/// - When the tail chunk is full (`n == max_chunk_items`), appends a new 1-item tail chunk.
///
/// Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
pub fn push_item(
    buf: &mut [u8],
    used_len: u32,
    item: &[u8],
    max_chunk_items: u16,
) -> (result: Result<u32>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        result.is_ok() ==> result.unwrap() as usize <= final(buf).len(),
    no_unwind
{
    if max_chunk_items == 0 || max_chunk_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    if used_len < 4 {
        return Err(Error::new(ErrorKind::Truncated, used_len));
    }
    if item.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let item_len = item.len() as u32;
    let count = read_contained_word(buf, 0);
    if count == u32::MAX {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 0));
    }

    // Case 1: Empty list (`count == 0`).
    if count == 0 {
        if used_len != 4 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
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
        copy_slice_into(buf, 10, item);
        return Ok(new_used_len);
    }

    // Non-empty list.
    if used_len < 8 {
        return Err(Error::new(ErrorKind::Truncated, used_len));
    }
    let chunk_count = read_contained_word(buf, 4);
    if chunk_count == 0 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    let chunks_base = match checked_chunks_base(chunk_count, used_len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let last_idx = chunk_count - 1;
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
        match parse_chunk_header(buf, abs_last, used_len, max_chunk_items) {
            Ok(v) => v,
            Err(e) => return Err(e),
        };
    if count - prev_cum != n as u32 {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_last));
    }

    // Case 2: Append into tail chunk (`n < max_chunk_items`).
    if n < max_chunk_items {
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

        // Shift tail chunk payload right by `dir_grow`.
        if old_payload > 0 && dir_grow > 0 {
            let _ = move_bytes(
                buf,
                Span { start: abs_last + old_dir, end: used_len },
                abs_last + new_dir,
            );
        }
        // If promoting `u16 -> u32`, widen existing `(n - 1)` inner ends backwards in-place.
        if !old_wide && new_wide {
            let mut rem: u16 = n - 1;
            while rem > 0
                invariant
                    rem <= n - 1,
                    1 <= n < max_chunk_items <= CHUNK_COUNT_MASK,
                    !old_wide && new_wide,
                    abs_last + new_dir + new_payload == new_used_len <= buf.len(),
                    buf.len() == old(buf).len(),
                    new_dir as int == spec_chunk_dir_bytes(n as int + 1, true),
                decreases rem,
            {
                rem -= 1;
                let e = read_inner_end_contained(buf, abs_last as usize, false, rem);
                write_inner_end_contained(buf, abs_last as usize, true, rem, e);
            }
        }
        proof {
            assert(abs_last as int + 2 + (n as int) * (if new_wide { 4int } else { 2int })
                == abs_last as int + new_dir as int);
        }
        // Write new `(n - 1)`-th inner end (`old_payload`), updated header, item bytes, and count.
        write_inner_end_contained(buf, abs_last as usize, new_wide, n - 1, old_payload);
        let _ = write_u16(buf, abs_last, encode_chunk_hdr(new_n, new_wide));
        copy_slice_into(buf, (abs_last + new_dir + old_payload) as usize, item);
        write_directory_word(buf, 0, count + 1);
        return Ok(new_used_len);
    }

    // Case 3: Tail chunk is full (`n == max_chunk_items`) -> append a new 1-item tail chunk.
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
    // Write new 1-item tail chunk at `used_len + 8`.
    let new_chunk_start = used_len + 8;
    let wide = item_len > NARROW_PAYLOAD_LIMIT;
    let _ = write_u16(buf, new_chunk_start, encode_chunk_hdr(1, wide));
    copy_slice_into(buf, (new_chunk_start + 2) as usize, item);
    // Update header `count` and `chunk_count`.
    write_directory_word(buf, 0, count + 1);
    write_directory_word(buf, 4, chunk_count + 1);
    Ok(new_used_len)
}

/// Updates inner ends during [`replace_item`] when promoting `u16 -> u32`.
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

/// Updates inner ends during [`replace_item`] when demoting `u32 -> u16`.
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

/// Updates inner ends during [`replace_item`] when directory width is unchanged (`n > 1`).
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
    let ghost orig = buf@;
    let cnt = n - 1;
    let mut i: u16 = local;
    while i < cnt
        invariant
            local <= i <= cnt,
            cnt == n - 1,
            2 <= n <= CHUNK_COUNT_MASK,
            !wide ==> new_payload_len <= NARROW_PAYLOAD_LIMIT,
            new_payload_len as int == old_payload_len as int - old_item_len as int + new_item_len as int,
            prefix_len as int + old_item_len as int <= old_payload_len as int,
            abs_start as int + spec_chunk_dir_bytes(n as int, wide) <= buf.len(),
            abs_start as int + spec_chunk_dir_bytes(n as int, wide) <= u32::MAX,
            buf.len() == orig.len(),
            inner_ends_monotonic(orig, abs_start as int, n as int, wide, old_payload_len as int),
            (prefix_len as int + old_item_len as int)
                == spec_item_rel_end(orig, abs_start as int, wide, n as int, old_payload_len as int, local as int),
            forall|j: int| i <= j < cnt ==>
                #[trigger] spec_inner_end(buf@, abs_start as int, wide, j)
                    == spec_inner_end(orig, abs_start as int, wide, j),
            forall|p: int| 0 <= p < abs_start ==> #[trigger] buf@[p] == orig[p],
        decreases cnt - i,
    {
        let e = read_inner_end_contained(buf, abs_start as usize, wide, i);
        proof {
            assert(e as int == spec_inner_end(orig, abs_start as int, wide, i as int));
            assert(e <= old_payload_len);
        }
        let adj = if new_item_len > old_item_len {
            e + (new_item_len - old_item_len)
        } else {
            proof {
                lemma_inner_end_ge_item_end(
                    orig, abs_start as int, n as int, wide, old_payload_len as int,
                    local as int, i as int, (prefix_len as int + old_item_len as int),
                );
                assert(e >= prefix_len + old_item_len);
            }
            e - (old_item_len - new_item_len)
        };
        let ghost prev_buf = buf@;
        write_inner_end_contained(buf, abs_start as usize, wide, i, adj);
        proof {
            assert forall|j: int| (i as int + 1) <= j < cnt implies
                #[trigger] spec_inner_end(buf@, abs_start as int, wide, j)
                    == spec_inner_end(orig, abs_start as int, wide, j)
            by {
                lemma_spec_inner_end_eq(buf@, prev_buf, abs_start as int, wide, j);
                assert(spec_inner_end(prev_buf, abs_start as int, wide, j)
                    == spec_inner_end(orig, abs_start as int, wide, j));
            };
        }
        i += 1;
    }
}

/// Executes the 3-branch payload-move + inner-directory update of [`replace_item`].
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
    no_unwind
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

/// Replaces item `index` with `new_item` in-place.
///
/// Uses a zero-shift overwrite fast path when `new_item.len() == old_item.len()`.
/// Handles arbitrary growth/shrinkage, canonical narrow/wide promotion/demotion,
/// and outer directory patching.
/// Zero writes on error: on any `Err`, `buf` is 100% unmodified.
#[inline(never)]
#[verifier::spinoff_prover]
pub fn replace_item(
    buf: &mut [u8],
    used_len: u32,
    index: u32,
    new_item: &[u8],
    max_chunk_items: u16,
) -> (result: Result<u32>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        result.is_ok() ==> result.unwrap() as usize <= final(buf).len(),
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    if max_chunk_items == 0 || max_chunk_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    if new_item.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let loc = {
        let (active, _) = buf.split_at(used_len as usize);
        let r = match lookup_item(active, index, max_chunk_items) {
            Ok(v) => v,
            Err(e) => return Err(e),
        };
        proof {
            if r.item_in_chunk > 0 {
                lemma_spec_inner_end_eq(active@, buf@, r.chunk_span.start as int, r.chunk_wide, r.item_in_chunk as int - 1);
            }
            if r.item_in_chunk + 1 < r.chunk_items {
                lemma_spec_inner_end_eq(active@, buf@, r.chunk_span.start as int, r.chunk_wide, r.item_in_chunk as int);
            }
        }
        r
    };

    let old_item_len = loc.item_span.end - loc.item_span.start;
    let new_item_len = new_item.len() as u32;

    // Fast path: equal-length overwrite in place!
    if old_item_len == new_item_len {
        copy_slice_into(buf, loc.item_span.start as usize, new_item);
        return Ok(used_len);
    }

    let cidx = loc.chunk_idx;
    let n = loc.chunk_items;
    let old_wide = loc.chunk_wide;
    let local = loc.item_in_chunk;
    let abs_start = loc.chunk_span.start;
    let abs_end = loc.chunk_span.end;
    let old_chunk_len = abs_end - abs_start;
    let old_dir = chunk_dir_bytes(n, old_wide);
    let old_payload_len = old_chunk_len - old_dir;
    let prefix_len = loc.item_span.start - (abs_start + old_dir);

    let chunk_count = read_contained_word(buf, 4);
    if chunk_count == 0 || cidx >= chunk_count {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    let chunks_base = match checked_chunks_base(chunk_count, used_len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let outer_entries = chunk_count - 1;
    let total_chunks_len = used_len - chunks_base;
    if abs_start < chunks_base {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }
    let chunk_end_rel = abs_end - chunks_base;

    // Validate all inner ends in chunk `cidx` and all outer suffix ends BEFORE mutating!
    match check_inner_ends_monotonic(buf, abs_start, n, old_wide, old_payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if cidx < outer_entries {
        match check_outer_suffix(buf, cidx, outer_entries, chunk_end_rel, total_chunks_len, 0) {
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
        local,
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

    // Write replacement item bytes and updated chunk header.
    copy_slice_into(buf, (m1_dst + prefix_len) as usize, new_item);
    let _ = write_u16(buf, abs_start, encode_chunk_hdr(n, new_wide));

    // Patch outer directory `end` entries for `k in cidx .. outer_entries`.
    if cidx < outer_entries {
        proof {
            assert(old_chunk_len <= chunk_end_rel);
            assert forall|j: int| cidx <= j < outer_entries implies
                (old_chunk_len as u64) <= #[trigger] spec_outer_end(buf@, j) <= total_chunks_len
            by {
                assert(spec_outer_cum(orig, j) >= 0);
                lemma_le_word_eq(buf@, orig, 8 + j * 8 + 4);
                assert(spec_outer_end(buf@, j) == spec_outer_end(orig, j));
            };
        }
        patch_outer_ends_delta(
            buf,
            cidx,
            outer_entries,
            new_chunk_len as u64,
            old_chunk_len as u64,
            Ghost(total_chunks_len),
        );
    }

    Ok(new_used_len)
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

/// Removes item `index` from a `ChunkedList` in-place.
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
    no_unwind
{
    hide(le_word);
    hide(le_u16);
    if max_chunk_items == 0 || max_chunk_items > CHUNK_COUNT_MASK {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let loc = {
        let (active, _) = buf.split_at(used_len as usize);
        let r = match lookup_item(active, index, max_chunk_items) {
            Ok(v) => v,
            Err(e) => return Err(e),
        };
        proof {
            if r.item_in_chunk > 0 {
                lemma_spec_inner_end_eq(active@, buf@, r.chunk_span.start as int, r.chunk_wide, r.item_in_chunk as int - 1);
            }
            if r.item_in_chunk + 1 < r.chunk_items {
                lemma_spec_inner_end_eq(active@, buf@, r.chunk_span.start as int, r.chunk_wide, r.item_in_chunk as int);
            }
        }
        r
    };

    let count = read_contained_word(buf, 0);
    let chunk_count = read_contained_word(buf, 4);
    let cidx = loc.chunk_idx;
    let n = loc.chunk_items;
    let old_wide = loc.chunk_wide;
    let local = loc.item_in_chunk;
    let abs_start = loc.chunk_span.start;
    let abs_end = loc.chunk_span.end;
    let old_chunk_len = abs_end - abs_start;

    if count == 0 || chunk_count == 0 || cidx >= chunk_count {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }

    // Case 1: Removing the final item in the entire list -> 4-byte empty list!
    if count == 1 {
        if chunk_count != 1 || n != 1 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
        write_directory_word(buf, 0, 0);
        return Ok(4);
    }

    let chunks_base = match checked_chunks_base(chunk_count, used_len) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let outer_entries = chunk_count - 1;
    let total_chunks_len = used_len - chunks_base;
    if abs_start < chunks_base {
        return Err(Error::new(ErrorKind::InvalidBoundary, abs_start));
    }
    let chunk_end_rel = abs_end - chunks_base;

    // Case 2: Chunk has only 1 item (`n == 1`) in a multi-chunk list -> drop the entire chunk.
    if n == 1 {
        if chunk_count <= 1 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 4));
        }
        if cidx < outer_entries {
            match check_outer_suffix(buf, cidx + 1, outer_entries, chunk_end_rel, total_chunks_len, 1) {
                Ok(()) => {},
                Err(e) => return Err(e),
            }
        }
        let drop_outer_idx = if cidx < outer_entries { cidx } else { outer_entries - 1 };
        let new_used_len = used_len - 8 - old_chunk_len;

        // Patch subsequent outer entries `(cidx + 1 .. outer_entries)` before shifting left.
        if cidx < outer_entries {
            let mut k = cidx + 1;
            while k < outer_entries
                invariant
                    cidx + 1 <= k <= outer_entries,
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

        // Shift outer entries after `drop_outer_idx` + chunks before `cidx` left by -8.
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
    let old_dir = chunk_dir_bytes(n, old_wide);
    let old_payload_len = old_chunk_len - old_dir;
    let item_len = loc.item_span.end - loc.item_span.start;
    let prefix_len = loc.item_span.start - (abs_start + old_dir);

    // Validate all inner ends in chunk `cidx` and all outer suffix entries BEFORE mutating!
    match check_inner_ends_monotonic(buf, abs_start, n, old_wide, old_payload_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if cidx < outer_entries {
        match check_outer_suffix(buf, cidx, outer_entries, chunk_end_rel, total_chunks_len, 1) {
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
            local < n,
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
            loc.item_span.end - (abs_start + old_dir) == prefix_len + item_len,
            inner_ends_monotonic(orig, abs_start as int, n as int, old_wide, old_payload_len as int),
            prefix_len as int == spec_item_rel_start(orig, abs_start as int, old_wide, local as int),
            (loc.item_span.end - (abs_start + old_dir)) as int
                == spec_item_rel_end(orig, abs_start as int, old_wide, n as int, old_payload_len as int, local as int),
            forall|p: int| 0 <= p < orig.len()
                && !(abs_start + 2 <= p < abs_start + 2 + i * (if new_wide { 4int } else { 2int }))
                ==> #[trigger] buf@[p] == orig[p],
        decreases new_inner_count - i,
    {
        let val = if i < local {
            proof {
                lemma_spec_inner_end_eq(buf@, orig, abs_start as int, old_wide, i as int);
                lemma_inner_end_le_item_start(
                    orig,
                    abs_start as int,
                    n as int,
                    old_wide,
                    old_payload_len as int,
                    local as int,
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
                    local as int,
                    src_idx as int,
                    (loc.item_span.end - (abs_start + old_dir)) as int,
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
    if loc.item_span.end < used_len {
        let _ = move_bytes(
            buf,
            Span { start: loc.item_span.end, end: used_len },
            abs_start + new_dir + prefix_len,
        );
    }

    // Write updated chunk header, patch outer directory entries, and decrement count.
    let _ = write_u16(buf, abs_start, encode_chunk_hdr(new_n, new_wide));
    if cidx < outer_entries {
        proof {
            assert forall|j: int| cidx <= j < outer_entries implies {
                let cum = #[trigger] spec_outer_cum(buf@, j);
                let end = spec_outer_end(buf@, j);
                cum >= 1 && chunk_end_rel <= end <= total_chunks_len
            } by {
                assert(spec_outer_cum(orig, j) >= 1);
                lemma_le_word_eq(buf@, orig, 8 + j * 8);
                lemma_le_word_eq(buf@, orig, 8 + j * 8 + 4);
            };
        }
        let mut k = cidx;
        while k < outer_entries
            invariant
                cidx <= k <= outer_entries,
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

}
