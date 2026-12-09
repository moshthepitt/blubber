//! Creation CPIs run before acquiring a Blubber data lease.

use super::{
    check_funding, minimum_balance, CreateOptions, Funding, MAX_PERMITTED_DATA_INCREASE,
    MAX_STORAGE,
};
use crate::{ErrorKind, Result};
use ::pinocchio::{
    address::{address_eq, MAX_SEEDS},
    cpi::{Seed, Signer},
    error::ProgramError,
    AccountView, Address,
};
use pinocchio_system::instructions::{
    CreateAccount, CreateAccountAllowPrefund, Funding as SystemFunding,
};

/// Creates the system account before the generated writer acquires a data lease.
#[doc(hidden)]
#[inline(never)]
pub fn create_with_options(
    state: &AccountView,
    owner: &Address,
    space: u32,
    options: CreateOptions<'_>,
) -> Result<()> {
    check_funding(state, owner, options.funding)?;
    preflight_accounts(state, space)?;
    let state_seeds_buf;
    let state_signer = if let Some(group) = options.state_seeds {
        state_seeds_buf = signer_seeds(state, owner, group)?;
        Some(Signer::from(&state_seeds_buf[..group.len()]))
    } else {
        if !state.is_signer() {
            return Err(ProgramError::MissingRequiredSignature.into());
        }
        None
    };
    let payer = match options.funding {
        Funding::Prepaid => None,
        Funding::TopUp { payer, .. } => Some(payer),
        Funding::TopUpSigned(pda) => Some(pda.payer),
    };
    let lamports = funding_amount(state, payer, space)?;
    let payer_seeds_buf;
    let payer_signer = match options.funding {
        Funding::TopUpSigned(pda) if lamports != 0 => {
            payer_seeds_buf = signer_seeds(pda.payer, owner, pda.seeds)?;
            Some(Signer::from(&payer_seeds_buf[..pda.seeds.len()]))
        }
        _ => None,
    };
    let invoke = |signers: &[Signer]| match payer {
        Some(payer) if state.lamports() == 0 => CreateAccount {
            from: payer,
            to: state,
            lamports,
            space: u64::from(space),
            owner,
        }
        .invoke_signed(signers),
        _ => CreateAccountAllowPrefund {
            to: state,
            owner,
            space: u64::from(space),
            funding: payer
                .and_then(|from| (lamports != 0).then_some(SystemFunding { from, lamports })),
        }
        .invoke_signed(signers),
    };
    match (state_signer, payer_signer) {
        (None, None) => invoke(&[])?,
        (Some(a), None) | (None, Some(a)) => invoke(&[a])?,
        (Some(a), Some(b)) => invoke(&[a, b])?,
    }
    Ok(())
}

/// Legacy creation helper forwarding to [`create_with_options`].
#[doc(hidden)]
#[inline(never)]
pub fn create(
    state: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
    owner: &Address,
    space: u32,
    _prefunded: bool,
    seeds_with_bump: Option<&[&[u8]]>,
) -> Result<()> {
    let mut options = CreateOptions::new(Funding::TopUp {
        payer,
        system_program,
    });
    if let Some(seeds) = seeds_with_bump {
        options = options.with_pda_seeds(seeds);
    }
    create_with_options(state, owner, space, options)
}

fn preflight_accounts(state: &AccountView, space: u32) -> Result<()> {
    if address_eq(state.address(), &pinocchio_system::ID) {
        return Err(ErrorKind::DuplicateAccount.into());
    }
    if !state.is_writable() {
        return Err(ErrorKind::NotWritable.into());
    }
    if state.executable() {
        return Err(ErrorKind::Unauthorized.into());
    }
    state
        .check_borrow_mut()
        .map_err(|_| ErrorKind::BorrowConflict)?;
    if !state.owned_by(&pinocchio_system::ID) || !state.is_data_empty() {
        return Err(ErrorKind::AlreadyInitialized.into());
    }
    creation_space(space)?;
    Ok(())
}

fn creation_space(space: u32) -> Result<()> {
    if space as usize > MAX_STORAGE {
        return Err(ErrorKind::Capacity.into());
    }
    // The safe SDK exposes no saved-original-length getter. Empty System
    // accounts always have at least this caller reservation; never probe or
    // resize a System-owned account to discover a larger one before CPI.
    if space as usize > MAX_PERMITTED_DATA_INCREASE {
        return Err(ErrorKind::GrowthLimit.into());
    }
    Ok(())
}

fn funding_amount(state: &AccountView, payer: Option<&AccountView>, space: u32) -> Result<u64> {
    let minimum = minimum_balance(space as usize)?;
    let deficit = minimum.saturating_sub(state.lamports());
    if deficit == 0 {
        return Ok(0);
    }
    let Some(payer) = payer else {
        return Err(ErrorKind::RentShortfall.into());
    };
    payer
        .lamports()
        .checked_sub(deficit)
        .ok_or(ErrorKind::RentShortfall)?;
    Ok(deficit)
}

pub(crate) fn verify_pda_seeds(
    account: &AccountView,
    owner: &Address,
    seeds: &[&[u8]],
) -> Result<()> {
    let address =
        Address::create_program_address(seeds, owner).map_err(|_| ProgramError::InvalidSeeds)?;
    if !address_eq(&address, account.address()) {
        return Err(ProgramError::InvalidSeeds.into());
    }
    Ok(())
}

pub(crate) fn signer_seeds<'a>(
    account: &AccountView,
    owner: &Address,
    seeds: &[&'a [u8]],
) -> Result<[Seed<'a>; MAX_SEEDS]> {
    verify_pda_seeds(account, owner, seeds)?;
    // Address derivation above checks the SDK's 16-seed/32-byte limits.
    let mut signer = core::array::from_fn(|_| Seed::from(&[][..]));
    for (out, bytes) in signer.iter_mut().zip(seeds) {
        *out = Seed::from(*bytes);
    }
    Ok(signer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_limits_check_the_absolute_cap_before_the_cpi_window() {
        for size in [0, 12, MAX_PERMITTED_DATA_INCREASE] {
            assert_eq!(creation_space(size as u32), Ok(()));
        }
        for size in [MAX_PERMITTED_DATA_INCREASE + 1, MAX_STORAGE] {
            assert_eq!(
                creation_space(size as u32),
                Err(ErrorKind::GrowthLimit.into())
            );
        }
        for size in [MAX_STORAGE + 1, u32::MAX as usize] {
            assert_eq!(creation_space(size as u32), Err(ErrorKind::Capacity.into()));
        }
    }
}
