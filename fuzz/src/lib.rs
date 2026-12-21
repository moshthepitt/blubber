//! Shared, replayable v0.5 differential fuzz oracles for Format 1 validation and in-place edits.
//!
//! `validate` checks exact accept/reject parity between `blubber-core::validate`,
//! `blubber::View`, `OwnedSchema::decode_owned`, lazy `ListRef`/`MapRef` readers, and the
//! independent `blubber-model` oracle across 24 representative schemas up to depth 8.
//!
//! `edit` runs two modes:
//! - Valid-root differential mode: drives `#[blubber::account]` / `#[blubber::record]` /
//!   `#[blubber::schema]` split-borrow sessions backed by `blubber-core::splice` against
//!   `blubber-model`, asserting exact byte equality on `Ok` and Theorem A (zero writes) on `Err`.
//! - Corrupt-root mode: feeds arbitrary raw fuzz bytes into `read`, `read_unchecked`, and
//!   `edit_unchecked` across all field families, asserting zero panics and Theorem A on `Err`.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::ops::Bound;

use blubber::prelude::*;
use blubber::{Address, OwnedSchema, View};
use blubber_core::{validate as core_validate, MAX_DEPTH};
use blubber_model::{
    EnumKind, EnumVariant, IntWidth::*, Key, KeySchema, Schema as ModelSchema, Value,
};

const MAX_INPUT: usize = 65_536;
const MAX_ITER_PROBES: usize = 256;

/// Nested variable record fuzzed inside lists, maps, and accounts.
#[blubber::record]
pub struct FuzzItem {
    /// Fixed tag scalar.
    pub tag: u32,
    /// Variable UTF-8 label.
    pub label: Str,
    /// Variable fixed-stride list.
    pub weights: List<u16>,
}

/// Padded fixed enum fuzzed in validation and edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Fixed)]
#[blubber(padded)]
#[repr(u8)]
pub enum FuzzPadEnum {
    /// Unit variant.
    Empty = 0,
    /// Bool payload.
    Flag(bool) = 1,
    /// Wide u32 payload.
    Wide(u32) = 5,
}

/// Equal-width non-padded fixed enum fuzzed in validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Fixed)]
#[repr(u8)]
pub enum FuzzEqFixed {
    /// Left variant.
    Left(u16) = 0,
    /// Right variant.
    Right(u16) = 1,
}

/// Variable enum fuzzed in validation and edits.
#[blubber::schema]
#[repr(u8)]
pub enum FuzzVarEnum {
    /// Unit variant.
    None = 0,
    /// String payload.
    Text {
        /// UTF-8 message.
        msg: Str,
    } = 2,
    /// Multi-field payload.
    Pair {
        /// Counter.
        n: u16,
        /// Flag.
        ok: bool,
    } = 7,
}

/// Depth-8 nested container fuzzed in validation.
pub type Deep8 = Option<List<Option<Map<u8, Option<List<Option<Str>>>>>>>;

/// Comprehensive v0.5 account exercised by the differential edit and corrupt-root fuzzers.
#[blubber::account]
pub struct FuzzAccount {
    /// Constrained bool in fixed prefix.
    pub flag: bool,
    /// FixedOption in fixed prefix.
    pub opt_val: FixedOption<u32>,
    /// Canonical f64 in fixed prefix.
    pub ratio: f64,
    /// Fixed-width array in fixed prefix.
    pub slots: [u16; 3],
    /// Padded fixed enum in fixed prefix.
    pub pad_enum: FuzzPadEnum,
    /// Root UTF-8 string.
    pub note: Str,
    /// Fixed-stride list.
    pub nums: List<u64>,
    /// Variable-element list of nested records.
    pub items: List<FuzzItem>,
    /// Fixed-value sorted map.
    pub balances: Map<u16, u64>,
    /// Variable-value sorted map.
    pub labels: Map<u16, Str>,
    /// Optional variable string.
    pub memo: Option<Str>,
    /// Variable enum field.
    pub status: FuzzVarEnum,
}

fn item_model_schema() -> ModelSchema {
    ModelSchema::Struct(vec![
        ModelSchema::Unsigned(W4),
        ModelSchema::Str,
        ModelSchema::List(Box::new(ModelSchema::Unsigned(W2))),
    ])
}

fn pad_enum_model_schema() -> ModelSchema {
    ModelSchema::Enum {
        kind: EnumKind::PaddedFixed,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: None,
            },
            EnumVariant {
                tag: 1,
                payload: Some(ModelSchema::Bool),
            },
            EnumVariant {
                tag: 5,
                payload: Some(ModelSchema::Unsigned(W4)),
            },
        ],
    }
}

fn eq_enum_model_schema() -> ModelSchema {
    ModelSchema::Enum {
        kind: EnumKind::Fixed,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: Some(ModelSchema::Unsigned(W2)),
            },
            EnumVariant {
                tag: 1,
                payload: Some(ModelSchema::Unsigned(W2)),
            },
        ],
    }
}

