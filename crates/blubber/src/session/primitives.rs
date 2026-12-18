//! Direct fixed-cell editor and primitive variable-field editors (`Str`, `Option`, `Value`).

use core::marker::PhantomData;

use super::{RecordBuf, VarMutSchema, VarPath, VarSlice};
use crate::{Error, ErrorKind, Fixed, Result, Schema};
use blubber_core::{Layout, Span, MAX_DEPTH};

// ============================================================================
// Direct fixed cell (used by `get_mut` and `get_disjoint_mut<const N>`)
// ============================================================================

/// Exclusive direct editor over a fixed-width slot `&'a mut [u8]` of exact length `T::SIZE`.
pub struct FixedCell<'a, T: Fixed> {
    bytes: &'a mut [u8],
    base: u32,
    _marker: PhantomData<T>,
}

impl<'a, T: Fixed> FixedCell<'a, T> {
    #[inline(always)]
    pub(crate) fn new(bytes: &'a mut [u8], base: u32) -> Self {
        Self {
            bytes,
            base,
            _marker: PhantomData,
        }
    }

    /// Constructs a fixed-cell editor from an exact-width mutable slice and account-relative offset.
    #[doc(hidden)]
    #[inline(always)]
    pub fn from_parts(bytes: &'a mut [u8], base: u32) -> Self {
        Self::new(bytes, base)
    }

    /// Decodes the current value (validates constrained bit domains such as `bool` or `f32`).
    #[inline(always)]
    pub fn get(&self) -> Result<T> {
        T::decode(self.bytes).map_err(|e| e.rebase(self.base))
    }

    /// Reads an unconstrained fixed value infallibly without `Result`.
    #[inline(always)]
    pub fn get_unconstrained(&self) -> T {
        const {
            assert!(
                T::UNCONSTRAINED,
                "get_unconstrained requires unconstrained Fixed type"
            );
        }
        T::decode(self.bytes).expect("unconstrained Fixed decode is infallible")
    }

    /// Overwrites the slot with `value`.
    #[inline(always)]
    pub fn set(&mut self, value: T) {
        value.encode_into(self.bytes);
    }

    /// Decodes the current value to a stack copy, applies `f`, and writes it back.
    #[inline(always)]
    pub fn update(&mut self, f: impl FnOnce(&mut T)) -> Result<()> {
        let mut val = self.get()?;
        f(&mut val);
        self.set(val);
        Ok(())
    }

    /// Decodes the current value to a stack copy, applies fallible `f`, and writes back only on `Ok`.
    #[inline(always)]
    pub fn try_update<R>(&mut self, f: impl FnOnce(&mut T) -> Result<R>) -> Result<R> {
        let mut val = self.get()?;
        let out = f(&mut val)?;
        self.set(val);
        Ok(out)
    }
}

/// Exclusive direct editor over a fixed-width [`Schema`] slot `&'a mut [u8]`.
///
/// Used by `split_fixed_mut()` / `split_mut()` for user-defined fixed-width
/// structs, enums, or records whose [`Schema::FIXED_SIZE`] is `Some(width)`.
pub struct SchemaFixedCell<'a, S: Schema> {
    bytes: &'a mut [u8],
    base: u32,
    _marker: PhantomData<S>,
}

impl<'a, S: Schema> SchemaFixedCell<'a, S> {
    #[doc(hidden)]
    #[inline(always)]
    pub fn from_parts(bytes: &'a mut [u8], base: u32) -> Self {
        Self {
            bytes,
            base,
            _marker: PhantomData,
        }
    }

    /// Reads this fixed-width schema field, rebasing faults to its account offset.
    #[inline(always)]
    pub fn get(&self) -> Result<S::Read<'_>> {
        S::read_region(self.bytes, *S::LAYOUT, self.base)
    }

    /// Overwrites this fixed-width schema field atomically in place.
    #[inline(always)]
    pub fn set(&mut self, value: S::Init<'_>) -> Result<()> {
        let width = S::FIXED_SIZE.ok_or(ErrorKind::InvalidSchema)?;
        if S::measure(&value)? != width || self.bytes.len() != width as usize {
            return Err(Error::new(ErrorKind::InvalidBoundary, self.base));
        }
        S::encode(&value, self.bytes);
        Ok(())
    }
}

/// Advances a remaining fixed-prefix slice by `T::SIZE` bytes and yields a disjoint [`FixedCell`].
#[doc(hidden)]
#[inline(always)]
pub fn take_fixed_cell<'a, T: Fixed>(rest: &mut &'a mut [u8], base: &mut u32) -> FixedCell<'a, T> {
    let width = T::SIZE;
    let full = core::mem::take(rest);
    let (head, tail) = full.split_at_mut(width as usize);
    *rest = tail;
    let cell_base = *base;
    *base += width;
    FixedCell::from_parts(head, cell_base)
}

/// Compile-time selector mapping generic fields in `split_fixed_mut()` to either
/// [`SchemaFixedCell`] (when fixed) or `()` (when variable).
#[doc(hidden)]
pub trait GenericSplitFixed<'a, S: Schema> {
    /// Disjoint cell type exposed on `<Name>FixedMut<'a>`.
    type Cell;

    /// Consumes `S::FIXED_SIZE` bytes when fixed, or does nothing when variable.
    fn take(rest: &mut &'a mut [u8], base: &mut u32) -> Self::Cell;
}

/// Type-level boolean dispatch for [`GenericSplitFixed`].
#[doc(hidden)]
pub struct SplitFixedSelect<const IS_FIXED: bool>;

impl<'a, S: Schema> GenericSplitFixed<'a, S> for SplitFixedSelect<true> {
    type Cell = SchemaFixedCell<'a, S>;

    #[inline(always)]
    fn take(rest: &mut &'a mut [u8], base: &mut u32) -> SchemaFixedCell<'a, S> {
        let width = S::FIXED_SIZE.expect("fixed schema width");
        let full = core::mem::take(rest);
        let (head, tail) = full.split_at_mut(width as usize);
        *rest = tail;
        let cell_base = *base;
        *base += width;
        SchemaFixedCell::from_parts(head, cell_base)
    }
}

impl<'a, S: Schema> GenericSplitFixed<'a, S> for SplitFixedSelect<false> {
    type Cell = ();

