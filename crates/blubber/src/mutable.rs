//! Typed projections with short reads and reborrowed in-place edits.

use core::marker::PhantomData;

use crate::edit::ListRequest;

#[cfg(feature = "alloc")]
use crate::OwnedSchema;
use crate::{
    Edit, Entry, ErrorKind, Fixed, FixedListMut, FixedMapMut, List, ListCursorMut, ListIter,
    ListRef, Map, MapCursorMut, MapIter, MapKey, MapKeys, MapRef, MapValues, OccupiedEntry, Result,
    Schema, Str, TryListIter, TryMapIter, TryMapKeys, TryMapValues, VacantEntry,
};

/// A copied fixed value editor. Setting never changes its encoded width.
pub struct ScalarMut<'a, T: Fixed> {
    edit: crate::edit_handle::ScalarEdit<'a>,
    marker: PhantomData<T>,
}

impl<'a, T: Fixed> ScalarMut<'a, T> {
    /// Wraps an exclusive selection without reading storage.
    #[doc(hidden)]
    #[inline(always)]
    pub fn from_edit(edit: crate::__private::Projection<'a, T>) -> Self
    where
        T: Schema,
    {
        Self::from_raw(edit.edit)
    }

    #[inline(always)]
    pub(crate) fn from_raw(edit: Edit<'a>) -> Self {
        Self {
            edit: edit.into_scalar(),
            marker: PhantomData,
        }
    }

    /// Temporarily reborrows this selection for another operation.
    #[inline(always)]
    pub fn reborrow(&mut self) -> ScalarMut<'_, T> {
        ScalarMut {
            edit: self.edit.reborrow(),
            marker: PhantomData,
        }
    }

    /// Decodes the current value, panicking on detected corruption or invalid state.
    pub fn get(&self) -> T {
        self.try_get().expect("invalid Blubber scalar")
    }

    /// Decodes the current exact value and checks its domain.
    #[inline(always)]
    pub fn try_get(&self) -> Result<T> {
        self.edit.read_fixed::<T>()
    }

    /// Replaces the value in one checked operation, preserving its width.
    #[inline(always)]
    pub fn set(&mut self, value: T) -> Result<()> {
        self.edit.set_fixed(value)
    }
}

impl<const N: usize> ScalarMut<'_, [u8; N]> {
    /// Borrows the exact fixed-width byte array directly without copying.
    #[inline(always)]
    pub fn as_bytes(&self) -> Result<&[u8; N]> {
        let _ = <[u8; N] as Fixed>::SIZE;
        self.edit
            .as_bytes(<[u8; N] as Fixed>::SIZE)?
            .try_into()
            .map_err(|_| ErrorKind::InvalidBoundary.into())
    }

    /// Borrows the exact fixed-width byte array mutably in place without copying.
    ///
    /// Ideal for bitmaps, bloom filters, and fixed buffers: flipping a single
    /// bit writes 1 byte without copying or re-encoding the entire array.
    #[inline(always)]
    pub fn as_bytes_mut(&mut self) -> Result<&mut [u8; N]> {
        let _ = <[u8; N] as Fixed>::SIZE;
        self.edit
            .as_bytes_mut(<[u8; N] as Fixed>::SIZE)?
            .try_into()
            .map_err(|_| ErrorKind::InvalidBoundary.into())
    }
}

impl ScalarMut<'_, crate::Address> {
    /// Borrows the 32-byte address directly without copying.
    #[inline(always)]
    pub fn as_bytes(&self) -> Result<&[u8; 32]> {
        self.edit
            .as_bytes(32)?
            .try_into()
            .map_err(|_| ErrorKind::InvalidBoundary.into())
    }

    /// Borrows the 32-byte address buffer mutably in place without copying.
    #[inline(always)]
    pub fn as_bytes_mut(&mut self) -> Result<&mut [u8; 32]> {
        self.edit
            .as_bytes_mut(32)?
            .try_into()
            .map_err(|_| ErrorKind::InvalidBoundary.into())
    }
}

/// An exact UTF-8 region editor with allocation-free replacement and append.
pub struct StrMut<'a> {
    edit: crate::edit_handle::StringEdit<'a>,
}

impl<'a> StrMut<'a> {
    #[inline(always)]
    pub(crate) fn new(edit: Edit<'a>) -> Self {
        Self {
            edit: edit.into_string(),
        }
    }

    /// Temporarily reborrows this selection for another operation.
    #[inline(always)]
    pub fn reborrow(&mut self) -> StrMut<'_> {
        StrMut {
            edit: self.edit.reborrow(),
        }
    }

    /// Borrows UTF-8, panicking on detected corruption or invalid state.
    #[inline(always)]
    pub fn get(&self) -> &str {
        self.try_get().expect("invalid Blubber string")
    }

    /// Borrows checked UTF-8 until this editor's next exclusive borrow.
    #[inline(always)]
    pub fn try_get(&self) -> Result<&str> {
        self.edit.read_str()
    }

    /// Replaces the complete string in one checked operation.
    #[inline(always)]
    pub fn set(&mut self, value: &str) -> Result<()> {
        if self.edit.try_string(value.as_bytes())? {
            return Ok(());
        }
        self.edit.replace_bytes(value.as_bytes())
    }

    /// Appends UTF-8, retaining the existing prefix by its coordinates.
    ///
    /// No reference into storage survives growth or suffix movement.
    pub fn push_str(&mut self, suffix: &str) -> Result<()> {
        self.edit.replace_with(
            |view| {
                let old_len = view.read::<Str>()?.len();
                let len = crate::schema::checked_add(
                    blubber_core::checked_u32(old_len)?,
                    Str::measure(&suffix)?,
                )?;
                Ok((len, old_len))
            },
            |old_len, destination| destination[old_len..].copy_from_slice(suffix.as_bytes()),
        )
    }

    /// Keeps the prefix through a UTF-8 boundary; larger lengths are a no-op.
    ///
    /// Splitting a code point returns `Utf8Boundary` with no wire offset.
    pub fn truncate(&mut self, byte_len: usize) -> Result<()> {
        if byte_len == 0 {
            self.edit.validate_str_source()?;
            return self.clear();
        }
        self.edit.replace_with(
            |view| {
                let value = view.read::<Str>()?;
                let len = byte_len.min(value.len());
                if !value.is_char_boundary(len) {
                    return Err(ErrorKind::Utf8Boundary.into());
                }
                Ok((len as u32, ()))
            },
            |(), _| {},
        )
    }

    /// Replaces the complete string with an empty encoding.
    pub fn clear(&mut self) -> Result<()> {
        self.set("")
    }

    /// Borrows the string mutably in place after validating UTF-8.
    ///
    /// Allows in-place same-length UTF-8 edits (for example `make_ascii_lowercase()`)
    /// without reallocating or running a structural replacement. On a lazy mutable
    /// session, invalid stored UTF-8 returns `ErrorKind::InvalidUtf8` and sets sticky poison.
    pub fn as_str_mut(&mut self) -> Result<&mut str> {
        self.edit.as_str_mut()
    }
}

/// An exclusive option editor with borrowing [`Self::get_mut`] and consuming
/// [`Self::into_get_mut`] / [`Self::some_mut`] child selectors.
pub struct OptionMut<'a, T: Schema> {
    edit: Edit<'a>,
    marker: PhantomData<T>,
}

impl<'a, T: Schema> OptionMut<'a, T> {
    #[inline(always)]
    pub(crate) fn new(edit: Edit<'a>) -> Self {
        Self {
            edit,
            marker: PhantomData,
        }
    }

    /// Temporarily reborrows this selection for another operation.
    #[inline(always)]
    pub fn reborrow(&mut self) -> OptionMut<'_, T> {
        OptionMut::new(self.edit.reborrow())
    }

    /// Reads the option, panicking on detected corruption or invalid state.
    pub fn get(&self) -> Option<T::Read<'_>> {
        self.try_get().expect("invalid Blubber option")
    }

    /// Reads the current tag and, when present, the checked payload.
    pub fn try_get(&self) -> Result<Option<T::Read<'_>>> {
        self.edit.view()?.read::<Option<T>>()
    }

    /// Replaces the complete tag and borrowed payload in one operation.
    pub fn set(&mut self, value: Option<T::Init<'_>>) -> Result<()> {
        self.edit.set_tagged::<Option<T>>(&value)
    }

    /// Borrows this option to select a present child, or returns `Ok(None)`.
    #[inline(always)]
    pub fn get_mut(&mut self) -> Result<Option<T::Mut<'_>>> {
        self.reborrow().into_get_mut()
    }

    /// Consumes this option to select a present child, or returns `Ok(None)`.
    pub fn into_get_mut(mut self) -> Result<Option<T::Mut<'a>>> {
        let Some(span) = self.edit.select_source(|edit| {
            let view = edit.view()?;
            if !view.option_present()? {
                return Ok(None);
            }
            let base = view.base();
            let start = crate::schema::checked_add(base, 1)?;
            let end = crate::schema::checked_add(base, view.bytes().len() as u32)?;
            Ok(Some(blubber_core::Span { start, end }))
        })?
        else {
            return Ok(None);
        };
        let edit = match T::FIXED_SIZE {
            Some(width) => self.edit.fixed_child_or(span, width, |edit| edit.some()),
            _ => self.edit.some(),
        };
        edit.check_path()?;
        Ok(Some(T::project(crate::projection::Projection::new(edit))))
    }

    /// Consumes this option to select the present child; absence returns `MissingValue`.
    #[inline(always)]
    pub fn some_mut(self) -> Result<T::Mut<'a>> {
        self.into_get_mut()?.ok_or(ErrorKind::MissingValue.into())
    }
}

/// An exclusive list editor with borrowing [`Self::get_mut`] and consuming
/// [`Self::into_get_mut`] / [`Self::at_mut`] / [`Self::cursor_mut`] projections.
///
/// Reborrow to retain this handle across child edits. Every operation resolves
/// its integer path against current storage, including after relocation.
///
/// Lazy indexed edits check the header, selected interval and movement bounds
/// before writing, then check retained ends while patching. Wire faults detected
/// by removed-value validation, admission or patching poison the store, including
/// before writes. A later patch failure can leave changed bytes with the old used
/// length; return that error so the transaction rolls back. Checked ingress
/// retains its full scan.
/// Input, index, capacity and funding errors precede the first write.
pub struct ListMut<'a, T: Schema> {
    edit: Edit<'a>,
    marker: PhantomData<T>,
}

impl<'a, T: Schema> ListMut<'a, T> {
    #[inline(always)]
    pub(crate) fn new(edit: Edit<'a>) -> Self {
        Self {
            edit,
            marker: PhantomData,
        }
    }

