//! Regression tests for Blubber API and security invariants.

use blubber::handles::{RecordRegion, VarRegion};
use blubber::prelude::*;
use core::cmp::Ordering;

/// Newtype whose Rust `Ord` is intentionally REVERSED vs canonical wire-key order.
#[blubber::newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RevKey(pub u32);

impl PartialOrd for RevKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RevKey {
    fn cmp(&self, other: &Self) -> Ordering {
        // Intentionally backwards from canonical u32 wire-key order!
        other.0.cmp(&self.0)
    }
}

#[blubber::newtype(wire_name = "usd-cents:v1")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct UsdCents(pub u64);

#[blubber::account]
struct RevMapAcct {
    entries: Map<RevKey, u64>,
}

#[blubber::account]
struct ChunkedBook {
    labels: Map<Str, Str>,
}

#[blubber::account]
struct FlatOnlyAcct {
    owner: Address,
    prices: Map<u64, u64>,
    cents: UsdCents,
}

#[blubber::account(namespace = "parity.addr", semantic_epoch = 1)]
struct WithAddress {
    owner: Address,
    opt: FixedOption<Address>,
}

#[blubber::account(namespace = "parity.addr", semantic_epoch = 1)]
struct WithWireAddress {
    owner: WireAddress,
    opt: FixedOption<WireAddress>,
}

#[test]
fn custom_ord_desync_and_over_64_batch_remove_extend() {
    let mut buf = vec![0u8; 4096];
    RevMapAcct::init(&mut buf, RevMapAcctInit { entries: &[] }).unwrap();

    // Rust `Ord` thinks RevKey(10) < RevKey(5), but canonical wire-key order requires 5 < 10.
    assert!(RevKey(10) < RevKey(5));
    let err = RevMapAcct::edit(&mut buf, |mut a| {
        a.entries()
            .extend_sorted(&[(RevKey(10), 1), (RevKey(5), 2)])?;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET));

    // Canonical wire-key order (0..100) succeeds for >64 entries!
    let batch: Vec<(RevKey, u64)> = (0..100u32).map(|i| (RevKey(i * 2), u64::from(i))).collect();
    RevMapAcct::edit(&mut buf, |mut a| {
        assert_eq!(a.entries().extend_sorted(&batch)?, 100);
        Ok(())
    })
    .unwrap();
    RevMapAcct::verify(&buf).unwrap();

    // Remove >64 entries (80 keys) in canonical wire-key order; reversed Rust Ord fails with 0 writes.
    let bad_rm = [RevKey(20), RevKey(10)];
    let snap = buf.clone();
    let err = RevMapAcct::edit(&mut buf, |mut a| {
        a.entries().remove_sorted(&bad_rm)?;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET));
    assert_eq!(buf, snap);

    let rm_keys: Vec<RevKey> = (0..80u32).map(|i| RevKey(i * 2)).collect();
    RevMapAcct::edit(&mut buf, |mut a| {
        assert_eq!(a.entries().remove_sorted(&rm_keys)?, 80);
        assert_eq!(a.entries().len()?, 20);
        Ok(())
    })
    .unwrap();
    RevMapAcct::verify(&buf).unwrap();
    let view = RevMapAcct::open(&buf).unwrap();
    assert_eq!(view.entries().unwrap().len(), Ok(20));
    assert_eq!(view.entries().unwrap().get(&RevKey(160)), Ok(Some(80)));
    assert_eq!(view.entries().unwrap().get(&RevKey(0)), Ok(None));
}

