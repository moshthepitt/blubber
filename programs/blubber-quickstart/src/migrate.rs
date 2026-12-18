//! In-place Borsh-to-Blubber `Queue` migration (`Opcode 2`).

use crate::Queue;
use blubber::pinocchio::{self, Payer, PrefixMigration};
use blubber::pinocchio_sdk::{error::ProgramError, AccountView, Address};
use blubber::prelude::*;

// The first eight bytes of SHA-256("account:Queue") in the deployed format.
const BORSH_QUEUE: [u8; 8] = [0xcc, 0xa7, 0x06, 0xf7, 0x14, 0x21, 0x02, 0xbc];

// docs:start borsh-migrate
pub(crate) fn run(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
) -> blubber::Result<()> {
    if !authority.is_signer() {
        return Err(ProgramError::MissingRequiredSignature.into());
    }
    pinocchio::migrate_prefix::<Queue>(
        state,
        program_id,
        Payer::Signer {
            payer,
            system_program,
        },
        0,
        |old| {
            let (identity, body) = old.split_first_chunk::<8>().ok_or(ErrorKind::Truncated)?;
            if *identity != BORSH_QUEUE {
                return Err(ErrorKind::Discriminator.into());
            }
            let (stored_authority, list) =
                body.split_first_chunk::<32>().ok_or(ErrorKind::Truncated)?;
            if *stored_authority != authority.address().to_bytes() {
                return Err(ErrorKind::Unauthorized.into());
            }
            let (count, items) = list.split_first_chunk::<4>().ok_or(ErrorKind::Truncated)?;
            let item_bytes = u32::from_le_bytes(*count)
                .checked_mul(8)
                .ok_or(ErrorKind::ArithmeticOverflow)?;
            if items.len() != item_bytes as usize {
                return Err(ProgramError::InvalidAccountData.into());
            }
            // Every u64 bit pattern is valid: the checked Borsh body is already a valid Queue payload.
            Ok(PrefixMigration {
                old_prefix_len: 8,
                payload_len: body.len(),
            })
        },
    )?;
    Ok(())
}
// docs:end borsh-migrate