    /// Borrows a read-only [`ListRef`] over this selected list, checking poison,
    /// path validity, and the list header.
    #[inline(always)]
    pub fn try_read(&self) -> Result<ListRef<'_, T>> {
        self.edit.read_view()?.read::<List<T>>()
    }

    #[inline(always)]
    pub(crate) fn read(&self) -> Result<ListRef<'_, T>> {
        self.try_read()
    }

    /// Temporarily reborrows this list for another operation.
    #[inline(always)]
    pub fn reborrow(&mut self) -> ListMut<'_, T> {
        ListMut::new(self.edit.reborrow())
    }

    /// Returns the checked element count.
    #[inline(always)]
    pub fn try_len(&self) -> Result<usize> {
        self.edit.read_view()?.list_count_for::<T>()
    }

    /// Returns the count, panicking on detected corruption.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.try_len().expect("invalid Blubber list")
    }

    /// Checks whether this list is empty.
    #[inline(always)]
    pub fn try_is_empty(&self) -> Result<bool> {
        Ok(self.try_len()? == 0)
    }

    /// Returns whether the list is empty, panicking on detected corruption.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.try_is_empty().expect("invalid Blubber list")
    }

    /// Reads a child with a borrow of this handle; out-of-range indices are absent.
    pub fn try_get(&self, index: usize) -> Result<Option<T::Read<'_>>> {
        self.read()?.try_get(index)
    }

    /// Reads a child, panicking on detected corruption.
    pub fn get(&self, index: usize) -> Option<T::Read<'_>> {
        self.try_get(index).expect("invalid Blubber list element")
    }

    /// Borrows an iterator over the current list; detected corruption panics.
    #[inline(always)]
    pub fn iter(&self) -> ListIter<'_, T> {
        self.read().expect("invalid Blubber list").iter()
    }

    /// Borrows an iterator which returns its first child fault once.
    /// Parent-path and header faults are returned before iteration starts.
    #[inline(always)]
    pub fn try_iter(&self) -> Result<TryListIter<'_, T>> {
        self.read().map(ListRef::try_iter)
    }

    /// Checks every element and boundary in this selected list.
    pub fn validate(&self) -> Result<()> {
        self.edit.view()?.validate()
    }

    /// Appends a borrowed input without allocating an intermediate encoding.
    pub fn push(&mut self, value: T::Init<'_>) -> Result<()> {
        if T::FIXED_SIZE.is_some() && self.edit.try_fixed_tail_list_push::<T>(&value)? {
            return Ok(());
        }
        if self.edit.try_tail::<T>(None, &value)? {
            return Ok(());
        }
        self.edit
            .list_edit::<T, _>(ListRequest::Push, Some(&value), |_| Ok(()))
    }

    /// Inserts before `index`, accepting the position just past the last item.
    ///
    /// An index beyond the count returns `IndexOutOfBounds`. Input and capacity
    /// errors preserve storage. Lazy source faults follow [`ListMut`]'s contract.
    pub fn insert(&mut self, index: usize, value: T::Init<'_>) -> Result<()> {
        self.edit
            .list_edit::<T, _>(ListRequest::Insert(index), Some(&value), |_| Ok(()))
    }

    /// Appends all inputs in one checked plan, without an intermediate allocation.
    ///
    /// Input and capacity errors preserve storage. Lazy source faults follow
    /// [`ListMut`]'s contract.
    pub fn extend_from_slice(&mut self, values: &[T::Init<'_>]) -> Result<()> {
        self.bulk_insert(None, values)
    }

    /// Replaces every element with `value`, preserving the count.
    ///
    /// Use this instead of setting each element through a callback when all
    /// replacements are the same. An empty list stays empty. `InvalidBoundary`
    /// means collection boundaries or encoded lengths do not fit the list.
    /// Return the error so the transaction rolls back. See the
    /// [failure contract](#failure-contract) for storage and codec failures.
    ///
    /// ```
    /// # #[cfg(feature = "derive")] {
    /// use blubber::{List, Map, SliceStore, Str};
    /// #[blubber::schema(account)]
    /// struct State { values: List<Str>, by_id: Map<u8, Str> }
    /// let mut room = [0; 128];
    /// let mut store = SliceStore::new(&mut room);
    /// let mut root = State::initialize(&mut store, StateInit {
    ///     values: &["old", "old"], by_id: &[(1, "a"), (3, "b")],
    /// })?;
    /// root.values_mut().fill("same")?;
    /// root.values_mut().rewrite_from(&["", "longer"])?;
    /// root.by_id_mut().fill_values("same")?;
    /// root.by_id_mut().rewrite_values_from(&[(1, "first"), (3, "last")])?;
    /// assert_eq!(root.values().get(1), Some("longer"));
    /// root.commit()?;
    /// # }
    /// # Ok::<(), blubber::Error>(())
    /// ```
    ///
    /// # Failure contract
    ///
    /// All fill/rewrite methods preserve bytes and used length on preflight
    /// errors. Reserve can grow physical storage before a later failure; the
    /// backend's allocation/reborrow failures can close or poison the store.
    /// An encoding error, wrong byte count or unwind leaves sticky poison and
    /// prevents commit. Rewrite replay errors and inconsistent final totals do too.
    /// Return the error so the transaction rolls back.
    ///
    /// Detected source faults on a lazy mutable path set sticky poison even
    /// when admission returns before a write. Checked admission preserves its
    /// pre-write frame. Caller-input, capacity and funding errors return before
    /// the first write without poisoning the store.
    ///
    /// Fills measure once when nonempty and encode once per element. Rewrites
    /// measure each input at most twice and encode it once, with constant
    /// auxiliary memory. Recursive codecs may measure children separately.
    /// Codecs must replay deterministically; inputs cannot borrow the destination.
    #[inline(always)]
    pub fn fill(&mut self, value: T::Init<'_>) -> Result<()> {
        if matches!(T::FIXED_SIZE,Some(width) if width > 0) {
            return self.edit.fill_fixed_list::<T>(&value);
        }
        self.edit.rewrite_with::<List<T>, _>(
            #[inline(always)]
            |view, admitted| {
                crate::rewrite::prepare_fill_policy::<T, false>(view, admitted, false, 0, &value)
            },
            #[inline(always)]
            |(count, len), stream| {
                crate::rewrite::encode_fill::<T, crate::List<T>>(&value, count, len, 0, stream)
            },
        )
    }

    /// Replaces all elements with an exact-count borrowed input slice.
    ///
    /// Supply exactly one input per existing element, in ordinal order; this
    /// replaces a loop that sets each element to a different value. A count
    /// mismatch returns `InvalidBoundary` before writes. That error also covers
    /// invalid collection boundaries or inconsistent encoded lengths. Inputs
    /// must live outside the destination. Return the error so the transaction
    /// rolls back. See the [failure contract](ListMut#failure-contract).
    #[inline(always)]
    pub fn rewrite_from(&mut self, values: &[T::Init<'_>]) -> Result<()> {
        self.edit.rewrite_with::<List<T>, _>(
            #[inline(always)]
            |view, admitted| crate::rewrite::prepare_list_policy::<T>(view, admitted, values),
            #[inline(always)]
            |(), stream| {
                for value in values {
                    crate::rewrite::encode_rewrite_slot::<T>(value, T::measure(value)?, stream)?;
                }
                Ok(())
            },
        )
    }

    /// Inserts a run before `index`, accepting the position after the last item.
    ///
    /// Measures the complete input run before any write. An empty run checks
    /// the header and insertion bounds without moving retained ends. Retained
    /// payload bytes move at most once. Lazy source faults follow [`ListMut`]'s
    /// contract; encoding errors or unwind leave the store poisoned.
    pub fn insert_from_slice(&mut self, index: usize, values: &[T::Init<'_>]) -> Result<()> {
        self.bulk_insert(Some(index), values)
    }

    fn bulk_insert(&mut self, index: Option<usize>, values: &[T::Init<'_>]) -> Result<()> {
        if T::FIXED_SIZE.is_some() {
            if self
                .edit
                .try_fixed_tail_list_bulk_insert::<T>(index, values)?
            {
                return Ok(());
            }
        } else if let Some(result) = self.edit.try_bulk_insert::<T>(index, values) {
            return result;
        }
        let staged = core::cell::Cell::new(None);
        self.edit.try_replace_with(
            |view| {
                let plan = crate::list_bulk::Insert::prepare::<T>(view, index, values)?;
                let len = plan.encoded_len();
                staged.set(Some(plan));
                Ok((len, ()))
            },
            |(), destination| {
                staged
                    .take()
                    .expect("one measured bulk layout")
                    .encode::<T>(values, destination)
            },
        )
    }

    /// Replaces an existing element, allowing its encoded length to change.
    ///
    /// This discards the old bytes without checking their leaf domains, so a
    /// valid replacement can repair an otherwise structurally valid element.
    pub fn set(&mut self, index: usize, value: T::Init<'_>) -> Result<()> {
        self.edit
            .list_edit::<T, _>(ListRequest::Replace(index), Some(&value), |_| Ok(()))
    }

    /// Removes an element, copying its native value or returning `()`.
    ///
    /// The complete removed value is checked before any write. No borrowed
    /// view survives compaction; an invalid index returns `IndexOutOfBounds`.
    pub fn remove(&mut self, index: usize) -> Result<T::Removed> {
        self.edit.list_edit::<T, _>(
            ListRequest::Remove(index),
            None,
            #[inline(always)]
            |view| T::read_removed(view.ok_or(ErrorKind::InvalidPlan)?),
        )
    }

    /// Removes the element at `index` in O(1) time by moving the last element
    /// into its slot, returning the checked removed element.
    ///
    /// Supported on fixed-width lists (`T::FIXED_SIZE.is_some()`); returns
    /// `Err(ErrorKind::InvalidSchema)` on variable-width lists and
    /// `Err(ErrorKind::IndexOutOfBounds)` when `index >= len`. Does not preserve
    /// element order; for ordered removal use [`Self::remove`].
    pub fn swap_remove(&mut self, index: usize) -> Result<T::Removed> {
        self.edit.swap_remove_fixed_list::<T>(index)
    }

    /// Opens a scoped random-access mutable guard over this fixed-width list.
    ///
    /// Admission (envelope, header, poison) runs once; subsequent `get`, `get_mut`,
    /// `get_two_mut`, `set`, `swap`, and `copy_within` calls operate directly on
    /// the admitted slice in O(1). Returns `Err(ErrorKind::InvalidSchema)` for
    /// variable-width element schemas.
    #[inline(always)]
    pub fn fixed_mut(&mut self) -> Result<FixedListMut<'_, T>> {
        let width = T::FIXED_SIZE
            .filter(|&w| w > 0)
            .ok_or(ErrorKind::InvalidSchema)?;
        Ok(FixedListMut::new(self.edit.borrow_fixed_list(width)?))
    }

    /// Copies an exact validated subtree, then removes it without allocating.
    ///
    /// Destination capacity and removed-value validation fail before either
    /// buffer changes. A successful export can precede a later lazy source
    /// fault; see [`ListMut`]. Only the encoded prefix of `destination` changes;
    /// its remaining bytes are retained.
    pub fn remove_into(&mut self, index: usize, destination: &mut [u8]) -> Result<u32> {
        self.edit.list_remove_into(index, destination)
    }

    /// Removes and checks the last value, or returns `None` without a change.
    ///
    /// Native fixed codecs return their copied value. Schema views and
    /// variable elements return `Some(())`, including zero-byte elements.
    pub fn pop(&mut self) -> Result<Option<T::Removed>> {
        self.edit.list_edit::<T, _>(
            ListRequest::Pop,
            None,
            #[inline(always)]
            |view| view.map(T::read_removed).transpose(),
        )
    }

    /// Keeps at most `len` elements in one edit; larger lengths are a no-op.
    ///
    /// Discarded elements' leaf domains are left unvisited. Lazy indexed edits
    /// check header, selected endpoint and ancestor geometry; only retained ends
    /// used by movement are checked. Source faults follow [`ListMut`]'s contract.
    #[cfg_attr(target_feature = "static-syscalls", inline(always))]
    pub fn truncate(&mut self, len: usize) -> Result<()> {
        if len == 0 && T::FIXED_SIZE.is_none() {
            if let Some(result) = self.edit.try_clear_list() {
                return result;
            }
        }
        self.edit
            .list_edit::<T, _>(ListRequest::Truncate(len), None, |_| Ok(()))
    }

    /// Discards every element in one edit, leaving a zero count word.
    ///
    /// Lazy indexed edits check header and ancestor geometry, then discard old
    /// ends. A detected header error poisons that session. Checked edits retain
    /// complete source-partition checks. Discarded leaf domains are unvisited.
    #[cfg_attr(target_feature = "static-syscalls", inline(always))]
    pub fn clear(&mut self) -> Result<()> {
        if T::FIXED_SIZE.is_none() {
            if let Some(result) = self.edit.try_clear_list() {
                return result;
            }
        }
        self.edit
            .list_edit::<T, _>(ListRequest::Clear, None, |_| Ok(()))
    }

    /// Removes all elements in `range` in one splice and returns how many were removed.
    ///
    /// Out-of-bounds or inverted ranges return [`ErrorKind::IndexOutOfBounds`]
    /// without modifying storage or poisoning the session. Empty in-bounds
    /// ranges return `Ok(0)`.
    ///
    /// Discarded elements' leaf domains are left unvisited. Lazy indexed edits
    /// check header, range endpoints, and ancestor geometry; only retained ends
    /// shifted by compaction are checked. Checked edits retain full source
    /// partition checks. Physical storage capacity and spare bytes are retained.
    #[inline(always)]
    pub fn remove_range(&mut self, range: impl core::ops::RangeBounds<usize>) -> Result<usize> {
        self.remove_range_bounds(range.start_bound().cloned(), range.end_bound().cloned())
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn remove_range_bounds(
        &mut self,
        start: core::ops::Bound<usize>,
        end: core::ops::Bound<usize>,
    ) -> Result<usize> {
        let count = self
            .edit
            .select_source(|edit| Ok(edit.read_view()?.list_header()?.count))?;
        let count_usize = count as usize;
        let first = match start {
            core::ops::Bound::Unbounded => 0,
            core::ops::Bound::Included(index) => index,
            core::ops::Bound::Excluded(index) => {
                index.checked_add(1).ok_or(ErrorKind::IndexOutOfBounds)?
            }
        };
        let last = match end {
            core::ops::Bound::Unbounded => count_usize,
            core::ops::Bound::Excluded(index) => index,
            core::ops::Bound::Included(index) => {
                index.checked_add(1).ok_or(ErrorKind::IndexOutOfBounds)?
            }
        };
        if first > last || last > count_usize {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let removed = last - first;
        if removed == 0 && self.edit.is_lazy() {
            return Ok(0);
        }
        self.edit.list_edit::<T, _>(
            ListRequest::RemoveRange(first as u32, last as u32),
            None,
            |_| Ok(()),
        )?;
        Ok(removed)
    }

    /// Retains only the elements for which `keep` returns `true` and returns
    /// how many elements were removed.
    ///
    /// Performs strictly non-growing (`delta <= 0`) in-place compaction with
    /// zero heap allocation, preserving element order and physical storage
    /// capacity. When every element is retained, zero bytes are written and
    /// `Ok(0)` is returned.
    ///
    /// Checked sessions validate the entire collection before invoking `keep`.
    /// Lazy sessions validate headers and each visited element as it is read;
    /// a detected wire fault poisons the session. Sticky poison is armed
    /// immediately before the first byte write and cleared on publication, so
    /// unwinding after a write blocks commit.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn retain(&mut self, mut keep: impl FnMut(T::Read<'_>) -> bool) -> Result<usize> {
        self.edit.retain_list::<T>(|value| Ok(keep(value)))
    }

    /// Fallible version of [`Self::retain`], returning how many elements were
    /// removed or stopping at the first error from `keep` or element decoding.
    ///
    /// If `keep` returns `Err` before any element has been shifted in storage
    /// (including before the first drop, or after dropping elements before any
    /// later kept element is moved), storage remains untouched and poison stays
    /// clear. If `keep` returns `Err` after compaction has written bytes,
    /// sticky poison remains armed so a half-compacted account cannot commit.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn try_retain(&mut self, keep: impl FnMut(T::Read<'_>) -> Result<bool>) -> Result<usize> {
        self.edit.retain_list::<T>(keep)
    }

    /// Borrows this list to select a child, returning absence out of range.
    ///
    /// For loops over many elements, use [`Self::fixed_mut`], [`Self::cursor_mut`],
    /// [`Self::try_for_each_mut`] or [`Self::fill`] to avoid repeating selection.
    /// At n=1000, a fixed-list `get_mut(i)` + `set` loop costs about 927 CU/item
    /// in the mixed-program benchmark; scoped setters cost about 6.9 CU/item.
    /// Selection cost per call stays constant as the fixed list grows.
    #[inline(always)]
    pub fn get_mut(&mut self, index: usize) -> Result<Option<T::Mut<'_>>> {
        self.reborrow().into_get_mut(index)
    }

    /// Consumes this handle to select a child, returning absence out of range.
    pub fn into_get_mut(mut self, index: usize) -> Result<Option<T::Mut<'a>>> {
        let Some((selected, span)) = self.edit.select_source(|edit| {
            let view = edit.read_view()?;
            let header = view.list_header()?;
            if index >= header.count as usize {
                return Ok(None);
            }
            let span = header.checked_span(view, index as u32)?;
            let base = view.base();
            let span = blubber_core::Span {
                start: crate::schema::checked_add(base, span.start)?,
                end: crate::schema::checked_add(base, span.end)?,
            };
            Ok(Some((index as u32, span)))
        })?
        else {
            return Ok(None);
        };
        if let Some(width) = T::FIXED_SIZE {
            return Ok(Some(T::project(crate::projection::Projection::new(
                self.edit.fixed_child(span, width)?,
            ))));
        }
        let mut edit = self.edit.index(selected);
        edit.check_path()?;
        edit.set_exact_span(span);
        Ok(Some(T::project(crate::projection::Projection::new(edit))))
    }

    /// Lends one child to a callback, returning absence when `index` is out of range.
    ///
    /// Equal-size updates reuse the selected span. Size changes use the ordinary
    /// growing edit path and refresh the span before another operation. Prefer
    /// [`Self::get_mut`] when the child needs to live beyond a single callback.
    /// The child and its borrowed reads cannot escape this callback.
    ///
    /// Stops on a selection or callback error. Completed edits remain, including
    /// edits made before the callback returns an error. An absent index does not
    /// call the callback.
    ///
    /// ```
    /// # #![forbid(unsafe_code)]
    /// # #[cfg(feature = "derive")] {
    /// use blubber::{List, SliceStore, Str};
    /// #[blubber::schema(account)]
    /// struct Words { values: List<Str> }
    /// let mut bytes = [0; 128];
    /// let mut store = SliceStore::new(&mut bytes);
    /// let mut root = Words::initialize(&mut store, WordsInit { values: &["old"] })?;
    /// let length = root.values_mut().with_mut(0, |word| {
    ///     word.set("new")?;
    ///     Ok(word.get().len())
    /// })?;
    /// assert_eq!(length, Some(3));
    /// assert_eq!(root.values_mut().with_mut(8, |_| Ok(()))?, None);
    /// let result = root.values_mut().with_mut(0, |word| {
    ///     word.set("done")?;
    ///     Err::<(), blubber::Error>(blubber::ErrorKind::InvalidBoundary.into())
    /// });
    /// assert!(result.is_err());
    /// assert_eq!(root.values().try_get(0)?, Some("done"));
    /// // Host inspection only. An instruction handler should return the error.
    /// root.commit()?;
    /// # }
    /// # Ok::<(), blubber::Error>(())
    /// ```
    #[inline(always)]
    pub fn with_mut<R>(
        &mut self,
        index: usize,
        callback: impl for<'s> FnOnce(&mut T::Mut<'s>) -> Result<R>,
    ) -> Result<Option<R>> {
        if T::FIXED_SIZE.is_some() {
            return self
                .reborrow()
                .get_mut(index)?
                .map(|mut child| callback(&mut child))
                .transpose();
        }
        let Some(mut point) = crate::edit::indexed_walk::IndexedWalk::<false>::point(
            self.edit.reborrow().into_account()?,
            index,
        )?
        else {
            return Ok(None);
        };
        let mut child = T::project(crate::projection::Projection::new(Edit::from_indexed(
            point.child_loan(),
        )));
        callback(&mut child).map(Some)
    }

    /// Consumes this list to select a child, returning `IndexOutOfBounds` when absent.
    #[inline(always)]
    pub fn at_mut(self, index: usize) -> Result<T::Mut<'a>> {
        self.into_get_mut(index)?
            .ok_or(ErrorKind::IndexOutOfBounds.into())
    }

    /// Consumes this list to lend children in ordinal order.
    ///
    /// Checks the current path and header before traversal. The cursor retains
    /// the outer count; child edits cannot change it. Reborrow first to keep
    /// this list available after traversal.
    #[inline(always)]
    pub fn cursor_mut(self) -> Result<ListCursorMut<'a, T>> {
        ListCursorMut::new(self.edit)
    }

    /// Visits each element through a fresh, scoped mutable projection.
    ///
    /// Stops at the first selection or callback error. Earlier successful edits
    /// remain, including edits made by a callback before it returns an error.
    /// A callback cannot retain its child or reads from it between calls.
    ///
    /// Growing each element in place through callbacks has no fast path on
    /// indexed lists: about 12,000 CU/item at n=1000. Use [`Self::fill`] or
    /// [`Self::rewrite_from`]. For old-value-dependent edits, stage independent
    /// replacements in caller storage, end all reads, then rewrite. Staging
    /// adds caller storage and CU; inputs cannot borrow this destination.
    #[inline(always)]
    pub fn try_for_each_mut(
        &mut self,
        mut f: impl for<'s> FnMut(&mut T::Mut<'s>) -> Result<()>,
    ) -> Result<()> {
        if let Some(width) = T::FIXED_SIZE {
            if matches!(T::LAYOUT, blubber_core::Layout::Leaf(_)) {
                return self.for_each_leaf(f);
            }
            let mut walk = self.edit.borrow_fixed_list(width)?;
            while !walk.bytes.is_empty() {
                if *walk.poisoned {
                    return Err(ErrorKind::Poisoned.into());
                }
                let mut child = T::project(crate::projection::Projection::new(walk.child::<T>()));
                f(&mut child)?;
            }
            return Ok(());
        }
        let Some(mut walk) = crate::edit::indexed_walk::IndexedWalk::<false>::new(
            self.edit.reborrow().into_account()?,
            None,
        )?
        else {
            return Ok(());
        };
        while let Some(loan) = walk.next()? {
            let mut child =
                T::project(crate::projection::Projection::new(Edit::from_indexed(loan)));
            f(&mut child)?;
        }
        Ok(())
    }

    // Leaf callbacks need a separate frame; generated structs retain the
    // caller's constant inherited field metadata through the inline path.
    #[inline(never)]
    fn for_each_leaf(
        &mut self,
        mut f: impl for<'s> FnMut(&mut T::Mut<'s>) -> Result<()>,
    ) -> Result<()> {
        // Also removes unused non-leaf monomorphizations before callback
        // inlining, so generated/indexed callbacks keep their single use.
        assert!(matches!(T::LAYOUT, blubber_core::Layout::Leaf(_)));
        let width = T::FIXED_SIZE.expect("fixed leaf callback") as usize;
        let walk = self.edit.borrow_fixed_list(width as u32)?;
        if *walk.poisoned {
            return Err(ErrorKind::Poisoned.into());
        }
        let mut base = walk.meta.end.wrapping_sub(walk.bytes.len());
        let meta = &walk.meta;
        let poisoned = core::cell::Cell::from_mut(walk.poisoned);
        for slot in walk.bytes.chunks_exact_mut(width) {
            if !T::__ENCODER_AUDITED && poisoned.get() {
                return Err(ErrorKind::Poisoned.into());
            }
            let mut child = T::project(crate::projection::Projection::new(Edit::from_region(
                meta.region(slot, poisoned, base),
            )));
            f(&mut child)?;
            base = base.wrapping_add(width);
        }
        Ok(())
    }
}

