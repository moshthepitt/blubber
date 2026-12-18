//! Split-borrow `&mut [u8]` account session backed directly by `blubber_core::splice`.
//!
//! Splits account bytes once at open into three non-overlapping slices:
//! - `envelope: &mut [u8; 12]` (`[disc: 8][used_len: 4]`)
//! - `fixed: &mut [u8; FIXED]` (direct const-offset fixed reads and writes without splicing)
//! - `var: &mut [u8]` (mutated exclusively through Verus-checked `blubber_core::splice`)
//!
//! Operates straight on `&mut [u8]` with no wrapper traits, no locked error state and
//! no mutation in `Drop`.

use blubber_core::{read_u32, validate, MAX_DEPTH};

use crate::{AccountSchema, Error, ErrorKind, Result};

/// Format 1 header byte width (`[discriminator: 8][used_len: 4]`).
pub const ENVELOPE_LEN: usize = 12;

mod envelope;
mod list;
mod map;
mod primitives;
mod record;
mod var_slice;

pub use envelope::{AccountBuf, AccountViewBuf};
pub use list::{SliceFixedListMut, VarListMut};
pub use map::{SliceFixedMapMut, VarMapMut};
pub use primitives::{
    take_fixed_cell, FixedCell, GenericSplitFixed, SchemaFixedCell, SplitFixedSelect, VarOptionMut,
    VarStrMut, VarValueMut,
};
pub use record::{FieldKindCheck, IsVariableField, RecordBuf, VarMutSchema};
pub use var_slice::{VarPath, VarRegion, VarSlice};

pub(crate) use var_slice::{
    checked_u32_mul_add, dir_entry_span, rebase_var_err, root_var_field_span, AncestorRun,
};

/// Validates a 12-byte account envelope header against `A` and `total` backing length.
#[inline]
fn validate_envelope_header<A: AccountSchema>(envelope: &[u8; 12], total: usize) -> Result<u32> {
    if A::DISCRIMINATOR == [0u8; 8] {
        return Err(ErrorKind::InvalidSchema.into());
    }
    if envelope[..8] != A::DISCRIMINATOR {
        return Err(Error::new(ErrorKind::Discriminator, 0));
    }
    let used_len = u32::from_le_bytes([envelope[8], envelope[9], envelope[10], envelope[11]]);
    if used_len < A::MIN_ACCOUNT_LEN
        || (used_len as usize) > total
        || (A::FIXED_SIZE.is_some() && used_len > A::MIN_ACCOUNT_LEN)
    {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    Ok(used_len)
}

/// Validates the 12-byte account envelope without scanning the variable payload.
#[inline]
pub(crate) fn validate_envelope_only<A: AccountSchema>(bytes: &[u8]) -> Result<u32> {
    let envelope: &[u8; 12] = bytes
        .get(..ENVELOPE_LEN)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| Error::new(ErrorKind::Truncated, 0))?;
    validate_envelope_header::<A>(envelope, bytes.len())
}

/// Validates an immutable account slice directly (used by `open_checked`).
#[inline]
pub fn validate_account_bytes<A: AccountSchema>(bytes: &[u8]) -> Result<u32> {
    let used_len = validate_envelope_only::<A>(bytes)?;
    let layout = A::__layout();
    validate(&bytes[ENVELOPE_LEN..used_len as usize], &layout, MAX_DEPTH)
        .map_err(|e| e.rebase(ENVELOPE_LEN as u32))?;
    Ok(used_len)
}

