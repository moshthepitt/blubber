//! Integration tests for 0.3.0 Wave 1 ergonomics (`V5`, `V14`, `AF9`, `V2`).

#![forbid(unsafe_code)]

use core::ops::Bound;

use blubber::{ErrorKind, List, Map, Schema, Str, View};

#[test]
fn list_ref_first_last_and_double_ended_iterators_no_std() {
    // Fixed list: [10u16, 20, 30, 40]
    let mut fixed_bytes = [0u8; 4 + 4 * 2];
    fixed_bytes[0..4].copy_from_slice(&4u32.to_le_bytes());
    fixed_bytes[4..6].copy_from_slice(&10u16.to_le_bytes());
    fixed_bytes[6..8].copy_from_slice(&20u16.to_le_bytes());
    fixed_bytes[8..10].copy_from_slice(&30u16.to_le_bytes());
    fixed_bytes[10..12].copy_from_slice(&40u16.to_le_bytes());
    let list = View::new(&fixed_bytes, *List::<u16>::LAYOUT, 12)
        .unwrap()
        .read::<List<u16>>()
        .unwrap();
    assert_eq!(list.try_first(), Ok(Some(10)));
    assert_eq!(list.first(), Some(10));
    assert_eq!(list.try_last(), Ok(Some(40)));
    assert_eq!(list.last(), Some(40));

    // DoubleEndedIterator mixed front/back on TryListIter & ListIter
    let mut try_it = list.try_iter();
    assert_eq!(try_it.next(), Some(Ok(10)));
    assert_eq!(try_it.next_back(), Some(Ok(40)));
    assert_eq!(try_it.size_hint(), (1, Some(2)));
    assert_eq!(try_it.next_back(), Some(Ok(30)));
    assert_eq!(try_it.next(), Some(Ok(20)));
    assert_eq!(try_it.next(), None);
    assert_eq!(try_it.next_back(), None);

    let mut it = list.iter();
    assert_eq!(it.nth(1), Some(20));
    assert_eq!(it.nth_back(0), Some(40));
    assert_eq!(it.next(), Some(30));
    assert_eq!(it.next_back(), None);

    assert_eq!(list.try_iter().nth(3), Some(Ok(40)));
    assert_eq!(list.try_iter().nth(4), None);
    assert_eq!(list.try_iter().nth(usize::MAX), None);
    assert_eq!(list.try_iter().nth_back(3), Some(Ok(10)));
    assert_eq!(list.try_iter().nth_back(4), None);
    assert_eq!(list.try_iter().nth_back(usize::MAX), None);

    // Empty fixed list
    let empty_bytes = [0u8; 4];
    let empty = View::new(&empty_bytes, *List::<u16>::LAYOUT, 12)
        .unwrap()
        .read::<List<u16>>()
        .unwrap();
    assert_eq!(empty.try_first(), Ok(None));
    assert_eq!(empty.first(), None);
    assert_eq!(empty.try_last(), Ok(None));
    assert_eq!(empty.last(), None);
    assert_eq!(empty.try_iter().next_back(), None);
    assert_eq!(empty.iter().nth_back(0), None);

    // Indexed list: ["alpha", "", "gamma", "delta"]
    // ends: 5, 5, 10; payload: "alphagammadelta" (len 15)
    let mut indexed = [0u8; 4 + 3 * 4 + 15];
    indexed[0..4].copy_from_slice(&4u32.to_le_bytes());
    indexed[4..8].copy_from_slice(&5u32.to_le_bytes());
    indexed[8..12].copy_from_slice(&5u32.to_le_bytes());
    indexed[12..16].copy_from_slice(&10u32.to_le_bytes());
    indexed[16..].copy_from_slice(b"alphagammadelta");
    let slist = View::new(&indexed, *List::<Str>::LAYOUT, 12)
        .unwrap()
        .read::<List<Str>>()
        .unwrap();
    assert_eq!(slist.try_first(), Ok(Some("alpha")));
    assert_eq!(slist.first(), Some("alpha"));
    assert_eq!(slist.try_last(), Ok(Some("delta")));
    assert_eq!(slist.last(), Some("delta"));

    let mut sit = slist.try_iter();
    assert_eq!(sit.next_back(), Some(Ok("delta")));
    assert_eq!(sit.nth(1), Some(Ok("")));
    assert_eq!(sit.next(), Some(Ok("gamma")));
    assert_eq!(sit.next(), None);
    assert_eq!(sit.next_back(), None);

    let mut sit2 = slist.iter();
    assert_eq!(sit2.nth_back(2), Some(""));
    assert_eq!(sit2.next_back(), Some("alpha"));
    assert_eq!(sit2.next(), None);

    // Lazy skip in nth does not validate skipped invalid UTF-8 item.
    let mut bad_middle = indexed;
    bad_middle[16 + 5] = 0xff; // invalid UTF-8 in item 2 ("gamma")
    let blist = View::new(&bad_middle, *List::<Str>::LAYOUT, 12)
        .unwrap()
        .read::<List<Str>>()
        .unwrap();
    assert_eq!(blist.try_iter().nth(3), Some(Ok("delta")));
    assert_eq!(blist.try_iter().nth_back(2), Some(Ok("")));
    let mut back_err = blist.try_iter();
    assert_eq!(back_err.next_back(), Some(Ok("delta")));
    assert!(matches!(
        back_err.next_back(),
        Some(Err(blubber::Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        }))
    ));
    // Fused after error
    assert_eq!(back_err.next_back(), None);
    assert_eq!(back_err.next(), None);
}

#[test]
fn map_ref_first_last_range_and_iterators_no_std() {
    // Fixed map<u8, u16>: [(10, 100), (20, 200), (30, 300), (40, 400)]
    let mut bytes = [0u8; 4 + 4 * 3];
    bytes[0..4].copy_from_slice(&4u32.to_le_bytes());
    for (i, (k, v)) in [(10u8, 100u16), (20, 200), (30, 300), (40, 400)]
        .into_iter()
        .enumerate()
    {
        let at = 4 + i * 3;
        bytes[at] = k;
        bytes[at + 1..at + 3].copy_from_slice(&v.to_le_bytes());
    }
    let map = View::new(&bytes, *Map::<u8, u16>::LAYOUT, 12)
        .unwrap()
        .read::<Map<u8, u16>>()
        .unwrap();
    assert_eq!(map.try_first_key_value(), Ok(Some((10, 100))));
    assert_eq!(map.first_key_value(), Some((10, 100)));
    assert_eq!(map.try_last_key_value(), Ok(Some((40, 400))));
    assert_eq!(map.last_key_value(), Some((40, 400)));

    // Range queries: inclusive, exclusive, unbounded, singleton, empty
    let mut r = map.try_range(15..=30).unwrap();
    assert_eq!(r.size_hint(), (1, Some(2)));
    assert_eq!(r.next(), Some(Ok((20, 200))));
    assert_eq!(r.next_back(), Some(Ok((30, 300))));
    assert_eq!(r.next(), None);
    assert_eq!(r.next_back(), None);

    let mut r2 = map.range((Bound::Excluded(10), Bound::Excluded(40)));
    assert_eq!(r2.next_back(), Some((30, 300)));
    assert_eq!(r2.next(), Some((20, 200)));
    assert_eq!(r2.next(), None);

    assert_eq!(map.range(20..20).next(), None);
    assert_eq!(
        map.range((Bound::Excluded(20), Bound::Included(20))).next(),
        None
    );
    assert_eq!(map.range(20..=20).next(), Some((20, 200)));
    assert_eq!(map.range(..10).next(), None);
    assert_eq!(map.range(41..).next(), None);

    // Invalid bounds return InvalidBoundary
    #[allow(clippy::reversed_empty_ranges)]
    {
        assert_eq!(
            map.try_range(30..20).err(),
            Some(ErrorKind::InvalidBoundary.into())
        );
    }
    assert_eq!(
        map.try_range((Bound::Excluded(20), Bound::Excluded(20)))
            .err(),
        Some(ErrorKind::InvalidBoundary.into())
    );

    // TryMapValues DoubleEndedIterator + O(1) nth/nth_back
    let mut vals = map.try_values();
    assert_eq!(vals.len(), 4);
    assert_eq!(vals.next_back(), Some(Ok(400)));
    assert_eq!(vals.nth(1), Some(Ok(200)));
    assert_eq!(vals.nth_back(0), Some(Ok(300)));
    assert_eq!(vals.next(), None);
    assert_eq!(vals.next_back(), None);

    // TryMapIter / MapIter nth & nth_back
    assert_eq!(map.try_iter().nth(2), Some(Ok((30, 300))));
    assert_eq!(map.try_iter().nth_back(2), Some(Ok((20, 200))));
    assert_eq!(map.iter().nth(3), Some((40, 400)));
    assert_eq!(map.iter().nth_back(3), Some((10, 100)));
    assert_eq!(map.iter().nth(4), None);
    assert_eq!(map.iter().nth_back(4), None);

    // Indexed map<u8, Str>: [(1, "aa"), (2, "bbb"), (3, "c")]
    let mut ibytes = [0u8; 4 + 3 * 5 + 6];
    ibytes[0..4].copy_from_slice(&3u32.to_le_bytes());
    ibytes[4] = 1;
    ibytes[5..9].copy_from_slice(&2u32.to_le_bytes());
    ibytes[9] = 2;
    ibytes[10..14].copy_from_slice(&5u32.to_le_bytes());
    ibytes[14] = 3;
    ibytes[15..19].copy_from_slice(&6u32.to_le_bytes());
    ibytes[19..].copy_from_slice(b"aabbbc");
    let imap = View::new(&ibytes, *Map::<u8, Str>::LAYOUT, 12)
        .unwrap()
        .read::<Map<u8, Str>>()
        .unwrap();
    assert_eq!(imap.try_first_key_value(), Ok(Some((1, "aa"))));
    assert_eq!(imap.try_last_key_value(), Ok(Some((3, "c"))));
    let mut ir = imap.try_range(2..=3).unwrap();
    assert_eq!(ir.next_back(), Some(Ok((3, "c"))));
    assert_eq!(ir.next(), Some(Ok((2, "bbb"))));
    assert_eq!(ir.next(), None);

    let mut ir2 = imap.try_range(1..3).unwrap();
    assert_eq!(ir2.next(), Some(Ok((1, "aa"))));
    assert_eq!(ir2.next(), Some(Ok((2, "bbb"))));
    assert_eq!(ir2.next(), None);

    assert_eq!(imap.try_iter().nth(2), Some(Ok((3, "c"))));
    assert_eq!(imap.try_iter().nth_back(1), Some(Ok((2, "bbb"))));

    // Empty map still rejects inverted/excluded-equal bounds
    let empty_bytes = [0u8; 4];
    let emap = View::new(&empty_bytes, *Map::<u8, u16>::LAYOUT, 12)
        .unwrap()
        .read::<Map<u8, u16>>()
        .unwrap();
    assert_eq!(emap.try_first_key_value(), Ok(None));
    assert_eq!(emap.try_last_key_value(), Ok(None));
    #[allow(clippy::reversed_empty_ranges)]
    {
        assert_eq!(
            emap.try_range(5..2).err(),
            Some(ErrorKind::InvalidBoundary.into())
        );
    }
    assert_eq!(
        emap.try_range((Bound::Excluded(5), Bound::Excluded(5)))
            .err(),
        Some(ErrorKind::InvalidBoundary.into())
    );
    assert_eq!(emap.try_range(..).unwrap().next(), None);
}

#[test]
fn try_map_values_reverse_and_skip_preserve_error_offsets_and_continue() {
    // Map<u8, bool>: [(1, true), (2, invalid=2), (3, false)] at base 20
    // Slot 0: key@24, val@25; Slot 1: key@26, val@27; Slot 2: key@28, val@29
    let bytes = [3, 0, 0, 0, 1, 1, 2, 2, 3, 0];
    let map = View::new(&bytes, *Map::<u8, bool>::LAYOUT, 20)
        .unwrap()
        .read::<Map<u8, bool>>()
        .unwrap();
    let mut vals = map.try_values();
    assert_eq!(vals.next_back(), Some(Ok(false)));
    assert!(matches!(
        vals.next_back(),
        Some(Err(blubber::Error::Fault {
            kind: ErrorKind::InvalidBool,
            offset: 27,
        }))
    ));
    // Continues after value fault
    assert_eq!(vals.next_back(), Some(Ok(true)));
    assert_eq!(vals.next_back(), None);

    // Skipping over the invalid middle slot from the front succeeds
    let mut vals2 = map.try_values();
    assert_eq!(vals2.nth(2), Some(Ok(false)));
    assert_eq!(vals2.next(), None);
}

