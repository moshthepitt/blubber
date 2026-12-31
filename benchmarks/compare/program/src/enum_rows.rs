//! Single enum reads and replacements using each library's native codec.

use super::{owned, text_sum, AccountView, Address, ProgramError, String};
use blubber::pinocchio::{self as blubber_pinocchio, Payer};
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

#[blubber::record]
#[repr(u8)]
pub enum BlubberVariable {
    Empty = 0,
    Label(Str) = 1,
}

#[blubber::account]
pub struct BlubberVariableRoot {
    pub value: BlubberVariable,
}

#[blubber::record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BlubberFixed {
    Bid(u64) = 0,
    Ask(u64) = 1,
}

#[blubber::account]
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
        return if shape == VARIABLE {
            blubber_pinocchio::read::<BlubberVariableRoot, _>(state, id, |root| {
                Ok(match root.value()? {
                    BlubberVariableRef::Empty => 0,
                    BlubberVariableRef::Label(text) => text_sum(text),
                })
            })
        } else {
            blubber_pinocchio::read::<BlubberFixedRoot, _>(state, id, |root| {
                Ok(match root.value()? {
                    BlubberFixed::Bid(n) => n,
                    BlubberFixed::Ask(n) => n ^ 1,
                })
            })
        };
    }
    if shape == VARIABLE {
        let mut h = blubber_pinocchio::open::<BlubberVariableRoot>(state, id, |_| Ok(()))?;
        if switch {
            h.edit(|mut root| Ok(root.set_value(BlubberVariableInit::Empty)?))?;
            let _ = h.trim(None)?;
        } else {
            h.reserve((GROWN_LABEL.len() - LABEL.len()) as u32, Payer::Prepaid)?;
            h.edit(|mut root| Ok(root.set_value(BlubberVariableInit::Label(GROWN_LABEL))?))?;
        }
    } else {
        blubber_pinocchio::open::<BlubberFixedRoot>(state, id, |_| Ok(()))?.edit(|mut root| {
            root.set_value(if switch {
                BlubberFixed::Ask(NEXT_AMOUNT)
            } else {
                BlubberFixed::Bid(NEXT_AMOUNT)
            });
            Ok(())
        })?;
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
