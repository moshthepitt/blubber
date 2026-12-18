//! Closure-scoped Pinocchio adapter for Blubber v0.5 accounts.
//!
//! - No heap fallback during account growth
//! - No resize, trim or byte mutation in `Drop`
//! - Skips `Rent::get()` when non-growing or when existing spare bytes cover the request
//! - Checks owner, writability, liveness and account header before any lamport transfer or resize

mod adapter;
mod creation;

use crate::{ErrorKind, Result};
use ::pinocchio::{
    account::MAX_PERMITTED_DATA_INCREASE,
    address::address_eq,
    sysvars::{rent::Rent, Sysvar},
    AccountView, Address,
};

pub use adapter::{
    close, create, edit, edit_unchecked, edit_unchecked_with, edit_with, migrate, migrate_prefix,
    read, read_unchecked, read_unchecked_with, read_with, trim, Grow, Payer, PrefixMigration,
};

/// Maximum Solana account data length in bytes (10 MiB).
pub const MAX_STORAGE: usize = 10_485_760;

#[derive(Clone, Copy)]
pub(crate) struct PdaPayer<'a> {
    pub(crate) payer: &'a AccountView,
    pub(crate) system_program: &'a AccountView,
    pub(crate) seeds: &'a [&'a [u8]],
}

#[derive(Clone, Copy, Default)]
pub(crate) enum Funding<'a> {
    #[default]
    Prepaid,
    TopUp {
        payer: &'a AccountView,
        system_program: &'a AccountView,
    },
    TopUpSigned(&'a PdaPayer<'a>),
}

#[derive(Clone, Copy)]
pub(crate) struct CreateOptions<'a> {
    pub(crate) funding: Funding<'a>,
    pub(crate) state_seeds: Option<&'a [&'a [u8]]>,
}

impl<'a> CreateOptions<'a> {
    pub(crate) const fn new(funding: Funding<'a>) -> Self {
        Self {
            funding,
            state_seeds: None,
        }
    }

    pub(crate) const fn with_pda_seeds(mut self, seeds: &'a [&'a [u8]]) -> Self {
        self.state_seeds = Some(seeds);
        self
    }
}

#[inline(always)]
fn minimum_balance(len: usize) -> Result<u64> {
    Ok(Rent::get()?.try_minimum_balance(len)?)
}

#[inline(always)]
fn authenticate(account: &AccountView, owner: &Address) -> Result<()> {
    if !account.owned_by(owner) {
        return Err(ErrorKind::WrongOwner.into());
    }
    if account.executable() {
        return Err(ErrorKind::Unauthorized.into());
    }
    if account.lamports() == 0 {
        return Err(ErrorKind::Closed.into());
    }
    if account.data_len() > MAX_STORAGE {
        return Err(ErrorKind::Capacity.into());
    }
    Ok(())
}

#[inline(always)]
fn refund_balances(state: u64, recipient: u64, amount: u64) -> Result<(u64, u64)> {
    let next_state = state
        .checked_sub(amount)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    let next_recipient = recipient
        .checked_add(amount)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    Ok((next_state, next_recipient))
}

#[cold]
#[inline(never)]
fn transfer_signed(
    payer: &AccountView,
    state: &AccountView,
    lamports: u64,
    seeds: &[&[u8]],
) -> Result<()> {
    let signer_seeds = creation::build_signer_seeds(seeds);
    let signer = [::pinocchio::cpi::Signer::from(&signer_seeds[..seeds.len()])];
    pinocchio_system::instructions::Transfer {
        from: payer,
        to: state,
        lamports,
    }
    .invoke_signed(&signer)?;
    Ok(())
}

#[inline(always)]
fn check_funding(state: &AccountView, owner: &Address, funding: Funding<'_>) -> Result<()> {
    match funding {
        Funding::Prepaid => Ok(()),
        Funding::TopUp {
            payer,
            system_program,
        } => {
            check_funding_parties(state, payer, system_program)?;
            check_payer_access(payer, true)
        }
        Funding::TopUpSigned(pda) => {
            check_funding_parties(state, pda.payer, pda.system_program)?;
            check_payer_access(pda.payer, false)?;
            creation::verify_pda_seeds(pda.payer, owner, pda.seeds)
        }
    }
}

#[inline(always)]
fn check_funding_parties(
    state: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
) -> Result<()> {
    if address_eq(state.address(), payer.address())
        || address_eq(state.address(), system_program.address())
        || address_eq(payer.address(), system_program.address())
    {
        return Err(ErrorKind::DuplicateAccount.into());
    }
    if !address_eq(system_program.address(), &pinocchio_system::ID) || !system_program.executable()
    {
        return Err(ErrorKind::InvalidPayer.into());
    }
    Ok(())
}

fn check_payer_access(payer: &AccountView, require_signer: bool) -> Result<()> {
    if (require_signer && !payer.is_signer())
        || !payer.is_writable()
        || !payer.owned_by(&pinocchio_system::ID)
        || !payer.is_data_empty()
        || payer.executable()
    {
        return Err(ErrorKind::InvalidPayer.into());
    }
    payer
        .check_borrow_mut()
        .map_err(|_| ErrorKind::BorrowConflict)?;
    Ok(())
}

fn check_refund(state: &AccountView, recipient: &AccountView) -> Result<()> {
    if address_eq(state.address(), recipient.address())
        || address_eq(recipient.address(), &pinocchio_system::ID)
    {
        return Err(ErrorKind::DuplicateAccount.into());
    }
    check_refund_access(recipient)
}

fn check_refund_access(recipient: &AccountView) -> Result<()> {
    if !recipient.is_writable() {
        return Err(ErrorKind::NotWritable.into());
    }
    if recipient.executable() {
        return Err(ErrorKind::Unauthorized.into());
    }
    recipient
        .check_borrow_mut()
        .map_err(|_| ErrorKind::BorrowConflict)?;
    Ok(())
}
