//! Seeded typed edit histories against the independent owned codec.

#[path = "../support/differential/api_oracle.rs"]
mod api_oracle;
#[path = "../support/differential/api_run.rs"]
mod api_run;
#[path = "../support/differential/bridge.rs"]
mod bridge;
#[path = "../support/differential/generate.rs"]
mod generate;
#[path = "../support/differential/oracle.rs"]
mod oracle;
#[path = "../support/differential/persistence.rs"]
mod persistence;
#[path = "../support/differential/phases.rs"]
mod phases;

use blubber::raw::{Backend, Edit};
use blubber::WriteStorage as _;
use blubber::{
    Address, Error, ErrorKind, FixedOption, List, Map, ReadStorage, Schema, SliceStore, Str,
    VecStore, View,
};
use blubber_core::raw::{InlinePath, Step};
use blubber_model::{
    Edit as ModelEdit, EnumKind, EnumVariant, Error as ModelError, Model, PathSegment as Segment,
    Schema as ModelSchema, Value,
};
use bridge::{v4, Bridge, Observed};
use oracle::{Command, Entropy, Path};
use proptest::{
    prelude::*,
    test_runner::{Config, FileFailurePersistence, RngAlgorithm, TestRng, TestRunner},
};

// Each u64 is repeated four times in little-endian order to form the 32-byte
// ChaCha seed. Concrete tapes also replay without the command generator.
const SEEDS: [u64; 4] = [0, 1, 0x626c756262657233, u64::MAX];
const CASES: u32 = 4;

#[derive(Debug, Default)]
struct Stats {
    edits: usize,
    api_edits: usize,
    v4_edits: usize,
    v4_poison_controls: usize,
    callback_errors: usize,
    errors: usize,
    capacity_controls: usize,
    poison_controls: usize,
    frames: usize,
    moved_frames: usize,
    relocations: usize,
    depth: usize,
    successful_depth: usize,
}

fn region<S: Schema>(bytes: &[u8], model: &Model, path: &[Segment]) -> std::ops::Range<usize> {
    let mut inline = InlinePath::new();
    let (mut schema, mut value) = (model.schema(), model.value());
    for segment in path {
        let step = match segment {
            Segment::Field(i) => Step::Field((*i).try_into().unwrap()),
            Segment::Index(i) => Step::Index((*i).try_into().unwrap()),
            Segment::Some => Step::Variant(1),
            Segment::Variant(tag) => Step::Variant(*tag),
            Segment::Key(key) => {
                let Value::Map(values) = value else {
                    panic!("native map selection")
                };
                Step::Index(
                    values
                        .keys()
                        .position(|k| k == key)
                        .unwrap()
                        .try_into()
                        .unwrap(),
                )
            }
        };
        inline.push(step).unwrap();
        (schema, value) = oracle::at(schema, value, std::slice::from_ref(segment));
    }
    // Supplemental production-span check. Full root encodings, decoding and
    // values in check() are the independent oracle; this helper is not one.
    let span = blubber_core::raw::resolve(bytes, S::LAYOUT, &inline).unwrap();
    span.start as usize..span.end as usize
}

fn check<S: Bridge + blubber::RootSchema>(
    store: &dyn Backend,
    discriminator: [u8; 8],
    model: &Model,
) {
    assert!(!store.is_poisoned());
    assert!(!store.is_closed());
    let view = View::load::<S>(store.bytes(), discriminator).unwrap();
    let expected = model.encode().unwrap();
    assert_eq!(view.bytes(), expected);
    let decoded = model
        .schema()
        .decode_account(discriminator, store.bytes())
        .unwrap();
    assert_eq!(&decoded.value, model.value());
    assert_eq!(decoded.used_len, 12 + expected.len());
    assert_eq!(S::value(S::decode_owned(view).unwrap()), *model.value());
    let owned = S::owned(model.value());
    let mut encoded = vec![0xa5; S::measure_owned(&owned).unwrap() as usize];
    S::encode_owned(&owned, &mut encoded);
    assert_eq!(encoded, expected);
}

fn apply<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    discriminator: [u8; 8],
    path: &[Segment],
    edit: &ModelEdit,
) -> Result<Observed, Error> {
    let root = Edit::load_trusted::<S>(store, discriminator)?;
    S::apply(blubber::raw::project::<S>(root), path, edit)
}

fn expected_observation(
    schema: &ModelSchema,
    path: &[Segment],
    edit: &ModelEdit,
    old: Option<Value>,
) -> Observed {
    match edit {
        ModelEdit::ListRemove(_) | ModelEdit::ListPop | ModelEdit::MapRemove(_) => {
            Observed::Old(old)
        }
        ModelEdit::MapInsert { .. } => {
            let mut selected = schema;
            for segment in path {
                selected = match (selected, segment) {
                    (ModelSchema::Struct(fields), Segment::Field(i)) => &fields[*i],
                    (
                        ModelSchema::List(child)
                        | ModelSchema::Option(child)
                        | ModelSchema::Map(_, child),
                        _,
                    ) => child,
                    (ModelSchema::Enum { variants, .. }, Segment::Variant(tag)) => variants
                        .iter()
                        .find(|v| v.tag == *tag)
                        .and_then(|v| v.payload.as_ref())
                        .expect("enum variant payload"),
                    _ => panic!("map schema path"),
                };
            }
            let ModelSchema::Map(_, child) = selected else {
                panic!("map insertion schema")
            };
            if matches!(
                child.as_ref(),
                ModelSchema::Unsigned(_)
                    | ModelSchema::Signed(_)
                    | ModelSchema::Bool
                    | ModelSchema::F32
                    | ModelSchema::F64
                    | ModelSchema::Pubkey
                    | ModelSchema::Array(_)
                    | ModelSchema::FixedOption(_)
                    | ModelSchema::Enum {
                        kind: EnumKind::Fixed | EnumKind::PaddedFixed,
                        ..
                    }
            ) {
                Observed::Old(old)
            } else {
                Observed::Present(old.is_some())
            }
        }
        _ => Observed::Unit,
    }
}

fn matches_error(expected: ModelError, actual: Error) -> bool {
    let Error::Fault { kind, .. } = actual else {
        return false;
    };
    match expected {
        ModelError::Index => kind == ErrorKind::IndexOutOfBounds,
        ModelError::Capacity => kind == ErrorKind::Capacity,
        ModelError::InvalidBoundary => kind == ErrorKind::InvalidBoundary,
        ModelError::Callback => kind == ErrorKind::InvalidPlan,
        ModelError::Poisoned => kind == ErrorKind::Poisoned,
        ModelError::Missing => matches!(kind, ErrorKind::MissingKey | ErrorKind::MissingValue),
        other => panic!("unexpected reference rejection: {other:?}"),
    }
}

fn check_frames<S: Bridge + blubber::RootSchema>(
    before: &[u8],
    old: &Model,
    after: &[u8],
    model: &Model,
    path: &[Segment],
    edit: &ModelEdit,
    stats: &mut Stats,
) {
    for (from, to) in oracle::frames(old.schema(), old.value(), path, edit) {
        let old_region = region::<S>(before, old, &from);
        let new_region = region::<S>(after, model, &to);
        let (schema, value) = oracle::at(old.schema(), old.value(), &from);
        assert_eq!(before[old_region.clone()], schema.encode(value).unwrap());
        assert_eq!(
            after[new_region.clone()],
            before[old_region.clone()],
            "untouched subtree {from:?} -> {to:?}"
        );
        stats.frames += 1;
        stats.moved_frames += usize::from(old_region.start != new_region.start);
    }
}

