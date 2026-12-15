//! Fuzz commands shared by ASan replay and genuine SDK account sessions.
use blubber::{Entry, FixedOption, List, Map, Str};
use pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};

/// Mixed fixed/indexed root with independently corruptible distant children.
#[blubber::schema(account, namespace = "tests:d21-corrupt")]
pub struct State {
    /// Checked fixed domain.
    pub flag: bool,
    /// Fixed geometry with domain-constrained keys and values.
    pub fixed: Map<bool, bool>,
    /// Indexed UTF-8 values.
    pub items: List<Str>,
    /// Indexed map with canonical byte keys.
    pub entries: Map<u8, Str>,
    /// Unselected suffix and frame sentinel.
    pub tail: Str,
}

/// Applies one fallible command. Full-width indices are never narrowed.
/// The input is exactly eight bytes; at most 32 commands run per invocation.
pub fn edit(root: &mut StateMut<'_>, command: &[u8; 8]) -> blubber::Result<()> {
    let index = u32::from_le_bytes(command[4..8].try_into().expect("four bytes")) as usize;
    let text = ["", "x", "new", "λ"][command[3] as usize % 4];
    match command[0] % 16 {
        0 => root.flag_mut().set(command[1] & 1 != 0),
        1 => root.items_mut().at_mut(index)?.set(text),
        // Byte 2 selects the list route; zero keeps the original command.
        2 => grow(root, command, index, text),
        3 => shrink(root, command[2], index),
        // Byte 2 selects the map route; zero keeps the original command.
        4 => put(root, command, text),
        5 => take(root, command),
        6 => root.fixed_mut().fill_values(command[1] & 1 != 0),
        7 => {
            let map = root.fixed_mut();
            let mut cursor = map.cursor_mut()?;
            for _ in 0..4 {
                let Some((_, mut slot)) = cursor.next()? else {
                    break;
                };
                slot.set(command[1] & 1 != 0)?;
            }
            Ok(())
        }
        8 => root
            .items_mut()
            .rewrite_from(&[text; 4][..command[1] as usize % 5]),
        9 => walk(root, command[2], text),
        10 => root.verify(),
        // The session runs foreign identity, interrupts, checked loads and reopens.
        _ => Ok(()),
    }
}

// Separate frames keep each list route within the 4,096-byte SBF stack frame.
#[inline(never)]
fn grow(
    root: &mut StateMut<'_>,
    command: &[u8; 8],
    index: usize,
    text: &str,
) -> blubber::Result<()> {
    let run = &[text; 2][..command[1] as usize % 3];
    match command[2] % 4 {
        0 => push(root, text),
        1 => insert(root, index, text),
        2 => extend(root, run),
        _ => insert_run(root, index, run),
    }
}

#[inline(never)]
fn push(root: &mut StateMut<'_>, text: &str) -> blubber::Result<()> {
    root.items_mut().push(text)
}

#[inline(never)]
fn insert(root: &mut StateMut<'_>, index: usize, text: &str) -> blubber::Result<()> {
    root.items_mut().insert(index, text)
}

#[inline(never)]
fn extend(root: &mut StateMut<'_>, run: &[&str]) -> blubber::Result<()> {
    root.items_mut().extend_from_slice(run)
}

#[inline(never)]
fn insert_run(root: &mut StateMut<'_>, index: usize, run: &[&str]) -> blubber::Result<()> {
    root.items_mut().insert_from_slice(index, run)
}

#[inline(never)]
fn shrink(root: &mut StateMut<'_>, route: u8, index: usize) -> blubber::Result<()> {
    match route % 4 {
        0 => remove(root, index),
        1 => clear(root),
        2 => truncate(root, index),
        _ => pop(root),
    }
}

#[inline(never)]
fn remove(root: &mut StateMut<'_>, index: usize) -> blubber::Result<()> {
    root.items_mut().remove(index).map(|_| ())
}

#[inline(never)]
fn clear(root: &mut StateMut<'_>) -> blubber::Result<()> {
    root.items_mut().clear()
}

#[inline(never)]
fn truncate(root: &mut StateMut<'_>, len: usize) -> blubber::Result<()> {
    root.items_mut().truncate(len)
}

#[inline(never)]
fn pop(root: &mut StateMut<'_>) -> blubber::Result<()> {
    root.items_mut().pop().map(|_| ())
}

