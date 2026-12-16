//! Scoped random-access guards for fixed-width lists and maps.
//!
//! Opening a guard checks the envelope, header and poison once, then lends
//! direct O(1) element or value editors without re-parsing the account header.
//! Disjoint mutable borrows (`get_two_mut`) stay safe (`#![forbid(unsafe_code)]`)
//! and propagate sticky poison across panics and `mem::forget`.

use core::marker::PhantomData;

use crate::codecs::{is_unrestricted_key, KeyBytes};
use crate::edit_handle::{FixedMapWalk, FixedWalk};
use crate::{Edit, ErrorKind, MapKey, Result, Schema};

/// Scoped random-access mutable guard over a fixed-width [`List`](crate::List).
///
/// Created by [`ListMut::fixed_mut`](crate::ListMut::fixed_mut). Retains an
/// exclusive borrow of the admitted fixed element payload without allowing
/// structural resizing while active.
pub struct FixedListMut<'a, T: Schema> {
    walk: FixedWalk<'a>,
    marker: PhantomData<T>,
}

impl<'a, T: Schema> FixedListMut<'a, T> {
    #[inline(always)]
    pub(crate) fn new(walk: FixedWalk<'a>) -> Self {
        Self {
            walk,
            marker: PhantomData,
        }
    }

    #[inline(always)]
    fn width() -> usize {
        T::FIXED_SIZE.expect("FixedListMut requires fixed-width T") as usize
    }

    #[inline(always)]
    fn check_poison(&mut self) -> Result<()> {
        if *self.walk.poisoned {
            return Err(ErrorKind::Poisoned.into());
        }
        Ok(())
    }

    #[inline(always)]
    fn is_poisoned(&self) -> bool {
        *self.walk.poisoned
    }

    #[inline(always)]
    fn start_base(&self) -> usize {
        self.walk.meta.end.wrapping_sub(self.walk.bytes.len())
    }

