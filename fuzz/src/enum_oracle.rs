//! Independent Format-1 reference model and schemas for additive enum fuzzing.

use blubber::{Error, ErrorKind, List, Map, Str};
use std::collections::BTreeMap;

/// Independently constructed canonical Format-1 descriptor for [`FuzzEnumAccount`]
/// (derived directly from SPEC.md without referencing production `WIRE_DESCRIPTOR_BYTES`).
const EXPECTED_DESCRIPTOR_HEX: &str = concat!(
    "01000000090200000001000000040000000500000000000000000000000000000000",
    "140000000b02020000000301010000000309010100000003",
    "01000000010000000000000000",
    "520000000b010300000000000101050000000102000000ff0139000000090100000001000000010000000200000000000000000000000000000000050000000101000000010000000100000000000000000100000005",
    "02000000010100000000000000",
    "62000000080106000000010100000000520000000b010300000000000101050000000102000000ff0139000000090100000001000000010000000200000000000000000000000000000000050000000101000000010000000100000000000000000100000005",
    "03000000010200000000000000",
    "1a0000000701140000000b02020000000301010000000309010100000003",
    "04000000010300000000000000",
    "0100000005",
);

/// Independently computed D21 discriminator for `namespace = "fuzz:enum-account"`,
/// `epoch = 0`, and `EXPECTED_DESCRIPTOR_HEX`: `SHA-256(preimage)[..8]`.
pub(crate) const EXPECTED_DISCRIMINATOR: [u8; 8] = [0xa3, 0xfb, 0x3e, 0x1b, 0xfd, 0x19, 0x42, 0x01];

/// Verifies that the production derive emits the exact pinned Format-1 descriptor
/// and discriminator for [`FuzzEnumAccount`].
pub(crate) fn check_enum_identity() {
    let expected_desc: Vec<u8> = (0..EXPECTED_DESCRIPTOR_HEX.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&EXPECTED_DESCRIPTOR_HEX[i..i + 2], 16).unwrap())
        .collect();
    assert_eq!(
        FuzzEnumAccount::WIRE_DESCRIPTOR_BYTES,
        expected_desc.as_slice(),
        "FuzzEnumAccount wire descriptor drifted from pinned Format-1 reference"
    );
    assert_eq!(
        FuzzEnumAccount::DISCRIMINATOR,
        EXPECTED_DISCRIMINATOR,
        "FuzzEnumAccount discriminator drifted from pinned Format-1 reference"
    );
}

/// Variable-width tagged enum exercising unit, tuple, and named variants including tag 255.
#[blubber::schema]
#[repr(u8)]
pub(crate) enum FuzzOrder {
    Idle = 0,
    Queued(u16) = 1,
    Filled { count: u8, note: Str } = 255,
}

/// Fixed-width tagged enum with domain-constrained bool payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
pub(crate) enum FuzzSide {
    Bid(bool) = 3,
    Ask { active: bool } = 9,
}

/// Account carrying variable/fixed enums, enum-in-map, fixed-enum list, and a sibling tail.
#[blubber::schema(account, namespace = "fuzz:enum-account")]
pub(crate) struct FuzzEnumAccount {
    pub(crate) side: FuzzSide,
    pub(crate) state: FuzzOrder,
    pub(crate) orders: Map<u8, FuzzOrder>,
    pub(crate) fixed_list: List<FuzzSide>,
    pub(crate) sibling: Str,
}

/// Independent logical value for [`FuzzOrder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RefOrder {
    Idle,
    Queued(u16),
    Filled { count: u8, note: String },
}

/// Independent logical value for [`FuzzSide`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RefSide {
    Bid(bool),
    Ask(bool),
}

impl RefSide {
    pub(crate) fn to_prod(self) -> FuzzSide {
        match self {
            Self::Bid(v) => FuzzSide::Bid(v),
            Self::Ask(active) => FuzzSide::Ask { active },
        }
    }

