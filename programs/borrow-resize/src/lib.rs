//! SBF Pinocchio v2 lifecycle acceptance program for Blubber v0.8.
//!
//! Exercises `create` (signer & canonical PDA, `Payer::{Prepaid, Signer, Pda}`, reserve),
//! `read`, `verify`, `open` -> `reserve` / `edit` / `edit_grow`, `trim(None | Some(recipient))`,
//! `close` tombstone, `cpi_locked`, nested multi-account edits, legacy migration,
//! and 3-way `MapMut::get_disjoint_mut`.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

use ::pinocchio::{
    cpi::{invoke, set_return_data, Seed, Signer},
    error::ProgramError,
    instruction::{InstructionAccount, InstructionView},
    sysvars::{rent::Rent, Sysvar},
    AccountView, Address, ProgramResult, Resize as _,
};
use blubber::guard::{self, IxCursor};
use blubber::pinocchio::{self as bp, Payer};
use blubber::prelude::*;
use pinocchio_system::instructions::Transfer;

blubber::entrypoint!(process_instruction, 5);

/// Lifecycle test vault account.
#[blubber::account]
pub struct LifecycleVault {
    /// Authorized signer.
    pub authority: Address,
    /// Fixed array field (`[u16; 4]: Fixed`).
    pub fees_bps: [u16; 4],
    /// Monotonic counter.
    pub counter: u64,
    /// Sorted map of balances for `upsert` & `get_disjoint_mut<3>`.
    pub balances: Map<Address, u64>,
    /// Variable string notes.
    pub notes: List<Str>,
    /// Fixed list for atomic batch `extend`.
    pub scores: List<u64>,
}

/// Seed helper for tests.
pub fn seed(authority: Address) -> LifecycleVaultInit<'static> {
    LifecycleVaultInit {
        authority,
        fees_bps: [10, 20, 30, 40],
        counter: 0,
        balances: &[],
        notes: &[],
        scores: &[],
    }
}

#[inline(never)]
fn run_migrate_legacy(
    program_id: &Address,
    accounts: &mut [AccountView],
    mut ix: IxCursor<'_>,
) -> ProgramResult {
    let mode = ix.take::<u8>()?;
    let reserve = u32::from(ix.take::<u16>()?);
    let bump = if mode == 2 {
        Some(ix.take::<u8>()?)
    } else {
        None
    };
    ix.finish()?;

    let (state, payer_opt) = match mode {
        0 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            (state, None)
        }
        1 | 2 => {
            let [state, payer, sys, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            (state, Some((&*payer, &*sys)))
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    };

    if !state.owned_by(program_id) {
        return Err(Error::from(ErrorKind::WrongOwner).into());
    }
    if state.lamports() == 0 {
        return Err(Error::from(ErrorKind::Closed).into());
    }
    guard::require_writable(state)?;
    state.check_borrow_mut()?;

    let (authority, counter, base_fee, cur_len) = {
        let old = state.try_borrow()?;
        if old.len() < 50 {
            return Err(Error::from(ErrorKind::Truncated).into());
        }
        if &old[..8] != b"LEGACY01" {
            return Err(Error::from(ErrorKind::Discriminator).into());
        }
        let mut auth = [0u8; 32];
        auth.copy_from_slice(&old[8..40]);
        let counter = u64::from_le_bytes([
            old[40], old[41], old[42], old[43], old[44], old[45], old[46], old[47],
        ]);
        let base_fee = u16::from_le_bytes([old[48], old[49]]);
        (Address::new_from_array(auth), counter, base_fee, old.len())
    };

    let init = LifecycleVaultInit {
        authority,
        fees_bps: [base_fee, 20, 30, 40],
        counter,
        balances: &[],
        notes: &[],
        scores: &[],
    };
    let used = LifecycleVault::encoded_len_of(&init)?;
    let needed = used
        .checked_add(reserve)
        .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::ArithmeticOverflow)))?
        as usize;
    let target = cur_len.max(needed);

    if target > cur_len {
        let rent = Rent::get()?;
        let deficit = rent
            .try_minimum_balance(target)?
            .saturating_sub(state.lamports());
        if deficit > 0 {
            let (payer, sys) = payer_opt
                .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::RentShortfall)))?;
            guard::require_distinct(&[state.address(), payer.address(), sys.address()])?;
            guard::require_program(sys, &pinocchio_system::ID)?;
            guard::require_writable(payer)?;
            if bump.is_none() {
                let _ = guard::require_signer(payer)?;
            }
            let payer_min = rent.try_minimum_balance(payer.data_len())?;
            let rem = payer
                .lamports()
                .checked_sub(deficit)
                .ok_or_else(|| ProgramError::from(Error::from(ErrorKind::RentShortfall)))?;
            if rem != 0 && rem < payer_min {
                return Err(Error::from(ErrorKind::RentShortfall).into());
            }
            state.resize(target)?;
            let res = if let Some(b) = bump {
                let bs = [b];
                let seeds = [
                    Seed::from(b"treasury".as_slice()),
                    Seed::from(bs.as_slice()),
                ];
                Transfer {
                    from: payer,
                    to: state,
                    lamports: deficit,
                }
                .invoke_signed(&[Signer::from(&seeds)])
            } else {
                Transfer {
                    from: payer,
                    to: state,
                    lamports: deficit,
                }
                .invoke()
            };
            if let Err(e) = res {
                let _ = state.resize(cur_len);
                return Err(e);
            }
        } else {
            state.resize(target)?;
        }
    }

    let mut data = state.try_borrow_mut()?;
    data.fill(0);
    let written = LifecycleVault::init(&mut data, init)?;
    set_return_data(&written.to_le_bytes());
    Ok(())
}

