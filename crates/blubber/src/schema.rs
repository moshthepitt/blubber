//! Lean `Schema` trait, single `Account` trait, and unified 3-collection markers (`List`, `Map`, `Set`).
//!
//! Zero `.expect()`, zero `unsafe`, `#![no_std]`.

use core::marker::PhantomData;

use blubber_core::envelope::{
    self as env, HEADER_LEN as HDR, TOMBSTONE_DISCRIMINATOR as TOMB, UNINIT_DISCRIMINATOR as UNINIT,
};
use blubber_core::{Error, ErrorKind as K, Result};

use crate::codecs::{__private, check_exact_len, Fixed, FixedOut, Key};
#[cfg(not(target_os = "solana"))]
use crate::identity::AccountExport;
use crate::identity::{OptionRule, WireDescriptor as W};

/// Whether a [`Schema`] occupies a constant fixed width or a variable parent-delimited region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Every value has the same positive encoded width (`FIXED_SIZE == Some(W)`).
    Fixed,
    /// Encoded byte width depends on the value (`FIXED_SIZE == None`).
    Variable,
}

/// Lean specialized wire schema contract.
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not implement `blubber::Schema`",
    label = "expected a Blubber schema type",
    note = "use built-in primitives, `[T; N]`, `Str`, `Option<T>`, `FixedOption<T>`, `List<T>`, `Map<K, V>`, `Set<K>`, or annotate structs/enums with `#[blubber::account]` / `#[blubber::record]`"
)]
pub trait Schema: __private::MacroSealed + Sized + 'static {
    /// Selects fixed-stride or variable-length storage.
    const KIND: Kind;
    /// Exact positive wire byte width for fixed schemas, or `None` for variable schemas.
    const FIXED_SIZE: Option<u32>;
    /// Minimum valid encoded byte length.
    const MIN_SIZE: u32;
    /// Maximum descriptor nesting depth (checked `<= blubber_core::MAX_DEPTH`).
    const DEPTH: u8;
    /// Canonical account identity wire descriptor.
    const WIRE_DESCRIPTOR: &'static W;
    /// `false` only for unconstrained fixed types whose exact-length bytes need no domain check.
    const NEEDS_VALIDATION: bool = true;
    /// `true` only for [`Str`] so string collections automatically batch UTF-8 checks per chunk.
    const IS_STR: bool = false;

    /// Borrowed initializer accepted by [`Self::measure`] and [`Self::encode`].
    type Init<'a>;
    /// Copyable immutable view returned by [`Self::open_ref`].
    type Ref<'a>: Copy;
    /// In-place mutable handle for editing this value inside an account buffer.
    type Mut<'a>;

    /// Recursively validates an exact region of Blubber binary format bytes.
    fn validate(bytes: &[u8]) -> Result<()>;
    /// Computes exact encoded byte length of `init` without writing.
    fn measure(init: &Self::Init<'_>) -> Result<u32>;
    /// Encodes `init` into `dst` (whose length must equal [`Self::measure`]), panic-free.
    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()>;
    /// Opens an immutable view over `bytes` located at account-relative byte offset `base`.
    fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>>;
    /// Opens an immutable view from an already-validated `&str` slice (for batched UTF-8 iterators).
    #[doc(hidden)]
    #[inline(always)]
    fn open_str_trusted<'a>(_s: &'a str, _base: u32) -> Result<Self::Ref<'a>> {
        Err(Error::new(K::InvalidSchema, Error::NO_OFFSET))
    }
}

/// Top-level account trait backed by a 16-byte Blubber account header.
pub trait Account: Schema {
    /// Layout-bound 8-byte SHA-256 account discriminator (neither `[0; 8]` nor `[0xFF; 8]`).
    const DISCRIMINATOR: [u8; 8];
    /// Application-controlled stable namespace.
    const NAMESPACE: &'static str;
    /// Application semantic epoch included in discriminator derivation.
    const SEMANTIC_EPOCH: u32;
    /// Byte length of the packed fixed prefix, excluding the 16-byte account header.
    const FIXED_PREFIX_LEN: usize;
    /// Minimum valid account length in bytes (`16 + Self::MIN_SIZE`).
    const MIN_ACCOUNT_LEN: u32;
    /// Pre-resolved metadata for off-chain schema JSON export (stripped on Solana SBF).
    #[cfg(not(target_os = "solana"))]
    const EXPORT: AccountExport;

