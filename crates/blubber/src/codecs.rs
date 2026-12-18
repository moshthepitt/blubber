//! Explicit fixed-value codecs, independent of native layout and SDK types.

use crate::{Error, ErrorKind, Result};
use blubber_core::{KeyDomain, KeyLayout};

/// A copied value with a positive, byte-aligned, fixed-width wire encoding.
///
/// Implementations must accept exactly [`Self::SIZE`] bytes, validate every bit
/// domain, and write every encoded byte. Native padding never enters the wire.
/// Built-ins use little-endian integers; map keys have a separate encoding.
/// The `derive` feature also exports a derive macro with this name:
///
/// ```
/// # #[cfg(feature = "derive")] {
/// use blubber::Fixed;
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, Fixed)]
/// struct Limits { enabled: bool, limit: u16 }
/// let value = Limits { enabled: true, limit: 100 };
/// assert_eq!(Limits::SIZE, 3);
/// let mut bytes = [0u8; 3];
/// value.encode_into(&mut bytes);
/// assert_eq!(bytes, [1, 100, 0]);
/// assert_eq!(Limits::decode(&bytes), Ok(value));
/// # }
/// ```
pub trait Fixed: Sized + Copy + 'static {
    /// Selects the exact fixed encoder contract, including every nested field.
    ///
    /// A handwritten true value is a trusted implementer contract, in the same
    /// class as derive projection glue: pure deterministic measurement, exact
    /// encoding into the measured destination, schema-valid output and replay.
    /// It is not a proof about that implementation. A violation may cause
    /// errors or wrong data in that program's own accounts, never undefined
    /// behavior: all library paths remain safe Rust.
    /// Encoded widths and domains agree with Schema metadata. Built-ins are
    /// true; fixed derives AND all child markers. Default false stays checked.
    #[doc(hidden)]
    const __ENCODER_AUDITED: bool = false;
    /// Exact encoded width, in bytes.
    const SIZE: u32;

    /// Whether every `Self::SIZE`-byte sequence is a valid wire value for `Self`.
    ///
    /// Trusted implementer contract: setting `UNCONSTRAINED = true` guarantees
    /// that [`Self::decode`] never returns `Err` for any slice of length
    /// `Self::SIZE` (infallible fixed-prefix getters rely on this contract).
    /// True for integers, `Address`, `[T; N]` of unconstrained elements, and
    /// derived fixed structs whose fields are all unconstrained. False for `bool`,
    /// `f32`, `f64`, `FixedOption`, fixed enums, and custom implementations by default.
    const UNCONSTRAINED: bool = false;

    /// Decodes an exact region, rejecting short, trailing, or invalid bytes.
    ///
    /// Short regions return `Truncated` at their end; trailing bytes return
    /// `InvalidBoundary` at the expected end. Invalid scalar bools fault at zero;
    /// derived structs rebase field faults to their packed wire positions.
    fn decode(bytes: &[u8]) -> Result<Self>;

    /// Decodes an exact fixed-walk loan, with the same checked result as `decode`.
    #[doc(hidden)]
    #[inline(always)]
    fn __decode_region(bytes: &[u8]) -> Result<Self> {
        Self::decode(bytes)
    }

    /// Encodes the complete value directly into an exact `Self::SIZE`-byte slice
    /// without native padding or allocation.
    ///
    /// # Panics
    ///
    /// Panics if `destination.len() != Self::SIZE as usize`.
    fn encode_into(self, destination: &mut [u8]);
}

