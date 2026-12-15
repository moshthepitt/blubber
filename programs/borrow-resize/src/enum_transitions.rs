//! SBF enum transition suite covering create, unit/tuple/named transitions,
//! enum-in-map growth with following sibling, forced re-lease, and fixed overwrite.

use blubber::raw::Backend as _;
use blubber::{
    pinocchio::{Funding, Headroom, ReadStore, Store},
    List, Map, Str,
};
#[cfg(feature = "alloc")]
use blubber::{ReadStorage, WriteStorage};
use pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};

#[blubber::schema]
#[repr(u8)]
enum OrderState {
    Idle = 0,
    Queued(u64) = 1,
    Filled { note: Str, fills: List<u64> } = 255,
}

#[derive(Clone, Copy, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
enum Side {
    Bid(u16) = 3,
    Ask { price: u16 } = 9,
}

#[blubber::schema(account, discriminator = [69, 78, 85, 77, 84, 82, 78, 49])]
struct EnumBook {
    side: Side,
    state: OrderState,
    orders: Map<u8, OrderState>,
    sibling: Str,
}

const FINAL_LEN: u32 = 261;

#[inline(never)]
pub(super) fn run_headroom(id: &Address, accounts: &mut [AccountView]) -> ProgramResult {
    let account = accounts
        .first_mut()
        .ok_or(ProgramError::NotEnoughAccountKeys)?;
    let opening = account.data_len();
    assert!(opening < FINAL_LEN as usize);
    let mut store = Store::new_with_headroom(account, id, Funding::Prepaid, Headroom::UpTo(512))?;
    execute_suite(&mut store, opening)?;
    drop(store);
    verify_committed(account, id)
}

#[cfg(feature = "alloc")]
#[inline(never)]
pub(super) fn run_on_demand(id: &Address, accounts: &mut [AccountView]) -> ProgramResult {
    let account = accounts
        .first_mut()
        .ok_or(ProgramError::NotEnoughAccountKeys)?;
    let opening = account.data_len();
    assert!(opening < FINAL_LEN as usize);
    let mut store = Store::new_with_headroom(account, id, Funding::Prepaid, Headroom::OnDemand)?;
    assert_eq!(store.storage_len(), opening);
    execute_suite(&mut store, opening)?;
    assert!(store.is_closed());
    drop(store);
    verify_committed(account, id)
}

#[inline(never)]
fn execute_suite(store: &mut Store<'_>, opening: usize) -> ProgramResult {
    store.bytes_mut().fill(0);
    let mut root = init_book(store)?;
    step_state_to_queued(&mut root)?;
    step_state_to_filled(&mut root)?;
    step_state_shrink_and_final(&mut root)?;
    step_map_set_filled(&mut root)?;
    step_map_grow_filled(&mut root)?;
    step_check_siblings(&root)?;
    step_overwrite_fixed(&mut root)?;
    root.validate()?;
    assert!(root.used_len() > opening as u32);
    root.shrink_to_fit()?;
    let receipt = root.commit()?;
    assert_eq!(receipt.used_len, FINAL_LEN);
    assert_eq!(receipt.storage_len, FINAL_LEN);
    Ok(())
}

#[inline(never)]
fn init_book<'a>(store: &'a mut Store<'_>) -> blubber::Result<EnumBookMut<'a>> {
    EnumBook::initialize(
        store,
        EnumBookInit {
            side: Side::Bid(100),
            state: OrderStateInit::Idle,
            orders: &[(1, OrderStateInit::Idle), (2, OrderStateInit::Queued(777))],
            sibling: "tail-ok",
        },
    )
}

#[inline(never)]
fn step_state_to_queued(root: &mut EnumBookMut<'_>) -> blubber::Result<()> {
    assert!(root.state_mut().is_idle()?);
    root.state_mut().set(OrderStateInit::Queued(42))?;
    let mut state = root.state_mut();
    state.queued_mut()?.set(99)?;
    assert!(matches!(root.try_state()?, OrderStateRef::Queued(99)));
    Ok(())
}

#[inline(never)]
fn step_state_to_filled(root: &mut EnumBookMut<'_>) -> blubber::Result<()> {
    root.state_mut().set(OrderStateInit::Filled {
        note: "init",
        fills: &[1, 2],
    })?;
    {
        let mut state = root.state_mut();
        let mut filled = state.filled_mut()?;
        filled.reborrow().note_mut().push_str("_grown")?;
        filled.fills_mut().push(3)?;
    }
    if let OrderStateRef::Filled(filled) = root.try_state()? {
        assert_eq!(filled.try_note()?, "init_grown");
        assert_eq!(filled.try_fills()?.try_len()?, 3);
        assert_eq!(filled.try_fills()?.try_get(2)?, Some(3));
        Ok(())
    } else {
        Err(blubber::ErrorKind::WrongVariant.into())
    }
}

