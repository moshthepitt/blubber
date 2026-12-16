#![forbid(unsafe_code)]

use super::*;

use core::cell::Cell;

#[test]
fn preparation_errors_preserve_origin_and_full_sdk_codes() {
    for error in [
        Error::new(ErrorKind::InvalidBoundary, 17),
        ErrorKind::ArithmeticOverflow.into(),
        Error::Program { code: 0 },
        Error::Program { code: u64::MAX },
    ] {
        for source in [false, true] {
            for lazy in [false, true] {
                for initial_poison in [false, true] {
                    let tagged = if source {
                        PreparationError::source(error)
                    } else {
                        PreparationError::input(error)
                    };
                    assert_eq!(tagged.into_error(), error);
                    let mut poisoned = initial_poison;
                    assert_eq!(tagged.report(lazy, &mut poisoned), error);
                    assert_eq!(
                        poisoned,
                        initial_poison || (source && lazy && matches!(error, Error::Fault { .. }))
                    );
                }
            }
        }
    }
}

#[test]
fn detached_readiness_failure_keeps_poison_and_old_used_length() {
    use crate::{ReadStorage, WriteStorage as _};
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(b"patchend");
    bytes[8..12].copy_from_slice(&16u32.to_le_bytes());
    let layout = Layout::List {
        element: &Layout::Str,
    };
    let plan = blubber_core::raw::plan_list_edit(
        &bytes,
        16,
        &layout,
        &InlinePath::new(),
        ListEdit::Insert(0),
        1,
        32,
    )
    .unwrap();
    let required = plan.required_storage_len() as usize;
    // Fault injection between detached planning and readiness.
    bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
    let before = bytes;
    let mut store = crate::SliceStore::new(&mut bytes);
    let encoded = Cell::new(false);
    let result = grow_and_apply(plan, &mut store, required, |_| {
        encoded.set(true);
        Ok(())
    });
    assert_eq!(result, Err(ErrorKind::InvalidPlan.into()));
    assert!(!encoded.get());
    assert!(store.is_poisoned());
    assert_eq!(store.bytes(), &before[..required]);
    assert_eq!(&store.bytes()[8..12], &16u32.to_le_bytes());
    assert_eq!(store.commit(16), Err(ErrorKind::Poisoned.into()));
}

