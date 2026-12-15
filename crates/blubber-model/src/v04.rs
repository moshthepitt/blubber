//! Independent reference oracles for Blubber v0.4.0 APIs.
//!
//! Covers `swap_remove`, `FixedListMut` (`set`, `swap`, `copy_within`),
//! `FixedMapMut` (`set`), `extend_sorted`, `remove_sorted`, `pop_first_n`,
//! `pop_last_n`, `as_str_mut` (same-length in-place replacement),
//! `load_fixed_prefix`, `partition_point`, and `range`.

use std::ops::Bound;

use crate::edit::select;
use crate::{Error, Key, KeySchema, Model, PathSegment, Schema, Value};

/// A logical v0.4.0 mutation operation on the selected node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum V04Edit {
    /// Removes an element by swapping the last element into its slot.
    ListSwapRemove(usize),
    /// Swaps two fixed-width list elements in place.
    ListFixedSwap(usize, usize),
    /// Copies a fixed-width list element slice `start..end` to `dest`.
    ListFixedCopyWithin {
        /// Inclusive start ordinal.
        start: usize,
        /// Exclusive end ordinal.
        end: usize,
        /// Destination start ordinal.
        dest: usize,
    },
    /// Replaces one fixed-width list element in place.
    ListFixedSet {
        /// Element ordinal.
        index: usize,
        /// New logical element value.
        value: Value,
    },
    /// Merges strictly ascending canonical `(key, value)` pairs into a map.
    MapExtendSorted(Vec<(Key, Value)>),
    /// Removes strictly ascending canonical keys from a map.
    MapRemoveSorted(Vec<Key>),
    /// Removes up to `n` entries from the start of a map.
    MapPopFirstN(usize),
    /// Removes up to `n` entries from the end of a map.
    MapPopLastN(usize),
    /// Replaces an existing fixed-value map entry without changing map keys.
    MapFixedSet {
        /// Existing key.
        key: Key,
        /// New logical value.
        value: Value,
    },
    /// Replaces a string in place without changing its byte length.
    StrReplaceInPlace(String),
}

/// Logical return value of a [`V04Edit`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum V04Return {
    /// No return payload.
    Unit,
    /// Count of newly inserted or removed entries.
    Count(usize),
    /// Removed element value.
    Removed(Value),
    /// Previous value before replacement, if any.
    Previous(Option<Value>),
}

fn check_strictly_ascending<'a>(
    key_schema: &KeySchema,
    keys: impl IntoIterator<Item = &'a Key>,
) -> Result<(), Error> {
    let mut prev: Option<Vec<u8>> = None;
    for key in keys {
        let encoded = key_schema.encode(key)?;
        if let Some(ref last) = prev {
            if last.as_slice() >= encoded.as_slice() {
                return Err(Error::KeyOrder);
            }
        }
        prev = Some(encoded);
    }
    Ok(())
}

fn select_ref<'a>(
    mut schema: &'a Schema,
    mut value: &'a Value,
    path: &[PathSegment],
) -> Result<(&'a Schema, &'a Value), Error> {
    for segment in path {
        (schema, value) = match (segment, schema, value) {
            (PathSegment::Field(index), Schema::Struct(fields), Value::Struct(values)) => (
                fields.get(*index).ok_or(Error::Index)?,
                values.get(*index).ok_or(Error::Index)?,
            ),
            (PathSegment::Index(index), Schema::List(child), Value::List(values)) => {
                (child.as_ref(), values.get(*index).ok_or(Error::Index)?)
            }
            (PathSegment::Key(key), Schema::Map(key_schema, child), Value::Map(entries)) => {
                key_schema.encode(key)?;
                (child.as_ref(), entries.get(key).ok_or(Error::Missing)?)
            }
            (PathSegment::Some, Schema::Option(child), Value::Option(value)) => {
                (child.as_ref(), value.as_deref().ok_or(Error::Missing)?)
            }
            (PathSegment::Some, Schema::FixedOption(child), Value::FixedOption(value)) => {
                (child.as_ref(), value.as_deref().ok_or(Error::Missing)?)
            }
            (
                PathSegment::Variant(tag),
                Schema::Enum { variants, .. },
                Value::Enum {
                    tag: current,
                    payload,
                },
            ) => {
                let variant = variants
                    .iter()
                    .find(|v| v.tag == *tag)
                    .ok_or(Error::InvalidPath)?;
                let child_schema = variant.payload.as_ref().ok_or(Error::InvalidPath)?;
                if current != tag {
                    return Err(Error::Missing);
                }
                (child_schema, payload.as_deref().ok_or(Error::Missing)?)
            }
            _ => return Err(Error::InvalidPath),
        };
    }
    Ok((schema, value))
}