impl<'a> ListMut<'a, u8> {
    /// Borrows the raw byte payload directly without copying.
    #[inline(always)]
    pub fn try_as_slice(&self) -> Result<&[u8]> {
        self.try_read()?.try_as_slice()
    }

    /// Borrows the raw byte payload directly, panicking on detected corruption.
    #[inline(always)]
    pub fn as_slice(&self) -> &[u8] {
        self.try_as_slice().expect("invalid Blubber byte list")
    }

    /// Borrows the raw byte payload mutably in place without copying.
    #[inline(always)]
    pub fn as_mut_slice(&mut self) -> Result<&mut [u8]> {
        let walk = self.edit.borrow_fixed_list(1)?;
        if *walk.poisoned {
            return Err(ErrorKind::Poisoned.into());
        }
        Ok(walk.bytes)
    }
}

#[cfg(feature = "alloc")]
impl ListMut<'_, Str> {
    /// Replaces every string using its old value, preserving element count (requires `alloc`).
    ///
    /// Twin of [`MapMut::rewrite_values_with`]: stages transformed strings into
    /// a single `output_capacity`-byte buffer, validates UTF-8 once, and writes
    /// the entire list in one pass. Returns `ErrorKind::Capacity` if output exceeds
    /// `output_capacity` or `ErrorKind::InvalidUtf8` on invalid UTF-8; callback,
    /// capacity and output errors preserve storage and leave poison clear, while
    /// lazy source corruption poisons the store.
    pub fn rewrite_with(
        &mut self,
        output_capacity: usize,
        transform: impl FnMut(&str, &mut [u8]) -> Result<usize>,
    ) -> Result<()> {
        self.edit.rewrite_with::<List<Str>, _>(
            |view, admitted| {
                crate::rewrite::stage_list_strings(view, admitted, output_capacity, transform)
            },
            |staged, stream| staged.encode(stream, 0),
        )
    }
}

