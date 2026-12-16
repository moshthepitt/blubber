#![forbid(unsafe_code)]
#![cfg(feature = "derive")]

//! Fast adversarial, security-regression, and v0.4.0 differential tests.
//!
//! Covers all Group A v0.4.0 bug regressions, weak-oracle gaps previously masked
//! by mutation exemptions, adversarial custom `Schema`/`MapKey`/`WriteStorage`
//! unwind-poison checks, host corrupt-history invariants, and `blubber-model`
//! differential parity for every v0.4.0 API.

use core::ops::Bound;
use std::panic::{catch_unwind, AssertUnwindSafe};

use blubber::{
    Error, ErrorKind, Fixed, Kind, List, Map, MapKey, Result, Schema, SliceStore, Str, View,
    WriteStorage as _,
};

fn assert_err_kind<T: core::fmt::Debug>(res: Result<T>, expected: ErrorKind) {
    match res {
        Err(Error::Fault { kind, .. }) => assert_eq!(
            kind, expected,
            "expected error kind {expected:?}, got {kind:?}"
        ),
        Err(err) => panic!("expected fault {expected:?}, got {err:?}"),
        Ok(val) => panic!("expected error kind {expected:?}, got Ok({val:?})"),
    }
}

#[blubber::schema(account)]
struct TailMapU64 {
    entries: Map<u64, u64>,
}

// =============================================================================
// Group A Bug 3: MapMut::remove_sorted fallback atomicity
// =============================================================================

#[blubber::schema(account)]
struct VarMapAcc {
    m: Map<u16, Str>,
}

#[blubber::schema(account)]
struct NonTailFixedMapAcc {
    m: Map<u16, bool>,
    tail: Str,
}

