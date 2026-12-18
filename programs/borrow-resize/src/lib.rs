//! SBF Pinocchio lifecycle acceptance program for Blubber v0.5.
//!
//! Exercises `create`, `read`, `read_unchecked`, `edit`, `edit_unchecked`,
//! `Grow::{None, Spare}`, `Payer::{Prepaid, Signer, Pda}`, `trim`, `close`,
//! authorize-before-growth, failure-after-write rollback, and CPI reopen.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

use blubber::prelude::*;
use pinocchio::{
    cpi::invoke,
    error::ProgramError,
    instruction::{InstructionAccount, InstructionView},
    AccountView, Address, ProgramResult,
};

#[cfg(target_os = "solana")]
pinocchio::program_entrypoint!(process_instruction, 5);
#[cfg(target_os = "solana")]
pinocchio::no_allocator!();
#[cfg(target_os = "solana")]
pinocchio::nostd_panic_handler!();

/// Lifecycle test vault account.
#[blubber::account]
pub struct LifecycleVault {
    /// Authorized signer.
    pub authority: Address,
    /// Fixed array field (`[u16; 4]: Fixed`).
    pub fees_bps: [u16; 4],
    /// Monotonic counter.
    pub counter: u64,
    /// Balances map for `upsert` & `get_disjoint_mut<3>`.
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

/// Dispatches v0.5 Pinocchio lifecycle opcodes.
pub fn process_instruction(
    program_id: &Address,
    accounts: &mut [AccountView],
    ix: &[u8],
) -> ProgramResult {
    let (&op, rest) = ix
        .split_first()
        .ok_or(ProgramError::InvalidInstructionData)?;
    match op {
        // 0: create with Payer::Signer + reserve: [0, reserve_lo, reserve_hi]
        0 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let reserve = match rest {
                [lo, hi] => u32::from(u16::from_le_bytes([*lo, *hi])),
                [] => 0,
                _ => return Err(ProgramError::InvalidInstructionData),
            };
            let actor = *payer.address();
            blubber::pinocchio::create::<LifecycleVault>(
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
        // 1: create PDA state funded by Signer: [1, state_bump]
        1 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let [bump] = *rest else {
                return Err(ProgramError::InvalidInstructionData);
            };
            let bump_slice = [bump];
            let seeds: [&[u8]; 2] = [b"vault", &bump_slice];
            let actor = *payer.address();
            blubber::pinocchio::create::<LifecycleVault>(
                state,
                program_id,
                Payer::Signer {
                    payer,
                    system_program,
                },
                0,
                Some(&seeds),
                seed(actor),
            )?;
            Ok(())
        }
        // 2: create funded by Payer::Pda: [2, payer_bump]
        2 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let [bump] = *rest else {
                return Err(ProgramError::InvalidInstructionData);
            };
            let bump_slice = [bump];
            let pda_seeds: [&[u8]; 2] = [b"treasury", &bump_slice];
            let actor = *payer.address();
            blubber::pinocchio::create::<LifecycleVault>(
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
        // 3: checked read -> returns counter (u64 LE)
        3 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let out =
                blubber::pinocchio::read_with::<LifecycleVault, u64>(state, program_id, |v| {
                    Ok(v.counter().wrapping_add(v.notes()?.len() as u64))
                })?;
            pinocchio::cpi::set_return_data(&out.to_le_bytes());
            Ok(())
        }
        // 4: unchecked read -> returns counter (u64 LE) without payload scan
        4 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let out = blubber::pinocchio::read_unchecked_with::<LifecycleVault, u64>(
                state,
                program_id,
                |v| Ok(v.counter()),
            )?;
            pinocchio::cpi::set_return_data(&out.to_le_bytes());
            Ok(())
        }
        // 5: authorize-before-growth edit with Grow::Spare + Payer::Signer: [5, spare_lo, spare_hi]
        5 => {
            let [state, auth, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let [lo, hi] = *rest else {
                return Err(ProgramError::InvalidInstructionData);
            };
            let spare = u32::from(u16::from_le_bytes([lo, hi]));
            if !auth.is_signer() {
                return Err(ProgramError::MissingRequiredSignature);
            }
            blubber::pinocchio::read_unchecked::<LifecycleVault>(state, program_id, |v| {
                if v.authority() != *auth.address() {
                    return Err(ErrorKind::Unauthorized.into());
                }
                Ok(())
            })?;
            let actor = *auth.address();
            blubber::pinocchio::edit::<LifecycleVault>(
                state,
                program_id,
                Grow::Spare {
                    bytes: spare,
                    payer: Payer::Signer {
                        payer,
                        system_program,
                    },
                },
                |v| {
                    v.set_counter(v.counter() + 1);
                    v.balances().upsert(actor, 0, |bal| {
                        *bal += 100;
                        Ok(())
                    })?;
                    v.notes().push("ok")?;
                    Ok(())
                },
            )?;
            Ok(())
        }
        // 6: Grow::None edit (0 Rent::get, 0 CPIs)
        6 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            blubber::pinocchio::edit::<LifecycleVault>(state, program_id, Grow::None, |v| {
                v.set_counter(v.counter() + 1);
                v.scores().extend(&[10, 20])?;
                Ok(())
            })?;
            Ok(())
        }
        // 7: Grow::Spare with Payer::Prepaid: [7, spare_lo, spare_hi]
        7 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let [lo, hi] = *rest else {
                return Err(ProgramError::InvalidInstructionData);
            };
            let spare = u32::from(u16::from_le_bytes([lo, hi]));
            blubber::pinocchio::edit::<LifecycleVault>(
                state,
                program_id,
                Grow::Spare {
                    bytes: spare,
                    payer: Payer::Prepaid,
                },
                |v| {
                    v.set_counter(v.counter() + 1);
                    v.notes().push("prepaid")
                },
            )?;
            Ok(())
        }
        // 8: Grow::Spare with Payer::Pda: [8, spare_lo, spare_hi, bump]
        8 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let [lo, hi, bump] = *rest else {
                return Err(ProgramError::InvalidInstructionData);
            };
            let spare = u32::from(u16::from_le_bytes([lo, hi]));
            let bump_slice = [bump];
            let pda_seeds: [&[u8]; 2] = [b"treasury", &bump_slice];
            blubber::pinocchio::edit::<LifecycleVault>(
                state,
                program_id,
                Grow::Spare {
                    bytes: spare,
                    payer: Payer::Pda {
                        payer,
                        system_program,
                        seeds: &pda_seeds,
                    },
                },
                |v| {
                    v.set_counter(v.counter() + 1);
                    v.notes().push("pda")
                },
            )?;
            Ok(())
        }
        // 9: Failure-after-write inside edit closure -> atomic rollback
        9 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            blubber::pinocchio::edit::<LifecycleVault>(state, program_id, Grow::None, |v| {
                v.set_counter(999);
                v.set_fees_bps([1, 2, 3, 4]);
                Err(ErrorKind::Unauthorized.into())
            })?;
            Ok(())
        }
        // 10: explicit trim with refund to recipient
        10 => {
            let [state, recipient, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            blubber::pinocchio::trim::<LifecycleVault>(state, program_id, Some(recipient))?;
            Ok(())
        }
        // 11: explicit trim without refund
        11 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            blubber::pinocchio::trim::<LifecycleVault>(state, program_id, None)?;
            Ok(())
        }
        // 12: explicit close draining all lamports to recipient
        12 => {
            let [state, recipient, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            blubber::pinocchio::close::<LifecycleVault>(state, program_id, recipient)?;
            Ok(())
        }
        // 13: edit -> self-CPI checked read -> second edit in ONE instruction (zero Drop magic!)
        13 => {
            let [state, payer, system_program, self_prog, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            blubber::pinocchio::edit::<LifecycleVault>(
                state,
                program_id,
                Grow::Spare {
                    bytes: 64,
                    payer: Payer::Signer {
                        payer,
                        system_program,
                    },
                },
                |v| {
                    v.set_counter(v.counter() + 1);
                    v.notes().push("before-cpi")
                },
            )?;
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
            blubber::pinocchio::edit::<LifecycleVault>(state, program_id, Grow::None, |v| {
                v.set_counter(v.counter() + 10);
                v.notes().push("after-cpi")
            })?;
            Ok(())
        }
        // 14: 3-way get_disjoint_mut transfer on Map<Address, u64>
        14 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let a = Address::new_from_array([1; 32]);
            let b = Address::new_from_array([2; 32]);
            let c = Address::new_from_array([3; 32]);
            blubber::pinocchio::edit_unchecked::<LifecycleVault>(
                state,
                program_id,
                Grow::None,
                |v| {
                    let mut bal = v.balances().fixed_mut()?;
                    let [mut src, mut dst, mut fee] = bal.get_disjoint_mut([&a, &b, &c])?;
                    src.update(|x| *x -= 100)?;
                    dst.update(|x| *x += 99)?;
                    fee.update(|x| *x += 1)?;
                    Ok(())
                },
            )?;
            Ok(())
        }
        // 15: create dual-PDA (PDA state funded by Payer::Pda): [15, state_bump, payer_bump]
        15 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let [state_bump, payer_bump] = *rest else {
                return Err(ProgramError::InvalidInstructionData);
            };
            let sb = [state_bump];
            let pb = [payer_bump];
            let state_seeds: [&[u8]; 2] = [b"vault", &sb];
            let payer_seeds: [&[u8]; 2] = [b"treasury", &pb];
            let actor = *payer.address();
            blubber::pinocchio::create::<LifecycleVault>(
                state,
                program_id,
                Payer::Pda {
                    payer,
                    system_program,
                    seeds: &payer_seeds,
                },
                0,
                Some(&state_seeds),
                seed(actor),
            )?;
            Ok(())
        }
        // 16: edit_with + edit_unchecked_with returning updated counter via return data
        16 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let checked = blubber::pinocchio::edit_with::<LifecycleVault, u64>(
                state,
                program_id,
                Grow::None,
                |v| {
                    let next = v.counter().wrapping_add(3);
                    v.set_counter(next);
                    Ok(next)
                },
            )?;
            let unchecked = blubber::pinocchio::edit_unchecked_with::<LifecycleVault, u64>(
                state,
                program_id,
                Grow::None,
                |v| {
                    let next = v.counter().wrapping_add(4);
                    v.set_counter(next);
                    Ok(next)
                },
            )?;
            let mut ret = [0u8; 16];
            ret[..8].copy_from_slice(&checked.to_le_bytes());
            ret[8..16].copy_from_slice(&unchecked.to_le_bytes());
            pinocchio::cpi::set_return_data(&ret);
            Ok(())
        }
        // 17: pinocchio::migrate from a 50-byte legacy format ("LEGACY01" || authority || counter || fee0)
        //     ix = [17, payer_mode(0=Prepaid, 1=Signer, 2=Pda), reserve_lo, reserve_hi, bump?]
        17 => {
            let (&mode, tail) = rest
                .split_first()
                .ok_or(ProgramError::InvalidInstructionData)?;
            if tail.len() < 2 {
                return Err(ProgramError::InvalidInstructionData);
            }
            let reserve = u32::from(u16::from_le_bytes([tail[0], tail[1]]));
            let mut bump_buf = [0u8; 1];
            let mut pda_seeds: [&[u8]; 2] = [b"treasury", &[]];
            let (state, payer) = match mode {
                0 => {
                    let [state, ..] = accounts else {
                        return Err(ProgramError::NotEnoughAccountKeys);
                    };
                    (state, Payer::Prepaid)
                }
                1 => {
                    let [state, payer, system_program, ..] = accounts else {
                        return Err(ProgramError::NotEnoughAccountKeys);
                    };
                    (
                        state,
                        Payer::Signer {
                            payer,
                            system_program,
                        },
                    )
                }
                2 => {
                    let [state, payer, system_program, ..] = accounts else {
                        return Err(ProgramError::NotEnoughAccountKeys);
                    };
                    let Some(&bump) = tail.get(2) else {
                        return Err(ProgramError::InvalidInstructionData);
                    };
                    bump_buf[0] = bump;
                    pda_seeds[1] = &bump_buf;
                    (
                        state,
                        Payer::Pda {
                            payer,
                            system_program,
                            seeds: &pda_seeds,
                        },
                    )
                }
                _ => return Err(ProgramError::InvalidInstructionData),
            };
            let used = blubber::pinocchio::migrate::<LifecycleVault, (Address, u64, u16)>(
                state,
                program_id,
                payer,
                reserve,
                |old| {
                    if old.len() < 50 {
                        return Err(ErrorKind::Truncated.into());
                    }
                    if &old[..8] != b"LEGACY01" {
                        return Err(ErrorKind::Discriminator.into());
                    }
                    let mut auth = [0u8; 32];
                    auth.copy_from_slice(&old[8..40]);
                    let counter = u64::from_le_bytes([
                        old[40], old[41], old[42], old[43], old[44], old[45], old[46], old[47],
                    ]);
                    let fee0 = u16::from_le_bytes([old[48], old[49]]);
                    Ok((Address::new_from_array(auth), counter, fee0))
                },
                |&(authority, counter, fee0)| {
                    Ok(LifecycleVaultInit {
                        authority,
                        fees_bps: [fee0, 20, 30, 40],
                        counter,
                        balances: &[],
                        notes: &[],
                        scores: &[],
                    })
                },
            )?;
            pinocchio::cpi::set_return_data(&used.to_le_bytes());
            Ok(())
        }
        _ => Err(ProgramError::InvalidInstructionData),
    }
}
