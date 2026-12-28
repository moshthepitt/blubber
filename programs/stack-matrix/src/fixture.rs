//! Depth-16 wide-value stack stress fixture running through the Wire v2 splice kernel.

use super::*;
use blubber::pinocchio::{self, Grow};
use blubber::prelude::*;

#[cfg(feature = "wide")]
type Wide = [u8; 1024];
#[cfg(all(not(feature = "wide"), feature = "medium"))]
type Wide = [u8; 256];
#[cfg(not(any(feature = "wide", feature = "medium")))]
type Wide = [u8; 8];
const VALUE: Wide = [7; core::mem::size_of::<Wide>()];
const RUN: &[Wide] = &[VALUE, VALUE];

// Note: `Wide = [u8; N]` has WireDescriptor::Array depth 2, so `Option<Wide>` /
// `FlatList<Wide>` / `FlatMap<u16, Wide>` have depth 3, `Body` has depth 4,
// `N1..N11` reach depth 15, and `Root` reaches exact `MAX_DEPTH == 16`.
#[blubber::record]
struct Body {
    scalar: u64,
    text: Str,
    optional: Option<Wide>,
    fixed: FlatList<Wide>,
    indexed: FlatList<Str>,
    fixed_map: FlatMap<u16, Wide>,
    indexed_map: FlatMap<u16, Str>,
}

macro_rules! node {
    ($name:ident, $child:ty) => {
        #[blubber::record]
        struct $name {
            child: $child,
        }
    };
}
node!(N1, Body);
node!(N2, N1);
node!(N3, N2);
node!(N4, N3);
node!(N5, N4);
node!(N6, N5);
node!(N7, N6);
node!(N8, N7);
node!(N9, N8);
node!(N10, N9);
node!(N11, N10);

#[blubber::account]
struct Root {
    child: N11,
}

const _: () = assert!(<Root as Schema>::DEPTH as usize == blubber::MAX_DEPTH);

#[inline(never)]
fn initialize(state: &mut AccountView, id: &Address) -> Result<()> {
    if !state.owned_by(id) {
        return Err(ErrorKind::WrongOwner.into());
    }
    if !state.is_writable() {
        return Err(ErrorKind::NotWritable.into());
    }
    let body = BodyInit {
        scalar: 1,
        text: "seed",
        optional: None,
        fixed: RUN,
        indexed: &["one", "two"],
        fixed_map: &[(1, VALUE), (2, VALUE)],
        indexed_map: &[(1, "one"), (2, "two")],
    };
    let nested = N11Init {
        child: N10Init {
            child: N9Init {
                child: N8Init {
                    child: N7Init {
                        child: N6Init {
                            child: N5Init {
                                child: N4Init {
                                    child: N3Init {
                                        child: N2Init {
                                            child: N1Init { child: body },
                                        },
                                    },
                                },
                            },
                        },
                    },
                },
            },
        },
    };
    let mut data = state
        .try_borrow_mut()
        .map_err(|_| ErrorKind::BorrowConflict)?;
    let _ = Root::init(&mut data, RootInit { child: nested })?;
    Ok(())
}

