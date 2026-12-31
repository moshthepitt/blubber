//! Exhaustive unit and invariant tests for `blubber_core::splice`.

#![forbid(unsafe_code)]

use blubber_core::chunked_list::{
    read_chunk_meta, reserve_push_item, validate_chunked_list_structure, DEFAULT_CHUNK_SIZE,
    NARROW_PAYLOAD_LIMIT,
};
use blubber_core::splice::{
    patch_dir_runs, preflight_dir_runs, splice_indexed, splice_region, splice_reserve, CountPatch,
    DirRun,
};
use blubber_core::{Error, ErrorKind, Span};

fn push_item_helper(buf: &mut [u8], used_len: u32, item: &[u8], block_size: u16) -> u32 {
    let (new_used, slot) = reserve_push_item(buf, used_len, block_size, item.len() as u32).unwrap();
    buf[slot.start as usize..slot.end as usize].copy_from_slice(item);
    new_used
}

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
        is_u16: false,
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
    let shrink_runs = [DirRun {
        offset: 4,
        count: 2,
        stride: 4,
        payload_len: 11,
        check_monotone: true,
        is_u16: false,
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
        &shrink_runs,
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
        is_u16: false,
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
    let before_err = var.clone();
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
    assert_eq!(var, before_err);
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
            is_u16: false,
        }],
        Some(DirRun {
            offset: 8,
            count: 1,
            stride: 4,
            payload_len: 4,
            check_monotone: true,
            is_u16: false,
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
            is_u16: false,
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
            is_u16: false,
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
            is_u16: false,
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
            is_u16: false,
        },
        DirRun {
            offset: 4,
            count: 1,
            stride: 4,
            payload_len: 8,
            check_monotone: false,
            is_u16: false,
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
        is_u16: false,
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

#[test]
fn splice_reserve_mixed_u32_stride8_and_u16_stride2_chunked_nested_at_mut() {
    // Simulates nested `at_mut` inside a multi-chunk variable list!
    // Build a 2-chunk list: chunk 0 has 3 narrow items ("aaaa", "bbbbbb", "cc"),
    // chunk 1 has 2 narrow items ("dd", "eee").
    let mut var = vec![0xEEu8; 256];
    var[0..4].copy_from_slice(&0u32.to_le_bytes());
    let mut list_used = 4u32;
    for s in [&b"aaaa"[..], b"bbbbbb", b"cc", b"dd", b"eee"] {
        list_used = push_item_helper(&mut var, list_used, s, 3);
    }
    assert_eq!(
        validate_chunked_list_structure(&var[..list_used as usize], 3),
        Ok(5)
    );

    let fixed_base = 12u32;
    let mut used = fixed_base + list_used;
    let m0 = read_chunk_meta(&var[..list_used as usize], 3, 0).unwrap();
    assert!(!m0.wide);
    assert_eq!(m0.n_items, 3);

    // Grow item 0 inside chunk 0 from "aaaa" (4 B) -> "AAAAAAAAAA" (10 B, delta = +6)
    // in ONE `splice_reserve` call updating BOTH:
    //   1) Outer `chunk_end` word (u32 LE, stride 8) at offset 12 (count = 1)
    //   2) Inner chunk 0 `u16` end words (u16 LE, stride 2) at m0.inner_dir_off (count = 2)
    let runs = [
        DirRun::new_u32(12, 1, 8, list_used - 16, true),
        DirRun::new_u16(m0.inner_dir_off, 2, m0.payload_len, true),
    ];
    let slot = splice_reserve(
        &mut used,
        fixed_base,
        &mut var,
        Span {
            start: m0.payload_start,
            end: m0.payload_start + 4,
        },
        10,
        None,
        &runs,
    )
    .unwrap();
    var[slot.start as usize..slot.end as usize].copy_from_slice(b"AAAAAAAAAA");
    list_used = used - fixed_base;
    let peak_used = list_used;
    assert_eq!(
        validate_chunked_list_structure(&var[..list_used as usize], 3),
        Ok(5)
    );
    assert!(var[peak_used as usize..].iter().all(|&b| b == 0xEE));

    // Shrink item 1 inside chunk 0 from "bbbbbb" (6 B) -> "B" (1 B, delta = -5)
    // patching outer chunk_end (stride 8) + inner u16 end[1] (count = 1, stride 2)!
    let m0_after = read_chunk_meta(&var[..list_used as usize], 3, 0).unwrap();
    let runs_shrink = [
        DirRun::new_u32(12, 1, 8, list_used - 16, true),
        DirRun::new_u16(m0_after.inner_dir_off + 2, 1, m0_after.payload_len, true),
    ];
    let slot_after = splice_reserve(
        &mut used,
        fixed_base,
        &mut var,
        Span {
            start: m0_after.payload_start + 10,
            end: m0_after.payload_start + 16,
        },
        1,
        None,
        &runs_shrink,
    )
    .unwrap();
    var[slot_after.start as usize..slot_after.end as usize].copy_from_slice(b"B");
    list_used = used - fixed_base;
    assert_eq!(
        validate_chunked_list_structure(&var[..list_used as usize], 3),
        Ok(5)
    );
    assert!(var[peak_used as usize..].iter().all(|&b| b == 0xEE));

    // Verify all 5 items match exact expected bytes!
    let expected: [&[u8]; 5] = [b"AAAAAAAAAA", b"B", b"cc", b"dd", b"eee"];
    for (i, exp) in expected.iter().enumerate() {
        let loc = blubber_core::chunked_list::lookup_item(&var[..list_used as usize], i as u32, 3)
            .unwrap();
        assert_eq!(
            &var[loc.item_span.start as usize..loc.item_span.end as usize],
            *exp
        );
    }
}

#[test]
fn splice_u16_dir_run_overflow_past_32767_and_faults_write_zero_bytes() {
    // 1. Overflow past NARROW_PAYLOAD_LIMIT (32_767) -> ArithmeticOverflow, 0 bytes written!
    let mut var = vec![0xBBu8; 64];
    var[0..2].copy_from_slice(&32_760u16.to_le_bytes());
    var[2..4].copy_from_slice(&32_765u16.to_le_bytes());
    var[4..14].copy_from_slice(b"0123456789");
    let before = var.clone();
    let mut used = 12 + 14;

    // delta = +3 -> 32_765 + 3 = 32_768 > 32_767 -> MUST fail with 0 writes!
    let err = splice_reserve(
        &mut used,
        12,
        &mut var,
        Span { start: 4, end: 6 },
        5, // delta = +3
        None,
        &[DirRun::new_u16(0, 2, NARROW_PAYLOAD_LIMIT, true)],
    )
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::ArithmeticOverflow, 2));
    assert_eq!(used, 26);
    assert_eq!(var, before);

    // delta = +2 -> 32_765 + 2 = 32_767 == NARROW_PAYLOAD_LIMIT -> MUST succeed!
    let slot = splice_reserve(
        &mut used,
        12,
        &mut var,
        Span { start: 4, end: 6 },
        4, // delta = +2
        None,
        &[DirRun::new_u16(0, 2, NARROW_PAYLOAD_LIMIT, true)],
    )
    .unwrap();
    assert_eq!(slot, Span { start: 4, end: 8 });
    assert_eq!(u16::from_le_bytes([var[0], var[1]]), 32_762);
    assert_eq!(u16::from_le_bytes([var[2], var[3]]), 32_767);

    // 2. Bad stride (!= 2) with is_u16 = true -> InvalidSchema, 0 writes
    let snap = var.clone();
    let snap_used = used;
    let err = preflight_dir_runs(
        &var,
        &[DirRun {
            offset: 0,
            count: 2,
            stride: 4,
            payload_len: NARROW_PAYLOAD_LIMIT,
            check_monotone: true,
            is_u16: true,
        }],
        1,
        4,
        None,
    )
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::InvalidSchema, 0));
    assert_eq!(var, snap);
    assert_eq!(used, snap_used);

    // 3. Underflow (word = 3, delta = -4) -> ArithmeticOverflow, 0 writes
    var[0..2].copy_from_slice(&3u16.to_le_bytes());
    var[2..4].copy_from_slice(&8u16.to_le_bytes());
    let snap = var.clone();
    let err = splice_reserve(
        &mut used,
        12,
        &mut var,
        Span { start: 4, end: 10 },
        2, // delta = -4
        None,
        &[DirRun::new_u16(0, 2, 100, true)],
    )
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::ArithmeticOverflow, 0));
    assert_eq!(var, snap);

    // 4. Non-monotone u16 words (8 > 5) -> InvalidBoundary, 0 writes
    var[0..2].copy_from_slice(&8u16.to_le_bytes());
    var[2..4].copy_from_slice(&5u16.to_le_bytes());
    let snap = var.clone();
    let err = splice_reserve(
        &mut used,
        12,
        &mut var,
        Span { start: 4, end: 6 },
        4,
        None,
        &[DirRun::new_u16(0, 2, 100, true)],
    )
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::InvalidBoundary, 2));
    assert_eq!(var, snap);

    // 5. splice_indexed with u16 self_dir_run + u32 ancestor_run!
    let mut ivar = vec![0xDDu8; 64];
    ivar[0..4].copy_from_slice(&14u32.to_le_bytes()); // outer chunk end = 14
    ivar[4..6].copy_from_slice(&2u16.to_le_bytes()); // inner end[0] = 2
    ivar[6..8].copy_from_slice(&5u16.to_le_bytes()); // inner end[1] = 5
    ivar[8..16].copy_from_slice(b"aabbbccc");
    let mut iused = 12 + 16;
    let new_inner_end = 4u16.to_le_bytes();
    let new_iused = splice_indexed(
        &mut iused,
        12,
        &mut ivar,
        Span { start: 4, end: 4 },
        &new_inner_end,
        Span { start: 8, end: 8 },
        b"XXXX", // insert 4-byte item at front
        None,
        &[DirRun::new_u32(0, 1, 8, 16, true)],
        Some(DirRun::new_u16(4, 2, 8, true)),
    )
    .unwrap();
    assert_eq!(new_iused, 12 + 16 + 2 + 4);
    assert_eq!(iused, 12 + 16 + 2 + 4);
    assert_eq!(u32::from_le_bytes(ivar[0..4].try_into().unwrap()), 20); // 14 + 6
    assert_eq!(u16::from_le_bytes([ivar[4], ivar[5]]), 4); // inserted
    assert_eq!(u16::from_le_bytes([ivar[6], ivar[7]]), 6); // 2 + 4
    assert_eq!(u16::from_le_bytes([ivar[8], ivar[9]]), 9); // 5 + 4
    assert_eq!(&ivar[10..22], b"XXXXaabbbccc");
    let _ = DEFAULT_CHUNK_SIZE;
}

