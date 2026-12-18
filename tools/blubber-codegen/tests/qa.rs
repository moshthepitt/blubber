//! End-to-end compiler-resolved schema export & codegen QA suite.
//!
//! Exercises:
//! 1. Rust `#[blubber::account]` / `#[blubber::record]` / `#[derive(Fixed)]` / `#[blubber(padded)]`
//!    -> `blubber::meta::export_schema_json`
//!    -> `blubber_codegen::load_schema_json`
//!    -> `emit_typescript` (`--kit`) + `emit_codama_adapter`
//!    -> real `tsc --noEmit` + `node` byte-for-byte round-trip against `blubber-client`.
//! 2. Deep nesting (`depth > 8` up to `16`), type aliases, module imports, doc comments.
//! 3. CLI `--out-ts`, `--out-json`, `--out-codama`, `--kit`, `--check`.
//! 4. Adversarial JSON IR validation (version mismatch, missing ref, cycle, tampered contract).

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use blubber::meta::export_schema_json;
use blubber::prelude::*;
use blubber_codegen::{
    emit_codama_adapter, emit_typescript, load_schema_json, TsEmitOptions, SCHEMA_IR_VERSION,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn ts_client_dir() -> PathBuf {
    repo_root().join("clients/typescript")
}

// ---------------------------------------------------------------------------
// Compiler-resolved schemas (type aliases, nested modules, fixed/var enums)
// ---------------------------------------------------------------------------

mod nested_types {
    use blubber::prelude::*;

    /// Type alias resolved directly by rustc (impossible for AST scrapers).
    pub type Lamports = u64;
    pub type MaybeNested = Option<Option<u32>>;
    pub type FeeGrid = [u16; 4];

    /// Fixed packed limits struct.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
    pub struct Limits {
        /// Whether trading is enabled.
        pub enabled: bool,
        /// Maximum active positions.
        pub max_positions: u16,
    }

    /// Fixed-width unpadded enum.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
    #[repr(u8)]
    pub enum Side {
        Bid = 0,
        Ask = 1,
    }

    /// Fixed-width zero-padded enum.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
    #[blubber(padded)]
    #[repr(u8)]
    pub enum PaddedOutcome {
        Pending = 0,
        Settled(u64) = 1,
        Failed { code: u16, retryable: bool } = 2,
    }

    /// Variable-width tagged enum with unit, tuple, and struct variants.
    #[blubber::record]
    #[repr(u8)]
    pub enum Action {
        /// No-op action.
        Idle = 0,
        /// Text memo action.
        Note(Str) = 1,
        /// Transfer action with amount and label.
        Transfer { amount: Lamports, memo: Str } = 2,
    }

    /// Variable-width record nested inside a List.
    #[blubber::record]
    pub struct Entry {
        pub limits: Limits,
        pub side: Side,
        pub label: Str,
        pub tags: List<u32>,
    }
}

use nested_types::{
    Action, ActionInit, Entry, EntryInit, FeeGrid, Lamports, Limits, MaybeNested, PaddedOutcome,
    Side,
};

/// Kitchen-sink v0.5 account exercising every built-in, alias, fixed array, and enum shape.
#[blubber::account(namespace = "qa:kitchen-sink", semantic_epoch = 2)]
pub struct KitchenSink {
    /// Controlling authority.
    pub authority: Address,
    pub total: Lamports,
    pub fees: FeeGrid,
    pub limits: Limits,
    pub side: Side,
    pub outcome: PaddedOutcome,
    pub maybe_fixed: FixedOption<u64>,
    pub nested_opt: MaybeNested,
    pub raw_blob: List<u8>,
    pub entries: List<Entry>,
    pub balances: Map<Address, u64>,
    pub labels: Map<i32, Str>,
    pub action: Action,
    pub note: Str,
}

/// Second account with explicit discriminator override (triggers AccountsRegistry).
#[blubber::account(discriminator = [0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4])]
pub struct ExplicitVault {
    pub owner: Address,
    pub nonce: u64,
}

/// Deeply nested account (`depth = 10 > 8`, exercising `maxDepth` emission).
#[blubber::account]
pub struct DeepAccount {
    pub grid: List<List<List<List<List<List<List<List<u64>>>>>>>>,
}

#[test]
fn compiler_resolved_export_roundtrips_rust_to_typescript_and_codama() {
    let json = export_schema_json(&[KitchenSink::META, ExplicitVault::META])
        .expect("export compiler-resolved schema JSON");
    let doc = load_schema_json(&json).expect("validate exported schema JSON");
    assert_eq!(doc.version, SCHEMA_IR_VERSION);
    assert_eq!(doc.accounts.len(), 2);

    // Check topological ordering: Limits/Side appear before Entry.
    let pos = |name: &str| doc.types.iter().position(|t| t.name == name).unwrap();
    assert!(pos("Limits") < pos("Entry"));
    assert!(pos("Side") < pos("Entry"));

    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: true,
        },
    );
    let codama = emit_codama_adapter(&doc, "./schema.ts");

    assert!(ts.contains("b.fixedStruct("));
    assert!(ts.contains("b.fixedEnum(["));
    assert!(ts.contains("{ padded: true }"));
    assert!(ts.contains("b.taggedOption(b.option(b.u32()))"));
    assert!(ts.contains("b.byteList()"));
    assert!(ts.contains("b.map(b.address(), b.u64())"));
    assert!(ts.contains("b.map(b.i32(), b.str())"));
    assert!(
        ts.contains("export const AccountsRegistry = b.registry([KitchenSink, ExplicitVault]);")
    );
    assert!(ts.contains("fetchKitchenSink"));
    assert!(ts.contains("fetchExplicitVault"));
    assert!(ts.contains("/** Kitchen-sink v0.5 account"));

    // Encode a real KitchenSink account in Rust and decode/re-encode it in Node via generated TS!
    let auth = Address::new_from_array([0x11; 32]);
    let peer = Address::new_from_array([0x22; 32]);
    let mut buf = [0u8; 2048];
    let used = KitchenSink::init(
        &mut buf,
        KitchenSinkInit {
            authority: auth,
            total: 9_876_543_210,
            fees: [10, 20, 30, 40],
            limits: Limits {
                enabled: true,
                max_positions: 12,
            },
            side: Side::Ask,
            outcome: PaddedOutcome::Failed {
                code: 503,
                retryable: true,
            },
            maybe_fixed: FixedOption(Some(777)),
            nested_opt: Some(Some(42)),
            raw_blob: &[1, 2, 3, 4],
            entries: &[EntryInit {
                limits: Limits {
                    enabled: false,
                    max_positions: 5,
                },
                side: Side::Bid,
                label: "alpha",
                tags: &[7, 8, 9],
            }],
            balances: &[(auth, 100), (peer, 250)],
            labels: &[(-5, "neg"), (10, "pos")],
            action: ActionInit::Transfer {
                amount: 555,
                memo: "send-it",
            },
            note: "hello-v05",
        },
    )
    .expect("init KitchenSink") as usize;

    let mut vault_buf = [0u8; 128];
    let vault_used = ExplicitVault::init(
        &mut vault_buf,
        ExplicitVaultInit {
            owner: peer,
            nonce: 99,
        },
    )
    .expect("init ExplicitVault") as usize;

    let ks_bytes_js = format!("{:?}", &buf[..used]);
    let vault_bytes_js = format!("{:?}", &vault_buf[..vault_used]);

    let runner = format!(
        r#"import assert from 'node:assert/strict';
import {{ KitchenSink, ExplicitVault, AccountsRegistry }} from './schema.ts';
import {{ getKitchenSinkDataCodec, getExplicitVaultDataCodec }} from './hooked.ts';

const ksBytes = new Uint8Array({ks_bytes_js});
const env = KitchenSink.decodeEnvelope(ksBytes);
assert.equal(env.usedLen, ksBytes.length);
const decoded = env.data;
assert.equal(decoded.total, 9876543210n);
assert.equal(decoded.limits.enabled, true);
assert.equal(decoded.limits.max_positions, 12);
assert.equal(decoded.side.__kind, 'Ask');
if (decoded.outcome.__kind !== 'Failed') throw new Error('expected Failed');
assert.equal(decoded.outcome.code, 503);
assert.equal(decoded.outcome.retryable, true);
assert.equal(decoded.maybe_fixed, 777n);
assert.deepEqual(decoded.nested_opt, {{ __option: 'Some', value: 42 }});
assert.deepEqual(Array.from(decoded.raw_blob), [1, 2, 3, 4]);
assert.equal(decoded.entries.length, 1);
assert.equal(decoded.entries[0].label, 'alpha');
assert.deepEqual(decoded.entries[0].tags, [7, 8, 9]);
if (decoded.action.__kind !== 'Transfer') throw new Error('expected Transfer');
assert.equal(decoded.action.amount, 555n);
assert.equal(decoded.action.memo, 'send-it');
assert.equal(decoded.note, 'hello-v05');

// Re-encode in TS and assert byte-for-byte equality with Rust wire bytes!
const reencoded = KitchenSink.encode(decoded);
assert.deepEqual(Array.from(reencoded), Array.from(ksBytes));

// Codama adapter delegates cleanly to KitchenSink.codec & ExplicitVault.codec.
const ksCodec = getKitchenSinkDataCodec();
const viaCodama = ksCodec.decode(ksBytes);
assert.equal(viaCodama.note, 'hello-v05');
assert.deepEqual(Array.from(ksCodec.encode(viaCodama)), Array.from(ksBytes));

// Multi-account registry dispatch.
const vaultBytes = new Uint8Array({vault_bytes_js});
const regKs = AccountsRegistry.decode(ksBytes);
assert.equal(regKs.namespace, 'qa:kitchen-sink');
const regVault = AccountsRegistry.decode(vaultBytes);
assert.equal(regVault.namespace, 'account:ExplicitVault');
const vCodec = getExplicitVaultDataCodec();
assert.equal(vCodec.decode(vaultBytes).nonce, 99n);
"#
    );

    run_ts_e2e("kitchen-sink", &ts, Some(&codama), &runner);
}

