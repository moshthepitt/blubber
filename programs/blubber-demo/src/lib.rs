//! Acceptance program for the Blubber v0.5 account API.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

/// The v0.5 account API acceptance exercise.
pub mod exercise;
/// Shared tour schema and borrowed initialization input.
pub mod state;

use blubber::pinocchio_sdk::{error::ProgramError, AccountView, Address, ProgramResult};
use blubber::prelude::*;
use state::{seed, MyAccount};

#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::program_entrypoint!(process_instruction, 3);
#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::no_allocator!();
#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::nostd_panic_handler!();

/// Dispatches creation (0), read-only validation (1), or the edit tour (2).
///
/// Supply state, payer and System Program in that order. Creation requires
/// signatures from state and payer; editing requires the stored authority's
/// signature. The read-only instruction needs no signer or writable account.
pub fn process_instruction(
    program_id: &Address,
    accounts: &mut [AccountView],
    instruction_data: &[u8],
) -> ProgramResult {
    let [opcode] = instruction_data else {
        return Err(ProgramError::InvalidInstructionData);
    };
    let [state, payer, system_program] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    if *opcode == 1 {
        return blubber::pinocchio::read::<MyAccount>(state, program_id, |acct| {
            let _: &str = acct.note()?;
            let _: Option<u64> = acct.balances()?.get(&acct.authority())?;
            Ok(())
        })
        .map_err(Into::into);
    }
    if !payer.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    let actor = *payer.address();
    match *opcode {
        0 => {
            blubber::pinocchio::create::<MyAccount>(
                state,
                program_id,
                Payer::Signer {
                    payer,
                    system_program,
                },
                0,
                None,
                seed(actor),
            )?;
        }
        2 => {
            // Authorize BEFORE any resize or rent CPI side effects.
            blubber::pinocchio::read_unchecked::<MyAccount>(state, program_id, |acct| {
                if acct.authority() != actor {
                    return Err(blubber::ErrorKind::Unauthorized.into());
                }
                Ok(())
            })?;
            blubber::pinocchio::edit::<MyAccount>(
                state,
                program_id,
                Grow::Spare {
                    bytes: 512,
                    payer: Payer::Signer {
                        payer,
                        system_program,
                    },
                },
                |acct| exercise::exercise(acct, actor),
            )?;
            blubber::pinocchio::trim::<MyAccount>(state, program_id, Some(payer))?;
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    Ok(())
}
