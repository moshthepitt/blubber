#![forbid(unsafe_code)]

//! Host integration tests for Wire Format v2 foundations:
//! Envelope v2, words, UTF-8 validation, and the compact 256 B split mover.

use blubber_core::envelope::{
    bump_edit_gen, clear_cpi_lock, init_header, parse_header, set_cpi_lock, write_tombstone,
    EnvelopeHeader, FLAG_CLOSED, FLAG_CPI_LOCK, HEADER_LEN, KNOWN_FLAGS_MASK,
    TOMBSTONE_DISCRIMINATOR, UNINIT_DISCRIMINATOR, WIRE_VERSION,
};
use blubber_core::{
    checked_span, move_bytes, read_u32, validate_utf8, write_u32, Error, ErrorKind, Span,
};

const SAMPLE_DISC: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
const OTHER_DISC: [u8; 8] = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x01, 0x02, 0x03];

fn make_initialized(total_len: usize, used_len: u32, min_len: u32, is_fixed: bool) -> Vec<u8> {
    let mut buf = vec![0u8; total_len];
    for (i, b) in buf.iter_mut().enumerate().skip(16) {
        *b = ((i * 29 + 7) & 0xff) as u8;
    }
    init_header(&mut buf, &SAMPLE_DISC, used_len, min_len, is_fixed).unwrap();
    buf
}

#[test]
fn envelope_constants_match_wire_v2_spec() {
    assert_eq!(HEADER_LEN, 16);
    assert_eq!(WIRE_VERSION, 2);
    assert_eq!(TOMBSTONE_DISCRIMINATOR, [0xFF; 8]);
    assert_eq!(UNINIT_DISCRIMINATOR, [0x00; 8]);
    assert_eq!(FLAG_CLOSED, 0x01);
    assert_eq!(FLAG_CPI_LOCK, 0x02);
    assert_eq!(KNOWN_FLAGS_MASK, 0x03);
}

#[test]
fn init_and_parse_header_happy_paths_variable_and_fixed() {
    // Variable account with spare trailing capacity.
    let mut var_buf = vec![0u8; 64];
    for (i, b) in var_buf.iter_mut().enumerate().skip(16) {
        *b = (i as u8).wrapping_mul(13);
    }
    let payload_snapshot = var_buf[16..].to_vec();

    assert_eq!(
        init_header(&mut var_buf, &SAMPLE_DISC, 40, 24, false),
        Ok(())
    );
    assert_eq!(&var_buf[0..8], &SAMPLE_DISC);
    assert_eq!(read_u32(&var_buf, 8), Ok(40));
    assert_eq!(var_buf[12], WIRE_VERSION);
    assert_eq!(var_buf[13], 0);
    assert_eq!(&var_buf[14..16], &[0, 0]);
    assert_eq!(&var_buf[16..], &payload_snapshot[..]);

    assert_eq!(
        parse_header(&var_buf, &SAMPLE_DISC, 24, false),
        Ok(EnvelopeHeader {
            used_len: 40,
            flags: 0,
            edit_gen: 0,
        })
    );

    // Pure-fixed account requires exact used_len == min_account_len.
    let mut fixed_buf = vec![0u8; 48];
    assert_eq!(
        init_header(&mut fixed_buf, &SAMPLE_DISC, 32, 32, true),
        Ok(())
    );
    assert_eq!(
        parse_header(&fixed_buf, &SAMPLE_DISC, 32, true),
        Ok(EnvelopeHeader {
            used_len: 32,
            flags: 0,
            edit_gen: 0,
        })
    );
    // Exact 16-byte header-only account (min_account_len == 16).
    let mut empty_acct = [0u8; 16];
    assert_eq!(
        init_header(&mut empty_acct, &SAMPLE_DISC, 16, 16, true),
        Ok(())
    );
    assert_eq!(
        parse_header(&empty_acct, &SAMPLE_DISC, 16, true),
        Ok(EnvelopeHeader {
            used_len: 16,
            flags: 0,
            edit_gen: 0,
        })
    );
}

