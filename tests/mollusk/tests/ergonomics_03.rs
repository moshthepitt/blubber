//! Mollusk SBF runtime tests for 0.3.0 Wave 1 ergonomics:
//! `V2` safe close + zero-lamport guard, `V14` CreateOptions + EnsureSpare,
//! and `AF9` Funding::TopUpSigned PDA payer.

#![forbid(unsafe_code)]

use blubber::{Error, ErrorKind};
use mollusk_svm::{result::Check, Mollusk};
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;
use solana_sdk_ids::system_program::ID as SYSTEM;

const OWNER: Pubkey = Pubkey::new_from_array([7; 32]);
const STATE: Pubkey = Pubkey::new_from_array([8; 32]);
const PAYER: Pubkey = Pubkey::new_from_array([9; 32]);
const OTHER: Pubkey = Pubkey::new_from_array([10; 32]);

fn runtime(profile: u8) -> Mollusk {
    let mut mollusk = Mollusk::default();
    mollusk.feature_set.virtual_address_space_adjustments = profile != 0;
    mollusk.feature_set.account_data_direct_mapping = profile == 2;
    mollusk.program_cache = mollusk_svm::program::ProgramCache::new(
        &mollusk.feature_set,
        &mollusk.compute_budget,
        false,
    );
    mollusk.add_program(
        &OWNER,
        if cfg!(feature = "alloc") {
            "blubber_borrow_resize_alloc"
        } else {
            "blubber_borrow_resize"
        },
    );
    mollusk
}

fn state_pda() -> (Pubkey, u8) {
    Pubkey::find_program_address(&[b"erg_state"], &OWNER)
}

fn payer_pda() -> (Pubkey, u8) {
    Pubkey::find_program_address(&[b"erg_payer"], &OWNER)
}

fn ix_data(action: u8) -> Vec<u8> {
    vec![70, action, state_pda().1, payer_pda().1]
}

fn create_pda_book(mollusk: &Mollusk) -> Vec<(Pubkey, Account)> {
    let (state, _) = state_pda();
    let ix = Instruction {
        program_id: OWNER,
        accounts: vec![
            AccountMeta::new(state, false),
            AccountMeta::new(PAYER, true),
            AccountMeta::new_readonly(SYSTEM, false),
        ],
        data: ix_data(54),
    };
    let accounts = vec![
        (
            state,
            Account {
                lamports: 0,
                owner: SYSTEM,
                ..Account::default()
            },
        ),
        (
            PAYER,
            Account {
                lamports: 100_000_000,
                owner: SYSTEM,
                ..Account::default()
            },
        ),
        mollusk_svm::program::keyed_account_for_system_program(),
    ];
    let result = mollusk.process_and_validate_instruction(
        &ix,
        &accounts,
        &[Check::success(), Check::inner_instruction_count(1)],
    );
    result.resulting_accounts
}

