//! Split-borrow account/record handles and in-place mutation buffers.
//!
//! `#![no_std]`, `#![forbid(unsafe_code)]`, zero `.expect()` / `.unwrap()` / `panic!()`.
//! All byte shifts route through `blubber_core::splice` or `move_bytes`.

use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use blubber_core::splice::{
    preflight_dir_runs, splice_indexed_reserve, splice_region, splice_reserve, CountPatch, DirRun,
};
pub use blubber_core::{check_zero_padding, checked_u32, read_u32};
use blubber_core::{move_bytes, Error, ErrorKind as K, Result, Span, MAX_DEPTH};

use crate::codecs::{exact_len_error, Fixed, FixedKey, FixedOut, Key, ReadMode};
use crate::collections::{
    ChunkedListMut, FlatListMut, FlatMapMut, FlatSetMut, PagedMapMut, PagedSetMut,
};
pub use crate::schema::FixedMut;
use crate::schema::{
    Account, ChunkedList, FlatList, FlatMap, FlatSet, PagedMap, PagedSet, Schema, Str,
};

#[inline(always)]
const fn err(k: K) -> Error {
    Error::new(k, Error::NO_OFFSET)
}
#[inline(always)]
const fn err_at(k: K, at: u32) -> Error {
    Error::new(k, at)
}
#[inline(always)]
const fn sp(start: u32, end: u32) -> Span {
    Span { start, end }
}
const fn add_c(a: u32, b: u32) -> u32 {
    match a.checked_add(b) {
        Some(v) => v,
        None => panic!("u32 layout overflow"),
    }
}
#[inline(always)]
fn read_fixed_in<T: Fixed>(slice: &[u8], base: u32, off: u32) -> FixedOut<T> {
    let s = off as usize;
    T::Mode::rebase(T::read_exact(&slice[s..s + T::SIZE as usize]), base + off)
}
#[inline(always)]
fn spare_of(cap: usize, used: u32) -> u32 {
    u32::try_from(cap).unwrap_or(u32::MAX).saturating_sub(used)
}

/// Rebases a `var`-relative error into account-relative coordinates, preserving `Capacity`.
#[cold]
#[inline(never)]
pub(crate) fn rebase_var_err(error: Error, fb: u32) -> Error {
    match error {
        Error::Fault {
            kind: K::Capacity, ..
        } => error,
        other => other.rebase(fb),
    }
}

/// Resolves entry `idx` out of `count` in a prefix-offset directory (`struct`, `FlatList`, `FlatMap`).
#[inline]
pub(crate) fn var_dir_span(
    b: &[u8],
    db: u32,
    cnt: u32,
    st: u32,
    eo: u32,
    imp_last: bool,
    idx: u32,
) -> Result<Span> {
    let len = checked_u32(b.len())?;
    let ps = check_add_u32(
        db,
        (if imp_last { cnt - 1 } else { cnt })
            .checked_mul(st)
            .ok_or_else(|| err(K::ArithmeticOverflow))?,
    )?;
    if len < ps {
        return Err(err_at(K::Truncated, len));
    }
    let plen = len - ps;
    let po = if idx == 0 {
        0
    } else {
        db + (idx - 1) * st + eo
    };
    let rs = if idx == 0 { 0 } else { read_u32(b, po)? };
    let imp = imp_last && idx + 1 == cnt;
    let co = if imp { ps } else { db + idx * st + eo };
    let re = if imp { plen } else { read_u32(b, co)? };
    if rs > plen {
        return Err(err_at(K::InvalidBoundary, po));
    }
    if re < rs || re > plen {
        return Err(err_at(K::InvalidBoundary, co));
    }
    Ok(sp(ps + rs, ps + re))
}

#[inline(always)]
pub(crate) fn struct_var_span(var: &[u8], ord: u16, vc: u16) -> Result<Span> {
    if vc == 1 && ord == 0 {
        return Ok(sp(0, checked_u32(var.len())?));
    }
    if vc == 0 || ord >= vc {
        return Err(err(K::InvalidSchema));
    }
    var_dir_span(var, 0, vc as u32, 4, 0, true, ord as u32)
}

#[inline(always)]
fn read_var_span_in(var: &[u8], fb: u32, ord: u16, vc: u16) -> Result<(&[u8], u32)> {
    let s = struct_var_span(var, ord, vc).map_err(|e| rebase_var_err(e, fb))?;
    Ok((
        &var[s.start as usize..s.end as usize],
        check_add_u32(fb, s.start)?,
    ))
}

#[inline(always)]
fn open_hdr<A: Account>(b: &[u8], verify: bool) -> Result<u32> {
    let h = crate::schema::parse_header_fast::<A>(b)?;
    if verify {
        A::validate(&b[16..h.used_len as usize]).map_err(|e| e.rebase(16))?;
    }
    Ok(h.used_len)
}

#[inline(always)]
fn check_acct_bounds<A: Account>(
    tot: usize,
    rest_len: usize,
    used: u32,
    chk_cap: bool,
) -> Result<u32> {
    if rest_len < A::FIXED_PREFIX_LEN {
        return Err(err_at(K::Truncated, checked_u32(tot).unwrap_or(u32::MAX)));
    }
    let fb = check_add_u32(16, checked_u32(A::FIXED_PREFIX_LEN)?)?;
    if used < fb
        || (chk_cap
            && (used.wrapping_sub(fb) as usize) > rest_len.wrapping_sub(A::FIXED_PREFIX_LEN))
    {
        return Err(err_at(K::UsedLength, 8));
    }
    Ok(fb)
}

// ============================================================================
// 1. AccountView<'a> & AccountEdit<'a> (`VarEditBuf<'a>`)
// ============================================================================

/// Zero-copy immutable split-borrow view over a validated Blubber account.
#[derive(Clone, Copy, Debug)]
pub struct AccountView<'a> {
    envelope: &'a [u8; 16],
    fixed: &'a [u8],
    var: &'a [u8],
    fixed_base: u32,
    checked: bool,
}

impl<'a> AccountView<'a> {
    /// Opens an account slice lazily (`O(1)` 16-byte account header check).
    pub fn open<A: Account>(b: &'a [u8]) -> Result<Self> {
        Self::open_mode::<A>(b, false, false)
    }
    /// Opens an account slice with `O(log n)` checked map/set lookups.
    pub fn open_path_checked<A: Account>(b: &'a [u8]) -> Result<Self> {
        Self::open_mode::<A>(b, true, false)
    }
    /// Opens an account slice with full `O(n)` recursive schema validation.
    pub fn open_verified<A: Account>(b: &'a [u8]) -> Result<Self> {
        Self::open_mode::<A>(b, true, true)
    }
    fn open_mode<A: Account>(b: &'a [u8], checked: bool, verify: bool) -> Result<Self> {
        let used = open_hdr::<A>(b, verify)?;
        let (env, rest) = b
            .split_first_chunk::<16>()
            .ok_or_else(|| err_at(K::Truncated, 0))?;
        let fb = check_acct_bounds::<A>(b.len(), rest.len(), used, false)?;
        let (fixed, var) = rest.split_at(A::FIXED_PREFIX_LEN);
        Ok(Self {
            envelope: env,
            fixed,
            var,
            fixed_base: fb,
            checked,
        })
    }
    /// Returns the 8-byte account discriminator.
    pub fn discriminator(&self) -> &[u8] {
        &self.envelope[..8]
    }
    /// Returns active account byte length including the 16-byte account header.
    pub fn used_len(&self) -> u32 {
        u32::from_le_bytes([
            self.envelope[8],
            self.envelope[9],
            self.envelope[10],
            self.envelope[11],
        ])
    }
    /// Returns the wrapping `edit_gen` mutation counter from header bytes `14..16`.
    pub fn edit_gen(&self) -> u16 {
        u16::from_le_bytes([self.envelope[14], self.envelope[15]])
    }
    /// Returns unused spare bytes available after `used_len`.
    pub fn spare_len(&self) -> u32 {
        spare_of(
            self.var.len(),
            self.used_len().saturating_sub(self.fixed_base),
        )
    }
    /// Returns whether this view was opened with checked map/set lookups or full verification.
    pub const fn is_path_checked(&self) -> bool {
        self.checked
    }
    /// Returns the packed fixed-prefix slice (`bytes[16 .. fixed_base]`).
    pub const fn fixed(&self) -> &'a [u8] {
        self.fixed
    }
    /// Returns the active variable-region slice (`bytes[fixed_base .. used_len]`).
    pub fn active_var(&self) -> &'a [u8] {
        &self.var[..(self.used_len().saturating_sub(self.fixed_base) as usize).min(self.var.len())]
    }
    /// Reads a [`Fixed`] field at relative byte `offset`.
    #[inline(always)]
    pub fn read_fixed<T: Fixed>(&self, off: u32) -> FixedOut<T> {
        read_fixed_in::<T>(self.fixed, 16, off)
    }
    /// Resolves root variable field `ord` out of `var_count` in `O(1)` time.
    pub fn read_var_span(&self, ord: u16, vc: u16) -> Result<(&'a [u8], u32)> {
        read_var_span_in(self.active_var(), self.fixed_base, ord, vc)
    }
}

