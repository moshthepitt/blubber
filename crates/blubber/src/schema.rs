//! Lean 8-item `Schema` trait, single `Account` trait, and collection marker types.
//!
//! Zero `.expect()`, zero `__*_AUDITED` flags, zero `FlatTable`/`Layout` interpreter.

use core::marker::PhantomData;

use blubber_core::envelope::{
    self as env, HEADER_LEN as HDR, TOMBSTONE_DISCRIMINATOR as TOMB, UNINIT_DISCRIMINATOR as UNINIT,
};
use blubber_core::{Error, ErrorKind as K, Result};

use crate::codecs::{__private, check_exact_len, Fixed, FixedKey, FixedOut, Key};
#[cfg(not(target_os = "solana"))]
use crate::identity::AccountExport;
use crate::identity::{ListRule, MapRule, OptionRule, WireDescriptor as W};

/// Whether a [`Schema`] occupies a constant fixed width or a variable parent-delimited region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Every value has the same positive encoded width (`FIXED_SIZE == Some(W)`).
    Fixed,
    /// Encoded byte width depends on the value (`FIXED_SIZE == None`).
    Variable,
}

/// Lean specialized wire schema contract (8 metadata/type items + 4 operations).
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not implement `blubber::Schema`",
    label = "expected a Blubber schema type",
    note = "use built-in primitives, `[T; N]`, `Str`, `Option<T>`, `FixedOption<T>`, collections, or annotate structs/enums with `#[blubber::account]` / `#[blubber::record]`"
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
    /// `true` only for [`Str`] so string collections can batch UTF-8 checks per chunk/region.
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
    /// Opens an immutable view configured for `O(log n)` checked map/set lookups.
    #[doc(hidden)]
    fn open_ref_path_checked<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        Self::open_ref(bytes, base)
    }
    /// Validates preconditions, encodes `init` with a 16-byte account header, and returns `used_len`.
    fn init(bytes: &mut [u8], init: Self::Init<'_>) -> Result<u32> {
        init_account::<Self>(bytes, init)
    }
    /// Lazy open (`O(1)`): validates the 16-byte account header and returns `Self::Ref<'a>`.
    #[inline(always)]
    fn open<'a>(bytes: &'a [u8]) -> Result<Self::Ref<'a>> {
        Self::open_ref(parse_payload::<Self>(bytes)?, HDR)
    }
    /// Path-checked open: validates the 16-byte account header and checks every traversed map/set page on lookup.
    #[inline(always)]
    fn open_path_checked<'a>(bytes: &'a [u8]) -> Result<Self::Ref<'a>> {
        Self::open_ref_path_checked(parse_payload::<Self>(bytes)?, HDR)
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
    let out = f(A::open_mut(bytes, &mut used).map_err(E::from)?)?;
    if used != initial_used {
        chk_used(used, A::MIN_ACCOUNT_LEN, bytes.len(), fx).map_err(E::from)?;
        bytes[8..12].copy_from_slice(&used.to_le_bytes());
    }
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

/// Parent-delimited UTF-8 string schema (also usable as a variable [`Key`] in `PagedMap`/`PagedSet`).
#[derive(Clone, Copy, Debug)]
pub struct Str;

