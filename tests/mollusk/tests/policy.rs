//! Fresh point-access costs with independent Wire Format v2 and checksum oracles.
#![forbid(unsafe_code)]

use blubber_cu_fixture::schemas::{KeyWords, Numbers, PublicKeyMap};
use blubber_model::{
    IntWidth, Key as MKey, KeySchema, Schema as MSchema, Value as MVal, HEADER_LEN,
};
use mollusk_svm::{result::ProgramResult, Mollusk};
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;
use std::collections::BTreeMap;
use std::fmt::Write;

fn encoded(workload: u8, n: usize) -> (Vec<u8>, u64) {
    let (identity, schema, value) = match workload {
        1 => (
            Numbers::DISCRIMINATOR,
            MSchema::Struct(vec![MSchema::List(Box::new(MSchema::Unsigned(
                IntWidth::W8,
            )))]),
            MVal::Struct(vec![MVal::List(
                (0..n).map(|i| MVal::Unsigned(i as u128 + 1)).collect(),
            )]),
        ),
        2 => (
            PublicKeyMap::DISCRIMINATOR,
            MSchema::Struct(vec![MSchema::Map {
                key: KeySchema::Address,
                val: Box::new(MSchema::Unsigned(IntWidth::W8)),
            }]),
            MVal::Struct(vec![MVal::Map(
                (0..n)
                    .map(|i| {
                        let mut key = [42; 32];
                        key[..4].copy_from_slice(&(2 * (i + 1) as u32).to_be_bytes());
                        (MKey::Address(key), MVal::Unsigned(i as u128 + 1))
                    })
                    .collect::<BTreeMap<_, _>>(),
            )]),
        ),
        4 => (
            KeyWords::DISCRIMINATOR,
            MSchema::Struct(vec![MSchema::Map {
                key: KeySchema::Address,
                val: Box::new(MSchema::Str),
            }]),
            MVal::Struct(vec![MVal::Map(
                (0..n)
                    .map(|i| {
                        let mut key = [42; 32];
                        key[..4].copy_from_slice(&(2 * (i + 1) as u32).to_be_bytes());
                        (MKey::Address(key), MVal::Str(format!("{i:08x}")))
                    })
                    .collect::<BTreeMap<_, _>>(),
            )]),
        ),
        _ => unreachable!(),
    };
    let body_len = schema.encode(&value).unwrap().len();
    let bytes = schema
        .encode_account(identity, &value, HEADER_LEN + body_len, 0)
        .unwrap();
    let checksum = if n == 0 {
        0
    } else if workload == 4 {
        format!("{:08x}", n / 2).bytes().map(u64::from).sum()
    } else {
        n as u64 / 2 + 1
    };
    // Strict host ingress stays a control, separate from the SBF policy under test.
    match workload {
        1 => {
            Numbers::verify(&bytes).unwrap();
            let _ = Numbers::open(&bytes).unwrap();
        }
        2 => {
            PublicKeyMap::verify(&bytes).unwrap();
            let _ = PublicKeyMap::open(&bytes).unwrap();
        }
        4 => {
            KeyWords::verify(&bytes).unwrap();
            let _ = KeyWords::open(&bytes).unwrap();
        }
        _ => unreachable!(),
    }
    (bytes, checksum)
}

#[test]
fn point_access_and_repeated_loads_match_full_byte_oracles() {
    let directory = std::env::var_os("BLUBBER_D21_POINT_DIR")
        .or_else(|| std::env::var_os("SBF_OUT_DIR"))
        .expect("BLUBBER_D21_POINT_DIR or SBF_OUT_DIR must be set");
    let eager = std::env::var("BLUBBER_D21_POINT_EAGER").ok().as_deref() == Some("1");
    let artifact = std::path::PathBuf::from(directory).join("blubber_policy");
    assert!(artifact.with_extension("so").is_file());
    let owner = Pubkey::new_from_array([7; 32]);
    let key = Pubkey::new_from_array([8; 32]);
    let mut csv = String::from("profile,workload,n,policy,repeats,operation,total_cu\n");
    let mut rows = 0;
    for profile in 0..3 {
        let mut vm = Mollusk::default();
        vm.feature_set.virtual_address_space_adjustments = profile != 0;
        vm.feature_set.account_data_direct_mapping = profile == 2;
        vm.program_cache =
            mollusk_svm::program::ProgramCache::new(&vm.feature_set, &vm.compute_budget, false);
        vm.add_program(&owner, artifact.to_str().unwrap());
        for workload in [1, 2, 4] {
            for n in [0, 1, 10, 100, 1000] {
                let (bytes, checksum) = encoded(workload, n);
                let accounts = [(
                    key,
                    Account {
                        lamports: 1_000_000_000,
                        data: bytes,
                        owner,
                        ..Account::default()
                    },
                )];
                for (policy, name) in [(1, "lazy"), (2, "verified")] {
                    for (offset, repeat) in [(0, 1), (20, 2), (40, 8)] {
                        for op in [0, if workload == 1 { 2 } else { 1 }] {
                            let instruction = Instruction {
                                program_id: owner,
                                accounts: vec![AccountMeta::new(key, false)],
                                data: vec![policy + offset, workload, op, n as u8, (n >> 8) as u8],
                            };
                            let result = vm.process_instruction(&instruction, &accounts);
                            assert_eq!(result.program_result, ProgramResult::Success);
                            assert_eq!(result.resulting_accounts, accounts);
                            let expected = if op == 0 { 0 } else { checksum * repeat };
                            assert_eq!(result.return_data, expected.to_le_bytes());
                            let cu = result.compute_units_consumed;
                            writeln!(csv, "{profile},{workload},{n},{name},{repeat},{op},{cu}")
                                .unwrap();
                            rows += 1;
                            if profile == 0 && n == 1000 && op != 0 && repeat == 1 {
                                eprintln!("policy W{workload} {name} eager={eager} CU={cu}");
                            }
                            if !eager && policy == 1 && n == 1000 && op != 0 && repeat == 1 {
                                let ceiling = match workload {
                                    1 => 942,
                                    2 => 1682,
                                    4 => 1941,
                                    _ => unreachable!(),
                                };
                                assert!(
                                    cu <= ceiling,
                                    "profile={profile} W{workload}: {cu}>{ceiling}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(rows, 540);
    if let Some(out) = std::env::var_os("BLUBBER_D21_POINT_OUT") {
        std::fs::write(out, csv).unwrap();
    }
}