#[test]
fn safe_close_and_with_close_reclaim_lamports_and_reject_hazards() {
    for profile in 0..3 {
        let mollusk = runtime(profile);
        let (state, _) = state_pda();
        let created = create_pda_book(&mollusk);
        let state_acct = created[0].1.clone();
        let payer_acct = created[1].1.clone();
        let drained = state_acct.lamports;
        assert!(drained > 0);
        assert!(!state_acct.data.is_empty());

        // 1. Happy path: Book::close drains lamports, zeroes header (System owner, 0 lamports, 0 len).
        let close_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(PAYER, false),
            ],
            data: ix_data(40),
        };
        let close_res = mollusk.process_and_validate_instruction(
            &close_ix,
            &[(state, state_acct.clone()), (PAYER, payer_acct.clone())],
            &[Check::success(), Check::inner_instruction_count(0)],
        );
        assert_eq!(close_res.return_data, drained.to_le_bytes());
        let closed_state = close_res.get_account(&state).unwrap();
        assert_eq!(closed_state.lamports, 0);
        assert_eq!(closed_state.owner, SYSTEM);
        assert!(closed_state.data.is_empty());
        assert_eq!(
            close_res.get_account(&PAYER).unwrap().lamports,
            payer_acct.lamports + drained
        );

        // 2. Happy path: Book::with_close runs auth closure and returns (value, drained).
        let with_close_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(PAYER, false),
            ],
            data: ix_data(41),
        };
        let wc_res = mollusk.process_and_validate_instruction(
            &with_close_ix,
            &[(state, state_acct.clone()), (PAYER, payer_acct.clone())],
            &[Check::success(), Check::inner_instruction_count(0)],
        );
        let mut expected_ret = [0u8; 16];
        expected_ret[..8].copy_from_slice(&5u64.to_le_bytes()); // "hello".len()
        expected_ret[8..].copy_from_slice(&drained.to_le_bytes());
        assert_eq!(wc_res.return_data, expected_ret);
        assert_eq!(wc_res.get_account(&state).unwrap().owner, SYSTEM);

        // 3. Closure error (unauthorized dest != book.authority) leaves account untouched!
        let unauth_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(OTHER, false),
            ],
            data: ix_data(41),
        };
        let unauth_accounts = [
            (state, state_acct.clone()),
            (
                OTHER,
                Account {
                    lamports: 1_000,
                    owner: SYSTEM,
                    ..Account::default()
                },
            ),
        ];
        let unauth_res = mollusk.process_and_validate_instruction(
            &unauth_ix,
            &unauth_accounts,
            &[Check::err(Error::from(ErrorKind::Unauthorized).into())],
        );
        assert_eq!(unauth_res.resulting_accounts, unauth_accounts);

        // 4. Rejects wrong owner, executable account, executable dest, System dest, self-close, overflow, wrong discriminator.
        let mut wrong_owner = state_acct.clone();
        wrong_owner.owner = OTHER;
        mollusk.process_and_validate_instruction(
            &close_ix,
            &[(state, wrong_owner), (PAYER, payer_acct.clone())],
            &[Check::err(Error::from(ErrorKind::WrongOwner).into())],
        );

        let mut exec_state = state_acct.clone();
        exec_state.executable = true;
        mollusk.process_and_validate_instruction(
            &close_ix,
            &[(state, exec_state), (PAYER, payer_acct.clone())],
            &[Check::err(Error::from(ErrorKind::Unauthorized).into())],
        );

        let mut exec_dest = payer_acct.clone();
        exec_dest.executable = true;
        mollusk.process_and_validate_instruction(
            &close_ix,
            &[(state, state_acct.clone()), (PAYER, exec_dest)],
            &[Check::err(Error::from(ErrorKind::Unauthorized).into())],
        );

        let sys_dest_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(SYSTEM, false),
            ],
            data: ix_data(40),
        };
        mollusk.process_and_validate_instruction(
            &sys_dest_ix,
            &[
                (state, state_acct.clone()),
                mollusk_svm::program::keyed_account_for_system_program(),
            ],
            &[Check::err(Error::from(ErrorKind::DuplicateAccount).into())],
        );

        let self_close_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(state, false),
            ],
            data: ix_data(40),
        };
        mollusk.process_and_validate_instruction(
            &self_close_ix,
            &[(state, state_acct.clone())],
            &[Check::err(Error::from(ErrorKind::DuplicateAccount).into())],
        );

        let mut overflow_dest = payer_acct.clone();
        overflow_dest.lamports = u64::MAX;
        mollusk.process_and_validate_instruction(
            &close_ix,
            &[(state, state_acct.clone()), (PAYER, overflow_dest)],
            &[Check::err(
                Error::from(ErrorKind::ArithmeticOverflow).into(),
            )],
        );

        let wrong_disc_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(PAYER, false),
            ],
            data: ix_data(45),
        };
        mollusk.process_and_validate_instruction(
            &wrong_disc_ix,
            &[(state, state_acct.clone()), (PAYER, payer_acct.clone())],
            &[Check::err(Error::new(ErrorKind::Discriminator, 0).into())],
        );

        // 5. Same-tx close -> re-create PDA succeeds cleanly (no M7a permanent bricking!).
        let recreate_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: ix_data(46),
        };
        let recreate_res = mollusk.process_and_validate_instruction(
            &recreate_ix,
            &created,
            &[Check::success(), Check::inner_instruction_count(1)],
        );
        let reborn = recreate_res.get_account(&state).unwrap();
        assert_eq!(reborn.owner, OWNER);
        assert!(reborn.lamports > 0);
        assert!(reborn.data.ends_with(b"reborn"));
    }
}

