//! Sealed fixed codecs, Rust 1.89 `ReadMode`/`PodFixed` dispatch, and sealed map keys.
//!
//! Zero `generic_const_exprs`, zero `.expect()`, zero `unsafe`, `#![no_std]`.

use blubber_core::{Error, ErrorKind as K, Result};
use solana_address::Address;

use crate::identity::{OptionRule, WireDescriptor as W};

/// Canonical IEEE-754 binary32 quiet NaN bit pattern accepted on the wire.
pub const CANONICAL_F32_NAN_BITS: u32 = 0x7fc0_0000;

/// Canonical IEEE-754 binary64 quiet NaN bit pattern accepted on the wire.
pub const CANONICAL_F64_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

mod private {
    pub trait Sealed {}
}

/// Macro-only seal for traits implemented by `blubber-derive` in downstream crates.
#[doc(hidden)]
pub mod __private {
    /// Sealed marker implemented only by built-ins and `blubber-derive` macros.
    #[diagnostic::on_unimplemented(
        message = "`{Self}` cannot manually implement sealed Blubber traits",
        label = "sealed trait; annotate with `#[blubber::account]`, `#[blubber::record]`, `#[blubber::record(fixed)]`, or `#[blubber::newtype(repr = T)]`"
    )]
    pub trait MacroSealed {}
}

/// Marker for unconstrained fixed types whose every bit pattern is valid (`read_exact -> T`).
#[derive(Copy, Clone, Debug)]
pub struct Pod;

/// Marker for constrained fixed types whose bytes require validation (`read_exact -> Result<T>`).
#[derive(Copy, Clone, Debug)]
pub struct Constrained;

impl private::Sealed for Pod {}
impl private::Sealed for Constrained {}

/// Sealed type-level dispatch selecting `T` (`Pod`) or `Result<T>` (`Constrained`).
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a valid Blubber fixed read mode",
    label = "expected `blubber::Pod` or `blubber::Constrained`"
)]
pub trait ReadMode: private::Sealed + 'static {
    /// `true` for [`Pod`] (every bit pattern is valid), `false` for [`Constrained`].
    const IS_POD: bool;
    /// Return type of a fixed read: `T` for `Pod`, `Result<T>` for `Constrained`.
    type Out<T>;
    /// Lifts a value into this mode (`val` or `Ok(val)`).
    fn lift<T>(val: T) -> Self::Out<T>;
    /// Converts a mode output into a [`Result`].
    fn into_result<T>(out: Self::Out<T>) -> Result<T>;
    /// Rebases any error offset by `base` (no-op for `Pod`).
    fn rebase<T>(out: Self::Out<T>, base: u32) -> Self::Out<T>;
    /// Builds `[T; N]` element-by-element under this mode with zero `unsafe`.
    fn try_array_from_fn<T: Copy, const N: usize>(
        f: impl FnMut(usize) -> Self::Out<T>,
    ) -> Self::Out<[T; N]>;
}

macro_rules! impl_read_modes {
    ($($m:ty => ($is_pod:expr, $out:ty), |$v:ident| $lift:expr, |$o:ident| $res:expr, |$ro:ident, $b:ident| $reb:expr, |$f:ident| $arr:expr;)*) => {$(
        impl ReadMode for $m {
            const IS_POD: bool = $is_pod;
            type Out<T> = $out;
            #[inline(always)] fn lift<T>($v: T) -> Self::Out<T> { $lift }
            #[inline(always)] fn into_result<T>($o: Self::Out<T>) -> Result<T> { $res }
            #[inline(always)] fn rebase<T>($ro: Self::Out<T>, $b: u32) -> Self::Out<T> { $reb }
            #[inline(always)] fn try_array_from_fn<T: Copy, const N: usize>($f: impl FnMut(usize) -> Self::Out<T>) -> Self::Out<[T; N]> { $arr }
        }
    )*};
}
impl_read_modes! {
    Pod => (true, T), |v| v, |o| Ok(o), |o, _b| o, |f| core::array::from_fn(f);
    Constrained => (false, Result<T>), |v| Ok(v), |o| o, |o, b| o.map_err(|e| e.rebase(b)), |f| {
        let mut f = f;
        if N == 0 { return Err(Error::new(K::InvalidSchema, Error::NO_OFFSET)); }
        let mut out = [f(0)?; N];
        for (i, slot) in out.iter_mut().enumerate().skip(1) { *slot = f(i)?; }
        Ok(out)
    };
}