impl Model {
    /// Applies a v0.4.0 operation atomically with an exact root byte limit.
    pub fn apply_v04(
        &mut self,
        path: &[PathSegment],
        edit: V04Edit,
        root_limit: usize,
    ) -> Result<V04Return, Error> {
        let mut next = self.value.clone();
        let (schema, selected) = select(&self.schema, &mut next, path)?;
        let ret = match (schema, selected, edit) {
            (Schema::List(child), Value::List(values), V04Edit::ListSwapRemove(index)) => {
                if child.fixed_width()?.is_none() {
                    return Err(Error::InvalidSchema);
                }
                if index >= values.len() {
                    return Err(Error::Index);
                }
                V04Return::Removed(values.swap_remove(index))
            }
            (Schema::List(child), Value::List(values), V04Edit::ListFixedSwap(a, b)) => {
                if child.fixed_width()?.is_none() {
                    return Err(Error::InvalidSchema);
                }
                if a >= values.len() || b >= values.len() {
                    return Err(Error::Index);
                }
                values.swap(a, b);
                V04Return::Unit
            }
            (
                Schema::List(child),
                Value::List(values),
                V04Edit::ListFixedCopyWithin { start, end, dest },
            ) => {
                if child.fixed_width()?.is_none() {
                    return Err(Error::InvalidSchema);
                }
                if start > end || end > values.len() {
                    return Err(Error::Index);
                }
                let count = end - start;
                if dest.checked_add(count).is_none_or(|d| d > values.len()) {
                    return Err(Error::Index);
                }
                let copied = values[start..end].to_vec();
                values[dest..dest + count].clone_from_slice(&copied);
                V04Return::Unit
            }
            (Schema::List(child), Value::List(values), V04Edit::ListFixedSet { index, value }) => {
                if child.fixed_width()?.is_none() {
                    return Err(Error::InvalidSchema);
                }
                let slot = values.get_mut(index).ok_or(Error::Index)?;
                let prev = std::mem::replace(slot, value);
                V04Return::Previous(Some(prev))
            }
            (Schema::Map(key_schema, _), Value::Map(entries), V04Edit::MapExtendSorted(batch)) => {
                check_strictly_ascending(key_schema, batch.iter().map(|(k, _)| k))?;
                let mut inserted = 0usize;
                for (key, value) in batch {
                    if entries.insert(key, value).is_none() {
                        inserted += 1;
                    }
                }
                V04Return::Count(inserted)
            }
            (Schema::Map(key_schema, _), Value::Map(entries), V04Edit::MapRemoveSorted(keys)) => {
                check_strictly_ascending(key_schema, keys.iter())?;
                let mut removed = 0usize;
                for key in keys {
                    if entries.remove(&key).is_some() {
                        removed += 1;
                    }
                }
                V04Return::Count(removed)
            }
            (Schema::Map(_, _), Value::Map(entries), V04Edit::MapPopFirstN(n)) => {
                let mut removed = 0usize;
                while removed < n && entries.pop_first().is_some() {
                    removed += 1;
                }
                V04Return::Count(removed)
            }
            (Schema::Map(_, _), Value::Map(entries), V04Edit::MapPopLastN(n)) => {
                let mut removed = 0usize;
                while removed < n && entries.pop_last().is_some() {
                    removed += 1;
                }
                V04Return::Count(removed)
            }
            (
                Schema::Map(key_schema, child),
                Value::Map(entries),
                V04Edit::MapFixedSet { key, value },
            ) => {
                if child.fixed_width()?.is_none() {
                    return Err(Error::InvalidSchema);
                }
                key_schema.encode(&key)?;
                let slot = entries.get_mut(&key).ok_or(Error::Missing)?;
                let prev = std::mem::replace(slot, value);
                V04Return::Previous(Some(prev))
            }
            (Schema::Str, Value::Str(current), V04Edit::StrReplaceInPlace(replacement)) => {
                if replacement.len() != current.len() {
                    return Err(Error::InvalidLength);
                }
                let prev = std::mem::replace(current, replacement);
                V04Return::Previous(Some(Value::Str(prev)))
            }
            _ => return Err(Error::TypeMismatch),
        };
        let bytes = self.schema.encode_with_depth(&next, self.max_depth)?;
        if bytes.len() > root_limit {
            return Err(Error::Capacity);
        }
        self.value = next;
        Ok(ret)
    }

