//! Shared `B = 32` chunked collection engine for variable `List`, `Map`, and `Set`.

use core::cmp::Ordering;

use blubber_core::chunked_list::{self, CHUNK_COUNT_MASK, DEFAULT_CHUNK_SIZE, WIDE_CHUNK_FLAG};
use blubber_core::{checked_u32, ErrorKind as K, Result, Span};

use crate::codecs::Key;
use crate::handles::{check_add_u32 as add, VarRegion};
use crate::schema::Schema;

use super::{cmp_lex_fast, count_hdr, err, err_at, exact_len, madd, sp, u16le, u32le};

pub(super) fn measure_chunked_items<Item>(
    items: &[Item],
    item_len: impl Fn(&Item) -> Result<u32>,
) -> Result<u32> {
    if checked_u32(items.len())? == 0 {
        return Ok(4);
    }
    let blk = DEFAULT_CHUNK_SIZE as usize;
    let mut tot = madd(8, items.len().div_ceil(blk) as u32 - 1, 8)?;
    for ch in items.chunks(blk) {
        let mut plen = 0u32;
        for it in ch {
            plen = add(plen, item_len(it)?)?;
        }
        let wide = plen > chunked_list::NARROW_PAYLOAD_LIMIT;
        let dir = 2 + ((ch.len() - 1) as u32) * if wide { 4 } else { 2 };
        tot = add(add(tot, dir)?, plen)?;
    }
    Ok(tot)
}

pub(super) fn encode_chunked_items<Item>(
    items: &[Item],
    dst: &mut [u8],
    item_len: impl Fn(&Item) -> Result<u32>,
    enc_item: impl Fn(&Item, &mut [u8]) -> Result<()>,
) -> Result<()> {
    let (count, dlen) = (checked_u32(items.len())?, checked_u32(dst.len())?);
    if count == 0 {
        exact_len(dlen, 4)?;
        dst[0..4].fill(0);
        return Ok(());
    }
    let blk = DEFAULT_CHUNK_SIZE as usize;
    let cc = items.len().div_ceil(blk) as u32;
    let cbase = madd(8, cc - 1, 8)?;
    if dlen < cbase {
        return Err(err_at(K::Truncated, dlen));
    }
    let w32 = |d: &mut [u8], o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
    w32(dst, 0, count);
    w32(dst, 4, cc);
    let (mut crel, mut cum) = (0u32, 0u32);
    for (c, ch) in items.chunks(blk).enumerate() {
        let mut plen = 0u32;
        for it in ch {
            plen = add(plen, item_len(it)?)?;
        }
        let wide = plen > chunked_list::NARROW_PAYLOAD_LIMIT;
        let dir = 2 + ((ch.len() - 1) as u32) * if wide { 4 } else { 2 };
        let nrel = add(add(crel, dir)?, plen)?;
        if add(cbase, nrel)? > dlen {
            return Err(err_at(K::Truncated, dlen));
        }
        let (cs, n) = ((cbase + crel) as usize, ch.len() as u16);
        let hdr = if wide { n | WIDE_CHUNK_FLAG } else { n };
        dst[cs..cs + 2].copy_from_slice(&hdr.to_le_bytes());
        let mut cur = 0u32;
        for (l, it) in ch.iter().enumerate() {
            let len = item_len(it)?;
            let s = cs + dir as usize + cur as usize;
            enc_item(it, &mut dst[s..s + len as usize])?;
            cur += len;
            if l + 1 < ch.len() {
                if wide {
                    w32(dst, cs + 2 + l * 4, cur);
                } else {
                    dst[cs + 2 + l * 2..cs + 4 + l * 2]
                        .copy_from_slice(&(cur as u16).to_le_bytes());
                }
            }
        }
        cum += ch.len() as u32;
        crel = nrel;
        if (c as u32) + 1 < cc {
            w32(dst, 8 + c * 8, cum);
            w32(dst, 12 + c * 8, crel);
        }
    }
    if cbase + crel != dlen {
        return Err(err_at(K::InvalidBoundary, cbase + crel));
    }
    Ok(())
}