fn var_enum_model_schema() -> ModelSchema {
    ModelSchema::Enum {
        kind: EnumKind::Variable,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: None,
            },
            EnumVariant {
                tag: 2,
                payload: Some(ModelSchema::Struct(vec![ModelSchema::Str])),
            },
            EnumVariant {
                tag: 7,
                payload: Some(ModelSchema::Struct(vec![
                    ModelSchema::Unsigned(W2),
                    ModelSchema::Bool,
                ])),
            },
        ],
    }
}

fn account_model_schema() -> ModelSchema {
    ModelSchema::Struct(vec![
        ModelSchema::Bool,
        ModelSchema::FixedOption(Box::new(ModelSchema::Unsigned(W4))),
        ModelSchema::F64,
        ModelSchema::Array(6),
        pad_enum_model_schema(),
        ModelSchema::Str,
        ModelSchema::List(Box::new(ModelSchema::Unsigned(W8))),
        ModelSchema::List(Box::new(item_model_schema())),
        ModelSchema::Map(KeySchema::Unsigned(W2), Box::new(ModelSchema::Unsigned(W8))),
        ModelSchema::Map(KeySchema::Unsigned(W2), Box::new(ModelSchema::Str)),
        ModelSchema::Option(Box::new(ModelSchema::Str)),
        var_enum_model_schema(),
    ])
}

fn check_schema<S: Schema + OwnedSchema>(model: &ModelSchema, bytes: &[u8]) {
    let prod = core_validate(bytes, S::LAYOUT, MAX_DEPTH);
    let ref_dec = model.decode(bytes);
    assert_eq!(
        prod.is_ok(),
        ref_dec.is_ok(),
        "validation parity mismatch: prod={prod:?} model={ref_dec:?}"
    );
    if prod.is_ok() {
        let view = View::new(bytes, S::LAYOUT, 0).expect("validated view");
        let _ = view.read::<S>().expect("validated read");
        let owned = S::decode_owned(view).expect("validated owned decode");
        let len = S::measure_owned(&owned).expect("re-measure owned") as usize;
        assert_eq!(len, bytes.len(), "canonical length round-trip");
        let mut reencoded = vec![0u8; len];
        S::encode_owned(&owned, &mut reencoded);
        assert_eq!(reencoded, bytes, "canonical byte round-trip");
    }
}

fn probe_map_readers<K: MapKey + Ord + Copy, V: Schema>(bytes: &[u8], lo_k: K, hi_k: K) {
    let Ok(view) = View::new(bytes, <Map<K, V> as Schema>::LAYOUT, 0) else {
        return;
    };
    let Ok(map) = view.read::<Map<K, V>>() else {
        return;
    };
    let _ = map.first_key_value();
    let _ = map.last_key_value();
    let _ = map.get(&lo_k);
    for k in map.keys().take(MAX_ITER_PROBES) {
        let _ = k;
    }
    if let Ok(iter) = map.range((Bound::Included(&lo_k), Bound::Included(&hi_k))) {
        for item in iter.take(MAX_ITER_PROBES) {
            let _ = item;
        }
    }
    if let Ok(iter) = map.range((Bound::Excluded(&lo_k), Bound::Unbounded)) {
        for item in iter.take(MAX_ITER_PROBES) {
            let _ = item;
        }
    }
}

fn probe_list_readers<T: Schema>(bytes: &[u8]) {
    let Ok(view) = View::new(bytes, <List<T> as Schema>::LAYOUT, 0) else {
        return;
    };
    let Ok(list) = view.read::<List<T>>() else {
        return;
    };
    let _ = list.get(0);
    let _ = list.get(list.len().saturating_sub(1));
    for item in list.iter().take(MAX_ITER_PROBES) {
        let _ = item;
    }
}

