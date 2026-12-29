//! Unified `List<T>` (packed flat for fixed `T`; chunked `B = 32` for variable `T`).

use core::marker::PhantomData;

use blubber_core::chunked_list::{self, DEFAULT_CHUNK_SIZE};
use blubber_core::{checked_u32, read_u32, ErrorKind as K, Result};

use crate::codecs::Fixed;
#[cfg(doc)]
use crate::handles::VarRegion;
use crate::handles::{check_add_u32 as add, AncestorRun, FixedMut, MutFromRegion};
use crate::schema::{Kind, List, Schema};

use super::chunked::{
    encode_chunked_items, measure_chunked_items, visit_chunked_items, ChunkCursor,
};
use super::{
    cp, disjoint_fixed, encode_slot, err, err_at, exact_len, fill_strided, fixed_span, madd, mul,
    open_at, sp, ListIterKind, CHUNK_ITEM_OVERHEAD,
};

impl<T: Fixed> List<T> {
    /// Exact spare bytes needed to append `count` fixed-width elements.
    pub const fn push_bytes(count: u32) -> Result<u32> {
        mul(count, T::SIZE)
    }
}

impl<T: Schema> List<T> {
    /// Worst-case spare bytes needed to append one element of `item_bytes` bytes
    /// (`T::SIZE` for fixed `T`; `item_bytes + 74` for variable `T`).
    pub const fn push_var_bytes(item_bytes: u32) -> Result<u32> {
        match T::FIXED_SIZE {
            Some(w) => Ok(w),
            None => add(item_bytes, CHUNK_ITEM_OVERHEAD),
        }
    }
}

impl<T: Schema> Schema for List<T> {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 4;
    const DEPTH: u8 = T::DEPTH.saturating_add(1);
    const WIRE_DESCRIPTOR: &'static crate::identity::WireDescriptor = Self::WIRE_DESCRIPTOR;
    type Init<'a> = &'a [T::Init<'a>];
    type Ref<'a> = ListRef<'a, T>;
    type Mut<'a> = ListMut<'a, T>;

    #[inline(always)]
    fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        if bytes.len() < 4 {
            return Err(err_at(K::Truncated, base));
        }
        Ok(ListRef {
            bytes,
            base,
            _marker: PhantomData,
        })
    }

    fn validate(bytes: &[u8]) -> Result<()> {
        if let Some(w) = T::FIXED_SIZE {
            let (len, count) = (checked_u32(bytes.len())?, read_u32(bytes, 0)?);
            exact_len(len, madd(4, count, w)?)?;
            if T::NEEDS_VALIDATION {
                for i in 0..count {
                    let s = 4 + i * w;
                    T::validate(&bytes[s as usize..(s + w) as usize]).map_err(|e| e.rebase(s))?;
                }
            }
            return Ok(());
        }
        if T::IS_STR {
            chunked_list::validate_chunked_str_list(bytes, DEFAULT_CHUNK_SIZE)?;
            return Ok(());
        }
        if chunked_list::validate_chunked_list_structure(bytes, DEFAULT_CHUNK_SIZE)? == 0 {
            return Ok(());
        }
        visit_chunked_items(bytes, |item, off| {
            T::validate(item).map_err(|e| e.rebase(off))
        })
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        if let Some(w) = T::FIXED_SIZE {
            return madd(4, checked_u32(init.len())?, w);
        }
        measure_chunked_items(init, |item| T::measure(item))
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
        encode_chunked_items(
            init,
            dst,
            |item| T::measure(item),
            |item, d| T::encode(item, d),
        )
    }
}

impl_collection_common!(
    schema = List [T], ref_ty = ListRef [T: Schema], mut_ty = ListMut [T: Schema],
    impl_gen = [T: Schema], args = [T], marker = T,
    ref_doc = "Zero-copy immutable view over a [`List<T>`].",
    mut_doc = "In-place mutable handle for a [`List<T>`]."
);

impl<'a, T: Schema> ListRef<'a, T> {
    /// Reads element `index`, returning `Ok(None)` when `index >= len()`.
    #[inline]
    pub fn get(&self, index: u32) -> Result<Option<T::Ref<'a>>> {
        let count = self.len()?;
        if index >= count {
            return Ok(None);
        }
        if let Some(w) = T::FIXED_SIZE {
            if self.bytes.len() != madd(4, count, w)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            let st = 4 + index * w;
            return Ok(Some(open_at::<T>(self.bytes, self.base, sp(st, st + w))?));
        }
        let loc = chunked_list::lookup_item(self.bytes, index, DEFAULT_CHUNK_SIZE)
            .map_err(|e| e.rebase(self.base))?;
        Ok(Some(open_at::<T>(self.bytes, self.base, loc.item_span)?))
    }

    /// Returns an iterator over all elements in index order (automatically batches UTF-8 for `List<Str>`).
    #[inline(always)]
    pub fn iter(&self) -> Result<ListIter<'a, T>> {
        if let Some(w) = T::FIXED_SIZE {
            let count = self.len()?;
            if self.bytes.len() != madd(4, count, w)? as usize {
                return Err(err_at(K::InvalidBoundary, self.base));
            }
            return Ok(ListIter {
                kind: ListIterKind::Flat {
                    rem: &self.bytes[4..],
                    base: self.base,
                    index: 0,
                    end: count,
                },
                _marker: PhantomData,
            });
        }
        Ok(ListIter {
            kind: ListIterKind::Chunked(ChunkCursor::new(self.bytes, self.base)?),
            _marker: PhantomData,
        })
    }
}

