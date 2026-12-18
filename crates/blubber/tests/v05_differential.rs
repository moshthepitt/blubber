//! Differential oracle (`blubber-model`), Theorem A zero-write-on-Err, adversarial corruption,
//! `FixedOption`, canonical floats, enums, and nested `#[blubber::record]` tests for Blubber v0.5.

#![forbid(unsafe_code)]
#![cfg(feature = "derive")]

use blubber::prelude::*;
use blubber_model::{IntWidth::*, Key, KeySchema, Schema as ModelSchema, Value};
use proptest::prelude::*;
use std::collections::BTreeMap;

#[blubber::record]
pub struct Item {
    pub tag: u32,
    pub label: Str,
    pub weights: List<u16>,
}

#[blubber::account]
pub struct Ledger {
    pub flag: bool,
    pub opt_val: FixedOption<u32>,
    pub ratio: f64,
    pub note: Str,
    pub nums: List<u64>,
    pub items: List<Item>,
    pub balances: Map<u16, u64>,
    pub labels: Map<u16, Str>,
    pub memo: Option<Str>,
}

fn model_schema() -> ModelSchema {
    ModelSchema::Struct(vec![
        ModelSchema::Bool,
        ModelSchema::FixedOption(Box::new(ModelSchema::Unsigned(W4))),
        ModelSchema::F64,
        ModelSchema::Str,
        ModelSchema::List(Box::new(ModelSchema::Unsigned(W8))),
        ModelSchema::List(Box::new(ModelSchema::Struct(vec![
            ModelSchema::Unsigned(W4),
            ModelSchema::Str,
            ModelSchema::List(Box::new(ModelSchema::Unsigned(W2))),
        ]))),
        ModelSchema::Map(KeySchema::Unsigned(W2), Box::new(ModelSchema::Unsigned(W8))),
        ModelSchema::Map(KeySchema::Unsigned(W2), Box::new(ModelSchema::Str)),
        ModelSchema::Option(Box::new(ModelSchema::Str)),
    ])
}

#[derive(Clone, Debug)]
struct Oracle {
    flag: bool,
    opt_val: Option<u32>,
    ratio: f64,
    note: String,
    nums: Vec<u64>,
    items: Vec<(u32, String, Vec<u16>)>,
    balances: BTreeMap<u16, u64>,
    labels: BTreeMap<u16, String>,
    memo: Option<String>,
}

impl Oracle {
    fn encode(&self) -> Vec<u8> {
        let val = Value::Struct(vec![
            Value::Bool(self.flag),
            Value::FixedOption(
                self.opt_val
                    .map(|v| Box::new(Value::Unsigned(u128::from(v)))),
            ),
            Value::F64(self.ratio),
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
        ]);
        let schema = model_schema();
        let len = 12 + schema.encode(&val).unwrap().len();
        schema
            .encode_account(Ledger::DISCRIMINATOR, &val, len)
            .unwrap()
    }
}

#[derive(Clone, Debug)]
enum Op {
    SetFlag(bool),
    SetOpt(Option<u32>),
    SetNote(String),
    AppendNote(String),
    PushNum(u64),
    ExtendNums(Vec<u64>),
    SwapRemoveNum(usize),
    TruncateNums(usize),
    PushItem(u32, String, Vec<u16>),
    EditItemLabel(usize, String),
    PushItemWeight(usize, u16),
    RemoveItem(usize),
    UpsertBalance(u16, u64),
    RemoveBalance(u16),
    InsertLabel(u16, String),
    AppendLabel(u16, String),
    RemoveLabel(u16),
    SetMemo(Option<String>),
    AppendMemo(String),
}

fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        any::<bool>().prop_map(Op::SetFlag),
        prop::option::of(any::<u32>()).prop_map(Op::SetOpt),
        "[a-z]{0,8}".prop_map(Op::SetNote),
        "[a-z]{0,6}".prop_map(Op::AppendNote),
        any::<u64>().prop_map(Op::PushNum),
        prop::collection::vec(any::<u64>(), 0..4).prop_map(Op::ExtendNums),
        (0usize..6).prop_map(Op::SwapRemoveNum),
        (0usize..6).prop_map(Op::TruncateNums),
        (
            any::<u32>(),
            "[a-z]{0,6}",
            prop::collection::vec(any::<u16>(), 0..3)
        )
            .prop_map(|(t, l, w)| Op::PushItem(t, l, w)),
        (0usize..4, "[a-z]{0,6}").prop_map(|(i, s)| Op::EditItemLabel(i, s)),
        (0usize..4, any::<u16>()).prop_map(|(i, w)| Op::PushItemWeight(i, w)),
        (0usize..4).prop_map(Op::RemoveItem),
        (0u16..16, any::<u64>()).prop_map(|(k, v)| Op::UpsertBalance(k, v)),
        (0u16..16).prop_map(Op::RemoveBalance),
        (0u16..16, "[a-z]{0,6}").prop_map(|(k, v)| Op::InsertLabel(k, v)),
        (0u16..16, "[a-z]{0,4}").prop_map(|(k, v)| Op::AppendLabel(k, v)),
        (0u16..16).prop_map(Op::RemoveLabel),
        prop::option::of("[a-z]{0,6}").prop_map(Op::SetMemo),
        "[a-z]{0,4}".prop_map(Op::AppendMemo),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn v05_splice_matches_blubber_model_across_arbitrary_nested_sequences(ops in prop::collection::vec(arb_op(), 1..30)) {
        let mut oracle = Oracle {
            flag: true,
            opt_val: Some(7),
            ratio: 1.5,
            note: "init".into(),
            nums: vec![1, 2],
            items: vec![(1, "a".into(), vec![10])],
            balances: BTreeMap::from([(1, 100), (5, 500)]),
            labels: BTreeMap::from([(2, "two".into())]),
            memo: Some("hi".into()),
        };
        let mut buf = vec![0u8; 4096];
        let used = Ledger::init(&mut buf, LedgerInit {
            flag: oracle.flag,
            opt_val: FixedOption::some(7),
            ratio: oracle.ratio,
            note: "init",
            nums: &[1, 2],
            items: &[ItemInit { tag: 1, label: "a", weights: &[10] }],
            balances: &[(1, 100), (5, 500)],
            labels: &[(2, "two")],
            memo: Some("hi"),
        }).unwrap() as usize;
        let expected = oracle.encode();
        prop_assert_eq!(&buf[..used], expected.as_slice());

        for op in ops {
            let before = buf.clone();
            let res: Result<()> = Ledger::edit(&mut buf, |l| {
                match &op {
                    Op::SetFlag(b) => { l.set_flag(*b); oracle.flag = *b; }
                    Op::SetOpt(v) => {
                        let fv = match *v { Some(x) => FixedOption::some(x), None => FixedOption::none() };
                        l.set_opt_val(fv);
                        oracle.opt_val = *v;
                    }
                    Op::SetNote(s) => { l.note().set(s)?; oracle.note = s.clone(); }
                    Op::AppendNote(s) => { l.note().append(s)?; oracle.note.push_str(s); }
                    Op::PushNum(x) => { l.nums().push(*x)?; oracle.nums.push(*x); }
                    Op::ExtendNums(xs) => { l.nums().extend(xs)?; oracle.nums.extend_from_slice(xs); }
                    Op::SwapRemoveNum(i) => {
                        if *i < oracle.nums.len() {
                            let got = l.nums().swap_remove(*i)?;
                            let exp = oracle.nums.swap_remove(*i);
                            assert_eq!(got, exp);
                        } else {
                            assert!(matches!(l.nums().swap_remove(*i), Err(Error::Fault { kind: ErrorKind::IndexOutOfBounds, .. })));
                        }
                    }
                    Op::TruncateNums(n) => { l.nums().truncate(*n)?; oracle.nums.truncate(*n); }
                    Op::PushItem(t, s, w) => {
                        l.items().push(ItemInit { tag: *t, label: s, weights: w })?;
                        oracle.items.push((*t, s.clone(), w.clone()));
                    }
                    Op::EditItemLabel(i, s) => {
                        if *i < oracle.items.len() {
                            l.items().at_mut(*i)?.label()?.set(s)?;
                            oracle.items[*i].1 = s.clone();
                        } else {
                            assert!(l.items().at_mut(*i).is_err());
                        }
                    }
                    Op::PushItemWeight(i, w) => {
                        if *i < oracle.items.len() {
                            l.items().at_mut(*i)?.weights()?.push(*w)?;
                            oracle.items[*i].2.push(*w);
                        }
                    }
                    Op::RemoveItem(i) => {
                        if *i < oracle.items.len() {
                            l.items().remove(*i)?;
                            oracle.items.remove(*i);
                        }
                    }
                    Op::UpsertBalance(k, v) => {
                        l.balances().upsert(*k, 0, |x| { *x = *v; Ok(()) })?;
                        oracle.balances.insert(*k, *v);
                    }
                    Op::RemoveBalance(k) => {
                        let got = l.balances().remove(k)?;
                        let exp = oracle.balances.remove(k);
                        assert_eq!(got, exp);
                    }
                    Op::InsertLabel(k, v) => {
                        let inserted = l.labels().insert(*k, v)?;
                        let existed = oracle.labels.insert(*k, v.clone()).is_some();
                        assert_eq!(inserted, !existed);
                    }
                    Op::AppendLabel(k, s) => {
                        if let Some(cur) = oracle.labels.get_mut(k) {
                            l.labels().at_mut(k)?.append(s)?;
                            cur.push_str(s);
                        } else {
                            assert!(matches!(l.labels().at_mut(k), Err(Error::Fault { kind: ErrorKind::MissingKey, .. })));
                        }
                    }
                    Op::RemoveLabel(k) => {
                        let got = l.labels().remove(k)?.is_some();
                        let exp = oracle.labels.remove(k).is_some();
                        assert_eq!(got, exp);
                    }
                    Op::SetMemo(m) => {
                        l.memo().set(m.as_deref())?;
                        oracle.memo = m.clone();
                    }
                    Op::AppendMemo(s) => {
                        if let Some(cur) = &mut oracle.memo {
                            l.memo().some_mut()?.append(s)?;
                            cur.push_str(s);
                        } else {
                            assert!(matches!(l.memo().some_mut(), Err(Error::Fault { kind: ErrorKind::MissingValue, .. })));
                        }
                    }
                }
                Ok(())
            });
            if res.is_err() {
                // Theorem A: zero writes on Err
                prop_assert_eq!(&buf, &before);
            } else {
                let active_len = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
                let expected = oracle.encode();
                prop_assert_eq!(&buf[..active_len], expected.as_slice());
                Ledger::read(&buf[..active_len]).unwrap().validate().unwrap();
            }
        }
    }
}

