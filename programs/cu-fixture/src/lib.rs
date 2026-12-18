//! Whole-instruction SBF compute-unit & identity acceptance fixture for Blubber v0.5.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

/// Representative integer tables and their canonical digests.
pub mod digests;
/// Canonical identity vectors.
pub mod identity;
/// Shared concrete v0.5 account schemas.
pub mod schemas;

use blubber::prelude::*;
use pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};
use schemas::{Number, Numbers, PdaShard, PrefixedList, PublicKeyMap, Text};

#[cfg(target_os = "solana")]
pinocchio::program_entrypoint!(process_instruction, 3);
#[cfg(target_os = "solana")]
pinocchio::no_allocator!();
#[cfg(target_os = "solana")]
pinocchio::nostd_panic_handler!();

/// Replacement text for string benchmark opcodes 1..=3.
pub fn text(op: u8) -> &'static str {
    match op {
        1 => "replaced",
        2 => "grown string with thirty-two more bytes!",
        _ => "shorter",
    }
}

/// Deterministic 32-byte key for map insertion benchmarks (0=append, 1=middle, 2=front, 3=common_prefix).
pub fn key(kind: u8) -> [u8; 32] {
    match kind {
        0 => [201; 32],
        1 => [101; 32],
        2 => [1; 32],
        _ => {
            let mut k = [42; 32];
            k[31] = 101;
            k
        }
    }
}

const EXTEND_16: [u64; 16] = [
    1000, 1001, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1009, 1010, 1011, 1012, 1013, 1014, 1015,
];

