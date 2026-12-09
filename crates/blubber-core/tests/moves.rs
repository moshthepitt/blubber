#![forbid(unsafe_code)]

//! Original-source semantics, exact move footprints, and complete error frames.

use blubber_core::raw::move_bytes;
use blubber_core::{Error, ErrorKind, Span};

#[test]
fn every_small_move_matches_an_independent_source_snapshot() {
    let before: [u8; 16] = core::array::from_fn(|i| (i as u8).wrapping_mul(17));
    for len in 0..=before.len() {
        for start in 0..=len {
            for end in start..=len {
                for dst in 0..=len - (end - start) {
                    let mut actual = before;
                    let mut expected = before;
                    expected[dst..dst + end - start].copy_from_slice(&before[start..end]);
                    assert_eq!(
                        move_bytes(
                            &mut actual[..len],
                            Span {
                                start: start as u32,
                                end: end as u32,
                            },
                            dst as u32,
                        ),
                        Ok(()),
                        "len {len}, source {start}..{end}, destination {dst}",
                    );
                    assert_eq!(actual, expected);
                }
            }
        }
    }
}

#[test]
fn overlap_and_disjoint_golden_moves_preserve_the_destination_frame() {
    let before = *b"abcdefghij";
    for (start, end, dst, expected) in [
        (0, 8, 2, *b"ababcdefgh"),  // Right overlap.
        (2, 10, 0, *b"cdefghijij"), // Left overlap.
        (0, 2, 8, *b"abcdefghab"),  // Disjoint right.
        (8, 10, 0, *b"ijcdefghij"), // Disjoint left.
        (0, 5, 5, *b"abcdeabcde"),  // Adjacent regions.
        (2, 8, 2, before),          // Identity.
        (0, 10, 0, before),         // Full slice.
        (10, 10, 0, before),        // Empty source at end.
        (0, 0, 10, before),         // Empty destination at end.
    ] {
        let mut actual = before;
        assert_eq!(move_bytes(&mut actual, Span { start, end }, dst), Ok(()));
        assert_eq!(actual, expected);
    }
    assert_eq!(move_bytes(&mut [], Span { start: 0, end: 0 }, 0), Ok(()));
}

#[test]
fn arbitrary_ranges_have_exact_faults_and_never_partially_write() {
    let before = [0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe];
    let positions = [0, 1, 2, 4, 7, 8, 9, u32::MAX - 8, u32::MAX - 1, u32::MAX];
    for len in 0..=before.len() {
        for start in positions {
            for end in positions {
                for dst in positions {
                    // Widened arithmetic keeps this oracle independent of
                    // production's checked subtraction and addition.
                    let count = end as i64 - start as i64;
                    let destination_end = dst as i64 + count;
                    let fault = if count < 0 {
                        Some(Error::new(ErrorKind::InvalidBoundary, start))
                    } else if end as usize > len {
                        Some(Error::new(ErrorKind::Truncated, start))
                    } else if destination_end > u32::MAX as i64 {
                        Some(Error::new(ErrorKind::ArithmeticOverflow, dst))
                    } else if destination_end > len as i64 {
                        Some(Error::new(ErrorKind::Truncated, dst))
                    } else {
                        None
                    };
                    let mut actual = before;
                    let result = move_bytes(&mut actual[..len], Span { start, end }, dst);
                    if let Some(error) = fault {
                        assert_eq!(result, Err(error));
                        assert_eq!(actual, before, "failed move changed supplied storage");
                    } else {
                        assert_eq!(result, Ok(()));
                        let mut expected = before;
                        expected[dst as usize..destination_end as usize]
                            .copy_from_slice(&before[start as usize..end as usize]);
                        assert_eq!(actual, expected);
                    }
                }
            }
        }
    }
}

#[test]
fn empty_and_identity_moves_still_validate_all_bounds() {
    let before = [0xa5; 4];
    for (src, dst, fault) in [
        (Span { start: 5, end: 5 }, 0, (ErrorKind::Truncated, 5)),
        (Span { start: 0, end: 0 }, 5, (ErrorKind::Truncated, 5)),
        (
            Span { start: 0, end: 0 },
            u32::MAX,
            (ErrorKind::Truncated, u32::MAX),
        ),
        (Span { start: 0, end: 5 }, 0, (ErrorKind::Truncated, 0)),
        (
            Span { start: 4, end: 3 },
            4,
            (ErrorKind::InvalidBoundary, 4),
        ),
        (
            Span { start: 0, end: 1 },
            u32::MAX,
            (ErrorKind::ArithmeticOverflow, u32::MAX),
        ),
        (
            Span { start: 0, end: 4 },
            u32::MAX - 3,
            (ErrorKind::ArithmeticOverflow, u32::MAX - 3),
        ),
    ] {
        let mut actual = before;
        assert_eq!(
            move_bytes(&mut actual, src, dst),
            Err(Error::new(fault.0, fault.1))
        );
        assert_eq!(actual, before);
    }
}