#[test]
fn theorem_a_zero_writes_on_capacity_utf8_and_adversarial_corruption() {
    let mut buf = [0u8; 96];
    let used = Ledger::init(
        &mut buf,
        LedgerInit {
            flag: true,
            opt_val: FixedOption::some(42),
            ratio: 2.5,
            note: "é",
            nums: &[10],
            items: &[],
            balances: &[(1, 100)],
            labels: &[],
            memo: None,
        },
    )
    .unwrap() as usize;

    // 1. Capacity overflow leaves EVERY byte untouched (Theorem A)
    let mut tight = buf[..used].to_vec();
    let before = tight.clone();
    let err = Ledger::edit(&mut tight, |l| {
        l.note().set("way too long for tight buffer")
    });
    assert_eq!(fault_kind(err.unwrap_err()), Some(ErrorKind::Capacity));
    assert_eq!(tight, before);

    fn fault_kind(err: Error) -> Option<ErrorKind> {
        match err {
            Error::Fault { kind, .. } => Some(kind),
            _ => None,
        }
    }

    // 2. Non-UTF-8 char boundary truncate leaves EVERY byte untouched
    let err = Ledger::edit(&mut tight, |l| l.note().truncate(1));
    assert_eq!(fault_kind(err.unwrap_err()), Some(ErrorKind::Utf8Boundary));
    assert_eq!(tight, before);

    // 3. Adversarial corruptions rejected by checked `Ledger::read`
    let mut bad_disc = before.clone();
    bad_disc[0] ^= 1;
    assert_eq!(
        fault_kind(Ledger::read(&bad_disc).err().unwrap()),
        Some(ErrorKind::Discriminator)
    );

    let mut bad_bool = before.clone();
    bad_bool[12] = 2; // flag byte
    assert_eq!(
        fault_kind(Ledger::read(&bad_bool).err().unwrap()),
        Some(ErrorKind::InvalidBool)
    );

    let mut bad_opt = before.clone();
    bad_opt[13] = 2; // FixedOption tag byte
    assert_eq!(
        fault_kind(Ledger::read(&bad_opt).err().unwrap()),
        Some(ErrorKind::InvalidTag)
    );

    let mut bad_nan = before.clone();
    bad_nan[18..26].copy_from_slice(&0x7ff8_0000_0000_0001u64.to_le_bytes());
    assert_eq!(
        fault_kind(Ledger::read(&bad_nan).err().unwrap()),
        Some(ErrorKind::InvalidFloat)
    );

    let mut neg_nan = before.clone();
    neg_nan[18..26].copy_from_slice(&0xfff8_0000_0000_0000u64.to_le_bytes());
    assert_eq!(
        fault_kind(Ledger::read(&neg_nan).err().unwrap()),
        Some(ErrorKind::InvalidFloat)
    );
}

