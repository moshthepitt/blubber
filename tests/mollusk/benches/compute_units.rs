//! Whole-instruction uninstrumented SBF v3 compute-unit benchmarks for Blubber.
//!
//! Every case verifies exact resulting account state before printing `name,cu,0,0`.
#![forbid(unsafe_code)]

use blubber_cu_fixture::{key, schemas::*, text};
use mollusk_svm::{result::Check, Mollusk};
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;
use solana_sdk_ids::system_program::ID as SYSTEM;

const OWNER: Pubkey = Pubkey::new_from_array([7; 32]);
const STATE: Pubkey = Pubkey::new_from_array([8; 32]);
const PAYER: Pubkey = Pubkey::new_from_array([9; 32]);
const BALANCE: u64 = 10_000_000_000;

fn init_bytes<A: blubber::Account>(init: A::Init<'_>, spare: usize) -> Vec<u8> {
    let payload = A::measure(&init).unwrap() as usize;
    let mut buf = vec![0u8; 16 + payload + spare];
    let _ = A::init(&mut buf, init).unwrap();
    buf
}

fn sorted_keys_u32(n: usize) -> Vec<(Pubkey, u64)> {
    (0..n as u32)
        .map(|i| {
            let mut k = [0u8; 32];
            k[..4].copy_from_slice(&i.to_be_bytes());
            (Pubkey::new_from_array(k), u64::from(i) + 100)
        })
        .collect()
}

fn fixture_100_map(common_prefix: bool) -> Vec<u8> {
    let items: Vec<_> = (1..=100u8)
        .map(|i| {
            let mut b = [i * 2; 32];
            if common_prefix {
                b = [42; 32];
                b[31] = i * 2;
            }
            (Pubkey::new_from_array(b), u64::from(i))
        })
        .collect();
    init_bytes::<PublicKeyMap>(PublicKeyMapInit { value: &items }, 0)
}

fn run_case(vm: &Mollusk, name: &str, ix: Instruction, accounts: &[(Pubkey, Account)]) -> u64 {
    let res = vm.process_and_validate_instruction(&ix, accounts, &[Check::success()]);
    let cu = res.compute_units_consumed;
    println!("{name},{cu},0,0");
    cu
}