#[inline(never)]
fn with_body(
    root: &mut RootMut<'_>,
    edit: impl FnOnce(&mut BodyMut<'_>) -> Result<()>,
) -> Result<()> {
    let mut body = root
        .child()?
        .child()?
        .child()?
        .child()?
        .child()?
        .child()?
        .child()?
        .child()?
        .child()?
        .child()?
        .child()?
        .child()?;
    edit(&mut body)
}

#[inline(never)]
fn family_1(body: &mut BodyMut<'_>, op: u8) -> Result<()> {
    match op {
        0 => {
            let next = body.rb().scalar() + 1;
            body.set_scalar(next);
            Ok(())
        }
        1 => body.rb().text()?.set("updated-depth-16"),
        2 => body.rb().text()?.append("-tail"),
        3 => body.rb().text()?.truncate(2),
        4 => body.rb().text()?.clear(),
        5 => body.rb().optional()?.set_some(&VALUE),
        6 => body.rb().optional()?.set_none(),
        7 => body.rb().optional()?.set(&Some(VALUE)),
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

#[inline(never)]
fn family_2(body: &mut BodyMut<'_>, op: u8) -> Result<()> {
    match op {
        0 => body.rb().fixed()?.push(VALUE),
        1 => body.rb().fixed()?.set(0, VALUE),
        2 => body.rb().fixed()?.extend(RUN),
        3 => body.rb().fixed()?.remove(0),
        4 => {
            let _ = body.rb().fixed()?.pop()?;
            Ok(())
        }
        5 => {
            let _ = body.rb().fixed()?.swap_remove(0)?;
            Ok(())
        }
        6 => body.rb().fixed()?.truncate(1),
        7 => body.rb().fixed()?.clear(),
        8 => {
            let mut list = body.rb().fixed()?;
            let [mut a, mut b] = list.get_disjoint_mut([0, 1])?;
            a.set(VALUE);
            b.set(VALUE);
            Ok(())
        }
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

#[inline(never)]
fn family_3(body: &mut BodyMut<'_>, op: u8) -> Result<()> {
    match op {
        0 => body.rb().indexed()?.push("three"),
        1 => body.rb().indexed()?.set(0, "replaced"),
        2 => body.rb().indexed()?.at_mut(0)?.set("nested-set"),
        3 => body.rb().indexed()?.at_mut(1)?.append("-more"),
        4 => body.rb().indexed()?.at_mut(0)?.truncate(1),
        5 => body.rb().indexed()?.remove(0),
        6 => body.rb().indexed()?.clear(),
        7 => body.rb().indexed()?.at_mut(1)?.clear(),
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

#[inline(never)]
fn family_4(body: &mut BodyMut<'_>, op: u8) -> Result<()> {
    match op {
        0 => body.rb().fixed_map()?.insert(3, VALUE),
        1 => {
            let _ = body.rb().fixed_map()?.upsert(1, VALUE)?;
            Ok(())
        }
        2 => {
            let _ = body.rb().fixed_map()?.upsert(4, VALUE)?;
            Ok(())
        }
        3 => {
            let mut m = body.rb().fixed_map()?;
            let [mut a, mut b] = m.get_disjoint_mut([&1, &2])?;
            a.set(VALUE);
            b.set(VALUE);
            Ok(())
        }
        4 => {
            let _ = body.rb().fixed_map()?.remove(&1)?;
            Ok(())
        }
        5 => body.rb().fixed_map()?.clear(),
        6 => {
            let _ = body.rb().fixed_map()?.get(&2)?;
            Ok(())
        }
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

#[inline(never)]
fn family_5(body: &mut BodyMut<'_>, op: u8) -> Result<()> {
    match op {
        0 => body.rb().indexed_map()?.insert(3, "three"),
        1 => {
            let _ = body.rb().indexed_map()?.upsert(1, "ONE-UPDATED")?;
            Ok(())
        }
        2 => body.rb().indexed_map()?.at_mut(&1)?.set("mutated"),
        3 => body.rb().indexed_map()?.at_mut(&2)?.append("-suffix"),
        4 => body.rb().indexed_map()?.at_mut(&1)?.truncate(2),
        5 => {
            let _ = body.rb().indexed_map()?.remove(&1)?;
            Ok(())
        }
        6 => body.rb().indexed_map()?.clear(),
        7 => {
            let _ = body.rb().indexed_map()?.get(&2)?;
            Ok(())
        }
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

pub fn run(id: &Address, accounts: &mut [AccountView], ix: &[u8]) -> ProgramResult {
    let [state] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    match *ix {
        [0] => initialize(state, id).map_err(Into::into),
        [6, 0] => {
            pinocchio::account_readonly::<Root>(state, id).read_verified(|_| Ok::<(), Error>(()))
        }
        [family, op] => pinocchio::account::<Root>(state, id)
            .skip_auth()
            .grow(Grow::None)?
            .edit(|mut root| {
                with_body(&mut root, |body| match family {
                    1 => family_1(body, op),
                    2 => family_2(body, op),
                    3 => family_3(body, op),
                    4 => family_4(body, op),
                    5 => family_5(body, op),
                    _ => Err(ErrorKind::InvalidBoundary.into()),
                })
            }),
        _ => Err(ProgramError::InvalidInstructionData),
    }
}