    pub(crate) fn from_prod(value: FuzzSide) -> Self {
        match value {
            FuzzSide::Bid(v) => Self::Bid(v),
            FuzzSide::Ask { active } => Self::Ask(active),
        }
    }
}

/// Independent logical value for [`FuzzEnumAccount`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RefAccount {
    pub(crate) side: RefSide,
    pub(crate) state: RefOrder,
    pub(crate) orders: BTreeMap<u8, RefOrder>,
    pub(crate) fixed_list: Vec<RefSide>,
    pub(crate) sibling: String,
}

/// Observable return value from a modeled enum edit step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditOutcome {
    Unit,
    OptionUnit(bool),
    OptionSide(Option<RefSide>),
}

pub(crate) fn note_for(selector: u8) -> &'static str {
    const NOTES: &[&str] = &[
        "",
        "a",
        "ok",
        "λ-utf8",
        "medium-enum-note",
        "longer-enum-payload-to-force-shift-and-release",
    ];
    NOTES[selector as usize % NOTES.len()]
}

pub(crate) fn order_for(cmd: &[u8; 4]) -> (FuzzOrderInit<'static>, RefOrder) {
    match cmd[1] % 3 {
        0 => (FuzzOrderInit::Idle, RefOrder::Idle),
        1 => {
            let v = u16::from_le_bytes([cmd[2], cmd[3]]);
            (FuzzOrderInit::Queued(v), RefOrder::Queued(v))
        }
        _ => {
            let note = note_for(cmd[3]);
            (
                FuzzOrderInit::Filled {
                    count: cmd[2],
                    note,
                },
                RefOrder::Filled {
                    count: cmd[2],
                    note: note.to_string(),
                },
            )
        }
    }
}

pub(crate) fn side_for(byte: u8) -> RefSide {
    if byte & 2 == 0 {
        RefSide::Bid(byte & 1 != 0)
    } else {
        RefSide::Ask(byte & 1 != 0)
    }
}

impl RefOrder {
    pub(crate) fn from_owned(value: FuzzOrderOwned) -> Self {
        match value {
            FuzzOrderOwned::Idle => Self::Idle,
            FuzzOrderOwned::Queued(v) => Self::Queued(v),
            FuzzOrderOwned::Filled { count, note } => Self::Filled { count, note },
        }
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        match self {
            Self::Idle => vec![0],
            Self::Queued(v) => {
                let mut out = vec![1];
                out.extend_from_slice(&v.to_le_bytes());
                out
            }
            Self::Filled { count, note } => {
                let mut out = vec![255, *count];
                out.extend_from_slice(note.as_bytes());
                out
            }
        }
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, ErrorKind> {
        let Some((&tag, rest)) = bytes.split_first() else {
            return Err(ErrorKind::Truncated);
        };
        match tag {
            0 => {
                if rest.is_empty() {
                    Ok(Self::Idle)
                } else {
                    Err(ErrorKind::InvalidBoundary)
                }
            }
            1 => {
                if rest.len() < 2 {
                    Err(ErrorKind::Truncated)
                } else if rest.len() > 2 {
                    Err(ErrorKind::InvalidBoundary)
                } else {
                    Ok(Self::Queued(u16::from_le_bytes([rest[0], rest[1]])))
                }
            }
            255 => {
                let Some((&count, note_bytes)) = rest.split_first() else {
                    return Err(ErrorKind::Truncated);
                };
                let note = core::str::from_utf8(note_bytes)
                    .map_err(|_| ErrorKind::InvalidUtf8)?
                    .to_string();
                Ok(Self::Filled { count, note })
            }
            _ => Err(ErrorKind::InvalidTag),
        }
    }
}

impl RefSide {
    pub(crate) fn encode(self) -> [u8; 2] {
        match self {
            Self::Bid(v) => [3, u8::from(v)],
            Self::Ask(v) => [9, u8::from(v)],
        }
    }

