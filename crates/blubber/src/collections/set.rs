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
    chunked_bsearch, chunked_edge_span, chunked_insert_miss, chunked_remove_at,
    encode_chunked_items, measure_chunked_items, visit_chunked_items, ChunkedSearch, KeySplit,
};
use super::map::{
    fixed_sorted_extend_batch, fixed_sorted_remove_batch, flat_fixed_insert_key,
    flat_fixed_remove_key,
};
use super::{
    check_sorted_any_keys, err_at, exact_len, flat_pop_last_n, flat_search_key, madd, mul,
    validate_strided_keys, with_key_bytes, CollectionIterKind, CHUNK_ITEM_OVERHEAD,
};

impl<KeyT: Key> Set<KeyT> {
    /// Worst-case spare bytes needed to insert one key of `key_bytes` bytes
    /// (`K::SIZE` for fixed keys; `key_bytes + 74` for `Str`).
    pub const fn entry_bytes(key_bytes: u32) -> Result<u32> {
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
    const DEPTH: u8 = {
        if let Some(kw) = KeyT::FIXED_SIZE {
            assert!(
                kw <= crate::codecs::MAX_FIXED_KEY_BYTES,
                "Set FixedKey exceeds MAX_FIXED_KEY_BYTES (1024)"
            );
        }
        Self::WIRE_DESCRIPTOR.depth()
    };
    const WIRE_DESCRIPTOR: &'static crate::identity::WireDescriptor = Self::WIRE_DESCRIPTOR;
    type Init<'a> = &'a [KeyT::KeyInit<'a>];
    type Ref<'a> = SetRef<'a, KeyT>;
    type Mut<'a> = SetMut<'a, KeyT>;

    #[inline(always)]
    fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        let _ = Self::DEPTH;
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
        let _ = Self::DEPTH;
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

    #[inline]
    fn edge_key(&self, last: bool) -> Result<Option<KeyT::Borrow<'a>>> {
        if let Some(kw) = KeyT::FIXED_SIZE {
            let c = self.len()?;
            if c == 0 {
                return Ok(None);
            }
            if self.bytes.len() != madd(4, c, kw)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return self
                .decode_flat_key(if last { c - 1 } else { 0 }, kw)
                .map(Some);
        }
        let Some(sp) = chunked_edge_span(self.bytes, self.base, last)? else {
            return Ok(None);
        };
        KeyT::decode_key(&self.bytes[sp.start as usize..sp.end as usize])
            .map_err(|e| e.rebase(self.base.saturating_add(sp.start)))
            .map(Some)
    }

    /// Reads the smallest key in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn first(&self) -> Result<Option<KeyT::Borrow<'a>>> {
        self.edge_key(false)
    }

    /// Reads the largest key in `O(1)` time, or `Ok(None)` when empty.
    #[inline]
    pub fn last(&self) -> Result<Option<KeyT::Borrow<'a>>> {
        self.edge_key(true)
    }

    /// Returns an iterator over all keys in ascending canonical order (batched UTF-8 on `Set<Str>`).
    #[inline(always)]
    pub fn iter(&self) -> Result<SetIter<'a, KeyT>> {
        let kind = match KeyT::FIXED_SIZE {
            Some(kw) => CollectionIterKind::new_flat(self.bytes, self.base, self.len()?, kw)?,
            None => CollectionIterKind::new_chunked(self.bytes, self.base)?,
        };
        Ok(SetIter {
            kind,
            _marker: PhantomData,
        })
    }
}

impl_collection_iter!(
    name = SetIter [KeyT: Key],
    impl_gen = [KeyT: Key],
    args = [KeyT],
    marker = KeyT,
    item = KeyT::Borrow<'a>,
    doc = "Zero-allocation iterator over a [`SetRef<'a, K>`] (batched UTF-8 on `Set<Str>`).",
    stride = KeyT::FIXED_SIZE,
    needs_idx = KeyT::NEEDS_VALIDATION,
    str_batch = (KeyT::IS_UTF8, |s| KeyT::decode_str_trusted(s)),
    flat = |slot, base, idx, kw| {
        if !KeyT::NEEDS_VALIDATION {
            KeyT::decode_key(slot)
        } else {
            let off = add(base, add(4, mul(idx, kw)?)?)?;
            KeyT::decode_key(slot).map_err(|e| e.rebase(off))
        }
    },
    chunk = |bytes, cbase, span| {
        KeyT::decode_key(&bytes[span.start as usize..span.end as usize])
            .map_err(|e| e.rebase(cbase.saturating_add(span.start)))
    },
);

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
        let pos = match self.as_ref()?.search_chunked(key)? {
            ChunkedSearch::Found { .. } => return Ok(false),
            ChunkedSearch::Empty => None,
            ChunkedSearch::NotFound {
                chunk_idx,
                local_idx,
            } => Some((chunk_idx, local_idx)),
        };
        chunked_insert_miss(&mut self.region, pos, kl, |d| KeyT::encode_key_into(key, d))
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
        chunked_remove_at(&mut self.region, chunk_idx, local_idx)
    }
}

impl<'a, KeyT: FixedKey> SetMut<'a, KeyT> {
    /// Removes up to `n` largest keys from the tail in `O(1)` time (single splice).
    pub fn pop_last_n(&mut self, n: u32) -> Result<u32> {
        flat_pop_last_n(&mut self.region, KeyT::SIZE, n)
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
