//! Integration tests for Blubber v0.7 handles, unified 3-collection engine (`List`, `Map`, `Set`),
//! narrow<->wide nested `at_mut` promotion/demotion, and zero-heap in-place transforms.

use blubber::collections::{ListMut, ListRef, MapMut, MapRef, SetMut, SetRef};
use blubber::handles::{
    AccountEdit, AncestorScratch, EnumMut, MutFromRegion, OptionMut, RawAccountRef, RecordHandle,
    RecordRegion, StrMut, VarRegion,
};
use blubber::transform::{migrate_from_prefix, transform_in_place, write_migrated_slice};
use blubber::{
    account_discriminator, Account, Address, EnumRule, EnumVariantDesc, Error, ErrorKind, Fixed,
    Kind, List, Map, Result, Schema, Set, Str, StructFieldDesc, WireDescriptor,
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
// 1. Unified List<T>: Flat (u64) & Chunked B=32 (Str)
// ============================================================================

#[test]
fn list_fixed_u64_ops_disjoint_mut_pop_last_n_and_headroom() {
    const { assert!(List::<u64>::IS_FLAT) };
    assert_eq!(List::<u64>::push_bytes(5), Ok(40));
    assert_eq!(List::<u64>::push_var_bytes(8), Ok(8));
    assert_eq!(
        List::<u64>::push_bytes(u32::MAX),
        Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    );

    let mut buf = [0u8; 256];
    let init: &[u64] = &[10, 20, 30];
    let mut used = <List<u64> as Schema>::measure(&init).unwrap();
    assert_eq!(used, 4 + 3 * 8);
    <List<u64> as Schema>::encode(&init, &mut buf[..used as usize]).unwrap();
    <List<u64> as Schema>::validate(&buf[..used as usize]).unwrap();

    let r: ListRef<'_, u64> = <List<u64> as Schema>::open_ref(&buf[..used as usize], 0).unwrap();
    assert_eq!(r.len(), Ok(3));
    assert_eq!(r.is_empty(), Ok(false));
    assert_eq!(r.get(1), Ok(Some(20)));
    assert_eq!(r.get(3), Ok(None));

    {
        let mut list =
            ListMut::<u64>::from_region(VarRegion::standalone_full(&mut buf, &mut used).unwrap());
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
        assert_eq!(list.pop_last_n(1), Ok(1)); // drops 40
        assert_eq!(list.len(), Ok(3));
        list.truncate(2).unwrap();
        assert_eq!(list.len(), Ok(2));

        let items: Vec<u64> = list.iter().unwrap().map(|x| x.unwrap()).collect();
        assert_eq!(items, vec![100, 600]);
        let rev: Vec<u64> = list.iter().unwrap().rev().map(|x| x.unwrap()).collect();
        assert_eq!(rev, vec![600, 100]);

        list.fill(777).unwrap();
        assert_eq!(list.get(0), Ok(Some(777)));
        assert_eq!(list.get(1), Ok(Some(777)));

        assert_eq!(list.pop_last_n(10), Ok(2));
        assert_eq!(list.len(), Ok(0));
        assert_eq!(list.is_empty(), Ok(true));
        assert_eq!(list.pop(), Ok(None));
    }
    assert_eq!(used, 4);
    <List<u64> as Schema>::validate(&buf[..used as usize]).unwrap();
}

#[test]
fn list_var_str_100_items_at_mut_batched_utf8_iter_and_theorem_a() {
    const { assert!(!List::<Str>::IS_FLAT) };
    assert_eq!(List::<Str>::push_var_bytes(16), Ok(90));

    let mut buf = vec![0u8; 8192];
    let empty: &[&str] = &[];
    let mut used = <List<Str> as Schema>::measure(&empty).unwrap();
    assert_eq!(used, 4);
    <List<Str> as Schema>::encode(&empty, &mut buf[..used as usize]).unwrap();

    let mut scratch = AncestorScratch::new();
    {
        let mut list = ListMut::<Str>::from_region(
            VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
        );
        for i in 0..100u32 {
            let s = format!("note-{i:03}");
            list.push(&s).unwrap();
        }
        assert_eq!(list.len(), Ok(100));

        // Auto-batched UTF-8 iter() covers all 4 chunks (32 + 32 + 32 + 4).
        let got: Vec<&str> = list.iter().unwrap().map(|x| x.unwrap()).collect();
        assert_eq!(got.len(), 100);
        assert_eq!(got[0], "note-000");
        assert_eq!(got[32], "note-032");
        assert_eq!(got[99], "note-099");

        // DoubleEndedIterator on chunked List<Str>
        let mut dit = list.iter().unwrap();
        assert_eq!(dit.next().unwrap().unwrap(), "note-000");
        assert_eq!(dit.next_back().unwrap().unwrap(), "note-099");
        assert_eq!(dit.nth_back(1).unwrap().unwrap(), "note-097");
        assert_eq!(dit.len(), 96);

        // set(): equal-length fast path, grow, and shrink across chunks.
        list.set(0, "ITEM-000").unwrap();
        list.set(31, "last-in-chunk-zero-grown-longer").unwrap();
        list.set(64, "x").unwrap();
        list.set(99, "tail-updated-λ").unwrap();
        assert_eq!(list.get(0), Ok(Some("ITEM-000")));
        assert_eq!(list.get(31), Ok(Some("last-in-chunk-zero-grown-longer")));
        assert_eq!(list.get(64), Ok(Some("x")));
        assert_eq!(list.get(99), Ok(Some("tail-updated-λ")));

        // at_mut() descent into chunked List<Str> item 0 -> StrMut with Utf8Boundary check!
        {
            let mut s0 = list.rb().at_mut(0).unwrap();
            assert_eq!(s0.get(), Ok("ITEM-000"));
            s0.rb().append("-λ").unwrap();
            assert_eq!(s0.get(), Ok("ITEM-000-λ"));
            let bad_len = s0.len().unwrap() - 1;
            assert!(matches!(
                s0.truncate(bad_len),
                Err(Error::Fault {
                    kind: ErrorKind::Utf8Boundary,
                    ..
                })
            ));
            s0.truncate(8).unwrap();
            assert_eq!(s0.get(), Ok("ITEM-000"));
        }

        // Remove items from tail, middle, and front chunks.
        list.remove(99).unwrap();
        list.remove(64).unwrap();
        list.remove(0).unwrap();
        assert_eq!(list.len(), Ok(97));
        assert_eq!(list.get(0), Ok(Some("note-001")));
    }
    <List<Str> as Schema>::validate(&buf[..used as usize]).unwrap();

    // Theorem A: insufficient capacity leaves bytes 100% unchanged!
    let mut tight = buf[..used as usize + 3].to_vec();
    let snap = tight.clone();
    let mut tight_used = used;
    {
        let mut list = ListMut::<Str>::from_region(
            VarRegion::standalone_full(&mut tight, &mut tight_used).unwrap(),
        );
        assert!(matches!(
            list.push("too-long-for-3-spare-bytes").unwrap_err(),
            Error::Fault {
                kind: ErrorKind::Capacity,
                ..
            }
        ));
    }
    assert_eq!(tight_used, used);
    assert_eq!(tight, snap);

    // Batched UTF-8 validation & iter() catch a single corrupted byte inside a chunk payload.
    let mut corrupt = buf[..used as usize].to_vec();
    let last_byte = corrupt.len() - 1;
    corrupt[last_byte] = 0xFF;
    assert!(matches!(
        <List<Str> as Schema>::validate(&corrupt),
        Err(Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        })
    ));
    let r = <List<Str> as Schema>::open_ref(&corrupt, 0).unwrap();
    assert!(r.iter().unwrap().any(|item| matches!(
        item,
        Err(Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        })
    )));
}

// ============================================================================
// 2. Unified Map<K, V>: Flat (Fixed, Fixed) & Chunked (Fixed/Var, Var/Fixed, Var/Var)
// ============================================================================