#[test]
#[should_panic(expected = "invalid Blubber map range")]
#[allow(clippy::reversed_empty_ranges)]
fn map_ref_range_panics_on_inverted_bounds() {
    let bytes = [0u8; 4];
    let map = View::new(&bytes, *Map::<u8, u16>::LAYOUT, 12)
        .unwrap()
        .read::<Map<u8, u16>>()
        .unwrap();
    let _ = map.range(10..5);
}

#[cfg(feature = "derive")]
mod derive_tests {
    use blubber::{Entry, ErrorKind, List, Map, SliceStore, Str};

    #[blubber::schema(account)]
    struct Book {
        nums: List<u64>,
        tags: List<Str>,
        fixed_map: Map<u16, u64>,
        var_map: Map<u16, Str>,
    }

    #[test]
    fn list_mut_and_map_mut_try_read_unlock_full_reader_surface() {
        let mut buf = [0u8; 512];
        let mut store = SliceStore::new(&mut buf);
        let mut root = Book::initialize(
            &mut store,
            BookInit {
                nums: &[10, 20, 30],
                tags: &["hello", " ", "world"],
                fixed_map: &[(1, 100), (5, 500), (9, 900)],
                var_map: &[(2, "two"), (4, "four"), (6, "six")],
            },
        )
        .unwrap();

        // ListMut::try_read unlocks first, last, try_concat_str, try_iter_batched
        {
            let nums = root.nums_mut();
            let r = nums.try_read().unwrap();
            assert_eq!(r.first(), Some(10));
            assert_eq!(r.last(), Some(30));
            assert_eq!(r.iter().rev().collect::<Vec<_>>(), [30, 20, 10]);
        }
        {
            let tags = root.tags_mut();
            let r = tags.try_read().unwrap();
            assert_eq!(r.try_concat_str().unwrap(), "hello world");
            assert_eq!(r.first(), Some("hello"));
            assert_eq!(r.last(), Some("world"));
            let batched: Vec<_> = r.try_iter_batched().map(Result::unwrap).collect();
            assert_eq!(batched, ["hello", " ", "world"]);
        }

        // MapMut::try_read unlocks first_key_value, last_key_value, range, try_values, try_iter_batched
        {
            let fmap = root.fixed_map_mut();
            let r = fmap.try_read().unwrap();
            assert_eq!(r.first_key_value(), Some((1, 100)));
            assert_eq!(r.last_key_value(), Some((9, 900)));
            assert_eq!(
                r.try_values().rev().map(Result::unwrap).collect::<Vec<_>>(),
                [900, 500, 100]
            );
            assert_eq!(r.range(2..=9).collect::<Vec<_>>(), [(5, 500), (9, 900)]);
        }
        {
            let vmap = root.var_map_mut();
            let r = vmap.try_read().unwrap();
            assert_eq!(r.first_key_value(), Some((2, "two")));
            assert_eq!(r.last_key_value(), Some((6, "six")));
            let batched: Vec<_> = r.try_iter_batched().map(Result::unwrap).collect();
            assert_eq!(batched, [(2, "two"), (4, "four"), (6, "six")]);
        }

        root.commit().unwrap();
    }

    #[test]
    fn map_mut_pop_first_pop_last_first_entry_last_entry_and_occupied_methods() {
        let mut buf = [0u8; 512];
        let mut store = SliceStore::new(&mut buf);
        let mut root = Book::initialize(
            &mut store,
            BookInit {
                nums: &[],
                tags: &[],
                fixed_map: &[(10, 1), (20, 2), (30, 3), (40, 4)],
                var_map: &[(1, "one"), (2, "two"), (3, "three")],
            },
        )
        .unwrap();

        // Entry::key on Occupied and Vacant
        {
            let mut fm = root.fixed_map_mut();
            let occ = fm.entry(20).unwrap();
            assert_eq!(occ.key(), 20);
            let Entry::Occupied(mut e) = occ else {
                panic!("expected occupied");
            };
            assert_eq!(e.try_get(), Ok(2));
            assert_eq!(e.get(), 2);
            e.get_mut().set(22).unwrap();
            assert_eq!(e.get(), 22);
            assert_eq!(e.remove_entry(), Ok((20, 22)));

            let vac = fm.entry(25).unwrap();
            assert_eq!(vac.key(), 25);
        }

        // first_entry / last_entry inspect + mutate + remove_entry
        {
            let mut fm = root.fixed_map_mut();
            let mut first = fm.first_entry().unwrap().unwrap();
            assert_eq!(first.key(), 10);
            assert_eq!(first.get(), 1);
            first.get_mut().set(11).unwrap();
            assert_eq!(first.get(), 11);

            let last = fm.last_entry().unwrap().unwrap();
            assert_eq!(last.key(), 40);
            assert_eq!(last.get(), 4);
            assert_eq!(last.remove_entry(), Ok((40, 4)));

            // pop_first & pop_last
            assert_eq!(fm.pop_first(), Ok(Some((10, 11))));
            assert_eq!(fm.pop_last(), Ok(Some((30, 3))));
            assert_eq!(fm.pop_first(), Ok(None));
            assert_eq!(fm.pop_last(), Ok(None));
            assert!(fm.first_entry().unwrap().is_none());
            assert!(fm.last_entry().unwrap().is_none());
        }

        // Indexed variable map: first_entry/last_entry get_mut resizing + pop_first/pop_last
        {
            let mut vm = root.var_map_mut();
            {
                let mut e = vm.first_entry().unwrap().unwrap();
                assert_eq!(e.key(), 1);
                assert_eq!(e.try_get(), Ok("one"));
                e.get_mut().push_str("-updated").unwrap();
                assert_eq!(e.get(), "one-updated");
            }
            {
                let mut e = vm.last_entry().unwrap().unwrap();
                assert_eq!(e.key(), 3);
                assert_eq!(e.get(), "three");
                e.get_mut().set("THREE").unwrap();
                assert_eq!(e.remove_entry(), Ok((3, ())));
            }
            assert_eq!(vm.pop_first(), Ok(Some((1, ()))));
            assert_eq!(vm.pop_last(), Ok(Some((2, ()))));
            assert_eq!(vm.pop_first(), Ok(None));
        }

        root.validate().unwrap();
        root.commit().unwrap();
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn map_mut_pop_first_owned_and_pop_last_owned() {
        let mut buf = [0u8; 512];
        let mut store = SliceStore::new(&mut buf);
        let mut root = Book::initialize(
            &mut store,
            BookInit {
                nums: &[],
                tags: &[],
                fixed_map: &[(1, 10), (2, 20)],
                var_map: &[(10, "alpha"), (20, "beta"), (30, "gamma")],
            },
        )
        .unwrap();

        {
            let mut vm = root.var_map_mut();
            assert_eq!(vm.pop_first_owned(), Ok(Some((10, String::from("alpha")))));
            assert_eq!(vm.pop_last_owned(), Ok(Some((30, String::from("gamma")))));
            assert_eq!(vm.pop_first_owned(), Ok(Some((20, String::from("beta")))));
            assert_eq!(vm.pop_first_owned(), Ok(None));
            assert_eq!(vm.pop_last_owned(), Ok(None));
        }
        {
            let mut fm = root.fixed_map_mut();
            assert_eq!(fm.pop_last_owned(), Ok(Some((2, 20))));
            assert_eq!(fm.pop_first_owned(), Ok(Some((1, 10))));
            assert_eq!(fm.pop_last_owned(), Ok(None));
        }

        root.validate().unwrap();
        root.commit().unwrap();
    }

    #[test]
    fn try_read_respects_poisoned_store() {
        use core::panic::AssertUnwindSafe;

        #[derive(Clone, Copy)]
        struct BoomInit(bool);

        struct Boom;

        impl blubber::Schema for Boom {
            const WIRE_DESCRIPTOR: &'static blubber::identity::WireDescriptor =
                <u8 as blubber::Schema>::WIRE_DESCRIPTOR;
            const KIND: blubber::Kind = blubber::Kind::Fixed;
            const FIXED_SIZE: Option<u32> = Some(1);
            const MIN_SIZE: u32 = 1;
            const LAYOUT: &'static blubber::__private::Layout = <u8 as blubber::Schema>::LAYOUT;
            const __LEN: usize = <u8 as blubber::Schema>::__LEN;
            const __HEADER: &'static [u32] = <u8 as blubber::Schema>::__HEADER;
            type __Children = <u8 as blubber::Schema>::__Children;
            type Read<'a> = u8;
            type Mut<'a> = ();
            type Init<'a> = BoomInit;
            type Removed = u8;

            fn project(_: blubber::__private::Projection<'_, Self>) -> Self::Mut<'_> {}

            fn read(view: blubber::View<'_>) -> blubber::Result<u8> {
                <u8 as blubber::Schema>::read(view)
            }

            fn read_removed(view: blubber::View<'_>) -> blubber::Result<u8> {
                <u8 as blubber::Schema>::read_removed(view)
            }

            fn measure(_: &Self::Init<'_>) -> blubber::Result<u32> {
                Ok(1)
            }

            fn encode(init: &Self::Init<'_>, dst: &mut [u8]) {
                if init.0 {
                    panic!("simulated mid-write encoder unwind");
                }
                dst[0] = 7;
            }
        }

        #[cfg(feature = "alloc")]
        impl blubber::OwnedSchema for Boom {
            type Owned = u8;

            fn measure_owned(_: &Self::Owned) -> blubber::Result<u32> {
                Ok(1)
            }

            fn encode_owned(value: &Self::Owned, dst: &mut [u8]) {
                dst[0] = *value;
            }

            fn decode_owned(view: blubber::View<'_>) -> blubber::Result<Self::Owned> {
                <u8 as blubber::Schema>::read(view)
            }
        }

        #[blubber::schema(account)]
        struct PoisonAccount {
            booms: List<Boom>,
            nums: List<u64>,
            fixed_map: Map<u16, u64>,
        }

        let mut buf = [0u8; 256];
        let mut store = SliceStore::new(&mut buf);
        let mut root = PoisonAccount::initialize(
            &mut store,
            PoisonAccountInit {
                booms: &[BoomInit(false)],
                nums: &[1, 2],
                fixed_map: &[(1, 2)],
            },
        )
        .unwrap();

        assert_eq!(root.nums_mut().try_read().unwrap().first(), Some(1));
        assert_eq!(
            root.fixed_map_mut().try_read().unwrap().first_key_value(),
            Some((1, 2))
        );

        let caught = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _ = root.booms_mut().push(BoomInit(true));
        }));
        assert!(caught.is_err());