/// Type-level mode monoid: `Pod + Pod = Pod`, anything else = `Constrained`.
#[diagnostic::on_unimplemented(
    message = "cannot combine fixed read modes `{Self}` and `{Rhs}`",
    label = "both field modes must be `Pod` or `Constrained`"
)]
pub trait Combine<Rhs: ReadMode>: ReadMode {
    /// Resulting combined read mode.
    type Out: ReadMode;
    /// Combines two lazy field reads under the resulting mode.
    fn combine_with<A, B, R>(
        fa: impl FnOnce() -> <Self as ReadMode>::Out<A>,
        fb: impl FnOnce() -> <Rhs as ReadMode>::Out<B>,
        f: impl FnOnce(A, B) -> R,
    ) -> <<Self as Combine<Rhs>>::Out as ReadMode>::Out<R>;
}

macro_rules! impl_combine {
    ($($l:ty, $r:ty => $o:ty: ($ta:ty, $tb:ty) -> $tr:ty = |$a:ident, $b:ident, $f:ident| $body:expr;)*) => {$(
        impl Combine<$r> for $l {
            type Out = $o;
            #[inline(always)] fn combine_with<A, B, R>($a: impl FnOnce() -> $ta, $b: impl FnOnce() -> $tb, $f: impl FnOnce(A, B) -> R) -> $tr { $body }
        }
    )*};
}
impl_combine! {
    Pod, Pod => Pod: (A, B) -> R = |a, b, f| f(a(), b());
    Pod, Constrained => Constrained: (A, Result<B>) -> Result<R> = |a, b, f| Ok(f(a(), b()?));
    Constrained, Pod => Constrained: (Result<A>, B) -> Result<R> = |a, b, f| Ok(f(a()?, b()));
    Constrained, Constrained => Constrained: (Result<A>, Result<B>) -> Result<R> = |a, b, f| Ok(f(a()?, b()?));
}

/// Return type of reading a [`Fixed`] field `T`: `T` for `Pod`, `Result<T>` for `Constrained`.
pub type FixedOut<T> = <<T as Fixed>::Mode as ReadMode>::Out<T>;

/// Resulting [`ReadMode`] from combining modes `A` and `B`.
pub type CombinedMode<A, B> = <A as Combine<B>>::Out;

/// Sealed trait for fixed-width Blubber wire types.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a fixed-width Blubber type (`Fixed`)",
    label = "cannot be used as a field of `#[blubber::record(fixed)]` or fixed array `[T; N]`",
    note = "annotate custom fixed structs/enums with `#[blubber::record(fixed)]` or wrap primitives with `#[blubber::newtype(repr = T)]`"
)]
pub trait Fixed: __private::MacroSealed + Copy + 'static {
    /// Exact serialized byte width (strictly positive).
    const SIZE: u32;
    /// `Pod` (infallible read `-> Self`) or `Constrained` (fallible read `-> Result<Self>`).
    type Mode: ReadMode;
    /// Canonical account identity wire descriptor for this fixed type.
    const WIRE_DESCRIPTOR: &'static W;

    /// Reads from an exact-length slice (`bytes.len() == Self::SIZE as usize`).
    fn read_exact(bytes: &[u8]) -> FixedOut<Self>;
    /// Always-fallible decode with exact length and domain validation.
    #[inline(always)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        check_exact_len(bytes, Self::SIZE as usize)?;
        Self::Mode::into_result(Self::read_exact(bytes))
    }
    /// Encodes into an exact-length destination slice (`dst.len() == Self::SIZE as usize`).
    fn encode_into(self, dst: &mut [u8]);
}

