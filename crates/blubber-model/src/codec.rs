//! Independent Blubber binary format encoder and decoder for `blubber-model`.

use std::collections::{BTreeMap, BTreeSet};

use crate::schema::{check_exact, EnumKind, EnumVariant, Error, Key, KeySchema, Schema, Value};

/// Unified Blubber binary format account envelope length in bytes.
pub const HEADER_LEN: usize = 16;

/// Blubber binary format version byte at envelope offset 12.
pub const WIRE_VERSION: u8 = 2;

/// Reserved uninitialized discriminator `[0x00; 8]`.
pub const UNINIT_DISCRIMINATOR: [u8; 8] = [0x00; 8];

/// Reserved permanent closed tombstone discriminator `[0xFF; 8]`.
pub const TOMBSTONE_DISCRIMINATOR: [u8; 8] = [0xFF; 8];

/// Envelope flag bit 0: permanently closed.
pub const FLAG_CLOSED: u8 = 0x01;

/// Envelope flag bit 1: CPI reentrancy lock active.
pub const FLAG_CPI_LOCK: u8 = 0x02;

/// Bitmask of all defined 16-byte account header flag bits.
pub const KNOWN_FLAGS_MASK: u8 = FLAG_CLOSED | FLAG_CPI_LOCK;

/// Canonical IEEE-754 binary32 quiet NaN bit pattern.
pub const CANONICAL_F32_NAN_BITS: u32 = 0x7fc0_0000;

/// Canonical IEEE-754 binary64 quiet NaN bit pattern.
pub const CANONICAL_F64_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

const MAX_CHUNK_ITEMS: u16 = 0x7FFF;
const WIDE_CHUNK_FLAG: u16 = 0x8000;
const NARROW_PAYLOAD_LIMIT: usize = 32_767;

const MIN_PAGE_SIZE: u16 = 64;
const MAX_PAGE_SIZE: u16 = 4096;
const MAX_TREE_HEIGHT: u8 = 4;
const NO_PAGE: u32 = u32::MAX;
const PAGE_KIND_INTERNAL: u8 = 1;
const PAGE_KIND_LEAF: u8 = 3;

/// Decoded Blubber binary format account envelope and logical payload value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// Decoded logical root value.
    pub value: Value,
    /// Active length recorded in envelope bytes `8..12`.
    pub used_len: u32,
    /// Wrapping mutation generation counter from envelope bytes `14..16`.
    pub edit_gen: u16,
    /// Trailing spare bytes (`buffer.len() - used_len`).
    pub spare_len: usize,
}

