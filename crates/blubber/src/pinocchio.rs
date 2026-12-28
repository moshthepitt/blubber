//! Pinocchio 0.12 adapter for Blubber accounts.
//!
//! - Compile-time authorize-before-grow builder ([`account`]: `Unchecked -> Authorized -> Grown`)
//! - Atomic [`create`] with out-of-line `StateAuth::CanonicalPda` bump derivation
//! - Dual-account [`edit_pair`] with built-in distinctness check
//! - Reentrancy-safe [`AccountOp::cpi_locked`] using Blubber binary format `FLAG_CPI_LOCK`
//! - Safe [`RefundPolicy`] trimming and permanent `[0xFF; 8]` tombstone closing
//! - Zero-heap `#![no_std]` [`entrypoint!`] macro for Pinocchio 0.12

use core::marker::PhantomData;

use ::pinocchio::account::MAX_PERMITTED_DATA_INCREASE;
use ::pinocchio::address::{address_eq, MAX_SEEDS};
use ::pinocchio::cpi::{Seed, Signer};
use ::pinocchio::sysvars::{rent::Rent, Sysvar};
use ::pinocchio::{error::ProgramError as Pe, AccountView as View, Address, Resize as _};
use blubber_core::envelope::{self, HEADER_LEN as HDR_LEN};
use blubber_core::{Error, ErrorKind as Ek};
use pinocchio_system::instructions::{
    CreateAccount, CreateAccountAllowPrefund, Funding as SysFunding, Transfer,
};

use crate::guard;
use crate::schema::{Account, Kind};

type Res<T = ()> = Result<T, Pe>;
type PdaSigner<'a> = (&'a [&'a [u8]], Option<&'a [u8; 1]>);
type PayerParts<'a> = (&'a View, &'a View, Option<&'a [&'a [u8]]>);
type SeedBuf<'a> = ([Seed<'a>; MAX_SEEDS], usize);

/// Maximum Solana account data length in bytes (10 MiB).
pub const MAX_ACCOUNT_DATA_LEN: usize = 10_485_760;

#[cold]
#[inline(never)]
fn err(k: Ek) -> Pe {
    Error::new(k, Error::NO_OFFSET).into()
}

#[inline(always)]
fn ensure(cond: bool, k: Ek) -> Res {
    if cond {
        Ok(())
    } else {
        Err(err(k))
    }
}

#[inline(always)]
fn ok_or<T>(v: Option<T>, k: Ek) -> Res<T> {
    match v {
        Some(x) => Ok(x),
        None => Err(err(k)),
    }
}

const fn is_fixed<A: Account>() -> bool {
    A::FIXED_SIZE.is_some() || matches!(A::KIND, Kind::Fixed)
}

/// Rent-funding party for account creation or capacity growth.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Payer<'a> {
    /// The state account already holds sufficient lamports to cover rent.
    #[default]
    Prepaid,
    /// A writable System-owned signer funds any net rent deficit.
    Signer {
        /// Writable signer owned by the System Program with empty data.
        payer: &'a View,
        /// The executable System Program account.
        system_program: &'a View,
    },
    /// A System-owned PDA funds any net rent deficit via `invoke_signed`.
    Pda {
        /// Writable System-owned PDA with empty data.
        payer: &'a View,
        /// The executable System Program account.
        system_program: &'a View,
        /// Complete PDA signer seeds including bump.
        seeds: &'a [&'a [u8]],
    },
}

impl<'a> Payer<'a> {
    const fn parts(self) -> Option<PayerParts<'a>> {
        match self {
            Self::Prepaid => None,
            Self::Signer {
                payer: p,
                system_program: s,
            } => Some((p, s, None)),
            Self::Pda {
                payer: p,
                system_program: s,
                seeds,
            } => Some((p, s, Some(seeds))),
        }
    }
}

/// Capacity growth policy for [`AccountOp::grow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Grow<'a> {
    /// Never resize and never call `Rent::get()`. Edits must fit within existing spare bytes.
    #[default]
    None,
    /// Ensure at least `bytes` of spare capacity beyond `used_len` before editing.
    Spare {
        /// Minimum spare bytes required beyond current `used_len`.
        bytes: u32,
        /// Payer covering any net rent deficit if resizing is needed.
        payer: Payer<'a>,
    },
}

