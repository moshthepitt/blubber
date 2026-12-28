//! Host unit and compile tests for `blubber::pinocchio`.

#![cfg(feature = "pinocchio")]
#![forbid(unsafe_code)]

use blubber::guard;
use blubber::handles::VarRegion;
use blubber::pinocchio::{
    self, account, account_readonly, build_signer_seeds, check_create_space, check_creation_space,
    check_payer_post_balance, check_spare_growth, create, decide_trim_refund, edit_pair,
    finish_cpi_lock_bytes, CpiLockToken, Grow, Payer, RefundPolicy, StateAuth, TrimRefundPlan,
    MAX_ACCOUNT_DATA_LEN,
};
use blubber::pinocchio_sdk::{
    account::MAX_PERMITTED_DATA_INCREASE, address::MAX_SEEDS, error::ProgramError, AccountView,
    Address, ProgramResult,
};
use blubber::{
    __private, account_discriminator, Account, Error, ErrorKind, Fixed, FixedMut, Kind, Result,
    Schema, Str, StrMut, WireDescriptor,
};
use blubber_core::envelope;

#[cfg(not(target_os = "solana"))]
use blubber::AccountExport;

fn err_code(kind: ErrorKind) -> ProgramError {
    Error::new(kind, Error::NO_OFFSET).into()
}

// ============================================================================
// Minimal Manual v2::Account Fixtures (Zero Dependency on Derive or handles.rs)
// ============================================================================

struct CounterAccount;
impl __private::MacroSealed for CounterAccount {}
impl Schema for CounterAccount {
    const KIND: Kind = Kind::Fixed;
    const FIXED_SIZE: Option<u32> = Some(8);
    const MIN_SIZE: u32 = 8;
    const DEPTH: u8 = 1;
    const WIRE_DESCRIPTOR: &'static WireDescriptor = &WireDescriptor::Unsigned(8);
    type Init<'a> = u64;
    type Ref<'a> = u64;
    type Mut<'a> = FixedMut<'a, u64>;

    fn validate(bytes: &[u8]) -> Result<()> {
        <u64 as Schema>::validate(bytes)
    }
    fn measure(init: &u64) -> Result<u32> {
        <u64 as Schema>::measure(init)
    }
    fn encode(init: &u64, dst: &mut [u8]) -> Result<()> {
        <u64 as Schema>::encode(init, dst)
    }
    fn open_ref(bytes: &[u8], base: u32) -> Result<u64> {
        <u64 as Schema>::open_ref(bytes, base)
    }
}

impl Account for CounterAccount {
    const DISCRIMINATOR: [u8; 8] = account_discriminator("test.counter", 1, Self::WIRE_DESCRIPTOR);
    const NAMESPACE: &'static str = "test.counter";
    const SEMANTIC_EPOCH: u32 = 1;
    const FIXED_PREFIX_LEN: usize = 8;
    const MIN_ACCOUNT_LEN: u32 = envelope::HEADER_LEN + 8;
    #[cfg(not(target_os = "solana"))]
    const EXPORT: AccountExport = AccountExport {
        name: "CounterAccount",
        namespace: Self::NAMESPACE,
        semantic_epoch: Self::SEMANTIC_EPOCH,
        discriminator_override: None,
        discriminator: Self::DISCRIMINATOR,
        fixed_prefix_len: Self::FIXED_PREFIX_LEN as u32,
        min_account_len: Self::MIN_ACCOUNT_LEN,
        depth: Self::DEPTH,
        docs: &[],
        descriptor: Self::WIRE_DESCRIPTOR,
    };

    fn open_mut<'a>(bytes: &'a mut [u8], _used_len: &'a mut u32) -> Result<FixedMut<'a, u64>> {
        let start = envelope::HEADER_LEN as usize;
        let end = start + 8;
        let slice = bytes
            .get_mut(start..end)
            .ok_or_else(|| Error::new(ErrorKind::Truncated, envelope::HEADER_LEN))?;
        FixedMut::new(slice)
    }
}