    #[inline(always)]
    fn take(_rest: &mut &'a mut [u8], _base: &mut u32) {}
}

// ============================================================================
// VarStrMut
// ============================================================================

/// Mutable editor over any `Str` field (root or nested).
pub struct VarStrMut<'a> {
    pub(crate) var: VarSlice<'a>,
    pub(crate) path: VarPath,
}

impl<'a> VarStrMut<'a> {
    /// Borrows the current UTF-8 string after validating UTF-8.
    #[inline]
    pub fn as_str(&self) -> Result<&str> {
        let span = self.var.resolve_span(&self.path)?;
        let bytes = &self.var.active_var()[span.start as usize..span.end as usize];
        core::str::from_utf8(bytes).map_err(|e| {
            Error::new(ErrorKind::InvalidUtf8, e.valid_up_to() as u32)
                .rebase(self.var.fixed_base + span.start)
        })
    }

    /// Replaces the entire string atomically.
    #[inline]
    pub fn set(&mut self, value: &str) -> Result<()> {
        let span = self.var.resolve_span(&self.path)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        self.var
            .splice_bytes(span, value.as_bytes(), None, &runs[..n_runs])?;
        Ok(())
    }

    /// Appends `suffix` to the end of the string atomically.
    #[inline]
    pub fn append(&mut self, suffix: &str) -> Result<()> {
        let span = self.var.resolve_span(&self.path)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        self.var.splice_bytes(
            Span {
                start: span.end,
                end: span.end,
            },
            suffix.as_bytes(),
            None,
            &runs[..n_runs],
        )?;
        Ok(())
    }

    /// Alias for [`Self::append`].
    #[inline]
    pub fn push_str(&mut self, suffix: &str) -> Result<()> {
        self.append(suffix)
    }

    /// Truncates the string to `new_len` bytes (must land on a UTF-8 char boundary).
    #[inline]
    pub fn truncate(&mut self, new_len: usize) -> Result<()> {
        let span = self.var.resolve_span(&self.path)?;
        let cur_len = (span.end - span.start) as usize;
        if new_len >= cur_len {
            return Ok(());
        }
        let bytes = &self.var.active_var()[span.start as usize..span.end as usize];
        let s = core::str::from_utf8(bytes).map_err(|e| {
            Error::new(ErrorKind::InvalidUtf8, e.valid_up_to() as u32)
                .rebase(self.var.fixed_base + span.start)
        })?;
        if !s.is_char_boundary(new_len) {
            return Err(Error::new(
                ErrorKind::Utf8Boundary,
                self.var.fixed_base + span.start + new_len as u32,
            ));
        }
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        self.var.splice_reserve(
            Span {
                start: span.start + new_len as u32,
                end: span.end,
            },
            0,
            None,
            &runs[..n_runs],
        )?;
        Ok(())
    }

    /// Clears the string to empty atomically.
    #[inline]
    pub fn clear(&mut self) -> Result<()> {
        self.set("")
    }
}

// ============================================================================
// VarValueMut (generic variable field: nested structs, enums, custom schemas)
// ============================================================================

/// Mutable editor over any generic variable field `T`.
pub struct VarValueMut<'a, T: Schema> {
    var: VarSlice<'a>,
    path: VarPath,
    _marker: PhantomData<T>,
}

impl<'a, T: Schema> VarValueMut<'a, T> {
    #[doc(hidden)]
    #[inline(always)]
    pub fn from_parts(var: VarSlice<'a>, path: VarPath) -> Self {
        Self {
            var,
            path,
            _marker: PhantomData,
        }
    }

    /// Reads the current field value.
    #[inline]
    pub fn get(&self) -> Result<T::Read<'_>> {
        let span = self.var.resolve_span(&self.path)?;
        let slice = &self.var.active_var()[span.start as usize..span.end as usize];
        T::read_region(slice, *T::LAYOUT, self.var.fixed_base + span.start)
    }

    /// Replaces the entire field with `value` atomically (zero writes on `Err`).
    #[inline]
    pub fn set(&mut self, value: T::Init<'_>) -> Result<()> {
        let repl_len = T::measure(&value)?;
        let span = self.var.resolve_span(&self.path)?;
        if let Some(w) = T::FIXED_SIZE {
            if repl_len != w || span.end - span.start != w {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
            T::encode(
                &value,
                &mut self.var.var[span.start as usize..span.end as usize],
            );
            return Ok(());
        }
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let slot = self
            .var
            .splice_reserve(span, repl_len, None, &runs[..n_runs])?;
        T::encode(
            &value,
            &mut self.var.var[slot.start as usize..slot.end as usize],
        );
        Ok(())
    }

    /// Reads the leading 1-byte discriminant tag of a tagged enum field.
    #[inline]
    pub fn tag(&self) -> Result<u8> {
        let span = self.var.resolve_span(&self.path)?;
        let region = &self.var.active_var()[span.start as usize..span.end as usize];
        region
            .first()
            .copied()
            .ok_or_else(|| Error::new(ErrorKind::Truncated, self.var.fixed_base + span.start))
    }

    #[inline]
    fn descend_variant(mut self, expected_tag: u8) -> Result<(VarSlice<'a>, VarPath, Layout)> {
        if T::FIXED_SIZE.is_some() {
            return Err(ErrorKind::InvalidSchema.into());
        }
        let span = self.var.resolve_span(&self.path)?;
        let region = &self.var.active_var()[span.start as usize..span.end as usize];
        let (payload_span, child_layout) =
            blubber_core::project_enum_payload(region, T::LAYOUT, expected_tag)
                .map_err(|e| e.rebase(self.var.fixed_base + span.start))?;
        let child_path = self.var.descend(
            &self.path,
            Span {
                start: span.start + payload_span.start,
                end: span.start + payload_span.end,
            },
            None,
        )?;
        Ok((self.var, child_path, child_layout))
    }

    /// Consumes `self`, asserts leading tag == `expected_tag`, and descends into its single-payload
    /// variant `P` so chained calls avoid Rust temporary-lifetime errors (`E0716`) and wide-enum stack growth.
    #[inline]
    pub fn into_variant_payload<P: VarMutSchema>(self, expected_tag: u8) -> Result<P::VarMut<'a>> {
        let (var, child_path, child_layout) = self.descend_variant(expected_tag)?;
        if !layouts_compatible(&child_layout, P::LAYOUT, MAX_DEPTH) {
            return Err(ErrorKind::InvalidSchema.into());
        }
        Ok(P::from_var_path(var, child_path))
    }

    /// Consumes `self`, asserts leading tag == `expected_tag`, and opens a struct-variant [`RecordBuf`].
    #[inline]
    pub fn into_variant_record(
        self,
        expected_tag: u8,
        fixed_len: u32,
        var_count: u16,
    ) -> Result<RecordBuf<'a>> {
        let (var, child_path, child_layout) = self.descend_variant(expected_tag)?;
        let (fixed_bytes, nv) = match child_layout {
            Layout::Flat(_) if child_layout.flat_header(0) == Some(9) => (
                child_layout.flat_header(1).unwrap_or(0),
                child_layout.flat_header(4).unwrap_or(0) as usize,
            ),
            Layout::Struct {
                fixed_bytes,
                variable,
                ..
            } => (fixed_bytes, variable.len()),
            _ => return Err(ErrorKind::InvalidSchema.into()),
        };
        if fixed_bytes != fixed_len || nv != var_count as usize {
            return Err(ErrorKind::InvalidSchema.into());
        }
        Ok(RecordBuf::new(var, child_path, fixed_len, var_count))
    }
}

