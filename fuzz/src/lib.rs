//! Shared, replayable v0.7 Wire Format v2 fuzz oracles for validation and in-place edits.
//!
//! `validate` exercises all Wire v2 primitives and unified containers (`Envelope v2`, `List`,
//! `Map`, `Set`, `Enum`, `Array`, `Newtype`, and depth up to 16/17) asserting zero panics,
//! `validate`/`open_ref` consistency, and Theorem A on envelope mutations.
//!
//! `edit` runs two modes:
//! - Valid-root differential mode: drives `#[blubber::account]` / `#[blubber::record]` v0.7
//!   handles across every collection (`List<u64>`, `List<Str>`, `List<FuzzItem>`, `Map<u16, u64>`,
//!   `Map<Str, u64>`, `Map<Str, Str>`, `Map<Address, Str>`, `Set<u16>`, `Set<Str>`) and enum
//!   family against an independent Rust `Oracle`, asserting exact logical parity on `Ok`,
//!   wrapping `edit_gen` increments, `open_verified` + `open` agreement, and **Theorem A**
//!   (zero byte writes) on `Err`.
//! - Corrupt-root mode: feeds arbitrary fuzz bytes into `open`, `open_verified`, and
//!   single-op `edit` across all field families, asserting zero panics and Theorem A (zero
//!   writes on `Err`).
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};

use blubber::prelude::*;
use blubber_core::envelope;
use blubber_core::MAX_DEPTH;

const MAX_INPUT: usize = 65_536;
const MAX_ITER_PROBES: usize = 256;

/// Domain-separated newtype fuzzed inside accounts and keys.
#[blubber::newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FuzzOrderId(pub u64);

/// Nested variable record fuzzed inside lists and accounts.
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

/// Variable enum fuzzed in validation and typed `EnumMut` edits.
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

/// Exact `MAX_DEPTH` (16) nested schema fuzzed in validation.
pub type Deep16 = Option<
    Option<
        Option<
            Option<
                Option<
                    Option<
                        Option<Option<Option<List<Option<Map<u8, Option<List<Option<Str>>>>>>>>>,
                    >,
                >,
            >,
        >,
    >,
>;

/// Over-depth (`MAX_DEPTH + 1 == 17`) nested schema exercised for depth boundary checks.
pub type Deep17 = Option<Deep16>;

/// Comprehensive v0.7 Wire Format v2 account exercised by differential edit & corrupt-root fuzzers.
#[blubber::account(namespace = "blubber.fuzz.account", semantic_epoch = 1)]
pub struct FuzzAccount {
    /// Constrained bool in fixed prefix.
    pub flag: bool,
    /// Domain-separated newtype in fixed prefix.
    pub order_id: FuzzOrderId,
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
    /// Chunked string list.
    pub chunks: List<Str>,
    /// Chunked list of nested variable records.
    pub items: List<FuzzItem>,
    /// Fixed-value packed sorted map.
    pub flat_bal: Map<u16, u64>,
    /// Chunked sorted `Str -> u64` map.
    pub str_u64_map: Map<Str, u64>,
    /// Chunked sorted `Str -> Str` map.
    pub str_map: Map<Str, Str>,
    /// Chunked sorted `Address -> Str` map.
    pub addr_str_map: Map<Address, Str>,
    /// Fixed-key packed sorted set.
    pub flat_set: Set<u16>,
    /// Chunked sorted `Str` set.
    pub str_set: Set<Str>,
    /// Optional variable string.
    pub memo: Option<Str>,
    /// Variable enum field.
    pub status: FuzzVarEnum,
}

fn check_schema<S: Schema>(bytes: &[u8]) {
    let valid = S::validate(bytes);
    let opened = S::open_ref(bytes, 0);
    if valid.is_ok() {
        assert!(
            opened.is_ok(),
            "open_ref failed on Schema::validate-accepted bytes: {:?}",
            opened.err()
        );
    }
}

fn check_fixed<T: Fixed>(bytes: &[u8]) {
    let valid = <T as Schema>::validate(bytes);
    let decoded = T::decode(bytes);
    assert_eq!(valid.is_ok(), decoded.is_ok());
    if let Ok(val) = decoded {
        assert_eq!(bytes.len(), T::SIZE as usize);
        let mut reencoded = vec![0u8; T::SIZE as usize];
        val.encode_into(&mut reencoded);
        assert_eq!(reencoded.as_slice(), bytes, "canonical fixed round-trip");
        let mut sbuf = vec![0u8; T::SIZE as usize];
        <T as Schema>::encode(&val, &mut sbuf).expect("fixed encode");
        assert_eq!(sbuf.as_slice(), bytes);
    }
}

