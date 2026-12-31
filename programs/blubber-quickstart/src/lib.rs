//! Creates, appends to and migrates a queue with rent paid by a signer.
#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

mod migrate;
use blubber::guard::{self, IxCursor};
use blubber::pinocchio::{self, Payer};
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
    match cursor.take::<u8>()? {
        0 => {
            cursor.finish()?;
            let init = QueueInit {
                authority: *guard::require_signer(authority)?,
                values: &[],
            };
            let _ = pinocchio::create::<Queue>(state, program_id, funding, 0, None, init)?;
            Ok(())
        }
        1 => {
            let value = cursor.take::<u64>()?;
            cursor.finish()?;
            let signer = *guard::require_signer(authority)?;
            let mut h = pinocchio::open::<Queue>(state, program_id, |queue| {
                guard::require_authority(queue.authority(), &signer)
            })?;
            h.edit_grow(funding, |mut queue| Ok(queue.values().push(value)?))
        }
        2 => {
            cursor.finish()?;
            migrate::run(program_id, state, authority, payer, system_program)
        }
        _ => Err(ProgramError::InvalidInstructionData),
    }
}
