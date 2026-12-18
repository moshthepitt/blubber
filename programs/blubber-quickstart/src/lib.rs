//! Creates, appends to and migrates a queue with rent paid by a signer.
#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

mod migrate;
use blubber::pinocchio::{self, Grow, Payer};
use blubber::pinocchio_sdk::{error::ProgramError, AccountView, ProgramResult};
use blubber::prelude::*;
#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::program_entrypoint!(process_instruction, 4);
#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::no_allocator!();
#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::nostd_panic_handler!();

/// An append-only queue of numbers.
#[blubber::account]
pub struct Queue {
    /// Signer allowed to append.
    pub authority: Address,
    /// Values in insertion order.
    pub values: List<u64>,
}

/// Accounts: `[queue, authority, payer, system_program]`. Opcodes: `0` create, `1` push `u64`, `2` migrate Borsh.
pub fn process_instruction(id: &Address, accts: &mut [AccountView], data: &[u8]) -> ProgramResult {
    let [state, auth, payer, sys] = accts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let funding = Payer::Signer {
        payer,
        system_program: sys,
    };
    match data {
        [0] if auth.is_signer() => {
            let init = QueueInit {
                authority: *auth.address(),
                values: &[],
            };
            pinocchio::create::<Queue>(state, id, funding, 0, None, init).map(|_| ())
        }
        [1, b @ ..] if b.len() == 8 && auth.is_signer() => {
            let val = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            pinocchio::read_unchecked::<Queue>(state, id, |q| {
                (q.authority() == *auth.address())
                    .then_some(())
                    .ok_or(ErrorKind::Unauthorized.into())
            })?;
            let grow = Grow::Spare {
                bytes: 8,
                payer: funding,
            };
            pinocchio::edit::<Queue>(state, id, grow, |q| q.values().push(val))
        }
        [2] => migrate::run(id, state, auth, payer, sys),
        [0] | [1, ..] if !auth.is_signer() => return Err(ProgramError::MissingRequiredSignature),
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    .map_err(Into::into)
}