enum UsedLen<'a> {
    Owned(u32),
    Borrowed(&'a mut u32),
}
impl UsedLen<'_> {
    #[inline(always)]
    fn get(&self) -> u32 {
        match *self {
            Self::Owned(v) => v,
            Self::Borrowed(ref v) => **v,
        }
    }
    #[inline(always)]
    fn as_mut(&mut self) -> &mut u32 {
        match self {
            Self::Owned(v) => v,
            Self::Borrowed(v) => v,
        }
    }
}

/// Split-borrow mutable account buffer backed by a 16-byte account header slice.
pub struct AccountEdit<'a> {
    envelope: &'a mut [u8; 16],
    fixed: &'a mut [u8],
    var: &'a mut [u8],
    used_len: UsedLen<'a>,
    fixed_base: u32,
    ancestors: Option<[AncestorRun; MAX_DEPTH]>,
}
/// Alias for [`AccountEdit<'a>`] wired directly into [`Account::open_mut`] and `blubber-derive`.
pub type VarEditBuf<'a> = AccountEdit<'a>;

impl<'a> AccountEdit<'a> {
    /// Opens an account slice mutably in lazy mode (`O(1)` 16-byte account header check).
    #[inline(always)]
    pub fn open<A: Account>(b: &'a mut [u8]) -> Result<Self> {
        Self::build::<A>(b, UsedLen::Owned(open_hdr::<A>(b, false)?))
    }
    /// Opens an account slice mutably in checked mode (`O(n)` schema validation).
    #[inline]
    pub fn open_verified<A: Account>(b: &'a mut [u8]) -> Result<Self> {
        Self::build::<A>(b, UsedLen::Owned(open_hdr::<A>(b, true)?))
    }
    /// Constructs a split-borrow root edit buffer from [`Account::open_mut`] arguments.
    #[inline(always)]
    pub fn open_mut<A: Account>(b: &'a mut [u8], used_len: &'a mut u32) -> Result<Self> {
        Self::build::<A>(b, UsedLen::Borrowed(used_len))
    }
    #[inline(always)]
    fn build<A: Account>(b: &'a mut [u8], used_len: UsedLen<'a>) -> Result<Self> {
        let tot = b.len();
        let (env, rest) = b
            .split_first_chunk_mut::<16>()
            .ok_or_else(|| err_at(K::Truncated, 0))?;
        let fb = check_acct_bounds::<A>(tot, rest.len(), used_len.get(), true)?;
        let (fixed, var) = rest.split_at_mut(A::FIXED_PREFIX_LEN);
        Ok(Self {
            envelope: env,
            fixed,
            var,
            used_len,
            fixed_base: fb,
            ancestors: None,
        })
    }
    /// Reborrows this root buffer for a shorter lifetime with zero ancestor copies.
    #[inline(always)]
    pub fn rb(&mut self) -> AccountEdit<'_> {
        AccountEdit {
            envelope: &mut *self.envelope,
            fixed: &mut *self.fixed,
            var: &mut *self.var,
            used_len: UsedLen::Borrowed(self.used_len.as_mut()),
            fixed_base: self.fixed_base,
            ancestors: None,
        }
    }
    /// Returns active account byte length (including the 16-byte envelope).
    #[inline(always)]
    pub fn used_len(&self) -> u32 {
        self.used_len.get()
    }
    /// Returns active variable-region byte length (`used_len - fixed_base`).
    #[inline(always)]
    pub fn var_used(&self) -> u32 {
        self.used_len.get().wrapping_sub(self.fixed_base)
    }
    /// Returns unused spare bytes available for in-place growth.
    #[inline(always)]
    pub fn spare_len(&self) -> u32 {
        spare_of(self.var.len(), self.var_used())
    }
    /// Returns the current `edit_gen` counter from envelope bytes `14..16`.
    #[inline(always)]
    pub fn edit_gen(&self) -> u16 {
        u16::from_le_bytes([self.envelope[14], self.envelope[15]])
    }
    /// Wrapping-increments envelope `edit_gen` and returns the new counter.
    pub fn bump_edit_gen(&mut self) -> u16 {
        let n = self.edit_gen().wrapping_add(1);
        self.envelope[14..16].copy_from_slice(&n.to_le_bytes());
        n
    }
    /// Reads a [`Fixed`] field at relative byte `offset` inside the packed fixed prefix.
    #[inline(always)]
    pub fn read_fixed<T: Fixed>(&self, off: u32) -> FixedOut<T> {
        read_fixed_in::<T>(self.fixed, 16, off)
    }
    /// Overwrites a [`Fixed`] field directly in place with zero splicer calls.
    #[inline(always)]
    pub fn write_fixed<T: Fixed>(&mut self, off: u32, v: T) {
        let s = off as usize;
        v.encode_into(&mut self.fixed[s..s + T::SIZE as usize]);
    }
    /// Resolves root variable field `ord` out of `var_count` immutably.
    pub fn read_var_span(&self, ord: u16, vc: u16) -> Result<(&[u8], u32)> {
        read_var_span_in(
            &self.var[..self.var_used() as usize],
            self.fixed_base,
            ord,
            vc,
        )
    }
    /// Reads root variable field `ord` immutably as `T::Ref<'_>`.
    pub fn read_var_field<T: Schema>(&self, ord: u16, vc: u16) -> Result<T::Ref<'_>> {
        let (sl, b) = self.read_var_span(ord, vc)?;
        T::open_ref(sl, b)
    }
    /// Borrows a root variable field cursor (`&mut self` enables sequential root edits).
    #[inline(always)]
    pub fn var_region(&mut self, ord: u16, vc: u16) -> VarRegion<'_> {
        let env_u = self
            .envelope
            .split_at_mut(8)
            .1
            .split_first_chunk_mut::<4>()
            .map(|(s, _)| s);
        VarRegion::mk(
            env_u,
            &mut *self.var,
            self.used_len.as_mut(),
            self.fixed_base,
            Some(&mut self.ancestors),
            VarPath::Root { ord, count: vc },
        )
    }
    /// Borrows the packed fixed-prefix slice immutably.
    pub fn fixed_slice(&self) -> &[u8] {
        self.fixed
    }
    /// Borrows the packed fixed-prefix slice mutably.
    pub fn fixed_slice_mut(&mut self) -> &mut [u8] {
        self.fixed
    }
}

// ============================================================================
// 2. Paths, Ancestors, Depth-0 Dispatcher & VarRegion<'a>
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub(crate) struct AncestorRun {
    offset: u32,
    count: u32,
    payload_tail: u32,
    stride_flags: u16,
}

const EMPTY_ANC: AncestorRun = AncestorRun {
    offset: 0,
    count: 0,
    payload_tail: 0,
    stride_flags: 4,
};
const EMPTY_DR: DirRun = DirRun {
    offset: 0,
    count: 0,
    stride: 4,
    payload_len: 0,
    check_monotone: false,
};

