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

const BLOCK_SIZE: u16 = 32;
const MAX_CHUNK_ITEMS: u16 = 0x7FFF;
const WIDE_CHUNK_FLAG: u16 = 0x8000;
const NARROW_PAYLOAD_LIMIT: usize = 32_767;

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
            Self::Str | Self::Option(_) | Self::List(_) | Self::Map { .. } | Self::Set(_) => {
                Ok(None)
            }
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
            Self::List(_) | Self::Map { .. } | Self::Set(_) => Ok(4),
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
            (Self::List(elem), Value::List(items)) => encode_list(elem, items),
            (Self::Map { key, val }, Value::Map(entries)) => encode_map(key, val, entries),
            (Self::Set(key), Value::Set(keys)) => encode_set(key, keys),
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
            Self::List(elem) => decode_list(elem, bytes),
            Self::Map { key, val } => decode_map(key, val, bytes),
            Self::Set(key) => decode_set(key, bytes),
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

// ============================================================================
// Shared Chunked (`B = 32`) Container Codec
// ============================================================================

fn encode_chunked_raw(items: &[Vec<u8>]) -> Result<Vec<u8>, Error> {
    let count = u32::try_from(items.len()).map_err(|_| Error::Overflow)?;
    if count == 0 {
        return Ok(vec![0u8; 4]);
    }
    let mut chunks = Vec::new();
    let mut chunk_counts = Vec::new();
    for ch in items.chunks(BLOCK_SIZE as usize) {
        let mut plen = 0usize;
        for b in ch {
            plen = plen.checked_add(b.len()).ok_or(Error::Overflow)?;
        }
        let wide = plen > NARROW_PAYLOAD_LIMIT;
        let hdr = (ch.len() as u16) | if wide { WIDE_CHUNK_FLAG } else { 0 };
        let mut cbuf = hdr.to_le_bytes().to_vec();
        let mut cur = 0u32;
        for enc in &ch[..ch.len() - 1] {
            let len = u32::try_from(enc.len()).map_err(|_| Error::Overflow)?;
            cur = cur.checked_add(len).ok_or(Error::Overflow)?;
            if wide {
                cbuf.extend_from_slice(&cur.to_le_bytes());
            } else {
                cbuf.extend_from_slice(&(cur as u16).to_le_bytes());
            }
        }
        for enc in ch {
            cbuf.extend_from_slice(enc);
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

fn decode_chunked_raw(bytes: &[u8]) -> Result<Vec<&[u8]>, Error> {
    let count = read_u32(bytes, 0)?;
    if count == 0 {
        check_exact(bytes, 4)?;
        return Ok(Vec::new());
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
    let mut out = Vec::with_capacity((count as usize).min(bytes.len()));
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
        if chunk.len() < 2 {
            return Err(Error::InvalidBoundary);
        }
        let hdr = read_u16(chunk, 0)?;
        let n = hdr & MAX_CHUNK_ITEMS;
        let wide = (hdr & WIDE_CHUNK_FLAG) != 0;
        if n == 0 || n > BLOCK_SIZE || u32::from(n) != expected_n {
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
            out.push(&payload[iprev..iend]);
            iprev = iend;
        }
        prev_cum = cum;
        prev_end = rel_end;
    }
    Ok(out)
}

// ============================================================================
// Unified List, Map, Set
// ============================================================================

fn encode_list(elem: &Schema, items: &[Value]) -> Result<Vec<u8>, Error> {
    if elem.fixed_width()?.is_some() {
        let count = u32::try_from(items.len()).map_err(|_| Error::Overflow)?;
        let mut out = count.to_le_bytes().to_vec();
        for item in items {
            out.extend_from_slice(&elem.encode(item)?);
        }
        return Ok(out);
    }
    let mut encoded = Vec::with_capacity(items.len());
    for item in items {
        encoded.push(elem.encode(item)?);
    }
    encode_chunked_raw(&encoded)
}

fn decode_list(elem: &Schema, bytes: &[u8]) -> Result<Value, Error> {
    if let Some(w) = elem.fixed_width()? {
        let count = read_u32(bytes, 0)? as usize;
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
    let raw = decode_chunked_raw(bytes)?;
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        out.push(elem.decode(item)?);
    }
    Ok(Value::List(out))
}

fn encode_map(
    key: &KeySchema,
    val: &Schema,
    entries: &BTreeMap<Key, Value>,
) -> Result<Vec<u8>, Error> {
    let kw_opt = key.fixed_width()?;
    let vw_opt = val.fixed_width()?;
    let mut wire: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(entries.len());
    for (k, v) in entries {
        wire.push((key.encode_key(k)?, val.encode(v)?));
    }
    for i in 1..wire.len() {
        if wire[i - 1].0 >= wire[i].0 {
            return Err(Error::UnsortedKeys);
        }
    }
    if kw_opt.is_some() && vw_opt.is_some() {
        let count = u32::try_from(entries.len()).map_err(|_| Error::Overflow)?;
        let mut out = count.to_le_bytes().to_vec();
        for (kb, vb) in wire {
            out.extend_from_slice(&kb);
            out.extend_from_slice(&vb);
        }
        return Ok(out);
    }
    let mut items = Vec::with_capacity(wire.len());
    for (kb, vb) in wire {
        let mut item = Vec::new();
        if kw_opt.is_none() && vw_opt.is_none() {
            let kl = u32::try_from(kb.len()).map_err(|_| Error::Overflow)?;
            if kl <= 254 {
                item.push(kl as u8);
            } else {
                item.push(0xFF);
                item.extend_from_slice(&kl.to_le_bytes());
            }
        }
        item.extend_from_slice(&kb);
        item.extend_from_slice(&vb);
        items.push(item);
    }
    encode_chunked_raw(&items)
}

fn decode_map(key: &KeySchema, val: &Schema, bytes: &[u8]) -> Result<Value, Error> {
    let kw_opt = key.fixed_width()?;
    let vw_opt = val.fixed_width()?;
    let mut out = BTreeMap::new();
    let mut prev_key: Option<&[u8]> = None;

    if let (Some(kw), Some(vw)) = (kw_opt, vw_opt) {
        let count = read_u32(bytes, 0)? as usize;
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
            out.insert(
                key.decode_key(kb)?,
                val.decode(&bytes[off + kw..off + stride])?,
            );
        }
        return Ok(Value::Map(out));
    }

    let raw = decode_chunked_raw(bytes)?;
    for item in raw {
        let (kb, vb) = match (kw_opt, vw_opt) {
            (Some(kw), None) => {
                if item.len() < kw {
                    return Err(Error::Truncated);
                }
                (&item[..kw], &item[kw..])
            }
            (None, Some(vw)) => {
                if item.len() < vw {
                    return Err(Error::Truncated);
                }
                let kl = item.len() - vw;
                (&item[..kl], &item[kl..])
            }
            (None, None) => {
                let &b0 = item.first().ok_or(Error::Truncated)?;
                let (hdr, kl) = if b0 < 0xFF {
                    (1usize, b0 as usize)
                } else {
                    if item.len() < 5 {
                        return Err(Error::Truncated);
                    }
                    let k = read_u32(item, 1)? as usize;
                    if k < 255 {
                        return Err(Error::InvalidBoundary);
                    }
                    (5usize, k)
                };
                let vs = hdr.checked_add(kl).ok_or(Error::Overflow)?;
                if vs > item.len() {
                    return Err(Error::InvalidBoundary);
                }
                (&item[hdr..vs], &item[vs..])
            }
            (Some(_), Some(_)) => unreachable!(),
        };
        if let Some(prev) = prev_key {
            match prev.cmp(kb) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => return Err(Error::DuplicateKey),
                std::cmp::Ordering::Greater => return Err(Error::UnsortedKeys),
            }
        }
        prev_key = Some(kb);
        out.insert(key.decode_key(kb)?, val.decode(vb)?);
    }
    Ok(Value::Map(out))
}

fn encode_set(key: &KeySchema, keys: &BTreeSet<Key>) -> Result<Vec<u8>, Error> {
    let mut wire = Vec::with_capacity(keys.len());
    for k in keys {
        wire.push(key.encode_key(k)?);
    }
    for i in 1..wire.len() {
        if wire[i - 1] >= wire[i] {
            return Err(Error::UnsortedKeys);
        }
    }
    if key.fixed_width()?.is_some() {
        let count = u32::try_from(keys.len()).map_err(|_| Error::Overflow)?;
        let mut out = count.to_le_bytes().to_vec();
        for kb in wire {
            out.extend_from_slice(&kb);
        }
        return Ok(out);
    }
    encode_chunked_raw(&wire)
}

fn decode_set(key: &KeySchema, bytes: &[u8]) -> Result<Value, Error> {
    let mut out = BTreeSet::new();
    let mut prev: Option<&[u8]> = None;
    if let Some(kw) = key.fixed_width()? {
        let count = read_u32(bytes, 0)? as usize;
        let expected = 4usize
            .checked_add(count.checked_mul(kw).ok_or(Error::Overflow)?)
            .ok_or(Error::Overflow)?;
        check_exact(bytes, expected)?;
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
        return Ok(Value::Set(out));
    }
    let raw = decode_chunked_raw(bytes)?;
    for kb in raw {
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
