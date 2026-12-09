#![forbid(unsafe_code)]

//! Unit tests for the Verus-verified `RetainSession` compaction kernel across all 4 layouts.

use blubber_core::raw::{prepare_retain, InlinePath, Step};
use blubber_core::{
    read_u32, validate, Error, ErrorKind, FixedField, KeyDomain, KeyLayout, Layout, Leaf,
    VariableField, MAX_DEPTH,
};

fn err_kind(err: Error) -> ErrorKind {
    match err {
        Error::Fault { kind, .. } => kind,
        _ => unreachable!(),
    }
}

const DISC: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];

static U16_LEAF: Layout = Layout::Leaf(Leaf::Unsigned(2));
static U8_LEAF: Layout = Layout::Leaf(Leaf::Unsigned(1));
static STR_LAYOUT: Layout = Layout::Str;
static FIXED_LIST: Layout = Layout::List { element: &U16_LEAF };
static INDEXED_LIST: Layout = Layout::List {
    element: &STR_LAYOUT,
};
static FIXED_MAP: Layout = Layout::Map {
    key: KeyLayout {
        width: 1,
        domain: KeyDomain::Unsigned,
    },
    value: &U16_LEAF,
};
static BOOL_FIXED_MAP: Layout = Layout::Map {
    key: KeyLayout {
        width: 1,
        domain: KeyDomain::Bool,
    },
    value: &U8_LEAF,
};
static INDEXED_MAP: Layout = Layout::Map {
    key: KeyLayout {
        width: 1,
        domain: KeyDomain::Unsigned,
    },
    value: &STR_LAYOUT,
};

// Struct with fixed prefix + before-sibling Str + retained collection + after-sibling Str
static NESTED_STRUCT_FIXED_LIST: Layout = Layout::Struct {
    fixed_bytes: 2,
    fixed: &[FixedField {
        declaration: 0,
        offset: 0,
        layout: &U16_LEAF,
    }],
    variable: &[
        VariableField {
            declaration: 1,
            layout: &STR_LAYOUT,
        },
        VariableField {
            declaration: 2,
            layout: &FIXED_LIST,
        },
        VariableField {
            declaration: 3,
            layout: &STR_LAYOUT,
        },
    ],
};

static NESTED_STRUCT_INDEXED_MAP: Layout = Layout::Struct {
    fixed_bytes: 2,
    fixed: &[FixedField {
        declaration: 0,
        offset: 0,
        layout: &U16_LEAF,
    }],
    variable: &[
        VariableField {
            declaration: 1,
            layout: &STR_LAYOUT,
        },
        VariableField {
            declaration: 2,
            layout: &INDEXED_MAP,
        },
        VariableField {
            declaration: 3,
            layout: &STR_LAYOUT,
        },
    ],
};

fn wrap_account(payload: &[u8], spare: usize) -> Vec<u8> {
    let used = (12 + payload.len()) as u32;
    let mut out = Vec::with_capacity(used as usize + spare);
    out.extend_from_slice(&DISC);
    out.extend_from_slice(&used.to_le_bytes());
    out.extend_from_slice(payload);
    out.resize(used as usize + spare, 0xAA);
    out
}