impl AncestorRun {
    pub(crate) fn new(
        offset: u32,
        count: u32,
        stride: u32,
        payload_tail: u32,
        mono: bool,
    ) -> Result<Self> {
        if !(4..=0x7FFF).contains(&stride) {
            return Err(err(K::InvalidSchema));
        }
        Ok(Self {
            offset,
            count,
            payload_tail,
            stride_flags: (stride as u16) | if mono { 0x8000 } else { 0 },
        })
    }
    fn to_dir_run(self, vu: u32) -> Result<DirRun> {
        let payload_len = vu
            .checked_sub(self.payload_tail)
            .ok_or_else(|| err_at(K::InvalidBoundary, self.offset))?;
        Ok(DirRun {
            offset: self.offset,
            count: self.count,
            stride: (self.stride_flags & 0x7FFF) as u32,
            payload_len,
            check_monotone: (self.stride_flags & 0x8000) != 0,
        })
    }
}

/// Lazily initialized ancestor directory-run scratchpad for standalone nested [`VarRegion`]s.
#[derive(Default)]
pub struct AncestorScratch(Option<[AncestorRun; MAX_DEPTH]>);
impl AncestorScratch {
    /// Creates an empty scratchpad with zero array initialization.
    pub const fn new() -> Self {
        Self(None)
    }
}

#[derive(Clone, Copy, Debug)]
enum VarPath {
    Root { ord: u16, count: u16 },
    Nested { start: u32, tail: u32, depth: u8 },
}

fn struct_anc_run(
    vs: u32,
    ord: u16,
    vc: u16,
    end: u32,
    vu: u32,
    fb: u32,
) -> Result<Option<AncestorRun>> {
    if ord + 1 >= vc {
        return Ok(None);
    }
    let plen = end
        .checked_sub(vs + ((vc - 1) as u32) * 4)
        .ok_or_else(|| err_at(K::Truncated, fb + end))?;
    Ok(Some(AncestorRun::new(
        vs + (ord as u32) * 4,
        (vc - 1 - ord) as u32,
        4,
        vu - plen,
        true,
    )?))
}

#[inline(never)]
fn push_ancestor(
    anc: &mut Option<&mut Option<[AncestorRun; MAX_DEPTH]>>,
    i: usize,
    r: AncestorRun,
) -> Result<()> {
    if i >= MAX_DEPTH {
        return Err(err(K::DepthExceeded));
    }
    anc.as_deref_mut()
        .ok_or_else(|| err(K::DepthExceeded))?
        .get_or_insert([EMPTY_ANC; MAX_DEPTH])[i] = r;
    Ok(())
}

#[inline(never)]
fn dispatch_nested<R>(
    depth: u8,
    anc: Option<&Option<[AncestorRun; MAX_DEPTH]>>,
    vu: u32,
    extra: Option<DirRun>,
    f: impl FnOnce(&[DirRun]) -> Result<R>,
) -> Result<R> {
    let mut out = [EMPTY_DR; MAX_DEPTH + 1];
    let slots = anc
        .and_then(|o| o.as_ref())
        .ok_or_else(|| err(K::InvalidSchema))?;
    let mut n = 0;
    while n < depth as usize {
        out[n] = slots[n].to_dir_run(vu)?;
        n += 1;
    }
    if let Some(ex) = extra {
        if n >= out.len() {
            return Err(err(K::DepthExceeded));
        }
        out[n] = ex;
        n += 1;
    }
    f(&out[..n])
}

#[inline(always)]
fn dispatch_runs<R>(
    path: VarPath,
    anc: Option<&Option<[AncestorRun; MAX_DEPTH]>>,
    vu: u32,
    fb: u32,
    extra: Option<DirRun>,
    f: impl FnOnce(&[DirRun]) -> Result<R>,
) -> Result<R> {
    let res = match path {
        VarPath::Root { ord, count } => {
            if count == 0 || ord >= count {
                return Err(err(K::InvalidSchema));
            }
            let root = if ord + 1 >= count {
                None
            } else {
                let db = ((count - 1) as u32) * 4;
                let plen = vu.checked_sub(db).ok_or_else(|| err_at(K::Truncated, vu))?;
                Some(DirRun {
                    offset: (ord as u32) * 4,
                    count: (count - 1 - ord) as u32,
                    stride: 4,
                    payload_len: plen,
                    check_monotone: true,
                })
            };
            match (root, extra) {
                (None, None) => f(&[]),
                (Some(r), None) | (None, Some(r)) => f(&[r]),
                (Some(r), Some(ex)) => f(&[r, ex]),
            }
        }
        VarPath::Nested { depth: 0, .. } => match extra {
            None => f(&[]),
            Some(r) => f(&[r]),
        },
        VarPath::Nested { depth, .. } => dispatch_nested(depth, anc, vu, extra, f),
    };
    res.map_err(|e| rebase_var_err(e, fb))
}

fn rotate_suffix(buf: &mut [u8], end: usize, used: usize, parked: usize, park: bool) {
    if parked >= used {
        let (l, r) = buf.split_at_mut(parked);
        l[end..used].swap_with_slice(r);
    } else {
        let (spare, tail) = (buf.len() - used, &mut buf[end..]);
        if park {
            tail.reverse();
        }
        tail[..spare].reverse();
        tail[spare..].reverse();
        if !park {
            tail.reverse();
        }
    }
}

/// Covariant, reborrowable cursor over a variable-length region inside an account buffer.
pub struct VarRegion<'a> {
    envelope_used: Option<&'a mut [u8; 4]>,
    pub(crate) var: &'a mut [u8],
    pub(crate) used_len: &'a mut u32,
    pub(crate) fixed_base: u32,
    ancestors: Option<&'a mut Option<[AncestorRun; MAX_DEPTH]>>,
    path: VarPath,
}

