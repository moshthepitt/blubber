//! Unified `Set<K>` (packed flat for fixed `K`; chunked sorted `B = 32` for `Str`).

use core::cmp::Ordering;
use core::marker::PhantomData;

use blubber_core::chunked_list::{self, DEFAULT_CHUNK_SIZE};
use blubber_core::map_ops::compare_lex_bytes;
use blubber_core::{checked_u32, read_u32, ErrorKind as K, Result};

use crate::codecs::{FixedKey, Key};
use crate::handles::check_add_u32 as add;
#[cfg(doc)]
use crate::handles::VarRegion;
use crate::schema::{Kind, Schema, Set};

use super::chunked::{
    chunked_bsearch, encode_chunked_items, measure_chunked_items, visit_chunked_items, ChunkCursor,
    ChunkedSearch, KeySplit,
};
use super::map::{
    fixed_sorted_extend_batch, fixed_sorted_pop_last_n, fixed_sorted_remove_batch,
    flat_fixed_insert_key, flat_fixed_remove_key,
};
use super::{
    check_sorted_any_keys, err_at, exact_len, flat_search_key, madd, mul, validate_strided_keys,
    with_key_bytes, ListIterKind, CHUNK_ITEM_OVERHEAD,
};

impl<KeyT: FixedKey> Set<KeyT> {
    /// Exact spare bytes needed to insert `count` fixed-width keys.
    pub const fn insert_bytes(count: u32) -> Result<u32> {
        mul(count, KeyT::SIZE)
    }
}

impl<KeyT: Key> Set<KeyT> {
    /// Worst-case spare bytes needed to insert one key of `key_bytes` bytes
    /// (`K::SIZE` for fixed keys; `key_bytes + 74` for `Str`).
    pub const fn insert_var_bytes(key_bytes: u32) -> Result<u32> {
        match KeyT::FIXED_SIZE {
            Some(kw) => Ok(kw),
            None => add(key_bytes, CHUNK_ITEM_OVERHEAD),
        }
    }
}

impl<KeyT: Key> Schema for Set<KeyT> {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 4;
    const DEPTH: u8 = Self::WIRE_DESCRIPTOR.depth();
    const WIRE_DESCRIPTOR: &'static crate::identity::WireDescriptor = Self::WIRE_DESCRIPTOR;
    type Init<'a> = &'a [KeyT::KeyInit<'a>];
    type Ref<'a> = SetRef<'a, KeyT>;
    type Mut<'a> = SetMut<'a, KeyT>;

    #[inline(always)]
    fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        if bytes.len() < 4 {
            return Err(err_at(K::Truncated, base));
        }
        Ok(SetRef {
            bytes,
            base,
            _marker: PhantomData,
        })
    }

    fn validate(bytes: &[u8]) -> Result<()> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let (len, c) = (checked_u32(bytes.len())?, read_u32(bytes, 0)?);
            exact_len(len, madd(4, c, kw)?)?;
            return validate_strided_keys::<KeyT>(&bytes[4..], c, kw, kw as usize, 4);
        }
        let count = if KeyT::IS_UTF8 {
            chunked_list::validate_chunked_str_list(bytes, DEFAULT_CHUNK_SIZE)?
        } else {
            chunked_list::validate_chunked_list_structure(bytes, DEFAULT_CHUNK_SIZE)?
        };
        if count == 0 {
            return Ok(());
        }
        let mut prev_key: Option<&[u8]> = None;
        visit_chunked_items(bytes, |kb, off| {
            if !KeyT::IS_UTF8 && KeyT::NEEDS_VALIDATION {
                KeyT::validate_key(kb).map_err(|e| e.rebase(off))?;
            }
            if let Some(prev) = prev_key {
                match compare_lex_bytes(prev, kb) {
                    Ordering::Less => {}
                    Ordering::Equal => return Err(err_at(K::DuplicateKey, off)),
                    Ordering::Greater => return Err(err_at(K::UnsortedKeys, off)),
                }
            }
            prev_key = Some(kb);
            Ok(())
        })
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        check_sorted_any_keys::<KeyT, _>(init, |k| KeyT::init_as_ref(k))?;
        if let Some(kw) = KeyT::FIXED_SIZE {
            return madd(4, checked_u32(init.len())?, kw);
        }
        measure_chunked_items(init, |k| KeyT::encoded_key_len(KeyT::init_as_ref(k)))
    }

    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        check_sorted_any_keys::<KeyT, _>(init, |k| KeyT::init_as_ref(k))?;
        if let Some(kw) = KeyT::FIXED_SIZE {
            let c = checked_u32(init.len())?;
            exact_len(checked_u32(dst.len())?, madd(4, c, kw)?)?;
            dst[0..4].copy_from_slice(&c.to_le_bytes());
            let kwu = kw as usize;
            for (i, k) in init.iter().enumerate() {
                KeyT::encode_key_into(
                    KeyT::init_as_ref(k),
                    &mut dst[4 + i * kwu..4 + (i + 1) * kwu],
                )?;
            }
            return Ok(());
        }
        encode_chunked_items(
            init,
            dst,
            |k| KeyT::encoded_key_len(KeyT::init_as_ref(k)),
            |k, d| KeyT::encode_key_into(KeyT::init_as_ref(k), d),
        )
    }
}