#[test]
fn map_flat_address_u64_batch_ops_disjoint_mut_keys_and_values() {
    const { assert!(Map::<Address, u64>::IS_FLAT) };
    assert_eq!(Map::<Address, u64>::insert_bytes(3), Ok(120));
    assert_eq!(Map::<Address, u64>::insert_var_bytes(32, 8), Ok(40));

    let mut buf = [0u8; 2048];
    let empty: &[(Address, u64)] = &[];
    let mut used = <Map<Address, u64> as Schema>::measure(&empty).unwrap();
    <Map<Address, u64> as Schema>::encode(&empty, &mut buf[..used as usize]).unwrap();

    let mut keys: Vec<Address> = (1u8..=10).map(addr).collect();
    keys.sort();

    {
        let mut map = MapMut::<Address, u64>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        map.insert(&keys[4], 40).unwrap();
        map.insert(&keys[1], 10).unwrap();
        map.insert(&keys[8], 80).unwrap();
        assert_eq!(
            map.insert(&keys[1], 99),
            Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
        );
        assert_eq!(map.upsert(&keys[1], 11), Ok(false));
        assert_eq!(map.upsert(&keys[6], 60), Ok(true));

        let batch = [(keys[0], 0), (keys[2], 20), (keys[5], 50), (keys[9], 90)];
        assert_eq!(map.extend_sorted(&batch), Ok(4));
        assert_eq!(map.len(), Ok(8));

        // extend_sorted rejects duplicate / unsorted with zero writes.
        assert_eq!(
            map.extend_sorted(&[(keys[3], 30), (keys[5], 55)]),
            Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
        );
        assert_eq!(
            map.extend_sorted(&[(keys[7], 70), (keys[3], 30)]),
            Err(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET))
        );

        // get_disjoint_mut by 3 keys simultaneously.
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

        assert_eq!(
            map.remove_sorted(&[keys[1], keys[3], keys[5], keys[8]]),
            Ok(3)
        );
        assert_eq!(map.len(), Ok(5));
        assert_eq!(map.first_key_value(), Ok(Some((keys[0], 1000))));
        assert_eq!(map.last_key_value(), Ok(Some((keys[9], 9000))));
        assert_eq!(map.get_by_index(2), Ok(Some((keys[4], 4000))));
        assert_eq!(map.get_by_index(5), Ok(None));

        let k_vec: Vec<Address> = map.keys().unwrap().map(|k| k.unwrap()).collect();
        assert_eq!(k_vec, vec![keys[0], keys[2], keys[4], keys[6], keys[9]]);
        let v_vec: Vec<u64> = map.values().unwrap().map(|v| v.unwrap()).collect();
        assert_eq!(v_vec, vec![1000, 20, 4000, 60, 9000]);
        assert_eq!(map.values().unwrap().nth_back(1).unwrap().unwrap(), 60);
        assert_eq!(map.keys().unwrap().nth_back(1).unwrap().unwrap(), keys[6]);
    }
    <Map<Address, u64> as Schema>::validate(&buf[..used as usize]).unwrap();

    // Verify DoubleEndedIterator + pop_last_n + fill_values
    {
        let r: MapRef<'_, Address, u64> =
            <Map<Address, u64> as Schema>::open_ref(&buf[..used as usize], 0).unwrap();
        let rev: Vec<(Address, u64)> = r.iter().unwrap().rev().map(|e| e.unwrap()).collect();
        assert_eq!(rev[0], (keys[9], 9000));
        assert_eq!(rev[4], (keys[0], 1000));
    }
    {
        let mut map = MapMut::<Address, u64>::from_region(
            VarRegion::standalone_full(&mut buf, &mut used).unwrap(),
        );
        map.fill_values(42).unwrap();
        assert_eq!(map.get(&keys[4]), Ok(Some(42)));
        assert_eq!(map.pop_last_n(2), Ok(2));
        assert_eq!(map.len(), Ok(3));
        assert_eq!(map.pop_last_n(10), Ok(3));
        assert_eq!(map.len(), Ok(0));
    }
    assert_eq!(used, 4);
}

