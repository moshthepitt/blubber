//! Enum reads and edits measured as separate SBF instructions.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

use blubber::pinocchio::{Funding, Headroom, ReadStore, Store};
use blubber::{raw, ErrorKind, List, Map, Result, Str, View};
use pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};

#[cfg(target_os = "solana")]
pinocchio::program_entrypoint!(run, 1);
#[cfg(target_os = "solana")]
pinocchio::no_allocator!();
#[cfg(target_os = "solana")]
pinocchio::nostd_panic_handler!();

/// A variable order state with three payload shapes.
#[blubber::schema]
#[repr(u8)]
pub enum OrderState {
    /// No payload.
    Open = 0,
    /// Filled quantity.
    Filled(u64) = 1,
    /// A resting order with notes and bids.
    Queued {
        /// Order identifier.
        id: u64,
        /// Order note.
        note: Str,
        /// Bids in arrival order.
        bids: List<u64>,
    } = 2,
}

/// Primary order and variable-valued map. The map follows the primary on wire.
#[blubber::schema(account)]
pub struct OrderBook {
    /// Order selected by the scalar operations.
    pub primary: OrderState,
    /// Orders selected by key.
    pub orders: Map<u64, OrderState>,
}

/// Equal-width variants with a 65-byte wire encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
pub enum Route {
    /// Two addresses.
    Pair {
        /// Source address.
        from: Address,
        /// Destination address.
        to: Address,
    } = 0,
    /// Opaque route data of the same width.
    Bytes([u8; 64]) = 1,
}

/// Fixed-stride collection shapes.
#[blubber::schema(account)]
pub struct Routes {
    /// Routes by position.
    pub list: List<Route>,
    /// Routes by key.
    pub map: Map<u64, Route>,
}

/// Discriminator for the standalone fixed scalar root.
pub const ROUTE_ROOT: [u8; 8] = *b"enumrout";

