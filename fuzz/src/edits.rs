//! Bounded operation streams against native trees and arbitrary initial bytes.

use super::{
    account,
    bridge::{v4, Bridge, Observed},
    oracle, ID,
};
use blubber::raw::{Backend, Edit};
use blubber::WriteStorage as _;
use blubber::{Error, ErrorKind, OwnedSchema, ReadStorage, Schema, SliceStore, VecStore, View};
use blubber_core::raw::{InlinePath, Step};
use blubber_model::{
    Edit as ModelEdit, EnumKind, Error as ModelError, Model, PathSegment as Segment, Value,
};

const MAX_STORAGE: usize = 8192;

fn apply<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    path: &[Segment],
    edit: &ModelEdit,
) -> blubber::Result<Observed> {
    S::apply(
        blubber::raw::project::<S>(Edit::load_trusted::<S>(store, ID)?),
        path,
        edit,
    )
}

pub(super) fn copied_aggregate(schema: &blubber_model::Schema) -> bool {
    use blubber_model::{IntWidth, Schema};
    // Independent fixture contract for Fixed Packed, including its native return.
    schema
        == &Schema::Struct(vec![
            Schema::Bool,
            Schema::Unsigned(IntWidth::W2),
            Schema::Array(3),
        ])
}

fn expected(
    schema: &blubber_model::Schema,
    path: &[Segment],
    edit: &ModelEdit,
    old: Option<Value>,
) -> Observed {
    match edit {
        ModelEdit::ListRemove(_) | ModelEdit::ListPop | ModelEdit::MapRemove(_) => {
            Observed::Old(old)
        }
        ModelEdit::MapInsert { .. } => {
            use blubber_model::Schema;
            let mut selected = schema;
            for segment in path {
                selected = match (selected, segment) {
                    (Schema::Struct(fields), Segment::Field(i)) => &fields[*i],
                    (Schema::List(child) | Schema::Option(child) | Schema::Map(_, child), _) => {
                        child
                    }
                    _ => panic!("map schema path"),
                };
            }
            let Schema::Map(_, child) = selected else {
                panic!("map insertion schema")
            };
            if matches!(
                child.as_ref(),
                Schema::Unsigned(_)
                    | Schema::Signed(_)
                    | Schema::Bool
                    | Schema::F32
                    | Schema::F64
                    | Schema::Pubkey
                    | Schema::Array(_)
                    | Schema::FixedOption(_)
                    | Schema::Enum {
                        kind: EnumKind::Fixed | EnumKind::PaddedFixed,
                        ..
                    }
            ) || copied_aggregate(child)
            {
                Observed::Old(old)
            } else {
                Observed::Present(old.is_some())
            }
        }
        _ => Observed::Unit,
    }
}

pub(super) fn error_matches(expected: ModelError, actual: Error) -> bool {
    let Error::Fault { kind, .. } = actual else {
        return false;
    };
    match expected {
        ModelError::Index => kind == ErrorKind::IndexOutOfBounds,
        ModelError::Missing => matches!(kind, ErrorKind::MissingKey | ErrorKind::MissingValue),
        ModelError::Capacity => kind == ErrorKind::Capacity,
        ModelError::InvalidBoundary => kind == ErrorKind::InvalidBoundary,
        ModelError::Callback => kind == ErrorKind::InvalidPlan,
        ModelError::Poisoned => kind == ErrorKind::Poisoned,
        _ => panic!("unexpected oracle error {expected:?}"),
    }
}

fn region<S: Schema>(bytes: &[u8], model: &Model, path: &[Segment]) -> std::ops::Range<usize> {
    let mut inline = InlinePath::new();
    let (mut shape, mut value) = (model.schema(), model.value());
    for segment in path {
        let step = match segment {
            Segment::Field(i) => Step::Field(*i as u16),
            Segment::Index(i) => Step::Index(*i as u32),
            Segment::Some => Step::Variant(1),
            Segment::Variant(tag) => Step::Variant(*tag),
            Segment::Key(key) => {
                let Value::Map(values) = value else {
                    unreachable!()
                };
                Step::Index(values.keys().position(|k| k == key).unwrap() as u32)
            }
        };
        inline.push(step).unwrap();
        (shape, value) = oracle::at(shape, value, std::slice::from_ref(segment));
    }
    // Supplemental production-span assertion. Model encoding and decoded values
    // are the independent oracle; this helper does not establish independence.
    let span = blubber_core::raw::resolve(bytes, S::LAYOUT, &inline).unwrap();
    span.start as usize..span.end as usize
}