/// Group A Bug 3: `MapMut::remove_sorted` fallback must validate all matched
/// values and map ordering BEFORE deleting key 0 so a later failure never
/// leaves earlier keys permanently removed.
#[test]
#[cfg(not(feature = "verify-on-load"))]
fn bug3_remove_sorted_fallback_is_atomic_on_later_corrupt_key() {
    // 3a. Variable-value map: key 1 is valid ("ok"), key 2 has invalid UTF-8 bytes.
    let mut buf = [0u8; 256];
    {
        let mut store = SliceStore::new(&mut buf);
        VarMapAcc::initialize(
            &mut store,
            VarMapAccInit {
                m: &[(1, "ok"), (2, "ab"), (3, "zz")],
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }
    let ab_pos = buf.windows(2).position(|w| w == b"ab").unwrap();
    buf[ab_pos] = 0xFF;
    buf[ab_pos + 1] = 0xFE;
    let snap = buf;
    {
        let mut store = SliceStore::new(&mut buf);
        let mut acc = VarMapAcc::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(acc.m_mut().remove_sorted(&[1, 2]), ErrorKind::InvalidUtf8);
        assert!(store.is_poisoned());
    }
    assert_eq!(buf, snap, "key 1 must NOT be deleted when key 2 fails");

    // 3b. Non-tail fixed-value map: key 1 is valid (true), key 2 has invalid bool byte 2.
    let mut buf2 = [0u8; 256];
    {
        let mut store = SliceStore::new(&mut buf2);
        NonTailFixedMapAcc::initialize(
            &mut store,
            NonTailFixedMapAccInit {
                m: &[(1, true), (2, false), (3, true)],
                tail: "keep",
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }
    // Locate map entries: envelope(12) + 1 var dir word(4) + count(4) = 20; entries are 3 bytes each (u16 BE + bool).
    let entry2_val = 20 + 3 + 2;
    assert_eq!(buf2[entry2_val], 0);
    buf2[entry2_val] = 2;
    let snap2 = buf2;
    {
        let mut store = SliceStore::new(&mut buf2);
        let mut acc = NonTailFixedMapAcc::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(acc.m_mut().remove_sorted(&[1, 2]), ErrorKind::InvalidBool);
        assert!(store.is_poisoned());
    }
    assert_eq!(
        buf2, snap2,
        "non-tail fixed map key 1 must NOT be deleted when key 2 fails"
    );
}

// =============================================================================
// Group A Bug 4: Consistent corruption semantics across empty / sparse / dense
// =============================================================================

#[blubber::schema(account)]
struct TailMapBool {
    entries: Map<u64, bool>,
}

/// Group A Bug 4 (updated for v0.4.1 lazy O(K log N) vs checked contract):
/// - Checked mode (`load_mut`): rejects distant untouched interior disorder on
///   empty, sparse, and dense batches.
/// - Lazy mode (`load_trusted_mut`): rejects endpoint, probe-path, immediate-
///   neighbor, and duplicate-matched-key disorder (plus corrupt matched values)
///   with sticky poison and zero mutated bytes; on untouched interior disorder
///   outside the search path, empty and sparse batches complete safely in
///   O(1) / O(K log N) without panic, underflow, or sibling corruption, while
///   dense batches scan linearly and reject with poison.
#[test]
#[cfg(not(feature = "verify-on-load"))]
fn bug4_extend_and_remove_sorted_consistent_on_corrupt_large_lazy_map() {
    let init_pairs: Vec<(u64, u64)> = (0..80u64).map(|i| (i * 10, i)).collect();
    let mut base = vec![0u8; 12 + 4 + 100 * 16];
    {
        let mut store = SliceStore::new(&mut base);
        TailMapU64::initialize(
            &mut store,
            TailMapU64Init {
                entries: &init_pairs,
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }
    let swap_keys = |buf: &mut [u8], a: usize, b: usize| {
        let a_off = 12 + 4 + a * 16;
        let b_off = 12 + 4 + b * 16;
        let ka: [u8; 8] = buf[a_off..a_off + 8].try_into().unwrap();
        let kb: [u8; 8] = buf[b_off..b_off + 8].try_into().unwrap();
        buf[a_off..a_off + 8].copy_from_slice(&kb);
        buf[b_off..b_off + 8].copy_from_slice(&ka);
    };
    let set_key = |buf: &mut [u8], idx: usize, key: u64| {
        let off = 12 + 4 + idx * 16;
        buf[off..off + 8].copy_from_slice(&key.to_be_bytes());
    };

    // Corrupt distant interior entries 50 & 51 (swap -> UnsortedKeys).
    let mut interior_corrupt = base.clone();
    swap_keys(&mut interior_corrupt, 50, 51);

    let dense_ext: Vec<(u64, u64)> = (0..12u64).map(|i| (1000 + i, i)).collect();
    let dense_rem: Vec<u64> = (0..12u64).map(|i| 1000 + i).collect();

    // 1. Checked mode (`load_mut`): rejects distant untouched interior disorder
    //    on empty, sparse, and dense batches.
    for (label, batch) in [
        ("empty", &[][..]),
        ("sparse", &[(9999u64, 1u64)][..]),
        ("dense", dense_ext.as_slice()),
    ] {
        let mut buf = interior_corrupt.clone();
        let snap = buf.clone();
        let mut store = SliceStore::new(&mut buf);
        let res = TailMapU64::load_mut(&mut store)
            .and_then(|mut acc| acc.entries_mut().extend_sorted(batch));
        assert_err_kind(res, ErrorKind::UnsortedKeys);
        assert_eq!(buf, snap, "checked extend_sorted({label}) must not mutate");
    }
    for (label, keys) in [
        ("empty", &[][..]),
        ("sparse", &[9999u64][..]),
        ("dense", dense_rem.as_slice()),
    ] {
        let mut buf = interior_corrupt.clone();
        let snap = buf.clone();
        let mut store = SliceStore::new(&mut buf);
        let res = TailMapU64::load_mut(&mut store)
            .and_then(|mut acc| acc.entries_mut().remove_sorted(keys));
        assert_err_kind(res, ErrorKind::UnsortedKeys);
        assert_eq!(buf, snap, "checked remove_sorted({label}) must not mutate");
    }

    // 2. Lazy mode (`load_trusted_mut`) on untouched interior disorder outside
    //    the search path:
    //    - empty batches complete in O(1) without poisoning;
    //    - sparse batches targeting untouched key 9999 complete safely in O(K log N)
    //      without panic, underflow, or sibling corruption;
    //    - dense batches scan linearly and reject with UnsortedKeys + sticky poison.
    {
        let mut buf = interior_corrupt.clone();
        let mut store = SliceStore::new(&mut buf);
        let mut acc = TailMapU64::load_trusted_mut(&mut store).unwrap();
        assert_eq!(acc.entries_mut().extend_sorted(&[]).unwrap(), 0);
        assert_eq!(acc.entries_mut().remove_sorted(&[]).unwrap(), 0);
        assert_eq!(acc.entries_mut().extend_sorted(&[(9999, 777)]).unwrap(), 1);
        assert_eq!(acc.entries().len(), 81);
        assert_eq!(acc.entries().get(&0), Some(0));
        assert_eq!(acc.entries().get(&790), Some(79));
        assert_eq!(acc.entries().get(&9999), Some(777));
        assert_eq!(acc.entries_mut().remove_sorted(&[9999]).unwrap(), 1);
        assert_eq!(acc.entries().len(), 80);
        assert_eq!(acc.entries().get(&9999), None);
        assert_eq!(acc.entries().get(&0), Some(0));
        assert_eq!(acc.entries().get(&790), Some(79));
        assert!(!store.is_poisoned());
    }
    for (label, is_extend) in [("dense_extend", true), ("dense_remove", false)] {
        let mut buf = interior_corrupt.clone();
        let snap = buf.clone();
        let mut store = SliceStore::new(&mut buf);
        let mut acc = TailMapU64::load_trusted_mut(&mut store).unwrap();
        let res = if is_extend {
            acc.entries_mut().extend_sorted(dense_ext.as_slice())
        } else {
            acc.entries_mut().remove_sorted(dense_rem.as_slice())
        };
        assert_err_kind(res, ErrorKind::UnsortedKeys);
        assert!(store.is_poisoned(), "lazy {label} must poison");
        assert_eq!(buf, snap, "lazy {label} must not mutate");
    }

    // 3. Lazy mode (`load_trusted_mut`) sparse hardening: endpoint, probe-path,
    //    immediate-neighbor (found & boundary !found), and duplicate-matched-key
    //    disorder MUST reject with sticky poison and zero mutated bytes.
    let mut endpoint_inv = base.clone();
    swap_keys(&mut endpoint_inv, 0, 79);

    let mut endpoint_dup = base.clone();
    set_key(&mut endpoint_dup, 79, 0);

    let mut match_left_dup = base.clone();
    set_key(&mut match_left_dup, 39, 400);

    let mut match_right_dup = base.clone();
    set_key(&mut match_right_dup, 41, 400);

    let mut match_left_inv = base.clone();
    set_key(&mut match_left_inv, 39, 405);

    let mut match_right_inv = base.clone();
    set_key(&mut match_right_inv, 41, 395);

    let mut head_inv = base.clone();
    swap_keys(&mut head_inv, 0, 1);

    let mut tail_inv = base.clone();
    swap_keys(&mut tail_inv, 78, 79);

    let lazy_sparse_cases: &[(&str, &[u8], u64, ErrorKind)] = &[
        ("endpoint_inv", &endpoint_inv, 5000, ErrorKind::UnsortedKeys),
        ("endpoint_dup", &endpoint_dup, 5000, ErrorKind::DuplicateKey),
        (
            "probe_path_inv",
            &interior_corrupt,
            515,
            ErrorKind::UnsortedKeys,
        ),
        (
            "match_left_dup",
            &match_left_dup,
            400,
            ErrorKind::DuplicateKey,
        ),
        (
            "match_right_dup",
            &match_right_dup,
            400,
            ErrorKind::DuplicateKey,
        ),
        (
            "match_left_inv",
            &match_left_inv,
            400,
            ErrorKind::UnsortedKeys,
        ),
        (
            "match_right_inv",
            &match_right_inv,
            400,
            ErrorKind::UnsortedKeys,
        ),
        ("head_boundary_inv", &head_inv, 0, ErrorKind::UnsortedKeys),
        (
            "tail_boundary_inv",
            &tail_inv,
            9999,
            ErrorKind::UnsortedKeys,
        ),
    ];

    for &(label, src, query_key, expected) in lazy_sparse_cases {
        // Sparse extend_sorted
        {
            let mut buf = src.to_vec();
            let snap = buf.clone();
            let mut store = SliceStore::new(&mut buf);
            let mut acc = TailMapU64::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.entries_mut().extend_sorted(&[(query_key, 99)]),
                expected,
            );
            assert!(
                store.is_poisoned(),
                "lazy sparse extend_sorted({label}) must poison"
            );
            assert_eq!(
                buf, snap,
                "lazy sparse extend_sorted({label}) must not mutate"
            );
        }
        // Sparse remove_sorted
        {
            let mut buf = src.to_vec();
            let snap = buf.clone();
            let mut store = SliceStore::new(&mut buf);
            let mut acc = TailMapU64::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.entries_mut().remove_sorted(&[query_key]), expected);
            assert!(
                store.is_poisoned(),
                "lazy sparse remove_sorted({label}) must poison"
            );
            assert_eq!(
                buf, snap,
                "lazy sparse remove_sorted({label}) must not mutate"
            );
        }
    }

    // 4. Lazy sparse corrupt matched value: must reject with InvalidBool, poison,
    //    and mutate zero bytes on BOTH extend_sorted and remove_sorted.
    {
        let bool_pairs: Vec<(u64, bool)> = (0..80u64).map(|i| (i * 10, i % 2 == 0)).collect();
        let mut bbase = vec![0u8; 12 + 4 + 100 * 9];
        {
            let mut store = SliceStore::new(&mut bbase);
            TailMapBool::initialize(
                &mut store,
                TailMapBoolInit {
                    entries: &bool_pairs,
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Corrupt slot 40's bool byte (key 400): 12 envelope + 4 count + 40 * 9 + 8.
        bbase[12 + 4 + 40 * 9 + 8] = 2;
        {
            let mut buf = bbase.clone();
            let snap = buf.clone();
            let mut store = SliceStore::new(&mut buf);
            let mut acc = TailMapBool::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.entries_mut().extend_sorted(&[(400, true)]),
                ErrorKind::InvalidBool,
            );
            assert!(store.is_poisoned());
            assert_eq!(buf, snap);
        }
        {
            let mut buf = bbase.clone();
            let snap = buf.clone();
            let mut store = SliceStore::new(&mut buf);
            let mut acc = TailMapBool::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.entries_mut().remove_sorted(&[400]),
                ErrorKind::InvalidBool,
            );
            assert!(store.is_poisoned());
            assert_eq!(buf, snap);
        }
    }

    // 5. Valid large map exercises sparse & dense (including dense remove early
    //    exit with untouched tail) cleanly in both checked and lazy modes.
    for lazy in [false, true] {
        let mut good = base.clone();
        {
            let mut store = SliceStore::new(&mut good);
            let mut acc = if lazy {
                TailMapU64::load_trusted_mut(&mut store).unwrap()
            } else {
                TailMapU64::load_mut(&mut store).unwrap()
            };
            assert_eq!(
                acc.entries_mut()
                    .extend_sorted(&[(5, 50), (100, 1000), (999, 9990)])
                    .unwrap(),
                2
            );
            acc.commit().unwrap();
        }
        {
            let mut store = SliceStore::new(&mut good);
            let mut acc = if lazy {
                TailMapU64::load_trusted_mut(&mut store).unwrap()
            } else {
                TailMapU64::load_mut(&mut store).unwrap()
            };
            assert_eq!(acc.entries_mut().remove_sorted(&[5, 100, 777]).unwrap(), 2);
            acc.commit().unwrap();
        }
        {
            // Dense remove (12 keys all near the start -> triggers early exit `k == keys.len()`)
            let early_keys: Vec<u64> = (0..12u64).map(|i| i * 10).collect();
            let mut store = SliceStore::new(&mut good);
            let mut acc = if lazy {
                TailMapU64::load_trusted_mut(&mut store).unwrap()
            } else {
                TailMapU64::load_mut(&mut store).unwrap()
            };
            assert_eq!(acc.entries_mut().remove_sorted(&early_keys).unwrap(), 11);
            acc.commit().unwrap();
        }
        let view = TailMapU64::load(&good).unwrap();
        assert_eq!(view.entries().len(), 69);
        assert_eq!(view.entries().get(&999), Some(9990));
        assert_eq!(view.entries().get(&0), None);
        assert_eq!(view.entries().get(&100), None);
        assert_eq!(view.entries().get(&120), Some(12));
        assert_eq!(view.entries().get(&790), Some(79));
    }
}

// =============================================================================
// Group A Bug 5: try_fixed_tail_map_upsert & entry_insert on corrupt lazy maps
// =============================================================================

#[blubber::schema(account)]
struct SmallTailMap {
    m: Map<u8, u8>,
}

/// Group A Bug 5: Fast last-key append / first-key prepend / VacantEntry::insert
/// must reject unsorted or duplicate keys on corrupt lazy maps instead of
/// silently appending duplicate keys.
#[test]
#[cfg(not(feature = "verify-on-load"))]
fn bug5_fixed_tail_upsert_and_entry_insert_reject_unsorted_lazy_maps() {
    let cases: &[(&str, [u8; 3], u8, ErrorKind)] = &[
        (
            "unsorted_tail_dup",
            [5, 20, 10],
            20,
            ErrorKind::UnsortedKeys,
        ),
        (
            "unsorted_head_dup",
            [20, 5, 10],
            20,
            ErrorKind::UnsortedKeys,
        ),
        ("dup_tail", [5, 10, 10], 20, ErrorKind::DuplicateKey),
        ("unsorted_prepend", [10, 5, 20], 1, ErrorKind::UnsortedKeys),
        ("dup_prepend", [10, 10, 20], 1, ErrorKind::DuplicateKey),
    ];

    for &(label, corrupt_keys, insert_key, expected_err) in cases {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            SmallTailMap::initialize(
                &mut store,
                SmallTailMapInit {
                    m: &[(1, 10), (2, 20), (3, 30)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        buf[16] = corrupt_keys[0];
        buf[18] = corrupt_keys[1];
        buf[20] = corrupt_keys[2];

        // 5a. Direct upsert (`insert`)
        {
            let mut b = buf;
            let snap = b;
            let mut store = SliceStore::new(&mut b);
            let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().insert(insert_key, 99), expected_err);
            assert!(store.is_poisoned(), "insert({label}) must poison");
            assert_eq!(b, snap, "insert({label}) must not mutate bytes");
        }
        // 5b. VacantEntry::insert (`entry(k)?.or_insert(99)`)
        {
            let mut b = buf;
            let snap = b;
            let mut store = SliceStore::new(&mut b);
            let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
            let mut m = acc.m_mut();
            let res = m.entry(insert_key).and_then(|e| e.or_insert(99));
            assert_err_kind(res, expected_err);
            assert!(store.is_poisoned(), "entry({label}) must poison");
            assert_eq!(b, snap, "entry({label}) must not mutate bytes");
        }
    }
}

// =============================================================================
// Group A Bug 7: Handwritten Schema with FIXED_SIZE = Some(0)
// =============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ZeroWidthSchema;

impl Fixed for ZeroWidthSchema {
    const SIZE: u32 = 0;
    fn decode(_bytes: &[u8]) -> Result<Self> {
        Ok(Self)
    }
    fn encode_into(self, _destination: &mut [u8]) {}
}

impl Schema for ZeroWidthSchema {
    const KIND: Kind = Kind::Fixed;
    const FIXED_SIZE: Option<u32> = Some(0);
    const MIN_SIZE: u32 = 1;
    const LAYOUT: &'static blubber::__private::Layout = <u8 as Schema>::LAYOUT;
    const WIRE_DESCRIPTOR: &'static blubber::identity::WireDescriptor =
        <u8 as Schema>::WIRE_DESCRIPTOR;
    const __LEN: usize = <u8 as Schema>::__LEN;
    const __HEADER: &'static [u32] = <u8 as Schema>::__HEADER;
    type __Children = blubber::__private::Nil;
    type Read<'a> = Self;
    type Init<'a> = Self;
    type Mut<'a> = blubber::ScalarMut<'a, Self>;
    type Removed = Self;

    fn read<'a>(_view: View<'a>) -> Result<Self::Read<'a>> {
        Ok(Self)
    }
    fn measure(_input: &Self::Init<'_>) -> Result<u32> {
        Ok(0)
    }
    fn encode(_input: &Self::Init<'_>, _destination: &mut [u8]) {}
    fn project<'a>(proj: blubber::__private::Projection<'a, Self>) -> Self::Mut<'a> {
        blubber::ScalarMut::from_edit(proj)
    }
    fn read_removed(_view: View<'_>) -> Result<Self::Removed> {
        Ok(Self)
    }
}

#[cfg(feature = "alloc")]
impl blubber::OwnedSchema for ZeroWidthSchema {
    type Owned = Self;
    fn measure_owned(_value: &Self::Owned) -> Result<u32> {
        Ok(0)
    }
    fn encode_owned(_value: &Self::Owned, _destination: &mut [u8]) {}
    fn decode_owned(_view: View<'_>) -> Result<Self::Owned> {
        Ok(Self)
    }
}

/// Group A Bug 7: A handwritten `Schema` with `FIXED_SIZE = Some(0)` must return
/// `ErrorKind::InvalidSchema` rather than panicking with divide-by-zero or
/// `chunks_exact_mut(0)`.
#[test]
fn bug7_zero_width_fixed_schema_rejects_with_invalid_schema_without_panic() {
    #[blubber::schema(account)]
    struct ZeroListAcc {
        items: List<ZeroWidthSchema>,
    }
    let mut raw = [0u8; 64];
    raw[..8].copy_from_slice(&ZeroListAcc::DISCRIMINATOR);
    raw[8..12].copy_from_slice(&16u32.to_le_bytes());
    raw[12..16].copy_from_slice(&0u32.to_le_bytes());

    let mut store = SliceStore::new(&mut raw);
    let mut acc = ZeroListAcc::load_mut(&mut store).unwrap();
    let mut list = acc.items_mut();
    assert_err_kind(list.fixed_mut().map(|_| ()), ErrorKind::InvalidSchema);
    assert_err_kind(list.swap_remove(0), ErrorKind::InvalidSchema);
    assert_err_kind(list.fill(ZeroWidthSchema), ErrorKind::InvalidSchema);
    assert_err_kind(list.push(ZeroWidthSchema), ErrorKind::InvalidSchema);
    assert_err_kind(
        list.extend_from_slice(&[ZeroWidthSchema, ZeroWidthSchema]),
        ErrorKind::InvalidSchema,
    );

    #[blubber::schema(account)]
    struct ZeroMapAcc {
        m: Map<u16, ZeroWidthSchema>,
    }
    let mut mraw = [0u8; 64];
    mraw[..8].copy_from_slice(&ZeroMapAcc::DISCRIMINATOR);
    mraw[8..12].copy_from_slice(&16u32.to_le_bytes());
    mraw[12..16].copy_from_slice(&0u32.to_le_bytes());
    let mut mstore = SliceStore::new(&mut mraw);
    let mut macc = ZeroMapAcc::load_mut(&mut mstore).unwrap();
    let mut map = macc.m_mut();
    assert_err_kind(map.fixed_mut().map(|_| ()), ErrorKind::InvalidSchema);
}

// =============================================================================
// Group B: borrow_str_mut exact span + 0xa5 spare sentinel (edit.rs:1167)
// =============================================================================

#[blubber::schema(account)]
struct TwoStrings {
    label: Str,
    notes: Str,
}

#[test]
fn borrow_str_mut_exact_length_preserves_siblings_and_0xa5_spare_bytes() {
    let mut buf = [0u8; 128];
    {
        let mut store = SliceStore::new(&mut buf);
        TwoStrings::initialize(
            &mut store,
            TwoStringsInit {
                label: "hello",
                notes: "world!",
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }
    let used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    buf[used..].fill(0xa5);
    assert!(buf[used..].iter().all(|&b| b == 0xa5));

    {
        let mut store = SliceStore::new(&mut buf);
        let mut acc = TwoStrings::load_mut(&mut store).unwrap();
        {
            let mut label = acc.label_mut();
            let s = label.as_str_mut().unwrap();
            assert_eq!(s.len(), 5, "as_str_mut must return exact field length");
            assert_eq!(s, "hello");
            s.make_ascii_uppercase();
        }
        {
            let mut notes = acc.notes_mut();
            let s2 = notes.as_str_mut().unwrap();
            assert_eq!(s2.len(), 6, "sibling string must retain exact length");
            assert_eq!(s2, "world!");
            s2.make_ascii_uppercase();
        }
        acc.commit().unwrap();
    }
    let view = TwoStrings::load(&buf).unwrap();
    assert_eq!(view.label(), "HELLO");
    assert_eq!(view.notes(), "WORLD!");
    assert!(
        buf[used..].iter().all(|&b| b == 0xa5),
        "spare bytes beyond used_len must remain 0xa5"
    );
}

// =============================================================================
// Group B: Adversarial Schema/MapKey types & sticky poison under catch_unwind
// =============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnauditedPanic(u8);

impl Fixed for UnauditedPanic {
    const SIZE: u32 = 1;
    // Deliberately `__ENCODER_AUDITED = false` (default) to cover all unaudited branches!
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self(bytes[0]))
    }
    fn encode_into(self, destination: &mut [u8]) {
        if self.0 == 0xFF {
            destination[0] = 0xEE; // partial dirty write before panic!
            panic!("adversarial unaudited encoder panic");
        }
        destination[0] = self.0;
    }
}

impl Schema for UnauditedPanic {
    const KIND: Kind = Kind::Fixed;
    const FIXED_SIZE: Option<u32> = Some(1);
    const MIN_SIZE: u32 = 1;
    const LAYOUT: &'static blubber::__private::Layout = <u8 as Schema>::LAYOUT;
    const WIRE_DESCRIPTOR: &'static blubber::identity::WireDescriptor =
        <u8 as Schema>::WIRE_DESCRIPTOR;
    const __LEN: usize = <u8 as Schema>::__LEN;
    const __HEADER: &'static [u32] = <u8 as Schema>::__HEADER;
    const __ENCODER_AUDITED: bool = false;
    type __Children = blubber::__private::Nil;
    type Read<'a> = Self;
    type Init<'a> = Self;
    type Mut<'a> = blubber::ScalarMut<'a, Self>;
    type Removed = Self;
    fn read<'a>(view: View<'a>) -> Result<Self::Read<'a>> {
        view.read_fixed()
    }
    fn measure(_input: &Self::Init<'_>) -> Result<u32> {
        Ok(1)
    }
    fn encode(input: &Self::Init<'_>, destination: &mut [u8]) {
        (*input).encode_into(destination);
    }
    fn project<'a>(proj: blubber::__private::Projection<'a, Self>) -> Self::Mut<'a> {
        blubber::ScalarMut::from_edit(proj)
    }
    fn read_removed(view: View<'_>) -> Result<Self::Removed> {
        view.read_fixed()
    }
}

