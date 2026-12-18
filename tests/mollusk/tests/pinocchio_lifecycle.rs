//! Comprehensive SBF Pinocchio lifecycle acceptance suite for Blubber v0.5.
//!
//! Tests `create` (Signer, PDA state, PDA payer, reserve), `read`, `read_unchecked`,
//! `edit`, `edit_unchecked`, `Grow::{None, Spare}`, `Payer::{Prepaid, Signer, Pda}`,
//! authorize-before-growth (0 CPIs on wrong authority), failure-after-write rollback,
//! explicit `trim` (with & without refund), `close`, CPI + consecutive reopen,
//! and 3-way `get_disjoint_mut` transfer on real SBF.

#![forbid(unsafe_code)]

use blubber::prelude::*;
use blubber_borrow_resize::{seed, LifecycleVault, LifecycleVaultInit};
use mollusk_svm::{result::Check, Mollusk};
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;
use solana_sdk_ids::system_program::ID as SYSTEM;

const OWNER: Pubkey = Pubkey::new_from_array([7; 32]);
const STATE: Pubkey = Pubkey::new_from_array([8; 32]);
const PAYER: Pubkey = Pubkey::new_from_array([9; 32]);
const ATTACKER: Pubkey = Pubkey::new_from_array([10; 32]);
const BALANCE: u64 = 10_000_000_000;

fn mollusk() -> Mollusk {
    let mut vm = Mollusk::default();
    vm.add_program(&OWNER, "blubber_borrow_resize");
    vm
}

fn seeded_bytes(auth: Pubkey, spare: usize) -> Vec<u8> {
    let mut buf = vec![0u8; 256];
    let used = LifecycleVault::init(&mut buf, seed(auth)).unwrap() as usize;
    buf.truncate(used + spare);
    buf
}

fn seeded_account(vm: &Mollusk, data: Vec<u8>) -> Account {
    Account {
        lamports: vm.sysvars.rent.minimum_balance(data.len()),
        data,
        owner: OWNER,
        executable: false,
        rent_epoch: 0,
    }
}

