//! Bounded tag admission and encoding through the production gateways.

use blubber::{Error, ErrorKind};
use blubber_core::raw::resolve_variant;
use blubber_core::{encoding_leaf, encoding_tagged, Layout, Span};

#[kani::proof]
#[kani::unwind(6)]
fn tagged_variant_resolution() {
    let tag: u8 = kani::any();
    let requested: u8 = kani::any();
    let len = usize::from(kani::any::<u8>() % 4);
    let bytes = [tag, 0, 0];
    let expected = match (len, tag) {
        (0, _) => Err(Error::new(ErrorKind::Truncated, 0)),
        (_, 2..=255) => Err(Error::new(ErrorKind::InvalidTag, 0)),
        (2.., 0) => Err(Error::new(ErrorKind::InvalidBoundary, 1)),
        _ if requested != 1 => Err(ErrorKind::InvalidSchema.into()),
        (_, 0) => Err(ErrorKind::MissingValue.into()),
        _ => Ok(Span {
            start: 1,
            end: len as u32,
        }),
    };
    let layout = Layout::Option {
        value: &Layout::Str,
    };
    let selected = resolve_variant(&bytes[..len], &layout, requested).map(|(span, _)| span);
    assert!(selected == expected);
    let flat = Layout::Flat {
        checked: blubber::__layout_of!(Option<blubber::Str>),
    };
    let selected = resolve_variant(&bytes[..len], &flat, requested).map(|(span, _)| span);
    assert!(selected == expected);
    kani::cover!(
        tag > 1 && requested != 1 && len > 0,
        "stored tag fault precedes selector"
    );
    kani::cover!(
        tag == 1 && requested == 1 && len == 1,
        "empty active payload"
    );
}

#[kani::proof]
#[kani::unwind(5)]
fn tagged_tag_byte_encoder() {
    let tag: u8 = kani::any();
    let payload: [u8; 2] = kani::any();
    let present: bool = kani::any();
    let child = encoding_leaf::raw(&payload);
    let source = present.then_some(&child);
    let mut output = [0xa5; 5];
    let len = encoding_tagged::measure(source).unwrap() as usize;
    assert_eq!(len, if present { 3 } else { 1 });
    encoding_tagged::encode(tag, source, &mut output[1..1 + len]);
    assert_eq!(output[0], 0xa5);
    assert_eq!(output[1], tag);
    if present {
        assert_eq!(output[2..4], payload);
    } else {
        assert_eq!(output[2..4], [0xa5; 2]);
    }
    assert_eq!(output[4], 0xa5);
    kani::cover!(present, "payload written");
    kani::cover!(!present, "unit written");
}

#[kani::proof]
#[kani::unwind(6)]
fn tagged_enum_variant_resolution() {
    const TABLE: [u32; 40] = [
        1, 2, 1, 0, 0, 0, 0, 0, 1, 2, 1, 0, 0, 0, 0, 0, 12, 3, 1, 0, 0, 0, 0, 0, 12, 9, 1, 8, 0, 0,
        0, 0, 11, 0, 2, 2, 0, 16, 0, 0,
    ];
    const FIXED: [u32; 40] = {
        let mut table = TABLE;
        table[33] = 3;
        table
    };
    const LAYOUT: Layout = match blubber_core::certify(&TABLE, 32, blubber_core::MAX_DEPTH) {
        Some(checked) => Layout::Flat { checked },
        None => panic!("invalid variable enum fixture"),
    };
    const FIXED_LAYOUT: Layout = match blubber_core::certify(&FIXED, 32, blubber_core::MAX_DEPTH) {
        Some(checked) => Layout::Flat { checked },
        None => panic!("invalid fixed enum fixture"),
    };
    let tag: u8 = kani::any();
    let requested: u8 = kani::any();
    let len = usize::from(kani::any::<u8>() % 5);
    let bytes = [tag, 0, 0, 0];
    let expected = if len == 0 {
        Err(Error::new(ErrorKind::Truncated, 0))
    } else if tag != 3 && tag != 9 {
        Err(Error::new(ErrorKind::InvalidTag, 0))
    } else if len < 3 {
        Err(Error::new(ErrorKind::Truncated, 1))
    } else if len > 3 {
        Err(Error::new(ErrorKind::InvalidBoundary, 3))
    } else if requested != 3 && requested != 9 {
        Err(ErrorKind::InvalidSchema.into())
    } else if tag != requested {
        Err(ErrorKind::MissingValue.into())
    } else {
        Ok(Span { start: 1, end: 3 })
    };
    let selected = resolve_variant(&bytes[..len], &LAYOUT, requested).map(|(span, _)| span);
    assert!(selected == expected);
    let fixed = resolve_variant(&bytes[..len], &FIXED_LAYOUT, requested).map(|(span, _)| span);
    assert!(fixed == Err(ErrorKind::InvalidSchema.into()));
    kani::cover!(
        len == 3 && tag == 9 && requested == 3,
        "declared tag mismatch"
    );
    kani::cover!(
        len == 2 && tag == 9 && requested == 3,
        "extent fault precedes mismatch"
    );
}

