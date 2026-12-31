//! Host unit tests for `blubber::guard` (`0.8.0` domain-agnostic guards + generic `IxCursor::take<T: Fixed>`).

#![cfg(feature = "pinocchio")]

use blubber::guard::{
    decode_ix, require_authority, require_canonical_pda, require_distinct, require_pda, IxCursor,
};
use blubber::pinocchio_sdk::error::ProgramError;
use blubber::{Address, Error, ErrorKind, FixedOption, WireAddress};

#[test]
fn ix_cursor_parses_all_fixed_types_and_finishes() {
    let addr = Address::new_from_array([0xAB; 32]);
    let waddr = WireAddress([0xCD; 32]);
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
    payload.extend_from_slice(&waddr.0);
    payload.push(1);
    payload.extend_from_slice(&42u32.to_le_bytes());
    payload.extend_from_slice(&[11, 22, 33]);
    payload.extend_from_slice(&[44, 55, 66, 77]);
    payload.extend_from_slice(&4u16.to_le_bytes());
    payload.extend_from_slice(b"hola");
    payload.extend_from_slice(&3u16.to_le_bytes());
    payload.extend_from_slice(&[0xDE, 0xAD, 0xBE]);

    let mut cur = IxCursor::new(&payload);
    assert!(!cur.is_empty());
    assert_eq!(cur.remaining().len(), payload.len());

    assert_eq!(cur.take::<u8>(), Ok(0x7F));
    assert_eq!(cur.take::<u16>(), Ok(0x1234));
    assert_eq!(cur.take::<u32>(), Ok(0x89AB_CDEF));
    assert_eq!(cur.take::<u64>(), Ok(0x0102_0304_0506_0708));
    assert_eq!(cur.take::<u128>(), Ok(wide));
    assert_eq!(cur.take::<i64>(), Ok(-987_654_321));
    assert_eq!(cur.take::<bool>(), Ok(false));
    assert_eq!(cur.take::<bool>(), Ok(true));
    assert_eq!(cur.take::<Address>(), Ok(addr));
    assert_eq!(cur.take::<WireAddress>(), Ok(waddr));
    assert_eq!(cur.take::<FixedOption<u32>>(), Ok(FixedOption::some(42)));
    assert_eq!(cur.take::<[u8; 3]>(), Ok([11, 22, 33]));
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
    assert_eq!(cur.take::<u8>(), Ok(42));
    assert_eq!(cur.remaining(), &[0xFF]);
    assert_eq!(cur.finish(), Err(ProgramError::InvalidInstructionData));
}

#[test]
fn ix_cursor_rejects_invalid_bool_and_non_canonical_float_without_advancing() {
    for bad in [2u8, 3, 128, 255] {
        let data = [bad, 99];
        let mut cur = IxCursor::new(&data);
        assert_eq!(
            cur.take::<bool>(),
            Err(ProgramError::InvalidInstructionData)
        );
        assert_eq!(cur.remaining(), &data);
    }
    let non_canon_nan = 0x7fc0_0001u32.to_le_bytes();
    let mut cur = IxCursor::new(&non_canon_nan);
    assert_eq!(cur.take::<f32>(), Err(ProgramError::InvalidInstructionData));
    assert_eq!(cur.remaining(), &non_canon_nan);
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
        IxCursor::new(&[]).take::<u8>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[1]).take::<u16>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 3]).take::<u32>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 7]).take::<u64>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 15]).take::<u128>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 7]).take::<i64>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[]).take::<bool>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 31]).take::<Address>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 4]).take::<[u8; 5]>(),
        Err(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        IxCursor::new(&[0; 2]).take_bytes(3),
        Err(ProgramError::InvalidInstructionData)
    );

    assert_eq!(
        IxCursor::new(&[1]).take_bytes_u16(),
        Err(ProgramError::InvalidInstructionData)
    );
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
fn require_authority_and_distinct_work_with_address_wire_address_and_arrays() {
    let expected = Address::new_from_array([7u8; 32]);
    let expected_wire = WireAddress([7u8; 32]);
    let same = Address::new_from_array([7u8; 32]);
    let other = Address::new_from_array([8u8; 32]);

    let expected_ref: &Address = &expected;
    assert_eq!(require_authority(expected, &same), Ok(()));
    assert_eq!(require_authority(expected_ref, &same), Ok(()));
    assert_eq!(require_authority(expected_wire.0, &same), Ok(()));
    assert_eq!(
        require_authority(expected, &other),
        Err(Error::new(ErrorKind::Unauthorized, Error::NO_OFFSET).into())
    );

    assert_eq!(require_distinct(&[]), Ok(()));
    assert_eq!(require_distinct(&[&expected]), Ok(()));
    assert_eq!(require_distinct(&[&expected, &other]), Ok(()));
    assert_eq!(
        require_distinct(&[&expected, &other, &same]),
        Err(Error::new(ErrorKind::DuplicateAccount, Error::NO_OFFSET).into())
    );
}