fn read_u16(bytes: &[u8], off: usize) -> Result<u16, Error> {
    let slice = bytes.get(off..off + 2).ok_or(Error::Truncated)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], off: usize) -> Result<u32, Error> {
    let slice = bytes.get(off..off + 4).ok_or(Error::Truncated)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn check_zero_pad(bytes: &[u8]) -> Result<(), Error> {
    if bytes.iter().all(|&b| b == 0) {
        Ok(())
    } else {
        Err(Error::InvalidPadding)
    }
}

fn check_valid_disc(disc: [u8; 8]) -> Result<(), Error> {
    if disc == UNINIT_DISCRIMINATOR || disc == TOMBSTONE_DISCRIMINATOR {
        Err(Error::InvalidSchema)
    } else {
        Ok(())
    }
}

fn check_enum_variants(kind: EnumKind, variants: &[EnumVariant]) -> Result<Option<usize>, Error> {
    if variants.is_empty() || variants.len() > 256 {
        return Err(Error::InvalidSchema);
    }
    let mut prev: Option<u8> = None;
    let mut lo = usize::MAX;
    let mut hi = 0usize;
    for v in variants {
        if prev.is_some_and(|p| v.tag <= p) {
            return Err(Error::InvalidSchema);
        }
        prev = Some(v.tag);
        if kind != EnumKind::Variable {
            let w = match &v.payload {
                None => 0,
                Some(p) => p.fixed_width()?.ok_or(Error::InvalidSchema)?,
            };
            lo = lo.min(w);
            hi = hi.max(w);
        }
    }
    match kind {
        EnumKind::Variable => Ok(None),
        EnumKind::EqualFixed => {
            if lo != hi {
                return Err(Error::InvalidSchema);
            }
            let total = 1usize.checked_add(hi).ok_or(Error::Overflow)?;
            if total > 128 {
                return Err(Error::InvalidSchema);
            }
            Ok(Some(total))
        }
        EnumKind::PaddedFixed => {
            if lo >= hi {
                return Err(Error::InvalidSchema);
            }
            let total = 1usize.checked_add(hi).ok_or(Error::Overflow)?;
            if total > 128 {
                return Err(Error::InvalidSchema);
            }
            Ok(Some(total))
        }
    }
}

impl Schema {
    /// Returns the exact fixed byte width, or `None` for variable schemas.
    pub fn fixed_width(&self) -> Result<Option<usize>, Error> {
        match self {
            Self::Unsigned(w) | Self::Signed(w) => Ok(Some(w.bytes())),
            Self::Bool => Ok(Some(1)),
            Self::F32 => Ok(Some(4)),
            Self::F64 => Ok(Some(8)),
            Self::Address => Ok(Some(32)),
            Self::Str
            | Self::Option(_)
            | Self::FlatList(_)
            | Self::ChunkedList { .. }
            | Self::FlatMap { .. }
            | Self::FlatSet(_)
            | Self::PagedMap { .. }
            | Self::PagedSet { .. } => Ok(None),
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
            Self::FixedOption(inner) => {
                let w = inner.fixed_width()?.ok_or(Error::InvalidSchema)?;
                let total = 1usize.checked_add(w).ok_or(Error::Overflow)?;
                if u32::try_from(total).is_err() {
                    return Err(Error::Overflow);
                }
                Ok(Some(total))
            }
            Self::Struct(fields) => {
                if fields.is_empty() || fields.len() > u16::MAX as usize {
                    return Err(Error::InvalidSchema);
                }
                let mut sum = 0usize;
                let mut all_fixed = true;
                for f in fields {
                    match f.fixed_width()? {
                        Some(w) => sum = sum.checked_add(w).ok_or(Error::Overflow)?,
                        None => all_fixed = false,
                    }
                }
                if all_fixed {
                    if sum == 0 || u32::try_from(sum).is_err() {
                        return Err(Error::InvalidSchema);
                    }
                    Ok(Some(sum))
                } else {
                    Ok(None)
                }
            }
            Self::Enum { kind, variants } => check_enum_variants(*kind, variants),
        }
    }

    /// Returns the minimum valid encoded payload size in bytes.
    pub fn min_size(&self) -> Result<usize, Error> {
        if let Some(w) = self.fixed_width()? {
            return Ok(w);
        }
        match self {
            Self::Str => Ok(0),
            Self::Option(_) => Ok(1),
            Self::FlatList(_)
            | Self::ChunkedList { .. }
            | Self::FlatMap { .. }
            | Self::FlatSet(_)
            | Self::PagedMap { .. }
            | Self::PagedSet { .. } => Ok(4),
            Self::Struct(fields) => {
                let mut fixed = 0usize;
                let mut var_count = 0usize;
                let mut var_min = 0usize;
                for f in fields {
                    if let Some(w) = f.fixed_width()? {
                        fixed = fixed.checked_add(w).ok_or(Error::Overflow)?;
                    } else {
                        var_count += 1;
                        var_min = var_min.checked_add(f.min_size()?).ok_or(Error::Overflow)?;
                    }
                }
                let dir = if var_count >= 2 {
                    (var_count - 1) * 4
                } else {
                    0
                };
                fixed
                    .checked_add(dir)
                    .and_then(|v| v.checked_add(var_min))
                    .ok_or(Error::Overflow)
            }
            Self::Enum {
                kind: EnumKind::Variable,
                variants,
            } => {
                check_enum_variants(EnumKind::Variable, variants)?;
                let mut best = usize::MAX;
                for v in variants {
                    let sz = 1usize
                        .checked_add(match &v.payload {
                            None => 0,
                            Some(p) => p.min_size()?,
                        })
                        .ok_or(Error::Overflow)?;
                    best = best.min(sz);
                }
                Ok(best)
            }
            _ => unreachable!(),
        }
    }

    /// Encodes a logical [`Value`] into Blubber binary format payload bytes.
    pub fn encode(&self, value: &Value) -> Result<Vec<u8>, Error> {
        match (self, value) {
            (Self::Unsigned(w), Value::Unsigned(v)) => {
                if !w.fits_unsigned(*v) {
                    return Err(Error::InvalidValue);
                }
                Ok(v.to_le_bytes()[..w.bytes()].to_vec())
            }
            (Self::Signed(w), Value::Signed(v)) => {
                if !w.fits_signed(*v) {
                    return Err(Error::InvalidValue);
                }
                Ok(v.to_le_bytes()[..w.bytes()].to_vec())
            }
            (Self::Bool, Value::Bool(b)) => Ok(vec![u8::from(*b)]),
            (Self::F32, Value::F32(f)) => {
                let bits = if f.is_nan() {
                    CANONICAL_F32_NAN_BITS
                } else {
                    f.to_bits()
                };
                Ok(bits.to_le_bytes().to_vec())
            }
            (Self::F64, Value::F64(f)) => {
                let bits = if f.is_nan() {
                    CANONICAL_F64_NAN_BITS
                } else {
                    f.to_bits()
                };
                Ok(bits.to_le_bytes().to_vec())
            }
            (Self::Address, Value::Address(a)) => Ok(a.to_vec()),
            (Self::Str, Value::Str(s)) => Ok(s.as_bytes().to_vec()),
            (Self::Array { len, elem }, Value::Array(items)) => {
                if *len == 0 || items.len() != *len as usize {
                    return Err(Error::InvalidValue);
                }
                let _ = elem.fixed_width()?.ok_or(Error::InvalidSchema)?;
                let mut out = Vec::new();
                for item in items {
                    out.extend_from_slice(&elem.encode(item)?);
                }
                Ok(out)
            }
            (Self::Newtype(inner), Value::Newtype(v)) => {
                let _ = inner.fixed_width()?.ok_or(Error::InvalidSchema)?;
                inner.encode(v)
            }
            (Self::Newtype(inner), other) => {
                let _ = inner.fixed_width()?.ok_or(Error::InvalidSchema)?;
                inner.encode(other)
            }
            (Self::Option(inner), Value::Option(opt)) => match opt {
                None => Ok(vec![0]),
                Some(v) => {
                    let mut out = vec![1];
                    out.extend_from_slice(&inner.encode(v)?);
                    Ok(out)
                }
            },
            (Self::FixedOption(inner), Value::FixedOption(opt)) => {
                let w = inner.fixed_width()?.ok_or(Error::InvalidSchema)?;
                let mut out = Vec::with_capacity(1 + w);
                match opt {
                    None => {
                        out.push(0);
                        out.resize(1 + w, 0);
                    }
                    Some(v) => {
                        out.push(1);
                        out.extend_from_slice(&inner.encode(v)?);
                    }
                }
                Ok(out)
            }
            (Self::FlatList(elem), Value::List(items)) => encode_flat_list(elem, items),
            (Self::ChunkedList { elem, block_size }, Value::List(items)) => {
                encode_chunked_list(elem, *block_size, items)
            }
            (Self::FlatMap { key, val }, Value::Map(entries)) => encode_flat_map(key, val, entries),
            (Self::FlatSet(key), Value::Set(keys)) => encode_flat_set(key, keys),
            (
                Self::PagedMap {
                    key,
                    val,
                    page_size,
                },
                Value::Map(entries),
            ) => encode_paged_map(key, Some(val), *page_size, entries),
            (Self::PagedSet { key, page_size }, Value::Set(keys)) => {
                let dummy: BTreeMap<Key, Value> = keys
                    .iter()
                    .cloned()
                    .map(|k| (k, Value::Bool(false)))
                    .collect();
                encode_paged_map(key, None, *page_size, &dummy)
            }
            (Self::Struct(fields), Value::Struct(values)) => encode_struct(fields, values),
            (Self::Enum { kind, variants }, Value::Enum { tag, payload }) => {
                encode_enum(*kind, variants, *tag, payload.as_deref())
            }
            _ => Err(Error::InvalidValue),
        }
    }

    /// Validates and decodes Blubber binary format payload bytes into a logical [`Value`].
    pub fn decode(&self, bytes: &[u8]) -> Result<Value, Error> {
        match self {
            Self::Unsigned(w) => {
                check_exact(bytes, w.bytes())?;
                let mut buf = [0u8; 16];
                buf[..w.bytes()].copy_from_slice(bytes);
                Ok(Value::Unsigned(u128::from_le_bytes(buf)))
            }
            Self::Signed(w) => {
                check_exact(bytes, w.bytes())?;
                let sign_ext = if bytes[w.bytes() - 1] & 0x80 != 0 {
                    0xFF
                } else {
                    0x00
                };
                let mut buf = [sign_ext; 16];
                buf[..w.bytes()].copy_from_slice(bytes);
                Ok(Value::Signed(i128::from_le_bytes(buf)))
            }
            Self::Bool => {
                check_exact(bytes, 1)?;
                match bytes[0] {
                    0 => Ok(Value::Bool(false)),
                    1 => Ok(Value::Bool(true)),
                    _ => Err(Error::InvalidBool),
                }
            }
            Self::F32 => {
                check_exact(bytes, 4)?;
                let bits = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                let v = f32::from_bits(bits);
                if v.is_nan() && bits != CANONICAL_F32_NAN_BITS {
                    return Err(Error::InvalidFloat);
                }
                Ok(Value::F32(v))
            }
            Self::F64 => {
                check_exact(bytes, 8)?;
                let bits = u64::from_le_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ]);
                let v = f64::from_bits(bits);
                if v.is_nan() && bits != CANONICAL_F64_NAN_BITS {
                    return Err(Error::InvalidFloat);
                }
                Ok(Value::F64(v))
            }
            Self::Address => {
                check_exact(bytes, 32)?;
                let mut out = [0u8; 32];
                out.copy_from_slice(bytes);
                Ok(Value::Address(out))
            }
            Self::Str => {
                let s = std::str::from_utf8(bytes).map_err(|_| Error::InvalidUtf8)?;
                Ok(Value::Str(s.to_owned()))
            }
            Self::Array { len, elem } => {
                let ew = elem.fixed_width()?.ok_or(Error::InvalidSchema)?;
                if *len == 0 {
                    return Err(Error::InvalidSchema);
                }
                let expected = (*len as usize).checked_mul(ew).ok_or(Error::Overflow)?;
                check_exact(bytes, expected)?;
                let mut items = Vec::with_capacity(*len as usize);
                for chunk in bytes.chunks_exact(ew) {
                    items.push(elem.decode(chunk)?);
                }
                Ok(Value::Array(items))
            }
            Self::Newtype(inner) => {
                let _ = inner.fixed_width()?.ok_or(Error::InvalidSchema)?;
                Ok(Value::Newtype(Box::new(inner.decode(bytes)?)))
            }
            Self::Option(inner) => {
                let (&tag, rest) = bytes.split_first().ok_or(Error::Truncated)?;
                match tag {
                    0 if rest.is_empty() => Ok(Value::Option(None)),
                    0 => Err(Error::InvalidBoundary),
                    1 => Ok(Value::Option(Some(Box::new(inner.decode(rest)?)))),
                    _ => Err(Error::InvalidTag),
                }
            }
            Self::FixedOption(inner) => {
                let w = inner.fixed_width()?.ok_or(Error::InvalidSchema)?;
                check_exact(bytes, 1 + w)?;
                match bytes[0] {
                    0 => {
                        check_zero_pad(&bytes[1..])?;
                        Ok(Value::FixedOption(None))
                    }
                    1 => Ok(Value::FixedOption(Some(Box::new(
                        inner.decode(&bytes[1..])?,
                    )))),
                    _ => Err(Error::InvalidTag),
                }
            }
            Self::FlatList(elem) => decode_flat_list(elem, bytes),
            Self::ChunkedList { elem, block_size } => decode_chunked_list(elem, *block_size, bytes),
            Self::FlatMap { key, val } => decode_flat_map(key, val, bytes),
            Self::FlatSet(key) => decode_flat_set(key, bytes),
            Self::PagedMap {
                key,
                val,
                page_size,
            } => decode_paged_map(key, Some(val), *page_size, bytes).map(Value::Map),
            Self::PagedSet { key, page_size } => {
                let map = decode_paged_map(key, None, *page_size, bytes)?;
                Ok(Value::Set(map.into_keys().collect()))
            }
            Self::Struct(fields) => decode_struct(fields, bytes),
            Self::Enum { kind, variants } => decode_enum(*kind, variants, bytes),
        }
    }

    /// Encodes a Blubber account padded with zero spare bytes to `capacity`.
    pub fn encode_account(
        &self,
        disc: [u8; 8],
        value: &Value,
        capacity: usize,
        edit_gen: u16,
    ) -> Result<Vec<u8>, Error> {
        check_valid_disc(disc)?;
        let payload = self.encode(value)?;
        let used = HEADER_LEN
            .checked_add(payload.len())
            .ok_or(Error::Overflow)?;
        let used_u32 = u32::try_from(used).map_err(|_| Error::Overflow)?;
        if capacity < used {
            return Err(Error::Capacity);
        }
        if self.fixed_width()?.is_some() && used != HEADER_LEN + self.min_size()? {
            return Err(Error::UsedLength);
        }
        let mut out = vec![0u8; capacity];
        out[0..8].copy_from_slice(&disc);
        out[8..12].copy_from_slice(&used_u32.to_le_bytes());
        out[12] = WIRE_VERSION;
        out[13] = 0;
        out[14..16].copy_from_slice(&edit_gen.to_le_bytes());
        out[HEADER_LEN..used].copy_from_slice(&payload);
        Ok(out)
    }

    /// Validates a Blubber account buffer and decodes its active payload.
    pub fn decode_account(&self, expected_disc: [u8; 8], bytes: &[u8]) -> Result<Account, Error> {
        check_valid_disc(expected_disc)?;
        let min_account_len = HEADER_LEN
            .checked_add(self.min_size()?)
            .ok_or(Error::Overflow)?;
        let is_fixed = self.fixed_width()?.is_some();
        if bytes.len() < HEADER_LEN {
            return Err(Error::Truncated);
        }
        if bytes[0..8] == TOMBSTONE_DISCRIMINATOR {
            return Err(Error::Closed);
        }
        if bytes[0..8] != expected_disc {
            return Err(Error::Discriminator);
        }
        if bytes[12] != WIRE_VERSION {
            return Err(Error::UnsupportedVersion);
        }
        let flags = bytes[13];
        if flags & !KNOWN_FLAGS_MASK != 0 {
            return Err(Error::InvalidFlags);
        }
        if flags & FLAG_CLOSED != 0 {
            return Err(Error::Closed);
        }
        if flags & FLAG_CPI_LOCK != 0 {
            return Err(Error::CpiLocked);
        }
        let used_len = read_u32(bytes, 8)?;
        let used = used_len as usize;
        if used < min_account_len || used > bytes.len() || (is_fixed && used != min_account_len) {
            return Err(Error::UsedLength);
        }
        let edit_gen = read_u16(bytes, 14)?;
        let value = self.decode(&bytes[HEADER_LEN..used])?;
        Ok(Account {
            value,
            used_len,
            edit_gen,
            spare_len: bytes.len() - used,
        })
    }
}