#[blubber::schema]
#[repr(u8)]
enum DiffVarEnum {
    Idle = 0,
    Note { body: Str, count: u32 } = 1,
    Tag(Str) = 2,
}

#[blubber::account]
struct DiffEnumAccount {
    seq: u32,
    state: DiffVarEnum,
    tail: Str,
}

#[test]
fn variable_enum_projection_matches_model_oracle() {
    use blubber_model::{EnumKind, EnumVariant};

    let model_schema = ModelSchema::Struct(vec![
        ModelSchema::Unsigned(W4),
        ModelSchema::Enum {
            kind: EnumKind::Variable,
            variants: vec![
                EnumVariant {
                    tag: 0,
                    payload: None,
                },
                EnumVariant {
                    tag: 1,
                    payload: Some(ModelSchema::Struct(vec![
                        ModelSchema::Str,
                        ModelSchema::Unsigned(W4),
                    ])),
                },
                EnumVariant {
                    tag: 2,
                    payload: Some(ModelSchema::Str),
                },
            ],
        },
        ModelSchema::Str,
    ]);

    let encode_expected = |seq: u32, state: Value, tail: &str| -> Vec<u8> {
        let v = Value::Struct(vec![
            Value::Unsigned(u128::from(seq)),
            state,
            Value::Str(tail.into()),
        ]);
        let body = model_schema.encode(&v).unwrap();
        model_schema
            .encode_account(DiffEnumAccount::DISCRIMINATOR, &v, 12 + body.len())
            .unwrap()
    };

    let mut buf = vec![0u8; 256];
    let used = DiffEnumAccount::init(
        &mut buf,
        DiffEnumAccountInit {
            seq: 1,
            state: DiffVarEnumInit::Note {
                body: "hello",
                count: 7,
            },
            tail: "end",
        },
    )
    .unwrap() as usize;
    let exp0 = encode_expected(
        1,
        Value::Enum {
            tag: 1,
            payload: Some(Box::new(Value::Struct(vec![
                Value::Str("hello".into()),
                Value::Unsigned(7),
            ]))),
        },
        "end",
    );
    assert_eq!(&buf[..used], exp0.as_slice());

    // 1. Wrong variant projection returns WrongVariant with zero writes (Theorem A).
    let snap = buf.clone();
    let err = DiffEnumAccount::edit(&mut buf, |a| {
        let _ = a.state_mut().into_variant_payload::<Str>(2)?;
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(
        err,
        blubber::Error::Fault {
            kind: ErrorKind::WrongVariant,
            ..
        }
    ));
    assert_eq!(buf, snap);

    // 2. Matching record projection mutates both fixed and variable subfields in-place.
    DiffEnumAccount::edit(&mut buf, |a| {
        let mut rec = a.state_mut().into_variant_record(1, 4, 1)?;
        rec.write_fixed::<u32>(0, 42)?;
        rec.var_str(0)?.set("longer-body-text")?;
        Ok(())
    })
    .unwrap();
    let used1 = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    let exp1 = encode_expected(
        1,
        Value::Enum {
            tag: 1,
            payload: Some(Box::new(Value::Struct(vec![
                Value::Str("longer-body-text".into()),
                Value::Unsigned(42),
            ]))),
        },
        "end",
    );
    assert_eq!(&buf[..used1], exp1.as_slice());

    // 3. Switch to tuple variant Tag(Str) and project via into_variant_payload::<Str>(2).
    DiffEnumAccount::edit(&mut buf, |a| {
        a.state_mut().set(DiffVarEnumInit::Tag("v1"))?;
        let mut s = a.state_mut().into_variant_payload::<Str>(2)?;
        s.set("v2-updated")?;
        Ok(())
    })
    .unwrap();
    let used2 = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    let exp2 = encode_expected(
        1,
        Value::Enum {
            tag: 2,
            payload: Some(Box::new(Value::Str("v2-updated".into()))),
        },
        "end",
    );
    assert_eq!(&buf[..used2], exp2.as_slice());

    // 4. Switch to unit variant Idle and verify oracle byte parity.
    DiffEnumAccount::edit(&mut buf, |a| a.state_mut().set(DiffVarEnumInit::Idle)).unwrap();
    let used3 = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    let exp3 = encode_expected(
        1,
        Value::Enum {
            tag: 0,
            payload: None,
        },
        "end",
    );
    assert_eq!(&buf[..used3], exp3.as_slice());
}