fn check_state<S: Bridge + blubber::RootSchema>(store: &dyn Backend, model: &Model) {
    assert!(!store.is_poisoned());
    let view = View::load::<S>(store.bytes(), ID).unwrap();
    assert_eq!(view.bytes(), model.encode().unwrap());
    assert_eq!(S::value(S::decode_owned(view).unwrap()), *model.value());
}

pub(super) fn check_physical_frame(before: &[u8], after: &[u8]) {
    let used = |bytes: &[u8]| u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let old_used = used(before);
    let new_used = used(after);
    let spare = old_used.max(new_used);
    if spare < before.len() {
        assert_eq!(
            &after[spare..before.len()],
            &before[spare..],
            "preserved spare"
        );
    }
    if new_used < old_used {
        assert!(after[new_used..old_used].iter().all(|b| *b == 0));
    }
}

fn execute<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    model: &mut Model,
    path: &[Segment],
    edit: &ModelEdit,
) {
    let before = store.bytes().to_vec();
    let old = model.clone();
    let mut unlimited = old.clone();
    if unlimited.apply(path, edit.clone()).is_ok() {
        let required = 12 + unlimited.encode().unwrap().len();
        if required > 12 + old.encode().unwrap().len() {
            let mut limited = before.clone();
            limited.resize(required - 1, 0xa5);
            let saved = limited.clone();
            let mut limited = SliceStore::new(&mut limited);
            assert!(error_matches(
                ModelError::Capacity,
                apply::<S>(&mut limited, path, edit).unwrap_err()
            ));
            assert_eq!(limited.bytes(), saved);
            check_state::<S>(&limited, &old);
            let mut exact = before.clone();
            exact.resize(required, 0xa5);
            let mut exact = SliceStore::new(&mut exact);
            let actual = apply::<S>(&mut exact, path, edit).unwrap();
            let mut expected = old.clone();
            let previous = expected.apply(path, edit.clone()).unwrap();
            assert_eq!(actual, self::expected(model.schema(), path, edit, previous));
            check_state::<S>(&exact, &expected);
        }
    }
    let result = model.apply_with_limit(path, edit.clone(), store.growth_limit() - 12);
    let actual = apply::<S>(store, path, edit);
    match result {
        Err(error) => {
            assert!(error_matches(error, actual.unwrap_err()));
            assert_eq!(store.bytes(), before, "ordinary error wrote bytes");
            assert_eq!(*model, old);
        }
        Ok(previous) => {
            let actual = actual.unwrap();
            assert_eq!(actual, expected(model.schema(), path, edit, previous));
            for (from, to) in oracle::frames(old.schema(), old.value(), path, edit) {
                assert_eq!(
                    store.bytes()[region::<S>(store.bytes(), model, &to)],
                    before[region::<S>(&before, &old, &from)]
                );
            }
            let new_used = 12 + model.encode().unwrap().len();
            assert_eq!(
                u32::from_le_bytes(store.bytes()[8..12].try_into().unwrap()) as usize,
                new_used
            );
            check_physical_frame(&before, store.bytes());
        }
    }
    check_state::<S>(store, model);
}

fn commands(bytes: &[u8]) -> impl Iterator<Item = oracle::Command> + '_ {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .take(32)
        .map(|c| oracle::Command {
            selector: u16::from_le_bytes([c[0], c[1]]),
            kind: c[2],
            ordinal: u16::from_le_bytes([c[3], c[4]]),
            data: c[5..8].to_vec(),
        })
}

