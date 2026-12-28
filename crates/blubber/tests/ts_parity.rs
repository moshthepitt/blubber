//! Cross-language Wire Format v2 & Identity v2 vector generator and verifier.
//!
//! Generates and verifies:
//! - `verification/identity-vectors.json` (all 14 `WireDescriptor v2` tags, `wire_name`,
//!   `Newtype` domains/epochs, all 3 `EnumRule` modes, custom discriminators, Quickstart/Demo).
//! - `verification/codec-vectors.json` (valid Wire v2 account payloads including `ChunkedList`,
//!   `PagedMap` Mode 0 & Mode 1 B+Tree, `PagedSet`, `FlatSet`, `FlatMap`, `FlatList`, `Array`,
//!   `Newtype`, `Option`, `FixedOption`, all 3 `EnumRule` modes, `edit_gen`, spare bytes, plus
//!   negative corrupt-byte vectors with exact `(ErrorKind, error_code, offset)` parity).
//!
//! Run with `BLUBBER_UPDATE_VECTORS=1` to regenerate the JSON files deterministically, then run
//! normally to assert 0 drift between Rust and the committed verification vectors.

#![cfg(all(feature = "alloc", feature = "derive", feature = "pinocchio"))]
#![forbid(unsafe_code)]

use std::path::PathBuf;

use blubber::identity::identity_preimage_vec;
use blubber::{
    account, newtype, record, Account, Address, ChunkedList, Error, ErrorKind, FixedOption,
    FlatList, FlatMap, FlatSet, PagedMap, PagedSet, Str, CANONICAL_F32_NAN_BITS,
    CANONICAL_F64_NAN_BITS,
};
use blubber_core::envelope::{FLAG_CLOSED, FLAG_CPI_LOCK, TOMBSTONE_DISCRIMINATOR};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

// ============================================================================
// Helpers
// ============================================================================

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn addr(seed: u8) -> Address {
    let mut raw = [0u8; 32];
    for (i, b) in raw.iter_mut().enumerate() {
        *b = seed.wrapping_mul(31).wrapping_add(i as u8);
    }
    raw[0] = seed;
    Address::new_from_array(raw)
}

fn addr_b58(a: Address) -> String {
    a.to_string()
}

fn f32_json(v: f32) -> Value {
    if v.is_nan() {
        json!("NaN")
    } else if v.is_infinite() {
        json!(if v.is_sign_positive() {
            "Infinity"
        } else {
            "-Infinity"
        })
    } else if v == 0.0 && v.is_sign_negative() {
        json!("-0")
    } else {
        json!(v as f64)
    }
}

fn f64_json(v: f64) -> Value {
    if v.is_nan() {
        json!("NaN")
    } else if v.is_infinite() {
        json!(if v.is_sign_positive() {
            "Infinity"
        } else {
            "-Infinity"
        })
    } else if v == 0.0 && v.is_sign_negative() {
        json!("-0")
    } else {
        json!(v)
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn sync_or_verify_json(rel_path: &str, value: &Value) {
    let path = repo_root().join(rel_path);
    let rendered = format!(
        "{}\n",
        serde_json::to_string_pretty(value).expect("serialize JSON")
    );
    if std::env::var("BLUBBER_UPDATE_VECTORS").as_deref() == Ok("1") {
        std::fs::write(&path, &rendered).expect("write vector JSON");
        return;
    }
    let existing = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    assert_eq!(
        existing, rendered,
        "{rel_path} drifted from Rust blubber 0.6.0; run with BLUBBER_UPDATE_VECTORS=1 to regenerate"
    );
}

// ============================================================================
// Shared v0.6 Parity Schema Definitions (Covering ALL 14 WireDescriptor Tags)
// ============================================================================

#[newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct OrderId(u64);

#[newtype(repr = u64, epoch = 2, wire_name = "epoch_order_id")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct EpochOrderId(u64);

#[newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct MemberId(u16);

#[record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FixedLimits {
    enabled: bool,
    #[blubber(wire_name = "max_limit")]
    limit: u16,
}

#[record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DemoLimits {
    enabled: bool,
    limit: u16,
}

#[record]
struct VarRecord {
    name: Str,
    tags: FlatList<u32>,
}

#[record(fixed)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq)]
enum EqualSide {
    Bid(u32) = 0,
    #[blubber(wire_name = "sell_px")]
    Ask(f32) = 1,
}

#[record(fixed, padded)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaddedEvent {
    Empty = 0,
    Tick(u64) = 1,
    Dual(u16, u16) = 2,
    Fill { price: u64, maker: bool } = 3,
}

#[record]
#[repr(u8)]
enum VarStatus {
    Idle = 0,
    #[blubber(wire_name = "filled_total")]
    Filled(u64) = 1,
    Cancelled(u32, Str) = 2,
    Active {
        score: u64,
        #[blubber(wire_name = "note")]
        memo: Str,
    } = 3,
}

#[record]
#[repr(u8)]
enum DemoStatus {
    Idle = 0,
    Active { score: u64, memo: Str } = 1,
}

/// Pure-fixed account exercising all fixed WireDescriptor v2 tags.
#[account(namespace = "parity.v2.scalars", semantic_epoch = 0)]
struct ScalarsAcct {
    u8_v: u8,
    u16_v: u16,
    u32_v: u32,
    u64_v: u64,
    u128_v: u128,
    i8_v: i8,
    i16_v: i16,
    i32_v: i32,
    i64_v: i64,
    i128_v: i128,
    flag: bool,
    f32_v: f32,
    f64_v: f64,
    addr: Address,
    arr: [u16; 4],
    nested_arr: [[u16; 2]; 3],
    opt_fix: FixedOption<u32>,
    oid: OrderId,
    epoch_oid: EpochOrderId,
    limits: FixedLimits,
    side: EqualSide,
    event: PaddedEvent,
}

/// Single account exercising all 14 WireDescriptor v2 tags together.
#[account(namespace = "parity.v2.all_tags", semantic_epoch = 3)]
struct AllTagsAcct {
    u8_v: u8,
    i16_v: i16,
    flag: bool,
    addr: Address,
    arr: [u16; 4],
    oid: OrderId,
    f32_v: f32,
    f64_v: f64,
    opt_fix: FixedOption<u32>,
    limits: FixedLimits,
    side: EqualSide,
    event: PaddedEvent,
    text: Str,
    opt_var: Option<Str>,
    flat_u64: FlatList<u64>,
    flat_rec: FlatList<VarRecord>,
    chunked: ChunkedList<Str, 4>,
    flat_map: FlatMap<Address, u64>,
    flat_map_signed: FlatMap<i32, Str>,
    paged_addr: PagedMap<Address, u64, 256>,
    paged_str: PagedMap<Str, Str, 256>,
    flat_set: FlatSet<Address>,
    paged_set: PagedSet<Str, 256>,
    status: VarStatus,
}

