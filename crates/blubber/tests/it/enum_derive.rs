//! Derived enum wire, read, edit and ownership contracts.

#[cfg(feature = "alloc")]
use blubber::OwnedSchema;
use blubber::{
    Address, Error, ErrorKind, Fixed, Kind, List, Map, Result, Schema, SliceStore, Str, View,
};

#[blubber::schema]
#[repr(u8)]
pub enum Label {
    #[blubber(accessor = "text")]
    HTTPReady {
        value: Str,
    } = 0xff,
    Missing = 0,
    V2Order(u16) = 9,
}

#[blubber::schema]
#[repr(u8)]
pub enum Presence {
    Present = 11,
    Absent = 0,
}

#[blubber::schema]
#[repr(u8)]
pub enum Shelf {
    Lists(List<Label>) = 6,
    Record {
        state: Option<Label>,
        entries: Map<u8, Label>,
        #[blubber(accessor = "description")]
        note: Str,
    } = 3,
}

#[blubber::schema(account)]
pub struct Inventory {
    pub shelf: Shelf,
    pub labels: List<Label>,
    pub optional: Option<Label>,
    pub presence: Presence,
}

#[derive(Clone, Copy, Debug, PartialEq, blubber::Fixed)]
#[repr(u8)]
pub enum Wide {
    Pair { address: Address, other: Address } = 19,
    Bytes([u8; 64]) = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, blubber::Fixed)]
#[repr(u8)]
pub enum AtLimit {
    Bytes([u8; 127]) = 255,
}

#[derive(Clone, Copy, Debug, PartialEq, blubber::Fixed)]
#[repr(u8)]
pub enum Direction {
    Left = 8,
    Right = 0xff,
}

#[derive(Clone, Copy, Debug, PartialEq, blubber::Fixed)]
#[repr(u8)]
pub enum Flag {
    Bool(bool) = 1,
    Byte { value: u8 } = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, blubber::Fixed)]
pub struct Native {
    flag: Flag,
    direction: Direction,
}

#[blubber::schema]
#[repr(u8)]
pub enum NativeValue {
    Flag(Native) = 1,
}

#[blubber::schema(account)]
pub struct FixedAccount {
    pub native: Native,
    pub list: List<Flag>,
    pub map: Map<u8, Flag>,
}

#[blubber::schema(account)]
pub struct LabelAccount {
    pub value: Label,
}

#[blubber::schema]
#[repr(u8)]
pub enum Many {
    Arm0(List<Str>) = 0,
    Arm1(List<Str>) = 1,
    Arm2(List<Str>) = 2,
    Arm3(List<Str>) = 3,
    Arm4(List<Str>) = 4,
    Arm5(List<Str>) = 5,
    Arm6(List<Str>) = 6,
    Arm7(List<Str>) = 7,
    Arm8(List<Str>) = 8,
    Arm9(List<Str>) = 9,
    Arm10(List<Str>) = 10,
    Arm11(List<Str>) = 11,
    Arm12(List<Str>) = 12,
    Arm13(List<Str>) = 13,
    Arm14(List<Str>) = 14,
    Arm15(List<Str>) = 15,
    Arm16(List<Str>) = 16,
    Arm17(List<Str>) = 17,
    Arm18(List<Str>) = 18,
    Arm19(List<Str>) = 19,
    Arm20(List<Str>) = 20,
    Arm21(List<Str>) = 21,
    Arm22(List<Str>) = 22,
    Arm23(List<Str>) = 23,
    Arm24(List<Str>) = 24,
    Arm25(List<Str>) = 25,
    Arm26(List<Str>) = 26,
    Arm27(List<Str>) = 27,
    Arm28(List<Str>) = 28,
    Arm29(List<Str>) = 29,
    Arm30(List<Str>) = 30,
    Arm31(List<Str>) = 31,
}

#[blubber::schema(account)]
pub struct ManyAccount {
    pub choice: Many,
}

