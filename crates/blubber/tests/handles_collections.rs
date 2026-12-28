//! Integration tests for Blubber v2 Commit 11:
//! - Zero-`into_*` split-borrow handles (`AccountView`, `AccountEdit`, `VarEditBuf`,
//!   `VarRegion`, `RecordRegion`, `RecordHandle`, `EnumMut`, `StrMut`, `OptionMut`)
//! - Wire v2 collections (`FlatList`, `ChunkedList`, `FlatMap`, `PagedMap`, `FlatSet`, `PagedSet`)
//! - Typed auto-headroom helpers (`push_bytes`, `push_var_bytes`, `insert_bytes`, `delta_bytes`)
//! - Zero-heap backward/forward `transform_in_place`, `migrate_from_prefix`, `write_migrated_slice`

use blubber::collections::{
    ChunkedListMut, ChunkedListRef, FlatListMut, FlatListRef, FlatMapMut, FlatMapRef, FlatSetMut,
    PagedMapMut, PagedMapRef, PagedSetMut, PagedSetRef,
};
use blubber::handles::{
    AccountEdit, AccountView, AncestorScratch, EnumMut, MutFromRegion, OptionMut, RecordHandle,
    RecordRegion, StrMut, VarEditBuf, VarRegion,
};
use blubber::transform::{migrate_from_prefix, transform_in_place, write_migrated_slice};
use blubber::{
    account_discriminator, Account, Address, ChunkedList, EnumRule, EnumVariantDesc, Error,
    ErrorKind, Fixed, FlatList, FlatMap, FlatSet, Kind, Map, PagedMap, PagedSet, Result, Schema,
    Set, Str, StructFieldDesc, WireDescriptor,
};
use blubber_core::envelope;

fn addr(n: u8) -> Address {
    let mut b = [0u8; 32];
    b[0] = n;
    b[31] = n.wrapping_mul(7);
    Address::new_from_array(b)
}

fn addr_u16(n: u16) -> Address {
    let mut b = [0u8; 32];
    b[0..2].copy_from_slice(&n.to_be_bytes());
    b[31] = (n & 0xFF) as u8;
    Address::new_from_array(b)
}

// ============================================================================
// 1. FlatList<u64> & FlatList<Str>
// ============================================================================