impl<'a> VarRegion<'a> {
    #[inline(always)]
    fn mk(
        envelope_used: Option<&'a mut [u8; 4]>,
        var: &'a mut [u8],
        used_len: &'a mut u32,
        fixed_base: u32,
        ancestors: Option<&'a mut Option<[AncestorRun; MAX_DEPTH]>>,
        path: VarPath,
    ) -> Self {
        Self {
            envelope_used,
            var,
            used_len,
            fixed_base,
            ancestors,
            path,
        }
    }
    fn standalone_inner(
        b: &'a mut [u8],
        used: &'a mut u32,
        start: u32,
        end: u32,
        anc: Option<&'a mut Option<[AncestorRun; MAX_DEPTH]>>,
    ) -> Result<Self> {
        if (*used as usize) > b.len() {
            return Err(err_at(K::UsedLength, 0));
        }
        if start > end || end > *used {
            return Err(err_at(K::InvalidBoundary, start));
        }
        Ok(Self::mk(
            None,
            b,
            used,
            0,
            anc,
            VarPath::Nested {
                start,
                tail: *used - end,
                depth: 0,
            },
        ))
    }
    /// Creates a standalone cursor referencing `[start..end)` inside `bytes`.
    pub fn standalone(b: &'a mut [u8], used: &'a mut u32, start: u32, end: u32) -> Result<Self> {
        Self::standalone_inner(b, used, start, end, None)
    }
    /// Creates a standalone cursor covering `[0..*used_len)` with an ancestor scratchpad.
    pub fn standalone_with_scratch(
        b: &'a mut [u8],
        used: &'a mut u32,
        sc: &'a mut AncestorScratch,
    ) -> Result<Self> {
        let end = *used;
        Self::standalone_inner(b, used, 0, end, Some(&mut sc.0))
    }
    /// Creates a standalone cursor covering the full active slice `[0..*used_len)`.
    pub fn standalone_full(b: &'a mut [u8], used: &'a mut u32) -> Result<Self> {
        let end = *used;
        Self::standalone_inner(b, used, 0, end, None)
    }
    /// Reborrows this region cursor for a shorter lifetime with zero stack copies.
    #[inline(always)]
    pub fn rb(&mut self) -> VarRegion<'_> {
        VarRegion::mk(
            self.envelope_used.as_deref_mut(),
            &mut *self.var,
            &mut *self.used_len,
            self.fixed_base,
            self.ancestors.as_deref_mut(),
            self.path,
        )
    }
    /// Returns the current active account byte length.
    #[inline(always)]
    pub fn used_len(&self) -> u32 {
        *self.used_len
    }
    #[inline(always)]
    pub(crate) fn var_used(&self) -> u32 {
        (*self.used_len).wrapping_sub(self.fixed_base)
    }
    /// Returns unused spare bytes available for in-place growth.
    #[inline(always)]
    pub fn spare_len(&self) -> u32 {
        spare_of(self.var.len(), self.var_used())
    }
    #[inline(always)]
    pub(crate) fn active_var(&self) -> &[u8] {
        &self.var[..self.var_used() as usize]
    }
    /// Resolves this cursor's current `var`-relative byte span.
    #[inline(always)]
    pub fn span(&self) -> Result<Span> {
        let vu = self.var_used();
        let res = match self.path {
            VarPath::Root { ord: 0, count: 1 } => Ok(sp(0, vu)),
            VarPath::Root { ord, count } => struct_var_span(self.active_var(), ord, count),
            VarPath::Nested { start, tail, .. } => {
                let end = vu
                    .checked_sub(tail)
                    .ok_or_else(|| err_at(K::Truncated, start))?;
                if start > end || end > vu {
                    Err(err_at(K::InvalidBoundary, start))
                } else {
                    Ok(sp(start, end))
                }
            }
        };
        res.map_err(|e| rebase_var_err(e, self.fixed_base))
    }
    /// Returns this cursor's current account-relative start byte offset.
    #[inline(always)]
    pub fn base_offset(&self) -> Result<u32> {
        check_add_u32(self.fixed_base, self.span()?.start)
    }
    /// Borrows the current bytes stored in this region.
    #[inline(always)]
    pub fn read_bytes(&self) -> Result<&[u8]> {
        let s = self.span()?;
        Ok(&self.active_var()[s.start as usize..s.end as usize])
    }
    #[inline(always)]
    pub(crate) fn into_exact_mut_slice(self, exp: u32) -> Result<&'a mut [u8]> {
        let s = self.span()?;
        let act = s.end.wrapping_sub(s.start);
        if act != exp {
            return Err(exact_len_error(act as usize, exp as usize)
                .rebase(check_add_u32(self.fixed_base, s.start)?));
        }
        Ok(&mut self.var[s.start as usize..s.end as usize])
    }

    #[inline(always)]
    fn has_no_runs(&self, ex: Option<DirRun>) -> bool {
        ex.is_none()
            && match self.path {
                VarPath::Root { ord, count } => count > 0 && ord.wrapping_add(1) == count,
                VarPath::Nested { depth: 0, .. } => true,
                VarPath::Nested { .. } => false,
            }
    }

    #[inline(always)]
    fn try_tail_reserve(
        &mut self,
        t: Span,
        rl: u32,
        cp: Option<CountPatch>,
    ) -> Option<Result<Span>> {
        let fb = self.fixed_base;
        let old_used = *self.used_len;
        if old_used < fb || self.var.len() > u32::MAX as usize {
            return None;
        }
        let vu = old_used.wrapping_sub(fb);
        if (vu as usize) > self.var.len() || t.end != vu || t.start > vu {
            return None;
        }
        let new_vu = t.start.checked_add(rl)?;
        let new_used = fb.checked_add(new_vu)?;
        if (new_vu as usize) > self.var.len() {
            return Some(Err(err_at(K::Capacity, new_used)));
        }
        if let Some(c) = cp {
            let ce = c.offset.checked_add(4)?;
            if ce > t.start {
                return None;
            }
            let off = c.offset as usize;
            self.var[off..off.wrapping_add(4)].copy_from_slice(&c.new_count.to_le_bytes());
        }
        *self.used_len = new_used;
        if let Some(slot) = self.envelope_used.as_deref_mut() {
            slot.copy_from_slice(&new_used.to_le_bytes());
        }
        Some(Ok(sp(t.start, new_vu)))
    }

    #[inline(always)]
    fn with_runs<R>(
        &mut self,
        ex: Option<DirRun>,
        f: impl FnOnce(&mut [u8], &mut u32, u32, &[DirRun]) -> Result<R>,
    ) -> Result<R> {
        let (vu, fb, anc) = (self.var_used(), self.fixed_base, self.ancestors.as_deref());
        let out = dispatch_runs(self.path, anc, vu, fb, ex, |r| {
            f(self.var, self.used_len, fb, r)
        })?;
        if let Some(slot) = self.envelope_used.as_deref_mut() {
            slot.copy_from_slice(&self.used_len.to_le_bytes());
        }
        Ok(out)
    }
    #[inline(always)]
    pub(crate) fn splice_subspan(
        &mut self,
        t: Span,
        rep: &[u8],
        cp: Option<CountPatch>,
        ex: Option<DirRun>,
    ) -> Result<()> {
        if self.has_no_runs(ex) {
            if let Ok(rl) = checked_u32(rep.len()) {
                if let Some(res) = self.try_tail_reserve(t, rl, cp) {
                    let slot = res?;
                    self.var[slot.start as usize..slot.end as usize].copy_from_slice(rep);
                    return Ok(());
                }
            }
        }
        self.with_runs(ex, |v, u, fb, r| splice_region(u, fb, v, t, rep, cp, r))?;
        Ok(())
    }
    #[inline(always)]
    pub(crate) fn splice_reserve_subspan(
        &mut self,
        t: Span,
        rl: u32,
        cp: Option<CountPatch>,
        ex: Option<DirRun>,
    ) -> Result<Span> {
        if self.has_no_runs(ex) {
            if let Some(res) = self.try_tail_reserve(t, rl, cp) {
                return res;
            }
        }
        self.with_runs(ex, |v, u, fb, r| splice_reserve(u, fb, v, t, rl, cp, r))
    }
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn splice_indexed_subspan(
        &mut self,
        dt: Span,
        dr: &[u8],
        vt: Span,
        vl: u32,
        cp: Option<CountPatch>,
        sr: Option<DirRun>,
    ) -> Result<Span> {
        self.with_runs(None, |v, u, fb, r| {
            splice_indexed_reserve(u, fb, v, dt, dr, vt, vl, cp, r, sr)
        })
    }
    #[inline(always)]
    pub(crate) fn preflight_ancestors(
        &self,
        delta: i64,
        lim: u32,
        cp: Option<CountPatch>,
    ) -> Result<()> {
        if self.has_no_runs(None) {
            let len = self.var.len();
            if len <= u32::MAX as usize
                && (lim as usize) <= len
                && cp.is_none_or(|c| (c.offset as u64).wrapping_add(4) <= (lim as u64))
            {
                return Ok(());
            }
        }
        dispatch_runs(
            self.path,
            self.ancestors.as_deref(),
            self.var_used(),
            self.fixed_base,
            None,
            |r| preflight_dir_runs(self.var, r, delta, lim, cp),
        )
    }
    /// Replaces this entire region with `repl` (equal-length direct overwrite fast path).
    #[inline(always)]
    pub fn splice_replace(&mut self, repl: &[u8]) -> Result<()> {
        let s = self.span()?;
        if (s.end.wrapping_sub(s.start)) as usize == repl.len() {
            self.var[s.start as usize..s.end as usize].copy_from_slice(repl);
            return Ok(());
        }
        self.splice_subspan(s, repl, None, None)
    }
    pub(crate) fn splice_reserve_and_write(
        &mut self,
        nlen: u32,
        w: impl FnOnce(&mut [u8]) -> Result<()>,
    ) -> Result<()> {
        let s = self.span()?;
        let slot = if s.end - s.start == nlen {
            s
        } else {
            self.splice_reserve_subspan(s, nlen, None, None)?
        };
        w(&mut self.var[slot.start as usize..slot.end as usize])
    }
    /// Measures and encodes `init` for schema `T` over this region (validate-before-write).
    pub fn splice_encode<T: Schema>(&mut self, init: &T::Init<'_>) -> Result<()> {
        self.splice_reserve_and_write(T::measure(init)?, |dst| T::encode(init, dst))
    }
    fn adjust_tail(&mut self, tail: u32, old: u32, new: u32) -> Result<()> {
        if new > old {
            self.splice_reserve_subspan(sp(tail, tail), new - old, None, None)?;
        } else if new < old {
            self.splice_reserve_subspan(sp(tail - (old - new), tail), 0, None, None)?;
        }
        Ok(())
    }

    /// Runs an in-place growable/shrinkable primitive (`ChunkedList` / `PagedMap`) over
    /// this region, preserving ancestor `DirRun`s, error rebasing, and zero-writes-on-error.
    pub(crate) fn edit_growable_in_place<R>(
        &mut self,
        try_first: bool,
        mut op: impl FnMut(&mut [u8], u32) -> Result<(u32, R)>,
    ) -> Result<R> {
        let s = self.span()?;
        let (fb, old, vu, cap) = (
            self.fixed_base,
            s.end - s.start,
            self.var_used(),
            checked_u32(self.var.len())?,
        );
        let (base, suffix, spare) = (check_add_u32(fb, s.start)?, vu - s.end, cap - vu);
        if spare > 0 {
            self.preflight_ancestors(spare as i64, s.start, None)?;
        }
        if old > 0 {
            self.preflight_ancestors(-(old as i64), s.start, None)?;
        }
        if suffix == 0 {
            let (new, out) =
                op(&mut self.var[s.start as usize..], old).map_err(|e| e.rebase(base))?;
            self.adjust_tail(s.end, old, new)?;
            return Ok(out);
        }
        if try_first || spare == 0 {
            match op(&mut self.var[s.start as usize..s.end as usize], old) {
                Ok((new, out)) => {
                    if new < old {
                        self.splice_reserve_subspan(sp(s.start + new, s.end), 0, None, None)?;
                    }
                    return Ok(out);
                }
                Err(Error::Fault {
                    kind: K::Capacity, ..
                }) if spare > 0 => {}
                Err(e) => return Err(e.rebase(base)),
            }
        }
        let parked = cap - suffix;
        rotate_suffix(self.var, s.end as usize, vu as usize, parked as usize, true);
        match op(&mut self.var[s.start as usize..parked as usize], old) {
            Ok((new, out)) => {
                move_bytes(self.var, sp(parked, cap), s.start + new)
                    .map_err(|e| rebase_var_err(e, fb))?;
                self.adjust_tail(vu, old, new)?;
                Ok(out)
            }
            Err(e) => {
                rotate_suffix(
                    self.var,
                    s.end as usize,
                    vu as usize,
                    parked as usize,
                    false,
                );
                Err(e.rebase(base))
            }
        }
    }

    #[inline(always)]
    pub(crate) fn descend_fixed_leaf(self, child: Span) -> VarRegion<'a> {
        let vu = self.var_used();
        VarRegion::mk(
            None,
            self.var,
            self.used_len,
            self.fixed_base,
            None,
            VarPath::Nested {
                start: child.start,
                tail: vu.wrapping_sub(child.end),
                depth: 0,
            },
        )
    }

    pub(crate) fn descend_to(
        mut self,
        child: Span,
        extra: Option<AncestorRun>,
    ) -> Result<VarRegion<'a>> {
        let (vu, fb) = (self.var_used(), self.fixed_base);
        if child.start > child.end || child.end > vu {
            return Err(err_at(K::InvalidBoundary, check_add_u32(fb, child.start)?));
        }
        let mut depth = match self.path {
            VarPath::Root { ord, count } => match struct_anc_run(0, ord, count, vu, vu, fb)? {
                Some(run) => {
                    push_ancestor(&mut self.ancestors, 0, run)?;
                    1
                }
                None => 0,
            },
            VarPath::Nested { depth, .. } => depth as usize,
        };
        if let Some(run) = extra {
            push_ancestor(&mut self.ancestors, depth, run)?;
            depth += 1;
        }
        Ok(VarRegion::mk(
            self.envelope_used,
            self.var,
            self.used_len,
            fb,
            self.ancestors,
            VarPath::Nested {
                start: child.start,
                tail: vu - child.end,
                depth: depth as u8,
            },
        ))
    }

    /// Consumes `self` and descends into variable field `ord` of a nested Blubber struct.
    pub fn descend_struct_field(self, fl: u32, ord: u16, vc: u16) -> Result<VarRegion<'a>> {
        let (p, fb) = (self.span()?, self.fixed_base);
        if p.end - p.start < fl {
            return Err(err_at(K::Truncated, check_add_u32(fb, p.start)?));
        }
        let vs = p.start + fl;
        let rel = struct_var_span(&self.active_var()[vs as usize..p.end as usize], ord, vc)
            .map_err(|e| rebase_var_err(e, fb + vs))?;
        let ex = struct_anc_run(vs, ord, vc, p.end, self.var_used(), fb)?;
        self.descend_to(sp(vs + rel.start, vs + rel.end), ex)
    }

    fn descend_tag(self, expected: u8) -> Result<Option<VarRegion<'a>>> {
        let s = self.span()?;
        if s.start == s.end {
            return Err(err_at(
                K::Truncated,
                check_add_u32(self.fixed_base, s.start)?,
            ));
        }
        if self.active_var()[s.start as usize] != expected {
            return Ok(None);
        }
        Ok(Some(self.descend_to(sp(s.start + 1, s.end), None)?))
    }

    /// Consumes `self` and, if byte 0 equals `expected_tag`, descends into the variant's struct payload.
    pub fn descend_enum_variant(
        self,
        tag: u8,
        fl: u32,
        vc: u16,
    ) -> Result<Option<RecordRegion<'a>>> {
        match self.descend_tag(tag)? {
            Some(c) => Ok(Some(RecordRegion::new(c, fl, vc)?)),
            None => Ok(None),
        }
    }
}