#[test]
fn map_binary_search_and_at_mut_by_index_flat_and_chunked() {
    // 1. Flat Map<u64, u64>
    let mut fbuf = vec![0u8; 512];
    FlatOnlyAcct::init(
        &mut fbuf,
        FlatOnlyAcctInit {
            owner: Address::new_from_array([1; 32]),
            prices: &[(10, 100), (20, 200), (30, 300)],
            cents: UsdCents(500),
        },
    )
    .unwrap();
    let fv = FlatOnlyAcct::open(&fbuf).unwrap();
    let pm = fv.prices().unwrap();
    assert_eq!(pm.binary_search(&5), Ok(Err(0)));
    assert_eq!(pm.binary_search(&10), Ok(Ok(0)));
    assert_eq!(pm.binary_search(&15), Ok(Err(1)));
    assert_eq!(pm.binary_search(&30), Ok(Ok(2)));
    assert_eq!(pm.binary_search(&40), Ok(Err(3)));

    FlatOnlyAcct::edit(&mut fbuf, |mut a| {
        assert_eq!(a.prices().binary_search(&20)?, Ok(1));
        a.prices().at_mut_by_index(1)?.set(222);
        assert_eq!(
            a.prices().at_mut_by_index(3).err(),
            Some(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        FlatOnlyAcct::open(&fbuf)
            .unwrap()
            .prices()
            .unwrap()
            .get(&20),
        Ok(Some(222))
    );

    // 2. Chunked Map<Str, Str> spanning >1 chunk (>32 entries)
    let mut cbuf = vec![0u8; 8192];
    let keys: Vec<String> = (0..45u32).map(|i| format!("k{i:03}")).collect();
    let pairs: Vec<(&str, &str)> = keys.iter().map(|k| (k.as_str(), "v")).collect();
    ChunkedBook::init(&mut cbuf, ChunkedBookInit { labels: &pairs }).unwrap();
    let cv = ChunkedBook::open(&cbuf).unwrap();
    let lm = cv.labels().unwrap();
    assert_eq!(lm.binary_search("k000"), Ok(Ok(0)));
    assert_eq!(lm.binary_search("k035"), Ok(Ok(35)));
    assert_eq!(lm.binary_search("k035a"), Ok(Err(36)));
    assert_eq!(lm.binary_search("k999"), Ok(Err(45)));

    ChunkedBook::edit(&mut cbuf, |mut a| {
        a.labels().at_mut_by_index(35)?.set("updated-35")?;
        Ok(())
    })
    .unwrap();
    ChunkedBook::verify(&cbuf).unwrap();
    assert_eq!(
        ChunkedBook::open(&cbuf)
            .unwrap()
            .labels()
            .unwrap()
            .get("k035"),
        Ok(Some("updated-35"))
    );
}

#[test]
fn record_region_rejects_trailing_bytes_when_vc_zero() {
    let mut buf = [0u8; 16];
    let mut used = 12u32;
    let reg = VarRegion::standalone_full(&mut buf, &mut used).unwrap();
    assert_eq!(
        RecordRegion::new(reg, 8, 0).err(),
        Some(Error::new(ErrorKind::InvalidBoundary, 8))
    );
}

#[test]
fn wire_address_tag4_parity_chunk_overhead_and_export_sanitization() {
    assert_eq!(WithAddress::DISCRIMINATOR, WithWireAddress::DISCRIMINATOR);
    assert_eq!(FlatOnlyAcct::CHUNK_OVERHEAD, 0);
    assert_eq!(ChunkedBook::CHUNK_OVERHEAD, 74);

    let raw = [0x42u8; 32];
    let mut addr_buf = [0u8; 128];
    let mut wire_buf = [0u8; 128];
    let addr_used = WithAddress::init(
        &mut addr_buf,
        WithAddressInit {
            owner: Address::new_from_array(raw),
            opt: FixedOption::some(Address::new_from_array(raw)),
        },
    )
    .unwrap();
    let wire_used = WithWireAddress::init(
        &mut wire_buf,
        WithWireAddressInit {
            owner: WireAddress(raw),
            opt: FixedOption::some(WireAddress(raw)),
        },
    )
    .unwrap();
    assert_eq!(addr_used, wire_used);
    assert_eq!(
        &addr_buf[..addr_used as usize],
        &wire_buf[..wire_used as usize]
    );

    #[cfg(all(feature = "alloc", not(target_os = "solana")))]
    {
        let json = blubber::export_schema_json(&[FlatOnlyAcct::EXPORT]).unwrap();
        assert!(json.contains("\"name\": \"UsdCentsV1\""));
        assert!(json.contains("\"wire_name\": \"usd-cents:v1\""));
    }
}

#[blubber::account(namespace = "mig.fixed", semantic_epoch = 1)]
struct FixedMigV1 {
    a: u64,
}

#[blubber::account(namespace = "mig.fixed", semantic_epoch = 2)]
struct FixedMigV2 {
    a: u64,
    b: u64,
}

#[test]
fn migrate_fixed_rejects_inflated_used_len_and_preserves_valid_migration() {
    let mut buf = vec![0u8; 64];
    let used = FixedMigV1::init(&mut buf, FixedMigV1Init { a: 77 }).unwrap();
    assert_eq!(used, FixedMigV1::MIN_ACCOUNT_LEN);

    // Tamper used_len above MIN_ACCOUNT_LEN on a fixed account -> must fail with UsedLength.
    let mut bad = buf.clone();
    bad[8..12].copy_from_slice(&(FixedMigV1::MIN_ACCOUNT_LEN + 8).to_le_bytes());
    let snap = bad.clone();
    let err = blubber::transform::migrate::<FixedMigV1, FixedMigV2>(&mut bad, |p| {
        Ok(FixedMigV2Prefix { a: p.a, b: 99 })
    })
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::UsedLength, 8));
    assert_eq!(bad, snap);

    // Valid fixed->fixed migration succeeds and bumps edit_gen.
    let new_used = blubber::transform::migrate::<FixedMigV1, FixedMigV2>(&mut buf, |p| {
        Ok(FixedMigV2Prefix { a: p.a, b: 99 })
    })
    .unwrap();
    assert_eq!(new_used, FixedMigV2::MIN_ACCOUNT_LEN);
    FixedMigV2::verify(&buf).unwrap();
    let v2 = FixedMigV2::open(&buf).unwrap();
    assert_eq!((v2.a(), v2.b()), (77, 99));
}

#[test]
fn wire_desc_eq_and_var_tail_eq_cover_all_descriptor_variants() {
    use blubber::identity::{
        wire_desc_eq, wire_var_tail_eq, EnumRule, EnumVariantDesc, OptionRule, StructFieldDesc,
        WireDescriptor as W,
    };

    // Primitives
    assert!(wire_desc_eq(&W::Unsigned(8), &W::Unsigned(8)));
    assert!(!wire_desc_eq(&W::Unsigned(8), &W::Unsigned(4)));
    assert!(wire_desc_eq(&W::Signed(4), &W::Signed(4)));
    assert!(!wire_desc_eq(&W::Signed(4), &W::Unsigned(4)));
    assert!(wire_desc_eq(&W::Bool, &W::Bool));
    assert!(wire_desc_eq(&W::Address, &W::Address));
    assert!(wire_desc_eq(&W::Str, &W::Str));
    assert!(wire_desc_eq(&W::F32, &W::F32));
    assert!(wire_desc_eq(&W::F64, &W::F64));
    assert!(!wire_desc_eq(&W::F32, &W::F64));

    // Option, List, Map, Set, Array
    const OPT_V: W = W::Option {
        rule: OptionRule::Variable,
        child: &W::Unsigned(8),
    };
    const OPT_F: W = W::Option {
        rule: OptionRule::Fixed,
        child: &W::Unsigned(8),
    };
    const OPT_VAR_U32: W = W::Option {
        rule: OptionRule::Variable,
        child: &W::Unsigned(4),
    };
    assert!(wire_desc_eq(&OPT_V, &OPT_V));
    assert!(!wire_desc_eq(&OPT_V, &OPT_F));
    assert!(!wire_desc_eq(&OPT_V, &OPT_VAR_U32));

    const LIST_U64: W = W::List {
        elem: &W::Unsigned(8),
    };
    const LIST_U32: W = W::List {
        elem: &W::Unsigned(4),
    };
    assert!(wire_desc_eq(&LIST_U64, &LIST_U64));
    assert!(!wire_desc_eq(&LIST_U64, &LIST_U32));

    const MAP_U64_STR: W = W::Map {
        key: &W::Unsigned(8),
        val: &W::Str,
    };
    const MAP_U64_U32: W = W::Map {
        key: &W::Unsigned(8),
        val: &W::Unsigned(4),
    };
    const MAP_U32_STR: W = W::Map {
        key: &W::Unsigned(4),
        val: &W::Str,
    };
    assert!(wire_desc_eq(&MAP_U64_STR, &MAP_U64_STR));
    assert!(!wire_desc_eq(&MAP_U64_STR, &MAP_U64_U32));
    assert!(!wire_desc_eq(&MAP_U64_STR, &MAP_U32_STR));

    const SET_U64: W = W::Set {
        key: &W::Unsigned(8),
    };
    const SET_U32: W = W::Set {
        key: &W::Unsigned(4),
    };
    assert!(wire_desc_eq(&SET_U64, &SET_U64));
    assert!(!wire_desc_eq(&SET_U64, &SET_U32));

    const ARR_U8_4: W = W::Array {
        len: 4,
        elem: &W::Unsigned(1),
    };
    const ARR_U8_8: W = W::Array {
        len: 8,
        elem: &W::Unsigned(1),
    };
    const ARR_U16_4: W = W::Array {
        len: 4,
        elem: &W::Unsigned(2),
    };
    assert!(wire_desc_eq(&ARR_U8_4, &ARR_U8_4));
    assert!(!wire_desc_eq(&ARR_U8_4, &ARR_U8_8));
    assert!(!wire_desc_eq(&ARR_U8_4, &ARR_U16_4));

    // Newtype (`str_eq`, `epoch`, `repr`)
    const NT_BASE: W = W::Newtype {
        wire_name: "abc",
        epoch: 1,
        repr: &W::Unsigned(8),
    };
    const NT_DIFF_LEN: W = W::Newtype {
        wire_name: "abcd",
        epoch: 1,
        repr: &W::Unsigned(8),
    };
    const NT_DIFF_CH: W = W::Newtype {
        wire_name: "abx",
        epoch: 1,
        repr: &W::Unsigned(8),
    };
    const NT_DIFF_EP: W = W::Newtype {
        wire_name: "abc",
        epoch: 2,
        repr: &W::Unsigned(8),
    };
    const NT_DIFF_REPR: W = W::Newtype {
        wire_name: "abc",
        epoch: 1,
        repr: &W::Unsigned(4),
    };
    assert!(wire_desc_eq(&NT_BASE, &NT_BASE));
    assert!(!wire_desc_eq(&NT_BASE, &NT_DIFF_LEN));
    assert!(!wire_desc_eq(&NT_BASE, &NT_DIFF_CH));
    assert!(!wire_desc_eq(&NT_BASE, &NT_DIFF_EP));
    assert!(!wire_desc_eq(&NT_BASE, &NT_DIFF_REPR));

    // Struct
    const ST_BASE: W = W::Struct {
        name: "S",
        fixed_bytes: 8,
        fields: &[
            StructFieldDesc::new("a", &W::Unsigned(8)),
            StructFieldDesc::new("b", &W::Str),
        ],
    };
    const ST_FB: W = W::Struct {
        name: "S",
        fixed_bytes: 4,
        fields: &[
            StructFieldDesc::new("a", &W::Unsigned(8)),
            StructFieldDesc::new("b", &W::Str),
        ],
    };
    const ST_LEN: W = W::Struct {
        name: "S",
        fixed_bytes: 8,
        fields: &[StructFieldDesc::new("a", &W::Unsigned(8))],
    };
    const ST_FIELD: W = W::Struct {
        name: "S",
        fixed_bytes: 8,
        fields: &[
            StructFieldDesc::new("a", &W::Unsigned(8)),
            StructFieldDesc::new("b", &LIST_U64),
        ],
    };
    assert!(wire_desc_eq(&ST_BASE, &ST_BASE));
    assert!(!wire_desc_eq(&ST_BASE, &ST_FB));
    assert!(!wire_desc_eq(&ST_BASE, &ST_LEN));
    assert!(!wire_desc_eq(&ST_BASE, &ST_FIELD));

    // Enum
    const ENUM_BASE: W = W::Enum {
        name: "E",
        rule: EnumRule::Variable,
        variants: &[
            EnumVariantDesc::unit("A", 0),
            EnumVariantDesc::with_payload("B", 1, &W::Unsigned(4)),
        ],
    };
    const E_RULE: W = W::Enum {
        name: "E",
        rule: EnumRule::EqualFixed,
        variants: &[
            EnumVariantDesc::unit("A", 0),
            EnumVariantDesc::with_payload("B", 1, &W::Unsigned(4)),
        ],
    };
    const E_TAG: W = W::Enum {
        name: "E",
        rule: EnumRule::Variable,
        variants: &[
            EnumVariantDesc::unit("A", 0),
            EnumVariantDesc::with_payload("B", 2, &W::Unsigned(4)),
        ],
    };
    const E_PAY: W = W::Enum {
        name: "E",
        rule: EnumRule::Variable,
        variants: &[EnumVariantDesc::unit("A", 0), EnumVariantDesc::unit("B", 1)],
    };
    const E_PAY_DIFF: W = W::Enum {
        name: "E",
        rule: EnumRule::Variable,
        variants: &[
            EnumVariantDesc::unit("A", 0),
            EnumVariantDesc::with_payload("B", 1, &W::Unsigned(8)),
        ],
    };
    assert!(wire_desc_eq(&ENUM_BASE, &ENUM_BASE));
    assert!(!wire_desc_eq(&ENUM_BASE, &E_RULE));
    assert!(!wire_desc_eq(&ENUM_BASE, &E_TAG));
    assert!(!wire_desc_eq(&ENUM_BASE, &E_PAY));
    assert!(!wire_desc_eq(&ENUM_BASE, &E_PAY_DIFF));

    // Var-tail equality
    assert!(wire_var_tail_eq(&ST_BASE, &ST_BASE));
    assert!(!wire_var_tail_eq(&ST_BASE, &ST_FIELD));
    assert!(!wire_var_tail_eq(&ST_BASE, &W::Str));
}

#[cfg(feature = "alloc")]
#[test]
fn export_sanitizes_non_ident_and_digit_prefixed_newtype_wire_names() {
    #[blubber::newtype(wire_name = "foo-bar.baz")]
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct HyphenId(u64);

    #[blubber::newtype(wire_name = "123id")]
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct DigitId(u64);

    #[blubber::newtype(wire_name = "_valid_9")]
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct ValidId(u64);

    #[blubber::account(namespace = "test.ExportSanitize")]
    struct ExportSanitize {
        a: HyphenId,
        b: DigitId,
        c: ValidId,
    }

    let json = blubber::export_schema_json(&[ExportSanitize::EXPORT]).unwrap();
    assert!(json.contains("\"name\": \"FooBarBaz\""));
    assert!(json.contains("\"name\": \"Type123id\""));
    assert!(json.contains("\"name\": \"_valid_9\""));
}

#[test]
fn migrate_rejects_all_fixed_non_fixed_record_fail_closed() {
    #[blubber::record]
    struct PackedNonFixed {
        flag: bool,
        val: u64,
    }

    #[blubber::account]
    struct PackedV1 {
        inner: PackedNonFixed,
        notes: List<u32>,
    }

    #[blubber::account]
    struct PackedV2 {
        inner: PackedNonFixed,
        extra: u64,
        notes: List<u32>,
    }

    let mut buf = vec![0u8; 256];
    PackedV1::init(
        &mut buf,
        PackedV1Init {
            inner: PackedNonFixedInit {
                flag: true,
                val: 42,
            },
            notes: &[7, 8],
        },
    )
    .unwrap();
    let snap = buf.clone();
    let err = blubber::transform::migrate::<PackedV1, PackedV2>(&mut buf, |old| {
        Ok(PackedV2Prefix {
            inner: old.inner,
            extra: 99,
            notes: Var,
        })
    })
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    assert_eq!(buf, snap);
}

#[cfg(feature = "alloc")]
#[test]
fn export_disambiguates_nested_name_colliding_with_account() {
    mod inner {
        #[blubber::record(fixed)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Vault {
            pub balance: u64,
        }

        #[blubber::record(fixed)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct VaultData {
            pub fee_bps: u16,
        }

        #[blubber::newtype(wire_name = "default")]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub struct DefaultKey(pub u32);
    }

    #[blubber::account(namespace = "test.VaultClash")]
    struct Vault {
        state: inner::Vault,
        meta: inner::VaultData,
        key: inner::DefaultKey,
    }

    let json = blubber::export_schema_json(&[Vault::EXPORT]).unwrap();
    assert!(json.contains("\"name\": \"Vault\""));
    assert!(json.contains("\"name\": \"Vault2\""));
    assert!(json.contains("\"name\": \"VaultData2\""));
    assert!(json.contains("\"name\": \"default2\""));
}