impl<'s, T: Schema> IntoIterator for &'s ListMut<'_, T> {
    type Item = T::Read<'s>;
    type IntoIter = ListIter<'s, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// An exclusive sorted-map selection; projections always select values, never keys.
pub struct MapMut<'a, K: MapKey, V: Schema> {
    edit: Edit<'a>,
    marker: PhantomData<(K, V)>,
}

impl<'s, K: MapKey, V: Schema> IntoIterator for &'s MapMut<'_, K, V> {
    type Item = (K, V::Read<'s>);
    type IntoIter = MapIter<'s, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, K: MapKey, V: Schema> MapMut<'a, K, V> {
    #[inline(always)]
    pub(crate) fn new(edit: Edit<'a>) -> Self {
        Self {
            edit,
            marker: PhantomData,
        }
    }

    /// Borrows a read-only [`MapRef`] over this selected map, checking poison,
    /// path validity, and the map header.
    #[inline(always)]
    pub fn try_read(&self) -> Result<MapRef<'_, K, V>> {
        self.edit.read_view()?.read::<Map<K, V>>()
    }

    fn read(&self) -> Result<MapRef<'_, K, V>> {
        self.try_read()
    }

    /// Temporarily reborrows this map for another operation.
    #[inline(always)]
    pub fn reborrow(&mut self) -> MapMut<'_, K, V> {
        MapMut::new(self.edit.reborrow())
    }

    /// Returns the checked entry count.
    pub fn try_len(&self) -> Result<usize> {
        self.read()?.try_len()
    }

    /// Returns the count, panicking on detected corruption.
    pub fn len(&self) -> usize {
        self.try_len().expect("invalid Blubber map")
    }

    /// Checks whether this map is empty.
    pub fn try_is_empty(&self) -> Result<bool> {
        self.read()?.try_is_empty()
    }

    /// Returns whether the map is empty, panicking on detected corruption.
    pub fn is_empty(&self) -> bool {
        self.try_is_empty().expect("invalid Blubber map")
    }

    /// Searches and reads a value, borrowing this handle for the result.
    pub fn try_get(&self, key: &K) -> Result<Option<V::Read<'_>>> {
        self.read()?.try_get(key)
    }

    /// Reads a value, panicking on detected corruption.
    pub fn get(&self, key: &K) -> Option<V::Read<'_>> {
        self.try_get(key).expect("invalid Blubber map value")
    }

    /// Searches for a key without decoding its value.
    pub fn try_contains_key(&self, key: &K) -> Result<bool> {
        self.read()?.try_contains_key(key)
    }

    /// Returns key presence, panicking on detected corruption.
    pub fn contains_key(&self, key: &K) -> bool {
        self.try_contains_key(key).expect("invalid Blubber map key")
    }

    /// Borrows an iterator over the current entries; detected corruption panics.
    ///
    /// For hot indexed-map reads, use [`Self::try_for_each_mut`] or
    /// [`Self::cursor_mut`]. See [`MapRef::try_iter`] for measured read-pass costs.
    pub fn iter(&self) -> MapIter<'_, K, V> {
        self.read().expect("invalid Blubber map").iter()
    }

    /// Borrows an iterator which returns its first child fault once.
    /// Parent-path and header faults are returned before iteration starts.
    ///
    /// For hot indexed-map reads, use [`Self::try_for_each_mut`] or
    /// [`Self::cursor_mut`]. At 1,000 entries, diagnostic read passes cost
    /// 210,109 CU for callbacks and 224,103 for cursors, versus this iterator's
    /// 477,370/477,373 CU on v0/v3; all three have overhead subtracted.
    pub fn try_iter(&self) -> Result<TryMapIter<'_, K, V>> {
        Ok(self.read()?.try_iter())
    }

    /// Borrows an iterator over decoded keys without decoding values.
    #[inline(always)]
    pub fn try_keys(&self) -> Result<TryMapKeys<'_, K>> {
        Ok(self.try_read()?.try_keys())
    }

    /// Borrows an iterator over decoded keys, panicking on detected corruption.
    #[inline(always)]
    pub fn keys(&self) -> MapKeys<'_, K> {
        self.try_read().expect("invalid Blubber map").keys()
    }

    /// Checks every key, boundary and value in this selected map.
    pub fn validate(&self) -> Result<()> {
        self.edit.view()?.validate()
    }

    /// Replaces every value with `value`, preserving the count and all map keys.
    ///
    /// Lazy fixed maps check geometry without scanning stored key domains or
    /// order. Checked ingress validates those keys before access; raw rewrites
    /// without admitted source evidence validate them during preflight.
    ///
    /// Use this instead of setting each value through a callback when all
    /// replacements are the same. An empty map stays empty. `InvalidBoundary`
    /// means collection boundaries or encoded lengths do not fit the map.
    /// Return the error so the transaction rolls back. See the
    /// [failure contract](ListMut#failure-contract) and [`ListMut::fill`]'s example.
    #[inline(always)]
    pub fn fill_values(&mut self, value: V::Init<'_>) -> Result<()> {
        if V::FIXED_SIZE.is_some() && self.edit.try_fixed_tail_map_fill::<K, V>(&value)? {
            return Ok(());
        }
        self.edit.rewrite_with::<Map<K, V>, _>(
            #[inline(always)]
            |view, admitted| {
                crate::rewrite::prepare_fill_policy::<V, false>(
                    view,
                    admitted,
                    true,
                    K::SIZE,
                    &value,
                )
            },
            #[inline(always)]
            |(count, len), stream| {
                crate::rewrite::encode_fill::<V, crate::Map<K, V>>(
                    &value,
                    count,
                    len,
                    K::SIZE,
                    stream,
                )
            },
        )
    }

    /// Replaces values in the map's current entry order.
    ///
    /// `values[i]` replaces the value of entry `i`; keys and count stay unchanged.
    /// Lazy fixed maps retain key bytes without scanning their domains or order.
    /// Checked ingress validates the keys before access.
    /// Supply exactly one input per entry. A count mismatch returns
    /// `InvalidBoundary` before measurement or writes. That error also covers
    /// invalid boundaries or inconsistent encoded lengths. Use
    /// [`Self::rewrite_values_from`] when supplied keys must also match.
    ///
    /// Preflight finishes before reserve. Each input is measured at most twice
    /// and encoded once; an indexed map stores one end per entry. Auxiliary
    /// memory is constant. Inputs must live outside the destination and replay
    /// deterministically. Second-pass failure or unwind leaves sticky poison.
    /// Return errors so the transaction rolls back. See the
    /// [failure contract](ListMut#failure-contract) for backend failures.
    ///
    /// ```
    /// # #[cfg(feature = "derive")] {
    /// use blubber::{Map, SliceStore, Str};
    /// #[blubber::schema(account)]
    /// struct State { by_id: Map<u8, Str> }
    /// let mut room = [0; 128];
    /// let mut store = SliceStore::new(&mut room);
    /// let mut root = State::initialize(&mut store, StateInit {
    ///     by_id: &[(1, "old"), (3, "old")],
    /// })?;
    /// root.by_id_mut().rewrite_values(&["first", "longer last"])?;
    /// assert_eq!(root.by_id().get(&3), Some("longer last"));
    /// root.commit()?;
    /// # }
    /// # Ok::<(), blubber::Error>(())
    /// ```
    #[inline(always)]
    pub fn rewrite_values(&mut self, values: &[V::Init<'_>]) -> Result<()> {
        self.edit.rewrite_with::<Map<K, V>, _>(
            #[inline(always)]
            |view, admitted| {
                crate::rewrite::prepare_map_values_policy::<K, V>(view, admitted, values)
            },
            #[inline(always)]
            |(), stream| {
                for value in values {
                    crate::rewrite::encode_rewrite_slot::<V>(value, V::measure(value)?, stream)?;
                }
                Ok(())
            },
        )
    }

    /// Replaces values from ordered `(key, input)` pairs matching this map.
    ///
    /// Supply exactly one pair per existing entry, with the same keys in their
    /// current entry order. A valid map has sorted keys. This replaces a loop
    /// that sets each value to a
    /// different replacement; keys and count stay unchanged. A count or key
    /// mismatch returns `InvalidBoundary` before writes. That error also covers
    /// invalid collection boundaries or inconsistent encoded lengths. Inputs
    /// must live outside the destination. Return the error so the transaction
    /// rolls back. See the [failure contract](ListMut#failure-contract).
    #[inline(always)]
    pub fn rewrite_values_from(&mut self, entries: &[(K, V::Init<'_>)]) -> Result<()> {
        self.edit.rewrite_with::<Map<K, V>, _>(
            #[inline(always)]
            |view, admitted| crate::rewrite::prepare_map_policy::<K, V>(view, admitted, entries),
            #[inline(always)]
            |(), stream| {
                for (_, value) in entries {
                    crate::rewrite::encode_rewrite_slot::<V>(value, V::measure(value)?, stream)?;
                }
                Ok(())
            },
        )
    }

    #[cold]
    #[inline(never)]
    fn check_restricted_query(&mut self, query: &[u8]) -> Result<()> {
        self.edit.check_open()?;
        if query.len() != K::SIZE as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        K::decode_key(query).map_err(|error| match error {
            crate::Error::Fault { kind, .. } => kind.into(),
            error => error,
        })?;
        Ok(())
    }

    /// Inserts a borrowed value, returning the checked previous value if present.
    ///
    /// On an initially valid map, keys remain canonical, unique and sorted.
    /// Local checks cover the search path and changed neighbors; full validation
    /// checks untouched keys and boundaries. Native fixed values are copied;
    /// variable values and schema views validate their old region and return
    /// `Some(())`. Caller input and capacity errors preserve storage. Detected
    /// source faults poison a lazy session, including read-only rejection.
    // Keep wide inputs and returned values out of the caller's SBF frame.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn insert(&mut self, key: K, value: V::Init<'_>) -> Result<Option<V::Removed>> {
        let encoded = crate::codecs::KeyBytes::encode(&key);
        let query = encoded.as_slice();
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            self.check_restricted_query(query)?;
        }
        if V::FIXED_SIZE.is_some() {
            if const {
                core::mem::size_of::<V::Removed>() <= 32
                    && crate::codecs::is_unrestricted_key::<K>()
                    && V::__ENCODER_AUDITED
            } {
                if let Some(removed) = self.edit.try_fixed_tail_map_upsert::<K, V>(query, &value)? {
                    return Ok(removed);
                }
            } else if self.edit.try_fixed_map::<K, V>(query, &value)? {
                return Ok(None);
            }
        }
        self.insert_planned(query, &value)
    }

    // The v0 fast path leaves the planner's temporaries in a separate frame.
    // V3 reserves a full frame per call, so keep this step in the caller.
    #[cfg_attr(
        all(target_os = "solana", not(target_feature = "static-syscalls")),
        inline(never)
    )]
    #[cfg_attr(target_feature = "static-syscalls", inline(always))]
    fn insert_planned(&mut self, key: &[u8], value: &V::Init<'_>) -> Result<Option<V::Removed>> {
        self.edit
            .map_edit::<V, _>(blubber_core::raw::MapEdit::Insert, key, Some(value), {
                #[inline(always)]
                |view| view.map(V::read_removed).transpose()
            })
    }

    /// Removes a matching key and checks its old value before compaction.
    ///
    /// Missing keys return `None` without changing any bytes. This operation
    /// leaves physical storage capacity unchanged.
    #[inline(always)]
    pub fn remove(&mut self, key: &K) -> Result<Option<V::Removed>> {
        if V::FIXED_SIZE.is_some()
            && core::mem::size_of::<V::Removed>() <= 32
            && core::mem::size_of::<K::KeyBytes>() <= 32
        {
            return self.remove_key(key);
        }
        self.remove_outlined(key)
    }

    // Keep variable plans and wide returned values out of the caller's frame.
    #[cfg_attr(target_os = "solana", inline(never))]
    fn remove_outlined(&mut self, key: &K) -> Result<Option<V::Removed>> {
        self.remove_key(key)
    }

    #[inline(always)]
    fn remove_key(&mut self, key: &K) -> Result<Option<V::Removed>> {
        let encoded = crate::codecs::KeyBytes::encode(key);
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            self.check_restricted_query(encoded.as_slice())?;
        }
        self.edit.map_edit::<V, _>(
            blubber_core::raw::MapEdit::Remove,
            encoded.as_slice(),
            None,
            {
                #[inline(always)]
                |view| view.map(V::read_removed).transpose()
            },
        )
    }

    /// Extracts a validated encoded value before removing its key and entry.
    ///
    /// Absence leaves both buffers unchanged. Validation and output capacity
    /// errors preserve both buffers. A later lazy patch fault keeps poison armed;
    /// the destination can already contain the validated value. Success changes
    /// only the destination prefix holding the encoded value.
    pub fn remove_into(&mut self, key: &K, destination: &mut [u8]) -> Result<Option<u32>> {
        let encoded = crate::codecs::KeyBytes::encode(key);
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            self.check_restricted_query(encoded.as_slice())?;
        }
        self.edit.map_remove_into(encoded.as_slice(), destination)
    }

    /// Discards all entries after checking structural extents.
    ///
    /// Discarded value domains are unvisited. The vacated used tail is zeroed;
    /// physical storage capacity and existing spare bytes are retained.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn clear(&mut self) -> Result<()> {
        if V::FIXED_SIZE.is_some() && self.edit.try_fixed_tail_map_clear::<K, V>()? {
            return Ok(());
        }
        self.edit
            .map_edit::<V, _>(blubber_core::raw::MapEdit::Clear, &[], None, |_| Ok(()))
    }

    /// Removes all entries whose keys fall within `range` in one splice and
    /// returns how many were removed.
    ///
    /// Rejects inverted bounds (`start > end`) and excluded equal bounds
    /// `(Excluded(k), Excluded(k))` with [`ErrorKind::InvalidBoundary`] without
    /// modifying storage or poisoning the session. Empty in-bounds ranges
    /// return `Ok(0)`.
    ///
    /// Discarded value domains are unvisited. Lazy edits check probed and
    /// boundary key domains, local boundary order, and retained shifted ends;
    /// checked edits validate every key and directory end before mutating.
    /// Physical storage capacity and existing spare bytes are retained.
    #[inline(always)]
    pub fn remove_range(&mut self, range: impl core::ops::RangeBounds<K>) -> Result<usize> {
        self.remove_range_bounds(range.start_bound(), range.end_bound())
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn remove_range_bounds(
        &mut self,
        start: core::ops::Bound<&K>,
        end: core::ops::Bound<&K>,
    ) -> Result<usize> {
        self.edit.check_open()?;
        let unrestricted = const { crate::codecs::is_unrestricted_key::<K>() };
        let start_bound = match start {
            core::ops::Bound::Unbounded => None,
            core::ops::Bound::Included(key) => {
                Some((Self::check_range_query(key, unrestricted)?, false))
            }
            core::ops::Bound::Excluded(key) => {
                Some((Self::check_range_query(key, unrestricted)?, true))
            }
        };
        let end_bound = match end {
            core::ops::Bound::Unbounded => None,
            core::ops::Bound::Included(key) => {
                Some((Self::check_range_query(key, unrestricted)?, true))
            }
            core::ops::Bound::Excluded(key) => {
                Some((Self::check_range_query(key, unrestricted)?, false))
            }
        };
        if let (Some((start_key, start_excl)), Some((end_key, end_incl))) =
            (&start_bound, &end_bound)
        {
            match crate::readers::compare_keys_fast(start_key.as_ref(), end_key.as_ref()) {
                core::cmp::Ordering::Greater => return Err(ErrorKind::InvalidBoundary.into()),
                core::cmp::Ordering::Equal if *start_excl && !*end_incl => {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
                _ => {}
            }
        }
        let (first, last) = self.edit.select_source(|edit| {
            let view = edit.read_view()?;
            let header = view.map_header()?;
            if header.count == 0 {
                return Ok((0u32, 0u32));
            }
            if header.count >= 2 {
                Self::check_map_key_pair_order(view, header, 0, header.count - 1)?;
            }
            let first = match &start_bound {
                None => 0,
                Some((key, upper)) => {
                    Self::partition_point(view, header, key.as_ref(), unrestricted, *upper)?
                }
            };
            let last = match &end_bound {
                None => header.count,
                Some((key, upper)) => {
                    Self::partition_point(view, header, key.as_ref(), unrestricted, *upper)?
                }
            };
            if first > last {
                return Err(crate::Error::new(ErrorKind::UnsortedKeys, view.base()));
            }
            Self::check_boundary_keys(view, header, first, last, unrestricted)?;
            Ok((first, last))
        })?;
        let removed = (last - first) as usize;
        if removed == 0 && self.edit.is_lazy() {
            return Ok(0);
        }
        if V::FIXED_SIZE.is_some()
            && self
                .edit
                .try_fixed_tail_map_remove_range::<K, V>(first, last)?
        {
            return Ok(removed);
        }
        self.edit.map_edit::<V, _>(
            blubber_core::raw::MapEdit::RemoveRange(first, last),
            &[],
            None,
            |_| Ok(()),
        )?;
        Ok(removed)
    }

    /// Retains only the entries for which `keep` returns `true` and returns
    /// how many entries were removed.
    ///
    /// Performs strictly non-growing (`delta <= 0`) in-place compaction with
    /// zero heap allocation, preserving strict sorted key order and physical
    /// storage capacity. When every entry is retained, zero bytes are written
    /// and `Ok(0)` is returned.
    ///
    /// Checked sessions validate the entire map before invoking `keep`. Lazy
    /// sessions validate headers, visited key domains and order, and each
    /// visited value as it is read; a detected wire fault poisons the session.
    /// Sticky poison is armed immediately before the first byte write and
    /// cleared on publication, so unwinding after a write blocks commit.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn retain(&mut self, mut keep: impl FnMut(K, V::Read<'_>) -> bool) -> Result<usize> {
        self.edit
            .retain_map::<K, V>(|key, value| Ok(keep(key, value)))
    }

    /// Fallible version of [`Self::retain`], returning how many entries were
    /// removed or stopping at the first error from `keep` or entry decoding.
    ///
    /// If `keep` returns `Err` before any entry has been shifted in storage
    /// (including before the first drop, or after dropping entries before any
    /// later kept entry is moved), storage remains untouched and poison stays
    /// clear. If `keep` returns `Err` after compaction has written bytes,
    /// sticky poison remains armed so a half-compacted account cannot commit.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn try_retain(
        &mut self,
        keep: impl FnMut(K, V::Read<'_>) -> Result<bool>,
    ) -> Result<usize> {
        self.edit.retain_map::<K, V>(keep)
    }

    fn check_range_query(key: &K, unrestricted: bool) -> Result<K::KeyBytes> {
        let encoded = key.encode_key();
        let query = encoded.as_ref();
        if query.len() != K::SIZE as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        if !unrestricted {
            K::decode_key(query).map_err(|error| match error {
                crate::Error::Fault { kind, .. } => kind.into(),
                error => error,
            })?;
        }
        Ok(encoded)
    }

    fn partition_point(
        view: crate::View<'_>,
        header: crate::view::MapHeader,
        query: &[u8],
        unrestricted: bool,
        upper: bool,
    ) -> Result<u32> {
        let mut lo = 0u32;
        let mut hi = header.count;
        let mut lo_key: Option<&[u8]> = None;
        let mut hi_key: Option<&[u8]> = None;
        #[cfg(any(test, blubber_progress_guards))]
        let mut budget = crate::schema::work::LoopBudget::new(32);
        while lo < hi {
            #[cfg(any(test, blubber_progress_guards))]
            budget.step();
            let mid = lo + (hi - lo) / 2;
            let (candidate, base) = header.key(view, mid)?;
            if !unrestricted {
                K::decode_key(candidate).map_err(|error| error.rebase(base))?;
            }
            if let Some(prev) = lo_key {
                match crate::readers::compare_keys_fast(prev, candidate) {
                    core::cmp::Ordering::Less => {}
                    core::cmp::Ordering::Equal => {
                        return Err(crate::Error::new(ErrorKind::DuplicateKey, base));
                    }
                    core::cmp::Ordering::Greater => {
                        return Err(crate::Error::new(ErrorKind::UnsortedKeys, base));
                    }
                }
            }
            if let Some(next) = hi_key {
                match crate::readers::compare_keys_fast(candidate, next) {
                    core::cmp::Ordering::Less => {}
                    core::cmp::Ordering::Equal => {
                        return Err(crate::Error::new(ErrorKind::DuplicateKey, base));
                    }
                    core::cmp::Ordering::Greater => {
                        return Err(crate::Error::new(ErrorKind::UnsortedKeys, base));
                    }
                }
            }
            match crate::readers::compare_keys_fast(candidate, query) {
                core::cmp::Ordering::Less => {
                    lo_key = Some(candidate);
                    lo = mid + 1;
                }
                core::cmp::Ordering::Equal if upper => {
                    lo_key = Some(candidate);
                    lo = mid + 1;
                }
                core::cmp::Ordering::Equal | core::cmp::Ordering::Greater => {
                    hi_key = Some(candidate);
                    hi = mid;
                }
            }
        }
        Ok(lo)
    }

    fn check_boundary_keys(
        view: crate::View<'_>,
        header: crate::view::MapHeader,
        first: u32,
        last: u32,
        unrestricted: bool,
    ) -> Result<()> {
        let decode = |index: u32| -> Result<(&[u8], u32)> {
            let (key_bytes, base) = header.key(view, index)?;
            if !unrestricted {
                K::decode_key(key_bytes).map_err(|error| error.rebase(base))?;
            }
            Ok((key_bytes, base))
        };
        let check_order = |left: &[u8], right: &[u8], right_base: u32| -> Result<()> {
            match crate::readers::compare_keys_fast(left, right) {
                core::cmp::Ordering::Less => Ok(()),
                core::cmp::Ordering::Equal => {
                    Err(crate::Error::new(ErrorKind::DuplicateKey, right_base))
                }
                core::cmp::Ordering::Greater => {
                    Err(crate::Error::new(ErrorKind::UnsortedKeys, right_base))
                }
            }
        };
        let prev = if first > 0 {
            Some(decode(first - 1)?)
        } else {
            None
        };
        let next = if last < header.count {
            Some(decode(last)?)
        } else {
            None
        };
        if let (Some((left, _)), Some((right, right_base))) = (prev, next) {
            check_order(left, right, right_base)?;
        }
        if first < last {
            let (first_key, first_base) = decode(first)?;
            if let Some((left, _)) = prev {
                check_order(left, first_key, first_base)?;
            }
            let (last_key, _) = if last - 1 > first {
                let (last_key, last_base) = decode(last - 1)?;
                check_order(first_key, last_key, last_base)?;
                (last_key, last_base)
            } else {
                (first_key, first_base)
            };
            if let Some((right, right_base)) = next {
                check_order(last_key, right, right_base)?;
            }
        }
        Ok(())
    }

    fn select_boundary_entry(&mut self, last: bool) -> Result<Option<(K, u32)>> {
        self.edit.select_source(|edit| {
            let view = edit.read_view()?;
            let header = view.map_header()?;
            if header.count == 0 {
                return Ok(None);
            }
            let index = if last { header.count - 1 } else { 0 };
            let (key_bytes, base) = header.key(view, index)?;
            let key = K::decode_key(key_bytes).map_err(|error| error.rebase(base))?;
            Ok(Some((key, index)))
        })
    }

    fn pop_boundary(&mut self, last: bool) -> Result<Option<(K, V::Removed)>> {
        if V::FIXED_SIZE.is_some() && core::mem::size_of::<(K, V::Removed)>() <= 64 {
            if let Some(result) = self.edit.try_fixed_tail_map_pop_boundary::<K, V>(last)? {
                return Ok(result);
            }
        }
        let Some((key, index)) = self.select_boundary_entry(last)? else {
            return Ok(None);
        };
        let encoded = crate::codecs::KeyBytes::encode(&key);
        let removed = self.edit.map_entry::<V, _>(
            blubber_core::raw::MapEdit::Remove,
            encoded.as_slice(),
            blubber_core::Search { index, found: true },
            None,
            |view| V::read_removed(view.ok_or(ErrorKind::InvalidPlan)?),
        )?;
        Ok(Some((key, removed)))
    }

    /// Removes and returns the first entry in wire order without binary search.
    ///
    /// Returns `Ok(None)` for an empty map. Checks the removed key and value
    /// before compacting storage.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn pop_first(&mut self) -> Result<Option<(K, V::Removed)>> {
        self.pop_boundary(false)
    }

    /// Removes and returns the last entry in wire order without binary search.
    ///
    /// Returns `Ok(None)` for an empty map. Checks the removed key and value
    /// before compacting storage.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn pop_last(&mut self) -> Result<Option<(K, V::Removed)>> {
        self.pop_boundary(true)
    }

    #[inline(always)]
    fn pop_boundary_n(&mut self, n: usize, last: bool) -> Result<usize> {
        if V::FIXED_SIZE.is_some() {
            if let Some(removed) = self.edit.try_fixed_tail_map_pop_n::<K, V>(n, last)? {
                return Ok(removed);
            }
        }
        let count = self
            .edit
            .select_source(|edit| Ok(edit.read_view()?.map_header()?.count as usize))?;
        let removed = n.min(count);
        if removed == 0 && self.edit.is_lazy() {
            return Ok(0);
        }
        let (start, end) = if last {
            ((count - removed) as u32, count as u32)
        } else {
            (0, removed as u32)
        };
        self.edit.map_edit::<V, _>(
            blubber_core::raw::MapEdit::RemoveRange(start, end),
            &[],
            None,
            |_| Ok(()),
        )?;
        Ok(removed)
    }

    /// Removes up to `n` entries from the start of the map in a single splice,
    /// returning the actual number of entries removed (`n > len` empties the map).
    ///
    /// Unlike [`Self::pop_first`], discarded values are not decoded or returned.
    pub fn pop_first_n(&mut self, n: usize) -> Result<usize> {
        self.pop_boundary_n(n, false)
    }

    /// Removes up to `n` entries from the end of the map in a single O(1) splice
    /// (zero byte moves on fixed tail maps), returning the actual number removed
    /// (`n > len` empties the map).
    ///
    /// Unlike [`Self::pop_last`], discarded values are not decoded or returned.
    pub fn pop_last_n(&mut self, n: usize) -> Result<usize> {
        self.pop_boundary_n(n, true)
    }

    #[inline(always)]
    fn check_sorted_key_pair(prev: &K, next: &K) -> Result<()> {
        let ord = if K::__ORDER_REUSABLE {
            prev.cmp(next)
        } else {
            let a = crate::codecs::KeyBytes::encode(prev);
            let b = crate::codecs::KeyBytes::encode(next);
            crate::readers::compare_keys_fast(a.as_slice(), b.as_slice())
        };
        match ord {
            core::cmp::Ordering::Less => Ok(()),
            core::cmp::Ordering::Equal => Err(ErrorKind::DuplicateKey.into()),
            core::cmp::Ordering::Greater => Err(ErrorKind::UnsortedKeys.into()),
        }
    }

    #[inline]
    fn check_map_key_pair_order(
        view: crate::View<'_>,
        header: crate::view::MapHeader,
        prev_idx: u32,
        curr_idx: u32,
    ) -> Result<()> {
        let (prev_key, prev_off) = header.key(view, prev_idx)?;
        let (curr_key, curr_off) = header.key(view, curr_idx)?;
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            K::decode_key(prev_key).map_err(|error| error.rebase(prev_off))?;
            K::decode_key(curr_key).map_err(|error| error.rebase(curr_off))?;
        }
        match crate::readers::compare_keys_fast(prev_key, curr_key) {
            core::cmp::Ordering::Less => Ok(()),
            core::cmp::Ordering::Equal => Err(crate::Error::new(ErrorKind::DuplicateKey, curr_off)),
            core::cmp::Ordering::Greater => {
                Err(crate::Error::new(ErrorKind::UnsortedKeys, curr_off))
            }
        }
    }

    #[inline]
    fn search_map_checked(
        view: crate::View<'_>,
        header: crate::view::MapHeader,
        query: &[u8],
    ) -> Result<blubber_core::Search> {
        if header.count == 0 {
            return Ok(blubber_core::Search {
                index: 0,
                found: false,
            });
        }
        let unrestricted = const { crate::codecs::is_unrestricted_key::<K>() };
        let last = header.count - 1;
        let (last_key, last_off) = header.key(view, last)?;
        if !unrestricted {
            K::decode_key(last_key).map_err(|error| error.rebase(last_off))?;
        }
        match crate::readers::compare_keys_fast(last_key, query) {
            core::cmp::Ordering::Less => {
                return Ok(blubber_core::Search {
                    index: header.count,
                    found: false,
                });
            }
            core::cmp::Ordering::Equal => {
                return Ok(blubber_core::Search {
                    index: last,
                    found: true,
                });
            }
            core::cmp::Ordering::Greater => {}
        }
        if header.count == 1 {
            return Ok(blubber_core::Search {
                index: 0,
                found: false,
            });
        }
        let (first_key, first_off) = header.key(view, 0)?;
        if !unrestricted {
            K::decode_key(first_key).map_err(|error| error.rebase(first_off))?;
        }
        match crate::readers::compare_keys_fast(first_key, query) {
            core::cmp::Ordering::Greater => {
                return Ok(blubber_core::Search {
                    index: 0,
                    found: false,
                });
            }
            core::cmp::Ordering::Equal => {
                return Ok(blubber_core::Search {
                    index: 0,
                    found: true,
                });
            }
            core::cmp::Ordering::Less => {}
        }
        let mut lo = 1u32;
        let mut hi = last;
        let mut lo_idx = 0u32;
        let mut hi_idx = last;
        #[cfg(any(test, blubber_progress_guards))]
        let mut budget = crate::schema::work::LoopBudget::new(32);
        while lo < hi {
            #[cfg(any(test, blubber_progress_guards))]
            budget.step();
            let mid = lo + ((hi - lo) >> 1);
            let (cand, off) = header.key(view, mid)?;
            if !unrestricted {
                K::decode_key(cand).map_err(|error| error.rebase(off))?;
            }
            Self::check_map_key_pair_order(view, header, lo_idx, mid)?;
            Self::check_map_key_pair_order(view, header, mid, hi_idx)?;
            match crate::readers::compare_keys_fast(cand, query) {
                core::cmp::Ordering::Equal => {
                    return Ok(blubber_core::Search {
                        index: mid,
                        found: true,
                    });
                }
                core::cmp::Ordering::Less => {
                    lo_idx = mid;
                    lo = mid + 1;
                }
                core::cmp::Ordering::Greater => {
                    hi_idx = mid;
                    hi = mid;
                }
            }
        }
        Ok(blubber_core::Search {
            index: lo,
            found: false,
        })
    }

    #[inline]
    fn validate_map_batch_source(
        view: crate::View<'_>,
        header: crate::view::MapHeader,
        lazy: bool,
        batch_len: usize,
    ) -> Result<()> {
        if lazy && batch_len == 1 {
            if header.count >= 2 {
                Self::check_map_key_pair_order(view, header, 0, header.count - 1)?;
            }
            return Ok(());
        }
        view.relative(blubber_core::validate_map_keys(
            view.bytes(),
            &view.layout(),
        ))?;
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            for i in 0..header.count {
                let (key_bytes, off) = header.key(view, i)?;
                K::decode_key(key_bytes).map_err(|error| error.rebase(off))?;
            }
        }
        if lazy && header.width.is_none() {
            for i in 0..header.count {
                let _ = header.checked_span(view, i)?;
            }
        }
        Ok(())
    }

    #[inline]
    fn check_map_search_neighbors(
        view: crate::View<'_>,
        header: crate::view::MapHeader,
        search: blubber_core::Search,
    ) -> Result<()> {
        let count = header.count;
        let index = search.index;
        if search.found {
            if index > 0 {
                Self::check_map_key_pair_order(view, header, index - 1, index)?;
            }
            if index + 1 < count {
                Self::check_map_key_pair_order(view, header, index, index + 1)?;
            }
        } else if index > 0 && index < count {
            Self::check_map_key_pair_order(view, header, index - 1, index)?;
        } else if index == 0 && count >= 2 {
            Self::check_map_key_pair_order(view, header, 0, 1)?;
        } else if index == count && count >= 2 {
            Self::check_map_key_pair_order(view, header, count - 2, count - 1)?;
        }
        Ok(())
    }

    /// Merges a pre-sorted, strictly increasing slice of `(key, value)` pairs
    /// into this map, returning how many **new** keys were inserted (existing
    /// keys are overwritten in place).
    ///
    /// Rejects unsorted (`ErrorKind::UnsortedKeys`) or duplicate
    /// (`ErrorKind::DuplicateKey`) input keys before modifying storage.
    /// On fixed-value tail maps, runs an O(N + K) in-place backwards merge
    /// with zero allocation.
    pub fn extend_sorted(&mut self, entries: &[(K, V::Init<'_>)]) -> Result<usize> {
        self.edit.check_open()?;
        // Validate strict ascending canonical key order before any mutation.
        for pair in entries.windows(2) {
            Self::check_sorted_key_pair(&pair[0].0, &pair[1].0)?;
        }
        if V::FIXED_SIZE.is_some() {
            if let Some(inserted) = self
                .edit
                .try_fixed_tail_map_extend_sorted::<K, V>(entries)?
            {
                return Ok(inserted);
            }
        }
        let lazy = self.edit.is_lazy();
        if entries.is_empty() {
            self.edit.select_source(|edit| {
                let view = edit.read_view()?;
                let header = view.map_header()?;
                if !lazy {
                    view.relative(blubber_core::validate_map_keys(
                        view.bytes(),
                        &view.layout(),
                    ))?;
                    if !const { crate::codecs::is_unrestricted_key::<K>() } {
                        for i in 0..header.count {
                            let (key_bytes, off) = header.key(view, i)?;
                            K::decode_key(key_bytes).map_err(|error| error.rebase(off))?;
                        }
                    }
                }
                Ok(())
            })?;
            return Ok(0);
        }
        // Preflight 1 (caller input): validate all incoming keys and initializer
        // lengths BEFORE `select_source` so a caller-input error never poisons
        // a healthy lazy store.
        let unrestricted = const { crate::codecs::is_unrestricted_key::<K>() };
        for (key, value) in entries {
            let encoded = crate::codecs::KeyBytes::encode(key);
            if encoded.as_slice().len() != K::SIZE as usize {
                return Err(ErrorKind::InvalidBoundary.into());
            }
            if !unrestricted {
                K::decode_key(encoded.as_slice()).map_err(|error| match error {
                    crate::Error::Fault { kind, .. } => kind.into(),
                    error => error,
                })?;
            }
            let measured = V::measure(value)?;
            if let Some(fixed) = V::FIXED_SIZE {
                if measured != fixed {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
            }
        }
        // Preflight 2 (source + peak size): inspect stored spans and validate any
        // overwritten values so Capacity / GrowthLimit / RentShortfall / Allocation
        // or corrupt overwritten values fail atomically before writing entry 0.
        let entry_overhead = K::SIZE as u64 + if V::FIXED_SIZE.is_some() { 0 } else { 4 };
        let peak = self.edit.select_source(|edit| {
            let mut peak_used = edit.used_len()? as u64;
            let mut cur_used = peak_used;
            let mut overflow = false;
            let view = edit.read_view()?;
            let header = view.map_header()?;
            Self::validate_map_batch_source(view, header, lazy, entries.len())?;
            for (key, value) in entries {
                let new_len = V::measure(value)? as u64;
                let encoded = crate::codecs::KeyBytes::encode(key);
                let search = if lazy && entries.len() == 1 {
                    let s = Self::search_map_checked(view, header, encoded.as_slice())?;
                    Self::check_map_search_neighbors(view, header, s)?;
                    s
                } else {
                    view.relative(blubber_core::search_map_local(
                        view.bytes(),
                        &view.layout(),
                        encoded.as_slice(),
                    ))?
                };
                if search.found {
                    let existing = header.value(view, search.index)?;
                    let old_len = existing.bytes().len() as u64;
                    let _ = V::read_removed(existing)?;
                    match cur_used
                        .checked_add(new_len)
                        .and_then(|v| v.checked_sub(old_len))
                    {
                        Some(v) => cur_used = v,
                        None => overflow = true,
                    }
                } else {
                    match cur_used
                        .checked_add(entry_overhead)
                        .and_then(|v| v.checked_add(new_len))
                    {
                        Some(v) => cur_used = v,
                        None => overflow = true,
                    }
                }
                peak_used = peak_used.max(cur_used);
            }
            Ok(if overflow { None } else { Some(peak_used) })
        })?;
        let peak = peak.ok_or(ErrorKind::ArithmeticOverflow)?;
        let peak_usize = usize::try_from(peak).map_err(|_| ErrorKind::ArithmeticOverflow)?;
        let _ = blubber_core::checked_u32(peak_usize)?;
        if entries.len() > 1 {
            self.edit.grow_to(peak_usize)?;
        }

        let mut inserted = 0usize;
        for (key, value) in entries {
            let encoded = crate::codecs::KeyBytes::encode(key);
            let prev = self.edit.map_edit::<V, _>(
                blubber_core::raw::MapEdit::Insert,
                encoded.as_slice(),
                Some(value),
                |view| view.map(V::read_removed).transpose(),
            )?;
            if prev.is_none() {
                inserted += 1;
            }
        }
        Ok(inserted)
    }

    /// Removes a pre-sorted, strictly increasing slice of keys from this map,
    /// returning how many keys were present and removed.
    ///
    /// Rejects unsorted (`ErrorKind::UnsortedKeys`) or duplicate
    /// (`ErrorKind::DuplicateKey`) input keys before modifying storage.
    /// On fixed-value tail maps, compacts in one O(N + K) in-place pass with
    /// zero allocation.
    pub fn remove_sorted(&mut self, keys: &[K]) -> Result<usize> {
        self.edit.check_open()?;
        for pair in keys.windows(2) {
            Self::check_sorted_key_pair(&pair[0], &pair[1])?;
        }
        if V::FIXED_SIZE.is_some() {
            if let Some(removed) = self.edit.try_fixed_tail_map_remove_sorted::<K, V>(keys)? {
                return Ok(removed);
            }
        }
        let lazy = self.edit.is_lazy();
        if keys.is_empty() {
            self.edit.select_source(|edit| {
                let view = edit.read_view()?;
                let header = view.map_header()?;
                if !lazy {
                    view.relative(blubber_core::validate_map_keys(
                        view.bytes(),
                        &view.layout(),
                    ))?;
                    if !const { crate::codecs::is_unrestricted_key::<K>() } {
                        for i in 0..header.count {
                            let (key_bytes, off) = header.key(view, i)?;
                            K::decode_key(key_bytes).map_err(|error| error.rebase(off))?;
                        }
                    }
                }
                Ok(())
            })?;
            return Ok(0);
        }
        // Preflight 1 (caller input): validate all incoming keys before touching
        // source storage so caller errors never poison a lazy store.
        let unrestricted = const { crate::codecs::is_unrestricted_key::<K>() };
        for key in keys {
            let encoded = crate::codecs::KeyBytes::encode(key);
            if encoded.as_slice().len() != K::SIZE as usize {
                return Err(ErrorKind::InvalidBoundary.into());
            }
            if !unrestricted {
                K::decode_key(encoded.as_slice()).map_err(|error| match error {
                    crate::Error::Fault { kind, .. } => kind.into(),
                    error => error,
                })?;
            }
        }
        // Preflight 2 (source): verify map key ordering and every matched value
        // atomically before removing entry 0 so a later failure cannot leave
        // earlier keys permanently deleted.
        self.edit.select_source(|edit| {
            let view = edit.read_view()?;
            let header = view.map_header()?;
            Self::validate_map_batch_source(view, header, lazy, keys.len())?;
            for key in keys {
                let encoded = crate::codecs::KeyBytes::encode(key);
                let search = if lazy && keys.len() == 1 {
                    let s = Self::search_map_checked(view, header, encoded.as_slice())?;
                    Self::check_map_search_neighbors(view, header, s)?;
                    s
                } else {
                    view.relative(blubber_core::search_map_local(
                        view.bytes(),
                        &view.layout(),
                        encoded.as_slice(),
                    ))?
                };
                if search.found {
                    let existing = header.value(view, search.index)?;
                    let _ = V::read_removed(existing)?;
                }
            }
            Ok(())
        })?;
        let mut removed = 0usize;
        for key in keys {
            if self.remove(key)?.is_some() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Opens a scoped random-access mutable guard over this fixed-value map.
    ///
    /// Header and poison checks run once; subsequent `get`, `get_mut`, `get_two_mut`,
    /// `set`, `search`, `key_at`, `value_at` and `value_at_mut` calls operate directly
    /// on the admitted slice without re-parsing the header. Returns
    /// `Err(ErrorKind::InvalidSchema)` for variable-width value schemas; drop the
    /// guard before inserting or removing entries.
    #[inline(always)]
    pub fn fixed_mut(&mut self) -> Result<FixedMapMut<'_, K, V>> {
        let width = V::FIXED_SIZE
            .filter(|&w| w > 0)
            .ok_or(ErrorKind::InvalidSchema)?;
        Ok(FixedMapMut::new(self.edit.borrow_fixed_map::<K>(width)?))
    }

    /// Selects the first entry in wire order for inspection, mutation, or removal.
    ///
    /// Returns `Ok(None)` for an empty map.
    pub fn first_entry(&mut self) -> Result<Option<OccupiedEntry<'_, K, V>>> {
        let Some((key, index)) = self.select_boundary_entry(false)? else {
            return Ok(None);
        };
        self.edit.check_index_path(index)?;
        Ok(Some(OccupiedEntry::new(self.edit.reborrow(), key, index)))
    }

    /// Selects the last entry in wire order for inspection, mutation, or removal.
    ///
    /// Returns `Ok(None)` for an empty map.
    pub fn last_entry(&mut self) -> Result<Option<OccupiedEntry<'_, K, V>>> {
        let Some((key, index)) = self.select_boundary_entry(true)? else {
            return Ok(None);
        };
        self.edit.check_index_path(index)?;
        Ok(Some(OccupiedEntry::new(self.edit.reborrow(), key, index)))
    }

    #[inline(always)]
    fn find_entry(&mut self, key: &K) -> Result<blubber_core::Search> {
        let encoded = crate::codecs::KeyBytes::encode(key);
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            self.check_restricted_query(encoded.as_slice())?;
        }
        let found = self.edit.select_source(|edit| {
            let view = edit.read_view()?;
            if !const { crate::codecs::is_unrestricted_key::<K>() } {
                let header = view.map_header()?;
                let found = Self::search_map_checked(view, header, encoded.as_slice())?;
                Self::check_map_search_neighbors(view, header, found)?;
                Ok(found)
            } else {
                view.relative(blubber_core::search_map_local(
                    view.bytes(),
                    &view.layout(),
                    encoded.as_slice(),
                ))
            }
        })?;
        self.edit.check_index_path(found.index)?;
        Ok(found)
    }

    /// Borrows this map for an exclusive occupied or vacant selection.
    ///
    /// The map can be reused after the selection's last use. Bind a temporary
    /// map before retaining its entry, or use [`Self::into_entry`]. The
    /// [`Entry`] methods describe when each insertion or edit callback runs.
    pub fn entry(&mut self, key: K) -> Result<Entry<'_, K, V>> {
        let found = self.find_entry(&key)?;
        if found.found {
            Ok(Entry::Occupied(OccupiedEntry::new(
                self.edit.reborrow(),
                key,
                found.index,
            )))
        } else {
            Ok(Entry::Vacant(VacantEntry::new(
                self.edit.reborrow(),
                key,
                found.index,
            )))
        }
    }

    /// Consumes this map to retain an exclusive occupied or vacant selection.
    ///
    /// Selection checks local extents, probed keys and insertion neighbors. Handles retain
    /// only an owned key and integer path, so value edits may relocate storage.
    /// The selected editor can outlive the map handle.
    ///
    /// ```
    /// use blubber::{MapMut, Result, Str, StrMut};
    ///
    /// fn select(map: MapMut<'_, u16, Str>) -> Result<StrMut<'_>> {
    ///     map.into_entry(2)?.or_insert("two")
    /// }
    /// ```
    pub fn into_entry(mut self, key: K) -> Result<Entry<'a, K, V>> {
        let found = self.find_entry(&key)?;
        if found.found {
            Ok(Entry::Occupied(OccupiedEntry::new(
                self.edit,
                key,
                found.index,
            )))
        } else {
            Ok(Entry::Vacant(VacantEntry::new(self.edit, key, found.index)))
        }
    }

    /// Borrows this map to select a value, returning absence for a missing key.
    ///
    /// The map can be reused after the child's last use. For a retained child
    /// from a generated field, bind the map first. A temporary such as
    /// `root.labels_mut().get_mut(&key)?` supports an immediate edit within the
    /// same statement. Use [`Self::into_get_mut`] to keep that child longer.
    ///
    /// ```
    /// # #[cfg(feature = "derive")]
    /// # fn main() -> blubber::Result<()> {
    /// use blubber::{ErrorKind, Map, SliceStore, Str};
    ///
    /// #[blubber::schema(account)]
    /// struct Labels { labels: Map<u16, Str> }
    ///
    /// # let mut bytes = [0; 64];
    /// # let mut store = SliceStore::new(&mut bytes);
    /// # let mut root = Labels::initialize(&mut store, LabelsInit { labels: &[(1, "one")] })?;
    /// let mut map = root.labels_mut();
    /// map.get_mut(&1)?.ok_or(ErrorKind::MissingKey)?.push_str("!")?;
    /// map.entry(2)?.or_insert_with(|| "two")?.push_str("!")?;
    /// assert_eq!(map.get_mut(&2)?.ok_or(ErrorKind::MissingKey)?.get(), "two!");
    /// # root.commit()?;
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "derive"))]
    /// # fn main() {}
    /// ```
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn get_mut(&mut self, key: &K) -> Result<Option<V::Mut<'_>>> {
        self.reborrow().into_get_mut(key)
    }

    /// Consumes this handle to select a value, returning absence for a missing key.
    ///
    /// Selection checks the query and touched keys; global order requires validation.
    /// This works on a temporary generated field. The returned child borrows the
    /// parent for the lifetime of the consumed map.
    ///
    /// For loops over many entries, use [`Self::cursor_mut`],
    /// [`Self::try_for_each_mut`] or [`Self::fill_values`] to avoid repeating
    /// lookup and selection. [`ListMut::get_mut`] gives a measured selection/set
    /// contrast for fixed lists. Map lookups also repeat key checks.
    #[inline(always)]
    pub fn into_get_mut(mut self, key: &K) -> Result<Option<V::Mut<'a>>> {
        let encoded = crate::codecs::KeyBytes::encode(key);
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            self.check_restricted_query(encoded.as_slice())?;
        }
        let Some((selected, span)) = self.edit.select_source(|edit| {
            let view = edit.read_view()?;
            let (header, found) = if !const { crate::codecs::is_unrestricted_key::<K>() } {
                let header = view.map_header()?;
                let found = Self::search_map_checked(view, header, encoded.as_slice())?;
                Self::check_map_search_neighbors(view, header, found)?;
                (Some(header), found)
            } else {
                let found = view.relative(blubber_core::search_map_local(
                    view.bytes(),
                    &view.layout(),
                    encoded.as_slice(),
                ))?;
                (None, found)
            };
            if !found.found {
                return Ok(None);
            }
            let header = match header {
                Some(header) => header,
                None => view.map_header()?,
            };
            let span = header.checked_span(view, found.index)?;
            let base = view.base();
            let span = blubber_core::Span {
                start: crate::schema::checked_add(base, span.start)?,
                end: crate::schema::checked_add(base, span.end)?,
            };
            Ok(Some((found.index, span)))
        })?
        else {
            return Ok(None);
        };
        if let Some(width) = V::FIXED_SIZE {
            return Ok(Some(V::project(crate::projection::Projection::new(
                self.edit.fixed_child(span, width)?,
            ))));
        }
        let mut edit = self.edit.index(selected);
        edit.check_path()?;
        edit.set_exact_span(span);
        Ok(Some(V::project(crate::projection::Projection::new(edit))))
    }

    /// Consumes the map to select a value with [`Self::into_get_mut`], returning
    /// `MissingKey` when absent.
    #[inline(always)]
    pub fn at_mut(self, key: &K) -> Result<V::Mut<'a>> {
        self.into_get_mut(key)?.ok_or(ErrorKind::MissingKey.into())
    }

    /// Consumes this map to lend values with copied keys in sorted order.
    ///
    /// Lazy fixed maps check exact geometry and decode each visited key before
    /// lending its value. Key order and unvisited key domains remain unscanned.
    /// Checked ingress validates keys. Lazy indexed walks check each visited key,
    /// its predecessor and adjacent ends; source faults poison the session.
    /// Value domains are checked when read. Reborrow first
    /// to retain this map.
    #[inline(always)]
    pub fn cursor_mut(self) -> Result<MapCursorMut<'a, K, V>> {
        MapCursorMut::new(self.edit)
    }

    /// Visits each copied key and a fresh, scoped value projection.
    ///
    /// Stops at the first selection or callback error, preserving successful
    /// edits. A callback cannot retain its child or reads from it between calls.
    /// Keys are copied and cannot be changed through a value editor. Fixed
    /// maps use the admission policy described by [`Self::cursor_mut`].
    ///
    /// Growing each value in place through callbacks has no fast path on
    /// indexed maps: about 16,000 CU/item at n=1000. Use [`Self::fill_values`]
    /// or [`Self::rewrite_values`]. For old-value-dependent edits, stage
    /// independent replacement values in caller storage, end all
    /// reads, then rewrite in the existing sorted key order. Staging adds caller
    /// storage and CU; inputs cannot borrow this destination.
    #[inline(never)]
    pub fn try_for_each_mut(
        &mut self,
        mut f: impl for<'s> FnMut(K, &mut V::Mut<'s>) -> Result<()>,
    ) -> Result<()> {
        let Some(width) = V::FIXED_SIZE else {
            return self.for_each_path(&mut f);
        };
        let mut walk = self.edit.borrow_fixed_map::<K>(width)?;
        while !walk.walk.bytes.is_empty() {
            if *walk.walk.poisoned {
                return Err(ErrorKind::Poisoned.into());
            }
            let (key, region) = walk.native_entry::<K, V>()?;
            let mut child = V::project(crate::projection::Projection::new(Edit::from_region(
                region,
            )));
            f(key, &mut child)?;
        }
        Ok(())
    }

    #[inline(always)]
    fn for_each_path<F>(&mut self, f: &mut F) -> Result<()>
    where
        F: for<'s> FnMut(K, &mut V::Mut<'s>) -> Result<()>,
    {
        let Some(mut walk) = crate::edit::indexed_walk::IndexedWalk::<true>::new(
            self.edit.reborrow().into_account()?,
            Some(K::SIZE),
        )?
        else {
            return Ok(());
        };
        while walk.begin() {
            let key = walk.prepare_map_item::<K>()?;
            let mut child = V::project(crate::projection::Projection::new(Edit::from_indexed(
                walk.child_loan(),
            )));
            f(key, &mut child)?;
        }
        Ok(())
    }
}