/// Visits every raw item slice `(item_bytes, abs_offset)` in a structurally validated `chunked_list`.
pub(super) fn visit_chunked_items<'a>(
    bytes: &'a [u8],
    mut f: impl FnMut(&'a [u8], u32) -> Result<()>,
) -> Result<()> {
    let cc = u32le(bytes, 4);
    let cbase = 8 + ((cc - 1) as usize) * 8;
    let mut pe = 0usize;
    for c in 0..cc {
        let re = if c + 1 < cc {
            u32le(bytes, 12 + (c as usize) * 8) as usize
        } else {
            bytes.len() - cbase
        };
        let (cs, hdr) = (cbase + pe, u16le(bytes, cbase + pe));
        let (n, wide) = (
            (hdr & CHUNK_COUNT_MASK) as usize,
            (hdr & WIDE_CHUNK_FLAG) != 0,
        );
        let ps = cs + 2 + (n - 1) * if wide { 4 } else { 2 };
        let (plen, mut prev) = ((cbase + re) - ps, 0usize);
        for l in 0..n {
            let end = if l + 1 == n {
                plen
            } else if wide {
                u32le(bytes, cs + 2 + l * 4) as usize
            } else {
                u16le(bytes, cs + 2 + l * 2) as usize
            };
            f(&bytes[ps + prev..ps + end], (ps + prev) as u32)?;
            prev = end;
        }
        pe = re;
    }
    Ok(())
}

/// Sequential chunk cursor shared by chunked `ListIter`, `MapIter`, `MapKeys`, `MapValues`, `SetIter`.
#[derive(Clone, Copy)]
pub(super) struct ChunkCursor<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) base: u32,
    total_count: u32,
    cum_items: u32,
    front_idx: u32,
    pub(super) back_idx: u32,
    chunk_idx: u32,
    chunk_count: u32,
    cbase: usize,
    chunk_start: usize,
    chunk_end: usize,
    pub(super) payload_start: usize,
    chunk_items: usize,
    item_in_chunk: usize,
    wide: bool,
    prev_rel: usize,
    chunk_str: Option<&'a str>,
}

impl<'a> ChunkCursor<'a> {
    pub(super) fn new(bytes: &'a [u8], base: u32) -> Result<Self> {
        let len = checked_u32(bytes.len())?;
        let count = count_hdr(bytes).map_err(|e| e.rebase(base))?;
        if count == 0 {
            if bytes.len() != 4 {
                return Err(err_at(K::InvalidBoundary, base));
            }
            return Ok(Self {
                bytes,
                base,
                total_count: 0,
                cum_items: 0,
                front_idx: 0,
                back_idx: 0,
                chunk_idx: 0,
                chunk_count: 0,
                cbase: 4,
                chunk_start: 4,
                chunk_end: 4,
                payload_start: 4,
                chunk_items: 0,
                item_in_chunk: 0,
                wide: false,
                prev_rel: 0,
                chunk_str: None,
            });
        }
        if bytes.len() < 8 {
            return Err(err_at(K::Truncated, add(base, len)?));
        }
        let chunk_count = u32le(bytes, 4);
        if chunk_count == 0
            || chunk_count > count
            || (count as u64) > (chunk_count as u64) * (DEFAULT_CHUNK_SIZE as u64)
        {
            return Err(err_at(K::InvalidBoundary, add(base, 4)?));
        }
        let cbase = madd(8, chunk_count - 1, 8)? as usize;
        if bytes.len() < cbase {
            return Err(err_at(K::Truncated, add(base, len)?));
        }
        Ok(Self {
            bytes,
            base,
            total_count: count,
            cum_items: 0,
            front_idx: 0,
            back_idx: count,
            chunk_idx: 0,
            chunk_count,
            cbase,
            chunk_start: cbase,
            chunk_end: cbase,
            payload_start: cbase,
            chunk_items: 0,
            item_in_chunk: 0,
            wide: false,
            prev_rel: 0,
            chunk_str: None,
        })
    }

