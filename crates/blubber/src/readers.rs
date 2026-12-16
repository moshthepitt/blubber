//! Copyable collection readers and iterators over exact borrowed regions.

use core::{cmp::Ordering, iter::FusedIterator, marker::PhantomData};

use crate::view::{ListHeader, MapHeader};
use crate::{ErrorKind, Fixed, MapKey, Result, Schema, Str, View};
#[cfg(feature = "alloc")]
use crate::{List, Map, OwnedSchema};

#[cfg(any(test, blubber_progress_guards))]
#[path = "reader_work.rs"]
mod work;

/// A borrowed list with checked, direct element selection.
///
/// `try_` methods report detected corruption. Their infallible counterparts
/// panic on corruption; absence alone produces `None`. Unvisited boundaries
/// and children are certified only by [`Self::validate`].
pub struct ListRef<'a, T: Schema> {
    view: View<'a>,
    /// Positive element width for admitted fixed lists; 0 for indexed/variable lists.
    fixed_width: u32,
    /// Admitted element count cached at construction.
    count: u32,
    marker: PhantomData<T>,
}

impl<T: Schema> Copy for ListRef<'_, T> {}
impl<T: Schema> Clone for ListRef<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T: Schema> IntoIterator for ListRef<'a, T> {
    type Item = T::Read<'a>;
    type IntoIter = ListIter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T: Schema> ListRef<'a, T> {
    /// Checks the count and complete table/payload extent without scanning ends.
    #[doc(hidden)]
    #[inline(always)]
    pub fn from_view(view: View<'a>) -> Result<Self> {
        let fixed_width = view.list_width_for::<T>()?.unwrap_or(0);
        let count = blubber_core::raw::indexed_read_word(view.bytes(), 0);
        Ok(Self {
            view,
            fixed_width,
            count,
            marker: PhantomData,
        })
    }

    /// Returns the checked element count without visiting elements.
    #[inline(always)]
    pub fn try_len(self) -> Result<usize> {
        Ok(self.count as usize)
    }

    /// Returns the count, panicking on a malformed header or extent.
    #[inline(always)]
    pub fn len(self) -> usize {
        self.count as usize
    }

    /// Checks whether the list is empty, reporting malformed extents.
    #[inline(always)]
    pub fn try_is_empty(self) -> Result<bool> {
        Ok(self.count == 0)
    }

    /// Returns whether the list is empty, panicking on detected corruption.
    #[inline(always)]
    pub fn is_empty(self) -> bool {
        self.count == 0
    }

    /// Reads one element after checking its exact selected boundaries.
    ///
    /// An index outside the count returns `Ok(None)`, including indices that
    /// cannot fit the wire index type. Header faults still take precedence.
    #[inline(always)]
    pub fn try_get(self, index: usize) -> Result<Option<T::Read<'a>>> {
        if self.fixed_width != 0 {
            let width = self.fixed_width;
            if Some(width) == T::FIXED_SIZE {
                if index >= self.count as usize {
                    return Ok(None);
                }
                let bytes = self.view.bytes();
                let (bytes, offset) =
                    blubber_core::point_read::fixed_region(bytes, width, index as u32);
                let layout = if T::__READ_REGION_NEEDS_LAYOUT {
                    self.view.list_element_layout()?
                } else {
                    T::LAYOUT.into()
                };
                return T::read_region(
                    bytes,
                    layout,
                    blubber_core::raw::fixed_chunk_end(self.view.base(), offset as usize),
                )
                .map(Some);
            }
        }
        if T::FIXED_SIZE.is_some() {
            Self::try_get_foreign_fixed(self.view, index)
        } else {
            Self::try_get_generic(self.view, index)
        }
    }

    #[cold]
    #[inline(never)]
    fn try_get_foreign_fixed(view: View<'a>, index: usize) -> Result<Option<T::Read<'a>>> {
        Self::try_get_generic(view, index)
    }

    #[inline(always)]
    fn try_get_generic(view: View<'a>, index: usize) -> Result<Option<T::Read<'a>>> {
        let header = view.walk_list_header()?;
        if index >= header.count as usize {
            return Ok(None);
        }
        T::read(header.element(view, index as u32)?).map(Some)
    }

    /// Returns an element or absence, panicking on detected corruption.
    #[inline(always)]
    pub fn get(self, index: usize) -> Option<T::Read<'a>> {
        match self.try_get(index) {
            Ok(item) => item,
            Err(error) => invalid_list_element(error),
        }
    }

    /// Reads the first element after checking its exact selected boundaries.
    #[inline(always)]
    pub fn try_first(self) -> Result<Option<T::Read<'a>>> {
        self.try_get(0)
    }

    /// Returns the first element or absence, panicking on detected corruption.
    #[inline(always)]
    pub fn first(self) -> Option<T::Read<'a>> {
        self.get(0)
    }

    /// Reads the last element after checking its exact selected boundaries.
    #[inline(always)]
    pub fn try_last(self) -> Result<Option<T::Read<'a>>> {
        match (self.count as usize).checked_sub(1) {
            Some(index) => self.try_get(index),
            None => Ok(None),
        }
    }

    /// Returns the last element or absence, panicking on detected corruption.
    #[inline(always)]
    pub fn last(self) -> Option<T::Read<'a>> {
        match (self.count as usize).checked_sub(1) {
            Some(index) => self.get(index),
            None => None,
        }
    }

    /// Iterates checked elements, yielding one error before permanent exhaustion.
    #[inline(always)]
    pub fn try_iter(self) -> TryListIter<'a, T> {
        if self.view.bytes().len() == 4
            && (self.fixed_width != 0
                || blubber_core::raw::indexed_read_word(self.view.bytes(), 0) == 0)
        {
            return TryListIter {
                state: ListState::Error(None),
                marker: PhantomData,
            };
        }
        self.try_iter_nonempty()
    }

    #[inline(always)]
    fn try_iter_nonempty(self) -> TryListIter<'a, T> {
        // The immutable view keeps the constructor's exact extent admission.
        if let Some(expected) = T::FIXED_SIZE {
            if self.fixed_width == expected {
                return TryListIter {
                    state: ListState::Fixed(FixedListState {
                        remaining: &self.view.bytes()[4..],
                        end: blubber_core::raw::fixed_chunk_end(
                            self.view.base(),
                            self.view.bytes().len(),
                        ),
                        layout: if T::__READ_REGION_NEEDS_LAYOUT {
                            Some(
                                self.view
                                    .list_element_layout()
                                    .expect("checked list descriptor"),
                            )
                        } else {
                            None
                        },
                    }),
                    marker: PhantomData,
                };
            }
        }
        let state = match self.view.walk_list_header() {
            Ok(header) if header.width.is_none() => ListState::Stream(StreamListState {
                bytes: self.view.bytes(),
                base: self.view.base(),
                layout: header.element,
                payload: header.payload as usize,
                next: 0,
                back: header.count,
                previous: 0,
            }),
            Ok(header) => ListState::Indexed {
                view: self.view,
                header,
                next: 0,
            },
            Err(error) => ListState::Error(Some(error)),
        };
        TryListIter {
            state,
            marker: PhantomData,
        }
    }

    /// Iterates elements, panicking on the first detected corruption.
    #[inline(always)]
    pub fn iter(self) -> ListIter<'a, T> {
        if let Some(expected) = T::FIXED_SIZE {
            if self.fixed_width == expected {
                return ListIter {
                    state: InfallibleListState::Fixed(FixedListState {
                        remaining: &self.view.bytes()[4..],
                        end: blubber_core::raw::fixed_chunk_end(
                            self.view.base(),
                            self.view.bytes().len(),
                        ),
                        layout: if T::__READ_REGION_NEEDS_LAYOUT {
                            Some(
                                self.view
                                    .list_element_layout()
                                    .expect("checked list descriptor"),
                            )
                        } else {
                            None
                        },
                    }),
                };
            }
            return Self::iter_other(self);
        }
        ListIter {
            state: InfallibleListState::Other(self.try_iter()),
        }
    }

    #[cold]
    #[inline(never)]
    fn iter_other(self) -> ListIter<'a, T> {
        ListIter {
            state: InfallibleListState::Other(self.try_iter()),
        }
    }

    /// Validates every directory end and recursively validates every element.
    pub fn validate(self) -> Result<()> {
        self.view.validate()
    }
}

#[cfg(feature = "alloc")]
impl<T: OwnedSchema> ListRef<'_, T> {
    /// Validates and copies all elements using fallible recursive allocation.
    pub fn to_owned(&self) -> Result<<List<T> as OwnedSchema>::Owned> {
        List::<T>::decode_owned(self.view)
    }
}

impl<'a> ListRef<'a, u8> {
    /// Borrows the raw byte payload directly without copying.
    #[inline(always)]
    pub fn try_as_slice(self) -> Result<&'a [u8]> {
        let element = self.view.list_element_layout()?;
        let byte_element = match element {
            blubber_core::Layout::Leaf(blubber_core::Leaf::Unsigned(1)) => true,
            blubber_core::Layout::Flat { checked } => {
                checked.header(0) == 1 && checked.header(1) == 1
            }
            _ => false,
        };
        if !byte_element || self.fixed_width != 1 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        Ok(&self.view.bytes()[4..])
    }

    /// Borrows the raw byte payload directly, panicking on a mismatched descriptor.
    #[inline(always)]
    pub fn as_slice(self) -> &'a [u8] {
        self.try_as_slice().expect("invalid Blubber byte list")
    }
}

impl<'a> ListRef<'a, Str> {
    /// Borrows the complete packed string payload after checking aggregate UTF-8.
    ///
    /// Checks the string-list schema, header extent and aggregate text. An item
    /// end inside a multibyte character can pass the aggregate check. Use
    /// [`Self::try_iter`] for individual items and [`Self::validate`] to check
    /// the complete list.
    ///
    /// Work is O(payload bytes), with constant header work and no allocation.
    /// An empty list still checks its header and returns `""`. Errors
    /// use the same account-relative offsets as other checked readers; an
    /// invalid aggregate reports its first invalid UTF-8 byte.
    ///
    /// ```
    /// # #![forbid(unsafe_code)]
    /// use blubber::{Error, ErrorKind, List, Schema, Str, View};
    /// // Two items with an end inside the UTF-8 encoding of "é".
    /// let bytes = [2, 0, 0, 0, 2, 0, 0, 0, b'a', 0xc3, 0xa9];
    /// let list = View::new(&bytes, *List::<Str>::LAYOUT, 12)?
    ///     .read::<List<Str>>()?;
    /// assert_eq!(list.try_concat_str()?, "aé");
    /// assert!(matches!(list.try_iter().next(), Some(Err(Error::Fault {
    ///     kind: ErrorKind::InvalidUtf8, ..
    /// }))));
    /// assert!(list.validate().is_err());
    /// # Ok::<(), blubber::Error>(())
    /// ```
    #[inline(always)]
    pub fn try_concat_str(self) -> Result<&'a str> {
        let element = self.view.list_element_layout()?;
        let string_element = match element {
            blubber_core::Layout::Str => true,
            blubber_core::Layout::Flat { checked } => checked.header(0) == 5,
            _ => false,
        };
        if !string_element {
            return Err(ErrorKind::InvalidSchema.into());
        }
        // Construction already admitted the immutable complete header. Four
        // bytes encode either an empty list or one empty string.
        if self.view.bytes().len() == 4 {
            return Str::read_region(
                &self.view.bytes()[4..],
                element,
                blubber_core::raw::fixed_chunk_end(self.view.base(), 4),
            );
        }
        let (bytes, start) = self
            .view
            .relative(blubber_core::concat_read::payload(self.view.bytes()))?;
        // View admission bounds base + the entire region, including this start.
        Str::read_region(bytes, element, self.view.base() + start)
    }

    /// Iterates strings after scanning the packed payload once for UTF-8.
    ///
    /// Setup costs O(payload bytes), even for partial traversal. Use
    /// [`Self::try_iter`] for lazy reads. Invalid aggregate text or a boundary
    /// inside a character uses ordinary per-item conversion, preserving accepted
    /// prefixes and the first error's exact offset. Errors are yielded once.
    ///
    /// ```
    /// use blubber::{List, Schema, Str, View};
    /// let bytes = [2, 0, 0, 0, 1, 0, 0, 0, b'a', b'b'];
    /// let list = View::new(&bytes, *List::<Str>::LAYOUT, 12)?.read::<List<Str>>()?;
    /// assert_eq!(list.try_iter().take(1).collect::<blubber::Result<Vec<_>>>()?, ["a"]);
    /// // Batched setup scans both payload bytes even though only one item is used.
    /// assert_eq!(list.try_iter_batched().take(1).collect::<blubber::Result<Vec<_>>>()?, ["a"]);
    /// # Ok::<(), blubber::Error>(())
    /// ```
    #[inline(always)]
    pub fn try_iter_batched(self) -> TryBatchedListIter<'a> {
        let inner = self.try_iter();
        let text = match &inner.state {
            ListState::Stream(state) => core::str::from_utf8(&state.bytes[state.payload..]).ok(),
            _ => None,
        };
        TryBatchedListIter { inner, text }
    }
}

