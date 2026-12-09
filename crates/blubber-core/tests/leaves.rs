#![forbid(unsafe_code)]

//! Exact scalar domains, fixed composition, and option tag/extent partitions.

use blubber_core::{
    certify, check_layout, fixed_region, partition_option, validate, validate_fixed, Error,
    ErrorKind, FixedField, Layout, Leaf, Span, VariableField, MAX_DEPTH,
};

static BOOL: Layout = Layout::Leaf(Leaf::Bool);
static WORD: Layout = Layout::Leaf(Leaf::Signed(2));
static RAW: Layout = Layout::Leaf(Leaf::Raw(3));
static STR: Layout = Layout::Str;
static INNER: Layout = Layout::Struct {
    fixed_bytes: 3,
    fixed: &[
        FixedField {
            declaration: 0,
            offset: 0,
            layout: &WORD,
        },
        FixedField {
            declaration: 1,
            offset: 2,
            layout: &BOOL,
        },
    ],
    variable: &[],
};
static OUTER: Layout = Layout::Struct {
    fixed_bytes: 8,
    fixed: &[
        FixedField {
            declaration: 0,
            offset: 0,
            layout: &RAW,
        },
        FixedField {
            declaration: 1,
            offset: 3,
            layout: &BOOL,
        },
        FixedField {
            declaration: 2,
            offset: 4,
            layout: &INNER,
        },
        FixedField {
            declaration: 3,
            offset: 7,
            layout: &BOOL,
        },
    ],
    variable: &[],
};
static CYCLE: Layout = Layout::Option { value: &CYCLE };

fn fault(kind: ErrorKind, offset: u32) -> Error {
    Error::new(kind, offset)
}

#[test]
fn bool_accepts_exactly_two_of_all_256_encodings() {
    for byte in 0..=u8::MAX {
        let expected = if byte <= 1 {
            Ok(())
        } else {
            Err(fault(ErrorKind::InvalidBool, 0))
        };
        assert_eq!(validate_fixed(&[byte], &BOOL), expected);
    }
    assert_eq!(
        validate_fixed(&[], &BOOL),
        Err(fault(ErrorKind::Truncated, 0))
    );
    // Exact extent is checked before the bool bit domain.
    assert_eq!(
        validate_fixed(&[2, 0], &BOOL),
        Err(fault(ErrorKind::InvalidBoundary, 1))
    );
}

#[test]
fn integer_widths_accept_every_byte_at_every_position() {
    for width in [1, 2, 4, 8, 16] {
        for leaf in [Leaf::Unsigned(width), Leaf::Signed(width)] {
            let layout = Layout::Leaf(leaf);
            for position in 0..width as usize {
                for byte in 0..=u8::MAX {
                    let mut bytes = vec![0xff; width as usize];
                    bytes[position] = byte;
                    assert_eq!(validate_fixed(&bytes, &layout), Ok(()));
                }
            }
            for len in 0..width as usize {
                assert_eq!(
                    validate_fixed(&vec![0; len], &layout),
                    Err(fault(ErrorKind::Truncated, 0))
                );
            }
            assert_eq!(
                validate_fixed(&vec![0; width as usize + 1], &layout),
                Err(fault(ErrorKind::InvalidBoundary, width as u32))
            );
        }
    }
}

#[test]
fn raw_arrays_and_pubkeys_have_no_bit_domain_restrictions() {
    for width in [1, 3, 16, 32, 257] {
        let layout = Layout::Leaf(Leaf::Raw(width));
        for byte in 0..=u8::MAX {
            assert_eq!(validate_fixed(&vec![byte; width as usize], &layout), Ok(()));
        }
    }
    assert_eq!(
        validate_fixed(&[], &Layout::Leaf(Leaf::Raw(u32::MAX))),
        Err(fault(ErrorKind::Truncated, 0))
    );
}