fn execute<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    discriminator: [u8; 8],
    model: &mut Model,
    path: Path,
    edit: ModelEdit,
    stats: &mut Stats,
) {
    stats.edits += 1;
    stats.depth = stats.depth.max(path.len() + 1);
    let before = store.bytes().to_vec();
    let old = model.clone();
    let mut unlimited = old.clone();
    // Re-run every otherwise valid growth at exactly one byte below its required
    // extent, including growth selected through seven ancestors at depth eight.
    if unlimited.apply(&path, edit.clone()).is_ok() {
        let required = 12 + unlimited.encode().unwrap().len();
        let old_used = 12 + old.encode().unwrap().len();
        if required > old_used {
            let mut bytes = before.clone();
            bytes.resize(required - 1, 0xa5);
            let saved = bytes.clone();
            let mut limited = SliceStore::new(&mut bytes);
            let failure = apply::<S>(&mut limited, discriminator, &path, &edit).unwrap_err();
            assert!(
                matches_error(ModelError::Capacity, failure),
                "{path:?} {edit:?}: {failure:?}"
            );
            assert_eq!(limited.bytes(), saved);
            assert!(!limited.is_poisoned());
            check::<S>(&limited, discriminator, &old);
            stats.capacity_controls += 1;
            let mut exact = before.clone();
            exact.resize(required, 0xa5);
            let mut exact = SliceStore::new(&mut exact);
            let actual = apply::<S>(&mut exact, discriminator, &path, &edit).unwrap();
            let mut expected = old.clone();
            let previous = expected.apply(&path, edit.clone()).unwrap();
            assert_eq!(
                actual,
                expected_observation(model.schema(), &path, &edit, previous)
            );
            check::<S>(&exact, discriminator, &expected);
        }
    }
    let expected = model.apply_with_limit(&path, edit.clone(), store.growth_limit() - 12);
    let actual = apply::<S>(store, discriminator, &path, &edit);
    match expected {
        Err(error) => {
            let failure = actual.unwrap_err();
            assert!(
                matches_error(error, failure),
                "{path:?} {edit:?}: expected {error:?}, got {failure:?}"
            );
            assert_eq!(
                store.bytes(),
                before,
                "ordinary error wrote bytes: {path:?} {edit:?}"
            );
            assert_eq!(*model, old);
            stats.errors += 1;
        }
        Ok(previous) => {
            stats.successful_depth = stats.successful_depth.max(path.len() + 1);
            let actual = actual.unwrap();
            assert_eq!(
                actual,
                expected_observation(model.schema(), &path, &edit, previous),
                "{path:?} {edit:?}"
            );
            phases::compare::<S>(&before, &old, &path, &edit, store.bytes(), model);
            check_frames::<S>(&before, &old, store.bytes(), model, &path, &edit, stats);
            let old_used = 12 + old.encode().unwrap().len();
            let new_used = 12 + model.encode().unwrap().len();
            let spare = old_used.max(new_used);
            if spare < before.len() {
                assert_eq!(
                    &store.bytes()[spare..before.len()],
                    &before[spare..],
                    "preserved spare"
                );
            }
            assert_eq!(
                u32::from_le_bytes(store.bytes()[8..12].try_into().unwrap()) as usize,
                new_used
            );
            if new_used < old_used {
                assert!(store.bytes()[new_used..old_used].iter().all(|b| *b == 0));
            }
        }
    }
    check::<S>(store, discriminator, model);
}

fn directed<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    discriminator: [u8; 8],
    model: &mut Model,
    stats: &mut Stats,
) {
    // Postorder keeps every initial child path alive until its own checks finish.
    let nodes = oracle::nodes(model.schema(), model.value());
    let mut entropy = Entropy(0x6469726563746564);
    for path in nodes {
        let (schema, value) = oracle::at(model.schema(), model.value(), &path);
        let (schema, value) = (schema.clone(), value.clone());
        let mut edits = vec![];
        match (&schema, &value) {
            (ModelSchema::List(child), Value::List(values)) => {
                for index in 0..=values.len() {
                    // Isolate each run so short live capacity cannot remove an
                    // original element or invalidate the next insertion index.
                    for count in [0, 1, 3] {
                        let edit = ModelEdit::ListInsert {
                            index,
                            values: (0..count)
                                .map(|_| oracle::sample(child, &mut entropy, false))
                                .collect(),
                        };
                        let mut probe = model.clone();
                        let mut expected = probe.clone();
                        expected.apply(&path, edit.clone()).unwrap();
                        let mut bytes = store.bytes().to_vec();
                        bytes.resize(bytes.len().max(12 + expected.encode().unwrap().len()), 0xa5);
                        execute::<S>(
                            &mut SliceStore::new(&mut bytes),
                            discriminator,
                            &mut probe,
                            path.clone(),
                            edit,
                            stats,
                        );
                    }
                    edits.push((
                        path.clone(),
                        ModelEdit::ListInsert {
                            index,
                            values: vec![oracle::sample(child, &mut entropy, false)],
                        },
                    ));
                    edits.push((path.clone(), ModelEdit::ListRemove(index)));
                }
                for index in 0..values.len() {
                    let mut child_path = path.clone();
                    child_path.push(Segment::Index(index));
                    edits.push((
                        child_path,
                        ModelEdit::Set(oracle::sample(child, &mut entropy, false)),
                    ));
                }
                edits.push((path.clone(), ModelEdit::Clear));
                edits.push((path.clone(), ModelEdit::ListPop));
                for index in 0..3 {
                    edits.push((
                        path.clone(),
                        ModelEdit::ListInsert {
                            index,
                            values: vec![oracle::sample(child, &mut entropy, false)],
                        },
                    ));
                }
                edits.push((path.clone(), ModelEdit::ListRemove(1)));
                edits.push((path.clone(), ModelEdit::ListPop));
                edits.push((path.clone(), ModelEdit::ListTruncate(0)));
                edits.push((path.clone(), ModelEdit::ListTruncate(usize::MAX)));
                edits.push((path.clone(), ModelEdit::ListRemove(0)));
                edits.push((
                    path.clone(),
                    ModelEdit::ListInsert {
                        index: 1,
                        values: vec![oracle::sample(child, &mut entropy, false)],
                    },
                ));
            }
            (ModelSchema::Map(key_schema, child), Value::Map(values)) => {
                let mut absent = oracle::key(key_schema, &mut entropy);
                while values.contains_key(&absent) {
                    absent = oracle::key(key_schema, &mut entropy);
                }
                edits.push((path.clone(), ModelEdit::MapRemove(absent.clone())));
                for key in values.keys().chain(std::iter::once(&absent)) {
                    for _ in 0..2 {
                        edits.push((
                            path.clone(),
                            ModelEdit::MapInsert {
                                key: key.clone(),
                                value: oracle::sample(child, &mut entropy, false),
                            },
                        ));
                    }
                }
                edits.push((path.clone(), ModelEdit::MapRemove(absent.clone())));
                edits.push((path.clone(), ModelEdit::Clear));
                // Force 0 -> 1 -> 2 -> 1 -> 0 even when random keys collide.
                for key in values.keys() {
                    edits.push((
                        path.clone(),
                        ModelEdit::MapInsert {
                            key: key.clone(),
                            value: oracle::sample(child, &mut entropy, false),
                        },
                    ));
                }
                for key in values.keys() {
                    edits.push((path.clone(), ModelEdit::MapRemove(key.clone())));
                }
                edits.push((path.clone(), ModelEdit::MapRemove(absent)));
            }
            (ModelSchema::Option(child), _) => {
                edits.push((path.clone(), ModelEdit::Clear));
                let mut missing = path.clone();
                missing.push(Segment::Some);
                edits.push((
                    missing,
                    ModelEdit::Set(oracle::sample(child, &mut entropy, false)),
                ));
                edits.push((
                    path.clone(),
                    ModelEdit::Set(Value::Option(Some(Box::new(oracle::sample(
                        child,
                        &mut entropy,
                        true,
                    ))))),
                ));
                edits.push((path.clone(), ModelEdit::Set(Value::Option(None))));
            }
            (ModelSchema::Str, _) => {
                for text in ["", "a", "é🦀", "xxxxxx", "x", ""] {
                    edits.push((path.clone(), ModelEdit::Set(Value::Str(text.into()))));
                }
                edits.push((path.clone(), ModelEdit::StringPush("\0é🦀".into())));
            }
            _ => edits.push((
                path.clone(),
                ModelEdit::Set(oracle::sample(&schema, &mut entropy, false)),
            )),
        }
        for (path, edit) in edits {
            execute::<S>(store, discriminator, model, path, edit, stats);
        }
    }
}

fn poison_control<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    discriminator: [u8; 8],
    model: &Model,
    stats: &mut Stats,
) {
    let before = store.bytes().to_vec();
    store.set_poisoned(true);
    let error = apply::<S>(
        store,
        discriminator,
        &[Segment::Field(0)],
        &ModelEdit::Clear,
    )
    .unwrap_err();
    assert_eq!(error, ErrorKind::Poisoned.into());
    assert_eq!(store.bytes(), before);
    assert!(store.is_poisoned());
    Edit::load::<S>(store, discriminator).unwrap();
    check::<S>(store, discriminator, model);
    stats.poison_controls += 1;
}