#[inline(always)]
fn read_le_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

#[inline(always)]
fn compare_u64_be(left: &[u8], right: &[u8], offset: usize) -> Ordering {
    let a = read_le_u64(left, offset);
    let b = read_le_u64(right, offset);
    if a == b {
        Ordering::Equal
    } else {
        a.swap_bytes().cmp(&b.swap_bytes())
    }
}

#[inline(always)]
pub(crate) fn compare_keys_fast(left: &[u8], right: &[u8]) -> Ordering {
    if left.len() == 32 && right.len() == 32 {
        let ord = compare_u64_be(left, right, 0);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = compare_u64_be(left, right, 8);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = compare_u64_be(left, right, 16);
        if ord != Ordering::Equal {
            return ord;
        }
        return compare_u64_be(left, right, 24);
    }
    if left.len() == 8 && right.len() == 8 {
        return compare_u64_be(left, right, 0);
    }
    if left.len() == 4 && right.len() == 4 {
        let a = u32::from_be_bytes([left[0], left[1], left[2], left[3]]);
        let b = u32::from_be_bytes([right[0], right[1], right[2], right[3]]);
        return a.cmp(&b);
    }
    if left.len() == 2 && right.len() == 2 {
        let a = u16::from_be_bytes([left[0], left[1]]);
        let b = u16::from_be_bytes([right[0], right[1]]);
        return a.cmp(&b);
    }
    if left.len() == 1 && right.len() == 1 {
        return left[0].cmp(&right[0]);
    }
    if left.len() == 16 && right.len() == 16 {
        let ord = compare_u64_be(left, right, 0);
        if ord != Ordering::Equal {
            return ord;
        }
        return compare_u64_be(left, right, 8);
    }
    blubber_core::compare_keys(left, right)
}

#[inline(always)]
pub(crate) fn search_key_bytes(
    bytes: &[u8],
    count: usize,
    stride: usize,
    key_size: usize,
    query: &[u8],
) -> Option<u32> {
    let mut lo = 0usize;
    let mut hi = count;
    #[cfg(any(test, blubber_progress_guards))]
    let mut probes = work::SearchProbes::new();
    match key_size {
        32 => {
            let q0 = read_le_u64(query, 0);
            let q1 = read_le_u64(query, 8);
            let q2 = read_le_u64(query, 16);
            let q3 = read_le_u64(query, 24);
            while lo < hi {
                #[cfg(any(test, blubber_progress_guards))]
                probes.step();
                let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
                let start = mid.wrapping_mul(stride);
                let entry = &bytes[start..start.wrapping_add(32)];
                let c0 = read_le_u64(entry, 0);
                if c0 != q0 {
                    if c0.swap_bytes() < q0.swap_bytes() {
                        lo = mid.wrapping_add(1);
                    } else {
                        hi = mid;
                    }
                    continue;
                }
                let c1 = read_le_u64(entry, 8);
                if c1 != q1 {
                    if c1.swap_bytes() < q1.swap_bytes() {
                        lo = mid.wrapping_add(1);
                    } else {
                        hi = mid;
                    }
                    continue;
                }
                let c2 = read_le_u64(entry, 16);
                if c2 != q2 {
                    if c2.swap_bytes() < q2.swap_bytes() {
                        lo = mid.wrapping_add(1);
                    } else {
                        hi = mid;
                    }
                    continue;
                }
                let c3 = read_le_u64(entry, 24);
                if c3 != q3 {
                    if c3.swap_bytes() < q3.swap_bytes() {
                        lo = mid.wrapping_add(1);
                    } else {
                        hi = mid;
                    }
                } else {
                    return Some(mid as u32);
                }
            }
            None
        }
        16 => {
            let q0 = read_le_u64(query, 0);
            let q1 = read_le_u64(query, 8);
            while lo < hi {
                #[cfg(any(test, blubber_progress_guards))]
                probes.step();
                let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
                let start = mid.wrapping_mul(stride);
                let entry = &bytes[start..start.wrapping_add(16)];
                let c0 = read_le_u64(entry, 0);
                if c0 != q0 {
                    if c0.swap_bytes() < q0.swap_bytes() {
                        lo = mid.wrapping_add(1);
                    } else {
                        hi = mid;
                    }
                    continue;
                }
                let c1 = read_le_u64(entry, 8);
                if c1 != q1 {
                    if c1.swap_bytes() < q1.swap_bytes() {
                        lo = mid.wrapping_add(1);
                    } else {
                        hi = mid;
                    }
                } else {
                    return Some(mid as u32);
                }
            }
            None
        }
        8 => {
            let q = u64::from_be_bytes(query[..8].try_into().unwrap());
            while lo < hi {
                #[cfg(any(test, blubber_progress_guards))]
                probes.step();
                let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
                let start = mid.wrapping_mul(stride);
                let c = u64::from_be_bytes(bytes[start..start.wrapping_add(8)].try_into().unwrap());
                if c < q {
                    lo = mid.wrapping_add(1);
                } else if c > q {
                    hi = mid;
                } else {
                    return Some(mid as u32);
                }
            }
            None
        }
        4 => {
            let q = u32::from_be_bytes(query[..4].try_into().unwrap());
            while lo < hi {
                #[cfg(any(test, blubber_progress_guards))]
                probes.step();
                let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
                let start = mid.wrapping_mul(stride);
                let c = u32::from_be_bytes(bytes[start..start.wrapping_add(4)].try_into().unwrap());
                if c < q {
                    lo = mid.wrapping_add(1);
                } else if c > q {
                    hi = mid;
                } else {
                    return Some(mid as u32);
                }
            }
            None
        }
        2 => {
            let q = u16::from_be_bytes([query[0], query[1]]);
            while lo < hi {
                #[cfg(any(test, blubber_progress_guards))]
                probes.step();
                let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
                let start = mid.wrapping_mul(stride);
                let c = u16::from_be_bytes([bytes[start], bytes[start + 1]]);
                if c < q {
                    lo = mid.wrapping_add(1);
                } else if c > q {
                    hi = mid;
                } else {
                    return Some(mid as u32);
                }
            }
            None
        }
        1 => {
            let q = query[0];
            while lo < hi {
                #[cfg(any(test, blubber_progress_guards))]
                probes.step();
                let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
                let start = mid.wrapping_mul(stride);
                let c = bytes[start];
                if c < q {
                    lo = mid.wrapping_add(1);
                } else if c > q {
                    hi = mid;
                } else {
                    return Some(mid as u32);
                }
            }
            None
        }
        _ => {
            while lo < hi {
                #[cfg(any(test, blubber_progress_guards))]
                probes.step();
                let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
                let start = mid.wrapping_mul(stride);
                let candidate = &bytes[start..start.wrapping_add(key_size)];
                match blubber_core::compare_keys(candidate, query) {
                    Ordering::Equal => return Some(mid as u32),
                    Ordering::Less => lo = mid.wrapping_add(1),
                    Ordering::Greater => hi = mid,
                }
            }
            None
        }
    }
}

/// A borrowed sorted map with bounded binary search and checked value selection.
///
/// Reads check only probed keys and selected value boundaries. Call
/// [`Self::validate`] to certify all key domains, uniqueness and ordering.
/// Infallible methods panic on detected corruption.
pub struct MapRef<'a, K: MapKey, V: Schema> {
    view: View<'a>,
    header: MapHeader,
    marker: PhantomData<(K, V)>,
}

impl<K: MapKey, V: Schema> Copy for MapRef<'_, K, V> {}
impl<K: MapKey, V: Schema> Clone for MapRef<'_, K, V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, K: MapKey, V: Schema> IntoIterator for MapRef<'a, K, V> {
    type Item = (K, V::Read<'a>);
    type IntoIter = MapIter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, K: MapKey, V: Schema> MapRef<'a, K, V> {
    /// Checks the count and complete table/payload extent without scanning ends.
    #[doc(hidden)]
    #[inline(always)]
    pub fn from_view(view: View<'a>) -> Result<Self> {
        let header = view.map_header()?;
        Ok(Self {
            view,
            header,
            marker: PhantomData,
        })
    }

    /// Returns the checked entry count without visiting keys or values.
    #[inline(always)]
    pub fn try_len(self) -> Result<usize> {
        Ok(self.header.count as usize)
    }

    /// Returns the count, panicking on a malformed header or extent.
    #[inline(always)]
    pub fn len(self) -> usize {
        self.header.count as usize
    }

    /// Checks whether the map is empty, reporting malformed extents.
    #[inline(always)]
    pub fn try_is_empty(self) -> Result<bool> {
        Ok(self.header.count == 0)
    }

    /// Returns whether the map is empty, panicking on detected corruption.
    #[inline(always)]
    pub fn is_empty(self) -> bool {
        self.header.count == 0
    }

    #[inline(always)]
    fn search(self, header: MapHeader, key: &K) -> Result<Option<u32>> {
        let encoded = crate::codecs::KeyBytes::encode(key);
        let query = encoded.as_slice();
        // Handwritten codecs cannot make an invalid query look like absence.
        if query.len() != K::SIZE as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let unrestricted = const { crate::codecs::is_unrestricted_key::<K>() };
        if !unrestricted {
            return self.search_slow(header, query);
        }
        if header.count == 0 {
            return Ok(None);
        }
        if header.key_width != K::SIZE || header.width != V::FIXED_SIZE {
            return self.search_slow(header, query);
        }
        let stride = const {
            match V::FIXED_SIZE {
                Some(width) => K::SIZE as usize + width as usize,
                None => K::SIZE as usize + 4,
            }
        };
        Ok(search_key_bytes(
            &self.view.bytes()[4..],
            header.count as usize,
            stride,
            K::SIZE as usize,
            query,
        ))
    }

    #[cold]
    #[inline(never)]
    fn search_slow(self, header: MapHeader, query: &[u8]) -> Result<Option<u32>> {
        K::decode_key(query).map_err(|error| match error {
            crate::Error::Fault { kind, .. } => kind.into(),
            error => error,
        })?;
        let mut lo = 0;
        let mut hi = header.count;
        #[cfg(any(test, blubber_progress_guards))]
        let mut probes = work::SearchProbes::new();
        while lo < hi {
            #[cfg(any(test, blubber_progress_guards))]
            probes.step();
            let mid = lo + (hi - lo) / 2;
            let (candidate, base) = header.key(self.view, mid)?;
            K::decode_key(candidate).map_err(|error| error.rebase(base))?;
            match blubber_core::compare_keys(candidate, query) {
                Ordering::Equal => return Ok(Some(mid)),
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
            }
        }
        Ok(None)
    }

    /// Looks up a key, checking probed keys and the found value's exact region.
    ///
    /// Search takes at most 32 probes, including on malformed ordering. Absence
    /// has its ordinary meaning only after ordering has been validated.
    #[inline]
    pub fn try_get(self, key: &K) -> Result<Option<V::Read<'a>>> {
        let header = self.header;
        let Some(index) = self.search(header, key)? else {
            return Ok(None);
        };
        if header.key_width == K::SIZE && header.width == V::FIXED_SIZE {
            let (bytes, base) = match V::FIXED_SIZE {
                Some(width) => header.map_fixed_value(self.view, index, K::SIZE, width),
                None => header.map_indexed_value(self.view, index, K::SIZE)?,
            };
            let layout = if V::__READ_REGION_NEEDS_LAYOUT {
                header.value
            } else {
                *V::LAYOUT
            };
            return V::read_region(bytes, layout, base).map(Some);
        }
        self.read_value_slow(header, index).map(Some)
    }

