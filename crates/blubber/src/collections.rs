//! Blubber binary format collection readers, editors, typed auto-headroom helpers, and `Schema` impls.
//!
//! All wire validation, byte shifting, chunked-list editing, paged B+Tree operations,
//! sorted batch compaction/merge, and disjoint-index checks delegate directly to
//! Verus-verified `blubber_core` primitives with zero `unsafe` and zero direct slice shifts.

use core::cmp::Ordering;
use core::marker::PhantomData;

use blubber_core::chunked_list;
use blubber_core::disjoint::check_disjoint_indices;
use blubber_core::map_ops::{compare_lex_bytes, remove_sorted_fixed_entries};
use blubber_core::paged_map;
use blubber_core::splice::{CountPatch, DirRun};
use blubber_core::{checked_u32, read_u32, Error, ErrorKind as K, Result, Span};

use crate::codecs::{exact_len_error, Fixed, FixedKey, Key};
use crate::handles::{
    check_add_u32 as add, rebase_var_err, var_dir_span, AncestorRun, FixedMut, MutFromRegion,
    VarRegion,
};
use crate::schema::{
    ChunkedList, FlatList, FlatMap, FlatSet, Kind, PagedMap, PagedSet, Schema, Str,
};

const FAST_SCRATCH: usize = 256;
const LARGE_SCRATCH: usize = 1024;

#[inline(always)]
const fn err(k: K) -> Error {
    Error::new(k, Error::NO_OFFSET)
}
#[inline(always)]
const fn err_at(k: K, at: u32) -> Error {
    Error::new(k, at)
}
#[inline(always)]
const fn sp(start: u32, end: u32) -> Span {
    Span { start, end }
}
#[inline(always)]
const fn cp(offset: u32, new_count: u32) -> Option<CountPatch> {
    Some(CountPatch { offset, new_count })
}
#[inline(always)]
const fn dr(offset: u32, count: u32, stride: u32, payload_len: u32) -> DirRun {
    DirRun {
        offset,
        count,
        stride,
        payload_len,
        check_monotone: true,
    }
}
#[inline(always)]
const fn mul(a: u32, b: u32) -> Result<u32> {
    match a.checked_mul(b) {
        Some(v) => Ok(v),
        None => Err(err(K::ArithmeticOverflow)),
    }
}
#[inline(always)]
fn madd(b: u32, c: u32, s: u32) -> Result<u32> {
    add(b, mul(c, s)?)
}
#[inline(always)]
fn u16le(b: &[u8], i: usize) -> u16 {
    let w = &b[i..i.wrapping_add(2)];
    u16::from_le_bytes([w[0], w[1]])
}
#[inline(always)]
fn u32le(b: &[u8], i: usize) -> u32 {
    let w = &b[i..i.wrapping_add(4)];
    u32::from_le_bytes([w[0], w[1], w[2], w[3]])
}
#[inline(always)]
fn be64(b: &[u8], i: usize) -> u64 {
    debug_assert!(i.saturating_add(8) <= b.len());
    u64::from_be_bytes(match b.get(i..).and_then(|s| s.first_chunk::<8>()) {
        Some(a) => *a,
        None => [0u8; 8],
    })
}
#[inline(always)]
fn fill_strided<T: Fixed>(slice: &mut [u8], stride: usize, val_off: usize, value: T) {
    let vw = T::SIZE as usize;
    let end = val_off + vw;
    if vw <= 64 {
        let mut enc = [0u8; 64];
        value.encode_into(&mut enc[..vw]);
        let pat = &enc[..vw];
        for slot in slice.chunks_exact_mut(stride) {
            slot[val_off..end].copy_from_slice(pat);
        }
    } else {
        for slot in slice.chunks_exact_mut(stride) {
            value.encode_into(&mut slot[val_off..end]);
        }
    }
}
#[inline(always)]
fn bad<T>(k: K, base: u32, off: u32) -> Result<T> {
    Err(err_at(k, add(base, off)?))
}
#[inline(always)]
fn exact_len(len: u32, expected: u32) -> Result<()> {
    if len == expected {
        Ok(())
    } else {
        Err(exact_len_error(len as usize, expected as usize))
    }
}
#[inline(always)]
fn count_hdr(bytes: &[u8]) -> Result<u32> {
    read_u32(bytes, 0)
}
#[inline(always)]
fn open_at<'a, T: Schema>(bytes: &'a [u8], base: u32, s: Span) -> Result<T::Ref<'a>> {
    T::open_ref(
        &bytes[s.start as usize..s.end as usize],
        add(base, s.start)?,
    )
}
#[inline(always)]
fn encode_slot<T: Schema>(var: &mut [u8], s: Span, val: &T::Init<'_>) -> Result<()> {
    T::encode(val, &mut var[s.start as usize..s.end as usize])
}
#[inline]
fn check_ord<K2: Ord>(prev: &mut Option<K2>, cur: K2) -> Result<()> {
    if let Some(p) = prev.as_ref() {
        match p.cmp(&cur) {
            Ordering::Less => {}
            Ordering::Equal => return Err(err(K::DuplicateKey)),
            Ordering::Greater => return Err(err(K::UnsortedKeys)),
        }
    }
    *prev = Some(cur);
    Ok(())
}

fn check_sorted_keys<KeyT: FixedKey, Item>(
    items: &[Item],
    key_of: impl Fn(&Item) -> KeyT,
) -> Result<()> {
    let Some((first, rest)) = items.split_first() else {
        return Ok(());
    };
    let mut prev = key_of(first);
    if KeyT::SIZE == 32 && !KeyT::NEEDS_VALIDATION {
        if let Some(pb) = prev.as_key_bytes() {
            let mut p0 = be64(pb, 0);
            for it in rest {
                let cur = key_of(it);
                if let Some(cb) = cur.as_key_bytes() {
                    let c0 = be64(cb, 0);
                    if c0 > p0 {
                        p0 = c0;
                        prev = cur;
                        continue;
                    }
                    if c0 < p0 {
                        return Err(err(K::UnsortedKeys));
                    }
                }
                match prev.cmp(&cur) {
                    Ordering::Less => prev = cur,
                    Ordering::Equal => return Err(err(K::DuplicateKey)),
                    Ordering::Greater => return Err(err(K::UnsortedKeys)),
                }
            }
            return Ok(());
        }
    }
    for it in rest {
        let cur = key_of(it);
        match prev.cmp(&cur) {
            Ordering::Less => prev = cur,
            Ordering::Equal => return Err(err(K::DuplicateKey)),
            Ordering::Greater => return Err(err(K::UnsortedKeys)),
        }
    }
    Ok(())
}

fn chunk_dims<T: Schema>(ch: &[T::Init<'_>]) -> Result<(u32, u32, bool)> {
    let mut plen = 0u32;
    for item in ch {
        plen = add(plen, T::measure(item)?)?;
    }
    let wide = plen > chunked_list::NARROW_PAYLOAD_LIMIT;
    let dir = 2 + ((ch.len() - 1) as u32) * if wide { 4 } else { 2 };
    Ok((dir, plen, wide))
}

#[inline]
fn with_temp<R>(
    len: usize,
    ovf: K,
    enc: impl FnOnce(&mut [u8]) -> Result<()>,
    f: impl FnOnce(&[u8]) -> Result<R>,
) -> Result<R> {
    if len <= FAST_SCRATCH {
        let mut buf = [0u8; FAST_SCRATCH];
        enc(&mut buf[..len])?;
        return f(&buf[..len]);
    }
    with_temp_large(len, ovf, enc, f)
}

#[inline(never)]
fn with_temp_large<R>(
    len: usize,
    ovf: K,
    enc: impl FnOnce(&mut [u8]) -> Result<()>,
    f: impl FnOnce(&[u8]) -> Result<R>,
) -> Result<R> {
    if len <= LARGE_SCRATCH {
        let mut buf = [0u8; LARGE_SCRATCH];
        enc(&mut buf[..len])?;
        return f(&buf[..len]);
    }
    #[cfg(feature = "alloc")]
    {
        let _ = ovf;
        let mut buf = alloc::vec![0u8; len];
        enc(&mut buf)?;
        f(&buf)
    }
    #[cfg(not(feature = "alloc"))]
    {
        let _ = (enc, f);
        Err(err(ovf))
    }
}

#[inline(always)]
fn with_fixed_key<KeyT: FixedKey, R>(key: &KeyT, f: impl FnOnce(&[u8]) -> Result<R>) -> Result<R> {
    if let Some(raw) = key.as_key_bytes() {
        return f(raw);
    }
    let k = *key;
    with_temp(
        KeyT::SIZE as usize,
        K::InvalidSchema,
        |d| {
            k.encode_key(d);
            Ok(())
        },
        f,
    )
}

#[inline]
fn with_any_key<KeyT: Key, R>(
    key: KeyT::KeyRef<'_>,
    f: impl FnOnce(&[u8]) -> Result<R>,
) -> Result<R>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    if let Some(raw) = KeyT::as_wire_key_bytes(&key) {
        return f(raw);
    }
    let klen = KeyT::encoded_key_len(key)? as usize;
    with_temp(klen, K::PageCapacity, |d| KeyT::encode_key_into(key, d), f)
}

#[inline]
fn with_encoded<T: Schema, R>(init: &T::Init<'_>, f: impl FnOnce(&[u8]) -> Result<R>) -> Result<R> {
    with_temp(
        T::measure(init)? as usize,
        K::Capacity,
        |d| T::encode(init, d),
        f,
    )
}

