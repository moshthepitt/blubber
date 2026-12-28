//! Replayable Wire Format v2 differential validation and edit oracles for Blubber v0.6.
//!
//! - [`validate`] checks exact accept/reject parity between `blubber::Schema::validate` /
//!   `Account::open_verified` and the independent `blubber-model` oracle across representative
//!   Wire Format v2 schemas (scalars, arrays, newtypes, `FixedOption`, `Option`, `FlatList`,
//!   `ChunkedList`, `FlatMap`, `FlatSet`, `PagedMap`, `PagedSet`, fixed/padded/variable enums,
//!   and full 16-byte Envelope v2 accounts).
//! - [`edit`] runs both valid-root differential editing (checking byte-for-byte agreement with
//!   `blubber-model` on `Ok` and Theorem A zero-write rollback on `Err`) and corrupt-root fuzzing.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};

use blubber::prelude::*;
use blubber_model::{
    EnumKind, EnumVariant, IntWidth::*, Key as MKey, KeySchema, Schema as MSchema, Value as MVal,
    HEADER_LEN,
};

const MAX_INPUT: usize = 65_536;
const MAX_ITER_PROBES: usize = 256;

/// Domain-separated newtype (Tag 10).
#[blubber::newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FuzzId(pub u32);

/// Nested variable record fuzzed inside lists, maps, and accounts.
#[blubber::record]
pub struct FuzzItem {
    /// Newtype tag scalar.
    pub id: FuzzId,
    /// Variable UTF-8 label.
    pub label: Str,
    /// Variable fixed-stride list.
    pub weights: FlatList<u16>,
}

/// Padded fixed enum fuzzed in validation and edits.
#[blubber::record(fixed, padded)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuzzPadEnum {
    /// Unit variant.
    Empty = 0,
    /// Bool payload.
    Flag(bool) = 1,
    /// Wide u32 payload.
    Wide(u32) = 5,
}

/// Equal-width non-padded fixed enum fuzzed in validation.
#[blubber::record(fixed)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuzzEqFixed {
    /// Left variant.
    Left(u16) = 0,
    /// Right variant.
    Right(u16) = 1,
}

/// Variable enum fuzzed in validation and edits.
#[blubber::record]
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

/// Comprehensive v0.6 account exercising all Wire Format v2 collection families.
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
    /// Fixed-stride flat list.
    pub nums: FlatList<u64>,
    /// Blocked chunked list of UTF-8 strings.
    pub chunks: ChunkedList<Str, 4>,
    /// Variable-element flat list of nested records.
    pub items: FlatList<FuzzItem>,
    /// Fixed-value flat map.
    pub balances: FlatMap<u16, u64>,
    /// Paged map with variable `Str` keys and `Str` values.
    pub labels: PagedMap<Str, Str, 256>,
    /// Flat set of newtype IDs.
    pub id_set: FlatSet<FuzzId>,
    /// Paged set of `Str` keys.
    pub tag_set: PagedSet<Str, 256>,
    /// Optional variable string.
    pub memo: Option<Str>,
    /// Variable enum field.
    pub status: FuzzVarEnum,
}

fn item_model_schema() -> MSchema {
    MSchema::Struct(vec![
        MSchema::Newtype(Box::new(MSchema::Unsigned(W4))),
        MSchema::Str,
        MSchema::FlatList(Box::new(MSchema::Unsigned(W2))),
    ])
}

fn pad_enum_model_schema() -> MSchema {
    MSchema::Enum {
        kind: EnumKind::PaddedFixed,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: None,
            },
            EnumVariant {
                tag: 1,
                payload: Some(MSchema::Bool),
            },
            EnumVariant {
                tag: 5,
                payload: Some(MSchema::Unsigned(W4)),
            },
        ],
    }
}

fn eq_enum_model_schema() -> MSchema {
    MSchema::Enum {
        kind: EnumKind::EqualFixed,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: Some(MSchema::Unsigned(W2)),
            },
            EnumVariant {
                tag: 1,
                payload: Some(MSchema::Unsigned(W2)),
            },
        ],
    }
}

fn var_enum_model_schema() -> MSchema {
    MSchema::Enum {
        kind: EnumKind::Variable,
        variants: vec![
            EnumVariant {
                tag: 0,
                payload: None,
            },
            EnumVariant {
                tag: 2,
                payload: Some(MSchema::Struct(vec![MSchema::Str])),
            },
            EnumVariant {
                tag: 7,
                payload: Some(MSchema::Struct(vec![MSchema::Unsigned(W2), MSchema::Bool])),
            },
        ],
    }
}

