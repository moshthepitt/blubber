#![forbid(unsafe_code)]

//! Comprehensive host unit tests for all 0.8.0 `blubber-core` Verus-verified foundations:
//! - `codec` (`WireAddress`, `FixedOption`, `WireFixed`, `WireKey`, `decode_f32_bits_at`, `decode_f64_bits_at`)
//! - `envelope` (`parse_header_fast`, `commit_edit_header`, `parse_cpi_locked_header`, `unlock_cpi_checked`, `tombstone_in_place`)
//! - `rent_math` (`check_payer_post_balance`, `check_create_space`, `check_creation_space`, `check_spare_growth`, `decide_trim_refund_capped`)
//! - `transform` (`preflight_migrate_account`, `preflight_migrate_legacy`, `prepare_migrate_bytes`, `publish_migrated_header`)
//! - `struct_dir` (`var_field_span`, `struct_anc_run`, `replace_var_field`, `reserve_var_field`, `park_suffix`, `unpark_suffix`)
//! - `strided` (`strided_header_len`, `strided_entry_span`, `bsearch_strided`, `validate_strided_keys`, `check_next_wire_key`, `remove_sorted_wire_keys`, `strided_*_in_struct`)
//! - `chunked_list` (`chunked_push_in_struct`, `chunked_replace_in_struct`, `chunked_remove_in_struct`)

use blubber_core::chunked_list::{
    chunked_push_in_struct, chunked_remove_in_struct, chunked_replace_in_struct, lookup_item,
    validate_chunked_list_structure,
};
use blubber_core::codec::{
    decode_f32_bits_at, decode_f64_bits_at, FixedOption, WireAddress, WireFixed, WireKey,
    CANONICAL_F32_NAN_BITS, CANONICAL_F64_NAN_BITS,
};
use blubber_core::envelope::{
    commit_edit_header, init_header, parse_cpi_locked_header, parse_header, parse_header_fast,
    set_cpi_lock, tombstone_in_place, unlock_cpi_checked, EnvelopeHeader, FLAG_CLOSED,
    FLAG_CPI_LOCK, TOMBSTONE_DISCRIMINATOR, UNINIT_DISCRIMINATOR, WIRE_VERSION,
};
use blubber_core::rent_math::{
    check_create_space, check_creation_space, check_payer_post_balance, check_spare_growth,
    decide_trim_refund_capped, TrimRefundPlan, MAX_ACCOUNT_DATA_LEN, MAX_PERMITTED_DATA_INCREASE,
};
use blubber_core::strided::{
    bsearch_strided, check_next_wire_key, remove_sorted_wire_keys, strided_entry_span,
    strided_header_len, strided_push_in_struct, strided_remove_in_struct, strided_set_in_struct,
    strided_upsert_in_struct, validate_strided_keys,
};
use blubber_core::struct_dir::{
    park_suffix, replace_var_field, reserve_var_field, struct_anc_run, unpark_suffix,
    var_field_span,
};
use blubber_core::transform::{
    preflight_migrate_account, preflight_migrate_legacy, prepare_migrate_bytes,
    publish_migrated_header, MigratePlan,
};
use blubber_core::{write_u32, Error, ErrorKind, Search, Span};

const DISC_A: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
const DISC_B: [u8; 8] = [9, 10, 11, 12, 13, 14, 15, 16];

// ===========================================================================
// 1. codec
// ===========================================================================