/// Validates a split `(fixed, var)` view against `A`'s format 1 layout without allocation.
pub(crate) fn validate_split_read<A: AccountSchema>(fixed: &[u8], var: &[u8]) -> Result<()> {
    let root = A::__layout();
    if root.flat_header(0) != Some(9) || fixed.len() != root.flat_header(1).unwrap_or(0) as usize {
        return Err(ErrorKind::InvalidSchema.into());
    }
    let nf = root.flat_header(3).unwrap_or(0) as usize;
    let nv = root.flat_header(4).unwrap_or(0) as usize;
    if nv == 0 {
        if !var.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                (ENVELOPE_LEN + fixed.len()) as u32,
            ));
        }
        return validate(fixed, &root, MAX_DEPTH).map_err(|e| e.rebase(ENVELOPE_LEN as u32));
    }
    // Check variable directory bounds BEFORE fixed-field domains so error precedence
    // matches `blubber_core::validate` (`partition_struct` runs before child checks).
    let dir_words = nv - 1;
    let payload_start = dir_words * 4;
    if var.len() < payload_start {
        return Err(Error::new(
            ErrorKind::Truncated,
            (ENVELOPE_LEN + fixed.len() + (var.len() / 4) * 4) as u32,
        ));
    }
    let payload_len = (var.len() - payload_start) as u32;
    let mut prev = 0u32;
    for ord in 0..dir_words {
        let w = read_u32(var, (ord * 4) as u32)?;
        if w < prev || w > payload_len {
            return Err(Error::new(
                ErrorKind::InvalidBoundary,
                (ENVELOPE_LEN + fixed.len() + ord * 4) as u32,
            ));
        }
        prev = w;
    }
    for i in 0..nf {
        let (_, offset, child) = root.flat_field(i, false).ok_or(ErrorKind::InvalidSchema)?;
        let width = child.flat_header(1).unwrap_or(0) as usize;
        let off = offset as usize;
        let slot = fixed
            .get(off..off + width)
            .ok_or(ErrorKind::InvalidSchema)?;
        validate(slot, &child, MAX_DEPTH).map_err(|e| e.rebase((ENVELOPE_LEN + off) as u32))?;
    }
    let mut prev = 0u32;
    for ord in 0..nv {
        let end = if ord + 1 < nv {
            read_u32(var, (ord * 4) as u32)?
        } else {
            payload_len
        };
        let start = payload_start + prev as usize;
        let stop = payload_start + end as usize;
        let child = root.flat_child(ord, true).ok_or(ErrorKind::InvalidSchema)?;
        validate(&var[start..stop], &child, MAX_DEPTH)
            .map_err(|e| e.rebase((ENVELOPE_LEN + fixed.len() + start) as u32))?;
        prev = end;
    }
    Ok(())
}

/// Initializes a Format 1 account directly into a mutable byte slice without any storage wrapper.
///
/// Validates and measures `init` BEFORE writing a single byte (zero writes on `Err`), rejects
/// already-initialized buffers (`bytes[..8] != [0; 8]`), and zeroes trailing spare bytes.
/// Returns the exact encoded `used_len` (including the 12-byte envelope).
#[inline]
pub fn init_slice<A: AccountSchema>(bytes: &mut [u8], init: A::Init<'_>) -> Result<u32> {
    if A::DISCRIMINATOR == [0u8; 8] {
        return Err(ErrorKind::InvalidSchema.into());
    }
    if bytes.len() >= 8 && bytes[..8] != [0u8; 8] {
        return Err(Error::new(ErrorKind::AlreadyInitialized, 0));
    }
    let payload_len = A::measure(&init)?;
    init_slice_measured::<A>(bytes, payload_len, init, true)
}

/// Validates the 12-byte account envelope and `FIXED` const generic against `A`.
#[inline]
pub(crate) fn validate_open_envelope<A: AccountSchema, const FIXED: usize>(
    envelope: &[u8; 12],
    total: usize,
) -> Result<(u32, u32)> {
    let used_len = validate_envelope_header::<A>(envelope, total)?;
    let expected_fixed = (A::FIXED_PREFIX_LEN as usize)
        .checked_sub(ENVELOPE_LEN)
        .ok_or(ErrorKind::InvalidSchema)?;
    if FIXED != expected_fixed {
        return Err(ErrorKind::InvalidSchema.into());
    }
    let fixed_base = ENVELOPE_LEN
        .checked_add(FIXED)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(ErrorKind::InvalidSchema)?;
    if used_len < fixed_base {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    Ok((fixed_base, used_len))
}

/// Internal single-measure initializer used by `init_slice` and `pinocchio::create` to avoid
/// double measurement and redundant zeroing of freshly System-allocated accounts.
#[inline]
pub(crate) fn init_slice_measured<A: AccountSchema>(
    bytes: &mut [u8],
    payload_len: u32,
    init: A::Init<'_>,
    zero_tail: bool,
) -> Result<u32> {
    if A::DISCRIMINATOR == [0u8; 8] {
        return Err(ErrorKind::InvalidSchema.into());
    }
    let used_len = payload_len
        .checked_add(ENVELOPE_LEN as u32)
        .ok_or_else(|| Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))?;
    if (used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::Capacity, used_len));
    }
    bytes[8..12].copy_from_slice(&used_len.to_le_bytes());
    A::encode(&init, &mut bytes[ENVELOPE_LEN..used_len as usize]);
    if zero_tail {
        bytes[used_len as usize..].fill(0);
    }
    bytes[..8].copy_from_slice(&A::DISCRIMINATOR);
    Ok(used_len)
}