/// Authorization proof for the target state account in [`create`] and [`AccountOp::authorize_pda`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StateAuth<'a> {
    /// The state account itself signed the transaction.
    #[default]
    Signer,
    /// The state account is the canonical PDA for `seeds` under `owner` (bump derived out-of-line).
    CanonicalPda {
        /// Seed slices excluding the canonical bump.
        seeds: &'a [&'a [u8]],
    },
    /// The state account is a PDA whose full signer seeds (including bump) are already supplied.
    PdaWithBump {
        /// Complete seed slices including the bump seed as the final element.
        seeds_with_bump: &'a [&'a [u8]],
    },
}

/// Lamport refund policy for [`AccountOp::trim`].
#[derive(Debug, Default)]
pub enum RefundPolicy<'a> {
    /// Shrink account data length without transferring surplus lamports (skips `Rent::get()`).
    #[default]
    Keep,
    /// Always transfer surplus lamports, failing if the recipient would end below rent-exemption.
    Always(&'a mut View),
    /// Transfer surplus lamports only if the recipient ends rent-exempt; otherwise keep surplus.
    IfRentExempt(&'a mut View),
}

/// Planned lamport transfer computed by [`decide_trim_refund`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimRefundPlan {
    /// Leave all lamports in the state account.
    NoTransfer,
    /// Transfer surplus lamports from state to recipient.
    Transfer {
        /// Resulting state account lamports after refund.
        state_lamports: u64,
        /// Resulting recipient account lamports after refund.
        recipient_lamports: u64,
    },
}

/// Witness passed to [`AccountOp::cpi_locked`] proving `FLAG_CPI_LOCK` is active and data is unborrowed.
#[derive(Debug)]
pub struct CpiLockToken(());

/// Compile-time state marker: account has not yet been authorized for growth or mutation.
#[derive(Clone, Copy, Debug)]
pub struct Unchecked;

/// Compile-time state marker: caller authorization succeeded; growth or mutation is now permitted.
#[derive(Clone, Copy, Debug)]
pub struct Authorized;

/// Compile-time state marker: capacity growth step completed; mutation, trim, close, or CPI lock may run.
#[derive(Clone, Copy, Debug)]
pub struct Grown;

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::Authorized {}
    impl Sealed for super::Grown {}
}

/// Sealed marker trait for [`AccountOp`] states permitted to mutate, trim, close, or CPI-lock.
pub trait CanMutate: sealed::Sealed {}
impl CanMutate for Authorized {}
impl CanMutate for Grown {}

/// Read-only builder for opening a Blubber account without mutable access.
#[must_use = "readonly account operations do nothing unless finalized with a read call"]
pub struct ReadonlyOp<'a, A: Account>(&'a View, &'a Address, PhantomData<A>);

/// Fluent builder enforcing authorise-before-grow (`Unchecked -> Authorized -> Grown`).
#[must_use = "account operations do nothing unless finalized with a read, edit, trim, close, or cpi_locked call"]
pub struct AccountOp<'a, A: Account, S = Unchecked>(
    &'a mut View,
    &'a Address,
    Option<u32>,
    PhantomData<(A, S)>,
);

/// Begins a checked operation on a mutable Blubber account.
#[inline(always)]
pub fn account<'a, A: Account>(s: &'a mut View, owner: &'a Address) -> AccountOp<'a, A> {
    AccountOp(s, owner, None, PhantomData)
}

/// Begins a read-only operation on an immutable Blubber account reference.
#[inline(always)]
pub fn account_readonly<'a, A: Account>(s: &'a View, owner: &'a Address) -> ReadonlyOp<'a, A> {
    ReadonlyOp(s, owner, PhantomData)
}

/// Enforces Solana's payer post-transfer rent rule: remaining balance must be `0` or `>= min_balance`.
pub fn check_payer_post_balance(balance: u64, deficit: u64, min_balance: u64) -> Res {
    let rem = ok_or(balance.checked_sub(deficit), Ek::RentShortfall)?;
    ensure(rem == 0 || rem >= min_balance, Ek::RentShortfall)
}

