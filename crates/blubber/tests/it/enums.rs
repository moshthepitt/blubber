//! Const-built enum tables and their exact wire regions.

use blubber::__private::{Cons, Nil, ProjectField, ProjectVariant, Projection, SchemaList};
use blubber::identity::{account_identity, WireDescriptor, WireVariant};
use blubber::{
    AccountSchema, Error, ErrorKind, Kind, List, ReadStorage, RootSchema, Schema, SliceStore, Str,
    View, WriteStorage,
};
use blubber_core::{
    certify, check_layout, fixed_region, partition_enum, validate, validate_fixed, FixedField,
    Layout, Span, VariableField, MAX_DEPTH,
};
#[cfg(feature = "alloc")]
use core::convert::Infallible;

macro_rules! schema_fixture {
    ($name:ident, $kind:ident, $width:literal, $count:literal, $children:ty, $header:expr) => {
        struct $name;
        impl Schema for $name {
            const KIND: Kind = Kind::$kind;
            const FIXED_SIZE: Option<u32> = match $width {
                0 => None,
                n => Some(n),
            };
            const MIN_SIZE: u32 = match $width {
                0 => 1,
                n => n,
            };
            const LAYOUT: &'static Layout = &Layout::Flat {
                checked: blubber::__layout_of!($name),
            };
            const __LEN: usize = <$children as SchemaList>::LEN + 8 * ($count + 1);
            const __HEADER: &'static [u32] = $header;
            const __PROJECT_FIELDS: bool = Self::__HEADER[0] == 9;
            type __Children = $children;
            type Read<'a> = View<'a>;
            type Mut<'a> = Projection<'a, Self>;
            type Init<'a> = &'a [u8];
            type Removed = ();
            fn read(view: View<'_>) -> blubber::Result<View<'_>> {
                view.validate()?;
                Ok(view)
            }
            fn read_removed(view: View<'_>) -> blubber::Result<()> {
                view.validate()
            }
            fn project(edit: Projection<'_, Self>) -> Projection<'_, Self> {
                edit
            }
            fn measure(init: &&[u8]) -> blubber::Result<u32> {
                validate(init, Self::LAYOUT, MAX_DEPTH)?;
                blubber_core::checked_u32(init.len())
            }
            fn encode(init: &&[u8], destination: &mut [u8]) {
                destination.copy_from_slice(init);
            }
        }
        #[cfg(feature = "alloc")]
        impl blubber::OwnedSchema for $name {
            type Owned = Infallible;
            fn measure_owned(value: &Self::Owned) -> blubber::Result<u32> {
                match *value {}
            }
            fn encode_owned(value: &Self::Owned, _: &mut [u8]) {
                match *value {}
            }
            fn decode_owned(_: View<'_>) -> blubber::Result<Self::Owned> {
                Err(ErrorKind::InvalidSchema.into())
            }
        }
        impl RootSchema for $name {
            fn __layout() -> blubber_core::CheckedLayout<'static> {
                blubber::__layout_of!($name)
            }
        }
        impl AccountSchema for $name {
            const DISCRIMINATOR: [u8; 8] = *b"enumtest";
            const DISCRIMINATOR_OVERRIDE: Option<[u8; 8]> = Some(Self::DISCRIMINATOR);
            const NAMESPACE: &'static str = "test:enum-edit";
            const SEMANTIC_EPOCH: u32 = 0;
            const WIRE_DESCRIPTOR_BYTES: &'static [u8] = &[];
            const MIN_ACCOUNT_LEN: u32 = 12 + Self::MIN_SIZE;

            fn __read_account(bytes: &[u8], checked: bool) -> blubber::Result<View<'_>> {
                if checked {
                    View::load::<Self>(bytes, Self::DISCRIMINATOR)
                } else {
                    View::load_trusted::<Self>(bytes, Self::DISCRIMINATOR)
                }
            }
        }
    };
}

#[blubber::schema]
struct Queued {
    owner: [u8; 32],
    note: Str,
    bids: List<u64>,
}

schema_fixture!(OrderState, Variable, 0, 3, Cons<u64, Cons<Queued, Nil>>,
    &[11, 0, 0, 3, 0, 0, 0, 0, 0, 0, 1, 1, 2, 1]);
schema_fixture!(Label, Variable, 0, 2, Cons<Str, Nil>, &[11, 0, 0, 2, 0, 0, 0, 0, 0, 0, 7, 1]);
schema_fixture!(Price, Fixed, 3, 2, Cons<u16, Cons<u16, Nil>>, &[11, 3, 0, 2, 0, 0, 0, 0, 3, 1, 9, 1]);
schema_fixture!(
    Status,
    Fixed,
    1,
    3,
    Nil,
    &[11, 1, 0, 3, 0, 0, 0, 0, 0, 0, 7, 0, 255, 0]
);
schema_fixture!(Flag, Fixed, 2, 1, Cons<bool, Nil>, &[11, 2, 0, 1, 0, 0, 0, 0, 3, 1]);
schema_fixture!(PackedPrice, Fixed, 4, 2, Cons<u8, Cons<Price, Nil>>, &[9, 4, 0, 2, 0, 0, 0, 0, 0, 0, 1, 1]);

schema_fixture!(VariablePrice, Variable, 0, 2, Cons<u16, Cons<u16, Nil>>,
    &[11, 0, 0, 2, 0, 0, 0, 0, 3, 1, 9, 1]);
schema_fixture!(LabelAndText, Variable, 0, 2, Cons<Label, Cons<Str, Nil>>,
    &[9, 0, 0, 0, 2, 0, 0, 0, 0, 0, 1, 0]);
