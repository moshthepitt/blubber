//! Growable Blubber collections (`List<T>`, `Map<K, V>`, `Set<K>`).
//!
//! - `List<T>`: packed flat (`[count] + count * T::SIZE`) when `T: Fixed`; chunked (`B = 32`) when `T` is variable.
//! - `Map<K, V>`: packed sorted flat when both `K` and `V` are fixed; chunked sorted (`B = 32`) otherwise.
//! - `Set<K>`: packed sorted flat when `K` is fixed; chunked sorted (`B = 32`, byte-identical to `List<Str>`) when `K` is `Str`.
//!
//! Zero `unsafe`, zero heap allocation, zero external `copy_within`.

use core::cmp::Ordering;

use blubber_core::disjoint::check_disjoint_indices;
use blubber_core::map_ops::compare_lex_bytes;
use blubber_core::splice::CountPatch;
use blubber_core::{read_u32, Error, ErrorKind as K, Result, Span};

use crate::codecs::{exact_len_error, Fixed, FixedKey, Key};
use crate::handles::{check_add_u32 as add, FixedMut, VarRegion};
use crate::schema::Schema;

macro_rules! impl_collection_common {
    (
        schema = $schema:ident [$($sarg:tt),*],
        ref_ty = $ref_ty:ident [$($rparam:tt)*],
        mut_ty = $mut_ty:ident [$($mparam:tt)*],
        impl_gen = [$($igen:tt)*],
        args = [$($arg:tt),*],
        marker = $marker:ty,
        ref_doc = $rdoc:literal,
        mut_doc = $mdoc:literal
    ) => {
        #[doc = $rdoc]
        pub struct $ref_ty<'a, $($rparam)*> { bytes: &'a [u8], base: u32, _marker: core::marker::PhantomData<$marker> }
        impl<$($igen)*> Copy for $ref_ty<'_, $($arg),*> {}
        impl<$($igen)*> Clone for $ref_ty<'_, $($arg),*> { #[inline(always)] fn clone(&self) -> Self { *self } }
        impl<$($igen)*> core::fmt::Debug for $ref_ty<'_, $($arg),*> {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.debug_struct(stringify!($ref_ty))
                    .field("len", &self.len())
                    .field("base", &self.base)
                    .finish()
            }
        }
        impl<$($igen)*> $ref_ty<'_, $($arg),*> {
            /// Returns the number of stored elements.
            #[inline(always)] pub fn len(&self) -> blubber_core::Result<u32> { super::count_hdr(self.bytes).map_err(|e| e.rebase(self.base)) }
            /// Returns `true` when empty.
            #[inline(always)] pub fn is_empty(&self) -> blubber_core::Result<bool> { Ok(self.len()? == 0) }
        }
        #[doc = $mdoc]
        pub struct $mut_ty<'a, $($mparam)*> { region: crate::handles::VarRegion<'a>, _marker: core::marker::PhantomData<$marker> }
        impl<'a, $($igen)*> $mut_ty<'a, $($arg),*> {
            /// Wraps a [`VarRegion<'a>`] cursor as this mutable collection handle (crate-sealed).
            #[inline(always)] pub(crate) const fn from_region(region: crate::handles::VarRegion<'a>) -> Self { Self { region, _marker: core::marker::PhantomData } }
            /// Reborrows this handle for a shorter lifetime.
            #[inline(always)] pub fn rb(&mut self) -> $mut_ty<'_, $($arg),*> { $mut_ty::from_region(self.region.rb()) }
            /// Returns an immutable view over the current bytes.
            #[inline(always)] pub fn as_ref(&self) -> blubber_core::Result<$ref_ty<'_, $($arg),*>> {
                let s = self.region.span()?;
                $schema::<$($sarg),*>::open_ref(
                    &self.region.active_var()[s.start as usize..s.end as usize],
                    crate::handles::check_add_u32(self.region.fixed_base, s.start)?,
                )
            }
            /// Returns the number of stored elements.
            #[inline(always)] pub fn len(&self) -> blubber_core::Result<u32> { self.as_ref()?.len() }
            /// Returns `true` when empty.
            #[inline(always)] pub fn is_empty(&self) -> blubber_core::Result<bool> { Ok(self.len()? == 0) }
            /// Clears all elements, resetting to the canonical 4-byte empty wire header.
            #[inline] pub fn clear(&mut self) -> blubber_core::Result<()> { self.region.splice_replace(&[0u8; 4]) }
        }
        impl<$($igen)*> crate::handles::MutFromRegion for $schema<$($sarg),*> {
            #[inline(always)] fn from_var_region<'a>(region: crate::handles::VarRegion<'a>) -> blubber_core::Result<$mut_ty<'a, $($arg),*>> { Ok($mut_ty::from_region(region)) }
        }
    };
}