/// Zero-allocation iterator over a [`ListRef<'a, T>`] (batched UTF-8 on `List<Str>`).
pub struct ListIter<'a, T: Schema> {
    kind: ListIterKind<'a>,
    _marker: PhantomData<T>,
}

impl<'a, T: Schema> ListIter<'a, T> {
    #[inline(always)]
    fn decode_flat(slot: &'a [u8], base: u32, idx: u32, w: u32) -> Result<T::Ref<'a>> {
        if !T::NEEDS_VALIDATION {
            T::open_ref(slot, 0)
        } else {
            let off = add(base, add(4, mul(idx, w)?)?)?;
            T::open_ref(slot, off)
        }
    }
}

impl<'a, T: Schema> Iterator for ListIter<'a, T> {
    type Item = Result<T::Ref<'a>>;
    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(w) = T::FIXED_SIZE {
            let ListIterKind::Flat {
                rem, base, index, ..
            } = &mut self.kind
            else {
                return None;
            };
            let (slot, tail) = rem.split_at_checked(w as usize)?;
            *rem = tail;
            let idx = *index;
            if T::NEEDS_VALIDATION {
                *index = idx.wrapping_add(1);
            }
            return Some(Self::decode_flat(slot, *base, idx, w));
        }
        let ListIterKind::Chunked(cur) = &mut self.kind else {
            return None;
        };
        if cur.remaining() == 0 {
            return None;
        }
        if T::IS_STR {
            return Some(match cur.next_str_batched() {
                Ok(s) => T::open_str_trusted(s, 0),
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
        Some(open_at::<T>(cur.bytes, cur.base, sp(abs_s, abs_e)))
    }
    #[inline(always)]
    fn size_hint(&self) -> (usize, Option<usize>) {
        if let Some(w) = T::FIXED_SIZE {
            let rem = match &self.kind {
                ListIterKind::Flat { rem, .. } => rem.len() / (w as usize),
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
        if let Some(w) = T::FIXED_SIZE {
            let ListIterKind::Flat { rem, index, .. } = &mut self.kind else {
                return None;
            };
            let wu = w as usize;
            if n >= rem.len() / wu {
                *rem = &[];
                return None;
            }
            *rem = &rem[n.wrapping_mul(wu)..];
            if T::NEEDS_VALIDATION {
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

impl<'a, T: Schema> DoubleEndedIterator for ListIter<'a, T> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if let Some(w) = T::FIXED_SIZE {
            let ListIterKind::Flat { rem, base, end, .. } = &mut self.kind else {
                return None;
            };
            let cut = rem.len().checked_sub(w as usize)?;
            let (head, slot) = rem.split_at(cut);
            *rem = head;
            if T::NEEDS_VALIDATION {
                *end = end.wrapping_sub(1);
            }
            return Some(Self::decode_flat(slot, *base, *end, w));
        }
        let ListIterKind::Chunked(cur) = &mut self.kind else {
            return None;
        };
        if cur.remaining() == 0 {
            return None;
        }
        match cur.next_back_span() {
            Ok(span) => Some(open_at::<T>(cur.bytes, cur.base, span)),
            Err(e) => {
                cur.exhaust();
                Some(Err(e))
            }
        }
    }
    #[inline]
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        if let Some(w) = T::FIXED_SIZE {
            let ListIterKind::Flat { rem, end, .. } = &mut self.kind else {
                return None;
            };
            let wu = w as usize;
            if n >= rem.len() / wu {
                *rem = &[];
                return None;
            }
            *rem = &rem[..rem.len().wrapping_sub(n.wrapping_mul(wu))];
            if T::NEEDS_VALIDATION {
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

impl<T: Schema> ExactSizeIterator for ListIter<'_, T> {}

impl<'a, T: Schema> ListMut<'a, T> {
    fwd_mut!(
        /// Reads element `index`, returning `Ok(None)` when `index >= len()`.
        pub fn get(&self, index: u32) -> Result<Option<T::Ref<'_>>>;
        /// Returns an iterator over all elements (batched UTF-8 on `List<Str>`).
        pub fn iter(&self) -> Result<ListIter<'_, T>>;
    );

    /// Appends one element to the end of the list (zero-copy direct encode into reserved span).
    #[inline]
    pub fn push(&mut self, value: T::Init<'_>) -> Result<()> {
        if let Some(w) = T::FIXED_SIZE {
            let (s, c) = fixed_span(&self.region, w)?;
            let slot = self.region.splice_reserve_subspan(
                sp(s.end, s.end),
                w,
                cp(s.start, add(c, 1)?),
                None,
            )?;
            return encode_slot::<T>(self.region.var, slot, &value);
        }
        let vl = T::measure(&value)?;
        self.region.edit_growable_in_place(false, |buf, used| {
            let (new_used, slot) =
                chunked_list::reserve_push_item(buf, used, DEFAULT_CHUNK_SIZE, vl)?;
            T::encode(&value, &mut buf[slot.start as usize..slot.end as usize])?;
            Ok((new_used, ()))
        })
    }

    /// Overwrites element `index` in place (zero-copy direct encode into reserved span).
    pub fn set(&mut self, index: u32, value: T::Init<'_>) -> Result<()> {
        if let Some(w) = T::FIXED_SIZE {
            let (s, c) = fixed_span(&self.region, w)?;
            if index >= c {
                return Err(err(K::IndexOutOfBounds));
            }
            let at = s.start.wrapping_add(4).wrapping_add(index.wrapping_mul(w));
            return encode_slot::<T>(self.region.var, sp(at, at.wrapping_add(w)), &value);
        }
        let vl = T::measure(&value)?;
        let loc = {
            let s = self.region.span()?;
            let base = add(self.region.fixed_base, s.start)?;
            let active = &self.region.active_var()[s.start as usize..s.end as usize];
            chunked_list::lookup_item(active, index, DEFAULT_CHUNK_SIZE)
                .map_err(|e| e.rebase(base))?
        };
        let try_in_place = vl <= loc.item_span.end - loc.item_span.start;
        self.region
            .edit_growable_in_place(try_in_place, |buf, used| {
                let (new_used, slot) = chunked_list::reserve_replace_chunk_item(
                    buf,
                    used,
                    DEFAULT_CHUNK_SIZE,
                    loc.chunk_idx,
                    loc.item_in_chunk,
                    vl,
                )?;
                T::encode(&value, &mut buf[slot.start as usize..slot.end as usize])?;
                Ok((new_used, ()))
            })
    }

    /// Removes element `index`, preserving order of remaining elements.
    pub fn remove(&mut self, index: u32) -> Result<()> {
        if let Some(w) = T::FIXED_SIZE {
            let (s, c) = fixed_span(&self.region, w)?;
            if index >= c {
                return Err(err(K::IndexOutOfBounds));
            }
            if c == 1 {
                return self.clear();
            }
            let at = s.start.wrapping_add(4).wrapping_add(index.wrapping_mul(w));
            self.region.splice_reserve_subspan(
                sp(at, at.wrapping_add(w)),
                0,
                cp(s.start, c - 1),
                None,
            )?;
            return Ok(());
        }
        self.region.edit_growable_in_place(true, |buf, used| {
            let new_used = chunked_list::remove_item(buf, used, index, DEFAULT_CHUNK_SIZE)?;
            Ok((new_used, ()))
        })
    }

    /// Consumes `self` and descends into element `index` as `T::Mut<'a>`.
    pub fn at_mut(self, index: u32) -> Result<T::Mut<'a>>
    where
        T: MutFromRegion,
    {
        if let Some(w) = T::FIXED_SIZE {
            let (s, c) = fixed_span(&self.region, w)?;
            if index >= c {
                return Err(err(K::IndexOutOfBounds));
            }
            let at = s.start.wrapping_add(4).wrapping_add(index.wrapping_mul(w));
            return T::from_var_region(self.region.descend_fixed_leaf(sp(at, at.wrapping_add(w))));
        }
        let s = self.region.span()?;
        let base = add(self.region.fixed_base, s.start)?;
        let loc = chunked_list::lookup_item(
            &self.region.active_var()[s.start as usize..s.end as usize],
            index,
            DEFAULT_CHUNK_SIZE,
        )
        .map_err(|e| e.rebase(base))?;
        let vu = self.region.var_used();
        let child = sp(s.start + loc.item_span.start, s.start + loc.item_span.end);
        let anc = AncestorRun::new_chunk(s.start, vu - s.end, loc.chunk_idx, loc.item_in_chunk);
        T::from_var_region(self.region.descend_chunk(child, anc)?)
    }
}

impl<'a, T: Fixed> ListMut<'a, T> {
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
    /// Removes up to `n` trailing elements in `O(1)` time (single splice), returning the count removed.
    pub fn pop_last_n(&mut self, n: u32) -> Result<u32> {
        let (s, c) = fixed_span(&self.region, T::SIZE)?;
        let take = n.min(c);
        if take == 0 {
            return Ok(0);
        }
        let shrink = mul(take, T::SIZE)?;
        self.region.splice_reserve_subspan(
            sp(s.end - shrink, s.end),
            0,
            cp(s.start, c - take),
            None,
        )?;
        Ok(take)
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