/// Dedicated PagedMap / PagedSet account for Mode 0 & Mode 1 B+Tree parity.
#[account(namespace = "parity.v2.paged_stress", semantic_epoch = 1)]
struct PagedStressAcct {
    tag: u32,
    addr_map: PagedMap<Address, u64, 256>,
    str_map: PagedMap<Str, Str, 256>,
    str_set: PagedSet<Str, 256>,
}

/// Dedicated ChunkedList<Str, 4> account for multi-chunk & UTF-8 boundary parity.
#[account(namespace = "parity.v2.chunked", semantic_epoch = 0)]
struct ChunkedAcct {
    id: u32,
    log: ChunkedList<Str, 4>,
}

/// Wire name canonical vs renamed-in-Rust identity check.
#[account(namespace = "parity.v2.wire_name", semantic_epoch = 1)]
struct WireNameA {
    #[blubber(wire_name = "fee_schedule")]
    fees: [u16; 4],
    #[blubber(wire_name = "memo_txt")]
    note: Str,
}

#[account(namespace = "parity.v2.wire_name", semantic_epoch = 1)]
struct WireNameB {
    #[blubber(wire_name = "fee_schedule")]
    renamed_fees: [u16; 4],
    #[blubber(wire_name = "memo_txt")]
    renamed_note: Str,
}

/// Tag 4 (Address) vs Tag 12 ([u8; 32]) distinction.
#[account(namespace = "parity.v2.addr_vs_arr", semantic_epoch = 0)]
struct AddrIdentityAcct {
    x: Address,
}

#[account(namespace = "parity.v2.addr_vs_arr", semantic_epoch = 0)]
struct ArrIdentityAcct {
    x: [u8; 32],
}

/// Tag 1 (u64) vs Tag 10 (OrderId epoch=0) vs Tag 10 (EpochOrderId epoch=2) distinction.
#[account(namespace = "parity.v2.newtype_sep", semantic_epoch = 0)]
struct RawU64IdentityAcct {
    x: u64,
}

#[account(namespace = "parity.v2.newtype_sep", semantic_epoch = 0)]
struct OrderIdIdentityAcct {
    x: OrderId,
}

#[account(namespace = "parity.v2.newtype_sep", semantic_epoch = 0)]
struct EpochOrderIdIdentityAcct {
    x: EpochOrderId,
}

/// Explicit discriminator override.
#[account(
    namespace = "parity.v2.custom_disc",
    semantic_epoch = 1,
    discriminator = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]
)]
struct CustomDiscAcct {
    owner: Address,
    count: u64,
}

/// Exact structural mirror of `blubber-quickstart::Queue`.
#[account(namespace = "Queue", semantic_epoch = 0)]
struct QuickstartQueueMirror {
    authority: Address,
    values: FlatList<u64>,
}

/// Exact structural mirror of `blubber-demo::state::MyAccount`.
#[account(namespace = "MyAccount", semantic_epoch = 0)]
struct DemoMyAccountMirror {
    authority: Address,
    counter: u64,
    limits: DemoLimits,
    opt_code: FixedOption<u32>,
    records: FlatList<VarRecord>,
    log: ChunkedList<Str, 4>,
    balances: FlatMap<Address, u64>,
    labels: PagedMap<Str, Str, 256>,
    members: FlatSet<MemberId>,
    tags: PagedSet<Str, 256>,
    note: Str,
    memo: Option<Str>,
    status: DemoStatus,
}

// ============================================================================
// Identity v2 Vector Construction
// ============================================================================

fn identity_entry<A: Account>(name: &str, schema_key: &str, is_override: bool) -> Value {
    let desc_bytes = A::WIRE_DESCRIPTOR.encode_vec();
    let preimage = identity_preimage_vec(A::NAMESPACE, A::SEMANTIC_EPOCH, A::WIRE_DESCRIPTOR);
    let digest = Sha256::digest(&preimage);
    if !is_override {
        assert_eq!(
            &digest[..8],
            &A::DISCRIMINATOR,
            "const SHA-256 must match runtime sha2 crate for {name}"
        );
    }
    json!({
        "name": name,
        "schema_key": schema_key,
        "namespace": A::NAMESPACE,
        "epoch": A::SEMANTIC_EPOCH,
        "is_discriminator_override": is_override,
        "fixed_prefix_len": A::FIXED_PREFIX_LEN,
        "min_account_len": A::MIN_ACCOUNT_LEN,
        "descriptor_hex": hex_encode(&desc_bytes),
        "preimage_hex": hex_encode(&preimage),
        "derived_discriminator_hex": hex_encode(&digest[..8]),
        "discriminator_hex": hex_encode(&A::DISCRIMINATOR),
    })
}

fn build_identity_vectors() -> Value {
    // Sanity-check key identity invariants directly in Rust.
    assert_eq!(WireNameA::DISCRIMINATOR, WireNameB::DISCRIMINATOR);
    assert_ne!(
        AddrIdentityAcct::DISCRIMINATOR,
        ArrIdentityAcct::DISCRIMINATOR
    );
    assert_ne!(
        RawU64IdentityAcct::DISCRIMINATOR,
        OrderIdIdentityAcct::DISCRIMINATOR
    );
    assert_ne!(
        OrderIdIdentityAcct::DISCRIMINATOR,
        EpochOrderIdIdentityAcct::DISCRIMINATOR
    );
    assert_ne!(
        RawU64IdentityAcct::DISCRIMINATOR,
        EpochOrderIdIdentityAcct::DISCRIMINATOR
    );

    let vectors = vec![
        identity_entry::<ScalarsAcct>("scalars_all_fixed", "scalars", false),
        identity_entry::<AllTagsAcct>("all_14_tags_account", "all_14_tags", false),
        identity_entry::<PagedStressAcct>("paged_stress", "paged_stress", false),
        identity_entry::<ChunkedAcct>("chunked_list_str4", "chunked", false),
        identity_entry::<WireNameA>("wire_name_canonical", "wire_name_a", false),
        identity_entry::<WireNameB>("wire_name_renamed_rust", "wire_name_b", false),
        identity_entry::<AddrIdentityAcct>("addr_tag4", "addr_tag4", false),
        identity_entry::<ArrIdentityAcct>("arr_u8_32_tag12", "arr_u8_32_tag12", false),
        identity_entry::<RawU64IdentityAcct>("newtype_raw_u64", "newtype_raw_u64", false),
        identity_entry::<OrderIdIdentityAcct>("newtype_order_id", "newtype_order_id", false),
        identity_entry::<EpochOrderIdIdentityAcct>(
            "newtype_epoch_order_id",
            "newtype_epoch_order_id",
            false,
        ),
        identity_entry::<CustomDiscAcct>("custom_discriminator", "custom_disc", true),
        identity_entry::<QuickstartQueueMirror>("quickstart_queue", "quickstart_queue", false),
        identity_entry::<DemoMyAccountMirror>("demo_my_account", "demo_my_account", false),
    ];

    json!({
        "format_version": 2,
        "wire_version": 2,
        "vectors": vectors,
    })
}