#[test]
fn patch_dir_runs_u32_and_u16_positive_negative_and_zero_writes() {
    // Buffer layout (limit = 32, total len = 40 with 0xCC sentinel tail):
    // - [0..16]: 2 outer entries (stride 8, payload words at offsets 4 and 12; cum words at 0 and 8)
    // - [16..20]: untouched gap (0x55)
    // - [20..26]: 3 narrow u16 inner ends (stride 2)
    // - [26..32]: untouched bytes (0x77)
    // - [32..40]: trailing bytes past limit (0xCC)
    let mut buf = vec![0xCCu8; 40];
    buf[0..4].copy_from_slice(&10u32.to_le_bytes()); // untouched cum[0]
    buf[4..8].copy_from_slice(&100u32.to_le_bytes()); // u32 run[0]
    buf[8..12].copy_from_slice(&20u32.to_le_bytes()); // untouched cum[1]
    buf[12..16].copy_from_slice(&250u32.to_le_bytes()); // u32 run[1]
    buf[16..20].fill(0x55);
    buf[20..22].copy_from_slice(&5u16.to_le_bytes()); // u16 run[0]
    buf[22..24].copy_from_slice(&12u16.to_le_bytes()); // u16 run[1]
    buf[24..26].copy_from_slice(&30u16.to_le_bytes()); // u16 run[2]
    buf[26..32].fill(0x77);
    let orig = buf.clone();

    let runs = [
        DirRun::new_u32(4, 2, 8, 500, true),
        DirRun::new_u16(20, 3, 100, true),
    ];

    // 1. Positive delta (+15) patches both u32 and u16 runs; all other bytes strictly untouched.
    patch_dir_runs(&mut buf, &runs, 15, 32).unwrap();
    assert_eq!(u32::from_le_bytes(buf[0..4].try_into().unwrap()), 10);
    assert_eq!(u32::from_le_bytes(buf[4..8].try_into().unwrap()), 115);
    assert_eq!(u32::from_le_bytes(buf[8..12].try_into().unwrap()), 20);
    assert_eq!(u32::from_le_bytes(buf[12..16].try_into().unwrap()), 265);
    assert_eq!(&buf[16..20], &[0x55; 4]);
    assert_eq!(u16::from_le_bytes([buf[20], buf[21]]), 20);
    assert_eq!(u16::from_le_bytes([buf[22], buf[23]]), 27);
    assert_eq!(u16::from_le_bytes([buf[24], buf[25]]), 45);
    assert_eq!(&buf[26..32], &[0x77; 6]);
    assert_eq!(&buf[32..40], &[0xCC; 8]);

    // 2. Negative delta (-15) restores exact original buffer byte-for-byte.
    let runs_after = [
        DirRun::new_u32(4, 2, 8, 515, true),
        DirRun::new_u16(20, 3, 115, true),
    ];
    patch_dir_runs(&mut buf, &runs_after, -15, 32).unwrap();
    assert_eq!(buf, orig);

    // 3. Zero delta is a verified no-op.
    patch_dir_runs(&mut buf, &runs, 0, 32).unwrap();
    assert_eq!(buf, orig);

    // 4. Error on LATER run (run 1 u16 underflows) leaves EARLIER run (run 0 u32) 100% UNTOUCHED!
    let snap = buf.clone();
    assert_eq!(
        patch_dir_runs(&mut buf, &runs, -6, 32),
        Err(Error::new(ErrorKind::ArithmeticOverflow, 20))
    );
    assert_eq!(buf, snap);

    // 5. Error on LATER run (run 1 u16 overflows NARROW_PAYLOAD_LIMIT) -> 0 bytes written!
    assert_eq!(
        patch_dir_runs(&mut buf, &runs, NARROW_PAYLOAD_LIMIT as i64 - 29, 32),
        Err(Error::new(ErrorKind::ArithmeticOverflow, 24))
    );
    assert_eq!(buf, snap);

    // 6. Overlapping runs -> Err(InvalidBoundary), 0 bytes written!
    let overlapping = [
        DirRun::new_u32(4, 2, 8, 500, true),
        DirRun::new_u32(12, 1, 4, 500, true),
    ];
    assert_eq!(
        patch_dir_runs(&mut buf, &overlapping, 1, 32),
        Err(Error::new(ErrorKind::InvalidBoundary, 12))
    );
    assert_eq!(buf, snap);

    // 7. Run exceeding limit / limit exceeding buf.len() -> Err(InvalidBoundary), 0 bytes written!
    assert_eq!(
        patch_dir_runs(&mut buf, &runs, 1, 25),
        Err(Error::new(ErrorKind::InvalidBoundary, 20))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        patch_dir_runs(&mut buf, &runs, 1, 41),
        Err(Error::new(ErrorKind::InvalidBoundary, 41))
    );
    assert_eq!(buf, snap);

    // 8. Non-monotone u16 run -> Err(InvalidBoundary), 0 bytes written (run 0 untouched)!
    buf[20..22].copy_from_slice(&20u16.to_le_bytes());
    buf[22..24].copy_from_slice(&10u16.to_le_bytes());
    let snap_before_err = buf.clone();
    assert_eq!(
        patch_dir_runs(&mut buf, &runs, 1, 32),
        Err(Error::new(ErrorKind::InvalidBoundary, 22))
    );
    assert_eq!(buf, snap_before_err);
}
