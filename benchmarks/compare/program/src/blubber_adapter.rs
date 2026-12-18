//! Lazy (`edit_unchecked` / `read_unchecked_with`) and mixed (`read_with` / `edit_unchecked`)
//! Blubber v0.5 public API adapters sharing operations and oracles.

use super::*;
use blubber::pinocchio::{self, Grow, Payer};
use blubber::{Address, List, Map, Str};

/// Matched Format 1 account used by the speed fixture.
#[blubber::account]
pub struct Numbers {
    /// Complete collection measured by this workload.
    pub value: List<u64>,
}

/// Matched Format 1 account used by the speed fixture.
#[blubber::account]
pub struct PublicKeyMap {
    /// Complete collection measured by this workload.
    pub value: Map<Address, u64>,
}

/// Matched Format 1 account used by the speed fixture.
#[blubber::account]
pub struct Words {
    /// Complete collection measured by this workload.
    pub value: List<Str>,
}

/// Matched Format 1 account used by the speed fixture.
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
        (3, 3) if n > 0 => (GROWN.len() - 8) as u32,
        (3, 4) => (n * (GROWN.len() - 8)) as u32,
        (3, 5) | (4, 3) => (n * 9) as u32,
        (4, 2) => (32 + 4 + EQUAL.len()) as u32,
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
pub(super) fn run_numbers_read(root: &NumbersView<'_>, op: u8, n: usize) -> blubber::Result<u64> {
    let v = root.value()?;
    Ok(if op == 1 {
        let mut sum = 0u64;
        for x in v.iter() {
            sum = sum.wrapping_add(x?);
        }
        sum
    } else if op == 2 {
        v.get(n / 2)?.unwrap_or(0)
    } else {
        0
    })
}

#[inline(always)]
pub(super) fn run_map_read(root: &PublicKeyMapView<'_>, op: u8, n: usize) -> blubber::Result<u64> {
    let v = root.value()?;
    Ok(if op == 1 {
        v.get(&Address::new_from_array(middle_key(n)))?.unwrap_or(0)
    } else if op == 5 {
        v.values()
            .fold(Ok(0u64), |acc: blubber::Result<u64>, item| {
                Ok(acc?.wrapping_add(item?))
            })?
    } else {
        0
    })
}

#[inline(always)]
pub(super) fn run_words_read(root: &WordsView<'_>, op: u8) -> blubber::Result<u64> {
    let mut out = 0;
    if op == 1 {
        for x in root.value()?.iter() {
            out += text_sum(x?);
        }
    }
    Ok(out)
}