    #[cold]
    #[inline(never)]
    fn read_value_slow(self, header: MapHeader, index: u32) -> Result<V::Read<'a>> {
        V::read(header.value(self.view, index)?)
    }

    /// Returns a value or absence, panicking on detected corruption.
    #[inline(always)]
    pub fn get(self, key: &K) -> Option<V::Read<'a>> {
        self.try_get(key).expect("invalid Blubber map value")
    }

    /// Checks for a key without decoding its value.
    pub fn try_contains_key(self, key: &K) -> Result<bool> {
        Ok(self.search(self.header, key)?.is_some())
    }

    /// Tests key presence, panicking on detected header or key corruption.
    pub fn contains_key(self, key: &K) -> bool {
        self.try_contains_key(key).expect("invalid Blubber map key")
    }

    #[inline]
    fn read_at(self, index: u32) -> Result<(K, V::Read<'a>)> {
        let header = self.header;
        let (key_bytes, key_base) = header.key(self.view, index)?;
        let key = K::decode_key(key_bytes).map_err(|error| error.rebase(key_base))?;
        let value = if header.key_width == K::SIZE && header.width == V::FIXED_SIZE {
            let (bytes, base) = match V::FIXED_SIZE {
                Some(width) => header.map_fixed_value(self.view, index, K::SIZE, width),
                None => header.map_indexed_value(self.view, index, K::SIZE)?,
            };
            let layout = if V::__READ_REGION_NEEDS_LAYOUT {
                header.value
            } else {
                *V::LAYOUT
            };
            V::read_region(bytes, layout, base)?
        } else {
            self.read_value_slow(header, index)?
        };
        Ok((key, value))
    }

    /// Reads the first entry in wire order without scanning the rest of the map.
    ///
    /// Checks only entry 0's key and value boundaries; call [`Self::validate`]
    /// to certify global key order.
    pub fn try_first_key_value(self) -> Result<Option<(K, V::Read<'a>)>> {
        if self.header.count == 0 {
            return Ok(None);
        }
        self.read_at(0).map(Some)
    }

    /// Returns the first entry or absence, panicking on detected corruption.
    pub fn first_key_value(self) -> Option<(K, V::Read<'a>)> {
        self.try_first_key_value()
            .expect("invalid Blubber map entry")
    }

    /// Reads the last entry in wire order without scanning the rest of the map.
    ///
    /// Checks only the final entry's key and value boundaries; call
    /// [`Self::validate`] to certify global key order.
    pub fn try_last_key_value(self) -> Result<Option<(K, V::Read<'a>)>> {
        match self.header.count.checked_sub(1) {
            Some(last) => self.read_at(last).map(Some),
            None => Ok(None),
        }
    }

    /// Returns the last entry or absence, panicking on detected corruption.
    pub fn last_key_value(self) -> Option<(K, V::Read<'a>)> {
        self.try_last_key_value()
            .expect("invalid Blubber map entry")
    }

    #[inline(always)]
    fn check_query(key: &K, unrestricted: bool) -> Result<K::KeyBytes> {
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

    #[inline]
    fn partition_point(
        self,
        header: MapHeader,
        query: &[u8],
        unrestricted: bool,
        upper: bool,
    ) -> Result<u32> {
        if !unrestricted || header.key_width != K::SIZE || header.width != V::FIXED_SIZE {
            return self.partition_point_slow(header, query, upper);
        }
        let stride = const {
            match V::FIXED_SIZE {
                Some(width) => K::SIZE as usize + width as usize,
                None => K::SIZE as usize + 4,
            }
        };
        let bytes = self.view.bytes();
        let mut lo = 0usize;
        let mut hi = header.count as usize;
        #[cfg(any(test, blubber_progress_guards))]
        let mut probes = work::SearchProbes::new();
        while lo < hi {
            #[cfg(any(test, blubber_progress_guards))]
            probes.step();
            let mid = lo.wrapping_add(hi.wrapping_sub(lo) >> 1);
            let start = 4usize.wrapping_add(mid.wrapping_mul(stride));
            let candidate = &bytes[start..start.wrapping_add(K::SIZE as usize)];
            match compare_keys_fast(candidate, query) {
                Ordering::Less => lo = mid.wrapping_add(1),
                Ordering::Equal if upper => lo = mid.wrapping_add(1),
                Ordering::Equal | Ordering::Greater => hi = mid,
            }
        }
        Ok(lo as u32)
    }

    #[cold]
    #[inline(never)]
    fn partition_point_slow(self, header: MapHeader, query: &[u8], upper: bool) -> Result<u32> {
        let mut lo = 0;
        let mut hi = header.count;
        #[cfg(any(test, blubber_progress_guards))]
        let mut probes = work::SearchProbes::new();
        while lo < hi {
            #[cfg(any(test, blubber_progress_guards))]
            probes.step();
            let mid = lo + (hi - lo) / 2;
            let (candidate, base) = header.key(self.view, mid)?;
            K::decode_key(candidate).map_err(|error| error.rebase(base))?;
            match blubber_core::compare_keys(candidate, query) {
                Ordering::Less => lo = mid + 1,
                Ordering::Equal if upper => lo = mid + 1,
                Ordering::Equal | Ordering::Greater => hi = mid,
            }
        }
        Ok(lo)
    }

    /// Iterates entries whose keys fall within `range`, using bounded binary search.
    ///
    /// Rejects inverted bounds (`start > end`) and excluded equal bounds
    /// `(Excluded(k), Excluded(k))` with [`ErrorKind::InvalidBoundary`]. Probes
    /// check only touched keys; call [`Self::validate`] to certify global key order.
    pub fn try_range<R: core::ops::RangeBounds<K>>(self, range: R) -> Result<TryMapIter<'a, K, V>> {
        let unrestricted = const { crate::codecs::is_unrestricted_key::<K>() };
        let start_bound = match range.start_bound() {
            core::ops::Bound::Unbounded => None,
            core::ops::Bound::Included(key) => Some((Self::check_query(key, unrestricted)?, false)),
            core::ops::Bound::Excluded(key) => Some((Self::check_query(key, unrestricted)?, true)),
        };
        let end_bound = match range.end_bound() {
            core::ops::Bound::Unbounded => None,
            core::ops::Bound::Included(key) => Some((Self::check_query(key, unrestricted)?, true)),
            core::ops::Bound::Excluded(key) => Some((Self::check_query(key, unrestricted)?, false)),
        };
        if let (Some((start_key, start_excl)), Some((end_key, end_incl))) =
            (&start_bound, &end_bound)
        {
            match compare_keys_fast(start_key.as_ref(), end_key.as_ref()) {
                Ordering::Greater => return Err(ErrorKind::InvalidBoundary.into()),
                Ordering::Equal if *start_excl && !*end_incl => {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
                _ => {}
            }
        }
        let header = self.header;
        if header.count == 0 {
            return Ok(TryMapIter {
                state: MapState::Error(None),
                marker: PhantomData,
            });
        }
        let start_idx = match &start_bound {
            None => 0,
            Some((key, upper)) => {
                self.partition_point(header, key.as_ref(), unrestricted, *upper)?
            }
        };
        let end_idx = match &end_bound {
            None => header.count,
            Some((key, upper)) => {
                self.partition_point(header, key.as_ref(), unrestricted, *upper)?
            }
        };
        if start_idx > end_idx {
            return Err(ErrorKind::UnsortedKeys.into());
        }
        if start_idx == end_idx {
            return Ok(TryMapIter {
                state: MapState::Error(None),
                marker: PhantomData,
            });
        }
        self.iter_slice(start_idx, end_idx)
    }

    /// Iterates entries whose keys fall within `range`, panicking on invalid
    /// bounds or detected corruption.
    pub fn range<R: core::ops::RangeBounds<K>>(self, range: R) -> MapIter<'a, K, V> {
        let iter = self.try_range(range).expect("invalid Blubber map range");
        match iter.state {
            MapState::Fixed(fixed) => MapIter {
                state: InfallibleMapState::Fixed(fixed),
                marker: PhantomData,
            },
            other => MapIter {
                state: InfallibleMapState::Other(TryMapIter {
                    state: other,
                    marker: PhantomData,
                }),
                marker: PhantomData,
            },
        }
    }

    fn iter_slice(self, start_idx: u32, end_idx: u32) -> Result<TryMapIter<'a, K, V>> {
        let state = match self.header {
            header
                if header.width == V::FIXED_SIZE
                    && header.width.is_some()
                    && header.key_width == K::SIZE =>
            {
                let stride = K::SIZE as usize + header.width.expect("fixed map width") as usize;
                let start_byte = 4 + start_idx as usize * stride;
                let end_byte = 4 + end_idx as usize * stride;
                MapState::Fixed(FixedMapState {
                    remaining: &self.view.bytes()[start_byte..end_byte],
                    end: blubber_core::raw::fixed_chunk_end(self.view.base(), end_byte),
                    layout: if V::__READ_REGION_NEEDS_LAYOUT {
                        Some(header.value)
                    } else {
                        None
                    },
                })
            }
            header if header.width.is_none() && header.key_width == K::SIZE => {
                let bytes = self.view.bytes();
                let payload = header.payload as usize;
                let stride = K::SIZE as usize + 4;
                let key_at = 4 + start_idx as usize * stride;
                let previous = if start_idx == 0 {
                    0
                } else {
                    let prev_end_at = key_at - 4;
                    let start = blubber_core::raw::indexed_read_word(bytes, prev_end_at) as usize;
                    if start > bytes.len() - payload {
                        return Err(crate::Error::new(
                            ErrorKind::InvalidBoundary,
                            prev_end_at as u32,
                        )
                        .rebase(self.view.base()));
                    }
                    start
                };
                MapState::Stream(StreamMapState {
                    bytes,
                    base: self.view.base(),
                    layout: header.value,
                    payload,
                    key_at,
                    next: start_idx,
                    back: end_idx,
                    previous,
                })
            }
            mut header => {
                header.count = end_idx;
                MapState::Indexed {
                    view: self.view,
                    header,
                    next: start_idx,
                }
            }
        };
        Ok(TryMapIter {
            state,
            marker: PhantomData,
        })
    }

    /// Iterates copied keys and borrowed/copied values, stopping after one error.
    ///
    /// Variable values retain checked directory and payload coordinates. Keys
    /// still use their codec, and the final stored end must consume the payload.
    /// Variable directories with matching key widths call `Schema::read_region`
    /// once per visited value.
    #[inline(always)]
    pub fn try_iter(self) -> TryMapIter<'a, K, V> {
        if self.view.bytes().len() == 4 {
            return TryMapIter {
                state: MapState::Error(None),
                marker: PhantomData,
            };
        }
        let state = match self.header {
            header
                if header.width == V::FIXED_SIZE
                    && header.width.is_some()
                    && header.key_width == K::SIZE =>
            {
                MapState::Fixed(FixedMapState {
                    remaining: &self.view.bytes()[4..],
                    end: blubber_core::raw::fixed_chunk_end(
                        self.view.base(),
                        self.view.bytes().len(),
                    ),
                    layout: if V::__READ_REGION_NEEDS_LAYOUT {
                        Some(header.value)
                    } else {
                        None
                    },
                })
            }
            header if header.width.is_none() && header.key_width == K::SIZE => {
                MapState::Stream(StreamMapState {
                    bytes: self.view.bytes(),
                    base: self.view.base(),
                    layout: header.value,
                    payload: header.payload as usize,
                    key_at: 4,
                    next: 0,
                    back: header.count,
                    previous: 0,
                })
            }
            header => MapState::Indexed {
                view: self.view,
                header,
                next: 0,
            },
        };
        TryMapIter {
            state,
            marker: PhantomData,
        }
    }

    /// Iterates entries, panicking on the first detected corruption.
    ///
    /// Uses the same streamed variable-value selection as [`Self::try_iter`].
    #[inline(always)]
    pub fn iter(self) -> MapIter<'a, K, V> {
        if V::FIXED_SIZE.is_none() {
            return MapIter {
                state: InfallibleMapState::Other(self.try_iter()),
                marker: PhantomData,
            };
        }
        if self.view.bytes().len() == 4 && V::FIXED_SIZE.is_some() {
            return MapIter {
                state: InfallibleMapState::Fixed(FixedMapState {
                    remaining: &[],
                    end: self.view.base(),
                    layout: None,
                }),
                marker: PhantomData,
            };
        }
        let header = self.header;
        if header.width.is_some() && header.width == V::FIXED_SIZE && header.key_width == K::SIZE {
            return MapIter {
                state: InfallibleMapState::Fixed(FixedMapState {
                    remaining: &self.view.bytes()[4..],
                    end: blubber_core::raw::fixed_chunk_end(
                        self.view.base(),
                        self.view.bytes().len(),
                    ),
                    layout: if V::__READ_REGION_NEEDS_LAYOUT {
                        Some(header.value)
                    } else {
                        None
                    },
                }),
                marker: PhantomData,
            };
        }
        self.iter_other()
    }

    #[inline(never)]
    fn iter_other(self) -> MapIter<'a, K, V> {
        MapIter {
            state: InfallibleMapState::Other(self.try_iter()),
            marker: PhantomData,
        }
    }

    /// Certifies all keys, directory ends and recursively encoded values.
    pub fn validate(self) -> Result<()> {
        self.view.validate()
    }

    /// Iterates decoded keys in physical entry order without decoding values.
    #[inline(always)]
    pub fn try_keys(self) -> TryMapKeys<'a, K> {
        let header = self.header;
        if header.key_width != K::SIZE {
            return TryMapKeys {
                bytes: &[],
                base: 0,
                stride: 1,
                next: 0,
                back: 0,
                error: Some(ErrorKind::InvalidSchema.into()),
                marker: PhantomData,
            };
        }
        TryMapKeys {
            bytes: self.view.bytes(),
            base: self.view.base(),
            stride: header.stride as usize,
            next: 0,
            back: header.count,
            error: None,
            marker: PhantomData,
        }
    }

    /// Iterates decoded keys in physical entry order, panicking on detected corruption.
    #[inline(always)]
    pub fn keys(self) -> MapKeys<'a, K> {
        MapKeys {
            inner: self.try_keys(),
        }
    }
}

