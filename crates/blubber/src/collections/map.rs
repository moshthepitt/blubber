//! Unified `Map<K, V>` (packed flat for fixed `K` & `V`; chunked sorted `B = 32` otherwise)
//! and shared sorted fixed-stride batch helpers.

use core::cmp::Ordering;
use core::marker::PhantomData;

use blubber_core::chunked_list::{self, DEFAULT_CHUNK_SIZE};
use blubber_core::map_ops::{compare_lex_bytes, remove_sorted_fixed_entries};
use blubber_core::strided::{
    remove_sorted_wire_keys, validate_strided_keys as core_validate_strided,
};
use blubber_core::{checked_u32, read_u32, ErrorKind as K, Result, Span};

use crate::codecs::{Fixed, FixedKey, Key};
use crate::handles::{check_add_u32 as add, AncestorRun, FixedMut, MutFromRegion, VarRegion};
use crate::schema::{Kind, Map, Schema};

use super::chunked::{
    chunked_bsearch, chunked_edge_span, chunked_insert_miss, chunked_map_entry_len,
    chunked_remove_at, chunked_replace_at, encode_chunked_items, encode_chunked_map_entry,
    measure_chunked_items, split_chunked_map_entry, visit_chunked_items, ChunkedSearch, KeySplit,
};
use super::{
    assert_fixed_key_size, bsearch_strided, check_next_fixed_wire_key, check_sorted_any_keys,
    cmp_lex_fast, cp, disjoint_fixed, err, err_at, exact_len, fill_strided, fixed_span,
    flat_pop_last_n, flat_search_key, madd, mul, open_at, sp, u32le, validate_strided_keys,
    with_fixed_key, with_key_bytes, CollectionIterKind, CHUNK_ITEM_OVERHEAD,
};

impl<KeyT: Key, V: Schema> Map<KeyT, V> {
    /// Worst-case spare bytes needed to insert one `(key, val)` entry of `(key_bytes, val_bytes)` bytes.
    pub const fn entry_bytes(key_bytes: u32, val_bytes: u32) -> Result<u32> {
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
    const DEPTH: u8 = {
        if let Some(kw) = KeyT::FIXED_SIZE {
            assert!(
                kw <= crate::codecs::MAX_FIXED_KEY_BYTES,
                "Map FixedKey exceeds MAX_FIXED_KEY_BYTES (1024)"
            );
        }
        Self::WIRE_DESCRIPTOR.depth()
    };
    const WIRE_DESCRIPTOR: &'static crate::identity::WireDescriptor = Self::WIRE_DESCRIPTOR;
    type Init<'a> = &'a [(KeyT::KeyInit<'a>, V::Init<'a>)];
    type Ref<'a> = MapRef<'a, KeyT, V>;
    type Mut<'a> = MapMut<'a, KeyT, V>;

    #[inline(always)]
    fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        let _ = Self::DEPTH;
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
        let _ = Self::DEPTH;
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
        let _ = Self::DEPTH;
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

    /// Binary searches for `key` in canonical wire-key order, returning `Ok(Ok(index))`
    /// if present or `Ok(Err(insert_index))` if absent.
    #[inline]
    pub fn binary_search(&self, key: KeyT::KeyRef<'_>) -> Result<core::result::Result<u32, u32>> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let st = add(kw, vw)?;
            let (_, idx, found) = flat_search_key::<KeyT>(self.bytes, self.base, kw, st, key)?;
            return Ok(if found { Ok(idx) } else { Err(idx) });
        }
        let global = |chunk_idx: u32, local_idx: u16| -> Result<u32> {
            let prev_cum = if chunk_idx == 0 {
                0
            } else {
                u32le(self.bytes, 8 + ((chunk_idx - 1) as usize) * 8)
            };
            add(prev_cum, u32::from(local_idx))
        };
        match self.search_chunked(key)? {
            ChunkedSearch::Empty => Ok(Err(0)),
            ChunkedSearch::Found {
                chunk_idx,
                local_idx,
                ..
            } => Ok(Ok(global(chunk_idx, local_idx)?)),
            ChunkedSearch::NotFound {
                chunk_idx,
                local_idx,
            } => Ok(Err(global(chunk_idx, local_idx)?)),
        }
    }