#[test]
fn flat_list_u64_ops_disjoint_mut_and_headroom() {
    assert_eq!(FlatList::<u64>::push_bytes(5), Ok(40));
    assert_eq!(
        FlatList::<u64>::push_bytes(u32::MAX),
        Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    );

    let mut buf = [0u8; 256];
    let init: &[u64] = &[10, 20, 30];
    let mut used = <FlatList<u64> as Schema>::measure(&init).unwrap();
    assert_eq!(used, 4 + 3 * 8);
    <FlatList<u64> as Schema>::encode(&init, &mut buf[..used as usize]).unwrap();
    <FlatList<u64> as Schema>::validate(&buf[..used as usize]).unwrap();

    let r: FlatListRef<'_, u64> =
        <FlatList<u64> as Schema>::open_ref(&buf[..used as usize], 0).unwrap();
    assert_eq!(r.len(), Ok(3));
    assert_eq!(r.is_empty(), Ok(false));
    assert_eq!(r.get(1), Ok(Some(20)));
    assert_eq!(r.get(3), Ok(None));

    {
        let mut list = FlatListMut::<u64>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        list.push(40).unwrap();
        list.extend(&[50, 60]).unwrap();
        assert_eq!(list.len(), Ok(6));
        list.set(1, 25).unwrap();
        assert_eq!(list.get(1), Ok(Some(25)));

        // Disjoint mutable borrow of 3 indices simultaneously.
        {
            let [mut a, mut b, mut c] = list.get_disjoint_mut([0, 2, 5]).unwrap();
            assert_eq!(a.get(), 10);
            assert_eq!(b.get(), 30);
            assert_eq!(c.get(), 60);
            a.set(100);
            b.set(300);
            c.set(600);
        }
        // Duplicate index rejection + out-of-bounds rejection.
        assert_eq!(
            list.get_disjoint_mut([1, 4, 1]).err(),
            Some(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
        );
        assert_eq!(
            list.get_disjoint_mut([0, 99]).err(),
            Some(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );

        assert_eq!(list.swap_remove(1), Ok(25));
        assert_eq!(list.get(1), Ok(Some(600)));
        assert_eq!(list.pop(), Ok(Some(50)));
        list.truncate(2).unwrap();
        assert_eq!(list.len(), Ok(2));

        let items: Vec<u64> = list.iter().unwrap().map(|x| x.unwrap()).collect();
        assert_eq!(items, vec![100, 600]);

        list.clear().unwrap();
        assert_eq!(list.len(), Ok(0));
        assert_eq!(list.is_empty(), Ok(true));
        assert_eq!(list.pop(), Ok(None));
    }
    assert_eq!(used, 4);
    <FlatList<u64> as Schema>::validate(&buf[..used as usize]).unwrap();
}

#[test]
fn flat_list_str_ops_at_mut_and_utf8_boundaries() {
    assert_eq!(FlatList::<Str>::push_var_bytes(12), Ok(16));

    let mut buf = [0u8; 512];
    let init: &[&str] = &["alpha", "beta", "gamma"];
    let mut used = <FlatList<Str> as Schema>::measure(&init).unwrap();
    <FlatList<Str> as Schema>::encode(&init, &mut buf[..used as usize]).unwrap();
    <FlatList<Str> as Schema>::validate(&buf[..used as usize]).unwrap();

    let mut scratch = AncestorScratch::new();
    {
        let mut list = FlatListMut::<Str>::from_region(
            VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
        );
        list.push("delta").unwrap();
        // Equal-length overwrite fast path, grow, and shrink.
        list.set(1, "BETA").unwrap();
        list.set(0, "alpha-extended").unwrap();
        list.set(2, "g").unwrap();

        // Descend via `.rb().at_mut(0)` -> `StrMut` with chained `.rb()` edits.
        {
            let mut s0 = list.rb().at_mut(0).unwrap();
            assert_eq!(s0.get(), Ok("alpha-extended"));
            s0.rb().append("-λ").unwrap();
            assert_eq!(s0.get(), Ok("alpha-extended-λ"));
            // Splitting inside 2-byte UTF-8 'λ' must fail cleanly with Utf8Boundary!
            let bad_len = s0.len().unwrap() - 1;
            let expected_base = 4 + 3 * 4;
            assert_eq!(
                s0.truncate(bad_len),
                Err(Error::new(ErrorKind::Utf8Boundary, expected_base + bad_len))
            );
            s0.truncate(5).unwrap();
            assert_eq!(s0.get(), Ok("alpha"));
        }

        list.remove(1).unwrap();
        let vals: Vec<&str> = list.iter().unwrap().map(|x| x.unwrap()).collect();
        assert_eq!(vals, vec!["alpha", "g", "delta"]);

        list.clear().unwrap();
        assert_eq!(list.len(), Ok(0));
    }
    assert_eq!(used, 4);
    <FlatList<Str> as Schema>::validate(&buf[..used as usize]).unwrap();
}

// ============================================================================
// 2. ChunkedList<Str, 32> (100 Strings, Lookup, Replace, Remove, Batched UTF-8, Theorem A)
// ============================================================================

#[test]
fn chunked_list_str_100_items_replace_remove_batched_utf8_and_theorem_a() {
    assert!(ChunkedList::<Str, 32>::push_bytes(16).unwrap() >= 64 + 16);

    let mut buf = vec![0u8; 8192];
    let empty: &[&str] = &[];
    let mut used = <ChunkedList<Str, 32> as Schema>::measure(&empty).unwrap();
    assert_eq!(used, 4);
    <ChunkedList<Str, 32> as Schema>::encode(&empty, &mut buf[..used as usize]).unwrap();

    {
        let mut list = ChunkedListMut::<Str, 32>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        for i in 0..100u32 {
            let s = format!("note-{i:03}");
            list.push(&s).unwrap();
        }
        assert_eq!(list.len(), Ok(100));
        assert_eq!(list.validate_str_batched(), Ok(100));

        // Verify lookup across all 4 chunks (32 + 32 + 32 + 4).
        for i in 0..100u32 {
            assert_eq!(list.get(i).unwrap(), Some(format!("note-{i:03}").as_str()));
        }
        assert_eq!(list.get(100), Ok(None));

        // Replace: equal-length fast path, grow, and shrink across chunks.
        list.replace(0, "ITEM-000").unwrap(); // equal (8 -> 8)
        list.replace(31, "last-in-chunk-zero-grown-longer").unwrap(); // grow
        list.replace(64, "x").unwrap(); // shrink in chunk 2
        list.replace(99, "tail-updated-λ").unwrap(); // grow in chunk 3
        assert_eq!(list.get(0), Ok(Some("ITEM-000")));
        assert_eq!(list.get(31), Ok(Some("last-in-chunk-zero-grown-longer")));
        assert_eq!(list.get(64), Ok(Some("x")));
        assert_eq!(list.get(99), Ok(Some("tail-updated-λ")));
        assert_eq!(list.validate_str_batched(), Ok(100));

        // Remove items from chunk 0, middle chunk, and tail chunk.
        list.remove(99).unwrap();
        list.remove(64).unwrap();
        list.remove(0).unwrap();
        assert_eq!(list.len(), Ok(97));
        assert_eq!(list.get(0), Ok(Some("note-001")));
        assert_eq!(list.validate_str_batched(), Ok(97));
    }
    <ChunkedList<Str, 32> as Schema>::validate(&buf[..used as usize]).unwrap();

    // Theorem A: insufficient capacity leaves bytes 100% unchanged!
    let mut tight = buf[..used as usize + 3].to_vec(); // only 3 spare bytes
    let snap = tight.clone();
    let mut tight_used = used;
    {
        let mut list = ChunkedListMut::<Str, 32>::from_region(
            VarRegion::standalone_full(&mut tight, &mut tight_used).unwrap(),
        );
        let err = list.push("too-long-for-3-spare-bytes").unwrap_err();
        assert!(matches!(
            err,
            Error::Fault {
                kind: ErrorKind::Capacity,
                ..
            }
        ));
    }
    assert_eq!(tight_used, used);
    assert_eq!(
        tight, snap,
        "Theorem A violated: bytes mutated on Capacity err"
    );

    // Batched UTF-8 validator catches a single corrupted byte inside a chunk payload.
    let mut corrupt = buf[..used as usize].to_vec();
    let last_byte = corrupt.len() - 1;
    corrupt[last_byte] = 0xFF;
    let r: ChunkedListRef<'_, Str, 32> =
        <ChunkedList<Str, 32> as Schema>::open_ref(&corrupt, 0).unwrap();
    assert!(matches!(
        r.validate_str_batched(),
        Err(Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        })
    ));

    // Also test Schema::encode directly on a 70-item multi-chunk slice.
    let owned: Vec<String> = (0..70).map(|i| format!("row-{i}")).collect();
    let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
    let enc_len = <ChunkedList<Str, 32> as Schema>::measure(&refs.as_slice()).unwrap();
    let mut enc_buf = vec![0u8; enc_len as usize];
    <ChunkedList<Str, 32> as Schema>::encode(&refs.as_slice(), &mut enc_buf).unwrap();
    <ChunkedList<Str, 32> as Schema>::validate(&enc_buf).unwrap();
    let enc_ref = <ChunkedList<Str, 32> as Schema>::open_ref(&enc_buf, 0).unwrap();
    assert_eq!(enc_ref.validate_str_batched(), Ok(70));
    assert_eq!(enc_ref.get(69), Ok(Some("row-69")));
}

// ============================================================================
// 3. FlatMap<Address, u64>, FlatMap<u64, Str>, and FlatSet<Address>
// ============================================================================

#[test]
fn flat_map_address_u64_batch_ops_and_disjoint_mut() {
    assert_eq!(FlatMap::<Address, u64>::insert_bytes(3), Ok(120));

    let mut buf = [0u8; 2048];
    let empty: &[(Address, u64)] = &[];
    let mut used = <FlatMap<Address, u64> as Schema>::measure(&empty).unwrap();
    <FlatMap<Address, u64> as Schema>::encode(&empty, &mut buf[..used as usize]).unwrap();

    let mut keys: Vec<Address> = (1u8..=10).map(addr).collect();
    keys.sort();

    {
        let mut map = FlatMapMut::<Address, u64>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        // Insert out-of-order; FlatMap keeps canonical sorted order.
        map.insert(keys[4], 40).unwrap();
        map.insert(keys[1], 10).unwrap();
        map.insert(keys[8], 80).unwrap();
        assert_eq!(
            map.insert(keys[1], 99),
            Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
        );
        assert_eq!(map.upsert(keys[1], 11), Ok(false));
        assert_eq!(map.upsert(keys[6], 60), Ok(true));

        // extend_sorted merges strictly sorted disjoint batch in one pass.
        let batch = [(keys[0], 0), (keys[2], 20), (keys[5], 50), (keys[9], 90)];
        assert_eq!(map.extend_sorted(&batch), Ok(4));
        assert_eq!(map.len(), Ok(8));

        // extend_sorted rejects duplicate / unsorted with zero writes (Theorem A).
        assert_eq!(
            map.extend_sorted(&[(keys[3], 30), (keys[5], 55)]),
            Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
        );
        assert_eq!(
            map.extend_sorted(&[(keys[7], 70), (keys[3], 30)]),
            Err(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET))
        );
        assert_eq!(map.len(), Ok(8));

        // get_disjoint_mut by 3 keys simultaneously!
        {
            let [mut a, mut b, mut c] = map
                .get_disjoint_mut([&keys[0], &keys[4], &keys[9]])
                .unwrap();
            assert_eq!(a.get(), 0);
            assert_eq!(b.get(), 40);
            assert_eq!(c.get(), 90);
            a.set(1000);
            b.set(4000);
            c.set(9000);
        }
        assert_eq!(
            map.get_disjoint_mut([&keys[1], &keys[4], &keys[1]]).err(),
            Some(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
        );
        assert_eq!(
            map.get_disjoint_mut([&keys[0], &keys[3]]).err(),
            Some(Error::new(ErrorKind::MissingKey, Error::NO_OFFSET))
        );

        // remove_sorted skips absent keys (keys[3]) and removes present ones cleanly.
        assert_eq!(
            map.remove_sorted(&[keys[1], keys[3], keys[5], keys[8]]),
            Ok(3)
        );
        assert_eq!(map.len(), Ok(5));
        assert_eq!(map.get(&keys[0]), Ok(Some(1000)));
        assert_eq!(map.get(&keys[1]), Ok(None));
        assert_eq!(map.get(&keys[4]), Ok(Some(4000)));
        assert_eq!(map.get(&keys[9]), Ok(Some(9000)));
    }
    <FlatMap<Address, u64> as Schema>::validate(&buf[..used as usize]).unwrap();
    let r: FlatMapRef<'_, Address, u64> =
        <FlatMap<Address, u64> as Schema>::open_ref(&buf[..used as usize], 0).unwrap();
    let collected: Vec<(Address, u64)> = r.iter().unwrap().map(|e| e.unwrap()).collect();
    assert_eq!(
        collected,
        vec![
            (keys[0], 1000),
            (keys[2], 20),
            (keys[4], 4000),
            (keys[6], 60),
            (keys[9], 9000),
        ]
    );
}

#[test]
fn flat_map_variable_values_and_flat_set_address() {
    // Variable-value FlatMap<u64, Str> with at_mut descent.
    let mut mbuf = [0u8; 512];
    let init_m: &[(u64, &str)] = &[(1, "one"), (5, "five")];
    let mut mused = <FlatMap<u64, Str> as Schema>::measure(&init_m).unwrap();
    <FlatMap<u64, Str> as Schema>::encode(&init_m, &mut mbuf[..mused as usize]).unwrap();
    let mut scratch = AncestorScratch::new();
    {
        let mut m = FlatMapMut::<u64, Str>::from_region(
            VarRegion::standalone_with_scratch(&mut mbuf, &mut mused, &mut scratch).unwrap(),
        );
        m.insert(3, "three").unwrap();
        m.rb().at_mut(&1).unwrap().append("-edited").unwrap();
        assert_eq!(m.get(&1), Ok(Some("one-edited")));
        assert_eq!(m.get(&3), Ok(Some("three")));
        assert_eq!(m.get(&5), Ok(Some("five")));
        assert_eq!(m.remove(&3), Ok(true));
        assert_eq!(m.remove(&99), Ok(false));
    }
    <FlatMap<u64, Str> as Schema>::validate(&mbuf[..mused as usize]).unwrap();

    // FlatSet<Address> (0-byte values, sorted uniqueness).
    assert_eq!(FlatSet::<Address>::insert_bytes(4), Ok(128));
    let mut sbuf = [0u8; 512];
    let empty: &[Address] = &[];
    let mut sused = <FlatSet<Address> as Schema>::measure(&empty).unwrap();
    <FlatSet<Address> as Schema>::encode(&empty, &mut sbuf[..sused as usize]).unwrap();

    let a1 = addr(5);
    let a2 = addr(2);
    let a3 = addr(9);
    {
        let mut set = FlatSetMut::<Address>::from_region(
            VarRegion::standalone_full(&mut sbuf, &mut sused).unwrap(),
        );
        assert_eq!(set.insert(a1), Ok(true));
        assert_eq!(set.insert(a2), Ok(true));
        assert_eq!(set.insert(a1), Ok(false)); // duplicate ignored
        assert_eq!(set.insert(a3), Ok(true));
        assert_eq!(set.len(), Ok(3));
        assert!(set.contains(&a2).unwrap());
        assert_eq!(set.remove(&a1), Ok(true));
        assert_eq!(set.remove(&a1), Ok(false));
        let keys: Vec<Address> = set.iter().unwrap().map(|k| k.unwrap()).collect();
        assert_eq!(keys, vec![a2, a3]);
    }
    assert_eq!(sused, 4 + 2 * 32); // exact 0-byte value layout
    <FlatSet<Address> as Schema>::validate(&sbuf[..sused as usize]).unwrap();
}

// ============================================================================
// 4. PagedMap<Address, u64, 2048>, PagedMap<Str, Str, 2048>, PagedSet<Address/Str, 2048>
// ============================================================================

#[test]
fn paged_map_address_u64_inline_to_paged_promotion_and_theorem_a() {
    assert_eq!(
        PagedMap::<Address, u64, 2048>::insert_bytes(40),
        Ok(5 * 2048)
    );
    assert_eq!(
        PagedMap::<Address, u64, 2048>::promote_bytes(),
        Ok(16 + 3 * 2048)
    );
    assert_eq!(
        PagedMap::<Address, u64, 2048>::insert_bytes(2040),
        Err(Error::new(ErrorKind::PageCapacity, Error::NO_OFFSET))
    );

    let mut buf = vec![0u8; 32 * 1024];
    let empty: &[(Address, u64)] = &[];
    let mut used = <Map<Address, u64> as Schema>::measure(&empty).unwrap();
    assert_eq!(used, 4);
    <Map<Address, u64> as Schema>::encode(&empty, &mut buf[..used as usize]).unwrap();

    {
        let mut map = PagedMapMut::<Address, u64, 2048>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        // First 20 entries stay in Mode 0 compact inline root (0% page padding!).
        for i in 0..20u16 {
            map.upsert(addr_u16(i), i as u64 * 10).unwrap();
        }
        assert_eq!(map.len(), Ok(20));
        assert_eq!(map.validate_full(), Ok(20));
    }
    assert_eq!(buf[0], 0, "small PagedMap must stay in Mode 0 inline root");
    assert_eq!(used, 4 + 20 * (6 + 32 + 8));

    // Grow past 2048 B to trigger Mode 0 -> Mode 1 B+Tree promotion & page splits!
    {
        let mut map = PagedMapMut::<Address, u64, 2048>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        for i in 20..120u16 {
            map.upsert(addr_u16(i), i as u64 * 10).unwrap();
        }
        // Update existing key in Mode 1.
        map.upsert(addr_u16(42), 999_999).unwrap();
        assert_eq!(map.len(), Ok(120));
        assert_eq!(map.get_path_checked(addr_u16(42)), Ok(Some(999_999)));
        assert_eq!(map.get_path_checked(addr_u16(119)), Ok(Some(1190)));
        assert_eq!(map.get_path_checked(addr_u16(999)), Ok(None));
        assert_eq!(map.validate_full(), Ok(120));

        // Remove several keys in Mode 1.
        for i in (0..120u16).step_by(5) {
            assert_eq!(map.remove(addr_u16(i)), Ok(true));
        }
        assert_eq!(map.remove(addr_u16(0)), Ok(false));
        assert_eq!(map.len(), Ok(96));
        assert_eq!(map.validate_full(), Ok(96));
    }
    assert!(
        buf[0] >= 1,
        "120 Address->u64 entries must promote to Mode 1"
    );
    <PagedMap<Address, u64, 2048> as Schema>::validate(&buf[..used as usize]).unwrap();

    // Theorem A: zero writes when buffer lacks capacity for promotion!
    let mut small = vec![0u8; 2048];
    let mut small_used = 4u32;
    let _ = blubber_core::paged_map::init_empty(&mut small).unwrap();
    {
        let mut map = PagedMapMut::<Address, u64, 2048>::from_region(
            VarRegion::standalone_full(&mut small, &mut small_used).unwrap(),
        );
        // Fill inline right near limit (44 * 46 + 4 = 2028 <= 2040).
        for i in 0..44u16 {
            map.upsert(addr_u16(i), i as u64).unwrap();
        }
    }
    let snap = small.clone();
    let snap_used = small_used;
    {
        let mut map = PagedMapMut::<Address, u64, 2048>::from_region(
            VarRegion::standalone_full(&mut small, &mut small_used).unwrap(),
        );
        // 45th insert needs Mode 0 -> Mode 1 promotion (6160 B), but buf is 2048 B -> Capacity!
        let err = map.upsert(addr_u16(44), 44).unwrap_err();
        assert!(matches!(
            err,
            Error::Fault {
                kind: ErrorKind::Capacity,
                ..
            }
        ));
    }
    assert_eq!(small_used, snap_used);
    assert_eq!(
        small, snap,
        "Theorem A violated on PagedMap promotion Capacity err"
    );
}

#[test]
fn paged_map_str_str_and_paged_sets_address_and_str() {
    // 1. PagedMap<Str, Str, 2048> (Map<Str, Str>!)
    let mut buf = vec![0u8; 32 * 1024];
    let init: &[(&str, &str)] = &[("apple", "red"), ("banana", "yellow")];
    let mut used = <Map<Str, Str> as Schema>::measure(&init).unwrap();
    <Map<Str, Str> as Schema>::encode(&init, &mut buf[..used as usize]).unwrap();
    assert_eq!(buf[0], 0);

    {
        let mut map = PagedMapMut::<Str, Str, 2048>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        assert_eq!(map.get("apple"), Ok(Some("red")));
        for i in 0..90u32 {
            let k = format!("key-{i:04}-λ");
            let v = format!("value-payload-number-{i:04}");
            map.upsert(&k, &v).unwrap();
        }
        assert_eq!(map.len(), Ok(92));
        assert_eq!(
            map.get_path_checked("key-0050-λ"),
            Ok(Some("value-payload-number-0050"))
        );
        assert_eq!(map.validate_full(), Ok(92));
        assert_eq!(map.remove("banana"), Ok(true));
        assert_eq!(map.get_path_checked("banana"), Ok(None));
        assert_eq!(map.validate_full(), Ok(91));
    }
    assert!(buf[0] >= 1);
    let r: PagedMapRef<'_, Str, Str, 2048> =
        <Map<Str, Str> as Schema>::open_ref(&buf[..used as usize], 0).unwrap();
    assert_eq!(r.get_path_checked("apple"), Ok(Some("red")));
    assert_eq!(r.validate_full(), Ok(91));

    // 2. PagedSet<Address, 2048> (0-byte values)
    let mut sbuf = vec![0u8; 24 * 1024];
    let mut sused = 4u32;
    let _ = blubber_core::paged_map::init_empty(&mut sbuf).unwrap();
    {
        let mut set = PagedSetMut::<Address, 2048>::from_region(
            VarRegion::standalone_full(&mut sbuf, &mut sused).unwrap(),
        );
        for i in 0..90u16 {
            assert_eq!(set.insert(addr_u16(i)), Ok(true));
        }
        assert_eq!(set.insert(addr_u16(10)), Ok(false)); // duplicate
        assert_eq!(set.len(), Ok(90));
        assert_eq!(set.validate_full(), Ok(90));
        assert_eq!(set.remove(addr_u16(10)), Ok(true));
        assert_eq!(set.contains(addr_u16(10)), Ok(false));
        assert_eq!(set.contains(addr_u16(89)), Ok(true));
        assert_eq!(set.validate_full(), Ok(89));
    }
    assert!(sbuf[0] >= 1);
    let sr: PagedSetRef<'_, Address, 2048> =
        <Set<Address> as Schema>::open_ref(&sbuf[..sused as usize], 0).unwrap();
    assert_eq!(sr.contains_path_checked(addr_u16(0)), Ok(true));
    assert_eq!(sr.validate_full(), Ok(89));

    // 3. PagedSet<Str, 2048> (UTF-8 variable keys, 0-byte values)
    assert_eq!(PagedSet::<Str, 2048>::insert_bytes(32), Ok(5 * 2048));
    assert_eq!(PagedSet::<Str, 2048>::promote_bytes(), Ok(16 + 3 * 2048));
    let mut str_set_buf = vec![0u8; 24 * 1024];
    let init_keys: &[&str] = &["alpha", "zeta"];
    let mut str_set_used = <Set<Str> as Schema>::measure(&init_keys).unwrap();
    <Set<Str> as Schema>::encode(&init_keys, &mut str_set_buf[..str_set_used as usize]).unwrap();
    {
        let mut set = PagedSetMut::<Str, 2048>::from_region(
            VarRegion::standalone_full(&mut str_set_buf, &mut str_set_used).unwrap(),
        );
        for i in 0..120u32 {
            let k = format!("member-{i:04}-solana");
            assert_eq!(set.insert(&k), Ok(true));
        }
        assert_eq!(set.len(), Ok(122));
        assert_eq!(set.validate_full(), Ok(122));
        assert_eq!(set.contains("alpha"), Ok(true));
        assert_eq!(set.remove("zeta"), Ok(true));
        assert_eq!(set.contains("zeta"), Ok(false));
        assert_eq!(set.validate_full(), Ok(121));
    }
    assert!(str_set_buf[0] >= 1);
    <Set<Str> as Schema>::validate(&str_set_buf[..str_set_used as usize]).unwrap();
}

// ============================================================================
// 5. 4-Hop Chained `.rb()` Zero-`into_*` Edits, Typed `EnumMut`, & Sibling Growable
// ============================================================================

/// Wire v2 variable enum:
/// - tag 0: `Open` (unit)
/// - tag 1: `PartialFill { filled_qty: u64, memo: Str, tags: FlatList<Str> }`
struct OrderStatus;

enum OrderStatusInit<'a> {
    Open,
    PartialFill {
        filled_qty: u64,
        memo: &'a str,
        tags: &'a [&'a str],
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum OrderStatusRef<'a> {
    Open,
    PartialFill {
        filled_qty: u64,
        memo: &'a str,
        tags_len: u32,
    },
}