#[inline(always)]
fn cmp_fixed_key_bytes(a: &[u8], b: &[u8]) -> Ordering {
    let n = a.len();
    let mut i = 0usize;
    while i.wrapping_add(8) <= n {
        let wa = be64(a, i);
        let wb = be64(b, i);
        if wa != wb {
            return if wa < wb {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        i = i.wrapping_add(8);
    }
    while i < n {
        let ba = a[i];
        let bb = b[i];
        if ba != bb {
            return if ba < bb {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        i = i.wrapping_add(1);
    }
    Ordering::Equal
}

#[inline(always)]
fn bsearch_strided(
    entries: &[u8],
    count: u32,
    kw: usize,
    stride: usize,
    target: &[u8],
) -> (u32, bool) {
    let (mut lo, mut hi) = (0usize, count as usize);
    if kw == 32 && target.len() == 32 {
        let (t0, t1, t2, t3) = (
            be64(target, 0),
            be64(target, 8),
            be64(target, 16),
            be64(target, 24),
        );
        while lo < hi {
            let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
            let off = mid.wrapping_mul(stride);
            let k = &entries[off..off.wrapping_add(32)];
            let k0 = be64(k, 0);
            if k0 != t0 {
                if k0 < t0 {
                    lo = mid.wrapping_add(1);
                } else {
                    hi = mid;
                }
                continue;
            }
            let k1 = be64(k, 8);
            if k1 != t1 {
                if k1 < t1 {
                    lo = mid.wrapping_add(1);
                } else {
                    hi = mid;
                }
                continue;
            }
            let k2 = be64(k, 16);
            if k2 != t2 {
                if k2 < t2 {
                    lo = mid.wrapping_add(1);
                } else {
                    hi = mid;
                }
                continue;
            }
            let k3 = be64(k, 24);
            if k3 != t3 {
                if k3 < t3 {
                    lo = mid.wrapping_add(1);
                } else {
                    hi = mid;
                }
                continue;
            }
            return (mid as u32, true);
        }
        return (lo as u32, false);
    }
    while lo < hi {
        let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
        let off = mid.wrapping_mul(stride);
        match cmp_fixed_key_bytes(&entries[off..off.wrapping_add(kw)], target) {
            Ordering::Less => lo = mid.wrapping_add(1),
            Ordering::Greater => hi = mid,
            Ordering::Equal => return (mid as u32, true),
        }
    }
    (lo as u32, false)
}

fn validate_strided_keys<KeyT: FixedKey>(
    entries: &[u8],
    count: u32,
    stride: usize,
    base: u32,
) -> Result<()> {
    debug_assert_eq!(entries.len(), (count as usize).saturating_mul(stride));
    if count <= 1 {
        if count == 1 && KeyT::NEEDS_VALIDATION {
            KeyT::validate_key(&entries[..KeyT::SIZE as usize]).map_err(|e| e.rebase(base))?;
        }
        return Ok(());
    }
    if KeyT::SIZE == 32 && !KeyT::NEEDS_VALIDATION {
        let mut chunks = entries.chunks_exact(stride);
        let Some(first) = chunks.next() else {
            return Ok(());
        };
        let mut prev = first;
        let mut p0 = be64(first, 0);
        let mut idx = 1u32;
        for cur in chunks {
            let c0 = be64(cur, 0);
            if c0 > p0 {
                p0 = c0;
                prev = cur;
                idx = idx.wrapping_add(1);
                continue;
            }
            if c0 < p0 {
                return Err(err_at(
                    K::UnsortedKeys,
                    add(base, idx.wrapping_mul(stride as u32))?,
                ));
            }
            let (p1, c1) = (be64(prev, 8), be64(cur, 8));
            if c1 != p1 {
                if c1 < p1 {
                    return Err(err_at(
                        K::UnsortedKeys,
                        add(base, idx.wrapping_mul(stride as u32))?,
                    ));
                }
                prev = cur;
                idx = idx.wrapping_add(1);
                continue;
            }
            let (p2, c2) = (be64(prev, 16), be64(cur, 16));
            if c2 != p2 {
                if c2 < p2 {
                    return Err(err_at(
                        K::UnsortedKeys,
                        add(base, idx.wrapping_mul(stride as u32))?,
                    ));
                }
                prev = cur;
                idx = idx.wrapping_add(1);
                continue;
            }
            let (p3, c3) = (be64(prev, 24), be64(cur, 24));
            if c3 <= p3 {
                return Err(err_at(
                    if c3 == p3 {
                        K::DuplicateKey
                    } else {
                        K::UnsortedKeys
                    },
                    add(base, idx.wrapping_mul(stride as u32))?,
                ));
            }
            prev = cur;
            idx = idx.wrapping_add(1);
        }
        return Ok(());
    }
    let kw = KeyT::SIZE as usize;
    let mut prev: Option<&[u8]> = None;
    for (i, slot) in entries.chunks_exact(stride).enumerate() {
        let cur = &slot[..kw];
        let abs = add(base, (i * stride) as u32)?;
        if KeyT::NEEDS_VALIDATION {
            KeyT::validate_key(cur).map_err(|e| e.rebase(abs))?;
        }
        if let Some(p) = prev {
            match compare_lex_bytes(p, cur) {
                Ordering::Less => {}
                Ordering::Equal => return Err(err_at(K::DuplicateKey, abs)),
                Ordering::Greater => return Err(err_at(K::UnsortedKeys, abs)),
            }
        }
        prev = Some(cur);
    }
    Ok(())
}

fn validate_var_dir<V: Schema>(bytes: &[u8], count: u32, kw: u32, imp_last: bool) -> Result<()> {
    let len = checked_u32(bytes.len())?;
    if count == 0 {
        return exact_len(len, 4);
    }
    let stride = add(kw, 4)?;
    let dir_count = if imp_last { count - 1 } else { count };
    let pstart = madd(4, dir_count, stride)?;
    if len < pstart {
        return Err(err_at(K::Truncated, len));
    }
    let plen = len - pstart;
    let (su, kwu) = (stride as usize, kw as usize);
    let dir_bytes = &bytes[4..pstart as usize];
    if V::IS_STR {
        let payload = &bytes[pstart as usize..len as usize];
        let mut prev = 0u32;
        let mut bad_split: Option<u32> = None;
        for (i, slot) in dir_bytes.chunks_exact(su).enumerate() {
            let cur = u32le(slot, kwu);
            if cur < prev || cur > plen {
                return Err(err_at(K::InvalidBoundary, 4 + (i as u32) * stride + kw));
            }
            if cur < plen && (payload[cur as usize] & 0xC0) == 0x80 && bad_split.is_none() {
                bad_split = Some(cur);
            }
            prev = cur;
        }
        if !imp_last && prev != plen {
            return Err(err_at(K::InvalidBoundary, 4 + (count - 1) * stride + kw));
        }
        core::str::from_utf8(payload).map_err(|e| {
            let at = u32::try_from(e.valid_up_to()).unwrap_or(Error::NO_OFFSET);
            err_at(K::InvalidUtf8, at).rebase(pstart)
        })?;
        if let Some(cur) = bad_split {
            return Err(err_at(K::InvalidUtf8, pstart + cur));
        }
        return Ok(());
    }
    let mut prev = 0u32;
    for (i, slot) in dir_bytes.chunks_exact(su).enumerate() {
        let cur = u32le(slot, kwu);
        if cur < prev || cur > plen {
            return Err(err_at(K::InvalidBoundary, 4 + (i as u32) * stride + kw));
        }
        let s = pstart + prev;
        V::validate(&bytes[s as usize..(pstart + cur) as usize]).map_err(|e| e.rebase(s))?;
        prev = cur;
    }
    if imp_last {
        let s = pstart + prev;
        V::validate(&bytes[s as usize..len as usize]).map_err(|e| e.rebase(s))?;
    } else if prev != plen {
        return Err(err_at(K::InvalidBoundary, 4 + (count - 1) * stride + kw));
    }
    Ok(())
}

fn encode_var_dir<'a, V: Schema, Item>(
    dst: &mut [u8],
    items: &[Item],
    kw: u32,
    imp_last: bool,
    write_key: impl Fn(&Item, &mut [u8]),
    val_of: impl Fn(&Item) -> &V::Init<'a>,
) -> Result<()> {
    let (count, dlen) = (checked_u32(items.len())?, checked_u32(dst.len())?);
    if count == 0 {
        exact_len(dlen, 4)?;
        dst[0..4].fill(0);
        return Ok(());
    }
    let stride = add(kw, 4)?;
    let pstart = madd(4, if imp_last { count - 1 } else { count }, stride)?;
    if dlen < pstart {
        return Err(err_at(K::Truncated, dlen));
    }
    dst[0..4].copy_from_slice(&count.to_le_bytes());
    let (plen, su, kwu, mut cur) = (dlen - pstart, stride as usize, kw as usize, 0u32);
    for (i, item) in items.iter().enumerate() {
        let v = val_of(item);
        let vl = V::measure(v)?;
        let next = add(cur, vl)?;
        if next > plen {
            return Err(err_at(K::Truncated, dlen));
        }
        let doff = 4 + i * su;
        if kwu > 0 {
            write_key(item, &mut dst[doff..doff + kwu]);
        }
        let vs = (pstart + cur) as usize;
        V::encode(v, &mut dst[vs..vs + vl as usize])?;
        cur = next;
        if !imp_last || i + 1 < items.len() {
            dst[doff + kwu..doff + su].copy_from_slice(&cur.to_le_bytes());
        }
    }
    if cur != plen {
        return Err(err_at(K::InvalidBoundary, pstart + cur));
    }
    Ok(())
}

#[inline(always)]
fn count_span(r: &VarRegion<'_>) -> Result<(Span, u32)> {
    let s = r.span()?;
    if s.end.wrapping_sub(s.start) < 4 {
        return bad(K::Truncated, r.fixed_base, s.start);
    }
    Ok((s, u32le(r.active_var(), s.start as usize)))
}

#[cold]
#[inline(never)]
fn fixed_span_mismatch(fb: u32, start: u32, c: u32, stride: u32) -> Error {
    match add(start, 4).and_then(|b| madd(b, c, stride)) {
        Err(e) => e,
        Ok(_) => match add(fb, start) {
            Ok(at) => err_at(K::InvalidBoundary, at),
            Err(e) => e,
        },
    }
}

#[inline(always)]
fn check_fixed_span(r: &VarRegion<'_>, s: Span, c: u32, stride: u32) -> Result<()> {
    let payload = s.end.wrapping_sub(s.start).wrapping_sub(4) as u64;
    if (c as u64).wrapping_mul(stride as u64) != payload {
        return Err(fixed_span_mismatch(r.fixed_base, s.start, c, stride));
    }
    Ok(())
}

#[inline(always)]
fn fixed_span(r: &VarRegion<'_>, stride: u32) -> Result<(Span, u32)> {
    let (s, c) = count_span(r)?;
    check_fixed_span(r, s, c, stride)?;
    Ok((s, c))
}

fn region_var_item(
    r: &VarRegion<'_>,
    s: Span,
    c: u32,
    stride: u32,
    eo: u32,
    imp: bool,
    idx: u32,
) -> Result<Span> {
    let base = add(r.fixed_base, s.start)?;
    let rel = var_dir_span(
        &r.active_var()[s.start as usize..s.end as usize],
        4,
        c,
        stride,
        eo,
        imp,
        idx,
    )
    .map_err(|e| rebase_var_err(e, base))?;
    Ok(sp(s.start + rel.start, s.start + rel.end))
}

fn disjoint_fixed<'a, T: Fixed, const N: usize>(
    var: &'a mut [u8],
    s: Span,
    c: u32,
    indices: &[u32; N],
    stride: usize,
    voff: usize,
) -> Result<[FixedMut<'a, T>; N]> {
    check_disjoint_indices(indices, c)?;
    let vw = T::SIZE as usize;
    let pay = &mut var[(s.start + 4) as usize..s.end as usize];
    let ranges = core::array::from_fn(|k| {
        let at = (indices[k] as usize) * stride + voff;
        at..at + vw
    });
    Ok(pay
        .get_disjoint_mut(ranges)
        .map_err(|_| err(K::DuplicateIndex))?
        .map(FixedMut::from_exact_slice))
}

macro_rules! impl_collection_common {
    (
        schema = $schema:ident [$($sarg:tt),*],
        ref_ty = $ref_ty:ident [$($rparam:tt)*],
        mut_ty = $mut_ty:ident [$($mparam:tt)*],
        impl_gen = [$($igen:tt)*],
        args = [$($arg:tt),*],
        marker = $marker:ty,
        $(where [$($wc:tt)*],)?
        len_fn = $len_fn:expr,
        ref_doc = $rdoc:literal,
        mut_doc = $mdoc:literal
    ) => {
        #[doc = $rdoc]
        pub struct $ref_ty<'a, $($rparam)*> { bytes: &'a [u8], base: u32, _marker: PhantomData<$marker> }
        impl<$($igen)*> Copy for $ref_ty<'_, $($arg),*> $(where $($wc)*)? {}
        impl<$($igen)*> Clone for $ref_ty<'_, $($arg),*> $(where $($wc)*)? { #[inline(always)] fn clone(&self) -> Self { *self } }
        impl<$($igen)*> $ref_ty<'_, $($arg),*> $(where $($wc)*)? {
            /// Returns the number of stored elements.
            #[inline(always)] pub fn len(&self) -> Result<u32> { ($len_fn)(self.bytes).map_err(|e| e.rebase(self.base)) }
            /// Returns `true` when empty.
            #[inline(always)] pub fn is_empty(&self) -> Result<bool> { Ok(self.len()? == 0) }
        }
        #[doc = $mdoc]
        pub struct $mut_ty<'a, $($mparam)*> { region: VarRegion<'a>, _marker: PhantomData<$marker> }
        impl<'a, $($igen)*> $mut_ty<'a, $($arg),*> $(where $($wc)*)? {
            /// Wraps a [`VarRegion<'a>`] cursor as this mutable collection handle.
            #[inline(always)] pub const fn from_region(region: VarRegion<'a>) -> Self { Self { region, _marker: PhantomData } }
            /// Reborrows this handle for a shorter lifetime.
            #[inline(always)] pub fn rb(&mut self) -> $mut_ty<'_, $($arg),*> { $mut_ty::from_region(self.region.rb()) }
            /// Returns an immutable view over the current bytes.
            #[inline(always)] pub fn as_ref(&self) -> Result<$ref_ty<'_, $($arg),*>> {
                let s = self.region.span()?;
                $schema::<$($sarg),*>::open_ref(
                    &self.region.active_var()[s.start as usize..s.end as usize],
                    add(self.region.fixed_base, s.start)?,
                )
            }
            /// Returns the number of stored elements.
            #[inline(always)] pub fn len(&self) -> Result<u32> { self.as_ref()?.len() }
            /// Returns `true` when empty.
            #[inline(always)] pub fn is_empty(&self) -> Result<bool> { Ok(self.len()? == 0) }
            /// Clears all elements, resetting to the canonical 4-byte empty wire header.
            #[inline] pub fn clear(&mut self) -> Result<()> { self.region.splice_replace(&[0u8; 4]) }
        }
        impl<$($igen)*> MutFromRegion for $schema<$($sarg),*> $(where $($wc)*)? {
            #[inline(always)] fn from_var_region<'a>(region: VarRegion<'a>) -> Result<$mut_ty<'a, $($arg),*>> { Ok($mut_ty::from_region(region)) }
        }
    };
}

macro_rules! schema_var_head {
    ($init:ty, $ref_ty:ident < $($ra:tt),* >, $mut_ty:ty, $depth:expr) => {
        const KIND: Kind = Kind::Variable;
        const FIXED_SIZE: Option<u32> = None;
        const MIN_SIZE: u32 = 4;
        const DEPTH: u8 = $depth;
        const WIRE_DESCRIPTOR: &'static crate::identity::WireDescriptor = Self::WIRE_DESCRIPTOR;
        type Init<'a> = $init;
        type Ref<'a> = $ref_ty<'a, $($ra),*>;
        type Mut<'a> = $mut_ty;
        #[inline(always)]
        fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
            if bytes.len() < 4 { return Err(err_at(K::Truncated, base)); }
            Ok($ref_ty { bytes, base, _marker: PhantomData })
        }
    };
}

macro_rules! impl_index_iter {
    (
        iter = $iter:ident [$($iparam:tt)*], ref_ty = $ref_ty:ident [$($arg:tt),*],
        impl_gen = [$($igen:tt)*], item = $item:ty, doc = $doc:literal,
        get = |$inner:ident, $idx:ident, $count:ident| $body:expr
    ) => {
        #[doc = $doc]
        pub struct $iter<'a, $($iparam)*> { inner: $ref_ty<'a, $($arg),*>, index: u32, end: u32, count: u32 }
        impl<'a, $($igen)*> $iter<'a, $($arg),*> {
            #[inline(always)]
            fn fetch(&self, idx: u32) -> Result<$item> {
                let ($inner, $idx, $count) = (self.inner, idx, self.count);
                $body
            }
        }
        impl<'a, $($igen)*> Iterator for $iter<'a, $($arg),*> {
            type Item = Result<$item>;
            #[inline(always)]
            fn next(&mut self) -> Option<Self::Item> {
                if self.index >= self.end { return None; }
                let idx = self.index;
                self.index += 1;
                Some(self.fetch(idx))
            }
            #[inline(always)]
            fn size_hint(&self) -> (usize, Option<usize>) {
                let rem = (self.end - self.index) as usize;
                (rem, Some(rem))
            }
            #[inline(always)]
            fn nth(&mut self, n: usize) -> Option<Self::Item> {
                let rem = (self.end - self.index) as usize;
                if n >= rem {
                    self.index = self.end;
                    return None;
                }
                self.index += n as u32;
                self.next()
            }
        }
        impl<'a, $($igen)*> DoubleEndedIterator for $iter<'a, $($arg),*> {
            #[inline]
            fn next_back(&mut self) -> Option<Self::Item> {
                if self.index >= self.end { return None; }
                self.end -= 1;
                Some(self.fetch(self.end))
            }
            #[inline]
            fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
                let rem = (self.end - self.index) as usize;
                if n >= rem {
                    self.end = self.index;
                    return None;
                }
                self.end -= n as u32;
                self.next_back()
            }
        }
        impl<'a, $($igen)*> ExactSizeIterator for $iter<'a, $($arg),*> {}
    };
}

/// DRY slice-cursor iterator for fixed-stride or variable-width flat collections
/// (`FlatListIter`, `FlatMapValues`).
macro_rules! impl_strided_iter {
    (
        iter = $iter:ident [$($iparam:tt)*], ref_ty = $ref_ty:ident [$($arg:tt),*],
        impl_gen = [$($igen:tt)*], val_ty = $val:ty, key_skip = $kskip:expr, doc = $doc:literal,
        var_get = |$inner:ident, $idx:ident, $count:ident| $var_body:expr
    ) => {
        #[doc = $doc]
        pub struct $iter<'a, $($iparam)*> {
            inner: $ref_ty<'a, $($arg),*>,
            rem: &'a [u8],
            index: u32,
            end: u32,
            count: u32,
        }
        impl<'a, $($igen)*> $iter<'a, $($arg),*> {
            #[inline(always)]
            fn decode_slot(&self, slot: &'a [u8], idx: u32, stride: u32) -> Result<<$val as Schema>::Ref<'a>> {
                let kskip: u32 = $kskip;
                let head = &slot[kskip as usize..];
                if !<$val as Schema>::NEEDS_VALIDATION {
                    <$val as Schema>::open_ref(head, 0)
                } else {
                    let rel = add(4, add(mul(idx, stride)?, kskip)?)?;
                    let off = add(self.inner.base, rel)?;
                    <$val as Schema>::open_ref(head, off)
                }
            }
        }
        impl<'a, $($igen)*> Iterator for $iter<'a, $($arg),*> {
            type Item = Result<<$val as Schema>::Ref<'a>>;
            #[inline(always)]
            fn next(&mut self) -> Option<Self::Item> {
                if let Some(vw) = <$val as Schema>::FIXED_SIZE {
                    let st = ($kskip).wrapping_add(vw);
                    let su = st as usize;
                    if self.rem.len() < su {
                        return None;
                    }
                    let (slot, tail) = self.rem.split_at(su);
                    self.rem = tail;
                    let idx = self.index;
                    self.index = idx.wrapping_add(1);
                    return Some(self.decode_slot(slot, idx, st));
                }
                if self.index >= self.end {
                    return None;
                }
                let ($inner, $idx, $count) = (self.inner, self.index, self.count);
                self.index = $idx.wrapping_add(1);
                Some($var_body)
            }
            #[inline(always)]
            fn size_hint(&self) -> (usize, Option<usize>) {
                let rem = (self.end - self.index) as usize;
                (rem, Some(rem))
            }
            #[inline(always)]
            fn nth(&mut self, n: usize) -> Option<Self::Item> {
                let rem = (self.end - self.index) as usize;
                if n >= rem {
                    self.index = self.end;
                    self.rem = &[];
                    return None;
                }
                if let Some(vw) = <$val as Schema>::FIXED_SIZE {
                    let su = ($kskip).wrapping_add(vw) as usize;
                    self.rem = &self.rem[n.wrapping_mul(su)..];
                }
                self.index = self.index.wrapping_add(n as u32);
                self.next()
            }
        }
        impl<'a, $($igen)*> DoubleEndedIterator for $iter<'a, $($arg),*> {
            #[inline(always)]
            fn next_back(&mut self) -> Option<Self::Item> {
                if let Some(vw) = <$val as Schema>::FIXED_SIZE {
                    let st = ($kskip).wrapping_add(vw);
                    let su = st as usize;
                    if self.rem.len() < su {
                        return None;
                    }
                    let split = self.rem.len().wrapping_sub(su);
                    let (head, slot) = self.rem.split_at(split);
                    self.rem = head;
                    self.end = self.end.wrapping_sub(1);
                    return Some(self.decode_slot(slot, self.end, st));
                }
                if self.index >= self.end {
                    return None;
                }
                self.end = self.end.wrapping_sub(1);
                let ($inner, $idx, $count) = (self.inner, self.end, self.count);
                Some($var_body)
            }
            #[inline(always)]
            fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
                let rem = (self.end - self.index) as usize;
                if n >= rem {
                    self.end = self.index;
                    self.rem = &[];
                    return None;
                }
                if let Some(vw) = <$val as Schema>::FIXED_SIZE {
                    let su = ($kskip).wrapping_add(vw) as usize;
                    let keep = self.rem.len().wrapping_sub(n.wrapping_mul(su));
                    self.rem = &self.rem[..keep];
                }
                self.end = self.end.wrapping_sub(n as u32);
                self.next_back()
            }
        }
        impl<'a, $($igen)*> ExactSizeIterator for $iter<'a, $($arg),*> {}
    };
}