/// Computes total creation size (`16 + payload_len + reserve`), rejecting `reserve > 0` on fixed accounts.
pub fn check_create_space(payload_len: u32, reserve: u32, is_fixed: bool) -> Res<u32> {
    ensure(!(is_fixed && reserve > 0), Ek::GrowthLimit)?;
    let used = ok_or(payload_len.checked_add(HDR_LEN), Ek::ArithmeticOverflow)?;
    ok_or(used.checked_add(reserve), Ek::ArithmeticOverflow)
}

fn check_growth_bounds(target: usize, increase: usize) -> Res {
    ensure(target <= MAX_ACCOUNT_DATA_LEN, Ek::Capacity)?;
    ensure(increase <= MAX_PERMITTED_DATA_INCREASE, Ek::GrowthLimit)
}

/// Validates that an account creation size fits both Solana's 10 MiB cap and single-CPI limit.
pub fn check_creation_space(space: u32) -> Res {
    check_growth_bounds(space as usize, space as usize)
}

/// Computes target length for [`Grow::Spare`], returning `Ok(None)` when spare bytes suffice.
#[inline(always)]
pub fn check_spare_growth(cur: usize, used: u32, bytes: u32, fixed: bool) -> Res<Option<usize>> {
    if cur.saturating_sub(used as usize) >= bytes as usize {
        return Ok(None);
    }
    ensure(!fixed, Ek::GrowthLimit)?;
    let target = ok_or(used.checked_add(bytes), Ek::ArithmeticOverflow)? as usize;
    check_growth_bounds(target, target.saturating_sub(cur))?;
    Ok(Some(target))
}

/// Computes the surplus refund plan for [`RefundPolicy::Always`] and [`RefundPolicy::IfRentExempt`].
pub fn decide_trim_refund(s: u64, sm: u64, r: u64, rm: u64, always: bool) -> Res<TrimRefundPlan> {
    let surplus = ok_or(s.checked_sub(sm), Ek::RentShortfall)?;
    if surplus == 0 {
        return Ok(TrimRefundPlan::NoTransfer);
    }
    let next = ok_or(r.checked_add(surplus), Ek::ArithmeticOverflow)?;
    if next < rm {
        ensure(!always, Ek::RentShortfall)?;
        return Ok(TrimRefundPlan::NoTransfer);
    }
    Ok(TrimRefundPlan::Transfer {
        state_lamports: sm,
        recipient_lamports: next,
    })
}

/// Packs up to [`MAX_SEEDS`] byte slices into a stack-allocated Pinocchio [`Seed`] array.
pub fn build_signer_seeds<'a>(seeds: &[&'a [u8]]) -> Res<SeedBuf<'a>> {
    pack_seeds(seeds, None)
}

fn pack_seeds<'a>(s: &[&'a [u8]], bump: Option<&'a [u8; 1]>) -> Res<SeedBuf<'a>> {
    let total = s.len().saturating_add(usize::from(bump.is_some()));
    if total > MAX_SEEDS {
        return Err(Pe::InvalidSeeds);
    }
    let mut out = core::array::from_fn(|_| Seed::from(&[][..]));
    let it = s.iter().copied().chain(bump.map(<[u8; 1]>::as_slice));
    for (dst, b) in out.iter_mut().zip(it) {
        *dst = Seed::from(b);
    }
    Ok((out, total))
}

/// Clears `FLAG_CPI_LOCK`, runs `A::open_verified`, and re-locks fail-closed if tampering is detected.
///
/// Always executes even when `cpi_res` is `Err`, so recoverable CPI failures do not brick the account
/// while any post-CPI validation failure overrides `cpi_res` and re-arms `FLAG_CPI_LOCK`.
pub fn finish_cpi_lock_bytes<A: Account, R>(bytes: &mut [u8], cpi_res: Res<R>) -> Res<R> {
    envelope::clear_cpi_lock(bytes, &A::DISCRIMINATOR)?;
    if let Err(e) = A::open_verified(bytes) {
        if let Some(flags) = bytes.get_mut(13) {
            *flags |= envelope::FLAG_CPI_LOCK;
        }
        return Err(e.into());
    }
    cpi_res
}

