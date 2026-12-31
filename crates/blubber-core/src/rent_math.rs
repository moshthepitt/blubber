//! Verus-verified Solana rent, growth, and 2-band capped trim-refund arithmetic.
//!
//! All arithmetic operates on `u64` lamports and `u32` byte lengths (`<= 10 MiB`),
//! proving exact lamport conservation, post-shrink rent-exemption, and strict
//! surplus/deposit preservation (cannot siphon pre-existing SOL or CPI deposits).

#![cfg_attr(verus_only, allow(missing_docs))]
#![allow(clippy::question_mark, clippy::implicit_saturating_sub)]

use crate::envelope::HEADER_LEN;
use crate::error::{Error, ErrorKind, Result};
use vstd::prelude::*;

verus! {

/// Solana maximum permitted account data length (10 MiB).
pub const MAX_ACCOUNT_DATA_LEN: u32 = 10 * 1024 * 1024;

/// Solana maximum permitted per-instruction account data increase (10 KiB).
pub const MAX_PERMITTED_DATA_INCREASE: u32 = 10_240;

/// Planned lamport transfer and updated `funded_lamports` balance computed by [`decide_trim_refund_capped`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimRefundPlan {
    /// Leave all lamports in the state account (`funded_lamports` unchanged).
    NoTransfer,
    /// Transfer `amount` lamports from state to recipient, consuming `above_used` from `funded_lamports`.
    Transfer {
        /// Exact lamports transferred from state to recipient (`amount > 0`).
        amount: u64,
        /// Resulting state account lamports after transfer (`>= new_min`).
        state_lamports: u64,
        /// Resulting recipient account lamports after transfer (`>= recipient_min`).
        recipient_lamports: u64,
        /// Updated `funded_lamports` counter after consuming Band-2 funded shrinkage.
        new_funded_lamports: u64,
    },
}

/// Enforces Solana's payer post-transfer rent rule: remaining balance must be `0` or `>= min_balance`.
#[inline(always)]
pub fn check_payer_post_balance(
    balance: u64,
    deficit: u64,
    min_balance: u64,
) -> (result: Result<()>)
    ensures
        result.is_ok() == (balance >= deficit && (balance - deficit == 0 || balance - deficit >= min_balance)),
        result.is_err() ==> result == Err(Error::Fault { kind: ErrorKind::RentShortfall, offset: Error::NO_OFFSET }),
    no_unwind
{
    let rem = match balance.checked_sub(deficit) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::RentShortfall, Error::NO_OFFSET)),
    };
    if rem == 0 || rem >= min_balance {
        Ok(())
    } else {
        Err(Error::new(ErrorKind::RentShortfall, Error::NO_OFFSET))
    }
}

/// Computes total creation size (`16 + payload_len + reserve`), rejecting `reserve > 0` on fixed accounts.
#[inline(always)]
pub fn check_create_space(payload_len: u32, reserve: u32, is_fixed: bool) -> (result: Result<u32>)
    ensures
        match result {
            Ok(space) => !(is_fixed && reserve > 0)
                && payload_len as int + HEADER_LEN as int + reserve as int == space as int
                && space <= u32::MAX,
            Err(_) => (is_fixed && reserve > 0)
                || payload_len as int + HEADER_LEN as int + reserve as int > u32::MAX,
        },
    no_unwind
{
    if is_fixed && reserve > 0 {
        return Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET));
    }
    let used = match payload_len.checked_add(HEADER_LEN) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    match used.checked_add(reserve) {
        Some(v) => Ok(v),
        None => Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    }
}

/// Validates that an account creation size fits both Solana's 10 MiB cap and single-CPI 10 KiB limit.
#[inline(always)]
pub fn check_creation_space(space: u32) -> (result: Result<()>)
    ensures
        result.is_ok() == (space <= MAX_ACCOUNT_DATA_LEN && space <= MAX_PERMITTED_DATA_INCREASE),
    no_unwind
{
    if space > MAX_ACCOUNT_DATA_LEN {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }
    if space > MAX_PERMITTED_DATA_INCREASE {
        return Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET));
    }
    Ok(())
}