#[test]
fn deep_account_emits_max_depth_and_passes_ts_e2e() {
    let json = export_schema_json(&[DeepAccount::META]).expect("export DeepAccount");
    let doc = load_schema_json(&json).expect("load DeepAccount");
    assert_eq!(doc.accounts[0].depth, 10);

    let ts = emit_typescript(&doc, &TsEmitOptions::default());
    assert!(ts.contains("maxDepth: 10"));

    let mut buf = [0u8; 256];
    let used = DeepAccount::init(&mut buf, DeepAccountInit { grid: &[] }).unwrap() as usize;
    let bytes_js = format!("{:?}", &buf[..used]);
    let runner = format!(
        r#"import assert from 'node:assert/strict';
import {{ DeepAccount }} from './schema.ts';
const bytes = new Uint8Array({bytes_js});
const dec = DeepAccount.decode(bytes);
assert.deepEqual(dec.grid, []);
assert.deepEqual(Array.from(DeepAccount.encode(dec)), Array.from(bytes));
"#
    );
    run_ts_e2e("deep-account", &ts, None, &runner);
}

#[test]
fn cli_generates_and_checks_ts_json_and_codama_from_exported_schema() {
    let tmp = std::env::temp_dir().join(format!("blubber-codegen-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let in_json = tmp.join("blubber-schema.json");
    let out_ts = tmp.join("schema.ts");
    let out_json = tmp.join("normalized.json");
    let out_codama = tmp.join("codama.ts");

    let exported = export_schema_json(&[KitchenSink::META, ExplicitVault::META]).unwrap();
    fs::write(&in_json, &exported).unwrap();

    let bin = PathBuf::from(env!("CARGO_BIN_EXE_blubber-codegen"));
    let status = Command::new(&bin)
        .args([
            "--kit",
            "--out-ts",
            out_ts.to_str().unwrap(),
            "--out-json",
            out_json.to_str().unwrap(),
            "--out-codama",
            out_codama.to_str().unwrap(),
            "--codama-schema-import",
            "./schema.js",
            in_json.to_str().unwrap(),
        ])
        .status()
        .expect("run blubber-codegen");
    assert!(status.success());

    // --check passes when up to date.
    let check_ok = Command::new(&bin)
        .args([
            "--check",
            "--kit",
            "--out-ts",
            out_ts.to_str().unwrap(),
            "--out-json",
            out_json.to_str().unwrap(),
            "--out-codama",
            out_codama.to_str().unwrap(),
            "--codama-schema-import",
            "./schema.js",
            in_json.to_str().unwrap(),
        ])
        .status()
        .expect("run blubber-codegen --check");
    assert!(check_ok.success());

    // --check fails when generated output is tampered with.
    fs::write(&out_ts, "// tampered\n").unwrap();
    let check_fail = Command::new(&bin)
        .args([
            "--check",
            "--kit",
            "--out-ts",
            out_ts.to_str().unwrap(),
            in_json.to_str().unwrap(),
        ])
        .status()
        .expect("run tampered --check");
    assert!(!check_fail.success());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn load_schema_json_rejects_tampered_and_invalid_ir() {
    let valid = export_schema_json(&[ExplicitVault::META]).unwrap();

    // 1. Unsupported version.
    let bad_ver = valid.replace("\"version\": 1", "\"version\": 99");
    assert!(load_schema_json(&bad_ver).is_err());

    // 2. Tampered discriminator_hex.
    let mut val: serde_json::Value = serde_json::from_str(&valid).unwrap();
    val["accounts"][0]["discriminator_hex"] = serde_json::json!("0000000000000000");
    assert!(load_schema_json(&val.to_string()).is_err());

    // 3. Tampered min_account_len.
    let mut val: serde_json::Value = serde_json::from_str(&valid).unwrap();
    val["accounts"][0]["min_account_len"] = serde_json::json!(9999);
    assert!(load_schema_json(&val.to_string()).is_err());

    // 4. Tampered fixed_prefix_len.
    let mut val: serde_json::Value = serde_json::from_str(&valid).unwrap();
    val["accounts"][0]["fixed_prefix_len"] = serde_json::json!(12);
    assert!(load_schema_json(&val.to_string()).is_err());

    // 5. Unresolved Ref.
    let missing_ref = r#"{
      "version": 1,
      "types": [],
      "accounts": [{
        "name": "Broken",
        "namespace": "account:Broken",
        "semantic_epoch": 0,
        "discriminator_hex": "0000000000000000",
        "min_account_len": 12,
        "fixed_prefix_len": 12,
        "depth": 2,
        "fields": [{ "name": "x", "ty": { "kind": "ref", "name": "Missing" } }]
      }]
    }"#;
    assert!(load_schema_json(missing_ref).is_err());

    // 6. Cyclic type reference.
    let cyclic = r#"{
      "version": 1,
      "types": [{
        "name": "Loop",
        "fixed": false,
        "kind": {
          "type": "struct",
          "fields": [{ "name": "next", "ty": { "kind": "option", "child": { "kind": "ref", "name": "Loop" } } }]
        }
      }],
      "accounts": []
    }"#;
    assert!(load_schema_json(cyclic).is_err());
}

mod v1_mod {
    use blubber::prelude::*;

    #[blubber::account(namespace = "v1:Queue")]
    pub struct Queue {
        pub authority: Address,
        pub values: List<u64>,
    }
}

mod v2_mod {
    use blubber::prelude::*;

    #[blubber::account(namespace = "v2:Queue")]
    pub struct Queue {
        pub authority: Address,
        pub label: Str,
        pub values: List<u64>,
    }
}

mod epoch0_mod {
    #[blubber::account(namespace = "app:Ledger", semantic_epoch = 0)]
    pub struct Ledger {
        pub total: u64,
    }
}

mod epoch1_mod {
    use blubber::prelude::*;

    #[blubber::account(namespace = "app:Ledger", semantic_epoch = 1)]
    pub struct Ledger {
        pub total: u64,
        pub memo: Str,
    }
}

#[test]
fn duplicate_bare_account_names_disambiguate_by_namespace_and_roundtrip() {
    let json = export_schema_json(&[
        v1_mod::Queue::META,
        v2_mod::Queue::META,
        epoch0_mod::Ledger::META,
        epoch1_mod::Ledger::META,
    ])
    .expect("export disambiguated schema json");

    let doc = load_schema_json(&json).expect("load disambiguated schema json");
    let exports: Vec<&str> = doc.accounts.iter().map(|a| a.export_name()).collect();
    assert_eq!(
        exports,
        vec!["V1Queue", "V2Queue", "AppLedgerEpoch0", "AppLedgerEpoch1"]
    );

    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: true,
        },
    );
    let codama = emit_codama_adapter(&doc, "./schema.ts");

    assert!(ts.contains("export const V1Queue = b.account('v1:Queue',"));
    assert!(ts.contains("export const V2Queue = b.account('v2:Queue',"));
    assert!(ts.contains("export const AppLedgerEpoch0 = b.account('app:Ledger',"));
    assert!(ts.contains("export const AppLedgerEpoch1 = b.account('app:Ledger',"));
    assert!(ts.contains("export const AccountsRegistry = b.registry([V1Queue, V2Queue, AppLedgerEpoch0, AppLedgerEpoch1]);"));
    assert!(codama.contains("getV1QueueDataCodec"));
    assert!(codama.contains("getV2QueueDataCodec"));
    assert!(codama.contains("getAppLedgerEpoch0DataCodec"));
    assert!(codama.contains("getAppLedgerEpoch1DataCodec"));

    let mut v1_buf = [0u8; 256];
    let v1_len = v1_mod::Queue::init(
        &mut v1_buf,
        v1_mod::QueueInit {
            authority: Address::new_from_array([1u8; 32]),
            values: &[10, 20],
        },
    )
    .unwrap();
    let v1_bytes = &v1_buf[..v1_len as usize];

    let mut v2_buf = [0u8; 256];
    let v2_len = v2_mod::Queue::init(
        &mut v2_buf,
        v2_mod::QueueInit {
            authority: Address::new_from_array([2u8; 32]),
            label: "v2",
            values: &[30],
        },
    )
    .unwrap();
    let v2_bytes = &v2_buf[..v2_len as usize];

    let runner = format!(
        r#"
import assert from 'node:assert/strict';
import {{ AccountsRegistry, V1Queue, V2Queue, AppLedgerEpoch0, AppLedgerEpoch1 }} from './schema.ts';
import {{ getV1QueueDataCodec, getV2QueueDataCodec }} from './hooked.ts';

const v1Wire = new Uint8Array({v1_wire:?});
const v2Wire = new Uint8Array({v2_wire:?});

assert.equal(AccountsRegistry.identify(v1Wire), 'v1:Queue');
assert.equal(AccountsRegistry.identify(v2Wire), 'v2:Queue');

const d1 = V1Queue.decode(v1Wire);
assert.deepEqual(d1.values, [10n, 20n]);
assert.deepEqual(V1Queue.encode(d1), v1Wire);

const d2 = V2Queue.decode(v2Wire);
assert.equal(d2.label, 'v2');
assert.deepEqual(d2.values, [30n]);
assert.deepEqual(V2Queue.encode(d2), v2Wire);

assert.deepEqual(getV1QueueDataCodec().encode(getV1QueueDataCodec().decode(v1Wire)), v1Wire);
assert.deepEqual(getV2QueueDataCodec().encode(getV2QueueDataCodec().decode(v2Wire)), v2Wire);

const e0 = AppLedgerEpoch0.encode({{ total: 7n }});
const e1 = AppLedgerEpoch1.encode({{ total: 9n, memo: 'hi' }});
assert.notDeepEqual(e0.subarray(0, 8), e1.subarray(0, 8));
assert.equal(AppLedgerEpoch0.decode(e0).total, 7n);
assert.equal(AppLedgerEpoch1.decode(e1).memo, 'hi');
"#,
        v1_wire = v1_bytes,
        v2_wire = v2_bytes,
    );

    run_ts_e2e("disambiguate", &ts, Some(&codama), &runner);
}

