//! Pruned high-ROI composite codec Kani harnesses (`11` harnesses; primitive integers/bool/address/UTF-8
//! and primitive wire-key order are Verus-proven in `blubber-core::codec`).

use blubber::codecs::{PodFixed, CANONICAL_F32_NAN_BITS, CANONICAL_F64_NAN_BITS};
use blubber::{Error, ErrorKind, Fixed, FixedKey, FixedOption, Key, Schema, Str};
use core::fmt::Debug;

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
        assert_eq!(result, Err(Error::new(ErrorKind::Truncated, len as u32)));
    } else if len > 4 {
        assert_eq!(result, Err(Error::new(ErrorKind::InvalidBoundary, 4)));
    } else {
        let exact: [u8; 4] = bytes[..4].try_into().unwrap();
        let (bits, exp, frac, is_nan_bits, expected_valid) = ieee754_f32_canonical(exact);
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
        assert_eq!(result, Err(Error::new(ErrorKind::Truncated, len as u32)));
    } else if len > 8 {
        assert_eq!(result, Err(Error::new(ErrorKind::InvalidBoundary, 8)));
    } else {
        let exact: [u8; 8] = bytes[..8].try_into().unwrap();
        let (bits, exp, frac, is_nan_bits, expected_valid) = ieee754_f64_canonical(exact);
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
            let exact: [u8; 4] = bytes[1..5].try_into().unwrap();
            let (_, _, _, _, f_ok) = ieee754_f32_canonical(exact);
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