    /// Reference oracle for `MapRef::partition_point` / `MapMut::partition_point`.
    pub fn map_partition_point(
        &self,
        path: &[PathSegment],
        mut pred: impl FnMut(&Key) -> bool,
    ) -> Result<usize, Error> {
        let (schema, value) = select_ref(&self.schema, &self.value, path)?;
        let (Schema::Map(_, _), Value::Map(entries)) = (schema, value) else {
            return Err(Error::TypeMismatch);
        };
        let keys: Vec<&Key> = entries.keys().collect();
        Ok(keys.partition_point(|k| pred(k)))
    }

    /// Reference oracle for `MapRef::range` / `MapMut::range`.
    pub fn map_range(
        &self,
        path: &[PathSegment],
        start: Bound<&Key>,
        end: Bound<&Key>,
    ) -> Result<Vec<(Key, Value)>, Error> {
        let (schema, value) = select_ref(&self.schema, &self.value, path)?;
        let (Schema::Map(key_schema, _), Value::Map(entries)) = (schema, value) else {
            return Err(Error::TypeMismatch);
        };
        for bound in [start, end] {
            if let Bound::Included(k) | Bound::Excluded(k) = bound {
                key_schema.encode(k)?;
            }
        }
        match (start, end) {
            (Bound::Included(a), Bound::Included(b)) if a > b => {
                return Err(Error::InvalidBoundary)
            }
            (Bound::Included(a), Bound::Excluded(b))
            | (Bound::Excluded(a), Bound::Included(b))
            | (Bound::Excluded(a), Bound::Excluded(b))
                if a >= b =>
            {
                return Err(Error::InvalidBoundary);
            }
            _ => {}
        }
        let owned_start = start.cloned();
        let owned_end = end.cloned();
        Ok(entries
            .range((owned_start, owned_end))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }

    /// Encodes only the contiguous leading fixed-fields prefix of a top-level struct,
    /// matching `load_fixed_prefix` on Format 1 accounts.
    pub fn fixed_prefix_bytes(&self) -> Result<Vec<u8>, Error> {
        let (Schema::Struct(fields), Value::Struct(values)) = (&self.schema, &self.value) else {
            return Err(Error::TypeMismatch);
        };
        if fields.len() != values.len() {
            return Err(Error::InvalidSchema);
        }
        let mut out = Vec::new();
        for (field, value) in fields.iter().zip(values.iter()) {
            if field.fixed_width()?.is_some() {
                out.extend_from_slice(&field.encode_with_depth(value, self.max_depth - 1)?);
            }
        }
        Ok(out)
    }
}