const PARTIAL_FILL_DESC: WireDescriptor = WireDescriptor::Struct {
    name: "PartialFill",
    fixed_bytes: 8,
    fields: &[
        StructFieldDesc::new("filled_qty", <u64 as Fixed>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("memo", <Str as Schema>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("tags", FlatList::<Str>::WIRE_DESCRIPTOR),
    ],
};
const ORDER_STATUS_DESC: WireDescriptor = WireDescriptor::Enum {
    name: "OrderStatus",
    rule: EnumRule::Variable,
    variants: &[
        EnumVariantDesc::unit("Open", 0),
        EnumVariantDesc::with_payload("PartialFill", 1, &PARTIAL_FILL_DESC),
    ],
};

impl blubber::__private::MacroSealed for OrderStatus {}
impl Schema for OrderStatus {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 1;
    const DEPTH: u8 = ORDER_STATUS_DESC.depth();
    const WIRE_DESCRIPTOR: &'static WireDescriptor = &ORDER_STATUS_DESC;
    type Init<'a> = OrderStatusInit<'a>;
    type Ref<'a> = OrderStatusRef<'a>;
    type Mut<'a> = EnumMut<'a, OrderStatus>;

    fn validate(bytes: &[u8]) -> Result<()> {
        let (&tag, rest) = bytes
            .split_first()
            .ok_or_else(|| Error::new(ErrorKind::Truncated, 0))?;
        match tag {
            0 if rest.is_empty() => Ok(()),
            0 => Err(Error::new(ErrorKind::InvalidBoundary, 1)),
            1 => {
                if rest.len() < 12 {
                    return Err(Error::new(ErrorKind::Truncated, 1));
                }
                let end0 = u32::from_le_bytes([rest[8], rest[9], rest[10], rest[11]]) as usize;
                let payload = &rest[12..];
                if end0 > payload.len() {
                    return Err(Error::new(ErrorKind::InvalidBoundary, 9));
                }
                <Str as Schema>::validate(&payload[..end0]).map_err(|e| e.rebase(13))?;
                <FlatList<Str> as Schema>::validate(&payload[end0..])
                    .map_err(|e| e.rebase(13 + end0 as u32))?;
                Ok(())
            }
            _ => Err(Error::new(ErrorKind::InvalidTag, 0)),
        }
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        match init {
            OrderStatusInit::Open => Ok(1),
            OrderStatusInit::PartialFill { memo, tags, .. } => {
                let m = <Str as Schema>::measure(memo)?;
                let t = <FlatList<Str> as Schema>::measure(tags)?;
                Ok(1 + 8 + 4 + m + t)
            }
        }
    }

    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        match init {
            OrderStatusInit::Open => {
                dst[0] = 0;
                Ok(())
            }
            OrderStatusInit::PartialFill {
                filled_qty,
                memo,
                tags,
            } => {
                let m = <Str as Schema>::measure(memo)? as usize;
                let t = <FlatList<Str> as Schema>::measure(tags)? as usize;
                dst[0] = 1;
                filled_qty.encode_into(&mut dst[1..9]);
                dst[9..13].copy_from_slice(&(m as u32).to_le_bytes());
                <Str as Schema>::encode(memo, &mut dst[13..13 + m])?;
                <FlatList<Str> as Schema>::encode(tags, &mut dst[13 + m..13 + m + t])?;
                Ok(())
            }
        }
    }

    fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        let (&tag, rest) = bytes
            .split_first()
            .ok_or_else(|| Error::new(ErrorKind::Truncated, base))?;
        match tag {
            0 if rest.is_empty() => Ok(OrderStatusRef::Open),
            0 => Err(Error::new(ErrorKind::InvalidBoundary, base + 1)),
            1 => {
                let filled_qty = u64::decode(&rest[..8]).map_err(|e| e.rebase(base + 1))?;
                let end0 = u32::from_le_bytes([rest[8], rest[9], rest[10], rest[11]]) as usize;
                let payload = &rest[12..];
                let memo = <Str as Schema>::open_ref(&payload[..end0], base + 13)?;
                let tags =
                    <FlatList<Str> as Schema>::open_ref(&payload[end0..], base + 13 + end0 as u32)?;
                Ok(OrderStatusRef::PartialFill {
                    filled_qty,
                    memo,
                    tags_len: tags.len()?,
                })
            }
            _ => Err(Error::new(ErrorKind::InvalidTag, base)),
        }
    }
}

impl MutFromRegion for OrderStatus {
    fn from_var_region<'a>(region: VarRegion<'a>) -> Result<EnumMut<'a, OrderStatus>> {
        Ok(EnumMut::from_region(region))
    }
}

/// Nested order record: `{ price: u64, status: Option<OrderStatus>, note: Str }` (fixed=8, var=2).
struct OrderRecord;
struct OrderRecordInit<'a> {
    price: u64,
    status: Option<OrderStatusInit<'a>>,
    note: &'a str,
}

const ORDER_RECORD_DESC: WireDescriptor = WireDescriptor::Struct {
    name: "OrderRecord",
    fixed_bytes: 8,
    fields: &[
        StructFieldDesc::new("price", <u64 as Fixed>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("status", <Option<OrderStatus> as Schema>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("note", <Str as Schema>::WIRE_DESCRIPTOR),
    ],
};

impl blubber::__private::MacroSealed for OrderRecord {}
impl Schema for OrderRecord {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 8 + 4 + 1;
    const DEPTH: u8 = ORDER_RECORD_DESC.depth();
    const WIRE_DESCRIPTOR: &'static WireDescriptor = &ORDER_RECORD_DESC;
    type Init<'a> = OrderRecordInit<'a>;
    type Ref<'a> = (u64, Option<OrderStatusRef<'a>>, &'a str);
    type Mut<'a> = RecordHandle<'a, OrderRecord>;

    fn validate(bytes: &[u8]) -> Result<()> {
        if bytes.len() < 12 {
            return Err(Error::new(ErrorKind::Truncated, 0));
        }
        let end0 = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let payload = &bytes[12..];
        if end0 > payload.len() {
            return Err(Error::new(ErrorKind::InvalidBoundary, 8));
        }
        <Option<OrderStatus> as Schema>::validate(&payload[..end0]).map_err(|e| e.rebase(12))?;
        <Str as Schema>::validate(&payload[end0..]).map_err(|e| e.rebase(12 + end0 as u32))?;
        Ok(())
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        let s = <Option<OrderStatus> as Schema>::measure(&init.status)?;
        let n = <Str as Schema>::measure(&init.note)?;
        Ok(8 + 4 + s + n)
    }

    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        let s = <Option<OrderStatus> as Schema>::measure(&init.status)? as usize;
        let n = <Str as Schema>::measure(&init.note)? as usize;
        init.price.encode_into(&mut dst[0..8]);
        dst[8..12].copy_from_slice(&(s as u32).to_le_bytes());
        <Option<OrderStatus> as Schema>::encode(&init.status, &mut dst[12..12 + s])?;
        <Str as Schema>::encode(&init.note, &mut dst[12 + s..12 + s + n])?;
        Ok(())
    }

    fn open_ref<'a>(bytes: &'a [u8], base: u32) -> Result<Self::Ref<'a>> {
        let price = u64::decode(&bytes[0..8]).map_err(|e| e.rebase(base))?;
        let end0 = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let payload = &bytes[12..];
        let status = <Option<OrderStatus> as Schema>::open_ref(&payload[..end0], base + 12)?;
        let note = <Str as Schema>::open_ref(&payload[end0..], base + 12 + end0 as u32)?;
        Ok((price, status, note))
    }
}

impl MutFromRegion for OrderRecord {
    fn from_var_region<'a>(region: VarRegion<'a>) -> Result<RecordHandle<'a, OrderRecord>> {
        Ok(RecordHandle::new(RecordRegion::new(region, 8, 2)?))
    }
}

/// Top-level account:
/// - fixed: `owner: Address (32)`, `seq: u64 (8)`, `active: bool (1)` -> 41 B
/// - var[0]: `orders: FlatList<OrderRecord>`
/// - var[1]: `index: PagedMap<Str, u64, 2048>` (non-last growable!)
/// - var[2]: `footer: Str`
struct DeskAccount;
struct DeskInit<'a> {
    owner: Address,
    seq: u64,
    active: bool,
    orders: &'a [OrderRecordInit<'a>],
    index: &'a [(&'a str, u64)],
    footer: &'a str,
}