/// Executes one enum operation and returns its checksum as a little-endian u64.
pub fn run(id: &Address, accounts: &mut [AccountView], data: &[u8]) -> ProgramResult {
    let [op] = data else {
        return Err(ProgramError::InvalidInstructionData);
    };
    let [state] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let checksum = match op {
        0 | 1 => read_order(state, id, *op == 1)?,
        2..=8 => {
            edit_order(state, id, *op)?;
            0
        }
        9..=14 => fixed_routes(state, id, *op)?,
        15 => {
            wide_handler(state, id)?;
            0
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    };
    pinocchio::cpi::set_return_data(&checksum.to_le_bytes());
    Ok(())
}

#[inline(never)]
fn read_order(state: &AccountView, id: &Address, all: bool) -> Result<u64> {
    let store = ReadStore::new(state, id)?;
    let root = store.load::<OrderBook>()?;
    Ok(match root.try_primary()? {
        OrderStateRef::Open => 0,
        OrderStateRef::Filled(quantity) => quantity,
        OrderStateRef::Queued(order) => {
            let mut out = order.try_id()?;
            if all {
                for byte in order.try_note()?.bytes() {
                    out = out.wrapping_add(u64::from(byte));
                }
                for bid in order.try_bids()?.try_iter() {
                    out = out.wrapping_add(bid?);
                }
            }
            out
        }
    })
}

#[inline(never)]
fn edit_order(state: &mut AccountView, id: &Address, op: u8) -> ProgramResult {
    let mut store = Store::new_with_headroom(state, id, Funding::Prepaid, Headroom::UpTo(64))?;
    let mut root = store.load::<OrderBook>()?;
    match op {
        2 => root.primary_mut().set(OrderStateInit::Filled(190))?,
        3 => root.primary_mut().set(OrderStateInit::Queued {
            id: 91,
            note: "resting",
            bids: &[100, 105],
        })?,
        4 => root.primary_mut().set(OrderStateInit::Filled(190))?,
        5 => root.primary_mut().set(OrderStateInit::Filled(250))?,
        6 => root.primary_mut().set(OrderStateInit::Open)?,
        7 => project_order(root.primary_mut())?,
        8 => {
            let mut order = root.orders_mut().at_mut(&4)?;
            let OrderStateVariantMut::Queued(mut queued) = order.variant_mut()? else {
                return Err(ProgramError::InvalidAccountData);
            };
            queued.bids_mut().push(120)?;
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    root.commit()?;
    Ok(())
}

#[inline(never)]
fn project_order(mut order: OrderStateMut<'_>) -> Result<()> {
    let OrderStateVariantMut::Queued(mut queued) = order.variant_mut()? else {
        return Err(ErrorKind::WrongVariant.into());
    };
    queued.bids_mut().push(120)
}

fn route_checksum(value: Route) -> u64 {
    match value {
        Route::Pair { from, to } => u64::from(from.as_ref()[31]) + u64::from(to.as_ref()[31]),
        Route::Bytes(bytes) => u64::from(bytes[63]),
    }
}

#[inline(never)]
fn fixed_routes(state: &mut AccountView, id: &Address, op: u8) -> Result<u64> {
    if matches!(op, 9..=11) {
        let store = ReadStore::new(state, id)?;
        let value = match op {
            9 => store
                .load::<Routes>()?
                .try_list()?
                .try_get(0)?
                .ok_or(ErrorKind::IndexOutOfBounds)?,
            10 => store
                .load::<Routes>()?
                .try_map()?
                .try_get(&4)?
                .ok_or(ErrorKind::IndexOutOfBounds)?,
            _ => View::load_trusted::<Route>(store.bytes(), ROUTE_ROOT)?.read_fixed()?,
        };
        return Ok(route_checksum(value));
    }

    let next = Route::Bytes([9; 64]);
    let mut store = Store::new(state, id, Funding::Prepaid)?;
    if op == 14 {
        let mut root = raw::Edit::load_trusted::<Route>(&mut store, ROUTE_ROOT)?;
        raw::scalar::<Route>(root.reborrow()).set(next)?;
        root.commit()?;
    } else {
        let mut root = store.load::<Routes>()?;
        if op == 12 {
            root.list_mut().at_mut(0)?.set(next)?;
        } else {
            root.map_mut().at_mut(&4)?.set(next)?;
        }
        root.commit()?;
    }
    Ok(0)
}

// Every arm carries an editor large enough to require outlined dispatch.
#[blubber::schema]
#[repr(u8)]
/// A tagged list with 32 distinct wire tags.
pub enum Wide {
    /// List for tag 0.
    Arm0(List<Str>) = 0,
    /// List for tag 1.
    Arm1(List<Str>) = 1,
    /// List for tag 2.
    Arm2(List<Str>) = 2,
    /// List for tag 3.
    Arm3(List<Str>) = 3,
    /// List for tag 4.
    Arm4(List<Str>) = 4,
    /// List for tag 5.
    Arm5(List<Str>) = 5,
    /// List for tag 6.
    Arm6(List<Str>) = 6,
    /// List for tag 7.
    Arm7(List<Str>) = 7,
    /// List for tag 8.
    Arm8(List<Str>) = 8,
    /// List for tag 9.
    Arm9(List<Str>) = 9,
    /// List for tag 10.
    Arm10(List<Str>) = 10,
    /// List for tag 11.
    Arm11(List<Str>) = 11,
    /// List for tag 12.
    Arm12(List<Str>) = 12,
    /// List for tag 13.
    Arm13(List<Str>) = 13,
    /// List for tag 14.
    Arm14(List<Str>) = 14,
    /// List for tag 15.
    Arm15(List<Str>) = 15,
    /// List for tag 16.
    Arm16(List<Str>) = 16,
    /// List for tag 17.
    Arm17(List<Str>) = 17,
    /// List for tag 18.
    Arm18(List<Str>) = 18,
    /// List for tag 19.
    Arm19(List<Str>) = 19,
    /// List for tag 20.
    Arm20(List<Str>) = 20,
    /// List for tag 21.
    Arm21(List<Str>) = 21,
    /// List for tag 22.
    Arm22(List<Str>) = 22,
    /// List for tag 23.
    Arm23(List<Str>) = 23,
    /// List for tag 24.
    Arm24(List<Str>) = 24,
    /// List for tag 25.
    Arm25(List<Str>) = 25,
    /// List for tag 26.
    Arm26(List<Str>) = 26,
    /// List for tag 27.
    Arm27(List<Str>) = 27,
    /// List for tag 28.
    Arm28(List<Str>) = 28,
    /// List for tag 29.
    Arm29(List<Str>) = 29,
    /// List for tag 30.
    Arm30(List<Str>) = 30,
    /// List for tag 31.
    Arm31(List<Str>) = 31,
}

/// An account whose active arm spans one of 32 variable payloads.
#[blubber::schema(account)]
pub struct WideAccount {
    choice: Wide,
}

/// Seeds either end of the wide enum's dispatch table for runtime tests.
pub fn wide_init(last: bool) -> WideAccountInit<'static> {
    WideAccountInit {
        choice: if last {
            WideInit::Arm31(&["last"])
        } else {
            WideInit::Arm0(&["first"])
        },
    }
}

/// Reads the two exercised arms after editing.
pub fn wide_items(root: WideAccountRef<'_>) -> Result<blubber::ListRef<'_, Str>> {
    match root.try_choice()? {
        WideRef::Arm0(items) | WideRef::Arm31(items) => Ok(items),
        _ => Err(ErrorKind::WrongVariant.into()),
    }
}

#[inline(never)]
fn wide_handler(state: &mut AccountView, id: &Address) -> Result<()> {
    let mut store = Store::new_with_headroom(state, id, Funding::Prepaid, Headroom::UpTo(32))?;
    let mut root = store.load::<WideAccount>()?;
    let mut choice = root.choice_mut();
    match choice.variant_mut()? {
        WideVariantMut::Arm0(mut items) | WideVariantMut::Arm31(mut items) => {
            items.push("after")?
        }
        _ => return Err(ErrorKind::WrongVariant.into()),
    }
    root.commit()?;
    Ok(())
}