impl Str {
    /// Computes additional spare bytes required when replacing a string of `old_len` with `new_len`.
    pub const fn delta_bytes(old_len: usize, new_len: usize) -> usize {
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

macro_rules! impl_builtin_schemas {
    ($([$($g:tt)*] $ty:ty: ($kind:expr, $fsz:expr, $min:expr, $dep:expr, $wd:expr, $nv:expr, $is_str:expr, $init:ty, $rf:ty, $mt:ty) {
        |$vb:ident| $val:expr; |$mi:ident| $meas:expr; |$ei:ident, $ed:ident| $enc:expr; |$ob:ident, $obase:ident| $open:expr
    });* $(;)?) => {$(
        impl<$($g)*> Schema for $ty {
            const KIND: Kind = $kind;
            const FIXED_SIZE: Option<u32> = $fsz;
            const MIN_SIZE: u32 = $min;
            const DEPTH: u8 = $dep;
            const WIRE_DESCRIPTOR: &'static W = $wd;
            const NEEDS_VALIDATION: bool = $nv;
            const IS_STR: bool = $is_str;
            type Init<'a> = $init;
            type Ref<'a> = $rf;
            type Mut<'a> = $mt;
            #[inline(always)] fn validate($vb: &[u8]) -> Result<()> { $val }
            #[inline(always)] fn measure($mi: &Self::Init<'_>) -> Result<u32> { $meas }
            #[inline(always)] fn encode($ei: &Self::Init<'_>, $ed: &mut [u8]) -> Result<()> { $enc }
            #[inline(always)] fn open_ref<'a>($ob: &'a [u8], $obase: u32) -> Result<Self::Ref<'a>> { $open }
        }
    )*};
}

impl __private::MacroSealed for Str {}
impl<T: Schema> __private::MacroSealed for Option<T> {}
macro_rules! impl_str_key {
    ($($ty:ty),*) => {$(
        impl Key for $ty {
            const FIXED_SIZE: Option<u32> = None;
            const IS_UTF8: bool = true;
            const WIRE_DESCRIPTOR: &'static W = &W::Str;
            type KeyRef<'a> = &'a str;
            type Borrow<'a> = &'a str;
            fn encoded_key_len(k: &str) -> Result<u32> { blubber_core::checked_u32(k.len()) }
            fn encode_key_into(k: &str, d: &mut [u8]) -> Result<()> { <Self as Schema>::encode(&k, d) }
            #[inline(always)] fn as_wire_key_bytes<'a>(k: &'a Self::KeyRef<'_>) -> Option<&'a [u8]> { Some(k.as_bytes()) }
            fn validate_key(b: &[u8]) -> Result<()> { blubber_core::validate_utf8(b) }
            fn decode_key(b: &[u8]) -> Result<&str> { <Self as Schema>::open_ref(b, 0) }
        }
    )*};
}
impl_str_key!(Str);

impl_builtin_schemas! {
    [T: Fixed] T: (Kind::Fixed, Some(T::SIZE), T::SIZE, T::WIRE_DESCRIPTOR.depth(), T::WIRE_DESCRIPTOR, !<T::Mode as crate::codecs::ReadMode>::IS_POD, false, T, T, FixedMut<'a, T>) {
        |b| T::decode(b).map(|_| ());
        |_i| Ok(T::SIZE);
        |i, d| { check_exact_len(d, T::SIZE as usize)?; i.encode_into(d); Ok(()) };
        |b, base| T::decode(b).map_err(|e| e.rebase(base))
    };
    [] Str: (Kind::Variable, None, 0, 1, &W::Str, true, true, &'a str, &'a str, StrMut<'a>) {
        |b| blubber_core::validate_utf8(b);
        |i| blubber_core::checked_u32(i.len());
        |i, d| { check_exact_len(d, i.len())?; d.copy_from_slice(i.as_bytes()); Ok(()) };
        |b, base| core::str::from_utf8(b).map_err(|e| {
            let at = u32::try_from(e.valid_up_to()).unwrap_or(Error::NO_OFFSET);
            Error::new(K::InvalidUtf8, at).rebase(base)
        })
    };
    [T: Schema] Option<T>: (Kind::Variable, None, 1, T::DEPTH.saturating_add(1), &W::Option { rule: OptionRule::Variable, child: T::WIRE_DESCRIPTOR }, true, false, Option<T::Init<'a>>, Option<T::Ref<'a>>, OptionMut<'a, T>) {
        |b| match split_opt(b, 0)? { None => Ok(()), Some(r) => T::validate(r).map_err(|e| e.rebase(1)) };
        |i| match i { None => Ok(1), Some(v) => add_u32(1, T::measure(v)?) };
        |i, d| match i {
            None => { check_exact_len(d, 1)?; d[0] = 0; Ok(()) }
            Some(v) => { let (t, r) = d.split_first_mut().ok_or_else(|| Error::new(K::Truncated, 0))?; *t = 1; T::encode(v, r) }
        };
        |b, base| match split_opt(b, base)? { None => Ok(None), Some(r) => Ok(Some(T::open_ref(r, add_u32(base, 1)?)?)) }
    };
}

const fn chk_u16(val: usize, min: u16, max: u16, msg: &str) -> u16 {
    assert!(val >= min as usize && val <= max as usize, "{}", msg);
    val as u16
}

macro_rules! define_collections {
    ($($(#[$doc:meta])* $name:ident [$($decl:tt)*] [$($imp:tt)*] [$($arg:tt)*] ($ph:ty) { $($extra:item)* } => $desc:expr;)*) => {$(
        $(#[$doc])*
        pub struct $name<$($decl)*>(PhantomData<$ph>);
        impl<$($imp)*> __private::MacroSealed for $name<$($arg)*> {}
        impl<$($imp)*> $name<$($arg)*> {
            $($extra)*
            /// Canonical account identity wire descriptor.
            pub const WIRE_DESCRIPTOR: &'static W = &$desc;
        }
    )*};
}
define_collections! {
    /// Compact flat counted list (`FlatList<T>`, 0% rent overhead).
    FlatList [T: Schema] [T: Schema] [T] (T) {} => W::List { rule: ListRule::Flat, block_size: 0, elem: T::WIRE_DESCRIPTOR };
    /// Blocked variable list (`ChunkedList<T, B>`, default `B = 32` items per chunk).
    ChunkedList [T: Schema, const B: usize = 32] [T: Schema, const B: usize] [T, B] (T) {
        /// Maximum items per chunk (`1..=32_767`).
        pub const BLOCK_SIZE: u16 = chk_u16(B, 1, blubber_core::chunked_list::CHUNK_COUNT_MASK, "invalid block size");
    } => W::List { rule: ListRule::Chunked, block_size: Self::BLOCK_SIZE, elem: T::WIRE_DESCRIPTOR };
    /// Compact sorted flat map (`FlatMap<K, V>`, fixed-width `K: FixedKey`, 0% rent overhead).
    FlatMap [K: FixedKey, V: Schema] [K: FixedKey, V: Schema] [K, V] ((K, V)) {} => W::Map { rule: MapRule::FlatMap, page_size: 0, key: <K as Key>::WIRE_DESCRIPTOR, val: Some(V::WIRE_DESCRIPTOR) };
    /// Paged B+tree map (`PagedMap<K, V, P>`, default `P = 2048 B`, fixed or `Str` keys).
    PagedMap [K: Key, V: Schema, const P: usize = 2048] [K: Key, V: Schema, const P: usize] [K, V, P] ((K, V)) {
        /// Page size in bytes (`64..=4096`).
        pub const PAGE_SIZE: u16 = chk_u16(P, blubber_core::paged_map::MIN_PAGE_SIZE, blubber_core::paged_map::MAX_PAGE_SIZE, "invalid page size");
    } => W::Map { rule: MapRule::PagedMap, page_size: Self::PAGE_SIZE, key: K::WIRE_DESCRIPTOR, val: Some(V::WIRE_DESCRIPTOR) };
    /// Compact sorted flat set (`FlatSet<K>`, fixed-width `K: FixedKey`, 0-byte values).
    FlatSet [K: FixedKey] [K: FixedKey] [K] (K) {} => W::Map { rule: MapRule::FlatSet, page_size: 0, key: <K as Key>::WIRE_DESCRIPTOR, val: None };
    /// Paged B+tree set (`PagedSet<K, P>`, default `P = 2048 B`, fixed or `Str` keys, 0-byte values).
    PagedSet [K: Key, const P: usize = 2048] [K: Key, const P: usize] [K, P] (K) {
        /// Page size in bytes (`64..=4096`).
        pub const PAGE_SIZE: u16 = chk_u16(P, blubber_core::paged_map::MIN_PAGE_SIZE, blubber_core::paged_map::MAX_PAGE_SIZE, "invalid page size");
    } => W::Map { rule: MapRule::PagedSet, page_size: Self::PAGE_SIZE, key: K::WIRE_DESCRIPTOR, val: None };
}

/// Default list alias (`FlatList<T>`; use [`ChunkedList<T, 32>`] for large variable-element lists).
pub type List<T> = FlatList<T>;
/// Default map alias (`PagedMap<K, V, 2048>`, supporting fixed and `Str` keys with 0%-waste inline root).
pub type Map<K, V> = PagedMap<K, V, 2048>;
/// Default set alias (`PagedSet<K, 2048>`, supporting fixed and `Str` keys with 0%-waste inline root).
pub type Set<K> = PagedSet<K, 2048>;