macro_rules! fwd_mut {
    ($($(#[$m:meta])* pub fn $name:ident(&self $(, $a:ident: $t:ty)*) -> $ret:ty;)*) => {
        $($(#[$m])* #[inline] pub fn $name(&self $(, $a: $t)*) -> $ret { self.as_ref()?.$name($($a),*) })*
    };
}

// ============================================================================
// 1. FlatList<T> (Fixed & Variable, 0% Rent Overhead)
// ============================================================================

impl<T: Fixed> FlatList<T> {
    /// Exact spare bytes needed to append `count` fixed-width elements.
    pub const fn push_bytes(count: u32) -> Result<u32> {
        mul(count, T::SIZE)
    }
}
impl<T: Schema> FlatList<T> {
    /// Worst-case spare bytes needed to append one variable element of `item_bytes` bytes.
    pub const fn push_var_bytes(item_bytes: u32) -> Result<u32> {
        add(item_bytes, 4)
    }
}

impl<T: Schema> Schema for FlatList<T> {
    schema_var_head!(
        &'a [T::Init<'a>],
        FlatListRef<T>,
        FlatListMut<'a, T>,
        T::DEPTH.saturating_add(1)
    );

    fn validate(bytes: &[u8]) -> Result<()> {
        let (len, count) = (checked_u32(bytes.len())?, read_u32(bytes, 0)?);
        if let Some(w) = T::FIXED_SIZE {
            exact_len(len, madd(4, count, w)?)?;
            if T::NEEDS_VALIDATION {
                for i in 0..count {
                    let s = 4 + i * w;
                    T::validate(&bytes[s as usize..(s + w) as usize]).map_err(|e| e.rebase(s))?;
                }
            }
            return Ok(());
        }
        validate_var_dir::<T>(bytes, count, 0, true)
    }
    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        let count = checked_u32(init.len())?;
        if let Some(w) = T::FIXED_SIZE {
            return madd(4, count, w);
        }
        if count == 0 {
            return Ok(4);
        }
        let mut total = madd(4, count - 1, 4)?;
        for item in *init {
            total = add(total, T::measure(item)?)?;
        }
        Ok(total)
    }
    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        if let Some(w) = T::FIXED_SIZE {
            let count = checked_u32(init.len())?;
            exact_len(checked_u32(dst.len())?, madd(4, count, w)?)?;
            dst[0..4].copy_from_slice(&count.to_le_bytes());
            let ws = w as usize;
            for (i, item) in init.iter().enumerate() {
                T::encode(item, &mut dst[4 + i * ws..4 + (i + 1) * ws])?;
            }
            return Ok(());
        }
        encode_var_dir::<T, _>(dst, init, 0, true, |_, _| {}, |v| v)
    }
}

impl_collection_common!(
    schema = FlatList [T], ref_ty = FlatListRef [T: Schema], mut_ty = FlatListMut [T: Schema],
    impl_gen = [T: Schema], args = [T], marker = T, len_fn = count_hdr,
    ref_doc = "Zero-copy immutable view over a [`FlatList<T>`].",
    mut_doc = "In-place mutable handle for a [`FlatList<T>`]."
);

impl<'a, T: Schema> FlatListRef<'a, T> {
    /// Reads element `index`, returning `Ok(None)` when `index >= len()`.
    pub fn get(&self, index: u32) -> Result<Option<T::Ref<'a>>> {
        let count = self.len()?;
        if index >= count {
            return Ok(None);
        }
        let s = if let Some(w) = T::FIXED_SIZE {
            if self.bytes.len() != madd(4, count, w)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            sp(4 + index * w, 4 + (index + 1) * w)
        } else {
            var_dir_span(self.bytes, 4, count, 4, 0, true, index)
                .map_err(|e| e.rebase(self.base))?
        };
        Ok(Some(open_at::<T>(self.bytes, self.base, s)?))
    }
    #[inline(always)]
    fn get_validated(&self, index: u32, count: u32) -> Result<T::Ref<'a>> {
        let s = if let Some(w) = T::FIXED_SIZE {
            let st = 4 + index * w;
            sp(st, st + w)
        } else {
            var_dir_span(self.bytes, 4, count, 4, 0, true, index)
                .map_err(|e| e.rebase(self.base))?
        };
        open_at::<T>(self.bytes, self.base, s)
    }
    /// Returns an iterator over all elements in index order.
    pub fn iter(&self) -> Result<FlatListIter<'a, T>> {
        let count = self.len()?;
        let rem = if let Some(w) = T::FIXED_SIZE {
            if self.bytes.len() != madd(4, count, w)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            &self.bytes[4..]
        } else {
            if count == 0 {
                if self.bytes.len() != 4 {
                    return Err(err_at(K::InvalidBoundary, self.base));
                }
            } else {
                let pstart = madd(4, count - 1, 4)? as usize;
                if self.bytes.len() < pstart {
                    return Err(err_at(
                        K::Truncated,
                        add(self.base, checked_u32(self.bytes.len())?)?,
                    ));
                }
            }
            &[]
        };
        Ok(FlatListIter {
            inner: *self,
            rem,
            index: 0,
            end: count,
            count,
        })
    }
}

impl_strided_iter!(
    iter = FlatListIter [T: Schema], ref_ty = FlatListRef [T], impl_gen = [T: Schema],
    val_ty = T, key_skip = 0u32,
    doc = "Zero-allocation iterator over a [`FlatListRef<'a, T>`].",
    var_get = |list, idx, c| list.get_validated(idx, c)
);

impl<'a, T: Schema> FlatListMut<'a, T> {
    fwd_mut!(
        /// Reads element `index`, returning `Ok(None)` when `index >= len()`.
        pub fn get(&self, index: u32) -> Result<Option<T::Ref<'_>>>;
        /// Returns an iterator over all elements.
        pub fn iter(&self) -> Result<FlatListIter<'_, T>>;
    );

    /// Appends one element to the end of the list.
    pub fn push(&mut self, value: T::Init<'_>) -> Result<()> {
        let (s, c) = count_span(&self.region)?;
        let patch = cp(s.start, add(c, 1)?);
        let slot = if let Some(w) = T::FIXED_SIZE {
            check_fixed_span(&self.region, s, c, w)?;
            self.region
                .splice_reserve_subspan(sp(s.end, s.end), w, patch, None)?
        } else {
            let vl = T::measure(&value)?;
            if c == 0 {
                if s.end != s.start + 4 {
                    return bad(K::InvalidBoundary, self.region.fixed_base, s.start + 4);
                }
                self.region
                    .splice_reserve_subspan(sp(s.end, s.end), vl, patch, None)?
            } else {
                let de = madd(s.start + 4, c - 1, 4)?;
                if de > s.end {
                    return bad(K::Truncated, self.region.fixed_base, s.end);
                }
                self.region.splice_indexed_subspan(
                    sp(de, de),
                    &(s.end - de).to_le_bytes(),
                    sp(s.end, s.end),
                    vl,
                    patch,
                    None,
                )?
            }
        };
        encode_slot::<T>(self.region.var, slot, &value)
    }

    /// Overwrites element `index` in place (zero-splice fast path when lengths match).
    pub fn set(&mut self, index: u32, value: T::Init<'_>) -> Result<()> {
        let (s, c) = count_span(&self.region)?;
        if index >= c {
            return Err(err(K::IndexOutOfBounds));
        }
        if let Some(w) = T::FIXED_SIZE {
            check_fixed_span(&self.region, s, c, w)?;
            let at = s.start.wrapping_add(4).wrapping_add(index.wrapping_mul(w));
            return encode_slot::<T>(self.region.var, sp(at, at.wrapping_add(w)), &value);
        }
        let item = region_var_item(&self.region, s, c, 4, 0, true, index)?;
        let nl = T::measure(&value)?;
        if item.end - item.start == nl {
            return encode_slot::<T>(self.region.var, item, &value);
        }
        let plen = s.end - (s.start + 4 + (c - 1) * 4);
        let ex = (index + 1 < c).then(|| dr(s.start + 4 + index * 4, c - 1 - index, 4, plen));
        let slot = self.region.splice_reserve_subspan(item, nl, None, ex)?;
        encode_slot::<T>(self.region.var, slot, &value)
    }

    /// Removes element `index`, preserving order of remaining elements.
    pub fn remove(&mut self, index: u32) -> Result<()> {
        let (s, c) = count_span(&self.region)?;
        if index >= c {
            return Err(err(K::IndexOutOfBounds));
        }
        if c == 1 {
            return self.clear();
        }
        let patch = cp(s.start, c - 1);
        if let Some(w) = T::FIXED_SIZE {
            check_fixed_span(&self.region, s, c, w)?;
            let at = s.start.wrapping_add(4).wrapping_add(index.wrapping_mul(w));
            self.region
                .splice_reserve_subspan(sp(at, at.wrapping_add(w)), 0, patch, None)?;
            return Ok(());
        }
        let item = region_var_item(&self.region, s, c, 4, 0, true, index)?;
        let de = s.start + 4 + (c - 1) * 4;
        let (dt, sr) = if index + 1 == c {
            (sp(de - 4, de), None)
        } else {
            let (ds, rem) = (s.start + 4 + index * 4, c - 2 - index);
            (
                sp(ds, ds + 4),
                (rem > 0).then(|| dr(ds + 4, rem, 4, s.end - de)),
            )
        };
        self.region
            .splice_indexed_subspan(dt, &[], item, 0, patch, sr)?;
        Ok(())
    }

    /// Consumes `self` and descends into element `index` as `T::Mut<'a>`.
    pub fn at_mut(self, index: u32) -> Result<T::Mut<'a>>
    where
        T: MutFromRegion,
    {
        let (s, c) = count_span(&self.region)?;
        if index >= c {
            return Err(err(K::IndexOutOfBounds));
        }
        if let Some(w) = T::FIXED_SIZE {
            check_fixed_span(&self.region, s, c, w)?;
            let at = s.start.wrapping_add(4).wrapping_add(index.wrapping_mul(w));
            return T::from_var_region(self.region.descend_fixed_leaf(sp(at, at.wrapping_add(w))));
        }
        let item = region_var_item(&self.region, s, c, 4, 0, true, index)?;
        let ex = if index + 1 < c {
            let plen = s.end - (s.start + 4 + (c - 1) * 4);
            Some(AncestorRun::new(
                s.start + 4 + index * 4,
                c - 1 - index,
                4,
                self.region.var_used() - plen,
                true,
            )?)
        } else {
            None
        };
        T::from_var_region(self.region.descend_to(item, ex)?)
    }
}

impl<'a, T: Fixed> FlatListMut<'a, T> {
    /// Pops and returns the last element, or `Ok(None)` if empty.
    pub fn pop(&mut self) -> Result<Option<T>> {
        let (s, c) = fixed_span(&self.region, T::SIZE)?;
        if c == 0 {
            return Ok(None);
        }
        let last = s.end - T::SIZE;
        let off = add(self.region.fixed_base, last)?;
        let val = T::decode(&self.region.active_var()[last as usize..s.end as usize])
            .map_err(|e| e.rebase(off))?;
        self.region
            .splice_reserve_subspan(sp(last, s.end), 0, cp(s.start, c - 1), None)?;
        Ok(Some(val))
    }
    /// Appends a slice of fixed elements in one atomic splice.
    pub fn extend(&mut self, values: &[T]) -> Result<()> {
        let (s, c) = fixed_span(&self.region, T::SIZE)?;
        if values.is_empty() {
            return Ok(());
        }
        let n = checked_u32(values.len())?;
        let slot = self.region.splice_reserve_subspan(
            sp(s.end, s.end),
            mul(n, T::SIZE)?,
            cp(s.start, add(c, n)?),
            None,
        )?;
        let (w, dst) = (
            T::SIZE as usize,
            &mut self.region.var[slot.start as usize..slot.end as usize],
        );
        for (i, v) in values.iter().enumerate() {
            v.encode_into(&mut dst[i * w..(i + 1) * w]);
        }
        Ok(())
    }
    /// Removes and returns element `index` in `O(1)` by moving the final element into its slot.
    pub fn swap_remove(&mut self, index: u32) -> Result<T> {
        let (s, c) = fixed_span(&self.region, T::SIZE)?;
        if index >= c {
            return Err(err(K::IndexOutOfBounds));
        }
        let w = T::SIZE;
        let tgt = s.start.wrapping_add(4).wrapping_add(index.wrapping_mul(w));
        let last = s.end.wrapping_sub(w);
        let off = add(self.region.fixed_base, tgt)?;
        let removed =
            T::decode(&self.region.active_var()[tgt as usize..tgt.wrapping_add(w) as usize])
                .map_err(|e| e.rebase(off))?;
        let patch = cp(s.start, c.wrapping_sub(1));
        if index.wrapping_add(1) < c {
            self.region.preflight_ancestors(-(w as i64), last, patch)?;
            let (left, right) = self.region.var.split_at_mut(last as usize);
            left[tgt as usize..tgt.wrapping_add(w) as usize].copy_from_slice(&right[..w as usize]);
        }
        self.region
            .splice_reserve_subspan(sp(last, s.end), 0, patch, None)?;
        Ok(removed)
    }
    /// Truncates the list to at most `new_len` elements.
    pub fn truncate(&mut self, new_len: u32) -> Result<()> {
        let (s, c) = fixed_span(&self.region, T::SIZE)?;
        if new_len >= c {
            return Ok(());
        }
        self.region.splice_reserve_subspan(
            sp(madd(s.start + 4, new_len, T::SIZE)?, s.end),
            0,
            cp(s.start, new_len),
            None,
        )?;
        Ok(())
    }
    /// Overwrites every element in place with `value` in one pass with zero heap allocation.
    pub fn fill(&mut self, value: T) -> Result<()> {
        let (s, c) = fixed_span(&self.region, T::SIZE)?;
        if c == 0 {
            return Ok(());
        }
        let slice = &mut self.region.var[s.start.wrapping_add(4) as usize..s.end as usize];
        fill_strided(slice, T::SIZE as usize, 0, value);
        Ok(())
    }
    /// Simultaneously borrows `N` pairwise-disjoint fixed element handles in place.
    pub fn get_disjoint_mut<const N: usize>(
        &mut self,
        indices: [u32; N],
    ) -> Result<[FixedMut<'_, T>; N]> {
        let (s, c) = fixed_span(&self.region, T::SIZE)?;
        disjoint_fixed(self.region.var, s, c, &indices, T::SIZE as usize, 0)
    }
}