    /// Opens the root mutable handle over an already-parsed account buffer.
    #[doc(hidden)]
    fn open_mut<'a>(bytes: &'a mut [u8], used_len: &'a mut u32) -> Result<Self::Mut<'a>>;
    /// Validates preconditions, encodes `init` with a 16-byte account header, and returns `used_len`.
    fn init(bytes: &mut [u8], init: Self::Init<'_>) -> Result<u32> {
        init_account::<Self>(bytes, init)
    }
    /// Lazy open (`O(1)`): validates the 16-byte account header and returns `Self::Ref<'a>`.
    #[inline(always)]
    fn open<'a>(bytes: &'a [u8]) -> Result<Self::Ref<'a>> {
        Self::open_ref(parse_payload::<Self>(bytes)?, HDR)
    }
    /// Checked open (`O(n)`): validates the 16-byte account header and entire payload.
    #[inline]
    fn open_verified<'a>(bytes: &'a [u8]) -> Result<Self::Ref<'a>> {
        let p = parse_payload::<Self>(bytes)?;
        Self::validate(p).map_err(|e| e.rebase(HDR))?;
        Self::open_ref(p, HDR)
    }
    /// Lazy in-place edit: validates the 16-byte account header, runs `f`, persists `used_len`, and bumps `edit_gen`.
    #[inline(always)]
    fn edit<R>(bytes: &mut [u8], f: impl FnOnce(Self::Mut<'_>) -> Result<R>) -> Result<R> {
        run_edit::<Self, R>(bytes, false, f)
    }
    /// Checked in-place edit: validates the 16-byte account header and full payload before running `f`.
    #[inline(always)]
    fn edit_verified<R>(bytes: &mut [u8], f: impl FnOnce(Self::Mut<'_>) -> Result<R>) -> Result<R> {
        run_edit::<Self, R>(bytes, true, f)
    }
}

#[inline(always)]
fn chk(ok: bool, k: K, o: u32) -> Result<()> {
    ok.then_some(()).ok_or_else(|| Error::new(k, o))
}
#[inline(always)]
fn add_u32(a: u32, b: u32) -> Result<u32> {
    a.checked_add(b)
        .ok_or_else(|| Error::new(K::ArithmeticOverflow, Error::NO_OFFSET))
}
#[inline(always)]
fn chk_used(used: u32, min: u32, cap: usize, fixed: bool) -> Result<()> {
    let ok = used >= min && (used as usize) <= cap && (!fixed || used == min);
    chk(ok, K::UsedLength, 8)
}
#[cold]
#[inline(never)]
fn parse_header_cold(
    bytes: &[u8],
    disc: &[u8; 8],
    min_len: u32,
    is_fixed: bool,
) -> Result<env::EnvelopeHeader> {
    env::parse_header(bytes, disc, min_len, is_fixed)
}
#[inline(always)]
pub(crate) fn parse_header_fast<A: Account>(bytes: &[u8]) -> Result<env::EnvelopeHeader> {
    let fx = matches!(A::KIND, Kind::Fixed);
    let schema_ok =
        A::DISCRIMINATOR != UNINIT && A::DISCRIMINATOR != TOMB && A::MIN_ACCOUNT_LEN >= HDR;
    if schema_ok {
        if let Some((hdr, _)) = bytes.split_first_chunk::<16>() {
            let disc = u64::from_le_bytes([
                hdr[0], hdr[1], hdr[2], hdr[3], hdr[4], hdr[5], hdr[6], hdr[7],
            ]);
            let exp = u64::from_le_bytes(A::DISCRIMINATOR);
            let ver_flags = u16::from_le_bytes([hdr[12], hdr[13]]);
            let used_len = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
            let used_ok = if fx {
                used_len == A::MIN_ACCOUNT_LEN && (used_len as usize) <= bytes.len()
            } else {
                used_len >= A::MIN_ACCOUNT_LEN && (used_len as usize) <= bytes.len()
            };
            if disc == exp && ver_flags == u16::from(env::WIRE_VERSION) && used_ok {
                return Ok(env::EnvelopeHeader {
                    used_len,
                    flags: 0,
                    edit_gen: u16::from_le_bytes([hdr[14], hdr[15]]),
                });
            }
        }
    }
    parse_header_cold(bytes, &A::DISCRIMINATOR, A::MIN_ACCOUNT_LEN, fx)
}
#[inline(always)]
fn parse_payload<A: Account>(bytes: &[u8]) -> Result<&[u8]> {
    let h = parse_header_fast::<A>(bytes)?;
    Ok(&bytes[HDR as usize..h.used_len as usize])
}
fn init_account<A: Account>(bytes: &mut [u8], init: A::Init<'_>) -> Result<u32> {
    let f = matches!(A::KIND, Kind::Fixed);
    let ok = A::DISCRIMINATOR != UNINIT && A::DISCRIMINATOR != TOMB && A::MIN_ACCOUNT_LEN >= HDR;
    chk(ok, K::InvalidSchema, Error::NO_OFFSET)?;
    let used = add_u32(HDR, A::measure(&init)?)?;
    chk(bytes.len() >= HDR as usize, K::Truncated, 0)?;
    chk(bytes[..8] != TOMB, K::Closed, 0)?;
    chk(bytes[..8] == UNINIT, K::AlreadyInitialized, 0)?;
    chk_used(used, A::MIN_ACCOUNT_LEN, bytes.len(), f)?;
    A::encode(&init, &mut bytes[HDR as usize..used as usize])?;
    env::init_header(bytes, &A::DISCRIMINATOR, used, A::MIN_ACCOUNT_LEN, f)?;
    Ok(used)
}
#[inline(always)]
pub(crate) fn run_edit_parsed<A: Account, R, E: From<Error>>(
    bytes: &mut [u8],
    initial_used: u32,
    verify: bool,
    f: impl FnOnce(A::Mut<'_>) -> core::result::Result<R, E>,
) -> core::result::Result<R, E> {
    let fx = matches!(A::KIND, Kind::Fixed);
    if verify {
        let p = &bytes[HDR as usize..initial_used as usize];
        A::validate(p).map_err(|e| E::from(e.rebase(HDR)))?;
    }
    let mut used = initial_used;
    let res = f(A::open_mut(bytes, &mut used).map_err(E::from)?);
    if used != initial_used {
        if chk_used(used, A::MIN_ACCOUNT_LEN, bytes.len(), fx).is_ok() {
            bytes[8..12].copy_from_slice(&used.to_le_bytes());
        } else if res.is_ok() {
            return Err(E::from(Error::new(K::UsedLength, 8)));
        }
    }
    let out = res?;
    if let Some((hdr, _)) = bytes.split_first_chunk_mut::<16>() {
        let b = u16::from_le_bytes([hdr[14], hdr[15]])
            .wrapping_add(1)
            .to_le_bytes();
        hdr[14] = b[0];
        hdr[15] = b[1];
    } else {
        let _ = env::bump_edit_gen(bytes).map_err(E::from)?;
    }
    Ok(out)
}
#[inline(always)]
fn run_edit<A: Account, R>(
    bytes: &mut [u8],
    verify: bool,
    f: impl FnOnce(A::Mut<'_>) -> Result<R>,
) -> Result<R> {
    let h = parse_header_fast::<A>(bytes)?;
    run_edit_parsed::<A, R, Error>(bytes, h.used_len, verify, f)
}

/// In-place mutable handle for any [`Fixed`] value inside an account buffer.
pub struct FixedMut<'a, T: Fixed> {
    bytes: &'a mut [u8],
    _marker: PhantomData<T>,
}

impl<'a, T: Fixed> FixedMut<'a, T> {
    /// Wraps an exact-length mutable slice (`bytes.len() == T::SIZE as usize`).
    #[inline(always)]
    pub fn new(bytes: &'a mut [u8]) -> Result<Self> {
        check_exact_len(bytes, T::SIZE as usize)?;
        Ok(Self::from_exact_slice(bytes))
    }
    #[inline(always)]
    pub(crate) fn from_exact_slice(bytes: &'a mut [u8]) -> Self {
        Self {
            bytes,
            _marker: PhantomData,
        }
    }
    /// Reborrows this handle for a shorter lifetime.
    #[inline(always)]
    pub fn rb(&mut self) -> FixedMut<'_, T> {
        FixedMut::from_exact_slice(&mut *self.bytes)
    }
    /// Reads the current value (`T` for `Pod`, `Result<T>` for `Constrained`).
    #[inline(always)]
    pub fn get(&self) -> FixedOut<T> {
        T::read_exact(self.bytes)
    }
    /// Reads and validates the current value.
    pub fn get_checked(&self) -> Result<T> {
        T::decode(self.bytes)
    }
    /// Overwrites the value in place.
    #[inline(always)]
    pub fn set(&mut self, value: T) {
        value.encode_into(self.bytes);
    }
}

pub use crate::handles::{OptionMut, StrMut};

/// Parent-delimited UTF-8 string schema (also usable as a variable [`Key`] in `Map`/`Set`).
#[derive(Clone, Copy, Debug)]
pub struct Str;

impl Str {
    /// Computes additional spare bytes required when replacing a string of `old_len` with `new_len`.
    pub const fn delta_bytes(old_len: u32, new_len: u32) -> u32 {
        new_len.saturating_sub(old_len)
    }
}

fn split_opt(b: &[u8], base: u32) -> Result<Option<&[u8]>> {
    let (&tag, rest) = b
        .split_first()
        .ok_or_else(|| Error::new(K::Truncated, base))?;
    match tag {
        0 if rest.is_empty() => Ok(None),
        0 => Err(Error::new(K::InvalidBoundary, 1).rebase(base)),
        1 => Ok(Some(rest)),
        _ => Err(Error::new(K::InvalidTag, 0).rebase(base)),
    }
}

impl __private::MacroSealed for Str {}
impl<T: Schema> __private::MacroSealed for Option<T> {}

impl Key for Str {
    const FIXED_SIZE: Option<u32> = None;
    const IS_UTF8: bool = true;
    const NEEDS_VALIDATION: bool = true;
    const WIRE_DESCRIPTOR: &'static W = &W::Str;
    type KeyRef<'a> = &'a str;
    type KeyInit<'a> = &'a str;
    type Borrow<'a> = &'a str;
    #[inline(always)]
    fn init_as_ref<'a, 'b: 'a>(init: &'a &'b str) -> &'a str {
        init
    }
    #[inline(always)]
    fn encoded_key_len(k: &str) -> Result<u32> {
        blubber_core::checked_u32(k.len())
    }
    #[inline(always)]
    fn encode_key_into(k: &str, d: &mut [u8]) -> Result<()> {
        <Self as Schema>::encode(&k, d)
    }
    #[inline(always)]
    fn as_wire_key_bytes<'a>(k: &'a Self::KeyRef<'_>) -> Option<&'a [u8]> {
        Some((*k).as_bytes())
    }
    #[inline(always)]
    fn validate_key(b: &[u8]) -> Result<()> {
        blubber_core::validate_utf8(b)
    }
    #[inline(always)]
    fn decode_key(b: &[u8]) -> Result<&str> {
        <Self as Schema>::open_ref(b, 0)
    }
    #[inline(always)]
    fn decode_str_trusted(s: &str) -> Result<&str> {
        Ok(s)
    }
}

impl<T: Fixed> Schema for T {
    const KIND: Kind = Kind::Fixed;
    const FIXED_SIZE: Option<u32> = Some(T::SIZE);
    const MIN_SIZE: u32 = T::SIZE;
    const DEPTH: u8 = T::WIRE_DESCRIPTOR.depth();
    const WIRE_DESCRIPTOR: &'static W = T::WIRE_DESCRIPTOR;
    const NEEDS_VALIDATION: bool = !<T::Mode as crate::codecs::ReadMode>::IS_POD;
    const IS_STR: bool = false;
    type Init<'a> = T;
    type Ref<'a> = T;
    type Mut<'a> = FixedMut<'a, T>;
    #[inline(always)]
    fn validate(b: &[u8]) -> Result<()> {
        T::decode(b).map(|_| ())
    }
    #[inline(always)]
    fn measure(_i: &Self::Init<'_>) -> Result<u32> {
        Ok(T::SIZE)
    }
    #[inline(always)]
    fn encode(i: &Self::Init<'_>, d: &mut [u8]) -> Result<()> {
        check_exact_len(d, T::SIZE as usize)?;
        i.encode_into(d);
        Ok(())
    }
    #[inline(always)]
    fn open_ref<'a>(b: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        T::decode(b).map_err(|e| e.rebase(base))
    }
}