#[inline(never)]
fn put(root: &mut StateMut<'_>, command: &[u8; 8], text: &str) -> blubber::Result<()> {
    let key = command[1];
    match command[2] % 4 {
        0 => insert_entry(root, key, text),
        1 => or_insert(root, key, text),
        2 => entry_insert(root, key, text),
        _ => replace_value(root, key, text),
    }
}

#[inline(never)]
fn insert_entry(root: &mut StateMut<'_>, key: u8, text: &str) -> blubber::Result<()> {
    root.entries_mut().insert(key, text).map(|_| ())
}

#[inline(never)]
fn or_insert(root: &mut StateMut<'_>, key: u8, text: &str) -> blubber::Result<()> {
    root.entries_mut().entry(key)?.or_insert(text).map(|_| ())
}

#[inline(never)]
fn entry_insert(root: &mut StateMut<'_>, key: u8, text: &str) -> blubber::Result<()> {
    match root.entries_mut().entry(key)? {
        Entry::Occupied(entry) => entry.insert(text).map(|_| ()),
        Entry::Vacant(entry) => entry.insert(text).map(|_| ()),
    }
}

#[inline(never)]
fn replace_value(root: &mut StateMut<'_>, key: u8, text: &str) -> blubber::Result<()> {
    match root.entries_mut().get_mut(&key)? {
        Some(mut value) => value.set(text),
        None => Ok(()),
    }
}

#[inline(never)]
fn take(root: &mut StateMut<'_>, command: &[u8; 8]) -> blubber::Result<()> {
    match command[2] % 3 {
        0 => remove_entry(root, command[1]),
        1 => clear_entries(root),
        _ => entry_remove(root, command[1]),
    }
}

#[inline(never)]
fn remove_entry(root: &mut StateMut<'_>, key: u8) -> blubber::Result<()> {
    root.entries_mut().remove(&key).map(|_| ())
}

#[inline(never)]
fn clear_entries(root: &mut StateMut<'_>) -> blubber::Result<()> {
    root.entries_mut().clear()
}

#[inline(never)]
fn entry_remove(root: &mut StateMut<'_>, key: u8) -> blubber::Result<()> {
    match root.entries_mut().entry(key)? {
        Entry::Occupied(entry) => entry.remove().map(|_| ()),
        Entry::Vacant(_) => Ok(()),
    }
}

#[inline(never)]
fn walk(root: &mut StateMut<'_>, route: u8, text: &str) -> blubber::Result<()> {
    if route.is_multiple_of(2) {
        return root
            .entries_mut()
            .try_for_each_mut(|_, slot| slot.set(text));
    }
    walk_cursor(root, text)
}

// A cursor sets at most four values; each set completes before the next visit.
#[inline(never)]
fn walk_cursor(root: &mut StateMut<'_>, text: &str) -> blubber::Result<()> {
    let mut cursor = root.entries_mut().cursor_mut()?;
    for _ in 0..4 {
        let Some((_, mut slot)) = cursor.next()? else {
            break;
        };
        slot.set(text)?;
    }
    Ok(())
}

/// Exercises fallible selections, domains and fused iteration on corrupt bytes.
/// Returns a digest of the observed value: present text, a miss or visited pairs.
pub fn read(root: StateRef<'_>, command: &[u8; 8]) -> blubber::Result<u64> {
    let index = u32::from_le_bytes(command[4..8].try_into().expect("four bytes")) as usize;
    match command[0] % 6 {
        0 => root.try_flag().map(u64::from),
        1 => Ok(text(root.try_items()?.try_get(index)?)),
        2 => Ok(text(root.try_entries()?.try_get(&command[1])?)),
        3 => {
            let mut iter = root.try_fixed()?.try_iter();
            let mut hash = SEED;
            for _ in 0..32 {
                match iter.next() {
                    Some(Ok((key, value))) => hash = mix(hash, &[u8::from(key), u8::from(value)]),
                    Some(Err(error)) => {
                        assert!(iter.next().is_none());
                        assert!(iter.next().is_none());
                        return Err(error);
                    }
                    None => {
                        assert!(iter.next().is_none());
                        break;
                    }
                }
            }
            Ok(hash >> 1)
        }
        4 => root.try_tail().map(|tail| digest(tail.as_bytes())),
        _ => root.verify().map(|()| 0),
    }
}

/// Read digest of an absent selection; real digests clear the top bit.
pub const MISSING: u64 = u64::MAX;
const SEED: u64 = 0xcbf2_9ce4_8422_2325;