// ============================================================================
// 2. ChunkedList<T, const B: usize = 32>
// ============================================================================

impl<T: Schema, const B: usize> ChunkedList<T, B> {
    /// Worst-case spare bytes needed to append one element of `item_bytes` bytes.
    pub const fn push_bytes(item_bytes: u32) -> Result<u32> {
        let promo = (Self::BLOCK_SIZE as u32) * 2;
        add(item_bytes, if promo > 10 { promo } else { 10 })
    }
}

impl<T: Schema, const B: usize> Schema for ChunkedList<T, B> {
    schema_var_head!(&'a [T::Init<'a>], ChunkedListRef<T, B>, ChunkedListMut<'a, T, B>, T::DEPTH.saturating_add(1));

    fn validate(bytes: &[u8]) -> Result<()> {
        if T::IS_STR {
            chunked_list::validate_chunked_str_list(bytes, Self::BLOCK_SIZE)?;
            return Ok(());
        }
        if chunked_list::validate_chunked_list_structure(bytes, Self::BLOCK_SIZE)? == 0 {
            return Ok(());
        }
        let (cc, mut pe) = (u32le(bytes, 4), 0usize);
        let cbase = 8 + ((cc - 1) as usize) * 8;
        for c in 0..cc {
            let re = if c + 1 < cc {
                u32le(bytes, 12 + (c as usize) * 8) as usize
            } else {
                bytes.len() - cbase
            };
            let (cs, hdr) = (cbase + pe, u16le(bytes, cbase + pe));
            let (n, wide) = (
                (hdr & chunked_list::CHUNK_COUNT_MASK) as usize,
                (hdr & chunked_list::WIDE_CHUNK_FLAG) != 0,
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
                if !T::NEEDS_VALIDATION {
                    if let Some(w) = T::FIXED_SIZE {
                        if end - prev != w as usize {
                            return Err(
                                exact_len_error(end - prev, w as usize).rebase((ps + prev) as u32)
                            );
                        }
                    } else {
                        T::validate(&bytes[ps + prev..ps + end])
                            .map_err(|e| e.rebase((ps + prev) as u32))?;
                    }
                } else {
                    T::validate(&bytes[ps + prev..ps + end])
                        .map_err(|e| e.rebase((ps + prev) as u32))?;
                }
                prev = end;
            }
            pe = re;
        }
        Ok(())
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        if checked_u32(init.len())? == 0 {
            return Ok(4);
        }
        let blk = Self::BLOCK_SIZE as usize;
        let mut tot = madd(8, init.len().div_ceil(blk) as u32 - 1, 8)?;
        for ch in init.chunks(blk) {
            let (dir, plen, _) = chunk_dims::<T>(ch)?;
            tot = add(add(tot, dir)?, plen)?;
        }
        Ok(tot)
    }

    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        let (count, dlen) = (checked_u32(init.len())?, checked_u32(dst.len())?);
        if count == 0 {
            exact_len(dlen, 4)?;
            dst[0..4].fill(0);
            return Ok(());
        }
        let blk = Self::BLOCK_SIZE as usize;
        let cc = init.len().div_ceil(blk) as u32;
        let cbase = madd(8, cc - 1, 8)?;
        if dlen < cbase {
            return Err(err_at(K::Truncated, dlen));
        }
        let w32 = |d: &mut [u8], o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
        w32(dst, 0, count);
        w32(dst, 4, cc);
        let (mut crel, mut cum) = (0u32, 0u32);
        for (c, ch) in init.chunks(blk).enumerate() {
            let (dir, plen, wide) = chunk_dims::<T>(ch)?;
            let nrel = add(add(crel, dir)?, plen)?;
            if add(cbase, nrel)? > dlen {
                return Err(err_at(K::Truncated, dlen));
            }
            let (cs, n) = ((cbase + crel) as usize, ch.len() as u16);
            let hdr = if wide {
                n | chunked_list::WIDE_CHUNK_FLAG
            } else {
                n
            };
            dst[cs..cs + 2].copy_from_slice(&hdr.to_le_bytes());
            let mut cur = 0u32;
            for (l, item) in ch.iter().enumerate() {
                let len = T::measure(item)?;
                let s = cs + dir as usize + cur as usize;
                T::encode(item, &mut dst[s..s + len as usize])?;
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
}

impl_collection_common!(
    schema = ChunkedList [T, B],
    ref_ty = ChunkedListRef [T: Schema, const B: usize = 32],
    mut_ty = ChunkedListMut [T: Schema, const B: usize = 32],
    impl_gen = [T: Schema, const B: usize], args = [T, B], marker = T, len_fn = count_hdr,
    ref_doc = "Zero-copy immutable view over a [`ChunkedList<T, B>`].",
    mut_doc = "In-place mutable handle for a [`ChunkedList<T, B>`]."
);

/// Sequential chunk cursor shared by [`ChunkedListIter`] and [`ChunkedStrIter`].
#[derive(Clone, Copy)]
struct ChunkCursor<'a> {
    bytes: &'a [u8],
    base: u32,
    max_items: u16,
    total_count: u32,
    cum_items: u32,
    remaining: u32,
    chunk_idx: u32,
    chunk_count: u32,
    cbase: usize,
    chunk_start: usize,
    chunk_end: usize,
    payload_start: usize,
    chunk_items: usize,
    item_in_chunk: usize,
    wide: bool,
    prev_rel: usize,
}

impl<'a> ChunkCursor<'a> {
    fn new(bytes: &'a [u8], base: u32, max_items: u16) -> Result<Self> {
        let len = checked_u32(bytes.len())?;
        let count = count_hdr(bytes).map_err(|e| e.rebase(base))?;
        if count == 0 {
            if bytes.len() != 4 {
                return Err(err_at(K::InvalidBoundary, base));
            }
            return Ok(Self {
                bytes,
                base,
                max_items,
                total_count: 0,
                cum_items: 0,
                remaining: 0,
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
            });
        }
        if bytes.len() < 8 {
            return Err(err_at(K::Truncated, add(base, len)?));
        }
        let chunk_count = u32le(bytes, 4);
        if chunk_count == 0
            || chunk_count > count
            || (count as u64) > (chunk_count as u64) * (max_items as u64)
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
            max_items,
            total_count: count,
            cum_items: 0,
            remaining: count,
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
        })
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
            return Err(err_at(K::Truncated, add(self.base, cs as u32)?));
        }
        let hdr = u16le(self.bytes, cs);
        let n = (hdr & chunked_list::CHUNK_COUNT_MASK) as usize;
        let wide = (hdr & chunked_list::WIDE_CHUNK_FLAG) != 0;
        if n == 0 || n > self.max_items as usize || (n as u32) != expected_n {
            return Err(err_at(K::InvalidBoundary, add(self.base, cs as u32)?));
        }
        let dir = 2 + (n - 1) * if wide { 4 } else { 2 };
        let ps = cs + dir;
        if ps > ce {
            return Err(err_at(K::InvalidBoundary, add(self.base, cs as u32)?));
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
        Ok(())
    }

    #[inline(always)]
    fn next_rel(&mut self) -> Result<(usize, usize, bool)> {
        let mut entered = false;
        if self.item_in_chunk >= self.chunk_items {
            self.load_next_chunk()?;
            entered = true;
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
        self.remaining -= 1;
        Ok((start_rel, end_rel, entered))
    }
}

impl<'a, T: Schema, const B: usize> ChunkedListRef<'a, T, B> {
    /// Looks up element `index` via Verus-verified [`chunked_list::lookup_item`].
    pub fn get(&self, index: u32) -> Result<Option<T::Ref<'a>>> {
        if index >= self.len()? {
            return Ok(None);
        }
        let loc = chunked_list::lookup_item(self.bytes, index, ChunkedList::<T, B>::BLOCK_SIZE)
            .map_err(|e| e.rebase(self.base))?;
        Ok(Some(open_at::<T>(self.bytes, self.base, loc.item_span)?))
    }
    /// Returns a sequential `O(1)`-per-item chunk-cursor iterator over all items in index order.
    pub fn iter(&self) -> Result<ChunkedListIter<'a, T, B>> {
        let cur = ChunkCursor::new(self.bytes, self.base, ChunkedList::<T, B>::BLOCK_SIZE)?;
        Ok(ChunkedListIter {
            cur,
            _marker: PhantomData,
        })
    }
}

impl<'a, const B: usize> ChunkedListRef<'a, Str, B> {
    /// Runs Verus-verified chunk-batched UTF-8 validation (1 scan per chunk).
    pub fn validate_str_batched(&self) -> Result<u32> {
        chunked_list::validate_chunked_str_list(self.bytes, ChunkedList::<Str, B>::BLOCK_SIZE)
            .map_err(|e| e.rebase(self.base))
    }
    /// Returns a chunk-batched UTF-8 string iterator (1 UTF-8 scan per chunk instead of per string).
    pub fn iter_str(&self) -> Result<ChunkedStrIter<'a, B>> {
        let cur = ChunkCursor::new(self.bytes, self.base, ChunkedList::<Str, B>::BLOCK_SIZE)?;
        Ok(ChunkedStrIter { cur, chunk_str: "" })
    }
}

/// Zero-allocation sequential iterator over a [`ChunkedListRef<'a, T, B>`].
pub struct ChunkedListIter<'a, T: Schema, const B: usize = 32> {
    cur: ChunkCursor<'a>,
    _marker: PhantomData<T>,
}

impl<'a, T: Schema, const B: usize> Iterator for ChunkedListIter<'a, T, B> {
    type Item = Result<T::Ref<'a>>;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.cur.remaining == 0 {
            return None;
        }
        let (s, e, _) = match self.cur.next_rel() {
            Ok(v) => v,
            Err(err) => {
                self.cur.remaining = 0;
                return Some(Err(err));
            }
        };
        let abs_s = (self.cur.payload_start + s) as u32;
        let abs_e = (self.cur.payload_start + e) as u32;
        Some(open_at::<T>(
            self.cur.bytes,
            self.cur.base,
            sp(abs_s, abs_e),
        ))
    }
    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.cur.remaining as usize;
        (rem, Some(rem))
    }
}
impl<T: Schema, const B: usize> ExactSizeIterator for ChunkedListIter<'_, T, B> {}

/// Zero-allocation chunk-batched UTF-8 iterator over a [`ChunkedListRef<'a, Str, B>`].
pub struct ChunkedStrIter<'a, const B: usize = 32> {
    cur: ChunkCursor<'a>,
    chunk_str: &'a str,
}

impl<'a, const B: usize> Iterator for ChunkedStrIter<'a, B> {
    type Item = Result<&'a str>;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.cur.remaining == 0 {
            return None;
        }
        let (s, e, entered) = match self.cur.next_rel() {
            Ok(v) => v,
            Err(err) => {
                self.cur.remaining = 0;
                return Some(Err(err));
            }
        };
        if entered {
            let raw = &self.cur.bytes[self.cur.payload_start..self.cur.chunk_end];
            match core::str::from_utf8(raw) {
                Ok(valid) => self.chunk_str = valid,
                Err(err) => {
                    self.cur.remaining = 0;
                    let at = (self.cur.payload_start + err.valid_up_to()) as u32;
                    return Some(Err(err_at(K::InvalidUtf8, at).rebase(self.cur.base)));
                }
            }
        }
        match self.chunk_str.get(s..e) {
            Some(str_slice) => Some(Ok(str_slice)),
            None => {
                self.cur.remaining = 0;
                let bad_rel = if !self.chunk_str.is_char_boundary(e) {
                    e
                } else {
                    s
                };
                let at = (self.cur.payload_start + bad_rel) as u32;
                Some(Err(err_at(K::InvalidUtf8, at).rebase(self.cur.base)))
            }
        }
    }
    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.cur.remaining as usize;
        (rem, Some(rem))
    }
}
impl<const B: usize> ExactSizeIterator for ChunkedStrIter<'_, B> {}

impl<'a, T: Schema, const B: usize> ChunkedListMut<'a, T, B> {
    fwd_mut!(
        /// Reads element `index`, returning `Ok(None)` when `index >= len()`.
        pub fn get(&self, index: u32) -> Result<Option<T::Ref<'_>>>;
        /// Returns a sequential iterator over all elements.
        pub fn iter(&self) -> Result<ChunkedListIter<'_, T, B>>;
    );
    fn edit(
        &mut self,
        in_place: bool,
        mut f: impl FnMut(&mut [u8], u32, u16) -> Result<u32>,
    ) -> Result<()> {
        let bs = ChunkedList::<T, B>::BLOCK_SIZE;
        self.region
            .edit_growable_in_place(in_place, |b, u| Ok((f(b, u, bs)?, ())))
    }
    /// Appends `value` via Verus-verified [`chunked_list::push_item`].
    pub fn push(&mut self, value: T::Init<'_>) -> Result<()> {
        with_encoded::<T, ()>(&value, |raw| {
            self.edit(false, |b, u, bs| chunked_list::push_item(b, u, raw, bs))
        })
    }
    /// Replaces element `index` via Verus-verified [`chunked_list::replace_item`].
    pub fn replace(&mut self, index: u32, value: T::Init<'_>) -> Result<()> {
        with_encoded::<T, ()>(&value, |raw| {
            self.edit(true, |b, u, bs| {
                chunked_list::replace_item(b, u, index, raw, bs)
            })
        })
    }
    /// Removes element `index` via Verus-verified [`chunked_list::remove_item`].
    pub fn remove(&mut self, index: u32) -> Result<()> {
        self.edit(true, |b, u, bs| chunked_list::remove_item(b, u, index, bs))
    }
    /// Splits chunk `chunk_idx` via Verus-verified [`chunked_list::split_chunk_in_place`].
    pub fn split_chunk(&mut self, chunk_idx: u32) -> Result<()> {
        self.edit(false, |b, u, bs| {
            chunked_list::split_chunk_in_place(b, u, chunk_idx, bs)
        })
    }
}
impl<const B: usize> ChunkedListMut<'_, Str, B> {
    fwd_mut!(
        /// Runs Verus-verified chunk-batched UTF-8 validation (1 scan per chunk).
        pub fn validate_str_batched(&self) -> Result<u32>;
        /// Returns a chunk-batched UTF-8 string iterator (1 UTF-8 scan per chunk).
        pub fn iter_str(&self) -> Result<ChunkedStrIter<'_, B>>;
    );
}

// ============================================================================
// 3. FlatMap<K, V> & FlatSet<K> (Shared Sorted Fixed-Key Core)
// ============================================================================

#[inline(always)]
fn flat_search<KeyT: FixedKey>(
    bytes: &[u8],
    base: u32,
    stride: u32,
    exact: bool,
    key: &KeyT,
) -> Result<(u32, u32, bool)> {
    if bytes.len() < 4 {
        return Err(err_at(K::Truncated, base));
    }
    let count = u32le(bytes, 0);
    let need_u64 = 4u64.wrapping_add((count as u64).wrapping_mul(stride as u64));
    if need_u64 > u32::MAX as u64 {
        return Err(err(K::ArithmeticOverflow));
    }
    let need = need_u64 as usize;
    if (exact && bytes.len() != need) || (!exact && bytes.len() < need) {
        return Err(err_at(
            if exact {
                K::InvalidBoundary
            } else {
                K::Truncated
            },
            base,
        ));
    }
    let (idx, found) = with_fixed_key(key, |kb| {
        Ok(bsearch_strided(
            &bytes[4..],
            count,
            KeyT::SIZE as usize,
            stride as usize,
            kb,
        ))
    })?;
    Ok((count, idx, found))
}

