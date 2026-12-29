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
pub fn process_instruction(
    program_id: &Address,
    accounts: &mut [AccountView],
    data: &[u8],
) -> ProgramResult {
    let [state, authority, payer, system_program] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let mut cursor = IxCursor::new(data);
    let funding = Payer::Signer {
        payer,
        system_program,
    };
    match cursor.take_u8()? {
        0 => {
            cursor.finish()?;
            let init = QueueInit {
                authority: *guard::require_signer(authority)?,
                values: &[],
            };
            pinocchio::create::<Queue>(state, program_id, funding, 0, StateAuth::Signer, init)
        }
        1 => {
            let value = cursor.take_u64()?;
            cursor.finish()?;
            let signer = *guard::require_signer(authority)?;
            let grow = Grow::Spare {
                bytes: 8,
                payer: funding,
            };
            pinocchio::account::<Queue>(state, program_id)
                .authorize(|queue| guard::require_authority(queue.authority(), &signer))?
                .grow(grow)?
                .edit(|mut queue| Ok(queue.values().push(value)?))
        }
        2 => {
            cursor.finish()?;
            migrate::run(program_id, state, authority, payer, system_program)
        }
        _ => Err(ProgramError::InvalidInstructionData),
    }
}