    #[inline(always)]
    fn decode_flat_entry(
        &self,
        idx: u32,
        kw: u32,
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
            return self.decode_flat_entry(index, kw, st).map(Some);
        }
        let loc = chunked_list::lookup_item(self.bytes, index, DEFAULT_CHUNK_SIZE)
            .map_err(|e| e.rebase(self.base))?;
        decode_chunked_map_item::<KeyT, V>(self.bytes, self.base, loc.item_span).map(Some)
    }

    #[inline]
    fn edge_entry(&self, last: bool) -> Result<Option<(KeyT::Borrow<'a>, V::Ref<'a>)>> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let c = self.len()?;
            if c == 0 {
                return Ok(None);
            }
            let st = add(kw, vw)?;
            if self.bytes.len() != madd(4, c, st)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return self
                .decode_flat_entry(if last { c - 1 } else { 0 }, kw, st)
                .map(Some);
        }
        let Some(sp_edge) = chunked_edge_span(self.bytes, self.base, last)? else {
            return Ok(None);
        };
        decode_chunked_map_item::<KeyT, V>(self.bytes, self.base, sp_edge).map(Some)
    }

    /// Reads the smallest-key `(K, V)` entry in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn first_key_value(&self) -> Result<Option<(KeyT::Borrow<'a>, V::Ref<'a>)>> {
        self.edge_entry(false)
    }

    /// Reads the largest-key `(K, V)` entry in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn last_key_value(&self) -> Result<Option<(KeyT::Borrow<'a>, V::Ref<'a>)>> {
        self.edge_entry(true)
    }

    #[inline(always)]
    fn make_iter_kind(&self) -> Result<CollectionIterKind<'a>> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            return CollectionIterKind::new_flat(self.bytes, self.base, self.len()?, add(kw, vw)?);
        }
        CollectionIterKind::new_chunked(self.bytes, self.base)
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

#[inline(always)]
fn map_flat_stride<KeyT: Key, V: Schema>() -> Option<u32> {
    match (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
        (Some(kw), Some(vw)) => Some(kw.wrapping_add(vw)),
        _ => None,
    }
}

#[inline(always)]
fn decode_flat_map_key<'a, KeyT: Key>(
    slot: &'a [u8],
    base: u32,
    idx: u32,
    st: u32,
) -> Result<KeyT::Borrow<'a>> {
    let kwu = KeyT::FIXED_SIZE.unwrap_or(0) as usize;
    if !KeyT::NEEDS_VALIDATION {
        KeyT::decode_key(&slot[..kwu])
    } else {
        let ko = add(base, add(4, mul(idx, st)?)?)?;
        KeyT::decode_key(&slot[..kwu]).map_err(|e| e.rebase(ko))
    }
}

#[inline(always)]
fn decode_flat_map_val<'a, KeyT: Key, V: Schema>(
    slot: &'a [u8],
    base: u32,
    idx: u32,
    st: u32,
) -> Result<V::Ref<'a>> {
    let kw = KeyT::FIXED_SIZE.unwrap_or(0);
    let kwu = kw as usize;
    if !V::NEEDS_VALIDATION {
        V::open_ref(&slot[kwu..], 0)
    } else {
        let vo = add(base, add(add(4, mul(idx, st)?)?, kw)?)?;
        V::open_ref(&slot[kwu..], vo)
    }
}

impl_collection_iter!(
    name = MapIter [KeyT: Key, V: Schema],
    impl_gen = [KeyT: Key, V: Schema],
    args = [KeyT, V],
    marker = (KeyT, V),
    item = (KeyT::Borrow<'a>, V::Ref<'a>),
    doc = "Zero-allocation iterator yielding `(K::Borrow<'a>, V::Ref<'a>)` from a [`MapRef<'a, K, V>`].",
    stride = map_flat_stride::<KeyT, V>(),
    needs_idx = KeyT::NEEDS_VALIDATION || V::NEEDS_VALIDATION,
    flat = |slot, base, idx, st| {
        let k = decode_flat_map_key::<KeyT>(slot, base, idx, st)?;
        let v = decode_flat_map_val::<KeyT, V>(slot, base, idx, st)?;
        Ok((k, v))
    },
    chunk = |bytes, cbase, span| decode_chunked_map_item::<KeyT, V>(bytes, cbase, span),
);

impl_collection_iter!(
    name = MapKeys [KeyT: Key, V: Schema],
    impl_gen = [KeyT: Key, V: Schema],
    args = [KeyT, V],
    marker = (KeyT, V),
    item = KeyT::Borrow<'a>,
    doc = "Zero-allocation iterator yielding keys `K::Borrow<'a>` from a [`MapRef<'a, K, V>`].",
    stride = map_flat_stride::<KeyT, V>(),
    needs_idx = KeyT::NEEDS_VALIDATION,
    flat = |slot, base, idx, st| decode_flat_map_key::<KeyT>(slot, base, idx, st),
    chunk = |bytes, cbase, span| decode_chunked_map_key::<KeyT, V>(bytes, cbase, span),
);