#[test]
fn parse_header_rejects_every_error_path_with_exact_precedence() {
    let valid = make_initialized(48, 32, 24, false);

    // 1. InvalidSchema: zero disc, tombstone disc, or min_account_len < 16
    assert_eq!(
        parse_header(&valid, &UNINIT_DISCRIMINATOR, 24, false),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        parse_header(&valid, &TOMBSTONE_DISCRIMINATOR, 24, false),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        parse_header(&valid, &SAMPLE_DISC, 15, false),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    // InvalidSchema precedes Truncated
    assert_eq!(
        parse_header(&[], &UNINIT_DISCRIMINATOR, 24, false),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );

    // 2. Truncated at 0 for any len < 16
    for len in 0..16 {
        assert_eq!(
            parse_header(&valid[..len], &SAMPLE_DISC, 16, false),
            Err(Error::new(ErrorKind::Truncated, 0))
        );
    }

    // 3. Closed tombstone at 0 (precedes Discriminator and later fields)
    let mut tomb = valid.clone();
    tomb[0..8].copy_from_slice(&TOMBSTONE_DISCRIMINATOR);
    tomb[12] = 99;
    tomb[13] = 0xFF;
    assert_eq!(
        parse_header(&tomb, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::Closed, 0))
    );

    // 4. Discriminator mismatch at 0 (uninit or different schema)
    let mut uninit = vec![0u8; 32];
    uninit[12] = 99;
    assert_eq!(
        parse_header(&uninit, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::Discriminator, 0))
    );
    assert_eq!(
        parse_header(&valid, &OTHER_DISC, 24, false),
        Err(Error::new(ErrorKind::Discriminator, 0))
    );

    // 5. UnsupportedVersion at 12 (precedes flags and used_len)
    for bad_ver in [0u8, 1, 3, 255] {
        let mut buf = valid.clone();
        buf[12] = bad_ver;
        buf[13] = 0xFC;
        assert_eq!(
            parse_header(&buf, &SAMPLE_DISC, 24, false),
            Err(Error::new(ErrorKind::UnsupportedVersion, 12))
        );
    }

    // 6. InvalidFlags at 13 for any bit in 2..=7 (precedes Closed/CpiLocked flags)
    for bit in 2..8 {
        let mut buf = valid.clone();
        buf[13] = (1u8 << bit) | FLAG_CLOSED | FLAG_CPI_LOCK;
        assert_eq!(
            parse_header(&buf, &SAMPLE_DISC, 24, false),
            Err(Error::new(ErrorKind::InvalidFlags, 13))
        );
    }

    // 7. FLAG_CLOSED at 13 (precedes FLAG_CPI_LOCK)
    let mut closed_flag = valid.clone();
    closed_flag[13] = FLAG_CLOSED | FLAG_CPI_LOCK;
    assert_eq!(
        parse_header(&closed_flag, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::Closed, 13))
    );

    // 8. FLAG_CPI_LOCK at 13 (precedes UsedLength)
    let mut locked = valid.clone();
    locked[13] = FLAG_CPI_LOCK;
    write_u32(&mut locked, 8, 999).unwrap();
    assert_eq!(
        parse_header(&locked, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );

    // 9. UsedLength at 8: below min, above slice len, or fixed mismatch
    let mut too_small = valid.clone();
    write_u32(&mut too_small, 8, 23).unwrap();
    assert_eq!(
        parse_header(&too_small, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    let mut too_large = valid.clone();
    write_u32(&mut too_large, 8, 49).unwrap();
    assert_eq!(
        parse_header(&too_large, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    // Fixed mismatch: used_len == 32, min == 24
    assert_eq!(
        parse_header(&valid, &SAMPLE_DISC, 24, true),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
}

#[test]
fn init_header_theorem_a_never_writes_on_error() {
    let mut short = [0x55u8; 15];
    let snap = short;
    assert_eq!(
        init_header(&mut short, &SAMPLE_DISC, 16, 16, true),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
    assert_eq!(short, snap);

    // Invalid schema disc / min_account_len
    let mut zero = [0u8; 32];
    assert_eq!(
        init_header(&mut zero, &UNINIT_DISCRIMINATOR, 16, 16, true),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(zero, [0u8; 32]);
    assert_eq!(
        init_header(&mut zero, &TOMBSTONE_DISCRIMINATOR, 16, 16, true),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(zero, [0u8; 32]);
    assert_eq!(
        init_header(&mut zero, &SAMPLE_DISC, 16, 12, false),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(zero, [0u8; 32]);

    // Pre-initialized account -> AlreadyInitialized, zero bytes changed
    let mut preinit = make_initialized(32, 24, 24, false);
    let snap = preinit.clone();
    assert_eq!(
        init_header(&mut preinit, &OTHER_DISC, 24, 24, false),
        Err(Error::new(ErrorKind::AlreadyInitialized, 0))
    );
    assert_eq!(preinit, snap);

    // Non-zero single byte in disc -> AlreadyInitialized, zero bytes changed
    let mut dirty = [0u8; 32];
    dirty[7] = 1;
    let snap = dirty;
    assert_eq!(
        init_header(&mut dirty, &SAMPLE_DISC, 24, 24, false),
        Err(Error::new(ErrorKind::AlreadyInitialized, 0))
    );
    assert_eq!(dirty, snap);

    // Tombstoned account -> Closed (NOT AlreadyInitialized), zero bytes changed
    let mut tomb = make_initialized(32, 24, 24, false);
    write_tombstone(&mut tomb).unwrap();
    let snap = tomb.clone();
    assert_eq!(
        init_header(&mut tomb, &SAMPLE_DISC, 24, 24, false),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(tomb, snap);

    // Invalid used_len (below min, above len, fixed mismatch) -> zero bytes changed
    let mut uninit = vec![0u8; 32];
    uninit[16..].fill(0xAB);
    let snap = uninit.clone();
    for (used, min, fixed) in [(16, 24, false), (33, 24, false), (28, 24, true)] {
        assert_eq!(
            init_header(&mut uninit, &SAMPLE_DISC, used, min, fixed),
            Err(Error::new(ErrorKind::UsedLength, 8))
        );
        assert_eq!(uninit, snap);
    }
}

#[test]
fn cpi_lock_set_and_clear_exact_byte_13_framing() {
    let mut buf = make_initialized(48, 32, 24, false);
    let before = buf.clone();

    // Clearing an unlocked envelope must fail with InvalidFlags @ 13 and leave bytes untouched.
    assert_eq!(
        clear_cpi_lock(&mut buf, &SAMPLE_DISC),
        Err(Error::new(ErrorKind::InvalidFlags, 13))
    );
    assert_eq!(buf, before);

    // Set lock: only byte 13 changes
    assert_eq!(set_cpi_lock(&mut buf, &SAMPLE_DISC, 24, false), Ok(()));
    assert_eq!(buf[13], FLAG_CPI_LOCK);
    for i in 0..buf.len() {
        if i != 13 {
            assert_eq!(buf[i], before[i], "byte {i} changed unexpectedly");
        }
    }

    // While locked, parse_header and re-entrant set_cpi_lock both reject with CpiLocked
    assert_eq!(
        parse_header(&buf, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );
    let locked_snap = buf.clone();
    assert_eq!(
        set_cpi_lock(&mut buf, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );
    assert_eq!(buf, locked_snap);

    // Clear lock with wrong disc fails without modifying buffer
    assert_eq!(
        clear_cpi_lock(&mut buf, &OTHER_DISC),
        Err(Error::new(ErrorKind::Discriminator, 0))
    );
    assert_eq!(buf, locked_snap);

    // Clear lock with valid disc restores exact original bytes
    assert_eq!(clear_cpi_lock(&mut buf, &SAMPLE_DISC), Ok(()));
    assert_eq!(buf, before);
    assert_eq!(
        parse_header(&buf, &SAMPLE_DISC, 24, false),
        Ok(EnvelopeHeader {
            used_len: 32,
            flags: 0,
            edit_gen: 0,
        })
    );

    // Double-clear (already unlocked) fails with InvalidFlags @ 13 and leaves bytes untouched.
    assert_eq!(
        clear_cpi_lock(&mut buf, &SAMPLE_DISC),
        Err(Error::new(ErrorKind::InvalidFlags, 13))
    );
    assert_eq!(buf, before);

    // Clear lock rejects invalid schema, truncated, bad version, reserved flags, closed flag
    assert_eq!(
        clear_cpi_lock(&mut buf, &UNINIT_DISCRIMINATOR),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    let mut short = [0u8; 15];
    assert_eq!(
        clear_cpi_lock(&mut short, &SAMPLE_DISC),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
    let mut bad_ver = buf.clone();
    bad_ver[12] = 1;
    bad_ver[13] = FLAG_CPI_LOCK;
    let bad_ver_snap = bad_ver.clone();
    assert_eq!(
        clear_cpi_lock(&mut bad_ver, &SAMPLE_DISC),
        Err(Error::new(ErrorKind::UnsupportedVersion, 12))
    );
    assert_eq!(bad_ver, bad_ver_snap);
    let mut bad_flags = buf.clone();
    bad_flags[13] = 0x80 | FLAG_CPI_LOCK;
    let bad_flags_snap = bad_flags.clone();
    assert_eq!(
        clear_cpi_lock(&mut bad_flags, &SAMPLE_DISC),
        Err(Error::new(ErrorKind::InvalidFlags, 13))
    );
    assert_eq!(bad_flags, bad_flags_snap);
    let mut closed = buf.clone();
    closed[13] = FLAG_CLOSED | FLAG_CPI_LOCK;
    let closed_snap = closed.clone();
    assert_eq!(
        clear_cpi_lock(&mut closed, &SAMPLE_DISC),
        Err(Error::new(ErrorKind::Closed, 13))
    );
    assert_eq!(closed, closed_snap);
}

#[test]
fn write_tombstone_and_bump_edit_gen_framing_and_wrapping() {
    let mut buf = make_initialized(40, 32, 24, false);
    let before = buf.clone();

    // Bump edit_gen: 0 -> 1 -> 2, only bytes 14..16 change
    assert_eq!(bump_edit_gen(&mut buf), Ok(1));
    assert_eq!(buf[14], 1);
    assert_eq!(buf[15], 0);
    for i in 0..buf.len() {
        if !(14..16).contains(&i) {
            assert_eq!(buf[i], before[i]);
        }
    }
    assert_eq!(
        parse_header(&buf, &SAMPLE_DISC, 24, false),
        Ok(EnvelopeHeader {
            used_len: 32,
            flags: 0,
            edit_gen: 1,
        })
    );

    // Wrapping u16::MAX -> 0
    buf[14] = 0xFF;
    buf[15] = 0xFF;
    assert_eq!(bump_edit_gen(&mut buf), Ok(0));
    assert_eq!(&buf[14..16], &[0x00, 0x00]);
    assert_eq!(bump_edit_gen(&mut buf), Ok(1));

    // Truncated buffer rejected without mutation
    let mut short = [0x42u8; 15];
    assert_eq!(
        bump_edit_gen(&mut short),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
    assert_eq!(short, [0x42u8; 15]);
    assert_eq!(
        write_tombstone(&mut short),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
    assert_eq!(short, [0x42u8; 15]);

    // Write tombstone: leaves payload >= 16 untouched
    let payload_before = buf[16..].to_vec();
    assert_eq!(write_tombstone(&mut buf), Ok(()));
    assert_eq!(&buf[0..8], &TOMBSTONE_DISCRIMINATOR);
    assert_eq!(read_u32(&buf, 8), Ok(0));
    assert_eq!(buf[12], WIRE_VERSION);
    assert_eq!(buf[13], FLAG_CLOSED);
    assert_eq!(&buf[14..16], &[0, 0]);
    assert_eq!(&buf[16..], &payload_before[..]);

    // Tombstoned account cannot be parsed, locked, unlocked, or re-initialized
    assert_eq!(
        parse_header(&buf, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(
        set_cpi_lock(&mut buf, &SAMPLE_DISC, 24, false),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(
        clear_cpi_lock(&mut buf, &SAMPLE_DISC),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(
        init_header(&mut buf, &SAMPLE_DISC, 24, 24, false),
        Err(Error::new(ErrorKind::Closed, 0))
    );
}

#[test]
fn move_bytes_compact_256_covers_disjoint_strip_and_overlap_paths() {
    let mut seed = vec![0u8; 6_144];
    for (i, b) in seed.iter_mut().enumerate() {
        *b = ((i.wrapping_mul(41)) ^ (i >> 4) ^ 0xA5) as u8;
    }

    // Exercises every dispatch arm in move_bytes:
    // 1. Disjoint forward & backward (gap >= len)
    // 2. Bufferless strip forward & backward:
    //    - gap >= 256 (even when len > 4 * gap)
    //    - gap < 256 && len <= 4 * gap
    // 3. Compact 256 B overlap mover forward & backward:
    //    - gap < 256 && len > 4 * gap (small, exact 256, 257, 512, > 1000, > 3000 B)
    let cases: &[(u32, u32, u32)] = &[
        // Disjoint
        (0, 500, 1_000),
        (1_000, 1_500, 0),
        (100, 100, 2_000), // empty
        (200, 800, 200),   // identity
        // Strip path: len <= 4 * gap (gap = 100, len = 400)
        (100, 500, 200), // rightward strip
        (200, 600, 100), // leftward strip
        // Strip path: gap >= 256 even when len > 4 * gap (gap = 256, len = 1500)
        (64, 64 + 1_500, 64 + 256),
        (64 + 256, 64 + 256 + 1_500, 64),
        // Strip path: gap = 300, len = 2_000
        (32, 32 + 2_000, 32 + 300),
        (32 + 300, 32 + 300 + 2_000, 32),
        // Compact 256 B overlap path: small len, gap = 1..3
        (10, 27, 12), // len = 17, gap = 2
        (12, 29, 10), // len = 17, gap = 2
        (5, 69, 6),   // len = 64, gap = 1
        (6, 70, 5),   // len = 64, gap = 1
        // Compact 256 B overlap path: exact 256, 257, 512, 1024, 2500, 4096 B
        (16, 16 + 256, 16 + 7),
        (16 + 7, 16 + 7 + 256, 16),
        (16, 16 + 257, 16 + 13),
        (16 + 13, 16 + 13 + 257, 16),
        (32, 32 + 512, 32 + 64),
        (32 + 64, 32 + 64 + 512, 32),
        (64, 64 + 1_024, 64 + 255), // gap = 255, len = 1024 > 4 * 255 = 1020
        (64 + 255, 64 + 255 + 1_024, 64),
        (64, 64 + 2_500, 64 + 17),
        (64 + 17, 64 + 17 + 2_500, 64),
        (128, 128 + 4_096, 128 + 129),
        (128 + 129, 128 + 129 + 4_096, 128),
    ];

    for &(start, end, dst) in cases {
        let mut actual = seed.clone();
        let mut expected = seed.clone();
        expected.copy_within(start as usize..end as usize, dst as usize);

        assert_eq!(
            move_bytes(&mut actual, Span { start, end }, dst),
            Ok(()),
            "move failed for {start}..{end} -> {dst}"
        );
        assert_eq!(actual, expected, "mismatch for {start}..{end} -> {dst}");
    }

    // Error paths preserve all bytes (Theorem A).
    let mut err_buf = seed[..64].to_vec();
    let snap = err_buf.clone();
    assert_eq!(
        move_bytes(&mut err_buf, Span { start: 10, end: 5 }, 0),
        Err(Error::new(ErrorKind::InvalidBoundary, 10))
    );
    assert_eq!(err_buf, snap);
    assert_eq!(
        move_bytes(&mut err_buf, Span { start: 10, end: 65 }, 0),
        Err(Error::new(ErrorKind::Truncated, 10))
    );
    assert_eq!(err_buf, snap);
    assert_eq!(
        move_bytes(&mut err_buf, Span { start: 0, end: 8 }, u32::MAX),
        Err(Error::new(ErrorKind::ArithmeticOverflow, u32::MAX))
    );
    assert_eq!(err_buf, snap);
    assert_eq!(
        move_bytes(&mut err_buf, Span { start: 0, end: 16 }, 50),
        Err(Error::new(ErrorKind::Truncated, 50))
    );
    assert_eq!(err_buf, snap);
}

#[test]
fn public_words_and_utf8_smoke() {
    assert_eq!(checked_span(16, 32, 64), Ok(Span { start: 16, end: 48 }));
    assert_eq!(
        checked_span(u32::MAX, 1, u32::MAX),
        Err(Error::new(ErrorKind::ArithmeticOverflow, u32::MAX))
    );
    assert_eq!(validate_utf8("blubber v2 λ€🦀".as_bytes()), Ok(()));
    assert_eq!(
        validate_utf8(&[b'x', 0x80]),
        Err(Error::new(ErrorKind::InvalidUtf8, 1))
    );
}