schema_fixture!(
    TailPrices,
    Variable,
    0,
    1,
    Cons<List<Price>, Nil>,
    &[9, 0, 0, 0, 1, 0, 0, 0, 0, 0]
);
schema_fixture!(
    PricesAndText,
    Variable,
    0,
    2,
    Cons<List<Price>, Cons<Str, Nil>>,
    &[9, 0, 0, 0, 2, 0, 0, 0, 0, 0, 1, 0]
);
schema_fixture!(
    TailLabels,
    Variable,
    0,
    1,
    Cons<List<Label>, Nil>,
    &[9, 0, 0, 0, 1, 0, 0, 0, 0, 0]
);

macro_rules! first_variable {
    ($owner:ty, $field:ty) => {
        impl ProjectField<0> for $owner {
            type Field = $field;
            const FIXED: Option<(u16, u32)> = None;
            const VARIABLE: u16 = 0;
            const PARENT: Option<blubber_core::CheckedLayout<'static>> =
                Some(blubber::__layout_of!($owner));
        }
    };
}

first_variable!(LabelAndText, Label);
first_variable!(TailPrices, List<Price>);
first_variable!(PricesAndText, List<Price>);
first_variable!(TailLabels, List<Label>);

impl ProjectField<1> for PackedPrice {
    type Field = Price;
    const FIXED: Option<(u16, u32)> = Some((1, 1));
    const VARIABLE: u16 = 0;
    const PARENT: Option<blubber_core::CheckedLayout<'static>> =
        Some(blubber::__layout_of!(PackedPrice));
}

impl ProjectVariant<2> for OrderState {
    type Payload = Queued;
}

impl ProjectVariant<7> for Label {
    type Payload = Str;
}

impl ProjectVariant<3> for Price {
    type Payload = u16;
}

