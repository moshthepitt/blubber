//! Variable and fixed-stride list mutable editors (`VarListMut`, `SliceFixedListMut`).

use core::marker::PhantomData;

use blubber_core::splice::{CountPatch, DirRun};
use blubber_core::{read_u32, Span};

use super::{
    checked_u32_mul_add, dir_entry_span, rebase_var_err, AncestorRun, FixedCell, VarMutSchema,
    VarPath, VarSlice,
};
use crate::{Error, ErrorKind, Fixed, Result, Schema, View};

// ============================================================================
// VarListMut + SliceFixedListMut
// ============================================================================

/// Mutable editor over any `List<T>` field (root or nested).
pub struct VarListMut<'a, T: Schema> {
    pub(crate) var: VarSlice<'a>,
    pub(crate) path: VarPath,
    pub(crate) _marker: PhantomData<T>,
}

impl<'a, T: Schema> VarListMut<'a, T> {
    #[inline]
    fn list_header(&self) -> Result<(Span, u32)> {
        let span = self.var.resolve_span(&self.path)?;
        if span.end - span.start < 4 {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        let count = read_u32(self.var.active_var(), span.start)?;
        Ok((span, count))
    }

    /// Reborrows this list editor with a shorter lifetime.
    #[inline(always)]
    pub fn reborrow(&mut self) -> VarListMut<'_, T> {
        VarListMut {
            var: self.var.reborrow(),
            path: self.path,
            _marker: PhantomData,
        }
    }