#[test]
fn grow_tagged_maps_post_resize_selector_and_source_faults() {
    use crate::{List, ReadStorage, Str, WriteStorage as _};
    type Root = List<Option<Str>>;
    let checked = crate::__layout_of!(Root);
    let mut path = InlinePath::new();
    path.push(Step::Index(0)).unwrap();
    for (lazy, corrupt_tag) in [(true, true), (false, true), (true, false), (false, false)] {
        // Envelope (12) + count=1 (4) + Option::Some("a") (2) = 18 bytes.
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(b"growtag!");
        bytes[8..12].copy_from_slice(&18u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
        bytes[16] = 1;
        bytes[17] = b'a';
        let plan = blubber_core::raw::plan_replace(
            &bytes,
            18,
            <Root as crate::Schema>::LAYOUT,
            &path,
            4,
            32,
        )
        .unwrap();
        // Inject fault after planning (simulating resize mutation):
        // corrupt_tag=true writes invalid tag 99; false zeroes list count -> IndexOutOfBounds.
        if corrupt_tag {
            bytes[16] = 99;
        } else {
            bytes[8..12].copy_from_slice(&16u32.to_le_bytes());
            bytes[12..16].copy_from_slice(&0u32.to_le_bytes());
        }
        let before = bytes;
        let mut store = crate::SliceStore::new(&mut bytes);
        let encoded = Cell::new(false);
        let mut edit = AccountEdit {
            store: &mut store,
            discriminator: *b"growtag!",
            layout: checked,
            minimum: <Root as crate::Schema>::MIN_SIZE,
            selected: crate::__layout_of!(Option<Str>),
            flags: OffsetKind::Unknown as u8,
            lazy,
            path,
            path_error: None,
            offset_value: 0,
            exact_end: 0,
        };
        let required = plan.required_storage_len() as usize;
        let result = edit.grow_tagged(DetachedEdit::Strict(plan), |_| {
            encoded.set(true);
            Ok(())
        });
        let expected = if corrupt_tag {
            Error::new(ErrorKind::InvalidTag, 16)
        } else {
            ErrorKind::InvalidPlan.into()
        };
        assert_eq!(result, Err(expected));
        assert!(!encoded.get());
        let _ = edit;
        assert_eq!(store.is_poisoned(), lazy && corrupt_tag);
        assert_eq!(store.bytes(), &before[..required]);
    }
}

#[cfg(all(feature = "alloc", feature = "derive", not(feature = "verify-on-load")))]
#[test]
fn growing_tagged_replacement_rejects_an_invalid_old_tag() {
    use crate::{List, ReadStorage, Str, VecStore, WriteStorage as _};

    #[crate::schema(account)]
    struct TaggedList {
        items: List<Option<Str>>,
    }

    let mut bytes = alloc::vec::Vec::new();
    let mut store = VecStore::new(&mut bytes);
    TaggedList::initialize(
        &mut store,
        TaggedListInit {
            items: &[Some("a")],
        },
    )
    .unwrap();
    // The resolver admits the old tag when planning. Inject the fault
    // after growth so the detached plan must check it again.
    let tag_at = 16;
    store.corrupt_byte_after_growth(tag_at, 2);
    let mut expected = store.bytes().to_vec();
    expected[tag_at] = 2;
    expected.resize(expected.len() + 4, 0);

    let mut edit = AccountEdit::load_trusted::<TaggedList>(&mut store, TaggedList::DISCRIMINATOR)
        .unwrap()
        .field(0)
        .index(0);
    assert_eq!(
        edit.set_tagged::<Option<Str>>(&Some("hello")),
        Err(Error::new(ErrorKind::InvalidTag, tag_at as u32))
    );
    assert_eq!(store.bytes(), expected);
    assert!(store.is_poisoned());
}

#[test]
fn capacity_profiles_reject_before_decoding_and_detach_at_the_exact_limit() {
    // Simulate policy limits without manufacturing native SDK account memory.
    for (hard, available, expected) in [
        (35, 34, Some(ErrorKind::Capacity)),
        (40, 35, Some(ErrorKind::GrowthLimit)),
        (36, 36, None),
    ] {
        let mut bytes = [0xa5; 32];
        bytes[8..12].copy_from_slice(&13u32.to_le_bytes());
        let before = bytes;
        let prepared =
            blubber_core::raw::resolve_edit(&mut bytes, 13, &Layout::Str, &InlinePath::new())
                .unwrap()
                .prepare_replace(24, u32::MAX)
                .unwrap();
        let decoded = Cell::new(false);
        let encoded = Cell::new(false);
        let mut poisoned = false;
        let mut stage = EditStage {
            input: None,
            removed: Err::<(), _>(ErrorKind::InvalidPlan.into()),
            encode: Some(|(), _: &mut [u8]| {
                encoded.set(true);
                Ok(())
            }),
        };
        let mut detached = None;
        let result = stage_selected::<false, _, _, _>(
            false,
            (prepared.into(), ()),
            &mut poisoned,
            (hard, available, ErrorKind::GrowthLimit),
            &mut LoanStage {
                data: &mut stage,
                #[cfg(feature = "pinocchio")]
                preflight: crate::storage::private::Preflight::default(),
            },
            &mut detached,
            |_, _, _| {
                decoded.set(true);
                Ok(())
            },
        );
        if let Some(kind) = expected {
            assert_eq!(result.err(), Some(kind.into()));
            assert!(!decoded.get());
        } else {
            result.unwrap();
            assert_eq!(detached.unwrap().required_storage_len(), 36);
            assert!(decoded.get());
            assert!(stage.input.is_some());
        }
        assert!(!encoded.get());
        assert!(!poisoned);
        assert_eq!(bytes, before);
    }
}

#[cfg(feature = "derive")]
#[test]
fn index_path_requires_room_and_a_collection() {
    use crate::{List, SliceStore, Str};

    #[crate::schema(account)]
    struct Indexed {
        items: List<u64>,
        text: Str,
    }

    let mut bytes = [0; 64];
    let mut store = SliceStore::new(&mut bytes);
    Indexed::initialize(
        &mut store,
        IndexedInit {
            items: &[7],
            text: "x",
        },
    )
    .unwrap();
    let mut root = AccountEdit::load::<Indexed>(&mut store, Indexed::DISCRIMINATOR).unwrap();
    assert_eq!(
        root.reborrow().field(1).check_index_path(),
        Err(ErrorKind::InvalidSchema.into())
    );
    let mut items = root.field(0);
    assert_eq!(items.check_index_path(), Ok(()));
    // Fill the path while keeping the selected node indexable.
    for _ in 1..blubber_core::MAX_DEPTH - 1 {
        items.path.push(Step::Index(0)).unwrap();
    }
    assert_eq!(
        items.check_index_path(),
        Err(ErrorKind::DepthExceeded.into())
    );
}

#[cfg(feature = "derive")]
mod fast_limits {
    #![forbid(unsafe_code)]
    use crate::storage::private::{self, Write};
    use crate::storage::Backend as WriteStorage;
    #[cfg(feature = "alloc")]
    use crate::RootSchema;
    use crate::WriteStorage as _;
    use crate::{CommitInfo, List, Map, ReadStorage, Result, SliceStore, Str, View};
    use crate::{Error, ErrorKind};
    #[cfg(feature = "alloc")]
    use blubber_core::{
        raw::{InlinePath, Step},
        Layout,
    };

    struct LimitedStore<S> {
        inner: S,
        hard: usize,
        limit: usize,
    }
    impl<S: WriteStorage> private::Sealed for LimitedStore<S> {}
    impl<S: WriteStorage> ReadStorage for LimitedStore<S> {
        fn is_closed(&self) -> bool {
            self.inner.is_closed()
        }
        fn bytes(&self) -> &[u8] {
            self.inner.bytes()
        }
    }
    impl<S: WriteStorage> Write for LimitedStore<S> {
        fn check_initialize_resize(&self, needed: usize) -> Result<()> {
            <Self as crate::WriteStorage>::check_resize(self, needed)
        }

        fn fixed_access(&mut self) -> Result<private::FixedAccess<'_>> {
            self.inner.fixed_access()
        }

        fn edit_access(&mut self) -> private::EditAccess<'_> {
            let mut access = self.inner.edit_access();
            access.hard_limit = self.hard;
            access.limit = self.limit;
            access.limit_error = ErrorKind::GrowthLimit;
            access
        }
    }
    impl<S: WriteStorage> crate::WriteStorage for LimitedStore<S> {
        fn storage_len(&self) -> usize {
            self.inner.storage_len()
        }
        fn growth_limit(&self) -> usize {
            self.limit
        }
        fn check_resize(&self, new_len: usize) -> Result<()> {
            self.inner.check_resize(self.inner.storage_len())?;
            if new_len > self.hard {
                return Err(ErrorKind::Capacity.into());
            }
            if new_len > self.limit {
                return Err(ErrorKind::GrowthLimit.into());
            }
            self.inner.check_resize(new_len)
        }
        fn is_poisoned(&self) -> bool {
            self.inner.is_poisoned()
        }
        fn __backend(&mut self, _: crate::storage::Writer) -> &mut dyn crate::storage::Backend {
            self
        }
    }
    impl<S: WriteStorage> WriteStorage for LimitedStore<S> {
        fn bytes_mut(&mut self) -> &mut [u8] {
            self.inner.bytes_mut()
        }
        fn resize(&mut self, new_len: usize) -> Result<()> {
            self.check_resize(new_len)?;
            self.inner.resize(new_len)
        }
        fn set_poisoned(&mut self, value: bool) {
            self.inner.set_poisoned(value);
        }
        fn commit(&mut self, used: u32) -> Result<CommitInfo> {
            self.inner.commit(used)
        }
    }
    #[crate::schema(account)]
    struct Text {
        value: Str,
    }
    #[crate::schema(account)]
    struct Numbers {
        value: List<u64>,
    }
    #[crate::schema(account)]
    struct WideNumbers {
        value: List<[u8; 16]>,
    }
    #[crate::schema(account)]
    struct Entries {
        value: Map<u16, u64>,
    }
    #[crate::schema(account)]
    struct WideKeys {
        value: Map<u32, u64>,
    }

    #[test]
    fn tail_removal_checks_both_limits_before_removed_and_preserves_failures() {
        use super::super::{AccountEdit, ListRequest};
        use blubber_core::raw::MapEdit;
        use core::cell::Cell;

        #[derive(Clone, Copy, Debug)]
        enum Case {
            Map,
            EmptyMap,
            WideList,
            NarrowList,
        }

        for (case, used) in [
            (Case::Map, 26),
            (Case::EmptyMap, 16),
            (Case::WideList, 32),
            (Case::NarrowList, 24),
        ] {
            for hard in [used - 1, used, 64] {
                for limit in [used - 1, used, 64] {
                    for decode_fails in [false, true] {
                        let mut bytes = [0; 64];
                        let mut inner = SliceStore::new(&mut bytes);
                        match case {
                            Case::Map | Case::EmptyMap => {
                                let value: &[(u16, u64)] = if matches!(case, Case::EmptyMap) {
                                    &[]
                                } else {
                                    &[(1, 7)]
                                };
                                Entries::initialize(&mut inner, EntriesInit { value }).unwrap();
                            }
                            Case::WideList => {
                                WideNumbers::initialize(
                                    &mut inner,
                                    WideNumbersInit { value: &[[7; 16]] },
                                )
                                .unwrap();
                            }
                            Case::NarrowList => {
                                Numbers::initialize(&mut inner, NumbersInit { value: &[7] })
                                    .unwrap();
                            }
                        }
                        let mut store = LimitedStore { inner, hard, limit };
                        let before: [u8; 64] = store.bytes().try_into().unwrap();
                        let decoded = Cell::new(false);
                        let read = |removed: Option<View<'_>>| {
                            decoded.set(true);
                            assert_eq!(removed.is_none(), matches!(case, Case::EmptyMap));
                            if decode_fails {
                                Err(ErrorKind::InvalidBool.into())
                            } else {
                                Ok(())
                            }
                        };
                        let result = match case {
                            Case::Map | Case::EmptyMap => {
                                crate::Edit::load::<Entries>(&mut store, Entries::DISCRIMINATOR)
                                    .unwrap()
                                    .field_reborrow_certified(
                                        0,
                                        None,
                                        crate::__layout_of!(Map<u16, u64>),
                                        Some(0),
                                    )
                                    .map_edit::<u64, _>(
                                        MapEdit::Remove,
                                        &1u16.to_be_bytes(),
                                        None,
                                        read,
                                    )
                            }
                            Case::WideList => AccountEdit::load::<WideNumbers>(
                                &mut store,
                                WideNumbers::DISCRIMINATOR,
                            )
                            .unwrap()
                            .field(0)
                            .list_tail_edit::<[u8; 16], _>(ListRequest::Remove(0), None, read),
                            Case::NarrowList => {
                                AccountEdit::load::<Numbers>(&mut store, Numbers::DISCRIMINATOR)
                                    .unwrap()
                                    .field(0)
                                    .list_tail_edit::<u64, _>(ListRequest::Remove(0), None, read)
                            }
                        };
                        let expected = if hard < used {
                            Some(ErrorKind::Capacity)
                        } else if limit < used {
                            Some(ErrorKind::GrowthLimit)
                        } else if decode_fails {
                            Some(ErrorKind::InvalidBool)
                        } else {
                            None
                        };
                        assert_eq!(result.err(), expected.map(Into::into), "{case:?}");
                        assert_eq!(decoded.get(), hard >= used && limit >= used, "{case:?}");
                        assert!(!store.is_poisoned());
                        if expected.is_some() || matches!(case, Case::EmptyMap) {
                            assert_eq!(store.bytes(), before, "{case:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn empty_tail_remove_checks_map_kind_key_width_and_limits() {
        use super::super::AccountEdit;

        let mut bytes = [0; 32];
        let mut store = SliceStore::new(&mut bytes);
        Numbers::initialize(&mut store, NumbersInit { value: &[] }).unwrap();
        let mut list = AccountEdit::load::<Numbers>(&mut store, Numbers::DISCRIMINATOR)
            .unwrap()
            .field(0);
        let unexpected_read =
            |_: Option<View<'_>>| -> Result<()> { panic!("unexpected removal reader") };
        assert_eq!(
            list.try_tail_remove(0, Some(&[1, 2]), &mut Some(unexpected_read)),
            Ok(None)
        );
        assert_eq!(
            list.map_remove_planned::<u64, _>(&[1, 2], unexpected_read),
            Err(ErrorKind::InvalidSchema.into())
        );

        let mut bytes = [0; 32];
        let mut inner = SliceStore::new(&mut bytes);
        WideKeys::initialize(&mut inner, WideKeysInit { value: &[] }).unwrap();
        let mut store = LimitedStore {
            inner,
            hard: 16,
            limit: 16,
        };
        let before: [u8; 32] = store.bytes().try_into().unwrap();
        let mut map = AccountEdit::load::<WideKeys>(&mut store, WideKeys::DISCRIMINATOR)
            .unwrap()
            .field(0);
        assert_eq!(
            map.try_tail_remove(0, Some(&[1, 2]), &mut Some(unexpected_read)),
            Err(ErrorKind::InvalidBoundary.into())
        );
        let key = 1u32.to_be_bytes();
        let mut read = Some(|removed: Option<View<'_>>| {
            assert!(removed.is_none());
            Ok(())
        });
        assert_eq!(map.try_tail_remove(0, Some(&key), &mut read), Ok(Some(())));
        for (hard, limit, kind) in [
            (15, 16, ErrorKind::Capacity),
            (16, 15, ErrorKind::GrowthLimit),
        ] {
            store.hard = hard;
            store.limit = limit;
            let mut map = AccountEdit::load::<WideKeys>(&mut store, WideKeys::DISCRIMINATOR)
                .unwrap()
                .field(0);
            assert_eq!(
                map.try_tail_remove(0, Some(&key), &mut Some(unexpected_read)),
                Err(kind.into())
            );
            assert_eq!(store.bytes(), before);
            assert!(!store.is_poisoned());
        }
    }

    #[test]
    fn empty_map_shortcut_requires_the_matching_sole_tail() {
        use super::super::empty_map_is_direct;

        #[crate::schema(account)]
        struct TwoTails {
            value: Map<u32, u64>,
            other: Str,
        }

        let sole = crate::__layout_of!(WideKeys);
        assert!(empty_map_is_direct(&sole, 0, 0, 4));
        assert!(!empty_map_is_direct(&sole, 1, 0, 4));
        assert!(!empty_map_is_direct(&sole, 0, 8, 4));
        assert!(!empty_map_is_direct(&sole, 0, 0, 2));
        assert!(!empty_map_is_direct(&crate::__layout_of!(Numbers), 0, 0, 4));
        assert!(!empty_map_is_direct(
            &crate::__layout_of!(Map<u32, u64>),
            0,
            0,
            4
        ));
        assert!(!empty_map_is_direct(
            &crate::__layout_of!(TwoTails),
            0,
            0,
            4
        ));
    }

    #[test]
    fn empty_tail_map_edit_preserves_insert_wrong_key_and_path_errors() {
        use super::super::AccountEdit;
        use blubber_core::raw::MapEdit;

        #[crate::schema(account)]
        struct VarEntries {
            value: Map<u32, Str>,
        }

        // Inserting into an empty sole-tail variable-value map must not take
        // the empty-removal shortcut.
        let mut bytes = [0; 64];
        let mut store = SliceStore::new(&mut bytes);
        VarEntries::initialize(&mut store, VarEntriesInit { value: &[] }).unwrap();
        {
            let mut map = AccountEdit::load::<VarEntries>(&mut store, VarEntries::DISCRIMINATOR)
                .unwrap()
                .field(0);
            // Wrong key width on empty tail remove must reject via the staged path.
            assert_eq!(
                map.map_tail_edit::<Str, _>(MapEdit::Remove, &[1, 2], None, |_| Ok(())),
                Err(ErrorKind::InvalidBoundary.into())
            );
            // Insert into empty sole-tail variable map must actually write the entry.
            let key = 7u32.to_be_bytes();
            assert_eq!(
                map.map_tail_edit::<Str, _>(MapEdit::Insert, &key, Some(&"hi"), |removed| {
                    assert!(removed.is_none());
                    Ok(())
                }),
                Ok(())
            );
        }
        assert_eq!(
            VarEntries::load(store.bytes()).unwrap().value().get(&7),
            Some("hi")
        );

        // An empty sole-tail List must reject map_tail_edit(Clear) as InvalidSchema,
        // and a path_error on an empty sole-tail Map must still surface DepthExceeded.
        let mut bytes = [0; 32];
        let mut store = SliceStore::new(&mut bytes);
        Numbers::initialize(&mut store, NumbersInit { value: &[] }).unwrap();
        let mut list = AccountEdit::load::<Numbers>(&mut store, Numbers::DISCRIMINATOR)
            .unwrap()
            .field(0);
        assert_eq!(
            list.map_tail_edit::<u64, _>(MapEdit::Clear, &[], None, |_| Ok(())),
            Err(ErrorKind::InvalidSchema.into())
        );

        let mut bytes = [0; 32];
        let mut store = SliceStore::new(&mut bytes);
        VarEntries::initialize(&mut store, VarEntriesInit { value: &[] }).unwrap();
        let mut map = AccountEdit::load::<VarEntries>(&mut store, VarEntries::DISCRIMINATOR)
            .unwrap()
            .field(0);
        map.path_error = Some(ErrorKind::DepthExceeded);
        assert_eq!(
            map.map_tail_edit::<Str, _>(MapEdit::Clear, &[], None, |_| Ok(())),
            Err(ErrorKind::DepthExceeded.into())
        );
    }

    #[test]
    fn no_input_map_clear_retains_its_operation_and_physical_frame() {
        let mut bytes = [0; 64];
        let mut store = SliceStore::new(&mut bytes);
        Entries::initialize(
            &mut store,
            EntriesInit {
                value: &[(1, 7), (3, 9)],
            },
        )
        .unwrap();
        let old_used = blubber_core::read_u32(store.bytes(), 8).unwrap() as usize;
        store.bytes_mut()[old_used..].fill(0xa5);
        let before: [u8; 64] = store.bytes().try_into().unwrap();
        {
            let mut edit = crate::Edit::load::<Entries>(&mut store, Entries::DISCRIMINATOR)
                .unwrap()
                .field(0)
                .into_account()
                .unwrap();
            assert_eq!(
                edit.map_tail_edit::<u64, _>(
                    blubber_core::raw::MapEdit::Clear,
                    &[],
                    None,
                    |removed| {
                        assert!(removed.is_none());
                        Ok(())
                    }
                ),
                Ok(())
            );
        }
        assert_eq!(Entries::load(store.bytes()).unwrap().value().len(), 0);
        assert_eq!(blubber_core::read_u32(store.bytes(), 8), Ok(16));
        assert!(store.bytes()[16..old_used].iter().all(|byte| *byte == 0));
        assert_eq!(&store.bytes()[old_used..], &before[old_used..]);
        assert!(!store.is_poisoned());
    }

    #[test]
    fn fixed_fill_checks_limits_before_encoding() {
        for hard in [23, 24, 40] {
            for limit in [23, 24, 40] {
                let mut bytes = [0; 40];
                let mut inner = SliceStore::new(&mut bytes);
                Numbers::initialize(&mut inner, NumbersInit { value: &[7] }).unwrap();
                let mut store = LimitedStore { inner, hard, limit };
                let before: [u8; 40] = store.bytes().try_into().unwrap();
                let result = Numbers::load_mut(&mut store).unwrap().value_mut().fill(42);
                let expected = if hard < 24 {
                    Some(ErrorKind::Capacity)
                } else if limit < 24 {
                    Some(ErrorKind::GrowthLimit)
                } else {
                    None
                };
                assert_eq!(result.err(), expected.map(Into::into));
                assert!(!store.is_poisoned());
                if expected.is_some() {
                    assert_eq!(store.bytes(), before);
                } else {
                    assert_eq!(
                        Numbers::load(store.bytes()).unwrap().value().get(0),
                        Some(42)
                    );
                }
            }
        }
    }

    #[test]
    fn byte_and_selected_replacements_enforce_both_limit_boundaries() {
        let input = b"01234567890123456789";
        for mode in 0..3 {
            for hard in [31, 32, 40] {
                for limit in [31, 32, 40] {
                    let mut bytes = [0; 40];
                    let mut store = LimitedStore {
                        inner: SliceStore::new(&mut bytes),
                        hard,
                        limit,
                    };
                    Text::initialize(&mut store, TextInit { value: "" }).unwrap();
                    let before: [u8; 40] = store.bytes().try_into().unwrap();
                    let result = {
                        let mut edit = crate::Edit::load::<Text>(&mut store, Text::DISCRIMINATOR)
                            .unwrap()
                            .field(0);
                        match mode {
                            0 => edit.replace_bytes(input),
                            1 => edit.replace_bytes_generic(input),
                            _ => edit.replace_with(
                                |_| Ok((input.len() as u32, ())),
                                |(), destination| destination.copy_from_slice(input),
                            ),
                        }
                    };
                    let error = if hard < 32 {
                        Some(ErrorKind::Capacity)
                    } else if limit < 32 {
                        Some(ErrorKind::GrowthLimit)
                    } else {
                        None
                    };
                    assert_eq!(
                        result.err(),
                        error.map(Into::into),
                        "mode={mode} hard={hard} limit={limit}"
                    );
                    let mut expected = before;
                    if error.is_none() {
                        expected[8..12].copy_from_slice(&32u32.to_le_bytes());
                        expected[12..32].copy_from_slice(input);
                        Text::load(store.bytes()).unwrap().validate().unwrap();
                    }
                    assert_eq!(store.bytes(), expected);
                    assert!(!store.is_poisoned());
                }
            }
        }
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn byte_replacement_grows_storage_with_exact_policy_limits() {
        for input in ["x", "01234567890123456789"] {
            let required = 12 + input.len();
            for generic in [false, true] {
                for hard in [required - 1, required, required + 8] {
                    for limit in [required - 1, required, required + 8] {
                        let mut bytes = alloc::vec::Vec::new();
                        let mut store = LimitedStore {
                            inner: crate::VecStore::new(&mut bytes),
                            hard,
                            limit,
                        };
                        Text::initialize(&mut store, TextInit { value: "" }).unwrap();
                        let before = store.bytes().to_vec();
                        let result = {
                            let mut edit =
                                crate::Edit::load::<Text>(&mut store, Text::DISCRIMINATOR)
                                    .unwrap()
                                    .field(0);
                            if generic {
                                edit.replace_bytes_generic(input.as_bytes())
                            } else {
                                edit.replace_bytes(input.as_bytes())
                            }
                        };
                        let error = if hard < required {
                            Some(ErrorKind::Capacity)
                        } else if limit < required {
                            Some(ErrorKind::GrowthLimit)
                        } else {
                            None
                        };
                        assert_eq!(result.err(), error.map(Into::into));
                        let mut expected = before;
                        if error.is_none() {
                            expected.resize(required, 0);
                            expected[8..12].copy_from_slice(&(required as u32).to_le_bytes());
                            expected[12..].copy_from_slice(input.as_bytes());
                            Text::load(store.bytes()).unwrap().validate().unwrap();
                        }
                        assert_eq!(store.bytes(), expected);
                        assert!(!store.is_poisoned());
                    }
                }
            }
        }
    }

    #[crate::schema(account)]
    struct NestedText {
        value: Str,
        middle: Str,
        suffix: Str,
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn lazy_nested_replacements_preserve_limits_and_source_priority() {
        for input in [b"x".as_slice(), b"grower".as_slice()] {
            let used = 28usize;
            let required = used.max(used - 3 + input.len());
            for physical in [used, 64] {
                for mode in 0..3 {
                    for bad in [false, true] {
                        for hard in [required - 1, required, required + 8] {
                            for limit in [required - 1, required, required + 8] {
                                let mut bytes = alloc::vec![0; physical];
                                let mut inner = crate::VecStore::new(&mut bytes);
                                NestedText::initialize(
                                    &mut inner,
                                    NestedTextInit {
                                        value: "old",
                                        middle: "m",
                                        suffix: "tail",
                                    },
                                )
                                .unwrap();
                                if bad {
                                    inner.bytes_mut()[16..20]
                                        .copy_from_slice(&u32::MAX.to_le_bytes());
                                }
                                let mut store = LimitedStore { inner, hard, limit };
                                let before = store.bytes().to_vec();
                                let mut expected = before.clone();
                                let mut path = InlinePath::new();
                                path.push(Step::Field(0)).unwrap();
                                let strict = blubber_core::raw::plan_replace(
                                    &before,
                                    used as u32,
                                    &Layout::Flat {
                                        checked: NestedText::__layout(),
                                    },
                                    &path,
                                    input.len() as u32,
                                    u32::MAX,
                                );
                                let source_error = strict.as_ref().err().copied();
                                let quota = if hard < required {
                                    Some(ErrorKind::Capacity)
                                } else if limit < required {
                                    Some(ErrorKind::GrowthLimit)
                                } else {
                                    None
                                };
                                if !bad && quota.is_none() {
                                    let plan = strict.unwrap();
                                    if required > expected.len() {
                                        expected.resize(required, 0);
                                    }
                                    let mut apply =
                                        blubber_core::raw::begin_apply(&mut expected, plan)
                                            .unwrap();
                                    apply.move_regions();
                                    apply.destination().copy_from_slice(input);
                                    apply.finish();
                                }
                                let result = crate::Edit::load_trusted::<NestedText>(
                                    &mut store,
                                    NestedText::DISCRIMINATOR,
                                )
                                .and_then(|edit| {
                                    let mut edit = edit.field(0);
                                    match mode {
                                        0 => edit.replace_bytes(input),
                                        1 => edit.replace_bytes_generic(input),
                                        _ => edit.replace_with(
                                            |_| Ok((input.len() as u32, ())),
                                            |(), destination| destination.copy_from_slice(input),
                                        ),
                                    }
                                });
                                let error = if bad {
                                    source_error
                                } else {
                                    quota.map(Into::into)
                                };
                                assert_eq!(
                                    result.err(),
                                    error,
                                    "mode={mode} input={input:?} physical={physical} hard={hard} limit={limit} bad={bad}"
                                );
                                assert_eq!(
                                    store.is_poisoned(),
                                    bad && !cfg!(feature = "verify-on-load")
                                );
                                if quota.is_some() || (bad && cfg!(feature = "verify-on-load")) {
                                    assert_eq!(store.bytes(), before);
                                } else if bad {
                                    assert_eq!(&store.bytes()[..12], &before[..12]);
                                    assert_ne!(&store.bytes()[12..16], &before[12..16]);
                                } else {
                                    assert_eq!(store.bytes(), expected);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[crate::schema(account)]
    struct NestedFlags {
        value: List<bool>,
        middle: Str,
        suffix: Str,
    }
    #[crate::schema(account)]
    struct NestedFlagMap {
        value: Map<u8, bool>,
        middle: Str,
        suffix: Str,
    }

    #[test]
    fn lazy_fixed_entries_keep_ancestor_errors_before_limits_and_removed() {
        for map in [false, true] {
            for limited in [false, true] {
                let mut bytes = [0; 64];
                let mut inner = SliceStore::new(&mut bytes);
                if map {
                    NestedFlagMap::initialize(
                        &mut inner,
                        NestedFlagMapInit {
                            value: &[(1, true)],
                            middle: "m",
                            suffix: "tail",
                        },
                    )
                    .unwrap();
                } else {
                    NestedFlags::initialize(
                        &mut inner,
                        NestedFlagsInit {
                            value: &[true, false],
                            middle: "m",
                            suffix: "tail",
                        },
                    )
                    .unwrap();
                }
                inner.bytes_mut()[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
                // Removing this invalid value must still report the older ancestor fault.
                inner.bytes_mut()[if map { 25 } else { 24 }] = 2;
                let used = u32::from_le_bytes(inner.bytes()[8..12].try_into().unwrap()) as usize;
                let hard = if limited { used - 1 } else { 64 };
                let mut store = LimitedStore {
                    inner,
                    hard,
                    limit: 64,
                };
                let before = store.bytes().to_vec();
                let result = if map {
                    NestedFlagMap::load_trusted_mut(&mut store)
                        .and_then(|mut edit| edit.value_mut().remove(&1).map(|_| ()))
                } else {
                    NestedFlags::load_trusted_mut(&mut store)
                        .and_then(|mut edit| edit.value_mut().remove(0).map(|_| ()))
                };
                assert_eq!(result, Err(Error::new(ErrorKind::InvalidBoundary, 16)));
                assert_eq!(store.is_poisoned(), !cfg!(feature = "verify-on-load"));
                assert_eq!(store.bytes(), before);
            }
        }
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn checked_replacements_keep_ancestor_faults_read_only() {
        for mode in 0..2 {
            for physical in [28, 64] {
                let mut bytes = alloc::vec![0; physical];
                let mut store = crate::VecStore::new(&mut bytes);
                NestedText::initialize(
                    &mut store,
                    NestedTextInit {
                        value: "old",
                        middle: "m",
                        suffix: "tail",
                    },
                )
                .unwrap();
                let mut edit = crate::edit::AccountEdit::load::<NestedText>(
                    &mut store,
                    NestedText::DISCRIMINATOR,
                )
                .unwrap()
                .field(0);
                // Retire the checked ingress after an external source change.
                edit.store.bytes_mut()[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
                edit.clear_ingress();
                let before = edit.store.bytes().to_vec();
                let result = if mode == 0 {
                    edit.replace_bytes_generic(b"grower")
                } else {
                    edit.replace_with(
                        |_| Ok((6, ())),
                        |(), bytes| bytes.copy_from_slice(b"grower"),
                    )
                };
                assert_eq!(result, Err(Error::new(ErrorKind::InvalidBoundary, 16)));
                assert_eq!(edit.store.bytes(), before);
                assert!(!edit.store.is_poisoned());
            }
        }
    }

    #[test]
    fn fixed_map_insert_enforces_both_limit_boundaries() {
        for hard in [25, 26, 40] {
            for limit in [25, 26, 40] {
                let mut bytes = [0; 40];
                let mut store = LimitedStore {
                    inner: SliceStore::new(&mut bytes),
                    hard,
                    limit,
                };
                Entries::initialize(&mut store, EntriesInit { value: &[] }).unwrap();
                let before: [u8; 40] = store.bytes().try_into().unwrap();
                let result = Entries::load_mut(&mut store)
                    .unwrap()
                    .value_mut()
                    .insert(1, 2);
                let error = if hard < 26 {
                    Some(ErrorKind::Capacity)
                } else if limit < 26 {
                    Some(ErrorKind::GrowthLimit)
                } else {
                    None
                };
                assert_eq!(result, error.map_or(Ok(None), |kind| Err(kind.into())));
                let mut expected = before;
                if error.is_none() {
                    expected[8..12].copy_from_slice(&26u32.to_le_bytes());
                    expected[12..16].copy_from_slice(&1u32.to_le_bytes());
                    expected[16..18].copy_from_slice(&1u16.to_be_bytes());
                    expected[18..26].copy_from_slice(&2u64.to_le_bytes());
                    Entries::load(store.bytes()).unwrap().validate().unwrap();
                }
                assert_eq!(store.bytes(), expected);
                assert!(!store.is_poisoned());
            }
        }
    }

    #[test]
    fn compact_growth_accepts_exact_hard_and_lease_limits() {
        // Initialized headroom is inside both limits, as on a real lease.
        for hard in [32, 40] {
            let mut bytes = [0; 32];
            let mut store = LimitedStore {
                inner: SliceStore::new(&mut bytes),
                hard,
                limit: 32,
            };
            {
                let mut root =
                    Text::initialize(&mut store, TextInit { value: "original" }).unwrap();
                root.value_mut().set("01234567890123456789").unwrap();
                assert_eq!(root.value(), "01234567890123456789");
                root.validate().unwrap();
            }
            assert_eq!(store.bytes()[8..12], 32u32.to_le_bytes());
            assert!(!store.is_poisoned());

            let mut bytes = [0; 32];
            let mut store = LimitedStore {
                inner: SliceStore::new(&mut bytes),
                hard,
                limit: 32,
            };
            {
                let mut root =
                    Numbers::initialize(&mut store, NumbersInit { value: &[1] }).unwrap();
                root.value_mut().push(2).unwrap();
                assert_eq!(root.value().len(), 2);
                assert_eq!(root.value().get(0), Some(1));
                assert_eq!(root.value().get(1), Some(2));
                root.validate().unwrap();
            }
            assert_eq!(store.bytes()[8..12], 32u32.to_le_bytes());
            assert!(!store.is_poisoned());
        }
    }
}

#[cfg(feature = "derive")]
mod verification_tests {
    use super::super::*;
    use crate::{raw, ReadStorage as _, SliceStore, WriteStorage as _};

    #[crate::schema(account)]
    struct Flag {
        flag: bool,
    }

    #[test]
    fn verify_preserves_poison_and_checks_closed_first() {
        let mut bytes = [0; 13];
        let mut store = SliceStore::new(&mut bytes);
        Flag::initialize(&mut store, FlagInit { flag: true }).unwrap();
        let edit =
            AccountEdit::load::<Flag>(raw::backend(&mut store), Flag::DISCRIMINATOR).unwrap();
        assert_eq!(edit.verify_root(), Ok(()));
        edit.store.set_poisoned(true);
        assert_eq!(edit.verify_root(), Err(ErrorKind::Poisoned.into()));
        assert!(edit.store.is_poisoned());
        edit.store.bytes_mut()[8..12].fill(0);
        assert_eq!(edit.verify_root(), Err(ErrorKind::Poisoned.into()));
        let _ = edit.store.commit(0);
        assert_eq!(edit.verify_root(), Err(ErrorKind::Closed.into()));
        assert!(edit.store.is_poisoned());
    }

    #[crate::schema]
    struct InnerFramed {
        head: crate::Str,
        tail: crate::Str,
    }

    #[crate::schema(account)]
    struct OuterFramed {
        inner: InnerFramed,
        suffix: crate::Str,
    }

    #[test]
    fn try_replace_with_encoder_error_skips_publication_and_poisons_store() {
        let init = OuterFramedInit {
            inner: InnerFramedInit {
                head: "abcd",
                tail: "xy",
            },
            suffix: "end",
        };
        for lazy in [false, true] {
            for new_len in [2u32, 4, 10] {
                let mut bytes = [0u8; 96];
                let mut store = SliceStore::new(&mut bytes);
                OuterFramed::initialize(&mut store, init).unwrap();
                let old_used = blubber_core::read_u32(store.bytes(), 8).unwrap();
                // Outer struct end word for `inner` is at bytes[12..16];
                // inner struct end word for `head` is at bytes[16..20].
                let old_outer_end = blubber_core::read_u32(store.bytes(), 12).unwrap();
                let old_inner_end = blubber_core::read_u32(store.bytes(), 16).unwrap();

                let edit = if lazy {
                    AccountEdit::load_trusted::<OuterFramed>(
                        raw::backend(&mut store),
                        OuterFramed::DISCRIMINATOR,
                    )
                    .unwrap()
                } else {
                    AccountEdit::load::<OuterFramed>(
                        raw::backend(&mut store),
                        OuterFramed::DISCRIMINATOR,
                    )
                    .unwrap()
                };
                let mut field = edit.field(0).field(0);
                let result = field.try_replace_with(
                    |_| Ok((new_len, ())),
                    |(), destination| {
                        destination[0] = 0xff;
                        Err(ErrorKind::InvalidUtf8.into())
                    },
                );
                assert_eq!(result, Err(ErrorKind::InvalidUtf8.into()));
                assert!(store.is_poisoned());
                assert_eq!(
                    blubber_core::read_u32(store.bytes(), 8).unwrap(),
                    old_used,
                    "used_len must not be published on encoder failure (lazy={lazy}, new_len={new_len})"
                );
                assert_eq!(
                    blubber_core::read_u32(store.bytes(), 12).unwrap(),
                    old_outer_end,
                    "outer framing must not be published on encoder failure (lazy={lazy}, new_len={new_len})"
                );
                assert_eq!(
                    blubber_core::read_u32(store.bytes(), 16).unwrap(),
                    old_inner_end,
                    "inner framing must not be published on encoder failure (lazy={lazy}, new_len={new_len})"
                );
            }
        }
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn try_replace_with_detached_growth_encoder_error_skips_publication_and_poisons_store() {
        let init = OuterFramedInit {
            inner: InnerFramedInit {
                head: "abcd",
                tail: "xy",
            },
            suffix: "end",
        };
        for lazy in [false, true] {
            let mut bytes = alloc::vec![0u8; 32];
            let used = OuterFramed::initialize(&mut crate::VecStore::new(&mut bytes), init)
                .unwrap()
                .commit()
                .unwrap()
                .used_len as usize;
            bytes.truncate(used);
            let old_used = blubber_core::read_u32(&bytes, 8).unwrap();
            let old_outer_end = blubber_core::read_u32(&bytes, 12).unwrap();
            let old_inner_end = blubber_core::read_u32(&bytes, 16).unwrap();

            let mut store = crate::VecStore::new(&mut bytes);
            let edit = if lazy {
                AccountEdit::load_trusted::<OuterFramed>(
                    raw::backend(&mut store),
                    OuterFramed::DISCRIMINATOR,
                )
                .unwrap()
            } else {
                AccountEdit::load::<OuterFramed>(
                    raw::backend(&mut store),
                    OuterFramed::DISCRIMINATOR,
                )
                .unwrap()
            };
            let mut field = edit.field(0).field(0);
            let result = field.try_replace_with(
                |_| Ok((24, ())),
                |(), destination| {
                    destination[0] = 0xff;
                    Err(ErrorKind::InvalidUtf8.into())
                },
            );
            assert_eq!(result, Err(ErrorKind::InvalidUtf8.into()));
            assert!(store.is_poisoned());
            assert_eq!(blubber_core::read_u32(store.bytes(), 8).unwrap(), old_used);
            assert_eq!(
                blubber_core::read_u32(store.bytes(), 12).unwrap(),
                old_outer_end
            );
            assert_eq!(
                blubber_core::read_u32(store.bytes(), 16).unwrap(),
                old_inner_end
            );
        }
    }

    #[crate::schema(account)]
    struct FixedWord {
        value: u64,
    }

    struct SpeculativeStore<'a> {
        bytes: &'a mut [u8],
        opening_len: usize,
        poisoned: bool,
        admitted: bool,
    }

    impl crate::storage::private::Sealed for SpeculativeStore<'_> {}

    impl crate::ReadStorage for SpeculativeStore<'_> {
        fn is_closed(&self) -> bool {
            false
        }

        fn bytes(&self) -> &[u8] {
            self.bytes
        }
    }

    impl crate::storage::private::Write for SpeculativeStore<'_> {
        fn check_initialize_resize(&self, needed: usize) -> Result<()> {
            if needed <= self.bytes.len() {
                Ok(())
            } else {
                Err(ErrorKind::Capacity.into())
            }
        }

        #[cfg(feature = "pinocchio")]
        fn admit_envelope(&mut self, _: crate::storage::Writer) {
            self.admitted = true;
        }

        fn admission_len(&self) -> Option<usize> {
            (!self.admitted).then_some(self.opening_len)
        }

        fn edit_access(&mut self) -> crate::storage::private::EditAccess<'_> {
            let limit = self.bytes.len();
            crate::storage::private::EditAccess {
                #[cfg(feature = "pinocchio")]
                preflight: crate::storage::private::Preflight::default(),
                bytes: self.bytes,
                poisoned: &mut self.poisoned,
                limit,
                hard_limit: limit,
                limit_error: ErrorKind::Capacity,
            }
        }

        fn fixed_access(&mut self) -> Result<crate::storage::private::FixedAccess<'_>> {
            Ok(crate::storage::private::FixedAccess {
                bytes: self.bytes,
                poisoned: &mut self.poisoned,
            })
        }
    }

    impl crate::WriteStorage for SpeculativeStore<'_> {
        fn storage_len(&self) -> usize {
            self.bytes.len()
        }

        fn growth_limit(&self) -> usize {
            self.bytes.len()
        }

        fn check_resize(&self, new_len: usize) -> Result<()> {
            if new_len <= self.bytes.len() {
                Ok(())
            } else {
                Err(ErrorKind::Capacity.into())
            }
        }

        fn is_poisoned(&self) -> bool {
            self.poisoned
        }

        fn __backend(&mut self, _: crate::storage::Writer) -> &mut dyn crate::storage::Backend {
            self
        }
    }

    impl crate::storage::Backend for SpeculativeStore<'_> {
        fn bytes_mut(&mut self) -> &mut [u8] {
            self.bytes
        }

        fn resize(&mut self, new_len: usize) -> Result<()> {
            self.check_resize(new_len)
        }

        fn set_poisoned(&mut self, poisoned: bool) {
            self.poisoned = poisoned;
        }

        fn commit(&mut self, used_len: u32) -> Result<crate::CommitInfo> {
            Ok(crate::CommitInfo {
                used_len,
                storage_len: self.bytes.len() as u32,
                topped_up: 0,
                refunded: 0,
                shrink_error: None,
            })
        }
    }

    #[test]
    fn speculative_opening_headroom_cannot_admit_a_truncated_account() {
        // FixedWord::MIN_ACCOUNT_LEN is 20 (12-byte envelope + 8-byte u64).
        // Simulate a 16-byte truncated account zero-extended to 32 bytes by
        // speculative headroom at Store::new_with_headroom.
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(&FixedWord::DISCRIMINATOR);
        bytes[8..12].copy_from_slice(&20u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&[1, 2, 3, 4]);
        let mut store = SpeculativeStore {
            bytes: &mut bytes,
            opening_len: 16,
            poisoned: false,
            admitted: false,
        };
        assert_eq!(
            AccountEdit::load::<FixedWord>(&mut store, FixedWord::DISCRIMINATOR).err(),
            Some(Error::new(ErrorKind::UsedLength, 8))
        );
        assert!(!store.admitted);
        assert_eq!(
            AccountEdit::load_trusted::<FixedWord>(&mut store, FixedWord::DISCRIMINATOR).err(),
            Some(Error::new(ErrorKind::UsedLength, 8))
        );
        assert!(!store.admitted);

        // A short envelope (< 12 bytes) zero-extended to 32 bytes must also fail.
        store.opening_len = 8;
        assert_eq!(
            AccountEdit::load::<FixedWord>(&mut store, FixedWord::DISCRIMINATOR).err(),
            Some(Error::new(ErrorKind::Truncated, 0))
        );
        assert!(!store.admitted);
        assert_eq!(
            AccountEdit::load_trusted::<FixedWord>(&mut store, FixedWord::DISCRIMINATOR).err(),
            Some(Error::new(ErrorKind::Truncated, 0))
        );
        assert!(!store.admitted);

        // Once a valid account is admitted, reloading after in-session growth
        // into speculative headroom succeeds.
        store.opening_len = 20;
        let _root = AccountEdit::load::<FixedWord>(&mut store, FixedWord::DISCRIMINATOR).unwrap();
        assert_eq!(
            AccountEdit::load_trusted::<FixedWord>(&mut store, FixedWord::DISCRIMINATOR).err(),
            None
        );
    }
}

#[test]
fn account_edit_and_edit_sizes_do_not_grow() {
    #[cfg(target_pointer_width = "64")]
    {
        let expected_account_edit = if blubber_core::MAX_DEPTH == 16 {
            248
        } else {
            184
        };
        let expected_edit = expected_account_edit + 8;
        assert_eq!(
            core::mem::size_of::<AccountEdit<'_>>(),
            expected_account_edit
        );
        assert_eq!(core::mem::size_of::<crate::Edit<'_>>(), expected_edit);
    }
}

#[cfg(feature = "pinocchio")]
#[test]
fn rent_check_size_and_prepaid_cache_invariants() {
    use crate::pinocchio::{next_prepaid_cache, prepaid_cache_covers, RentCheck, MAX_STORAGE};

    #[cfg(target_pointer_width = "64")]
    assert!(core::mem::size_of::<RentCheck>() <= 88);

    // Empty sentinel (paid_len == 0) never covers any length, including 0.
    assert!(!prepaid_cache_covers(0, 0, 0, u64::MAX));
    assert!(!prepaid_cache_covers(0, 0, 12, u64::MAX));

    // Recording requires balance >= minimum, positive len <= MAX_STORAGE, monotonic len.
    assert_eq!(next_prepaid_cache(0, 0, 0, 100), None);
    assert_eq!(next_prepaid_cache(0, MAX_STORAGE + 1, 100, 100), None);
    assert_eq!(next_prepaid_cache(0, 100, 500, 499), None);
    assert_eq!(next_prepaid_cache(0, 100, 500, 500), Some((100, 500)));

    // Cache covers len <= paid_len only when live balance >= paid_minimum.
    assert!(prepaid_cache_covers(100, 500, 100, 500));
    assert!(prepaid_cache_covers(100, 500, 64, 500));
    assert!(prepaid_cache_covers(100, 500, 64, 999));
    assert!(!prepaid_cache_covers(100, 500, 100, 499));
    assert!(!prepaid_cache_covers(100, 500, 101, 999));

    // Monotonic high-water mark ignores strictly smaller lengths and updates on growth.
    assert_eq!(next_prepaid_cache(100, 64, 300, 500), None);
    assert_eq!(next_prepaid_cache(100, 100, 500, 500), Some((100, 500)));
    assert_eq!(next_prepaid_cache(100, 128, 640, 640), Some((128, 640)));
}

#[cfg(feature = "derive")]
mod stage2b_perf_tests {
    use super::*;
    use crate::{Address, List, Map, SliceStore, Str, View};

    #[crate::schema(account)]
    struct Words {
        values: List<Str>,
    }

    #[crate::schema(account)]
    struct TextMap {
        entries: Map<Address, Str>,
    }

    #[crate::schema(account)]
    struct FixedMap {
        entries: Map<Address, u64>,
    }

    #[test]
    fn pf4_equal_size_str_overwrite_in_list_and_map() {
        for lazy in [false, true] {
            let mut bytes = [0u8; 256];
            {
                let mut store = SliceStore::new(&mut bytes);
                Words::initialize(
                    &mut store,
                    WordsInit {
                        values: &["alpha001", "", "café!!", "omega999"],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            {
                let mut store = SliceStore::new(&mut bytes);
                let mut root = if lazy {
                    Words::load_trusted_mut(&mut store).unwrap()
                } else {
                    Words::load_mut(&mut store).unwrap()
                };
                // Equal-size ASCII overwrite (repeated twice on same StrMut).
                {
                    let mut s = root.values_mut().into_get_mut(0).unwrap().unwrap();
                    s.set("BRAVO002").unwrap();
                    s.set("CHARLIE3").unwrap();
                }
                // Equal-size empty overwrite.
                {
                    let mut s = root.values_mut().into_get_mut(1).unwrap().unwrap();
                    s.set("").unwrap();
                }
                // Equal-size multi-byte UTF-8 overwrite (7 bytes -> 7 bytes).
                {
                    let mut s = root.values_mut().into_get_mut(2).unwrap().unwrap();
                    assert_eq!("café!!".len(), 7);
                    s.set("naïve!").unwrap(); // 7 bytes
                }
                assert_eq!(root.values().get(0), Some("CHARLIE3"));
                assert_eq!(root.values().get(1), Some(""));
                assert_eq!(root.values().get(2), Some("naïve!"));
                assert_eq!(root.values().get(3), Some("omega999"));
                root.validate().unwrap();
                root.commit().unwrap();
            }

            // Map<Address, Str> equal-size overwrite.
            let k1 = Address::new_from_array([1u8; 32]);
            let k2 = Address::new_from_array([2u8; 32]);
            let mut mbytes = [0u8; 256];
            {
                let mut store = SliceStore::new(&mut mbytes);
                TextMap::initialize(
                    &mut store,
                    TextMapInit {
                        entries: &[(k1, "12345678"), (k2, "abcdefgh")],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            {
                let mut store = SliceStore::new(&mut mbytes);
                let mut root = if lazy {
                    TextMap::load_trusted_mut(&mut store).unwrap()
                } else {
                    TextMap::load_mut(&mut store).unwrap()
                };
                {
                    let mut m = root.entries_mut();
                    let mut s = m.get_mut(&k1).unwrap().unwrap();
                    s.set("87654321").unwrap();
                    s.set("ABCDEFGH").unwrap();
                }
                assert_eq!(root.entries().get(&k1), Some("ABCDEFGH"));
                assert_eq!(root.entries().get(&k2), Some("abcdefgh"));
                root.validate().unwrap();
                root.commit().unwrap();
            }
        }
    }

    #[test]
    fn pf4_reborrow_and_resize_invalidate_exact_span() {
        for lazy in [false, true] {
            for mode in 0..6 {
                let mut bytes = [0u8; 256];
                {
                    let mut store = SliceStore::new(&mut bytes);
                    Words::initialize(
                        &mut store,
                        WordsInit {
                            values: &["12345678", "TAIL_OK!"],
                        },
                    )
                    .unwrap()
                    .commit()
                    .unwrap();
                }
                let mut store = SliceStore::new(&mut bytes);
                let mut root = if lazy {
                    Words::load_trusted_mut(&mut store).unwrap()
                } else {
                    Words::load_mut(&mut store).unwrap()
                };
                {
                    let mut s = root.values_mut().into_get_mut(0).unwrap().unwrap();
                    match mode {
                        // Reborrowed child grows -> parent Exact MUST be invalidated.
                        0 => s.reborrow().set("much longer string here").unwrap(),
                        // Reborrowed child pushes -> parent Exact MUST be invalidated.
                        1 => s.reborrow().push_str("_extended").unwrap(),
                        // Reborrowed child truncates -> parent Exact MUST be invalidated.
                        2 => s.reborrow().truncate(2).unwrap(),
                        // Direct resize via set -> Exact MUST be invalidated.
                        3 => s.set("much longer string here").unwrap(),
                        // Direct resize via push_str -> Exact MUST be invalidated.
                        4 => s.push_str("_extended").unwrap(),
                        // Direct resize via truncate -> Exact MUST be invalidated.
                        _ => s.truncate(2).unwrap(),
                    }
                    // Setting back to the original 8-byte length must NOT corrupt TAIL_OK!.
                    s.set("REPLACED").unwrap();
                }
                assert_eq!(root.values().get(0), Some("REPLACED"));
                assert_eq!(root.values().get(1), Some("TAIL_OK!"));
                root.validate().unwrap();
                root.commit().unwrap();
            }
        }

        // Same affine reborrow check for Map<Address, Str>.
        let k1 = Address::new_from_array([1u8; 32]);
        let k2 = Address::new_from_array([2u8; 32]);
        let mut bytes = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut bytes);
            TextMap::initialize(
                &mut store,
                TextMapInit {
                    entries: &[(k1, "12345678"), (k2, "TAIL_OK!")],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut bytes);
        let mut root = TextMap::load_trusted_mut(&mut store).unwrap();
        {
            let mut s = root.entries_mut().into_get_mut(&k1).unwrap().unwrap();
            s.reborrow().set("0123456789abcdef").unwrap();
            s.set("REPLACED").unwrap();
        }
        assert_eq!(root.entries().get(&k1), Some("REPLACED"));
        assert_eq!(root.entries().get(&k2), Some("TAIL_OK!"));
        root.validate().unwrap();
        root.commit().unwrap();
    }

    #[test]
    fn pf4_corrupt_and_poisoned_exact_span_rejection() {
        #[cfg(not(feature = "verify-on-load"))]
        for lazy in [false, true] {
            use crate::WriteStorage as _;
            let mut bytes = [0u8; 128];
            {
                let mut store = SliceStore::new(&mut bytes);
                Words::initialize(
                    &mut store,
                    WordsInit {
                        values: &["abcd", "efgh"],
                    },
                )
                .unwrap()
                .commit()
                .unwrap();
            }
            // Corrupt element 0's end word past payload_len -> get_mut rejects & poisons only when lazy.
            bytes[16..20].copy_from_slice(&99u32.to_le_bytes());
            let mut store = SliceStore::new(&mut bytes);
            let err = if lazy {
                let mut root = Words::load_trusted_mut(&mut store).unwrap();
                root.values_mut().get_mut(0).err()
            } else {
                Words::load_mut(&mut store).err()
            };
            assert_eq!(err, Some(Error::new(ErrorKind::InvalidBoundary, 16)));
            assert_eq!(store.is_poisoned(), lazy);
        }

        // Poisoned store rejects equal-size overwrite on Exact span.
        let mut bytes = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut bytes);
            Words::initialize(
                &mut store,
                WordsInit {
                    values: &["abcd", "efgh"],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut bytes);
        let mut edit = AccountEdit::load_trusted::<Words>(&mut store, Words::DISCRIMINATOR)
            .unwrap()
            .field(0)
            .index(0);
        edit.set_exact_span(Span { start: 20, end: 24 });
        edit.store.set_poisoned(true);
        assert_eq!(edit.try_string(b"wxyz"), Err(ErrorKind::Poisoned.into()));
    }

    #[test]
    fn pf1_map_lookup_parity_across_key_widths_and_errors() {
        // 32-byte keys with 31-byte common prefix (common31).
        let mut k_a = [0x55u8; 32];
        let mut k_b = [0x55u8; 32];
        let mut k_c = [0x55u8; 32];
        let mut k_missing = [0x55u8; 32];
        k_a[31] = 1;
        k_b[31] = 5;
        k_c[31] = 9;
        k_missing[31] = 4;
        let a = Address::new_from_array(k_a);
        let b = Address::new_from_array(k_b);
        let c = Address::new_from_array(k_c);
        let missing = Address::new_from_array(k_missing);

        let mut fbytes = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut fbytes);
            FixedMap::initialize(
                &mut store,
                FixedMapInit {
                    entries: &[(a, 10), (b, 20), (c, 30)],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let fmap = FixedMap::load_trusted(&fbytes).unwrap();
        assert_eq!(fmap.entries().try_get(&a), Ok(Some(10)));
        assert_eq!(fmap.entries().try_get(&b), Ok(Some(20)));
        assert_eq!(fmap.entries().try_get(&c), Ok(Some(30)));
        assert_eq!(fmap.entries().try_get(&missing), Ok(None));

        // Indexed Map<Address, Str> with common31 keys + corrupt boundary offset checks.
        let mut tbytes = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut tbytes);
            TextMap::initialize(
                &mut store,
                TextMapInit {
                    entries: &[(a, "first"), (b, "second"), (c, "third")],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let tmap = TextMap::load_trusted(&tbytes).unwrap();
        assert_eq!(tmap.entries().try_get(&a), Ok(Some("first")));
        assert_eq!(tmap.entries().try_get(&b), Ok(Some("second")));
        assert_eq!(tmap.entries().try_get(&c), Ok(Some("third")));
        assert_eq!(tmap.entries().try_get(&missing), Ok(None));

        // Corrupt entry 0's end word (at account offset 12 + 4 + 32 = 48) -> lookup(b) must fault at 48.
        let used = tmap.used_len() as usize;
        let mut corrupt_prev = tbytes;
        corrupt_prev[48..52].copy_from_slice(&999u32.to_le_bytes());
        let view = View::new(
            &corrupt_prev[12..used],
            *<Map<Address, Str> as Schema>::LAYOUT,
            12,
        )
        .unwrap();
        let cmap = view.read::<Map<Address, Str>>().unwrap();
        assert_eq!(
            cmap.try_get(&b),
            Err(Error::new(ErrorKind::InvalidBoundary, 48))
        );

        // Corrupt terminal entry 2's end word (at account offset 12 + 4 + 2*36 + 32 = 120) -> fault at 120.
        let mut corrupt_term = tbytes;
        corrupt_term[120..124].copy_from_slice(&12u32.to_le_bytes());
        let view2 = View::new(
            &corrupt_term[12..used],
            *<Map<Address, Str> as Schema>::LAYOUT,
            12,
        )
        .unwrap();
        let cmap2 = view2.read::<Map<Address, Str>>().unwrap();
        assert_eq!(
            cmap2.try_get(&c),
            Err(Error::new(ErrorKind::InvalidBoundary, 120))
        );

        // Restricted bool key rejects invalid stored byte 2 with exact offset.
        let bad_bool_map = [1u8, 0, 0, 0, 2, 7, 0, 0, 0, 0, 0, 0, 0];
        let view = View::new(&bad_bool_map, *<Map<bool, u64> as Schema>::LAYOUT, 20).unwrap();
        let bmap = view.read::<Map<bool, u64>>().unwrap();
        assert_eq!(
            bmap.try_get(&true),
            Err(Error::new(ErrorKind::InvalidBool, 24))
        );

        // Foreign key-width layout still reports exact InvalidBoundary via slow fallback.
        let u16_map = [1u8, 0, 0, 0, 0, 1, 42, 0, 0, 0, 0, 0, 0, 0];
        let view = View::new(&u16_map, *<Map<u16, u64> as Schema>::LAYOUT, 12).unwrap();
        let wrong = view.read::<Map<u8, u64>>().unwrap();
        assert_eq!(
            wrong.try_get(&1),
            Err(Error::new(ErrorKind::InvalidBoundary, 17))
        );
    }

    #[test]
    fn pf9_borrowed_map_entry_preserves_semantics() {
        let k1 = Address::new_from_array([1u8; 32]);
        let k2 = Address::new_from_array([2u8; 32]);
        let mut bytes = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut bytes);
            TextMap::initialize(
                &mut store,
                TextMapInit {
                    entries: &[(k1, "one")],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }
        let mut store = SliceStore::new(&mut bytes);
        let mut root = TextMap::load_mut(&mut store).unwrap();
        let mut map = root.entries_mut();
        map.entry(k1)
            .unwrap()
            .and_modify(|s| s.push_str("!"))
            .unwrap()
            .or_insert("unused")
            .unwrap();
        map.entry(k2).unwrap().or_insert("two").unwrap();
        assert_eq!(map.get(&k1), Some("one!"));
        assert_eq!(map.get(&k2), Some("two"));
        root.validate().unwrap();
        root.commit().unwrap();
    }

    #[test]
    fn bitfield_flags_preserve_root_and_revoke_ingress() {
        #[crate::schema(account)]
        struct FixedPair {
            a: u32,
            b: u64,
        }
        let mut bytes = [0u8; 64];
        {
            let mut store = SliceStore::new(&mut bytes);
            FixedPair::initialize(&mut store, FixedPairInit { a: 7, b: 9 })
                .unwrap()
                .commit()
                .unwrap();
        }
        let mut store = SliceStore::new(&mut bytes);
        let mut edit =
            AccountEdit::load::<FixedPair>(&mut store, FixedPair::DISCRIMINATOR).unwrap();
        assert!(edit.is_root());
        assert!(edit.has_ingress());

        // clear_exact must switch OffsetKind::Exact -> Unknown while preserving FLAG_ROOT and FLAG_INGRESS.
        edit.set_fixed_offset(Offset::Exact(12));
        edit.clear_exact();
        assert!(edit.is_root(), "clear_exact must preserve FLAG_ROOT");
        assert!(edit.has_ingress(), "clear_exact must preserve FLAG_INGRESS");
        assert!(matches!(edit.fixed_offset(), Offset::Unknown));

        // take_offset_for_reborrow must switch Exact -> Unknown while preserving FLAG_ROOT and FLAG_INGRESS.
        edit.set_fixed_offset(Offset::Exact(16));
        let (kind, value) = edit.take_offset_for_reborrow();
        assert!(matches!(kind, OffsetKind::Exact));
        assert_eq!(value, 16);
        assert!(
            edit.is_root(),
            "take_offset_for_reborrow must preserve FLAG_ROOT"
        );
        assert!(
            edit.has_ingress(),
            "take_offset_for_reborrow must preserve FLAG_INGRESS"
        );
        assert!(matches!(edit.fixed_offset(), Offset::Unknown));

        // borrow_fixed_bytes_mut on fixed offset must revoke FLAG_INGRESS while preserving FLAG_ROOT.
        let sub = AccountEdit::load::<FixedPair>(&mut store, FixedPair::DISCRIMINATOR).unwrap();
        assert!(sub.has_ingress());
        let mut field_a = sub.field(0);
        assert!(field_a.has_ingress());
        let raw = field_a.borrow_fixed_bytes_mut(4).unwrap();
        raw.copy_from_slice(&42u32.to_le_bytes());
        assert!(
            !field_a.has_ingress(),
            "borrow_fixed_bytes_mut must revoke FLAG_INGRESS"
        );

        // with_destination (via set_fixed) must revoke FLAG_INGRESS.
        let sub2 = AccountEdit::load::<FixedPair>(&mut store, FixedPair::DISCRIMINATOR).unwrap();
        let mut field_b = sub2.field(1);
        assert!(field_b.has_ingress());
        field_b.set_fixed(&99u64).unwrap().unwrap();
        assert!(
            !field_b.has_ingress(),
            "with_destination must revoke FLAG_INGRESS"
        );
    }

    #[test]
    fn bug1_extend_sorted_post_resize_short_buffer_and_corrupt_header_reject_without_panic() {
        use crate::{Map, WriteStorage as _};
        #[crate::schema(account)]
        struct TailMapU64 {
            entries: Map<u64, u64>,
        }
        struct FaultingResizeStore {
            bytes: std::vec::Vec<u8>,
            poisoned: bool,
            closed: bool,
            corrupt_count_on_resize: bool,
        }
        impl crate::storage::private::Sealed for FaultingResizeStore {}
        impl crate::ReadStorage for FaultingResizeStore {
            fn is_closed(&self) -> bool {
                self.closed
            }
            fn bytes(&self) -> &[u8] {
                &self.bytes
            }
        }
        impl crate::WriteStorage for FaultingResizeStore {
            fn storage_len(&self) -> usize {
                self.bytes.len()
            }
            fn growth_limit(&self) -> usize {
                u32::MAX as usize
            }
            fn check_resize(&self, _new_len: usize) -> Result<()> {
                Ok(())
            }
            fn is_poisoned(&self) -> bool {
                self.poisoned
            }
            fn __backend(&mut self, _: crate::storage::Writer) -> &mut dyn crate::storage::Backend {
                self
            }
        }
        impl crate::storage::private::Write for FaultingResizeStore {
            fn check_initialize_resize(&self, _needed: usize) -> Result<()> {
                Ok(())
            }
            fn read_open(&self, allow_poison: bool) -> Result<&[u8]> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned && !allow_poison {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(&self.bytes)
            }
            fn exact_access(&mut self) -> crate::storage::private::FixedAccess<'_> {
                crate::storage::private::FixedAccess {
                    bytes: &mut self.bytes,
                    poisoned: &mut self.poisoned,
                }
            }
            fn fixed_access(&mut self) -> Result<crate::storage::private::FixedAccess<'_>> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(crate::storage::private::FixedAccess {
                    bytes: &mut self.bytes,
                    poisoned: &mut self.poisoned,
                })
            }
            fn edit_access(&mut self) -> crate::storage::private::EditAccess<'_> {
                crate::storage::private::EditAccess {
                    limit: u32::MAX as usize,
                    hard_limit: u32::MAX as usize,
                    limit_error: ErrorKind::Capacity,
                    #[cfg(feature = "pinocchio")]
                    preflight: crate::storage::private::Preflight::default(),
                    bytes: &mut self.bytes,
                    poisoned: &mut self.poisoned,
                }
            }
            fn edit_access_open(&mut self) -> Result<crate::storage::private::EditAccess<'_>> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(self.edit_access())
            }
        }
        impl crate::storage::Backend for FaultingResizeStore {
            fn bytes_mut(&mut self) -> &mut [u8] {
                &mut self.bytes
            }
            fn resize(&mut self, new_len: usize) -> Result<()> {
                if self.corrupt_count_on_resize {
                    if new_len > self.bytes.len() {
                        self.bytes.resize(new_len, 0);
                    }
                    self.bytes[12..16].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
                    Ok(())
                } else {
                    Ok(())
                }
            }
            fn set_poisoned(&mut self, value: bool) {
                self.poisoned = value;
            }
            fn commit(&mut self, used: u32) -> Result<crate::CommitInfo> {
                self.closed = true;
                Ok(crate::CommitInfo {
                    used_len: used,
                    storage_len: self.bytes.len() as u32,
                    topped_up: 0,
                    refunded: 0,
                    shrink_error: None,
                })
            }
        }

        let init_pairs: std::vec::Vec<(u64, u64)> = (0..80u64).map(|i| (i * 10, i)).collect();
        let exact_len = 12 + 4 + 80 * 16;
        let mut exact = std::vec![0u8; exact_len];
        {
            let mut store = SliceStore::new(&mut exact);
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
        for (lazy, corrupt_hdr) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut store = FaultingResizeStore {
                bytes: exact.clone(),
                poisoned: false,
                closed: false,
                corrupt_count_on_resize: corrupt_hdr,
            };
            let mut acc = if lazy {
                TailMapU64::load_trusted_mut(&mut store).unwrap()
            } else {
                TailMapU64::load_mut(&mut store).unwrap()
            };
            assert!(
                matches!(
                    acc.entries_mut().extend_sorted(&[(9999, 1)]),
                    Err(Error::Fault {
                        kind: ErrorKind::InvalidPlan,
                        ..
                    })
                ),
                "lazy={lazy}, corrupt_hdr={corrupt_hdr} must return InvalidPlan without panicking"
            );
            if corrupt_hdr {
                assert!(store.is_poisoned());
            }
        }
    }

    #[test]
    fn bug2_checked_mode_tail_list_fast_paths_enforce_ingress_guard() {
        use crate::List;
        #[crate::schema(account)]
        struct SiblingBoolAndTailList {
            flag: bool,
            items: List<u64>,
        }

        let mut base = [0u8; 256];
        {
            let mut store = SliceStore::new(&mut base);
            SiblingBoolAndTailList::initialize(
                &mut store,
                SiblingBoolAndTailListInit {
                    flag: true,
                    items: &[10, 20, 30, 40],
                },
            )
            .unwrap()
            .commit()
            .unwrap();
        }

        // In strict checked mode (`!lazy`) with `FLAG_INGRESS` cleared (`!has_ingress()`),
        // ALL 8 `try_fixed_tail_list_*` fast paths MUST bail out (`Ok(false)` / `Ok(None)`)
        // without mutating storage!
        let mut buf = base;
        let mut store = SliceStore::new(&mut buf);
        fn mk_edit<'a>(store: &'a mut SliceStore<'_>) -> AccountEdit<'a> {
            let edit = AccountEdit::new::<SiblingBoolAndTailList>(
                store,
                SiblingBoolAndTailList::DISCRIMINATOR,
                false,
            );
            assert!(!edit.lazy && !edit.has_ingress());
            edit.field(1)
        }

        assert!(!mk_edit(&mut store)
            .try_fixed_tail_list_push::<u64>(&50)
            .unwrap());
        assert!(!mk_edit(&mut store)
            .try_fixed_tail_list_bulk_insert::<u64>(None, &[50, 60])
            .unwrap());
        assert!(mk_edit(&mut store)
            .try_fixed_tail_list_swap_remove::<u64>(1)
            .unwrap()
            .is_none());
        let mut pop_cb = Some(|_: Option<View<'_>>| Ok(()));
        assert!(mk_edit(&mut store)
            .try_fixed_tail_list_pop(8, &mut pop_cb)
            .unwrap()
            .is_none());
        assert!(!mk_edit(&mut store)
            .try_fixed_tail_list_replace::<u64>(1, 8, &99)
            .unwrap());
        assert!(!mk_edit(&mut store)
            .try_fixed_tail_list_insert::<u64>(1, 8, &15)
            .unwrap());
        assert!(!mk_edit(&mut store)
            .try_fixed_tail_list_truncate(2, 8)
            .unwrap());
        assert!(!mk_edit(&mut store)
            .try_fixed_tail_list_remove_range(1, 3, 8)
            .unwrap());
        assert_eq!(buf, base, "bailed-out fast paths must not mutate bytes");

        // Conversely, when strict `load` has `FLAG_INGRESS` set, the first fast-path call
        // succeeds and revokes `FLAG_INGRESS` so a second call bails out!
        let mut store2 = SliceStore::new(&mut buf);
        let mut list_edit = AccountEdit::load::<SiblingBoolAndTailList>(
            &mut store2,
            SiblingBoolAndTailList::DISCRIMINATOR,
        )
        .unwrap()
        .field(1);
        assert!(list_edit.has_ingress());
        assert!(list_edit.try_fixed_tail_list_push::<u64>(&50).unwrap());
        assert!(!list_edit.has_ingress());
        assert!(!list_edit.try_fixed_tail_list_push::<u64>(&60).unwrap());
    }

    #[test]
    #[cfg(not(feature = "verify-on-load"))]
    fn apply_detached_list_short_resize_returns_invalid_plan_without_panic() {
        use crate::{List, Map, Str, WriteStorage as _};

        #[crate::schema(account)]
        struct VarListAcc {
            items: List<Str>,
        }

        #[crate::schema(account)]
        struct VarMapAcc {
            m: Map<u16, Str>,
        }

        struct ShortResizeStore {
            bytes: std::vec::Vec<u8>,
            poisoned: bool,
            closed: bool,
        }
        impl crate::storage::private::Sealed for ShortResizeStore {}
        impl crate::ReadStorage for ShortResizeStore {
            fn is_closed(&self) -> bool {
                self.closed
            }
            fn bytes(&self) -> &[u8] {
                &self.bytes
            }
        }
        impl crate::WriteStorage for ShortResizeStore {
            fn storage_len(&self) -> usize {
                self.bytes.len()
            }
            fn growth_limit(&self) -> usize {
                u32::MAX as usize
            }
            fn check_resize(&self, _new_len: usize) -> Result<()> {
                Ok(())
            }
            fn is_poisoned(&self) -> bool {
                self.poisoned
            }
            fn __backend(&mut self, _: crate::storage::Writer) -> &mut dyn crate::storage::Backend {
                self
            }
        }
        impl crate::storage::private::Write for ShortResizeStore {
            fn check_initialize_resize(&self, _needed: usize) -> Result<()> {
                Ok(())
            }
            fn read_open(&self, allow_poison: bool) -> Result<&[u8]> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned && !allow_poison {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(&self.bytes)
            }
            fn exact_access(&mut self) -> crate::storage::private::FixedAccess<'_> {
                crate::storage::private::FixedAccess {
                    bytes: &mut self.bytes,
                    poisoned: &mut self.poisoned,
                }
            }
            fn fixed_access(&mut self) -> Result<crate::storage::private::FixedAccess<'_>> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(crate::storage::private::FixedAccess {
                    bytes: &mut self.bytes,
                    poisoned: &mut self.poisoned,
                })
            }
            fn edit_access(&mut self) -> crate::storage::private::EditAccess<'_> {
                crate::storage::private::EditAccess {
                    limit: u32::MAX as usize,
                    hard_limit: u32::MAX as usize,
                    limit_error: ErrorKind::Capacity,
                    #[cfg(feature = "pinocchio")]
                    preflight: crate::storage::private::Preflight::default(),
                    bytes: &mut self.bytes,
                    poisoned: &mut self.poisoned,
                }
            }
            fn edit_access_open(&mut self) -> Result<crate::storage::private::EditAccess<'_>> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(self.edit_access())
            }
        }
        impl crate::storage::Backend for ShortResizeStore {
            fn bytes_mut(&mut self) -> &mut [u8] {
                &mut self.bytes
            }
            fn resize(&mut self, _new_len: usize) -> Result<()> {
                // Deliberately return Ok(()) without growing self.bytes!
                Ok(())
            }
            fn set_poisoned(&mut self, value: bool) {
                self.poisoned = value;
            }
            fn commit(&mut self, used: u32) -> Result<crate::CommitInfo> {
                self.closed = true;
                Ok(crate::CommitInfo {
                    used_len: used,
                    storage_len: self.bytes.len() as u32,
                    topped_up: 0,
                    refunded: 0,
                    shrink_error: None,
                })
            }
        }

        // 1. Checked detached list path (`List<Str>` in lazy mode)
        let mut list_buf = std::vec![0u8; 64];
        let list_used = {
            let mut store = SliceStore::new(&mut list_buf);
            VarListAcc::initialize(&mut store, VarListAccInit { items: &["a"] })
                .unwrap()
                .commit()
                .unwrap()
                .used_len as usize
        };
        list_buf.truncate(list_used);
        let list_snap = list_buf.clone();
        let mut store = ShortResizeStore {
            bytes: list_buf,
            poisoned: false,
            closed: false,
        };
        let mut acc = VarListAcc::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            acc.items_mut().push("longer-element"),
            Err(ErrorKind::InvalidPlan.into())
        );
        assert!(!store.is_poisoned());
        assert_eq!(store.bytes, list_snap);

        // 2. Checked detached map path (`Map<u16, Str>` in lazy mode)
        let mut map_buf = std::vec![0u8; 64];
        let map_used = {
            let mut store = SliceStore::new(&mut map_buf);
            VarMapAcc::initialize(&mut store, VarMapAccInit { m: &[(1, "a")] })
                .unwrap()
                .commit()
                .unwrap()
                .used_len as usize
        };
        map_buf.truncate(map_used);
        let map_snap = map_buf.clone();
        let mut store2 = ShortResizeStore {
            bytes: map_buf.clone(),
            poisoned: false,
            closed: false,
        };
        let mut acc2 = VarMapAcc::load_trusted_mut(&mut store2).unwrap();
        assert_eq!(
            acc2.m_mut().insert(2, "longer-value"),
            Err(ErrorKind::InvalidPlan.into())
        );
        assert!(!store2.is_poisoned());
        assert_eq!(store2.bytes, map_snap);

        // 3. `initialize_encoding` post-resize length guard (before setting poison)
        let init_snap = std::vec![0u8; 8];
        let mut store3 = ShortResizeStore {
            bytes: init_snap.clone(),
            poisoned: false,
            closed: false,
        };
        assert_eq!(
            VarMapAcc::initialize(&mut store3, VarMapAccInit { m: &[(1, "hello")] }).map(|_| ()),
            Err(ErrorKind::InvalidPlan.into())
        );
        assert!(!store3.is_poisoned());
        assert_eq!(store3.bytes, init_snap);

        // 4. `grow_to` post-resize length guard (via `MapMut::extend_sorted` fallback)
        let mut store4 = ShortResizeStore {
            bytes: map_buf.clone(),
            poisoned: false,
            closed: false,
        };
        let mut acc4 = VarMapAcc::load_trusted_mut(&mut store4).unwrap();
        assert_eq!(
            acc4.m_mut().extend_sorted(&[(2, "longer-value")]),
            Err(ErrorKind::InvalidPlan.into())
        );
        assert!(!store4.is_poisoned());
        assert_eq!(store4.bytes, map_snap);

        let mut store5 = ShortResizeStore {
            bytes: map_buf,
            poisoned: false,
            closed: false,
        };
        let mut acc5 = VarMapAcc::load_trusted_mut(&mut store5).unwrap();
        assert_eq!(
            acc5.m_mut()
                .extend_sorted(&[(2, "longer-value"), (3, "more")]),
            Err(ErrorKind::InvalidPlan.into())
        );
        assert!(!store5.is_poisoned());
        assert_eq!(store5.bytes, map_snap);
    }

    #[test]
    #[cfg(not(feature = "verify-on-load"))]
    fn detached_resize_closing_store_returns_error_without_calling_edit_access() {
        use crate::{List, Map, ReadStorage, Str, WriteStorage as _};

        #[crate::schema(account)]
        struct VarListAcc {
            items: List<Str>,
        }

        #[crate::schema(account)]
        struct TaggedListAcc {
            items: List<Option<Str>>,
        }

        #[crate::schema(account)]
        struct NonTailFixedAcc {
            nums: List<u64>,
            m: Map<u16, u64>,
            tail: Str,
        }

        struct CloseOnResizeStore {
            bytes: std::vec::Vec<u8>,
            poisoned: bool,
            closed: bool,
        }
        impl crate::storage::private::Sealed for CloseOnResizeStore {}
        impl ReadStorage for CloseOnResizeStore {
            fn is_closed(&self) -> bool {
                self.closed
            }
            fn bytes(&self) -> &[u8] {
                assert!(!self.closed, "bytes() called on closed store");
                &self.bytes
            }
        }
        impl crate::WriteStorage for CloseOnResizeStore {
            fn storage_len(&self) -> usize {
                self.bytes.len()
            }
            fn growth_limit(&self) -> usize {
                u32::MAX as usize
            }
            fn check_resize(&self, _new_len: usize) -> Result<()> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(())
            }
            fn is_poisoned(&self) -> bool {
                self.poisoned
            }
            fn __backend(&mut self, _: crate::storage::Writer) -> &mut dyn crate::storage::Backend {
                self
            }
        }
        impl crate::storage::private::Write for CloseOnResizeStore {
            fn check_initialize_resize(&self, new_len: usize) -> Result<()> {
                crate::WriteStorage::check_resize(self, new_len)
            }
            fn fixed_access(&mut self) -> Result<crate::storage::private::FixedAccess<'_>> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(crate::storage::private::FixedAccess {
                    bytes: &mut self.bytes,
                    poisoned: &mut self.poisoned,
                })
            }
            fn edit_access(&mut self) -> crate::storage::private::EditAccess<'_> {
                assert!(!self.closed, "edit_access() called on closed store");
                crate::storage::private::EditAccess {
                    limit: u32::MAX as usize,
                    hard_limit: u32::MAX as usize,
                    limit_error: ErrorKind::Capacity,
                    #[cfg(feature = "pinocchio")]
                    preflight: crate::storage::private::Preflight::default(),
                    bytes: &mut self.bytes,
                    poisoned: &mut self.poisoned,
                }
            }
            fn edit_access_open(&mut self) -> Result<crate::storage::private::EditAccess<'_>> {
                if self.closed {
                    return Err(ErrorKind::Closed.into());
                }
                if self.poisoned {
                    return Err(ErrorKind::Poisoned.into());
                }
                Ok(self.edit_access())
            }
        }
        impl crate::storage::Backend for CloseOnResizeStore {
            fn bytes_mut(&mut self) -> &mut [u8] {
                assert!(!self.closed, "bytes_mut() called on closed store");
                &mut self.bytes
            }
            fn resize(&mut self, _new_len: usize) -> Result<()> {
                // Simulate Pinocchio OnDemand re_lease failure dropping guard & poisoning.
                self.closed = true;
                self.poisoned = true;
                Err(ErrorKind::BorrowConflict.into())
            }
            fn set_poisoned(&mut self, value: bool) {
                self.poisoned = value;
            }
            fn commit(&mut self, used: u32) -> Result<crate::CommitInfo> {
                self.closed = true;
                Ok(crate::CommitInfo {
                    used_len: used,
                    storage_len: self.bytes.len() as u32,
                    topped_up: 0,
                    refunded: 0,
                    shrink_error: None,
                })
            }
        }

        // Exact-sized List<Str> buffer
        let mut list_buf = std::vec![0u8; 64];
        let list_used = {
            let mut store = SliceStore::new(&mut list_buf);
            VarListAcc::initialize(&mut store, VarListAccInit { items: &["a"] })
                .unwrap()
                .commit()
                .unwrap()
                .used_len as usize
        };
        list_buf.truncate(list_used);

        // 1. `apply_detached_list` (List<Str>::push)
        let mut store = CloseOnResizeStore {
            bytes: list_buf.clone(),
            poisoned: false,
            closed: false,
        };
        let mut acc = VarListAcc::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            acc.items_mut().push("longer-element"),
            Err(ErrorKind::BorrowConflict.into())
        );
        assert!(store.is_closed());
        assert!(store.is_poisoned());

        // 2. `bulk_replace_with` (List<Str>::extend_from_slice)
        let mut store = CloseOnResizeStore {
            bytes: list_buf.clone(),
            poisoned: false,
            closed: false,
        };
        let mut acc = VarListAcc::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            acc.items_mut().extend_from_slice(&["longer-1", "longer-2"]),
            Err(ErrorKind::BorrowConflict.into())
        );
        assert!(store.is_closed());
        assert!(store.is_poisoned());

        // 3. `apply_detached_subtree` (List<Str>::at_mut(0).set(...))
        let mut store = CloseOnResizeStore {
            bytes: list_buf,
            poisoned: false,
            closed: false,
        };
        let mut acc = VarListAcc::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            acc.items_mut().at_mut(0).unwrap().set("longer-element"),
            Err(ErrorKind::BorrowConflict.into())
        );
        assert!(store.is_closed());
        assert!(store.is_poisoned());

        // 4. `grow_tagged` (List<Option<Str>>::at_mut(0).set(Some(...)))
        let mut tagged_buf = std::vec![0u8; 64];
        let tagged_used = {
            let mut store = SliceStore::new(&mut tagged_buf);
            TaggedListAcc::initialize(
                &mut store,
                TaggedListAccInit {
                    items: &[Some("a")],
                },
            )
            .unwrap()
            .commit()
            .unwrap()
            .used_len as usize
        };
        tagged_buf.truncate(tagged_used);
        let mut store = CloseOnResizeStore {
            bytes: tagged_buf,
            poisoned: false,
            closed: false,
        };
        let mut acc = TaggedListAcc::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            acc.items_mut()
                .at_mut(0)
                .unwrap()
                .set(Some("longer-element")),
            Err(ErrorKind::BorrowConflict.into())
        );
        assert!(store.is_closed());
        assert!(store.is_poisoned());

        // 5. `apply_detached_entries` (non-tail fixed List<u64> push and Map<u16, u64> insert)
        let mut nt_buf = std::vec![0u8; 128];
        let nt_used = {
            let mut store = SliceStore::new(&mut nt_buf);
            NonTailFixedAcc::initialize(
                &mut store,
                NonTailFixedAccInit {
                    nums: &[1],
                    m: &[(1, 10)],
                    tail: "t",
                },
            )
            .unwrap()
            .commit()
            .unwrap()
            .used_len as usize
        };
        nt_buf.truncate(nt_used);
        let mut store = CloseOnResizeStore {
            bytes: nt_buf.clone(),
            poisoned: false,
            closed: false,
        };
        let mut acc = NonTailFixedAcc::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            acc.nums_mut().push(99),
            Err(ErrorKind::BorrowConflict.into())
        );
        assert!(store.is_closed());
        assert!(store.is_poisoned());

        let mut store = CloseOnResizeStore {
            bytes: nt_buf,
            poisoned: false,
            closed: false,
        };
        let mut acc = NonTailFixedAcc::load_trusted_mut(&mut store).unwrap();
        assert_eq!(
            acc.m_mut().insert(2, 99),
            Err(ErrorKind::BorrowConflict.into())
        );
        assert!(store.is_closed());
        assert!(store.is_poisoned());
    }

    #[test]
    fn try_fixed_map_preserves_flag_ingress_on_ok_false() {
        use super::super::AccountEdit;
        use crate::{Map, Str};

        #[crate::schema(account)]
        struct TailEntries {
            value: Map<u16, u64>,
        }

        #[crate::schema(account)]
        struct NonTailEntries {
            value: Map<u16, u64>,
            tail: Str,
        }

        // 1. Existing key on a fixed tail map returns Ok(false) and preserves FLAG_INGRESS.
        let mut bytes = [0u8; 64];
        let mut store = SliceStore::new(&mut bytes);
        TailEntries::initialize(&mut store, TailEntriesInit { value: &[(1, 10)] }).unwrap();
        let mut map = AccountEdit::load::<TailEntries>(&mut store, TailEntries::DISCRIMINATOR)
            .unwrap()
            .field(0);
        assert!(map.has_ingress());
        assert_eq!(
            map.try_fixed_map::<u16, u64>(&1u16.to_be_bytes(), &20),
            Ok(false)
        );
        assert!(
            map.has_ingress(),
            "try_fixed_map returning Ok(false) for existing key must preserve FLAG_INGRESS"
        );
        // Inserting a new key succeeds (Ok(true)) and clears FLAG_INGRESS.
        assert_eq!(
            map.try_fixed_map::<u16, u64>(&2u16.to_be_bytes(), &30),
            Ok(true)
        );
        assert!(
            !map.has_ingress(),
            "try_fixed_map returning Ok(true) after mutation must clear FLAG_INGRESS"
        );

        // 2. Non-tail fixed map returns Ok(false) and preserves FLAG_INGRESS.
        let mut bytes = [0u8; 64];
        let mut store = SliceStore::new(&mut bytes);
        NonTailEntries::initialize(
            &mut store,
            NonTailEntriesInit {
                value: &[(1, 10)],
                tail: "x",
            },
        )
        .unwrap();
        let mut map =
            AccountEdit::load::<NonTailEntries>(&mut store, NonTailEntries::DISCRIMINATOR)
                .unwrap()
                .field(0);
        assert!(map.has_ingress());
        assert_eq!(
            map.try_fixed_map::<u16, u64>(&2u16.to_be_bytes(), &20),
            Ok(false)
        );
        assert!(
            map.has_ingress(),
            "try_fixed_map returning Ok(false) on non-tail map must preserve FLAG_INGRESS"
        );
    }

    #[test]
    #[cfg(not(feature = "verify-on-load"))]
    fn map_extend_sorted_corrupt_envelope_poisons_lazy_store() {
        use crate::{Map, Str, WriteStorage as _};

        #[crate::schema(account)]
        struct VarMapAcc {
            m: Map<u16, Str>,
        }

        let mut base = [0u8; 128];
        {
            let mut store = SliceStore::new(&mut base);
            VarMapAcc::initialize(&mut store, VarMapAccInit { m: &[(1, "a")] })
                .unwrap()
                .commit()
                .unwrap();
        }
        // Corrupt discriminator in the 12-byte envelope so `used_len()` fails.
        base[0] ^= 0xFF;

        for batch in [&[][..], &[(2u16, "b")][..]] {
            let mut buf = base;
            let snap = buf;
            let mut store = SliceStore::new(&mut buf);
            let edit = crate::Edit::from_account(AccountEdit::new::<VarMapAcc>(
                &mut store,
                VarMapAcc::DISCRIMINATOR,
                true,
            ));
            let mut acc =
                <VarMapAcc as crate::Schema>::project(crate::projection::Projection::new(edit));
            assert!(matches!(
                acc.m_mut().extend_sorted(batch),
                Err(Error::Fault {
                    kind: ErrorKind::Discriminator,
                    ..
                })
            ));
            assert!(
                store.is_poisoned(),
                "corrupt envelope in extend_sorted(len={}) must poison lazy store",
                batch.len()
            );
            assert_eq!(buf, snap);
        }
    }
}
