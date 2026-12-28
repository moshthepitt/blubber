//! Bounded checks of v0.6 sealed codecs: scalars, canonical NaN floats, `FixedOption`,
//! `[T; N]`, zero padding, UTF-8, `FixedKey` order, and `Str` keys.

use blubber::{
    Address, Error, ErrorKind, Fixed, FixedKey, FixedOption, Key, PodFixed, Schema, Str,
    CANONICAL_F32_NAN_BITS, CANONICAL_F64_NAN_BITS,
};
use blubber_core::{check_zero_padding, is_valid_f32_bytes, is_valid_f64_bytes, validate_utf8};
use core::fmt::Debug;

macro_rules! integer_fixed {
    ($name:ident, $ty:ty, $width:literal) => {
        #[kani::proof]
        #[kani::unwind(19)]
        fn $name() {
            let value: $ty = kani::any();
            let mut encoded = [0u8; $width];
            Fixed::encode_into(value, &mut encoded);
            assert_eq!(encoded, value.to_le_bytes());
            assert_eq!(<$ty as PodFixed>::from_exact_bytes(&encoded), value);
            assert_eq!(<$ty>::decode(&encoded), Ok(value));
            let bytes: [u8; 17] = kani::any();
            let len: u8 = kani::any();
            kani::assume(len <= 17);
            let result = <$ty>::decode(&bytes[..len as usize]);
            if len < $width {
                assert_eq!(result, Err(Error::new(ErrorKind::Truncated, len as u32)));
            } else if len > $width {
                assert_eq!(result, Err(Error::new(ErrorKind::InvalidBoundary, $width)));
            } else {
                let exact: [u8; $width] = bytes[..$width].try_into().unwrap();
                assert_eq!(result, Ok(<$ty>::from_le_bytes(exact)));
            }
            kani::cover!(len == $width, "exact width decoded");
            kani::cover!(len < $width, "truncated rejected");
            kani::cover!(len > $width, "trailing rejected");
        }
    };
}

integer_fixed!(codec_u8, u8, 1);
integer_fixed!(codec_u16, u16, 2);
integer_fixed!(codec_u32, u32, 4);
integer_fixed!(codec_u64, u64, 8);
integer_fixed!(codec_u128, u128, 16);
integer_fixed!(codec_i8, i8, 1);
integer_fixed!(codec_i16, i16, 2);
integer_fixed!(codec_i32, i32, 4);
integer_fixed!(codec_i64, i64, 8);
integer_fixed!(codec_i128, i128, 16);

#[kani::proof]
#[kani::unwind(4)]
fn codec_bool() {
    let bytes: [u8; 3] = kani::any();
    let len: u8 = kani::any();
    kani::assume(len <= 3);
    let region = &bytes[..len as usize];
    let decoded = bool::decode(region);
    assert_eq!(decoded.is_ok(), len == 1 && bytes[0] <= 1);
    if let Ok(value) = decoded {
        let mut encoded = [0u8; 1];
        value.encode_into(&mut encoded);
        assert_eq!(encoded, [bytes[0]]);
    } else if len == 0 {
        assert_eq!(decoded, Err(Error::new(ErrorKind::Truncated, 0)));
    } else if len > 1 {
        assert_eq!(decoded, Err(Error::new(ErrorKind::InvalidBoundary, 1)));
    } else {
        assert_eq!(decoded, Err(Error::new(ErrorKind::InvalidBool, 0)));
    }
    kani::cover!(len == 1 && bytes[0] == 1, "bool true decoded");
    kani::cover!(len == 1 && bytes[0] > 1, "invalid bool rejected");
}

#[kani::proof]
#[kani::unwind(35)]
fn codec_address() {
    let raw: [u8; 32] = kani::any();
    let addr = Address::new_from_array(raw);
    let mut encoded = [0u8; 32];
    addr.encode_into(&mut encoded);
    assert_eq!(encoded, raw);
    assert_eq!(Address::from_exact_bytes(&encoded), addr);
    assert_eq!(Address::decode(&encoded), Ok(addr));
    assert_eq!(
        Address::decode(&encoded[..31]),
        Err(Error::new(ErrorKind::Truncated, 31))
    );
    kani::cover!(raw[0] == 0xFF && raw[31] == 0x01, "address roundtrip");
}