impl<K: MapKey, V: Fixed + Schema> MapMut<'_, K, V> {
    /// Borrows an iterator over copied fixed values without decoding keys.
    #[inline(always)]
    pub fn try_values(&self) -> Result<TryMapValues<'_, K, V>> {
        Ok(self.try_read()?.try_values())
    }

    /// Borrows an iterator over copied fixed values, panicking on detected corruption.
    #[inline(always)]
    pub fn values(&self) -> MapValues<'_, K, V> {
        self.try_read().expect("invalid Blubber map").values()
    }
}

impl<T: Fixed> core::fmt::Debug for ScalarMut<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ScalarMut")
            .field("schema", &core::any::type_name::<Self>())
            .finish_non_exhaustive()
    }
}

impl core::fmt::Debug for StrMut<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StrMut")
            .field("schema", &core::any::type_name::<Self>())
            .finish_non_exhaustive()
    }
}

impl<T: Schema> core::fmt::Debug for OptionMut<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OptionMut")
            .field("schema", &core::any::type_name::<Self>())
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "alloc")]
impl<T: OwnedSchema> ListMut<'_, T> {
    /// Appends a borrowed owned value without allocating an Init array.
    pub fn push_owned(&mut self, value: &T::Owned) -> Result<()> {
        self.edit.list_encoded::<_>(
            ListRequest::Push,
            || T::measure_owned(value),
            |_| Ok(()),
            |destination| T::encode_owned(value, destination),
        )
    }

    /// Inserts a borrowed owned value directly into a checked plan.
    pub fn insert_owned(&mut self, index: usize, value: &T::Owned) -> Result<()> {
        self.edit.list_encoded::<_>(
            ListRequest::Insert(index),
            || T::measure_owned(value),
            |_| Ok(()),
            |destination| T::encode_owned(value, destination),
        )
    }

    /// Replaces an existing element from a borrowed owned value.
    pub fn set_owned(&mut self, index: usize, value: &T::Owned) -> Result<()> {
        self.edit.list_encoded::<_>(
            ListRequest::Replace(index),
            || T::measure_owned(value),
            |_| Ok(()),
            |destination| T::encode_owned(value, destination),
        )
    }

    /// Allocates and decodes the old value before modifying account storage.
    pub fn remove_owned(&mut self, index: usize) -> Result<T::Owned> {
        self.edit.list_encoded::<_>(
            ListRequest::Remove(index),
            || Ok(0),
            |view| T::decode_owned(view.ok_or(ErrorKind::InvalidPlan)?),
            |_| {},
        )
    }

    /// Copies and removes the last value, returning absence for an empty list.
    pub fn pop_owned(&mut self) -> Result<Option<T::Owned>> {
        self.edit.list_encoded::<_>(
            ListRequest::Pop,
            || Ok(0),
            |view| view.map(T::decode_owned).transpose(),
            |_| {},
        )
    }
}