#[test]
fn zero_lamport_guard_blocks_read_edit_topup_revival_and_close() {
    for profile in 0..3 {
        let mollusk = runtime(profile);
        let (state, _) = state_pda();
        let created = create_pda_book(&mollusk);
        let mut zero_state = created[0].1.clone();
        zero_state.lamports = 0; // Drained in an earlier instruction, owner & bytes still intact!
        let payer_acct = created[1].1.clone();

        // with_read -> ErrorKind::Closed
        mollusk.process_and_validate_instruction(
            &Instruction {
                program_id: OWNER,
                accounts: vec![AccountMeta::new_readonly(state, false)],
                data: ix_data(42),
            },
            &[(state, zero_state.clone())],
            &[Check::err(Error::from(ErrorKind::Closed).into())],
        );

        // with_edit (Prepaid) -> ErrorKind::Closed
        mollusk.process_and_validate_instruction(
            &Instruction {
                program_id: OWNER,
                accounts: vec![AccountMeta::new(state, false)],
                data: ix_data(43),
            },
            &[(state, zero_state.clone())],
            &[Check::err(Error::from(ErrorKind::Closed).into())],
        );

        // with_edit_options (TopUp) -> ErrorKind::Closed (zero revival!)
        mollusk.process_and_validate_instruction(
            &Instruction {
                program_id: OWNER,
                accounts: vec![
                    AccountMeta::new(state, false),
                    AccountMeta::new(PAYER, true),
                    AccountMeta::new_readonly(SYSTEM, false),
                ],
                data: ix_data(44),
            },
            &[
                (state, zero_state.clone()),
                (PAYER, payer_acct.clone()),
                mollusk_svm::program::keyed_account_for_system_program(),
            ],
            &[
                Check::err(Error::from(ErrorKind::Closed).into()),
                Check::inner_instruction_count(0),
            ],
        );

        // close -> ErrorKind::Closed
        mollusk.process_and_validate_instruction(
            &Instruction {
                program_id: OWNER,
                accounts: vec![
                    AccountMeta::new(state, false),
                    AccountMeta::new(PAYER, false),
                ],
                data: ix_data(40),
            },
            &[(state, zero_state), (PAYER, payer_acct)],
            &[Check::err(Error::from(ErrorKind::Closed).into())],
        );
    }
}