#[path = "support/moves.rs"]
mod support;

#[test]
fn chunk_boundaries_and_unaligned_overlap_match_naive_loop() {
    let mut executed = 0;
    support::cases(|start, end, dest| {
        let mut actual = support::initial();
        let mut expected = actual;
        support::naive(&mut expected, start, end, dest);
        move_bytes(
            &mut actual,
            Span {
                start: start as u32,
                end: end as u32,
            },
            dest as u32,
        )
        .unwrap();
        assert_eq!(actual, expected, "{start}..{end} -> {dest}");
        executed += 1;
    });
    assert_eq!(executed, 450);
}

#[test]
fn every_small_range_matches_naive_loop_including_empty_slices() {
    for len in 0..=16 {
        for start in 0..=len {
            for end in start..=len {
                for dest in 0..=len - (end - start) {
                    let mut actual = support::initial();
                    let mut expected = actual;
                    support::naive(&mut expected[..len], start, end, dest);
                    move_bytes(
                        &mut actual[..len],
                        Span {
                            start: start as u32,
                            end: end as u32,
                        },
                        dest as u32,
                    )
                    .unwrap();
                    assert_eq!(actual, expected, "len={len}; {start}..{end} -> {dest}");
                }
            }
        }
    }
}

#[path = "support/word_moves.rs"]
mod word_moves;

#[test]
fn tiered_thresholds_and_twenty_kib_moves_match_naive_oracle() {
    let cap = if cfg!(miri) { 8_192 } else { 24_576 };
    let mut initial = vec![0u8; cap];
    for (i, byte) in initial.iter_mut().enumerate() {
        *byte = (i.wrapping_mul(73) ^ (i >> 8)) as u8;
    }
    for (start, end, dst) in [
        // 40 B: small overlap vs disjoint
        (10, 50, 18),
        (18, 58, 10),
        (10, 50, 50),
        // 64 / 65 B tier boundary
        (100, 164, 108),
        (108, 172, 100),
        (100, 165, 108),
        (108, 173, 100),
        // 1 KiB overlap vs disjoint
        (64, 1088, 72),
        (72, 1096, 64),
        (64, 1088, 1088),
        // 1025 B small-gap overlap vs len == 4 * gap above 1 KiB (gap = 257: len = 1028 strips vs 1029 buffer)
        (64, 1089, 72),
        (72, 1097, 64),
        (100, 1128, 357),
        (357, 1385, 100),
        (100, 1129, 357),
        (357, 1386, 100),
        // len == 4 * gap around 1 KiB gap (gap = 1023: len = 4092 strips vs 4093 buffer; gap = 1024 strips)
        (100, 4192, 1123),
        (1123, 5215, 100),
        (100, 4193, 1123),
        (1123, 5216, 100),
        (100, 4197, 1124),
        (1124, 5221, 100),
        // Non-multiple of 3,072 multi-chunk overlap (7,000 B) and 20 KiB overlap / strips / disjoint
        (100, 7100, 116),
        (116, 7116, 100),
        (100, 7100, 1123),
        (1123, 8123, 100),
        (100, 20_580, 140),
        (140, 20_620, 100),
        (100, 20_580, 1124),
        (1124, 21_604, 100),
        (0, 20_480, 4096),
        (4096, 24_576, 0),
        (0, 12_288, 12_288),
    ] {
        if start <= initial.len() && end <= initial.len() && dst + (end - start) <= initial.len() {
            let mut actual = initial.clone();
            let mut expected = initial.clone();
            support::naive(&mut expected, start, end, dst);
            move_bytes(
                &mut actual,
                Span {
                    start: start as u32,
                    end: end as u32,
                },
                dst as u32,
            )
            .unwrap();
            assert_eq!(actual, expected, "{start}..{end} -> {dst}");
        }
    }
}