const DESK_DESC: WireDescriptor = WireDescriptor::Struct {
    name: "DeskAccount",
    fixed_bytes: 41,
    fields: &[
        StructFieldDesc::new("owner", <Address as Fixed>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("seq", <u64 as Fixed>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("active", <bool as Fixed>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("orders", FlatList::<OrderRecord>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("index", PagedMap::<Str, u64, 2048>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("footer", <Str as Schema>::WIRE_DESCRIPTOR),
    ],
};

impl blubber::__private::MacroSealed for DeskAccount {}
impl Schema for DeskAccount {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 41 + 8 + 4 + 4;
    const DEPTH: u8 = DESK_DESC.depth();
    const WIRE_DESCRIPTOR: &'static WireDescriptor = &DESK_DESC;
    type Init<'a> = DeskInit<'a>;
    type Ref<'a> = AccountView<'a>;
    type Mut<'a> = VarEditBuf<'a>;

    fn validate(bytes: &[u8]) -> Result<()> {
        if bytes.len() < 49 {
            return Err(Error::new(ErrorKind::Truncated, 0));
        }
        let _ = bool::decode(&bytes[40..41]).map_err(|e| e.rebase(40))?;
        let e0 = u32::from_le_bytes([bytes[41], bytes[42], bytes[43], bytes[44]]) as usize;
        let e1 = u32::from_le_bytes([bytes[45], bytes[46], bytes[47], bytes[48]]) as usize;
        let pay = &bytes[49..];
        if e0 > e1 || e1 > pay.len() {
            return Err(Error::new(ErrorKind::InvalidBoundary, 41));
        }
        <FlatList<OrderRecord> as Schema>::validate(&pay[..e0]).map_err(|e| e.rebase(49))?;
        <PagedMap<Str, u64, 2048> as Schema>::validate(&pay[e0..e1])
            .map_err(|e| e.rebase(49 + e0 as u32))?;
        <Str as Schema>::validate(&pay[e1..]).map_err(|e| e.rebase(49 + e1 as u32))?;
        Ok(())
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        let o = <FlatList<OrderRecord> as Schema>::measure(&init.orders)?;
        let m = <PagedMap<Str, u64, 2048> as Schema>::measure(&init.index)?;
        let f = <Str as Schema>::measure(&init.footer)?;
        Ok(41 + 8 + o + m + f)
    }

    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        let o = <FlatList<OrderRecord> as Schema>::measure(&init.orders)? as usize;
        let m = <PagedMap<Str, u64, 2048> as Schema>::measure(&init.index)? as usize;
        let f = <Str as Schema>::measure(&init.footer)? as usize;
        init.owner.encode_into(&mut dst[0..32]);
        init.seq.encode_into(&mut dst[32..40]);
        init.active.encode_into(&mut dst[40..41]);
        dst[41..45].copy_from_slice(&(o as u32).to_le_bytes());
        dst[45..49].copy_from_slice(&((o + m) as u32).to_le_bytes());
        <FlatList<OrderRecord> as Schema>::encode(&init.orders, &mut dst[49..49 + o])?;
        <PagedMap<Str, u64, 2048> as Schema>::encode(&init.index, &mut dst[49 + o..49 + o + m])?;
        <Str as Schema>::encode(&init.footer, &mut dst[49 + o + m..49 + o + m + f])?;
        Ok(())
    }

    fn open_ref<'a>(_bytes: &'a [u8], _base: u32) -> Result<AccountView<'a>> {
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    }
}

impl Account for DeskAccount {
    const DISCRIMINATOR: [u8; 8] = account_discriminator("test:Desk", 1, &DESK_DESC);
    const NAMESPACE: &'static str = "test:Desk";
    const SEMANTIC_EPOCH: u32 = 1;
    const FIXED_PREFIX_LEN: usize = 41;
    const MIN_ACCOUNT_LEN: u32 = 16 + Self::MIN_SIZE;
    #[cfg(not(target_os = "solana"))]
    const EXPORT: blubber::AccountExport = blubber::AccountExport {
        name: "DeskAccount",
        namespace: Self::NAMESPACE,
        semantic_epoch: Self::SEMANTIC_EPOCH,
        discriminator_override: None,
        discriminator: Self::DISCRIMINATOR,
        fixed_prefix_len: 41,
        min_account_len: Self::MIN_ACCOUNT_LEN,
        depth: Self::DEPTH,
        docs: &[],
        descriptor: &DESK_DESC,
    };

    fn open_mut<'a>(bytes: &'a mut [u8], used_len: &'a mut u32) -> Result<VarEditBuf<'a>> {
        VarEditBuf::open_mut::<Self>(bytes, used_len)
    }
}

#[test]
fn four_hop_chained_rb_zero_into_edits_enum_mut_and_middle_paged_map() {
    assert_eq!(Str::delta_bytes(5, 12), 7);
    assert_eq!(Str::delta_bytes(12, 5), 0);

    let mut buf = vec![0u8; 16 * 1024];
    let orders_init = [
        OrderRecordInit {
            price: 100,
            status: Some(OrderStatusInit::PartialFill {
                filled_qty: 25,
                memo: "init",
                tags: &["vip"],
            }),
            note: "order-0",
        },
        OrderRecordInit {
            price: 200,
            status: None,
            note: "order-1",
        },
    ];
    let used = DeskAccount::init(
        &mut buf,
        DeskInit {
            owner: addr(7),
            seq: 1,
            active: true,
            orders: &orders_init,
            index: &[("k0", 10)],
            footer: "tail-sentinel",
        },
    )
    .unwrap();
    assert!(used > DeskAccount::MIN_ACCOUNT_LEN);

    // 4-hop chained `.rb()` zero-`into_*` edit with ZERO `E0716` via `DeskAccount::edit`!
    DeskAccount::edit(&mut buf, |mut acct| {
        // Depth-0 fixed write (0 splicer calls).
        acct.write_fixed::<u64>(32, 42);
        let seq: u64 = acct.read_fixed::<u64>(32);
        assert_eq!(seq, 42);
        assert_eq!(acct.read_fixed::<bool>(40), Ok(true));

        // Hop 1: root var_region(0, 3) -> FlatListMut<OrderRecord>
        let mut orders = FlatListMut::<OrderRecord>::from_region(acct.var_region(0, 3));
        // Hop 2: orders.rb().at_mut(0) -> RecordHandle<OrderRecord>
        let mut ord0 = orders.rb().at_mut(0)?;
        ord0.write_fixed::<u64>(0, 150);

        // Hop 3: ord0.rb().var_field(0) -> OptionMut<OrderStatus>
        let mut opt_status = OptionMut::<OrderStatus>::from_region(ord0.rb().var_field(0)?);
        assert_eq!(opt_status.is_some(), Ok(true));

        // Hop 4: opt_status.rb().some_mut() -> EnumMut<OrderStatus> -> as_variant_record(1, 8, 2)
        //        -> RecordRegion -> var_field(0) StrMut & var_field(1) FlatListMut<Str>!
        {
            let enum_mut = opt_status.rb().some_mut()?.unwrap();
            assert_eq!(enum_mut.tag(), Ok(1));
            let mut fill = enum_mut.as_variant_record(1, 8, 2)?.unwrap();
            fill.write_fixed::<u64>(0, 75);
            // Edit memo in place (grow) AND tags in place (push) via `.rb()` with ZERO E0716!
            StrMut::from_region(fill.rb().var_field(0)?).set("partially-filled-v2")?;
            FlatListMut::<Str>::from_region(fill.rb().var_field(1)?).push("maker")?;
            FlatListMut::<Str>::from_region(fill.rb().var_field(1)?).push("rebate")?;
            assert_eq!(fill.read_fixed::<u64>(0), 75);
        }

        // Reuse Hop 2 (`ord0.rb()`) AFTER deep 4-hop mutations — sibling field `note` stays intact!
        StrMut::from_region(ord0.rb().var_field(1)?).append("-done")?;

        // Reuse Hop 1 (`orders.rb()`) to mutate order 1's `Option<OrderStatus>` from None -> Some(Open)!
        {
            let mut ord1 = orders.rb().at_mut(1)?;
            let mut st1 = OptionMut::<OrderStatus>::from_region(ord1.rb().var_field(0)?);
            assert_eq!(st1.is_some(), Ok(false));
            st1.set_some(&OrderStatusInit::Open)?;
            let mut em1 = st1.rb().some_mut()?.unwrap();
            assert_eq!(em1.tag(), Ok(0));
            // Mismatched variant tag returns Ok(None) cleanly!
            assert!(em1.rb().as_variant_record(1, 8, 2)?.is_none());
            // Switch variant via typed `EnumMut::set`!
            em1.set(&OrderStatusInit::PartialFill {
                filled_qty: 9,
                memo: "switched",
                tags: &[],
            })?;
        }

        // Now grow middle field `index: PagedMap<Str, u64, 2048>` (var_ord 1 of 3, suffix_len > 0!)
        // past 2048 B to force Mode 0 -> Mode 1 promotion with trailing `footer` sibling!
        let mut idx_map = PagedMapMut::<Str, u64, 2048>::from_region(acct.var_region(1, 3));
        for i in 1..90u32 {
            let k = format!("sym-{i:04}");
            idx_map.upsert(&k, i as u64 * 7)?;
        }
        assert_eq!(idx_map.validate_full(), Ok(90));

        // Verify trailing sibling `footer` survived every mutation intact!
        let mut footer = StrMut::from_region(acct.var_region(2, 3));
        assert_eq!(footer.get(), Ok("tail-sentinel"));
        footer.set("tail-SENTINEL")?; // equal-length overwrite fast path
        Ok(())
    })
    .unwrap();

    // Full verified read via `AccountView::open_verified`!
    let view = AccountView::open_verified::<DeskAccount>(&buf).unwrap();
    assert_eq!(view.edit_gen(), 1);
    assert_eq!(view.read_fixed::<Address>(0), addr(7));
    assert_eq!(view.read_fixed::<u64>(32), 42);
    assert_eq!(view.read_fixed::<bool>(40), Ok(true));
    assert_eq!(view.spare_len(), (buf.len() as u32) - view.used_len());

    let (ord_bytes, ord_base) = view.read_var_span(0, 3).unwrap();
    let ord_ref = <FlatList<OrderRecord> as Schema>::open_ref(ord_bytes, ord_base).unwrap();
    assert_eq!(
        ord_ref.get(0).unwrap(),
        Some((
            150,
            Some(OrderStatusRef::PartialFill {
                filled_qty: 75,
                memo: "partially-filled-v2",
                tags_len: 3,
            }),
            "order-0-done",
        ))
    );
    assert_eq!(
        ord_ref.get(1).unwrap(),
        Some((
            200,
            Some(OrderStatusRef::PartialFill {
                filled_qty: 9,
                memo: "switched",
                tags_len: 0,
            }),
            "order-1",
        ))
    );

    let (idx_bytes, idx_base) = view.read_var_span(1, 3).unwrap();
    let idx_ref = <PagedMap<Str, u64, 2048> as Schema>::open_ref(idx_bytes, idx_base).unwrap();
    assert_eq!(idx_ref.get_path_checked("sym-0077"), Ok(Some(77 * 7)));
    assert_eq!(idx_ref.validate_full(), Ok(90));

    let (foot_bytes, foot_base) = view.read_var_span(2, 3).unwrap();
    assert_eq!(
        <Str as Schema>::open_ref(foot_bytes, foot_base),
        Ok("tail-SENTINEL")
    );

    // Standalone `AccountEdit::open_verified` also works cleanly and bumps `edit_gen`.
    {
        let mut edit = AccountEdit::open_verified::<DeskAccount>(&mut buf).unwrap();
        edit.write_fixed::<u64>(32, 99);
        assert_eq!(edit.bump_edit_gen(), 2);
    }
    let v2 = AccountView::open_verified::<DeskAccount>(&buf).unwrap();
    assert_eq!(v2.read_fixed::<u64>(32), 99);
    assert_eq!(v2.edit_gen(), 2);
}

// ============================================================================
// 6. Zero-Heap `transform_in_place`, `migrate_from_prefix`, `write_migrated_slice`
// ============================================================================

struct MigratedAccount;
const MIG_DESC: WireDescriptor = WireDescriptor::Struct {
    name: "MigratedAccount",
    fixed_bytes: 16,
    fields: &[
        StructFieldDesc::new("id", <u64 as Fixed>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("score", <u64 as Fixed>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("memo", <Str as Schema>::WIRE_DESCRIPTOR),
    ],
};

impl blubber::__private::MacroSealed for MigratedAccount {}
impl Schema for MigratedAccount {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 16;
    const DEPTH: u8 = MIG_DESC.depth();
    const WIRE_DESCRIPTOR: &'static WireDescriptor = &MIG_DESC;
    type Init<'a> = (u64, u64, &'a str);
    type Ref<'a> = AccountView<'a>;
    type Mut<'a> = VarEditBuf<'a>;

    fn validate(bytes: &[u8]) -> Result<()> {
        if bytes.len() < 16 {
            return Err(Error::new(ErrorKind::Truncated, 0));
        }
        <Str as Schema>::validate(&bytes[16..]).map_err(|e| e.rebase(16))
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        Ok(16 + <Str as Schema>::measure(&init.2)?)
    }

    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        init.0.encode_into(&mut dst[0..8]);
        init.1.encode_into(&mut dst[8..16]);
        <Str as Schema>::encode(&init.2, &mut dst[16..])
    }

    fn open_ref<'a>(_bytes: &'a [u8], _base: u32) -> Result<AccountView<'a>> {
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    }
}

