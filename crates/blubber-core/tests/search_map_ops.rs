//! Host tests for `compare_lex_bytes`, `remove_sorted_fixed_entries`,
//! `merge_sorted_fixed_entries`, and `check_disjoint_indices`.

use blubber_core::disjoint::check_disjoint_indices;
use blubber_core::map_ops::{
    compare_lex_bytes, merge_sorted_fixed_entries, remove_sorted_fixed_entries,
};
use blubber_core::{Error, ErrorKind};
use core::cmp::Ordering;

#[test]
fn compare_lex_bytes_total_order_and_prefixes() {
    let samples: &[&[u8]] = &[
        b"",
        b"a",
        b"aa",
        b"aaaaaaaa",
        b"aaaaaaaa\x00",
        b"aaaaaaaaa",
        b"aaaaaaab",
        b"ab",
        b"bbbbbbbbbbbbbbbb",
        b"bbbbbbbbbbbbbbbc",
        b"bbbbbbbbbbbbbbbc!",
        b"user:00000001",
        b"user:00000002",
        b"user:00000002:meta",
    ];
    for (i, a) in samples.iter().enumerate() {
        for (j, b) in samples.iter().enumerate() {
            let expected = i.cmp(&j);
            assert_eq!(compare_lex_bytes(a, b), expected, "pair ({i}, {j})");
            assert_eq!(compare_lex_bytes(a, b), a.cmp(b));
        }
    }
    // Check high-bit bytes (unsigned comparison, not signed).
    assert_eq!(compare_lex_bytes(&[0x7f], &[0x80]), Ordering::Less);
    assert_eq!(
        compare_lex_bytes(&[0, 0, 0, 0, 0, 0, 0, 0x7f], &[0, 0, 0, 0, 0, 0, 0, 0x80]),
        Ordering::Less
    );
}

