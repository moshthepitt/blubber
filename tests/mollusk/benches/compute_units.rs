//! Fresh uninstrumented instruction totals; every result is checked for correctness.
#![forbid(unsafe_code)]

use blubber::Schema;
use blubber_cu_fixture::{key, schemas::*, text};
use mollusk_svm::{result::Check, Mollusk};
use mollusk_svm_bencher::MolluskComputeUnitBencher;
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;
use solana_sdk_ids::system_program::ID as SYSTEM;

#[path = "../fixtures/invocation_boundaries.rs"]
mod invocation_boundaries;
#[path = "support/lease.rs"]
mod lease;
#[path = "support/matrix.rs"]
mod matrix;
#[path = "../fixtures/runtime_report.rs"]
mod runtime_report;
#[path = "../fixtures/runtime_sequences.rs"]
mod runtime_sequences;

#[path = "support/entry_combinators.rs"]
mod entry_combinators;

#[path = "support/traversal.rs"]
mod traversal;

const OWNER: Pubkey = Pubkey::new_from_array([7; 32]);
const STATE: Pubkey = Pubkey::new_from_array([8; 32]);
const PAYER: Pubkey = Pubkey::new_from_array([9; 32]);

fn encode<S: Schema>(init: S::Init<'_>, discriminator: [u8; 8]) -> Vec<u8> {
    let used = 12 + S::measure(&init).unwrap() as usize;
    let mut bytes = vec![0; used];
    bytes[..8].copy_from_slice(&discriminator);
    bytes[8..12].copy_from_slice(&(used as u32).to_le_bytes());
    S::encode(&init, &mut bytes[12..]);
    bytes
}

fn fixture(op: u8) -> Vec<u8> {
    match op {
        0 => encode::<Number>(NumberInit { value: 0 }, Number::DISCRIMINATOR),
        1..=3 => encode::<Text>(TextInit { value: "original" }, Text::DISCRIMINATOR),
        4 => encode::<Numbers>(
            NumbersInit {
                value: &(0..100).collect::<Vec<_>>(),
            },
            Numbers::DISCRIMINATOR,
        ),
        _ => {
            let items: Vec<_> = (1..=100)
                .map(|i| {
                    let mut bytes = [i * 2; 32];
                    if op == 8 || op == 12 {
                        bytes = [42; 32];
                        bytes[31] = i * 2;
                    }
                    (Pubkey::new_from_array(bytes), u64::from(i))
                })
                .collect();
            if op < 9 {
                encode::<PublicKeyMap>(
                    PublicKeyMapInit { value: &items },
                    PublicKeyMap::DISCRIMINATOR,
                )
            } else {
                encode::<AddressMap>(AddressMapInit { value: &items }, AddressMap::DISCRIMINATOR)
            }
        }
    }
}

fn check(op: u8, bytes: &[u8]) {
    match op {
        0 => {
            let root = Number::load(bytes).unwrap();
            assert_eq!(root.value(), 123);
        }
        1..=3 => {
            let root = Text::load(bytes).unwrap();
            assert_eq!(root.value(), text(op));
        }
        4 => {
            let root = Numbers::load(bytes).unwrap();
            assert_eq!(root.value().len(), 101);
            for i in 0..=100 {
                assert_eq!(root.value().get(i), Some(i as u64));
            }
        }
        5..=8 => {
            let root = PublicKeyMap::load(bytes).unwrap();
            assert_eq!(root.value().len(), 101);
            for i in 1..=100u8 {
                let mut bytes = [i * 2; 32];
                if op == 8 {
                    bytes = [42; 32];
                    bytes[31] = i * 2;
                }
                assert_eq!(
                    root.value().get(&Pubkey::new_from_array(bytes)),
                    Some(u64::from(i))
                );
            }
            assert_eq!(
                root.value().get(&Pubkey::new_from_array(key(op - 5))),
                Some(123)
            );
        }
        _ => {
            let root = AddressMap::load(bytes).unwrap();
            assert_eq!(root.value().len(), 101);
            for i in 1..=100u8 {
                let mut bytes = [i * 2; 32];
                if op == 12 {
                    bytes = [42; 32];
                    bytes[31] = i * 2;
                }
                assert_eq!(
                    root.value().get(&pinocchio::Address::new_from_array(bytes)),
                    Some(u64::from(i))
                );
            }
            assert_eq!(
                root.value()
                    .get(&pinocchio::Address::new_from_array(key(op - 9))),
                Some(123)
            );
        }
    }
}