/// Validates arbitrary fuzz bytes across 24 representative schemas (up to depth 8) against
/// `blubber-core`, `blubber`, lazy collection readers, and `blubber-model`.
pub fn validate(data: &[u8]) {
    if data.len() < 2 || data.len() > MAX_INPUT {
        return;
    }
    let selector = data[0] % 24;
    let probe = data[1];
    let payload = &data[2..];
    match selector {
        0 => check_schema::<bool>(&ModelSchema::Bool, payload),
        1 => check_schema::<f32>(&ModelSchema::F32, payload),
        2 => check_schema::<f64>(&ModelSchema::F64, payload),
        3 => check_schema::<[u16; 3]>(&ModelSchema::Array(6), payload),
        4 => {
            // Constrained fixed array `[bool; 3]` (implements `Fixed`, intentionally excluded from `Schema`).
            let prod = <[bool; 3] as Fixed>::decode(payload);
            let ref_dec = ModelSchema::Struct(vec![
                ModelSchema::Bool,
                ModelSchema::Bool,
                ModelSchema::Bool,
            ])
            .decode(payload);
            assert_eq!(prod.is_ok(), ref_dec.is_ok());
            if let Ok(arr) = prod {
                let mut reencoded = [0u8; 3];
                arr.encode_into(&mut reencoded);
                assert_eq!(reencoded.as_slice(), payload);
            }
        }
        5 => check_schema::<FixedOption<u32>>(
            &ModelSchema::FixedOption(Box::new(ModelSchema::Unsigned(W4))),
            payload,
        ),
        6 => check_schema::<FixedOption<bool>>(
            &ModelSchema::FixedOption(Box::new(ModelSchema::Bool)),
            payload,
        ),
        7 => check_schema::<Str>(&ModelSchema::Str, payload),
        8 => {
            check_schema::<List<u8>>(
                &ModelSchema::List(Box::new(ModelSchema::Unsigned(W1))),
                payload,
            );
            probe_list_readers::<u8>(payload);
        }
        9 => {
            check_schema::<List<u64>>(
                &ModelSchema::List(Box::new(ModelSchema::Unsigned(W8))),
                payload,
            );
            probe_list_readers::<u64>(payload);
        }
        10 => {
            check_schema::<List<Str>>(&ModelSchema::List(Box::new(ModelSchema::Str)), payload);
            probe_list_readers::<Str>(payload);
        }
        11 => {
            check_schema::<List<FuzzItem>>(
                &ModelSchema::List(Box::new(item_model_schema())),
                payload,
            );
            probe_list_readers::<FuzzItem>(payload);
        }
        12 => {
            check_schema::<Map<u16, u64>>(
                &ModelSchema::Map(KeySchema::Unsigned(W2), Box::new(ModelSchema::Unsigned(W8))),
                payload,
            );
            probe_map_readers::<u16, u64>(
                payload,
                u16::from(probe),
                u16::from(probe).saturating_add(10),
            );
        }
        13 => {
            check_schema::<Map<i16, Str>>(
                &ModelSchema::Map(KeySchema::Signed(W2), Box::new(ModelSchema::Str)),
                payload,
            );
            let lo = i16::from(probe as i8);
            probe_map_readers::<i16, Str>(payload, lo, lo.saturating_add(10));
        }
        14 => {
            check_schema::<Map<Address, u64>>(
                &ModelSchema::Map(KeySchema::Pubkey, Box::new(ModelSchema::Unsigned(W8))),
                payload,
            );
            probe_map_readers::<Address, u64>(
                payload,
                Address::new_from_array([0; 32]),
                Address::new_from_array([probe; 32]),
            );
        }
        15 => {
            check_schema::<Map<u8, FuzzItem>>(
                &ModelSchema::Map(KeySchema::Unsigned(W1), Box::new(item_model_schema())),
                payload,
            );
            probe_map_readers::<u8, FuzzItem>(payload, 0, probe);
        }
        16 => {
            check_schema::<Option<Str>>(&ModelSchema::Option(Box::new(ModelSchema::Str)), payload)
        }
        17 => check_schema::<Option<List<u32>>>(
            &ModelSchema::Option(Box::new(ModelSchema::List(Box::new(
                ModelSchema::Unsigned(W4),
            )))),
            payload,
        ),
        18 => check_schema::<Option<FuzzPadEnum>>(
            &ModelSchema::Option(Box::new(pad_enum_model_schema())),
            payload,
        ),
        19 => check_schema::<FuzzPadEnum>(&pad_enum_model_schema(), payload),
        20 => check_schema::<FuzzEqFixed>(&eq_enum_model_schema(), payload),
        21 => check_schema::<FuzzVarEnum>(&var_enum_model_schema(), payload),
        22 => {
            let deep_model = ModelSchema::Option(Box::new(ModelSchema::List(Box::new(
                ModelSchema::Option(Box::new(ModelSchema::Map(
                    KeySchema::Unsigned(W1),
                    Box::new(ModelSchema::Option(Box::new(ModelSchema::List(Box::new(
                        ModelSchema::Option(Box::new(ModelSchema::Str)),
                    ))))),
                ))),
            ))));
            check_schema::<Deep8>(&deep_model, payload);
        }
        _ => {
            // Full account envelope validation + unchecked view probes.
            let model = account_model_schema();
            let prod = FuzzAccount::read(payload);
            let ref_acc = model.decode_account(FuzzAccount::DISCRIMINATOR, payload);
            assert_eq!(
                prod.is_ok(),
                ref_acc.is_ok(),
                "account parity mismatch: prod_ok={} ref={ref_acc:?}",
                prod.is_ok()
            );
            if let Ok(view) = FuzzAccount::read_unchecked(payload) {
                let _ = view.flag();
                let _ = view.opt_val();
                let _ = view.ratio();
                let _ = view.slots();
                let _ = view.pad_enum();
                let _ = view.note();
                let _ = view.nums();
                let _ = view.items();
                let _ = view.balances();
                let _ = view.labels();
                let _ = view.memo();
                let _ = view.status();
            }
        }
    }
}