/// A fixed key whose canonical byte order agrees with its Rust total order.
///
/// Integers use big-endian bytes, with the sign bit flipped for signed keys.
/// Raw arrays and [`Address`](crate::Address) retain their bytes. Fixed structs are not keys.
pub trait MapKey: Fixed + Ord {
    /// Selects the canonical key encoder contract for the complete key graph.
    ///
    /// A handwritten true value is a trusted implementer contract, in the same
    /// class as derive projection glue: pure deterministic measurement, exact
    /// encoding into the measured destination, schema-valid output and replay.
    /// It is not a proof about that implementation. A violation may cause
    /// errors or wrong data in that program's own accounts, never
    /// undefined behavior: all library paths remain safe Rust.
    /// Key bytes also have exact width, canonical domains and injective order
    /// agreement. Built-ins are true; default false keeps containing maps checked.
    #[doc(hidden)]
    const __KEY_ENCODER_AUDITED: bool = false;
    /// Permits replay of pure deterministic Rust key ordering comparisons.
    ///
    /// A handwritten true value is a trusted implementer contract, in the same
    /// class as derive projection glue: pure deterministic measurement, exact
    /// encoding into the measured destination, schema-valid output and replay.
    /// It is not a proof about that implementation. A violation may cause
    /// errors or wrong data in that program's own accounts, never
    /// undefined behavior: all library paths remain safe Rust.
    /// `Ord` must agree with canonical key bytes. Built-ins are true; default
    /// false propagates to containing maps before any new key hook runs.
    #[doc(hidden)]
    const __ORDER_REUSABLE: bool = false;
    /// Stable key codec contract for automatic account identities.
    ///
    /// Handwritten keys must supply a `WireKey` with an explicit codec namespace
    /// and epoch. The default rejects automatic account identity generation.
    const KEY_DESCRIPTOR: Option<crate::identity::WireKey> = None;
    /// Width and canonical byte domain used by the core map validator.
    const KEY_LAYOUT: KeyLayout;
    /// Whether this key type represents a Solana [`Address`](crate::Address) for off-chain schema export.
    #[cfg(not(target_os = "solana"))]
    const KEY_IS_ADDRESS: bool = false;
    /// Owned canonical key bytes, produced without allocating.
    type KeyBytes: AsRef<[u8]>;

    /// Encodes a key so lexicographic comparison agrees with [`Ord`].
    fn encode_key(self) -> Self::KeyBytes;

    /// Borrows canonical key bytes directly without copying when the native
    /// representation already matches the canonical big-endian wire encoding.
    #[inline(always)]
    fn as_key_bytes(&self) -> Option<&[u8]> {
        None
    }

    /// Decodes an exact canonical key region, with [`Fixed::decode`] errors.
    fn decode_key(bytes: &[u8]) -> Result<Self>;
}

/// Canonical key bytes, borrowing inline when the native representation already
/// matches the wire encoding and otherwise holding the encoded byte array.
pub(crate) enum KeyBytes<'a, K: MapKey> {
    Borrowed(&'a [u8]),
    Owned(K::KeyBytes),
}

impl<'a, K: MapKey> KeyBytes<'a, K> {
    #[inline(always)]
    pub(crate) fn encode(key: &'a K) -> Self {
        match key.as_key_bytes() {
            Some(bytes) => Self::Borrowed(bytes),
            None => Self::Owned(key.encode_key()),
        }
    }

    #[inline(always)]
    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            Self::Borrowed(bytes) => bytes,
            Self::Owned(bytes) => bytes.as_ref(),
        }
    }
}

/// Returns whether every byte sequence of length `K::SIZE` is a valid canonical key
/// produced by an audited key encoder (excludes `bool` and custom unaudited keys).
#[inline(always)]
pub(crate) const fn is_unrestricted_key<K: MapKey>() -> bool {
    K::__KEY_ENCODER_AUDITED && !matches!(K::KEY_LAYOUT.domain, KeyDomain::Bool)
}

#[cold]
#[inline(never)]
#[doc(hidden)]
pub fn exact_array_error(len: usize, expected: usize) -> Error {
    let (kind, offset) = if len < expected {
        (ErrorKind::Truncated, len)
    } else {
        (ErrorKind::InvalidBoundary, expected)
    };
    Error::new(kind, u32::try_from(offset).unwrap_or(Error::NO_OFFSET))
}

#[inline(always)]
fn exact_array<const N: usize>(bytes: &[u8]) -> Result<[u8; N]> {
    match bytes.try_into() {
        Ok(array) => Ok(array),
        Err(_) => Err(exact_array_error(bytes.len(), N)),
    }
}