fn encode_struct(fields: &[Schema], values: &[Value]) -> Result<Vec<u8>, Error> {
    if fields.is_empty() || fields.len() > u16::MAX as usize {
        return Err(Error::InvalidSchema);
    }
    if fields.len() != values.len() {
        return Err(Error::InvalidValue);
    }
    let mut fixed_out = Vec::new();
    let mut var_encoded = Vec::new();
    for (schema, val) in fields.iter().zip(values) {
        let enc = schema.encode(val)?;
        if schema.fixed_width()?.is_some() {
            fixed_out.extend_from_slice(&enc);
        } else {
            var_encoded.push(enc);
        }
    }
    let mut out = fixed_out;
    let vc = var_encoded.len();
    if vc >= 2 {
        let mut cursor = 0u32;
        for enc in &var_encoded[..vc - 1] {
            let len = u32::try_from(enc.len()).map_err(|_| Error::Overflow)?;
            cursor = cursor.checked_add(len).ok_or(Error::Overflow)?;
            out.extend_from_slice(&cursor.to_le_bytes());
        }
    }
    for enc in var_encoded {
        out.extend_from_slice(&enc);
    }
    Ok(out)
}

fn decode_struct(fields: &[Schema], bytes: &[u8]) -> Result<Value, Error> {
    if fields.is_empty() || fields.len() > u16::MAX as usize {
        return Err(Error::InvalidSchema);
    }
    let mut fixed_len = 0usize;
    let mut var_count = 0usize;
    for f in fields {
        if let Some(w) = f.fixed_width()? {
            fixed_len = fixed_len.checked_add(w).ok_or(Error::Overflow)?;
        } else {
            var_count += 1;
        }
    }
    if var_count == 0 {
        check_exact(bytes, fixed_len)?;
    } else {
        let dir_bytes = (var_count - 1) * 4;
        if bytes.len() < fixed_len + dir_bytes {
            return Err(Error::Truncated);
        }
    }
    let payload_start = fixed_len + var_count.saturating_sub(1) * 4;
    let payload_len = bytes.len() - payload_start;
    let mut fixed_off = 0usize;
    let mut var_ord = 0usize;
    let mut prev_end = 0usize;
    let mut out = Vec::with_capacity(fields.len());
    for f in fields {
        if let Some(w) = f.fixed_width()? {
            out.push(f.decode(&bytes[fixed_off..fixed_off + w])?);
            fixed_off += w;
        } else {
            let end = if var_ord + 1 == var_count {
                payload_len
            } else {
                read_u32(bytes, fixed_len + var_ord * 4)? as usize
            };
            if end < prev_end || end > payload_len {
                return Err(Error::InvalidBoundary);
            }
            out.push(f.decode(&bytes[payload_start + prev_end..payload_start + end])?);
            prev_end = end;
            var_ord += 1;
        }
    }
    Ok(Value::Struct(out))
}