    #[inline(always)]
    pub(super) fn remaining(&self) -> usize {
        (self.back_idx - self.front_idx) as usize
    }

    #[inline(always)]
    pub(super) fn exhaust(&mut self) {
        self.front_idx = self.back_idx;
    }

    #[inline]
    fn load_next_chunk(&mut self) -> Result<()> {
        if self.chunk_idx >= self.chunk_count {
            return Err(err_at(K::InvalidBoundary, self.base));
        }
        let cs = self.chunk_end;
        let (ce, expected_n) = if self.chunk_idx + 1 < self.chunk_count {
            let idx_off = 8 + (self.chunk_idx as usize) * 8;
            let cum = u32le(self.bytes, idx_off);
            if cum <= self.cum_items || cum >= self.total_count {
                return Err(err_at(K::InvalidBoundary, add(self.base, idx_off as u32)?));
            }
            let expected_n = cum - self.cum_items;
            let rel_end = u32le(self.bytes, idx_off + 4) as usize;
            let abs = self
                .cbase
                .checked_add(rel_end)
                .ok_or_else(|| err(K::ArithmeticOverflow))?;
            if abs > self.bytes.len() || abs <= cs {
                return Err(err_at(
                    K::InvalidBoundary,
                    add(self.base, (idx_off + 4) as u32)?,
                ));
            }
            (abs, expected_n)
        } else {
            if self.bytes.len() <= cs {
                return Err(err_at(K::Truncated, add(self.base, cs as u32)?));
            }
            (self.bytes.len(), self.total_count - self.cum_items)
        };
        if ce - cs < 2 {
            return Err(err_at(K::InvalidBoundary, add(self.base, cs as u32)?));
        }
        let hdr = u16le(self.bytes, cs);
        let n = (hdr & CHUNK_COUNT_MASK) as usize;
        let wide = (hdr & WIDE_CHUNK_FLAG) != 0;
        if n == 0 || n > DEFAULT_CHUNK_SIZE as usize || (n as u32) != expected_n {
            return Err(err_at(K::InvalidBoundary, add(self.base, cs as u32)?));
        }
        let dir = 2 + (n - 1) * if wide { 4 } else { 2 };
        let ps = cs + dir;
        if ps > ce {
            return Err(err_at(K::Truncated, add(self.base, cs as u32)?));
        }
        let plen = ce - ps;
        if wide != (plen > chunked_list::NARROW_PAYLOAD_LIMIT as usize) {
            return Err(err_at(K::InvalidBoundary, add(self.base, cs as u32)?));
        }
        self.chunk_idx += 1;
        self.cum_items += expected_n;
        self.chunk_start = cs;
        self.chunk_end = ce;
        self.payload_start = ps;
        self.chunk_items = n;
        self.item_in_chunk = 0;
        self.wide = wide;
        self.prev_rel = 0;
        self.chunk_str = None;
        Ok(())
    }

    #[inline(always)]
    pub(super) fn next_rel(&mut self) -> Result<(usize, usize)> {
        if self.item_in_chunk >= self.chunk_items {
            self.load_next_chunk()?;
        }
        let l = self.item_in_chunk;
        let plen = self.chunk_end - self.payload_start;
        let end_rel = if l + 1 == self.chunk_items {
            plen
        } else if self.wide {
            u32le(self.bytes, self.chunk_start + 2 + l * 4) as usize
        } else {
            u16le(self.bytes, self.chunk_start + 2 + l * 2) as usize
        };
        let start_rel = self.prev_rel;
        if end_rel < start_rel || end_rel > plen {
            return Err(err_at(
                K::InvalidBoundary,
                add(self.base, self.chunk_start as u32)?,
            ));
        }
        self.prev_rel = end_rel;
        self.item_in_chunk = l + 1;
        self.front_idx += 1;
        Ok((start_rel, end_rel))
    }