impl Schema for Str {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 0;
    const DEPTH: u8 = 1;
    const WIRE_DESCRIPTOR: &'static W = &W::Str;
    const NEEDS_VALIDATION: bool = true;
    const IS_STR: bool = true;
    type Init<'a> = &'a str;
    type Ref<'a> = &'a str;
    type Mut<'a> = StrMut<'a>;
    #[inline(always)]
    fn validate(b: &[u8]) -> Result<()> {
        blubber_core::validate_utf8(b)
    }
    #[inline(always)]
    fn measure(i: &Self::Init<'_>) -> Result<u32> {
        blubber_core::checked_u32(i.len())
    }
    #[inline(always)]
    fn encode(i: &Self::Init<'_>, d: &mut [u8]) -> Result<()> {
        check_exact_len(d, i.len())?;
        d.copy_from_slice(i.as_bytes());
        Ok(())
    }
    #[inline(always)]
    fn open_ref<'a>(b: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        core::str::from_utf8(b).map_err(|e| {
            let at = u32::try_from(e.valid_up_to()).unwrap_or(Error::NO_OFFSET);
            Error::new(K::InvalidUtf8, at).rebase(base)
        })
    }
    #[inline(always)]
    fn open_str_trusted(s: &str, _base: u32) -> Result<&str> {
        Ok(s)
    }
}

