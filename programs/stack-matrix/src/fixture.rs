//! Depth-16 wide-value stack stress fixture running through the v0.5 splice kernel.

use super::*;
use blubber::prelude::*;

#[cfg(feature = "wide")]
type Wide = [u8; 1024];
#[cfg(all(not(feature = "wide"), feature = "medium"))]
type Wide = [u8; 256];
#[cfg(not(any(feature = "wide", feature = "medium")))]
type Wide = [u8; 8];
const VALUE: Wide = [7; core::mem::size_of::<Wide>()];
const RUN: &[Wide] = &[VALUE, VALUE];

#[blubber::record]
struct Body {
    scalar: u64,
    text: Str,
    optional: Option<Wide>,
    fixed: List<Wide>,
    indexed: List<Str>,
    fixed_map: Map<u16, Wide>,
    indexed_map: Map<u16, Str>,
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
node!(N12, N11);

#[blubber::account]
struct Root {
    child: N12,
}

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
    let nested = N12Init {
        child: N11Init {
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
    root: &mut RootEdit<'_>,
    edit: impl FnOnce(&mut BodyEdit<'_>) -> Result<()>,
) -> Result<()> {
    let mut body = root
        .child_mut()
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?
        .into_child_mut()?;
    edit(&mut body)
}

#[inline(never)]
fn family_1(body: &mut BodyEdit<'_>, op: u8) -> Result<()> {
    match op {
        0 => body.set_scalar(body.scalar()? + 1),
        1 => body.text()?.set("updated-depth-16"),
        2 => body.text()?.append("-tail"),
        3 => body.text()?.truncate(2),
        4 => body.text()?.clear(),
        5 => body.optional()?.set_some(VALUE),
        6 => body.optional()?.set_none(),
        7 => body.optional()?.set(Some(VALUE)),
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

#[inline(never)]
fn family_2(body: &mut BodyEdit<'_>, op: u8) -> Result<()> {
    match op {
        0 => body.fixed()?.push(VALUE),
        1 => body.fixed()?.insert(0, VALUE),
        2 => body.fixed()?.set(0, VALUE),
        3 => body.fixed()?.extend(RUN),
        4 => body.fixed()?.insert_slice(1, RUN),
        5 => {
            let _ = body.fixed()?.remove(0)?;
            Ok(())
        }
        6 => {
            let _ = body.fixed()?.pop()?;
            Ok(())
        }
        7 => {
            let _ = body.fixed()?.swap_remove(0)?;
            Ok(())
        }
        8 => body.fixed()?.truncate(1),
        9 => body.fixed()?.clear(),
        10 => {
            let mut f = body.fixed()?.fixed_mut()?;
            let [mut a, mut b] = f.get_disjoint_mut([0, 1])?;
            a.set(VALUE);
            b.set(VALUE);
            Ok(())
        }
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

#[inline(never)]
fn family_3(body: &mut BodyEdit<'_>, op: u8) -> Result<()> {
    match op {
        0 => body.indexed()?.push("three"),
        1 => body.indexed()?.insert(0, "zero"),
        2 => body.indexed()?.set(0, "replaced"),
        3 => body.indexed()?.at_mut(0)?.set("nested-set"),
        4 => body.indexed()?.at_mut(1)?.append("-more"),
        5 => body.indexed()?.at_mut(0)?.truncate(1),
        6 => body.indexed()?.remove(0),
        7 => {
            let _ = body.indexed()?.pop()?;
            Ok(())
        }
        8 => body.indexed()?.truncate(1),
        9 => body.indexed()?.clear(),
        10 => body.indexed()?.at_mut(1)?.clear(),
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

#[inline(never)]
fn family_4(body: &mut BodyEdit<'_>, op: u8) -> Result<()> {
    match op {
        0 => {
            let _ = body.fixed_map()?.insert(3, VALUE)?;
            Ok(())
        }
        1 => {
            let _ = body.fixed_map()?.insert(1, VALUE)?;
            Ok(())
        }
        2 => body.fixed_map()?.upsert(4, VALUE, |v| {
            v[0] ^= 1;
            Ok(())
        }),
        3 => body.fixed_map()?.upsert(2, VALUE, |v| {
            v[0] ^= 1;
            Ok(())
        }),
        4 => {
            let mut m = body.fixed_map()?.fixed_mut()?;
            let [mut a, mut b] = m.get_disjoint_mut([&1, &2])?;
            a.set(VALUE);
            b.set(VALUE);
            Ok(())
        }
        5 => body.fixed_map()?.for_each_mut(|_k, mut v| {
            v.set(VALUE);
            Ok(())
        }),
        6 => {
            let _ = body.fixed_map()?.remove(&1)?;
            Ok(())
        }
        7 => body.fixed_map()?.clear(),
        8 => {
            let _ = body.fixed_map()?.get(&2)?;
            Ok(())
        }
        _ => Err(ErrorKind::InvalidBoundary.into()),
    }
}

#[inline(never)]
fn family_5(body: &mut BodyEdit<'_>, op: u8) -> Result<()> {
    match op {
        0 => {
            let _ = body.indexed_map()?.insert(3, "three")?;
            Ok(())
        }
        1 => {
            let _ = body.indexed_map()?.insert(1, "ONE-UPDATED")?;
            Ok(())
        }
        2 => body.indexed_map()?.at_mut(&1)?.set("mutated"),
        3 => body.indexed_map()?.at_mut(&2)?.append("-suffix"),
        4 => body.indexed_map()?.entry_or_insert(5, "five")?.set("FIVE"),
        5 => body.indexed_map()?.at_mut(&1)?.truncate(2),
        6 => {
            let _ = body.indexed_map()?.remove(&1)?;
            Ok(())
        }
        7 => body.indexed_map()?.clear(),
        8 => {
            let _ = body.indexed_map()?.get(&2)?;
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
        [family, op] => blubber::pinocchio::edit::<Root>(state, id, Grow::None, |root| {
            if family == 6 {
                root.validate()
            } else {
                with_body(root, |body| match family {
                    1 => family_1(body, op),
                    2 => family_2(body, op),
                    3 => family_3(body, op),
                    4 => family_4(body, op),
                    5 => family_5(body, op),
                    _ => Err(ErrorKind::InvalidBoundary.into()),
                })
            }
        })
        .map_err(Into::into),
        _ => Err(ProgramError::InvalidInstructionData),
    }
}
