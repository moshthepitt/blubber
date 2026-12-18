//! Three-way split immutable (`AccountViewBuf`) and mutable (`AccountBuf`) account buffers.

use super::{
    rebase_var_err, root_var_field_span, validate_account_bytes, validate_open_envelope,
    validate_split_read, AncestorRun, VarListMut, VarMapMut, VarMutSchema, VarOptionMut, VarPath,
    VarRegion, VarStrMut, VarValueMut, ENVELOPE_LEN,
};
use crate::{AccountSchema, Error, ErrorKind, Fixed, MapKey, Result, Schema};
use blubber_core::MAX_DEPTH;

/// Immutable three-way split view over an admitted Format 1 account slice.
#[derive(Clone, Copy)]
pub struct AccountViewBuf<'a, const FIXED: usize> {
    envelope: &'a [u8; 12],
    fixed: &'a [u8; FIXED],
    var: &'a [u8],
    used_len: u32,
}

impl<'a, const FIXED: usize> AccountViewBuf<'a, FIXED> {
    /// Opens an account slice with full Format 1 schema validation (checked default).
    #[inline]
    pub fn open_checked<A: AccountSchema>(bytes: &'a [u8]) -> Result<Self> {
        let _ = validate_account_bytes::<A>(bytes)?;
        Self::open_unchecked::<A>(bytes)
    }

    /// Opens an account slice after checking discriminator, `used_len`, and `MIN_ACCOUNT_LEN`
    /// without running a full recursive payload scan.
    #[inline]
    pub fn open_unchecked<A: AccountSchema>(bytes: &'a [u8]) -> Result<Self> {
        let (envelope, rest) = bytes
            .split_first_chunk::<12>()
            .ok_or_else(|| Error::new(ErrorKind::Truncated, 0))?;
        let (fixed_base, used_len) = validate_open_envelope::<A, FIXED>(envelope, bytes.len())?;
        let (fixed, var) = rest.split_first_chunk::<FIXED>().ok_or_else(|| {
            Error::new(
                ErrorKind::Truncated,
                bytes.len().min(u32::MAX as usize) as u32,
            )
        })?;
        let var_used = (used_len - fixed_base) as usize;
        Ok(Self {
            envelope,
            fixed,
            var: &var[..var_used],
            used_len,
        })
    }

    /// Runs full recursive Format 1 validation against `A`'s schema.
    #[inline]
    pub fn validate_with<A: AccountSchema>(&self) -> Result<()> {
        let full_len = ENVELOPE_LEN
            .checked_add(FIXED)
            .and_then(|n| n.checked_add(self.var.len()))
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        if full_len != self.used_len as usize {
            return Err(Error::new(ErrorKind::UsedLength, 8));
        }
        validate_split_read::<A>(self.fixed, self.var)
    }

    /// Returns the account's active used length in bytes (including the 12-byte envelope).
    #[inline(always)]
    pub const fn used_len(&self) -> u32 {
        self.used_len
    }

    /// Returns the 8-byte account discriminator.
    #[inline(always)]
    pub fn discriminator(&self) -> &[u8; 8] {
        self.envelope[..8].try_into().expect("8-byte discriminator")
    }