fn execute_v4<S: Bridge + blubber::RootSchema>(
    store: &mut dyn Backend,
    discriminator: [u8; 8],
    model: &mut Model,
    path: &[Segment],
    edit: &v4::V4Edit,
    stats: &mut Stats,
) {
    stats.v4_edits += 1;
    let before = store.bytes().to_vec();
    let old = model.clone();
    let expected = v4::apply_model(model, path, edit);
    let mut trace = v4::V4Trace::default();
    let actual = Edit::load_trusted::<S>(store, discriminator)
        .and_then(|root| S::v4(blubber::raw::project::<S>(root), path, edit, &mut trace));
    match expected {
        v4::V4Expected::Ok {
            removed,
            expected_list_visited,
            expected_map_visited,
            keep_all,
        } => {
            assert_eq!(actual, Ok(removed), "v4 ok mismatch: {path:?} {edit:?}");
            assert!(!store.is_poisoned(), "v4 ok must not poison");
            assert_eq!(trace.list_visited, expected_list_visited);
            assert_eq!(trace.map_visited, expected_map_visited);
            if keep_all {
                assert_eq!(
                    store.bytes(),
                    before,
                    "v4 keep-all / empty remove_range must write zero bytes: {path:?} {edit:?}"
                );
            }
            let old_used = 12 + old.encode().unwrap().len();
            let new_used = 12 + model.encode().unwrap().len();
            assert_eq!(
                u32::from_le_bytes(store.bytes()[8..12].try_into().unwrap()) as usize,
                new_used
            );
            let spare = old_used.max(new_used);
            if spare < before.len() {
                assert_eq!(
                    &store.bytes()[spare..before.len()],
                    &before[spare..],
                    "v4 preserved spare"
                );
            }
            if new_used < old_used {
                assert!(
                    store.bytes()[new_used..old_used].iter().all(|b| *b == 0),
                    "v4 zeroed shrunk tail"
                );
            }
            for (from, to) in v4::frames(old.schema(), old.value(), path, edit) {
                let old_region = region::<S>(&before, &old, &from);
                let new_region = region::<S>(store.bytes(), model, &to);
                assert_eq!(
                    store.bytes()[new_region.clone()],
                    before[old_region.clone()],
                    "v4 untouched subtree {from:?} -> {to:?}"
                );
                stats.frames += 1;
                stats.moved_frames += usize::from(old_region.start != new_region.start);
            }
            check::<S>(store, discriminator, model);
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
                "v4 err mismatch {path:?} {edit:?}: expected {kind:?}, got {err:?}"
            );
            assert_eq!(trace.list_visited, expected_list_visited);
            assert_eq!(trace.map_visited, expected_map_visited);
            assert_eq!(
                store.is_poisoned(),
                expected_poison,
                "v4 poison mismatch: {path:?} {edit:?}"
            );
            if expected_poison {
                stats.v4_poison_controls += 1;
                assert_eq!(
                    &store.bytes()[..12],
                    &before[..12],
                    "v4 poisoned retain must not publish header"
                );
                let follow_up = Edit::load_trusted::<S>(store, discriminator);
                assert_eq!(
                    follow_up.err(),
                    Some(ErrorKind::Poisoned.into()),
                    "v4 sticky poison must block subsequent lazy load"
                );
            } else {
                assert_eq!(
                    store.bytes(),
                    before,
                    "v4 pre-write error must not write bytes: {path:?} {edit:?}"
                );
                check::<S>(store, discriminator, model);
            }
            stats.errors += 1;
        }
    }
}

fn directed_v4<S: Bridge + blubber::RootSchema>(
    store: &dyn Backend,
    discriminator: [u8; 8],
    model: &Model,
    stats: &mut Stats,
) {
    for path in v4::collection_paths(model.schema(), model.value()) {
        let (schema, value) = oracle::at(model.schema(), model.value(), &path);
        for edit in v4::directed_edits(schema, value) {
            let mut bytes = store.bytes().to_vec();
            let mut clone_model = model.clone();
            let mut slice = SliceStore::new(&mut bytes);
            execute_v4::<S>(
                &mut slice,
                discriminator,
                &mut clone_model,
                &path,
                &edit,
                stats,
            );
        }
    }
}

fn history<S: Bridge + blubber::RootSchema>(
    id: usize,
    discriminator: [u8; 8],
    initial: u64,
    commands: &[Command],
    prelude: bool,
    stats: &mut Stats,
) {
    let schema = S::schema();
    let value = oracle::sample(&schema, &mut Entropy(initial), true);
    let model = Model::new(schema, value).unwrap();
    let used = 12 + model.encode().unwrap().len();
    let bytes = model
        .schema()
        .encode_account(discriminator, model.value(), used + 64)
        .unwrap();
    for relocating in [false, true] {
        let mut bytes = bytes.clone();
        bytes[used..].fill(0xa5);
        let mut model = model.clone();
        let mut slice;
        let mut vector;
        let store: &mut dyn Backend = if relocating {
            vector = VecStore::new(&mut bytes);
            &mut vector
        } else {
            slice = SliceStore::new(&mut bytes);
            &mut slice
        };
        check::<S>(store, discriminator, &model);
        poison_control::<S>(store, discriminator, &model, stats);
        if prelude {
            api_run::directed::<S>(store, discriminator, &model, stats);
            directed_v4::<S>(store, discriminator, &model, stats);
            directed::<S>(store, discriminator, &mut model, stats);
        }
        let initial_bytes = store.bytes().to_vec();
        let mut actions = vec![];
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for (i, command) in commands.iter().enumerate() {
                if command.kind & 0x80 != 0 {
                    let (path, edit) = api_oracle::action(model.schema(), model.value(), command);
                    actions.push(serde_json::json!({"api_command": [command.selector, command.kind, command.ordinal, command.data]}));
                    api_run::execute::<S>(store, discriminator, &mut model, &path, &edit, stats);
                    continue;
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
                        actions.push(serde_json::json!({"v4_command": [command.selector, command.kind, command.ordinal, command.data]}));
                        if matches!(
                            edit,
                            v4::V4Edit::Retain {
                                fail_at: Some(_),
                                ..
                            }
                        ) {
                            // Failing try_retain may intentionally arm sticky poison; run on an isolated clone.
                            let mut probe_bytes = store.bytes().to_vec();
                            let mut probe_model = model.clone();
                            let mut probe_store = SliceStore::new(&mut probe_bytes);
                            execute_v4::<S>(
                                &mut probe_store,
                                discriminator,
                                &mut probe_model,
                                &path,
                                &edit,
                                stats,
                            );
                        } else {
                            execute_v4::<S>(store, discriminator, &mut model, &path, &edit, stats);
                        }
                        continue;
                    }
                }
                let (path, edit) = oracle::action(model.schema(), model.value(), command);
                actions.push(persistence::encode(model.schema(), &path, &edit));
                execute::<S>(store, discriminator, &mut model, path, edit, stats);
                if relocating && i % 16 == 0 {
                    let used = (12 + model.encode().unwrap().len()) as u32;
                    store.reserve(used, 1).unwrap();
                    let old_address = store.bytes().as_ptr() as usize;
                    assert!(store.shrink_to_fit(used).unwrap());
                    assert_ne!(store.bytes().as_ptr() as usize, old_address);
                    stats.relocations += 1;
                    check::<S>(store, discriminator, &model);
                }
            }
        }));
        if let Err(failure) = outcome {
            persistence::save(id, model.schema(), &initial_bytes, relocating, &actions);
            std::panic::resume_unwind(failure);
        }
    }
}

fn replay<S: Bridge + blubber::RootSchema>(id: usize, discriminator: [u8; 8], stats: &mut Stats) {
    let mut tapes: Vec<_> = std::fs::read_dir(persistence::directory())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(&format!("fixture-{id:02}"))
        })
        .collect();
    tapes.sort();
    for path in tapes {
        let tape: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(tape["version"], 1);
        assert_eq!(tape["schema"], format!("{:?}", S::schema()));
        let mut bytes: Vec<u8> = serde_json::from_value(tape["initial"].clone()).unwrap();
        let initial = S::schema().decode_account(discriminator, &bytes).unwrap();
        let mut model = Model::new(S::schema(), initial.value).unwrap();
        let mut vector;
        let mut slice;
        let store: &mut dyn Backend = if tape["relocating"].as_bool().unwrap() {
            vector = VecStore::new(&mut bytes);
            &mut vector
        } else {
            slice = SliceStore::new(&mut bytes);
            &mut slice
        };
        check::<S>(store, discriminator, &model);
        for (i, action) in tape["actions"].as_array().unwrap().iter().enumerate() {
            if let Some(command) = action.get("api_command") {
                let command = Command {
                    selector: command[0].as_u64().unwrap() as u16,
                    kind: command[1].as_u64().unwrap() as u8,
                    ordinal: command[2].as_u64().unwrap() as u16,
                    data: serde_json::from_value(command[3].clone()).unwrap(),
                };
                let (path, edit) = api_oracle::action(model.schema(), model.value(), &command);
                api_run::execute::<S>(store, discriminator, &mut model, &path, &edit, stats);
                continue;
            }
            if let Some(command) = action.get("v4_command") {
                let selector = command[0].as_u64().unwrap() as u16;
                let kind = command[1].as_u64().unwrap() as u8;
                let ordinal = command[2].as_u64().unwrap() as u16;
                let data: Vec<u8> = serde_json::from_value(command[3].clone()).unwrap();
                if let Some((path, edit)) = v4::action(
                    model.schema(),
                    model.value(),
                    selector,
                    kind & 0x3f,
                    ordinal,
                    &data,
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
                        execute_v4::<S>(
                            &mut probe_store,
                            discriminator,
                            &mut probe_model,
                            &path,
                            &edit,
                            stats,
                        );
                    } else {
                        execute_v4::<S>(store, discriminator, &mut model, &path, &edit, stats);
                    }
                }
                continue;
            }
            let (path, edit) = persistence::decode(model.schema(), action);
            assert_eq!(persistence::encode(model.schema(), &path, &edit), *action);
            execute::<S>(store, discriminator, &mut model, path, edit, stats);
            if tape["relocating"].as_bool().unwrap() && i % 16 == 0 {
                let used = (12 + model.encode().unwrap().len()) as u32;
                store.reserve(used, 1).unwrap();
                store.shrink_to_fit(used).unwrap();
                check::<S>(store, discriminator, &model);
            }
        }
    }
}