fn execute_v4<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    model: &mut Model,
    path: &[Segment],
    edit: &v4::V4Edit,
) {
    let before = store.bytes().to_vec();
    let old = model.clone();
    let expected = v4::apply_model(model, path, edit);
    let mut trace = v4::V4Trace::default();
    let actual = Edit::load_trusted::<S>(store, ID)
        .and_then(|root| S::v4(blubber::raw::project::<S>(root), path, edit, &mut trace));
    match expected {
        v4::V4Expected::Ok {
            removed,
            expected_list_visited,
            expected_map_visited,
            keep_all,
        } => {
            assert_eq!(
                actual,
                Ok(removed),
                "fuzz v4 ok mismatch: {path:?} {edit:?}"
            );
            assert!(!store.is_poisoned(), "fuzz v4 ok poisoned");
            assert_eq!(trace.list_visited, expected_list_visited);
            assert_eq!(trace.map_visited, expected_map_visited);
            if keep_all {
                assert_eq!(
                    store.bytes(),
                    before,
                    "fuzz v4 keep-all / empty remove_range wrote bytes"
                );
            }
            for (from, to) in v4::frames(old.schema(), old.value(), path, edit) {
                assert_eq!(
                    store.bytes()[region::<S>(store.bytes(), model, &to)],
                    before[region::<S>(&before, &old, &from)]
                );
            }
            let new_used = 12 + model.encode().unwrap().len();
            assert_eq!(
                u32::from_le_bytes(store.bytes()[8..12].try_into().unwrap()) as usize,
                new_used
            );
            check_physical_frame(&before, store.bytes());
            check_state::<S>(store, model);
        }
        v4::V4Expected::Err {
            kind,
            expected_poison,
            expected_list_visited,
            expected_map_visited,
        } => {
            let err = actual.unwrap_err();
            assert!(
                matches!(err, Error::Fault { kind: k, .. } if k == kind),
                "fuzz v4 err mismatch {path:?} {edit:?}: expected {kind:?}, got {err:?}"
            );
            assert_eq!(trace.list_visited, expected_list_visited);
            assert_eq!(trace.map_visited, expected_map_visited);
            assert_eq!(store.is_poisoned(), expected_poison, "fuzz v4 poison");
            if expected_poison {
                assert_eq!(
                    &store.bytes()[..12],
                    &before[..12],
                    "fuzz v4 poisoned retain published header"
                );
                assert_eq!(
                    Edit::load_trusted::<S>(store, ID).err(),
                    Some(ErrorKind::Poisoned.into())
                );
            } else {
                assert_eq!(store.bytes(), before, "fuzz v4 error wrote bytes");
                check_state::<S>(store, model);
            }
        }
    }
}

fn history<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    initial: Value,
    stream: &[u8],
) {
    let mut model = Model::new(S::schema(), initial).unwrap();
    check_state::<S>(store, &model);
    for command in commands(stream) {
        if command.kind & 0x80 != 0 {
            if let Some((path, edit)) = super::api::action(&model, &command) {
                super::api::execute::<S>(store, &mut model, &path, &edit);
                continue;
            }
        }
        if command.kind & 0x40 != 0 {
            if let Some((path, edit)) = v4::action(
                model.schema(),
                model.value(),
                command.selector,
                command.kind & 0x3f,
                command.ordinal,
                &command.data,
            ) {
                if matches!(
                    edit,
                    v4::V4Edit::Retain {
                        fail_at: Some(_),
                        ..
                    }
                ) {
                    let mut probe_bytes = store.bytes().to_vec();
                    let mut probe_model = model.clone();
                    let mut probe_store = SliceStore::new(&mut probe_bytes);
                    execute_v4::<S>(&mut probe_store, &mut probe_model, &path, &edit);
                } else {
                    execute_v4::<S>(store, &mut model, &path, &edit);
                }
                continue;
            }
        }
        let (path, edit) = oracle::action(model.schema(), model.value(), &command);
        execute::<S>(store, &mut model, &path, &edit);
    }
}

