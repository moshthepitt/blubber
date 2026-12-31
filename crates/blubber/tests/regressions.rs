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

#[test]
fn schema_decode_slice_encode_slice_and_list_u8_as_slice() {
    #[blubber::record(fixed)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct NoDebugFixed {
        a: u16,
    }

    #[blubber::record]
    struct WrappedArgs {
        flag: bool,
        label: Str,
        raw: List<u8>,
        entries: Map<u32, u64>,
    }

    #[blubber::record]
    #[repr(u8)]
    enum MixedIx {
        Unit = 0,
        SingleStr(Str) = 1,
        SingleOpt(Option<Str>) = 2,
        Pair(i64, u64) = 3,
        Inline {
            ok: bool,
            title: Str,
            opt: Option<u32>,
            raw: List<u8>,
        } = 4,
        Wrapped(WrappedArgs) = 5,
        FixedOnly {
            a: u16,
            b: bool,
        } = 6,
    }

    // 1. Fixed, Str, Option<T> direct decode_slice / encode_slice + Theorem A zero-write on Capacity.
    let mut dst = [0xAAu8; 32];
    assert_eq!(
        u64::encode_slice(&42u64, &mut dst[..7]),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(&dst[..7], &[0xAAu8; 7]);
    assert_eq!(u64::encode_slice(&42u64, &mut dst[..8]), Ok(8));
    assert_eq!(u64::decode_slice(&dst[..8]), Ok(42));
    assert_eq!(
        u64::decode_slice(&dst[..9]),
        Err(Error::new(ErrorKind::InvalidBoundary, 8))
    );

    assert_eq!(Str::encode_slice(&"abc", &mut dst), Ok(3));
    assert_eq!(Str::decode_slice(&dst[..3]), Ok("abc"));
    assert_eq!(
        Str::decode_slice(&[b'a', 0xFF]),
        Err(Error::new(ErrorKind::InvalidUtf8, 1))
    );

    assert_eq!(Option::<Str>::encode_slice(&None, &mut dst), Ok(1));
    assert_eq!(Option::<Str>::decode_slice(&dst[..1]), Ok(None));
    assert_eq!(Option::<Str>::encode_slice(&Some("hi"), &mut dst), Ok(3));
    assert_eq!(Option::<Str>::decode_slice(&dst[..3]), Ok(Some("hi")));
    assert_eq!(
        Option::<Str>::decode_slice(&[1, b'x', 0xFF]),
        Err(Error::new(ErrorKind::InvalidUtf8, 2))
    );
    assert_eq!(
        Option::<Str>::decode_slice(&[0, 1]),
        Err(Error::new(ErrorKind::InvalidBoundary, 1))
    );
    assert_eq!(
        Option::<Str>::decode_slice(&[2]),
        Err(Error::new(ErrorKind::InvalidTag, 0))
    );

    // 2. Variable enum fused decode_slice across all shapes + exact error rebasing.
    let mut big = [0xCCu8; 256];
    let n0 = MixedIx::encode_slice(&MixedIxInit::Unit, &mut big).unwrap();
    assert_eq!(n0, 1);
    assert!(matches!(
        MixedIx::decode_slice(&big[..n0]),
        Ok(MixedIxRef::Unit)
    ));
    assert_eq!(
        MixedIx::decode_slice(&[0, 0]).err(),
        Some(Error::new(ErrorKind::InvalidBoundary, 1))
    );
    assert_eq!(
        MixedIx::decode_slice(&[]).err(),
        Some(Error::new(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        MixedIx::decode_slice(&[9]).err(),
        Some(Error::new(ErrorKind::InvalidTag, 0))
    );

    let n1 = MixedIx::encode_slice(&MixedIxInit::SingleStr("hello"), &mut big).unwrap();
    assert_eq!(n1, 6);
    assert!(matches!(
        MixedIx::decode_slice(&big[..n1]),
        Ok(MixedIxRef::SingleStr("hello"))
    ));
    assert_eq!(
        MixedIx::decode_slice(&[1, b'a', 0xFF]).err(),
        Some(Error::new(ErrorKind::InvalidUtf8, 2))
    );

    let n2 = MixedIx::encode_slice(&MixedIxInit::SingleOpt(Some("yo")), &mut big).unwrap();
    assert!(matches!(
        MixedIx::decode_slice(&big[..n2]),
        Ok(MixedIxRef::SingleOpt(Some("yo")))
    ));

    let n3 = MixedIx::encode_slice(&MixedIxInit::Pair(-5, 77), &mut big).unwrap();
    assert_eq!(n3, 17);
    assert!(matches!(
        MixedIx::decode_slice(&big[..n3]),
        Ok(MixedIxRef::Pair(-5, 77))
    ));
    assert_eq!(
        MixedIx::decode_slice(&big[..16]).err(),
        Some(Error::new(ErrorKind::Truncated, 16))
    );

    let n4 = MixedIx::encode_slice(
        &MixedIxInit::Inline {
            ok: true,
            title: "t",
            opt: Some(7),
            raw: &[9, 8, 7],
        },
        &mut big,
    )
    .unwrap();
    // Theorem A: short buffer writes 0 bytes.
    let mut short = [0xEEu8; 4];
    assert_eq!(
        MixedIx::encode_slice(
            &MixedIxInit::Inline {
                ok: true,
                title: "t",
                opt: Some(7),
                raw: &[9, 8, 7],
            },
            &mut short,
        ),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(short, [0xEEu8; 4]);

    match MixedIx::decode_slice(&big[..n4]).unwrap() {
        MixedIxRef::Inline {
            ok,
            title,
            opt,
            raw,
        } => {
            assert!(ok);
            assert_eq!(title, "t");
            assert_eq!(opt, Some(7));
            assert_eq!(raw.as_slice(), Ok(&[9, 8, 7][..]));
            let dbg = format!("{raw:?}");
            assert!(dbg.contains("ListRef"));
            assert!(dbg.contains("len: Ok(3)"));
        }
        _ => panic!("wrong variant"),
    }

    // Corrupt fixed field inside inline struct variant -> exact offset 1.
    let mut bad_inline = big[..n4].to_vec();
    bad_inline[1] = 2;
    assert_eq!(
        MixedIx::decode_slice(&bad_inline).err(),
        Some(Error::new(ErrorKind::InvalidBool, 1))
    );
    // Truncated before payload_start (dir truncated).
    assert_eq!(
        MixedIx::decode_slice(&big[..5]).err(),
        Some(Error::new(ErrorKind::Truncated, 5))
    );
    // Corrupt directory offset inside inline struct variant.
    let mut bad_dir = big[..n4].to_vec();
    bad_dir[2..6].copy_from_slice(&999u32.to_le_bytes());
    assert_eq!(
        MixedIx::decode_slice(&bad_dir).err(),
        Some(Error::new(ErrorKind::InvalidBoundary, 2))
    );

    // Wrapped struct with Map<u32, u64>: decode_slice MUST reject unsorted map keys (not lazy!).
    let n5 = MixedIx::encode_slice(
        &MixedIxInit::Wrapped(WrappedArgsInit {
            flag: true,
            label: "w",
            raw: &[0xDE, 0xAD],
            entries: &[(1, 10), (2, 20)],
        }),
        &mut big,
    )
    .unwrap();
    match MixedIx::decode_slice(&big[..n5]).unwrap() {
        MixedIxRef::Wrapped(w) => {
            assert_eq!(w.flag(), Ok(true));
            assert_eq!(w.label(), Ok("w"));
            assert_eq!(w.raw().unwrap().as_slice(), Ok(&[0xDE, 0xAD][..]));
            assert!(format!("{:?}", w.entries().unwrap()).contains("MapRef"));
        }
        _ => panic!("wrong variant"),
    }
    // Swap keys (2, 10), (1, 20) in wire bytes -> open_ref succeeds lazily, decode_slice MUST reject!
    let mut unsorted = big[..n5].to_vec();
    let tail_start = n5 - 24; // two 12-byte (u32, u64) entries at end
    unsorted[tail_start..tail_start + 4].copy_from_slice(&2u32.to_le_bytes());
    unsorted[tail_start + 12..tail_start + 16].copy_from_slice(&1u32.to_le_bytes());
    assert!(MixedIx::open_ref(&unsorted, 0).is_ok());
    assert!(matches!(
        MixedIx::decode_slice(&unsorted),
        Err(Error::Fault {
            kind: ErrorKind::UnsortedKeys,
            ..
        })
    ));

    let n6 = MixedIx::encode_slice(&MixedIxInit::FixedOnly { a: 5, b: false }, &mut big).unwrap();
    assert_eq!(n6, 4);
    assert!(matches!(
        MixedIx::decode_slice(&big[..n6]),
        Ok(MixedIxRef::FixedOnly { a: 5, b: false })
    ));

    // Fixed-first validation order parity: var field declared before fixed field still validates fixed first.
    #[blubber::record]
    #[repr(u8)]
    enum VarBeforeFixed {
        Item { note: Str, ok: bool } = 0,
    }
    let mut both_bad = VarBeforeFixed::encode_vec(&VarBeforeFixedInit::Item {
        note: "x",
        ok: true,
    })
    .unwrap();
    both_bad[1] = 2; // invalid bool at fixed offset 0 (+1 tag)
    both_bad[2] = 0xFF; // invalid utf-8 at var offset 1 (+1 tag)
    assert_eq!(
        VarBeforeFixed::decode_slice(&both_bad).err(),
        VarBeforeFixed::validate(&both_bad).err()
    );
    assert_eq!(
        VarBeforeFixed::decode_slice(&both_bad).err(),
        Some(Error::new(ErrorKind::InvalidBool, 1))
    );

    // 3. ListRef<u8>::as_slice edge cases + ListMut<u8>::as_slice + Debug on non-Debug T.
    let empty_u8 = List::<u8>::open_ref(&[0, 0, 0, 0], 10).unwrap();
    assert_eq!(empty_u8.as_slice(), Ok(&[][..]));
    let bad_short = List::<u8>::open_ref(&[3, 0, 0, 0, 1, 2], 10).unwrap();
    assert_eq!(
        bad_short.as_slice(),
        Err(Error::new(ErrorKind::InvalidBoundary, 10))
    );
    let bad_long = List::<u8>::open_ref(&[1, 0, 0, 0, 1, 2], 10).unwrap();
    assert_eq!(
        bad_long.as_slice(),
        Err(Error::new(ErrorKind::InvalidBoundary, 10))
    );
    let bad_ovf = List::<u8>::open_ref(&[0xFF, 0xFF, 0xFF, 0xFF], 10).unwrap();
    assert_eq!(
        bad_ovf.as_slice(),
        Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    );

    let no_dbg_list = List::<NoDebugFixed>::open_ref(&[0, 0, 0, 0], 0).unwrap();
    assert!(format!("{no_dbg_list:?}").contains("ListRef"));
    let set_ref = Set::<u32>::open_ref(&[0, 0, 0, 0], 0).unwrap();
    assert!(format!("{set_ref:?}").contains("SetRef"));

    #[blubber::account]
    struct BlobAcct {
        blob: List<u8>,
    }
    let mut abuf = [0u8; 64];
    BlobAcct::init(&mut abuf, BlobAcctInit { blob: &[4, 5, 6] }).unwrap();
    BlobAcct::edit(&mut abuf, |mut a| {
        assert_eq!(a.blob().as_slice()?, &[4, 5, 6]);
        Ok(())
    })
    .unwrap();
}

#[cfg(feature = "alloc")]
#[test]
fn export_schema_json_with_types_and_panic_free_validation() {
    use blubber::identity::{
        EnumRule, EnumVariantDesc, OptionRule, StructFieldDesc, WireDescriptor as W,
    };

    #[blubber::record(fixed)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct NamedArg {
        x: u64,
    }

    #[blubber::record]
    #[repr(u8)]
    enum SampleIx {
        Close = 0,
        WithNamed(NamedArg) = 1,
        InlineStruct { a: u32, b: Str } = 2,
        InlineTuple(i64, u64) = 3,
    }

    #[blubber::account(namespace = "test.WithIx")]
    struct Holder {
        arg: NamedArg,
    }

    // 1. Types-only export (`accounts: &[]`) works and emits inline variant `fields` without synthetic structs.
    let types_only =
        blubber::export_schema_json_with_types(&[], &[SampleIx::WIRE_DESCRIPTOR]).unwrap();
    assert!(types_only.contains("\"accounts\": []"));
    assert!(types_only.contains("\"name\": \"NamedArg\""));
    assert!(types_only.contains("\"name\": \"SampleIx\""));
    assert!(types_only.contains("\"fields\": [{ \"name\": \"a\""));
    assert!(types_only.contains("\"fields\": [{ \"name\": \"0\""));
    assert!(!types_only.contains("SampleIxInlineStruct"));
    assert!(!types_only.contains("SampleIxInlineTuple"));

    // 2. Combined export deduplicates shared `NamedArg` and preserves `SampleIx`.
    let combined = blubber::export_schema_json_with_types(
        &[Holder::EXPORT],
        &[
            SampleIx::WIRE_DESCRIPTOR,
            <NamedArg as Schema>::WIRE_DESCRIPTOR,
        ],
    )
    .unwrap();
    assert_eq!(
        combined
            .matches("\"name\": \"NamedArg\", \"fixed\"")
            .count(),
        1
    );
    assert_eq!(
        combined
            .matches("\"name\": \"SampleIx\", \"fixed\"")
            .count(),
        1
    );

    // 3. Rejects empty/empty, primitives/collections, empty-name structs, account-name collisions, and `__kind`.
    let bad = Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET);
    assert_eq!(blubber::export_schema_json(&[]), Err(bad));
    assert_eq!(blubber::export_schema_json_with_types(&[], &[]), Err(bad));
    assert_eq!(
        blubber::export_schema_json_with_types(&[], &[&W::Unsigned(8)]),
        Err(bad)
    );
    assert_eq!(
        blubber::export_schema_json_with_types(&[], &[&W::Str]),
        Err(bad)
    );
    static EMPTY_NAME_STRUCT: W = W::Struct {
        name: "",
        fixed_bytes: 4,
        fields: &[StructFieldDesc::new("x", &W::Unsigned(4))],
    };
    assert_eq!(
        blubber::export_schema_json_with_types(&[], &[&EMPTY_NAME_STRUCT]),
        Err(bad)
    );
    static COLLIDE_HOLDER: W = W::Struct {
        name: "Holder",
        fixed_bytes: 4,
        fields: &[StructFieldDesc::new("x", &W::Unsigned(4))],
    };
    assert_eq!(
        blubber::export_schema_json_with_types(&[Holder::EXPORT], &[&COLLIDE_HOLDER]),
        Err(bad)
    );
    static KIND_VARIANT_STRUCT: W = W::Struct {
        name: "",
        fixed_bytes: 1,
        fields: &[StructFieldDesc::new("__kind", &W::Unsigned(1))],
    };
    static BAD_KIND_ENUM: W = W::Enum {
        name: "BadKind",
        rule: EnumRule::Variable,
        variants: &[EnumVariantDesc::with_payload("A", 0, &KIND_VARIANT_STRUCT)],
    };
    assert_eq!(
        blubber::export_schema_json_with_types(&[], &[&BAD_KIND_ENUM]),
        Err(bad)
    );

    // 4. Panic-free rejection of malformed hand-built descriptors (previously panicked in `fixed_width()`!).
    static BAD_UINT: W = W::Struct {
        name: "BadU",
        fixed_bytes: 3,
        fields: &[StructFieldDesc::new("x", &W::Unsigned(3))],
    };
    static BAD_ARR0: W = W::Struct {
        name: "BadArr0",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "x",
            &W::Array {
                len: 0,
                elem: &W::Unsigned(1),
            },
        )],
    };
    static BAD_ARR_OVF: W = W::Struct {
        name: "BadArrOvf",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "x",
            &W::Array {
                len: u32::MAX,
                elem: &W::Address,
            },
        )],
    };
    static BAD_NT_EMPTY: W = W::Newtype {
        wire_name: "",
        epoch: 0,
        repr: &W::Unsigned(4),
    };
    static BAD_NT_VAR: W = W::Newtype {
        wire_name: "BadNt",
        epoch: 0,
        repr: &W::Str,
    };
    static BAD_STRUCT_EMPTY: W = W::Struct {
        name: "EmptyS",
        fixed_bytes: 0,
        fields: &[],
    };
    static BAD_STRUCT_FB: W = W::Struct {
        name: "BadFb",
        fixed_bytes: 99,
        fields: &[StructFieldDesc::new("x", &W::Unsigned(4))],
    };
    static BAD_ENUM_EMPTY: W = W::Enum {
        name: "EmptyE",
        rule: EnumRule::Variable,
        variants: &[],
    };
    static BAD_ENUM_ORDER: W = W::Enum {
        name: "OrderE",
        rule: EnumRule::Variable,
        variants: &[EnumVariantDesc::unit("A", 2), EnumVariantDesc::unit("B", 1)],
    };
    static BAD_ENUM_DUP_TAG: W = W::Enum {
        name: "DupTagE",
        rule: EnumRule::Variable,
        variants: &[EnumVariantDesc::unit("A", 1), EnumVariantDesc::unit("B", 1)],
    };
    static BAD_ENUM_EQ: W = W::Enum {
        name: "EqE",
        rule: EnumRule::EqualFixed,
        variants: &[
            EnumVariantDesc::unit("A", 0),
            EnumVariantDesc::with_payload("B", 1, &W::Unsigned(4)),
        ],
    };
    static BAD_ENUM_PAD: W = W::Enum {
        name: "PadE",
        rule: EnumRule::PaddedFixed,
        variants: &[
            EnumVariantDesc::with_payload("A", 0, &W::Unsigned(4)),
            EnumVariantDesc::with_payload("B", 1, &W::Unsigned(4)),
        ],
    };
    static BAD_FOPT_VAR: W = W::Struct {
        name: "BadFOpt",
        fixed_bytes: 1,
        fields: &[StructFieldDesc::new(
            "x",
            &W::Option {
                rule: OptionRule::Fixed,
                child: &W::Str,
            },
        )],
    };
    static BAD_CHILD: W = W::Unsigned(3);
    static BAD_OPT_VAR: W = W::Struct {
        name: "BadOptV",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "x",
            &W::Option {
                rule: OptionRule::Variable,
                child: &BAD_CHILD,
            },
        )],
    };
    static BAD_LIST_CHILD: W = W::Struct {
        name: "BadListC",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new("x", &W::List { elem: &BAD_CHILD })],
    };
    static BAD_MAP_KEY: W = W::Struct {
        name: "BadMapK",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "x",
            &W::Map {
                key: &BAD_CHILD,
                val: &W::Unsigned(1),
            },
        )],
    };
    static BAD_MAP_VAL: W = W::Struct {
        name: "BadMapV",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "x",
            &W::Map {
                key: &W::Unsigned(1),
                val: &BAD_CHILD,
            },
        )],
    };
    static BAD_SET_KEY: W = W::Struct {
        name: "BadSetK",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new("x", &W::Set { key: &BAD_CHILD })],
    };
    static BAD_ENUM_VAR_CHILD: W = W::Enum {
        name: "BadEnumVC",
        rule: EnumRule::Variable,
        variants: &[EnumVariantDesc::with_payload("A", 0, &BAD_CHILD)],
    };
    // Depth 16 (valid) vs Depth 17 (> MAX_DEPTH = 16, rejected)
    static D0: W = W::Unsigned(1);
    static D1: W = W::List { elem: &D0 };
    static D2: W = W::List { elem: &D1 };
    static D3: W = W::List { elem: &D2 };
    static D4: W = W::List { elem: &D3 };
    static D5: W = W::List { elem: &D4 };
    static D6: W = W::List { elem: &D5 };
    static D7: W = W::List { elem: &D6 };
    static D8: W = W::List { elem: &D7 };
    static D9: W = W::List { elem: &D8 };
    static D10: W = W::List { elem: &D9 };
    static D11: W = W::List { elem: &D10 };
    static D12: W = W::List { elem: &D11 };
    static D13: W = W::List { elem: &D12 };
    static D14: W = W::List { elem: &D13 };
    static D15: W = W::List { elem: &D14 };
    static D15_OK: W = W::Struct {
        name: "Depth16Ok",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new("x", &D14)],
    };
    static D16: W = W::Struct {
        name: "TooDeep",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new("x", &D15)],
    };
    assert!(blubber::export_schema_json_with_types(&[], &[&D15_OK]).is_ok());

    for desc in [
        &BAD_UINT,
        &BAD_ARR0,
        &BAD_ARR_OVF,
        &BAD_NT_EMPTY,
        &BAD_NT_VAR,
        &BAD_STRUCT_EMPTY,
        &BAD_STRUCT_FB,
        &BAD_ENUM_EMPTY,
        &BAD_ENUM_ORDER,
        &BAD_ENUM_DUP_TAG,
        &BAD_ENUM_EQ,
        &BAD_ENUM_PAD,
        &BAD_FOPT_VAR,
        &BAD_OPT_VAR,
        &BAD_LIST_CHILD,
        &BAD_MAP_KEY,
        &BAD_MAP_VAL,
        &BAD_SET_KEY,
        &BAD_ENUM_VAR_CHILD,
        &D16,
    ] {
        assert_eq!(
            blubber::export_schema_json_with_types(&[], &[desc]),
            Err(bad)
        );
    }

    // Exact width & enum-rule checks for all fixed primitives and enums + transitive collision rejection.
    #[blubber::record(fixed)]
    #[derive(Clone, Copy)]
    struct AllFixedPrims {
        b: bool,
        a: Address,
        f32v: f32,
        f64v: f64,
        i16v: i16,
        fopt: FixedOption<u16>,
        arr: [u8; 3],
    }
    #[blubber::record(fixed, padded)]
    #[derive(Clone, Copy)]
    #[repr(u8)]
    enum PadEnum {
        Empty = 0,
        Val(u32) = 1,
    }
    #[blubber::record(fixed)]
    #[derive(Clone, Copy)]
    #[repr(u8)]
    enum EqEnum {
        A(u16) = 0,
        B(u16) = 1,
    }
    let all_fx_json = blubber::export_schema_json_with_types(
        &[],
        &[
            <AllFixedPrims as Schema>::WIRE_DESCRIPTOR,
            <PadEnum as Schema>::WIRE_DESCRIPTOR,
            <EqEnum as Schema>::WIRE_DESCRIPTOR,
        ],
    )
    .unwrap();
    assert!(all_fx_json.contains("\"fixed_bytes\": 53")); // 1 + 32 + 4 + 8 + 2 + 3 + 3
    assert!(all_fx_json.contains("\"fixed_bytes\": 5"));
    assert!(all_fx_json.contains("\"fixed_bytes\": 3"));

    // Transitive rename collision: account `ClashAcct` contains nested `clash_inner::ClashAcct`
    // twice (renamed to `ClashAcct2`, exercising `resolved` and `by_body` cache hits when
    // `strict_name == false` and `existing != base`), while passing either the same pointer OR
    // a distinct pointer with the exact same body explicitly in `types` MUST fail, and passing
    // a distinct pointer matching non-renamed `NamedArg` in `types` MUST succeed.
    mod clash_inner {
        #[blubber::record(fixed)]
        #[derive(Clone, Copy)]
        pub struct ClashAcct {
            pub x: u32,
        }
    }
    #[blubber::account(namespace = "test.ClashTransitive")]
    struct ClashAcct {
        inner: clash_inner::ClashAcct,
        second: clash_inner::ClashAcct,
    }
    assert!(blubber::export_schema_json(&[ClashAcct::EXPORT]).is_ok());
    assert_eq!(
        blubber::export_schema_json_with_types(
            &[ClashAcct::EXPORT],
            &[<clash_inner::ClashAcct as Schema>::WIRE_DESCRIPTOR],
        ),
        Err(bad)
    );
    static CLASH_DUP_PTR: W = W::Struct {
        name: "ClashAcct",
        fixed_bytes: 4,
        fields: &[StructFieldDesc::new("x", &W::Unsigned(4))],
    };
    assert_eq!(
        blubber::export_schema_json_with_types(&[ClashAcct::EXPORT], &[&CLASH_DUP_PTR]),
        Err(bad)
    );
    static CLASH_WRAPPER: W = W::Struct {
        name: "ClashWrapper",
        fixed_bytes: 4,
        fields: &[StructFieldDesc::new("dup", &CLASH_DUP_PTR)],
    };
    assert!(
        blubber::export_schema_json_with_types(&[ClashAcct::EXPORT], &[&CLASH_WRAPPER]).is_ok()
    );
    static NAMED_ARG_DUP_PTR: W = W::Struct {
        name: "NamedArg",
        fixed_bytes: 8,
        fields: &[StructFieldDesc::new("x", &W::Unsigned(8))],
    };
    let dedup_same =
        blubber::export_schema_json_with_types(&[Holder::EXPORT], &[&NAMED_ARG_DUP_PTR]).unwrap();
    assert_eq!(
        dedup_same
            .matches("\"name\": \"NamedArg\", \"fixed\"")
            .count(),
        1
    );

    // `check_unique_item`: empty name, `__proto__`, `__kind` (allowed on structs, forbidden on
    // inline variant structs), duplicate names, duplicate wire names, and valid custom wire_name.
    static BAD_EMPTY_FIELD: W = W::Struct {
        name: "BadEmptyField",
        fixed_bytes: 1,
        fields: &[StructFieldDesc::new("", &W::Unsigned(1))],
    };
    static BAD_PROTO_FIELD: W = W::Struct {
        name: "BadProtoField",
        fixed_bytes: 1,
        fields: &[StructFieldDesc::new("__proto__", &W::Unsigned(1))],
    };
    static BAD_DUP_FIELD: W = W::Struct {
        name: "BadDupField",
        fixed_bytes: 2,
        fields: &[
            StructFieldDesc::new("a", &W::Unsigned(1)),
            StructFieldDesc::new("a", &W::Unsigned(1)),
        ],
    };
    static BAD_DUP_WIRE: W = W::Struct {
        name: "BadDupWire",
        fixed_bytes: 2,
        fields: &[
            StructFieldDesc::new("a", &W::Unsigned(1)),
            StructFieldDesc::with_wire_name("b", "a", &W::Unsigned(1)),
        ],
    };
    static OK_STRUCT_KIND_AND_WIRE: W = W::Struct {
        name: "OkKindWire",
        fixed_bytes: 2,
        fields: &[
            StructFieldDesc::new("__kind", &W::Unsigned(1)),
            StructFieldDesc::with_wire_name("val", "wire_val", &W::Unsigned(1)),
        ],
    };
    for desc in [
        &BAD_EMPTY_FIELD,
        &BAD_PROTO_FIELD,
        &BAD_DUP_FIELD,
        &BAD_DUP_WIRE,
    ] {
        assert_eq!(
            blubber::export_schema_json_with_types(&[], &[desc]),
            Err(bad)
        );
    }
    assert!(blubber::export_schema_json_with_types(&[], &[&OK_STRUCT_KIND_AND_WIRE]).is_ok());

    // Parity checks: invalid Map/Set keys (f32, List, Newtype(f32), [f32; 2]), valid Map/Set keys
    // (Str, Newtype(u16), [u8; 4], bool, i32, Address), fixed enum 128 B boundary vs 129 B, and > u16::MAX fields.
    static BAD_MAP_F32_KEY: W = W::Struct {
        name: "BadMapF32",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "m",
            &W::Map {
                key: &W::F32,
                val: &W::Unsigned(1),
            },
        )],
    };
    static BAD_SET_LIST_KEY: W = W::Struct {
        name: "BadSetList",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "s",
            &W::Set {
                key: &W::List {
                    elem: &W::Unsigned(1),
                },
            },
        )],
    };
    static BAD_NT_F32: W = W::Newtype {
        wire_name: "BadNtF32",
        epoch: 0,
        repr: &W::F32,
    };
    static BAD_MAP_NT_F32_KEY: W = W::Struct {
        name: "BadMapNtF32",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "m",
            &W::Map {
                key: &BAD_NT_F32,
                val: &W::Unsigned(1),
            },
        )],
    };
    static BAD_MAP_ARR_F32_KEY: W = W::Struct {
        name: "BadMapArrF32",
        fixed_bytes: 0,
        fields: &[StructFieldDesc::new(
            "m",
            &W::Map {
                key: &W::Array {
                    len: 2,
                    elem: &W::F32,
                },
                val: &W::Unsigned(1),
            },
        )],
    };
    static BAD_ENUM_129B: W = W::Enum {
        name: "TooWideFixed",
        rule: EnumRule::EqualFixed,
        variants: &[EnumVariantDesc::with_payload(
            "Big",
            0,
            &W::Array {
                len: 128,
                elem: &W::Unsigned(1),
            },
        )],
    };
    static OK_ENUM_128B: W = W::Enum {
        name: "MaxFixed",
        rule: EnumRule::EqualFixed,
        variants: &[EnumVariantDesc::with_payload(
            "Big",
            0,
            &W::Array {
                len: 127,
                elem: &W::Unsigned(1),
            },
        )],
    };
    static TOO_MANY_FIELDS_SLICE: [StructFieldDesc; 65_536] =
        [StructFieldDesc::new("x", &W::Unsigned(1)); 65_536];
    static TOO_MANY_FIELDS: W = W::Struct {
        name: "TooMany",
        fixed_bytes: 65_536,
        fields: &TOO_MANY_FIELDS_SLICE,
    };
    for desc in [
        &BAD_MAP_F32_KEY,
        &BAD_SET_LIST_KEY,
        &BAD_MAP_NT_F32_KEY,
        &BAD_MAP_ARR_F32_KEY,
        &BAD_ENUM_129B,
        &TOO_MANY_FIELDS,
    ] {
        assert_eq!(
            blubber::export_schema_json_with_types(&[], &[desc]),
            Err(bad)
        );
    }
    let ok_128 = blubber::export_schema_json_with_types(&[], &[&OK_ENUM_128B]).unwrap();
    assert!(ok_128.contains("\"fixed_bytes\": 128"));

    #[blubber::newtype]
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct KeyNt(u16);
    #[blubber::record]
    struct AllValidKeys {
        m_str: Map<Str, u8>,
        m_nt: Map<KeyNt, u8>,
        m_arr: Map<[u8; 4], u8>,
        s_bool: Set<bool>,
        s_i32: Set<i32>,
        s_addr: Set<Address>,
    }
    assert!(blubber::export_schema_json_with_types(
        &[],
        &[<AllValidKeys as Schema>::WIRE_DESCRIPTOR],
    )
    .is_ok());

    // 5. Encode/decode vec roundtrip on SampleIx.
    let bytes = SampleIx::encode_vec(&SampleIxInit::InlineStruct { a: 42, b: "ok" }).unwrap();
    assert!(matches!(
        SampleIx::decode_slice(&bytes),
        Ok(SampleIxRef::InlineStruct { a: 42, b: "ok" })
    ));
}