impl_collection_iter!(
    name = MapValues [KeyT: Key, V: Schema],
    impl_gen = [KeyT: Key, V: Schema],
    args = [KeyT, V],
    marker = (KeyT, V),
    item = V::Ref<'a>,
    doc = "Zero-allocation iterator yielding values `V::Ref<'a>` from a [`MapRef<'a, K, V>`].",
    stride = map_flat_stride::<KeyT, V>(),
    needs_idx = V::NEEDS_VALIDATION,
    flat = |slot, base, idx, st| decode_flat_map_val::<KeyT, V>(slot, base, idx, st),
    chunk = |bytes, cbase, span| decode_chunked_map_val::<KeyT, V>(bytes, cbase, span),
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
        /// Binary searches for `key` in canonical wire-key order (`Ok(idx)` or `Err(insert_idx)`).
        pub fn binary_search(
            &self,
            key: KeyT::KeyRef<'_>,
        ) -> Result<core::result::Result<u32, u32>>;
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
                chunked_replace_at(
                    &mut self.region,
                    chunk_idx,
                    local_idx,
                    item_span.end - item_span.start,
                    entry_len,
                    |d| encode_chunked_map_entry::<KeyT, V>(key, kl, &value, d),
                )?;
                Ok(false)
            }
            ChunkedSearch::Empty | ChunkedSearch::NotFound { .. } => {
                let pos = match search {
                    ChunkedSearch::NotFound {
                        chunk_idx,
                        local_idx,
                    } => Some((chunk_idx, local_idx)),
                    _ => None,
                };
                chunked_insert_miss(&mut self.region, pos, entry_len, |d| {
                    encode_chunked_map_entry::<KeyT, V>(key, kl, &value, d)
                })
            }
        }
    }

    /// Removes `key`, returning `Ok(true)` if removed or `Ok(false)` if absent.
    pub fn remove(&mut self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            return flat_fixed_remove_key::<KeyT>(&mut self.region, key, kw, vw);
        }
        let ChunkedSearch::Found {
            chunk_idx,
            local_idx,
            ..
        } = self.as_ref()?.search_chunked(key)?
        else {
            return Ok(false);
        };
        chunked_remove_at(&mut self.region, chunk_idx, local_idx)
    }

    #[inline]
    fn descend_flat(self, s_start: u32, idx: u32, kw: u32, vw: u32, st: u32) -> Result<V::Mut<'a>>
    where
        V: MutFromRegion,
    {
        let pos = s_start
            .wrapping_add(4)
            .wrapping_add(idx.wrapping_mul(st))
            .wrapping_add(kw);
        V::from_var_region(
            self.region
                .descend_fixed_leaf(sp(pos, pos.wrapping_add(vw))),
        )
    }

    #[inline]
    fn descend_chunked(
        self,
        s: Span,
        base: u32,
        chunk_idx: u32,
        local_idx: u16,
        item_span: Span,
    ) -> Result<V::Mut<'a>>
    where
        V: MutFromRegion,
    {
        let val_span = {
            let active = &self.region.active_var()[s.start as usize..s.end as usize];
            let abs_item = add(base, item_span.start)?;
            let (_, vs_rel) = split_chunked_map_entry::<KeyT, V>(
                &active[item_span.start as usize..item_span.end as usize],
                abs_item,
            )?;
            sp(
                s.start + item_span.start + vs_rel as u32,
                s.start + item_span.end,
            )
        };
        if V::FIXED_SIZE.is_some() {
            return V::from_var_region(self.region.descend_fixed_leaf(val_span));
        }
        let vu = self.region.var_used();
        let anc = AncestorRun::new_chunk(s.start, vu - s.end, chunk_idx, local_idx);
        V::from_var_region(self.region.descend_chunk(val_span, anc)?)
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
            return self.descend_flat(s.start, idx, kw, vw, st);
        }
        let found = {
            let active = &self.region.active_var()[s.start as usize..s.end as usize];
            with_key_bytes::<KeyT, ChunkedSearch>(key, |kb| {
                chunked_bsearch(active, base, kb, KeySplit::for_map::<KeyT, V>())
            })?
        };
        let ChunkedSearch::Found {
            chunk_idx,
            local_idx,
            item_span,
        } = found
        else {
            return Err(err(K::MissingKey));
        };
        self.descend_chunked(s, base, chunk_idx, local_idx, item_span)
    }

    /// Consumes `self` and descends into the value at sorted position `index` as `V::Mut<'a>`.
    pub fn at_mut_by_index(self, index: u32) -> Result<V::Mut<'a>>
    where
        V: MutFromRegion,
    {
        let s = self.region.span()?;
        let base = add(self.region.fixed_base, s.start)?;
        if let (Some(kw), Some(vw)) = (KeyT::FIXED_SIZE, V::FIXED_SIZE) {
            let st = add(kw, vw)?;
            let (_, c) = fixed_span(&self.region, st)?;
            if index >= c {
                return Err(err(K::IndexOutOfBounds));
            }
            return self.descend_flat(s.start, index, kw, vw, st);
        }
        let loc = {
            let active = &self.region.active_var()[s.start as usize..s.end as usize];
            chunked_list::lookup_item(active, index, DEFAULT_CHUNK_SIZE)
                .map_err(|e| e.rebase(base))?
        };
        self.descend_chunked(s, base, loc.chunk_idx, loc.item_in_chunk, loc.item_span)
    }
}

