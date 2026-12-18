//! Variable-region borrow handles, ancestor directory runs, and mutation-invariant paths.

use blubber_core::splice::{
    splice_indexed_reserve, splice_region, splice_reserve, CountPatch, DirRun,
};
use blubber_core::{read_u32, Error, ErrorKind, Result, Span, MAX_DEPTH};

/// Mutable variable-region buffer paired with its envelope `used_len` slot and
/// shared ancestor directory-run scratchpad (so nested handles are 16 B instead of 280 B!).
pub struct VarRegion<'a> {
    pub(crate) envelope_used: &'a mut [u8; 4],
    pub(crate) var: &'a mut [u8],
    pub(crate) fixed_base: u32,
    pub(crate) used_len: u32,
    pub(crate) ancestors: [AncestorRun; MAX_DEPTH],
}

/// Short-lived reborrow of `VarRegion` with a single lifetime (prevents `&'a mut T<'a>` invariance traps).
#[doc(hidden)]
pub struct VarSlice<'a> {
    pub(crate) envelope_used: &'a mut [u8; 4],
    pub(crate) var: &'a mut [u8],
    pub(crate) fixed_base: u32,
    pub(crate) used_len: &'a mut u32,
    pub(crate) ancestors: &'a mut [AncestorRun; MAX_DEPTH],
}

impl<'a> VarRegion<'a> {
    #[inline(always)]
    pub(crate) fn reborrow(&mut self) -> VarSlice<'_> {
        VarSlice {
            envelope_used: self.envelope_used,
            var: self.var,
            fixed_base: self.fixed_base,
            used_len: &mut self.used_len,
            ancestors: &mut self.ancestors,
        }
    }

    #[inline(always)]
    pub(crate) fn used_len(&self) -> u32 {
        self.used_len
    }

    #[inline(always)]
    pub(crate) fn var_used(&self) -> u32 {
        self.used_len - self.fixed_base
    }

    #[inline(always)]
    pub(crate) fn spare_len(&self) -> usize {
        self.var.len().saturating_sub(self.var_used() as usize)
    }

    #[inline(always)]
    pub(crate) fn active_var(&self) -> &[u8] {
        &self.var[..self.var_used() as usize]
    }
}