fn encode_enum(
    kind: EnumKind,
    variants: &[EnumVariant],
    tag: u8,
    payload: Option<&Value>,
) -> Result<Vec<u8>, Error> {
    let fixed_total = check_enum_variants(kind, variants)?;
    let var = variants
        .iter()
        .find(|v| v.tag == tag)
        .ok_or(Error::InvalidTag)?;
    let mut out = vec![tag];
    match (&var.payload, payload) {
        (None, None) => {}
        (Some(schema), Some(val)) => out.extend_from_slice(&schema.encode(val)?),
        _ => return Err(Error::InvalidValue),
    }
    if let Some(total) = fixed_total {
        if out.len() > total {
            return Err(Error::InvalidBoundary);
        }
        out.resize(total, 0);
    }
    Ok(out)
}

fn decode_enum(kind: EnumKind, variants: &[EnumVariant], bytes: &[u8]) -> Result<Value, Error> {
    let fixed_total = check_enum_variants(kind, variants)?;
    if let Some(total) = fixed_total {
        check_exact(bytes, total)?;
    }
    let (&tag, rest) = bytes.split_first().ok_or(Error::Truncated)?;
    let var = variants
        .iter()
        .find(|v| v.tag == tag)
        .ok_or(Error::InvalidTag)?;
    match (kind, &var.payload) {
        (EnumKind::Variable, None) => {
            if !rest.is_empty() {
                return Err(Error::InvalidBoundary);
            }
            Ok(Value::Enum { tag, payload: None })
        }
        (EnumKind::Variable, Some(schema)) => Ok(Value::Enum {
            tag,
            payload: Some(Box::new(schema.decode(rest)?)),
        }),
        (_, None) => {
            check_zero_pad(rest)?;
            Ok(Value::Enum { tag, payload: None })
        }
        (_, Some(schema)) => {
            let w = schema.fixed_width()?.ok_or(Error::InvalidSchema)?;
            let val = schema.decode(&rest[..w])?;
            check_zero_pad(&rest[w..])?;
            Ok(Value::Enum {
                tag,
                payload: Some(Box::new(val)),
            })
        }
    }
}

fn encode_flat_list(elem: &Schema, items: &[Value]) -> Result<Vec<u8>, Error> {
    let count = u32::try_from(items.len()).map_err(|_| Error::Overflow)?;
    let mut out = count.to_le_bytes().to_vec();
    if elem.fixed_width()?.is_some() {
        for item in items {
            out.extend_from_slice(&elem.encode(item)?);
        }
        return Ok(out);
    }
    if items.is_empty() {
        return Ok(out);
    }
    let mut encoded = Vec::with_capacity(items.len());
    for item in items {
        encoded.push(elem.encode(item)?);
    }
    let mut cursor = 0u32;
    for enc in &encoded[..encoded.len() - 1] {
        let len = u32::try_from(enc.len()).map_err(|_| Error::Overflow)?;
        cursor = cursor.checked_add(len).ok_or(Error::Overflow)?;
        out.extend_from_slice(&cursor.to_le_bytes());
    }
    for enc in encoded {
        out.extend_from_slice(&enc);
    }
    Ok(out)
}

