//! Unified `Map<K, V>` (packed flat for fixed `K` & `V`; chunked sorted `B = 32` otherwise)
//! and shared sorted fixed-stride batch helpers.

use core::cmp::Ordering;
use core::marker::PhantomData;

use blubber_core::chunked_list::{self, DEFAULT_CHUNK_SIZE};
use blubber_core::map_ops::{compare_lex_bytes, remove_sorted_fixed_entries};
use blubber_core::{checked_u32, read_u32, ErrorKind as K, Result, Span};

use crate::codecs::{Fixed, FixedKey, Key};
use crate::handles::{check_add_u32 as add, AncestorRun, FixedMut, MutFromRegion, VarRegion};
use crate::schema::{Kind, Map, Schema};

use super::chunked::{
    chunked_bsearch, chunked_map_entry_len, encode_chunked_items, encode_chunked_map_entry,
    measure_chunked_items, split_chunked_map_entry, visit_chunked_items, ChunkCursor,
    ChunkedSearch, KeySplit,
};
use super::{
    bsearch_strided, check_ord, check_sorted_any_keys, cmp_fixed_key_bytes, cp, disjoint_fixed,
    err, err_at, exact_len, fill_strided, fixed_span, flat_search_key, madd, mul, open_at, sp,
    validate_strided_keys, with_fixed_key, with_key_bytes, CHUNK_ITEM_OVERHEAD,
};

impl<KeyT: FixedKey, V: Fixed> Map<KeyT, V> {
    /// Exact spare bytes needed to insert `count` fixed `(K, V)` entries.
    pub const fn insert_bytes(count: u32) -> Result<u32> {
        match KeyT::SIZE.checked_add(V::SIZE) {
            Some(s) => mul(count, s),
            None => Err(err(K::ArithmeticOverflow)),
        }
    }
}

impl<KeyT: Key, V: Schema> Map<KeyT, V> {
    /// Worst-case spare bytes needed to insert one `(key, val)` entry of `(key_bytes, val_bytes)` bytes.
    pub const fn insert_var_bytes(key_bytes: u32, val_bytes: u32) -> Result<u32> {
        match (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            (Some(kw), Some(vw)) => add(kw, vw),
            (Some(kw), None) => match kw.checked_add(val_bytes) {
                Some(e) => add(e, CHUNK_ITEM_OVERHEAD),
                None => Err(err(K::ArithmeticOverflow)),
            },
            (None, Some(vw)) => match key_bytes.checked_add(vw) {
                Some(e) => add(e, CHUNK_ITEM_OVERHEAD),
                None => Err(err(K::ArithmeticOverflow)),
            },
            (None, None) => {
                let hdr = if key_bytes <= 254 { 1u32 } else { 5u32 };
                match hdr.checked_add(key_bytes) {
                    Some(a) => match a.checked_add(val_bytes) {
                        Some(b) => add(b, CHUNK_ITEM_OVERHEAD),
                        None => Err(err(K::ArithmeticOverflow)),
                    },
                    None => Err(err(K::ArithmeticOverflow)),
                }
            }
        }
    }
}

impl<KeyT: Key, V: Schema> Schema for Map<KeyT, V> {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 4;
    const DEPTH: u8 = Self::WIRE_DESCRIPTOR.depth();
    const WIRE_DESCRIPTOR: &'static crate::identity::WireDescriptor = Self::WIRE_DESCRIPTOR;
    type Init<'a> = &'a [(KeyT::KeyInit<'a>, V::Init<'a>)];
    type Ref<'a> = MapRef<'a, KeyT, V>;
    type Mut<'a> = MapMut<'a, KeyT, V>;