fn mix(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// FNV-1a over observed bytes, shifted so it never equals [`MISSING`].
pub fn digest(bytes: &[u8]) -> u64 {
    mix(SEED, bytes) >> 1
}

fn text(value: Option<&str>) -> u64 {
    value.map_or(MISSING, |value| digest(value.as_bytes()))
}

/// Trace bytes per command: result code, read digest and poison flag.
pub const RECORD: usize = 17;
/// Most commands per invocation.
pub const COMMANDS: usize = 32;
/// Trace bytes before the snapshot: records, then the final account length.
pub const TRACE: usize = COMMANDS * RECORD + 4;
/// Mode value for the self-invoked callee of a CPI reopen.
pub const CALLEE: u8 = 4;
/// Mode bit selecting the extended SBF corrupt fixture ([`RichState`]).
pub const RICH_MODE: u8 = 8;

/// Fixed equal-width enum with domain-constrained bool payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
pub enum RichSide {
    /// Bid side flag.
    Bid(bool) = 3,
    /// Ask side flag.
    Ask {
        /// Active flag.
        active: bool,
    } = 9,
}

/// Padded fixed-width enum (`#[blubber(padded)]`) with unequal variant widths.
#[derive(Clone, Copy, Debug, PartialEq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
pub enum RichPadded {
    /// Unit variant (5 zero padding bytes).
    Empty = 0,
    /// Single boolean payload (4 zero padding bytes).
    Flag(bool) = 1,
    /// Single-precision float payload (1 zero padding byte).
    Price(f32) = 2,
    /// Fixed-width option payload (0 trailing padding bytes).
    Opt(FixedOption<u32>) = 5,
}

/// Variable-width tagged enum exercising unit, float, and named UTF-8 variants.
#[blubber::schema]
#[repr(u8)]
pub enum RichOrder {
    /// Unit variant.
    Idle = 0,
    /// Double-precision float tuple variant.
    Quoted(f64) = 2,
    /// Named struct variant with a byte scalar and UTF-8 string.
    Filled {
        /// Fill counter.
        count: u8,
        /// Fill note.
        note: Str,
    } = 255,
}

/// Extended SBF corrupt target covering floats, enums, `#13` padded/FixedOption, and V4 ops.
#[blubber::schema(account, namespace = "tests:d21-corrupt-rich")]
pub struct RichState {
    /// Single-precision float leaf.
    pub single: f32,
    /// Double-precision float leaf.
    pub double: f64,
    /// Equal-width fixed enum.
    pub side: RichSide,
    /// Padded fixed-width enum (`#[blubber(padded)]`).
    pub padded: RichPadded,
    /// Fixed-width option holding a float.
    pub opt_f32: FixedOption<f32>,
    /// Fixed-width option holding a bool.
    pub opt_bool: FixedOption<bool>,
    /// Variable-width enum.
    pub order: RichOrder,
    /// Fixed list of floats exercising V4 `remove_range` and `retain`.
    pub scores: List<f32>,
    /// Indexed map of variable enums exercising V4 `remove_range` and `retain`.
    pub orders: Map<u8, RichOrder>,
    /// Unselected suffix and frame sentinel.
    pub tail: Str,
}

/// Deterministic `f32` value table used by [`rich_edit`], including `-0.0`,
/// canonical NaN, and a non-canonical NaN that must canonicalize on write.
pub fn rich_f32(sel: u8) -> f32 {
    match sel % 6 {
        0 => 0.0,
        1 => -0.0,
        2 => 1.5,
        3 => f32::INFINITY,
        4 => f32::from_bits(0x7fc0_0000),
        _ => f32::from_bits(0xffc0_0001),
    }
}

/// Deterministic `f64` value table used by [`rich_edit`], including `-0.0`,
/// canonical NaN, and a non-canonical NaN that must canonicalize on write.
pub fn rich_f64(sel: u8) -> f64 {
    match sel % 6 {
        0 => 0.0,
        1 => -0.0,
        2 => -42.25,
        3 => f64::NEG_INFINITY,
        4 => f64::from_bits(0x7ff8_0000_0000_0000),
        _ => f64::from_bits(0xfff8_0000_0000_0042),
    }
}

/// Deterministic [`RichPadded`] value selected from command bytes.
pub fn rich_padded(sel: u8, arg: u8) -> RichPadded {
    match sel % 5 {
        0 => RichPadded::Empty,
        1 => RichPadded::Flag(arg & 1 != 0),
        2 => RichPadded::Price(rich_f32(arg)),
        3 => RichPadded::Opt(FixedOption::none()),
        _ => RichPadded::Opt(FixedOption::some(u32::from(arg).wrapping_mul(17))),
    }
}

/// Deterministic [`RichOrderInit`] value selected from command bytes.
pub fn rich_order(sel: u8, arg: u8, text_sel: u8) -> RichOrderInit<'static> {
    let note = ["", "x", "new", "λ"][text_sel as usize % 4];
    match sel % 3 {
        0 => RichOrderInit::Idle,
        1 => RichOrderInit::Quoted(rich_f64(arg)),
        _ => RichOrderInit::Filled { count: arg, note },
    }
}