macro_rules! integer {
    ($unsigned:ty, $signed:ty, $size:literal) => {
        impl Fixed for $unsigned {
            const __ENCODER_AUDITED: bool = true;
            const SIZE: u32 = $size;
            const UNCONSTRAINED: bool = true;

            #[inline(always)]
            fn decode(bytes: &[u8]) -> Result<Self> {
                Ok(Self::from_le_bytes(exact_array(bytes)?))
            }

            #[inline(always)]
            fn encode_into(self, destination: &mut [u8]) {
                destination.copy_from_slice(&self.to_le_bytes());
            }
        }

        impl MapKey for $unsigned {
            const __KEY_ENCODER_AUDITED: bool = true;
            const __ORDER_REUSABLE: bool = true;
            const KEY_DESCRIPTOR: Option<crate::identity::WireKey> =
                Some(crate::identity::WireKey {
                    layout: Self::KEY_LAYOUT,
                    codec: None,
                });
            const KEY_LAYOUT: KeyLayout = KeyLayout {
                width: Self::SIZE,
                domain: KeyDomain::Unsigned,
            };
            type KeyBytes = [u8; $size];

            #[inline(always)]
            fn encode_key(self) -> Self::KeyBytes {
                self.to_be_bytes()
            }

            #[inline(always)]
            fn decode_key(bytes: &[u8]) -> Result<Self> {
                Ok(Self::from_be_bytes(exact_array(bytes)?))
            }
        }

        impl Fixed for $signed {
            const __ENCODER_AUDITED: bool = true;
            const SIZE: u32 = $size;
            const UNCONSTRAINED: bool = true;

            #[inline(always)]
            fn decode(bytes: &[u8]) -> Result<Self> {
                Ok(Self::from_le_bytes(exact_array(bytes)?))
            }

            #[inline(always)]
            fn encode_into(self, destination: &mut [u8]) {
                destination.copy_from_slice(&self.to_le_bytes());
            }
        }

        impl MapKey for $signed {
            const __KEY_ENCODER_AUDITED: bool = true;
            const __ORDER_REUSABLE: bool = true;
            const KEY_DESCRIPTOR: Option<crate::identity::WireKey> =
                Some(crate::identity::WireKey {
                    layout: Self::KEY_LAYOUT,
                    codec: None,
                });
            const KEY_LAYOUT: KeyLayout = KeyLayout {
                width: Self::SIZE,
                domain: KeyDomain::Signed,
            };
            type KeyBytes = [u8; $size];

            #[inline(always)]
            fn encode_key(self) -> Self::KeyBytes {
                let mut bytes = self.to_be_bytes();
                bytes[0] ^= 0x80;
                bytes
            }

            #[inline(always)]
            fn decode_key(bytes: &[u8]) -> Result<Self> {
                let mut bytes = exact_array::<$size>(bytes)?;
                bytes[0] ^= 0x80;
                Ok(Self::from_be_bytes(bytes))
            }
        }
    };
}

integer!(u8, i8, 1);
integer!(u16, i16, 2);
integer!(u32, i32, 4);
integer!(u64, i64, 8);
integer!(u128, i128, 16);

impl Fixed for bool {
    const __ENCODER_AUDITED: bool = true;
    const SIZE: u32 = 1;

    #[inline(always)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        match exact_array::<1>(bytes)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::new(ErrorKind::InvalidBool, 0)),
        }
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        destination.copy_from_slice(&[u8::from(self)]);
    }
}

impl MapKey for bool {
    const __KEY_ENCODER_AUDITED: bool = true;
    const __ORDER_REUSABLE: bool = true;
    const KEY_DESCRIPTOR: Option<crate::identity::WireKey> = Some(crate::identity::WireKey {
        layout: Self::KEY_LAYOUT,
        codec: None,
    });
    const KEY_LAYOUT: KeyLayout = KeyLayout {
        width: Self::SIZE,
        domain: KeyDomain::Bool,
    };
    type KeyBytes = [u8; 1];

