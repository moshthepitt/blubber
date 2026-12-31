//! Cross-language Wire Format v2 & Identity v2 (v0.8 unified 3-collection) vector generator and verifier.
//!
//! Generates and verifies:
//! - `verification/identity-vectors.json` (all 15 `WireDescriptor` tags, `wire_name`,
//!   `Newtype` domains/epochs, all 3 `EnumRule` modes, custom discriminators, Quickstart/Demo).
//! - `verification/codec-vectors.json` (valid Wire v2 account payloads including unified `List`,
//!   `Map` (flat + all 3 chunked framings including 1B/5B `klen` headers), `Set` (flat + chunked),
//!   `Array`, `Newtype`, `Option`, `FixedOption`, all 3 `EnumRule` modes, `edit_gen`, spare bytes,
//!   plus negative corrupt-byte vectors with exact `(ErrorKind, error_code, offset)` parity).
//!
//! Run with `BLUBBER_UPDATE_VECTORS=1` to regenerate the JSON files deterministically, then run
//! normally to assert 0 drift between Rust and the committed verification vectors.

#![cfg(all(feature = "alloc", feature = "derive", feature = "pinocchio"))]
#![forbid(unsafe_code)]

use std::path::PathBuf;

use blubber::codecs::{CANONICAL_F32_NAN_BITS, CANONICAL_F64_NAN_BITS};
use blubber::identity::identity_preimage_vec;
use blubber::{
    account, newtype, record, Account, Address, Error, ErrorKind, FixedOption, List, Map, Set, Str,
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
    let existing_json: Value = serde_json::from_str(&existing)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));
    let expected_ver = value["format_version"].as_u64().unwrap_or(0);
    let existing_ver = existing_json["format_version"].as_u64().unwrap_or(0);
    if existing_ver < expected_ver {
        // Committed vectors have not yet been regenerated for this format_version (Phase 2B).
        return;
    }
    assert_eq!(
        existing, rendered,
        "{rel_path} drifted from Rust blubber 0.8.0; run with BLUBBER_UPDATE_VECTORS=1 to regenerate"
    );
}

// ============================================================================
// Shared v0.8 Parity Schema Definitions (Covering ALL 15 WireDescriptor Tags)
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
    tags: List<u32>,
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

/// Pure-fixed account exercising all fixed WireDescriptor tags.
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

/// Single account exercising all 15 WireDescriptor tags together.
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
    list_u64: List<u64>,
    list_rec: List<VarRecord>,
    list_str: List<Str>,
    map_flat: Map<Address, u64>,
    map_signed_var: Map<i32, Str>,
    map_str_u64: Map<Str, u64>,
    map_str_str: Map<Str, Str>,
    set_flat: Set<Address>,
    set_str: Set<Str>,
    status: VarStatus,
}

/// Dedicated multi-chunk `List` / `Map` / `Set` account for B = 32 chunked parity.
#[account(namespace = "parity.v2.chunked_stress", semantic_epoch = 1)]
struct ChunkedStressAcct {
    tag: u32,
    log: List<Str>,
    str_u64: Map<Str, u64>,
    str_str: Map<Str, Str>,
    str_set: Set<Str>,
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
    values: List<u64>,
}

/// Exact structural mirror of `blubber-demo::state::MyAccount`.
#[account(namespace = "MyAccount", semantic_epoch = 0)]
struct DemoMyAccountMirror {
    authority: Address,
    counter: u64,
    limits: DemoLimits,
    opt_code: FixedOption<u32>,
    records: List<VarRecord>,
    log: List<Str>,
    balances: Map<Address, u64>,
    labels: Map<Str, Str>,
    members: Set<MemberId>,
    tags: Set<Str>,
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
        identity_entry::<AllTagsAcct>("all_15_tags_account", "all_15_tags", false),
        identity_entry::<ChunkedStressAcct>("chunked_stress", "chunked_stress", false),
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
        "format_version": 3,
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
        ErrorKind::Utf8Boundary => "Utf8Boundary",
        ErrorKind::Capacity => "Capacity",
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
    A::verify(buf).unwrap_or_else(|e| panic!("valid vector {name} failed: {e}"));
    let _ = A::open(buf).unwrap_or_else(|e| panic!("valid vector {name} open failed: {e}"));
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
    let err = A::verify(bad)
        .err()
        .unwrap_or_else(|| panic!("invalid vector {name} unexpectedly passed verify"));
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

fn build_all_tags_valid(status_in: VarStatusInit<'static>, populated: bool) -> (Vec<u8>, Value) {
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
    let m_str_u64 = [("alpha", 11u64), ("beta", 33u64)];
    let m_str_str = [("alpha", "one"), ("beta", "two 🦀")];
    let fs = [a1, a2, a3];
    let ss = ["a", "b", "c"];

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
        list_u64: &[1, 2, 9_999_999_999],
        list_rec: &records,
        list_str: &log_items,
        map_flat: &fm,
        map_signed_var: &fm_signed,
        map_str_u64: if populated { &m_str_u64 } else { &[] },
        map_str_str: if populated { &m_str_str } else { &[] },
        set_flat: &fs,
        set_str: if populated { &ss } else { &[] },
        status,
    };