macro_rules! fwd_mut {
    ($($(#[$m:meta])* pub fn $name:ident(&self $(, $a:ident: $t:ty)* $(,)?) -> $ret:ty;)*) => {
        $($(#[$m])* #[inline] pub fn $name(&self $(, $a: $t)*) -> $ret { self.as_ref()?.$name($($a),*) })*
    };
}

macro_rules! impl_collection_iter {
    (
        name = $name:ident [$($param:tt)*],
        impl_gen = [$($igen:tt)*],
        args = [$($arg:tt),*],
        marker = $marker:ty,
        item = $item:ty,
        doc = $doc:literal,
        stride = $stride:expr,
        needs_idx = $needs_idx:expr,
        $(str_batch = ($is_str:expr, |$s:ident| $str_decode:expr),)?
        flat = |$slot:ident, $base:ident, $idx:ident, $st:ident| $flat_body:expr,
        chunk = |$bytes:ident, $cbase:ident, $span:ident| $chunk_body:expr $(,)?
    ) => {
        #[doc = $doc]
        pub struct $name<'a, $($param)*> {
            kind: super::CollectionIterKind<'a>,
            _marker: core::marker::PhantomData<$marker>,
        }
        impl<'a, $($igen)*> $name<'a, $($arg),*> {
            #[inline(always)]
            fn decode_flat(
                $slot: &'a [u8],
                $base: u32,
                $idx: u32,
                $st: u32,
            ) -> blubber_core::Result<$item> {
                $flat_body
            }
        }
        impl<'a, $($igen)*> Iterator for $name<'a, $($arg),*> {
            type Item = blubber_core::Result<$item>;
            #[inline(always)]
            fn next(&mut self) -> Option<Self::Item> {
                if let Some(st) = $stride {
                    let super::CollectionIterKind::Flat {
                        rem, base, index, ..
                    } = &mut self.kind
                    else {
                        return None;
                    };
                    let (slot, tail) = rem.split_at_checked(st as usize)?;
                    *rem = tail;
                    let (base, idx) = (*base, *index);
                    if $needs_idx {
                        *index = idx.wrapping_add(1);
                    }
                    return Some(Self::decode_flat(slot, base, idx, st));
                }
                let super::CollectionIterKind::Chunked(cur) = &mut self.kind else {
                    return None;
                };
                if cur.remaining() == 0 {
                    return None;
                }
                $(
                    if $is_str {
                        return Some(match cur.next_str_batched() {
                            Ok($s) => $str_decode,
                            Err(e) => {
                                cur.exhaust();
                                Err(e)
                            }
                        });
                    }
                )?
                let (s, e) = match cur.next_rel() {
                    Ok(v) => v,
                    Err(err) => {
                        cur.exhaust();
                        return Some(Err(err));
                    }
                };
                let ($bytes, $cbase, $span) = (
                    cur.bytes,
                    cur.base,
                    super::sp(
                        (cur.payload_start + s) as u32,
                        (cur.payload_start + e) as u32,
                    ),
                );
                Some($chunk_body)
            }
            #[inline(always)]
            fn size_hint(&self) -> (usize, Option<usize>) {
                if let Some(st) = $stride {
                    let r = match &self.kind {
                        super::CollectionIterKind::Flat { rem, .. } => rem.len() / (st as usize),
                        super::CollectionIterKind::Chunked(_) => 0,
                    };
                    return (r, Some(r));
                }
                let r = match &self.kind {
                    super::CollectionIterKind::Flat { index, end, .. } => (*end - *index) as usize,
                    super::CollectionIterKind::Chunked(cur) => cur.remaining(),
                };
                (r, Some(r))
            }
            #[inline]
            fn nth(&mut self, n: usize) -> Option<Self::Item> {
                if let Some(st) = $stride {
                    let super::CollectionIterKind::Flat { rem, index, .. } = &mut self.kind else {
                        return None;
                    };
                    let su = st as usize;
                    if n >= rem.len() / su {
                        *rem = &[];
                        return None;
                    }
                    *rem = &rem[n.wrapping_mul(su)..];
                    if $needs_idx {
                        *index = index.wrapping_add(n as u32);
                    }
                    return self.next();
                }
                let super::CollectionIterKind::Chunked(cur) = &mut self.kind else {
                    return None;
                };
                if n >= cur.remaining() {
                    cur.exhaust();
                    return None;
                }
                for _ in 0..n {
                    if let Err(e) = cur.next_rel() {
                        cur.exhaust();
                        return Some(Err(e));
                    }
                }
                self.next()
            }
        }
        impl<'a, $($igen)*> DoubleEndedIterator for $name<'a, $($arg),*> {
            #[inline]
            fn next_back(&mut self) -> Option<Self::Item> {
                if let Some(st) = $stride {
                    let super::CollectionIterKind::Flat { rem, base, end, .. } = &mut self.kind
                    else {
                        return None;
                    };
                    let cut = rem.len().checked_sub(st as usize)?;
                    let (head, slot) = rem.split_at(cut);
                    *rem = head;
                    if $needs_idx {
                        *end = end.wrapping_sub(1);
                    }
                    return Some(Self::decode_flat(slot, *base, *end, st));
                }
                let super::CollectionIterKind::Chunked(cur) = &mut self.kind else {
                    return None;
                };
                if cur.remaining() == 0 {
                    return None;
                }
                match cur.next_back_span() {
                    Ok($span) => {
                        let ($bytes, $cbase) = (cur.bytes, cur.base);
                        Some($chunk_body)
                    }
                    Err(e) => {
                        cur.exhaust();
                        Some(Err(e))
                    }
                }
            }
            #[inline]
            fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
                if let Some(st) = $stride {
                    let super::CollectionIterKind::Flat { rem, end, .. } = &mut self.kind else {
                        return None;
                    };
                    let su = st as usize;
                    if n >= rem.len() / su {
                        *rem = &[];
                        return None;
                    }
                    *rem = &rem[..rem.len().wrapping_sub(n.wrapping_mul(su))];
                    if $needs_idx {
                        *end = end.wrapping_sub(n as u32);
                    }
                    return self.next_back();
                }
                let super::CollectionIterKind::Chunked(cur) = &mut self.kind else {
                    return None;
                };
                if n >= cur.remaining() {
                    cur.exhaust();
                    return None;
                }
                cur.back_idx -= n as u32;
                self.next_back()
            }
        }
        impl<$($igen)*> ExactSizeIterator for $name<'_, $($arg),*> {}
    };
}

mod chunked;
mod list;
mod map;
mod set;

pub use list::{ListIter, ListMut, ListRef};
pub use map::{MapIter, MapKeys, MapMut, MapRef, MapValues};
pub use set::{SetIter, SetMut, SetRef};

use chunked::ChunkCursor;

/// Worst-case per-item structural framing overhead for a single `B = 32` chunked insert/push:
/// covers inner end (`2/4 B`), narrow->wide dir promotion (`62 B`), and chunk split (`10 B`).
const CHUNK_ITEM_OVERHEAD: u32 = 74;

const FAST_SCRATCH: usize = 256;
const LARGE_SCRATCH: usize = 1024;

enum CollectionIterKind<'a> {
    Flat {
        rem: &'a [u8],
        base: u32,
        index: u32,
        end: u32,
    },
    Chunked(ChunkCursor<'a>),
}

impl<'a> CollectionIterKind<'a> {
    #[inline(always)]
    fn new_flat(bytes: &'a [u8], base: u32, count: u32, stride: u32) -> Result<Self> {
        if bytes.len() != madd(4, count, stride)? as usize {
            return Err(err_at(K::InvalidBoundary, base));
        }
        Ok(Self::Flat {
            rem: &bytes[4..],
            base,
            index: 0,
            end: count,
        })
    }

    #[inline(always)]
    fn new_chunked(bytes: &'a [u8], base: u32) -> Result<Self> {
        Ok(Self::Chunked(ChunkCursor::new(bytes, base)?))
    }
}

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
    let sl = &bytes[s.start as usize..s.end as usize];
    if !T::NEEDS_VALIDATION && T::FIXED_SIZE.is_some() {
        T::open_ref(sl, 0)
    } else {
        T::open_ref(sl, add(base, s.start)?)
    }
}
#[inline(always)]
fn encode_slot<T: Schema>(var: &mut [u8], s: Span, val: &T::Init<'_>) -> Result<()> {
    T::encode(val, &mut var[s.start as usize..s.end as usize])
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

#[inline]
fn with_temp<R>(
    len: usize,
    enc: impl FnOnce(&mut [u8]) -> Result<()>,
    f: impl FnOnce(&[u8]) -> Result<R>,
) -> Result<R> {
    if len <= FAST_SCRATCH {
        let mut buf = [0u8; FAST_SCRATCH];
        enc(&mut buf[..len])?;
        return f(&buf[..len]);
    }
    with_temp_large(len, enc, f)
}

#[inline(never)]
fn with_temp_large<R>(
    len: usize,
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
        let mut buf = alloc::vec![0u8; len];
        enc(&mut buf)?;
        f(&buf)
    }
    #[cfg(not(feature = "alloc"))]
    {
        let _ = (enc, f);
        Err(err(K::Capacity))
    }
}

#[inline(always)]
fn with_key_bytes<KeyT: Key, R>(
    key: KeyT::KeyRef<'_>,
    f: impl FnOnce(&[u8]) -> Result<R>,
) -> Result<R> {
    if let Some(raw) = KeyT::as_wire_key_bytes(&key) {
        return f(raw);
    }
    let klen = KeyT::encoded_key_len(key)? as usize;
    if klen <= 32 {
        let mut buf = [0u8; 32];
        KeyT::encode_key_into(key, &mut buf[..klen])?;
        return f(&buf[..klen]);
    }
    with_temp(klen, |d| KeyT::encode_key_into(key, d), f)
}

#[inline(always)]
fn with_fixed_key<KeyT: FixedKey, R>(key: &KeyT, f: impl FnOnce(&[u8]) -> Result<R>) -> Result<R> {
    if let Some(raw) = key.as_key_bytes() {
        return f(raw);
    }
    let k = *key;
    let klen = KeyT::SIZE as usize;
    if klen <= 32 {
        let mut buf = [0u8; 32];
        k.encode_key(&mut buf[..klen]);
        return f(&buf[..klen]);
    }
    with_temp(
        klen,
        |d| {
            k.encode_key(d);
            Ok(())
        },
        f,
    )
}

#[inline(always)]
fn assert_fixed_key_size<KeyT: FixedKey>() {
    const {
        assert!(
            KeyT::SIZE <= crate::codecs::MAX_FIXED_KEY_BYTES,
            "fixed key exceeds MAX_FIXED_KEY_BYTES (1024)"
        );
    }
}

#[inline(always)]
fn check_next_fixed_wire_key<KeyT: FixedKey>(prev: &Option<KeyT>, cur: &KeyT) -> Result<()> {
    assert_fixed_key_size::<KeyT>();
    if let Some(p) = prev {
        with_fixed_key(p, |pb| {
            with_fixed_key(cur, |cb| blubber_core::strided::check_next_wire_key(pb, cb))
        })?;
    }
    Ok(())
}

fn check_sorted_any_keys<'a, KeyT: Key, Item>(
    items: &'a [Item],
    key_of: impl Fn(&'a Item) -> KeyT::KeyRef<'a>,
) -> Result<()> {
    let Some((first, rest)) = items.split_first() else {
        return Ok(());
    };
    let mut prev = key_of(first);
    if KeyT::FIXED_SIZE == Some(32) && !KeyT::NEEDS_VALIDATION {
        if let Some(mut p0) = KeyT::as_wire_key_bytes(&prev).map(|pb| be64(pb, 0)) {
            for it in rest {
                let cur = key_of(it);
                if let Some(cb) = KeyT::as_wire_key_bytes(&cur) {
                    let c0 = be64(cb, 0);
                    if c0 > p0 {
                        p0 = c0;
                        prev = cur;
                        continue;
                    }
                    if c0 < p0 {
                        return Err(err(K::UnsortedKeys));
                    }
                    if let Some(pb) = KeyT::as_wire_key_bytes(&prev) {
                        match cmp_lex_fast(pb, cb) {
                            Ordering::Less => {
                                prev = cur;
                                continue;
                            }
                            Ordering::Equal => return Err(err(K::DuplicateKey)),
                            Ordering::Greater => return Err(err(K::UnsortedKeys)),
                        }
                    }
                }
                check_lex_pair::<KeyT>(prev, cur)?;
                prev = cur;
            }
            return Ok(());
        }
    }
    for it in rest {
        let cur = key_of(it);
        check_lex_pair::<KeyT>(prev, cur)?;
        prev = cur;
    }
    Ok(())
}

#[inline(always)]
fn check_lex_pair<KeyT: Key>(prev: KeyT::KeyRef<'_>, cur: KeyT::KeyRef<'_>) -> Result<()> {
    with_key_bytes::<KeyT, ()>(prev, |pb| {
        with_key_bytes::<KeyT, ()>(cur, |cb| match compare_lex_bytes(pb, cb) {
            Ordering::Less => Ok(()),
            Ordering::Equal => Err(err(K::DuplicateKey)),
            Ordering::Greater => Err(err(K::UnsortedKeys)),
        })
    })
}

#[inline(always)]
fn cmp_lex_fast(a: &[u8], b: &[u8]) -> Ordering {
    if a.len() == 32 && b.len() == 32 {
        let (a0, b0) = (be64(a, 0), be64(b, 0));
        if a0 != b0 {
            return a0.cmp(&b0);
        }
        let (a1, b1) = (be64(a, 8), be64(b, 8));
        if a1 != b1 {
            return a1.cmp(&b1);
        }
        let (a2, b2) = (be64(a, 16), be64(b, 16));
        if a2 != b2 {
            return a2.cmp(&b2);
        }
        return be64(a, 24).cmp(&be64(b, 24));
    }
    let n = a.len().min(b.len());
    let mut i = 0usize;
    while i.wrapping_add(8) <= n {
        let (wa, wb) = (be64(a, i), be64(b, i));
        if wa != wb {
            return wa.cmp(&wb);
        }
        i = i.wrapping_add(8);
    }
    while i < n {
        let (ba, bb) = (a[i], b[i]);
        if ba != bb {
            return ba.cmp(&bb);
        }
        i = i.wrapping_add(1);
    }
    a.len().cmp(&b.len())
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
        match cmp_lex_fast(&entries[off..off.wrapping_add(kw)], target) {
            Ordering::Less => lo = mid.wrapping_add(1),
            Ordering::Greater => hi = mid,
            Ordering::Equal => return (mid as u32, true),
        }
    }
    (lo as u32, false)
}