/// Sealed marker trait for unconstrained POD fixed types whose every bit pattern is valid.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an unconstrained POD fixed type (`PodFixed`)",
    label = "reading `{Self}` requires validation (`Mode = Constrained`), so it cannot be read infallibly",
    note = "`PodFixed` is automatically implemented for all `Fixed` types whose `Mode = Pod`"
)]
pub trait PodFixed: Fixed<Mode = Pod> {
    /// Truly infallible decode from an exact-length slice (`bytes.len() == Self::SIZE as usize`).
    fn from_exact_bytes(bytes: &[u8]) -> Self;
}

impl<T: Fixed<Mode = Pod>> PodFixed for T {
    #[inline(always)]
    fn from_exact_bytes(bytes: &[u8]) -> Self {
        <Self as Fixed>::read_exact(bytes)
    }
}

/// Sealed trait for canonical map/set keys (both fixed-width keys and variable `Str` keys).
#[doc(alias = "MapKey")]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a valid Blubber map/set key (`Key`)",
    label = "supported keys are integers, `bool`, `Address`, `[T; N]` of `FixedKey`, `Str`, and `#[blubber::newtype]` wrappers"
)]
pub trait Key: __private::MacroSealed + 'static {
    /// Exact canonical key byte width for fixed keys, or `None` for variable keys (`Str`).
    const FIXED_SIZE: Option<u32>;
    /// Whether canonical key bytes are UTF-8 (`true` for `Str`, `false` otherwise).
    const IS_UTF8: bool;
    /// Canonical account identity wire descriptor for this key type.
    const WIRE_DESCRIPTOR: &'static W;
    /// Borrowed input representation used for lookup/insert (`Self` for fixed keys, `&'a str` for `Str`).
    type KeyRef<'a>;
    /// Borrowed decoded key returned by map/set readers (`Self` for fixed keys, `&'a str` for `Str`).
    type Borrow<'a>: Copy;

    /// Returns the exact canonical byte length required to encode `key`.
    fn encoded_key_len(key: Self::KeyRef<'_>) -> Result<u32>;
    /// Encodes `key` in canonical wire order into `dst`.
    fn encode_key_into(key: Self::KeyRef<'_>, dst: &mut [u8]) -> Result<()>;
    /// Borrows canonical wire key bytes directly when no encoding buffer is needed.
    #[inline(always)]
    fn as_wire_key_bytes<'a>(_key: &'a Self::KeyRef<'_>) -> Option<&'a [u8]> {
        None
    }
    /// Validates canonical key bytes (exact length for fixed keys and domain checks).
    fn validate_key(bytes: &[u8]) -> Result<()>;
    /// Decodes canonical key bytes into `Self::Borrow<'a>`.
    fn decode_key<'a>(bytes: &'a [u8]) -> Result<Self::Borrow<'a>>;
}

/// Alias for [`Key`] (sealed map/set key trait supporting fixed keys and `Str`).
pub use self::Key as MapKey;

/// Sealed trait for fixed-width canonical map/set keys (`FlatMap`, `FlatSet`, and fixed `PagedMap`/`PagedSet`).
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a fixed-width Blubber map/set key (`FixedKey`)",
    label = "`FlatMap` and `FlatSet` require a fixed-width key; use `PagedMap`/`PagedSet` for `Str` keys"
)]
pub trait FixedKey: Key + Fixed + Ord {
    /// Encodes `self` in canonical order into an exact-length destination slice (`dst.len() == Self::SIZE as usize`).
    fn encode_key(self, dst: &mut [u8]);
    /// Borrows canonical key bytes directly when native layout already matches canonical key order.
    #[inline(always)]
    fn as_key_bytes(&self) -> Option<&[u8]> {
        None
    }
    /// Decodes an exact canonical key slice into `Self`.
    fn decode_fixed_key(bytes: &[u8]) -> Result<Self>;
}

#[cold]
#[inline(never)]
pub(crate) fn exact_len_error(actual: usize, expected: usize) -> Error {
    let (k, o) = if actual < expected {
        (K::Truncated, actual)
    } else {
        (K::InvalidBoundary, expected)
    };
    Error::new(k, u32::try_from(o).unwrap_or(Error::NO_OFFSET))
}

#[inline(always)]
pub(crate) fn check_exact_len(bytes: &[u8], expected: usize) -> Result<()> {
    if bytes.len() == expected {
        Ok(())
    } else {
        Err(exact_len_error(bytes.len(), expected))
    }
}

