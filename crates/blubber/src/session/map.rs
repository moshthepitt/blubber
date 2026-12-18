//! Variable and fixed-stride sorted map mutable editors (`VarMapMut`, `SliceFixedMapMut`).

use core::marker::PhantomData;

use blubber_core::splice::{CountPatch, DirRun};
use blubber_core::{read_u32, Span};

use super::list::check_disjoint_indices;
use super::{
    checked_u32_mul_add, dir_entry_span, rebase_var_err, AncestorRun, FixedCell, VarMutSchema,
    VarPath, VarSlice,
};
use crate::codecs::{is_unrestricted_key, KeyBytes};
use crate::{Error, ErrorKind, Fixed, MapKey, Result, Schema, View};

// ============================================================================
// VarMapMut + SliceFixedMapMut
// ============================================================================

/// Mutable editor over any `Map<K, V>` field (root or nested).
pub struct VarMapMut<'a, K: MapKey, V: Schema> {
    pub(crate) var: VarSlice<'a>,
    pub(crate) path: VarPath,
    pub(crate) _marker: PhantomData<(K, V)>,
}

impl<'a, K: MapKey, V: Schema> VarMapMut<'a, K, V> {
    #[inline]
    fn map_header(&self) -> Result<(Span, u32)> {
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

    /// Reborrows this map editor with a shorter lifetime.
    #[inline(always)]
    pub fn reborrow(&mut self) -> VarMapMut<'_, K, V> {
        VarMapMut {
            var: self.var.reborrow(),
            path: self.path,
            _marker: PhantomData,
        }
    }