/// Creates a new Solana account and initializes it with 16-byte account header + `A::encode` atomically.
pub fn create<'a, A: Account>(
    state: &mut View,
    owner: &Address,
    payer: Payer<'a>,
    reserve: u32,
    auth: StateAuth<'a>,
    init: A::Init<'_>,
) -> Res {
    let (d, m, f) = (&A::DISCRIMINATOR, A::MIN_ACCOUNT_LEN, is_fixed::<A>());
    let ok_d = *d != envelope::UNINIT_DISCRIMINATOR && *d != envelope::TOMBSTONE_DISCRIMINATOR;
    ensure(ok_d && m >= HDR_LEN, Ek::InvalidSchema)?;
    let space = check_create_space(A::measure(&init)?, reserve, f)?;
    let used = space - reserve;
    ensure(used >= m && (!f || used == m), Ek::UsedLength)?;
    create_account_cpi(state, owner, space, payer, auth)?;
    let mut g = state.try_borrow_mut()?;
    let payload = ok_or(g.get_mut(HDR_LEN as usize..used as usize), Ek::UsedLength)?;
    A::encode(&init, payload)?;
    envelope::init_header(&mut g, d, used, m, f)?;
    Ok(())
}

macro_rules! impl_reads {
    (@m $($(#[$doc:meta])+ $name:ident => $open:path,)+) => {$(
        $(#[$doc])+
        #[inline(always)]
        pub fn $name<R, E: Into<Pe>>(&self, f: impl FnOnce(A::Ref<'_>) -> Result<R, E>) -> Res<R> {
            authenticate(self.0, self.1)?;
            f($open(&self.0.try_borrow()?)?).map_err(Into::into)
        }
    )+};
    ($($ty:ty $([$s:ident])?),+) => {$(
        impl<'a, A: Account $(, $s)?> $ty {
            impl_reads!(@m
                /// Opens a lazy (`O(1)`) immutable view over the account.
                read => A::open,
                /// Opens a path-checked (`O(log n)` per lookup) immutable view over the account.
                read_path_checked => A::open_path_checked,
                /// Opens a checked (`O(n)`) immutable view over the account.
                read_verified => A::open_verified,
            );
        }
    )+};
}

macro_rules! impl_edits {
    ($($(#[$doc:meta])+ $name:ident, $(#[$tdoc:meta])+ $tname:ident => $verify:expr,)+) => {$(
        $(#[$doc])+
        #[inline(always)]
        pub fn $name<R, E: Into<Pe>>(mut self, f: impl FnOnce(A::Mut<'_>) -> Result<R, E>) -> Res<R> {
            let (out, _, _) = self.edit_inner($verify, f)?;
            Ok(out)
        }
        $(#[$tdoc])+
        #[inline(always)]
        pub fn $tname<R, E: Into<Pe>>(
            mut self,
            refund: RefundPolicy<'_>,
            f: impl FnOnce(A::Mut<'_>) -> Result<R, E>,
        ) -> Res<R> {
            let (out, used, cur) = self.edit_inner($verify, f)?;
            apply_trim(self.0, used, cur, refund)?;
            Ok(out)
        }
    )+};
}

impl_reads!(ReadonlyOp<'a, A>, AccountOp<'a, A, S> [S]);

impl<'a, A: Account> AccountOp<'a, A, Unchecked> {
    /// Authenticates owner/liveness/writability, opens a lazy view, and runs `check`
    /// BEFORE any growth, rent transfer, or mutation is permitted.
    #[inline(always)]
    pub fn authorize<E: Into<Pe>>(
        self,
        f: impl FnOnce(A::Ref<'_>) -> Result<(), E>,
    ) -> Res<AccountOp<'a, A, Authorized>> {
        check_writable_auth(self.0, self.1)?;
        let g = self.0.try_borrow()?;
        let h = crate::schema::parse_header_fast::<A>(&g)?;
        let view = A::open_ref(&g[HDR_LEN as usize..h.used_len as usize], HDR_LEN)?;
        f(view).map_err(Into::into)?;
        drop(g);
        Ok(AccountOp(self.0, self.1, Some(h.used_len), PhantomData))
    }

    /// Authenticates owner/liveness/writability/envelope and verifies [`StateAuth`] BEFORE growth.
    #[inline(always)]
    pub fn authorize_pda(self, auth: StateAuth<'_>) -> Res<AccountOp<'a, A, Authorized>> {
        check_writable_auth(self.0, self.1)?;
        let (used, _) = borrow_envelope::<A>(self.0)?;
        verify_auth(self.0, self.1, auth, &mut [0])?;
        Ok(AccountOp(self.0, self.1, Some(used), PhantomData))
    }

    /// Explicitly opts out of caller authorization for permissionless cranks (auditable by grep).
    #[inline(always)]
    pub fn skip_auth(self) -> AccountOp<'a, A, Authorized> {
        AccountOp(self.0, self.1, None, PhantomData)
    }
}

impl<'a, A: Account> AccountOp<'a, A, Authorized> {
    /// Ensures spare capacity according to `grow` AFTER authorization has succeeded.
    #[inline(always)]
    pub fn grow(self, grow: Grow<'_>) -> Res<AccountOp<'a, A, Grown>> {
        let mut cached = self.2;
        if let Grow::Spare { bytes, payer } = grow {
            let (used, cur) = match cached {
                Some(u) => (u, self.0.data_len()),
                None => {
                    check_writable_auth_no_borrow(self.0, self.1)?;
                    let g = self.0.try_borrow_mut()?;
                    let u = crate::schema::parse_header_fast::<A>(&g)?.used_len;
                    let c = g.len();
                    drop(g);
                    (u, c)
                }
            };
            if let Some(target) = check_spare_growth(cur, used, bytes, is_fixed::<A>())? {
                let cpi_ran = grow_and_fund(self.0, self.1, cur, target, payer)?;
                cached = if cpi_ran { None } else { Some(used) };
            } else {
                cached = Some(used);
            }
        }
        Ok(AccountOp(self.0, self.1, cached, PhantomData))
    }
}

impl<'a, A: Account, S: CanMutate> AccountOp<'a, A, S> {
    #[inline(always)]
    fn edit_inner<R, E: Into<Pe>>(
        &mut self,
        verify: bool,
        f: impl FnOnce(A::Mut<'_>) -> Result<R, E>,
    ) -> Res<(R, u32, usize)> {
        let mut g = match self.2 {
            Some(_) => self.0.try_borrow_mut()?,
            None => {
                check_writable_auth_no_borrow(self.0, self.1)?;
                self.0.try_borrow_mut()?
            }
        };
        let initial_used = match self.2 {
            Some(u) => u,
            None => crate::schema::parse_header_fast::<A>(&g)?.used_len,
        };
        let out = crate::schema::run_edit_parsed::<A, R, Pe>(&mut g, initial_used, verify, |h| {
            f(h).map_err(Into::into)
        })?;
        let used = u32::from_le_bytes([g[8], g[9], g[10], g[11]]);
        let cur = g.len();
        Ok((out, used, cur))
    }

    impl_edits! {
        /// Opens a lazy mutable edit session, committing `used_len` and bumping `edit_gen` on `Ok`.
        edit,
        /// Runs a lazy mutable edit session and trims trailing spare bytes in one pass.
        edit_and_trim => false,
        /// Opens a checked (`O(n)`) mutable edit session, committing `used_len` and bumping `edit_gen` on `Ok`.
        edit_verified,
        /// Runs a checked (`O(n)`) mutable edit session and trims trailing spare bytes in one pass.
        edit_verified_and_trim => true,
    }

    /// Runs `cpi` with `FLAG_CPI_LOCK` set and data unborrowed, then always clears the lock and
    /// runs `A::open_verified` (re-locking fail-closed on tampering).
    pub fn cpi_locked<R, E: Into<Pe>>(
        self,
        cpi: impl FnOnce(&mut View, CpiLockToken) -> Result<R, E>,
    ) -> Res<R> {
        if self.2.is_none() {
            check_writable_auth_no_borrow(self.0, self.1)?;
        }
        let (d, m, f) = (&A::DISCRIMINATOR, A::MIN_ACCOUNT_LEN, is_fixed::<A>());
        envelope::set_cpi_lock(&mut self.0.try_borrow_mut()?, d, m, f)?;
        let cpi_res = cpi(self.0, CpiLockToken(())).map_err(Into::into);
        check_writable_auth_no_borrow(self.0, self.1)?;
        finish_cpi_lock_bytes::<A, R>(&mut self.0.try_borrow_mut()?, cpi_res)
    }

    /// Shrinks account length to `used_len` and refunds surplus per [`RefundPolicy`] (`Keep` skips `Rent::get()`).
    #[inline(always)]
    pub fn trim(self, refund: RefundPolicy<'_>) -> Res<u32> {
        let (u, cur) = match self.2 {
            Some(u) => (u, self.0.data_len()),
            None => {
                check_writable_auth_no_borrow(self.0, self.1)?;
                let g = self.0.try_borrow_mut()?;
                let u = crate::schema::parse_header_fast::<A>(&g)?.used_len;
                let c = g.len();
                drop(g);
                (u, c)
            }
        };
        apply_trim(self.0, u, cur, refund)?;
        Ok(u)
    }

    /// Writes the permanent `[0xFF; 8]` tombstone + `FLAG_CLOSED` before draining lamports and closing.
    pub fn close(self, recipient: &mut View) -> Res {
        close_inner::<A>(self.0, self.1, recipient)
    }
}

/// Atomically opens two distinct Blubber accounts mutably after authenticating both.
pub fn edit_pair<A: Account, B: Account, R, E: Into<Pe>>(
    a: &mut View,
    b: &mut View,
    owner: &Address,
    f: impl FnOnce(A::Mut<'_>, B::Mut<'_>) -> Result<R, E>,
) -> Res<R> {
    check_distinct(a, b)?;
    check_writable_auth_no_borrow(a, owner)?;
    check_writable_auth_no_borrow(b, owner)?;
    let (mut ga, mut gb) = (a.try_borrow_mut()?, b.try_borrow_mut()?);
    let ha = crate::schema::parse_header_fast::<A>(&ga)?;
    let hb = crate::schema::parse_header_fast::<B>(&gb)?;
    crate::schema::run_edit_parsed::<A, R, Pe>(&mut ga, ha.used_len, false, |ma| {
        crate::schema::run_edit_parsed::<B, R, Pe>(&mut gb, hb.used_len, false, |mb| {
            f(ma, mb).map_err(Into::into)
        })
    })
}

/// Declares a Pinocchio 0.12 `#![no_std]` zero-heap Solana program entrypoint.
///
/// Wraps [`pinocchio::program_entrypoint!`], [`pinocchio::no_allocator!`], and
/// [`pinocchio::nostd_panic_handler!`] on `target_os = "solana"` for guaranteed
/// `RuntimeAccount.padding` resize ABI and zero-heap execution.
#[macro_export]
macro_rules! entrypoint {
    ($process_instruction:expr $(, $maximum:expr)? $(,)?) => {
        #[cfg(target_os = "solana")]
        $crate::pinocchio_sdk::program_entrypoint!($process_instruction $(, $maximum)?);
        #[cfg(target_os = "solana")]
        $crate::pinocchio_sdk::no_allocator!();
        #[cfg(target_os = "solana")]
        $crate::pinocchio_sdk::nostd_panic_handler!();
        #[cfg(not(target_os = "solana"))]
        const _: fn(
            &$crate::pinocchio_sdk::Address,
            &mut [$crate::pinocchio_sdk::AccountView],
            &[u8],
        ) -> $crate::pinocchio_sdk::ProgramResult = $process_instruction;
        $(#[cfg(not(target_os = "solana"))] const _: usize = $maximum;)?
    };
}

pub use crate::entrypoint;

#[inline(always)]
fn apply_trim(state: &mut View, used: u32, cur: usize, refund: RefundPolicy<'_>) -> Res {
    match refund {
        RefundPolicy::Keep if (used as usize) < cur => state.resize(used as usize),
        RefundPolicy::Keep => Ok(()),
        RefundPolicy::Always(r) => trim_with_recipient(state, used, cur, r, true),
        RefundPolicy::IfRentExempt(r) => trim_with_recipient(state, used, cur, r, false),
    }
}

#[inline(always)]
fn borrow_envelope<A: Account>(s: &View) -> Res<(u32, usize)> {
    let g = s.try_borrow()?;
    Ok((crate::schema::parse_header_fast::<A>(&g)?.used_len, g.len()))
}

#[inline(always)]
fn check_distinct(a: &View, b: &View) -> Res {
    ensure(!address_eq(a.address(), b.address()), Ek::DuplicateAccount)
}

#[inline(always)]
fn authenticate(a: &View, o: &Address) -> Res {
    ensure(a.owned_by(o), Ek::WrongOwner)?;
    ensure(!a.executable(), Ek::Unauthorized)?;
    ensure(a.lamports() != 0, Ek::Closed)?;
    ensure(a.data_len() <= MAX_ACCOUNT_DATA_LEN, Ek::Capacity)
}

#[inline(always)]
fn check_writable_auth_no_borrow(s: &View, o: &Address) -> Res {
    authenticate(s, o)?;
    ensure(s.is_writable(), Ek::NotWritable)
}

#[inline(always)]
fn check_writable_auth(s: &View, o: &Address) -> Res {
    check_writable_auth_no_borrow(s, o)?;
    s.check_borrow_mut()
}

fn verify_auth<'a>(
    s: &View,
    o: &Address,
    a: StateAuth<'a>,
    b: &'a mut [u8; 1],
) -> Res<Option<PdaSigner<'a>>> {
    Ok(match a {
        StateAuth::Signer => {
            guard::require_signer(s)?;
            None
        }
        StateAuth::CanonicalPda { seeds } => {
            b[0] = guard::require_canonical_pda(s, o, seeds)?;
            Some((seeds, Some(&*b)))
        }
        StateAuth::PdaWithBump { seeds_with_bump } => {
            guard::verify_pda_address(s.address(), o, seeds_with_bump)?;
            Some((seeds_with_bump, None))
        }
    })
}

fn check_funding(s: &View, o: &Address, payer: Payer<'_>) -> Res {
    let Some((from, sys, seeds)) = payer.parts() else {
        return Ok(());
    };
    check_distinct(s, from)?;
    check_distinct(s, sys)?;
    check_distinct(from, sys)?;
    let valid = address_eq(sys.address(), &pinocchio_system::ID)
        && sys.executable()
        && (seeds.is_some() || from.is_signer())
        && from.is_writable()
        && from.owned_by(&pinocchio_system::ID)
        && from.is_data_empty()
        && !from.executable();
    ensure(valid, Ek::InvalidPayer)?;
    from.check_borrow_mut()?;
    seeds.map_or(Ok(()), |sd| {
        guard::verify_pda_address(from.address(), o, sd)
    })
}

#[inline(always)]
fn check_writable_non_sys(a: &View) -> Res {
    let is_sys = address_eq(a.address(), &pinocchio_system::ID);
    ensure(!is_sys, Ek::DuplicateAccount)?;
    ensure(a.is_writable(), Ek::NotWritable)?;
    ensure(!a.executable(), Ek::Unauthorized)?;
    a.check_borrow_mut()
}

fn rent_deficit(s: &View, o: &Address, len: usize, p: Payer<'_>, check_p: bool) -> Res<u64> {
    let rent = Rent::get()?;
    let deficit = rent.try_minimum_balance(len)?.saturating_sub(s.lamports());
    if deficit > 0 {
        let (from, _, _) = ok_or(p.parts(), Ek::RentShortfall)?;
        if check_p {
            check_funding(s, o, p)?;
        }
        let min = rent.try_minimum_balance(from.data_len())?;
        check_payer_post_balance(from.lamports(), deficit, min)?;
    }
    Ok(deficit)
}

struct CreateCtx<'a>(&'a View, Option<&'a View>, &'a Address, u64, u32);

impl CreateCtx<'_> {
    fn invoke(&self, signers: &[Signer]) -> Res {
        let (to, owner, lamports, space) = (self.0, self.2, self.3, u64::from(self.4));
        if let Some(from) = self.1.filter(|_| to.lamports() == 0) {
            return CreateAccount {
                from,
                to,
                lamports,
                space,
                owner,
            }
            .invoke_signed(signers);
        }
        let payer = self.1.filter(|_| lamports != 0);
        let funding = payer.map(|from| SysFunding { from, lamports });
        CreateAccountAllowPrefund {
            to,
            owner,
            space,
            funding,
        }
        .invoke_signed(signers)
    }

    #[cold]
    #[inline(never)]
    fn invoke_pda(&self, first: PdaSigner<'_>, second: Option<&[&[u8]]>) -> Res {
        let (b1, n1) = pack_seeds(first.0, first.1)?;
        match second {
            Some(s2) => self.invoke_dual_pda(&b1[..n1], s2),
            None => self.invoke(&[Signer::from(&b1[..n1])]),
        }
    }

    #[cold]
    #[inline(never)]
    fn invoke_dual_pda(&self, first: &[Seed], second: &[&[u8]]) -> Res {
        let (b2, n2) = pack_seeds(second, None)?;
        self.invoke(&[Signer::from(first), Signer::from(&b2[..n2])])
    }
}

#[inline(never)]
fn create_account_cpi(s: &View, o: &Address, sp: u32, p: Payer<'_>, a: StateAuth<'_>) -> Res {
    check_funding(s, o, p)?;
    check_writable_non_sys(s)?;
    let fresh = s.owned_by(&pinocchio_system::ID) && s.is_data_empty();
    ensure(fresh, Ek::AlreadyInitialized)?;
    check_creation_space(sp)?;
    let mut bump = [0u8; 1];
    let state_s = verify_auth(s, o, a, &mut bump)?;
    let lam = rent_deficit(s, o, sp as usize, p, false)?;
    let (pv, ps) = p.parts().map_or((None, None), |(v, _, sd)| {
        (Some(v), sd.filter(|_| lam != 0))
    });
    let ctx = CreateCtx(s, pv, o, lam, sp);
    match (state_s, ps) {
        (None, None) => ctx.invoke(&[]),
        (Some(st), py) => ctx.invoke_pda(st, py),
        (None, Some(py)) => ctx.invoke_pda((py, None), None),
    }
}

#[cold]
#[inline(never)]
fn transfer_signed(from: &View, to: &View, lamports: u64, seeds: &[&[u8]]) -> Res {
    let (buf, len) = pack_seeds(seeds, None)?;
    Transfer { from, to, lamports }.invoke_signed(&[Signer::from(&buf[..len])])
}

#[inline(never)]
fn grow_and_fund(to: &mut View, o: &Address, cur: usize, target: usize, p: Payer<'_>) -> Res<bool> {
    let lamports = rent_deficit(to, o, target, p, true)?;
    to.resize(target)?;
    if lamports == 0 {
        return Ok(false);
    }
    let (from, _, seeds) = ok_or(p.parts(), Ek::RentShortfall)?;
    let res = match seeds {
        Some(sd) => transfer_signed(from, to, lamports, sd),
        None => Transfer { from, to, lamports }.invoke(),
    };
    if res.is_err() {
        let _ = to.resize(cur);
    }
    res.map(|()| true)
}

#[inline]
fn trim_with_recipient(s: &mut View, u: u32, cur: usize, r: &mut View, always: bool) -> Res {
    check_distinct(s, r)?;
    check_writable_non_sys(r)?;
    let rent = Rent::get()?;
    let s_min = rent.try_minimum_balance(u as usize)?;
    let r_min = rent.try_minimum_balance(r.data_len())?;
    let plan = decide_trim_refund(s.lamports(), s_min, r.lamports(), r_min, always)?;
    if (u as usize) < cur {
        s.resize(u as usize)?;
    }
    if let TrimRefundPlan::Transfer {
        state_lamports: sl,
        recipient_lamports: rl,
    } = plan
    {
        s.set_lamports(sl);
        r.set_lamports(rl);
    }
    Ok(())
}

#[inline(never)]
fn close_inner<A: Account>(s: &mut View, o: &Address, r: &mut View) -> Res {
    check_writable_auth(s, o)?;
    check_distinct(s, r)?;
    check_writable_non_sys(r)?;
    let _ = borrow_envelope::<A>(s)?;
    let sum = r.lamports().checked_add(s.lamports());
    let next = ok_or(sum, Ek::ArithmeticOverflow)?;
    let ok = next == 0 || next >= Rent::get()?.try_minimum_balance(r.data_len())?;
    ensure(ok, Ek::RentShortfall)?;
    envelope::write_tombstone(&mut s.try_borrow_mut()?)?;
    s.set_lamports(0);
    r.set_lamports(next);
    s.close()
}
