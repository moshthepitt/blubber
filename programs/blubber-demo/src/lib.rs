//! Acceptance program for the Blubber v0.6 Wire Format v2 account API.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

/// The v0.6 account API acceptance exercise.
pub mod exercise;
/// Shared tour schema and borrowed initialization input.
pub mod state;

use blubber::guard::{self, IxCursor};
use blubber::pinocchio::{self, Grow, Payer, RefundPolicy, StateAuth};
use blubber::pinocchio_sdk::{
    cpi::invoke,
    error::ProgramError,
    instruction::{InstructionAccount, InstructionView},
    AccountView, Address, ProgramResult,
};
use state::{seed, MyAccount};

blubber::entrypoint!(process_instruction, 4);

/// Dispatches creation (0), full-verified read (1), edit+trim tour (2), CPI lock (3), or close (4).
///
/// Accounts: `[state, payer, system_program]` (plus optional `self_prog` for opcode `[3, 1]`).
pub fn process_instruction(
    program_id: &Address,
    accounts: &mut [AccountView],
    instruction_data: &[u8],
) -> ProgramResult {
    let [state, payer, system_program, rest @ ..] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let mut ix = IxCursor::new(instruction_data);
    let opcode = ix.take_u8()?;

    if opcode == 1 {
        ix.finish()?;
        return pinocchio::account_readonly::<MyAccount>(state, program_id).read_verified(|acct| {
            let _: &str = acct.note()?;
            let _: Option<u64> = acct.balances()?.get(&acct.authority())?;
            let _ = acct.labels()?.get_path_checked("k1")?;
            let _ = acct.tags()?.contains("alpha")?;
            Ok::<(), blubber::Error>(())
        });
    }

    let actor = *guard::require_signer(payer)?;
    let funding = Payer::Signer {
        payer,
        system_program,
    };

    match opcode {
        0 => {
            ix.finish()?;
            pinocchio::create::<MyAccount>(
                state,
                program_id,
                funding,
                0,
                StateAuth::Signer,
                seed(actor),
            )
        }
        2 => {
            ix.finish()?;
            pinocchio::account::<MyAccount>(state, program_id)
                .authorize(|acct| guard::require_authority(acct.authority(), &actor))?
                .grow(Grow::Spare {
                    bytes: 1024,
                    payer: funding,
                })?
                .edit(|mut acct| exercise::exercise(&mut acct, actor))?;
            let _ = pinocchio::account::<MyAccount>(state, program_id)
                .authorize(|acct| guard::require_authority(acct.authority(), &actor))?
                .trim(RefundPolicy::IfRentExempt(payer))?;
            Ok(())
        }
        3 => {
            let reenter = if ix.is_empty() {
                false
            } else {
                let flag = ix.take_bool()?;
                ix.finish()?;
                flag
            };
            pinocchio::account::<MyAccount>(state, program_id)
                .authorize(|acct| guard::require_authority(acct.authority(), &actor))?
                .cpi_locked(|locked_state, _tok| {
                    if !reenter {
                        return Ok(());
                    }
                    let [self_prog, ..] = rest else {
                        return Err(ProgramError::NotEnoughAccountKeys);
                    };
                    guard::require_program(self_prog, program_id)?;
                    let state_ref: &AccountView = &*locked_state;
                    let metas = [
                        InstructionAccount::readonly(state_ref.address()),
                        InstructionAccount::readonly(payer.address()),
                        InstructionAccount::readonly(system_program.address()),
                    ];
                    let cpi = InstructionView {
                        program_id: self_prog.address(),
                        accounts: &metas,
                        data: &[1],
                    };
                    invoke(&cpi, &[state_ref, payer, system_program])
                })
        }
        4 => {
            ix.finish()?;
            pinocchio::account::<MyAccount>(state, program_id)
                .authorize(|acct| guard::require_authority(acct.authority(), &actor))?
                .close(payer)
        }
        _ => Err(ProgramError::InvalidInstructionData),
    }
}

#[cfg(test)]
mod tests {
    use super::{exercise, state};
    use blubber::prelude::*;

    #[test]
    fn host_tour_seed_and_exercise_verify_cleanly() {
        let actor = Address::new_from_array([9; 32]);
        let mut buf = [0u8; 2048];
        let seed_used = state::MyAccount::init(&mut buf, state::seed(actor)).unwrap() as usize;
        let _ = state::MyAccount::open_verified(&buf[..seed_used]).unwrap();
        state::MyAccount::edit(&mut buf, |mut acct| exercise::exercise(&mut acct, actor)).unwrap();
        let after_used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        assert!(after_used < seed_used, "tour shrinks net payload");
        let view = state::MyAccount::open_verified(&buf[..after_used]).unwrap();
        assert_eq!(view.counter(), 1);
        assert_eq!(view.limits().unwrap().limit, 200);
        assert_eq!(view.opt_code().unwrap(), FixedOption::some(77));
        assert_eq!(view.note().unwrap(), "grew after physical shrink");
        assert!(matches!(
            view.status().unwrap(),
            state::StatusRef::Active {
                score: 99,
                memo: "updated"
            }
        ));
    }
}
