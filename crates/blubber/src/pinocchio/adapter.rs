//! Closure-scoped Pinocchio adapter for Blubber v0.5 accounts.
//!
//! - No resize, trim or byte mutation in `Drop`
//! - No heap fallback during account growth
//! - Skips `Rent::get()` when non-growing or when existing spare bytes cover the request
//! - Always checks owner, writability, liveness (`lamports > 0`) and account header
//!   before transferring lamports or resizing

use ::pinocchio::{
    account::MAX_PERMITTED_DATA_INCREASE,
    sysvars::{rent::Rent, Sysvar},
    AccountView, Address, Resize as SdkResize,
};

use super::{
    authenticate, check_funding, check_refund, creation, refund_balances, transfer_signed,
    CreateOptions, Funding, PdaPayer, MAX_STORAGE,
};
use crate::session::{
    commit_prefix_migration, init_slice_measured, preflight_prefix_migration,
    validate_account_bytes, validate_envelope_only, write_migrated_slice_measured, ENVELOPE_LEN,
};
use crate::{Account, ErrorKind, Result};

/// Rent-funding party for account creation or growth.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Payer<'a> {
    /// The state account already holds sufficient lamports to cover rent.
    #[default]
    Prepaid,
    /// A writable System-owned signer funds any net rent deficit.
    Signer {
        /// Writable signer owned by the System Program with empty data.
        payer: &'a AccountView,
        /// The executable System Program account.
        system_program: &'a AccountView,
    },
    /// A System-owned PDA funds any net rent deficit via `invoke_signed`.
    Pda {
        /// Writable System-owned PDA with empty data.
        payer: &'a AccountView,
        /// The executable System Program account.
        system_program: &'a AccountView,
        /// Complete PDA signer seeds including bump.
        seeds: &'a [&'a [u8]],
    },
}

/// Capacity policy for [`edit`] and [`edit_unchecked`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Grow<'a> {
    /// Never resize and never call `Rent::get()`. Edits must fit within existing spare bytes.
    #[default]
    None,
    /// Ensure at least `bytes` of spare capacity beyond `used_len` before entering the edit.
    ///
    /// If `account.data_len() - used_len >= bytes`, skips both `resize` and `Rent::get()`.
    Spare {
        /// Minimum spare bytes required beyond current `used_len`.
        bytes: u32,
        /// Payer covering any net rent deficit if resizing is needed.
        payer: Payer<'a>,
    },
}