fn enum_account(payload: &[u8]) -> Vec<u8> {
    let mut bytes = b"enumtest".to_vec();
    bytes.extend_from_slice(&(12 + payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn fault(kind: ErrorKind, offset: u32) -> Error {
    Error::new(kind, offset)
}

#[test]
fn flattener_emits_payload_children_then_variants_and_root() {
    let label = Label::__layout();
    assert_eq!(
        label.words(),
        &[
            5, 0, 1, 0, 0, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 12, 7, 1, 0, 0, 0, 0, 0, 11, 0, 2, 2,
            0, 8, 0, 0,
        ]
    );
    let price = Price::__layout();
    assert_eq!(
        price.words(),
        &[
            1, 2, 1, 0, 0, 0, 0, 0, 1, 2, 1, 0, 0, 0, 0, 0, 12, 3, 1, 0, 0, 0, 0, 0, 12, 9, 1, 8,
            0, 0, 0, 0, 11, 3, 2, 2, 0, 16, 0, 0,
        ]
    );
    assert!(price.is_fixed());
    assert!(Status::__layout().is_fixed());
    assert!(!label.is_fixed());
    assert!(!price.is_unrestricted());
    assert!(!PackedPrice::__layout().is_unrestricted());
    assert_eq!(OrderState::__layout().header(2), 4);
    assert_eq!(Status::__layout().header(2), 1);
}

#[test]
fn enum_value_vectors_partition_and_validate() {
    let mut empty_queue = [0; 41];
    empty_queue[0] = 2;
    let mut nonempty_queue = [0; 50];
    nonempty_queue[0] = 2;
    nonempty_queue[33] = 1;
    nonempty_queue[37] = b'A';
    nonempty_queue[38] = 1;
    nonempty_queue[42] = 7;
    let cases: &[(&Layout, &[u8], Option<u32>)] = &[
        (OrderState::LAYOUT, &[0], None),
        (OrderState::LAYOUT, &[1, 0xf4, 1, 0, 0, 0, 0, 0, 0], Some(9)),
        (OrderState::LAYOUT, &empty_queue, Some(41)),
        (OrderState::LAYOUT, &nonempty_queue, Some(50)),
        (Label::LAYOUT, &[0], None),
        (Label::LAYOUT, &[7], Some(1)),
        (Label::LAYOUT, &[7, 0xc3, 0xa9], Some(3)),
        (Price::LAYOUT, &[3, 0, 1], Some(3)),
        (Price::LAYOUT, &[9, 1, 0], Some(3)),
    ];
    for &(layout, bytes, end) in cases {
        let partition = partition_enum(bytes, layout).unwrap();
        assert_eq!(partition.tag, bytes[0]);
        assert_eq!(
            partition.payload.map(|(span, _)| span),
            end.map(|end| Span { start: 1, end })
        );
        assert_eq!(validate(bytes, layout, MAX_DEPTH), Ok(()));
    }
    let list = Layout::Flat {
        checked: blubber::__layout_of!(List<Price>),
    };
    assert_eq!(
        validate(&[2, 0, 0, 0, 3, 0, 1, 9, 1, 0], &list, MAX_DEPTH),
        Ok(())
    );
    assert_eq!(
        validate(&[2, 0, 0, 0, 3, 0, 1, 99, 1, 0], &list, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidTag, 7))
    );
}

#[test]
fn partition_precedence_and_recursive_errors() {
    let cases: &[(&Layout, &[u8], ErrorKind, u32)] = &[
        (OrderState::LAYOUT, &[], ErrorKind::Truncated, 0),
        (Price::LAYOUT, &[99], ErrorKind::InvalidTag, 0),
        (OrderState::LAYOUT, &[0, 255], ErrorKind::InvalidBoundary, 1),
        (Price::LAYOUT, &[3, 0], ErrorKind::Truncated, 1),
        (
            Price::LAYOUT,
            &[3, 0, 1, 255],
            ErrorKind::InvalidBoundary,
            3,
        ),
        (u8::LAYOUT, &[], ErrorKind::InvalidSchema, Error::NO_OFFSET),
    ];
    for &(layout, bytes, kind, offset) in cases {
        assert_eq!(
            partition_enum(bytes, layout).unwrap_err(),
            fault(kind, offset)
        );
        if !matches!(kind, ErrorKind::InvalidSchema) {
            assert_eq!(validate(bytes, layout, MAX_DEPTH), Err(fault(kind, offset)));
        }
    }
    assert!(partition_enum(&[7, 255], Label::LAYOUT).is_ok());
    assert_eq!(
        validate(&[7, 255], Label::LAYOUT, MAX_DEPTH),
        Err(fault(ErrorKind::InvalidUtf8, 1))
    );
    assert_eq!(
        validate_fixed(&[3, 2], Flag::LAYOUT),
        Err(fault(ErrorKind::InvalidBool, 1))
    );
    assert_eq!(validate(&[0], Label::LAYOUT, 1), Ok(()));
    assert_eq!(
        validate(&[7], Label::LAYOUT, 1),
        Err(ErrorKind::DepthExceeded.into())
    );
    assert_eq!(
        check_layout(Label::LAYOUT, 1),
        Err(ErrorKind::InvalidSchema.into())
    );

    const OVERFLOW: &[u32] = &[
        4,
        u32::MAX,
        1,
        0,
        0,
        0,
        0,
        0,
        12,
        7,
        1,
        0,
        0,
        0,
        0,
        0,
        11,
        0,
        2,
        1,
        0,
        8,
        0,
        0,
    ];
    let overflow = Layout::Flat {
        checked: certify(OVERFLOW, 16, MAX_DEPTH).unwrap(),
    };
    assert_eq!(
        partition_enum(&[7], &overflow).unwrap_err(),
        ErrorKind::ArithmeticOverflow.into()
    );
    assert_eq!(
        partition_enum(&[8], &overflow).unwrap_err(),
        fault(ErrorKind::InvalidTag, 0)
    );
}

#[test]
fn validates_all_256_tags_against_partition() {
    for tag in 0..=255u8 {
        for (layout, bytes) in [
            (Label::LAYOUT, &[tag][..]),
            (Price::LAYOUT, &[tag, 0, 1][..]),
        ] {
            let expected = partition_enum(bytes, layout).and_then(|partition| {
                if let Some((span, child)) = partition.payload {
                    validate(
                        &bytes[span.start as usize..span.end as usize],
                        &child,
                        MAX_DEPTH - 1,
                    )
                    .map_err(|error| error.rebase(span.start))
                } else {
                    Ok(())
                }
            });
            assert_eq!(validate(bytes, layout, MAX_DEPTH), expected, "tag {tag}");
        }
    }
}

#[test]
fn fixed_geometry_and_strict_validation_have_distinct_precedence() {
    let cases = [
        (
            &[99][..],
            Err(fault(ErrorKind::Truncated, 0)),
            fault(ErrorKind::InvalidTag, 0),
        ),
        (
            &[3, 0],
            Err(fault(ErrorKind::Truncated, 0)),
            fault(ErrorKind::Truncated, 1),
        ),
        (
            &[3, 0, 1, 255],
            Err(fault(ErrorKind::InvalidBoundary, 3)),
            fault(ErrorKind::InvalidBoundary, 3),
        ),
        (
            &[99, 0, 1],
            Ok(Span { start: 0, end: 3 }),
            fault(ErrorKind::InvalidTag, 0),
        ),
    ];
    for (bytes, geometry, strict_error) in cases {
        assert_eq!(fixed_region(bytes, Price::LAYOUT), geometry);
        assert_eq!(validate_fixed(bytes, Price::LAYOUT), Err(strict_error));
    }
    let native = Layout::Struct {
        fixed_bytes: 4,
        fixed: &[
            FixedField {
                declaration: 0,
                offset: 0,
                layout: u8::LAYOUT,
            },
            FixedField {
                declaration: 1,
                offset: 1,
                layout: Price::LAYOUT,
            },
        ],
        variable: &[],
    };
    let flat = Layout::Flat {
        checked: PackedPrice::__layout(),
    };
    for layout in [&native, &flat] {
        assert_eq!(
            validate_fixed(&[0xaa, 99], layout),
            Err(fault(ErrorKind::Truncated, 0))
        );
        assert_eq!(
            validate_fixed(&[0xaa, 99, 0, 1], layout),
            Err(fault(ErrorKind::InvalidTag, 1))
        );
        assert_eq!(
            validate(&[0xaa, 99, 0, 1], layout, MAX_DEPTH),
            Err(fault(ErrorKind::InvalidTag, 1))
        );
        assert!(validate_fixed(&[0xaa, 3, 0, 1], layout).is_ok());
    }
    assert_eq!(
        validate_fixed(&[7], Label::LAYOUT),
        Err(ErrorKind::InvalidSchema.into())
    );
    assert_eq!(
        fixed_region(&[7], Label::LAYOUT),
        Err(ErrorKind::InvalidSchema.into())
    );
}

#[test]
fn native_parents_validate_enum_children() {
    const PREFIX: FixedField = FixedField {
        declaration: 0,
        offset: 0,
        layout: u8::LAYOUT,
    };
    let parents: [(_, _, _, &[u8], _); 3] = [
        (
            "option",
            Layout::Option {
                value: Label::LAYOUT,
            },
            Layout::Option {
                value: Price::LAYOUT,
            },
            &[1],
            1,
        ),
        (
            "list",
            Layout::List {
                element: Label::LAYOUT,
            },
            Layout::List {
                element: Price::LAYOUT,
            },
            &[1, 0, 0, 0],
            4,
        ),
        (
            "struct",
            Layout::Struct {
                fixed_bytes: 1,
                fixed: &[PREFIX],
                variable: &[VariableField {
                    declaration: 1,
                    layout: Label::LAYOUT,
                }],
            },
            Layout::Struct {
                fixed_bytes: 4,
                fixed: &[
                    PREFIX,
                    FixedField {
                        declaration: 1,
                        offset: 1,
                        layout: Price::LAYOUT,
                    },
                ],
                variable: &[],
            },
            &[0xaa],
            0,
        ),
    ];
    for (name, label, price, prefix, price_truncated_at) in parents {
        let tag_at = prefix.len() as u32;
        let cases: [(_, &[u8], &[u8], &[u8], _); 2] = [
            (
                label,
                &[7, b'a'],
                &[99, b'a'],
                &[7, 0xff],
                fault(ErrorKind::InvalidUtf8, tag_at + 1),
            ),
            (
                price,
                &[3, 0, 1],
                &[99, 0, 1],
                &[3, 0],
                fault(ErrorKind::Truncated, price_truncated_at),
            ),
        ];
        for (layout, valid, unknown, malformed, payload_error) in cases {
            let check = |payload, depth| validate(&[prefix, payload].concat(), &layout, depth);
            assert_eq!(check(valid, 3), Ok(()), "{name}");
            assert_eq!(
                check(valid, 2),
                Err(ErrorKind::DepthExceeded.into()),
                "{name}"
            );
            assert_eq!(
                check(unknown, 3),
                Err(fault(ErrorKind::InvalidTag, tag_at)),
                "{name}"
            );
            assert_eq!(check(malformed, 3), Err(payload_error), "{name}");
        }
    }

    // Every u16 bit pattern is valid in Price. Flag tests a fixed payload domain fault.
    let option = Layout::Option {
        value: Flag::LAYOUT,
    };
    assert_eq!(
        validate(&[1, 3, 2], &option, 3),
        Err(fault(ErrorKind::InvalidBool, 2))
    );
}

#[test]
fn non_enum_flat_child_retains_walker_fault_order() {
    const CHILD: Layout = Layout::Flat {
        checked: blubber::__layout_of!(List<bool>),
    };
    let layout = Layout::Option { value: &CHILD };
    let cases = [
        ([1, 2, 0, 0, 0, 0, 1], Ok(())),
        ([1, 2, 0, 0, 0, 2, 3], Err(fault(ErrorKind::InvalidBool, 5))),
        ([1, 2, 0, 0, 0, 0, 3], Err(fault(ErrorKind::InvalidBool, 6))),
    ];
    for (bytes, expected) in cases {
        assert_eq!(validate(&bytes, &layout, 3), expected, "{bytes:?}");
    }
}

#[test]
fn checked_load_and_trusted_verify_visit_only_active_branch() {
    const DISC: [u8; 8] = [5; 8];
    let mut unit = [0; 13];
    unit[..8].copy_from_slice(&DISC);
    unit[8..12].copy_from_slice(&13u32.to_le_bytes());
    assert!(View::load::<OrderState>(&unit, DISC).is_ok());
    unit[12] = 99;
    let expected = fault(ErrorKind::InvalidTag, 12);
    assert_eq!(View::load::<OrderState>(&unit, DISC).err(), Some(expected));
    let loaded = View::load_trusted::<OrderState>(&unit, DISC);
    if cfg!(feature = "verify-on-load") {
        assert_eq!(loaded.err(), Some(expected));
    } else {
        assert_eq!(loaded.unwrap().validate(), Err(expected));
    }
}

#[test]
fn certifies_all_variant_slots_and_rejects_invalid_enum_headers() {
    let price = Price::__layout();
    let root = price.root();
    let source: [u32; 40] = price.words().try_into().unwrap();
    let changes = [
        (17, 10), // descending tags
        (17, 9),  // duplicate tag
        (17, 256),
        (18, 2),
        (20, 1),
        (21, 1),
        (22, 1),
        (23, 1),
        (27, 25), // unaligned child
        (27, 16), // record as child
        (27, 32), // child after its record
        (9, 4),   // payload wider than fixed enum slot
        (33, 4),  // over-padded enum width (not tight to 1 + max_w)
        (34, 1),
        (34, 3), // incorrect depth
        (35, 0),
        (35, 257),
        (36, 1),
        (37, 8),
        (38, 1),
        (39, 1),
    ];
    for (word, value) in changes {
        let mut table = source;
        table[word] = value;
        assert!(
            certify(&table, root, MAX_DEPTH).is_none(),
            "word {word} = {value}"
        );
    }
    // Narrower fixed payload (width 1 inside width 3 enum, where other variant has width 2)
    // is admitted as a tight padded fixed enum.
    let mut padded = source;
    padded[9] = 1;
    assert!(certify(&padded, root, MAX_DEPTH).is_some());
    assert!(certify(&source, 16, MAX_DEPTH).is_none());
    assert!(price.subroot(16).is_none());
    assert!(certify(&source, root, 1).is_none());

    // The declared parent never references this record.
    let mut orphan = vec![0; 48];
    orphan[..40].copy_from_slice(&source);
    orphan[40..].copy_from_slice(&[12, 255, 1, 0, 0, 0, 0, 0]);
    assert!(certify(&orphan, root, MAX_DEPTH).is_some());
    orphan[43] = 16;
    assert!(certify(&orphan, root, MAX_DEPTH).is_none());
    orphan[42] = 0;
    assert!(certify(&orphan, root, MAX_DEPTH).is_none());

    // The tag-12 record refers to an earlier node, but that node lies inside
    // the enum's variant block.
    let child_in_block = [
        1, 1, 1, 0, 0, 0, 0, 0, 12, 7, 1, 0, 0, 0, 0, 0, 11, 2, 2, 2, 0, 0, 0, 0,
    ];
    assert!(certify(&child_in_block, 16, MAX_DEPTH).is_none());

    let packed = PackedPrice::__layout();
    let mut flagged = packed.words().to_vec();
    flagged[packed.root() + 6] = 1;
    assert!(certify(&flagged, packed.root(), MAX_DEPTH).is_none());
    let status = Status::__layout();
    assert!(validate_fixed(&[255], Status::LAYOUT).is_ok());
    let mut mixed = status.words().to_vec();
    mixed[status.root() + 1] = 2;
    assert!(certify(&mixed, status.root(), MAX_DEPTH).is_none());
}

#[test]
fn tag_space_and_inactive_branch_depth_limits() {
    let mut table = vec![0; 8 * 258];
    for tag in 0..=255 {
        table[8 * tag..8 * tag + 2].copy_from_slice(&[12, tag as u32]);
    }
    let root = 8 * 256;
    table[root..root + 8].copy_from_slice(&[11, 1, 1, 256, 0, 0, 0, 0]);
    assert!(certify(&table[..root + 8], root, MAX_DEPTH).is_some());
    table[root..root + 2].copy_from_slice(&[12, 256]);
    table[root + 8..].copy_from_slice(&[11, 1, 1, 257, 0, 0, 0, 0]);
    assert!(certify(&table, root + 8, MAX_DEPTH).is_none());

    let mut chain = vec![1, 1, 1, 0, 0, 0, 0, 0];
    for depth in 2..=MAX_DEPTH + 1 {
        let start = chain.len() as u32;
        chain.extend_from_slice(&[
            12,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            12,
            1,
            1,
            start - 8,
            0,
            0,
            0,
            0,
            11,
            0,
            depth as u32,
            2,
            0,
            start,
            0,
            0,
        ]);
    }
    let root = chain.len() - 8;
    assert!(certify(&chain[..root - 16], root - 24, MAX_DEPTH).is_some());
    assert!(certify(&chain, root, MAX_DEPTH).is_none());
}

const LABEL_WIRE: WireDescriptor = WireDescriptor::Enum {
    kind: Kind::Variable,
    variants: &[
        WireVariant {
            tag: 0,
            payload: None,
        },
        WireVariant {
            tag: 7,
            payload: Some(&WireDescriptor::Str),
        },
    ],
};
const PRICE_VARIANTS: &[WireVariant] = &[
    WireVariant {
        tag: 3,
        payload: Some(&WireDescriptor::Unsigned(2)),
    },
    WireVariant {
        tag: 9,
        payload: Some(&WireDescriptor::Unsigned(2)),
    },
];
const PRICE_WIRE: WireDescriptor = WireDescriptor::Enum {
    kind: Kind::Fixed,
    variants: PRICE_VARIANTS,
};
const VARIABLE_PRICE_WIRE: WireDescriptor = WireDescriptor::Enum {
    kind: Kind::Variable,
    variants: PRICE_VARIANTS,
};
const PADDED_TIER_VARIANTS: &[WireVariant] = &[
    WireVariant {
        tag: 0,
        payload: None,
    },
    WireVariant {
        tag: 1,
        payload: Some(&WireDescriptor::Bool),
    },
    WireVariant {
        tag: 2,
        payload: Some(&WireDescriptor::Unsigned(4)),
    },
];
const PADDED_TIER_WIRE: WireDescriptor = WireDescriptor::PaddedEnum {
    variants: PADDED_TIER_VARIANTS,
};

#[test]
fn enum_wire_descriptors_match_independent_bytes_and_identities() {
    const LABEL_BYTES: [u8; LABEL_WIRE.encoded_len()] = LABEL_WIRE.encode();
    const PRICE_BYTES: [u8; PRICE_WIRE.encoded_len()] = PRICE_WIRE.encode();
    const VARIABLE_PRICE_BYTES: [u8; VARIABLE_PRICE_WIRE.encoded_len()] =
        VARIABLE_PRICE_WIRE.encode();
    const PADDED_TIER_BYTES: [u8; PADDED_TIER_WIRE.encoded_len()] = PADDED_TIER_WIRE.encode();
    const OPTION: WireDescriptor = WireDescriptor::Option(&WireDescriptor::Str);
    assert_eq!(OPTION.encode::<11>(), [1, 0, 0, 0, 6, 1, 1, 0, 0, 0, 5]);
    assert_eq!(WireDescriptor::F32.encode::<5>(), [1, 0, 0, 0, 13]);
    assert_eq!(WireDescriptor::F64.encode::<5>(), [1, 0, 0, 0, 14]);
    assert_eq!(PRICE_WIRE.fixed_width(), Some(3));
    assert_eq!(VARIABLE_PRICE_WIRE.fixed_width(), None);
    assert_eq!(PADDED_TIER_WIRE.fixed_width(), Some(5));
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/identity-vectors.json")).unwrap();
    let cases = [
        (
            "label",
            LABEL_BYTES.as_slice(),
            account_identity("test:enum", 0, &LABEL_BYTES),
        ),
        (
            "price",
            PRICE_BYTES.as_slice(),
            account_identity("test:enum", 0, &PRICE_BYTES),
        ),
        (
            "variable_price",
            VARIABLE_PRICE_BYTES.as_slice(),
            account_identity("test:enum", 0, &VARIABLE_PRICE_BYTES),
        ),
        (
            "padded_tier",
            PADDED_TIER_BYTES.as_slice(),
            account_identity("test:enum", 0, &PADDED_TIER_BYTES),
        ),
    ];
    let rows = vectors["enum_vectors"].as_array().unwrap();
    for (name, bytes, identity) in cases {
        let row = rows.iter().find(|row| row["name"] == name).unwrap();
        assert_eq!(
            row["descriptor_hex"],
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        assert_eq!(
            row["identity_hex"],
            identity
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
    }
}

#[test]
fn invalid_enum_descriptors_fail_const_producer_checks() {
    const UNIT: WireVariant = WireVariant {
        tag: 0,
        payload: None,
    };
    const CASES: &[(Kind, &[WireVariant])] = &[
        (Kind::Variable, &[]),
        (Kind::Variable, &[UNIT; 257]),
        (Kind::Variable, &[UNIT, UNIT]),
        (Kind::Fixed, &[UNIT, PRICE_VARIANTS[0]]),
        (
            Kind::Fixed,
            &[WireVariant {
                tag: 0,
                payload: Some(&WireDescriptor::Raw(u32::MAX)),
            }],
        ),
        (
            Kind::Fixed,
            &[WireVariant {
                tag: 0,
                payload: Some(&WireDescriptor::Str),
            }],
        ),
    ];
    for &(kind, variants) in CASES {
        let descriptor = WireDescriptor::Enum { kind, variants };
        assert!(std::panic::catch_unwind(|| descriptor.encoded_len()).is_err());
    }
}

#[test]
fn borrowed_projection_preserves_tag_and_parent_access() {
    let mut bytes = enum_account(&[0]);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    let mut root = Projection::<OrderState>::load_trusted(&mut store).unwrap();
    let error = root.select_variant_mut::<2>().err().unwrap();
    assert_eq!(error, ErrorKind::WrongVariant.into());
    assert_eq!(error.custom_code(), Some(0xb11f));
    assert_eq!(root.is_variant::<0>(), Ok(true));
    let _ = root;
    assert!(!store.is_poisoned());
    assert_eq!(store.bytes(), before);

    let mut bytes = enum_account(&[7, b'a']);
    bytes.extend_from_slice(&[0; 8]);
    let mut store = SliceStore::new(&mut bytes);
    let mut root = Projection::<Label>::load_checked(&mut store).unwrap();
    let mut text = Str::project(root.select_variant_mut::<7>().unwrap());
    text.set("z").unwrap();
    text.set("xyz").unwrap();
    assert_eq!(root.variant_tag(), Ok(7));
    assert_eq!(root.view().unwrap().bytes(), &[7, b'x', b'y', b'z']);
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn lazy_projection_and_set_admit_old_tag_and_extent_before_expectation_or_input() {
    for (old, kind, offset) in [
        (&[99][..], ErrorKind::InvalidTag, 12),
        (&[0, 255][..], ErrorKind::InvalidBoundary, 13),
        (&[1, 0][..], ErrorKind::Truncated, 13),
    ] {
        for operation in 0..3 {
            let mut bytes = enum_account(old);
            let before = bytes.clone();
            let mut store = SliceStore::new(&mut bytes);
            let mut root = Projection::<OrderState>::load_trusted(&mut store).unwrap();
            let expected = Err(fault(kind, offset));
            assert_eq!(root.is_variant::<0>(), expected);
            let error = match operation {
                0 => root.set_tagged(&&[99][..]).unwrap_err(),
                1 => root.select_variant_mut::<2>().err().unwrap(),
                _ => root.variant_tag_mut().unwrap_err(),
            };
            assert_eq!(error, fault(kind, offset));
            assert_eq!(root.variant_tag(), Err(ErrorKind::Poisoned.into()));
            let _ = root;
            assert!(store.is_poisoned());
            assert_eq!(store.bytes(), before);
        }
    }
}

#[test]
fn variant_steps_and_readiness_recheck_tags_at_equal_geometry() {
    use blubber_core::raw::{begin_apply, plan_replace, resolve, resolve_local, InlinePath, Step};
    let cases = [
        (
            Price::LAYOUT,
            &[3, 0, 1][..],
            3,
            ErrorKind::InvalidSchema.into(),
        ),
        (Label::LAYOUT, &[0][..], 0, ErrorKind::MissingValue.into()),
        (
            VariablePrice::LAYOUT,
            &[9, 0, 1][..],
            3,
            ErrorKind::MissingValue.into(),
        ),
        (
            VariablePrice::LAYOUT,
            &[9, 0][..],
            3,
            fault(ErrorKind::Truncated, 13),
        ),
        (
            VariablePrice::LAYOUT,
            &[99][..],
            199,
            fault(ErrorKind::InvalidTag, 12),
        ),
        (
            VariablePrice::LAYOUT,
            &[9, 0, 1][..],
            199,
            ErrorKind::InvalidSchema.into(),
        ),
        (
            <Option<Str>>::LAYOUT,
            &[99][..],
            9,
            fault(ErrorKind::InvalidTag, 12),
        ),
        (
            <Option<Str>>::LAYOUT,
            &[0][..],
            9,
            ErrorKind::InvalidSchema.into(),
        ),
        (
            <Option<Str>>::LAYOUT,
            &[0][..],
            1,
            ErrorKind::MissingValue.into(),
        ),
        (Str::LAYOUT, &[255][..], 0, ErrorKind::InvalidSchema.into()),
    ];
    for (layout, old, tag, expected) in cases {
        let bytes = enum_account(old);
        let mut path = InlinePath::new();
        path.push(Step::Variant(tag)).unwrap();
        assert_eq!(resolve(&bytes, layout, &path), Err(expected));
        assert_eq!(resolve_local(&bytes, layout, &path), Err(expected));
    }

    let mut bytes = enum_account(&[3, 0, 1]);
    let mut path = InlinePath::new();
    path.push(Step::Variant(3)).unwrap();
    let plan = plan_replace(&bytes, 15, VariablePrice::LAYOUT, &path, 2, 15).unwrap();
    assert_eq!(
        resolve(&bytes, VariablePrice::LAYOUT, &path),
        Ok(Span { start: 13, end: 15 })
    );
    bytes[12] = 9;
    let before = bytes.clone();
    assert_eq!(plan.check_ready(&bytes), Err(ErrorKind::InvalidPlan.into()));
    assert_eq!(
        begin_apply(&mut bytes, plan).err(),
        Some(ErrorKind::InvalidPlan.into())
    );
    assert_eq!(bytes, before);
}

#[test]
fn checked_whole_set_frames_equal_size_and_rejects_invalid_input() {
    let mut bytes = enum_account(&[4, 0, 0, 0, 7, b'a', b'b', b'c', b'z']);
    bytes.extend_from_slice(&[0xa5; 8]);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    let mut root = Projection::<LabelAndText>::load_checked(&mut store).unwrap();
    let mut label = root.field::<0>();
    assert_eq!(
        label.set_tagged(&&[99][..]),
        Err(fault(ErrorKind::InvalidTag, 0))
    );
    label.set_tagged(&&[7, b'd', b'e', b'f'][..]).unwrap();
    root.validate().unwrap();
    let _ = root;
    assert!(!store.is_poisoned());
    assert_eq!(&store.bytes()[..17], &before[..17]);
    assert_eq!(&store.bytes()[17..20], b"def");
    assert_eq!(&store.bytes()[20..], &before[20..]);
}

#[test]
fn indexed_whole_set_switches_tag_at_equal_width() {
    let mut bytes = enum_account(&[2, 0, 0, 0, 1, 0, 0, 0, 7, 0]);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    let mut root = Projection::<TailLabels>::load_checked(&mut store).unwrap();
    List::<Label>::project(root.field::<0>())
        .with_mut(0, |label| label.set_tagged(&&[0][..]))
        .unwrap();
    root.validate().unwrap();
    let _ = root;
    assert_eq!(&store.bytes()[..20], &before[..20]);
    assert_eq!(&store.bytes()[20..], &[0, 0]);
}

#[test]
fn fixed_enum_set_writes_prefix_and_both_fixed_walk_routes() {
    let old = if cfg!(feature = "verify-on-load") {
        3
    } else {
        99
    };
    let mut bytes = enum_account(&[0xaa, old, 0, 1]);
    let mut store = SliceStore::new(&mut bytes);
    let mut root = Projection::<PackedPrice>::load_trusted(&mut store).unwrap();
    root.field::<1>().set_tagged(&&[9, 1, 0][..]).unwrap();
    root.validate().unwrap();
    let _ = root;
    assert!(!store.is_poisoned());
    assert_eq!(&store.bytes()[12..], &[0xaa, 9, 1, 0]);

    fn repair<S: AccountSchema + ProjectField<0, Field = List<Price>>>(payload: &[u8]) {
        let mut bytes = enum_account(payload);
        let mut store = SliceStore::new(&mut bytes);
        let mut root = Projection::<S>::load_trusted(&mut store).unwrap();
        List::<Price>::project(root.field::<0>())
            .try_for_each_mut(|slot| slot.set_tagged(&&[9, 1, 0][..]))
            .unwrap();
        root.validate().unwrap();
        let _ = root;
        assert!(!store.is_poisoned());
    }
    repair::<TailPrices>(&[1, 0, 0, 0, old, 0, 1]);
    repair::<PricesAndText>(&[7, 0, 0, 0, 1, 0, 0, 0, old, 0, 1, b'z']);
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn fixed_walks_keep_lazy_policy_for_mutable_tag_admission() {
    fn project<S: AccountSchema + ProjectField<0, Field = List<Price>>>(
        payload: &[u8],
        offset: u32,
    ) {
        let mut bytes = enum_account(payload);
        let before = bytes.clone();
        let mut store = SliceStore::new(&mut bytes);
        let mut root = Projection::<S>::load_trusted(&mut store).unwrap();
        let result = List::<Price>::project(root.field::<0>()).try_for_each_mut(|slot| {
            assert_eq!(
                slot.variant_tag(),
                Err(fault(ErrorKind::InvalidTag, offset))
            );
            slot.select_variant_mut::<3>().map(|_| ())
        });
        assert_eq!(result, Err(fault(ErrorKind::InvalidTag, offset)));
        let _ = root;
        assert!(store.is_poisoned());
        assert_eq!(store.bytes(), before);
    }
    project::<TailPrices>(&[1, 0, 0, 0, 99, 0, 1], 16);
    project::<PricesAndText>(&[7, 0, 0, 0, 1, 0, 0, 0, 99, 0, 1, b'z'], 20);
}

#[cfg(feature = "alloc")]
#[test]
fn whole_tagged_growth_reacquires_storage_and_patches_ancestors() {
    let mut bytes = enum_account(&[4, 0, 0, 0, 7, b'a', b'b', b'c', b'z']);
    let mut store = blubber::VecStore::new(&mut bytes);
    let mut root = Projection::<LabelAndText>::load_trusted(&mut store).unwrap();
    root.field::<0>()
        .set_tagged(&&[7, b'd', b'e', b'f', b'g', b'h'][..])
        .unwrap();
    root.validate().unwrap();
    assert_eq!(root.used_len(), Ok(23));
    let _ = root;
    assert!(!store.is_poisoned());
    assert_eq!(
        &store.bytes()[12..23],
        &[6, 0, 0, 0, 7, b'd', b'e', b'f', b'g', b'h', b'z']
    );
}

#[test]
fn tagged_encoder_round_trips_and_preserves_option_bytes() {
    use blubber_core::{encoding_leaf, encoding_option, encoding_tagged};
    for (tag, value) in [(3, 256u16), (9, 1)] {
        let payload = value.to_le_bytes();
        let child = encoding_leaf::unsigned(&payload);
        let mut encoded = [0xa5; 5];
        let len = encoding_tagged::measure(Some(&child)).unwrap();
        assert_eq!(len, 3);
        encoding_tagged::encode(tag, Some(&child), &mut encoded[1..4]);
        let partition = partition_enum(&encoded[1..4], Price::LAYOUT).unwrap();
        assert_eq!(partition.tag, tag);
        assert_eq!(&encoded[2..4], &payload);
        assert_eq!(encoded[0], 0xa5);
        assert_eq!(encoded[4], 0xa5);
        assert!(validate(&encoded[1..4], Price::LAYOUT, MAX_DEPTH).is_ok());
    }
    for value in [None, Some(false), Some(true)] {
        let bytes = [u8::from(value.unwrap_or(false))];
        let child = encoding_leaf::boolean(&bytes);
        let source = value.as_ref().map(|_| &child);
        let len = encoding_option::measure(source).unwrap() as usize;
        let mut encoded = [0xa5; 2];
        encoding_option::encode(source, &mut encoded[..len]);
        assert_eq!(
            encoded,
            if value.is_some() {
                [1, bytes[0]]
            } else {
                [0, 0xa5]
            }
        );
        assert_eq!(
            <Option<bool>>::read(View::new(&encoded[..len], <Option<bool>>::LAYOUT, 0).unwrap()),
            Ok(value)
        );
    }
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn lazy_fixed_destination_fault_poisons_before_encoding() {
    let mut bytes = enum_account(&[3, 0, 1, 0xff]);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    let root = Projection::<Price>::load_trusted(&mut store).unwrap();
    let mut edit = blubber::raw::scalar::<[u8; 3]>(blubber::raw::into_edit(root));
    assert_eq!(
        edit.set([9, 1, 0]),
        Err(fault(ErrorKind::InvalidBoundary, 15))
    );
    assert_eq!(edit.try_get(), Err(ErrorKind::Poisoned.into()));
    let _ = edit;
    assert_eq!(store.bytes(), before);
    assert!(store.is_poisoned());
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn lazy_projected_string_mutable_admission_poisons_invalid_utf8() {
    let mut bytes = enum_account(&[7, 0xff]);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    let mut root = Projection::<Label>::load_trusted(&mut store).unwrap();
    let mut payload = Str::project(root.select_variant_mut::<7>().unwrap());
    assert_eq!(payload.try_get(), Err(fault(ErrorKind::InvalidUtf8, 13)));
    assert_eq!(
        payload.push_str("new"),
        Err(fault(ErrorKind::InvalidUtf8, 13))
    );
    assert_eq!(root.variant_tag(), Err(ErrorKind::Poisoned.into()));
    let _ = root;
    assert_eq!(store.bytes(), before);
    assert!(store.is_poisoned());
}

#[test]
fn direct_enum_write_matches_generic_plan_and_checks_geometry_first() {
    use blubber_core::raw::{begin_apply, plan_replace, prepare_direct_write, InlinePath};
    let mut bytes = enum_account(&[1, 0, 0, 0, 7, b'z']);
    bytes.extend_from_slice(&[0xa5; 4]);
    let mut generic = bytes.clone();
    let path = InlinePath::root_field(0);
    let physical = bytes.len() as u32;
    let plan = plan_replace(&generic, 18, LabelAndText::LAYOUT, &path, 1, physical).unwrap();
    let mut apply = begin_apply(&mut generic, plan).unwrap();
    apply.move_regions();
    apply.destination().copy_from_slice(&[0]);
    apply.finish();

    let mut direct =
        prepare_direct_write(&mut bytes, *b"enumtest", 1, LabelAndText::LAYOUT, &path, 1)
            .unwrap()
            .unwrap();
    assert_eq!(direct.growth_len(), None);
    direct.destination().copy_from_slice(&[0]);
    direct.finish();
    assert_eq!(bytes, generic);

    bytes[16] = 99;
    let before = bytes.clone();
    assert!(
        prepare_direct_write(&mut bytes, *b"enumtest", 1, LabelAndText::LAYOUT, &path, 2)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        prepare_direct_write(&mut bytes, *b"enumtest", 1, LabelAndText::LAYOUT, &path, 1).err(),
        Some(fault(ErrorKind::InvalidTag, 16)),
    );
    assert_eq!(bytes, before);
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn lazy_indexed_enum_set_poisons_before_measuring_input() {
    let mut bytes = enum_account(&[2, 0, 0, 0, 1, 0, 0, 0, 99, 0]);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    let mut root = Projection::<TailLabels>::load_trusted(&mut store).unwrap();
    let result =
        List::<Label>::project(root.field::<0>()).with_mut(0, |label| label.set_tagged(&&[99][..]));
    assert_eq!(result, Err(fault(ErrorKind::InvalidTag, 20)));
    assert_eq!(root.used_len(), Err(ErrorKind::Poisoned.into()));
    let _ = root;
    assert!(store.is_poisoned());
    assert_eq!(store.bytes(), before);
}