    /// Advances forward yielding a chunk-batched validated `&'a str` (1 UTF-8 scan per chunk!).
    #[inline(always)]
    pub(super) fn next_str_batched(&mut self) -> Result<&'a str> {
        let (s, e) = self.next_rel()?;
        let chunk_str = match self.chunk_str {
            Some(cs) => cs,
            None => {
                let raw = &self.bytes[self.payload_start..self.chunk_end];
                let cs = core::str::from_utf8(raw).map_err(|err| {
                    let at = (self.payload_start + err.valid_up_to()) as u32;
                    err_at(K::InvalidUtf8, at).rebase(self.base)
                })?;
                self.chunk_str = Some(cs);
                cs
            }
        };
        match chunk_str.get(s..e) {
            Some(str_slice) => Ok(str_slice),
            None => {
                let bad_rel = if !chunk_str.is_char_boundary(s) { s } else { e };
                let at = (self.payload_start + bad_rel) as u32;
                Err(err_at(K::InvalidUtf8, at).rebase(self.base))
            }
        }
    }

    /// Advances backward by 1 item via `chunked_list::lookup_item`.
    #[inline]
    pub(super) fn next_back_span(&mut self) -> Result<Span> {
        self.back_idx -= 1;
        let loc = chunked_list::lookup_item(self.bytes, self.back_idx, DEFAULT_CHUNK_SIZE)
            .map_err(|e| e.rebase(self.base))?;
        Ok(loc.item_span)
    }
}

/// Chunked sorted-entry binary search result (zero separator keys, `O(log M + log B)`).
pub(super) enum ChunkedSearch {
    Empty,
    Found {
        chunk_idx: u32,
        local_idx: u16,
        item_span: Span,
    },
    NotFound {
        chunk_idx: u32,
        local_idx: u16,
    },
}

/// Splits one chunked `Map<K, V>` item slice into `(key_rel_start, val_rel_start)`.
#[inline(always)]
pub(super) fn split_chunked_map_entry<KeyT: Key, V: Schema>(
    item: &[u8],
    base: u32,
) -> Result<(usize, usize)> {
    if KeyT::FIXED_SIZE.is_some() && V::FIXED_SIZE.is_some() {
        return Err(err(K::InvalidSchema));
    }
    KeySplit::for_map::<KeyT, V>().split(item, base)
}

#[inline(always)]
pub(super) fn chunked_map_entry_len<KeyT: Key, V: Schema>(klen: u32, vlen: u32) -> Result<u32> {
    match (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
        (None, None) => {
            let hdr = if klen <= 254 { 1u32 } else { 5u32 };
            add(add(hdr, klen)?, vlen)
        }
        _ => add(klen, vlen),
    }
}

#[inline(always)]
pub(super) fn encode_chunked_map_entry<KeyT: Key, V: Schema>(
    key: KeyT::KeyRef<'_>,
    klen: u32,
    val: &V::Init<'_>,
    dst: &mut [u8],
) -> Result<()> {
    let hdr = if KeyT::FIXED_SIZE.is_none() && V::FIXED_SIZE.is_none() {
        if klen <= 254 {
            dst[0] = klen as u8;
            1usize
        } else {
            dst[0] = 0xFF;
            dst[1..5].copy_from_slice(&klen.to_le_bytes());
            5usize
        }
    } else {
        0usize
    };
    let ku = klen as usize;
    KeyT::encode_key_into(key, &mut dst[hdr..hdr + ku])?;
    V::encode(val, &mut dst[hdr + ku..])
}

#[derive(Clone, Copy)]
pub(super) enum KeySplit {
    Whole,
    Prefix(u32),
    Suffix(u32),
    VarVar,
}

