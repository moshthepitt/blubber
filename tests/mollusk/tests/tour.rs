//! Execute the complete Wire Format v2 no-heap tour and compare every opcode with `blubber-model`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use blubber::{Error, ErrorKind};
use blubber_demo::state::MyAccount;
use blubber_model::{
    EnumKind, EnumVariant, IntWidth::*, Key, KeySchema, Schema, Value, HEADER_LEN,
};
use mollusk_svm::{
    result::{Check, InstructionResult},
    Mollusk,
};
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_instruction_error::InstructionError;
use solana_pubkey::Pubkey;
use solana_sdk_ids::system_program::ID as SYSTEM;

#[path = "support/invalid_rent.rs"]
mod invalid_rent;

const OWNER: Pubkey = Pubkey::new_from_array([7; 32]);
const STATE: Pubkey = Pubkey::new_from_array([8; 32]);
const PAYER: Pubkey = Pubkey::new_from_array([9; 32]);
const BALANCE: u64 = 100_000_000_000;

fn disc() -> [u8; 8] {
    MyAccount::DISCRIMINATOR
}

// Independent Wire Format v2 reference schema matching `blubber_demo::state::MyAccount`.
fn schema() -> Schema {
    Schema::Struct(vec![
        Schema::Address,
        Schema::Unsigned(W8),
        Schema::Struct(vec![Schema::Bool, Schema::Unsigned(W2)]),
        Schema::FixedOption(Box::new(Schema::Unsigned(W4))),
        Schema::FlatList(Box::new(Schema::Struct(vec![
            Schema::Str,
            Schema::FlatList(Box::new(Schema::Unsigned(W4))),
        ]))),
        Schema::ChunkedList {
            elem: Box::new(Schema::Str),
            block_size: 4,
        },
        Schema::FlatMap {
            key: KeySchema::Address,
            val: Box::new(Schema::Unsigned(W8)),
        },
        Schema::PagedMap {
            key: KeySchema::Str,
            val: Box::new(Schema::Str),
            page_size: 256,
        },
        Schema::FlatSet(KeySchema::Newtype(Box::new(KeySchema::Unsigned(W2)))),
        Schema::PagedSet {
            key: KeySchema::Str,
            page_size: 256,
        },
        Schema::Str,
        Schema::Option(Box::new(Schema::Str)),
        Schema::Enum {
            kind: EnumKind::Variable,
            variants: vec![
                EnumVariant {
                    tag: 0,
                    payload: None,
                },
                EnumVariant {
                    tag: 1,
                    payload: Some(Schema::Struct(vec![Schema::Unsigned(W8), Schema::Str])),
                },
            ],
        },
    ])
}

fn record(name: &str, tags: &[u32]) -> Value {
    Value::Struct(vec![
        Value::Str(name.into()),
        Value::List(tags.iter().map(|t| Value::Unsigned((*t).into())).collect()),
    ])
}

fn value(finished: bool) -> Value {
    Value::Struct(vec![
        Value::Address(PAYER.to_bytes()),
        Value::Unsigned(u128::from(finished)),
        Value::Struct(vec![
            Value::Bool(true),
            Value::Unsigned(if finished { 200 } else { 100 }),
        ]),
        Value::FixedOption(if finished {
            Some(Box::new(Value::Unsigned(77)))
        } else {
            None
        }),
        Value::List(if finished {
            vec![]
        } else {
            vec![record("one", &[1]), record("two", &[2, 3])]
        }),
        Value::List(if finished {
            vec![]
        } else {
            vec![Value::Str("boot".into())]
        }),
        Value::Map(BTreeMap::new()),
        Value::Map(if finished {
            BTreeMap::new()
        } else {
            BTreeMap::from([(Key::Str("k1".into()), Value::Str("first".into()))])
        }),
        Value::Set(if finished {
            BTreeSet::new()
        } else {
            BTreeSet::from([Key::Newtype(Box::new(Key::Unsigned(1)))])
        }),
        Value::Set(if finished {
            BTreeSet::new()
        } else {
            BTreeSet::from([Key::Str("alpha".into())])
        }),
        Value::Str(if finished {
            "grew after physical shrink".into()
        } else {
            "ready".into()
        }),
        Value::Option(None),
        if finished {
            Value::Enum {
                tag: 1,
                payload: Some(Box::new(Value::Struct(vec![
                    Value::Unsigned(99),
                    Value::Str("updated".into()),
                ]))),
            }
        } else {
            Value::Enum {
                tag: 0,
                payload: None,
            }
        },
    ])
}

