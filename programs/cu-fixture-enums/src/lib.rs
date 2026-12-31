//! Enum reads and edits measured as separate SBF instructions on Blubber.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

use ::pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};
use blubber::collections::ListRef;
use blubber::pinocchio::{self as bp, Payer};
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
        bids: List<u64>,
    } = 2,
}

/// Primary order and variable-valued map. The map follows the primary on wire.
#[blubber::account]
pub struct OrderBook {
    /// Order selected by the scalar operations.
    pub primary: OrderState,
    /// Orders selected by key.
    pub orders: Map<u64, OrderState>,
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
    pub list: List<Route>,
    /// Routes by key.
    pub map: Map<u64, Route>,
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
    let Some((&op, rest)) = data.split_first() else {
        return Err(ProgramError::InvalidInstructionData);
    };
    if op == 16 {
        let checksum = dispatch_typed_ix(rest)?;
        pinocchio::cpi::set_return_data(&checksum.to_le_bytes());
        return Ok(());
    }
    if !rest.is_empty() {
        return Err(ProgramError::InvalidInstructionData);
    }
    let [state] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let checksum = match op {
        0 | 1 => read_order(state, id, op == 1)?,
        2..=8 => {
            edit_order(state, id, op)?;
            0
        }
        9..=14 => fixed_routes(state, id, op)?,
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
    bp::read::<OrderBook, _>(state, id, |root| {
        Ok(match root.primary()? {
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
    let mut h = bp::open::<OrderBook>(state, id, |_| Ok(()))?;
    h.edit_grow(Payer::Prepaid, |mut root| {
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
            9 => bp::read::<Routes, _>(state, id, |r| {
                Ok(r.list()?
                    .get(0)?
                    .ok_or_else(|| Error::from(ErrorKind::IndexOutOfBounds))?)
            })?,
            10 => bp::read::<Routes, _>(state, id, |r| {
                Ok(r.map()?
                    .get(&4)?
                    .ok_or_else(|| Error::from(ErrorKind::IndexOutOfBounds))?)
            })?,
            _ => bp::read::<RouteRoot, _>(state, id, |r| Ok(r.route()?))?,
        };
        return Ok(route_checksum(value));
    }

    let next = Route::Bytes([9; 64]);
    if op == 14 {
        bp::open::<RouteRoot>(state, id, |_| Ok(()))?.edit(|mut r| {
            r.set_route(next);
            Ok(())
        })?;
    } else {
        bp::open::<Routes>(state, id, |_| Ok(()))?.edit(|mut root| {
            if op == 12 {
                root.list().set(0, next)?;
                Ok(())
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
pub fn wide_items(root: WideAccountRef<'_>) -> Result<ListRef<'_, Str>> {
    match root.choice()? {
        WideRef::Arm0(items) | WideRef::Arm31(items) => Ok(items),
        _ => Err(ErrorKind::WrongVariant.into()),
    }
}

#[inline(never)]
fn wide_handler(state: &mut AccountView, id: &Address) -> ProgramResult {
    let mut h = bp::open::<WideAccount>(state, id, |_| Ok(()))?;
    h.edit_grow(Payer::Prepaid, |mut root| {
        let mut choice = root.choice();
        match choice.tag()? {
            0 => choice
                .rb()
                .as_arm0_mut()?
                .ok_or(Error::from(ErrorKind::WrongVariant))?
                .push("after")?,
            31 => choice
                .rb()
                .as_arm31_mut()?
                .ok_or(Error::from(ErrorKind::WrongVariant))?
                .push("after")?,
            _ => return Err(Error::from(ErrorKind::WrongVariant).into()),
        }
        Ok(())
    })
}

/// Wide (`> 48 B`) typed instruction payload wrapped as non-fixed `#[blubber::record]` (`24 B` Ref).
#[blubber::record]
pub struct WideIxParams {
    /// First 32-byte address.
    pub a: Address,
    /// Second 32-byte address.
    pub b: Address,
    /// 32-byte hash.
    pub hash: [u8; 32],
    /// Label string.
    pub label: Str,
}

/// 16-variant mixed typed instruction enum for SBF stack & CU verification.
#[blubber::record]
#[repr(u8)]
pub enum TypedIx {
    /// Unit op 0.
    Op0 = 0,
    /// Single u64 op 1.
    Op1(u64) = 1,
    /// Pair op 2.
    Op2 {
        /// Signed delta.
        delta: i64,
        /// Unsigned cap.
        cap: u64,
    } = 2,
    /// String + optional string op 3.
    Op3 {
        /// Primary text.
        title: Str,
        /// Optional tag.
        tag: Option<Str>,
    } = 3,
    /// Raw byte slice (`List<u8>`) op 4.
    Op4 {
        /// Raw bytes.
        payload: List<u8>,
    } = 4,
    /// Fixed list op 5.
    Op5 {
        /// Values.
        values: List<u64>,
    } = 5,
    /// Wide wrapped record (`24 B` Ref) op 6.
    Op6(WideIxParams) = 6,
    /// Scalar op 7.
    Op7 {
        /// Flag.
        paused: bool,
    } = 7,
    /// Unit op 8.
    Op8 = 8,
    /// Unit op 9.
    Op9 = 9,
    /// Scalar op 10.
    Op10(u32) = 10,
    /// Scalar op 11.
    Op11(i64) = 11,
    /// Scalar op 12.
    Op12(u16) = 12,
    /// Scalar op 13.
    Op13(u8) = 13,
    /// String op 14.
    Op14(Str) = 14,
    /// Unit op 15.
    Op15 = 15,
}

#[inline(never)]
fn handle_wide_params(p: WideIxParamsRef<'_>) -> core::result::Result<u64, ProgramError> {
    let mut sum = u64::from(p.a().as_ref()[0])
        .wrapping_add(u64::from(p.b().as_ref()[0]))
        .wrapping_add(u64::from(p.hash()[0]));
    for b in p.label()?.bytes() {
        sum = sum.wrapping_add(u64::from(b));
    }
    Ok(sum)
}

#[inline(never)]
fn handle_payload(payload: ListRef<'_, u8>) -> core::result::Result<u64, ProgramError> {
    let mut sum = 0u64;
    for &b in payload.as_slice()? {
        sum = sum.wrapping_add(u64::from(b));
    }
    Ok(sum)
}

#[inline(never)]
fn dispatch_typed_ix(data: &[u8]) -> core::result::Result<u64, ProgramError> {
    match blubber::guard::decode_ix::<TypedIx>(data)? {
        TypedIxRef::Op0 | TypedIxRef::Op8 | TypedIxRef::Op9 | TypedIxRef::Op15 => Ok(0),
        TypedIxRef::Op1(v) => Ok(v),
        TypedIxRef::Op2 { delta, cap } => Ok(cap.wrapping_add(delta as u64)),
        TypedIxRef::Op3 { title, tag } => {
            Ok((title.len().wrapping_add(tag.map_or(0, str::len))) as u64)
        }
        TypedIxRef::Op4 { payload } => handle_payload(payload),
        TypedIxRef::Op5 { values } => {
            let mut sum = 0u64;
            for v in values.iter()? {
                sum = sum.wrapping_add(v?);
            }
            Ok(sum)
        }
        TypedIxRef::Op6(p) => handle_wide_params(p),
        TypedIxRef::Op7 { paused } => Ok(u64::from(paused)),
        TypedIxRef::Op10(v) => Ok(u64::from(v)),
        TypedIxRef::Op11(v) => Ok(v as u64),
        TypedIxRef::Op12(v) => Ok(u64::from(v)),
        TypedIxRef::Op13(v) => Ok(u64::from(v)),
        TypedIxRef::Op14(s) => Ok(s.len() as u64),
    }
}