impl<T: Schema> core::fmt::Debug for ListMut<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ListMut")
            .field("schema", &core::any::type_name::<Self>())
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "alloc")]
impl<K: MapKey> MapMut<'_, K, Str> {
    /// Replaces every string using its old value, preserving keys and entry count.
    ///
    /// The map's directory and keys are admitted before any callback runs. The
    /// callback runs once per visited value in entry order. It receives the old
    /// string and the remaining space in a heap buffer of `output_capacity`
    /// bytes. Write the replacement at the start of that slice and return its
    /// length. A returned length larger than the slice produces `Capacity`.
    /// An admitted empty map calls the callback zero times and allocates nothing.
    ///
    /// The old strings are read in one batched pass. Staging allocates the byte
    /// buffer once and tracks end offsets if replacement lengths differ. One
    /// UTF-8 scan checks the packed output, with checked replacement boundaries.
    /// Callback allocations count toward the runtime heap limit too. Callback,
    /// allocation and output errors preserve the account and leave poison clear.
    /// Invalid output returns `InvalidUtf8` with an offset into the staged bytes.
    /// Detected source corruption sets sticky poison on lazy paths. Checked
    /// admission preserves the pre-write frame. See the
    /// [failure contract](ListMut#failure-contract) for capacity, funding and
    /// backend errors.
    pub fn rewrite_values_with(
        &mut self,
        output_capacity: usize,
        transform: impl FnMut(&str, &mut [u8]) -> Result<usize>,
    ) -> Result<()> {
        self.edit.rewrite_with::<Map<K, Str>, _>(
            |view, admitted| {
                crate::rewrite::stage_strings::<K>(view, admitted, output_capacity, transform)
            },
            |staged, stream| staged.encode(stream, K::SIZE),
        )
    }
}