// ============================================================================
// Codec v2 Vector Construction (Valid + Corrupt Negative Vectors)
// ============================================================================

fn error_kind_name(k: ErrorKind) -> &'static str {
    match k {
        ErrorKind::Truncated => "Truncated",
        ErrorKind::Discriminator => "Discriminator",
        ErrorKind::UsedLength => "UsedLength",
        ErrorKind::ArithmeticOverflow => "ArithmeticOverflow",
        ErrorKind::InvalidBoundary => "InvalidBoundary",
        ErrorKind::InvalidBool => "InvalidBool",
        ErrorKind::InvalidUtf8 => "InvalidUtf8",
        ErrorKind::InvalidTag => "InvalidTag",
        ErrorKind::UnsortedKeys => "UnsortedKeys",
        ErrorKind::DuplicateKey => "DuplicateKey",
        ErrorKind::IndexOutOfBounds => "IndexOutOfBounds",
        ErrorKind::MissingKey => "MissingKey",
        ErrorKind::MissingValue => "MissingValue",
        ErrorKind::Utf8Boundary => "Utf8Boundary",
        ErrorKind::Capacity => "Capacity",
        ErrorKind::Allocation => "Allocation",
        ErrorKind::DepthExceeded => "DepthExceeded",
        ErrorKind::WrongOwner => "WrongOwner",
        ErrorKind::NotWritable => "NotWritable",
        ErrorKind::BorrowConflict => "BorrowConflict",
        ErrorKind::GrowthLimit => "GrowthLimit",
        ErrorKind::RentShortfall => "RentShortfall",
        ErrorKind::Unauthorized => "Unauthorized",
        ErrorKind::InvalidPayer => "InvalidPayer",
        ErrorKind::DuplicateAccount => "DuplicateAccount",
        ErrorKind::AlreadyInitialized => "AlreadyInitialized",
        ErrorKind::Closed => "Closed",
        ErrorKind::InvalidSchema => "InvalidSchema",
        ErrorKind::WrongVariant => "WrongVariant",
        ErrorKind::InvalidFloat => "InvalidFloat",
        ErrorKind::InvalidPadding => "InvalidPadding",
        ErrorKind::DuplicateIndex => "DuplicateIndex",
        ErrorKind::UnsupportedVersion => "UnsupportedVersion",
        ErrorKind::InvalidFlags => "InvalidFlags",
        ErrorKind::CpiLocked => "CpiLocked",
        ErrorKind::PageCapacity => "PageCapacity",
        _ => panic!("unhandled ErrorKind: {k:?}"),
    }
}

fn valid_entry<A: Account>(
    name: &str,
    schema: &str,
    buf: &[u8],
    exact_reencode: bool,
    expected_json: Value,
) -> Value {
    let _ = A::open_verified(buf).unwrap_or_else(|e| panic!("valid vector {name} failed: {e}"));
    let used_len = u32::from_le_bytes(buf[8..12].try_into().unwrap());
    let edit_gen = u16::from_le_bytes(buf[14..16].try_into().unwrap());
    json!({
        "name": name,
        "schema": schema,
        "discriminator_hex": hex_encode(&A::DISCRIMINATOR),
        "used_len": used_len,
        "storage_len": buf.len(),
        "edit_gen": edit_gen,
        "exact_reencode": exact_reencode,
        "bytes_hex": hex_encode(buf),
        "expected_json": expected_json,
    })
}

fn invalid_entry<A: Account>(
    name: &str,
    schema: &str,
    bad: &[u8],
    expected_kind: ErrorKind,
) -> Value {
    let err = A::open_verified(bad)
        .err()
        .unwrap_or_else(|| panic!("invalid vector {name} unexpectedly passed open_verified"));
    let Error::Fault { kind, offset } = err else {
        panic!("expected Fault for {name}, got {err:?}");
    };
    assert_eq!(
        kind, expected_kind,
        "unexpected ErrorKind for {name}: got {kind:?}, expected {expected_kind:?}"
    );
    let code = err.custom_code().expect("fault custom code");
    let offset_json = if offset == Error::NO_OFFSET {
        Value::Null
    } else {
        json!(offset)
    };
    json!({
        "name": name,
        "schema": schema,
        "bytes_hex": hex_encode(bad),
        "error_kind": error_kind_name(kind),
        "error_code": code,
        "offset": offset_json,
    })
}

fn build_scalars_valid(
    f32_v: f32,
    f64_v: f64,
    opt_fix: FixedOption<u32>,
    side: EqualSide,
    event: PaddedEvent,
    edit_gen: u16,
    spare: usize,
) -> (Vec<u8>, Value) {
    let a = addr(7);
    let init = ScalarsAcctInit {
        u8_v: 0xab,
        u16_v: 0xcdef,
        u32_v: 0xdead_beef,
        u64_v: 0x0102_0304_0506_0708,
        u128_v: 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
        i8_v: -42,
        i16_v: -12_345,
        i32_v: -1_234_567_890,
        i64_v: -9_000_000_000_000_000_123,
        i128_v: -170_141_183_460_469_231_731_687_303_715_884_105_720,
        flag: true,
        f32_v,
        f64_v,
        addr: a,
        arr: [10, 200, 3000, 65535],
        nested_arr: [[1, 2], [3, 4], [5, 6]],
        opt_fix,
        oid: OrderId(99_999),
        epoch_oid: EpochOrderId(777_777),
        limits: FixedLimits {
            enabled: true,
            limit: 500,
        },
        side,
        event,
    };
    let len = ScalarsAcct::MIN_ACCOUNT_LEN as usize + spare;
    let mut buf = vec![0u8; len];
    let used = ScalarsAcct::init(&mut buf, init).unwrap() as usize;
    assert_eq!(used, ScalarsAcct::MIN_ACCOUNT_LEN as usize);
    buf[14..16].copy_from_slice(&edit_gen.to_le_bytes());

    let side_json = match side {
        EqualSide::Bid(v) => json!({ "__kind": "Bid", "value": v }),
        EqualSide::Ask(v) => json!({ "__kind": "Ask", "value": f32_json(v) }),
    };
    let event_json = match event {
        PaddedEvent::Empty => json!({ "__kind": "Empty" }),
        PaddedEvent::Tick(v) => json!({ "__kind": "Tick", "value": v.to_string() }),
        PaddedEvent::Dual(x, y) => json!({ "__kind": "Dual", "0": x, "1": y }),
        PaddedEvent::Fill { price, maker } => {
            json!({ "__kind": "Fill", "price": price.to_string(), "maker": maker })
        }
    };
    let expected = json!({
        "u8_v": 0xab,
        "u16_v": 0xcdef,
        "u32_v": 0xdead_beefu32,
        "u64_v": 0x0102_0304_0506_0708u64.to_string(),
        "u128_v": 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128.to_string(),
        "i8_v": -42,
        "i16_v": -12_345,
        "i32_v": -1_234_567_890,
        "i64_v": (-9_000_000_000_000_000_123i64).to_string(),
        "i128_v": (-170_141_183_460_469_231_731_687_303_715_884_105_720i128).to_string(),
        "flag": true,
        "f32_v": f32_json(f32_v),
        "f64_v": f64_json(f64_v),
        "addr": addr_b58(a),
        "arr": [10, 200, 3000, 65535],
        "nested_arr": [[1, 2], [3, 4], [5, 6]],
        "opt_fix": opt_fix.into_inner(),
        "oid": "99999",
        "epoch_oid": "777777",
        "limits": { "enabled": true, "limit": 500 },
        "side": side_json,
        "event": event_json,
    });
    (buf, expected)
}