#[test]
fn map_chunked_all_three_framings_unlimited_init_klen_254_255_and_at_mut() {
    const { assert!(!Map::<u64, Str>::IS_FLAT) };
    const { assert!(!Map::<Str, u64>::IS_FLAT) };
    const { assert!(!Map::<Str, Str>::IS_FLAT) };
    assert_eq!(Map::<u64, Str>::insert_var_bytes(8, 10), Ok(8 + 10 + 74));
    assert_eq!(Map::<Str, u64>::insert_var_bytes(10, 8), Ok(10 + 8 + 74));
    assert_eq!(
        Map::<Str, Str>::insert_var_bytes(254, 10),
        Ok(1 + 254 + 10 + 74)
    );
    assert_eq!(
        Map::<Str, Str>::insert_var_bytes(255, 10),
        Ok(5 + 255 + 10 + 74)
    );

    // 1. Map<u64, Str> (Fixed K, Var V): 0 B framing, 100 items, at_mut StrMut descent
    let mut b1 = vec![0u8; 16 * 1024];
    let init1: Vec<(u64, String)> = (0..80u64).map(|i| (i * 2, format!("val-{i:03}"))).collect();
    let init1_refs: Vec<(u64, &str)> = init1.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut u1 = Map::<u64, Str>::measure(&init1_refs.as_slice()).unwrap();
    Map::<u64, Str>::encode(&init1_refs.as_slice(), &mut b1[..u1 as usize]).unwrap();
    Map::<u64, Str>::validate(&b1[..u1 as usize]).unwrap();

    let mut scratch = AncestorScratch::new();
    {
        let mut m = MapMut::<u64, Str>::from_region(
            VarRegion::standalone_with_scratch(&mut b1, &mut u1, &mut scratch).unwrap(),
        );
        // Insert odd keys across chunk boundaries (triggers chunk splits 32 -> 16 + 17!).
        for i in 0..40u64 {
            let k = i * 2 + 1;
            let v = format!("odd-{k:03}");
            m.insert(&k, &v).unwrap();
        }
        assert_eq!(m.len(), Ok(120));
        assert_eq!(
            m.insert(&10, "dup"),
            Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
        );
        assert_eq!(m.upsert(&10, "updated-10"), Ok(false));
        assert_eq!(m.get(&10), Ok(Some("updated-10")));

        // at_mut descent into chunked Map<u64, Str>
        m.rb().at_mut(&10).unwrap().append("-suffix").unwrap();
        assert_eq!(m.get(&10), Ok(Some("updated-10-suffix")));
        assert_eq!(m.first_key_value(), Ok(Some((0, "val-000"))));
        assert_eq!(m.last_key_value(), Ok(Some((158, "val-079"))));
        assert_eq!(m.get_by_index(10), Ok(Some((10, "updated-10-suffix"))));

        // Remove across chunks
        for i in (0..120u64).step_by(3) {
            let _ = m.remove(&i).unwrap();
        }
    }
    Map::<u64, Str>::validate(&b1[..u1 as usize]).unwrap();

    // 2. Map<Str, u64> (Var K, Fixed V): 0 B framing, unlimited bulk init (>100 items!), at_mut FixedMut!
    let mut b2 = vec![0u8; 16 * 1024];
    let init2: Vec<(String, u64)> = (0..110u64).map(|i| (format!("k-{i:04}"), i * 10)).collect();
    let init2_refs: Vec<(&str, u64)> = init2.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let mut u2 = Map::<Str, u64>::measure(&init2_refs.as_slice()).unwrap();
    Map::<Str, u64>::encode(&init2_refs.as_slice(), &mut b2[..u2 as usize]).unwrap();
    Map::<Str, u64>::validate(&b2[..u2 as usize]).unwrap();
    {
        let mut m =
            MapMut::<Str, u64>::from_region(VarRegion::standalone_full(&mut b2, &mut u2).unwrap());
        assert_eq!(m.len(), Ok(110));
        assert_eq!(m.get("k-0000"), Ok(Some(0)));
        assert_eq!(m.get("k-0032"), Ok(Some(320))); // exact chunk-1 first item early hit!
        assert_eq!(m.get("k-0109"), Ok(Some(1090)));
        assert_eq!(m.get("k-9999"), Ok(None));

        // at_mut on Map<Str, u64> returns FixedMut<'_, u64>!
        {
            let mut vmut = m.rb().at_mut("k-0050").unwrap();
            assert_eq!(vmut.get(), 500);
            vmut.set(555_555);
        }
        assert_eq!(m.get("k-0050"), Ok(Some(555_555)));
        assert_eq!(m.upsert("k-0050-mid", 123), Ok(true));
        assert_eq!(m.remove("k-0000"), Ok(true));
        assert_eq!(m.remove("missing"), Ok(false));
        assert_eq!(m.keys().unwrap().len(), 110);
        assert_eq!(m.values().unwrap().len(), 110);
        assert_eq!(
            m.iter().unwrap().next_back().unwrap().unwrap(),
            ("k-0109", 1090)
        );
    }
    Map::<Str, u64>::validate(&b2[..u2 as usize]).unwrap();

    // 3. Map<Str, Str> (Var K, Var V): 1 B (klen <= 254) vs 5 B (klen >= 255) canonical boundary + at_mut!
    let k254 = "a".repeat(254);
    let k255 = "b".repeat(255);
    let k300 = "c".repeat(300);
    let mut b3 = vec![0u8; 8192];
    let init3: &[(&str, &str)] = &[("", "empty-key"), (&k254, "v254"), (&k255, "v255")];
    let mut u3 = Map::<Str, Str>::measure(&init3).unwrap();
    Map::<Str, Str>::encode(&init3, &mut b3[..u3 as usize]).unwrap();
    Map::<Str, Str>::validate(&b3[..u3 as usize]).unwrap();
    {
        let mut m = MapMut::<Str, Str>::from_region(
            VarRegion::standalone_with_scratch(&mut b3, &mut u3, &mut scratch).unwrap(),
        );
        m.insert(&k300, "v300").unwrap();
        assert_eq!(m.get(""), Ok(Some("empty-key")));
        assert_eq!(m.get(&k254), Ok(Some("v254")));
        assert_eq!(m.get(&k255), Ok(Some("v255")));
        assert_eq!(m.get(&k300), Ok(Some("v300")));
        m.rb()
            .at_mut(&k255)
            .unwrap()
            .append("-grown-in-place")
            .unwrap();
        assert_eq!(m.get(&k255), Ok(Some("v255-grown-in-place")));
        assert_eq!(m.remove(&k254), Ok(true));
    }
    Map::<Str, Str>::validate(&b3[..u3 as usize]).unwrap();

    // Non-canonical 5-byte klen header for klen = 10 (< 255) MUST be rejected!
    let mut bad_klen = Vec::new();
    bad_klen.extend_from_slice(&1u32.to_le_bytes()); // count = 1
    bad_klen.extend_from_slice(&1u32.to_le_bytes()); // chunk_count = 1
    bad_klen.extend_from_slice(&1u16.to_le_bytes()); // chunk hdr: n=1, narrow
    bad_klen.push(0xFF); // non-canonical 5-byte klen prefix
    bad_klen.extend_from_slice(&3u32.to_le_bytes()); // klen = 3 < 255!
    bad_klen.extend_from_slice(b"abcval");
    assert!(matches!(
        Map::<Str, Str>::validate(&bad_klen),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));

    // Cross-chunk duplicate & unsorted keys in chunked Map<Str, u64> MUST be rejected by validate!
    let mut xbuf = vec![0u8; 4096];
    let xkeys: Vec<(String, u64)> = (0..34u64).map(|i| (format!("k-{i:02}"), i)).collect();
    let xrefs: Vec<(&str, u64)> = xkeys.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let xlen = Map::<Str, u64>::measure(&xrefs.as_slice()).unwrap() as usize;
    Map::<Str, u64>::encode(&xrefs.as_slice(), &mut xbuf[..xlen]).unwrap();
    Map::<Str, u64>::validate(&xbuf[..xlen]).unwrap();
    // Chunk 0 has k-00..k-31, chunk 1 starts with k-32. Overwrite chunk 1's first item key from "k-32" -> "k-31" (dup!) and "k-00" (unsorted!).
    let c1_loc = blubber_core::chunked_list::lookup_item(&xbuf[..xlen], 32, 32).unwrap();
    let mut xdup = xbuf[..xlen].to_vec();
    xdup[c1_loc.item_span.start as usize..c1_loc.item_span.start as usize + 4]
        .copy_from_slice(b"k-31");
    assert!(matches!(
        Map::<Str, u64>::validate(&xdup),
        Err(Error::Fault {
            kind: ErrorKind::DuplicateKey,
            ..
        })
    ));
    let mut xuns = xbuf[..xlen].to_vec();
    xuns[c1_loc.item_span.start as usize..c1_loc.item_span.start as usize + 4]
        .copy_from_slice(b"k-00");
    assert!(matches!(
        Map::<Str, u64>::validate(&xuns),
        Err(Error::Fault {
            kind: ErrorKind::UnsortedKeys,
            ..
        })
    ));
}

// ============================================================================
// 3. Unified Set<K>: Flat (Address) & Chunked (Str, byte-identical to List<Str>)
// ============================================================================

#[test]
fn set_fixed_address_and_chunked_str_full_lifecycle() {
    // 1. Flat Set<Address>
    const { assert!(Set::<Address>::IS_FLAT) };
    assert_eq!(Set::<Address>::insert_bytes(4), Ok(128));
    assert_eq!(Set::<Address>::insert_var_bytes(32), Ok(32));

    let mut sbuf = [0u8; 2048];
    let empty: &[Address] = &[];
    let mut sused = <Set<Address> as Schema>::measure(&empty).unwrap();
    <Set<Address> as Schema>::encode(&empty, &mut sbuf[..sused as usize]).unwrap();

    let mut addrs: Vec<Address> = (1u8..=8).map(addr).collect();
    addrs.sort();
    {
        let mut set = SetMut::<Address>::from_region(
            VarRegion::standalone_full(&mut sbuf, &mut sused).unwrap(),
        );
        assert_eq!(set.insert(&addrs[4]), Ok(true));
        assert_eq!(set.insert(&addrs[1]), Ok(true));
        assert_eq!(set.insert(&addrs[4]), Ok(false));
        assert_eq!(
            set.extend_sorted(&[addrs[0], addrs[2], addrs[6], addrs[7]]),
            Ok(4)
        );
        assert_eq!(set.len(), Ok(6));
        assert_eq!(set.first(), Ok(Some(addrs[0])));
        assert_eq!(set.last(), Ok(Some(addrs[7])));
        assert_eq!(set.get_by_index(2), Ok(Some(addrs[2])));
        assert_eq!(set.get_by_index(6), Ok(None));
        assert!(set.contains(&addrs[2]).unwrap());
        assert_eq!(set.remove_sorted(&[addrs[1], addrs[3], addrs[6]]), Ok(2));
        assert_eq!(set.pop_last_n(1), Ok(1)); // drops addrs[7]
        let keys: Vec<Address> = set.iter().unwrap().map(|k| k.unwrap()).collect();
        assert_eq!(keys, vec![addrs[0], addrs[2], addrs[4]]);
    }
    assert_eq!(sused, 4 + 3 * 32);
    <Set<Address> as Schema>::validate(&sbuf[..sused as usize]).unwrap();

    // 2. Chunked Set<Str>: byte-identical to List<Str> + sorted uniqueness + batched UTF-8 iter()!
    const { assert!(!Set::<Str>::IS_FLAT) };
    assert_eq!(Set::<Str>::insert_var_bytes(10), Ok(84));

    let sorted_keys: Vec<String> = (0..75u32).map(|i| format!("member-{i:04}-λ")).collect();
    let sorted_refs: Vec<&str> = sorted_keys.iter().map(String::as_str).collect();
    let set_len = Set::<Str>::measure(&sorted_refs.as_slice()).unwrap() as usize;
    let list_len = List::<Str>::measure(&sorted_refs.as_slice()).unwrap() as usize;
    assert_eq!(set_len, list_len);
    let mut set_enc = vec![0u8; set_len];
    let mut list_enc = vec![0u8; list_len];
    Set::<Str>::encode(&sorted_refs.as_slice(), &mut set_enc).unwrap();
    List::<Str>::encode(&sorted_refs.as_slice(), &mut list_enc).unwrap();
    assert_eq!(
        set_enc, list_enc,
        "Set<Str> must be byte-identical to List<Str>"
    );
    Set::<Str>::validate(&set_enc).unwrap();

    let mut str_set_buf = vec![0u8; 8192];
    str_set_buf[..set_len].copy_from_slice(&set_enc);
    let mut str_set_used = set_len as u32;
    {
        let mut set = SetMut::<Str>::from_region(
            VarRegion::standalone_full(&mut str_set_buf, &mut str_set_used).unwrap(),
        );
        assert_eq!(set.insert("member-0010-λ"), Ok(false));
        assert_eq!(set.insert("aaa-first"), Ok(true));
        assert_eq!(set.insert("zzz-last"), Ok(true));
        assert_eq!(set.len(), Ok(77));
        assert_eq!(set.first(), Ok(Some("aaa-first")));
        assert_eq!(set.last(), Ok(Some("zzz-last")));
        assert_eq!(set.get_by_index(0), Ok(Some("aaa-first")));
        assert_eq!(set.get_by_index(76), Ok(Some("zzz-last")));
        assert_eq!(set.contains("member-0064-λ"), Ok(true));
        assert_eq!(set.remove("member-0032-λ"), Ok(true));
        assert_eq!(set.contains("member-0032-λ"), Ok(false));
        assert_eq!(set.remove("missing"), Ok(false));

        let all: Vec<&str> = set.iter().unwrap().map(|s| s.unwrap()).collect();
        assert_eq!(all.len(), 76);
        assert_eq!(all[0], "aaa-first");
        assert_eq!(all[75], "zzz-last");
        let rev_last = set.iter().unwrap().next_back().unwrap().unwrap();
        assert_eq!(rev_last, "zzz-last");
    }
    Set::<Str>::validate(&str_set_buf[..str_set_used as usize]).unwrap();

    let sr: SetRef<'_, Str> =
        Set::<Str>::open_ref(&str_set_buf[..str_set_used as usize], 0).unwrap();
    assert_eq!(sr.first(), Ok(Some("aaa-first")));
    assert_eq!(sr.last(), Ok(Some("zzz-last")));
}