fn account(data: Vec<u8>) -> Account {
    Account {
        lamports: 100_000_000_000,
        data,
        owner: OWNER,
        executable: false,
        rent_epoch: 0,
    }
}

fn measured_stages(messages: &[String]) -> [u64; 5] {
    let mut marker = None;
    let mut readings = std::collections::BTreeMap::new();
    for line in messages {
        if line.contains("0x4355,") {
            let value = line.split(',').nth(1).unwrap().trim();
            marker = Some(u8::from_str_radix(value.trim_start_matches("0x"), 16).unwrap());
        }
        if line.contains("Program consumption:") {
            if let Some(id) = marker.take() {
                let remaining = line
                    .split_whitespace()
                    .nth(2)
                    .unwrap()
                    .parse::<u64>()
                    .unwrap();
                assert!(readings.insert(id, remaining).is_none());
            }
        }
    }
    assert_eq!(readings.len(), 7, "complete marker inventory");
    let calibration = readings[&10] - readings[&11];
    let stage = |a, b| readings[&a] - readings[&b] - calibration;
    [
        stage(0, 1),
        stage(1, 2),
        stage(2, 3),
        stage(3, 4),
        calibration,
    ]
}

fn ceiling_store() -> Option<&'static str> {
    static STORE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    STORE
        .get_or_init(|| {
            std::env::var_os("BLUBBER_CEILINGS_PATH").map(|path| {
                std::fs::read_to_string(&path).unwrap_or_else(|error| {
                    panic!("Cannot read benchmark ceilings {path:?}: {error}")
                })
            })
        })
        .as_deref()
}

fn ceiling(name: &str) -> u64 {
    let Some(store) = ceiling_store() else {
        return u64::MAX;
    };
    let row = store.lines().skip(1).find_map(|line| {
        let mut cells = line.split('\t');
        let id = cells.next()?;
        let arch = cells.next()?;
        let value = cells.next()?;
        if id == name && arch == "all" {
            value.parse().ok()
        } else {
            None
        }
    });
    row.unwrap_or_else(|| panic!("Missing benchmark ceiling: {name}"))
}

