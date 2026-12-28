//! Host/SBF canonical Identity v2 WireDescriptor digests.
#![forbid(unsafe_code)]

use blubber_cu_fixture::digests;
use mollusk_svm::{result::Check, Mollusk};
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;

#[test]
fn every_representative_schema_has_the_same_digest_on_host_and_sbf() {
    let owner = Pubkey::new_from_array([7; 32]);
    let state = Pubkey::new_from_array([8; 32]);
    let mut vm = Mollusk::default();
    let artifact =
        std::env::var("BLUBBER_DIGEST_ARTIFACT").unwrap_or_else(|_| "blubber_cu_fixture".into());
    vm.add_program(&owner, &artifact);
    for index in 0..digests::count() {
        let (name, desc) = digests::table(index).unwrap();
        for seed in [0, 1, 0x99, 0xff] {
            let accounts = [(
                state,
                Account {
                    lamports: 1_000_000_000,
                    data: vec![0; 8],
                    owner,
                    executable: false,
                    rent_epoch: 0,
                },
            )];
            let ix = Instruction {
                program_id: owner,
                accounts: vec![AccountMeta::new(state, false)],
                data: vec![20, index as u8, seed],
            };
            let result = vm.process_and_validate_instruction(&ix, &accounts, &[Check::success()]);
            assert_eq!(
                result.get_account(&state).unwrap().data,
                digests::digest(desc, seed).to_le_bytes(),
                "{name}; seed {seed}"
            );
            assert_eq!(
                result.get_account(&state).unwrap().lamports,
                accounts[0].1.lamports
            );
        }
    }
}