    #[inline(always)]
    fn encode_key(self) -> Self::KeyBytes {
        [u8::from(self)]
    }

    #[inline(always)]
    fn decode_key(bytes: &[u8]) -> Result<Self> {
        Self::decode(bytes)
    }
}

impl<T: Fixed, const N: usize> Fixed for [T; N] {
    const __ENCODER_AUDITED: bool = T::__ENCODER_AUDITED;
    const SIZE: u32 = {
        assert!(N > 0, "fixed arrays must have positive length");
        assert!(T::SIZE > 0, "fixed array element must have positive width");
        assert!(N <= u32::MAX as usize, "fixed array length exceeds u32");
        match (N as u32).checked_mul(T::SIZE) {
            Some(size) => size,
            None => panic!("fixed array width exceeds u32"),
        }
    };
    const UNCONSTRAINED: bool = T::UNCONSTRAINED;

    #[inline(always)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        let total = Self::SIZE as usize;
        if bytes.len() != total {
            return Err(exact_array_error(bytes.len(), total));
        }
        let elem = T::SIZE as usize;
        let first = T::decode(&bytes[..elem])?;
        let mut out = [first; N];
        for (i, slot) in out.iter_mut().enumerate().skip(1) {
            let off = i * elem;
            *slot = T::decode(&bytes[off..off + elem]).map_err(|e| e.rebase(off as u32))?;
        }
        Ok(out)
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        let total = Self::SIZE as usize;
        assert!(
            destination.len() == total,
            "fixed array destination length mismatch"
        );
        let elem = T::SIZE as usize;
        for (item, chunk) in self.into_iter().zip(destination.chunks_exact_mut(elem)) {
            item.encode_into(chunk);
        }
    }
}

impl<const N: usize> MapKey for [u8; N] {
    const __KEY_ENCODER_AUDITED: bool = true;
    const __ORDER_REUSABLE: bool = true;
    const KEY_DESCRIPTOR: Option<crate::identity::WireKey> = Some(crate::identity::WireKey {
        layout: Self::KEY_LAYOUT,
        codec: None,
    });
    const KEY_LAYOUT: KeyLayout = KeyLayout {
        width: Self::SIZE,
        domain: KeyDomain::Raw,
    };
    type KeyBytes = Self;

    #[inline(always)]
    fn encode_key(self) -> Self::KeyBytes {
        let _ = Self::SIZE;
        self
    }

    #[inline(always)]
    fn as_key_bytes(&self) -> Option<&[u8]> {
        let _ = Self::SIZE;
        Some(self.as_slice())
    }

    #[inline(always)]
    fn decode_key(bytes: &[u8]) -> Result<Self> {
        Self::decode(bytes)
    }
}

impl Fixed for crate::Address {
    const __ENCODER_AUDITED: bool = true;
    const SIZE: u32 = <[u8; 32] as Fixed>::SIZE;
    const UNCONSTRAINED: bool = true;

    #[inline(always)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        match bytes.try_into() {
            Ok(array) => Ok(Self::new_from_array(array)),
            Err(_) => Err(exact_array_error(bytes.len(), 32)),
        }
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        destination.copy_from_slice(self.as_array());
    }
}

impl MapKey for crate::Address {
    const __KEY_ENCODER_AUDITED: bool = true;
    const __ORDER_REUSABLE: bool = true;
    const KEY_DESCRIPTOR: Option<crate::identity::WireKey> = Some(crate::identity::WireKey {
        layout: Self::KEY_LAYOUT,
        codec: None,
    });
    const KEY_LAYOUT: KeyLayout = <[u8; 32] as MapKey>::KEY_LAYOUT;
    #[cfg(not(target_os = "solana"))]
    const KEY_IS_ADDRESS: bool = true;
    type KeyBytes = [u8; 32];

    #[inline(always)]
    fn encode_key(self) -> Self::KeyBytes {
        *self.as_array()
    }

    #[inline(always)]
    fn as_key_bytes(&self) -> Option<&[u8]> {
        Some(self.as_array().as_slice())
    }