/// A cloneable, fused iterator over map keys without decoding values.
#[derive(Clone)]
pub struct TryMapKeys<'a, K: MapKey> {
    bytes: &'a [u8],
    base: u32,
    stride: usize,
    next: u32,
    back: u32,
    error: Option<crate::Error>,
    marker: PhantomData<K>,
}

impl<K: MapKey> Iterator for TryMapKeys<'_, K> {
    type Item = Result<K>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(error) = self.error.take() {
            return Some(Err(error));
        }
        if self.next == self.back {
            return None;
        }
        let idx = self.next as usize;
        self.next = self.next.wrapping_add(1);
        let at = 4usize.wrapping_add(idx.wrapping_mul(self.stride));
        let key_bytes = &self.bytes[at..at.wrapping_add(K::SIZE as usize)];
        Some(
            K::decode_key(key_bytes)
                .map_err(|error| error.rebase(self.base.wrapping_add(at as u32))),
        )
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = (self.back - self.next) as usize + usize::from(self.error.is_some());
        (remaining, Some(remaining))
    }

    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        if let Some(error) = self.error.take() {
            return (n == 0).then_some(Err(error));
        }
        let remaining = (self.back - self.next) as usize;
        if n >= remaining {
            self.next = self.back;
            return None;
        }
        self.next += n as u32;
        self.next()
    }
}

impl<K: MapKey> DoubleEndedIterator for TryMapKeys<'_, K> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<Self::Item> {
        if let Some(error) = self.error.take() {
            return Some(Err(error));
        }
        if self.next == self.back {
            return None;
        }
        self.back = self.back.wrapping_sub(1);
        let idx = self.back as usize;
        let at = 4usize.wrapping_add(idx.wrapping_mul(self.stride));
        let key_bytes = &self.bytes[at..at.wrapping_add(K::SIZE as usize)];
        Some(
            K::decode_key(key_bytes)
                .map_err(|error| error.rebase(self.base.wrapping_add(at as u32))),
        )
    }

    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        if let Some(error) = self.error.take() {
            return (n == 0).then_some(Err(error));
        }
        let remaining = (self.back - self.next) as usize;
        if n >= remaining {
            self.next = self.back;
            return None;
        }
        self.back -= n as u32;
        self.next_back()
    }
}

impl<K: MapKey> ExactSizeIterator for TryMapKeys<'_, K> {}
impl<K: MapKey> FusedIterator for TryMapKeys<'_, K> {}

/// A cloneable, fused map key iterator that panics on detected corruption.
#[derive(Clone)]
pub struct MapKeys<'a, K: MapKey> {
    inner: TryMapKeys<'a, K>,
}

impl<K: MapKey> Iterator for MapKeys<'_, K> {
    type Item = K;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        self.inner
            .next()
            .map(|r| r.unwrap_or_else(|error| invalid_map_entry(error)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }

    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        self.inner
            .nth(n)
            .map(|r| r.unwrap_or_else(|error| invalid_map_entry(error)))
    }
}

impl<K: MapKey> DoubleEndedIterator for MapKeys<'_, K> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<Self::Item> {
        self.inner
            .next_back()
            .map(|r| r.unwrap_or_else(|error| invalid_map_entry(error)))
    }

    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        self.inner
            .nth_back(n)
            .map(|r| r.unwrap_or_else(|error| invalid_map_entry(error)))
    }
}

impl<K: MapKey> ExactSizeIterator for MapKeys<'_, K> {}
impl<K: MapKey> FusedIterator for MapKeys<'_, K> {}

#[cfg(feature = "alloc")]
impl<K: MapKey, V: OwnedSchema> MapRef<'_, K, V> {
    /// Returns canonical sorted owned entries using fallible allocation.
    pub fn to_owned(&self) -> Result<<Map<K, V> as OwnedSchema>::Owned> {
        Map::<K, V>::decode_owned(self.view)
    }
}

impl<'a, K: MapKey, V: Fixed + Schema> MapRef<'a, K, V> {
    /// Iterates copied fixed values in physical slot order without decoding keys.
    ///
    /// Reuses the reader's checked geometry and checks matching key/value widths
    /// during setup. A setup fault is yielded once. Each subsequent item checks only
    /// that value's domain, rebasing codec faults to its account-relative offset.
    /// The slot is consumed before decoding, including if the codec unwinds.
    /// A value fault consumes its slot; later slots remain readable. Exhaustion
    /// is fused, and cloning retains the same immutable bytes and position.
    ///
    /// Iteration uses no allocation. Call [`Self::validate`] to check key
    /// domains, ordering and uniqueness. [`Self::try_iter`] decodes each key
    /// before its value and stops after its first error.
    ///
    /// ```
    /// use blubber::{Error, ErrorKind, Map, Schema, View};
    /// let bytes = [3, 0, 0, 0, 1, 1, 2, 2, 3, 0];
    /// let map = View::new(&bytes, *<Map<u8, bool> as Schema>::LAYOUT, 20)?
    ///     .read::<Map<u8, bool>>()?;
    /// let mut values = map.try_values();
    /// assert_eq!(values.next().transpose()?, Some(true));
    /// assert!(matches!(values.next(), Some(Err(Error::Fault {
    ///     kind: ErrorKind::InvalidBool, offset: 27, ..
    /// }))));
    /// assert_eq!(values.next().transpose()?, Some(false));
    /// assert!(values.next().is_none());
    /// let mut entries = map.try_iter();
    /// assert!(entries.next().is_some_and(|item| item.is_ok()));
    /// assert!(entries.next().is_some_and(|item| item.is_err()));
    /// assert!(entries.next().is_none()); // Ordinary iteration stops at the error.
    /// # Ok::<(), blubber::Error>(())
    /// ```
    #[inline(always)]
    pub fn try_values(self) -> TryMapValues<'a, K, V> {
        // from_view admitted the complete header; the immutable loan retains it.
        let matches = self.header.key_width == K::SIZE && self.header.width == Some(V::SIZE);
        match matches {
            true => TryMapValues {
                remaining: &self.view.bytes()[4..],
                end: blubber_core::raw::fixed_chunk_end(self.view.base(), self.view.bytes().len()),
                error: None,
                marker: PhantomData,
            },
            false => TryMapValues {
                remaining: &[],
                end: 0,
                error: Some(ErrorKind::InvalidSchema.into()),
                marker: PhantomData,
            },
        }
    }

    /// Iterates copied fixed values without decoding keys, panicking on detected corruption.
    #[inline(always)]
    pub fn values(self) -> MapValues<'a, K, V> {
        MapValues {
            inner: self.try_values(),
        }
    }
}

/// A cloneable, fused iterator over fixed map values that panics on corruption.
#[derive(Clone)]
pub struct MapValues<'a, K: MapKey, V: Fixed> {
    inner: TryMapValues<'a, K, V>,
}

impl<K: MapKey, V: Fixed> Iterator for MapValues<'_, K, V> {
    type Item = V;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        self.inner
            .next()
            .map(|r| r.unwrap_or_else(|error| invalid_map_entry(error)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }

    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        self.inner
            .nth(n)
            .map(|r| r.unwrap_or_else(|error| invalid_map_entry(error)))
    }

    #[inline(always)]
    fn fold<B, F>(mut self, mut accumulator: B, mut f: F) -> B
    where
        F: FnMut(B, Self::Item) -> B,
    {
        if let Some(error) = self.inner.error.take() {
            invalid_map_entry(error);
        }
        let key_size = K::SIZE as usize;
        let stride = key_size.saturating_add(V::SIZE as usize).max(1);
        let mut remaining = self.inner.remaining;
        let end = self.inner.end;
        while let Some((entry, tail)) = blubber_core::raw::split_fixed_chunk(remaining, stride) {
            let value = &entry[key_size..];
            let item = V::__decode_region(value).unwrap_or_else(|error| {
                let base =
                    blubber_core::raw::fixed_chunk_base(end, remaining.len()).wrapping_add(K::SIZE);
                invalid_map_entry(error.rebase(base))
            });
            accumulator = f(accumulator, item);
            remaining = tail;
        }
        accumulator
    }
}

impl<K: MapKey, V: Fixed> DoubleEndedIterator for MapValues<'_, K, V> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<Self::Item> {
        self.inner
            .next_back()
            .map(|r| r.unwrap_or_else(|error| invalid_map_entry(error)))
    }

    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        self.inner
            .nth_back(n)
            .map(|r| r.unwrap_or_else(|error| invalid_map_entry(error)))
    }
}

impl<K: MapKey, V: Fixed> ExactSizeIterator for MapValues<'_, K, V> {}
impl<K: MapKey, V: Fixed> FusedIterator for MapValues<'_, K, V> {}

/// A cloneable, fused iterator over fixed map values, with one result per slot.
///
/// Setup errors appear once. Value errors retain their exact absolute offsets
/// and iteration continues at the following slot. Keys are never formed; see
/// [`MapRef::try_values`] for the admission and validation contract.
#[derive(Clone)]
pub struct TryMapValues<'a, K: MapKey, V: Fixed> {
    remaining: &'a [u8],
    end: u32,
    error: Option<crate::Error>,
    marker: PhantomData<(K, V)>,
}

impl<K: MapKey, V: Fixed> Iterator for TryMapValues<'_, K, V> {
    type Item = Result<V>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(error) = self.error.take() {
            return Some(Err(error));
        }
        let stride = (K::SIZE as usize).saturating_add(V::SIZE as usize).max(1);
        let (entry, tail) = blubber_core::raw::split_fixed_chunk(self.remaining, stride)?;
        self.remaining = tail;
        let value = blubber_core::map_values::region(entry, K::SIZE as usize);
        Some(V::__decode_region(value).map_err(|error| {
            let base = self.end - self.remaining.len() as u32 - V::SIZE;
            error.rebase(base)
        }))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let stride = (K::SIZE as usize).saturating_add(V::SIZE as usize).max(1);
        let remaining = self.remaining.len() / stride + usize::from(self.error.is_some());
        (remaining, Some(remaining))
    }

    /// Skips `n` slots in O(1) time without decoding skipped values, then yields the next.
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        if let Some(error) = self.error.take() {
            return (n == 0).then_some(Err(error));
        }
        let stride = (K::SIZE as usize).saturating_add(V::SIZE as usize).max(1);
        let Some(skip) = n.checked_mul(stride) else {
            self.remaining = &[];
            return None;
        };
        if skip >= self.remaining.len() {
            self.remaining = &[];
            return None;
        }
        self.remaining = &self.remaining[skip..];
        self.next()
    }
}