fn fixture_encoding<S: Bridge + blubber::RootSchema>(id: usize, discriminator: [u8; 8]) -> String {
    use std::fmt::Write;

    let schema = S::schema();
    let value = oracle::sample(&schema, &mut Entropy(id as u64), true);
    let arena = bumpalo::Bump::new();
    let init = S::borrowed(&value, &arena);
    let len = 12 + S::measure(&init).unwrap() as usize;
    let mut bytes = vec![0; len];
    let mut store = SliceStore::new(&mut bytes);
    Edit::initialize::<S>(&mut store, discriminator, init)
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(
        bytes,
        schema.encode_account(discriminator, &value, len).unwrap(),
        "fixture {id}"
    );
    let mut row = format!("{id:02} ");
    for byte in bytes {
        write!(row, "{byte:02x}").unwrap();
    }
    row
}

fn run_fixture<S: Bridge + blubber::RootSchema>(id: usize, discriminator: [u8; 8]) {
    let stats = std::cell::RefCell::new(Stats::default());
    replay::<S>(id, discriminator, &mut stats.borrow_mut());
    history::<S>(
        id,
        discriminator,
        id as u64,
        &[],
        true,
        &mut stats.borrow_mut(),
    );
    let commands = prop::collection::vec(
        (
            any::<u16>(),
            any::<u8>(),
            any::<u16>(),
            prop::collection::vec(any::<u8>(), 0..24),
        )
            .prop_map(|(selector, kind, ordinal, data)| Command {
                selector,
                kind,
                ordinal,
                data,
            }),
        0..97,
    );
    let strategy = (any::<u64>(), commands);
    let seeds = std::env::var("BLUBBER_DIFFERENTIAL_SEEDS")
        .map(|value| {
            value
                .split(',')
                .map(|seed| {
                    seed.trim()
                        .parse::<u64>()
                        .expect("decimal u64 differential seed")
                })
                .collect()
        })
        .unwrap_or_else(|_| SEEDS.to_vec());
    let cases = std::env::var("BLUBBER_DIFFERENTIAL_CASES")
        .map(|value| {
            value
                .parse::<u32>()
                .expect("positive u32 differential cases")
        })
        .unwrap_or(CASES);
    assert!(cases > 0 && !seeds.is_empty());
    for seed in seeds {
        let mut expanded = [0; 32];
        for chunk in expanded.as_chunks_mut::<8>().0 {
            chunk.copy_from_slice(&seed.to_le_bytes());
        }
        let config = Config {
            cases,
            source_file: Some(file!()),
            failure_persistence: Some(Box::new(FileFailurePersistence::Direct(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/differential/proptest-regressions.txt"
            )))),
            max_shrink_iters: 512,
            ..Config::default()
        };
        let mut runner =
            TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, &expanded));
        runner
            .run(&strategy, |(initial, commands)| {
                history::<S>(
                    id,
                    discriminator,
                    initial,
                    &commands,
                    false,
                    &mut stats.borrow_mut(),
                );
                Ok(())
            })
            .unwrap_or_else(|error| panic!("fixture {id}, seed {seed:#018x}: {error}"));
    }
    let stats = stats.into_inner();
    assert!(stats.capacity_controls > 0 && stats.errors > 0 && stats.poison_controls > 0);
    assert!(stats.api_edits > 0 && stats.callback_errors > 0 && stats.v4_edits > 0);
    assert!(stats.moved_frames > 0 && stats.relocations > 0);
    if id % 8 == 7 {
        assert_eq!(stats.depth, 8);
        assert_eq!(stats.successful_depth, 8);
    }
    eprintln!("fixture {id:02}: {stats:?}");
}

fn detection_controls_for<S: Bridge + blubber::RootSchema>(discriminator: [u8; 8]) {
    let schema = S::schema();
    let value = oracle::sample(&schema, &mut Entropy(0), true);
    let old = Model::new(schema, value).unwrap();
    let before = old
        .schema()
        .encode_account(discriminator, old.value(), 4096)
        .unwrap();
    let path = vec![Segment::Field(0)];
    let edit = ModelEdit::StringPush("moves the suffix".into());
    let mut next = old.clone();
    next.apply(&path, edit.clone()).unwrap();
    let mut after = next
        .schema()
        .encode_account(discriminator, next.value(), 4096)
        .unwrap();
    let moved = region::<S>(&after, &next, &[Segment::Field(3)]);
    assert_ne!(
        moved.start,
        region::<S>(&before, &old, &[Segment::Field(3)]).start
    );
    after[moved.start + 4] ^= 1; // A changed u8 element remains structurally valid.
    View::load::<S>(&after, discriminator).unwrap();
    assert!(std::panic::catch_unwind(|| {
        check_frames::<S>(
            &before,
            &old,
            &after,
            &next,
            &path,
            &edit,
            &mut Stats::default(),
        );
    })
    .is_err());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check::<S>(&SliceStore::new(&mut after), discriminator, &next);
    }))
    .is_err());
}

include!(concat!(env!("OUT_DIR"), "/differential.rs"));

#[test]
fn generated_source_is_reproducible() {
    let source = generate::source();
    assert_eq!(
        source,
        include_str!(concat!(env!("OUT_DIR"), "/differential.rs"))
    );
    assert_eq!(source.matches("fn histories()").count(), 32);
    assert_eq!(source.matches("#![forbid(unsafe_code)]").count(), 32);
}

#[test]
fn frame_oracle_tracks_shifted_ordinals() {
    let schema = ModelSchema::List(Box::new(ModelSchema::Str));
    let value = Value::List(vec![Value::Str("a".into()), Value::Str("b".into())]);
    let edit = ModelEdit::ListInsert {
        index: 0,
        values: vec![Value::Str(String::new())],
    };
    assert_eq!(
        oracle::frames(&schema, &value, &[], &edit),
        vec![
            (vec![Segment::Index(0)], vec![Segment::Index(1)]),
            (vec![Segment::Index(1)], vec![Segment::Index(2)]),
        ]
    );
    let edit = ModelEdit::ListRemove(0);
    assert_eq!(
        oracle::frames(&schema, &value, &[], &edit),
        vec![(vec![Segment::Index(1)], vec![Segment::Index(0)]),]
    );
}

use crate::keyless_differential;

proptest! {
    #[test]
    fn keyless_rewrite_matches_keyed_current_keys(data in proptest::collection::vec(any::<u8>(), 0..128)) {
        keyless_differential::check(&data);
    }
}

// ---------------------------------------------------------------------------
// Pre-Fuzz Closure (O11 / #13 / V4): Floats, Padded Fixed Enums, FixedOption,
// and V4 remove_range / retain / try_retain differential suites.
// ---------------------------------------------------------------------------

mod float_differential {
    #![forbid(unsafe_code)]
    use super::*;

    #[blubber::schema(account, namespace = "diff:float-root")]
    struct FloatRoot {
        single: f32,
        double: f64,
        singles: List<f32>,
        doubles: List<f64>,
        table: Map<u16, f64>,
        maybe: Option<f32>,
        fixed_maybe: FixedOption<f64>,
        note: Str,
    }