fn account_model_schema() -> MSchema {
    MSchema::Struct(vec![
        MSchema::Bool,
        MSchema::FixedOption(Box::new(MSchema::Unsigned(W4))),
        MSchema::F64,
        MSchema::Array {
            len: 3,
            elem: Box::new(MSchema::Unsigned(W2)),
        },
        pad_enum_model_schema(),
        MSchema::Str,
        MSchema::FlatList(Box::new(MSchema::Unsigned(W8))),
        MSchema::ChunkedList {
            elem: Box::new(MSchema::Str),
            block_size: 4,
        },
        MSchema::FlatList(Box::new(item_model_schema())),
        MSchema::FlatMap {
            key: KeySchema::Unsigned(W2),
            val: Box::new(MSchema::Unsigned(W8)),
        },
        MSchema::PagedMap {
            key: KeySchema::Str,
            val: Box::new(MSchema::Str),
            page_size: 256,
        },
        MSchema::FlatSet(KeySchema::Newtype(Box::new(KeySchema::Unsigned(W4)))),
        MSchema::PagedSet {
            key: KeySchema::Str,
            page_size: 256,
        },
        MSchema::Option(Box::new(MSchema::Str)),
        var_enum_model_schema(),
    ])
}

fn check_schema<S: Schema>(model: &MSchema, bytes: &[u8]) {
    let prod = S::validate(bytes);
    let ref_dec = model.decode(bytes);
    assert_eq!(
        prod.is_ok(),
        ref_dec.is_ok(),
        "validation parity mismatch: prod={prod:?} model={ref_dec:?}"
    );
    if prod.is_ok() {
        let _ = S::open_ref(bytes, 0).expect("validated open_ref");
    }
}