impl<K: MapKey, V: Fixed> DoubleEndedIterator for TryMapValues<'_, K, V> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<Self::Item> {
        if let Some(error) = self.error.take() {
            return Some(Err(error));
        }
        let stride = (K::SIZE as usize).saturating_add(V::SIZE as usize).max(1);
        if self.remaining.len() < stride {
            return None;
        }
        let split = self.remaining.len() - stride;
        let (head, entry) = self.remaining.split_at(split);
        let value_base = self.end - V::SIZE;
        self.remaining = head;
        self.end -= stride as u32;
        let value = blubber_core::map_values::region(entry, K::SIZE as usize);
        Some(V::__decode_region(value).map_err(|error| error.rebase(value_base)))
    }

    /// Skips `n` trailing slots in O(1) time without decoding skipped values, then yields the next from the back.
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        if let Some(error) = self.error.take() {
            return (n == 0).then_some(Err(error));
        }
        let stride = (K::SIZE as usize).saturating_add(V::SIZE as usize).max(1);
        let Some(skip) = n.checked_mul(stride) else {
            self.remaining = &[];
            return None;
        };
        if skip >= self.remaining.len() {
            self.remaining = &[];
            return None;
        }
        let keep = self.remaining.len() - skip;
        self.remaining = &self.remaining[..keep];
        self.end -= skip as u32;
        self.next_back()
    }
}

impl<K: MapKey, V: Fixed> ExactSizeIterator for TryMapValues<'_, K, V> {}
impl<K: MapKey, V: Fixed> FusedIterator for TryMapValues<'_, K, V> {}

impl<'a, K: MapKey> MapRef<'a, K, Str> {
    /// Iterates copied keys and strings after one packed-payload UTF-8 scan.
    ///
    /// Setup costs O(payload bytes), even for `take(1)`. Use [`Self::try_iter`]
    /// to read only part of the map. Both iterators check keys and item ends in
    /// the same order and stop at the same first error. Invalid aggregate text
    /// or an end inside a character triggers per-item UTF-8 conversion.
    /// Call [`Self::validate`] to check ordering and uniqueness.
    ///
    /// ```
    /// use blubber::{Map, Schema, Str, View};
    /// // Two keys/end words followed by the packed "ab" payload.
    /// let bytes = [2, 0, 0, 0, 1, 1, 0, 0, 0, 2, 2, 0, 0, 0, b'a', b'b'];
    /// let map = View::new(&bytes, *Map::<u8, Str>::LAYOUT, 12)?
    ///     .read::<Map<u8, Str>>()?;
    /// assert_eq!(map.try_iter().take(1).collect::<blubber::Result<Vec<_>>>()?, [(1, "a")]);
    /// // Batched setup visits "b" too, although only the first pair is returned.
    /// assert_eq!(map.try_iter_batched().take(1).collect::<blubber::Result<Vec<_>>>()?, [(1, "a")]);
    /// # Ok::<(), blubber::Error>(())
    /// ```
    #[inline(always)]
    pub fn try_iter_batched(self) -> TryBatchedMapIter<'a, K> {
        let inner = self.try_iter();
        let text = match &inner.state {
            MapState::Stream(state) => core::str::from_utf8(&state.bytes[state.payload..]).ok(),
            _ => None,
        };
        TryBatchedMapIter { inner, text }
    }
}

// Safe string APIs stay in typed glue. The byte-level batch/ordinary relation
// is proved in blubber_core::batched_read; Kani checks this SDK bridge directly.
#[inline(always)]
fn batched_text<'a>(
    text: Option<&'a str>,
    prior: usize,
    chunk: &'a [u8],
    base: u32,
) -> Result<&'a str> {
    let end = blubber_core::raw::indexed_coordinate(prior, 1, chunk.len());
    if let Some(text) = text {
        if let Some(value) = text.get(prior..end) {
            return Ok(value);
        }
    }
    batched_text_fallback(chunk, base)
}

#[cold]
#[inline(never)]
fn batched_text_fallback(chunk: &[u8], base: u32) -> Result<&str> {
    Str::read_region(chunk, *Str::LAYOUT, base)
}

#[cfg(kani)]
#[path = "readers_kani.rs"]
mod kani_support;
#[cfg(kani)]
#[doc(hidden)]
pub use kani_support::{kani_batched_list_state, kani_batched_map_state, kani_batched_text};

/// A cloneable, fused batched string-list iterator.
///
/// Items borrow the original immutable frame and can outlive this iterator.
/// Size hints and error ordering match [`TryListIter`].
#[derive(Clone)]
pub struct TryBatchedListIter<'a> {
    inner: TryListIter<'a, Str>,
    text: Option<&'a str>,
}

impl<'a> Iterator for TryBatchedListIter<'a> {
    type Item = Result<&'a str>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        let ListState::Stream(state) = &mut self.inner.state else {
            return self.inner.next();
        };
        if state.next == state.back {
            return None;
        }
        let index = state.next;
        let result = match blubber_core::list_read::region(
            state.bytes,
            state.payload,
            state.next as usize,
            state.payload >> 2,
            state.previous,
        ) {
            Ok((chunk, start)) => {
                let base = blubber_core::raw::fixed_chunk_end(state.base, start as usize);
                let result = batched_text(self.text, state.previous, chunk, base);
                state.previous =
                    blubber_core::raw::indexed_coordinate(state.previous, 1, chunk.len());
                result
            }
            Err(error) => Err(error.rebase(state.base)),
        };
        state.next = state.next.wrapping_add(1);
        debug_assert!(state.next > index, "batch list iterator must advance");
        if result.is_err() {
            state.next = state.back;
        }
        Some(result)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl FusedIterator for TryBatchedListIter<'_> {}

/// A cloneable, fused batched string-map iterator.
///
/// Keys are copied and strings borrow the immutable source frame. Size hints
/// and key/boundary/value error ordering match [`TryMapIter`].
pub struct TryBatchedMapIter<'a, K: MapKey> {
    inner: TryMapIter<'a, K, Str>,
    text: Option<&'a str>,
}

impl<K: MapKey> Clone for TryBatchedMapIter<'_, K> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            text: self.text,
        }
    }
}

impl<'a, K: MapKey> TryBatchedMapIter<'a, K> {
    #[cfg(feature = "alloc")]
    #[inline(always)]
    pub(crate) fn next_value(&mut self) -> Option<Result<&'a str>> {
        self.next_mapped(|_, value| value)
    }

    #[inline(always)]
    fn next_mapped<R>(&mut self, map_kv: impl FnOnce(K, &'a str) -> R) -> Option<Result<R>> {
        let MapState::Stream(state) = &mut self.inner.state else {
            return self
                .inner
                .next()
                .map(|item| item.map(|(key, value)| map_kv(key, value)));
        };
        if state.next == state.back {
            return None;
        }
        let next = state.next.wrapping_add(1);
        let key_bytes =
            blubber_core::map_read::key(state.bytes, state.payload, state.key_at, K::SIZE as usize);
        let key_base = blubber_core::raw::fixed_chunk_end(state.base, state.key_at);
        let key = match K::decode_key(key_bytes) {
            Ok(key) => key,
            Err(error) => {
                state.next = state.back;
                return Some(Err(error.rebase(key_base)));
            }
        };
        let end_at = blubber_core::raw::indexed_coordinate(state.key_at, 1, K::SIZE as usize);
        let next_key_at = blubber_core::raw::indexed_coordinate(end_at, 1, 4);
        let (chunk, start) = match blubber_core::map_read::region(
            state.bytes,
            state.payload,
            end_at,
            next_key_at == state.payload,
            state.previous,
        ) {
            Ok(region) => region,
            Err(error) => {
                state.next = state.back;
                return Some(Err(error.rebase(state.base)));
            }
        };
        let base = blubber_core::raw::fixed_chunk_end(state.base, start as usize);
        let value = match batched_text(self.text, state.previous, chunk, base) {
            Ok(value) => value,
            Err(error) => {
                state.next = state.back;
                return Some(Err(error));
            }
        };
        state.previous = blubber_core::raw::indexed_coordinate(state.previous, 1, chunk.len());
        state.key_at = next_key_at;
        debug_assert!(next > state.next, "batch map iterator must advance");
        state.next = next;
        Some(Ok(map_kv(key, value)))
    }
}

impl<'a, K: MapKey> Iterator for TryBatchedMapIter<'a, K> {
    type Item = Result<(K, &'a str)>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        self.next_mapped(|key, value| (key, value))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<K: MapKey> FusedIterator for TryBatchedMapIter<'_, K> {}

/// A cloneable, fused list iterator that reports corruption exactly once.
///
/// Its upper size hint is the remaining slot count. The lower bound is one for
/// nonempty state because an error can exhaust the iterator early.
pub struct TryListIter<'a, T: Schema> {
    state: ListState<'a>,
    marker: PhantomData<T>,
}

#[derive(Clone)]
enum ListState<'a> {
    Fixed(FixedListState<'a>),
    Stream(StreamListState<'a>),
    Indexed {
        view: View<'a>,
        header: ListHeader,
        next: u32,
    },
    Error(Option<crate::Error>),
}

#[derive(Clone)]
struct StreamListState<'a> {
    bytes: &'a [u8],
    base: u32,
    layout: blubber_core::Layout,
    payload: usize,
    next: u32,
    back: u32,
    previous: usize,
}

impl<'a> StreamListState<'a> {
    #[inline(always)]
    fn next_with<T: Schema, R>(&mut self, f: impl FnOnce(Result<T::Read<'a>>) -> R) -> Option<R> {
        if self.next == self.back {
            return None;
        }
        let index = self.next;
        let error = match blubber_core::list_read::region(
            self.bytes,
            self.payload,
            index as usize,
            self.payload >> 2,
            self.previous,
        ) {
            Ok((chunk, start)) => {
                let base = blubber_core::raw::fixed_chunk_end(self.base, start as usize);
                let next_previous =
                    blubber_core::raw::indexed_coordinate(self.previous, 1, chunk.len());
                match T::read_region(chunk, self.layout, base) {
                    Ok(value) => {
                        // Keep the selected region intact if a custom decoder unwinds.
                        self.previous = next_previous;
                        self.next += 1;
                        debug_assert!(self.next > index, "list iterator must advance");
                        return Some(f(Ok(value)));
                    }
                    Err(error) => error,
                }
            }
            Err(error) => error.rebase(self.base),
        };
        self.next = self.back;
        Some(f(Err(error)))
    }

    #[inline(always)]
    fn next_back<T: Schema>(&mut self) -> Option<Result<T::Read<'a>>> {
        if self.next == self.back {
            return None;
        }
        let index = self.back - 1;
        let prior = if index == 0 {
            0
        } else {
            let prev_at = 4 + (index as usize - 1) * 4;
            let start = blubber_core::raw::indexed_read_word(self.bytes, prev_at) as usize;
            if start > self.bytes.len() - self.payload {
                self.next = self.back;
                return Some(Err(crate::Error::new(
                    ErrorKind::InvalidBoundary,
                    prev_at as u32,
                )
                .rebase(self.base)));
            }
            start
        };
        let selected = blubber_core::list_read::region(
            self.bytes,
            self.payload,
            index as usize,
            self.payload >> 2,
            prior,
        );
        let result = match selected {
            Ok((chunk, start)) => {
                let base = blubber_core::raw::fixed_chunk_end(self.base, start as usize);
                T::read_region(chunk, self.layout, base)
            }
            Err(error) => Err(error.rebase(self.base)),
        };
        self.back = index;
        if result.is_err() {
            self.next = self.back;
        }
        Some(result)
    }

    fn nth<T: Schema>(&mut self, n: usize) -> Option<Result<T::Read<'a>>> {
        let remaining = (self.back - self.next) as usize;
        if n >= remaining {
            self.next = self.back;
            return None;
        }
        if n > 0 {
            self.next += n as u32;
            let prev_at = 4 + (self.next as usize - 1) * 4;
            let start = blubber_core::raw::indexed_read_word(self.bytes, prev_at) as usize;
            if start > self.bytes.len() - self.payload {
                self.next = self.back;
                return Some(Err(crate::Error::new(
                    ErrorKind::InvalidBoundary,
                    prev_at as u32,
                )
                .rebase(self.base)));
            }
            self.previous = start;
        }
        self.next_with::<T, _>(|r| r)
    }

    fn nth_back<T: Schema>(&mut self, n: usize) -> Option<Result<T::Read<'a>>> {
        let remaining = (self.back - self.next) as usize;
        if n >= remaining {
            self.next = self.back;
            return None;
        }
        self.back -= n as u32;
        self.next_back::<T>()
    }
}

#[derive(Clone)]
struct FixedListState<'a> {
    remaining: &'a [u8],
    end: u32,
    layout: Option<blubber_core::Layout>,
}