fn encode<S: Schema>(init: &S::Init<'_>) -> Result<Vec<u8>> {
    let mut bytes = vec![0; S::measure(init)? as usize];
    S::encode(init, &mut bytes);
    Ok(bytes)
}

#[test]
fn wire_shapes_and_minimum_use_tag_order() -> Result<()> {
    assert_eq!(encode::<Label>(&LabelInit::Missing)?, [0]);
    assert_eq!(encode::<Label>(&LabelInit::V2Order(500))?, [9, 244, 1]);
    assert_eq!(encode::<Label>(&LabelInit::HTTPReady { value: "" })?, [255]);
    assert_eq!(
        encode::<Label>(&LabelInit::HTTPReady { value: "é" })?,
        [255, 0xc3, 0xa9]
    );
    assert_eq!(encode::<Presence>(&PresenceInit::Present)?, [11]);
    assert_eq!(encode::<Shelf>(&ShelfInit::Lists(&[]))?, [6, 0, 0, 0, 0]);
    assert_eq!(<Label as Schema>::KIND, Kind::Variable);
    assert_eq!(<Presence as Schema>::FIXED_SIZE, None);
    assert_eq!(Presence::MIN_SIZE, 1);
    assert_eq!(Shelf::MIN_SIZE, 5);
    assert_eq!(NativeValue::MIN_SIZE, 4);
    assert_eq!(<NativeValue as Schema>::KIND, Kind::Variable);

    let view = View::new(&[9, 244, 1], u8::LAYOUT, 15)?;
    assert!(matches!(view.read::<Label>()?, LabelRef::V2Order(500)));
    let invalid = View::new(&[255, 0xff], Label::LAYOUT, 15)?;
    assert_eq!(
        invalid.read::<Label>().unwrap_err(),
        Error::new(ErrorKind::InvalidUtf8, 16)
    );
    assert_eq!(
        Label::read_removed(invalid),
        Err(Error::new(ErrorKind::InvalidUtf8, 16))
    );
    Ok(())
}

#[test]
fn nested_payload_and_collection_editors_share_the_wire() -> Result<()> {
    let mut bytes = [0; 512];
    let init = InventoryInit {
        shelf: ShelfInit::Record {
            state: Some(LabelInit::V2Order(17)),
            entries: &[(7, LabelInit::Missing)],
            note: "old",
        },
        labels: &[LabelInit::V2Order(9)],
        optional: Some(LabelInit::Missing),
        presence: PresenceInit::Absent,
    };
    let mut store = SliceStore::new(&mut bytes);
    let mut inventory = Inventory::initialize(&mut store, init)?;
    let mut shelf = inventory.shelf_mut();
    let mut payload = shelf.record_mut()?;
    assert_eq!(payload.description(), "old");
    payload.reborrow().description_mut().set("new")?;
    payload
        .entries_mut()
        .get_mut(&7)?
        .unwrap()
        .set(LabelInit::HTTPReady { value: "mapped" })?;
    let mut state = payload.state_mut().into_get_mut()?.unwrap();
    state.v2_order_mut()?.set(18)?;
    assert!(matches!(payload.try_state()?, Some(LabelRef::V2Order(18))));
    payload.validate()?;
    assert!(matches!(shelf.try_get()?, ShelfRef::Record(_)));
    shelf.reborrow().validate()?;
    inventory
        .labels_mut()
        .with_mut(0, |label| label.text_mut().map(|_| ()))
        .unwrap_err();
    inventory
        .labels_mut()
        .with_mut(0, |label| label.set(LabelInit::HTTPReady { value: "list" }))?;
    let mut label = inventory.optional_mut().into_get_mut()?.unwrap();
    assert_eq!(label.text_mut().err(), Some(ErrorKind::WrongVariant.into()));
    assert!(label.is_missing()?);
    label.set(LabelInit::HTTPReady { value: "" })?;
    label.text_mut()?.push_str("option")?;
    let mut presence = inventory.presence_mut();
    assert!(presence.is_absent()?);
    let projection: PresenceVariantMut = presence.variant_mut()?;
    assert!(matches!(projection, PresenceVariantMut::Absent));
    presence.set(PresenceInit::Present)?;
    assert!(matches!(presence.get(), PresenceRef::Present));
    inventory.commit()?;

    let read = Inventory::load(&bytes)?;
    assert!(matches!(
        read.try_optional()?,
        Some(LabelRef::HTTPReady { value: "option" })
    ));
    assert!(matches!(
        read.try_labels()?.try_get(0)?,
        Some(LabelRef::HTTPReady { value: "list" })
    ));
    if let ShelfRef::Record(payload) = read.try_shelf()? {
        assert_eq!(payload.try_description()?, "new");
        assert!(matches!(
            payload.try_entries()?.try_get(&7)?,
            Some(LabelRef::HTTPReady { value: "mapped" })
        ));
    } else {
        panic!("expected the record variant");
    }
    read.validate()
}

