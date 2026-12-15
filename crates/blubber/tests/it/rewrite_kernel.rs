//! Run the byte kernel's independent rewrite controls under both Miri models.
#[path = "../../../blubber-core/tests/support/rewrite.rs"]
mod cases;

#[cfg(feature = "derive")]
#[path = "../support/fixed_fill.rs"]
mod fixed_fill;

use blubber::raw::Backend;
use blubber::WriteStorage as _;
use blubber::{ReadStorage, SliceStore};
use blubber_core::raw::{InlinePath, RewritePlan};
use blubber_core::{ErrorKind, Layout, VariableField};

#[cfg(feature = "derive")]
#[blubber::schema]
struct CheckedTail {
    values: blubber::List<blubber::Str>,
}

#[cfg(feature = "derive")]
#[blubber::schema]
struct CheckedTailMap {
    marker: u16,
    values: blubber::Map<u8, blubber::Str>,
}

#[cfg(all(feature = "derive", feature = "alloc"))]
mod old_strings {
    use super::*;
    use blubber::Error;

    #[blubber::schema(account)]
    struct OldStrings {
        marker: u16,
        values: blubber::Map<u8, blubber::Str>,
    }

    fn initialized(bytes: &mut [u8], values: &[(u8, &str)]) -> usize {
        let used = OldStrings::initialize(
            &mut SliceStore::new(bytes),
            OldStringsInit { marker: 9, values },
        )
        .unwrap()
        .commit()
        .unwrap()
        .used_len as usize;
        bytes[used..].fill(0xa5);
        used
    }

    fn write_staged(output: &mut [u8], value: &[u8]) -> blubber::Result<usize> {
        output
            .get_mut(..value.len())
            .ok_or(ErrorKind::Capacity)?
            .copy_from_slice(value);
        Ok(value.len())
    }

    // docs:start map-transform
    #[test]
    fn doc_map_transform_and_short_output() -> blubber::Result<()> {
        let mut bytes = [0; 64];
        initialized(&mut bytes, &[(1, "aa"), (3, "bb")]);
        let before = bytes;
        let mut store = SliceStore::new(&mut bytes);
        let mut root = OldStrings::load_checked_mut(&mut store)?;
        let upper = |old: &str, output: &mut [u8]| {
            let output = output.get_mut(..old.len()).ok_or(ErrorKind::Capacity)?;
            output.copy_from_slice(old.as_bytes());
            output.make_ascii_uppercase();
            Ok(output.len())
        };
        let short = root.values_mut().rewrite_values_with(3, upper);
        assert_eq!(short, Err(ErrorKind::Capacity.into()));
        root.commit()?;
        assert_eq!(bytes, before);

        let mut store = SliceStore::new(&mut bytes);
        let mut root = OldStrings::load_checked_mut(&mut store)?;
        root.values_mut().rewrite_values_with(4, upper)?;
        root.commit()?;
        let root = OldStrings::load(&bytes)?;
        assert_eq!(
            root.values().iter().collect::<Vec<_>>(),
            [(1, "AA"), (3, "BB")]
        );
        Ok(())
    }
    // docs:end map-transform

    #[test]
    fn rewrite_batches_variable_utf8_and_keeps_keys_and_prefix() {
        let mut bytes = [0; 64];
        initialized(&mut bytes, &[(1, "a"), (2, "b"), (3, "ñ"), (7, "")]);
        let mut store = SliceStore::new(&mut bytes);
        let mut root = OldStrings::load_checked_mut(&mut store).unwrap();
        let mut visited = Vec::new();
        root.values_mut()
            .rewrite_values_with(8, |value, output| {
                visited.push(value.to_owned());
                let replacement = match value {
                    "a" => "é",
                    "b" => "ø",
                    "ñ" => "ñé",
                    _ => "",
                };
                write_staged(output, replacement.as_bytes())
            })
            .unwrap();
        assert_eq!(visited, ["a", "b", "ñ", ""]);
        root.commit().unwrap();
        let root = OldStrings::load(&bytes).unwrap();
        assert_eq!(root.marker(), 9);
        assert_eq!(
            root.values().iter().collect::<Vec<_>>(),
            [(1, "é"), (2, "ø"), (3, "ñé"), (7, "")]
        );
    }