#[kani::proof]
#[kani::unwind(7)]
fn tagged_padded_encoder() {
    let tag: u8 = kani::any();
    let payload: [u8; 2] = kani::any();
    let present: bool = kani::any();
    let child = encoding_leaf::raw(&payload);
    let source = present.then_some(&child);
    let payload_len = if present { 2 } else { 0 };
    let mut output = [0xa5u8; 6];
    encoding_tagged::encode_padded(tag, source, payload_len, &mut output[1..5]);
    assert_eq!(output[0], 0xa5);
    assert_eq!(output[1], tag);
    if present {
        assert_eq!(output[2..4], payload);
        assert_eq!(output[4], 0);
    } else {
        assert_eq!(output[2..5], [0, 0, 0]);
    }
    assert_eq!(output[5], 0xa5);
    kani::cover!(present, "padded payload encoded and trailing zeroed");
    kani::cover!(!present, "padded unit encoded and trailing zeroed");
}

#[kani::proof]
#[kani::unwind(6)]
fn tagged_zero_padding() {
    let bytes: [u8; 4] = kani::any();
    let len: u8 = kani::any();
    kani::assume(len <= 4);
    let region = &bytes[..len as usize];
    let first_nonzero = (0..len as usize).find(|&i| bytes[i] != 0);
    let expected = match first_nonzero {
        None => Ok(()),
        Some(i) => Err(Error::new(ErrorKind::InvalidPadding, i as u32)),
    };
    assert_eq!(blubber_core::check_zero_padding(region), expected);
    kani::cover!(len == 0, "empty padding accepted");
    kani::cover!(
        len > 0 && first_nonzero.is_none(),
        "all-zero padding accepted"
    );
    kani::cover!(first_nonzero == Some(0), "nonzero at index zero rejected");
    kani::cover!(
        matches!(first_nonzero, Some(i) if i > 0),
        "nonzero at later index rejected"
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
enum KaniPaddedTier {
    Empty = 0,
    Flag(bool) = 1,
    Word(u16) = 2,
}

#[kani::proof]
#[kani::unwind(6)]
fn tagged_padded_fixed_enum() {
    use blubber::{Fixed, Schema};
    let bytes: [u8; 3] = kani::any();
    let decoded = KaniPaddedTier::decode(&bytes);
    let partition = blubber_core::partition_enum(&bytes, KaniPaddedTier::LAYOUT);
    let expected_err = match bytes[0] {
        0 => {
            assert!(matches!(partition, Ok(p) if p.tag == 0 && p.payload.is_none()));
            if bytes[1] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 1))
            } else if bytes[2] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 2))
            } else {
                None
            }
        }
        1 => {
            assert!(matches!(
                partition,
                Ok(p) if p.tag == 1
                    && matches!(p.payload, Some((Span { start: 1, end: 2 }, _)))
            ));
            if bytes[1] > 1 {
                Some(Error::new(ErrorKind::InvalidBool, 1))
            } else if bytes[2] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 2))
            } else {
                None
            }
        }
        2 => {
            assert!(matches!(
                partition,
                Ok(p) if p.tag == 2
                    && matches!(p.payload, Some((Span { start: 1, end: 3 }, _)))
            ));
            None
        }
        _ => {
            assert_eq!(partition.err(), Some(Error::new(ErrorKind::InvalidTag, 0)));
            Some(Error::new(ErrorKind::InvalidTag, 0))
        }
    };
    assert_eq!(decoded.err(), expected_err);
    if let Ok(value) = decoded {
        let mut out: [u8; 3] = kani::any();
        value.encode_into(&mut out);
        assert_eq!(out, bytes);
        let mut schema_out: [u8; 3] = kani::any();
        <KaniPaddedTier as Schema>::encode(&value, &mut schema_out);
        assert_eq!(schema_out, bytes);
    }
    kani::cover!(bytes[0] == 0 && expected_err.is_none(), "valid padded unit");
    kani::cover!(
        bytes[0] == 0 && expected_err == Some(Error::new(ErrorKind::InvalidPadding, 2)),
        "unit nonzero pad"
    );
    kani::cover!(
        bytes[0] == 1 && bytes[1] > 1 && bytes[2] != 0,
        "payload fault precedes padding fault"
    );
    kani::cover!(
        bytes[0] == 1 && bytes[1] <= 1 && bytes[2] != 0,
        "flag nonzero pad"
    );
    kani::cover!(bytes[0] == 2, "widest variant accepted");
}