/// Deterministic validation seeds covering all 24 Format 1 schema families up to depth 8.
pub fn validation_seeds() -> Vec<(&'static str, Vec<u8>)> {
    let mut out = Vec::new();
    let enc = |sel: u8, bytes: Vec<u8>| {
        let mut v = vec![sel, 0];
        v.extend_from_slice(&bytes);
        v
    };
    out.push(("bool", enc(0, vec![1])));
    out.push(("f32", enc(1, 2.5f32.to_le_bytes().to_vec())));
    out.push(("f64", enc(2, 1.5f64.to_le_bytes().to_vec())));
    out.push(("arr_u16", enc(3, vec![1, 0, 2, 0, 3, 0])));
    out.push(("arr_bool", enc(4, vec![1, 0, 1])));
    out.push(("fixed_opt_some", enc(5, vec![1, 7, 0, 0, 0])));
    out.push(("fixed_opt_none", enc(5, vec![0, 0, 0, 0, 0])));
    out.push(("fixed_opt_bool", enc(6, vec![1, 1])));
    out.push(("str", enc(7, b"hello \xc3\xa9".to_vec())));
    out.push(("list_u8", enc(8, vec![2, 0, 0, 0, 9, 10])));
    out.push(("list_u64", enc(9, vec![1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0])));
    let list_bytes = ModelSchema::List(Box::new(ModelSchema::Str))
        .encode(&Value::List(vec![
            Value::Str("a".into()),
            Value::Str("bc".into()),
        ]))
        .unwrap();
    out.push(("list_str", enc(10, list_bytes)));
    let list_items = ModelSchema::List(Box::new(item_model_schema()))
        .encode(&Value::List(vec![Value::Struct(vec![
            Value::Unsigned(9),
            Value::Str("it".into()),
            Value::List(vec![Value::Unsigned(3)]),
        ])]))
        .unwrap();
    out.push(("list_item", enc(11, list_items)));
    let map_fixed = ModelSchema::Map(KeySchema::Unsigned(W2), Box::new(ModelSchema::Unsigned(W8)))
        .encode(&Value::Map(BTreeMap::from([
            (Key::Unsigned(1), Value::Unsigned(10)),
            (Key::Unsigned(3), Value::Unsigned(30)),
        ])))
        .unwrap();
    out.push(("map_fixed", enc(12, map_fixed)));
    let map_var = ModelSchema::Map(KeySchema::Signed(W2), Box::new(ModelSchema::Str))
        .encode(&Value::Map(BTreeMap::from([
            (Key::Signed(-1), Value::Str("neg".into())),
            (Key::Signed(1), Value::Str("pos".into())),
        ])))
        .unwrap();
    out.push(("map_var", enc(13, map_var)));
    let map_addr = ModelSchema::Map(KeySchema::Pubkey, Box::new(ModelSchema::Unsigned(W8)))
        .encode(&Value::Map(BTreeMap::from([
            (Key::Pubkey([1; 32]), Value::Unsigned(7)),
            (Key::Pubkey([2; 32]), Value::Unsigned(8)),
        ])))
        .unwrap();
    out.push(("map_addr", enc(14, map_addr)));
    let map_item = ModelSchema::Map(KeySchema::Unsigned(W1), Box::new(item_model_schema()))
        .encode(&Value::Map(BTreeMap::from([(
            Key::Unsigned(4),
            Value::Struct(vec![
                Value::Unsigned(1),
                Value::Str("m".into()),
                Value::List(vec![]),
            ]),
        )])))
        .unwrap();
    out.push(("map_item", enc(15, map_item)));
    out.push(("opt_some", enc(16, b"\x01ok".to_vec())));
    out.push(("opt_list", enc(17, vec![1, 1, 0, 0, 0, 5, 0, 0, 0])));
    out.push(("opt_pad_enum", enc(18, vec![1, 5, 1, 2, 3, 4])));
    out.push(("pad_enum", enc(19, vec![5, 1, 2, 3, 4])));
    out.push(("eq_enum", enc(20, vec![1, 9, 0])));
    out.push(("var_enum", enc(21, b"\x02hi".to_vec())));
    let deep_model = ModelSchema::Option(Box::new(ModelSchema::List(Box::new(
        ModelSchema::Option(Box::new(ModelSchema::Map(
            KeySchema::Unsigned(W1),
            Box::new(ModelSchema::Option(Box::new(ModelSchema::List(Box::new(
                ModelSchema::Option(Box::new(ModelSchema::Str)),
            ))))),
        ))),
    ))));
    let deep_bytes = deep_model
        .encode(&Value::Option(Some(Box::new(Value::List(vec![
            Value::Option(Some(Box::new(Value::Map(BTreeMap::from([(
                Key::Unsigned(1),
                Value::Option(Some(Box::new(Value::List(vec![Value::Option(Some(
                    Box::new(Value::Str("d8".into())),
                ))])))),
            )]))))),
        ])))))
        .unwrap();
    out.push(("deep8", enc(22, deep_bytes)));
    out.push(("account_full", enc(23, Oracle::default_seed().encode())));
    out
}

#[derive(Clone)]
enum OracleStatus {
    None,
    Text(String),
    Pair(u16, bool),
}

#[derive(Clone)]
struct Oracle {
    flag: bool,
    opt_val: Option<u32>,
    ratio: f64,
    slots: [u16; 3],
    pad_enum: FuzzPadEnum,
    note: String,
    nums: Vec<u64>,
    items: Vec<(u32, String, Vec<u16>)>,
    balances: BTreeMap<u16, u64>,
    labels: BTreeMap<u16, String>,
    memo: Option<String>,
    status: OracleStatus,
}