    #[test]
    fn staged_replacement_errors_keep_bytes_and_allow_commit() {
        let mut bytes = [0; 64];
        let used = initialized(&mut bytes, &[(1, "a"), (2, "b")]);
        let before = bytes;
        let mut store = SliceStore::new(&mut bytes);
        let mut root = OldStrings::load_checked_mut(&mut store).unwrap();
        // The aggregate is valid UTF-8 but the boundary between values is not.
        let split = root.values_mut().rewrite_values_with(2, |old, output| {
            write_staged(output, &[if old == "a" { 0xc3 } else { 0xa9 }])
        });
        assert_eq!(split, Err(Error::new(ErrorKind::InvalidUtf8, 1)));
        let invalid = root
            .values_mut()
            .rewrite_values_with(2, |_, output| write_staged(output, &[0xff]));
        assert_eq!(invalid, Err(Error::new(ErrorKind::InvalidUtf8, 0)));
        let exceeded = root.values_mut().rewrite_values_with(1, |_, _| Ok(2));
        assert_eq!(exceeded, Err(ErrorKind::Capacity.into()));
        let callback_error = Error::new(ErrorKind::InvalidUtf8, 19);
        let error = root.values_mut().rewrite_values_with(12, |old, output| {
            if old == "b" {
                Err(callback_error)
            } else {
                write_staged(output, b"longer")
            }
        });
        assert_eq!(error, Err(callback_error));
        assert_eq!(root.commit().unwrap().used_len as usize, used);
        assert_eq!(bytes, before);
    }

    #[test]
    fn uniform_empty_replacements_keep_every_key() {
        let mut bytes = [0; 64];
        initialized(&mut bytes, &[(1, "a"), (3, "b")]);
        let mut store = SliceStore::new(&mut bytes);
        let mut root = OldStrings::load_checked_mut(&mut store).unwrap();
        let mut expected = ["a", "b"].into_iter();
        root.values_mut()
            .rewrite_values_with(0, |old, _| {
                assert_eq!(expected.next(), Some(old));
                Ok(0)
            })
            .unwrap();
        assert_eq!(expected.next(), None);
        root.commit().unwrap();
        let root = OldStrings::load(&bytes).unwrap();
        assert_eq!(root.values().iter().collect::<Vec<_>>(), [(1, ""), (3, "")]);
    }

    #[test]
    fn empty_rewrite_never_calls_the_transform() {
        let mut bytes = [0; 64];
        let used = initialized(&mut bytes, &[]);
        let before = bytes;
        let mut store = SliceStore::new(&mut bytes);
        let mut root = OldStrings::load_checked_mut(&mut store).unwrap();
        root.values_mut()
            .rewrite_values_with(usize::MAX, |_, _| panic!("empty transform"))
            .unwrap();
        assert_eq!(root.commit().unwrap().used_len as usize, used);
        assert_eq!(bytes, before);
    }

    #[cfg(not(feature = "verify-on-load"))]
    #[test]
    fn old_string_fault_sets_poison_during_staging() {
        let mut bytes = [0; 64];
        let used = initialized(&mut bytes, &[(1, "a"), (2, "b")]);
        bytes[used - 1] = 0xff;
        let before = bytes;
        let mut store = SliceStore::new(&mut bytes);
        let mut root = OldStrings::load_trusted_mut(&mut store).unwrap();
        let result = root
            .values_mut()
            .rewrite_values_with(6, |_, output| write_staged(output, b"new"));
        assert_eq!(
            result,
            Err(Error::new(ErrorKind::InvalidUtf8, used as u32 - 1))
        );
        assert_eq!(root.commit().unwrap_err(), ErrorKind::Poisoned.into());
        assert_eq!(bytes, before);
    }

    #[cfg(not(feature = "verify-on-load"))]
    #[test]
    fn empty_map_still_admits_its_exact_extent() {
        let mut bytes = [0; 64];
        initialized(&mut bytes, &[(1, "a")]);
        bytes[14..18].fill(0);
        let before = bytes;
        let mut store = SliceStore::new(&mut bytes);
        let mut root = OldStrings::load_trusted_mut(&mut store).unwrap();
        let result = root
            .values_mut()
            .rewrite_values_with(0, |_, _| panic!("transform before admission"));
        assert_eq!(result, Err(Error::new(ErrorKind::InvalidBoundary, 18)));
        assert_eq!(root.commit().unwrap_err(), ErrorKind::Poisoned.into());
        assert_eq!(bytes, before);
    }
}

static TEXTS: Layout = Layout::List {
    element: &Layout::Str,
};