#[test]
fn duplicate_identity_is_rejected_by_export_and_loader() {
    assert!(export_schema_json(&[v1_mod::Queue::META, v1_mod::Queue::META]).is_err());

    let single = export_schema_json(&[v1_mod::Queue::META]).unwrap();
    let mut parsed: serde_json::Value = serde_json::from_str(&single).unwrap();
    let dup = parsed["accounts"][0].clone();
    parsed["accounts"].as_array_mut().unwrap().push(dup);
    assert!(load_schema_json(&parsed.to_string()).is_err());
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn run_ts_e2e(label: &str, schema_ts: &str, codama_ts: Option<&str>, runner_ts: &str) {
    let dir = std::env::temp_dir().join(format!(
        "blubber-codegen-e2e-{label}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    fs::write(dir.join("schema.ts"), schema_ts).unwrap();
    if let Some(codama) = codama_ts {
        fs::write(dir.join("hooked.ts"), codama).unwrap();
    }
    fs::write(dir.join("run.ts"), runner_ts).unwrap();
    fs::write(dir.join("package.json"), r#"{"type":"module"}"#).unwrap();

    let pkg = ts_client_dir();
    let nm = dir.join("node_modules");
    fs::create_dir_all(&nm).unwrap();
    std::os::unix::fs::symlink(&pkg, nm.join("blubber-client")).unwrap();
    std::os::unix::fs::symlink(pkg.join("node_modules/@solana"), nm.join("@solana")).unwrap();

    fs::write(
        dir.join("tsconfig.json"),
        serde_json::json!({
            "compilerOptions": {
                "target": "ES2024",
                "module": "NodeNext",
                "moduleResolution": "NodeNext",
                "strict": true,
                "exactOptionalPropertyTypes": true,
                "erasableSyntaxOnly": true,
                "allowImportingTsExtensions": true,
                "noEmit": true,
                "skipLibCheck": true,
                "typeRoots": [pkg.join("node_modules/@types")]
            },
            "include": ["*.ts"]
        })
        .to_string(),
    )
    .unwrap();

    let tsc = pkg.join("node_modules/.bin/tsc");
    let tsc_out = Command::new(&tsc)
        .args([
            "--noEmit",
            "-p",
            dir.join("tsconfig.json").to_str().unwrap(),
        ])
        .current_dir(&dir)
        .output()
        .expect("run tsc");
    assert!(
        tsc_out.status.success(),
        "tsc --noEmit failed for {label}:\n{}\n{}",
        String::from_utf8_lossy(&tsc_out.stdout),
        String::from_utf8_lossy(&tsc_out.stderr)
    );

    let node_out = Command::new("node")
        .arg(dir.join("run.ts"))
        .current_dir(&dir)
        .output()
        .expect("run node");
    assert!(
        node_out.status.success(),
        "node runtime E2E failed for {label}:\n{}\n{}",
        String::from_utf8_lossy(&node_out.stdout),
        String::from_utf8_lossy(&node_out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn load_schema_json_rejects_derived_ts_symbol_collisions_and_reserved_idents() {
    #[blubber::account]
    pub struct Order {
        pub amount: u64,
    }
    #[blubber::account]
    pub struct OrderFixedPrefix {
        pub amount: u64,
    }
    #[blubber::record]
    pub struct QueueData {
        pub x: u64,
    }
    #[blubber::account]
    pub struct Queue {
        pub item: QueueData,
    }

    // Account `Order` emits `decodeOrderFixedPrefix`, colliding with `OrderFixedPrefix`!
    // Wait: `decodeOrderFixedPrefix` collides with `decode` + `OrderFixedPrefix`!
    let json_prefix = export_schema_json(&[Order::META, OrderFixedPrefix::META]).unwrap();
    let err_prefix = load_schema_json(&json_prefix).unwrap_err();
    assert!(
        err_prefix.to_string().contains("decodeOrderFixedPrefix"),
        "expected derived helper collision error, got: {err_prefix}"
    );

    // Account `Queue` emits `QueueData` (account data type), colliding with named type `QueueData`!
    let json_data = export_schema_json(&[Queue::META]).unwrap();
    let err_data = load_schema_json(&json_data).unwrap_err();
    assert!(
        err_data.to_string().contains("QueueData"),
        "expected QueueData collision error, got: {err_data}"
    );

    // Reserved JS/TS identifier (`Uint8Array`, `class`, TS type keywords, and `--kit` imports) are rejected.
    let valid = export_schema_json(&[Order::META]).unwrap();
    for bad in [
        "class",
        "Uint8Array",
        "r#type",
        "any",
        "unknown",
        "string",
        "EncodedAccount",
        "decodeBlubberAccount",
    ] {
        let mut val: serde_json::Value = serde_json::from_str(&valid).unwrap();
        val["accounts"][0]["name"] = serde_json::json!(bad);
        let err = load_schema_json(&val.to_string()).unwrap_err();
        assert!(
            err.to_string().contains("TypeScript identifier"),
            "expected invalid/reserved TS identifier error for `{bad}`, got: {err}"
        );
    }

    // Duplicate struct field names and forbidden enum variant `__kind` field are rejected.
    let dup_field_json = r#"{
      "version": 1,
      "types": [],
      "accounts": [{
        "name": "DupAcct",
        "namespace": "account:DupAcct",
        "semantic_epoch": 0,
        "discriminator_override": null,
        "discriminator_hex": "0000000000000000",
        "min_account_len": 28,
        "fixed_prefix_len": 28,
        "depth": 1,
        "docs": [],
        "fields": [
          { "name": "x", "docs": [], "ty": { "kind": "u64" } },
          { "name": "x", "docs": [], "ty": { "kind": "u64" } }
        ]
      }]
    }"#;
    let err_dup = load_schema_json(dup_field_json).unwrap_err();
    assert!(
        err_dup.to_string().contains("duplicate field"),
        "expected duplicate field error, got: {err_dup}"
    );

    let kind_variant_json = r#"{
      "version": 1,
      "types": [{
        "name": "BadEnum",
        "fixed": false,
        "docs": [],
        "kind": {
          "type": "enum",
          "padded": false,
          "variants": [{
            "name": "One",
            "tag": 0,
            "docs": [],
            "payload": {
              "kind": "struct",
              "fields": [{ "name": "__kind", "docs": [], "ty": { "kind": "u8" } }]
            }
          }]
        }
      }],
      "accounts": []
    }"#;
    let err_kind = load_schema_json(kind_variant_json).unwrap_err();
    assert!(
        err_kind.to_string().contains("forbidden field name"),
        "expected forbidden __kind field error, got: {err_kind}"
    );

    // Multi-account AccountsRegistry collision with a named type is rejected.
    let mut reg_val: serde_json::Value = serde_json::from_str(&valid).unwrap();
    reg_val["types"] = serde_json::json!([{
      "name": "AccountsRegistry",
      "fixed": true,
      "docs": [],
      "kind": {
        "type": "struct",
        "fields": [{ "name": "x", "docs": [], "ty": { "kind": "u8" } }]
      }
    }]);
    let mut second = reg_val["accounts"][0].clone();
    second["name"] = serde_json::json!("OrderTwo");
    second["namespace"] = serde_json::json!("account:OrderTwo");
    reg_val["accounts"].as_array_mut().unwrap().push(second);
    let err_reg = load_schema_json(&reg_val.to_string()).unwrap_err();
    assert!(
        err_reg.to_string().contains("AccountsRegistry"),
        "expected AccountsRegistry collision error, got: {err_reg}"
    );

    // Codama adapter derived export collisions (`get<Name>DataDecoder`, etc.) are rejected.
    let mut codama_val: serde_json::Value = serde_json::from_str(&valid).unwrap();
    let mut colliding = codama_val["accounts"][0].clone();
    colliding["name"] = serde_json::json!("getOrderDataDecoder");
    colliding["namespace"] = serde_json::json!("account:getOrderDataDecoder");
    codama_val["accounts"]
        .as_array_mut()
        .unwrap()
        .push(colliding);
    let err_codama = load_schema_json(&codama_val.to_string()).unwrap_err();
    assert!(
        err_codama.to_string().contains("getOrderDataDecoder"),
        "expected Codama collision error, got: {err_codama}"
    );

    // TypeScript utility/strict-mode/operator reserved names are rejected.
    for bad in [
        "ReturnType",
        "eval",
        "arguments",
        "keyof",
        "unique",
        "infer",
        "readonly",
    ] {
        let bad_json = format!(
            r#"{{
              "version": 1,
              "types": [{{
                "name": "{bad}",
                "fixed": true,
                "docs": [],
                "kind": {{
                  "type": "struct",
                  "fields": [{{ "name": "x", "docs": [], "ty": {{ "kind": "u8" }} }}]
                }}
              }}],
              "accounts": []
            }}"#
        );
        let err = load_schema_json(&bad_json).unwrap_err();
        assert!(
            err.to_string().contains("reserved"),
            "expected reserved error for {bad}, got: {err}"
        );
    }
}

#[test]
fn multi_field_tuple_enums_roundtrip_rust_codegen_tsc_and_node() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
    #[repr(u8)]
    pub enum EqualFixedTuple {
        First(u16, u16) = 0,
        Second(u32) = 1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
    #[blubber(padded)]
    #[repr(u8)]
    pub enum FixedTuple {
        Empty = 0,
        Pair(u16, bool) = 1,
        Wide(u32, u16) = 3,
    }

    #[blubber::record]
    #[repr(u8)]
    pub enum VarTuple {
        Idle = 0,
        Single(u16) = 1,
        Mixed(#[blubber(accessor = "code")] u16, Str, bool) = 2,
        NamedF { f0: u16, f1: Str } = 4,
    }

    #[blubber::account(namespace = "qa:multi-tuple")]
    pub struct MultiTupleAccount {
        pub eq_t: EqualFixedTuple,
        pub fixed_t: FixedTuple,
        pub var_t: VarTuple,
        pub nested: List<VarTuple>,
    }

    let json =
        export_schema_json(&[MultiTupleAccount::META]).expect("export multi-tuple schema JSON");
    let doc = load_schema_json(&json).expect("valid multi-tuple schema JSON");
    let ts = emit_typescript(&doc, &TsEmitOptions::default());
    assert!(
        ts.contains("b.tuple('First', 0, b.u16(), b.u16())"),
        "expected unpadded equal-width multi-tuple emission, got:\n{ts}"
    );
    assert!(
        ts.contains("b.tuple('Pair', 1, b.u16(), b.bool())"),
        "expected fixed multi-tuple b.tuple emission, got:\n{ts}"
    );
    assert!(
        ts.contains("b.tuple('Mixed', 2, b.u16(), b.str(), b.bool())"),
        "expected variable multi-tuple b.tuple emission, got:\n{ts}"
    );
    assert!(
        ts.contains("b.variant('NamedF', 4, {\n    f0: b.u16(),\n    f1: b.str(),\n  })"),
        "expected named f0/f1 struct variant emission alongside tuple variants, got:\n{ts}"
    );

    // Encode account bytes from Rust and verify exact TS decode + view + JSON + discriminator match!
    let nested_items = [
        VarTupleInit::NamedF { f0: 7, f1: "named" },
        VarTupleInit::Mixed(9, "nested", false),
    ];
    let init = MultiTupleAccountInit {
        eq_t: EqualFixedTuple::First(0x0102, 0x0304),
        fixed_t: FixedTuple::Pair(0x1234, true),
        var_t: VarTupleInit::Mixed(0x0506, "hello", true),
        nested: &nested_items,
    };
    let mut rust_bytes = vec![0u8; 128];
    let used = MultiTupleAccount::init(&mut rust_bytes, init).unwrap() as usize;
    rust_bytes.truncate(used);

    let hex_bytes: String = rust_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let runner = format!(
        r#"import assert from 'node:assert/strict';
import {{ viewAccount }} from 'blubber-client/view';
import {{ toJsonValue, fromJsonValue }} from 'blubber-client/json';
import {{ MultiTupleAccount }} from './schema.ts';
const rustBytes = Uint8Array.from(Buffer.from('{hex_bytes}', 'hex'));
const decoded = MultiTupleAccount.decode(rustBytes);
assert.deepEqual(decoded.eq_t, {{ __kind: 'First', 0: 0x0102, 1: 0x0304 }});
assert.deepEqual(decoded.fixed_t, {{ __kind: 'Pair', 0: 0x1234, 1: true }});
assert.deepEqual(decoded.var_t, {{ __kind: 'Mixed', 0: 0x0506, 1: 'hello', 2: true }});
assert.deepEqual(decoded.nested, [
  {{ __kind: 'NamedF', f0: 7, f1: 'named' }},
  {{ __kind: 'Mixed', 0: 9, 1: 'nested', 2: false }},
]);
const reencoded = MultiTupleAccount.encode(decoded);
assert.deepEqual(reencoded, rustBytes);
const view = viewAccount(MultiTupleAccount, rustBytes);
assert.deepEqual(view.get('eq_t'), decoded.eq_t);
assert.deepEqual(view.get('var_t'), decoded.var_t);
assert.equal(view.get('nested').len, 2);
assert.deepEqual(view.get('nested').get(0), decoded.nested[0]);
assert.deepEqual(view.get('nested').get(1), decoded.nested[1]);
const roundtripJson = fromJsonValue(MultiTupleAccount, toJsonValue(MultiTupleAccount, decoded));
assert.deepEqual(roundtripJson, decoded);
"#
    );
    run_ts_e2e("multi-tuple", &ts, None, &runner);

    // Reject hand-crafted JSON IR with JS array-index field names in regular structs or out-of-order variant structs.
    let bad_struct_ir = r#"{
      "version": 1,
      "types": [{
        "name": "BadStruct",
        "fixed": true,
        "docs": [],
        "kind": {
          "type": "struct",
          "fields": [
            { "name": "flag", "docs": [], "ty": { "kind": "bool" } },
            { "name": "0", "docs": [], "ty": { "kind": "u8" } }
          ]
        }
      }],
      "accounts": []
    }"#;
    let err = load_schema_json(bad_struct_ir).unwrap_err();
    assert!(
        err.to_string().contains("JS array-index"),
        "unexpected error: {err}"
    );

    let bad_variant_ir = r#"{
      "version": 1,
      "types": [{
        "name": "BadEnum",
        "fixed": false,
        "docs": [],
        "kind": {
          "type": "enum",
          "padded": false,
          "variants": [{
            "name": "Swapped",
            "tag": 0,
            "docs": [],
            "payload": {
              "kind": "struct",
              "fields": [
                { "name": "1", "docs": [], "ty": { "kind": "u8" } },
                { "name": "0", "docs": [], "ty": { "kind": "bool" } }
              ]
            }
          }]
        }
      }],
      "accounts": []
    }"#;
    let err2 = load_schema_json(bad_variant_ir).unwrap_err();
    assert!(
        err2.to_string().contains("JS array-index"),
        "unexpected error: {err2}"
    );
}