// ============================================================================
// 4. Narrow <-> Wide (32,767 B) Promotion & Demotion under Nested `at_mut`!
// ============================================================================

#[test]
fn chunked_at_mut_narrow_to_wide_promotion_and_demotion_roundtrip() {
    let mut scratch = AncestorScratch::new();
    let big = "W".repeat(35_000);

    // Case A: Multi-item chunk (`n = 3`) in `List<Str>` crossing 32,767 B up & down via `at_mut`!
    {
        let mut buf = vec![0u8; 48 * 1024];
        let init: &[&str] = &["first", "middle", "last"];
        let mut used = List::<Str>::measure(&init).unwrap();
        List::<Str>::encode(&init, &mut buf[..used as usize]).unwrap();
        {
            let mut list = ListMut::<Str>::from_region(
                VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
            );
            // Grow item 0 past 32,767 B via at_mut -> promotes chunk 0 from narrow (u16) to wide (u32)!
            let mut s0 = list.rb().at_mut(0).unwrap();
            s0.set(&big).unwrap();
            assert_eq!(s0.len(), Ok(35_000));
            // Verify sibling items survive promotion intact!
            assert_eq!(list.get(1), Ok(Some("middle")));
            assert_eq!(list.get(2), Ok(Some("last")));
        }
        List::<Str>::validate(&buf[..used as usize]).unwrap();
        // Verify chunk 0 header now has WIDE_CHUNK_FLAG set!
        let hdr = u16::from_le_bytes([buf[8], buf[9]]);
        assert_ne!(hdr & blubber_core::chunked_list::WIDE_CHUNK_FLAG, 0);

        // Now shrink item 0 back to "small" via at_mut -> demotes chunk 0 from wide back to narrow!
        {
            let mut list = ListMut::<Str>::from_region(
                VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
            );
            let mut s0 = list.rb().at_mut(0).unwrap();
            s0.set("small").unwrap();
            assert_eq!(list.get(0), Ok(Some("small")));
            assert_eq!(list.get(1), Ok(Some("middle")));
            assert_eq!(list.get(2), Ok(Some("last")));
        }
        List::<Str>::validate(&buf[..used as usize]).unwrap();
        let hdr_after = u16::from_le_bytes([buf[8], buf[9]]);
        assert_eq!(hdr_after & blubber_core::chunked_list::WIDE_CHUNK_FLAG, 0);
    }

    // Case B: Single-item chunk (`n = 1`) in `List<Str>` crossing 32,767 B up & down!
    {
        let mut buf = vec![0u8; 48 * 1024];
        let init: &[&str] = &["solo"];
        let mut used = List::<Str>::measure(&init).unwrap();
        List::<Str>::encode(&init, &mut buf[..used as usize]).unwrap();
        {
            let mut list = ListMut::<Str>::from_region(
                VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
            );
            list.rb().at_mut(0).unwrap().set(&big).unwrap();
        }
        List::<Str>::validate(&buf[..used as usize]).unwrap();
        assert_ne!(
            u16::from_le_bytes([buf[8], buf[9]]) & blubber_core::chunked_list::WIDE_CHUNK_FLAG,
            0
        );
        {
            let mut list = ListMut::<Str>::from_region(
                VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
            );
            list.rb().at_mut(0).unwrap().set("tiny").unwrap();
        }
        List::<Str>::validate(&buf[..used as usize]).unwrap();
        assert_eq!(
            u16::from_le_bytes([buf[8], buf[9]]) & blubber_core::chunked_list::WIDE_CHUNK_FLAG,
            0
        );
    }

    // Case C: Nested 2-level `List<List<Str>>` pushing a 35 KB string into inner list (promotes BOTH
    // inner and outer chunks!) and clearing it (demotes BOTH back to narrow!), plus Theorem A on Capacity!
    {
        let mut buf = vec![0u8; 48 * 1024];
        let row0: &[&str] = &["a", "b"];
        let row1: &[&str] = &["c", "d"];
        let init: &[&[&str]] = &[row0, row1];
        let mut used = List::<List<Str>>::measure(&init).unwrap();
        List::<List<Str>>::encode(&init, &mut buf[..used as usize]).unwrap();

        // Theorem A: tight buffer lacks room for +35KB + widen dir_growth -> zero writes!
        let mut tight = buf[..used as usize + 35_000].to_vec(); // missing widen & framing overhead
        let snap = tight.clone();
        let mut tight_used = used;
        {
            let mut outer = ListMut::<List<Str>>::from_region(
                VarRegion::standalone_with_scratch(&mut tight, &mut tight_used, &mut scratch)
                    .unwrap(),
            );
            assert!(matches!(
                outer.rb().at_mut(0).unwrap().push(&big).unwrap_err(),
                Error::Fault {
                    kind: ErrorKind::Capacity,
                    ..
                }
            ));
        }
        assert_eq!(tight_used, used);
        assert_eq!(tight, snap);

        // Full promote + demote roundtrip on 2-level nested `List<List<Str>>`!
        {
            let mut outer = ListMut::<List<Str>>::from_region(
                VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
            );
            outer.rb().at_mut(0).unwrap().push(&big).unwrap();
            assert_eq!(
                outer.get(0).unwrap().unwrap().get(2),
                Ok(Some(big.as_str()))
            );
            assert_eq!(outer.get(1).unwrap().unwrap().get(0), Ok(Some("c")));
            assert_eq!(outer.get(1).unwrap().unwrap().get(1), Ok(Some("d")));
        }
        List::<List<Str>>::validate(&buf[..used as usize]).unwrap();

        {
            let mut outer = ListMut::<List<Str>>::from_region(
                VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
            );
            outer.rb().at_mut(0).unwrap().remove(2).unwrap();
            assert_eq!(outer.get(0).unwrap().unwrap().len(), Ok(2));
            assert_eq!(outer.get(1).unwrap().unwrap().get(1), Ok(Some("d")));
        }
        List::<List<Str>>::validate(&buf[..used as usize]).unwrap();
    }

    // Case D: `Map<Str, Str>` crossing 32,767 B up & down via `at_mut`!
    {
        let mut buf = vec![0u8; 48 * 1024];
        let init: &[(&str, &str)] = &[("alpha", "v1"), ("beta", "v2")];
        let mut used = Map::<Str, Str>::measure(&init).unwrap();
        Map::<Str, Str>::encode(&init, &mut buf[..used as usize]).unwrap();
        {
            let mut m = MapMut::<Str, Str>::from_region(
                VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
            );
            m.rb().at_mut("alpha").unwrap().set(&big).unwrap();
            assert_eq!(m.get("alpha"), Ok(Some(big.as_str())));
            assert_eq!(m.get("beta"), Ok(Some("v2")));
        }
        Map::<Str, Str>::validate(&buf[..used as usize]).unwrap();
        {
            let mut m = MapMut::<Str, Str>::from_region(
                VarRegion::standalone_with_scratch(&mut buf, &mut used, &mut scratch).unwrap(),
            );
            m.rb().at_mut("alpha").unwrap().set("v1-shrunk").unwrap();
            assert_eq!(m.get("alpha"), Ok(Some("v1-shrunk")));
            assert_eq!(m.get("beta"), Ok(Some("v2")));
        }
        Map::<Str, Str>::validate(&buf[..used as usize]).unwrap();
    }
}