impl<'a> VarSlice<'a> {
    #[inline(always)]
    pub(crate) fn reborrow(&mut self) -> VarSlice<'_> {
        VarSlice {
            envelope_used: self.envelope_used,
            var: self.var,
            fixed_base: self.fixed_base,
            used_len: self.used_len,
            ancestors: self.ancestors,
        }
    }

    #[inline(always)]
    fn sync_used_len(&mut self) {
        self.envelope_used
            .copy_from_slice(&self.used_len.to_le_bytes());
    }

    #[inline(always)]
    pub(crate) fn var_used(&self) -> u32 {
        *self.used_len - self.fixed_base
    }

    /// Returns the current active used byte length (including the 12-byte envelope).
    #[doc(hidden)]
    #[inline(always)]
    pub fn used_len(&self) -> u32 {
        *self.used_len
    }

    /// Returns unused spare bytes currently available for growth without realloc.
    #[doc(hidden)]
    #[inline(always)]
    pub fn spare_len(&self) -> usize {
        self.var.len().saturating_sub(self.var_used() as usize)
    }

    /// Reads a root-level variable field `ord` out of `var_count` immutably.
    #[doc(hidden)]
    #[inline]
    pub fn read_var_field<T: crate::Schema>(
        &self,
        ord: u16,
        var_count: u16,
    ) -> Result<T::Read<'_>> {
        let active = self.active_var();
        let span = root_var_field_span(active, self.var_used(), ord, var_count)
            .map_err(|e| rebase_var_err(e, self.fixed_base))?;
        let base = self.fixed_base + span.start;
        T::read_region(
            &active[span.start as usize..span.end as usize],
            *T::LAYOUT,
            base,
        )
    }

    /// Borrows a root-level variable `Str` field editor.
    #[doc(hidden)]
    #[inline(always)]
    pub fn var_str(&mut self, ord: u16, var_count: u16) -> super::VarStrMut<'_> {
        self.var_mut::<crate::Str>(ord, var_count)
    }

    /// Borrows a root-level variable `List<T>` field editor.
    #[doc(hidden)]
    #[inline(always)]
    pub fn var_list<T: crate::Schema>(
        &mut self,
        ord: u16,
        var_count: u16,
    ) -> super::VarListMut<'_, T> {
        self.var_mut::<crate::List<T>>(ord, var_count)
    }

    /// Borrows a root-level variable `Map<K, V>` field editor.
    #[doc(hidden)]
    #[inline(always)]
    pub fn var_map<K: crate::MapKey, V: crate::Schema>(
        &mut self,
        ord: u16,
        var_count: u16,
    ) -> super::VarMapMut<'_, K, V> {
        self.var_mut::<crate::Map<K, V>>(ord, var_count)
    }

    /// Borrows a root-level variable `Option<T>` field editor.
    #[doc(hidden)]
    #[inline(always)]
    pub fn var_option<T: crate::Schema>(
        &mut self,
        ord: u16,
        var_count: u16,
    ) -> super::VarOptionMut<'_, T> {
        self.var_mut::<Option<T>>(ord, var_count)
    }

    /// Borrows a generic root-level variable field editor (`set` / `get`).
    #[doc(hidden)]
    #[inline(always)]
    pub fn var_value<T: crate::Schema>(
        &mut self,
        ord: u16,
        var_count: u16,
    ) -> super::VarValueMut<'_, T> {
        super::VarValueMut::from_parts(self.reborrow(), VarPath::root(ord, var_count))
    }

    /// Borrows a typed nested variable field editor via [`super::VarMutSchema`].
    #[doc(hidden)]
    #[inline(always)]
    pub fn var_mut<T: super::VarMutSchema>(&mut self, ord: u16, var_count: u16) -> T::VarMut<'_> {
        T::from_var_path(self.reborrow(), VarPath::root(ord, var_count))
    }

    /// Consumes this variable slice into a typed root-level variable field editor (`'a`), avoiding Rust temporary-lifetime errors (`E0716`).
    #[doc(hidden)]
    #[inline(always)]
    pub fn into_var_mut<T: super::VarMutSchema>(self, ord: u16, var_count: u16) -> T::VarMut<'a> {
        T::from_var_path(self, VarPath::root(ord, var_count))
    }

    #[inline(always)]
    pub(crate) fn active_var(&self) -> &[u8] {
        &self.var[..self.var_used() as usize]
    }

    #[inline(always)]
    pub(crate) fn into_active_var(self) -> &'a [u8] {
        let len = (*self.used_len - self.fixed_base) as usize;
        &self.var[..len]
    }

    #[inline]
    pub(crate) fn resolve_span(&self, path: &VarPath) -> Result<Span> {
        match path.resolve_span(self.active_var(), self.var_used()) {
            Ok(span) => Ok(span),
            Err(e) => Err(rebase_var_err(e, self.fixed_base)),
        }
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn resolve_runs(&self, path: &VarPath) -> Result<([DirRun; MAX_DEPTH], usize)> {
        let mut out = [EMPTY_DIR_RUN; MAX_DEPTH];
        let var_used = self.var_used();
        if path.is_root {
            if path.root_var_count == 0 || path.root_ord >= path.root_var_count {
                return Err(ErrorKind::InvalidSchema.into());
            }
            if path.root_ord + 1 < path.root_var_count {
                let dir_words = (path.root_var_count - 1) as u32;
                let payload_start = dir_words * 4;
                let payload_len = match var_used.checked_sub(payload_start) {
                    Some(v) => v,
                    None => {
                        return Err(rebase_var_err(
                            Error::new(ErrorKind::Truncated, var_used),
                            self.fixed_base,
                        ))
                    }
                };
                out[0] = DirRun {
                    offset: (path.root_ord as u32) * 4,
                    count: (path.root_var_count - 1 - path.root_ord) as u32,
                    stride: 4,
                    payload_len,
                    check_monotone: true,
                };
                return Ok((out, 1));
            }
            return Ok((out, 0));
        }
        let n = path.depth as usize;
        for i in 0..n {
            out[i] = match self.ancestors[i].to_dir_run(var_used) {
                Ok(run) => run,
                Err(e) => return Err(rebase_var_err(e, self.fixed_base)),
            };
        }
        Ok((out, n))
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    #[cfg_attr(not(target_os = "solana"), inline(always))]
    pub(crate) fn descend(
        &mut self,
        path: &VarPath,
        child_span: Span,
        extra_run: Option<AncestorRun>,
    ) -> Result<VarPath> {
        let var_used = self.var_used();
        match path.descend(self.ancestors, var_used, child_span, extra_run) {
            Ok(next) => Ok(next),
            Err(e) => Err(rebase_var_err(e, self.fixed_base)),
        }
    }

    #[inline(always)]
    pub(crate) fn splice_reserve(
        &mut self,
        target: Span,
        repl_len: u32,
        count_patch: Option<CountPatch>,
        runs: &[DirRun],
    ) -> Result<Span> {
        let slot = splice_reserve(
            self.used_len,
            self.fixed_base,
            self.var,
            target,
            repl_len,
            count_patch,
            runs,
        )
        .map_err(|e| rebase_var_err(e, self.fixed_base))?;
        self.sync_used_len();
        Ok(slot)
    }

    #[inline(always)]
    pub(crate) fn splice_bytes(
        &mut self,
        target: Span,
        replacement: &[u8],
        count_patch: Option<CountPatch>,
        runs: &[DirRun],
    ) -> Result<u32> {
        let new_used = splice_region(
            self.used_len,
            self.fixed_base,
            self.var,
            target,
            replacement,
            count_patch,
            runs,
        )
        .map_err(|e| rebase_var_err(e, self.fixed_base))?;
        self.sync_used_len();
        Ok(new_used)
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn splice_indexed_reserve(
        &mut self,
        dir_target: Span,
        dir_repl: &[u8],
        val_target: Span,
        val_repl_len: u32,
        count_patch: Option<CountPatch>,
        ancestor_runs: &[DirRun],
        self_dir_run: Option<DirRun>,
    ) -> Result<Span> {
        let slot = splice_indexed_reserve(
            self.used_len,
            self.fixed_base,
            self.var,
            dir_target,
            dir_repl,
            val_target,
            val_repl_len,
            count_patch,
            ancestor_runs,
            self_dir_run,
        )
        .map_err(|e| rebase_var_err(e, self.fixed_base))?;
        self.sync_used_len();
        Ok(slot)
    }
}

/// Rebases a `var`-relative error into account-relative coordinates while preserving
/// `ErrorKind::Capacity` (whose offset is already the required total account `used_len`).
#[cold]
#[inline(never)]
pub(crate) fn rebase_var_err(err: Error, fixed_base: u32) -> Error {
    match err {
        Error::Fault {
            kind: ErrorKind::Capacity,
            ..
        } => err,
        other => other.rebase(fixed_base),
    }
}

/// Compact ancestor directory-run descriptor with mutation-invariant `payload_tail`.
#[derive(Clone, Copy)]
pub(crate) struct AncestorRun {
    offset: u32,
    count: u32,
    payload_tail: u32,
    stride_flags: u16,
}

impl AncestorRun {
    const MONOTONE_BIT: u16 = 0x8000;
    pub(crate) const STRIDE_MASK: u16 = 0x7FFF;

    #[inline(always)]
    pub(crate) const fn empty() -> Self {
        Self {
            offset: 0,
            count: 0,
            payload_tail: 0,
            stride_flags: 4,
        }
    }

    #[inline(always)]
    pub(crate) fn new(
        offset: u32,
        count: u32,
        stride: u32,
        payload_tail: u32,
        check_monotone: bool,
    ) -> Result<Self> {
        if stride > Self::STRIDE_MASK as u32 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        let flags = if check_monotone {
            Self::MONOTONE_BIT
        } else {
            0
        };
        Ok(Self {
            offset,
            count,
            payload_tail,
            stride_flags: (stride as u16) | flags,
        })
    }

    #[inline(always)]
    fn to_dir_run(self, var_used: u32) -> Result<DirRun> {
        let payload_len = var_used
            .checked_sub(self.payload_tail)
            .ok_or_else(|| Error::new(ErrorKind::InvalidBoundary, self.offset))?;
        Ok(DirRun {
            offset: self.offset,
            count: self.count,
            stride: (self.stride_flags & Self::STRIDE_MASK) as u32,
            payload_len,
            check_monotone: (self.stride_flags & Self::MONOTONE_BIT) != 0,
        })
    }
}

const EMPTY_DIR_RUN: DirRun = DirRun {
    offset: 0,
    count: 0,
    stride: 4,
    payload_len: 0,
    check_monotone: false,
};

#[inline(always)]
pub(crate) fn checked_u32_mul_add(base: u32, count: u32, stride: u32) -> Result<u32> {
    let bytes = count
        .checked_mul(stride)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    base.checked_add(bytes)
        .ok_or_else(|| ErrorKind::ArithmeticOverflow.into())
}

/// Compact 16-byte mutation-invariant path to any variable region inside `var` up to [`MAX_DEPTH`].
///
/// Ancestor directory runs live in `VarRegion`'s single shared `[AncestorRun; MAX_DEPTH]`
/// scratchpad at indices `0..self.depth`, keeping every nested editor handle tiny on SBF stacks.
#[derive(Clone, Copy)]
pub struct VarPath {
    start: u32,
    tail: u32,
    root_ord: u16,
    root_var_count: u16,
    depth: u8,
    is_root: bool,
}

impl VarPath {
    #[inline(always)]
    pub(crate) const fn root(ord: u16, var_count: u16) -> Self {
        Self {
            start: 0,
            tail: 0,
            root_ord: ord,
            root_var_count: var_count,
            depth: 0,
            is_root: true,
        }
    }

    #[inline(always)]
    pub(crate) fn resolve_span(&self, active: &[u8], var_used: u32) -> Result<Span> {
        if self.is_root {
            return root_var_field_span(active, var_used, self.root_ord, self.root_var_count);
        }
        let end = var_used
            .checked_sub(self.tail)
            .ok_or_else(|| Error::new(ErrorKind::Truncated, self.start))?;
        if self.start > end || end > var_used {
            return Err(Error::new(ErrorKind::InvalidBoundary, self.start));
        }
        Ok(Span {
            start: self.start,
            end,
        })
    }

    #[inline]
    pub(crate) fn check_descend_extra(&self) -> Result<()> {
        if self.is_root {
            if self.root_var_count == 0 || self.root_ord >= self.root_var_count {
                return Err(ErrorKind::InvalidSchema.into());
            }
            return Ok(());
        }
        if self.depth as usize >= MAX_DEPTH {
            return Err(ErrorKind::DepthExceeded.into());
        }
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn descend(
        &self,
        ancestors: &mut [AncestorRun; MAX_DEPTH],
        var_used: u32,
        child_span: Span,
        extra_run: Option<AncestorRun>,
    ) -> Result<Self> {
        if child_span.start > child_span.end || child_span.end > var_used {
            return Err(Error::new(ErrorKind::InvalidBoundary, child_span.start));
        }
        let mut depth = if self.is_root {
            if self.root_var_count == 0 || self.root_ord >= self.root_var_count {
                return Err(ErrorKind::InvalidSchema.into());
            }
            if self.root_ord + 1 < self.root_var_count {
                let dir_words = (self.root_var_count - 1) as u32;
                let payload_start = dir_words * 4;
                ancestors[0] = AncestorRun::new(
                    (self.root_ord as u32) * 4,
                    (self.root_var_count - 1 - self.root_ord) as u32,
                    4,
                    payload_start,
                    true,
                )?;
                1usize
            } else {
                0usize
            }
        } else {
            self.depth as usize
        };
        if let Some(run) = extra_run {
            if depth >= MAX_DEPTH {
                return Err(ErrorKind::DepthExceeded.into());
            }
            ancestors[depth] = run;
            depth += 1;
        }
        Ok(Self {
            start: child_span.start,
            tail: var_used - child_span.end,
            root_ord: 0,
            root_var_count: 0,
            depth: depth as u8,
            is_root: false,
        })
    }
}

/// Decodes one indexed directory entry `(start, end)` inside `active` (returns `active`-relative error offsets).
#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) fn dir_entry_span(
    active: &[u8],
    dir_base: u32,
    payload_start: u32,
    payload_len: u32,
    idx: u32,
    count: u32,
    stride: u32,
    kw: u32,
    open_end: bool,
) -> Result<(u32, u32)> {
    let rel_start = if idx == 0 {
        0
    } else {
        let prev_off = checked_u32_mul_add(dir_base, idx - 1, stride)?
            .checked_add(kw)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let prev = read_u32(active, prev_off)?;
        if prev > payload_len {
            return Err(Error::new(ErrorKind::InvalidBoundary, prev_off));
        }
        prev
    };
    let rel_end = if open_end && idx + 1 == count {
        payload_len
    } else {
        let cur_off = checked_u32_mul_add(dir_base, idx, stride)?
            .checked_add(kw)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let cur = read_u32(active, cur_off)?;
        if cur < rel_start || cur > payload_len {
            return Err(Error::new(ErrorKind::InvalidBoundary, cur_off));
        }
        cur
    };
    Ok((payload_start + rel_start, payload_start + rel_end))
}

/// Resolves the byte `Span` of root variable field `ord` (`0..var_count`) inside `var[..var_used]`
/// (returns `var`-relative error offsets).
#[inline]
pub(crate) fn root_var_field_span(
    var: &[u8],
    var_used: u32,
    ord: u16,
    var_count: u16,
) -> Result<Span> {
    if var_count == 0 || ord >= var_count {
        return Err(ErrorKind::InvalidSchema.into());
    }
    if var_count == 1 {
        return Ok(Span {
            start: 0,
            end: var_used,
        });
    }
    let payload_start = ((var_count - 1) as u32) * 4;
    if var_used < payload_start {
        return Err(Error::new(ErrorKind::Truncated, var_used));
    }
    let (start, end) = dir_entry_span(
        var,
        0,
        payload_start,
        var_used - payload_start,
        ord as u32,
        var_count as u32,
        4,
        0,
        true,
    )?;
    Ok(Span { start, end })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_path_descend_enforces_max_depth_16() {
        let mut ancestors = [AncestorRun::empty(); MAX_DEPTH];
        let mut path = VarPath::root(0, 2); // root ord 0 of 2 adds 1 ancestor run on first descend
        let var_used = 128u32;
        for step in 0..MAX_DEPTH {
            let run = AncestorRun::new((step as u32) * 4, 1, 4, 4, false).unwrap();
            let res = path.descend(
                &mut ancestors,
                var_used,
                Span {
                    start: (step as u32) * 4 + 4,
                    end: 120,
                },
                Some(run),
            );
            if step + 1 < MAX_DEPTH {
                path = res.expect("depth below MAX_DEPTH succeeds");
                if step + 2 < MAX_DEPTH {
                    assert!(path.check_descend_extra().is_ok());
                } else {
                    assert_eq!(
                        path.check_descend_extra().err(),
                        Some(ErrorKind::DepthExceeded.into())
                    );
                }
            } else {
                // Step 15 attempts to add the 17th ancestor run (1 from root + 15 previous + 1 new > 16).
                assert_eq!(res.err(), Some(ErrorKind::DepthExceeded.into()));
            }
        }
        // Exactly at depth == MAX_DEPTH (16), check_descend_extra returns DepthExceeded.
        let at_cap = VarPath {
            start: 0,
            tail: 0,
            root_ord: 0,
            root_var_count: 1,
            depth: MAX_DEPTH as u8,
            is_root: false,
        };
        assert_eq!(
            at_cap.check_descend_extra().err(),
            Some(ErrorKind::DepthExceeded.into())
        );
    }

    #[test]
    fn var_region_slice_runs_rebase_and_dir_entry_span_exhaustive() {
        // VarRegion & VarSlice helpers with non-zero fixed_base = 20.
        let mut env_used = 28u32.to_le_bytes();
        let mut raw = [0u8; 64];
        raw[..8].copy_from_slice(b"abcdefgh");
        let mut reg = VarRegion {
            envelope_used: &mut env_used,
            var: &mut raw,
            fixed_base: 20,
            used_len: 28,
            ancestors: [AncestorRun::empty(); MAX_DEPTH],
        };
        assert_eq!(reg.used_len(), 28);
        assert_eq!(reg.var_used(), 8);
        assert_eq!(reg.spare_len(), 56);
        assert_eq!(reg.active_var(), b"abcdefgh");
        {
            let mut s = reg.reborrow();
            assert_eq!(s.var_used(), 8);
            assert_eq!(s.active_var(), b"abcdefgh");
            assert_eq!(s.reborrow().into_active_var(), b"abcdefgh");
        }
        reg.used_len = 20 + 64;
        assert_eq!(reg.spare_len(), 0);

        // rebase_var_err preserves Capacity and NO_OFFSET, rebases others.
        assert_eq!(
            rebase_var_err(Error::new(ErrorKind::Capacity, 100), 20),
            Error::new(ErrorKind::Capacity, 100)
        );
        assert_eq!(
            rebase_var_err(Error::new(ErrorKind::InvalidBoundary, 4), 20),
            Error::new(ErrorKind::InvalidBoundary, 24)
        );
        assert_eq!(
            rebase_var_err(ErrorKind::InvalidSchema.into(), 20),
            ErrorKind::InvalidSchema.into()
        );

        // AncestorRun stride mask & monotone bit.
        assert_eq!(
            AncestorRun::new(8, 2, AncestorRun::STRIDE_MASK as u32 + 1, 10, true).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        let r_max = AncestorRun::new(8, 2, AncestorRun::STRIDE_MASK as u32, 10, true).unwrap();
        let dr_max = r_max.to_dir_run(10).unwrap();
        assert_eq!(dr_max.offset, 8);
        assert_eq!(dr_max.count, 2);
        assert_eq!(dr_max.stride, AncestorRun::STRIDE_MASK as u32);
        assert_eq!(dr_max.payload_len, 0);
        assert!(dr_max.check_monotone);
        assert_eq!(
            r_max.to_dir_run(9).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 8))
        );
        let r_nomono = AncestorRun::new(12, 3, 12, 4, false).unwrap();
        let dr_nomono = r_nomono.to_dir_run(20).unwrap();
        assert_eq!(dr_nomono.stride, 12);
        assert_eq!(dr_nomono.payload_len, 16);
        assert!(!dr_nomono.check_monotone);

        // checked_u32_mul_add exact math and overflow.
        assert_eq!(checked_u32_mul_add(10, 3, 4).unwrap(), 22);
        assert_eq!(
            checked_u32_mul_add(0, u32::MAX, 2).err(),
            Some(ErrorKind::ArithmeticOverflow.into())
        );
        assert_eq!(
            checked_u32_mul_add(u32::MAX, 1, 1).err(),
            Some(ErrorKind::ArithmeticOverflow.into())
        );

        // VarPath::check_descend_extra invalid root & boundary.
        assert_eq!(
            VarPath::root(0, 0).check_descend_extra().err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            VarPath::root(2, 2).check_descend_extra().err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert!(VarPath::root(0, 2).check_descend_extra().is_ok());
        assert!(VarPath::root(1, 2).check_descend_extra().is_ok());
        let depth_15 = VarPath {
            start: 0,
            tail: 0,
            root_ord: 0,
            root_var_count: 0,
            depth: (MAX_DEPTH - 1) as u8,
            is_root: false,
        };
        assert!(depth_15.check_descend_extra().is_ok());

        // VarSlice::{resolve_span, resolve_runs, descend} exact math & rebasing.
        let mut env_used2 = 40u32.to_le_bytes();
        // 4 root var fields => 3 dir words (12 B), payload 8 B ("aabbccdd"), var_used = 20.
        let mut vbuf = [0u8; 64];
        vbuf[0..4].copy_from_slice(&2u32.to_le_bytes());
        vbuf[4..8].copy_from_slice(&4u32.to_le_bytes());
        vbuf[8..12].copy_from_slice(&6u32.to_le_bytes());
        vbuf[12..20].copy_from_slice(b"aabbccdd");
        let mut used2 = 20u32 + 20u32;
        let mut ancs = [AncestorRun::empty(); MAX_DEPTH];
        let mut vs = VarSlice {
            envelope_used: &mut env_used2,
            var: &mut vbuf,
            fixed_base: 20,
            used_len: &mut used2,
            ancestors: &mut ancs,
        };
        assert_eq!(
            vs.resolve_runs(&VarPath::root(0, 0)).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            vs.resolve_runs(&VarPath::root(4, 4)).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        let (runs_last, n_last) = vs.resolve_runs(&VarPath::root(3, 4)).unwrap();
        assert_eq!(n_last, 0);
        assert_eq!(runs_last[0].count, 0);
        let (runs_mid, n_mid) = vs.resolve_runs(&VarPath::root(1, 4)).unwrap();
        assert_eq!(n_mid, 1);
        assert_eq!(runs_mid[0].offset, 4);
        assert_eq!(runs_mid[0].count, 2);
        assert_eq!(runs_mid[0].stride, 4);
        assert_eq!(runs_mid[0].payload_len, 8);
        assert!(runs_mid[0].check_monotone);

        // Descend from non-last root field & verify ancestor[0] and child resolve_span / resolve_runs.
        let child = vs
            .descend(&VarPath::root(1, 4), Span { start: 14, end: 16 }, None)
            .unwrap();
        assert_eq!(child.depth, 1);
        assert_eq!(child.start, 14);
        assert_eq!(child.tail, 4);
        assert!(!child.is_root);
        assert_eq!(
            vs.resolve_span(&child).unwrap(),
            Span { start: 14, end: 16 }
        );
        let (cruns, cn) = vs.resolve_runs(&child).unwrap();
        assert_eq!(cn, 1);
        assert_eq!(cruns[0].offset, 4);
        assert_eq!(cruns[0].count, 2);
        assert_eq!(cruns[0].stride, 4);
        assert_eq!(cruns[0].payload_len, 8);
        assert!(cruns[0].check_monotone);

        // Descend from last root field -> depth 0.
        let last_child = vs
            .descend(&VarPath::root(3, 4), Span { start: 18, end: 20 }, None)
            .unwrap();
        assert_eq!(last_child.depth, 0);

        // Descend invalid spans & invalid root -> rebased errors.
        assert_eq!(
            vs.descend(&VarPath::root(0, 0), Span { start: 0, end: 0 }, None)
                .err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            vs.descend(&VarPath::root(4, 4), Span { start: 0, end: 0 }, None)
                .err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            vs.descend(&VarPath::root(0, 4), Span { start: 10, end: 9 }, None)
                .err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 30))
        );
        assert_eq!(
            vs.descend(&VarPath::root(0, 4), Span { start: 10, end: 21 }, None)
                .err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 30))
        );

        // Non-root resolve_span Truncated and InvalidBoundary rebased.
        let bad_tail = VarPath {
            start: 5,
            tail: 21,
            root_ord: 0,
            root_var_count: 0,
            depth: 0,
            is_root: false,
        };
        assert_eq!(
            vs.resolve_span(&bad_tail).err(),
            Some(Error::new(ErrorKind::Truncated, 25))
        );
        let bad_bounds = VarPath {
            start: 18,
            tail: 5,
            root_ord: 0,
            root_var_count: 0,
            depth: 0,
            is_root: false,
        };
        assert_eq!(
            vs.resolve_span(&bad_bounds).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 38))
        );

        // Truncated root_var_field_span and resolve_runs when var_used < payload_start.
        *vs.used_len = 28; // var_used = 8 < payload_start 12
        assert_eq!(
            vs.resolve_span(&VarPath::root(0, 4)).err(),
            Some(Error::new(ErrorKind::Truncated, 28))
        );
        assert_eq!(
            vs.resolve_runs(&VarPath::root(0, 4)).err(),
            Some(Error::new(ErrorKind::Truncated, 28))
        );
        // Ancestor to_dir_run failure inside resolve_runs rebases offset.
        assert_eq!(
            vs.resolve_runs(&child).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 24))
        );

        // root_var_field_span boundary cases.
        assert_eq!(
            root_var_field_span(&[], 0, 0, 0).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            root_var_field_span(&[], 0, 1, 1).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            root_var_field_span(&[1, 2, 3], 3, 0, 1).unwrap(),
            Span { start: 0, end: 3 }
        );
        // var_used == payload_start (8) succeeds for 3 var fields with zero-len payload.
        let zero_dir = [0u8; 8];
        assert_eq!(
            root_var_field_span(&zero_dir, 8, 2, 3).unwrap(),
            Span { start: 8, end: 8 }
        );
        assert_eq!(
            root_var_field_span(&zero_dir[..7], 7, 0, 3).err(),
            Some(Error::new(ErrorKind::Truncated, 7))
        );

        // dir_entry_span with stride=8, kw=4, open_end=false and open_end=true.
        let mut dbuf = [0u8; 40];
        // dir_base = 4, 2 entries of stride 8 (key 4B + end 4B):
        // entry 0 end at offset 4+4=8 -> 3
        // entry 1 end at offset 4+8+4=16 -> 7
        dbuf[8..12].copy_from_slice(&3u32.to_le_bytes());
        dbuf[16..20].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(
            dir_entry_span(&dbuf, 4, 20, 7, 0, 2, 8, 4, false).unwrap(),
            (20, 23)
        );
        assert_eq!(
            dir_entry_span(&dbuf, 4, 20, 7, 1, 2, 8, 4, false).unwrap(),
            (23, 27)
        );
        assert_eq!(
            dir_entry_span(&dbuf, 4, 20, 7, 1, 2, 8, 4, true).unwrap(),
            (23, 27)
        );
        assert_eq!(
            dir_entry_span(&dbuf, 4, 20, 7, 0, 1, 8, 4, true).unwrap(),
            (20, 27)
        );
        // cur == rel_start == payload_len (zero-length final entry) succeeds.
        dbuf[8..12].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(
            dir_entry_span(&dbuf, 4, 20, 7, 1, 2, 8, 4, false).unwrap(),
            (27, 27)
        );
        // cur < rel_start fails at cur_off (16).
        dbuf[16..20].copy_from_slice(&6u32.to_le_bytes());
        assert_eq!(
            dir_entry_span(&dbuf, 4, 20, 7, 1, 2, 8, 4, false).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 16))
        );
        // cur > payload_len fails at cur_off (16).
        dbuf[16..20].copy_from_slice(&8u32.to_le_bytes());
        assert_eq!(
            dir_entry_span(&dbuf, 4, 20, 7, 1, 2, 8, 4, false).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 16))
        );
        // prev > payload_len fails at prev_off (8), even when open_end=true on last entry!
        dbuf[8..12].copy_from_slice(&8u32.to_le_bytes());
        assert_eq!(
            dir_entry_span(&dbuf, 4, 20, 7, 1, 2, 8, 4, true).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 8))
        );
        // Overflow on prev_off / cur_off returns ArithmeticOverflow.
        assert_eq!(
            dir_entry_span(&dbuf, u32::MAX, 20, 7, 1, 2, 8, 1, true).err(),
            Some(ErrorKind::ArithmeticOverflow.into())
        );
        assert_eq!(
            dir_entry_span(&dbuf, u32::MAX, 20, 7, 0, 2, 8, 1, false).err(),
            Some(ErrorKind::ArithmeticOverflow.into())
        );
    }
}