impl<'a> FixedListState<'a> {
    #[inline(always)]
    fn next_with<T: Schema, R>(&mut self, f: impl FnOnce(Result<T::Read<'a>>) -> R) -> Option<R> {
        let width = T::FIXED_SIZE.expect("fixed chunk schema") as usize;
        let (chunk, tail) = blubber_core::raw::split_fixed_chunk(self.remaining, width)?;
        let base = blubber_core::raw::fixed_chunk_base(self.end, self.remaining.len());
        let layout = if T::__READ_REGION_NEEDS_LAYOUT {
            self.layout.expect("checked fixed descriptor")
        } else {
            *T::LAYOUT
        };
        let result = T::read_region(chunk, layout, base);
        self.remaining = tail;
        if result.is_err() {
            self.remaining = &[];
        }
        Some(f(result))
    }

    #[inline(always)]
    fn next_back_with<T: Schema, R>(
        &mut self,
        f: impl FnOnce(Result<T::Read<'a>>) -> R,
    ) -> Option<R> {
        let width = T::FIXED_SIZE.expect("fixed chunk schema") as usize;
        if self.remaining.len() < width {
            return None;
        }
        let split = self.remaining.len() - width;
        let (head, chunk) = self.remaining.split_at(split);
        let base = self.end - width as u32;
        let layout = if T::__READ_REGION_NEEDS_LAYOUT {
            self.layout.expect("checked fixed descriptor")
        } else {
            *T::LAYOUT
        };
        let result = T::read_region(chunk, layout, base);
        self.remaining = head;
        self.end = base;
        if result.is_err() {
            self.remaining = &[];
        }
        Some(f(result))
    }

    fn nth_with<T: Schema, R>(
        &mut self,
        n: usize,
        f: impl FnOnce(Result<T::Read<'a>>) -> R,
    ) -> Option<R> {
        let width = T::FIXED_SIZE.expect("fixed chunk schema") as usize;
        let Some(skip) = n.checked_mul(width) else {
            self.remaining = &[];
            return None;
        };
        if skip >= self.remaining.len() {
            self.remaining = &[];
            return None;
        }
        self.remaining = &self.remaining[skip..];
        self.next_with::<T, R>(f)
    }

    fn nth_back_with<T: Schema, R>(
        &mut self,
        n: usize,
        f: impl FnOnce(Result<T::Read<'a>>) -> R,
    ) -> Option<R> {
        let width = T::FIXED_SIZE.expect("fixed chunk schema") as usize;
        let Some(skip) = n.checked_mul(width) else {
            self.remaining = &[];
            return None;
        };
        if skip >= self.remaining.len() {
            self.remaining = &[];
            return None;
        }
        let keep = self.remaining.len() - skip;
        self.remaining = &self.remaining[..keep];
        self.end -= skip as u32;
        self.next_back_with::<T, R>(f)
    }
}

impl<T: Schema> Clone for TryListIter<'_, T> {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
            marker: PhantomData,
        }
    }
}

impl<'a, T: Schema> TryListIter<'a, T> {
    #[inline(always)]
    fn next_with<R>(&mut self, f: impl FnOnce(Result<T::Read<'a>>) -> R) -> Option<R> {
        let result = match &mut self.state {
            ListState::Fixed(state) => return state.next_with::<T, R>(f),
            ListState::Stream(state) => return state.next_with::<T, R>(f),
            ListState::Indexed { view, header, next } => {
                if *next == header.count {
                    return None;
                }
                // Foreign fixed descriptors retain ordinary point selection.
                let result = header.element(*view, *next).and_then(T::read);
                *next += 1;
                if result.is_err() {
                    *next = header.count;
                }
                result
            }
            ListState::Error(error) => return error.take().map(|error| f(Err(error))),
        };
        Some(f(result))
    }

    #[inline(always)]
    fn next_back_with<R>(&mut self, f: impl FnOnce(Result<T::Read<'a>>) -> R) -> Option<R> {
        let result = match &mut self.state {
            ListState::Fixed(state) => return state.next_back_with::<T, R>(f),
            ListState::Stream(state) => return state.next_back::<T>().map(f),
            ListState::Indexed { view, header, next } => {
                if *next == header.count {
                    return None;
                }
                let index = header.count - 1;
                let result = header.element(*view, index).and_then(T::read);
                header.count = index;
                if result.is_err() {
                    *next = header.count;
                }
                result
            }
            ListState::Error(error) => return error.take().map(|error| f(Err(error))),
        };
        Some(f(result))
    }

    fn nth_with<R>(&mut self, n: usize, f: impl FnOnce(Result<T::Read<'a>>) -> R) -> Option<R> {
        match &mut self.state {
            ListState::Fixed(state) => state.nth_with::<T, R>(n, f),
            ListState::Stream(state) => state.nth::<T>(n).map(f),
            ListState::Indexed { header, next, .. } => {
                let remaining = (header.count - *next) as usize;
                if n >= remaining {
                    *next = header.count;
                    return None;
                }
                *next += n as u32;
                self.next_with(f)
            }
            ListState::Error(error) => {
                let err = error.take();
                (n == 0).then_some(err).flatten().map(|e| f(Err(e)))
            }
        }
    }

    fn nth_back_with<R>(
        &mut self,
        n: usize,
        f: impl FnOnce(Result<T::Read<'a>>) -> R,
    ) -> Option<R> {
        match &mut self.state {
            ListState::Fixed(state) => state.nth_back_with::<T, R>(n, f),
            ListState::Stream(state) => state.nth_back::<T>(n).map(f),
            ListState::Indexed { header, next, .. } => {
                let remaining = (header.count - *next) as usize;
                if n >= remaining {
                    *next = header.count;
                    return None;
                }
                header.count -= n as u32;
                self.next_back_with(f)
            }
            ListState::Error(error) => {
                let err = error.take();
                (n == 0).then_some(err).flatten().map(|e| f(Err(e)))
            }
        }
    }
}

impl<'a, T: Schema> Iterator for TryListIter<'a, T> {
    type Item = Result<T::Read<'a>>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::list_remaining(&self.state);
        let result = self.next_with(|result| result);
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(before, work::list_remaining(&self.state), result.is_some());
        result
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = match &self.state {
            ListState::Fixed(state) => {
                state.remaining.len() / T::FIXED_SIZE.expect("fixed chunk schema") as usize
            }
            ListState::Indexed { header, next, .. } => (header.count - next) as usize,
            ListState::Stream(state) => (state.back - state.next) as usize,
            ListState::Error(error) => usize::from(error.is_some()),
        };
        (usize::from(remaining > 0), Some(remaining))
    }

    /// Skips `n` elements in O(1) time without decoding or validating skipped items, then yields the next.
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::list_remaining(&self.state);
        let result = self.nth_with(n, |result| result);
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(before, work::list_remaining(&self.state), result.is_some());
        result
    }
}

impl<'a, T: Schema> DoubleEndedIterator for TryListIter<'a, T> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::list_remaining(&self.state);
        let result = self.next_back_with(|result| result);
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(before, work::list_remaining(&self.state), result.is_some());
        result
    }

    /// Skips `n` trailing elements in O(1) time without decoding or validating skipped items, then yields the next from the back.
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::list_remaining(&self.state);
        let result = self.nth_back_with(n, |result| result);
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(before, work::list_remaining(&self.state), result.is_some());
        result
    }
}
impl<T: Schema> FusedIterator for TryListIter<'_, T> {}

/// A cloneable, fused list iterator that panics on detected corruption.
///
/// It retains only a shared borrow of the bytes; items can outlive the iterator.
/// Fixed lists retain compact chunk state for both stepping and folds.
pub struct ListIter<'a, T: Schema> {
    state: InfallibleListState<'a, T>,
}
enum InfallibleListState<'a, T: Schema> {
    Fixed(FixedListState<'a>),
    Other(TryListIter<'a, T>),
}
impl<T: Schema> Clone for ListIter<'_, T> {
    fn clone(&self) -> Self {
        Self {
            state: match &self.state {
                InfallibleListState::Fixed(fixed) => InfallibleListState::Fixed(fixed.clone()),
                InfallibleListState::Other(iter) => InfallibleListState::Other(iter.clone()),
            },
        }
    }
}
impl<'a, T: Schema> Iterator for ListIter<'a, T> {
    type Item = T::Read<'a>;
    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::infallible_list_remaining(&self.state);
        let item = |result| match result {
            Ok(value) => value,
            Err(error) => invalid_list_element(error),
        };
        let result = match &mut self.state {
            InfallibleListState::Fixed(fixed) => fixed.next_with::<T, _>(item),
            InfallibleListState::Other(iter) => iter.next_with(item),
        };
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(
            before,
            work::infallible_list_remaining(&self.state),
            result.is_some(),
        );
        result
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = match &self.state {
            InfallibleListState::Fixed(fixed) => {
                fixed.remaining.len() / T::FIXED_SIZE.expect("fixed chunk schema") as usize
            }
            InfallibleListState::Other(iter) => return iter.size_hint(),
        };
        (usize::from(remaining > 0), Some(remaining))
    }
    /// Skips `n` elements in O(1) time without decoding or validating skipped items, then yields the next.
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::infallible_list_remaining(&self.state);
        let item = |result| match result {
            Ok(value) => value,
            Err(error) => invalid_list_element(error),
        };
        let result = match &mut self.state {
            InfallibleListState::Fixed(fixed) => fixed.nth_with::<T, _>(n, item),
            InfallibleListState::Other(iter) => iter.nth_with(n, item),
        };
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(
            before,
            work::infallible_list_remaining(&self.state),
            result.is_some(),
        );
        result
    }
    #[inline(always)]
    fn fold<B, F>(self, mut accumulator: B, mut f: F) -> B
    where
        F: FnMut(B, Self::Item) -> B,
    {
        match self.state {
            InfallibleListState::Fixed(fixed) => {
                let width = T::FIXED_SIZE.expect("fixed chunk schema") as usize;
                let mut remaining = fixed.remaining;
                if remaining.is_empty() {
                    return accumulator;
                }
                let end = fixed.end;
                if !T::__READ_REGION_NEEDS_LAYOUT {
                    let layout = *T::LAYOUT;
                    while let Some((chunk, tail)) =
                        blubber_core::raw::split_fixed_chunk(remaining, width)
                    {
                        let value = T::read_region(chunk, layout, 0).unwrap_or_else(|error| {
                            let base = blubber_core::raw::fixed_chunk_base(end, remaining.len());
                            invalid_list_element(error.rebase(base))
                        });
                        accumulator = f(accumulator, value);
                        remaining = tail;
                    }
                } else {
                    let layout = fixed.layout.expect("checked fixed descriptor");
                    while let Some((chunk, tail)) =
                        blubber_core::raw::split_fixed_chunk(remaining, width)
                    {
                        let base = blubber_core::raw::fixed_chunk_base(end, remaining.len());
                        let value = T::read_region(chunk, layout, base)
                            .unwrap_or_else(|error| invalid_list_element(error));
                        accumulator = f(accumulator, value);
                        remaining = tail;
                    }
                }
            }
            InfallibleListState::Other(iter) => {
                for item in iter {
                    let value = item.unwrap_or_else(|error| invalid_list_element(error));
                    accumulator = f(accumulator, value);
                }
            }
        }
        accumulator
    }
}
impl<'a, T: Schema> DoubleEndedIterator for ListIter<'a, T> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::infallible_list_remaining(&self.state);
        let item = |result| match result {
            Ok(value) => value,
            Err(error) => invalid_list_element(error),
        };
        let result = match &mut self.state {
            InfallibleListState::Fixed(fixed) => fixed.next_back_with::<T, _>(item),
            InfallibleListState::Other(iter) => iter.next_back_with(item),
        };
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(
            before,
            work::infallible_list_remaining(&self.state),
            result.is_some(),
        );
        result
    }

    /// Skips `n` trailing elements in O(1) time without decoding or validating skipped items, then yields the next from the back.
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::infallible_list_remaining(&self.state);
        let item = |result| match result {
            Ok(value) => value,
            Err(error) => invalid_list_element(error),
        };
        let result = match &mut self.state {
            InfallibleListState::Fixed(fixed) => fixed.nth_back_with::<T, _>(n, item),
            InfallibleListState::Other(iter) => iter.nth_back_with(n, item),
        };
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(
            before,
            work::infallible_list_remaining(&self.state),
            result.is_some(),
        );
        result
    }
}
impl<T: Schema> FusedIterator for ListIter<'_, T> {}

