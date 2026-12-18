use super::{move_bytes_prefer_large, Span};

fn fill_pattern(buf: &mut [u8]) {
    for (i, byte) in buf.iter_mut().enumerate() {
        *byte = ((i.wrapping_mul(37)) ^ (i >> 5) ^ 0x5a) as u8;
    }
}

#[test]
fn move_bytes_prefer_large_rightward_and_leftward_match_naive() {
    let cases: &[(u32, u32, u32)] = &[
        // Exact 1,792-byte single-chunk rightward overlap (gap=64, 1792 > 4*64)
        (64, 64 + 1_792, 64 + 64),
        // Exact 1,792-byte leftward overlap (gap=64)
        (64 + 64, 64 + 64 + 1_792, 64),
        // Multi-chunk rightward overlap across 1,792 B chunks (gap=512, 3072 > 4*512)
        (64, 64 + 3_072, 64 + 512),
        // Multi-chunk rightward overlap with large gap (len=5,115, gap=1,023, 5115 > 4*1023)
        (100, 100 + 5_115, 100 + 1_023),
        // Multi-chunk rightward overlap with small gap (len=7,000, gap=16)
        (100, 100 + 7_000, 100 + 16),
        // Multi-chunk leftward overlaps for symmetry
        (100 + 1_023, 100 + 1_023 + 5_115, 100),
        (100 + 16, 100 + 16 + 7_000, 100),
        // Exact 1,024-byte buffer fallback guard
        (16, 1_024, 0),
    ];

    for &(start, end, dst) in cases {
        let buf_len = if end == 1_024 && start == 16 && dst == 0 {
            1_024
        } else {
            8_192
        };
        let mut actual = [0u8; 8_192];
        fill_pattern(&mut actual[..buf_len]);
        let mut expected = actual;
        expected[..buf_len].copy_within(start as usize..end as usize, dst as usize);

        move_bytes_prefer_large(&mut actual[..buf_len], Span { start, end }, dst).unwrap();
        assert_eq!(
            &actual[..buf_len],
            &expected[..buf_len],
            "prefer_large mismatch for {start}..{end} -> {dst} (len={buf_len})"
        );
    }
}