#[test]
fn pda_address_helpers_validate_canonical_and_bump() {
    let program_id = Address::new_from_array([0x11; 32]);
    let seeds: &[&[u8]] = &[b"vault", &[1, 2, 3, 4]];
    let (pda, canonical_bump) = Address::find_program_address(seeds, &program_id);
    let wrong_addr = Address::new_from_array([0x22; 32]);

    assert_eq!(
        require_canonical_pda(&pda, &program_id, seeds),
        Ok(canonical_bump)
    );
    assert_eq!(
        require_canonical_pda(&wrong_addr, &program_id, seeds),
        Err(ProgramError::InvalidSeeds)
    );

    assert_eq!(
        require_pda(&pda, &program_id, seeds, canonical_bump),
        Ok(())
    );
    assert_eq!(
        require_pda(&wrong_addr, &program_id, seeds, canonical_bump),
        Err(ProgramError::InvalidSeeds)
    );
    assert_eq!(
        require_pda(&pda, &program_id, seeds, canonical_bump.wrapping_sub(1)),
        Err(ProgramError::InvalidSeeds)
    );

    let too_many = [&b"s"[..]; 16];
    assert_eq!(
        require_pda(&pda, &program_id, &too_many, 255),
        Err(ProgramError::InvalidSeeds)
    );
    assert_eq!(
        require_canonical_pda(&pda, &program_id, &too_many),
        Err(ProgramError::InvalidSeeds)
    );
    let oversized = [[0x55u8; 33].as_slice()];
    assert_eq!(
        require_pda(&pda, &program_id, &oversized, 255),
        Err(ProgramError::InvalidSeeds)
    );
    assert_eq!(
        require_canonical_pda(&pda, &program_id, &oversized),
        Err(ProgramError::InvalidSeeds)
    );
}

#[cfg(all(feature = "derive", feature = "alloc"))]
#[test]
fn decode_ix_validates_typed_enum_and_maps_all_faults_to_invalid_instruction_data() {
    use blubber::prelude::*;

    #[blubber::record]
    #[repr(u8)]
    enum DemoIx {
        Close = 0,
        Deposit(u64) = 1,
        Update {
            flag: bool,
            memo: Str,
            payload: List<u8>,
        } = 2,
    }

    let b0 = DemoIx::encode_vec(&DemoIxInit::Close).unwrap();
    assert!(matches!(decode_ix::<DemoIx>(&b0), Ok(DemoIxRef::Close)));

    let b1 = DemoIx::encode_vec(&DemoIxInit::Deposit(99)).unwrap();
    assert!(matches!(
        decode_ix::<DemoIx>(&b1),
        Ok(DemoIxRef::Deposit(99))
    ));

    let b2 = DemoIx::encode_vec(&DemoIxInit::Update {
        flag: true,
        memo: "ok",
        payload: &[1, 2, 3],
    })
    .unwrap();
    match decode_ix::<DemoIx>(&b2).unwrap() {
        DemoIxRef::Update {
            flag,
            memo,
            payload,
        } => {
            assert!(flag);
            assert_eq!(memo, "ok");
            assert_eq!(payload.as_slice().unwrap(), &[1, 2, 3]);
        }
        _ => panic!("wrong variant"),
    }

    // Empty, bad tag, trailing byte on unit, invalid bool, invalid UTF-8, truncated list -> InvalidInstructionData
    assert_eq!(
        decode_ix::<DemoIx>(&[]).err(),
        Some(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        decode_ix::<DemoIx>(&[99]).err(),
        Some(ProgramError::InvalidInstructionData)
    );
    assert_eq!(
        decode_ix::<DemoIx>(&[0, 0]).err(),
        Some(ProgramError::InvalidInstructionData)
    );
    let mut bad_bool = b2.clone();
    bad_bool[1] = 2;
    assert_eq!(
        decode_ix::<DemoIx>(&bad_bool).err(),
        Some(ProgramError::InvalidInstructionData)
    );
    let mut bad_utf8 = b2.clone();
    bad_utf8[6] = 0xFF;
    assert_eq!(
        decode_ix::<DemoIx>(&bad_utf8).err(),
        Some(ProgramError::InvalidInstructionData)
    );
    let mut trunc = b2.clone();
    trunc.pop();
    assert_eq!(
        decode_ix::<DemoIx>(&trunc).err(),
        Some(ProgramError::InvalidInstructionData)
    );
}