/// Internal single-measure migration writer that publishes `used_len` and payload BEFORE
/// writing `A::DISCRIMINATOR` last.
#[inline]
pub(crate) fn write_migrated_slice_measured<A: AccountSchema>(
    bytes: &mut [u8],
    payload_len: u32,
    init: A::Init<'_>,
) -> Result<u32> {
    if A::DISCRIMINATOR == [0u8; 8] {
        return Err(ErrorKind::InvalidSchema.into());
    }
    let used_len = payload_len
        .checked_add(ENVELOPE_LEN as u32)
        .ok_or_else(|| Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))?;
    if (used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::Capacity, used_len));
    }
    bytes[8..12].copy_from_slice(&used_len.to_le_bytes());
    A::encode(&init, &mut bytes[ENVELOPE_LEN..used_len as usize]);
    bytes[used_len as usize..].fill(0);
    bytes[..8].copy_from_slice(&A::DISCRIMINATOR);
    Ok(used_len)
}

/// Overwrites an existing account buffer with a freshly encoded Format 1 account `A`.
///
/// Unlike [`init_slice`], this permits overwriting an existing non-zero legacy discriminator
/// during account migration. Measures and checks capacity BEFORE mutating any bytes, zeroes
/// trailing spare bytes, and writes `A::DISCRIMINATOR` last.
#[inline]
pub fn write_migrated_slice<A: AccountSchema>(bytes: &mut [u8], init: A::Init<'_>) -> Result<u32> {
    let payload_len = A::measure(&init)?;
    write_migrated_slice_measured::<A>(bytes, payload_len, init)
}

/// Migrates a Format 1-compatible payload in place from `bytes[old_prefix_len..old_prefix_len + payload_len]`
/// to `bytes[12..12 + payload_len]` using the verified `blubber_core::move_bytes` primitive.
///
/// Validates the legacy payload against `A`'s full Format 1 schema BEFORE moving any bytes (zero
/// writes on `Err`), zeroes trailing spare bytes, writes `used_len`, and publishes
/// `A::DISCRIMINATOR` last.
#[inline]
pub fn migrate_from_prefix<A: AccountSchema>(
    bytes: &mut [u8],
    old_prefix_len: usize,
    payload_len: usize,
) -> Result<u32> {
    let used_len = preflight_prefix_migration::<A>(bytes, old_prefix_len, payload_len)?;
    commit_prefix_migration::<A>(bytes, old_prefix_len, payload_len, used_len)
}