fn decode_flat_list(elem: &Schema, bytes: &[u8]) -> Result<Value, Error> {
    let count = read_u32(bytes, 0)? as usize;
    if let Some(w) = elem.fixed_width()? {
        let expected = count
            .checked_mul(w)
            .and_then(|v| v.checked_add(4))
            .ok_or(Error::Overflow)?;
        check_exact(bytes, expected)?;
        let mut out = Vec::with_capacity(count.min(bytes.len()));
        for chunk in bytes[4..].chunks_exact(w) {
            out.push(elem.decode(chunk)?);
        }
        return Ok(Value::List(out));
    }
    if count == 0 {
        check_exact(bytes, 4)?;
        return Ok(Value::List(Vec::new()));
    }
    let pstart = 4usize
        .checked_add((count - 1).checked_mul(4).ok_or(Error::Overflow)?)
        .ok_or(Error::Overflow)?;
    if bytes.len() < pstart {
        return Err(Error::Truncated);
    }
    let plen = bytes.len() - pstart;
    let mut prev = 0usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let end = if i + 1 == count {
            plen
        } else {
            read_u32(bytes, 4 + i * 4)? as usize
        };
        if end < prev || end > plen {
            return Err(Error::InvalidBoundary);
        }
        out.push(elem.decode(&bytes[pstart + prev..pstart + end])?);
        prev = end;
    }
    Ok(Value::List(out))
}

fn encode_chunked_list(elem: &Schema, block_size: u16, items: &[Value]) -> Result<Vec<u8>, Error> {
    if block_size == 0 || block_size > MAX_CHUNK_ITEMS {
        return Err(Error::InvalidSchema);
    }
    let count = u32::try_from(items.len()).map_err(|_| Error::Overflow)?;
    if count == 0 {
        return Ok(vec![0u8; 4]);
    }
    let mut chunks = Vec::new();
    let mut chunk_counts = Vec::new();
    for ch in items.chunks(block_size as usize) {
        let mut encoded = Vec::with_capacity(ch.len());
        let mut plen = 0usize;
        for item in ch {
            let b = elem.encode(item)?;
            plen = plen.checked_add(b.len()).ok_or(Error::Overflow)?;
            encoded.push(b);
        }
        let wide = plen > NARROW_PAYLOAD_LIMIT;
        let hdr = (ch.len() as u16) | if wide { WIDE_CHUNK_FLAG } else { 0 };
        let mut cbuf = hdr.to_le_bytes().to_vec();
        let mut cur = 0u32;
        for enc in &encoded[..encoded.len() - 1] {
            let len = u32::try_from(enc.len()).map_err(|_| Error::Overflow)?;
            cur = cur.checked_add(len).ok_or(Error::Overflow)?;
            if wide {
                cbuf.extend_from_slice(&cur.to_le_bytes());
            } else {
                cbuf.extend_from_slice(&(cur as u16).to_le_bytes());
            }
        }
        for enc in encoded {
            cbuf.extend_from_slice(&enc);
        }
        chunk_counts.push(ch.len() as u32);
        chunks.push(cbuf);
    }
    let chunk_count = u32::try_from(chunks.len()).map_err(|_| Error::Overflow)?;
    let mut out = Vec::new();
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&chunk_count.to_le_bytes());
    let mut cum = 0u32;
    let mut cend = 0u32;
    for i in 0..chunks.len() - 1 {
        cum = cum.checked_add(chunk_counts[i]).ok_or(Error::Overflow)?;
        cend = cend
            .checked_add(u32::try_from(chunks[i].len()).map_err(|_| Error::Overflow)?)
            .ok_or(Error::Overflow)?;
        out.extend_from_slice(&cum.to_le_bytes());
        out.extend_from_slice(&cend.to_le_bytes());
    }
    for ch in chunks {
        out.extend_from_slice(&ch);
    }
    Ok(out)
}

fn decode_chunked_list(elem: &Schema, block_size: u16, bytes: &[u8]) -> Result<Value, Error> {
    if block_size == 0 || block_size > MAX_CHUNK_ITEMS {
        return Err(Error::InvalidSchema);
    }
    let count = read_u32(bytes, 0)?;
    if count == 0 {
        check_exact(bytes, 4)?;
        return Ok(Value::List(Vec::new()));
    }
    let chunk_count = read_u32(bytes, 4)?;
    if chunk_count == 0 {
        return Err(Error::InvalidBoundary);
    }
    let chunks_base = 8usize
        .checked_add(
            ((chunk_count - 1) as usize)
                .checked_mul(8)
                .ok_or(Error::Overflow)?,
        )
        .ok_or(Error::Overflow)?;
    if bytes.len() < chunks_base {
        return Err(Error::Truncated);
    }
    let total_chunks_len = bytes.len() - chunks_base;
    let mut prev_cum = 0u32;
    let mut prev_end = 0usize;
    let mut out = Vec::new();
    for c in 0..chunk_count as usize {
        let (cum, rel_end) = if c + 1 < chunk_count as usize {
            let cum = read_u32(bytes, 8 + c * 8)?;
            let end = read_u32(bytes, 8 + c * 8 + 4)? as usize;
            if cum >= count {
                return Err(Error::InvalidBoundary);
            }
            (cum, end)
        } else {
            (count, total_chunks_len)
        };
        if cum <= prev_cum || rel_end <= prev_end || rel_end > total_chunks_len {
            return Err(Error::InvalidBoundary);
        }
        let expected_n = cum - prev_cum;
        let chunk = &bytes[chunks_base + prev_end..chunks_base + rel_end];
        let hdr = read_u16(chunk, 0)?;
        let n = hdr & MAX_CHUNK_ITEMS;
        let wide = (hdr & WIDE_CHUNK_FLAG) != 0;
        if n == 0 || n > block_size || u32::from(n) != expected_n {
            return Err(Error::InvalidBoundary);
        }
        let dir_bytes = 2 + (n as usize - 1) * if wide { 4 } else { 2 };
        if chunk.len() < dir_bytes {
            return Err(Error::Truncated);
        }
        let plen = chunk.len() - dir_bytes;
        if wide != (plen > NARROW_PAYLOAD_LIMIT) {
            return Err(Error::InvalidBoundary);
        }
        let payload = &chunk[dir_bytes..];
        let mut iprev = 0usize;
        for i in 0..n as usize {
            let iend = if i + 1 == n as usize {
                plen
            } else if wide {
                read_u32(chunk, 2 + i * 4)? as usize
            } else {
                read_u16(chunk, 2 + i * 2)? as usize
            };
            if iend < iprev || iend > plen {
                return Err(Error::InvalidBoundary);
            }
            out.push(elem.decode(&payload[iprev..iend])?);
            iprev = iend;
        }
        prev_cum = cum;
        prev_end = rel_end;
    }
    Ok(Value::List(out))
}