fn apply_mainnet_features(vm: &mut Mollusk, path: &str) {
    use agave_feature_set::{FeatureSet, FEATURE_NAMES};
    use solana_svm_feature_set::SVMFeatureSet;
    use std::collections::{BTreeMap, BTreeSet};

    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("Cannot read mainnet features {path}: {error}"));
    let mut context_slot: Option<u64> = None;
    let mut tsv_expected: BTreeMap<&str, bool> = BTreeMap::new();
    let mut seen_ids: BTreeSet<Pubkey> = BTreeSet::new();
    let mut fs = FeatureSet::default();
    let mut header_seen = false;

    for (line_no, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix('#') {
            if let Some(slot_str) = comment.trim().strip_prefix("mainnet_context_slot=") {
                let parsed = slot_str.parse::<u64>().unwrap_or_else(|error| {
                    panic!("Invalid mainnet_context_slot {slot_str:?} in {path}: {error}")
                });
                assert!(
                    context_slot.replace(parsed).is_none(),
                    "Duplicate mainnet_context_slot header in {path}"
                );
            }
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(
            cols.len(),
            4,
            "line {}: expected 4 TSV columns",
            line_no + 1
        );
        if !header_seen {
            assert_eq!(
                cols,
                ["field", "feature_id", "mainnet_status", "activation_slot"]
            );
            header_seen = true;
            continue;
        }
        let ctx_slot = context_slot.unwrap_or_else(|| {
            panic!("Missing `# mainnet_context_slot=<slot>` header before rows in {path}")
        });
        let (field, id_str, status, slot_str) = (cols[0], cols[1], cols[2], cols[3]);
        assert!(
            !tsv_expected.contains_key(field),
            "duplicate mainnet feature field: {field}"
        );
        let id: Pubkey = id_str.parse().unwrap_or_else(|error| {
            panic!("invalid feature_id {id_str:?} for {field} in {path}: {error}")
        });
        assert!(
            seen_ids.insert(id),
            "duplicate feature_id {id} (at field {field}) in {path}"
        );
        assert!(
            FEATURE_NAMES.contains_key(&id),
            "unknown feature_id {id} for {field} not in agave_feature_set::FEATURE_NAMES"
        );
        let enabled = match status {
            "active" => {
                let slot = slot_str.parse::<u64>().unwrap_or_else(|error| {
                    panic!(
                        "invalid activation slot {slot_str:?} for active feature {field}: {error}"
                    )
                });
                assert!(
                    slot <= ctx_slot,
                    "active feature {field} ({id}) slot {slot} exceeds mainnet_context_slot {ctx_slot}"
                );
                fs.activate(&id, slot);
                true
            }
            "inactive" | "pending" => {
                assert_eq!(
                    slot_str, "-",
                    "{status} feature {field} ({id}) must have activation_slot `-`, got {slot_str:?}"
                );
                false
            }
            other => panic!("unresolved mainnet_status for {field}: {other}"),
        };
        tsv_expected.insert(field, enabled);
    }
    assert!(header_seen, "Missing TSV header in {path}");

    let runtime = fs.runtime_features();
    vm.feature_set = runtime;

    macro_rules! check_svm_feature_set {
        ($derived:expr, $tsv:expr, $($field:ident),+ $(,)?) => {{
            let SVMFeatureSet { $($field,)+ } = $derived;
            let expected_fields = [$(stringify!($field)),+];
            for key in $tsv.keys() {
                assert!(
                    expected_fields.contains(key),
                    "unknown SVMFeatureSet field in {path}: {key}"
                );
            }
            $(
                let name = stringify!($field);
                let expected = *$tsv
                    .get(name)
                    .unwrap_or_else(|| panic!("missing SVMFeatureSet field in {path}: {name}"));
                assert_eq!(
                    $field, expected,
                    "SVMFeatureSet mismatch for {name}: derived={}, tsv={expected}",
                    $field
                );
            )+
        }};
    }

    check_svm_feature_set!(
        runtime,
        tsv_expected,
        move_precompile_verification_to_svm,
        virtual_address_space_adjustments,
        account_data_direct_mapping,
        enable_bpf_loader_set_authority_checked_ix,
        deplete_cu_meter_on_vm_failure,
        abort_on_invalid_curve,
        blake3_syscall_enabled,
        curve25519_syscall_enabled,
        disable_fees_sysvar,
        disable_sbpf_v0_execution,
        disable_sbpf_v0_v1_v2_deployment,
        enable_alt_bn128_compression_syscall,
        enable_alt_bn128_syscall,
        enable_big_mod_exp_syscall,
        enable_get_epoch_stake_syscall,
        enable_poseidon_syscall,
        get_sysvar_syscall_enabled,
        last_restart_slot_sysvar,
        reenable_sbpf_v0_execution,
        remaining_compute_units_syscall_enabled,
        remove_bpf_loader_incorrect_program_id,
        move_stake_and_move_lamports_ixs,
        deprecate_legacy_vote_ixs,
        simplify_alt_bn128_syscall_error_codes,
        fix_alt_bn128_multiplication_input_length,
        increase_tx_account_lock_limit,
        formalize_loaded_transaction_data_size,
        disable_zk_elgamal_proof_program,
        reenable_zk_elgamal_proof_program,
        delay_commission_updates,
        raise_cpi_nesting_limit_to_8,
        increase_cpi_account_info_limit,
        poseidon_enforce_padding,
        fix_alt_bn128_pairing_length_check,
        alt_bn128_little_endian,
        create_account_allow_prefund,
        bls_pubkey_management_in_vote_account,
        enable_alt_bn128_g2_syscalls,
        commission_rate_in_basis_points,
        custom_commission_collector,
        enable_bls12_381_syscall,
        block_revenue_sharing,
        vote_account_initialize_v2,
        direct_account_pointers_in_program_input,
        loader_v3_minimum_extend_program_size,
        enable_sha512_syscall,
        relax_post_exec_min_balance_check,
        define_ltds_fee_only_semantics,
        relax_fee_payer_constraint,
        loader_v3_set_program_data_to_elf_length,
        loaderv3_programdata_size_floor,
    );
}

pub(crate) fn configure_vm(vm: &mut Mollusk, debug: bool) {
    if let Ok(profile) = std::env::var("BLUBBER_FEATURE_PROFILE") {
        match profile.as_str() {
            "default" => {}
            "mainnet" => {
                let path = std::env::var("BLUBBER_MAINNET_FEATURES").unwrap_or_else(|_| {
                    format!(
                        "{}/../../benchmarks/data/mainnet-features-2026-11-23.tsv",
                        env!("CARGO_MANIFEST_DIR")
                    )
                });
                apply_mainnet_features(vm, &path);
                vm.program_cache = mollusk_svm::program::ProgramCache::new(
                    &vm.feature_set,
                    &vm.compute_budget,
                    debug,
                );
            }
            other => panic!("Unknown BLUBBER_FEATURE_PROFILE: {other}"),
        }
    }
    if let Ok(rate) = std::env::var("BLUBBER_RENT_LAMPORTS_PER_BYTE") {
        vm.sysvars.rent.lamports_per_byte = rate
            .parse::<u64>()
            .unwrap_or_else(|error| panic!("Invalid BLUBBER_RENT_LAMPORTS_PER_BYTE: {error}"));
    }
}