fn build_all_tags_valid(status_in: VarStatusInit<'static>, use_mode0: bool) -> (Vec<u8>, Value) {
    let a1 = addr(1);
    let a2 = addr(2);
    let a3 = addr(3);
    let records = [
        VarRecordInit {
            name: "first",
            tags: &[10, 20],
        },
        VarRecordInit {
            name: "second 🦀",
            tags: &[],
        },
    ];
    let log_items = ["boot", "alpha", "🦀beta", "", "delta", "世界"];
    let fm = [(a1, 100u64), (a2, 200u64)];
    let fm_signed = [(-100i32, "neg"), (0i32, "zero"), (42i32, "pos")];
    let pm_addr = [(a1, 11u64), (a3, 33u64)];
    let pm_str = [("alpha", "one"), ("beta", "two 🦀")];
    let fs = [a1, a2, a3];
    let ps = ["a", "b", "c"];

    let (status, status_json) = match status_in {
        VarStatusInit::Idle => (VarStatusInit::Idle, json!({ "__kind": "Idle" })),
        VarStatusInit::Filled(v) => (
            VarStatusInit::Filled(v),
            json!({ "__kind": "Filled", "value": v.to_string() }),
        ),
        VarStatusInit::Cancelled(c, r) => (
            VarStatusInit::Cancelled(c, r),
            json!({ "__kind": "Cancelled", "0": c, "1": r }),
        ),
        VarStatusInit::Active { score, memo } => (
            VarStatusInit::Active { score, memo },
            json!({ "__kind": "Active", "score": score.to_string(), "memo": memo }),
        ),
    };

    let init = AllTagsAcctInit {
        u8_v: 7,
        i16_v: -321,
        flag: false,
        addr: a2,
        arr: [1, 2, 3, 4],
        oid: OrderId(42),
        f32_v: 1.5,
        f64_v: -0.0,
        opt_fix: FixedOption::some(777),
        limits: FixedLimits {
            enabled: false,
            limit: 99,
        },
        side: EqualSide::Ask(-3.25),
        event: PaddedEvent::Fill {
            price: 12_345,
            maker: true,
        },
        text: "hello Wire v2 🌍",
        opt_var: Some("optional memo"),
        flat_u64: &[1, 2, 9_999_999_999],
        flat_rec: &records,
        chunked: &log_items,
        flat_map: &fm,
        flat_map_signed: &fm_signed,
        paged_addr: if use_mode0 { &pm_addr } else { &[] },
        paged_str: if use_mode0 { &pm_str } else { &[] },
        flat_set: &fs,
        paged_set: if use_mode0 { &ps } else { &[] },
        status,
    };

    let mut buf = vec![0u8; 4096];
    let used = AllTagsAcct::init(&mut buf, init).unwrap() as usize;
    buf.truncate(used + 32); // include 32 B spare capacity

    let expected = json!({
        "u8_v": 7,
        "i16_v": -321,
        "flag": false,
        "addr": addr_b58(a2),
        "arr": [1, 2, 3, 4],
        "oid": "42",
        "f32_v": 1.5,
        "f64_v": "-0",
        "opt_fix": 777,
        "limits": { "enabled": false, "limit": 99 },
        "side": { "__kind": "Ask", "value": -3.25 },
        "event": { "__kind": "Fill", "price": "12345", "maker": true },
        "text": "hello Wire v2 🌍",
        "opt_var": "optional memo",
        "flat_u64": ["1", "2", "9999999999"],
        "flat_rec": [
            { "name": "first", "tags": [10, 20] },
            { "name": "second 🦀", "tags": [] }
        ],
        "chunked": ["boot", "alpha", "🦀beta", "", "delta", "世界"],
        "flat_map": [[addr_b58(a1), "100"], [addr_b58(a2), "200"]],
        "flat_map_signed": [[-100, "neg"], [0, "zero"], [42, "pos"]],
        "paged_addr": if use_mode0 { json!([[addr_b58(a1), "11"], [addr_b58(a3), "33"]]) } else { json!([]) },
        "paged_str": if use_mode0 { json!([["alpha", "one"], ["beta", "two 🦀"]]) } else { json!([]) },
        "flat_set": [addr_b58(a1), addr_b58(a2), addr_b58(a3)],
        "paged_set": if use_mode0 { json!(["a", "b", "c"]) } else { json!([]) },
        "status": status_json,
    });
    (buf, expected)
}

fn build_paged_mode1_valid() -> (Vec<u8>, Value) {
    let mut buf = vec![0u8; 16_384];
    let _used = PagedStressAcct::init(
        &mut buf,
        PagedStressAcctInit {
            tag: 2026,
            addr_map: &[],
            str_map: &[],
            str_set: &[],
        },
    )
    .unwrap();

    // Insert enough entries into each PagedMap/PagedSet (P=256) to force Mode 1 multi-page B+Trees!
    let mut addr_entries: Vec<(Address, u64)> =
        (1u8..=18).map(|i| (addr(i), i as u64 * 1000)).collect();
    let mut str_entries: Vec<(String, String)> = (0..22)
        .map(|i| (format!("key-{i:02}"), format!("val-{i:02}-payload")))
        .collect();
    let mut set_entries: Vec<String> = (0..32).map(|i| format!("tag-item-{i:02}")).collect();

    // Edit 1: populate addr_map (edit_gen -> 1)
    PagedStressAcct::edit(&mut buf, |mut acct| {
        let mut m = acct.addr_map();
        for &(k, v) in &addr_entries {
            m.upsert(k, v)?;
        }
        Ok(())
    })
    .unwrap();

    // Edit 2: populate str_map (edit_gen -> 2)
    PagedStressAcct::edit(&mut buf, |mut acct| {
        let mut m = acct.str_map();
        for (k, v) in &str_entries {
            m.upsert(k.as_str(), v.as_str())?;
        }
        Ok(())
    })
    .unwrap();

    // Edit 3: populate str_set (edit_gen -> 3)
    PagedStressAcct::edit(&mut buf, |mut acct| {
        let mut s = acct.str_set();
        for k in &set_entries {
            s.insert(k.as_str())?;
        }
        Ok(())
    })
    .unwrap();

    let used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    buf.truncate(used + 64);

    // Verify all 3 collections genuinely promoted to Mode 1 (height >= 1)!
    let view = PagedStressAcct::open_verified(&buf).unwrap();
    assert_eq!(
        view.addr_map().unwrap().len().unwrap(),
        addr_entries.len() as u32
    );
    assert_eq!(
        view.str_map().unwrap().len().unwrap(),
        str_entries.len() as u32
    );
    assert_eq!(
        view.str_set().unwrap().len().unwrap(),
        set_entries.len() as u32
    );

    // Confirm Mode 1 header byte (height >= 1) in each variable field span.
    let var_base = 16 + PagedStressAcct::FIXED_PREFIX_LEN; // 20
    let dir_end = var_base + 2 * 4; // 3 var fields => 2 u32 end offsets
    let end0 = u32::from_le_bytes(buf[var_base..var_base + 4].try_into().unwrap()) as usize;
    let end1 = u32::from_le_bytes(buf[var_base + 4..var_base + 8].try_into().unwrap()) as usize;
    assert!(buf[dir_end] >= 1, "addr_map must be Mode 1 B+Tree");
    assert!(buf[dir_end + end0] >= 1, "str_map must be Mode 1 B+Tree");
    assert!(buf[dir_end + end1] >= 1, "str_set must be Mode 1 B+Tree");

    // Sort expected entries in canonical wire key order.
    addr_entries.sort_by(|a, b| a.0.as_ref().cmp(b.0.as_ref()));
    str_entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    set_entries.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));

    let expected = json!({
        "tag": 2026,
        "addr_map": addr_entries.iter().map(|(k, v)| json!([addr_b58(*k), v.to_string()])).collect::<Vec<_>>(),
        "str_map": str_entries.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
        "str_set": set_entries,
    });
    (buf, expected)
}

