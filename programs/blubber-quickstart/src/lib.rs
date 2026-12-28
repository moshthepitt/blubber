//! Creates, appends to and migrates a queue with rent paid by a signer.
#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

mod migrate;
use blubber::guard::{self, IxCursor};
use blubber::pinocchio::{self, Grow, Payer, StateAuth};
use blubber::pinocchio_sdk::{error::ProgramError, AccountView, ProgramResult};
use blubber::prelude::*;

blubber::entrypoint!(process_instruction, 4);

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
    let [state, auth, payer, system_program] = accts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let mut ix = IxCursor::new(data);
    let funding = Payer::Signer {
        payer,
        system_program,
    };
    match ix.take_u8()? {
        0 => {
            ix.finish()?;
            let init = QueueInit {
                authority: *guard::require_signer(auth)?,
                values: &[],
            };
            pinocchio::create::<Queue>(state, id, funding, 0, StateAuth::Signer, init)
        }
        1 => {
            let val = ix.take_u64()?;
            ix.finish()?;
            let signer = *guard::require_signer(auth)?;
            let grow = Grow::Spare {
                bytes: 8,
                payer: funding,
            };
            pinocchio::account::<Queue>(state, id)
                .authorize(|q| guard::require_authority(q.authority(), &signer))?
                .grow(grow)?
                .edit(|mut q| q.values().push(val))
        }
        2 => {
            ix.finish()?;
            migrate::run(id, state, auth, payer, system_program)
        }
        _ => Err(ProgramError::InvalidInstructionData),
    }
}