fn encode_flat_map(
    key: &KeySchema,
    val: &Schema,
    entries: &BTreeMap<Key, Value>,
) -> Result<Vec<u8>, Error> {
    let _kw = key.fixed_width()?.ok_or(Error::InvalidSchema)?;
    let count = u32::try_from(entries.len()).map_err(|_| Error::Overflow)?;
    let mut out = count.to_le_bytes().to_vec();
    let mut wire_entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(entries.len());
    for (k, v) in entries {
        wire_entries.push((key.encode_key(k)?, val.encode(v)?));
    }
    for i in 1..wire_entries.len() {
        if wire_entries[i - 1].0 >= wire_entries[i].0 {
            return Err(Error::UnsortedKeys);
        }
    }
    if val.fixed_width()?.is_some() {
        for (kb, vb) in wire_entries {
            out.extend_from_slice(&kb);
            out.extend_from_slice(&vb);
        }
        return Ok(out);
    }
    let mut cursor = 0u32;
    for (kb, vb) in &wire_entries {
        cursor = cursor
            .checked_add(u32::try_from(vb.len()).map_err(|_| Error::Overflow)?)
            .ok_or(Error::Overflow)?;
        out.extend_from_slice(kb);
        out.extend_from_slice(&cursor.to_le_bytes());
    }
    for (_, vb) in wire_entries {
        out.extend_from_slice(&vb);
    }
    Ok(out)
}

fn decode_flat_map(key: &KeySchema, val: &Schema, bytes: &[u8]) -> Result<Value, Error> {
    let kw = key.fixed_width()?.ok_or(Error::InvalidSchema)?;
    let count = read_u32(bytes, 0)? as usize;
    let mut out = BTreeMap::new();
    let mut prev_key: Option<&[u8]> = None;
    if let Some(vw) = val.fixed_width()? {
        let stride = kw.checked_add(vw).ok_or(Error::Overflow)?;
        let expected = 4usize
            .checked_add(count.checked_mul(stride).ok_or(Error::Overflow)?)
            .ok_or(Error::Overflow)?;
        check_exact(bytes, expected)?;
        for i in 0..count {
            let off = 4 + i * stride;
            let kb = &bytes[off..off + kw];
            if let Some(prev) = prev_key {
                match prev.cmp(kb) {
                    std::cmp::Ordering::Less => {}
                    std::cmp::Ordering::Equal => return Err(Error::DuplicateKey),
                    std::cmp::Ordering::Greater => return Err(Error::UnsortedKeys),
                }
            }
            prev_key = Some(kb);
            let k = key.decode_key(kb)?;
            let v = val.decode(&bytes[off + kw..off + stride])?;
            out.insert(k, v);
        }
        return Ok(Value::Map(out));
    }
    if count == 0 {
        check_exact(bytes, 4)?;
        return Ok(Value::Map(out));
    }
    let stride = kw.checked_add(4).ok_or(Error::Overflow)?;
    let pstart = 4usize
        .checked_add(count.checked_mul(stride).ok_or(Error::Overflow)?)
        .ok_or(Error::Overflow)?;
    if bytes.len() < pstart {
        return Err(Error::Truncated);
    }
    let plen = bytes.len() - pstart;
    let mut prev_end = 0usize;
    for i in 0..count {
        let off = 4 + i * stride;
        let kb = &bytes[off..off + kw];
        if let Some(prev) = prev_key {
            match prev.cmp(kb) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => return Err(Error::DuplicateKey),
                std::cmp::Ordering::Greater => return Err(Error::UnsortedKeys),
            }
        }
        prev_key = Some(kb);
        let end = read_u32(bytes, off + kw)? as usize;
        if end < prev_end || end > plen {
            return Err(Error::InvalidBoundary);
        }
        let k = key.decode_key(kb)?;
        let v = val.decode(&bytes[pstart + prev_end..pstart + end])?;
        out.insert(k, v);
        prev_end = end;
    }
    if prev_end != plen {
        return Err(Error::InvalidBoundary);
    }
    Ok(Value::Map(out))
}

fn encode_flat_set(key: &KeySchema, keys: &BTreeSet<Key>) -> Result<Vec<u8>, Error> {
    let _kw = key.fixed_width()?.ok_or(Error::InvalidSchema)?;
    let count = u32::try_from(keys.len()).map_err(|_| Error::Overflow)?;
    let mut out = count.to_le_bytes().to_vec();
    let mut prev: Option<Vec<u8>> = None;
    for k in keys {
        let kb = key.encode_key(k)?;
        if let Some(p) = &prev {
            if *p >= kb {
                return Err(Error::UnsortedKeys);
            }
        }
        out.extend_from_slice(&kb);
        prev = Some(kb);
    }
    Ok(out)
}

fn decode_flat_set(key: &KeySchema, bytes: &[u8]) -> Result<Value, Error> {
    let kw = key.fixed_width()?.ok_or(Error::InvalidSchema)?;
    let count = read_u32(bytes, 0)? as usize;
    let expected = 4usize
        .checked_add(count.checked_mul(kw).ok_or(Error::Overflow)?)
        .ok_or(Error::Overflow)?;
    check_exact(bytes, expected)?;
    let mut out = BTreeSet::new();
    let mut prev: Option<&[u8]> = None;
    for i in 0..count {
        let kb = &bytes[4 + i * kw..4 + (i + 1) * kw];
        if let Some(p) = prev {
            match p.cmp(kb) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => return Err(Error::DuplicateKey),
                std::cmp::Ordering::Greater => return Err(Error::UnsortedKeys),
            }
        }
        prev = Some(kb);
        out.insert(key.decode_key(kb)?);
    }
    Ok(Value::Set(out))
}