fn bytes(finished: bool) -> Vec<u8> {
    let schema = schema();
    let val = value(finished);
    let len = HEADER_LEN + schema.encode(&val).unwrap().len();
    schema
        .encode_account(disc(), &val, len, u16::from(finished))
        .unwrap()
}

struct Case {
    mollusk: Mollusk,
    accounts: Vec<(Pubkey, Account)>,
}

impl Case {
    fn new(profile: u8, artifact: &str) -> Self {
        let mut mollusk = Mollusk::default();
        mollusk.feature_set.virtual_address_space_adjustments = profile != 0;
        mollusk.feature_set.account_data_direct_mapping = profile == 2;
        mollusk.program_cache = mollusk_svm::program::ProgramCache::new(
            &mollusk.feature_set,
            &mollusk.compute_budget,
            false,
        );
        mollusk.add_program(&OWNER, artifact);
        mollusk.sysvars.rent.lamports_per_byte = 19;
        let accounts = vec![
            (STATE, Account::default()),
            (PAYER, Account::new_with_data(BALANCE, vec![], &SYSTEM)),
            mollusk_svm::program::keyed_account_for_system_program(),
        ];
        Self { mollusk, accounts }
    }

    fn seeded(profile: u8, artifact: &str) -> Self {
        let mut case = Self::new(profile, artifact);
        let data = bytes(false);
        case.accounts[0].1 = Account {
            lamports: case.mollusk.sysvars.rent.minimum_balance(data.len()),
            data,
            owner: OWNER,
            executable: false,
            rent_epoch: 0,
        };
        case
    }

