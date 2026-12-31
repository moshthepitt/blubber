//! Acceptance program for the Blubber account API.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

/// Account API tour exercise.
pub mod exercise;
/// Shared tour schema and borrowed initialization input.
pub mod state;

use blubber::guard::{self, IxCursor};
use blubber::pinocchio::{self, Payer};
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
    let opcode = ix.take::<u8>()?;

    if opcode == 1 {
        ix.finish()?;
        pinocchio::verify::<MyAccount>(state, program_id)?;
        return pinocchio::read::<MyAccount, _>(state, program_id, |acct| {
            let _: &str = acct.note()?;
            let _: Option<u64> = acct.balances()?.get(&acct.authority())?;
            let _ = acct.labels()?.get("k1")?;
            let _ = acct.tags()?.contains("alpha")?;
            Ok(())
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
            let _ =
                pinocchio::create::<MyAccount>(state, program_id, funding, 0, None, seed(actor))?;
            Ok(())
        }
        2 => {
            ix.finish()?;
            let mut h = pinocchio::open::<MyAccount>(state, program_id, |acct| {
                guard::require_authority(acct.authority(), &actor)
            })?;
            h.reserve(1024, funding)?;
            h.edit(|mut acct| Ok(exercise::exercise(&mut acct, actor)?))?;
            let _ = h.trim(Some(payer))?;
            Ok(())
        }
        3 => {
            let reenter = if ix.is_empty() {
                false
            } else {
                let flag = ix.take::<bool>()?;
                ix.finish()?;
                flag
            };
            let mut h = pinocchio::open::<MyAccount>(state, program_id, |acct| {
                guard::require_authority(acct.authority(), &actor)
            })?;
            pinocchio::cpi_locked(&mut h, |[state_ref]| {
                if !reenter {
                    return Ok(());
                }
                let [self_prog, ..] = rest else {
                    return Err(ProgramError::NotEnoughAccountKeys);
                };
                guard::require_program(self_prog, program_id)?;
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
            pinocchio::open::<MyAccount>(state, program_id, |acct| {
                guard::require_authority(acct.authority(), &actor)
            })?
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
        state::MyAccount::verify(&buf[..seed_used]).unwrap();
        state::MyAccount::edit(&mut buf, |mut acct| exercise::exercise(&mut acct, actor)).unwrap();
        let after_used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        assert!(after_used < seed_used, "tour shrinks net payload");
        state::MyAccount::verify(&buf[..after_used]).unwrap();
        let view = state::MyAccount::open(&buf[..after_used]).unwrap();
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
