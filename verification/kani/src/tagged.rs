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