/// Deterministic read digest for [`RichPadded`].
pub fn padded_digest(value: RichPadded) -> u64 {
    let mut buf = [0u8; 6];
    blubber::Fixed::encode_into(value, &mut buf);
    digest(&buf)
}

fn order_digest(value: RichOrderRef<'_>) -> blubber::Result<u64> {
    match value {
        RichOrderRef::Idle => Ok(digest(&[0])),
        RichOrderRef::Quoted(v) => {
            let mut buf = [0u8; 9];
            buf[0] = 2;
            buf[1..9].copy_from_slice(&v.to_bits().to_le_bytes());
            Ok(digest(&buf))
        }
        RichOrderRef::Filled(filled) => {
            let count = filled.try_count()?;
            let note = filled.try_note()?;
            let hash = mix(mix(SEED, &[255, count]), note.as_bytes());
            Ok(hash >> 1)
        }
    }
}

/// Exercises fallible reads on [`RichState`] across floats, enums, `#13` padded
/// enums, `FixedOption<T>`, and collections.
#[inline(never)]
pub fn rich_read(root: RichStateRef<'_>, command: &[u8; 8]) -> blubber::Result<u64> {
    let index = u32::from_le_bytes(command[4..8].try_into().expect("four bytes")) as usize;
    match command[0] % 10 {
        0 => root.try_single().map(|v| u64::from(v.to_bits())),
        1 => root.try_double().map(f64::to_bits),
        2 => root.try_side().map(|s| match s {
            RichSide::Bid(b) => u64::from(b),
            RichSide::Ask { active } => 2 + u64::from(active),
        }),
        3 => root.try_padded().map(padded_digest),
        4 => root
            .try_opt_f32()
            .map(|o| o.into_inner().map_or(MISSING, |v| u64::from(v.to_bits()))),
        5 => root
            .try_opt_bool()
            .map(|o| o.into_inner().map_or(MISSING, u64::from)),
        6 => order_digest(root.try_order()?),
        7 => Ok(root
            .try_scores()?
            .try_get(index)?
            .map_or(MISSING, |v| u64::from(v.to_bits()))),
        8 => match root.try_orders()?.try_get(&command[1])? {
            None => Ok(MISSING),
            Some(order) => order_digest(order),
        },
        _ => {
            if command[1] & 1 == 0 {
                root.verify().map(|()| 0)
            } else {
                root.try_tail().map(|t| digest(t.as_bytes()))
            }
        }
    }
}

/// Applies one fallible edit command to [`RichState`]. Each arm is outline-called
/// to stay well under the 4,096-byte SBF stack frame limit.
#[inline(never)]
pub fn rich_edit(root: &mut RichStateMut<'_>, command: &[u8; 8]) -> blubber::Result<()> {
    match command[0] % 12 {
        0 => rich_set_single(root, command[1]),
        1 => rich_set_double(root, command[1]),
        2 => rich_set_side(root, command[1]),
        3 => rich_set_padded(root, command[1], command[2]),
        4 => rich_set_opt_f32(root, command[1], command[2]),
        5 => rich_set_opt_bool(root, command[1]),
        6 => rich_set_order(root, command[1], command[2], command[3]),
        7 => rich_scores_op(root, command),
        8 => rich_orders_op(root, command),
        9 => rich_set_tail(root, command[3]),
        10 => root.verify(),
        _ => Ok(()),
    }
}

#[inline(never)]
fn rich_set_single(root: &mut RichStateMut<'_>, sel: u8) -> blubber::Result<()> {
    root.single_mut().set(rich_f32(sel))
}

#[inline(never)]
fn rich_set_double(root: &mut RichStateMut<'_>, sel: u8) -> blubber::Result<()> {
    root.double_mut().set(rich_f64(sel))
}

