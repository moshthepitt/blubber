//! Integration tests for 0.3.1 performance primitives, fast paths, and safety invariants.

#![forbid(unsafe_code)]

use blubber::{Error, ErrorKind, List, Map, Schema, SliceStore, Str, View};

fn assert_err_kind<T: core::fmt::Debug>(res: blubber::Result<T>, expected: ErrorKind) {
    match res {
        Err(Error::Fault { kind, .. }) => assert_eq!(kind, expected),
        other => panic!("expected Fault({expected:?}), got {other:?}"),
    }
}

#[test]
fn list_ref_u8_slice_and_map_keys_values_no_std() {
    let mut fixed_bytes = [0u8; 4 + 5];
    fixed_bytes[0..4].copy_from_slice(&5u32.to_le_bytes());
    fixed_bytes[4..9].copy_from_slice(b"hello");
    let list = View::new(&fixed_bytes, *List::<u8>::LAYOUT, 12)
        .unwrap()
        .read::<List<u8>>()
        .unwrap();
    assert_eq!(list.try_as_slice(), Ok(b"hello".as_slice()));
    assert_eq!(list.as_slice(), b"hello");
    assert_eq!(list.len(), 5);
    assert!(!list.is_empty());

    // Map<u16, u32>: keys + values iterators (including DoubleEnded + fold)
    let mut map_bytes = [0u8; 4 + 3 * (2 + 4)];
    map_bytes[0..4].copy_from_slice(&3u32.to_le_bytes());
    for (idx, (k, v)) in [(10u16, 100u32), (20, 200), (30, 300)]
        .into_iter()
        .enumerate()
    {
        let base = 4 + idx * 6;
        map_bytes[base..base + 2].copy_from_slice(&k.to_be_bytes());
        map_bytes[base + 2..base + 6].copy_from_slice(&v.to_le_bytes());
    }
    let map = View::new(&map_bytes, *Map::<u16, u32>::LAYOUT, 12)
        .unwrap()
        .read::<Map<u16, u32>>()
        .unwrap();
    let mut keys = map.keys();
    assert_eq!(keys.next(), Some(10));
    assert_eq!(keys.next_back(), Some(30));
    assert_eq!(keys.next(), Some(20));
    assert_eq!(keys.next(), None);
    let mut try_keys = map.try_keys();
    assert_eq!(try_keys.next(), Some(Ok(10)));
    assert_eq!(try_keys.next_back(), Some(Ok(30)));
    assert_eq!(map.values().sum::<u32>(), 600);
    assert_eq!(map.values().fold(1u32, |acc, v| acc + v), 601);
    let mut vals = map.values();
    assert_eq!(vals.next_back(), Some(300));
    assert_eq!(vals.next(), Some(100));
    assert_eq!(vals.next(), Some(200));
    assert_eq!(vals.next(), None);
}

#[cfg(feature = "derive")]
mod derive_tests {
    use super::*;
    use blubber::{Address, WriteStorage as _};

    #[blubber::schema]
    struct Node {
        price: u64,
        qty: u64,
        next: u32,
        flags: u8,
    }

    #[blubber::schema(account)]
    struct OrderBook {
        authority: Address,
        best_bid: u64,
        best_ask: u64,
        tag: [u8; 4],
        nodes: List<Node>,
    }

    #[blubber::schema(account)]
    struct ByteAccount {
        header: u32,
        seed: [u8; 8],
        owner: Address,
        payload: List<u8>,
    }

    #[blubber::schema(account)]
    struct MapBook {
        seq: u64,
        levels: Map<u64, Node>,
    }

    #[blubber::schema(account)]
    struct TextBook {
        label: Str,
        notes: List<Str>,
    }

    #[blubber::schema(account)]
    struct NestedLists {
        head: u32,
        groups: List<List<u32>>,
        map_u8: Map<u32, List<u8>>,
    }

    fn node<'a>(price: u64, qty: u64, next: u32, flags: u8) -> NodeInit<'a> {
        NodeInit {
            price,
            qty,
            next,
            flags,
        }
    }

