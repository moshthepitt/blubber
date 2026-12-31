//! Mutable handles for nested records, enums, strings, and variable options.

use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use blubber_core::{ErrorKind as K, Result};

use crate::codecs::{Fixed, FixedOut};
use crate::schema::{FixedMut, Schema, Str};

use super::fields::check_add_u32;
use super::region::VarRegion;
use super::{err_at, read_fixed_in, sp};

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
    shift_base: i16,
}

impl<'a> RecordRegion<'a> {
    /// Validates minimum fixed + variable directory length (and exact length when `vc == 0`)
    /// and constructs [`RecordRegion<'a>`].
    pub fn new(region: VarRegion<'a>, fl: u32, vc: u16) -> Result<Self> {
        let s = region.span()?;
        let len = s.end - s.start;
        let min_len = check_add_u32(fl, if vc >= 2 { ((vc - 1) as u32) * 4 } else { 0 })?;
        if len < min_len {
            return Err(err_at(K::Truncated, region.fixed_base + s.end));
        }
        if vc == 0 && len > fl {
            return Err(err_at(K::InvalidBoundary, region.fixed_base + s.start + fl));
        }
        let shift_base = region.live_shift();
        Ok(Self {
            region,
            start: s.start,
            fixed_len: fl,
            var_count: vc,
            shift_base,
        })
    }
    #[inline(always)]
    fn live_start(&self) -> u32 {
        let d = (self.region.live_shift() - self.shift_base) as i64;
        (self.start as i64 + d) as u32
    }
    /// Reborrows this record cursor for a shorter lifetime.
    #[inline(always)]
    pub fn rb(&mut self) -> RecordRegion<'_> {
        let cur_start = self.live_start();
        let cur_shift = self.region.live_shift();
        RecordRegion {
            region: self.region.rb(),
            start: cur_start,
            fixed_len: self.fixed_len,
            var_count: self.var_count,
            shift_base: cur_shift,
        }
    }
    /// Reads a [`Fixed`] field at relative byte `offset` inside this record's fixed prefix.
    #[inline(always)]
    pub fn read_fixed<T: Fixed>(&self, off: u32) -> FixedOut<T> {
        let st = self.live_start();
        read_fixed_in::<T>(
            &self.region.var[st as usize..],
            self.region.fixed_base + st,
            off,
        )
    }
    /// Overwrites a [`Fixed`] field directly in place with zero splicer calls.
    #[inline(always)]
    pub fn write_fixed<T: Fixed>(&mut self, off: u32, v: T) {
        let s = (self.live_start() + off) as usize;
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
        let st = self.live_start();
        &mut self.region.var[st as usize..(st + self.fixed_len) as usize]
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
    pub fn set(&mut self, value: Option<T::Init<'_>>) -> Result<()> { self.region.splice_encode::<Option<T>>(&value) }
    /// Sets the option to `None` (`[0u8]`).
    pub fn set_none(&mut self) -> Result<()> { self.region.splice_replace(&[0u8]) }
    /// Sets the option to `Some(value)`.
    pub fn set_some(&mut self, value: T::Init<'_>) -> Result<()> {
        let tot = check_add_u32(1, T::measure(&value)?)?;
        self.region.splice_reserve_and_write(tot, |dst| {
            let (tag, rest) = dst.split_first_mut().ok_or_else(|| err_at(K::Truncated, 0))?;
            *tag = 1;
            T::encode(&value, rest)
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