macro_rules! impl_key_bridge {
    ([$($gen:tt)*] $ty:ty, $size:expr, $val:expr) => {
        impl<$($gen)*> Key for $ty {
            const FIXED_SIZE: Option<u32> = Some($size);
            const IS_UTF8: bool = false;
            const WIRE_DESCRIPTOR: &'static W = <$ty as Fixed>::WIRE_DESCRIPTOR;
            type KeyRef<'a> = $ty;
            type Borrow<'a> = $ty;
            #[inline(always)] fn encoded_key_len(_: $ty) -> Result<u32> { Ok($size) }
            #[inline(always)] fn encode_key_into(k: $ty, d: &mut [u8]) -> Result<()> { check_exact_len(d, $size as usize)?; k.encode_key(d); Ok(()) }
            #[inline(always)] fn as_wire_key_bytes<'a>(k: &'a Self::KeyRef<'_>) -> Option<&'a [u8]> { k.as_key_bytes() }
            #[inline(always)] fn validate_key(b: &[u8]) -> Result<()> { ($val)(b) }
            #[inline(always)] fn decode_key(b: &[u8]) -> Result<$ty> { Self::decode_fixed_key(b) }
        }
    };
}

macro_rules! impl_fixed_leaf {
    ($ty:ty, $sz:literal, $mode:ty, $desc:expr, $rd:expr, $en:expr) => {
        impl __private::MacroSealed for $ty {}
        impl Fixed for $ty {
            const SIZE: u32 = $sz;
            type Mode = $mode;
            const WIRE_DESCRIPTOR: &'static W = &$desc;
            #[inline(always)]
            fn read_exact(b: &[u8]) -> FixedOut<$ty> {
                ($rd)(b)
            }
            #[inline(always)]
            fn encode_into(self, d: &mut [u8]) {
                ($en)(self, d);
            }
        }
    };
}

#[inline(always)]
fn read_arr<const N: usize>(b: &[u8]) -> [u8; N] {
    debug_assert!(b.len() >= N);
    match b.first_chunk::<N>() {
        Some(a) => *a,
        None => [0u8; N],
    }
}

macro_rules! impl_int {
    ($($ty:ty => ($sz:literal, $desc:expr, $m:literal)),* $(,)?) => {$(
        impl_fixed_leaf!($ty, $sz, Pod, $desc, |b: &[u8]| <$ty>::from_le_bytes(read_arr::<$sz>(b)), |v: $ty, d: &mut [u8]| d[..$sz].copy_from_slice(&v.to_le_bytes()));
        impl_key_bridge!([] $ty, $sz, |b: &[u8]| check_exact_len(b, $sz));
        impl FixedKey for $ty {
            #[inline(always)] fn encode_key(self, d: &mut [u8]) { let mut be = self.to_be_bytes(); be[0] ^= $m; d[..$sz].copy_from_slice(&be); }
            #[inline(always)] fn decode_fixed_key(b: &[u8]) -> Result<$ty> {
                check_exact_len(b, $sz)?;
                let mut a = read_arr::<$sz>(b);
                a[0] ^= $m;
                Ok(<$ty>::from_be_bytes(a))
            }
        }
    )*};
}
impl_int!(
    u8 => (1, W::Unsigned(1), 0x00), u16 => (2, W::Unsigned(2), 0x00), u32 => (4, W::Unsigned(4), 0x00),
    u64 => (8, W::Unsigned(8), 0x00), u128 => (16, W::Unsigned(16), 0x00), i8 => (1, W::Signed(1), 0x80),
    i16 => (2, W::Signed(2), 0x80), i32 => (4, W::Signed(4), 0x80), i64 => (8, W::Signed(8), 0x80),
    i128 => (16, W::Signed(16), 0x80),
);