fn encode_paged_map(
    key: &KeySchema,
    val: Option<&Schema>,
    page_size: u16,
    entries: &BTreeMap<Key, Value>,
) -> Result<Vec<u8>, Error> {
    if !(MIN_PAGE_SIZE..=MAX_PAGE_SIZE).contains(&page_size) {
        return Err(Error::InvalidSchema);
    }
    if entries.is_empty() {
        return Ok(vec![0u8; 4]);
    }
    let n = u16::try_from(entries.len()).map_err(|_| Error::PageCapacity)?;
    let mut wire = Vec::with_capacity(entries.len());
    for (k, v) in entries {
        let kb = key.encode_key(k)?;
        let vb = match val {
            Some(vs) => vs.encode(v)?,
            None => Vec::new(),
        };
        wire.push((kb, vb));
    }
    for i in 1..wire.len() {
        if wire[i - 1].0 >= wire[i].0 {
            return Err(Error::UnsortedKeys);
        }
    }
    let dir_end = 4usize + (n as usize) * 6;
    let mut total = dir_end;
    for (kb, vb) in &wire {
        total = total
            .checked_add(kb.len())
            .and_then(|t| t.checked_add(vb.len()))
            .ok_or(Error::Overflow)?;
    }
    if total > (page_size as usize) - 8 {
        return Err(Error::PageCapacity);
    }
    let mut out = vec![0u8; total];
    out[2..4].copy_from_slice(&n.to_le_bytes());
    let mut cur = dir_end;
    for (i, (kb, vb)) in wire.iter().enumerate() {
        let s = 4 + i * 6;
        out[s..s + 2].copy_from_slice(&(cur as u16).to_le_bytes());
        out[s + 2..s + 4].copy_from_slice(&(kb.len() as u16).to_le_bytes());
        out[s + 4..s + 6].copy_from_slice(&(vb.len() as u16).to_le_bytes());
        out[cur..cur + kb.len()].copy_from_slice(kb);
        out[cur + kb.len()..cur + kb.len() + vb.len()].copy_from_slice(vb);
        cur += kb.len() + vb.len();
    }
    Ok(out)
}

fn check_non_overlapping(spans: &mut [(usize, usize)]) -> Result<(), Error> {
    spans.sort_unstable();
    for pair in spans.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(Error::InvalidBoundary);
        }
    }
    Ok(())
}

