//! Host unit and compile tests for `blubber::pinocchio` (`Handle<'a, A>` API).

#![cfg(feature = "pinocchio")]
#![forbid(unsafe_code)]

use blubber::guard;
use blubber::handles::VarRegion;
use blubber::identity::WireDescriptor;
use blubber::pinocchio::{
    self, cpi_locked, create, open, read, verify, Handle, Payer, MAX_ACCOUNT_DATA_LEN,
};
use blubber::pinocchio_sdk::{AccountView, Address, ProgramResult};
use blubber::{
    __private, account_discriminator, Account, CpiLock, Error, ErrorKind, Fixed, FixedMut, Kind,
    Result, Schema, Str, StrMut, Var,
};
use blubber_core::envelope;

#[cfg(not(target_os = "solana"))]
use blubber::AccountExport;

// ============================================================================
// Minimal Manual Account Fixtures (Zero Dependency on Derive)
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
    type Prefix = u64;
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

    fn open_mut<'a>(
        bytes: &'a mut [u8],
        _used_len: &'a mut u32,
        _seal: __private::Seal,
    ) -> Result<FixedMut<'a, u64>> {
        let start = envelope::HEADER_LEN as usize;
        let end = start + 8;
        let slice = bytes
            .get_mut(start..end)
            .ok_or_else(|| Error::new(ErrorKind::Truncated, envelope::HEADER_LEN))?;
        FixedMut::new(slice)
    }

    fn read_prefix(fixed_bytes: &[u8]) -> Result<u64> {
        u64::decode(fixed_bytes)
    }

    fn write_prefix(prefix: &u64, dst: &mut [u8]) -> Result<()> {
        <u64 as Schema>::encode(prefix, dst)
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
    type Prefix = Var;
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

    fn open_mut<'a>(
        bytes: &'a mut [u8],
        used_len: &'a mut u32,
        _seal: __private::Seal,
    ) -> Result<StrMut<'a>> {
        let end = *used_len;
        Ok(StrMut::from_region(VarRegion::standalone(
            bytes,
            used_len,
            envelope::HEADER_LEN,
            end,
        )?))
    }

    fn read_prefix(_fixed_bytes: &[u8]) -> Result<Var> {
        Ok(Var)
    }

    fn write_prefix(_prefix: &Var, _dst: &mut [u8]) -> Result<()> {
        Ok(())
    }
}

// ============================================================================
// 1. Entrypoint Macro & Size Assertions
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