    /// Matches `Fixed::decode` precedence: width check first, then tag, then bool domain.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, ErrorKind> {
        if bytes.len() < 2 {
            return Err(ErrorKind::Truncated);
        }
        if bytes.len() > 2 {
            return Err(ErrorKind::InvalidBoundary);
        }
        let tag = bytes[0];
        if !matches!(tag, 3 | 9) {
            return Err(ErrorKind::InvalidTag);
        }
        let flag = match bytes[1] {
            0 => false,
            1 => true,
            _ => return Err(ErrorKind::InvalidBool),
        };
        Ok(if tag == 3 {
            Self::Bid(flag)
        } else {
            Self::Ask(flag)
        })
    }

    /// Matches `View::validate` (`partition_enum`) precedence: tag check before fixed-width check.
    pub(crate) fn validate(bytes: &[u8]) -> Result<Self, ErrorKind> {
        let Some((&tag, rest)) = bytes.split_first() else {
            return Err(ErrorKind::Truncated);
        };
        if !matches!(tag, 3 | 9) {
            return Err(ErrorKind::InvalidTag);
        }
        if rest.is_empty() {
            return Err(ErrorKind::Truncated);
        }
        if rest.len() > 1 {
            return Err(ErrorKind::InvalidBoundary);
        }
        let flag = match rest[0] {
            0 => false,
            1 => true,
            _ => return Err(ErrorKind::InvalidBool),
        };
        Ok(if tag == 3 {
            Self::Bid(flag)
        } else {
            Self::Ask(flag)
        })
    }
}

impl RefAccount {
    pub(crate) fn from_owned(value: FuzzEnumAccountOwned) -> Self {
        Self {
            side: RefSide::from_prod(value.side),
            state: RefOrder::from_owned(value.state),
            orders: value
                .orders
                .into_iter()
                .map(|(k, v)| (k, RefOrder::from_owned(v)))
                .collect(),
            fixed_list: value
                .fixed_list
                .into_iter()
                .map(RefSide::from_prod)
                .collect(),
            sibling: value.sibling,
        }
    }

    /// Independent Format-1 payload encoder (no production codec).
    pub(crate) fn encode_root(&self) -> Vec<u8> {
        let state = self.state.encode();
        let orders = encode_order_map(&self.orders);
        let mut fixed_list = Vec::with_capacity(4 + self.fixed_list.len() * 2);
        fixed_list.extend_from_slice(&(self.fixed_list.len() as u32).to_le_bytes());
        for side in &self.fixed_list {
            fixed_list.extend_from_slice(&side.encode());
        }
        let sibling = self.sibling.as_bytes();

        // Struct with 1 fixed field (side: 2 bytes) and 4 variable fields (3 directory ends).
        let end0 = state.len() as u32;
        let end1 = end0 + orders.len() as u32;
        let end2 = end1 + fixed_list.len() as u32;
        let mut out = Vec::new();
        out.extend_from_slice(&self.side.encode());
        out.extend_from_slice(&end0.to_le_bytes());
        out.extend_from_slice(&end1.to_le_bytes());
        out.extend_from_slice(&end2.to_le_bytes());
        out.extend_from_slice(&state);
        out.extend_from_slice(&orders);
        out.extend_from_slice(&fixed_list);
        out.extend_from_slice(sibling);
        out
    }

    pub(crate) fn encode_account(&self, spare: usize) -> Vec<u8> {
        let root = self.encode_root();
        let used = (12 + root.len()) as u32;
        let mut out = Vec::with_capacity(used as usize + spare);
        out.extend_from_slice(&EXPECTED_DISCRIMINATOR);
        out.extend_from_slice(&used.to_le_bytes());
        out.extend_from_slice(&root);
        out.resize(used as usize + spare, 0xa5);
        out
    }