fn ieee754_f32_canonical(exact: [u8; 4]) -> (u32, u32, u32, bool, bool) {
    let bits = u32::from_le_bytes(exact);
    let exp = (bits >> 23) & 0xff;
    let frac = bits & 0x007f_ffff;
    let is_nan_bits = exp == 0xff && frac != 0;
    assert_eq!(is_nan_bits, f32::from_bits(bits).is_nan());
    let expected_valid = !is_nan_bits || bits == CANONICAL_F32_NAN_BITS;
    (bits, exp, frac, is_nan_bits, expected_valid)
}

fn ieee754_f64_canonical(exact: [u8; 8]) -> (u64, u64, u64, bool, bool) {
    let bits = u64::from_le_bytes(exact);
    let exp = (bits >> 52) & 0x7ff;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let is_nan_bits = exp == 0x7ff && frac != 0;
    assert_eq!(is_nan_bits, f64::from_bits(bits).is_nan());
    let expected_valid = !is_nan_bits || bits == CANONICAL_F64_NAN_BITS;
    (bits, exp, frac, is_nan_bits, expected_valid)
}

#[kani::proof]
#[kani::unwind(6)]
fn codec_f32_canonical_nan() {
    let value: f32 = kani::any();
    let mut encoded = [0u8; 4];
    value.encode_into(&mut encoded);
    if value.is_nan() {
        assert_eq!(encoded, CANONICAL_F32_NAN_BITS.to_le_bytes());
    } else {
        assert_eq!(encoded, value.to_bits().to_le_bytes());
    }
    let round = f32::decode(&encoded).unwrap();
    if value.is_nan() {
        assert_eq!(round.to_bits(), CANONICAL_F32_NAN_BITS);
    } else {
        assert_eq!(round.to_bits(), value.to_bits());
    }

    let bytes: [u8; 5] = kani::any();
    let len: u8 = kani::any();
    kani::assume(len <= 5);
    let region = &bytes[..len as usize];
    let result = f32::decode(region);
    if len < 4 {
        assert!(!is_valid_f32_bytes(region));
        assert_eq!(result, Err(Error::new(ErrorKind::Truncated, len as u32)));
    } else if len > 4 {
        assert!(!is_valid_f32_bytes(region));
        assert_eq!(result, Err(Error::new(ErrorKind::InvalidBoundary, 4)));
    } else {
        let exact: [u8; 4] = bytes[..4].try_into().unwrap();
        let (bits, exp, frac, is_nan_bits, expected_valid) = ieee754_f32_canonical(exact);
        assert_eq!(is_valid_f32_bytes(&exact), expected_valid);
        assert_eq!(<f32 as Schema>::validate(&exact).is_ok(), expected_valid);
        match result {
            Ok(decoded) => {
                assert!(expected_valid);
                assert_eq!(decoded.to_bits(), bits);
            }
            Err(err) => {
                assert!(!expected_valid);
                assert_eq!(err, Error::new(ErrorKind::InvalidFloat, 0));
            }
        }
        kani::cover!(bits == 0x0000_0000, "positive zero accepted");
        kani::cover!(bits == 0x8000_0000, "negative zero preserved");
        kani::cover!(exp == 0 && frac != 0, "subnormal accepted");
        kani::cover!(exp == 0xff && frac == 0, "infinity accepted");
        kani::cover!(
            bits == CANONICAL_F32_NAN_BITS,
            "canonical quiet NaN accepted"
        );
        kani::cover!(is_nan_bits && !expected_valid, "non-canonical NaN rejected");
    }
}

