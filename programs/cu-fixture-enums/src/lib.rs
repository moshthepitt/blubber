//! Enum reads and edits measured as separate SBF instructions on Blubber v0.6.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

use ::pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};
use blubber::collections::FlatListRef;
use blubber::pinocchio::{self as bp, Grow, Payer};
use blubber::prelude::*;

blubber::entrypoint!(run, 1);

/// A variable order state with three payload shapes.
#[blubber::record]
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
        bids: FlatList<u64>,
    } = 2,
}

/// Primary order and variable-valued map. The map follows the primary on wire.
#[blubber::account]
pub struct OrderBook {
    /// Order selected by the scalar operations.
    pub primary: OrderState,
    /// Orders selected by key.
    pub orders: FlatMap<u64, OrderState>,
}

/// Equal-width variants with a 65-byte wire encoding.
#[blubber::record(fixed)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[blubber::account]
pub struct Routes {
    /// Routes by position.
    pub list: FlatList<Route>,
    /// Routes by key.
    pub map: FlatMap<u64, Route>,
}

/// Standalone fixed enum root.
#[blubber::account(discriminator = [101, 110, 117, 109, 114, 111, 117, 116])]
pub struct RouteRoot {
    /// Active route.
    pub route: Route,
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
fn read_order(
    state: &AccountView,
    id: &Address,
    all: bool,
) -> core::result::Result<u64, ProgramError> {
    bp::account_readonly::<OrderBook>(state, id).read(|root| {
        Ok::<u64, Error>(match root.primary()? {
            OrderStateRef::Open => 0,
            OrderStateRef::Filled(quantity) => quantity,
            OrderStateRef::Queued { id, note, bids } => {
                let mut out = id;
                if all {
                    for byte in note.bytes() {
                        out = out.wrapping_add(u64::from(byte));
                    }
                    for bid in bids.iter()? {
                        out = out.wrapping_add(bid?);
                    }
                }
                out
            }
        })
    })
}

#[inline(never)]
fn edit_order(state: &mut AccountView, id: &Address, op: u8) -> ProgramResult {
    let grow = Grow::Spare {
        bytes: 64,
        payer: Payer::Prepaid,
    };
    bp::account::<OrderBook>(state, id)
        .skip_auth()
        .grow(grow)?
        .edit(|mut root| {
            match op {
                2 => root.set_primary(OrderStateInit::Filled(190))?,
                3 => root.set_primary(OrderStateInit::Queued {
                    id: 91,
                    note: "resting",
                    bids: &[100, 105],
                })?,
                4 => root.set_primary(OrderStateInit::Filled(190))?,
                5 => root.set_primary(OrderStateInit::Filled(250))?,
                6 => root.set_primary(OrderStateInit::Open)?,
                7 => project_order(root.primary())?,
                8 => {
                    let order = root.orders().at_mut(&4)?;
                    project_order(order)?;
                }
                _ => return Err(ProgramError::InvalidInstructionData),
            }
            Ok(())
        })
}

#[inline(never)]
fn project_order(order: OrderStateMut<'_>) -> Result<()> {
    let mut queued = order.as_queued_mut()?.ok_or(ErrorKind::WrongVariant)?;
    queued.rb().bids()?.push(120)
}

fn route_checksum(value: Route) -> u64 {
    match value {
        Route::Pair { from, to } => u64::from(from.as_ref()[31]) + u64::from(to.as_ref()[31]),
        Route::Bytes(bytes) => u64::from(bytes[63]),
    }
}

#[inline(never)]
fn fixed_routes(
    state: &mut AccountView,
    id: &Address,
    op: u8,
) -> core::result::Result<u64, ProgramError> {
    if matches!(op, 9..=11) {
        let value = match op {
            9 => bp::account_readonly::<Routes>(state, id).read(|r| {
                r.list()?
                    .get(0)?
                    .ok_or_else(|| Error::from(ErrorKind::IndexOutOfBounds))
            })?,
            10 => bp::account_readonly::<Routes>(state, id).read(|r| {
                r.map()?
                    .get(&4)?
                    .ok_or_else(|| Error::from(ErrorKind::IndexOutOfBounds))
            })?,
            _ => bp::account_readonly::<RouteRoot>(state, id).read(|r| r.route())?,
        };
        return Ok(route_checksum(value));
    }

    let next = Route::Bytes([9; 64]);
    if op == 14 {
        bp::account::<RouteRoot>(state, id)
            .skip_auth()
            .edit(|mut r| {
                r.set_route(next);
                Ok::<(), Error>(())
            })?;
    } else {
        bp::account::<Routes>(state, id)
            .skip_auth()
            .edit(|mut root| {
                if op == 12 {
                    root.list().set(0, next)
                } else {
                    root.map().at_mut(&4)?.set(next);
                    Ok(())
                }
            })?;
    }
    Ok(0)
}

/// A tagged list with 32 distinct wire tags.
#[blubber::record]
#[repr(u8)]
pub enum Wide {
    /// List for tag 0.
    Arm0(FlatList<Str>) = 0,
    /// List for tag 1.
    Arm1(FlatList<Str>) = 1,
    /// List for tag 2.
    Arm2(FlatList<Str>) = 2,
    /// List for tag 3.
    Arm3(FlatList<Str>) = 3,
    /// List for tag 4.
    Arm4(FlatList<Str>) = 4,
    /// List for tag 5.
    Arm5(FlatList<Str>) = 5,
    /// List for tag 6.
    Arm6(FlatList<Str>) = 6,
    /// List for tag 7.
    Arm7(FlatList<Str>) = 7,
    /// List for tag 8.
    Arm8(FlatList<Str>) = 8,
    /// List for tag 9.
    Arm9(FlatList<Str>) = 9,
    /// List for tag 10.
    Arm10(FlatList<Str>) = 10,
    /// List for tag 11.
    Arm11(FlatList<Str>) = 11,
    /// List for tag 12.
    Arm12(FlatList<Str>) = 12,
    /// List for tag 13.
    Arm13(FlatList<Str>) = 13,
    /// List for tag 14.
    Arm14(FlatList<Str>) = 14,
    /// List for tag 15.
    Arm15(FlatList<Str>) = 15,
    /// List for tag 16.
    Arm16(FlatList<Str>) = 16,
    /// List for tag 17.
    Arm17(FlatList<Str>) = 17,
    /// List for tag 18.
    Arm18(FlatList<Str>) = 18,
    /// List for tag 19.
    Arm19(FlatList<Str>) = 19,
    /// List for tag 20.
    Arm20(FlatList<Str>) = 20,
    /// List for tag 21.
    Arm21(FlatList<Str>) = 21,
    /// List for tag 22.
    Arm22(FlatList<Str>) = 22,
    /// List for tag 23.
    Arm23(FlatList<Str>) = 23,
    /// List for tag 24.
    Arm24(FlatList<Str>) = 24,
    /// List for tag 25.
    Arm25(FlatList<Str>) = 25,
    /// List for tag 26.
    Arm26(FlatList<Str>) = 26,
    /// List for tag 27.
    Arm27(FlatList<Str>) = 27,
    /// List for tag 28.
    Arm28(FlatList<Str>) = 28,
    /// List for tag 29.
    Arm29(FlatList<Str>) = 29,
    /// List for tag 30.
    Arm30(FlatList<Str>) = 30,
    /// List for tag 31.
    Arm31(FlatList<Str>) = 31,
}

/// An account whose active arm spans one of 32 variable payloads.
#[blubber::account]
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
pub fn wide_items(root: WideAccountRef<'_>) -> Result<FlatListRef<'_, Str>> {
    match root.choice()? {
        WideRef::Arm0(items) | WideRef::Arm31(items) => Ok(items),
        _ => Err(ErrorKind::WrongVariant.into()),
    }
}

#[inline(never)]
fn wide_handler(state: &mut AccountView, id: &Address) -> ProgramResult {
    let grow = Grow::Spare {
        bytes: 32,
        payer: Payer::Prepaid,
    };
    bp::account::<WideAccount>(state, id)
        .skip_auth()
        .grow(grow)?
        .edit(|mut root| {
            let mut choice = root.choice();
            match choice.tag()? {
                0 => choice
                    .rb()
                    .as_arm0_mut()?
                    .ok_or(ErrorKind::WrongVariant)?
                    .push("after"),
                31 => choice
                    .rb()
                    .as_arm31_mut()?
                    .ok_or(ErrorKind::WrongVariant)?
                    .push("after"),
                _ => Err(ErrorKind::WrongVariant.into()),
            }
        })
}