// ============================================================================
// 3. MutFromRegion, RecordRegion, RecordHandle, EnumMut, StrMut, OptionMut
// ============================================================================

/// Constructs a schema's in-place mutable handle `Self::Mut<'a>` from a [`VarRegion<'a>`].
pub trait MutFromRegion: Schema {
    /// Wraps `region` into `Self::Mut<'a>` after validating any exact-width requirements.
    fn from_var_region<'a>(region: VarRegion<'a>) -> Result<Self::Mut<'a>>;
}
impl<T: Fixed> MutFromRegion for T {
    #[inline(always)]
    fn from_var_region<'a>(r: VarRegion<'a>) -> Result<FixedMut<'a, T>> {
        FixedMut::new(r.into_exact_mut_slice(T::SIZE)?)
    }
}

/// Mutable cursor over a Blubber binary format struct record (or struct-payload enum variant).
pub struct RecordRegion<'a> {
    region: VarRegion<'a>,
    start: u32,
    fixed_len: u32,
    var_count: u16,
}

impl<'a> RecordRegion<'a> {
    /// Validates minimum fixed + variable directory length and constructs [`RecordRegion<'a>`].
    pub fn new(region: VarRegion<'a>, fl: u32, vc: u16) -> Result<Self> {
        let s = region.span()?;
        let min_len = check_add_u32(fl, if vc >= 2 { ((vc - 1) as u32) * 4 } else { 0 })?;
        if s.end - s.start < min_len {
            return Err(err_at(K::Truncated, region.fixed_base + s.end));
        }
        Ok(Self {
            region,
            start: s.start,
            fixed_len: fl,
            var_count: vc,
        })
    }
    /// Reborrows this record cursor for a shorter lifetime.
    #[inline(always)]
    pub fn rb(&mut self) -> RecordRegion<'_> {
        RecordRegion {
            region: self.region.rb(),
            start: self.start,
            fixed_len: self.fixed_len,
            var_count: self.var_count,
        }
    }
    /// Reads a [`Fixed`] field at relative byte `offset` inside this record's fixed prefix.
    #[inline(always)]
    pub fn read_fixed<T: Fixed>(&self, off: u32) -> FixedOut<T> {
        read_fixed_in::<T>(
            &self.region.var[self.start as usize..],
            self.region.fixed_base + self.start,
            off,
        )
    }
    /// Overwrites a [`Fixed`] field directly in place with zero splicer calls.
    #[inline(always)]
    pub fn write_fixed<T: Fixed>(&mut self, off: u32, v: T) {
        let s = (self.start + off) as usize;
        v.encode_into(&mut self.region.var[s..s + T::SIZE as usize]);
    }
    /// Consumes this record cursor and descends into variable field `ord`.
    #[inline(always)]
    pub fn var_field(self, ord: u16) -> Result<VarRegion<'a>> {
        self.region
            .descend_struct_field(self.fixed_len, ord, self.var_count)
    }
    /// Borrows this record's packed fixed-prefix slice mutably.
    pub fn fixed_slice_mut(&mut self) -> &mut [u8] {
        &mut self.region.var[self.start as usize..(self.start + self.fixed_len) as usize]
    }
}