#[inline(never)]
fn rich_set_side(root: &mut RichStateMut<'_>, arg: u8) -> blubber::Result<()> {
    let side = if arg & 2 == 0 {
        RichSide::Bid(arg & 1 != 0)
    } else {
        RichSide::Ask {
            active: arg & 1 != 0,
        }
    };
    root.side_mut().set(side)
}

#[inline(never)]
fn rich_set_padded(root: &mut RichStateMut<'_>, sel: u8, arg: u8) -> blubber::Result<()> {
    root.padded_mut().set(rich_padded(sel, arg))
}

#[inline(never)]
fn rich_set_opt_f32(root: &mut RichStateMut<'_>, sel: u8, arg: u8) -> blubber::Result<()> {
    let value = if sel & 1 == 0 {
        FixedOption::none()
    } else {
        FixedOption::some(rich_f32(arg))
    };
    root.opt_f32_mut().set(value)
}

#[inline(never)]
fn rich_set_opt_bool(root: &mut RichStateMut<'_>, arg: u8) -> blubber::Result<()> {
    let value = match arg % 3 {
        0 => FixedOption::none(),
        1 => FixedOption::some(false),
        _ => FixedOption::some(true),
    };
    root.opt_bool_mut().set(value)
}

#[inline(never)]
fn rich_set_order(
    root: &mut RichStateMut<'_>,
    sel: u8,
    arg: u8,
    text_sel: u8,
) -> blubber::Result<()> {
    root.order_mut().set(rich_order(sel, arg, text_sel))
}

#[inline(never)]
fn rich_scores_op(root: &mut RichStateMut<'_>, command: &[u8; 8]) -> blubber::Result<()> {
    match command[2] % 4 {
        0 => rich_scores_push(root, command[1]),
        1 => rich_scores_remove_range(root, command[4] as usize, command[5] as usize),
        2 => rich_scores_retain(root, command[1]),
        _ => rich_scores_clear(root),
    }
}

#[inline(never)]
fn rich_scores_push(root: &mut RichStateMut<'_>, sel: u8) -> blubber::Result<()> {
    root.scores_mut().push(rich_f32(sel))
}

#[inline(never)]
fn rich_scores_remove_range(
    root: &mut RichStateMut<'_>,
    start: usize,
    end: usize,
) -> blubber::Result<()> {
    root.scores_mut().remove_range(start..end).map(|_| ())
}

#[inline(never)]
fn rich_scores_retain(root: &mut RichStateMut<'_>, mask: u8) -> blubber::Result<()> {
    let mut idx = 0u8;
    root.scores_mut()
        .retain(|_| {
            let keep = (mask >> (idx % 8)) & 1 != 0;
            idx = idx.wrapping_add(1);
            keep
        })
        .map(|_| ())
}

#[inline(never)]
fn rich_scores_clear(root: &mut RichStateMut<'_>) -> blubber::Result<()> {
    root.scores_mut().clear()
}

#[inline(never)]
fn rich_orders_op(root: &mut RichStateMut<'_>, command: &[u8; 8]) -> blubber::Result<()> {
    match command[2] % 4 {
        0 => rich_orders_insert(root, command[1] % 8, command[3], command[4], command[5]),
        1 => rich_orders_remove(root, command[1] % 8),
        2 => rich_orders_remove_range(root, command[4] % 8, command[5] % 8),
        _ => rich_orders_retain(root, command[1]),
    }
}

#[inline(never)]
fn rich_orders_insert(
    root: &mut RichStateMut<'_>,
    key: u8,
    sel: u8,
    arg: u8,
    text_sel: u8,
) -> blubber::Result<()> {
    root.orders_mut()
        .insert(key, rich_order(sel, arg, text_sel))
        .map(|_| ())
}

#[inline(never)]
fn rich_orders_remove(root: &mut RichStateMut<'_>, key: u8) -> blubber::Result<()> {
    root.orders_mut().remove(&key).map(|_| ())
}

#[inline(never)]
fn rich_orders_remove_range(root: &mut RichStateMut<'_>, lo: u8, hi: u8) -> blubber::Result<()> {
    root.orders_mut().remove_range(lo..=hi).map(|_| ())
}

#[inline(never)]
fn rich_orders_retain(root: &mut RichStateMut<'_>, mask: u8) -> blubber::Result<()> {
    root.orders_mut()
        .retain(|key, _| (mask >> (key % 8)) & 1 != 0)
        .map(|_| ())
}