struct NoteAccount;
impl __private::MacroSealed for NoteAccount {}
impl Schema for NoteAccount {
    const KIND: Kind = Kind::Variable;
    const FIXED_SIZE: Option<u32> = None;
    const MIN_SIZE: u32 = 0;
    const DEPTH: u8 = 1;
    const WIRE_DESCRIPTOR: &'static WireDescriptor = &WireDescriptor::Str;
    type Init<'a> = &'a str;
    type Ref<'a> = &'a str;
    type Mut<'a> = StrMut<'a>;

    fn validate(bytes: &[u8]) -> Result<()> {
        <Str as Schema>::validate(bytes)
    }
    fn measure(init: &&str) -> Result<u32> {
        <Str as Schema>::measure(init)
    }
    fn encode(init: &&str, dst: &mut [u8]) -> Result<()> {
        <Str as Schema>::encode(init, dst)
    }
    fn open_ref(bytes: &[u8], base: u32) -> Result<&str> {
        <Str as Schema>::open_ref(bytes, base)
    }
}

impl Account for NoteAccount {
    const DISCRIMINATOR: [u8; 8] = account_discriminator("test.note", 1, Self::WIRE_DESCRIPTOR);
    const NAMESPACE: &'static str = "test.note";
    const SEMANTIC_EPOCH: u32 = 1;
    const FIXED_PREFIX_LEN: usize = 0;
    const MIN_ACCOUNT_LEN: u32 = envelope::HEADER_LEN;
    #[cfg(not(target_os = "solana"))]
    const EXPORT: AccountExport = AccountExport {
        name: "NoteAccount",
        namespace: Self::NAMESPACE,
        semantic_epoch: Self::SEMANTIC_EPOCH,
        discriminator_override: None,
        discriminator: Self::DISCRIMINATOR,
        fixed_prefix_len: Self::FIXED_PREFIX_LEN as u32,
        min_account_len: Self::MIN_ACCOUNT_LEN,
        depth: Self::DEPTH,
        docs: &[],
        descriptor: Self::WIRE_DESCRIPTOR,
    };

    fn open_mut<'a>(bytes: &'a mut [u8], used_len: &'a mut u32) -> Result<StrMut<'a>> {
        let end = *used_len;
        Ok(StrMut::from_region(VarRegion::standalone(
            bytes,
            used_len,
            envelope::HEADER_LEN,
            end,
        )?))
    }
}

// ============================================================================
// 1. Entrypoint Macro Compile Verification (Both 1-arg and 2-arg Forms)
// ============================================================================

fn dummy_process_instruction(
    _program_id: &Address,
    _accounts: &mut [AccountView],
    _instruction_data: &[u8],
) -> ProgramResult {
    Ok(())
}

pinocchio::entrypoint!(dummy_process_instruction);
blubber::entrypoint!(dummy_process_instruction, 4);

// ============================================================================
// 2. Pure Decision Logic Unit Tests
// ============================================================================

#[test]
fn payer_post_balance_enforces_zero_or_rent_exempt() {
    let min_bal = 890_880u64;

    // Insufficient balance -> AccountNotRentExempt
    assert_eq!(
        check_payer_post_balance(999, 1_000, min_bal),
        Err(ProgramError::AccountNotRentExempt)
    );
    // Draining payer to exactly 0 lamports is legal on Solana
    assert_eq!(check_payer_post_balance(1_000, 1_000, min_bal), Ok(()));
    assert_eq!(check_payer_post_balance(0, 0, min_bal), Ok(()));
    // Leaving 1..min_bal lamports -> AccountNotRentExempt
    assert_eq!(
        check_payer_post_balance(1_001, 1_000, min_bal),
        Err(ProgramError::AccountNotRentExempt)
    );
    assert_eq!(
        check_payer_post_balance(1_000 + min_bal - 1, 1_000, min_bal),
        Err(ProgramError::AccountNotRentExempt)
    );
    assert_eq!(
        check_payer_post_balance(min_bal - 1, 0, min_bal),
        Err(ProgramError::AccountNotRentExempt)
    );
    // Leaving >= min_bal lamports -> Ok
    assert_eq!(
        check_payer_post_balance(1_000 + min_bal, 1_000, min_bal),
        Ok(())
    );
    assert_eq!(
        check_payer_post_balance(1_000 + min_bal + 1, 1_000, min_bal),
        Ok(())
    );
    assert_eq!(check_payer_post_balance(u64::MAX, 1, min_bal), Ok(()));
}