fn flat_fixed_insert<KeyT: FixedKey>(
    r: &mut VarRegion<'_>,
    key: KeyT,
    vw: u32,
    allow_upd: bool,
    enc: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<bool> {
    let s = r.span()?;
    let (base, kw, stride) = (
        add(r.fixed_base, s.start)?,
        KeyT::SIZE,
        add(KeyT::SIZE, vw)?,
    );
    let (c, idx, found) = flat_search(
        &r.active_var()[s.start as usize..s.end as usize],
        base,
        stride,
        true,
        &key,
    )?;
    let pos = s
        .start
        .wrapping_add(4)
        .wrapping_add(idx.wrapping_mul(stride));
    if found {
        if allow_upd {
            let vs = pos.wrapping_add(kw) as usize;
            enc(&mut r.var[vs..vs.wrapping_add(vw as usize)])?;
        }
        return Ok(false);
    }
    let slot = r.splice_reserve_subspan(sp(pos, pos), stride, cp(s.start, add(c, 1)?), None)?;
    let dst = &mut r.var[slot.start as usize..slot.end as usize];
    key.encode_key(&mut dst[..kw as usize]);
    enc(&mut dst[kw as usize..])?;
    Ok(true)
}

fn flat_fixed_remove<KeyT: FixedKey>(r: &mut VarRegion<'_>, key: &KeyT, vw: u32) -> Result<bool> {
    let s = r.span()?;
    let (base, stride) = (add(r.fixed_base, s.start)?, add(KeyT::SIZE, vw)?);
    let (c, idx, found) = flat_search(
        &r.active_var()[s.start as usize..s.end as usize],
        base,
        stride,
        true,
        key,
    )?;
    if !found {
        return Ok(false);
    }
    let pos = s
        .start
        .wrapping_add(4)
        .wrapping_add(idx.wrapping_mul(stride));
    r.splice_reserve_subspan(
        sp(pos, pos.wrapping_add(stride)),
        0,
        cp(s.start, c.wrapping_sub(1)),
        None,
    )?;
    Ok(true)
}

impl<KeyT: FixedKey, V: Fixed> FlatMap<KeyT, V> {
    /// Exact spare bytes needed to insert `count` fixed `(K, V)` entries.
    pub const fn insert_bytes(count: u32) -> Result<u32> {
        match KeyT::SIZE.checked_add(V::SIZE) {
            Some(s) => mul(count, s),
            None => Err(err(K::ArithmeticOverflow)),
        }
    }
}
impl<KeyT: FixedKey, V: Schema> FlatMap<KeyT, V> {
    /// Exact spare bytes needed to insert one variable-value entry of `val_bytes` bytes.
    pub const fn insert_var_bytes(val_bytes: u32) -> Result<u32> {
        match KeyT::SIZE.checked_add(4) {
            Some(d) => add(d, val_bytes),
            None => Err(err(K::ArithmeticOverflow)),
        }
    }
}

impl<KeyT: FixedKey, V: Schema> Schema for FlatMap<KeyT, V> {
    schema_var_head!(&'a [(KeyT, V::Init<'a>)], FlatMapRef<KeyT, V>, FlatMapMut<'a, KeyT, V>, Self::WIRE_DESCRIPTOR.depth());

    fn validate(bytes: &[u8]) -> Result<()> {
        let (len, c, kw) = (checked_u32(bytes.len())?, read_u32(bytes, 0)?, KeyT::SIZE);
        if let Some(vw) = V::FIXED_SIZE {
            let stride = add(kw, vw)?;
            exact_len(len, madd(4, c, stride)?)?;
            validate_strided_keys::<KeyT>(&bytes[4..], c, stride as usize, 4)?;
            if V::NEEDS_VALIDATION {
                for i in 0..c {
                    let vs = 4 + i * stride + kw;
                    V::validate(&bytes[vs as usize..(vs + vw) as usize])
                        .map_err(|e| e.rebase(vs))?;
                }
            }
            return Ok(());
        }
        let stride = add(kw, 4)?;
        let ps = madd(4, c, stride)?;
        if len < ps {
            return Err(err_at(K::Truncated, len));
        }
        validate_strided_keys::<KeyT>(&bytes[4..ps as usize], c, stride as usize, 4)?;
        validate_var_dir::<V>(bytes, c, kw, false)
    }
    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        let c = checked_u32(init.len())?;
        check_sorted_keys(init, |(k, _)| *k)?;
        if let Some(vw) = V::FIXED_SIZE {
            return madd(4, c, add(KeyT::SIZE, vw)?);
        }
        let mut tot = madd(4, c, add(KeyT::SIZE, 4)?)?;
        for (_, v) in *init {
            tot = add(tot, V::measure(v)?)?;
        }
        Ok(tot)
    }
    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        check_sorted_keys(init, |(k, _)| *k)?;
        if let Some(vw) = V::FIXED_SIZE {
            let (c, stride) = (checked_u32(init.len())?, add(KeyT::SIZE, vw)?);
            exact_len(checked_u32(dst.len())?, madd(4, c, stride)?)?;
            dst[0..4].copy_from_slice(&c.to_le_bytes());
            let (kw, su) = (KeyT::SIZE as usize, stride as usize);
            for (i, (k, v)) in init.iter().enumerate() {
                let off = 4 + i * su;
                (*k).encode_key(&mut dst[off..off + kw]);
                V::encode(v, &mut dst[off + kw..off + su])?;
            }
            return Ok(());
        }
        encode_var_dir::<V, _>(
            dst,
            init,
            KeyT::SIZE,
            false,
            |(k, _), d| (*k).encode_key(d),
            |(_, v)| v,
        )
    }
}

impl_collection_common!(
    schema = FlatMap [KeyT, V], ref_ty = FlatMapRef [KeyT: FixedKey, V: Schema], mut_ty = FlatMapMut [KeyT: FixedKey, V: Schema],
    impl_gen = [KeyT: FixedKey, V: Schema], args = [KeyT, V], marker = (KeyT, V), len_fn = count_hdr,
    ref_doc = "Zero-copy immutable view over a [`FlatMap<K, V>`].",
    mut_doc = "In-place mutable handle for a [`FlatMap<K, V>`]."
);

impl<'a, KeyT: FixedKey, V: Schema> FlatMapRef<'a, KeyT, V> {
    fn search(&self, key: &KeyT) -> Result<(u32, u32, bool)> {
        let (st, ex) = match V::FIXED_SIZE {
            Some(vw) => (add(KeyT::SIZE, vw)?, true),
            None => (add(KeyT::SIZE, 4)?, false),
        };
        flat_search(self.bytes, self.base, st, ex, key)
    }
    /// Looks up `key` in `O(log n)` time.
    pub fn get(&self, key: &KeyT) -> Result<Option<V::Ref<'a>>> {
        let (c, idx, found) = self.search(key)?;
        if !found {
            return Ok(None);
        }
        let kw = KeyT::SIZE;
        let s = if let Some(vw) = V::FIXED_SIZE {
            let st = 4 + idx * (kw + vw) + kw;
            sp(st, st + vw)
        } else {
            var_dir_span(self.bytes, 4, c, add(kw, 4)?, kw, false, idx)
                .map_err(|e| e.rebase(self.base))?
        };
        Ok(Some(open_at::<V>(self.bytes, self.base, s)?))
    }
    #[inline(always)]
    fn entry_at_validated(&self, idx: u32, c: u32) -> Result<(KeyT, V::Ref<'a>)> {
        let kw = KeyT::SIZE;
        let (ks, vs) = if let Some(vw) = V::FIXED_SIZE {
            let st = add(kw, vw)?;
            let ks = 4 + idx * st;
            (ks, sp(ks + kw, ks + st))
        } else {
            let st = add(kw, 4)?;
            let vs = var_dir_span(self.bytes, 4, c, st, kw, false, idx)
                .map_err(|e| e.rebase(self.base))?;
            (4 + idx * st, vs)
        };
        let koff = add(self.base, ks)?;
        let k = KeyT::decode_fixed_key(&self.bytes[ks as usize..(ks + kw) as usize])
            .map_err(|e| e.rebase(koff))?;
        Ok((k, open_at::<V>(self.bytes, self.base, vs)?))
    }
    #[inline(always)]
    fn value_at_validated(&self, idx: u32, c: u32) -> Result<V::Ref<'a>> {
        let kw = KeyT::SIZE;
        let vs = if let Some(vw) = V::FIXED_SIZE {
            let st = add(kw, vw)?;
            let vs = 4 + idx * st + kw;
            sp(vs, vs + vw)
        } else {
            let st = add(kw, 4)?;
            var_dir_span(self.bytes, 4, c, st, kw, false, idx).map_err(|e| e.rebase(self.base))?
        };
        open_at::<V>(self.bytes, self.base, vs)
    }
    #[inline]
    fn entry_at(&self, idx: u32, c: u32) -> Result<(KeyT, V::Ref<'a>)> {
        if let Some(vw) = V::FIXED_SIZE {
            let st = add(KeyT::SIZE, vw)?;
            if self.bytes.len() != madd(4, c, st)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
        }
        self.entry_at_validated(idx, c)
    }
    /// Reads the `(K, V::Ref<'a>)` entry at sorted position `index` in `O(1)` time, returning `Ok(None)` when `index >= len()`.
    #[inline]
    pub fn get_by_index(&self, index: u32) -> Result<Option<(KeyT, V::Ref<'a>)>> {
        let c = self.len()?;
        if index >= c {
            return Ok(None);
        }
        self.entry_at(index, c).map(Some)
    }
    /// Reads the smallest-key `(K, V::Ref<'a>)` entry in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn first_key_value(&self) -> Result<Option<(KeyT, V::Ref<'a>)>> {
        self.get_by_index(0)
    }
    /// Reads the largest-key `(K, V::Ref<'a>)` entry in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn last_key_value(&self) -> Result<Option<(KeyT, V::Ref<'a>)>> {
        let c = self.len()?;
        if c == 0 {
            return Ok(None);
        }
        self.entry_at(c - 1, c).map(Some)
    }
    /// Returns `true` if `key` is present.
    pub fn contains_key(&self, key: &KeyT) -> Result<bool> {
        Ok(self.search(key)?.2)
    }
    #[inline]
    fn check_iter_bounds(&self) -> Result<u32> {
        let count = self.len()?;
        if let Some(vw) = V::FIXED_SIZE {
            let st = add(KeyT::SIZE, vw)?;
            if self.bytes.len() != madd(4, count, st)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
        } else {
            let st = add(KeyT::SIZE, 4)?;
            let pstart = madd(4, count, st)? as usize;
            if self.bytes.len() < pstart {
                return Err(err_at(
                    K::Truncated,
                    add(self.base, checked_u32(self.bytes.len())?)?,
                ));
            }
        }
        Ok(count)
    }
    /// Returns an iterator yielding `(K, V::Ref<'a>)` in ascending canonical key order.
    pub fn iter(&self) -> Result<FlatMapIter<'a, KeyT, V>> {
        let count = self.check_iter_bounds()?;
        Ok(FlatMapIter {
            inner: *self,
            index: 0,
            end: count,
            count,
        })
    }
    /// Returns an iterator yielding values `V::Ref<'a>` in ascending key order without decoding keys.
    pub fn values(&self) -> Result<FlatMapValues<'a, KeyT, V>> {
        let count = self.check_iter_bounds()?;
        let rem = if V::FIXED_SIZE.is_some() {
            &self.bytes[4..]
        } else {
            &[]
        };
        Ok(FlatMapValues {
            inner: *self,
            rem,
            index: 0,
            end: count,
            count,
        })
    }
}

impl<'a, KeyT: FixedKey> FlatMapRef<'a, KeyT, Str> {
    /// Returns a sequential iterator yielding `(KeyT, &'a str)` with a single UTF-8 scan over the payload.
    pub fn iter_str(&self) -> Result<FlatMapStrIter<'a, KeyT>> {
        let len = checked_u32(self.bytes.len())?;
        let count = self.len()?;
        if count == 0 {
            if self.bytes.len() != 4 {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return Ok(FlatMapStrIter {
                dir: &[],
                payload: "",
                base: self.base,
                pstart: 4,
                prev_end: 0,
                idx: 0,
                remaining: 0,
                _marker: PhantomData,
            });
        }
        let stride = add(KeyT::SIZE, 4)?;
        let pstart = madd(4, count, stride)?;
        if self.bytes.len() < pstart as usize {
            return Err(err_at(K::Truncated, add(self.base, len)?));
        }
        let plen = self.bytes.len() - pstart as usize;
        let last_end_off = pstart - 4;
        if u32le(self.bytes, last_end_off as usize) as usize != plen {
            return Err(err_at(K::InvalidBoundary, add(self.base, last_end_off)?));
        }
        let payload = core::str::from_utf8(&self.bytes[pstart as usize..]).map_err(|e| {
            let at = u32::try_from(e.valid_up_to()).unwrap_or(Error::NO_OFFSET);
            err_at(K::InvalidUtf8, at).rebase(pstart).rebase(self.base)
        })?;
        Ok(FlatMapStrIter {
            dir: &self.bytes[4..pstart as usize],
            payload,
            base: self.base,
            pstart,
            prev_end: 0,
            idx: 0,
            remaining: count,
            _marker: PhantomData,
        })
    }
}

/// Zero-allocation sequential iterator over a [`FlatMapRef<'a, K, Str>`] with single-pass UTF-8 validation.
pub struct FlatMapStrIter<'a, KeyT: FixedKey> {
    dir: &'a [u8],
    payload: &'a str,
    base: u32,
    pstart: u32,
    prev_end: usize,
    idx: u32,
    remaining: u32,
    _marker: PhantomData<KeyT>,
}

impl<'a, KeyT: FixedKey> Iterator for FlatMapStrIter<'a, KeyT> {
    type Item = Result<(KeyT, &'a str)>;
    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let kw = KeyT::SIZE as usize;
        let st = kw.wrapping_add(4);
        debug_assert!(self.dir.len() >= st);
        let (slot, tail) = self.dir.split_at(st);
        self.dir = tail;
        let idx = self.idx;
        self.idx = idx.wrapping_add(1);
        self.remaining = self.remaining.wrapping_sub(1);
        let slot_off = 4 + idx * (st as u32);
        let key = match KeyT::decode_fixed_key(&slot[..kw]) {
            Ok(k) => k,
            Err(e) => {
                self.remaining = 0;
                return Some(Err(e.rebase(slot_off).rebase(self.base)));
            }
        };
        let end = u32le(slot, kw) as usize;
        let start = self.prev_end;
        if end < start || end > self.payload.len() {
            self.remaining = 0;
            return Some(Err(
                err_at(K::InvalidBoundary, slot_off + KeyT::SIZE).rebase(self.base)
            ));
        }
        self.prev_end = end;
        match self.payload.get(start..end) {
            Some(s) => Some(Ok((key, s))),
            None => {
                self.remaining = 0;
                let bad_rel = if !self.payload.is_char_boundary(end) {
                    end
                } else {
                    start
                };
                Some(Err(
                    err_at(K::InvalidUtf8, self.pstart + bad_rel as u32).rebase(self.base)
                ))
            }
        }
    }
    #[inline(always)]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.remaining as usize;
        (rem, Some(rem))
    }
}
impl<KeyT: FixedKey> ExactSizeIterator for FlatMapStrIter<'_, KeyT> {}