#[inline(never)]
fn rich_set_tail(root: &mut RichStateMut<'_>, text_sel: u8) -> blubber::Result<()> {
    let text = ["", "x", "new", "λ"][text_sel as usize % 4];
    root.tail_mut().set(text)
}

#[inline(never)]
fn run_rich(
    id: &Address,
    accounts: &mut [AccountView],
    mode: u8,
    commands: &[u8],
) -> ProgramResult {
    use blubber::{pinocchio::ReadStore, ReadStorage, WriteStorage};
    let [account, trace] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let mut output = trace.try_borrow_mut()?;
    if output.len() != TRACE + account.data_len() || commands.len() > COMMANDS * 8 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let (records, snapshot) = output.split_at_mut(COMMANDS * RECORD);
    let (records, _) = records.as_chunks_mut::<RECORD>();
    if mode & 1 == 0 {
        let store = ReadStore::new(account, id)?;
        for (command, out) in commands.as_chunks::<8>().0.iter().zip(records.iter_mut()) {
            let result = if mode & 2 == 0 {
                store.load::<RichState>()
            } else {
                store.load_checked::<RichState>()
            }
            .and_then(|root| rich_read(root, command));
            record(out, result, false);
        }
        publish(snapshot, store.bytes());
    } else {
        let mut store = open(account, id)?;
        for (command, out) in commands.as_chunks::<8>().0.iter().zip(records.iter_mut()) {
            let op = command[0] % 12;
            if op == 11 && command[1] & 1 != 0 {
                drop(store);
                store = open(account, id)?;
            }
            let result = if op == 11 && command[1] & 1 == 0 {
                store.load_checked::<RichState>().map(|_| ())
            } else {
                let loaded = if mode & 2 == 0 {
                    store.load::<RichState>()
                } else {
                    store.load_checked::<RichState>()
                };
                loaded.and_then(|mut root| rich_edit(&mut root, command))
            };
            record(out, result.map(|()| 0), store.is_poisoned());
        }
        publish(snapshot, store.bytes());
    }
    Ok(())
}

/// Executes authenticated lazy or checked ingress under real SDK guards.
/// Expected library failures are returned as trace words, so partial bytes and
/// poison can be inspected before transaction rollback. VM faults fail the run.
///
/// Edit commands 14 and 15 first complete the session. Drop trims to a
/// well-formed used length, and volatile poison does not survive. Command 15
/// also invokes this program on the account before the new session opens.
pub fn run(id: &Address, accounts: &mut [AccountView], ix: &[u8]) -> ProgramResult {
    use blubber::{pinocchio::ReadStore, ReadStorage, WriteStorage};
    let [mode, commands @ ..] = ix else {
        return Err(ProgramError::InvalidInstructionData);
    };
    if *mode == CALLEE {
        return callee(id, accounts);
    }
    if *mode & RICH_MODE != 0 {
        return run_rich(id, accounts, *mode, commands);
    }
    let [account, trace] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let mut output = trace.try_borrow_mut()?;
    if output.len() != TRACE + account.data_len() || commands.len() > COMMANDS * 8 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let (records, snapshot) = output.split_at_mut(COMMANDS * RECORD);
    let (records, _) = records.as_chunks_mut::<RECORD>();
    if mode & 1 == 0 {
        let store = ReadStore::new(account, id)?;
        for (command, out) in commands.as_chunks::<8>().0.iter().zip(records.iter_mut()) {
            let result = if mode & 2 == 0 {
                store.load::<State>()
            } else {
                store.load_checked::<State>()
            }
            .and_then(|root| read(root, command));
            record(out, result, false);
        }
        publish(snapshot, store.bytes());
    } else {
        let mut store = open(account, id)?;
        for (command, out) in commands.as_chunks::<8>().0.iter().zip(records.iter_mut()) {
            let op = command[0] % 16;
            if op == 14 || op == 15 {
                drop(store);
                if op == 15 {
                    reenter(id, account)?;
                }
                store = open(account, id)?;
            }
            let result = if op == 11 {
                store.load::<super::Numbers>().map(|_| ())
            } else if op == 12 {
                interrupt(blubber::raw::backend(&mut store))
            } else if op == 13 {
                store.load_checked::<State>().map(|_| ())
            } else {
                let loaded = if mode & 2 == 0 {
                    store.load::<State>()
                } else {
                    store.load_checked::<State>()
                };
                loaded.and_then(|mut root| edit(&mut root, command))
            };
            record(out, result.map(|()| 0), store.is_poisoned());
        }
        // Observe physical spare before the ordinary best-effort Drop trim.
        publish(snapshot, store.bytes());
    }
    Ok(())
}