#[cold]
#[inline(never)]
fn invalid_list_element(error: crate::Error) -> ! {
    panic!("invalid Blubber list element: {error:?}")
}

/// A cloneable, fused map iterator that reports corruption exactly once.
///
/// Keys are decoded by value. It visits physical entry order; only full
/// validation certifies strict ordering. Its size hint has the same early-error
/// behavior as [`TryListIter`].
pub struct TryMapIter<'a, K: MapKey, V: Schema> {
    state: MapState<'a>,
    marker: PhantomData<(K, V)>,
}

#[derive(Clone)]
enum MapState<'a> {
    Fixed(FixedMapState<'a>),
    Stream(StreamMapState<'a>),
    Indexed {
        view: View<'a>,
        header: MapHeader,
        next: u32,
    },
    Error(Option<crate::Error>),
}

#[derive(Clone)]
struct FixedMapState<'a> {
    remaining: &'a [u8],
    end: u32,
    layout: Option<blubber_core::Layout>,
}

impl<'a> FixedMapState<'a> {
    #[inline(always)]
    fn next_with<K: MapKey, V: Schema, R>(
        &mut self,
        f: impl FnOnce(Result<(K, V::Read<'a>)>) -> R,
    ) -> Option<R> {
        let key_width = K::SIZE as usize;
        let stride = key_width + V::FIXED_SIZE.expect("fixed map schema") as usize;
        let (entry, tail) = blubber_core::raw::split_fixed_chunk(self.remaining, stride)?;
        let base = blubber_core::raw::fixed_chunk_base(self.end, self.remaining.len());
        let (key, value) = entry.split_at(key_width);
        let key = match K::decode_key(key) {
            Ok(key) => key,
            Err(error) => {
                self.remaining = &[];
                return Some(f(Err(error.rebase(base))));
            }
        };
        let value = match V::read_region(
            value,
            if V::__READ_REGION_NEEDS_LAYOUT {
                self.layout.expect("checked map descriptor")
            } else {
                *V::LAYOUT
            },
            base + K::SIZE,
        ) {
            Ok(value) => value,
            Err(error) => {
                self.remaining = &[];
                return Some(f(Err(error)));
            }
        };
        self.remaining = tail;
        Some(f(Ok((key, value))))
    }

    #[inline(always)]
    fn next_back_with<K: MapKey, V: Schema, R>(
        &mut self,
        f: impl FnOnce(Result<(K, V::Read<'a>)>) -> R,
    ) -> Option<R> {
        let key_width = K::SIZE as usize;
        let stride = key_width + V::FIXED_SIZE.expect("fixed map schema") as usize;
        if self.remaining.len() < stride {
            return None;
        }
        let split = self.remaining.len() - stride;
        let (head, entry) = self.remaining.split_at(split);
        let base = self.end - stride as u32;
        let (key, value) = entry.split_at(key_width);
        let key = match K::decode_key(key) {
            Ok(key) => key,
            Err(error) => {
                self.remaining = &[];
                return Some(f(Err(error.rebase(base))));
            }
        };
        let value = match V::read_region(
            value,
            if V::__READ_REGION_NEEDS_LAYOUT {
                self.layout.expect("checked map descriptor")
            } else {
                *V::LAYOUT
            },
            base + K::SIZE,
        ) {
            Ok(value) => value,
            Err(error) => {
                self.remaining = &[];
                return Some(f(Err(error)));
            }
        };
        self.remaining = head;
        self.end = base;
        Some(f(Ok((key, value))))
    }

    fn nth_with<K: MapKey, V: Schema, R>(
        &mut self,
        n: usize,
        f: impl FnOnce(Result<(K, V::Read<'a>)>) -> R,
    ) -> Option<R> {
        let stride = K::SIZE as usize + V::FIXED_SIZE.expect("fixed map schema") as usize;
        let Some(skip) = n.checked_mul(stride) else {
            self.remaining = &[];
            return None;
        };
        if skip >= self.remaining.len() {
            self.remaining = &[];
            return None;
        }
        self.remaining = &self.remaining[skip..];
        self.next_with::<K, V, R>(f)
    }

    fn nth_back_with<K: MapKey, V: Schema, R>(
        &mut self,
        n: usize,
        f: impl FnOnce(Result<(K, V::Read<'a>)>) -> R,
    ) -> Option<R> {
        let stride = K::SIZE as usize + V::FIXED_SIZE.expect("fixed map schema") as usize;
        let Some(skip) = n.checked_mul(stride) else {
            self.remaining = &[];
            return None;
        };
        if skip >= self.remaining.len() {
            self.remaining = &[];
            return None;
        }
        let keep = self.remaining.len() - skip;
        self.remaining = &self.remaining[..keep];
        self.end -= skip as u32;
        self.next_back_with::<K, V, R>(f)
    }
}

#[derive(Clone)]
struct StreamMapState<'a> {
    bytes: &'a [u8],
    base: u32,
    layout: blubber_core::Layout,
    payload: usize,
    key_at: usize,
    next: u32,
    back: u32,
    previous: usize,
}

impl<'a> StreamMapState<'a> {
    #[inline(always)]
    fn next<K: MapKey, V: Schema>(&mut self) -> Option<Result<(K, V::Read<'a>)>> {
        if self.next == self.back {
            return None;
        }
        let next = self.next.wrapping_add(1);
        let key_bytes =
            blubber_core::map_read::key(self.bytes, self.payload, self.key_at, K::SIZE as usize);
        let key_base = blubber_core::raw::fixed_chunk_end(self.base, self.key_at);
        let key = match K::decode_key(key_bytes) {
            Ok(key) => key,
            Err(error) => {
                self.next = self.back;
                return Some(Err(error.rebase(key_base)));
            }
        };
        let end_at = blubber_core::raw::indexed_coordinate(self.key_at, 1, K::SIZE as usize);
        let next_key_at = blubber_core::raw::indexed_coordinate(end_at, 1, 4);
        let (chunk, start) = match blubber_core::map_read::region(
            self.bytes,
            self.payload,
            end_at,
            next_key_at == self.payload,
            self.previous,
        ) {
            Ok(region) => region,
            Err(error) => {
                self.next = self.back;
                return Some(Err(error.rebase(self.base)));
            }
        };
        let base = blubber_core::raw::fixed_chunk_end(self.base, start as usize);
        let value = match V::read_region(chunk, self.layout, base) {
            Ok(value) => value,
            Err(error) => {
                self.next = self.back;
                return Some(Err(error));
            }
        };
        // Retain the selected state if a custom decoder unwinds.
        self.previous = blubber_core::raw::indexed_coordinate(self.previous, 1, chunk.len());
        self.key_at = next_key_at;
        self.next = next;
        Some(Ok((key, value)))
    }

    #[inline(always)]
    fn next_back<K: MapKey, V: Schema>(&mut self) -> Option<Result<(K, V::Read<'a>)>> {
        if self.next == self.back {
            return None;
        }
        let index = self.back - 1;
        let stride = K::SIZE as usize + 4;
        let key_at = 4 + index as usize * stride;
        let key_bytes =
            blubber_core::map_read::key(self.bytes, self.payload, key_at, K::SIZE as usize);
        let key_base = blubber_core::raw::fixed_chunk_end(self.base, key_at);
        let key = match K::decode_key(key_bytes) {
            Ok(key) => key,
            Err(error) => {
                self.next = self.back;
                return Some(Err(error.rebase(key_base)));
            }
        };
        let end_at = blubber_core::raw::indexed_coordinate(key_at, 1, K::SIZE as usize);
        let prior = if index == 0 {
            0
        } else {
            let prev_at = end_at - stride;
            let start = blubber_core::raw::indexed_read_word(self.bytes, prev_at) as usize;
            if start > self.bytes.len() - self.payload {
                self.next = self.back;
                return Some(Err(crate::Error::new(
                    ErrorKind::InvalidBoundary,
                    prev_at as u32,
                )
                .rebase(self.base)));
            }
            start
        };
        let (chunk, start) = match blubber_core::map_read::region(
            self.bytes,
            self.payload,
            end_at,
            blubber_core::raw::indexed_coordinate(end_at, 1, 4) == self.payload,
            prior,
        ) {
            Ok(region) => region,
            Err(error) => {
                self.next = self.back;
                return Some(Err(error.rebase(self.base)));
            }
        };
        let base = blubber_core::raw::fixed_chunk_end(self.base, start as usize);
        let value = match V::read_region(chunk, self.layout, base) {
            Ok(value) => value,
            Err(error) => {
                self.next = self.back;
                return Some(Err(error));
            }
        };
        self.back = index;
        Some(Ok((key, value)))
    }

    fn nth<K: MapKey, V: Schema>(&mut self, n: usize) -> Option<Result<(K, V::Read<'a>)>> {
        let remaining = (self.back - self.next) as usize;
        if n >= remaining {
            self.next = self.back;
            return None;
        }
        if n > 0 {
            let stride = K::SIZE as usize + 4;
            self.next += n as u32;
            self.key_at = 4 + self.next as usize * stride;
            let prev_end_at = self.key_at - 4;
            let start = blubber_core::raw::indexed_read_word(self.bytes, prev_end_at) as usize;
            if start > self.bytes.len() - self.payload {
                self.next = self.back;
                return Some(Err(crate::Error::new(
                    ErrorKind::InvalidBoundary,
                    prev_end_at as u32,
                )
                .rebase(self.base)));
            }
            self.previous = start;
        }
        self.next::<K, V>()
    }

    fn nth_back<K: MapKey, V: Schema>(&mut self, n: usize) -> Option<Result<(K, V::Read<'a>)>> {
        let remaining = (self.back - self.next) as usize;
        if n >= remaining {
            self.next = self.back;
            return None;
        }
        self.back -= n as u32;
        self.next_back::<K, V>()
    }
}

impl<K: MapKey, V: Schema> Clone for TryMapIter<'_, K, V> {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
            marker: PhantomData,
        }
    }
}
impl<'a, K: MapKey, V: Schema> TryMapIter<'a, K, V> {
    #[inline(always)]
    fn next_with<R>(&mut self, f: impl FnOnce(Result<(K, V::Read<'a>)>) -> R) -> Option<R> {
        match &mut self.state {
            MapState::Stream(state) => state.next::<K, V>().map(f),
            MapState::Fixed(state) => state.next_with::<K, V, R>(f),
            MapState::Indexed { view, header, next } => {
                if *next == header.count {
                    return None;
                }
                let result = (|| {
                    let (key, base) = header.key(*view, *next)?;
                    let key = K::decode_key(key).map_err(|error| error.rebase(base))?;
                    let value = V::read(header.value(*view, *next)?)?;
                    Ok((key, value))
                })();
                *next += 1;
                if result.is_err() {
                    *next = header.count;
                }
                Some(f(result))
            }
            MapState::Error(error) => error.take().map(|error| f(Err(error))),
        }
    }

    #[inline(always)]
    fn next_back_with<R>(&mut self, f: impl FnOnce(Result<(K, V::Read<'a>)>) -> R) -> Option<R> {
        match &mut self.state {
            MapState::Stream(state) => state.next_back::<K, V>().map(f),
            MapState::Fixed(state) => state.next_back_with::<K, V, R>(f),
            MapState::Indexed { view, header, next } => {
                if *next == header.count {
                    return None;
                }
                let index = header.count - 1;
                let result = (|| {
                    let (key, base) = header.key(*view, index)?;
                    let key = K::decode_key(key).map_err(|error| error.rebase(base))?;
                    let value = V::read(header.value(*view, index)?)?;
                    Ok((key, value))
                })();
                header.count = index;
                if result.is_err() {
                    *next = header.count;
                }
                Some(f(result))
            }
            MapState::Error(error) => error.take().map(|error| f(Err(error))),
        }
    }

    fn nth_with<R>(
        &mut self,
        n: usize,
        f: impl FnOnce(Result<(K, V::Read<'a>)>) -> R,
    ) -> Option<R> {
        match &mut self.state {
            MapState::Stream(state) => state.nth::<K, V>(n).map(f),
            MapState::Fixed(state) => state.nth_with::<K, V, R>(n, f),
            MapState::Indexed { header, next, .. } => {
                let remaining = (header.count - *next) as usize;
                if n >= remaining {
                    *next = header.count;
                    return None;
                }
                *next += n as u32;
                self.next_with(f)
            }
            MapState::Error(error) => {
                let err = error.take();
                (n == 0).then_some(err).flatten().map(|e| f(Err(e)))
            }
        }
    }

    fn nth_back_with<R>(
        &mut self,
        n: usize,
        f: impl FnOnce(Result<(K, V::Read<'a>)>) -> R,
    ) -> Option<R> {
        match &mut self.state {
            MapState::Stream(state) => state.nth_back::<K, V>(n).map(f),
            MapState::Fixed(state) => state.nth_back_with::<K, V, R>(n, f),
            MapState::Indexed { header, next, .. } => {
                let remaining = (header.count - *next) as usize;
                if n >= remaining {
                    *next = header.count;
                    return None;
                }
                header.count -= n as u32;
                self.next_back_with(f)
            }
            MapState::Error(error) => {
                let err = error.take();
                (n == 0).then_some(err).flatten().map(|e| f(Err(e)))
            }
        }
    }
}
impl<'a, K: MapKey, V: Schema> Iterator for TryMapIter<'a, K, V> {
    type Item = Result<(K, V::Read<'a>)>;
    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::map_remaining(&self.state);
        if let MapState::Fixed(state) = &mut self.state {
            return state.next_with::<K, V, _>(|result| result);
        }
        let result = self.next_with(|result| result);
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(before, work::map_remaining(&self.state), result.is_some());
        result
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = match &self.state {
            MapState::Fixed(state) => {
                state.remaining.len()
                    / (K::SIZE as usize + V::FIXED_SIZE.expect("fixed map schema") as usize)
            }
            MapState::Indexed { header, next, .. } => (header.count - next) as usize,
            MapState::Stream(state) => (state.back - state.next) as usize,
            MapState::Error(error) => usize::from(error.is_some()),
        };
        (usize::from(remaining > 0), Some(remaining))
    }

    /// Skips `n` entries in O(1) time without decoding or validating skipped items, then yields the next.
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::map_remaining(&self.state);
        let result = self.nth_with(n, |result| result);
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(before, work::map_remaining(&self.state), result.is_some());
        result
    }
}
impl<'a, K: MapKey, V: Schema> DoubleEndedIterator for TryMapIter<'a, K, V> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::map_remaining(&self.state);
        let result = self.next_back_with(|result| result);
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(before, work::map_remaining(&self.state), result.is_some());
        result
    }

    /// Skips `n` trailing entries in O(1) time without decoding or validating skipped items, then yields the next from the back.
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::map_remaining(&self.state);
        let result = self.nth_back_with(n, |result| result);
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(before, work::map_remaining(&self.state), result.is_some());
        result
    }
}
impl<K: MapKey, V: Schema> FusedIterator for TryMapIter<'_, K, V> {}

/// A cloneable, fused map iterator that panics on invalid entries.
///
/// Consuming folds decode each copied key before its value, just as repeated
/// calls to [`Iterator::next`] do. Fixed maps reuse exact borrowed chunks;
/// custom codecs retain their calls, error offsets and unwind behavior.
pub struct MapIter<'a, K: MapKey, V: Schema> {
    state: InfallibleMapState<'a, K, V>,
    marker: PhantomData<(K, V)>,
}

enum InfallibleMapState<'a, K: MapKey, V: Schema> {
    Fixed(FixedMapState<'a>),
    Other(TryMapIter<'a, K, V>),
}

impl<K: MapKey, V: Schema> Clone for MapIter<'_, K, V> {
    fn clone(&self) -> Self {
        Self {
            state: match &self.state {
                InfallibleMapState::Fixed(state) => InfallibleMapState::Fixed(state.clone()),
                InfallibleMapState::Other(iter) => InfallibleMapState::Other(iter.clone()),
            },
            marker: PhantomData,
        }
    }
}
impl<'a, K: MapKey, V: Schema> Iterator for MapIter<'a, K, V> {
    type Item = (K, V::Read<'a>);
    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::infallible_map_remaining(&self.state);
        let decode = |result| match result {
            Ok(item) => item,
            Err(error) => invalid_map_entry(error),
        };
        let result = match &mut self.state {
            InfallibleMapState::Fixed(state) => state.next_with::<K, V, _>(decode),
            InfallibleMapState::Other(iter) => iter.next_with(decode),
        };
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(
            before,
            work::infallible_map_remaining(&self.state),
            result.is_some(),
        );
        result
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.state {
            InfallibleMapState::Fixed(state) => {
                let n = state.remaining.len()
                    / (K::SIZE as usize + V::FIXED_SIZE.expect("fixed map schema") as usize);
                (usize::from(n > 0), Some(n))
            }
            InfallibleMapState::Other(iter) => iter.size_hint(),
        }
    }
    /// Skips `n` entries in O(1) time without decoding or validating skipped items, then yields the next.
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::infallible_map_remaining(&self.state);
        let decode = |result| match result {
            Ok(item) => item,
            Err(error) => invalid_map_entry(error),
        };
        let result = match &mut self.state {
            InfallibleMapState::Fixed(state) => state.nth_with::<K, V, _>(n, decode),
            InfallibleMapState::Other(iter) => iter.nth_with(n, decode),
        };
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(
            before,
            work::infallible_map_remaining(&self.state),
            result.is_some(),
        );
        result
    }
    #[inline(always)]
    fn fold<B, F>(mut self, initial: B, mut f: F) -> B
    where
        F: FnMut(B, Self::Item) -> B,
    {
        let mut accumulator = initial;
        match &mut self.state {
            InfallibleMapState::Fixed(state) => {
                let key_width = K::SIZE as usize;
                let stride =
                    key_width.wrapping_add(V::FIXED_SIZE.expect("fixed map schema") as usize);
                let mut remaining = state.remaining;
                if remaining.is_empty() {
                    return accumulator;
                }
                let end = state.end;
                if !V::__READ_REGION_NEEDS_LAYOUT {
                    let layout = *V::LAYOUT;
                    while let Some((entry, tail)) =
                        blubber_core::raw::split_fixed_chunk(remaining, stride)
                    {
                        let (key_bytes, val_bytes) = entry.split_at(key_width);
                        let key = K::decode_key(key_bytes).unwrap_or_else(|error| {
                            let base = blubber_core::raw::fixed_chunk_base(end, remaining.len());
                            invalid_map_entry(error.rebase(base))
                        });
                        let val = V::read_region(val_bytes, layout, 0).unwrap_or_else(|error| {
                            let base = blubber_core::raw::fixed_chunk_base(end, remaining.len());
                            invalid_map_entry(error.rebase(base.wrapping_add(K::SIZE)))
                        });
                        accumulator = f(accumulator, (key, val));
                        remaining = tail;
                    }
                } else {
                    let layout = state.layout.expect("checked map descriptor");
                    while let Some((entry, tail)) =
                        blubber_core::raw::split_fixed_chunk(remaining, stride)
                    {
                        let base = blubber_core::raw::fixed_chunk_base(end, remaining.len());
                        let (key_bytes, val_bytes) = entry.split_at(key_width);
                        let key = K::decode_key(key_bytes)
                            .unwrap_or_else(|error| invalid_map_entry(error.rebase(base)));
                        let val = V::read_region(val_bytes, layout, base.wrapping_add(K::SIZE))
                            .unwrap_or_else(|error| invalid_map_entry(error));
                        accumulator = f(accumulator, (key, val));
                        remaining = tail;
                    }
                }
            }
            InfallibleMapState::Other(iter) => {
                for item in iter {
                    let item = item.unwrap_or_else(|error| invalid_map_entry(error));
                    accumulator = f(accumulator, item);
                }
            }
        }
        accumulator
    }
}
impl<'a, K: MapKey, V: Schema> DoubleEndedIterator for MapIter<'a, K, V> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::infallible_map_remaining(&self.state);
        let decode = |result| match result {
            Ok(item) => item,
            Err(error) => invalid_map_entry(error),
        };
        let result = match &mut self.state {
            InfallibleMapState::Fixed(state) => state.next_back_with::<K, V, _>(decode),
            InfallibleMapState::Other(iter) => iter.next_back_with(decode),
        };
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(
            before,
            work::infallible_map_remaining(&self.state),
            result.is_some(),
        );
        result
    }

    /// Skips `n` trailing entries in O(1) time without decoding or validating skipped items, then yields the next from the back.
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        #[cfg(any(test, blubber_progress_guards))]
        let before = work::infallible_map_remaining(&self.state);
        let decode = |result| match result {
            Ok(item) => item,
            Err(error) => invalid_map_entry(error),
        };
        let result = match &mut self.state {
            InfallibleMapState::Fixed(state) => state.nth_back_with::<K, V, _>(n, decode),
            InfallibleMapState::Other(iter) => iter.nth_back_with(n, decode),
        };
        #[cfg(any(test, blubber_progress_guards))]
        work::assert_progress(
            before,
            work::infallible_map_remaining(&self.state),
            result.is_some(),
        );
        result
    }
}
impl<K: MapKey, V: Schema> FusedIterator for MapIter<'_, K, V> {}

#[cold]
#[inline(never)]
fn invalid_map_entry(error: crate::Error) -> ! {
    panic!("invalid Blubber map entry: {error:?}")
}

impl<'a, T: Schema> IntoIterator for &ListRef<'a, T> {
    type Item = T::Read<'a>;
    type IntoIter = ListIter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T: Schema> core::fmt::Debug for ListRef<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ListRef")
            .field("base", &self.view.base())
            .field("bytes", &self.view.bytes().len())
            .finish_non_exhaustive()
    }
}

impl<'a, K: MapKey, V: Schema> IntoIterator for &MapRef<'a, K, V> {
    type Item = (K, V::Read<'a>);
    type IntoIter = MapIter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<K: MapKey, V: Schema> core::fmt::Debug for MapRef<'_, K, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MapRef")
            .field("base", &self.view.base())
            .field("bytes", &self.view.bytes().len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod batched_tests {
    use super::*;

    #[test]
    fn batched_setup_caches_the_complete_checked_payload() {
        let bytes = [2, 0, 0, 0, 2, 0, 0, 0, 195, 169];
        let list =
            <crate::List<Str> as Schema>::read_region(&bytes, *crate::List::<Str>::LAYOUT, 29)
                .unwrap();
        let mut iter = list.try_iter_batched();
        let text = iter.text.expect("batch setup must retain valid text");
        assert_eq!(text, "é");
        assert!(core::ptr::eq(text.as_ptr(), bytes[8..].as_ptr()));
        assert_eq!(iter.next(), Some(Ok("é")));
        assert_eq!(iter.next(), Some(Ok("")));
        assert_eq!(iter.text, Some(text));

        let bytes = [2, 0, 0, 0, 0, 2, 0, 0, 0, 1, 2, 0, 0, 0, 195, 169];
        let map = <crate::Map<bool, Str> as Schema>::read_region(
            &bytes,
            *crate::Map::<bool, Str>::LAYOUT,
            29,
        )
        .unwrap();
        let mut iter = map.try_iter_batched();
        let text = iter.text.expect("batch setup must retain valid text");
        assert_eq!(text, "é");
        assert!(core::ptr::eq(text.as_ptr(), bytes[14..].as_ptr()));
        assert_eq!(iter.next(), Some(Ok((false, "é"))));
        assert_eq!(iter.next(), Some(Ok((true, ""))));
        assert_eq!(iter.text, Some(text));

        let bytes = [2, 0, 0, 0, 1, 0, 0, 0, b'x', 255];
        let list =
            <crate::List<Str> as Schema>::read_region(&bytes, *crate::List::<Str>::LAYOUT, 29)
                .unwrap();
        let mut iter = list.try_iter_batched();
        assert!(iter.text.is_none());
        assert_eq!(iter.next(), Some(Ok("x")));
        assert!(iter.next().unwrap().is_err());
    }

    #[test]
    fn stream_states_absorb_back_field_into_existing_padding() {
        // Layout is 40 B (or 48 B depending on alignment); the 4 u32 fields
        // (base, count, next, back) pack cleanly into 16 B with zero trailing pad.
        let layout_size = core::mem::size_of::<blubber_core::Layout>();
        assert_eq!(
            core::mem::size_of::<StreamMapState<'_>>(),
            16 + layout_size + 8 * 3 + 16
        );
        assert_eq!(
            core::mem::size_of::<StreamListState<'_>>(),
            16 + layout_size + 8 * 2 + 16
        );
    }
}