#[test]
fn create_signer_pda_state_and_pda_payer() {
    let vm = mollusk();

    // 1. Create with Signer payer + 64 bytes reserve
    let accounts = vec![
        (STATE, Account::default()),
        (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        mollusk_svm::program::keyed_account_for_system_program(),
    ];
    let ix = Instruction {
        program_id: OWNER,
        accounts: vec![
            AccountMeta::new(STATE, true),
            AccountMeta::new(PAYER, true),
            AccountMeta::new_readonly(SYSTEM, false),
        ],
        data: vec![0, 64, 0],
    };
    let res = vm.process_and_validate_instruction(
        &ix,
        &accounts,
        &[Check::success(), Check::inner_instruction_count(1)],
    );
    let st = res.get_account(&STATE).unwrap();
    let v = LifecycleVault::read(&st.data).unwrap();
    assert_eq!(v.authority(), PAYER);
    assert_eq!(st.data.len(), v.used_len() as usize + 64);

    // 2. Create PDA state funded by Signer
    let (pda_state, bump) = Pubkey::find_program_address(&[b"vault"], &OWNER);
    let accounts_pda = vec![
        (pda_state, Account::default()),
        (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        mollusk_svm::program::keyed_account_for_system_program(),
    ];
    let ix_pda = Instruction {
        program_id: OWNER,
        accounts: vec![
            AccountMeta::new(pda_state, false),
            AccountMeta::new(PAYER, true),
            AccountMeta::new_readonly(SYSTEM, false),
        ],
        data: vec![1, bump],
    };
    let res_pda = vm.process_and_validate_instruction(
        &ix_pda,
        &accounts_pda,
        &[Check::success(), Check::inner_instruction_count(1)],
    );
    assert_eq!(
        LifecycleVault::read(&res_pda.get_account(&pda_state).unwrap().data)
            .unwrap()
            .authority(),
        PAYER
    );

    // 3. Create state funded by Payer::Pda
    let (pda_payer, pbump) = Pubkey::find_program_address(&[b"treasury"], &OWNER);
    let accounts_pp = vec![
        (STATE, Account::default()),
        (pda_payer, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        mollusk_svm::program::keyed_account_for_system_program(),
    ];
    let ix_pp = Instruction {
        program_id: OWNER,
        accounts: vec![
            AccountMeta::new(STATE, true),
            AccountMeta::new(pda_payer, false),
            AccountMeta::new_readonly(SYSTEM, false),
        ],
        data: vec![2, pbump],
    };
    let res_pp = vm.process_and_validate_instruction(
        &ix_pp,
        &accounts_pp,
        &[Check::success(), Check::inner_instruction_count(1)],
    );
    assert_eq!(
        LifecycleVault::read(&res_pp.get_account(&STATE).unwrap().data)
            .unwrap()
            .authority(),
        pda_payer
    );
}

#[test]
fn authorize_before_growth_does_zero_cpis_on_wrong_authority() {
    let vm = mollusk();
    let data = seeded_bytes(PAYER, 0);
    let accounts = vec![
        (STATE, seeded_account(&vm, data)),
        (ATTACKER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        mollusk_svm::program::keyed_account_for_system_program(),
    ];
    let ix = Instruction {
        program_id: OWNER,
        accounts: vec![
            AccountMeta::new(STATE, false),
            AccountMeta::new_readonly(ATTACKER, true),
            AccountMeta::new(PAYER, true),
            AccountMeta::new_readonly(SYSTEM, false),
        ],
        data: vec![5, 128, 0],
    };
    let res = vm.process_and_validate_instruction(
        &ix,
        &accounts,
        &[
            Check::err(Error::from(ErrorKind::Unauthorized).into()),
            Check::inner_instruction_count(0),
        ],
    );
    assert_eq!(res.resulting_accounts, accounts);
}

#[test]
fn grow_none_spare_prepaid_pda_and_trim_close_lifecycle() {
    let vm = mollusk();
    let data = seeded_bytes(PAYER, 32);
    let st = seeded_account(&vm, data);

    // 1. Grow::None succeeds with 0 CPIs when spare covers
    let res = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![6],
        },
        &[(STATE, st.clone())],
        &[Check::success(), Check::inner_instruction_count(0)],
    );
    let v = LifecycleVault::read(&res.get_account(&STATE).unwrap().data).unwrap();
    assert_eq!(v.counter(), 1);
    assert_eq!(v.scores().unwrap().len(), 2);

    // 2. Grow::None fails with Capacity when spare is 0
    let tight = seeded_account(&vm, seeded_bytes(PAYER, 0));
    vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![6],
        },
        &[(STATE, tight.clone())],
        &[
            Check::err(Error::from(ErrorKind::Capacity).into()),
            Check::inner_instruction_count(0),
        ],
    );

    // 3. Failure-after-write inside edit rolls back atomically
    let rollback = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![9],
        },
        &[(STATE, st.clone())],
        &[Check::err(Error::from(ErrorKind::Unauthorized).into())],
    );
    assert_eq!(rollback.resulting_accounts, vec![(STATE, st.clone())]);

    // 4. Grow::Spare with Payer::Prepaid fails on RentShortfall when underfunded
    vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![7, 128, 0],
        },
        &[(STATE, tight)],
        &[
            Check::err(Error::from(ErrorKind::RentShortfall).into()),
            Check::inner_instruction_count(0),
        ],
    );

    // 5. Grow::Spare with Payer::Pda grows and pays rent via invoke_signed
    let (pda_payer, pbump) = Pubkey::find_program_address(&[b"treasury"], &OWNER);
    let res_pda = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(pda_payer, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![8, 128, 0, pbump],
        },
        &[
            (STATE, seeded_account(&vm, seeded_bytes(PAYER, 0))),
            (pda_payer, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
            mollusk_svm::program::keyed_account_for_system_program(),
        ],
        &[Check::success(), Check::inner_instruction_count(1)],
    );
    let grown = res_pda.get_account(&STATE).unwrap().clone();
    assert!(grown.data.len() > LifecycleVault::read(&grown.data).unwrap().used_len() as usize);

    // 6. Explicit trim with refund shrinks to exact used_len and refunds surplus lamports
    let trimmed = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, false),
            ],
            data: vec![10],
        },
        &[
            (STATE, grown.clone()),
            (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        ],
        &[Check::success(), Check::inner_instruction_count(0)],
    );
    let st_trim = trimmed.get_account(&STATE).unwrap();
    let used = LifecycleVault::read(&st_trim.data).unwrap().used_len() as usize;
    assert_eq!(st_trim.data.len(), used);
    assert!(trimmed.get_account(&PAYER).unwrap().lamports > BALANCE);

    // 7. Explicit close drains lamports and closes the account
    let closed = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, false),
            ],
            data: vec![12],
        },
        &[
            (STATE, st_trim.clone()),
            (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        ],
        &[Check::success(), Check::inner_instruction_count(0)],
    );
    assert_eq!(closed.get_account(&STATE).unwrap().lamports, 0);
    assert_eq!(
        closed.get_account(&PAYER).unwrap().lamports,
        BALANCE + st_trim.lamports
    );

    // 8. Reopening a closed account returns WrongOwner (owner reset by close) and lamports==0 returns Closed
    vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new_readonly(STATE, false)],
            data: vec![3],
        },
        &[(STATE, closed.get_account(&STATE).unwrap().clone())],
        &[Check::err(Error::from(ErrorKind::WrongOwner).into())],
    );
    let mut zombie = st_trim.clone();
    zombie.lamports = 0;
    vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new_readonly(STATE, false)],
            data: vec![3],
        },
        &[(STATE, zombie)],
        &[Check::err(Error::from(ErrorKind::Closed).into())],
    );
}