fn make_fixed_entries(pairs: &[(u16, u16)]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(pairs.len() * 4);
    for &(k, v) in pairs {
        // Big-endian key so numeric order == lexicographic wire order.
        buf.extend_from_slice(&k.to_be_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf
}

fn decode_fixed_entries(buf: &[u8], count: u32) -> Vec<(u16, u16)> {
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let base = i * 4;
        let k = u16::from_be_bytes([buf[base], buf[base + 1]]);
        let v = u16::from_le_bytes([buf[base + 2], buf[base + 3]]);
        out.push((k, v));
    }
    out
}

#[test]
fn remove_sorted_fixed_entries_compaction_and_theorem_a() {
    let initial = make_fixed_entries(&[(10, 1), (20, 2), (30, 3), (40, 4), (50, 5), (60, 6)]);

    // Remove interior + boundary indices, with trailing sentinel bytes to verify frame.
    let mut buf = initial.clone();
    buf.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    let new_count = remove_sorted_fixed_entries(&mut buf, 6, 2, 4, &[1, 3, 5]).unwrap();
    assert_eq!(new_count, 3);
    assert_eq!(
        decode_fixed_entries(&buf, new_count),
        vec![(10, 1), (30, 3), (50, 5)]
    );
    assert_eq!(&buf[24..28], &[0xDE, 0xAD, 0xBE, 0xEF]);

    // Remove empty set -> no-op
    let mut buf = initial.clone();
    assert_eq!(remove_sorted_fixed_entries(&mut buf, 6, 2, 4, &[]), Ok(6));
    assert_eq!(buf, initial);

    // Remove all entries -> 0
    let mut buf = initial.clone();
    assert_eq!(
        remove_sorted_fixed_entries(&mut buf, 6, 2, 4, &[0, 1, 2, 3, 4, 5]),
        Ok(0)
    );

    // Remove first only
    let mut buf = initial.clone();
    let nc = remove_sorted_fixed_entries(&mut buf, 6, 2, 4, &[0]).unwrap();
    assert_eq!(nc, 5);
    assert_eq!(
        decode_fixed_entries(&buf, nc),
        vec![(20, 2), (30, 3), (40, 4), (50, 5), (60, 6)]
    );

    // Theorem A: zero writes on unsorted, duplicate, OOB, truncated, invalid schema
    for (indices, expected_kind) in [
        (&[3u32, 1][..], ErrorKind::UnsortedKeys),
        (&[2u32, 2][..], ErrorKind::DuplicateIndex),
        (&[0u32, 6][..], ErrorKind::IndexOutOfBounds),
        (&[99u32][..], ErrorKind::IndexOutOfBounds),
    ] {
        let mut buf = initial.clone();
        let err = remove_sorted_fixed_entries(&mut buf, 6, 2, 4, indices).unwrap_err();
        assert_eq!(err, Error::new(expected_kind, Error::NO_OFFSET));
        assert_eq!(buf, initial, "Theorem A violated for {expected_kind:?}");
    }

    let mut short = initial[..20].to_vec();
    let short_before = short.clone();
    assert_eq!(
        remove_sorted_fixed_entries(&mut short, 6, 2, 4, &[0]),
        Err(Error::new(ErrorKind::Truncated, Error::NO_OFFSET))
    );
    assert_eq!(short, short_before);

    let mut bad = initial.clone();
    assert_eq!(
        remove_sorted_fixed_entries(&mut bad, 6, 5, 4, &[0]),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(bad, initial);
}

#[test]
fn merge_sorted_fixed_entries_interleaved_duplicates_and_theorem_a() {
    // Interleaved merge with trailing frame bytes
    let old = make_fixed_entries(&[(10, 1), (30, 3), (50, 5)]);
    let inc = make_fixed_entries(&[(5, 50), (20, 200), (40, 400), (60, 600)]);
    let mut buf = vec![0xCCu8; 7 * 4 + 4];
    buf[..old.len()].copy_from_slice(&old);
    buf[28..32].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);

    let new_count = merge_sorted_fixed_entries(&mut buf, 3, 2, 4, &inc, 4).unwrap();
    assert_eq!(new_count, 7);
    assert_eq!(
        decode_fixed_entries(&buf, new_count),
        vec![
            (5, 50),
            (10, 1),
            (20, 200),
            (30, 3),
            (40, 400),
            (50, 5),
            (60, 600),
        ]
    );
    assert_eq!(&buf[28..32], &[0x11, 0x22, 0x33, 0x44]);

    // Merge into empty old
    let mut buf = vec![0u8; 4 * 4];
    let nc = merge_sorted_fixed_entries(&mut buf, 0, 2, 4, &inc, 4).unwrap();
    assert_eq!(nc, 4);
    assert_eq!(
        decode_fixed_entries(&buf, nc),
        vec![(5, 50), (20, 200), (40, 400), (60, 600)]
    );

    // Merge empty incoming -> no-op
    let mut buf = old.clone();
    assert_eq!(merge_sorted_fixed_entries(&mut buf, 3, 2, 4, &[], 0), Ok(3));
    assert_eq!(buf, old);

    // Duplicate key between old and incoming -> Err(DuplicateKey) + Theorem A
    let dup_inc = make_fixed_entries(&[(15, 1), (30, 999)]);
    let mut buf = vec![0xAAu8; 5 * 4];
    buf[..old.len()].copy_from_slice(&old);
    let before = buf.clone();
    assert_eq!(
        merge_sorted_fixed_entries(&mut buf, 3, 2, 4, &dup_inc, 2),
        Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
    );
    assert_eq!(buf, before);

    // Unsorted incoming -> Err(UnsortedKeys) + Theorem A
    let unsorted_inc = make_fixed_entries(&[(40, 1), (20, 2)]);
    assert_eq!(
        merge_sorted_fixed_entries(&mut buf, 3, 2, 4, &unsorted_inc, 2),
        Err(Error::new(ErrorKind::UnsortedKeys, 4))
    );
    assert_eq!(buf, before);

    // Duplicate within incoming -> Err(DuplicateKey) + Theorem A
    let dup_self_inc = make_fixed_entries(&[(20, 1), (20, 2)]);
    assert_eq!(
        merge_sorted_fixed_entries(&mut buf, 3, 2, 4, &dup_self_inc, 2),
        Err(Error::new(ErrorKind::DuplicateKey, 4))
    );
    assert_eq!(buf, before);

    // Capacity overflow -> Err(Capacity) + Theorem A
    let mut tight = vec![0x55u8; 4 * 4];
    tight[..old.len()].copy_from_slice(&old);
    let tight_before = tight.clone();
    assert_eq!(
        merge_sorted_fixed_entries(&mut tight, 3, 2, 4, &inc, 4),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(tight, tight_before);

    // Unsorted old -> Err(UnsortedKeys) + Theorem A
    let bad_old = make_fixed_entries(&[(30, 3), (10, 1)]);
    let mut bad_buf = vec![0u8; 4 * 4];
    bad_buf[..bad_old.len()].copy_from_slice(&bad_old);
    let bad_before = bad_buf.clone();
    assert_eq!(
        merge_sorted_fixed_entries(&mut bad_buf, 2, 2, 4, &make_fixed_entries(&[(20, 2)]), 1),
        Err(Error::new(ErrorKind::UnsortedKeys, 4))
    );
    assert_eq!(bad_buf, bad_before);
}

#[test]
fn check_disjoint_indices_sizes_and_precedence() {
    // N = 0
    assert_eq!(check_disjoint_indices(&[], 0), Ok(()));
    assert_eq!(check_disjoint_indices(&[], 10), Ok(()));

    // N = 1
    assert_eq!(check_disjoint_indices(&[0], 1), Ok(()));
    assert_eq!(
        check_disjoint_indices(&[0], 0),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(
        check_disjoint_indices(&[5], 5),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );

    // N = 2
    assert_eq!(check_disjoint_indices(&[1, 0], 2), Ok(()));
    assert_eq!(
        check_disjoint_indices(&[1, 1], 2),
        Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
    );
    assert_eq!(
        check_disjoint_indices(&[2, 2], 2),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );

    // N = 4
    assert_eq!(check_disjoint_indices(&[7, 0, 5, 2], 8), Ok(()));
    assert_eq!(
        check_disjoint_indices(&[7, 0, 5, 0], 8),
        Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
    );
    assert_eq!(
        check_disjoint_indices(&[7, 0, 8, 2], 8),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );

    // Precedence matching session/list.rs: i=0 collides with j=1 before reaching OOB i=2
    assert_eq!(
        check_disjoint_indices(&[1, 1, 99], 3),
        Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
    );
    // OOB at i=0 triggers before checking duplicates with j=1
    assert_eq!(
        check_disjoint_indices(&[99, 99, 0], 3),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );

    // N = 8
    assert_eq!(check_disjoint_indices(&[7, 3, 1, 6, 0, 4, 2, 5], 8), Ok(()));
    assert_eq!(
        check_disjoint_indices(&[7, 3, 1, 6, 0, 4, 2, 3], 8),
        Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
    );
    assert_eq!(
        check_disjoint_indices(&[7, 3, 1, 6, 0, 4, 2, 8], 8),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    // Boundary: u32::MAX
    assert_eq!(check_disjoint_indices(&[u32::MAX - 1, 0], u32::MAX), Ok(()));
    assert_eq!(
        check_disjoint_indices(&[u32::MAX, 0], u32::MAX),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
}

#[test]
fn merge_and_remove_boundary_cases() {
    // All incoming smaller than all old
    let old = make_fixed_entries(&[(100, 1), (200, 2)]);
    let inc = make_fixed_entries(&[(10, 10), (20, 20)]);
    let mut buf = vec![0u8; 4 * 4];
    buf[..old.len()].copy_from_slice(&old);
    assert_eq!(
        merge_sorted_fixed_entries(&mut buf, 2, 2, 4, &inc, 2),
        Ok(4)
    );
    assert_eq!(
        decode_fixed_entries(&buf, 4),
        vec![(10, 10), (20, 20), (100, 1), (200, 2)]
    );

    // All incoming larger than all old
    let inc_hi = make_fixed_entries(&[(300, 3), (400, 4)]);
    let mut buf2 = vec![0u8; 4 * 4];
    buf2[..old.len()].copy_from_slice(&old);
    assert_eq!(
        merge_sorted_fixed_entries(&mut buf2, 2, 2, 4, &inc_hi, 2),
        Ok(4)
    );
    assert_eq!(
        decode_fixed_entries(&buf2, 4),
        vec![(100, 1), (200, 2), (300, 3), (400, 4)]
    );

    // Overflow & truncated incoming -> Theorem A
    let before = buf2.clone();
    assert_eq!(
        merge_sorted_fixed_entries(&mut buf2, u32::MAX, 2, 4, &inc_hi, 1),
        Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    );
    assert_eq!(buf2, before);
    assert_eq!(
        merge_sorted_fixed_entries(&mut buf2, 2, 2, 4, &inc_hi[..6], 2),
        Err(Error::new(ErrorKind::Truncated, Error::NO_OFFSET))
    );
    assert_eq!(buf2, before);
    assert_eq!(
        remove_sorted_fixed_entries(&mut buf2, u32::MAX, 2, 4, &[]),
        Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    );
    assert_eq!(buf2, before);
}