/// Validates arbitrary fuzz bytes across 20 representative Wire Format v2 schemas against
/// `blubber` and `blubber-model`.
pub fn validate(data: &[u8]) {
    if data.len() < 2 || data.len() > MAX_INPUT {
        return;
    }
    let selector = data[0] % 20;
    let payload = &data[2..];
    match selector {
        0 => check_schema::<bool>(&MSchema::Bool, payload),
        1 => check_schema::<f32>(&MSchema::F32, payload),
        2 => check_schema::<f64>(&MSchema::F64, payload),
        3 => check_schema::<[u16; 3]>(
            &MSchema::Array {
                len: 3,
                elem: Box::new(MSchema::Unsigned(W2)),
            },
            payload,
        ),
        4 => check_schema::<[bool; 3]>(
            &MSchema::Array {
                len: 3,
                elem: Box::new(MSchema::Bool),
            },
            payload,
        ),
        5 => check_schema::<FixedOption<u32>>(
            &MSchema::FixedOption(Box::new(MSchema::Unsigned(W4))),
            payload,
        ),
        6 => check_schema::<Str>(&MSchema::Str, payload),
        7 => check_schema::<FlatList<u64>>(
            &MSchema::FlatList(Box::new(MSchema::Unsigned(W8))),
            payload,
        ),
        8 => check_schema::<FlatList<Str>>(&MSchema::FlatList(Box::new(MSchema::Str)), payload),
        9 => check_schema::<ChunkedList<Str, 4>>(
            &MSchema::ChunkedList {
                elem: Box::new(MSchema::Str),
                block_size: 4,
            },
            payload,
        ),
        10 => check_schema::<FlatList<FuzzItem>>(
            &MSchema::FlatList(Box::new(item_model_schema())),
            payload,
        ),
        11 => check_schema::<FlatMap<u16, u64>>(
            &MSchema::FlatMap {
                key: KeySchema::Unsigned(W2),
                val: Box::new(MSchema::Unsigned(W8)),
            },
            payload,
        ),
        12 => check_schema::<FlatMap<i16, Str>>(
            &MSchema::FlatMap {
                key: KeySchema::Signed(W2),
                val: Box::new(MSchema::Str),
            },
            payload,
        ),
        13 => check_schema::<PagedMap<Str, u64, 256>>(
            &MSchema::PagedMap {
                key: KeySchema::Str,
                val: Box::new(MSchema::Unsigned(W8)),
                page_size: 256,
            },
            payload,
        ),
        14 => check_schema::<FlatSet<FuzzId>>(
            &MSchema::FlatSet(KeySchema::Newtype(Box::new(KeySchema::Unsigned(W4)))),
            payload,
        ),
        15 => check_schema::<PagedSet<Str, 256>>(
            &MSchema::PagedSet {
                key: KeySchema::Str,
                page_size: 256,
            },
            payload,
        ),
        16 => check_schema::<Option<Str>>(&MSchema::Option(Box::new(MSchema::Str)), payload),
        17 => check_schema::<FuzzPadEnum>(&pad_enum_model_schema(), payload),
        18 => check_schema::<FuzzEqFixed>(&eq_enum_model_schema(), payload),
        _ => {
            let model = account_model_schema();
            let prod = FuzzAccount::open_verified(payload);
            let ref_acc = model.decode_account(FuzzAccount::DISCRIMINATOR, payload);
            assert_eq!(
                prod.is_ok(),
                ref_acc.is_ok(),
                "account parity mismatch: prod_ok={} ref={ref_acc:?}",
                prod.is_ok()
            );
            if let Ok(view) = FuzzAccount::open(payload) {
                let _ = view.flag();
                let _ = view.opt_val();
                let _ = view.ratio();
                let _ = view.slots();
                let _ = view.pad_enum();
                let _ = view.note();
                let _ = view.nums();
                let _ = view.chunks();
                let _ = view.items();
                let _ = view.balances();
                let _ = view.labels();
                let _ = view.id_set();
                let _ = view.tag_set();
                let _ = view.memo();
                let _ = view.status();
            }
        }
    }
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
    chunks: Vec<String>,
    items: Vec<(u32, String, Vec<u16>)>,
    balances: BTreeMap<u16, u64>,
    labels: BTreeMap<String, String>,
    id_set: BTreeSet<u32>,
    tag_set: BTreeSet<String>,
    memo: Option<String>,
    status: OracleStatus,
    edit_gen: u16,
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
            chunks: vec!["c0".into(), "c1".into()],
            items: vec![(1, "a".into(), vec![5, 6])],
            balances: BTreeMap::from([(1, 100), (2, 200), (3, 300)]),
            labels: BTreeMap::from([("k1".into(), "one".into())]),
            id_set: BTreeSet::from([1, 2]),
            tag_set: BTreeSet::from(["t1".into()]),
            memo: Some("m".into()),
            status: OracleStatus::Text("ok".into()),
            edit_gen: 0,
        }
    }

    fn to_value(&self) -> MVal {
        let pad_val = match self.pad_enum {
            FuzzPadEnum::Empty => MVal::Enum {
                tag: 0,
                payload: None,
            },
            FuzzPadEnum::Flag(b) => MVal::Enum {
                tag: 1,
                payload: Some(Box::new(MVal::Bool(b))),
            },
            FuzzPadEnum::Wide(w) => MVal::Enum {
                tag: 5,
                payload: Some(Box::new(MVal::Unsigned(u128::from(w)))),
            },
        };
        let status_val = match &self.status {
            OracleStatus::None => MVal::Enum {
                tag: 0,
                payload: None,
            },
            OracleStatus::Text(s) => MVal::Enum {
                tag: 2,
                payload: Some(Box::new(MVal::Struct(vec![MVal::Str(s.clone())]))),
            },
            OracleStatus::Pair(n, ok) => MVal::Enum {
                tag: 7,
                payload: Some(Box::new(MVal::Struct(vec![
                    MVal::Unsigned(u128::from(*n)),
                    MVal::Bool(*ok),
                ]))),
            },
        };
        MVal::Struct(vec![
            MVal::Bool(self.flag),
            MVal::FixedOption(
                self.opt_val
                    .map(|v| Box::new(MVal::Unsigned(u128::from(v)))),
            ),
            MVal::F64(self.ratio),
            MVal::Array(
                self.slots
                    .iter()
                    .map(|&s| MVal::Unsigned(u128::from(s)))
                    .collect(),
            ),
            pad_val,
            MVal::Str(self.note.clone()),
            MVal::List(
                self.nums
                    .iter()
                    .map(|&x| MVal::Unsigned(u128::from(x)))
                    .collect(),
            ),
            MVal::List(self.chunks.iter().cloned().map(MVal::Str).collect()),
            MVal::List(
                self.items
                    .iter()
                    .map(|(t, l, w)| {
                        MVal::Struct(vec![
                            MVal::Newtype(Box::new(MVal::Unsigned(u128::from(*t)))),
                            MVal::Str(l.clone()),
                            MVal::List(w.iter().map(|&x| MVal::Unsigned(u128::from(x))).collect()),
                        ])
                    })
                    .collect(),
            ),
            MVal::Map(
                self.balances
                    .iter()
                    .map(|(&k, &v)| (MKey::Unsigned(u128::from(k)), MVal::Unsigned(u128::from(v))))
                    .collect(),
            ),
            MVal::Map(
                self.labels
                    .iter()
                    .map(|(k, v)| (MKey::Str(k.clone()), MVal::Str(v.clone())))
                    .collect(),
            ),
            MVal::Set(
                self.id_set
                    .iter()
                    .map(|&id| MKey::Newtype(Box::new(MKey::Unsigned(u128::from(id)))))
                    .collect(),
            ),
            MVal::Set(self.tag_set.iter().cloned().map(MKey::Str).collect()),
            MVal::Option(self.memo.clone().map(|s| Box::new(MVal::Str(s)))),
            status_val,
        ])
    }

    fn encode(&self) -> Vec<u8> {
        let schema = account_model_schema();
        let val = self.to_value();
        let body = schema.encode(&val).unwrap();
        schema
            .encode_account(
                FuzzAccount::DISCRIMINATOR,
                &val,
                HEADER_LEN + body.len(),
                self.edit_gen,
            )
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
    let _ = FuzzAccount::open_verified(&buf);
    if let Ok(view) = FuzzAccount::open(&buf) {
        let _ = view.flag();
        let _ = view.opt_val();
        let _ = view.ratio();
        let _ = view.slots();
        let _ = view.pad_enum();
        let _ = view.note();
        if let Ok(nums) = view.nums() {
            let _ = nums.get(0);
            if let Ok(it) = nums.iter() {
                for x in it.take(MAX_ITER_PROBES) {
                    let _ = x;
                }
            }
        }
        if let Ok(ch) = view.chunks() {
            let _ = ch.get(0);
            let _ = ch.validate_str_batched();
        }
        if let Ok(bal) = view.balances() {
            let _ = bal.get(&1);
        }
        if let Ok(lbl) = view.labels() {
            let _ = lbl.get_path_checked("k1");
        }
        let _ = view.memo();
        let _ = view.status();
    }
    // Single-op Theorem A check on corrupt bytes: any Err must leave `buf` 100% unchanged!
    for op in 0..8u8 {
        let before = buf.clone();
        let res = FuzzAccount::edit(&mut buf, |mut acc| match op {
            0 => acc.note().set("z"),
            1 => acc.nums().push(42),
            2 => acc.chunks().push("c"),
            3 => acc
                .balances()
                .extend_sorted(&[(1, 10), (5, 50)])
                .map(|_| ()),
            4 => acc.balances().remove_sorted(&[1, 5]).map(|_| ()),
            5 => acc.labels().upsert("k2", "v2"),
            6 => match acc.memo().some_mut()? {
                Some(mut s) => s.set("y"),
                None => Ok(()),
            },
            _ => match acc.status().as_text_mut()? {
                Some(t) => t.msg()?.set("q"),
                None => Ok(()),
            },
        });
        if res.is_err() {
            assert_eq!(buf, before, "Theorem A violated on corrupt root op={op}");
        }
    }
}