impl_collection_common!(
    schema = Set [KeyT], ref_ty = SetRef [KeyT: Key], mut_ty = SetMut [KeyT: Key],
    impl_gen = [KeyT: Key], args = [KeyT], marker = KeyT,
    ref_doc = "Zero-copy immutable view over a [`Set<K>`].",
    mut_doc = "In-place mutable handle for a [`Set<K>`]."
);

impl<'a, KeyT: Key> SetRef<'a, KeyT> {
    #[inline]
    fn search_chunked(&self, key: KeyT::KeyRef<'_>) -> Result<ChunkedSearch> {
        with_key_bytes::<KeyT, ChunkedSearch>(key, |kb| {
            chunked_bsearch(self.bytes, self.base, kb, KeySplit::Whole)
        })
    }

    /// Returns `true` if `key` is in the set (`O(log n)`).
    #[inline]
    pub fn contains(&self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            return Ok(flat_search_key::<KeyT>(self.bytes, self.base, kw, kw, key)?.2);
        }
        Ok(matches!(
            self.search_chunked(key)?,
            ChunkedSearch::Found { .. }
        ))
    }

    #[inline(always)]
    fn decode_flat_key(&self, idx: u32, kw: u32) -> Result<KeyT::Borrow<'a>> {
        let ks = 4 + idx * kw;
        let sl = &self.bytes[ks as usize..(ks + kw) as usize];
        if !KeyT::NEEDS_VALIDATION {
            KeyT::decode_key(sl)
        } else {
            KeyT::decode_key(sl).map_err(|e| e.rebase(self.base.saturating_add(ks)))
        }
    }

    /// Reads the key at sorted position `index`, returning `Ok(None)` when `index >= len()`.
    #[inline]
    pub fn get_by_index(&self, index: u32) -> Result<Option<KeyT::Borrow<'a>>> {
        let c = self.len()?;
        if index >= c {
            return Ok(None);
        }
        if let Some(kw) = KeyT::FIXED_SIZE {
            if self.bytes.len() != madd(4, c, kw)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return self.decode_flat_key(index, kw).map(Some);
        }
        let loc = chunked_list::lookup_item(self.bytes, index, DEFAULT_CHUNK_SIZE)
            .map_err(|e| e.rebase(self.base))?;
        let sp = loc.item_span;
        KeyT::decode_key(&self.bytes[sp.start as usize..sp.end as usize])
            .map_err(|e| e.rebase(self.base.saturating_add(sp.start)))
            .map(Some)
    }

    /// Reads the smallest key in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn first(&self) -> Result<Option<KeyT::Borrow<'a>>> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let c = self.len()?;
            if c == 0 {
                return Ok(None);
            }
            if self.bytes.len() != madd(4, c, kw)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return self.decode_flat_key(0, kw).map(Some);
        }
        let (count, _) =
            chunked_list::read_outer_header(self.bytes).map_err(|e| e.rebase(self.base))?;
        if count == 0 {
            return Ok(None);
        }
        let meta = chunked_list::read_chunk_meta(self.bytes, DEFAULT_CHUNK_SIZE, 0)
            .map_err(|e| e.rebase(self.base))?;
        let sp =
            chunked_list::chunk_item_span(self.bytes, meta, 0).map_err(|e| e.rebase(self.base))?;
        KeyT::decode_key(&self.bytes[sp.start as usize..sp.end as usize])
            .map_err(|e| e.rebase(self.base.saturating_add(sp.start)))
            .map(Some)
    }

    /// Reads the largest key in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn last(&self) -> Result<Option<KeyT::Borrow<'a>>> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let c = self.len()?;
            if c == 0 {
                return Ok(None);
            }
            if self.bytes.len() != madd(4, c, kw)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return self.decode_flat_key(c - 1, kw).map(Some);
        }
        let (count, cc) =
            chunked_list::read_outer_header(self.bytes).map_err(|e| e.rebase(self.base))?;
        if count == 0 {
            return Ok(None);
        }
        let meta = chunked_list::read_chunk_meta(self.bytes, DEFAULT_CHUNK_SIZE, cc - 1)
            .map_err(|e| e.rebase(self.base))?;
        let sp = chunked_list::chunk_item_span(self.bytes, meta, meta.n_items - 1)
            .map_err(|e| e.rebase(self.base))?;
        KeyT::decode_key(&self.bytes[sp.start as usize..sp.end as usize])
            .map_err(|e| e.rebase(self.base.saturating_add(sp.start)))
            .map(Some)
    }

    /// Returns an iterator over all keys in ascending canonical order (batched UTF-8 on `Set<Str>`).
    #[inline(always)]
    pub fn iter(&self) -> Result<SetIter<'a, KeyT>> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let count = self.len()?;
            if self.bytes.len() != madd(4, count, kw)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return Ok(SetIter {
                kind: ListIterKind::Flat {
                    rem: &self.bytes[4..],
                    base: self.base,
                    index: 0,
                    end: count,
                },
                _marker: PhantomData,
            });
        }
        Ok(SetIter {
            kind: ListIterKind::Chunked(ChunkCursor::new(self.bytes, self.base)?),
            _marker: PhantomData,
        })
    }
}