    impl Bridge for FloatRoot {
        fn schema() -> ModelSchema {
            ModelSchema::Struct(vec![
                <f32 as Bridge>::schema(),
                <f64 as Bridge>::schema(),
                <List<f32> as Bridge>::schema(),
                <List<f64> as Bridge>::schema(),
                <Map<u16, f64> as Bridge>::schema(),
                <Option<f32> as Bridge>::schema(),
                <FixedOption<f64> as Bridge>::schema(),
                <Str as Bridge>::schema(),
            ])
        }
        fn owned(value: &Value) -> Self::Owned {
            let Value::Struct(f) = value else {
                panic!("FloatRoot value")
            };
            FloatRootOwned {
                single: f32::owned(&f[0]),
                double: f64::owned(&f[1]),
                singles: List::<f32>::owned(&f[2]),
                doubles: List::<f64>::owned(&f[3]),
                table: Map::<u16, f64>::owned(&f[4]),
                maybe: Option::<f32>::owned(&f[5]),
                fixed_maybe: FixedOption::<f64>::owned(&f[6]),
                note: Str::owned(&f[7]),
            }
        }
        fn value(v: Self::Owned) -> Value {
            Value::Struct(vec![
                f32::value(v.single),
                f64::value(v.double),
                List::<f32>::value(v.singles),
                List::<f64>::value(v.doubles),
                Map::<u16, f64>::value(v.table),
                Option::<f32>::value(v.maybe),
                FixedOption::<f64>::value(v.fixed_maybe),
                Str::value(v.note),
            ])
        }
        fn value_from_read(v: Self::Read<'_>) -> Value {
            Value::Struct(vec![
                f32::value_from_read(v.try_single().unwrap()),
                f64::value_from_read(v.try_double().unwrap()),
                List::<f32>::value_from_read(v.try_singles().unwrap()),
                List::<f64>::value_from_read(v.try_doubles().unwrap()),
                Map::<u16, f64>::value_from_read(v.try_table().unwrap()),
                Option::<f32>::value_from_read(v.try_maybe().unwrap()),
                FixedOption::<f64>::value_from_read(v.try_fixed_maybe().unwrap()),
                Str::value_from_read(v.try_note().unwrap()),
            ])
        }
        fn snapshot(h: &Self::Mut<'_>) -> blubber::Result<Value> {
            Ok(Value::Struct(vec![
                f32::value_from_read(h.try_single()?),
                f64::value_from_read(h.try_double()?),
                List::<f32>::value_from_read(h.try_singles()?),
                List::<f64>::value_from_read(h.try_doubles()?),
                Map::<u16, f64>::value_from_read(h.try_table()?),
                Option::<f32>::value_from_read(h.try_maybe()?),
                FixedOption::<f64>::value_from_read(h.try_fixed_maybe()?),
                Str::value_from_read(h.try_note()?),
            ]))
        }
        fn loan<'s>(h: &'s mut Self::Mut<'_>) -> Self::Mut<'s> {
            h.reborrow()
        }
        fn api(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &blubber_model::ApiEdit,
            calls: &mut blubber_model::Callbacks,
            dest: &mut Option<Vec<u8>>,
        ) -> blubber::Result<blubber_model::ApiReturn> {
            let (Segment::Field(i), rest) = path.split_first().expect("field path") else {
                panic!("field selection")
            };
            match i {
                0 => f32::api(h.single_mut(), rest, edit, calls, dest),
                1 => f64::api(h.double_mut(), rest, edit, calls, dest),
                2 => List::<f32>::api(h.singles_mut(), rest, edit, calls, dest),
                3 => List::<f64>::api(h.doubles_mut(), rest, edit, calls, dest),
                4 => Map::<u16, f64>::api(h.table_mut(), rest, edit, calls, dest),
                5 => Option::<f32>::api(h.maybe_mut(), rest, edit, calls, dest),
                6 => FixedOption::<f64>::api(h.fixed_maybe_mut(), rest, edit, calls, dest),
                7 => Str::api(h.note_mut(), rest, edit, calls, dest),
                _ => panic!("field ordinal"),
            }
        }
        fn v4(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &v4::V4Edit,
            trace: &mut v4::V4Trace,
        ) -> blubber::Result<usize> {
            let (Segment::Field(i), rest) = path.split_first().expect("field path") else {
                panic!("field selection")
            };
            match i {
                2 => List::<f32>::v4(h.singles_mut(), rest, edit, trace),
                3 => List::<f64>::v4(h.doubles_mut(), rest, edit, trace),
                4 => Map::<u16, f64>::v4(h.table_mut(), rest, edit, trace),
                5 => Option::<f32>::v4(h.maybe_mut(), rest, edit, trace),
                _ => panic!("v4 field ordinal"),
            }
        }
        fn removed(v: Option<Self::Removed>) -> Observed {
            Observed::Present(v.is_some())
        }
        fn borrowed<'a>(value: &'a Value, arena: &'a bumpalo::Bump) -> Self::Init<'a> {
            let Value::Struct(f) = value else {
                panic!("FloatRoot input")
            };
            FloatRootInit {
                single: f32::borrowed(&f[0], arena),
                double: f64::borrowed(&f[1], arena),
                singles: List::<f32>::borrowed(&f[2], arena),
                doubles: List::<f64>::borrowed(&f[3], arena),
                table: Map::<u16, f64>::borrowed(&f[4], arena),
                maybe: Option::<f32>::borrowed(&f[5], arena),
                fixed_maybe: FixedOption::<f64>::borrowed(&f[6], arena),
                note: Str::borrowed(&f[7], arena),
            }
        }
        fn apply(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &ModelEdit,
        ) -> blubber::Result<Observed> {
            let (Segment::Field(i), rest) = path.split_first().expect("field path") else {
                panic!("field selection")
            };
            match i {
                0 => f32::apply(h.single_mut(), rest, edit),
                1 => f64::apply(h.double_mut(), rest, edit),
                2 => List::<f32>::apply(h.singles_mut(), rest, edit),
                3 => List::<f64>::apply(h.doubles_mut(), rest, edit),
                4 => Map::<u16, f64>::apply(h.table_mut(), rest, edit),
                5 => Option::<f32>::apply(h.maybe_mut(), rest, edit),
                6 => FixedOption::<f64>::apply(h.fixed_maybe_mut(), rest, edit),
                7 => Str::apply(h.note_mut(), rest, edit),
                _ => panic!("field ordinal"),
            }
        }
    }

    #[test]
    fn histories() {
        run_fixture::<FloatRoot>(32, FloatRoot::DISCRIMINATOR);
    }

    #[test]
    fn edge_values_and_non_canonical_nan_corruption() {
        let schema = FloatRoot::schema();
        let initial = Value::Struct(vec![
            Value::F32(-0.0),
            Value::F64(f64::from_bits(0x7ff8_0000_0000_0000)),
            Value::List(vec![
                Value::F32(-0.0),
                Value::F32(f32::from_bits(0x7fc0_0000)),
                Value::F32(f32::NEG_INFINITY),
            ]),
            Value::List(vec![
                Value::F64(-0.0),
                Value::F64(f64::INFINITY),
                Value::F64(f64::from_bits(0x7ff8_0000_0000_0000)),
            ]),
            Value::Map(
                [
                    (blubber_model::Key::Unsigned(1), Value::F64(-0.0)),
                    (
                        blubber_model::Key::Unsigned(2),
                        Value::F64(f64::from_bits(0x7ff8_0000_0000_0000)),
                    ),
                ]
                .into(),
            ),
            Value::Option(Some(Box::new(Value::F32(f32::from_bits(0x7fc0_0000))))),
            Value::FixedOption(Some(Box::new(Value::F64(-0.0)))),
            Value::Str("float-sentinel".into()),
        ]);
        let bytes = schema
            .encode_account(FloatRoot::DISCRIMINATOR, &initial, 512)
            .unwrap();
        let loaded = FloatRoot::load(&bytes).unwrap();
        assert_eq!(loaded.try_single().unwrap().to_bits(), (-0.0f32).to_bits());
        assert_eq!(
            loaded.try_double().unwrap().to_bits(),
            0x7ff8_0000_0000_0000
        );
        assert_eq!(
            loaded
                .try_fixed_maybe()
                .unwrap()
                .into_inner()
                .unwrap()
                .to_bits(),
            (-0.0f64).to_bits()
        );

        // Encoding a non-canonical NaN via production mutator must canonicalize on wire.
        let mut edit_bytes = bytes.clone();
        let mut store = SliceStore::new(&mut edit_bytes);
        {
            let mut root = FloatRoot::load_checked_mut(&mut store).unwrap();
            root.single_mut().set(f32::from_bits(0xffc0_0001)).unwrap();
            root.double_mut()
                .set(f64::from_bits(0xfff8_0000_0000_0042))
                .unwrap();
        }
        assert_eq!(&store.bytes()[12..16], &0x7fc0_0000u32.to_le_bytes());
        assert_eq!(
            &store.bytes()[16..24],
            &0x7ff8_0000_0000_0000u64.to_le_bytes()
        );
        FloatRoot::load(store.bytes()).unwrap();
        schema
            .decode_account(FloatRoot::DISCRIMINATOR, store.bytes())
            .unwrap();

        // Corrupting `single` (offset 12..16) and `double` (16..24) and `fixed_maybe` (24..33: tag@24, f64@25..33)
        // with every non-canonical NaN class must match blubber-model::Error::InvalidFloat.
        for bad_f32 in [0xffc0_0000u32, 0x7f80_0001, 0x7fc0_0001, 0xffff_ffff] {
            let mut corrupted = bytes.clone();
            corrupted[12..16].copy_from_slice(&bad_f32.to_le_bytes());
            assert_eq!(
                schema.decode_account(FloatRoot::DISCRIMINATOR, &corrupted),
                Err(ModelError::InvalidFloat)
            );
            assert_eq!(
                FloatRoot::load(&corrupted).err(),
                Some(Error::new(ErrorKind::InvalidFloat, 12))
            );
        }
        for bad_f64 in [
            0xfff8_0000_0000_0000u64,
            0x7ff0_0000_0000_0001,
            0x7ff8_0000_0000_0001,
            0xffff_ffff_ffff_ffff,
        ] {
            let mut corrupted = bytes.clone();
            corrupted[16..24].copy_from_slice(&bad_f64.to_le_bytes());
            assert_eq!(
                schema.decode_account(FloatRoot::DISCRIMINATOR, &corrupted),
                Err(ModelError::InvalidFloat)
            );
            assert_eq!(
                FloatRoot::load(&corrupted).err(),
                Some(Error::new(ErrorKind::InvalidFloat, 16))
            );

            // Non-canonical NaN inside FixedOption<f64>::Some payload (tag=1 at 24, payload at 25..33).
            let mut corrupted_opt = bytes.clone();
            corrupted_opt[25..33].copy_from_slice(&bad_f64.to_le_bytes());
            assert_eq!(
                schema.decode_account(FloatRoot::DISCRIMINATOR, &corrupted_opt),
                Err(ModelError::InvalidFloat)
            );
            assert_eq!(
                FloatRoot::load(&corrupted_opt).err(),
                Some(Error::new(ErrorKind::InvalidFloat, 25))
            );
        }
    }
}