#[cfg(feature = "alloc")]
impl blubber::OwnedSchema for UnauditedPanic {
    type Owned = Self;
    fn measure_owned(_value: &Self::Owned) -> Result<u32> {
        Ok(1)
    }
    fn encode_owned(value: &Self::Owned, destination: &mut [u8]) {
        (*value).encode_into(destination);
    }
    fn decode_owned(view: View<'_>) -> Result<Self::Owned> {
        view.read_fixed()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnreusableMeasure(u8);

impl Fixed for UnreusableMeasure {
    const SIZE: u32 = 1;
    const __ENCODER_AUDITED: bool = true;
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self(bytes[0]))
    }
    fn encode_into(self, destination: &mut [u8]) {
        destination[0] = self.0;
    }
}

impl Schema for UnreusableMeasure {
    const KIND: Kind = Kind::Fixed;
    const FIXED_SIZE: Option<u32> = Some(1);
    const MIN_SIZE: u32 = 1;
    const __MEASURE_REUSABLE: bool = false;
    const __ENCODER_AUDITED: bool = true;
    const LAYOUT: &'static blubber::__private::Layout = <u8 as Schema>::LAYOUT;
    const WIRE_DESCRIPTOR: &'static blubber::identity::WireDescriptor =
        <u8 as Schema>::WIRE_DESCRIPTOR;
    const __LEN: usize = <u8 as Schema>::__LEN;
    const __HEADER: &'static [u32] = <u8 as Schema>::__HEADER;
    type __Children = blubber::__private::Nil;
    type Read<'a> = u8;
    type Init<'a> = u8;
    type Mut<'a> = blubber::ScalarMut<'a, Self>;
    type Removed = u8;

    fn read<'a>(view: View<'a>) -> Result<Self::Read<'a>> {
        Ok(view.bytes()[0])
    }
    fn measure(input: &Self::Init<'_>) -> Result<u32> {
        if *input == 0xFE {
            Ok(2) // mismatch vs FIXED_SIZE = Some(1) -> must reject with InvalidBoundary!
        } else {
            Ok(1)
        }
    }
    fn encode(input: &Self::Init<'_>, destination: &mut [u8]) {
        destination[0] = *input;
    }
    fn project<'a>(proj: blubber::__private::Projection<'a, Self>) -> Self::Mut<'a> {
        blubber::ScalarMut::from_edit(proj)
    }
    fn read_removed(view: View<'_>) -> Result<Self::Removed> {
        Ok(view.bytes()[0])
    }
}

#[cfg(feature = "alloc")]
impl blubber::OwnedSchema for UnreusableMeasure {
    type Owned = u8;
    fn measure_owned(value: &Self::Owned) -> Result<u32> {
        <Self as Schema>::measure(value)
    }
    fn encode_owned(value: &Self::Owned, destination: &mut [u8]) {
        destination[0] = *value;
    }
    fn decode_owned(view: View<'_>) -> Result<Self::Owned> {
        Ok(view.bytes()[0])
    }
}

/// Custom MapKey whose Rust `Ord` is intentionally REVERSED from its canonical
/// wire byte order, with `__ORDER_REUSABLE = false` (default).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReversedOrdKey(u16);

impl Ord for ReversedOrdKey {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        other.0.cmp(&self.0) // opposite of wire order!
    }
}
impl PartialOrd for ReversedOrdKey {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Fixed for ReversedOrdKey {
    const SIZE: u32 = 2;
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self(u16::from_be_bytes([bytes[0], bytes[1]])))
    }
    fn encode_into(self, destination: &mut [u8]) {
        destination.copy_from_slice(&self.0.to_be_bytes());
    }
}
impl MapKey for ReversedOrdKey {
    const KEY_LAYOUT: blubber_core::KeyLayout = <u16 as MapKey>::KEY_LAYOUT;
    const KEY_DESCRIPTOR: Option<blubber::identity::WireKey> = <u16 as MapKey>::KEY_DESCRIPTOR;
    type KeyBytes = [u8; 2];
    fn encode_key(self) -> [u8; 2] {
        self.0.to_be_bytes()
    }
    fn decode_key(bytes: &[u8]) -> Result<Self> {
        Ok(Self(u16::from_be_bytes([bytes[0], bytes[1]])))
    }
}

#[blubber::schema(account)]
struct UnauditedListAcc {
    items: List<UnauditedPanic>,
}

#[blubber::schema(account)]
struct UnauditedMapAcc {
    m: Map<u16, UnauditedPanic>,
}

#[blubber::schema(account)]
struct UnreusableAcc {
    list: List<UnreusableMeasure>,
}

#[blubber::schema(account)]
struct UnreusableMapAcc {
    m: Map<u16, UnreusableMeasure>,
}

#[blubber::schema(account)]
struct UnreusableKeyMapAcc {
    m: Map<ReversedOrdKey, u64>,
}

#[test]
fn adversarial_unaudited_encoder_panic_leaves_sticky_poison() {
    // 1. try_fixed_tail_list_replace
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnauditedListAcc::initialize(
                &mut store,
                UnauditedListAccInit {
                    items: &[UnauditedPanic(1), UnauditedPanic(2)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let mut acc = UnauditedListAcc::load_trusted_mut(&mut store).unwrap();
            let _ = acc.items_mut().set(0, UnauditedPanic(0xFF));
        }));
        assert!(panicked.is_err());
        assert!(
            store.is_poisoned(),
            "replace unwind must leave sticky poison"
        );
    }

    // 2. try_fixed_tail_list_bulk_insert (`extend`)
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnauditedListAcc::initialize(
                &mut store,
                UnauditedListAccInit {
                    items: &[UnauditedPanic(1)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let mut acc = UnauditedListAcc::load_trusted_mut(&mut store).unwrap();
            let _ = acc
                .items_mut()
                .extend_from_slice(&[UnauditedPanic(2), UnauditedPanic(0xFF)]);
        }));
        assert!(panicked.is_err());
        assert!(
            store.is_poisoned(),
            "extend unwind must leave sticky poison"
        );
    }

    // 3. try_fixed_tail_map_fill (`fill_values`)
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnauditedMapAcc::initialize(
                &mut store,
                UnauditedMapAccInit {
                    m: &[(1, UnauditedPanic(1)), (2, UnauditedPanic(2))],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let mut acc = UnauditedMapAcc::load_trusted_mut(&mut store).unwrap();
            let _ = acc.m_mut().fill_values(UnauditedPanic(0xFF));
        }));
        assert!(panicked.is_err());
        assert!(
            store.is_poisoned(),
            "fill_values unwind must leave sticky poison"
        );
    }

    // 4. FixedListMut::set
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnauditedListAcc::initialize(
                &mut store,
                UnauditedListAccInit {
                    items: &[UnauditedPanic(1), UnauditedPanic(2)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let mut acc = UnauditedListAcc::load_trusted_mut(&mut store).unwrap();
            let mut items = acc.items_mut();
            let mut fm = items.fixed_mut().unwrap();
            let _ = fm.set(1, UnauditedPanic(0xFF));
        }));
        assert!(panicked.is_err());
        assert!(
            store.is_poisoned(),
            "FixedListMut::set unwind must leave sticky poison"
        );
    }

    // 5. FixedMapMut::set
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnauditedMapAcc::initialize(
                &mut store,
                UnauditedMapAccInit {
                    m: &[(1, UnauditedPanic(1)), (2, UnauditedPanic(2))],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let mut acc = UnauditedMapAcc::load_trusted_mut(&mut store).unwrap();
            let mut map = acc.m_mut();
            let mut fm = map.fixed_mut().unwrap();
            let _ = fm.set(&2, UnauditedPanic(0xFF));
        }));
        assert!(panicked.is_err());
        assert!(
            store.is_poisoned(),
            "FixedMapMut::set unwind must leave sticky poison"
        );
    }
}

#[test]
fn adversarial_unreusable_measure_and_order_key_enforced() {
    // 1. UnreusableMeasure mismatch rejects across tail list & map ops without mutating bytes
    let mut lbuf = [0u8; 64];
    {
        let mut store = SliceStore::new(&mut lbuf);
        UnreusableAcc::initialize(&mut store, UnreusableAccInit { list: &[1, 2] })
            .unwrap()
            .commit()
            .unwrap();
    }
    let lsnap = lbuf;
    {
        let mut store = SliceStore::new(&mut lbuf);
        let mut acc = UnreusableAcc::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(acc.list_mut().push(0xFE), ErrorKind::InvalidBoundary);
        assert_err_kind(acc.list_mut().insert(0, 0xFE), ErrorKind::InvalidBoundary);
        assert_err_kind(
            acc.list_mut().extend_from_slice(&[3, 0xFE]),
            ErrorKind::InvalidBoundary,
        );
        assert_err_kind(acc.list_mut().set(0, 0xFE), ErrorKind::InvalidBoundary);
        assert!(!store.is_poisoned());
    }
    assert_eq!(lbuf, lsnap);

    let mut mbuf = [0u8; 64];
    {
        let mut store = SliceStore::new(&mut mbuf);
        UnreusableMapAcc::initialize(
            &mut store,
            UnreusableMapAccInit {
                m: &[(1, 10), (3, 30)],
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }
    let msnap = mbuf;
    {
        let mut store = SliceStore::new(&mut mbuf);
        let mut acc = UnreusableMapAcc::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(acc.m_mut().insert(1, 0xFE), ErrorKind::InvalidBoundary);
        assert_err_kind(acc.m_mut().insert(2, 0xFE), ErrorKind::InvalidBoundary);
        assert_err_kind(acc.m_mut().fill_values(0xFE), ErrorKind::InvalidBoundary);
        assert_err_kind(
            acc.m_mut().extend_sorted(&[(2, 0xFE)]),
            ErrorKind::InvalidBoundary,
        );
        assert!(!store.is_poisoned());
    }
    assert_eq!(mbuf, msnap);

    // 2. UnreusableOrderKey: wire order is ascending u16 BE (1 < 2 < 3), even though Rust Ord is reversed!
    let mut kbuf = [0u8; 128];
    {
        let mut store = SliceStore::new(&mut kbuf);
        UnreusableKeyMapAcc::initialize(&mut store, UnreusableKeyMapAccInit { m: &[] })
            .unwrap()
            .commit()
            .unwrap();
    }
    {
        let mut store = SliceStore::new(&mut kbuf);
        let mut acc = UnreusableKeyMapAcc::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            acc.m_mut()
                .extend_sorted(&[(ReversedOrdKey(1), 10), (ReversedOrdKey(3), 30)])
                .unwrap(),
            2
        );
        // Descending wire order (5 then 2) MUST be rejected even though Rust Ord says 5 < 2!
        assert_err_kind(
            acc.m_mut()
                .extend_sorted(&[(ReversedOrdKey(5), 50), (ReversedOrdKey(2), 20)]),
            ErrorKind::UnsortedKeys,
        );
        assert_err_kind(
            acc.m_mut()
                .remove_sorted(&[ReversedOrdKey(3), ReversedOrdKey(1)]),
            ErrorKind::UnsortedKeys,
        );
        // Ascending wire order (2 then 5) MUST succeed!
        assert_eq!(
            acc.m_mut()
                .extend_sorted(&[(ReversedOrdKey(2), 20), (ReversedOrdKey(5), 50)])
                .unwrap(),
            2
        );
        assert_eq!(
            acc.m_mut()
                .remove_sorted(&[ReversedOrdKey(1), ReversedOrdKey(5)])
                .unwrap(),
            2
        );
        acc.commit().unwrap();
    }
    let view = UnreusableKeyMapAcc::load(&kbuf).unwrap();
    assert_eq!(view.m().len(), 2);
    assert_eq!(view.m().get(&ReversedOrdKey(2)), Some(20));
    assert_eq!(view.m().get(&ReversedOrdKey(3)), Some(30));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PanickingReadRemoved(u8);

impl Fixed for PanickingReadRemoved {
    const SIZE: u32 = 1;
    const __ENCODER_AUDITED: bool = true;
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self(bytes[0]))
    }
    fn encode_into(self, destination: &mut [u8]) {
        destination[0] = self.0;
    }
}

