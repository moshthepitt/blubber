//! Shared, replayable v0.6 Wire Format v2 fuzz oracles for validation and in-place edits.
//!
//! `validate` exercises all Wire v2 primitives and containers (`Envelope v2`, `ChunkedList`,
//! `PagedMap`, `FlatMap`, `FlatSet`, `PagedSet`, `Enum`, `Array`, `Newtype`, and depth up to
//! 16/17) asserting zero panics, `validate`/`open_ref` consistency, and Theorem A on envelope
//! mutations.
//!
//! `edit` runs two modes:
//! - Valid-root differential mode: drives `#[blubber::account]` / `#[blubber::record]` v0.6
//!   handles across every collection and enum family against an independent Rust `Oracle`,
//!   asserting exact logical parity on `Ok`, wrapping `edit_gen` increments, `open_verified` +
//!   `open_path_checked` agreement, and **Theorem A** (zero byte writes) on `Err`.
//! - Corrupt-root mode: feeds arbitrary fuzz bytes into `open`, `open_path_checked`,
//!   `open_verified`, and single-op `edit` across all field families, asserting zero panics
//!   and Theorem A (zero writes on `Err`).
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
                        Option<
                            Option<
                                Option<
                                    FlatList<
                                        Option<FlatMap<u8, Option<ChunkedList<Option<Str>, 4>>>>,
                                    >,
                                >,
                            >,
                        >,
                    >,
                >,
            >,
        >,
    >,
>;

/// Over-depth (`MAX_DEPTH + 1 == 17`) nested schema exercised for depth boundary checks.
pub type Deep17 = Option<Deep16>;

/// Comprehensive v0.6 Wire Format v2 account exercised by differential edit & corrupt-root fuzzers.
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
    /// Fixed-stride flat list.
    pub nums: FlatList<u64>,
    /// Blocked chunked string list (`B = 4` exercises multi-chunk splits/merges quickly).
    pub chunks: ChunkedList<Str, 4>,
    /// Variable-element flat list of nested records.
    pub items: FlatList<FuzzItem>,
    /// Fixed-value flat sorted map.
    pub flat_bal: FlatMap<u16, u64>,
    /// Paged B+Tree map (`P = 128` exercises inline -> paged promotion and leaf compaction).
    pub paged_bal: PagedMap<u16, u64, 128>,
    /// Variable `Str`-keyed paged map (`P = 128`).
    pub str_map: PagedMap<Str, Str, 128>,
    /// Flat fixed-key set.
    pub flat_set: FlatSet<u16>,
    /// Variable `Str`-keyed paged set (`P = 128`).
    pub paged_set: PagedSet<Str, 128>,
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

fn probe_flat_list<T: Schema>(bytes: &[u8]) {
    check_schema::<FlatList<T>>(bytes);
    if let Ok(list) = <FlatList<T> as Schema>::open_ref(bytes, 0) {
        let len = list.len().unwrap_or(0);
        let _ = list.get(0);
        let _ = list.get(len.saturating_sub(1));
        if let Ok(iter) = list.iter() {
            for item in iter.take(MAX_ITER_PROBES) {
                let _ = item;
            }
        }
    }
}

fn probe_chunked_list<T: Schema, const B: usize>(bytes: &[u8]) {
    check_schema::<ChunkedList<T, B>>(bytes);
    if let Ok(list) = <ChunkedList<T, B> as Schema>::open_ref(bytes, 0) {
        let len = list.len().unwrap_or(0);
        let _ = list.get(0);
        let _ = list.get(len.saturating_sub(1));
        if let Ok(iter) = list.iter() {
            for item in iter.take(MAX_ITER_PROBES) {
                let _ = item;
            }
        }
    }
}

fn probe_flat_map<K: FixedKey, V: Schema>(bytes: &[u8], probe_key: &K) {
    check_schema::<FlatMap<K, V>>(bytes);
    if let Ok(map) = <FlatMap<K, V> as Schema>::open_ref(bytes, 0) {
        let _ = map.len();
        let _ = map.get(probe_key);
        let _ = map.contains_key(probe_key);
        if let Ok(iter) = map.iter() {
            for item in iter.take(MAX_ITER_PROBES) {
                let _ = item;
            }
        }
    }
}