macro_rules! impl_scalar_key {
    ($($ty:ty, $sz:literal, $mode:ty, $desc:expr, $rd:expr, $en:expr, $vl:expr, |$ks:ident| $kb:expr;)*) => {$(
        impl_fixed_leaf!($ty, $sz, $mode, $desc, $rd, $en);
        impl_key_bridge!([] $ty, $sz, $vl);
        impl FixedKey for $ty {
            #[inline(always)] fn encode_key(self, d: &mut [u8]) { ($en)(self, d); }
            #[inline(always)] fn as_key_bytes(&self) -> Option<&[u8]> { let $ks = self; $kb }
            #[inline(always)] fn decode_fixed_key(b: &[u8]) -> Result<$ty> { Self::decode(b) }
        }
    )*};
}
impl_scalar_key! {
    bool, 1, Constrained, W::Bool,
        |b: &[u8]| match b[0] { 0 => Ok(false), 1 => Ok(true), _ => Err(Error::new(K::InvalidBool, 0)) },
        |v: bool, d: &mut [u8]| { d[0] = u8::from(v); }, |b: &[u8]| bool::decode(b).map(|_| ()), |_v| None;
    Address, 32, Pod, W::Address,
        |b: &[u8]| Address::new_from_array(read_arr::<32>(b)),
        |v: Address, d: &mut [u8]| d[..32].copy_from_slice(v.as_array()), |b: &[u8]| check_exact_len(b, 32), |v| Some(v.as_array().as_slice());
}

macro_rules! impl_float {
    ($($ty:ty => ($bits:ty, $sz:literal, $nan:ident, $desc:expr)),* $(,)?) => {$(
        impl_fixed_leaf!($ty, $sz, Constrained, $desc,
            |b: &[u8]| { let bits = <$bits>::from_exact_bytes(b); let v = <$ty>::from_bits(bits); if v.is_nan() && bits != $nan { Err(Error::new(K::InvalidFloat, 0)) } else { Ok(v) } },
            |v: $ty, d: &mut [u8]| (if v.is_nan() { $nan } else { v.to_bits() }).encode_into(d));
    )*};
}
impl_float!(f32 => (u32, 4, CANONICAL_F32_NAN_BITS, W::F32), f64 => (u64, 8, CANONICAL_F64_NAN_BITS, W::F64));

const fn checked_size(a: u32, b: u32, mul: bool, msg: &str) -> u32 {
    assert!(a > 0 && b > 0, "fixed width must be positive");
    match if mul {
        a.checked_mul(b)
    } else {
        a.checked_add(b)
    } {
        Some(t) => t,
        None => panic!("{}", msg),
    }
}

/// Fixed-width optional wrapper (`1 + T::SIZE` bytes, zero-padded on `None`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FixedOption<T: Fixed>(pub Option<T>);

macro_rules! impl_fixed_option_aux {
    ($($T:ident),*) => {$(
        impl<$T: Fixed> FixedOption<$T> {
            /// Wraps a present value.
            pub const fn some(value: $T) -> Self { Self(Some(value)) }
            /// Creates an absent fixed optional.
            pub const fn none() -> Self { Self(None) }
            /// Unwraps the inner [`Option<T>`].
            pub const fn into_inner(self) -> Option<$T> { self.0 }
        }
        impl<$T: Fixed> Default for FixedOption<$T> { fn default() -> Self { Self(None) } }
        impl<$T: Fixed> From<Option<$T>> for FixedOption<$T> { fn from(v: Option<$T>) -> Self { Self(v) } }
        impl<$T: Fixed> From<FixedOption<$T>> for Option<$T> { fn from(v: FixedOption<$T>) -> Self { v.0 } }
    )*};
}
impl_fixed_option_aux!(T);

impl<T: Fixed> __private::MacroSealed for FixedOption<T> {}
impl<T: Fixed> Fixed for FixedOption<T> {
    const SIZE: u32 = checked_size(1, T::SIZE, false, "FixedOption byte width overflows u32");
    type Mode = Constrained;
    const WIRE_DESCRIPTOR: &'static W = &W::Option {
        rule: OptionRule::Fixed,
        child: T::WIRE_DESCRIPTOR,
    };
    #[inline(always)]
    fn read_exact(bytes: &[u8]) -> Result<Self> {
        let p = &bytes[1..1 + T::SIZE as usize];
        match bytes[0] {
            0 => blubber_core::check_zero_padding(p).map(|()| Self(None)),
            1 => T::decode(p).map(|v| Self(Some(v))),
            _ => return Err(Error::new(K::InvalidTag, 0)),
        }
        .map_err(|e| e.rebase(1))
    }
    #[inline(always)]
    fn encode_into(self, dst: &mut [u8]) {
        let (tag, rest) = dst.split_at_mut(1);
        let p = &mut rest[..T::SIZE as usize];
        tag[0] = u8::from(self.0.is_some());
        match self.0 {
            None => p.fill(0),
            Some(v) => v.encode_into(p),
        }
    }
}