#[kani::proof]
#[kani::unwind(10)]
fn codec_f64_canonical_nan() {
    let value: f64 = kani::any();
    let mut encoded = [0u8; 8];
    value.encode_into(&mut encoded);
    if value.is_nan() {
        assert_eq!(encoded, CANONICAL_F64_NAN_BITS.to_le_bytes());
    } else {
        assert_eq!(encoded, value.to_bits().to_le_bytes());
    }
    let round = f64::decode(&encoded).unwrap();
    if value.is_nan() {
        assert_eq!(round.to_bits(), CANONICAL_F64_NAN_BITS);
    } else {
        assert_eq!(round.to_bits(), value.to_bits());
    }

    let bytes: [u8; 9] = kani::any();
    let len: u8 = kani::any();
    kani::assume(len <= 9);
    let region = &bytes[..len as usize];
    let result = f64::decode(region);
    if len < 8 {
        assert!(!is_valid_f64_bytes(region));
        assert_eq!(result, Err(Error::new(ErrorKind::Truncated, len as u32)));
    } else if len > 8 {
        assert!(!is_valid_f64_bytes(region));
        assert_eq!(result, Err(Error::new(ErrorKind::InvalidBoundary, 8)));
    } else {
        let exact: [u8; 8] = bytes[..8].try_into().unwrap();
        let (bits, exp, frac, is_nan_bits, expected_valid) = ieee754_f64_canonical(exact);
        assert_eq!(is_valid_f64_bytes(&exact), expected_valid);
        assert_eq!(<f64 as Schema>::validate(&exact).is_ok(), expected_valid);
        match result {
            Ok(decoded) => {
                assert!(expected_valid);
                assert_eq!(decoded.to_bits(), bits);
            }
            Err(err) => {
                assert!(!expected_valid);
                assert_eq!(err, Error::new(ErrorKind::InvalidFloat, 0));
            }
        }
        kani::cover!(bits == 0x0000_0000_0000_0000, "positive zero accepted");
        kani::cover!(bits == 0x8000_0000_0000_0000, "negative zero preserved");
        kani::cover!(exp == 0 && frac != 0, "subnormal accepted");
        kani::cover!(exp == 0x7ff && frac == 0, "infinity accepted");
        kani::cover!(
            bits == CANONICAL_F64_NAN_BITS,
            "canonical quiet NaN accepted"
        );
        kani::cover!(is_nan_bits && !expected_valid, "non-canonical NaN rejected");
    }
}

#[kani::proof]
#[kani::unwind(6)]
fn codec_fixed_option_bool() {
    let bytes: [u8; 2] = kani::any();
    let decoded = FixedOption::<bool>::decode(&bytes);
    let expected_err = match bytes[0] {
        0 => (bytes[1] != 0).then_some(Error::new(ErrorKind::InvalidPadding, 1)),
        1 => (bytes[1] > 1).then_some(Error::new(ErrorKind::InvalidBool, 1)),
        _ => Some(Error::new(ErrorKind::InvalidTag, 0)),
    };
    assert_eq!(decoded.err(), expected_err);
    assert_eq!(
        <FixedOption<bool> as Schema>::validate(&bytes).err(),
        expected_err
    );
    if let Ok(value) = decoded {
        let mut out: [u8; 2] = kani::any();
        value.encode_into(&mut out);
        assert_eq!(out, bytes);
        let mut schema_out: [u8; 2] = kani::any();
        <FixedOption<bool> as Schema>::encode(&value, &mut schema_out).unwrap();
        assert_eq!(schema_out, bytes);
    }
    kani::cover!(bytes[0] == 0 && expected_err.is_none(), "none valid");
    kani::cover!(bytes[0] == 0 && bytes[1] != 0, "none nonzero pad");
    kani::cover!(bytes[0] == 1 && bytes[1] <= 1, "some valid");
    kani::cover!(bytes[0] == 1 && bytes[1] > 1, "some invalid bool");
    kani::cover!(bytes[0] >= 2, "invalid tag");
}

