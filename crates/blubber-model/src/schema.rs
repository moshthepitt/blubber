//! Blubber binary format logical schemas, keys, values, and model errors.

use std::collections::{BTreeMap, BTreeSet};

/// Reference-model rejection reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Schema definition violates Blubber binary format invariants.
    InvalidSchema,
    /// Value does not match the schema shape or domain.
    InvalidValue,
    /// Input buffer is shorter than required.
    Truncated,
    /// Account discriminator does not match.
    Discriminator,
    /// Account carries the permanent closed tombstone or `FLAG_CLOSED`.
    Closed,
    /// Envelope carries `FLAG_CPI_LOCK`.
    CpiLocked,
    /// Envelope version byte is not `2`.
    UnsupportedVersion,
    /// Envelope or collection header carries unknown flag bits.
    InvalidFlags,
    /// Envelope `used_len` is out of bounds or disagrees with a fixed account.
    UsedLength,
    /// Buffer capacity is too small to encode.
    Capacity,
    /// Structural length or directory offset is invalid.
    InvalidBoundary,
    /// Boolean byte is neither `0` nor `1`.
    InvalidBool,
    /// Float NaN bit pattern is non-canonical.
    InvalidFloat,
    /// Tag discriminant byte is unknown.
    InvalidTag,
    /// Zero-padding bytes contain a non-zero byte.
    InvalidPadding,
    /// String or UTF-8 key bytes are not valid UTF-8.
    InvalidUtf8,
    /// Map or set keys are not strictly ascending.
    UnsortedKeys,
    /// Map or set contains duplicate keys.
    DuplicateKey,
    /// Paged map/set cannot fit an entry or inline root in `page_size`.
    PageCapacity,
    /// Nesting depth or B+Tree height exceeds Blubber binary format limits.
    DepthExceeded,
    /// Integer arithmetic overflowed `u32`.
    Overflow,
}

/// Supported integer byte widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntWidth {
    /// 1 byte (`u8` / `i8`).
    W1 = 1,
    /// 2 bytes (`u16` / `i16`).
    W2 = 2,
    /// 4 bytes (`u32` / `i32`).
    W4 = 4,
    /// 8 bytes (`u64` / `i64`).
    W8 = 8,
    /// 16 bytes (`u128` / `i128`).
    W16 = 16,
}

impl IntWidth {
    /// Exact byte width.
    pub const fn bytes(self) -> usize {
        self as usize
    }

    pub(crate) const fn fits_unsigned(self, v: u128) -> bool {
        match self {
            Self::W1 => v <= u8::MAX as u128,
            Self::W2 => v <= u16::MAX as u128,
            Self::W4 => v <= u32::MAX as u128,
            Self::W8 => v <= u64::MAX as u128,
            Self::W16 => true,
        }
    }

    pub(crate) const fn fits_signed(self, v: i128) -> bool {
        match self {
            Self::W1 => v >= i8::MIN as i128 && v <= i8::MAX as i128,
            Self::W2 => v >= i16::MIN as i128 && v <= i16::MAX as i128,
            Self::W4 => v >= i32::MIN as i128 && v <= i32::MAX as i128,
            Self::W8 => v >= i64::MIN as i128 && v <= i64::MAX as i128,
            Self::W16 => true,
        }
    }
}

/// Canonical Blubber binary format map/set key schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeySchema {
    /// Unsigned big-endian integer key.
    Unsigned(IntWidth),
    /// Signed order-preserving (MSB-flipped big-endian) integer key.
    Signed(IntWidth),
    /// Single-byte boolean key (`0` or `1`).
    Bool,
    /// 32-byte Solana address key.
    Address,
    /// Variable-length UTF-8 string key (`PagedMap` / `PagedSet` only).
    Str,
    /// Fixed-length homogeneous array of fixed keys (`len >= 1`).
    Array {
        /// Number of elements (`>= 1`).
        len: u32,
        /// Fixed element key schema.
        elem: Box<KeySchema>,
    },
    /// Domain-separated fixed key newtype.
    Newtype(Box<KeySchema>),
}

