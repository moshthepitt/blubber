//! Bounded checks of the unified 16-byte Wire Format v2 account envelope.

use blubber_core::envelope::{
    bump_edit_gen, clear_cpi_lock, init_header, parse_header, set_cpi_lock, write_tombstone,
    EnvelopeHeader, FLAG_CLOSED, FLAG_CPI_LOCK, HEADER_LEN, KNOWN_FLAGS_MASK,
    TOMBSTONE_DISCRIMINATOR, UNINIT_DISCRIMINATOR, WIRE_VERSION,
};
use blubber_core::{Error, ErrorKind};

const VALID_DISC: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];

#[kani::proof]
#[kani::unwind(18)]
fn envelope_parse_header_exact_classification() {
    let buf: [u8; 20] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 20);
    let min_account_len: u32 = kani::any();
    kani::assume(min_account_len <= 24);
    let is_fixed: bool = kani::any();
    let disc_kind: u8 = kani::any();
    kani::assume(disc_kind < 3);
    let expected_disc = match disc_kind {
        0 => UNINIT_DISCRIMINATOR,
        1 => TOMBSTONE_DISCRIMINATOR,
        _ => VALID_DISC,
    };
    let slice = &buf[..len];
    let res = parse_header(slice, &expected_disc, min_account_len, is_fixed);

    let disc_valid =
        expected_disc != UNINIT_DISCRIMINATOR && expected_disc != TOMBSTONE_DISCRIMINATOR;
    let expected = if !disc_valid || min_account_len < HEADER_LEN {
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    } else if len < HEADER_LEN as usize {
        Err(Error::new(ErrorKind::Truncated, 0))
    } else if slice[..8] == TOMBSTONE_DISCRIMINATOR {
        Err(Error::new(ErrorKind::Closed, 0))
    } else if slice[..8] != expected_disc {
        Err(Error::new(ErrorKind::Discriminator, 0))
    } else if slice[12] != WIRE_VERSION {
        Err(Error::new(ErrorKind::UnsupportedVersion, 12))
    } else if (slice[13] & !KNOWN_FLAGS_MASK) != 0 {
        Err(Error::new(ErrorKind::InvalidFlags, 13))
    } else if (slice[13] & FLAG_CLOSED) != 0 {
        Err(Error::new(ErrorKind::Closed, 13))
    } else if (slice[13] & FLAG_CPI_LOCK) != 0 {
        Err(Error::new(ErrorKind::CpiLocked, 13))
    } else {
        let used = u32::from_le_bytes([slice[8], slice[9], slice[10], slice[11]]);
        if used < min_account_len || (used as usize) > len || (is_fixed && used != min_account_len)
        {
            Err(Error::new(ErrorKind::UsedLength, 8))
        } else {
            let edit_gen = u16::from_le_bytes([slice[14], slice[15]]);
            Ok(EnvelopeHeader {
                used_len: used,
                flags: slice[13],
                edit_gen,
            })
        }
    };
    assert_eq!(res, expected);
    kani::cover!(res.is_ok() && is_fixed, "valid fixed envelope accepted");
    kani::cover!(res.is_ok() && !is_fixed, "valid variable envelope accepted");
    kani::cover!(
        res == Err(Error::new(ErrorKind::UnsupportedVersion, 12)),
        "wrong version rejected"
    );
    kani::cover!(
        res == Err(Error::new(ErrorKind::InvalidFlags, 13)),
        "reserved flags rejected"
    );
    kani::cover!(
        res == Err(Error::new(ErrorKind::CpiLocked, 13)),
        "cpi lock rejected"
    );
    kani::cover!(
        res == Err(Error::new(ErrorKind::Closed, 0)),
        "tombstone rejected"
    );
}