#[cfg(feature = "alloc")]
impl<K: MapKey, V: OwnedSchema> MapMut<'_, K, V> {
    /// Inserts a borrowed owned value and returns the checked previous value.
    pub fn insert_owned(&mut self, key: K, value: &V::Owned) -> Result<Option<V::Removed>> {
        let encoded = crate::codecs::KeyBytes::encode(&key);
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            self.check_restricted_query(encoded.as_slice())?;
        }
        self.edit.map_encoded::<_>(
            blubber_core::raw::MapEdit::Insert,
            encoded.as_slice(),
            || V::measure_owned(value),
            {
                #[inline(always)]
                |view| view.map(V::read_removed).transpose()
            },
            |destination| V::encode_owned(value, destination),
        )
    }

    /// Allocates and decodes a present value before compacting the account.
    pub fn remove_owned(&mut self, key: &K) -> Result<Option<V::Owned>> {
        let encoded = crate::codecs::KeyBytes::encode(key);
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            self.check_restricted_query(encoded.as_slice())?;
        }
        self.edit.map_encoded::<_>(
            blubber_core::raw::MapEdit::Remove,
            encoded.as_slice(),
            || Ok(0),
            {
                #[inline(always)]
                |view| view.map(V::decode_owned).transpose()
            },
            |_| {},
        )
    }

    fn pop_boundary_owned(&mut self, last: bool) -> Result<Option<(K, V::Owned)>> {
        let Some((key, index)) = self.select_boundary_entry(last)? else {
            return Ok(None);
        };
        let query = key.encode_key();
        let removed = self.edit.map_entry::<V, _>(
            blubber_core::raw::MapEdit::Remove,
            query.as_ref(),
            blubber_core::Search { index, found: true },
            None,
            |view| V::decode_owned(view.ok_or(ErrorKind::InvalidPlan)?),
        )?;
        Ok(Some((key, removed)))
    }

    /// Allocates and decodes the first entry's value before removing it without binary search.
    pub fn pop_first_owned(&mut self) -> Result<Option<(K, V::Owned)>> {
        self.pop_boundary_owned(false)
    }

    /// Allocates and decodes the last entry's value before removing it without binary search.
    pub fn pop_last_owned(&mut self) -> Result<Option<(K, V::Owned)>> {
        self.pop_boundary_owned(true)
    }
}