    /// Independent Format-1 payload decoder (no production codec).
    pub(crate) fn decode_root(bytes: &[u8]) -> Result<Self, ErrorKind> {
        // Fixed prefix (2 bytes) + 3 variable directory ends (12 bytes) = 14 bytes minimum.
        if bytes.len() < 14 {
            return Err(ErrorKind::Truncated);
        }
        let end0 = u32::from_le_bytes(bytes[2..6].try_into().unwrap()) as usize;
        let end1 = u32::from_le_bytes(bytes[6..10].try_into().unwrap()) as usize;
        let end2 = u32::from_le_bytes(bytes[10..14].try_into().unwrap()) as usize;
        let payload = &bytes[14..];
        if end0 > end1 || end1 > end2 || end2 > payload.len() {
            return Err(ErrorKind::InvalidBoundary);
        }
        let side = RefSide::decode(&bytes[0..2])?;
        let state = RefOrder::decode(&payload[0..end0])?;
        let orders = decode_order_map(&payload[end0..end1])?;
        let fixed_list = decode_side_list(&payload[end1..end2])?;
        let sibling = core::str::from_utf8(&payload[end2..])
            .map_err(|_| ErrorKind::InvalidUtf8)?
            .to_string();
        Ok(Self {
            side,
            state,
            orders,
            fixed_list,
            sibling,
        })
    }

    pub(crate) fn decode_account(bytes: &[u8]) -> Result<Self, ErrorKind> {
        if bytes.len() < 12 {
            return Err(ErrorKind::Truncated);
        }
        if bytes[..8] != EXPECTED_DISCRIMINATOR {
            return Err(ErrorKind::Discriminator);
        }
        let used = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        // Minimum valid root payload = 2 (side) + 12 (dir) + 1 (state) + 4 (orders) + 4 (list) = 23.
        if used < 12 + 23 || used > bytes.len() {
            return Err(ErrorKind::UsedLength);
        }
        Self::decode_root(&bytes[12..used])
    }

    /// Computes the exact expected post-edit state and capacity outcome for a 4-byte
    /// command in `edits::run_enum_commands`, strictly BEFORE invoking Blubber.
    pub(crate) fn predict_edit(
        &self,
        cmd: &[u8; 4],
        max_len: Option<usize>,
    ) -> Result<(Self, EditOutcome), ErrorKind> {
        let mut next = self.clone();
        let outcome = match cmd[0] % 8 {
            0 => {
                next.state = order_for(cmd).1;
                EditOutcome::Unit
            }
            1 => {
                match &mut next.state {
                    RefOrder::Idle => {}
                    RefOrder::Queued(slot) => {
                        *slot = u16::from_le_bytes([cmd[2], cmd[3]]);
                    }
                    RefOrder::Filled { count, note } => {
                        if cmd[1] & 1 == 0 {
                            note.push_str(note_for(cmd[3]));
                        } else {
                            *count = cmd[2];
                        }
                    }
                }
                EditOutcome::Unit
            }
            2 => {
                next.side = side_for(cmd[1]);
                EditOutcome::Unit
            }
            3 => {
                let key = cmd[1] % 6;
                let existed = next.orders.insert(key, order_for(cmd).1).is_some();
                EditOutcome::OptionUnit(existed)
            }
            4 => {
                let key = cmd[1] % 6;
                if let Some(existing) = next.orders.get_mut(&key) {
                    if cmd[2] & 1 == 0 {
                        if let RefOrder::Filled { note, .. } = existing {
                            note.push_str(note_for(cmd[3]));
                        } else {
                            *existing = order_for(cmd).1;
                        }
                    } else {
                        *existing = order_for(cmd).1;
                    }
                }
                EditOutcome::Unit
            }
            5 => {
                let key = cmd[1] % 6;
                let removed = next.orders.remove(&key).is_some();
                EditOutcome::OptionUnit(removed)
            }
            6 => {
                if cmd[2] & 1 == 0 {
                    next.fixed_list.push(side_for(cmd[1]));
                    EditOutcome::Unit
                } else {
                    EditOutcome::OptionSide(next.fixed_list.pop())
                }
            }
            _ => {
                next.sibling = note_for(cmd[3]).to_string();
                EditOutcome::Unit
            }
        };

        if let Some(limit) = max_len {
            if 12 + next.encode_root().len() > limit {
                return Err(ErrorKind::Capacity);
            }
        }
        Ok((next, outcome))
    }

