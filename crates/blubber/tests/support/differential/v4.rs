//! Differential oracle and dispatch for V4 `remove_range`, `retain`, and `try_retain`.

#![forbid(unsafe_code)]

use core::ops::Bound;

use super::{Bridge, NativeKey};
use blubber::{ErrorKind, ListMut, MapMut, OptionMut};
use blubber_model::{Edit as ModelEdit, Key, Model, PathSegment as Segment, Schema, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RangeBound<T> {
    Unbounded,
    Included(T),
    Excluded(T),
}

impl<T: Copy> RangeBound<T> {
    fn to_core(&self) -> Bound<T> {
        match *self {
            Self::Unbounded => Bound::Unbounded,
            Self::Included(v) => Bound::Included(v),
            Self::Excluded(v) => Bound::Excluded(v),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum V4Edit {
    ListRemoveRange {
        start: RangeBound<usize>,
        end: RangeBound<usize>,
    },
    MapRemoveRange {
        start: RangeBound<Key>,
        end: RangeBound<Key>,
    },
    Retain {
        keep: Vec<bool>,
        try_mode: bool,
        fail_at: Option<usize>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct V4Trace {
    pub(crate) list_visited: Vec<Value>,
    pub(crate) map_visited: Vec<(Key, Value)>,
    pub(crate) skip_visited: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum V4Expected {
    Ok {
        removed: usize,
        expected_list_visited: Vec<Value>,
        expected_map_visited: Vec<(Key, Value)>,
        keep_all: bool,
    },
    Err {
        kind: ErrorKind,
        expected_poison: bool,
        expected_list_visited: Vec<Value>,
        expected_map_visited: Vec<(Key, Value)>,
    },
}

fn callback_error() -> blubber::Error {
    ErrorKind::InvalidPlan.into()
}

pub(super) fn option<T: Bridge>(
    handle: OptionMut<'_, T>,
    path: &[Segment],
    edit: &V4Edit,
    trace: &mut V4Trace,
) -> blubber::Result<usize> {
    let (Segment::Some, rest) = path.split_first().expect("option v4 path") else {
        panic!("option v4 segment")
    };
    T::v4(handle.some_mut()?, rest, edit, trace)
}

pub(super) fn list<T: Bridge>(
    mut handle: ListMut<'_, T>,
    path: &[Segment],
    edit: &V4Edit,
    trace: &mut V4Trace,
) -> blubber::Result<usize> {
    if let Some((Segment::Index(index), rest)) = path.split_first() {
        return T::v4(handle.at_mut(*index)?, rest, edit, trace);
    }
    assert!(path.is_empty());
    match edit {
        V4Edit::ListRemoveRange { start, end } => {
            handle.remove_range((start.to_core(), end.to_core()))
        }
        V4Edit::Retain {
            keep,
            try_mode,
            fail_at,
        } => {
            let mut idx = 0usize;
            if *try_mode || fail_at.is_some() {
                handle.try_retain(|item| {
                    if !trace.skip_visited {
                        trace.list_visited.push(T::value_from_read(item));
                    }
                    let current = idx;
                    idx += 1;
                    if *fail_at == Some(current) {
                        return Err(callback_error());
                    }
                    Ok(keep.get(current).copied().unwrap_or(false))
                })
            } else {
                handle.retain(|item| {
                    if !trace.skip_visited {
                        trace.list_visited.push(T::value_from_read(item));
                    }
                    let current = idx;
                    idx += 1;
                    keep.get(current).copied().unwrap_or(false)
                })
            }
        }
        V4Edit::MapRemoveRange { .. } => panic!("map remove_range dispatched to list"),
    }
}

pub(super) fn map<K: NativeKey, T: Bridge>(
    mut handle: MapMut<'_, K, T>,
    path: &[Segment],
    edit: &V4Edit,
    trace: &mut V4Trace,
) -> blubber::Result<usize> {
    if let Some((Segment::Key(key), rest)) = path.split_first() {
        return T::v4(handle.at_mut(&K::owned(key))?, rest, edit, trace);
    }
    assert!(path.is_empty());
    match edit {
        V4Edit::MapRemoveRange { start, end } => {
            let s = match start {
                RangeBound::Unbounded => Bound::Unbounded,
                RangeBound::Included(k) => Bound::Included(K::owned(k)),
                RangeBound::Excluded(k) => Bound::Excluded(K::owned(k)),
            };
            let e = match end {
                RangeBound::Unbounded => Bound::Unbounded,
                RangeBound::Included(k) => Bound::Included(K::owned(k)),
                RangeBound::Excluded(k) => Bound::Excluded(K::owned(k)),
            };
            handle.remove_range((s, e))
        }
        V4Edit::Retain {
            keep,
            try_mode,
            fail_at,
        } => {
            let mut idx = 0usize;
            if *try_mode || fail_at.is_some() {
                handle.try_retain(|key, item| {
                    if !trace.skip_visited {
                        trace
                            .map_visited
                            .push((K::value(key), T::value_from_read(item)));
                    }
                    let current = idx;
                    idx += 1;
                    if *fail_at == Some(current) {
                        return Err(callback_error());
                    }
                    Ok(keep.get(current).copied().unwrap_or(false))
                })
            } else {
                handle.retain(|key, item| {
                    if !trace.skip_visited {
                        trace
                            .map_visited
                            .push((K::value(key), T::value_from_read(item)));
                    }
                    let current = idx;
                    idx += 1;
                    keep.get(current).copied().unwrap_or(false)
                })
            }
        }
        V4Edit::ListRemoveRange { .. } => panic!("list remove_range dispatched to map"),
    }
}

fn select_value<'a>(
    mut schema: &'a Schema,
    mut value: &'a Value,
    path: &[Segment],
) -> (&'a Schema, &'a Value) {
    for segment in path {
        (schema, value) = match (segment, schema, value) {
            (Segment::Field(i), Schema::Struct(fields), Value::Struct(values)) => {
                (&fields[*i], &values[*i])
            }
            (Segment::Index(i), Schema::List(child), Value::List(values)) => {
                (child.as_ref(), &values[*i])
            }
            (Segment::Key(k), Schema::Map(_, child), Value::Map(entries)) => {
                (child.as_ref(), &entries[k])
            }
            (Segment::Some, Schema::Option(child), Value::Option(Some(v))) => {
                (child.as_ref(), v.as_ref())
            }
            (
                Segment::Variant(tag),
                Schema::Enum { variants, .. },
                Value::Enum {
                    tag: cur,
                    payload: Some(v),
                },
            ) => {
                assert_eq!(tag, cur);
                let variant = variants.iter().find(|var| var.tag == *tag).unwrap();
                (variant.payload.as_ref().unwrap(), v.as_ref())
            }
            _ => panic!("invalid v4 model path {segment:?}"),
        };
    }
    (schema, value)
}

/// Computes the independent `blubber-model` outcome for `edit` at `path` and
/// updates `model` when the operation succeeds.
pub(crate) fn apply_model(model: &mut Model, path: &[Segment], edit: &V4Edit) -> V4Expected {
    let (_schema, selected) = select_value(model.schema(), model.value(), path);
    let selected = selected.clone();
    match (selected, edit) {
        (Value::List(values), V4Edit::ListRemoveRange { start, end }) => {
            let first = match start {
                RangeBound::Unbounded => Some(0),
                RangeBound::Included(i) => Some(*i),
                RangeBound::Excluded(i) => i.checked_add(1),
            };
            let last = match end {
                RangeBound::Unbounded => Some(values.len()),
                RangeBound::Excluded(i) => Some(*i),
                RangeBound::Included(i) => i.checked_add(1),
            };
            let (Some(first), Some(last)) = (first, last) else {
                return V4Expected::Err {
                    kind: ErrorKind::IndexOutOfBounds,
                    expected_poison: false,
                    expected_list_visited: vec![],
                    expected_map_visited: vec![],
                };
            };
            if first > last || last > values.len() {
                return V4Expected::Err {
                    kind: ErrorKind::IndexOutOfBounds,
                    expected_poison: false,
                    expected_list_visited: vec![],
                    expected_map_visited: vec![],
                };
            }
            let removed = last - first;
            let mut next = values;
            next.drain(first..last);
            model
                .apply(path, ModelEdit::Set(Value::List(next)))
                .unwrap();
            V4Expected::Ok {
                removed,
                expected_list_visited: vec![],
                expected_map_visited: vec![],
                keep_all: removed == 0,
            }
        }
        (Value::Map(entries), V4Edit::MapRemoveRange { start, end }) => {
            let inverted = match (start, end) {
                (RangeBound::Included(a), RangeBound::Included(b))
                | (RangeBound::Included(a), RangeBound::Excluded(b))
                | (RangeBound::Excluded(a), RangeBound::Included(b)) => a > b,
                (RangeBound::Excluded(a), RangeBound::Excluded(b)) => a >= b,
                _ => false,
            };
            if inverted {
                return V4Expected::Err {
                    kind: ErrorKind::InvalidBoundary,
                    expected_poison: false,
                    expected_list_visited: vec![],
                    expected_map_visited: vec![],
                };
            }
            let in_range = |k: &Key| {
                let ge_start = match start {
                    RangeBound::Unbounded => true,
                    RangeBound::Included(a) => k >= a,
                    RangeBound::Excluded(a) => k > a,
                };
                let le_end = match end {
                    RangeBound::Unbounded => true,
                    RangeBound::Included(b) => k <= b,
                    RangeBound::Excluded(b) => k < b,
                };
                ge_start && le_end
            };
            let old_len = entries.len();
            let kept: std::collections::BTreeMap<Key, Value> =
                entries.into_iter().filter(|(k, _)| !in_range(k)).collect();
            let removed = old_len - kept.len();
            model.apply(path, ModelEdit::Set(Value::Map(kept))).unwrap();
            V4Expected::Ok {
                removed,
                expected_list_visited: vec![],
                expected_map_visited: vec![],
                keep_all: removed == 0,
            }
        }
        (Value::List(values), V4Edit::Retain { keep, fail_at, .. }) => {
            let mut visited = Vec::new();
            let mut kept = Vec::new();
            let mut saw_drop = false;
            let mut wrote = false;
            for (i, item) in values.iter().enumerate() {
                visited.push(item.clone());
                if *fail_at == Some(i) {
                    return V4Expected::Err {
                        kind: ErrorKind::InvalidPlan,
                        expected_poison: wrote,
                        expected_list_visited: visited,
                        expected_map_visited: vec![],
                    };
                }
                let keep_item = keep.get(i).copied().unwrap_or(false);
                if keep_item {
                    if saw_drop {
                        wrote = true;
                    }
                    kept.push(item.clone());
                } else {
                    saw_drop = true;
                }
            }
            let removed = values.len() - kept.len();
            model
                .apply(path, ModelEdit::Set(Value::List(kept)))
                .unwrap();
            V4Expected::Ok {
                removed,
                expected_list_visited: visited,
                expected_map_visited: vec![],
                keep_all: removed == 0,
            }
        }
        (Value::Map(entries), V4Edit::Retain { keep, fail_at, .. }) => {
            let mut visited = Vec::new();
            let mut kept = std::collections::BTreeMap::new();
            let mut saw_drop = false;
            let mut wrote = false;
            let old_len = entries.len();
            for (i, (k, v)) in entries.into_iter().enumerate() {
                visited.push((k.clone(), v.clone()));
                if *fail_at == Some(i) {
                    return V4Expected::Err {
                        kind: ErrorKind::InvalidPlan,
                        expected_poison: wrote,
                        expected_list_visited: vec![],
                        expected_map_visited: visited,
                    };
                }
                let keep_item = keep.get(i).copied().unwrap_or(false);
                if keep_item {
                    if saw_drop {
                        wrote = true;
                    }
                    kept.insert(k, v);
                } else {
                    saw_drop = true;
                }
            }
            let removed = old_len - kept.len();
            model.apply(path, ModelEdit::Set(Value::Map(kept))).unwrap();
            V4Expected::Ok {
                removed,
                expected_list_visited: vec![],
                expected_map_visited: visited,
                keep_all: removed == 0,
            }
        }
        _ => panic!("mismatched v4 edit and selected value"),
    }
}

/// Computes untouched logical subtree frame mappings `(old_path, new_path)` for
/// a successful `V4Edit`.
pub(crate) fn frames(
    schema: &Schema,
    value: &Value,
    path: &[Segment],
    edit: &V4Edit,
) -> Vec<(Vec<Segment>, Vec<Segment>)> {
    let mut output = vec![];
    let mut prefix = vec![];
    let (mut cur_schema, mut cur_value) = (schema, value);
    for selected in path {
        let kids = direct_children(cur_schema, cur_value);
        for (segment, _, _) in kids {
            if &segment != selected {
                let mut sibling = prefix.clone();
                sibling.push(segment);
                output.push((sibling.clone(), sibling));
            }
        }
        (cur_schema, cur_value) =
            select_value(cur_schema, cur_value, core::slice::from_ref(selected));
        prefix.push(selected.clone());
    }
    match (cur_value, edit) {
        (Value::List(values), V4Edit::ListRemoveRange { start, end }) => {
            let first = match start {
                RangeBound::Unbounded => 0,
                RangeBound::Included(i) => *i,
                RangeBound::Excluded(i) => i + 1,
            };
            let last = match end {
                RangeBound::Unbounded => values.len(),
                RangeBound::Excluded(i) => *i,
                RangeBound::Included(i) => i + 1,
            };
            let removed = last - first;
            for i in 0..values.len() {
                if i < first {
                    let mut p = prefix.clone();
                    p.push(Segment::Index(i));
                    output.push((p.clone(), p));
                } else if i >= last {
                    let mut old_p = prefix.clone();
                    old_p.push(Segment::Index(i));
                    let mut new_p = prefix.clone();
                    new_p.push(Segment::Index(i - removed));
                    output.push((old_p, new_p));
                }
            }
        }
        (Value::Map(entries), V4Edit::MapRemoveRange { start, end }) => {
            let in_range = |k: &Key| {
                let ge_start = match start {
                    RangeBound::Unbounded => true,
                    RangeBound::Included(a) => k >= a,
                    RangeBound::Excluded(a) => k > a,
                };
                let le_end = match end {
                    RangeBound::Unbounded => true,
                    RangeBound::Included(b) => k <= b,
                    RangeBound::Excluded(b) => k < b,
                };
                ge_start && le_end
            };
            for k in entries.keys() {
                if !in_range(k) {
                    let mut p = prefix.clone();
                    p.push(Segment::Key(k.clone()));
                    output.push((p.clone(), p));
                }
            }
        }
        (Value::List(values), V4Edit::Retain { keep, .. }) => {
            let mut next_idx = 0usize;
            for i in 0..values.len() {
                if keep.get(i).copied().unwrap_or(false) {
                    let mut old_p = prefix.clone();
                    old_p.push(Segment::Index(i));
                    let mut new_p = prefix.clone();
                    new_p.push(Segment::Index(next_idx));
                    output.push((old_p, new_p));
                    next_idx += 1;
                }
            }
        }
        (Value::Map(entries), V4Edit::Retain { keep, .. }) => {
            for (i, k) in entries.keys().enumerate() {
                if keep.get(i).copied().unwrap_or(false) {
                    let mut p = prefix.clone();
                    p.push(Segment::Key(k.clone()));
                    output.push((p.clone(), p));
                }
            }
        }
        _ => {}
    }
    output
}

fn direct_children<'a>(
    schema: &'a Schema,
    value: &'a Value,
) -> Vec<(Segment, &'a Schema, &'a Value)> {
    match (schema, value) {
        (Schema::Struct(fields), Value::Struct(values)) => fields
            .iter()
            .zip(values)
            .enumerate()
            .map(|(i, (s, v))| (Segment::Field(i), s, v))
            .collect(),
        (Schema::List(child), Value::List(values)) => values
            .iter()
            .enumerate()
            .map(|(i, v)| (Segment::Index(i), child.as_ref(), v))
            .collect(),
        (Schema::Map(_, child), Value::Map(values)) => values
            .iter()
            .map(|(k, v)| (Segment::Key(k.clone()), child.as_ref(), v))
            .collect(),
        (Schema::Option(child), Value::Option(Some(v))) => {
            vec![(Segment::Some, child.as_ref(), v.as_ref())]
        }
        (
            Schema::Enum {
                kind: blubber_model::EnumKind::Variable,
                variants,
            },
            Value::Enum {
                tag,
                payload: Some(v),
            },
        ) => variants
            .iter()
            .find(|var| var.tag == *tag)
            .and_then(|var| var.payload.as_ref())
            .map(|child| vec![(Segment::Variant(*tag), child, v.as_ref())])
            .unwrap_or_default(),
        _ => vec![],
    }
}

/// Returns all `List` and `Map` paths currently reachable in `(schema, value)`.
pub(crate) fn collection_paths(schema: &Schema, value: &Value) -> Vec<Vec<Segment>> {
    fn visit(
        schema: &Schema,
        value: &Value,
        path: &mut Vec<Segment>,
        output: &mut Vec<Vec<Segment>>,
    ) {
        for (segment, child, val) in direct_children(schema, value) {
            path.push(segment);
            visit(child, val, path, output);
            path.pop();
        }
        if matches!(schema, Schema::List(_) | Schema::Map(_, _)) {
            output.push(path.clone());
        }
    }
    let mut out = Vec::new();
    visit(schema, value, &mut Vec::new(), &mut out);
    out
}

/// Builds a bounded `V4Edit` (`remove_range`, `retain`, or `try_retain`) for a
/// selected `List` or `Map` node from raw selector/kind/ordinal/data bytes.
pub(crate) fn action(
    schema: &Schema,
    value: &Value,
    selector: u16,
    kind: u8,
    ordinal: u16,
    data: &[u8],
) -> Option<(Vec<Segment>, V4Edit)> {
    let paths = collection_paths(schema, value);
    if paths.is_empty() {
        return None;
    }
    let path = paths[selector as usize % paths.len()].clone();
    let (node_schema, node_value) = select_value(schema, value, &path);
    let b0 = data.first().copied().unwrap_or(kind);
    let b1 = data.get(1).copied().unwrap_or(ordinal as u8);
    let b2 = data.get(2).copied().unwrap_or((ordinal >> 8) as u8);
    let edit = match (node_schema, node_value) {
        (Schema::List(_), Value::List(values)) => {
            let len = values.len();
            match kind % 6 {
                0..=2 => {
                    let pick_bound = |sel: u8, idx_byte: u8| -> RangeBound<usize> {
                        let idx = if idx_byte == 255 {
                            usize::MAX
                        } else {
                            usize::from(idx_byte) % (len + 3)
                        };
                        match sel % 3 {
                            0 => RangeBound::Unbounded,
                            1 => RangeBound::Included(idx),
                            _ => RangeBound::Excluded(idx),
                        }
                    };
                    V4Edit::ListRemoveRange {
                        start: pick_bound(b0, b1),
                        end: pick_bound(b0 >> 2, b2),
                    }
                }
                _ => {
                    let keep = build_keep_mask(len, b0, b1, b2);
                    let try_mode = kind % 6 >= 4;
                    let fail_at = if kind % 6 == 5 && len > 0 {
                        Some(usize::from(b2) % len)
                    } else {
                        None
                    };
                    V4Edit::Retain {
                        keep,
                        try_mode,
                        fail_at,
                    }
                }
            }
        }
        (Schema::Map(key_schema, _), Value::Map(entries)) => {
            let len = entries.len();
            match kind % 6 {
                0..=2 => {
                    let keys: Vec<Key> = entries.keys().cloned().collect();
                    let pick_key = |sel: u8, salt: u8| -> Key {
                        if !keys.is_empty() && sel & 1 == 0 {
                            keys[usize::from(salt) % keys.len()].clone()
                        } else {
                            synth_key(key_schema, salt)
                        }
                    };
                    let pick_bound = |sel: u8, salt: u8| -> RangeBound<Key> {
                        match sel % 3 {
                            0 => RangeBound::Unbounded,
                            1 => RangeBound::Included(pick_key(sel >> 2, salt)),
                            _ => RangeBound::Excluded(pick_key(sel >> 2, salt)),
                        }
                    };
                    V4Edit::MapRemoveRange {
                        start: pick_bound(b0, b1),
                        end: pick_bound(b0 >> 3, b2),
                    }
                }
                _ => {
                    let keep = build_keep_mask(len, b0, b1, b2);
                    let try_mode = kind % 6 >= 4;
                    let fail_at = if kind % 6 == 5 && len > 0 {
                        Some(usize::from(b2) % len)
                    } else {
                        None
                    };
                    V4Edit::Retain {
                        keep,
                        try_mode,
                        fail_at,
                    }
                }
            }
        }
        _ => unreachable!("collection_paths only returns List or Map"),
    };
    Some((path, edit))
}

fn build_keep_mask(len: usize, mode: u8, bits_lo: u8, bits_hi: u8) -> Vec<bool> {
    let bits = u16::from_le_bytes([bits_lo, bits_hi]);
    match mode % 6 {
        0 => vec![true; len],                          // keep-all (zero writes)
        1 => vec![false; len],                         // drop-all
        2 => (0..len).map(|i| i % 2 == 0).collect(),   // alternating keep/drop
        3 => (0..len).map(|i| i % 2 == 1).collect(),   // alternating drop/keep (triggers shift)
        4 => (0..len).map(|i| i + 1 == len).collect(), // drop prefix, keep last
        _ => (0..len).map(|i| (bits >> (i % 16)) & 1 != 0).collect(),
    }
}

fn synth_key(schema: &blubber_model::KeySchema, salt: u8) -> Key {
    use blubber_model::KeySchema;
    match schema {
        KeySchema::Unsigned(w) => {
            let max = if w.bytes() == 16 {
                u128::MAX
            } else {
                (1u128 << (8 * w.bytes())) - 1
            };
            let v = match salt % 4 {
                0 => 0,
                1 => max,
                _ => u128::from(salt),
            };
            Key::Unsigned(v.min(max))
        }
        KeySchema::Signed(w) => {
            let shift = 128 - 8 * w.bytes();
            let v = match salt % 4 {
                0 => 0i128,
                1 => (i128::from(salt as i8) << shift) >> shift,
                2 => -(1i128 << (8 * w.bytes() - 1)),
                _ => (1i128 << (8 * w.bytes() - 1)) - 1,
            };
            Key::Signed(v)
        }
        KeySchema::Bool => Key::Bool(salt & 1 != 0),
        KeySchema::Pubkey => Key::Pubkey([salt; 32]),
        KeySchema::Array(n) => Key::Array(vec![salt; *n as usize]),
    }
}

/// Returns directed V4 edge-case edits for a list or map node (all bound
/// combinations, keep-all, drop-all, alternating, and pre/post-write `try_retain` errors).
pub(crate) fn directed_edits(schema: &Schema, value: &Value) -> Vec<V4Edit> {
    let mut out = Vec::new();
    match (schema, value) {
        (Schema::List(_), Value::List(values)) => {
            let len = values.len();
            // Valid and invalid range bounds:
            out.push(V4Edit::ListRemoveRange {
                start: RangeBound::Unbounded,
                end: RangeBound::Unbounded,
            });
            out.push(V4Edit::ListRemoveRange {
                start: RangeBound::Included(0),
                end: RangeBound::Excluded(0),
            });
            out.push(V4Edit::ListRemoveRange {
                start: RangeBound::Included(len),
                end: RangeBound::Excluded(len),
            });
            if len > 0 {
                out.push(V4Edit::ListRemoveRange {
                    start: RangeBound::Included(0),
                    end: RangeBound::Included(0),
                });
                out.push(V4Edit::ListRemoveRange {
                    start: RangeBound::Excluded(0),
                    end: RangeBound::Unbounded,
                });
                out.push(V4Edit::ListRemoveRange {
                    start: RangeBound::Included(0),
                    end: RangeBound::Excluded(len / 2),
                });
                out.push(V4Edit::ListRemoveRange {
                    start: RangeBound::Included(len / 2),
                    end: RangeBound::Unbounded,
                });
            }
            // Out-of-bounds / inverted / overflow bounds:
            out.push(V4Edit::ListRemoveRange {
                start: RangeBound::Included(len + 1),
                end: RangeBound::Unbounded,
            });
            out.push(V4Edit::ListRemoveRange {
                start: RangeBound::Included(2),
                end: RangeBound::Excluded(1),
            });
            out.push(V4Edit::ListRemoveRange {
                start: RangeBound::Excluded(usize::MAX),
                end: RangeBound::Unbounded,
            });
            out.push(V4Edit::ListRemoveRange {
                start: RangeBound::Unbounded,
                end: RangeBound::Included(usize::MAX),
            });
            // Retain patterns: keep-all, drop-all, alternating, try_retain pre/post-write errors.
            push_directed_retain(&mut out, len);
        }
        (Schema::Map(key_schema, _), Value::Map(entries)) => {
            let len = entries.len();
            let keys: Vec<Key> = entries.keys().cloned().collect();
            out.push(V4Edit::MapRemoveRange {
                start: RangeBound::Unbounded,
                end: RangeBound::Unbounded,
            });
            let probe = keys
                .first()
                .cloned()
                .unwrap_or_else(|| synth_key(key_schema, 1));
            out.push(V4Edit::MapRemoveRange {
                start: RangeBound::Included(probe.clone()),
                end: RangeBound::Included(probe.clone()),
            });
            out.push(V4Edit::MapRemoveRange {
                start: RangeBound::Included(probe.clone()),
                end: RangeBound::Excluded(probe.clone()),
            });
            out.push(V4Edit::MapRemoveRange {
                start: RangeBound::Excluded(probe.clone()),
                end: RangeBound::Included(probe.clone()),
            });
            // Inverted (Excluded(k), Excluded(k)) -> InvalidBoundary:
            out.push(V4Edit::MapRemoveRange {
                start: RangeBound::Excluded(probe.clone()),
                end: RangeBound::Excluded(probe.clone()),
            });
            if keys.len() >= 2 {
                let first = keys.first().unwrap().clone();
                let last = keys.last().unwrap().clone();
                out.push(V4Edit::MapRemoveRange {
                    start: RangeBound::Included(first.clone()),
                    end: RangeBound::Excluded(last.clone()),
                });
                out.push(V4Edit::MapRemoveRange {
                    start: RangeBound::Excluded(first.clone()),
                    end: RangeBound::Included(last.clone()),
                });
                // Inverted hi..lo -> InvalidBoundary:
                out.push(V4Edit::MapRemoveRange {
                    start: RangeBound::Included(last),
                    end: RangeBound::Included(first),
                });
            }
            push_directed_retain(&mut out, len);
        }
        _ => {}
    }
    out
}

fn push_directed_retain(out: &mut Vec<V4Edit>, len: usize) {
    // Keep all (must write zero bytes):
    out.push(V4Edit::Retain {
        keep: vec![true; len],
        try_mode: false,
        fail_at: None,
    });
    // Drop all:
    out.push(V4Edit::Retain {
        keep: vec![false; len],
        try_mode: false,
        fail_at: None,
    });
    // Alternating keep/drop and drop/keep (via try_retain):
    out.push(V4Edit::Retain {
        keep: (0..len).map(|i| i % 2 == 0).collect(),
        try_mode: true,
        fail_at: None,
    });
    out.push(V4Edit::Retain {
        keep: (0..len).map(|i| i % 2 == 1).collect(),
        try_mode: false,
        fail_at: None,
    });
    if len >= 1 {
        // Error at index 0 (before any drop -> zero bytes written, no poison):
        out.push(V4Edit::Retain {
            keep: vec![true; len],
            try_mode: true,
            fail_at: Some(0),
        });
    }
    if len >= 2 {
        // Error after drop(0) but before any subsequent keep -> zero bytes written, no poison:
        let mut keep = vec![false; len];
        keep[len - 1] = true;
        out.push(V4Edit::Retain {
            keep,
            try_mode: true,
            fail_at: Some(1),
        });
    }
    if len >= 3 {
        // Error after drop(0) + keep(1) -> compaction wrote bytes -> sticky poison armed!
        let mut keep = vec![false; len];
        keep[1] = true;
        out.push(V4Edit::Retain {
            keep,
            try_mode: true,
            fail_at: Some(2),
        });
    }
}