/// Phantom-typed mutable handle for a `#[blubber::record]` struct `R` (type-safe `get`/`set`).
pub struct RecordHandle<'a, R: Schema> {
    inner: RecordRegion<'a>,
    _marker: PhantomData<R>,
}
impl<'a, R: Schema> Deref for RecordHandle<'a, R> {
    type Target = RecordRegion<'a>;
    #[inline(always)]
    fn deref(&self) -> &RecordRegion<'a> {
        &self.inner
    }
}
impl<'a, R: Schema> DerefMut for RecordHandle<'a, R> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut RecordRegion<'a> {
        &mut self.inner
    }
}
impl<'a, R: Schema> RecordHandle<'a, R> {
    /// Wraps a validated [`RecordRegion<'a>`] as a typed handle for `R`.
    #[inline(always)]
    pub const fn new(inner: RecordRegion<'a>) -> Self {
        Self {
            inner,
            _marker: PhantomData,
        }
    }
    /// Reborrows this handle for a shorter lifetime.
    #[inline(always)]
    pub fn rb(&mut self) -> RecordHandle<'_, R> {
        RecordHandle::new(self.inner.rb())
    }
    /// Consumes this handle and descends into variable field `ord`.
    #[inline(always)]
    pub fn var_field(self, ord: u16) -> Result<VarRegion<'a>> {
        self.inner.var_field(ord)
    }
    /// Opens an immutable view of `R` over the current bytes.
    pub fn get(&self) -> Result<R::Ref<'_>> {
        R::open_ref(
            self.inner.region.read_bytes()?,
            self.inner.region.base_offset()?,
        )
    }
    /// Replaces this record with a type-checked `R::Init<'_>`.
    pub fn set(&mut self, init: &R::Init<'_>) -> Result<()> {
        self.inner.region.splice_encode::<R>(init)
    }
    /// Unwraps the underlying [`RecordRegion<'a>`].
    #[inline(always)]
    pub fn into_region(self) -> RecordRegion<'a> {
        self.inner
    }
}

macro_rules! impl_region_wrapper {
    ($ty:ident [$($g:tt)*] [$($a:tt)*] => $schema:ty, $doc:literal { $($body:tt)* }) => {
        #[doc = $doc]
        pub struct $ty<'a, $($g)*> { region: VarRegion<'a>, _m: PhantomData<($($a,)*)> }
        impl<'a, $($g)*> $ty<'a, $($a)*> {
            /// Wraps a [`VarRegion<'a>`] cursor as this handle.
            #[inline(always)] pub const fn from_region(region: VarRegion<'a>) -> Self { Self { region, _m: PhantomData } }
            /// Reborrows this handle for a shorter lifetime.
            #[inline(always)] pub fn rb(&mut self) -> $ty<'_, $($a)*> { $ty::from_region(self.region.rb()) }
            /// Opens an immutable view over the current bytes.
            pub fn get(&self) -> Result<<$schema as Schema>::Ref<'_>> { <$schema as Schema>::open_ref(self.region.read_bytes()?, self.region.base_offset()?) }
            $($body)*
        }
    };
}

impl_region_wrapper!(EnumMut [E: Schema] [E] => E, "Phantom-typed mutable handle for a variable `#[repr(u8)]` enum `E`." {
    /// Reads the leading 1-byte wire discriminant tag.
    pub fn tag(&self) -> Result<u8> { let b = self.region.base_offset()?; self.region.read_bytes()?.first().copied().ok_or_else(|| err_at(K::Truncated, b)) }
    /// Replaces the enum with a type-checked `E::Init<'_>`.
    pub fn set(&mut self, init: &E::Init<'_>) -> Result<()> { self.region.splice_encode::<E>(init) }
    /// If the discriminant matches `expected_tag`, descends into its struct payload.
    pub fn as_variant_record(self, tag: u8, fl: u32, vc: u16) -> Result<Option<RecordRegion<'a>>> { self.region.descend_enum_variant(tag, fl, vc) }
    /// If the discriminant matches `expected_tag`, descends into its single payload `V::Mut<'a>`.
    pub fn as_variant_payload<V: MutFromRegion>(self, tag: u8) -> Result<Option<V::Mut<'a>>> {
        match self.region.descend_tag(tag)? { Some(c) => Ok(Some(V::from_var_region(c)?)), None => Ok(None) }
    }
    /// If the discriminant matches `expected_tag`, verifies an empty unit payload.
    pub fn as_variant_unit(self, tag: u8) -> Result<Option<()>> {
        let Some(c) = self.region.descend_tag(tag)? else { return Ok(None); };
        let s = c.span()?;
        if s.start != s.end { return Err(err_at(K::InvalidBoundary, check_add_u32(c.fixed_base, s.start)?)); }
        Ok(Some(()))
    }
});

impl_region_wrapper!(StrMut [] [] => Str, "In-place mutable handle for a parent-delimited UTF-8 [`Str`] region." {
    /// Returns the current UTF-8 byte length.
    pub fn len(&self) -> Result<u32> { let s = self.region.span()?; Ok(s.end - s.start) }
    /// Returns `true` when this string has zero bytes.
    pub fn is_empty(&self) -> Result<bool> { Ok(self.len()? == 0) }
    /// Overwrites this string with `value` (equal-length direct overwrite bypasses `splice`).
    #[inline(always)]
    pub fn set(&mut self, value: &str) -> Result<()> { self.region.splice_replace(value.as_bytes()) }
    /// Appends `suffix` to the end of this string in place.
    pub fn append(&mut self, suffix: &str) -> Result<()> {
        let s = self.region.span()?;
        if suffix.is_empty() { return Ok(()); }
        self.region.splice_subspan(sp(s.end, s.end), suffix.as_bytes(), None, None)
    }
    /// Truncates this string to `new_len` bytes, rejecting non-UTF-8 char boundaries.
    pub fn truncate(&mut self, new_len: u32) -> Result<()> {
        let s = self.region.span()?;
        if new_len >= s.end - s.start { return Ok(()); }
        let base = check_add_u32(self.region.fixed_base, s.start)?;
        let txt = <Str as Schema>::open_ref(&self.region.active_var()[s.start as usize..s.end as usize], base)?;
        if !txt.is_char_boundary(new_len as usize) { return Err(err_at(K::Utf8Boundary, base + new_len)); }
        self.region.splice_reserve_subspan(sp(s.start + new_len, s.end), 0, None, None)?;
        Ok(())
    }
    /// Clears this string to empty (`""`).
    pub fn clear(&mut self) -> Result<()> { self.set("") }
});
impl MutFromRegion for Str {
    #[inline(always)]
    fn from_var_region<'a>(r: VarRegion<'a>) -> Result<StrMut<'a>> {
        Ok(StrMut::from_region(r))
    }
}

impl_region_wrapper!(OptionMut [T: Schema] [T] => Option<T>, "In-place mutable handle for a variable-width [`Option<T>`] region." {
    /// Returns whether the stored option is currently `Some`.
    pub fn is_some(&self) -> Result<bool> {
        let b = self.region.base_offset()?;
        let (&tag, rest) = self.region.read_bytes()?.split_first().ok_or_else(|| err_at(K::Truncated, b))?;
        match tag { 0 if rest.is_empty() => Ok(false), 0 => Err(err_at(K::InvalidBoundary, b + 1)), 1 => Ok(true), _ => Err(err_at(K::InvalidTag, b)) }
    }
    /// Replaces the stored option with `value`.
    pub fn set(&mut self, value: &Option<T::Init<'_>>) -> Result<()> { self.region.splice_encode::<Option<T>>(value) }
    /// Sets the option to `None` (`[0u8]`).
    pub fn set_none(&mut self) -> Result<()> { self.region.splice_replace(&[0u8]) }
    /// Sets the option to `Some(value)`.
    pub fn set_some(&mut self, value: &T::Init<'_>) -> Result<()> {
        let tot = check_add_u32(1, T::measure(value)?)?;
        self.region.splice_reserve_and_write(tot, |dst| {
            let (tag, rest) = dst.split_first_mut().ok_or_else(|| err_at(K::Truncated, 0))?;
            *tag = 1;
            T::encode(value, rest)
        })
    }
    /// Consumes `self` and descends into the inner `T::Mut<'a>` if `Some`, or `Ok(None)`.
    pub fn some_mut(self) -> Result<Option<T::Mut<'a>>> where T: MutFromRegion {
        if !self.is_some()? { return Ok(None); }
        let s = self.region.span()?;
        Ok(Some(T::from_var_region(self.region.descend_to(sp(s.start + 1, s.end), None)?)?))
    }
});
impl<T: Schema> MutFromRegion for Option<T> {
    #[inline(always)]
    fn from_var_region<'a>(r: VarRegion<'a>) -> Result<OptionMut<'a, T>> {
        Ok(OptionMut::from_region(r))
    }
}

