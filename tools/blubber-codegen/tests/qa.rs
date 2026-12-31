//! Comprehensive Schema IR v3 codegen test suite covering all 15 WireDescriptor
//! tags, unified collections (`List`, `Map`, `Set`), newtypes, wire_name overrides,
//! enums, `--kit`, `--program-id`, `--out-codama`, `--check` drift detection, and
//! adversarial invalid IR v3 rejection.

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use blubber_codegen::{
    emit_codama_adapter, emit_typescript, format_hex, load_schema_json, TsEmitOptions,
    SCHEMA_IR_VERSION,
};

/// Realistic Schema IR v3 JSON matching `blubber::export::export_schema_json` output,
/// exercising all 15 wire tags, unified collections (`list`, `map`, `set`), newtypes,
/// wire_name overrides, all 3 enum rules, multi-field tuple/struct enum payloads, and
/// multi-account registry.
fn kitchen_sink_schema() -> &'static str {
    r#"{
        "version": 3,
        "max_depth": 16,
        "types": [
            {
                "name": "OrderId",
                "docs": ["Domain-separated order identifier."],
                "fixed": true,
                "fixed_bytes": 8,
                "kind": {
                    "type": "newtype",
                    "wire_name": "epoch_order_id",
                    "epoch": 2,
                    "repr": { "kind": "u64" }
                }
            },
            {
                "name": "PodQuote",
                "fixed": true,
                "fixed_bytes": 24,
                "kind": {
                    "type": "struct",
                    "fields": [
                        { "name": "bid", "wire_name": "bid", "fixed_offset": 0, "ty": { "kind": "u64" } },
                        { "name": "ask", "wire_name": "ask_px", "fixed_offset": 8, "ty": { "kind": "u64" } },
                        { "name": "fees", "wire_name": "fees", "fixed_offset": 16, "ty": { "kind": "array", "len": 4, "elem": { "kind": "u16" } } }
                    ]
                }
            },
            {
                "name": "Side",
                "fixed": true,
                "fixed_bytes": 1,
                "kind": {
                    "type": "enum",
                    "rule": "equalFixed",
                    "variants": [
                        { "name": "Bid", "wire_name": "Bid", "tag": 0, "payload": null },
                        { "name": "Ask", "wire_name": "Ask", "tag": 1, "payload": null }
                    ]
                }
            },
            {
                "name": "FixedEventDual",
                "fixed": true,
                "fixed_bytes": 8,
                "kind": {
                    "type": "struct",
                    "fields": [
                        { "name": "0", "wire_name": "0", "fixed_offset": 0, "ty": { "kind": "u32" } },
                        { "name": "1", "wire_name": "1", "fixed_offset": 4, "ty": { "kind": "u32" } }
                    ]
                }
            },
            {
                "name": "FixedEvent",
                "fixed": true,
                "fixed_bytes": 9,
                "kind": {
                    "type": "enum",
                    "rule": "paddedFixed",
                    "variants": [
                        { "name": "Empty", "wire_name": "Empty", "tag": 0, "payload": null },
                        { "name": "Tick", "wire_name": "tick_px", "tag": 1, "payload": { "kind": "u64" } },
                        { "name": "Dual", "wire_name": "Dual", "tag": 2, "payload": { "kind": "ref", "name": "FixedEventDual" } }
                    ]
                }
            },
            {
                "name": "OrderStatusPartial",
                "fixed": false,
                "fixed_bytes": 8,
                "kind": {
                    "type": "struct",
                    "fields": [
                        { "name": "filled_qty", "wire_name": "filled_qty", "fixed_offset": 0, "ty": { "kind": "u64" } },
                        { "name": "memo", "wire_name": "note", "var_ordinal": 0, "ty": { "kind": "str" } },
                        { "name": "tags", "wire_name": "tags", "var_ordinal": 1, "ty": { "kind": "list", "elem": { "kind": "str" } } }
                    ]
                }
            },
            {
                "name": "OrderStatus",
                "fixed": false,
                "kind": {
                    "type": "enum",
                    "rule": "variable",
                    "variants": [
                        { "name": "Open", "wire_name": "Open", "tag": 0, "payload": null },
                        { "name": "Filled", "wire_name": "filled_total", "tag": 1, "payload": { "kind": "u64" } },
                        { "name": "Partial", "wire_name": "Partial", "tag": 2, "payload": { "kind": "ref", "name": "OrderStatusPartial" } }
                    ]
                }
            },
            {
                "name": "Order",
                "fixed": false,
                "fixed_bytes": 17,
                "kind": {
                    "type": "struct",
                    "fields": [
                        { "name": "id", "wire_name": "id", "fixed_offset": 0, "ty": { "kind": "ref", "name": "OrderId" } },
                        { "name": "price", "wire_name": "price", "fixed_offset": 8, "ty": { "kind": "u64" } },
                        { "name": "side", "wire_name": "side", "fixed_offset": 16, "ty": { "kind": "ref", "name": "Side" } },
                        { "name": "status", "wire_name": "status", "var_ordinal": 0, "ty": { "kind": "option", "child": { "kind": "ref", "name": "OrderStatus" } } }
                    ]
                }
            }
        ],
        "accounts": [
            {
                "name": "Vault",
                "namespace": "blubber.v2.vault",
                "semantic_epoch": 2,
                "discriminator_hex": "a1b2c3d4e5f60718",
                "fixed_prefix_len": 160,
                "min_account_len": 220,
                "depth": 6,
                "docs": ["Treasury vault covering all 15 WireDescriptor tags.", "Line 2 with */ escape."],
                "fields": [
                    { "name": "authority", "wire_name": "admin", "fixed_offset": 0, "ty": { "kind": "address" } },
                    { "name": "f_u8", "wire_name": "f_u8", "fixed_offset": 32, "ty": { "kind": "u8" } },
                    { "name": "f_u16", "wire_name": "f_u16", "fixed_offset": 33, "ty": { "kind": "u16" } },
                    { "name": "f_u32", "wire_name": "f_u32", "fixed_offset": 35, "ty": { "kind": "u32" } },
                    { "name": "f_u64", "wire_name": "f_u64", "fixed_offset": 39, "ty": { "kind": "u64" } },
                    { "name": "f_u128", "wire_name": "f_u128", "fixed_offset": 47, "ty": { "kind": "u128" } },
                    { "name": "f_i8", "wire_name": "f_i8", "fixed_offset": 63, "ty": { "kind": "i8" } },
                    { "name": "f_i16", "wire_name": "f_i16", "fixed_offset": 64, "ty": { "kind": "i16" } },
                    { "name": "f_i32", "wire_name": "f_i32", "fixed_offset": 66, "ty": { "kind": "i32" } },
                    { "name": "f_i64", "wire_name": "f_i64", "fixed_offset": 70, "ty": { "kind": "i64" } },
                    { "name": "f_i128", "wire_name": "f_i128", "fixed_offset": 78, "ty": { "kind": "i128" } },
                    { "name": "active", "wire_name": "active", "fixed_offset": 94, "ty": { "kind": "bool" } },
                    { "name": "ratio", "wire_name": "ratio", "fixed_offset": 95, "ty": { "kind": "f32" } },
                    { "name": "mark", "wire_name": "mark", "fixed_offset": 99, "ty": { "kind": "f64" } },
                    { "name": "fixed_opt", "wire_name": "fixed_opt", "fixed_offset": 107, "ty": { "kind": "fixedOption", "child": { "kind": "u64" } } },
                    { "name": "nested_fixed_opt", "wire_name": "nested_fixed_opt", "fixed_offset": 116, "ty": { "kind": "fixedOption", "child": { "kind": "fixedOption", "child": { "kind": "u8" } } } },
                    { "name": "quote", "wire_name": "quote", "fixed_offset": 119, "ty": { "kind": "ref", "name": "PodQuote" } },
                    { "name": "last_event", "wire_name": "last_event", "fixed_offset": 143, "ty": { "kind": "ref", "name": "FixedEvent" } },
                    { "name": "fee_grid", "wire_name": "fee_schedule", "fixed_offset": 152, "ty": { "kind": "fixedArray", "len": 4, "element": { "kind": "u16" } } },
                    { "name": "nested_opt", "wire_name": "nested_opt", "var_ordinal": 0, "ty": { "kind": "option", "child": { "kind": "option", "child": { "kind": "u32" } } } },
                    { "name": "notes", "wire_name": "notes", "var_ordinal": 1, "ty": { "kind": "list", "elem": { "kind": "str" } } },
                    { "name": "prices", "wire_name": "prices", "var_ordinal": 2, "ty": { "kind": "list", "elem": { "kind": "u64" } } },
                    { "name": "orders", "wire_name": "orders", "var_ordinal": 3, "ty": { "kind": "map", "key": { "kind": "str" }, "val": { "kind": "ref", "name": "Order" } } },
                    { "name": "members", "wire_name": "members", "var_ordinal": 4, "ty": { "kind": "set", "key": { "kind": "str" } } },
                    { "name": "order_idx", "wire_name": "order_idx", "var_ordinal": 5, "ty": { "kind": "map", "key": { "kind": "ref", "name": "OrderId" }, "val": { "kind": "u64" } } },
                    { "name": "allowlist", "wire_name": "allowlist", "var_ordinal": 6, "ty": { "kind": "set", "key": { "kind": "address" } } }
                ]
            },
            {
                "name": "Counter",
                "namespace": "blubber.v2.counter",
                "semantic_epoch": 0,
                "discriminator_override": [17, 34, 51, 68, 85, 102, 119, 136],
                "discriminator_hex": "1122334455667788",
                "fixed_prefix_len": 41,
                "min_account_len": 57,
                "depth": 10,
                "fields": [
                    { "name": "owner", "wire_name": "owner", "fixed_offset": 0, "ty": { "kind": "address" } },
                    { "name": "count", "wire_name": "count", "fixed_offset": 32, "ty": { "kind": "u64" } },
                    { "name": "paused", "wire_name": "paused", "fixed_offset": 40, "ty": { "kind": "bool" } }
                ]
            }
        ]
    }"#
}