fn open<'a>(
    account: &'a mut AccountView,
    id: &Address,
) -> blubber::Result<blubber::pinocchio::Store<'a>> {
    use blubber::pinocchio::{Funding, Headroom, Store};
    Store::new_with_headroom(account, id, Funding::Prepaid, Headroom::UpTo(0))
}

// Self-CPI with the account writable; the runtime syncs it across the call.
fn reenter(id: &Address, account: &AccountView) -> ProgramResult {
    use pinocchio::instruction::{InstructionAccount, InstructionView};
    pinocchio::cpi::invoke::<1, _>(
        &InstructionView {
            program_id: id,
            accounts: &[InstructionAccount::writable(account.address())],
            data: &[0x77, CALLEE],
        },
        &[account],
    )
}

// Lazy typed access inside the callee. Its result is dropped: an error would
// abort the caller's whole history, and host replay has no callee to mirror.
fn callee(id: &Address, accounts: &[AccountView]) -> ProgramResult {
    let [account] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    let store = blubber::pinocchio::ReadStore::new(account, id)?;
    let _ = store.load::<State>().and_then(|root| root.verify());
    Ok(())
}

fn record(out: &mut [u8], result: blubber::Result<u64>, poisoned: bool) {
    let value = result.as_ref().map_or(0, |value| *value);
    out[..8].copy_from_slice(&code(result.map(|_| ())).to_le_bytes());
    out[8..16].copy_from_slice(&value.to_le_bytes());
    out[16] = u8::from(poisoned);
}

// Final length word, then the exposed bytes; a trimmed account leaves zeros.
fn publish(snapshot: &mut [u8], bytes: &[u8]) {
    let (len, rest) = snapshot.split_at_mut(4);
    len.copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    rest[..bytes.len()].copy_from_slice(bytes);
}

/// Stable trace encoding; zero denotes success, errors use the SDK conversion.
pub fn code(result: blubber::Result<()>) -> u64 {
    result.map_or_else(|error| u64::from(ProgramError::from(error)), |()| 0)
}

/// Simulates a returned custom encoder error after its first exact slot write.
/// Raw publication ends approved history; only explicit checked recovery may
/// admit it again. No panic or unwind is intercepted by the corrupt target.
pub fn interrupt(store: &mut dyn blubber::raw::Backend) -> blubber::Result<()> {
    use blubber_core::raw::{InlinePath, RewritePlan};
    blubber::raw::rewrite_collection(
        store,
        &blubber_core::Layout::Flat {
            checked: <State as blubber::RootSchema>::__layout(),
        },
        &InlinePath::root_field(2),
        (State::DISCRIMINATOR, <State as blubber::Schema>::MIN_SIZE),
        |view| {
            let count = u32::from_le_bytes(
                view.bytes()
                    .get(..4)
                    .ok_or(blubber::ErrorKind::Truncated)?
                    .try_into()
                    .expect("four bytes"),
            );
            if count == 0 || count > 4 {
                return Err(blubber::ErrorKind::InvalidBoundary.into());
            }
            Ok((
                RewritePlan::check(view.bytes(), &view.layout(), count, 3 * count)?,
                (),
            ))
        },
        |(), stream| {
            stream.prepare_slot(3)?;
            stream.destination().copy_from_slice(b"new");
            Err(blubber::ErrorKind::InvalidBoundary.into())
        },
    )
}

#[cfg(all(test, not(target_os = "solana")))]
mod tests {
    use super::*;
    use blubber::{Error, ErrorKind, ReadStorage, SliceStore};

    fn make_rich_account() -> Vec<u8> {
        let mut buf = vec![0u8; 512];
        let mut store = SliceStore::new(&mut buf);
        RichState::initialize(
            &mut store,
            RichStateInit {
                single: -0.0,
                double: f64::from_bits(0x7ff8_0000_0000_0000),
                side: RichSide::Bid(true),
                padded: RichPadded::Flag(true),
                opt_f32: FixedOption::none(),
                opt_bool: FixedOption::some(true),
                order: RichOrderInit::Filled {
                    count: 2,
                    note: "ok",
                },
                scores: &[-0.0, 1.5, f32::from_bits(0x7fc0_0000)],
                orders: &[
                    (1, RichOrderInit::Idle),
                    (3, RichOrderInit::Quoted(-0.0)),
                    (
                        5,
                        RichOrderInit::Filled {
                            count: 7,
                            note: "λ",
                        },
                    ),
                ],
                tail: "sentinel",
            },
        )
        .unwrap()
        .commit()
        .unwrap();
        buf
    }