#[kani::proof]
#[kani::unwind(6)]
fn codec_fixed_option_u16() {
    let bytes: [u8; 3] = kani::any();
    let decoded = FixedOption::<u16>::decode(&bytes);
    let expected_err = match bytes[0] {
        0 => {
            if bytes[1] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 1))
            } else if bytes[2] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 2))
            } else {
                None
            }
        }
        1 => None,
        _ => Some(Error::new(ErrorKind::InvalidTag, 0)),
    };
    assert_eq!(decoded.err(), expected_err);
    if let Ok(value) = decoded {
        let mut out: [u8; 3] = kani::any();
        value.encode_into(&mut out);
        assert_eq!(out, bytes);
    }
    kani::cover!(bytes[0] == 0 && expected_err.is_none(), "u16 none valid");
    kani::cover!(bytes[0] == 0 && bytes[1] != 0, "u16 pad fault at 1");
    kani::cover!(bytes[0] == 1, "u16 some valid");
    kani::cover!(bytes[0] >= 2, "u16 invalid tag");
}

#[kani::proof]
#[kani::unwind(8)]
fn codec_fixed_option_u32() {
    let present: bool = kani::any();
    let inner: u32 = kani::any();
    let opt = if present {
        FixedOption::some(inner)
    } else {
        FixedOption::none()
    };
    let mut wire = [0xAAu8; 5];
    opt.encode_into(&mut wire);
    assert_eq!(FixedOption::<u32>::decode(&wire), Ok(opt));
    if !present {
        assert_eq!(wire, [0, 0, 0, 0, 0]);
    }
    kani::cover!(present, "u32 fixed option some roundtrip");
    kani::cover!(!present, "u32 fixed option none zero-filled");
}

#[kani::proof]
#[kani::unwind(8)]
fn codec_fixed_option_f32() {
    let bytes: [u8; 5] = kani::any();
    let decoded = FixedOption::<f32>::decode(&bytes);
    match bytes[0] {
        0 => {
            let pad_ok = bytes[1..5] == [0; 4];
            assert_eq!(decoded.is_ok(), pad_ok);
        }
        1 => {
            let f_ok = is_valid_f32_bytes(&bytes[1..5]);
            assert_eq!(decoded.is_ok(), f_ok);
            if !f_ok {
                assert_eq!(decoded.err(), Some(Error::new(ErrorKind::InvalidFloat, 1)));
            }
        }
        _ => assert_eq!(decoded.err(), Some(Error::new(ErrorKind::InvalidTag, 0))),
    }
    kani::cover!(
        bytes[0] == 1 && decoded.is_err(),
        "rebased InvalidFloat at 1"
    );
    kani::cover!(bytes[0] == 1 && decoded.is_ok(), "valid Some(f32)");
}

#[kani::proof]
#[kani::unwind(8)]
fn codec_array_pod_u16_3() {
    let values: [u16; 3] = kani::any();
    let mut wire = [0u8; 6];
    values.encode_into(&mut wire);
    assert_eq!(<[u16; 3] as PodFixed>::from_exact_bytes(&wire), values);
    assert_eq!(<[u16; 3]>::decode(&wire), Ok(values));
    assert_eq!(<[u16; 3] as Schema>::validate(&wire), Ok(()));
    assert_eq!(
        <[u16; 3]>::decode(&wire[..5]),
        Err(Error::new(ErrorKind::Truncated, 5))
    );
    kani::cover!(values[0] != values[2], "pod array roundtrip");
}

#[kani::proof]
#[kani::unwind(8)]
fn codec_array_constrained_bool_3() {
    let raw: [u8; 3] = kani::any();
    let dec = <[bool; 3] as Fixed>::decode(&raw);
    let first_bad = if raw[0] > 1 {
        Some(0u32)
    } else if raw[1] > 1 {
        Some(1u32)
    } else if raw[2] > 1 {
        Some(2u32)
    } else {
        None
    };
    match first_bad {
        None => {
            let arr = dec.unwrap();
            let mut out = [0u8; 3];
            arr.encode_into(&mut out);
            assert_eq!(out, raw);
        }
        Some(off) => assert_eq!(dec, Err(Error::new(ErrorKind::InvalidBool, off))),
    }
    kani::cover!(first_bad.is_none(), "valid [bool; 3] accepted");
    kani::cover!(first_bad == Some(2), "element-2 fault rebased to 2");
}