#[inline(always)]
pub(super) fn run_keywords_read(root: &KeyWordsView<'_>, op: u8, n: usize) -> blubber::Result<u64> {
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
pub(super) fn run_numbers_edit(
    root: &mut NumbersEdit<'_>,
    op: u8,
    n: usize,
) -> blubber::Result<()> {
    match op {
        10 => {}
        3 => {
            let mut fixed = root.value().fixed_mut()?;
            for i in 0..n {
                fixed.set(i, SET)?;
            }
        }
        6 => {
            root.value().fixed_mut()?.fill(SET);
        }
        4 => root.value().push(SET)?,
        5 => {
            if n > 0 {
                let _ = root.value().remove(0)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[inline(always)]
pub(super) fn run_map_edit(
    root: &mut PublicKeyMapEdit<'_>,
    op: u8,
    n: usize,
) -> blubber::Result<()> {
    match op {
        10 => {}
        2 => {
            let _ = root
                .value()
                .insert(Address::new_from_array(insert_key(n)), SET)?;
        }
        3 => {
            let _ = root
                .value()
                .remove(&Address::new_from_array(middle_key(n)))?;
        }
        4 => {
            root.value().fixed_mut()?.fill_values(SET);
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[inline(always)]
pub(super) fn run_words_edit(root: &mut WordsEdit<'_>, op: u8, n: usize) -> blubber::Result<()> {
    match op {
        10 => {}
        2 | 3 => {
            if n > 0 {
                root.value()
                    .at_mut(n / 2)?
                    .set(if op == 2 { EQUAL } else { GROWN })?;
            }
        }
        4 => {
            let values = alloc::vec![GROWN; n];
            root.value().replace(&values)?;
        }
        5 => rewrite_words(root, n)?,
        _ => unreachable!(),
    }
    Ok(())
}

#[inline(always)]
pub(super) fn run_keywords_edit(
    root: &mut KeyWordsEdit<'_>,
    op: u8,
    n: usize,
) -> blubber::Result<()> {
    match op {
        10 => {}
        2 => {
            let _ = root
                .value()
                .insert(Address::new_from_array(insert_key(n)), EQUAL)?;
        }
        3 => rewrite_keywords(root, n)?,
        _ => unreachable!(),
    }
    Ok(())
}

#[inline(never)]
fn rewrite_words(root: &mut WordsEdit<'_>, n: usize) -> blubber::Result<()> {
    let mut staged = Vec::<[u8; 17]>::with_capacity(n);
    for old in root.value().as_ref()?.iter() {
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
    root.value().replace(&values)
}

#[inline(never)]
fn rewrite_keywords(root: &mut KeyWordsEdit<'_>, n: usize) -> blubber::Result<()> {
    let mut keys = Vec::<Address>::with_capacity(n);
    let mut staged = Vec::<[u8; 17]>::with_capacity(n);
    for entry in root.value().as_ref()?.iter() {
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
    root.value().replace(&entries)
}

/// Executes a lazy (`TRUSTED = true`) or mixed checked-read/lazy-write (`TRUSTED = false`)
/// comparison operation using Blubber v0.5's public Pinocchio API.
pub fn run<const TRUSTED: bool>(
    id: &Address,
    state: &mut AccountView,
    w: u8,
    op: u8,
    n: usize,
) -> Result<u64, ProgramError> {
    if op == 0 || matches!((w, op), (1, 1 | 2) | (2, 1 | 5) | (3, 1) | (4, 1)) {
        let out = match w {
            1 => {
                if TRUSTED {
                    pinocchio::read_unchecked_with::<Numbers, _>(state, id, |r| {
                        run_numbers_read(r, op, n)
                    })?
                } else {
                    pinocchio::read_with::<Numbers, _>(state, id, |r| run_numbers_read(r, op, n))?
                }
            }
            2 => {
                if TRUSTED {
                    pinocchio::read_unchecked_with::<PublicKeyMap, _>(state, id, |r| {
                        run_map_read(r, op, n)
                    })?
                } else {
                    pinocchio::read_with::<PublicKeyMap, _>(state, id, |r| run_map_read(r, op, n))?
                }
            }
            3 => {
                if TRUSTED {
                    pinocchio::read_unchecked_with::<Words, _>(state, id, |r| {
                        run_words_read(r, op)
                    })?
                } else {
                    pinocchio::read_with::<Words, _>(state, id, |r| run_words_read(r, op))?
                }
            }
            4 => {
                if TRUSTED {
                    pinocchio::read_unchecked_with::<KeyWords, _>(state, id, |r| {
                        run_keywords_read(r, op, n)
                    })?
                } else {
                    pinocchio::read_with::<KeyWords, _>(state, id, |r| run_keywords_read(r, op, n))?
                }
            }
            _ => return Err(ProgramError::InvalidInstructionData),
        };
        return Ok(out);
    }

    let grow = grow_policy(w, op, n);
    match w {
        1 => {
            pinocchio::edit_unchecked::<Numbers>(state, id, grow, |r| run_numbers_edit(r, op, n))?;
            if op == 5 && n > 0 {
                pinocchio::trim::<Numbers>(state, id, None)?;
            }
        }
        2 => {
            pinocchio::edit_unchecked::<PublicKeyMap>(state, id, grow, |r| run_map_edit(r, op, n))?;
            if op == 3 && n > 0 {
                pinocchio::trim::<PublicKeyMap>(state, id, None)?;
            }
        }
        3 => {
            pinocchio::edit_unchecked::<Words>(state, id, grow, |r| run_words_edit(r, op, n))?;
        }
        4 => {
            pinocchio::edit_unchecked::<KeyWords>(state, id, grow, |r| {
                run_keywords_edit(r, op, n)
            })?;
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    Ok(0)
}