impl_index_iter!(
    iter = FlatMapIter [KeyT: FixedKey, V: Schema], ref_ty = FlatMapRef [KeyT, V],
    impl_gen = [KeyT: FixedKey, V: Schema], item = (KeyT, V::Ref<'a>),
    doc = "Zero-allocation iterator over a [`FlatMapRef<'a, K, V>`].",
    get = |m, idx, c| m.entry_at_validated(idx, c)
);

impl_strided_iter!(
    iter = FlatMapValues [KeyT: FixedKey, V: Schema], ref_ty = FlatMapRef [KeyT, V],
    impl_gen = [KeyT: FixedKey, V: Schema], val_ty = V, key_skip = KeyT::SIZE,
    doc = "Zero-allocation value iterator over a [`FlatMapRef<'a, K, V>`] that skips decoding keys.",
    var_get = |m, idx, c| m.value_at_validated(idx, c)
);

impl<'a, KeyT: FixedKey, V: Schema> FlatMapMut<'a, KeyT, V> {
    fwd_mut!(
        /// Looks up `key` immutably.
        pub fn get(&self, key: &KeyT) -> Result<Option<V::Ref<'_>>>;
        /// Reads the `(K, V::Ref<'_>)` entry at sorted position `index` in `O(1)` time.
        pub fn get_by_index(&self, index: u32) -> Result<Option<(KeyT, V::Ref<'_>)>>;
        /// Reads the smallest-key `(K, V::Ref<'_>)` entry in `O(1)` time.
        pub fn first_key_value(&self) -> Result<Option<(KeyT, V::Ref<'_>)>>;
        /// Reads the largest-key `(K, V::Ref<'_>)` entry in `O(1)` time.
        pub fn last_key_value(&self) -> Result<Option<(KeyT, V::Ref<'_>)>>;
        /// Returns `true` if `key` is present.
        pub fn contains_key(&self, key: &KeyT) -> Result<bool>;
        /// Returns an iterator over all entries in ascending canonical key order.
        pub fn iter(&self) -> Result<FlatMapIter<'_, KeyT, V>>;
        /// Returns an iterator over all values in ascending key order without decoding keys.
        pub fn values(&self) -> Result<FlatMapValues<'_, KeyT, V>>;
    );
    /// Inserts `(key, value)`, rejecting duplicates with [`crate::ErrorKind::DuplicateKey`].
    pub fn insert(&mut self, key: KeyT, value: V::Init<'_>) -> Result<()> {
        if !self.put(key, value, false)? {
            return Err(err(K::DuplicateKey));
        }
        Ok(())
    }
    /// Inserts `(key, value)` if absent (`Ok(true)`) or replaces existing value (`Ok(false)`).
    pub fn upsert(&mut self, key: KeyT, value: V::Init<'_>) -> Result<bool> {
        self.put(key, value, true)
    }

    fn put(&mut self, key: KeyT, value: V::Init<'_>, allow_upd: bool) -> Result<bool> {
        if let Some(vw) = V::FIXED_SIZE {
            return flat_fixed_insert(&mut self.region, key, vw, allow_upd, |d| {
                V::encode(&value, d)
            });
        }
        let s = self.region.span()?;
        let (c, idx, found) = self.as_ref()?.search(&key)?;
        if found && !allow_upd {
            return Ok(false);
        }
        let (kw, st, vl) = (KeyT::SIZE, add(KeyT::SIZE, 4)?, V::measure(&value)?);
        let de = madd(s.start + 4, c, st)?;
        let plen = s.end - de;
        if found {
            let vs = region_var_item(&self.region, s, c, st, kw, false, idx)?;
            if vs.end - vs.start == vl {
                encode_slot::<V>(self.region.var, vs, &value)?;
                return Ok(false);
            }
            let ex = Some(dr(s.start + 4 + idx * st + kw, c - idx, st, plen));
            let slot = self.region.splice_reserve_subspan(vs, vl, None, ex)?;
            encode_slot::<V>(self.region.var, slot, &value)?;
            return Ok(false);
        }
        let (dp, fb, av) = (
            s.start + 4 + idx * st,
            self.region.fixed_base,
            self.region.active_var(),
        );
        let pe = if idx == 0 {
            0
        } else {
            let po = s.start + 4 + (idx - 1) * st + kw;
            let v = u32le(av, po as usize);
            if v > plen {
                return bad(K::InvalidBoundary, fb, po);
            }
            v
        };
        if idx == c {
            if pe != plen {
                return bad(
                    K::InvalidBoundary,
                    fb,
                    if c == 0 {
                        de
                    } else {
                        s.start + 4 + (c - 1) * st + kw
                    },
                );
            }
        } else {
            let ne = u32le(av, (dp + kw) as usize);
            if ne < pe || ne > plen {
                return bad(K::InvalidBoundary, fb, dp + kw);
            }
        }
        let (new_end, val_pos, patch) = (add(pe, vl)?, add(de, pe)?, cp(s.start, add(c, 1)?));
        let sr = (idx < c).then(|| dr(dp + kw, c - idx, st, plen));
        let slot = with_temp(
            st as usize,
            K::InvalidSchema,
            |d| {
                key.encode_key(&mut d[..kw as usize]);
                d[kw as usize..].copy_from_slice(&new_end.to_le_bytes());
                Ok(())
            },
            |rep| {
                self.region.splice_indexed_subspan(
                    sp(dp, dp),
                    rep,
                    sp(val_pos, val_pos),
                    vl,
                    patch,
                    sr,
                )
            },
        )?;
        encode_slot::<V>(self.region.var, slot, &value)?;
        Ok(true)
    }

    /// Removes `key`, returning `Ok(true)` if removed or `Ok(false)` if absent.
    pub fn remove(&mut self, key: &KeyT) -> Result<bool> {
        if let Some(vw) = V::FIXED_SIZE {
            return flat_fixed_remove(&mut self.region, key, vw);
        }
        let s = self.region.span()?;
        let (c, idx, found) = self.as_ref()?.search(key)?;
        if !found {
            return Ok(false);
        }
        if c == 1 {
            self.clear()?;
            return Ok(true);
        }
        let (kw, st) = (KeyT::SIZE, add(KeyT::SIZE, 4)?);
        let vs = region_var_item(&self.region, s, c, st, kw, false, idx)?;
        let dp = s.start + 4 + idx * st;
        let sr = (idx + 1 < c).then(|| {
            dr(
                dp + st + kw,
                c - 1 - idx,
                st,
                s.end - (s.start + 4 + c * st),
            )
        });
        self.region
            .splice_indexed_subspan(sp(dp, dp + st), &[], vs, 0, cp(s.start, c - 1), sr)?;
        Ok(true)
    }

    /// Consumes `self` and descends into the value for `key` as `V::Mut<'a>`.
    pub fn at_mut(self, key: &KeyT) -> Result<V::Mut<'a>>
    where
        V: MutFromRegion,
    {
        let s = self.region.span()?;
        let base = add(self.region.fixed_base, s.start)?;
        let kw = KeyT::SIZE;
        let (st, exact) = match V::FIXED_SIZE {
            Some(vw) => (add(kw, vw)?, true),
            None => (add(kw, 4)?, false),
        };
        let (c, idx, found) = flat_search(
            &self.region.active_var()[s.start as usize..s.end as usize],
            base,
            st,
            exact,
            key,
        )?;
        if !found {
            return Err(err(K::MissingKey));
        }
        if let Some(vw) = V::FIXED_SIZE {
            let pos = s
                .start
                .wrapping_add(4)
                .wrapping_add(idx.wrapping_mul(st))
                .wrapping_add(kw);
            return V::from_var_region(
                self.region
                    .descend_fixed_leaf(sp(pos, pos.wrapping_add(vw))),
            );
        }
        let vs = region_var_item(&self.region, s, c, st, kw, false, idx)?;
        let plen = s.end - (s.start + 4 + c * st);
        let ex = Some(AncestorRun::new(
            s.start + 4 + idx * st + kw,
            c - idx,
            st,
            self.region.var_used() - plen,
            true,
        )?);
        V::from_var_region(self.region.descend_to(vs, ex)?)
    }
}

impl<'a, KeyT: FixedKey, V: Fixed> FlatMapMut<'a, KeyT, V> {
    /// Removes up to `n` largest-key entries from the tail in `O(1)` time (single splice).
    /// Returns the number of entries actually removed.
    pub fn pop_last_n(&mut self, n: u32) -> Result<u32> {
        let st = add(KeyT::SIZE, V::SIZE)?;
        let (s, c) = fixed_span(&self.region, st)?;
        let take = n.min(c);
        if take == 0 {
            return Ok(0);
        }
        let shrink = mul(take, st)?;
        self.region.splice_reserve_subspan(
            sp(s.end - shrink, s.end),
            0,
            cp(s.start, c - take),
            None,
        )?;
        Ok(take)
    }

    /// Removes a strictly ascending slice of keys in `O(k log n + moved_bytes)` via Verus-verified [`remove_sorted_fixed_entries`].
    pub fn remove_sorted(&mut self, keys: &[KeyT]) -> Result<u32> {
        let st = add(KeyT::SIZE, V::SIZE)?;
        let (s, c) = fixed_span(&self.region, st)?;
        if keys.is_empty() {
            return Ok(0);
        }
        let (ps, pe, kw, su) = (
            (s.start + 4) as usize,
            s.end as usize,
            KeyT::SIZE as usize,
            st as usize,
        );
        let (mut matched, mut prev_key, mut prev_idx) = (0u32, None, None::<u32>);
        let mut batch = [0u32; 64];
        {
            let slice = &self.region.active_var()[ps..pe];
            for key in keys {
                check_ord(&mut prev_key, *key)?;
                let (idx, found) =
                    with_fixed_key(key, |kb| Ok(bsearch_strided(slice, c, kw, su, kb)))?;
                if found {
                    if let Some(pi) = prev_idx {
                        if idx <= pi {
                            return Err(err_at(
                                K::UnsortedKeys,
                                add(self.region.fixed_base, s.start + 4 + idx * st)?,
                            ));
                        }
                    }
                    prev_idx = Some(idx);
                    if (matched as usize) < batch.len() {
                        batch[matched as usize] = idx;
                    }
                    matched += 1;
                }
            }
        }
        if matched == 0 {
            return Ok(0);
        }
        let (shrink, patch) = (mul(matched, st)?, cp(s.start, c - matched));
        self.region
            .preflight_ancestors(-(shrink as i64), s.end - shrink, patch)?;
        if (matched as usize) <= batch.len() {
            let _ = remove_sorted_fixed_entries(
                &mut self.region.var[ps..pe],
                c,
                KeyT::SIZE,
                st,
                &batch[..matched as usize],
            )?;
        } else {
            let (mut cur, mut blen) = (c, 0usize);
            for (ki, key) in keys.iter().enumerate() {
                if let Some(idx) = with_fixed_key(key, |kb| {
                    let (i, ok) = bsearch_strided(
                        &self.region.var[ps..ps + (cur as usize) * su],
                        cur,
                        kw,
                        su,
                        kb,
                    );
                    Ok(ok.then_some(i))
                })? {
                    batch[blen] = idx;
                    blen += 1;
                }
                if blen == batch.len() || (ki + 1 == keys.len() && blen > 0) {
                    cur = remove_sorted_fixed_entries(
                        &mut self.region.var[ps..pe],
                        cur,
                        KeyT::SIZE,
                        st,
                        &batch[..blen],
                    )?;
                    blen = 0;
                }
            }
        }
        self.region
            .splice_reserve_subspan(sp(s.end - shrink, s.end), 0, patch, None)?;
        Ok(matched)
    }

    /// Merges a strictly ascending slice of `(K, V)` entries in `O(k log n + moved_bytes)` via Verus-verified [`blubber_core::move_bytes`].
    pub fn extend_sorted(&mut self, entries: &[(KeyT, V)]) -> Result<u32> {
        let st = add(KeyT::SIZE, V::SIZE)?;
        let (s, c) = fixed_span(&self.region, st)?;
        if entries.is_empty() {
            return Ok(0);
        }
        let (add_n, kw, su) = (
            checked_u32(entries.len())?,
            KeyT::SIZE as usize,
            st as usize,
        );
        let nc = add(c, add_n)?;
        let grow = mul(add_n, st)?;
        let (ps, pe) = ((s.start + 4) as usize, s.end as usize);

        let mut prev_key = None;
        let mut ins_cache = [0u32; 64];
        let mut all_tail = c == 0;
        {
            let slice = &self.region.active_var()[ps..pe];
            if c > 0 {
                let last_off = (c as usize - 1) * su;
                let last_key = &slice[last_off..last_off + kw];
                all_tail = with_fixed_key(&entries[0].0, |kb| {
                    Ok(cmp_fixed_key_bytes(last_key, kb) == Ordering::Less)
                })?;
            }
            if all_tail {
                for (k, _) in entries {
                    check_ord(&mut prev_key, *k)?;
                }
            } else {
                for (j, (k, _)) in entries.iter().enumerate() {
                    check_ord(&mut prev_key, *k)?;
                    let (idx, found) =
                        with_fixed_key(k, |kb| Ok(bsearch_strided(slice, c, kw, su, kb)))?;
                    if found {
                        return Err(err(K::DuplicateKey));
                    }
                    if j < ins_cache.len() {
                        ins_cache[j] = idx;
                    }
                }
            }
        }

        self.region
            .splice_reserve_subspan(sp(s.end, s.end), grow, cp(s.start, nc), None)?;

        let arr = &mut self.region.var[ps..ps + (nc as usize) * su];
        if all_tail {
            for (j, (k, v)) in entries.iter().enumerate() {
                let off = ((c as usize) + j) * su;
                (*k).encode_key(&mut arr[off..off + kw]);
                (*v).encode_into(&mut arr[off + kw..off + su]);
            }
            return Ok(add_n);
        }

        let mut old_end = c;
        let mut j = entries.len();
        while j > 0 {
            j -= 1;
            let ins = if j < ins_cache.len() {
                ins_cache[j]
            } else {
                with_fixed_key(&entries[j].0, |kb| {
                    Ok(bsearch_strided(&arr[..(old_end as usize) * su], old_end, kw, su, kb).0)
                })?
            };
            let shift = (j + 1) as u32;
            if ins < old_end {
                let src = ins * st;
                let src_end = old_end * st;
                let dst = (ins + shift) * st;
                blubber_core::move_bytes(arr, sp(src, src_end), dst)?;
            }
            let slot = ((ins as usize) + j) * su;
            entries[j].0.encode_key(&mut arr[slot..slot + kw]);
            entries[j].1.encode_into(&mut arr[slot + kw..slot + su]);
            old_end = ins;
        }
        Ok(add_n)
    }

    /// Overwrites every value slot in place with `value` in one pass with zero heap allocation.
    pub fn fill_values(&mut self, value: V) -> Result<()> {
        let st = add(KeyT::SIZE, V::SIZE)?;
        let (s, c) = fixed_span(&self.region, st)?;
        if c == 0 {
            return Ok(());
        }
        let slice = &mut self.region.var[s.start.wrapping_add(4) as usize..s.end as usize];
        fill_strided(slice, st as usize, KeyT::SIZE as usize, value);
        Ok(())
    }

    /// Simultaneously borrows `N` pairwise-disjoint mutable value handles by key.
    pub fn get_disjoint_mut<const N: usize>(
        &mut self,
        keys: [&KeyT; N],
    ) -> Result<[FixedMut<'_, V>; N]> {
        let st = add(KeyT::SIZE, V::SIZE)?;
        let (s, c) = fixed_span(&self.region, st)?;
        let mut indices = [0u32; N];
        {
            let entries =
                &self.region.active_var()[s.start.wrapping_add(4) as usize..s.end as usize];
            for i in 0..N {
                let (idx, ok) = with_fixed_key(keys[i], |kb| {
                    Ok(bsearch_strided(
                        entries,
                        c,
                        KeyT::SIZE as usize,
                        st as usize,
                        kb,
                    ))
                })?;
                if !ok {
                    return Err(err(K::MissingKey));
                }
                indices[i] = idx;
            }
        }
        disjoint_fixed(
            self.region.var,
            s,
            c,
            &indices,
            st as usize,
            KeyT::SIZE as usize,
        )
    }
}

impl<KeyT: FixedKey> FlatMapMut<'_, KeyT, Str> {
    fwd_mut!(
        /// Returns a sequential iterator yielding `(KeyT, &str)` with a single UTF-8 scan over the payload.
        pub fn iter_str(&self) -> Result<FlatMapStrIter<'_, KeyT>>;
    );
}

impl<KeyT: FixedKey> FlatSet<KeyT> {
    /// Exact spare bytes needed to insert `count` fixed-width keys.
    pub const fn insert_bytes(count: u32) -> Result<u32> {
        mul(count, KeyT::SIZE)
    }
}

impl<KeyT: FixedKey> Schema for FlatSet<KeyT> {
    schema_var_head!(
        &'a [KeyT],
        FlatSetRef<KeyT>,
        FlatSetMut<'a, KeyT>,
        Self::WIRE_DESCRIPTOR.depth()
    );
    fn validate(bytes: &[u8]) -> Result<()> {
        let (len, c) = (checked_u32(bytes.len())?, read_u32(bytes, 0)?);
        exact_len(len, madd(4, c, KeyT::SIZE)?)?;
        validate_strided_keys::<KeyT>(&bytes[4..], c, KeyT::SIZE as usize, 4)
    }
    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        check_sorted_keys(init, |k| *k)?;
        madd(4, checked_u32(init.len())?, KeyT::SIZE)
    }
    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        let c = checked_u32(init.len())?;
        check_sorted_keys(init, |k| *k)?;
        exact_len(checked_u32(dst.len())?, madd(4, c, KeyT::SIZE)?)?;
        dst[0..4].copy_from_slice(&c.to_le_bytes());
        let kw = KeyT::SIZE as usize;
        for (i, k) in init.iter().enumerate() {
            (*k).encode_key(&mut dst[4 + i * kw..4 + (i + 1) * kw]);
        }
        Ok(())
    }
}

impl_collection_common!(
    schema = FlatSet [KeyT], ref_ty = FlatSetRef [KeyT: FixedKey], mut_ty = FlatSetMut [KeyT: FixedKey],
    impl_gen = [KeyT: FixedKey], args = [KeyT], marker = KeyT, len_fn = count_hdr,
    ref_doc = "Zero-copy immutable view over a [`FlatSet<K>`].",
    mut_doc = "In-place mutable handle for a [`FlatSet<K>`]."
);

impl<'a, KeyT: FixedKey> FlatSetRef<'a, KeyT> {
    /// Returns `true` if `key` is in the set (`O(log n)`).
    pub fn contains(&self, key: &KeyT) -> Result<bool> {
        Ok(flat_search(self.bytes, self.base, KeyT::SIZE, true, key)?.2)
    }
    /// Returns an iterator over all keys in ascending canonical order.
    pub fn iter(&self) -> Result<FlatSetIter<'a, KeyT>> {
        let count = self.len()?;
        if self.bytes.len() != madd(4, count, KeyT::SIZE)? as usize {
            return Err(err_at(K::InvalidBoundary, self.base));
        }
        Ok(FlatSetIter {
            inner: *self,
            index: 0,
            end: count,
            count,
        })
    }
}

