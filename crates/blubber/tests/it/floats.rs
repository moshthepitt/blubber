//! Float (`f32` and `f64`) encodings, canonical NaNs, descriptors, validation, edits, and poison rules.

use blubber::{
    identity::WireDescriptor, Error, ErrorKind, Fixed, Kind, List, Map, Schema, SliceStore, View,
};
use blubber_core::{check_layout, fixed_region, validate, validate_fixed, Layout, Leaf, MAX_DEPTH};

#[derive(Clone, Copy, Debug, PartialEq, blubber::Fixed)]
struct PackedFloat {
    tag: u8,
    f32_val: f32,
    f64_val: f64,
}

#[blubber::schema(account, namespace = "test:floats")]
struct FloatAccount {
    scalar32: f32,
    scalar64: f64,
    maybe32: Option<f32>,
    values64: List<f64>,
    map32: Map<u16, f32>,
    packed: PackedFloat,
    maybe64: Option<f64>,
    values32: List<f32>,
    map64: Map<u16, f64>,
}

macro_rules! encoded_account {
    ($account:ty, $init:expr) => {{
        let init = $init;
        let body = <$account>::measure(&init).unwrap() as usize;
        let mut bytes = vec![0u8; 12 + body];
        let mut store = SliceStore::new(&mut bytes);
        <$account>::initialize(&mut store, init)
            .unwrap()
            .commit()
            .unwrap();
        bytes
    }};
}

// Each pair contains native input bits followed by the expected wire bits.
const FLOAT_CASES: [([u32; 2], [u64; 2]); 7] = [
    (
        [0xffc0_0001, 0x7fc0_0000],
        [0xfff8_0000_0000_0001, 0x7ff8_0000_0000_0000],
    ),
    (
        [0xff80_0001, 0x7fc0_0000],
        [0xfff0_0000_0000_0001, 0x7ff8_0000_0000_0000],
    ),
    ([0, 0], [0, 0]),
    ([0x8000_0000; 2], [0x8000_0000_0000_0000; 2]),
    ([1, 1], [1, 1]),
    ([0x7f80_0000; 2], [0x7ff0_0000_0000_0000; 2]),
    ([0xff80_0000; 2], [0xfff0_0000_0000_0000; 2]),
];

fn fixed_bytes<T: Fixed>(value: T) -> Vec<u8> {
    let mut bytes = vec![0u8; T::SIZE as usize];
    value.encode_into(&mut bytes);
    bytes
}

