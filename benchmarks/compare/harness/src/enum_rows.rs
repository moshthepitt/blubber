//! Exact post-state oracles for the single-enum comparison rows.

use compare_program::enum_rows::*;
use mollusk_svm::{result::Check, Mollusk};
use serde_json::{json, Value};
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;

fn encode(lib: u8, shape: u8, op: u8) -> Vec<u8> {
    let label = if op == UPDATE { GROWN_LABEL } else { LABEL };
    let amount = if op == READ { AMOUNT } else { NEXT_AMOUNT };
    let switch = op == SWITCH;
    match (lib, shape) {
        (1, VARIABLE) => {
            let mut bytes = vec![0; 128];
            let used = BlubberVariableRoot::init(
                &mut bytes,
                BlubberVariableRootInit {
                    value: if switch {
                        BlubberVariableInit::Empty
                    } else {
                        BlubberVariableInit::Label(label)
                    },
                },
            )
            .unwrap();
            bytes.truncate(used as usize);
            if op != READ {
                bytes[14..16].copy_from_slice(&1u16.to_le_bytes());
            }
            bytes
        }
        (1, FIXED) => {
            let mut bytes = vec![0; 64];
            let used = BlubberFixedRoot::init(
                &mut bytes,
                BlubberFixedRootInit {
                    value: if switch {
                        BlubberFixed::Ask(amount)
                    } else {
                        BlubberFixed::Bid(amount)
                    },
                },
            )
            .unwrap();
            bytes.truncate(used as usize);
            if op != READ {
                bytes[14..16].copy_from_slice(&1u16.to_le_bytes());
            }
            bytes
        }
        // PinaPod's compact string uses a u8 length at this capacity.
        (7, VARIABLE) if !switch => [&[1, label.len() as u8][..], label.as_bytes()].concat(),
        (_, VARIABLE) => borsh::to_vec(&if switch {
            Variable::Empty
        } else {
            Variable::Label(label.into())
        })
        .unwrap(),
        (_, FIXED) => borsh::to_vec(&if switch {
            Fixed::Ask(amount)
        } else {
            Fixed::Bid(amount)
        })
        .unwrap(),
        _ => unreachable!(),
    }
}

pub(super) fn run() {
    let owner = Pubkey::new_from_array([7; 32]);
    let state = Pubkey::new_from_array([8; 32]);
    let arch = std::env::var("COMPARE_ARCH").expect("COMPARE_ARCH");
    let dest = std::env::var("COMPARE_OUT").expect("COMPARE_OUT");
    let mut rows: Vec<Value> = Vec::new();
    for (lib, name) in [
        (0, "borsh"),
        (1, "blubber"),
        (2, "star_frame"),
        (5, "zeropod"),
        (7, "pinapod"),
    ] {
        let program = if lib == 2 {
            "compare_star"
        } else {
            "compare_program"
        };
        let vm = Mollusk::new(&owner, program);
        for (shape, workload) in [(VARIABLE, "variable_enum"), (FIXED, "fixed_enum")] {
            let before = encode(lib, shape, READ);
            for (op, operation) in [(READ, "read_match"), (UPDATE, "update"), (SWITCH, "switch")] {
                let result = vm.process_and_validate_instruction(
                    &Instruction {
                        program_id: owner,
                        accounts: vec![AccountMeta::new(state, false)],
                        data: vec![lib, shape, op, 1, 0],
                    },
                    &[(
                        state,
                        Account {
                            lamports: 100_000_000_000,
                            data: before.clone(),
                            owner,
                            ..Account::default()
                        },
                    )],
                    &[Check::success(), Check::inner_instruction_count(0)],
                );
                let checksum = match (shape, op) {
                    (VARIABLE, READ) => LABEL.bytes().map(u64::from).sum::<u64>(),
                    (FIXED, READ) => AMOUNT,
                    _ => 0,
                };
                assert_eq!(
                    result.return_data,
                    checksum.to_le_bytes(),
                    "{name} {workload} {operation}"
                );
                let account = result.get_account(&state).unwrap();
                assert_eq!(account.owner, owner);
                assert_eq!(account.lamports, 100_000_000_000);
                assert_eq!(
                    account.data,
                    encode(lib, shape, op),
                    "{name} {workload} {operation}"
                );
                let row = json!({
                    "arch": arch, "lib": name, "workload": workload, "op": operation,
                    "status": "ok", "whole_cu": result.compute_units_consumed,
                    "before_bytes": before.len(), "after_bytes": account.data.len(),
                    "checksum": checksum,
                });
                println!("{row}");
                rows.push(row);
            }
        }
    }
    std::fs::write(dest, serde_json::to_string_pretty(&rows).unwrap() + "\n").unwrap();
}