fn encode_fixed_list_u16(items: &[u16]) -> Vec<u8> {
    let mut out = (items.len() as u32).to_le_bytes().to_vec();
    for &v in items {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn encode_indexed_list_str(items: &[&str]) -> Vec<u8> {
    let mut out = (items.len() as u32).to_le_bytes().to_vec();
    let mut cum = 0u32;
    for (i, s) in items.iter().enumerate() {
        cum += s.len() as u32;
        if i + 1 < items.len() {
            out.extend_from_slice(&cum.to_le_bytes());
        }
    }
    for s in items {
        out.extend_from_slice(s.as_bytes());
    }
    out
}

fn encode_fixed_map_u8_u16(entries: &[(u8, u16)]) -> Vec<u8> {
    let mut out = (entries.len() as u32).to_le_bytes().to_vec();
    for &(k, v) in entries {
        out.push(k);
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn encode_indexed_map_u8_str(entries: &[(u8, &str)]) -> Vec<u8> {
    let mut out = (entries.len() as u32).to_le_bytes().to_vec();
    let mut cum = 0u32;
    for &(k, s) in entries {
        cum += s.len() as u32;
        out.push(k);
        out.extend_from_slice(&cum.to_le_bytes());
    }
    for &(_, s) in entries {
        out.extend_from_slice(s.as_bytes());
    }
    out
}

fn encode_nested_struct(tag: u16, head: &str, middle: &[u8], tail: &str) -> Vec<u8> {
    let mut out = tag.to_le_bytes().to_vec();
    let e0 = head.len() as u32;
    let e1 = e0 + middle.len() as u32;
    out.extend_from_slice(&e0.to_le_bytes());
    out.extend_from_slice(&e1.to_le_bytes());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(middle);
    out.extend_from_slice(tail.as_bytes());
    out
}

fn run_retain(
    buf: &mut [u8],
    layout: &Layout,
    path: &InlinePath,
    lazy: bool,
    decisions: &[bool],
) -> (u32, bool) {
    let old_used = read_u32(buf, 8).unwrap() as usize;
    let mut poisoned = false;
    let mut session = prepare_retain(buf, DISC, 4, layout, path, lazy, &mut poisoned).unwrap();
    assert_eq!(session.count() as usize, decisions.len());
    assert!(!session.mutated());
    assert!(!poisoned);
    let mut seen = 0usize;
    while let Some(_item) = session.peek(&mut poisoned).unwrap() {
        let keep = decisions[seen];
        let had_drop = decisions[..seen].iter().any(|&d| !d);
        session.step(keep, &mut poisoned).unwrap();
        if keep && had_drop {
            assert!(session.mutated());
            assert!(poisoned);
        }
        seen += 1;
    }
    assert_eq!(seen, decisions.len());
    let removed = session.finish(&mut poisoned).unwrap();
    assert!(!poisoned);
    let new_used = read_u32(buf, 8).unwrap() as usize;
    assert!(new_used <= old_used);
    assert!(buf[new_used..old_used].iter().all(|&b| b == 0));
    assert!(buf[old_used..].iter().all(|&b| b == 0xAA));
    validate(&buf[12..new_used], layout, MAX_DEPTH).unwrap();
    (removed, new_used == old_used)
}

#[test]
fn retain_fixed_list_all_patterns() {
    let items = [10u16, 20, 30, 40, 50];
    let patterns: &[&[bool]] = &[
        &[true, true, true, true, true],
        &[false, false, false, false, false],
        &[true, false, true, false, true],
        &[false, true, false, true, false],
        &[true, true, false, false, false],
        &[false, false, false, true, true],
        &[false, false, true, false, false],
    ];
    for &lazy in &[false, true] {
        for &pat in patterns {
            let mut buf = wrap_account(&encode_fixed_list_u16(&items), 16);
            let before = buf.clone();
            let (removed, same_used) =
                run_retain(&mut buf, &FIXED_LIST, &InlinePath::new(), lazy, pat);
            let expected: Vec<u16> = items
                .iter()
                .zip(pat)
                .filter_map(|(&v, &k)| k.then_some(v))
                .collect();
            assert_eq!(removed as usize, items.len() - expected.len());
            if expected.len() == items.len() {
                assert_eq!(buf, before);
                assert!(same_used);
            }
            let new_used = read_u32(&buf, 8).unwrap() as usize;
            assert_eq!(
                &buf[12..new_used],
                encode_fixed_list_u16(&expected).as_slice()
            );
        }
    }
}

#[test]
fn retain_indexed_list_all_patterns_and_zero_delta_single_empty() {
    let items = ["", "alpha", "", "βeta", "gamma"];
    let patterns: &[&[bool]] = &[
        &[true, true, true, true, true],
        &[false, false, false, false, false],
        &[true, false, true, false, true],
        &[false, true, false, true, false],
        &[true, true, false, false, false],
        &[false, false, false, true, true],
        &[false, false, true, false, false],
    ];
    for &lazy in &[false, true] {
        for &pat in patterns {
            let mut buf = wrap_account(&encode_indexed_list_str(&items), 16);
            let before = buf.clone();
            let (removed, _) = run_retain(&mut buf, &INDEXED_LIST, &InlinePath::new(), lazy, pat);
            let expected: Vec<&str> = items
                .iter()
                .zip(pat)
                .filter_map(|(&s, &k)| k.then_some(s))
                .collect();
            assert_eq!(removed as usize, items.len() - expected.len());
            if expected.len() == items.len() {
                assert_eq!(buf, before);
            }
            let new_used = read_u32(&buf, 8).unwrap() as usize;
            assert_eq!(
                &buf[12..new_used],
                encode_indexed_list_str(&expected).as_slice()
            );
        }

        // Critical edge case: single empty string `[""]` -> `[]`:
        // byte length stays 4 (`delta == 0`) while `count` drops from 1 to 0!
        let mut single_empty = wrap_account(&encode_indexed_list_str(&[""]), 8);
        let (removed, same_used) = run_retain(
            &mut single_empty,
            &INDEXED_LIST,
            &InlinePath::new(),
            lazy,
            &[false],
        );
        assert_eq!(removed, 1);
        assert!(same_used);
        assert_eq!(&single_empty[12..16], &0u32.to_le_bytes());

        // Empty list: keep-all is a zero-write no-op
        let mut empty = wrap_account(&encode_indexed_list_str(&[]), 8);
        let before = empty.clone();
        let (removed, _) = run_retain(&mut empty, &INDEXED_LIST, &InlinePath::new(), lazy, &[]);
        assert_eq!(removed, 0);
        assert_eq!(empty, before);
    }
}

#[test]
fn retain_fixed_and_indexed_maps_all_patterns() {
    let fixed_entries = [(1u8, 100u16), (3, 300), (5, 500), (8, 800)];
    let indexed_entries = [(1u8, ""), (3, "hello"), (5, "world!"), (8, "")];
    let patterns: &[&[bool]] = &[
        &[true, true, true, true],
        &[false, false, false, false],
        &[true, false, true, false],
        &[false, true, false, true],
        &[true, false, false, false],
        &[false, false, false, true],
    ];
    for &lazy in &[false, true] {
        for &pat in patterns {
            let mut fbuf = wrap_account(&encode_fixed_map_u8_u16(&fixed_entries), 12);
            let fbefore = fbuf.clone();
            let (removed, _) = run_retain(&mut fbuf, &FIXED_MAP, &InlinePath::new(), lazy, pat);
            let fexpected: Vec<(u8, u16)> = fixed_entries
                .iter()
                .zip(pat)
                .filter_map(|(&e, &k)| k.then_some(e))
                .collect();
            assert_eq!(removed as usize, fixed_entries.len() - fexpected.len());
            if fexpected.len() == fixed_entries.len() {
                assert_eq!(fbuf, fbefore);
            }
            let new_used = read_u32(&fbuf, 8).unwrap() as usize;
            assert_eq!(
                &fbuf[12..new_used],
                encode_fixed_map_u8_u16(&fexpected).as_slice()
            );

            let mut ibuf = wrap_account(&encode_indexed_map_u8_str(&indexed_entries), 12);
            let ibefore = ibuf.clone();
            let (removed, _) = run_retain(&mut ibuf, &INDEXED_MAP, &InlinePath::new(), lazy, pat);
            let iexpected: Vec<(u8, &str)> = indexed_entries
                .iter()
                .zip(pat)
                .filter_map(|(&e, &k)| k.then_some(e))
                .collect();
            assert_eq!(removed as usize, indexed_entries.len() - iexpected.len());
            if iexpected.len() == indexed_entries.len() {
                assert_eq!(ibuf, ibefore);
            }
            let new_used = read_u32(&ibuf, 8).unwrap() as usize;
            assert_eq!(
                &ibuf[12..new_used],
                encode_indexed_map_u8_str(&iexpected).as_slice()
            );
        }
    }
}

#[test]
fn retain_nested_inside_struct_with_siblings_patches_ancestors_and_tail() {
    let mut path = InlinePath::new();
    path.push(Step::Field(2)).unwrap();

    for &lazy in &[false, true] {
        // Fixed list nested between two sibling Str fields
        let list_bytes = encode_fixed_list_u16(&[10, 20, 30, 40]);
        let payload = encode_nested_struct(0xABCD, "before", &list_bytes, "after-tail");
        let mut buf = wrap_account(&payload, 16);
        let (removed, _) = run_retain(
            &mut buf,
            &NESTED_STRUCT_FIXED_LIST,
            &path,
            lazy,
            &[false, true, false, true],
        );
        assert_eq!(removed, 2);
        let expected_payload = encode_nested_struct(
            0xABCD,
            "before",
            &encode_fixed_list_u16(&[20, 40]),
            "after-tail",
        );
        let new_used = read_u32(&buf, 8).unwrap() as usize;
        assert_eq!(&buf[12..new_used], expected_payload.as_slice());

        // Indexed map nested between two sibling Str fields
        let map_bytes = encode_indexed_map_u8_str(&[(1, "one"), (2, "two"), (3, "three")]);
        let payload = encode_nested_struct(0x1234, "prefix", &map_bytes, "suffix");
        let mut buf = wrap_account(&payload, 16);
        let (removed, _) = run_retain(
            &mut buf,
            &NESTED_STRUCT_INDEXED_MAP,
            &path,
            lazy,
            &[false, true, false],
        );
        assert_eq!(removed, 2);
        let expected_payload = encode_nested_struct(
            0x1234,
            "prefix",
            &encode_indexed_map_u8_str(&[(2, "two")]),
            "suffix",
        );
        let new_used = read_u32(&buf, 8).unwrap() as usize;
        assert_eq!(&buf[12..new_used], expected_payload.as_slice());
    }
}

#[test]
fn retain_rejects_corrupt_inputs_and_enforces_state_machine_and_poison_discipline() {
    // 1. Out-of-order state-machine calls return InvalidPlan
    let mut buf = wrap_account(&encode_fixed_list_u16(&[1, 2]), 8);
    let mut poisoned = false;
    let mut session = prepare_retain(
        &mut buf,
        DISC,
        4,
        &FIXED_LIST,
        &InlinePath::new(),
        false,
        &mut poisoned,
    )
    .unwrap();
    assert_eq!(
        session.step(true, &mut poisoned),
        Err(ErrorKind::InvalidPlan.into())
    );
    let _ = session.peek(&mut poisoned).unwrap().unwrap();
    assert_eq!(
        session.peek(&mut poisoned),
        Err(ErrorKind::InvalidPlan.into())
    );
    assert_eq!(
        session.finish(&mut poisoned),
        Err(ErrorKind::InvalidPlan.into())
    );
    assert!(!poisoned);

    // 2. Unsorted keys in map: checked fails read-only with poison CLEAR, lazy fails in peek with poison ARMED
    let mut bad_map = wrap_account(&encode_fixed_map_u8_u16(&[(5, 10), (3, 20)]), 8);
    let before = bad_map.clone();
    let mut poisoned = false;
    let err = prepare_retain(
        &mut bad_map,
        DISC,
        4,
        &FIXED_MAP,
        &InlinePath::new(),
        false,
        &mut poisoned,
    )
    .err()
    .unwrap();
    assert_eq!(err_kind(err), ErrorKind::UnsortedKeys);
    assert!(!poisoned);
    assert_eq!(bad_map, before);

    let mut session = prepare_retain(
        &mut bad_map,
        DISC,
        4,
        &FIXED_MAP,
        &InlinePath::new(),
        true,
        &mut poisoned,
    )
    .unwrap();
    assert!(session.peek(&mut poisoned).unwrap().is_some());
    session.step(true, &mut poisoned).unwrap();
    let err = session.peek(&mut poisoned).unwrap_err();
    assert_eq!(err_kind(err), ErrorKind::UnsortedKeys);
    assert!(poisoned);

    // 3. Invalid bool key in map (byte 2)
    let mut bad_bool = wrap_account(&[1, 0, 0, 0, 2, 99], 8);
    let mut poisoned = false;
    let err = prepare_retain(
        &mut bad_bool,
        DISC,
        4,
        &BOOL_FIXED_MAP,
        &InlinePath::new(),
        false,
        &mut poisoned,
    )
    .err()
    .unwrap();
    assert_eq!(err_kind(err), ErrorKind::InvalidBool);
    assert!(!poisoned);

    let mut session = prepare_retain(
        &mut bad_bool,
        DISC,
        4,
        &BOOL_FIXED_MAP,
        &InlinePath::new(),
        true,
        &mut poisoned,
    )
    .unwrap();
    let err = session.peek(&mut poisoned).unwrap_err();
    assert_eq!(err_kind(err), ErrorKind::InvalidBool);
    assert!(poisoned);

    // 4. Descending directory end in indexed list: checked fails read-only; lazy fails in peek with poison armed
    let mut bad_list = wrap_account(&[3, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, b'a', b'b', b'c'], 8);
    let mut poisoned = false;
    let err = prepare_retain(
        &mut bad_list,
        DISC,
        4,
        &INDEXED_LIST,
        &InlinePath::new(),
        false,
        &mut poisoned,
    )
    .err()
    .unwrap();
    assert_eq!(err_kind(err), ErrorKind::InvalidBoundary);
    assert!(!poisoned);

    let mut session = prepare_retain(
        &mut bad_list,
        DISC,
        4,
        &INDEXED_LIST,
        &InlinePath::new(),
        true,
        &mut poisoned,
    )
    .unwrap();
    assert!(session.peek(&mut poisoned).unwrap().is_some());
    session.step(false, &mut poisoned).unwrap();
    assert!(!poisoned);
    let err = session.peek(&mut poisoned).unwrap_err();
    assert_eq!(err_kind(err), ErrorKind::InvalidBoundary);
    assert!(poisoned);
}