#[cold]
#[inline(never)]
fn truncated_at_len(base: u32, len: usize) -> crate::Error {
    match checked_u32(len).and_then(|n| add(base, n)) {
        Ok(off) => err_at(K::Truncated, off),
        Err(e) => e,
    }
}

impl KeySplit {
    #[inline(always)]
    pub(super) const fn for_map<KeyT: Key, V: Schema>() -> Self {
        match (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            (Some(kw), None) => Self::Prefix(kw),
            (None, Some(vw)) => Self::Suffix(vw),
            _ => Self::VarVar,
        }
    }

    #[inline(always)]
    fn split_key(self, item: &[u8], base: u32) -> Result<(usize, usize, &[u8])> {
        match self {
            Self::Whole => Ok((0, item.len(), item)),
            Self::Prefix(kw) => {
                let k = kw as usize;
                let Some(key) = item.get(..k) else {
                    return Err(truncated_at_len(base, item.len()));
                };
                Ok((0, k, key))
            }
            Self::Suffix(vw) => {
                let v = vw as usize;
                let Some(k) = item.len().checked_sub(v) else {
                    return Err(truncated_at_len(base, item.len()));
                };
                Ok((0, k, &item[..k]))
            }
            Self::VarVar => {
                let Some(&b0) = item.first() else {
                    return Err(err_at(K::Truncated, base));
                };
                let (hdr, klen) = if b0 < 0xFF {
                    (1usize, b0 as usize)
                } else {
                    if item.len() < 5 {
                        return Err(truncated_at_len(base, item.len()));
                    }
                    let k = u32le(item, 1) as usize;
                    if k < 255 {
                        return Err(err_at(K::InvalidBoundary, base));
                    }
                    (5usize, k)
                };
                let val_start = hdr
                    .checked_add(klen)
                    .ok_or_else(|| err(K::ArithmeticOverflow))?;
                let Some(key) = item.get(hdr..val_start) else {
                    return Err(err_at(K::InvalidBoundary, base));
                };
                Ok((hdr, val_start, key))
            }
        }
    }

    #[inline(always)]
    pub(super) fn split(self, item: &[u8], base: u32) -> Result<(usize, usize)> {
        let (ks, vs, _) = self.split_key(item, base)?;
        Ok((ks, vs))
    }

    #[inline(always)]
    fn extract(self, item: &[u8], base: u32) -> Result<&[u8]> {
        Ok(self.split_key(item, base)?.2)
    }
}

/// Returns the first (`last = false`) or last (`last = true`) item span in a chunked collection.
#[inline]
pub(super) fn chunked_edge_span(bytes: &[u8], base: u32, last: bool) -> Result<Option<Span>> {
    let (count, cc) = chunked_list::read_outer_header(bytes).map_err(|e| e.rebase(base))?;
    if count == 0 {
        return Ok(None);
    }
    let chunk_idx = if last { cc - 1 } else { 0 };
    let meta = chunked_list::read_chunk_meta(bytes, DEFAULT_CHUNK_SIZE, chunk_idx)
        .map_err(|e| e.rebase(base))?;
    let local_idx = if last { meta.n_items - 1 } else { 0 };
    chunked_list::chunk_item_span(bytes, meta, local_idx)
        .map_err(|e| e.rebase(base))
        .map(Some)
}

