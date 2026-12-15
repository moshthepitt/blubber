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

/// Group A Bug 4: On a corrupt lazy fixed-tail map (`count >= 64`), empty,
/// sparse-sized (`K=1`), and dense (`K=12`) batches in both `extend_sorted` and
/// `remove_sorted` must ALL reject & poison — never silently succeed or publish.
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
    // Corrupt interior entry 51 (swap keys 50 and 51 -> UnsortedKeys).
    let k50_off = 12 + 4 + 50 * 16;
    let k51_off = 12 + 4 + 51 * 16;
    let k50: [u8; 8] = base[k50_off..k50_off + 8].try_into().unwrap();
    let k51: [u8; 8] = base[k51_off..k51_off + 8].try_into().unwrap();
    base[k50_off..k50_off + 8].copy_from_slice(&k51);
    base[k51_off..k51_off + 8].copy_from_slice(&k50);

    let dense_ext: Vec<(u64, u64)> = (0..12u64).map(|i| (1000 + i, i)).collect();
    let dense_rem: Vec<u64> = (0..12u64).map(|i| 1000 + i).collect();

    for (label, batch) in [
        ("empty", &[][..]),
        ("sparse", &[(9999u64, 1u64)][..]),
        ("dense", dense_ext.as_slice()),
    ] {
        let mut buf = base.clone();
        let snap = buf.clone();
        let mut store = SliceStore::new(&mut buf);
        let mut acc = TailMapU64::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(
            acc.entries_mut().extend_sorted(batch),
            ErrorKind::UnsortedKeys,
        );
        assert!(store.is_poisoned(), "extend_sorted({label}) must poison");
        assert_eq!(buf, snap, "extend_sorted({label}) must not mutate");
    }

    for (label, keys) in [
        ("empty", &[][..]),
        ("sparse", &[9999u64][..]),
        ("dense", dense_rem.as_slice()),
    ] {
        let mut buf = base.clone();
        let snap = buf.clone();
        let mut store = SliceStore::new(&mut buf);
        let mut acc = TailMapU64::load_trusted_mut(&mut store).unwrap();
        assert_err_kind(
            acc.entries_mut().remove_sorted(keys),
            ErrorKind::UnsortedKeys,
        );
        assert!(store.is_poisoned(), "remove_sorted({label}) must poison");
        assert_eq!(buf, snap, "remove_sorted({label}) must not mutate");
    }

    // Valid large map opened with `load_mut` (was_ingress = true) exercises the
    // sparse binary-search fast path cleanly.
    let mut good = vec![0u8; 12 + 4 + 100 * 16];
    {
        let mut store = SliceStore::new(&mut good);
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
    {
        let mut store = SliceStore::new(&mut good);
        let mut acc = TailMapU64::load_mut(&mut store).unwrap();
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
        let mut acc = TailMapU64::load_mut(&mut store).unwrap();
        assert_eq!(acc.entries_mut().remove_sorted(&[5, 100, 777]).unwrap(), 2);
        acc.commit().unwrap();
    }
    let view = TailMapU64::load(&good).unwrap();
    assert_eq!(view.entries().len(), 80);
    assert_eq!(view.entries().get(&999), Some(9990));
    assert_eq!(view.entries().get(&5), None);
    assert_eq!(view.entries().get(&100), None);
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
            assert_err_kind(fm.copy_within(2..1, 0), ErrorKind::IndexOutOfBounds);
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