    #[inline(always)]
    fn decode_key(bytes: &[u8]) -> Result<Self> {
        Self::decode(bytes)
    }
}

impl Fixed for f32 {
    const __ENCODER_AUDITED: bool = true;
    const SIZE: u32 = 4;

    #[inline(always)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        let exact = exact_array::<4>(bytes)?;
        if !blubber_core::is_valid_f32_bytes(&exact) {
            return Err(Error::new(ErrorKind::InvalidFloat, 0));
        }
        Ok(f32::from_le_bytes(exact))
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        let raw = self.to_bits();
        let bits = if (raw & 0x7fff_ffff) > 0x7f80_0000 {
            0x7fc0_0000
        } else {
            raw
        };
        destination.copy_from_slice(&bits.to_le_bytes());
    }
}

impl Fixed for f64 {
    const __ENCODER_AUDITED: bool = true;
    const SIZE: u32 = 8;

    #[inline(always)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        let exact = exact_array::<8>(bytes)?;
        if !blubber_core::is_valid_f64_bytes(&exact) {
            return Err(Error::new(ErrorKind::InvalidFloat, 0));
        }
        Ok(f64::from_le_bytes(exact))
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        let raw = self.to_bits();
        let bits = if (raw & 0x7fff_ffff_ffff_ffff) > 0x7ff0_0000_0000_0000 {
            0x7ff8_0000_0000_0000
        } else {
            raw
        };
        destination.copy_from_slice(&bits.to_le_bytes());
    }
}

/// Fixed-width optional wrapper for any [`Fixed`] payload `T`.
///
/// Always occupies `1 + T::SIZE` bytes on the wire: `[0x00][0x00 * T::SIZE]` for
/// `None` and `[0x01][encode(T)]` for `Some(T)`. Inactive padding bytes on `None`
/// are strictly checked to be zero (`ErrorKind::InvalidPadding`).
///
/// Unlike [`Option<T>`] (which is always `Kind::Variable`), `FixedOption<T>` has
/// `Kind::Fixed`, keeping containing structs, [`List`](crate::List)s, and
/// [`Map`](crate::Map)s in fixed-stride storage, and can also be embedded in
/// `#[derive(blubber::Fixed)]` structs and enums.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FixedOption<T>(pub Option<T>);

impl<T> FixedOption<T> {
    /// Wraps a present value.
    #[inline(always)]
    pub const fn some(value: T) -> Self {
        Self(Some(value))
    }

    /// Creates an absent fixed optional.
    #[inline(always)]
    pub const fn none() -> Self {
        Self(None)
    }

    /// Unwraps the inner [`Option<T>`].
    #[inline(always)]
    pub fn into_inner(self) -> Option<T> {
        self.0
    }
}

impl<T> Default for FixedOption<T> {
    #[inline(always)]
    fn default() -> Self {
        Self(None)
    }
}

impl<T> core::ops::Deref for FixedOption<T> {
    type Target = Option<T>;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> core::ops::DerefMut for FixedOption<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> From<Option<T>> for FixedOption<T> {
    #[inline(always)]
    fn from(value: Option<T>) -> Self {
        Self(value)
    }
}

impl<T> From<FixedOption<T>> for Option<T> {
    #[inline(always)]
    fn from(value: FixedOption<T>) -> Self {
        value.0
    }
}

impl<T: Fixed> Fixed for FixedOption<T> {
    const __ENCODER_AUDITED: bool = <T as Fixed>::__ENCODER_AUDITED;
    const SIZE: u32 = {
        assert!(T::SIZE > 0, "fixed option child must have positive width");
        match T::SIZE.checked_add(1) {
            Some(size) => size,
            None => panic!("fixed option width exceeds u32"),
        }
    };