impl<T: Schema> Schema for Option<T> {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 1;
    const DEPTH: u8 = T::DEPTH.saturating_add(1);
    const WIRE_DESCRIPTOR: &'static W = &W::Option {
        rule: OptionRule::Variable,
        child: T::WIRE_DESCRIPTOR,
    };
    const NEEDS_VALIDATION: bool = true;
    const IS_STR: bool = false;
    type Init<'a> = Option<T::Init<'a>>;
    type Ref<'a> = Option<T::Ref<'a>>;
    type Mut<'a> = OptionMut<'a, T>;
    #[inline(always)]
    fn validate(b: &[u8]) -> Result<()> {
        match split_opt(b, 0)? {
            None => Ok(()),
            Some(r) => T::validate(r).map_err(|e| e.rebase(1)),
        }
    }
    #[inline(always)]
    fn measure(i: &Self::Init<'_>) -> Result<u32> {
        match i {
            None => Ok(1),
            Some(v) => add_u32(1, T::measure(v)?),
        }
    }
    #[inline(always)]
    fn encode(i: &Self::Init<'_>, d: &mut [u8]) -> Result<()> {
        match i {
            None => {
                check_exact_len(d, 1)?;
                d[0] = 0;
                Ok(())
            }
            Some(v) => {
                let (t, r) = d
                    .split_first_mut()
                    .ok_or_else(|| Error::new(K::Truncated, 0))?;
                *t = 1;
                T::encode(v, r)
            }
        }
    }
    #[inline(always)]
    fn open_ref<'a>(b: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        match split_opt(b, base)? {
            None => Ok(None),
            Some(r) => Ok(Some(T::open_ref(r, add_u32(base, 1)?)?)),
        }
    }
}