    #[test]
    fn load_fixed_prefix_reads_prefix_and_rejects_truncation() {
        let mut buf = [0u8; 512];
        let auth = Address::new_from_array([7u8; 32]);
        {
            let mut store = SliceStore::new(&mut buf);
            OrderBook::initialize(
                &mut store,
                OrderBookInit {
                    authority: auth,
                    best_bid: 100_000,
                    best_ask: 100_050,
                    tag: *b"SOL!",
                    nodes: &[node(100_000, 50, u32::MAX, 1), node(99_900, 80, 0, 1)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let prefix_len = OrderBook::FIXED_PREFIX_LEN as usize;
        assert_eq!(prefix_len, 12 + 32 + 8 + 8 + 4);
        let prefix = OrderBook::load_fixed_prefix(&buf[..prefix_len]).unwrap();
        assert_eq!(prefix.authority(), auth);
        assert_eq!(prefix.best_bid(), 100_000);
        assert_eq!(prefix.best_ask(), 100_050);
        assert_eq!(prefix.tag(), *b"SOL!");

        assert_err_kind(
            OrderBook::load_fixed_prefix(&buf[..prefix_len - 1]),
            ErrorKind::Truncated,
        );
        let mut bad = buf;
        bad[0] ^= 0xff;
        assert_err_kind(
            OrderBook::load_fixed_prefix(&bad[..prefix_len]),
            ErrorKind::Discriminator,
        );
        let mut bad_used = buf;
        bad_used[8..12].copy_from_slice(&4u32.to_le_bytes());
        assert_err_kind(
            OrderBook::load_fixed_prefix(&bad_used[..prefix_len]),
            ErrorKind::UsedLength,
        );
    }

    #[test]
    fn fixed_list_mut_random_access_get_two_mut_swap_and_copy_within() {
        let mut buf = [0u8; 512];
        {
            let mut store = SliceStore::new(&mut buf);
            OrderBook::initialize(
                &mut store,
                OrderBookInit {
                    authority: Address::new_from_array([1u8; 32]),
                    best_bid: 10,
                    best_ask: 20,
                    tag: *b"BOOK",
                    nodes: &[
                        node(10, 100, 1, 0),
                        node(11, 200, 2, 0),
                        node(12, 300, 3, 0),
                        node(13, 400, 4, 0),
                    ],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut buf);
            let mut book = OrderBook::load_mut(&mut store).unwrap();
            let mut nodes = book.nodes_mut();
            let mut guard = nodes.fixed_mut().unwrap();
            assert_eq!(guard.len(), 4);
            assert!(!guard.is_empty());
            assert_eq!(guard.get(0).unwrap().qty(), 100);

            // In-place 4-byte field write through FixedListMut::get_mut
            guard
                .get_mut(1)
                .unwrap()
                .unwrap()
                .next_mut()
                .set(99)
                .unwrap();
            assert_eq!(guard.get(1).unwrap().next(), 99);

            // Simultaneous disjoint mutable borrows (both directions: a < b and a > b)
            {
                let (mut a, mut b) = guard.get_two_mut(0, 3).unwrap().unwrap();
                a.qty_mut().set(111).unwrap();
                b.qty_mut().set(444).unwrap();
            }
            {
                let (mut hi, mut lo) = guard.get_two_mut(2, 1).unwrap().unwrap();
                hi.price_mut().set(120).unwrap();
                lo.price_mut().set(110).unwrap();
            }
            // Aliasing & out-of-bounds rejected cleanly
            assert_err_kind(guard.get_two_mut(2, 2), ErrorKind::InvalidBoundary);
            assert!(guard.get_two_mut(0, 4).unwrap().is_none());

            // Swap & copy_within
            guard.swap(0, 3).unwrap();
            assert_eq!(guard.get(0).unwrap().qty(), 444);
            assert_eq!(guard.get(3).unwrap().qty(), 111);
            guard.swap(1, 1).unwrap(); // self-swap no-op
            guard.copy_within(0..2, 2).unwrap();
            assert_eq!(guard.get(2).unwrap().qty(), 444);
            assert_eq!(guard.get(3).unwrap().price(), 110);

            // try_for_each_mut
            // Canonical sequential mutable traversal via ListMut::try_for_each_mut.
            nodes
                .try_for_each_mut(|node| node.flags_mut().set(7))
                .unwrap();
            assert_eq!(nodes.get(0).unwrap().flags(), 7);
            assert_eq!(nodes.get(3).unwrap().flags(), 7);
            // ListMut::swap_remove O(1) tail-swap
            let () = nodes.swap_remove(0).unwrap();
            assert_eq!(nodes.try_len().unwrap(), 3);
            assert_eq!(nodes.try_get(0).unwrap().unwrap().price(), 110);
            assert_err_kind(nodes.swap_remove(3), ErrorKind::IndexOutOfBounds);
            assert_eq!(nodes.try_len().unwrap(), 3);

            book.commit().unwrap();
        }
        let view = OrderBook::load(&buf).unwrap();
        assert_eq!(view.nodes().len(), 3);
        assert_eq!(view.nodes().get(0).unwrap().price(), 110);
    }

    #[test]
    fn fixed_list_mut_get_two_mut_unwind_preserves_healthy_store() {
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            OrderBook::initialize(
                &mut store,
                OrderBookInit {
                    authority: Address::new_from_array([0u8; 32]),
                    best_bid: 0,
                    best_ask: 0,
                    tag: [0; 4],
                    nodes: &[node(1, 2, 3, 0), node(4, 5, 6, 0)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut book = OrderBook::load_mut(&mut store).unwrap();
            let mut nodes = book.nodes_mut();
            let mut guard = nodes.fixed_mut().unwrap();
            let (_a, _b) = guard.get_two_mut(0, 1).unwrap().unwrap();
            panic!("simulated unwind during disjoint borrow");
        }));
        assert!(result.is_err());
        assert!(!store.is_poisoned());
    }

    #[test]
    fn byte_slices_and_scalar_mut_arrays() {
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            ByteAccount::initialize(
                &mut store,
                ByteAccountInit {
                    header: 42,
                    seed: *b"12345678",
                    owner: Address::new_from_array([9u8; 32]),
                    payload: b"abcdefgh",
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = ByteAccount::load_mut(&mut store).unwrap();
            assert_eq!(acc.seed_mut().as_bytes().unwrap(), b"12345678");
            acc.seed_mut().as_bytes_mut().unwrap()[0] = b'Z';
            assert_eq!(acc.owner_mut().as_bytes().unwrap(), &[9u8; 32]);
            acc.owner_mut().as_bytes_mut().unwrap()[31] = 0xAA;

            let mut p = acc.payload_mut();
            assert_eq!(p.as_slice(), b"abcdefgh");
            p.as_mut_slice().unwrap()[0..4].copy_from_slice(b"WXYZ");
            assert_eq!(p.try_as_slice().unwrap(), b"WXYZefgh");
            p.extend_from_slice(b"0123").unwrap();
            assert_eq!(p.as_slice(), b"WXYZefgh0123");
            p.insert_from_slice(4, b"++").unwrap();
            assert_eq!(p.as_slice(), b"WXYZ++efgh0123");
            p.remove_range(4..6).unwrap();
            assert_eq!(p.as_slice(), b"WXYZefgh0123");
            acc.commit().unwrap();
        }
        let view = ByteAccount::load(&buf).unwrap();
        assert_eq!(view.seed(), *b"Z2345678");
        assert_eq!(view.owner().as_ref()[31], 0xAA);
        assert_eq!(view.payload().as_slice(), b"WXYZefgh0123");
    }

    #[test]
    fn str_mut_as_str_mut_on_direct_and_indexed_loans() {
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            TextBook::initialize(
                &mut store,
                TextBookInit {
                    label: "hello",
                    notes: &["alpha", "beta", "gamma"],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut buf);
            let mut book = TextBook::load_mut(&mut store).unwrap();
            book.label_mut()
                .as_str_mut()
                .unwrap()
                .make_ascii_uppercase();
            assert_eq!(book.label(), "HELLO");

            book.notes_mut()
                .try_for_each_mut(|note| {
                    note.as_str_mut()?.make_ascii_uppercase();
                    Ok(())
                })
                .unwrap();
            book.commit().unwrap();
        }
        let view = TextBook::load(&buf).unwrap();
        assert_eq!(view.label(), "HELLO");
        let got: Vec<&str> = view.notes().iter().collect();
        assert_eq!(got, vec!["ALPHA", "BETA", "GAMMA"]);

        // Lazy invalid UTF-8 in IndexedLoan poisons store on as_str_mut()
        #[cfg(not(feature = "verify-on-load"))]
        {
            let pos = buf.windows(5).position(|w| w == b"ALPHA").unwrap();
            buf[pos] = 0xFF;
            let mut store = SliceStore::new(&mut buf);
            let mut book = TextBook::load_trusted_mut(&mut store).unwrap();
            let res = book.notes_mut().try_for_each_mut(|note| {
                let _ = note.as_str_mut()?;
                Ok(())
            });
            assert_err_kind(res, ErrorKind::InvalidUtf8);
            assert!(store.is_poisoned());
        }
    }

    #[test]
    fn fixed_map_mut_batch_ops_and_cursors_next_back() {
        let mut buf = [0u8; 1024];
        fn n<'a>(p: u64, q: u64) -> NodeInit<'a> {
            node(p, q, 0, 0)
        }
        {
            let mut store = SliceStore::new(&mut buf);
            MapBook::initialize(
                &mut store,
                MapBookInit {
                    seq: 1,
                    levels: &[(10, n(10, 1)), (30, n(30, 3)), (50, n(50, 5))],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut buf);
            let mut book = MapBook::load_mut(&mut store).unwrap();
            let mut levels = book.levels_mut();

            assert_err_kind(
                levels.extend_sorted(&[(20, n(20, 2)), (10, n(10, 9))]),
                ErrorKind::UnsortedKeys,
            );
            assert_err_kind(
                levels.extend_sorted(&[(20, n(20, 2)), (20, n(20, 9))]),
                ErrorKind::DuplicateKey,
            );

            let inserted = levels
                .extend_sorted(&[
                    (5, n(5, 50)),
                    (20, n(20, 200)),
                    (30, n(30, 333)),
                    (60, n(60, 600)),
                ])
                .unwrap();
            assert_eq!(inserted, 3);
            assert_eq!(levels.try_len().unwrap(), 6);
            assert_eq!(levels.try_get(&30).unwrap().unwrap().qty(), 333);

            let ks: Vec<u64> = levels.keys().collect();
            assert_eq!(ks, vec![5, 10, 20, 30, 50, 60]);
            let sum_qty: u64 = levels.iter().map(|(_, v)| v.qty()).sum();
            assert_eq!(sum_qty, 50 + 1 + 200 + 333 + 5 + 600);
            let updated = levels.get_mut(&20).unwrap().map(|mut v| {
                v.qty_mut().set(222).unwrap();
                v.qty()
            });
            assert_eq!(updated, Some(222));
            assert!(levels.get_mut(&999).unwrap().is_none());

            {
                let mut fm = levels.fixed_mut().unwrap();
                assert_eq!(fm.len(), 6);
                let idx = fm.search(&30).unwrap().unwrap();
                assert_eq!(idx, 3);
                assert_eq!(fm.key_at(idx).unwrap(), Some(30));
                fm.value_at_mut(idx)
                    .unwrap()
                    .unwrap()
                    .flags_mut()
                    .set(9)
                    .unwrap();
                assert_eq!(fm.value_at(idx).unwrap().unwrap().flags(), 9);
                {
                    let (mut a, mut b) = fm.get_two_mut(0, 5).unwrap().unwrap();
                    a.next_mut().set(10).unwrap();
                    b.next_mut().set(60).unwrap();
                }
                assert!(fm.set(&10, n(10, 111)).unwrap());
                assert!(!fm.set(&999, n(999, 1)).unwrap());
                assert_eq!(fm.value_at(1).unwrap().unwrap().qty(), 111);
            }

            // MapCursorMut::next_back (descending price-level sweep!)
            {
                let mut cur = book.levels_mut().cursor_mut().unwrap();
                let (k_hi, mut v_hi) = cur.next_back().unwrap().unwrap();
                assert_eq!(k_hi, 60);
                v_hi.qty_mut().set(601).unwrap();
                let (k_lo, mut v_lo) = cur.next().unwrap().unwrap();
                assert_eq!(k_lo, 5);
                v_lo.qty_mut().set(51).unwrap();
                let (k_hi2, _) = cur.next_back().unwrap().unwrap();
                assert_eq!(k_hi2, 50);
            }

            let mut levels = book.levels_mut();
            assert_err_kind(levels.remove_sorted(&[30, 10]), ErrorKind::UnsortedKeys);
            assert_err_kind(levels.remove_sorted(&[10, 10]), ErrorKind::DuplicateKey);
            let removed = levels.remove_sorted(&[10, 25, 30, 99]).unwrap();
            assert_eq!(removed, 2);
            let ks_after: Vec<u64> = levels.keys().collect();
            assert_eq!(ks_after, vec![5, 20, 50, 60]);

            assert_eq!(levels.pop_first_n(1).unwrap(), 1);
            assert_eq!(levels.pop_last_n(2).unwrap(), 2);
            let ks_final: Vec<u64> = levels.keys().collect();
            assert_eq!(ks_final, vec![20]);
            assert_eq!(levels.pop_last_n(10).unwrap(), 1);
            assert!(levels.try_is_empty().unwrap());

            book.commit().unwrap();
        }
        assert!(MapBook::load(&buf).unwrap().levels().is_empty());
    }

    #[test]
    fn list_cursor_mut_next_back_and_nested_collections() {
        let mut buf = [0u8; 512];
        {
            let mut store = SliceStore::new(&mut buf);
            NestedLists::initialize(
                &mut store,
                NestedListsInit {
                    head: 7,
                    groups: &[&[10, 20, 30, 40][..]],
                    map_u8: &[(1, b"abc".as_slice()), (2, b"xyz".as_slice())],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = NestedLists::load_mut(&mut store).unwrap();
            {
                let g0 = acc.groups_mut().into_get_mut(0).unwrap().unwrap();
                let mut cur = g0.cursor_mut().unwrap();
                let mut last = cur.next_back().unwrap().unwrap();
                last.set(400).unwrap();
                let mut first = cur.next().unwrap().unwrap();
                first.set(100).unwrap();
                let mut third = cur.next_back().unwrap().unwrap();
                third.set(300).unwrap();
                let mut second = cur.next().unwrap().unwrap();
                second.set(200).unwrap();
                assert!(cur.next().unwrap().is_none());
                assert!(cur.next_back().unwrap().is_none());
            }

            acc.map_u8_mut()
                .get_mut(&2)
                .unwrap()
                .unwrap()
                .as_mut_slice()
                .unwrap()
                .reverse();
            acc.commit().unwrap();
        }
        let view = NestedLists::load(&buf).unwrap();
        let g0: Vec<u32> = view.groups().get(0).unwrap().iter().collect();
        assert_eq!(g0, vec![100, 200, 300, 400]);
        assert_eq!(view.map_u8().get(&2).unwrap().as_slice(), b"zyx");
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn list_mut_str_rewrite_with_batches_transforms() {
        let mut buf = [0u8; 512];
        {
            let mut store = SliceStore::new(&mut buf);
            TextBook::initialize(
                &mut store,
                TextBookInit {
                    label: "ok",
                    notes: &["a", "bb", "ccc"],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut buf);
            let mut book = TextBook::load_mut(&mut store).unwrap();
            book.notes_mut()
                .rewrite_with(64, |old, out| {
                    let prefix = b"pre:";
                    let total = prefix.len() + old.len();
                    if total > out.len() {
                        return Err(ErrorKind::Capacity.into());
                    }
                    out[..prefix.len()].copy_from_slice(prefix);
                    out[prefix.len()..total].copy_from_slice(old.as_bytes());
                    Ok(total)
                })
                .unwrap();
            book.commit().unwrap();
        }
        let view = TextBook::load(&buf).unwrap();
        let got: Vec<&str> = view.notes().iter().collect();
        assert_eq!(got, vec!["pre:a", "pre:bb", "pre:ccc"]);
    }

    #[test]
    fn fixed_map_mut_validates_query_even_when_empty() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        struct StrictKey(u8);

        impl blubber::Fixed for StrictKey {
            const SIZE: u32 = 1;
            fn decode(bytes: &[u8]) -> blubber::Result<Self> {
                match bytes {
                    [b] if *b <= 1 => Ok(Self(*b)),
                    [_] => Err(blubber::Error::new(ErrorKind::InvalidBool, 0)),
                    _ => Err(ErrorKind::InvalidBoundary.into()),
                }
            }
            fn encode_into(self, destination: &mut [u8]) {
                destination[0] = self.0;
            }
        }

        impl blubber::MapKey for StrictKey {
            const KEY_DESCRIPTOR: Option<blubber::identity::WireKey> =
                Some(blubber::identity::WireKey {
                    layout: Self::KEY_LAYOUT,
                    codec: Some(blubber::identity::CodecIdentity {
                        namespace: "test.strict",
                        epoch: 1,
                    }),
                });
            const KEY_LAYOUT: blubber_core::KeyLayout = blubber_core::KeyLayout {
                width: 1,
                domain: blubber_core::KeyDomain::Bool,
            };
            type KeyBytes = [u8; 1];
            fn encode_key(self) -> Self::KeyBytes {
                [self.0]
            }
            fn decode_key(bytes: &[u8]) -> blubber::Result<Self> {
                <Self as blubber::Fixed>::decode(bytes)
            }
        }

        #[blubber::schema(account)]
        struct StrictMapAccount {
            entries: Map<StrictKey, u32>,
        }

        let mut buf = [0u8; 128];
        let mut store = SliceStore::new(&mut buf);
        let mut acc =
            StrictMapAccount::initialize(&mut store, StrictMapAccountInit { entries: &[] })
                .unwrap();
        // MapRef rejects invalid query key even on an empty map.
        assert_eq!(
            acc.entries().try_get(&StrictKey(2)),
            Err(ErrorKind::InvalidBool.into())
        );
        // FixedMapMut::search must match MapRef::try_get on an empty map.
        let mut entries = acc.entries_mut();
        let guard = entries.fixed_mut().unwrap();
        assert_eq!(
            guard.search(&StrictKey(2)),
            Err(ErrorKind::InvalidBool.into())
        );
        assert_eq!(guard.search(&StrictKey(1)).unwrap(), None);
        acc.commit().unwrap();
    }

    #[test]
    #[cfg(not(feature = "verify-on-load"))]
    fn red_team_entry_and_sorted_batch_reject_unsorted_lazy_maps() {
        #[blubber::schema(account)]
        struct TinyMap {
            m: Map<u8, u8>,
        }

        // Case 1: OccupiedEntry::insert on unsorted lazy map [(10, 1), (5, 2)] must NOT duplicate/grow.
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            TinyMap::initialize(
                &mut store,
                TinyMapInit {
                    m: &[(5, 1), (10, 2)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Swap keys to unsorted [(10, 1), (5, 2)].
        buf[16] = 10;
        buf[18] = 5;
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = TinyMap::load_trusted_mut(&mut store).unwrap();
            let mut m = acc.m_mut();
            let first = m.first_entry().unwrap().unwrap();
            assert_eq!(first.key(), 10);
            let old = first.insert(99).unwrap();
            assert_eq!(old, 1);
            // Must still have count == 2 (no duplicate append!) and index 0 updated to 99.
            assert_eq!(acc.m().try_len().unwrap(), 2);
            acc.commit().unwrap();
        }
        assert_eq!(u32::from_le_bytes(buf[12..16].try_into().unwrap()), 2);
        assert_eq!(buf[17], 99);

        // Case 2: extend_sorted & remove_sorted on unsorted lazy map [(5, 1), (10, 2), (2, 3)]
        // must reject with UnsortedKeys and poison (never panic/underflow/clobber).
        let mut buf2 = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf2);
            TinyMap::initialize(
                &mut store,
                TinyMapInit {
                    m: &[(2, 1), (5, 2), (10, 3)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        buf2[16] = 5;
        buf2[18] = 10;
        buf2[20] = 2;
        let snapshot = buf2;
        {
            let mut store = SliceStore::new(&mut buf2);
            let mut acc = TinyMap::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.m_mut().extend_sorted(&[(5, 10), (10, 20)]),
                ErrorKind::UnsortedKeys,
            );
            assert_err_kind(acc.commit(), ErrorKind::Poisoned);
        }
        assert_eq!(buf2, snapshot);
        {
            let mut store = SliceStore::new(&mut buf2);
            let mut acc = TinyMap::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.m_mut().remove_sorted(&[5, 10]), ErrorKind::UnsortedKeys);
            assert_err_kind(acc.commit(), ErrorKind::Poisoned);
        }
        assert_eq!(buf2, snapshot);
    }

    #[test]
    fn red_team_get_two_mut_preserves_sticky_poison_under_mem_forget() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        struct PanicOnWrite(u8);
        impl blubber::Fixed for PanicOnWrite {
            const SIZE: u32 = 1;
            fn decode(bytes: &[u8]) -> blubber::Result<Self> {
                Ok(Self(<u8 as blubber::Fixed>::decode(bytes)?))
            }
            fn encode_into(self, dst: &mut [u8]) {
                assert_ne!(self.0, 1, "injected mid-write unwind");
                dst[0] = self.0;
            }
        }
        impl blubber::Schema for PanicOnWrite {
            const WIRE_DESCRIPTOR: &'static blubber::identity::WireDescriptor =
                &blubber::identity::WireDescriptor::Custom {
                    codec: blubber::identity::CodecIdentity {
                        namespace: "test:perf031:PanicOnWrite",
                        epoch: 0,
                    },
                    wire: <u8 as blubber::Schema>::WIRE_DESCRIPTOR,
                };
            const KIND: blubber::Kind = blubber::Kind::Fixed;
            const FIXED_SIZE: Option<u32> = Some(1);
            const MIN_SIZE: u32 = 1;
            const LAYOUT: &'static blubber_core::Layout = <u8 as blubber::Schema>::LAYOUT;
            const __LEN: usize = <u8 as blubber::Schema>::__LEN;
            const __HEADER: &'static [u32] = <u8 as blubber::Schema>::__HEADER;
            type __Children = blubber::__private::Nil;
            type Read<'a> = Self;
            type Mut<'a> = blubber::ScalarMut<'a, Self>;
            type Init<'a> = Self;
            type Removed = Self;
            fn read(view: blubber::View<'_>) -> blubber::Result<Self::Read<'_>> {
                view.read_fixed()
            }
            fn read_removed(view: blubber::View<'_>) -> blubber::Result<Self::Removed> {
                view.read_fixed()
            }
            fn project(projection: blubber::__private::Projection<'_, Self>) -> Self::Mut<'_> {
                blubber::ScalarMut::from_edit(projection)
            }
            fn measure(_: &Self::Init<'_>) -> blubber::Result<u32> {
                Ok(1)
            }
            fn encode(init: &Self::Init<'_>, dst: &mut [u8]) {
                blubber::Fixed::encode_into(*init, dst);
            }
        }
        #[cfg(feature = "alloc")]
        impl blubber::OwnedSchema for PanicOnWrite {
            type Owned = Self;
            fn decode_owned(view: blubber::View<'_>) -> blubber::Result<Self> {
                view.read_fixed()
            }
            fn measure_owned(_: &Self) -> blubber::Result<u32> {
                Ok(1)
            }
            fn encode_owned(value: &Self, dst: &mut [u8]) {
                blubber::Fixed::encode_into(*value, dst);
            }
        }
        #[blubber::schema(account)]
        struct PanicList {
            items: List<PanicOnWrite>,
        }

        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            PanicList::initialize(
                &mut store,
                PanicListInit {
                    items: &[PanicOnWrite(0), PanicOnWrite(2)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut buf);
        let mut acc = PanicList::load_trusted_mut(&mut store).unwrap();
        {
            let mut items = acc.items_mut();
            let mut guard = items.fixed_mut().unwrap();
            {
                let (mut a, mut b) = guard.get_two_mut(0, 1).unwrap().unwrap();
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = a.set(PanicOnWrite(1));
                }));
                assert!(res.is_err());
                // Live cross-poisoning: `b` must immediately observe the poison armed via `a`!
                assert_err_kind(b.set(PanicOnWrite(3)), ErrorKind::Poisoned);
            }
            // Forgetting `guard` must NOT drop sticky poison!
            #[allow(clippy::forget_non_drop)]
            core::mem::forget(guard);
        }
        assert_err_kind(acc.commit(), ErrorKind::Poisoned);
    }

    #[test]
    #[cfg(not(feature = "verify-on-load"))]
    fn red_team_fixed_map_mut_poisons_lazy_on_corrupt_bool_key_and_empty_batch_checks_poison() {
        #[blubber::schema(account)]
        struct BoolMap {
            m: Map<bool, u32>,
            tail: Str,
        }

        let mut buf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut buf);
            BoolMap::initialize(
                &mut store,
                BoolMapInit {
                    m: &[(false, 10), (true, 20)],
                    tail: "ok",
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Corrupt key 0 in BoolMap (envelope 12 + dir 4 + count 4 = byte 20).
        buf[20] = 2;
        let mut store = SliceStore::new(&mut buf);
        let mut acc = BoolMap::load_trusted_mut(&mut store).unwrap();
        {
            let mut m = acc.m_mut();
            let mut guard = m.fixed_mut().unwrap();
            assert_err_kind(guard.set(&false, 99), ErrorKind::InvalidBool);
        }
        // Even empty extend_sorted(&[]) / remove_sorted(&[]) must reject the poisoned store!
        assert_err_kind(acc.m_mut().extend_sorted(&[]), ErrorKind::Poisoned);
        assert_err_kind(acc.m_mut().remove_sorted(&[]), ErrorKind::Poisoned);
        assert_err_kind(acc.commit(), ErrorKind::Poisoned);
    }

    #[test]
    #[cfg(not(feature = "verify-on-load"))]
    fn red_team_swap_remove_non_tail_preflights_corrupt_element_without_swapping() {
        #[blubber::schema(account)]
        struct NonTailBools {
            flags: List<bool>,
            note: Str,
        }

        let mut buf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut buf);
            NonTailBools::initialize(
                &mut store,
                NonTailBoolsInit {
                    flags: &[false, true],
                    note: "hi",
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Corrupt flags[0] (envelope 12 + dir 4 + count 4 = byte 20) to invalid bool 0xFF.
        buf[20] = 0xFF;
        let before = buf;
        let mut store = SliceStore::new(&mut buf);
        let mut acc = NonTailBools::load_trusted_mut(&mut store).unwrap();
        let err = acc.flags_mut().swap_remove(0).unwrap_err();
        assert_eq!(err, blubber::Error::new(ErrorKind::InvalidBool, 20));
        assert_err_kind(acc.commit(), ErrorKind::Poisoned);
        // Storage must NOT have been mutated/swapped before reporting the error!
        assert_eq!(buf, before);
    }

    #[test]
    #[cfg(not(feature = "verify-on-load"))]
    fn red_team_indexed_borrow_str_mut_poison_cannot_be_cleared_by_same_len_set() {
        #[blubber::schema(account)]
        struct NotesAcc {
            notes: List<Str>,
        }

        let mut buf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut buf);
            NotesAcc::initialize(
                &mut store,
                NotesAccInit {
                    notes: &["hello", "world"],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Corrupt note 0 ("hello") bytes to invalid UTF-8 (envelope 12 + count 4 + dir 4 = byte 20..25).
        buf[20..25].copy_from_slice(&[0xFF; 5]);
        let mut store = SliceStore::new(&mut buf);
        let mut acc = NotesAcc::load_trusted_mut(&mut store).unwrap();
        {
            let mut cur = acc.notes_mut().cursor_mut().unwrap();
            let mut first = cur.next().unwrap().unwrap();
            assert_err_kind(first.as_str_mut(), ErrorKind::InvalidUtf8);
            // Same-length set MUST NOT clear poison!
            assert_err_kind(first.set("hello"), ErrorKind::Poisoned);
        }
        assert_err_kind(acc.commit(), ErrorKind::Poisoned);
    }

    #[test]
    fn red_team_view_read_concrete_field_rejects_foreign_layout_without_panic() {
        #[blubber::schema(account)]
        struct FourBytes {
            a: u8,
            b: u8,
            c: u8,
            d: u8,
        }
        #[blubber::schema(account)]
        struct OneWord {
            x: u32,
        }
        let mut buf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut buf);
            OneWord::initialize(&mut store, OneWordInit { x: 0x1122_3344 })
                .unwrap()
                .commit()
                .unwrap();
        }
        let view = blubber::View::load::<OneWord>(&buf[..16], OneWord::DISCRIMINATOR).unwrap();
        let foreign = view.read::<FourBytes>().unwrap();
        // Previously panicked with "schema field out of bounds"; must return Err instead.
        assert!(foreign.try_d().is_err());
    }

    #[test]
    fn red_team_load_fixed_prefix_validates_leaves_used_len_and_to_owned() {
        #[blubber::schema(account)]
        struct ConfigPrefix {
            active: bool,
            nonce: u32,
            items: List<u64>,
        }
        #[blubber::schema(account)]
        struct FixedOnlyAcc {
            a: u64,
        }

        let mut buf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut buf);
            ConfigPrefix::initialize(
                &mut store,
                ConfigPrefixInit {
                    active: true,
                    nonce: 7,
                    items: &[1, 2, 3],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let used_real = u32::from_le_bytes(buf[8..12].try_into().unwrap());
        let prefix_len = ConfigPrefix::FIXED_PREFIX_LEN as usize;

        // 1. Short (< 12 B) slice returns Truncated @ offset 0.
        assert_eq!(
            ConfigPrefix::load_fixed_prefix(&buf[..5]).unwrap_err(),
            blubber::Error::new(ErrorKind::Truncated, 0)
        );
        // 2. Valid prefix slice reports true envelope used_len and rejects validate()/to_owned() with Truncated.
        let pref = ConfigPrefix::load_fixed_prefix(&buf[..prefix_len]).unwrap();
        assert_eq!(pref.used_len(), used_real);
        assert!(pref.active());
        assert_eq!(pref.nonce(), 7);
        assert_err_kind(pref.validate(), ErrorKind::Truncated);
        #[cfg(feature = "alloc")]
        assert_err_kind(pref.to_owned().map(|_| ()), ErrorKind::Truncated);

        // 3. Corrupt bool leaf in prefix MUST be rejected by load_fixed_prefix (never reach panicking accessor).
        let mut bad = buf[..prefix_len].to_vec();
        bad[12] = 2;
        assert_eq!(
            ConfigPrefix::load_fixed_prefix(&bad).unwrap_err(),
            blubber::Error::new(ErrorKind::InvalidBool, 12)
        );

        // 4. Fixed-only account rejects used_len != MIN_ACCOUNT_LEN.
        let mut fbuf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut fbuf);
            FixedOnlyAcc::initialize(&mut store, FixedOnlyAccInit { a: 99 })
                .unwrap()
                .commit()
                .unwrap();
        }
        fbuf[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            FixedOnlyAcc::load_fixed_prefix(&fbuf[..20]).unwrap_err(),
            blubber::Error::new(ErrorKind::UsedLength, 8)
        );
    }

    #[test]
    fn red_team_round2_regressions() {
        // 1. load_fixed_prefix on 0-fixed-field account AND mixed declaration order (var before fixed).
        #[blubber::schema(account)]
        struct VarOnlyAcc {
            note: Str,
            tags: List<u64>,
        }
        #[blubber::schema(account)]
        struct MixedOrderAcc {
            note: Str,
            flag: bool,
            nonce: u64,
        }

        let mut vbuf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut vbuf);
            VarOnlyAcc::initialize(
                &mut store,
                VarOnlyAccInit {
                    note: "hello",
                    tags: &[10, 20],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        assert_eq!(VarOnlyAcc::FIXED_PREFIX_LEN, 12);
        let vpref = VarOnlyAcc::load_fixed_prefix(&vbuf[..12]).unwrap();
        assert_eq!(
            vpref.used_len(),
            u32::from_le_bytes(vbuf[8..12].try_into().unwrap())
        );
        assert_err_kind(vpref.validate(), ErrorKind::Truncated);

        let mut mbuf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut mbuf);
            MixedOrderAcc::initialize(
                &mut store,
                MixedOrderAccInit {
                    note: "world",
                    flag: true,
                    nonce: 42,
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mlen = MixedOrderAcc::FIXED_PREFIX_LEN as usize;
        assert_eq!(mlen, 12 + 1 + 8);
        let mpref = MixedOrderAcc::load_fixed_prefix(&mbuf[..mlen]).unwrap();
        assert!(mpref.flag());
        assert_eq!(mpref.nonce(), 42);
        assert_err_kind(mpref.validate(), ErrorKind::Truncated);
        let mut mbad = mbuf[..mlen].to_vec();
        mbad[12] = 9; // corrupt bool in mixed-order fixed prefix
        assert_eq!(
            MixedOrderAcc::load_fixed_prefix(&mbad).unwrap_err(),
            blubber::Error::new(ErrorKind::InvalidBool, 12)
        );

        // 2. Non-tail swap_remove with corrupt dir[1] must fail BEFORE mutating slot 0!
        #[blubber::schema(account)]
        struct NonTailSwapAcc {
            items: List<u32>,
            tail_a: Str,
            tail_b: Str,
        }
        let mut sbuf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut sbuf);
            NonTailSwapAcc::initialize(
                &mut store,
                NonTailSwapAccInit {
                    items: &[10, 20, 30],
                    tail_a: "aaa",
                    tail_b: "bbb",
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Corrupt dir[1] (offset 16 in account: header 12 + dir[0] 4 = 16) to out-of-bounds.
        sbuf[16..20].copy_from_slice(&999u32.to_le_bytes());
        #[cfg(not(feature = "verify-on-load"))]
        {
            let before_items = sbuf[20..36].to_vec();
            let mut store = SliceStore::new(&mut sbuf);
            let mut acc = NonTailSwapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.items_mut().swap_remove(0), ErrorKind::InvalidBoundary);
            assert!(store.is_poisoned());
            // Slot 0 was NOT overwritten with slot 2!
            assert_eq!(&sbuf[20..36], before_items.as_slice());
        }

        // 3. Checked-mode MapMut::insert after ingress consumed must NOT bypass unsorted key check.
        #[blubber::schema(account)]
        struct TailMapAcc {
            m: Map<u32, u64>,
        }
        let mut cmbuf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut cmbuf);
            TailMapAcc::initialize(
                &mut store,
                TailMapAccInit {
                    m: &[(10, 1), (20, 2), (30, 3)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut cmbuf);
            let mut acc = TailMapAcc::load_mut(&mut store).unwrap();
            // Consume ingress with one valid op.
            assert_eq!(acc.m_mut().insert(40, 4).unwrap(), None);
            acc.commit().unwrap();
        }
        // Corrupt key 0 > key 1 in raw storage, then verify load_mut rejects it on ingress.
        let mut bad_cm = cmbuf;
        let k0_off = 12 + 4; // header(12) + count(4)
        bad_cm[k0_off..k0_off + 4].copy_from_slice(&99u32.to_be_bytes());
        {
            let mut store = SliceStore::new(&mut bad_cm);
            assert_err_kind(
                TailMapAcc::load_mut(&mut store).map(|_| ()),
                ErrorKind::UnsortedKeys,
            );
        }

        // 4. MapMut::extend_sorted fallback atomicity on Capacity failure (non-tail map + var-value map).
        #[blubber::schema(account)]
        struct NonTailMapAcc {
            m: Map<u32, u64>,
            note: Str,
        }
        let mut exact_buf = [0u8; 64];
        let used = {
            let mut store = SliceStore::new(&mut exact_buf);
            let acc = NonTailMapAcc::initialize(
                &mut store,
                NonTailMapAccInit {
                    m: &[(1, 100)],
                    note: "hi",
                },
            )
            .unwrap();
            acc.commit().unwrap().used_len as usize
        };
        // Give enough room for 1 more entry (12 B) but NOT 2 more entries (24 B).
        let mut tight = vec![0u8; used + 12];
        tight[..used].copy_from_slice(&exact_buf[..used]);
        {
            let mut store = SliceStore::new(&mut tight);
            let mut acc = NonTailMapAcc::load_mut(&mut store).unwrap();
            assert_err_kind(
                acc.m_mut().extend_sorted(&[(2, 200), (3, 300)]),
                ErrorKind::Capacity,
            );
            // Zero partial entries written, store NOT poisoned!
            assert_eq!(acc.m().len(), 1);
            assert_eq!(acc.m().get(&1), Some(100));
            assert_eq!(acc.m().get(&2), None);
            acc.commit().unwrap();
        }

        // 5. MapMut::remove_range fast path on fixed tail map.
        {
            let mut store = SliceStore::new(&mut cmbuf);
            let mut acc = TailMapAcc::load_mut(&mut store).unwrap();
            assert_eq!(acc.m_mut().remove_range(20..=30).unwrap(), 2);
            let ks: Vec<u32> = acc.m().keys().collect();
            assert_eq!(ks, vec![10, 40]);
            acc.commit().unwrap();
        }

        // 6. ActiveVariant tag mismatch rejected at runtime.
        #[blubber::schema]
        #[repr(u8)]
        enum TwoVar {
            A(u32) = 0,
            B(Str) = 1,
        }
        #[blubber::schema(account)]
        struct EnumAcc {
            v: TwoVar,
        }
        let mut ebuf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut ebuf);
            EnumAcc::initialize(
                &mut store,
                EnumAccInit {
                    v: TwoVarInit::A(7),
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut ebuf);
            let mut acc = EnumAcc::load_mut(&mut store).unwrap();
            match acc.v_mut().variant_mut().unwrap() {
                TwoVarVariantMut::A(mut x) => x.set(99).unwrap(),
                TwoVarVariantMut::B(_) => panic!("wrong variant"),
            }
            assert!(matches!(acc.v(), TwoVarRef::A(99)));
            acc.commit().unwrap();
        }
    }

    #[test]
    fn red_team_round3_regressions() {
        // 1. FixedMapMut::get_mut / set with invalid caller query key MUST NOT poison a lazy store.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        struct StrictBoolKey(u8);
        impl blubber::Fixed for StrictBoolKey {
            const SIZE: u32 = 1;
            fn decode(bytes: &[u8]) -> blubber::Result<Self> {
                let b = <bool as blubber::Fixed>::decode(bytes)?;
                Ok(Self(u8::from(b)))
            }
            fn encode_into(self, dst: &mut [u8]) {
                dst[0] = self.0;
            }
        }
        impl blubber::MapKey for StrictBoolKey {
            const KEY_DESCRIPTOR: Option<blubber::identity::WireKey> =
                Some(blubber::identity::WireKey {
                    layout: Self::KEY_LAYOUT,
                    codec: Some(blubber::identity::CodecIdentity {
                        namespace: "test.strict_r3",
                        epoch: 1,
                    }),
                });
            const KEY_LAYOUT: blubber_core::KeyLayout = blubber_core::KeyLayout {
                width: 1,
                domain: blubber_core::KeyDomain::Bool,
            };
            type KeyBytes = [u8; 1];
            fn encode_key(self) -> Self::KeyBytes {
                [self.0]
            }
            fn decode_key(bytes: &[u8]) -> blubber::Result<Self> {
                <Self as blubber::Fixed>::decode(bytes)
            }
        }
        #[blubber::schema(account)]
        struct StrictMapAcc {
            m: Map<StrictBoolKey, u32>,
        }
        let mut smbuf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut smbuf);
            StrictMapAcc::initialize(
                &mut store,
                StrictMapAccInit {
                    m: &[(StrictBoolKey(1), 42)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut smbuf);
            let mut acc = StrictMapAcc::load_trusted_mut(&mut store).unwrap();
            let mut m = acc.m_mut();
            let mut g = m.fixed_mut().unwrap();
            assert_eq!(
                g.get_mut(&StrictBoolKey(2)).map(|_| ()),
                Err(ErrorKind::InvalidBool.into())
            );
            assert_eq!(
                g.set(&StrictBoolKey(2), 9),
                Err(ErrorKind::InvalidBool.into())
            );
            // Healthy store must NOT be poisoned by invalid caller query input!
            assert_eq!(g.get(&StrictBoolKey(1)), Some(42));
            assert!(g.set(&StrictBoolKey(1), 99).unwrap());
            acc.commit().unwrap();
        }
        assert_eq!(
            StrictMapAcc::load(&smbuf)
                .unwrap()
                .m()
                .get(&StrictBoolKey(1)),
            Some(99)
        );

        // 2. Non-tail swap_remove on 0-byte corrupt list span must report Truncated + poison (NOT IndexOutOfBounds).
        #[cfg(not(feature = "verify-on-load"))]
        {
            #[blubber::schema(account)]
            struct ZeroSpanAcc {
                items: List<u32>,
                tail: Str,
            }
            let mut zbuf = [0u8; 128];
            {
                let mut store = SliceStore::new(&mut zbuf);
                ZeroSpanAcc::initialize(
                    &mut store,
                    ZeroSpanAccInit {
                        items: &[10, 20],
                        tail: "\0\0\0\0",
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            // Overwrite dir[0] (offset 12) with 0 so `items` has a 0-byte span followed by `tail`'s 4 zero bytes.
            zbuf[12..16].copy_from_slice(&0u32.to_le_bytes());
            let mut store = SliceStore::new(&mut zbuf);
            let mut acc = ZeroSpanAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.items_mut().swap_remove(0), ErrorKind::Truncated);
            assert!(store.is_poisoned());
        }

        // 3. MapMut::extend_sorted fallback validates overwritten values before writing earlier entries.
        #[cfg(not(feature = "verify-on-load"))]
        {
            #[blubber::schema(account)]
            struct StrMapAcc {
                m: Map<u32, Str>,
            }
            let mut mbuf = [0u8; 256];
            {
                let mut store = SliceStore::new(&mut mbuf);
                StrMapAcc::initialize(
                    &mut store,
                    StrMapAccInit {
                        m: &[(2, "ok"), (4, "good")],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            // Corrupt UTF-8 bytes of key 4's value ("good" -> invalid UTF-8).
            let pos = mbuf.windows(4).position(|w| w == b"good").unwrap();
            mbuf[pos] = 0xFF;
            let mut store = SliceStore::new(&mut mbuf);
            let mut acc = StrMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.m_mut().extend_sorted(&[(1, "new"), (4, "fixed")]),
                ErrorKind::InvalidUtf8,
            );
            assert!(store.is_poisoned());
            // Key 1 was NOT inserted before key 4 failed!
            assert!(mbuf.windows(3).position(|w| w == b"new").is_none());
        }

        // 4. Sparse fixed-tail extend_sorted & remove_sorted (count >= 64, K*8 < count):
        // exercises overwrites, multi-insert into same gap, front/tail, and exact ordering.
        {
            #[blubber::schema(account)]
            struct SparseMapAcc {
                m: Map<u64, u64>,
            }
            let init_entries: Vec<(u64, u64)> = (0..100u64).map(|i| (i * 10, i)).collect();
            let mut buf = vec![0u8; 4096];
            {
                let mut store = SliceStore::new(&mut buf);
                SparseMapAcc::initialize(&mut store, SparseMapAccInit { m: &init_entries })
                    .unwrap()
                    .commit()
                    .unwrap();
            }
            {
                let mut store = SliceStore::new(&mut buf);
                let mut acc = SparseMapAcc::load_trusted_mut(&mut store).unwrap();
                // Front insert, two inserts in same gap (12, 15), overwrite (20), gap (21), tail (1000, 1001).
                let batch = [
                    (1u64, 111),
                    (12, 122),
                    (15, 155),
                    (20, 2000),
                    (21, 211),
                    (1000, 9000),
                    (1001, 9001),
                ];
                let inserted = acc.m_mut().extend_sorted(&batch).unwrap();
                assert_eq!(inserted, 6);
                assert_eq!(acc.m().len(), 106);
                assert_eq!(acc.m().get(&1), Some(111));
                assert_eq!(acc.m().get(&12), Some(122));
                assert_eq!(acc.m().get(&15), Some(155));
                assert_eq!(acc.m().get(&20), Some(2000));
                assert_eq!(acc.m().get(&21), Some(211));
                assert_eq!(acc.m().get(&1000), Some(9000));
                assert_eq!(acc.m().get(&1001), Some(9001));
                let removed = acc
                    .m_mut()
                    .remove_sorted(&[0, 12, 15, 500, 1001, 9999])
                    .unwrap();
                assert_eq!(removed, 5);
                assert_eq!(acc.m().len(), 101);
                acc.commit().unwrap();
            }
            // Full checked load verifies strict key order across all 101 entries!
            let view = SparseMapAcc::load(&buf).unwrap();
            assert_eq!(view.m().len(), 101);
            assert_eq!(view.m().get(&0), None);
            assert_eq!(view.m().get(&1), Some(111));
            assert_eq!(view.m().get(&20), Some(2000));
            assert_eq!(view.m().get(&1000), Some(9000));
            assert_eq!(view.m().get(&1001), None);
        }

        // 5. v0.4.0 orthogonality: ListMut::get_mut(&mut self) & OptionMut::get_mut(&mut self)
        // reuse the handle cleanly without .reborrow(), matching MapMut::get_mut(&mut self).
        {
            #[blubber::schema(account)]
            struct BorrowMutAcc {
                opt: Option<u64>,
                list: List<u32>,
            }
            let mut buf = [0u8; 128];
            {
                let mut store = SliceStore::new(&mut buf);
                BorrowMutAcc::initialize(
                    &mut store,
                    BorrowMutAccInit {
                        opt: Some(10),
                        list: &[1, 2, 3],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            {
                let mut store = SliceStore::new(&mut buf);
                let mut acc = BorrowMutAcc::load_mut(&mut store).unwrap();
                let mut opt = acc.opt_mut();
                if let Some(mut v) = opt.get_mut().unwrap() {
                    v.set(20).unwrap();
                }
                assert_eq!(opt.get(), Some(20));
                opt.set(Some(30)).unwrap();

                let mut list = acc.list_mut();
                if let Some(mut e0) = list.get_mut(0).unwrap() {
                    e0.set(10).unwrap();
                }
                if let Some(mut e2) = list.get_mut(2).unwrap() {
                    e2.set(30).unwrap();
                }
                list.push(40).unwrap();
                acc.commit().unwrap();
            }
            let view = BorrowMutAcc::load(&buf).unwrap();
            assert_eq!(view.opt(), Some(30));
            let elems: Vec<u32> = view.list().iter().collect();
            assert_eq!(elems, vec![10, 2, 30, 40]);
        }

        // 5. Round 4 regressions (lazy-mode preflight validation & DuplicateKey parity):
        //    (a) Lazy fixed-tail extend_sorted & remove_sorted (dense + sparse) validate
        //        matched existing values before any write and poison on corrupt bool.
        //    (b) Lazy fixed-tail sparse search & upsert report DuplicateKey (not UnsortedKeys)
        //        on duplicate keys.
        #[cfg(not(feature = "verify-on-load"))]
        {
            #[blubber::schema(account)]
            struct LazyBoolMapAcc {
                m: blubber::Map<u16, bool>,
            }
            let init_entries: Vec<(u16, bool)> = (0..80u16).map(|i| (i * 2, true)).collect();
            let mut base_buf = vec![0u8; 1024];
            {
                let mut store = SliceStore::new(&mut base_buf);
                LazyBoolMapAcc::initialize(&mut store, LazyBoolMapAccInit { m: &init_entries })
                    .unwrap()
                    .commit()
                    .unwrap();
            }
            // Corrupt entry index 40 (key = 80): value byte at 12 + 4 + 40*3 + 2
            let corrupt_val_off = 12 + 4 + 40 * 3 + 2;
            // (a1) Sparse extend_sorted (K=2 <= 64, 2*8 < 80): earlier new key 1 + corrupt key 80
            {
                let mut buf = base_buf.clone();
                buf[corrupt_val_off] = 2;
                let snap = buf.clone();
                let mut store = SliceStore::new(&mut buf);
                let mut acc = LazyBoolMapAcc::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(
                    acc.m_mut().extend_sorted(&[(1u16, false), (80u16, false)]),
                    ErrorKind::InvalidBool,
                );
                assert!(store.is_poisoned());
                assert_eq!(
                    buf, snap,
                    "sparse extend_sorted must not mutate before failing"
                );
            }
            // (a2) Dense extend_sorted (K=12, 12*8 >= 80): includes earlier new key 1 + corrupt key 80
            {
                let mut buf = base_buf.clone();
                buf[corrupt_val_off] = 2;
                let snap = buf.clone();
                let mut store = SliceStore::new(&mut buf);
                let mut acc = LazyBoolMapAcc::load_trusted_mut(&mut store).unwrap();
                let mut batch: Vec<(u16, bool)> = (0..11u16).map(|i| (i * 2 + 1, false)).collect();
                batch.push((80u16, false));
                assert_err_kind(acc.m_mut().extend_sorted(&batch), ErrorKind::InvalidBool);
                assert!(store.is_poisoned());
                assert_eq!(
                    buf, snap,
                    "dense extend_sorted must not mutate before failing"
                );
            }
            // (a3) Sparse remove_sorted (K=2): valid key 0 + corrupt key 80
            {
                let mut buf = base_buf.clone();
                buf[corrupt_val_off] = 2;
                let snap = buf.clone();
                let mut store = SliceStore::new(&mut buf);
                let mut acc = LazyBoolMapAcc::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(
                    acc.m_mut().remove_sorted(&[0u16, 80u16]),
                    ErrorKind::InvalidBool,
                );
                assert!(store.is_poisoned());
                assert_eq!(
                    buf, snap,
                    "sparse remove_sorted must not mutate before failing"
                );
            }
            // (a4) Dense remove_sorted (K=12): valid keys + corrupt key 80
            {
                let mut buf = base_buf.clone();
                buf[corrupt_val_off] = 2;
                let snap = buf.clone();
                let mut store = SliceStore::new(&mut buf);
                let mut acc = LazyBoolMapAcc::load_trusted_mut(&mut store).unwrap();
                let mut batch: Vec<u16> = (0..11u16).map(|i| i * 2).collect();
                batch.push(80u16);
                assert_err_kind(acc.m_mut().remove_sorted(&batch), ErrorKind::InvalidBool);
                assert!(store.is_poisoned());
                assert_eq!(
                    buf, snap,
                    "dense remove_sorted must not mutate before failing"
                );
            }
            // (b) Duplicate key in lazy map reports DuplicateKey (not UnsortedKeys) on sparse path & upsert.
            {
                let mut buf = base_buf.clone();
                // Copy key at index 39 onto index 40 so entries 39 and 40 share key 78.
                let k39_off = 12 + 4 + 39 * 3;
                let k40_off = 12 + 4 + 40 * 3;
                let k39 = [buf[k39_off], buf[k39_off + 1]];
                buf[k40_off..k40_off + 2].copy_from_slice(&k39);
                let mut store = SliceStore::new(&mut buf);
                let mut acc = LazyBoolMapAcc::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(acc.m_mut().remove_sorted(&[77u16]), ErrorKind::DuplicateKey);
                assert!(store.is_poisoned());
            }
            {
                let mut buf = base_buf.clone();
                let k39_off = 12 + 4 + 39 * 3;
                let k40_off = 12 + 4 + 40 * 3;
                let k39 = [buf[k39_off], buf[k39_off + 1]];
                buf[k40_off..k40_off + 2].copy_from_slice(&k39);
                let mut store = SliceStore::new(&mut buf);
                let mut acc = LazyBoolMapAcc::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(acc.m_mut().insert(77u16, false), ErrorKind::DuplicateKey);
                assert!(store.is_poisoned());
            }
        }
    }

    #[test]
    fn mutable_mutation_coverage_controls() {
        // 1. MapMut::try_keys and MapMut::try_values
        #[blubber::schema(account)]
        struct VarMapAcc {
            m: Map<u32, Str>,
        }
        let mut buf = [0u8; 256];
        let init_used = {
            let mut store = SliceStore::new(&mut buf);
            let acc = VarMapAcc::initialize(
                &mut store,
                VarMapAccInit {
                    m: &[(1, "aa"), (3, "cc")],
                },
            )
            .unwrap();
            acc.commit().unwrap().used_len as usize
        };
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = VarMapAcc::load_mut(&mut store).unwrap();
            let keys: Vec<u32> = acc
                .m_mut()
                .try_keys()
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(keys, vec![1, 3]);
        }
        #[blubber::schema(account)]
        struct FixedMapAcc {
            m: Map<u32, u64>,
        }
        let mut fbuf = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut fbuf);
            FixedMapAcc::initialize(
                &mut store,
                FixedMapAccInit {
                    m: &[(1, 100), (3, 300)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
            let mut store = SliceStore::new(&mut fbuf);
            let mut acc = FixedMapAcc::load_mut(&mut store).unwrap();
            let vals: Vec<u64> = acc
                .m_mut()
                .try_values()
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(vals, vec![100, 300]);
        }

        // 2. MapMut::extend_sorted fallback on Map<u32, Str> with tight exact capacity
        //    (entry_overhead = K::SIZE(4) + 4 = 8; adding (2,"bb") + (4,"dd") needs 2*(8+2)=20 B)
        let mut exact = vec![0u8; init_used + 20];
        exact[..init_used].copy_from_slice(&buf[..init_used]);
        {
            let mut store = SliceStore::new(&mut exact);
            let mut acc = VarMapAcc::load_mut(&mut store).unwrap();
            assert_eq!(
                acc.m_mut().extend_sorted(&[(2, "bb"), (4, "dd")]).unwrap(),
                2
            );
            acc.commit().unwrap();
            let view = VarMapAcc::load(&exact).unwrap();
            assert_eq!(view.m().len(), 4);
            assert_eq!(view.m().get(&2), Some("bb"));
            assert_eq!(view.m().get(&4), Some("dd"));
        }
        // One byte tighter must fail atomically with Capacity (kills + -> - / + -> * on entry_overhead).
        let mut one_short = vec![0u8; init_used + 19];
        one_short[..init_used].copy_from_slice(&buf[..init_used]);
        {
            let mut store = SliceStore::new(&mut one_short);
            let mut acc = VarMapAcc::load_mut(&mut store).unwrap();
            assert_err_kind(
                acc.m_mut().extend_sorted(&[(2, "bb"), (4, "dd")]),
                ErrorKind::Capacity,
            );
            assert_eq!(acc.m().len(), 2);
        }

        // 3. MapMut::pop_boundary_n fallback:
        //    (a) lazy non-tail/variable-value map with n > 0 must remove entries (kills == -> !=)
        {
            let mut b = buf;
            let mut store = SliceStore::new(&mut b);
            let mut acc = VarMapAcc::load_trusted_mut(&mut store).unwrap();
            assert_eq!(acc.m_mut().pop_first_n(1).unwrap(), 1);
            assert_eq!(acc.m().len(), 1);
            assert_eq!(acc.m().get(&3), Some("cc"));
            assert_eq!(acc.m_mut().pop_last_n(0).unwrap(), 0);
            acc.commit().unwrap();
        }
        //    (b) checked variable-value map with n == 0 returns 0 cleanly without modifying entries
        {
            let mut b = buf;
            let mut store = SliceStore::new(&mut b);
            let mut acc = VarMapAcc::load_mut(&mut store).unwrap();
            assert_eq!(acc.m_mut().pop_first_n(0).unwrap(), 0);
            assert_eq!(acc.m_mut().pop_last_n(0).unwrap(), 0);
            assert_eq!(acc.m().len(), 2);
            acc.commit().unwrap();
        }

        // 4. ListMut::for_each_leaf on an unaudited custom Fixed type:
        //    - normal pass kills `&& -> ||` (unaudited type with unpoisoned store must succeed)
        //    - caught mid-write unwind on slot 0 poisons store; slot 1 rejects with Poisoned (kills `delete !`)
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        struct UnauditedPanic(u8);
        impl blubber::Fixed for UnauditedPanic {
            const SIZE: u32 = 1;
            fn decode(bytes: &[u8]) -> blubber::Result<Self> {
                Ok(Self(<u8 as blubber::Fixed>::decode(bytes)?))
            }
            fn encode_into(self, dst: &mut [u8]) {
                assert_ne!(self.0, 99, "injected unaudited mid-write unwind");
                dst[0] = self.0;
            }
        }
        impl blubber::Schema for UnauditedPanic {
            const WIRE_DESCRIPTOR: &'static blubber::identity::WireDescriptor =
                &blubber::identity::WireDescriptor::Custom {
                    codec: blubber::identity::CodecIdentity {
                        namespace: "test:perf031:UnauditedPanic",
                        epoch: 0,
                    },
                    wire: <u8 as blubber::Schema>::WIRE_DESCRIPTOR,
                };
            const KIND: blubber::Kind = blubber::Kind::Fixed;
            const FIXED_SIZE: Option<u32> = Some(1);
            const MIN_SIZE: u32 = 1;
            const LAYOUT: &'static blubber_core::Layout = <u8 as blubber::Schema>::LAYOUT;
            const __LEN: usize = <u8 as blubber::Schema>::__LEN;
            const __HEADER: &'static [u32] = <u8 as blubber::Schema>::__HEADER;
            const __ENCODER_AUDITED: bool = false;
            type __Children = blubber::__private::Nil;
            type Init<'a> = Self;
            type Read<'a> = Self;
            type Mut<'a> = blubber::ScalarMut<'a, Self>;
            type Removed = Self;
            fn measure(_: &Self::Init<'_>) -> blubber::Result<u32> {
                Ok(1)
            }
            fn encode(input: &Self::Init<'_>, out: &mut [u8]) {
                blubber::Fixed::encode_into(*input, out);
            }
            fn read(view: blubber::View<'_>) -> blubber::Result<Self::Read<'_>> {
                view.read_fixed()
            }
            fn read_removed(view: blubber::View<'_>) -> blubber::Result<Self::Removed> {
                view.read_fixed()
            }
            fn project<'a>(proj: blubber::__private::Projection<'a, Self>) -> Self::Mut<'a> {
                blubber::ScalarMut::from_edit(proj)
            }
        }
        #[cfg(feature = "alloc")]
        impl blubber::OwnedSchema for UnauditedPanic {
            type Owned = Self;
            fn decode_owned(view: blubber::View<'_>) -> blubber::Result<Self> {
                view.read_fixed()
            }
            fn measure_owned(_: &Self) -> blubber::Result<u32> {
                Ok(1)
            }
            fn encode_owned(value: &Self, dst: &mut [u8]) {
                blubber::Fixed::encode_into(*value, dst);
            }
        }
        #[blubber::schema(account)]
        struct UnauditedListAcc {
            items: List<UnauditedPanic>,
        }
        let mut ubuf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut ubuf);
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
        // Normal pass must succeed (kills `&& -> ||`).
        {
            let mut store = SliceStore::new(&mut ubuf);
            let mut acc = UnauditedListAcc::load_mut(&mut store).unwrap();
            acc.items_mut()
                .try_for_each_mut(|slot| {
                    let cur = slot.try_get()?;
                    slot.set(UnauditedPanic(cur.0 + 10))
                })
                .unwrap();
            acc.commit().unwrap();
            let view = UnauditedListAcc::load(&ubuf).unwrap();
            assert_eq!(view.items().get(0), Some(UnauditedPanic(11)));
            assert_eq!(view.items().get(1), Some(UnauditedPanic(12)));
        }
        // Caught mid-write unwind on slot 0 leaves store poisoned; slot 1 rejects with Poisoned (kills `delete !`).
        {
            let mut bad = ubuf;
            let mut store = SliceStore::new(&mut bad);
            let mut acc = UnauditedListAcc::load_mut(&mut store).unwrap();
            let mut seen = 0usize;
            let res = acc.items_mut().try_for_each_mut(|slot| {
                seen += 1;
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = slot.set(UnauditedPanic(99));
                }));
                Ok(())
            });
            assert_eq!(seen, 1);
            assert_err_kind(res, ErrorKind::Poisoned);
        }
    }

    #[test]
    fn sole_tail_fixed_map_entry_extend_remove_sorted_and_pops() {
        use blubber::Entry;

        #[blubber::schema(account)]
        struct TailU64Map {
            tag: u32,
            entries: Map<u64, u64>,
        }

        #[blubber::schema(account)]
        struct TailBoolMap {
            tag: u32,
            flags: Map<u64, bool>,
        }

        // 1. VacantEntry::insert + OccupiedEntry::insert on sole-tail fixed map (front, middle, end, resize, capacity)
        // Commit initialize first, then open via load_trusted_mut (lazy=true) AND load_mut (ingress=true)
        // so try_fixed_tail_map_entry_insert / try_fixed_tail_map_entry_replace fast paths actually execute!
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            TailU64Map::initialize(
                &mut store,
                TailU64MapInit {
                    tag: 7,
                    entries: &[(20, 200), (40, 400)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Checked ingress=true VacantEntry::insert + exact-fit buffer
        {
            let mut exact = [0u8; 12 + 4 + 4 + 3 * 16];
            exact[..12 + 4 + 4 + 2 * 16].copy_from_slice(&buf[..12 + 4 + 4 + 2 * 16]);
            let mut store = SliceStore::new(&mut exact);
            let mut acc = TailU64Map::load_mut(&mut store).unwrap();
            {
                let mut m = acc.entries_mut();
                let Entry::Vacant(v) = m.entry(30).unwrap() else {
                    panic!("expected vacant 30");
                };
                v.insert(300).unwrap();
            }
            acc.commit().unwrap();
            assert_eq!(
                TailU64Map::load(&exact).unwrap().entries().get(&30),
                Some(300)
            );
        }
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = TailU64Map::load_trusted_mut(&mut store).unwrap();
            {
                let mut m = acc.entries_mut();
                // Vacant front
                let Entry::Vacant(v) = m.entry(10).unwrap() else {
                    panic!("expected vacant 10");
                };
                v.insert(100).unwrap().set(101).unwrap();
                // Vacant middle
                let Entry::Vacant(v) = m.entry(30).unwrap() else {
                    panic!("expected vacant 30");
                };
                v.insert(300).unwrap().set(301).unwrap();
                // Vacant end
                let Entry::Vacant(v) = m.entry(50).unwrap() else {
                    panic!("expected vacant 50");
                };
                v.insert(500).unwrap().set(501).unwrap();
                // Occupied replace front, middle, end
                let Entry::Occupied(o) = m.entry(10).unwrap() else {
                    panic!("expected occupied 10");
                };
                assert_eq!(o.insert(110).unwrap(), 101);
                let Entry::Occupied(o) = m.entry(30).unwrap() else {
                    panic!("expected occupied 30");
                };
                assert_eq!(o.insert(330).unwrap(), 301);
                let Entry::Occupied(o) = m.entry(50).unwrap() else {
                    panic!("expected occupied 50");
                };
                assert_eq!(o.insert(550).unwrap(), 501);
            }
            acc.commit().unwrap();
        }
        {
            let view = TailU64Map::load(&buf).unwrap();
            let got: Vec<(u64, u64)> = view.entries().iter().collect();
            assert_eq!(got, [(10, 110), (20, 200), (30, 330), (40, 400), (50, 550)]);
        }

        // Capacity rejection on VacantEntry::insert
        let mut tiny = [0u8; 12 + 4 + 4 + 2 * 16];
        {
            let mut store = SliceStore::new(&mut tiny);
            let mut acc = TailU64Map::initialize(
                &mut store,
                TailU64MapInit {
                    tag: 1,
                    entries: &[(1, 10), (3, 30)],
                },
            )
            .unwrap();
            {
                let mut m = acc.entries_mut();
                let Entry::Vacant(v) = m.entry(2).unwrap() else {
                    panic!("expected vacant");
                };
                assert_err_kind(v.insert(20), ErrorKind::Capacity);
            }
            acc.commit().unwrap();
            assert_eq!(TailU64Map::load(&tiny).unwrap().entries().len(), 2);
        }

        // 2. Sparse path (count >= 64, batch.len() <= 64, batch.len() * 8 < count) for extend_sorted & remove_sorted
        let init_pairs: Vec<(u64, u64)> = (1..=80).map(|i| (i * 10, i * 1000)).collect();
        let mut big = vec![0u8; 12 + 4 + 4 + 100 * 16];
        {
            let mut store = SliceStore::new(&mut big);
            TailU64Map::initialize(
                &mut store,
                TailU64MapInit {
                    tag: 42,
                    entries: &init_pairs,
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Sparse extend_sorted: before-first (5), overwrite-first (10), insert-middle (355), overwrite-middle (400),
        // overwrite-last (800), insert-after-last (900)
        {
            let mut store = SliceStore::new(&mut big);
            let mut acc = TailU64Map::load_trusted_mut(&mut store).unwrap();
            let added = acc
                .entries_mut()
                .extend_sorted(&[
                    (5, 55),
                    (10, 1111),
                    (355, 3555),
                    (400, 4444),
                    (800, 8888),
                    (900, 9999),
                ])
                .unwrap();
            assert_eq!(added, 3);
            assert_eq!(acc.entries_mut().extend_sorted(&[]).unwrap(), 0);
            acc.commit().unwrap();
        }
        {
            let view = TailU64Map::load(&big).unwrap();
            assert_eq!(view.entries().len(), 83);
            assert_eq!(view.entries().get(&5), Some(55));
            assert_eq!(view.entries().get(&10), Some(1111));
            assert_eq!(view.entries().get(&355), Some(3555));
            assert_eq!(view.entries().get(&400), Some(4444));
            assert_eq!(view.entries().get(&800), Some(8888));
            assert_eq!(view.entries().get(&900), Some(9999));
            assert_eq!(view.entries().get(&20), Some(2000));
            assert_eq!(view.entries().get(&790), Some(79000));
        }
        // Sparse remove_sorted: all-missing returns 0, then interior-only (tail_len > 0!),
        // then mix of missing + consecutive hits + first + last
        {
            let mut store = SliceStore::new(&mut big);
            let mut acc = TailU64Map::load_trusted_mut(&mut store).unwrap();
            assert_eq!(acc.entries_mut().remove_sorted(&[1, 15, 999]).unwrap(), 0);
            assert_eq!(acc.entries_mut().remove_sorted(&[20, 355]).unwrap(), 2);
            let removed = acc
                .entries_mut()
                .remove_sorted(&[1, 5, 10, 405, 800, 900, 999])
                .unwrap();
            assert_eq!(removed, 4);
            assert_eq!(acc.entries_mut().remove_sorted(&[]).unwrap(), 0);
            acc.commit().unwrap();
        }
        {
            let view = TailU64Map::load(&big).unwrap();
            assert_eq!(view.entries().len(), 77);
            assert_eq!(view.entries().get(&5), None);
            assert_eq!(view.entries().get(&10), None);
            assert_eq!(view.entries().get(&20), None);
            assert_eq!(view.entries().get(&30), Some(3000));
            assert_eq!(view.entries().get(&355), None);
            assert_eq!(view.entries().get(&400), Some(4444));
            assert_eq!(view.entries().get(&790), Some(79000));
            assert_eq!(view.entries().get(&800), None);
            assert_eq!(view.entries().get(&900), None);
            // Spare tail bytes after used_len must be zeroed
            let used = u32::from_le_bytes(big[8..12].try_into().unwrap()) as usize;
            assert!(big[used..].iter().all(|&b| b == 0));
        }

        // 3. Dense extend_sorted & remove_sorted + pop_first/pop_last/pop_first_n/pop_last_n/upsert/remove_range/clear/fill_values
        // Commit initialize first, then open via load_trusted_mut so all try_fixed_tail_map_* paths execute!
        let mut dense = [0u8; 512];
        {
            let mut store = SliceStore::new(&mut dense);
            TailU64Map::initialize(
                &mut store,
                TailU64MapInit {
                    tag: 9,
                    entries: &[(10, 1), (30, 3), (50, 5), (70, 7)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut dense);
            let mut acc = TailU64Map::load_trusted_mut(&mut store).unwrap();
            {
                let mut m = acc.entries_mut();
                let added = m
                    .extend_sorted(&[(5, 0), (10, 10), (20, 2), (50, 50), (60, 6), (80, 8)])
                    .unwrap();
                assert_eq!(added, 4);
                // Map: 5,10,20,30,50,60,70,80
                assert_eq!(m.try_len().unwrap(), 8);
                // Dense remove_sorted interior-only (tail_len > 0) then boundary
                assert_eq!(m.remove_sorted(&[20, 25, 30]).unwrap(), 2);
                // Map: 5,10,50,60,70,80
                assert_eq!(m.remove_sorted(&[1, 5, 80, 99]).unwrap(), 2);
                // Map: 10,50,60,70
                assert_eq!(m.remove_sorted(&[1, 99]).unwrap(), 0);
                assert_eq!(m.pop_first().unwrap(), Some((10, 10)));
                assert_eq!(m.pop_last().unwrap(), Some((70, 7)));
                // Map: 50,60
                assert_eq!(m.insert(40, 40).unwrap(), None);
                assert_eq!(m.insert(50, 500).unwrap(), Some(50));
                assert_eq!(m.insert(70, 700).unwrap(), None);
                // Map: 40,50,60,70
                assert_eq!(m.pop_first_n(0).unwrap(), 0);
                assert_eq!(m.pop_first_n(1).unwrap(), 1);
                assert_eq!(m.pop_last_n(0).unwrap(), 0);
                assert_eq!(m.pop_last_n(1).unwrap(), 1);
                // Map: 50,60
                assert_eq!(m.remove_range(50..=50).unwrap(), 1);
                assert_eq!(m.remove_range(99..100).unwrap(), 0);
                m.fill_values(777).unwrap();
                assert_eq!(m.get(&60), Some(777));
                assert_eq!(m.pop_first_n(5).unwrap(), 1);
                assert_eq!(m.pop_first().unwrap(), None);
                assert_eq!(m.pop_last().unwrap(), None);
                assert_eq!(m.remove_sorted(&[1]).unwrap(), 0);
                m.clear().unwrap();
                m.insert(1, 11).unwrap();
                m.insert(2, 22).unwrap();
                m.clear().unwrap();
                assert!(m.try_is_empty().unwrap());
            }
            acc.commit().unwrap();
        }
        let used_dense = u32::from_le_bytes(dense[8..12].try_into().unwrap()) as usize;
        assert!(dense[used_dense..].iter().all(|&b| b == 0));

        // 4. Lazy (ingress=false) validation on sole-tail fixed bool map: corrupt value, duplicate key, unsorted keys
        let bool_init: Vec<(u64, bool)> = (1..=70).map(|i| (i * 2, i % 2 == 0)).collect();
        let mut bbuf = vec![0u8; 12 + 4 + 4 + 80 * 9];
        {
            let mut store = SliceStore::new(&mut bbuf);
            TailBoolMap::initialize(
                &mut store,
                TailBoolMapInit {
                    tag: 3,
                    flags: &bool_init,
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        // Corrupt bool value at entry 5 (key = 12) -> offset 12 + 4 + 4 + 5*9 + 8
        let val_off = 12 + 4 + 4 + 5 * 9 + 8;
        #[cfg(not(feature = "verify-on-load"))]
        {
            let mut bad = bbuf.clone();
            bad[val_off] = 2;
            let mut store = SliceStore::new(&mut bad);
            let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.flags_mut().extend_sorted(&[(12, true)]),
                ErrorKind::InvalidBool,
            );
        }
        #[cfg(not(feature = "verify-on-load"))]
        {
            let mut bad = bbuf.clone();
            bad[val_off] = 2;
            let mut store = SliceStore::new(&mut bad);
            let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(acc.flags_mut().remove_sorted(&[12]), ErrorKind::InvalidBool);
        }
        #[cfg(feature = "verify-on-load")]
        {
            let mut bad = bbuf.clone();
            bad[val_off] = 2;
            let mut store = SliceStore::new(&mut bad);
            assert_err_kind(
                TailBoolMap::load_trusted_mut(&mut store).map(|_| ()),
                ErrorKind::InvalidBool,
            );
        }
        // Corrupt duplicate key in sparse binary search & dense path
        #[cfg(not(feature = "verify-on-load"))]
        {
            let mut bad = bbuf.clone();
            let k1_off = 12 + 4 + 4 + 34 * 9;
            let k2_off = 12 + 4 + 4 + 35 * 9;
            let k1 = bad[k1_off..k1_off + 8].to_vec();
            let dup_key = u64::from_be_bytes(k1.as_slice().try_into().unwrap());
            bad[k2_off..k2_off + 8].copy_from_slice(&k1);
            let mut store = SliceStore::new(&mut bad);
            let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
            assert_err_kind(
                acc.flags_mut().extend_sorted(&[(dup_key, true)]),
                ErrorKind::DuplicateKey,
            );
        }
        // Corrupt unsorted keys in dense path
        #[cfg(not(feature = "verify-on-load"))]
        {
            let mut small = [0u8; 128];
            {
                let mut store = SliceStore::new(&mut small);
                TailBoolMap::initialize(
                    &mut store,
                    TailBoolMapInit {
                        tag: 1,
                        flags: &[(10, true), (20, false), (30, true)],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            // Swap keys 10 and 20 -> unsorted
            let mut bad_unsorted = small;
            let k0 = 12 + 4 + 4;
            let k1 = k0 + 9;
            bad_unsorted[k0..k0 + 8].copy_from_slice(&20u64.to_be_bytes());
            bad_unsorted[k1..k1 + 8].copy_from_slice(&10u64.to_be_bytes());
            {
                let mut store = SliceStore::new(&mut bad_unsorted);
                let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(
                    acc.flags_mut().extend_sorted(&[(15, true)]),
                    ErrorKind::UnsortedKeys,
                );
            }
            {
                let mut store = SliceStore::new(&mut bad_unsorted);
                let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(
                    acc.flags_mut().remove_sorted(&[15]),
                    ErrorKind::UnsortedKeys,
                );
            }
            // Corrupt bool value in dense extend_sorted, dense remove_sorted, OccupiedEntry::insert, pop_first
            let mut bad_val = small;
            bad_val[k0 + 8] = 7;
            {
                let mut store = SliceStore::new(&mut bad_val);
                let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(
                    acc.flags_mut().extend_sorted(&[(10, false)]),
                    ErrorKind::InvalidBool,
                );
            }
            {
                let mut store = SliceStore::new(&mut bad_val);
                let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(acc.flags_mut().remove_sorted(&[10]), ErrorKind::InvalidBool);
            }
            {
                let mut store = SliceStore::new(&mut bad_val);
                let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
                let mut f = acc.flags_mut();
                let Entry::Occupied(o) = f.entry(10).unwrap() else {
                    panic!("expected occupied");
                };
                assert_err_kind(o.insert(false), ErrorKind::InvalidBool);
            }
            {
                let mut store = SliceStore::new(&mut bad_val);
                let mut acc = TailBoolMap::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(acc.flags_mut().pop_first(), ErrorKind::InvalidBool);
            }
        }
    }

    #[test]
    fn sole_tail_fixed_list_fast_paths_and_lazy_validation() {
        #[blubber::schema(account)]
        struct TailU64List {
            head: u32,
            items: List<u64>,
        }

        #[blubber::schema(account)]
        struct TailBoolList {
            head: u32,
            bits: List<bool>,
        }

        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = TailU64List::initialize(
                &mut store,
                TailU64ListInit {
                    head: 5,
                    items: &[10, 20, 30],
                },
            )
            .unwrap();
            {
                let mut list = acc.items_mut();
                assert!(!list.try_is_empty().unwrap());
                list.push(40).unwrap();
                list.insert(0, 5).unwrap();
                list.insert(2, 15).unwrap();
                list.insert(6, 45).unwrap();
                assert_err_kind(list.insert(8, 99), ErrorKind::IndexOutOfBounds);
                // [5, 10, 15, 20, 30, 40, 45]
                list.set(3, 22).unwrap();
                assert_err_kind(list.set(7, 99), ErrorKind::IndexOutOfBounds);
                assert_eq!(list.remove(0).unwrap(), 5);
                assert_eq!(list.remove(2).unwrap(), 22);
                assert_eq!(list.remove(4).unwrap(), 45);
                assert_err_kind(list.remove(4), ErrorKind::IndexOutOfBounds);
                // [10, 15, 30, 40]
                assert_eq!(list.pop().unwrap(), Some(40));
                list.insert_from_slice(0, &[1, 2]).unwrap();
                list.insert_from_slice(2, &[11, 12]).unwrap();
                list.insert_from_slice(7, &[90, 91]).unwrap();
                list.insert_from_slice(0, &[]).unwrap();
                assert_err_kind(
                    list.insert_from_slice(10, &[0]),
                    ErrorKind::IndexOutOfBounds,
                );
                // [1, 2, 11, 12, 10, 15, 30, 90, 91]
                assert_eq!(list.swap_remove(0).unwrap(), 1);
                // [91, 2, 11, 12, 10, 15, 30, 90]
                assert_eq!(list.swap_remove(7).unwrap(), 90);
                // [91, 2, 11, 12, 10, 15, 30]
                assert_eq!(list.remove_range(1..3).unwrap(), 2);
                // [91, 12, 10, 15, 30]
                assert_eq!(list.remove_range(2..2).unwrap(), 0);
                assert_err_kind(
                    list.remove_range(core::ops::Range { start: 4, end: 2 }),
                    ErrorKind::IndexOutOfBounds,
                );
                list.truncate(10).unwrap(); // no-op
                list.truncate(3).unwrap();
                // [91, 12, 10]
                let got: Vec<u64> = list.iter().collect();
                assert_eq!(got, [91, 12, 10]);
                list.fill(7).unwrap();
                assert_eq!(list.iter().collect::<Vec<_>>(), [7, 7, 7]);
                list.clear().unwrap();
                assert!(list.try_is_empty().unwrap());
                assert_eq!(list.pop().unwrap(), None);
                list.extend_from_slice(&[100, 200]).unwrap();
                assert_eq!(list.iter().collect::<Vec<_>>(), [100, 200]);
            }
            acc.commit().unwrap();
        }
        let used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        assert!(buf[used..].iter().all(|&b| b == 0));

        // Non-tail fixed list swap_remove (exercises swap_remove_fixed_list) + exact-fit tail list growth
        #[blubber::schema(account)]
        struct NonTailListAcc {
            items: List<u64>,
            note: Str,
        }
        let mut ntbuf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut ntbuf);
            let mut acc = NonTailListAcc::initialize(
                &mut store,
                NonTailListAccInit {
                    items: &[100, 200, 300, 400],
                    note: "keep",
                },
            )
            .unwrap();
            assert_eq!(acc.items_mut().swap_remove(0).unwrap(), 100);
            assert_eq!(acc.items_mut().swap_remove(1).unwrap(), 200);
            assert_eq!(acc.items_mut().swap_remove(1).unwrap(), 300);
            assert_eq!(acc.items_mut().swap_remove(0).unwrap(), 400);
            assert_eq!(acc.note_mut().get(), "keep");
            acc.commit().unwrap();
        }
        {
            let v = NonTailListAcc::load(&ntbuf).unwrap();
            assert_eq!(v.items().try_len().unwrap(), 0);
            assert!(v.items().try_is_empty().unwrap());
        }
        // Exact-fit push / insert / insert_from_slice on sole-tail list (hits new_used == bytes.len())
        let mut exact_list = [0u8; 12 + 4 + 4 + 4 * 8];
        {
            let mut store = SliceStore::new(&mut exact_list);
            TailU64List::initialize(
                &mut store,
                TailU64ListInit {
                    head: 1,
                    items: &[10],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        {
            let mut store = SliceStore::new(&mut exact_list);
            let mut acc = TailU64List::load_trusted_mut(&mut store).unwrap();
            acc.items_mut().push(20).unwrap();
            acc.items_mut().insert(1, 15).unwrap();
            acc.items_mut().insert_from_slice(3, &[30]).unwrap();
            assert_err_kind(acc.items_mut().push(40), ErrorKind::Capacity);
            acc.commit().unwrap();
        }
        let ex_view = TailU64List::load(&exact_list).unwrap();
        assert_eq!(ex_view.items().try_len().unwrap(), 4);
        assert!(!ex_view.items().try_is_empty().unwrap());
        assert_eq!(ex_view.items().iter().collect::<Vec<_>>(), [10, 15, 20, 30]);

        // Lazy validation of corrupt bool on sole-tail list pop/remove/swap_remove (which decode T::Removed)
        let mut bbuf = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut bbuf);
            TailBoolList::initialize(
                &mut store,
                TailBoolListInit {
                    head: 1,
                    bits: &[true, false, true, false],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let b0 = 12 + 4 + 4;
        for (idx, op) in [(3, 0), (1, 1), (0, 2)] {
            let mut bad = bbuf;
            bad[b0 + idx] = 9;
            let mut store = SliceStore::new(&mut bad);
            #[cfg(feature = "verify-on-load")]
            {
                let _ = op;
                assert_err_kind(
                    TailBoolList::load_trusted_mut(&mut store).map(|_| ()),
                    ErrorKind::InvalidBool,
                );
            }
            #[cfg(not(feature = "verify-on-load"))]
            {
                let mut acc = TailBoolList::load_trusted_mut(&mut store).unwrap();
                let res: blubber::Result<()> = match op {
                    0 => acc.bits_mut().pop().map(|_| ()),
                    1 => acc.bits_mut().remove(1).map(|_| ()),
                    _ => acc.bits_mut().swap_remove(0).map(|_| ()),
                };
                assert_err_kind(res, ErrorKind::InvalidBool);
            }
        }
    }

    #[test]
    fn reader_keys_values_nth_size_hint_and_search_key_widths() {
        // Test MapKeys / TryMapKeys / MapValues size_hint, nth, nth_back
        #[blubber::schema(account)]
        struct ReaderU64Map {
            seq: u64,
            levels: Map<u64, u64>,
        }
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            ReaderU64Map::initialize(
                &mut store,
                ReaderU64MapInit {
                    seq: 1,
                    levels: &[(10, 100), (20, 200), (30, 300), (40, 400), (50, 500)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let view = ReaderU64Map::load(&buf).unwrap();
        let m = view.levels();
        assert!(!m.try_is_empty().unwrap());
        assert!(!m.is_empty());

        let mut ks = m.keys();
        assert_eq!(ks.size_hint(), (5, Some(5)));
        assert_eq!(ks.nth(1), Some(20));
        assert_eq!(ks.size_hint(), (3, Some(3)));
        assert_eq!(ks.nth_back(1), Some(40));
        assert_eq!(ks.size_hint(), (1, Some(1)));
        #[allow(clippy::iter_nth_zero)]
        {
            assert_eq!(ks.nth(0), Some(30));
            assert_eq!(ks.size_hint(), (0, Some(0)));
            assert_eq!(ks.nth(0), None);
        }
        assert_eq!(ks.nth_back(0), None);

        let mut tks = m.try_keys();
        assert_eq!(tks.size_hint(), (5, Some(5)));
        assert_eq!(tks.nth(2), Some(Ok(30)));
        assert_eq!(tks.size_hint(), (2, Some(2)));
        assert_eq!(tks.nth_back(1), Some(Ok(40)));
        assert_eq!(tks.size_hint(), (0, Some(0)));
        assert_eq!(tks.nth(5), None);
        assert_eq!(tks.nth_back(5), None);

        let mut vs = m.values();
        assert_eq!(vs.size_hint(), (5, Some(5)));
        assert_eq!(vs.nth(1), Some(200));
        assert_eq!(vs.size_hint(), (3, Some(3)));
        assert_eq!(vs.nth_back(1), Some(400));
        assert_eq!(vs.size_hint(), (1, Some(1)));
        assert_eq!(vs.nth(5), None);
        assert_eq!(vs.nth_back(5), None);

        // Test search_key_bytes across all specialized key widths: u8, u16, u32, u64, u128, Address
        #[blubber::schema(account)]
        struct MultiWidthMaps {
            m1: Map<u8, u8>,
            m2: Map<u16, u8>,
            m4: Map<u32, u8>,
            m8: Map<u64, u8>,
            m16: Map<u128, u8>,
            m32: Map<Address, u8>,
        }
        let a = |b0: u8, b8: u8, b16: u8, b24: u8| {
            let mut arr = [0u8; 32];
            arr[0] = b0;
            arr[8] = b8;
            arr[16] = b16;
            arr[24] = b24;
            Address::new_from_array(arr)
        };
        let addrs = [
            a(1, 0, 0, 0),
            a(1, 0, 0, 5),
            a(1, 0, 2, 0),
            a(1, 3, 0, 0),
            a(2, 0, 0, 0),
        ];
        let mut mbuf = [0u8; 1024];
        {
            let mut store = SliceStore::new(&mut mbuf);
            MultiWidthMaps::initialize(
                &mut store,
                MultiWidthMapsInit {
                    m1: &[(10, 1), (20, 2), (30, 3)],
                    m2: &[(100, 1), (200, 2), (300, 3)],
                    m4: &[(1000, 1), (2000, 2), (3000, 3)],
                    m8: &[(10_000, 1), (20_000, 2), (30_000, 3)],
                    m16: &[
                        ((1u128 << 64) | 1, 1),
                        ((1u128 << 64) | 2, 2),
                        ((2u128 << 64) | 1, 3),
                    ],
                    m32: &[
                        (addrs[0], 10),
                        (addrs[1], 11),
                        (addrs[2], 12),
                        (addrs[3], 13),
                        (addrs[4], 14),
                    ],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mv = MultiWidthMaps::load(&mbuf).unwrap();
        assert_eq!(mv.m1().get(&10), Some(1));
        assert_eq!(mv.m1().get(&25), None);
        assert_eq!(mv.m2().get(&200), Some(2));
        assert_eq!(mv.m2().get(&50), None);
        assert_eq!(mv.m4().get(&3000), Some(3));
        assert_eq!(mv.m4().get(&4000), None);
        assert_eq!(mv.m8().get(&20_000), Some(2));
        assert_eq!(mv.m8().get(&15_000), None);
        assert_eq!(mv.m16().get(&((1u128 << 64) | 2)), Some(2));
        assert_eq!(mv.m16().get(&((1u128 << 64) | 1)), Some(1));
        assert_eq!(mv.m16().get(&((2u128 << 64) | 1)), Some(3));
        assert_eq!(mv.m16().get(&((1u128 << 64) | 9)), None);
        assert_eq!(mv.m16().get(&(1u128 << 64)), None);
        assert_eq!(mv.m16().get(&9u128), None);
        assert_eq!(mv.m16().get(&(3u128 << 64)), None);
        for (i, addr) in addrs.iter().enumerate() {
            assert_eq!(mv.m32().get(addr), Some(10 + i as u8));
        }
        assert_eq!(mv.m32().get(&a(0, 0, 0, 0)), None);
        assert_eq!(mv.m32().get(&a(1, 0, 0, 3)), None);
        assert_eq!(mv.m32().get(&a(1, 0, 0, 9)), None);
        assert_eq!(mv.m32().get(&a(1, 0, 1, 0)), None);
        assert_eq!(mv.m32().get(&a(1, 0, 3, 0)), None);
        assert_eq!(mv.m32().get(&a(1, 2, 0, 0)), None);
        assert_eq!(mv.m32().get(&a(1, 9, 0, 0)), None);
        assert_eq!(mv.m32().get(&a(3, 0, 0, 0)), None);
    }

    #[test]
    fn mutable_helpers_str_truncate_option_mut_and_remove_into() {
        #[blubber::schema(account)]
        struct MiscAcc {
            text: Str,
            opt: Option<u64>,
            items: Map<u32, u64>,
        }
        let mut buf = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = MiscAcc::initialize(
                &mut store,
                MiscAccInit {
                    text: "héllo",
                    opt: Some(42),
                    items: &[(1, 100), (2, 200)],
                },
            )
            .unwrap();
            // StrMut::truncate: equal/larger len no-op, invalid UTF-8 boundary error, shrink
            acc.text_mut().truncate(6).unwrap();
            acc.text_mut().truncate(99).unwrap();
            assert_eq!(acc.text_mut().get(), "héllo");
            assert_err_kind(acc.text_mut().truncate(2), ErrorKind::Utf8Boundary);
            acc.text_mut().truncate(3).unwrap();
            assert_eq!(acc.text_mut().get(), "hé");
            // OptionMut::into_get_mut & some_mut
            acc.opt_mut()
                .into_get_mut()
                .unwrap()
                .unwrap()
                .set(43)
                .unwrap();
            acc.opt_mut().some_mut().unwrap().set(44).unwrap();
            acc.opt_mut().set(None).unwrap();
            assert!(acc.opt_mut().into_get_mut().unwrap().is_none());
            assert_err_kind(acc.opt_mut().some_mut(), ErrorKind::MissingValue);
            // MapMut::remove_into: miss, too-small buffer, hit
            let mut dst = [0u8; 8];
            assert_eq!(acc.items_mut().remove_into(&99, &mut dst).unwrap(), None);
            assert_err_kind(
                acc.items_mut().remove_into(&1, &mut dst[..4]),
                ErrorKind::Capacity,
            );
            assert_eq!(acc.items_mut().remove_into(&1, &mut dst).unwrap(), Some(8));
            assert_eq!(u64::from_le_bytes(dst), 100);
            // MapMut::try_for_each_mut
            acc.items_mut()
                .try_for_each_mut(|_k, v| v.set(202))
                .unwrap();
            assert_eq!(acc.items_mut().get(&2), Some(202));
            acc.commit().unwrap();
        }
    }

    #[test]
    fn v040_mutation_edge_coverage() {
        use blubber::Entry;

        // 1. VecStore::reserve (kills grow_to > -> == / < / >=)
        #[cfg(feature = "alloc")]
        {
            use blubber::VecStore;
            #[blubber::schema(account)]
            struct GrowAcc {
                items: List<u64>,
            }
            let mut backing = vec![0u8; 64];
            let mut store = VecStore::new(&mut backing);
            let mut acc = GrowAcc::initialize(&mut store, GrowAccInit { items: &[1, 2] }).unwrap();
            let before_len = acc.storage_len();
            // No-op when required <= storage_len
            acc.reserve(0).unwrap();
            assert_eq!(acc.storage_len(), before_len);
            // Actually grows when required > storage_len
            acc.reserve(128).unwrap();
            assert!(acc.storage_len() > before_len);
            assert!(acc.storage_len() >= acc.used_len() + 128);
            acc.commit().unwrap();
            assert_eq!(GrowAcc::load(&backing).unwrap().items().len(), 2);
        }

        // 2. Non-fixed-offset borrow_fixed_bytes_mut (kills edit.rs:1150, 1154)
        {
            #[blubber::schema]
            struct VarWithBytes {
                name: Str,
                code: [u8; 4],
            }
            #[blubber::schema(account)]
            struct VarBytesAcc {
                rows: List<VarWithBytes>,
            }
            let mut buf = [0u8; 256];
            {
                let mut store = SliceStore::new(&mut buf);
                let mut acc = VarBytesAcc::initialize(
                    &mut store,
                    VarBytesAccInit {
                        rows: &[VarWithBytesInit {
                            name: "alpha",
                            code: *b"ABCD",
                        }],
                    },
                )
                .unwrap();
                {
                    let mut row = acc.rows_mut().into_get_mut(0).unwrap().unwrap();
                    let mut code = row.code_mut();
                    let raw = code.as_bytes_mut().unwrap();
                    assert_eq!(raw, b"ABCD");
                    raw.copy_from_slice(b"WXYZ");
                }
                acc.commit().unwrap();
            }
            assert_eq!(
                VarBytesAcc::load(&buf)
                    .unwrap()
                    .rows()
                    .get(0)
                    .unwrap()
                    .code(),
                *b"WXYZ"
            );
        }

        // 3. Dense remove_sorted with kept prefix (w > 0 && w != run_start -> kills edit.rs:3208)
        {
            #[blubber::schema(account)]
            struct KeepPrefixMap {
                tag: u32,
                m: Map<u64, u64>,
            }
            let mut buf = [0u8; 256];
            {
                let mut store = SliceStore::new(&mut buf);
                KeepPrefixMap::initialize(
                    &mut store,
                    KeepPrefixMapInit {
                        tag: 1,
                        m: &[(10, 1), (20, 2), (30, 3), (40, 4), (50, 5)],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            {
                let mut store = SliceStore::new(&mut buf);
                let mut acc = KeepPrefixMap::load_trusted_mut(&mut store).unwrap();
                // Keep 10 (w=1), drop 20, keep 30 (shifted from index 2 -> 1 with w=1 > 0!), drop 40, keep 50
                assert_eq!(acc.m_mut().remove_sorted(&[20, 40]).unwrap(), 2);
                acc.commit().unwrap();
            }
            let got: Vec<(u64, u64)> = KeepPrefixMap::load(&buf).unwrap().m().iter().collect();
            assert_eq!(got, [(10, 1), (30, 3), (50, 5)]);
        }

        // 4. Non-reusable fixed Schema (__MEASURE_REUSABLE = false) on sole-tail list & map
        //    (kills !__MEASURE_REUSABLE && measure != width across push/insert/bulk_insert/replace/upsert/entry/fill/extend_sorted)
        {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            struct CheckedByte(u8);
            impl blubber::Fixed for CheckedByte {
                const SIZE: u32 = 1;
                const __ENCODER_AUDITED: bool = true;
                fn decode(bytes: &[u8]) -> blubber::Result<Self> {
                    Ok(Self(bytes[0]))
                }
                fn encode_into(self, dst: &mut [u8]) {
                    dst[0] = self.0;
                }
            }
            impl blubber::Schema for CheckedByte {
                const KIND: blubber::Kind = blubber::Kind::Fixed;
                const FIXED_SIZE: Option<u32> = Some(1);
                const MIN_SIZE: u32 = 1;
                const LAYOUT: &'static blubber::__private::Layout = <u8 as blubber::Schema>::LAYOUT;
                const WIRE_DESCRIPTOR: &'static blubber::identity::WireDescriptor =
                    <u8 as blubber::Schema>::WIRE_DESCRIPTOR;
                const __LEN: usize = <u8 as blubber::Schema>::__LEN;
                const __HEADER: &'static [u32] = <u8 as blubber::Schema>::__HEADER;
                const __ENCODER_AUDITED: bool = true;
                const __MEASURE_REUSABLE: bool = false;
                type __Children = blubber::__private::Nil;
                type Read<'a> = Self;
                type Mut<'a> = blubber::ScalarMut<'a, Self>;
                type Init<'a> = Self;
                type Removed = Self;
                fn measure(input: &Self::Init<'_>) -> blubber::Result<u32> {
                    if input.0 == 255 {
                        Err(ErrorKind::InvalidBoundary.into())
                    } else if input.0 == 254 {
                        Ok(2) // wrong width != 1
                    } else {
                        Ok(1)
                    }
                }
                fn encode(input: &Self::Init<'_>, out: &mut [u8]) {
                    out[0] = input.0;
                }
                fn read(view: blubber::View<'_>) -> blubber::Result<Self::Read<'_>> {
                    view.read_fixed()
                }
                fn read_removed(view: blubber::View<'_>) -> blubber::Result<Self::Removed> {
                    view.read_fixed()
                }
                fn project<'a>(proj: blubber::__private::Projection<'a, Self>) -> Self::Mut<'a> {
                    blubber::ScalarMut::from_edit(proj)
                }
            }
            #[cfg(feature = "alloc")]
            impl blubber::OwnedSchema for CheckedByte {
                type Owned = Self;
                fn decode_owned(view: blubber::View<'_>) -> blubber::Result<Self> {
                    view.read_fixed()
                }
                fn measure_owned(_: &Self) -> blubber::Result<u32> {
                    Ok(1)
                }
                fn encode_owned(value: &Self, dst: &mut [u8]) {
                    dst[0] = value.0;
                }
            }
            #[blubber::schema(account)]
            struct CheckedListAcc {
                xs: List<CheckedByte>,
            }
            #[blubber::schema(account)]
            struct CheckedMapAcc {
                ms: Map<u64, CheckedByte>,
            }
            let mut lbuf = [0u8; 128];
            {
                let mut store = SliceStore::new(&mut lbuf);
                CheckedListAcc::initialize(
                    &mut store,
                    CheckedListAccInit {
                        xs: &[CheckedByte(1)],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            {
                let mut store = SliceStore::new(&mut lbuf);
                let mut acc = CheckedListAcc::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(
                    acc.xs_mut().push(CheckedByte(254)),
                    ErrorKind::InvalidBoundary,
                );
                assert_err_kind(
                    acc.xs_mut().insert(0, CheckedByte(254)),
                    ErrorKind::InvalidBoundary,
                );
                assert_err_kind(
                    acc.xs_mut().insert_from_slice(0, &[CheckedByte(254)]),
                    ErrorKind::InvalidBoundary,
                );
                assert_err_kind(
                    acc.xs_mut().set(0, CheckedByte(254)),
                    ErrorKind::InvalidBoundary,
                );
                acc.xs_mut().push(CheckedByte(2)).unwrap();
                acc.commit().unwrap();
            }
            let mut mbuf = [0u8; 128];
            {
                let mut store = SliceStore::new(&mut mbuf);
                CheckedMapAcc::initialize(
                    &mut store,
                    CheckedMapAccInit {
                        ms: &[(10, CheckedByte(1))],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            {
                let mut store = SliceStore::new(&mut mbuf);
                let mut acc = CheckedMapAcc::load_trusted_mut(&mut store).unwrap();
                assert_err_kind(
                    acc.ms_mut().insert(10, CheckedByte(254)),
                    ErrorKind::InvalidBoundary,
                );
                assert_err_kind(
                    acc.ms_mut().insert(20, CheckedByte(254)),
                    ErrorKind::InvalidBoundary,
                );
                assert_err_kind(
                    acc.ms_mut().fill_values(CheckedByte(254)),
                    ErrorKind::InvalidBoundary,
                );
                assert_err_kind(
                    acc.ms_mut().extend_sorted(&[(20, CheckedByte(254))]),
                    ErrorKind::InvalidBoundary,
                );
                {
                    let mut m = acc.ms_mut();
                    let Entry::Vacant(v) = m.entry(20).unwrap() else {
                        panic!("expected vacant");
                    };
                    assert_err_kind(v.insert(CheckedByte(254)), ErrorKind::InvalidBoundary);
                }
                {
                    let mut m = acc.ms_mut();
                    let Entry::Occupied(o) = m.entry(10).unwrap() else {
                        panic!("expected occupied");
                    };
                    assert_err_kind(o.insert(CheckedByte(254)), ErrorKind::InvalidBoundary);
                }
                acc.commit().unwrap();
            }
        }

        // 5. search_key_bytes word-2 / word-1 both < and > directions (kills readers.rs:490, 530)
        {
            #[blubber::schema(account)]
            struct WideSearchAcc {
                m16: Map<u128, u8>,
                m32: Map<Address, u8>,
            }
            let a = |b16: u8| {
                let mut arr = [0u8; 32];
                arr[0] = 1;
                arr[8] = 1;
                arr[16] = b16;
                Address::new_from_array(arr)
            };
            let mut buf = [0u8; 512];
            {
                let mut store = SliceStore::new(&mut buf);
                WideSearchAcc::initialize(
                    &mut store,
                    WideSearchAccInit {
                        m16: &[
                            ((1u128 << 64) | 10, 1),
                            ((1u128 << 64) | 20, 2),
                            ((1u128 << 64) | 30, 3),
                            ((1u128 << 64) | 40, 4),
                            ((1u128 << 64) | 50, 5),
                        ],
                        m32: &[(a(10), 1), (a(20), 2), (a(30), 3), (a(40), 4), (a(50), 5)],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            let v = WideSearchAcc::load(&buf).unwrap();
            assert_eq!(v.m16().get(&((1u128 << 64) | 10)), Some(1));
            assert_eq!(v.m16().get(&((1u128 << 64) | 50)), Some(5));
            assert_eq!(v.m16().get(&((1u128 << 64) | 35)), None);
            assert_eq!(v.m32().get(&a(10)), Some(1));
            assert_eq!(v.m32().get(&a(50)), Some(5));
            assert_eq!(v.m32().get(&a(35)), None);

            // 6. compare_keys_fast multi-limb shared-prefix ordering (kills readers.rs:411, 415, 438)
            let mut m16_vals = [0u8; 3];
            let mut n16 = 0usize;
            for (_, val) in v.m16().range(((1u128 << 64) | 20)..=((1u128 << 64) | 40)) {
                m16_vals[n16] = val;
                n16 += 1;
            }
            assert_eq!(n16, 3);
            assert_eq!(m16_vals, [2, 3, 4]);

            let mut m32_vals = [0u8; 3];
            let mut n32 = 0usize;
            for (_, val) in v.m32().range(a(20)..=a(40)) {
                m32_vals[n32] = val;
                n32 += 1;
            }
            assert_eq!(n32, 3);
            assert_eq!(m32_vals, [2, 3, 4]);

            // Exercise 32-byte keys differing in limb 1 (byte 8) and limb 3 (byte 24)
            let a_limb1 = |b8: u8| {
                let mut arr = [0u8; 32];
                arr[0] = 1;
                arr[8] = b8;
                Address::new_from_array(arr)
            };
            let a_limb3 = |b24: u8| {
                let mut arr = [0u8; 32];
                arr[0] = 1;
                arr[8] = 1;
                arr[16] = 1;
                arr[24] = b24;
                Address::new_from_array(arr)
            };
            let mut buf2 = [0u8; 512];
            {
                let mut store = SliceStore::new(&mut buf2);
                WideSearchAcc::initialize(
                    &mut store,
                    WideSearchAccInit {
                        m16: &[(10, 1), (20, 2)],
                        m32: &[
                            (a_limb3(10), 1),
                            (a_limb3(20), 2),
                            (a_limb3(30), 3),
                            (a_limb1(10), 4),
                            (a_limb1(20), 5),
                            (a_limb1(30), 6),
                        ],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            let v2 = WideSearchAcc::load(&buf2).unwrap();
            assert_eq!(v2.m32().range(a_limb1(20)..=a_limb1(20)).count(), 1);
            assert_eq!(v2.m32().range(a_limb3(20)..=a_limb3(20)).count(), 1);
        }
    }
}