/// Executes a bounded sequence of Wire Format v2 account edits (differential or corrupt-root).
pub fn edit(data: &[u8]) {
    if data.is_empty() || data.len() > MAX_INPUT {
        return;
    }
    if data[0] & 0x80 != 0 {
        fuzz_corrupt_root(&data[1..]);
        return;
    }

    let mut oracle = Oracle::default_seed();
    let cap = 512 + usize::from(data[0] & 0x7f) * 8;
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
            chunks: &["c0", "c1"],
            items: &[FuzzItemInit {
                id: FuzzId(1),
                label: "a",
                weights: &[5, 6],
            }],
            balances: &[(1, 100), (2, 200), (3, 300)],
            labels: &[("k1", "one")],
            id_set: &[FuzzId(1), FuzzId(2)],
            tag_set: &["t1"],
            memo: Some("m"),
            status: FuzzVarEnumInit::Text { msg: "ok" },
        },
    )
    .expect("initial capacity fits") as usize;
    assert_eq!(&buf[..init_used], oracle.encode().as_slice());

    let schema = account_model_schema();
    let mut pos = 1;
    let mut steps = 0;
    while pos + 2 < data.len() && steps < 24 {
        steps += 1;
        let op = data[pos] % 16;
        let a = data[pos + 1];
        let b = data[pos + 2];
        pos += 3;

        let before = buf.clone();
        let before_oracle = oracle.clone();
        let res: Result<()> = FuzzAccount::edit(&mut buf, |mut acc| {
            match op {
                0 => {
                    let f = a & 1 == 1;
                    acc.set_flag(f);
                    oracle.flag = f;
                }
                1 => {
                    let v = if a & 1 == 0 { None } else { Some(u32::from(b)) };
                    acc.set_opt_val(FixedOption(v));
                    oracle.opt_val = v;
                }
                2 => {
                    let s = [u16::from(a), u16::from(b), u16::from(a ^ b)];
                    acc.set_slots(s);
                    oracle.slots = s;
                }
                3 => {
                    let s = ascii_str(a, usize::from(b % 10));
                    acc.note().set(&s)?;
                    oracle.note = s;
                }
                4 => {
                    let s = ascii_str(a, usize::from(b % 6));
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
                        let got = acc.nums().swap_remove(i as u32)?;
                        let exp = oracle.nums.swap_remove(i);
                        assert_eq!(got, exp);
                    }
                }
                7 => {
                    let s = ascii_str(a, usize::from(b % 8));
                    acc.chunks().push(&s)?;
                    oracle.chunks.push(s);
                }
                8 => {
                    let i = usize::from(a % 6);
                    if i < oracle.chunks.len() {
                        acc.chunks().remove(i as u32)?;
                        oracle.chunks.remove(i);
                    }
                }
                9 => {
                    let k = u16::from(a % 8);
                    let v = u64::from(b) * 10;
                    let _ = acc.balances().upsert(k, v)?;
                    oracle.balances.insert(k, v);
                }
                10 => {
                    let k = u16::from(a % 8);
                    let got = acc.balances().remove(&k)?;
                    let exp = oracle.balances.remove(&k).is_some();
                    assert_eq!(got, exp);
                }
                11 => {
                    let k = ascii_str(a % 6, 2);
                    let v = ascii_str(b, usize::from(b % 6));
                    acc.labels().upsert(&k, &v)?;
                    oracle.labels.insert(k, v);
                }
                12 => {
                    let k = ascii_str(a % 6, 2);
                    let got = acc.labels().remove(&k)?;
                    let exp = oracle.labels.remove(&k).is_some();
                    assert_eq!(got, exp);
                }
                13 => {
                    let id = u32::from(a % 8);
                    let got = acc.id_set().insert(FuzzId(id))?;
                    let exp = oracle.id_set.insert(id);
                    assert_eq!(got, exp);
                }
                14 => {
                    let t = ascii_str(a % 6, 2);
                    let got = acc.tag_set().insert(&t)?;
                    let exp = oracle.tag_set.insert(t);
                    assert_eq!(got, exp);
                }
                _ => match a % 3 {
                    0 => {
                        acc.status().set(FuzzVarEnumInit::None)?;
                        oracle.status = OracleStatus::None;
                    }
                    1 => {
                        let s = ascii_str(a, usize::from(b % 6));
                        acc.status().set(FuzzVarEnumInit::Text { msg: &s })?;
                        oracle.status = OracleStatus::Text(s);
                    }
                    _ => {
                        let n = u16::from(a);
                        let ok = (b & 1) == 1;
                        acc.status().set(FuzzVarEnumInit::Pair { n, ok })?;
                        oracle.status = OracleStatus::Pair(n, ok);
                    }
                },
            }
            Ok(())
        });

        match res {
            Ok(()) => {
                oracle.edit_gen = oracle.edit_gen.wrapping_add(1);
                let decoded = schema
                    .decode_account(FuzzAccount::DISCRIMINATOR, &buf)
                    .expect("model decodes valid post-edit buffer");
                assert_eq!(decoded.value, oracle.to_value(), "logical state parity");
                assert_eq!(decoded.edit_gen, oracle.edit_gen, "edit_gen parity");
                let _ = FuzzAccount::open_verified(&buf).expect("open_verified after edit");
            }
            Err(_) => {
                assert_eq!(buf, before, "Theorem A violated on valid-root Err op={op}");
                oracle = before_oracle;
            }
        }
    }
}

