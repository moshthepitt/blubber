//! Unified Blubber v0.7.0 public Pinocchio API adapter sharing operations and oracles
//! across lazy (`lib 13`), checked (`lib 14`), and mixed (`lib 1`) policies.

use super::*;
use blubber::pinocchio::{self, Grow, Payer, RefundPolicy};
use blubber::{Address, List, Map, Str};

/// Workload 1 (`List<u64>`): flat packed fixed-width list.
#[blubber::account]
pub struct Numbers {
    /// Complete collection measured by this workload.
    pub value: List<u64>,
}

/// Workload 2 (`Map<Address, u64>`): compact sorted flat `Map<Address, u64>`.
#[blubber::account]
pub struct PublicKeyMap {
    /// Complete collection measured by this workload.
    pub value: Map<Address, u64>,
}

/// Workload 3 (`List<Str>`): unified chunked `List<Str>` (32-item chunks, 2-byte inner offsets).
#[blubber::account]
pub struct Words {
    /// Complete collection measured by this workload.
    pub value: List<Str>,
}

/// Workload 4 (`Map<Address, Str>`): unified chunked sorted `Map<Address, Str>`.
#[blubber::account]
pub struct KeyWords {
    /// Complete collection measured by this workload.
    pub value: Map<Address, Str>,
}

#[inline(always)]
pub(super) fn grow_policy(w: u8, op: u8, n: usize) -> Grow<'static> {
    let bytes: u32 = match (w, op) {
        (1, 4) => 8,
        (2, 2) => 40,
        (3, 3) if n > 0 => List::<Str>::push_var_bytes(GROWN.len() as u32)
            .unwrap_or(128)
            .max(128),
        (3, 4) | (3, 5) if n > 0 => (n * (GROWN.len() - 8) + 256).min(10_240) as u32,
        (4, 2) => Map::<Address, Str>::insert_var_bytes(32, EQUAL.len() as u32)
            .unwrap_or(128)
            .max(128),
        (4, 3) if n > 0 => (n * 9 + 256).min(10_240) as u32,
        _ => 0,
    };
    if bytes == 0 {
        Grow::None
    } else {
        Grow::Spare {
            bytes,
            payer: Payer::Prepaid,
        }
    }
}

#[inline(always)]
fn run_numbers_read(root: NumbersRef<'_>, op: u8, n: usize) -> blubber::Result<u64> {
    let v = root.value()?;
    Ok(if op == 1 {
        let mut sum = 0u64;
        for x in v.iter()? {
            sum = sum.wrapping_add(x?);
        }
        sum
    } else if op == 2 {
        v.get((n / 2) as u32)?.unwrap_or(0)
    } else {
        0
    })
}

#[inline(always)]
fn run_map_read(root: PublicKeyMapRef<'_>, op: u8, n: usize) -> blubber::Result<u64> {
    let v = root.value()?;
    Ok(if op == 1 {
        v.get(&Address::new_from_array(middle_key(n)))?.unwrap_or(0)
    } else if op == 5 {
        let mut sum = 0u64;
        for val in v.values()? {
            sum = sum.wrapping_add(val?);
        }
        sum
    } else {
        0
    })
}

#[inline(always)]
fn run_words_read(root: WordsRef<'_>, op: u8) -> blubber::Result<u64> {
    let mut out = 0u64;
    if op == 1 {
        for x in root.value()?.iter()? {
            out = out.wrapping_add(text_sum(x?));
        }
    }
    Ok(out)
}

#[inline(always)]
fn run_keywords_read(root: KeyWordsRef<'_>, op: u8, n: usize) -> blubber::Result<u64> {
    Ok(if op == 1 {
        root.value()?
            .get(&Address::new_from_array(middle_key(n)))?
            .map(text_sum)
            .unwrap_or(0)
    } else {
        0
    })
}