/// Computes target byte length for ensuring `bytes` of spare capacity beyond `used`,
/// enforcing `MAX_ACCOUNT_DATA_LEN` (10 MiB) and the per-instruction `resize_ceiling`.
///
/// Returns `Ok(None)` when `cur >= used` and `cur - used >= bytes`.
#[inline(always)]
pub fn check_spare_growth(
    cur: u32,
    used: u32,
    bytes: u32,
    fixed: bool,
    resize_ceiling: u32,
) -> (result: Result<Option<u32>>)
    ensures
        match result {
            Ok(None) => cur >= used && (cur - used) >= bytes,
            Ok(Some(target)) => !fixed
                && target as int == used as int + bytes as int
                && target > cur
                && target <= MAX_ACCOUNT_DATA_LEN
                && target <= resize_ceiling
                && (target - cur) <= MAX_PERMITTED_DATA_INCREASE,
            Err(_) => !(cur >= used && (cur - used) >= bytes),
        },
    no_unwind
{
    if cur >= used && cur - used >= bytes {
        return Ok(None);
    }
    if fixed {
        return Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET));
    }
    let target = match used.checked_add(bytes) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if target > MAX_ACCOUNT_DATA_LEN {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }
    if target > resize_ceiling {
        return Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET));
    }
    if target > cur && (target - cur) > MAX_PERMITTED_DATA_INCREASE {
        return Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET));
    }
    Ok(Some(target))
}

/// Exact Band-1 (below watermark) and Band-2 (above watermark, funded) refundable ceiling
/// components for [`decide_trim_refund_capped`].
pub open spec fn spec_below_wm(old_min: u64, new_min: u64, wm_min: u64) -> int {
    let below_top = if old_min <= wm_min { old_min } else { wm_min };
    if below_top > new_min { below_top as int - new_min as int } else { 0 }
}

/// Exact Band-2 (above watermark, capped by `funded_lamports`) refundable ceiling.
pub open spec fn spec_above_cap(
    old_min: u64,
    new_min: u64,
    wm_min: u64,
    funded_lamports: u64,
) -> int {
    let above_bot = if new_min >= wm_min { new_min } else { wm_min };
    let above_raw: int = if old_min > above_bot { old_min as int - above_bot as int } else { 0 };
    if above_raw <= funded_lamports as int { above_raw } else { funded_lamports as int }
}

/// Exact 2-band refundable rent ceiling for shrinking an account from `old_min` to `new_min`
/// given initial watermark rent `wm_min` and in-instruction payer funding `funded_lamports`.
///
/// - **Band 1 (below watermark):** `min(old_min, wm_min) - new_min` (clamped at 0): rent genuinely
///   freed by shrinking below the handle's watermark size.
/// - **Band 2 (above watermark):** `min(old_min - max(new_min, wm_min), funded_lamports)`: rent
///   genuinely freed from growth that was funded by a payer during this instruction.
pub open spec fn spec_max_refundable(
    old_min: u64,
    new_min: u64,
    wm_min: u64,
    funded_lamports: u64,
) -> int {
    spec_below_wm(old_min, new_min, wm_min) + spec_above_cap(old_min, new_min, wm_min, funded_lamports)
}

/// Exact post-trim `funded_lamports` balance: consumes Band 2 (`above_cap`) FIRST, then caps
/// remaining `funded_lamports` to the remaining above-watermark rent (`max(new_min, wm_min) - wm_min`)
/// so shrinking back to or below the watermark leaves zero phantom refundable funding.
pub open spec fn spec_new_funded(
    old_min: u64,
    new_min: u64,
    wm_min: u64,
    funded_lamports: u64,
    amount: u64,
) -> int {
    let above_cap = spec_above_cap(old_min, new_min, wm_min, funded_lamports);
    let above_used = if amount as int <= above_cap { amount as int } else { above_cap };
    let rem_funded = funded_lamports as int - above_used;
    let post_above = if new_min > wm_min { new_min as int - wm_min as int } else { 0 };
    if rem_funded <= post_above { rem_funded } else { post_above }
}