pub(crate) fn new_vm(program_id: &Pubkey, artifact: &str, debug: bool) -> Mollusk {
    if std::env::var("BLUBBER_FEATURE_PROFILE").ok().as_deref() == Some("mainnet") {
        let mut vm = Mollusk::default();
        configure_vm(&mut vm, debug);
        vm.add_program(program_id, artifact);
        vm
    } else {
        let mut vm = Mollusk::new_debuggable(program_id, artifact, debug);
        configure_vm(&mut vm, debug);
        vm
    }
}

fn main() {
    let _ = ceiling_store();
    if std::env::var_os("BLUBBER_ENTRY_COMBINATORS").is_some() {
        entry_combinators::run();
        return;
    }
    if std::env::var_os("BLUBBER_TRAVERSAL_ONLY").is_some() {
        traversal::run();
        return;
    }
    if std::env::var_os("BLUBBER_VALIDATION_ONLY").is_some() {
        matrix::run(std::env::var_os("BLUBBER_CU_METRICS").is_some());
        return;
    }
    let metrics = std::env::var_os("BLUBBER_CU_METRICS").is_some();
    let mut vm = Mollusk::default();
    vm.program_cache =
        mollusk_svm::program::ProgramCache::new(&vm.feature_set, &vm.compute_budget, false);
    configure_vm(&mut vm, false);
    vm.add_program(
        &OWNER,
        if metrics {
            "blubber_cu_fixture_metrics"
        } else {
            "blubber_cu_fixture"
        },
    );
    let cases = [
        "scalar",
        "string_same8",
        "string_grow32",
        "string_shrink1",
        "list100_push",
        "pubkey100_append",
        "pubkey100_middle",
        "pubkey100_front",
        "pubkey100_common_prefix",
        "address100_append",
        "address100_middle",
        "address100_front",
        "address100_common_prefix",
    ];
    if metrics {
        println!("case,open_cu,load_cu,typed_operation_cu,commit_cu,marker_calibration,instrumented_instruction_cu");
    } else {
        println!("case,whole_instruction_cu,before_len,after_len");
    }
    // Current whole-instruction caps, including E6 default headroom.
    // Exact typed maxima; rent-attributed map caps retain their existing limits.
    let mut scheduled = Vec::new();
    for (op, name) in cases.iter().enumerate() {
        let data = fixture(op as u8);
        let before = data.len();
        let ix = Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![op as u8],
        };
        if metrics {
            vm.logger = Some(Default::default());
        }
        let accounts = vec![(STATE, account(data))];
        let result = vm.process_and_validate_instruction(&ix, &accounts, &[Check::success()]);
        let after = &result.get_account(&STATE).unwrap().data;
        check(op as u8, after);
        if metrics {
            let stages =
                measured_stages(vm.logger.as_ref().unwrap().borrow().get_recorded_content());
            assert!(
                stages[2] <= ceiling(&format!("mollusk/{name}/typed")),
                "{name} typed-operation ceiling: {} > {}",
                stages[2],
                ceiling(&format!("mollusk/{name}/typed"))
            );
            println!(
                "{name},{},{},{},{},{},{}",
                stages[0],
                stages[1],
                stages[2],
                stages[3],
                stages[4],
                result.compute_units_consumed
            );
        } else {
            println!(
                "{name},{},{before},{}",
                result.compute_units_consumed,
                after.len()
            );
            assert!(
                result.compute_units_consumed <= ceiling(&format!("mollusk/{name}/whole")),
                "{name} non-regression ceiling"
            );
        }
        scheduled.push((*name, ix, accounts));
    }
    if metrics {
        matrix::run(true);
        lease::run(true, false);
        lease::run(true, true);
        return;
    }
    let mut data = Vec::new();
    for i in 0..100u32 {
        data.extend_from_slice(&(1000 + i).to_le_bytes());
    }
    let mut instruction = vec![22];
    for word in [0u32, 4, 100] {
        instruction.extend_from_slice(&word.to_le_bytes());
    }
    instruction.extend_from_slice(&1i64.to_le_bytes());
    instruction.extend_from_slice(&u32::MAX.to_le_bytes());
    let ix = Instruction {
        program_id: OWNER,
        accounts: vec![AccountMeta::new(STATE, false)],
        data: instruction,
    };
    let accounts = vec![(STATE, account(data))];
    let result = vm.process_and_validate_instruction(&ix, &accounts, &[Check::success()]);
    let after = &result.get_account(&STATE).unwrap().data;
    assert_eq!(after.len(), 400);
    for i in 0..100usize {
        assert_eq!(
            u32::from_le_bytes(after[i * 4..i * 4 + 4].try_into().unwrap()),
            1001 + i as u32
        );
    }
    assert!(
        result.compute_units_consumed <= ceiling("mollusk/patch100/whole"),
        "Patch100 both-pass kernel ceiling: {}",
        result.compute_units_consumed
    );
    println!("patch100,{},400,400", result.compute_units_consumed);
    scheduled.push(("patch100", ix, accounts));
    // Bencher success checks accompany the byte/value assertions above.
    let output = std::env::var("BLUBBER_BENCH_OUT")
        .unwrap_or_else(|_| format!("{}/../../.tmp/cu-bencher", env!("CARGO_MANIFEST_DIR")));
    for (op, name, ceiling) in [
        (
            0,
            "validated_scalar",
            ceiling("mollusk/validated_scalar/whole"),
        ),
        (
            1,
            "validated_string_same8",
            ceiling("mollusk/validated_string_same8/whole"),
        ),
    ] {
        let data = fixture(op);
        let before = data.len();
        let ix = Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![30 + op],
        };
        let result = vm.process_and_validate_instruction(
            &ix,
            &[(STATE, account(data))],
            &[Check::success()],
        );
        let after = &result.get_account(&STATE).unwrap().data;
        check(op, after);
        assert!(
            result.compute_units_consumed <= ceiling,
            "{name} validated ingress ceiling"
        );
        println!(
            "{name},{},{before},{}",
            result.compute_units_consumed,
            after.len()
        );
    }
    for (op, name) in [
        (40u8, "float_read"),
        (41u8, "float_equal_set"),
        (42u8, "float_list_element_set"),
        (43u8, "float_list_push"),
    ] {
        let data = match op {
            40 | 41 => {
                encode::<FloatValue>(FloatValueInit { value: 1.5 }, FloatValue::DISCRIMINATOR)
            }
            _ => encode::<FloatList>(
                FloatListInit {
                    value: &(0..100).map(|i| i as f64).collect::<Vec<_>>(),
                },
                FloatList::DISCRIMINATOR,
            ),
        };
        let before = data.len();
        let ix = Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, op != 40)],
            data: vec![op],
        };
        let result = vm.process_and_validate_instruction(
            &ix,
            &[(STATE, account(data))],
            &[Check::success()],
        );
        let after = &result.get_account(&STATE).unwrap().data;
        match op {
            40 => assert_eq!(FloatValue::load(after).unwrap().value(), 1.5),
            41 => assert_eq!(FloatValue::load(after).unwrap().value(), 42.5),
            42 => {
                let list = FloatList::load(after).unwrap();
                assert_eq!(list.value().len(), 100);
                assert_eq!(list.value().get(50), Some(99.25));
            }
            43 => {
                let list = FloatList::load(after).unwrap();
                assert_eq!(list.value().len(), 101);
                assert_eq!(list.value().get(100), Some(100.0));
            }
            _ => unreachable!(),
        }
        println!(
            "float_cu,{name},{},{before},{}",
            result.compute_units_consumed,
            after.len()
        );
    }
    let mut bencher = MolluskComputeUnitBencher::new(vm)
        .must_pass(true)
        .out_dir(&format!("{output}/fixtures"));
    for (name, ix, accounts) in &scheduled {
        bencher = bencher.bench((name, ix, accounts));
    }
    bencher.execute();

    lifecycle();
    v04_primitives_bench();

    let mut tour = Mollusk::default();
    tour.program_cache =
        mollusk_svm::program::ProgramCache::new(&tour.feature_set, &tour.compute_budget, false);
    configure_vm(&mut tour, false);
    tour.add_program(&OWNER, "blubber_demo");
    let init = blubber_demo::state::seed(PAYER);
    let data = encode::<blubber_demo::state::MyAccount>(
        init,
        blubber_demo::state::MyAccount::DISCRIMINATOR,
    );
    let before = data.len();
    let accounts = [
        (STATE, account(data)),
        (
            PAYER,
            Account::new_with_data(100_000_000_000, vec![], &SYSTEM),
        ),
        mollusk_svm::program::keyed_account_for_system_program(),
    ];
    let ix = Instruction {
        program_id: OWNER,
        accounts: vec![
            AccountMeta::new(STATE, false),
            AccountMeta::new(PAYER, true),
            AccountMeta::new_readonly(SYSTEM, false),
        ],
        data: vec![2],
    };
    let result = tour.process_and_validate_instruction(&ix, &accounts, &[Check::success()]);
    let after = &result.get_account(&STATE).unwrap().data;
    let root = blubber_demo::state::MyAccount::load(after).unwrap();
    assert_eq!(root.counter(), 1);
    println!(
        "tour,{},{before},{}",
        result.compute_units_consumed,
        after.len()
    );
    assert!(
        result.compute_units_consumed <= ceiling("mollusk/tour/whole"),
        "tour instruction ceiling"
    );
    if std::env::var_os("BLUBBER_RENT_REPORT").is_some() {
        let state_before = accounts[0].1.lamports;
        let state_after = result.get_account(&STATE).unwrap().lamports;
        let payer_before = accounts[1].1.lamports;
        let payer_after = result.get_account(&PAYER).unwrap().lamports;
        eprintln!(
            "rent_detail,tour,{},{},{state_before},{state_after},{payer_before},{payer_after},0,0",
            result.compute_units_consumed, tour.sysvars.rent.lamports_per_byte
        );
    }
    matrix::run(false);
    matrix::run_extended();
    for profile in 0..3 {
        let mut vm = Mollusk::default();
        vm.feature_set.virtual_address_space_adjustments = profile != 0;
        vm.feature_set.account_data_direct_mapping = profile == 2;
        vm.program_cache =
            mollusk_svm::program::ProgramCache::new(&vm.feature_set, &vm.compute_budget, false);
        vm.add_program(&OWNER, "blubber_cu_matrix");
        runtime_sequences::depth_eight_grow_shrink_regrow_preserves_capacity_and_untouched_branches(
            &vm, profile, true,
        );
        runtime_sequences::all_scalar_codecs_and_fixed_options_match_independent_encoding(
            &vm, profile, true,
        );
    }
    invocation_boundaries::fresh_top_level_windows_accumulate_in_one_transaction(true);
    invocation_boundaries::cpi_return_obeys_the_callers_original_window(true);
    invocation_boundaries::later_instruction_failure_reverts_commits_and_system_transfers(true);
    invocation_boundaries::prepaid_requires_funding_before_commit_even_when_bank_rent_is_deferred(
        true,
    );
    invocation_boundaries::signed_aggregate_growth_is_twenty_mib_and_shrink_restores_budget(true);
    invocation_boundaries::duplicate_metas_merge_privileges_and_share_genuine_guard_exclusion(true);
    lease::run(false, false);
    lease::run(false, true);
    MolluskComputeUnitBencher::new(tour)
        .bench(("tour", &ix, &accounts))
        .must_pass(true)
        .out_dir(&format!("{output}/tour"))
        .execute();
}