/// Runs one whole-instruction v0.5 operation.
pub fn process_instruction(
    program_id: &Address,
    accounts: &mut [AccountView],
    instruction_data: &[u8],
) -> ProgramResult {
    let (&op, rest) = instruction_data
        .split_first()
        .ok_or(ProgramError::InvalidInstructionData)?;

    let [state, extra @ ..] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };

    // 32: identity vector check (writes discriminator || descriptor into state.data)
    if op == 32 {
        let [idx] = *rest else {
            return Err(ProgramError::InvalidInstructionData);
        };
        let Some((_, disc, _, _, desc)) = identity::vector(idx as usize) else {
            return Err(ProgramError::InvalidInstructionData);
        };
        let mut data = state
            .try_borrow_mut()
            .map_err(|_| ProgramError::AccountBorrowFailed)?;
        if data.len() != disc.len() + desc.len() {
            return Err(ProgramError::InvalidAccountData);
        }
        data[..disc.len()].copy_from_slice(&disc);
        data[disc.len()..].copy_from_slice(desc);
        return Ok(());
    }

    // 20: schema digest check (writes digests::digest(table, seed) into state.data)
    if op == 20 {
        let [idx, seed] = *rest else {
            return Err(ProgramError::InvalidInstructionData);
        };
        let Some((_, table)) = digests::table(idx as usize) else {
            return Err(ProgramError::InvalidInstructionData);
        };
        let mut data = state
            .try_borrow_mut()
            .map_err(|_| ProgramError::AccountBorrowFailed)?;
        if data.len() != 8 {
            return Err(ProgramError::InvalidAccountData);
        }
        data.copy_from_slice(&digests::digest(table, seed).to_le_bytes());
        return Ok(());
    }

    match op {
        // 0: scalar unchecked write
        0 => blubber::pinocchio::edit_unchecked::<Number>(state, program_id, Grow::None, |n| {
            n.set_value(123);
            Ok(())
        })?,
        // 1..=3: string same8 / grow32 / shrink1 (unchecked)
        1..=3 => {
            let grow = if op == 2 {
                Grow::Spare {
                    bytes: 64,
                    payer: Payer::Prepaid,
                }
            } else {
                Grow::None
            };
            blubber::pinocchio::edit_unchecked::<Text>(state, program_id, grow, |t| {
                t.value().set(text(op))
            })?;
        }
        // 4: list100_push
        4 => {
            blubber::pinocchio::edit_unchecked::<Numbers>(
                state,
                program_id,
                Grow::Spare {
                    bytes: 8,
                    payer: Payer::Prepaid,
                },
                |l| l.value().push(100),
            )?;
        }
        // 5..=8: pubkey100 append/middle/front/common_prefix
        5..=8 => {
            let k = Address::new_from_array(key(op - 5));
            blubber::pinocchio::edit_unchecked::<PublicKeyMap>(
                state,
                program_id,
                Grow::Spare {
                    bytes: 40,
                    payer: Payer::Prepaid,
                },
                |m| {
                    let _ = m.value().insert(k, 123)?;
                    Ok(())
                },
            )?;
        }
        // 9: validated_scalar (checked edit)
        9 => blubber::pinocchio::edit::<Number>(state, program_id, Grow::None, |n| {
            n.set_value(123);
            Ok(())
        })?,
        // 10: validated_string_same8 (checked edit)
        10 => blubber::pinocchio::edit::<Text>(state, program_id, Grow::None, |t| {
            t.value().set(text(1))
        })?,
        // 11: map1000_fixed_mut_get_set
        11 => {
            let mut target = [0u8; 32];
            target[..4].copy_from_slice(&(500u32).to_be_bytes());
            let k = Address::new_from_array(target);
            blubber::pinocchio::edit_unchecked::<PublicKeyMap>(
                state,
                program_id,
                Grow::None,
                |m| {
                    let mut f = m.value().fixed_mut()?;
                    f.get_mut(&k)?
                        .ok_or(ErrorKind::MissingKey)?
                        .update(|x| *x += 1)
                },
            )?;
        }
        // 12: map1000_disjoint3 (3-way get_disjoint_mut on N=1000 map)
        12 => {
            let make = |n: u32| {
                let mut k = [0u8; 32];
                k[..4].copy_from_slice(&n.to_be_bytes());
                Address::new_from_array(k)
            };
            let (k1, k2, k3) = (make(10), make(500), make(990));
            blubber::pinocchio::edit_unchecked::<PublicKeyMap>(
                state,
                program_id,
                Grow::None,
                |m| {
                    let mut f = m.value().fixed_mut()?;
                    let [mut a, mut b, mut c] = f.get_disjoint_mut([&k1, &k2, &k3])?;
                    a.update(|x| *x -= 10)?;
                    b.update(|x| *x += 9)?;
                    c.update(|x| *x += 1)?;
                    Ok(())
                },
            )?;
        }
        // 13: list1000_swap_remove_mid
        13 => blubber::pinocchio::edit_unchecked::<Numbers>(state, program_id, Grow::None, |l| {
            let _ = l.value().swap_remove(500)?;
            Ok(())
        })?,
        // 14: list1000_fixed_mut_set
        14 => blubber::pinocchio::edit_unchecked::<Numbers>(state, program_id, Grow::None, |l| {
            l.value().fixed_mut()?.set(500, 999)
        })?,
        // 15: list1000_extend16 (atomic 16-item batch splice)
        15 => blubber::pinocchio::edit_unchecked::<Numbers>(
            state,
            program_id,
            Grow::Spare {
                bytes: 128,
                payer: Payer::Prepaid,
            },
            |l| l.value().extend(&EXTEND_16),
        )?,
        // 16: prefix1000_read_unchecked (O(1) fixed-prefix read on N=1000 account)
        16 => {
            let out = blubber::pinocchio::read_unchecked_with::<PrefixedList, u64>(
                state,
                program_id,
                |p| Ok(p.counter() + u64::from(p.authority().as_ref()[0])),
            )?;
            pinocchio::cpi::set_return_data(&out.to_le_bytes());
        }
        // 17: pda_shard_insert_256 (bounded PDA shard scaling on Format 1)
        17 => {
            let mut k = [0u8; 32];
            k[..4].copy_from_slice(&(128u32 * 2 + 1).to_be_bytes());
            let addr = Address::new_from_array(k);
            blubber::pinocchio::edit_unchecked::<PdaShard>(
                state,
                program_id,
                Grow::Spare {
                    bytes: 40,
                    payer: Payer::Prepaid,
                },
                |s| {
                    let _ = s.entries().insert(addr, 777)?;
                    Ok(())
                },
            )?;
        }
        // 18: grow_spare_prepaid_same (0 Rent::get, 0 CPIs when spare already covers)
        18 => blubber::pinocchio::edit_unchecked::<Numbers>(
            state,
            program_id,
            Grow::Spare {
                bytes: 8,
                payer: Payer::Prepaid,
            },
            |l| l.value().push(42),
        )?,
        // 19: grow_spare_topup_200 (1 System transfer CPI + resize)
        19 => {
            let [payer, system_program] = extra else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            blubber::pinocchio::edit_unchecked::<Numbers>(
                state,
                program_id,
                Grow::Spare {
                    bytes: 200,
                    payer: Payer::Signer {
                        payer,
                        system_program,
                    },
                },
                |l| l.value().push(42),
            )?;
        }
        // 21: trim_refund_64 (explicit shrink + surplus refund)
        21 => {
            let [payer, ..] = extra else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            blubber::pinocchio::trim::<Numbers>(state, program_id, Some(payer))?;
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    Ok(())
}