/// Auto-specialising growable list (`List<T>`).
///
/// - When `T::FIXED_SIZE.is_some()`: packed flat layout (`[count: u32 LE] + count * T::SIZE`, 0% rent overhead).
/// - When `T::FIXED_SIZE.is_none()`: chunked variable layout (`B = 32` items per chunk) with batched UTF-8 for `List<Str>`.
pub struct List<T: Schema>(PhantomData<T>);
impl<T: Schema> __private::MacroSealed for List<T> {}
impl<T: Schema> List<T> {
    /// Maximum items per chunk for variable-element lists (`B = 32`).
    pub const BLOCK_SIZE: u16 = blubber_core::chunked_list::DEFAULT_CHUNK_SIZE;
    /// `true` when elements are fixed-width and stored in the packed flat layout.
    pub const IS_FLAT: bool = T::FIXED_SIZE.is_some();
    /// Canonical account identity wire descriptor.
    pub const WIRE_DESCRIPTOR: &'static W = &W::List {
        elem: T::WIRE_DESCRIPTOR,
    };
}

/// Auto-specialising sorted key-value map (`Map<K, V>`).
///
/// - When `K` and `V` are both fixed-width: packed sorted flat layout (`[count: u32 LE] + count * (K::SIZE + V::SIZE)`).
/// - Otherwise: chunked sorted layout (`B = 32` items per chunk, zero separator keys, `O(log M + log B)` lookup).
pub struct Map<K: Key, V: Schema>(PhantomData<(K, V)>);
impl<K: Key, V: Schema> __private::MacroSealed for Map<K, V> {}
impl<K: Key, V: Schema> Map<K, V> {
    /// Maximum entries per chunk for variable-width maps (`B = 32`).
    pub const BLOCK_SIZE: u16 = blubber_core::chunked_list::DEFAULT_CHUNK_SIZE;
    /// `true` when both `K` and `V` are fixed-width and stored in the packed flat layout.
    pub const IS_FLAT: bool = K::FIXED_SIZE.is_some() && V::FIXED_SIZE.is_some();
    /// Canonical account identity wire descriptor.
    pub const WIRE_DESCRIPTOR: &'static W = &W::Map {
        key: K::WIRE_DESCRIPTOR,
        val: V::WIRE_DESCRIPTOR,
    };
}

