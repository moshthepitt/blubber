//! Star Frame's tagged unions through native account wrappers and setters.

use super::{error, AccountInfo, PackedValue, ProgramError};
use compare_program::{
    enum_rows::{GROWN_LABEL, NEXT_AMOUNT, READ, VARIABLE},
    text_sum,
};
use star_frame::prelude::*;
use star_frame::unsize::{
    impls::UnsizedString,
    wrapper::{ExclusiveWrapperTop, SharedWrapper},
};

#[unsized_type(skip_idl)]
#[repr(u8)]
pub enum Variable {
    #[default_init]
    Empty,
    Label(UnsizedString),
}

#[unsized_type(skip_idl)]
#[repr(u8)]
pub enum Fixed {
    #[default_init]
    Bid(PackedValue<u64>),
    Ask(PackedValue<u64>),
}

pub(super) fn run(
    state: &AccountInfo,
    shape: u8,
    op: u8,
) -> core::result::Result<u64, ProgramError> {
    use compare_program::enum_rows::{SWITCH, UPDATE};
    match (shape == VARIABLE, op) {
        (true, READ) => {
            let view = SharedWrapper::new::<Variable>(state).map_err(error)?;
            Ok(match &**view {
                Variable::Empty => 0,
                Variable::Label(text) => text_sum(text.as_str().map_err(error)?),
            })
        }
        (false, READ) => {
            let view = SharedWrapper::new::<Fixed>(state).map_err(error)?;
            Ok(match &**view {
                Fixed::Bid(n) => n.0,
                Fixed::Ask(n) => n.0 ^ 1,
            })
        }
        (true, UPDATE | SWITCH) => {
            let mut view = ExclusiveWrapperTop::<Variable, _>::new(state).map_err(error)?;
            if op == SWITCH {
                view.set_empty().map_err(error)?;
            } else {
                view.set_from_owned(VariableOwned::Label(GROWN_LABEL.into()))
                    .map_err(error)?;
            }
            Ok(0)
        }
        (false, UPDATE | SWITCH) => {
            let mut view = ExclusiveWrapperTop::<Fixed, _>::new(state).map_err(error)?;
            if op == SWITCH {
                view.set_ask(PackedValue(NEXT_AMOUNT)).map_err(error)?;
            } else {
                view.set_bid(PackedValue(NEXT_AMOUNT)).map_err(error)?;
            }
            Ok(0)
        }
        _ => Err(ProgramError::InvalidInstructionData),
    }
}