    /// Consumes `self` by value and returns a read-only [`crate::ListRef`] so chained calls avoid Rust temporary-lifetime errors (`E0716`).
    #[inline]
    pub fn as_ref(self) -> Result<crate::ListRef<'a, T>> {
        let span = self.var.resolve_span(&self.path)?;
        let base = self.var.fixed_base + span.start;
        let active = self.var.into_active_var();
        <crate::List<T> as Schema>::read_region(
            &active[span.start as usize..span.end as usize],
            *<crate::List<T> as Schema>::LAYOUT,
            base,
        )
    }

    /// Returns the number of elements in the list.
    #[inline]
    pub fn len(&self) -> Result<u32> {
        Ok(self.list_header()?.1)
    }

    /// Returns whether the list is empty.
    #[inline]
    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Reads element `index` fallibly.
    #[inline]
    pub fn get(&self, index: usize) -> Result<Option<T::Read<'_>>> {
        let (span, count) = self.list_header()?;
        if index >= count as usize {
            return Ok(None);
        }
        let active = self.var.active_var();
        if let Some(w) = T::FIXED_SIZE {
            let expected_end = checked_u32_mul_add(span.start + 4, count, w)?;
            if expected_end != span.end {
                return Err(Error::new(
                    if expected_end > span.end {
                        ErrorKind::Truncated
                    } else {
                        ErrorKind::InvalidBoundary
                    },
                    self.var.fixed_base + span.start,
                ));
            }
            let start = checked_u32_mul_add(span.start + 4, index as u32, w)?;
            let end = start + w;
            return T::read_region(
                &active[start as usize..end as usize],
                *T::LAYOUT,
                self.var.fixed_base + start,
            )
            .map(Some);
        }
        let (elem_start, elem_end) =
            indexed_list_elem_span(active, span, count, index as u32, self.var.fixed_base)?;
        T::read_region(
            &active[elem_start as usize..elem_end as usize],
            *T::LAYOUT,
            self.var.fixed_base + elem_start,
        )
        .map(Some)
    }

    /// Consumes `self` by value and returns a nested mutable editor for variable element `index` so chained calls avoid Rust temporary-lifetime errors (`E0716`).
    #[inline]
    pub fn at_mut(mut self, index: usize) -> Result<T::VarMut<'a>>
    where
        T: VarMutSchema,
    {
        let var_used = self.var.var_used();
        let (span, count) = self.list_header()?;
        if index >= count as usize {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let idx = index as u32;
        if let Some(w) = T::FIXED_SIZE {
            let expected_end = checked_u32_mul_add(span.start + 4, count, w)?;
            if expected_end != span.end {
                return Err(Error::new(
                    if expected_end > span.end {
                        ErrorKind::Truncated
                    } else {
                        ErrorKind::InvalidBoundary
                    },
                    self.var.fixed_base + span.start,
                ));
            }
            let start = checked_u32_mul_add(span.start + 4, idx, w)?;
            let end = start + w;
            let child_path = self.var.descend(&self.path, Span { start, end }, None)?;
            return Ok(T::from_var_path(self.var, child_path));
        }
        let (elem_start, elem_end) =
            indexed_list_elem_span(self.var.active_var(), span, count, idx, self.var.fixed_base)?;
        let dir_words = count - 1;
        let payload_start = checked_u32_mul_add(span.start + 4, dir_words, 4)?;
        let payload_len = span.end - payload_start;
        let extra = if idx < dir_words {
            Some(AncestorRun::new(
                span.start + 4 + idx * 4,
                dir_words - idx,
                4,
                var_used - payload_len,
                true,
            )?)
        } else {
            None
        };
        let child_path = self.var.descend(
            &self.path,
            Span {
                start: elem_start,
                end: elem_end,
            },
            extra,
        )?;
        Ok(T::from_var_path(self.var, child_path))
    }

    /// Replaces element `index` atomically (works for both fixed and variable `T`).
    pub fn set(&mut self, index: usize, value: T::Init<'_>) -> Result<()> {
        let val_len = T::measure(&value)?;
        let var_used = self.var.var_used();
        let (span, count) = self.list_header()?;
        if index >= count as usize {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let idx = index as u32;
        if let Some(w) = T::FIXED_SIZE {
            if val_len != w {
                return Err(ErrorKind::InvalidBoundary.into());
            }
            let expected_end = checked_u32_mul_add(span.start + 4, count, w)?;
            if expected_end != span.end {
                return Err(Error::new(
                    if expected_end > span.end {
                        ErrorKind::Truncated
                    } else {
                        ErrorKind::InvalidBoundary
                    },
                    self.var.fixed_base + span.start,
                ));
            }
            let at = checked_u32_mul_add(span.start + 4, idx, w)?;
            let end = at + w;
            T::encode(&value, &mut self.var.var[at as usize..end as usize]);
            return Ok(());
        }
        let (elem_start, elem_end) =
            indexed_list_elem_span(self.var.active_var(), span, count, idx, self.var.fixed_base)?;
        let dir_words = count - 1;
        let payload_start = checked_u32_mul_add(span.start + 4, dir_words, 4)?;
        let payload_len = span.end - payload_start;
        let extra = if idx < dir_words {
            Some(AncestorRun::new(
                span.start + 4 + idx * 4,
                dir_words - idx,
                4,
                var_used - payload_len,
                true,
            )?)
        } else {
            None
        };
        let elem_path = self.var.descend(
            &self.path,
            Span {
                start: elem_start,
                end: elem_end,
            },
            extra,
        )?;
        let (runs, n_runs) = self.var.resolve_runs(&elem_path)?;
        let slot = self.var.splice_reserve(
            Span {
                start: elem_start,
                end: elem_end,
            },
            val_len,
            None,
            &runs[..n_runs],
        )?;
        T::encode(
            &value,
            &mut self.var.var[slot.start as usize..slot.end as usize],
        );
        Ok(())
    }

    /// Appends `value` to the end of the list atomically.
    #[inline]
    pub fn push(&mut self, value: T::Init<'_>) -> Result<()> {
        let count = self.len()?;
        self.insert(count as usize, value)
    }

    /// Inserts `value` at `index` (`0..=len`) atomically.
    pub fn insert(&mut self, index: usize, value: T::Init<'_>) -> Result<()> {
        let val_len = T::measure(&value)?;
        let (span, count) = self.list_header()?;
        if index > count as usize {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let new_count = count
            .checked_add(1)
            .ok_or_else(|| Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let cp = Some(CountPatch {
            offset: span.start,
            new_count,
        });

        if let Some(w) = T::FIXED_SIZE {
            if val_len != w {
                return Err(ErrorKind::InvalidBoundary.into());
            }
            let expected_end = checked_u32_mul_add(span.start + 4, count, w)?;
            if expected_end != span.end {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            let at = checked_u32_mul_add(span.start + 4, index as u32, w)?;
            let slot =
                self.var
                    .splice_reserve(Span { start: at, end: at }, w, cp, &runs[..n_runs])?;
            T::encode(
                &value,
                &mut self.var.var[slot.start as usize..slot.end as usize],
            );
            return Ok(());
        }

        // Variable-width indexed list
        if count == 0 {
            if span.end != span.start + 4 {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            let at = span.start + 4;
            let slot = self.var.splice_reserve(
                Span { start: at, end: at },
                val_len,
                cp,
                &runs[..n_runs],
            )?;
            T::encode(
                &value,
                &mut self.var.var[slot.start as usize..slot.end as usize],
            );
            return Ok(());
        }

        let dir_words = count - 1;
        let payload_start = checked_u32_mul_add(span.start + 4, dir_words, 4)?;
        if payload_start > span.end {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        let old_payload_len = span.end - payload_start;
        let idx = index as u32;
        if idx == count {
            let word = old_payload_len.to_le_bytes();
            let slot = self.var.splice_indexed_reserve(
                Span {
                    start: payload_start,
                    end: payload_start,
                },
                &word,
                Span {
                    start: span.end,
                    end: span.end,
                },
                val_len,
                cp,
                &runs[..n_runs],
                None,
            )?;
            T::encode(
                &value,
                &mut self.var.var[slot.start as usize..slot.end as usize],
            );
            return Ok(());
        }

        let rel_start = if idx == 0 {
            0
        } else {
            read_u32(self.var.active_var(), span.start + 4 + (idx - 1) * 4)?
        };
        if rel_start > old_payload_len {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        let new_dir_word = rel_start
            .checked_add(val_len)
            .ok_or(ErrorKind::ArithmeticOverflow)?
            .to_le_bytes();
        let dir_pos = span.start + 4 + idx * 4;
        let val_pos = payload_start + rel_start;
        let self_run = if idx < dir_words {
            Some(DirRun {
                offset: dir_pos,
                count: dir_words - idx,
                stride: 4,
                payload_len: old_payload_len,
                check_monotone: true,
            })
        } else {
            None
        };
        let slot = self.var.splice_indexed_reserve(
            Span {
                start: dir_pos,
                end: dir_pos,
            },
            &new_dir_word,
            Span {
                start: val_pos,
                end: val_pos,
            },
            val_len,
            cp,
            &runs[..n_runs],
            self_run,
        )?;
        T::encode(
            &value,
            &mut self.var.var[slot.start as usize..slot.end as usize],
        );
        Ok(())
    }

    /// Removes and returns the element at `index` atomically.
    pub fn remove(&mut self, index: usize) -> Result<T::Removed> {
        let (span, count) = self.list_header()?;
        if index >= count as usize {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let cp = Some(CountPatch {
            offset: span.start,
            new_count: count - 1,
        });

        if let Some(w) = T::FIXED_SIZE {
            let expected_end = checked_u32_mul_add(span.start + 4, count, w)?;
            if expected_end != span.end {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            let at = checked_u32_mul_add(span.start + 4, index as u32, w)?;
            let removed = T::read_removed(View::inherited(
                &self.var.active_var()[at as usize..(at + w) as usize],
                *T::LAYOUT,
                self.var.fixed_base + at,
            )?)?;
            self.var.splice_reserve(
                Span {
                    start: at,
                    end: at + w,
                },
                0,
                cp,
                &runs[..n_runs],
            )?;
            return Ok(removed);
        }

        let idx = index as u32;
        let (elem_start, elem_end) =
            indexed_list_elem_span(self.var.active_var(), span, count, idx, self.var.fixed_base)?;
        let removed = T::read_removed(View::inherited(
            &self.var.active_var()[elem_start as usize..elem_end as usize],
            *T::LAYOUT,
            self.var.fixed_base + elem_start,
        )?)?;
        if count == 1 {
            self.var.splice_reserve(
                Span {
                    start: span.start + 4,
                    end: span.end,
                },
                0,
                cp,
                &runs[..n_runs],
            )?;
            return Ok(removed);
        }
        let dir_words = count - 1;
        let payload_start = span.start + 4 + dir_words * 4;
        let old_payload_len = span.end - payload_start;
        if idx + 1 == count {
            let last_dir = payload_start - 4;
            self.var.splice_indexed_reserve(
                Span {
                    start: last_dir,
                    end: payload_start,
                },
                &[],
                Span {
                    start: elem_start,
                    end: elem_end,
                },
                0,
                cp,
                &runs[..n_runs],
                None,
            )?;
        } else {
            let dir_pos = span.start + 4 + idx * 4;
            let self_run = if idx + 1 < dir_words {
                Some(DirRun {
                    offset: dir_pos + 4,
                    count: dir_words - 1 - idx,
                    stride: 4,
                    payload_len: old_payload_len,
                    check_monotone: true,
                })
            } else {
                None
            };
            self.var.splice_indexed_reserve(
                Span {
                    start: dir_pos,
                    end: dir_pos + 4,
                },
                &[],
                Span {
                    start: elem_start,
                    end: elem_end,
                },
                0,
                cp,
                &runs[..n_runs],
                self_run,
            )?;
        }
        Ok(removed)
    }

    /// Removes and returns the last element, or `Ok(None)` if empty.
    #[inline]
    pub fn pop(&mut self) -> Result<Option<T::Removed>> {
        let count = self.len()?;
        if count == 0 {
            return Ok(None);
        }
        self.remove((count - 1) as usize).map(Some)
    }

    /// Truncates the list to `new_len` elements atomically.
    pub fn truncate(&mut self, new_len: usize) -> Result<()> {
        let (span, count) = self.list_header()?;
        if new_len >= count as usize {
            return Ok(());
        }
        if new_len == 0 {
            return self.clear();
        }
        let new_count = new_len as u32;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let cp = Some(CountPatch {
            offset: span.start,
            new_count,
        });
        if let Some(w) = T::FIXED_SIZE {
            let expected_end = checked_u32_mul_add(span.start + 4, count, w)?;
            if expected_end != span.end {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            let cut = checked_u32_mul_add(span.start + 4, new_count, w)?;
            self.var.splice_reserve(
                Span {
                    start: cut,
                    end: span.end,
                },
                0,
                cp,
                &runs[..n_runs],
            )?;
            return Ok(());
        }
        let old_dir_words = count - 1;
        let new_dir_words = new_count - 1;
        let payload_start = checked_u32_mul_add(span.start + 4, old_dir_words, 4)?;
        if payload_start > span.end {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        let payload_len = span.end - payload_start;
        let new_payload_len = read_u32(self.var.active_var(), span.start + 4 + new_dir_words * 4)?;
        if new_payload_len > payload_len {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start + 4 + new_dir_words * 4,
            ));
        }
        self.var.splice_indexed_reserve(
            Span {
                start: span.start + 4 + new_dir_words * 4,
                end: payload_start,
            },
            &[],
            Span {
                start: payload_start + new_payload_len,
                end: span.end,
            },
            0,
            cp,
            &runs[..n_runs],
            None,
        )?;
        Ok(())
    }

    /// Clears all elements atomically.
    #[inline]
    pub fn clear(&mut self) -> Result<()> {
        let (span, count) = self.list_header()?;
        if count == 0 {
            if span.end != span.start + 4 {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            return Ok(());
        }
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        self.var.splice_reserve(
            Span {
                start: span.start + 4,
                end: span.end,
            },
            0,
            Some(CountPatch {
                offset: span.start,
                new_count: 0,
            }),
            &runs[..n_runs],
        )?;
        Ok(())
    }

    /// Replaces the entire list with `items` in a single atomic forward pass (zero writes on `Err`).
    #[inline]
    pub fn replace<'b>(&mut self, items: &'b [T::Init<'b>]) -> Result<()> {
        let repl_len = <crate::List<T> as Schema>::measure(&items)?;
        let span = self.var.resolve_span(&self.path)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let slot = self
            .var
            .splice_reserve(span, repl_len, None, &runs[..n_runs])?;
        <crate::List<T> as Schema>::encode(
            &items,
            &mut self.var.var[slot.start as usize..slot.end as usize],
        );
        Ok(())
    }
}

impl<'a, T: Fixed + Schema> VarListMut<'a, T> {
    /// Atomically appends a slice of fixed-width elements in a single splice!
    #[inline]
    pub fn extend(&mut self, items: &[T]) -> Result<()> {
        let count = self.len()? as usize;
        self.insert_slice(count, items)
    }

    /// Atomically inserts a slice of fixed-width elements at `index` in a single splice.
    #[inline]
    pub fn insert_slice(&mut self, index: usize, items: &[T]) -> Result<()> {
        let (span, count) = self.list_header()?;
        if index > count as usize {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        check_fixed_extent(span, count, T::SIZE, self.var.fixed_base)?;
        if items.is_empty() {
            return Ok(());
        }
        let add_count = u32::try_from(items.len()).map_err(|_| ErrorKind::ArithmeticOverflow)?;
        let add_bytes = add_count
            .checked_mul(T::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let new_count = count
            .checked_add(add_count)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let at = checked_u32_mul_add(span.start + 4, index as u32, T::SIZE)?;
        let slot = self.var.splice_reserve(
            Span { start: at, end: at },
            add_bytes,
            Some(CountPatch {
                offset: span.start,
                new_count,
            }),
            &runs[..n_runs],
        )?;
        let w = T::SIZE as usize;
        let dst = &mut self.var.var[slot.start as usize..slot.end as usize];
        for (i, &item) in items.iter().enumerate() {
            item.encode_into(&mut dst[i * w..(i + 1) * w]);
        }
        Ok(())
    }

    /// Swaps element `index` with the last element and pops it in O(1) without shifting the middle.
    pub fn swap_remove(&mut self, index: usize) -> Result<T> {
        let (span, count) = self.list_header()?;
        if index >= count as usize {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let expected_end = checked_u32_mul_add(span.start + 4, count, T::SIZE)?;
        if expected_end != span.end {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        let w = T::SIZE as usize;
        let idx_at = span.start as usize + 4 + index * w;
        let last_at = span.start as usize + 4 + ((count - 1) as usize) * w;
        let removed = T::decode(&self.var.active_var()[idx_at..idx_at + w])
            .map_err(|e| e.rebase(self.var.fixed_base + idx_at as u32))?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        if idx_at != last_at {
            // Decode last element onto stack so we don't touch bytes before splice_reserve validates!
            let last_val = T::decode(&self.var.active_var()[last_at..last_at + w])
                .map_err(|e| e.rebase(self.var.fixed_base + last_at as u32))?;
            self.var.splice_reserve(
                Span {
                    start: last_at as u32,
                    end: (last_at + w) as u32,
                },
                0,
                Some(CountPatch {
                    offset: span.start,
                    new_count: count - 1,
                }),
                &runs[..n_runs],
            )?;
            last_val.encode_into(&mut self.var.var[idx_at..idx_at + w]);
        } else {
            self.var.splice_reserve(
                Span {
                    start: last_at as u32,
                    end: (last_at + w) as u32,
                },
                0,
                Some(CountPatch {
                    offset: span.start,
                    new_count: count - 1,
                }),
                &runs[..n_runs],
            )?;
        }
        Ok(removed)
    }

    /// Consumes this list handle by value so chained calls avoid Rust temporary-lifetime errors (`E0716`)
    /// and returns a direct random-access mutable guard over the fixed element payload.
    #[inline]
    pub fn fixed_mut(self) -> Result<SliceFixedListMut<'a, T>> {
        if T::SIZE == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        let (span, count) = self.list_header()?;
        let start = span.start + 4;
        let expected_end = checked_u32_mul_add(start, count, T::SIZE)?;
        if expected_end != span.end {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        let base = self.var.fixed_base + start;
        Ok(SliceFixedListMut {
            bytes: &mut self.var.var[start as usize..span.end as usize],
            base,
            _marker: PhantomData,
        })
    }
}

/// Direct random-access mutable view over a fixed-width list payload (in-place without heap allocation).
pub struct SliceFixedListMut<'a, T: Fixed> {
    bytes: &'a mut [u8],
    base: u32,
    _marker: PhantomData<T>,
}

impl<'a, T: Fixed> SliceFixedListMut<'a, T> {
    /// Wraps a contiguous fixed-stride element payload (must be an exact multiple of `T::SIZE`).
    #[inline(always)]
    pub fn from_payload(bytes: &'a mut [u8], base: u32) -> Result<Self> {
        let len_u32 = u32::try_from(bytes.len()).map_err(|_| ErrorKind::ArithmeticOverflow)?;
        let _ = base
            .checked_add(len_u32)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let width = T::SIZE as usize;
        #[allow(clippy::manual_is_multiple_of)]
        if width == 0 || bytes.len() % width != 0 {
            return Err(Error::new(ErrorKind::InvalidBoundary, base));
        }
        Ok(Self {
            bytes,
            base,
            _marker: PhantomData,
        })
    }

    /// Returns the number of elements.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.bytes.len() / (T::SIZE as usize)
    }

    /// Returns whether the list is empty.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Decodes element `index`.
    #[inline(always)]
    pub fn get(&self, index: usize) -> Result<Option<T>> {
        if index >= self.len() {
            return Ok(None);
        }
        let w = T::SIZE as usize;
        let start = index * w;
        T::decode(&self.bytes[start..start + w])
            .map(Some)
            .map_err(|e| e.rebase(self.base + start as u32))
    }

    /// Overwrites element `index` in place.
    #[inline(always)]
    pub fn set(&mut self, index: usize, value: T) -> Result<()> {
        if index >= self.len() {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let w = T::SIZE as usize;
        let start = index * w;
        value.encode_into(&mut self.bytes[start..start + w]);
        Ok(())
    }

    /// Overwrites every element in place with `value` in a single tight pass.
    #[inline(always)]
    pub fn fill(&mut self, value: T) {
        let w = T::SIZE as usize;
        for slot in self.bytes.chunks_exact_mut(w) {
            value.encode_into(slot);
        }
    }

    /// Borrows a direct mutable cell for element `index`.
    #[inline(always)]
    pub fn get_mut(&mut self, index: usize) -> Result<Option<FixedCell<'_, T>>> {
        if index >= self.len() {
            return Ok(None);
        }
        let w = T::SIZE as usize;
        let start = index * w;
        Ok(Some(FixedCell::new(
            &mut self.bytes[start..start + w],
            self.base + start as u32,
        )))
    }

    /// Borrows `N` mutually distinct elements mutably (zero `unsafe`, zero heap).
    #[inline(always)]
    pub fn get_disjoint_mut<const N: usize>(
        &mut self,
        indices: [usize; N],
    ) -> Result<[FixedCell<'_, T>; N]> {
        check_disjoint_indices(indices, self.len())?;
        let w = T::SIZE as usize;
        let ranges = core::array::from_fn::<_, N, _>(|k| {
            let start = indices[k] * w;
            start..start + w
        });
        let slices = self
            .bytes
            .get_disjoint_mut(ranges)
            .map_err(|_| ErrorKind::DuplicateIndex)?;
        let base = self.base;
        let mut iter = indices.into_iter();
        Ok(slices.map(|slice| {
            let idx = iter.next().unwrap_or(0);
            FixedCell::new(slice, base + (idx * w) as u32)
        }))
    }
}

#[inline(always)]
pub(crate) fn check_fixed_extent(
    span: Span,
    count: u32,
    stride: u32,
    fixed_base: u32,
) -> Result<()> {
    if checked_u32_mul_add(span.start + 4, count, stride)? != span.end {
        return Err(Error::new(
            ErrorKind::InvalidBoundary,
            fixed_base + span.start,
        ));
    }
    Ok(())
}

#[inline(always)]
pub(crate) fn check_disjoint_indices<const N: usize>(
    indices: [usize; N],
    len: usize,
) -> Result<()> {
    let mut i = 0;
    while i < N {
        if indices[i] >= len {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let mut j = i + 1;
        while j < N {
            if indices[i] == indices[j] {
                return Err(ErrorKind::DuplicateIndex.into());
            }
            j += 1;
        }
        i += 1;
    }
    Ok(())
}

fn indexed_list_elem_span(
    active: &[u8],
    span: Span,
    count: u32,
    idx: u32,
    err_base: u32,
) -> Result<(u32, u32)> {
    let payload_start = checked_u32_mul_add(span.start + 4, count - 1, 4)?;
    if payload_start > span.end {
        return Err(Error::new(ErrorKind::Truncated, err_base + span.start));
    }
    dir_entry_span(
        active,
        span.start + 4,
        payload_start,
        span.end - payload_start,
        idx,
        count,
        4,
        0,
        true,
    )
    .map_err(|e| rebase_var_err(e, err_base))
}