impl<K: MapKey, V: Schema> core::fmt::Debug for MapMut<'_, K, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MapMut")
            .field("schema", &core::any::type_name::<Self>())
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, feature = "derive"))]
mod tests {
    #[crate::schema(account)]
    struct TextState {
        text: crate::Str,
    }

    #[test]
    fn string_clear_publishes_an_empty_root_and_clears_only_the_old_tail() {
        let mut bytes = [0xa5; 64];
        bytes[..12].fill(0);
        {
            let mut store = crate::SliceStore::new(&mut bytes);
            TextState::initialize(&mut store, TextStateInit { text: "café" })
                .unwrap()
                .commit()
                .unwrap();
        }
        let old_used = TextState::load(&bytes).unwrap().used_len() as usize;
        let before = bytes;
        {
            let mut store = crate::SliceStore::new(&mut bytes);
            let mut root = TextState::load_mut(&mut store).unwrap();
            root.text_mut().clear().unwrap();
            assert_eq!(root.text(), "");
            assert_eq!(root.used_len(), 12);
            root.validate().unwrap();
            root.commit().unwrap();
        }
        assert_eq!(TextState::load(&bytes).unwrap().text(), "");
        assert_eq!(&bytes[..8], &before[..8]);
        assert!(bytes[12..old_used].iter().all(|byte| *byte == 0));
        assert_eq!(&bytes[old_used..], &before[old_used..]);
    }
}