fn single_account_schema() -> String {
    serde_json::json!({
        "version": 3,
        "max_depth": 16,
        "types": [],
        "accounts": [{
            "name": "Vault",
            "namespace": "app:Vault",
            "semantic_epoch": 0,
            "discriminator_hex": "0102030405060708",
            "fixed_prefix_len": 40,
            "min_account_len": 56,
            "depth": 2,
            "fields": [
                { "name": "owner", "wire_name": "owner", "fixed_offset": 0, "ty": { "kind": "address" } },
                { "name": "nonce", "wire_name": "nonce", "fixed_offset": 32, "ty": { "kind": "u64" } }
            ]
        }]
    })
    .to_string()
}

#[test]
fn emits_all_v3_wire_tags_collections_enums_wire_names_kit_and_codama() {
    let doc = load_schema_json(kitchen_sink_schema()).expect("load valid IR v3");
    assert_eq!(doc.version, SCHEMA_IR_VERSION);
    assert_eq!(doc.accounts.len(), 2);
    assert_eq!(format_hex(&[0x11, 0x22, 0xab, 0xcd]), "1122abcd");

    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: true,
            program_id: Some("11111111111111111111111111111111".into()),
        },
    );

    // Imports + PROGRAM_ADDRESS
    assert!(ts.contains("import { b, type Infer, type InferInput } from 'blubber-client';"));
    assert!(ts.contains(
        "import { kitAccount, kitRegistry, type AddressLike } from 'blubber-client/kit';"
    ));
    assert!(ts.contains(
        "export const PROGRAM_ADDRESS = '11111111111111111111111111111111' as AddressLike;"
    ));

    // All 14 wire tags & primitives
    for prim in [
        "b.u8()",
        "b.u16()",
        "b.u32()",
        "b.u64()",
        "b.u128()",
        "b.i8()",
        "b.i16()",
        "b.i32()",
        "b.i64()",
        "b.i128()",
        "b.bool()",
        "b.f32()",
        "b.f64()",
        "b.address()",
        "b.str()",
    ] {
        assert!(ts.contains(prim), "missing primitive `{prim}` in:\n{ts}");
    }

    // Newtype, array/fixedArray, options, unified 3 collections
    assert!(ts.contains("export const OrderIdSchema = b.newtype('epoch_order_id', b.u64(), 2);"));
    assert!(ts.contains("b.fixedStruct({"));
    assert!(ts.contains("b.array(b.u16(), 4)"));
    assert!(ts.contains("b.fixedOption(b.u64())"));
    assert!(ts.contains("b.fixedOption(b.fixedOption(b.u8()), { tagged: true })"));
    assert!(ts.contains("b.option(b.option(b.u32()), { tagged: true })"));
    assert!(ts.contains("b.list(b.str())"));
    assert!(ts.contains("b.list(b.u64())"));
    assert!(ts.contains("b.map(b.str(), OrderSchema)"));
    assert!(ts.contains("b.set(b.str())"));
    assert!(ts.contains("b.map(OrderIdSchema, b.u64())"));
    assert!(ts.contains("b.set(b.address())"));
    for removed in [
        "b.flatList",
        "b.chunkedList",
        "b.flatMap",
        "b.pagedMap",
        "b.flatSet",
        "b.pagedSet",
    ] {
        assert!(
            !ts.contains(removed),
            "unexpected removed builder `{removed}` in:\n{ts}"
        );
    }

    // Wire name overrides on struct fields, account fields, and enum variants
    assert!(ts.contains("}, { wireNames: { ask: 'ask_px' } });"));
    assert!(ts.contains("}, { wireNames: { memo: 'note' } });"));
    assert!(ts.contains("wireNames: { authority: 'admin', fee_grid: 'fee_schedule' }"));
    assert!(ts.contains("b.tuple('Tick', 1, b.u64()),"));
    assert!(ts.contains("], { padded: true, wireNames: { Tick: 'tick_px' } });"));
    assert!(ts.contains("b.tuple('Filled', 1, b.u64()),"));
    assert!(ts.contains("], { wireNames: { Filled: 'filled_total' } });"));

    // All 3 enum rules
    assert!(ts.contains("export const SideSchema = b.fixedEnum(["));
    assert!(ts.contains("export const FixedEventSchema = b.fixedEnum(["));
    assert!(ts.contains("export const OrderStatusSchema = b.enum(["));

    // Tuple variant struct fields quoted cleanly
    assert!(ts.contains("'0': b.u32(),"));
    assert!(ts.contains("'1': b.u32(),"));

    // Account options + assertContract (including fixedPrefixLen!) + escaped JSDoc
    assert!(ts.contains("Line 2 with *\\/ escape."));
    assert!(ts.contains("}, { epoch: 2, wireNames: { authority: 'admin', fee_grid: 'fee_schedule' } }).assertContract({"));
    assert!(ts.contains("discriminatorHex: 'a1b2c3d4e5f60718',"));
    assert!(ts.contains("minAccountLen: 220,"));
    assert!(ts.contains("fixedPrefixLen: 160,"));
    assert!(ts.contains(
        "discriminator: new Uint8Array([0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88])"
    ));
    assert!(!ts.contains("maxDepth:"));

    // Concise 1-line --kit helpers (no 10 verbose wrappers!)
    assert!(ts.contains(
        "export const createVaultKit = (programAddress: AddressLike = PROGRAM_ADDRESS) => kitAccount(Vault, programAddress);"
    ));
    assert!(ts.contains(
        "export const createCounterKit = (programAddress: AddressLike = PROGRAM_ADDRESS) => kitAccount(Counter, programAddress);"
    ));
    assert!(ts.contains("export const AccountsRegistry = b.registry([Vault, Counter]);"));
    assert!(ts.contains(
        "export const createAccountsRegistryKit = (programAddress: AddressLike = PROGRAM_ADDRESS) => kitRegistry(AccountsRegistry, programAddress);"
    ));
    assert!(!ts.contains("decodeBlubberAccount"));
    assert!(!ts.contains("fetchProgramVaults"));

    // Codama adapter (covers both `doc.types` and `doc.accounts`)
    let codama = emit_codama_adapter(&doc, "./schema.js");
    assert!(codama.contains("OrderIdSchema, type OrderId, type OrderIdInput"));
    assert!(codama.contains(
        "Vault, type VaultData, type VaultInput, Counter, type CounterData, type CounterInput"
    ));
    assert!(codama.contains("export type OrderIdArgs = OrderIdInput;"));
    assert!(codama.contains("export const getOrderIdCodec = () => OrderIdSchema.codec;"));
    assert!(codama.contains("export const getOrderStatusDecoder = () => OrderStatusSchema.codec;"));
    assert!(codama.contains("export const getVaultDataCodec = () => Vault.codec;"));
    assert!(codama.contains("export const getCounterDataDecoder = () => Counter.decoder;"));
}

