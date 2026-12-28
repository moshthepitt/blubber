//! Host unit tests for `blubber::guard`.

#![cfg(feature = "pinocchio")]

use blubber::guard::{
    parse_spl_token_account_bytes, require_authority, require_canonical_pda_address,
    require_pda_address_with_bump, IxCursor, SPL_TOKEN_ACCOUNT_LEN,
};
use blubber::pinocchio_sdk::error::ProgramError;
use blubber::{Address, Error, ErrorKind};

fn make_token_account(mint: Address, owner: Address, amount: u64, state: u8) -> [u8; 165] {
    let mut buf = [0u8; SPL_TOKEN_ACCOUNT_LEN];
    buf[0..32].copy_from_slice(mint.as_ref());
    buf[32..64].copy_from_slice(owner.as_ref());
    buf[64..72].copy_from_slice(&amount.to_le_bytes());
    buf[108] = state;
    buf
}

#[test]
fn ix_cursor_parses_all_primitives_and_finishes() {
    let addr = Address::new_from_array([0xAB; 32]);
    let wide = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128;

    let mut payload = Vec::new();
    payload.push(0x7F);
    payload.extend_from_slice(&0x1234u16.to_le_bytes());
    payload.extend_from_slice(&0x89AB_CDEFu32.to_le_bytes());
    payload.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    payload.extend_from_slice(&wide.to_le_bytes());
    payload.extend_from_slice(&(-987_654_321i64).to_le_bytes());
    payload.push(0);
    payload.push(1);
    payload.extend_from_slice(addr.as_ref());
    payload.extend_from_slice(&[11, 22, 33]);
    payload.extend_from_slice(&[44, 55, 66, 77]);
    payload.extend_from_slice(&4u16.to_le_bytes());
    payload.extend_from_slice(b"hola");
    payload.extend_from_slice(&3u16.to_le_bytes());
    payload.extend_from_slice(&[0xDE, 0xAD, 0xBE]);

    let mut cur = IxCursor::new(&payload);
    assert!(!cur.is_empty());
    assert_eq!(cur.remaining().len(), payload.len());

    assert_eq!(cur.take_u8(), Ok(0x7F));
    assert_eq!(cur.take_u16(), Ok(0x1234));
    assert_eq!(cur.take_u32(), Ok(0x89AB_CDEF));
    assert_eq!(cur.take_u64(), Ok(0x0102_0304_0506_0708));
    assert_eq!(cur.take_u128(), Ok(wide));
    assert_eq!(cur.take_i64(), Ok(-987_654_321));
    assert_eq!(cur.take_bool(), Ok(false));
    assert_eq!(cur.take_bool(), Ok(true));
    assert_eq!(cur.take_address(), Ok(addr));
    assert_eq!(cur.take_array::<3>(), Ok([11, 22, 33]));
    assert_eq!(cur.take_bytes(4), Ok(&[44, 55, 66, 77][..]));
    assert_eq!(cur.take_str_u16(), Ok("hola"));
    assert_eq!(cur.take_bytes_u16(), Ok(&[0xDE, 0xAD, 0xBE][..]));
    assert!(cur.is_empty());
    assert_eq!(cur.remaining(), &[]);
    assert_eq!(cur.finish(), Ok(()));
}

#[test]
fn ix_cursor_empty_slices_and_zero_length_fields() {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0u16.to_le_bytes());
    payload.extend_from_slice(&0u16.to_le_bytes());

    let mut cur = IxCursor::new(&payload);
    assert_eq!(cur.take_array::<0>(), Ok([]));
    assert_eq!(cur.take_bytes(0), Ok(&[][..]));
    assert_eq!(cur.take_str_u16(), Ok(""));
    assert_eq!(cur.take_bytes_u16(), Ok(&[][..]));
    assert_eq!(cur.finish(), Ok(()));

    assert_eq!(IxCursor::new(&[]).finish(), Ok(()));
}

#[test]
fn ix_cursor_rejects_trailing_garbage() {
    let data = [42u8, 0xFF];
    let mut cur = IxCursor::new(&data);
    assert_eq!(cur.take_u8(), Ok(42));
    assert_eq!(cur.remaining(), &[0xFF]);
    assert_eq!(cur.finish(), Err(ProgramError::InvalidInstructionData));
}

