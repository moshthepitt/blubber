//! Wire Format v2 reference model tests.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use blubber_model::{
    EnumKind, EnumVariant, Error, IntWidth::*, Key, KeySchema, Schema, Value, FLAG_CLOSED,
    FLAG_CPI_LOCK, HEADER_LEN, TOMBSTONE_DISCRIMINATOR, WIRE_VERSION,
};

#[test]
fn header_roundtrip_and_rejections() {
    let schema = Schema::Struct(vec![
        Schema::Address,
        Schema::Unsigned(W8),
        Schema::FlatList(Box::new(Schema::Str)),
    ]);
    let val = Value::Struct(vec![
        Value::Address([7; 32]),
        Value::Unsigned(42),
        Value::List(vec![Value::Str("a".into()), Value::Str("bb".into())]),
    ]);
    let disc = [1, 2, 3, 4, 5, 6, 7, 8];
    let payload = schema.encode(&val).unwrap();
    let used = HEADER_LEN + payload.len();
    let mut acct = schema.encode_account(disc, &val, used + 16, 9).unwrap();

    let decoded = schema.decode_account(disc, &acct).unwrap();
    assert_eq!(decoded.value, val);
    assert_eq!(decoded.used_len as usize, used);
    assert_eq!(decoded.edit_gen, 9);
    assert_eq!(decoded.spare_len, 16);
    assert_eq!(acct[12], WIRE_VERSION);

    // Tombstone, wrong disc, bad version, flags, CPI lock, bad used_len
    let mut tomb = acct.clone();
    tomb[..8].copy_from_slice(&TOMBSTONE_DISCRIMINATOR);
    assert_eq!(schema.decode_account(disc, &tomb), Err(Error::Closed));

    let mut wrong_disc = acct.clone();
    wrong_disc[0] ^= 1;
    assert_eq!(
        schema.decode_account(disc, &wrong_disc),
        Err(Error::Discriminator)
    );

    let mut wrong_ver = acct.clone();
    wrong_ver[12] = 1;
    assert_eq!(
        schema.decode_account(disc, &wrong_ver),
        Err(Error::UnsupportedVersion)
    );

    let mut closed_flag = acct.clone();
    closed_flag[13] = FLAG_CLOSED;
    assert_eq!(
        schema.decode_account(disc, &closed_flag),
        Err(Error::Closed)
    );

    let mut locked = acct.clone();
    locked[13] = FLAG_CPI_LOCK;
    assert_eq!(schema.decode_account(disc, &locked), Err(Error::CpiLocked));

    let mut bad_flags = acct.clone();
    bad_flags[13] = 0x04;
    assert_eq!(
        schema.decode_account(disc, &bad_flags),
        Err(Error::InvalidFlags)
    );

    acct[8..12].copy_from_slice(&12u32.to_le_bytes());
    assert_eq!(schema.decode_account(disc, &acct), Err(Error::UsedLength));
}

#[test]
fn collections_enums_options_arrays_and_newtypes_roundtrip() {
    let schema = Schema::Struct(vec![
        Schema::Newtype(Box::new(Schema::Unsigned(W8))),
        Schema::Array {
            len: 3,
            elem: Box::new(Schema::Unsigned(W2)),
        },
        Schema::FixedOption(Box::new(Schema::Bool)),
        Schema::Option(Box::new(Schema::Str)),
        Schema::ChunkedList {
            elem: Box::new(Schema::Str),
            block_size: 2,
        },
        Schema::FlatMap {
            key: KeySchema::Signed(W2),
            val: Box::new(Schema::Str),
        },
        Schema::FlatSet(KeySchema::Unsigned(W4)),
        Schema::PagedMap {
            key: KeySchema::Str,
            val: Box::new(Schema::Unsigned(W8)),
            page_size: 256,
        },
        Schema::PagedSet {
            key: KeySchema::Address,
            page_size: 256,
        },
        Schema::Enum {
            kind: EnumKind::PaddedFixed,
            variants: vec![
                EnumVariant {
                    tag: 0,
                    payload: None,
                },
                EnumVariant {
                    tag: 2,
                    payload: Some(Schema::Unsigned(W4)),
                },
            ],
        },
    ]);

    let val = Value::Struct(vec![
        Value::Newtype(Box::new(Value::Unsigned(99))),
        Value::Array(vec![
            Value::Unsigned(1),
            Value::Unsigned(2),
            Value::Unsigned(3),
        ]),
        Value::FixedOption(None),
        Value::Option(Some(Box::new(Value::Str("opt".into())))),
        Value::List(vec![
            Value::Str("a".into()),
            Value::Str("b".into()),
            Value::Str("c".into()),
        ]),
        Value::Map(BTreeMap::from([
            (Key::Signed(-5), Value::Str("neg".into())),
            (Key::Signed(5), Value::Str("pos".into())),
        ])),
        Value::Set(BTreeSet::from([Key::Unsigned(10), Key::Unsigned(20)])),
        Value::Map(BTreeMap::from([
            (Key::Str("alpha".into()), Value::Unsigned(1)),
            (Key::Str("beta".into()), Value::Unsigned(2)),
        ])),
        Value::Set(BTreeSet::from([
            Key::Address([1; 32]),
            Key::Address([2; 32]),
        ])),
        Value::Enum {
            tag: 0,
            payload: None,
        },
    ]);

    let bytes = schema.encode(&val).unwrap();
    assert_eq!(schema.decode(&bytes), Ok(val));
}