impl KeySchema {
    /// Returns the exact canonical byte width for fixed keys, or `None` for `Str`.
    pub fn fixed_width(&self) -> Result<Option<usize>, Error> {
        match self {
            Self::Unsigned(w) | Self::Signed(w) => Ok(Some(w.bytes())),
            Self::Bool => Ok(Some(1)),
            Self::Address => Ok(Some(32)),
            Self::Str => Ok(None),
            Self::Array { len, elem } => {
                if *len == 0 {
                    return Err(Error::InvalidSchema);
                }
                let ew = elem.fixed_width()?.ok_or(Error::InvalidSchema)?;
                let total = (*len as usize).checked_mul(ew).ok_or(Error::Overflow)?;
                if u32::try_from(total).is_err() {
                    return Err(Error::Overflow);
                }
                Ok(Some(total))
            }
            Self::Newtype(inner) => {
                let w = inner.fixed_width()?.ok_or(Error::InvalidSchema)?;
                Ok(Some(w))
            }
        }
    }

    /// Whether this key schema is variable UTF-8 (`Str`).
    pub const fn is_utf8(&self) -> bool {
        matches!(self, Self::Str)
    }

    /// Encodes a logical key into its canonical wire key bytes.
    pub fn encode_key(&self, key: &Key) -> Result<Vec<u8>, Error> {
        match (self, key) {
            (Self::Unsigned(w), Key::Unsigned(v)) => {
                if !w.fits_unsigned(*v) {
                    return Err(Error::InvalidValue);
                }
                let be = v.to_be_bytes();
                Ok(be[16 - w.bytes()..].to_vec())
            }
            (Self::Signed(w), Key::Signed(v)) => {
                if !w.fits_signed(*v) {
                    return Err(Error::InvalidValue);
                }
                let be = v.to_be_bytes();
                let mut out = be[16 - w.bytes()..].to_vec();
                out[0] ^= 0x80;
                Ok(out)
            }
            (Self::Bool, Key::Bool(b)) => Ok(vec![u8::from(*b)]),
            (Self::Address, Key::Address(a)) => Ok(a.to_vec()),
            (Self::Str, Key::Str(s)) => Ok(s.as_bytes().to_vec()),
            (Self::Array { len, elem }, Key::Array(items)) => {
                if *len == 0 || items.len() != *len as usize {
                    return Err(Error::InvalidValue);
                }
                let _ = elem.fixed_width()?.ok_or(Error::InvalidSchema)?;
                let mut out = Vec::new();
                for item in items {
                    out.extend_from_slice(&elem.encode_key(item)?);
                }
                Ok(out)
            }
            (Self::Newtype(inner), Key::Newtype(v)) => inner.encode_key(v),
            (Self::Newtype(inner), other) => inner.encode_key(other),
            _ => Err(Error::InvalidValue),
        }
    }

