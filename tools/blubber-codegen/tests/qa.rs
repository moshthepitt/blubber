#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use blubber::{Address, FixedOption, List, Map, SliceStore, Str};
use blubber_codegen::{
    assert_ts_contract, emit_codama_adapter, emit_typescript, format_hex, parse_paths,
    parse_sources, FieldDef, NamedType, NamedTypeKind, SchemaDocument, SchemaType, TsEmitOptions,
    TypeEnv, VariantDef, VariantPayload, SCHEMA_IR_VERSION,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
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
// 1. Live compiled Rust schemas for zero-circularity rustc <-> codegen parity
// ---------------------------------------------------------------------------

type BasisPoints = u16;
type Hash32 = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
struct FixedPair {
    flag: bool,
    bps: BasisPoints,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
enum EqualFixedEnum {
    A = 0,
    B = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
enum PaddedFixedEnum {
    Empty = 0,
    Small(u8) = 2,
    Big { x: u64, y: u16 } = 0x0A,
}

#[blubber::schema]
#[repr(u8)]
enum VarAction {
    Idle = 0,
    SingleNamed { amount: u64 } = 3,
    TupleNote(Str) = 5,
    Transfer { to: Address, memo: Option<Str> } = 9,
}

#[blubber::schema]
struct NestedItem {
    label: Str,
    nested_opt: Option<Option<u32>>,
    fixed_opt: FixedOption<u64>,
    nested_fixed_opt: FixedOption<FixedOption<u8>>,
}

#[blubber::schema(account, namespace = "qa:KitchenSink", semantic_epoch = 7)]
struct KitchenSink {
    owner: Address,
    digest: Hash32,
    tag7: [u8; 7],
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
    f32_v: f32,
    f64_v: f64,
    pair: FixedPair,
    eq_enum: EqualFixedEnum,
    pad_enum: PaddedFixedEnum,
    action: VarAction,
    items: List<NestedItem>,
    blob: List<u8>,
    balances: Map<Address, u64>,
    labels: Map<i16, Str>,
    note: Str,
}

#[blubber::schema(account, discriminator = [0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4])]
struct ExplicitDiscAccount {
    flag: bool,
    value: u32,
}

const KITCHEN_SINK_SRC: &str = r#"
use blubber::{Address, FixedOption, List, Map, Str};

type BasisPoints = u16;
type Hash32 = [u8; 32];

/// Fixed pair doc.
#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
pub struct FixedPair {
    pub flag: bool,
    pub bps: BasisPoints,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
pub enum EqualFixedEnum {
    A = 0,
    B = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
pub enum PaddedFixedEnum {
    Empty = 0,
    Small(u8) = 2,
    Big { x: u64, y: u16 } = 0x0A,
}

#[blubber::schema]
#[repr(u8)]
pub enum VarAction {
    Idle = 0,
    SingleNamed { amount: u64 } = 3,
    TupleNote(Str) = 5,
    Transfer { to: Address, memo: Option<Str> } = 9,
}

#[blubber::schema]
pub struct NestedItem {
    pub label: Str,
    pub nested_opt: Option<Option<u32>>,
    pub fixed_opt: FixedOption<u64>,
    pub nested_fixed_opt: FixedOption<FixedOption<u8>>,
}

/// Kitchen sink account doc.
#[blubber::schema(account, namespace = "qa:KitchenSink", semantic_epoch = 7)]
pub struct KitchenSink {
    pub owner: Address,
    pub digest: Hash32,
    pub tag7: [u8; 7],
    pub u8_v: u8,
    pub u16_v: u16,
    pub u32_v: u32,
    pub u64_v: u64,
    pub u128_v: u128,
    pub i8_v: i8,
    pub i16_v: i16,
    pub i32_v: i32,
    pub i64_v: i64,
    pub i128_v: i128,
    pub f32_v: f32,
    pub f64_v: f64,
    pub pair: FixedPair,
    pub eq_enum: EqualFixedEnum,
    pub pad_enum: PaddedFixedEnum,
    pub action: VarAction,
    pub items: List<NestedItem>,
    pub blob: List<u8>,
    pub balances: Map<Address, u64>,
    pub labels: Map<i16, Str>,
    pub note: Str,
}

#[blubber::schema(account, discriminator = [0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4])]
pub struct ExplicitDiscAccount {
    pub flag: bool,
    pub value: u32,
}

#[cfg(test)]
mod ignored_tests {
    #[blubber::schema(account)]
    pub struct ShouldBeIgnored {
        pub x: u64,
    }
}
"#;

#[test]
fn kitchen_sink_matches_rustc_bit_for_bit_and_roundtrips_in_node() {
    let doc = parse_sources(&[KITCHEN_SINK_SRC]).expect("parse kitchen sink");
    assert_eq!(doc.version, SCHEMA_IR_VERSION);
    assert_eq!(doc.accounts.len(), 2, "cfg(test) account must be ignored");

    // 1. Exact bit-for-bit wire descriptor & contract match against rustc's blubber-derive!
    let env = TypeEnv::new(&doc.types).unwrap();
    let ks_acct = doc
        .accounts
        .iter()
        .find(|a| a.name == "KitchenSink")
        .unwrap();
    let desc = env.encode_struct_wire_descriptor(&ks_acct.fields).unwrap();
    assert_eq!(desc.as_slice(), KitchenSink::WIRE_DESCRIPTOR_BYTES);
    assert_eq!(
        ks_acct.discriminator_hex,
        format_hex(&KitchenSink::DISCRIMINATOR)
    );
    assert_eq!(ks_acct.min_account_len, KitchenSink::MIN_ACCOUNT_LEN);

    let ed_acct = doc
        .accounts
        .iter()
        .find(|a| a.name == "ExplicitDiscAccount")
        .unwrap();
    assert_eq!(
        ed_acct.discriminator_hex,
        format_hex(&ExplicitDiscAccount::DISCRIMINATOR)
    );
    assert_eq!(
        ed_acct.min_account_len,
        ExplicitDiscAccount::MIN_ACCOUNT_LEN
    );

    // 2. Emit TS (with --kit) + Codama adapter + JSON IR.
    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: true,
        },
    );
    let codama = emit_codama_adapter(&doc, "./schema.ts");

    // 3. Zero-circularity assert_ts_contract checks against rustc constants.
    assert_ts_contract::<KitchenSink>(&ts).expect("KitchenSink contract match");
    assert_ts_contract::<ExplicitDiscAccount>(&ts).expect("ExplicitDiscAccount contract match");

    // Tampered discriminator or minAccountLen must fail loudly.
    let tampered = ts.replace(&ks_acct.discriminator_hex, "0000000000000001");
    assert!(assert_ts_contract::<KitchenSink>(&tampered).is_err());
    let tampered_len = ts.replace(
        &format!("minAccountLen: {}", ks_acct.min_account_len),
        "minAccountLen: 9999",
    );
    assert!(assert_ts_contract::<KitchenSink>(&tampered_len).is_err());

    // 4. Encode a REAL account buffer in Rust using blubber::SliceStore, then decode & re-encode
    // it in Node using the GENERATED schema.ts + blubber-client + tsc --noEmit!
    let mut buf = vec![0u8; 4096];
    let mut store = SliceStore::new(&mut buf);
    let owner = Address::new_from_array([7u8; 32]);
    let to_addr = Address::new_from_array([9u8; 32]);
    let items_init = [NestedItemInit {
        label: "alpha",
        nested_opt: Some(None),
        fixed_opt: FixedOption::some(42),
        nested_fixed_opt: FixedOption::some(FixedOption::none()),
    }];
    let balances_init = [(owner, 123_456u64)];
    let labels_init = [(-5i16, "neg"), (10i16, "pos")];
    let edit = KitchenSink::initialize(
        &mut store,
        KitchenSinkInit {
            owner,
            digest: [0xAB; 32],
            tag7: [1, 2, 3, 4, 5, 6, 7],
            u8_v: 250,
            u16_v: 60_000,
            u32_v: 3_000_000_000,
            u64_v: 9_000_000_000_000,
            u128_v: 1u128 << 100,
            i8_v: -42,
            i16_v: -12_345,
            i32_v: -1_000_000,
            i64_v: -9_000_000_000_000,
            i128_v: -(1i128 << 100),
            f32_v: 1.5,
            f64_v: -2.25,
            pair: FixedPair {
                flag: true,
                bps: 250,
            },
            eq_enum: EqualFixedEnum::B,
            pad_enum: PaddedFixedEnum::Big { x: 99, y: 7 },
            action: VarActionInit::Transfer {
                to: to_addr,
                memo: Some("hi"),
            },
            items: &items_init,
            blob: &[0xDE, 0xAD],
            balances: &balances_init,
            labels: &labels_init,
            note: "kitchen",
        },
    )
    .expect("initialize KitchenSink");
    let commit = edit.commit().expect("commit KitchenSink");
    let rust_bytes = &buf[..commit.used_len as usize];
    let rust_hex = format_hex(rust_bytes);

    run_ts_e2e(
        "kitchen-sink",
        &ts,
        Some(&codama),
        &format!(
            r#"
import assert from 'node:assert/strict';
import {{ KitchenSink, ExplicitDiscAccount, AccountsRegistry }} from './schema.ts';
import {{ viewBlubberAccount }} from 'blubber-client/kit';
import {{ getKitchenSinkDataCodec }} from './hooked.ts';

const hex = '{rust_hex}';
const bytes = Uint8Array.from(hex.match(/../g)!, (h) => parseInt(h, 16));
const decoded = KitchenSink.decode(bytes);
assert.equal(decoded.u64_v, 9000000000000n);
assert.equal(decoded.i128_v, -(1n << 100n));
assert.deepEqual(decoded.pair, {{ flag: true, bps: 250 }});
assert.deepEqual(decoded.eq_enum, {{ __kind: 'B' }});
assert.deepEqual(decoded.pad_enum, {{ __kind: 'Big', x: 99n, y: 7 }});
assert.equal(decoded.action.__kind, 'Transfer');
assert.equal(decoded.items[0].nested_opt.__option, 'Some');
assert.equal(decoded.items[0].nested_opt.value, null);
assert.equal(decoded.items[0].fixed_opt, 42n);
assert.deepEqual(decoded.items[0].nested_fixed_opt, {{ __option: 'Some', value: null }});
assert.deepEqual(decoded.blob, new Uint8Array([0xde, 0xad]));
assert.equal(decoded.note, 'kitchen');

// Re-encode in TS must equal Rust bytes bit-for-bit!
assert.deepEqual(KitchenSink.encode(decoded), bytes);

// Registry and Codama adapter codec must decode identically!
assert.equal(AccountsRegistry.identify(bytes), 'qa:KitchenSink');
assert.deepEqual(getKitchenSinkDataCodec().decode(bytes), decoded);

// Zero-copy view via canonical viewBlubberAccount works without generated wrapper duplication!
const prog = '11111111111111111111111111111111' as never;
const viewed = viewBlubberAccount(
  {{ address: prog, data: bytes, executable: false, lamports: 1n as never, programAddress: prog, space: BigInt(bytes.length) }},
  KitchenSink,
  {{ programAddress: prog }},
);
assert.equal(viewed.data.get('u64_v'), 9000000000000n);
assert.equal(viewed.data.get('note'), 'kitchen');
assert.equal(viewed.data.get('labels').get(-5), 'neg');
assert.equal(viewed.data.get('labels').get(10), 'pos');

// Explicit discriminator account round-trip.
const edBytes = ExplicitDiscAccount.encode({{ flag: true, value: 77 }});
assert.equal(AccountsRegistry.identify(edBytes), 'account:ExplicitDiscAccount');
assert.deepEqual(ExplicitDiscAccount.decode(edBytes), {{ flag: true, value: 77 }});
"#
        ),
    );
}

#[test]
fn real_demo_and_quickstart_programs_compile_and_decode_demo_hex() {
    let demo_path = repo_root().join("programs/blubber-demo/src/state.rs");
    let demo_doc = parse_paths(&[demo_path]).expect("parse blubber-demo");
    assert_eq!(demo_doc.accounts.len(), 1);
    let my_acct = &demo_doc.accounts[0];
    assert_eq!(my_acct.name, "MyAccount");
    assert_eq!(my_acct.discriminator_hex, "2ffd820243a58b8d");
    assert_eq!(my_acct.min_account_len, 92);

    let demo_ts = emit_typescript(
        &demo_doc,
        &TsEmitOptions {
            emit_kit_helpers: true,
        },
    );
    let demo_codama = emit_codama_adapter(&demo_doc, "./schema.ts");
    let demo_hex = fs::read_to_string(repo_root().join("crates/blubber/tests/fixtures/demo.hex"))
        .expect("read demo.hex")
        .split_whitespace()
        .collect::<String>();

    run_ts_e2e(
        "blubber-demo",
        &demo_ts,
        Some(&demo_codama),
        &format!(
            r#"
import assert from 'node:assert/strict';
import {{ MyAccount }} from './schema.ts';
import {{ getMyAccountDataCodec }} from './hooked.ts';

const hex = '{demo_hex}';
const bytes = Uint8Array.from(hex.match(/../g)!, (h) => parseInt(h, 16));
const decoded = MyAccount.decode(bytes);
assert.equal(decoded.counter, 1n);
assert.equal(decoded.note, 'ok');
assert.deepEqual(decoded.records, [{{ name: 'A', tags: [7, 9] }}]);
assert.deepEqual(decoded.limits, {{ enabled: true, limit: 2 }});
assert.deepEqual(MyAccount.encode(decoded), bytes.subarray(0, MyAccount.decodeEnvelope(bytes).usedLen));
assert.deepEqual(getMyAccountDataCodec().decode(bytes), decoded);
"#
        ),
    );

    let qs_path = repo_root().join("programs/blubber-quickstart/src/lib.rs");
    let qs_doc = parse_paths(&[qs_path]).expect("parse blubber-quickstart");
    assert_eq!(qs_doc.accounts.len(), 1);
    assert_eq!(qs_doc.accounts[0].name, "Queue");
    assert_eq!(qs_doc.accounts[0].discriminator_hex, "cbb2afe96ff51a18");
    assert_eq!(qs_doc.accounts[0].min_account_len, 48);
}

#[test]
fn matches_all_non_custom_identity_vectors_bit_for_bit() {
    let raw = fs::read_to_string(repo_root().join("verification/identity-vectors.json"))
        .expect("read identity-vectors.json");
    let json: serde_json::Value = serde_json::from_str(&raw).expect("parse identity-vectors.json");

    let mut checked = 0usize;
    for section in ["vectors", "enum_vectors", "fixed_option_vectors"] {
        let Some(arr) = json.get(section).and_then(|v| v.as_array()) else {
            continue;
        };
        for vec_entry in arr {
            let Some(wire) = vec_entry.get("wire") else {
                continue;
            };
            if contains_custom(wire) {
                continue;
            }
            let mut named_types = Vec::new();
            let root_ty = ast_to_schema_type(wire, &mut named_types);
            let env = TypeEnv::new(&named_types).unwrap();
            let desc_bytes = env.encode_wire_descriptor(&root_ty).unwrap();
            let expected_desc = vec_entry["descriptor_hex"].as_str().unwrap();
            assert_eq!(
                format_hex(&desc_bytes),
                expected_desc,
                "descriptor_hex mismatch on vector `{}`",
                vec_entry["name"]
            );
            if let Some(override_arr) = vec_entry.get("override").and_then(|v| v.as_array()) {
                let bytes: Vec<u8> = override_arr
                    .iter()
                    .map(|b| u8::try_from(b.as_u64().unwrap()).unwrap())
                    .collect();
                assert_eq!(
                    format_hex(&bytes),
                    vec_entry["identity_hex"].as_str().unwrap(),
                    "override identity_hex mismatch on vector `{}`",
                    vec_entry["name"]
                );
            } else if let Some(expected_id) = vec_entry.get("identity_hex").and_then(|v| v.as_str())
            {
                let ns = vec_entry["namespace"].as_str().unwrap();
                let epoch = vec_entry["epoch"].as_u64().unwrap() as u32;
                let disc = blubber::identity::account_identity(ns, epoch, &desc_bytes);
                assert_eq!(
                    format_hex(&disc),
                    expected_id,
                    "identity_hex mismatch on vector `{}`",
                    vec_entry["name"]
                );
            }
            checked += 1;
        }
    }
    assert!(
        checked >= 35,
        "expected >= 35 identity vectors checked, got {checked}"
    );
}

#[test]
fn codegen_codama_adapter_works_end_to_end_with_patched_renderers_js() {
    let Some(codama_dist) = repo_root()
        .parent()
        .map(|p| p.join("codama-pr/renderers-js/dist/index.node.mjs"))
    else {
        return;
    };
    if !codama_dist.is_file() {
        return;
    }
    let demo_path = repo_root().join("programs/blubber-demo/src/state.rs");
    let doc = parse_paths(&[demo_path]).expect("parse demo");
    let schema_ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: false,
        },
    );
    let hooked_ts = emit_codama_adapter(&doc, "../schema.ts");
    let demo_hex = fs::read_to_string(repo_root().join("crates/blubber/tests/fixtures/demo.hex"))
        .unwrap()
        .split_whitespace()
        .collect::<String>();

    let dir = std::env::temp_dir().join(format!("blubber-codegen-codama-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src/hooked")).unwrap();
    fs::write(dir.join("src/schema.ts"), &schema_ts).unwrap();
    fs::write(dir.join("src/hooked/index.ts"), &hooked_ts).unwrap();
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
                "erasableSyntaxOnly": true,
                "allowImportingTsExtensions": true,
                "noEmit": true,
                "skipLibCheck": true,
                "typeRoots": [pkg.join("node_modules/@types")]
            },
            "include": ["src/**/*.ts"]
        })
        .to_string(),
    )
    .unwrap();

    let script = format!(
        r#"
import assert from 'node:assert/strict';
import {{ execFileSync }} from 'node:child_process';
import {{ pathToFileURL }} from 'node:url';
import {{ renderVisitor }} from '{codama_mjs}';
import {{ address }} from '@solana/kit';

await renderVisitor('{dir}', {{
  formatCode: false,
  erasableSyntax: true,
  importExtension: 'ts',
  kitImportStrategy: 'rootOnly',
  customAccountData: [{{ name: 'myAccount', importFrom: 'hooked', importAs: 'myAccountData' }}],
}}).visitRoot({{
  kind: 'rootNode',
  standard: 'codama',
  version: '1.0.0',
  program: {{
    kind: 'programNode',
    name: 'blubberDemo',
    publicKey: 'B1ubberDemo11111111111111111111111111111111',
    version: '0.4.0',
    accounts: [{{
      kind: 'accountNode',
      name: 'myAccount',
      data: {{ kind: 'structTypeNode', fields: [{{ kind: 'structFieldTypeNode', name: 'raw', type: {{ kind: 'bytesTypeNode' }} }}] }},
      discriminators: [],
    }}],
    instructions: [],
    definedTypes: [],
    pdas: [],
    errors: [],
  }},
  additionalPrograms: [],
}});

execFileSync('{tsc}', ['--noEmit', '-p', '{dir}/tsconfig.json'], {{ cwd: '{dir}', stdio: 'inherit' }});
const mod = await import(pathToFileURL('{dir}/src/generated/accounts/myAccount.ts').href);
const prog = await import(pathToFileURL('{dir}/src/generated/programs/blubberDemo.ts').href);
assert.equal(typeof prog.blubberDemoProgram, 'function');
const hex = '{demo_hex}';
const bytes = Uint8Array.from(hex.match(/../g), (h) => parseInt(h, 16));
const decoded = mod.decodeMyAccount({{
  address: address('11111111111111111111111111111111'),
  data: bytes,
  executable: false,
  lamports: 1n,
  programAddress: address('B1ubberDemo11111111111111111111111111111111'),
  space: BigInt(bytes.length),
}});
assert.equal(decoded.data.counter, 1n);
assert.equal(decoded.data.note, 'ok');
"#,
        codama_mjs = codama_dist.display(),
        dir = dir.display(),
        tsc = pkg.join("node_modules/.bin/tsc").display(),
    );

    let out = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .current_dir(&dir)
        .output()
        .expect("run combined codegen + codama E2E");
    assert!(
        out.status.success(),
        "combined codegen + Codama E2E failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_out_files_and_check_mode() {
    let tmp = std::env::temp_dir().join(format!("blubber-codegen-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let bin = PathBuf::from(env!("CARGO_BIN_EXE_blubber-codegen"));
    let demo_rs = repo_root().join("programs/blubber-demo/src/state.rs");
    let out_ts = tmp.join("schema.ts");
    let out_json = tmp.join("blubber-schema.json");
    let out_codama = tmp.join("hooked/index.ts");

    // Generate all 3 artifacts.
    let status = Command::new(&bin)
        .args([
            "--kit",
            "--out-ts",
            out_ts.to_str().unwrap(),
            "--out-json",
            out_json.to_str().unwrap(),
            "--out-codama",
            out_codama.to_str().unwrap(),
            demo_rs.to_str().unwrap(),
        ])
        .status()
        .expect("run blubber-codegen");
    assert!(status.success());

    // JSON IR must round-trip cleanly.
    let parsed_doc: SchemaDocument =
        serde_json::from_str(&fs::read_to_string(&out_json).unwrap()).expect("round-trip IR JSON");
    assert_eq!(parsed_doc.version, SCHEMA_IR_VERSION);
    assert_eq!(parsed_doc.accounts[0].discriminator_hex, "2ffd820243a58b8d");

    // --check passes when up to date.
    let check_ok = Command::new(&bin)
        .args([
            "--kit",
            "--check",
            "--out-ts",
            out_ts.to_str().unwrap(),
            "--out-json",
            out_json.to_str().unwrap(),
            "--out-codama",
            out_codama.to_str().unwrap(),
            demo_rs.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(check_ok.success());

    // Mutate schema.ts -> --check must fail loudly.
    fs::write(&out_ts, "// stale\n").unwrap();
    let check_fail = Command::new(&bin)
        .args([
            "--kit",
            "--check",
            "--out-ts",
            out_ts.to_str().unwrap(),
            demo_rs.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(!check_fail.success());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn rejects_unsupported_and_invalid_schemas_loudly() {
    let cases: &[(&str, &str)] = &[
        (
            "unresolved external type",
            "#[blubber::schema(account)] pub struct A { pub x: ExternalCrateType }",
        ),
        (
            "generic struct",
            "#[blubber::schema] pub struct G<T> { pub x: T }",
        ),
        (
            "generic enum",
            "#[blubber::schema] #[repr(u8)] pub enum G<T> { A(T) = 0 }",
        ),
        (
            "tuple struct",
            "#[blubber::schema(account)] pub struct Tup(pub u64);",
        ),
        (
            "empty struct",
            "#[blubber::schema(account)] pub struct Empty {}",
        ),
        (
            "enum account root",
            "#[blubber::schema(account)] #[repr(u8)] pub enum E { A = 0 }",
        ),
        (
            "missing repr(u8)",
            "#[blubber::schema] pub enum E { A = 0 }",
        ),
        (
            "missing enum tag",
            "#[blubber::schema] #[repr(u8)] pub enum E { A }",
        ),
        (
            "duplicate enum tag",
            "#[blubber::schema] #[repr(u8)] pub enum E { A = 1, B = 1 }",
        ),
        (
            "multi-field tuple variant",
            "#[blubber::schema] #[repr(u8)] pub enum E { A(u8, u16) = 0 }",
        ),
        (
            "const generic array len",
            "#[blubber::schema(account)] pub struct A { pub b: [u8; N] }",
        ),
        (
            "zero-length byte array",
            "#[blubber::schema(account)] pub struct A { pub b: [u8; 0] }",
        ),
        (
            "non-u8 fixed array",
            "#[blubber::schema(account)] pub struct A { pub b: [u64; 4] }",
        ),
        (
            "Str map key",
            "#[blubber::schema(account)] pub struct A { pub m: Map<Str, u64> }",
        ),
        (
            "FixedOption with variable child",
            "#[blubber::schema(account)] pub struct A { pub o: FixedOption<Str> }",
        ),
        (
            "Fixed struct with variable field",
            "#[derive(blubber::Fixed)] pub struct F { pub s: Str }",
        ),
        (
            "redundant #[blubber(padded)] on equal-width fixed enum",
            "#[derive(blubber::Fixed)] #[blubber(padded)] #[repr(u8)] pub enum E { A(u16) = 0, B(u16) = 1 }",
        ),
        (
            "unpadded fixed enum with unequal widths",
            "#[derive(blubber::Fixed)] #[repr(u8)] pub enum E { A = 0, B(u16) = 1 }",
        ),
        (
            "fixed enum exceeding 128 bytes",
            "#[derive(blubber::Fixed)] #[repr(u8)] pub enum E { A([u8; 128]) = 0 }",
        ),
        (
            "all-zero discriminator",
            "#[blubber::schema(account, discriminator = [0, 0, 0, 0, 0, 0, 0, 0])] pub struct A { pub x: u8 }",
        ),
        (
            "namespace without account",
            "#[blubber::schema(namespace = \"x\")] pub struct A { pub x: u8 }",
        ),
        (
            "cyclic type alias",
            "type Loop = Loop; #[blubber::schema(account)] pub struct A { pub x: Loop }",
        ),
        (
            "cyclic struct ref",
            "#[blubber::schema] pub struct N { pub next: Option<N> }",
        ),
        (
            "cfg field on struct",
            "#[blubber::schema(account)] pub struct A { #[cfg(feature = \"extra\")] pub x: u64 }",
        ),
        (
            "cfg variant on enum",
            "#[blubber::schema] #[repr(u8)] pub enum E { A = 0, #[cfg(feature = \"extra\")] B = 1 }",
        ),
        (
            "cfg tuple variant field on enum",
            "#[blubber::schema] #[repr(u8)] pub enum E { A(#[cfg(feature = \"extra\")] u64) = 0 }",
        ),
        (
            "malformed name-value schema attribute",
            "#[blubber::schema = \"account\"] pub struct A { pub x: u8 }",
        ),
    ];

    for (label, src) in cases {
        let res = parse_sources(&[src]);
        assert!(
            res.is_err(),
            "expected error for invalid case `{label}`, but parsed Ok: {res:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn run_ts_e2e(label: &str, schema_ts: &str, codama_ts: Option<&str>, runner_mjs: &str) {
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
    fs::write(dir.join("run.ts"), runner_mjs).unwrap();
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

fn contains_custom(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Array(a) => a.iter().any(contains_custom),
        serde_json::Value::Object(m) => {
            m.contains_key("custom")
                || m.get("codec").is_some_and(|c| !c.is_null())
                || m.values().any(contains_custom)
        }
        _ => false,
    }
}

fn ast_to_schema_type(ast: &serde_json::Value, named: &mut Vec<NamedType>) -> SchemaType {
    if let Some(s) = ast.as_str() {
        return match s {
            "bool" => SchemaType::Bool,
            "str" => SchemaType::Str,
            "f32" => SchemaType::F32,
            "f64" => SchemaType::F64,
            other => panic!("unexpected string wire node `{other}`"),
        };
    }
    let obj = ast.as_object().expect("wire node object");
    if let Some(w) = obj.get("unsigned").and_then(|v| v.as_u64()) {
        return match w {
            1 => SchemaType::U8,
            2 => SchemaType::U16,
            4 => SchemaType::U32,
            8 => SchemaType::U64,
            16 => SchemaType::U128,
            _ => panic!("unexpected unsigned width {w}"),
        };
    }
    if let Some(w) = obj.get("signed").and_then(|v| v.as_u64()) {
        return match w {
            1 => SchemaType::I8,
            2 => SchemaType::I16,
            4 => SchemaType::I32,
            8 => SchemaType::I64,
            16 => SchemaType::I128,
            _ => panic!("unexpected signed width {w}"),
        };
    }
    if let Some(w) = obj.get("raw").and_then(|v| v.as_u64()) {
        return SchemaType::Bytes { len: w as u32 };
    }
    if let Some(child) = obj.get("option") {
        return SchemaType::Option {
            child: Box::new(ast_to_schema_type(child, named)),
        };
    }
    if let Some(child) = obj.get("fixed_option") {
        return SchemaType::FixedOption {
            child: Box::new(ast_to_schema_type(child, named)),
        };
    }
    if let Some(child) = obj.get("list") {
        return SchemaType::List {
            child: Box::new(ast_to_schema_type(child, named)),
        };
    }
    if let Some(m) = obj.get("map") {
        let k = &m["key"];
        let key_ty = match (k["domain"].as_str().unwrap(), k["width"].as_u64().unwrap()) {
            ("unsigned", 1) => SchemaType::U8,
            ("unsigned", 2) => SchemaType::U16,
            ("unsigned", 4) => SchemaType::U32,
            ("unsigned", 8) => SchemaType::U64,
            ("unsigned", 16) => SchemaType::U128,
            ("signed", 1) => SchemaType::I8,
            ("signed", 2) => SchemaType::I16,
            ("signed", 4) => SchemaType::I32,
            ("signed", 8) => SchemaType::I64,
            ("signed", 16) => SchemaType::I128,
            ("bool", 1) => SchemaType::Bool,
            ("raw", w) => SchemaType::Bytes { len: w as u32 },
            other => panic!("unexpected key {other:?}"),
        };
        return SchemaType::Map {
            key: Box::new(key_ty),
            value: Box::new(ast_to_schema_type(&m["value"], named)),
        };
    }
    if let Some(fields_arr) = obj.get("struct").and_then(|v| v.as_array()) {
        let fields = fields_arr
            .iter()
            .enumerate()
            .map(|(i, f)| FieldDef {
                name: format!("f{i}"),
                ty: ast_to_schema_type(f, named),
                docs: vec![],
            })
            .collect();
        let name = format!("AnonStruct{}", named.len());
        named.push(NamedType {
            name: name.clone(),
            docs: vec![],
            fixed: false,
            kind: NamedTypeKind::Struct { fields },
        });
        return SchemaType::Ref { name };
    }
    if let Some(en) = obj.get("enum") {
        let rule = en["rule"].as_u64().unwrap();
        let variants = en["variants"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let payload = match v.get("child") {
                    Some(p) if !p.is_null() => VariantPayload::Tuple {
                        ty: ast_to_schema_type(p, named),
                    },
                    _ => VariantPayload::Unit,
                };
                VariantDef {
                    name: format!("V{i}"),
                    tag: v["tag"].as_u64().unwrap() as u8,
                    payload,
                    docs: vec![],
                }
            })
            .collect();
        let name = format!("AnonEnum{}", named.len());
        named.push(NamedType {
            name: name.clone(),
            docs: vec![],
            fixed: rule > 1,
            kind: NamedTypeKind::Enum {
                padded: rule == 3,
                variants,
            },
        });
        return SchemaType::Ref { name };
    }
    panic!("unexpected wire AST node: {ast}");
}

#[test]
fn multi_file_directory_edge_cases_and_kit_narrowing() {
    let dir =
        std::env::temp_dir().join(format!("blubber-codegen-multifile-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("target")).unwrap();

    // Decoy file inside `target/` must be ignored by recursive directory walk.
    fs::write(
        dir.join("target/ignored.rs"),
        "#[blubber::schema(account)] pub struct ShouldBeIgnored { x: u64 }\n",
    )
    .unwrap();

    fs::write(
        dir.join("src/types.rs"),
        r#"
/// Multi-line doc with tricky */ sequence.
///
/// Second paragraph.
#[derive(blubber::Fixed)]
pub struct SharedTag {
    /// Raw Rust keyword field name (`r#type`) must unraw cleanly to `type`.
    pub r#type: u8,
    pub flags: u16,
}
"#,
    )
    .unwrap();

    fs::write(
        dir.join("src/accounts.rs"),
        r#"
#[blubber::schema(account, namespace = "demo:primary'v1", semantic_epoch = 2)]
pub struct Primary {
    pub tag: SharedTag,
    pub note: blubber::Str,
}

#[blubber::schema(account, discriminator = [1, 2, 3, 4, 5, 6, 7, 8])]
pub struct Secondary {
    pub owner: blubber::Address,
    pub payload: blubber::List<u8>,
}

#[cfg(test)]
mod tests {
    #[blubber::schema(account)]
    struct TestOnlyAccount {
        x: u64,
    }
}
"#,
    )
    .unwrap();

    let doc = parse_paths(std::slice::from_ref(&dir)).expect("parse multi-file directory");
    assert_eq!(doc.types.len(), 1);
    assert_eq!(doc.types[0].name, "SharedTag");
    assert_eq!(doc.accounts.len(), 2);
    assert_eq!(doc.accounts[0].name, "Primary");
    assert_eq!(doc.accounts[1].name, "Secondary");
    assert_eq!(doc.accounts[1].discriminator_hex, "0102030405060708");

    // Roundtrip canonical JSON IR through serde_json.
    let json = serde_json::to_string_pretty(&doc).unwrap();
    let roundtripped: SchemaDocument = serde_json::from_str(&json).unwrap();
    assert_eq!(roundtripped, doc);

    // Emit TypeScript with Kit helpers + AccountsRegistry and verify under strict tsc.
    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: true,
        },
    );
    assert!(ts.contains("type: b.u8()"));
    assert!(ts.contains("*\\/"));
    assert!(ts.contains("b.account('demo:primary\\'v1'"));
    assert!(ts.contains("AccountsRegistry = b.registry([Primary, Secondary])"));

    let check_ts = r#"
import assert from 'node:assert/strict';
import { address, type EncodedAccount, type MaybeEncodedAccount } from '@solana/kit';
import {
  AccountsRegistry,
  Primary,
  Secondary,
  decodeAccountsRegistry,
  decodePrimary,
  decodePrimaryFixedPrefix,
  type PrimaryData,
} from './schema.ts';

const PROGRAM = address('11111111111111111111111111111111');
const primaryBytes = Primary.encode({ tag: { type: 7, flags: 42 }, note: 'hello' });
const secondaryBytes = Secondary.encode({ owner: PROGRAM, payload: new Uint8Array([9, 8]) });

const encPrimary: EncodedAccount<'11111111111111111111111111111111'> = {
  address: PROGRAM,
  data: primaryBytes,
  executable: false,
  lamports: 1n as EncodedAccount<'11111111111111111111111111111111'>['lamports'],
  programAddress: PROGRAM,
  space: BigInt(primaryBytes.length),
};
const encSecondary: EncodedAccount<'11111111111111111111111111111111'> = {
  ...encPrimary,
  data: secondaryBytes,
  space: BigInt(secondaryBytes.length),
};
const missing: MaybeEncodedAccount<'11111111111111111111111111111111'> = {
  address: PROGRAM,
  exists: false,
};
const cfg = { programAddress: PROGRAM };

// Verify overload narrowing + runtime behavior for single-account, fixed-prefix, and registry decoders.
const p = decodePrimary(encPrimary, cfg);
const data: PrimaryData = p.data;
assert.equal(data.tag.type, 7);
assert.equal(data.tag.flags, 42);
assert.equal(data.note, 'hello');

const pm = decodePrimary(missing, cfg);
assert.equal(pm.exists, false);

const fp = decodePrimaryFixedPrefix(encPrimary, cfg);
assert.equal(fp.data.tag.type, 7);
assert.equal(fp.data.tag.flags, 42);

const reg1 = decodeAccountsRegistry(encPrimary, cfg);
assert.equal(reg1.namespace, Primary.namespace);
assert.equal((reg1.data as PrimaryData).note, 'hello');

const reg2 = decodeAccountsRegistry(encSecondary, cfg);
assert.equal(reg2.namespace, Secondary.namespace);
assert.deepEqual(
  (reg2.data as { readonly payload: Uint8Array }).payload,
  new Uint8Array([9, 8]),
);

assert.equal(AccountsRegistry.accounts.length, 2);
"#;

    run_ts_e2e("multifile", &ts, None, check_ts);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn depth_10_account_emits_max_depth_and_roundtrips_in_node() {
    let src = r#"
#[blubber::schema] pub struct L1 { pub v: u8 }
#[blubber::schema] pub struct L2 { pub v: L1 }
#[blubber::schema] pub struct L3 { pub v: L2 }
#[blubber::schema] pub struct L4 { pub v: L3 }
#[blubber::schema] pub struct L5 { pub v: L4 }
#[blubber::schema] pub struct L6 { pub v: L5 }
#[blubber::schema] pub struct L7 { pub v: L6 }
#[blubber::schema] pub struct L8 { pub v: L7 }

#[blubber::schema(account)]
pub struct Deep10 {
    pub v: L8,
}

#[blubber::schema(account)]
pub struct Shallow {
    pub x: u64,
}
"#;
    let doc = parse_sources(&[src]).expect("parse depth-10 schema");
    let deep = doc.accounts.iter().find(|a| a.name == "Deep10").unwrap();
    let shallow = doc.accounts.iter().find(|a| a.name == "Shallow").unwrap();
    assert_eq!(deep.depth, 10);
    assert_eq!(shallow.depth, 2);

    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: false,
        },
    );
    assert!(
        ts.contains("maxDepth: 10"),
        "expected maxDepth: 10 in:\n{ts}"
    );
    let shallow_start = ts.find("export const Shallow =").unwrap();
    assert!(
        !ts[shallow_start..].contains("maxDepth"),
        "depth <= 8 account must not emit maxDepth"
    );

    let check_ts = r#"
import assert from 'node:assert/strict';
import { viewAccount } from 'blubber-client/view';
import { Deep10, Shallow } from './schema.ts';

assert.equal(Deep10.maxDepth, 10);
assert.equal(Shallow.maxDepth, 8);

const input = { v: { v: { v: { v: { v: { v: { v: { v: { v: 77 } } } } } } } } };
const bytes = Deep10.encode(input);
assert.deepEqual(Deep10.decode(bytes), input);

const viewed = viewAccount(Deep10, bytes);
assert.equal(
  viewed.get('v').get('v').get('v').get('v').get('v').get('v').get('v').get('v').get('v'),
  77,
);
"#;
    run_ts_e2e("depth-10", &ts, None, check_ts);
}

#[test]
fn cfg_all_test_is_skipped_while_cfg_not_test_is_kept() {
    let src = r#"
#[cfg(all(test, feature = "alloc"))]
#[blubber::schema(account)]
pub struct SkippedDirect {
    pub x: u64,
}

#[cfg(all(test, feature = "alloc"))]
mod skipped_mod {
    type Address = [u8; 32];
    #[blubber::schema(account)]
    pub struct SkippedInMod {
        pub a: Address,
    }
}

#[cfg(all(feature = "alloc", all(test, unix)))]
#[blubber::schema(account)]
pub struct SkippedNestedAll {
    pub y: u32,
}

#[cfg(any(test, all(test, unix)))]
#[blubber::schema(account)]
pub struct SkippedAnyAllTest {
    pub z: u16,
}

#[cfg(any(test, unix))]
#[blubber::schema(account)]
pub struct KeptAnyTestOrUnix {
    pub w: u16,
}

#[cfg(not(test))]
#[blubber::schema(account)]
pub struct KeptNotTest {
    pub x: u64,
}

#[cfg(all(not(test), feature = "alloc"))]
#[blubber::schema(account)]
pub struct KeptAllNotTest {
    pub y: u32,
}

#[cfg(not(not(test)))]
#[blubber::schema(account)]
pub struct SkippedNotNotTest {
    pub a: u64,
}

#[cfg(not(any(not(test), unix)))]
#[blubber::schema(account)]
pub struct SkippedNotAnyNotTestOrUnix {
    pub b: u64,
}

#[cfg(any())]
#[blubber::schema(account)]
pub struct SkippedEmptyAny {
    pub c: u64,
}

#[cfg(all())]
#[blubber::schema(account)]
pub struct KeptEmptyAll {
    pub d: u64,
}
"#;
    let doc = parse_sources(&[src]).expect("parse cfg(all(test, ...)) schema");
    let names: Vec<&str> = doc.accounts.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "KeptAnyTestOrUnix",
            "KeptNotTest",
            "KeptAllNotTest",
            "KeptEmptyAll",
        ]
    );
}

#[test]
fn skips_file_level_inner_cfg_test_attributes() {
    let prod = r#"
#[blubber::schema(account)]
pub struct ProdVault {
    pub owner: blubber::Address,
    pub amount: u64,
}
"#;
    let test_file = r#"
#![cfg(test)]
type Address = [u8; 32];
#[blubber::schema(account)]
pub struct FileTestOnly {
    pub owner: Address,
}
"#;
    let all_test_file = r#"
#![cfg(all(test, feature = "alloc"))]
type Address = [u8; 32];
#[blubber::schema(account)]
pub struct FileAllTestOnly {
    pub owner: Address,
}
"#;
    let doc = parse_sources(&[prod, test_file, all_test_file])
        .expect("file-level #![cfg(test)] sources should be ignored");
    let names: Vec<&str> = doc.accounts.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["ProdVault"]);
}

#[test]
fn rejects_shadowing_and_conflicting_type_aliases() {
    for (label, src) in [
        (
            "shadow Address",
            "type Address = [u8; 32]; #[blubber::schema(account)] pub struct A { pub x: Address }",
        ),
        (
            "shadow Str",
            "type Str = u64; #[blubber::schema(account)] pub struct A { pub x: Str }",
        ),
        (
            "shadow Bytes",
            "type Bytes = [u8; 4]; #[blubber::schema(account)] pub struct A { pub x: u8 }",
        ),
        (
            "shadow u64",
            "type u64 = u32; #[blubber::schema(account)] pub struct A { pub x: u64 }",
        ),
        (
            "conflicting duplicate aliases across modules",
            r#"
mod a { pub type BasisPoints = u16; }
mod b { pub type BasisPoints = u32; }
#[blubber::schema(account)]
pub struct A { pub bps: BasisPoints }
"#,
        ),
        (
            "type alias shadowing Blubber schema struct",
            r#"
mod helpers { type Order = u64; }
mod state {
    #[blubber::schema]
    pub struct Order { pub price: u64, pub qty: u64 }
    #[blubber::schema(account)]
    pub struct Book { pub top: Order }
}
"#,
        ),
        (
            "type alias shadowing Fixed derive struct",
            r#"
mod helpers { type Tick = u32; }
mod state {
    #[derive(blubber::Fixed)]
    pub struct Tick { pub index: i32 }
    #[blubber::schema(account)]
    pub struct Pool { pub tick: Tick }
}
"#,
        ),
        (
            "type alias shadowing Blubber account",
            r#"
mod helpers { type Vault = u64; }
mod state {
    #[blubber::schema(account)]
    pub struct Vault { pub amount: u64 }
}
"#,
        ),
    ] {
        let err = parse_sources(&[src]).expect_err(&format!("expected rejection for `{label}`"));
        assert!(!err.message.is_empty());
    }

    // Identical non-conflicting aliases across modules are accepted.
    let ok_src = r#"
mod a { pub type BasisPoints = u16; }
mod b { pub type BasisPoints = u16; }
#[blubber::schema(account)]
pub struct A { pub bps: BasisPoints }
"#;
    let doc = parse_sources(&[ok_src]).expect("identical aliases across modules should succeed");
    assert_eq!(doc.accounts.len(), 1);
    assert_eq!(doc.accounts[0].fields[0].ty, SchemaType::U16);

    // Unused non-Blubber duplicate aliases (e.g. function pointers) and unused conflicting aliases
    // across unrelated modules must not block valid Blubber accounts.
    let unused_fn_alias_src = r#"
mod a { type Hook = fn(&[u8]); }
mod b { type Hook = fn(&[u8]); }
#[blubber::schema(account)]
pub struct Vault { pub amount: u64 }
"#;
    let doc_fn = parse_sources(&[unused_fn_alias_src])
        .expect("unused duplicate fn-pointer aliases should succeed");
    assert_eq!(doc_fn.accounts.len(), 1);
    assert_eq!(doc_fn.accounts[0].name, "Vault");

    let unused_conflict_src = r#"
mod a { type LocalResult = u32; }
mod b { type LocalResult = u64; }
#[blubber::schema(account)]
pub struct Vault { pub amount: u64 }
"#;
    let doc_unused =
        parse_sources(&[unused_conflict_src]).expect("unused conflicting aliases should succeed");
    assert_eq!(doc_unused.accounts.len(), 1);
    assert_eq!(doc_unused.accounts[0].name, "Vault");
}

#[test]
fn supports_raw_identifier_types_and_aliases() {
    let src = r#"
type r#type = u64;

#[blubber::schema]
pub struct r#match {
    pub x: u32,
}

#[blubber::schema(account)]
pub struct RawIdentAccount {
    pub kind: r#type,
    pub matched: r#match,
}
"#;
    let doc = parse_sources(&[src]).expect("raw-identifier struct and alias should parse cleanly");
    assert_eq!(doc.types.len(), 1);
    assert_eq!(doc.types[0].name, "match");
    assert_eq!(doc.accounts.len(), 1);
    assert_eq!(doc.accounts[0].fields[0].ty, SchemaType::U64);
    assert_eq!(
        doc.accounts[0].fields[1].ty,
        SchemaType::Ref {
            name: "match".to_string()
        }
    );
}

#[test]
fn codama_adapter_escapes_schema_import_path() {
    let src = "#[blubber::schema(account)] pub struct Vault { pub amount: u64 }";
    let doc = parse_sources(&[src]).unwrap();
    let tricky_import = "../dir'with\\quote/schema.js";
    let codama = emit_codama_adapter(&doc, tricky_import);
    assert!(
        codama.contains(r"from '../dir\'with\\quote/schema.js';"),
        "expected escaped import specifier in:\n{codama}"
    );

    let control_import = "../a\nb\u{2028}c\u{2029}d\0e\u{001f}/schema.js";
    let control_codama = emit_codama_adapter(&doc, control_import);
    assert!(
        control_codama.contains(r"from '../a\nb\u2028c\u2029d\u0000e\u001f/schema.js';"),
        "expected escaped line separators and control chars in:\n{control_codama}"
    );

    // Also verify end-to-end through CLI --codama-schema-import.
    let tmp =
        std::env::temp_dir().join(format!("blubber-codegen-codama-esc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let in_rs = tmp.join("vault.rs");
    let out_codama = tmp.join("hooked.ts");
    fs::write(&in_rs, src).unwrap();

    let bin = PathBuf::from(env!("CARGO_BIN_EXE_blubber-codegen"));
    let status = Command::new(&bin)
        .args([
            "--out-codama",
            out_codama.to_str().unwrap(),
            "--codama-schema-import",
            tricky_import,
            in_rs.to_str().unwrap(),
        ])
        .status()
        .expect("run blubber-codegen CLI");
    assert!(status.success());
    let cli_codama = fs::read_to_string(&out_codama).unwrap();
    assert_eq!(cli_codama, codama);
    let _ = fs::remove_dir_all(&tmp);
}

#[blubber::schema(account, namespace = "vault", semantic_epoch = 0)]
struct SharedVaultV0 {
    amount: u64,
}

#[blubber::schema(account, namespace = "vault", semantic_epoch = 1)]
struct SharedVaultV1 {
    amount: u64,
}

#[test]
fn assert_ts_contract_handles_multiple_accounts_sharing_namespace() {
    let src = r#"
#[blubber::schema(account, namespace = "vault", semantic_epoch = 0)]
pub struct SharedVaultV0 {
    pub amount: u64,
}

#[blubber::schema(account, namespace = "vault", semantic_epoch = 1)]
pub struct SharedVaultV1 {
    pub amount: u64,
}
"#;
    let doc = parse_sources(&[src]).expect("parse shared namespace accounts");
    assert_eq!(doc.accounts.len(), 2);
    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: false,
        },
    );
    assert_ts_contract::<SharedVaultV0>(&ts).expect("SharedVaultV0 contract match");
    assert_ts_contract::<SharedVaultV1>(&ts).expect("SharedVaultV1 contract match");

    // Tampering V1's discriminator must fail V1 while V0 still passes.
    let v1_disc = &doc.accounts[1].discriminator_hex;
    let tampered = ts.replace(v1_disc, "0000000000000001");
    assert_ts_contract::<SharedVaultV0>(&tampered).expect("V0 should still match");
    assert!(
        assert_ts_contract::<SharedVaultV1>(&tampered).is_err(),
        "tampered V1 must fail assert_ts_contract"
    );
}

#[test]
fn rejects_cross_namespace_and_emitted_ts_symbol_collisions() {
    let cases: &[(&str, &str)] = &[
        (
            "NamedType and AccountDef same name across modules",
            r#"
mod a { #[blubber::schema] pub struct Order { pub price: u64 } }
mod b { #[blubber::schema(account)] pub struct Order { pub id: u64 } }
"#,
        ),
        (
            "OrderData type colliding with Order account emitted Data alias",
            r#"
#[blubber::schema] pub struct OrderData { pub price: u64 }
#[blubber::schema(account)] pub struct Order { pub id: u64 }
"#,
        ),
        (
            "OrderSchema type colliding with Order type emitted Schema const",
            r#"
#[blubber::schema] pub struct Order { pub price: u64 }
#[blubber::schema] pub struct OrderSchema { pub x: u8 }
"#,
        ),
        (
            "OrderInput account colliding with Order type emitted Input alias",
            r#"
#[blubber::schema] pub struct Order { pub price: u64 }
#[blubber::schema(account)] pub struct OrderInput { pub x: u8 }
"#,
        ),
        (
            "reserved TS symbol b",
            "#[blubber::schema(account)] pub struct b { pub x: u64 }",
        ),
        (
            "reserved TS symbol Infer",
            "#[blubber::schema] pub struct Infer { pub x: u64 }",
        ),
        (
            "reserved TS symbol InferInput",
            "#[blubber::schema(account)] pub struct InferInput { pub x: u64 }",
        ),
        (
            "reserved TS symbol AccountsRegistry",
            "#[blubber::schema(account)] pub struct AccountsRegistry { pub x: u64 }",
        ),
    ];

    for (label, src) in cases {
        let err =
            parse_sources(&[src]).expect_err(&format!("expected collision error for `{label}`"));
        assert!(
            err.message.contains("collides"),
            "unexpected error for `{label}`: {}",
            err.message
        );
    }
}

#[test]
fn rejects_js_reserved_type_names_and_proto_fields() {
    let cases: &[(&str, &str)] = &[
        (
            "default account name",
            "#[blubber::schema(account)] pub struct default { pub x: u64 }",
        ),
        (
            "class account name",
            "#[blubber::schema(account)] pub struct class { pub x: u64 }",
        ),
        (
            "r#return account name",
            "#[blubber::schema(account)] pub struct r#return { pub x: u64 }",
        ),
        (
            "function schema struct name",
            "#[blubber::schema] pub struct function { pub x: u64 }",
        ),
        (
            "r#enum schema enum name",
            "#[blubber::schema] #[repr(u8)] pub enum r#enum { A = 0 }",
        ),
        (
            "__proto__ account field",
            "#[blubber::schema(account)] pub struct Bad { pub __proto__: u64 }",
        ),
        (
            "__proto__ named variant field",
            "#[blubber::schema] #[repr(u8)] pub enum BadEnum { A { __proto__: u64 } = 0 }",
        ),
        (
            "__kind named variant field",
            "#[blubber::schema] #[repr(u8)] pub enum BadKindEnum { A { __kind: u64 } = 0 }",
        ),
    ];

    for (label, src) in cases {
        let err = parse_sources(&[src]).expect_err(&format!("expected rejection for `{label}`"));
        assert!(!err.message.is_empty());
    }
}
