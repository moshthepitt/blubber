//! Direct kernel tests for `plan_list_remove_range` and `MapEdit::RemoveRange`.

#![forbid(unsafe_code)]

use blubber_core::raw::{
    begin_apply, plan_list_remove_range, plan_map_edit, InlinePath, MapEdit, Step,
};
use blubber_core::{
    validate, ErrorKind, KeyDomain, KeyLayout, Layout, Leaf, VariableField, MAX_DEPTH,
};

fn build_account(disc: [u8; 8], body: &[u8], spare: usize) -> (Vec<u8>, u32) {
    let used = (12 + body.len()) as u32;
    let mut buf = Vec::with_capacity(used as usize + spare);
    buf.extend_from_slice(&disc);
    buf.extend_from_slice(&used.to_le_bytes());
    buf.extend_from_slice(body);
    buf.resize(buf.len() + spare, 0xa5);
    (buf, used)
}

fn encode_fixed_list(items: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + items.len() * 4);
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for &item in items {
        out.extend_from_slice(&item.to_le_bytes());
    }
    out
}

fn encode_str_list(items: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    let mut end = 0u32;
    for item in items.iter().take(items.len().saturating_sub(1)) {
        end += item.len() as u32;
        out.extend_from_slice(&end.to_le_bytes());
    }
    for item in items {
        out.extend_from_slice(item.as_bytes());
    }
    out
}