mod enum_and_padded_differential {
    #![forbid(unsafe_code)]
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
    #[repr(u8)]
    enum DiffSide {
        Bid(bool) = 3,
        Ask { active: bool } = 9,
    }

    impl Bridge for DiffSide {
        fn value_from_read(v: Self::Read<'_>) -> Value {
            Self::value(v)
        }
        fn snapshot(h: &Self::Mut<'_>) -> blubber::Result<Value> {
            h.try_get().map(Self::value)
        }
        fn loan<'s>(h: &'s mut Self::Mut<'_>) -> Self::Mut<'s> {
            h.reborrow()
        }
        fn schema() -> ModelSchema {
            ModelSchema::Enum {
                kind: EnumKind::Fixed,
                variants: vec![
                    EnumVariant {
                        tag: 3,
                        payload: Some(ModelSchema::Bool),
                    },
                    EnumVariant {
                        tag: 9,
                        payload: Some(ModelSchema::Bool),
                    },
                ],
            }
        }
        fn owned(value: &Value) -> Self {
            match value {
                Value::Enum {
                    tag: 3,
                    payload: Some(p),
                } => Self::Bid(bool::owned(p)),
                Value::Enum {
                    tag: 9,
                    payload: Some(p),
                } => Self::Ask {
                    active: bool::owned(p),
                },
                _ => panic!("DiffSide value"),
            }
        }
        fn value(v: Self) -> Value {
            match v {
                Self::Bid(b) => Value::Enum {
                    tag: 3,
                    payload: Some(Box::new(Value::Bool(b))),
                },
                Self::Ask { active } => Value::Enum {
                    tag: 9,
                    payload: Some(Box::new(Value::Bool(active))),
                },
            }
        }
        fn borrowed<'a>(value: &'a Value, _arena: &'a bumpalo::Bump) -> Self::Init<'a> {
            Self::owned(value)
        }
        fn removed(v: Option<Self::Removed>) -> Observed {
            Observed::Old(v.map(Self::value))
        }
        fn apply(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &ModelEdit,
        ) -> blubber::Result<Observed> {
            assert!(path.is_empty());
            let ModelEdit::Set(v) = edit else {
                panic!("DiffSide edit")
            };
            h.set(Self::owned(v))?;
            Ok(Observed::Unit)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, blubber::Fixed)]
    #[blubber(padded)]
    #[repr(u8)]
    enum DiffPadded {
        Empty = 0,
        Flag(bool) = 1,
        Price(f32) = 2,
        Opt(FixedOption<u32>) = 5,
    }

    impl Bridge for DiffPadded {
        fn value_from_read(v: Self::Read<'_>) -> Value {
            Self::value(v)
        }
        fn snapshot(h: &Self::Mut<'_>) -> blubber::Result<Value> {
            h.try_get().map(Self::value)
        }
        fn loan<'s>(h: &'s mut Self::Mut<'_>) -> Self::Mut<'s> {
            h.reborrow()
        }
        fn schema() -> ModelSchema {
            ModelSchema::Enum {
                kind: EnumKind::PaddedFixed,
                variants: vec![
                    EnumVariant {
                        tag: 0,
                        payload: None,
                    },
                    EnumVariant {
                        tag: 1,
                        payload: Some(ModelSchema::Bool),
                    },
                    EnumVariant {
                        tag: 2,
                        payload: Some(ModelSchema::F32),
                    },
                    EnumVariant {
                        tag: 5,
                        payload: Some(FixedOption::<u32>::schema()),
                    },
                ],
            }
        }
        fn owned(value: &Value) -> Self {
            match value {
                Value::Enum {
                    tag: 0,
                    payload: None,
                } => Self::Empty,
                Value::Enum {
                    tag: 1,
                    payload: Some(p),
                } => Self::Flag(bool::owned(p)),
                Value::Enum {
                    tag: 2,
                    payload: Some(p),
                } => Self::Price(f32::owned(p)),
                Value::Enum {
                    tag: 5,
                    payload: Some(p),
                } => Self::Opt(FixedOption::<u32>::owned(p)),
                _ => panic!("DiffPadded value"),
            }
        }
        fn value(v: Self) -> Value {
            match v {
                Self::Empty => Value::Enum {
                    tag: 0,
                    payload: None,
                },
                Self::Flag(b) => Value::Enum {
                    tag: 1,
                    payload: Some(Box::new(Value::Bool(b))),
                },
                Self::Price(p) => Value::Enum {
                    tag: 2,
                    payload: Some(Box::new(Value::F32(p))),
                },
                Self::Opt(o) => Value::Enum {
                    tag: 5,
                    payload: Some(Box::new(FixedOption::<u32>::value(o))),
                },
            }
        }
        fn borrowed<'a>(value: &'a Value, _arena: &'a bumpalo::Bump) -> Self::Init<'a> {
            Self::owned(value)
        }
        fn removed(v: Option<Self::Removed>) -> Observed {
            Observed::Old(v.map(Self::value))
        }
        fn apply(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &ModelEdit,
        ) -> blubber::Result<Observed> {
            assert!(path.is_empty());
            let ModelEdit::Set(v) = edit else {
                panic!("DiffPadded edit")
            };
            h.set(Self::owned(v))?;
            Ok(Observed::Unit)
        }
    }

    #[blubber::schema]
    #[repr(u8)]
    enum DiffOrder {
        Idle = 0,
        Queued(u16) = 1,
        Quoted(f64) = 2,
        Filled { count: u8, note: Str } = 255,
    }

    impl Bridge for DiffOrder {
        fn value_from_read(v: Self::Read<'_>) -> Value {
            match v {
                DiffOrderRef::Idle => Value::Enum {
                    tag: 0,
                    payload: None,
                },
                DiffOrderRef::Queued(n) => Value::Enum {
                    tag: 1,
                    payload: Some(Box::new(u16::value(n))),
                },
                DiffOrderRef::Quoted(x) => Value::Enum {
                    tag: 2,
                    payload: Some(Box::new(f64::value(x))),
                },
                DiffOrderRef::Filled(f) => Value::Enum {
                    tag: 255,
                    payload: Some(Box::new(Value::Struct(vec![
                        u8::value(f.try_count().unwrap()),
                        Str::value_from_read(f.try_note().unwrap()),
                    ]))),
                },
            }
        }
        fn snapshot(h: &Self::Mut<'_>) -> blubber::Result<Value> {
            h.try_get().map(Self::value_from_read)
        }
        fn loan<'s>(h: &'s mut Self::Mut<'_>) -> Self::Mut<'s> {
            h.reborrow()
        }
        fn schema() -> ModelSchema {
            ModelSchema::Enum {
                kind: EnumKind::Variable,
                variants: vec![
                    EnumVariant {
                        tag: 0,
                        payload: None,
                    },
                    EnumVariant {
                        tag: 1,
                        payload: Some(u16::schema()),
                    },
                    EnumVariant {
                        tag: 2,
                        payload: Some(f64::schema()),
                    },
                    EnumVariant {
                        tag: 255,
                        payload: Some(ModelSchema::Struct(vec![u8::schema(), Str::schema()])),
                    },
                ],
            }
        }
        fn owned(value: &Value) -> Self::Owned {
            match value {
                Value::Enum {
                    tag: 0,
                    payload: None,
                } => DiffOrderOwned::Idle,
                Value::Enum {
                    tag: 1,
                    payload: Some(p),
                } => DiffOrderOwned::Queued(u16::owned(p)),
                Value::Enum {
                    tag: 2,
                    payload: Some(p),
                } => DiffOrderOwned::Quoted(f64::owned(p)),
                Value::Enum {
                    tag: 255,
                    payload: Some(p),
                } => {
                    let Value::Struct(f) = p.as_ref() else {
                        panic!("DiffOrder::Filled struct")
                    };
                    DiffOrderOwned::Filled {
                        count: u8::owned(&f[0]),
                        note: Str::owned(&f[1]),
                    }
                }
                _ => panic!("DiffOrder value"),
            }
        }
        fn value(v: Self::Owned) -> Value {
            match v {
                DiffOrderOwned::Idle => Value::Enum {
                    tag: 0,
                    payload: None,
                },
                DiffOrderOwned::Queued(n) => Value::Enum {
                    tag: 1,
                    payload: Some(Box::new(u16::value(n))),
                },
                DiffOrderOwned::Quoted(x) => Value::Enum {
                    tag: 2,
                    payload: Some(Box::new(f64::value(x))),
                },
                DiffOrderOwned::Filled { count, note } => Value::Enum {
                    tag: 255,
                    payload: Some(Box::new(Value::Struct(vec![
                        u8::value(count),
                        Str::value(note),
                    ]))),
                },
            }
        }
        fn borrowed<'a>(value: &'a Value, arena: &'a bumpalo::Bump) -> Self::Init<'a> {
            match value {
                Value::Enum {
                    tag: 0,
                    payload: None,
                } => DiffOrderInit::Idle,
                Value::Enum {
                    tag: 1,
                    payload: Some(p),
                } => DiffOrderInit::Queued(u16::borrowed(p, arena)),
                Value::Enum {
                    tag: 2,
                    payload: Some(p),
                } => DiffOrderInit::Quoted(f64::borrowed(p, arena)),
                Value::Enum {
                    tag: 255,
                    payload: Some(p),
                } => {
                    let Value::Struct(f) = p.as_ref() else {
                        panic!("DiffOrder::Filled input")
                    };
                    DiffOrderInit::Filled {
                        count: u8::borrowed(&f[0], arena),
                        note: Str::borrowed(&f[1], arena),
                    }
                }
                _ => panic!("DiffOrder input"),
            }
        }
        fn removed(v: Option<Self::Removed>) -> Observed {
            Observed::Present(v.is_some())
        }
        fn apply(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &ModelEdit,
        ) -> blubber::Result<Observed> {
            if let Some((Segment::Variant(tag), rest)) = path.split_first() {
                return match *tag {
                    1 => u16::apply(h.queued_mut()?, rest, edit),
                    2 => f64::apply(h.quoted_mut()?, rest, edit),
                    255 => {
                        let (Segment::Field(i), field_rest) =
                            rest.split_first().expect("filled field")
                        else {
                            panic!("filled field segment")
                        };
                        let mut filled = h.filled_mut()?;
                        match i {
                            0 => u8::apply(filled.count_mut(), field_rest, edit),
                            1 => Str::apply(filled.note_mut(), field_rest, edit),
                            _ => panic!("filled field ordinal"),
                        }
                    }
                    _ => panic!("unexpected variant path {tag}"),
                };
            }
            assert!(path.is_empty());
            let ModelEdit::Set(val) = edit else {
                panic!("DiffOrder edit")
            };
            let arena = bumpalo::Bump::new();
            h.set(Self::borrowed(val, &arena))?;
            Ok(Observed::Unit)
        }
    }