// ============================================================================
// 5. 4-Hop Chained `.rb()` Zero-`into_*` Edits, Typed `EnumMut`, & Sibling Growable
// ============================================================================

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
        StructFieldDesc::new("tags", List::<Str>::WIRE_DESCRIPTOR),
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
                <List<Str> as Schema>::validate(&payload[end0..])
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
                let t = <List<Str> as Schema>::measure(tags)?;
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
                let t = <List<Str> as Schema>::measure(tags)? as usize;
                dst[0] = 1;
                filled_qty.encode_into(&mut dst[1..9]);
                dst[9..13].copy_from_slice(&(m as u32).to_le_bytes());
                <Str as Schema>::encode(memo, &mut dst[13..13 + m])?;
                <List<Str> as Schema>::encode(tags, &mut dst[13 + m..13 + m + t])?;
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
                    <List<Str> as Schema>::open_ref(&payload[end0..], base + 13 + end0 as u32)?;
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
        StructFieldDesc::new("orders", List::<OrderRecord>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("index", Map::<Str, u64>::WIRE_DESCRIPTOR),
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
    type Ref<'a> = RawAccountRef<'a>;
    type Mut<'a> = AccountEdit<'a>;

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
        <List<OrderRecord> as Schema>::validate(&pay[..e0]).map_err(|e| e.rebase(49))?;
        <Map<Str, u64> as Schema>::validate(&pay[e0..e1]).map_err(|e| e.rebase(49 + e0 as u32))?;
        <Str as Schema>::validate(&pay[e1..]).map_err(|e| e.rebase(49 + e1 as u32))?;
        Ok(())
    }

    fn measure(init: &Self::Init<'_>) -> Result<u32> {
        let o = <List<OrderRecord> as Schema>::measure(&init.orders)?;
        let m = <Map<Str, u64> as Schema>::measure(&init.index)?;
        let f = <Str as Schema>::measure(&init.footer)?;
        Ok(41 + 8 + o + m + f)
    }

    fn encode(init: &Self::Init<'_>, dst: &mut [u8]) -> Result<()> {
        let o = <List<OrderRecord> as Schema>::measure(&init.orders)? as usize;
        let m = <Map<Str, u64> as Schema>::measure(&init.index)? as usize;
        let f = <Str as Schema>::measure(&init.footer)? as usize;
        init.owner.encode_into(&mut dst[0..32]);
        init.seq.encode_into(&mut dst[32..40]);
        init.active.encode_into(&mut dst[40..41]);
        dst[41..45].copy_from_slice(&(o as u32).to_le_bytes());
        dst[45..49].copy_from_slice(&((o + m) as u32).to_le_bytes());
        <List<OrderRecord> as Schema>::encode(&init.orders, &mut dst[49..49 + o])?;
        <Map<Str, u64> as Schema>::encode(&init.index, &mut dst[49 + o..49 + o + m])?;
        <Str as Schema>::encode(&init.footer, &mut dst[49 + o + m..49 + o + m + f])?;
        Ok(())
    }

    fn open_ref<'a>(_bytes: &'a [u8], _base: u32) -> Result<RawAccountRef<'a>> {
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

    fn open_mut<'a>(bytes: &'a mut [u8], used_len: &'a mut u32) -> Result<AccountEdit<'a>> {
        AccountEdit::open_mut::<Self>(bytes, used_len)
    }
}

#[test]
fn four_hop_chained_rb_zero_into_edits_enum_mut_and_middle_chunked_map() {
    assert_eq!(Str::delta_bytes(5u32, 12u32), 7u32);
    assert_eq!(Str::delta_bytes(12u32, 5u32), 0u32);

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

    DeskAccount::edit(&mut buf, |mut acct| {
        acct.write_fixed::<u64>(32, 42);
        assert_eq!(acct.read_fixed::<u64>(32), 42);
        assert_eq!(acct.read_fixed::<bool>(40), Ok(true));

        let mut orders = ListMut::<OrderRecord>::from_region(acct.var_region(0, 3));
        let mut ord0 = orders.rb().at_mut(0)?;
        ord0.write_fixed::<u64>(0, 150);

        let mut opt_status = OptionMut::<OrderStatus>::from_region(ord0.rb().var_field(0)?);
        assert_eq!(opt_status.is_some(), Ok(true));

        {
            let enum_mut = opt_status.rb().some_mut()?.unwrap();
            assert_eq!(enum_mut.tag(), Ok(1));
            let mut fill = enum_mut.as_variant_record(1, 8, 2)?.unwrap();
            fill.write_fixed::<u64>(0, 75);
            StrMut::from_region(fill.rb().var_field(0)?).set("partially-filled-v2")?;
            ListMut::<Str>::from_region(fill.rb().var_field(1)?).push("maker")?;
            ListMut::<Str>::from_region(fill.rb().var_field(1)?).push("rebate")?;
            assert_eq!(fill.read_fixed::<u64>(0), 75);
        }

        StrMut::from_region(ord0.rb().var_field(1)?).append("-done")?;

        {
            let mut ord1 = orders.rb().at_mut(1)?;
            let mut st1 = OptionMut::<OrderStatus>::from_region(ord1.rb().var_field(0)?);
            assert_eq!(st1.is_some(), Ok(false));
            // OptionMut::set and set_some by value!
            st1.set_some(OrderStatusInit::Open)?;
            let mut em1 = st1.rb().some_mut()?.unwrap();
            assert_eq!(em1.tag(), Ok(0));
            assert!(em1.rb().as_variant_record(1, 8, 2)?.is_none());
            em1.set(&OrderStatusInit::PartialFill {
                filled_qty: 9,
                memo: "switched",
                tags: &[],
            })?;
        }

        // Grow middle field `index: Map<Str, u64>` across multiple chunks with trailing `footer`!
        let mut idx_map = MapMut::<Str, u64>::from_region(acct.var_region(1, 3));
        for i in 1..90u32 {
            let k = format!("sym-{i:04}");
            idx_map.upsert(&k, i as u64 * 7)?;
        }
        assert_eq!(idx_map.len(), Ok(90));

        let mut footer = StrMut::from_region(acct.var_region(2, 3));
        assert_eq!(footer.get(), Ok("tail-sentinel"));
        footer.set("tail-SENTINEL")?;
        Ok(())
    })
    .unwrap();

    let view = RawAccountRef::open_verified::<DeskAccount>(&buf).unwrap();
    assert_eq!(view.edit_gen(), 1);
    assert_eq!(view.read_fixed::<Address>(0), addr(7));
    assert_eq!(view.read_fixed::<u64>(32), 42);
    assert_eq!(view.read_fixed::<bool>(40), Ok(true));
    assert_eq!(view.spare_len(), (buf.len() as u32) - view.used_len());

    let (ord_bytes, ord_base) = view.read_var_span(0, 3).unwrap();
    let ord_ref = <List<OrderRecord> as Schema>::open_ref(ord_bytes, ord_base).unwrap();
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
    let idx_ref = <Map<Str, u64> as Schema>::open_ref(idx_bytes, idx_base).unwrap();
    assert_eq!(idx_ref.get("sym-0077"), Ok(Some(77 * 7)));

    let (foot_bytes, foot_base) = view.read_var_span(2, 3).unwrap();
    assert_eq!(
        <Str as Schema>::open_ref(foot_bytes, foot_base),
        Ok("tail-SENTINEL")
    );

    // Standalone AccountEdit commits `used_len` cleanly on Drop!
    {
        let mut edit = AccountEdit::open_verified::<DeskAccount>(&mut buf).unwrap();
        edit.write_fixed::<u64>(32, 99);
        StrMut::from_region(edit.var_region(2, 3))
            .append("-extended")
            .unwrap();
        assert_eq!(edit.bump_edit_gen(), 2);
    }
    let v2 = RawAccountRef::open_verified::<DeskAccount>(&buf).unwrap();
    assert_eq!(v2.read_fixed::<u64>(32), 99);
    assert_eq!(v2.edit_gen(), 2);
    let (f2, fb2) = v2.read_var_span(2, 3).unwrap();
    assert_eq!(
        <Str as Schema>::open_ref(f2, fb2),
        Ok("tail-SENTINEL-extended")
    );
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
    type Ref<'a> = RawAccountRef<'a>;
    type Mut<'a> = AccountEdit<'a>;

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

    fn open_ref<'a>(_bytes: &'a [u8], _base: u32) -> Result<RawAccountRef<'a>> {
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

    fn open_mut<'a>(bytes: &'a mut [u8], used_len: &'a mut u32) -> Result<AccountEdit<'a>> {
        AccountEdit::open_mut::<Self>(bytes, used_len)
    }
}

