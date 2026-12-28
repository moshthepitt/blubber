//! Whole-instruction SBF compute-unit & identity acceptance fixture for Blubber v0.6.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

/// Representative Wire v2 descriptors and their canonical dynamic digests.
pub mod digests;
/// Canonical Identity v2 vectors.
pub mod identity;
/// Shared concrete v0.6 account schemas.
pub mod schemas;

use ::pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};
use blubber::pinocchio::{self as bp, Grow, Payer, RefundPolicy};
use blubber::prelude::*;
use schemas::{Number, Numbers, PdaShard, PrefixedList, PublicKeyMap, Text};

blubber::entrypoint!(process_instruction, 3);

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

/// Runs one whole-instruction v0.6 operation.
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

    // 32: identity vector check (writes 21-byte Identity v2 fingerprint into state.data)
    if op == 32 {
        let [idx] = *rest else {
            return Err(ProgramError::InvalidInstructionData);
        };
        let Some(vec) = identity::vector(idx as usize) else {
            return Err(ProgramError::InvalidInstructionData);
        };
        let fp = vec.fingerprint();
        let mut data = state
            .try_borrow_mut()
            .map_err(|_| ProgramError::AccountBorrowFailed)?;
        if data.len() != fp.len() {
            return Err(ProgramError::InvalidAccountData);
        }
        data.copy_from_slice(&fp);
        return Ok(());
    }

    // 20: schema digest check (writes digests::digest(desc, seed) into state.data)
    if op == 20 {
        let [idx, seed] = *rest else {
            return Err(ProgramError::InvalidInstructionData);
        };
        let Some((_, desc)) = digests::table(idx as usize) else {
            return Err(ProgramError::InvalidInstructionData);
        };
        let mut data = state
            .try_borrow_mut()
            .map_err(|_| ProgramError::AccountBorrowFailed)?;
        if data.len() != 8 {
            return Err(ProgramError::InvalidAccountData);
        }
        data.copy_from_slice(&digests::digest(desc, seed).to_le_bytes());
        return Ok(());
    }

    match op {
        // 0: scalar lazy write
        0 => bp::account::<Number>(state, program_id)
            .skip_auth()
            .edit(|mut n| {
                n.set_value(123);
                Ok::<(), Error>(())
            })?,
        // 1..=3: string same8 / grow32 / shrink1 (lazy)
        1..=3 => {
            let grow = if op == 2 {
                Grow::Spare {
                    bytes: 64,
                    payer: Payer::Prepaid,
                }
            } else {
                Grow::None
            };
            bp::account::<Text>(state, program_id)
                .skip_auth()
                .grow(grow)?
                .edit(|mut t| t.value().set(text(op)))?;
        }
        // 4: list100_push
        4 => {
            bp::account::<Numbers>(state, program_id)
                .skip_auth()
                .grow(Grow::Spare {
                    bytes: 8,
                    payer: Payer::Prepaid,
                })?
                .edit(|mut l| l.value().push(100))?;
        }
        // 5..=8: pubkey100 append/middle/front/common_prefix
        5..=8 => {
            let k = Address::new_from_array(key(op - 5));
            bp::account::<PublicKeyMap>(state, program_id)
                .skip_auth()
                .grow(Grow::Spare {
                    bytes: 40,
                    payer: Payer::Prepaid,
                })?
                .edit(|mut m| m.value().insert(k, 123))?;
        }
        // 9: validated_scalar (full verified edit)
        9 => bp::account::<Number>(state, program_id)
            .skip_auth()
            .edit_verified(|mut n| {
                n.set_value(123);
                Ok::<(), Error>(())
            })?,
        // 10: validated_string_same8 (full verified edit)
        10 => bp::account::<Text>(state, program_id)
            .skip_auth()
            .edit_verified(|mut t| t.value().set(text(1)))?,
        // 11: map1000_fixed_mut_get_set
        11 => {
            let mut target = [0u8; 32];
            target[..4].copy_from_slice(&(500u32).to_be_bytes());
            let k = Address::new_from_array(target);
            bp::account::<PublicKeyMap>(state, program_id)
                .skip_auth()
                .edit(|mut m| {
                    let mut slot = m.value().at_mut(&k)?;
                    slot.set(slot.get() + 1);
                    Ok::<(), Error>(())
                })?;
        }
        // 12: map1000_disjoint3 (3-way get_disjoint_mut on N=1000 map)
        12 => {
            let make = |n: u32| {
                let mut k = [0u8; 32];
                k[..4].copy_from_slice(&n.to_be_bytes());
                Address::new_from_array(k)
            };
            let (k1, k2, k3) = (make(10), make(500), make(990));
            bp::account::<PublicKeyMap>(state, program_id)
                .skip_auth()
                .edit(|mut m| {
                    let mut map = m.value();
                    let [mut a, mut b, mut c] = map.get_disjoint_mut([&k1, &k2, &k3])?;
                    a.set(a.get() - 10);
                    b.set(b.get() + 9);
                    c.set(c.get() + 1);
                    Ok::<(), Error>(())
                })?;
        }
        // 13: list1000_swap_remove_mid
        13 => bp::account::<Numbers>(state, program_id)
            .skip_auth()
            .edit(|mut l| {
                let _ = l.value().swap_remove(500)?;
                Ok::<(), Error>(())
            })?,
        // 14: list1000_fixed_mut_set
        14 => bp::account::<Numbers>(state, program_id)
            .skip_auth()
            .edit(|mut l| l.value().set(500, 999))?,
        // 15: list1000_extend16 (atomic 16-item batch splice)
        15 => bp::account::<Numbers>(state, program_id)
            .skip_auth()
            .grow(Grow::Spare {
                bytes: 128,
                payer: Payer::Prepaid,
            })?
            .edit(|mut l| l.value().extend(&EXTEND_16))?,
        // 16: prefix1000_read_unchecked (O(1) fixed-prefix read on N=1000 account)
        16 => {
            let out = bp::account_readonly::<PrefixedList>(state, program_id)
                .read(|p| Ok::<u64, Error>(p.counter() + u64::from(p.authority().as_ref()[0])))?;
            pinocchio::cpi::set_return_data(&out.to_le_bytes());
        }
        // 17: pda_shard_insert_256
        17 => {
            let mut k = [0u8; 32];
            k[..4].copy_from_slice(&(128u32 * 2 + 1).to_be_bytes());
            let addr = Address::new_from_array(k);
            bp::account::<PdaShard>(state, program_id)
                .skip_auth()
                .grow(Grow::Spare {
                    bytes: 40,
                    payer: Payer::Prepaid,
                })?
                .edit(|mut s| s.entries().insert(addr, 777))?;
        }
        // 18: grow_spare_prepaid_same (0 Rent::get, 0 CPIs when spare already covers)
        18 => bp::account::<Numbers>(state, program_id)
            .skip_auth()
            .grow(Grow::Spare {
                bytes: 8,
                payer: Payer::Prepaid,
            })?
            .edit(|mut l| l.value().push(42))?,
        // 19: grow_spare_topup_200 (1 System transfer CPI + resize)
        19 => {
            let [payer, system_program] = extra else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            bp::account::<Numbers>(state, program_id)
                .skip_auth()
                .grow(Grow::Spare {
                    bytes: 200,
                    payer: Payer::Signer {
                        payer,
                        system_program,
                    },
                })?
                .edit(|mut l| l.value().push(42))?;
        }
        // 21: trim_refund_64 (explicit shrink + surplus refund)
        21 => {
            let [payer, ..] = extra else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let _ = bp::account::<Numbers>(state, program_id)
                .skip_auth()
                .trim(RefundPolicy::Always(payer))?;
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    Ok(())
}