    /// Validates and decodes canonical wire key bytes into a logical [`Key`].
    pub fn decode_key(&self, bytes: &[u8]) -> Result<Key, Error> {
        match self {
            Self::Unsigned(w) => {
                check_exact(bytes, w.bytes())?;
                let mut buf = [0u8; 16];
                buf[16 - w.bytes()..].copy_from_slice(bytes);
                Ok(Key::Unsigned(u128::from_be_bytes(buf)))
            }
            Self::Signed(w) => {
                check_exact(bytes, w.bytes())?;
                let mut raw = bytes.to_vec();
                raw[0] ^= 0x80;
                let sign_ext = if raw[0] & 0x80 != 0 { 0xFF } else { 0x00 };
                let mut buf = [sign_ext; 16];
                buf[16 - w.bytes()..].copy_from_slice(&raw);
                Ok(Key::Signed(i128::from_be_bytes(buf)))
            }
            Self::Bool => {
                check_exact(bytes, 1)?;
                match bytes[0] {
                    0 => Ok(Key::Bool(false)),
                    1 => Ok(Key::Bool(true)),
                    _ => Err(Error::InvalidBool),
                }
            }
            Self::Address => {
                check_exact(bytes, 32)?;
                let mut out = [0u8; 32];
                out.copy_from_slice(bytes);
                Ok(Key::Address(out))
            }
            Self::Str => {
                let s = std::str::from_utf8(bytes).map_err(|_| Error::InvalidUtf8)?;
                Ok(Key::Str(s.to_owned()))
            }
            Self::Array { len, elem } => {
                let ew = elem.fixed_width()?.ok_or(Error::InvalidSchema)?;
                let expected = (*len as usize).checked_mul(ew).ok_or(Error::Overflow)?;
                check_exact(bytes, expected)?;
                let mut items = Vec::with_capacity(*len as usize);
                for chunk in bytes.chunks_exact(ew) {
                    items.push(elem.decode_key(chunk)?);
                }
                Ok(Key::Array(items))
            }
            Self::Newtype(inner) => Ok(Key::Newtype(Box::new(inner.decode_key(bytes)?))),
        }
    }
}

/// Owned map/set key ordered identically to canonical Blubber binary format key bytes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    /// Unsigned integer key.
    Unsigned(u128),
    /// Signed integer key.
    Signed(i128),
    /// Boolean key.
    Bool(bool),
    /// 32-byte Solana address key.
    Address([u8; 32]),
    /// UTF-8 string key.
    Str(String),
    /// Fixed-length array key.
    Array(Vec<Key>),
    /// Newtype-wrapped fixed key.
    Newtype(Box<Key>),
}

/// Enum wire representation rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnumKind {
    /// Variable-width tagged enum.
    Variable,
    /// Fixed-width tagged enum where every variant has identical payload width.
    EqualFixed,
    /// Fixed-width zero-padded tagged enum where variants have unequal payload widths.
    PaddedFixed,
}

/// One tagged variant inside [`Schema::Enum`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumVariant {
    /// Explicit wire discriminant tag byte (`0..=255`).
    pub tag: u8,
    /// Payload schema, or `None` for a unit variant.
    pub payload: Option<Schema>,
}

/// Blubber binary format reference schema tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Schema {
    /// Little-endian unsigned integer (`1 | 2 | 4 | 8 | 16` bytes).
    Unsigned(IntWidth),
    /// Little-endian two's-complement signed integer (`1 | 2 | 4 | 8 | 16` bytes).
    Signed(IntWidth),
    /// Single byte restricted to `0` or `1`.
    Bool,
    /// 4-byte IEEE-754 float with canonical NaN.
    F32,
    /// 8-byte IEEE-754 float with canonical NaN.
    F64,
    /// 32-byte Solana address.
    Address,
    /// Parent-delimited UTF-8 string.
    Str,
    /// Fixed-length homogeneous array `[T; len]` (`len >= 1`).
    Array {
        /// Element count (`>= 1`).
        len: u32,
        /// Fixed element schema.
        elem: Box<Schema>,
    },
    /// Domain-separated fixed newtype (`#[blubber::newtype]`).
    Newtype(Box<Schema>),
    /// Variable optional (`[0]` or `[1][val]`).
    Option(Box<Schema>),
    /// Fixed zero-padded optional (`[0][0; W]` or `[1][val]`).
    FixedOption(Box<Schema>),
    /// Compact flat list (`FlatList<T>`).
    FlatList(Box<Schema>),
    /// Blocked variable list (`ChunkedList<T, block_size>`).
    ChunkedList {
        /// Element schema.
        elem: Box<Schema>,
        /// Maximum items per chunk (`1..=32_767`).
        block_size: u16,
    },
    /// Compact sorted flat map (`FlatMap<K, V>`, fixed `K`).
    FlatMap {
        /// Fixed key schema.
        key: KeySchema,
        /// Value schema.
        val: Box<Schema>,
    },
    /// Compact sorted flat set (`FlatSet<K>`, fixed `K`).
    FlatSet(KeySchema),
    /// Paged B+tree map (`PagedMap<K, V, page_size>`, fixed or `Str` `K`).
    PagedMap {
        /// Key schema (`FixedKey` or `Str`).
        key: KeySchema,
        /// Value schema.
        val: Box<Schema>,
        /// Page size in bytes (`64..=4096`).
        page_size: u16,
    },
    /// Paged B+tree set (`PagedSet<K, page_size>`, fixed or `Str` `K`).
    PagedSet {
        /// Key schema (`FixedKey` or `Str`).
        key: KeySchema,
        /// Page size in bytes (`64..=4096`).
        page_size: u16,
    },
    /// Declaration-ordered struct (fixed fields packed first, then variable tail).
    Struct(Vec<Schema>),
    /// Explicitly tagged `#[repr(u8)]` enum (variants in ascending tag order).
    Enum {
        /// Enum wire rule.
        kind: EnumKind,
        /// Variants in strictly ascending tag order.
        variants: Vec<EnumVariant>,
    },
}