        assert_eq!(
            root.nums_mut().try_read().err(),
            Some(ErrorKind::Poisoned.into())
        );
        assert_eq!(
            root.fixed_map_mut().try_read().err(),
            Some(ErrorKind::Poisoned.into())
        );
        // Sticky poison preservation on ListMut::remove_range and MapMut::remove_range
        assert_eq!(
            root.nums_mut().remove_range(0..1),
            Err(ErrorKind::Poisoned.into())
        );
        #[allow(clippy::reversed_empty_ranges)]
        {
            assert_eq!(
                root.nums_mut().remove_range(5..1),
                Err(ErrorKind::Poisoned.into())
            );
            assert_eq!(
                root.fixed_map_mut().remove_range(5..1),
                Err(ErrorKind::Poisoned.into())
            );
        }
        assert_eq!(
            root.fixed_map_mut().remove_range(..),
            Err(ErrorKind::Poisoned.into())
        );
    }

    #[blubber::schema(account)]
    struct RangeSuite {
        nums: List<u64>,
        opts: List<blubber::FixedOption<u32>>,
        words: List<Str>,
        nested: List<List<u32>>,
        u64_map: Map<u64, u64>,
        i64_map: Map<i64, u32>,
        bool_map: Map<bool, Str>,
        str_map: Map<u64, Str>,
        nested_map: Map<i64, List<Str>>,
        addr_map: Map<[u8; 32], u64>,
    }

    fn empty_range_suite_init<'a>() -> RangeSuiteInit<'a> {
        RangeSuiteInit {
            nums: &[],
            opts: &[],
            words: &[],
            nested: &[],
            u64_map: &[],
            i64_map: &[],
            bool_map: &[],
            str_map: &[],
            nested_map: &[],
            addr_map: &[],
        }
    }

    #[test]
    fn list_mut_remove_range_all_bounds_layouts_and_post_edits() {
        use blubber::FixedOption;
        use core::ops::Bound;

        let mut buf = [0u8; 2048];
        let mut store = SliceStore::new(&mut buf);
        let mut root = RangeSuite::initialize(
            &mut store,
            RangeSuiteInit {
                nums: &[10, 20, 30, 40, 50, 60, 70],
                opts: &[
                    FixedOption(Some(1)),
                    FixedOption(None),
                    FixedOption(Some(3)),
                    FixedOption(Some(4)),
                ],
                words: &["a", "bb", "", "dddd", "eeeee", "f", "gg"],
                nested: &[&[1, 2], &[3], &[], &[4, 5, 6], &[7]],
                ..empty_range_suite_init()
            },
        )
        .unwrap();

        // Fixed List<u64>: test Range, RangeInclusive, RangeFrom, RangeTo, RangeToInclusive,
        // Excluded bounds, empty no-op, single-element, full range, and post-removal edits.
        {
            let mut nums = root.nums_mut();
            // Empty in-bounds ranges -> Ok(0)
            assert_eq!(nums.remove_range(0..0), Ok(0));
            assert_eq!(nums.remove_range(3..3), Ok(0));
            assert_eq!(nums.remove_range(7..7), Ok(0));
            assert_eq!(
                nums.remove_range((Bound::Excluded(2), Bound::Included(2))),
                Ok(0)
            );
            // Middle Range (1..3 -> removes 20, 30): [10, 40, 50, 60, 70]
            assert_eq!(nums.remove_range(1..3), Ok(2));
            assert_eq!(
                nums.try_read().unwrap().iter().collect::<Vec<_>>(),
                [10, 40, 50, 60, 70]
            );
            // Excluded/Excluded ((Excluded(0), Excluded(3)) -> removes indices 1..3 = 40, 50): [10, 60, 70]
            assert_eq!(
                nums.remove_range((Bound::Excluded(0), Bound::Excluded(3))),
                Ok(2)
            );
            assert_eq!(
                nums.try_read().unwrap().iter().collect::<Vec<_>>(),
                [10, 60, 70]
            );
            // RangeInclusive single element (1..=1 -> removes 60): [10, 70]
            assert_eq!(nums.remove_range(1..=1), Ok(1));
            assert_eq!(
                nums.try_read().unwrap().iter().collect::<Vec<_>>(),
                [10, 70]
            );
            // Post-removal push & range suffix/prefix
            nums.push(80).unwrap();
            nums.push(90).unwrap(); // [10, 70, 80, 90]
            assert_eq!(nums.remove_range(..=0), Ok(1)); // [70, 80, 90]
            assert_eq!(nums.remove_range(2..), Ok(1)); // [70, 80]
            assert_eq!(nums.remove_range(..1), Ok(1)); // [80]
            assert_eq!(nums.try_read().unwrap().iter().collect::<Vec<_>>(), [80]);
            // Full range
            assert_eq!(nums.remove_range(..), Ok(1));
            assert_eq!(nums.remove_range(..), Ok(0));
            nums.push(999).unwrap();
            assert_eq!(nums.try_read().unwrap().iter().collect::<Vec<_>>(), [999]);
        }

        // Fixed List<FixedOption<u32>>
        {
            let mut opts = root.opts_mut();
            assert_eq!(opts.remove_range(1..=2), Ok(2));
            assert_eq!(
                opts.try_read().unwrap().iter().collect::<Vec<_>>(),
                [FixedOption(Some(1)), FixedOption(Some(4))]
            );
            opts.push(FixedOption(None)).unwrap();
            assert_eq!(
                opts.remove_range((Bound::Excluded(0), Bound::Unbounded)),
                Ok(2)
            );
            assert_eq!(
                opts.try_read().unwrap().iter().collect::<Vec<_>>(),
                [FixedOption(Some(1))]
            );
        }

        // Indexed List<Str>
        {
            let mut words = root.words_mut();
            assert_eq!(words.remove_range(2..2), Ok(0));
            assert_eq!(words.remove_range(1..4), Ok(3)); // removes "bb", "", "dddd" -> ["a", "eeeee", "f", "gg"]
            assert_eq!(
                words.try_read().unwrap().iter().collect::<Vec<_>>(),
                ["a", "eeeee", "f", "gg"]
            );
            assert_eq!(words.remove_range(..1), Ok(1)); // ["eeeee", "f", "gg"]
            assert_eq!(words.remove_range(1..=2), Ok(2)); // ["eeeee"]
            words.push("tail").unwrap();
            assert_eq!(
                words.try_read().unwrap().iter().collect::<Vec<_>>(),
                ["eeeee", "tail"]
            );
            assert_eq!(words.remove_range(..), Ok(2));
            assert!(words.is_empty());
            words.push("reborn").unwrap();
            assert_eq!(
                words.try_read().unwrap().iter().collect::<Vec<_>>(),
                ["reborn"]
            );
        }

        // Nested List<List<u32>>
        {
            let mut nested = root.nested_mut();
            assert_eq!(nested.remove_range(1..4), Ok(3)); // leaves [&[1, 2], &[7]]
            let read = nested.try_read().unwrap();
            assert_eq!(read.len(), 2);
            assert_eq!(read.get(0).unwrap().iter().collect::<Vec<_>>(), [1, 2]);
            assert_eq!(read.get(1).unwrap().iter().collect::<Vec<_>>(), [7]);
        }

        // Invalid ranges return IndexOutOfBounds WITHOUT mutating or poisoning!
        {
            let mut nums = root.nums_mut();
            #[allow(clippy::reversed_empty_ranges)]
            {
                assert_eq!(
                    nums.remove_range(1..0),
                    Err(ErrorKind::IndexOutOfBounds.into())
                );
            }
            assert_eq!(
                nums.remove_range(0..2),
                Err(ErrorKind::IndexOutOfBounds.into())
            );
            assert_eq!(
                nums.remove_range(2..),
                Err(ErrorKind::IndexOutOfBounds.into())
            );
            assert_eq!(
                nums.remove_range(..=1),
                Err(ErrorKind::IndexOutOfBounds.into())
            );
            assert_eq!(
                nums.remove_range((Bound::Excluded(0), Bound::Excluded(0))),
                Err(ErrorKind::IndexOutOfBounds.into())
            );
            assert_eq!(
                nums.remove_range((Bound::Excluded(usize::MAX), Bound::Unbounded)),
                Err(ErrorKind::IndexOutOfBounds.into())
            );
            assert_eq!(
                nums.remove_range((Bound::Included(0), Bound::Included(usize::MAX))),
                Err(ErrorKind::IndexOutOfBounds.into())
            );
            // Store is NOT poisoned — subsequent edit succeeds!
            nums.push(1000).unwrap();
            assert_eq!(
                nums.try_read().unwrap().iter().collect::<Vec<_>>(),
                [999, 1000]
            );
        }

        root.validate().unwrap();
        let info = root.commit().unwrap();
        // Vacated tail bytes beyond used_len are zeroed.
        assert!(buf[info.used_len as usize..info.storage_len as usize]
            .iter()
            .all(|&b| b == 0));
    }

    #[test]
    fn map_mut_remove_range_all_bounds_keys_nested_and_errors() {
        use core::ops::Bound;

        let a1 = [1u8; 32];
        let a2 = [2u8; 32];
        let a3 = [3u8; 32];
        let a4 = [4u8; 32];

        let mut buf = [0u8; 4096];
        let mut store = SliceStore::new(&mut buf);
        let mut root = RangeSuite::initialize(
            &mut store,
            RangeSuiteInit {
                u64_map: &[(10, 1), (20, 2), (30, 3), (40, 4), (50, 5), (60, 6)],
                i64_map: &[(-100, 1), (-10, 2), (0, 3), (10, 4), (100, 5)],
                bool_map: &[(false, "no"), (true, "yes")],
                str_map: &[
                    (1, "one"),
                    (2, "two"),
                    (3, "three"),
                    (4, "four"),
                    (5, "five"),
                ],
                nested_map: &[
                    (-5, &["neg5a", "neg5b"][..]),
                    (0, &["zero"][..]),
                    (5, &["five"][..]),
                    (10, &["ten"][..]),
                ],
                addr_map: &[(a1, 11), (a2, 22), (a3, 33), (a4, 44)],
                ..empty_range_suite_init()
            },
        )
        .unwrap();

        // Fixed Map<u64, u64>: all RangeBounds forms + empty + single + full + re-insert
        {
            let mut m = root.u64_map_mut();
            // Empty ranges (key-equal & out-of-keys)
            assert_eq!(m.remove_range(20..20), Ok(0));
            assert_eq!(
                m.remove_range((Bound::Excluded(20), Bound::Included(20))),
                Ok(0)
            );
            assert_eq!(m.remove_range(21..29), Ok(0));
            assert_eq!(m.remove_range(..10), Ok(0));
            assert_eq!(m.remove_range(61..), Ok(0));
            // Middle inclusive (20..=40 -> removes 20, 30, 40)
            assert_eq!(m.remove_range(20..=40), Ok(3));
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(10, 1), (50, 5), (60, 6)]
            );
            // Single key inclusive (50..=50)
            assert_eq!(m.remove_range(50..=50), Ok(1));
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(10, 1), (60, 6)]
            );
            // Re-insert into gap, then test Excluded bounds and open-ended bounds
            m.insert(25, 250).unwrap();
            m.insert(35, 350).unwrap();
            assert_eq!(
                m.remove_range((Bound::Excluded(10), Bound::Excluded(60))),
                Ok(2)
            );
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(10, 1), (60, 6)]
            );
            assert_eq!(m.remove_range(..=10), Ok(1));
            assert_eq!(m.remove_range(60..), Ok(1));
            assert!(m.is_empty());
            assert_eq!(m.remove_range(..), Ok(0));
            m.insert(7, 77).unwrap();
            assert_eq!(m.try_read().unwrap().iter().collect::<Vec<_>>(), [(7, 77)]);
        }

        // Signed i64 keys (verifies order-preserving signed encoding across negative/zero/positive)
        {
            let mut m = root.i64_map_mut();
            assert_eq!(m.remove_range(-10..=10), Ok(3));
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(-100, 1), (100, 5)]
            );
            assert_eq!(m.remove_range(..0), Ok(1));
            assert_eq!(m.try_read().unwrap().iter().collect::<Vec<_>>(), [(100, 5)]);
        }

        // Bool keys with variable Str values
        {
            let mut m = root.bool_map_mut();
            assert_eq!(m.remove_range(false..true), Ok(1));
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(true, "yes")]
            );
            assert_eq!(m.remove_range(true..=true), Ok(1));
            assert!(m.is_empty());
            m.insert(false, "back").unwrap();
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(false, "back")]
            );
        }

        // Indexed Map<u64, Str>
        {
            let mut m = root.str_map_mut();
            assert_eq!(m.remove_range(2..4), Ok(2)); // removes 2, 3 -> [1, 4, 5]
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(1, "one"), (4, "four"), (5, "five")]
            );
            assert_eq!(
                m.remove_range((Bound::Excluded(4), Bound::Unbounded)),
                Ok(1)
            );
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(1, "one"), (4, "four")]
            );
            m.insert(3, "THREE").unwrap();
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(1, "one"), (3, "THREE"), (4, "four")]
            );
            assert_eq!(m.remove_range(..), Ok(3));
            assert!(m.is_empty());
        }

        // Nested Map<i64, List<Str>>
        {
            let mut m = root.nested_map_mut();
            assert_eq!(m.remove_range(-5..=5), Ok(3));
            let r = m.try_read().unwrap();
            assert_eq!(r.len(), 1);
            let (k, list) = r.first_key_value().unwrap();
            assert_eq!(k, 10);
            assert_eq!(list.iter().collect::<Vec<_>>(), ["ten"]);
        }

        // 32-byte key Map<[u8; 32], u64>
        {
            let mut m = root.addr_map_mut();
            assert_eq!(m.remove_range(a2..=a3), Ok(2));
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(a1, 11), (a4, 44)]
            );
        }

        // Invalid key bounds reject with InvalidBoundary WITHOUT poisoning (non-empty and empty)
        {
            let mut m = root.u64_map_mut();
            #[allow(clippy::reversed_empty_ranges)]
            {
                assert_eq!(
                    m.remove_range(30..10),
                    Err(ErrorKind::InvalidBoundary.into())
                );
                assert_eq!(
                    m.remove_range(30..=10),
                    Err(ErrorKind::InvalidBoundary.into())
                );
            }
            assert_eq!(
                m.remove_range((Bound::Excluded(7), Bound::Excluded(7))),
                Err(ErrorKind::InvalidBoundary.into())
            );
            // Not poisoned!
            m.insert(8, 88).unwrap();
            assert_eq!(
                m.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(7, 77), (8, 88)]
            );

            // Empty map still rejects inverted bounds without poisoning
            let mut sm = root.str_map_mut();
            #[allow(clippy::reversed_empty_ranges)]
            {
                assert_eq!(
                    sm.remove_range(5..1),
                    Err(ErrorKind::InvalidBoundary.into())
                );
            }
            assert_eq!(
                sm.remove_range((Bound::Excluded(5), Bound::Excluded(5))),
                Err(ErrorKind::InvalidBoundary.into())
            );
            sm.insert(9, "nine").unwrap();
            assert_eq!(
                sm.try_read().unwrap().iter().collect::<Vec<_>>(),
                [(9, "nine")]
            );
        }

        root.validate().unwrap();
        root.commit().unwrap();
    }

    #[test]
    fn remove_range_lazy_vs_checked_and_poison_discipline() {
        #[blubber::schema(account)]
        struct PolicyDoc {
            words: List<Str>,
            entries: Map<u16, Str>,
        }

        fn retain_fault_kind(err: blubber::Error) -> ErrorKind {
            match err {
                blubber::Error::Fault { kind, .. } => kind,
                other => panic!("expected Fault, got {other:?}"),
            }
        }

        let mut buf = [0u8; 512];
        {
            let mut store = SliceStore::new(&mut buf);
            let root = PolicyDoc::initialize(
                &mut store,
                PolicyDocInit {
                    words: &["aa", "bb", "cc", "dd"],
                    entries: &[(10, "x"), (20, "yy"), (30, "zzz"), (40, "w")],
                },
            )
            .unwrap();
            root.commit().unwrap();
        }

        // Checked mode (`load_checked_mut`, `lazy = false`) exercises strict `plan_list_edit` /
        // `plan_map_edit` on empty, partial, and full ranges, and preserves storage on caller errors.
        let mut checked_valid = buf;
        {
            let mut store = SliceStore::new(&mut checked_valid);
            let mut root = PolicyDoc::load_checked_mut(&mut store).unwrap();
            assert_eq!(root.words_mut().remove_range(1..1), Ok(0));
            assert_eq!(root.entries_mut().remove_range(15..15), Ok(0));
            assert_eq!(
                root.words_mut().remove_range(0..9),
                Err(ErrorKind::IndexOutOfBounds.into())
            );
            #[allow(clippy::reversed_empty_ranges)]
            {
                assert_eq!(
                    root.entries_mut().remove_range(30..10),
                    Err(ErrorKind::InvalidBoundary.into())
                );
            }
            assert_eq!(root.words_mut().remove_range(1..3), Ok(2));
            assert_eq!(root.entries_mut().remove_range(20..=30), Ok(2));
            assert_eq!(root.words().iter().collect::<Vec<_>>(), ["aa", "dd"]);
            assert_eq!(
                root.entries().iter().collect::<Vec<_>>(),
                [(10, "x"), (40, "w")]
            );
            root.validate().unwrap();
            root.commit().unwrap();
        }

        // Corrupt UTF-8 inside words[1] ("bb").
        let mut bad_utf8 = buf;
        let bb_pos = bad_utf8
            .windows(2)
            .position(|w| w == b"bb")
            .expect("find bb");
        bad_utf8[bb_pos] = 0xff;
        assert_eq!(
            retain_fault_kind(
                PolicyDoc::load_checked_mut(&mut SliceStore::new(&mut bad_utf8))
                    .err()
                    .unwrap()
            ),
            ErrorKind::InvalidUtf8
        );

        // Corrupt a retained directory end in `words` (end[2] = 999).
        // Layout: [disc:8][used:4][words_end:4][words_count:4][end0:4][end1:4][end2:4][payload...]
        let mut bad_dir = buf;
        bad_dir[28..32].copy_from_slice(&999u32.to_le_bytes());
        assert_eq!(
            retain_fault_kind(
                PolicyDoc::load_checked_mut(&mut SliceStore::new(&mut bad_dir))
                    .err()
                    .unwrap()
            ),
            ErrorKind::InvalidBoundary
        );

        // Corrupt key order in `entries` (swap keys 20 and 30 -> [10, 30, 20, 40]).
        let mut bad_keys = buf;
        let words_end = u32::from_le_bytes(bad_keys[12..16].try_into().unwrap()) as usize;
        let map_base = 16 + words_end;
        let k1 = map_base + 4 + 6;
        let k2 = map_base + 4 + 12;
        assert_eq!(&bad_keys[k1..k1 + 2], &20u16.to_be_bytes());
        assert_eq!(&bad_keys[k2..k2 + 2], &30u16.to_be_bytes());
        bad_keys[k1..k1 + 2].copy_from_slice(&30u16.to_be_bytes());
        bad_keys[k2..k2 + 2].copy_from_slice(&20u16.to_be_bytes());
        assert_eq!(
            retain_fault_kind(
                PolicyDoc::load_checked_mut(&mut SliceStore::new(&mut bad_keys))
                    .err()
                    .unwrap()
            ),
            ErrorKind::UnsortedKeys
        );

        #[cfg(not(feature = "verify-on-load"))]
        {
            // Lazy mode discards invalid UTF-8 inside the removed range without visiting it.
            let mut lazy_utf8 = bad_utf8;
            {
                let mut store = SliceStore::new(&mut lazy_utf8);
                let mut root = PolicyDoc::load_trusted_mut(&mut store).unwrap();
                assert_eq!(root.words_mut().remove_range(1..3), Ok(2));
                assert_eq!(root.words().iter().collect::<Vec<_>>(), ["aa", "dd"]);
                root.validate().unwrap();
                root.commit().unwrap();
            }

            // Lazy mode detects corrupt shifted end during compaction and arms sticky poison.
            let mut lazy_dir = bad_dir;
            {
                let mut store = SliceStore::new(&mut lazy_dir);
                let mut root = PolicyDoc::load_trusted_mut(&mut store).unwrap();
                assert_eq!(
                    retain_fault_kind(root.words_mut().remove_range(0..1).unwrap_err()),
                    ErrorKind::InvalidBoundary
                );
                assert_eq!(
                    root.entries_mut().remove_range(..),
                    Err(ErrorKind::Poisoned.into())
                );
                assert_eq!(
                    retain_fault_kind(root.commit().unwrap_err()),
                    ErrorKind::Poisoned
                );
            }

            // Lazy mode detects corrupt probed/boundary key order and arms sticky poison.
            let mut lazy_keys = bad_keys;
            {
                let mut store = SliceStore::new(&mut lazy_keys);
                let mut root = PolicyDoc::load_trusted_mut(&mut store).unwrap();
                assert_eq!(
                    retain_fault_kind(root.entries_mut().remove_range(10..=25).unwrap_err()),
                    ErrorKind::UnsortedKeys
                );
                assert_eq!(
                    root.words_mut().remove_range(..),
                    Err(ErrorKind::Poisoned.into())
                );
                assert_eq!(
                    retain_fault_kind(root.commit().unwrap_err()),
                    ErrorKind::Poisoned
                );
            }
        }

        #[cfg(feature = "verify-on-load")]
        {
            assert_eq!(
                retain_fault_kind(
                    PolicyDoc::load_trusted_mut(&mut SliceStore::new(&mut bad_utf8))
                        .err()
                        .unwrap()
                ),
                ErrorKind::InvalidUtf8
            );
            assert_eq!(
                retain_fault_kind(
                    PolicyDoc::load_trusted_mut(&mut SliceStore::new(&mut bad_dir))
                        .err()
                        .unwrap()
                ),
                ErrorKind::InvalidBoundary
            );
            assert_eq!(
                retain_fault_kind(
                    PolicyDoc::load_trusted_mut(&mut SliceStore::new(&mut bad_keys))
                        .err()
                        .unwrap()
                ),
                ErrorKind::UnsortedKeys
            );
        }
    }

    #[test]
    fn map_mut_remove_range_with_address_keys() {
        use solana_address::Address;

        #[blubber::schema(account)]
        struct AddrBook {
            balances: Map<Address, u64>,
            labels: Map<Address, Str>,
        }

        let a1 = Address::new_from_array([1u8; 32]);
        let a2 = Address::new_from_array([2u8; 32]);
        let a3 = Address::new_from_array([3u8; 32]);
        let a4 = Address::new_from_array([4u8; 32]);

        let mut buf = [0u8; 1024];
        let mut store = SliceStore::new(&mut buf);
        let mut root = AddrBook::initialize(
            &mut store,
            AddrBookInit {
                balances: &[(a1, 10), (a2, 20), (a3, 30), (a4, 40)],
                labels: &[(a1, "one"), (a2, "two"), (a3, "three"), (a4, "four")],
            },
        )
        .unwrap();

        assert_eq!(root.balances_mut().remove_range(a2..=a3), Ok(2));
        assert_eq!(
            root.balances().iter().collect::<Vec<_>>(),
            [(a1, 10), (a4, 40)]
        );
        assert_eq!(root.labels_mut().remove_range(..a3), Ok(2));
        assert_eq!(
            root.labels().iter().collect::<Vec<_>>(),
            [(a3, "three"), (a4, "four")]
        );
        root.validate().unwrap();
        root.commit().unwrap();
    }

    #[test]
    fn retain_all_four_layouts_patterns_exact_fit_tail_zeroing_and_post_edits() {
        #[blubber::schema(account)]
        struct RetainDoc {
            tag: u32,
            before_note: Str,
            fixed_list: List<u64>,
            indexed_list: List<Str>,
            fixed_map: Map<u32, u64>,
            indexed_map: Map<u32, Str>,
            after_note: Str,
        }

        let mut buf = [0u8; 1024];
        let initial_used = {
            let mut store = SliceStore::new(&mut buf);
            let root = RetainDoc::initialize(
                &mut store,
                RetainDocInit {
                    tag: 0xDEAD_BEEF,
                    before_note: "header-before",
                    fixed_list: &[10, 20, 30, 40, 50],
                    indexed_list: &["", "alpha", "", "beta", "gamma"],
                    fixed_map: &[(1, 100), (2, 200), (3, 300), (4, 400)],
                    indexed_map: &[(10, "ten"), (20, ""), (30, "thirty"), (40, "forty")],
                    after_note: "trailer-after",
                },
            )
            .unwrap();
            let used = root.used_len() as usize;
            root.commit().unwrap();
            used
        };
        buf[initial_used..].fill(0xAA);

        // 1. Exact-fit buffer (zero headroom): keep-all writes ZERO bytes and returns Ok(0)
        let mut exact = buf[..initial_used].to_vec();
        let snapshot = exact.clone();
        {
            let mut store = SliceStore::new(&mut exact);
            let mut root = RetainDoc::load_mut(&mut store).unwrap();
            assert_eq!(root.fixed_list_mut().retain(|_| true), Ok(0));
            assert_eq!(root.indexed_list_mut().retain(|_| true), Ok(0));
            assert_eq!(root.fixed_map_mut().retain(|_, _| true), Ok(0));
            assert_eq!(root.indexed_map_mut().retain(|_, _| true), Ok(0));
            root.commit().unwrap();
        }
        assert_eq!(exact, snapshot);

        // 2. Exact-fit buffer (zero headroom): retain across all 4 layouts works strictly non-growing
        {
            let mut store = SliceStore::new(&mut exact);
            let mut root = RetainDoc::load_mut(&mut store).unwrap();
            // Alternating on fixed list: keep [20, 40]
            assert_eq!(root.fixed_list_mut().retain(|v| v == 20 || v == 40), Ok(3));
            // Keep prefix+suffix on indexed list: keep ["", "gamma"]
            assert_eq!(
                root.indexed_list_mut()
                    .retain(|s| s == "gamma" || s == "alpha"),
                Ok(3)
            );
            // Keep suffix on fixed map: keep [(3, 300), (4, 400)]
            assert_eq!(root.fixed_map_mut().retain(|k, _| k >= 3), Ok(2));
            // Keep alternating on indexed map: keep [(10, "ten"), (30, "thirty")]
            assert_eq!(
                root.indexed_map_mut()
                    .retain(|k, v| k == 10 || v == "thirty"),
                Ok(2)
            );
            assert_eq!(root.tag(), 0xDEAD_BEEF);
            assert_eq!(root.before_note(), "header-before");
            assert_eq!(root.after_note(), "trailer-after");
            assert_eq!(root.fixed_list().iter().collect::<Vec<_>>(), [20, 40]);
            assert_eq!(
                root.indexed_list().iter().collect::<Vec<_>>(),
                ["alpha", "gamma"]
            );
            assert_eq!(
                root.fixed_map().iter().collect::<Vec<_>>(),
                [(3, 300), (4, 400)]
            );
            assert_eq!(
                root.indexed_map().iter().collect::<Vec<_>>(),
                [(10, "ten"), (30, "thirty")]
            );
            let after_used = root.used_len() as usize;
            assert!(after_used < initial_used);
            root.validate().unwrap();
            root.commit().unwrap();
            assert!(exact[after_used..initial_used].iter().all(|&b| b == 0));
        }

        // 3. Drop-all across all 4 layouts, then verify empty retain + post-retain inserts/pushes
        {
            let mut store = SliceStore::new(&mut buf);
            let mut root = RetainDoc::load_mut(&mut store).unwrap();
            let before_drop_used = root.used_len() as usize;
            assert_eq!(root.fixed_list_mut().retain(|_| false), Ok(5));
            assert_eq!(root.indexed_list_mut().retain(|_| false), Ok(5));
            assert_eq!(root.fixed_map_mut().retain(|_, _| false), Ok(4));
            assert_eq!(root.indexed_map_mut().retain(|_, _| false), Ok(4));
            assert!(root.fixed_list().is_empty());
            assert!(root.indexed_list().is_empty());
            assert!(root.fixed_map().is_empty());
            assert!(root.indexed_map().is_empty());
            // Retain on already-empty collections is a no-op
            assert_eq!(root.fixed_list_mut().retain(|_| true), Ok(0));
            assert_eq!(root.indexed_list_mut().retain(|_| false), Ok(0));
            assert_eq!(root.fixed_map_mut().retain(|_, _| false), Ok(0));
            assert_eq!(root.indexed_map_mut().retain(|_, _| true), Ok(0));
            let empty_used = root.used_len() as usize;
            assert!(empty_used < before_drop_used);
            root.validate().unwrap();
            root.commit().unwrap();
            assert!(buf[empty_used..before_drop_used].iter().all(|&b| b == 0));
            assert!(buf[before_drop_used..].iter().all(|&b| b == 0xAA));
        }

        // 4. Post-retain push/insert/edit/commit succeeds cleanly
        {
            let mut store = SliceStore::new(&mut buf);
            let mut root = RetainDoc::load_mut(&mut store).unwrap();
            root.fixed_list_mut().push(777).unwrap();
            root.indexed_list_mut().push("").unwrap();
            // Special delta == 0 edge case: retain drop-all on `[""]`
            assert_eq!(root.indexed_list_mut().retain(|_| false), Ok(1));
            assert!(root.indexed_list().is_empty());
            root.indexed_list_mut().push("fresh").unwrap();
            root.fixed_map_mut().insert(9, 900).unwrap();
            root.indexed_map_mut().insert(99, "ninety-nine").unwrap();
            assert_eq!(root.fixed_list().iter().collect::<Vec<_>>(), [777]);
            assert_eq!(root.indexed_list().iter().collect::<Vec<_>>(), ["fresh"]);
            assert_eq!(root.fixed_map().iter().collect::<Vec<_>>(), [(9, 900)]);
            assert_eq!(
                root.indexed_map().iter().collect::<Vec<_>>(),
                [(99, "ninety-nine")]
            );
            assert_eq!(root.after_note(), "trailer-after");
            root.validate().unwrap();
            root.commit().unwrap();
        }
    }

    #[test]
    fn retain_nested_containers_list_of_lists_and_map_of_structs() {
        #[blubber::schema]
        struct Bucket {
            label: Str,
            scores: List<u32>,
        }

        #[blubber::schema(account)]
        struct NestedRetain {
            matrix: List<List<Str>>,
            buckets: Map<u16, Bucket>,
            footer: Str,
        }

        let mut buf = [0u8; 1024];
        let mut store = SliceStore::new(&mut buf);
        let row0: &[&str] = &["a", "drop", "b"];
        let row1: &[&str] = &["drop"];
        let row2: &[&str] = &["c", "d"];
        let rows: &[&[&str]] = &[row0, row1, row2];
        let mut root = NestedRetain::initialize(
            &mut store,
            NestedRetainInit {
                matrix: rows,
                buckets: &[
                    (
                        1,
                        BucketInit {
                            label: "first",
                            scores: &[1, 2, 3, 4],
                        },
                    ),
                    (
                        2,
                        BucketInit {
                            label: "second",
                            scores: &[10, 20, 30],
                        },
                    ),
                    (
                        3,
                        BucketInit {
                            label: "third",
                            scores: &[5, 6],
                        },
                    ),
                ],
                footer: "nested-ok",
            },
        )
        .unwrap();

        // Retain inner lists via try_for_each_mut
        root.matrix_mut()
            .try_for_each_mut(|row| {
                row.retain(|s| s != "drop")?;
                Ok(())
            })
            .unwrap();
        // Retain outer list: drop rows that became empty
        assert_eq!(root.matrix_mut().retain(|row| !row.is_empty()), Ok(1));
        assert_eq!(root.matrix().len(), 2);
        assert_eq!(
            root.matrix().get(0).unwrap().iter().collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(
            root.matrix().get(1).unwrap().iter().collect::<Vec<_>>(),
            ["c", "d"]
        );

        // Retain inner list inside Map<u16, Bucket> via at_mut, then retain outer map
        {
            let mut bucket = root.buckets_mut().at_mut(&1).unwrap();
            assert_eq!(bucket.scores_mut().retain(|x| x % 2 == 0), Ok(2));
        }
        assert_eq!(
            root.buckets_mut()
                .retain(|k, bucket| k != 2 && !bucket.scores().is_empty()),
            Ok(1)
        );
        assert_eq!(root.buckets().len(), 2);
        assert_eq!(
            root.buckets()
                .get(&1)
                .unwrap()
                .scores()
                .iter()
                .collect::<Vec<_>>(),
            [2, 4]
        );
        assert_eq!(root.buckets().get(&3).unwrap().label(), "third");
        assert_eq!(root.footer(), "nested-ok");
        root.validate().unwrap();
        root.commit().unwrap();
    }

    fn retain_fault_kind(err: blubber::Error) -> ErrorKind {
        match err {
            blubber::Error::Fault { kind, .. } => kind,
            _ => unreachable!(),
        }
    }

    #[test]
    fn try_retain_and_unwind_sticky_poison_contract() {
        #[blubber::schema(account)]
        struct PoisonDoc {
            nums: List<u32>,
            words: List<Str>,
            table: Map<u8, Str>,
        }

        let make_doc = || {
            let mut buf = [0u8; 512];
            {
                let mut store = SliceStore::new(&mut buf);
                let root = PoisonDoc::initialize(
                    &mut store,
                    PoisonDocInit {
                        nums: &[1, 2, 3, 4],
                        words: &["a", "b", "c", "d"],
                        table: &[(1, "one"), (2, "two"), (3, "three"), (4, "four")],
                    },
                )
                .unwrap();
                root.commit().unwrap();
            }
            buf
        };

        // 1. Predicate error BEFORE any byte write (index 0): poison stays CLEAR, bytes untouched!
        {
            let mut buf = make_doc();
            let snapshot = buf;
            let mut store = SliceStore::new(&mut buf);
            let mut root = PoisonDoc::load_mut(&mut store).unwrap();
            let err = root
                .nums_mut()
                .try_retain(|_| Err(ErrorKind::InvalidBoundary.into()))
                .unwrap_err();
            assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBoundary);
            // Still healthy: can read and commit!
            assert_eq!(root.nums().iter().collect::<Vec<_>>(), [1, 2, 3, 4]);
            root.commit().unwrap();
            assert_eq!(buf, snapshot);
        }

        // 2. Predicate drops index 0 (NO byte written yet!) and errors at index 1:
        //    poison MUST stay CLEAR and bytes MUST stay 100% untouched!
        {
            let mut buf = make_doc();
            let snapshot = buf;
            let mut store = SliceStore::new(&mut buf);
            let mut root = PoisonDoc::load_mut(&mut store).unwrap();
            let err = root
                .words_mut()
                .try_retain(|s| {
                    if s == "a" {
                        Ok(false)
                    } else {
                        Err(ErrorKind::InvalidBoundary.into())
                    }
                })
                .unwrap_err();
            assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBoundary);
            assert_eq!(
                root.words().iter().collect::<Vec<_>>(),
                ["a", "b", "c", "d"]
            );

            let err = root
                .table_mut()
                .try_retain(|k, _| {
                    if k == 1 {
                        Ok(false)
                    } else {
                        Err(ErrorKind::InvalidBoundary.into())
                    }
                })
                .unwrap_err();
            assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBoundary);
            assert_eq!(
                root.table().iter().collect::<Vec<_>>(),
                [(1, "one"), (2, "two"), (3, "three"), (4, "four")]
            );
            root.commit().unwrap();
            assert_eq!(buf, snapshot);
        }

        // 3. Predicate drops index 0, keeps index 1 (FIRST BYTE WRITE -> sticky poison armed!),
        //    then returns Err at index 2: sticky poison MUST stay armed and block reads/retain/commit!
        {
            let mut buf = make_doc();
            let mut store = SliceStore::new(&mut buf);
            let mut root = PoisonDoc::load_mut(&mut store).unwrap();
            let err = root
                .words_mut()
                .try_retain(|s| match s {
                    "a" => Ok(false),
                    "b" => Ok(true),
                    _ => Err(ErrorKind::InvalidBoundary.into()),
                })
                .unwrap_err();
            assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBoundary);
            // Already-poisoned store: retain immediately returns Poisoned WITHOUT invoking predicate!
            let mut called = false;
            let err = root
                .nums_mut()
                .retain(|_| {
                    called = true;
                    true
                })
                .unwrap_err();
            assert_eq!(retain_fault_kind(err), ErrorKind::Poisoned);
            assert!(!called);
            assert_eq!(
                retain_fault_kind(root.commit().unwrap_err()),
                ErrorKind::Poisoned
            );
        }

        // 4. Same mid-compaction sticky poison on MapMut
        {
            let mut buf = make_doc();
            let mut store = SliceStore::new(&mut buf);
            let mut root = PoisonDoc::load_mut(&mut store).unwrap();
            let err = root
                .table_mut()
                .try_retain(|k, _| match k {
                    1 => Ok(false),
                    2 => Ok(true),
                    _ => Err(ErrorKind::InvalidBoundary.into()),
                })
                .unwrap_err();
            assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBoundary);
            let mut called = false;
            let err = root
                .table_mut()
                .retain(|_, _| {
                    called = true;
                    true
                })
                .unwrap_err();
            assert_eq!(retain_fault_kind(err), ErrorKind::Poisoned);
            assert!(!called);
            assert_eq!(
                retain_fault_kind(root.commit().unwrap_err()),
                ErrorKind::Poisoned
            );
        }

        // 5. Panic/unwind AFTER first byte write leaves sticky poison armed
        {
            let mut buf = make_doc();
            let mut store = SliceStore::new(&mut buf);
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut root = PoisonDoc::load_mut(&mut store).unwrap();
                let _ = root.nums_mut().retain(|v| match v {
                    1 => false,
                    2 => true,
                    _ => panic!("mid-retain panic"),
                });
            }));
            assert!(res.is_err());
            assert_eq!(
                retain_fault_kind(PoisonDoc::load_trusted_mut(&mut store).err().unwrap()),
                ErrorKind::Poisoned
            );
        }
    }

    #[test]
    fn retain_corrupt_elements_lazy_vs_checked() {
        #[blubber::schema(account)]
        struct CorruptRetainDoc {
            words: List<Str>,
            table: Map<u8, Str>,
        }

        let mut base = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut base);
            let root = CorruptRetainDoc::initialize(
                &mut store,
                CorruptRetainDocInit {
                    words: &["ok", "bad"],
                    table: &[(1, "ok"), (2, "bad")],
                },
            )
            .unwrap();
            root.commit().unwrap();
        }

        // Corrupt UTF-8 in `words[1]` ("bad")
        let mut bad_list = base;
        let pos = bad_list.windows(3).position(|w| w == b"bad").unwrap();
        bad_list[pos] = 0xFF;

        // Checked load rejects upfront before retain runs
        {
            let mut b = bad_list;
            let mut store = SliceStore::new(&mut b);
            assert_eq!(
                retain_fault_kind(CorruptRetainDoc::load_mut(&mut store).err().unwrap()),
                ErrorKind::InvalidUtf8
            );
        }

        // Lazy (without verify-on-load): fails when visiting the corrupt element and arms poison
        #[cfg(not(feature = "verify-on-load"))]
        {
            let mut b = bad_list;
            let mut store = SliceStore::new(&mut b);
            let mut root = CorruptRetainDoc::load_trusted_mut(&mut store).unwrap();
            let err = root.words_mut().retain(|_| true).unwrap_err();
            assert_eq!(retain_fault_kind(err), ErrorKind::InvalidUtf8);
            assert_eq!(
                retain_fault_kind(root.commit().unwrap_err()),
                ErrorKind::Poisoned
            );
        }

        #[cfg(feature = "verify-on-load")]
        {
            let mut b = bad_list;
            let mut store = SliceStore::new(&mut b);
            assert_eq!(
                retain_fault_kind(
                    CorruptRetainDoc::load_trusted_mut(&mut store)
                        .err()
                        .unwrap()
                ),
                ErrorKind::InvalidUtf8
            );
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct RestrictedKey(u8);

    impl blubber::Fixed for RestrictedKey {
        const SIZE: u32 = 1;
        fn encode_into(self, dst: &mut [u8]) {
            dst[0] = self.0;
        }
        fn decode(bytes: &[u8]) -> blubber::Result<Self> {
            if bytes.len() != 1 {
                return Err(ErrorKind::Truncated.into());
            }
            if bytes[0] > 3 {
                return Err(blubber::Error::new(ErrorKind::InvalidBool, 0));
            }
            Ok(Self(bytes[0]))
        }
    }

    impl blubber::MapKey for RestrictedKey {
        const KEY_DESCRIPTOR: Option<blubber::identity::WireKey> =
            Some(blubber::identity::WireKey {
                layout: blubber_core::KeyLayout {
                    width: 1,
                    domain: blubber_core::KeyDomain::Raw,
                },
                codec: Some(blubber::identity::CodecIdentity {
                    namespace: "test.restricted_key",
                    epoch: 1,
                }),
            });
        const KEY_LAYOUT: blubber_core::KeyLayout = blubber_core::KeyLayout {
            width: 1,
            domain: blubber_core::KeyDomain::Raw,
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
    struct BoolMapDoc {
        flags: Map<bool, u16>,
    }

    #[blubber::schema(account, discriminator = [1, 2, 3, 4, 5, 6, 7, 8])]
    struct RestrictedMapDoc {
        flags: Map<RestrictedKey, u16>,
    }

    #[test]
    fn mutation_coverage_clear_exact_restricted_ranges_boundaries_and_streams() {
        use blubber::{Schema, View};
        use core::ops::Bound;

        // 1. Offset::clear_exact: grow StrMut from 4 bytes to 10, then set back to 4 bytes
        //    on the same handle. Without clear_exact(), the stale 4-byte Exact span would
        //    overwrite the old slice instead of replacing the 10-byte string.
        {
            let mut buf = [0u8; 256];
            let mut store = SliceStore::new(&mut buf);
            let mut root = Book::initialize(
                &mut store,
                BookInit {
                    nums: &[],
                    tags: &["abcd", "tail"],
                    fixed_map: &[],
                    var_map: &[],
                },
            )
            .unwrap();
            {
                let mut tags = root.tags_mut();
                let mut first = tags.get_mut(0).unwrap().unwrap();
                first.set("0123456789").unwrap();
                first.set("wxyz").unwrap();
            }
            root.commit().unwrap();
            let view = Book::load(&buf).unwrap();
            let got: Vec<&str> = view.tags().iter().collect();
            assert_eq!(got, vec!["wxyz", "tail"]);
        }

        // 2. MapRef::try_range & partition_point_slow on restricted Bool keys + invalid query key
        //    and corrupt stored bool byte (kills check_query, partition_point_slow, try_range !unrestricted).
        {
            let mut buf = [0u8; 128];
            let mut store = SliceStore::new(&mut buf);
            let root = BoolMapDoc::initialize(
                &mut store,
                BoolMapDocInit {
                    flags: &[(false, 10), (true, 20)],
                },
            )
            .unwrap();
            root.commit().unwrap();

            let doc = BoolMapDoc::load(&buf).unwrap();
            let all: Vec<(bool, u16)> = doc
                .flags()
                .try_range(..)
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(all, vec![(false, 10), (true, 20)]);
            let only_false: Vec<(bool, u16)> = doc
                .flags()
                .try_range((Bound::Included(&false), Bound::Excluded(&true)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(only_false, vec![(false, 10)]);
            let only_true: Vec<(bool, u16)> = doc
                .flags()
                .try_range((Bound::Excluded(&false), Bound::Included(&true)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(only_true, vec![(true, 20)]);
            let empty_after_true: Vec<(bool, u16)> = doc
                .flags()
                .try_range((Bound::Excluded(&true), Bound::Unbounded))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert!(empty_after_true.is_empty());

            // Corrupt stored bool key (2) rejected by partition_point_slow
            #[cfg(not(feature = "verify-on-load"))]
            {
                let mut corrupt = buf;
                // Account header = 12 bytes, map count = 4 bytes, entry 0 key at offset 16
                corrupt[16] = 2;
                let raw_doc = BoolMapDoc::load_trusted(&corrupt).unwrap();
                let err = raw_doc.flags().try_range(false..=true).err().unwrap();
                assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBool);
            }

            // RestrictedKey (4 keys [0, 1, 2, 3], >3 invalid): exercises partition_point_slow
            // across all binary-search branches and invalid query rejection in MapRef & MapMut.
            let mut rbuf = [0u8; 128];
            {
                let mut rstore = SliceStore::new(&mut rbuf);
                RestrictedMapDoc::initialize(
                    &mut rstore,
                    RestrictedMapDocInit {
                        flags: &[
                            (RestrictedKey(0), 10),
                            (RestrictedKey(1), 20),
                            (RestrictedKey(2), 30),
                            (RestrictedKey(3), 40),
                        ],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            let rdoc = RestrictedMapDoc::load(&rbuf).unwrap();
            let mid_range: Vec<(RestrictedKey, u16)> = rdoc
                .flags()
                .try_range(RestrictedKey(1)..=RestrictedKey(2))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(
                mid_range,
                vec![(RestrictedKey(1), 20), (RestrictedKey(2), 30)]
            );
            let excl_range: Vec<(RestrictedKey, u16)> = rdoc
                .flags()
                .try_range((
                    Bound::Excluded(RestrictedKey(1)),
                    Bound::Excluded(RestrictedKey(3)),
                ))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(excl_range, vec![(RestrictedKey(2), 30)]);
            let single_hi: Vec<(RestrictedKey, u16)> = rdoc
                .flags()
                .try_range(RestrictedKey(3)..=RestrictedKey(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(single_hi, vec![(RestrictedKey(3), 40)]);
            let qerr = rdoc.flags().try_range(RestrictedKey(4)..).err().unwrap();
            assert_eq!(retain_fault_kind(qerr), ErrorKind::InvalidBool);
            let mut rstore = SliceStore::new(&mut rbuf);
            let mut rmut = RestrictedMapDoc::load_mut(&mut rstore).unwrap();
            let mqerr = rmut
                .flags_mut()
                .remove_range(RestrictedKey(4)..)
                .unwrap_err();
            assert_eq!(retain_fault_kind(mqerr), ErrorKind::InvalidBool);
            assert_eq!(
                rmut.flags_mut()
                    .remove_range(RestrictedKey(1)..=RestrictedKey(2))
                    .unwrap(),
                2
            );
            rmut.commit().unwrap();
        }

        // 3. Lazy MapMut::remove_range boundary key checks (prev/next/first/last_key),
        //    corrupt bool key in partition_point & check_boundary_keys, and AccountEdit::is_lazy.
        #[cfg(not(feature = "verify-on-load"))]
        {
            use blubber::WriteStorage;
            // 3a. Corrupt bool key in MapMut::remove_range (both probed & boundary)
            let mut bbuf = [0u8; 128];
            {
                let mut store = SliceStore::new(&mut bbuf);
                BoolMapDoc::initialize(
                    &mut store,
                    BoolMapDocInit {
                        flags: &[(false, 10), (true, 20)],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            // Corrupt key 0 -> 2, query (..=true) probes key 0/1 or checks boundary key 0
            {
                let mut c = bbuf;
                c[16] = 2;
                let mut store = SliceStore::new(&mut c);
                let mut root = BoolMapDoc::load_trusted_mut(&mut store).unwrap();
                let err = root.flags_mut().remove_range(true..=true).unwrap_err();
                assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBool);
            }
            {
                let mut c = bbuf;
                c[16] = 2;
                let mut store = SliceStore::new(&mut c);
                let mut root = BoolMapDoc::load_trusted_mut(&mut store).unwrap();
                let err = root.flags_mut().remove_range(..=true).unwrap_err();
                assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBool);
            }

            // 3b. MapMut::check_boundary_keys on unbounded ranges (where partition_point
            //     does not run, so only check_boundary_keys decodes the boundary bool keys).
            {
                let mut c = bbuf;
                c[16] = 2; // corrupt bool key at index 0
                let mut store = SliceStore::new(&mut c);
                let mut root = BoolMapDoc::load_trusted_mut(&mut store).unwrap();
                let err = root.flags_mut().remove_range(..).unwrap_err();
                assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBool);
            }
            {
                let mut c = bbuf;
                c[16 + 3] = 2; // corrupt bool key at index 1
                let mut store = SliceStore::new(&mut c);
                let mut root = BoolMapDoc::load_trusted_mut(&mut store).unwrap();
                let err = root.flags_mut().remove_range(..=true).unwrap_err();
                assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBool);
            }

            // 3c. AccountEdit::is_lazy -> false:
            //     Corrupt indexed List<Str> directory (end[0] > payload_len) under load_trusted_mut:
            //     empty remove_range(0..0) returns Ok(0) without entering list_edit or poisoning.
            let mut lbuf = [0u8; 256];
            {
                let mut store = SliceStore::new(&mut lbuf);
                Book::initialize(
                    &mut store,
                    BookInit {
                        nums: &[],
                        tags: &["aa", "bb"],
                        fixed_map: &[],
                        var_map: &[],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            // Corrupt tags[0] end word in the indexed list directory to 9999 (past payload_len)
            // Find the list header: count=2u32, end[0]=2u32, followed by b"aabb"
            let needle = [2u8, 0, 0, 0, 2, 0, 0, 0, b'a', b'a', b'b', b'b'];
            let pos = lbuf
                .windows(needle.len())
                .position(|w| w == needle)
                .unwrap();
            lbuf[pos + 4..pos + 8].copy_from_slice(&9999u32.to_le_bytes());
            let mut store = SliceStore::new(&mut lbuf);
            let mut root = Book::load_trusted_mut(&mut store).unwrap();
            assert_eq!(root.tags_mut().remove_range(0..0).unwrap(), 0);
            assert!(!store.is_poisoned());
        }

        // 4. Foreign-descriptor MapRef tests (kills read_at && -> ||, partition_point || -> &&,
        //    and iter_slice Stream guard -> true / ||).
        {
            // 4a. Foreign Map<u16, u16> bytes read as Map<u8, u16>: key_width=2 != 1, value_width=2 == 2.
            let mut mbytes = [0u8; 4 + 2 * 4];
            mbytes[0..4].copy_from_slice(&2u32.to_le_bytes());
            // entry 0: key=0x0102 (2B), val=0x1122 (2B)
            mbytes[4..6].copy_from_slice(&0x0102u16.to_le_bytes());
            mbytes[6..8].copy_from_slice(&0x1122u16.to_le_bytes());
            mbytes[8..10].copy_from_slice(&0x0304u16.to_le_bytes());
            mbytes[10..12].copy_from_slice(&0x3344u16.to_le_bytes());
            let foreign_map = View::new(&mbytes, *Map::<u16, u16>::LAYOUT, 12)
                .unwrap()
                .read::<Map<u8, u16>>()
                .unwrap();
            // read_at: key_width=2 -> K::decode_key fails with InvalidBoundary at offset 12+4+1 = 17
            // (and try_range(1..=2) must go through partition_point_slow and fail with InvalidBoundary,
            //  whereas mutated partition_point fast path reads 1-byte slices and succeeds!).
            assert_eq!(
                foreign_map.try_first_key_value().unwrap_err(),
                blubber::Error::new(ErrorKind::InvalidBoundary, 17)
            );
            assert_eq!(
                foreign_map.try_range(1u8..=2u8).err().unwrap(),
                blubber::Error::new(ErrorKind::InvalidBoundary, 21)
            );

            // 4b. Foreign Map<u8, u16> bytes read as Map<u8, u8>: key_width=1 == 1, value_width=2 != 1.
            //     In MapState::Indexed (correct fallback), value is 2B so u8::decode fails with
            //     InvalidBoundary at offset 12+4+1+1 = 18. If iter_slice wrongly enters MapState::Stream,
            //     it treats the fixed bytes as a variable directory and produces a different error/offset!
            let mut mbytes2 = [0u8; 4 + 2 * 3];
            mbytes2[0..4].copy_from_slice(&2u32.to_le_bytes());
            mbytes2[4] = 1;
            mbytes2[5..7].copy_from_slice(&0x1122u16.to_le_bytes());
            mbytes2[7] = 2;
            mbytes2[8..10].copy_from_slice(&0x3344u16.to_le_bytes());
            let foreign_map2 = View::new(&mbytes2, *Map::<u8, u16>::LAYOUT, 12)
                .unwrap()
                .read::<Map<u8, u8>>()
                .unwrap();
            let mut it = foreign_map2.try_range(..).unwrap();
            assert_eq!(
                it.next().unwrap().unwrap_err(),
                blubber::Error::new(ErrorKind::InvalidBoundary, 18)
            );
            // read_at on key_width == K::SIZE && width != V::FIXED_SIZE:
            // Must go through read_value_slow and fail with InvalidBoundary at offset 18
            // (mutated && -> || uses map_fixed_value with V::FIXED_SIZE=1 and returns Ok((1, 0x22))!).
            assert_eq!(
                foreign_map2.try_first_key_value().unwrap_err(),
                blubber::Error::new(ErrorKind::InvalidBoundary, 18)
            );
        }

        // 5. MapRef::iter_slice prev_end_at boundary (== payload_len valid vs > payload_len invalid)
        {
            // Indexed Map<u8, Str>: [(1, "a"), (2, ""), (3, "")]
            // count=3 (4B), 3 entries * (1B key + 4B end) = 15B, payload = "a" (1B)
            // ends: [1, 1, 1]
            let mut bytes = [0u8; 4 + 3 * 5 + 1];
            bytes[0..4].copy_from_slice(&3u32.to_le_bytes());
            bytes[4] = 1;
            bytes[5..9].copy_from_slice(&1u32.to_le_bytes());
            bytes[9] = 2;
            bytes[10..14].copy_from_slice(&1u32.to_le_bytes());
            bytes[14] = 3;
            bytes[15..19].copy_from_slice(&1u32.to_le_bytes());
            bytes[19] = b'a';
            let map = View::new(&bytes, *Map::<u8, Str>::LAYOUT, 12)
                .unwrap()
                .read::<Map<u8, Str>>()
                .unwrap();
            // start_idx = 2 -> prev_end_at = 1 == payload_len (1): MUST succeed
            let tail: Vec<(u8, &str)> = map.try_range(3u8..).unwrap().map(|r| r.unwrap()).collect();
            assert_eq!(tail, vec![(3, "")]);

            // Corrupt prev_end_at (entry 1's end at offset 10..14) to 2 > payload_len (1): MUST fail
            let mut bad = bytes;
            bad[10..14].copy_from_slice(&2u32.to_le_bytes());
            let bad_map = View::new(&bad, *Map::<u8, Str>::LAYOUT, 12)
                .unwrap()
                .read::<Map<u8, Str>>()
                .unwrap();
            let err = bad_map.try_range(3u8..).err().unwrap();
            assert_eq!(retain_fault_kind(err), ErrorKind::InvalidBoundary);
        }

        // 6. TryMapValues error nth/nth_back & fixed nth_back
        {
            // Valid 4-element fixed Map<u8, u16>
            let mut bytes = [0u8; 4 + 4 * 3];
            bytes[0..4].copy_from_slice(&4u32.to_le_bytes());
            for (i, (k, v)) in [(10u8, 100u16), (20, 200), (30, 300), (40, 400)]
                .into_iter()
                .enumerate()
            {
                bytes[4 + i * 3] = k;
                bytes[4 + i * 3 + 1..4 + i * 3 + 3].copy_from_slice(&v.to_le_bytes());
            }
            let map = View::new(&bytes, *Map::<u8, u16>::LAYOUT, 12)
                .unwrap()
                .read::<Map<u8, u16>>()
                .unwrap();
            assert_eq!(map.try_values().nth_back(1), Some(Ok(300)));
            assert_eq!(map.try_values().nth_back(2), Some(Ok(200)));
            assert_eq!(map.try_values().nth_back(4), None);

            // TryMapValues::nth_back exact error offset (kills self.end -= skip -> += skip)
            let mut bbytes = [0u8; 4 + 4 * 2];
            bbytes[0..4].copy_from_slice(&4u32.to_le_bytes());
            for (i, (k, v)) in [(1u8, 0u8), (2, 2), (3, 1), (4, 0)].into_iter().enumerate() {
                bbytes[4 + i * 2] = k;
                bbytes[4 + i * 2 + 1] = v;
            }
            let bmap = View::new(&bbytes, *Map::<u8, bool>::LAYOUT, 12)
                .unwrap()
                .read::<Map<u8, bool>>()
                .unwrap();
            // entry 1 value byte is at 12 + 4 + 1*2 + 1 = 19
            assert_eq!(
                bmap.try_values().nth_back(2),
                Some(Err(blubber::Error::new(ErrorKind::InvalidBool, 19)))
            );

            // Foreign map header (u16 value layout read as Map<u8, u8>) -> TryMapValues carries deferred error
            let mut bad = [0u8; 4 + 2 * 3];
            bad[0..4].copy_from_slice(&2u32.to_le_bytes());
            bad[4] = 1;
            bad[7] = 2;
            let bad_map = View::new(&bad, *Map::<u8, u16>::LAYOUT, 12)
                .unwrap()
                .read::<Map<u8, u8>>()
                .unwrap();
            #[allow(clippy::iter_nth_zero)]
            {
                assert!(bad_map.try_values().nth(0).unwrap().is_err());
            }
            assert!(bad_map.try_values().nth(1).is_none());
            assert!(bad_map.try_values().nth_back(0).unwrap().is_err());
            assert!(bad_map.try_values().nth_back(1).is_none());
        }

        // 7. StreamListState boundary/skip/next_back edge cases
        {
            // Indexed List<Str>: ["a", "b", "", ""] -> count=4, ends=[1, 2, 2], payload="ab" (len 2)
            let mut bytes = [0u8; 4 + 3 * 4 + 2];
            bytes[0..4].copy_from_slice(&4u32.to_le_bytes());
            bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
            bytes[8..12].copy_from_slice(&2u32.to_le_bytes());
            bytes[12..16].copy_from_slice(&2u32.to_le_bytes());
            bytes[16..18].copy_from_slice(b"ab");
            let list = View::new(&bytes, *List::<Str>::LAYOUT, 12)
                .unwrap()
                .read::<List<Str>>()
                .unwrap();
            // Valid start == payload_len (2) in both next_back and nth
            assert_eq!(list.try_iter().next_back(), Some(Ok("")));
            assert_eq!(list.try_iter().nth(3), Some(Ok("")));
            // nth(0) does not read prev_at (kills n > 0 -> n >= 0)
            #[allow(clippy::iter_nth_zero)]
            {
                assert_eq!(list.try_iter().nth(0), Some(Ok("a")));
            }
            // next() then nth(1) tests back - next > 0 (kills back - next -> back + next)
            let mut it = list.try_iter();
            assert_eq!(it.next(), Some(Ok("a")));
            assert_eq!(it.nth(1), Some(Ok("")));
            assert_eq!(it.nth(1), None);
            // nth_back(1) on 4-item list (4 - 1 = 3 != 4 / 1 = 4, kills -= -> /=)
            let mut it_nb = list.try_iter();
            assert_eq!(it_nb.nth_back(1), Some(Ok("")));
            assert_eq!(it_nb.next_back(), Some(Ok("b")));
            assert_eq!(list.try_iter().nth_back(2), Some(Ok("b")));
            // After 2 forward steps (next=2, back=4), nth_back(3) must be None
            // (kills back - next -> back + next where 3 < 6 would underflow/yield "a")
            let mut it2 = list.try_iter();
            assert_eq!(it2.next(), Some(Ok("a")));
            assert_eq!(it2.next(), Some(Ok("b")));
            assert_eq!(it2.nth_back(3), None);

            // Corrupt prev_end == payload_len + 1 (3) in next_back and nth:
            // Must fail with exact directory word offset 12 + 12 = 24 (kills bytes.len() - payload -> + payload)
            let mut bad = bytes;
            bad[12..16].copy_from_slice(&3u32.to_le_bytes());
            let bad_list = View::new(&bad, *List::<Str>::LAYOUT, 12)
                .unwrap()
                .read::<List<Str>>()
                .unwrap();
            assert_eq!(
                bad_list.try_iter().next_back(),
                Some(Err(blubber::Error::new(ErrorKind::InvalidBoundary, 24)))
            );
            assert_eq!(
                bad_list.try_iter().nth(3),
                Some(Err(blubber::Error::new(ErrorKind::InvalidBoundary, 24)))
            );

            // 2-element List<Str>: ["ab", "cd"] -> payload=8 (payload >> 2 == 2 vs << 2 == 32)
            let mut two = [0u8; 4 + 4 + 4];
            two[0..4].copy_from_slice(&2u32.to_le_bytes());
            two[4..8].copy_from_slice(&2u32.to_le_bytes());
            two[8..12].copy_from_slice(b"abcd");
            let two_list = View::new(&two, *List::<Str>::LAYOUT, 12)
                .unwrap()
                .read::<List<Str>>()
                .unwrap();
            let mut twit = two_list.try_iter();
            assert_eq!(twit.next_back(), Some(Ok("cd")));
            assert_eq!(twit.next_back(), Some(Ok("ab")));
            assert_eq!(twit.next_back(), None);
        }
    }
}

#[cfg(feature = "pinocchio")]
#[test]
fn pinocchio_public_types_exist_and_keep_compact_sizes() {
    use blubber::pinocchio::{CreateOptions, EditOptions, Funding, Headroom, PdaPayer};
    assert!(core::mem::size_of::<Funding<'_>>() <= 24);
    assert_eq!(core::mem::size_of::<Funding<'_>>(), 24);
    assert_eq!(core::mem::size_of::<Headroom>(), 16);
    assert_eq!(core::mem::size_of::<EditOptions<'_>>(), 56);
    let _ = core::mem::size_of::<PdaPayer<'_>>();
    let _ = CreateOptions::new(Funding::Prepaid).with_reserve(64);
    let _ = EditOptions::default().with_spare(32);
}

#[test]
fn mutation_coverage_back_indexed_streams_and_fixed_option() {
    use blubber::{Fixed, FixedOption, Kind, Result};

    struct IndexedU16;
    impl Schema for IndexedU16 {
        const KIND: Kind = Kind::Variable;
        const FIXED_SIZE: Option<u32> = None;
        const MIN_SIZE: u32 = 2;
        const LAYOUT: &'static blubber_core::Layout = u16::LAYOUT;
        const __LEN: usize = u16::__LEN;
        const __HEADER: &'static [u32] = u16::__HEADER;
        type __Children = <u16 as Schema>::__Children;
        type Read<'a> = u16;
        type Mut<'a> = ();
        type Init<'a> = u16;
        type Removed = ();

        fn read<'a>(view: View<'a>) -> Result<Self::Read<'a>> {
            u16::read(view)
        }

        fn project<'a>(_edit: blubber::__private::Projection<'a, Self>) -> Self::Mut<'a> {}

        fn read_removed(_view: View<'_>) -> Result<Self::Removed> {
            Ok(())
        }

        fn measure(_init: &Self::Init<'_>) -> Result<u32> {
            Ok(2)
        }

        fn encode(init: &Self::Init<'_>, destination: &mut [u8]) {
            u16::encode(init, destination);
        }
    }

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct HalfAudited(u8);
    impl Fixed for HalfAudited {
        const SIZE: u32 = 1;
        const __ENCODER_AUDITED: bool = true;

        fn encode_into(self, destination: &mut [u8]) {
            destination[0] = self.0;
        }

        fn decode(bytes: &[u8]) -> Result<Self> {
            u8::decode(bytes).map(Self)
        }
    }
    impl Schema for HalfAudited {
        const __ENCODER_AUDITED: bool = false;
        const KIND: Kind = Kind::Fixed;
        const FIXED_SIZE: Option<u32> = Some(1);
        const MIN_SIZE: u32 = 1;
        const LAYOUT: &'static blubber_core::Layout = u8::LAYOUT;
        const __LEN: usize = u8::__LEN;
        const __HEADER: &'static [u32] = u8::__HEADER;
        type __Children = <u8 as Schema>::__Children;
        type Read<'a> = Self;
        type Mut<'a> = ();
        type Init<'a> = Self;
        type Removed = Self;

        fn read<'a>(view: View<'a>) -> Result<Self::Read<'a>> {
            u8::read(view).map(Self)
        }

        fn project<'a>(_edit: blubber::__private::Projection<'a, Self>) -> Self::Mut<'a> {}

        fn read_removed(view: View<'_>) -> Result<Self::Removed> {
            u8::read_removed(view).map(Self)
        }

        fn measure(_init: &Self::Init<'_>) -> Result<u32> {
            Ok(1)
        }

        fn encode(init: &Self::Init<'_>, destination: &mut [u8]) {
            Fixed::encode_into(*init, destination);
        }
    }

    // 1. FixedListState::next_back_with & nth_back_with exact error offsets on corrupt List<bool>
    {
        // base=12, count=4, elems=[false(0), INVALID(2), true(1), INVALID(2)], end=20
        let bytes = [4u8, 0, 0, 0, 0, 2, 1, 2];
        let list = View::new(&bytes, *List::<bool>::LAYOUT, 12)
            .unwrap()
            .read::<List<bool>>()
            .unwrap();
        assert_eq!(
            list.try_iter().next_back(),
            Some(Err(blubber::Error::new(ErrorKind::InvalidBool, 19)))
        );
        assert_eq!(
            list.try_iter().nth_back(2),
            Some(Err(blubber::Error::new(ErrorKind::InvalidBool, 17)))
        );
    }

    // 2. TryListIter on ListState::Indexed (next_back, nth, nth_back)
    {
        // 5-element fixed List<u16> read through IndexedU16 (FIXED_SIZE = None) -> ListState::Indexed
        let mut bytes = [0u8; 4 + 5 * 2];
        bytes[0..4].copy_from_slice(&5u32.to_le_bytes());
        for (i, val) in [10u16, 20, 30, 40, 50].into_iter().enumerate() {
            bytes[4 + i * 2..4 + i * 2 + 2].copy_from_slice(&val.to_le_bytes());
        }
        let list = View::new(&bytes, *List::<u16>::LAYOUT, 12)
            .unwrap()
            .read::<List<IndexedU16>>()
            .unwrap();

        let mut rev = list.try_iter();
        assert_eq!(rev.next_back(), Some(Ok(50)));
        assert_eq!(rev.next_back(), Some(Ok(40)));
        assert_eq!(rev.next_back(), Some(Ok(30)));
        assert_eq!(rev.next_back(), Some(Ok(20)));
        assert_eq!(rev.next_back(), Some(Ok(10)));
        assert_eq!(rev.next_back(), None);

        // After 2 forward steps (next=2, count=5): remaining=3, 5+2=7, 5/2=2
        let mut mid = list.try_iter();
        assert_eq!(mid.next(), Some(Ok(10)));
        assert_eq!(mid.next(), Some(Ok(20)));
        assert_eq!(mid.clone().nth(1), Some(Ok(40)));
        assert_eq!(mid.clone().nth(2), Some(Ok(50)));
        assert_eq!(mid.clone().nth(3), None);
        assert_eq!(mid.clone().nth(4), None);
        assert_eq!(mid.clone().nth_back(1), Some(Ok(40)));
        assert_eq!(mid.clone().nth_back(2), Some(Ok(30)));
        assert_eq!(mid.clone().nth_back(3), None);
        assert_eq!(mid.clone().nth_back(4), None);
    }

    // 3. FixedMapState::next_back_with & nth_back_with exact key & value error offsets
    {
        // Map<bool, bool>, 4 entries (stride=2), base=12, len=12, end=24
        // Entry 1 at offset 18 (key), 19 (val); Entry 3 at offset 22 (key), 23 (val)
        let mut bad_keys = [0u8; 4 + 4 * 2];
        bad_keys[0..4].copy_from_slice(&4u32.to_le_bytes());
        bad_keys[4..12].copy_from_slice(&[0, 0, 2, 1, 1, 0, 2, 1]);
        let map_bad_keys = View::new(&bad_keys, *Map::<bool, bool>::LAYOUT, 12)
            .unwrap()
            .read::<Map<bool, bool>>()
            .unwrap();
        assert_eq!(
            map_bad_keys.try_iter().next_back(),
            Some(Err(blubber::Error::new(ErrorKind::InvalidBool, 22)))
        );
        assert_eq!(
            map_bad_keys.try_iter().nth_back(2),
            Some(Err(blubber::Error::new(ErrorKind::InvalidBool, 18)))
        );

        let mut bad_val = [0u8; 4 + 4 * 2];
        bad_val[0..4].copy_from_slice(&4u32.to_le_bytes());
        bad_val[4..12].copy_from_slice(&[0, 0, 0, 1, 1, 0, 1, 2]);
        let map_bad_val = View::new(&bad_val, *Map::<bool, bool>::LAYOUT, 12)
            .unwrap()
            .read::<Map<bool, bool>>()
            .unwrap();
        assert_eq!(
            map_bad_val.try_iter().next_back(),
            Some(Err(blubber::Error::new(ErrorKind::InvalidBool, 23)))
        );
    }

    // 4. StreamMapState::next_back, nth, nth_back boundary & skip cases
    {
        // Indexed Map<u8, Str>: [(1, "a"), (2, "b"), (3, ""), (4, "")]
        // count=4 (4B), 4 entries * 5B = 20B (payload=24), payload="ab" (2B), total=26B, base=12
        // Entry 2 end word at bytes[15..19] -> account offset 12 + 15 = 27
        let mut bytes = [0u8; 4 + 4 * 5 + 2];
        bytes[0..4].copy_from_slice(&4u32.to_le_bytes());
        for (i, (k, end)) in [(1u8, 1u32), (2, 2), (3, 2), (4, 2)]
            .into_iter()
            .enumerate()
        {
            bytes[4 + i * 5] = k;
            bytes[4 + i * 5 + 1..4 + i * 5 + 5].copy_from_slice(&end.to_le_bytes());
        }
        bytes[24..26].copy_from_slice(b"ab");
        let map = View::new(&bytes, *Map::<u8, Str>::LAYOUT, 12)
            .unwrap()
            .read::<Map<u8, Str>>()
            .unwrap();

        // Valid start == payload_len (2) in next_back and nth
        assert_eq!(map.try_iter().next_back(), Some(Ok((4, ""))));
        assert_eq!(map.try_iter().nth(3), Some(Ok((4, ""))));
        // nth(0) must not read prev_end_at (which would read count=4 > payload_len=2)
        #[allow(clippy::iter_nth_zero)]
        {
            assert_eq!(map.try_iter().nth(0), Some(Ok((1, "a"))));
        }
        // next() then nth(1) then nth(1) -> None (kills back - next -> back + next in nth)
        let mut it = map.try_iter();
        assert_eq!(it.next(), Some(Ok((1, "a"))));
        assert_eq!(it.nth(1), Some(Ok((3, ""))));
        assert_eq!(it.nth(1), None);
        // After 2 forward steps (next=2, back=4), nth(3) and nth_back(3) -> None
        // (kills back - next -> back + next in both nth and nth_back)
        let mut it2 = map.try_iter();
        assert_eq!(it2.next(), Some(Ok((1, "a"))));
        assert_eq!(it2.next(), Some(Ok((2, "b"))));
        assert_eq!(it2.clone().nth(3), None);
        assert_eq!(it2.nth_back(3), None);

        // Corrupt entry 2's end word (bytes[15..19]) to 3 == payload_len + 1:
        // Must report exact directory word offset 12 + 15 = 27
        let mut bad = bytes;
        bad[15..19].copy_from_slice(&3u32.to_le_bytes());
        let bad_map = View::new(&bad, *Map::<u8, Str>::LAYOUT, 12)
            .unwrap()
            .read::<Map<u8, Str>>()
            .unwrap();
        assert_eq!(
            bad_map.try_iter().next_back(),
            Some(Err(blubber::Error::new(ErrorKind::InvalidBoundary, 27)))
        );
        assert_eq!(
            bad_map.try_iter().nth(3),
            Some(Err(blubber::Error::new(ErrorKind::InvalidBoundary, 27)))
        );
    }

    // 5. TryMapIter on MapState::Indexed (next_back, nth, nth_back)
    {
        // 5-entry fixed Map<u8, u16> read as Map<u8, IndexedU16> -> MapState::Indexed
        let mut bytes = [0u8; 4 + 5 * 3];
        bytes[0..4].copy_from_slice(&5u32.to_le_bytes());
        for (i, (k, v)) in [(1u8, 10u16), (2, 20), (3, 30), (4, 40), (5, 50)]
            .into_iter()
            .enumerate()
        {
            bytes[4 + i * 3] = k;
            bytes[4 + i * 3 + 1..4 + i * 3 + 3].copy_from_slice(&v.to_le_bytes());
        }
        let map = View::new(&bytes, *Map::<u8, u16>::LAYOUT, 12)
            .unwrap()
            .read::<Map<u8, IndexedU16>>()
            .unwrap();

        let mut rev = map.try_iter();
        assert_eq!(rev.next_back(), Some(Ok((5, 50))));
        assert_eq!(rev.next_back(), Some(Ok((4, 40))));
        assert_eq!(rev.next_back(), Some(Ok((3, 30))));
        assert_eq!(rev.next_back(), Some(Ok((2, 20))));
        assert_eq!(rev.next_back(), Some(Ok((1, 10))));
        assert_eq!(rev.next_back(), None);

        // After 2 forward steps (next=2, count=5): remaining=3, 5+2=7, 5/2=2
        let mut mid = map.try_iter();
        assert_eq!(mid.next(), Some(Ok((1, 10))));
        assert_eq!(mid.next(), Some(Ok((2, 20))));
        assert_eq!(mid.clone().nth(1), Some(Ok((4, 40))));
        assert_eq!(mid.clone().nth(2), Some(Ok((5, 50))));
        assert_eq!(mid.clone().nth(3), None);
        assert_eq!(mid.clone().nth(4), None);
        assert_eq!(mid.clone().nth_back(1), Some(Ok((4, 40))));
        assert_eq!(mid.clone().nth_back(2), Some(Ok((3, 30))));
        assert_eq!(mid.clone().nth_back(3), None);
        assert_eq!(mid.clone().nth_back(4), None);
    }

    // 6. FixedOption<T> __ENCODER_AUDITED conjunction and OwnedSchema::__read_to_owned
    assert!(!core::hint::black_box(
        <FixedOption<HalfAudited> as Schema>::__ENCODER_AUDITED
    ));
    #[cfg(feature = "alloc")]
    {
        use blubber::OwnedSchema;
        assert_eq!(
            <FixedOption<u32> as OwnedSchema>::__read_to_owned(&FixedOption(Some(42))),
            Ok(FixedOption(Some(42)))
        );
    }
}
