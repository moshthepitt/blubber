//! Type-alias-safe field dispatch helpers and [`FieldAccess`] trait for `blubber-derive`.

use blubber_core::{check_zero_padding, checked_u32, read_u32, ErrorKind as K, Result, MAX_DEPTH};

use crate::codecs::{exact_len_error, Fixed, FixedOut, Key};
use crate::collections::{ListMut, MapMut, SetMut};
use crate::schema::{List, Map, Schema, Set, Str};

use super::record::{MutFromRegion, OptionMut, RecordRegion, StrMut};
use super::{add_c, err, err_at, read_fixed_in, read_var_span_in, AccountEdit};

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
/// Reads a struct/enum record field immutably from a root [`AccountEdit`].
pub fn read_root_record_field<'a, T: Schema>(
    buf: &'a AccountEdit<'_>,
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
/// Opens a mutable handle for a variable record field from a root [`AccountEdit`].
pub fn root_record_mut<'a, T: MutFromRegion>(
    buf: &'a mut AccountEdit<'_>,
    vc: u16,
    slot: u32,
) -> Result<T::Mut<'a>> {
    if T::FIXED_SIZE.is_some() {
        return Err(err(K::InvalidSchema));
    }
    T::from_var_region(buf.var_region(slot as u16, vc))
}
/// Overwrites a struct/enum record field on a root [`AccountEdit`].
pub fn set_root_record_field<T: Schema>(
    buf: &mut AccountEdit<'_>,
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
    /// Field representation inside an account's `Prefix` struct (`Self` for `Fixed`, [`crate::Var`] for variable fields).
    type PrefixField: Copy + 'static;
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
    /// Decodes this field's prefix value from the account's fixed prefix slice (no-op returning `Var` for variable fields).
    fn read_prefix_field(fixed_bytes: &[u8], slot: u32) -> Result<Self::PrefixField>;
    /// Encodes this field's prefix value into the account's fixed prefix slice (no-op for variable fields).
    fn write_prefix_field(val: &Self::PrefixField, fixed_dst: &mut [u8], slot: u32) -> Result<()>;
    /// Reads this field from a validated struct payload slice.
    fn read_struct_field<'a>(
        b: &'a [u8],
        base: u32,
        fl: u32,
        vc: u16,
        slot: u32,
    ) -> Self::ReadOut<'a>;
    /// Reads this field immutably from a root [`AccountEdit`].
    fn read_root_field<'a>(buf: &'a AccountEdit<'_>, vc: u16, slot: u32) -> Self::ReadOut<'a>;
    /// Accesses this field on a root [`AccountEdit`].
    fn root_field_mut<'a>(buf: &'a mut AccountEdit<'_>, vc: u16, slot: u32)
        -> Self::RootMutOut<'a>;
    /// Overwrites this field on a root [`AccountEdit`].
    fn set_root_field(
        buf: &mut AccountEdit<'_>,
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
    type PrefixField = T;
    type ReadOut<'a> = FixedOut<T>;
    type RootMutOut<'a> = FixedOut<T>;
    type NestedMutOut<'a> = FixedOut<T>;
    type SetVal<'v> = T;
    type SetOut = ();
    #[inline(always)]
    fn read_prefix_field(fixed_bytes: &[u8], off: u32) -> Result<T> {
        let s = off as usize;
        let e = check_add_u32(off, T::SIZE)? as usize;
        let sl = fixed_bytes.get(s..e).ok_or_else(|| {
            err_at(
                K::Truncated,
                checked_u32(fixed_bytes.len()).unwrap_or(u32::MAX),
            )
        })?;
        T::decode(sl).map_err(|err| err.rebase(16 + off))
    }
    #[inline(always)]
    fn write_prefix_field(val: &T, fixed_dst: &mut [u8], off: u32) -> Result<()> {
        let s = off as usize;
        let e = check_add_u32(off, T::SIZE)? as usize;
        let sl = fixed_dst
            .get_mut(s..e)
            .ok_or_else(|| err_at(K::Truncated, off))?;
        val.encode_into(sl);
        Ok(())
    }
    #[inline(always)]
    fn read_struct_field<'a>(b: &'a [u8], base: u32, _: u32, _: u16, off: u32) -> FixedOut<T> {
        read_fixed_in::<T>(b, base, off)
    }
    #[inline(always)]
    fn read_root_field<'a>(buf: &'a AccountEdit<'_>, _: u16, off: u32) -> FixedOut<T> {
        buf.read_fixed::<T>(off)
    }
    #[inline(always)]
    fn root_field_mut<'a>(buf: &'a mut AccountEdit<'_>, _: u16, off: u32) -> FixedOut<T> {
        buf.read_fixed::<T>(off)
    }
    #[inline(always)]
    fn set_root_field(buf: &mut AccountEdit<'_>, _: u16, off: u32, v: T) {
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
    ([$($gen:tt)*] $ty:ty => $ctor:expr) => {
        impl<$($gen)*> FieldAccess for $ty {
            type PrefixField = crate::schema::Var;
            type ReadOut<'a> = Result<Self::Ref<'a>>;
            type RootMutOut<'a> = Self::Mut<'a>;
            type NestedMutOut<'a> = Result<Self::Mut<'a>>;
            type SetVal<'v> = Self::Init<'v>;
            type SetOut = Result<()>;
            #[inline(always)] fn read_prefix_field(_: &[u8], _: u32) -> Result<crate::schema::Var> { Ok(crate::schema::Var) }
            #[inline(always)] fn write_prefix_field(_: &crate::schema::Var, _: &mut [u8], _: u32) -> Result<()> { Ok(()) }
            #[inline(always)] fn read_struct_field<'a>(b: &'a [u8], base: u32, fl: u32, vc: u16, ord: u32) -> Result<Self::Ref<'a>> { read_struct_var_field::<Self>(b, base, fl, vc, ord as u16) }
            #[inline(always)] fn read_root_field<'a>(buf: &'a AccountEdit<'_>, vc: u16, ord: u32) -> Result<Self::Ref<'a>> { buf.read_var_field::<Self>(ord as u16, vc) }
            #[inline(always)] fn root_field_mut<'a>(buf: &'a mut AccountEdit<'_>, vc: u16, ord: u32) -> Self::Mut<'a> { $ctor(buf.var_region(ord as u16, vc)) }
            #[inline(always)] fn set_root_field(buf: &mut AccountEdit<'_>, vc: u16, ord: u32, val: Self::Init<'_>) -> Result<()> { buf.var_region(ord as u16, vc).splice_encode::<Self>(&val) }
            #[inline(always)] fn nested_field_mut<'a>(rec: RecordRegion<'a>, ord: u32) -> Result<Self::Mut<'a>> { Ok($ctor(rec.var_field(ord as u16)?)) }
            #[inline(always)] fn set_record_field(rec: &mut RecordRegion<'_>, ord: u32, val: Self::Init<'_>) -> Result<()> { rec.rb().var_field(ord as u16)?.splice_encode::<Self>(&val) }
        }
    };
}
impl_var_field_access!([] Str => StrMut::from_region);
impl_var_field_access!([T: Schema] Option<T> => OptionMut::from_region);
impl_var_field_access!([T: Schema] List<T> => ListMut::from_region);
impl_var_field_access!([K: Key, V: Schema] Map<K, V> => MapMut::from_region);
impl_var_field_access!([K: Key] Set<K> => SetMut::from_region);