fn layout_leaf(layout: &Layout) -> Option<(u32, u32)> {
    use blubber_core::Leaf;
    match layout {
        Layout::Flat(_) => {
            let tag = layout.flat_header(0)?;
            if matches!(tag, 1..=4 | 13..=14) {
                Some((tag, layout.flat_header(1)?))
            } else {
                None
            }
        }
        Layout::Leaf(leaf) => Some(match *leaf {
            Leaf::Unsigned(n) => (1, u32::from(n)),
            Leaf::Signed(n) => (2, u32::from(n)),
            Leaf::Bool => (3, 1),
            Leaf::Raw(n) => (4, n),
            Leaf::F32 => (13, 4),
            Leaf::F64 => (14, 8),
            _ => return None,
        }),
        _ => None,
    }
}

fn layout_map_parts(layout: &Layout) -> Option<(u32, u32, Layout)> {
    use blubber_core::KeyDomain;
    match layout {
        Layout::Flat(_) if layout.flat_header(0) == Some(8) => Some((
            layout.flat_header(6)?,
            layout.flat_header(7)?,
            layout.flat_child(0, true)?,
        )),
        Layout::Map { key, value } => {
            let domain = match key.domain {
                KeyDomain::Unsigned => 1,
                KeyDomain::Signed => 2,
                KeyDomain::Bool => 3,
                KeyDomain::Raw => 4,
                _ => return None,
            };
            Some((key.width, domain, **value))
        }
        _ => None,
    }
}

fn layout_struct_meta(layout: &Layout) -> Option<(u32, usize, usize)> {
    match layout {
        Layout::Flat(_) if layout.flat_header(0) == Some(9) => Some((
            layout.flat_header(1)?,
            layout.flat_header(3)? as usize,
            layout.flat_header(4)? as usize,
        )),
        Layout::Struct {
            fixed_bytes,
            fixed,
            variable,
        } => Some((*fixed_bytes, fixed.len(), variable.len())),
        _ => None,
    }
}

fn layout_struct_field(layout: &Layout, index: usize, variable: bool) -> Option<(u32, Layout)> {
    match layout {
        Layout::Flat(_) => {
            let (_, offset, child) = layout.flat_field(index, variable)?;
            Some((offset, child))
        }
        Layout::Struct {
            fixed,
            variable: vars,
            ..
        } => {
            if variable {
                vars.get(index).map(|f| (0, *f.layout))
            } else {
                fixed.get(index).map(|f| (f.offset, *f.layout))
            }
        }
        _ => None,
    }
}

fn layouts_compatible(a: &Layout, b: &Layout, depth: usize) -> bool {
    if depth == 0 {
        return false;
    }
    let tag_a = a.tag();
    let tag_b = b.tag();
    if tag_a <= 4 || tag_a == 13 || tag_a == 14 {
        return layout_leaf(a) == layout_leaf(b);
    }
    if tag_a != tag_b {
        return false;
    }
    match tag_a {
        5 => true,
        6 => {
            let ca = match a {
                Layout::Flat(_) => a.flat_child(0, true),
                Layout::Option { value } => Some(**value),
                _ => None,
            };
            let cb = match b {
                Layout::Flat(_) => b.flat_child(0, true),
                Layout::Option { value } => Some(**value),
                _ => None,
            };
            matches!((ca, cb), (Some(va), Some(vb)) if layouts_compatible(&va, &vb, depth - 1))
        }
        15 => {
            let pa = match a {
                Layout::Flat(_) => a.flat_header(1).zip(a.flat_child(0, true)),
                Layout::FixedOption { width, value } => Some((*width, **value)),
                _ => None,
            };
            let pb = match b {
                Layout::Flat(_) => b.flat_header(1).zip(b.flat_child(0, true)),
                Layout::FixedOption { width, value } => Some((*width, **value)),
                _ => None,
            };
            matches!((pa, pb), (Some((wa, va)), Some((wb, vb))) if wa == wb && layouts_compatible(&va, &vb, depth - 1))
        }
        7 => {
            let ca = match a {
                Layout::Flat(_) => a.flat_child(0, true),
                Layout::List { element } => Some(**element),
                _ => None,
            };
            let cb = match b {
                Layout::Flat(_) => b.flat_child(0, true),
                Layout::List { element } => Some(**element),
                _ => None,
            };
            matches!((ca, cb), (Some(ea), Some(eb)) if layouts_compatible(&ea, &eb, depth - 1))
        }
        8 => {
            let (Some((wa, da, va)), Some((wb, db, vb))) =
                (layout_map_parts(a), layout_map_parts(b))
            else {
                return false;
            };
            wa == wb && da == db && layouts_compatible(&va, &vb, depth - 1)
        }
        9 => {
            let (Some((fa, nfa, nva)), Some((fb, nfb, nvb))) =
                (layout_struct_meta(a), layout_struct_meta(b))
            else {
                return false;
            };
            if fa != fb || nfa != nfb || nva != nvb {
                return false;
            }
            for i in 0..nfa {
                let (Some((oa, ca)), Some((ob, cb))) = (
                    layout_struct_field(a, i, false),
                    layout_struct_field(b, i, false),
                ) else {
                    return false;
                };
                if oa != ob || !layouts_compatible(&ca, &cb, depth - 1) {
                    return false;
                }
            }
            for i in 0..nva {
                let (Some((_, ca)), Some((_, cb))) = (
                    layout_struct_field(a, i, true),
                    layout_struct_field(b, i, true),
                ) else {
                    return false;
                };
                if !layouts_compatible(&ca, &cb, depth - 1) {
                    return false;
                }
            }
            true
        }
        11 => {
            let (Some(wa), Some(wb)) = (a.flat_words(), b.flat_words()) else {
                return false;
            };
            let count_a = a.flat_header(3).unwrap_or(0) as usize;
            let count_b = b.flat_header(3).unwrap_or(0) as usize;
            if a.flat_header(1) != b.flat_header(1) || count_a != count_b {
                return false;
            }
            let sa = a.flat_header(5).unwrap_or(0) as usize;
            let sb = b.flat_header(5).unwrap_or(0) as usize;
            for i in 0..count_a {
                let at_a = sa + 8 * i;
                let at_b = sb + 8 * i;
                if wa[at_a + 1] != wb[at_b + 1] || wa[at_a + 2] != wb[at_b + 2] {
                    return false;
                }
                if wa[at_a + 2] == 1 {
                    let (Some(ca), Some(cb)) = (
                        a.flat_subroot(wa[at_a + 3] as usize),
                        b.flat_subroot(wb[at_b + 3] as usize),
                    ) else {
                        return false;
                    };
                    if !layouts_compatible(&ca, &cb, depth - 1) {
                        return false;
                    }
                }
            }
            true
        }
        _ => false,
    }
}