/// Deterministic validation seeds covering all 20 Wire Format v2 schema families.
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
    out.push(("str", enc(6, b"hello \xc3\xa9".to_vec())));
    out.push((
        "flat_list_u64",
        enc(7, vec![1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
    ));
    let flat_str = MSchema::FlatList(Box::new(MSchema::Str))
        .encode(&MVal::List(vec![
            MVal::Str("a".into()),
            MVal::Str("bc".into()),
        ]))
        .unwrap();
    out.push(("flat_list_str", enc(8, flat_str)));
    let chunked_str = MSchema::ChunkedList {
        elem: Box::new(MSchema::Str),
        block_size: 4,
    }
    .encode(&MVal::List(vec![
        MVal::Str("c0".into()),
        MVal::Str("c1".into()),
    ]))
    .unwrap();
    out.push(("chunked_list_str", enc(9, chunked_str)));
    let items = MSchema::FlatList(Box::new(item_model_schema()))
        .encode(&MVal::List(vec![MVal::Struct(vec![
            MVal::Newtype(Box::new(MVal::Unsigned(9))),
            MVal::Str("it".into()),
            MVal::List(vec![MVal::Unsigned(3)]),
        ])]))
        .unwrap();
    out.push(("flat_list_item", enc(10, items)));
    let fm_fixed = MSchema::FlatMap {
        key: KeySchema::Unsigned(W2),
        val: Box::new(MSchema::Unsigned(W8)),
    }
    .encode(&MVal::Map(BTreeMap::from([
        (MKey::Unsigned(1), MVal::Unsigned(10)),
        (MKey::Unsigned(3), MVal::Unsigned(30)),
    ])))
    .unwrap();
    out.push(("flat_map_fixed", enc(11, fm_fixed)));
    let fm_var = MSchema::FlatMap {
        key: KeySchema::Signed(W2),
        val: Box::new(MSchema::Str),
    }
    .encode(&MVal::Map(BTreeMap::from([
        (MKey::Signed(-1), MVal::Str("neg".into())),
        (MKey::Signed(1), MVal::Str("pos".into())),
    ])))
    .unwrap();
    out.push(("flat_map_var", enc(12, fm_var)));
    let pm = MSchema::PagedMap {
        key: KeySchema::Str,
        val: Box::new(MSchema::Unsigned(W8)),
        page_size: 256,
    }
    .encode(&MVal::Map(BTreeMap::from([
        (MKey::Str("a".into()), MVal::Unsigned(1)),
        (MKey::Str("b".into()), MVal::Unsigned(2)),
    ])))
    .unwrap();
    out.push(("paged_map_str", enc(13, pm)));
    let fs = MSchema::FlatSet(KeySchema::Newtype(Box::new(KeySchema::Unsigned(W4))))
        .encode(&MVal::Set(BTreeSet::from([
            MKey::Newtype(Box::new(MKey::Unsigned(1))),
            MKey::Newtype(Box::new(MKey::Unsigned(2))),
        ])))
        .unwrap();
    out.push(("flat_set", enc(14, fs)));
    let ps = MSchema::PagedSet {
        key: KeySchema::Str,
        page_size: 256,
    }
    .encode(&MVal::Set(BTreeSet::from([
        MKey::Str("x".into()),
        MKey::Str("y".into()),
    ])))
    .unwrap();
    out.push(("paged_set", enc(15, ps)));
    out.push(("opt_some", enc(16, b"\x01ok".to_vec())));
    out.push(("pad_enum", enc(17, vec![5, 1, 2, 3, 4])));
    out.push(("eq_enum", enc(18, vec![1, 9, 0])));
    out.push(("account_full", enc(19, Oracle::default_seed().encode())));
    out
}

/// Deterministic edit seeds exercising differential and corrupt-root histories.
pub fn edit_seeds() -> Vec<(&'static str, Vec<u8>)> {
    let mut seq = vec![32u8];
    for op in 0..16u8 {
        seq.extend_from_slice(&[op, op.wrapping_mul(3), op.wrapping_add(2)]);
    }
    let mut tight = vec![0u8];
    for op in [5u8, 7, 11, 13, 14, 3, 4, 15] {
        tight.extend_from_slice(&[op, 1, 5]);
    }
    let mut corrupt = vec![0x80];
    corrupt.extend_from_slice(&Oracle::default_seed().encode());
    if let Some(b) = corrupt.get_mut(20) {
        *b ^= 0xFF;
    }
    vec![("all_ops", seq), ("tight_cap", tight), ("corrupt", corrupt)]
}