/// Auto-specialising sorted unique key set (`Set<K>`).
///
/// - When `K` is fixed-width: packed sorted flat layout (`[count: u32 LE] + count * K::SIZE`).
/// - When `K` is `Str`: chunked sorted layout (`B = 32` items per chunk, byte-identical to `List<Str>` with sorted uniqueness).
pub struct Set<K: Key>(PhantomData<K>);
impl<K: Key> __private::MacroSealed for Set<K> {}
impl<K: Key> Set<K> {
    /// Maximum keys per chunk for `Set<Str>` (`B = 32`).
    pub const BLOCK_SIZE: u16 = blubber_core::chunked_list::DEFAULT_CHUNK_SIZE;
    /// `true` when `K` is fixed-width and stored in the packed flat layout.
    pub const IS_FLAT: bool = K::FIXED_SIZE.is_some();
    /// Canonical account identity wire descriptor.
    pub const WIRE_DESCRIPTOR: &'static W = &W::Set {
        key: K::WIRE_DESCRIPTOR,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_hdr<const N: usize>(disc: [u8; 8], used_len: u32, ver: u8) -> [u8; N] {
        let mut buf = [0u8; N];
        buf[0..8].copy_from_slice(&disc);
        buf[8..12].copy_from_slice(&used_len.to_le_bytes());
        buf[12] = ver;
        buf
    }

