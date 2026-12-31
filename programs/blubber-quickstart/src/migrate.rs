//! In-place Borsh-to-Blubber `Queue` migration (`Opcode 2`).

use crate::{Queue, QueuePrefix};
use blubber::guard;
use blubber::pinocchio_sdk::{
    error::ProgramError,
    sysvars::{rent::Rent, Sysvar},
    AccountView, Address, ProgramResult, Resize as _,
};
use blubber::prelude::*;
use blubber::transform::migrate_legacy;
use pinocchio_system::instructions::Transfer;

// First eight bytes of SHA-256("account:Queue") in the legacy Borsh format.
const BORSH_QUEUE: [u8; 8] = [0xcc, 0xa7, 0x06, 0xf7, 0x14, 0x21, 0x02, 0xbc];

// docs:start borsh-migrate
pub(crate) fn run(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
) -> ProgramResult {
    let signer = *guard::require_signer(authority)?;
    if !state.owned_by(program_id) {
        return Err(Error::from(ErrorKind::WrongOwner).into());
    }
    if state.executable() {
        return Err(Error::from(ErrorKind::Unauthorized).into());
    }
    if state.lamports() == 0 {
        return Err(Error::from(ErrorKind::Closed).into());
    }
    guard::require_writable(state)?;
    state.check_borrow_mut()?;

    let old_len = {
        let old = state.try_borrow()?;
        let (identity, body) = old
            .split_first_chunk::<8>()
            .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::Truncated)))?;
        if *identity != BORSH_QUEUE {
            return Err(Error::from(ErrorKind::Discriminator).into());
        }
        let (stored_auth, list) = body
            .split_first_chunk::<32>()
            .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::Truncated)))?;
        guard::require_authority(Address::new_from_array(*stored_auth), &signer)?;
        let (count, items) = list
            .split_first_chunk::<4>()
            .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::Truncated)))?;
        let item_bytes = u32::from_le_bytes(*count)
            .checked_mul(8)
            .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::ArithmeticOverflow)))?;
        if items.len() != item_bytes as usize {
            return Err(ProgramError::InvalidAccountData);
        }
        old.len()
    };

    // Blubber's 16-byte header replaces the 8-byte Borsh discriminator (+8 B total).
    let new_len = old_len
        .checked_add(8)
        .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::ArithmeticOverflow)))?;
    let rent = Rent::get()?;
    let deficit = rent
        .try_minimum_balance(new_len)?
        .saturating_sub(state.lamports());
    if deficit > 0 {
        guard::require_distinct(&[state.address(), payer.address(), system_program.address()])?;
        guard::require_program(system_program, &pinocchio_system::ID)?;
        let _ = guard::require_signer(payer)?;
        guard::require_writable(payer)?;
        if !payer.owned_by(&pinocchio_system::ID) || !payer.is_data_empty() || payer.executable() {
            return Err(Error::from(ErrorKind::InvalidPayer).into());
        }
        payer.check_borrow_mut()?;
        let payer_min = rent.try_minimum_balance(payer.data_len())?;
        let rem = payer
            .lamports()
            .checked_sub(deficit)
            .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::RentShortfall)))?;
        if rem != 0 && rem < payer_min {
            return Err(Error::from(ErrorKind::RentShortfall).into());
        }
    }

    state.resize(new_len)?;
    if deficit > 0 {
        let xfer = Transfer {
            from: payer,
            to: state,
            lamports: deficit,
        }
        .invoke();
        if let Err(e) = xfer {
            let _ = state.resize(old_len);
            return Err(e);
        }
    }

    let mut data = state.try_borrow_mut()?;
    let old_used = u32::try_from(old_len)
        .map_err(|_| ProgramError::from(Error::from(ErrorKind::ArithmeticOverflow)))?;
    migrate_legacy::<Queue>(&mut data, &BORSH_QUEUE, 40, old_used, |prefix| {
        let (_, auth_slice) = prefix.split_at(8);
        let (auth_bytes, _) = auth_slice
            .split_first_chunk::<32>()
            .ok_or_else(|| Error::from(ErrorKind::Truncated))?;
        Ok(QueuePrefix {
            authority: Address::new_from_array(*auth_bytes),
            values: Var,
        })
    })?;
    Ok(())
}
// docs:end borsh-migrate
