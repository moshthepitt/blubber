//! Independent canonical descriptor/hash vectors and codec identity contracts.
mod fixtures {
    #![allow(dead_code)]
    use blubber::{AccountSchema, Address, List, Map, Str};

    pub type Vector = (&'static str, [u8; 8], &'static str, u32, &'static [u8]);

    #[blubber::schema(account)]
    pub struct DefaultState {
        pub value: u64,
    }

    macro_rules! state {
        ($module:ident, $($field:ident : $ty:ty),+ $(,)?) => {
            mod $module {
                #[allow(unused_imports)]
                use super::*;
                #[blubber::schema(account, namespace = "test:state")]
                pub struct State { $(pub $field: $ty),+ }
            }
        };
    }
    state!(unsigned, value: u64);
    state!(signed, value: i64);
    state!(boolean, value: bool);
    state!(byte, value: u8);
    state!(raw, value: [u8;8]);
    state!(first, text: Str, value: u64, flag: bool);
    state!(second, value: u64, text: Str, flag: bool);
    state!(unsigned_key, values: Map<u16, Str>);
    state!(signed_key, values: Map<i16, Str>);
    state!(bool_key, values: Map<bool, u8>);
    state!(raw_key, values: Map<[u8;2], Str>);
    state!(nested, values: List<Option<Str>>);

    #[blubber::schema(account, namespace = "test:state")]
    pub struct Renamed {
        pub other_name: u64,
    }
    #[blubber::schema(account, namespace = "test:state", semantic_epoch = 1)]
    pub struct Epoch {
        pub value: u64,
    }
    #[blubber::schema(account, namespace = "ledger:λ\0v1", semantic_epoch = 4294967295)]
    pub struct Unicode {
        pub value: u64,
    }
    #[blubber::schema(account, discriminator = [1,2,3,4,5,6,7,255])]
    pub struct Override {
        pub value: i64,
    }
    #[derive(Clone, Copy, blubber::Fixed)]
    pub struct Padded {
        pub flag: bool,
        pub value: u64,
    }
    #[blubber::schema]
    pub struct Packed {
        pub flag: bool,
        pub value: u64,
    }
    #[blubber::schema]
    pub struct Generic<T> {
        pub value: T,
    }
    pub type Count = u64;
    state!(alias, value: Count);
    state!(padded, value: Padded);
    state!(packed, value: Packed);
    state!(generic, value: Generic<u64>);
    state!(bytes, value: List<u8>);
    state!(list, value: List<u8>);
    state!(pubkey, value: Address);
    state!(array, value: [u8;32]);
    state!(f32_scalar, value: f32);
    state!(f64_scalar, value: f64);

    pub const COUNT: usize = 27;
    fn of<T: AccountSchema>(name: &'static str) -> Vector {
        (
            name,
            T::DISCRIMINATOR,
            T::NAMESPACE,
            T::SEMANTIC_EPOCH,
            T::WIRE_DESCRIPTOR_BYTES,
        )
    }
    pub fn vector(index: usize) -> Option<Vector> {
        Some(match index {
            0 => of::<DefaultState>("default"),
            1 => of::<unsigned::State>("unsigned"),
            2 => of::<signed::State>("signed"),
            3 => of::<boolean::State>("bool"),
            4 => of::<byte::State>("byte"),
            5 => of::<raw::State>("raw"),
            6 => of::<first::State>("first"),
            7 => of::<second::State>("second"),
            8 => of::<unsigned_key::State>("unsigned_key"),
            9 => of::<signed_key::State>("signed_key"),
            10 => of::<bool_key::State>("bool_key"),
            11 => of::<raw_key::State>("raw_key"),
            12 => of::<nested::State>("nested"),
            13 => of::<Renamed>("renamed"),
            14 => of::<Epoch>("epoch"),
            15 => of::<Unicode>("unicode"),
            16 => of::<Override>("override"),
            17 => of::<alias::State>("alias"),
            18 => of::<padded::State>("padded"),
            19 => of::<packed::State>("packed"),
            20 => of::<generic::State>("generic"),
            21 => of::<bytes::State>("bytes"),
            22 => of::<list::State>("list"),
            23 => of::<pubkey::State>("pubkey"),
            24 => of::<array::State>("array"),
            25 => of::<f32_scalar::State>("f32"),
            26 => of::<f64_scalar::State>("f64"),
            _ => return None,
        })
    }
}

use blubber::{
    identity::{account_identity, CodecIdentity, WireDescriptor, WireKey},
    AccountSchema, Schema,
};
use sha2::{Digest, Sha256};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn independent_canonical_descriptor_and_hash_vectors() {
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/identity-vectors.json")).unwrap();
    let rows = vectors["vectors"].as_array().unwrap();
    assert_eq!(rows.len(), fixtures::COUNT);
    for (i, row) in rows.iter().enumerate() {
        let (name, discriminator, namespace, epoch, descriptor) = fixtures::vector(i).unwrap();
        assert_eq!(name, row["name"].as_str().unwrap());
        assert_eq!(namespace, row["namespace"].as_str().unwrap());
        assert_eq!(epoch as u64, row["epoch"].as_u64().unwrap());
        assert_eq!(
            descriptor,
            unhex(row["descriptor_hex"].as_str().unwrap()),
            "{name}"
        );
        assert_eq!(
            discriminator.as_slice(),
            unhex(row["identity_hex"].as_str().unwrap()),
            "{name}"
        );
        if name != "override" {
            let mut hash = Sha256::new();
            hash.update(b"blubber\0schema\0");
            hash.update(1u32.to_le_bytes());
            hash.update((namespace.len() as u32).to_le_bytes());
            hash.update(namespace.as_bytes());
            hash.update(epoch.to_le_bytes());
            hash.update((descriptor.len() as u32).to_le_bytes());
            hash.update(descriptor);
            assert_eq!(discriminator, hash.finalize()[..8]);
        }
    }
    assert!(fixtures::vector(fixtures::COUNT).is_none());
    // Exercise every SHA-256 padding boundary across several input segments.
    // These native reference checks are separate from alias-model fixtures.
    for length in 0..=1024 {
        let namespace = "λ".repeat(length);
        for descriptor in [
            &b""[..],
            &b"descriptor"[..],
            &[0xa5; 55][..],
            &[0x99; 64][..],
            &[0; 127][..],
        ] {
            let mut hash = Sha256::new();
            hash.update(b"blubber\0schema\0");
            hash.update(1u32.to_le_bytes());
            hash.update((namespace.len() as u32).to_le_bytes());
            hash.update(namespace.as_bytes());
            hash.update(u32::MAX.to_le_bytes());
            hash.update((descriptor.len() as u32).to_le_bytes());
            hash.update(descriptor);
            assert_eq!(
                account_identity(&namespace, u32::MAX, descriptor),
                hash.finalize()[..8]
            );
        }
    }
}

#[test]
fn aliases_padding_names_and_resolved_generics() {
    #[blubber::schema(account, namespace = "qa:reorder")]
    struct Before {
        debit: u64,
        credit: u64,
    }
    #[blubber::schema(account, namespace = "qa:reorder")]
    struct Reordered {
        credit: u64,
        debit: u64,
    }
    #[blubber::schema(account, namespace = "qa:reorder", semantic_epoch = 1)]
    struct Converted {
        credit: u64,
        debit: u64,
    }
    assert_eq!(
        Before::WIRE_DESCRIPTOR_BYTES,
        Reordered::WIRE_DESCRIPTOR_BYTES
    );
    assert_eq!(Before::DISCRIMINATOR, Reordered::DISCRIMINATOR);
    assert_ne!(Before::DISCRIMINATOR, Converted::DISCRIMINATOR);
    let mut bytes = [0; 28];
    blubber::session::init_slice::<Before>(
        &mut bytes,
        BeforeInit {
            debit: 11,
            credit: 22,
        },
    )
    .unwrap();
    let payload = crate::support::validate_account::<Reordered>(&bytes).unwrap();
    let read = blubber::View::new(payload, Reordered::LAYOUT, 12)
        .unwrap()
        .read::<Reordered>()
        .unwrap();
    assert_eq!((read.credit().unwrap(), read.debit().unwrap()), (11, 22));
    let unsigned = fixtures::vector(1).unwrap();
    for i in [13, 17] {
        let v = fixtures::vector(i).unwrap();
        assert_eq!(unsigned.1, v.1);
        assert_eq!(unsigned.4, v.4);
    }
    assert_eq!(
        fixtures::vector(18).unwrap().1,
        fixtures::vector(19).unwrap().1
    );
    assert_eq!(
        fixtures::vector(21).unwrap().1,
        fixtures::vector(22).unwrap().1
    );
    assert_eq!(
        fixtures::vector(23).unwrap().1,
        fixtures::vector(24).unwrap().1
    );
    assert!(core::mem::size_of::<fixtures::Padded>() > 9);
    for i in [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15, 20] {
        assert_ne!(unsigned.1, fixtures::vector(i).unwrap().1);
    }
    assert_ne!(
        fixtures::vector(6).unwrap().1,
        fixtures::vector(7).unwrap().1
    );
    assert_ne!(
        fixtures::vector(8).unwrap().1,
        fixtures::vector(9).unwrap().1
    );
    assert_ne!(
        fixtures::vector(8).unwrap().1,
        fixtures::vector(11).unwrap().1
    );
    assert_eq!(
        <fixtures::DefaultState as AccountSchema>::DISCRIMINATOR_OVERRIDE,
        None
    );
    assert_eq!(
        <fixtures::Override as AccountSchema>::DISCRIMINATOR_OVERRIDE,
        Some([1, 2, 3, 4, 5, 6, 7, 255])
    );
}

#[test]
fn custom_codec_and_key_epochs_enter_the_preimage() {
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct Key(u16);
    impl blubber::Fixed for Key {
        const SIZE: u32 = 2;
        fn decode(bytes: &[u8]) -> blubber::Result<Self> {
            <u16 as blubber::Fixed>::decode(bytes).map(Self)
        }
        fn encode_into(self, destination: &mut [u8]) {
            <u16 as blubber::Fixed>::encode_into(self.0, destination);
        }
    }
    impl blubber::MapKey for Key {
        const KEY_LAYOUT: blubber_core::KeyLayout = <u16 as blubber::MapKey>::KEY_LAYOUT;
        const KEY_DESCRIPTOR: Option<WireKey> = Some(WireKey {
            layout: Self::KEY_LAYOUT,
            codec: Some(CodecIdentity {
                namespace: "test:key",
                epoch: 0,
            }),
        });
        type KeyBytes = [u8; 2];
        fn encode_key(self) -> Self::KeyBytes {
            <u16 as blubber::MapKey>::encode_key(self.0)
        }
        fn decode_key(bytes: &[u8]) -> blubber::Result<Self> {
            <u16 as blubber::MapKey>::decode_key(bytes).map(Self)
        }
    }
    #[blubber::schema(account, namespace = "custom")]
    struct CustomMap {
        values: blubber::Map<Key, blubber::Str>,
    }
    assert!(CustomMap::WIRE_DESCRIPTOR_BYTES
        .windows(8)
        .any(|part| part == b"test:key"));
    let mut bytes = [0; 16];
    blubber::session::init_slice::<CustomMap>(&mut bytes, CustomMapInit { values: &[] }).unwrap();
    crate::support::validate_account::<CustomMap>(&bytes).unwrap();

    const WIRE: WireDescriptor = WireDescriptor::Custom {
        codec: CodecIdentity {
            namespace: "test:units",
            epoch: 0,
        },
        wire: &WireDescriptor::Unsigned(8),
    };
    const NEXT: WireDescriptor = WireDescriptor::Custom {
        codec: CodecIdentity {
            namespace: "test:units",
            epoch: 1,
        },
        wire: &WireDescriptor::Unsigned(8),
    };
    const BYTES: [u8; WIRE.encoded_len()] = WIRE.encode();
    const NEXT_BYTES: [u8; NEXT.encoded_len()] = NEXT.encode();
    assert_ne!(
        account_identity("test", 0, &BYTES),
        account_identity("test", 0, &NEXT_BYTES)
    );
    let map = |epoch| WireDescriptor::Map {
        key: Some(WireKey {
            layout: blubber_core::KeyLayout {
                width: 2,
                domain: blubber_core::KeyDomain::Unsigned,
            },
            codec: Some(CodecIdentity {
                namespace: "test:key",
                epoch,
            }),
        }),
        value: &WireDescriptor::Str,
    };
    assert_ne!(map(0).encode::<37>(), map(1).encode::<37>());
}

#[test]
fn unspecified_and_invalid_metadata_fail_closed() {
    assert!(std::panic::catch_unwind(|| WireDescriptor::Unspecified.encoded_len()).is_err());
    assert!(std::panic::catch_unwind(|| WireDescriptor::Map {
        key: None,
        value: &WireDescriptor::Str
    }
    .encoded_len())
    .is_err());
    assert!(std::panic::catch_unwind(|| WireDescriptor::Raw(0).encoded_len()).is_err());
    assert!(std::panic::catch_unwind(|| WireDescriptor::Unsigned(3).encoded_len()).is_err());
    assert!(std::panic::catch_unwind(|| WireDescriptor::Bool.encode::<1>()).is_err());
}

#[test]
fn explicit_discriminator_overrides_automatic_identity() {
    #[blubber::schema(account, namespace = "test:override")]
    struct Automatic {
        value: u16,
    }
    #[blubber::schema(account, namespace = "test:override", discriminator = [1,2,3,4,5,6,7,8])]
    struct Explicit {
        value: u16,
    }
    assert_eq!(
        Automatic::WIRE_DESCRIPTOR_BYTES,
        Explicit::WIRE_DESCRIPTOR_BYTES
    );
    assert_eq!(Explicit::DISCRIMINATOR, [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_ne!(Automatic::DISCRIMINATOR, Explicit::DISCRIMINATOR);
    let mut bytes = [0; 14];
    blubber::session::init_slice::<Explicit>(&mut bytes, ExplicitInit { value: 513 }).unwrap();
    assert_eq!(&bytes[..8], &Explicit::DISCRIMINATOR);
    let p = crate::support::validate_account::<Explicit>(&bytes).unwrap();
    assert_eq!(
        blubber::View::new(p, Explicit::LAYOUT, 12)
            .unwrap()
            .read::<Explicit>()
            .unwrap()
            .value()
            .unwrap(),
        513
    );
    assert!(matches!(
        crate::support::validate_account::<Automatic>(&bytes),
        Err(blubber::Error::Fault {
            kind: blubber::ErrorKind::Discriminator,
            offset: 0
        })
    ));
    let payload = bytes[8..].to_vec();
    bytes[..8].copy_from_slice(&Automatic::DISCRIMINATOR);
    assert_eq!(&bytes[8..], payload);
    let p = crate::support::validate_account::<Automatic>(&bytes).unwrap();
    assert_eq!(
        blubber::View::new(p, Automatic::LAYOUT, 12)
            .unwrap()
            .read::<Automatic>()
            .unwrap()
            .value()
            .unwrap(),
        513
    );
    assert!(matches!(
        crate::support::validate_account::<Explicit>(&bytes),
        Err(blubber::Error::Fault {
            kind: blubber::ErrorKind::Discriminator,
            offset: 0
        })
    ));
}

#[test]
fn derived_enum_identity_vectors_use_canonical_tag_order_and_kind() {
    #[blubber::schema]
    #[repr(u8)]
    pub enum Label {
        Text { text: blubber::Str } = 7,
        Absent = 0,
    }
    #[derive(Clone, Copy, blubber::Fixed)]
    #[repr(u8)]
    pub enum Price {
        Ask { value: u16 } = 9,
        Bid(u16) = 3,
    }
    #[blubber::schema(account, namespace = "test:derived_label_account")]
    pub struct LabelAccount {
        pub value: Label,
    }
    #[blubber::schema(account, namespace = "test:derived_price_account")]
    pub struct PriceAccount {
        pub value: Price,
    }

    fn check<T: AccountSchema>(rows: &[serde_json::Value], name: &str) {
        let row = rows.iter().find(|row| row["name"] == name).unwrap();
        let descriptor = unhex(row["descriptor_hex"].as_str().unwrap());
        assert_eq!(T::WIRE_DESCRIPTOR_BYTES, descriptor);
        assert_eq!(
            T::DISCRIMINATOR.as_slice(),
            unhex(row["identity_hex"].as_str().unwrap())
        );
        let namespace = row["namespace"].as_str().unwrap();
        assert_eq!(T::NAMESPACE, namespace);
        let mut hash = Sha256::new();
        hash.update(b"blubber\0schema\0");
        hash.update(1u32.to_le_bytes());
        hash.update((namespace.len() as u32).to_le_bytes());
        hash.update(namespace);
        hash.update(0u32.to_le_bytes());
        hash.update((descriptor.len() as u32).to_le_bytes());
        hash.update(descriptor);
        assert_eq!(T::DISCRIMINATOR, hash.finalize()[..8]);
    }
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/identity-vectors.json")).unwrap();
    let rows = vectors["enum_vectors"].as_array().unwrap();
    check::<LabelAccount>(rows, "derived_label_account");
    check::<PriceAccount>(rows, "derived_price_account");
}