// Raw lease instructions isolate resize/funding from typed operation costs.
// Rent-only measurements use the same result checks.
// Their SBF dispatcher asserts close/release, receipts and actual physical size.
fn lifecycle() {
    const INITIAL: usize = 128;
    const RECIPIENT: Pubkey = Pubkey::new_from_array([10; 32]);
    let mut vm = Mollusk::default();
    configure_vm(&mut vm, false);
    vm.add_program(&OWNER, "blubber_borrow_resize");
    for (name, used, reserve, top_up, refund, ceiling) in [
        (
            "lease_prepaid_same",
            INITIAL,
            0u32,
            false,
            false,
            ceiling("mollusk/lease_prepaid_same/whole"),
        ),
        (
            "lease_topup_grow200",
            INITIAL + 200,
            0,
            true,
            false,
            ceiling("mollusk/lease_topup_grow200/whole"),
        ),
        (
            "lease_refund_shrink64",
            64,
            0,
            false,
            true,
            ceiling("mollusk/lease_refund_shrink64/whole"),
        ),
        (
            "lease_retained32",
            INITIAL,
            32,
            true,
            false,
            ceiling("mollusk/lease_retained32/whole"),
        ),
    ] {
        let mut data = vec![0; INITIAL];
        data[..8].copy_from_slice(b"LEASE001");
        data[8..12].copy_from_slice(&(INITIAL as u32).to_le_bytes());
        let mut state = account(data);
        state.lamports = vm.sysvars.rent.minimum_balance(INITIAL);
        let recipient = Account::new_with_data(vm.sysvars.rent.minimum_balance(0), vec![], &SYSTEM);
        let mut ix_data = vec![40, 0, u8::from(top_up), u8::from(refund), 0];
        ix_data.extend_from_slice(&(used as u32).to_le_bytes());
        ix_data.extend_from_slice(&reserve.to_le_bytes());
        ix_data.push(0);
        let ix = Instruction {
            program_id: OWNER,
            accounts: vec![
                AccountMeta::new(STATE, false),
                AccountMeta::new(PAYER, true),
                AccountMeta::new_readonly(SYSTEM, false),
                AccountMeta::new(RECIPIENT, false),
            ],
            data: ix_data,
        };
        let final_len = used + reserve as usize;
        let before_balance = state.lamports;
        let final_minimum = vm.sysvars.rent.minimum_balance(final_len);
        let topped_up = final_minimum.saturating_sub(before_balance);
        let refunded = if refund {
            before_balance.saturating_sub(final_minimum)
        } else {
            0
        };
        let result = vm.process_and_validate_instruction(
            &ix,
            &[
                (STATE, state),
                (
                    PAYER,
                    Account::new_with_data(100_000_000_000, vec![], &SYSTEM),
                ),
                mollusk_svm::program::keyed_account_for_system_program(),
                (RECIPIENT, recipient.clone()),
            ],
            &[
                Check::success(),
                Check::inner_instruction_count(usize::from(topped_up != 0)),
            ],
        );
        let state = result.get_account(&STATE).unwrap();
        assert_eq!(state.data.len(), final_len);
        assert_eq!(state.data[12], 42);
        assert_eq!(state.lamports, before_balance + topped_up - refunded);
        assert_eq!(
            result.get_account(&PAYER).unwrap().lamports,
            100_000_000_000 - topped_up
        );
        assert_eq!(
            result.get_account(&RECIPIENT).unwrap().lamports,
            recipient.lamports + refunded
        );
        assert!(
            result.compute_units_consumed <= ceiling,
            "{name} lifecycle ceiling"
        );
        if std::env::var_os("BLUBBER_RENT_REPORT").is_some() {
            eprintln!(
                "rent_detail,{name},{},{},{before_balance},{},{},{},{topped_up},{refunded}",
                result.compute_units_consumed,
                vm.sysvars.rent.lamports_per_byte,
                state.lamports,
                100_000_000_000u64,
                result.get_account(&PAYER).unwrap().lamports
            );
        }
        println!(
            "{name},{},{INITIAL},{final_len}",
            result.compute_units_consumed
        );
    }
}

