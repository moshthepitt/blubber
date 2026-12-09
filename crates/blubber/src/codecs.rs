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
    /// errors, poison or wrong data in that program's own accounts, never
    /// undefined behavior: all library paths remain safe Rust.
    /// Encoded widths and domains agree with Schema metadata. Built-ins are
    /// true; fixed derives AND all child markers. Default false stays checked.
    #[doc(hidden)]
    const __ENCODER_AUDITED: bool = false;
    /// Exact encoded width, in bytes.
    const SIZE: u32;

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
    /// errors, poison or wrong data in that program's own accounts, never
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
    /// errors, poison or wrong data in that program's own accounts, never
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
    /// Owned canonical key bytes, produced without allocating.
    type KeyBytes: AsRef<[u8]>;

    /// Encodes a key so lexicographic comparison agrees with [`Ord`].
    fn encode_key(self) -> Self::KeyBytes;

    /// Decodes an exact canonical key region, with [`Fixed::decode`] errors.
    fn decode_key(bytes: &[u8]) -> Result<Self>;
}

#[cold]
#[inline(never)]
fn exact_array_error(len: usize, expected: usize) -> Error {
    let (kind, offset) = if len < expected {
        (ErrorKind::Truncated, len)
    } else {
        (ErrorKind::InvalidBoundary, expected)
    };
    Error::new(kind, u32::try_from(offset).unwrap_or(Error::NO_OFFSET))
}

fn exact_array<const N: usize>(bytes: &[u8]) -> Result<[u8; N]> {
    bytes.try_into().map_err(|_| {
        let (kind, offset) = if bytes.len() < N {
            (ErrorKind::Truncated, bytes.len())
        } else {
            (ErrorKind::InvalidBoundary, N)
        };
        Error::new(kind, u32::try_from(offset).unwrap_or(Error::NO_OFFSET))
    })
}

macro_rules! integer {
    ($unsigned:ty, $signed:ty, $size:literal) => {
        impl Fixed for $unsigned {
            const __ENCODER_AUDITED: bool = true;
            const SIZE: u32 = $size;

            fn decode(bytes: &[u8]) -> Result<Self> {
                Ok(Self::from_le_bytes(exact_array(bytes)?))
            }

            #[inline(always)]
            fn __decode_region(bytes: &[u8]) -> Result<Self> {
                Ok(Self::from_le_bytes(exact_array(bytes)?))
            }

            #[inline(always)]
            fn encode_into(self, destination: &mut [u8]) {
                blubber_core::encoding_leaf::encode_array(
                    &blubber_core::encoding_leaf::array_bytes(self.to_le_bytes()),
                    destination,
                );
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
                blubber_core::encoding_leaf::array_bytes(self.to_be_bytes())
            }

            #[inline(always)]
            fn decode_key(bytes: &[u8]) -> Result<Self> {
                Ok(Self::from_be_bytes(exact_array(bytes)?))
            }
        }

        impl Fixed for $signed {
            const __ENCODER_AUDITED: bool = true;
            const SIZE: u32 = $size;

            fn decode(bytes: &[u8]) -> Result<Self> {
                Ok(Self::from_le_bytes(exact_array(bytes)?))
            }

            #[inline(always)]
            fn __decode_region(bytes: &[u8]) -> Result<Self> {
                Ok(Self::from_le_bytes(exact_array(bytes)?))
            }

            #[inline(always)]
            fn encode_into(self, destination: &mut [u8]) {
                blubber_core::encoding_leaf::encode_array(
                    &blubber_core::encoding_leaf::array_bytes(self.to_le_bytes()),
                    destination,
                );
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

    fn decode(bytes: &[u8]) -> Result<Self> {
        match exact_array::<1>(bytes)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::new(ErrorKind::InvalidBool, 0)),
        }
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        blubber_core::encoding_leaf::encode_array(
            &blubber_core::encoding_leaf::bool_bytes(self),
            destination,
        );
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
        blubber_core::encoding_leaf::bool_bytes(self)
    }

    #[inline(always)]
    fn decode_key(bytes: &[u8]) -> Result<Self> {
        Self::decode(bytes)
    }
}

impl<const N: usize> Fixed for [u8; N] {
    const __ENCODER_AUDITED: bool = true;
    const SIZE: u32 = {
        assert!(N > 0, "fixed arrays must have positive width");
        assert!(N <= u32::MAX as usize, "fixed array width exceeds u32");
        N as u32
    };

    fn decode(bytes: &[u8]) -> Result<Self> {
        let _ = Self::SIZE;
        exact_array(bytes)
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        let _ = Self::SIZE;
        blubber_core::encoding_leaf::encode_array(&self, destination);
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
        blubber_core::encoding_leaf::array_bytes(self)
    }

    #[inline(always)]
    fn decode_key(bytes: &[u8]) -> Result<Self> {
        Self::decode(bytes)
    }
}

impl Fixed for crate::Address {
    const __ENCODER_AUDITED: bool = true;
    const SIZE: u32 = <[u8; 32] as Fixed>::SIZE;

    #[inline(always)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        match bytes.try_into() {
            Ok(array) => Ok(Self::new_from_array(array)),
            Err(_) => Err(exact_array_error(bytes.len(), 32)),
        }
    }

    #[inline(always)]
    fn encode_into(self, destination: &mut [u8]) {
        blubber_core::encoding_leaf::encode_array(self.as_array(), destination);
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
    type KeyBytes = [u8; 32];

    #[inline(always)]
    fn encode_key(self) -> Self::KeyBytes {
        blubber_core::encoding_leaf::array_bytes(*self.as_array())
    }

    #[inline(always)]
    fn decode_key(bytes: &[u8]) -> Result<Self> {
        Self::decode(bytes)
    }
}

impl Fixed for f32 {
    const __ENCODER_AUDITED: bool = true;
    const SIZE: u32 = 4;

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
        blubber_core::encoding_leaf::encode_array(&bits.to_le_bytes(), destination);
    }
}

impl Fixed for f64 {
    const __ENCODER_AUDITED: bool = true;
    const SIZE: u32 = 8;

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
        blubber_core::encoding_leaf::encode_array(&bits.to_le_bytes(), destination);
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
        if bytes.len() < size {
            return Err(Error::new(
                ErrorKind::Truncated,
                u32::try_from(bytes.len()).unwrap_or(Error::NO_OFFSET),
            ));
        }
        if bytes.len() > size {
            return Err(Error::new(ErrorKind::InvalidBoundary, Self::SIZE));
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