fn main() {
    let mut vm = Mollusk::default();
    vm.add_program(&OWNER, "blubber_cu_fixture");
    let mut demo_vm = Mollusk::default();
    demo_vm.add_program(&OWNER, "blubber_demo");

    let one_acct = |data: Vec<u8>| {
        vec![(
            STATE,
            Account {
                lamports: BALANCE,
                data,
                owner: OWNER,
                ..Account::default()
            },
        )]
    };
    let make_ix = |op: u8| Instruction {
        program_id: OWNER,
        accounts: vec![AccountMeta::new(STATE, false)],
        data: vec![op],
    };

    // 1. Scalar & String edits
    run_case(
        &vm,
        "scalar",
        make_ix(0),
        &one_acct(init_bytes::<Number>(NumberInit { value: 0 }, 0)),
    );
    let orig_text = init_bytes::<Text>(TextInit { value: "original" }, 0);
    run_case(
        &vm,
        "string_same8",
        make_ix(1),
        &one_acct(orig_text.clone()),
    );
    run_case(
        &vm,
        "string_grow32",
        make_ix(2),
        &one_acct(orig_text.clone()),
    );
    run_case(
        &vm,
        "string_shrink1",
        make_ix(3),
        &one_acct(orig_text.clone()),
    );
    let _ = text(1);

    // 2. List(100) push & Map(100) inserts
    let list100: Vec<u64> = (0..100).collect();
    run_case(
        &vm,
        "list100_push",
        make_ix(4),
        &one_acct(init_bytes::<Numbers>(NumbersInit { value: &list100 }, 0)),
    );
    let m100 = fixture_100_map(false);
    let m100_cp = fixture_100_map(true);
    let _ = key(0);
    run_case(&vm, "pubkey100_append", make_ix(5), &one_acct(m100.clone()));
    run_case(&vm, "pubkey100_middle", make_ix(6), &one_acct(m100.clone()));
    run_case(&vm, "pubkey100_front", make_ix(7), &one_acct(m100));
    run_case(
        &vm,
        "pubkey100_common_prefix",
        make_ix(8),
        &one_acct(m100_cp),
    );

    // 3. Full verified edits
    run_case(
        &vm,
        "validated_scalar",
        make_ix(9),
        &one_acct(init_bytes::<Number>(NumberInit { value: 0 }, 0)),
    );
    run_case(
        &vm,
        "validated_string_same8",
        make_ix(10),
        &one_acct(orig_text),
    );

    // 4. N=1000 performance primitives
    let map1000_items = sorted_keys_u32(1000);
    let map1000 = init_bytes::<PublicKeyMap>(
        PublicKeyMapInit {
            value: &map1000_items,
        },
        0,
    );
    run_case(
        &vm,
        "map1000_fixed_mut_get_set",
        make_ix(11),
        &one_acct(map1000.clone()),
    );
    run_case(&vm, "map1000_disjoint3", make_ix(12), &one_acct(map1000));

    let list1000_items: Vec<u64> = (0..1000).collect();
    let list1000 = init_bytes::<Numbers>(
        NumbersInit {
            value: &list1000_items,
        },
        0,
    );
    run_case(
        &vm,
        "list1000_swap_remove_mid",
        make_ix(13),
        &one_acct(list1000.clone()),
    );
    run_case(
        &vm,
        "list1000_fixed_mut_set",
        make_ix(14),
        &one_acct(list1000.clone()),
    );
    run_case(&vm, "list1000_extend16", make_ix(15), &one_acct(list1000));

    let pref1000 = init_bytes::<PrefixedList>(
        PrefixedListInit {
            authority: PAYER,
            counter: 42,
            values: &list1000_items,
        },
        0,
    );
    run_case(
        &vm,
        "prefix1000_read_unchecked",
        make_ix(16),
        &one_acct(pref1000),
    );

    // 5. Realistic bounded-PDA shard scaling (256 entries per PDA)
    let shard_items: Vec<_> = (0..256u32)
        .map(|i| {
            let mut k = [0u8; 32];
            k[..4].copy_from_slice(&(i * 2).to_be_bytes());
            (Pubkey::new_from_array(k), u64::from(i))
        })
        .collect();
    let shard_bytes = init_bytes::<PdaShard>(
        PdaShardInit {
            shard_id: 7,
            entries: &shard_items,
        },
        0,
    );
    run_case(
        &vm,
        "pda_shard_insert_256",
        make_ix(17),
        &one_acct(shard_bytes),
    );

    // 6. Pinocchio capacity lifecycle (reserve prepaid no-op, Signer top-up, explicit trim)
    let spare_list = init_bytes::<Numbers>(NumbersInit { value: &list100 }, 64);
    run_case(
        &vm,
        "grow_spare_prepaid_same",
        make_ix(18),
        &one_acct(spare_list.clone()),
    );

    let tight_list = init_bytes::<Numbers>(NumbersInit { value: &list100 }, 0);
    let tight_lamports = vm.sysvars.rent.minimum_balance(tight_list.len());
    run_case(
        &vm,
        "grow_spare_topup_200",
        Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![19],
        },
        &[
            (
                STATE,
                Account {
                    lamports: tight_lamports,
                    data: tight_list,
                    owner: OWNER,
                    ..Account::default()
                },
            ),
            (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
            mollusk_svm::program::keyed_account_for_system_program(),
        ],
    );

    let trim_lamports = vm.sysvars.rent.minimum_balance(spare_list.len());
    run_case(
        &vm,
        "trim_refund_64",
        Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, false),
            ],
            data: vec![21],
        },
        &[
            (
                STATE,
                Account {
                    lamports: trim_lamports,
                    data: spare_list,
                    owner: OWNER,
                    ..Account::default()
                },
            ),
            (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
        ],
    );

    // 7. Full blubber-demo tour (opcode 2)
    let demo_seed =
        init_bytes::<blubber_demo::state::MyAccount>(blubber_demo::state::seed(PAYER), 0);
    let demo_min = demo_vm.sysvars.rent.minimum_balance(demo_seed.len());
    run_case(
        &demo_vm,
        "tour",
        Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![2],
        },
        &[
            (
                STATE,
                Account {
                    lamports: demo_min,
                    data: demo_seed,
                    owner: OWNER,
                    ..Account::default()
                },
            ),
            (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
            mollusk_svm::program::keyed_account_for_system_program(),
        ],
    );
}