#[test]
fn decide_trim_refund_covers_always_and_if_rent_exempt_policies() {
    let state_min = 1_500_000u64;
    let recip_min = 890_880u64;

    // State below its own post-trim minimum fails under both policies.
    assert_eq!(
        decide_trim_refund(state_min - 1, state_min, recip_min, recip_min, true),
        Err(ProgramError::AccountNotRentExempt)
    );
    assert_eq!(
        decide_trim_refund(state_min - 1, state_min, recip_min, recip_min, false),
        Err(ProgramError::AccountNotRentExempt)
    );

    // Zero surplus never transfers under either policy.
    assert_eq!(
        decide_trim_refund(state_min, state_min, 0, recip_min, true),
        Ok(TrimRefundPlan::NoTransfer)
    );
    assert_eq!(
        decide_trim_refund(state_min, state_min, 0, recip_min, false),
        Ok(TrimRefundPlan::NoTransfer)
    );

    // 0-lamport recipient + dust surplus (< recip_min):
    // Always fails with AccountNotRentExempt, IfRentExempt succeeds with NoTransfer!
    let dust = 10_000u64;
    assert_eq!(
        decide_trim_refund(state_min + dust, state_min, 0, recip_min, true),
        Err(ProgramError::AccountNotRentExempt)
    );
    assert_eq!(
        decide_trim_refund(state_min + dust, state_min, 0, recip_min, false),
        Ok(TrimRefundPlan::NoTransfer)
    );
    // One lamport short of recip_min still skips under IfRentExempt and fails under Always.
    assert_eq!(
        decide_trim_refund(state_min + recip_min - 1, state_min, 0, recip_min, true),
        Err(ProgramError::AccountNotRentExempt)
    );
    assert_eq!(
        decide_trim_refund(state_min + recip_min - 1, state_min, 0, recip_min, false),
        Ok(TrimRefundPlan::NoTransfer)
    );

    // 0-lamport recipient + surplus == recip_min transfers cleanly under both policies.
    let expected = TrimRefundPlan::Transfer {
        state_lamports: state_min,
        recipient_lamports: recip_min,
    };
    assert_eq!(
        decide_trim_refund(state_min + recip_min, state_min, 0, recip_min, true),
        Ok(expected)
    );
    assert_eq!(
        decide_trim_refund(state_min + recip_min, state_min, 0, recip_min, false),
        Ok(expected)
    );

    // Already rent-exempt recipient receives even 1 lamport surplus.
    let expected_small = TrimRefundPlan::Transfer {
        state_lamports: state_min,
        recipient_lamports: recip_min + 1,
    };
    assert_eq!(
        decide_trim_refund(state_min + 1, state_min, recip_min, recip_min, true),
        Ok(expected_small)
    );
    assert_eq!(
        decide_trim_refund(state_min + 1, state_min, recip_min, recip_min, false),
        Ok(expected_small)
    );

    // Overflow on recipient_lamports + surplus fails under both policies.
    assert_eq!(
        decide_trim_refund(state_min + 1, state_min, u64::MAX, recip_min, true),
        Err(err_code(ErrorKind::ArithmeticOverflow))
    );
    assert_eq!(
        decide_trim_refund(state_min + 1, state_min, u64::MAX, recip_min, false),
        Err(err_code(ErrorKind::ArithmeticOverflow))
    );
}