/// Opens a checked immutable view over a Pinocchio account (validates owner, liveness,
/// discriminator, `used_len`, and full Format 1 payload).
#[inline]
pub fn read<A: Account>(
    state: &AccountView,
    owner: &Address,
    f: impl FnOnce(&A::View<'_>) -> Result<()>,
) -> Result<()> {
    read_with::<A, ()>(state, owner, f)
}

/// Opens a checked immutable view over a Pinocchio account and returns a value `R`.
#[inline]
pub fn read_with<A: Account, R>(
    state: &AccountView,
    owner: &Address,
    f: impl FnOnce(&A::View<'_>) -> Result<R>,
) -> Result<R> {
    authenticate(state, owner)?;
    let guard = state.try_borrow().map_err(|_| ErrorKind::BorrowConflict)?;
    let view = <A as Account>::read(&guard)?;
    f(&view)
}

/// Opens an unchecked immutable view over a Pinocchio account (validates owner, liveness,
/// discriminator, `used_len`, and `MIN_ACCOUNT_LEN` without scanning the full payload).
///
/// Ideal for pre-growth authorization checks (`v.authority() == *auth.address()`) before
/// invoking [`edit`] with [`Grow::Spare`].
#[inline]
pub fn read_unchecked<A: Account>(
    state: &AccountView,
    owner: &Address,
    f: impl FnOnce(&A::View<'_>) -> Result<()>,
) -> Result<()> {
    read_unchecked_with::<A, ()>(state, owner, f)
}

/// Opens an unchecked immutable view over a Pinocchio account and returns a value `R`.
#[inline]
pub fn read_unchecked_with<A: Account, R>(
    state: &AccountView,
    owner: &Address,
    f: impl FnOnce(&A::View<'_>) -> Result<R>,
) -> Result<R> {
    authenticate(state, owner)?;
    let guard = state.try_borrow().map_err(|_| ErrorKind::BorrowConflict)?;
    let view = A::read_unchecked(&guard)?;
    f(&view)
}

/// Opens a checked mutable edit session over a Pinocchio account.
///
/// Validates owner, writability, liveness, envelope, and full Format 1 payload BEFORE any
/// rent transfer or account resize. `Drop` performs zero mutation and zero resizing.
#[inline]
pub fn edit<A: Account>(
    state: &mut AccountView,
    owner: &Address,
    grow: Grow<'_>,
    f: impl FnOnce(&mut A::Edit<'_>) -> Result<()>,
) -> Result<()> {
    edit_inner::<A, ()>(state, owner, grow, true, f)
}

/// Opens a checked mutable edit session over a Pinocchio account and returns a value `R`.
#[inline]
pub fn edit_with<A: Account, R>(
    state: &mut AccountView,
    owner: &Address,
    grow: Grow<'_>,
    f: impl FnOnce(&mut A::Edit<'_>) -> Result<R>,
) -> Result<R> {
    edit_inner::<A, R>(state, owner, grow, true, f)
}

/// Opens an unchecked mutable edit session over a Pinocchio account.
///
/// Validates owner, writability, liveness, discriminator, `used_len`, and `MIN_ACCOUNT_LEN`
/// BEFORE any rent transfer or resize, without a full pre-scan.
#[inline]
pub fn edit_unchecked<A: Account>(
    state: &mut AccountView,
    owner: &Address,
    grow: Grow<'_>,
    f: impl FnOnce(&mut A::Edit<'_>) -> Result<()>,
) -> Result<()> {
    edit_inner::<A, ()>(state, owner, grow, false, f)
}

/// Opens an unchecked mutable edit session over a Pinocchio account and returns a value `R`.
#[inline]
pub fn edit_unchecked_with<A: Account, R>(
    state: &mut AccountView,
    owner: &Address,
    grow: Grow<'_>,
    f: impl FnOnce(&mut A::Edit<'_>) -> Result<R>,
) -> Result<R> {
    edit_inner::<A, R>(state, owner, grow, false, f)
}

fn edit_inner<A: Account, R>(
    state: &mut AccountView,
    owner: &Address,
    grow: Grow<'_>,
    checked: bool,
    f: impl FnOnce(&mut A::Edit<'_>) -> Result<R>,
) -> Result<R> {
    authenticate(state, owner)?;
    if !state.is_writable() {
        return Err(ErrorKind::NotWritable.into());
    }

    match grow {
        Grow::None => {
            let mut guard = state
                .try_borrow_mut()
                .map_err(|_| ErrorKind::BorrowConflict)?;
            if checked {
                A::edit(&mut guard, f)
            } else {
                A::edit_unchecked(&mut guard, f)
            }
        }
        Grow::Spare { bytes, payer } => {
            // 1. Verify exclusive borrow & validate envelope/payload BEFORE any resize or CPI.
            state
                .check_borrow_mut()
                .map_err(|_| ErrorKind::BorrowConflict)?;
            let (used_len, current_len) = {
                let guard = state.try_borrow().map_err(|_| ErrorKind::BorrowConflict)?;
                let used = if checked {
                    validate_account_bytes::<A>(&guard)?
                } else {
                    validate_envelope_only::<A>(&guard)?
                };
                (used, guard.len())
            };

            if let Some(target_len) =
                check_spare_growth(current_len, used_len, bytes, A::FIXED_SIZE.is_some())?
            {
                grow_and_fund(state, owner, current_len, target_len, payer)?;
            }

            // 2. Borrow mutably ONCE. If `checked`, bytes were already validated in step 1!
            let mut guard = state
                .try_borrow_mut()
                .map_err(|_| ErrorKind::BorrowConflict)?;
            A::edit_unchecked(&mut guard, f)
        }
    }
}

#[inline]
fn check_spare_growth(
    current_len: usize,
    used_len: u32,
    bytes: u32,
    is_fixed: bool,
) -> Result<Option<usize>> {
    let spare = current_len.saturating_sub(used_len as usize);
    if spare >= bytes as usize {
        return Ok(None);
    }
    if is_fixed {
        return Err(ErrorKind::GrowthLimit.into());
    }
    let target_len = used_len
        .checked_add(bytes)
        .ok_or(ErrorKind::ArithmeticOverflow)? as usize;
    if target_len > MAX_STORAGE {
        return Err(ErrorKind::Capacity.into());
    }
    let growth = target_len.saturating_sub(current_len);
    if growth > MAX_PERMITTED_DATA_INCREASE {
        return Err(ErrorKind::GrowthLimit.into());
    }
    Ok(Some(target_len))
}

#[inline(never)]
fn grow_and_fund(
    state: &mut AccountView,
    owner: &Address,
    current_len: usize,
    target_len: usize,
    payer: Payer<'_>,
) -> Result<()> {
    let minimum = Rent::get()?.try_minimum_balance(target_len)?;
    let balance = state.lamports();
    let deficit = minimum.saturating_sub(balance);

    // Preflight payer & funding BEFORE mutating account length or transferring lamports.
    if deficit > 0 {
        match payer {
            Payer::Prepaid => return Err(ErrorKind::RentShortfall.into()),
            Payer::Signer {
                payer: from,
                system_program,
            } => {
                check_funding(
                    state,
                    owner,
                    Funding::TopUp {
                        payer: from,
                        system_program,
                    },
                )?;
                if from.lamports() < deficit {
                    return Err(ErrorKind::RentShortfall.into());
                }
            }
            Payer::Pda {
                payer: from,
                system_program,
                seeds,
            } => {
                let pda = PdaPayer {
                    payer: from,
                    system_program,
                    seeds,
                };
                check_funding(state, owner, Funding::TopUpSigned(&pda))?;
                if from.lamports() < deficit {
                    return Err(ErrorKind::RentShortfall.into());
                }
            }
        }
    }

    // Resize FIRST so a runtime InvalidRealloc fails before any lamports are moved.
    state.resize(target_len)?;
    if deficit == 0 {
        return Ok(());
    }

    let transfer_res: Result<()> = match payer {
        Payer::Prepaid => Err(ErrorKind::RentShortfall.into()),
        Payer::Signer { payer: from, .. } => pinocchio_system::instructions::Transfer {
            from,
            to: state,
            lamports: deficit,
        }
        .invoke()
        .map_err(Into::into),
        Payer::Pda {
            payer: from, seeds, ..
        } => transfer_signed(from, state, deficit, seeds),
    };
    if let Err(err) = transfer_res {
        let _ = state.resize(current_len);
        return Err(err);
    }
    Ok(())
}

/// Creates a new Solana account and initializes it with `A::init`, allocating
/// `encoded_len + reserve` bytes in one atomic step.
#[inline]
pub fn create<A: Account>(
    state: &mut AccountView,
    owner: &Address,
    payer: Payer<'_>,
    reserve: u32,
    pda_seeds: Option<&[&[u8]]>,
    init: A::Init<'_>,
) -> Result<u32> {
    if A::DISCRIMINATOR == [0u8; 8] {
        return Err(ErrorKind::InvalidSchema.into());
    }
    let payload_len = A::measure(&init)?;
    let used_len = payload_len
        .checked_add(ENVELOPE_LEN as u32)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    let space = used_len
        .checked_add(reserve)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    match payer {
        Payer::Prepaid => create_with_funding(state, owner, space, Funding::Prepaid, pda_seeds)?,
        Payer::Signer {
            payer: from,
            system_program,
        } => create_with_funding(
            state,
            owner,
            space,
            Funding::TopUp {
                payer: from,
                system_program,
            },
            pda_seeds,
        )?,
        Payer::Pda {
            payer: from,
            system_program,
            seeds,
        } => {
            let pda = PdaPayer {
                payer: from,
                system_program,
                seeds,
            };
            create_with_funding(state, owner, space, Funding::TopUpSigned(&pda), pda_seeds)?;
        }
    }
    let mut guard = state
        .try_borrow_mut()
        .map_err(|_| ErrorKind::BorrowConflict)?;
    // System CreateAccount/Allocate already zeroes account data; skip redundant measure & tail zero.
    init_slice_measured::<A>(&mut guard, payload_len, init, false)
}

#[inline(always)]
fn check_writable_authenticated(state: &AccountView, owner: &Address) -> Result<()> {
    authenticate(state, owner)?;
    if !state.is_writable() {
        return Err(ErrorKind::NotWritable.into());
    }
    state
        .check_borrow_mut()
        .map_err(|_| ErrorKind::BorrowConflict.into())
}

#[inline]
fn create_with_funding<'a>(
    state: &mut AccountView,
    owner: &Address,
    space: u32,
    funding: Funding<'a>,
    pda_seeds: Option<&[&[u8]]>,
) -> Result<()> {
    let mut opts = CreateOptions::new(funding);
    if let Some(s) = pda_seeds {
        opts = opts.with_pda_seeds(s);
    }
    creation::create_with_options(state, owner, space, opts)
}

/// Explicitly trims a Blubber account down to its active `used_len` and, when
/// `refund_to` is `Some`, refunds any lamports above the new rent-exempt minimum.
///
/// Explicit operation - Blubber never resizes or refunds in `Drop`.
#[inline]
pub fn trim<A: Account>(
    state: &mut AccountView,
    owner: &Address,
    refund_to: Option<&mut AccountView>,
) -> Result<u32> {
    check_writable_authenticated(state, owner)?;
    if let Some(recipient) = refund_to.as_deref() {
        check_refund(state, recipient)?;
    }
    let (used_len, current_len) = {
        let guard = state.try_borrow().map_err(|_| ErrorKind::BorrowConflict)?;
        (validate_envelope_only::<A>(&guard)?, guard.len())
    };
    let rent = Rent::get()?;
    let minimum = rent.try_minimum_balance(used_len as usize)?;
    let balance = state.lamports();
    if balance < minimum {
        return Err(ErrorKind::RentShortfall.into());
    }
    // Validate refund arithmetic and recipient rent exemption BEFORE mutating account data (Theorem A).
    let next_balances = if let Some(recipient) = refund_to.as_deref() {
        let surplus = balance.saturating_sub(minimum);
        if surplus > 0 {
            let (state_bal, recip_bal) = refund_balances(balance, recipient.lamports(), surplus)?;
            let recip_min = rent.try_minimum_balance(recipient.data_len())?;
            if recip_bal < recip_min {
                return Err(ErrorKind::RentShortfall.into());
            }
            Some((state_bal, recip_bal))
        } else {
            None
        }
    } else {
        None
    };
    if (used_len as usize) < current_len {
        state.resize(used_len as usize)?;
    }
    if let (Some(recipient), Some((state_bal, recip_bal))) = (refund_to, next_balances) {
        state.set_lamports(state_bal);
        recipient.set_lamports(recip_bal);
    }
    Ok(used_len)
}

/// Explicitly closes a typed Blubber account `A`, verifying its discriminator and exclusive
/// borrow before draining all lamports to `recipient` and calling `AccountView::close()`.
#[inline]
pub fn close<A: Account>(
    state: &mut AccountView,
    owner: &Address,
    recipient: &mut AccountView,
) -> Result<()> {
    check_writable_authenticated(state, owner)?;
    check_refund(state, recipient)?;
    {
        let guard = state.try_borrow().map_err(|_| ErrorKind::BorrowConflict)?;
        let _ = validate_envelope_only::<A>(&guard)?;
    }
    let amount = state.lamports();
    let next_recipient = recipient
        .lamports()
        .checked_add(amount)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    if next_recipient > 0
        && next_recipient < Rent::get()?.try_minimum_balance(recipient.data_len())?
    {
        return Err(ErrorKind::RentShortfall.into());
    }
    state.set_lamports(0);
    recipient.set_lamports(next_recipient);
    state.close()?;
    Ok(())
}

/// Legacy byte range returned by [`migrate_prefix`]'s authentication callback.
///
/// Identifies a Format 1-compatible payload already residing at
/// `old[old_prefix_len .. old_prefix_len + payload_len]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefixMigration {
    /// Byte offset where the reusable payload starts in the legacy account buffer.
    pub old_prefix_len: usize,
    /// Exact byte length of the reusable payload.
    pub payload_len: usize,
}

#[inline(always)]
fn check_migration_target(current_len: usize, used_len: u32, reserve: u32) -> Result<usize> {
    let min_target = used_len
        .checked_add(reserve)
        .ok_or(ErrorKind::ArithmeticOverflow)? as usize;
    let target_len = current_len.max(min_target);
    if target_len > MAX_STORAGE {
        return Err(ErrorKind::Capacity.into());
    }
    if target_len.saturating_sub(current_len) > MAX_PERMITTED_DATA_INCREASE {
        return Err(ErrorKind::GrowthLimit.into());
    }
    Ok(target_len)
}

/// Migrates an existing account in place when its legacy body is already a valid
/// Format 1 payload for `A` (for example Borsh-to-Blubber accounts that only need
/// the 4-byte `used_len` word inserted after the 8-byte discriminator).
///
/// Authenticates owner, writability, liveness, exclusive borrow, legacy bytes via
/// `check_old`, and full Format 1 payload validity BEFORE any rent transfer or resize.
/// Supports `Payer::Prepaid`, `Payer::Signer`, and `Payer::Pda`, never shrinks
/// implicitly (use [`trim`] explicitly), and writes `A::DISCRIMINATOR` last.
#[inline(never)]
pub fn migrate_prefix<A: Account>(
    state: &mut AccountView,
    owner: &Address,
    payer: Payer<'_>,
    reserve: u32,
    check_old: impl FnOnce(&[u8]) -> Result<PrefixMigration>,
) -> Result<u32> {
    if A::DISCRIMINATOR == [0u8; 8] {
        return Err(ErrorKind::InvalidSchema.into());
    }
    check_writable_authenticated(state, owner)?;
    let (spec, current_len, used_len) = {
        let old = state.try_borrow().map_err(|_| ErrorKind::BorrowConflict)?;
        let spec = check_old(&old)?;
        let used_len =
            preflight_prefix_migration::<A>(&old, spec.old_prefix_len, spec.payload_len)?;
        (spec, old.len(), used_len)
    };

    let target_len = check_migration_target(current_len, used_len, reserve)?;
    if target_len > current_len {
        grow_and_fund(state, owner, current_len, target_len, payer)?;
    }

    let mut data = state
        .try_borrow_mut()
        .map_err(|_| ErrorKind::BorrowConflict)?;
    // Payload was already validated before resize; move bytes and publish envelope.
    commit_prefix_migration::<A>(&mut data, spec.old_prefix_len, spec.payload_len, used_len)
}

/// Migrates an existing account to a new Format 1 account `A` by decoding the legacy
/// state into `T`, building `A::Init`, growing and funding rent if needed, and writing
/// the new Format 1 layout with `A::DISCRIMINATOR` published last.
///
/// Authenticates owner, writability, liveness, exclusive borrow, legacy decoding,
/// measurement, and rent funding BEFORE mutating account data or resizing.
#[inline(never)]
pub fn migrate<A: Account, T>(
    state: &mut AccountView,
    owner: &Address,
    payer: Payer<'_>,
    reserve: u32,
    decode_old: impl FnOnce(&[u8]) -> Result<T>,
    build_init: impl for<'a> FnOnce(&'a T) -> Result<A::Init<'a>>,
) -> Result<u32> {
    if A::DISCRIMINATOR == [0u8; 8] {
        return Err(ErrorKind::InvalidSchema.into());
    }
    check_writable_authenticated(state, owner)?;
    let (legacy, current_len) = {
        let old = state.try_borrow().map_err(|_| ErrorKind::BorrowConflict)?;
        (decode_old(&old)?, old.len())
    };
    let init = build_init(&legacy)?;
    let payload_len = A::measure(&init)?;
    let used_len = payload_len
        .checked_add(ENVELOPE_LEN as u32)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    let target_len = check_migration_target(current_len, used_len, reserve)?;
    if target_len > current_len {
        grow_and_fund(state, owner, current_len, target_len, payer)?;
    }
    let mut data = state
        .try_borrow_mut()
        .map_err(|_| ErrorKind::BorrowConflict)?;
    write_migrated_slice_measured::<A>(&mut data, payload_len, init)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    #[test]
    fn spare_growth_enforces_max_storage_capacity_before_cpi_window() {
        let current = MAX_STORAGE - 100;
        let used = current as u32;
        assert_eq!(
            check_spare_growth(current, used, 200, false).unwrap_err(),
            Error::from(ErrorKind::Capacity)
        );
        assert_eq!(
            check_spare_growth(100, 100, (MAX_PERMITTED_DATA_INCREASE + 1) as u32, false)
                .unwrap_err(),
            Error::from(ErrorKind::GrowthLimit)
        );
        assert_eq!(
            check_spare_growth(100, 100, 1, true).unwrap_err(),
            Error::from(ErrorKind::GrowthLimit)
        );
        assert_eq!(check_spare_growth(120, 100, 20, false).unwrap(), None);
        assert_eq!(check_spare_growth(120, 100, 32, false).unwrap(), Some(132));
        assert_eq!(
            check_spare_growth(120, 100, u32::MAX, false).unwrap_err(),
            Error::from(ErrorKind::ArithmeticOverflow)
        );
        assert_eq!(
            check_migration_target(120, 100, u32::MAX).unwrap_err(),
            Error::from(ErrorKind::ArithmeticOverflow)
        );
    }
}