#[test]
fn multi_chunk_tail_remove_exercises_prefer_large_and_matches_naive_oracle() {
    use blubber_core::raw::{prepare_tail_remove, InlinePath, Step};
    use blubber_core::{KeyDomain, KeyLayout, Layout, Leaf, VariableField};
    static U64: Layout = Layout::Leaf(Leaf::Unsigned(8));
    static MAP: Layout = Layout::Map {
        key: KeyLayout {
            width: 8,
            domain: KeyDomain::Unsigned,
        },
        value: &U64,
    };
    static ROOT: Layout = Layout::Struct {
        fixed_bytes: 0,
        fixed: &[],
        variable: &[VariableField {
            declaration: 0,
            layout: &MAP,
        }],
    };
    // 450 * 16 = 7,200 B payload -> removing key 0 shifts 7,184 B (> 3,072 B, not a multiple of 3,072).
    let count = 450u32;
    let used = 16 + count * 16;
    let mut initial = Vec::with_capacity(used as usize + 64);
    initial.extend_from_slice(b"tailmult");
    initial.extend_from_slice(&used.to_le_bytes());
    initial.extend_from_slice(&count.to_le_bytes());
    for i in 0..count {
        initial.extend_from_slice(&(i as u64 * 2 + 1).to_be_bytes());
        initial.extend_from_slice(&(i as u64 ^ 0x5a5a_0000).to_le_bytes());
    }
    initial.resize(initial.len() + 64, 0xa5);
    let mut expected = initial.clone();
    support::naive(&mut expected, 32, used as usize, 16);
    expected[(used - 16) as usize..used as usize].fill(0);
    expected[8..12].copy_from_slice(&(used - 16).to_le_bytes());
    expected[12..16].copy_from_slice(&(count - 1).to_le_bytes());
    let mut actual = initial;
    let mut path = InlinePath::new();
    path.push(Step::Field(0)).unwrap();
    let key = 1u64.to_be_bytes();
    let loan = prepare_tail_remove(&mut actual, *b"tailmult", 4, &ROOT, &path, 0, Some(&key))
        .unwrap()
        .unwrap();
    assert_eq!(loan.required_len(), used);
    loan.finish();
    assert_eq!(actual, expected);

    macro_rules! fixed_stride_root {
        ($stride:expr) => {{
            static ELEM: Layout = Layout::Leaf(Leaf::Raw($stride));
            static LIST: Layout = Layout::List { element: &ELEM };
            static STRUCT_ROOT: Layout = Layout::Struct {
                fixed_bytes: 0,
                fixed: &[],
                variable: &[VariableField {
                    declaration: 0,
                    layout: &LIST,
                }],
            };
            (&STRUCT_ROOT, $stride)
        }};
    }

    // Exercise prefer_large thresholds and fallback paths through TailRemove with varied element strides.
    for ((root, stride), count, spare) in [
        (fixed_stride_root!(257u32), 5u32, 2_048usize), // 1,028 B == 4 * 257 -> strip loop
        (fixed_stride_root!(257u32), 6u32, 2_048usize), // 1,285 B > 4 * 257 -> prefer_large
        (fixed_stride_root!(1_023u32), 5u32, 64usize),  // 4,092 B == 4 * 1,023 -> strip loop
        (fixed_stride_root!(1_023u32), 6u32, 64usize), // 5,115 B > 4 * 1,023 -> multi-chunk prefer_large
        (fixed_stride_root!(1_024u32), 6u32, 64usize), // gap == 1,024 -> fallback strip/disjoint
        (fixed_stride_root!(16u32), 63u32, 0usize),    // bytes.len() == 1,024 <= 1,024 -> fallback
        (fixed_stride_root!(16u32), 64u32, 1_024usize), // len = 1,008 <= 1,024 -> fallback
    ] {
        let list_used = 16 + count * stride;
        let mut list_buf = Vec::with_capacity(list_used as usize + spare);
        list_buf.extend_from_slice(b"tailmult");
        list_buf.extend_from_slice(&list_used.to_le_bytes());
        list_buf.extend_from_slice(&count.to_le_bytes());
        for i in 0..count * stride {
            list_buf.push((i.wrapping_mul(37) ^ (i >> 5)) as u8);
        }
        list_buf.resize(list_buf.len() + spare, 0xa5);
        if spare == 0 && stride == 16 && count == 63 {
            assert_eq!(list_buf.len(), 1_024);
        }
        let mut expected_list = list_buf.clone();
        support::naive(
            &mut expected_list,
            16 + stride as usize,
            list_used as usize,
            16,
        );
        expected_list[(list_used - stride) as usize..list_used as usize].fill(0);
        expected_list[8..12].copy_from_slice(&(list_used - stride).to_le_bytes());
        expected_list[12..16].copy_from_slice(&(count - 1).to_le_bytes());
        let loan = prepare_tail_remove(&mut list_buf, *b"tailmult", 4, root, &path, 0, None)
            .unwrap()
            .unwrap();
        loan.finish();
        assert_eq!(list_buf, expected_list, "stride={stride} count={count}");
    }
}