    /// Returns the number of elements in the list.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.walk.bytes.len() / Self::width()
    }

    /// Returns whether the list is empty.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.walk.bytes.is_empty()
    }

    /// Reads an element by index without re-validating the account envelope.
    #[inline(always)]
    pub fn try_get(&self, index: usize) -> Result<Option<T::Read<'_>>> {
        if self.is_poisoned() {
            return Err(ErrorKind::Poisoned.into());
        }
        let width = Self::width();
        let start = index.saturating_mul(width);
        let Some(end) = start.checked_add(width) else {
            return Ok(None);
        };
        if end > self.walk.bytes.len() {
            return Ok(None);
        }
        let base = self.start_base().wrapping_add(start).min(u32::MAX as usize) as u32;
        let layout = if T::__READ_REGION_NEEDS_LAYOUT {
            blubber_core::Layout::Flat {
                checked: self.walk.meta.layout,
            }
        } else {
            *T::LAYOUT
        };
        T::read_region(&self.walk.bytes[start..end], layout, base).map(Some)
    }

    /// Reads an element by index, panicking on detected corruption or poison.
    #[inline(always)]
    pub fn get(&self, index: usize) -> Option<T::Read<'_>> {
        self.try_get(index)
            .expect("invalid Blubber fixed list element")
    }

    /// Borrows an exclusive mutable editor (`T::Mut`) for element `index` in O(1).
    ///
    /// For `#[blubber::schema]` all-fixed structs, mutating a single field writes
    /// only that field's exact bytes without re-encoding the rest of the struct.
    #[inline(always)]
    pub fn get_mut(&mut self, index: usize) -> Result<Option<T::Mut<'_>>> {
        self.check_poison()?;
        let width = Self::width();
        let Some(start) = index.checked_mul(width) else {
            return Ok(None);
        };
        let Some(end) = start.checked_add(width) else {
            return Ok(None);
        };
        if end > self.walk.bytes.len() {
            return Ok(None);
        }
        let base = self.start_base().wrapping_add(start);
        let region = self.walk.meta.region(
            &mut self.walk.bytes[start..end],
            core::cell::Cell::from_mut(self.walk.poisoned),
            base,
        );
        Ok(Some(T::project(crate::projection::Projection::new(
            Edit::from_region(region),
        ))))
    }

    /// Borrows two disjoint elements `i` and `j` mutably (`i != j`).
    ///
    /// Returns `Err(ErrorKind::InvalidBoundary)` if `i == j`, or `Ok(None)` if
    /// either index is out of bounds. Both editors share the store's sticky
    /// poison state across panics and `mem::forget`.
    #[inline(always)]
    pub fn get_two_mut(&mut self, i: usize, j: usize) -> Result<Option<(T::Mut<'_>, T::Mut<'_>)>> {
        self.check_poison()?;
        if i == j {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let width = Self::width();
        let len = self.len();
        if i >= len || j >= len {
            return Ok(None);
        }
        let base0 = self.start_base();
        let poisoned = core::cell::Cell::from_mut(self.walk.poisoned);
        let (first_idx, second_idx, swapped) = if i < j { (i, j, false) } else { (j, i, true) };
        let split_at = second_idx * width;
        let (left, right) = self.walk.bytes.split_at_mut(split_at);
        let first_start = first_idx * width;
        let first_bytes = &mut left[first_start..first_start + width];
        let second_bytes = &mut right[..width];
        let first_region =
            self.walk
                .meta
                .region(first_bytes, poisoned, base0.wrapping_add(first_start));
        let second_region =
            self.walk
                .meta
                .region(second_bytes, poisoned, base0.wrapping_add(split_at));
        let first_mut = T::project(crate::projection::Projection::new(Edit::from_region(
            first_region,
        )));
        let second_mut = T::project(crate::projection::Projection::new(Edit::from_region(
            second_region,
        )));
        Ok(Some(if swapped {
            (second_mut, first_mut)
        } else {
            (first_mut, second_mut)
        }))
    }

    /// Overwrites element `index` in place with `value`.
    ///
    /// Returns `Err(ErrorKind::IndexOutOfBounds)` when `index >= len` or
    /// `Err(ErrorKind::Poisoned)` if the store is poisoned.
    #[inline(always)]
    pub fn set(&mut self, index: usize, value: T::Init<'_>) -> Result<()> {
        self.check_poison()?;
        let width = Self::width();
        let start = index
            .checked_mul(width)
            .ok_or(ErrorKind::IndexOutOfBounds)?;
        let end = start
            .checked_add(width)
            .ok_or(ErrorKind::IndexOutOfBounds)?;
        if end > self.walk.bytes.len() {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        if !T::__MEASURE_REUSABLE && T::measure(&value)? as usize != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        if T::__ENCODER_AUDITED {
            T::encode(&value, &mut self.walk.bytes[start..end]);
        } else {
            *self.walk.poisoned = true;
            T::encode(&value, &mut self.walk.bytes[start..end]);
            *self.walk.poisoned = false;
        }
        Ok(())
    }

    /// Swaps the encoded bytes of elements `i` and `j` in place.
    ///
    /// Returns `Err(ErrorKind::IndexOutOfBounds)` if either index is out of bounds
    /// or `Err(ErrorKind::Poisoned)` if the store is poisoned.
    #[inline(always)]
    pub fn swap(&mut self, i: usize, j: usize) -> Result<()> {
        self.check_poison()?;
        let len = self.len();
        if i >= len || j >= len {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        if i == j {
            return Ok(());
        }
        let width = Self::width();
        let (lo, hi) = if i < j { (i, j) } else { (j, i) };
        let (left, right) = self.walk.bytes.split_at_mut(hi * width);
        left[lo * width..(lo + 1) * width].swap_with_slice(&mut right[..width]);
        Ok(())
    }

    /// Copies elements from `src` range to `dest` within the list using `copy_within`.
    ///
    /// Returns `Err(ErrorKind::IndexOutOfBounds)` if `src` or `dest` exceeds `len`
    /// or `Err(ErrorKind::Poisoned)` if the store is poisoned.
    #[inline(always)]
    pub fn copy_within(&mut self, src: core::ops::Range<usize>, dest: usize) -> Result<()> {
        self.check_poison()?;
        let len = self.len();
        if src.start > src.end || src.end > len {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let count = src.end - src.start;
        let dest_end = dest.checked_add(count).ok_or(ErrorKind::IndexOutOfBounds)?;
        if dest_end > len {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        if count == 0 || src.start == dest {
            return Ok(());
        }
        let width = Self::width();
        self.walk
            .bytes
            .copy_within(src.start * width..src.end * width, dest * width);
        Ok(())
    }
}

impl<T: Schema> core::fmt::Debug for FixedListMut<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FixedListMut")
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

/// Scoped random-access mutable guard over a fixed-value [`Map`](crate::Map).
///
/// Created by [`MapMut::fixed_mut`](crate::MapMut::fixed_mut). Retains an
/// exclusive borrow of the admitted fixed `(key, value)` entries without allowing
/// structural insertions or removals while active. Keys are immutable; values
/// can be read and mutated in place in O(1) by index or O(log N) by key.
pub struct FixedMapMut<'a, K: MapKey, V: Schema> {
    walk: FixedMapWalk<'a>,
    marker: PhantomData<(K, V)>,
}

impl<'a, K: MapKey, V: Schema> FixedMapMut<'a, K, V> {
    #[inline(always)]
    pub(crate) fn new(walk: FixedMapWalk<'a>) -> Self {
        Self {
            walk,
            marker: PhantomData,
        }
    }

    #[inline(always)]
    fn val_width() -> usize {
        V::FIXED_SIZE.expect("FixedMapMut requires fixed-width V") as usize
    }

    #[inline(always)]
    fn stride() -> usize {
        K::SIZE as usize + Self::val_width()
    }

    #[inline(always)]
    fn check_poison(&mut self) -> Result<()> {
        if *self.walk.walk.poisoned {
            return Err(ErrorKind::Poisoned.into());
        }
        Ok(())
    }

    #[inline(always)]
    fn is_poisoned(&self) -> bool {
        *self.walk.walk.poisoned
    }

    #[inline(always)]
    fn start_base(&self) -> usize {
        self.walk
            .walk
            .meta
            .end
            .wrapping_sub(self.walk.walk.bytes.len())
    }

    /// Returns the number of entries in the map.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.walk.walk.bytes.len() / Self::stride()
    }

    /// Returns whether the map is empty.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.walk.walk.bytes.is_empty()
    }

    #[inline(always)]
    fn encode_checked_query(key: &K) -> Result<KeyBytes<'_, K>> {
        let encoded = KeyBytes::encode(key);
        let query = encoded.as_slice();
        if query.len() != K::SIZE as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let unrestricted = const { is_unrestricted_key::<K>() };
        if !unrestricted {
            K::decode_key(query).map_err(|error| match error {
                crate::Error::Fault { kind, .. } => kind.into(),
                error => error,
            })?;
        }
        Ok(encoded)
    }

    #[inline(always)]
    fn check_key_pair_order(&self, prev_start: usize, curr_start: usize) -> Result<()> {
        let key_len = K::SIZE as usize;
        let bytes: &[u8] = self.walk.walk.bytes;
        let prev_key = &bytes[prev_start..prev_start.wrapping_add(key_len)];
        let curr_key = &bytes[curr_start..curr_start.wrapping_add(key_len)];
        if !const { is_unrestricted_key::<K>() } {
            let base0 = self.start_base();
            K::decode_key(prev_key).map_err(|error| {
                error.rebase(base0.wrapping_add(prev_start).min(u32::MAX as usize) as u32)
            })?;
            K::decode_key(curr_key).map_err(|error| {
                error.rebase(base0.wrapping_add(curr_start).min(u32::MAX as usize) as u32)
            })?;
        }
        match crate::readers::compare_keys_fast(prev_key, curr_key) {
            core::cmp::Ordering::Less => Ok(()),
            core::cmp::Ordering::Equal => Err(crate::Error::new(
                ErrorKind::DuplicateKey,
                self.start_base()
                    .wrapping_add(curr_start)
                    .min(u32::MAX as usize) as u32,
            )),
            core::cmp::Ordering::Greater => Err(crate::Error::new(
                ErrorKind::UnsortedKeys,
                self.start_base()
                    .wrapping_add(curr_start)
                    .min(u32::MAX as usize) as u32,
            )),
        }
    }

    #[inline(always)]
    fn search_encoded(&self, query: &[u8]) -> Result<Option<usize>> {
        let count = self.len();
        if count == 0 {
            return Ok(None);
        }
        let stride = Self::stride();
        let unrestricted = const { is_unrestricted_key::<K>() };
        let lazy = self.walk.walk.meta.lazy == crate::edit_handle::WalkPolicy::Lazy;
        if !lazy && unrestricted {
            return Ok(crate::readers::search_key_bytes(
                self.walk.walk.bytes,
                count,
                stride,
                K::SIZE as usize,
                query,
            )
            .map(|idx| idx as usize));
        }
        if lazy && count >= 2 {
            self.check_key_pair_order(0, (count - 1).wrapping_mul(stride))?;
        }
        let bytes: &[u8] = self.walk.walk.bytes;
        let key_len = K::SIZE as usize;
        let mut lo = 0usize;
        let mut hi = count;
        let mut lo_pos: Option<usize> = None;
        let mut hi_pos: Option<usize> = None;
        let base0 = self.start_base();
        while lo < hi {
            let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
            let start = mid.wrapping_mul(stride);
            let cand = &bytes[start..start.wrapping_add(key_len)];
            if !unrestricted {
                K::decode_key(cand).map_err(|error| {
                    error.rebase(base0.wrapping_add(start).min(u32::MAX as usize) as u32)
                })?;
            }
            if lazy {
                if let Some(prev) = lo_pos {
                    self.check_key_pair_order(prev, start)?;
                }
                if let Some(next) = hi_pos {
                    self.check_key_pair_order(start, next)?;
                }
            }
            match crate::readers::compare_keys_fast(cand, query) {
                core::cmp::Ordering::Equal => {
                    if lazy {
                        if mid > 0 {
                            self.check_key_pair_order(start.wrapping_sub(stride), start)?;
                        }
                        if mid + 1 < count {
                            self.check_key_pair_order(start, start.wrapping_add(stride))?;
                        }
                    }
                    return Ok(Some(mid));
                }
                core::cmp::Ordering::Less => {
                    lo_pos = Some(start);
                    lo = mid.wrapping_add(1);
                }
                core::cmp::Ordering::Greater => {
                    hi_pos = Some(start);
                    hi = mid;
                }
            }
        }
        if lazy && count >= 2 && lo == count {
            self.check_key_pair_order(
                (count - 2).wrapping_mul(stride),
                (count - 1).wrapping_mul(stride),
            )?;
        }
        Ok(None)
    }

    /// Searches for `key` via binary search and returns its slot index if present.
    #[inline(always)]
    pub fn search(&self, key: &K) -> Result<Option<usize>> {
        if self.is_poisoned() {
            return Err(ErrorKind::Poisoned.into());
        }
        let encoded = Self::encode_checked_query(key)?;
        self.search_encoded(encoded.as_slice())
    }

    /// Decodes the key at slot `index`.
    #[inline(always)]
    pub fn key_at(&self, index: usize) -> Result<Option<K>> {
        if self.is_poisoned() {
            return Err(ErrorKind::Poisoned.into());
        }
        if index >= self.len() {
            return Ok(None);
        }
        let start = index * Self::stride();
        let base = self.start_base().wrapping_add(start).min(u32::MAX as usize) as u32;
        K::decode_key(&self.walk.walk.bytes[start..start + K::SIZE as usize])
            .map(Some)
            .map_err(|error| error.rebase(base))
    }

    /// Reads the value at slot `index`.
    #[inline(always)]
    pub fn value_at(&self, index: usize) -> Result<Option<V::Read<'_>>> {
        if self.is_poisoned() {
            return Err(ErrorKind::Poisoned.into());
        }
        if index >= self.len() {
            return Ok(None);
        }
        let stride = Self::stride();
        let val_start = index * stride + K::SIZE as usize;
        let val_end = val_start + Self::val_width();
        let base = self
            .start_base()
            .wrapping_add(val_start)
            .min(u32::MAX as usize) as u32;
        let layout = if V::__READ_REGION_NEEDS_LAYOUT {
            blubber_core::Layout::Flat {
                checked: self.walk.walk.meta.layout,
            }
        } else {
            *V::LAYOUT
        };
        V::read_region(&self.walk.walk.bytes[val_start..val_end], layout, base).map(Some)
    }

    /// Borrows an exclusive mutable editor (`V::Mut`) for the value at slot `index`.
    #[inline(always)]
    pub fn value_at_mut(&mut self, index: usize) -> Result<Option<V::Mut<'_>>> {
        self.check_poison()?;
        if index >= self.len() {
            return Ok(None);
        }
        let stride = Self::stride();
        let val_start = index * stride + K::SIZE as usize;
        let val_end = val_start + Self::val_width();
        let base = self.start_base().wrapping_add(val_start);
        let region = self.walk.walk.meta.region(
            &mut self.walk.walk.bytes[val_start..val_end],
            core::cell::Cell::from_mut(self.walk.walk.poisoned),
            base,
        );
        Ok(Some(V::project(crate::projection::Projection::new(
            Edit::from_region(region),
        ))))
    }

    /// Looks up `key` and reads its value.
    #[inline(always)]
    pub fn try_get(&self, key: &K) -> Result<Option<V::Read<'_>>> {
        match self.search(key)? {
            Some(idx) => self.value_at(idx),
            None => Ok(None),
        }
    }

    /// Looks up `key` and reads its value, panicking on corruption or poison.
    #[inline(always)]
    pub fn get(&self, key: &K) -> Option<V::Read<'_>> {
        self.try_get(key).expect("invalid Blubber fixed map value")
    }

    #[inline(always)]
    fn search_mut(&mut self, key: &K) -> Result<Option<usize>> {
        // Validate caller query key BEFORE probing stored bytes so an invalid
        // caller input never poisons a healthy lazy store.
        let encoded = Self::encode_checked_query(key)?;
        let lazy = self.walk.walk.meta.lazy == crate::edit_handle::WalkPolicy::Lazy;
        self.search_encoded(encoded.as_slice())
            .inspect_err(|error| {
                crate::edit::list_pass::poison_source_error(lazy, *error, self.walk.walk.poisoned);
            })
    }

    /// Looks up `key` in O(log n) and borrows an exclusive mutable editor (`V::Mut`) for its value.
    ///
    /// Returns `Err(ErrorKind::Poisoned)` if poisoned; on a lazy session, corrupt stored keys
    /// encountered during binary search set sticky poison.
    #[inline(always)]
    pub fn get_mut(&mut self, key: &K) -> Result<Option<V::Mut<'_>>> {
        self.check_poison()?;
        match self.search_mut(key)? {
            Some(idx) => self.value_at_mut(idx),
            None => Ok(None),
        }
    }

    /// Borrows two disjoint values at slot indices `i` and `j` mutably (`i != j`).
    ///
    /// Returns `Err(ErrorKind::InvalidBoundary)` if `i == j`, `Ok(None)` if either
    /// index is out of bounds, or `Err(ErrorKind::Poisoned)` if poisoned. Both editors
    /// share the store's sticky poison state across panics and `mem::forget`.
    #[inline(always)]
    pub fn get_two_mut(&mut self, i: usize, j: usize) -> Result<Option<(V::Mut<'_>, V::Mut<'_>)>> {
        self.check_poison()?;
        if i == j {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let len = self.len();
        if i >= len || j >= len {
            return Ok(None);
        }
        let stride = Self::stride();
        let key_len = K::SIZE as usize;
        let base0 = self.start_base();
        let poisoned = core::cell::Cell::from_mut(self.walk.walk.poisoned);
        let (first_idx, second_idx, swapped) = if i < j { (i, j, false) } else { (j, i, true) };
        let split_at = second_idx * stride;
        let (left, right) = self.walk.walk.bytes.split_at_mut(split_at);
        let first_val_start = first_idx * stride + key_len;
        let first_bytes = &mut left[first_val_start..first_val_start + Self::val_width()];
        let second_bytes = &mut right[key_len..stride];
        let first_region =
            self.walk
                .walk
                .meta
                .region(first_bytes, poisoned, base0.wrapping_add(first_val_start));
        let second_region = self.walk.walk.meta.region(
            second_bytes,
            poisoned,
            base0.wrapping_add(split_at + key_len),
        );
        let first_mut = V::project(crate::projection::Projection::new(Edit::from_region(
            first_region,
        )));
        let second_mut = V::project(crate::projection::Projection::new(Edit::from_region(
            second_region,
        )));
        Ok(Some(if swapped {
            (second_mut, first_mut)
        } else {
            (first_mut, second_mut)
        }))
    }

    /// Overwrites the value for an existing `key` in place.
    ///
    /// Returns `Ok(true)` if the key existed and was updated, `Ok(false)` if absent,
    /// or `Err(ErrorKind::Poisoned)` if poisoned. On a lazy session, corrupt stored
    /// keys encountered during binary search set sticky poison.
    #[inline(always)]
    pub fn set(&mut self, key: &K, value: V::Init<'_>) -> Result<bool> {
        self.check_poison()?;
        let Some(idx) = self.search_mut(key)? else {
            return Ok(false);
        };
        let width = Self::val_width();
        if !V::__MEASURE_REUSABLE && V::measure(&value)? as usize != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let val_start = idx * Self::stride() + K::SIZE as usize;
        let val_end = val_start + width;
        if V::__ENCODER_AUDITED {
            V::encode(&value, &mut self.walk.walk.bytes[val_start..val_end]);
        } else {
            *self.walk.walk.poisoned = true;
            V::encode(&value, &mut self.walk.walk.bytes[val_start..val_end]);
            *self.walk.walk.poisoned = false;
        }
        Ok(true)
    }
}

impl<K: MapKey, V: Schema> core::fmt::Debug for FixedMapMut<'_, K, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FixedMapMut")
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}