#[test]
fn nested_fixed_fields_rebase_the_first_invalid_bool_in_wire_order() {
    for a in [0, 1, 2, 255] {
        for b in [0, 1, 2, 255] {
            for c in [0, 1, 2, 255] {
                // Raw and integer bytes deliberately resemble invalid bools.
                let bytes = [255, 2, 128, a, 254, 253, b, c];
                let first = [(3, a), (6, b), (7, c)]
                    .into_iter()
                    .find(|(_, byte)| *byte > 1);
                let expected = first.map_or(Ok(()), |(offset, _)| {
                    Err(fault(ErrorKind::InvalidBool, offset))
                });
                assert_eq!(validate_fixed(&bytes, &OUTER), expected);
            }
        }
    }
    assert_eq!(
        validate_fixed(&[2; 7], &OUTER),
        Err(fault(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        validate_fixed(&[2; 9], &OUTER),
        Err(fault(ErrorKind::InvalidBoundary, 8))
    );
}

#[test]
fn fixed_struct_rebases_invalid_floats_at_both_widths() {
    static PACKED: Layout = Layout::Struct {
        fixed_bytes: 13,
        fixed: &[
            FixedField {
                declaration: 0,
                offset: 0,
                layout: &Layout::Leaf(Leaf::Raw(1)),
            },
            FixedField {
                declaration: 1,
                offset: 1,
                layout: &Layout::Leaf(Leaf::F32),
            },
            FixedField {
                declaration: 2,
                offset: 5,
                layout: &Layout::Leaf(Leaf::F64),
            },
        ],
        variable: &[],
    };
    let valid = [0; 13];
    assert_eq!(validate_fixed(&valid, &PACKED), Ok(()));
    let invalid32 = 0x7fc0_0001u32.to_le_bytes();
    let invalid64 = 0x7ff8_0000_0000_0001u64.to_le_bytes();
    for (at, invalid) in [(1, &invalid32[..]), (5, &invalid64[..])] {
        let mut bytes = valid;
        bytes[at..at + invalid.len()].copy_from_slice(invalid);
        assert_eq!(
            validate_fixed(&bytes, &PACKED),
            Err(fault(ErrorKind::InvalidFloat, at as u32))
        );
    }
}

#[test]
fn option_tags_none_extent_and_empty_some_are_distinct() {
    let layout = Layout::Option { value: &STR };
    assert_eq!(
        partition_option(&[], &layout),
        Err(fault(ErrorKind::Truncated, 0))
    );
    for tag in 0..=u8::MAX {
        let expected = match tag {
            0 => Ok(None),
            1 => Ok(Some(Span { start: 1, end: 1 })),
            _ => Err(fault(ErrorKind::InvalidTag, 0)),
        };
        assert_eq!(partition_option(&[tag], &layout), expected);
        for len in 2..=6 {
            let mut bytes = vec![0xff; len];
            bytes[0] = tag;
            let expected = match tag {
                0 => Err(fault(ErrorKind::InvalidBoundary, 1)),
                1 => Ok(Some(Span {
                    start: 1,
                    end: len as u32,
                })),
                _ => Err(fault(ErrorKind::InvalidTag, 0)),
            };
            assert_eq!(partition_option(&bytes, &layout), expected);
        }
    }
}

#[test]
fn some_fixed_payload_requires_its_exact_width() {
    for value in [&BOOL, &WORD, &RAW, &INNER, &OUTER] {
        let width = match value {
            Layout::Leaf(Leaf::Bool) => 1,
            Layout::Leaf(Leaf::Signed(n)) => *n as usize,
            Layout::Leaf(Leaf::Raw(n)) => *n as usize,
            Layout::Struct { fixed_bytes, .. } => *fixed_bytes as usize,
            _ => unreachable!(),
        };
        let layout = Layout::Option { value };
        assert_eq!(partition_option(&[0], &layout), Ok(None));
        for len in 0..=width + 2 {
            let mut bytes = vec![0xff; 1 + len];
            bytes[0] = 1;
            let expected = match len.cmp(&width) {
                core::cmp::Ordering::Less => Err(fault(ErrorKind::Truncated, 1)),
                core::cmp::Ordering::Equal => Ok(Some(Span {
                    start: 1,
                    end: bytes.len() as u32,
                })),
                core::cmp::Ordering::Greater => {
                    Err(fault(ErrorKind::InvalidBoundary, 1 + width as u32))
                }
            };
            assert_eq!(partition_option(&bytes, &layout), expected);
        }
    }
    static HUGE: Layout = Layout::Leaf(Leaf::Raw(u32::MAX));
    let layout = Layout::Option { value: &HUGE };
    assert_eq!(partition_option(&[0], &layout), Ok(None));
    assert_eq!(
        partition_option(&[1], &layout),
        Err(fault(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    );
    assert_eq!(
        partition_option(&[2], &layout),
        Err(fault(ErrorKind::InvalidTag, 0))
    );
}

#[test]
fn option_partition_and_fixed_domains_compose_with_one_rebase() {
    let layout = Layout::Option { value: &OUTER };
    let mut bytes = [1, 255, 255, 255, 0, 255, 255, 1, 0];
    for (position, offset) in [(4, 4), (7, 7), (8, 8)] {
        bytes[position] = 2;
        let span = partition_option(&bytes, &layout).unwrap().unwrap();
        let result = validate_fixed(&bytes[span.start as usize..span.end as usize], &OUTER)
            .map_err(|error| error.rebase(span.start));
        assert_eq!(result, Err(fault(ErrorKind::InvalidBool, offset)));
        bytes[position] = 0;
    }
    let layout = Layout::Option { value: &BOOL };
    for byte in 0..=u8::MAX {
        let bytes = [1, byte];
        let span = partition_option(&bytes, &layout).unwrap().unwrap();
        assert_eq!(span, Span { start: 1, end: 2 });
        assert_eq!(validate_fixed(&bytes[1..], &BOOL).is_ok(), byte <= 1);
    }
}

#[test]
fn variable_some_payload_is_parent_delimited_without_early_child_validation() {
    static OPTIONS: Layout = Layout::Option { value: &BOOL };
    static LIST: Layout = Layout::List { element: &BOOL };
    for value in [&OPTIONS, &LIST, &STR] {
        let layout = Layout::Option { value };
        for bytes in [&[1][..], &[1, 2, 255][..]] {
            assert_eq!(
                partition_option(bytes, &layout),
                Ok(Some(Span {
                    start: 1,
                    end: bytes.len() as u32,
                }))
            );
        }
    }
}

#[test]
fn dishonest_metadata_and_wrong_gateway_kinds_are_rejected_before_bytes() {
    static BAD: Layout = Layout::Leaf(Leaf::Raw(0));
    let invalid = fault(ErrorKind::InvalidSchema, Error::NO_OFFSET);
    static MALFORMED: &[Layout] = &[
        BAD,
        Layout::Leaf(Leaf::Unsigned(3)),
        Layout::Leaf(Leaf::Signed(0)),
        Layout::Option { value: &BAD },
        CYCLE,
        Layout::Struct {
            fixed_bytes: 1,
            fixed: &[FixedField {
                declaration: 0,
                offset: 1,
                layout: &BOOL,
            }],
            variable: &[],
        },
        Layout::Struct {
            fixed_bytes: 1,
            fixed: &[FixedField {
                declaration: 0,
                offset: 0,
                layout: &BOOL,
            }],
            variable: &[VariableField {
                declaration: 0,
                layout: &STR,
            }],
        },
    ];
    for layout in MALFORMED {
        assert_eq!(validate_fixed(&[255], layout), Err(invalid));
        assert_eq!(partition_option(&[255], layout), Err(invalid));
        assert_eq!(partition_option(&[], layout), Err(invalid));
    }
    for layout in [&BOOL, &OUTER, &STR] {
        assert_eq!(partition_option(&[0], layout), Err(invalid));
    }
    for layout in [&STR, &Layout::Option { value: &BOOL }] {
        assert_eq!(validate_fixed(&[0], layout), Err(invalid));
    }
}

#[test]
fn maximum_depth_fixed_composition_is_bounded_and_rebases_all_levels() {
    let mut layout = &BOOL;
    for depth in 2..=MAX_DEPTH + 1 {
        let fields = Box::leak(Box::new([FixedField {
            declaration: 0,
            offset: 0,
            layout,
        }]));
        layout = Box::leak(Box::new(Layout::Struct {
            fixed_bytes: 1,
            fixed: fields,
            variable: &[],
        }));
        if depth <= MAX_DEPTH {
            assert_eq!(validate_fixed(&[1], layout), Ok(()));
            assert_eq!(
                validate_fixed(&[255], layout),
                Err(fault(ErrorKind::InvalidBool, 0))
            );
        } else {
            assert_eq!(
                validate_fixed(&[1], layout),
                Err(fault(ErrorKind::InvalidSchema, Error::NO_OFFSET))
            );
        }
    }
}

#[test]
fn check_zero_padding_and_encode_padded_exact_behavior() {
    use blubber_core::{check_zero_padding, encoding_leaf, encoding_tagged};

    assert_eq!(check_zero_padding(&[]), Ok(()));
    assert_eq!(check_zero_padding(&[0, 0, 0, 0]), Ok(()));
    for at in 0..4usize {
        let mut bytes = [0u8; 4];
        bytes[at] = 1;
        bytes[at + 1..].fill(0xff);
        assert_eq!(
            check_zero_padding(&bytes),
            Err(fault(ErrorKind::InvalidPadding, at as u32))
        );
    }

    // encode_padded writes tag, active payload, and zeroes trailing padding without touching frame.
    let mut buf = [0xa5u8; 8];
    encoding_tagged::encode_padded::<encoding_leaf::Array<'_, 1>>(7, None, 0, &mut buf[1..6]);
    assert_eq!(buf, [0xa5, 7, 0, 0, 0, 0, 0xa5, 0xa5]);

    let payload = [0x11, 0x22];
    let source = encoding_leaf::raw(&payload);
    let mut buf = [0xa5u8; 8];
    encoding_tagged::encode_padded(9, Some(&source), 2, &mut buf[1..6]);
    assert_eq!(buf, [0xa5, 9, 0x11, 0x22, 0, 0, 0xa5, 0xa5]);
}

#[test]
fn padded_fixed_enum_certification_and_precedence_table() {
    use blubber_core::{certify, fixed_region, partition_enum, validate};

    // Tier { Empty = 0 (unit), Flag(bool) = 1 (w=1), Wide(u32) = 2 (w=4) }, W = 5, depth = 2.
    #[rustfmt::skip]
    const TIER_WORDS: [u32; 48] = [
        // 0: Bool (w=1, depth=1)
        3, 1, 1, 0, 0, 0, 0, 0,
        // 8: Unsigned(4) (w=4, depth=1)
        1, 4, 1, 0, 0, 0, 0, 0,
        // 16: Variant tag=0, unit
        12, 0, 0, 0, 0, 0, 0, 0,
        // 24: Variant tag=1, child=0 (Bool)
        12, 1, 1, 0, 0, 0, 0, 0,
        // 32: Variant tag=2, child=8 (Unsigned 4)
        12, 2, 1, 8, 0, 0, 0, 0,
        // 40: Enum root (width=5, depth=2, count=3, start=16)
        11, 5, 2, 3, 0, 16, 0, 0,
    ];
    let checked = certify(&TIER_WORDS, 40, MAX_DEPTH).expect("valid padded fixed enum");
    assert!(!checked.is_unrestricted());
    let layout = Layout::Flat { checked };

    // Over-padded (width=6 when max_w=4) and under-padded (width=4) tables must be rejected.
    let mut over_padded = TIER_WORDS;
    over_padded[41] = 6;
    assert!(certify(&over_padded, 40, MAX_DEPTH).is_none());
    let mut under_padded = TIER_WORDS;
    under_padded[41] = 4;
    assert!(certify(&under_padded, 40, MAX_DEPTH).is_none());

    // Exact precedence table (Report 03 §3.4):
    // 1. Short bad tag [0x63]
    assert_eq!(
        fixed_region(&[0x63], &layout),
        Err(fault(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        partition_enum(&[0x63], &layout).err(),
        Some(fault(ErrorKind::InvalidTag, 0))
    );
    assert_eq!(
        validate_fixed(&[0x63], &layout),
        Err(fault(ErrorKind::InvalidTag, 0))
    );
    assert_eq!(
        validate(&[0x63], &layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidTag, 0))
    );

    // 2. Short valid unit [0x00]
    assert_eq!(
        fixed_region(&[0x00], &layout),
        Err(fault(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        partition_enum(&[0x00], &layout).err(),
        Some(fault(ErrorKind::Truncated, 1))
    );
    assert_eq!(
        validate_fixed(&[0x00], &layout),
        Err(fault(ErrorKind::Truncated, 1))
    );
    assert_eq!(
        validate(&[0x00], &layout, MAX_DEPTH),
        Err(fault(ErrorKind::Truncated, 1))
    );

    // 3. Short valid payload [0x01, 0x01, 0x00]
    assert_eq!(
        fixed_region(&[0x01, 0x01, 0x00], &layout),
        Err(fault(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        partition_enum(&[0x01, 0x01, 0x00], &layout).err(),
        Some(fault(ErrorKind::Truncated, 1))
    );
    assert_eq!(
        validate_fixed(&[0x01, 0x01, 0x00], &layout),
        Err(fault(ErrorKind::Truncated, 1))
    );
    assert_eq!(
        validate(&[0x01, 0x01, 0x00], &layout, MAX_DEPTH),
        Err(fault(ErrorKind::Truncated, 1))
    );

    // 4. Overlong [0x00, 0x00, 0x00, 0x00, 0x00, 0xff]
    let over = [0x00, 0x00, 0x00, 0x00, 0x00, 0xff];
    assert_eq!(
        fixed_region(&over, &layout),
        Err(fault(ErrorKind::InvalidBoundary, 5))
    );
    assert_eq!(
        partition_enum(&over, &layout).err(),
        Some(fault(ErrorKind::InvalidBoundary, 5))
    );
    assert_eq!(
        validate_fixed(&over, &layout),
        Err(fault(ErrorKind::InvalidBoundary, 5))
    );
    assert_eq!(
        validate(&over, &layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidBoundary, 5))
    );

    // 5. Exact-width bad tag [0x63, 0, 0, 0, 0]
    let bad_tag = [0x63, 0, 0, 0, 0];
    assert_eq!(
        fixed_region(&bad_tag, &layout),
        Ok(Span { start: 0, end: 5 })
    );
    assert_eq!(
        partition_enum(&bad_tag, &layout).err(),
        Some(fault(ErrorKind::InvalidTag, 0))
    );
    assert_eq!(
        validate_fixed(&bad_tag, &layout),
        Err(fault(ErrorKind::InvalidTag, 0))
    );
    assert_eq!(
        validate(&bad_tag, &layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidTag, 0))
    );

    // 6. Exact-width unit + bad pad [0x00, 0x00, 0x00, 0xff, 0x00]
    let bad_unit_pad = [0x00, 0x00, 0x00, 0xff, 0x00];
    assert_eq!(
        fixed_region(&bad_unit_pad, &layout),
        Ok(Span { start: 0, end: 5 })
    );
    let part = partition_enum(&bad_unit_pad, &layout).unwrap();
    assert_eq!(part.tag, 0);
    assert!(part.payload.is_none());
    assert_eq!(
        validate_fixed(&bad_unit_pad, &layout),
        Err(fault(ErrorKind::InvalidPadding, 3))
    );
    assert_eq!(
        validate(&bad_unit_pad, &layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidPadding, 3))
    );

    // 7. Wire-order precedence: bad bool @ 1 + bad pad @ 2 -> InvalidBool @ 1!
    let bad_bool_and_pad = [0x01, 0x02, 0xff, 0x00, 0x00];
    let part = partition_enum(&bad_bool_and_pad, &layout).unwrap();
    assert_eq!(part.tag, 1);
    assert_eq!(part.payload.unwrap().0, Span { start: 1, end: 2 });
    assert_eq!(
        validate_fixed(&bad_bool_and_pad, &layout),
        Err(fault(ErrorKind::InvalidBool, 1))
    );
    assert_eq!(
        validate(&bad_bool_and_pad, &layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidBool, 1))
    );

    // 8. Valid bool + bad pad @ 4 -> InvalidPadding @ 4!
    let bad_flag_pad = [0x01, 0x01, 0x00, 0x00, 0xff];
    assert_eq!(
        validate_fixed(&bad_flag_pad, &layout),
        Err(fault(ErrorKind::InvalidPadding, 4))
    );
    assert_eq!(
        validate(&bad_flag_pad, &layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidPadding, 4))
    );

    // 9. Valid encodings for all 3 variants
    for valid in [
        [0x00, 0x00, 0x00, 0x00, 0x00],
        [0x01, 0x00, 0x00, 0x00, 0x00],
        [0x01, 0x01, 0x00, 0x00, 0x00],
        [0x02, 0xde, 0xad, 0xbe, 0xef],
    ] {
        assert_eq!(validate_fixed(&valid, &layout), Ok(()));
        assert_eq!(validate(&valid, &layout, MAX_DEPTH), Ok(()));
    }
}

#[test]
fn tag_15_fixed_option_certification_and_unrestricted_exclusion() {
    // Valid Tag 15 wrapping bool: width = 2, depth = 2.
    static OPT_BOOL_WORDS: [u32; 24] = [
        3, 1, 1, 0, 0, 0, 0, 0, // 0: Bool (width=1, depth=1)
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 2, 2, 0, 1, 8, 0, 0, // 16: FixedOption (width=2, depth=2)
    ];
    let checked = certify(&OPT_BOOL_WORDS, 16, MAX_DEPTH).expect("valid tag 15");
    assert!(checked.is_fixed());
    assert!(!checked.is_unrestricted());
    assert_eq!(checked.header(1), 2);
    assert_eq!(checked.header(2), 2);

    // Valid Tag 15 wrapping u32: width = 5, depth = 2, still NOT unrestricted!
    static OPT_U32_WORDS: [u32; 24] = [
        1, 4, 1, 0, 0, 0, 0, 0, // 0: Unsigned(4)
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 5, 2, 0, 1, 8, 0, 0, // 16: FixedOption (width=5, depth=2)
    ];
    let checked_u32 = certify(&OPT_U32_WORDS, 16, MAX_DEPTH).expect("valid tag 15 u32");
    assert!(checked_u32.is_fixed());
    assert!(!checked_u32.is_unrestricted());

    // Fixed struct containing Tag 15 with unrestricted=1 MUST be rejected!
    let bad_unrestricted_struct: [u32; 40] = [
        1, 4, 1, 0, 0, 0, 0, 0, // 0: Unsigned(4)
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 5, 2, 0, 1, 8, 0, 0, // 16: FixedOption<u32>
        10, 0, 0, 16, 0, 0, 0, 0, // 24: Struct field 0 -> 16
        9, 5, 3, 1, 0, 24, 1, 0, // 32: Struct with unrestricted=1 (INVALID!)
    ];
    assert!(certify(&bad_unrestricted_struct, 32, MAX_DEPTH).is_none());

    // Same struct with unrestricted=0 certifies cleanly.
    let mut ok_struct = bad_unrestricted_struct;
    ok_struct[32 + 6] = 0;
    let checked_struct = certify(&ok_struct, 32, MAX_DEPTH).expect("valid struct of tag 15");
    assert!(checked_struct.is_fixed());
    assert!(!checked_struct.is_unrestricted());

    // Reject variable child (Str).
    let var_child: [u32; 24] = [
        5, 0, 1, 0, 0, 0, 0, 0, // 0: Str
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 1, 2, 0, 1, 8, 0, 0, // 16: FixedOption<Str> (INVALID)
    ];
    assert!(certify(&var_child, 16, MAX_DEPTH).is_none());

    // Reject wrong width (width != child_width + 1).
    let bad_width: [u32; 24] = [
        1, 4, 1, 0, 0, 0, 0, 0, // 0: Unsigned(4)
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 6, 2, 0, 1, 8, 0, 0, // 16: width=6 != 5
    ];
    assert!(certify(&bad_width, 16, MAX_DEPTH).is_none());

    // Reject wrong depth (depth != child_depth + 1).
    let bad_depth: [u32; 24] = [
        1, 4, 1, 0, 0, 0, 0, 0, // 0: Unsigned(4)
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 5, 3, 0, 1, 8, 0, 0, // 16: depth=3 != 2
    ];
    assert!(certify(&bad_depth, 16, MAX_DEPTH).is_none());

    // Reject u32::MAX child width overflow.
    let overflow_child: [u32; 24] = [
        4,
        u32::MAX,
        1,
        0,
        0,
        0,
        0,
        0, // 0: Raw(u32::MAX)
        10,
        0,
        0,
        0,
        0,
        0,
        0,
        0, // 8: Field -> 0
        15,
        0,
        2,
        0,
        1,
        8,
        0,
        0, // 16: overflow
    ];
    assert!(certify(&overflow_child, 16, MAX_DEPTH).is_none());

    // Reject depth budget exceeded.
    assert!(certify(&OPT_BOOL_WORDS, 16, 1).is_none());
    assert!(certify(&OPT_BOOL_WORDS, 16, 2).is_some());

    // Reject unflat cyclic Layout::FixedOption without looping.
    static CYC: Layout = Layout::FixedOption {
        width: 2,
        value: &CYC,
    };
    assert_eq!(
        check_layout(&CYC, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    static BAD_UNFLAT_WIDTH: Layout = Layout::FixedOption {
        width: 3,
        value: &BOOL,
    };
    assert_eq!(
        check_layout(&BAD_UNFLAT_WIDTH, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    static BAD_UNFLAT_VAR: Layout = Layout::FixedOption {
        width: 1,
        value: &STR,
    };
    assert_eq!(
        check_layout(&BAD_UNFLAT_VAR, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
}

#[test]
fn fixed_option_validation_precedence_and_depth_budget() {
    static FLAT_WORDS: [u32; 24] = [
        3, 1, 1, 0, 0, 0, 0, 0, // 0: Bool
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 2, 2, 0, 1, 8, 0, 0, // 16: FixedOption<Bool> (width=2)
    ];
    static UNFLAT: Layout = Layout::FixedOption {
        width: 2,
        value: &BOOL,
    };
    let flat = Layout::Flat {
        checked: certify(&FLAT_WORDS, 16, MAX_DEPTH).unwrap(),
    };

    for layout in [flat, UNFLAT] {
        // Length checks.
        assert_eq!(
            validate_fixed(&[], &layout),
            Err(fault(ErrorKind::Truncated, 0))
        );
        assert_eq!(
            validate_fixed(&[0], &layout),
            Err(fault(ErrorKind::Truncated, 0))
        );
        assert_eq!(
            validate_fixed(&[0, 0, 0], &layout),
            Err(fault(ErrorKind::InvalidBoundary, 2))
        );
        assert_eq!(
            validate(&[0], &layout, MAX_DEPTH),
            Err(fault(ErrorKind::Truncated, 0))
        );
        assert_eq!(
            validate(&[0, 0, 0], &layout, MAX_DEPTH),
            Err(fault(ErrorKind::InvalidBoundary, 2))
        );

        // Exact-width None with zero padding passes even at budget = 1.
        assert_eq!(validate_fixed(&[0, 0], &layout), Ok(()));
        assert_eq!(validate(&[0, 0], &layout, MAX_DEPTH), Ok(()));
        assert_eq!(validate(&[0, 0], &layout, 1), Ok(()));
        assert_eq!(
            fixed_region(&[0, 0], &layout),
            Ok(Span { start: 0, end: 2 })
        );

        // Exact-width None with nonzero padding rejects semantically, accepted by fixed_region.
        assert_eq!(
            validate_fixed(&[0, 1], &layout),
            Err(fault(ErrorKind::InvalidPadding, 1))
        );
        assert_eq!(
            validate(&[0, 0xff], &layout, MAX_DEPTH),
            Err(fault(ErrorKind::InvalidPadding, 1))
        );
        assert_eq!(
            fixed_region(&[0, 0xff], &layout),
            Ok(Span { start: 0, end: 2 })
        );

        // Exact-width Some with valid bool passes at budget >= 2, DepthExceeded at budget = 1.
        assert_eq!(validate_fixed(&[1, 0], &layout), Ok(()));
        assert_eq!(validate_fixed(&[1, 1], &layout), Ok(()));
        assert_eq!(validate(&[1, 1], &layout, 2), Ok(()));
        assert_eq!(
            validate(&[1, 1], &layout, 1),
            Err(fault(ErrorKind::DepthExceeded, Error::NO_OFFSET))
        );

        // Exact-width Some with invalid bool faults at offset 1.
        assert_eq!(
            validate_fixed(&[1, 2], &layout),
            Err(fault(ErrorKind::InvalidBool, 1))
        );
        assert_eq!(
            validate(&[1, 2], &layout, MAX_DEPTH),
            Err(fault(ErrorKind::InvalidBool, 1))
        );
        assert_eq!(
            fixed_region(&[1, 2], &layout),
            Ok(Span { start: 0, end: 2 })
        );

        // Invalid tag >= 2 faults at offset 0 in validation.
        for tag in [2u8, 3, 255] {
            assert_eq!(
                validate_fixed(&[tag, 0], &layout),
                Err(fault(ErrorKind::InvalidTag, 0))
            );
            assert_eq!(
                validate(&[tag, 0], &layout, MAX_DEPTH),
                Err(fault(ErrorKind::InvalidTag, 0))
            );
            assert_eq!(
                fixed_region(&[tag, 0], &layout),
                Ok(Span { start: 0, end: 2 })
            );
        }

        // FixedOption is not a variable variant parent.
        assert_eq!(
            blubber_core::raw::resolve_variant(&[1, 1], &layout, 1).err(),
            Some(fault(ErrorKind::InvalidSchema, Error::NO_OFFSET))
        );
    }

    // Multi-byte padding reports the FIRST nonzero byte.
    static OPT_U32_WORDS: [u32; 24] = [
        1, 4, 1, 0, 0, 0, 0, 0, // 0: Unsigned(4)
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 5, 2, 0, 1, 8, 0, 0, // 16: FixedOption<u32>
    ];
    let flat_u32 = Layout::Flat {
        checked: certify(&OPT_U32_WORDS, 16, MAX_DEPTH).unwrap(),
    };
    assert_eq!(
        validate_fixed(&[0, 0, 0, 7, 9], &flat_u32),
        Err(fault(ErrorKind::InvalidPadding, 3))
    );
    assert_eq!(
        validate(&[0, 0, 0, 7, 9], &flat_u32, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidPadding, 3))
    );
}

#[test]
fn fixed_list_and_map_of_tag_15_validate_with_fixed_stride() {
    // List<FixedOption<bool>>: element width = 2, depth = 3.
    static LIST_WORDS: [u32; 40] = [
        3, 1, 1, 0, 0, 0, 0, 0, // 0: Bool
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 2, 2, 0, 1, 8, 0, 0, // 16: FixedOption<Bool>
        10, 0, 0, 16, 0, 0, 0, 0, // 24: Field -> 16
        7, 0, 3, 0, 1, 24, 0, 0, // 32: List<FixedOption<Bool>>
    ];
    let list_layout = Layout::Flat {
        checked: certify(&LIST_WORDS, 32, MAX_DEPTH).unwrap(),
    };
    // 2 elements: None ([0, 0]), Some(true) ([1, 1]) -> total 4 + 4 = 8 bytes.
    let valid_list = [2, 0, 0, 0, 0, 0, 1, 1];
    assert_eq!(validate(&valid_list, &list_layout, MAX_DEPTH), Ok(()));
    // Bad padding in element 0 at offset 4 + 1 = 5.
    assert_eq!(
        validate(&[2, 0, 0, 0, 0, 9, 1, 1], &list_layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidPadding, 5))
    );
    // Bad bool in element 1 at offset 6 + 1 = 7.
    assert_eq!(
        validate(&[2, 0, 0, 0, 0, 0, 1, 2], &list_layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidBool, 7))
    );
    // Bad tag in element 1 at offset 6.
    assert_eq!(
        validate(&[2, 0, 0, 0, 0, 0, 5, 0], &list_layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidTag, 6))
    );

    // Map<u8, FixedOption<bool>>: entry stride = 1 + 2 = 3, depth = 3.
    static MAP_WORDS: [u32; 40] = [
        3, 1, 1, 0, 0, 0, 0, 0, // 0: Bool
        10, 0, 0, 0, 0, 0, 0, 0, // 8: Field -> 0
        15, 2, 2, 0, 1, 8, 0, 0, // 16: FixedOption<Bool>
        10, 0, 0, 16, 0, 0, 0, 0, // 24: Field -> 16
        8, 0, 3, 0, 1, 24, 1, 1, // 32: Map<u8, FixedOption<Bool>>
    ];
    let map_layout = Layout::Flat {
        checked: certify(&MAP_WORDS, 32, MAX_DEPTH).unwrap(),
    };
    let valid_map = [2, 0, 0, 0, 10, 0, 0, 20, 1, 1];
    assert_eq!(validate(&valid_map, &map_layout, MAX_DEPTH), Ok(()));
    assert_eq!(
        validate(&[2, 0, 0, 0, 10, 0, 1, 20, 1, 1], &map_layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidPadding, 6))
    );
    assert_eq!(
        validate(&[2, 0, 0, 0, 10, 0, 0, 20, 1, 2], &map_layout, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidBool, 9))
    );
}
