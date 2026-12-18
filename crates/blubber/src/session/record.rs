//! Nested record mutable buffer (`RecordBuf`) and `VarMutSchema` trait mappings.

use core::marker::PhantomData;

use super::{
    dir_entry_span, rebase_var_err, AncestorRun, VarListMut, VarMapMut, VarOptionMut, VarPath,
    VarSlice, VarStrMut, VarValueMut,
};
use crate::{Error, ErrorKind, Fixed, MapKey, Result, Schema};
use blubber_core::Span;

/// Compile-time marker gating `<field>_mut()` / `into_<field>_mut()` to variable fields only.
#[doc(hidden)]
pub trait IsVariableField<'a> {}

/// Compile-time field-kind guard (`FieldKindCheck<'a, false>: IsVariableField<'a>`).
#[doc(hidden)]
pub struct FieldKindCheck<'a, const FIXED: bool>(core::marker::PhantomData<&'a ()>);

impl<'a> IsVariableField<'a> for FieldKindCheck<'a, false> {}

/// Maps any variable schema type `T` to its `v0.5` mutable handle over a [`VarPath`].
pub trait VarMutSchema: Schema {
    /// Mutable editor handle for values of type `Self`.
    type VarMut<'a>;

    /// Constructs the mutable editor from a borrowed variable region and path.
    #[doc(hidden)]
    fn from_var_path<'a>(var: VarSlice<'a>, path: VarPath) -> Self::VarMut<'a>;
}

impl VarMutSchema for crate::Str {
    type VarMut<'a> = VarStrMut<'a>;

    #[inline(always)]
    fn from_var_path<'a>(var: VarSlice<'a>, path: VarPath) -> Self::VarMut<'a> {
        VarStrMut { var, path }
    }
}

impl<T: Schema> VarMutSchema for crate::List<T> {
    type VarMut<'a> = VarListMut<'a, T>;

    #[inline(always)]
    fn from_var_path<'a>(var: VarSlice<'a>, path: VarPath) -> Self::VarMut<'a> {
        VarListMut {
            var,
            path,
            _marker: PhantomData,
        }
    }
}

impl<K: MapKey, V: Schema> VarMutSchema for crate::Map<K, V> {
    type VarMut<'a> = VarMapMut<'a, K, V>;

    #[inline(always)]
    fn from_var_path<'a>(var: VarSlice<'a>, path: VarPath) -> Self::VarMut<'a> {
        VarMapMut {
            var,
            path,
            _marker: PhantomData,
        }
    }
}

impl<T: Schema> VarMutSchema for Option<T> {
    type VarMut<'a> = VarOptionMut<'a, T>;

    #[inline(always)]
    fn from_var_path<'a>(var: VarSlice<'a>, path: VarPath) -> Self::VarMut<'a> {
        VarOptionMut {
            var,
            path,
            _marker: PhantomData,
        }
    }
}

macro_rules! impl_scalar_var_mut {
    ($($ty:ty),* $(,)?) => {
        $(
            impl VarMutSchema for $ty {
                type VarMut<'a> = VarValueMut<'a, Self>;

                #[inline(always)]
                fn from_var_path<'a>(var: VarSlice<'a>, path: VarPath) -> Self::VarMut<'a> {
                    VarValueMut::from_parts(var, path)
                }
            }
        )*
    };
}

impl_scalar_var_mut!(
    u8,
    u16,
    u32,
    u64,
    u128,
    i8,
    i16,
    i32,
    i64,
    i128,
    bool,
    f32,
    f64,
    crate::Address,
);

impl<T: Fixed + Schema, const N: usize> VarMutSchema for [T; N] {
    type VarMut<'a> = VarValueMut<'a, Self>;

    #[inline(always)]
    fn from_var_path<'a>(var: VarSlice<'a>, path: VarPath) -> Self::VarMut<'a> {
        VarValueMut::from_parts(var, path)
    }
}

