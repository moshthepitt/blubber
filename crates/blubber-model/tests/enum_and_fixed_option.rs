//! Reference codec and model-edit tests for `Enum` and `FixedOption`.

#![forbid(unsafe_code)]

use blubber_model::{
    Edit, EnumKind, EnumVariant, Error, IntWidth, Model, PathSegment, Schema, Value,
};

#[test]
fn fixed_option_round_trips_and_validates_padding() {
    let schema = Schema::FixedOption(Box::new(Schema::Unsigned(IntWidth::W4)));
    assert_eq!(schema.fixed_width(), Ok(Some(5)));
    assert_eq!(schema.minimum_size(Schema::DEFAULT_DEPTH), Ok(5));

    let none_bytes = schema.encode(&Value::FixedOption(None)).unwrap();
    assert_eq!(none_bytes, [0, 0, 0, 0, 0]);
    assert_eq!(schema.decode(&none_bytes), Ok(Value::FixedOption(None)));

    let some_val = Value::FixedOption(Some(Box::new(Value::Unsigned(0x1122_3344))));
    let some_bytes = schema.encode(&some_val).unwrap();
    assert_eq!(some_bytes, [1, 0x44, 0x33, 0x22, 0x11]);
    assert_eq!(schema.decode(&some_bytes), Ok(some_val));

    // Malformed cases: non-zero padding, invalid tag, wrong length.
    assert_eq!(schema.decode(&[0, 0, 0, 1, 0]), Err(Error::InvalidPadding));
    assert_eq!(schema.decode(&[2, 0, 0, 0, 0]), Err(Error::InvalidTag));
    assert_eq!(schema.decode(&[0, 0, 0, 0]), Err(Error::InvalidLength));
    assert_eq!(
        schema.decode(&[0, 0, 0, 0, 0, 0]),
        Err(Error::InvalidLength)
    );
}

#[test]
fn fixed_option_nested_and_schema_guards() {
    // Variable child must be rejected.
    let bad = Schema::FixedOption(Box::new(Schema::Str));
    assert_eq!(bad.check(Schema::DEFAULT_DEPTH), Err(Error::InvalidSchema));

    // Nested FixedOption<FixedOption<bool>> has width 3.
    let nested = Schema::FixedOption(Box::new(Schema::FixedOption(Box::new(Schema::Bool))));
    assert_eq!(nested.fixed_width(), Ok(Some(3)));

    let none = Value::FixedOption(None);
    let some_none = Value::FixedOption(Some(Box::new(Value::FixedOption(None))));
    let some_true = Value::FixedOption(Some(Box::new(Value::FixedOption(Some(Box::new(
        Value::Bool(true),
    ))))));

    assert_eq!(nested.encode(&none).unwrap(), [0, 0, 0]);
    assert_eq!(nested.encode(&some_none).unwrap(), [1, 0, 0]);
    assert_eq!(nested.encode(&some_true).unwrap(), [1, 1, 1]);

    assert_eq!(nested.decode(&[0, 0, 0]), Ok(none));
    assert_eq!(nested.decode(&[1, 0, 0]), Ok(some_none));
    assert_eq!(nested.decode(&[1, 1, 1]), Ok(some_true));
    assert_eq!(nested.decode(&[1, 0, 1]), Err(Error::InvalidPadding));
    assert_eq!(nested.decode(&[1, 1, 2]), Err(Error::InvalidBool));
}

#[test]
fn variable_equal_fixed_and_padded_fixed_enums() {
    // Variable enum
    let var_schema = Schema::Enum {
        kind: EnumKind::Variable,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: None,
            },
            EnumVariant {
                tag: 5,
                payload: Some(Schema::Str),
            },
            EnumVariant {
                tag: 10,
                payload: Some(Schema::Struct(vec![Schema::Bool, Schema::Str])),
            },
        ],
    };
    assert_eq!(var_schema.fixed_width(), Ok(None));
    assert_eq!(var_schema.minimum_size(Schema::DEFAULT_DEPTH), Ok(1));

    let unit_val = Value::Enum {
        tag: 0,
        payload: None,
    };
    assert_eq!(var_schema.encode(&unit_val).unwrap(), [0]);
    assert_eq!(var_schema.decode(&[0]), Ok(unit_val));
    assert_eq!(var_schema.decode(&[0, 0]), Err(Error::InvalidLength));
    assert_eq!(var_schema.decode(&[1]), Err(Error::InvalidTag));

    let str_val = Value::Enum {
        tag: 5,
        payload: Some(Box::new(Value::Str("hi".into()))),
    };
    let str_bytes = var_schema.encode(&str_val).unwrap();
    assert_eq!(str_bytes, [5, b'h', b'i']);
    assert_eq!(var_schema.decode(&str_bytes), Ok(str_val));

    // Equal-width fixed enum
    let eq_schema = Schema::Enum {
        kind: EnumKind::Fixed,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: Some(Schema::Unsigned(IntWidth::W2)),
            },
            EnumVariant {
                tag: 1,
                payload: Some(Schema::Signed(IntWidth::W2)),
            },
        ],
    };
    assert_eq!(eq_schema.fixed_width(), Ok(Some(3)));
    let eq_val = Value::Enum {
        tag: 1,
        payload: Some(Box::new(Value::Signed(-2))),
    };
    let eq_bytes = eq_schema.encode(&eq_val).unwrap();
    assert_eq!(eq_bytes, [1, 0xfe, 0xff]);
    assert_eq!(eq_schema.decode(&eq_bytes), Ok(eq_val));

    // Padded fixed enum (unit + bool + u32 -> width 5)
    let pad_schema = Schema::Enum {
        kind: EnumKind::PaddedFixed,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: None,
            },
            EnumVariant {
                tag: 1,
                payload: Some(Schema::Bool),
            },
            EnumVariant {
                tag: 2,
                payload: Some(Schema::Unsigned(IntWidth::W4)),
            },
        ],
    };
    assert_eq!(pad_schema.fixed_width(), Ok(Some(5)));
    let pad_unit = Value::Enum {
        tag: 0,
        payload: None,
    };
    assert_eq!(pad_schema.encode(&pad_unit).unwrap(), [0, 0, 0, 0, 0]);
    assert_eq!(pad_schema.decode(&[0, 0, 0, 0, 0]), Ok(pad_unit));

    let pad_bool = Value::Enum {
        tag: 1,
        payload: Some(Box::new(Value::Bool(true))),
    };
    assert_eq!(pad_schema.encode(&pad_bool).unwrap(), [1, 1, 0, 0, 0]);
    assert_eq!(pad_schema.decode(&[1, 1, 0, 0, 0]), Ok(pad_bool));

    // Active payload validated before trailing zero padding!
    assert_eq!(pad_schema.decode(&[1, 2, 0, 0, 9]), Err(Error::InvalidBool));
    assert_eq!(
        pad_schema.decode(&[1, 1, 0, 0, 9]),
        Err(Error::InvalidPadding)
    );
}

