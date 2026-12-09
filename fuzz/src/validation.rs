//! Complete validation plus bounded lazy access, including corrupt states.

use super::{account, bridge::Bridge, FuzzPadded, Packed, PaddedFloatRecord, Record, ID};
use blubber::{Address, FixedOption, List, Map, MapKey, OwnedSchema, Schema, Str, View};

pub(crate) trait Walk: Schema {
    fn visit(value: Self::Read<'_>, budget: &mut usize);
}

macro_rules! leaves {
    ($($ty:ty),*) => { $(impl Walk for $ty {
        fn visit(_: Self::Read<'_>, _: &mut usize) {}
    })* };
}
leaves!(
    bool, u8, u16, u32, u64, u128, i8, i16, i32, i64, i128, f32, f64, Address, Str, Packed,
    FuzzPadded
);
impl<const N: usize> Walk for [u8; N] {
    fn visit(_: Self::Read<'_>, _: &mut usize) {}
}
impl<T: blubber::Fixed + Schema> Walk for FixedOption<T> {
    fn visit(_: Self::Read<'_>, _: &mut usize) {}
}
impl<T: Walk> Walk for Option<T> {
    fn visit(value: Self::Read<'_>, budget: &mut usize) {
        if let Some(value) = value {
            T::visit(value, budget);
        }
    }
}
impl<T: Walk> Walk for List<T> {
    fn visit(value: Self::Read<'_>, budget: &mut usize) {
        let count = value.try_len().unwrap();
        for index in [0, count / 2, count.saturating_sub(1), count, usize::MAX] {
            if let Ok(Some(child)) = value.try_get(index) {
                T::visit(child, budget);
            }
        }
        let mut iter = value.try_iter();
        while *budget > 0 {
            *budget -= 1;
            match iter.next() {
                Some(Ok(child)) => T::visit(child, budget),
                Some(Err(_)) | None => {
                    assert!(iter.next().is_none());
                    assert!(iter.next().is_none());
                    break;
                }
            }
        }
    }
}
impl<K: MapKey + Default, T: Walk> Walk for Map<K, T> {
    fn visit(value: Self::Read<'_>, budget: &mut usize) {
        let _ = value.try_get(&K::default());
        let _ = value.try_contains_key(&K::default());
        let mut iter = value.try_iter();
        while *budget > 0 {
            *budget -= 1;
            match iter.next() {
                Some(Ok((key, child))) => {
                    let _ = value.try_get(&key);
                    T::visit(child, budget);
                }
                Some(Err(_)) | None => {
                    assert!(iter.next().is_none());
                    assert!(iter.next().is_none());
                    break;
                }
            }
        }
    }
}
impl Walk for Record {
    fn visit(value: Self::Read<'_>, budget: &mut usize) {
        let _ = value.try_name();
        let _ = value.try_flag();
        let _ = value.try_memo();
        if let Ok(tags) = value.try_tags() {
            List::<u16>::visit(tags, budget);
        }
    }
}
impl Walk for PaddedFloatRecord {
    fn visit(value: Self::Read<'_>, budget: &mut usize) {
        let _ = value.try_price();
        let _ = value.try_total();
        let _ = value.try_opt();
        let _ = value.try_event();
        if let Ok(items) = value.try_items() {
            List::<FuzzPadded>::visit(items, budget);
        }
        if let Ok(scores) = value.try_scores() {
            Map::<u8, f64>::visit(scores, budget);
        }
        let _ = value.try_tail();
    }
}

fn lazy<S: Walk>(view: View<'_>) {
    if let Ok(value) = view.read::<S>() {
        S::visit(value, &mut 256);
    }
}

pub(crate) fn check<S: Bridge + Walk + blubber::RootSchema>(bytes: &[u8], probe: u8) {
    let shape = S::schema();
    let expected = shape.decode(bytes);
    let view = View::new(bytes, S::LAYOUT, 0).unwrap();
    let actual = view.validate();
    assert_eq!(
        actual.is_ok(),
        expected.is_ok(),
        "validation differs: {shape:?}"
    );
    if matches!(
        shape,
        blubber_model::Schema::F32
            | blubber_model::Schema::F64
            | blubber_model::Schema::FixedOption(_)
            | blubber_model::Schema::Enum {
                kind: blubber_model::EnumKind::Fixed | blubber_model::EnumKind::PaddedFixed,
                ..
            }
    ) {
        if let (Err(blubber::Error::Fault { kind, .. }), Err(model_err)) = (&actual, &expected) {
            let expected_match = match model_err {
                blubber_model::Error::InvalidFloat => *kind == blubber::ErrorKind::InvalidFloat,
                blubber_model::Error::InvalidPadding => *kind == blubber::ErrorKind::InvalidPadding,
                blubber_model::Error::InvalidTag => *kind == blubber::ErrorKind::InvalidTag,
                blubber_model::Error::InvalidBool => *kind == blubber::ErrorKind::InvalidBool,
                _ => true,
            };
            assert!(
                expected_match,
                "validation ErrorKind differs for {shape:?}: prod={kind:?} model={model_err:?}"
            );
        }
    }
    lazy::<S>(view);
    if let Ok(value) = expected {
        assert_eq!(S::value(S::decode_owned(view).unwrap()), value);
        assert_eq!(shape.encode(&value).unwrap(), bytes);
    }
    let base = match probe % 3 {
        0 => 12,
        1 => u32::MAX,
        _ => u32::MAX - bytes.len() as u32,
    };
    if let Ok(view) = View::new(bytes, S::LAYOUT, base) {
        let _ = view.validate();
        lazy::<S>(view);
    }
    for bytes in [bytes, &account(bytes)] {
        let expected = shape.decode_account(ID, bytes);
        let actual = View::load::<S>(bytes, ID);
        assert_eq!(
            actual.is_ok(),
            expected.is_ok(),
            "account validation differs: {shape:?}"
        );
        if let Ok(view) = View::load_trusted::<S>(bytes, ID) {
            lazy::<S>(view);
        }
        if let Ok(view) = actual {
            assert_eq!(
                S::value(S::decode_owned(view).unwrap()),
                expected.unwrap().value
            );
        }
    }
}

/// Additive validation and lazy-read check for derived variable and fixed enums.
pub(crate) fn check_enum(bytes: &[u8], probe: u8) {
    use super::enum_oracle::{
        assert_account_reads_match, assert_order_ref_matches, check_enum_identity, error_kind,
        FuzzEnumAccount, FuzzOrder, FuzzOrderRef, FuzzSide, RefAccount, RefOrder, RefSide,
        EXPECTED_DISCRIMINATOR,
    };

    check_enum_identity();

    // 1. Variable enum exact region: differential ErrorKind + exact lazy read + owned round-trip.
    let expected_order = RefOrder::decode(bytes);
    let view = View::new(bytes, FuzzOrder::LAYOUT, 0).unwrap();
    let base0_validate = view.validate();
    assert_eq!(
        base0_validate.err().map(error_kind),
        expected_order.as_ref().err().copied(),
        "FuzzOrder validation ErrorKind differs"
    );
    match &expected_order {
        Ok(expected) => {
            assert_order_ref_matches(view.read::<FuzzOrder>().unwrap(), expected);
            let owned = FuzzOrder::decode_owned(view).unwrap();
            assert_eq!(RefOrder::from_owned(owned), *expected);
            assert_eq!(expected.encode(), bytes);
        }
        Err(expected_kind) => match view.read::<FuzzOrder>() {
            Err(err) => assert_eq!(error_kind(err), *expected_kind),
            Ok(FuzzOrderRef::Filled(filled)) => {
                // Lazy struct variant header succeeds on tag 255; field accessors must
                // surface the exact modeled Truncated or InvalidUtf8 fault.
                assert_eq!(bytes.first().copied(), Some(255));
                if bytes.len() < 2 {
                    assert_eq!(
                        filled.try_count().err().map(error_kind),
                        Some(blubber::ErrorKind::Truncated)
                    );
                    assert_eq!(
                        filled.try_note().err().map(error_kind),
                        Some(blubber::ErrorKind::Truncated)
                    );
                } else {
                    assert_eq!(filled.try_count().unwrap(), bytes[1]);
                    assert_eq!(
                        filled.try_note().err().map(error_kind),
                        Some(blubber::ErrorKind::InvalidUtf8)
                    );
                }
            }
            Ok(other) => {
                panic!("invalid FuzzOrder bytes unexpectedly read as {other:?}");
            }
        },
    }

    // 2. Fixed enum exact region: differential ErrorKind + exact decode round-trip.
    let expected_side_validate = RefSide::validate(bytes);
    let expected_side_decode = RefSide::decode(bytes);
    assert_eq!(expected_side_validate.is_ok(), expected_side_decode.is_ok());
    let side_view = View::new(bytes, FuzzSide::LAYOUT, 0).unwrap();
    assert_eq!(
        side_view.validate().err().map(error_kind),
        expected_side_validate.err(),
        "FuzzSide validation ErrorKind differs"
    );
    let fixed_decode = <FuzzSide as blubber::Fixed>::decode(bytes);
    assert_eq!(
        fixed_decode.err().map(error_kind),
        expected_side_decode.err(),
        "FuzzSide Fixed::decode ErrorKind differs"
    );
    if let Ok(expected) = expected_side_decode {
        let decoded = fixed_decode.unwrap();
        assert_eq!(RefSide::from_prod(decoded), expected);
        assert_eq!(expected.encode().as_slice(), bytes);
    }

    // 3. Account root exact region: differential ErrorKind + owned round-trip.
    let expected_root = RefAccount::decode_root(bytes);
    let root_view = View::new(bytes, FuzzEnumAccount::LAYOUT, 0).unwrap();
    assert_eq!(
        root_view.validate().err().map(error_kind),
        expected_root.as_ref().err().copied(),
        "FuzzEnumAccount root validation ErrorKind differs"
    );
    if let Ok(expected) = &expected_root {
        let owned = FuzzEnumAccount::decode_owned(root_view).unwrap();
        assert_eq!(RefAccount::from_owned(owned), *expected);
        assert_eq!(expected.encode_root(), bytes);
    }

    // 4. Non-zero base offset rebase check (independent spec-derived expectation when base + len fits in u32).
    let base = match probe % 3 {
        0 => 12,
        1 => u32::MAX,
        _ => u32::MAX - bytes.len() as u32,
    };
    let fits_u32 = base.checked_add(bytes.len() as u32).is_some();
    match View::new(bytes, FuzzOrder::LAYOUT, base) {
        Ok(view) => {
            assert!(fits_u32, "View::new accepted overflowing base + len");
            let expected_rebased = base0_validate.err().map(|err| match err {
                blubber::Error::Fault { kind, offset } => {
                    if offset == u32::MAX {
                        blubber::Error::Fault { kind, offset }
                    } else if u64::from(offset) + u64::from(base) < u64::from(u32::MAX) {
                        blubber::Error::Fault {
                            kind,
                            offset: offset + base,
                        }
                    } else {
                        blubber::Error::Fault {
                            kind: blubber::ErrorKind::ArithmeticOverflow,
                            offset: u32::MAX,
                        }
                    }
                }
                other => other,
            });
            assert_eq!(view.validate().err(), expected_rebased);
            if let Ok(expected) = &expected_order {
                assert_order_ref_matches(view.read::<FuzzOrder>().unwrap(), expected);
            }
        }
        Err(err) => {
            assert!(!fits_u32, "View::new rejected in-range base + len: {err:?}");
            assert_eq!(error_kind(err), blubber::ErrorKind::ArithmeticOverflow);
        }
    }

    // 5. Account envelope check (pinned discriminator, exact valid reads vs malformed smoke walk).
    let mut wrapped = EXPECTED_DISCRIMINATOR.to_vec();
    wrapped.extend_from_slice(&((12 + bytes.len()) as u32).to_le_bytes());
    wrapped.extend_from_slice(bytes);
    let eager = cfg!(feature = "verify-on-load");
    for candidate in [bytes, wrapped.as_slice()] {
        let expected = RefAccount::decode_account(candidate);
        let actual = FuzzEnumAccount::load(candidate);
        assert_eq!(
            actual.as_ref().err().copied().map(error_kind),
            expected.as_ref().err().copied(),
            "FuzzEnumAccount::load ErrorKind differs"
        );
        match expected {
            Ok(expected_model) => {
                // Differential oracle path on valid account bytes: every checked and lazy
                // accessor must agree with the independent reference model.
                let checked = actual.unwrap();
                assert_account_reads_match(&checked, &expected_model);
                let trusted = FuzzEnumAccount::load_trusted(candidate).unwrap();
                assert_account_reads_match(&trusted, &expected_model);
                let view =
                    View::load::<FuzzEnumAccount>(candidate, EXPECTED_DISCRIMINATOR).unwrap();
                let owned = FuzzEnumAccount::decode_owned(view).unwrap();
                assert_eq!(RefAccount::from_owned(owned), expected_model);
            }
            Err(expected_kind) => {
                if eager {
                    assert_eq!(
                        FuzzEnumAccount::load_trusted(candidate)
                            .err()
                            .map(error_kind),
                        Some(expected_kind)
                    );
                } else {
                    // Unmodeled malformed-input smoke check: lazy traversal must never panic
                    // and map iterators must remain fused after any error or exhaustion.
                    smoke_walk_malformed_enum_account(candidate);
                }
            }
        }
    }
}

/// Unmodeled panic-freedom and iterator-fusion smoke check on malformed account bytes.
fn smoke_walk_malformed_enum_account(candidate: &[u8]) {
    use super::enum_oracle::{FuzzEnumAccount, FuzzOrderRef};

    if let Ok(acc) = FuzzEnumAccount::load_trusted(candidate) {
        let _ = acc.try_side();
        if let Ok(FuzzOrderRef::Filled(filled)) = acc.try_state() {
            let _ = filled.try_count();
            let _ = filled.try_note();
        }
        if let Ok(orders) = acc.try_orders() {
            let _ = orders.try_get(&1);
            let mut iter = orders.try_iter();
            for _ in 0..16 {
                match iter.next() {
                    Some(Ok((_, FuzzOrderRef::Filled(f)))) => {
                        let _ = f.try_count();
                        let _ = f.try_note();
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => {
                        assert!(iter.next().is_none());
                        assert!(iter.next().is_none());
                        break;
                    }
                }
            }
        }
        if let Ok(list) = acc.try_fixed_list() {
            let _ = list.try_get(0);
        }
        let _ = acc.try_sibling();
    }
}