fn v04_primitives_bench() {
    use blubber_cu_fixture::v04_primitives::{
        MultiU64Map, MultiU64MapInit, PrefixMap, PrefixMapInit, U64Map, U64MapInit, OPCODE,
    };

    let vm = new_vm(&OWNER, "blubber_cu_matrix", false);
    let map_entries: Vec<(u64, u64)> = (0..1000u64).map(|i| (i * 2, i)).collect();
    let list_entries: Vec<u64> = (0..1000u64).collect();
    let upper_str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ012345ABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
    let lower_str = "abcdefghijklmnopqrstuvwxyz012345abcdefghijklmnopqrstuvwxyz012345";

    let cases: [(u8, &str, Vec<u8>, bool); 12] = [
        (
            0,
            "map1000_extend_sorted_k1",
            encode::<U64Map>(
                U64MapInit {
                    value: &map_entries,
                },
                U64Map::DISCRIMINATOR,
            ),
            true,
        ),
        (
            1,
            "map1000_remove_sorted_k1",
            encode::<U64Map>(
                U64MapInit {
                    value: &map_entries,
                },
                U64Map::DISCRIMINATOR,
            ),
            true,
        ),
        (
            2,
            "map1000_extend_sorted_empty",
            encode::<U64Map>(
                U64MapInit {
                    value: &map_entries,
                },
                U64Map::DISCRIMINATOR,
            ),
            true,
        ),
        (
            3,
            "map1000_remove_sorted_empty",
            encode::<U64Map>(
                U64MapInit {
                    value: &map_entries,
                },
                U64Map::DISCRIMINATOR,
            ),
            true,
        ),
        (
            4,
            "map1000_pop_last_n10",
            encode::<U64Map>(
                U64MapInit {
                    value: &map_entries,
                },
                U64Map::DISCRIMINATOR,
            ),
            true,
        ),
        (
            5,
            "map1000_pop_first_n10",
            encode::<U64Map>(
                U64MapInit {
                    value: &map_entries,
                },
                U64Map::DISCRIMINATOR,
            ),
            true,
        ),
        (
            6,
            "map1000_fixed_mut_get_set",
            encode::<U64Map>(
                U64MapInit {
                    value: &map_entries,
                },
                U64Map::DISCRIMINATOR,
            ),
            true,
        ),
        (
            7,
            "list1000_swap_remove_mid",
            encode::<Numbers>(
                NumbersInit {
                    value: &list_entries,
                },
                Numbers::DISCRIMINATOR,
            ),
            true,
        ),
        (
            8,
            "list1000_fixed_mut_set",
            encode::<Numbers>(
                NumbersInit {
                    value: &list_entries,
                },
                Numbers::DISCRIMINATOR,
            ),
            true,
        ),
        (
            9,
            "prefix1000_load_fixed",
            encode::<PrefixMap>(
                PrefixMapInit {
                    header: 42,
                    tail: &map_entries,
                },
                PrefixMap::DISCRIMINATOR,
            ),
            false,
        ),
        (
            10,
            "str64_as_str_mut",
            encode::<Text>(TextInit { value: upper_str }, Text::DISCRIMINATOR),
            true,
        ),
        (
            11,
            "multimap1000_remove_sorted_k1",
            encode::<MultiU64Map>(
                MultiU64MapInit {
                    a: &map_entries,
                    b: &[(1, 10), (2, 20)],
                },
                MultiU64Map::DISCRIMINATOR,
            ),
            true,
        ),
    ];

    for (sub_op, name, data, writable) in cases {
        let before = data.len();
        let meta = if writable {
            AccountMeta::new(STATE, false)
        } else {
            AccountMeta::new_readonly(STATE, false)
        };
        let ix = Instruction {
            program_id: OWNER,
            accounts: vec![meta],
            data: vec![OPCODE, sub_op],
        };
        let result = vm.process_and_validate_instruction(
            &ix,
            &[(STATE, account(data))],
            &[Check::success(), Check::inner_instruction_count(0)],
        );
        let after = &result.get_account(&STATE).unwrap().data;
        match sub_op {
            0 => {
                let root = U64Map::load(after).unwrap();
                assert_eq!(root.value().len(), 1001);
                assert_eq!(root.value().get(&2000), Some(9999));
                assert_eq!(root.value().get(&1998), Some(999));
            }
            1 => {
                let root = U64Map::load(after).unwrap();
                assert_eq!(root.value().len(), 999);
                assert_eq!(root.value().get(&1998), None);
                assert_eq!(root.value().get(&1996), Some(998));
            }
            2 | 3 => {
                let root = U64Map::load(after).unwrap();
                assert_eq!(root.value().len(), 1000);
                assert_eq!(root.value().get(&0), Some(0));
                assert_eq!(root.value().get(&1998), Some(999));
            }
            4 => {
                let root = U64Map::load(after).unwrap();
                assert_eq!(root.value().len(), 990);
                assert_eq!(root.value().get(&1978), Some(989));
                assert_eq!(root.value().get(&1980), None);
            }
            5 => {
                let root = U64Map::load(after).unwrap();
                assert_eq!(root.value().len(), 990);
                assert_eq!(root.value().get(&18), None);
                assert_eq!(root.value().get(&20), Some(10));
                assert_eq!(root.value().get(&1998), Some(999));
            }
            6 => {
                let root = U64Map::load(after).unwrap();
                assert_eq!(root.value().len(), 1000);
                assert_eq!(root.value().get(&1000), Some(501));
            }
            7 => {
                let root = Numbers::load(after).unwrap();
                assert_eq!(root.value().len(), 999);
                assert_eq!(root.value().get(500), Some(999));
                assert_eq!(root.value().get(998), Some(998));
            }
            8 => {
                let root = Numbers::load(after).unwrap();
                assert_eq!(root.value().len(), 1000);
                assert_eq!(root.value().get(500), Some(7777));
            }
            9 => {
                let prefix = PrefixMap::load_fixed_prefix(after).unwrap();
                assert_eq!(prefix.header(), 42);
            }
            10 => {
                let root = Text::load(after).unwrap();
                assert_eq!(root.value(), lower_str);
            }
            11 => {
                let root = MultiU64Map::load(after).unwrap();
                assert_eq!(root.a().len(), 999);
                assert_eq!(root.a().get(&1998), None);
                assert_eq!(root.a().get(&1996), Some(998));
                assert_eq!(root.b().len(), 2);
                assert_eq!(root.b().get(&1), Some(10));
                assert_eq!(root.b().get(&2), Some(20));
            }
            _ => unreachable!(),
        }
        println!(
            "{name},{},{before},{}",
            result.compute_units_consumed,
            after.len()
        );
    }
}