fn decode_paged_map(
    key: &KeySchema,
    val: Option<&Schema>,
    page_size: u16,
    bytes: &[u8],
) -> Result<BTreeMap<Key, Value>, Error> {
    if !(MIN_PAGE_SIZE..=MAX_PAGE_SIZE).contains(&page_size) {
        return Err(Error::InvalidSchema);
    }
    if bytes.len() < 4 {
        return Err(Error::Truncated);
    }
    let height = bytes[0];
    if bytes[1] != 0 {
        return Err(Error::InvalidFlags);
    }
    let mut out = BTreeMap::new();
    if height == 0 {
        if bytes.len() > page_size as usize {
            return Err(Error::InvalidBoundary);
        }
        let n = read_u16(bytes, 2)? as usize;
        let dir_end = 4 + n * 6;
        if dir_end > bytes.len() {
            return Err(Error::Truncated);
        }
        let mut cursor = dir_end;
        let mut prev_key: Option<&[u8]> = None;
        for i in 0..n {
            let off = read_u16(bytes, 4 + i * 6)? as usize;
            let klen = read_u16(bytes, 6 + i * 6)? as usize;
            let vlen = read_u16(bytes, 8 + i * 6)? as usize;
            if off != cursor {
                return Err(Error::InvalidBoundary);
            }
            if klen + vlen > bytes.len() - cursor {
                return Err(Error::Truncated);
            }
            let kb = &bytes[cursor..cursor + klen];
            let vb = &bytes[cursor + klen..cursor + klen + vlen];
            if let Some(prev) = prev_key {
                match prev.cmp(kb) {
                    std::cmp::Ordering::Less => {}
                    std::cmp::Ordering::Equal => return Err(Error::DuplicateKey),
                    std::cmp::Ordering::Greater => return Err(Error::UnsortedKeys),
                }
            }
            prev_key = Some(kb);
            let k = key.decode_key(kb)?;
            let v = match val {
                Some(vs) => vs.decode(vb)?,
                None => {
                    if vlen != 0 {
                        return Err(Error::InvalidBoundary);
                    }
                    Value::Bool(false)
                }
            };
            out.insert(k, v);
            cursor += klen + vlen;
        }
        if cursor != bytes.len() {
            return Err(Error::InvalidBoundary);
        }
        return Ok(out);
    }

    if height > MAX_TREE_HEIGHT {
        return Err(Error::DepthExceeded);
    }
    if bytes.len() < 16 {
        return Err(Error::Truncated);
    }
    let hdr_ps = read_u16(bytes, 2)?;
    if hdr_ps != page_size {
        return Err(Error::InvalidBoundary);
    }
    let hdr_count = read_u32(bytes, 4)?;
    let page_count = read_u32(bytes, 8)?;
    let root_page = read_u32(bytes, 12)?;
    let ps = page_size as usize;
    let expected_len = 16usize
        .checked_add(
            (page_count as usize)
                .checked_mul(ps)
                .ok_or(Error::Overflow)?,
        )
        .ok_or(Error::Overflow)?;
    if page_count == 0 || root_page >= page_count || bytes.len() != expected_len {
        return Err(Error::InvalidBoundary);
    }

    struct WalkCtx<'a> {
        bytes: &'a [u8],
        ps: usize,
        page_count: u32,
        key: &'a KeySchema,
        val: Option<&'a Schema>,
        visited: Vec<bool>,
        expected_next_leaf: Option<u32>,
        out: BTreeMap<Key, Value>,
    }

    fn walk(
        ctx: &mut WalkCtx<'_>,
        pid: u32,
        level: u8,
        lo: Option<&[u8]>,
        hi: Option<&[u8]>,
    ) -> Result<(), Error> {
        if pid >= ctx.page_count {
            return Err(Error::InvalidBoundary);
        }
        if ctx.visited[pid as usize] {
            return Err(Error::InvalidBoundary);
        }
        ctx.visited[pid as usize] = true;
        let base = 16 + (pid as usize) * ctx.ps;
        let page = &ctx.bytes[base..base + ctx.ps];

        if level == 0 {
            if page[0] != PAGE_KIND_LEAF || page[1] != 0 {
                return Err(Error::InvalidTag);
            }
            let n = read_u16(page, 2)? as usize;
            let free_lo = read_u16(page, 4)? as usize;
            let free_hi = read_u16(page, 6)? as usize;
            let next_leaf = read_u32(page, 8)?;
            if free_lo != 12 + n * 6 || free_lo > free_hi || free_hi > ctx.ps {
                return Err(Error::InvalidBoundary);
            }
            if next_leaf != NO_PAGE && next_leaf >= ctx.page_count {
                return Err(Error::InvalidBoundary);
            }
            match ctx.expected_next_leaf {
                None => {}
                Some(exp) if exp == pid => {}
                Some(_) => return Err(Error::InvalidBoundary),
            }
            ctx.expected_next_leaf = Some(next_leaf);

            let mut spans = Vec::with_capacity(n);
            let mut prev_key: Option<&[u8]> = None;
            for i in 0..n {
                let s = 12 + i * 6;
                let off = read_u16(page, s)? as usize;
                let klen = read_u16(page, s + 2)? as usize;
                let vlen = read_u16(page, s + 4)? as usize;
                let total = klen + vlen;
                if total > 0 {
                    if off < free_hi || off + total > ctx.ps {
                        return Err(Error::InvalidBoundary);
                    }
                    spans.push((off, off + total));
                } else if off > ctx.ps {
                    return Err(Error::InvalidBoundary);
                }
                let kb = &page[off..off + klen];
                let vb = &page[off + klen..off + total];
                if let Some(prev) = prev_key {
                    match prev.cmp(kb) {
                        std::cmp::Ordering::Less => {}
                        std::cmp::Ordering::Equal => return Err(Error::DuplicateKey),
                        std::cmp::Ordering::Greater => return Err(Error::UnsortedKeys),
                    }
                }
                if let Some(lo_b) = lo {
                    if kb < lo_b {
                        return Err(Error::UnsortedKeys);
                    }
                }
                if let Some(hi_b) = hi {
                    if kb >= hi_b {
                        return Err(Error::UnsortedKeys);
                    }
                }
                prev_key = Some(kb);
                let k = ctx.key.decode_key(kb)?;
                let v = match ctx.val {
                    Some(vs) => vs.decode(vb)?,
                    None => {
                        if vlen != 0 {
                            return Err(Error::InvalidBoundary);
                        }
                        Value::Bool(false)
                    }
                };
                ctx.out.insert(k, v);
            }
            check_non_overlapping(&mut spans)?;
            return Ok(());
        }

        if page[0] != PAGE_KIND_INTERNAL || page[1] != level {
            return Err(Error::InvalidTag);
        }
        let n_keys = read_u16(page, 2)? as usize;
        if n_keys == 0 {
            return Err(Error::InvalidBoundary);
        }
        let dir_end = 8 + n_keys * 8;
        if dir_end > ctx.ps {
            return Err(Error::Truncated);
        }
        let leftmost = read_u32(page, 4)?;
        if leftmost >= ctx.page_count {
            return Err(Error::InvalidBoundary);
        }
        let mut spans = Vec::with_capacity(n_keys);
        let mut keys_meta: Vec<(usize, usize, u32)> = Vec::with_capacity(n_keys);
        let mut prev_key: Option<&[u8]> = None;
        for i in 0..n_keys {
            let s = 8 + i * 8;
            let koff = read_u16(page, s)? as usize;
            let klen = read_u16(page, s + 2)? as usize;
            let rchild = read_u32(page, s + 4)?;
            if rchild >= ctx.page_count {
                return Err(Error::InvalidBoundary);
            }
            if klen > 0 {
                if koff < dir_end || koff + klen > ctx.ps {
                    return Err(Error::InvalidBoundary);
                }
                spans.push((koff, koff + klen));
            } else if koff > ctx.ps {
                return Err(Error::InvalidBoundary);
            }
            let kb = &page[koff..koff + klen];
            let _ = ctx.key.decode_key(kb)?;
            if let Some(prev) = prev_key {
                match prev.cmp(kb) {
                    std::cmp::Ordering::Less => {}
                    std::cmp::Ordering::Equal => return Err(Error::DuplicateKey),
                    std::cmp::Ordering::Greater => return Err(Error::UnsortedKeys),
                }
            }
            if let Some(lo_b) = lo {
                if kb <= lo_b {
                    return Err(Error::UnsortedKeys);
                }
            }
            if let Some(hi_b) = hi {
                if kb >= hi_b {
                    return Err(Error::UnsortedKeys);
                }
            }
            prev_key = Some(kb);
            keys_meta.push((base + koff, base + koff + klen, rchild));
        }
        check_non_overlapping(&mut spans)?;

        for child_idx in 0..=n_keys {
            let (child_pid, clo, chi) = if child_idx == 0 {
                let (ks, ke, _) = keys_meta[0];
                (leftmost, lo, Some(&ctx.bytes[ks..ke]))
            } else {
                let (lks, lke, rchild) = keys_meta[child_idx - 1];
                let chi = if child_idx < n_keys {
                    let (rks, rke, _) = keys_meta[child_idx];
                    Some(&ctx.bytes[rks..rke])
                } else {
                    hi
                };
                (rchild, Some(&ctx.bytes[lks..lke]), chi)
            };
            walk(ctx, child_pid, level - 1, clo, chi)?;
        }
        Ok(())
    }

    let mut ctx = WalkCtx {
        bytes,
        ps,
        page_count,
        key,
        val,
        visited: vec![false; page_count as usize],
        expected_next_leaf: None,
        out: BTreeMap::new(),
    };
    walk(&mut ctx, root_page, height, None, None)?;
    if ctx.expected_next_leaf != Some(NO_PAGE)
        || !ctx.visited.iter().all(|&v| v)
        || ctx.out.len() != hdr_count as usize
    {
        return Err(Error::InvalidBoundary);
    }
    Ok(ctx.out)
}