#[inline(always)]
fn run_numbers_edit(mut root: NumbersMut<'_>, op: u8, n: usize) -> blubber::Result<()> {
    match op {
        10 => {}
        3 | 6 => root.value().fill(SET)?,
        4 => root.value().push(SET)?,
        5 => {
            if n > 0 {
                root.value().remove(0)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[inline(always)]
fn run_map_edit(mut root: PublicKeyMapMut<'_>, op: u8, n: usize) -> blubber::Result<()> {
    match op {
        10 => {}
        2 => {
            root.value()
                .insert(&Address::new_from_array(insert_key(n)), SET)?;
        }
        3 => {
            let _ = root
                .value()
                .remove(&Address::new_from_array(middle_key(n)))?;
        }
        4 => root.value().fill_values(SET)?,
        _ => unreachable!(),
    }
    Ok(())
}

#[inline(always)]
fn run_words_edit(mut root: WordsMut<'_>, op: u8, n: usize) -> blubber::Result<()> {
    match op {
        10 => {}
        2 | 3 => {
            if n > 0 {
                root.value()
                    .set((n / 2) as u32, if op == 2 { EQUAL } else { GROWN })?;
            }
        }
        4 => {
            let values = alloc::vec![GROWN; n];
            root.set_value(&values)?;
        }
        5 => rewrite_words(&mut root, n)?,
        _ => unreachable!(),
    }
    Ok(())
}

#[inline(always)]
fn run_keywords_edit(mut root: KeyWordsMut<'_>, op: u8, n: usize) -> blubber::Result<()> {
    match op {
        10 => {}
        2 => {
            root.value()
                .insert(&Address::new_from_array(insert_key(n)), EQUAL)?;
        }
        3 => rewrite_keywords(&mut root, n)?,
        _ => unreachable!(),
    }
    Ok(())
}

#[inline(never)]
fn rewrite_words(root: &mut WordsMut<'_>, n: usize) -> blubber::Result<()> {
    let mut staged = Vec::<[u8; 17]>::with_capacity(n);
    for old in root.value().as_ref()?.iter()? {
        let old = old?;
        if old.len() != 8 {
            return Err(blubber::ErrorKind::InvalidBoundary.into());
        }
        staged.push(grow(old));
    }
    let values: Vec<&str> = staged
        .iter()
        .map(|s| core::str::from_utf8(s).unwrap())
        .collect();
    root.set_value(&values)
}

#[inline(never)]
fn rewrite_keywords(root: &mut KeyWordsMut<'_>, n: usize) -> blubber::Result<()> {
    let mut keys = Vec::<Address>::with_capacity(n);
    let mut staged = Vec::<[u8; 17]>::with_capacity(n);
    for entry in root.value().as_ref()?.iter()? {
        let (k, old) = entry?;
        if old.len() != 8 {
            return Err(blubber::ErrorKind::InvalidBoundary.into());
        }
        keys.push(k);
        staged.push(grow(old));
    }
    let entries: Vec<(Address, &str)> = keys
        .into_iter()
        .zip(staged.iter())
        .map(|(k, s)| (k, core::str::from_utf8(s).unwrap()))
        .collect();
    root.set_value(&entries)
}

#[inline(always)]
fn do_read<A: blubber::Account, const CHECKED: bool>(
    state: &mut AccountView,
    id: &Address,
    f: impl FnOnce(A::Ref<'_>) -> Result<u64, ProgramError>,
) -> Result<u64, ProgramError> {
    let op = pinocchio::account::<A>(state, id);
    if CHECKED {
        op.read_verified(f)
    } else {
        op.read(f)
    }
}

#[inline(always)]
fn do_edit<A: blubber::Account, const CHECKED: bool>(
    state: &mut AccountView,
    id: &Address,
    grow: Grow<'_>,
    trim: bool,
    f: impl FnOnce(A::Mut<'_>) -> Result<(), ProgramError>,
) -> Result<(), ProgramError> {
    let grown = pinocchio::account::<A>(state, id).skip_auth().grow(grow)?;
    match (CHECKED, trim) {
        (false, false) => grown.edit(f),
        (false, true) => grown.edit_and_trim(RefundPolicy::Keep, f),
        (true, false) => grown.edit_verified(f),
        (true, true) => grown.edit_verified_and_trim(RefundPolicy::Keep, f),
    }
}

/// Executes a comparison operation using Blubber v0.7's public Pinocchio API.
///
/// - `<false, false>`: lazy (`blubber_trusted`, ID 13)
/// - `<true, true>`: full verified (`blubber_checked`, ID 14)
/// - `<true, false>`: mixed checked-read / lazy-edit (`blubber`, ID 1)
pub fn run<const CHECKED_READ: bool, const CHECKED_EDIT: bool>(
    id: &Address,
    state: &mut AccountView,
    w: u8,
    op: u8,
    n: usize,
) -> Result<u64, ProgramError> {
    if op == 0 || matches!((w, op), (1, 1 | 2) | (2, 1 | 5) | (3, 1) | (4, 1)) {
        return match w {
            1 => do_read::<Numbers, CHECKED_READ>(state, id, |r| Ok(run_numbers_read(r, op, n)?)),
            2 => do_read::<PublicKeyMap, CHECKED_READ>(state, id, |r| Ok(run_map_read(r, op, n)?)),
            3 => do_read::<Words, CHECKED_READ>(state, id, |r| Ok(run_words_read(r, op)?)),
            4 => do_read::<KeyWords, CHECKED_READ>(state, id, |r| Ok(run_keywords_read(r, op, n)?)),
            _ => Err(ProgramError::InvalidInstructionData),
        };
    }

    let grow = grow_policy(w, op, n);
    match w {
        1 => do_edit::<Numbers, CHECKED_EDIT>(state, id, grow, op == 5 && n > 0, |r| {
            Ok(run_numbers_edit(r, op, n)?)
        })?,
        2 => do_edit::<PublicKeyMap, CHECKED_EDIT>(state, id, grow, op == 3 && n > 0, |r| {
            Ok(run_map_edit(r, op, n)?)
        })?,
        3 => do_edit::<Words, CHECKED_EDIT>(state, id, grow, matches!(op, 3..=5) && n > 0, |r| {
            Ok(run_words_edit(r, op, n)?)
        })?,
        4 => do_edit::<KeyWords, CHECKED_EDIT>(
            state,
            id,
            grow,
            op == 2 || (op == 3 && n > 0),
            |r| Ok(run_keywords_edit(r, op, n)?),
        )?,
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    Ok(0)
}