/// Inserts a new sorted chunked item after a `ChunkedSearch::{Empty, NotFound}` miss.
#[inline]
pub(super) fn chunked_insert_miss(
    region: &mut VarRegion<'_>,
    pos: Option<(u32, u16)>,
    item_len: u32,
    mut encode: impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<bool> {
    let min_need = item_len.saturating_add(if pos.is_none() { 6 } else { 2 });
    region.edit_growable_in_place(false, min_need, |buf, used| {
        let (new_used, slot) = match pos {
            None => chunked_list::reserve_push_item(buf, used, DEFAULT_CHUNK_SIZE, item_len)?,
            Some((chunk_idx, local_idx)) => chunked_list::reserve_insert_item_at(
                buf,
                used,
                DEFAULT_CHUNK_SIZE,
                chunk_idx,
                local_idx,
                item_len,
            )?,
        };
        encode(&mut buf[slot.start as usize..slot.end as usize])?;
        Ok((new_used, true))
    })
}

/// Replaces an existing chunked item at `(chunk_idx, local_idx)` in place.
#[inline]
pub(super) fn chunked_replace_at(
    region: &mut VarRegion<'_>,
    chunk_idx: u32,
    local_idx: u16,
    old_item_len: u32,
    new_item_len: u32,
    mut encode: impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<()> {
    let try_in_place = new_item_len <= old_item_len;
    let min_need = new_item_len.saturating_sub(old_item_len);
    region.edit_growable_in_place(try_in_place, min_need, |buf, used| {
        let (new_used, slot) = chunked_list::reserve_replace_chunk_item(
            buf,
            used,
            DEFAULT_CHUNK_SIZE,
            chunk_idx,
            local_idx,
            new_item_len,
        )?;
        encode(&mut buf[slot.start as usize..slot.end as usize])?;
        Ok((new_used, ()))
    })
}

/// Removes a chunked item at `(chunk_idx, local_idx)`.
#[inline]
pub(super) fn chunked_remove_at(
    region: &mut VarRegion<'_>,
    chunk_idx: u32,
    local_idx: u16,
) -> Result<bool> {
    region.edit_growable_in_place(true, 0, |buf, used| {
        let new_used =
            chunked_list::remove_chunk_item(buf, used, DEFAULT_CHUNK_SIZE, chunk_idx, local_idx)?;
        Ok((new_used, true))
    })
}

/// Zero-separator-key `O(log M + log B)` binary search over a sorted chunked collection.
/// Non-generic `#[inline(never)]` so all `Map<K, V>` and `Set<Str>` share one SBF code copy,
/// with outer header checks hoisted once outside the search loops for minimal CU.
#[inline(never)]
pub(super) fn chunked_bsearch(
    bytes: &[u8],
    base: u32,
    target_key: &[u8],
    split: KeySplit,
) -> Result<ChunkedSearch> {
    let (count, chunk_count) =
        chunked_list::read_outer_header(bytes).map_err(|e| e.rebase(base))?;
    let _ = add(base, bytes.len() as u32)?;
    if count == 0 {
        return Ok(ChunkedSearch::Empty);
    }
    let outer_entries = chunk_count - 1;
    let cbase = 8 + (outer_entries as usize) * 8;
    let total_chunks_len = bytes.len() - cbase;

    let read_chunk = |c: u32| -> Result<(usize, u16, bool, usize, usize)> {
        let rel_start = if c == 0 {
            0usize
        } else {
            u32le(bytes, 8 + ((c - 1) as usize) * 8 + 4) as usize
        };
        let rel_end = if c == outer_entries {
            total_chunks_len
        } else {
            u32le(bytes, 8 + (c as usize) * 8 + 4) as usize
        };
        if rel_start >= rel_end || rel_end > total_chunks_len {
            return Err(err_at(
                K::InvalidBoundary,
                add(base, 8 + c.wrapping_mul(8))?,
            ));
        }
        let cs = cbase + rel_start;
        let cl = rel_end - rel_start;
        if cl < 2 {
            return Err(err_at(K::InvalidBoundary, add(base, cs as u32)?));
        }
        let hdr = u16le(bytes, cs);
        let n = hdr & CHUNK_COUNT_MASK;
        let wide = (hdr & WIDE_CHUNK_FLAG) != 0;
        if n == 0 || n > DEFAULT_CHUNK_SIZE {
            return Err(err_at(K::InvalidBoundary, add(base, cs as u32)?));
        }
        let dir = 2 + ((n - 1) as usize) * if wide { 4 } else { 2 };
        if dir > cl {
            return Err(err_at(K::Truncated, add(base, cs as u32)?));
        }
        let plen = cl - dir;
        if wide != (plen > chunked_list::NARROW_PAYLOAD_LIMIT as usize) {
            return Err(err_at(K::InvalidBoundary, add(base, cs as u32)?));
        }
        Ok((cs, n, wide, cs + dir, plen))
    };

    let (mut lo, mut hi) = (0u32, chunk_count);
    let mut target_chunk: Option<(u32, usize, u16, bool, usize, usize)> = None;
    while lo < hi {
        let mid = lo + ((hi - lo) >> 1);
        let (cs, n, wide, ps, plen) = read_chunk(mid)?;
        let end0 = if n == 1 {
            plen
        } else if wide {
            u32le(bytes, cs + 2) as usize
        } else {
            u16le(bytes, cs + 2) as usize
        };
        if end0 > plen {
            return Err(err_at(K::InvalidBoundary, add(base, (cs + 2) as u32)?));
        }
        let k0 = split.extract(&bytes[ps..ps + end0], base.wrapping_add(ps as u32))?;
        match cmp_lex_fast(k0, target_key) {
            Ordering::Equal => {
                return Ok(ChunkedSearch::Found {
                    chunk_idx: mid,
                    local_idx: 0,
                    item_span: sp(ps as u32, (ps + end0) as u32),
                });
            }
            Ordering::Less => {
                target_chunk = Some((mid, cs, n, wide, ps, plen));
                lo = mid + 1;
            }
            Ordering::Greater => hi = mid,
        }
    }
    let Some((chunk_idx, cs, n, wide, ps, plen)) = target_chunk else {
        return Ok(ChunkedSearch::NotFound {
            chunk_idx: 0,
            local_idx: 0,
        });
    };
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn inner_bsearch<const WIDE: bool>(
        bytes: &[u8],
        base: u32,
        target_key: &[u8],
        split: KeySplit,
        chunk_idx: u32,
        cs: usize,
        n: u16,
        ps: usize,
        plen: usize,
    ) -> Result<ChunkedSearch> {
        let w = if WIDE { 4 } else { 2 };
        let (mut ilo, mut ihi) = (1u16, n);
        while ilo < ihi {
            let imid = ilo + ((ihi - ilo) >> 1);
            let iu = imid as usize;
            let prev = if WIDE {
                u32le(bytes, cs + 2 + (iu - 1) * 4) as usize
            } else {
                u16le(bytes, cs + 2 + (iu - 1) * 2) as usize
            };
            let end = if imid + 1 == n {
                plen
            } else if WIDE {
                u32le(bytes, cs + 2 + iu * 4) as usize
            } else {
                u16le(bytes, cs + 2 + iu * 2) as usize
            };
            if prev > end || end > plen {
                let err_idx = if imid + 1 == n { iu - 1 } else { iu };
                return Err(err_at(
                    K::InvalidBoundary,
                    base.wrapping_add((cs + 2 + err_idx * w) as u32),
                ));
            }
            let k = split.extract(
                &bytes[ps + prev..ps + end],
                base.wrapping_add((ps + prev) as u32),
            )?;
            match cmp_lex_fast(k, target_key) {
                Ordering::Equal => {
                    return Ok(ChunkedSearch::Found {
                        chunk_idx,
                        local_idx: imid,
                        item_span: sp((ps + prev) as u32, (ps + end) as u32),
                    });
                }
                Ordering::Less => ilo = imid + 1,
                Ordering::Greater => ihi = imid,
            }
        }
        Ok(ChunkedSearch::NotFound {
            chunk_idx,
            local_idx: ilo,
        })
    }

    if !wide {
        inner_bsearch::<false>(bytes, base, target_key, split, chunk_idx, cs, n, ps, plen)
    } else {
        inner_bsearch::<true>(bytes, base, target_key, split, chunk_idx, cs, n, ps, plen)
    }
}