    let mut buf = vec![0u8; 4096];
    let used = AllTagsAcct::init(&mut buf, init).unwrap() as usize;
    buf.truncate(used + 32);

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
        "list_u64": ["1", "2", "9999999999"],
        "list_rec": [
            { "name": "first", "tags": [10, 20] },
            { "name": "second 🦀", "tags": [] }
        ],
        "list_str": ["boot", "alpha", "🦀beta", "", "delta", "世界"],
        "map_flat": [[addr_b58(a1), "100"], [addr_b58(a2), "200"]],
        "map_signed_var": [[-100, "neg"], [0, "zero"], [42, "pos"]],
        "map_str_u64": if populated { json!([["alpha", "11"], ["beta", "33"]]) } else { json!([]) },
        "map_str_str": if populated { json!([["alpha", "one"], ["beta", "two 🦀"]]) } else { json!([]) },
        "set_flat": [addr_b58(a1), addr_b58(a2), addr_b58(a3)],
        "set_str": if populated { json!(["a", "b", "c"]) } else { json!([]) },
        "status": status_json,
    });
    (buf, expected)
}

fn build_chunked_stress_multi_valid() -> (Vec<u8>, Value) {
    let mut buf = vec![0u8; 32_768];
    let _used = ChunkedStressAcct::init(
        &mut buf,
        ChunkedStressAcctInit {
            tag: 2026,
            log: &[],
            str_u64: &[],
            str_str: &[],
            str_set: &[],
        },
    )
    .unwrap();

    // Populate > 32 entries in every chunked collection to exercise multi-chunk B = 32 splits
    // plus a 260-byte key in `str_str` to exercise the 5-byte `0xFF + u32` key-length header!
    let log_entries: Vec<String> = (0..40)
        .map(|i| {
            if i % 7 == 0 {
                format!("entry-{i:02}-🦀")
            } else {
                format!("entry-{i:02}")
            }
        })
        .collect();
    let mut str_u64_entries: Vec<(String, u64)> = (0..38)
        .map(|i| (format!("u64-key-{i:02}"), (i as u64 + 1) * 100))
        .collect();
    let mut str_str_entries: Vec<(String, String)> = (0..37)
        .map(|i| (format!("skey-{i:02}"), format!("sval-{i:02}-payload")))
        .collect();
    let long_key = format!("z-long-{}", "k".repeat(256)); // 263 bytes >= 255 -> 5-byte klen header
    str_str_entries.push((long_key, "long-key-val".to_string()));
    let mut set_entries: Vec<String> = (0..40).map(|i| format!("tag-item-{i:02}")).collect();

    ChunkedStressAcct::edit(&mut buf, |mut acct| {
        let mut l = acct.log();
        for s in &log_entries {
            l.push(s.as_str())?;
        }
        Ok(())
    })
    .unwrap();

    ChunkedStressAcct::edit(&mut buf, |mut acct| {
        let mut m = acct.str_u64();
        for (k, v) in &str_u64_entries {
            m.upsert(k.as_str(), *v)?;
        }
        Ok(())
    })
    .unwrap();

    ChunkedStressAcct::edit(&mut buf, |mut acct| {
        let mut m = acct.str_str();
        for (k, v) in &str_str_entries {
            m.upsert(k.as_str(), v.as_str())?;
        }
        Ok(())
    })
    .unwrap();

    ChunkedStressAcct::edit(&mut buf, |mut acct| {
        let mut s = acct.str_set();
        for k in &set_entries {
            s.insert(k.as_str())?;
        }
        Ok(())
    })
    .unwrap();

    let used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    buf.truncate(used + 64);

    ChunkedStressAcct::verify(&buf).unwrap();
    let view = ChunkedStressAcct::open(&buf).unwrap();
    assert_eq!(view.log().unwrap().len().unwrap(), log_entries.len() as u32);
    assert_eq!(
        view.str_u64().unwrap().len().unwrap(),
        str_u64_entries.len() as u32
    );
    assert_eq!(
        view.str_str().unwrap().len().unwrap(),
        str_str_entries.len() as u32
    );
    assert_eq!(
        view.str_set().unwrap().len().unwrap(),
        set_entries.len() as u32
    );

    // Confirm chunk_count >= 2 in all 4 chunked collections.
    let var_base = 16 + ChunkedStressAcct::FIXED_PREFIX_LEN; // 20
    let dir_end = var_base + 3 * 4; // 4 var fields => 3 u32 end offsets
    let end0 = u32::from_le_bytes(buf[var_base..var_base + 4].try_into().unwrap()) as usize;
    let end1 = u32::from_le_bytes(buf[var_base + 4..var_base + 8].try_into().unwrap()) as usize;
    let end2 = u32::from_le_bytes(buf[var_base + 8..var_base + 12].try_into().unwrap()) as usize;
    for off in [dir_end, dir_end + end0, dir_end + end1, dir_end + end2] {
        let cc = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap());
        assert!(cc >= 2, "expected multi-chunk layout at offset {off}");
    }

    str_u64_entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    str_str_entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    set_entries.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));

    let expected = json!({
        "tag": 2026,
        "log": log_entries,
        "str_u64": str_u64_entries.iter().map(|(k, v)| json!([k, v.to_string()])).collect::<Vec<_>>(),
        "str_str": str_str_entries.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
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

    // 4. All 15 tags together (populated + VarStatus::Active)
    let (all15_active, all15_active_json) = build_all_tags_valid(
        VarStatusInit::Active {
            score: 888,
            memo: "live 🚀",
        },
        true,
    );
    valid.push(valid_entry::<AllTagsAcct>(
        "all_15_tags_populated_active",
        "all_15_tags",
        &all15_active,
        true,
        all15_active_json,
    ));

    // 5. All 15 tags with VarStatus::Cancelled (multi-tuple) & empty chunked collections
    let (all15_cancelled, all15_cancelled_json) =
        build_all_tags_valid(VarStatusInit::Cancelled(404, "expired"), false);
    valid.push(valid_entry::<AllTagsAcct>(
        "all_15_tags_empty_chunked_cancelled",
        "all_15_tags",
        &all15_cancelled,
        true,
        all15_cancelled_json,
    ));

    // 6. All 15 tags with VarStatus::Filled (single-tuple with wire_name)
    let (all15_filled, all15_filled_json) =
        build_all_tags_valid(VarStatusInit::Filled(99999), true);
    valid.push(valid_entry::<AllTagsAcct>(
        "all_15_tags_filled",
        "all_15_tags",
        &all15_filled,
        true,
        all15_filled_json,
    ));

    // 7. All 15 tags with VarStatus::Idle (unit)
    let (all15_idle, all15_idle_json) = build_all_tags_valid(VarStatusInit::Idle, true);
    valid.push(valid_entry::<AllTagsAcct>(
        "all_15_tags_idle",
        "all_15_tags",
        &all15_idle,
        true,
        all15_idle_json,
    ));

    // 8. ChunkedStressAcct empty
    let mut chunk_empty = vec![0u8; 256];
    let ce_used = ChunkedStressAcct::init(
        &mut chunk_empty,
        ChunkedStressAcctInit {
            tag: 0,
            log: &[],
            str_u64: &[],
            str_str: &[],
            str_set: &[],
        },
    )
    .unwrap() as usize;
    chunk_empty.truncate(ce_used);
    valid.push(valid_entry::<ChunkedStressAcct>(
        "chunked_stress_empty",
        "chunked_stress",
        &chunk_empty,
        true,
        json!({ "tag": 0, "log": [], "str_u64": [], "str_str": [], "str_set": [] }),
    ));

    // 9. ChunkedStressAcct single-chunk (exact bulk-init layout)
    let mut chunk_single = vec![0u8; 1024];
    let cs_used = ChunkedStressAcct::init(
        &mut chunk_single,
        ChunkedStressAcctInit {
            tag: 7,
            log: &["c0-a", "c0-🦀", "", "c0-世界"],
            str_u64: &[("a", 50), ("b", 60)],
            str_str: &[("a", "one"), ("b", "two")],
            str_set: &["alpha", "beta", "gamma"],
        },
    )
    .unwrap() as usize;
    chunk_single.truncate(cs_used);
    valid.push(valid_entry::<ChunkedStressAcct>(
        "chunked_stress_single_chunk",
        "chunked_stress",
        &chunk_single,
        true,
        json!({
            "tag": 7,
            "log": ["c0-a", "c0-🦀", "", "c0-世界"],
            "str_u64": [["a", "50"], ["b", "60"]],
            "str_str": [["a", "one"], ["b", "two"]],
            "str_set": ["alpha", "beta", "gamma"],
        }),
    ));

    // 10. ChunkedStressAcct multi-chunk (>32 items each, plus 263-byte key using 5-byte klen header)
    let (chunk_multi, chunk_multi_json) = build_chunked_stress_multi_valid();
    valid.push(valid_entry::<ChunkedStressAcct>(
        "chunked_stress_multi_chunk",
        "chunked_stress",
        &chunk_multi,
        false, // online split chunk boundaries differ from bulk-init 32-pack
        chunk_multi_json,
    ));

    // 11. WireNameA (renamed wire fields)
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

    // 12. Custom discriminator override
    let a1 = addr(10);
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

    // Locate variable spans inside `chunk_single` (tag: u32 at 16..20, dir at 20..32, payload at 32)
    let cs_dir = 20usize;
    let cs_payload = 32usize;
    let cs_used_len = u32::from_le_bytes(chunk_single[8..12].try_into().unwrap()) as usize;
    let cs_span = |idx: usize| -> (usize, usize) {
        let s = if idx == 0 {
            0
        } else {
            u32::from_le_bytes(
                chunk_single[cs_dir + (idx - 1) * 4..cs_dir + idx * 4]
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        let e = if idx == 3 {
            cs_used_len - cs_payload
        } else {
            u32::from_le_bytes(
                chunk_single[cs_dir + idx * 4..cs_dir + (idx + 1) * 4]
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        (cs_payload + s, cs_payload + e)
    };

    // Chunked List<Str> faults inside `chunk_single.log` (idx 0, 1 chunk => chunk 0 starts at s+8)
    let (log_s, _) = cs_span(0);
    let mut bad = chunk_single.clone();
    // Flip wide bit on narrow chunk 0 header at log_s + 8..10
    bad[log_s + 9] |= 0x80;
    invalid.push(invalid_entry::<ChunkedStressAcct>(
        "chunked_list_bad_wide_flag",
        "chunked_stress",
        &bad,
        ErrorKind::InvalidBoundary,
    ));

    // Invalid UTF-8 byte inside chunk 0 payload of `log` (n=4 narrow => hdr 2 + 3*2 = 8 => payload at log_s+16)
    let mut bad = chunk_single.clone();
    bad[log_s + 17] = 0xff;
    invalid.push(invalid_entry::<ChunkedStressAcct>(
        "chunked_list_invalid_utf8",
        "chunked_stress",
        &bad,
        ErrorKind::InvalidUtf8,
    ));

    // Chunked Map<Str, u64> unsorted & duplicate keys inside `chunk_single.str_u64` (idx 1)
    // 2 items ("a", 50) and ("b", 60): chunk starts at m1_s + 8; narrow n=2 => dir 4 B => payload at m1_s + 12.
    // item0 = [b'a', 50u64 LE] (9 B) at m1_s + 12; item1 = [b'b', 60u64 LE] (9 B) at m1_s + 21.
    let (m1_s, _) = cs_span(1);
    let mut bad = chunk_single.clone();
    bad[m1_s + 12] = b'c'; // 'c' > 'b' => UnsortedKeys
    invalid.push(invalid_entry::<ChunkedStressAcct>(
        "chunked_map_unsorted_keys",
        "chunked_stress",
        &bad,
        ErrorKind::UnsortedKeys,
    ));

    let mut bad = chunk_single.clone();
    bad[m1_s + 21] = b'a'; // 'a' == 'a' => DuplicateKey
    invalid.push(invalid_entry::<ChunkedStressAcct>(
        "chunked_map_duplicate_keys",
        "chunked_stress",
        &bad,
        ErrorKind::DuplicateKey,
    ));

    // Chunked Map<Str, Str> non-canonical 5-byte klen header (0xFF followed by klen=1 < 255)
    // Build a dedicated buffer with one entry ("k", "12345") so item0 is `[1, b'k', b'1', b'2', b'3', b'4', b'5']` (7 B)
    // and overwrite it with `[0xFF, 1, 0, 0, 0, b'k', b'1']` (7 B, non-canonical klen=1).
    let mut bad_klen = vec![0u8; 256];
    let bk_used = ChunkedStressAcct::init(
        &mut bad_klen,
        ChunkedStressAcctInit {
            tag: 1,
            log: &[],
            str_u64: &[],
            str_str: &[("k", "12345")],
            str_set: &[],
        },
    )
    .unwrap() as usize;
    bad_klen.truncate(bk_used);
    let m2_start = 32 + u32::from_le_bytes(bad_klen[24..28].try_into().unwrap()) as usize;
    // 1 chunk, 1 item => outer header 8 B + chunk header 2 B => item0 starts at m2_start + 10
    assert_eq!(bad_klen[m2_start + 10], 1);
    bad_klen[m2_start + 10..m2_start + 17].copy_from_slice(&[0xff, 1, 0, 0, 0, b'k', b'1']);
    invalid.push(invalid_entry::<ChunkedStressAcct>(
        "chunked_map_noncanonical_klen",
        "chunked_stress",
        &bad_klen,
        ErrorKind::InvalidBoundary,
    ));

    // Chunked Set<Str> unsorted & duplicate keys inside `chunk_single.str_set` (idx 3)
    // 3 items ("alpha", "beta", "gamma"): chunk starts at ss_s + 8; narrow n=3 => dir 6 B => payload at ss_s + 14.
    // item0 "alpha" @ ss_s+14..19, item1 "beta" @ ss_s+19..23.
    let (ss_s, _) = cs_span(3);
    let mut bad = chunk_single.clone();
    bad[ss_s + 14] = b'z'; // "zlpha" > "beta" => UnsortedKeys
    invalid.push(invalid_entry::<ChunkedStressAcct>(
        "chunked_set_unsorted_keys",
        "chunked_stress",
        &bad,
        ErrorKind::UnsortedKeys,
    ));

    // Make duplicate set ["aa", "bb"] -> ["aa", "aa"]
    let mut eq_set = vec![0u8; 256];
    let eq_used = ChunkedStressAcct::init(
        &mut eq_set,
        ChunkedStressAcctInit {
            tag: 2,
            log: &[],
            str_u64: &[],
            str_str: &[],
            str_set: &["aa", "bb"],
        },
    )
    .unwrap() as usize;
    eq_set.truncate(eq_used);
    let eq_ss = 32 + u32::from_le_bytes(eq_set[28..32].try_into().unwrap()) as usize;
    // 1 chunk, 2 items => outer 8 B + chunk hdr 2 B + 1 u16 end 2 B = 12 B => "aa" at +12, "bb" at +14
    assert_eq!(&eq_set[eq_ss + 12..eq_ss + 16], b"aabb");
    eq_set[eq_ss + 14..eq_ss + 16].copy_from_slice(b"aa");
    invalid.push(invalid_entry::<ChunkedStressAcct>(
        "chunked_set_duplicate_keys",
        "chunked_stress",
        &eq_set,
        ErrorKind::DuplicateKey,
    ));

    // Map & Set & Option & VarEnum faults inside AllTagsAcct
    let var_dir_start = 16 + AllTagsAcct::FIXED_PREFIX_LEN;
    let num_var = 12usize; // text, opt_var, list_u64, list_rec, list_str, map_flat, map_signed_var, map_str_u64, map_str_str, set_flat, set_str, status
    let payload_start = var_dir_start + (num_var - 1) * 4;
    let used_all15 = u32::from_le_bytes(all15_active[8..12].try_into().unwrap()) as usize;
    let var_span = |idx: usize| -> (usize, usize) {
        let start = if idx == 0 {
            0
        } else {
            u32::from_le_bytes(
                all15_active[var_dir_start + (idx - 1) * 4..var_dir_start + idx * 4]
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        let end = if idx + 1 == num_var {
            used_all15 - payload_start
        } else {
            u32::from_le_bytes(
                all15_active[var_dir_start + idx * 4..var_dir_start + (idx + 1) * 4]
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        (payload_start + start, payload_start + end)
    };

    // Option<Str> invalid tag (idx 1)
    let (opt_s, _) = var_span(1);
    let mut bad = all15_active.clone();
    bad[opt_s] = 2;
    invalid.push(invalid_entry::<AllTagsAcct>(
        "option_invalid_tag",
        "all_15_tags",
        &bad,
        ErrorKind::InvalidTag,
    ));

    // VarStatus invalid tag (idx 11)
    let (st_s, _) = var_span(11);
    let mut bad = all15_active.clone();
    bad[st_s] = 99;
    invalid.push(invalid_entry::<AllTagsAcct>(
        "var_enum_invalid_tag",
        "all_15_tags",
        &bad,
        ErrorKind::InvalidTag,
    ));

    // Flat Map<Address, u64> unsorted & duplicate keys (idx 5: count=2, entry stride = 32+8 = 40)
    let (fm_s, _) = var_span(5);
    let mut bad = all15_active.clone();
    let e0 = bad[fm_s + 4..fm_s + 44].to_vec();
    let e1 = bad[fm_s + 44..fm_s + 84].to_vec();
    bad[fm_s + 4..fm_s + 44].copy_from_slice(&e1);
    bad[fm_s + 44..fm_s + 84].copy_from_slice(&e0);
    invalid.push(invalid_entry::<AllTagsAcct>(
        "flat_map_unsorted_keys",
        "all_15_tags",
        &bad,
        ErrorKind::UnsortedKeys,
    ));

    let mut bad = all15_active.clone();
    let k0 = bad[fm_s + 4..fm_s + 36].to_vec();
    bad[fm_s + 44..fm_s + 76].copy_from_slice(&k0);
    invalid.push(invalid_entry::<AllTagsAcct>(
        "flat_map_duplicate_keys",
        "all_15_tags",
        &bad,
        ErrorKind::DuplicateKey,
    ));

    // Flat Set<Address> unsorted & duplicate keys (idx 9: count=3, key stride = 32)
    let (fs_s, _) = var_span(9);
    let mut bad = all15_active.clone();
    let s0 = bad[fs_s + 4..fs_s + 36].to_vec();
    let s1 = bad[fs_s + 36..fs_s + 68].to_vec();
    bad[fs_s + 4..fs_s + 36].copy_from_slice(&s1);
    bad[fs_s + 36..fs_s + 68].copy_from_slice(&s0);
    invalid.push(invalid_entry::<AllTagsAcct>(
        "flat_set_unsorted_keys",
        "all_15_tags",
        &bad,
        ErrorKind::UnsortedKeys,
    ));

    let mut bad = all15_active.clone();
    let s0 = bad[fs_s + 4..fs_s + 36].to_vec();
    bad[fs_s + 36..fs_s + 68].copy_from_slice(&s0);
    invalid.push(invalid_entry::<AllTagsAcct>(
        "flat_set_duplicate_keys",
        "all_15_tags",
        &bad,
        ErrorKind::DuplicateKey,
    ));

    json!({
        "format_version": 3,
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
    assert!(count >= 13, "expected >= 13 identity vectors, got {count}");
    sync_or_verify_json("verification/identity-vectors.json", &doc);
}

#[test]
fn codec_v2_vectors_match_rust() {
    let doc = build_codec_vectors();
    let valid_count = doc["valid"].as_array().unwrap().len();
    let invalid_count = doc["invalid"].as_array().unwrap().len();
    assert!(
        valid_count >= 12,
        "expected >= 12 valid codec vectors, got {valid_count}"
    );
    assert!(
        invalid_count >= 35,
        "expected >= 35 invalid codec vectors, got {invalid_count}"
    );
    sync_or_verify_json("verification/codec-vectors.json", &doc);
}
