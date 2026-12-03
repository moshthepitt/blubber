//! Enum declarations, reads and edits from the specification.
#![forbid(unsafe_code)]

use blubber::{Address, List, Map, Str};

#[blubber::schema]
#[repr(u8)]
pub enum OrderState {
    Open = 0,
    Filled(u64) = 1,
    Queued {
        owner: Address,
        note: Str,
        bids: List<u64>,
    } = 2,
}

#[blubber::schema(account)]
pub struct OrderBook {
    pub authority: Address,
    pub primary: OrderState,
    pub orders: Map<u64, OrderState>,
}

pub fn seed(authority: Address) -> OrderBookInit<'static> {
    const ORDERS: &[(u64, OrderStateInit<'static>)] = &[(1, OrderStateInit::Filled(250))];
    OrderBookInit {
        authority,
        primary: OrderStateInit::Queued {
            owner: authority,
            note: "resting",
            bids: &[100, 105],
        },
        orders: ORDERS,
    }
}

pub fn owner(book: OrderBookRef<'_>) -> blubber::Result<Option<Address>> {
    match book.try_primary()? {
        OrderStateRef::Open | OrderStateRef::Filled(_) => Ok(None),
        OrderStateRef::Queued(q) => Ok(Some(q.try_owner()?)),
    }
}

pub fn edit(book: &mut OrderBookMut<'_>, actor: Address) -> blubber::Result<()> {
    let mut state = book.primary_mut();
    if !state.is_open()? {
        match state.variant_mut()? {
            OrderStateVariantMut::Open => {}
            OrderStateVariantMut::Filled(mut amount) => amount.set(500)?,
            OrderStateVariantMut::Queued(mut q) => q.bids_mut().push(120)?,
        }
    }
    state.set(OrderStateInit::Open)?;

    let mut orders = book.orders_mut();
    let mut state = orders.entry(2)?.or_insert(OrderStateInit::Queued {
        owner: actor,
        note: "new",
        bids: &[],
    })?;
    let mut queued = state.queued_mut()?;
    queued.bids_mut().push(200)?;
    queued.note_mut().push_str(" order")?;
    Ok(())
}