// ============================================================================
// 4. Type-Alias-Safe Field Dispatch Helpers for `blubber-derive` v2
// ============================================================================

/// Validates that `bytes.len() == expected`, returning `Truncated` or `InvalidBoundary`.
#[inline(always)]
pub fn check_exact_len(b: &[u8], expected: usize) -> Result<()> {
    if b.len() != expected {
        Err(exact_len_error(b.len(), expected))
    } else {
        Ok(())
    }
}
/// Checked `u32` addition returning `ErrorKind::ArithmeticOverflow` on overflow.
#[inline(always)]
pub const fn check_add_u32(a: u32, b: u32) -> Result<u32> {
    match a.checked_add(b) {
        Some(v) => Ok(v),
        None => Err(err(K::ArithmeticOverflow)),
    }
}
/// Compile-time Blubber struct layout: `(fixed_len, var_count, offsets_or_ords, payload_start, min_size)`.
pub const fn compute_struct_layout<const N: usize>(
    fixed: [Option<u32>; N],
    mins: [u32; N],
) -> (u32, u16, [u32; N], u32, u32) {
    let (mut off, mut ord, mut vmin, mut i, mut slots) = (0u32, 0u16, 0u32, 0usize, [0u32; N]);
    while i < N {
        if let Some(w) = fixed[i] {
            assert!(w > 0, "fixed width must be > 0");
            slots[i] = off;
            off = add_c(off, w);
        } else {
            slots[i] = ord as u32;
            ord = match ord.checked_add(1) {
                Some(v) => v,
                None => panic!("var_count overflow"),
            };
            vmin = add_c(vmin, mins[i]);
        }
        i += 1;
    }
    let ps = add_c(off, if ord >= 2 { ((ord - 1) as u32) * 4 } else { 0 });
    (off, ord, slots, ps, add_c(ps, vmin))
}
/// Compile-time checked sum of strictly positive fixed field widths.
pub const fn sum_fixed_widths(widths: &[u32]) -> u32 {
    let (mut total, mut i) = (0u32, 0usize);
    while i < widths.len() {
        assert!(widths[i] > 0, "fixed width must be > 0");
        total = add_c(total, widths[i]);
        i += 1;
    }
    assert!(total > 0, "fixed struct SIZE must be > 0");
    total
}
/// Compile-time minimum of a non-empty `u32` slice.
pub const fn min_u32(v: &[u32]) -> u32 {
    let (mut best, mut i) = (v[0], 1usize);
    while i < v.len() {
        if v[i] < best {
            best = v[i];
        }
        i += 1;
    }
    best
}
/// Compile-time size and rule validation for `#[blubber::record(fixed[, padded])]` enums.
pub const fn compute_fixed_enum_size(w: &[u32], padded: bool) -> u32 {
    let (mut lo, mut hi, mut i) = (w[0], w[0], 1usize);
    while i < w.len() {
        if w[i] < lo {
            lo = w[i];
        }
        if w[i] > hi {
            hi = w[i];
        }
        i += 1;
    }
    assert!(
        if padded { lo < hi } else { lo == hi },
        "fixed enum widths disagree with padded"
    );
    let total = add_c(1, hi);
    assert!(total <= 128, "fixed enum width exceeds 128 bytes");
    total
}
/// Compile-time cross-checks verifying `WIRE_DESCRIPTOR`, `DEPTH <= MAX_DEPTH`, and `FIXED_SIZE`.
#[doc(hidden)]
pub const fn assert_schema_const<T: Schema>() {
    let _ = T::WIRE_DESCRIPTOR.encoded_len();
    assert!(
        (T::DEPTH as usize) <= MAX_DEPTH && T::DEPTH == T::WIRE_DESCRIPTOR.depth(),
        "invalid schema depth"
    );
    match (T::WIRE_DESCRIPTOR.fixed_width(), T::FIXED_SIZE) {
        (Some(a), Some(b)) => assert!(
            a == b,
            "WIRE_DESCRIPTOR.fixed_width() != Schema::FIXED_SIZE"
        ),
        (None, None) => {}
        _ => panic!("WIRE_DESCRIPTOR fixed/variable kind mismatch"),
    }
}
/// Checks trailing zero padding starting at `used` bytes inside a padded fixed enum slice.
pub fn check_trailing_zero_padding(b: &[u8], used: u32) -> Result<()> {
    if (used as usize) < b.len() {
        check_zero_padding(&b[used as usize..]).map_err(|e| e.rebase(used))?;
    }
    Ok(())
}
/// Validates struct payload slice length on `open_ref`.
#[inline(always)]
pub fn check_struct_open_len(b: &[u8], base: u32, fl: u32, vc: u16, ps: u32) -> Result<()> {
    let len = checked_u32(b.len())?;
    if vc == 0 {
        check_exact_len(b, fl as usize).map_err(|e| e.rebase(base))?;
    } else if len < ps {
        return Err(err_at(K::Truncated, base.saturating_add(len)));
    }
    Ok(())
}
/// Validates and slices one variable field `ord` during struct `validate`.
pub fn next_struct_var_slice<'a>(
    b: &'a [u8],
    fl: u32,
    ps: u32,
    plen: u32,
    vc: u16,
    ord: u32,
    prev: &mut u32,
) -> Result<(&'a [u8], u32)> {
    let last = ord + 1 == vc as u32;
    let cur = if last {
        plen
    } else {
        read_u32(b, fl + ord * 4)?
    };
    if cur < *prev || cur > plen {
        return Err(err_at(
            K::InvalidBoundary,
            if last { ps } else { fl + ord * 4 },
        ));
    }
    let (s, e) = (ps + *prev, ps + cur);
    *prev = cur;
    Ok((&b[s as usize..e as usize], s))
}
/// Reads variable field `ord` out of `var_count` from a struct payload slice (`bytes[fixed_len..]`).
pub fn read_struct_var_field<'a, T: Schema>(
    b: &'a [u8],
    base: u32,
    fl: u32,
    vc: u16,
    ord: u16,
) -> Result<T::Ref<'a>> {
    let var = b.get(fl as usize..).ok_or_else(|| {
        err_at(
            K::Truncated,
            base.saturating_add(checked_u32(b.len()).unwrap_or(u32::MAX)),
        )
    })?;
    let (sl, off) = read_var_span_in(var, check_add_u32(base, fl)?, ord, vc)?;
    T::open_ref(sl, off)
}
/// Reads a struct/enum record field from a validated struct payload (fixed or variable).
pub fn read_record_field<'a, T: Schema>(
    b: &'a [u8],
    base: u32,
    fl: u32,
    vc: u16,
    slot: u32,
) -> Result<T::Ref<'a>> {
    match T::FIXED_SIZE {
        Some(w) => T::open_ref(
            &b[slot as usize..(slot + w) as usize],
            check_add_u32(base, slot)?,
        ),
        None => read_struct_var_field::<T>(b, base, fl, vc, slot as u16),
    }
}
/// Reads a struct/enum record field immutably from a root [`VarEditBuf`].
pub fn read_root_record_field<'a, T: Schema>(
    buf: &'a VarEditBuf<'_>,
    vc: u16,
    slot: u32,
) -> Result<T::Ref<'a>> {
    match T::FIXED_SIZE {
        Some(w) => T::open_ref(
            &buf.fixed_slice()[slot as usize..(slot + w) as usize],
            16 + slot,
        ),
        None => buf.read_var_field::<T>(slot as u16, vc),
    }
}
/// Opens a mutable handle for a variable record field from a root [`VarEditBuf`].
pub fn root_record_mut<'a, T: MutFromRegion>(
    buf: &'a mut VarEditBuf<'_>,
    vc: u16,
    slot: u32,
) -> Result<T::Mut<'a>> {
    if T::FIXED_SIZE.is_some() {
        return Err(err(K::InvalidSchema));
    }
    T::from_var_region(buf.var_region(slot as u16, vc))
}
/// Overwrites a struct/enum record field on a root [`VarEditBuf`].
pub fn set_root_record_field<T: Schema>(
    buf: &mut VarEditBuf<'_>,
    vc: u16,
    slot: u32,
    val: T::Init<'_>,
) -> Result<()> {
    match T::FIXED_SIZE {
        Some(w) => T::encode(
            &val,
            &mut buf.fixed_slice_mut()[slot as usize..(slot + w) as usize],
        ),
        None => buf.var_region(slot as u16, vc).splice_encode::<T>(&val),
    }
}
/// Descends into a variable record field from a nested [`RecordRegion<'a>`].
pub fn nested_record_mut<'a, T: MutFromRegion>(
    rec: RecordRegion<'a>,
    slot: u32,
) -> Result<T::Mut<'a>> {
    if T::FIXED_SIZE.is_some() {
        return Err(err(K::InvalidSchema));
    }
    T::from_var_region(rec.var_field(slot as u16)?)
}
/// Overwrites a struct/enum record field on a nested [`RecordRegion`].
pub fn set_nested_record_field<T: Schema>(
    rec: &mut RecordRegion<'_>,
    slot: u32,
    val: T::Init<'_>,
) -> Result<()> {
    match T::FIXED_SIZE {
        Some(w) => T::encode(
            &val,
            &mut rec.fixed_slice_mut()[slot as usize..(slot + w) as usize],
        ),
        None => rec.rb().var_field(slot as u16)?.splice_encode::<T>(&val),
    }
}