/// Zero-allocation iterator over a [`SetRef<'a, K>`] (batched UTF-8 on `Set<Str>`).
pub struct SetIter<'a, KeyT: Key> {
    kind: ListIterKind<'a>,
    _marker: PhantomData<KeyT>,
}

impl<'a, KeyT: Key> SetIter<'a, KeyT> {
    #[inline(always)]
    fn decode_flat(slot: &'a [u8], base: u32, idx: u32, kw: u32) -> Result<KeyT::Borrow<'a>> {
        if !KeyT::NEEDS_VALIDATION {
            KeyT::decode_key(slot)
        } else {
            let off = add(base, add(4, mul(idx, kw)?)?)?;
            KeyT::decode_key(slot).map_err(|e| e.rebase(off))
        }
    }
}

impl<'a, KeyT: Key> Iterator for SetIter<'a, KeyT> {
    type Item = Result<KeyT::Borrow<'a>>;
    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let ListIterKind::Flat {
                rem, base, index, ..
            } = &mut self.kind
            else {
                return None;
            };
            let (slot, tail) = rem.split_at_checked(kw as usize)?;
            *rem = tail;
            let idx = *index;
            if KeyT::NEEDS_VALIDATION {
                *index = idx.wrapping_add(1);
            }
            return Some(Self::decode_flat(slot, *base, idx, kw));
        }
        let ListIterKind::Chunked(cur) = &mut self.kind else {
            return None;
        };
        if cur.remaining() == 0 {
            return None;
        }
        if KeyT::IS_UTF8 {
            return Some(match cur.next_str_batched() {
                Ok(s) => KeyT::decode_str_trusted(s),
                Err(e) => {
                    cur.exhaust();
                    Err(e)
                }
            });
        }
        let (s, e) = match cur.next_rel() {
            Ok(v) => v,
            Err(err) => {
                cur.exhaust();
                return Some(Err(err));
            }
        };
        let abs_s = (cur.payload_start + s) as u32;
        let abs_e = (cur.payload_start + e) as u32;
        Some(
            KeyT::decode_key(&cur.bytes[abs_s as usize..abs_e as usize])
                .map_err(|err| err.rebase(cur.base.saturating_add(abs_s))),
        )
    }
    #[inline(always)]
    fn size_hint(&self) -> (usize, Option<usize>) {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let rem = match &self.kind {
                ListIterKind::Flat { rem, .. } => rem.len() / (kw as usize),
                ListIterKind::Chunked(_) => 0,
            };
            return (rem, Some(rem));
        }
        let rem = match &self.kind {
            ListIterKind::Flat { index, end, .. } => (*end - *index) as usize,
            ListIterKind::Chunked(cur) => cur.remaining(),
        };
        (rem, Some(rem))
    }
    #[inline]
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let ListIterKind::Flat { rem, index, .. } = &mut self.kind else {
                return None;
            };
            let kwu = kw as usize;
            if n >= rem.len() / kwu {
                *rem = &[];
                return None;
            }
            *rem = &rem[n.wrapping_mul(kwu)..];
            if KeyT::NEEDS_VALIDATION {
                *index = index.wrapping_add(n as u32);
            }
            return self.next();
        }
        let ListIterKind::Chunked(cur) = &mut self.kind else {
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

impl<'a, KeyT: Key> DoubleEndedIterator for SetIter<'a, KeyT> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let ListIterKind::Flat { rem, base, end, .. } = &mut self.kind else {
                return None;
            };
            let cut = rem.len().checked_sub(kw as usize)?;
            let (head, slot) = rem.split_at(cut);
            *rem = head;
            if KeyT::NEEDS_VALIDATION {
                *end = end.wrapping_sub(1);
            }
            return Some(Self::decode_flat(slot, *base, *end, kw));
        }
        let ListIterKind::Chunked(cur) = &mut self.kind else {
            return None;
        };
        if cur.remaining() == 0 {
            return None;
        }
        match cur.next_back_span() {
            Ok(span) => Some(
                KeyT::decode_key(&cur.bytes[span.start as usize..span.end as usize])
                    .map_err(|e| e.rebase(cur.base.saturating_add(span.start))),
            ),
            Err(e) => {
                cur.exhaust();
                Some(Err(e))
            }
        }
    }
    #[inline]
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let ListIterKind::Flat { rem, end, .. } = &mut self.kind else {
                return None;
            };
            let kwu = kw as usize;
            if n >= rem.len() / kwu {
                *rem = &[];
                return None;
            }
            *rem = &rem[..rem.len().wrapping_sub(n.wrapping_mul(kwu))];
            if KeyT::NEEDS_VALIDATION {
                *end = end.wrapping_sub(n as u32);
            }
            return self.next_back();
        }
        let ListIterKind::Chunked(cur) = &mut self.kind else {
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

impl<KeyT: Key> ExactSizeIterator for SetIter<'_, KeyT> {}

impl<'a, KeyT: Key> SetMut<'a, KeyT> {
    fwd_mut!(
        /// Returns `true` if `key` is in the set.
        pub fn contains(&self, key: KeyT::KeyRef<'_>) -> Result<bool>;
        /// Reads the key at sorted position `index`.
        pub fn get_by_index(&self, index: u32) -> Result<Option<KeyT::Borrow<'_>>>;
        /// Reads the smallest key in `O(1)` time.
        pub fn first(&self) -> Result<Option<KeyT::Borrow<'_>>>;
        /// Reads the largest key in `O(1)` time.
        pub fn last(&self) -> Result<Option<KeyT::Borrow<'_>>>;
        /// Returns an iterator over all keys in ascending canonical order (batched UTF-8 on `Set<Str>`).
        pub fn iter(&self) -> Result<SetIter<'_, KeyT>>;
    );

    /// Inserts `key`, returning `Ok(true)` if newly inserted or `Ok(false)` if already present.
    pub fn insert(&mut self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            return flat_fixed_insert_key::<KeyT>(&mut self.region, key, kw, 0, false, |_| Ok(()));
        }
        let kl = KeyT::encoded_key_len(key)?;
        match self.as_ref()?.search_chunked(key)? {
            ChunkedSearch::Found { .. } => Ok(false),
            ChunkedSearch::Empty => self.region.edit_growable_in_place(false, |buf, used| {
                let (new_used, slot) =
                    chunked_list::reserve_push_item(buf, used, DEFAULT_CHUNK_SIZE, kl)?;
                KeyT::encode_key_into(key, &mut buf[slot.start as usize..slot.end as usize])?;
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
                    kl,
                )?;
                KeyT::encode_key_into(key, &mut buf[slot.start as usize..slot.end as usize])?;
                Ok((new_used, true))
            }),
        }
    }

    /// Removes `key`, returning `Ok(true)` if removed or `Ok(false)` if absent.
    pub fn remove(&mut self, key: KeyT::KeyRef<'_>) -> Result<bool> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            return flat_fixed_remove_key::<KeyT>(&mut self.region, key, kw, 0);
        }
        let ChunkedSearch::Found {
            chunk_idx,
            local_idx,
            ..
        } = self.as_ref()?.search_chunked(key)?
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
}

impl<'a, KeyT: FixedKey> SetMut<'a, KeyT> {
    /// Removes up to `n` largest keys from the tail in `O(1)` time (single splice).
    pub fn pop_last_n(&mut self, n: u32) -> Result<u32> {
        fixed_sorted_pop_last_n(&mut self.region, KeyT::SIZE, n)
    }

    /// Removes a strictly ascending slice of keys in `O(k log n + moved_bytes)`.
    pub fn remove_sorted(&mut self, keys: &[KeyT]) -> Result<u32> {
        fixed_sorted_remove_batch(&mut self.region, KeyT::SIZE, keys)
    }

    /// Merges a strictly ascending slice of unique keys in `O(k log n + moved_bytes)`.
    pub fn extend_sorted(&mut self, keys: &[KeyT]) -> Result<u32> {
        fixed_sorted_extend_batch(&mut self.region, KeyT::SIZE, keys, |k| *k, |_, _| {})
    }
}