/// Owned logical value corresponding to a [`Schema`].
#[derive(Clone, Debug)]
pub enum Value {
    /// Unsigned integer value.
    Unsigned(u128),
    /// Signed integer value.
    Signed(i128),
    /// Boolean value.
    Bool(bool),
    /// 32-bit float value.
    F32(f32),
    /// 64-bit float value.
    F64(f64),
    /// 32-byte Solana address value.
    Address([u8; 32]),
    /// UTF-8 string value.
    Str(String),
    /// Fixed array value.
    Array(Vec<Value>),
    /// Newtype-wrapped fixed value.
    Newtype(Box<Value>),
    /// Variable `Option<T>` value.
    Option(Option<Box<Value>>),
    /// Fixed `FixedOption<T>` value.
    FixedOption(Option<Box<Value>>),
    /// List value (`FlatList` or `ChunkedList`).
    List(Vec<Value>),
    /// Sorted map value (`FlatMap` or `PagedMap`).
    Map(BTreeMap<Key, Value>),
    /// Sorted set value (`FlatSet` or `PagedSet`).
    Set(BTreeSet<Key>),
    /// Struct fields in declaration order.
    Struct(Vec<Value>),
    /// Enum value with tag and optional payload.
    Enum {
        /// Wire discriminant tag.
        tag: u8,
        /// Payload value, or `None` for a unit variant.
        payload: Option<Box<Value>>,
    },
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unsigned(a), Self::Unsigned(b)) => a == b,
            (Self::Signed(a), Self::Signed(b)) => a == b,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::F32(a), Self::F32(b)) => a.to_bits() == b.to_bits(),
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            (Self::Address(a), Self::Address(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => a == b,
            (Self::Newtype(a), Self::Newtype(b)) => a == b,
            (Self::Option(a), Self::Option(b)) => a == b,
            (Self::FixedOption(a), Self::FixedOption(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Map(a), Self::Map(b)) => a == b,
            (Self::Set(a), Self::Set(b)) => a == b,
            (Self::Struct(a), Self::Struct(b)) => a == b,
            (
                Self::Enum {
                    tag: ta,
                    payload: pa,
                },
                Self::Enum {
                    tag: tb,
                    payload: pb,
                },
            ) => ta == tb && pa == pb,
            _ => false,
        }
    }
}

impl Eq for Value {}

pub(crate) fn check_exact(bytes: &[u8], expected: usize) -> Result<(), Error> {
    if bytes.len() < expected {
        Err(Error::Truncated)
    } else if bytes.len() > expected {
        Err(Error::InvalidBoundary)
    } else {
        Ok(())
    }
}