#[test]
fn transform_in_place_migrate_from_prefix_and_write_migrated_slice_theorem_a() {
    let legacy_tag = *b"OLD1";
    let payload = b"preserved-suffix-hello-solana";
    let mut buf = [0u8; 128];
    buf[0..4].copy_from_slice(&legacy_tag);
    42u64.encode_into(&mut buf[4..12]);
    buf[12..12 + payload.len()].copy_from_slice(payload);
    let old_used = (12 + payload.len()) as u32;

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
    let view = RawAccountRef::open_verified::<MigratedAccount>(&buf).unwrap();
    assert_eq!(view.read_fixed::<u64>(0), 42);
    assert_eq!(view.read_fixed::<u64>(8), 777);
    let (memo_bytes, memo_base) = view.read_var_span(0, 1).unwrap();
    assert_eq!(
        <Str as Schema>::open_ref(memo_bytes, memo_base),
        Ok("preserved-suffix-hello-solana")
    );

    // Shrinking prefix via transform_in_place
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
    let sv = RawAccountRef::open_verified::<MigratedAccount>(&shrink_buf).unwrap();
    assert_eq!(sv.read_fixed::<u64>(0), 11);
    assert_eq!(sv.read_fixed::<u64>(8), 22);
    assert_eq!(sv.read_var_span(0, 1).unwrap().0, payload);

    // write_migrated_slice + Capacity + tombstone
    let mut legacy = [0x55u8; 64];
    let wrote = write_migrated_slice::<MigratedAccount>(&mut legacy, (5, 9, "fresh-v2")).unwrap();
    assert_eq!(wrote, 32 + 8);
    let wv = RawAccountRef::open_verified::<MigratedAccount>(&legacy).unwrap();
    assert_eq!(wv.read_fixed::<u64>(0), 5);
    assert_eq!(wv.read_fixed::<u64>(8), 9);
    assert_eq!(wv.read_var_span(0, 1).unwrap().0, b"fresh-v2");

    let mut short = [0x33u8; 34];
    let short_snap = short;
    assert_eq!(
        write_migrated_slice::<MigratedAccount>(&mut short, (1, 2, "too-long")),
        Err(Error::new(ErrorKind::Capacity, 40))
    );
    assert_eq!(short, short_snap);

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

#[test]
fn transform_in_place_rejects_bad_schema_and_fixed_length_mismatch() {
    let valid_disc = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut buf = [0u8; 32];
    let snap = buf;

    assert_eq!(
        transform_in_place(&mut buf, 0, 0, 20, &[0u8; 8], 20, true, |_| {}),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        transform_in_place(&mut buf, 0, 0, 20, &[0xFFu8; 8], 20, true, |_| {}),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        transform_in_place(&mut buf, 0, 0, 20, &valid_disc, 15, true, |_| {}),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        transform_in_place(&mut buf, 0, 4, 20, &valid_disc, 20, true, |_| {}),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    assert_eq!(buf, snap);

    let used = transform_in_place(&mut buf, 0, 0, 20, &valid_disc, 20, true, |p| {
        p.copy_from_slice(&42u32.to_le_bytes());
    })
    .unwrap();
    assert_eq!(used, 20);
    assert_eq!(&buf[0..8], &valid_disc);
    assert_eq!(&buf[16..20], &42u32.to_le_bytes());
}

// ============================================================================
// 7. Adversarial & Hardening Regressions
// ============================================================================

#[test]
fn adversarial_regressions_preflight_batch_and_chunk_cursor() {
    // 1. Corrupt ancestor dir with spare == 0: shrink op MUST fail BEFORE writing!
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
    let mut buf = tmp[..used as usize].to_vec();
    buf[61..65].copy_from_slice(&0u32.to_le_bytes());
    let snap = buf.clone();
    let err = DeskAccount::edit(&mut buf, |mut acct| {
        let mut m = MapMut::<Str, u64>::from_region(acct.var_region(1, 3));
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
    assert_eq!(buf, snap);

    // 2. List<Str> push failing Capacity with suffix_len > 0 & non-zero spare bytes never dirties spare!
    for spare in [4usize, 64usize] {
        let mut cbuf = vec![0xCCu8; 4 + 20 + spare];
        cbuf[..4].copy_from_slice(&0u32.to_le_bytes());
        cbuf[4..24].copy_from_slice(b"01234567890123456789");
        let snap = cbuf.clone();
        let mut cused = 24u32;
        let big = "x".repeat(spare + 16);
        let err = {
            let mut cl = ListMut::<Str>::from_region(
                VarRegion::standalone(&mut cbuf, &mut cused, 0, 4).unwrap(),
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
        assert_eq!(cused, 24);
        assert_eq!(cbuf, snap);
    }

    // 3. >64 entries extend_sorted + remove_sorted on flat Map<u32, u64>
    let mut big_buf = vec![0u8; 4096];
    let base_entries: Vec<(u32, u64)> = (0..20u32).map(|i| (i * 10, u64::from(i))).collect();
    let mut big_used = Map::<u32, u64>::measure(&base_entries.as_slice()).unwrap();
    Map::<u32, u64>::encode(&base_entries.as_slice(), &mut big_buf[..big_used as usize]).unwrap();
    let spread_entries: Vec<(u32, u64)> = (0..80u32)
        .map(|i| (i * 2 + 1, u64::from(i) + 1000))
        .collect();
    {
        let big_len = big_used;
        let mut m = MapMut::<u32, u64>::from_region(
            VarRegion::standalone(&mut big_buf, &mut big_used, 0, big_len).unwrap(),
        );
        assert_eq!(m.extend_sorted(&spread_entries).unwrap(), 80);
        assert_eq!(m.extend_sorted(&[(500, 5000), (600, 6000)]).unwrap(), 2);
        assert_eq!(m.len().unwrap(), 102);
        let rm_keys: Vec<u32> = spread_entries.iter().map(|(k, _)| *k).collect();
        assert_eq!(m.remove_sorted(&rm_keys).unwrap(), 80);
        assert_eq!(m.len().unwrap(), 22);
    }
    Map::<u32, u64>::validate(&big_buf[..big_used as usize]).unwrap();

    // 4. ChunkCursor rejects corrupt cum_items & inflated count (size_hint OOM guard)
    let words: Vec<String> = (0..40).map(|i| format!("w{i}")).collect();
    let wrefs: Vec<&str> = words.iter().map(String::as_str).collect();
    let wlen = List::<Str>::measure(&wrefs.as_slice()).unwrap() as usize;
    let mut wbuf = vec![0u8; wlen];
    List::<Str>::encode(&wrefs.as_slice(), &mut wbuf).unwrap();
    let mut bad_cum = wbuf.clone();
    bad_cum[8..12].copy_from_slice(&33u32.to_le_bytes()); // chunk 0 has 32 items, cum claims 33
    let r_bad_cum = List::<Str>::open_ref(&bad_cum, 0).unwrap();
    assert!(matches!(
        r_bad_cum.iter().unwrap().next().unwrap().unwrap_err(),
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));
    let mut inflated = wbuf.clone();
    inflated[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
    let r_infl = List::<Str>::open_ref(&inflated, 0).unwrap();
    assert!(matches!(
        r_infl.iter().err().unwrap(),
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));

    // 5. [0xFF; 4] corrupt header never panics on overflow in iter / last / get_by_index
    let ffff = [0xFFu8; 4];
    let mref = Map::<Address, Str>::open_ref(&ffff, 0).unwrap();
    assert!(mref.iter().is_err());
    assert!(mref.values().is_err());
    assert!(mref.keys().is_err());
    assert!(mref.last_key_value().is_err());
    assert!(mref.get_by_index(u32::MAX - 1).is_err());
    let lref = List::<Str>::open_ref(&ffff, 0).unwrap();
    assert!(lref.iter().is_err());
    let sref = Set::<Str>::open_ref(&ffff, 0).unwrap();
    assert!(sref.iter().is_err());

    // 6. Wide fixed key [u8; 300] works in Map<[u8; 300], Str>
    let mut fbuf = vec![0u8; 4096];
    let mut fused = 4u32;
    let mut k1 = [0u8; 300];
    k1[0] = 1;
    let mut k2 = [0u8; 300];
    k2[0] = 2;
    {
        let mut fm = MapMut::<[u8; 300], Str>::from_region(
            VarRegion::standalone_full(&mut fbuf, &mut fused).unwrap(),
        );
        fm.insert(&k2, "second").unwrap();
        fm.insert(&k1, "first").unwrap();
        assert_eq!(fm.get(&k1), Ok(Some("first")));
        assert_eq!(fm.get(&k2), Ok(Some("second")));
        assert_eq!(fm.remove(&k1), Ok(true));
        assert_eq!(fm.len(), Ok(1));
    }
    Map::<[u8; 300], Str>::validate(&fbuf[..fused as usize]).unwrap();

    // 7. Large (>1024 B) Str keys in Map<Str, u64> and Set<Str>
    let long_key = "k".repeat(1500);
    let mut lbuf = vec![0u8; 8192];
    let mut lused = 4u32;
    {
        let mut m = MapMut::<Str, u64>::from_region(
            VarRegion::standalone_full(&mut lbuf, &mut lused).unwrap(),
        );
        m.upsert(&long_key, 777).unwrap();
        assert_eq!(m.get(&long_key), Ok(Some(777)));
        assert_eq!(m.remove(&long_key), Ok(true));
        assert_eq!(m.get(&long_key), Ok(None));
    }
    Map::<Str, u64>::validate(&lbuf[..lused as usize]).unwrap();

    // 8. Mid-UTF-8-codepoint boundary in List<Str> rejected by validate & iter()
    let mut ubuf = [0u8; 128];
    let uinit: &[&str] = &["a", "β"];
    let uused = List::<Str>::measure(&uinit).unwrap() as usize;
    List::<Str>::encode(&uinit, &mut ubuf[..uused]).unwrap();
    // Chunk 0: [hdr: 2][end0: 2] at offset 8..12. "a" is 1 B, "β" is 2 B (0xCE, 0xB2).
    // Set end0 = 2 (splits inside 'β'!).
    ubuf[10..12].copy_from_slice(&2u16.to_le_bytes());
    assert!(matches!(
        List::<Str>::validate(&ubuf[..uused]),
        Err(Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        })
    ));
    let uref = List::<Str>::open_ref(&ubuf[..uused], 10).unwrap();
    assert!(matches!(
        uref.iter().unwrap().next().unwrap().unwrap_err(),
        Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        }
    ));

    // 9. Empty fill / fill_values are clean no-ops; OptionMut::set by value works.
    let mut ebuf = [0u8; 16];
    let mut eused = 4u32;
    {
        let mut r = VarRegion::standalone_full(&mut ebuf, &mut eused).unwrap();
        ListMut::<u64>::from_region(r.rb()).fill(42).unwrap();
    }
    {
        let mut r = VarRegion::standalone_full(&mut ebuf, &mut eused).unwrap();
        MapMut::<Address, u64>::from_region(r.rb())
            .fill_values(42)
            .unwrap();
    }
    let mut obuf = [0u8; 32];
    let mut oused = 1u32;
    {
        let mut o = OptionMut::<Str>::from_region(
            VarRegion::standalone_full(&mut obuf, &mut oused).unwrap(),
        );
        o.set(Some("hello")).unwrap();
        assert_eq!(o.get(), Ok(Some("hello")));
        o.set(None).unwrap();
        assert_eq!(o.get(), Ok(None));
    }

    // 10. Verify addr_u16 helper works on 50-key flat Map<Address, u64>
    let mut abuf = vec![0u8; 4096];
    let mut aused = 4u32;
    {
        let mut m = MapMut::<Address, u64>::from_region(
            VarRegion::standalone_full(&mut abuf, &mut aused).unwrap(),
        );
        for i in 0..50u16 {
            m.upsert(&addr_u16(i), i as u64 * 10).unwrap();
        }
        assert_eq!(m.len(), Ok(50));
        assert_eq!(m.get(&addr_u16(42)), Ok(Some(420)));
    }
    Map::<Address, u64>::validate(&abuf[..aused as usize]).unwrap();
}

#[blubber::record]
struct R1Task {
    id: u64,
    body: Str,
    note: Str,
}

#[blubber::account]
struct R1Board {
    tasks: List<R1Task>,
    nested_maps: List<Map<u64, u64>>,
}

#[test]
fn red_team_r1_soundness_regressions() {
    // P0-1 + P0-3: RecordRegion::live_start + VarPath::Nested.rb() + AncestorRun::Dir::payload_tail
    // across narrow -> wide -> narrow chunk transitions with multiple variable fields!
    let mut buf = vec![0u8; 96_000];
    let tasks_init = [
        R1TaskInit {
            id: 1,
            body: "b0",
            note: "n0",
        },
        R1TaskInit {
            id: 2,
            body: "b1",
            note: "n1",
        },
    ];
    let maps_init: [&[(u64, u64)]; 2] = [&[(10u64, 100u64)][..], &[(20u64, 200u64)][..]];
    R1Board::init(
        &mut buf,
        R1BoardInit {
            tasks: &tasks_init,
            nested_maps: &maps_init,
        },
    )
    .unwrap();

    let big = "x".repeat(40_000);
    R1Board::edit(&mut buf, |mut b| {
        let mut task = b.tasks().at_mut(0)?;
        assert_eq!(task.rb().id(), 1);
        // Widen chunk 0 via nested record field setter (uses rb() + Dir ancestor!)
        task.set_body(&big)?;
        // Immediately read & write fixed field on the SAME live RecordHandle (P0-1!)
        assert_eq!(task.rb().id(), 1);
        task.set_id(42);
        // Mutate second variable field while chunk 0 is wide (P0-3!)
        task.set_note("note-wide")?;
        // Shrink chunk 0 back below 32_767 B -> triggers Verus narrow_chunk_in_place demotion!
        task.set_body("small")?;
        assert_eq!(task.rb().id(), 42);
        // Mutate second variable field AFTER demotion (P0-3 payload_tail underflow regression!)
        task.set_note("note-narrow")?;
        assert_eq!(task.get()?.body()?, "small");
        assert_eq!(task.get()?.note()?, "note-narrow");
        Ok(())
    })
    .unwrap();
    {
        let r = R1Board::open_verified(&buf).unwrap();
        let t0 = r.tasks().unwrap().get(0).unwrap().unwrap();
        assert_eq!(t0.id(), 42);
        assert_eq!(t0.body().unwrap(), "small");
        assert_eq!(t0.note().unwrap(), "note-narrow");
        let t1 = r.tasks().unwrap().get(1).unwrap().unwrap();
        assert_eq!(t1.id(), 2);
        assert_eq!(t1.body().unwrap(), "b1");
        assert_eq!(t1.note().unwrap(), "n1");
    }

    // P0-2: fixed_sorted_extend_batch nested inside a narrow chunk crossing 32_767 B
    let batch: Vec<(u64, u64)> = (100..2300u64).map(|k| (k, k * 3)).collect(); // 2200 * 16 = 35_200 B!
    R1Board::edit(&mut buf, |mut b| {
        let mut inner = b.nested_maps().at_mut(0)?;
        let added = inner.extend_sorted(&batch)?;
        assert_eq!(added, 2200);
        assert_eq!(inner.get(&10)?, Some(100));
        assert_eq!(inner.get(&2299)?, Some(2299 * 3));
        Ok(())
    })
    .unwrap();
    R1Board::open_verified(&buf).unwrap();

    // P0-4: Theorem A (zero writes on Err) when narrow -> wide pre_widen fails Capacity
    let used_before = RawAccountRef::open_verified::<R1Board>(&buf)
        .unwrap()
        .used_len() as usize;
    let mut tight = buf[..used_before + 35_000].to_vec(); // not enough for 40_000 + dir growth
    let snap = tight.clone();
    let err = R1Board::edit(&mut tight, |mut b| {
        b.tasks().at_mut(0)?.set_body(&big)?;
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
    assert_eq!(tight, snap);
    R1Board::open_verified(&tight).unwrap();

    // P0-5: ListIter<Str>::nth and SetIter<Str>::nth across chunk 0 and chunk 1!
    let words: Vec<String> = (0..40).map(|i| format!("w{i:02}")).collect();
    let wrefs: Vec<&str> = words.iter().map(String::as_str).collect();
    let wlen = List::<Str>::measure(&wrefs.as_slice()).unwrap() as usize;
    let mut wbuf = vec![0u8; wlen];
    List::<Str>::encode(&wrefs.as_slice(), &mut wbuf).unwrap();
    let lref = List::<Str>::open_ref(&wbuf, 0).unwrap();
    assert_eq!(lref.iter().unwrap().nth(1).unwrap().unwrap(), "w01");
    let mut it = lref.iter().unwrap();
    assert_eq!(it.next().unwrap().unwrap(), "w00");
    assert_eq!(it.nth(32).unwrap().unwrap(), "w33"); // crosses from chunk 0 -> chunk 1!
    assert_eq!(it.next().unwrap().unwrap(), "w34");

    let slen = Set::<Str>::measure(&wrefs.as_slice()).unwrap() as usize;
    let mut sbuf = vec![0u8; slen];
    Set::<Str>::encode(&wrefs.as_slice(), &mut sbuf).unwrap();
    let sref = Set::<Str>::open_ref(&sbuf, 0).unwrap();
    assert_eq!(sref.iter().unwrap().nth(1).unwrap().unwrap(), "w01");
    let mut sit = sref.iter().unwrap();
    assert_eq!(sit.next().unwrap().unwrap(), "w00");
    assert_eq!(sit.nth(32).unwrap().unwrap(), "w33");

    // P1-1: Multi-step Account::edit syncs bytes[8..12] when op 1 grows and op 2 returns Err
    let mut mbuf = vec![0u8; 4096];
    let initial_used = R1Board::init(
        &mut mbuf,
        R1BoardInit {
            tasks: &tasks_init,
            nested_maps: &maps_init,
        },
    )
    .unwrap();
    let err = R1Board::edit(&mut mbuf, |mut b| {
        b.tasks().push(R1TaskInit {
            id: 99,
            body: "persisted-before-err",
            note: "n99",
        })?;
        Err::<(), Error>(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    })
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Fault {
            kind: ErrorKind::Capacity,
            ..
        }
    ));
    let synced_used = RawAccountRef::open_verified::<R1Board>(&mbuf)
        .unwrap()
        .used_len();
    assert!(synced_used > initial_used);
}

#[blubber::account]
struct R2Nested {
    groups: List<List<Str>>,
}

#[test]
fn red_team_r2_soundness_regressions() {
    // R2 P0-1: 2-level nested List<List<Str>> where outer narrow chunk (n = 3, dg = 4) widens
    // while inner narrow chunk (n = 2, payload = 32_744 + 22 = 32_766 <= 32_767) stays narrow!
    // Without per-level delta preflight, inner_end[0] + running_delta = 32_744 + 26 = 32_770 > 32_767
    // falsely rejected with ArithmeticOverflow.
    let mut buf = vec![0u8; 40_000];
    let s0 = "a".repeat(32_744);
    let inner_a: [&str; 2] = [&s0, ""];
    let groups_3: [&[&str]; 3] = [&inner_a, &[], &[]];
    R2Nested::init(&mut buf, R2NestedInit { groups: &groups_3 }).unwrap();
    let s0_grown = "a".repeat(32_766); // +22 B: inner stays narrow (32_766 <= 32_767), outer widens (+4 B)!
    R2Nested::edit(&mut buf, |mut root| {
        let inner_list = root.groups().at_mut(0)?;
        inner_list.at_mut(0)?.set(&s0_grown)?;
        Ok(())
    })
    .unwrap();
    R2Nested::open_verified(&buf).unwrap();

    // R2 P0-2: Corrupt earlier wide inner end during shrink must fail with ZERO bytes modified (Theorem A)!
    let mut sbuf = vec![0u8; 45_000];
    let big_body = "x".repeat(34_000);
    let tasks_init = [
        R1TaskInit {
            id: 1,
            body: "a",
            note: "n1",
        },
        R1TaskInit {
            id: 2,
            body: "b",
            note: "n2",
        },
        R1TaskInit {
            id: 3,
            body: &big_body,
            note: "n3",
        },
    ];
    R1Board::init(
        &mut sbuf,
        R1BoardInit {
            tasks: &tasks_init,
            nested_maps: &[],
        },
    )
    .unwrap();
    // Account layout: 16 B hdr + 4 B root dir (1 offset word for 2 var fields) + tasks List<R1Task>.
    // tasks starts at byte 20: [count=3:4][cc=1:4][chunk_hdr:2][end0:4][end1:4][payload...]
    // Corrupt end0 (offset 20 + 8 + 2 = 30..34) to 50_000 (> 32_767 and > payload_len!).
    sbuf[30..34].copy_from_slice(&50_000u32.to_le_bytes());
    let snap = sbuf.clone();
    let err = R1Board::edit(&mut sbuf, |mut b| {
        b.tasks().at_mut(2)?.set_body("tiny")?;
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
        sbuf, snap,
        "Theorem A violated: bytes mutated on shrink Err!"
    );

    // R2 P1-4: ChunkCursor::next_str_batched after nth(1) reports FIRST offending byte offset `s` (not `e`)!
    let mut ubuf = [0u8; 64];
    let uinit: &[&str] = &["😀", "", ""]; // 4-byte UTF-8: F0 9F 98 80
    let ulen = List::<Str>::measure(&uinit).unwrap() as usize;
    List::<Str>::encode(&uinit, &mut ubuf[..ulen]).unwrap();
    // Chunk 0 at offset 8: [hdr:2][end0:2][end1:2][payload @ 14..18]
    ubuf[10..12].copy_from_slice(&1u16.to_le_bytes()); // end0 = 1 (mid-codepoint!)
    ubuf[12..14].copy_from_slice(&2u16.to_le_bytes()); // end1 = 2 (mid-codepoint!)
    let lref = List::<Str>::open_ref(&ubuf[..ulen], 100).unwrap();
    let err = lref.iter().unwrap().nth(1).unwrap().unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::InvalidUtf8, 100 + 14 + 1));
}