/// Dispatches Pinocchio v2 lifecycle opcodes.
pub fn process_instruction(
    program_id: &Address,
    accounts: &mut [AccountView],
    raw_ix: &[u8],
) -> ProgramResult {
    let mut ix = IxCursor::new(raw_ix);
    let op = ix.take::<u8>()?;
    match op {
        // 0: create signer state + Payer::Signer + reserve: [0, reserve_lo?, reserve_hi?]
        0 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let reserve = if ix.is_empty() {
                0
            } else {
                let r = u32::from(ix.take::<u16>()?);
                ix.finish()?;
                r
            };
            let actor = *payer.address();
            let _ = bp::create::<LifecycleVault>(
                state,
                program_id,
                Payer::Signer {
                    payer,
                    system_program,
                },
                reserve,
                None,
                seed(actor),
            )?;
            Ok(())
        }
        // 1: create canonical PDA state funded by Signer: [1] (or [1, _bump])
        1 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            if !ix.is_empty() {
                let _ = ix.take::<u8>()?;
                ix.finish()?;
            }
            let actor = *payer.address();
            let funding = Payer::Signer {
                payer,
                system_program,
            };
            let _ = bp::create::<LifecycleVault>(
                state,
                program_id,
                funding,
                0,
                Some(&[b"vault"]),
                seed(actor),
            )?;
            Ok(())
        }
        // 2: create Signer state funded by Payer::Pda: [2, payer_bump]
        2 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let bump = ix.take::<u8>()?;
            ix.finish()?;
            let bs = [bump];
            let pda_seeds: [&[u8]; 2] = [b"treasury", &bs];
            let actor = *payer.address();
            let _ = bp::create::<LifecycleVault>(
                state,
                program_id,
                Payer::Pda {
                    payer,
                    system_program,
                    seeds: &pda_seeds,
                },
                0,
                None,
                seed(actor),
            )?;
            Ok(())
        }
        // 3: full-verified read -> returns counter + notes.len() (u64 LE)
        3 => {
            ix.finish()?;
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            bp::verify::<LifecycleVault>(state, program_id)?;
            let out = bp::read::<LifecycleVault, _>(state, program_id, |v| {
                Ok(v.counter().wrapping_add(u64::from(v.notes()?.len()?)))
            })?;
            set_return_data(&out.to_le_bytes());
            Ok(())
        }
        // 4: safe lazy read -> returns counter (u64 LE) without payload scan
        4 => {
            ix.finish()?;
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let out = bp::read::<LifecycleVault, _>(state, program_id, |v| Ok(v.counter()))?;
            set_return_data(&out.to_le_bytes());
            Ok(())
        }
        // 5: authorize-before-grow edit with reserve + Payer::Signer: [5, spare_lo, spare_hi]
        5 => {
            let spare = u32::from(ix.take::<u16>()?);
            ix.finish()?;
            let [state, auth, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let actor = *guard::require_signer(auth)?;
            let mut h = bp::open::<LifecycleVault>(state, program_id, |v| {
                guard::require_authority(v.authority(), &actor)
            })?;
            h.reserve(
                spare,
                Payer::Signer {
                    payer,
                    system_program,
                },
            )?;
            h.edit(|mut v| {
                let next = v.counter() + 1;
                v.set_counter(next);
                let cur = v.balances().get(&actor)?.unwrap_or(0);
                let _ = v.balances().upsert(&actor, cur + 100)?;
                v.notes().push("ok")?;
                Ok(())
            })
        }
        // 6: in-place edit (0 Rent::get, 0 CPIs)
        6 => {
            ix.finish()?;
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            open_vault(state, program_id)?.edit(|mut v| {
                let next = v.counter() + 1;
                v.set_counter(next);
                v.scores().extend(&[10, 20])?;
                Ok(())
            })
        }
        // 7: reserve with Payer::Prepaid: [7, spare_lo, spare_hi]
        7 => {
            let spare = u32::from(ix.take::<u16>()?);
            ix.finish()?;
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let mut h = open_vault(state, program_id)?;
            h.reserve(spare, Payer::Prepaid)?;
            h.edit(|mut v| {
                let next = v.counter() + 1;
                v.set_counter(next);
                v.notes().push("prepaid")?;
                Ok(())
            })
        }
        // 8: reserve with Payer::Pda: [8, spare_lo, spare_hi, bump]
        8 => {
            let spare = u32::from(ix.take::<u16>()?);
            let bump = ix.take::<u8>()?;
            ix.finish()?;
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let bs = [bump];
            let pda_seeds: [&[u8]; 2] = [b"treasury", &bs];
            let mut h = open_vault(state, program_id)?;
            h.reserve(
                spare,
                Payer::Pda {
                    payer,
                    system_program,
                    seeds: &pda_seeds,
                },
            )?;
            h.edit(|mut v| {
                let next = v.counter() + 1;
                v.set_counter(next);
                v.notes().push("pda")?;
                Ok(())
            })
        }
        // 9: Failure-after-write inside edit closure -> atomic rollback
        9 => {
            ix.finish()?;
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            open_vault(state, program_id)?.edit(|mut v| {
                v.set_counter(999);
                v.set_fees_bps([1, 2, 3, 4]);
                Err(Error::from(ErrorKind::Unauthorized).into())
            })
        }
        // 10 | 20: explicit trim with capped refund (recipient dust-safe)
        10 | 20 => {
            ix.finish()?;
            let [state, recipient, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let mut h = open_vault(state, program_id)?;
            let _ = h.trim(Some(recipient))?;
            Ok(())
        }
        // 11: explicit trim without refund (0 Rent::get)
        11 => {
            ix.finish()?;
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let mut h = open_vault(state, program_id)?;
            let _ = h.trim(None)?;
            Ok(())
        }
        // 12: explicit close writing [0xFF; 8] tombstone + draining lamports to recipient
        12 => {
            ix.finish()?;
            let [state, recipient, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            open_vault(state, program_id)?.close(recipient)
        }
        // 13: edit -> self-CPI verified read -> second edit in ONE instruction
        13 => {
            ix.finish()?;
            let [state, payer, system_program, self_prog, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            {
                let mut h = open_vault(state, program_id)?;
                h.reserve(
                    64,
                    Payer::Signer {
                        payer,
                        system_program,
                    },
                )?;
                h.edit(|mut v| {
                    let next = v.counter() + 1;
                    v.set_counter(next);
                    v.notes().push("before-cpi")?;
                    Ok(())
                })?;
            }
            {
                let state_ref: &AccountView = &*state;
                let ix_accounts = [InstructionAccount::readonly(state_ref.address())];
                let cpi_ix = InstructionView {
                    program_id: self_prog.address(),
                    accounts: &ix_accounts,
                    data: &[3],
                };
                invoke(&cpi_ix, &[state_ref])?;
            }
            open_vault(state, program_id)?.edit(|mut v| {
                let next = v.counter() + 10;
                v.set_counter(next);
                v.notes().push("after-cpi")?;
                Ok(())
            })
        }
        // 14: 3-way get_disjoint_mut transfer on Map<Address, u64>
        14 => {
            ix.finish()?;
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let a = Address::new_from_array([1; 32]);
            let b = Address::new_from_array([2; 32]);
            let c = Address::new_from_array([3; 32]);
            open_vault(state, program_id)?.edit(|mut v| {
                let mut bal = v.balances();
                let [mut src, mut dst, mut fee] = bal.get_disjoint_mut([&a, &b, &c])?;
                src.set(src.get() - 100);
                dst.set(dst.get() + 99);
                fee.set(fee.get() + 1);
                Ok(())
            })
        }
        // 15: dual-PDA create (canonical PDA state funded by Payer::Pda): [15, _state_bump, payer_bump]
        15 => {
            let _state_bump = ix.take::<u8>()?;
            let payer_bump = ix.take::<u8>()?;
            ix.finish()?;
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let pb = [payer_bump];
            let payer_seeds: [&[u8]; 2] = [b"treasury", &pb];
            let actor = *payer.address();
            let _ = bp::create::<LifecycleVault>(
                state,
                program_id,
                Payer::Pda {
                    payer,
                    system_program,
                    seeds: &payer_seeds,
                },
                0,
                Some(&[b"vault"]),
                seed(actor),
            )?;
            Ok(())
        }
        // 16: verify + edit + second edit returning updated counters via return data
        16 => {
            ix.finish()?;
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let mut h = open_vault(state, program_id)?;
            h.verify()?;
            let checked = h.edit(|mut v| {
                let next = v.counter().wrapping_add(3);
                v.set_counter(next);
                Ok(next)
            })?;
            let lazy = h.edit(|mut v| {
                let next = v.counter().wrapping_add(4);
                v.set_counter(next);
                Ok(next)
            })?;
            let mut ret = [0u8; 16];
            ret[..8].copy_from_slice(&checked.to_le_bytes());
            ret[8..16].copy_from_slice(&lazy.to_le_bytes());
            set_return_data(&ret);
            Ok(())
        }
        // 17: legacy migration
        17 => run_migrate_legacy(program_id, accounts, ix),
        // 18: cpi_locked reentrancy guard check: [18, reenter_bool]
        18 => {
            let reenter = ix.take::<bool>()?;
            ix.finish()?;
            let [state, rest @ ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let mut h = open_vault(state, program_id)?;
            bp::cpi_locked(&mut h, |[state_ref]| {
                if !reenter {
                    return Ok(());
                }
                let [self_prog, ..] = rest else {
                    return Err(ProgramError::NotEnoughAccountKeys);
                };
                let metas = [InstructionAccount::readonly(state_ref.address())];
                let cpi = InstructionView {
                    program_id: self_prog.address(),
                    accounts: &metas,
                    data: &[3],
                };
                invoke(&cpi, &[state_ref])
            })
        }
        // 19: nested two-vault transfer with distinctness guard
        19 => {
            let delta = ix.take::<u64>()?;
            ix.finish()?;
            let [a, b, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            guard::require_distinct(&[a.address(), b.address()])?;
            let mut ha = bp::open::<LifecycleVault>(a, program_id, |_| Ok(()))?;
            let mut hb = bp::open::<LifecycleVault>(b, program_id, |_| Ok(()))?;
            ha.edit(|mut va| {
                hb.edit(|mut vb| {
                    let na = va
                        .counter()
                        .checked_sub(delta)
                        .ok_or(Error::from(ErrorKind::ArithmeticOverflow))?;
                    let nb = vb
                        .counter()
                        .checked_add(delta)
                        .ok_or(Error::from(ErrorKind::ArithmeticOverflow))?;
                    va.set_counter(na);
                    vb.set_counter(nb);
                    Ok(())
                })
            })
        }
        // 21 & 22: Repeat-trim and duplicate-view ABA regressions
        21 | 22 => run_trim_aba_regressions(program_id, accounts, op, ix),
        _ => Err(ProgramError::InvalidInstructionData),
    }
}

#[inline(never)]
fn open_vault<'a>(
    v: &'a mut AccountView,
    program_id: &'a Address,
) -> core::result::Result<bp::Handle<'a, LifecycleVault>, ProgramError> {
    bp::open::<LifecycleVault>(v, program_id, |_| Ok(()))
}

#[inline(never)]
fn run_trim_aba_regressions(
    program_id: &Address,
    accounts: &mut [AccountView],
    op: u8,
    mut ix: IxCursor<'_>,
) -> ProgramResult {
    let spare = u32::from(ix.take::<u16>()?);
    ix.finish()?;
    if op == 21 {
        let [state, recipient, ..] = accounts else {
            return Err(ProgramError::NotEnoughAccountKeys);
        };
        let mut h = open_vault(state, program_id)?;
        let r1 = h.trim(Some(recipient))?;
        h.reserve(spare, Payer::Prepaid)?;
        let r2 = h.trim(Some(recipient))?;
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&r1.to_le_bytes());
        out[8..16].copy_from_slice(&r2.to_le_bytes());
        set_return_data(&out);
        Ok(())
    } else {
        let [v1, v2, recipient, ..] = accounts else {
            return Err(ProgramError::NotEnoughAccountKeys);
        };
        let mut h1 = open_vault(v1, program_id)?;
        let mut h2 = open_vault(v2, program_id)?;
        let _ = h1.trim(Some(recipient))?;
        h1.reserve(spare, Payer::Prepaid)?;
        let _ = h2.trim(Some(recipient))?;
        Ok(())
    }
}