    fn instruction(&self, opcode: u8) -> Instruction {
        Instruction {
            program_id: OWNER,
            accounts: vec![
                if opcode == 1 {
                    AccountMeta::new_readonly(STATE, false)
                } else {
                    AccountMeta::new(STATE, opcode == 0)
                },
                if opcode == 1 {
                    AccountMeta::new_readonly(PAYER, false)
                } else {
                    AccountMeta::new(PAYER, true)
                },
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![opcode],
        }
    }

    fn run(&self, ix: &Instruction, error: Option<Error>, cpis: usize) -> InstructionResult {
        let result = self.mollusk.process_and_validate_instruction(
            ix,
            &self.accounts,
            &[
                match error {
                    Some(error) => Check::err(error.into()),
                    None => Check::success(),
                },
                Check::inner_instruction_count(cpis),
            ],
        );
        if error.is_some() {
            assert_eq!(result.resulting_accounts, self.accounts, "atomic rollback");
        }
        result
    }

    fn assert_model(&self, result: &InstructionResult, finished: bool) {
        let state = result.get_account(&STATE).unwrap();
        assert_eq!(state.owner, OWNER);
        assert_eq!(state.data, bytes(finished), "complete canonical allocation");
        let decoded = schema().decode_account(disc(), &state.data).unwrap();
        assert_eq!(decoded.value, value(finished));
        assert_eq!(decoded.edit_gen, u16::from(finished));
    }
}

#[test]
fn each_tour_opcode_matches_the_model_in_all_memory_profiles() {
    for profile in 0..3 {
        let mut case = Case::new(profile, "blubber_demo");
        for opcode in [0, 1, 2, 1] {
            let before = case.accounts.clone();
            let result = case.run(
                &case.instruction(opcode),
                None,
                usize::from(opcode == 0 || opcode == 2),
            );
            case.assert_model(&result, opcode == 2 || before[0].1.data == bytes(true));
            if opcode == 0 {
                let minimum = case
                    .mollusk
                    .sysvars
                    .rent
                    .minimum_balance(bytes(false).len());
                assert_eq!(result.get_account(&STATE).unwrap().lamports, minimum);
                assert_eq!(
                    result.get_account(&PAYER).unwrap().lamports,
                    BALANCE - minimum
                );
            } else if opcode == 2 {
                let final_min = case.mollusk.sysvars.rent.minimum_balance(bytes(true).len());
                assert_eq!(result.get_account(&STATE).unwrap().lamports, final_min);
                assert_eq!(
                    result.get_account(&PAYER).unwrap().lamports,
                    BALANCE - final_min
                );
            } else {
                for (address, old) in &before {
                    assert_eq!(result.get_account(address).unwrap().lamports, old.lamports);
                }
                if opcode == 1 {
                    assert_eq!(result.resulting_accounts, before, "read-only opcode");
                }
            }
            case.accounts = result.resulting_accounts;
        }
    }
}

#[test]
fn create_read_edit_read_share_one_atomic_transaction() {
    for profile in 0..3 {
        let case = Case::new(profile, "blubber_demo");
        let instructions = [0, 1, 2, 1].map(|opcode| case.instruction(opcode));
        let result = case.mollusk.process_and_validate_transaction_instructions(
            &instructions,
            &case.accounts,
            &[
                Check::success(),
                Check::account(&STATE)
                    .data(&bytes(true))
                    .owner(&OWNER)
                    .build(),
            ],
            Some(&PAYER),
        );
        assert_eq!(
            result
                .inner_instructions
                .iter()
                .map(Vec::len)
                .collect::<Vec<_>>(),
            [1, 0, 1, 0]
        );
    }
}

#[test]
fn cpi_lock_blocks_reentrancy_and_close_tombstones_account() {
    let mut case = Case::seeded(1, "blubber_demo");
    // 1. Benign cpi_locked sets & clears FLAG_CPI_LOCK cleanly.
    let ok_lock = case.run(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
            data: vec![3, 0],
        },
        None,
        0,
    );
    assert_eq!(ok_lock.get_account(&STATE).unwrap().data[13], 0);

    // 2. Reentrant self-CPI while cpi_locked fails with ErrorKind::CpiLocked!
    case.accounts.push((
        OWNER,
        mollusk_svm::program::create_program_account_loader_v2(&[]),
    ));
    case.run(
        &Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
                AccountMeta::new_readonly(OWNER, false),
            ],
            data: vec![3, 1],
        },
        Some(ErrorKind::CpiLocked.into()),
        1,
    );
    case.accounts.pop();

    // 3. Opcode 4 closes account, draining all lamports to payer.
    let pre_state_lam = case.accounts[0].1.lamports;
    let closed = case.run(&case.instruction(4), None, 0);
    assert_eq!(closed.get_account(&STATE).unwrap().lamports, 0);
    assert_eq!(
        closed.get_account(&PAYER).unwrap().lamports,
        BALANCE + pre_state_lam
    );
}

#[test]
fn shrinking_tour_uses_live_rent_and_rolls_back_on_settlement_failure() {
    assert!(bytes(true).len() < bytes(false).len());
    for profile in 0..3 {
        let mut case = Case::seeded(profile, "blubber_demo");
        case.accounts[0].1.lamports = 1;
        case.accounts[1].1.lamports = 0;
        case.accounts.push(invalid_rent::sysvar(&case.mollusk));
        case.run(
            &case.instruction(2),
            Some(pinocchio::error::ProgramError::InvalidArgument.into()),
            0,
        );
    }
}