#[test]
fn cpi_reopen_and_three_way_disjoint_transfer() {
    let vm = mollusk();

    // 1. Edit -> self-CPI checked read -> second edit in ONE instruction (zero Drop magic)
    let accounts = vec![
        (STATE, seeded_account(&vm, seeded_bytes(PAYER, 0))),
        (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        mollusk_svm::program::keyed_account_for_system_program(),
        (
            OWNER,
            mollusk_svm::program::create_program_account_loader_v2(&[]),
        ),
    ];
    let res = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
                AccountMeta::new_readonly(OWNER, false),
            ],
            data: vec![13],
        },
        &accounts,
        &[Check::success(), Check::inner_instruction_count(2)],
    );
    let view = LifecycleVault::read(&res.get_account(&STATE).unwrap().data).unwrap();
    assert_eq!(view.counter(), 11);
    assert_eq!(view.notes().unwrap().len(), 2);

    // 2. 3-way get_disjoint_mut transfer on Map<Address, u64>
    let a = Pubkey::new_from_array([1; 32]);
    let b = Pubkey::new_from_array([2; 32]);
    let c = Pubkey::new_from_array([3; 32]);
    let mut buf = vec![0u8; 512];
    let used = LifecycleVault::init(
        &mut buf,
        LifecycleVaultInit {
            authority: PAYER,
            fees_bps: [1, 2, 3, 4],
            counter: 0,
            balances: &[(a, 500), (b, 100), (c, 10)],
            notes: &[],
            scores: &[],
        },
    )
    .unwrap() as usize;
    buf.truncate(used);
    let res3 = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![14],
        },
        &[(STATE, seeded_account(&vm, buf))],
        &[Check::success(), Check::inner_instruction_count(0)],
    );
    let v3 = LifecycleVault::read(&res3.get_account(&STATE).unwrap().data).unwrap();
    let bal = v3.balances().unwrap();
    assert_eq!(bal.get(&a).unwrap(), Some(400));
    assert_eq!(bal.get(&b).unwrap(), Some(199));
    assert_eq!(bal.get(&c).unwrap(), Some(11));
}

#[test]
fn dual_pda_create_edit_with_and_dust_recipient_rent_shortfall() {
    let vm = mollusk();

    // 1. Dual-PDA create: PDA state funded by PDA payer (`invoke_create_dual_pda`)
    let (pda_state, sbump) = Pubkey::find_program_address(&[b"vault"], &OWNER);
    let (pda_payer, pbump) = Pubkey::find_program_address(&[b"treasury"], &OWNER);
    let res_dual = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(pda_state, false),
                AccountMeta::new(pda_payer, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![15, sbump, pbump],
        },
        &[
            (pda_state, Account::default()),
            (pda_payer, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
            mollusk_svm::program::keyed_account_for_system_program(),
        ],
        &[Check::success(), Check::inner_instruction_count(1)],
    );
    let st_dual = res_dual.get_account(&pda_state).unwrap();
    let v_dual = LifecycleVault::read(&st_dual.data).unwrap();
    assert_eq!(v_dual.authority(), pda_payer);

    // 2. edit_with + edit_unchecked_with return computed values via return data
    let res_with = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(pda_state, false)],
            data: vec![16],
        },
        &[(pda_state, st_dual.clone())],
        &[Check::success(), Check::inner_instruction_count(0)],
    );
    let mut expected_ret = [0u8; 16];
    expected_ret[..8].copy_from_slice(&3u64.to_le_bytes());
    expected_ret[8..16].copy_from_slice(&7u64.to_le_bytes());
    assert_eq!(res_with.return_data, expected_ret);
    assert_eq!(
        LifecycleVault::read(&res_with.get_account(&pda_state).unwrap().data)
            .unwrap()
            .counter(),
        7
    );

    // 3. trim to dust recipient (0 lamports + small surplus < minimum_balance(0)) -> RentShortfall
    let dust_recipient = Pubkey::new_from_array([42; 32]);
    let data_spare = seeded_bytes(PAYER, 32); // 32 spare bytes => surplus ~222,720 < 890,880!
    vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(dust_recipient, false),
            ],
            data: vec![10],
        },
        &[
            (STATE, seeded_account(&vm, data_spare)),
            (dust_recipient, Account::new_with_data(0, vec![], &SYSTEM)),
        ],
        &[Check::err(Error::from(ErrorKind::RentShortfall).into())],
    );

    // 4. close to dust recipient with 100-byte account whose lamports < minimum_balance(100) -> RentShortfall
    let mut dust_state = seeded_account(&vm, seeded_bytes(PAYER, 0));
    dust_state.lamports = 100; // non-zero (passes liveness), below 0-byte rent minimum (890,880)
    vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(dust_recipient, false),
            ],
            data: vec![12],
        },
        &[
            (STATE, dust_state),
            (dust_recipient, Account::new_with_data(0, vec![], &SYSTEM)),
        ],
        &[Check::err(Error::from(ErrorKind::RentShortfall).into())],
    );
}