    macro_rules! synth_acct {
        ($name:ident, $kind:expr, $disc:expr, $min_acct:expr, $measure:expr) => {
            struct $name;
            impl __private::MacroSealed for $name {}
            impl Schema for $name {
                const KIND: Kind = $kind;
                const FIXED_SIZE: Option<u32> = None;
                const MIN_SIZE: u32 = 0;
                const DEPTH: u8 = 1;
                const WIRE_DESCRIPTOR: &'static W = &W::Unsigned(1);
                const NEEDS_VALIDATION: bool = false;
                type Init<'a> = ();
                type Ref<'a> = ();
                type Mut<'a> = ();
                fn validate(_: &[u8]) -> Result<()> {
                    Ok(())
                }
                fn measure(_: &()) -> Result<u32> {
                    Ok($measure)
                }
                fn encode(_: &(), _: &mut [u8]) -> Result<()> {
                    Ok(())
                }
                fn open_ref(_: &[u8], _: u32) -> Result<()> {
                    Ok(())
                }
            }
            impl Account for $name {
                const DISCRIMINATOR: [u8; 8] = $disc;
                const NAMESPACE: &'static str = stringify!($name);
                const SEMANTIC_EPOCH: u32 = 0;
                const FIXED_PREFIX_LEN: usize = 0;
                const MIN_ACCOUNT_LEN: u32 = $min_acct;
                #[cfg(not(target_os = "solana"))]
                const EXPORT: AccountExport = AccountExport {
                    name: stringify!($name),
                    namespace: stringify!($name),
                    semantic_epoch: 0,
                    discriminator_override: None,
                    discriminator: $disc,
                    fixed_prefix_len: 0,
                    min_account_len: $min_acct,
                    depth: 1,
                    docs: &[],
                    descriptor: &W::Unsigned(1),
                };
                fn open_mut(_: &mut [u8], _: &mut u32) -> Result<()> {
                    Ok(())
                }
            }
        };
    }

    synth_acct!(BadDiscZero, Kind::Variable, [0u8; 8], 16, 0);
    synth_acct!(BadDiscTomb, Kind::Variable, [0xFFu8; 8], 16, 0);
    synth_acct!(BadMinLen, Kind::Variable, [1u8; 8], 8, 0);
    synth_acct!(Fixed24, Kind::Fixed, [2u8; 8], 24, 8);
    synth_acct!(VarMin24Short, Kind::Variable, [3u8; 8], 24, 0);
    synth_acct!(FixedBadMeasure, Kind::Fixed, [4u8; 8], 20, 8);

    #[test]
    fn fast_header_and_init_reject_bad_schema_and_used_len() {
        let inv_schema = Error::new(K::InvalidSchema, Error::NO_OFFSET);
        let bad_used = Error::new(K::UsedLength, 8);

        // init_account checks schema validity before buffer length (empty slice -> InvalidSchema, not Truncated).
        assert_eq!(BadDiscZero::init(&mut [], ()), Err(inv_schema));
        assert_eq!(BadDiscTomb::init(&mut [], ()), Err(inv_schema));
        assert_eq!(BadMinLen::init(&mut [], ()), Err(inv_schema));

        // parse_header_fast rejects invalid schemas even when header bytes otherwise match.
        assert_eq!(
            BadDiscZero::open(&mk_hdr::<16>([0u8; 8], 16, env::WIRE_VERSION)),
            Err(inv_schema)
        );
        assert_eq!(
            BadDiscTomb::open(&mk_hdr::<16>([0xFFu8; 8], 16, env::WIRE_VERSION)),
            Err(inv_schema)
        );
        assert_eq!(
            BadMinLen::open(&mk_hdr::<16>([1u8; 8], 8, env::WIRE_VERSION)),
            Err(inv_schema)
        );

        // chk_used rejects used > cap, used < min, and fixed accounts with used != min.
        assert_eq!(Fixed24::init(&mut [0u8; 16], ()), Err(bad_used));
        assert_eq!(VarMin24Short::init(&mut [0u8; 32], ()), Err(bad_used));
        assert_eq!(FixedBadMeasure::init(&mut [0u8; 32], ()), Err(bad_used));

        // parse_header_fast rejects fixed used != min, fixed used > len, and var used > len.
        assert_eq!(
            Fixed24::open(&mk_hdr::<32>([2u8; 8], 28, env::WIRE_VERSION)),
            Err(bad_used)
        );
        assert_eq!(
            Fixed24::open(&mk_hdr::<16>([2u8; 8], 24, env::WIRE_VERSION)),
            Err(bad_used)
        );
        assert_eq!(
            VarMin24Short::open(&mk_hdr::<16>([3u8; 8], 24, env::WIRE_VERSION)),
            Err(bad_used)
        );
    }
}