#[kani::proof]
#[kani::unwind(6)]
fn codec_array_nested_fixed_option() {
    let raw: [u8; 4] = kani::any();
    let dec = <[FixedOption<bool>; 2] as Fixed>::decode(&raw);
    let ok0 = FixedOption::<bool>::decode(&raw[0..2]).is_ok();
    let ok1 = FixedOption::<bool>::decode(&raw[2..4]).is_ok();
    assert_eq!(dec.is_ok(), ok0 && ok1);
    if let Ok(arr) = dec {
        let mut out = [0u8; 4];
        arr.encode_into(&mut out);
        assert_eq!(out, raw);
    }
    kani::cover!(ok0 && !ok1, "second element fault detected");
    kani::cover!(ok0 && ok1, "both FixedOption<bool> elements valid");
}

#[kani::proof]
#[kani::unwind(6)]
fn codec_zero_padding() {
    let bytes: [u8; 4] = kani::any();
    let len: u8 = kani::any();
    kani::assume(len <= 4);
    let region = &bytes[..len as usize];
    let first_nonzero = (0..len as usize).find(|&i| bytes[i] != 0);
    let expected = match first_nonzero {
        None => Ok(()),
        Some(i) => Err(Error::new(ErrorKind::InvalidPadding, i as u32)),
    };
    assert_eq!(check_zero_padding(region), expected);
    kani::cover!(len == 0, "empty padding accepted");
    kani::cover!(
        len > 0 && first_nonzero.is_none(),
        "all-zero padding accepted"
    );
    kani::cover!(first_nonzero == Some(0), "nonzero at index 0 rejected");
    kani::cover!(
        matches!(first_nonzero, Some(i) if i > 0),
        "nonzero at later index rejected"
    );
}

macro_rules! utf8_proof {
    ($name:ident, 0) => {
        #[kani::proof]
        #[kani::unwind(10)]
        fn $name() {
            let bytes: [u8; 0] = kani::any();
            let expected = core::str::from_utf8(&bytes)
                .map(|_| ())
                .map_err(|error| Error::new(ErrorKind::InvalidUtf8, error.valid_up_to() as u32));
            assert_eq!(validate_utf8(&bytes), expected);
            kani::cover!(expected.is_ok(), "empty utf8 accepted");
        }
    };
    ($name:ident, $n:literal) => {
        #[kani::proof]
        #[kani::unwind(10)]
        fn $name() {
            let bytes: [u8; $n] = kani::any();
            let expected = core::str::from_utf8(&bytes)
                .map(|_| ())
                .map_err(|error| Error::new(ErrorKind::InvalidUtf8, error.valid_up_to() as u32));
            assert_eq!(validate_utf8(&bytes), expected);
            kani::cover!(expected.is_ok(), "valid utf8 accepted");
            kani::cover!(expected.is_err(), "invalid utf8 rejected");
        }
    };
}

utf8_proof!(codec_utf8_0, 0);
utf8_proof!(codec_utf8_1, 1);
utf8_proof!(codec_utf8_2, 2);
utf8_proof!(codec_utf8_3, 3);
utf8_proof!(codec_utf8_4, 4);
utf8_proof!(codec_utf8_5, 5);
utf8_proof!(codec_utf8_6, 6);
utf8_proof!(codec_utf8_7, 7);
utf8_proof!(codec_utf8_8, 8);

