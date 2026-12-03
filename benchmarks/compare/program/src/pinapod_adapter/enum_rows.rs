//! PinaPod compact tagged unions, including a union with equal-width payloads.

use super::{error, text_sum, AccountView, PinaPod, ProgramError, Resize};
use crate::enum_rows::{GROWN_LABEL, NEXT_AMOUNT, READ, VARIABLE};

#[derive(PinaPod)]
#[pinapod(compact)]
#[repr(u8)]
pub enum Variable {
    Empty = 0,
    Label(pinapod::String<16>) = 1,
}

#[derive(PinaPod)]
pub struct Amount {
    pub value: u64,
}

#[derive(PinaPod)]
#[pinapod(compact)]
#[repr(u8)]
pub enum Fixed {
    Bid(Amount) = 0,
    Ask(Amount) = 1,
}

macro_rules! apply_patch {
    ($state:expr, $schema:ty, $patch:expr) => {{
        let patch = $patch;
        let needed = {
            let bytes = $state.try_borrow()?;
            <$schema>::updated_len(&bytes, &patch).map_err(error)?
        };
        if needed > $state.data_len() {
            $state.resize(needed)?;
        }
        let used = <$schema>::update(&mut $state.try_borrow_mut()?, &patch).map_err(error)?;
        $state.resize(used)?;
        Ok(0)
    }};
}

pub(crate) fn operate(
    state: &mut AccountView,
    shape: u8,
    op: u8,
    switch: bool,
) -> Result<u64, ProgramError> {
    if op == READ {
        let bytes = state.try_borrow()?;
        return Ok(if shape == VARIABLE {
            match Variable::read_prefix(&bytes).map_err(error)? {
                VariableRef::Empty => 0,
                VariableRef::Label(text) => text_sum(text),
            }
        } else {
            match Fixed::read_prefix(&bytes).map_err(error)? {
                FixedRef::Bid(amount) => amount.value.get(),
                FixedRef::Ask(amount) => amount.value.get() ^ 1,
            }
        });
    }
    if shape == VARIABLE {
        apply_patch!(
            state,
            Variable,
            if switch {
                VariablePatch::Empty
            } else {
                VariablePatch::Label(GROWN_LABEL)
            }
        )
    } else {
        let mut bytes = NEXT_AMOUNT.to_le_bytes();
        let amount = Amount::read_exact_mut(&mut bytes).map_err(error)?;
        apply_patch!(
            state,
            Fixed,
            if switch {
                FixedPatch::Ask(amount)
            } else {
                FixedPatch::Bid(amount)
            }
        )
    }
}