#[test]
fn handle_and_cpi_lock_sizes_meet_budgets() {
    assert!(core::mem::size_of::<Handle<'_, CounterAccount>>() <= 40);
    assert!(core::mem::size_of::<Handle<'_, NoteAccount>>() <= 40);
    assert!(core::mem::size_of::<CpiLock<CounterAccount>>() <= 12);
    assert_eq!(core::mem::size_of::<Var>(), 0);
    assert_eq!(MAX_ACCOUNT_DATA_LEN, 10_485_760);
}

// ============================================================================
// 2. Account Lifecycle, Fail-Closed CpiLock & Close Tombstone Tests
// ============================================================================

#[test]
fn header_cpi_lock_fail_closed_and_close_tombstone_round_trip() {
    let mut buf = [0u8; 64];
    let used = CounterAccount::init(&mut buf, 42).expect("init counter");
    assert_eq!(used, CounterAccount::MIN_ACCOUNT_LEN);
    assert_eq!(CounterAccount::open(&buf), Ok(42));
    assert_eq!(CounterAccount::verify(&buf), Ok(()));

    // Edit increments value and bumps edit_gen from 0 to 1.
    CounterAccount::edit(&mut buf, |mut c| {
        assert_eq!(c.get(), 42);
        c.set(99);
        Ok(())
    })
    .expect("edit counter");
    assert_eq!(CounterAccount::open(&buf), Ok(99));
    assert_eq!(CounterAccount::header(&buf).unwrap().edit_gen, 1);

    // Arm CPI lock -> reentrant open rejects with CpiLocked.
    let lock = CounterAccount::lock_for_cpi(&mut buf).expect("lock");
    assert_eq!(lock.expected_used(), CounterAccount::MIN_ACCOUNT_LEN);
    assert_eq!(lock.expected_gen(), 1);
    let dbg = format!("{lock:?}");
    assert!(dbg.contains("CpiLock") && dbg.contains("expected_gen: 1"));
    assert_eq!(
        CounterAccount::open(&buf),
        Err(Error::new(ErrorKind::CpiLocked, 13))
    );

    // Tampered edit_gen fails closed (ZERO writes: FLAG_CPI_LOCK stays set!).
    let mut tampered = buf;
    tampered[14..16].copy_from_slice(&2u16.to_le_bytes());
    let tam_lock = CounterAccount::lock_for_cpi(&mut buf);
    assert_eq!(tam_lock.unwrap_err(), Error::new(ErrorKind::CpiLocked, 13));
    assert_eq!(
        lock.unlock(&mut tampered),
        Err(Error::new(ErrorKind::InvalidFlags, 14))
    );
    assert_ne!(tampered[13] & envelope::FLAG_CPI_LOCK, 0);

    // Untampered unlock succeeds cleanly.
    let relocked = {
        let clean = buf;
        // Re-create a fresh lock on an unlocked copy to test happy unlock + close.
        let mut fresh = [0u8; 64];
        CounterAccount::init(&mut fresh, 99).unwrap();
        let l = CounterAccount::lock_for_cpi(&mut fresh).unwrap();
        assert_eq!(l.expected_gen(), 0);
        l.unlock(&mut fresh).expect("clean unlock");
        assert_eq!(fresh[13] & envelope::FLAG_CPI_LOCK, 0);
        assert_eq!(CounterAccount::open(&fresh), Ok(99));
        // Close writes [0xFF; 8] tombstone + FLAG_CLOSED + zero-fills payload.
        CounterAccount::close(&mut fresh).expect("close");
        assert_eq!(&fresh[..8], &[0xFF; 8]);
        assert_eq!(fresh[13], envelope::FLAG_CLOSED);
        assert!(fresh[16..].iter().all(|&b| b == 0));
        assert_eq!(
            CounterAccount::open(&fresh),
            Err(Error::new(ErrorKind::Closed, 0))
        );
        assert_eq!(
            CounterAccount::init(&mut fresh, 1),
            Err(Error::new(ErrorKind::Closed, 0))
        );
        clean[0]
    };
    let _ = relocked;
}

// ============================================================================
// 3. Handle<'a, A> & 1..=4 Heterogeneous cpi_locked Compile Check
// ============================================================================

#[allow(dead_code, clippy::too_many_arguments)]
fn compile_check_handle_api(
    pid: &Address,
    s1: &mut AccountView,
    s2: &mut AccountView,
    s3: &mut AccountView,
    s4: &mut AccountView,
    readonly: &AccountView,
    payer_acc: &AccountView,
    sys: &AccountView,
    authority: &AccountView,
    recipient: &mut AccountView,
) -> ProgramResult {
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

    // create (signer & canonical PDA)
    let mut h1 = create::<CounterAccount>(s1, pid, payer_prepaid, 0, None, 7)?;
    let mut h2 = create::<NoteAccount>(
        s2,
        pid,
        payer_signer,
        64,
        Some(&[b"note", authority.address().as_ref()]),
        "hello",
    )?;
    let mut h3 = create::<NoteAccount>(s3, pid, payer_pda, 32, Some(&[b"n3"]), "w3")?;
    let mut h4 = open::<CounterAccount>(s4, pid, |_| Ok(()))?;

    // Free read & verify
    let _v: u64 = read::<CounterAccount, _>(readonly, pid, Ok)?;
    verify::<CounterAccount>(readonly, pid)?;

    // Handle accessors, read, verify, edit, edit_grow, edit_bytes, edit_grow_bytes, reserve, trim
    let _ = (h1.address(), h1.used_len()?, h1.spare_len()?, h1.edit_gen());
    let _ = guard::require_signer(authority)?;
    let _ = h1.read(Ok)?;
    h1.verify()?;
    h1.edit(|mut c| {
        c.set(c.get() + 1);
        Ok(())
    })?;
    h2.reserve(64, payer_signer)?;
    h2.edit_grow(payer_signer, |mut n| {
        n.set("grown")?;
        Ok(())
    })?;
    h2.edit_bytes(|_buf, _used| Ok(()))?;
    h2.edit_grow_bytes(payer_prepaid, |_buf, _used| Ok(()))?;
    let _no_refund: u64 = h2.trim(None)?;
    let _refunded: u64 = h2.trim(Some(recipient))?;

    // Heterogeneous 1..=4 handle cpi_locked
    let _ = cpi_locked(&mut h1, |[v1]| Ok(v1.lamports()))?;
    let _ = cpi_locked((&mut h1, &mut h2), |[v1, v2]| {
        Ok(v1.lamports() + v2.lamports())
    })?;
    let _ = cpi_locked((&mut h1, &mut h2, &mut h3), |[v1, v2, v3]| {
        Ok(v1.lamports() + v2.lamports() + v3.lamports())
    })?;
    let _ = cpi_locked((&mut h1, &mut h2, &mut h3, &mut h4), |[a, b, c, d]| {
        Ok(a.lamports() + b.lamports() + c.lamports() + d.lamports())
    })?;

    // Nested multi-account atomic edit
    h1.edit(|c| {
        h2.edit(|n| {
            let _ = (c.get(), n.len()?);
            Ok(())
        })
    })?;

    // Terminal methods: migrate, close, tombstone
    let h1 = h1.migrate::<CounterAccount>(payer_prepaid, |p| Ok(p + 1))?;
    h1.close(recipient)?;
    let _refunded: u64 = h2.tombstone(recipient)?;
    Ok(())
}

#[test]
fn handle_api_typechecks_and_defaults_are_well_formed() {
    let _ = compile_check_handle_api as fn(_, _, _, _, _, _, _, _, _, _) -> ProgramResult;
    assert_eq!(Payer::default(), Payer::Prepaid);
    assert_eq!(u64::SIZE, 8);
}