impl_index_iter!(
    iter = FlatSetIter [KeyT: FixedKey], ref_ty = FlatSetRef [KeyT], impl_gen = [KeyT: FixedKey], item = KeyT,
    doc = "Zero-allocation iterator over a [`FlatSetRef<'a, K>`].",
    get = |s, idx, _c| {
        let kw = KeyT::SIZE;
        let ks = 4 + idx * kw;
        let off = add(s.base, ks)?;
        KeyT::decode_fixed_key(&s.bytes[ks as usize..(ks + kw) as usize]).map_err(|e| e.rebase(off))
    }
);

impl<'a, KeyT: FixedKey> FlatSetMut<'a, KeyT> {
    fwd_mut!(
        /// Returns `true` if `key` is in the set.
        pub fn contains(&self, key: &KeyT) -> Result<bool>;
        /// Returns an iterator over all keys in ascending order.
        pub fn iter(&self) -> Result<FlatSetIter<'_, KeyT>>;
    );
    /// Inserts `key`, returning `Ok(true)` if newly inserted or `Ok(false)` if already present.
    pub fn insert(&mut self, key: KeyT) -> Result<bool> {
        flat_fixed_insert(&mut self.region, key, 0, false, |_| Ok(()))
    }
    /// Removes `key`, returning `Ok(true)` if removed or `Ok(false)` if absent.
    pub fn remove(&mut self, key: &KeyT) -> Result<bool> {
        flat_fixed_remove(&mut self.region, key, 0)
    }
}

// ============================================================================
// 4. PagedMap<K, V, P> & PagedSet<K, P> (Shared `blubber_core::paged_map` Core)
// ============================================================================

const fn paged_promote_bytes(ps: u16) -> Result<u32> {
    match (ps as u32).checked_mul(3) {
        Some(p) => add(paged_map::PAGED_HEADER_LEN, p),
        None => Err(err(K::ArithmeticOverflow)),
    }
}

const fn paged_insert_bytes(ps: u16, max_entry: u32) -> Result<u32> {
    let page = ps as u32;
    if max_entry > page - (paged_map::LEAF_HEADER_LEN as u32) - (paged_map::LEAF_SLOT_LEN as u32) {
        return Err(err(K::PageCapacity));
    }
    let promote = match paged_promote_bytes(ps) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let cascade = match page.checked_mul((paged_map::MAX_TREE_HEIGHT as u32) + 1) {
        Some(v) => v,
        None => return Err(err(K::ArithmeticOverflow)),
    };
    Ok(if cascade > promote { cascade } else { promote })
}

fn validate_paged_entries<KeyT: Key, V: Schema>(
    bytes: &[u8],
    ps: u16,
    empty_val: bool,
) -> Result<()> {
    let check_leaf = |sl: &[u8], off: usize, kl: usize, vl: usize, abs: u32| -> Result<()> {
        KeyT::validate_key(&sl[off..off + kl]).map_err(|e| e.rebase(abs))?;
        if empty_val {
            if vl != 0 {
                return Err(err_at(K::InvalidBoundary, abs + kl as u32));
            }
        } else {
            V::validate(&sl[off + kl..off + kl + vl]).map_err(|e| e.rebase(abs + kl as u32))?;
        }
        Ok(())
    };
    if bytes[0] == 0 {
        for i in 0..u16le(bytes, 2) as usize {
            let (off, kl, vl) = (
                u16le(bytes, 4 + i * 6) as usize,
                u16le(bytes, 6 + i * 6) as usize,
                u16le(bytes, 8 + i * 6) as usize,
            );
            check_leaf(bytes, off, kl, vl, off as u32)?;
        }
        return Ok(());
    }
    let (pc, psu) = (u32le(bytes, 8) as usize, ps as usize);
    for pid in 0..pc {
        let pb = 16 + pid * psu;
        let (p, n) = (&bytes[pb..pb + psu], u16le(bytes, pb + 2) as usize);
        if p[0] == paged_map::PAGE_KIND_LEAF {
            for i in 0..n {
                let s = 12 + i * 6;
                let (off, kl, vl) = (
                    u16le(p, s) as usize,
                    u16le(p, s + 2) as usize,
                    u16le(p, s + 4) as usize,
                );
                check_leaf(p, off, kl, vl, (pb + off) as u32)?;
            }
        } else if p[0] == paged_map::PAGE_KIND_INTERNAL {
            for i in 0..n {
                let s = 8 + i * 8;
                let (off, kl) = (u16le(p, s) as usize, u16le(p, s + 2) as usize);
                KeyT::validate_key(&p[off..off + kl]).map_err(|e| e.rebase((pb + off) as u32))?;
            }
        }
    }
    Ok(())
}

fn check_lex<KeyT: Key>(prev: KeyT::KeyRef<'_>, cur: KeyT::KeyRef<'_>) -> Result<()>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    with_any_key::<KeyT, ()>(prev, |pb| {
        with_any_key::<KeyT, ()>(cur, |cb| match compare_lex_bytes(pb, cb) {
            Ordering::Less => Ok(()),
            Ordering::Equal => Err(err(K::DuplicateKey)),
            Ordering::Greater => Err(err(K::UnsortedKeys)),
        })
    })
}

fn paged_measure<'a, KeyT: Key, Item>(
    ps: u16,
    items: &[Item],
    key_of: impl Fn(&Item) -> KeyT::KeyRef<'a>,
    val_len: impl Fn(&Item) -> Result<u32>,
) -> Result<u32>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    if items.is_empty() {
        return Ok(4);
    }
    let c = checked_u32(items.len())?;
    if c > u16::MAX as u32 {
        return Err(err(K::PageCapacity));
    }
    let mut tot = madd(4, c, 6)?;
    for (i, it) in items.iter().enumerate() {
        let k = key_of(it);
        if i > 0 {
            check_lex::<KeyT>(key_of(&items[i - 1]), k)?;
        }
        tot = add(add(tot, KeyT::encoded_key_len(k)?)?, val_len(it)?)?;
    }
    if tot > (ps as u32) - 8 {
        return Err(err(K::PageCapacity));
    }
    Ok(tot)
}

fn paged_encode<'a, KeyT: Key, Item>(
    ps: u16,
    items: &[Item],
    dst: &mut [u8],
    key_of: impl Fn(&Item) -> KeyT::KeyRef<'a>,
    val_len: impl Fn(&Item) -> Result<u32>,
    enc_val: impl Fn(&Item, &mut [u8]) -> Result<()>,
) -> Result<()>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    let dlen = checked_u32(dst.len())?;
    if items.is_empty() {
        exact_len(dlen, 4)?;
        let _ = paged_map::init_empty(dst)?;
        return Ok(());
    }
    let c = checked_u32(items.len())?;
    if c > u16::MAX as u32 {
        return Err(err(K::PageCapacity));
    }
    for i in 1..items.len() {
        check_lex::<KeyT>(key_of(&items[i - 1]), key_of(&items[i]))?;
    }
    let de = madd(4, c, 6)?;
    if de > (ps as u32) - 8 {
        return Err(err(K::PageCapacity));
    }
    if dlen < de {
        return Err(err_at(K::Truncated, dlen));
    }
    dst[0..2].fill(0);
    dst[2..4].copy_from_slice(&(c as u16).to_le_bytes());
    let mut cur = de;
    for (i, it) in items.iter().enumerate() {
        let k = key_of(it);
        let (kl, vl) = (KeyT::encoded_key_len(k)?, val_len(it)?);
        let next = add(add(cur, kl)?, vl)?;
        if next > (ps as u32) - 8 {
            return Err(err(K::PageCapacity));
        }
        if next > dlen {
            return Err(err_at(K::Truncated, dlen));
        }
        let (s, cu) = (4 + i * 6, cur as usize);
        dst[s..s + 2].copy_from_slice(&(cur as u16).to_le_bytes());
        dst[s + 2..s + 4].copy_from_slice(&(kl as u16).to_le_bytes());
        dst[s + 4..s + 6].copy_from_slice(&(vl as u16).to_le_bytes());
        KeyT::encode_key_into(k, &mut dst[cu..cu + kl as usize])?;
        enc_val(it, &mut dst[cu + kl as usize..next as usize])?;
        cur = next;
    }
    if cur != dlen {
        return Err(err_at(K::InvalidBoundary, cur));
    }
    Ok(())
}

fn paged_lookup<KeyT: Key>(
    bytes: &[u8],
    base: u32,
    ps: u16,
    key: KeyT::KeyRef<'_>,
) -> Result<Option<Span>>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    with_any_key::<KeyT, Option<Span>>(key, |kb| {
        paged_map::path_checked_get(bytes, kb, ps, KeyT::IS_UTF8).map_err(|e| e.rebase(base))
    })
}
fn paged_validate<KeyT: Key, V: Schema>(
    bytes: &[u8],
    base: u32,
    ps: u16,
    empty_val: bool,
) -> Result<u32> {
    let cnt =
        paged_map::validate_full_tree(bytes, ps, KeyT::IS_UTF8).map_err(|e| e.rebase(base))?;
    validate_paged_entries::<KeyT, V>(bytes, ps, empty_val).map_err(|e| e.rebase(base))?;
    Ok(cnt)
}
fn paged_upsert<KeyT: Key>(
    r: &mut VarRegion<'_>,
    ps: u16,
    key: KeyT::KeyRef<'_>,
    val: &[u8],
) -> Result<()>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    with_any_key::<KeyT, ()>(key, |kb| {
        r.edit_growable_in_place(true, |b, u| Ok((paged_map::upsert(b, u, kb, val, ps)?, ())))
    })
}
fn paged_remove<KeyT: Key>(r: &mut VarRegion<'_>, ps: u16, key: KeyT::KeyRef<'_>) -> Result<bool>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    with_any_key::<KeyT, bool>(key, |kb| {
        r.edit_growable_in_place(true, |b, u| paged_map::remove(b, u, kb, ps))
    })
}

struct PagedRawIter<'a> {
    bytes: &'a [u8],
    base: u32,
    ps: u16,
    mode1: bool,
    page_count: u32,
    leaf_base: usize,
    free_hi: usize,
    slot_idx: u16,
    slot_count: u16,
    next_leaf: u32,
    rem_pages: u32,
}

type RawPagedEntry<'a> = (&'a [u8], u32, &'a [u8], u32);

impl<'a> PagedRawIter<'a> {
    fn new(bytes: &'a [u8], base: u32, ps: u16) -> Result<Self> {
        let _ = paged_map::count(bytes).map_err(|e| e.rebase(base))?;
        let height = bytes[0];
        if height == 0 {
            let cnt = u16le(bytes, 2);
            let free_hi = 4 + (cnt as usize) * 6;
            if bytes.len() > ps as usize || free_hi > bytes.len() {
                return Err(err_at(K::InvalidBoundary, base));
            }
            return Ok(Self {
                bytes,
                base,
                ps,
                mode1: false,
                page_count: 0,
                leaf_base: 0,
                free_hi,
                slot_idx: 0,
                slot_count: cnt,
                next_leaf: paged_map::NO_PAGE,
                rem_pages: 0,
            });
        }
        let psu = ps as usize;
        if bytes.len() < 16 || u16le(bytes, 2) != ps {
            return bad(K::InvalidBoundary, base, 2);
        }
        let (pc, mut cur) = (u32le(bytes, 8), u32le(bytes, 12));
        if pc == 0 || cur >= pc || bytes.len() != 16 + (pc as usize).saturating_mul(psu) {
            return bad(K::InvalidBoundary, base, 8);
        }
        for level in (1..=height).rev() {
            let pb = 16 + (cur as usize) * psu;
            let p = &bytes[pb..pb + psu];
            let nk = u16le(p, 2) as usize;
            if p[0] != paged_map::PAGE_KIND_INTERNAL || p[1] != level || nk == 0 || 8 + nk * 8 > psu
            {
                return bad(K::InvalidBoundary, base, pb as u32);
            }
            cur = u32le(p, 4);
            if cur >= pc {
                return bad(K::InvalidBoundary, base, (pb + 4) as u32);
            }
        }
        let mut it = Self {
            bytes,
            base,
            ps,
            mode1: true,
            page_count: pc,
            leaf_base: 0,
            free_hi: 0,
            slot_idx: 0,
            slot_count: 0,
            next_leaf: cur,
            rem_pages: pc,
        };
        it.advance_leaf()?;
        Ok(it)
    }