#[test]
fn codec_wire_fixed_and_key_roundtrips_and_order() {
    let mut buf = [0u8; 128];

    // Primitives round-trip via WireFixed.
    0xABu8.encode_at(&mut buf, 0).unwrap();
    assert_eq!(u8::decode_at(&buf, 0), Ok(0xAB));
    true.encode_at(&mut buf, 1).unwrap();
    assert_eq!(bool::decode_at(&buf, 1), Ok(true));
    buf[2] = 2;
    assert_eq!(
        bool::decode_at(&buf, 2),
        Err(Error::new(ErrorKind::InvalidBool, 2))
    );

    (-123456789i64).encode_at(&mut buf, 8).unwrap();
    assert_eq!(i64::decode_at(&buf, 8), Ok(-123456789i64));
    u128::MAX.encode_at(&mut buf, 16).unwrap();
    assert_eq!(u128::decode_at(&buf, 16), Ok(u128::MAX));
    i128::MIN.encode_at(&mut buf, 32).unwrap();
    assert_eq!(i128::decode_at(&buf, 32), Ok(i128::MIN));

    // WireAddress round-trip + helpers.
    let addr = WireAddress::new([0x42; 32]);
    assert_eq!(addr.to_bytes(), [0x42; 32]);
    assert_eq!(addr.as_bytes(), &[0x42; 32]);
    assert_eq!(WireAddress::default(), WireAddress::ZERO);
    addr.encode_at(&mut buf, 48).unwrap();
    assert_eq!(WireAddress::decode_at(&buf, 48), Ok(addr));

    // FixedOption Some / None / non-zero None padding / invalid tag.
    let opt_some = FixedOption::some(0xDEAD_BEEFu32);
    opt_some.encode_at(&mut buf, 80).unwrap();
    assert_eq!(FixedOption::<u32>::decode_at(&buf, 80), Ok(opt_some));
    assert_eq!(opt_some.into_inner(), Some(0xDEAD_BEEF));

    buf[80..85].fill(0xFF);
    let opt_none = FixedOption::<u32>::none();
    opt_none.encode_at(&mut buf, 80).unwrap();
    assert_eq!(&buf[80..85], &[0, 0, 0, 0, 0]);
    assert_eq!(FixedOption::<u32>::decode_at(&buf, 80), Ok(opt_none));

    buf[84] = 1; // Non-zero padding inside None
    assert_eq!(
        FixedOption::<u32>::decode_at(&buf, 80),
        Err(Error::new(ErrorKind::InvalidPadding, 84))
    );
    buf[80] = 2; // Invalid tag
    assert_eq!(
        FixedOption::<u32>::decode_at(&buf, 80),
        Err(Error::new(ErrorKind::InvalidTag, 80))
    );

    // Order-preserving WireKey checks for signed integers.
    let vals: [i64; 5] = [i64::MIN, -1, 0, 1, i64::MAX];
    let mut keys = [[0u8; 8]; 5];
    for (i, &v) in vals.iter().enumerate() {
        v.encode_key_at(&mut keys[i], 0).unwrap();
        assert_eq!(i64::decode_key_at(&keys[i], 0), Ok(v));
    }
    for i in 0..4 {
        assert!(keys[i] < keys[i + 1], "signed wire key must preserve order");
    }

    // Truncated offset checks.
    assert_eq!(
        u32::decode_at(&buf[..3], 0),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        u32::encode_at(1u32, &mut buf[..3], 0),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
}

#[test]
fn codec_f32_and_f64_canonical_nan_checks() {
    let mut b4 = [0u8; 4];
    CANONICAL_F32_NAN_BITS.encode_at(&mut b4, 0).unwrap();
    assert_eq!(decode_f32_bits_at(&b4, 0), Ok(CANONICAL_F32_NAN_BITS));

    // Non-canonical f32 NaNs (sign bit set or payload != 0) rejected.
    for bad in [
        0x7fc0_0001u32,
        0xffc0_0000u32,
        0x7f80_0001u32,
        0xffff_ffffu32,
    ] {
        bad.encode_at(&mut b4, 0).unwrap();
        assert_eq!(
            decode_f32_bits_at(&b4, 0),
            Err(Error::new(ErrorKind::InvalidFloat, 0))
        );
    }
    // Normal, -0.0, +/-inf accepted.
    for ok in [
        0.0f32.to_bits(),
        (-0.0f32).to_bits(),
        f32::INFINITY.to_bits(),
        f32::NEG_INFINITY.to_bits(),
        1.5f32.to_bits(),
    ] {
        ok.encode_at(&mut b4, 0).unwrap();
        assert_eq!(decode_f32_bits_at(&b4, 0), Ok(ok));
    }

    let mut b8 = [0u8; 8];
    CANONICAL_F64_NAN_BITS.encode_at(&mut b8, 0).unwrap();
    assert_eq!(decode_f64_bits_at(&b8, 0), Ok(CANONICAL_F64_NAN_BITS));
    for bad in [
        0x7ff8_0000_0000_0001u64,
        0xfff8_0000_0000_0000u64,
        0x7ff0_0000_0000_0001u64,
    ] {
        bad.encode_at(&mut b8, 0).unwrap();
        assert_eq!(
            decode_f64_bits_at(&b8, 0),
            Err(Error::new(ErrorKind::InvalidFloat, 0))
        );
    }
    for ok in [
        0.0f64.to_bits(),
        (-0.0f64).to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        42.25f64.to_bits(),
    ] {
        ok.encode_at(&mut b8, 0).unwrap();
        assert_eq!(decode_f64_bits_at(&b8, 0), Ok(ok));
    }
}

// ===========================================================================
// 2. envelope extensions
// ===========================================================================

#[test]
fn envelope_fast_commit_cpi_unlock_and_tombstone() {
    let mut buf = vec![0u8; 64];
    buf[16..].fill(0x5A);
    init_header(&mut buf, &DISC_A, 40, 24, false).unwrap();

    // parse_header_fast matches parse_header on happy path and error paths.
    assert_eq!(
        parse_header_fast(&buf, &DISC_A, 24, false),
        parse_header(&buf, &DISC_A, 24, false)
    );
    assert_eq!(
        parse_header_fast(&buf, &DISC_B, 24, false),
        parse_header(&buf, &DISC_B, 24, false)
    );
    assert_eq!(
        parse_header_fast(&buf, &UNINIT_DISCRIMINATOR, 24, false),
        parse_header(&buf, &UNINIT_DISCRIMINATOR, 24, false)
    );

    // commit_edit_header updates used_len and wraps edit_gen.
    buf[14..16].copy_from_slice(&u16::MAX.to_le_bytes());
    let next_gen = commit_edit_header(&mut buf, 24, false, 48).unwrap();
    assert_eq!(next_gen, 0);
    assert_eq!(
        parse_header_fast(&buf, &DISC_A, 24, false),
        Ok(EnvelopeHeader {
            used_len: 48,
            flags: 0,
            edit_gen: 0,
        })
    );
    // Rejects invalid used_len with zero writes.
    let snap = buf.clone();
    assert_eq!(
        commit_edit_header(&mut buf, 24, false, 20),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        commit_edit_header(&mut buf, 24, true, 48),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    assert_eq!(buf, snap);

    // CPI lock -> parse_cpi_locked_header -> unlock_cpi_checked fail-closed.
    set_cpi_lock(&mut buf, &DISC_A, 24, false).unwrap();
    assert_eq!(
        parse_header_fast(&buf, &DISC_A, 24, false),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );
    assert_eq!(
        parse_cpi_locked_header(&buf, &DISC_A, 24, false),
        Ok(EnvelopeHeader {
            used_len: 48,
            flags: FLAG_CPI_LOCK,
            edit_gen: 0,
        })
    );
    // Tamper used_len past capacity while locked -> unlock_cpi_checked MUST fail closed with zero writes!
    let mut tampered = buf.clone();
    write_u32(&mut tampered, 8, 999).unwrap();
    let tampered_snap = tampered.clone();
    assert_eq!(
        unlock_cpi_checked(&mut tampered, &DISC_A, 24, false),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    assert_eq!(tampered, tampered_snap);

    // Valid unlock succeeds and clears only FLAG_CPI_LOCK.
    let unlocked = unlock_cpi_checked(&mut buf, &DISC_A, 24, false).unwrap();
    assert_eq!(unlocked.flags, 0);
    assert_eq!(buf[13], 0);
    // Second unlock fails with InvalidFlags at 13, zero writes.
    let unlocked_snap = buf.clone();
    assert_eq!(
        unlock_cpi_checked(&mut buf, &DISC_A, 24, false),
        Err(Error::new(ErrorKind::InvalidFlags, 13))
    );
    assert_eq!(buf, unlocked_snap);

    // tombstone_in_place zeros all bytes >= 16 and writes permanent tombstone.
    tombstone_in_place(&mut buf, &DISC_A, 24, false).unwrap();
    assert_eq!(&buf[0..8], &TOMBSTONE_DISCRIMINATOR);
    assert_eq!(&buf[8..12], &0u32.to_le_bytes());
    assert_eq!(buf[12], WIRE_VERSION);
    assert_eq!(buf[13], FLAG_CLOSED);
    assert_eq!(&buf[14..16], &0u16.to_le_bytes());
    assert!(buf[16..].iter().all(|&b| b == 0));

    // Re-tombstoning fails closed.
    let tomb_snap = buf.clone();
    assert_eq!(
        tombstone_in_place(&mut buf, &DISC_A, 24, false),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(buf, tomb_snap);
}

// ===========================================================================
// 3. rent_math (2-band capped trim refund)
// ===========================================================================

#[test]
fn rent_math_checks_and_two_band_refund() {
    // Payer post balance: exact 0 or >= min ok; 1..min rejected; underflow rejected.
    assert_eq!(check_payer_post_balance(1000, 1000, 890_880), Ok(()));
    assert_eq!(
        check_payer_post_balance(2_000_000, 1_000_000, 890_880),
        Ok(())
    );
    assert_eq!(
        check_payer_post_balance(1_000_000, 500_000, 890_880),
        Err(Error::new(ErrorKind::RentShortfall, Error::NO_OFFSET))
    );
    assert_eq!(
        check_payer_post_balance(100, 200, 890_880),
        Err(Error::new(ErrorKind::RentShortfall, Error::NO_OFFSET))
    );

    // Creation space checks.
    assert_eq!(check_create_space(32, 0, true), Ok(48));
    assert_eq!(
        check_create_space(32, 1, true),
        Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET))
    );
    assert_eq!(check_create_space(32, 64, false), Ok(112));
    assert_eq!(check_creation_space(MAX_PERMITTED_DATA_INCREASE), Ok(()));
    assert_eq!(
        check_creation_space(MAX_PERMITTED_DATA_INCREASE + 1),
        Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET))
    );
    assert_eq!(
        check_creation_space(MAX_ACCOUNT_DATA_LEN + 1),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );

    // Spare growth checks.
    assert_eq!(check_spare_growth(100, 60, 40, false, 10_000), Ok(None));
    assert_eq!(
        check_spare_growth(100, 60, 50, false, 10_000),
        Ok(Some(110))
    );
    assert_eq!(
        check_spare_growth(100, 60, 50, true, 10_000),
        Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET))
    );
    assert_eq!(
        check_spare_growth(100, 60, 50, false, 105),
        Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET))
    );
    assert_eq!(
        check_spare_growth(
            100,
            60,
            MAX_PERMITTED_DATA_INCREASE + 41,
            false,
            MAX_ACCOUNT_DATA_LEN
        ),
        Err(Error::new(ErrorKind::GrowthLimit, Error::NO_OFFSET))
    );

    // 2-band trim refund:
    // Case A: Pre-existing vault SOL (5 SOL surplus) + no shrink -> NoTransfer.
    assert_eq!(
        decide_trim_refund_capped(5_001_000, 1_000, 1_000, 1_000, 0, 1_000_000, 890_880),
        Ok(TrimRefundPlan::NoTransfer)
    );
    // Case B: Grew above watermark via surplus (funded=0), then shrank back to watermark -> 0 refundable!
    assert_eq!(
        decide_trim_refund_capped(5_002_000, 1_000, 2_000, 1_000, 0, 1_000_000, 890_880),
        Ok(TrimRefundPlan::NoTransfer)
    );
    // Case C: Payer funded 400 lamports of growth above watermark (wm=1000, old=2000), shrink to 700:
    // Band 1 (below wm) = 1000 - 700 = 300; Band 2 (above wm) = min(2000 - 1000, 400) = 400 -> total 700.
    // Pre-existing 5_000_000 SOL surplus MUST remain untouched!
    assert_eq!(
        decide_trim_refund_capped(5_002_000, 700, 2_000, 1_000, 400, 1_000_000, 890_880),
        Ok(TrimRefundPlan::Transfer {
            amount: 700,
            state_lamports: 5_001_300,
            recipient_lamports: 1_000_700,
            new_funded_lamports: 0,
        })
    );
    // Case D: Recipient would end below rent minimum -> NoTransfer (never brick).
    assert_eq!(
        decide_trim_refund_capped(2_000, 1_000, 2_000, 2_000, 0, 0, 890_880),
        Ok(TrimRefundPlan::NoTransfer)
    );
    // Case E: State below new_min -> RentShortfall.
    assert_eq!(
        decide_trim_refund_capped(500, 1_000, 2_000, 2_000, 0, 1_000_000, 890_880),
        Err(Error::new(ErrorKind::RentShortfall, Error::NO_OFFSET))
    );
}