// Struct paths use declaration ordinals. Collection selection is attempted
// through real typed mutators, including invalid ordinals and absent map keys.
fn corrupted<S: Bridge + blubber::RootSchema>(bytes: &mut [u8], stream: &[u8]) {
    let mut store = SliceStore::new(bytes);
    for command in commands(stream) {
        let before = store.bytes().to_vec();
        let shape = S::schema();
        let mut value = oracle::sample(
            &shape,
            &mut oracle::Entropy(u64::from(command.ordinal)),
            false,
        );
        // Paths/edits are schema-valid even when the account's structure is not.
        if let Ok(account) = shape.decode_account(ID, store.bytes()) {
            value = account.value;
        }
        let (path, edit) = oracle::action(&shape, &value, &command);
        if let Ok(account) = shape.decode_account(ID, store.bytes()) {
            let mut model = Model::new(shape, account.value).unwrap();
            execute::<S>(&mut store, &mut model, &path, &edit);
            continue;
        }
        let result = if command.kind & 0x40 != 0 {
            if let Some((v4_path, v4_edit)) = v4::action(
                &shape,
                &value,
                command.selector,
                command.kind & 0x3f,
                command.ordinal,
                &command.data,
            ) {
                let mut trace = v4::V4Trace {
                    skip_visited: true,
                    ..Default::default()
                };
                Edit::load_trusted::<S>(&mut store, ID)
                    .and_then(|root| {
                        S::v4(
                            blubber::raw::project::<S>(root),
                            &v4_path,
                            &v4_edit,
                            &mut trace,
                        )
                    })
                    .map(|_| Observed::Unit)
            } else {
                apply::<S>(&mut store, &path, &edit)
            }
        } else {
            apply::<S>(&mut store, &path, &edit)
        };
        if store.is_poisoned() {
            // A lazy patch pass that detects malformed source poisons, returns
            // its error and never publishes a new used length. Poison ends the
            // session: every later typed access fails.
            assert!(result.is_err(), "corrupted poison without an error");
            assert_eq!(
                store.bytes().get(..12),
                before.get(..12),
                "corrupted poisoned edit published"
            );
            assert!(matches!(
                apply::<S>(&mut store, &path, &edit),
                Err(error) if error == blubber::ErrorKind::Poisoned.into()
            ));
            return;
        }
        if result.is_err() {
            assert_eq!(
                store.bytes(),
                before,
                "corrupted ordinary error wrote bytes"
            );
        } else {
            // Success admitted both envelopes even if unrelated children remain
            // corrupt, so their physical used/spare frames are still specified.
            check_physical_frame(&before, store.bytes());
        }
        // A successful edit can repair the last fault; switch to the full oracle
        // for every subsequent operation once decoding succeeds.
        if let Ok(account) = shape.decode_account(ID, store.bytes()) {
            history::<S>(&mut store, account.value, &[]);
        }
    }
}

pub(crate) fn check<S: Bridge + blubber::RootSchema>(bytes: &[u8]) {
    let [mode, cap_lo, cap_hi, len_lo, len_hi, rest @ ..] = bytes else {
        return;
    };
    let initial_len = usize::from(u16::from_le_bytes([*len_lo, *len_hi]))
        .min(rest.len())
        .min(MAX_STORAGE);
    let (initial, stream) = rest.split_at(initial_len);
    let requested = usize::from(u16::from_le_bytes([*cap_lo, *cap_hi])) % (MAX_STORAGE + 1);
    if mode % 4 == 0 || mode % 4 == 3 {
        let mut bytes = if mode % 4 == 3 {
            account(initial)
        } else {
            initial.to_vec()
        };
        // Retain the arbitrary envelope, used length and discriminator exactly.
        bytes.resize(requested.max(bytes.len()), 0xa5);
        if let Ok(account) = S::schema().decode_account(ID, &bytes) {
            let mut store = SliceStore::new(&mut bytes);
            history::<S>(&mut store, account.value, stream);
        } else {
            corrupted::<S>(&mut bytes, stream);
        }
        return;
    }
    let seed = initial.iter().fold(34u64, |a, b| {
        a.wrapping_mul(257).wrapping_add(u64::from(*b))
    });
    let value = oracle::sample(&S::schema(), &mut oracle::Entropy(seed), mode & 4 == 0);
    let root = S::schema().encode(&value).unwrap();
    let mut bytes = account(&root);
    let limit = requested.max(bytes.len());
    bytes.resize(limit, 0xa5);
    if mode % 4 == 1 {
        let mut store = SliceStore::new(&mut bytes);
        history::<S>(&mut store, value, stream);
    } else {
        let mut store = VecStore::new(&mut bytes);
        history::<S>(&mut store, value, stream);
    }
}