#[test]
fn create_with_options_prepaid_reserve_topup_signed_and_ensure_spare() {
    for profile in 0..3 {
        let mollusk = runtime(profile);
        let (state, _) = state_pda();
        let (pda_payer, _) = payer_pda();
        // NumbersInit { values: &[11] } = 12 (envelope) + 4 (count) + 8 (u64) = 24 B; + 64 reserve = 88 B.
        let min_88 = mollusk.sysvars.rent.minimum_balance(88);

        // 1. Zero-payer prefunded keypair creation with 64 B reserve (Funding::Prepaid).
        let prepaid_kp_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, true),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: ix_data(47),
        };
        let kp_res = mollusk.process_and_validate_instruction(
            &prepaid_kp_ix,
            &[
                (
                    STATE,
                    Account {
                        lamports: min_88,
                        owner: SYSTEM,
                        ..Account::default()
                    },
                ),
                mollusk_svm::program::keyed_account_for_system_program(),
            ],
            &[Check::success(), Check::inner_instruction_count(1)],
        );
        assert_eq!(kp_res.get_account(&STATE).unwrap().data.len(), 88);
        assert_eq!(kp_res.get_account(&STATE).unwrap().owner, OWNER);

        // Insufficient prefund returns RentShortfall before CPI!
        mollusk.process_and_validate_instruction(
            &prepaid_kp_ix,
            &[
                (
                    STATE,
                    Account {
                        lamports: min_88 - 1,
                        owner: SYSTEM,
                        ..Account::default()
                    },
                ),
                mollusk_svm::program::keyed_account_for_system_program(),
            ],
            &[
                Check::err(Error::from(ErrorKind::RentShortfall).into()),
                Check::inner_instruction_count(0),
            ],
        );

        // 2. Zero-payer prefunded PDA creation with 64 B reserve (Funding::Prepaid + state_seeds).
        let prepaid_pda_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: ix_data(48),
        };
        let pda_res = mollusk.process_and_validate_instruction(
            &prepaid_pda_ix,
            &[
                (
                    state,
                    Account {
                        lamports: min_88,
                        owner: SYSTEM,
                        ..Account::default()
                    },
                ),
                mollusk_svm::program::keyed_account_for_system_program(),
            ],
            &[Check::success(), Check::inner_instruction_count(1)],
        );
        assert_eq!(pda_res.get_account(&state).unwrap().data.len(), 88);

        // 3. PDA payer (Funding::TopUpSigned) creating PDA state with 64 B reserve (2 PDA signers!).
        let topup_create_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(pda_payer, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: ix_data(49),
        };
        let created = mollusk.process_and_validate_instruction(
            &topup_create_ix,
            &[
                (
                    state,
                    Account {
                        lamports: 0,
                        owner: SYSTEM,
                        ..Account::default()
                    },
                ),
                (
                    pda_payer,
                    Account {
                        lamports: 100_000_000,
                        owner: SYSTEM,
                        ..Account::default()
                    },
                ),
                mollusk_svm::program::keyed_account_for_system_program(),
            ],
            &[Check::success(), Check::inner_instruction_count(1)],
        );
        assert_eq!(created.get_account(&state).unwrap().data.len(), 88);
        assert_eq!(created.get_account(&state).unwrap().lamports, min_88);
        assert_eq!(
            created.get_account(&pda_payer).unwrap().lamports,
            100_000_000 - min_88
        );

        // 4. Headroom::EnsureSpare(32) on account with 64 B spare: 0 resize, 0 CPI!
        let ensure_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(pda_payer, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: ix_data(50),
        };
        let pushed1 = mollusk.process_and_validate_instruction(
            &ensure_ix,
            &created.resulting_accounts,
            &[Check::success(), Check::inner_instruction_count(0)],
        );
        assert_eq!(pushed1.return_data, 88u32.to_le_bytes());

        // 5. EnsureSpare(0) fast path (equal-width edit, 0 CPI).
        mollusk.process_and_validate_instruction(
            &Instruction {
                program_id: OWNER,
                accounts: vec![AccountMeta::new(state, false)],
                data: ix_data(51),
            },
            &[(state, pushed1.get_account(&state).unwrap().clone())],
            &[Check::success(), Check::inner_instruction_count(0)],
        );

        // 6. Push until spare drops below 32 B, then verify EnsureSpare(32) grows ONLY by shortfall + TopUpSigned CPI!
        // Currently used = 32 B, storage = 88 B (spare = 56 B). Push 4 more times:
        // push 2: used=40, spare=48 (>=32, 0 CPI)
        // push 3: used=48, spare=40 (>=32, 0 CPI)
        // push 4: used=56, spare=32 (>=32, 0 CPI)
        // push 5: used=64, spare=24 (<32 -> next push has existing_spare=24, shortfall=8 -> grows 88 -> 96, 1 CPI!)
        let mut current = pushed1.resulting_accounts;
        for _ in 0..4 {
            let res = mollusk.process_and_validate_instruction(
                &ensure_ix,
                &current,
                &[Check::success(), Check::inner_instruction_count(0)],
            );
            assert_eq!(res.return_data, 88u32.to_le_bytes());
            current = res.resulting_accounts;
        }
        // Now used = 64 B, storage = 88 B, existing_spare = 24 B.
        // Next push with EnsureSpare(32): shortfall = 32 - 24 = 8 B -> leases 96 B, writes used = 72 B,
        // trims to max(used=72, retained=88) = 88 B (no net physical growth -> 0 CPI!).
        // Push 2 more times so used = 88 B, then next push grows physically from 88 -> 96 B via TopUpSigned CPI!
        for _ in 0..3 {
            let res = mollusk.process_and_validate_instruction(
                &ensure_ix,
                &current,
                &[Check::success(), Check::inner_instruction_count(0)],
            );
            current = res.resulting_accounts;
        }
        // Now used = 88 B, storage = 88 B (spare = 0 B). Next push grows used to 96 B,
        // requiring TopUpSigned CPI from pda_payer!
        let grown = mollusk.process_and_validate_instruction(
            &ensure_ix,
            &current,
            &[Check::success(), Check::inner_instruction_count(1)],
        );
        assert_eq!(grown.get_account(&state).unwrap().data.len(), 96);
        assert_eq!(
            grown.get_account(&state).unwrap().lamports,
            mollusk.sysvars.rent.minimum_balance(96)
        );

        // 7. TopUpSigned with payer == refund (pop + shrink_to_fit refunds lamports back to pda_payer).
        let refund_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(pda_payer, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: ix_data(52),
        };
        let before_payer = grown.get_account(&pda_payer).unwrap().lamports;
        let refunded = mollusk.process_and_validate_instruction(
            &refund_ix,
            &grown.resulting_accounts,
            &[Check::success(), Check::inner_instruction_count(0)],
        );
        let expected_refund =
            mollusk.sysvars.rent.minimum_balance(96) - mollusk.sysvars.rent.minimum_balance(88);
        assert_eq!(refunded.return_data, expected_refund.to_le_bytes());
        assert_eq!(
            refunded.get_account(&pda_payer).unwrap().lamports,
            before_payer + expected_refund
        );

        // 8. Invalid PdaPayer seeds fail at preflight before any byte write or CPI.
        let bad_seeds_ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(state, false),
                AccountMeta::new(pda_payer, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: ix_data(53),
        };
        let bad_res = mollusk.process_and_validate_instruction(
            &bad_seeds_ix,
            &refunded.resulting_accounts,
            &[
                Check::err(Error::from(pinocchio::error::ProgramError::InvalidSeeds).into()),
                Check::inner_instruction_count(0),
            ],
        );
        assert_eq!(bad_res.resulting_accounts, refunded.resulting_accounts);
    }
}
