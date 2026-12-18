//! Explicit checked ingress (`pinocchio::read_with` / `pinocchio::edit`)
//! sharing the exact same v0.5 operation bodies and oracles.

use super::blubber_adapter::{
    grow_policy, run_keywords_edit, run_keywords_read, run_map_edit, run_map_read,
    run_numbers_edit, run_numbers_read, run_words_edit, run_words_read, KeyWords, Numbers,
    PublicKeyMap, Words,
};
use super::*;
use blubber::pinocchio;

/// Executes a fully validated (`TRUSTED = false`) or lazy (`TRUSTED = true`)
/// comparison operation using Blubber v0.5's public Pinocchio API.
pub fn run<const TRUSTED: bool>(
    id: &Address,
    state: &mut AccountView,
    w: u8,
    op: u8,
    n: usize,
) -> Result<u64, ProgramError> {
    if TRUSTED {
        return super::blubber_adapter::run::<true>(id, state, w, op, n);
    }
    if op == 0 || matches!((w, op), (1, 1 | 2) | (2, 1 | 5) | (3, 1) | (4, 1)) {
        let out = match w {
            1 => pinocchio::read_with::<Numbers, _>(state, id, |r| run_numbers_read(r, op, n))?,
            2 => pinocchio::read_with::<PublicKeyMap, _>(state, id, |r| run_map_read(r, op, n))?,
            3 => pinocchio::read_with::<Words, _>(state, id, |r| run_words_read(r, op))?,
            4 => pinocchio::read_with::<KeyWords, _>(state, id, |r| run_keywords_read(r, op, n))?,
            _ => return Err(ProgramError::InvalidInstructionData),
        };
        return Ok(out);
    }

    let grow = grow_policy(w, op, n);
    match w {
        1 => {
            pinocchio::edit::<Numbers>(state, id, grow, |r| run_numbers_edit(r, op, n))?;
            if op == 5 && n > 0 {
                pinocchio::trim::<Numbers>(state, id, None)?;
            }
        }
        2 => {
            pinocchio::edit::<PublicKeyMap>(state, id, grow, |r| run_map_edit(r, op, n))?;
            if op == 3 && n > 0 {
                pinocchio::trim::<PublicKeyMap>(state, id, None)?;
            }
        }
        3 => {
            pinocchio::edit::<Words>(state, id, grow, |r| run_words_edit(r, op, n))?;
        }
        4 => {
            pinocchio::edit::<KeyWords>(state, id, grow, |r| run_keywords_edit(r, op, n))?;
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    Ok(0)
}