    fn advance_leaf(&mut self) -> Result<()> {
        let pid = self.next_leaf;
        if pid == paged_map::NO_PAGE {
            self.slot_idx = self.slot_count;
            return Ok(());
        }
        if self.rem_pages == 0 || pid >= self.page_count {
            self.next_leaf = paged_map::NO_PAGE;
            self.slot_idx = self.slot_count;
            return Err(err_at(K::InvalidBoundary, self.base));
        }
        self.rem_pages -= 1;
        let psu = self.ps as usize;
        let pb = 16 + (pid as usize) * psu;
        let p = &self.bytes[pb..pb + psu];
        let (n, flo, fhi, next) = (
            u16le(p, 2),
            u16le(p, 4) as usize,
            u16le(p, 6) as usize,
            u32le(p, 8),
        );
        if p[0] != paged_map::PAGE_KIND_LEAF
            || p[1] != 0
            || flo != 12 + (n as usize) * 6
            || flo > fhi
            || fhi > psu
            || (next != paged_map::NO_PAGE && next >= self.page_count)
        {
            self.next_leaf = paged_map::NO_PAGE;
            self.slot_idx = self.slot_count;
            return bad(K::InvalidBoundary, self.base, pb as u32);
        }
        (
            self.leaf_base,
            self.free_hi,
            self.slot_idx,
            self.slot_count,
            self.next_leaf,
        ) = (pb, fhi, 0, n, next);
        Ok(())
    }

    fn next_raw(&mut self) -> Option<Result<RawPagedEntry<'a>>> {
        while self.slot_idx >= self.slot_count {
            if !self.mode1 || self.next_leaf == paged_map::NO_PAGE {
                return None;
            }
            if let Err(e) = self.advance_leaf() {
                return Some(Err(e));
            }
        }
        let idx = self.slot_idx as usize;
        self.slot_idx += 1;
        let (sl, soff, lim) = if self.mode1 {
            (
                &self.bytes[self.leaf_base..self.leaf_base + self.ps as usize],
                12 + idx * 6,
                self.ps as usize,
            )
        } else {
            (self.bytes, 4 + idx * 6, self.bytes.len())
        };
        let (off, kl, vl) = (
            u16le(sl, soff) as usize,
            u16le(sl, soff + 2) as usize,
            u16le(sl, soff + 4) as usize,
        );
        if off < self.free_hi || off.saturating_add(kl).saturating_add(vl) > lim {
            (self.slot_idx, self.next_leaf) = (self.slot_count, paged_map::NO_PAGE);
            return Some(bad(
                K::InvalidBoundary,
                self.base,
                (self.leaf_base + soff) as u32,
            ));
        }
        let koff = match add(self.base, (self.leaf_base + off) as u32) {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };
        let voff = match add(koff, kl as u32) {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };
        Some(Ok((
            &sl[off..off + kl],
            koff,
            &sl[off + kl..off + kl + vl],
            voff,
        )))
    }
}

impl<KeyT: Key, V: Schema, const P: usize> PagedMap<KeyT, V, P> {
    /// Worst-case spare bytes needed for inserting an entry of `max_entry_len` (`5 * P`).
    pub const fn insert_bytes(max_entry_len: u32) -> Result<u32> {
        paged_insert_bytes(Self::PAGE_SIZE, max_entry_len)
    }
    /// Total bytes required to promote a inline root into a 3-page paged B+tree mode B+Tree (`16 + 3 * P`).
    pub const fn promote_bytes() -> Result<u32> {
        paged_promote_bytes(Self::PAGE_SIZE)
    }
}

impl<KeyT: Key, V: Schema, const P: usize> Schema for PagedMap<KeyT, V, P>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    schema_var_head!(&'a [(KeyT::KeyRef<'a>, V::Init<'a>)], PagedMapRef<KeyT, V, P>, PagedMapMut<'a, KeyT, V, P>, Self::WIRE_DESCRIPTOR.depth());
    fn validate(bytes: &[u8]) -> Result<()> {
        paged_validate::<KeyT, V>(bytes, 0, Self::PAGE_SIZE, false).map(|_| ())
    }
    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        paged_measure::<KeyT, _>(Self::PAGE_SIZE, init, |(k, _)| *k, |(_, v)| V::measure(v))
    }
    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        paged_encode::<KeyT, _>(
            Self::PAGE_SIZE,
            init,
            dst,
            |(k, _)| *k,
            |(_, v)| V::measure(v),
            |(_, v), d| V::encode(v, d),
        )
    }
}

impl_collection_common!(
    schema = PagedMap [KeyT, V, P],
    ref_ty = PagedMapRef [KeyT: Key, V: Schema, const P: usize = 2048],
    mut_ty = PagedMapMut [KeyT: Key, V: Schema, const P: usize = 2048],
    impl_gen = [KeyT: Key, V: Schema, const P: usize], args = [KeyT, V, P], marker = (KeyT, V),
    where [for<'k> KeyT::KeyRef<'k>: Copy], len_fn = paged_map::count,
    ref_doc = "Zero-copy immutable view over a [`PagedMap<K, V, P>`].",
    mut_doc = "In-place mutable handle for a [`PagedMap<K, V, P>`]."
);

macro_rules! impl_paged_iter {
    ($iter:ident [$($iparam:tt)*] [$($igen:tt)*] [$($arg:tt),*] $marker:ty, $item:ty, $doc:literal, |$kb:ident, $koff:ident, $vb:ident, $voff:ident| $body:expr) => {
        #[doc = $doc]
        pub struct $iter<'a, $($iparam)*> { raw: PagedRawIter<'a>, _m: PhantomData<$marker> }
        impl<'a, $($igen)*> Iterator for $iter<'a, $($arg),*> {
            type Item = Result<$item>;
            fn next(&mut self) -> Option<Self::Item> {
                let ($kb, $koff, $vb, $voff) = match self.raw.next_raw()? { Ok(v) => v, Err(e) => return Some(Err(e)) };
                Some((|| -> Result<$item> { $body })())
            }
        }
    };
}

impl_paged_iter!(
    PagedMapIter [KeyT: Key, V: Schema, const P: usize = 2048] [KeyT: Key, V: Schema, const P: usize] [KeyT, V, P] (KeyT, V),
    (KeyT::Borrow<'a>, V::Ref<'a>),
    "Zero-allocation iterator over a [`PagedMapRef<'a, K, V, P>`] in ascending canonical key order.",
    |kb, koff, vb, voff| {
        let k = KeyT::decode_key(kb).map_err(|e| e.rebase(koff))?;
        Ok((k, V::open_ref(vb, voff)?))
    }
);

impl<'a, KeyT: Key, V: Schema, const P: usize> PagedMapRef<'a, KeyT, V, P>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    /// Path-checked `O(log n)` lookup.
    pub fn get(&self, key: KeyT::KeyRef<'_>) -> Result<Option<V::Ref<'a>>> {
        self.get_path_checked(key)
    }
    /// Explicit path-checked `O(log n)` lookup validating every page along the root-to-leaf path.
    pub fn get_path_checked(&self, key: KeyT::KeyRef<'_>) -> Result<Option<V::Ref<'a>>> {
        match paged_lookup::<KeyT>(
            self.bytes,
            self.base,
            PagedMap::<KeyT, V, P>::PAGE_SIZE,
            key,
        )? {
            None => Ok(None),
            Some(s) => Ok(Some(open_at::<V>(self.bytes, self.base, s)?)),
        }
    }
    /// Returns `true` if `key` exists on the verified root-to-leaf path.
    pub fn contains_key(&self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        Ok(paged_lookup::<KeyT>(
            self.bytes,
            self.base,
            PagedMap::<KeyT, V, P>::PAGE_SIZE,
            key,
        )?
        .is_some())
    }
    /// Returns an iterator yielding `(K::Borrow<'a>, V::Ref<'a>)` in ascending canonical key order.
    pub fn iter(&self) -> Result<PagedMapIter<'a, KeyT, V, P>> {
        Ok(PagedMapIter {
            raw: PagedRawIter::new(self.bytes, self.base, PagedMap::<KeyT, V, P>::PAGE_SIZE)?,
            _m: PhantomData,
        })
    }
    /// Validates the full B+Tree structure plus every internal/leaf key and value domain (`O(n)`).
    pub fn validate_full(&self) -> Result<u32> {
        paged_validate::<KeyT, V>(
            self.bytes,
            self.base,
            PagedMap::<KeyT, V, P>::PAGE_SIZE,
            false,
        )
    }
}

impl<'a, KeyT: Key, V: Schema, const P: usize> PagedMapMut<'a, KeyT, V, P>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    fwd_mut!(
        /// Path-checked `O(log n)` lookup.
        pub fn get(&self, key: KeyT::KeyRef<'_>) -> Result<Option<V::Ref<'_>>>;
        /// Explicit path-checked `O(log n)` lookup.
        pub fn get_path_checked(&self, key: KeyT::KeyRef<'_>) -> Result<Option<V::Ref<'_>>>;
        /// Returns `true` if `key` is present.
        pub fn contains_key(&self, key: KeyT::KeyRef<'_>) -> Result<bool>;
        /// Returns an iterator over all entries in ascending canonical key order.
        pub fn iter(&self) -> Result<PagedMapIter<'_, KeyT, V, P>>;
        /// Runs full `O(n)` tree + internal/leaf key + value validation.
        pub fn validate_full(&self) -> Result<u32>;
    );
    /// Inserts or updates `(key, value)` via Verus-verified [`paged_map::upsert`].
    pub fn upsert(&mut self, key: KeyT::KeyRef<'_>, value: V::Init<'_>) -> Result<()> {
        with_encoded::<V, ()>(&value, |vb| {
            paged_upsert::<KeyT>(&mut self.region, PagedMap::<KeyT, V, P>::PAGE_SIZE, key, vb)
        })
    }
    /// Removes `key` via Verus-verified [`paged_map::remove`].
    pub fn remove(&mut self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        paged_remove::<KeyT>(&mut self.region, PagedMap::<KeyT, V, P>::PAGE_SIZE, key)
    }
}

impl<KeyT: Key, const P: usize> PagedSet<KeyT, P> {
    /// Worst-case spare bytes needed for inserting a key of `max_key_len` bytes (`5 * P`).
    pub const fn insert_bytes(max_key_len: u32) -> Result<u32> {
        paged_insert_bytes(Self::PAGE_SIZE, max_key_len)
    }
    /// Total bytes required to promote a inline root into a 3-page paged B+tree mode B+Tree (`16 + 3 * P`).
    pub const fn promote_bytes() -> Result<u32> {
        paged_promote_bytes(Self::PAGE_SIZE)
    }
}

impl<KeyT: Key, const P: usize> Schema for PagedSet<KeyT, P>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    schema_var_head!(&'a [KeyT::KeyRef<'a>], PagedSetRef<KeyT, P>, PagedSetMut<'a, KeyT, P>, Self::WIRE_DESCRIPTOR.depth());
    fn validate(bytes: &[u8]) -> Result<()> {
        paged_validate::<KeyT, u8>(bytes, 0, Self::PAGE_SIZE, true).map(|_| ())
    }
    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        paged_measure::<KeyT, _>(Self::PAGE_SIZE, init, |k| *k, |_| Ok(0))
    }
    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        paged_encode::<KeyT, _>(Self::PAGE_SIZE, init, dst, |k| *k, |_| Ok(0), |_, _| Ok(()))
    }
}

impl_collection_common!(
    schema = PagedSet [KeyT, P],
    ref_ty = PagedSetRef [KeyT: Key, const P: usize = 2048],
    mut_ty = PagedSetMut [KeyT: Key, const P: usize = 2048],
    impl_gen = [KeyT: Key, const P: usize], args = [KeyT, P], marker = KeyT,
    where [for<'k> KeyT::KeyRef<'k>: Copy], len_fn = paged_map::count,
    ref_doc = "Zero-copy immutable view over a [`PagedSet<K, P>`] (0-byte values over `paged_map`).",
    mut_doc = "In-place mutable handle for a [`PagedSet<K, P>`] (0-byte values over `paged_map`)."
);

impl_paged_iter!(
    PagedSetIter [KeyT: Key, const P: usize = 2048] [KeyT: Key, const P: usize] [KeyT, P] KeyT,
    KeyT::Borrow<'a>,
    "Zero-allocation iterator over a [`PagedSetRef<'a, K, P>`] in ascending canonical key order.",
    |kb, koff, vb, voff| {
        if !vb.is_empty() { return Err(err_at(K::InvalidBoundary, voff)); }
        KeyT::decode_key(kb).map_err(|e| e.rebase(koff))
    }
);

impl<'a, KeyT: Key, const P: usize> PagedSetRef<'a, KeyT, P>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    /// Path-checked `O(log n)` membership test.
    pub fn contains(&self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        self.contains_path_checked(key)
    }
    /// Explicit path-checked `O(log n)` membership test (also verifies 0-byte value length).
    pub fn contains_path_checked(&self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        match paged_lookup::<KeyT>(self.bytes, self.base, PagedSet::<KeyT, P>::PAGE_SIZE, key)? {
            None => Ok(false),
            Some(s) if s.start == s.end => Ok(true),
            Some(s) => bad(K::InvalidBoundary, self.base, s.start),
        }
    }
    /// Returns an iterator yielding `K::Borrow<'a>` in ascending canonical key order.
    pub fn iter(&self) -> Result<PagedSetIter<'a, KeyT, P>> {
        Ok(PagedSetIter {
            raw: PagedRawIter::new(self.bytes, self.base, PagedSet::<KeyT, P>::PAGE_SIZE)?,
            _m: PhantomData,
        })
    }
    /// Validates the full B+Tree structure, every internal/leaf key domain, and 0-byte values.
    pub fn validate_full(&self) -> Result<u32> {
        paged_validate::<KeyT, u8>(self.bytes, self.base, PagedSet::<KeyT, P>::PAGE_SIZE, true)
    }
}

impl<'a, KeyT: Key, const P: usize> PagedSetMut<'a, KeyT, P>
where
    for<'k> KeyT::KeyRef<'k>: Copy,
{
    fwd_mut!(
        /// Path-checked `O(log n)` membership test.
        pub fn contains(&self, key: KeyT::KeyRef<'_>) -> Result<bool>;
        /// Returns an iterator over all keys in ascending canonical order.
        pub fn iter(&self) -> Result<PagedSetIter<'_, KeyT, P>>;
        /// Runs full `O(n)` tree + internal/leaf key + 0-byte value validation.
        pub fn validate_full(&self) -> Result<u32>;
    );
    /// Inserts `key` with an empty `&[]` value via [`paged_map::upsert`].
    pub fn insert(&mut self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        let old = self.len()?;
        paged_upsert::<KeyT>(&mut self.region, PagedSet::<KeyT, P>::PAGE_SIZE, key, &[])?;
        Ok(self.len()? > old)
    }
    /// Removes `key` via [`paged_map::remove`].
    pub fn remove(&mut self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        paged_remove::<KeyT>(&mut self.region, PagedSet::<KeyT, P>::PAGE_SIZE, key)
    }
}