static TAIL_ROOT: Layout = Layout::Struct {
    fixed_bytes: 0,
    fixed: &[],
    variable: &[VariableField {
        declaration: 0,
        layout: &TEXTS,
    }],
};

// Exercise the boundary around the byte kernel without adding Q9's typed API.
// All preflight completes before reserve; no account address survives it.
fn run(store: &mut dyn Backend, fault: u8) -> blubber::Result<()> {
    run_selected(store, fault, false)
}

fn run_selected(store: &mut dyn Backend, fault: u8, tail: bool) -> blubber::Result<()> {
    #[cfg(feature = "derive")]
    let tail_layout = Layout::Flat {
        checked: <CheckedTail as blubber::RootSchema>::__layout(),
    };
    #[cfg(not(feature = "derive"))]
    let tail_layout = TAIL_ROOT;
    let (layout, path) = if tail {
        (&tail_layout, InlinePath::root_field(0))
    } else {
        (&TEXTS, InlinePath::new())
    };
    blubber::raw::rewrite_collection(
        store,
        layout,
        &path,
        (*b"rewrite8", 4),
        |view| Ok((RewritePlan::check(view.bytes(), &view.layout(), 2, 6)?, ())),
        |(), stream| {
            for _ in 0..2 {
                if fault == 1 {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
                {
                    stream.prepare_slot(3)?;
                    stream.destination()
                }
                .copy_from_slice(b"new");
                if fault == 2 {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
                assert_ne!(fault, 3, "encoder unwind");
                if fault == 4 {
                    return Ok(());
                }
                stream.advance(if fault == 5 {
                    2
                } else if fault == 6 {
                    4
                } else {
                    3
                })?;
            }
            if fault == 7 {
                Err(ErrorKind::InvalidBoundary.into())
            } else {
                Ok(())
            }
        },
    )
}

fn original(spare: usize) -> Vec<u8> {
    let mut bytes = b"rewrite8".to_vec();
    bytes.extend_from_slice(&22u32.to_le_bytes());
    bytes.extend_from_slice(&[2, 0, 0, 0, 1, 0, 0, 0, b'a', b'b']);
    bytes.resize(bytes.len() + spare, 0xa5);
    bytes
}

#[test]
fn preflight_errors_and_empty_operations_preserve_every_byte_and_poison() {
    let mut bytes = original(4);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    let result = blubber::raw::rewrite_collection(
        &mut store,
        &TEXTS,
        &InlinePath::new(),
        (*b"rewrite8", 4),
        |_| Err::<(RewritePlan, ()), _>(ErrorKind::InvalidBoundary.into()),
        |(), _| panic!("encoder ran before preflight"),
    );
    assert_eq!(result, Err(ErrorKind::InvalidBoundary.into()));
    assert_eq!(store.bytes(), before);
    assert!(!store.is_poisoned());
    let mut empty = b"rewrite8".to_vec();
    empty.extend_from_slice(&16u32.to_le_bytes());
    empty.extend_from_slice(&0u32.to_le_bytes());
    empty.extend_from_slice(&[0xa5; 16]);
    let before = empty.clone();
    let mut store = SliceStore::new(&mut empty);
    blubber::raw::rewrite_collection(
        &mut store,
        &TEXTS,
        &InlinePath::new(),
        (*b"rewrite8", 4),
        |view| Ok((RewritePlan::check(view.bytes(), &view.layout(), 0, 0)?, ())),
        |(), _| panic!("empty encoder ran"),
    )
    .unwrap();
    assert_eq!(store.bytes(), before);
    assert!(!store.is_poisoned());
}

#[test]
#[allow(
    clippy::forget_non_drop,
    reason = "An unfinished raw stream must leave its backend poisoned"
)]
fn forgetting_a_raw_stream_cannot_clear_backend_poison() {
    let mut bytes = original(4);
    let mut store = SliceStore::new(&mut bytes);
    store.set_poisoned(true);
    {
        let resolved = blubber_core::raw::resolve_account_edit(
            store.bytes_mut(),
            *b"rewrite8",
            4,
            &TEXTS,
            &InlinePath::new(),
        )
        .unwrap();
        let plan = RewritePlan::check(&resolved.inspect_resolved()[12..22], &TEXTS, 2, 6).unwrap();
        let mut write = resolved.prepare_subtree(plan.encoded_len()).unwrap();
        let mut stream = plan.begin(write.destination()).unwrap();
        {
            stream.prepare_slot(3).unwrap();
            stream.destination()
        }
        .copy_from_slice(b"new");
        core::mem::forget(stream);
    }
    assert!(store.is_poisoned());
    assert_eq!(store.commit(22), Err(ErrorKind::Poisoned.into()));
}