#[test]
fn enum_schema_guards_and_model_edits() {
    // Reject empty, unsorted/duplicate tags, equal-width padded, unequal-width non-padded, width > 128.
    assert_eq!(
        Schema::Enum {
            kind: EnumKind::Variable,
            variants: vec![],
        }
        .check(Schema::DEFAULT_DEPTH),
        Err(Error::InvalidSchema)
    );
    assert_eq!(
        Schema::Enum {
            kind: EnumKind::Variable,
            variants: vec![
                EnumVariant {
                    tag: 2,
                    payload: None,
                },
                EnumVariant {
                    tag: 2,
                    payload: None,
                },
            ],
        }
        .check(Schema::DEFAULT_DEPTH),
        Err(Error::InvalidSchema)
    );
    assert_eq!(
        Schema::Enum {
            kind: EnumKind::PaddedFixed,
            variants: vec![
                EnumVariant {
                    tag: 0,
                    payload: Some(Schema::Bool),
                },
                EnumVariant {
                    tag: 1,
                    payload: Some(Schema::Unsigned(IntWidth::W1)),
                },
            ],
        }
        .check(Schema::DEFAULT_DEPTH),
        Err(Error::InvalidSchema)
    );
    assert_eq!(
        Schema::Enum {
            kind: EnumKind::Fixed,
            variants: vec![
                EnumVariant {
                    tag: 0,
                    payload: None,
                },
                EnumVariant {
                    tag: 1,
                    payload: Some(Schema::Bool),
                },
            ],
        }
        .check(Schema::DEFAULT_DEPTH),
        Err(Error::InvalidSchema)
    );
    assert_eq!(
        Schema::Enum {
            kind: EnumKind::PaddedFixed,
            variants: vec![
                EnumVariant {
                    tag: 0,
                    payload: None,
                },
                EnumVariant {
                    tag: 1,
                    payload: Some(Schema::Array(128)),
                },
            ],
        }
        .check(Schema::DEFAULT_DEPTH),
        Err(Error::InvalidSchema)
    );

    // Model edit through PathSegment::Some on FixedOption and PathSegment::Variant on Enum.
    let schema = Schema::Struct(vec![
        Schema::FixedOption(Box::new(Schema::Unsigned(IntWidth::W2))),
        Schema::Enum {
            kind: EnumKind::Variable,
            variants: vec![
                EnumVariant {
                    tag: 0,
                    payload: None,
                },
                EnumVariant {
                    tag: 1,
                    payload: Some(Schema::Str),
                },
            ],
        },
    ]);
    let mut model = Model::new(
        schema,
        Value::Struct(vec![
            Value::FixedOption(Some(Box::new(Value::Unsigned(42)))),
            Value::Enum {
                tag: 1,
                payload: Some(Box::new(Value::Str("hello".into()))),
            },
        ]),
    )
    .unwrap();

    model
        .apply(
            &[PathSegment::Field(0), PathSegment::Some],
            Edit::Set(Value::Unsigned(99)),
        )
        .unwrap();
    model
        .apply(
            &[PathSegment::Field(1), PathSegment::Variant(1)],
            Edit::StringPush(" world".into()),
        )
        .unwrap();
    assert_eq!(
        model.value(),
        &Value::Struct(vec![
            Value::FixedOption(Some(Box::new(Value::Unsigned(99)))),
            Value::Enum {
                tag: 1,
                payload: Some(Box::new(Value::Str("hello world".into()))),
            },
        ])
    );

    model.apply(&[PathSegment::Field(0)], Edit::Clear).unwrap();
    assert_eq!(
        model.apply(
            &[PathSegment::Field(0), PathSegment::Some],
            Edit::Set(Value::Unsigned(1)),
        ),
        Err(Error::Missing)
    );
}
