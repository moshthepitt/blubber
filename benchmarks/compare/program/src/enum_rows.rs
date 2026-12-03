//! Single enum reads and replacements using each library's native codec.

use super::{owned, text_sum, AccountView, Address, ProgramError, String};
use blubber::pinocchio::{Funding, Headroom, ReadStore, Store};
use blubber::Str;
use borsh::{BorshDeserialize, BorshSerialize};

pub const VARIABLE: u8 = 5;
pub const FIXED: u8 = 6;
pub const READ: u8 = 1;
pub const UPDATE: u8 = 2;
pub const SWITCH: u8 = 3;
pub const LABEL: &str = "resting";
pub const GROWN_LABEL: &str = "replacement";
pub const AMOUNT: u64 = 42;
pub const NEXT_AMOUNT: u64 = 89;

#[derive(BorshSerialize, BorshDeserialize)]
#[cfg_attr(feature = "zeropod", derive(zeropod::ZeroPod))]
pub enum Variable {
    Empty,
    Label(String),
}

#[derive(BorshSerialize, BorshDeserialize)]
#[cfg_attr(feature = "zeropod", derive(zeropod::ZeroPod))]
pub enum Fixed {
    Bid(u64),
    Ask(u64),
}

#[blubber::schema]
#[repr(u8)]
pub enum BlubberVariable {
    Empty = 0,
    Label(Str) = 1,
}

#[blubber::schema(account)]
pub struct BlubberVariableRoot {
    pub value: BlubberVariable,
}

#[derive(Clone, Copy, blubber::Fixed)]
#[repr(u8)]
pub enum BlubberFixed {
    Bid(u64) = 0,
    Ask(u64) = 1,
}

#[blubber::schema(account)]
pub struct BlubberFixedRoot {
    pub value: BlubberFixed,
}

pub fn run(
    id: &Address,
    state: &mut AccountView,
    lib: u8,
    shape: u8,
    op: u8,
) -> Result<u64, ProgramError> {
    if !matches!(op, READ | UPDATE | SWITCH) {
        return Err(ProgramError::InvalidInstructionData);
    }
    let switch = op == SWITCH;
    match lib {
        0 => borsh(state, shape, op, switch),
        1 => blubber(id, state, shape, op, switch),
        #[cfg(feature = "zeropod")]
        5 => zeropod_rows::operate(state, shape, op, switch),
        #[cfg(feature = "pinapod")]
        7 => super::pinapod_adapter::enum_rows::operate(state, shape, op, switch),
        _ => Err(ProgramError::InvalidInstructionData),
    }
}

fn borsh(state: &mut AccountView, shape: u8, op: u8, switch: bool) -> Result<u64, ProgramError> {
    if shape == VARIABLE {
        let value = owned::load::<Variable>(state)?;
        if op == READ {
            return Ok(match value {
                Variable::Empty => 0,
                Variable::Label(text) => text_sum(&text),
            });
        }
        let next = if switch {
            Variable::Empty
        } else {
            Variable::Label(GROWN_LABEL.into())
        };
        owned::save(state, &next)?;
    } else {
        let value = owned::load::<Fixed>(state)?;
        if op == READ {
            return Ok(match value {
                Fixed::Bid(n) => n,
                Fixed::Ask(n) => n ^ 1,
            });
        }
        let next = if switch {
            Fixed::Ask(NEXT_AMOUNT)
        } else {
            Fixed::Bid(NEXT_AMOUNT)
        };
        owned::save(state, &next)?;
    }
    Ok(0)
}

fn blubber(
    id: &Address,
    state: &mut AccountView,
    shape: u8,
    op: u8,
    switch: bool,
) -> Result<u64, ProgramError> {
    if op == READ {
        let store = ReadStore::new(state, id)?;
        return Ok(if shape == VARIABLE {
            match store.load::<BlubberVariableRoot>()?.try_value()? {
                BlubberVariableRef::Empty => 0,
                BlubberVariableRef::Label(text) => text_sum(text),
            }
        } else {
            match store.load::<BlubberFixedRoot>()?.try_value()? {
                BlubberFixed::Bid(n) => n,
                BlubberFixed::Ask(n) => n ^ 1,
            }
        });
    }
    let extra = if shape == VARIABLE && !switch {
        GROWN_LABEL.len() - LABEL.len()
    } else {
        0
    };
    let mut store = Store::new_with_headroom(state, id, Funding::Prepaid, Headroom::UpTo(extra))?;
    if shape == VARIABLE {
        let mut root = store.load::<BlubberVariableRoot>()?;
        root.value_mut().set(if switch {
            BlubberVariableInit::Empty
        } else {
            BlubberVariableInit::Label(GROWN_LABEL)
        })?;
        if switch {
            root.shrink_to_fit()?;
        }
        root.commit()?;
    } else {
        let mut root = store.load::<BlubberFixedRoot>()?;
        root.value_mut().set(if switch {
            BlubberFixed::Ask(NEXT_AMOUNT)
        } else {
            BlubberFixed::Bid(NEXT_AMOUNT)
        })?;
        root.commit()?;
    }
    Ok(0)
}

#[cfg(feature = "zeropod")]
mod zeropod_rows {
    use super::*;
    use crate::error;
    use pinocchio::Resize;
    use zeropod::{Edit, ZeroPod};

    fn replace<T: ZeroPod>(state: &mut AccountView, next: T::In<'_>) -> Result<u64, ProgramError> {
        let needed = T::encoded_len(&next, &[]).map_err(error)?;
        if needed > state.data_len() {
            state.resize(needed)?;
        }
        Edit::<T>::view(&mut state.try_borrow_mut()?)
            .map_err(error)?
            .set(next)
            .map_err(error)?;
        state.resize(needed)?;
        Ok(0)
    }

    pub(super) fn operate(
        state: &mut AccountView,
        shape: u8,
        op: u8,
        switch: bool,
    ) -> Result<u64, ProgramError> {
        if op == READ {
            let bytes = state.try_borrow()?;
            return Ok(if shape == VARIABLE {
                match zeropod::read::<Variable>(&bytes).map_err(error)? {
                    VariableRef::Empty => 0,
                    VariableRef::Label(text) => text_sum(text),
                }
            } else {
                match zeropod::read::<Fixed>(&bytes).map_err(error)? {
                    FixedRef::Bid(n) => n,
                    FixedRef::Ask(n) => n ^ 1,
                }
            });
        }
        if shape == VARIABLE {
            let next = if switch {
                Variable::Empty
            } else {
                Variable::Label(GROWN_LABEL.into())
            };
            replace::<Variable>(state, &next)
        } else {
            let next = if switch {
                Fixed::Ask(NEXT_AMOUNT)
            } else {
                Fixed::Bid(NEXT_AMOUNT)
            };
            replace::<Fixed>(state, &next)
        }
    }
}