    #[inline(always)]
    fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        if bytes.len() < 4 {
            return Err(err_at(K::Truncated, base));
        }
        Ok(MapRef {
            bytes,
            base,
            _marker: PhantomData,
        })
    }

    fn validate(bytes: &[u8]) -> Result<()> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let (len, c) = (checked_u32(bytes.len())?, read_u32(bytes, 0)?);
            let stride = add(kw, vw)?;
            exact_len(len, madd(4, c, stride)?)?;
            validate_strided_keys::<KeyT>(&bytes[4..], c, kw, stride as usize, 4)?;
            if V::NEEDS_VALIDATION {
                for i in 0..c {
                    let vs = 4 + i * stride + kw;
                    V::validate(&bytes[vs as usize..(vs + vw) as usize])
                        .map_err(|e| e.rebase(vs))?;
                }
            }
            return Ok(());
        }
        if chunked_list::validate_chunked_list_structure(bytes, DEFAULT_CHUNK_SIZE)? == 0 {
            return Ok(());
        }
        let mut prev_key: Option<&[u8]> = None;
        visit_chunked_items(bytes, |item, off| {
            let (ks, vs) = split_chunked_map_entry::<KeyT, V>(item, off)?;
            let kb = &item[ks..vs];
            let vb = &item[vs..];
            let k_abs = add(off, ks as u32)?;
            if KeyT::NEEDS_VALIDATION {
                KeyT::validate_key(kb).map_err(|e| e.rebase(k_abs))?;
            }
            if let Some(prev) = prev_key {
                match compare_lex_bytes(prev, kb) {
                    Ordering::Less => {}
                    Ordering::Equal => return Err(err_at(K::DuplicateKey, k_abs)),
                    Ordering::Greater => return Err(err_at(K::UnsortedKeys, k_abs)),
                }
            }
            prev_key = Some(kb);
            if V::NEEDS_VALIDATION || V::FIXED_SIZE.is_none() {
                V::validate(vb).map_err(|e| e.rebase(off + vs as u32))?;
            }
            Ok(())
        })
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        check_sorted_any_keys::<KeyT, _>(init, |(k, _)| KeyT::init_as_ref(k))?;
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            return madd(4, checked_u32(init.len())?, add(kw, vw)?);
        }
        measure_chunked_items(init, |(k, v)| {
            let kl = KeyT::encoded_key_len(KeyT::init_as_ref(k))?;
            let vl = V::measure(v)?;
            chunked_map_entry_len::<KeyT, V>(kl, vl)
        })
    }

    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        check_sorted_any_keys::<KeyT, _>(init, |(k, _)| KeyT::init_as_ref(k))?;
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let (c, stride) = (checked_u32(init.len())?, add(kw, vw)?);
            exact_len(checked_u32(dst.len())?, madd(4, c, stride)?)?;
            dst[0..4].copy_from_slice(&c.to_le_bytes());
            let (kwu, su) = (kw as usize, stride as usize);
            for (i, (k, v)) in init.iter().enumerate() {
                let off = 4 + i * su;
                KeyT::encode_key_into(KeyT::init_as_ref(k), &mut dst[off..off + kwu])?;
                V::encode(v, &mut dst[off + kwu..off + su])?;
            }
            return Ok(());
        }
        encode_chunked_items(
            init,
            dst,
            |(k, v)| {
                let kl = KeyT::encoded_key_len(KeyT::init_as_ref(k))?;
                let vl = V::measure(v)?;
                chunked_map_entry_len::<KeyT, V>(kl, vl)
            },
            |(k, v), d| {
                let kr = KeyT::init_as_ref(k);
                let kl = KeyT::encoded_key_len(kr)?;
                encode_chunked_map_entry::<KeyT, V>(kr, kl, v, d)
            },
        )
    }
}

impl_collection_common!(
    schema = Map [KeyT, V], ref_ty = MapRef [KeyT: Key, V: Schema], mut_ty = MapMut [KeyT: Key, V: Schema],
    impl_gen = [KeyT: Key, V: Schema], args = [KeyT, V], marker = (KeyT, V),
    ref_doc = "Zero-copy immutable view over a [`Map<K, V>`].",
    mut_doc = "In-place mutable handle for a [`Map<K, V>`]."
);

#[inline(always)]
fn decode_chunked_map_item<'a, KeyT: Key, V: Schema>(
    bytes: &'a [u8],
    base: u32,
    item_span: Span,
) -> Result<(KeyT::Borrow<'a>, V::Ref<'a>)> {
    let abs_item = add(base, item_span.start)?;
    let item = &bytes[item_span.start as usize..item_span.end as usize];
    let (ks, vs) = split_chunked_map_entry::<KeyT, V>(item, abs_item)?;
    let k = KeyT::decode_key(&item[ks..vs]).map_err(|e| e.rebase(abs_item + ks as u32))?;
    let v = V::open_ref(&item[vs..], add(abs_item, vs as u32)?)?;
    Ok((k, v))
}

#[inline(always)]
fn decode_chunked_map_key<'a, KeyT: Key, V: Schema>(
    bytes: &'a [u8],
    base: u32,
    item_span: Span,
) -> Result<KeyT::Borrow<'a>> {
    let abs_item = add(base, item_span.start)?;
    let item = &bytes[item_span.start as usize..item_span.end as usize];
    let (ks, vs) = split_chunked_map_entry::<KeyT, V>(item, abs_item)?;
    KeyT::decode_key(&item[ks..vs]).map_err(|e| e.rebase(abs_item + ks as u32))
}

#[inline(always)]
fn decode_chunked_map_val<'a, KeyT: Key, V: Schema>(
    bytes: &'a [u8],
    base: u32,
    item_span: Span,
) -> Result<V::Ref<'a>> {
    let abs_item = add(base, item_span.start)?;
    let item = &bytes[item_span.start as usize..item_span.end as usize];
    let (_, vs) = split_chunked_map_entry::<KeyT, V>(item, abs_item)?;
    V::open_ref(&item[vs..], add(abs_item, vs as u32)?)
}

impl<'a, KeyT: Key, V: Schema> MapRef<'a, KeyT, V> {
    #[inline]
    fn search_chunked(&self, key: KeyT::KeyRef<'_>) -> Result<ChunkedSearch> {
        with_key_bytes::<KeyT, ChunkedSearch>(key, |kb| {
            chunked_bsearch(self.bytes, self.base, kb, KeySplit::for_map::<KeyT, V>())
        })
    }