#[kani::proof]
#[kani::unwind(22)]
fn envelope_init_header_theorem_a_and_roundtrip() {
    let mut buf: [u8; 20] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 20);
    let before = buf;
    let used_len: u32 = kani::any();
    kani::assume(used_len <= 24);
    let min_account_len: u32 = kani::any();
    kani::assume(min_account_len <= 24);
    let is_fixed: bool = kani::any();
    let disc_valid: bool = kani::any();
    let disc = if disc_valid {
        VALID_DISC
    } else {
        TOMBSTONE_DISCRIMINATOR
    };

    let res = init_header(&mut buf[..len], &disc, used_len, min_account_len, is_fixed);
    match res {
        Ok(()) => {
            assert!(disc_valid && min_account_len >= HEADER_LEN && len >= 16);
            assert_eq!(&buf[..8], &disc);
            assert_eq!(&buf[8..12], &used_len.to_le_bytes());
            assert_eq!(buf[12], WIRE_VERSION);
            assert_eq!(buf[13], 0);
            assert_eq!(&buf[14..16], &0u16.to_le_bytes());
            assert_eq!(&buf[16..], &before[16..]);
            let parsed = parse_header(&buf[..len], &disc, min_account_len, is_fixed).unwrap();
            assert_eq!(
                parsed,
                EnvelopeHeader {
                    used_len,
                    flags: 0,
                    edit_gen: 0
                }
            );
        }
        Err(_) => {
            assert_eq!(buf, before);
        }
    }
    kani::cover!(res.is_ok(), "init_header succeeded and parsed cleanly");
    kani::cover!(
        res == Err(Error::new(ErrorKind::AlreadyInitialized, 0)),
        "init_header rejected already initialized"
    );
    kani::cover!(
        res == Err(Error::new(ErrorKind::Closed, 0)),
        "init_header rejected tombstone"
    );
}

#[kani::proof]
#[kani::unwind(22)]
fn envelope_cpi_lock_set_and_clear_roundtrip() {
    let mut buf = [0u8; 20];
    let tail: [u8; 4] = kani::any();
    buf[16..20].copy_from_slice(&tail);
    let init_gen: u16 = kani::any();
    init_header(&mut buf, &VALID_DISC, 20, 16, false).unwrap();
    buf[14..16].copy_from_slice(&init_gen.to_le_bytes());

    let before_lock = buf;
    set_cpi_lock(&mut buf, &VALID_DISC, 16, false).unwrap();
    assert_eq!(buf[13], FLAG_CPI_LOCK);
    assert_eq!(&buf[..13], &before_lock[..13]);
    assert_eq!(&buf[14..], &before_lock[14..]);

    // Locked account cannot be parsed or re-locked.
    assert_eq!(
        parse_header(&buf, &VALID_DISC, 16, false),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );
    let locked_snap = buf;
    assert_eq!(
        set_cpi_lock(&mut buf, &VALID_DISC, 16, false),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );
    assert_eq!(buf, locked_snap);

    // Clearing restores exact pre-lock state and rejects double-clear.
    clear_cpi_lock(&mut buf, &VALID_DISC).unwrap();
    assert_eq!(buf, before_lock);
    assert_eq!(
        clear_cpi_lock(&mut buf, &VALID_DISC),
        Err(Error::new(ErrorKind::InvalidFlags, 13))
    );
    assert_eq!(buf, before_lock);
    kani::cover!(init_gen == u16::MAX, "cpi lock preserves max edit_gen");
}

#[kani::proof]
#[kani::unwind(22)]
fn envelope_clear_cpi_lock_zero_writes_on_err() {
    let mut buf: [u8; 18] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 18);
    let before = buf;
    let res = clear_cpi_lock(&mut buf[..len], &VALID_DISC);
    match res {
        Ok(()) => {
            assert!(len >= 16);
            assert_eq!(before[13] & FLAG_CPI_LOCK, FLAG_CPI_LOCK);
            assert_eq!(buf[13], before[13] & !FLAG_CPI_LOCK);
            assert_eq!(&buf[..13], &before[..13]);
            assert_eq!(&buf[14..], &before[14..]);
        }
        Err(_) => {
            assert_eq!(buf, before);
        }
    }
    kani::cover!(res.is_ok(), "clear_cpi_lock cleared valid lock");
    kani::cover!(res.is_err(), "clear_cpi_lock rejected invalid state");
}