#[test]
fn reserve_capacity_errors_and_sticky_encoder_damage() {
    for fault in 0..=7 {
        let mut bytes = original(4);
        let mut store = SliceStore::new(&mut bytes);
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut store, fault)));
        if fault == 0 {
            outcome.unwrap().unwrap();
            assert!(!store.is_poisoned());
            assert_eq!(&store.bytes()[8..12], &26u32.to_le_bytes());
            assert_eq!(
                &store.bytes()[16..],
                &[3, 0, 0, 0, b'n', b'e', b'w', b'n', b'e', b'w']
            );
        } else {
            if fault == 3 {
                assert!(outcome.is_err());
            } else {
                assert!(outcome.unwrap().is_err());
            }
            assert!(store.is_poisoned());
            assert_eq!(&store.bytes()[8..12], &22u32.to_le_bytes());
            assert_eq!(run(&mut store, 0), Err(ErrorKind::Poisoned.into()));
            assert_eq!(store.commit(22), Err(ErrorKind::Poisoned.into()));
            assert_eq!(run(&mut store, 0), Err(ErrorKind::Closed.into()));
        }
    }
    let mut bytes = original(0);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    assert_eq!(run(&mut store, 0), Err(ErrorKind::Capacity.into()));
    assert_eq!(store.bytes(), before);
    assert!(!store.is_poisoned());
}

#[cfg(feature = "alloc")]
#[test]
fn detached_readiness_and_vec_reacquisition_preserve_exact_bytes() {
    let mut bytes = original(0);
    bytes.shrink_to_fit();
    let mut store = blubber::VecStore::new(&mut bytes);
    run(&mut store, 0).unwrap();
    blubber_core::validate(&store.bytes()[12..26], &TEXTS, blubber_core::MAX_DEPTH).unwrap();
    assert_eq!(&store.bytes()[20..26], b"newnew");
    assert!(!store.is_poisoned());
    store.commit(26).unwrap();
}

#[cfg(feature = "alloc")]
#[test]
fn detached_encoder_damage_retains_poison_and_old_envelope_after_growth() {
    for fault in [2, 3, 7] {
        let mut bytes = original(0);
        let mut store = blubber::VecStore::new(&mut bytes);
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut store, fault)));
        if fault == 3 {
            assert!(result.is_err());
        } else {
            assert!(result.unwrap().is_err());
        }
        assert!(store.is_poisoned());
        assert_eq!(store.storage_len(), 26);
        assert_eq!(&store.bytes()[8..12], &22u32.to_le_bytes());
        assert_eq!(store.commit(22), Err(ErrorKind::Poisoned.into()));
    }
}

#[test]
fn direct_tail_publication_and_all_encoder_failures_follow_the_same_protocol() {
    for fault in 0..=7 {
        let mut bytes = original(4);
        let mut store = SliceStore::new(&mut bytes);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_selected(&mut store, fault, true)
        }));
        if fault == 0 {
            result.unwrap().unwrap();
            assert!(!store.is_poisoned());
            assert_eq!(&store.bytes()[8..12], &26u32.to_le_bytes());
            assert_eq!(&store.bytes()[20..26], b"newnew");
            blubber_core::validate(&store.bytes()[12..26], &TAIL_ROOT, blubber_core::MAX_DEPTH)
                .unwrap();
        } else {
            if fault == 3 {
                assert!(result.is_err());
            } else {
                assert!(result.unwrap().is_err());
            }
            assert!(store.is_poisoned());
            assert_eq!(&store.bytes()[8..12], &22u32.to_le_bytes());
            assert_eq!(
                run_selected(&mut store, 0, true),
                Err(ErrorKind::Poisoned.into())
            );
            assert_eq!(store.commit(22), Err(ErrorKind::Poisoned.into()));
        }
    }
    let mut bytes = original(0);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    assert_eq!(
        run_selected(&mut store, 0, true),
        Err(ErrorKind::Capacity.into())
    );
    assert_eq!(store.bytes(), before);
    assert!(!store.is_poisoned());
}