    fn decode(bytes: &[u8]) -> Result<Self> {
        let size = Self::SIZE as usize;
        if bytes.len() != size {
            return Err(exact_array_error(bytes.len(), size));
        }
        match bytes[0] {
            0 => {
                blubber_core::check_zero_padding(&bytes[1..]).map_err(|error| error.rebase(1))?;
                Ok(Self(None))
            }
            1 => T::decode(&bytes[1..])
                .map(|value| Self(Some(value)))
                .map_err(|error| error.rebase(1)),
            _ => Err(Error::new(ErrorKind::InvalidTag, 0)),
        }
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        assert!(
            destination.len() == Self::SIZE as usize,
            "fixed option destination length mismatch"
        );
        match self.0 {
            None => destination.fill(0),
            Some(value) => {
                destination[0] = 1;
                value.encode_into(&mut destination[1..]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Address;

    #[test]
    fn codec_boundary_and_float_fixed_option_contracts() {
        assert!(is_unrestricted_key::<u64>());
        assert!(is_unrestricted_key::<[u8; 4]>());
        assert!(is_unrestricted_key::<Address>());
        assert!(!is_unrestricted_key::<bool>());

        assert_eq!(exact_array_error(3, 4), Error::new(ErrorKind::Truncated, 3));
        assert_eq!(
            exact_array_error(4, 4),
            Error::new(ErrorKind::InvalidBoundary, 4)
        );
        assert_eq!(
            exact_array_error(5, 4),
            Error::new(ErrorKind::InvalidBoundary, 4)
        );

        let raw_key = [1u8, 2, 3, 4];
        assert_eq!(raw_key.as_key_bytes(), Some(&raw_key[..]));
        let addr = Address::new_from_array([7u8; 32]);
        assert_eq!(addr.as_key_bytes(), Some(&[7u8; 32][..]));

        let mut f32_buf = [0u8; 4];
        1.5f32.encode_into(&mut f32_buf);
        assert_eq!(f32::decode(&f32_buf), Ok(1.5f32));
        assert_eq!(
            f32::decode(&0x7fc0_0001u32.to_le_bytes()),
            Err(Error::new(ErrorKind::InvalidFloat, 0))
        );
        assert_eq!(
            f32::decode(&[0; 3]),
            Err(Error::new(ErrorKind::Truncated, 3))
        );

        let mut f64_buf = [0u8; 8];
        2.5f64.encode_into(&mut f64_buf);
        assert_eq!(f64::decode(&f64_buf), Ok(2.5f64));
        assert_eq!(
            f64::decode(&0x7ff8_0000_0000_0001u64.to_le_bytes()),
            Err(Error::new(ErrorKind::InvalidFloat, 0))
        );
        assert_eq!(
            f64::decode(&[0; 7]),
            Err(Error::new(ErrorKind::Truncated, 7))
        );

        let opt = FixedOption::some(42u16);
        assert_eq!(opt.into_inner(), Some(42u16));
        assert_eq!(FixedOption::from(Some(7u16)), FixedOption::some(7u16));
        assert_eq!(Option::from(FixedOption::some(7u16)), Some(7u16));

        assert_eq!(
            FixedOption::<u16>::decode(&[0, 0]),
            Err(Error::new(ErrorKind::Truncated, 2))
        );
        assert_eq!(
            FixedOption::<u16>::decode(&[0, 0, 0, 0]),
            Err(Error::new(ErrorKind::InvalidBoundary, 3))
        );
        assert_eq!(
            FixedOption::<u16>::decode(&[0, 0, 0]),
            Ok(FixedOption::none())
        );
        assert_eq!(
            FixedOption::<u16>::decode(&[0, 0, 1]),
            Err(Error::new(ErrorKind::InvalidPadding, 2))
        );
        assert_eq!(
            FixedOption::<u16>::decode(&[1, 0x34, 0x12]),
            Ok(FixedOption::some(0x1234))
        );
        assert_eq!(
            FixedOption::<bool>::decode(&[1, 2]),
            Err(Error::new(ErrorKind::InvalidBool, 1))
        );
        assert_eq!(
            FixedOption::<u16>::decode(&[2, 0, 0]),
            Err(Error::new(ErrorKind::InvalidTag, 0))
        );
    }
}