#[inline(always)]
fn flat_search_key<KeyT: Key>(
    bytes: &[u8],
    base: u32,
    kw: u32,
    stride: u32,
    key: KeyT::KeyRef<'_>,
) -> Result<(u32, u32, bool)> {
    if bytes.len() < 4 {
        return Err(err_at(K::Truncated, base));
    }
    let count = u32le(bytes, 0);
    let need_u64 = 4u64.wrapping_add((count as u64).wrapping_mul(stride as u64));
    if need_u64 > u32::MAX as u64 {
        return Err(err(K::ArithmeticOverflow));
    }
    if bytes.len() != need_u64 as usize {
        return Err(err_at(K::InvalidBoundary, base));
    }
    let entries = &bytes[4..];
    let kwu = kw as usize;
    if let Some(raw) = KeyT::as_wire_key_bytes(&key) {
        let (idx, found) = bsearch_strided(entries, count, kwu, stride as usize, raw);
        return Ok((count, idx, found));
    }
    if kwu <= 32 {
        let mut buf = [0u8; 32];
        KeyT::encode_key_into(key, &mut buf[..kwu])?;
        let (idx, found) = bsearch_strided(entries, count, kwu, stride as usize, &buf[..kwu]);
        return Ok((count, idx, found));
    }
    with_temp(
        kwu,
        |d| KeyT::encode_key_into(key, d),
        |kb| {
            let (idx, found) = bsearch_strided(entries, count, kwu, stride as usize, kb);
            Ok((count, idx, found))
        },
    )
}