/// Additive bounded edit-history oracle for derived variable and fixed enums.
pub(crate) fn check_enum(data: &[u8]) {
    use super::enum_oracle::{check_enum_identity, sample_account, EXPECTED_DISCRIMINATOR};

    check_enum_identity();

    let [mode, cap_lo, cap_hi, len_lo, len_hi, rest @ ..] = data else {
        return;
    };
    let initial_len = usize::from(u16::from_le_bytes([*len_lo, *len_hi]))
        .min(rest.len())
        .min(MAX_STORAGE);
    let (initial, stream) = rest.split_at(initial_len);
    let requested = usize::from(u16::from_le_bytes([*cap_lo, *cap_hi])) % (MAX_STORAGE + 1);

    let mut bytes = match mode % 4 {
        0 => initial.to_vec(),
        3 => {
            let mut wrapped = EXPECTED_DISCRIMINATOR.to_vec();
            wrapped.extend_from_slice(&((12 + initial.len()) as u32).to_le_bytes());
            wrapped.extend_from_slice(initial);
            wrapped
        }
        _ => sample_account().encode_account(0),
    };
    let can_grow = mode % 4 == 2;
    let target_len = if can_grow {
        // VecStore mode: start tight so growth forces buffer reallocation / re-lease.
        bytes.len()
    } else {
        requested.max(bytes.len())
    };
    bytes.resize(target_len, 0xa5);

    if can_grow {
        let mut store = VecStore::new(&mut bytes);
        run_enum_commands(&mut store, stream, true);
    } else {
        let mut store = SliceStore::new(&mut bytes);
        run_enum_commands(&mut store, stream, false);
    }
}