    /// Looks up `key` in `O(log n)` time.
    #[inline]
    pub fn get(&self, key: KeyT::KeyRef<'_>) -> Result<Option<V::Ref<'a>>> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let st = add(kw, vw)?;
            let (_, idx, found) = flat_search_key::<KeyT>(self.bytes, self.base, kw, st, key)?;
            if !found {
                return Ok(None);
            }
            let vs = 4 + idx * st + kw;
            return Ok(Some(open_at::<V>(self.bytes, self.base, sp(vs, vs + vw))?));
        }
        match self.search_chunked(key)? {
            ChunkedSearch::Found { item_span, .. } => Ok(Some(decode_chunked_map_val::<KeyT, V>(
                self.bytes, self.base, item_span,
            )?)),
            ChunkedSearch::Empty | ChunkedSearch::NotFound { .. } => Ok(None),
        }
    }

    /// Returns `true` if `key` is present.
    #[inline]
    pub fn contains_key(&self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let st = add(kw, vw)?;
            return Ok(flat_search_key::<KeyT>(self.bytes, self.base, kw, st, key)?.2);
        }
        Ok(matches!(
            self.search_chunked(key)?,
            ChunkedSearch::Found { .. }
        ))
    }

    #[inline(always)]
    fn decode_flat_entry(
        &self,
        idx: u32,
        kw: u32,
        _vw: u32,
        st: u32,
    ) -> Result<(KeyT::Borrow<'a>, V::Ref<'a>)> {
        let ks = 4 + idx * st;
        let k_slice = &self.bytes[ks as usize..(ks + kw) as usize];
        let k = if !KeyT::NEEDS_VALIDATION {
            KeyT::decode_key(k_slice)?
        } else {
            KeyT::decode_key(k_slice).map_err(|e| e.rebase(self.base.saturating_add(ks)))?
        };
        let v = open_at::<V>(self.bytes, self.base, sp(ks + kw, ks + st))?;
        Ok((k, v))
    }

    /// Reads the `(K, V)` entry at sorted position `index`, or `Ok(None)` when `index >= len()`.
    #[inline]
    pub fn get_by_index(&self, index: u32) -> Result<Option<(KeyT::Borrow<'a>, V::Ref<'a>)>> {
        let c = self.len()?;
        if index >= c {
            return Ok(None);
        }
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let st = add(kw, vw)?;
            if self.bytes.len() != madd(4, c, st)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return self.decode_flat_entry(index, kw, vw, st).map(Some);
        }
        let loc = chunked_list::lookup_item(self.bytes, index, DEFAULT_CHUNK_SIZE)
            .map_err(|e| e.rebase(self.base))?;
        decode_chunked_map_item::<KeyT, V>(self.bytes, self.base, loc.item_span).map(Some)
    }

    /// Reads the smallest-key `(K, V)` entry in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn first_key_value(&self) -> Result<Option<(KeyT::Borrow<'a>, V::Ref<'a>)>> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let c = self.len()?;
            if c == 0 {
                return Ok(None);
            }
            let st = add(kw, vw)?;
            if self.bytes.len() != madd(4, c, st)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return self.decode_flat_entry(0, kw, vw, st).map(Some);
        }
        let (count, _) =
            chunked_list::read_outer_header(self.bytes).map_err(|e| e.rebase(self.base))?;
        if count == 0 {
            return Ok(None);
        }
        let meta = chunked_list::read_chunk_meta(self.bytes, DEFAULT_CHUNK_SIZE, 0)
            .map_err(|e| e.rebase(self.base))?;
        let sp0 =
            chunked_list::chunk_item_span(self.bytes, meta, 0).map_err(|e| e.rebase(self.base))?;
        decode_chunked_map_item::<KeyT, V>(self.bytes, self.base, sp0).map(Some)
    }

    /// Reads the largest-key `(K, V)` entry in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn last_key_value(&self) -> Result<Option<(KeyT::Borrow<'a>, V::Ref<'a>)>> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let c = self.len()?;
            if c == 0 {
                return Ok(None);
            }
            let st = add(kw, vw)?;
            if self.bytes.len() != madd(4, c, st)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return self.decode_flat_entry(c - 1, kw, vw, st).map(Some);
        }
        let (count, cc) =
            chunked_list::read_outer_header(self.bytes).map_err(|e| e.rebase(self.base))?;
        if count == 0 {
            return Ok(None);
        }
        let meta = chunked_list::read_chunk_meta(self.bytes, DEFAULT_CHUNK_SIZE, cc - 1)
            .map_err(|e| e.rebase(self.base))?;
        let sp_last = chunked_list::chunk_item_span(self.bytes, meta, meta.n_items - 1)
            .map_err(|e| e.rebase(self.base))?;
        decode_chunked_map_item::<KeyT, V>(self.bytes, self.base, sp_last).map(Some)
    }

    #[inline(always)]
    fn make_iter_kind(&self) -> Result<MapIterKind<'a>> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let count = self.len()?;
            let st = add(kw, vw)?;
            if self.bytes.len() != madd(4, count, st)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return Ok(MapIterKind::Flat {
                rem: &self.bytes[4..],
                base: self.base,
                index: 0,
                end: count,
            });
        }
        Ok(MapIterKind::Chunked(ChunkCursor::new(
            self.bytes, self.base,
        )?))
    }

    /// Returns an iterator yielding `(K::Borrow<'a>, V::Ref<'a>)` in ascending canonical key order.
    #[inline(always)]
    pub fn iter(&self) -> Result<MapIter<'a, KeyT, V>> {
        Ok(MapIter {
            kind: self.make_iter_kind()?,
            _marker: PhantomData,
        })
    }

    /// Returns an iterator yielding keys `K::Borrow<'a>` in ascending order without decoding values.
    #[inline(always)]
    pub fn keys(&self) -> Result<MapKeys<'a, KeyT, V>> {
        Ok(MapKeys {
            kind: self.make_iter_kind()?,
            _marker: PhantomData,
        })
    }

    /// Returns an iterator yielding values `V::Ref<'a>` in ascending key order without decoding keys.
    #[inline(always)]
    pub fn values(&self) -> Result<MapValues<'a, KeyT, V>> {
        Ok(MapValues {
            kind: self.make_iter_kind()?,
            _marker: PhantomData,
        })
    }
}