fn validate_strided_keys<KeyT: Key>(
    entries: &[u8],
    count: u32,
    kw: u32,
    stride: usize,
    base: u32,
) -> Result<()> {
    debug_assert_eq!(entries.len(), (count as usize).saturating_mul(stride));
    if count <= 1 {
        if count == 1 && KeyT::NEEDS_VALIDATION {
            KeyT::validate_key(&entries[..kw as usize]).map_err(|e| e.rebase(base))?;
        }
        return Ok(());
    }
    if kw == 32 && !KeyT::NEEDS_VALIDATION {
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
    let kwu = kw as usize;
    let mut prev: Option<&[u8]> = None;
    for (i, slot) in entries.chunks_exact(stride).enumerate() {
        let cur = &slot[..kwu];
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

#[inline(always)]
fn count_span(r: &VarRegion<'_>) -> Result<(Span, u32)> {
    let s = r.span()?;
    if s.end.wrapping_sub(s.start) < 4 {
        return Err(err_at(K::Truncated, add(r.fixed_base, s.start)?));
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

fn flat_pop_last_n(r: &mut VarRegion<'_>, stride: u32, n: u32) -> Result<u32> {
    let (s, c) = fixed_span(r, stride)?;
    let take = n.min(c);
    if take == 0 {
        return Ok(0);
    }
    let shrink = mul(take, stride)?;
    r.splice_reserve_subspan(sp(s.end - shrink, s.end), 0, cp(s.start, c - take), None)?;
    Ok(take)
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