fn build_codec_vectors() -> Value {
    let mut valid = Vec::new();
    let mut invalid = Vec::new();

    // --- Valid Vectors ---

    // 1. Pure fixed scalars (normal values + PaddedEvent::Fill + EqualSide::Bid + edit_gen=0x1234)
    let (scalars_normal, scalars_normal_json) = build_scalars_valid(
        -3.5,
        123456.789,
        FixedOption::some(42),
        EqualSide::Bid(9001),
        PaddedEvent::Fill {
            price: 55_000,
            maker: false,
        },
        0x1234,
        16,
    );
    valid.push(valid_entry::<ScalarsAcct>(
        "scalars_normal_and_edit_gen",
        "scalars",
        &scalars_normal,
        true,
        scalars_normal_json,
    ));

    // 2. Pure fixed scalars with special floats (canonical NaN, -Inf, +Inf, -0, FixedOption::none, PaddedEvent::Empty)
    let (scalars_special, scalars_special_json) = build_scalars_valid(
        f32::from_bits(CANONICAL_F32_NAN_BITS),
        f64::NEG_INFINITY,
        FixedOption::none(),
        EqualSide::Ask(f32::INFINITY),
        PaddedEvent::Empty,
        0xffff,
        0,
    );
    valid.push(valid_entry::<ScalarsAcct>(
        "scalars_nan_inf_none_empty",
        "scalars",
        &scalars_special,
        true,
        scalars_special_json,
    ));

    // 3. Scalars with PaddedEvent::Tick and PaddedEvent::Dual
    let (scalars_dual, scalars_dual_json) = build_scalars_valid(
        -0.0,
        f64::from_bits(CANONICAL_F64_NAN_BITS),
        FixedOption::some(0),
        EqualSide::Bid(0),
        PaddedEvent::Dual(12, 34),
        1,
        0,
    );
    valid.push(valid_entry::<ScalarsAcct>(
        "scalars_neg_zero_f64_nan_dual",
        "scalars",
        &scalars_dual,
        true,
        scalars_dual_json,
    ));

    // 4. All 14 tags together (Mode 0 PagedMap/PagedSet + VarStatus::Active)
    let (all14_active, all14_active_json) = build_all_tags_valid(
        VarStatusInit::Active {
            score: 888,
            memo: "live 🚀",
        },
        true,
    );
    valid.push(valid_entry::<AllTagsAcct>(
        "all_14_tags_mode0_active",
        "all_14_tags",
        &all14_active,
        true,
        all14_active_json,
    ));

    // 5. All 14 tags with VarStatus::Cancelled (multi-tuple) & empty PagedMap/PagedSet
    let (all14_cancelled, all14_cancelled_json) =
        build_all_tags_valid(VarStatusInit::Cancelled(404, "expired"), false);
    valid.push(valid_entry::<AllTagsAcct>(
        "all_14_tags_empty_paged_cancelled",
        "all_14_tags",
        &all14_cancelled,
        true,
        all14_cancelled_json,
    ));

    // 6. All 14 tags with VarStatus::Filled (single-tuple with wire_name)
    let (all14_filled, all14_filled_json) =
        build_all_tags_valid(VarStatusInit::Filled(99999), true);
    valid.push(valid_entry::<AllTagsAcct>(
        "all_14_tags_filled",
        "all_14_tags",
        &all14_filled,
        true,
        all14_filled_json,
    ));

    // 7. All 14 tags with VarStatus::Idle (unit)
    let (all14_idle, all14_idle_json) = build_all_tags_valid(VarStatusInit::Idle, true);
    valid.push(valid_entry::<AllTagsAcct>(
        "all_14_tags_idle",
        "all_14_tags",
        &all14_idle,
        true,
        all14_idle_json,
    ));

    // 8. PagedStressAcct Mode 0 (inline root)
    let a1 = addr(10);
    let a2 = addr(20);
    let mut paged_mode0 = vec![0u8; 1024];
    let pm0_used = PagedStressAcct::init(
        &mut paged_mode0,
        PagedStressAcctInit {
            tag: 7,
            addr_map: &[(a1, 50), (a2, 60)],
            str_map: &[("a", "one"), ("b", "two")],
            str_set: &["alpha", "beta", "gamma"],
        },
    )
    .unwrap() as usize;
    paged_mode0.truncate(pm0_used);
    valid.push(valid_entry::<PagedStressAcct>(
        "paged_stress_mode0",
        "paged_stress",
        &paged_mode0,
        true,
        json!({
            "tag": 7,
            "addr_map": [[addr_b58(a1), "50"], [addr_b58(a2), "60"]],
            "str_map": [["a", "one"], ["b", "two"]],
            "str_set": ["alpha", "beta", "gamma"],
        }),
    ));

    // 9. PagedStressAcct Mode 1 (multi-page B+Trees built via Rust incremental upserts)
    let (paged_mode1, paged_mode1_json) = build_paged_mode1_valid();
    valid.push(valid_entry::<PagedStressAcct>(
        "paged_stress_mode1_btree",
        "paged_stress",
        &paged_mode1,
        false, // online upsert split layout differs from bulk-packed layout; decode/view/re-encode idempotency checked!
        paged_mode1_json,
    ));

    // 10. ChunkedList<Str, 4> empty
    let mut chunk_empty = vec![0u8; 64];
    let ce_used =
        ChunkedAcct::init(&mut chunk_empty, ChunkedAcctInit { id: 0, log: &[] }).unwrap() as usize;
    chunk_empty.truncate(ce_used);
    valid.push(valid_entry::<ChunkedAcct>(
        "chunked_empty",
        "chunked",
        &chunk_empty,
        true,
        json!({ "id": 0, "log": [] }),
    ));

    // 11. ChunkedList<Str, 4> multi-chunk (10 items -> 3 chunks: 4 + 4 + 2)
    let chunk_items = [
        "c0-a",
        "c0-🦀",
        "",
        "c0-d",
        "c1-世界",
        "c1-f",
        "c1-g",
        "c1-h",
        "c2-i",
        "c2-final",
    ];
    let mut chunk_multi = vec![0u8; 512];
    let cm_used = ChunkedAcct::init(
        &mut chunk_multi,
        ChunkedAcctInit {
            id: 99,
            log: &chunk_items,
        },
    )
    .unwrap() as usize;
    chunk_multi.truncate(cm_used);
    valid.push(valid_entry::<ChunkedAcct>(
        "chunked_multi_3_chunks",
        "chunked",
        &chunk_multi,
        true,
        json!({ "id": 99, "log": chunk_items }),
    ));

    // 12. WireNameA (renamed wire fields)
    let mut wn_buf = vec![0u8; 128];
    let wn_used = WireNameA::init(
        &mut wn_buf,
        WireNameAInit {
            fees: [5, 10, 25, 100],
            note: "wire-name parity",
        },
    )
    .unwrap() as usize;
    wn_buf.truncate(wn_used);
    valid.push(valid_entry::<WireNameA>(
        "wire_name_account",
        "wire_name_a",
        &wn_buf,
        true,
        json!({ "fees": [5, 10, 25, 100], "note": "wire-name parity" }),
    ));

    // 13. Custom discriminator override
    let mut cd_buf = vec![0u8; 64];
    let cd_used = CustomDiscAcct::init(
        &mut cd_buf,
        CustomDiscAcctInit {
            owner: a1,
            count: 777,
        },
    )
    .unwrap() as usize;
    cd_buf.truncate(cd_used);
    valid.push(valid_entry::<CustomDiscAcct>(
        "custom_discriminator_account",
        "custom_disc",
        &cd_buf,
        true,
        json!({ "owner": addr_b58(a1), "count": "777" }),
    ));

    // --- Negative (Corrupt-Byte) Vectors ---

    // Envelope v2 faults
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_truncated_15b",
        "scalars",
        &scalars_normal[..15],
        ErrorKind::Truncated,
    ));

    let mut bad = scalars_normal.clone();
    bad[..8].copy_from_slice(&TOMBSTONE_DISCRIMINATOR);
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_tombstone_disc",
        "scalars",
        &bad,
        ErrorKind::Closed,
    ));

    let mut bad = scalars_normal.clone();
    bad[0] ^= 0x01;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_wrong_discriminator",
        "scalars",
        &bad,
        ErrorKind::Discriminator,
    ));

    let mut bad = scalars_normal.clone();
    bad[12] = 1;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_bad_version_v1",
        "scalars",
        &bad,
        ErrorKind::UnsupportedVersion,
    ));

    let mut bad = scalars_normal.clone();
    bad[12] = 3;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_bad_version_v3",
        "scalars",
        &bad,
        ErrorKind::UnsupportedVersion,
    ));

    let mut bad = scalars_normal.clone();
    bad[13] = 0x04;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_reserved_flags",
        "scalars",
        &bad,
        ErrorKind::InvalidFlags,
    ));

    let mut bad = scalars_normal.clone();
    bad[13] = FLAG_CLOSED;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_flag_closed",
        "scalars",
        &bad,
        ErrorKind::Closed,
    ));

    let mut bad = scalars_normal.clone();
    bad[13] = FLAG_CLOSED | FLAG_CPI_LOCK;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_flag_closed_precedes_cpi_lock",
        "scalars",
        &bad,
        ErrorKind::Closed,
    ));

    let mut bad = scalars_normal.clone();
    bad[13] = FLAG_CPI_LOCK;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_flag_cpi_lock",
        "scalars",
        &bad,
        ErrorKind::CpiLocked,
    ));

    let mut bad = scalars_normal.clone();
    bad[8..12].copy_from_slice(&(ScalarsAcct::MIN_ACCOUNT_LEN - 1).to_le_bytes());
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_used_len_under_min",
        "scalars",
        &bad,
        ErrorKind::UsedLength,
    ));

    let mut bad = scalars_normal.clone();
    let over_storage = (bad.len() as u32) + 1;
    bad[8..12].copy_from_slice(&over_storage.to_le_bytes());
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_used_len_gt_storage",
        "scalars",
        &bad,
        ErrorKind::UsedLength,
    ));

    let mut bad = scalars_normal.clone();
    bad[8..12].copy_from_slice(&(ScalarsAcct::MIN_ACCOUNT_LEN + 1).to_le_bytes());
    invalid.push(invalid_entry::<ScalarsAcct>(
        "env_fixed_used_len_mismatch",
        "scalars",
        &bad,
        ErrorKind::UsedLength,
    ));

    // Scalar & fixed-layout faults inside ScalarsAcct
    // Fixed offsets inside ScalarsAcct payload (after 16 B envelope):
    // u8(1)+u16(2)+u32(4)+u64(8)+u128(16) = 31; i8..i128 = 31 => 62
    // flag @ 16+62 = 78
    // f32_v @ 79..83
    // f64_v @ 83..91
    // addr @ 91..123
    // arr @ 123..131
    // nested_arr @ 131..143
    // opt_fix @ 143..148
    // oid @ 148..156
    // epoch_oid @ 156..164
    // limits @ 164..167 (bool @ 164)
    // side @ 167..172 (tag @ 167)
    // event @ 172..182 (tag @ 172, payload 9 B)
    let mut bad = scalars_normal.clone();
    bad[78] = 2;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "scalars_invalid_bool",
        "scalars",
        &bad,
        ErrorKind::InvalidBool,
    ));

    let mut bad = scalars_normal.clone();
    bad[79..83].copy_from_slice(&0x7fc0_0001u32.to_le_bytes());
    invalid.push(invalid_entry::<ScalarsAcct>(
        "scalars_noncanonical_f32_nan",
        "scalars",
        &bad,
        ErrorKind::InvalidFloat,
    ));

    let mut bad = scalars_normal.clone();
    bad[79..83].copy_from_slice(&0xffc0_0000u32.to_le_bytes());
    invalid.push(invalid_entry::<ScalarsAcct>(
        "scalars_negative_f32_nan",
        "scalars",
        &bad,
        ErrorKind::InvalidFloat,
    ));

    let mut bad = scalars_normal.clone();
    bad[83..91].copy_from_slice(&0x7ff8_0000_0000_0001u64.to_le_bytes());
    invalid.push(invalid_entry::<ScalarsAcct>(
        "scalars_noncanonical_f64_nan",
        "scalars",
        &bad,
        ErrorKind::InvalidFloat,
    ));

    let mut bad = scalars_normal.clone();
    bad[83..91].copy_from_slice(&0xfff8_0000_0000_0000u64.to_le_bytes());
    invalid.push(invalid_entry::<ScalarsAcct>(
        "scalars_negative_f64_nan",
        "scalars",
        &bad,
        ErrorKind::InvalidFloat,
    ));

    let mut bad = scalars_special.clone();
    // opt_fix is FixedOption::none() at 143..148; corrupt padding byte 146
    bad[146] = 0x55;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "fixed_option_nonzero_padding",
        "scalars",
        &bad,
        ErrorKind::InvalidPadding,
    ));

    let mut bad = scalars_special.clone();
    bad[143] = 2;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "fixed_option_invalid_tag",
        "scalars",
        &bad,
        ErrorKind::InvalidTag,
    ));

    let mut bad = scalars_normal.clone();
    bad[167] = 5;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "equal_enum_invalid_tag",
        "scalars",
        &bad,
        ErrorKind::InvalidTag,
    ));

    let mut bad = scalars_special.clone();
    // event is PaddedEvent::Empty at 172..182; corrupt padding byte 175
    bad[175] = 0xaa;
    invalid.push(invalid_entry::<ScalarsAcct>(
        "padded_enum_nonzero_padding",
        "scalars",
        &bad,
        ErrorKind::InvalidPadding,
    ));

    // UTF-8 faults in WireNameA (16 B env + 8 B fees => note starts at 24)
    let mut bad = wn_buf.clone();
    bad[24] = 0xff;
    invalid.push(invalid_entry::<WireNameA>(
        "str_invalid_utf8_lead",
        "wire_name_a",
        &bad,
        ErrorKind::InvalidUtf8,
    ));

    let mut bad = wn_buf.clone();
    bad[26..29].copy_from_slice(&[0xed, 0xa0, 0x80]); // UTF-16 surrogate
    invalid.push(invalid_entry::<WireNameA>(
        "str_invalid_utf8_surrogate",
        "wire_name_a",
        &bad,
        ErrorKind::InvalidUtf8,
    ));

    let mut bad = wn_buf.clone();
    bad[25..27].copy_from_slice(&[0xc0, 0xaf]); // overlong encoding
    invalid.push(invalid_entry::<WireNameA>(
        "str_invalid_utf8_overlong",
        "wire_name_a",
        &bad,
        ErrorKind::InvalidUtf8,
    ));

    // ChunkedList<Str, 4> faults (id: u32 at 16..20, log starts at 20)
    // In chunk_multi: 10 items, 3 chunks => outer header: [count=10][cc=3][cum0=4, end0][cum1=8, end1] = 24 B => chunks start at 44.
    let mut bad = chunk_multi.clone();
    // Flip wide bit on narrow chunk 0 header at 44..46
    bad[45] |= 0x80;
    invalid.push(invalid_entry::<ChunkedAcct>(
        "chunked_bad_wide_flag",
        "chunked",
        &bad,
        ErrorKind::InvalidBoundary,
    ));

    // ChunkedList invalid UTF-8 byte inside chunk 0 payload (offset 44 = chunk 0 hdr,
    // n=4 narrow => dir = 2 + 3*2 = 8 => payload starts at 52; "c0-a" is 4 B => corrupt byte 54)
    let mut bad = chunk_multi.clone();
    bad[54] = 0xff;
    invalid.push(invalid_entry::<ChunkedAcct>(
        "chunked_invalid_utf8",
        "chunked",
        &bad,
        ErrorKind::InvalidUtf8,
    ));

    // FlatMap & FlatSet unsorted / duplicate keys inside AllTagsAcct
    // Locate each variable field span in all14_active:
    let var_dir_start = 16 + AllTagsAcct::FIXED_PREFIX_LEN;
    let num_var = 12usize; // text, opt_var, flat_u64, flat_rec, chunked, flat_map, flat_map_signed, paged_addr, paged_str, flat_set, paged_set, status
    let payload_start = var_dir_start + (num_var - 1) * 4;
    let used_all14 = u32::from_le_bytes(all14_active[8..12].try_into().unwrap()) as usize;
    let var_span = |idx: usize| -> (usize, usize) {
        let start = if idx == 0 {
            0
        } else {
            u32::from_le_bytes(
                all14_active[var_dir_start + (idx - 1) * 4..var_dir_start + idx * 4]
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        let end = if idx + 1 == num_var {
            used_all14 - payload_start
        } else {
            u32::from_le_bytes(
                all14_active[var_dir_start + idx * 4..var_dir_start + (idx + 1) * 4]
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        (payload_start + start, payload_start + end)
    };

    // Option<Str> invalid tag (idx 1)
    let (opt_s, _) = var_span(1);
    let mut bad = all14_active.clone();
    bad[opt_s] = 2;
    invalid.push(invalid_entry::<AllTagsAcct>(
        "option_invalid_tag",
        "all_14_tags",
        &bad,
        ErrorKind::InvalidTag,
    ));

    // VarStatus invalid tag (idx 11)
    let (st_s, _) = var_span(11);
    let mut bad = all14_active.clone();
    bad[st_s] = 99;
    invalid.push(invalid_entry::<AllTagsAcct>(
        "var_enum_invalid_tag",
        "all_14_tags",
        &bad,
        ErrorKind::InvalidTag,
    ));

    // FlatMap<Address, u64> unsorted & duplicate keys (idx 5: count=2, entry stride = 32+8 = 40)
    let (fm_s, _) = var_span(5);
    let mut bad = all14_active.clone();
    let e0 = bad[fm_s + 4..fm_s + 44].to_vec();
    let e1 = bad[fm_s + 44..fm_s + 84].to_vec();
    bad[fm_s + 4..fm_s + 44].copy_from_slice(&e1);
    bad[fm_s + 44..fm_s + 84].copy_from_slice(&e0);
    invalid.push(invalid_entry::<AllTagsAcct>(
        "flat_map_unsorted_keys",
        "all_14_tags",
        &bad,
        ErrorKind::UnsortedKeys,
    ));

    let mut bad = all14_active.clone();
    let k0 = bad[fm_s + 4..fm_s + 36].to_vec();
    bad[fm_s + 44..fm_s + 76].copy_from_slice(&k0);
    invalid.push(invalid_entry::<AllTagsAcct>(
        "flat_map_duplicate_keys",
        "all_14_tags",
        &bad,
        ErrorKind::DuplicateKey,
    ));

    // FlatSet<Address> unsorted & duplicate keys (idx 9: count=3, key stride = 32)
    let (fs_s, _) = var_span(9);
    let mut bad = all14_active.clone();
    let s0 = bad[fs_s + 4..fs_s + 36].to_vec();
    let s1 = bad[fs_s + 36..fs_s + 68].to_vec();
    bad[fs_s + 4..fs_s + 36].copy_from_slice(&s1);
    bad[fs_s + 36..fs_s + 68].copy_from_slice(&s0);
    invalid.push(invalid_entry::<AllTagsAcct>(
        "flat_set_unsorted_keys",
        "all_14_tags",
        &bad,
        ErrorKind::UnsortedKeys,
    ));

    let mut bad = all14_active.clone();
    let s0 = bad[fs_s + 4..fs_s + 36].to_vec();
    bad[fs_s + 36..fs_s + 68].copy_from_slice(&s0);
    invalid.push(invalid_entry::<AllTagsAcct>(
        "flat_set_duplicate_keys",
        "all_14_tags",
        &bad,
        ErrorKind::DuplicateKey,
    ));

    // PagedMap Mode 0 faults inside paged_mode0 (var_dir @ 20..28, payload @ 28)
    let pm0_addr_s = 28usize;
    let mut bad = paged_mode0.clone();
    bad[pm0_addr_s + 1] = 1; // reserved flags byte
    invalid.push(invalid_entry::<PagedStressAcct>(
        "paged_mode0_invalid_flags",
        "paged_stress",
        &bad,
        ErrorKind::InvalidFlags,
    ));

    // Swap slots 0 and 1 keys in Mode 0 inline addr_map (2 entries: payloads contiguous at 4 + 12 = 16)
    let mut bad = paged_mode0.clone();
    let off0 = u16::from_le_bytes(bad[pm0_addr_s + 4..pm0_addr_s + 6].try_into().unwrap()) as usize;
    let off1 =
        u16::from_le_bytes(bad[pm0_addr_s + 10..pm0_addr_s + 12].try_into().unwrap()) as usize;
    let k0 = bad[pm0_addr_s + off0..pm0_addr_s + off0 + 32].to_vec();
    let k1 = bad[pm0_addr_s + off1..pm0_addr_s + off1 + 32].to_vec();
    bad[pm0_addr_s + off0..pm0_addr_s + off0 + 32].copy_from_slice(&k1);
    bad[pm0_addr_s + off1..pm0_addr_s + off1 + 32].copy_from_slice(&k0);
    invalid.push(invalid_entry::<PagedStressAcct>(
        "paged_mode0_unsorted_keys",
        "paged_stress",
        &bad,
        ErrorKind::UnsortedKeys,
    ));

    let mut bad = paged_mode0.clone();
    let k0 = bad[pm0_addr_s + off0..pm0_addr_s + off0 + 32].to_vec();
    bad[pm0_addr_s + off1..pm0_addr_s + off1 + 32].copy_from_slice(&k0);
    invalid.push(invalid_entry::<PagedStressAcct>(
        "paged_mode0_duplicate_keys",
        "paged_stress",
        &bad,
        ErrorKind::DuplicateKey,
    ));

    // PagedMap Mode 1 faults inside paged_mode1 (addr_map starts at byte 28)
    let pm1_addr_s = 28usize;
    let mut bad = paged_mode1.clone();
    // Corrupt page_count at pm1_addr_s + 8..12 (increment by 1 -> length mismatch at offset 8)
    let pc = u32::from_le_bytes(bad[pm1_addr_s + 8..pm1_addr_s + 12].try_into().unwrap());
    bad[pm1_addr_s + 8..pm1_addr_s + 12].copy_from_slice(&(pc + 1).to_le_bytes());
    invalid.push(invalid_entry::<PagedStressAcct>(
        "paged_mode1_bad_page_count",
        "paged_stress",
        &bad,
        ErrorKind::InvalidBoundary,
    ));

    let mut bad = paged_mode1.clone();
    // Corrupt root_page >= page_count at pm1_addr_s + 12..16 -> InvalidBoundary at offset 8
    bad[pm1_addr_s + 12..pm1_addr_s + 16].copy_from_slice(&pc.to_le_bytes());
    invalid.push(invalid_entry::<PagedStressAcct>(
        "paged_mode1_root_oob",
        "paged_stress",
        &bad,
        ErrorKind::InvalidBoundary,
    ));

    let mut bad = paged_mode1.clone();
    // Corrupt root page kind byte (page at root_id)
    let root_id =
        u32::from_le_bytes(bad[pm1_addr_s + 12..pm1_addr_s + 16].try_into().unwrap()) as usize;
    let root_pb = pm1_addr_s + 16 + root_id * 256;
    bad[root_pb] = 9; // invalid page kind
    invalid.push(invalid_entry::<PagedStressAcct>(
        "paged_mode1_bad_page_kind",
        "paged_stress",
        &bad,
        ErrorKind::InvalidTag,
    ));

    // Swap two adjacent keys inside leftmost leaf page of Mode 1 addr_map -> UnsortedKeys
    let mut bad = paged_mode1.clone();
    let leftmost_leaf =
        u32::from_le_bytes(bad[root_pb + 4..root_pb + 8].try_into().unwrap()) as usize;
    let leaf_pb = pm1_addr_s + 16 + leftmost_leaf * 256;
    assert_eq!(bad[leaf_pb], 3, "expected leaf page");
    let leaf_off0 =
        u16::from_le_bytes(bad[leaf_pb + 12..leaf_pb + 14].try_into().unwrap()) as usize;
    let leaf_off1 =
        u16::from_le_bytes(bad[leaf_pb + 18..leaf_pb + 20].try_into().unwrap()) as usize;
    let lk0 = bad[leaf_pb + leaf_off0..leaf_pb + leaf_off0 + 32].to_vec();
    let lk1 = bad[leaf_pb + leaf_off1..leaf_pb + leaf_off1 + 32].to_vec();
    bad[leaf_pb + leaf_off0..leaf_pb + leaf_off0 + 32].copy_from_slice(&lk1);
    bad[leaf_pb + leaf_off1..leaf_pb + leaf_off1 + 32].copy_from_slice(&lk0);
    invalid.push(invalid_entry::<PagedStressAcct>(
        "paged_mode1_unsorted_leaf_keys",
        "paged_stress",
        &bad,
        ErrorKind::UnsortedKeys,
    ));

    json!({
        "format_version": 2,
        "wire_version": 2,
        "valid": valid,
        "invalid": invalid,
    })
}

// ============================================================================
// Tests
// ============================================================================

#[test]
fn identity_v2_vectors_match_rust() {
    let doc = build_identity_vectors();
    let count = doc["vectors"].as_array().unwrap().len();
    assert!(count >= 14, "expected >= 14 identity vectors, got {count}");
    sync_or_verify_json("verification/identity-vectors.json", &doc);
}

#[test]
fn codec_v2_vectors_match_rust() {
    let doc = build_codec_vectors();
    let valid_count = doc["valid"].as_array().unwrap().len();
    let invalid_count = doc["invalid"].as_array().unwrap().len();
    assert!(
        valid_count >= 13,
        "expected >= 13 valid codec vectors, got {valid_count}"
    );
    assert!(
        invalid_count >= 30,
        "expected >= 30 invalid codec vectors, got {invalid_count}"
    );
    sync_or_verify_json("verification/codec-vectors.json", &doc);
}