fn encode_fixed_map(entries: &[(u16, u32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + entries.len() * 6);
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for &(k, v) in entries {
        out.extend_from_slice(&k.to_be_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn encode_indexed_map(entries: &[(u16, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    let mut end = 0u32;
    for &(k, v) in entries {
        end += v.len() as u32;
        out.extend_from_slice(&k.to_be_bytes());
        out.extend_from_slice(&end.to_le_bytes());
    }
    for &(_, v) in entries {
        out.extend_from_slice(v.as_bytes());
    }
    out
}

fn apply_list_range(
    buf: &mut Vec<u8>,
    used: u32,
    layout: &Layout,
    path: &InlinePath,
    start: u32,
    end: u32,
) -> blubber_core::Result<u32> {
    let plan = plan_list_remove_range(buf, used, layout, path, start, end, u32::MAX)?;
    assert_eq!(plan.removed_span(), None);
    let new_used = plan.new_used_len();
    // Relocate buffer to verify `check_ready` / `begin_apply` survive relocation.
    let mut relocated = buf.clone();
    plan.check_ready(&relocated)?;
    let mut apply = begin_apply(&mut relocated, plan)?;
    apply.move_regions();
    assert!(apply.destination().is_empty());
    apply.finish();
    *buf = relocated;
    Ok(new_used)
}

fn apply_map_range(
    buf: &mut Vec<u8>,
    used: u32,
    layout: &Layout,
    path: &InlinePath,
    first: u32,
    last: u32,
) -> blubber_core::Result<u32> {
    let plan = plan_map_edit(
        buf,
        used,
        layout,
        path,
        MapEdit::RemoveRange(first, last),
        &[],
        0,
        u32::MAX,
    )?;
    assert_eq!(plan.removed_span(), None);
    let new_used = plan.new_used_len();
    let mut relocated = buf.clone();
    plan.check_ready(&relocated)?;
    let mut apply = begin_apply(&mut relocated, plan)?;
    apply.move_regions();
    assert!(apply.destination().is_empty());
    apply.finish();
    *buf = relocated;
    Ok(new_used)
}

#[test]
fn fixed_and_indexed_list_remove_range_exhaustive_intervals_and_errors() {
    static U32: Layout = Layout::Leaf(Leaf::Unsigned(4));
    static FIXED_LIST: Layout = Layout::List { element: &U32 };
    static INDEXED_LIST: Layout = Layout::List {
        element: &Layout::Str,
    };
    static NESTED: Layout = Layout::Struct {
        fixed_bytes: 0,
        fixed: &[],
        variable: &[
            VariableField {
                declaration: 0,
                layout: &FIXED_LIST,
            },
            VariableField {
                declaration: 1,
                layout: &INDEXED_LIST,
            },
        ],
    };

    let fixed_src = [10u32, 20, 30, 40, 50];
    let indexed_src = ["alpha", "", "gamma", "delta", "eps"];

    let mut fixed_path = InlinePath::new();
    fixed_path.push(Step::Field(0)).unwrap();
    let mut indexed_path = InlinePath::new();
    indexed_path.push(Step::Field(1)).unwrap();

    // Test every valid 0 <= start <= end <= 5 on both fixed and indexed nested lists.
    for start in 0..=5usize {
        for end in start..=5usize {
            let f_bytes = encode_fixed_list(&fixed_src);
            let i_bytes = encode_str_list(&indexed_src);
            let mut body = Vec::new();
            body.extend_from_slice(&(f_bytes.len() as u32).to_le_bytes());
            body.extend_from_slice(&f_bytes);
            body.extend_from_slice(&i_bytes);

            let (mut buf, used) = build_account(*b"rmrnglst", &body, 32);
            let old_len = buf.len();
            let new_used = apply_list_range(
                &mut buf,
                used,
                &NESTED,
                &fixed_path,
                start as u32,
                end as u32,
            )
            .unwrap();
            assert_eq!(buf.len(), old_len);
            assert!(buf[new_used as usize..used as usize]
                .iter()
                .all(|&b| b == 0));
            assert!(buf[used as usize..].iter().all(|&b| b == 0xa5));
            validate(&buf[12..new_used as usize], &NESTED, MAX_DEPTH).unwrap();

            let mut expected_fixed = fixed_src.to_vec();
            expected_fixed.drain(start..end);
            let expected_f = encode_fixed_list(&expected_fixed);
            let mut expected_body = Vec::new();
            expected_body.extend_from_slice(&(expected_f.len() as u32).to_le_bytes());
            expected_body.extend_from_slice(&expected_f);
            expected_body.extend_from_slice(&i_bytes);
            assert_eq!(&buf[12..new_used as usize], expected_body.as_slice());

            let final_used = apply_list_range(
                &mut buf,
                new_used,
                &NESTED,
                &indexed_path,
                start as u32,
                end as u32,
            )
            .unwrap();
            assert!(buf[final_used as usize..new_used as usize]
                .iter()
                .all(|&b| b == 0));
            validate(&buf[12..final_used as usize], &NESTED, MAX_DEPTH).unwrap();

            let mut expected_indexed = indexed_src.to_vec();
            expected_indexed.drain(start..end);
            let expected_i = encode_str_list(&expected_indexed);
            let mut expected_body2 = Vec::new();
            expected_body2.extend_from_slice(&(expected_f.len() as u32).to_le_bytes());
            expected_body2.extend_from_slice(&expected_f);
            expected_body2.extend_from_slice(&expected_i);
            assert_eq!(&buf[12..final_used as usize], expected_body2.as_slice());
        }
    }

    // Error paths: inverted, out-of-bounds, and non-zero input_len preserve every byte.
    let f_bytes = encode_fixed_list(&fixed_src);
    let i_bytes = encode_str_list(&indexed_src);
    let mut body = Vec::new();
    body.extend_from_slice(&(f_bytes.len() as u32).to_le_bytes());
    body.extend_from_slice(&f_bytes);
    body.extend_from_slice(&i_bytes);
    let (buf, used) = build_account(*b"rmrnglst", &body, 16);

    for path in [&fixed_path, &indexed_path] {
        assert_eq!(
            plan_list_remove_range(&buf, used, &NESTED, path, 3, 2, u32::MAX).unwrap_err(),
            ErrorKind::IndexOutOfBounds.into()
        );
        assert_eq!(
            plan_list_remove_range(&buf, used, &NESTED, path, 0, 6, u32::MAX).unwrap_err(),
            ErrorKind::IndexOutOfBounds.into()
        );
        assert_eq!(
            plan_list_remove_range(&buf, used, &NESTED, path, 6, 6, u32::MAX).unwrap_err(),
            ErrorKind::IndexOutOfBounds.into()
        );
    }
}

#[test]
fn fixed_and_indexed_map_remove_range_exhaustive_intervals_and_errors() {
    static U32: Layout = Layout::Leaf(Leaf::Unsigned(4));
    static KEY_U16: KeyLayout = KeyLayout {
        width: 2,
        domain: KeyDomain::Unsigned,
    };
    static FIXED_MAP: Layout = Layout::Map {
        key: KEY_U16,
        value: &U32,
    };
    static INDEXED_MAP: Layout = Layout::Map {
        key: KEY_U16,
        value: &Layout::Str,
    };
    static NESTED: Layout = Layout::Struct {
        fixed_bytes: 0,
        fixed: &[],
        variable: &[
            VariableField {
                declaration: 0,
                layout: &FIXED_MAP,
            },
            VariableField {
                declaration: 1,
                layout: &INDEXED_MAP,
            },
        ],
    };

    let fixed_src = [(10u16, 100u32), (20, 200), (30, 300), (40, 400), (50, 500)];
    let indexed_src = [
        (10u16, "aa"),
        (20, ""),
        (30, "ccc"),
        (40, "dddd"),
        (50, "e"),
    ];

    let mut fixed_path = InlinePath::new();
    fixed_path.push(Step::Field(0)).unwrap();
    let mut indexed_path = InlinePath::new();
    indexed_path.push(Step::Field(1)).unwrap();

    for first in 0..=5usize {
        for last in first..=5usize {
            let f_bytes = encode_fixed_map(&fixed_src);
            let i_bytes = encode_indexed_map(&indexed_src);
            let mut body = Vec::new();
            body.extend_from_slice(&(f_bytes.len() as u32).to_le_bytes());
            body.extend_from_slice(&f_bytes);
            body.extend_from_slice(&i_bytes);

            let (mut buf, used) = build_account(*b"rmrngmap", &body, 32);
            let new_used = apply_map_range(
                &mut buf,
                used,
                &NESTED,
                &fixed_path,
                first as u32,
                last as u32,
            )
            .unwrap();
            assert!(buf[new_used as usize..used as usize]
                .iter()
                .all(|&b| b == 0));
            assert!(buf[used as usize..].iter().all(|&b| b == 0xa5));
            validate(&buf[12..new_used as usize], &NESTED, MAX_DEPTH).unwrap();

            let mut expected_fixed = fixed_src.to_vec();
            expected_fixed.drain(first..last);
            let expected_f = encode_fixed_map(&expected_fixed);

            let final_used = apply_map_range(
                &mut buf,
                new_used,
                &NESTED,
                &indexed_path,
                first as u32,
                last as u32,
            )
            .unwrap();
            assert!(buf[final_used as usize..new_used as usize]
                .iter()
                .all(|&b| b == 0));
            validate(&buf[12..final_used as usize], &NESTED, MAX_DEPTH).unwrap();

            let mut expected_indexed = indexed_src.to_vec();
            expected_indexed.drain(first..last);
            let expected_i = encode_indexed_map(&expected_indexed);
            let mut expected_body = Vec::new();
            expected_body.extend_from_slice(&(expected_f.len() as u32).to_le_bytes());
            expected_body.extend_from_slice(&expected_f);
            expected_body.extend_from_slice(&expected_i);
            assert_eq!(&buf[12..final_used as usize], expected_body.as_slice());
        }
    }

    // Error paths: inverted, out-of-bounds, non-empty query key, non-zero input_len.
    let f_bytes = encode_fixed_map(&fixed_src);
    let i_bytes = encode_indexed_map(&indexed_src);
    let mut body = Vec::new();
    body.extend_from_slice(&(f_bytes.len() as u32).to_le_bytes());
    body.extend_from_slice(&f_bytes);
    body.extend_from_slice(&i_bytes);
    let (buf, used) = build_account(*b"rmrngmap", &body, 16);

    for path in [&fixed_path, &indexed_path] {
        assert_eq!(
            plan_map_edit(
                &buf,
                used,
                &NESTED,
                path,
                MapEdit::RemoveRange(4, 2),
                &[],
                0,
                u32::MAX
            )
            .unwrap_err(),
            ErrorKind::IndexOutOfBounds.into()
        );
        assert_eq!(
            plan_map_edit(
                &buf,
                used,
                &NESTED,
                path,
                MapEdit::RemoveRange(0, 6),
                &[],
                0,
                u32::MAX
            )
            .unwrap_err(),
            ErrorKind::IndexOutOfBounds.into()
        );
        assert_eq!(
            plan_map_edit(
                &buf,
                used,
                &NESTED,
                path,
                MapEdit::RemoveRange(0, 1),
                &[0, 10],
                0,
                u32::MAX
            )
            .unwrap_err(),
            ErrorKind::InvalidBoundary.into()
        );
        assert_eq!(
            plan_map_edit(
                &buf,
                used,
                &NESTED,
                path,
                MapEdit::RemoveRange(0, 1),
                &[],
                4,
                u32::MAX
            )
            .unwrap_err(),
            ErrorKind::InvalidBoundary.into()
        );
    }
}