impl<T: Fixed, const N: usize> __private::MacroSealed for [T; N] {}
impl<T: Fixed, const N: usize> Fixed for [T; N] {
    const SIZE: u32 = {
        assert!(N >= 1 && N <= u32::MAX as usize, "invalid array len");
        checked_size(T::SIZE, N as u32, true, "array width overflows u32")
    };
    type Mode = T::Mode;
    const WIRE_DESCRIPTOR: &'static W = &W::Array {
        len: {
            let _ = Self::SIZE;
            N as u32
        },
        elem: T::WIRE_DESCRIPTOR,
    };
    #[inline(always)]
    fn read_exact(bytes: &[u8]) -> <T::Mode as ReadMode>::Out<[T; N]> {
        let (_, s) = (Self::SIZE, T::SIZE as usize);
        T::Mode::try_array_from_fn(|i| {
            T::Mode::rebase(T::read_exact(&bytes[i * s..][..s]), (i * s) as u32)
        })
    }
    #[inline(always)]
    fn encode_into(self, dst: &mut [u8]) {
        let (_, s) = (Self::SIZE, T::SIZE as usize);
        for (i, v) in self.into_iter().enumerate() {
            v.encode_into(&mut dst[i * s..(i + 1) * s]);
        }
    }
}

impl_key_bridge!([T: FixedKey, const N: usize] [T; N], <Self as Fixed>::SIZE, |b: &[u8]| {
    check_exact_len(b, Self::SIZE as usize)?;
    let s = T::SIZE as usize;
    for i in 0..N { T::validate_key(&b[i * s..(i + 1) * s]).map_err(|e| e.rebase((i * s) as u32))?; }
    Ok(())
});

impl<T: FixedKey, const N: usize> FixedKey for [T; N] {
    #[inline(always)]
    fn encode_key(self, dst: &mut [u8]) {
        let (_, s) = (Self::SIZE, T::SIZE as usize);
        for (i, v) in self.into_iter().enumerate() {
            v.encode_key(&mut dst[i * s..(i + 1) * s]);
        }
    }
    #[inline(always)]
    fn decode_fixed_key(bytes: &[u8]) -> Result<[T; N]> {
        check_exact_len(bytes, Self::SIZE as usize)?;
        let s = T::SIZE as usize;
        Constrained::try_array_from_fn(|i| {
            T::decode_fixed_key(&bytes[i * s..][..s]).map_err(|e| e.rebase((i * s) as u32))
        })
    }
}

/// Zero-overhead borrowed reader over a pre-bounded fixed prefix slice.
#[derive(Copy, Clone, Debug)]
pub struct FixedBuf<'a> {
    bytes: &'a [u8],
    base: usize,
}

impl<'a> FixedBuf<'a> {
    /// Creates a fixed prefix reader anchored at byte offset `base` inside `bytes`.
    #[inline(always)]
    pub const fn new(bytes: &'a [u8], base: usize) -> Self {
        Self { bytes, base }
    }
    /// Reads a [`Fixed`] field at relative byte offset `offset`.
    #[inline(always)]
    pub fn read_fixed<T: Fixed>(&self, offset: u32) -> FixedOut<T> {
        let start = self.base + offset as usize;
        T::read_exact(&self.bytes[start..start + T::SIZE as usize])
    }
    /// Reads a [`Fixed`] field at compile-time constant relative byte offset `OFFSET`.
    #[inline(always)]
    pub fn read_fixed_at<T: Fixed, const OFFSET: u32>(&self) -> FixedOut<T> {
        self.read_fixed::<T>(OFFSET)
    }
}