impl Oracle {
    fn default_seed() -> Self {
        Self {
            flag: true,
            opt_val: Some(7),
            ratio: 1.5,
            slots: [1, 2, 3],
            pad_enum: FuzzPadEnum::Flag(true),
            note: "init".into(),
            nums: vec![10, 20, 30],
            items: vec![(1, "a".into(), vec![5, 6])],
            balances: BTreeMap::from([(1, 100), (2, 200), (3, 300)]),
            labels: BTreeMap::from([(1, "one".into())]),
            memo: Some("m".into()),
            status: OracleStatus::Text("ok".into()),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut slot_bytes = Vec::with_capacity(6);
        for s in self.slots {
            slot_bytes.extend_from_slice(&s.to_le_bytes());
        }
        let pad_val = match self.pad_enum {
            FuzzPadEnum::Empty => Value::Enum {
                tag: 0,
                payload: None,
            },
            FuzzPadEnum::Flag(b) => Value::Enum {
                tag: 1,
                payload: Some(Box::new(Value::Bool(b))),
            },
            FuzzPadEnum::Wide(w) => Value::Enum {
                tag: 5,
                payload: Some(Box::new(Value::Unsigned(u128::from(w)))),
            },
        };
        let status_val = match &self.status {
            OracleStatus::None => Value::Enum {
                tag: 0,
                payload: None,
            },
            OracleStatus::Text(s) => Value::Enum {
                tag: 2,
                payload: Some(Box::new(Value::Struct(vec![Value::Str(s.clone())]))),
            },
            OracleStatus::Pair(n, ok) => Value::Enum {
                tag: 7,
                payload: Some(Box::new(Value::Struct(vec![
                    Value::Unsigned(u128::from(*n)),
                    Value::Bool(*ok),
                ]))),
            },
        };
        let val = Value::Struct(vec![
            Value::Bool(self.flag),
            Value::FixedOption(
                self.opt_val
                    .map(|v| Box::new(Value::Unsigned(u128::from(v)))),
            ),
            Value::F64(self.ratio),
            Value::Array(slot_bytes),
            pad_val,
            Value::Str(self.note.clone()),
            Value::List(
                self.nums
                    .iter()
                    .map(|&x| Value::Unsigned(u128::from(x)))
                    .collect(),
            ),
            Value::List(
                self.items
                    .iter()
                    .map(|(t, l, w)| {
                        Value::Struct(vec![
                            Value::Unsigned(u128::from(*t)),
                            Value::Str(l.clone()),
                            Value::List(
                                w.iter().map(|&x| Value::Unsigned(u128::from(x))).collect(),
                            ),
                        ])
                    })
                    .collect(),
            ),
            Value::Map(
                self.balances
                    .iter()
                    .map(|(&k, &v)| (Key::Unsigned(u128::from(k)), Value::Unsigned(u128::from(v))))
                    .collect(),
            ),
            Value::Map(
                self.labels
                    .iter()
                    .map(|(&k, v)| (Key::Unsigned(u128::from(k)), Value::Str(v.clone())))
                    .collect(),
            ),
            Value::Option(self.memo.clone().map(|s| Box::new(Value::Str(s)))),
            status_val,
        ]);
        let schema = account_model_schema();
        let body = schema.encode(&val).unwrap();
        schema
            .encode_account(FuzzAccount::DISCRIMINATOR, &val, 12 + body.len())
            .unwrap()
    }
}

fn ascii_str(seed: u8, len: usize) -> String {
    (0..len)
        .map(|i| (b'a' + (seed.wrapping_add(i as u8) % 26)) as char)
        .collect()
}

fn fuzz_corrupt_root(data: &[u8]) {
    let mut buf = data.to_vec();
    let _ = FuzzAccount::read(&buf);
    if let Ok(view) = FuzzAccount::read_unchecked(&buf) {
        let _ = view.flag();
        let _ = view.opt_val();
        let _ = view.ratio();
        let _ = view.slots();
        let _ = view.pad_enum();
        let _ = view.note();
        if let Ok(nums) = view.nums() {
            let _ = nums.get(0);
            for x in nums.iter().take(MAX_ITER_PROBES) {
                let _ = x;
            }
        }
        if let Ok(items) = view.items() {
            let _ = items.get(0);
            for x in items.iter().take(MAX_ITER_PROBES) {
                let _ = x;
            }
        }
        if let Ok(bal) = view.balances() {
            let _ = bal.get(&1);
            let _ = bal.first_key_value();
            let _ = bal.last_key_value();
            if let Ok(iter) = bal.range((Bound::Included(&0), Bound::Included(&8))) {
                for x in iter.take(MAX_ITER_PROBES) {
                    let _ = x;
                }
            }
        }
        if let Ok(lbl) = view.labels() {
            let _ = lbl.get(&1);
            for x in lbl.keys().take(MAX_ITER_PROBES) {
                let _ = x;
            }
        }
        let _ = view.memo();
        let _ = view.status();
    }
    // Single-op Theorem A check on corrupt bytes: any Err must leave `buf` 100% unchanged!
    for op in 0..8u8 {
        let before = buf.clone();
        let res = FuzzAccount::edit_unchecked(&mut buf, |acc| match op {
            0 => acc.note().set("z"),
            1 => acc.nums().push(42),
            2 => acc.items().remove(0).map(|_| ()),
            3 => acc
                .balances()
                .extend_sorted(&[(1, 10), (5, 50)])
                .map(|_| ()),
            4 => acc.balances().remove_sorted(&[1, 5]).map(|_| ()),
            5 => acc.labels().entry_or_insert(2, "x").map(|_| ()),
            6 => acc.memo().some_mut().and_then(|mut s| s.set("y")),
            _ => acc
                .status_mut()
                .into_variant_record(2, 0, 1)
                .and_then(|mut r| r.var_str(0)?.set("q")),
        });
        if res.is_err() {
            assert_eq!(buf, before, "Theorem A violated on corrupt root op={op}");
        }
    }
}

/// Executes a bounded sequence of v0.5 account edits (valid differential or corrupt-root mode)
/// driven by arbitrary fuzz bytes.
pub fn edit(data: &[u8]) {
    if data.is_empty() || data.len() > MAX_INPUT {
        return;
    }
    if data[0] & 0x80 != 0 {
        fuzz_corrupt_root(&data[1..]);
        return;
    }

    let mut oracle = Oracle::default_seed();
    let cap = 280 + usize::from(data[0] & 0x7f) * 4;
    let mut buf = vec![0u8; cap];
    let init_used = FuzzAccount::init(
        &mut buf,
        FuzzAccountInit {
            flag: oracle.flag,
            opt_val: FixedOption::some(7),
            ratio: oracle.ratio,
            slots: oracle.slots,
            pad_enum: oracle.pad_enum,
            note: "init",
            nums: &[10, 20, 30],
            items: &[FuzzItemInit {
                tag: 1,
                label: "a",
                weights: &[5, 6],
            }],
            balances: &[(1, 100), (2, 200), (3, 300)],
            labels: &[(1, "one")],
            memo: Some("m"),
            status: FuzzVarEnumInit::Text { msg: "ok" },
        },
    )
    .expect("initial capacity fits") as usize;
    assert_eq!(&buf[..init_used], oracle.encode().as_slice());

    let mut pos = 1;
    let mut steps = 0;
    while pos + 2 < data.len() && steps < 32 {
        steps += 1;
        let op = data[pos] % 24;
        let a = data[pos + 1];
        let b = data[pos + 2];
        pos += 3;

        let before = buf.clone();
        let before_oracle = oracle.clone();
        let mut step1_mutated = false;
        let res: Result<()> = FuzzAccount::edit(&mut buf, |acc| {
            match op {
                0 => {
                    let f = a & 1 == 1;
                    acc.set_flag(f);
                    oracle.flag = f;
                }
                1 => {
                    let v = if a & 1 == 0 { None } else { Some(u32::from(b)) };
                    acc.set_opt_val(match v {
                        Some(x) => FixedOption::some(x),
                        None => FixedOption::none(),
                    });
                    oracle.opt_val = v;
                }
                2 => {
                    let s = [u16::from(a), u16::from(b), u16::from(a ^ b)];
                    acc.set_slots(s);
                    oracle.slots = s;
                }
                3 => {
                    let s = ascii_str(a, usize::from(b % 12));
                    acc.note().set(&s)?;
                    oracle.note = s;
                }
                4 => {
                    let s = ascii_str(a, usize::from(b % 8));
                    acc.note().append(&s)?;
                    oracle.note.push_str(&s);
                }
                5 => {
                    let v = u64::from(a) * 10 + u64::from(b);
                    acc.nums().push(v)?;
                    oracle.nums.push(v);
                }
                6 => {
                    let i = usize::from(a % 6);
                    if i < oracle.nums.len() {
                        let got = acc.nums().swap_remove(i)?;
                        assert_eq!(got, oracle.nums.swap_remove(i));
                    } else {
                        acc.nums().swap_remove(i)?;
                    }
                }
                7 => {
                    if oracle.nums.len() >= 2 {
                        let i = usize::from(a) % oracle.nums.len();
                        let j = usize::from(b) % oracle.nums.len();
                        let mut fl = acc.nums().fixed_mut()?;
                        if i == j {
                            assert!(fl.get_disjoint_mut([i, j]).is_err());
                        } else {
                            let [mut x, mut y] = fl.get_disjoint_mut([i, j])?;
                            x.update(|v| *v = v.wrapping_add(1))?;
                            y.update(|v| *v = v.wrapping_add(2))?;
                            oracle.nums[i] = oracle.nums[i].wrapping_add(1);
                            oracle.nums[j] = oracle.nums[j].wrapping_add(2);
                        }
                    }
                }
                8 => {
                    let s = ascii_str(a, usize::from(b % 6));
                    let w = [u16::from(a), u16::from(b)];
                    acc.items().push(FuzzItemInit {
                        tag: u32::from(a),
                        label: &s,
                        weights: &w,
                    })?;
                    oracle.items.push((u32::from(a), s, w.to_vec()));
                }
                9 => {
                    let i = usize::from(a % 4);
                    let s = ascii_str(b, usize::from(a % 6));
                    if i < oracle.items.len() {
                        acc.items().at_mut(i)?.label()?.set(&s)?;
                        oracle.items[i].1 = s;
                    } else {
                        acc.items().at_mut(i)?;
                    }
                }
                10 => {
                    let i = usize::from(a % 4);
                    if i < oracle.items.len() {
                        acc.items().remove(i)?;
                        oracle.items.remove(i);
                    } else {
                        acc.items().remove(i)?;
                    }
                }
                11 => {
                    let k = u16::from(a % 12);
                    let v = u64::from(b) * 5;
                    acc.balances().upsert(k, 0, |x| {
                        *x = v;
                        Ok(())
                    })?;
                    oracle.balances.insert(k, v);
                }
                12 => {
                    let k = u16::from(a % 12);
                    let got = acc.balances().remove(&k)?;
                    assert_eq!(got, oracle.balances.remove(&k));
                }
                13 => {
                    let k = u16::from(a % 12);
                    let s = ascii_str(b, usize::from(a % 6));
                    let inserted = acc.labels().insert(k, &s)?;
                    let existed = oracle.labels.insert(k, s).is_some();
                    assert_eq!(inserted, !existed);
                }
                14 => {
                    let k = u16::from(a % 12);
                    let got = acc.labels().remove(&k)?.is_some();
                    assert_eq!(got, oracle.labels.remove(&k).is_some());
                }
                15 => {
                    let next = if a & 1 == 0 {
                        None
                    } else {
                        Some(ascii_str(b, usize::from(a % 8)))
                    };
                    acc.memo().set(next.as_deref())?;
                    oracle.memo = next;
                }
                16 => {
                    // Single-pass extend_sorted on balances (insert-if-absent; existing keys untouched).
                    let k1 = u16::from(a % 8);
                    let k2 = k1 + 1 + u16::from(b % 4);
                    let entries = [(k1, u64::from(a) + 1), (k2, u64::from(b) + 2)];
                    let inserted = acc.balances().extend_sorted(&entries)?;
                    let mut exp_ins = 0usize;
                    for (k, v) in entries {
                        if let std::collections::btree_map::Entry::Vacant(e) =
                            oracle.balances.entry(k)
                        {
                            e.insert(v);
                            exp_ins += 1;
                        }
                    }
                    assert_eq!(inserted, exp_ins);
                }
                17 => {
                    // Single-pass remove_sorted on balances.
                    let k1 = u16::from(a % 8);
                    let k2 = k1 + 1 + u16::from(b % 4);
                    let keys = [k1, k2];
                    let removed = acc.balances().remove_sorted(&keys)?;
                    let mut exp_rem = 0usize;
                    for k in keys {
                        if oracle.balances.remove(&k).is_some() {
                            exp_rem += 1;
                        }
                    }
                    assert_eq!(removed, exp_rem);
                }
                18 => {
                    // Single-search conditional remove_if on balances.
                    let k = u16::from(a % 12);
                    let thresh = u64::from(b) * 2;
                    let removed = acc.balances().remove_if(&k, |&v| Ok(v >= thresh))?;
                    let expected = match oracle.balances.get(&k).copied() {
                        Some(v) if v >= thresh => oracle.balances.remove(&k),
                        _ => None,
                    };
                    assert_eq!(removed, expected);
                }
                19 => {
                    // entry_or_insert on variable map labels + nested Str edit on the returned
                    // handle. Track whether step 1 actually inserted so Theorem A is checked
                    // cleanly on both mutations without losing insert-branch AncestorRun coverage.
                    let k = u16::from(a % 10);
                    let def = ascii_str(a, usize::from(b % 4));
                    let next = ascii_str(b, usize::from(a % 5));
                    let was_absent = !oracle.labels.contains_key(&k);
                    let mut entry = acc.labels().entry_or_insert(k, &def)?;
                    if was_absent {
                        oracle.labels.insert(k, def);
                        step1_mutated = true;
                    }
                    entry.set(&next)?;
                    oracle.labels.insert(k, next);
                }
                20 => {
                    // Single atomic op: either update padded fixed enum OR replace variable enum
                    // (keeps Theorem A zero-write-on-Err exact under tight capacity).
                    if a & 1 == 0 {
                        let pe = match b % 3 {
                            0 => FuzzPadEnum::Empty,
                            1 => FuzzPadEnum::Flag(a & 2 != 0),
                            _ => FuzzPadEnum::Wide(u32::from(b) * 11),
                        };
                        acc.set_pad_enum(pe)?;
                        oracle.pad_enum = pe;
                    } else {
                        match b % 3 {
                            0 => {
                                acc.status_mut().set(FuzzVarEnumInit::None)?;
                                oracle.status = OracleStatus::None;
                            }
                            1 => {
                                let msg = ascii_str(a, usize::from(b % 6));
                                acc.status_mut().set(FuzzVarEnumInit::Text { msg: &msg })?;
                                oracle.status = OracleStatus::Text(msg);
                            }
                            _ => {
                                let n = u16::from(a);
                                let ok = b & 1 == 1;
                                acc.status_mut().set(FuzzVarEnumInit::Pair { n, ok })?;
                                oracle.status = OracleStatus::Pair(n, ok);
                            }
                        }
                    }
                }
                21 => {
                    // Variable enum in-place variant record projection (tag 2 = Text).
                    let msg = ascii_str(b, usize::from(a % 6));
                    let mut rec = acc.status_mut().into_variant_record(2, 0, 1)?;
                    rec.var_str(0)?.set(&msg)?;
                    oracle.status = OracleStatus::Text(msg);
                }
                22 => {
                    // Single atomic op: truncate note, pop item, edit memo, or set_none on memo.
                    match b % 3 {
                        0 => {
                            let new_len = usize::from(a % 5);
                            acc.note().truncate(new_len)?;
                            if new_len < oracle.note.len() {
                                oracle.note.truncate(new_len);
                            }
                        }
                        1 => {
                            let popped = acc.items().pop()?.is_some();
                            assert_eq!(popped, oracle.items.pop().is_some());
                        }
                        _ => {
                            if oracle.memo.is_some() {
                                let next = ascii_str(a, usize::from(b % 4));
                                acc.memo().some_mut()?.set(&next)?;
                                oracle.memo = Some(next);
                            } else {
                                acc.memo().set_none()?;
                                oracle.memo = None;
                            }
                        }
                    }
                }
                _ => {
                    // Single atomic op: nested record list push OR SliceFixedMapMut::get_disjoint_by_index_mut.
                    if b & 1 == 0 {
                        if !oracle.items.is_empty() {
                            let idx = usize::from(a) % oracle.items.len();
                            let w = u16::from(b);
                            acc.items().at_mut(idx)?.weights()?.push(w)?;
                            oracle.items[idx].2.push(w);
                        }
                    } else if oracle.balances.len() >= 2 {
                        let len = oracle.balances.len();
                        let i = usize::from(a) % len;
                        let j = usize::from(b) % len;
                        let mut fm = acc.balances().fixed_mut()?;
                        if i == j {
                            assert!(fm.get_disjoint_by_index_mut([i, j]).is_err());
                        } else {
                            let [mut x, mut y] = fm.get_disjoint_by_index_mut([i, j])?;
                            let vx = x.get()?;
                            let vy = y.get()?;
                            x.set(vx.wrapping_add(1));
                            y.set(vy.wrapping_add(2));
                            let keys: Vec<u16> = oracle.balances.keys().copied().collect();
                            *oracle.balances.get_mut(&keys[i]).unwrap() = vx.wrapping_add(1);
                            *oracle.balances.get_mut(&keys[j]).unwrap() = vy.wrapping_add(2);
                        }
                    }
                }
            }
            Ok(())
        });

        if res.is_err() && !step1_mutated {
            // Theorem A: zero byte writes on any Err!
            assert_eq!(buf, before, "Theorem A violated on op={op}");
            oracle = before_oracle;
        } else {
            // Either the op succeeded, or step 1 of op=19 inserted a new entry before step 2
            // returned Err (preserving step 1's exact canonical state with zero step-2 writes).
            let active = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
            let expected = oracle.encode();
            assert_eq!(
                &buf[..active],
                expected.as_slice(),
                "oracle mismatch on op={op}"
            );
            FuzzAccount::read(&buf[..active])
                .unwrap()
                .validate()
                .unwrap();
        }
    }
}

/// Deterministic edit seeds exercising all 24 v0.5 mutation paths and corrupt-root resilience.
pub fn edit_seeds() -> Vec<(&'static str, Vec<u8>)> {
    let mut corrupt = vec![0x80];
    corrupt.extend_from_slice(&Oracle::default_seed().encode());
    if let Some(last) = corrupt.last_mut() {
        *last ^= 0xff;
    }
    vec![
        (
            "all_ops",
            vec![
                60, 0, 1, 2, 1, 1, 9, 2, 3, 4, 3, 1, 5, 4, 2, 3, 5, 7, 8, 6, 0, 0, 7, 0, 1, 8, 5,
                4, 9, 0, 3, 10, 0, 0, 11, 4, 9, 12, 1, 0, 13, 5, 3, 14, 1, 0, 15, 1, 4, 16, 2, 3,
                17, 1, 2, 18, 9, 0, 19, 4, 3, 20, 1, 1, 21, 2, 3, 22, 2, 1, 23, 0, 1,
            ],
        ),
        (
            "tight_capacity",
            vec![
                0, 3, 1, 11, 4, 2, 7, 5, 1, 2, 8, 3, 5, 13, 2, 5, 16, 2, 3, 19, 3, 5, 20, 1, 1,
            ],
        ),
        (
            "entry_or_insert_tight",
            vec![
                0, 3, 1, 11, 4, 2, 7, 5, 1, 2, 8, 3, 5, 13, 2, 5, 16, 6, 3, 19, 67, 5, 20, 1, 2, 8,
                3, 5, 13, 2, 5, 16, 6, 19, 3, 3, 5, 20, 1, 1, 11, 4, 2, 255, 255, 8, 5, 2, 7, 3,
                12, 255, 5, 16, 6, 3, 0, 3, 1, 255, 255, 255, 255, 255, 6, 3, 37, 3, 5, 20, 19, 19,
                5, 20, 181, 181, 181, 181, 181, 181, 181, 181, 181, 1, 181, 181, 1, 181, 1, 1,
            ],
        ),
        ("corrupt_root", corrupt),
    ]
}