#[inline(never)]
fn step_state_shrink_and_final(root: &mut EnumBookMut<'_>) -> blubber::Result<()> {
    root.state_mut().set(OrderStateInit::Queued(1234))?;
    assert!(matches!(root.try_state()?, OrderStateRef::Queued(1234)));
    root.state_mut().set(OrderStateInit::Idle)?;
    assert!(root.state_mut().is_idle()?);
    root.state_mut().set(OrderStateInit::Filled {
        note: "final",
        fills: &[7, 8],
    })
}

#[inline(never)]
fn step_map_set_filled(root: &mut EnumBookMut<'_>) -> blubber::Result<()> {
    let mut orders = root.orders_mut();
    let mut entry = orders.get_mut(&1)?.ok_or(blubber::ErrorKind::MissingKey)?;
    assert!(entry.is_idle()?);
    entry.set(OrderStateInit::Filled {
        note: "map-payload-grown-past-initial-storage-capacity-for-release",
        fills: &[10, 20, 30, 40, 50, 60, 70, 80],
    })
}

#[inline(never)]
fn step_map_grow_filled(root: &mut EnumBookMut<'_>) -> blubber::Result<()> {
    let mut orders = root.orders_mut();
    let mut entry = orders.get_mut(&1)?.ok_or(blubber::ErrorKind::MissingKey)?;
    let mut filled = entry.filled_mut()?;
    filled
        .reborrow()
        .note_mut()
        .push_str("-second-growth-forcing-another-release")?;
    filled.fills_mut().push(90)
}

#[inline(never)]
fn step_check_siblings(root: &EnumBookMut<'_>) -> blubber::Result<()> {
    assert!(matches!(
        root.try_orders()?.try_get(&2)?,
        Some(OrderStateRef::Queued(777))
    ));
    assert_eq!(root.try_sibling()?, "tail-ok");
    Ok(())
}

#[inline(never)]
fn step_overwrite_fixed(root: &mut EnumBookMut<'_>) -> blubber::Result<()> {
    assert!(root.try_side()? == Side::Bid(100));
    root.side_mut().set(Side::Ask { price: 250 })?;
    assert!(root.try_side()? == Side::Ask { price: 250 });
    root.side_mut().set(Side::Bid(512))?;
    assert!(root.try_side()? == Side::Bid(512));
    Ok(())
}

#[inline(never)]
fn verify_committed(account: &AccountView, id: &Address) -> ProgramResult {
    assert_eq!(account.data_len(), FINAL_LEN as usize);
    let read_store = ReadStore::new(account, id)?;
    let root = read_store.load_checked::<EnumBook>()?;
    assert!(root.side() == Side::Bid(512));
    assert_eq!(root.sibling(), "tail-ok");
    verify_committed_state(&root)?;
    verify_committed_orders(&root)?;
    root.validate()?;
    Ok(())
}

#[inline(never)]
fn verify_committed_state(root: &EnumBookRef<'_>) -> blubber::Result<()> {
    if let OrderStateRef::Filled(filled) = root.state() {
        assert_eq!(filled.note(), "final");
        assert_eq!(filled.fills().len(), 2);
        assert_eq!(filled.fills().get(0), Some(7));
        assert_eq!(filled.fills().get(1), Some(8));
        Ok(())
    } else {
        Err(blubber::ErrorKind::WrongVariant.into())
    }
}

#[inline(never)]
fn verify_committed_orders(root: &EnumBookRef<'_>) -> blubber::Result<()> {
    if let Some(OrderStateRef::Filled(entry1)) = root.orders().get(&1) {
        assert_eq!(
            entry1.note(),
            "map-payload-grown-past-initial-storage-capacity-for-release-second-growth-forcing-another-release"
        );
        assert_eq!(entry1.fills().len(), 9);
        assert_eq!(entry1.fills().get(0), Some(10));
        assert_eq!(entry1.fills().get(8), Some(90));
    } else {
        return Err(blubber::ErrorKind::WrongVariant.into());
    }
    assert!(matches!(
        root.orders().get(&2),
        Some(OrderStateRef::Queued(777))
    ));
    Ok(())
}