    #[blubber::schema(account, namespace = "diff:enum-padded-root")]
    struct EnumPaddedRoot {
        side: DiffSide,
        padded: DiffPadded,
        opt_f32: FixedOption<f32>,
        opt_bool: FixedOption<bool>,
        order: DiffOrder,
        padded_list: List<DiffPadded>,
        opt_map: Map<u16, FixedOption<bool>>,
        order_map: Map<u8, DiffOrder>,
        tail: Str,
    }

    impl Bridge for EnumPaddedRoot {
        fn schema() -> ModelSchema {
            ModelSchema::Struct(vec![
                DiffSide::schema(),
                DiffPadded::schema(),
                FixedOption::<f32>::schema(),
                FixedOption::<bool>::schema(),
                DiffOrder::schema(),
                List::<DiffPadded>::schema(),
                Map::<u16, FixedOption<bool>>::schema(),
                Map::<u8, DiffOrder>::schema(),
                Str::schema(),
            ])
        }
        fn owned(value: &Value) -> Self::Owned {
            let Value::Struct(f) = value else {
                panic!("EnumPaddedRoot value")
            };
            EnumPaddedRootOwned {
                side: DiffSide::owned(&f[0]),
                padded: DiffPadded::owned(&f[1]),
                opt_f32: FixedOption::<f32>::owned(&f[2]),
                opt_bool: FixedOption::<bool>::owned(&f[3]),
                order: DiffOrder::owned(&f[4]),
                padded_list: List::<DiffPadded>::owned(&f[5]),
                opt_map: Map::<u16, FixedOption<bool>>::owned(&f[6]),
                order_map: Map::<u8, DiffOrder>::owned(&f[7]),
                tail: Str::owned(&f[8]),
            }
        }
        fn value(v: Self::Owned) -> Value {
            Value::Struct(vec![
                DiffSide::value(v.side),
                DiffPadded::value(v.padded),
                FixedOption::<f32>::value(v.opt_f32),
                FixedOption::<bool>::value(v.opt_bool),
                DiffOrder::value(v.order),
                List::<DiffPadded>::value(v.padded_list),
                Map::<u16, FixedOption<bool>>::value(v.opt_map),
                Map::<u8, DiffOrder>::value(v.order_map),
                Str::value(v.tail),
            ])
        }
        fn value_from_read(v: Self::Read<'_>) -> Value {
            Value::Struct(vec![
                DiffSide::value_from_read(v.try_side().unwrap()),
                DiffPadded::value_from_read(v.try_padded().unwrap()),
                FixedOption::<f32>::value_from_read(v.try_opt_f32().unwrap()),
                FixedOption::<bool>::value_from_read(v.try_opt_bool().unwrap()),
                DiffOrder::value_from_read(v.try_order().unwrap()),
                List::<DiffPadded>::value_from_read(v.try_padded_list().unwrap()),
                Map::<u16, FixedOption<bool>>::value_from_read(v.try_opt_map().unwrap()),
                Map::<u8, DiffOrder>::value_from_read(v.try_order_map().unwrap()),
                Str::value_from_read(v.try_tail().unwrap()),
            ])
        }
        fn snapshot(h: &Self::Mut<'_>) -> blubber::Result<Value> {
            Ok(Value::Struct(vec![
                DiffSide::value_from_read(h.try_side()?),
                DiffPadded::value_from_read(h.try_padded()?),
                FixedOption::<f32>::value_from_read(h.try_opt_f32()?),
                FixedOption::<bool>::value_from_read(h.try_opt_bool()?),
                DiffOrder::value_from_read(h.try_order()?),
                List::<DiffPadded>::value_from_read(h.try_padded_list()?),
                Map::<u16, FixedOption<bool>>::value_from_read(h.try_opt_map()?),
                Map::<u8, DiffOrder>::value_from_read(h.try_order_map()?),
                Str::value_from_read(h.try_tail()?),
            ]))
        }
        fn loan<'s>(h: &'s mut Self::Mut<'_>) -> Self::Mut<'s> {
            h.reborrow()
        }
        fn api(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &blubber_model::ApiEdit,
            calls: &mut blubber_model::Callbacks,
            dest: &mut Option<Vec<u8>>,
        ) -> blubber::Result<blubber_model::ApiReturn> {
            let (Segment::Field(i), rest) = path.split_first().expect("field path") else {
                panic!("field selection")
            };
            match i {
                5 => List::<DiffPadded>::api(h.padded_list_mut(), rest, edit, calls, dest),
                6 => Map::<u16, FixedOption<bool>>::api(h.opt_map_mut(), rest, edit, calls, dest),
                7 => Map::<u8, DiffOrder>::api(h.order_map_mut(), rest, edit, calls, dest),
                _ => panic!("api field ordinal {i}"),
            }
        }
        fn v4(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &v4::V4Edit,
            trace: &mut v4::V4Trace,
        ) -> blubber::Result<usize> {
            let (Segment::Field(i), rest) = path.split_first().expect("field path") else {
                panic!("field selection")
            };
            match i {
                5 => List::<DiffPadded>::v4(h.padded_list_mut(), rest, edit, trace),
                6 => Map::<u16, FixedOption<bool>>::v4(h.opt_map_mut(), rest, edit, trace),
                7 => Map::<u8, DiffOrder>::v4(h.order_map_mut(), rest, edit, trace),
                _ => panic!("v4 field ordinal {i}"),
            }
        }
        fn removed(v: Option<Self::Removed>) -> Observed {
            Observed::Present(v.is_some())
        }
        fn borrowed<'a>(value: &'a Value, arena: &'a bumpalo::Bump) -> Self::Init<'a> {
            let Value::Struct(f) = value else {
                panic!("EnumPaddedRoot input")
            };
            EnumPaddedRootInit {
                side: DiffSide::borrowed(&f[0], arena),
                padded: DiffPadded::borrowed(&f[1], arena),
                opt_f32: FixedOption::<f32>::borrowed(&f[2], arena),
                opt_bool: FixedOption::<bool>::borrowed(&f[3], arena),
                order: DiffOrder::borrowed(&f[4], arena),
                padded_list: List::<DiffPadded>::borrowed(&f[5], arena),
                opt_map: Map::<u16, FixedOption<bool>>::borrowed(&f[6], arena),
                order_map: Map::<u8, DiffOrder>::borrowed(&f[7], arena),
                tail: Str::borrowed(&f[8], arena),
            }
        }
        fn apply(
            mut h: Self::Mut<'_>,
            path: &[Segment],
            edit: &ModelEdit,
        ) -> blubber::Result<Observed> {
            let (Segment::Field(i), rest) = path.split_first().expect("field path") else {
                panic!("field selection")
            };
            match i {
                0 => DiffSide::apply(h.side_mut(), rest, edit),
                1 => DiffPadded::apply(h.padded_mut(), rest, edit),
                2 => FixedOption::<f32>::apply(h.opt_f32_mut(), rest, edit),
                3 => FixedOption::<bool>::apply(h.opt_bool_mut(), rest, edit),
                4 => DiffOrder::apply(h.order_mut(), rest, edit),
                5 => List::<DiffPadded>::apply(h.padded_list_mut(), rest, edit),
                6 => Map::<u16, FixedOption<bool>>::apply(h.opt_map_mut(), rest, edit),
                7 => Map::<u8, DiffOrder>::apply(h.order_map_mut(), rest, edit),
                8 => Str::apply(h.tail_mut(), rest, edit),
                _ => panic!("field ordinal"),
            }
        }
    }