// ============================================================================
// VarOptionMut
// ============================================================================

/// Mutable editor over any variable `Option<T>` field (root or nested).
pub struct VarOptionMut<'a, T: Schema> {
    pub(crate) var: VarSlice<'a>,
    pub(crate) path: VarPath,
    pub(crate) _marker: PhantomData<T>,
}

impl<'a, T: Schema> VarOptionMut<'a, T> {
    #[inline]
    fn read_tag(&self) -> Result<(Span, bool)> {
        let span = self.var.resolve_span(&self.path)?;
        let slice = &self.var.active_var()[span.start as usize..span.end as usize];
        match slice.first().copied() {
            Some(0) if slice.len() == 1 => Ok((span, false)),
            Some(0) => Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start + 1,
            )),
            Some(1) => Ok((span, true)),
            Some(_) => Err(Error::new(
                ErrorKind::InvalidTag,
                self.var.fixed_base + span.start,
            )),
            None => Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            )),
        }
    }

    /// Returns whether the option is `Some`.
    #[inline]
    pub fn is_some(&self) -> Result<bool> {
        Ok(self.read_tag()?.1)
    }

    /// Reads the option value.
    #[inline]
    pub fn get(&self) -> Result<Option<T::Read<'_>>> {
        let (span, present) = self.read_tag()?;
        if !present {
            return Ok(None);
        }
        let slice = &self.var.active_var()[span.start as usize..span.end as usize];
        T::read_region(
            &slice[1..],
            *T::LAYOUT,
            self.var.fixed_base + span.start + 1,
        )
        .map(Some)
    }

    /// Sets the option to `None` or `Some(value)` atomically.
    #[inline]
    pub fn set(&mut self, value: Option<T::Init<'_>>) -> Result<()> {
        match value {
            None => self.set_none(),
            Some(inner) => self.set_some(inner),
        }
    }

    /// Sets the option to `None` atomically.
    #[inline]
    pub fn set_none(&mut self) -> Result<()> {
        let span = self.var.resolve_span(&self.path)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        self.var.splice_bytes(span, &[0u8], None, &runs[..n_runs])?;
        Ok(())
    }

    /// Sets the option to `Some(value)` atomically (zero writes on `Err`).
    #[inline]
    pub fn set_some(&mut self, value: T::Init<'_>) -> Result<()> {
        let inner_len = T::measure(&value)?;
        let total_len = inner_len
            .checked_add(1)
            .ok_or_else(|| Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))?;
        let span = self.var.resolve_span(&self.path)?;
        let (runs, n_runs) = self.var.resolve_runs(&self.path)?;
        let slot = self
            .var
            .splice_reserve(span, total_len, None, &runs[..n_runs])?;
        let dst = &mut self.var.var[slot.start as usize..slot.end as usize];
        dst[0] = 1;
        T::encode(&value, &mut dst[1..]);
        Ok(())
    }

    /// Reborrows this option editor with a shorter lifetime.
    #[inline(always)]
    pub fn reborrow(&mut self) -> VarOptionMut<'_, T> {
        VarOptionMut {
            var: self.var.reborrow(),
            path: self.path,
            _marker: PhantomData,
        }
    }

    /// Borrows a mutable editor over the inner `Some` payload (returns `Err(MissingValue)` if `None`).
    ///
    /// Consumes `self` by value so chained calls such as `let mut inner = acct.memo().some_mut()?;` avoid Rust temporary-lifetime errors (`E0716`).
    #[inline]
    pub fn some_mut(mut self) -> Result<T::VarMut<'a>>
    where
        T: VarMutSchema,
    {
        let (span, present) = self.read_tag()?;
        if !present {
            return Err(Error::new(
                ErrorKind::MissingValue,
                self.var.fixed_base + span.start,
            ));
        }
        if let Some(w) = T::FIXED_SIZE {
            if span.end - span.start - 1 != w {
                return Err(Error::new(
                    ErrorKind::InvalidBoundary,
                    self.var.fixed_base + span.start,
                ));
            }
        }
        let child_path = self.var.descend(
            &self.path,
            Span {
                start: span.start + 1,
                end: span.end,
            },
            None,
        )?;
        Ok(T::from_var_path(self.var, child_path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::var_slice::{AncestorRun, VarRegion};
    use blubber_core::{FixedField, KeyDomain, KeyLayout, Leaf, VariableField};

    struct BadMeasureFixed;
    impl Schema for BadMeasureFixed {
        const KIND: crate::Kind = crate::Kind::Fixed;
        const MIN_SIZE: u32 = 4;
        const FIXED_SIZE: Option<u32> = Some(4);
        const LAYOUT: &'static Layout = &Layout::Leaf(Leaf::Unsigned(4));
        const __LEN: usize = <u32 as Schema>::__LEN;
        const __HEADER: &'static [u32] = <u32 as Schema>::__HEADER;
        type __Children = <u32 as Schema>::__Children;
        type Init<'a> = u32;
        type Read<'a> = u32;
        type Removed = u32;
        fn read<'a>(view: crate::View<'a>) -> Result<Self::Read<'a>> {
            u32::read(view)
        }
        fn read_removed(view: crate::View<'_>) -> Result<Self::Removed> {
            u32::read_removed(view)
        }
        fn measure(_: &Self::Init<'_>) -> Result<u32> {
            Ok(3)
        }
        fn encode(_: &Self::Init<'_>, _: &mut [u8]) {}
        fn read_region(region: &[u8], layout: Layout, offset: u32) -> Result<Self::Read<'_>> {
            u32::read_region(region, layout, offset)
        }
    }

    fn make_var<'a>(
        env_used: &'a mut [u8; 4],
        raw: &'a mut [u8],
        fixed_base: u32,
        var_used: u32,
    ) -> VarRegion<'a> {
        let used = fixed_base + var_used;
        *env_used = used.to_le_bytes();
        VarRegion {
            envelope_used: env_used,
            var: raw,
            fixed_base,
            used_len: used,
            ancestors: [AncestorRun::empty(); MAX_DEPTH],
        }
    }

    #[test]
    fn fixed_cell_str_value_and_option_exact_offsets_and_boundaries() {
        // 1. FixedCell: get, get_unconstrained, set, update, try_update, and rebased error.
        let mut slot = [2u8]; // invalid bool
        let mut cell = FixedCell::<bool>::new(&mut slot, 33);
        assert_eq!(
            cell.get().err(),
            Some(Error::new(ErrorKind::InvalidBool, 33))
        );
        cell.set(true);
        assert!(cell.get().unwrap());
        cell.update(|b| *b = false).unwrap();
        assert!(!cell.get().unwrap());
        let err_res: Result<()> = cell.try_update(|b| {
            *b = true;
            Err(ErrorKind::MissingValue.into())
        });
        assert_eq!(err_res, Err(ErrorKind::MissingValue.into()));
        assert!(!cell.get().unwrap(), "try_update Err must not write back");
        let out = cell
            .try_update(|b| {
                *b = true;
                Ok(7u8)
            })
            .unwrap();
        assert_eq!(out, 7);
        assert!(cell.get().unwrap());

        let mut u32_slot = 42u32.to_le_bytes();
        let u32_cell = FixedCell::<u32>::new(&mut u32_slot, 12);
        assert_eq!(u32_cell.get_unconstrained(), 42);

        // 2. VarStrMut: as_str, set, append, push_str, truncate boundaries, clear, exact offsets.
        let mut env_used = [0u8; 4];
        let mut raw = [0u8; 64];
        // Place string in var[4..7] = "éa" (UTF-8 bytes: [0xC3, 0xA9, b'a']), fixed_base = 20.
        raw[4..7].copy_from_slice("éa".as_bytes());
        let mut reg = make_var(&mut env_used, &mut raw, 20, 10);
        let sp = reg
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 7 }, None)
            .unwrap();
        {
            let mut s = VarStrMut {
                var: reg.reborrow(),
                path: sp,
            };
            assert_eq!(s.as_str().unwrap(), "éa");
            // truncate(new_len >= cur_len) is no-op (tests both == and >).
            s.truncate(3).unwrap();
            s.truncate(9).unwrap();
            assert_eq!(s.as_str().unwrap(), "éa");
            // truncate(1) splits 2-byte UTF-8 char -> Utf8Boundary @ 20 + 4 + 1 = 25.
            assert_eq!(
                s.truncate(1).err(),
                Some(Error::new(ErrorKind::Utf8Boundary, 25))
            );
            // truncate(2) lands on char boundary -> "é".
            s.truncate(2).unwrap();
            assert_eq!(s.as_str().unwrap(), "é");
            s.push_str("!").unwrap();
            assert_eq!(s.as_str().unwrap(), "é!");
            s.clear().unwrap();
            assert_eq!(s.as_str().unwrap(), "");
            s.set("abc").unwrap();
            assert_eq!(s.as_str().unwrap(), "abc");
        }
        // Corrupt UTF-8 byte at var[5] -> as_str & truncate report InvalidUtf8 @ 20 + 4 + 1 = 25.
        reg.var[5] = 0xFF;
        {
            let mut s = VarStrMut {
                var: reg.reborrow(),
                path: sp,
            };
            assert_eq!(
                s.as_str().err(),
                Some(Error::new(ErrorKind::InvalidUtf8, 25))
            );
            assert_eq!(
                s.truncate(1).err(),
                Some(Error::new(ErrorKind::InvalidUtf8, 25))
            );
        }

        // 3. VarValueMut: get, set (fixed + variable + mismatch), tag (valid + empty), fixed descend_variant.
        let mut raw_v = [0u8; 64];
        raw_v[4..8].copy_from_slice(&123u32.to_le_bytes());
        let mut reg_v = make_var(&mut env_used, &mut raw_v, 20, 8);
        let vp = reg_v
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 8 }, None)
            .unwrap();
        {
            let mut v = VarValueMut::<u32>::from_parts(reg_v.reborrow(), vp);
            assert_eq!(v.get().unwrap(), 123);
            assert_eq!(v.tag().unwrap(), 123);
            v.set(456).unwrap();
            assert_eq!(v.get().unwrap(), 456);
            assert_eq!(
                v.into_variant_payload::<crate::Str>(0).err(),
                Some(ErrorKind::InvalidSchema.into())
            );
        }
        // Fixed BadMeasureFixed: repl_len (3) != width (4) -> InvalidBoundary @ 24.
        {
            let mut vb = VarValueMut::<BadMeasureFixed>::from_parts(reg_v.reborrow(), vp);
            assert_eq!(
                vb.set(1).err(),
                Some(Error::new(ErrorKind::InvalidBoundary, 24))
            );
        }
        // Fixed span mismatch (span 4..7, len 3 != 4) -> InvalidBoundary @ 24.
        let vp_short = reg_v
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 7 }, None)
            .unwrap();
        {
            let mut vs = VarValueMut::<u32>::from_parts(reg_v.reborrow(), vp_short);
            assert_eq!(
                vs.set(1).err(),
                Some(Error::new(ErrorKind::InvalidBoundary, 24))
            );
        }
        // Empty span tag() -> Truncated @ 24; invalid bool get() -> InvalidBool @ 24.
        let vp_empty = reg_v
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 4 }, None)
            .unwrap();
        assert_eq!(
            VarValueMut::<u8>::from_parts(reg_v.reborrow(), vp_empty)
                .tag()
                .err(),
            Some(Error::new(ErrorKind::Truncated, 24))
        );
        reg_v.var[4] = 2;
        let vp_bool = reg_v
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 5 }, None)
            .unwrap();
        assert_eq!(
            VarValueMut::<bool>::from_parts(reg_v.reborrow(), vp_bool)
                .get()
                .err(),
            Some(Error::new(ErrorKind::InvalidBool, 24))
        );

        // 3b. VarValueMut::descend_variant wrong tag rebases error by fixed_base + span.start (20 + 4 = 24, != 20 * 4).
        static VAR_ENUM_W: [u32; 24] = [
            1, 1, 1, 0, 0, 0, 0, 0, // 0: u8
            12, 1, 1, 0, 0, 0, 0, 0, // 8: tag 1 payload u8
            11, 0, 2, 1, 0, 8, 0, 0, // 16: var enum, 1 variant
        ];
        struct VarTestEnum;
        impl Schema for VarTestEnum {
            const KIND: crate::Kind = crate::Kind::Variable;
            const MIN_SIZE: u32 = 1;
            const FIXED_SIZE: Option<u32> = None;
            const LAYOUT: &'static Layout = &crate::schema_table::schema_layout(&VAR_ENUM_W);
            const __LEN: usize = 24;
            const __HEADER: &'static [u32] = &VAR_ENUM_W;
            type __Children = <u8 as Schema>::__Children;
            type Init<'a> = u8;
            type Read<'a> = u8;
            type Removed = u8;
            fn read<'a>(_view: crate::View<'a>) -> Result<Self::Read<'a>> {
                Ok(0)
            }
            fn read_removed(_view: crate::View<'_>) -> Result<Self::Removed> {
                Ok(0)
            }
            fn measure(_: &Self::Init<'_>) -> Result<u32> {
                Ok(2)
            }
            fn encode(v: &Self::Init<'_>, dst: &mut [u8]) {
                dst[0] = 1;
                dst[1] = *v;
            }
            fn read_region(region: &[u8], _layout: Layout, _offset: u32) -> Result<Self::Read<'_>> {
                Ok(region[1])
            }
        }
        reg_v.var[4] = 9; // invalid tag at account offset 20 + 4 = 24
        reg_v.var[5] = 0;
        let vp_enum = reg_v
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 6 }, None)
            .unwrap();
        assert_eq!(
            VarValueMut::<VarTestEnum>::from_parts(reg_v.reborrow(), vp_enum)
                .into_variant_payload::<u8>(1)
                .err(),
            Some(Error::new(ErrorKind::InvalidTag, 24))
        );

        // 4. VarOptionMut: is_some, get, set, set_none, set_some, reborrow, some_mut (all tag/length errors).
        let mut raw_o = [0u8; 64];
        raw_o[4] = 0; // None at var[4..5]
        let mut reg_o = make_var(&mut env_used, &mut raw_o, 20, 6);
        let op = reg_o
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 5 }, None)
            .unwrap();
        {
            let mut opt = VarOptionMut::<bool> {
                var: reg_o.reborrow(),
                path: op,
                _marker: PhantomData,
            };
            assert!(!opt.is_some().unwrap());
            assert_eq!(opt.get().unwrap(), None);
            opt.set(Some(true)).unwrap();
            assert!(opt.is_some().unwrap());
            assert_eq!(opt.get().unwrap(), Some(true));
            {
                let mut inner = opt.reborrow().some_mut().unwrap();
                assert!(inner.get().unwrap());
                inner.set(false).unwrap();
            }
            assert_eq!(opt.get().unwrap(), Some(false));
            opt.set(None).unwrap();
            assert!(!opt.is_some().unwrap());
            assert_eq!(
                opt.reborrow().some_mut().err(),
                Some(Error::new(ErrorKind::MissingValue, 24))
            );
        }
        // Corrupt None with trailing byte ([0, 9]) -> InvalidBoundary @ 25.
        reg_o.var[4] = 0;
        reg_o.var[5] = 9;
        let op_trail = reg_o
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 6 }, None)
            .unwrap();
        {
            let opt = VarOptionMut::<bool> {
                var: reg_o.reborrow(),
                path: op_trail,
                _marker: PhantomData,
            };
            assert_eq!(
                opt.is_some().err(),
                Some(Error::new(ErrorKind::InvalidBoundary, 25))
            );
            assert_eq!(
                opt.get().err(),
                Some(Error::new(ErrorKind::InvalidBoundary, 25))
            );
            assert_eq!(
                opt.some_mut().err(),
                Some(Error::new(ErrorKind::InvalidBoundary, 25))
            );
        }
        // Corrupt Some(bool=2) -> InvalidBool @ 25; wrong width for some_mut -> InvalidBoundary @ 24.
        reg_o.var[4] = 1;
        reg_o.var[5] = 2;
        {
            let opt = VarOptionMut::<bool> {
                var: reg_o.reborrow(),
                path: op_trail,
                _marker: PhantomData,
            };
            assert_eq!(
                opt.get().err(),
                Some(Error::new(ErrorKind::InvalidBool, 25))
            );
            let opt_u32 = VarOptionMut::<u32> {
                var: reg_o.reborrow(),
                path: op_trail,
                _marker: PhantomData,
            };
            assert_eq!(
                opt_u32.some_mut().err(),
                Some(Error::new(ErrorKind::InvalidBoundary, 24))
            );
        }
        // Invalid tag (2) -> InvalidTag @ 24.
        reg_o.var[4] = 2;
        {
            let opt = VarOptionMut::<bool> {
                var: reg_o.reborrow(),
                path: op_trail,
                _marker: PhantomData,
            };
            assert_eq!(
                opt.is_some().err(),
                Some(Error::new(ErrorKind::InvalidTag, 24))
            );
            assert_eq!(opt.get().err(), Some(Error::new(ErrorKind::InvalidTag, 24)));
            assert_eq!(
                opt.some_mut().err(),
                Some(Error::new(ErrorKind::InvalidTag, 24))
            );
        }
        // Empty span -> Truncated @ 24.
        let op_empty = reg_o
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 4 }, None)
            .unwrap();
        {
            let opt = VarOptionMut::<bool> {
                var: reg_o.reborrow(),
                path: op_empty,
                _marker: PhantomData,
            };
            assert_eq!(
                opt.is_some().err(),
                Some(Error::new(ErrorKind::Truncated, 24))
            );
            assert_eq!(opt.get().err(), Some(Error::new(ErrorKind::Truncated, 24)));
            assert_eq!(
                opt.some_mut().err(),
                Some(Error::new(ErrorKind::Truncated, 24))
            );
        }
    }

    #[test]
    fn layouts_compatible_covers_every_variant_field_and_depth_limit() {
        static U8: Layout = Layout::Leaf(Leaf::Unsigned(1));
        static U16: Layout = Layout::Leaf(Leaf::Unsigned(2));
        static I8: Layout = Layout::Leaf(Leaf::Signed(1));
        static I16: Layout = Layout::Leaf(Leaf::Signed(2));
        static R4: Layout = Layout::Leaf(Leaf::Raw(4));
        static R8: Layout = Layout::Leaf(Leaf::Raw(8));
        static BOOL: Layout = Layout::Leaf(Leaf::Bool);
        static F32L: Layout = Layout::Leaf(Leaf::F32);
        static F64L: Layout = Layout::Leaf(Leaf::F64);
        static STR: Layout = Layout::Str;

        // Depth 0 always false.
        assert!(!layouts_compatible(&BOOL, &BOOL, 0));
        assert!(layouts_compatible(&BOOL, &BOOL, 1));
        assert!(layouts_compatible(&STR, &STR, 1));
        assert!(!layouts_compatible(&STR, &BOOL, 4));

        // All Leaf variants and mismatches.
        assert!(layouts_compatible(&U8, &U8, 4));
        assert!(!layouts_compatible(&U8, &U16, 4));
        assert!(!layouts_compatible(&U8, &I8, 4));
        assert!(layouts_compatible(&I8, &I8, 4));
        assert!(!layouts_compatible(&I8, &I16, 4));
        assert!(layouts_compatible(&R4, &R4, 4));
        assert!(!layouts_compatible(&R4, &R8, 4));
        assert!(layouts_compatible(&F32L, &F32L, 4));
        assert!(layouts_compatible(&F64L, &F64L, 4));
        assert!(!layouts_compatible(&F32L, &F64L, 4));
        assert!(!layouts_compatible(&BOOL, &U8, 4));

        // Option, FixedOption, List.
        let opt_u8 = Layout::Option { value: &U8 };
        let opt_u16 = Layout::Option { value: &U16 };
        assert!(layouts_compatible(&opt_u8, &opt_u8, 2));
        assert!(!layouts_compatible(&opt_u8, &opt_u8, 1));
        assert!(!layouts_compatible(&opt_u8, &opt_u16, 4));

        let fopt_a = Layout::FixedOption {
            width: 2,
            value: &U8,
        };
        let fopt_w = Layout::FixedOption {
            width: 3,
            value: &U8,
        };
        let fopt_v = Layout::FixedOption {
            width: 2,
            value: &I8,
        };
        assert!(layouts_compatible(&fopt_a, &fopt_a, 2));
        assert!(!layouts_compatible(&fopt_a, &fopt_a, 1));
        assert!(!layouts_compatible(&fopt_a, &fopt_w, 4));
        assert!(!layouts_compatible(&fopt_a, &fopt_v, 4));

        let list_u8 = Layout::List { element: &U8 };
        let list_u16 = Layout::List { element: &U16 };
        assert!(layouts_compatible(&list_u8, &list_u8, 2));
        assert!(!layouts_compatible(&list_u8, &list_u8, 1));
        assert!(!layouts_compatible(&list_u8, &list_u16, 4));

        // Map across all 4 KeyDomain variants + width/domain/value/depth mismatches.
        let m_u = Layout::Map {
            key: KeyLayout {
                width: 4,
                domain: KeyDomain::Unsigned,
            },
            value: &U8,
        };
        let m_s = Layout::Map {
            key: KeyLayout {
                width: 4,
                domain: KeyDomain::Signed,
            },
            value: &U8,
        };
        let m_b = Layout::Map {
            key: KeyLayout {
                width: 1,
                domain: KeyDomain::Bool,
            },
            value: &U8,
        };
        let m_r = Layout::Map {
            key: KeyLayout {
                width: 4,
                domain: KeyDomain::Raw,
            },
            value: &U8,
        };
        let m_u8w = Layout::Map {
            key: KeyLayout {
                width: 8,
                domain: KeyDomain::Unsigned,
            },
            value: &U8,
        };
        let m_uv = Layout::Map {
            key: KeyLayout {
                width: 4,
                domain: KeyDomain::Unsigned,
            },
            value: &U16,
        };
        assert!(layouts_compatible(&m_u, &m_u, 2));
        assert!(layouts_compatible(&m_s, &m_s, 2));
        assert!(layouts_compatible(&m_b, &m_b, 2));
        assert!(layouts_compatible(&m_r, &m_r, 2));
        assert!(!layouts_compatible(&m_u, &m_u, 1));
        assert!(!layouts_compatible(&m_u, &m_s, 4));
        assert!(!layouts_compatible(&m_b, &m_r, 4));
        assert!(!layouts_compatible(&m_u, &m_u8w, 4));
        assert!(!layouts_compatible(&m_u, &m_uv, 4));

        // Struct: fixed_bytes, fixed.len, variable.len, fixed offset, fixed layout, var layout, depth.
        static F_A: [FixedField; 1] = [FixedField {
            declaration: 0,
            layout: &U8,
            offset: 0,
        }];
        static F_OFF: [FixedField; 1] = [FixedField {
            declaration: 0,
            layout: &U8,
            offset: 1,
        }];
        static F_TY: [FixedField; 1] = [FixedField {
            declaration: 0,
            layout: &I8,
            offset: 0,
        }];
        static V_A: [VariableField; 1] = [VariableField {
            layout: &STR,
            declaration: 1,
        }];
        static V_B: [VariableField; 1] = [VariableField {
            layout: &Layout::List { element: &U8 },
            declaration: 1,
        }];
        let s_base = Layout::Struct {
            fixed_bytes: 1,
            fixed: &F_A,
            variable: &V_A,
        };
        let s_fb = Layout::Struct {
            fixed_bytes: 2,
            fixed: &F_A,
            variable: &V_A,
        };
        let s_flen = Layout::Struct {
            fixed_bytes: 1,
            fixed: &[],
            variable: &V_A,
        };
        let s_vlen = Layout::Struct {
            fixed_bytes: 1,
            fixed: &F_A,
            variable: &[],
        };
        let s_foff = Layout::Struct {
            fixed_bytes: 1,
            fixed: &F_OFF,
            variable: &V_A,
        };
        let s_fty = Layout::Struct {
            fixed_bytes: 1,
            fixed: &F_TY,
            variable: &V_A,
        };
        let s_vty = Layout::Struct {
            fixed_bytes: 1,
            fixed: &F_A,
            variable: &V_B,
        };
        assert!(layouts_compatible(&s_base, &s_base, 2));
        assert!(!layouts_compatible(&s_base, &s_base, 1));
        assert!(!layouts_compatible(&s_vlen, &s_vlen, 1)); // fixed-only struct depth decrement
        assert!(!layouts_compatible(&s_flen, &s_flen, 1)); // variable-only struct depth decrement
        assert!(!layouts_compatible(&s_base, &s_fb, 4));
        assert!(!layouts_compatible(&s_base, &s_flen, 4));
        assert!(!layouts_compatible(&s_base, &s_vlen, 4));
        assert!(!layouts_compatible(&s_base, &s_foff, 4));
        assert!(!layouts_compatible(&s_base, &s_fty, 4));
        assert!(!layouts_compatible(&s_base, &s_vty, 4));

        // Enum (Layout::Flat): width, count, tag, has_payload, payload layout, depth.
        // Place u8 at offset 0 and i8 at offset 8 so payload child_root = 8 (!= 0), killing
        // index arithmetic mutants (`at_a - 3`, `sa - 8 * i`, and `wa[at_a + 2] != 1`).
        static E_BASE_W: [u32; 40] = [
            1, 1, 1, 0, 0, 0, 0, 0, // 0: u8
            2, 1, 1, 0, 0, 0, 0, 0, // 8: i8
            12, 0, 0, 0, 0, 0, 0, 0, // 16: unit tag 0
            12, 5, 1, 8, 0, 0, 0, 0, // 24: payload i8 (root 8) tag 5
            11, 0, 2, 2, 0, 16, 0, 0, // 32: var enum, 2 variants starting at 16
        ];
        static E_FIXED_W2: [u32; 24] = [
            1, 1, 1, 0, 0, 0, 0, 0, // 0: u8
            12, 0, 1, 0, 0, 0, 0, 0, // 8: payload u8 tag 0
            11, 2, 2, 1, 0, 8, 0, 0, // 16: fixed enum width 2, 1 variant
        ];
        static E_VAR_W1: [u32; 24] = [
            1, 1, 1, 0, 0, 0, 0, 0, // 0: u8
            12, 0, 1, 0, 0, 0, 0, 0, // 8: payload u8 tag 0
            11, 0, 2, 1, 0, 8, 0, 0, // 16: variable enum (width 0), same 1 variant
        ];
        static E_CNT_W: [u32; 24] = [
            1, 1, 1, 0, 0, 0, 0, 0, // 0: u8
            12, 0, 0, 0, 0, 0, 0, 0, // 8: unit tag 0
            11, 0, 1, 1, 0, 8, 0, 0, // 16: var enum, 1 variant
        ];
        static E_TAG_W: [u32; 40] = [
            1, 1, 1, 0, 0, 0, 0, 0, // 0: u8
            2, 1, 1, 0, 0, 0, 0, 0, // 8: i8
            12, 0, 0, 0, 0, 0, 0, 0, // 16: unit tag 0
            12, 6, 1, 8, 0, 0, 0, 0, // 24: payload i8 tag 6 (diff tag!)
            11, 0, 2, 2, 0, 16, 0, 0, // 32
        ];
        static E_UNIT_W: [u32; 40] = [
            1, 1, 1, 0, 0, 0, 0, 0, // 0: u8
            2, 1, 1, 0, 0, 0, 0, 0, // 8: i8
            12, 0, 0, 0, 0, 0, 0, 0, // 16: unit tag 0
            12, 5, 0, 0, 0, 0, 0, 0, // 24: unit tag 5 (has_payload=0 vs 1!)
            11, 0, 1, 2, 0, 16, 0, 0, // 32
        ];
        static E_PAY_W: [u32; 40] = [
            1, 1, 1, 0, 0, 0, 0, 0, // 0: u8 (same node 0 as E_BASE_W!)
            2, 1, 1, 0, 0, 0, 0, 0, // 8: i8
            12, 0, 0, 0, 0, 0, 0, 0, // 16: unit tag 0
            12, 5, 1, 0, 0, 0, 0, 0, // 24: payload u8 (root 0 vs root 8!) tag 5
            11, 0, 2, 2, 0, 16, 0, 0, // 32
        ];
        let e_base = crate::schema_table::schema_layout(&E_BASE_W);
        let e_fixed2 = crate::schema_table::schema_layout(&E_FIXED_W2);
        let e_var1 = crate::schema_table::schema_layout(&E_VAR_W1);
        let e_cnt = crate::schema_table::schema_layout(&E_CNT_W);
        let e_tag = crate::schema_table::schema_layout(&E_TAG_W);
        let e_unit = crate::schema_table::schema_layout(&E_UNIT_W);
        let e_pay = crate::schema_table::schema_layout(&E_PAY_W);
        assert!(layouts_compatible(&e_base, &e_base, 2));
        assert!(!layouts_compatible(&e_base, &e_base, 1));
        assert!(!layouts_compatible(&e_base, &e_fixed2, 4));
        assert!(!layouts_compatible(&e_fixed2, &e_var1, 4)); // width-only mismatch, identical count & variant
        assert!(!layouts_compatible(&e_base, &e_cnt, 4));
        assert!(!layouts_compatible(&e_base, &e_tag, 4));
        assert!(!layouts_compatible(&e_base, &e_unit, 4));
        assert!(!layouts_compatible(&e_base, &e_pay, 4));
    }
}
