//! Split-borrow account/record handles and in-place mutation buffers.
//!
//! `#![no_std]`, `#![forbid(unsafe_code)]`, zero `.expect()` / `.unwrap()` / `panic!()`.
//! All byte shifts route through Verus-verified `blubber_core::splice`, `chunked_list`, or `move_bytes`.

use blubber_core::{Error, ErrorKind as K, Result, Span, MAX_DEPTH};

use crate::codecs::{__private, Fixed, FixedOut, ReadMode};
use crate::schema::{Account, Schema};

mod fields;
mod record;
mod region;

pub use crate::schema::FixedMut;
pub use blubber_core::{check_zero_padding, checked_u32, read_u32};
#[doc(hidden)]
pub use fields::assert_schema_const;
pub use fields::{
    check_add_u32, check_exact_len, check_struct_open_len, check_trailing_zero_padding,
    compute_fixed_enum_size, compute_struct_layout, min_u32, nested_record_mut,
    next_struct_var_slice, read_record_field, read_root_record_field, read_struct_var_field,
    root_record_mut, set_nested_record_field, set_root_record_field, sum_fixed_widths, FieldAccess,
};
pub use record::{EnumMut, MutFromRegion, OptionMut, RecordHandle, RecordRegion, StrMut};
pub(crate) use region::AncestorRun;
pub use region::{AncestorScratch, VarRegion};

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
fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i.wrapping_add(1)]])
}
#[inline(always)]
fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([
        b[i],
        b[i.wrapping_add(1)],
        b[i.wrapping_add(2)],
        b[i.wrapping_add(3)],
    ])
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
fn rebase_var_err(error: Error, fb: u32) -> Error {
    match error {
        Error::Fault {
            kind: K::Capacity, ..
        } => error,
        other => other.rebase(fb),
    }
}

/// Resolves variable field `ord` out of `vc >= 2` in a struct prefix-offset directory.
#[inline]
fn struct_var_span_slow(var: &[u8], ord: u16, vc: u16) -> Result<Span> {
    let len = checked_u32(var.len())?;
    let ps = ((vc - 1) as u32) * 4;
    if len < ps {
        return Err(err_at(K::Truncated, len));
    }
    let plen = len - ps;
    let idx = ord as u32;
    let po = if idx == 0 { 0 } else { (idx - 1) * 4 };
    let rs = if idx == 0 { 0 } else { read_u32(var, po)? };
    let imp = ord + 1 == vc;
    let co = if imp { ps } else { idx * 4 };
    let re = if imp { plen } else { read_u32(var, co)? };
    if rs > plen {
        return Err(err_at(K::InvalidBoundary, po));
    }
    if re < rs || re > plen {
        return Err(err_at(K::InvalidBoundary, co));
    }
    Ok(sp(ps + rs, ps + re))
}

#[inline(always)]
fn struct_var_span(var: &[u8], ord: u16, vc: u16) -> Result<Span> {
    if vc == 1 && ord == 0 {
        return Ok(sp(0, checked_u32(var.len())?));
    }
    if vc == 0 || ord >= vc {
        return Err(err(K::InvalidSchema));
    }
    struct_var_span_slow(var, ord, vc)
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
// 1. AccountEdit<'a> (no Drop, no Owned UsedLen, crate-sealed constructor)
// ============================================================================

/// Split-borrow mutable account buffer backed by a 16-byte account header slice.
///
/// Constructed exclusively by [`Account::edit`] (via sealed [`__private::Seal`]),
/// ensuring `used_len` persistence and `edit_gen++` commit through Verus-verified
/// [`blubber_core::envelope::commit_edit_header`].
pub struct AccountEdit<'a> {
    envelope: &'a mut [u8; 16],
    fixed: &'a mut [u8],
    var: &'a mut [u8],
    used_len: &'a mut u32,
    fixed_base: u32,
    ancestors: Option<[AncestorRun; MAX_DEPTH]>,
}

impl<'a> AccountEdit<'a> {
    /// Constructs a split-borrow root edit buffer from [`Account::open_mut`] arguments (sealed).
    #[doc(hidden)]
    #[inline(always)]
    pub fn open_mut<A: Account>(
        b: &'a mut [u8],
        used_len: &'a mut u32,
        _seal: __private::Seal,
    ) -> Result<Self> {
        let tot = b.len();
        let (env, rest) = b
            .split_first_chunk_mut::<16>()
            .ok_or_else(|| err_at(K::Truncated, 0))?;
        let fb = check_acct_bounds::<A>(tot, rest.len(), *used_len, true)?;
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
            used_len: &mut *self.used_len,
            fixed_base: self.fixed_base,
            ancestors: None,
        }
    }
    /// Returns active account byte length (including the 16-byte envelope).
    #[inline(always)]
    pub fn used_len(&self) -> u32 {
        *self.used_len
    }
    /// Returns active variable-region byte length (`used_len - fixed_base`).
    #[inline(always)]
    pub fn var_used(&self) -> u32 {
        (*self.used_len).wrapping_sub(self.fixed_base)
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
        VarRegion::from_root(
            &mut *self.var,
            &mut *self.used_len,
            self.fixed_base,
            &mut self.ancestors,
            ord,
            vc,
        )
    }
    /// Borrows the packed fixed-prefix slice immutably.
    pub fn fixed_slice(&self) -> &[u8] {
        self.fixed
    }
    /// Borrows the packed fixed-prefix slice mutably (crate-internal).
    pub(crate) fn fixed_slice_mut(&mut self) -> &mut [u8] {
        self.fixed
    }
}
