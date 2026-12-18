//! SBF enum compute rows with exact state and checksum assertions on Blubber v0.5.

#![forbid(unsafe_code)]

use blubber::prelude::*;
use blubber_cu_fixture_enums::{
    wide_init, wide_items, OrderBook, OrderBookInit, OrderStateInit, Route, RouteRoot,
    RouteRootInit, Routes, RoutesInit, WideAccount,
};
use mollusk_svm::{result::Check, Mollusk};
use solana_account::Account;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;

const OWNER: Pubkey = Pubkey::new_from_array([7; 32]);
const STATE: Pubkey = Pubkey::new_from_array([8; 32]);

enum Order<'a> {
    Open,
    Filled(u64),
    Queued(&'a [u64]),
}

fn book(primary: Order<'_>, map_bids: &[u64]) -> Vec<u8> {
    let mut bytes = vec![0; 256];
    let orders = [(4, queued(map_bids)), (8, OrderStateInit::Open)];
    let primary = match primary {
        Order::Open => OrderStateInit::Open,
        Order::Filled(quantity) => OrderStateInit::Filled(quantity),
        Order::Queued(bids) => queued(bids),
    };
    let used = OrderBook::init(
        &mut bytes,
        OrderBookInit {
            primary,
            orders: &orders,
        },
    )
    .unwrap();
    bytes.truncate(used as usize);
    bytes
}

fn queued(bids: &[u64]) -> OrderStateInit<'_> {
    OrderStateInit::Queued {
        id: 91,
        note: "resting",
        bids,
    }
}

fn paired_route() -> Route {
    Route::Pair {
        from: Pubkey::new_from_array([5; 32]),
        to: Pubkey::new_from_array([7; 32]),
    }
}

fn routes(list: Route, map: Route) -> Vec<u8> {
    let mut bytes = vec![0; 512];
    let used = Routes::init(
        &mut bytes,
        RoutesInit {
            list: &[list, paired_route()],
            map: &[(4, map), (8, paired_route())],
        },
    )
    .unwrap();
    bytes.truncate(used as usize);
    bytes
}

fn scalar(value: Route) -> Vec<u8> {
    let mut bytes = vec![0; 12 + Route::SIZE as usize];
    let used = RouteRoot::init(&mut bytes, RouteRootInit { route: value }).unwrap();
    bytes.truncate(used as usize);
    bytes
}

fn active_bytes(bytes: &[u8]) -> &[u8] {
    let used = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    &bytes[..used]
}

fn execute(vm: &Mollusk, label: &str, op: u8, before: &[u8], checksum: u64) -> Vec<u8> {
    let result = vm.process_and_validate_instruction(
        &Instruction {
            program_id: OWNER,
            accounts: vec![AccountMeta::new(STATE, false)],
            data: vec![op],
        },
        &[(
            STATE,
            Account {
                lamports: 1_000_000_000,
                data: before.to_vec(),
                owner: OWNER,
                ..Account::default()
            },
        )],
        &[Check::success(), Check::inner_instruction_count(0)],
    );
    assert_eq!(result.return_data, checksum.to_le_bytes(), "{label}");
    let account = result.get_account(&STATE).unwrap();
    assert_eq!(account.owner, OWNER, "{label}");
    assert_eq!(account.lamports, 1_000_000_000, "{label}");
    println!("enum {label}: {} CU", result.compute_units_consumed);
    account.data.clone()
}

#[test]
fn variable_enum_rows() {
    let vm = Mollusk::new(&OWNER, "blubber_cu_fixture_enums");
    let bids = &[100, 105];
    let pushed = &[100, 105, 120];
    let open = book(Order::Open, bids);
    let filled = book(Order::Filled(250), bids);
    let resting = book(Order::Queued(bids), bids);

    let all = 91 + "resting".bytes().map(u64::from).sum::<u64>() + 100 + 105;
    for (label, op, initial, checksum) in [
        ("read_unit", 0, &open, 0),
        ("read_tuple", 0, &filled, 250),
        ("read_one", 0, &resting, 91),
        ("read_all", 1, &resting, all),
    ] {
        assert_eq!(execute(&vm, label, op, initial, checksum), *initial);
    }
    let new_filled = book(Order::Filled(190), bids);
    let pushed_primary = book(Order::Queued(pushed), bids);
    let pushed_map = book(Order::Queued(bids), pushed);
    for (label, op, before, after) in [
        ("set_equal", 2, &filled, &new_filled),
        ("set_grow", 3, &filled, &resting),
        ("set_shrink", 4, &resting, &new_filled),
        ("unit_to_payload", 5, &open, &filled),
        ("payload_to_unit", 6, &filled, &open),
        ("project_push", 7, &resting, &pushed_primary),
        ("map_project_push", 8, &resting, &pushed_map),
    ] {
        let actual = execute(&vm, label, op, before, 0);
        assert_eq!(active_bytes(&actual), after.as_slice(), "{label}");
        OrderBook::read(&actual).unwrap().validate().unwrap();
    }
}

#[test]
fn fixed_enum_rows() {
    let vm = Mollusk::new(&OWNER, "blubber_cu_fixture_enums");
    let pair = paired_route();
    let opaque = Route::Bytes([9; 64]);
    let both = routes(pair, opaque);
    let standalone = scalar(pair);
    assert_eq!(Route::SIZE, 65);

    for (label, op, before, checksum) in [
        ("fixed_list_read", 9, &both, 12),
        ("fixed_map_read", 10, &both, 9),
        ("fixed_root_read", 11, &standalone, 12),
    ] {
        assert_eq!(execute(&vm, label, op, before, checksum), *before);
    }
    assert_eq!(
        execute(&vm, "fixed_list_switch", 12, &both, 0),
        routes(opaque, opaque)
    );
    let mapped = routes(opaque, pair);
    assert_eq!(
        execute(&vm, "fixed_map_switch", 13, &mapped, 0),
        routes(opaque, opaque)
    );
    let root = execute(&vm, "fixed_root_switch", 14, &standalone, 0);
    assert_eq!(root, scalar(opaque));
    assert_eq!(RouteRoot::read(&root).unwrap().route().unwrap(), opaque);
}

#[test]
fn wide_enum_dispatch() {
    let vm = Mollusk::new(&OWNER, "blubber_cu_fixture_enums");
    for (last, label, first) in [
        (false, "wide_arm_0", "first"),
        (true, "wide_arm_31", "last"),
    ] {
        let mut bytes = vec![0; 128];
        let used = WideAccount::init(&mut bytes, wide_init(last)).unwrap();
        bytes.truncate(used as usize);
        let actual = execute(&vm, label, 15, &bytes, 0);
        let loaded = WideAccount::read(&actual).unwrap();
        loaded.validate().unwrap();
        let items = wide_items(loaded).unwrap();
        assert_eq!(
            items.iter().collect::<blubber::Result<Vec<_>>>().unwrap(),
            [first, "after"]
        );
    }
}