impl<T: Fixed + Schema> VarMutSchema for crate::FixedOption<T> {
    type VarMut<'a> = VarValueMut<'a, Self>;

    #[inline(always)]
    fn from_var_path<'a>(var: VarSlice<'a>, path: VarPath) -> Self::VarMut<'a> {
        VarValueMut::from_parts(var, path)
    }
}

/// Mutable buffer backing a nested `#[blubber::record]` struct inside `var`.
pub struct RecordBuf<'a> {
    var: VarSlice<'a>,
    path: VarPath,
    fixed_len: u32,
    var_count: u16,
}

impl<'a> RecordBuf<'a> {
    /// Creates a nested record buffer from a `VarSlice` and `VarPath`.
    #[doc(hidden)]
    #[inline(always)]
    pub fn new(var: VarSlice<'a>, path: VarPath, fixed_len: u32, var_count: u16) -> Self {
        Self {
            var,
            path,
            fixed_len,
            var_count,
        }
    }

    #[inline]
    fn record_span(&self) -> Result<Span> {
        let span = self.var.resolve_span(&self.path)?;
        let len = span.end - span.start;
        if len < self.fixed_len {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        if self.var_count == 0 && len != self.fixed_len {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + span.start,
            ));
        }
        Ok(span)
    }

    #[inline(always)]
    fn fixed_slot(&self, offset: usize, width: u32) -> Result<(u32, u32)> {
        let span = self.record_span()?;
        let off = u32::try_from(offset).map_err(|_| ErrorKind::ArithmeticOverflow)?;
        let at = span
            .start
            .checked_add(off)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        let end = at.checked_add(width).ok_or(ErrorKind::ArithmeticOverflow)?;
        let limit = span
            .start
            .checked_add(self.fixed_len)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        if end > limit {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        Ok((at, end))
    }

    /// Borrows this nested record's contiguous fixed-prefix bytes and its account-relative base.
    #[inline]
    pub fn fixed_prefix_mut(&mut self) -> Result<(&mut [u8], u32)> {
        let span = self.record_span()?;
        let start = span.start as usize;
        let end = start
            .checked_add(self.fixed_len as usize)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        if end > self.var.var.len() {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        Ok((
            &mut self.var.var[start..end],
            self.var.fixed_base + span.start,
        ))
    }

    /// Reads a fixed field of this nested record.
    #[inline]
    pub fn read_fixed<T: Fixed>(&self, offset: usize) -> Result<T> {
        let (at, end) = self.fixed_slot(offset, T::SIZE)?;
        T::decode(&self.var.active_var()[at as usize..end as usize])
            .map_err(|e| e.rebase(self.var.fixed_base + at))
    }

    /// Writes a fixed field of this nested record directly in place.
    #[inline]
    pub fn write_fixed<T: Fixed>(&mut self, offset: usize, value: T) -> Result<()> {
        let (at, end) = self.fixed_slot(offset, T::SIZE)?;
        value.encode_into(&mut self.var.var[at as usize..end as usize]);
        Ok(())
    }

    /// Reads any fixed-kind `Schema` field inside this nested record's fixed prefix.
    #[inline]
    pub fn read_fixed_schema<S: Schema>(&self, offset: usize) -> Result<S::Read<'_>> {
        let width = S::FIXED_SIZE.ok_or(ErrorKind::InvalidSchema)?;
        let (at, end) = self.fixed_slot(offset, width)?;
        S::read_region(
            &self.var.active_var()[at as usize..end as usize],
            *S::LAYOUT,
            self.var.fixed_base + at,
        )
    }

    /// Overwrites any fixed-kind `Schema` field inside this nested record's fixed prefix.
    #[inline]
    pub fn write_fixed_schema<S: Schema>(
        &mut self,
        offset: usize,
        value: S::Init<'_>,
    ) -> Result<()> {
        let width = S::FIXED_SIZE.ok_or(ErrorKind::InvalidSchema)?;
        let (at, end) = self.fixed_slot(offset, width)?;
        let measured = S::measure(&value)?;
        if measured != width {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                self.var.fixed_base + at,
            ));
        }
        S::encode(&value, &mut self.var.var[at as usize..end as usize]);
        Ok(())
    }

    #[inline]
    fn var_field_span(&self, ord: u16) -> Result<(Span, Option<AncestorRun>)> {
        let var_used = self.var.var_used();
        let span = self.record_span()?;
        if self.var_count == 0 || ord >= self.var_count {
            return Err(ErrorKind::InvalidSchema.into());
        }
        let dir_base = span.start + self.fixed_len;
        if self.var_count == 1 {
            return Ok((
                Span {
                    start: dir_base,
                    end: span.end,
                },
                None,
            ));
        }
        let payload_start = dir_base
            .checked_add(((self.var_count - 1) as u32) * 4)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        if payload_start > span.end {
            return Err(Error::new(
                ErrorKind::Truncated,
                self.var.fixed_base + span.start,
            ));
        }
        let payload_len = span.end - payload_start;
        let (start, end) = dir_entry_span(
            self.var.active_var(),
            dir_base,
            payload_start,
            payload_len,
            ord as u32,
            self.var_count as u32,
            4,
            0,
            true,
        )
        .map_err(|e| rebase_var_err(e, self.var.fixed_base))?;
        let extra = if ord + 1 < self.var_count {
            Some(AncestorRun::new(
                dir_base + (ord as u32) * 4,
                (self.var_count - 1 - ord) as u32,
                4,
                var_used - payload_len,
                true,
            )?)
        } else {
            None
        };
        Ok((Span { start, end }, extra))
    }

    #[inline]
    fn var_field_path(&mut self, ord: u16) -> Result<VarPath> {
        let (child_span, extra) = self.var_field_span(ord)?;
        self.var.descend(&self.path, child_span, extra)
    }

    /// Reads a variable field of this nested record.
    #[inline]
    pub fn read_var_field<T: Schema>(&self, ord: u16) -> Result<T::Read<'_>> {
        let (span, _) = self.var_field_span(ord)?;
        let active = self.var.active_var();
        T::read_region(
            &active[span.start as usize..span.end as usize],
            *T::LAYOUT,
            self.var.fixed_base + span.start,
        )
    }

    /// Borrows a variable `Str` field of this nested record.
    #[inline]
    pub fn var_str(&mut self, ord: u16) -> Result<VarStrMut<'_>> {
        self.var_mut::<crate::Str>(ord)
    }

    /// Borrows a variable `List<T>` field of this nested record.
    #[inline]
    pub fn var_list<T: Schema>(&mut self, ord: u16) -> Result<VarListMut<'_, T>> {
        self.var_mut::<crate::List<T>>(ord)
    }

    /// Borrows a variable `Map<K, V>` field of this nested record.
    #[inline]
    pub fn var_map<K: MapKey, V: Schema>(&mut self, ord: u16) -> Result<VarMapMut<'_, K, V>> {
        self.var_mut::<crate::Map<K, V>>(ord)
    }

    /// Borrows a variable `Option<T>` field of this nested record.
    #[inline]
    pub fn var_option<T: Schema>(&mut self, ord: u16) -> Result<VarOptionMut<'_, T>> {
        self.var_mut::<Option<T>>(ord)
    }

    /// Borrows a generic variable field of this nested record.
    #[inline]
    pub fn var_value<T: Schema>(&mut self, ord: u16) -> Result<VarValueMut<'_, T>> {
        let path = self.var_field_path(ord)?;
        Ok(VarValueMut::from_parts(self.var.reborrow(), path))
    }

    /// Consumes this record handle by value and descends into a nested variable field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
    #[inline]
    pub fn into_var_mut<T: VarMutSchema>(mut self, ord: u16) -> Result<T::VarMut<'a>> {
        let path = self.var_field_path(ord)?;
        Ok(T::from_var_path(self.var, path))
    }

    /// Borrows a nested variable field via [`VarMutSchema`].
    #[inline]
    pub fn var_mut<T: VarMutSchema>(&mut self, ord: u16) -> Result<T::VarMut<'_>> {
        let path = self.var_field_path(ord)?;
        Ok(T::from_var_path(self.var.reborrow(), path))
    }

    /// Replaces this entire nested record atomically.
    #[inline]
    pub fn replace<T: Schema>(&mut self, value: T::Init<'_>) -> Result<()> {
        let repl_len = T::measure(&value)?;
        let span = self.record_span()?;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::var_slice::VarRegion;
    use blubber_core::{Layout, Leaf};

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
            Ok(3) // intentionally disagrees with FIXED_SIZE = Some(4)
        }
        fn encode(_: &Self::Init<'_>, _: &mut [u8]) {}
        fn read_region(region: &[u8], layout: Layout, offset: u32) -> Result<Self::Read<'_>> {
            u32::read_region(region, layout, offset)
        }
    }

    fn make_record_region<'a>(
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
            ancestors: [AncestorRun::empty(); blubber_core::MAX_DEPTH],
        }
    }

    #[test]
    fn record_buf_fixed_only_boundaries_offsets_and_errors() {
        // Record placed inside var[4..10] (fixed_len = 6, var_count = 0), fixed_base = 20.
        let mut env_used = [0u8; 4];
        let mut raw = [0u8; 64];
        // var[4..8] = u32(42), var[8] = bool(true), var[9] = u8(7), var[10..12] = tail
        raw[4..8].copy_from_slice(&42u32.to_le_bytes());
        raw[8] = 1;
        raw[9] = 7;
        let mut reg = make_record_region(&mut env_used, &mut raw, 20, 12);
        let path = reg
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 10 }, None)
            .unwrap();
        let mut rec = RecordBuf::new(reg.reborrow(), path, 6, 0);

        // Exact reads & writes at non-zero offsets.
        assert_eq!(rec.read_fixed::<u32>(0).unwrap(), 42);
        assert!(rec.read_fixed::<bool>(4).unwrap());
        assert!(rec.read_fixed_schema::<bool>(4).unwrap());
        assert_eq!(rec.read_fixed::<u8>(5).unwrap(), 7);
        rec.write_fixed::<u32>(0, 99).unwrap();
        rec.write_fixed_schema::<u8>(5, 11).unwrap();
        assert_eq!(rec.read_fixed::<u32>(0).unwrap(), 99);
        assert_eq!(rec.read_fixed::<u8>(5).unwrap(), 11);

        // fixed_slot boundary & overflow checks.
        assert_eq!(
            rec.read_fixed::<u16>(5).err(),
            Some(Error::new(ErrorKind::Truncated, 24))
        );
        assert_eq!(
            rec.read_fixed::<u8>(usize::MAX).err(),
            Some(ErrorKind::ArithmeticOverflow.into())
        );
        assert_eq!(
            rec.read_fixed::<u8>(u32::MAX as usize).err(),
            Some(ErrorKind::ArithmeticOverflow.into())
        );
        assert_eq!(
            rec.read_fixed::<u32>((u32::MAX - 4) as usize).err(),
            Some(ErrorKind::ArithmeticOverflow.into())
        );

        // read_fixed_schema / write_fixed_schema reject variable schemas & bad measure width.
        assert_eq!(
            rec.read_fixed_schema::<crate::Str>(0).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            rec.write_fixed_schema::<crate::Str>(0, "hi").err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            rec.write_fixed_schema::<BadMeasureFixed>(0, 1).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 24))
        );

        // var_field_span rejects var_count == 0.
        assert_eq!(
            rec.read_var_field::<crate::Str>(0).err(),
            Some(ErrorKind::InvalidSchema.into())
        );

        // Corrupt bool at var[8] (account offset 20 + 4 + 4 = 28) rebases exact error offset.
        reg.var[8] = 2;
        let rec_bad_bool = RecordBuf::new(reg.reborrow(), path, 6, 0);
        assert_eq!(
            rec_bad_bool.read_fixed::<bool>(4).err(),
            Some(Error::new(ErrorKind::InvalidBool, 28))
        );
        assert_eq!(
            rec_bad_bool.read_fixed_schema::<bool>(4).err(),
            Some(Error::new(ErrorKind::InvalidBool, 28))
        );

        // Fixed-only record with trailing bytes (span 4..11, len 7 != fixed_len 6) -> InvalidBoundary @ 24.
        let path_trail = reg
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 11 }, None)
            .unwrap();
        let rec_trail = RecordBuf::new(reg.reborrow(), path_trail, 6, 0);
        assert_eq!(
            rec_trail.read_fixed::<u32>(0).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 24))
        );

        // Truncated record (span 4..9, len 5 < fixed_len 6) -> Truncated @ 24.
        let path_short = reg
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 9 }, None)
            .unwrap();
        let rec_short = RecordBuf::new(reg.reborrow(), path_short, 6, 0);
        assert_eq!(
            rec_short.read_fixed::<u32>(0).err(),
            Some(Error::new(ErrorKind::Truncated, 24))
        );
    }

    #[test]
    fn record_buf_variable_fields_single_multi_errors_and_replace() {
        // 1. Single variable field (var_count == 1, fixed_len == 4) inside var[2..10], fixed_base = 20.
        let mut env_used = [0u8; 4];
        let mut raw = [0u8; 128];
        raw[2..6].copy_from_slice(&5u32.to_le_bytes());
        raw[6..10].copy_from_slice(b"hola");
        let mut reg = make_record_region(&mut env_used, &mut raw, 20, 10);
        let p1 = reg
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 2, end: 10 }, None)
            .unwrap();
        {
            let mut rec = RecordBuf::new(reg.reborrow(), p1, 4, 1);
            assert_eq!(rec.read_var_field::<crate::Str>(0).unwrap(), "hola");
            assert_eq!(
                rec.read_var_field::<crate::Str>(1).err(),
                Some(ErrorKind::InvalidSchema.into())
            );
            rec.var_str(0).unwrap().set("world!").unwrap();
            assert_eq!(rec.read_var_field::<crate::Str>(0).unwrap(), "world!");
            // Corrupt UTF-8 at offset 20 + 6 + 1 = 27.
            reg.var[7] = 0xFF;
            let rec2 = RecordBuf::new(reg.reborrow(), p1, 4, 1);
            assert_eq!(
                rec2.read_var_field::<crate::Str>(0).err(),
                Some(Error::new(ErrorKind::InvalidUtf8, 27))
            );
            // Replace whole nested record with fresh bytes (fixed u32 + "ok").
            let mut rec3 = RecordBuf::new(reg.reborrow(), p1, 4, 1);
            rec3.replace::<crate::Str>("replaced").unwrap();
            assert_eq!(&reg.active_var()[2..], b"replaced");
        }

        // 2. Multi-variable record (fixed_len = 2, var_count = 3) at var[4..]:
        //    fixed(2B) + dir(8B: d0=2, d1=4) + payload("ab" + "cd" + [0,0,0,0] empty list + [0] None + [0,0,0,0] empty map)
        //    Actually let's do var_count = 5 so we exercise var_str, var_list, var_map, var_option, var_value, into_var_mut!
        //    fixed(2B) at 4..6; dir(4*4=16B) at 6..22; payload starts at 22:
        //      0: Str "hi" (2B, end=2)
        //      1: List<u32> [] (4B, end=6)
        //      2: Map<u32, u32> [] (4B, end=10)
        //      3: Option<u32> None (1B, end=11)
        //      4: Str "z" (1B, elided end=12)
        //    Total record span: 4..34 (len 30).
        let mut raw2 = [0u8; 128];
        raw2[4..6].copy_from_slice(&7u16.to_le_bytes());
        raw2[6..10].copy_from_slice(&2u32.to_le_bytes());
        raw2[10..14].copy_from_slice(&6u32.to_le_bytes());
        raw2[14..18].copy_from_slice(&10u32.to_le_bytes());
        raw2[18..22].copy_from_slice(&11u32.to_le_bytes());
        raw2[22..24].copy_from_slice(b"hi");
        // list count=0 at 24..28, map count=0 at 28..32, option=0 at 32, "z" at 33
        raw2[33] = b'z';
        let mut reg2 = make_record_region(&mut env_used, &mut raw2, 20, 34);
        let p5 = reg2
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 34 }, None)
            .unwrap();
        {
            let mut rec = RecordBuf::new(reg2.reborrow(), p5, 2, 5);
            assert!(rec.var_field_span(0).unwrap().1.is_some());
            assert!(rec.var_field_span(4).unwrap().1.is_none());
            assert_eq!(rec.read_var_field::<crate::Str>(0).unwrap(), "hi");
            assert_eq!(rec.read_var_field::<crate::Str>(4).unwrap(), "z");
            rec.var_str(0).unwrap().set("hello").unwrap();
            rec.var_list::<u32>(1).unwrap().push(100).unwrap();
            rec.var_map::<u32, u32>(2).unwrap().insert(1, 2).unwrap();
            rec.var_option::<u32>(3).unwrap().set_some(55).unwrap();
            rec.var_value::<crate::Str>(4)
                .unwrap()
                .set("omega")
                .unwrap();
            assert_eq!(rec.read_var_field::<crate::Str>(0).unwrap(), "hello");
            assert_eq!(rec.var_list::<u32>(1).unwrap().len().unwrap(), 1);
            assert_eq!(
                rec.var_map::<u32, u32>(2).unwrap().get(&1).unwrap(),
                Some(2)
            );
            assert_eq!(rec.var_option::<u32>(3).unwrap().get().unwrap(), Some(55));
            assert_eq!(rec.read_var_field::<crate::Str>(4).unwrap(), "omega");
            // into_var_mut consumes RecordBuf and edits field 0.
            let mut s0 = rec.into_var_mut::<crate::Str>(0).unwrap();
            s0.append("!").unwrap();
            assert_eq!(s0.as_str().unwrap(), "hello!");
        }

        // Exact boundary: payload_start == span.end (zero-len payload) succeeds, payload_start > span.end -> Truncated @ 24.
        let mut raw3 = [0u8; 64];
        let mut reg3 = make_record_region(&mut env_used, &mut raw3, 20, 20);
        // fixed_len = 2, var_count = 3 => dir = 8B, payload_start = start + 10.
        let p_exact = reg3
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 14 }, None)
            .unwrap();
        let rec_exact = RecordBuf::new(reg3.reborrow(), p_exact, 2, 3);
        assert_eq!(rec_exact.read_var_field::<crate::Str>(0).unwrap(), "");
        let p_short = reg3
            .reborrow()
            .descend(&VarPath::root(0, 1), Span { start: 4, end: 13 }, None)
            .unwrap();
        let rec_short = RecordBuf::new(reg3.reborrow(), p_short, 2, 3);
        assert_eq!(
            rec_short.read_var_field::<crate::Str>(0).err(),
            Some(Error::new(ErrorKind::Truncated, 24))
        );

        // Corrupt dir[0] inside multi-var record rebases error by fixed_base (20 + 6 = 26).
        reg3.var[6..10].copy_from_slice(&999u32.to_le_bytes());
        let rec_corrupt = RecordBuf::new(reg3.reborrow(), p_exact, 2, 3);
        assert_eq!(
            rec_corrupt.read_var_field::<crate::Str>(0).err(),
            Some(Error::new(ErrorKind::InvalidBoundary, 26))
        );
    }
}