fn check_key_pair<T: FixedKey + Debug>(left: T, right: T) {
    let size = T::SIZE as usize;
    let mut left_bytes = [0u8; 64];
    let mut right_bytes = [0u8; 64];
    left.encode_key(&mut left_bytes[..size]);
    right.encode_key(&mut right_bytes[..size]);
    assert_eq!(
        left.cmp(&right),
        left_bytes[..size].cmp(&right_bytes[..size])
    );
    assert_eq!(left == right, left_bytes[..size] == right_bytes[..size]);
    assert_eq!(T::decode_fixed_key(&left_bytes[..size]), Ok(left));
    assert_eq!(T::decode_fixed_key(&right_bytes[..size]), Ok(right));
    assert_eq!(T::validate_key(&left_bytes[..size]), Ok(()));
    assert_eq!(T::validate_key(&right_bytes[..size]), Ok(()));
    kani::cover!(left < right, "strictly ascending key pair");
    kani::cover!(left == right, "equal key pair");
    kani::cover!(left > right, "strictly descending key pair");
}

macro_rules! numeric_key {
    ($name:ident, $ty:ty) => {
        #[kani::proof]
        #[kani::unwind(18)]
        fn $name() {
            let left: $ty = kani::any();
            let right: $ty = kani::any();
            check_key_pair(left, right);
        }
    };
}

numeric_key!(key_u8, u8);
numeric_key!(key_u16, u16);
numeric_key!(key_u32, u32);
numeric_key!(key_u64, u64);
numeric_key!(key_u128, u128);
numeric_key!(key_i8, i8);
numeric_key!(key_i16, i16);
numeric_key!(key_i32, i32);
numeric_key!(key_i64, i64);
numeric_key!(key_i128, i128);

#[kani::proof]
#[kani::unwind(3)]
fn key_bool() {
    check_key_pair(kani::any::<bool>(), kani::any::<bool>());
    let byte: u8 = kani::any();
    let decoded = bool::decode_fixed_key(&[byte]);
    assert_eq!(decoded.is_ok(), byte <= 1);
    if let Ok(value) = decoded {
        let mut out = [0u8; 1];
        value.encode_key(&mut out);
        assert_eq!(out, [byte]);
    }
    kani::cover!(byte > 1, "invalid bool key rejected");
}

#[kani::proof]
#[kani::unwind(34)]
fn key_address() {
    let a_bytes: [u8; 32] = kani::any();
    let b_bytes: [u8; 32] = kani::any();
    let a = Address::new_from_array(a_bytes);
    let b = Address::new_from_array(b_bytes);
    check_key_pair(a, b);
    assert_eq!(a.as_key_bytes(), Some(a_bytes.as_slice()));
}

macro_rules! array_key {
    ($name:ident, $width:literal, $unwind:literal) => {
        #[kani::proof]
        #[kani::unwind($unwind)]
        fn $name() {
            let left: [u8; $width] = kani::any();
            let right: [u8; $width] = kani::any();
            check_key_pair(left, right);
            let mut enc = [0u8; $width];
            left.encode_key(&mut enc);
            assert_eq!(enc, left);
        }
    };
}

array_key!(key_array_1, 1, 3);
array_key!(key_array_2, 2, 4);
array_key!(key_array_4, 4, 6);
array_key!(key_array_16, 16, 18);
array_key!(key_array_32, 32, 34);

#[kani::proof]
#[kani::unwind(6)]
fn key_array_u16_order() {
    let left: [u16; 2] = kani::any();
    let right: [u16; 2] = kani::any();
    check_key_pair(left, right);
}

#[kani::proof]
#[kani::unwind(6)]
fn key_str_utf8_domain() {
    let bytes: [u8; 4] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 4);
    let slice = &bytes[..len];
    let ok = core::str::from_utf8(slice).is_ok();
    assert_eq!(<Str as Key>::validate_key(slice).is_ok(), ok);
    let decoded = <Str as Key>::decode_key(slice);
    assert_eq!(decoded.is_ok(), ok);
    if let Ok(s) = decoded {
        assert_eq!(<Str as Key>::encoded_key_len(s), Ok(len as u32));
        let mut out = [0u8; 4];
        <Str as Key>::encode_key_into(s, &mut out[..len]).unwrap();
        assert_eq!(&out[..len], slice);
    }
    kani::cover!(ok && len > 0, "valid non-empty Str key");
    kani::cover!(!ok, "invalid UTF-8 Str key rejected");
}