    /// Returns the fixed-prefix byte array.
    #[inline(always)]
    pub const fn fixed(&self) -> &'a [u8; FIXED] {
        self.fixed
    }

    /// Returns the active variable-region bytes (`used_len - 12 - FIXED`).
    #[inline(always)]
    pub const fn var(&self) -> &'a [u8] {
        self.var
    }

    /// Reads an unconstrained fixed-prefix field infallibly at compile-time offset `OFFSET`.
    #[inline(always)]
    pub fn read_fixed_infallible<T: Fixed, const OFFSET: usize>(&self) -> T {
        const {
            assert!(
                T::UNCONSTRAINED,
                "read_fixed_infallible requires unconstrained Fixed type"
            );
            assert!(
                OFFSET + (T::SIZE as usize) <= FIXED,
                "fixed field offset out of bounds"
            );
        }
        T::decode(&self.fixed[OFFSET..OFFSET + T::SIZE as usize])
            .expect("unconstrained Fixed decode is infallible for exact size")
    }

    /// Reads a constrained fixed-prefix field fallibly at compile-time offset `OFFSET`.
    #[inline(always)]
    pub fn read_fixed<T: Fixed, const OFFSET: usize>(&self) -> Result<T> {
        const {
            assert!(
                OFFSET + (T::SIZE as usize) <= FIXED,
                "fixed field offset out of bounds"
            );
        }
        T::decode(&self.fixed[OFFSET..OFFSET + T::SIZE as usize])
            .map_err(|e| e.rebase((ENVELOPE_LEN + OFFSET) as u32))
    }

    /// Resolves root variable field `ord` out of `var_count` as an immutable slice and its
    /// account-relative byte base.
    #[inline]
    pub fn var_field_slice(&self, ord: u16, var_count: u16) -> Result<(&'a [u8], u32)> {
        let fixed_base = (ENVELOPE_LEN + FIXED) as u32;
        let span = root_var_field_span(self.var, self.var.len() as u32, ord, var_count)
            .map_err(|e| rebase_var_err(e, fixed_base))?;
        let base = fixed_base + span.start;
        Ok((&self.var[span.start as usize..span.end as usize], base))
    }

    /// Reads root variable field `ord` out of `var_count` using its `Schema::read_region`.
    #[inline]
    pub fn read_var_field<T: Schema>(&self, ord: u16, var_count: u16) -> Result<T::Read<'a>> {
        let (slice, base) = self.var_field_slice(ord, var_count)?;
        T::read_region(slice, *T::LAYOUT, base)
    }
}

/// Mutable account buffer split into non-overlapping `envelope`, `fixed` and `var` slices.
///
/// Fixed-prefix fields borrow `&mut self.fixed` directly without calling the byte splicer,
/// while variable fields borrow `&mut self.var` disjointly and mutate exclusively
/// through Verus-checked `blubber_core::splice`.
pub struct AccountBuf<'a, const FIXED: usize> {
    /// Direct mutable access to the packed fixed-prefix bytes (`[12 .. 12 + FIXED]`).
    pub fixed: &'a mut [u8; FIXED],
    /// Variable region (`[12 + FIXED ..]`) plus envelope `used_len` publication.
    pub var: VarRegion<'a>,
}

impl<'a, const FIXED: usize> AccountBuf<'a, FIXED> {
    /// Opens an account slice mutably with full schema validation (checked default).
    #[inline]
    pub fn open_checked<A: AccountSchema>(bytes: &'a mut [u8]) -> Result<Self> {
        let _ = validate_account_bytes::<A>(bytes)?;
        Self::open_unchecked::<A>(bytes)
    }

    /// Opens an account slice mutably after checking discriminator, `used_len`, and `MIN_ACCOUNT_LEN`.
    #[inline(always)]
    pub fn open_unchecked<A: AccountSchema>(bytes: &'a mut [u8]) -> Result<Self> {
        let total = bytes.len();
        let (envelope, rest) = bytes
            .split_first_chunk_mut::<12>()
            .ok_or_else(|| Error::new(ErrorKind::Truncated, 0))?;
        let (fixed_base, used_len) = validate_open_envelope::<A, FIXED>(envelope, total)?;
        let (_, used_slot) = envelope.split_at_mut(8);
        let envelope_used: &mut [u8; 4] = used_slot.try_into().expect("4-byte used_len");
        let (fixed, var) = rest
            .split_first_chunk_mut::<FIXED>()
            .ok_or_else(|| Error::new(ErrorKind::Truncated, total.min(u32::MAX as usize) as u32))?;
        Ok(Self {
            fixed,
            var: VarRegion {
                envelope_used,
                var,
                fixed_base,
                used_len,
                ancestors: [AncestorRun::empty(); MAX_DEPTH],
            },
        })
    }

    /// Returns the current active used byte length (including the 12-byte envelope).
    #[inline(always)]
    pub fn used_len(&self) -> u32 {
        self.var.used_len()
    }

    /// Returns the number of currently unused spare bytes available for growth without realloc.
    #[inline(always)]
    pub fn spare_len(&self) -> usize {
        self.var.spare_len()
    }

    /// Runs full recursive Format 1 validation on the current account state.
    #[inline]
    pub fn validate_with<A: AccountSchema>(&self) -> Result<()> {
        validate_split_read::<A>(self.fixed, self.var.active_var())
    }