fn probe_paged_map<K: Key, V: Schema, const P: usize>(bytes: &[u8], probe_key: K::KeyRef<'_>)
where
    for<'k> K::KeyRef<'k>: Copy,
{
    let v_ok = <PagedMap<K, V, P> as Schema>::validate(bytes).is_ok();
    if let Ok(map) = <PagedMap<K, V, P> as Schema>::open_ref(bytes, 0) {
        let full_ok = map.validate_full().is_ok();
        assert_eq!(v_ok, full_ok, "PagedMap validate vs validate_full parity");
        let _ = map.len();
        let got = map.get_path_checked(probe_key);
        if v_ok {
            assert!(got.is_ok(), "path_checked_get failed on valid PagedMap");
        }
        if let Ok(iter) = map.iter() {
            let mut count = 0usize;
            for item in iter.take(MAX_ITER_PROBES) {
                if v_ok {
                    assert!(item.is_ok(), "iter yielded Err on valid PagedMap");
                }
                count += 1;
            }
            let _ = count;
        }
    }
}

fn probe_paged_set<K: Key, const P: usize>(bytes: &[u8], probe_key: K::KeyRef<'_>)
where
    for<'k> K::KeyRef<'k>: Copy,
{
    let v_ok = <PagedSet<K, P> as Schema>::validate(bytes).is_ok();
    if let Ok(set) = <PagedSet<K, P> as Schema>::open_ref(bytes, 0) {
        assert_eq!(v_ok, set.validate_full().is_ok());
        let got = set.contains_path_checked(probe_key);
        if v_ok {
            assert!(got.is_ok());
        }
        if let Ok(iter) = set.iter() {
            for item in iter.take(MAX_ITER_PROBES) {
                if v_ok {
                    assert!(item.is_ok());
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

/// Validates arbitrary fuzz bytes across 28 Wire v2 schema & container families (depth up to 16/17)
/// plus 16-byte Envelope v2 invariants.
pub fn validate(data: &[u8]) {
    if data.len() < 2 || data.len() > MAX_INPUT {
        return;
    }
    let selector = data[0] % 28;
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
        9 => probe_flat_list::<u8>(payload),
        10 => probe_flat_list::<u64>(payload),
        11 => probe_flat_list::<Str>(payload),
        12 => probe_flat_list::<FuzzItem>(payload),
        13 => {
            probe_chunked_list::<Str, 4>(payload);
            let v_ok = <ChunkedList<Str, 4> as Schema>::validate(payload).is_ok();
            if let Ok(cl) = <ChunkedList<Str, 4> as Schema>::open_ref(payload, 0) {
                assert_eq!(
                    v_ok,
                    cl.validate_str_batched().is_ok(),
                    "ChunkedList<Str> validate vs validate_str_batched parity"
                );
            }
        }
        14 => probe_chunked_list::<FuzzItem, 4>(payload),
        15 => probe_flat_map::<u16, u64>(payload, &u16::from(probe)),
        16 => probe_flat_map::<i16, Str>(payload, &i16::from(probe as i8)),
        17 => probe_flat_map::<Address, u64>(payload, &Address::new_from_array([probe; 32])),
        18 => probe_paged_map::<u16, u64, 128>(payload, u16::from(probe)),
        19 => {
            let k = ascii_str(probe, usize::from(probe % 4));
            probe_paged_map::<Str, Str, 128>(payload, &k);
        }
        20 => probe_paged_map::<Address, u64, 256>(payload, Address::new_from_array([probe; 32])),
        21 => {
            check_schema::<FlatSet<u16>>(payload);
            if let Ok(set) = <FlatSet<u16> as Schema>::open_ref(payload, 0) {
                let _ = set.contains(&u16::from(probe));
                if let Ok(iter) = set.iter() {
                    for k in iter.take(MAX_ITER_PROBES) {
                        let _ = k;
                    }
                }
            }
        }
        22 => {
            let k = ascii_str(probe, usize::from(probe % 4));
            probe_paged_set::<Str, 128>(payload, &k);
            probe_paged_set::<Address, 256>(payload, Address::new_from_array([probe; 32]));
        }
        23 => {
            check_schema::<Option<Str>>(payload);
            check_schema::<Option<FlatList<u32>>>(payload);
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
            // Full Wire v2 account open modes (Safe Lazy, Path-Checked, Full Verified).
            let verified = FuzzAccount::open_verified(payload);
            let lazy = FuzzAccount::open(payload);
            let path_checked = FuzzAccount::open_path_checked(payload);
            if verified.is_ok() {
                assert!(lazy.is_ok());
                assert!(path_checked.is_ok());
            }
            if let Ok(view) = path_checked {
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
                let _ = view.paged_bal();
                let _ = view.str_map();
                let _ = view.flat_set();
                let _ = view.paged_set();
                let _ = view.memo();
                let _ = view.status();
            }
        }
    }
}

/// Deterministic Wire v2 validation seeds covering all 28 families up to depth 16/17.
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
    out.push(("flat_list_u8", enc(9, vec![2, 0, 0, 0, 9, 10])));
    out.push((
        "flat_list_u64",
        enc(10, vec![1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
    ));
    out.push((
        "flat_list_str",
        encode_schema(11, || {
            let init: &[&str] = &["a", "bc"];
            let len = FlatList::<Str>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            FlatList::<Str>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "flat_list_item",
        encode_schema(12, || {
            let init = [FuzzItemInit {
                tag: 9,
                label: "it",
                weights: &[3],
            }];
            let slice = init.as_slice();
            let len = FlatList::<FuzzItem>::measure(&slice).unwrap() as usize;
            let mut b = vec![0u8; len];
            FlatList::<FuzzItem>::encode(&slice, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "chunked_list_str",
        encode_schema(13, || {
            let init: &[&str] = &["c0", "c1", "c2", "c3", "c4"];
            let len = ChunkedList::<Str, 4>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            ChunkedList::<Str, 4>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "chunked_list_item",
        encode_schema(14, || {
            let init = [FuzzItemInit {
                tag: 1,
                label: "ch",
                weights: &[7, 8],
            }];
            let slice = init.as_slice();
            let len = ChunkedList::<FuzzItem, 4>::measure(&slice).unwrap() as usize;
            let mut b = vec![0u8; len];
            ChunkedList::<FuzzItem, 4>::encode(&slice, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "flat_map_fixed",
        encode_schema(15, || {
            let init: &[(u16, u64)] = &[(1, 10), (3, 30)];
            let len = FlatMap::<u16, u64>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            FlatMap::<u16, u64>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "flat_map_var",
        encode_schema(16, || {
            let init: &[(i16, &str)] = &[(-1, "neg"), (1, "pos")];
            let len = FlatMap::<i16, Str>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            FlatMap::<i16, Str>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "flat_map_addr",
        encode_schema(17, || {
            let init: &[(Address, u64)] = &[
                (Address::new_from_array([1; 32]), 7),
                (Address::new_from_array([2; 32]), 8),
            ];
            let len = FlatMap::<Address, u64>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            FlatMap::<Address, u64>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "paged_map_u16",
        encode_schema(18, || {
            let init: &[(u16, u64)] = &[(1, 100), (5, 500)];
            let len = PagedMap::<u16, u64, 128>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            PagedMap::<u16, u64, 128>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "paged_map_str",
        encode_schema(19, || {
            let init: &[(&str, &str)] = &[("a", "one"), ("b", "two")];
            let len = PagedMap::<Str, Str, 128>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            PagedMap::<Str, Str, 128>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "paged_map_addr",
        encode_schema(20, || {
            let init: &[(Address, u64)] = &[(Address::new_from_array([3; 32]), 99)];
            let len = PagedMap::<Address, u64, 256>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            PagedMap::<Address, u64, 256>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "flat_set_u16",
        encode_schema(21, || {
            let init: &[u16] = &[2, 9, 14];
            let len = FlatSet::<u16>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            FlatSet::<u16>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push((
        "paged_set_str",
        encode_schema(22, || {
            let init: &[&str] = &["alpha", "beta"];
            let len = PagedSet::<Str, 128>::measure(&init).unwrap() as usize;
            let mut b = vec![0u8; len];
            PagedSet::<Str, 128>::encode(&init, &mut b).unwrap();
            b
        }),
    ));
    out.push(("opt_some", enc(23, b"\x01ok".to_vec())));
    out.push(("enums", enc(24, vec![5, 1, 2, 3, 4])));
    out.push((
        "deep16",
        enc(
            25,
            vec![
                1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 1, 1, 0, 0, 0, 7, 15, 0, 0, 0, 1, 1, 0, 0,
                0, 1, 0, 0, 0, 1, 0, 1, b'd', b'1', b'6',
            ],
        ),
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
    paged_bal: BTreeMap<u16, u64>,
    str_map: BTreeMap<String, String>,
    flat_set: BTreeSet<u16>,
    paged_set: BTreeSet<String>,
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
            paged_bal: BTreeMap::from([(1, 10), (2, 20)]),
            str_map: BTreeMap::from([("k1".into(), "v1".into())]),
            flat_set: BTreeSet::from([1, 3]),
            paged_set: BTreeSet::from(["s1".into()]),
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
        let paged_bal: Vec<(u16, u64)> = self.paged_bal.iter().map(|(&k, &v)| (k, v)).collect();
        let str_map: Vec<(&str, &str)> = self
            .str_map
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let flat_set: Vec<u16> = self.flat_set.iter().copied().collect();
        let paged_set: Vec<&str> = self.paged_set.iter().map(String::as_str).collect();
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
                paged_bal: paged_bal.as_slice(),
                str_map: str_map.as_slice(),
                flat_set: flat_set.as_slice(),
                paged_set: paged_set.as_slice(),
                memo: self.memo.as_deref(),
                status,
            },
        )
    }

    fn assert_matches(&self, buf: &[u8]) {
        let view = FuzzAccount::open_verified(buf).expect("open_verified after edit");
        let pc = FuzzAccount::open_path_checked(buf).expect("open_path_checked after edit");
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

        let chunks_ref = view.chunks().unwrap();
        assert_eq!(
            chunks_ref.validate_str_batched().unwrap(),
            self.chunks.len() as u32
        );
        let chunks: Vec<String> = chunks_ref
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

        let pb_ref = pc.paged_bal().unwrap();
        assert_eq!(pb_ref.validate_full().unwrap(), self.paged_bal.len() as u32);
        let pb: BTreeMap<u16, u64> = pb_ref.iter().unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(pb, self.paged_bal);
        for (&k, &v) in &self.paged_bal {
            assert_eq!(pb_ref.get_path_checked(k).unwrap(), Some(v));
        }

        let sm_ref = pc.str_map().unwrap();
        assert_eq!(sm_ref.validate_full().unwrap(), self.str_map.len() as u32);
        let sm: BTreeMap<String, String> = sm_ref
            .iter()
            .unwrap()
            .map(|r| {
                let (k, v) = r.unwrap();
                (k.to_owned(), v.to_owned())
            })
            .collect();
        assert_eq!(sm, self.str_map);

        let fs: BTreeSet<u16> = view
            .flat_set()
            .unwrap()
            .iter()
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(fs, self.flat_set);

        let ps_ref = pc.paged_set().unwrap();
        assert_eq!(ps_ref.validate_full().unwrap(), self.paged_set.len() as u32);
        let ps: BTreeSet<String> = ps_ref
            .iter()
            .unwrap()
            .map(|r| r.unwrap().to_owned())
            .collect();
        assert_eq!(ps, self.paged_set);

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
    if let Ok(view) = FuzzAccount::open_path_checked(&buf) {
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
            let _ = ch.validate_str_batched();
        }
        if let Ok(pm) = view.paged_bal() {
            let _ = pm.get_path_checked(1);
            let _ = pm.validate_full();
        }
        if let Ok(sm) = view.str_map() {
            let _ = sm.get_path_checked("k1");
            let _ = sm.validate_full();
        }
        let _ = view.flat_set();
        let _ = view.paged_set();
        let _ = view.memo();
        let _ = view.status();
    }
    // Single-op Theorem A check on corrupt bytes: any Err must leave `buf` 100% unchanged!
    for op in 0..12u8 {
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
            6 => acc.paged_bal().upsert(2, 99),
            7 => acc.str_map().upsert("k2", "v2"),
            8 => acc.flat_set().insert(9).map(|_| ()),
            9 => acc.paged_set().insert("s9").map(|_| ()),
            10 => match acc.memo().some_mut()? {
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
    let cap = 320 + usize::from(data[0] & 0x7f) * 16;
    let mut buf = vec![0u8; cap];
    let _used = oracle.init_into(&mut buf).expect("initial capacity fits");
    oracle.assert_matches(&buf);
    let mut expected_gen = 0u16;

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
                    // ChunkedList<Str, 4> push (rapidly crosses chunk boundaries at B=4).
                    let s = ascii_str(a, usize::from(b % 10));
                    acc.chunks().push(&s)?;
                    oracle.chunks.push(s);
                }
                9 => {
                    // ChunkedList<Str, 4> replace.
                    let i = u32::from(a % 6);
                    let s = ascii_str(b, usize::from(a % 10));
                    if (i as usize) < oracle.chunks.len() {
                        acc.chunks().replace(i, &s)?;
                        oracle.chunks[i as usize] = s;
                    } else {
                        acc.chunks().replace(i, &s)?;
                    }
                }
                10 => {
                    // ChunkedList<Str, 4> remove.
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
                    let inserted = acc.flat_bal().upsert(k, v)?;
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
                    // PagedMap<u16, u64, 128> upsert (triggers inline -> B+Tree promotion!).
                    let k = u16::from(a % 24);
                    let v = u64::from(b) * 13;
                    acc.paged_bal().upsert(k, v)?;
                    oracle.paged_bal.insert(k, v);
                }
                16 => {
                    // PagedMap<u16, u64, 128> remove.
                    let k = u16::from(a % 24);
                    let removed = acc.paged_bal().remove(k)?;
                    assert_eq!(removed, oracle.paged_bal.remove(&k).is_some());
                }
                17 => {
                    // PagedMap<Str, Str, 128> upsert or remove.
                    let k = ascii_str(a % 12, 2 + usize::from(a % 3));
                    if b & 1 == 0 {
                        let v = ascii_str(b, usize::from(b % 6));
                        acc.str_map().upsert(&k, &v)?;
                        oracle.str_map.insert(k, v);
                    } else {
                        let removed = acc.str_map().remove(&k)?;
                        assert_eq!(removed, oracle.str_map.remove(&k).is_some());
                    }
                }
                18 => {
                    // FlatSet<u16> insert or remove.
                    let k = u16::from(a % 16);
                    if b & 1 == 0 {
                        let ins = acc.flat_set().insert(k)?;
                        assert_eq!(ins, oracle.flat_set.insert(k));
                    } else {
                        let rem = acc.flat_set().remove(&k)?;
                        assert_eq!(rem, oracle.flat_set.remove(&k));
                    }
                }
                19 => {
                    // PagedSet<Str, 128> insert or remove.
                    let k = ascii_str(a % 14, 1 + usize::from(a % 4));
                    if b & 1 == 0 {
                        let ins = acc.paged_set().insert(&k)?;
                        assert_eq!(ins, oracle.paged_set.insert(k));
                    } else {
                        let rem = acc.paged_set().remove(&k)?;
                        assert_eq!(rem, oracle.paged_set.remove(&k));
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
                        Some(s) => acc.memo().set_some(&s.as_str())?,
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
                    // Typed EnumMut in-place variant mutation (zero magic numbers!).
                    let msg = ascii_str(b, usize::from(a % 6));
                    if let Some(mut text_mut) = acc.status().as_text_mut()? {
                        text_mut.rb().msg()?.set(&msg)?;
                        oracle.status = OracleStatus::Text(msg);
                    }
                }
                _ => {
                    // Nested record list weights push OR FlatMap get_disjoint_mut.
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

/// Deterministic Wire v2 edit seeds exercising all 24 mutation paths, paged promotion, and corrupt roots.
pub fn edit_seeds() -> Vec<(&'static str, Vec<u8>)> {
    let mut corrupt = vec![0x80];
    corrupt.extend_from_slice(&Oracle::default_seed().encode_account());
    if let Some(last) = corrupt.last_mut() {
        *last ^= 0xff;
    }
    // Sequence that repeatedly inserts into PagedMap<u16, u64, 128> to force Mode 0 -> Mode 1 promotion!
    let mut promote = vec![120u8];
    for k in 0u8..16 {
        promote.extend_from_slice(&[15, k, k.wrapping_mul(3)]);
    }
    promote.extend_from_slice(&[16, 4, 0, 17, 1, 2, 17, 2, 4, 19, 3, 0]);

    vec![
        (
            "all_ops",
            vec![
                100, 0, 1, 2, 1, 1, 9, 2, 3, 4, 3, 1, 5, 4, 2, 3, 5, 7, 8, 6, 0, 0, 7, 0, 1, 8, 5,
                4, 8, 6, 3, 8, 7, 2, 8, 8, 4, 9, 1, 3, 10, 0, 0, 11, 4, 9, 12, 0, 3, 13, 5, 3, 14,
                1, 0, 15, 7, 4, 16, 1, 0, 17, 2, 4, 18, 9, 0, 19, 4, 2, 20, 1, 4, 21, 1, 1, 22, 2,
                3, 23, 0, 1,
            ],
        ),
        ("paged_promotion", promote),
        (
            "tight_capacity",
            vec![
                0, 3, 1, 11, 4, 2, 7, 5, 1, 2, 8, 3, 5, 13, 2, 5, 15, 2, 3, 17, 3, 4, 20, 1, 7,
            ],
        ),
        ("corrupt_root", corrupt),
    ]
}