#[test]
fn ix_cursor_rejects_invalid_bool_without_advancing() {
    for bad in [2u8, 3, 128, 255] {
        let data = [bad, 99];
        let mut cur = IxCursor::new(&data);
        assert_eq!(cur.take_bool(), Err(ProgramError::InvalidInstructionData));
        assert_eq!(cur.remaining(), &data);
    }
}

#[test]
fn ix_cursor_rejects_invalid_utf8_without_advancing() {
    let data = [2, 0, 0xFF, 0xFE, 0x01];
    let mut cur = IxCursor::new(&data);
    assert_eq!(
        cur.take_str_u16(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(cur.remaining(), &data);
}

#[test]
fn ix_cursor_rejects_truncated_inputs() {
    assert_eq!(
        IxCursor::new(&[]).take_u8(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[1]).take_u16(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 3]).take_u32(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 7]).take_u64(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 15]).take_u128(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 7]).take_i64(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[]).take_bool(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 31]).take_address(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 4]).take_array::<5>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 2]).take_bytes(3),
        Err(ProgramError::InvalidInstructionData)
    );

    // Truncated u16 length prefix.
    assert_eq!(
        IxCursor::new(&[1]).take_bytes_u16(),
        Err(ProgramError::InvalidInstructionData)
    );
    // Declared length exceeds remaining bytes (must not advance cursor).
    let truncated_bytes = [5, 0, 1, 2, 3];
    let mut cur = IxCursor::new(&truncated_bytes);
    assert_eq!(
        cur.take_bytes_u16(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(cur.remaining(), &truncated_bytes);

    let mut cur_str = IxCursor::new(&truncated_bytes);
    assert_eq!(
        cur_str.take_str_u16(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(cur_str.remaining(), &truncated_bytes);
}

#[test]
fn require_authority_checks_exact_match() {
    let expected = Address::new_from_array([7u8; 32]);
    let same = Address::new_from_array([7u8; 32]);
    let other = Address::new_from_array([8u8; 32]);

    assert_eq!(require_authority(expected, &same), Ok(()));
    assert_eq!(
        require_authority(expected, &other),
        Err(Error::new(ErrorKind::Unauthorized, Error::NO_OFFSET).into())
    );
}

#[test]
fn pda_address_helpers_validate_canonical_and_bump() {
    let program_id = Address::new_from_array([0x11; 32]);
    let seeds: &[&[u8]] = &[b"vault", &[1, 2, 3, 4]];
    let (pda, canonical_bump) = Address::find_program_address(seeds, &program_id);
    let wrong_addr = Address::new_from_array([0x22; 32]);

    assert_eq!(
        require_canonical_pda_address(&pda, &program_id, seeds),
        Ok(canonical_bump)
    );
    assert_eq!(
        require_canonical_pda_address(&wrong_addr, &program_id, seeds),
        Err(ProgramError::InvalidSeeds)
    );

    assert_eq!(
        require_pda_address_with_bump(&pda, &program_id, seeds, canonical_bump),
        Ok(())
    );
    assert_eq!(
        require_pda_address_with_bump(&wrong_addr, &program_id, seeds, canonical_bump),
        Err(ProgramError::InvalidSeeds)
    );
    assert_eq!(
        require_pda_address_with_bump(&pda, &program_id, seeds, canonical_bump.wrapping_sub(1)),
        Err(ProgramError::InvalidSeeds)
    );

    // Too many seeds (16 seeds + bump exceeds MAX_SEEDS=16) and oversized seed (>32 bytes)
    // must return InvalidSeeds without panicking.
    let too_many = [&b"s"[..]; 16];
    assert_eq!(
        require_pda_address_with_bump(&pda, &program_id, &too_many, 255),
        Err(ProgramError::InvalidSeeds)
    );
    assert_eq!(
        require_canonical_pda_address(&pda, &program_id, &too_many),
        Err(ProgramError::InvalidSeeds)
    );
    let oversized = [[0x55u8; 33].as_slice()];
    assert_eq!(
        require_pda_address_with_bump(&pda, &program_id, &oversized, 255),
        Err(ProgramError::InvalidSeeds)
    );
    assert_eq!(
        require_canonical_pda_address(&pda, &program_id, &oversized),
        Err(ProgramError::InvalidSeeds)
    );
}

#[test]
fn parse_spl_token_account_bytes_validates_layout_state_mint_and_owner() {
    let mint = Address::new_from_array([0x10; 32]);
    let other_mint = Address::new_from_array([0x11; 32]);
    let owner = Address::new_from_array([0x20; 32]);
    let other_owner = Address::new_from_array([0x21; 32]);

    for amount in [0u64, 1_000_000, u64::MAX] {
        let data = make_token_account(mint, owner, amount, 1);
        assert_eq!(
            parse_spl_token_account_bytes(&data, &mint, Some(&owner)),
            Ok(amount)
        );
        assert_eq!(
            parse_spl_token_account_bytes(&data, &mint, None),
            Ok(amount)
        );
    }

    // Wrong owner rejected when expected_owner is Some, allowed when None.
    let data = make_token_account(mint, owner, 500, 1);
    assert_eq!(
        parse_spl_token_account_bytes(&data, &mint, Some(&other_owner)),
        Err(Error::new(ErrorKind::Unauthorized, Error::NO_OFFSET).into())
    );
    assert_eq!(parse_spl_token_account_bytes(&data, &mint, None), Ok(500));

    // Wrong mint rejected.
    assert_eq!(
        parse_spl_token_account_bytes(&data, &other_mint, Some(&owner)),
        Err(ProgramError::InvalidAccountData)
    );

    // Non-initialized states rejected (0 = Uninitialized, 2 = Frozen, 3 / 255 = invalid).
    for bad_state in [0u8, 2, 3, 255] {
        let bad = make_token_account(mint, owner, 500, bad_state);
        assert_eq!(
            parse_spl_token_account_bytes(&bad, &mint, Some(&owner)),
            Err(ProgramError::InvalidAccountData)
        );
    }

    // Wrong lengths rejected (empty, mint-sized 82, 164, 166).
    for bad_len in [0usize, 82, 164, 166] {
        let mut bad = vec![0u8; bad_len];
        if bad.len() > 108 {
            bad[0..32].copy_from_slice(mint.as_ref());
            bad[32..64].copy_from_slice(owner.as_ref());
            bad[108] = 1;
        }
        assert_eq!(
            parse_spl_token_account_bytes(&bad, &mint, Some(&owner)),
            Err(ProgramError::InvalidAccountData)
        );
    }
}

#[test]
fn parse_spl_token_account_bytes_supports_token_2022_extensions() {
    let mint = Address::new_from_array([0x30; 32]);
    let other_mint = Address::new_from_array([0x31; 32]);
    let owner = Address::new_from_array([0x40; 32]);
    let other_owner = Address::new_from_array([0x41; 32]);
    let base = make_token_account(mint, owner, 42_000, 1);

    // Token-2022 accounts with extensions have len > 165 and AccountType::Account (2) at byte 165.
    for extra in [1usize, 15, 64] {
        let mut ext = Vec::with_capacity(SPL_TOKEN_ACCOUNT_LEN + extra);
        ext.extend_from_slice(&base);
        ext.push(2); // AccountType::Account
        ext.resize(SPL_TOKEN_ACCOUNT_LEN + extra, 0xAA);

        assert_eq!(
            parse_spl_token_account_bytes(&ext, &mint, Some(&owner)),
            Ok(42_000)
        );
        assert_eq!(parse_spl_token_account_bytes(&ext, &mint, None), Ok(42_000));
        assert_eq!(
            parse_spl_token_account_bytes(&ext, &mint, Some(&other_owner)),
            Err(Error::new(ErrorKind::Unauthorized, Error::NO_OFFSET).into())
        );
        assert_eq!(
            parse_spl_token_account_bytes(&ext, &other_mint, Some(&owner)),
            Err(ProgramError::InvalidAccountData)
        );
    }

    // Reject extended layouts whose byte 165 is not AccountType::Account (0=Uninit, 1=Mint, 3/255).
    for bad_type in [0u8, 1, 3, 255] {
        let mut ext = Vec::with_capacity(SPL_TOKEN_ACCOUNT_LEN + 8);
        ext.extend_from_slice(&base);
        ext.push(bad_type);
        ext.resize(SPL_TOKEN_ACCOUNT_LEN + 8, 0);
        assert_eq!(
            parse_spl_token_account_bytes(&ext, &mint, Some(&owner)),
            Err(ProgramError::InvalidAccountData)
        );
    }
}