enum MapIterKind<'a> {
    Flat {
        rem: &'a [u8],
        base: u32,
        index: u32,
        end: u32,
    },
    Chunked(ChunkCursor<'a>),
}

impl<'a> MapIterKind<'a> {
    #[inline(always)]
    fn remaining(&self) -> usize {
        match self {
            Self::Flat { index, end, .. } => (*end - *index) as usize,
            Self::Chunked(cur) => cur.remaining(),
        }
    }
}

macro_rules! impl_map_projection_iter {
    (
        name = $name:ident, item = $item:ty, doc = $doc:literal,
        flat = |$slot:ident, $base:ident, $idx:ident, $kw:ident, $st:ident| $flat_body:expr,
        chunk = |$bytes:ident, $cbase:ident, $span:ident| $chunk_body:expr
    ) => {
        #[doc = $doc]
        pub struct $name<'a, KeyT: Key, V: Schema> {
            kind: MapIterKind<'a>,
            _marker: PhantomData<(KeyT, V)>,
        }
        impl<'a, KeyT: Key, V: Schema> Iterator for $name<'a, KeyT, V> {
            type Item = Result<$item>;
            #[inline(always)]
            fn next(&mut self) -> Option<Self::Item> {
                if let (Some($kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
                    let MapIterKind::Flat {
                        rem, base, index, ..
                    } = &mut self.kind
                    else {
                        return None;
                    };
                    let $st = $kw.wrapping_add(vw);
                    let ($slot, tail) = rem.split_at_checked($st as usize)?;
                    *rem = tail;
                    let ($base, $idx) = (*base, *index);
                    if KeyT::NEEDS_VALIDATION || V::NEEDS_VALIDATION {
                        *index = $idx.wrapping_add(1);
                    }
                    return Some((|| -> Result<$item> { $flat_body })());
                }
                let MapIterKind::Chunked(cur) = &mut self.kind else {
                    return None;
                };
                if cur.remaining() == 0 {
                    return None;
                }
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
                    sp(
                        (cur.payload_start + s) as u32,
                        (cur.payload_start + e) as u32,
                    ),
                );
                Some($chunk_body)
            }
            #[inline(always)]
            fn size_hint(&self) -> (usize, Option<usize>) {
                if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
                    let su = kw.wrapping_add(vw) as usize;
                    let r = match &self.kind {
                        MapIterKind::Flat { rem, .. } => rem.len() / su,
                        MapIterKind::Chunked(_) => 0,
                    };
                    return (r, Some(r));
                }
                let r = self.kind.remaining();
                (r, Some(r))
            }
            #[inline]
            fn nth(&mut self, n: usize) -> Option<Self::Item> {
                if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
                    let MapIterKind::Flat { rem, index, .. } = &mut self.kind else {
                        return None;
                    };
                    let su = kw.wrapping_add(vw) as usize;
                    if n >= rem.len() / su {
                        *rem = &[];
                        return None;
                    }
                    *rem = &rem[n.wrapping_mul(su)..];
                    if KeyT::NEEDS_VALIDATION || V::NEEDS_VALIDATION {
                        *index = index.wrapping_add(n as u32);
                    }
                    return self.next();
                }
                let MapIterKind::Chunked(cur) = &mut self.kind else {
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
        impl<'a, KeyT: Key, V: Schema> DoubleEndedIterator for $name<'a, KeyT, V> {
            #[inline]
            fn next_back(&mut self) -> Option<Self::Item> {
                if let (Some($kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
                    let MapIterKind::Flat { rem, base, end, .. } = &mut self.kind else {
                        return None;
                    };
                    let $st = $kw.wrapping_add(vw);
                    let cut = rem.len().checked_sub($st as usize)?;
                    let (head, $slot) = rem.split_at(cut);
                    *rem = head;
                    if KeyT::NEEDS_VALIDATION || V::NEEDS_VALIDATION {
                        *end = end.wrapping_sub(1);
                    }
                    let ($base, $idx) = (*base, *end);
                    return Some((|| -> Result<$item> { $flat_body })());
                }
                let MapIterKind::Chunked(cur) = &mut self.kind else {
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
                if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
                    let MapIterKind::Flat { rem, end, .. } = &mut self.kind else {
                        return None;
                    };
                    let su = kw.wrapping_add(vw) as usize;
                    if n >= rem.len() / su {
                        *rem = &[];
                        return None;
                    }
                    *rem = &rem[..rem.len().wrapping_sub(n.wrapping_mul(su))];
                    if KeyT::NEEDS_VALIDATION || V::NEEDS_VALIDATION {
                        *end = end.wrapping_sub(n as u32);
                    }
                    return self.next_back();
                }
                let MapIterKind::Chunked(cur) = &mut self.kind else {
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
        impl<KeyT: Key, V: Schema> ExactSizeIterator for $name<'_, KeyT, V> {}
    };
}

impl_map_projection_iter!(
    name = MapIter,
    item = (KeyT::Borrow<'a>, V::Ref<'a>),
    doc = "Zero-allocation iterator yielding `(K::Borrow<'a>, V::Ref<'a>)` from a [`MapRef<'a, K, V>`].",
    flat = |slot, base, idx, kw, st| {
        let kwu = kw as usize;
        let k = if !KeyT::NEEDS_VALIDATION {
            KeyT::decode_key(&slot[..kwu])?
        } else {
            let ko = add(base, add(4, mul(idx, st)?)?)?;
            KeyT::decode_key(&slot[..kwu]).map_err(|e| e.rebase(ko))?
        };
        let v = if !V::NEEDS_VALIDATION {
            V::open_ref(&slot[kwu..], 0)?
        } else {
            let vo = add(base, add(add(4, mul(idx, st)?)?, kw)?)?;
            V::open_ref(&slot[kwu..], vo)?
        };
        Ok((k, v))
    },
    chunk = |bytes, cbase, span| decode_chunked_map_item::<KeyT, V>(bytes, cbase, span)
);

impl_map_projection_iter!(
    name = MapKeys,
    item = KeyT::Borrow<'a>,
    doc = "Zero-allocation iterator yielding keys `K::Borrow<'a>` from a [`MapRef<'a, K, V>`].",
    flat = |slot, base, idx, kw, st| {
        let kwu = kw as usize;
        if !KeyT::NEEDS_VALIDATION {
            KeyT::decode_key(&slot[..kwu])
        } else {
            let ko = add(base, add(4, mul(idx, st)?)?)?;
            KeyT::decode_key(&slot[..kwu]).map_err(|e| e.rebase(ko))
        }
    },
    chunk = |bytes, cbase, span| decode_chunked_map_key::<KeyT, V>(bytes, cbase, span)
);

impl_map_projection_iter!(
    name = MapValues,
    item = V::Ref<'a>,
    doc = "Zero-allocation iterator yielding values `V::Ref<'a>` from a [`MapRef<'a, K, V>`].",
    flat = |slot, base, idx, kw, st| {
        let kwu = kw as usize;
        if !V::NEEDS_VALIDATION {
            V::open_ref(&slot[kwu..], 0)
        } else {
            let vo = add(base, add(add(4, mul(idx, st)?)?, kw)?)?;
            V::open_ref(&slot[kwu..], vo)
        }
    },
    chunk = |bytes, cbase, span| decode_chunked_map_val::<KeyT, V>(bytes, cbase, span)
);

pub(super) fn flat_fixed_insert_key<KeyT: Key>(
    r: &mut VarRegion<'_>,
    key: KeyT::KeyRef<'_>,
    kw: u32,
    vw: u32,
    allow_upd: bool,
    enc_val: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<bool> {
    let s = r.span()?;
    let (base, stride) = (add(r.fixed_base, s.start)?, add(kw, vw)?);
    let (c, idx, found) = flat_search_key::<KeyT>(
        &r.active_var()[s.start as usize..s.end as usize],
        base,
        kw,
        stride,
        key,
    )?;
    let pos = s
        .start
        .wrapping_add(4)
        .wrapping_add(idx.wrapping_mul(stride));
    if found {
        if allow_upd {
            let vs = pos.wrapping_add(kw) as usize;
            enc_val(&mut r.var[vs..vs.wrapping_add(vw as usize)])?;
        }
        return Ok(false);
    }
    let slot = r.splice_reserve_subspan(sp(pos, pos), stride, cp(s.start, add(c, 1)?), None)?;
    let dst = &mut r.var[slot.start as usize..slot.end as usize];
    KeyT::encode_key_into(key, &mut dst[..kw as usize])?;
    enc_val(&mut dst[kw as usize..])?;
    Ok(true)
}

pub(super) fn flat_fixed_remove_key<KeyT: Key>(
    r: &mut VarRegion<'_>,
    key: KeyT::KeyRef<'_>,
    kw: u32,
    vw: u32,
) -> Result<bool> {
    let s = r.span()?;
    let (base, stride) = (add(r.fixed_base, s.start)?, add(kw, vw)?);
    let (c, idx, found) = flat_search_key::<KeyT>(
        &r.active_var()[s.start as usize..s.end as usize],
        base,
        kw,
        stride,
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

impl<'a, KeyT: Key, V: Schema> MapMut<'a, KeyT, V> {
    fwd_mut!(
        /// Looks up `key` immutably.
        pub fn get(&self, key: KeyT::KeyRef<'_>) -> Result<Option<V::Ref<'_>>>;
        /// Reads the `(K, V)` entry at sorted position `index`.
        pub fn get_by_index(&self, index: u32) -> Result<Option<(KeyT::Borrow<'_>, V::Ref<'_>)>>;
        /// Reads the smallest-key `(K, V)` entry in `O(1)` time.
        pub fn first_key_value(&self) -> Result<Option<(KeyT::Borrow<'_>, V::Ref<'_>)>>;
        /// Reads the largest-key `(K, V)` entry in `O(1)` time.
        pub fn last_key_value(&self) -> Result<Option<(KeyT::Borrow<'_>, V::Ref<'_>)>>;
        /// Returns `true` if `key` is present.
        pub fn contains_key(&self, key: KeyT::KeyRef<'_>) -> Result<bool>;
        /// Returns an iterator over all entries in ascending canonical key order.
        pub fn iter(&self) -> Result<MapIter<'_, KeyT, V>>;
        /// Returns an iterator over all keys in ascending order without decoding values.
        pub fn keys(&self) -> Result<MapKeys<'_, KeyT, V>>;
        /// Returns an iterator over all values in ascending key order without decoding keys.
        pub fn values(&self) -> Result<MapValues<'_, KeyT, V>>;
    );

    /// Inserts `(key, value)`, rejecting duplicates with [`crate::ErrorKind::DuplicateKey`].
    pub fn insert(&mut self, key: KeyT::KeyRef<'_>, value: V::Init<'_>) -> Result<()> {
        if !self.put(key, value, false)? {
            return Err(err(K::DuplicateKey));
        }
        Ok(())
    }

    /// Inserts `(key, value)` if absent (`Ok(true)`) or replaces existing value (`Ok(false)`).
    pub fn upsert(&mut self, key: KeyT::KeyRef<'_>, value: V::Init<'_>) -> Result<bool> {
        self.put(key, value, true)
    }

    fn put(&mut self, key: KeyT::KeyRef<'_>, value: V::Init<'_>, allow_upd: bool) -> Result<bool> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            return flat_fixed_insert_key::<KeyT>(&mut self.region, key, kw, vw, allow_upd, |d| {
                V::encode(&value, d)
            });
        }
        let kl = KeyT::encoded_key_len(key)?;
        let vl = V::measure(&value)?;
        let entry_len = chunked_map_entry_len::<KeyT, V>(kl, vl)?;
        let search = self.as_ref()?.search_chunked(key)?;
        match search {
            ChunkedSearch::Found {
                chunk_idx,
                local_idx,
                item_span,
            } => {
                if !allow_upd {
                    return Ok(false);
                }
                let try_in_place = entry_len <= item_span.end - item_span.start;
                self.region
                    .edit_growable_in_place(try_in_place, |buf, used| {
                        let (new_used, slot) = chunked_list::reserve_replace_chunk_item(
                            buf,
                            used,
                            DEFAULT_CHUNK_SIZE,
                            chunk_idx,
                            local_idx,
                            entry_len,
                        )?;
                        encode_chunked_map_entry::<KeyT, V>(
                            key,
                            kl,
                            &value,
                            &mut buf[slot.start as usize..slot.end as usize],
                        )?;
                        Ok((new_used, false))
                    })
            }
            ChunkedSearch::Empty => self.region.edit_growable_in_place(false, |buf, used| {
                let (new_used, slot) =
                    chunked_list::reserve_push_item(buf, used, DEFAULT_CHUNK_SIZE, entry_len)?;
                encode_chunked_map_entry::<KeyT, V>(
                    key,
                    kl,
                    &value,
                    &mut buf[slot.start as usize..slot.end as usize],
                )?;
                Ok((new_used, true))
            }),
            ChunkedSearch::NotFound {
                chunk_idx,
                local_idx,
            } => self.region.edit_growable_in_place(false, |buf, used| {
                let (new_used, slot) = chunked_list::reserve_insert_item_at(
                    buf,
                    used,
                    DEFAULT_CHUNK_SIZE,
                    chunk_idx,
                    local_idx,
                    entry_len,
                )?;
                encode_chunked_map_entry::<KeyT, V>(
                    key,
                    kl,
                    &value,
                    &mut buf[slot.start as usize..slot.end as usize],
                )?;
                Ok((new_used, true))
            }),
        }
    }

    /// Removes `key`, returning `Ok(true)` if removed or `Ok(false)` if absent.
    pub fn remove(&mut self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            return flat_fixed_remove_key::<KeyT>(&mut self.region, key, kw, vw);
        }
        let search = self.as_ref()?.search_chunked(key)?;
        let ChunkedSearch::Found {
            chunk_idx,
            local_idx,
            ..
        } = search
        else {
            return Ok(false);
        };
        self.region.edit_growable_in_place(true, |buf, used| {
            let new_used = chunked_list::remove_chunk_item(
                buf,
                used,
                DEFAULT_CHUNK_SIZE,
                chunk_idx,
                local_idx,
            )?;
            Ok((new_used, true))
        })
    }

    /// Consumes `self` and descends into the value for `key` as `V::Mut<'a>`.
    pub fn at_mut(self, key: KeyT::KeyRef<'_>) -> Result<V::Mut<'a>>
    where
        V: MutFromRegion,
    {
        let s = self.region.span()?;
        let base = add(self.region.fixed_base, s.start)?;
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let st = add(kw, vw)?;
            let (_, idx, found) = flat_search_key::<KeyT>(
                &self.region.active_var()[s.start as usize..s.end as usize],
                base,
                kw,
                st,
                key,
            )?;
            if !found {
                return Err(err(K::MissingKey));
            }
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
        let (chunk_idx, local_idx, val_span) = {
            let active = &self.region.active_var()[s.start as usize..s.end as usize];
            let found = with_key_bytes::<KeyT, ChunkedSearch>(key, |kb| {
                chunked_bsearch(active, base, kb, KeySplit::for_map::<KeyT, V>())
            })?;
            let ChunkedSearch::Found {
                chunk_idx,
                local_idx,
                item_span,
            } = found
            else {
                return Err(err(K::MissingKey));
            };
            let abs_item = add(base, item_span.start)?;
            let (_, vs_rel) = split_chunked_map_entry::<KeyT, V>(
                &active[item_span.start as usize..item_span.end as usize],
                abs_item,
            )?;
            let val_span = sp(
                s.start + item_span.start + vs_rel as u32,
                s.start + item_span.end,
            );
            (chunk_idx, local_idx, val_span)
        };
        if V::FIXED_SIZE.is_some() {
            return V::from_var_region(self.region.descend_fixed_leaf(val_span));
        }
        let vu = self.region.var_used();
        let anc = AncestorRun::new_chunk(s.start, vu - s.end, chunk_idx, local_idx);
        V::from_var_region(self.region.descend_chunk(val_span, anc)?)
    }
}

/// Shared sorted fixed-stride batch operations for `MapMut<K: FixedKey, V: Fixed>` and `SetMut<K: FixedKey>`.
pub(super) fn fixed_sorted_pop_last_n(r: &mut VarRegion<'_>, stride: u32, n: u32) -> Result<u32> {
    let (s, c) = fixed_span(r, stride)?;
    let take = n.min(c);
    if take == 0 {
        return Ok(0);
    }
    let shrink = mul(take, stride)?;
    r.splice_reserve_subspan(sp(s.end - shrink, s.end), 0, cp(s.start, c - take), None)?;
    Ok(take)
}

pub(super) fn fixed_sorted_remove_batch<KeyT: FixedKey>(
    r: &mut VarRegion<'_>,
    stride: u32,
    keys: &[KeyT],
) -> Result<u32> {
    let (s, c) = fixed_span(r, stride)?;
    if keys.is_empty() {
        return Ok(0);
    }
    let (ps, pe, kw, su) = (
        (s.start + 4) as usize,
        s.end as usize,
        KeyT::SIZE as usize,
        stride as usize,
    );
    let (mut matched, mut prev_key, mut prev_idx) = (0u32, None, None::<u32>);
    let mut batch = [0u32; 64];
    {
        let slice = &r.active_var()[ps..pe];
        for key in keys {
            check_ord(&mut prev_key, *key)?;
            let (idx, found) = with_fixed_key(key, |kb| Ok(bsearch_strided(slice, c, kw, su, kb)))?;
            if found {
                if let Some(pi) = prev_idx {
                    if idx <= pi {
                        return Err(err_at(
                            K::UnsortedKeys,
                            add(r.fixed_base, s.start + 4 + idx * stride)?,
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
    let (shrink, patch) = (mul(matched, stride)?, cp(s.start, c - matched));
    r.preflight_ancestors(-(shrink as i64), s.end - shrink, patch)?;
    if (matched as usize) <= batch.len() {
        let _ = remove_sorted_fixed_entries(
            &mut r.var[ps..pe],
            c,
            KeyT::SIZE,
            stride,
            &batch[..matched as usize],
        )?;
    } else {
        let (mut cur, mut blen) = (c, 0usize);
        for (ki, key) in keys.iter().enumerate() {
            if let Some(idx) = with_fixed_key(key, |kb| {
                let (i, ok) =
                    bsearch_strided(&r.var[ps..ps + (cur as usize) * su], cur, kw, su, kb);
                Ok(ok.then_some(i))
            })? {
                batch[blen] = idx;
                blen += 1;
            }
            if blen == batch.len() || (ki + 1 == keys.len() && blen > 0) {
                cur = remove_sorted_fixed_entries(
                    &mut r.var[ps..pe],
                    cur,
                    KeyT::SIZE,
                    stride,
                    &batch[..blen],
                )?;
                blen = 0;
            }
        }
    }
    r.splice_reserve_subspan(sp(s.end - shrink, s.end), 0, patch, None)?;
    Ok(matched)
}

pub(super) fn fixed_sorted_extend_batch<KeyT: FixedKey, Item>(
    r: &mut VarRegion<'_>,
    stride: u32,
    entries: &[Item],
    key_of: impl Fn(&Item) -> KeyT,
    write_val: impl Fn(&Item, &mut [u8]),
) -> Result<u32> {
    let (s, c) = fixed_span(r, stride)?;
    if entries.is_empty() {
        return Ok(0);
    }
    let (add_n, kw, su) = (
        checked_u32(entries.len())?,
        KeyT::SIZE as usize,
        stride as usize,
    );
    let nc = add(c, add_n)?;
    let grow = mul(add_n, stride)?;
    let (ps, pe) = ((s.start + 4) as usize, s.end as usize);

    let mut prev_key = None;
    let mut ins_cache = [0u32; 64];
    let mut all_tail = c == 0;
    {
        let slice = &r.active_var()[ps..pe];
        if c > 0 {
            let last_off = (c as usize - 1) * su;
            let last_key = &slice[last_off..last_off + kw];
            let k0 = key_of(&entries[0]);
            all_tail = with_fixed_key(&k0, |kb| {
                Ok(cmp_fixed_key_bytes(last_key, kb) == Ordering::Less)
            })?;
        }
        if all_tail {
            for item in entries {
                check_ord(&mut prev_key, key_of(item))?;
            }
        } else {
            for (j, item) in entries.iter().enumerate() {
                let k = key_of(item);
                check_ord(&mut prev_key, k)?;
                let (idx, found) =
                    with_fixed_key(&k, |kb| Ok(bsearch_strided(slice, c, kw, su, kb)))?;
                if found {
                    return Err(err(K::DuplicateKey));
                }
                if j < ins_cache.len() {
                    ins_cache[j] = idx;
                }
            }
        }
    }

    let slot = r.splice_reserve_subspan(sp(s.end, s.end), grow, cp(s.start, nc), None)?;
    let ps = (slot.start - c * stride) as usize;

    let arr = &mut r.var[ps..ps + (nc as usize) * su];
    if all_tail {
        for (j, item) in entries.iter().enumerate() {
            let off = ((c as usize) + j) * su;
            key_of(item).encode_key(&mut arr[off..off + kw]);
            write_val(item, &mut arr[off + kw..off + su]);
        }
        return Ok(add_n);
    }

    let mut old_end = c;
    let mut j = entries.len();
    while j > 0 {
        j -= 1;
        let k = key_of(&entries[j]);
        let ins = if j < ins_cache.len() {
            ins_cache[j]
        } else {
            with_fixed_key(&k, |kb| {
                Ok(bsearch_strided(&arr[..(old_end as usize) * su], old_end, kw, su, kb).0)
            })?
        };
        let shift = (j + 1) as u32;
        if ins < old_end {
            let src = ins * stride;
            let src_end = old_end * stride;
            let dst = (ins + shift) * stride;
            blubber_core::move_bytes(arr, sp(src, src_end), dst)?;
        }
        let slot = ((ins as usize) + j) * su;
        k.encode_key(&mut arr[slot..slot + kw]);
        write_val(&entries[j], &mut arr[slot + kw..slot + su]);
        old_end = ins;
    }
    Ok(add_n)
}

impl<'a, KeyT: FixedKey, V: Fixed> MapMut<'a, KeyT, V> {
    /// Removes up to `n` largest-key entries from the tail in `O(1)` time (single splice).
    pub fn pop_last_n(&mut self, n: u32) -> Result<u32> {
        fixed_sorted_pop_last_n(&mut self.region, add(KeyT::SIZE, V::SIZE)?, n)
    }

    /// Removes a strictly ascending slice of keys in `O(k log n + moved_bytes)` via Verus-verified [`remove_sorted_fixed_entries`].
    pub fn remove_sorted(&mut self, keys: &[KeyT]) -> Result<u32> {
        fixed_sorted_remove_batch(&mut self.region, add(KeyT::SIZE, V::SIZE)?, keys)
    }

    /// Merges a strictly ascending slice of `(K, V)` entries in `O(k log n + moved_bytes)` via Verus-verified [`blubber_core::move_bytes`].
    pub fn extend_sorted(&mut self, entries: &[(KeyT, V)]) -> Result<u32> {
        fixed_sorted_extend_batch(
            &mut self.region,
            add(KeyT::SIZE, V::SIZE)?,
            entries,
            |(k, _)| *k,
            |(_, v), dst| (*v).encode_into(dst),
        )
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