fn fixed_bytes<T: Fixed>(value: T) -> Vec<u8> {
    let mut bytes = vec![0xa5u8; T::SIZE as usize];
    value.encode_into(&mut bytes);
    bytes
}

#[test]
fn fixed_enums_follow_native_codec_and_collection_geometry() -> Result<()> {
    let a = Address::new_from_array([1; 32]);
    let b = Address::new_from_array([2; 32]);
    let wide = Wide::Pair {
        address: a,
        other: b,
    };
    assert_eq!(Wide::SIZE, 65);
    let bytes = fixed_bytes(wide);
    assert_eq!(bytes[0], 19);
    assert_eq!(&bytes[1..33], a.as_ref());
    assert_eq!(&bytes[33..], b.as_ref());
    assert_eq!(Wide::decode(&bytes)?, wide);
    assert_eq!(
        Wide::decode(&fixed_bytes(Wide::Bytes([6; 64])))?,
        Wide::Bytes([6; 64])
    );
    assert_eq!(AtLimit::SIZE, 128);
    assert_eq!(
        AtLimit::decode(&fixed_bytes(AtLimit::Bytes([7; 127])))?,
        AtLimit::Bytes([7; 127])
    );
    assert_eq!(fixed_bytes(Direction::Right), [255]);
    assert_eq!(Direction::SIZE, 1);
    assert_eq!(
        fixed_bytes(Native {
            flag: Flag::Bool(true),
            direction: Direction::Left
        }),
        [1, 1, 8]
    );
    assert_eq!(
        Flag::decode(&[99]),
        Err(Error::new(ErrorKind::Truncated, 1))
    );
    assert_eq!(
        Flag::decode(&[99, 2]),
        Err(Error::new(ErrorKind::InvalidTag, 0))
    );
    assert_eq!(
        Flag::decode(&[1, 2]),
        Err(Error::new(ErrorKind::InvalidBool, 1))
    );
    assert_eq!(
        Flag::decode(&[1, 2, 3]),
        Err(Error::new(ErrorKind::InvalidBoundary, 2))
    );
    assert_eq!(
        encode::<List<Flag>>(&&[Flag::Bool(true), Flag::Byte { value: 6 }][..])?,
        [2, 0, 0, 0, 1, 1, 3, 6]
    );
    assert_eq!(<Flag as Schema>::KIND, Kind::Fixed);
    Ok(())
}