    /// Computes the exact expected post-edit state and capacity outcome for an 8-byte
    /// command in `corrupt::check_enum_history`, strictly BEFORE invoking Blubber.
    #[cfg(feature = "sdk-fuzz")]
    pub(crate) fn predict_corrupt_edit(
        &self,
        cmd: &[u8; 8],
        max_len: usize,
    ) -> Result<Self, ErrorKind> {
        let mut next = self.clone();
        match cmd[0] % 5 {
            0 => {
                next.side = if cmd[1] & 1 == 0 {
                    RefSide::Bid(cmd[2] & 1 != 0)
                } else {
                    RefSide::Ask(cmd[2] & 1 != 0)
                };
            }
            1 => {
                next.state = match cmd[1] % 3 {
                    0 => RefOrder::Idle,
                    1 => RefOrder::Queued(u16::from_le_bytes([cmd[2], cmd[3]])),
                    _ => RefOrder::Filled {
                        count: cmd[2],
                        note: if cmd[3] & 1 == 0 {
                            "ok".to_string()
                        } else {
                            "longer-note".to_string()
                        },
                    },
                };
            }
            2 => {
                next.orders.insert(cmd[1] % 4, RefOrder::Idle);
            }
            3 => {
                next.orders.remove(&(cmd[1] % 4));
            }
            _ => {
                next.sibling = if cmd[1] & 1 == 0 {
                    "a".to_string()
                } else {
                    "tail".to_string()
                };
            }
        }
        if 12 + next.encode_root().len() > max_len {
            return Err(ErrorKind::Capacity);
        }
        Ok(next)
    }
}

/// Asserts that a production [`FuzzOrderRef`] matches an independent [`RefOrder`].
pub(crate) fn assert_order_ref_matches(actual: FuzzOrderRef<'_>, expected: &RefOrder) {
    match (actual, expected) {
        (FuzzOrderRef::Idle, RefOrder::Idle) => {}
        (FuzzOrderRef::Queued(a), RefOrder::Queued(b)) => assert_eq!(a, *b),
        (FuzzOrderRef::Filled(filled), RefOrder::Filled { count, note }) => {
            assert_eq!(filled.try_count().unwrap(), *count);
            assert_eq!(filled.try_note().unwrap(), note.as_str());
        }
        _ => panic!("FuzzOrderRef variant mismatch against RefOrder"),
    }
}

/// Asserts that every lazy accessor on [`FuzzEnumAccountRef`] matches [`RefAccount`].
pub(crate) fn assert_account_reads_match(acc: &FuzzEnumAccountRef<'_>, expected: &RefAccount) {
    assert_eq!(
        RefSide::from_prod(acc.try_side().unwrap()),
        expected.side,
        "lazy side mismatch"
    );
    assert_order_ref_matches(acc.try_state().unwrap(), &expected.state);

    let orders = acc.try_orders().unwrap();
    assert_eq!(orders.try_len().unwrap(), expected.orders.len());
    for (&k, exp_val) in &expected.orders {
        let got = orders.try_get(&k).unwrap().expect("expected map key");
        assert_order_ref_matches(got, exp_val);
    }
    // Check an absent key if any exists in 0..8.
    if let Some(absent) = (0u8..8).find(|k| !expected.orders.contains_key(k)) {
        assert!(orders.try_get(&absent).unwrap().is_none());
    }
    let mut iter = orders.try_iter();
    for (&exp_k, exp_val) in &expected.orders {
        let (k, got) = iter.next().expect("missing map entry").unwrap();
        assert_eq!(k, exp_k);
        assert_order_ref_matches(got, exp_val);
    }
    assert!(iter.next().is_none());
    assert!(iter.next().is_none());

    let list = acc.try_fixed_list().unwrap();
    assert_eq!(list.try_len().unwrap(), expected.fixed_list.len());
    for (idx, exp_side) in expected.fixed_list.iter().enumerate() {
        let got = list.try_get(idx).unwrap().expect("expected list item");
        assert_eq!(RefSide::from_prod(got), *exp_side);
    }
    assert!(list.try_get(expected.fixed_list.len()).unwrap().is_none());

    assert_eq!(acc.try_sibling().unwrap(), expected.sibling.as_str());
}

