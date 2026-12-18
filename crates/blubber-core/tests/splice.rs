//! Exhaustive unit and invariant tests for `blubber_core::splice`.

#![forbid(unsafe_code)]

use blubber_core::splice::{splice_indexed, splice_region, CountPatch, DirRun};
use blubber_core::{Error, ErrorKind, Span};

#[test]
fn splice_region_grow_shrink_and_ancestor_runs() {
    // Simulated variable region: [count:4][dir0:4][dir1:4][payload: "ab" + "cdef" + "gh"]
    // fixed_base = 12 (envelope only).
    let mut var = vec![0xEEu8; 40];
    let mut used = 12u32 + 20u32; // var_used = 20
    var[0..4].copy_from_slice(&3u32.to_le_bytes()); // count = 3
    var[4..8].copy_from_slice(&2u32.to_le_bytes()); // dir0 = 2 ("ab")
    var[8..12].copy_from_slice(&6u32.to_le_bytes()); // dir1 = 6 ("ab"+"cdef")
    var[12..20].copy_from_slice(b"abcdefgh");

    // Grow "ab" (var[12..14]) -> "ABCDE" (delta = +3)
    let runs = [DirRun {
        offset: 4,
        count: 2,
        stride: 4,
        payload_len: 8,
        check_monotone: true,
    }];
    let new_used = splice_region(
        &mut used,
        12,
        &mut var,
        Span { start: 12, end: 14 },
        b"ABCDE",
        None,
        &runs,
    )
    .unwrap();
    assert_eq!(new_used, 35);
    assert_eq!(used, 35);
    assert_eq!(u32::from_le_bytes(var[4..8].try_into().unwrap()), 5);
    assert_eq!(u32::from_le_bytes(var[8..12].try_into().unwrap()), 9);
    assert_eq!(&var[12..23], b"ABCDEcdefgh");
    // Upper spare bytes strictly untouched
    assert!(var[23..40].iter().all(|&b| b == 0xEE));

    // Shrink "ABCDE" -> "Z" (delta = -4) with count patch
    let runs2 = [DirRun {
        offset: 4,
        count: 2,
        stride: 4,
        payload_len: 11,
        check_monotone: true,
    }];
    let new_used = splice_region(
        &mut used,
        12,
        &mut var,
        Span { start: 12, end: 17 },
        b"Z",
        Some(CountPatch {
            offset: 0,
            new_count: 9,
        }),
        &runs2,
    )
    .unwrap();
    assert_eq!(new_used, 31);
    assert_eq!(u32::from_le_bytes(var[0..4].try_into().unwrap()), 9);
    assert_eq!(u32::from_le_bytes(var[4..8].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(var[8..12].try_into().unwrap()), 5);
    assert_eq!(&var[12..19], b"Zcdefgh");
    assert!(var[23..40].iter().all(|&b| b == 0xEE));
}

#[test]
fn splice_region_rejects_non_monotone_and_capacity_without_writes() {
    let mut var = vec![0xAAu8; 24];
    var[0..4].copy_from_slice(&5u32.to_le_bytes());
    var[4..8].copy_from_slice(&3u32.to_le_bytes()); // non-monotone: 5 > 3
    var[8..16].copy_from_slice(b"01234567");
    let before = var.clone();
    let mut used = 12 + 16;

    let bad_run = [DirRun {
        offset: 0,
        count: 2,
        stride: 4,
        payload_len: 8,
        check_monotone: true,
    }];
    let err = splice_region(
        &mut used,
        12,
        &mut var,
        Span { start: 8, end: 10 },
        b"XXXX",
        None,
        &bad_run,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));
    assert_eq!(used, 28);
    assert_eq!(var, before);

    // Fix monotonicity, then exceed capacity -> ErrorKind::Capacity with 0 writes
    var[4..8].copy_from_slice(&6u32.to_le_bytes());
    let before2 = var.clone();
    let err = splice_region(
        &mut used,
        12,
        &mut var,
        Span { start: 8, end: 10 },
        &[b'x'; 20],
        None,
        &bad_run,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Fault {
            kind: ErrorKind::Capacity,
            ..
        }
    ));
    assert_eq!(used, 28);
    assert_eq!(var, before2);
}