#[test]
fn single_account_kit_omits_registry_and_topologically_orders_types() {
    // Out-of-order types: Wrapper precedes Inner, plus inline newtype + value alias.
    let json = serde_json::json!({
        "version": 3,
        "types": [
            {
                "name": "Wrapper",
                "fixed": false,
                "fixed_bytes": 4,
                "kind": {
                    "type": "struct",
                    "fields": [
                        { "name": "inner", "ty": { "kind": "ref", "name": "Inner" } },
                        { "name": "scores", "ty": { "kind": "map", "key": { "kind": "str" }, "value": { "kind": "u32" } } }
                    ]
                }
            },
            {
                "name": "Inner",
                "fixed": true,
                "fixed_bytes": 4,
                "kind": {
                    "type": "struct",
                    "fields": [
                        { "name": "val", "ty": { "kind": "newtype", "wire_name": "InlineId", "epoch": 1, "repr": { "kind": "u32" } } }
                    ]
                }
            }
        ],
        "accounts": [{
            "name": "Solo",
            "namespace": "app:Solo",
            "discriminator_hex": "0102030405060708",
            "fixed_prefix_len": 4,
            "min_account_len": 20,
            "depth": 3,
            "fields": [
                { "name": "data", "ty": { "kind": "ref", "name": "Wrapper" } }
            ]
        }]
    })
    .to_string();

    let doc = load_schema_json(&json).expect("topologically sort types");
    assert_eq!(doc.types[0].name, "Inner");
    assert_eq!(doc.types[1].name, "Wrapper");

    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: true,
            program_id: None,
        },
    );
    assert!(ts.contains("import { kitAccount, type AddressLike } from 'blubber-client/kit';"));
    assert!(!ts.contains("kitRegistry"));
    assert!(!ts.contains("AccountsRegistry"));
    assert!(ts.contains("b.newtype('InlineId', b.u32(), 1)"));
    assert!(ts.contains(
        "export const createSoloKit = (programAddress: AddressLike) => kitAccount(Solo, programAddress);"
    ));
    let inner_pos = ts.find("export const InnerSchema").expect("InnerSchema");
    let wrapper_pos = ts
        .find("export const WrapperSchema")
        .expect("WrapperSchema");
    assert!(inner_pos < wrapper_pos);
}