#[test]
fn check_create_space_enforces_header_fixed_reserve_and_overflow() {
    // Fixed account: 16 B Envelope v2 + payload_len, reserve must be 0.
    assert_eq!(check_create_space(16, 0, true), Ok(32));
    assert_eq!(
        check_create_space(16, 1, true),
        Err(ProgramError::InvalidRealloc)
    );
    assert_eq!(
        check_create_space(0, 1, true),
        Err(ProgramError::InvalidRealloc)
    );

    // Variable account: 16 B Envelope v2 + payload_len + reserve.
    assert_eq!(check_create_space(0, 0, false), Ok(16));
    assert_eq!(check_create_space(16, 64, false), Ok(96));

    // Overflow checks.
    assert_eq!(
        check_create_space(u32::MAX - 15, 0, false),
        Err(err_code(ErrorKind::ArithmeticOverflow))
    );
    assert_eq!(
        check_create_space(16, u32::MAX, false),
        Err(err_code(ErrorKind::ArithmeticOverflow))
    );
}

#[test]
fn check_creation_space_enforces_capacity_before_cpi_window() {
    for size in [0usize, 16, MAX_PERMITTED_DATA_INCREASE] {
        assert_eq!(check_creation_space(size as u32), Ok(()));
    }
    for size in [MAX_PERMITTED_DATA_INCREASE + 1, MAX_ACCOUNT_DATA_LEN] {
        assert_eq!(
            check_creation_space(size as u32),
            Err(ProgramError::InvalidRealloc)
        );
    }
    for size in [MAX_ACCOUNT_DATA_LEN + 1, u32::MAX as usize] {
        assert_eq!(
            check_creation_space(size as u32),
            Err(err_code(ErrorKind::Capacity))
        );
    }
}

#[test]
fn check_spare_growth_enforces_spare_skip_fixed_cap_and_overflow() {
    // Sufficient spare bytes skip resize completely (even for fixed when bytes == 0).
    assert_eq!(check_spare_growth(120, 100, 0, true), Ok(None));
    assert_eq!(check_spare_growth(120, 100, 20, false), Ok(None));

    // Fixed account requesting extra bytes beyond spare fails with GrowthLimit -> InvalidRealloc.
    assert_eq!(
        check_spare_growth(100, 100, 1, true),
        Err(ProgramError::InvalidRealloc)
    );

    // Variable growth within single-CPI window succeeds.
    assert_eq!(check_spare_growth(120, 100, 32, false), Ok(Some(132)));
    assert_eq!(
        check_spare_growth(100, 100, MAX_PERMITTED_DATA_INCREASE as u32, false),
        Ok(Some(100 + MAX_PERMITTED_DATA_INCREASE))
    );

    // Exceeding single-CPI growth cap fails with GrowthLimit -> InvalidRealloc.
    assert_eq!(
        check_spare_growth(100, 100, (MAX_PERMITTED_DATA_INCREASE + 1) as u32, false),
        Err(ProgramError::InvalidRealloc)
    );

    // Exceeding 10 MiB MAX_ACCOUNT_DATA_LEN fails with Capacity BEFORE CPI window check.
    let near_cap = MAX_ACCOUNT_DATA_LEN - 100;
    assert_eq!(
        check_spare_growth(near_cap, near_cap as u32, 200, false),
        Err(err_code(ErrorKind::Capacity))
    );

    // Arithmetic overflow on used_len + bytes.
    assert_eq!(
        check_spare_growth(120, 100, u32::MAX, false),
        Err(err_code(ErrorKind::ArithmeticOverflow))
    );
}

#[test]
fn build_signer_seeds_enforces_exact_max_seeds_bounds() {
    for count in 0..=MAX_SEEDS {
        let slices = vec![&b"seed"[..]; count];
        let (seeds, len) = build_signer_seeds(&slices).expect("within MAX_SEEDS");
        assert_eq!(len, count);
        for seed in &seeds[..len] {
            assert_eq!(seed.as_ref(), b"seed");
        }
    }
    let over = vec![&b"seed"[..]; MAX_SEEDS + 1];
    assert_eq!(
        build_signer_seeds(&over).map(|(_, n)| n),
        Err(ProgramError::InvalidSeeds)
    );
}