#[test]
fn splice_indexed_covers_all_four_grow_shrink_combinations() {
    // Case 1: dir grows (+4) and val grows (+3) — insert element at index 1 of 2-item list
    // Layout: [anc_dir:4][count:4][d0:4][payload: "aa" + "bb"]
    let mut var = vec![0xCCu8; 40];
    var[0..4].copy_from_slice(&12u32.to_le_bytes()); // ancestor end = 12 (count+d0+payload)
    var[4..8].copy_from_slice(&2u32.to_le_bytes()); // count = 2
    var[8..12].copy_from_slice(&2u32.to_le_bytes()); // d0 = 2
    var[12..16].copy_from_slice(b"aabb");
    let mut used = 12 + 16;

    // Insert "XYZ" at index 0: insert 4-byte dir word `3` at offset 8, insert "XYZ" at offset 12,
    // bump old d0 (at offset 8) by +3 -> becomes 5!
    let dir_word = 3u32.to_le_bytes();
    let new_used = splice_indexed(
        &mut used,
        12,
        &mut var,
        Span { start: 8, end: 8 },
        &dir_word,
        Span { start: 12, end: 12 },
        b"XYZ",
        Some(CountPatch {
            offset: 4,
            new_count: 3,
        }),
        &[DirRun {
            offset: 0,
            count: 1,
            stride: 4,
            payload_len: 16,
            check_monotone: false,
        }],
        Some(DirRun {
            offset: 8,
            count: 1,
            stride: 4,
            payload_len: 4,
            check_monotone: true,
        }),
    )
    .unwrap();
    assert_eq!(new_used, 12 + 23);
    assert_eq!(u32::from_le_bytes(var[0..4].try_into().unwrap()), 19); // 12 + 7
    assert_eq!(u32::from_le_bytes(var[4..8].try_into().unwrap()), 3);
    assert_eq!(u32::from_le_bytes(var[8..12].try_into().unwrap()), 3);
    assert_eq!(u32::from_le_bytes(var[12..16].try_into().unwrap()), 5); // 2 + 3
    assert_eq!(&var[16..23], b"XYZaabb");
    assert!(var[23..40].iter().all(|&b| b == 0xCC));

    // Case 2: dir grows (+4) while val shrinks (-6) so total_delta = -2 < 0!
    // Replace dir[8..8] with 4 bytes, replace val[16..22] (6 bytes) with b"" (0 bytes)
    let marker = [0x11, 0x22, 0x33, 0x44];
    let new_used = splice_indexed(
        &mut used,
        12,
        &mut var,
        Span { start: 8, end: 8 },
        &marker,
        Span { start: 16, end: 22 },
        b"",
        None,
        &[DirRun {
            offset: 0,
            count: 1,
            stride: 4,
            payload_len: 23,
            check_monotone: false,
        }],
        None,
    )
    .unwrap();
    assert_eq!(new_used, 12 + 21);
    assert_eq!(u32::from_le_bytes(var[0..4].try_into().unwrap()), 17); // 19 - 2
    assert_eq!(&var[8..12], &marker);
    assert_eq!(u32::from_le_bytes(var[12..16].try_into().unwrap()), 3); // shifted mid
    assert_eq!(u32::from_le_bytes(var[16..20].try_into().unwrap()), 5); // shifted mid
    assert_eq!(&var[20..21], b"b"); // shifted tail
    assert!(var[23..40].iter().all(|&b| b == 0xCC));

    // Case 3: dir shrinks (-4) while val grows (+7), total_delta = +3 > 0
    // Remove marker [8..12] -> b"", replace [20..21] ("b") -> "12345678" (+7)
    let new_used = splice_indexed(
        &mut used,
        12,
        &mut var,
        Span { start: 8, end: 12 },
        b"",
        Span { start: 20, end: 21 },
        b"12345678",
        None,
        &[DirRun {
            offset: 0,
            count: 1,
            stride: 4,
            payload_len: 21,
            check_monotone: false,
        }],
        None,
    )
    .unwrap();
    assert_eq!(new_used, 12 + 24);
    assert_eq!(u32::from_le_bytes(var[0..4].try_into().unwrap()), 20); // 17 + 3
    assert_eq!(u32::from_le_bytes(var[8..12].try_into().unwrap()), 3); // shifted mid left by 4
    assert_eq!(u32::from_le_bytes(var[12..16].try_into().unwrap()), 5); // shifted mid left by 4
    assert_eq!(&var[16..24], b"12345678");
    assert!(var[24..40].iter().all(|&b| b == 0xCC));

    // Case 4: dir shrinks (-4) and val shrinks (-5), total_delta = -9 < 0
    // Remove [8..12] -> b"", replace [16..22] ("123456") -> "Z"
    let new_used = splice_indexed(
        &mut used,
        12,
        &mut var,
        Span { start: 8, end: 12 },
        b"",
        Span { start: 16, end: 22 },
        b"Z",
        None,
        &[DirRun {
            offset: 0,
            count: 1,
            stride: 4,
            payload_len: 24,
            check_monotone: false,
        }],
        None,
    )
    .unwrap();
    assert_eq!(new_used, 12 + 15);
    assert_eq!(u32::from_le_bytes(var[0..4].try_into().unwrap()), 11); // 20 - 9
    assert_eq!(u32::from_le_bytes(var[8..12].try_into().unwrap()), 5);
    assert_eq!(&var[12..15], b"Z78");
    assert!(var[24..40].iter().all(|&b| b == 0xCC));
}