    #[test]
    fn histories() {
        run_fixture::<EnumPaddedRoot>(33, EnumPaddedRoot::DISCRIMINATOR);
    }

    #[test]
    fn padded_enum_and_fixed_option_corruption() {
        let schema = EnumPaddedRoot::schema();
        // Fixed prefix layout:
        // 12..14: side (2 B)
        // 14..20: padded (6 B: tag@14, payload+pad@15..20)
        // 20..25: opt_f32 (5 B: tag@20, f32/pad@21..25)
        // 25..27: opt_bool (2 B: tag@25, bool/pad@26)
        let make = |padded: Value, opt_f32: Value, opt_bool: Value| {
            let val = Value::Struct(vec![
                DiffSide::value(DiffSide::Bid(true)),
                padded,
                opt_f32,
                opt_bool,
                DiffOrder::value(DiffOrderOwned::Idle),
                Value::List(vec![]),
                Value::Map(Default::default()),
                Value::Map(Default::default()),
                Value::Str("ok".into()),
            ]);
            schema
                .encode_account(EnumPaddedRoot::DISCRIMINATOR, &val, 256)
                .unwrap()
        };

        // 1. Padded enum Empty: nonzero pad at each of offsets 15..20 -> InvalidPadding at exact byte.
        let empty = make(
            DiffPadded::value(DiffPadded::Empty),
            Value::FixedOption(None),
            Value::FixedOption(None),
        );
        for pad_off in 15..20 {
            let mut corrupted = empty.clone();
            corrupted[pad_off] = 0x55;
            assert_eq!(
                schema.decode_account(EnumPaddedRoot::DISCRIMINATOR, &corrupted),
                Err(ModelError::InvalidPadding)
            );
            assert_eq!(
                EnumPaddedRoot::load(&corrupted).err(),
                Some(Error::new(ErrorKind::InvalidPadding, pad_off as u32))
            );
        }

        // 2. FixedOption<f32>::None non-zero padding at offsets 21..25 -> InvalidPadding.
        for pad_off in 21..25 {
            let mut corrupted = empty.clone();
            corrupted[pad_off] = 0x01;
            assert_eq!(
                schema.decode_account(EnumPaddedRoot::DISCRIMINATOR, &corrupted),
                Err(ModelError::InvalidPadding)
            );
            assert_eq!(
                EnumPaddedRoot::load(&corrupted).err(),
                Some(Error::new(ErrorKind::InvalidPadding, pad_off as u32))
            );
        }

        // 3. FixedOption<bool>::None invalid tag (2) and non-zero padding (26).
        let mut bad_opt_tag = empty.clone();
        bad_opt_tag[25] = 2;
        assert_eq!(
            schema.decode_account(EnumPaddedRoot::DISCRIMINATOR, &bad_opt_tag),
            Err(ModelError::InvalidTag)
        );
        assert_eq!(
            EnumPaddedRoot::load(&bad_opt_tag).err(),
            Some(Error::new(ErrorKind::InvalidTag, 25))
        );
        let mut bad_opt_pad = empty.clone();
        bad_opt_pad[26] = 1;
        assert_eq!(
            schema.decode_account(EnumPaddedRoot::DISCRIMINATOR, &bad_opt_pad),
            Err(ModelError::InvalidPadding)
        );
        assert_eq!(
            EnumPaddedRoot::load(&bad_opt_pad).err(),
            Some(Error::new(ErrorKind::InvalidPadding, 26))
        );

        // 4. Active-before-pad precedence on DiffPadded::Flag (bad bool @ 15 AND bad pad @ 16 -> InvalidBool @ 15).
        let flag = make(
            DiffPadded::value(DiffPadded::Flag(true)),
            Value::FixedOption(None),
            Value::FixedOption(None),
        );
        let mut both_bad = flag.clone();
        both_bad[15] = 2;
        both_bad[16] = 0xff;
        assert_eq!(
            schema.decode_account(EnumPaddedRoot::DISCRIMINATOR, &both_bad),
            Err(ModelError::InvalidBool)
        );
        assert_eq!(
            EnumPaddedRoot::load(&both_bad).err(),
            Some(Error::new(ErrorKind::InvalidBool, 15))
        );

        // 5. Active-before-pad precedence on DiffPadded::Price (bad NaN @ 15..19 AND bad pad @ 19 -> InvalidFloat @ 15).
        let price = make(
            DiffPadded::value(DiffPadded::Price(-0.0)),
            Value::FixedOption(None),
            Value::FixedOption(None),
        );
        let mut bad_price_and_pad = price.clone();
        bad_price_and_pad[15..19].copy_from_slice(&0xffc0_0001u32.to_le_bytes());
        bad_price_and_pad[19] = 0x77;
        assert_eq!(
            schema.decode_account(EnumPaddedRoot::DISCRIMINATOR, &bad_price_and_pad),
            Err(ModelError::InvalidFloat)
        );
        assert_eq!(
            EnumPaddedRoot::load(&bad_price_and_pad).err(),
            Some(Error::new(ErrorKind::InvalidFloat, 15))
        );

        // 6. Padded enum invalid tag at 14.
        let mut bad_tag = empty.clone();
        bad_tag[14] = 99;
        assert_eq!(
            schema.decode_account(EnumPaddedRoot::DISCRIMINATOR, &bad_tag),
            Err(ModelError::InvalidTag)
        );
        assert_eq!(
            EnumPaddedRoot::load(&bad_tag).err(),
            Some(Error::new(ErrorKind::InvalidTag, 14))
        );
    }

    #[test]
    fn v4_retain_and_remove_range_all_layouts() {
        // Exercises all 4 collection layouts (fixed list, indexed list, fixed map, indexed map)
        // at lengths 0..=8 with every directed remove_range/retain/try_retain pattern plus
        // post-write sticky poison verification!
        let mut stats = Stats::default();
        let schema = EnumPaddedRoot::schema();
        let mut entropy = oracle::Entropy(0x7634_7265_7461_696e);
        for len in 0..=8usize {
            let padded_items: Vec<Value> = (0..len)
                .map(|_| oracle::sample(&DiffPadded::schema(), &mut entropy, false))
                .collect();
            let mut opt_entries = std::collections::BTreeMap::new();
            let mut order_entries = std::collections::BTreeMap::new();
            for i in 0..len {
                opt_entries.insert(
                    blubber_model::Key::Unsigned((i as u128) * 3 + 1),
                    oracle::sample(&FixedOption::<bool>::schema(), &mut entropy, false),
                );
                order_entries.insert(
                    blubber_model::Key::Unsigned((i as u128) * 5 + 2),
                    oracle::sample(&DiffOrder::schema(), &mut entropy, false),
                );
            }
            let value = Value::Struct(vec![
                DiffSide::value(DiffSide::Ask { active: true }),
                DiffPadded::value(DiffPadded::Price(1.5)),
                Value::FixedOption(Some(Box::new(Value::F32(-0.0)))),
                Value::FixedOption(None),
                DiffOrder::value(DiffOrderOwned::Filled {
                    count: len as u8,
                    note: "sibling".into(),
                }),
                Value::List(padded_items),
                Value::Map(opt_entries),
                Value::Map(order_entries),
                Value::Str("tail-frame-sentinel".into()),
            ]);
            let model = Model::new(schema.clone(), value).unwrap();
            let used = 12 + model.encode().unwrap().len();
            let mut bytes = schema
                .encode_account(EnumPaddedRoot::DISCRIMINATOR, model.value(), used + 64)
                .unwrap();
            bytes[used..].fill(0xa5);
            let store = SliceStore::new(&mut bytes);
            directed_v4::<EnumPaddedRoot>(
                &store,
                EnumPaddedRoot::DISCRIMINATOR,
                &model,
                &mut stats,
            );
        }
        assert!(stats.v4_edits > 100);
        assert!(
            stats.v4_poison_controls > 0,
            "expected post-write try_retain poison controls across layouts"
        );
    }
}