fn run_enum_commands(store: &mut dyn Backend, stream: &[u8], can_grow: bool) {
    use super::enum_oracle::{
        assert_account_reads_match, error_kind, note_for, order_for, side_for, EditOutcome,
        FuzzEnumAccount, FuzzOrderVariantMut, RefAccount, RefSide, EXPECTED_DISCRIMINATOR,
    };

    for cmd in stream.as_chunks::<4>().0.iter().take(16) {
        let before = store.bytes().to_vec();
        let valid_before = RefAccount::decode_account(&before).ok();
        let max_len = if can_grow { None } else { Some(before.len()) };

        // Compute the exact expected post-edit state, observable return value, and
        // Ok vs Err(Capacity) outcome strictly BEFORE invoking Blubber.
        let modeled = valid_before
            .as_ref()
            .map(|before_model| before_model.predict_edit(cmd, max_len));

        let result: Result<EditOutcome, blubber::Error> = FuzzEnumAccount::load_trusted_mut(store)
            .and_then(|mut root| match cmd[0] % 8 {
                0 => {
                    let (init, _) = order_for(cmd);
                    root.state_mut().set(init)?;
                    Ok(EditOutcome::Unit)
                }
                1 => {
                    let mut state = root.state_mut();
                    match state.variant_mut()? {
                        FuzzOrderVariantMut::Idle => {}
                        FuzzOrderVariantMut::Queued(mut queued) => {
                            let v = u16::from_le_bytes([cmd[2], cmd[3]]);
                            queued.set(v)?;
                        }
                        FuzzOrderVariantMut::Filled(mut filled) => {
                            if cmd[1] & 1 == 0 {
                                filled.reborrow().note_mut().push_str(note_for(cmd[3]))?;
                            } else {
                                filled.reborrow().count_mut().set(cmd[2])?;
                            }
                        }
                    }
                    Ok(EditOutcome::Unit)
                }
                2 => {
                    root.side_mut().set(side_for(cmd[1]).to_prod())?;
                    Ok(EditOutcome::Unit)
                }
                3 => {
                    let key = cmd[1] % 6;
                    let (init, _) = order_for(cmd);
                    let existed = root.orders_mut().insert(key, init)?.is_some();
                    Ok(EditOutcome::OptionUnit(existed))
                }
                4 => {
                    let key = cmd[1] % 6;
                    let mut orders = root.orders_mut();
                    if let Some(mut entry) = orders.get_mut(&key)? {
                        if cmd[2] & 1 == 0 {
                            if let FuzzOrderVariantMut::Filled(mut filled) = entry.variant_mut()? {
                                filled.note_mut().push_str(note_for(cmd[3]))?;
                                return Ok(EditOutcome::Unit);
                            }
                        }
                        let (init, _) = order_for(cmd);
                        entry.set(init)?;
                    }
                    Ok(EditOutcome::Unit)
                }
                5 => {
                    let key = cmd[1] % 6;
                    let removed = root.orders_mut().remove(&key)?.is_some();
                    Ok(EditOutcome::OptionUnit(removed))
                }
                6 => {
                    if cmd[2] & 1 == 0 {
                        root.fixed_list_mut().push(side_for(cmd[1]).to_prod())?;
                        Ok(EditOutcome::Unit)
                    } else {
                        let popped = root.fixed_list_mut().pop()?.map(RefSide::from_prod);
                        Ok(EditOutcome::OptionSide(popped))
                    }
                }
                _ => {
                    root.sibling_mut().set(note_for(cmd[3]))?;
                    Ok(EditOutcome::Unit)
                }
            });

        if let Some(expected) = modeled {
            // Differential oracle path on valid roots: never poisons, and must match
            // pre-computed outcome, return value, bytes, physical frame, and lazy reads.
            assert!(!store.is_poisoned(), "valid enum edit must not poison");
            match (expected, result) {
                (Ok((model, expected_outcome)), Ok(actual_outcome)) => {
                    assert_eq!(
                        actual_outcome, expected_outcome,
                        "enum edit return value mismatch"
                    );
                    let encoded = model.encode_root();
                    let new_used = 12 + encoded.len();
                    assert_eq!(
                        u32::from_le_bytes(store.bytes()[8..12].try_into().unwrap()) as usize,
                        new_used
                    );
                    assert_eq!(&store.bytes()[12..new_used], encoded.as_slice());
                    check_physical_frame(&before, store.bytes());
                    let acc = FuzzEnumAccount::load(store.bytes()).unwrap();
                    assert_account_reads_match(&acc, &model);
                    let view = View::load::<FuzzEnumAccount>(store.bytes(), EXPECTED_DISCRIMINATOR)
                        .unwrap();
                    let owned = FuzzEnumAccount::decode_owned(view).unwrap();
                    assert_eq!(RefAccount::from_owned(owned), model);
                }
                (Err(expected_kind), Err(err)) => {
                    assert_eq!(error_kind(err), expected_kind);
                    assert_eq!(store.bytes(), before, "capacity error wrote bytes");
                }
                (Ok(_), Err(err)) => {
                    panic!("modeled valid enum edit expected Ok, got {err:?}");
                }
                (Err(expected_kind), Ok(actual_outcome)) => {
                    panic!(
                        "modeled valid enum edit expected Err({expected_kind:?}), got Ok({actual_outcome:?})"
                    );
                }
            }
            continue;
        }

        // Unmodeled malformed-root safety checks (poison stickiness, header preservation,
        // rollback on ordinary errors, and physical frame preservation).
        if store.is_poisoned() {
            assert!(result.is_err(), "poisoned enum edit without error");
            assert_eq!(
                store.bytes().get(..12),
                before.get(..12),
                "poisoned enum edit published header"
            );
            let follow_up = FuzzEnumAccount::load_trusted_mut(store);
            assert_eq!(
                follow_up.err().map(error_kind),
                Some(ErrorKind::Poisoned),
                "sticky poison on enum edit"
            );
            return;
        }
        match result {
            Err(_) => {
                assert_eq!(store.bytes(), before, "corrupt ordinary error wrote bytes");
            }
            Ok(_) => {
                check_physical_frame(&before, store.bytes());
            }
        }
    }
}