impl Account for MigratedAccount {
    const DISCRIMINATOR: [u8; 8] = account_discriminator("test:Migrated", 1, &MIG_DESC);
    const NAMESPACE: &'static str = "test:Migrated";
    const SEMANTIC_EPOCH: u32 = 1;
    const FIXED_PREFIX_LEN: usize = 16;
    const MIN_ACCOUNT_LEN: u32 = 16 + 16;
    #[cfg(not(target_os = "solana"))]
    const EXPORT: blubber::AccountExport = blubber::AccountExport {
        name: "MigratedAccount",
        namespace: Self::NAMESPACE,
        semantic_epoch: Self::SEMANTIC_EPOCH,
        discriminator_override: None,
        discriminator: Self::DISCRIMINATOR,
        fixed_prefix_len: 16,
        min_account_len: Self::MIN_ACCOUNT_LEN,
        depth: Self::DEPTH,
        docs: &[],
        descriptor: &MIG_DESC,
    };

    fn open_mut<'a>(bytes: &'a mut [u8], used_len: &'a mut u32) -> Result<VarEditBuf<'a>> {
        VarEditBuf::open_mut::<Self>(bytes, used_len)
    }
}

#[test]
fn transform_in_place_migrate_from_prefix_and_write_migrated_slice_theorem_a() {
    // 1. Growing prefix (legacy 12 B -> v2 32 B) with overlapping backward move!
    let legacy_tag = *b"OLD1";
    let payload = b"preserved-suffix-hello-solana";
    let mut buf = [0u8; 128];
    buf[0..4].copy_from_slice(&legacy_tag);
    42u64.encode_into(&mut buf[4..12]);
    buf[12..12 + payload.len()].copy_from_slice(payload);
    let old_used = (12 + payload.len()) as u32;

    // Theorem A: parse_legacy error leaves EVERY byte unchanged!
    let snap = buf;
    let res = migrate_from_prefix::<MigratedAccount, u64>(
        &mut buf,
        12,
        old_used,
        |p| {
            if &p[0..4] != b"NOPE" {
                return Err(Error::new(ErrorKind::Discriminator, 0));
            }
            Ok(0)
        },
        |_, _| {},
    );
    assert_eq!(res, Err(Error::new(ErrorKind::Discriminator, 0)));
    assert_eq!(buf, snap);

    // Theorem A: Capacity shortfall leaves EVERY byte unchanged!
    let mut tiny = [0u8; 40];
    tiny[..40].copy_from_slice(&buf[..40]);
    let tiny_snap = tiny;
    assert_eq!(
        migrate_from_prefix::<MigratedAccount, u64>(
            &mut tiny,
            12,
            40,
            |p| u64::decode(&p[4..12]),
            |id, dst| {
                id.encode_into(&mut dst[0..8]);
                0u64.encode_into(&mut dst[8..16]);
            },
        ),
        Err(Error::new(ErrorKind::Capacity, 60))
    );
    assert_eq!(tiny, tiny_snap);

    // Succeeding growing migration (backward move of overlapping suffix).
    let new_used = migrate_from_prefix::<MigratedAccount, u64>(
        &mut buf,
        12,
        old_used,
        |p| {
            if p[0..4] != legacy_tag {
                return Err(Error::new(ErrorKind::Discriminator, 0));
            }
            u64::decode(&p[4..12])
        },
        |id, dst| {
            id.encode_into(&mut dst[0..8]);
            777u64.encode_into(&mut dst[8..16]);
        },
    )
    .unwrap();
    assert_eq!(new_used, 32 + payload.len() as u32);
    let view = AccountView::open_verified::<MigratedAccount>(&buf).unwrap();
    assert_eq!(view.read_fixed::<u64>(0), 42);
    assert_eq!(view.read_fixed::<u64>(8), 777);
    let (memo_bytes, memo_base) = view.read_var_span(0, 1).unwrap();
    assert_eq!(
        <Str as Schema>::open_ref(memo_bytes, memo_base),
        Ok("preserved-suffix-hello-solana")
    );

    // 2. Shrinking prefix via `transform_in_place` (old 48 B -> new 32 B, forward move).
    let mut shrink_buf = [0u8; 128];
    shrink_buf[0..48].fill(0xAA);
    shrink_buf[48..48 + payload.len()].copy_from_slice(payload);
    let shrunk = transform_in_place(
        &mut shrink_buf,
        48,
        (48 + payload.len()) as u32,
        32,
        &MigratedAccount::DISCRIMINATOR,
        MigratedAccount::MIN_ACCOUNT_LEN,
        false,
        |dst| {
            11u64.encode_into(&mut dst[0..8]);
            22u64.encode_into(&mut dst[8..16]);
        },
    )
    .unwrap();
    assert_eq!(shrunk, 32 + payload.len() as u32);
    let sv = AccountView::open_verified::<MigratedAccount>(&shrink_buf).unwrap();
    assert_eq!(sv.read_fixed::<u64>(0), 11);
    assert_eq!(sv.read_fixed::<u64>(8), 22);
    assert_eq!(sv.read_var_span(0, 1).unwrap().0, payload);

    // 3. `write_migrated_slice` overwrites non-zero legacy bytes, rejects tombstone & Capacity.
    let mut legacy = [0x55u8; 64];
    let wrote = write_migrated_slice::<MigratedAccount>(&mut legacy, (5, 9, "fresh-v2")).unwrap();
    assert_eq!(wrote, 32 + 8);
    let wv = AccountView::open_verified::<MigratedAccount>(&legacy).unwrap();
    assert_eq!(wv.read_fixed::<u64>(0), 5);
    assert_eq!(wv.read_fixed::<u64>(8), 9);
    assert_eq!(wv.read_var_span(0, 1).unwrap().0, b"fresh-v2");

    // Capacity error on `write_migrated_slice` leaves bytes unchanged!
    let mut short = [0x33u8; 34];
    let short_snap = short;
    assert_eq!(
        write_migrated_slice::<MigratedAccount>(&mut short, (1, 2, "too-long")),
        Err(Error::new(ErrorKind::Capacity, 40))
    );
    assert_eq!(short, short_snap);

    // Tombstoned account rejected by all three without writing!
    envelope::write_tombstone(&mut legacy).unwrap();
    let tomb_snap = legacy;
    assert_eq!(
        write_migrated_slice::<MigratedAccount>(&mut legacy, (1, 2, "x")),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(
        transform_in_place(
            &mut legacy,
            16,
            32,
            32,
            &MigratedAccount::DISCRIMINATOR,
            32,
            false,
            |_| {}
        ),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(legacy, tomb_snap);
}

// ============================================================================
// 7. Red-Team Hardening Regressions (P0-1, P0-2, P0-3, P1-1, P1-2, P1-3, P2s)
// ============================================================================

#[test]
fn p0_1_edit_growable_preflight_spare_restore_and_error_rebasing() {
    // Build a DeskAccount with middle PagedMap (var[1], suffix_len > 0 due to footer var[2]).
    let make_desk = |spare: usize, fill_byte: u8| {
        let mut tmp = vec![0u8; 4096];
        let used = DeskAccount::init(
            &mut tmp,
            DeskInit {
                owner: addr(1),
                seq: 1,
                active: true,
                orders: &[],
                index: &[("k0", 10), ("k1", 20), ("k2", 30)],
                footer: "trailing-sibling-payload-bytes",
            },
        )
        .unwrap();
        let mut buf = vec![fill_byte; used as usize + spare];
        buf[..used as usize].copy_from_slice(&tmp[..used as usize]);
        (buf, used)
    };

    // (a) Corrupt ancestor dir with spare_len == 0: shrink op MUST fail BEFORE writing!
    {
        let (mut buf, _used) = make_desk(0, 0x00);
        // Envelope = 16, fixed = 41 -> var starts at 57. dir[0] = 57..61, dir[1] = 61..65.
        // Corrupt dir[1] to 0 (< dir[0]) so ancestor run is non-monotone.
        buf[61..65].copy_from_slice(&0u32.to_le_bytes());
        let snap = buf.clone();
        let err = DeskAccount::edit(&mut buf, |mut acct| {
            let mut m = PagedMapMut::<Str, u64, 2048>::from_region(acct.var_region(1, 3));
            let _ = m.remove("k0")?;
            Ok(())
        })
        .unwrap_err();
        assert!(matches!(
            err,
            Error::Fault {
                kind: ErrorKind::InvalidBoundary,
                ..
            }
        ));
        assert_eq!(
            buf, snap,
            "P0-1a: bytes mutated on corrupt ancestor with spare==0"
        );
    }

    // (b) Never dirty [var_used..var_cap] on Err when suffix_len > 0 (both spare < suffix and spare > suffix)!
    for spare in [16usize, 256usize] {
        // Fill inline map close to promotion threshold (4 + 67 * 30 = 2014 <= 2040), then force promotion Capacity error!
        let mut tmp = vec![0u8; 4096];
        let _ = DeskAccount::init(
            &mut tmp,
            DeskInit {
                owner: addr(2),
                seq: 2,
                active: true,
                orders: &[],
                index: &[],
                footer: "0123456789abcdefghijklmnopqrstuvwxyz-suffix-bytes",
            },
        )
        .unwrap();
        DeskAccount::edit(&mut tmp, |mut acct| {
            let mut m = PagedMapMut::<Str, u64, 2048>::from_region(acct.var_region(1, 3));
            for i in 0..67u32 {
                let k = format!("key-{i:04}-padding");
                m.upsert(&k, i as u64)?;
            }
            Ok(())
        })
        .unwrap();
        let used = u32::from_le_bytes([tmp[8], tmp[9], tmp[10], tmp[11]]);
        let view = AccountView::open::<DeskAccount>(&tmp).unwrap();
        let (map_bytes, _) = view.read_var_span(1, 3).unwrap();
        assert_eq!(map_bytes[0], 0, "must still be in Mode 0 inline root");
        let mut buf = vec![0xA5u8; used as usize + spare];
        buf[..used as usize].copy_from_slice(&tmp[..used as usize]);
        let snap = buf.clone();
        let err = DeskAccount::edit(&mut buf, |mut acct| {
            let mut m = PagedMapMut::<Str, u64, 2048>::from_region(acct.var_region(1, 3));
            // Trigger Mode 0 -> Mode 1 promotion (needs 6160 B, only `spare` bytes available).
            m.upsert("zzzz-trigger-promotion-overflow-key-padding-xyz", 999)?;
            Ok(())
        })
        .unwrap_err();
        assert!(matches!(
            err,
            Error::Fault {
                kind: ErrorKind::Capacity,
                ..
            }
        ));
        assert_eq!(
            buf, snap,
            "P0-1b: spare bytes dirtied on Err with suffix_len > 0 (spare={spare})"
        );
    }

    // (c) Rebase ALL error offsets returned by op (paged_map::* / chunked_list::*)!
    {
        let (mut buf, _used) = make_desk(128, 0x00);
        let view = AccountView::open::<DeskAccount>(&buf).unwrap();
        let (_, map_base) = view.read_var_span(1, 3).unwrap();
        assert!(map_base > 57);
        // Corrupt paged_map flags byte (offset 1 inside map region -> account offset map_base + 1).
        buf[map_base as usize + 1] = 0x01;
        let snap = buf.clone();
        let err = DeskAccount::edit(&mut buf, |mut acct| {
            let mut m = PagedMapMut::<Str, u64, 2048>::from_region(acct.var_region(1, 3));
            m.upsert("new", 1)
        })
        .unwrap_err();
        assert_eq!(err, Error::new(ErrorKind::InvalidFlags, map_base + 1));
        assert_eq!(buf, snap, "P0-1c: bytes mutated on rebased op error");
    }
}

#[test]
fn p0_2_flat_map_var_insert_rejects_corrupt_prev_and_next_end() {
    let init_m: &[(u64, &str)] = &[(10, "aaa"), (20, "bbb")];
    let len = <FlatMap<u64, Str> as Schema>::measure(&init_m).unwrap();
    let mut base = vec![0u8; len as usize + 64];
    <FlatMap<u64, Str> as Schema>::encode(&init_m, &mut base[..len as usize]).unwrap();
    // Stride = 8 + 4 = 12; dir[0].end is at 4 + 8 = 12..16; dir[1].end is at 4 + 12 + 8 = 24..28.

    // Case 1: dir[1].end = u32::MAX (would overflow dir_end + prev_end on tail insert).
    let mut b1 = base.clone();
    b1[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
    let s1 = b1.clone();
    let mut u1 = len;
    {
        let mut m = FlatMapMut::<u64, Str>::from_region(
            VarRegion::standalone_full(&mut b1, &mut u1).unwrap(),
        );
        assert_eq!(
            m.insert(30, "ccc"),
            Err(Error::new(ErrorKind::InvalidBoundary, 24))
        );
    }
    assert_eq!(b1, s1);
    assert_eq!(u1, len);

    // Case 2: dir[1].end < payload_len on tail insert (prev_end != payload_len).
    let mut b2 = base.clone();
    b2[24..28].copy_from_slice(&4u32.to_le_bytes());
    let s2 = b2.clone();
    let mut u2 = len;
    {
        let mut m = FlatMapMut::<u64, Str>::from_region(
            VarRegion::standalone_full(&mut b2, &mut u2).unwrap(),
        );
        assert_eq!(
            m.insert(30, "ccc"),
            Err(Error::new(ErrorKind::InvalidBoundary, 24))
        );
    }
    assert_eq!(b2, s2);
    assert_eq!(u2, len);

    // Case 3: insert between 10 and 20 when dir[1].end < dir[0].end (non-monotone).
    let mut b3 = base.clone();
    b3[24..28].copy_from_slice(&1u32.to_le_bytes());
    let s3 = b3.clone();
    let mut u3 = len;
    {
        let mut m = FlatMapMut::<u64, Str>::from_region(
            VarRegion::standalone_full(&mut b3, &mut u3).unwrap(),
        );
        assert_eq!(
            m.insert(15, "mid"),
            Err(Error::new(ErrorKind::InvalidBoundary, 24))
        );
    }
    assert_eq!(b3, s3);
    assert_eq!(u3, len);

    // Case 4: count == 0 with trailing garbage bytes (payload_len != 0).
    let mut b4 = vec![0u8; 64];
    b4[4..8].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    let s4 = b4.clone();
    let mut u4 = 8u32;
    {
        let mut m = FlatMapMut::<u64, Str>::from_region(
            VarRegion::standalone_full(&mut b4, &mut u4).unwrap(),
        );
        assert_eq!(
            m.insert(1, "x"),
            Err(Error::new(ErrorKind::InvalidBoundary, 4))
        );
    }
    assert_eq!(b4, s4);
    assert_eq!(u4, 8);
}

#[test]
fn p0_3_flat_map_batch_ops_prevalidate_corrupt_wire_keys_theorem_a() {
    let init: &[(u64, u64)] = &[(10, 100), (20, 200), (30, 300)];
    let len = <FlatMap<u64, u64> as Schema>::measure(&init).unwrap();
    let mut buf = vec![0u8; len as usize + 64];
    <FlatMap<u64, u64> as Schema>::encode(&init, &mut buf[..len as usize]).unwrap();

    // Swap entry 0 and entry 1 so existing wire keys are unsorted: [20, 10, 30].
    let e0: [u8; 16] = buf[4..20].try_into().unwrap();
    let e1: [u8; 16] = buf[20..36].try_into().unwrap();
    buf[4..20].copy_from_slice(&e1);
    buf[20..36].copy_from_slice(&e0);
    let snap = buf.clone();
    let mut used = len;

    // Full validation rejects unsorted wire keys at exact offset 20.
    assert_eq!(
        <FlatMap<u64, u64> as Schema>::validate(&buf[..used as usize]),
        Err(Error::new(ErrorKind::UnsortedKeys, 20))
    );

    {
        let mut m = FlatMapMut::<u64, u64>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        // Unsorted / duplicate / over-capacity batch calls leave all bytes untouched (Theorem A).
        assert_eq!(
            m.extend_sorted(&[(40, 400), (5, 50)]),
            Err(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET))
        );
        assert_eq!(
            m.extend_sorted(&[(5, 50), (30, 300)]),
            Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
        );
        assert_eq!(
            m.remove_sorted(&[20, 10]),
            Err(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET))
        );
    }
    assert_eq!(used, len);
    assert_eq!(buf, snap, "P0-3: batch op mutated map bytes on Err");

    // Also test > 64 entries spread merge + tail append fast path!
    let mut big_buf = vec![0u8; 4096];
    let base_entries: Vec<(u32, u64)> = (0..20u32).map(|i| (i * 10, u64::from(i))).collect();
    let mut big_used = FlatMap::<u32, u64>::measure(&base_entries.as_slice()).unwrap();
    FlatMap::<u32, u64>::encode(&base_entries.as_slice(), &mut big_buf[..big_used as usize])
        .unwrap();
    let spread_entries: Vec<(u32, u64)> = (0..80u32)
        .map(|i| (i * 2 + 1, u64::from(i) + 1000))
        .collect();
    {
        let big_len = big_used;
        let mut m = FlatMapMut::<u32, u64>::from_region(
            VarRegion::standalone(&mut big_buf, &mut big_used, 0, big_len).unwrap(),
        );
        assert_eq!(m.extend_sorted(&spread_entries).unwrap(), 80);
        // Tail append fast path
        assert_eq!(m.extend_sorted(&[(500, 5000), (600, 6000)]).unwrap(), 2);
        assert_eq!(m.len().unwrap(), 102);
        // > 64 removals
        let rm_keys: Vec<u32> = spread_entries.iter().map(|(k, _)| *k).collect();
        assert_eq!(m.remove_sorted(&rm_keys).unwrap(), 80);
        assert_eq!(m.len().unwrap(), 22);
    }
    assert!(FlatMap::<u32, u64>::validate(&big_buf[..big_used as usize]).is_ok());
}

#[test]
fn p1_1_paged_map_and_set_validate_internal_separator_keys() {
    type BoolKey = [bool; 8];
    let to_key = |v: u8| -> BoolKey { core::array::from_fn(|i| ((v >> (7 - i)) & 1) != 0) };

    // Insert sparse even-ish keys so left_max and right_min have a byte gap for a corrupt `0x02` sep!
    let mut mbuf = vec![0u8; 16 * 1024];
    let mut mused = 4u32;
    let _ = blubber_core::paged_map::init_empty(&mut mbuf).unwrap();
    {
        let mut m = PagedMapMut::<BoolKey, u64, 128>::from_region(
            VarRegion::standalone_full(&mut mbuf, &mut mused).unwrap(),
        );
        for v in (0u8..=200).step_by(2) {
            m.upsert(to_key(v), v as u64).unwrap();
        }
        assert_eq!(m.validate_full(), Ok(101));
    }
    assert!(mbuf[0] >= 1, "must promote to Mode 1 with internal page");

    // Find an internal page and corrupt a separator key byte to 0x02 while keeping lex order valid!
    let page_count = u32::from_le_bytes(mbuf[8..12].try_into().unwrap()) as usize;
    let mut corrupted = None;
    for pid in 0..page_count {
        let pb = 16 + pid * 128;
        if mbuf[pb] == blubber_core::paged_map::PAGE_KIND_INTERNAL {
            let off = u16::from_le_bytes([mbuf[pb + 8], mbuf[pb + 9]]) as usize;
            // All inserted keys are even (last bit == 0x00), so setting last byte of separator
            // from 0x00 -> 0x02? Wait: sep must satisfy left_max < sep <= right_min.
            // Since all keys are even, left_max <= right_min - 2. Changing right_min's last byte
            // from 0x00 to 0x02 would make sep > right_min! Instead set sep = left_max with last byte 0x02:
            // Actually, if right_min has bit 1 = 1 and bit 0 = 0 (i.e. `v % 4 == 2`, bytes `..01, 00`),
            // then `..00, 02` is STRICTLY between `..00, 00` (left_max) and `..01, 00` (right_min)!
            let nk = u16::from_le_bytes([mbuf[pb + 2], mbuf[pb + 3]]) as usize;
            for i in 0..nk {
                let s = pb + 8 + i * 8;
                let koff = u16::from_le_bytes([mbuf[s], mbuf[s + 1]]) as usize;
                let key_pos = pb + koff;
                if mbuf[key_pos + 6] == 1 && mbuf[key_pos + 7] == 0 {
                    mbuf[key_pos + 6] = 0;
                    mbuf[key_pos + 7] = 2; // invalid bool! still > (..0,0) and < (..1,0)!
                    corrupted = Some((key_pos + 7) as u32);
                    break;
                }
            }
            if corrupted.is_some() {
                break;
            }
            let _ = off;
        }
    }
    let bad_off = corrupted.expect("expected an internal separator ending in (1, 0)");
    // Core structural tree check passes because lex order holds, while PagedMap::validate catches InvalidBool!
    assert!(
        blubber_core::paged_map::validate_full_tree(&mbuf[..mused as usize], 128, false).is_ok()
    );
    assert_eq!(
        <PagedMap<BoolKey, u64, 128> as Schema>::validate(&mbuf[..mused as usize]),
        Err(Error::new(ErrorKind::InvalidBool, bad_off))
    );

    // Same check on PagedSet<BoolKey, 128>!
    let mut sbuf = vec![0u8; 16 * 1024];
    let mut sused = 4u32;
    let _ = blubber_core::paged_map::init_empty(&mut sbuf).unwrap();
    {
        let mut s = PagedSetMut::<BoolKey, 128>::from_region(
            VarRegion::standalone_full(&mut sbuf, &mut sused).unwrap(),
        );
        for v in (2u8..=254).step_by(4) {
            assert_eq!(s.insert(to_key(v)), Ok(true));
        }
    }
    assert!(sbuf[0] >= 1);
    let spc = u32::from_le_bytes(sbuf[8..12].try_into().unwrap()) as usize;
    let mut s_bad = None;
    for pid in 0..spc {
        let pb = 16 + pid * 128;
        if sbuf[pb] == blubber_core::paged_map::PAGE_KIND_INTERNAL {
            let nk = u16::from_le_bytes([sbuf[pb + 2], sbuf[pb + 3]]) as usize;
            for i in 0..nk {
                let sl = pb + 8 + i * 8;
                let kp = pb + u16::from_le_bytes([sbuf[sl], sbuf[sl + 1]]) as usize;
                if sbuf[kp + 6] == 1 && sbuf[kp + 7] == 0 {
                    sbuf[kp + 6] = 0;
                    sbuf[kp + 7] = 2;
                    s_bad = Some((kp + 7) as u32);
                    break;
                }
            }
            if s_bad.is_some() {
                break;
            }
        }
    }
    let s_bad_off = s_bad.expect("expected PagedSet internal separator ending in (1, 0)");
    assert_eq!(
        <PagedSet<BoolKey, 128> as Schema>::validate(&sbuf[..sused as usize]),
        Err(Error::new(ErrorKind::InvalidBool, s_bad_off))
    );
}

#[test]
fn p1_3_large_str_keys_and_wide_flat_map_keys() {
    // >1024 B Str keys in PagedMap<Str, u64, 4096> and PagedSet<Str, 4096> (zero stack scratch copy).
    let long_key = "k".repeat(1500);
    let mut buf = vec![0u8; 32 * 1024];
    let mut used = 4u32;
    let _ = blubber_core::paged_map::init_empty(&mut buf).unwrap();
    {
        let mut m = PagedMapMut::<Str, u64, 4096>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        m.upsert(&long_key, 777).unwrap();
        assert_eq!(m.get(&long_key), Ok(Some(777)));
        assert_eq!(m.validate_full(), Ok(1));
        assert_eq!(m.remove(&long_key), Ok(true));
        assert_eq!(m.get(&long_key), Ok(None));
    }

    // FlatMap<[u8; 300], Str> removes old [0u8; 260] cap in FlatMapMut::put!
    let mut fbuf = vec![0u8; 4096];
    let mut fused = 4u32;
    let mut k1 = [0u8; 300];
    k1[0] = 1;
    let mut k2 = [0u8; 300];
    k2[0] = 2;
    {
        let mut fm = FlatMapMut::<[u8; 300], Str>::from_region(
            VarRegion::standalone_full(&mut fbuf, &mut fused).unwrap(),
        );
        fm.insert(k2, "second").unwrap();
        fm.insert(k1, "first").unwrap();
        assert_eq!(fm.get(&k1), Ok(Some("first")));
        assert_eq!(fm.get(&k2), Ok(Some("second")));
        assert_eq!(fm.remove(&k1), Ok(true));
        assert_eq!(fm.len(), Ok(1));
    }
    <FlatMap<[u8; 300], Str> as Schema>::validate(&fbuf[..fused as usize]).unwrap();
}

#[test]
fn p2_paged_map_and_set_iter_mode0_mode1_empty_leaf_and_cycle_guard() {
    // 1. PagedMap<Str, u64, 128> Mode 0 -> Mode 1 -> empty middle leaf -> iter() order.
    let mut buf = vec![0u8; 16 * 1024];
    let mut used = 4u32;
    let _ = blubber_core::paged_map::init_empty(&mut buf).unwrap();
    {
        let mut m = PagedMapMut::<Str, u64, 128>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        // Empty Mode 0
        assert!(m.iter().unwrap().next().is_none());
        // Non-empty Mode 0
        m.upsert("b", 2).unwrap();
        m.upsert("a", 1).unwrap();
        let m0: Vec<(&str, u64)> = m.iter().unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(m0, vec![("a", 1), ("b", 2)]);

        // Grow to Mode 1 across many leaves.
        for i in 0..40u32 {
            let k = format!("item-{i:03}");
            m.upsert(&k, i as u64).unwrap();
        }
        // Remove a contiguous block of keys to leave at least one empty middle leaf!
        for i in 10..25u32 {
            let k = format!("item-{i:03}");
            assert_eq!(m.remove(&k), Ok(true));
        }
        let entries: Vec<(&str, u64)> = m.iter().unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(entries.len(), 27);
        assert_eq!(entries[0], ("a", 1));
        assert_eq!(entries[1], ("b", 2));
        assert_eq!(entries[2], ("item-000", 0));
        assert_eq!(entries[12], ("item-025", 25));
        assert_eq!(entries[26], ("item-039", 39));
    }
    assert!(buf[0] >= 1);

    // Corrupt next_leaf to create a cycle -> iter() returns Err(InvalidBoundary) and terminates!
    let mut cyc = buf[..used as usize].to_vec();
    let pc = u32::from_le_bytes(cyc[8..12].try_into().unwrap()) as usize;
    for pid in 0..pc {
        let pb = 16 + pid * 128;
        if cyc[pb] == blubber_core::paged_map::PAGE_KIND_LEAF {
            cyc[pb + 8..pb + 12].copy_from_slice(&(pid as u32).to_le_bytes());
        }
    }
    let cyc_ref = <PagedMap<Str, u64, 128> as Schema>::open_ref(&cyc, 0).unwrap();
    let mut saw_err = false;
    for item in cyc_ref.iter().unwrap() {
        if let Err(e) = item {
            assert!(matches!(
                e,
                Error::Fault {
                    kind: ErrorKind::InvalidBoundary,
                    ..
                }
            ));
            saw_err = true;
            break;
        }
    }
    assert!(saw_err, "cycle guard must detect self-looping next_leaf");

    // 2. PagedSet<u64, 128> Mode 0 & Mode 1 iter()
    let mut sbuf = vec![0u8; 16 * 1024];
    let mut sused = 4u32;
    let _ = blubber_core::paged_map::init_empty(&mut sbuf).unwrap();
    {
        let mut s = PagedSetMut::<u64, 128>::from_region(
            VarRegion::standalone_full(&mut sbuf, &mut sused).unwrap(),
        );
        for i in (0..50u64).rev() {
            assert_eq!(s.insert(i * 3), Ok(true));
        }
        let got: Vec<u64> = s.iter().unwrap().map(|r| r.unwrap()).collect();
        let expected: Vec<u64> = (0..50u64).map(|i| i * 3).collect();
        assert_eq!(got, expected);
    }
    assert!(sbuf[0] >= 1);
}

#[test]
fn p2_root_depth0_extra_dir_run_and_chunked_suffix_restore() {
    // Exercise depth-0 `VarPath::Root { ord: 0, count: 3 }` with `extra = Some(DirRun)`
    // by mutating item 0 of `DeskAccount.orders` (`FlatList<OrderRecord>`, ord 0 of 3) via `set()`
    // (both grow and shrink) while verifying sibling fields (`index`, `footer`) stay intact.
    let mut buf = vec![0u8; 4096];
    let _ = DeskAccount::init(
        &mut buf,
        DeskInit {
            owner: addr(7),
            seq: 11,
            active: true,
            orders: &[
                OrderRecordInit {
                    price: 1,
                    status: None,
                    note: "short",
                },
                OrderRecordInit {
                    price: 2,
                    status: None,
                    note: "second",
                },
            ],
            index: &[("k", 99)],
            footer: "tail-footer-intact",
        },
    )
    .unwrap();
    DeskAccount::edit(&mut buf, |mut acct| {
        let mut orders = FlatListMut::<OrderRecord>::from_region(acct.var_region(0, 3));
        orders.set(
            0,
            OrderRecordInit {
                price: 10,
                status: None,
                note: "much-longer-grown-order-note-payload",
            },
        )?;
        orders.set(
            0,
            OrderRecordInit {
                price: 10,
                status: None,
                note: "s",
            },
        )?;
        Ok(())
    })
    .unwrap();
    let view = AccountView::open_verified::<DeskAccount>(&buf).unwrap();
    let (orders_b, orders_off) = view.read_var_span(0, 3).unwrap();
    let orders_r = <FlatList<OrderRecord> as Schema>::open_ref(orders_b, orders_off).unwrap();
    assert_eq!(orders_r.get(0).unwrap().unwrap().2, "s");
    assert_eq!(orders_r.get(1).unwrap().unwrap().2, "second");
    let (idx_b, idx_off) = view.read_var_span(1, 3).unwrap();
    let idx_r = <PagedMap<Str, u64, 2048> as Schema>::open_ref(idx_b, idx_off).unwrap();
    assert_eq!(idx_r.get("k"), Ok(Some(99)));
    let (foot_b, foot_off) = view.read_var_span(2, 3).unwrap();
    assert_eq!(
        <Str as Schema>::open_ref(foot_b, foot_off).unwrap(),
        "tail-footer-intact"
    );

    // Also test ChunkedList::push failing Capacity with suffix_len > 0 & non-zero spare bytes!
    for spare in [4usize, 64usize] {
        let mut cbuf = vec![0xCCu8; 4 + 20 + spare];
        cbuf[..4].copy_from_slice(&0u32.to_le_bytes()); // empty ChunkedList
        cbuf[4..24].copy_from_slice(b"01234567890123456789"); // 20-byte suffix
        let snap = cbuf.clone();
        let mut used = 24u32;
        let big = "x".repeat(spare + 16);
        let err = {
            let mut cl = ChunkedListMut::<Str, 4>::from_region(
                VarRegion::standalone(&mut cbuf, &mut used, 0, 4).unwrap(),
            );
            cl.push(&big)
        }
        .unwrap_err();
        assert!(matches!(
            err,
            Error::Fault {
                kind: ErrorKind::Capacity,
                ..
            }
        ));
        assert_eq!(used, 24);
        assert_eq!(cbuf, snap, "ChunkedList::push dirtied spare={spare}");
    }
}

#[test]
fn flat_map_index_tail_pop_and_double_ended_iterators() {
    let entries: &[(u32, u64)] = &[(10, 100), (20, 200), (30, 300), (40, 400), (50, 500)];
    let mut buf = vec![0u8; 256];
    let mut used = FlatMap::<u32, u64>::measure(&entries).unwrap();
    FlatMap::<u32, u64>::encode(&entries, &mut buf[..used as usize]).unwrap();

    // O(1) get_by_index / first_key_value / last_key_value + DoubleEndedIterator / nth
    {
        let r = FlatMap::<u32, u64>::open_ref(&buf[..used as usize], 0).unwrap();
        assert_eq!(r.first_key_value().unwrap(), Some((10, 100)));
        assert_eq!(r.last_key_value().unwrap(), Some((50, 500)));
        assert_eq!(r.get_by_index(2).unwrap(), Some((30, 300)));
        assert_eq!(r.get_by_index(5).unwrap(), None);

        let mut it = r.iter().unwrap();
        assert_eq!(it.len(), 5);
        assert_eq!(it.nth(2).unwrap().unwrap(), (30, 300));
        assert_eq!(it.len(), 2);
        assert_eq!(it.next_back().unwrap().unwrap(), (50, 500));
        assert_eq!(it.next_back().unwrap().unwrap(), (40, 400));
        assert!(it.next().is_none());
        assert!(it.next_back().is_none());

        let rev: Vec<_> = r.iter().unwrap().rev().map(|x| x.unwrap()).collect();
        assert_eq!(
            rev,
            vec![(50, 500), (40, 400), (30, 300), (20, 200), (10, 100)]
        );
    }

    // O(1) pop_last_n: 0, partial, clamp to remaining, and empty
    {
        let len = used;
        let mut m = FlatMapMut::<u32, u64>::from_region(
            VarRegion::standalone(&mut buf, &mut used, 0, len).unwrap(),
        );
        assert_eq!(m.pop_last_n(0).unwrap(), 0);
        assert_eq!(m.len().unwrap(), 5);
        assert_eq!(m.pop_last_n(2).unwrap(), 2);
        assert_eq!(m.len().unwrap(), 3);
        assert_eq!(m.last_key_value().unwrap(), Some((30, 300)));
        assert_eq!(m.pop_last_n(10).unwrap(), 3);
        assert_eq!(m.len().unwrap(), 0);
        assert_eq!(m.first_key_value().unwrap(), None);
        assert_eq!(m.last_key_value().unwrap(), None);
        assert_eq!(m.pop_last_n(1).unwrap(), 0);
    }
    assert_eq!(used, 4);
    assert!(FlatMap::<u32, u64>::validate(&buf[..used as usize]).is_ok());
}

#[test]
fn transform_in_place_rejects_bad_schema_and_fixed_length_mismatch() {
    let valid_disc = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut buf = [0u8; 32];
    let snap = buf;

    // InvalidSchema: UNINIT disc, TOMB disc, or min_account_len < 16
    assert_eq!(
        blubber::transform::transform_in_place(&mut buf, 0, 0, 20, &[0u8; 8], 20, true, |_| {}),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        blubber::transform::transform_in_place(&mut buf, 0, 0, 20, &[0xFFu8; 8], 20, true, |_| {}),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        blubber::transform::transform_in_place(&mut buf, 0, 0, 20, &valid_disc, 15, true, |_| {}),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    // is_fixed = true requires used == min_account_len (rejects used > min_account_len)
    assert_eq!(
        blubber::transform::transform_in_place(&mut buf, 0, 4, 20, &valid_disc, 20, true, |_| {}),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    assert_eq!(buf, snap);

    // is_fixed = true succeeds when used == min_account_len
    let used =
        blubber::transform::transform_in_place(&mut buf, 0, 0, 20, &valid_disc, 20, true, |p| {
            p.copy_from_slice(&42u32.to_le_bytes());
        })
        .unwrap();
    assert_eq!(used, 20);
    assert_eq!(&buf[0..8], &valid_disc);
    assert_eq!(&buf[16..20], &42u32.to_le_bytes());
}

#[test]
fn fill_values_strided_iterators_and_batched_str_iterators() {
    // 1. FlatList<u64>::fill + strided DoubleEndedIterator / nth / nth_back
    let mut buf = [0u8; 256];
    let mut used = FlatList::<u64>::measure(&&[10u64, 20, 30, 40, 50][..]).unwrap();
    FlatList::<u64>::encode(&&[10u64, 20, 30, 40, 50][..], &mut buf[..used as usize]).unwrap();
    {
        let mut r = VarRegion::standalone_full(&mut buf, &mut used).unwrap();
        let mut list = FlatListMut::<u64>::from_region(r.rb());
        let forward: Vec<u64> = list.iter().unwrap().map(|v| v.unwrap()).collect();
        assert_eq!(forward, vec![10, 20, 30, 40, 50]);
        let rev: Vec<u64> = list.iter().unwrap().rev().map(|v| v.unwrap()).collect();
        assert_eq!(rev, vec![50, 40, 30, 20, 10]);
        assert_eq!(list.iter().unwrap().nth(2).unwrap().unwrap(), 30);
        assert_eq!(list.iter().unwrap().nth_back(1).unwrap().unwrap(), 40);
        list.fill(777).unwrap();
        let filled: Vec<u64> = list.iter().unwrap().map(|v| v.unwrap()).collect();
        assert_eq!(filled, vec![777; 5]);
    }
    FlatList::<u64>::validate(&buf[..used as usize]).unwrap();

    // 2. FlatMap<Address, u64>::fill_values + values() + shared-prefix 32B key validation
    let make_prefix_key = |w0: u64, w1: u64, w2: u64, w3: u64| -> Address {
        let mut a = [0u8; 32];
        a[0..8].copy_from_slice(&w0.to_be_bytes());
        a[8..16].copy_from_slice(&w1.to_be_bytes());
        a[16..24].copy_from_slice(&w2.to_be_bytes());
        a[24..32].copy_from_slice(&w3.to_be_bytes());
        Address::new_from_array(a)
    };
    let k0 = make_prefix_key(1, 1, 1, 1);
    let k1 = make_prefix_key(1, 1, 1, 2); // shares 24 B
    let k2 = make_prefix_key(1, 1, 2, 0); // shares 16 B
    let k3 = make_prefix_key(1, 2, 0, 0); // shares 8 B
    let k4 = make_prefix_key(2, 0, 0, 0); // differs in first 8 B
    let entries = [(k0, 1u64), (k1, 2), (k2, 3), (k3, 4), (k4, 5)];
    let mut mbuf = [0u8; 512];
    let mut mused = FlatMap::<Address, u64>::measure(&&entries[..]).unwrap();
    FlatMap::<Address, u64>::encode(&&entries[..], &mut mbuf[..mused as usize]).unwrap();
    FlatMap::<Address, u64>::validate(&mbuf[..mused as usize]).unwrap();
    {
        let mut r = VarRegion::standalone_full(&mut mbuf, &mut mused).unwrap();
        let mut map = FlatMapMut::<Address, u64>::from_region(r.rb());
        let vals: Vec<u64> = map.values().unwrap().map(|v| v.unwrap()).collect();
        assert_eq!(vals, vec![1, 2, 3, 4, 5]);
        assert_eq!(map.values().unwrap().nth(3).unwrap().unwrap(), 4);
        assert_eq!(map.values().unwrap().nth_back(1).unwrap().unwrap(), 4);
        map.fill_values(999).unwrap();
        let vals2: Vec<u64> = map.values().unwrap().map(|v| v.unwrap()).collect();
        assert_eq!(vals2, vec![999; 5]);
    }
    // Duplicate and unsorted shared-prefix 32B keys must be rejected by validate_strided_keys
    let mut dup_buf = mbuf[..mused as usize].to_vec();
    dup_buf[4 + 40..4 + 72].copy_from_slice(k0.as_array());
    assert!(matches!(
        FlatMap::<Address, u64>::validate(&dup_buf).unwrap_err(),
        Error::Fault {
            kind: ErrorKind::DuplicateKey,
            ..
        }
    ));
    let mut uns_buf = mbuf[..mused as usize].to_vec();
    uns_buf[4 + 80..4 + 112].copy_from_slice(k0.as_array());
    assert!(matches!(
        FlatMap::<Address, u64>::validate(&uns_buf).unwrap_err(),
        Error::Fault {
            kind: ErrorKind::UnsortedKeys,
            ..
        }
    ));

    // 3. ChunkedList<Str>::iter_str + FlatMap<Address, Str>::iter_str (valid + invalid UTF-8)
    let words: Vec<&str> = (0..40)
        .map(|i| if i % 2 == 0 { "héllo" } else { "world!" })
        .collect();
    let mut cbuf = [0u8; 1024];
    let cused = ChunkedList::<Str>::measure(&words.as_slice()).unwrap() as usize;
    ChunkedList::<Str>::encode(&words.as_slice(), &mut cbuf[..cused]).unwrap();
    ChunkedList::<Str>::validate(&cbuf[..cused]).unwrap();
    let cref = ChunkedList::<Str>::open_ref(&cbuf[..cused], 0).unwrap();
    let got_chunked: Vec<&str> = cref.iter_str().unwrap().map(|r| r.unwrap()).collect();
    assert_eq!(got_chunked, words);
    let mut bad_cbuf = cbuf[..cused].to_vec();
    bad_cbuf[cused - 1] = 0xFF;
    let bad_cref = ChunkedList::<Str>::open_ref(&bad_cbuf, 0).unwrap();
    assert!(bad_cref.iter_str().unwrap().any(|r| r.is_err()));

    let str_entries = [(k0, "alpha"), (k1, "βeta"), (k2, "gamma")];
    let mut sbuf = [0u8; 512];
    let sused = FlatMap::<Address, Str>::measure(&&str_entries[..]).unwrap() as usize;
    FlatMap::<Address, Str>::encode(&&str_entries[..], &mut sbuf[..sused]).unwrap();
    FlatMap::<Address, Str>::validate(&sbuf[..sused]).unwrap();
    let sref = FlatMap::<Address, Str>::open_ref(&sbuf[..sused], 0).unwrap();
    let got_map: Vec<(Address, &str)> = sref.iter_str().unwrap().map(|r| r.unwrap()).collect();
    assert_eq!(got_map, str_entries);
    // Mid-UTF-8-codepoint boundary in FlatMap<Address, Str> rejected by both validate and iter_str
    let mut bad_sbuf = sbuf[..sused].to_vec();
    // "alpha" is 5 bytes, "β" starts at byte 5 (2 bytes: 0xCE 0xB2); set entry 0 end to 6 (mid-codepoint!)
    bad_sbuf[4 + 32..4 + 36].copy_from_slice(&6u32.to_le_bytes());
    assert!(matches!(
        FlatMap::<Address, Str>::validate(&bad_sbuf).unwrap_err(),
        Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        }
    ));
    let bad_sref = FlatMap::<Address, Str>::open_ref(&bad_sbuf, 0).unwrap();
    assert!(matches!(
        bad_sref.iter_str().unwrap().next().unwrap().unwrap_err(),
        Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        }
    ));
}

#[test]
fn red_team_adversarial_regression_tests() {
    // P0-1: ChunkedList<u64>::validate must reject corrupt item lengths (e.g. 3-byte u64).
    let mut cbuf = [0u8; 256];
    let nums = [10u64, 20, 30];
    let cused = ChunkedList::<u64, 4>::measure(&&nums[..]).unwrap() as usize;
    ChunkedList::<u64, 4>::encode(&&nums[..], &mut cbuf[..cused]).unwrap();
    ChunkedList::<u64, 4>::validate(&cbuf[..cused]).unwrap();
    // Corrupt item 0's end boundary in chunk 0 from 8 -> 3 bytes.
    // Layout: [count:4][chunk_count:4] | chunk0: [hdr:2][end0:2][end1:2][payload...]
    let mut bad_item_len = cbuf[..cused].to_vec();
    bad_item_len[8 + 2..8 + 4].copy_from_slice(&3u16.to_le_bytes());
    assert!(matches!(
        ChunkedList::<u64, 4>::validate(&bad_item_len).unwrap_err(),
        Error::Fault {
            kind: ErrorKind::Truncated,
            ..
        }
    ));

    // P0-2: ChunkCursor must validate outer cum_items and reject chunk 0 claiming all items
    // when chunk_count >= 2 (would silently drop trailing chunks).
    let mut mbuf = [0u8; 512];
    let words: [&str; 6] = ["a", "b", "c", "d", "e", "f"];
    let mused = ChunkedList::<Str, 4>::measure(&&words[..]).unwrap() as usize;
    ChunkedList::<Str, 4>::encode(&&words[..], &mut mbuf[..mused]).unwrap();
    // 6 items with B=4 => chunk_count = 2 (chunk0 has 4 items, chunk1 has 2 items).
    // Header: [count=6:4][cc=2:4][cum0=4:4][rel_end0:4] | chunk0... | chunk1...
    let mut bad_cum = mbuf[..mused].to_vec();
    // Corrupt cum0 from 4 -> 5 (mismatches chunk0 header n=4)
    bad_cum[8..12].copy_from_slice(&5u32.to_le_bytes());
    let cref_bad_cum = ChunkedList::<Str, 4>::open_ref(&bad_cum, 0).unwrap();
    assert!(matches!(
        cref_bad_cum.iter().unwrap().next().unwrap().unwrap_err(),
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));
    // Also test corrupting cum0 to 6 (== total_count, violating cum < total_count)
    let mut bad_cum_eq = mbuf[..mused].to_vec();
    bad_cum_eq[8..12].copy_from_slice(&6u32.to_le_bytes());
    let cref_bad_eq = ChunkedList::<Str, 4>::open_ref(&bad_cum_eq, 0).unwrap();
    assert!(matches!(
        cref_bad_eq.iter().unwrap().next().unwrap().unwrap_err(),
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));
    // P1-2: count > chunk_count * max_items must fail in iter() immediately (preventing size_hint OOM)
    let mut inflated = mbuf[..mused].to_vec();
    inflated[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
    let cref_inflated = ChunkedList::<Str, 4>::open_ref(&inflated, 0).unwrap();
    assert!(matches!(
        cref_inflated.iter().err().unwrap(),
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));
    assert!(matches!(
        cref_inflated.iter_str().err().unwrap(),
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));

    // P0-3: FlatMapRef::iter_str must reject trailing unindexed bytes (last_end != payload.len()).
    let entries = [(addr(1), "hi"), (addr(2), "yo")];
    let mut sbuf = [0u8; 256];
    let sused = FlatMap::<Address, Str>::measure(&&entries[..]).unwrap() as usize;
    FlatMap::<Address, Str>::encode(&&entries[..], &mut sbuf[..sused]).unwrap();
    let mut trailing = sbuf[..sused].to_vec();
    trailing.extend_from_slice(b"junk");
    let sref_trailing = FlatMap::<Address, Str>::open_ref(&trailing, 0).unwrap();
    assert!(matches!(
        sref_trailing.iter_str().err().unwrap(),
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));

    // P0-4: FlatMapRef variable-value [0xFF; 4] must never panic on overflow in iter/last/get_by_index.
    let ffff = [0xFFu8; 4];
    let mref = FlatMap::<Address, Str>::open_ref(&ffff, 0).unwrap();
    assert!(mref.iter().is_err());
    assert!(mref.values().is_err());
    assert!(mref.last_key_value().is_err());
    assert!(mref.get_by_index(u32::MAX - 1).is_err());
    // Also FlatListRef::<Str>::iter on [0xFF; 4] must fail cleanly.
    let lref = FlatList::<Str>::open_ref(&ffff, 0).unwrap();
    assert!(lref.iter().is_err());

    // P1-3: validate_var_dir (Str) reports first invalid UTF-8 byte even if a boundary falls on 0x80.
    let mut bad_utf8_and_split = sbuf[..sused].to_vec();
    let pstart = 4 + 2 * (32 + 4);
    bad_utf8_and_split[pstart] = 0x80; // invalid UTF-8 at payload byte 0
    bad_utf8_and_split[pstart + 2] = 0x80; // entry 0 ends at 2, landing on continuation byte
    assert_eq!(
        FlatMap::<Address, Str>::validate(&bad_utf8_and_split).unwrap_err(),
        Error::new(ErrorKind::InvalidUtf8, pstart as u32)
    );

    // P1-3: Mid-codepoint split offset reported at `end` in both ChunkedStrIter and FlatMapStrIter.
    let utf8_entries = [(addr(1), "a"), (addr(2), "β")];
    let mut ubuf = [0u8; 256];
    let uused = FlatMap::<Address, Str>::measure(&&utf8_entries[..]).unwrap() as usize;
    FlatMap::<Address, Str>::encode(&&utf8_entries[..], &mut ubuf[..uused]).unwrap();
    // Payload is "a\xCE\xB2" (3 bytes). Set entry 0 end to 2 (mid-codepoint).
    ubuf[4 + 32..4 + 36].copy_from_slice(&2u32.to_le_bytes());
    let upstart = 4 + 2 * 36;
    let uref = FlatMap::<Address, Str>::open_ref(&ubuf[..uused], 10).unwrap();
    assert_eq!(
        uref.iter_str().unwrap().next().unwrap().unwrap_err(),
        Error::new(ErrorKind::InvalidUtf8, 10 + upstart + 2)
    );

    // Empty fill / fill_values are clean no-ops.
    let mut ebuf = [0u8; 16];
    let mut eused = 4u32;
    {
        let mut r = VarRegion::standalone_full(&mut ebuf, &mut eused).unwrap();
        FlatListMut::<u64>::from_region(r.rb()).fill(42).unwrap();
    }
    {
        let mut r = VarRegion::standalone_full(&mut ebuf, &mut eused).unwrap();
        FlatMapMut::<Address, u64>::from_region(r.rb())
            .fill_values(42)
            .unwrap();
    }
}