    #[test]
    fn rich_state_reads_edits_and_corruption_targets() {
        let initial = make_rich_account();
        // Verify all 10 read opcodes succeed on a valid account.
        let root = RichState::load(&initial).unwrap();
        for op in 0..10u8 {
            rich_read(root, &[op, 1, 0, 0, 0, 0, 0, 0]).unwrap();
        }
        assert_eq!(
            rich_read(root, &[0, 0, 0, 0, 0, 0, 0, 0]).unwrap(),
            u64::from((-0.0f32).to_bits())
        );

        // Verify all 12 edit opcodes + V4 scores/orders remove_range & retain.
        let mut bytes = initial.clone();
        let mut store = SliceStore::new(&mut bytes);
        for cmd in [
            [0, 5, 0, 0, 0, 0, 0, 0],           // non-canonical f32 NaN -> canonicalizes
            [1, 5, 0, 0, 0, 0, 0, 0],           // non-canonical f64 NaN -> canonicalizes
            [2, 3, 0, 0, 0, 0, 0, 0],           // side Ask(true)
            [3, 2, 5, 0, 0, 0, 0, 0],           // padded Price(NaN -> canonicalizes)
            [4, 1, 1, 0, 0, 0, 0, 0],           // opt_f32 Some(-0.0)
            [5, 0, 0, 0, 0, 0, 0, 0],           // opt_bool None
            [6, 1, 5, 0, 0, 0, 0, 0],           // order Quoted(NaN -> canonicalizes)
            [7, 2, 0, 0, 0, 0, 0, 0],           // scores push
            [7, 0b101, 2, 0, 0, 0, 0, 0],       // scores retain
            [7, 0, 1, 0, 0, 1, 0, 0],           // scores remove_range 0..1
            [8, 2, 0, 2, 9, 3, 0, 0],           // orders insert
            [8, 0b1111_1101, 3, 0, 0, 0, 0, 0], // orders retain
            [8, 0, 2, 0, 2, 3, 0, 0],           // orders remove_range 2..=3
            [9, 0, 0, 2, 0, 0, 0, 0],           // tail
            [10, 0, 0, 0, 0, 0, 0, 0],          // verify
        ] {
            let mut root = RichState::load_checked_mut(&mut store).unwrap();
            rich_edit(&mut root, &cmd).unwrap();
        }
        assert_eq!(&store.bytes()[12..16], &0x7fc0_0000u32.to_le_bytes());
        assert_eq!(
            &store.bytes()[16..24],
            &0x7ff8_0000_0000_0000u64.to_le_bytes()
        );
        RichState::load(store.bytes()).unwrap();

        // Directed corruption checks on RichState fixed fields:
        // f32 non-canonical NaN @ 12
        let mut bad = initial.clone();
        bad[12..16].copy_from_slice(&0xffc0_0001u32.to_le_bytes());
        assert_eq!(
            RichState::load(&bad).err(),
            Some(Error::new(ErrorKind::InvalidFloat, 12))
        );
        // Padded enum nonzero pad @ 28
        let mut bad = initial.clone();
        bad[28] = 0x42;
        assert_eq!(
            RichState::load(&bad).err(),
            Some(Error::new(ErrorKind::InvalidPadding, 28))
        );
        // Padded enum active-before-pad precedence (bad bool @ 27 + bad pad @ 28 -> InvalidBool @ 27)
        let mut bad = initial.clone();
        bad[27] = 2;
        bad[28] = 0xff;
        assert_eq!(
            RichState::load(&bad).err(),
            Some(Error::new(ErrorKind::InvalidBool, 27))
        );
        // FixedOption<f32>::None nonzero pad @ 34
        let mut bad = initial.clone();
        bad[34] = 1;
        assert_eq!(
            RichState::load(&bad).err(),
            Some(Error::new(ErrorKind::InvalidPadding, 34))
        );
        // FixedOption<bool> bad tag @ 37
        let mut bad = initial.clone();
        bad[37] = 2;
        assert_eq!(
            RichState::load(&bad).err(),
            Some(Error::new(ErrorKind::InvalidTag, 37))
        );
    }
}