#[test]
fn wide_dispatch_executes_outlined_payload_arms() -> Result<()> {
    let mut bytes = [0; 128];
    let mut store = SliceStore::new(&mut bytes);
    let mut account = ManyAccount::initialize(
        &mut store,
        ManyAccountInit {
            choice: ManyInit::Arm0(&["a"]),
        },
    )?;
    let mut choice = account.choice_mut();
    let ManyVariantMut::Arm0(mut items) = choice.variant_mut()? else {
        panic!("expected arm zero");
    };
    items.push("second")?;
    let ManyRef::Arm0(items) = choice.try_get()? else {
        panic!("expected arm zero");
    };
    assert_eq!(items.try_get(1)?, Some("second"));
    choice.set(ManyInit::Arm31(&["last"]))?;
    let ManyVariantMut::Arm31(mut items) = choice.variant_mut()? else {
        panic!("expected arm 31");
    };
    items.push("after")?;
    let ManyRef::Arm31(items) = choice.try_get()? else {
        panic!("expected arm 31");
    };
    assert_eq!(items.try_get(1)?, Some("after"));
    account.commit()?;
    ManyAccount::load(&bytes)?.validate()
}

#[cfg(feature = "alloc")]
#[test]
fn owned_round_trip_copies_only_the_active_variant() -> Result<()> {
    let mut bytes = [0; 256];
    let mut store = SliceStore::new(&mut bytes);
    let mut account = Inventory::initialize(
        &mut store,
        InventoryInit {
            shelf: ShelfInit::Record {
                state: Some(LabelInit::HTTPReady { value: "one" }),
                entries: &[(1, LabelInit::V2Order(16))],
                note: "copy",
            },
            labels: &[],
            optional: None,
            presence: PresenceInit::Absent,
        },
    )?;
    let mut shelf = account.shelf_mut();
    let first = shelf.to_owned()?;
    let second = shelf.try_get()?.to_owned()?;
    let third = shelf.record_mut()?.to_owned()?;
    shelf.set(ShelfInit::Lists(&[]))?;
    let expected = encode::<Shelf>(&ShelfInit::Record {
        state: Some(LabelInit::HTTPReady { value: "one" }),
        entries: &[(1, LabelInit::V2Order(16))],
        note: "copy",
    })?;
    for owned in [first, second, third] {
        let mut wire = vec![0; Shelf::measure_owned(&owned)? as usize];
        Shelf::encode_owned(&owned, &mut wire);
        assert_eq!(wire, expected);
        let view = View::new(&wire, Shelf::LAYOUT, 12)?;
        let ShelfOwned::Record {
            state: Some(LabelOwned::HTTPReady { value }),
            entries,
            note,
        } = Shelf::decode_owned(view)?
        else {
            panic!("expected the owned record");
        };
        assert_eq!(value, "one");
        assert!(matches!(entries.as_slice(), [(1, LabelOwned::V2Order(16))]));
        assert_eq!(note, "copy");
    }
    let inline = View::new(&[255, b'x'], Label::LAYOUT, 0)?
        .read::<Label>()?
        .to_owned()?;
    assert!(matches!(inline, LabelOwned::HTTPReady { value } if value == "x"));
    Ok(())
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn lazy_enum_dispatch_preserves_error_precedence_and_poison() -> Result<()> {
    use blubber::WriteStorage;
    for (payload, expected) in [
        (&[99][..], Error::new(ErrorKind::InvalidTag, 12)),
        (&[0, 255][..], Error::new(ErrorKind::InvalidBoundary, 13)),
        (&[9, 0][..], Error::new(ErrorKind::Truncated, 13)),
    ] {
        for operation in 0..3 {
            let mut bytes = Vec::from(LabelAccount::DISCRIMINATOR);
            bytes.extend_from_slice(&(12 + payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(payload);
            let before = bytes.clone();
            let mut store = SliceStore::new(&mut bytes);
            let mut account = LabelAccount::load_trusted_mut(&mut store)?;
            let mut value = account.value_mut();
            assert_eq!(value.is_missing(), Err(expected));
            assert_eq!(value.is_missing(), Err(expected));
            assert_eq!(
                match operation {
                    0 => value.text_mut().err(),
                    1 => value.variant_mut().err(),
                    _ => value.set(LabelInit::Missing).err(),
                },
                Some(expected)
            );
            assert_eq!(value.try_get().unwrap_err(), ErrorKind::Poisoned.into());
            assert!(store.is_poisoned());
            assert_eq!(bytes, before);
        }
    }
    Ok(())
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn fixed_derived_setters_replace_corrupted_tags() -> Result<()> {
    let mut bytes = [0; 128];
    let mut store = SliceStore::new(&mut bytes);
    FixedAccount::initialize(
        &mut store,
        FixedAccountInit {
            native: Native {
                flag: Flag::Bool(true),
                direction: Direction::Left,
            },
            list: &[Flag::Bool(true)],
            map: &[(4, Flag::Byte { value: 5 })],
        },
    )?
    .commit()?;
    let (native, list, map) = {
        let root = View::load::<FixedAccount>(&bytes, FixedAccount::DISCRIMINATOR)?;
        (
            root.field(0)?.base() as usize,
            root.field(1)?.base() as usize,
            root.field(2)?.base() as usize,
        )
    };
    for offset in [native, list + 4, map + 5] {
        bytes[offset] = 99;
    }
    let mut store = SliceStore::new(&mut bytes);
    let mut account = FixedAccount::load_trusted_mut(&mut store)?;
    assert_eq!(
        account.try_native(),
        Err(Error::new(ErrorKind::InvalidTag, native as u32))
    );
    account.native_mut().set(Native {
        flag: Flag::Byte { value: 1 },
        direction: Direction::Right,
    })?;
    account
        .list_mut()
        .with_mut(0, |flag| flag.set(Flag::Bool(false)))?;
    account
        .map_mut()
        .get_mut(&4)?
        .unwrap()
        .set(Flag::Bool(true))?;
    account.commit()?;
    FixedAccount::load(&bytes)?.validate()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
pub enum PaddedTier {
    Empty = 0,
    Flag(bool) = 1,
    Wide(u32) = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
pub enum PaddedNamed {
    Idle = 0,
    Pair { flag: bool, code: u16 } = 4,
    Big([u8; 8]) = 9,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
pub enum PaddedAtLimit {
    Empty = 0,
    Bytes([u8; 127]) = 255,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
pub struct PaddedHolder {
    pub head: u8,
    pub tier: PaddedTier,
}

#[blubber::schema(account, namespace = "test:derived_padded_tier_account")]
pub struct DerivedPaddedTierAccount {
    pub tier: PaddedTier,
}

#[blubber::schema(account)]
pub struct PaddedAccount {
    pub holder: PaddedHolder,
    pub list: List<PaddedTier>,
    pub map: Map<u8, PaddedTier>,
    pub opt: Option<PaddedTier>,
}

#[test]
fn padded_fixed_enums_wire_precedence_identity_and_zero_fill() -> Result<()> {
    assert_eq!(PaddedTier::SIZE, 5);
    assert_eq!(PaddedTier::KIND, Kind::Fixed);
    assert_eq!(PaddedTier::FIXED_SIZE, Some(5));
    assert_eq!(PaddedTier::MIN_SIZE, 5);
    assert_eq!(PaddedNamed::SIZE, 9);
    assert_eq!(PaddedAtLimit::SIZE, 128);
    assert_eq!(PaddedHolder::SIZE, 6);

    // Dirty destination buffer must have all trailing padding bytes zeroed.
    assert_eq!(fixed_bytes(PaddedTier::Empty), [0, 0, 0, 0, 0]);
    assert_eq!(fixed_bytes(PaddedTier::Flag(false)), [1, 0, 0, 0, 0]);
    assert_eq!(fixed_bytes(PaddedTier::Flag(true)), [1, 1, 0, 0, 0]);
    assert_eq!(
        fixed_bytes(PaddedTier::Wide(0x1122_3344)),
        [2, 0x44, 0x33, 0x22, 0x11]
    );
    assert_eq!(
        fixed_bytes(PaddedNamed::Pair {
            flag: true,
            code: 0x0506
        }),
        [4, 1, 6, 5, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        PaddedAtLimit::decode(&fixed_bytes(PaddedAtLimit::Empty))?,
        PaddedAtLimit::Empty
    );
    assert_eq!(
        PaddedAtLimit::decode(&fixed_bytes(PaddedAtLimit::Bytes([0x5a; 127])))?,
        PaddedAtLimit::Bytes([0x5a; 127])
    );

    // Exact precedence agreement between decode, validate_fixed, and validate on exact-width slots.
    let cases = [
        ([0u8, 0, 0, 0, 0], None),
        ([1, 1, 0, 0, 0], None),
        ([2, 1, 2, 3, 4], None),
        ([99, 0, 0, 0, 0], Some((ErrorKind::InvalidTag, 0u32))),
        ([0, 1, 0, 0, 0], Some((ErrorKind::InvalidPadding, 1))),
        ([0, 0, 0, 0xff, 0], Some((ErrorKind::InvalidPadding, 3))),
        ([1, 2, 0xff, 0, 0], Some((ErrorKind::InvalidBool, 1))),
        ([1, 1, 0, 0, 0xff], Some((ErrorKind::InvalidPadding, 4))),
    ];
    for (wire, expected) in cases {
        let expected_err = expected.map(|(k, off)| Error::new(k, off));
        assert_eq!(PaddedTier::decode(&wire).err(), expected_err);
        assert_eq!(
            blubber_core::validate_fixed(&wire, PaddedTier::LAYOUT).err(),
            expected_err
        );
        assert_eq!(
            blubber_core::validate(&wire, PaddedTier::LAYOUT, blubber_core::MAX_DEPTH).err(),
            expected_err
        );
    }
    assert_eq!(
        PaddedTier::decode(&[0, 0]),
        Err(Error::new(ErrorKind::Truncated, 2))
    );
    assert_eq!(
        PaddedTier::decode(&[0, 0, 0, 0, 0, 0]),
        Err(Error::new(ErrorKind::InvalidBoundary, 5))
    );

    // Nested inside #[derive(Fixed)] struct rebases InvalidPadding to struct offset.
    let mut bad_holder = fixed_bytes(PaddedHolder {
        head: 7,
        tier: PaddedTier::Flag(true),
    });
    bad_holder[4] = 0xaa;
    assert_eq!(
        PaddedHolder::decode(&bad_holder),
        Err(Error::new(ErrorKind::InvalidPadding, 4))
    );
    assert_eq!(
        blubber_core::validate_fixed(&bad_holder, PaddedHolder::LAYOUT),
        Err(Error::new(ErrorKind::InvalidPadding, 4))
    );

    // D21 Node 11 Rule 3 identity matches golden vector in identity-vectors.json.
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/identity-vectors.json")).unwrap();
    let row = vectors["enum_vectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "derived_padded_tier_account")
        .unwrap();
    assert_eq!(
        row["descriptor_hex"],
        DerivedPaddedTierAccount::WIRE_DESCRIPTOR_BYTES
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    assert_eq!(
        row["identity_hex"],
        DerivedPaddedTierAccount::DISCRIMINATOR
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    assert_eq!(ErrorKind::InvalidPadding as u16, 33);
    assert_eq!(
        Error::new(ErrorKind::InvalidPadding, 0).custom_code(),
        Some(0xB121)
    );
    Ok(())
}

#[test]
fn padded_fixed_enums_in_accounts_overwrite_stale_bytes_and_poison_on_lazy_fault() -> Result<()> {
    let mut bytes = [0u8; 256];
    let mut store = SliceStore::new(&mut bytes);
    let mut account = PaddedAccount::initialize(
        &mut store,
        PaddedAccountInit {
            holder: PaddedHolder {
                head: 9,
                tier: PaddedTier::Wide(0xffff_ffff),
            },
            list: &[PaddedTier::Wide(0xdead_beef), PaddedTier::Flag(true)],
            map: &[(1, PaddedTier::Wide(0x0102_0304)), (2, PaddedTier::Empty)],
            opt: Some(PaddedTier::Wide(0xaabb_ccdd)),
        },
    )?;

    // Overwrite wide variant with narrower/unit variant: stale non-zero bytes must be zeroed!
    account.holder_mut().set(PaddedHolder {
        head: 9,
        tier: PaddedTier::Empty,
    })?;
    account
        .list_mut()
        .with_mut(0, |slot| slot.set(PaddedTier::Flag(false)))?;
    account
        .map_mut()
        .get_mut(&1)?
        .unwrap()
        .set(PaddedTier::Empty)?;
    account.opt_mut().set(Some(PaddedTier::Empty))?;
    let receipt = account.commit()?;
    assert!(receipt.used_len > 12);

    let loaded = PaddedAccount::load(&bytes)?;
    assert_eq!(loaded.holder().tier, PaddedTier::Empty);
    assert_eq!(loaded.list().get(0), Some(PaddedTier::Flag(false)));
    assert_eq!(loaded.map().get(&1), Some(PaddedTier::Empty));
    assert_eq!(loaded.opt(), Some(PaddedTier::Empty));
    loaded.validate()?;

    #[cfg(feature = "alloc")]
    {
        let owned = loaded.to_owned()?;
        assert_eq!(owned.holder.tier, PaddedTier::Empty);
        assert_eq!(
            owned.list,
            vec![PaddedTier::Flag(false), PaddedTier::Flag(true)]
        );
        assert_eq!(
            owned.map,
            vec![(1, PaddedTier::Empty), (2, PaddedTier::Empty)]
        );
        assert_eq!(owned.opt, Some(PaddedTier::Empty));
    }

    // Corrupt trailing padding in list[0] (Flag(false), tag @ list_base+4, bool @ +5, pad @ +6..+9).
    let list_base = {
        let root = View::load::<PaddedAccount>(&bytes, PaddedAccount::DISCRIMINATOR)?;
        root.field(1)?.base() as usize
    };
    let pad_offset = list_base + 4 + 3; // byte 3 of list[0]
    let mut corrupt = bytes;
    corrupt[pad_offset] = 0x7f;

    // Shared load rejects at exact account-relative InvalidPadding offset.
    assert_eq!(
        PaddedAccount::load(&corrupt).err(),
        Some(Error::new(ErrorKind::InvalidPadding, pad_offset as u32))
    );

    #[cfg(not(feature = "verify-on-load"))]
    {
        use blubber::WriteStorage;
        // Lazy mutable fixed-slot overwrite repairs corrupt padding without poisoning.
        let mut repair_buf = corrupt;
        let mut repair_store = SliceStore::new(&mut repair_buf);
        let mut edit = PaddedAccount::load_trusted_mut(&mut repair_store)?;
        assert_eq!(
            edit.list().try_get(0),
            Err(Error::new(ErrorKind::InvalidPadding, pad_offset as u32))
        );
        edit.list_mut()
            .with_mut(0, |slot| slot.set(PaddedTier::Empty))?;
        edit.commit()?;
        assert!(!repair_store.is_poisoned());
        PaddedAccount::load(&repair_buf)?.validate()?;

        // Lazy mutable removal reading corrupt padding sets sticky poison without mutating bytes.
        let mut poison_buf = corrupt;
        let before = poison_buf;
        let mut poison_store = SliceStore::new(&mut poison_buf);
        let mut edit = PaddedAccount::load_trusted_mut(&mut poison_store)?;
        assert_eq!(
            edit.list_mut().remove(0),
            Err(Error::new(ErrorKind::InvalidPadding, pad_offset as u32))
        );
        assert_eq!(edit.commit(), Err(ErrorKind::Poisoned.into()));
        assert!(poison_store.is_poisoned());
        assert_eq!(poison_buf, before);
    }
    Ok(())
}