fn probe_list<T: Schema>(bytes: &[u8]) {
    let v_ok = <List<T> as Schema>::validate(bytes).is_ok();
    check_schema::<List<T>>(bytes);
    if let Ok(list) = <List<T> as Schema>::open_ref(bytes, 0) {
        let len = list.len().unwrap_or(0);
        let g0 = list.get(0);
        let gl = list.get(len.saturating_sub(1));
        if v_ok {
            assert!(g0.is_ok(), "get(0) failed on valid List");
            assert!(gl.is_ok(), "get(last) failed on valid List");
        }
        if let Ok(iter) = list.iter() {
            for item in iter.take(MAX_ITER_PROBES) {
                if v_ok {
                    assert!(item.is_ok(), "iter yielded Err on valid List");
                }
            }
        }
    }
}

fn probe_map<K: Key, V: Schema>(bytes: &[u8], probe_key: K::KeyRef<'_>)
where
    for<'k> K::KeyRef<'k>: Copy,
{
    let v_ok = <Map<K, V> as Schema>::validate(bytes).is_ok();
    check_schema::<Map<K, V>>(bytes);
    if let Ok(map) = <Map<K, V> as Schema>::open_ref(bytes, 0) {
        let _ = map.len();
        let got = map.get(probe_key);
        let has = map.contains_key(probe_key);
        if v_ok {
            assert!(got.is_ok(), "get failed on valid Map");
            assert!(has.is_ok(), "contains_key failed on valid Map");
            assert_eq!(got.as_ref().unwrap().is_some(), has.unwrap());
        }
        if let Ok(iter) = map.iter() {
            for item in iter.take(MAX_ITER_PROBES) {
                if v_ok {
                    assert!(item.is_ok(), "iter yielded Err on valid Map");
                }
            }
        }
    }
}

fn probe_set<K: Key>(bytes: &[u8], probe_key: K::KeyRef<'_>)
where
    for<'k> K::KeyRef<'k>: Copy,
{
    let v_ok = <Set<K> as Schema>::validate(bytes).is_ok();
    check_schema::<Set<K>>(bytes);
    if let Ok(set) = <Set<K> as Schema>::open_ref(bytes, 0) {
        let got = set.contains(probe_key);
        if v_ok {
            assert!(got.is_ok(), "contains failed on valid Set");
        }
        if let Ok(iter) = set.iter() {
            for item in iter.take(MAX_ITER_PROBES) {
                if v_ok {
                    assert!(item.is_ok(), "iter yielded Err on valid Set");
                }
            }
        }
    }
}

fn probe_header(bytes: &[u8]) {
    let disc = FuzzAccount::DISCRIMINATOR;
    let _ = envelope::parse_header(bytes, &disc, FuzzAccount::MIN_ACCOUNT_LEN, false);
    let _ = envelope::parse_header(bytes, &disc, 16, true);

    // Theorem A: failed envelope writes must leave every byte untouched.
    let mut b1 = bytes.to_vec();
    if envelope::init_header(&mut b1, &disc, 16, 16, false).is_err() {
        assert_eq!(b1.as_slice(), bytes, "init_header violated Theorem A");
    }
    let mut b2 = bytes.to_vec();
    if envelope::set_cpi_lock(&mut b2, &disc, 16, false).is_err() {
        assert_eq!(b2.as_slice(), bytes, "set_cpi_lock violated Theorem A");
    }
    let mut b3 = bytes.to_vec();
    if envelope::clear_cpi_lock(&mut b3, &disc).is_err() {
        assert_eq!(b3.as_slice(), bytes, "clear_cpi_lock violated Theorem A");
    }
    let mut b4 = bytes.to_vec();
    if envelope::write_tombstone(&mut b4).is_err() {
        assert_eq!(b4.as_slice(), bytes, "write_tombstone violated Theorem A");
    }
    let mut b5 = bytes.to_vec();
    if envelope::bump_edit_gen(&mut b5).is_err() {
        assert_eq!(b5.as_slice(), bytes, "bump_edit_gen violated Theorem A");
    }
}

/// Validates arbitrary fuzz bytes across 27 Wire v2 schema & unified container families (depth up
/// to 16/17) plus 16-byte Envelope v2 invariants.
pub fn validate(data: &[u8]) {
    if data.len() < 2 || data.len() > MAX_INPUT {
        return;
    }
    let selector = data[0] % 27;
    let probe = data[1];
    let payload = &data[2..];
    match selector {
        0 => check_fixed::<bool>(payload),
        1 => check_fixed::<f32>(payload),
        2 => check_fixed::<f64>(payload),
        3 => check_fixed::<[u16; 3]>(payload),
        4 => check_fixed::<[bool; 3]>(payload),
        5 => check_fixed::<FuzzOrderId>(payload),
        6 => check_fixed::<FixedOption<u32>>(payload),
        7 => check_fixed::<FixedOption<bool>>(payload),
        8 => check_schema::<Str>(payload),
        9 => probe_list::<u8>(payload),
        10 => probe_list::<u64>(payload),
        11 => probe_list::<Str>(payload),
        12 => probe_list::<FuzzItem>(payload),
        13 => probe_list::<Option<Str>>(payload),
        14 => probe_map::<u16, u64>(payload, &u16::from(probe)),
        15 => probe_map::<i16, Str>(payload, &i16::from(probe as i8)),
        16 => probe_map::<Address, u64>(payload, &Address::new_from_array([probe; 32])),
        17 => probe_map::<Address, Str>(payload, &Address::new_from_array([probe; 32])),
        18 => {
            let k = ascii_str(probe, usize::from(probe % 4));
            probe_map::<Str, u64>(payload, &k);
        }
        19 => {
            let k = ascii_str(probe, usize::from(probe % 4));
            probe_map::<Str, Str>(payload, &k);
        }
        20 => probe_set::<u16>(payload, &u16::from(probe)),
        21 => probe_set::<Address>(payload, &Address::new_from_array([probe; 32])),
        22 => {
            let k = ascii_str(probe, usize::from(probe % 4));
            probe_set::<Str>(payload, &k);
        }
        23 => {
            check_schema::<Option<Str>>(payload);
            check_schema::<Option<List<u32>>>(payload);
            check_schema::<Option<FuzzPadEnum>>(payload);
        }
        24 => {
            check_fixed::<FuzzPadEnum>(payload);
            check_fixed::<FuzzEqFixed>(payload);
            check_schema::<FuzzVarEnum>(payload);
        }
        25 => {
            assert_eq!(Deep16::DEPTH as usize, MAX_DEPTH);
            assert_eq!(Deep17::DEPTH as usize, MAX_DEPTH + 1);
            check_schema::<Deep16>(payload);
            check_schema::<Deep17>(payload);
        }
        26 => probe_header(payload),
        _ => {
            // Full Wire v2 account open modes (Lazy + Full Verified).
            let verified = FuzzAccount::open_verified(payload);
            let lazy = FuzzAccount::open(payload);
            if verified.is_ok() {
                assert!(lazy.is_ok());
            }
            if let Ok(view) = lazy {
                let _ = view.flag();
                let _ = view.order_id();
                let _ = view.opt_val();
                let _ = view.ratio();
                let _ = view.slots();
                let _ = view.pad_enum();
                let _ = view.note();
                let _ = view.nums();
                let _ = view.chunks();
                let _ = view.items();
                let _ = view.flat_bal();
                let _ = view.str_u64_map();
                let _ = view.str_map();
                let _ = view.addr_str_map();
                let _ = view.flat_set();
                let _ = view.str_set();
                let _ = view.memo();
                let _ = view.status();
            }
        }
    }
}

/// Deterministic Wire v2 validation seeds covering all 27 unified families up to depth 16/17.
pub fn validation_seeds() -> Vec<(&'static str, Vec<u8>)> {
    let mut out = Vec::new();
    let enc = |sel: u8, bytes: Vec<u8>| {
        let mut v = vec![sel, 0];
        v.extend_from_slice(&bytes);
        v
    };
    let encode_schema = |sel: u8, f: fn() -> Vec<u8>| enc(sel, f());

    out.push(("bool", enc(0, vec![1])));
    out.push(("f32", enc(1, 2.5f32.to_le_bytes().to_vec())));
    out.push(("f64", enc(2, 1.5f64.to_le_bytes().to_vec())));
    out.push(("arr_u16", enc(3, vec![1, 0, 2, 0, 3, 0])));
    out.push(("arr_bool", enc(4, vec![1, 0, 1])));
    out.push(("newtype_order_id", enc(5, 42u64.to_le_bytes().to_vec())));
    out.push(("fixed_opt_some", enc(6, vec![1, 7, 0, 0, 0])));
    out.push(("fixed_opt_none", enc(6, vec![0, 0, 0, 0, 0])));
    out.push(("fixed_opt_bool", enc(7, vec![1, 1])));
    out.push(("str", enc(8, b"hello \xc3\xa9".to_vec())));
    out.push(("list_u8", enc(9, vec![2, 0, 0, 0, 9, 10])));
    out.push((
        "list_u64",
        enc(10, vec![1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
    ));
    out.push((
        "list_str",
        encode_schema(11, || {
            let init: &[&str] = &["a", "bc", "def"];
            let len = List::<Str>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            List::<Str>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "list_item",
        encode_schema(12, || {
            let init = [FuzzItemInit {
                tag: 9,
                label: "it",
                weights: &[3],
            }];
            let slice = init.as_slice();
            let len = List::<FuzzItem>::measure(&slice).unwrap() as usize;
            let mut b = vec![0u8; len];
            List::<FuzzItem>::encode(&slice, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "list_opt_str",
        encode_schema(13, || {
            let init: &[Option<&str>] = &[Some("c0"), None, Some("c2")];
            let len = List::<Option<Str>>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            List::<Option<Str>>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "map_u16_u64",
        encode_schema(14, || {
            let init: &[(u16, u64)] = &[(1, 10), (3, 30)];
            let len = Map::<u16, u64>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Map::<u16, u64>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "map_i16_str",
        encode_schema(15, || {
            let init: &[(i16, &str)] = &[(-1, "neg"), (1, "pos")];
            let len = Map::<i16, Str>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Map::<i16, Str>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "map_addr_u64",
        encode_schema(16, || {
            let init: &[(Address, u64)] = &[
                (Address::new_from_array([1; 32]), 7),
                (Address::new_from_array([2; 32]), 8),
            ];
            let len = Map::<Address, u64>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Map::<Address, u64>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "map_addr_str",
        encode_schema(17, || {
            let init: &[(Address, &str)] = &[
                (Address::new_from_array([1; 32]), "one"),
                (Address::new_from_array([2; 32]), "two"),
            ];
            let len = Map::<Address, Str>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Map::<Address, Str>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "map_str_u64",
        encode_schema(18, || {
            let init: &[(&str, u64)] = &[("a", 100), ("b", 500)];
            let len = Map::<Str, u64>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Map::<Str, u64>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "map_str_str",
        encode_schema(19, || {
            let init: &[(&str, &str)] = &[("a", "one"), ("b", "two")];
            let len = Map::<Str, Str>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Map::<Str, Str>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "set_u16",
        encode_schema(20, || {
            let init: &[u16] = &[2, 9, 14];
            let len = Set::<u16>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Set::<u16>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "set_addr",
        encode_schema(21, || {
            let init: &[Address] = &[
                Address::new_from_array([1; 32]),
                Address::new_from_array([2; 32]),
            ];
            let len = Set::<Address>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Set::<Address>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "set_str",
        encode_schema(22, || {
            let init: &[&str] = &["alpha", "beta"];
            let len = Set::<Str>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Set::<Str>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push(("opt_some", enc(23, b"\x01ok".to_vec())));
    out.push(("enums", enc(24, vec![5, 1, 2, 3, 4])));
    out.push((
        "deep16",
        encode_schema(25, || {
            let inner_list: &[Option<&str>] = &[Some("d16")];
            let inner_map: &[(u8, Option<&[Option<&str>]>)] = &[(7, Some(inner_list))];
            let outer_list: &[Option<&[(u8, Option<&[Option<&str>]>)]>] = &[Some(inner_map)];
            let init = Some(Some(Some(Some(Some(Some(Some(Some(Some(outer_list)))))))));
            let len = Deep16::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            Deep16::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    let acct = Oracle::default_seed().encode_account();
    out.push(("header", enc(26, acct.clone())));
    out.push(("account_full", enc(27, acct)));
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum OracleStatus {
    None,
    Text(String),
    Pair(u16, bool),
}

#[derive(Clone)]
struct Oracle {
    flag: bool,
    order_id: FuzzOrderId,
    opt_val: Option<u32>,
    ratio: f64,
    slots: [u16; 3],
    pad_enum: FuzzPadEnum,
    note: String,
    nums: Vec<u64>,
    chunks: Vec<String>,
    items: Vec<(u32, String, Vec<u16>)>,
    flat_bal: BTreeMap<u16, u64>,
    str_u64_map: BTreeMap<String, u64>,
    str_map: BTreeMap<String, String>,
    addr_str_map: BTreeMap<Address, String>,
    flat_set: BTreeSet<u16>,
    str_set: BTreeSet<String>,
    memo: Option<String>,
    status: OracleStatus,
}

impl Oracle {
    fn default_seed() -> Self {
        Self {
            flag: true,
            order_id: FuzzOrderId(77),
            opt_val: Some(7),
            ratio: 1.5,
            slots: [1, 2, 3],
            pad_enum: FuzzPadEnum::Flag(true),
            note: "init".into(),
            nums: vec![10, 20, 30],
            chunks: vec!["c0".into(), "c1".into()],
            items: vec![(1, "a".into(), vec![5, 6])],
            flat_bal: BTreeMap::from([(1, 100), (2, 200), (3, 300)]),
            str_u64_map: BTreeMap::from([("s1".into(), 10), ("s2".into(), 20)]),
            str_map: BTreeMap::from([("k1".into(), "v1".into())]),
            addr_str_map: BTreeMap::from([(Address::new_from_array([1; 32]), "a1".into())]),
            flat_set: BTreeSet::from([1, 3]),
            str_set: BTreeSet::from(["t1".into()]),
            memo: Some("m".into()),
            status: OracleStatus::Text("ok".into()),
        }
    }

    fn encode_account(&self) -> Vec<u8> {
        let mut buf = vec![0u8; 4096];
        let used = self.init_into(&mut buf).expect("oracle seed fits 4 KiB") as usize;
        buf.truncate(used);
        buf
    }

    fn init_into(&self, buf: &mut [u8]) -> Result<u32> {
        let chunks: Vec<&str> = self.chunks.iter().map(String::as_str).collect();
        let items: Vec<FuzzItemInit<'_>> = self
            .items
            .iter()
            .map(|(tag, label, weights)| FuzzItemInit {
                tag: *tag,
                label: label.as_str(),
                weights: weights.as_slice(),
            })
            .collect();
        let flat_bal: Vec<(u16, u64)> = self.flat_bal.iter().map(|(&k, &v)| (k, v)).collect();
        let str_u64_map: Vec<(&str, u64)> = self
            .str_u64_map
            .iter()
            .map(|(k, &v)| (k.as_str(), v))
            .collect();
        let str_map: Vec<(&str, &str)> = self
            .str_map
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let addr_str_map: Vec<(Address, &str)> = self
            .addr_str_map
            .iter()
            .map(|(&k, v)| (k, v.as_str()))
            .collect();
        let flat_set: Vec<u16> = self.flat_set.iter().copied().collect();
        let str_set: Vec<&str> = self.str_set.iter().map(String::as_str).collect();
        let status = match &self.status {
            OracleStatus::None => FuzzVarEnumInit::None,
            OracleStatus::Text(msg) => FuzzVarEnumInit::Text { msg: msg.as_str() },
            OracleStatus::Pair(n, ok) => FuzzVarEnumInit::Pair { n: *n, ok: *ok },
        };
        FuzzAccount::init(
            buf,
            FuzzAccountInit {
                flag: self.flag,
                order_id: self.order_id,
                opt_val: FixedOption(self.opt_val),
                ratio: self.ratio,
                slots: self.slots,
                pad_enum: self.pad_enum,
                note: self.note.as_str(),
                nums: self.nums.as_slice(),
                chunks: chunks.as_slice(),
                items: items.as_slice(),
                flat_bal: flat_bal.as_slice(),
                str_u64_map: str_u64_map.as_slice(),
                str_map: str_map.as_slice(),
                addr_str_map: addr_str_map.as_slice(),
                flat_set: flat_set.as_slice(),
                str_set: str_set.as_slice(),
                memo: self.memo.as_deref(),
                status,
            },
        )
    }

    fn assert_matches(&self, buf: &[u8]) {
        let view = FuzzAccount::open_verified(buf).expect("open_verified after edit");
        let lazy = FuzzAccount::open(buf).expect("open after edit");
        assert_eq!(view.flag().unwrap(), self.flag);
        assert_eq!(view.order_id(), self.order_id);
        assert_eq!(view.opt_val().unwrap().into_inner(), self.opt_val);
        assert_eq!(view.ratio().unwrap().to_bits(), self.ratio.to_bits());
        assert_eq!(view.slots(), self.slots);
        assert_eq!(view.pad_enum().unwrap(), self.pad_enum);
        assert_eq!(view.note().unwrap(), self.note.as_str());

        let nums: Vec<u64> = view
            .nums()
            .unwrap()
            .iter()
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(nums, self.nums);

        let chunks: Vec<String> = view
            .chunks()
            .unwrap()
            .iter()
            .unwrap()
            .map(|r| r.unwrap().to_owned())
            .collect();
        assert_eq!(chunks, self.chunks);

        let items: Vec<(u32, String, Vec<u16>)> = view
            .items()
            .unwrap()
            .iter()
            .unwrap()
            .map(|r| {
                let it = r.unwrap();
                let w: Vec<u16> = it
                    .weights()
                    .unwrap()
                    .iter()
                    .unwrap()
                    .map(|x| x.unwrap())
                    .collect();
                (it.tag(), it.label().unwrap().to_owned(), w)
            })
            .collect();
        assert_eq!(items, self.items);

        let fb: BTreeMap<u16, u64> = view
            .flat_bal()
            .unwrap()
            .iter()
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(fb, self.flat_bal);

        let su_ref = lazy.str_u64_map().unwrap();
        let su: BTreeMap<String, u64> = su_ref
            .iter()
            .unwrap()
            .map(|r| {
                let (k, v) = r.unwrap();
                (k.to_owned(), v)
            })
            .collect();
        assert_eq!(su, self.str_u64_map);
        for (k, &v) in &self.str_u64_map {
            assert_eq!(su_ref.get(k).unwrap(), Some(v));
        }

        let sm_ref = lazy.str_map().unwrap();
        let sm: BTreeMap<String, String> = sm_ref
            .iter()
            .unwrap()
            .map(|r| {
                let (k, v) = r.unwrap();
                (k.to_owned(), v.to_owned())
            })
            .collect();
        assert_eq!(sm, self.str_map);
        for (k, v) in &self.str_map {
            assert_eq!(sm_ref.get(k).unwrap(), Some(v.as_str()));
        }

        let am_ref = lazy.addr_str_map().unwrap();
        let am: BTreeMap<Address, String> = am_ref
            .iter()
            .unwrap()
            .map(|r| {
                let (k, v) = r.unwrap();
                (k, v.to_owned())
            })
            .collect();
        assert_eq!(am, self.addr_str_map);
        for (k, v) in &self.addr_str_map {
            assert_eq!(am_ref.get(k).unwrap(), Some(v.as_str()));
        }

        let fs: BTreeSet<u16> = view
            .flat_set()
            .unwrap()
            .iter()
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(fs, self.flat_set);

        let ss_ref = lazy.str_set().unwrap();
        let ss: BTreeSet<String> = ss_ref
            .iter()
            .unwrap()
            .map(|r| r.unwrap().to_owned())
            .collect();
        assert_eq!(ss, self.str_set);
        for k in &self.str_set {
            assert!(ss_ref.contains(k).unwrap());
        }

        assert_eq!(view.memo().unwrap(), self.memo.as_deref());
        let st = match view.status().unwrap() {
            FuzzVarEnumRef::None => OracleStatus::None,
            FuzzVarEnumRef::Text { msg } => OracleStatus::Text(msg.to_owned()),
            FuzzVarEnumRef::Pair { n, ok } => OracleStatus::Pair(n, ok),
        };
        assert_eq!(st, self.status);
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
        let _ = view.order_id();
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
            if let Ok(it) = ch.iter() {
                for x in it.take(MAX_ITER_PROBES) {
                    let _ = x;
                }
            }
        }
        if let Ok(su) = view.str_u64_map() {
            let _ = su.get("s1");
        }
        if let Ok(sm) = view.str_map() {
            let _ = sm.get("k1");
        }
        if let Ok(am) = view.addr_str_map() {
            let _ = am.get(&Address::new_from_array([1; 32]));
        }
        let _ = view.flat_set();
        let _ = view.str_set();
        let _ = view.memo();
        let _ = view.status();
    }
    // Single-op Theorem A check on corrupt bytes: any Err must leave `buf` 100% unchanged!
    for op in 0..13u8 {
        let before = buf.clone();
        let res = FuzzAccount::edit(&mut buf, |mut acc| match op {
            0 => acc.note().set("z"),
            1 => acc.nums().push(42),
            2 => acc.chunks().push("chk"),
            3 => acc.items().remove(0),
            4 => acc
                .flat_bal()
                .extend_sorted(&[(1, 10), (5, 50)])
                .map(|_| ()),
            5 => acc.flat_bal().remove_sorted(&[1, 5]).map(|_| ()),
            6 => acc.str_u64_map().upsert("s9", 99).map(|_| ()),
            7 => acc.str_map().upsert("k2", "v2").map(|_| ()),
            8 => acc
                .addr_str_map()
                .upsert(&Address::new_from_array([9; 32]), "a9")
                .map(|_| ()),
            9 => acc.flat_set().insert(&9).map(|_| ()),
            10 => acc.str_set().insert("t9").map(|_| ()),
            11 => match acc.memo().some_mut()? {
                Some(mut s) => s.set("y"),
                None => Ok(()),
            },
            _ => match acc.status().as_text_mut()? {
                Some(mut t) => t.rb().msg()?.set("q"),
                None => Ok(()),
            },
        });
        if res.is_err() {
            assert_eq!(buf, before, "Theorem A violated on corrupt root op={op}");
        }
    }
}

/// Executes a bounded sequence of Wire v2 account edits (valid differential or corrupt-root mode)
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
    let cap = 384 + usize::from(data[0] & 0x7f) * 16;
    let mut buf = vec![0u8; cap];
    let _used = oracle.init_into(&mut buf).expect("initial capacity fits");
    oracle.assert_matches(&buf);
    let mut expected_gen = 0u16;

    let mut pos = 1;
    let mut steps = 0;
    while pos + 2 < data.len() && steps < 32 {
        steps += 1;
        let op = data[pos] % 25;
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
                    let i = u32::from(a % 6);
                    if (i as usize) < oracle.nums.len() {
                        let got = acc.nums().swap_remove(i)?;
                        assert_eq!(got, oracle.nums.swap_remove(i as usize));
                    } else {
                        acc.nums().swap_remove(i)?;
                    }
                }
                7 => {
                    if oracle.nums.len() >= 2 {
                        let i = (usize::from(a) % oracle.nums.len()) as u32;
                        let j = (usize::from(b) % oracle.nums.len()) as u32;
                        let mut fl = acc.nums();
                        if i == j {
                            assert!(fl.get_disjoint_mut([i, j]).is_err());
                        } else {
                            let [mut x, mut y] = fl.get_disjoint_mut([i, j])?;
                            let vx = x.get().wrapping_add(1);
                            let vy = y.get().wrapping_add(2);
                            x.set(vx);
                            y.set(vy);
                            oracle.nums[i as usize] = vx;
                            oracle.nums[j as usize] = vy;
                        }
                    }
                }
                8 => {
                    let s = ascii_str(a, usize::from(b % 10));
                    acc.chunks().push(&s)?;
                    oracle.chunks.push(s);
                }
                9 => {
                    let i = u32::from(a % 6);
                    let s = ascii_str(b, usize::from(a % 10));
                    if (i as usize) < oracle.chunks.len() {
                        acc.chunks().set(i, &s)?;
                        oracle.chunks[i as usize] = s;
                    } else {
                        acc.chunks().set(i, &s)?;
                    }
                }
                10 => {
                    let i = u32::from(a % 6);
                    if (i as usize) < oracle.chunks.len() {
                        acc.chunks().remove(i)?;
                        oracle.chunks.remove(i as usize);
                    } else {
                        acc.chunks().remove(i)?;
                    }
                }
                11 => {
                    let s = ascii_str(a, usize::from(b % 6));
                    let w = [u16::from(a), u16::from(b)];
                    acc.items().push(FuzzItemInit {
                        tag: u32::from(a),
                        label: &s,
                        weights: &w,
                    })?;
                    oracle.items.push((u32::from(a), s, w.to_vec()));
                }
                12 => {
                    let i = u32::from(a % 4);
                    let s = ascii_str(b, usize::from(a % 6));
                    if (i as usize) < oracle.items.len() {
                        acc.items().at_mut(i)?.label()?.set(&s)?;
                        oracle.items[i as usize].1 = s;
                    } else {
                        let _ = acc.items().at_mut(i)?;
                    }
                }
                13 => {
                    let k = u16::from(a % 16);
                    let v = u64::from(b) * 5;
                    let inserted = acc.flat_bal().upsert(&k, v)?;
                    let existed = oracle.flat_bal.insert(k, v).is_some();
                    assert_eq!(inserted, !existed);
                }
                14 => {
                    let k1 = u16::from(a % 8);
                    let k2 = k1 + 1 + u16::from(b % 4);
                    let removed = acc.flat_bal().remove_sorted(&[k1, k2])?;
                    let mut exp = 0u32;
                    for k in [k1, k2] {
                        if oracle.flat_bal.remove(&k).is_some() {
                            exp += 1;
                        }
                    }
                    assert_eq!(removed, exp);
                }
                15 => {
                    // Map<Str, u64> upsert.
                    let k = ascii_str(a % 16, 1 + usize::from(a % 4));
                    let v = u64::from(b) * 13;
                    let inserted = acc.str_u64_map().upsert(&k, v)?;
                    let existed = oracle.str_u64_map.insert(k, v).is_some();
                    assert_eq!(inserted, !existed);
                }
                16 => {
                    // Map<Str, u64> remove.
                    let k = ascii_str(a % 16, 1 + usize::from(a % 4));
                    let removed = acc.str_u64_map().remove(&k)?;
                    assert_eq!(removed, oracle.str_u64_map.remove(&k).is_some());
                }
                17 => {
                    // Map<Str, Str> upsert, at_mut, or remove.
                    let k = ascii_str(a % 12, 2 + usize::from(a % 3));
                    if b % 3 == 0 {
                        let v = ascii_str(b, usize::from(b % 6));
                        let inserted = acc.str_map().upsert(&k, &v)?;
                        let existed = oracle.str_map.insert(k, v).is_some();
                        assert_eq!(inserted, !existed);
                    } else if b % 3 == 1 && oracle.str_map.contains_key(&k) {
                        let v = ascii_str(b, usize::from(a % 6));
                        acc.str_map().at_mut(&k)?.set(&v)?;
                        oracle.str_map.insert(k, v);
                    } else {
                        let removed = acc.str_map().remove(&k)?;
                        assert_eq!(removed, oracle.str_map.remove(&k).is_some());
                    }
                }
                18 => {
                    // Set<u16> insert or remove.
                    let k = u16::from(a % 16);
                    if b & 1 == 0 {
                        let ins = acc.flat_set().insert(&k)?;
                        assert_eq!(ins, oracle.flat_set.insert(k));
                    } else {
                        let rem = acc.flat_set().remove(&k)?;
                        assert_eq!(rem, oracle.flat_set.remove(&k));
                    }
                }
                19 => {
                    // Set<Str> insert or remove.
                    let k = ascii_str(a % 14, 1 + usize::from(a % 4));
                    if b & 1 == 0 {
                        let ins = acc.str_set().insert(&k)?;
                        assert_eq!(ins, oracle.str_set.insert(k));
                    } else {
                        let rem = acc.str_set().remove(&k)?;
                        assert_eq!(rem, oracle.str_set.remove(&k));
                    }
                }
                20 => {
                    let next = if a & 1 == 0 {
                        None
                    } else {
                        Some(ascii_str(b, usize::from(a % 8)))
                    };
                    match &next {
                        None => acc.memo().set_none()?,
                        Some(s) => acc.memo().set_some(s.as_str())?,
                    }
                    oracle.memo = next;
                }
                21 => {
                    if a & 1 == 0 {
                        let pe = match b % 3 {
                            0 => FuzzPadEnum::Empty,
                            1 => FuzzPadEnum::Flag(a & 2 != 0),
                            _ => FuzzPadEnum::Wide(u32::from(b) * 11),
                        };
                        acc.set_pad_enum(pe);
                        oracle.pad_enum = pe;
                    } else {
                        match b % 3 {
                            0 => {
                                acc.status().set(FuzzVarEnumInit::None)?;
                                oracle.status = OracleStatus::None;
                            }
                            1 => {
                                let msg = ascii_str(a, usize::from(b % 6));
                                acc.status().set(FuzzVarEnumInit::Text { msg: &msg })?;
                                oracle.status = OracleStatus::Text(msg);
                            }
                            _ => {
                                let n = u16::from(a);
                                let ok = b & 1 == 1;
                                acc.status().set(FuzzVarEnumInit::Pair { n, ok })?;
                                oracle.status = OracleStatus::Pair(n, ok);
                            }
                        }
                    }
                }
                22 => {
                    // Typed EnumMut in-place variant mutation.
                    let msg = ascii_str(b, usize::from(a % 6));
                    if let Some(mut text_mut) = acc.status().as_text_mut()? {
                        text_mut.rb().msg()?.set(&msg)?;
                        oracle.status = OracleStatus::Text(msg);
                    }
                }
                23 => {
                    // Map<Address, Str> upsert, at_mut, or remove.
                    let k = Address::new_from_array([a % 8; 32]);
                    if b % 3 == 0 {
                        let v = ascii_str(b, usize::from(b % 6));
                        let inserted = acc.addr_str_map().upsert(&k, &v)?;
                        let existed = oracle.addr_str_map.insert(k, v).is_some();
                        assert_eq!(inserted, !existed);
                    } else if b % 3 == 1 && oracle.addr_str_map.contains_key(&k) {
                        let v = ascii_str(b, usize::from(a % 6));
                        acc.addr_str_map().at_mut(&k)?.set(&v)?;
                        oracle.addr_str_map.insert(k, v);
                    } else {
                        let removed = acc.addr_str_map().remove(&k)?;
                        assert_eq!(removed, oracle.addr_str_map.remove(&k).is_some());
                    }
                }
                _ => {
                    // Nested record list weights push OR Map get_disjoint_mut.
                    if b & 1 == 0 {
                        if !oracle.items.is_empty() {
                            let idx = (usize::from(a) % oracle.items.len()) as u32;
                            let w = u16::from(b);
                            acc.items().at_mut(idx)?.weights()?.push(w)?;
                            oracle.items[idx as usize].2.push(w);
                        }
                    } else if oracle.flat_bal.len() >= 2 {
                        let keys: Vec<u16> = oracle.flat_bal.keys().copied().collect();
                        let k1 = keys[usize::from(a) % keys.len()];
                        let k2 = keys[usize::from(b) % keys.len()];
                        let mut fm = acc.flat_bal();
                        if k1 == k2 {
                            assert!(fm.get_disjoint_mut([&k1, &k2]).is_err());
                        } else {
                            let [mut x, mut y] = fm.get_disjoint_mut([&k1, &k2])?;
                            let vx = x.get().wrapping_add(1);
                            let vy = y.get().wrapping_add(2);
                            x.set(vx);
                            y.set(vy);
                            oracle.flat_bal.insert(k1, vx);
                            oracle.flat_bal.insert(k2, vy);
                        }
                    }
                }
            }
            Ok(())
        });

        if res.is_err() {
            // Theorem A: zero byte writes on any Err!
            assert_eq!(buf, before, "Theorem A violated on op={op}");
            oracle = before_oracle;
        } else {
            expected_gen = expected_gen.wrapping_add(1);
            assert_eq!(
                u16::from_le_bytes([buf[14], buf[15]]),
                expected_gen,
                "edit_gen did not increment on op={op}"
            );
            oracle.assert_matches(&buf);
        }
    }
}

/// Deterministic Wire v2 edit seeds exercising all 25 mutation paths, chunked maps/sets, and corrupt roots.
pub fn edit_seeds() -> Vec<(&'static str, Vec<u8>)> {
    let mut corrupt = vec![0x80];
    corrupt.extend_from_slice(&Oracle::default_seed().encode_account());
    if let Some(last) = corrupt.last_mut() {
        *last ^= 0xff;
    }
    let mut chunked_maps = vec![120u8];
    for k in 0u8..16 {
        chunked_maps.extend_from_slice(&[15, k, k.wrapping_mul(3)]);
    }
    chunked_maps.extend_from_slice(&[16, 4, 0, 17, 1, 0, 17, 1, 1, 23, 2, 0, 23, 2, 1, 19, 3, 0]);

    vec![
        (
            "all_ops",
            vec![
                100, 0, 1, 2, 1, 1, 9, 2, 3, 4, 3, 1, 5, 4, 2, 3, 5, 7, 8, 6, 0, 0, 7, 0, 1, 8, 5,
                4, 8, 6, 3, 8, 7, 2, 8, 8, 4, 9, 1, 3, 10, 0, 0, 11, 4, 9, 12, 0, 3, 13, 5, 3, 14,
                1, 0, 15, 7, 4, 16, 1, 0, 17, 2, 0, 18, 9, 0, 19, 4, 2, 20, 1, 4, 21, 1, 1, 22, 2,
                3, 23, 1, 0, 24, 0, 1,
            ],
        ),
        ("chunked_maps", chunked_maps),
        (
            "tight_capacity",
            vec![
                0, 3, 1, 11, 4, 2, 7, 5, 1, 2, 8, 3, 5, 13, 2, 5, 15, 2, 3, 17, 3, 0, 20, 1, 7,
            ],
        ),
        ("corrupt_root", corrupt),
    ]
}
