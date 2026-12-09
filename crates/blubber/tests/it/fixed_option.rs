//! Integration tests for `FixedOption<T>` (flat tag 15, Node 6 Rule 2).

use blubber::{Address, Error, ErrorKind, Fixed, FixedOption, Kind, List, Map, Schema, SliceStore};

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
struct Order {
    price: u64,
    expiry: FixedOption<i64>,
    delegate: FixedOption<Address>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
enum PaddedTier {
    Empty = 0,
    Flag(bool) = 1,
    OptionalPrice(FixedOption<u32>) = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
enum EqualOptEnum {
    Left(FixedOption<u16>) = 1,
    Right(FixedOption<i16>) = 2,
}

#[blubber::schema]
struct FixedRecord {
    price: u64,
    expiry: FixedOption<i64>,
    flag: FixedOption<bool>,
}

#[blubber::schema(account, namespace = "test:derived_fixed_option_account")]
struct DerivedFixedOptionAccount {
    price: u64,
    expiry: FixedOption<i64>,
    delegate: FixedOption<Address>,
}

#[blubber::schema(account, namespace = "test:fixed_option_collections")]
struct CollectionAccount {
    orders: List<FixedRecord>,
    opt_list: List<FixedOption<u64>>,
    opt_map: Map<u64, FixedOption<bool>>,
    var_of_fixed: Option<FixedOption<u32>>,
    nested_fixed: FixedOption<FixedOption<u64>>,
    order_native: Order,
    padded: PaddedTier,
    equal: EqualOptEnum,
}

fn fault(kind: ErrorKind, offset: u32) -> Error {
    Error::new(kind, offset)
}

#[test]
fn fixed_option_ergonomics_and_codec_precedence() {
    let none: FixedOption<u16> = FixedOption::default();
    assert_eq!(none, FixedOption::none());
    assert!(none.is_none());
    assert_eq!(none.into_inner(), None);

    let mut some = FixedOption::some(0x1234u16);
    assert!(some.is_some());
    assert_eq!(*some, Some(0x1234));
    *some = Some(0x5678);
    let inner: Option<u16> = some.into();
    assert_eq!(inner, Some(0x5678));
    assert_eq!(FixedOption::from(Some(7u16)), FixedOption(Some(7)));

    // Exact wire encoding: None is all zeroes, Some is [1][T].
    assert_eq!(FixedOption::<u16>::SIZE, 3);
    let mut buf = [0xAAu8; 3];
    FixedOption::<u16>::none().encode_into(&mut buf);
    assert_eq!(buf, [0, 0, 0]);
    assert_eq!(FixedOption::<u16>::decode(&buf), Ok(FixedOption::none()));

    FixedOption::some(0x1234u16).encode_into(&mut buf);
    assert_eq!(buf, [1, 0x34, 0x12]);
    assert_eq!(
        FixedOption::<u16>::decode(&buf),
        Ok(FixedOption::some(0x1234))
    );

    // Length checks: Truncated @ len, InvalidBoundary @ SIZE.
    assert_eq!(
        FixedOption::<u16>::decode(&[]),
        Err(fault(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        FixedOption::<u16>::decode(&[0, 0]),
        Err(fault(ErrorKind::Truncated, 2))
    );
    assert_eq!(
        FixedOption::<u16>::decode(&[0, 0, 0, 0]),
        Err(fault(ErrorKind::InvalidBoundary, 3))
    );

    // Invalid tag >= 2 at offset 0.
    assert_eq!(
        FixedOption::<u16>::decode(&[2, 0, 0]),
        Err(fault(ErrorKind::InvalidTag, 0))
    );
    assert_eq!(
        FixedOption::<u16>::decode(&[255, 1, 2]),
        Err(fault(ErrorKind::InvalidTag, 0))
    );

    // Invalid padding on None reports first nonzero byte + 1.
    assert_eq!(
        FixedOption::<u16>::decode(&[0, 0, 9]),
        Err(fault(ErrorKind::InvalidPadding, 2))
    );
    assert_eq!(
        FixedOption::<u16>::decode(&[0, 5, 9]),
        Err(fault(ErrorKind::InvalidPadding, 1))
    );

    // Child domain faults rebase by +1: bool, f32, nested FixedOption, PaddedTier.
    assert_eq!(
        FixedOption::<bool>::decode(&[1, 2]),
        Err(fault(ErrorKind::InvalidBool, 1))
    );
    assert_eq!(
        FixedOption::<bool>::decode(&[0, 1]),
        Err(fault(ErrorKind::InvalidPadding, 1))
    );

    // Non-canonical f32 NaN inside FixedOption<f32> faults at offset 1.
    assert_eq!(
        FixedOption::<f32>::decode(&[1, 1, 0, 0xc0, 0x7f]),
        Err(fault(ErrorKind::InvalidFloat, 1))
    );
    let mut f32_buf = [0u8; 5];
    FixedOption::some(f32::from_bits(0x7fc0_0001)).encode_into(&mut f32_buf);
    assert_eq!(f32_buf, [1, 0, 0, 0xc0, 0x7f]);
    assert!(FixedOption::<f32>::decode(&f32_buf)
        .unwrap()
        .unwrap()
        .is_nan());

    // Nested FixedOption<FixedOption<bool>>: width = 3.
    assert_eq!(FixedOption::<FixedOption<bool>>::SIZE, 3);
    assert_eq!(
        FixedOption::<FixedOption<bool>>::decode(&[0, 0, 0]),
        Ok(FixedOption::none())
    );
    assert_eq!(
        FixedOption::<FixedOption<bool>>::decode(&[1, 0, 0]),
        Ok(FixedOption::some(FixedOption::none()))
    );
    assert_eq!(
        FixedOption::<FixedOption<bool>>::decode(&[1, 1, 1]),
        Ok(FixedOption::some(FixedOption::some(true)))
    );
    assert_eq!(
        FixedOption::<FixedOption<bool>>::decode(&[0, 0, 1]),
        Err(fault(ErrorKind::InvalidPadding, 2))
    );
    assert_eq!(
        FixedOption::<FixedOption<bool>>::decode(&[1, 0, 1]),
        Err(fault(ErrorKind::InvalidPadding, 2))
    );
    assert_eq!(
        FixedOption::<FixedOption<bool>>::decode(&[1, 1, 2]),
        Err(fault(ErrorKind::InvalidBool, 2))
    );
    assert_eq!(
        FixedOption::<FixedOption<bool>>::decode(&[1, 2, 0]),
        Err(fault(ErrorKind::InvalidTag, 1))
    );

    // FixedOption<PaddedTier> (width = 1 + 6 = 7).
    assert_eq!(PaddedTier::SIZE, 6);
    assert_eq!(FixedOption::<PaddedTier>::SIZE, 7);
    let mut pt_buf = [0xffu8; 7];
    FixedOption::some(PaddedTier::OptionalPrice(FixedOption::some(42))).encode_into(&mut pt_buf);
    assert_eq!(pt_buf, [1, 2, 1, 42, 0, 0, 0]);
    assert_eq!(
        FixedOption::<PaddedTier>::decode(&pt_buf),
        Ok(FixedOption::some(PaddedTier::OptionalPrice(
            FixedOption::some(42)
        )))
    );
    // Corrupt padding inside PaddedTier::Flag inside FixedOption<PaddedTier>.
    assert_eq!(
        FixedOption::<PaddedTier>::decode(&[1, 1, 1, 0, 0, 0, 0xaa]),
        Err(fault(ErrorKind::InvalidPadding, 6))
    );
}

#[test]
fn fixed_option_keeps_structs_lists_and_maps_fixed_stride() {
    // FixedRecord and DerivedFixedOptionAccount MUST be Kind::Fixed!
    assert_eq!(FixedRecord::KIND, Kind::Fixed);
    assert_eq!(FixedRecord::FIXED_SIZE, Some(8 + 9 + 2));
    assert_eq!(DerivedFixedOptionAccount::KIND, Kind::Fixed);
    assert_eq!(DerivedFixedOptionAccount::FIXED_SIZE, Some(8 + 9 + 33));
    assert_eq!(Order::SIZE, 50);
    assert_eq!(Order::KIND, Kind::Fixed);
    assert_eq!(Order::FIXED_SIZE, Some(50));

    // Order in a fixed-stride List<Order> uses 4 + n * 50 bytes (no directory!).
    let mut bytes = [0u8; 256];
    let mut store = SliceStore::new(&mut bytes);
    let delegate = Address::new_from_array([7u8; 32]);
    let mut acct = CollectionAccount::initialize(
        &mut store,
        CollectionAccountInit {
            orders: &[
                FixedRecordInit {
                    price: 100,
                    expiry: FixedOption::some(-5),
                    flag: FixedOption::some(true),
                },
                FixedRecordInit {
                    price: 200,
                    expiry: FixedOption::none(),
                    flag: FixedOption::none(),
                },
            ],
            opt_list: &[FixedOption::none(), FixedOption::some(99)],
            opt_map: &[
                (1, FixedOption::none()),
                (2, FixedOption::some(false)),
                (3, FixedOption::some(true)),
            ],
            var_of_fixed: Some(FixedOption::some(777)),
            nested_fixed: FixedOption::some(FixedOption::some(12345)),
            order_native: Order {
                price: 500,
                expiry: FixedOption::some(1_700_000_000),
                delegate: FixedOption::some(delegate),
            },
            padded: PaddedTier::OptionalPrice(FixedOption::none()),
            equal: EqualOptEnum::Right(FixedOption::some(-42)),
        },
    )
    .unwrap();

    // Mutate FixedOption fields via ScalarMut.
    acct.nested_fixed_mut()
        .set(FixedOption::some(FixedOption::none()))
        .unwrap();
    acct.opt_list_mut().push(FixedOption::some(123)).unwrap();
    let popped = acct.opt_list_mut().pop().unwrap();
    assert_eq!(popped, Some(FixedOption::some(123)));
    acct.opt_map_mut()
        .insert(4, FixedOption::some(true))
        .unwrap();
    let removed = acct.opt_map_mut().remove(&2).unwrap();
    assert_eq!(removed, Some(FixedOption::some(false)));

    let info = acct.commit().unwrap();
    let used = &bytes[..info.used_len as usize];

    let view = CollectionAccount::load(used).unwrap();
    assert_eq!(view.orders().len(), 2);
    assert_eq!(view.orders().get(0).unwrap().price(), 100);
    assert_eq!(
        view.orders().get(0).unwrap().expiry(),
        FixedOption::some(-5)
    );
    assert_eq!(view.orders().get(1).unwrap().expiry(), FixedOption::none());
    assert_eq!(view.opt_list().get(0), Some(FixedOption::none()));
    assert_eq!(view.opt_list().get(1), Some(FixedOption::some(99)));
    assert_eq!(view.opt_map().get(&1), Some(FixedOption::none()));
    assert_eq!(view.opt_map().get(&2), None);
    assert_eq!(view.opt_map().get(&3), Some(FixedOption::some(true)));
    assert_eq!(view.opt_map().get(&4), Some(FixedOption::some(true)));
    assert_eq!(view.var_of_fixed(), Some(FixedOption::some(777)));
    assert_eq!(view.nested_fixed(), FixedOption::some(FixedOption::none()));
    assert_eq!(view.order_native().delegate, FixedOption::some(delegate));
    assert_eq!(
        view.padded(),
        PaddedTier::OptionalPrice(FixedOption::none())
    );
    assert_eq!(view.equal(), EqualOptEnum::Right(FixedOption::some(-42)));

    // TryMapValues works seamlessly with FixedOption<bool>!
    let vals: Vec<_> = view
        .opt_map()
        .try_values()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        vals,
        vec![
            FixedOption::none(),
            FixedOption::some(true),
            FixedOption::some(true),
        ]
    );
}

#[test]
fn fixed_option_lazy_vs_checked_and_repair_of_corrupt_slot() {
    let mut bytes = [0u8; 64];
    let mut store = SliceStore::new(&mut bytes);
    let info = DerivedFixedOptionAccount::initialize(
        &mut store,
        DerivedFixedOptionAccountInit {
            price: 10,
            expiry: FixedOption::none(),
            delegate: FixedOption::none(),
        },
    )
    .unwrap()
    .commit()
    .unwrap();
    assert_eq!(info.used_len, 12 + 50);

    // Corrupt expiry's padding byte (offset 12 + 8 + 3 = 23).
    bytes[23] = 0x55;
    assert_eq!(
        DerivedFixedOptionAccount::load(&bytes[..62]).err(),
        Some(fault(ErrorKind::InvalidPadding, 23))
    );

    // Corrupt expiry's tag byte (offset 12 + 8 = 20) with invalid tag 0x07.
    bytes[20] = 0x07;
    assert_eq!(
        DerivedFixedOptionAccount::load(&bytes[..62]).err(),
        Some(fault(ErrorKind::InvalidTag, 20))
    );

    // Under lazy edit (without verify-on-load), ScalarMut::set can overwrite and repair the corrupt slot!
    #[cfg(not(feature = "verify-on-load"))]
    {
        let mut store = SliceStore::new(&mut bytes[..62]);
        let mut edit = DerivedFixedOptionAccount::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            edit.expiry_mut().try_get(),
            Err(fault(ErrorKind::InvalidTag, 20))
        );
        // Overwriting repairs the slot cleanly!
        edit.expiry_mut().set(FixedOption::some(42)).unwrap();
        edit.commit().unwrap();
        let repaired = DerivedFixedOptionAccount::load(&bytes[..62]).unwrap();
        assert_eq!(repaired.expiry(), FixedOption::some(42));
    }
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn fixed_option_corrupt_padding_poisons_checked_remove() {
    #[blubber::schema(account, namespace = "test:fixed_option_poison")]
    struct OptListAccount {
        items: List<FixedOption<u32>>,
    }

    let mut bytes = [0u8; 64];
    let mut store = SliceStore::new(&mut bytes);
    let info = OptListAccount::initialize(
        &mut store,
        OptListAccountInit {
            items: &[FixedOption::none(), FixedOption::some(7)],
        },
    )
    .unwrap()
    .commit()
    .unwrap();
    let len = info.used_len as usize;
    // Element 0 starts at 12 + 4 = 16; corrupt padding byte at 16 + 2 = 18.
    bytes[18] = 0xee;

    let mut store = SliceStore::new(&mut bytes[..len]);
    let mut edit = OptListAccount::load_trusted_mut(&mut store).unwrap();
    assert_eq!(
        edit.items_mut().remove(0),
        Err(fault(ErrorKind::InvalidPadding, 18))
    );
    // Sticky poison must reject subsequent operations and commit!
    assert_eq!(
        edit.commit().err(),
        Some(fault(ErrorKind::Poisoned, Error::NO_OFFSET))
    );
}

#[cfg(feature = "alloc")]
#[test]
fn fixed_option_owned_schema_round_trip() {
    use blubber::{OwnedSchema, VecStore, View};

    let mut buf = Vec::new();
    let mut store = VecStore::new(&mut buf);
    let info = DerivedFixedOptionAccount::initialize(
        &mut store,
        DerivedFixedOptionAccountInit {
            price: 42,
            expiry: FixedOption::some(-99),
            delegate: FixedOption::none(),
        },
    )
    .unwrap()
    .commit()
    .unwrap();

    let view = DerivedFixedOptionAccount::load(&buf[..info.used_len as usize]).unwrap();
    let owned = view.to_owned().unwrap();
    assert_eq!(owned.price, 42);
    assert_eq!(owned.expiry, FixedOption::some(-99));
    assert_eq!(owned.delegate, FixedOption::none());

    // Direct OwnedSchema round-trip on FixedOption<u64>.
    let value = FixedOption::some(0x0102_0304_0506_0708u64);
    let len = <FixedOption<u64> as OwnedSchema>::measure_owned(&value).unwrap();
    assert_eq!(len, 9);
    let mut raw = vec![0u8; len as usize];
    <FixedOption<u64> as OwnedSchema>::encode_owned(&value, &mut raw);
    let decoded = <FixedOption<u64> as OwnedSchema>::decode_owned(
        View::new(&raw, *<FixedOption<u64> as Schema>::LAYOUT, 0).unwrap(),
    )
    .unwrap();
    assert_eq!(decoded, value);
}

#[test]
fn fixed_option_d21_identity_vectors_and_distinctness() {
    use blubber::identity::{account_identity, WireDescriptor};

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/identity-vectors.json")).unwrap();
    let rows = manifest["fixed_option_vectors"].as_array().unwrap();

    // 1. Standalone FixedOption<u64>
    const U64_WIRE: &WireDescriptor = <FixedOption<u64> as Schema>::WIRE_DESCRIPTOR;
    const U64_BYTES: [u8; U64_WIRE.encoded_len()] = U64_WIRE.encode();
    let row = rows
        .iter()
        .find(|r| r["name"] == "fixed_option_u64")
        .unwrap();
    assert_eq!(
        U64_BYTES.as_slice(),
        unhex(row["descriptor_hex"].as_str().unwrap())
    );
    assert_eq!(
        account_identity("test:fixed_option", 0, &U64_BYTES).as_slice(),
        unhex(row["identity_hex"].as_str().unwrap())
    );

    // 2. Standalone FixedOption<bool>
    const BOOL_WIRE: &WireDescriptor = <FixedOption<bool> as Schema>::WIRE_DESCRIPTOR;
    const BOOL_BYTES: [u8; BOOL_WIRE.encoded_len()] = BOOL_WIRE.encode();
    let row = rows
        .iter()
        .find(|r| r["name"] == "fixed_option_bool")
        .unwrap();
    assert_eq!(
        BOOL_BYTES.as_slice(),
        unhex(row["descriptor_hex"].as_str().unwrap())
    );
    assert_eq!(
        account_identity("test:fixed_option", 0, &BOOL_BYTES).as_slice(),
        unhex(row["identity_hex"].as_str().unwrap())
    );

    // 3. Nested FixedOption<FixedOption<u64>>
    const NESTED_WIRE: &WireDescriptor = <FixedOption<FixedOption<u64>> as Schema>::WIRE_DESCRIPTOR;
    const NESTED_BYTES: [u8; NESTED_WIRE.encoded_len()] = NESTED_WIRE.encode();
    let row = rows
        .iter()
        .find(|r| r["name"] == "fixed_option_nested")
        .unwrap();
    assert_eq!(
        NESTED_BYTES.as_slice(),
        unhex(row["descriptor_hex"].as_str().unwrap())
    );
    assert_eq!(
        account_identity("test:fixed_option", 0, &NESTED_BYTES).as_slice(),
        unhex(row["identity_hex"].as_str().unwrap())
    );

    // 4. Derived account embedding FixedOption<i64> and FixedOption<Address>
    let row = rows
        .iter()
        .find(|r| r["name"] == "derived_fixed_option_account")
        .unwrap();
    assert_eq!(
        DerivedFixedOptionAccount::WIRE_DESCRIPTOR_BYTES,
        unhex(row["descriptor_hex"].as_str().unwrap())
    );
    assert_eq!(
        DerivedFixedOptionAccount::DISCRIMINATOR.as_slice(),
        unhex(row["identity_hex"].as_str().unwrap())
    );

    // 5. Strict non-collision with Option<u64>, [u8; 9], struct { bool, u64 }, and padded enum!
    #[blubber::schema(account, namespace = "test:compare")]
    struct WithVarOption {
        v: Option<u64>,
    }
    #[blubber::schema(account, namespace = "test:compare")]
    struct WithFixedOption {
        v: FixedOption<u64>,
    }
    #[blubber::schema(account, namespace = "test:compare")]
    struct WithRaw9 {
        v: [u8; 9],
    }
    #[derive(Clone, Copy, blubber::Fixed)]
    #[blubber(padded)]
    #[repr(u8)]
    enum HandMaybeU64 {
        None = 0,
        Some(u64) = 1,
    }
    #[blubber::schema(account, namespace = "test:compare")]
    struct WithPaddedEnum {
        v: HandMaybeU64,
    }
    assert_ne!(WithVarOption::DISCRIMINATOR, WithFixedOption::DISCRIMINATOR);
    assert_ne!(WithRaw9::DISCRIMINATOR, WithFixedOption::DISCRIMINATOR);
    assert_ne!(
        WithPaddedEnum::DISCRIMINATOR,
        WithFixedOption::DISCRIMINATOR
    );
    // Option<u64> remains Kind::Variable!
    assert_eq!(Option::<u64>::KIND, Kind::Variable);
    assert_eq!(WithVarOption::KIND, Kind::Variable);
    assert_eq!(WithFixedOption::KIND, Kind::Fixed);
}