/// Computes the 2-band capped trim refund plan.
///
/// Guarantees:
/// 1. `state_lamports >= new_min` (else `RentShortfall`).
/// 2. Refund equals `min(state_lamports - new_min, below_wm + min(above_wm, funded_lamports))`
///    whenever `old_min > new_min` and recipient ends rent-exempt (`>= recipient_min`), so
///    pre-existing surplus SOL, vault collateral, and mid-ix CPI deposits can NEVER be siphoned.
/// 3. Exact lamport conservation: `state_after + recipient_after == state_lamports + recipient_lamports`.
/// 4. Recipient post-balance is `>= recipient_min` (otherwise returns `NoTransfer` rather than bricking).
/// 5. Band-2 (`funded_lamports`) is consumed FIRST and capped to `max(new_min, wm_min) - wm_min`,
///    eliminating phantom funding carryover on partial-surplus trims or repeated shrinks.
#[inline(always)]
pub fn decide_trim_refund_capped(
    state_lamports: u64,
    new_min: u64,
    old_min: u64,
    wm_min: u64,
    funded_lamports: u64,
    recipient_lamports: u64,
    recipient_min: u64,
) -> (result: Result<TrimRefundPlan>)
    ensures
        match result {
            Ok(TrimRefundPlan::NoTransfer) => {
                let raw_surplus = state_lamports as int - new_min as int;
                let max_ref = spec_max_refundable(old_min, new_min, wm_min, funded_lamports);
                let amt = if raw_surplus <= max_ref { raw_surplus } else { max_ref };
                &&& state_lamports >= new_min
                &&& (raw_surplus == 0
                    || old_min <= new_min
                    || amt == 0
                    || recipient_lamports as int + amt < recipient_min as int)
            },
            Ok(TrimRefundPlan::Transfer {
                amount,
                state_lamports: s_after,
                recipient_lamports: r_after,
                new_funded_lamports,
            }) => {
                let raw_surplus = state_lamports as int - new_min as int;
                let max_ref = spec_max_refundable(old_min, new_min, wm_min, funded_lamports);
                &&& state_lamports >= new_min
                &&& old_min > new_min
                &&& amount > 0
                &&& amount as int == (if raw_surplus <= max_ref { raw_surplus } else { max_ref })
                &&& s_after == state_lamports - amount
                &&& s_after >= new_min
                &&& r_after == recipient_lamports + amount
                &&& r_after >= recipient_min
                &&& s_after as int + r_after as int == state_lamports as int + recipient_lamports as int
                &&& new_funded_lamports as int == spec_new_funded(old_min, new_min, wm_min, funded_lamports, amount)
                &&& new_funded_lamports <= funded_lamports
                &&& (new_min <= wm_min ==> new_funded_lamports == 0)
            },
            Err(e) => (state_lamports < new_min && e == Error::Fault { kind: ErrorKind::RentShortfall, offset: Error::NO_OFFSET })
                || (state_lamports >= new_min && old_min > new_min
                    && {
                        let raw_surplus = state_lamports as int - new_min as int;
                        let max_ref = spec_max_refundable(old_min, new_min, wm_min, funded_lamports);
                        let amt = if raw_surplus <= max_ref { raw_surplus } else { max_ref };
                        amt > 0 && recipient_lamports as int + amt > u64::MAX
                    }
                    && e == Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: Error::NO_OFFSET }),
        },
    no_unwind
{
    let raw_surplus = match state_lamports.checked_sub(new_min) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::RentShortfall, Error::NO_OFFSET)),
    };
    if raw_surplus == 0 || old_min <= new_min {
        return Ok(TrimRefundPlan::NoTransfer);
    }

    let below_top = if old_min <= wm_min { old_min } else { wm_min };
    let below_wm = if below_top > new_min { below_top - new_min } else { 0u64 };

    let above_bot = if new_min >= wm_min { new_min } else { wm_min };
    let above_raw = if old_min > above_bot { old_min - above_bot } else { 0u64 };
    let above_cap = if above_raw <= funded_lamports { above_raw } else { funded_lamports };

    // Because `below_wm <= below_top <= old_min` and `above_cap <= above_raw == old_min - above_bot`,
    // `below_wm + above_cap <= old_min - new_min <= u64::MAX` (never overflows!).
    let max_refundable = below_wm + above_cap;
    let amount = if raw_surplus <= max_refundable { raw_surplus } else { max_refundable };
    if amount == 0 {
        return Ok(TrimRefundPlan::NoTransfer);
    }

    let recipient_after = match recipient_lamports.checked_add(amount) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if recipient_after < recipient_min {
        return Ok(TrimRefundPlan::NoTransfer);
    }

    // Consume Band 2 (in-ix funded) FIRST, then clamp to remaining above-watermark rent.
    let above_used = if amount <= above_cap { amount } else { above_cap };
    let rem_funded = funded_lamports - above_used;
    let post_above = if new_min > wm_min { new_min - wm_min } else { 0u64 };
    let new_funded_lamports = if rem_funded <= post_above { rem_funded } else { post_above };
    let state_after = state_lamports - amount;

    Ok(TrimRefundPlan::Transfer {
        amount,
        state_lamports: state_after,
        recipient_lamports: recipient_after,
        new_funded_lamports,
    })
}

} // verus!