impl Schema for PanickingReadRemoved {
    const KIND: Kind = Kind::Fixed;
    const FIXED_SIZE: Option<u32> = Some(1);
    const MIN_SIZE: u32 = 1;
    const LAYOUT: &'static blubber::__private::Layout = <u8 as Schema>::LAYOUT;
    const WIRE_DESCRIPTOR: &'static blubber::identity::WireDescriptor =
        <u8 as Schema>::WIRE_DESCRIPTOR;
    const __LEN: usize = <u8 as Schema>::__LEN;
    const __HEADER: &'static [u32] = <u8 as Schema>::__HEADER;
    const __ENCODER_AUDITED: bool = true;
    const __MEASURE_REUSABLE: bool = true;
    type __Children = blubber::__private::Nil;
    type Read<'a> = Self;
    type Init<'a> = Self;
    type Mut<'a> = blubber::ScalarMut<'a, Self>;
    type Removed = Self;

    fn read<'a>(view: View<'a>) -> Result<Self::Read<'a>> {
        view.read_fixed()
    }
    fn measure(_input: &Self::Init<'_>) -> Result<u32> {
        Ok(1)
    }
    fn encode(input: &Self::Init<'_>, destination: &mut [u8]) {
        destination[0] = input.0;
    }
    fn project<'a>(proj: blubber::__private::Projection<'a, Self>) -> Self::Mut<'a> {
        blubber::ScalarMut::from_edit(proj)
    }
    fn read_removed(view: View<'_>) -> Result<Self::Removed> {
        if view.bytes()[0] == 0xAA {
            panic!("adversarial PanickingReadRemoved panic");
        }
        view.read_fixed()
    }
}

#[cfg(feature = "alloc")]
impl blubber::OwnedSchema for PanickingReadRemoved {
    type Owned = Self;
    fn measure_owned(_value: &Self::Owned) -> Result<u32> {
        Ok(1)
    }
    fn encode_owned(value: &Self::Owned, destination: &mut [u8]) {
        destination[0] = value.0;
    }
    fn decode_owned(view: View<'_>) -> Result<Self::Owned> {
        view.read_fixed()
    }
}

#[blubber::schema(account)]
struct PanickingRemoveMapAcc {
    m: Map<u16, PanickingReadRemoved>,
}

#[test]
fn adversarial_panicking_read_removed_preserves_bytes_and_remove_sorted_compaction_cleans_tail() {
    let mut base = [0u8; 128];
    {
        let mut store = SliceStore::new(&mut base);
        PanickingRemoveMapAcc::initialize(
            &mut store,
            PanickingRemoveMapAccInit {
                m: &[
                    (10, PanickingReadRemoved(1)),
                    (20, PanickingReadRemoved(0xAA)),
                    (30, PanickingReadRemoved(3)),
                    (40, PanickingReadRemoved(4)),
                ],
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }
    // 1. Panic inside `read_removed` during lazy `remove_sorted` preflight must happen BEFORE
    //    any mutation so all bytes remain intact (under `verify-on-load`, ingress already validated values).
    #[cfg(not(feature = "verify-on-load"))]
    {
        let mut buf = base;
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let mut acc = PanickingRemoveMapAcc::load_trusted_mut(&mut store).unwrap();
            let _ = acc.m_mut().remove_sorted(&[10, 20]);
        }));
        assert!(panicked.is_err());
        assert_eq!(buf, snap, "panic in read_removed must not mutate storage");
    }
    // 2. Exercise all 3 remove_sorted compaction branches (interior run copy, tail copy,
    //    and trailing-only zero-fill) and verify zeroed tail + untouched 0xa5 spare sentinel!
    for keys in [&[10u16, 30][..], &[30u16][..], &[40u16][..]] {
        let mut buf = base;
        let orig_used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        buf[orig_used..].fill(0xa5);
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = PanickingRemoveMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_eq!(acc.m_mut().remove_sorted(keys).unwrap(), keys.len());
            acc.commit().unwrap();
        }
        let new_used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        assert!(new_used < orig_used);
        assert!(
            buf[new_used..orig_used].iter().all(|&b| b == 0),
            "vacated tail must be zeroed for keys={keys:?}"
        );
        assert!(
            buf[orig_used..].iter().all(|&b| b == 0xa5),
            "spare bytes beyond orig_used must stay 0xa5 for keys={keys:?}"
        );
        let view = PanickingRemoveMapAcc::load(&buf).unwrap();
        assert_eq!(view.m().len(), 4 - keys.len());
    }
}

// =============================================================================
// Group B: Host corrupt-history invariants (ported from check-d21-corrupt-negative)
// =============================================================================

#[blubber::schema(account)]
struct CorruptHistoryAcc {
    a: List<Str>,
    b: Map<u16, u64>,
}

#[test]
#[cfg(not(feature = "verify-on-load"))]
fn host_corrupt_history_poisons_lazy_source_faults_without_writing() {
    let mut base = [0u8; 256];
    {
        let mut store = SliceStore::new(&mut base);
        CorruptHistoryAcc::initialize(
            &mut store,
            CorruptHistoryAccInit {
                a: &["alpha", "beta"],
                b: &[(10, 100), (20, 200), (30, 300)],
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }

    // 1. Corrupt variable-field directory word (out-of-bounds selected end) -> lazy list clear poisons without writing
    {
        let mut buf = base;
        // Byte 12..16 is the struct's 1 variable directory word (end of `a`). Set it beyond payload.
        buf[12..16].copy_from_slice(&999u32.to_le_bytes());
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        let mut acc = CorruptHistoryAcc::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(acc.a_mut().clear(), ErrorKind::InvalidBoundary);
        assert!(store.is_poisoned(), "lazy clear poison");
        assert_eq!(buf, snap);
    }

    // 2. Corrupt list count -> lazy splice poisons without writing
    {
        let mut buf = base;
        // `a` starts at 12 + 4 = 16; bytes 16..20 are `a`'s count.
        buf[16..20].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        let mut acc = CorruptHistoryAcc::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(acc.a_mut().remove(0), ErrorKind::Truncated);
        assert!(store.is_poisoned(), "lazy splice poison");
        assert_eq!(buf, snap);
    }

    // 3. Corrupt map keys (descending) -> lazy map edit poisons without writing
    {
        let mut buf = base;
        let a_end = u32::from_le_bytes(buf[12..16].try_into().unwrap()) as usize;
        let b_start = 16 + a_end;
        // Swap key 0 (10) and key 1 (20) inside `b` (entries start at b_start + 4, stride = 10).
        let k0 = b_start + 4;
        let k1 = k0 + 10;
        let key0 = [buf[k0], buf[k0 + 1]];
        let key1 = [buf[k1], buf[k1 + 1]];
        buf[k0..k0 + 2].copy_from_slice(&key1);
        buf[k1..k1 + 2].copy_from_slice(&key0);
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        let mut acc = CorruptHistoryAcc::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(
            acc.b_mut().extend_sorted(&[(15, 150)]),
            ErrorKind::UnsortedKeys,
        );
        assert!(store.is_poisoned(), "lazy map poison");
        assert_eq!(buf, snap);
    }
}

// =============================================================================
// Group B: v0.4.0 Differential Oracle Tests against `blubber-model`
// =============================================================================

#[blubber::schema(account)]
struct DiffV04Account {
    tag: u32,
    nonce: u64,
    label: Str,
    nums: List<u64>,
    book: Map<u16, u64>,
}

fn diff_model_schema() -> blubber_model::Schema {
    use blubber_model::{IntWidth, KeySchema, Schema as MSchema};
    MSchema::Struct(vec![
        MSchema::Unsigned(IntWidth::W4),
        MSchema::Unsigned(IntWidth::W8),
        MSchema::Str,
        MSchema::List(Box::new(MSchema::Unsigned(IntWidth::W8))),
        MSchema::Map(
            KeySchema::Unsigned(IntWidth::W2),
            Box::new(MSchema::Unsigned(IntWidth::W8)),
        ),
    ])
}

/// Deterministic xorshift64 PRNG (zero extra dev-deps).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next() as usize) % upper
        }
    }
}