/// Type-alias-safe field dispatch for `#[blubber::account]` and `#[blubber::record]` generated accessors.
pub trait FieldAccess: Schema {
    /// Return type of immutable field getters.
    type ReadOut<'a>;
    /// Return type of root `AccountMut` field accessors.
    type RootMutOut<'a>;
    /// Return type of nested `RecordMut` field descent.
    type NestedMutOut<'a>;
    /// Input value accepted by `set_<field>`.
    type SetVal<'v>;
    /// Return type of `set_<field>`.
    type SetOut;
    /// Reads this field from a validated struct payload slice.
    fn read_struct_field<'a>(
        b: &'a [u8],
        base: u32,
        fl: u32,
        vc: u16,
        slot: u32,
    ) -> Self::ReadOut<'a>;
    /// Reads this field immutably from a root [`VarEditBuf`].
    fn read_root_field<'a>(buf: &'a VarEditBuf<'_>, vc: u16, slot: u32) -> Self::ReadOut<'a>;
    /// Accesses this field on a root [`VarEditBuf`].
    fn root_field_mut<'a>(buf: &'a mut VarEditBuf<'_>, vc: u16, slot: u32) -> Self::RootMutOut<'a>;
    /// Overwrites this field on a root [`VarEditBuf`].
    fn set_root_field(
        buf: &mut VarEditBuf<'_>,
        vc: u16,
        slot: u32,
        val: Self::SetVal<'_>,
    ) -> Self::SetOut;
    /// Descends into (or reads, for `Fixed`) this field from a nested [`RecordRegion<'a>`].
    fn nested_field_mut<'a>(rec: RecordRegion<'a>, slot: u32) -> Self::NestedMutOut<'a>;
    /// Overwrites this field on a nested [`RecordRegion`].
    fn set_record_field(
        rec: &mut RecordRegion<'_>,
        slot: u32,
        val: Self::SetVal<'_>,
    ) -> Self::SetOut;
}

#[allow(clippy::needless_lifetimes)]
impl<T: Fixed> FieldAccess for T {
    type ReadOut<'a> = FixedOut<T>;
    type RootMutOut<'a> = FixedOut<T>;
    type NestedMutOut<'a> = FixedOut<T>;
    type SetVal<'v> = T;
    type SetOut = ();
    #[inline(always)]
    fn read_struct_field<'a>(b: &'a [u8], base: u32, _: u32, _: u16, off: u32) -> FixedOut<T> {
        read_fixed_in::<T>(b, base, off)
    }
    #[inline(always)]
    fn read_root_field<'a>(buf: &'a VarEditBuf<'_>, _: u16, off: u32) -> FixedOut<T> {
        buf.read_fixed::<T>(off)
    }
    #[inline(always)]
    fn root_field_mut<'a>(buf: &'a mut VarEditBuf<'_>, _: u16, off: u32) -> FixedOut<T> {
        buf.read_fixed::<T>(off)
    }
    #[inline(always)]
    fn set_root_field(buf: &mut VarEditBuf<'_>, _: u16, off: u32, v: T) {
        buf.write_fixed::<T>(off, v);
    }
    #[inline(always)]
    fn nested_field_mut<'a>(rec: RecordRegion<'a>, off: u32) -> FixedOut<T> {
        rec.read_fixed::<T>(off)
    }
    #[inline(always)]
    fn set_record_field(rec: &mut RecordRegion<'_>, off: u32, v: T) {
        rec.write_fixed::<T>(off, v);
    }
}

macro_rules! impl_var_field_access {
    ([$($gen:tt)*] $ty:ty $(where [$($wc:tt)*])? => $ctor:expr) => {
        impl<$($gen)*> FieldAccess for $ty $(where $($wc)*)? {
            type ReadOut<'a> = Result<Self::Ref<'a>>;
            type RootMutOut<'a> = Self::Mut<'a>;
            type NestedMutOut<'a> = Result<Self::Mut<'a>>;
            type SetVal<'v> = Self::Init<'v>;
            type SetOut = Result<()>;
            #[inline(always)] fn read_struct_field<'a>(b: &'a [u8], base: u32, fl: u32, vc: u16, ord: u32) -> Result<Self::Ref<'a>> { read_struct_var_field::<Self>(b, base, fl, vc, ord as u16) }
            #[inline(always)] fn read_root_field<'a>(buf: &'a VarEditBuf<'_>, vc: u16, ord: u32) -> Result<Self::Ref<'a>> { buf.read_var_field::<Self>(ord as u16, vc) }
            #[inline(always)] fn root_field_mut<'a>(buf: &'a mut VarEditBuf<'_>, vc: u16, ord: u32) -> Self::Mut<'a> { $ctor(buf.var_region(ord as u16, vc)) }
            #[inline(always)] fn set_root_field(buf: &mut VarEditBuf<'_>, vc: u16, ord: u32, val: Self::Init<'_>) -> Result<()> { buf.var_region(ord as u16, vc).splice_encode::<Self>(&val) }
            #[inline(always)] fn nested_field_mut<'a>(rec: RecordRegion<'a>, ord: u32) -> Result<Self::Mut<'a>> { Ok($ctor(rec.var_field(ord as u16)?)) }
            #[inline(always)] fn set_record_field(rec: &mut RecordRegion<'_>, ord: u32, val: Self::Init<'_>) -> Result<()> { rec.rb().var_field(ord as u16)?.splice_encode::<Self>(&val) }
        }
    };
}
impl_var_field_access!([] Str => StrMut::from_region);
impl_var_field_access!([T: Schema] Option<T> => OptionMut::from_region);
impl_var_field_access!([T: Schema] FlatList<T> => FlatListMut::from_region);
impl_var_field_access!([T: Schema, const B: usize] ChunkedList<T, B> => ChunkedListMut::from_region);
impl_var_field_access!([K: FixedKey, V: Schema] FlatMap<K, V> => FlatMapMut::from_region);
impl_var_field_access!([K: Key, V: Schema, const P: usize] PagedMap<K, V, P> where [for<'k> K::KeyRef<'k>: Copy] => PagedMapMut::from_region);
impl_var_field_access!([K: FixedKey] FlatSet<K> => FlatSetMut::from_region);
impl_var_field_access!([K: Key, const P: usize] PagedSet<K, P> where [for<'k> K::KeyRef<'k>: Copy] => PagedSetMut::from_region);