/// Read-only preflight for in-place prefix migration shared by `session::migrate_from_prefix`
/// and `pinocchio::migrate_prefix`. Validates discriminator, bounds, `used_len`, and full
/// Format 1 payload BEFORE any resize or byte mutation.
#[inline]
pub(crate) fn preflight_prefix_migration<A: AccountSchema>(
    bytes: &[u8],
    old_prefix_len: usize,
    payload_len: usize,
) -> Result<u32> {
    if A::DISCRIMINATOR == [0u8; 8] {
        return Err(ErrorKind::InvalidSchema.into());
    }
    let old_end = old_prefix_len
        .checked_add(payload_len)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    if old_end > bytes.len() {
        return Err(Error::new(
            ErrorKind::InvalidBoundary,
            bytes.len().min(u32::MAX as usize) as u32,
        ));
    }
    let used_len_usize = ENVELOPE_LEN
        .checked_add(payload_len)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    let used_len = u32::try_from(used_len_usize).map_err(|_| ErrorKind::ArithmeticOverflow)?;
    if used_len < A::MIN_ACCOUNT_LEN || (A::FIXED_SIZE.is_some() && used_len > A::MIN_ACCOUNT_LEN) {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    let layout = A::__layout();
    validate(&bytes[old_prefix_len..old_end], &layout, MAX_DEPTH)
        .map_err(|e| e.rebase(ENVELOPE_LEN as u32))?;
    Ok(used_len)
}

/// Commits an already-preflighted in-place prefix migration, moving bytes to offset `12`,
/// zeroing trailing spare bytes, and publishing `used_len` and `A::DISCRIMINATOR` last.
#[inline]
pub(crate) fn commit_prefix_migration<A: AccountSchema>(
    bytes: &mut [u8],
    old_prefix_len: usize,
    payload_len: usize,
    used_len: u32,
) -> Result<u32> {
    let used_len_usize = used_len as usize;
    if used_len_usize > bytes.len() {
        return Err(Error::new(ErrorKind::Capacity, used_len));
    }
    let old_end = old_prefix_len
        .checked_add(payload_len)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    let src = blubber_core::Span {
        start: u32::try_from(old_prefix_len).map_err(|_| ErrorKind::ArithmeticOverflow)?,
        end: u32::try_from(old_end).map_err(|_| ErrorKind::ArithmeticOverflow)?,
    };
    blubber_core::move_bytes(bytes, src, ENVELOPE_LEN as u32)?;
    bytes[used_len_usize..].fill(0);
    bytes[8..12].copy_from_slice(&used_len.to_le_bytes());
    bytes[..8].copy_from_slice(&A::DISCRIMINATOR);
    Ok(used_len)
}

// ============================================================================
// High-level slice entrypoints (work directly on &[u8] / &mut [u8] - Anchor, Host, Pinocchio!)
// ============================================================================

/// Trait connecting an `#[blubber::account]` struct to its split-borrow view and edit handles
/// directly over `&[u8]` / `&mut [u8]` without wrapper traits or locked error state.
pub trait Account: AccountSchema {
    /// Immutable split-borrow view type.
    type View<'a>;
    /// Mutable split-borrow edit session type.
    type Edit<'a>;

    /// Opens an immutable view with full format 1 validation (checked default).
    fn read<'a>(bytes: &'a [u8]) -> Result<Self::View<'a>>;

    /// Opens an immutable view after checking the 12-byte header and `MIN_ACCOUNT_LEN` only.
    fn read_unchecked<'a>(bytes: &'a [u8]) -> Result<Self::View<'a>>;

    /// Opens a mutable edit session with full format 1 validation (checked default) and runs `f`.
    fn edit<R>(bytes: &mut [u8], f: impl FnOnce(&mut Self::Edit<'_>) -> Result<R>) -> Result<R>;

    /// Opens a mutable edit session after checking envelope + `MIN_ACCOUNT_LEN` only and runs `f`.
    fn edit_unchecked<R>(
        bytes: &mut [u8],
        f: impl FnOnce(&mut Self::Edit<'_>) -> Result<R>,
    ) -> Result<R>;

    /// Initializes a new Format 1 account directly into `bytes`, returning `used_len`.
    #[inline]
    fn init(bytes: &mut [u8], init: Self::Init<'_>) -> Result<u32> {
        init_slice::<Self>(bytes, init)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::__private::{flatten, schema_table, Cons, Nil};
    use crate::{AccountSchema, RootSchema, Schema, Str};

    struct FixedBoolAcct;
    impl Schema for FixedBoolAcct {
        const KIND: crate::Kind = crate::Kind::Fixed;
        const FIXED_SIZE: Option<u32> = Some(1);
        const MIN_SIZE: u32 = 1;
        const LAYOUT: &'static blubber_core::Layout = &blubber_core::Layout::Flat(Self::__TABLE);
        const __LEN: usize = 8 + 8 + <bool as Schema>::__LEN;
        const __HEADER: &'static [u32] = &[9, 1, 0, 1, 0, 1, 0, 0, 0, 0];
        type __Children = Cons<bool, Nil>;
        type Read<'a> = bool;
        type Init<'a> = bool;
        type Removed = bool;
        fn read<'a>(view: crate::View<'a>) -> Result<bool> {
            bool::read(view)
        }
        fn read_removed(view: crate::View<'_>) -> Result<bool> {
            bool::read_removed(view)
        }
        fn measure(_: &bool) -> Result<u32> {
            Ok(1)
        }
        fn encode(init: &bool, dst: &mut [u8]) {
            dst[0] = u8::from(*init);
        }
    }
    impl FixedBoolAcct {
        const __WORDS: [u32; Self::__LEN] = flatten::<Self, { Self::__LEN }>();
        const __TABLE: blubber_core::FlatTable = schema_table(&Self::__WORDS);
    }
    impl RootSchema for FixedBoolAcct {
        fn __table() -> blubber_core::FlatTable {
            Self::__TABLE
        }
    }
    impl AccountSchema for FixedBoolAcct {
        const DISCRIMINATOR: [u8; 8] = *b"FIXBOOL1";
        const DISCRIMINATOR_OVERRIDE: Option<[u8; 8]> = Some(*b"FIXBOOL1");
        const NAMESPACE: &'static str = "test:fixed-bool";
        const SEMANTIC_EPOCH: u32 = 0;
        const WIRE_DESCRIPTOR_BYTES: &'static [u8] = &[];
        const FIXED_PREFIX_LEN: u32 = 13;
        const MIN_ACCOUNT_LEN: u32 = 13;
    }

    // Two-fixed, three-variable struct (`(u16, bool)` fixed=3 + `(Str, Str, Str)` nv=3, dir=8 B).
    struct MixedSplitAcct;
    impl Schema for MixedSplitAcct {
        const KIND: crate::Kind = crate::Kind::Variable;
        const FIXED_SIZE: Option<u32> = None;
        const MIN_SIZE: u32 = 3 + 8;
        const LAYOUT: &'static blubber_core::Layout = &blubber_core::Layout::Flat(Self::__TABLE);
        const __LEN: usize = 8
            + 5 * 8
            + <u16 as Schema>::__LEN
            + <bool as Schema>::__LEN
            + 3 * <Str as Schema>::__LEN;
        const __HEADER: &'static [u32] = &[
            9, 3, 0, 2, 3, 0, 0, 0, // struct header: fixed=3, nf=2, nv=3
            0, 0, // f0: ord=0, off=0
            1, 2, // f1: ord=1, off=2
            2, 0, // v0: ord=2, off=0
            3, 0, // v1: ord=3, off=0
            4, 0, // v2: ord=4, off=0
        ];
        type __Children = Cons<u16, Cons<bool, Cons<Str, Cons<Str, Cons<Str, Nil>>>>>;
        type Read<'a> = ();
        type Init<'a> = ();
        type Removed = ();
        fn read<'a>(_: crate::View<'a>) -> Result<()> {
            Ok(())
        }
        fn read_removed(_: crate::View<'_>) -> Result<()> {
            Ok(())
        }
        fn measure(_: &()) -> Result<u32> {
            Ok(11)
        }
        fn encode(_: &(), dst: &mut [u8]) {
            dst.fill(0);
        }
    }
    impl MixedSplitAcct {
        const __WORDS: [u32; Self::__LEN] = flatten::<Self, { Self::__LEN }>();
        const __TABLE: blubber_core::FlatTable = schema_table(&Self::__WORDS);
    }
    impl RootSchema for MixedSplitAcct {
        fn __table() -> blubber_core::FlatTable {
            Self::__TABLE
        }
    }
    impl AccountSchema for MixedSplitAcct {
        const DISCRIMINATOR: [u8; 8] = *b"MIXSPLT1";
        const DISCRIMINATOR_OVERRIDE: Option<[u8; 8]> = Some(*b"MIXSPLT1");
        const NAMESPACE: &'static str = "test:mixed-split";
        const SEMANTIC_EPOCH: u32 = 0;
        const WIRE_DESCRIPTOR_BYTES: &'static [u8] = &[];
        const FIXED_PREFIX_LEN: u32 = 15;
        const MIN_ACCOUNT_LEN: u32 = 23;
    }

    #[test]
    fn validate_envelope_only_and_split_read_exact_boundaries_and_offsets() {
        // 1. Exact 12-byte buffer with valid discriminator -> UsedLength @ 8 (NOT Truncated @ 0).
        let mut exact12 = [0u8; 12];
        exact12[..8].copy_from_slice(&FixedBoolAcct::DISCRIMINATOR);
        exact12[8..12].copy_from_slice(&13u32.to_le_bytes());
        assert_eq!(
            validate_envelope_only::<FixedBoolAcct>(&exact12),
            Err(Error::new(ErrorKind::UsedLength, 8))
        );
        // 11-byte buffer -> Truncated @ 0.
        assert_eq!(
            validate_envelope_only::<FixedBoolAcct>(&exact12[..11]),
            Err(Error::new(ErrorKind::Truncated, 0))
        );
        // Fixed account with used_len > MIN_ACCOUNT_LEN -> UsedLength @ 8.
        let mut over14 = [0u8; 14];
        over14[..8].copy_from_slice(&FixedBoolAcct::DISCRIMINATOR);
        over14[8..12].copy_from_slice(&14u32.to_le_bytes());
        assert_eq!(
            validate_envelope_only::<FixedBoolAcct>(&over14),
            Err(Error::new(ErrorKind::UsedLength, 8))
        );

        // 2. validate_split_read: nv == 0 (all-fixed)
        assert!(validate_split_read::<FixedBoolAcct>(&[1], &[]).is_ok());
        assert_eq!(
            validate_split_read::<FixedBoolAcct>(&[2], &[]),
            Err(Error::new(ErrorKind::InvalidBool, 12))
        );
        assert_eq!(
            validate_split_read::<FixedBoolAcct>(&[1], &[0]),
            Err(Error::new(ErrorKind::InvalidBoundary, 13))
        );
        assert_eq!(
            validate_split_read::<FixedBoolAcct>(&[], &[]),
            Err(ErrorKind::InvalidSchema.into())
        );

        // 3. validate_split_read: nv == 3 (dir_words = 2, payload_start = 8, fixed = 3 -> base = 15)
        let fixed_ok = [0x34, 0x12, 1];
        // Truncated var dir: 0 bytes -> offset 15, 5 bytes -> offset 15 + 4 = 19, 7 bytes -> 19
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_ok, &[]),
            Err(Error::new(ErrorKind::Truncated, 15))
        );
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_ok, &[0, 0, 0, 0, 1]),
            Err(Error::new(ErrorKind::Truncated, 19))
        );
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_ok, &[0; 7]),
            Err(Error::new(ErrorKind::Truncated, 19))
        );
        // Exact 8-byte dir with all-empty strings -> Ok
        assert!(validate_split_read::<MixedSplitAcct>(&fixed_ok, &[0; 8]).is_ok());

        // Non-monotone dir word 1 (w0=2, w1=1, payload="abcd") -> InvalidBoundary @ 15 + 4 = 19
        let mut var_nonmono = Vec::new();
        var_nonmono.extend_from_slice(&2u32.to_le_bytes());
        var_nonmono.extend_from_slice(&1u32.to_le_bytes());
        var_nonmono.extend_from_slice(b"abcd");
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_ok, &var_nonmono),
            Err(Error::new(ErrorKind::InvalidBoundary, 19))
        );

        // Dir word 0 > payload_len (w0=5, w1=5, payload="abcd") -> InvalidBoundary @ 15
        let mut var_oob = Vec::new();
        var_oob.extend_from_slice(&5u32.to_le_bytes());
        var_oob.extend_from_slice(&5u32.to_le_bytes());
        var_oob.extend_from_slice(b"abcd");
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_ok, &var_oob),
            Err(Error::new(ErrorKind::InvalidBoundary, 15))
        );

        // Invalid fixed bool at offset 2 inside fixed[0..3] -> InvalidBool @ 12 + 2 = 14
        let fixed_bad = [0x34, 0x12, 2];
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_bad, &[0; 8]),
            Err(Error::new(ErrorKind::InvalidBool, 14))
        );

        // Valid dir, invalid UTF-8 in v0 ("a\xff"), v1 ("b\xff"), v2 ("c\xff") -> exact offsets!
        // v0 at var[8..10] -> account offset 15 + 8 + 1 = 24
        // v1 at var[10..12] -> account offset 15 + 10 + 1 = 26
        // v2 at var[12..14] -> account offset 15 + 12 + 1 = 28
        let mut var_v0 = Vec::new();
        var_v0.extend_from_slice(&2u32.to_le_bytes());
        var_v0.extend_from_slice(&4u32.to_le_bytes());
        var_v0.extend_from_slice(b"a\xffbcde");
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_ok, &var_v0),
            Err(Error::new(ErrorKind::InvalidUtf8, 24))
        );

        let mut var_v1 = var_v0.clone();
        var_v1[9] = b'z';
        var_v1[11] = 0xff;
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_ok, &var_v1),
            Err(Error::new(ErrorKind::InvalidUtf8, 26))
        );

        let mut var_v2 = var_v1.clone();
        var_v2[11] = b'y';
        var_v2[13] = 0xff;
        assert_eq!(
            validate_split_read::<MixedSplitAcct>(&fixed_ok, &var_v2),
            Err(Error::new(ErrorKind::InvalidUtf8, 28))
        );

        let mut var_ok = var_v2.clone();
        var_ok[13] = b'x';
        assert!(validate_split_read::<MixedSplitAcct>(&fixed_ok, &var_ok).is_ok());

        // 4. Non-struct AccountSchema (e.g. List<u8> root tag = 7) is rejected with InvalidSchema.
        struct NonStructAcct;
        impl Schema for NonStructAcct {
            const KIND: crate::Kind = crate::Kind::Variable;
            const FIXED_SIZE: Option<u32> = None;
            const MIN_SIZE: u32 = 4;
            const LAYOUT: &'static blubber_core::Layout = <crate::List<u8> as Schema>::LAYOUT;
            const __LEN: usize = <crate::List<u8> as Schema>::__LEN;
            const __HEADER: &'static [u32] = <crate::List<u8> as Schema>::__HEADER;
            type __Children = <crate::List<u8> as Schema>::__Children;
            type Read<'a> = ();
            type Init<'a> = ();
            type Removed = ();
            fn read<'a>(_: crate::View<'a>) -> Result<()> {
                Ok(())
            }
            fn read_removed(_: crate::View<'_>) -> Result<()> {
                Ok(())
            }
            fn measure(_: &()) -> Result<u32> {
                Ok(4)
            }
            fn encode(_: &(), dst: &mut [u8]) {
                dst.fill(0);
            }
        }
        impl RootSchema for NonStructAcct {
            fn __table() -> blubber_core::FlatTable {
                <crate::List<u8> as RootSchema>::__table()
            }
        }
        impl AccountSchema for NonStructAcct {
            const DISCRIMINATOR: [u8; 8] = *b"NONSTRC1";
            const DISCRIMINATOR_OVERRIDE: Option<[u8; 8]> = Some(*b"NONSTRC1");
            const NAMESPACE: &'static str = "test:non-struct";
            const SEMANTIC_EPOCH: u32 = 0;
            const WIRE_DESCRIPTOR_BYTES: &'static [u8] = &[];
            const FIXED_PREFIX_LEN: u32 = 12;
            const MIN_ACCOUNT_LEN: u32 = 16;
        }
        assert_eq!(
            validate_split_read::<NonStructAcct>(&[], &[42]),
            Err(ErrorKind::InvalidSchema.into())
        );
    }
}