#[test]
fn cli_generates_and_detects_drift_with_check() {
    let tmp = std::env::temp_dir().join(format!("blubber-codegen-v2-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("create temp dir");

    let in_json = tmp.join("blubber-schema.json");
    let out_ts = tmp.join("schema.ts");
    let out_json = tmp.join("normalized.json");
    let out_codama = tmp.join("codama.ts");
    fs::write(&in_json, kitchen_sink_schema()).expect("write input JSON");

    let bin = PathBuf::from(env!("CARGO_BIN_EXE_blubber-codegen"));

    // --version prints 0.8.0
    let ver = Command::new(&bin)
        .arg("--version")
        .output()
        .expect("version");
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).contains(env!("CARGO_PKG_VERSION")));

    // Generate all outputs
    let gen = Command::new(&bin)
        .args([
            "--kit",
            "--program-id",
            "11111111111111111111111111111111",
            "--out-ts",
            out_ts.to_str().expect("utf8 path"),
            "--out-json",
            out_json.to_str().expect("utf8 path"),
            "--out-codama",
            out_codama.to_str().expect("utf8 path"),
            "--codama-schema-import",
            "./schema.js",
            in_json.to_str().expect("utf8 path"),
        ])
        .status()
        .expect("run blubber-codegen");
    assert!(gen.success());

    // --check succeeds when up to date
    let check_ok = Command::new(&bin)
        .args([
            "--check",
            "--kit",
            "--program-id",
            "11111111111111111111111111111111",
            "--out-ts",
            out_ts.to_str().expect("utf8 path"),
            "--out-json",
            out_json.to_str().expect("utf8 path"),
            "--out-codama",
            out_codama.to_str().expect("utf8 path"),
            "--codama-schema-import",
            "./schema.js",
            in_json.to_str().expect("utf8 path"),
        ])
        .status()
        .expect("run --check");
    assert!(check_ok.success());

    // Normalized JSON reloads cleanly
    let norm = fs::read_to_string(&out_json).expect("read normalized json");
    assert!(load_schema_json(&norm).is_ok());

    // --check fails on drift
    fs::write(&out_ts, "// drifted\n").expect("tamper ts");
    let check_drift = Command::new(&bin)
        .args([
            "--check",
            "--kit",
            "--out-ts",
            out_ts.to_str().expect("utf8 path"),
            in_json.to_str().expect("utf8 path"),
        ])
        .status()
        .expect("run drifted --check");
    assert!(!check_drift.success());

    // Stdout mode emits TS directly
    let stdout_run = Command::new(&bin)
        .arg(in_json.to_str().expect("utf8 path"))
        .output()
        .expect("stdout mode");
    assert!(stdout_run.status.success());
    assert!(String::from_utf8_lossy(&stdout_run.stdout).contains("export const Vault = b.account("));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn rejects_invalid_ir_v3_documents() {
    let base: serde_json::Value =
        serde_json::from_str(&single_account_schema()).expect("parse base");

    // 1. Unsupported version (v1, v2, and v99)
    for bad_ver in [1u32, 2u32, 99u32] {
        let mut v = base.clone();
        v["version"] = serde_json::json!(bad_ver);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 2. Invalid max_depth (0 or > 16)
    for bad_md in [0u32, 17u32] {
        let mut v = base.clone();
        v["max_depth"] = serde_json::json!(bad_md);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 3. Empty accounts
    {
        let mut v = base.clone();
        v["accounts"] = serde_json::json!([]);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 4. Invalid / reserved discriminators
    for bad_disc in [
        "0000000000000000",
        "ffffffffffffffff",
        "FFFFFFFFFFFFFFFF",
        "010203040506070G",
        "01020304",
        "010203040506070800",
        "ABCDEF0123456789",
    ] {
        let mut v = base.clone();
        v["accounts"][0]["discriminator_hex"] = serde_json::json!(bad_disc);
        assert!(
            load_schema_json(&v.to_string()).is_err(),
            "expected rejection for discriminator `{bad_disc}`"
        );
    }

    // 5. discriminator_override mismatch
    {
        let mut v = base.clone();
        v["accounts"][0]["discriminator_override"] = serde_json::json!([9, 9, 9, 9, 9, 9, 9, 9]);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 6. min_account_len < 16 + fixed_prefix_len and depth out of range
    {
        let mut v = base.clone();
        v["accounts"][0]["min_account_len"] = serde_json::json!(55);
        assert!(load_schema_json(&v.to_string()).is_err());
    }
    for bad_depth in [0u8, 17u8] {
        let mut v = base.clone();
        v["accounts"][0]["depth"] = serde_json::json!(bad_depth);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 7. Reserved or invalid TS identifiers
    for bad_name in [
        "",
        "123Bad",
        "r#type",
        "class",
        "Uint8Array",
        "any",
        "kitAccount",
        "kitRegistry",
        "PROGRAM_ADDRESS",
    ] {
        let mut v = base.clone();
        v["accounts"][0]["name"] = serde_json::json!(bad_name);
        assert!(
            load_schema_json(&v.to_string()).is_err(),
            "expected rejection for identifier `{bad_name}`"
        );
    }

    // 8. Duplicate account name, duplicate identity, duplicate discriminator
    {
        let mut v = base.clone();
        let dup = v["accounts"][0].clone();
        v["accounts"].as_array_mut().expect("array").push(dup);
        assert!(load_schema_json(&v.to_string()).is_err());
    }
    {
        let mut v = base.clone();
        let mut dup = v["accounts"][0].clone();
        dup["name"] = serde_json::json!("Vault2");
        dup["namespace"] = serde_json::json!("app:Vault2");
        // Same discriminator_hex!
        v["accounts"].as_array_mut().expect("array").push(dup);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 9. Derived symbol collision (named type VaultData vs account Vault)
    {
        let mut v = base.clone();
        v["types"] = serde_json::json!([{
            "name": "VaultData",
            "fixed": true,
            "fixed_bytes": 1,
            "kind": {
                "type": "struct",
                "fields": [{ "name": "x", "ty": { "kind": "u8" } }]
            }
        }]);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 10. Unresolved ref & cyclic ref
    {
        let mut v = base.clone();
        v["accounts"][0]["fields"][0]["ty"] = serde_json::json!({ "kind": "ref", "name": "Ghost" });
        assert!(load_schema_json(&v.to_string()).is_err());
    }
    {
        let mut v = base.clone();
        v["types"] = serde_json::json!([{
            "name": "Loop",
            "fixed": false,
            "kind": {
                "type": "struct",
                "fields": [{ "name": "next", "ty": { "kind": "option", "child": { "kind": "ref", "name": "Loop" } } }]
            }
        }]);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 11. Duplicate field wire_name & forbidden __proto__
    {
        let mut v = base.clone();
        v["accounts"][0]["fields"][1]["wire_name"] = serde_json::json!("owner");
        assert!(load_schema_json(&v.to_string()).is_err());
    }
    {
        let mut v = base.clone();
        v["accounts"][0]["fields"][0]["name"] = serde_json::json!("__proto__");
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 12. Invalid enum (unsorted tags, rule/fixed mismatch)
    {
        let mut v = base.clone();
        v["types"] = serde_json::json!([{
            "name": "BadEnum",
            "fixed": true,
            "fixed_bytes": 1,
            "kind": {
                "type": "enum",
                "rule": "equalFixed",
                "variants": [
                    { "name": "B", "tag": 1, "payload": null },
                    { "name": "A", "tag": 0, "payload": null }
                ]
            }
        }]);
        assert!(load_schema_json(&v.to_string()).is_err());
    }
    {
        let mut v = base.clone();
        v["types"] = serde_json::json!([{
            "name": "MismatchEnum",
            "fixed": true,
            "kind": {
                "type": "enum",
                "rule": "variable",
                "variants": [{ "name": "A", "tag": 0, "payload": null }]
            }
        }]);
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 13. Invalid collection / array parameter bounds & removed legacy kinds
    for bad_ty in [
        serde_json::json!({ "kind": "array", "len": 0, "elem": { "kind": "u8" } }),
        serde_json::json!({ "kind": "array", "len": 2, "elem": { "kind": "str" } }),
        serde_json::json!({ "kind": "fixedOption", "child": { "kind": "str" } }),
        serde_json::json!({ "kind": "newtype", "wire_name": "BadNt", "repr": { "kind": "str" } }),
        serde_json::json!({ "kind": "map", "key": { "kind": "f64" }, "val": { "kind": "u64" } }),
        serde_json::json!({ "kind": "map", "key": { "kind": "list", "elem": { "kind": "u8" } }, "val": { "kind": "u64" } }),
        serde_json::json!({ "kind": "set", "key": { "kind": "f32" } }),
        serde_json::json!({ "kind": "set", "key": { "kind": "fixedOption", "child": { "kind": "u8" } } }),
        serde_json::json!({ "kind": "set", "key": { "kind": "array", "len": 2, "elem": { "kind": "f32" } } }),
        serde_json::json!({ "kind": "flatList", "elem": { "kind": "u64" } }),
        serde_json::json!({ "kind": "chunkedList", "block_size": 32, "elem": { "kind": "str" } }),
        serde_json::json!({ "kind": "flatMap", "key": { "kind": "u64" }, "val": { "kind": "u64" } }),
        serde_json::json!({ "kind": "pagedMap", "page_size": 2048, "key": { "kind": "str" }, "val": { "kind": "u64" } }),
        serde_json::json!({ "kind": "flatSet", "key": { "kind": "address" } }),
        serde_json::json!({ "kind": "pagedSet", "page_size": 2048, "key": { "kind": "address" } }),
    ] {
        let mut v = base.clone();
        v["accounts"][0]["fields"][0]["ty"] = bad_ty;
        assert!(load_schema_json(&v.to_string()).is_err());
    }

    // 14. Struct/Enum refs rejected as Map/Set keys, variable refs rejected as FixedOption/Array elem
    {
        let mut v = base.clone();
        v["types"] = serde_json::json!([
            {
                "name": "Pair",
                "fixed": true,
                "fixed_bytes": 2,
                "kind": {
                    "type": "struct",
                    "fields": [{ "name": "a", "ty": { "kind": "u16" } }]
                }
            },
            {
                "name": "VarBox",
                "fixed": false,
                "kind": {
                    "type": "struct",
                    "fields": [{ "name": "s", "ty": { "kind": "str" } }]
                }
            }
        ]);
        let mut v_map = v.clone();
        v_map["accounts"][0]["fields"][0]["ty"] = serde_json::json!({ "kind": "map", "key": { "kind": "ref", "name": "Pair" }, "val": { "kind": "u8" } });
        assert!(load_schema_json(&v_map.to_string()).is_err());

        let mut v_fopt = v.clone();
        v_fopt["accounts"][0]["fields"][0]["ty"] = serde_json::json!({ "kind": "fixedOption", "child": { "kind": "ref", "name": "VarBox" } });
        assert!(load_schema_json(&v_fopt.to_string()).is_err());

        let mut v_arr = v;
        v_arr["accounts"][0]["fields"][0]["ty"] = serde_json::json!({ "kind": "array", "len": 2, "elem": { "kind": "ref", "name": "VarBox" } });
        assert!(load_schema_json(&v_arr.to_string()).is_err());
    }
}

#[test]
fn emits_tagged_true_for_newtype_wrapped_nested_options() {
    let json = serde_json::json!({
        "version": 3,
        "max_depth": 16,
        "types": [
            {
                "name": "OptU8",
                "fixed": true,
                "fixed_bytes": 2,
                "kind": {
                    "type": "newtype",
                    "wire_name": "OptU8",
                    "epoch": 0,
                    "repr": { "kind": "fixedOption", "child": { "kind": "u8" } }
                }
            }
        ],
        "accounts": [{
            "name": "OptAcct",
            "namespace": "app:OptAcct",
            "discriminator_hex": "0102030405060708",
            "fixed_prefix_len": 3,
            "min_account_len": 21,
            "depth": 5,
            "fields": [
                {
                    "name": "ref_fix_opt",
                    "ty": { "kind": "fixedOption", "child": { "kind": "ref", "name": "OptU8" } }
                },
                {
                    "name": "ref_opt",
                    "ty": { "kind": "option", "child": { "kind": "ref", "name": "OptU8" } }
                },
                {
                    "name": "inline_nt_opt",
                    "ty": {
                        "kind": "option",
                        "child": {
                            "kind": "newtype",
                            "wire_name": "Wrap",
                            "epoch": 1,
                            "repr": { "kind": "fixedOption", "child": { "kind": "u16" } }
                        }
                    }
                }
            ]
        }]
    })
    .to_string();

    let doc = load_schema_json(&json).expect("valid newtype-wrapped nested options");
    let ts = emit_typescript(&doc, &TsEmitOptions::default());
    assert!(
        ts.contains("ref_fix_opt: b.fixedOption(OptU8Schema, { tagged: true }),"),
        "expected tagged fixedOption for Ref(Newtype(FixedOption)):\n{ts}"
    );
    assert!(
        ts.contains("ref_opt: b.option(OptU8Schema, { tagged: true }),"),
        "expected tagged option for Ref(Newtype(FixedOption)):\n{ts}"
    );
    assert!(
        ts.contains("inline_nt_opt: b.option(b.newtype('Wrap', b.fixedOption(b.u16()), 1), { tagged: true }),"),
        "expected tagged option for inline Newtype(FixedOption):\n{ts}"
    );
}

#[test]
fn emits_inline_enum_variants_types_only_and_codama_types() {
    let json = serde_json::json!({
        "version": 3,
        "max_depth": 16,
        "types": [
            {
                "name": "NamedPayload",
                "fixed": true,
                "fixed_bytes": 8,
                "kind": {
                    "type": "struct",
                    "fields": [
                        { "name": "amount", "wire_name": "amount", "fixed_offset": 0, "ty": { "kind": "u64" } }
                    ]
                }
            },
            {
                "name": "ProgramIx",
                "fixed": false,
                "kind": {
                    "type": "enum",
                    "rule": "variable",
                    "variants": [
                        { "name": "Close", "wire_name": "Close", "tag": 0, "payload": null },
                        { "name": "Deposit", "wire_name": "Deposit", "tag": 1, "payload": { "kind": "ref", "name": "NamedPayload" } },
                        {
                            "name": "AddTask",
                            "wire_name": "AddTask",
                            "tag": 2,
                            "payload": null,
                            "fields": [
                                { "name": "due_at", "wire_name": "due_ts", "var_ordinal": 0, "ty": { "kind": "option", "child": { "kind": "i64" } } },
                                { "name": "body", "wire_name": "body", "var_ordinal": 1, "ty": { "kind": "str" } }
                            ]
                        },
                        {
                            "name": "Adjust",
                            "wire_name": "Adjust",
                            "tag": 3,
                            "payload": null,
                            "fields": [
                                { "name": "0", "wire_name": "0", "fixed_offset": 0, "ty": { "kind": "i64" } },
                                { "name": "1", "wire_name": "1", "fixed_offset": 8, "ty": { "kind": "u64" } }
                            ]
                        },
                        {
                            "name": "RenamedTuple",
                            "wire_name": "RenamedTuple",
                            "tag": 4,
                            "payload": null,
                            "fields": [
                                { "name": "0", "wire_name": "lo", "fixed_offset": 0, "ty": { "kind": "u32" } },
                                { "name": "1", "wire_name": "1", "fixed_offset": 4, "ty": { "kind": "u32" } }
                            ]
                        }
                    ]
                }
            }
        ]
    })
    .to_string();

    let doc = load_schema_json(&json).expect("types-only IR v3 with inline variants");
    assert!(doc.accounts.is_empty());

    // `--kit` with empty accounts must NOT emit unused `kitAccount` import,
    // and with `--program-id` must type `PROGRAM_ADDRESS as AddressLike` for `kitInstruction`.
    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: true,
            program_id: Some("11111111111111111111111111111111".into()),
        },
    );
    assert!(!ts.contains("kitAccount"));
    assert!(ts.contains("import type { AddressLike } from 'blubber-client/kit';"));
    assert!(ts.contains(
        "export const PROGRAM_ADDRESS = '11111111111111111111111111111111' as AddressLike;"
    ));
    assert!(ts.contains("b.unit('Close', 0),"));
    assert!(ts.contains("b.tuple('Deposit', 1, NamedPayloadSchema),"));
    assert!(ts.contains("b.variant('AddTask', 2, {"));
    assert!(ts.contains("due_at: b.option(b.i64()),"));
    assert!(ts.contains("}, { wireNames: { due_at: 'due_ts' } }),"));
    assert!(ts.contains("b.tuple('Adjust', 3, b.i64(), b.u64()),"));
    assert!(ts.contains("b.variant('RenamedTuple', 4, {"));
    assert!(ts.contains("}, { wireNames: { '0': 'lo' } }),"));

    let codama = emit_codama_adapter(&doc, "./schema.js");
    assert!(codama.contains("export type ProgramIxArgs = ProgramIxInput;"));
    assert!(codama.contains("export const getProgramIxCodec = () => ProgramIxSchema.codec;"));

    // Invalid inline variants: both payload+fields, `__kind` field, variable field in fixed enum, empty accounts+types.
    let bad_cases = [
        serde_json::json!({
            "version": 3, "types": [], "accounts": []
        }),
        serde_json::json!({
            "version": 3,
            "types": [{
                "name": "Both", "fixed": false,
                "kind": {
                    "type": "enum", "rule": "variable",
                    "variants": [{
                        "name": "A", "tag": 0, "payload": { "kind": "u8" },
                        "fields": [{ "name": "x", "ty": { "kind": "u8" } }]
                    }]
                }
            }]
        }),
        serde_json::json!({
            "version": 3,
            "types": [{
                "name": "BadKind", "fixed": false,
                "kind": {
                    "type": "enum", "rule": "variable",
                    "variants": [{
                        "name": "A", "tag": 0, "payload": null,
                        "fields": [{ "name": "__kind", "ty": { "kind": "u8" } }]
                    }]
                }
            }]
        }),
        serde_json::json!({
            "version": 3,
            "types": [{
                "name": "BadFixed", "fixed": true, "fixed_bytes": 5,
                "kind": {
                    "type": "enum", "rule": "equalFixed",
                    "variants": [{
                        "name": "A", "tag": 0, "payload": null,
                        "fields": [{ "name": "s", "ty": { "kind": "str" } }]
                    }]
                }
            }]
        }),
        serde_json::json!({
            "version": 3,
            "types": [{
                "name": "BadFixedPayload", "fixed": true, "fixed_bytes": 5,
                "kind": {
                    "type": "enum", "rule": "equalFixed",
                    "variants": [{ "name": "A", "tag": 0, "payload": { "kind": "str" } }]
                }
            }]
        }),
        serde_json::json!({
            "version": 3,
            "types": [{
                "name": "TooWideFixed", "fixed": true, "fixed_bytes": 129,
                "kind": {
                    "type": "enum", "rule": "equalFixed",
                    "variants": [{ "name": "A", "tag": 0, "payload": { "kind": "u8" } }]
                }
            }]
        }),
        serde_json::json!({
            "version": 3,
            "types": [{
                "name": "MissingFixedBytes", "fixed": true,
                "kind": {
                    "type": "enum", "rule": "equalFixed",
                    "variants": [{ "name": "A", "tag": 0, "payload": { "kind": "u8" } }]
                }
            }]
        }),
    ];
    for bad in bad_cases {
        assert!(
            load_schema_json(&bad.to_string()).is_err(),
            "expected invalid IR rejection for {bad}"
        );
    }
}