#[kani::proof]
#[kani::unwind(22)]
fn envelope_set_cpi_lock_zero_writes_on_err() {
    let mut buf: [u8; 18] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 18);
    let before = buf;
    let res = set_cpi_lock(&mut buf[..len], &VALID_DISC, 16, false);
    match res {
        Ok(()) => {
            assert!(len >= 16);
            assert_eq!(buf[13], before[13] | FLAG_CPI_LOCK);
            assert_eq!(&buf[..13], &before[..13]);
            assert_eq!(&buf[14..], &before[14..]);
        }
        Err(_) => {
            assert_eq!(buf, before);
        }
    }
    kani::cover!(res.is_ok(), "set_cpi_lock locked valid envelope");
    kani::cover!(res.is_err(), "set_cpi_lock rejected invalid envelope");
}

#[kani::proof]
#[kani::unwind(22)]
fn envelope_write_tombstone_blocks_reopen_and_reinit() {
    let mut buf: [u8; 20] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 20);
    let before = buf;
    let res = write_tombstone(&mut buf[..len]);
    if len < 16 {
        assert_eq!(res, Err(Error::new(ErrorKind::Truncated, 0)));
        assert_eq!(buf, before);
    } else {
        assert_eq!(res, Ok(()));
        assert_eq!(&buf[..8], &TOMBSTONE_DISCRIMINATOR);
        assert_eq!(&buf[8..12], &0u32.to_le_bytes());
        assert_eq!(buf[12], WIRE_VERSION);
        assert_eq!(buf[13], FLAG_CLOSED);
        assert_eq!(&buf[14..16], &0u16.to_le_bytes());
        assert_eq!(&buf[16..], &before[16..]);
        assert_eq!(
            parse_header(&buf[..len], &VALID_DISC, 16, false),
            Err(Error::new(ErrorKind::Closed, 0))
        );
        let tomb = buf;
        assert_eq!(
            init_header(&mut buf[..len], &VALID_DISC, 16, 16, false),
            Err(Error::new(ErrorKind::Closed, 0))
        );
        assert_eq!(buf, tomb);
    }
    kani::cover!(len >= 16, "tombstone permanently closes account");
    kani::cover!(len < 16, "short buffer rejected without writes");
}

#[kani::proof]
#[kani::unwind(22)]
fn envelope_bump_edit_gen_wrapping_and_framing() {
    let mut buf: [u8; 20] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 20);
    let before = buf;
    let res = bump_edit_gen(&mut buf[..len]);
    if len < 16 {
        assert_eq!(res, Err(Error::new(ErrorKind::Truncated, 0)));
        assert_eq!(buf, before);
    } else {
        let prev = u16::from_le_bytes([before[14], before[15]]);
        let expected = prev.wrapping_add(1);
        assert_eq!(res, Ok(expected));
        assert_eq!(&buf[14..16], &expected.to_le_bytes());
        assert_eq!(&buf[..14], &before[..14]);
        assert_eq!(&buf[16..], &before[16..]);
        kani::cover!(prev == u16::MAX, "u16::MAX wraps cleanly to 0");
        kani::cover!(prev == 0, "zero increments to 1");
    }
    kani::cover!(len < 16, "short buffer rejected");
}

#[kani::proof]
#[kani::unwind(26)]
fn envelope_fixed_account_requires_exact_min_len() {
    let mut buf = [0u8; 24];
    let used: u32 = kani::any();
    kani::assume(used <= 24);
    let min_len = 20u32;
    let before = buf;
    let res = init_header(&mut buf, &VALID_DISC, used, min_len, true);
    if used == min_len {
        assert_eq!(res, Ok(()));
        assert!(parse_header(&buf, &VALID_DISC, min_len, true).is_ok());
    } else {
        assert_eq!(res, Err(Error::new(ErrorKind::UsedLength, 8)));
        assert_eq!(buf, before);
    }
    kani::cover!(used == min_len, "exact min_len accepted for fixed account");
    kani::cover!(
        used > min_len && used <= 24,
        "oversized used_len rejected for fixed account"
    );
}