    /// Splits the fixed prefix and variable region into disjoint mutable borrows.
    #[inline(always)]
    pub fn split_parts_mut(&mut self) -> (&mut [u8; FIXED], super::VarSlice<'_>) {
        (&mut *self.fixed, self.var.reborrow())
    }

    /// Reads an unconstrained fixed-prefix field infallibly at compile-time offset `OFFSET`.
    #[inline(always)]
    pub fn read_fixed_infallible<T: Fixed, const OFFSET: usize>(&self) -> T {
        const {
            assert!(
                T::UNCONSTRAINED,
                "read_fixed_infallible requires unconstrained Fixed type"
            );
            assert!(
                OFFSET + (T::SIZE as usize) <= FIXED,
                "fixed field offset out of bounds"
            );
        }
        T::decode(&self.fixed[OFFSET..OFFSET + T::SIZE as usize])
            .expect("unconstrained Fixed decode is infallible for exact size")
    }

    /// Reads a constrained fixed-prefix field fallibly at compile-time offset `OFFSET`.
    #[inline(always)]
    pub fn read_fixed<T: Fixed, const OFFSET: usize>(&self) -> Result<T> {
        const {
            assert!(
                OFFSET + (T::SIZE as usize) <= FIXED,
                "fixed field offset out of bounds"
            );
        }
        T::decode(&self.fixed[OFFSET..OFFSET + T::SIZE as usize])
            .map_err(|e| e.rebase((ENVELOPE_LEN + OFFSET) as u32))
    }

    /// Writes any `Fixed` value directly into the fixed prefix at compile-time offset `OFFSET`.
    #[inline(always)]
    pub fn write_fixed<T: Fixed, const OFFSET: usize>(&mut self, value: T) {
        const {
            assert!(
                OFFSET + (T::SIZE as usize) <= FIXED,
                "fixed field offset out of bounds"
            );
        }
        value.encode_into(&mut self.fixed[OFFSET..OFFSET + T::SIZE as usize]);
    }

    /// Reads a root-level variable field `ord` out of `var_count` immutably.
    #[inline]
    pub fn read_var_field<T: Schema>(&self, ord: u16, var_count: u16) -> Result<T::Read<'_>> {
        let active = self.var.active_var();
        let span = root_var_field_span(active, self.var.var_used(), ord, var_count)
            .map_err(|e| rebase_var_err(e, self.var.fixed_base))?;
        let base = self.var.fixed_base + span.start;
        T::read_region(
            &active[span.start as usize..span.end as usize],
            *T::LAYOUT,
            base,
        )
    }

    /// Borrows a root-level variable `Str` field editor.
    #[inline(always)]
    pub fn var_str(&mut self, ord: u16, var_count: u16) -> VarStrMut<'_> {
        self.var_mut::<crate::Str>(ord, var_count)
    }

    /// Borrows a root-level variable `List<T>` field editor.
    #[inline(always)]
    pub fn var_list<T: Schema>(&mut self, ord: u16, var_count: u16) -> VarListMut<'_, T> {
        self.var_mut::<crate::List<T>>(ord, var_count)
    }

    /// Borrows a root-level variable `Map<K, V>` field editor.
    #[inline(always)]
    pub fn var_map<K: MapKey, V: Schema>(
        &mut self,
        ord: u16,
        var_count: u16,
    ) -> VarMapMut<'_, K, V> {
        self.var_mut::<crate::Map<K, V>>(ord, var_count)
    }

    /// Borrows a root-level variable `Option<T>` field editor.
    #[inline(always)]
    pub fn var_option<T: Schema>(&mut self, ord: u16, var_count: u16) -> VarOptionMut<'_, T> {
        self.var_mut::<Option<T>>(ord, var_count)
    }

    /// Borrows a generic root-level variable field editor (`set` / `get`).
    #[inline(always)]
    pub fn var_value<T: Schema>(&mut self, ord: u16, var_count: u16) -> VarValueMut<'_, T> {
        VarValueMut::from_parts(self.var.reborrow(), VarPath::root(ord, var_count))
    }

    /// Borrows a typed nested variable field editor via [`VarMutSchema`].
    #[inline(always)]
    pub fn var_mut<T: VarMutSchema>(&mut self, ord: u16, var_count: u16) -> T::VarMut<'_> {
        T::from_var_path(self.var.reborrow(), VarPath::root(ord, var_count))
    }
}