#[test]
fn v040_differential_model_parity_across_all_new_apis() {
    use blubber_model::{Key, Model, PathSegment, V04Edit, V04Return, Value};
    use std::collections::BTreeMap;

    let mut init_book_map = BTreeMap::new();
    let mut init_book_vec = Vec::new();
    for i in 0..8u16 {
        let k = i * 5 + 2;
        let v = u64::from(k) * 100;
        init_book_map.insert(Key::Unsigned(u128::from(k)), Value::Unsigned(u128::from(v)));
        init_book_vec.push((k, v));
    }
    let init_nums = vec![10u64, 20, 30, 40, 50];

    let mut model = Model::new(
        diff_model_schema(),
        Value::Struct(vec![
            Value::Unsigned(7),
            Value::Unsigned(42),
            Value::Str("abcdef".into()),
            Value::List(
                init_nums
                    .iter()
                    .map(|&x| Value::Unsigned(u128::from(x)))
                    .collect(),
            ),
            Value::Map(init_book_map),
        ]),
    )
    .unwrap();

    let mut buf = [0u8; 4096];
    {
        let mut store = SliceStore::new(&mut buf);
        DiffV04Account::initialize(
            &mut store,
            DiffV04AccountInit {
                tag: 7,
                nonce: 42,
                label: "abcdef",
                nums: &init_nums,
                book: &init_book_vec,
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }

    let check_parity = |buf: &[u8], model: &Model, step: usize| {
        let used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        let expected_body = model.encode().unwrap();
        assert_eq!(
            &buf[12..used],
            expected_body.as_slice(),
            "wire mismatch at step {step}"
        );
        // Check `load_fixed_prefix` parity against `Model::fixed_prefix_bytes`!
        let expected_prefix = model.fixed_prefix_bytes().unwrap();
        assert_eq!(
            &buf[12..12 + expected_prefix.len()],
            expected_prefix.as_slice()
        );
        let prefix = DiffV04Account::load_fixed_prefix(&buf[..12 + expected_prefix.len()]).unwrap();
        assert_eq!(prefix.tag(), 7);
        assert_eq!(prefix.nonce(), 42);

        // Check `try_range` / `range` & partition_point parity on `book`!
        let view = DiffV04Account::load(buf).unwrap();
        let pivot = (step as u16 * 3) % 60;
        let tail_len = view.book().try_range(pivot..).unwrap().count();
        let prod_pp = view.book().len() - tail_len;
        let model_pp = model
            .map_partition_point(&[PathSegment::Field(4)], |k| match *k {
                Key::Unsigned(v) => v < u128::from(pivot),
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(prod_pp, model_pp, "partition_point mismatch at step {step}");

        let lo = (step as u16 * 2) % 40;
        let hi = lo + 15;
        let prod_range: Vec<(u16, u64)> = view.book().range(lo..=hi).collect();
        let model_range: Vec<(u16, u64)> = model
            .map_range(
                &[PathSegment::Field(4)],
                Bound::Included(&Key::Unsigned(u128::from(lo))),
                Bound::Included(&Key::Unsigned(u128::from(hi))),
            )
            .unwrap()
            .into_iter()
            .map(|(k, v)| match (k, v) {
                (Key::Unsigned(kk), Value::Unsigned(vv)) => (kk as u16, vv as u64),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(prod_range, model_range, "range mismatch at step {step}");
    };

    check_parity(&buf, &model, 0);

    let mut rng = Rng(0x00C0_FFEE_0400_2026);
    for step in 1..=120usize {
        let mut store = SliceStore::new(&mut buf);
        let mut acc = if step % 2 == 0 {
            DiffV04Account::load_mut(&mut store).unwrap()
        } else {
            DiffV04Account::load_trusted_mut(&mut store).unwrap()
        };

        let op = rng.range(10);
        match op {
            0 => {
                // MapMut::extend_sorted
                let mut batch: Vec<(u16, u64)> = (0..rng.range(6))
                    .map(|_| ((rng.next() % 50) as u16, rng.next() % 10_000))
                    .collect();
                batch.sort_by_key(|(k, _)| *k);
                batch.dedup_by_key(|(k, _)| *k);
                let prod_added = acc.book_mut().extend_sorted(&batch).unwrap();
                let model_batch = batch
                    .iter()
                    .map(|&(k, v)| (Key::Unsigned(u128::from(k)), Value::Unsigned(u128::from(v))))
                    .collect();
                let mret = model
                    .apply_v04(
                        &[PathSegment::Field(4)],
                        V04Edit::MapExtendSorted(model_batch),
                        4000,
                    )
                    .unwrap();
                assert_eq!(mret, V04Return::Count(prod_added));
            }
            1 => {
                // MapMut::remove_sorted
                let mut keys: Vec<u16> = (0..rng.range(6))
                    .map(|_| (rng.next() % 50) as u16)
                    .collect();
                keys.sort();
                keys.dedup();
                let prod_rem = acc.book_mut().remove_sorted(&keys).unwrap();
                let model_keys = keys.iter().map(|&k| Key::Unsigned(u128::from(k))).collect();
                let mret = model
                    .apply_v04(
                        &[PathSegment::Field(4)],
                        V04Edit::MapRemoveSorted(model_keys),
                        4000,
                    )
                    .unwrap();
                assert_eq!(mret, V04Return::Count(prod_rem));
            }
            2 => {
                // MapMut::pop_first_n
                let n = rng.range(4);
                let prod = acc.book_mut().pop_first_n(n).unwrap();
                let mret = model
                    .apply_v04(&[PathSegment::Field(4)], V04Edit::MapPopFirstN(n), 4000)
                    .unwrap();
                assert_eq!(mret, V04Return::Count(prod));
            }
            3 => {
                // MapMut::pop_last_n
                let n = rng.range(4);
                let prod = acc.book_mut().pop_last_n(n).unwrap();
                let mret = model
                    .apply_v04(&[PathSegment::Field(4)], V04Edit::MapPopLastN(n), 4000)
                    .unwrap();
                assert_eq!(mret, V04Return::Count(prod));
            }
            4 => {
                // ListMut::swap_remove (or push if empty)
                let len = acc.nums_mut().len();
                if len > 0 {
                    let idx = rng.range(len);
                    let prod = acc.nums_mut().swap_remove(idx).unwrap();
                    let mret = model
                        .apply_v04(&[PathSegment::Field(3)], V04Edit::ListSwapRemove(idx), 4000)
                        .unwrap();
                    assert_eq!(mret, V04Return::Removed(Value::Unsigned(u128::from(prod))));
                } else {
                    let v = rng.next() % 1000;
                    acc.nums_mut().push(v).unwrap();
                    model
                        .apply(
                            &[PathSegment::Field(3)],
                            blubber_model::Edit::ListInsert {
                                index: 0,
                                values: vec![Value::Unsigned(u128::from(v))],
                            },
                        )
                        .unwrap();
                }
            }
            5 => {
                // FixedListMut::swap + set
                let len = acc.nums_mut().len();
                if len >= 2 {
                    let a = rng.range(len);
                    let b = rng.range(len);
                    let v = rng.next() % 10_000;
                    {
                        let mut nums = acc.nums_mut();
                        let mut fm = nums.fixed_mut().unwrap();
                        fm.swap(a, b).unwrap();
                        fm.set(a, v).unwrap();
                    }
                    model
                        .apply_v04(&[PathSegment::Field(3)], V04Edit::ListFixedSwap(a, b), 4000)
                        .unwrap();
                    model
                        .apply_v04(
                            &[PathSegment::Field(3)],
                            V04Edit::ListFixedSet {
                                index: a,
                                value: Value::Unsigned(u128::from(v)),
                            },
                            4000,
                        )
                        .unwrap();
                }
            }
            6 => {
                // FixedListMut::copy_within
                let len = acc.nums_mut().len();
                if len >= 3 {
                    let start = rng.range(len);
                    let end = start + rng.range(len - start + 1);
                    let count = end - start;
                    let dest = rng.range(len - count + 1);
                    acc.nums_mut()
                        .fixed_mut()
                        .unwrap()
                        .copy_within(start..end, dest)
                        .unwrap();
                    model
                        .apply_v04(
                            &[PathSegment::Field(3)],
                            V04Edit::ListFixedCopyWithin { start, end, dest },
                            4000,
                        )
                        .unwrap();
                }
            }
            7 => {
                // FixedMapMut::set
                let key_opt = acc.book_mut().keys().next();
                if let Some(k) = key_opt {
                    let v = rng.next() % 10_000;
                    acc.book_mut().fixed_mut().unwrap().set(&k, v).unwrap();
                    model
                        .apply_v04(
                            &[PathSegment::Field(4)],
                            V04Edit::MapFixedSet {
                                key: Key::Unsigned(u128::from(k)),
                                value: Value::Unsigned(u128::from(v)),
                            },
                            4000,
                        )
                        .unwrap();
                }
            }
            8 => {
                // StrMut::as_str_mut in-place replacement
                let mut replacement = [b'a'; 6];
                for slot in &mut replacement {
                    *slot = b'a' + (rng.next() % 26) as u8;
                }
                let rep_str = core::str::from_utf8(&replacement).unwrap();
                {
                    let mut label = acc.label_mut();
                    let s = label.as_str_mut().unwrap();
                    // SAFETY: both are 6 ASCII bytes -> `as_bytes_mut` via copy? Keep `#![forbid(unsafe_code)]`!
                    // Mutate in place via `make_ascii_uppercase` / `make_ascii_lowercase` toggle.
                    if step % 2 == 0 {
                        s.make_ascii_uppercase();
                    } else {
                        s.make_ascii_lowercase();
                    }
                    let updated = s.to_owned();
                    model
                        .apply_v04(
                            &[PathSegment::Field(2)],
                            V04Edit::StrReplaceInPlace(updated),
                            4000,
                        )
                        .unwrap();
                }
                let _ = rep_str;
            }
            _ => {
                // Replenish list so it stays non-empty for swap/copy_within
                if acc.nums_mut().len() < 12 {
                    let v = rng.next() % 1000;
                    let idx = acc.nums_mut().len();
                    acc.nums_mut().push(v).unwrap();
                    model
                        .apply(
                            &[PathSegment::Field(3)],
                            blubber_model::Edit::ListInsert {
                                index: idx,
                                values: vec![Value::Unsigned(u128::from(v))],
                            },
                        )
                        .unwrap();
                }
            }
        }

        acc.commit().unwrap();
        check_parity(&buf, &model, step);
    }
}

/// Closes every real test gap surfaced by boundary mutation testing on `fixed_mut.rs`:
/// poison guards, exact `start_base` fault offsets, `is_empty`, boundary indices,
/// asymmetric OOB on `swap`/`copy_within`/`get_two_mut`, `!__MEASURE_REUSABLE`,
/// restricted `bool` map key binary search, and `Debug` impls.
#[test]
fn fixed_mut_boundary_mutation_killers() {
    #[blubber::schema(account)]
    struct OffsetFixedListAcc {
        pad: u32,
        flags: List<bool>,
    }
    #[blubber::schema(account)]
    struct OffsetFixedMapAcc {
        pad: u32,
        m: Map<bool, bool>,
    }
    #[blubber::schema(account)]
    struct U16BoolMapAcc {
        pad: u32,
        m: Map<u16, bool>,
    }

    // 1. FixedListMut: empty is_empty, non-empty is_empty, get_mut/set/swap/copy_within boundaries, Debug
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            OffsetFixedListAcc::initialize(
                &mut store,
                OffsetFixedListAccInit { pad: 7, flags: &[] },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = OffsetFixedListAcc::load_mut(&mut store).unwrap();
        let mut list = acc.flags_mut();
        let fm = list.fixed_mut().unwrap();
        assert!(fm.is_empty());
        assert_eq!(fm.len(), 0);
        assert!(format!("{fm:?}").contains("FixedListMut"));
    }
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            OffsetFixedListAcc::initialize(
                &mut store,
                OffsetFixedListAccInit {
                    pad: 7,
                    flags: &[true, false, true],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        #[cfg(not(feature = "verify-on-load"))]
        {
            // Corrupt element 1 (account offset = 12 envelope + 4 pad + 4 list count + 1 = 21)
            buf[21] = 2;
            let mut store = SliceStore::new(&mut buf);
            let mut acc = OffsetFixedListAcc::load_trusted_mut(&mut store).unwrap();
            let mut list = acc.flags_mut();
            let mut fm = list.fixed_mut().unwrap();
            assert!(!fm.is_empty());
            assert_eq!(fm.try_get(1), Err(Error::new(ErrorKind::InvalidBool, 21)));
            // Boundary get_mut: last index ok, len -> None, len+1 -> None
            assert!(fm.get_mut(2).unwrap().is_some());
            assert!(fm.get_mut(3).unwrap().is_none());
            assert!(fm.get_mut(4).unwrap().is_none());
            // Boundary set: last index ok, len -> IndexOutOfBounds, len+1 -> IndexOutOfBounds
            fm.set(2, false).unwrap();
            assert_eq!(fm.try_get(2).unwrap(), Some(false));
            assert_err_kind(fm.set(3, true), ErrorKind::IndexOutOfBounds);
            assert_err_kind(fm.set(4, true), ErrorKind::IndexOutOfBounds);
            // Asymmetric OOB swap + valid non-zero swap
            assert_err_kind(fm.swap(3, 0), ErrorKind::IndexOutOfBounds);
            assert_err_kind(fm.swap(0, 3), ErrorKind::IndexOutOfBounds);
            fm.set(1, true).unwrap();
            fm.swap(1, 2).unwrap();
            assert_eq!(fm.try_get(1).unwrap(), Some(false));
            assert_eq!(fm.try_get(2).unwrap(), Some(true));
            // copy_within inverted range, end > len, dest + count > len
            assert_err_kind(
                fm.copy_within(core::ops::Range { start: 2, end: 1 }, 0),
                ErrorKind::IndexOutOfBounds,
            );
            assert_err_kind(fm.copy_within(0..4, 0), ErrorKind::IndexOutOfBounds);
            assert_err_kind(fm.copy_within(0..2, 2), ErrorKind::IndexOutOfBounds);
        }
    }

    // 2. FixedListMut::set with !__MEASURE_REUSABLE + poisoned FixedListMut checks
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnreusableAcc::initialize(&mut store, UnreusableAccInit { list: &[1, 2] })
                .unwrap()
                .commit()
                .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = UnreusableAcc::load_mut(&mut store).unwrap();
        let mut list = acc.list_mut();
        let mut fm = list.fixed_mut().unwrap();
        assert_err_kind(fm.set(0, 0xFE), ErrorKind::InvalidBoundary);
        fm.set(0, 9).unwrap();
        assert_eq!(fm.try_get(0).unwrap(), Some(9));
    }
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnauditedListAcc::initialize(
                &mut store,
                UnauditedListAccInit {
                    items: &[UnauditedPanic(1), UnauditedPanic(2)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = UnauditedListAcc::load_trusted_mut(&mut store).unwrap();
        let mut list = acc.items_mut();
        let mut fm = list.fixed_mut().unwrap();
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = fm.set(0, UnauditedPanic(0xFF));
        }));
        assert_err_kind(fm.try_get(0), ErrorKind::Poisoned);
        assert_err_kind(fm.get_mut(0).map(|_| ()), ErrorKind::Poisoned);
        assert_err_kind(fm.get_two_mut(0, 1).map(|_| ()), ErrorKind::Poisoned);
        assert_err_kind(fm.set(0, UnauditedPanic(3)), ErrorKind::Poisoned);
        assert_err_kind(fm.swap(0, 1), ErrorKind::Poisoned);
        assert_err_kind(fm.copy_within(0..1, 1), ErrorKind::Poisoned);
    }

    // 3. FixedMapMut: empty/non-empty is_empty, Debug, restricted bool key search (lo < hi),
    //    exact start_base fault offset, asymmetric get_two_mut OOB, !__MEASURE_REUSABLE, poison checks
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            OffsetFixedMapAcc::initialize(&mut store, OffsetFixedMapAccInit { pad: 9, m: &[] })
                .unwrap()
                .commit()
                .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = OffsetFixedMapAcc::load_mut(&mut store).unwrap();
        let mut map = acc.m_mut();
        let fm = map.fixed_mut().unwrap();
        assert!(fm.is_empty());
        assert_eq!(fm.search(&false).unwrap(), None);
        assert!(format!("{fm:?}").contains("FixedMapMut"));
    }
    {
        // Restricted bool key map with single entry (false, true): search(&true) hits lo == hi == 1
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            OffsetFixedMapAcc::initialize(
                &mut store,
                OffsetFixedMapAccInit {
                    pad: 9,
                    m: &[(false, true)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = OffsetFixedMapAcc::load_mut(&mut store).unwrap();
        let mut map = acc.m_mut();
        let fm = map.fixed_mut().unwrap();
        assert!(!fm.is_empty());
        assert_eq!(fm.search(&false).unwrap(), Some(0));
        assert_eq!(fm.search(&true).unwrap(), None);
    }
    #[cfg(not(feature = "verify-on-load"))]
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            U16BoolMapAcc::initialize(
                &mut store,
                U16BoolMapAccInit {
                    pad: 9,
                    m: &[(10, true), (20, false), (30, true), (40, false)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Slot offsets: 12 envelope + 4 pad + 4 count = 20; stride = 3 (u16 BE + bool).
        // Slot 1 value @ 25, Slot 2 value @ 28, Slot 3 value @ 31.
        buf[25] = 2;
        buf[28] = 2;
        buf[31] = 2;
        let mut store = SliceStore::new(&mut buf);
        let mut acc = U16BoolMapAcc::load_trusted_mut(&mut store).unwrap();
        let mut map = acc.m_mut();
        let mut fm = map.fixed_mut().unwrap();
        assert_eq!(fm.value_at(1), Err(Error::new(ErrorKind::InvalidBool, 25)));
        assert!(fm.get_two_mut(4, 0).unwrap().is_none());
        assert!(fm.get_two_mut(0, 4).unwrap().is_none());
        assert!(fm.value_at_mut(4).unwrap().is_none());
        assert!(fm.value_at_mut(0).unwrap().is_some());
        // get_two_mut(2, 3): verifies exact slot byte slicing & exact rebased fault offsets
        // (kills fixed_mut.rs:513 first_idx*stride+key_len and :524 split_at+key_len).
        let (a, b) = fm.get_two_mut(2, 3).unwrap().unwrap();
        assert_eq!(a.try_get(), Err(Error::new(ErrorKind::InvalidBool, 28)));
        assert_eq!(b.try_get(), Err(Error::new(ErrorKind::InvalidBool, 31)));
    }
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnreusableMapAcc::initialize(
                &mut store,
                UnreusableMapAccInit {
                    m: &[(1, 10), (2, 20)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = UnreusableMapAcc::load_mut(&mut store).unwrap();
        let mut map = acc.m_mut();
        let mut fm = map.fixed_mut().unwrap();
        assert_err_kind(fm.set(&1, 0xFE), ErrorKind::InvalidBoundary);
        assert!(fm.set(&1, 55).unwrap());
        assert_eq!(fm.try_get(&1).unwrap(), Some(55));
    }
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            UnauditedMapAcc::initialize(
                &mut store,
                UnauditedMapAccInit {
                    m: &[(1, UnauditedPanic(1)), (2, UnauditedPanic(2))],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = UnauditedMapAcc::load_trusted_mut(&mut store).unwrap();
        let mut map = acc.m_mut();
        let mut fm = map.fixed_mut().unwrap();
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = fm.set(&1, UnauditedPanic(0xFF));
        }));
        assert_err_kind(fm.search(&1), ErrorKind::Poisoned);
        assert_err_kind(fm.key_at(0), ErrorKind::Poisoned);
        assert_err_kind(fm.value_at(0), ErrorKind::Poisoned);
        assert_err_kind(fm.value_at_mut(0).map(|_| ()), ErrorKind::Poisoned);
        assert_err_kind(fm.try_get(&1), ErrorKind::Poisoned);
        assert_err_kind(fm.get_mut(&1).map(|_| ()), ErrorKind::Poisoned);
        assert_err_kind(fm.get_two_mut(0, 1).map(|_| ()), ErrorKind::Poisoned);
        assert_err_kind(fm.set(&1, UnauditedPanic(3)), ErrorKind::Poisoned);
    }
}

// =============================================================================
// v0.4.1 regressions: FixedMapMut lazy order checks & non-tail MapMut sorted
// =============================================================================

#[test]
#[cfg(not(feature = "verify-on-load"))]
fn fixed_map_mut_lazy_detects_local_inversion_and_duplicates_and_poisons() {
    let cases: &[(&str, [u8; 3], u8, ErrorKind)] = &[
        ("probe_right_inv", [5, 20, 10], 30, ErrorKind::UnsortedKeys),
        ("probe_left_inv", [10, 5, 20], 1, ErrorKind::UnsortedKeys),
        ("match_left_dup", [10, 10, 20], 10, ErrorKind::DuplicateKey),
        ("match_right_dup", [5, 10, 10], 10, ErrorKind::DuplicateKey),
        ("match_left_inv", [20, 10, 30], 10, ErrorKind::UnsortedKeys),
        ("match_right_inv", [5, 20, 10], 20, ErrorKind::UnsortedKeys),
    ];

    for &(label, corrupt_keys, query, expected) in cases {
        let mut base = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut base);
            SmallTailMap::initialize(
                &mut store,
                SmallTailMapInit {
                    m: &[(1, 10), (2, 20), (3, 30)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        base[16] = corrupt_keys[0];
        base[18] = corrupt_keys[1];
        base[20] = corrupt_keys[2];

        // search (&self) detects corruption without panicking
        {
            let mut buf = base;
            let mut store = SliceStore::new(&mut buf);
            let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
            let mut map = acc.m_mut();
            let fm = map.fixed_mut().unwrap();
            assert_err_kind(fm.search(&query), expected);
            assert_err_kind(fm.try_get(&query), expected);
        }

        // get_mut (&mut self) detects corruption and sets sticky poison
        {
            let mut buf = base;
            let snap = buf;
            let mut store = SliceStore::new(&mut buf);
            {
                let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
                let mut map = acc.m_mut();
                let mut fm = map.fixed_mut().unwrap();
                assert_err_kind(fm.get_mut(&query).map(|_| ()), expected);
                assert_err_kind(fm.search(&query), ErrorKind::Poisoned);
            }
            assert!(store.is_poisoned(), "get_mut({label}) must poison");
            assert_eq!(buf, snap, "get_mut({label}) must not mutate bytes");
        }

        // set (&mut self) detects corruption, sets sticky poison, mutates zero bytes
        {
            let mut buf = base;
            let snap = buf;
            let mut store = SliceStore::new(&mut buf);
            {
                let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
                let mut map = acc.m_mut();
                let mut fm = map.fixed_mut().unwrap();
                assert_err_kind(fm.set(&query, 99), expected);
                assert_err_kind(fm.set(&query, 99), ErrorKind::Poisoned);
            }
            assert!(store.is_poisoned(), "set({label}) must poison");
            assert_eq!(buf, snap, "set({label}) must not mutate bytes");
        }
    }

    // Variable-length cases: 2-element, 4-element endpoint inversion, and 6-element tail inversion.
    let var_cases: &[(&str, &[u8], &[u8], ErrorKind)] = &[
        ("len2_inv", &[10, 5], &[10, 20], ErrorKind::UnsortedKeys),
        ("len2_dup", &[5, 5], &[10, 20], ErrorKind::DuplicateKey),
        (
            "len4_endpoint_inv",
            &[100, 10, 20, 30],
            &[20],
            ErrorKind::UnsortedKeys,
        ),
        (
            "len6_tail_inv",
            &[1, 2, 3, 4, 6, 5],
            &[99],
            ErrorKind::UnsortedKeys,
        ),
    ];

    for &(label, corrupt_keys, queries, expected) in var_cases {
        let init_entries: Vec<(u8, u8)> = (0..corrupt_keys.len())
            .map(|i| ((i + 1) as u8, ((i + 1) * 10) as u8))
            .collect();
        let mut base = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut base);
            SmallTailMap::initialize(&mut store, SmallTailMapInit { m: &init_entries })
                .unwrap()
                .commit()
                .unwrap();
        }
        for (i, &k) in corrupt_keys.iter().enumerate() {
            base[16 + i * 2] = k;
        }
        for &query in queries {
            // search (&self)
            {
                let mut buf = base;
                let mut store = SliceStore::new(&mut buf);
                let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
                let mut map = acc.m_mut();
                let fm = map.fixed_mut().unwrap();
                assert_err_kind(fm.search(&query), expected);
                assert_err_kind(fm.try_get(&query), expected);
            }
            // get_mut (&mut self)
            {
                let mut buf = base;
                let snap = buf;
                let mut store = SliceStore::new(&mut buf);
                {
                    let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
                    let mut map = acc.m_mut();
                    let mut fm = map.fixed_mut().unwrap();
                    assert_err_kind(fm.get_mut(&query).map(|_| ()), expected);
                    assert_err_kind(fm.search(&query), ErrorKind::Poisoned);
                }
                assert!(
                    store.is_poisoned(),
                    "get_mut({label}, q={query}) must poison"
                );
                assert_eq!(
                    buf, snap,
                    "get_mut({label}, q={query}) must not mutate bytes"
                );
            }
            // set (&mut self)
            {
                let mut buf = base;
                let snap = buf;
                let mut store = SliceStore::new(&mut buf);
                {
                    let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
                    let mut map = acc.m_mut();
                    let mut fm = map.fixed_mut().unwrap();
                    assert_err_kind(fm.set(&query, 99), expected);
                    assert_err_kind(fm.set(&query, 99), ErrorKind::Poisoned);
                }
                assert!(store.is_poisoned(), "set({label}, q={query}) must poison");
                assert_eq!(buf, snap, "set({label}, q={query}) must not mutate bytes");
            }
        }
    }

    // 1-element lazy map misses must succeed without underflowing `count - 2`.
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            SmallTailMap::initialize(&mut store, SmallTailMapInit { m: &[(10, 100)] })
                .unwrap()
                .commit()
                .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = SmallTailMap::load_trusted_mut(&mut store).unwrap();
        let mut map = acc.m_mut();
        let fm = map.fixed_mut().unwrap();
        assert_eq!(fm.search(&99).unwrap(), None);
        assert_eq!(fm.search(&5).unwrap(), None);
        assert_eq!(fm.search(&10).unwrap(), Some(0));
    }

    // 1-element lazy restricted-key map must validate stored key domain via `K::decode_key`.
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            BoolKeyMapAcc::initialize(&mut store, BoolKeyMapAccInit { m: &[(false, 7)] })
                .unwrap()
                .commit()
                .unwrap();
        }
        buf[16] = 2; // invalid bool key at slot 0
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = BoolKeyMapAcc::load_trusted_mut(&mut store).unwrap();
            let mut map = acc.m_mut();
            let mut fm = map.fixed_mut().unwrap();
            assert_err_kind(fm.search(&false), ErrorKind::InvalidBool);
            assert_err_kind(fm.get_mut(&false).map(|_| ()), ErrorKind::InvalidBool);
        }
        assert!(store.is_poisoned());
        assert_eq!(buf, snap);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RestrictedByteKey(u8);

impl Fixed for RestrictedByteKey {
    const SIZE: u32 = 1;
    fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes[0] == 0xFF {
            return Err(Error::new(ErrorKind::InvalidTag, 0));
        }
        Ok(Self(bytes[0]))
    }
    fn encode_into(self, destination: &mut [u8]) {
        destination[0] = self.0;
    }
}

impl MapKey for RestrictedByteKey {
    const KEY_LAYOUT: blubber_core::KeyLayout = <u8 as MapKey>::KEY_LAYOUT;
    const KEY_DESCRIPTOR: Option<blubber::identity::WireKey> = <u8 as MapKey>::KEY_DESCRIPTOR;
    type KeyBytes = [u8; 1];
    fn encode_key(self) -> [u8; 1] {
        [self.0]
    }
    fn decode_key(bytes: &[u8]) -> Result<Self> {
        <Self as Fixed>::decode(bytes)
    }
}

#[blubber::schema(account)]
struct RestrictedKeyVarMapAcc {
    m: Map<RestrictedByteKey, Str>,
}

#[test]
#[cfg(not(feature = "verify-on-load"))]
fn non_tail_map_sorted_empty_bad_caller_key_and_local_disorder() {
    // 1. Bad custom caller key in extend_sorted MUST NOT poison a healthy lazy store.
    {
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            RestrictedKeyVarMapAcc::initialize(
                &mut store,
                RestrictedKeyVarMapAccInit {
                    m: &[(RestrictedByteKey(1), "one"), (RestrictedByteKey(2), "two")],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = RestrictedKeyVarMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.m_mut()
                    .extend_sorted(&[(RestrictedByteKey(0xFF), "bad")]),
                ErrorKind::InvalidTag,
            );
        }
        assert!(
            !store.is_poisoned(),
            "bad caller key in extend_sorted must NOT poison healthy lazy store"
        );
        {
            let mut acc = RestrictedKeyVarMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_eq!(
                acc.m_mut()
                    .extend_sorted(&[(RestrictedByteKey(3), "three")])
                    .unwrap(),
                1
            );
            acc.commit().unwrap();
        }
        let view = RestrictedKeyVarMapAcc::load(&buf).unwrap();
        assert_eq!(view.m().get(&RestrictedByteKey(3)), Some("three"));
    }

    // 2. Empty batch on non-tail / variable-value maps checks corrupt header and
    //    poisons lazy store (instead of silently returning Ok(0)).
    {
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            VarMapAcc::initialize(
                &mut store,
                VarMapAccInit {
                    m: &[(1, "a"), (2, "b")],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Corrupt map entry count at bytes 12..16 -> Truncated/ArithmeticOverflow.
        buf[12..16].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());

        for is_extend in [true, false] {
            let mut b = buf;
            let snap = b;
            let mut store = SliceStore::new(&mut b);
            let mut acc = VarMapAcc::load_trusted_mut(&mut store).unwrap();
            let res = if is_extend {
                acc.m_mut().extend_sorted(&[])
            } else {
                acc.m_mut().remove_sorted(&[])
            };
            assert!(res.is_err(), "empty batch must fail on corrupt map header");
            assert!(store.is_poisoned(), "empty batch must poison lazy store");
            assert_eq!(b, snap);
        }
    }

    // 3. Local disorder in lazy non-tail fixed map (endpoint, probe-path, matched
    //    duplicate) MUST reject, poison lazy store, and leave bytes untouched.
    let cases: &[(&str, [u16; 4], u16, ErrorKind)] = &[
        (
            "endpoint_inv",
            [40, 20, 30, 10],
            50,
            ErrorKind::UnsortedKeys,
        ),
        ("match_dup", [10, 20, 20, 40], 20, ErrorKind::DuplicateKey),
        ("match_inv", [10, 30, 20, 40], 20, ErrorKind::UnsortedKeys),
    ];
    for &(label, corrupt_keys, query, expected) in cases {
        let mut base = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut base);
            NonTailFixedMapAcc::initialize(
                &mut store,
                NonTailFixedMapAccInit {
                    m: &[(10, true), (20, false), (30, true), (40, false)],
                    tail: "keep",
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Envelope(12) + 1 var dir word(4) + count(4) = 20; entries are 3 bytes (u16 BE + bool).
        for (i, &k) in corrupt_keys.iter().enumerate() {
            let off = 20 + i * 3;
            base[off..off + 2].copy_from_slice(&k.to_be_bytes());
        }
        // extend_sorted
        {
            let mut b = base;
            let snap = b;
            let mut store = SliceStore::new(&mut b);
            let mut acc = NonTailFixedMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().extend_sorted(&[(query, true)]), expected);
            assert!(
                store.is_poisoned(),
                "non-tail extend_sorted({label}) must poison"
            );
            assert_eq!(b, snap);
        }
        // remove_sorted
        {
            let mut b = base;
            let snap = b;
            let mut store = SliceStore::new(&mut b);
            let mut acc = NonTailFixedMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_sorted(&[query]), expected);
            assert!(
                store.is_poisoned(),
                "non-tail remove_sorted({label}) must poison"
            );
            assert_eq!(b, snap);
        }
    }
}

// =============================================================================
// Deep Pass #1 regressions: Rust core lazy order, atomicity & layout guards
// =============================================================================

#[blubber::schema(account)]
struct VarMapU64Acc {
    m: Map<u64, Str>,
}

#[blubber::schema(account)]
struct WideTailMapAcc {
    m: Map<u64, [u8; 64]>,
}

#[blubber::schema(account)]
struct ByteListAcc {
    bytes: List<u8>,
}

#[blubber::schema(account)]
struct BoolListAcc {
    flags: List<bool>,
}

#[test]
#[cfg(not(feature = "verify-on-load"))]
fn map_sorted_fallback_lazy_probe_path_and_multi_entry_atomicity() {
    // Repro A: 80-entry lazy VarMapU64Acc (Map<u64, Str>) & NonTailFixedMapAcc
    // (Map<u16, bool> + tail: Str) with swapped indices 50 & 51, querying 515.
    {
        // A1: VarMapU64Acc
        let init_pairs: Vec<(u64, &str)> = (0..80u64).map(|i| (i * 10, "ok")).collect();
        let mut base = vec![0u8; 4096];
        {
            let mut store = SliceStore::new(&mut base);
            VarMapU64Acc::initialize(&mut store, VarMapU64AccInit { m: &init_pairs })
                .unwrap()
                .commit()
                .unwrap();
        }
        // Envelope(12) + count(4) = 16; directory stride = 8 (key) + 4 (end) = 12.
        let off50 = 16 + 50 * 12;
        let off51 = 16 + 51 * 12;
        let mut k50 = [0u8; 8];
        let mut k51 = [0u8; 8];
        k50.copy_from_slice(&base[off50..off50 + 8]);
        k51.copy_from_slice(&base[off51..off51 + 8]);
        base[off50..off50 + 8].copy_from_slice(&k51);
        base[off51..off51 + 8].copy_from_slice(&k50);

        for is_extend in [true, false] {
            let mut buf = base.clone();
            let snap = buf.clone();
            let mut store = SliceStore::new(&mut buf);
            let mut acc = VarMapU64Acc::load_trusted_mut(&mut store).unwrap();
            let res = if is_extend {
                acc.m_mut().extend_sorted(&[(515, "new")])
            } else {
                acc.m_mut().remove_sorted(&[515])
            };
            assert_err_kind(res, ErrorKind::UnsortedKeys);
            assert!(store.is_poisoned(), "VarMapU64Acc Repro A must poison");
            assert_eq!(buf, snap);
        }

        // A2: NonTailFixedMapAcc
        let init_pairs: Vec<(u16, bool)> = (0..80u16).map(|i| (i * 10, i % 2 == 0)).collect();
        let mut base = vec![0u8; 1024];
        {
            let mut store = SliceStore::new(&mut base);
            NonTailFixedMapAcc::initialize(
                &mut store,
                NonTailFixedMapAccInit {
                    m: &init_pairs,
                    tail: "keep",
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Envelope(12) + var dir word(4) + count(4) = 20; stride = 2 + 1 = 3.
        let off50 = 20 + 50 * 3;
        let off51 = 20 + 51 * 3;
        let k50 = [base[off50], base[off50 + 1]];
        let k51 = [base[off51], base[off51 + 1]];
        base[off50..off50 + 2].copy_from_slice(&k51);
        base[off51..off51 + 2].copy_from_slice(&k50);

        for is_extend in [true, false] {
            let mut buf = base.clone();
            let snap = buf.clone();
            let mut store = SliceStore::new(&mut buf);
            let mut acc = NonTailFixedMapAcc::load_trusted_mut(&mut store).unwrap();
            let res = if is_extend {
                acc.m_mut().extend_sorted(&[(515, true)])
            } else {
                acc.m_mut().remove_sorted(&[515])
            };
            assert_err_kind(res, ErrorKind::UnsortedKeys);
            assert!(
                store.is_poisoned(),
                "NonTailFixedMapAcc Repro A must poison"
            );
            assert_eq!(buf, snap);
        }
    }

    // Repro B: 9-entry lazy NonTailFixedMapAcc & VarMapU64Acc with
    // [(0, ok), ..., (60, CORRUPT), (50, ok), (70, ok), (80, ok)], calling remove_sorted(&[0, 60]).
    {
        // B1: NonTailFixedMapAcc
        let init_pairs: Vec<(u16, bool)> = (0..9u16).map(|i| (i * 10, true)).collect();
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            NonTailFixedMapAcc::initialize(
                &mut store,
                NonTailFixedMapAccInit {
                    m: &init_pairs,
                    tail: "keep",
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Swap keys at indices 5 (50) and 6 (60), and corrupt index 5's bool value to 2.
        let off5 = 20 + 5 * 3;
        let off6 = 20 + 6 * 3;
        buf[off5..off5 + 2].copy_from_slice(&60u16.to_be_bytes());
        buf[off5 + 2] = 2;
        buf[off6..off6 + 2].copy_from_slice(&50u16.to_be_bytes());
        let snap = buf;
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = NonTailFixedMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_sorted(&[0, 60]), ErrorKind::UnsortedKeys);
            assert!(
                store.is_poisoned(),
                "NonTailFixedMapAcc Repro B must poison"
            );
        }
        assert_eq!(buf, snap, "NonTailFixedMapAcc Repro B must fail atomically");

        // B2: VarMapU64Acc
        let init_pairs: Vec<(u64, &str)> = (0..9u64)
            .map(|i| (i * 10, if i == 5 { "ab" } else { "ok" }))
            .collect();
        let mut buf = [0u8; 512];
        {
            let mut store = SliceStore::new(&mut buf);
            VarMapU64Acc::initialize(&mut store, VarMapU64AccInit { m: &init_pairs })
                .unwrap()
                .commit()
                .unwrap();
        }
        let off5 = 16 + 5 * 12;
        let off6 = 16 + 6 * 12;
        buf[off5..off5 + 8].copy_from_slice(&60u64.to_be_bytes());
        buf[off6..off6 + 8].copy_from_slice(&50u64.to_be_bytes());
        let ab_pos = buf.windows(2).position(|w| w == b"ab").unwrap();
        buf[ab_pos] = 0xFF;
        buf[ab_pos + 1] = 0xFE;
        let snap = buf;
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = VarMapU64Acc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_sorted(&[0, 60]), ErrorKind::UnsortedKeys);
            assert!(store.is_poisoned(), "VarMapU64Acc Repro B must poison");
        }
        assert_eq!(buf, snap, "VarMapU64Acc Repro B must fail atomically");
    }

    // Repro C: 8-entry lazy NonTailFixedMapAcc & VarMapU64Acc with
    // [(0, ok), (10, ok), (20, ok), (40, CORRUPT), (30, ok), (50, ok), (60, ok), (70, ok)],
    // calling extend_sorted(&[(5, ok), (40, ok)]).
    {
        // C1: NonTailFixedMapAcc
        let init_pairs: Vec<(u16, bool)> = (0..8u16).map(|i| (i * 10, true)).collect();
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            NonTailFixedMapAcc::initialize(
                &mut store,
                NonTailFixedMapAccInit {
                    m: &init_pairs,
                    tail: "keep",
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let off3 = 20 + 3 * 3;
        let off4 = 20 + 4 * 3;
        buf[off3..off3 + 2].copy_from_slice(&40u16.to_be_bytes());
        buf[off3 + 2] = 2;
        buf[off4..off4 + 2].copy_from_slice(&30u16.to_be_bytes());
        let snap = buf;
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = NonTailFixedMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.m_mut().extend_sorted(&[(5, true), (40, false)]),
                ErrorKind::UnsortedKeys,
            );
            assert!(
                store.is_poisoned(),
                "NonTailFixedMapAcc Repro C must poison"
            );
        }
        assert_eq!(buf, snap, "NonTailFixedMapAcc Repro C must fail atomically");

        // C2: VarMapU64Acc
        let init_pairs: Vec<(u64, &str)> = (0..8u64)
            .map(|i| (i * 10, if i == 3 { "ab" } else { "ok" }))
            .collect();
        let mut buf = [0u8; 512];
        {
            let mut store = SliceStore::new(&mut buf);
            VarMapU64Acc::initialize(&mut store, VarMapU64AccInit { m: &init_pairs })
                .unwrap()
                .commit()
                .unwrap();
        }
        let off3 = 16 + 3 * 12;
        let off4 = 16 + 4 * 12;
        buf[off3..off3 + 8].copy_from_slice(&40u64.to_be_bytes());
        buf[off4..off4 + 8].copy_from_slice(&30u64.to_be_bytes());
        let ab_pos = buf.windows(2).position(|w| w == b"ab").unwrap();
        buf[ab_pos] = 0xFF;
        buf[ab_pos + 1] = 0xFE;
        let snap = buf;
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = VarMapU64Acc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.m_mut().extend_sorted(&[(5, "ok"), (40, "ok")]),
                ErrorKind::UnsortedKeys,
            );
            assert!(store.is_poisoned(), "VarMapU64Acc Repro C must poison");
        }
        assert_eq!(buf, snap, "VarMapU64Acc Repro C must fail atomically");
    }
}

#[test]
#[cfg(not(feature = "verify-on-load"))]
fn fixed_tail_map_upsert_lazy_checks_interior_neighbors_and_last_endpoint() {
    let cases: &[(&str, &[u64], u64, ErrorKind)] = &[
        (
            "endpoint_inv_last",
            &[50, 10, 20],
            20,
            ErrorKind::UnsortedKeys,
        ),
        (
            "match_left_dup",
            &[5, 20, 20, 40, 50],
            20,
            ErrorKind::DuplicateKey,
        ),
        (
            "match_right_dup",
            &[5, 10, 20, 20, 50],
            20,
            ErrorKind::DuplicateKey,
        ),
        (
            "match_left_inv",
            &[5, 30, 20, 40, 50],
            20,
            ErrorKind::UnsortedKeys,
        ),
        (
            "match_right_inv",
            &[5, 10, 20, 15, 50],
            20,
            ErrorKind::UnsortedKeys,
        ),
    ];

    for &(label, corrupt_keys, query, expected) in cases {
        let init_entries: Vec<(u64, u64)> = (0..corrupt_keys.len())
            .map(|i| (((i + 1) * 10) as u64, i as u64))
            .collect();
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            TailMapU64::initialize(
                &mut store,
                TailMapU64Init {
                    entries: &init_entries,
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Envelope(12) + count(4) = 16; stride = 16 (u64 BE key + u64 LE val).
        for (i, &k) in corrupt_keys.iter().enumerate() {
            let off = 16 + i * 16;
            buf[off..off + 8].copy_from_slice(&k.to_be_bytes());
        }
        let snap = buf;
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = TailMapU64::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.entries_mut().insert(query, 999), expected);
            assert!(
                store.is_poisoned(),
                "TailMapU64::insert({label}) must poison lazy store"
            );
        }
        assert_eq!(
            buf, snap,
            "TailMapU64::insert({label}) must not mutate bytes"
        );
    }
}

#[test]
#[cfg(not(feature = "verify-on-load"))]
fn map_mut_restricted_key_preflight_and_wide_fixed_tail_lazy_order() {
    // 1. RestrictedByteKey(0xFF) must fail preflight with InvalidTag without mutating or poisoning.
    {
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            RestrictedKeyVarMapAcc::initialize(
                &mut store,
                RestrictedKeyVarMapAccInit {
                    m: &[(RestrictedByteKey(1), "one"), (RestrictedByteKey(2), "two")],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let snap = buf;
        let bad = RestrictedByteKey(0xFF);
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = RestrictedKeyVarMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().insert(bad, "bad"), ErrorKind::InvalidTag);
            assert_err_kind(acc.m_mut().remove(&bad), ErrorKind::InvalidTag);
            let mut out = [0u8; 16];
            assert_err_kind(
                acc.m_mut().remove_into(&bad, &mut out),
                ErrorKind::InvalidTag,
            );
            assert_err_kind(acc.m_mut().entry(bad).map(|_| ()), ErrorKind::InvalidTag);
            assert_err_kind(acc.m_mut().get_mut(&bad).map(|_| ()), ErrorKind::InvalidTag);
            #[cfg(feature = "alloc")]
            {
                assert_err_kind(
                    acc.m_mut().insert_owned(bad, &"bad".to_string()),
                    ErrorKind::InvalidTag,
                );
                assert_err_kind(acc.m_mut().remove_owned(&bad), ErrorKind::InvalidTag);
            }
        }
        assert!(
            !store.is_poisoned(),
            "bad restricted caller key must NOT poison healthy lazy store"
        );
        assert_eq!(buf, snap);
    }

    // 2. Wide fixed-tail Map<u64, [u8; 64]> (`try_fixed_map`) must validate lazy key order
    //    before mutating storage.
    let wide_cases: &[(&str, [u64; 3], u64)] = &[
        ("endpoint_inv", [100, 10, 20], 30),
        ("probe_path_inv", [10, 30, 20], 40),
    ];
    for &(label, corrupt_keys, query) in wide_cases {
        let mut buf = [0u8; 512];
        {
            let mut store = SliceStore::new(&mut buf);
            WideTailMapAcc::initialize(
                &mut store,
                WideTailMapAccInit {
                    m: &[(10, [1u8; 64]), (20, [2u8; 64]), (30, [3u8; 64])],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Envelope(12) + count(4) = 16; stride = 8 + 64 = 72.
        for (i, &k) in corrupt_keys.iter().enumerate() {
            let off = 16 + i * 72;
            buf[off..off + 8].copy_from_slice(&k.to_be_bytes());
        }
        let snap = buf;
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = WideTailMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.m_mut().insert(query, [0u8; 64]),
                ErrorKind::UnsortedKeys,
            );
            assert!(
                store.is_poisoned(),
                "WideTailMapAcc::insert({label}) must poison lazy store"
            );
        }
        assert_eq!(
            buf, snap,
            "WideTailMapAcc::insert({label}) must not mutate bytes"
        );
    }
}

#[test]
fn list_ref_u8_try_as_slice_rejects_mismatched_element_layout() {
    let bytes = [2u8, 0, 0, 0, 0, 1];

    // Mismatched non-u8 1-byte layouts must return InvalidSchema.
    for layout in [
        *List::<bool>::LAYOUT,
        *List::<i8>::LAYOUT,
        *List::<[u8; 1]>::LAYOUT,
    ] {
        let list = View::new(&bytes, layout, 0)
            .unwrap()
            .read::<List<u8>>()
            .unwrap();
        assert_err_kind(list.try_as_slice(), ErrorKind::InvalidSchema);
    }

    // Matching u8 layout succeeds.
    let ok_list = View::new(&bytes, *List::<u8>::LAYOUT, 0)
        .unwrap()
        .read::<List<u8>>()
        .unwrap();
    assert_eq!(ok_list.try_as_slice(), Ok(&[0u8, 1][..]));

    // Flat derived layouts: List<u8> succeeds, List<bool> is rejected if reinterpreted as List<u8>.
    let mut u8_acc_buf = [0u8; 64];
    {
        let mut store = SliceStore::new(&mut u8_acc_buf);
        ByteListAcc::initialize(&mut store, ByteListAccInit { bytes: &[9, 8, 7] })
            .unwrap()
            .commit()
            .unwrap();
    }
    let u8_view = ByteListAcc::load(&u8_acc_buf).unwrap();
    assert_eq!(u8_view.bytes().try_as_slice(), Ok(&[9u8, 8, 7][..]));

    let mut bool_acc_buf = [0u8; 64];
    {
        let mut store = SliceStore::new(&mut bool_acc_buf);
        BoolListAcc::initialize(
            &mut store,
            BoolListAccInit {
                flags: &[false, true],
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }
    let flat_bool_list = View::new(
        &bool_acc_buf[12..18],
        blubber_core::Layout::Flat {
            checked: <BoolListAcc as blubber::RootSchema>::__layout()
                .field(0, true)
                .2,
        },
        12,
    )
    .unwrap()
    .read::<List<u8>>()
    .unwrap();
    assert_err_kind(flat_bool_list.try_as_slice(), ErrorKind::InvalidSchema);
}

#[test]
#[cfg(all(feature = "alloc", not(feature = "verify-on-load")))]
fn extend_sorted_single_entry_corrupt_interior_dir_does_not_grow_storage() {
    use blubber::VecStore;

    let mut base = Vec::new();
    let used = {
        let mut store = VecStore::new(&mut base);
        VarMapU64Acc::initialize(
            &mut store,
            VarMapU64AccInit {
                m: &[(10, "a"), (20, "b"), (30, "c")],
            },
        )
        .unwrap()
        .commit()
        .unwrap()
        .used_len as usize
    };
    base.truncate(used);
    // Layout: envelope(12) + count=3(4) + 3 * (key:8 + end:4 = 12) + payload "abc"(3) = 55 bytes.
    // Directory end[0] at 16+8=24..28 (=1), end[1] at 16+12+8=36..40 (=2), end[2] at 16+24+8=48..52 (=3).
    assert_eq!(u32::from_le_bytes(base[24..28].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(base[36..40].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(base[48..52].try_into().unwrap()), 3);
    // Corrupt interior end[1] = 999 while leaving end[0] and terminal end[2] valid.
    base[36..40].copy_from_slice(&999u32.to_le_bytes());

    for (label, batch) in [
        ("insert_miss", &[(25u64, "hello")][..]),
        ("grow_overwrite", &[(20u64, "longer_value")][..]),
    ] {
        let mut buf = base.clone();
        let before_len = buf.len();
        let snap = buf.clone();
        let mut store = VecStore::new(&mut buf);
        {
            let mut acc = VarMapU64Acc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().extend_sorted(batch), ErrorKind::InvalidBoundary);
        }
        assert!(
            store.is_poisoned(),
            "{label}: corrupt interior directory end must poison lazy store"
        );
        assert_eq!(
            store.storage_len(),
            before_len,
            "{label}: failed 1-entry extend_sorted must not grow storage_len"
        );
        assert_eq!(buf, snap, "{label}: bytes must remain untouched");
    }
}

#[test]
fn restricted_map_key_stored_invalid_byte_rejected_in_checked_and_lazy_ops() {
    let mut base = [0u8; 256];
    {
        let mut store = SliceStore::new(&mut base);
        RestrictedKeyVarMapAcc::initialize(
            &mut store,
            RestrictedKeyVarMapAccInit {
                m: &[
                    (RestrictedByteKey(1), "one"),
                    (RestrictedByteKey(2), "two"),
                    (RestrictedByteKey(3), "three"),
                ],
            },
        )
        .unwrap()
        .commit()
        .unwrap();
    }
    // Layout: envelope(12) + count(4) + 3 * (key:1 + end:4 = 5).
    assert_eq!(base[16], 1);
    assert_eq!(base[21], 2);
    assert_eq!(base[26], 3);
    // Corrupt stored key byte of slot 2 to 0xFF (still strictly ascending [1, 2, 0xFF] in raw bytes).
    base[26] = 0xFF;

    // 1. Checked mode (`load_mut`): extend_sorted & remove_sorted (len 0, 1, 2) reject InvalidTag.
    {
        let mut buf = base;
        let snap = buf;
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = RestrictedKeyVarMapAcc::load_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().extend_sorted(&[]), ErrorKind::InvalidTag);
            assert_err_kind(
                acc.m_mut().extend_sorted(&[(RestrictedByteKey(4), "four")]),
                ErrorKind::InvalidTag,
            );
            assert_err_kind(
                acc.m_mut().extend_sorted(&[
                    (RestrictedByteKey(4), "four"),
                    (RestrictedByteKey(5), "five"),
                ]),
                ErrorKind::InvalidTag,
            );
            assert_err_kind(acc.m_mut().remove_sorted(&[]), ErrorKind::InvalidTag);
            assert_err_kind(
                acc.m_mut().remove_sorted(&[RestrictedByteKey(1)]),
                ErrorKind::InvalidTag,
            );
            assert_err_kind(
                acc.m_mut()
                    .remove_sorted(&[RestrictedByteKey(1), RestrictedByteKey(2)]),
                ErrorKind::InvalidTag,
            );
            // Checked mode lookups/entry probing the 0xFF slot also reject InvalidTag.
            assert_err_kind(
                acc.m_mut().get_mut(&RestrictedByteKey(2)).map(|_| ()),
                ErrorKind::InvalidTag,
            );
            assert_err_kind(
                acc.m_mut().into_get_mut(&RestrictedByteKey(2)).map(|_| ()),
                ErrorKind::InvalidTag,
            );
            assert_err_kind(
                acc.m_mut().entry(RestrictedByteKey(2)).map(|_| ()),
                ErrorKind::InvalidTag,
            );
            assert_err_kind(
                acc.m_mut().into_entry(RestrictedByteKey(2)).map(|_| ()),
                ErrorKind::InvalidTag,
            );
        }
        assert_eq!(buf, snap);
    }

    // 2. Lazy mode (`load_trusted_mut`): get_mut, into_get_mut, entry, into_entry reject & poison.
    #[cfg(not(feature = "verify-on-load"))]
    for op in 0..4 {
        let mut buf = base;
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = RestrictedKeyVarMapAcc::load_trusted_mut(&mut store).unwrap();
            let err = match op {
                0 => acc.m_mut().get_mut(&RestrictedByteKey(2)).map(|_| ()),
                1 => acc.m_mut().into_get_mut(&RestrictedByteKey(2)).map(|_| ()),
                2 => acc.m_mut().entry(RestrictedByteKey(2)).map(|_| ()),
                _ => acc.m_mut().into_entry(RestrictedByteKey(2)).map(|_| ()),
            };
            assert_err_kind(err, ErrorKind::InvalidTag);
        }
        assert!(
            store.is_poisoned(),
            "lazy op {op} touching invalid stored RestrictedByteKey must poison"
        );
        assert_eq!(buf, snap);
    }
}

#[blubber::schema(account)]
struct BoolKeyMapAcc {
    m: Map<bool, u16>,
}

#[blubber::schema(account)]
struct U32KeyMapAcc {
    m: Map<u32, u64>,
}

#[test]
#[cfg(not(feature = "verify-on-load"))]
fn map_mut_remove_range_lazy_endpoint_boundary_and_duplicate_guards() {
    // Repro 4a: Map<bool, u16> with [false, 0x02] + remove_range(..) -> InvalidBool + poison.
    {
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            BoolKeyMapAcc::initialize(
                &mut store,
                BoolKeyMapAccInit {
                    m: &[(false, 10), (true, 20)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Envelope(12) + count(4) = 16; stride = 1 + 2 = 3; slot 1 key at 19.
        assert_eq!(buf[16], 0);
        assert_eq!(buf[19], 1);
        buf[19] = 0x02;
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = BoolKeyMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_range(..), ErrorKind::InvalidBool);
        }
        assert!(store.is_poisoned(), "Repro 4a must poison");
        assert_eq!(buf, snap, "Repro 4a must not mutate bytes");
    }

    // Repro 4b, 4c, boundary inversion, and duplicate keys on Map<u32, u64>.
    let make_u32_map = |corrupt_keys: &[u32]| {
        let init: Vec<(u32, u64)> = (0..corrupt_keys.len())
            .map(|i| (((i + 1) * 10) as u32, i as u64))
            .collect();
        let mut buf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut buf);
            U32KeyMapAcc::initialize(&mut store, U32KeyMapAccInit { m: &init })
                .unwrap()
                .commit()
                .unwrap();
        }
        // Envelope(12) + count(4) = 16; stride = 4 + 8 = 12.
        for (i, &k) in corrupt_keys.iter().enumerate() {
            let off = 16 + i * 12;
            buf[off..off + 4].copy_from_slice(&k.to_be_bytes());
        }
        buf
    };

    // Repro 4b: [10, 20, 30, 5] + remove_range(25..) -> UnsortedKeys + poison.
    {
        let mut buf = make_u32_map(&[10, 20, 30, 5]);
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = U32KeyMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_range(25..), ErrorKind::UnsortedKeys);
        }
        assert!(store.is_poisoned(), "Repro 4b must poison");
        assert_eq!(buf, snap, "Repro 4b must not mutate bytes");
    }

    // Repro 4c: [50, 20, 30, 40] + remove_range(..=25) -> UnsortedKeys + poison.
    {
        let mut buf = make_u32_map(&[50, 20, 30, 40]);
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = U32KeyMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_range(..=25), ErrorKind::UnsortedKeys);
        }
        assert!(store.is_poisoned(), "Repro 4c must poison");
        assert_eq!(buf, snap, "Repro 4c must not mutate bytes");
    }

    // Inverted range endpoints with valid global endpoints: [50, 20, 30, 60] + remove_range(..=25).
    {
        let mut buf = make_u32_map(&[50, 20, 30, 60]);
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = U32KeyMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_range(..=25), ErrorKind::UnsortedKeys);
        }
        assert!(store.is_poisoned(), "boundary inversion must poison");
        assert_eq!(buf, snap, "boundary inversion must not mutate bytes");
    }

    // Duplicate keys: [10, 10, 20] + remove_range(10..=10) and remove_range(..=10) -> DuplicateKey + poison.
    {
        let mut buf = make_u32_map(&[10, 10, 20]);
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = U32KeyMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_range(10..=10), ErrorKind::DuplicateKey);
        }
        assert!(store.is_poisoned(), "duplicate 10..=10 must poison");
        assert_eq!(buf, snap, "duplicate 10..=10 must not mutate bytes");
    }
    {
        let mut buf = make_u32_map(&[10, 10, 20]);
        let snap = buf;
        let mut store = SliceStore::new(&mut buf);
        {
            let mut acc = U32KeyMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_range(..=10), ErrorKind::DuplicateKey);
        }
        assert!(store.is_poisoned(), "duplicate ..=10 must poison");
        assert_eq!(buf, snap, "duplicate ..=10 must not mutate bytes");
    }
}