// Shared sorted fixed-stride batch operations for `MapMut<K: FixedKey, V: Fixed>` and `SetMut<K: FixedKey>`.

#[cold]
#[inline(never)]
fn remove_wire_keys_large<KeyT: FixedKey>(
    entries: &mut [u8],
    mut cur: u32,
    stride: u32,
    keys: &[KeyT],
) -> Result<u32> {
    let kw = KeyT::SIZE as usize;
    let su = stride as usize;
    let mut total_removed = 0u32;
    let mut scratch = [0u8; 512];
    let per_batch = 512 / kw;
    if per_batch >= 1 {
        let mut i = 0usize;
        while i < keys.len() {
            let take = (keys.len() - i).min(per_batch);
            for (j, k) in keys[i..i + take].iter().enumerate() {
                k.encode_key(&mut scratch[j * kw..(j + 1) * kw]);
            }
            let rem = remove_sorted_wire_keys(
                &mut entries[..(cur as usize) * su],
                cur,
                KeyT::SIZE,
                stride,
                &scratch[..take * kw],
                take as u32,
            )?;
            cur -= rem;
            total_removed += rem;
            i += take;
        }
    } else {
        for k in keys {
            let rem = with_fixed_key(k, |kb| {
                remove_sorted_wire_keys(
                    &mut entries[..(cur as usize) * su],
                    cur,
                    KeyT::SIZE,
                    stride,
                    kb,
                    1,
                )
            })?;
            cur -= rem;
            total_removed += rem;
        }
    }
    Ok(total_removed)
}

pub(super) fn fixed_sorted_remove_batch<KeyT: FixedKey>(
    r: &mut VarRegion<'_>,
    stride: u32,
    keys: &[KeyT],
) -> Result<u32> {
    assert_fixed_key_size::<KeyT>();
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
    let (mut matched, mut prev_key, mut prev_idx) = (0u32, None::<KeyT>, None::<u32>);
    let mut batch = [0u32; 64];
    {
        let slice = &r.active_var()[ps..pe];
        for key in keys {
            check_next_fixed_wire_key(&prev_key, key)?;
            prev_key = Some(*key);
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
        if (matched as usize) > batch.len() {
            core_validate_strided(slice, c, KeyT::SIZE, stride)
                .map_err(|e| e.rebase(r.fixed_base.saturating_add(s.start + 4)))?;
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
        let removed = remove_wire_keys_large(&mut r.var[ps..pe], c, stride, keys)?;
        debug_assert_eq!(removed, matched);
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
    assert_fixed_key_size::<KeyT>();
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

    let mut prev_key = None::<KeyT>;
    let mut prev_ins = 0u32;
    let mut ins_cache = [0u32; 64];
    let mut all_tail = c == 0;
    {
        let slice = &r.active_var()[ps..pe];
        if c > 0 {
            let last_off = (c as usize - 1) * su;
            let last_key = &slice[last_off..last_off + kw];
            let k0 = key_of(&entries[0]);
            all_tail = with_fixed_key(&k0, |kb| Ok(cmp_lex_fast(last_key, kb) == Ordering::Less))?;
        }
        if all_tail {
            for item in entries {
                let k = key_of(item);
                check_next_fixed_wire_key(&prev_key, &k)?;
                prev_key = Some(k);
            }
        } else {
            if entries.len() > ins_cache.len() {
                core_validate_strided(slice, c, KeyT::SIZE, stride)
                    .map_err(|e| e.rebase(r.fixed_base.saturating_add(s.start + 4)))?;
            }
            for (j, item) in entries.iter().enumerate() {
                let k = key_of(item);
                check_next_fixed_wire_key(&prev_key, &k)?;
                prev_key = Some(k);
                let (idx, found) =
                    with_fixed_key(&k, |kb| Ok(bsearch_strided(slice, c, kw, su, kb)))?;
                if found {
                    return Err(err(K::DuplicateKey));
                }
                if idx < prev_ins {
                    return Err(err_at(
                        K::UnsortedKeys,
                        add(r.fixed_base, s.start + 4 + idx * stride)?,
                    ));
                }
                prev_ins = idx;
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
        flat_pop_last_n(&mut self.region, add(KeyT::SIZE, V::SIZE)?, n)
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

    /// Borrows `N` distinct mutable value handles by key (returns `DuplicateIndex` if any two keys match).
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