    /// Consumes `self` by value and returns a read-only [`crate::MapRef`] so chained calls avoid Rust temporary-lifetime errors (`E0716`).
    #[inline]
    pub fn as_ref(self) -> Result<crate::MapRef<'a, K, V>> {
        let span = self.var.resolve_span(&self.path)?;
        let base = self.var.fixed_base + span.start;
        let active = self.var.into_active_var();
        <crate::Map<K, V> as Schema>::read_region(
            &active[span.start as usize..span.end as usize],
            *<crate::Map<K, V> as Schema>::LAYOUT,
            base,
        )
    }

    /// Returns the number of entries in the map.
    #[inline]
    pub fn len(&self) -> Result<u32> {
        Ok(self.map_header()?.1)
    }

    /// Returns whether the map is empty.
    #[inline]
    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Returns whether `key` is present.
    #[inline]
    pub fn contains_key(&self, key: &K) -> Result<bool> {
        let (span, count) = self.map_header()?;
        let stride = map_stride::<K, V>()?;
        let key_bytes = KeyBytes::encode(key);
        let dir_start = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start, count, stride as u32)? as usize;
        let dir_start = dir_start as usize;
        if dir_end > span.end as usize || (V::FIXED_SIZE.is_some() && dir_end != span.end as usize)
        {
            return Err(Error::new(
                if dir_end > span.end as usize {
                    ErrorKind::Truncated
                } else {
                    ErrorKind::InvalidBoundary
                },
                self.var.fixed_base + span.start,
            ));
        }
        Ok(binary_search_map_keys::<K>(
            &self.var.active_var()[dir_start..dir_end],
            count as usize,
            stride,
            key_bytes.as_slice(),
            self.var.fixed_base + dir_start as u32,
        )?
        .is_ok())
    }

    /// Reads the value associated with `key`.
    #[inline]
    pub fn get(&self, key: &K) -> Result<Option<V::Read<'_>>> {
        let (span, count) = self.map_header()?;
        let stride = map_stride::<K, V>()?;
        let key_bytes = KeyBytes::encode(key);
        let dir_start = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start, count, stride as u32)? as usize;
        let dir_start = dir_start as usize;
        if dir_end > span.end as usize || (V::FIXED_SIZE.is_some() && dir_end != span.end as usize)
        {
            return Err(Error::new(
                if dir_end > span.end as usize {
                    ErrorKind::Truncated
                } else {
                    ErrorKind::InvalidBoundary
                },
                self.var.fixed_base + span.start,
            ));
        }
        let active = self.var.active_var();
        let Ok(idx) = binary_search_map_keys::<K>(
            &active[dir_start..dir_end],
            count as usize,
            stride,
            key_bytes.as_slice(),
            self.var.fixed_base + dir_start as u32,
        )?
        else {
            return Ok(None);
        };
        if let Some(vw) = V::FIXED_SIZE {
            let val_start = dir_start + idx * stride + K::SIZE as usize;
            return V::read_region(
                &active[val_start..val_start + vw as usize],
                *V::LAYOUT,
                self.var.fixed_base + val_start as u32,
            )
            .map(Some);
        }
        let (vs, ve) = indexed_map_val_span(
            active,
            span,
            count,
            stride as u32,
            K::SIZE,
            idx as u32,
            self.var.fixed_base,
        )?;
        V::read_region(
            &active[vs as usize..ve as usize],
            *V::LAYOUT,
            self.var.fixed_base + vs,
        )
        .map(Some)
    }

    /// Consumes `self` by value and returns a nested mutable editor for the variable value at `key` so chained calls avoid Rust temporary-lifetime errors (`E0716`).
    pub fn at_mut(self, key: &K) -> Result<V::VarMut<'a>>
    where
        V: VarMutSchema,
    {
        let (span, count) = self.map_header()?;
        let stride = map_stride::<K, V>()?;
        let key_bytes = KeyBytes::encode(key);
        let dir_start = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start, count, stride as u32)? as usize;
        let dir_start = dir_start as usize;
        if dir_end > span.end as usize || (V::FIXED_SIZE.is_some() && dir_end != span.end as usize)
        {
            return Err(Error::new(
                if dir_end > span.end as usize {
                    ErrorKind::Truncated
                } else {
                    ErrorKind::InvalidBoundary
                },
                self.var.fixed_base + span.start,
            ));
        }
        let Ok(idx) = binary_search_map_keys::<K>(
            &self.var.active_var()[dir_start..dir_end],
            count as usize,
            stride,
            key_bytes.as_slice(),
            self.var.fixed_base + dir_start as u32,
        )?
        else {
            return Err(ErrorKind::MissingKey.into());
        };
        self.descend_existing(span, count, dir_start, dir_end, stride, idx)
    }

    fn descend_existing(
        mut self,
        span: Span,
        count: u32,
        dir_start: usize,
        dir_end: usize,
        stride: usize,
        idx: usize,
    ) -> Result<V::VarMut<'a>>
    where
        V: VarMutSchema,
    {
        if let Some(vw) = V::FIXED_SIZE {
            let val_start = (dir_start + idx * stride + K::SIZE as usize) as u32;
            let child_path = self.var.descend(
                &self.path,
                Span {
                    start: val_start,
                    end: val_start + vw,
                },
                None,
            )?;
            return Ok(V::from_var_path(self.var, child_path));
        }
        let var_used = self.var.var_used();
        let idx_u32 = idx as u32;
        let stride_u32 = stride as u32;
        let (vs, ve) = indexed_map_val_span(
            self.var.active_var(),
            span,
            count,
            stride_u32,
            K::SIZE,
            idx_u32,
            self.var.fixed_base,
        )?;
        let payload_start = dir_end as u32;
        let payload_len = span.end - payload_start;
        let extra = Some(AncestorRun::new(
            span.start + 4 + idx_u32 * stride_u32 + K::SIZE,
            count - idx_u32,
            stride_u32,
            var_used - payload_len,
            true,
        )?);
        let child_path = self
            .var
            .descend(&self.path, Span { start: vs, end: ve }, extra)?;
        Ok(V::from_var_path(self.var, child_path))
    }

    /// Consumes `self` by value, ensures `key` exists (inserting `default` if absent), and returns a nested mutable editor so chained calls avoid Rust temporary-lifetime errors (`E0716`).
    pub fn entry_or_insert(mut self, key: K, default: V::Init<'_>) -> Result<V::VarMut<'a>>
    where
        V: VarMutSchema,
    {
        let stride = map_stride::<K, V>()?;
        if V::FIXED_SIZE.is_none() {
            if stride > AncestorRun::STRIDE_MASK as usize {
                return Err(ErrorKind::InvalidSchema.into());
            }
            self.path.check_descend_extra()?;
        }
        let key_bytes = KeyBytes::encode(&key);
        let key_slice = key_bytes.as_slice();
        if key_slice.len() != K::SIZE as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let (span, count) = self.map_header()?;
        let dir_start = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start, count, stride as u32)? as usize;
        let dir_start = dir_start as usize;
        if dir_end > span.end as usize || (V::FIXED_SIZE.is_some() && dir_end != span.end as usize)
        {
            return Err(Error::new(
                if dir_end > span.end as usize {
                    ErrorKind::Truncated
                } else {
                    ErrorKind::InvalidBoundary
                },
                self.var.fixed_base + span.start,
            ));
        }
        let search = binary_search_map_keys::<K>(
            &self.var.active_var()[dir_start..dir_end],
            count as usize,
            stride,
            key_slice,
            self.var.fixed_base + dir_start as u32,
        )?;
        let idx = match search {
            Ok(idx) => return self.descend_existing(span, count, dir_start, dir_end, stride, idx),
            Err(idx) => idx,
        };
        let val_len = V::measure(&default)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let new_count = count.checked_add(1).ok_or(ErrorKind::ArithmeticOverflow)?;
        if let Some(vw) = V::FIXED_SIZE {
            if val_len != vw {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            let at = (dir_start + idx * stride) as u32;
            let slot = self.var.splice_reserve(
                Span { start: at, end: at },
                stride as u32,
                Some(CountPatch {
                    offset: span.start,
                    new_count,
                }),
                &runs[..n_runs],
            )?;
            let dst = &mut self.var.var[slot.start as usize..slot.end as usize];
            dst[..K::SIZE as usize].copy_from_slice(key_slice);
            V::encode(&default, &mut dst[K::SIZE as usize..]);
            let child_path = self.var.descend(
                &self.path,
                Span {
                    start: slot.start + K::SIZE,
                    end: slot.end,
                },
                None,
            )?;
            return Ok(V::from_var_path(self.var, child_path));
        }
        let payload_start = dir_end as u32;
        let old_payload_len = span.end - payload_start;
        let stride_u32 = stride as u32;
        let idx_u32 = idx as u32;
        let (rel_start, bad_off) = if idx_u32 == 0 {
            (0, span.start)
        } else {
            let prev_off = span.start + 4 + (idx_u32 - 1) * stride_u32 + K::SIZE;
            (read_u32(self.var.active_var(), prev_off)?, prev_off)
        };
        if rel_start > old_payload_len || (idx_u32 == count && rel_start != old_payload_len) {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + bad_off,
            ));
        }
        let new_end = rel_start
            .checked_add(val_len)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let new_payload_len = old_payload_len
            .checked_add(val_len)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let dir_at = span.start + 4 + idx_u32 * stride_u32;
        let val_at = payload_start + rel_start;
        let self_run = if idx_u32 < count {
            Some(DirRun {
                offset: dir_at + K::SIZE,
                count: count - idx_u32,
                stride: stride_u32,
                payload_len: old_payload_len,
                check_monotone: true,
            })
        } else {
            None
        };
        let slot = if stride <= 132 {
            let mut entry_buf = [0u8; 132];
            entry_buf[..K::SIZE as usize].copy_from_slice(key_slice);
            entry_buf[K::SIZE as usize..stride].copy_from_slice(&new_end.to_le_bytes());
            self.var.splice_indexed_reserve(
                Span {
                    start: dir_at,
                    end: dir_at,
                },
                &entry_buf[..stride],
                Span {
                    start: val_at,
                    end: val_at,
                },
                val_len,
                Some(CountPatch {
                    offset: span.start,
                    new_count,
                }),
                &runs[..n_runs],
                self_run,
            )?
        } else {
            splice_indexed_large_map_entry(
                &mut self.var,
                key_slice,
                new_end,
                dir_at,
                val_at,
                val_len,
                CountPatch {
                    offset: span.start,
                    new_count,
                },
                &runs[..n_runs],
                self_run,
            )?
        };
        V::encode(
            &default,
            &mut self.var.var[slot.start as usize..slot.end as usize],
        );
        let new_var_used = self.var.var_used();
        let extra = Some(AncestorRun::new(
            dir_at + K::SIZE,
            new_count - idx_u32,
            stride_u32,
            new_var_used - new_payload_len,
            true,
        )?);
        let child_path = self.var.descend(&self.path, slot, extra)?;
        Ok(V::from_var_path(self.var, child_path))
    }

    /// Inserts or replaces `(key, value)` atomically.
    /// Returns `Ok(true)` if a new key was inserted, or `Ok(false)` if an existing key was updated.
    pub fn insert(&mut self, key: K, value: V::Init<'_>) -> Result<bool> {
        let val_len = V::measure(&value)?;
        let key_bytes = KeyBytes::encode(&key);
        let key_slice = key_bytes.as_slice();
        if key_slice.len() != K::SIZE as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let (span, count) = self.map_header()?;
        let stride = map_stride::<K, V>()?;
        let dir_start = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start, count, stride as u32)? as usize;
        let dir_start = dir_start as usize;
        if dir_end > span.end as usize {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        let search = binary_search_map_keys::<K>(
            &self.var.active_var()[dir_start..dir_end],
            count as usize,
            stride,
            key_slice,
            self.var.fixed_base + dir_start as u32,
        )?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;

        if let Some(vw) = V::FIXED_SIZE {
            if val_len != vw || dir_end != span.end as usize {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            match search {
                Ok(idx) => {
                    let val_start = dir_start + idx * stride + K::SIZE as usize;
                    V::encode(
                        &value,
                        &mut self.var.var[val_start..val_start + vw as usize],
                    );
                    return Ok(false);
                }
                Err(idx) => {
                    let new_count = count.checked_add(1).ok_or(ErrorKind::ArithmeticOverflow)?;
                    let at = (dir_start + idx * stride) as u32;
                    let slot = self.var.splice_reserve(
                        Span { start: at, end: at },
                        stride as u32,
                        Some(CountPatch {
                            offset: span.start,
                            new_count,
                        }),
                        &runs[..n_runs],
                    )?;
                    let dst = &mut self.var.var[slot.start as usize..slot.end as usize];
                    dst[..K::SIZE as usize].copy_from_slice(key_slice);
                    V::encode(&value, &mut dst[K::SIZE as usize..]);
                    return Ok(true);
                }
            }
        }

        // Variable-value indexed map
        let payload_start = dir_end as u32;
        let old_payload_len = span.end - payload_start;
        let stride_u32 = stride as u32;
        match search {
            Ok(idx) => {
                let idx_u32 = idx as u32;
                let (old_vs, old_ve) = indexed_map_val_span(
                    self.var.active_var(),
                    span,
                    count,
                    stride_u32,
                    K::SIZE,
                    idx_u32,
                    self.var.fixed_base,
                )?;
                let rel_start = old_vs - payload_start;
                let new_end = rel_start
                    .checked_add(val_len)
                    .ok_or(ErrorKind::ArithmeticOverflow)?
                    .to_le_bytes();
                let word_at = span.start + 4 + idx_u32 * stride_u32 + K::SIZE;
                let self_run = if idx_u32 + 1 < count {
                    Some(DirRun {
                        offset: word_at + stride_u32,
                        count: count - 1 - idx_u32,
                        stride: stride_u32,
                        payload_len: old_payload_len,
                        check_monotone: true,
                    })
                } else {
                    None
                };
                let slot = self.var.splice_indexed_reserve(
                    Span {
                        start: word_at,
                        end: word_at + 4,
                    },
                    &new_end,
                    Span {
                        start: old_vs,
                        end: old_ve,
                    },
                    val_len,
                    None,
                    &runs[..n_runs],
                    self_run,
                )?;
                V::encode(
                    &value,
                    &mut self.var.var[slot.start as usize..slot.end as usize],
                );
                Ok(false)
            }
            Err(idx) => {
                let new_count = count.checked_add(1).ok_or(ErrorKind::ArithmeticOverflow)?;
                let idx_u32 = idx as u32;
                let (rel_start, bad_off) = if idx_u32 == 0 {
                    (0, span.start)
                } else {
                    let prev_off = span.start + 4 + (idx_u32 - 1) * stride_u32 + K::SIZE;
                    (read_u32(self.var.active_var(), prev_off)?, prev_off)
                };
                if rel_start > old_payload_len || (idx_u32 == count && rel_start != old_payload_len)
                {
                    return Err(Error::new(
                        ErrorKind::InvalidBoundary,
                        self.var.fixed_base + bad_off,
                    ));
                }
                let new_end = rel_start
                    .checked_add(val_len)
                    .ok_or(ErrorKind::ArithmeticOverflow)?;
                let dir_at = span.start + 4 + idx_u32 * stride_u32;
                let val_at = payload_start + rel_start;
                let self_run = if idx_u32 < count {
                    Some(DirRun {
                        offset: dir_at + K::SIZE,
                        count: count - idx_u32,
                        stride: stride_u32,
                        payload_len: old_payload_len,
                        check_monotone: true,
                    })
                } else {
                    None
                };
                let slot = if stride <= 132 {
                    let mut entry_buf = [0u8; 132];
                    entry_buf[..K::SIZE as usize].copy_from_slice(key_slice);
                    entry_buf[K::SIZE as usize..stride].copy_from_slice(&new_end.to_le_bytes());
                    self.var.splice_indexed_reserve(
                        Span {
                            start: dir_at,
                            end: dir_at,
                        },
                        &entry_buf[..stride],
                        Span {
                            start: val_at,
                            end: val_at,
                        },
                        val_len,
                        Some(CountPatch {
                            offset: span.start,
                            new_count,
                        }),
                        &runs[..n_runs],
                        self_run,
                    )?
                } else {
                    splice_indexed_large_map_entry(
                        &mut self.var,
                        key_slice,
                        new_end,
                        dir_at,
                        val_at,
                        val_len,
                        CountPatch {
                            offset: span.start,
                            new_count,
                        },
                        &runs[..n_runs],
                        self_run,
                    )?
                };
                V::encode(
                    &value,
                    &mut self.var.var[slot.start as usize..slot.end as usize],
                );
                Ok(true)
            }
        }
    }

    /// Removes `key` and returns its old value (or `Ok(None)` if absent) atomically.
    pub fn remove(&mut self, key: &K) -> Result<Option<V::Removed>> {
        let key_bytes = KeyBytes::encode(key);
        let key_slice = key_bytes.as_slice();
        let (span, count) = self.map_header()?;
        let stride = map_stride::<K, V>()?;
        let dir_start = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start, count, stride as u32)? as usize;
        let dir_start = dir_start as usize;
        if dir_end > span.end as usize {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        let Ok(idx) = binary_search_map_keys::<K>(
            &self.var.active_var()[dir_start..dir_end],
            count as usize,
            stride,
            key_slice,
            self.var.fixed_base + dir_start as u32,
        )?
        else {
            return Ok(None);
        };
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let cp = Some(CountPatch {
            offset: span.start,
            new_count: count - 1,
        });

        if let Some(vw) = V::FIXED_SIZE {
            if dir_end != span.end as usize {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            let entry_at = dir_start + idx * stride;
            let val_at = entry_at + K::SIZE as usize;
            let removed = V::read_removed(View::inherited(
                &self.var.active_var()[val_at..val_at + vw as usize],
                *V::LAYOUT,
                self.var.fixed_base + val_at as u32,
            )?)?;
            self.var.splice_reserve(
                Span {
                    start: entry_at as u32,
                    end: (entry_at + stride) as u32,
                },
                0,
                cp,
                &runs[..n_runs],
            )?;
            return Ok(Some(removed));
        }

        let idx_u32 = idx as u32;
        let stride_u32 = stride as u32;
        let payload_start = dir_end as u32;
        let old_payload_len = span.end - payload_start;
        let (old_vs, old_ve) = indexed_map_val_span(
            self.var.active_var(),
            span,
            count,
            stride_u32,
            K::SIZE,
            idx_u32,
            self.var.fixed_base,
        )?;
        let removed = V::read_removed(View::inherited(
            &self.var.active_var()[old_vs as usize..old_ve as usize],
            *V::LAYOUT,
            self.var.fixed_base + old_vs,
        )?)?;
        let dir_at = span.start + 4 + idx_u32 * stride_u32;
        let self_run = if idx_u32 + 1 < count {
            Some(DirRun {
                offset: dir_at + stride_u32 + K::SIZE,
                count: count - 1 - idx_u32,
                stride: stride_u32,
                payload_len: old_payload_len,
                check_monotone: true,
            })
        } else {
            None
        };
        self.var.splice_indexed_reserve(
            Span {
                start: dir_at,
                end: dir_at + stride_u32,
            },
            &[],
            Span {
                start: old_vs,
                end: old_ve,
            },
            0,
            cp,
            &runs[..n_runs],
            self_run,
        )?;
        Ok(Some(removed))
    }

    /// Clears all map entries atomically.
    #[inline]
    pub fn clear(&mut self) -> Result<()> {
        let (span, count) = self.map_header()?;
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

    /// Replaces the entire map with strictly sorted `entries` in a single atomic pass (zero writes on `Err`).
    #[inline]
    pub fn replace<'b>(&mut self, entries: &'b [(K, V::Init<'b>)]) -> Result<()> {
        let repl_len = <crate::Map<K, V> as Schema>::measure(&entries)?;
        let span = self.var.resolve_span(&self.path)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let slot = self
            .var
            .splice_reserve(span, repl_len, None, &runs[..n_runs])?;
        <crate::Map<K, V> as Schema>::encode(
            &entries,
            &mut self.var.var[slot.start as usize..slot.end as usize],
        );
        Ok(())
    }
}

impl<'a, K: MapKey, V: Fixed + Schema> VarMapMut<'a, K, V> {
    /// Stack-copy-then-splice atomic upsert: runs `f(&mut val)` on a stack copy of the existing
    /// value (or `default` if absent) BEFORE modifying any account byte.
    pub fn upsert<R>(
        &mut self,
        key: K,
        default: V,
        f: impl FnOnce(&mut V) -> Result<R>,
    ) -> Result<R> {
        let key_bytes = KeyBytes::encode(&key);
        let key_slice = key_bytes.as_slice();
        let (span, count) = self.map_header()?;
        let stride_u32 = K::SIZE
            .checked_add(V::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let stride = stride_u32 as usize;
        let dir_start_u32 = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start_u32, count, stride_u32)? as usize;
        let dir_start = dir_start_u32 as usize;
        if dir_end != span.end as usize {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        match binary_search_map_keys::<K>(
            &self.var.active_var()[dir_start..dir_end],
            count as usize,
            stride,
            key_slice,
            self.var.fixed_base + dir_start as u32,
        )? {
            Ok(idx) => {
                let val_start = dir_start + idx * stride + K::SIZE as usize;
                let mut val = V::decode(&self.var.var[val_start..val_start + V::SIZE as usize])
                    .map_err(|e| e.rebase(self.var.fixed_base + val_start as u32))?;
                let out = f(&mut val)?;
                val.encode_into(&mut self.var.var[val_start..val_start + V::SIZE as usize]);
                Ok(out)
            }
            Err(idx) => {
                let mut val = default;
                let out = f(&mut val)?;
                let new_count = count.checked_add(1).ok_or(ErrorKind::ArithmeticOverflow)?;
                let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
                let at = (dir_start + idx * stride) as u32;
                let slot = self.var.splice_reserve(
                    Span { start: at, end: at },
                    stride as u32,
                    Some(CountPatch {
                        offset: span.start,
                        new_count,
                    }),
                    &runs[..n_runs],
                )?;
                let dst = &mut self.var.var[slot.start as usize..slot.end as usize];
                dst[..K::SIZE as usize].copy_from_slice(key_slice);
                val.encode_into(&mut dst[K::SIZE as usize..]);
                Ok(out)
            }
        }
    }

    /// Removes up to `n` entries from the tail (highest keys) in O(1) via a single splice.
    /// Returns the number of entries actually removed.
    pub fn pop_last_n(&mut self, n: usize) -> Result<usize> {
        let (span, count) = self.map_header()?;
        let to_drop = (count as usize).min(n) as u32;
        if to_drop == 0 {
            return Ok(0);
        }
        let stride = K::SIZE
            .checked_add(V::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let expected_end = checked_u32_mul_add(span.start + 4, count, stride)?;
        if expected_end != span.end {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        let new_count = count - to_drop;
        let cut = checked_u32_mul_add(span.start + 4, new_count, stride)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        self.var.splice_reserve(
            Span {
                start: cut,
                end: span.end,
            },
            0,
            Some(CountPatch {
                offset: span.start,
                new_count,
            }),
            &runs[..n_runs],
        )?;
        Ok(to_drop as usize)
    }

    /// Looks up `key` in a single binary search, decodes its value, and removes the entry
    /// only if `pred(&value)?` returns `true` (writes zero bytes if `pred` returns `false` or `Err`).
    pub fn remove_if(
        &mut self,
        key: &K,
        pred: impl FnOnce(&V) -> Result<bool>,
    ) -> Result<Option<V>> {
        let key_bytes = KeyBytes::encode(key);
        let (span, count) = self.map_header()?;
        let stride_u32 = K::SIZE
            .checked_add(V::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let stride = stride_u32 as usize;
        let dir_start_u32 = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start_u32, count, stride_u32)? as usize;
        let dir_start = dir_start_u32 as usize;
        if dir_end != span.end as usize {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        let Ok(idx) = binary_search_map_keys::<K>(
            &self.var.active_var()[dir_start..dir_end],
            count as usize,
            stride,
            key_bytes.as_slice(),
            self.var.fixed_base + dir_start_u32,
        )?
        else {
            return Ok(None);
        };
        let entry_at = dir_start + idx * stride;
        let val_at = entry_at + K::SIZE as usize;
        let value = V::decode(&self.var.active_var()[val_at..val_at + V::SIZE as usize])
            .map_err(|e| e.rebase(self.var.fixed_base + val_at as u32))?;
        if !pred(&value)? {
            return Ok(None);
        }
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        self.var.splice_reserve(
            Span {
                start: entry_at as u32,
                end: (entry_at + stride) as u32,
            },
            0,
            Some(CountPatch {
                offset: span.start,
                new_count: count - 1,
            }),
            &runs[..n_runs],
        )?;
        Ok(Some(value))
    }

    /// Removes a strictly sorted slice of `keys` in a single forward compaction pass via
    /// Verus-verified `move_bytes` (zero heap, zero writes on `Err`).
    /// Returns the number of keys that were present and removed.
    pub fn remove_sorted(&mut self, keys: &[K]) -> Result<usize> {
        let (span, count) = self.map_header()?;
        let stride_u32 = K::SIZE
            .checked_add(V::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let stride = stride_u32 as usize;
        let dir_start_u32 = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start_u32, count, stride_u32)? as usize;
        let dir_start = dir_start_u32 as usize;
        if dir_end != span.end as usize {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        if keys.is_empty() {
            return Ok(0);
        }

        // Preflight 1: validate caller keys + strict ascending wire order (zero writes).
        let mut prev_key: Option<KeyBytes<'_, K>> = None;
        for key in keys {
            let kb = KeyBytes::encode(key);
            validate_map_query::<K>(kb.as_slice())?;
            if let Some(prev) = &prev_key {
                match crate::readers::compare_keys_fast(prev.as_slice(), kb.as_slice()) {
                    core::cmp::Ordering::Less => {}
                    core::cmp::Ordering::Equal => return Err(ErrorKind::DuplicateKey.into()),
                    core::cmp::Ordering::Greater => return Err(ErrorKind::UnsortedKeys.into()),
                }
            }
            prev_key = Some(kb);
        }

        // Preflight 2: monotone search for matches and validate constrained removed values.
        let active = self.var.active_var();
        let dir_bytes = &active[dir_start..dir_end];
        let mut lo = 0usize;
        let mut found = 0u32;
        for key in keys {
            let kb = KeyBytes::encode(key);
            if let Ok(idx) = binary_search_map_keys_range::<K>(
                dir_bytes,
                lo,
                count as usize,
                stride,
                kb.as_slice(),
                self.var.fixed_base + dir_start_u32,
            )? {
                if !(const { V::UNCONSTRAINED }) {
                    let val_at = dir_start + idx * stride + K::SIZE as usize;
                    let _ = V::decode(&active[val_at..val_at + V::SIZE as usize])
                        .map_err(|e| e.rebase(self.var.fixed_base + val_at as u32))?;
                }
                found += 1;
                lo = idx + 1;
            }
        }
        if found == 0 {
            return Ok(0);
        }
        if found == count {
            self.clear()?;
            return Ok(found as usize);
        }

        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let shrink_bytes = found
            .checked_mul(stride_u32)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let cp = CountPatch {
            offset: span.start,
            new_count: count - found,
        };
        if self.var.var.len() > u32::MAX as usize {
            return Err(Error::new(ErrorKind::ArithmeticOverflow, 0));
        }
        if n_runs > 0 {
            blubber_core::splice::preflight_dir_runs(
                active,
                &runs[..n_runs],
                -(shrink_bytes as i64),
                span.start + 4,
                Some(cp),
            )
            .map_err(|e| rebase_var_err(e, self.var.fixed_base))?;
        }

        // Pass 2: compact surviving runs leftward in 1 linear pass via Verus-verified move_bytes.
        let mut read_idx = 0usize;
        let mut write_idx = 0usize;
        let mut first_gap = false;
        let count_usize = count as usize;
        for key in keys {
            let kb = KeyBytes::encode(key);
            let search = binary_search_map_keys_range::<K>(
                &self.var.var[dir_start..dir_end],
                read_idx,
                count_usize,
                stride,
                kb.as_slice(),
                self.var.fixed_base + dir_start_u32,
            )?;
            if let Ok(idx) = search {
                if !first_gap {
                    write_idx = idx;
                    read_idx = idx + 1;
                    first_gap = true;
                } else {
                    if idx > read_idx {
                        let src_start = dir_start_u32 + (read_idx as u32) * stride_u32;
                        let src_end = dir_start_u32 + (idx as u32) * stride_u32;
                        let dst = dir_start_u32 + (write_idx as u32) * stride_u32;
                        blubber_core::move_bytes(
                            self.var.var,
                            Span {
                                start: src_start,
                                end: src_end,
                            },
                            dst,
                        )?;
                        write_idx += idx - read_idx;
                    }
                    read_idx = idx + 1;
                }
            }
        }
        if count_usize > read_idx {
            let src_start = dir_start_u32 + (read_idx as u32) * stride_u32;
            let dst = dir_start_u32 + (write_idx as u32) * stride_u32;
            blubber_core::move_bytes(
                self.var.var,
                Span {
                    start: src_start,
                    end: span.end,
                },
                dst,
            )?;
            write_idx += count_usize - read_idx;
        }
        let new_end = dir_start_u32 + (write_idx as u32) * stride_u32;
        self.var.splice_reserve(
            Span {
                start: new_end,
                end: span.end,
            },
            0,
            Some(cp),
            &runs[..n_runs],
        )?;
        Ok(found as usize)
    }

    /// Inserts a strictly sorted slice of `(key, value)` pairs in a single backward merge pass via
    /// Verus-verified `splice_reserve` + `move_bytes` (zero heap, zero writes on `Err`).
    /// Existing keys are left untouched; returns the number of newly inserted entries.
    pub fn extend_sorted(&mut self, entries: &[(K, V::Init<'_>)]) -> Result<usize> {
        let (span, count) = self.map_header()?;
        let stride_u32 = K::SIZE
            .checked_add(V::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let stride = stride_u32 as usize;
        let dir_start_u32 = span.start + 4;
        let dir_end = checked_u32_mul_add(dir_start_u32, count, stride_u32)? as usize;
        let dir_start = dir_start_u32 as usize;
        if dir_end != span.end as usize {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        if entries.is_empty() {
            return Ok(0);
        }

        // Preflight 1: validate caller entries (strictly ascending keys + fixed value size).
        let mut prev_key: Option<KeyBytes<'_, K>> = None;
        for (key, val) in entries {
            let kb = KeyBytes::encode(key);
            validate_map_query::<K>(kb.as_slice())?;
            if let Some(prev) = &prev_key {
                match crate::readers::compare_keys_fast(prev.as_slice(), kb.as_slice()) {
                    core::cmp::Ordering::Less => {}
                    core::cmp::Ordering::Equal => return Err(ErrorKind::DuplicateKey.into()),
                    core::cmp::Ordering::Greater => return Err(ErrorKind::UnsortedKeys.into()),
                }
            }
            if V::measure(val)? != V::SIZE {
                return Err(ErrorKind::InvalidBoundary.into());
            }
            prev_key = Some(kb);
        }

        // Preflight 2: mirror Pass 2's exact right-to-left search order so even unsorted/corrupt
        // buffers opened via `edit_unchecked` probe identical indices (zero post-splice errors,
        // preserving Theorem A and `write_end == old_end`).
        let dir_bytes = &self.var.active_var()[dir_start..dir_end];
        let mut sim_end = count as usize;
        let mut to_insert = 0u32;
        for (key, _) in entries.iter().rev() {
            let kb = KeyBytes::encode(key);
            if let Err(ins) = binary_search_map_keys_range::<K>(
                &dir_bytes[..sim_end * stride],
                0,
                sim_end,
                stride,
                kb.as_slice(),
                self.var.fixed_base + dir_start_u32,
            )? {
                to_insert = to_insert
                    .checked_add(1)
                    .ok_or(ErrorKind::ArithmeticOverflow)?;
                sim_end = ins;
            }
        }
        if to_insert == 0 {
            return Ok(0);
        }

        let new_count = count
            .checked_add(to_insert)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let grow_bytes = to_insert
            .checked_mul(stride_u32)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;

        // Reserve tail space & patch count + ancestor DirRuns atomically BEFORE merging (Theorem A!).
        let _ = self.var.splice_reserve(
            Span {
                start: span.end,
                end: span.end,
            },
            grow_bytes,
            Some(CountPatch {
                offset: span.start,
                new_count,
            }),
            &runs[..n_runs],
        )?;

        // Pass 2: single right-to-left merge moving each surviving run at most once.
        let kw = K::SIZE as usize;
        let mut old_end = count as usize;
        let mut write_end = new_count as usize;
        for (key, val) in entries.iter().rev() {
            let kb = KeyBytes::encode(key);
            let search = binary_search_map_keys_range::<K>(
                &self.var.var[dir_start..dir_start + old_end * stride],
                0,
                old_end,
                stride,
                kb.as_slice(),
                self.var.fixed_base + dir_start_u32,
            )?;
            if let Err(ins) = search {
                let run_len = old_end - ins;
                if run_len > 0 {
                    write_end -= run_len;
                    let src_start = dir_start_u32 + (ins as u32) * stride_u32;
                    let src_end = dir_start_u32 + (old_end as u32) * stride_u32;
                    let dst = dir_start_u32 + (write_end as u32) * stride_u32;
                    blubber_core::move_bytes(
                        self.var.var,
                        Span {
                            start: src_start,
                            end: src_end,
                        },
                        dst,
                    )?;
                    old_end = ins;
                }
                write_end -= 1;
                let at = dir_start + write_end * stride;
                let dst = &mut self.var.var[at..at + stride];
                dst[..kw].copy_from_slice(kb.as_slice());
                V::encode(val, &mut dst[kw..]);
                if write_end == old_end {
                    break;
                }
            }
        }
        Ok(to_insert as usize)
    }

    /// Visits every `(key, FixedCell<V>)` pair in sorted key order for in-place updates.
    pub fn for_each_mut(
        &mut self,
        mut f: impl FnMut(K, FixedCell<'_, V>) -> Result<()>,
    ) -> Result<()> {
        let (span, count) = self.map_header()?;
        let stride_u32 = K::SIZE
            .checked_add(V::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let stride = stride_u32 as usize;
        let kw = K::SIZE as usize;
        let vw = V::SIZE as usize;
        let start_u32 = span.start + 4;
        let end = checked_u32_mul_add(start_u32, count, stride_u32)? as usize;
        let start = start_u32 as usize;
        if end != span.end as usize {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        let base = self.var.fixed_base;
        for i in 0..count as usize {
            let entry_at = start + i * stride;
            let key = K::decode_key(&self.var.var[entry_at..entry_at + kw])
                .map_err(|e| e.rebase(base + entry_at as u32))?;
            let val_at = entry_at + kw;
            let cell = FixedCell::new(&mut self.var.var[val_at..val_at + vw], base + val_at as u32);
            f(key, cell)?;
        }
        Ok(())
    }

    /// Consumes this map handle by value so chained calls avoid Rust temporary-lifetime errors (`E0716`)
    /// and returns a direct random-access mutable guard over the fixed-stride entries.
    #[inline]
    pub fn fixed_mut(self) -> Result<SliceFixedMapMut<'a, K, V>> {
        if K::SIZE == 0 || V::SIZE == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        let (span, count) = self.map_header()?;
        let stride = K::SIZE
            .checked_add(V::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let start = span.start + 4;
        let expected_end = checked_u32_mul_add(start, count, stride)?;
        if expected_end != span.end {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        let base = self.var.fixed_base + start;
        Ok(SliceFixedMapMut {
            bytes: &mut self.var.var[start as usize..span.end as usize],
            base,
            _marker: PhantomData,
        })
    }
}

/// Direct random-access mutable view over a fixed-value map (in-place without heap allocation).
pub struct SliceFixedMapMut<'a, K: MapKey, V: Fixed> {
    bytes: &'a mut [u8],
    base: u32,
    _marker: PhantomData<(K, V)>,
}

impl<'a, K: MapKey, V: Fixed> SliceFixedMapMut<'a, K, V> {
    /// Wraps a contiguous fixed-stride map payload (must be an exact multiple of `K::SIZE + V::SIZE`).
    #[inline(always)]
    pub fn from_payload(bytes: &'a mut [u8], base: u32) -> Result<Self> {
        let len_u32 = u32::try_from(bytes.len()).map_err(|_| ErrorKind::ArithmeticOverflow)?;
        let _ = base
            .checked_add(len_u32)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        if K::SIZE == 0 || V::SIZE == 0 {
            return Err(Error::new(ErrorKind::InvalidBoundary, base));
        }
        let stride = K::SIZE
            .checked_add(V::SIZE)
            .ok_or(ErrorKind::ArithmeticOverflow)? as usize;
        #[allow(clippy::manual_is_multiple_of)]
        if bytes.len() % stride != 0 {
            return Err(Error::new(ErrorKind::InvalidBoundary, base));
        }
        Ok(Self {
            bytes,
            base,
            _marker: PhantomData,
        })
    }

    #[inline(always)]
    fn stride() -> usize {
        K::SIZE
            .checked_add(V::SIZE)
            .expect("fixed map stride fits u32") as usize
    }

    /// Returns the number of entries.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.bytes.len() / Self::stride()
    }

    /// Returns whether the map is empty.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Overwrites every value in place with `value` without decoding or copying keys.
    #[inline(always)]
    pub fn fill_values(&mut self, value: V) {
        let kw = K::SIZE as usize;
        let stride = Self::stride();
        for entry in self.bytes.chunks_exact_mut(stride) {
            value.encode_into(&mut entry[kw..]);
        }
    }

    /// Searches for `key` and returns its slot index if present.
    #[inline]
    pub fn search(&self, key: &K) -> Result<Option<usize>> {
        let key_bytes = KeyBytes::encode(key);
        Ok(binary_search_map_keys::<K>(
            self.bytes,
            self.len(),
            Self::stride(),
            key_bytes.as_slice(),
            self.base,
        )?
        .ok())
    }

    /// Reads the value for `key`.
    #[inline]
    pub fn get(&self, key: &K) -> Result<Option<V>> {
        let Some(idx) = self.search(key)? else {
            return Ok(None);
        };
        let val_start = idx * Self::stride() + K::SIZE as usize;
        V::decode(&self.bytes[val_start..val_start + V::SIZE as usize])
            .map(Some)
            .map_err(|e| e.rebase(self.base + val_start as u32))
    }

    /// Borrows a direct mutable cell for `key`.
    #[inline]
    pub fn get_mut(&mut self, key: &K) -> Result<Option<FixedCell<'_, V>>> {
        let Some(idx) = self.search(key)? else {
            return Ok(None);
        };
        let val_start = idx * Self::stride() + K::SIZE as usize;
        Ok(Some(FixedCell::new(
            &mut self.bytes[val_start..val_start + V::SIZE as usize],
            self.base + val_start as u32,
        )))
    }

    /// Looks up `N` distinct keys in O(N log len) and borrows their values mutably
    /// without heap allocation or `unsafe`.
    #[inline]
    pub fn get_disjoint_mut<const N: usize>(
        &mut self,
        keys: [&K; N],
    ) -> Result<[FixedCell<'_, V>; N]> {
        let mut indices = [0usize; N];
        let mut i = 0;
        while i < N {
            let Some(idx) = self.search(keys[i])? else {
                return Err(ErrorKind::MissingKey.into());
            };
            indices[i] = idx;
            i += 1;
        }
        self.get_disjoint_by_index_mut(indices)
    }

    /// Borrows `N` mutually distinct map values by slot index (zero `unsafe`, zero heap).
    #[inline]
    pub fn get_disjoint_by_index_mut<const N: usize>(
        &mut self,
        indices: [usize; N],
    ) -> Result<[FixedCell<'_, V>; N]> {
        check_disjoint_indices(indices, self.len())?;
        let stride = Self::stride();
        let kw = K::SIZE as usize;
        let vw = V::SIZE as usize;
        let ranges = core::array::from_fn::<_, N, _>(|k| {
            let start = indices[k] * stride + kw;
            start..start + vw
        });
        let slices = self
            .bytes
            .get_disjoint_mut(ranges)
            .map_err(|_| ErrorKind::DuplicateIndex)?;
        let base = self.base;
        let mut iter = indices.into_iter();
        Ok(slices.map(|slice| {
            let idx = iter.next().unwrap_or(0);
            FixedCell::new(slice, base + (idx * stride + kw) as u32)
        }))
    }
}

#[inline(always)]
fn map_stride<K: MapKey, V: Schema>() -> Result<usize> {
    let tail = V::FIXED_SIZE.unwrap_or(4);
    K::SIZE
        .checked_add(tail)
        .map(|s| s as usize)
        .ok_or_else(|| ErrorKind::ArithmeticOverflow.into())
}

/// Cold path for variable-value map inserts with keys wider than 128 bytes.
/// Kept `#[inline(never)]` so hot SBF callers pay 0 stack bytes.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn splice_indexed_large_map_entry(
    var: &mut VarSlice<'_>,
    key_slice: &[u8],
    new_end: u32,
    dir_at: u32,
    val_at: u32,
    val_len: u32,
    count_patch: CountPatch,
    ancestor_runs: &[DirRun],
    self_run: Option<DirRun>,
) -> Result<Span> {
    let stride = key_slice
        .len()
        .checked_add(4)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    #[cfg(feature = "alloc")]
    {
        let mut buf = alloc::vec::Vec::new();
        buf.try_reserve_exact(stride)
            .map_err(|_| ErrorKind::Allocation)?;
        buf.extend_from_slice(key_slice);
        buf.extend_from_slice(&new_end.to_le_bytes());
        var.splice_indexed_reserve(
            Span {
                start: dir_at,
                end: dir_at,
            },
            &buf,
            Span {
                start: val_at,
                end: val_at,
            },
            val_len,
            Some(count_patch),
            ancestor_runs,
            self_run,
        )
    }
    #[cfg(not(feature = "alloc"))]
    {
        let mut buf = [0u8; 516];
        if stride > buf.len() {
            return Err(ErrorKind::InvalidSchema.into());
        }
        buf[..key_slice.len()].copy_from_slice(key_slice);
        buf[key_slice.len()..stride].copy_from_slice(&new_end.to_le_bytes());
        var.splice_indexed_reserve(
            Span {
                start: dir_at,
                end: dir_at,
            },
            &buf[..stride],
            Span {
                start: val_at,
                end: val_at,
            },
            val_len,
            Some(count_patch),
            ancestor_runs,
            self_run,
        )
    }
}

#[inline(always)]
fn validate_map_query<K: MapKey>(query: &[u8]) -> Result<()> {
    if query.len() != K::SIZE as usize {
        return Err(ErrorKind::InvalidBoundary.into());
    }
    if !(const { is_unrestricted_key::<K>() }) {
        K::decode_key(query).map_err(|error| match error {
            Error::Fault { kind, .. } => kind.into(),
            error => error,
        })?;
    }
    Ok(())
}

#[inline]
fn binary_search_map_keys<K: MapKey>(
    dir_bytes: &[u8],
    count: usize,
    stride: usize,
    query: &[u8],
    base: u32,
) -> Result<core::result::Result<usize, usize>> {
    binary_search_map_keys_range::<K>(dir_bytes, 0, count, stride, query, base)
}

#[inline]
fn binary_search_map_keys_range<K: MapKey>(
    dir_bytes: &[u8],
    lo: usize,
    hi: usize,
    stride: usize,
    query: &[u8],
    base: u32,
) -> Result<core::result::Result<usize, usize>> {
    validate_map_query::<K>(query)?;
    let kw = K::SIZE as usize;
    if const { is_unrestricted_key::<K>() } {
        return Ok(crate::readers::search_key_bytes_range(
            dir_bytes, lo, hi, stride, kw, query,
        ));
    }
    let mut lo = lo;
    let mut hi = hi;
    while lo < hi {
        let mid = lo + ((hi - lo) >> 1);
        let at = mid * stride;
        let cand = &dir_bytes[at..at + kw];
        K::decode_key(cand).map_err(|e| e.rebase(base + at as u32))?;
        match crate::readers::compare_keys_fast(cand, query) {
            core::cmp::Ordering::Equal => return Ok(Ok(mid)),
            core::cmp::Ordering::Less => lo = mid + 1,
            core::cmp::Ordering::Greater => hi = mid,
        }
    }
    Ok(Err(lo))
}

fn indexed_map_val_span(
    active: &[u8],
    span: Span,
    count: u32,
    stride: u32,
    kw: u32,
    idx: u32,
    err_base: u32,
) -> Result<(u32, u32)> {
    let payload_start = checked_u32_mul_add(span.start + 4, count, stride)?;
    if payload_start > span.end {
        return Err(Error::new(ErrorKind::Truncated, err_base + span.start));
    }
    let (start, end) = dir_entry_span(
        active,
        span.start + 4,
        payload_start,
        span.end - payload_start,
        idx,
        count,
        stride,
        kw,
        false,
    )
    .map_err(|e| rebase_var_err(e, err_base))?;
    if idx + 1 == count && end != span.end {
        let word_off = checked_u32_mul_add(span.start + 4, idx, stride)?
            .checked_add(kw)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        return Err(Error::new(ErrorKind::InvalidBoundary, word_off).rebase(err_base));
    }
    Ok((start, end))
}