#[kani::proof]
#[kani::unwind(6)]
fn tagged_fixed_option_bool() {
    use blubber::{Fixed, FixedOption, RootSchema, Schema};
    let bytes: [u8; 2] = kani::any();
    let decoded = FixedOption::<bool>::decode(&bytes);
    let flat = Layout::Flat {
        checked: <FixedOption<bool> as RootSchema>::__layout(),
    };
    let expected_err = match bytes[0] {
        0 => {
            if bytes[1] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 1))
            } else {
                None
            }
        }
        1 => {
            if bytes[1] > 1 {
                Some(Error::new(ErrorKind::InvalidBool, 1))
            } else {
                None
            }
        }
        _ => Some(Error::new(ErrorKind::InvalidTag, 0)),
    };
    assert_eq!(decoded.err(), expected_err);
    assert_eq!(
        blubber_core::validate_fixed(&bytes, FixedOption::<bool>::LAYOUT).err(),
        expected_err
    );
    assert_eq!(
        blubber_core::validate_fixed(&bytes, &flat).err(),
        expected_err
    );
    if let Ok(value) = decoded {
        let mut out: [u8; 2] = kani::any();
        value.encode_into(&mut out);
        assert_eq!(out, bytes);
        let mut schema_out: [u8; 2] = kani::any();
        <FixedOption<bool> as Schema>::encode(&value, &mut schema_out);
        assert_eq!(schema_out, bytes);
    }
    kani::cover!(
        bytes[0] == 0 && expected_err.is_none(),
        "valid fixed option bool none"
    );
    kani::cover!(
        bytes[0] == 0 && expected_err == Some(Error::new(ErrorKind::InvalidPadding, 1)),
        "fixed option bool nonzero pad"
    );
    kani::cover!(
        bytes[0] == 1 && expected_err.is_none(),
        "valid fixed option bool some"
    );
    kani::cover!(
        bytes[0] == 1 && expected_err == Some(Error::new(ErrorKind::InvalidBool, 1)),
        "fixed option bool invalid child"
    );
    kani::cover!(bytes[0] >= 2, "fixed option bool invalid tag");
}

#[kani::proof]
#[kani::unwind(6)]
fn tagged_fixed_option_u16() {
    use blubber::{Fixed, FixedOption, RootSchema, Schema};
    let bytes: [u8; 3] = kani::any();
    let decoded = FixedOption::<u16>::decode(&bytes);
    let flat = Layout::Flat {
        checked: <FixedOption<u16> as RootSchema>::__layout(),
    };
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
    assert_eq!(
        blubber_core::validate_fixed(&bytes, &flat).err(),
        expected_err
    );
    if let Ok(value) = decoded {
        let mut out: [u8; 3] = kani::any();
        value.encode_into(&mut out);
        assert_eq!(out, bytes);
        let mut schema_out: [u8; 3] = kani::any();
        <FixedOption<u16> as Schema>::encode(&value, &mut schema_out);
        assert_eq!(schema_out, bytes);
    }
    kani::cover!(
        bytes[0] == 0 && expected_err.is_none(),
        "valid fixed option u16 none"
    );
    kani::cover!(
        bytes[0] == 0 && expected_err == Some(Error::new(ErrorKind::InvalidPadding, 1)),
        "fixed option u16 pad fault at 1"
    );
    kani::cover!(
        bytes[0] == 0 && expected_err == Some(Error::new(ErrorKind::InvalidPadding, 2)),
        "fixed option u16 pad fault at 2"
    );
    kani::cover!(bytes[0] == 1, "valid fixed option u16 some");
    kani::cover!(bytes[0] >= 2, "fixed option u16 invalid tag");
}