fn encode_order_map(orders: &BTreeMap<u8, RefOrder>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(orders.len() as u32).to_le_bytes());
    let mut payload = Vec::new();
    for (&key, val) in orders {
        let encoded = val.encode();
        payload.extend_from_slice(&encoded);
        out.push(key);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    }
    out.extend_from_slice(&payload);
    out
}

fn decode_order_map(bytes: &[u8]) -> Result<BTreeMap<u8, RefOrder>, ErrorKind> {
    if bytes.len() < 4 {
        return Err(ErrorKind::Truncated);
    }
    let count = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    let dir_bytes = count.checked_mul(5).ok_or(ErrorKind::ArithmeticOverflow)?;
    let header_end = 4u32
        .checked_add(dir_bytes)
        .ok_or(ErrorKind::ArithmeticOverflow)? as usize;
    if header_end > bytes.len() {
        return Err(ErrorKind::Truncated);
    }
    let count = count as usize;
    let payload = &bytes[header_end..];
    // Pass 1a: validate all value boundaries first (matches `partition_map` precedence).
    let mut prev_end = 0usize;
    let mut spans = Vec::with_capacity(count);
    for i in 0..count {
        let off = 4 + i * 5;
        let key = bytes[off];
        let end = u32::from_le_bytes(bytes[off + 1..off + 5].try_into().unwrap()) as usize;
        if end < prev_end || end > payload.len() {
            return Err(ErrorKind::InvalidBoundary);
        }
        spans.push((key, prev_end, end));
        prev_end = end;
    }
    if prev_end != payload.len() {
        return Err(ErrorKind::InvalidBoundary);
    }
    // Pass 1b: validate strict ascending key order (matches `validate_partition_keys`).
    let mut prev_key: Option<u8> = None;
    for &(key, _, _) in &spans {
        if let Some(prev) = prev_key {
            if key == prev {
                return Err(ErrorKind::DuplicateKey);
            }
            if key < prev {
                return Err(ErrorKind::UnsortedKeys);
            }
        }
        prev_key = Some(key);
    }
    // Pass 2: validate and decode values in key order.
    let mut map = BTreeMap::new();
    for (key, start, end) in spans {
        let val = RefOrder::decode(&payload[start..end])?;
        map.insert(key, val);
    }
    Ok(map)
}

fn decode_side_list(bytes: &[u8]) -> Result<Vec<RefSide>, ErrorKind> {
    if bytes.len() < 4 {
        return Err(ErrorKind::Truncated);
    }
    let count = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    let body = count.checked_mul(2).ok_or(ErrorKind::ArithmeticOverflow)?;
    let expected = 4u32
        .checked_add(body)
        .ok_or(ErrorKind::ArithmeticOverflow)? as usize;
    if bytes.len() < expected {
        return Err(ErrorKind::Truncated);
    }
    if bytes.len() > expected {
        return Err(ErrorKind::InvalidBoundary);
    }
    let count = count as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = 4 + i * 2;
        out.push(RefSide::decode(&bytes[off..off + 2])?);
    }
    Ok(out)
}

pub(crate) fn sample_account() -> RefAccount {
    RefAccount {
        side: RefSide::Bid(true),
        state: RefOrder::Filled {
            count: 2,
            note: "ok".into(),
        },
        orders: BTreeMap::from([
            (1, RefOrder::Idle),
            (3, RefOrder::Queued(500)),
            (
                7,
                RefOrder::Filled {
                    count: 9,
                    note: "λ".into(),
                },
            ),
        ]),
        fixed_list: vec![RefSide::Bid(false), RefSide::Ask(true)],
        sibling: "tail".into(),
    }
}

pub(crate) fn error_kind(err: Error) -> ErrorKind {
    match err {
        Error::Fault { kind, .. } => kind,
        _ => panic!("unexpected error variant"),
    }
}