#[test]
fn migrate_covers_prepaid_signer_pda_reserve_and_tail_zeroing() {
    let vm = mollusk();
    let make_legacy = |authority: Pubkey, counter: u64, fee0: u16, extra: usize, fill: u8| {
        let mut data = vec![fill; 50 + extra];
        data[..8].copy_from_slice(b"LEGACY01");
        data[8..40].copy_from_slice(authority.as_ref());
        data[40..48].copy_from_slice(&counter.to_le_bytes());
        data[48..50].copy_from_slice(&fee0.to_le_bytes());
        data
    };

    // 1. Payer::Signer with growth + 32-byte reserve
    let legacy_small = make_legacy(PAYER, 42, 77, 0, 0xAA);
    let res_signer = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![17, 1, 32, 0],
        },
        &[
            (STATE, seeded_account(&vm, legacy_small)),
            (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
            mollusk_svm::program::keyed_account_for_system_program(),
        ],
        &[Check::success(), Check::inner_instruction_count(1)],
    );
    let st_signer = res_signer.get_account(&STATE).unwrap();
    let v_signer = LifecycleVault::read(&st_signer.data).unwrap();
    assert_eq!(v_signer.authority(), PAYER);
    assert_eq!(v_signer.counter(), 42);
    assert_eq!(v_signer.fees_bps(), [77, 20, 30, 40]);
    assert_eq!(st_signer.data.len(), v_signer.used_len() as usize + 32);
    assert!(st_signer.data[v_signer.used_len() as usize..]
        .iter()
        .all(|&b| b == 0));
    assert_eq!(res_signer.return_data, v_signer.used_len().to_le_bytes());

    // 2. Payer::Prepaid when current_len > used_len (no CPI, dirty trailing bytes zeroed)
    let legacy_oversized = make_legacy(ATTACKER, 99, 5, 200, 0xCC);
    let orig_len = legacy_oversized.len();
    let res_prepaid = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![17, 0, 0, 0],
        },
        &[(STATE, seeded_account(&vm, legacy_oversized))],
        &[Check::success(), Check::inner_instruction_count(0)],
    );
    let st_prepaid = res_prepaid.get_account(&STATE).unwrap();
    let v_prepaid = LifecycleVault::read(&st_prepaid.data).unwrap();
    assert_eq!(st_prepaid.data.len(), orig_len);
    assert_eq!(v_prepaid.authority(), ATTACKER);
    assert_eq!(v_prepaid.counter(), 99);
    assert_eq!(v_prepaid.fees_bps()[0], 5);
    assert!(st_prepaid.data[v_prepaid.used_len() as usize..]
        .iter()
        .all(|&b| b == 0));

    // 3. Payer::Pda with growth + 16-byte reserve
    let (pda_payer, pbump) = Pubkey::find_program_address(&[b"treasury"], &OWNER);
    let legacy_pda = make_legacy(PAYER, 7, 15, 0, 0xEE);
    let res_pda = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(pda_payer, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![17, 2, 16, 0, pbump],
        },
        &[
            (STATE, seeded_account(&vm, legacy_pda)),
            (pda_payer, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
            mollusk_svm::program::keyed_account_for_system_program(),
        ],
        &[Check::success(), Check::inner_instruction_count(1)],
    );
    let st_pda = res_pda.get_account(&STATE).unwrap();
    let v_pda = LifecycleVault::read(&st_pda.data).unwrap();
    assert_eq!(v_pda.counter(), 7);
    assert_eq!(st_pda.data.len(), v_pda.used_len() as usize + 16);

    // 4. Re-running migration on already-migrated account fails with Discriminator and 0 CPIs
    vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![17, 1, 0, 0],
        },
        &[
            (STATE, st_signer.clone()),
            (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
            mollusk_svm::program::keyed_account_for_system_program(),
        ],
        &[
            Check::err(Error::from(ErrorKind::Discriminator).into()),
            Check::inner_instruction_count(0),
        ],
    );
}