#[test]
fn header_cpi_lock_and_tombstone_round_trip() {
    let mut buf = [0u8; 64];
    let used = CounterAccount::init(&mut buf, 42).expect("init counter");
    assert_eq!(used, CounterAccount::MIN_ACCOUNT_LEN);
    assert_eq!(CounterAccount::open(&buf), Ok(42));

    // Edit increments value and bumps edit_gen from 0 to 1.
    CounterAccount::edit(&mut buf, |mut c| {
        assert_eq!(c.get(), 42);
        c.set(99);
        Ok(())
    })
    .expect("edit counter");
    assert_eq!(CounterAccount::open(&buf), Ok(99));
    assert_eq!(u16::from_le_bytes([buf[14], buf[15]]), 1);

    // Set CPI lock -> reentrant open rejects with CpiLocked.
    envelope::set_cpi_lock(
        &mut buf,
        &CounterAccount::DISCRIMINATOR,
        CounterAccount::MIN_ACCOUNT_LEN,
        true,
    )
    .expect("set cpi lock");
    assert_eq!(
        CounterAccount::open(&buf),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );

    // Clear CPI lock -> open_verified succeeds.
    envelope::clear_cpi_lock(&mut buf, &CounterAccount::DISCRIMINATOR).expect("clear cpi lock");
    assert_eq!(CounterAccount::open_verified(&buf), Ok(99));

    // Tombstone -> permanently closed.
    envelope::write_tombstone(&mut buf).expect("tombstone");
    assert_eq!(
        CounterAccount::open(&buf),
        Err(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(
        CounterAccount::init(&mut buf, 1),
        Err(Error::new(ErrorKind::Closed, 0))
    );
}

#[test]
fn finish_cpi_lock_bytes_clears_on_cpi_error_and_relocks_on_tampering() {
    let mut buf = [0u8; 64];
    let used = NoteAccount::init(&mut buf, "hello").expect("init note");
    assert_eq!(used, envelope::HEADER_LEN + 5);

    // (a) Untampered bytes + failing CPI: clears FLAG_CPI_LOCK and returns the CPI error.
    envelope::set_cpi_lock(
        &mut buf,
        &NoteAccount::DISCRIMINATOR,
        NoteAccount::MIN_ACCOUNT_LEN,
        false,
    )
    .expect("set lock");
    const CPI_ERR: ProgramError = ProgramError::Custom(77);
    assert_eq!(
        finish_cpi_lock_bytes::<NoteAccount, ()>(&mut buf, Err(CPI_ERR)),
        Err(CPI_ERR)
    );
    assert_eq!(buf[13] & envelope::FLAG_CPI_LOCK, 0);
    assert_eq!(NoteAccount::open(&buf), Ok("hello"));

    // Untampered bytes + succeeding CPI: clears FLAG_CPI_LOCK and returns Ok(val).
    envelope::set_cpi_lock(
        &mut buf,
        &NoteAccount::DISCRIMINATOR,
        NoteAccount::MIN_ACCOUNT_LEN,
        false,
    )
    .expect("set lock");
    assert_eq!(
        finish_cpi_lock_bytes::<NoteAccount, u64>(&mut buf, Ok(42)),
        Ok(42)
    );
    assert_eq!(buf[13] & envelope::FLAG_CPI_LOCK, 0);
    assert_eq!(NoteAccount::open(&buf), Ok("hello"));

    // (b1) Tampered payload (invalid UTF-8) + Ok CPI: re-locks fail-closed and returns validation error.
    envelope::set_cpi_lock(
        &mut buf,
        &NoteAccount::DISCRIMINATOR,
        NoteAccount::MIN_ACCOUNT_LEN,
        false,
    )
    .expect("set lock");
    buf[envelope::HEADER_LEN as usize] = 0xFF;
    assert_eq!(
        finish_cpi_lock_bytes::<NoteAccount, u64>(&mut buf, Ok(99)),
        Err(err_code(ErrorKind::InvalidUtf8))
    );
    assert_ne!(buf[13] & envelope::FLAG_CPI_LOCK, 0);
    assert_eq!(
        NoteAccount::open(&buf),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );

    // (b2) Tampered payload + Err CPI: validation error overrides CPI error and keeps account locked.
    assert_eq!(
        finish_cpi_lock_bytes::<NoteAccount, ()>(&mut buf, Err(CPI_ERR)),
        Err(err_code(ErrorKind::InvalidUtf8))
    );
    assert_ne!(buf[13] & envelope::FLAG_CPI_LOCK, 0);
    assert_eq!(
        NoteAccount::open(&buf),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );

    // (b3) Tampered envelope used_len (< MIN_ACCOUNT_LEN): re-locks fail-closed and returns UsedLength.
    let mut bad_len = [0u8; 64];
    NoteAccount::init(&mut bad_len, "ok").expect("init");
    envelope::set_cpi_lock(
        &mut bad_len,
        &NoteAccount::DISCRIMINATOR,
        NoteAccount::MIN_ACCOUNT_LEN,
        false,
    )
    .expect("set lock");
    bad_len[8..12].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        finish_cpi_lock_bytes::<NoteAccount, ()>(&mut bad_len, Ok(())),
        Err(err_code(ErrorKind::UsedLength))
    );
    assert_ne!(bad_len[13] & envelope::FLAG_CPI_LOCK, 0);
    assert_eq!(
        NoteAccount::open(&bad_len),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );

    // (c) Unlocked buffer (missing FLAG_CPI_LOCK) fails clear_cpi_lock with InvalidFlags.
    let mut unlocked = [0u8; 64];
    NoteAccount::init(&mut unlocked, "ok").expect("init");
    assert_eq!(
        finish_cpi_lock_bytes::<NoteAccount, ()>(&mut unlocked, Ok(())),
        Err(err_code(ErrorKind::InvalidFlags))
    );
}

// ============================================================================
// 3. Typestate Builder, Constructors, `cpi_locked`, `edit_pair` Compile Tests
// ============================================================================

#[allow(dead_code, clippy::too_many_arguments)]
fn compile_check_create_and_builders(
    pid: &Address,
    state: &mut AccountView,
    other: &mut AccountView,
    readonly: &AccountView,
    payer_acc: &AccountView,
    sys: &AccountView,
    authority: &AccountView,
    recipient: &mut AccountView,
) -> ProgramResult {
    // Direct enum-variant construction (matching 0.6-PLAN.md §4.4)
    let payer_prepaid = Payer::Prepaid;
    let payer_signer = Payer::Signer {
        payer: payer_acc,
        system_program: sys,
    };
    let payer_pda = Payer::Pda {
        payer: payer_acc,
        system_program: sys,
        seeds: &[b"vault", &[255]],
    };
    let _ = (payer_prepaid, payer_pda, Grow::None, StateAuth::Signer);

    // Entry Point 1: create with all StateAuth variants
    create::<CounterAccount>(state, pid, payer_prepaid, 0, StateAuth::Signer, 7)?;
    create::<NoteAccount>(
        state,
        pid,
        payer_signer,
        64,
        StateAuth::CanonicalPda {
            seeds: &[b"note", authority.address().as_ref()],
        },
        "hello",
    )?;
    create::<NoteAccount>(
        state,
        pid,
        payer_pda,
        32,
        StateAuth::PdaWithBump {
            seeds_with_bump: &[b"note", &[254]],
        },
        "world",
    )?;

    // Read-only builder (all 3 validation modes)
    let ro = account_readonly::<CounterAccount>(readonly, pid);
    let v1: u64 = ro.read(Ok::<_, ProgramError>)?;
    let v2: u64 = ro.read_path_checked(Ok::<_, ProgramError>)?;
    let v3: u64 = ro.read_verified(Ok::<_, ProgramError>)?;
    let _ = (v1, v2, v3);

    // Typestate Unchecked -> Authorized -> Grown -> edit (native `?` ergonomics!)
    let signer = guard::require_signer(authority)?;
    let _ = signer;
    account::<NoteAccount>(state, pid)
        .authorize(|note| -> ProgramResult {
            if note.is_empty() {
                return Err(ProgramError::InvalidAccountData);
            }
            Ok(())
        })?
        .grow(Grow::Spare {
            bytes: 64,
            payer: payer_signer,
        })?
        .edit(|mut note| -> ProgramResult {
            let _cur = note.get()?;
            let _ = note.rb();
            Ok(())
        })?;

    // Authorized -> edit_verified directly (without grow)
    account::<CounterAccount>(state, pid)
        .authorize_pda(StateAuth::CanonicalPda {
            seeds: &[b"counter"],
        })?
        .edit_verified(|mut c| -> ProgramResult {
            let next = c
                .get()
                .checked_add(1)
                .ok_or(ProgramError::ArithmeticOverflow)?;
            c.set(next);
            Ok(())
        })?;

    // Unchecked -> skip_auth -> cpi_locked with witness token
    let cpi_out: u64 = account::<CounterAccount>(state, pid)
        .skip_auth()
        .cpi_locked(
            |view, _token: CpiLockToken| -> core::result::Result<u64, ProgramError> {
                Ok(view.lamports())
            },
        )?;
    let _ = cpi_out;

    // Trim with all 3 RefundPolicy variants
    let _u1: u32 = account::<NoteAccount>(state, pid)
        .skip_auth()
        .trim(RefundPolicy::Keep)?;
    let _u2: u32 = account::<NoteAccount>(state, pid)
        .skip_auth()
        .trim(RefundPolicy::Always(recipient))?;
    let _u3: u32 = account::<NoteAccount>(state, pid)
        .skip_auth()
        .trim(RefundPolicy::IfRentExempt(recipient))?;

    // Single-pass edit_and_trim / edit_verified_and_trim
    let _out1: u32 = account::<NoteAccount>(state, pid)
        .skip_auth()
        .edit_and_trim(
            RefundPolicy::Keep,
            |mut note| -> core::result::Result<u32, ProgramError> {
                note.set("trimmed")?;
                Ok(note.len()?)
            },
        )?;
    let _out2: u32 = account::<NoteAccount>(state, pid)
        .skip_auth()
        .edit_verified_and_trim(
            RefundPolicy::Always(recipient),
            |mut note| -> core::result::Result<u32, ProgramError> {
                note.set("verified")?;
                Ok(note.len()?)
            },
        )?;

    // Close with permanent tombstone
    account::<CounterAccount>(state, pid)
        .skip_auth()
        .close(recipient)?;

    // Dual-account edit_pair
    edit_pair::<CounterAccount, NoteAccount, _, _>(
        state,
        other,
        pid,
        |mut counter, note| -> ProgramResult {
            let len = note.get()?.len() as u64;
            counter.set(len);
            Ok(())
        },
    )?;

    // Mutable AccountOp also supports read/read_path_checked/read_verified
    let op = account::<CounterAccount>(state, pid);
    let _a: u64 = op.read(Ok::<_, ProgramError>)?;
    let _b: u64 = op.read_path_checked(Ok::<_, ProgramError>)?;
    let _c: u64 = op.read_verified(Ok::<_, ProgramError>)?;
    Ok(())
}

#[test]
fn typestate_builder_typechecks_and_defaults_are_well_formed() {
    let _ = compile_check_create_and_builders as fn(_, _, _, _, _, _, _, _) -> ProgramResult;
    assert_eq!(Payer::default(), Payer::Prepaid);
    assert_eq!(Grow::default(), Grow::None);
    assert_eq!(StateAuth::default(), StateAuth::Signer);
    assert!(matches!(RefundPolicy::default(), RefundPolicy::Keep));
    // Verify Fixed::SIZE matches CounterAccount::FIXED_SIZE
    assert_eq!(u64::SIZE, 8);
}