// ===========================================================================
// 4. transform (stale-byte elimination)
// ===========================================================================

#[test]
fn transform_migrate_account_and_legacy_zero_fills_prefix() {
    // Source account: header(16) + old_prefix(8 bytes of 0xAA) + tail(12 bytes [1..=12]) + dirty spare(0xEE).
    let mut buf = vec![0xEEu8; 80];
    buf[..16].fill(0);
    init_header(&mut buf, &DISC_A, 36, 24, false).unwrap();
    buf[16..24].fill(0xAA);
    for (i, b) in buf[24..36].iter_mut().enumerate() {
        *b = (i + 1) as u8;
    }

    // Grow prefix from 24 -> 40 bytes.
    let plan =
        preflight_migrate_account(&buf, &DISC_A, 24, false, 24, &DISC_B, 40, false, 40).unwrap();
    assert_eq!(
        plan,
        MigratePlan {
            old_prefix_len: 24,
            old_used_len: 36,
            new_prefix_len: 40,
            new_used_len: 52,
            next_edit_gen: 1,
        }
    );
    prepare_migrate_bytes(&mut buf, plan).unwrap();
    // Stale-byte guarantee: [16..40) MUST be all zeros, [40..52) exact tail, [52..80) all zeros.
    assert!(buf[16..40].iter().all(|&b| b == 0));
    assert_eq!(&buf[40..52], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    assert!(buf[52..].iter().all(|&b| b == 0));

    publish_migrated_header(
        &mut buf,
        &DISC_B,
        40,
        false,
        plan.new_used_len,
        plan.next_edit_gen,
    )
    .unwrap();
    assert_eq!(
        parse_header(&buf, &DISC_B, 40, false),
        Ok(EnvelopeHeader {
            used_len: 52,
            flags: 0,
            edit_gen: 1,
        })
    );

    // Legacy migration rejects closed tombstone and preserves tail while zeroing [16..new_prefix).
    let mut tomb = vec![0xFFu8; 48];
    assert_eq!(
        preflight_migrate_legacy(&tomb, 8, 20, &DISC_A, 24, false, 24),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    tomb[0..8].copy_from_slice(b"LEGACY01");
    tomb[8..16].copy_from_slice(b"TAILDATA");
    let lplan = preflight_migrate_legacy(&tomb, 8, 16, &DISC_A, 24, false, 24).unwrap();
    assert_eq!(lplan.next_edit_gen, 0);
    assert_eq!(lplan.new_used_len, 32);
    prepare_migrate_bytes(&mut tomb, lplan).unwrap();
    assert!(tomb[16..24].iter().all(|&b| b == 0));
    assert_eq!(&tomb[24..32], b"TAILDATA");
    assert!(tomb[32..].iter().all(|&b| b == 0));
    publish_migrated_header(
        &mut tomb,
        &DISC_A,
        24,
        false,
        lplan.new_used_len,
        lplan.next_edit_gen,
    )
    .unwrap();
    assert_eq!(
        parse_header(&tomb, &DISC_A, 24, false).unwrap().used_len,
        32
    );
}

// ===========================================================================
// 5. struct_dir + park_suffix / unpark_suffix
// ===========================================================================

#[test]
fn struct_dir_replace_reserve_and_park_unpark() {
    // Struct with 24-byte fixed prefix and 3 variable fields ("ab", "cdef", "ghi").
    let fixed_base = 24u32;
    let mut buf = vec![0u8; 128];
    for (i, b) in buf[..24].iter_mut().enumerate() {
        *b = (0xA0 + i) as u8;
    }
    let fixed_snap = buf[..24].to_vec();
    // Directory for 3 var fields = 2 * u32 = 8 bytes: ends = [2, 6].
    write_u32(&mut buf, 24, 2).unwrap();
    write_u32(&mut buf, 28, 6).unwrap();
    buf[32..34].copy_from_slice(b"ab");
    buf[34..38].copy_from_slice(b"cdef");
    buf[38..41].copy_from_slice(b"ghi");
    let mut used = 41u32;

    assert_eq!(
        var_field_span(&buf[24..], 3, 17, 0),
        Ok(Span { start: 8, end: 10 })
    );
    assert_eq!(
        var_field_span(&buf[24..], 3, 17, 1),
        Ok(Span { start: 10, end: 14 })
    );
    assert_eq!(
        var_field_span(&buf[24..], 3, 17, 2),
        Ok(Span { start: 14, end: 17 })
    );
    assert!(struct_anc_run(0, 0, 3, 17).unwrap().is_some());
    assert!(struct_anc_run(0, 2, 3, 17).unwrap().is_none());

    // Grow middle field "cdef" -> "0123456789"
    let next = replace_var_field(&mut buf, &mut used, fixed_base, 3, 1, b"0123456789").unwrap();
    assert_eq!(next, 47);
    assert_eq!(&buf[..24], &fixed_snap[..]);
    let s0 = var_field_span(&buf[24..], 3, used - 24, 0).unwrap();
    let s1 = var_field_span(&buf[24..], 3, used - 24, 1).unwrap();
    let s2 = var_field_span(&buf[24..], 3, used - 24, 2).unwrap();
    assert_eq!(&buf[24 + s0.start as usize..24 + s0.end as usize], b"ab");
    assert_eq!(
        &buf[24 + s1.start as usize..24 + s1.end as usize],
        b"0123456789"
    );
    assert_eq!(&buf[24 + s2.start as usize..24 + s2.end as usize], b"ghi");

    // Reserve-shrink first field to 1 byte.
    let (shrunk_used, slot) = reserve_var_field(&mut buf, &mut used, fixed_base, 3, 0, 1).unwrap();
    assert_eq!(shrunk_used, 46);
    buf[slot.start as usize..slot.end as usize].copy_from_slice(b"Z");
    let s0 = var_field_span(&buf[24..], 3, used - 24, 0).unwrap();
    let s2 = var_field_span(&buf[24..], 3, used - 24, 2).unwrap();
    assert_eq!(&buf[24 + s0.start as usize..24 + s0.end as usize], b"Z");
    assert_eq!(&buf[24 + s2.start as usize..24 + s2.end as usize], b"ghi");

    // park_suffix + unpark_suffix overlap-safe round-trip.
    let mut scratch = vec![0u8; 32];
    scratch[..12].copy_from_slice(b"HEAD__SUFFIX");
    let parked = park_suffix(&mut scratch, 6, 12).unwrap();
    assert_eq!(parked, 26);
    assert_eq!(&scratch[..6], b"HEAD__");
    assert_eq!(&scratch[26..32], b"SUFFIX");
    scratch[6..14].copy_from_slice(b"GROWN___");
    unpark_suffix(&mut scratch, parked, 14).unwrap();
    assert_eq!(&scratch[..20], b"HEAD__GROWN___SUFFIX");
}

// ===========================================================================
// 6. strided (unbounded batch removal + in-struct helpers)
// ===========================================================================

#[test]
fn strided_batch_remove_unbounded_and_in_struct_ops() {
    // Test 100 entries with 4-byte wire keys and 8-byte stride; remove 70 sorted keys (> old 64 cap!).
    let stride = 8u32;
    let kw = 4u32;
    let count = 100u32;
    let mut region = vec![0u8; 4 + (count * stride) as usize];
    write_u32(&mut region, 0, count).unwrap();
    for i in 0..count {
        let off = 4 + (i * stride) as usize;
        i.encode_key_at(&mut region, off as u32).unwrap();
        (i * 10).encode_at(&mut region, (off + 4) as u32).unwrap();
    }
    assert_eq!(strided_header_len(&region, stride), Ok(count));
    assert_eq!(
        strided_entry_span(count, stride, 5),
        Ok(Span { start: 44, end: 52 })
    );
    validate_strided_keys(&region[4..], count, kw, stride).unwrap();

    let mut target = [0u8; 4];
    42u32.encode_key_at(&mut target, 0).unwrap();
    assert_eq!(
        bsearch_strided(&region[4..], count, kw, stride, &target),
        Search {
            found: true,
            index: 42
        }
    );
    let mut prev = [0u8; 4];
    10u32.encode_key_at(&mut prev, 0).unwrap();
    assert_eq!(check_next_wire_key(&prev, &target), Ok(()));
    assert_eq!(
        check_next_wire_key(&target, &prev),
        Err(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET))
    );

    // Build 70 strictly sorted removal keys (including some misses).
    let mut rem_keys = Vec::new();
    for k in 0u32..70 {
        let mut kb = [0u8; 4];
        let val = if k < 65 { k } else { 200 + k }; // 65 hits, 5 misses
        val.encode_key_at(&mut kb, 0).unwrap();
        rem_keys.extend_from_slice(&kb);
    }
    let removed =
        remove_sorted_wire_keys(&mut region[4..], count, kw, stride, &rem_keys, 70).unwrap();
    assert_eq!(removed, 65);
    let new_count = count - removed;
    assert_eq!(new_count, 35);
    validate_strided_keys(
        &region[4..(4 + new_count * stride) as usize],
        new_count,
        kw,
        stride,
    )
    .unwrap();
    for i in 0..new_count {
        let k = u32::decode_key_at(&region, 4 + i * stride).unwrap();
        let v = u32::decode_at(&region, 4 + i * stride + 4).unwrap();
        assert_eq!(k, 65 + i);
        assert_eq!(v, (65 + i) * 10);
    }

    // In-struct strided upsert / remove / push / set with 2 variable fields (map at ord 0, list at ord 1).
    let fixed_base = 16u32;
    let mut acct = vec![0u8; 256];
    init_header(&mut acct, &DISC_A, 28, 28, false).unwrap();
    // var dir: 1 u32 = 4 bytes -> field 0 ends at 4 (empty map: 4-byte count=0), field 1 = 4-byte count=0.
    write_u32(&mut acct, 16, 4).unwrap();
    write_u32(&mut acct, 20, 0).unwrap();
    write_u32(&mut acct, 24, 0).unwrap();
    let mut used = 28u32;

    let mut entry = [0u8; 8];
    10u32.encode_key_at(&mut entry, 0).unwrap();
    111u32.encode_at(&mut entry, 4).unwrap();
    let (u, ins) =
        strided_upsert_in_struct(&mut acct, &mut used, fixed_base, 2, 0, 4, 8, &entry).unwrap();
    assert!(ins);
    assert_eq!(u, 36);

    // Update existing key in place (no growth).
    222u32.encode_at(&mut entry, 4).unwrap();
    let (used_after_update, inserted_again) =
        strided_upsert_in_struct(&mut acct, &mut used, fixed_base, 2, 0, 4, 8, &entry).unwrap();
    assert!(!inserted_again);
    assert_eq!(used_after_update, 36);

    // Push & set on list field (ord 1).
    let elem = 0x1234_5678u32.to_le_bytes();
    strided_push_in_struct(&mut acct, &mut used, fixed_base, 2, 1, 4, &elem).unwrap();
    assert_eq!(used, 40);
    let replacement = 0x9999_8888u32.to_le_bytes();
    strided_set_in_struct(&mut acct, used, fixed_base, 2, 1, 4, 0, &replacement).unwrap();

    // Remove map entry (ord 0) and confirm list (ord 1) survived verbatim!
    let (used_after_remove, rem) =
        strided_remove_in_struct(&mut acct, &mut used, fixed_base, 2, 0, 4, 8, &entry[0..4])
            .unwrap();
    assert!(rem);
    assert_eq!(used_after_remove, 32);
    let list_span = var_field_span(&acct[16..], 2, used - 16, 1).unwrap();
    assert_eq!(
        &acct[16 + list_span.start as usize + 4..16 + list_span.end as usize],
        &replacement
    );
}

// ===========================================================================
// 7. chunked_*_in_struct (1-level in-struct chunked helpers)
// ===========================================================================

#[test]
fn chunked_in_struct_push_replace_remove_preserves_siblings() {
    // Struct with 16B header + 3 var fields: [prefix_tag, chunked_list(block_size=4), suffix_tag].
    let fixed_base = 16u32;
    let mut acct = vec![0u8; 2048];
    init_header(&mut acct, &DISC_A, 38, 38, false).unwrap();
    // var dir: 2 u32s (8 bytes). field0 = "PRE"(3), field1 = empty chunked list (4B count=0), field2 = "SUF"(3).
    // rel ends: [3, 7]. total var = 8 + 10 = 18 -> used = 34.
    let mut used = 34u32;
    write_u32(&mut acct, 8, used).unwrap();
    write_u32(&mut acct, 16, 3).unwrap();
    write_u32(&mut acct, 20, 7).unwrap();
    acct[24..27].copy_from_slice(b"PRE");
    write_u32(&mut acct, 27, 0).unwrap();
    acct[31..34].copy_from_slice(b"SUF");

    // Push 10 items (forces multiple chunks with block_size=4).
    let mut model: Vec<Vec<u8>> = Vec::new();
    for i in 0u8..10 {
        let item = vec![b'a' + i; (i as usize % 5) + 1];
        chunked_push_in_struct(&mut acct, &mut used, fixed_base, 3, 1, 4, &item).unwrap();
        model.push(item);
    }

    // Replace item 3 with a longer item, item 7 with empty item.
    chunked_replace_in_struct(
        &mut acct,
        &mut used,
        fixed_base,
        3,
        1,
        4,
        3,
        b"REPLACED_LONGER",
    )
    .unwrap();
    model[3] = b"REPLACED_LONGER".to_vec();
    chunked_replace_in_struct(&mut acct, &mut used, fixed_base, 3, 1, 4, 7, b"").unwrap();
    model[7] = Vec::new();

    // Remove items 0, 5, and last.
    for idx in [0u32, 5, 7] {
        chunked_remove_in_struct(&mut acct, &mut used, fixed_base, 3, 1, 4, idx).unwrap();
        model.remove(idx as usize);
    }

    // Verify siblings untouched and chunked list matches model 100%.
    let s0 = var_field_span(&acct[16..], 3, used - 16, 0).unwrap();
    let s1 = var_field_span(&acct[16..], 3, used - 16, 1).unwrap();
    let s2 = var_field_span(&acct[16..], 3, used - 16, 2).unwrap();
    assert_eq!(&acct[16 + s0.start as usize..16 + s0.end as usize], b"PRE");
    assert_eq!(&acct[16 + s2.start as usize..16 + s2.end as usize], b"SUF");

    let field = &acct[16 + s1.start as usize..16 + s1.end as usize];
    validate_chunked_list_structure(field, 4).unwrap();
    for (i, expected) in model.iter().enumerate() {
        let loc = lookup_item(field, i as u32, 4).unwrap();
        let got = &field[loc.item_span.start as usize..loc.item_span.end as usize];
        assert_eq!(got, expected.as_slice());
    }

    // Remove all remaining items -> collapses back to empty 4B chunked list.
    while !model.is_empty() {
        chunked_remove_in_struct(&mut acct, &mut used, fixed_base, 3, 1, 4, 0).unwrap();
        model.remove(0);
    }
    assert_eq!(used, 34);
    let s0 = var_field_span(&acct[16..], 3, used - 16, 0).unwrap();
    let s2 = var_field_span(&acct[16..], 3, used - 16, 2).unwrap();
    assert_eq!(&acct[16 + s0.start as usize..16 + s0.end as usize], b"PRE");
    assert_eq!(&acct[16 + s2.start as usize..16 + s2.end as usize], b"SUF");
}

// ===========================================================================
// 8. Exhaustive Boundary & Error-Path Edge-Case Suite
// ===========================================================================

#[test]
fn codec_all_primitives_wire_key_order_and_zero_writes_on_error() {
    let mut b = [0xCCu8; 64];

    // All remaining primitives round-trip + WireKey strict order.
    macro_rules! check_key_order {
        ($ty:ty, [$($v:expr),+]) => {{
            let vals: &[$ty] = &[$($v),+];
            let sz = <$ty as WireFixed>::wire_size() as usize;
            let mut prev: Option<Vec<u8>> = None;
            for &v in vals {
                v.encode_at(&mut b, 4).unwrap();
                assert_eq!(<$ty as WireFixed>::decode_at(&b, 4), Ok(v));
                v.encode_key_at(&mut b, 20).unwrap();
                assert_eq!(<$ty as WireKey>::decode_key_at(&b, 20), Ok(v));
                let cur = b[20..20 + sz].to_vec();
                if let Some(p) = prev {
                    assert!(p < cur, "key order failed for {}", core::any::type_name::<$ty>());
                }
                prev = Some(cur);
            }
            // Overflow offset & truncated encode leave buffer 100% untouched.
            let snap = b;
            assert_eq!(vals[0].encode_at(&mut b, u32::MAX), Err(Error::new(ErrorKind::ArithmeticOverflow, u32::MAX)));
            assert_eq!(vals[0].encode_key_at(&mut b, u32::MAX), Err(Error::new(ErrorKind::ArithmeticOverflow, u32::MAX)));
            assert_eq!(<$ty as WireFixed>::decode_at(&b, u32::MAX), Err(Error::new(ErrorKind::ArithmeticOverflow, u32::MAX)));
            assert_eq!(b, snap);
        }};
    }

    check_key_order!(u8, [0, 1, 127, 128, u8::MAX]);
    check_key_order!(i8, [i8::MIN, -1, 0, 1, i8::MAX]);
    check_key_order!(bool, [false, true]);
    check_key_order!(u16, [0, 1, 255, 256, u16::MAX]);
    check_key_order!(i16, [i16::MIN, -256, -1, 0, 1, 256, i16::MAX]);
    check_key_order!(u32, [0, 1, 0x0001_0000, u32::MAX]);
    check_key_order!(i32, [i32::MIN, -1, 0, 1, i32::MAX]);
    check_key_order!(u64, [0, 1, 1 << 32, u64::MAX]);
    check_key_order!(u128, [0, 1, 1 << 64, u128::MAX]);
    check_key_order!(
        i128,
        [i128::MIN, -(1i128 << 64), -1, 0, 1, 1i128 << 64, i128::MAX]
    );

    // FixedOption None non-zero padding at FIRST padding byte (off + 1), and invalid inner bool in Some.
    let mut opt = [0u8; 8];
    opt[1] = 1; // None tag with first padding byte non-zero
    assert_eq!(
        FixedOption::<u32>::decode_at(&opt, 0),
        Err(Error::new(ErrorKind::InvalidPadding, 1))
    );
    opt[0] = 1;
    opt[1] = 2; // Some(invalid bool)
    assert_eq!(
        FixedOption::<bool>::decode_at(&opt, 0),
        Err(Error::new(ErrorKind::InvalidBool, 1))
    );

    // Float edge cases: negative sNaN, subnormal, MAX, non-zero offset, truncation.
    let mut fb = [0u8; 16];
    let neg_snan32: u32 = 0xff80_0001;
    neg_snan32.encode_at(&mut fb, 4).unwrap();
    assert_eq!(
        decode_f32_bits_at(&fb, 4),
        Err(Error::new(ErrorKind::InvalidFloat, 4))
    );
    for ok32 in [1u32, f32::MAX.to_bits(), f32::MIN.to_bits()] {
        ok32.encode_at(&mut fb, 4).unwrap();
        assert_eq!(decode_f32_bits_at(&fb, 4), Ok(ok32));
    }
    assert_eq!(
        decode_f32_bits_at(&fb[..7], 4),
        Err(Error::new(ErrorKind::Truncated, 4))
    );

    let neg_snan64: u64 = 0xfff0_0000_0000_0001;
    neg_snan64.encode_at(&mut fb, 8).unwrap();
    assert_eq!(
        decode_f64_bits_at(&fb, 8),
        Err(Error::new(ErrorKind::InvalidFloat, 8))
    );
    for ok64 in [1u64, f64::MAX.to_bits(), f64::MIN.to_bits()] {
        ok64.encode_at(&mut fb, 8).unwrap();
        assert_eq!(decode_f64_bits_at(&fb, 8), Ok(ok64));
    }
    assert_eq!(
        decode_f64_bits_at(&fb[..15], 8),
        Err(Error::new(ErrorKind::Truncated, 8))
    );
}

#[test]
fn envelope_all_fault_paths_and_zero_write_guarantees() {
    let mut buf = vec![0u8; 32];
    init_header(&mut buf, &DISC_A, 24, 24, false).unwrap();

    // Exact equivalence between parse_header_fast and parse_header across every fault class.
    assert_eq!(
        parse_header_fast(&buf[..15], &DISC_A, 24, false),
        parse_header(&buf[..15], &DISC_A, 24, false)
    );
    assert_eq!(
        parse_header_fast(&buf, &DISC_A, 15, false),
        parse_header(&buf, &DISC_A, 15, false)
    );
    assert_eq!(
        parse_header_fast(&buf, &DISC_A, 24, true),
        parse_header(&buf, &DISC_A, 24, true)
    );
    let mut bad = buf.clone();
    bad[12] = 99;
    assert_eq!(
        parse_header_fast(&bad, &DISC_A, 24, false),
        parse_header(&bad, &DISC_A, 24, false)
    );
    bad[12] = WIRE_VERSION;
    bad[13] = 0x04;
    assert_eq!(
        parse_header_fast(&bad, &DISC_A, 24, false),
        parse_header(&bad, &DISC_A, 24, false)
    );
    bad[13] = FLAG_CLOSED;
    assert_eq!(
        parse_header_fast(&bad, &DISC_A, 24, false),
        parse_header(&bad, &DISC_A, 24, false)
    );
    bad[0..8].copy_from_slice(&TOMBSTONE_DISCRIMINATOR);
    assert_eq!(
        parse_header_fast(&bad, &DISC_A, 24, false),
        parse_header(&bad, &DISC_A, 24, false)
    );

    // commit_edit_header: <16, >len, min<16, fixed ok, frame untouched.
    assert_eq!(
        commit_edit_header(&mut buf[..15], 16, false, 16),
        Err(Error::new(ErrorKind::Truncated, 0))
    );
    assert_eq!(
        commit_edit_header(&mut buf, 15, false, 24),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        commit_edit_header(&mut buf, 24, false, 33),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    assert_eq!(commit_edit_header(&mut buf, 24, true, 24), Ok(1));

    // unlock_cpi_checked: wrong disc, closed, unknown flag, used_len < min.
    set_cpi_lock(&mut buf, &DISC_A, 24, false).unwrap();
    let locked_snap = buf.clone();
    assert_eq!(
        unlock_cpi_checked(&mut buf, &DISC_B, 24, false),
        Err(Error::new(ErrorKind::Discriminator, 0))
    );
    assert_eq!(
        unlock_cpi_checked(&mut buf, &DISC_A, 28, false),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    assert_eq!(buf, locked_snap);
    // tombstone_in_place rejects CPI-locked account with zero writes.
    assert_eq!(
        tombstone_in_place(&mut buf, &DISC_A, 24, false),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );
    assert_eq!(buf, locked_snap);

    // Exact 16-byte account tombstone succeeds cleanly.
    let mut exact16 = [0u8; 16];
    init_header(&mut exact16, &DISC_A, 16, 16, true).unwrap();
    tombstone_in_place(&mut exact16, &DISC_A, 16, true).unwrap();
    assert_eq!(&exact16[0..8], &TOMBSTONE_DISCRIMINATOR);
    assert_eq!(exact16[13], FLAG_CLOSED);
}

#[test]
fn rent_math_band2_first_partial_surplus_and_edge_cases() {
    // Exact boundary checks for check_payer_post_balance.
    assert_eq!(
        check_payer_post_balance(1_890_880, 1_000_000, 890_880),
        Ok(())
    );
    assert_eq!(
        check_payer_post_balance(1_890_879, 1_000_000, 890_880),
        Err(Error::new(ErrorKind::RentShortfall, Error::NO_OFFSET))
    );

    // check_spare_growth edge cases: cur < used, overflow, exact ceiling & MAX_PERMITTED_DATA_INCREASE.
    assert_eq!(check_spare_growth(50, 60, 10, false, 10_000), Ok(Some(70)));
    assert_eq!(
        check_spare_growth(100, u32::MAX, 1, false, MAX_ACCOUNT_DATA_LEN),
        Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    );
    assert_eq!(
        check_spare_growth(
            100,
            100,
            MAX_PERMITTED_DATA_INCREASE,
            false,
            100 + MAX_PERMITTED_DATA_INCREASE
        ),
        Ok(Some(100 + MAX_PERMITTED_DATA_INCREASE))
    );

    // Partial surplus (state < old_min) MUST consume Band-2 first
    // and cap new_funded_lamports to 0 when shrinking to/below watermark.
    assert_eq!(
        decide_trim_refund_capped(1_100, 700, 2_000, 1_000, 400, 1_000_000, 890_880),
        Ok(TrimRefundPlan::Transfer {
            amount: 400,
            state_lamports: 700,
            recipient_lamports: 1_000_400,
            new_funded_lamports: 0,
        })
    );

    // Band-1 only (shrinking strictly below watermark, funded=0).
    assert_eq!(
        decide_trim_refund_capped(1_000, 700, 1_000, 1_000, 0, 890_580, 890_880),
        Ok(TrimRefundPlan::Transfer {
            amount: 300,
            state_lamports: 700,
            recipient_lamports: 890_880,
            new_funded_lamports: 0,
        })
    );

    // Band-2 only (shrinking while still above watermark: wm=1000, old=2000, new=1500, funded=800).
    // Refund = 500, remaining funded = min(800 - 500, 1500 - 1000) = 300.
    // Second trim 1500 -> 1200 can only refund the remaining 300 (zero double-refund!).
    let first_trim =
        decide_trim_refund_capped(2_500, 1_500, 2_000, 1_000, 800, 1_000_000, 890_880).unwrap();
    assert_eq!(
        first_trim,
        TrimRefundPlan::Transfer {
            amount: 500,
            state_lamports: 2_000,
            recipient_lamports: 1_000_500,
            new_funded_lamports: 300,
        }
    );
    let second_trim =
        decide_trim_refund_capped(2_000, 1_200, 1_500, 1_000, 300, 1_000_500, 890_880).unwrap();
    assert_eq!(
        second_trim,
        TrimRefundPlan::Transfer {
            amount: 300,
            state_lamports: 1_700,
            recipient_lamports: 1_000_800,
            new_funded_lamports: 0,
        }
    );
    // Overflow on recipient_lamports + amount -> ArithmeticOverflow.
    assert_eq!(
        decide_trim_refund_capped(2_000, 1_000, 2_000, 2_000, 0, u64::MAX, 0),
        Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    );
}

#[test]
fn transform_shrink_same_prefix_and_error_paths() {
    // Prefix shrink (40 -> 24) + edit_gen wrap (u16::MAX -> 0) + zeroed spare.
    let mut buf = vec![0xDDu8; 64];
    buf[..16].fill(0);
    init_header(&mut buf, &DISC_A, 50, 40, false).unwrap();
    buf[14..16].copy_from_slice(&u16::MAX.to_le_bytes());
    buf[16..40].fill(0xBB);
    buf[40..50].copy_from_slice(b"0123456789");

    let plan =
        preflight_migrate_account(&buf, &DISC_A, 40, false, 40, &DISC_B, 24, false, 24).unwrap();
    assert_eq!(plan.new_used_len, 34);
    assert_eq!(plan.next_edit_gen, 0);
    let hdr_snap = buf[..16].to_vec();
    prepare_migrate_bytes(&mut buf, plan).unwrap();
    assert_eq!(&buf[..16], &hdr_snap[..]);
    assert!(buf[16..24].iter().all(|&b| b == 0));
    assert_eq!(&buf[24..34], b"0123456789");
    assert!(buf[34..].iter().all(|&b| b == 0));
    publish_migrated_header(&mut buf, &DISC_B, 24, false, 34, 0).unwrap();
    assert_eq!(parse_header(&buf, &DISC_B, 24, false).unwrap().edit_gen, 0);

    // Legacy with old_prefix_len == 0 (preserve entire legacy payload) + error paths.
    let mut leg = vec![0x42u8; 40];
    let lp = preflight_migrate_legacy(&leg, 0, 10, &DISC_A, 26, true, 16).unwrap();
    prepare_migrate_bytes(&mut leg, lp).unwrap();
    assert_eq!(&leg[16..26], &[0x42; 10]);
    assert!(leg[26..].iter().all(|&b| b == 0));

    // Error paths leave bytes 100% untouched.
    let snap = buf.clone();
    assert_eq!(
        preflight_migrate_account(
            &buf,
            &DISC_B,
            24,
            false,
            24,
            &TOMBSTONE_DISCRIMINATOR,
            24,
            false,
            24
        ),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        preflight_migrate_account(&buf, &DISC_B, 24, false, 24, &DISC_A, 60, false, 60),
        Err(Error::new(ErrorKind::Capacity, 70))
    );
    assert_eq!(
        publish_migrated_header(&mut buf, &UNINIT_DISCRIMINATOR, 24, false, 34, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
}

#[test]
fn struct_dir_capacity_offset_not_double_rebased_and_strided_error_paths() {
    // Verify Capacity error offset from replace_var_field / strided_push_in_struct is account-relative (NOT 2*fixed_base!).
    let fixed_base = 24u32;
    let mut buf = vec![0u8; 32]; // 8B var capacity
    let mut used = 28u32; // var_count=1, single field [0..4]
    buf[24..28].copy_from_slice(&0u32.to_le_bytes());

    let err = replace_var_field(&mut buf, &mut used, fixed_base, 1, 0, &[1u8; 10]).unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::Capacity, 34)); // fixed_base(24) + 10 = 34, NOT 58!
    assert_eq!(used, 28);

    let cap_err =
        strided_push_in_struct(&mut buf, &mut used, fixed_base, 1, 0, 8, &[7u8; 8]).unwrap_err();
    assert_eq!(cap_err, Error::new(ErrorKind::Capacity, 36)); // 24 + 4 + 8 = 36, NOT 60!
    assert_eq!(used, 28);

    // remove_sorted_wire_keys rejects duplicate/unsorted remove_keys with zero writes!
    let mut entries = [0u8; 16];
    1u32.encode_key_at(&mut entries, 0).unwrap();
    2u32.encode_key_at(&mut entries, 8).unwrap();
    let snap = entries;
    let mut dup_keys = [0u8; 8];
    1u32.encode_key_at(&mut dup_keys, 0).unwrap();
    1u32.encode_key_at(&mut dup_keys, 4).unwrap();
    assert_eq!(
        remove_sorted_wire_keys(&mut entries, 2, 4, 8, &dup_keys, 2),
        Err(Error::new(ErrorKind::DuplicateKey, 4))
    );
    assert_eq!(entries, snap);

    let mut desc_keys = [0u8; 8];
    2u32.encode_key_at(&mut desc_keys, 0).unwrap();
    1u32.encode_key_at(&mut desc_keys, 4).unwrap();
    assert_eq!(
        remove_sorted_wire_keys(&mut entries, 2, 4, 8, &desc_keys, 2),
        Err(Error::new(ErrorKind::UnsortedKeys, 4))
    );
    assert_eq!(entries, snap);

    // Empty count / empty remove_count / remove all.
    assert_eq!(
        remove_sorted_wire_keys(&mut entries, 2, 4, 8, &[], 0),
        Ok(0)
    );
    assert_eq!(
        remove_sorted_wire_keys(&mut [], 0, 4, 8, &dup_keys[..4], 1),
        Ok(0)
    );
    let mut all_keys = [0u8; 8];
    1u32.encode_key_at(&mut all_keys, 0).unwrap();
    2u32.encode_key_at(&mut all_keys, 4).unwrap();
    assert_eq!(
        remove_sorted_wire_keys(&mut entries, 2, 4, 8, &all_keys, 2),
        Ok(2)
    );

    // park_suffix / unpark_suffix empty suffix + overlap + invalid bounds.
    let mut s = [1u8, 2, 3, 4, 5, 6];
    assert_eq!(park_suffix(&mut s, 4, 4), Ok(6));
    assert_eq!(unpark_suffix(&mut s, 6, 4), Ok(()));
    assert_eq!(
        park_suffix(&mut s, 5, 4),
        Err(Error::new(ErrorKind::InvalidBoundary, 5))
    );
    assert_eq!(
        unpark_suffix(&mut s, 3, 4),
        Err(Error::new(ErrorKind::InvalidBoundary, 4))
    );
}