#[test]
fn fixed_encode_canonicalizes_nans_and_preserves_other_bits() {
    assert_eq!(fixed_bytes(1.0f32), [0x00, 0x00, 0x80, 0x3f]);
    assert_eq!(fixed_bytes(f32::NAN), [0x00, 0x00, 0xc0, 0x7f]);
    let custom_qnan32 = f32::from_bits(0x7fc0_0001);
    let snan32 = f32::from_bits(0xff80_0001);
    assert_eq!(fixed_bytes(custom_qnan32), [0x00, 0x00, 0xc0, 0x7f]);
    assert_eq!(fixed_bytes(snan32), [0x00, 0x00, 0xc0, 0x7f]);

    let neg_zero32 = fixed_bytes(-0.0f32);
    assert_eq!(neg_zero32, [0x00, 0x00, 0x00, 0x80]);
    assert_eq!(f32::decode(&neg_zero32).unwrap().to_bits(), 0x8000_0000);

    let subnormal32 = f32::from_bits(1);
    assert_eq!(fixed_bytes(subnormal32), [0x01, 0x00, 0x00, 0x00]);
    assert_eq!(f32::decode(&[0x01, 0x00, 0x00, 0x00]).unwrap().to_bits(), 1);
    assert_eq!(fixed_bytes(f32::INFINITY), [0x00, 0x00, 0x80, 0x7f]);
    assert_eq!(fixed_bytes(f32::NEG_INFINITY), [0x00, 0x00, 0x80, 0xff]);
    assert_eq!(
        f32::decode(&[0x00, 0x00, 0x80, 0x7f]).unwrap().to_bits(),
        f32::INFINITY.to_bits()
    );
    assert_eq!(
        f32::decode(&[0x00, 0x00, 0x80, 0xff]).unwrap().to_bits(),
        f32::NEG_INFINITY.to_bits()
    );

    assert_eq!(
        fixed_bytes(-0.0f64),
        [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80]
    );
    assert_eq!(
        f64::decode(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80])
            .unwrap()
            .to_bits(),
        0x8000_0000_0000_0000
    );
    assert_eq!(
        fixed_bytes(f64::INFINITY),
        [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x7f]
    );
    assert_eq!(
        fixed_bytes(f64::NEG_INFINITY),
        [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0xff]
    );
    assert_eq!(
        fixed_bytes(f64::NAN),
        [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x7f]
    );
    let neg_nan64 = f64::from_bits(0xfff8_0000_0000_0000);
    let custom_qnan64 = f64::from_bits(0x7ff8_0000_0000_0001);
    assert_eq!(
        fixed_bytes(neg_nan64),
        [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x7f]
    );
    assert_eq!(
        fixed_bytes(custom_qnan64),
        [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x7f]
    );
    let subnormal64 = f64::from_bits(1);
    assert_eq!(fixed_bytes(subnormal64), [1, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(f64::decode(&[1, 0, 0, 0, 0, 0, 0, 0]).unwrap().to_bits(), 1);
}

#[test]
fn fixed_decode_and_validation_reject_noncanonical_nans_and_bad_lengths() {
    let invalid_nan32 = [0x01, 0x00, 0xc0, 0x7f];
    let neg_nan32 = [0x00, 0x00, 0xc0, 0xff];
    assert_eq!(
        f32::decode(&invalid_nan32),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
    assert_eq!(
        f32::decode(&neg_nan32),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
    assert_eq!(
        Error::new(ErrorKind::InvalidFloat, 0).custom_code(),
        Some(0xB120)
    );
    assert_eq!(ErrorKind::InvalidFloat as u16, 32);

    assert_eq!(
        fixed_region(&[0x01, 0x00, 0xc0], f32::LAYOUT),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        validate_fixed(&[0x01, 0x00, 0xc0], f32::LAYOUT),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        f32::decode(&[0x01, 0x00, 0xc0]),
        Err(Error::new(ErrorKind::Truncated, 3))
    );
    assert!(fixed_region(&invalid_nan32, f32::LAYOUT).is_ok());
    assert_eq!(
        validate_fixed(&invalid_nan32, f32::LAYOUT),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
    assert_eq!(
        fixed_region(&[0x01, 0x00, 0xc0, 0x7f, 0xff], f32::LAYOUT),
        Err(Error::new(ErrorKind::InvalidBoundary, 4))
    );
    assert_eq!(
        validate_fixed(&[0x01, 0x00, 0xc0, 0x7f, 0xff], f32::LAYOUT),
        Err(Error::new(ErrorKind::InvalidBoundary, 4))
    );
    assert_eq!(
        f32::decode(&[0x01, 0x00, 0xc0, 0x7f, 0xff]),
        Err(Error::new(ErrorKind::InvalidBoundary, 4))
    );

    let invalid_nan64 = [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x7f];
    let neg_nan64 = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0xff];
    assert_eq!(
        f64::decode(&invalid_nan64),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
    assert_eq!(
        f64::decode(&neg_nan64),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
    assert_eq!(
        validate_fixed(&invalid_nan64, f64::LAYOUT),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
    assert_eq!(
        validate(&[0x00, 0x00, 0xc0, 0x7f], f32::LAYOUT, MAX_DEPTH),
        Ok(())
    );
    assert_eq!(
        validate(&invalid_nan32, f32::LAYOUT, MAX_DEPTH),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
    assert_eq!(
        validate(
            &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x7f],
            f64::LAYOUT,
            MAX_DEPTH
        ),
        Ok(())
    );
    assert_eq!(
        validate(&invalid_nan64, f64::LAYOUT, MAX_DEPTH),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
}

#[test]
fn flat_float_roots_and_packed_fields_reject_noncanonical_nans() {
    let invalid32 = 0x7fc0_0001u32.to_le_bytes();
    let invalid64 = 0x7ff8_0000_0000_0001u64.to_le_bytes();
    for (bytes, checked) in [
        (&invalid32[..], blubber::__layout_of!(f32)),
        (&invalid64[..], blubber::__layout_of!(f64)),
    ] {
        assert_eq!(
            validate(bytes, &Layout::Flat { checked }, MAX_DEPTH),
            Err(Error::new(ErrorKind::InvalidFloat, 0))
        );
    }

    let packed = PackedFloat {
        tag: 1,
        f32_val: f32::NAN,
        f64_val: 1.0,
    };
    let flat = Layout::Flat {
        checked: blubber::__layout_of!(PackedFloat),
    };
    for (at, invalid) in [(1, &invalid32[..]), (5, &invalid64[..])] {
        let mut bytes = fixed_bytes(packed);
        bytes[at..at + invalid.len()].copy_from_slice(invalid);
        let expected = Error::new(ErrorKind::InvalidFloat, at as u32);
        assert_eq!(PackedFloat::decode(&bytes), Err(expected));
        assert_eq!(validate_fixed(&bytes, &flat), Err(expected));
    }
}

#[test]
fn account_options_report_the_noncanonical_nan_offset() {
    let valid = encoded_account!(
        FloatAccount,
        FloatAccountInit {
            scalar32: 1.0,
            scalar64: 2.0,
            maybe32: Some(f32::NAN),
            values64: &[],
            map32: &[],
            packed: PackedFloat {
                tag: 1,
                f32_val: 3.0,
                f64_val: 4.0,
            },
            maybe64: Some(f64::NAN),
            values32: &[],
            map64: &[],
        }
    );
    let view = View::load::<FloatAccount>(&valid, FloatAccount::DISCRIMINATOR).unwrap();
    let invalid32 = 0x7fc0_0001u32.to_le_bytes();
    let invalid64 = 0x7ff8_0000_0000_0001u64.to_le_bytes();
    for (field, invalid) in [(2, &invalid32[..]), (6, &invalid64[..])] {
        let payload = view.field(field).unwrap().base() + 1;
        let mut bytes = valid.clone();
        let at = payload as usize;
        bytes[at..at + invalid.len()].copy_from_slice(invalid);
        let expected = Error::new(ErrorKind::InvalidFloat, payload);
        assert_eq!(FloatAccount::load(&bytes).err(), Some(expected));

        let loaded = View::load_trusted::<FloatAccount>(&bytes, FloatAccount::DISCRIMINATOR);
        if cfg!(feature = "verify-on-load") {
            assert_eq!(loaded.err(), Some(expected));
        } else {
            let view = loaded.unwrap();
            let root = view.read::<FloatAccount>().unwrap();
            let error = if field == 2 {
                root.try_maybe32().err()
            } else {
                root.try_maybe64().err()
            };
            assert_eq!(error, Some(expected));
            assert_eq!(view.validate(), Err(expected));
        }
    }
}

#[test]
fn descriptor_tags_13_and_14_and_schema_properties() {
    assert_eq!(f32::KIND, Kind::Fixed);
    assert_eq!(f32::FIXED_SIZE, Some(4));
    assert_eq!(f32::MIN_SIZE, 4);
    assert_eq!(f32::WIRE_DESCRIPTOR.encoded_len(), 5);
    assert_eq!(f32::WIRE_DESCRIPTOR.encode::<5>(), [1, 0, 0, 0, 13]);
    assert_eq!(WireDescriptor::F32.fixed_width(), Some(4));
    assert!(matches!(f32::LAYOUT, &Layout::Leaf(Leaf::F32)));
    assert_eq!(f32::__HEADER, &[13, 4, 1, 0, 0, 0, 0, 0]);
    check_layout(f32::LAYOUT, MAX_DEPTH).unwrap();

    assert_eq!(f64::KIND, Kind::Fixed);
    assert_eq!(f64::FIXED_SIZE, Some(8));
    assert_eq!(f64::MIN_SIZE, 8);
    assert_eq!(f64::WIRE_DESCRIPTOR.encoded_len(), 5);
    assert_eq!(f64::WIRE_DESCRIPTOR.encode::<5>(), [1, 0, 0, 0, 14]);
    assert_eq!(WireDescriptor::F64.fixed_width(), Some(8));
    assert!(matches!(f64::LAYOUT, &Layout::Leaf(Leaf::F64)));
    assert_eq!(f64::__HEADER, &[14, 8, 1, 0, 0, 0, 0, 0]);
    check_layout(f64::LAYOUT, MAX_DEPTH).unwrap();

    for header in [f32::__HEADER, f64::__HEADER] {
        let mut words: [u32; 8] = header.try_into().unwrap();
        assert!(blubber_core::certify(&words, 0, MAX_DEPTH).is_some());
        words[1] += 1;
        assert!(blubber_core::certify(&words, 0, MAX_DEPTH).is_none());
        words[1] = header[1];
        words[6] = 1;
        assert!(blubber_core::certify(&words, 0, MAX_DEPTH).is_none());
    }

    // Canonical identity distinguishes f32/f64 from unsigned/signed/raw of equal byte width.
    assert_ne!(
        f32::WIRE_DESCRIPTOR.encode::<5>().as_slice(),
        u32::WIRE_DESCRIPTOR.encode::<9>().as_slice()
    );
    assert_ne!(
        f32::WIRE_DESCRIPTOR.encode::<5>().as_slice(),
        i32::WIRE_DESCRIPTOR.encode::<9>().as_slice()
    );
    assert_ne!(
        f32::WIRE_DESCRIPTOR.encode::<5>().as_slice(),
        <[u8; 4]>::WIRE_DESCRIPTOR.encode::<9>().as_slice()
    );
    assert_ne!(
        f64::WIRE_DESCRIPTOR.encode::<5>().as_slice(),
        u64::WIRE_DESCRIPTOR.encode::<9>().as_slice()
    );
    assert_ne!(
        f64::WIRE_DESCRIPTOR.encode::<5>().as_slice(),
        i64::WIRE_DESCRIPTOR.encode::<9>().as_slice()
    );
    assert_ne!(
        f64::WIRE_DESCRIPTOR.encode::<5>().as_slice(),
        <[u8; 8]>::WIRE_DESCRIPTOR.encode::<9>().as_slice()
    );

    // Floats never carry the unrestricted optimization flag even inside fixed structs.
    let packed_layout = <PackedFloat as blubber::RootSchema>::__layout();
    assert!(!packed_layout.is_unrestricted());
}

#[test]
fn flat_float_children_validate_and_iterate_in_fixed_lists_and_maps() {
    fn check<F: Fixed + Schema>(canonical: &[u8], list_layout: Layout, map_layout: Layout) {
        let mut list = 2u32.to_le_bytes().to_vec();
        list.extend_from_slice(canonical);
        list.extend_from_slice(canonical);
        let mut map = 2u32.to_le_bytes().to_vec();
        map.push(1);
        map.extend_from_slice(canonical);
        map.push(2);
        map.extend_from_slice(canonical);

        for (bytes, layout, value_at) in [
            (&mut list, list_layout, 4 + canonical.len()),
            (&mut map, map_layout, 6 + canonical.len()),
        ] {
            let base = 20;
            View::new(bytes, layout, base).unwrap().validate().unwrap();
            bytes[value_at] = 1;
            let view = View::new(bytes, layout, base).unwrap();
            assert_eq!(
                view.validate(),
                Err(Error::new(ErrorKind::InvalidFloat, base + value_at as u32))
            );
        }
        let view = View::new(&list, list_layout, 0).unwrap();
        let mut items = view.read::<List<F>>().unwrap().try_iter();
        assert!(items.next().unwrap().is_ok());
        assert_eq!(
            items.next().unwrap().err(),
            Some(Error::new(ErrorKind::InvalidFloat, 4 + F::SIZE))
        );
        assert!(items.next().is_none());

        let view = View::new(&map, map_layout, 0).unwrap();
        let mut items = view.read::<Map<u8, F>>().unwrap().try_values();
        assert!(items.next().unwrap().is_ok());
        assert_eq!(
            items.next().unwrap().err(),
            Some(Error::new(ErrorKind::InvalidFloat, 6 + F::SIZE))
        );
        assert!(items.next().is_none());
    }
    check::<f32>(
        &fixed_bytes(f32::NAN),
        Layout::Flat {
            checked: blubber::__layout_of!(List<f32>),
        },
        Layout::Flat {
            checked: blubber::__layout_of!(Map<u8, f32>),
        },
    );
    check::<f64>(
        &fixed_bytes(f64::NAN),
        Layout::Flat {
            checked: blubber::__layout_of!(List<f64>),
        },
        Layout::Flat {
            checked: blubber::__layout_of!(Map<u8, f64>),
        },
    );
}

#[test]
fn account_initialize_and_packed_encode_preserve_float_wire_bits() {
    for ([input32, expected32], [input64, expected64]) in FLOAT_CASES {
        let value32 = f32::from_bits(input32);
        let value64 = f64::from_bits(input64);
        let wire32 = expected32.to_le_bytes();
        let wire64 = expected64.to_le_bytes();
        let packed = PackedFloat {
            tag: 9,
            f32_val: value32,
            f64_val: value64,
        };
        let packed_bytes = fixed_bytes(packed);
        assert_eq!(packed_bytes[0], 9);
        assert_eq!(packed_bytes[1..5], wire32);
        assert_eq!(packed_bytes[5..13], wire64);
        let decoded = PackedFloat::decode(&packed_bytes).unwrap();
        assert_eq!(decoded.f32_val.to_bits(), expected32);
        assert_eq!(decoded.f64_val.to_bits(), expected64);

        let bytes = encoded_account!(
            FloatAccount,
            FloatAccountInit {
                scalar32: value32,
                scalar64: value64,
                maybe32: Some(value32),
                values64: &[value64],
                map32: &[(1, value32)],
                packed,
                maybe64: Some(value64),
                values32: &[value32],
                map64: &[(1, value64)],
            }
        );
        let view = View::load::<FloatAccount>(&bytes, FloatAccount::DISCRIMINATOR).unwrap();
        assert_eq!(view.field(0).unwrap().bytes(), wire32);
        assert_eq!(view.field(1).unwrap().bytes(), wire64);
        assert_eq!(view.field(2).unwrap().bytes()[1..], wire32);
        assert_eq!(view.field(3).unwrap().bytes()[4..], wire64);
        assert_eq!(view.field(4).unwrap().bytes()[6..], wire32);
        assert_eq!(view.field(5).unwrap().bytes(), packed_bytes);
        assert_eq!(view.field(6).unwrap().bytes()[1..], wire64);
        assert_eq!(view.field(7).unwrap().bytes()[4..], wire32);
        assert_eq!(view.field(8).unwrap().bytes()[6..], wire64);

        let root = view.read::<FloatAccount>().unwrap();
        assert_eq!(root.scalar32().to_bits(), expected32);
        assert_eq!(root.scalar64().to_bits(), expected64);
        assert_eq!(root.maybe32().unwrap().to_bits(), expected32);
        assert_eq!(root.values64().get(0).unwrap().to_bits(), expected64);
        assert_eq!(root.map32().get(&1).unwrap().to_bits(), expected32);
        assert_eq!(root.packed().f32_val.to_bits(), expected32);
        assert_eq!(root.packed().f64_val.to_bits(), expected64);
        assert_eq!(root.maybe64().unwrap().to_bits(), expected64);
        assert_eq!(root.values32().get(0).unwrap().to_bits(), expected32);
        assert_eq!(root.map64().get(&1).unwrap().to_bits(), expected64);
    }
}

#[test]
fn scalar_list_and_map_writes_preserve_float_wire_bits() {
    let initial = encoded_account!(
        FloatAccount,
        FloatAccountInit {
            scalar32: 1.5,
            scalar64: 1.5,
            maybe32: None,
            values64: &[1.0, 2.0],
            map32: &[],
            packed: PackedFloat {
                tag: 1,
                f32_val: 1.5,
                f64_val: 1.5,
            },
            maybe64: None,
            values32: &[1.0, 2.0],
            map64: &[],
        }
    );
    for ([input32, expected32], [input64, expected64]) in FLOAT_CASES {
        let value32 = f32::from_bits(input32);
        let value64 = f64::from_bits(input64);
        let mut bytes = initial.clone();
        bytes.resize(bytes.len() + 32, 0);
        let mut store = SliceStore::new(&mut bytes);
        let mut edit = FloatAccount::load_checked_mut(&mut store).unwrap();
        edit.scalar32_mut().set(value32).unwrap();
        edit.scalar64_mut().set(value64).unwrap();
        edit.values32_mut().fill(value32).unwrap();
        edit.values32_mut().push(value32).unwrap();
        edit.values64_mut().fill(value64).unwrap();
        edit.values64_mut().push(value64).unwrap();
        assert_eq!(edit.map32_mut().insert(1, value32).unwrap(), None);
        assert_eq!(edit.map64_mut().insert(1, value64).unwrap(), None);
        edit.commit().unwrap();

        let wire32 = expected32.to_le_bytes();
        let wire64 = expected64.to_le_bytes();
        let view = View::load::<FloatAccount>(&bytes, FloatAccount::DISCRIMINATOR).unwrap();
        assert_eq!(view.field(0).unwrap().bytes(), wire32);
        assert_eq!(view.field(1).unwrap().bytes(), wire64);
        assert_eq!(view.field(3).unwrap().bytes()[4..], wire64.repeat(3));
        assert_eq!(view.field(4).unwrap().bytes()[6..], wire32);
        assert_eq!(view.field(7).unwrap().bytes()[4..], wire32.repeat(3));
        assert_eq!(view.field(8).unwrap().bytes()[6..], wire64);

        let root = view.read::<FloatAccount>().unwrap();
        assert_eq!(root.scalar32().to_bits(), expected32);
        assert_eq!(root.scalar64().to_bits(), expected64);
        for index in 0..3 {
            assert_eq!(root.values32().get(index).unwrap().to_bits(), expected32);
            assert_eq!(root.values64().get(index).unwrap().to_bits(), expected64);
        }
        assert_eq!(root.map32().get(&1).unwrap().to_bits(), expected32);
        assert_eq!(root.map64().get(&1).unwrap().to_bits(), expected64);
    }
}

#[test]
fn derive_containers_views_and_mutations_work_end_to_end() {
    let mut bytes = encoded_account!(
        FloatAccount,
        FloatAccountInit {
            scalar32: 1.5,
            scalar64: -0.0,
            maybe32: Some(f32::NAN),
            values64: &[1.0, f64::INFINITY, -2.5],
            map32: &[(1, 3.25), (2, f32::NEG_INFINITY)],
            packed: PackedFloat {
                tag: 9,
                f32_val: 0.5,
                f64_val: f64::NAN,
            },
            maybe64: None,
            values32: &[],
            map64: &[],
        }
    );
    let root = FloatAccount::load(&bytes).unwrap();
    root.validate().unwrap();
    assert_eq!(root.scalar32(), 1.5);
    assert_eq!(root.scalar64().to_bits(), 0x8000_0000_0000_0000);
    assert!(root.maybe32().unwrap().is_nan());
    assert_eq!(root.maybe32().unwrap().to_bits(), 0x7fc0_0000);
    assert_eq!(root.values64().len(), 3);
    assert_eq!(root.values64().get(0), Some(1.0));
    assert_eq!(root.values64().get(1), Some(f64::INFINITY));
    assert_eq!(root.values64().get(2), Some(-2.5));
    assert_eq!(root.map32().get(&1), Some(3.25));
    assert_eq!(root.map32().get(&2), Some(f32::NEG_INFINITY));
    assert_eq!(root.packed().tag, 9);
    assert!(root.packed().f64_val.is_nan());

    let mut store = SliceStore::new(&mut bytes);
    let mut edit = FloatAccount::load_checked_mut(&mut store).unwrap();
    edit.scalar32_mut().set(2.25).unwrap();
    edit.scalar64_mut().set(-3.5).unwrap();
    edit.maybe32_mut().set(Some(-0.0)).unwrap();
    let mut list = edit.values64_mut();
    list.remove(2).unwrap();
    list.push(-2.5).unwrap();
    list.fill(f64::NAN).unwrap();
    list.rewrite_from(&[1.0, f64::INFINITY, -2.5]).unwrap();
    edit.values64_mut().at_mut(1).unwrap().set(7.5).unwrap();
    let mut map = edit.map32_mut();
    assert_eq!(map.remove(&2).unwrap(), Some(f32::NEG_INFINITY));
    assert_eq!(map.insert(2, 4.5).unwrap(), None);
    edit.commit().unwrap();

    let updated = FloatAccount::load(&bytes).unwrap();
    assert_eq!(updated.scalar32(), 2.25);
    assert_eq!(updated.scalar64(), -3.5);
    assert_eq!(updated.maybe32().unwrap().to_bits(), 0x8000_0000);
    assert_eq!(updated.values64().get(1), Some(7.5));
    assert_eq!(updated.map32().get(&2), Some(4.5));
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn invalid_float_poison_and_overwrite_semantics() {
    use blubber::{raw, ReadStorage, WriteStorage};
    #[blubber::schema(account, namespace = "test:poison")]
    struct TwoFloats {
        first: f32,
        second: f64,
    }
    let valid = encoded_account!(
        TwoFloats,
        TwoFloatsInit {
            first: 1.0,
            second: 2.0,
        }
    );
    // Corrupt second float at offset 16 (12 envelope + 4 first f32) with non-canonical NaN.
    let mut corrupt = valid.clone();
    corrupt[16] = 1;
    corrupt[22] = 0xf8;
    corrupt[23] = 0x7f;

    // Shared read reports InvalidFloat at the float's first byte and never mutates bytes.
    let view = View::load_trusted::<TwoFloats>(&corrupt, TwoFloats::DISCRIMINATOR).unwrap();
    assert_eq!(
        view.read::<TwoFloats>().unwrap().try_second(),
        Err(Error::new(ErrorKind::InvalidFloat, 16))
    );
    assert_eq!(
        view.validate(),
        Err(Error::new(ErrorKind::InvalidFloat, 16))
    );

    // A shared query through a mutable handle reports the fault without poisoning.
    let mut read_bytes = corrupt.clone();
    let mut store = SliceStore::new(&mut read_bytes);
    {
        let mut root = TwoFloats::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            root.second_mut().try_get(),
            Err(Error::new(ErrorKind::InvalidFloat, 16))
        );
        assert_eq!(root.first_mut().try_get(), Ok(1.0));
    }
    assert!(!store.is_poisoned());
    assert_eq!(store.bytes(), corrupt);

    // Lazy mutable removal on List<f64> detecting InvalidFloat sets sticky poison before writes.
    let list_valid = encoded_account!(
        FloatAccount,
        FloatAccountInit {
            scalar32: 1.0,
            scalar64: 2.0,
            maybe32: None,
            values64: &[5.0, 6.0],
            map32: &[(1, 3.0)],
            packed: PackedFloat {
                tag: 1,
                f32_val: 0.5,
                f64_val: 0.25,
            },
            maybe64: None,
            values32: &[],
            map64: &[],
        }
    );
    let elem_at = View::load::<FloatAccount>(&list_valid, FloatAccount::DISCRIMINATOR)
        .unwrap()
        .field(3)
        .unwrap()
        .base() as usize
        + 4;
    let mut poisoned_bytes = list_valid.clone();
    poisoned_bytes[elem_at] = 1;
    poisoned_bytes[elem_at + 6] = 0xf8;
    poisoned_bytes[elem_at + 7] = 0x7f;
    let before = poisoned_bytes.clone();
    let mut store = SliceStore::new(&mut poisoned_bytes);
    {
        let mut root = FloatAccount::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            root.values64_mut().remove(0),
            Err(Error::new(ErrorKind::InvalidFloat, elem_at as u32))
        );
    }
    assert!(store.is_poisoned());
    assert_eq!(store.bytes(), before);
    assert_eq!(
        FloatAccount::load_trusted_mut(&mut store).err(),
        Some(ErrorKind::Poisoned.into())
    );

    let mut map_bytes = list_valid;
    let value_at = View::load::<FloatAccount>(&map_bytes, FloatAccount::DISCRIMINATOR)
        .unwrap()
        .field(4)
        .unwrap()
        .base() as usize
        + 4
        + u16::SIZE as usize;
    map_bytes[value_at..value_at + 4].copy_from_slice(&0x7fc0_0001u32.to_le_bytes());
    let before = map_bytes.clone();
    let mut store = SliceStore::new(&mut map_bytes);
    {
        let mut root = FloatAccount::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            root.map32_mut().remove(&1),
            Err(Error::new(ErrorKind::InvalidFloat, value_at as u32))
        );
    }
    assert!(store.is_poisoned());
    assert_eq!(store.bytes(), before);

    // Scalar set may overwrite an invalid old float when geometry is usable without poisoning.
    let mut repair = corrupt.clone();
    {
        let mut store = SliceStore::new(&mut repair);
        let mut root = TwoFloats::load_trusted_mut(&mut store).unwrap();
        root.second_mut().set(3.0).unwrap();
        root.validate().unwrap();
        root.commit().unwrap();
    }
    assert_eq!(TwoFloats::load(&repair).unwrap().second(), 3.0);

    // Raw Edit::open + checked ingress rejects non-canonical NaN with original frame intact.
    assert_eq!(
        View::load::<TwoFloats>(&corrupt, TwoFloats::DISCRIMINATOR).err(),
        Some(Error::new(ErrorKind::InvalidFloat, 16))
    );
    let mut store = SliceStore::new(&mut corrupt);
    assert_eq!(
        raw::Edit::load::<TwoFloats>(&mut store, TwoFloats::DISCRIMINATOR).err(),
        Some(Error::new(ErrorKind::InvalidFloat, 16))
    );
}

#[cfg(not(feature = "verify-on-load"))]
#[test]
fn removing_a_corrupt_optional_float_poisons_before_writing() {
    use blubber::{ReadStorage, WriteStorage};

    #[blubber::schema(account, namespace = "test:float_options")]
    struct FloatOptions {
        values: List<Option<f32>>,
    }
    let mut bytes = encoded_account!(
        FloatOptions,
        FloatOptionsInit {
            values: &[None, Some(1.25)],
        }
    );
    let list = View::load::<FloatOptions>(&bytes, FloatOptions::DISCRIMINATOR)
        .unwrap()
        .field(0)
        .unwrap();
    // Skip the count, one stored end, the None byte, and the Some tag.
    let at = list.base() as usize + 4 + 4 + 1 + 1;
    assert_eq!(bytes[at..at + 4], 1.25f32.to_bits().to_le_bytes());
    bytes[at..at + 4].copy_from_slice(&0x7fc0_0001u32.to_le_bytes());
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    {
        let mut root = FloatOptions::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            root.values_mut().remove(1),
            Err(Error::new(ErrorKind::InvalidFloat, at as u32))
        );
    }
    assert!(store.is_poisoned());
    assert_eq!(store.bytes(), before);
    assert_eq!(
        FloatOptions::load_trusted_mut(&mut store).err(),
        Some(ErrorKind::Poisoned.into())
    );
}