#[test]
fn splice_indexed_rejects_overlapping_spans_without_writes() {
    let mut var = vec![0x55u8; 32];
    var[0..16].copy_from_slice(b"0123456789abcdef");
    let before = var.clone();
    let mut used = 12 + 16;

    // dir_target.end > val_target.start must fail with zero writes
    let err = splice_indexed(
        &mut used,
        12,
        &mut var,
        Span { start: 4, end: 10 },
        b"aa",
        Span { start: 8, end: 12 },
        b"bb",
        None,
        &[],
        None,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));
    assert_eq!(used, 28);
    assert_eq!(var, before);
}

#[test]
fn splice_rejects_overlapping_runs_and_count_patch_collision_without_writes() {
    let mut var = vec![0x77u8; 32];
    var[0..4].copy_from_slice(&4u32.to_le_bytes());
    var[4..8].copy_from_slice(&6u32.to_le_bytes());
    var[8..16].copy_from_slice(b"abcdefgh");
    let before = var.clone();
    let mut used = 12 + 16;

    // Duplicate/overlapping DirRun must fail with zero writes
    let dup_runs = [
        DirRun {
            offset: 0,
            count: 2,
            stride: 4,
            payload_len: 8,
            check_monotone: true,
        },
        DirRun {
            offset: 4,
            count: 1,
            stride: 4,
            payload_len: 8,
            check_monotone: false,
        },
    ];
    let err = splice_region(
        &mut used,
        12,
        &mut var,
        Span { start: 8, end: 10 },
        b"XXXX",
        None,
        &dup_runs,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));
    assert_eq!(used, 28);
    assert_eq!(var, before);

    // CountPatch overlapping a DirRun must fail with zero writes
    let ok_runs = [DirRun {
        offset: 0,
        count: 2,
        stride: 4,
        payload_len: 8,
        check_monotone: true,
    }];
    let err = splice_region(
        &mut used,
        12,
        &mut var,
        Span { start: 8, end: 10 },
        b"XXXX",
        Some(CountPatch {
            offset: 2,
            new_count: 9,
        }),
        &ok_runs,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        }
    ));
    assert_eq!(used, 28);
    assert_eq!(var, before);
}