#[cfg(feature = "alloc")]
#[test]
fn direct_tail_growth_falls_back_without_repeating_input_preflight() {
    let mut bytes = original(0);
    let mut store = blubber::VecStore::new(&mut bytes);
    let calls = core::cell::Cell::new(0);
    blubber::raw::rewrite_collection(
        &mut store,
        &TAIL_ROOT,
        &InlinePath::root_field(0),
        (*b"rewrite8", 4),
        |view| {
            calls.set(calls.get() + 1);
            Ok((RewritePlan::check(view.bytes(), &view.layout(), 2, 6)?, ()))
        },
        |(), stream| {
            for _ in 0..2 {
                stream.prepare_slot(3)?;
                stream.destination().copy_from_slice(b"new");
                stream.advance(3)?;
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(calls.get(), 1);
    assert!(!store.is_poisoned());
    assert_eq!(&store.bytes()[20..26], b"newnew");
    blubber_core::validate(&store.bytes()[12..26], &TAIL_ROOT, blubber_core::MAX_DEPTH).unwrap();
}

#[test]
fn direct_tail_preflight_and_empty_operations_preserve_the_entire_buffer() {
    let mut bytes = original(4);
    let before = bytes.clone();
    let mut store = SliceStore::new(&mut bytes);
    let result = blubber::raw::rewrite_collection(
        &mut store,
        &TAIL_ROOT,
        &InlinePath::root_field(0),
        (*b"rewrite8", 4),
        |view| Ok((RewritePlan::check(view.bytes(), &view.layout(), 1, 3)?, ())),
        |(), _| panic!("encoder ran after rejected count"),
    );
    assert_eq!(result, Err(ErrorKind::InvalidBoundary.into()));
    assert_eq!(store.bytes(), before);
    assert!(!store.is_poisoned());
    let mut empty = b"rewrite8".to_vec();
    empty.extend_from_slice(&16u32.to_le_bytes());
    empty.extend_from_slice(&0u32.to_le_bytes());
    empty.extend_from_slice(&[0xa5; 8]);
    let before = empty.clone();
    let mut store = SliceStore::new(&mut empty);
    blubber::raw::rewrite_collection(
        &mut store,
        &TAIL_ROOT,
        &InlinePath::root_field(0),
        (*b"rewrite8", 4),
        |view| Ok((RewritePlan::check(view.bytes(), &view.layout(), 0, 0)?, ())),
        |(), _| panic!("empty encoder ran"),
    )
    .unwrap();
    assert_eq!(store.bytes(), before);
    assert!(!store.is_poisoned());
}

#[test]
fn checked_local_admission_can_repair_corrupt_old_value_domains() {
    let mut bytes = original(4);
    bytes[20] = 0xff;
    assert!(blubber_core::validate(&bytes[12..22], &TAIL_ROOT, blubber_core::MAX_DEPTH).is_err());
    let mut expected = bytes.clone();
    expected[8..12].copy_from_slice(&26u32.to_le_bytes());
    expected[16..20].copy_from_slice(&3u32.to_le_bytes());
    expected[20..26].copy_from_slice(b"newnew");
    let mut store = SliceStore::new(&mut bytes);
    run_selected(&mut store, 0, true).unwrap();
    assert!(!store.is_poisoned());
    assert_eq!(store.bytes(), expected);
    blubber_core::validate(&store.bytes()[12..26], &TAIL_ROOT, blubber_core::MAX_DEPTH).unwrap();
}

#[cfg(feature = "derive")]
#[test]
fn direct_flat_map_tail_frames_fixed_prefix_keys_and_physical_storage() {
    let layout = Layout::Flat {
        checked: <CheckedTailMap as blubber::RootSchema>::__layout(),
    };
    let mut bytes = b"rewrite8".to_vec();
    bytes.extend_from_slice(&30u32.to_le_bytes());
    bytes.extend_from_slice(&[
        0x34, 0x12, 2, 0, 0, 0, 1, 1, 0, 0, 0, 3, 2, 0, 0, 0, b'a', b'b',
    ]);
    bytes.resize(34, 0xa5);
    blubber_core::validate(&bytes[12..30], &layout, blubber_core::MAX_DEPTH).unwrap();
    let mut expected = b"rewrite8".to_vec();
    expected.extend_from_slice(&34u32.to_le_bytes());
    expected.extend_from_slice(&[
        0x34, 0x12, 2, 0, 0, 0, 1, 3, 0, 0, 0, 3, 6, 0, 0, 0, b'n', b'e', b'w', b'n', b'e', b'w',
    ]);
    let mut store = SliceStore::new(&mut bytes);
    blubber::raw::rewrite_collection(
        &mut store,
        &layout,
        &InlinePath::root_field(1),
        (*b"rewrite8", 6),
        |view| {
            Ok((
                RewritePlan::check_admitted(view.bytes(), &view.layout(), 2, 6)?,
                (),
            ))
        },
        |(), stream| {
            for _ in 0..2 {
                stream.prepare_slot(3)?;
                stream.destination().copy_from_slice(b"new");
                stream.advance(3)?;
            }
            Ok(())
        },
    )
    .unwrap();
    assert!(!store.is_poisoned());
    assert_eq!(store.bytes(), expected);
    blubber_core::validate(&store.bytes()[12..34], &layout, blubber_core::MAX_DEPTH).unwrap();
}

#[path = "../../../blubber-core/tests/support/uniform_fill.rs"]
mod uniform_fill;

#[cfg(feature = "derive")]
#[path = "../support/variable_fill.rs"]
mod variable_fill;

#[cfg(feature = "derive")]
#[test]
fn uniform_fill_contract() {
    uniform_fill::uniform_fill_matches_individual_slots_including_partial_errors();
    variable_fill::variable_calls_errors_and_unwinds_keep_poison();
    uniform_fill::uniform_fill_unwind_matches_individual_prefix_bytes();
}

#[cfg(all(feature = "derive", feature = "alloc"))]
mod staged_differential {
    use super::*;
    use blubber::{SliceStore, VecStore};
    use blubber_model::{IntWidth, Key, KeySchema, Schema as ModelSchema, Value};
    use core::fmt::Write as _;
    use std::collections::BTreeMap;

    #[blubber::schema(account)]
    struct StagedMap {
        prefix: u32,
        values: blubber::Map<u32, blubber::Str>,
    }

    fn model_schema() -> ModelSchema {
        ModelSchema::Struct(vec![
            ModelSchema::Unsigned(IntWidth::W4),
            ModelSchema::Map(
                KeySchema::Unsigned(IntWidth::W4),
                Box::new(ModelSchema::Str),
            ),
        ])
    }

    fn model_account(prefix: u32, entries: &[(u32, &str)], storage_len: Option<usize>) -> Vec<u8> {
        let mut map = BTreeMap::new();
        for &(k, v) in entries {
            map.insert(Key::Unsigned(u128::from(k)), Value::Str(v.to_owned()));
        }
        let value = Value::Struct(vec![Value::Unsigned(u128::from(prefix)), Value::Map(map)]);
        let schema = model_schema();
        let len = storage_len.unwrap_or_else(|| 12 + schema.encode(&value).unwrap().len());
        schema
            .encode_account(StagedMap::DISCRIMINATOR, &value, len)
            .unwrap()
    }

    fn init_entries(entries: &[(u32, &str)], storage_len: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; storage_len];
        let mut store = SliceStore::new(&mut bytes);
        let init = StagedMapInit {
            prefix: 0x1234_5678,
            values: entries,
        };
        let root = StagedMap::initialize(&mut store, init).unwrap();
        root.commit().unwrap();
        bytes
    }

    fn run_staged_case(initial: &[(u32, &str)], next: &[String]) {
        assert_eq!(initial.len(), next.len());
        let expected_entries: Vec<(u32, &str)> = initial
            .iter()
            .zip(next.iter())
            .map(|((k, _), s)| (*k, s.as_str()))
            .collect();
        let expected_min = model_account(0x1234_5678, &expected_entries, None);
        let old_min = model_account(0x1234_5678, initial, None);
        let old_used = old_min.len();

        let mut vec_bytes = init_entries(initial, old_used);
        let total_output_bytes: usize = next.iter().map(String::len).sum();
        {
            let mut store = VecStore::new(&mut vec_bytes);
            let mut root = StagedMap::load_checked_mut(&mut store).unwrap();
            let mut idx = 0usize;
            root.values_mut()
                .rewrite_values_with(total_output_bytes, |_old, out| {
                    let s = next[idx].as_bytes();
                    idx += 1;
                    out[..s.len()].copy_from_slice(s);
                    Ok(s.len())
                })
                .unwrap();
            root.commit().unwrap();
        }
        assert_eq!(vec_bytes[..expected_min.len()], expected_min[..]);
        if vec_bytes.len() > expected_min.len() {
            assert!(vec_bytes[expected_min.len()..].iter().all(|b| *b == 0));
        }

        let exact_storage = expected_min.len().max(old_used);
        let mut exact = init_entries(initial, exact_storage);
        {
            let mut store = SliceStore::new(&mut exact);
            let mut root = StagedMap::load_checked_mut(&mut store).unwrap();
            let mut idx = 0usize;
            root.values_mut()
                .rewrite_values_with(total_output_bytes, |_old, out| {
                    let s = next[idx].as_bytes();
                    idx += 1;
                    out[..s.len()].copy_from_slice(s);
                    Ok(s.len())
                })
                .unwrap();
            root.commit().unwrap();
        }
        assert_eq!(
            exact,
            model_account(0x1234_5678, &expected_entries, Some(exact_storage))
        );

        if expected_min.len() > old_used {
            let mut short = init_entries(initial, expected_min.len() - 1);
            let snapshot = short.clone();
            {
                let mut store = SliceStore::new(&mut short);
                {
                    let mut root = StagedMap::load_checked_mut(&mut store).unwrap();
                    let mut idx = 0usize;
                    let err =
                        root.values_mut()
                            .rewrite_values_with(total_output_bytes, |_old, out| {
                                let s = next[idx].as_bytes();
                                idx += 1;
                                out[..s.len()].copy_from_slice(s);
                                Ok(s.len())
                            });
                    assert_eq!(err, Err(ErrorKind::Capacity.into()));
                }
                assert!(!store.is_poisoned());
            }
            assert_eq!(short, snapshot);
        }
    }

    #[test]
    fn staged_rewrite_matches_independent_model_across_counts_widths_and_capacity() {
        run_staged_case(&[], &[]);
        run_staged_case(&[(1, "alpha")], &["".to_owned()]);
        run_staged_case(&[(1, "alpha")], &["uniform17________".to_owned()]);
        run_staged_case(&[(1, "")], &["\u{00e9}\u{1f980}".to_owned()]);
        run_staged_case(&[(10, "aa"), (20, "bbb")], &["".to_owned(), "".to_owned()]);
        run_staged_case(
            &[(10, "same1"), (20, "same2")],
            &["\u{00e9}".repeat(3), "caf\u{00e9}\u{1f980}!".to_owned()],
        );
        run_staged_case(
            &[(10, "a"), (20, "b"), (30, "c"), (40, "d")],
            &[
                "aaa".to_owned(),
                "bbb".to_owned(),
                "ccc".to_owned(),
                "z".to_owned(),
            ],
        );

        let keys_1000: Vec<(u32, String)> = (0..1000u32)
            .map(|i| (i * 2 + 1, format!("old{i:04}")))
            .collect();
        let refs_1000: Vec<(u32, &str)> = keys_1000.iter().map(|(k, v)| (*k, v.as_str())).collect();

        let uniform_17: Vec<String> = (0..1000u32).map(|i| format!("val_{i:013}")).collect();
        run_staged_case(&refs_1000, &uniform_17);

        let uniform_0: Vec<String> = vec![String::new(); 1000];
        run_staged_case(&refs_1000, &uniform_0);

        let non_uniform: Vec<String> = (0..1000u32)
            .map(|i| match i % 5 {
                0 => String::new(),
                1 => "x".to_owned(),
                2 => format!("caf\u{00e9}-{i}"),
                3 => "\u{1f980}\u{03bb}".to_owned(),
                _ => {
                    let mut s = String::new();
                    let _ = write!(s, "long_item_{i}_end");
                    s
                }
            })
            .collect();
        run_staged_case(&refs_1000, &non_uniform);

        let mut err_bytes = init_entries(&[(1, "a"), (2, "b"), (3, "c"), (4, "d"), (5, "e")], 256);
        let snapshot = err_bytes.clone();
        let mut store = SliceStore::new(&mut err_bytes);
        {
            let mut root = StagedMap::load_checked_mut(&mut store).unwrap();
            let mut seen = 0usize;
            let err = root.values_mut().rewrite_values_with(8, |_old, out| {
                seen += 1;
                if seen == 3 {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
                out[..2].copy_from_slice(b"ok");
                Ok(2)
            });
            assert_eq!(err, Err(ErrorKind::InvalidBoundary.into()));
        }
        assert!(!store.is_poisoned());
        assert_eq!(store.bytes(), snapshot);
    }
}