#[test]
fn an_explicitly_insufficient_meter_rolls_back_the_complete_instruction() {
    let mut case = Case::seeded(1, "blubber_demo");
    let limit = 1_000;
    case.mollusk.compute_budget.compute_unit_limit = limit;
    let result = case
        .mollusk
        .process_instruction(&case.instruction(2), &case.accounts);
    assert!(
        matches!(
            result.program_result,
            mollusk_svm::result::ProgramResult::UnknownError(
                InstructionError::ProgramFailedToComplete
                    | InstructionError::ComputationalBudgetExceeded
            )
        ),
        "expected compute exhaustion, got {:?}",
        result.program_result
    );
    assert_eq!(result.compute_units_consumed, limit);
    assert_eq!(result.resulting_accounts, case.accounts);
}

#[test]
fn application_authority_is_required_before_any_tour_edit() {
    let mut case = Case::seeded(1, "blubber_demo");
    // Envelope v2 is 16 bytes; authority is at bytes 16..48.
    case.accounts[0].1.data[16..48].fill(0x11);
    case.run(
        &case.instruction(2),
        Some(ErrorKind::Unauthorized.into()),
        0,
    );
}

#[test]
fn creation_and_edit_require_their_signatures() {
    for opcode in [0, 2] {
        let case = if opcode == 0 {
            Case::new(1, "blubber_demo")
        } else {
            Case::seeded(1, "blubber_demo")
        };
        let mut ix = case.instruction(opcode);
        ix.accounts[1].is_signer = false;
        case.run(&ix, Some(Error::Program { code: 8u64 << 32 }), 0);
    }
    let case = Case::new(1, "blubber_demo");
    let mut ix = case.instruction(0);
    ix.accounts[0].is_signer = false;
    case.run(&ix, Some(Error::Program { code: 8u64 << 32 }), 0);
}

#[test]
fn readonly_state_wrong_owner_and_corrupt_identity_are_rejected() {
    let case = Case::seeded(1, "blubber_demo");
    let mut ix = case.instruction(2);
    ix.accounts[0].is_writable = false;
    case.run(&ix, Some(ErrorKind::NotWritable.into()), 0);
    for opcode in [1, 2] {
        let mut case = Case::seeded(1, "blubber_demo");
        case.accounts[0].1.owner = SYSTEM;
        case.run(
            &case.instruction(opcode),
            Some(ErrorKind::WrongOwner.into()),
            0,
        );
        case.accounts[0].1.owner = OWNER;
        case.accounts[0].1.data[0] ^= 1;
        case.run(
            &case.instruction(opcode),
            Some(ErrorKind::Discriminator.into()),
            0,
        );
    }
}

#[test]
fn readonly_opcode_fully_validates_even_unvisited_fixed_fields() {
    let mut case = Case::seeded(1, "blubber_demo");
    // 16 (envelope) + 32 (authority) + 8 (counter) = 56 (Limits.enabled).
    case.accounts[0].1.data[56] = 2;
    case.run(&case.instruction(1), Some(ErrorKind::InvalidBool.into()), 0);
}

#[test]
fn occupied_creation_and_insufficient_creation_funds_leave_accounts_unchanged() {
    let case = Case::seeded(1, "blubber_demo");
    case.run(
        &case.instruction(0),
        Some(ErrorKind::AlreadyInitialized.into()),
        0,
    );
    let mut case = Case::new(1, "blubber_demo");
    case.accounts[1].1.lamports = 0;
    case.run(
        &case.instruction(0),
        Some(ErrorKind::RentShortfall.into()),
        0,
    );
}

#[test]
fn malformed_and_unknown_opcodes_have_no_side_effects() {
    let case = Case::seeded(1, "blubber_demo");
    for data in [vec![], vec![1, 0], vec![5], vec![255]] {
        let mut ix = case.instruction(2);
        ix.data = data;
        case.run(&ix, Some(Error::Program { code: 3u64 << 32 }), 0);
    }
    let mut ix = case.instruction(1);
    ix.accounts.pop();
    case.run(&ix, Some(Error::Program { code: 11u64 << 32 }), 0);
}
