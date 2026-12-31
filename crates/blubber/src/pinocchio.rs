//! Pinocchio 0.12 adapter for Blubber accounts.
//!
//! - Persistent [`Handle<'a, A>`] (`40 B`) with monotonic `(data_len, edit_gen)` latch
//! - Mandatory authorization closure on [`open`]; single-step atomic [`create`] with optional canonical PDA seeds
//! - Two crisp orthogonal pairs: [`Handle::edit`] / [`Handle::edit_grow`] (mutation) and [`Handle::reserve`] / [`Handle::trim`] (persistent capacity)
//! - Verus-verified 2-band `u64` capped rent refund (`blubber_core::rent_math`) preventing surplus/CPI-deposit siphoning
//! - Heterogeneous 1..=4 handle [`cpi_locked`] via sealed [`CpiLockSet`] with pairwise distinctness and 2-phase fail-closed `O(1)` unlock
//! - Zero-heap `#![no_std]` [`entrypoint!`] macro for Pinocchio 0.12

use core::marker::PhantomData;

use ::pinocchio::account::MAX_PERMITTED_DATA_INCREASE;
use ::pinocchio::address::{address_eq, MAX_SEEDS};
use ::pinocchio::cpi::{Seed, Signer};
use ::pinocchio::sysvars::{rent::Rent, Sysvar};
use ::pinocchio::{error::ProgramError as Pe, AccountView as View, Address, Resize as _};
use blubber_core::envelope::{self, HEADER_LEN as HDR_LEN};
use blubber_core::rent_math::{self, TrimRefundPlan};
use blubber_core::{Error, ErrorKind as Ek};
use pinocchio_system::instructions::{
    CreateAccount, CreateAccountAllowPrefund, Funding as SysFunding, Transfer,
};

use crate::guard;
use crate::schema::{Account, CpiLock, Kind};

type Res<T = ()> = Result<T, Pe>;
type PdaSigner<'a> = (&'a [&'a [u8]], Option<&'a [u8; 1]>);
type PayerParts<'a> = (&'a View, &'a View, Option<&'a [&'a [u8]]>);
type SeedBuf<'a> = ([Seed<'a>; MAX_SEEDS], usize);

/// Maximum Solana account data length in bytes (10 MiB).
pub const MAX_ACCOUNT_DATA_LEN: usize = rent_math::MAX_ACCOUNT_DATA_LEN as usize;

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

/// Rent-funding party for account creation, capacity reservation, elastic growth, or migration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Payer<'a> {
    /// The state account already holds sufficient lamports to cover rent.
    ///
    /// On [`Handle::reserve`] / [`Handle::edit_grow`], skips `Rent::get()` (`0 CU` funding check)
    /// and relies on Solana's runtime end-of-transaction rent-exemption check; on [`create`],
    /// checks rent-exemption eagerly and returns `Err(ErrorKind::RentShortfall)` if underfunded.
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

struct AccountMeta {
    disc: &'static [u8; 8],
    min_len: u32,
    fixed: bool,
}

trait AccountMetaExt: Account {
    const META: AccountMeta = AccountMeta {
        disc: &Self::DISCRIMINATOR,
        min_len: Self::MIN_ACCOUNT_LEN,
        fixed: is_fixed::<Self>(),
    };
}

impl<A: Account> AccountMetaExt for A {}

#[inline(always)]
const fn meta<A: Account>() -> &'static AccountMeta {
    &A::META
}

#[inline(always)]
const fn make_tail(edit_gen: u16) -> u32 {
    (envelope::WIRE_VERSION as u32) | ((edit_gen as u32) << 16)
}

struct HandleInner<'a> {
    view: &'a mut View,
    owner: &'a Address,
    funded_lamports: u64,
    initial_len: u32,
    expected_len: u32,
    resize_ceiling: u32,
    expected_tail: u32,
}

/// Persistent authenticated handle (`40 B`) to a writable Blubber account.
///
/// Tracks `initial_len`, `expected_len`, `resize_ceiling`, `funded_lamports`, and `edit_gen`
/// across the instruction lifetime to enforce monotonic `(data_len, edit_gen)` consistency,
/// prevent rent surplus/CPI-deposit siphoning, and bound Pinocchio realloc ceilings.
pub struct Handle<'a, A: Account> {
    inner: HandleInner<'a>,
    _marker: PhantomData<A>,
}

impl<'a, A: Account> Handle<'a, A> {
    #[inline(always)]
    fn new(
        view: &'a mut View,
        owner: &'a Address,
        cur_len: u32,
        resize_ceiling: u32,
        expected_tail: u32,
    ) -> Self {
        Self {
            inner: HandleInner {
                view,
                owner,
                funded_lamports: 0,
                initial_len: cur_len,
                expected_len: cur_len,
                resize_ceiling,
                expected_tail,
            },
            _marker: PhantomData,
        }
    }

    /// Returns the account's public key address.
    #[inline(always)]
    pub fn address(&self) -> &Address {
        self.inner.view.address()
    }

    /// Returns the active byte length (`used_len`, including the 16-byte envelope header).
    #[inline(always)]
    pub fn used_len(&self) -> Res<u32> {
        let g = self.inner.view.try_borrow()?;
        check_latch(&g, self.inner.expected_len, self.inner.expected_tail)
    }

    /// Returns unused trailing capacity (`data_len - used_len`) available without resizing.
    #[inline(always)]
    pub fn spare_len(&self) -> Res<u32> {
        Ok(self.inner.expected_len.saturating_sub(self.used_len()?))
    }

    /// Returns the handle's tracked wrapping `edit_gen` counter.
    #[inline(always)]
    pub const fn edit_gen(&self) -> u16 {
        (self.inner.expected_tail >> 16) as u16
    }

    /// Opens an `O(1)` lazy immutable view over the account payload.
    #[inline(always)]
    pub fn read<R>(&self, f: impl FnOnce(A::Ref<'_>) -> Res<R>) -> Res<R> {
        let g = self.inner.view.try_borrow()?;
        let used = check_latch(&g, self.inner.expected_len, self.inner.expected_tail)?;
        let view = A::open_ref(&g[HDR_LEN as usize..used as usize], HDR_LEN)?;
        f(view)
    }

    /// Performs full `O(n)` recursive validation of the envelope and entire active payload.
    #[inline(always)]
    pub fn verify(&mut self) -> Res {
        if !A::NEEDS_VALIDATION && is_fixed::<A>() {
            let g = self.inner.view.try_borrow_mut()?;
            let _ = check_latch_min(
                &g,
                self.inner.expected_len,
                self.inner.expected_tail,
                A::MIN_ACCOUNT_LEN,
            )?;
            return Ok(());
        }
        self.verify_cold()
    }

    #[inline]
    fn verify_cold(&mut self) -> Res {
        let g = self.inner.view.try_borrow_mut()?;
        let used = check_latch(&g, self.inner.expected_len, self.inner.expected_tail)?;
        A::validate(&g[HDR_LEN as usize..used as usize]).map_err(|e| Pe::from(e.rebase(HDR_LEN)))
    }

    /// Runs an in-place mutation within existing capacity (`0` payer, `0` resize).
    #[inline(always)]
    pub fn edit<R>(&mut self, f: impl FnOnce(A::Mut<'_>) -> Res<R>) -> Res<R> {
        let mut g = self.inner.view.try_borrow_mut()?;
        let used = if is_fixed::<A>() {
            let u = check_latch_min(
                &g,
                self.inner.expected_len,
                self.inner.expected_tail,
                A::MIN_ACCOUNT_LEN,
            )?;
            ensure(u == A::MIN_ACCOUNT_LEN, Ek::UsedLength)?;
            A::MIN_ACCOUNT_LEN
        } else {
            check_latch(&g, self.inner.expected_len, self.inner.expected_tail)?
        };
        let out = crate::schema::run_edit_parsed::<A, R, Pe>(&mut g, used, f)?;
        self.inner.expected_tail = self.inner.expected_tail.wrapping_add(0x0001_0000);
        Ok(out)
    }

    /// Runs an elastic mutation that temporarily expands up to `resize_ceiling` (up to `+10 KiB`),
    /// settles to `orig_len.max(new_used)` (preserving pre-reserved spare), and funds any net rent
    /// deficit from `payer`.
    ///
    /// **Atomicity:** Propagate `?` on error (including `RentShortfall` during post-mutation
    /// settlement) so the Solana runtime rolls back the entire instruction atomically.
    #[inline]
    pub fn edit_grow<R>(
        &mut self,
        payer: Payer<'_>,
        f: impl FnOnce(A::Mut<'_>) -> Res<R>,
    ) -> Res<R> {
        self.edit_grow_inner(payer, |buf, initial_used| {
            let out = crate::schema::run_edit_parsed::<A, R, Pe>(buf, initial_used, f)?;
            let new_used = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
            let new_gen = u16::from_le_bytes([buf[14], buf[15]]);
            Ok((out, new_used, new_gen))
        })
    }

    /// Runs a raw verified-kernel mutation directly over `(&mut [u8], &mut u32)` within existing
    /// capacity, committing `used_len` and bumping `edit_gen` via Verus-verified `commit_edit_header`.
    #[inline(always)]
    pub fn edit_bytes<R>(&mut self, f: impl FnOnce(&mut [u8], &mut u32) -> Res<R>) -> Res<R> {
        let mut g = self.inner.view.try_borrow_mut()?;
        let mut used = check_latch(&g, self.inner.expected_len, self.inner.expected_tail)?;
        let out = f(&mut g, &mut used)?;
        let next_gen =
            envelope::commit_edit_header(&mut g, A::MIN_ACCOUNT_LEN, is_fixed::<A>(), used)?;
        self.inner.expected_tail = make_tail(next_gen);
        Ok(out)
    }

    /// Runs a raw verified-kernel mutation directly over `(&mut [u8], &mut u32)` with elastic
    /// growth up to `resize_ceiling`, settling to `orig_len.max(new_used)` and funding any rent deficit.
    #[inline]
    pub fn edit_grow_bytes<R>(
        &mut self,
        payer: Payer<'_>,
        f: impl FnOnce(&mut [u8], &mut u32) -> Res<R>,
    ) -> Res<R> {
        self.edit_grow_inner(payer, |buf, initial_used| {
            let mut used = initial_used;
            let out = f(buf, &mut used)?;
            let next_gen =
                envelope::commit_edit_header(buf, A::MIN_ACCOUNT_LEN, is_fixed::<A>(), used)?;
            Ok((out, used, next_gen))
        })
    }

    #[inline]
    fn edit_grow_inner<R>(
        &mut self,
        payer: Payer<'_>,
        run: impl FnOnce(&mut [u8], u32) -> Res<(R, u32, u16)>,
    ) -> Res<R> {
        let (orig_len, initial_used, expanded_len) =
            self.inner.edit_grow_prep(meta::<A>(), payer)?;
        let res = {
            let mut g = self.inner.view.try_borrow_mut()?;
            run(&mut g, initial_used)
        };
        match res {
            Err(e) => {
                if expanded_len != orig_len {
                    self.inner.edit_grow_rollback_cold(orig_len, expanded_len);
                }
                Err(e)
            }
            Ok((out, new_used, new_gen)) => {
                self.inner.expected_tail = make_tail(new_gen);
                self.inner
                    .edit_grow_settle_cold(orig_len, expanded_len, new_used, payer)?;
                Ok(out)
            }
        }
    }

    /// Ensures at least `spare` unused bytes beyond `used_len`, eagerly validating `payer`
    /// even on a spare hit (`Payer::Prepaid` is a `0 CU` fast path).
    #[inline(always)]
    pub fn reserve(&mut self, spare: u32, payer: Payer<'_>) -> Res {
        if matches!(payer, Payer::Prepaid) && !is_fixed::<A>() {
            return self.inner.reserve_prepaid(spare);
        }
        self.inner.reserve(meta::<A>(), spare, payer)
    }

    /// Shrinks account length to `used_len`.
    ///
    /// - `None`: shrinks without calling `Rent::get()`, returning `Ok(0)`.
    /// - `Some(recipient)`: computes the Verus-verified 2-band capped refund,
    ///   leaving surplus SOL and CPI deposits untouched, keeping recipient rent-exempt,
    ///   and returning the exact lamports transferred.
    #[inline(always)]
    pub fn trim(&mut self, refund_to: Option<&mut View>) -> Res<u64> {
        match refund_to {
            None => self.inner.trim_no_refund(),
            Some(recipient) => self.inner.trim_with_refund(recipient),
        }
    }

    /// Consumes this handle and atomically migrates the account in place from `A` to `New`
    /// via Verus-verified [`crate::transform::migrate`], growing via `payer` if `New` has a
    /// larger fixed prefix.
    #[inline]
    pub fn migrate<New: Account>(
        mut self,
        payer: Payer<'_>,
        map: impl FnOnce(A::Prefix) -> crate::Result<New::Prefix>,
    ) -> Res<Handle<'a, New>> {
        self.inner.migrate_grow(
            meta::<A>(),
            A::FIXED_PREFIX_LEN,
            New::FIXED_PREFIX_LEN,
            payer,
        )?;
        let next_gen = {
            let mut g = self.inner.view.try_borrow_mut()?;
            crate::transform::migrate::<A, New>(&mut g, map)?;
            u16::from_le_bytes([g[14], g[15]])
        };
        self.inner.expected_tail = make_tail(next_gen);
        Ok(Handle {
            inner: self.inner,
            _marker: PhantomData,
        })
    }

    /// Consumes this handle, writes the permanent `[0xFF; 8]` tombstone + `FLAG_CLOSED`,
    /// zero-fills payload bytes, transfers all lamports to `recipient`, and closes the account.
    #[inline(always)]
    pub fn close(mut self, recipient: &mut View) -> Res {
        self.inner.close(meta::<A>(), recipient)
    }

    /// Consumes this handle, writes the permanent 16-byte `[0xFF; 8]` + `FLAG_CLOSED` tombstone,
    /// shrinks data to 16 bytes (preventing re-initialization forever), and refunds excess lamports
    /// above the 16-byte rent-exempt minimum to `recipient`.
    #[inline(always)]
    pub fn tombstone(mut self, recipient: &mut View) -> Res<u64> {
        self.inner.tombstone(meta::<A>(), recipient)
    }
}

/// Creates a new Solana account, initializes its 16-byte Blubber header + payload atomically,
/// and returns a persistent [`Handle<'a, A>`].
///
/// - `pda_seeds = None`: requires `state` itself to be a transaction signer.
/// - `pda_seeds = Some(seeds)`: derives the canonical PDA for `seeds` under `owner` and signs the CPI.
pub fn create<'a, A: Account>(
    state: &'a mut View,
    owner: &'a Address,
    payer: Payer<'_>,
    reserve: u32,
    pda_seeds: Option<&[&[u8]]>,
    init: A::Init<'_>,
) -> Res<Handle<'a, A>> {
    let (d, m, f) = (&A::DISCRIMINATOR, A::MIN_ACCOUNT_LEN, is_fixed::<A>());
    let ok_d = *d != envelope::UNINIT_DISCRIMINATOR && *d != envelope::TOMBSTONE_DISCRIMINATOR;
    ensure(ok_d && m >= HDR_LEN, Ek::InvalidSchema)?;
    let space = rent_math::check_create_space(A::measure(&init)?, reserve, f)?;
    let used = space - reserve;
    ensure(used >= m && (!f || used == m), Ek::UsedLength)?;
    create_account_cpi(state, owner, space, payer, pda_seeds)?;
    {
        let mut g = state.try_borrow_mut()?;
        let payload = ok_or(g.get_mut(HDR_LEN as usize..used as usize), Ek::UsedLength)?;
        A::encode(&init, payload)?;
        envelope::init_header(&mut g, d, used, m, f)?;
    }
    Ok(Handle::new(
        state,
        owner,
        space,
        MAX_PERMITTED_DATA_INCREASE as u32,
        make_tail(0),
    ))
}

/// Authenticates owner/liveness/writability/envelope, runs mandatory `auth` on an `O(1)` view,
/// and returns a persistent [`Handle<'a, A>`].
///
/// Uses `try_borrow_mut()` so LLVM GVN+DSE folds `open + edit` to `116 CU`.
#[inline(always)]
pub fn open<'a, A: Account>(
    state: &'a mut View,
    owner: &'a Address,
    auth: impl FnOnce(A::Ref<'_>) -> Res,
) -> Res<Handle<'a, A>> {
    ensure(state.owned_by(owner), Ek::WrongOwner)?;
    ensure(!state.executable(), Ek::Unauthorized)?;
    ensure(state.lamports() != 0, Ek::Closed)?;
    ensure(state.is_writable(), Ek::NotWritable)?;
    let g = state.try_borrow_mut()?;
    ensure(g.len() <= MAX_ACCOUNT_DATA_LEN, Ek::Capacity)?;
    let hdr = crate::schema::parse_header_fast::<A>(&g)?;
    let payload_end = if is_fixed::<A>() {
        A::MIN_ACCOUNT_LEN as usize
    } else {
        hdr.used_len as usize
    };
    let view = A::open_ref(&g[HDR_LEN as usize..payload_end], HDR_LEN)?;
    auth(view)?;
    let cur_len = g.len() as u32;
    let tail = u32::from_le_bytes([g[12], g[13], g[14], g[15]]);
    drop(g);
    let ceiling = cur_len
        .saturating_add(MAX_PERMITTED_DATA_INCREASE as u32)
        .min(MAX_ACCOUNT_DATA_LEN as u32);
    Ok(Handle::new(state, owner, cur_len, ceiling, tail))
}

/// Opens an `O(1)` read-only view over a Blubber account without requiring writability.
#[inline(always)]
pub fn read<A: Account, R>(
    state: &View,
    owner: &Address,
    f: impl FnOnce(A::Ref<'_>) -> Res<R>,
) -> Res<R> {
    authenticate(state, owner)?;
    f(A::open(&state.try_borrow()?)?)
}

/// Performs full `O(n)` recursive validation of a Blubber account's envelope and payload.
#[inline(never)]
pub fn verify<A: Account>(state: &View, owner: &Address) -> Res {
    authenticate(state, owner)?;
    A::verify(&state.try_borrow()?).map_err(Pe::from)
}

mod sealed {
    pub trait Sealed {}
}

/// Sealed set of `1..=4` heterogeneous mutable [`Handle`]s locked across a CPI via [`cpi_locked`].
pub trait CpiLockSet<const N: usize>: sealed::Sealed {
    #[doc(hidden)]
    type Locks;
    #[doc(hidden)]
    fn addresses(&self) -> [&Address; N];
    #[doc(hidden)]
    fn views(&self) -> [&View; N];
    #[doc(hidden)]
    fn lock_all(&mut self) -> Res<Self::Locks>;
    #[doc(hidden)]
    fn preflight_unlock_all(&self, locks: &Self::Locks) -> Res;
    #[doc(hidden)]
    fn unlock_all(&mut self, locks: Self::Locks) -> Res;
}

#[inline(always)]
fn lock_handle<A: Account>(h: &mut Handle<'_, A>) -> Res<CpiLock<A>> {
    let (used, edit_gen) = h.inner.lock_cpi(meta::<A>())?;
    Ok(CpiLock::from_parts(used, edit_gen))
}

#[inline(always)]
fn preflight_handle_unlock<A: Account>(h: &Handle<'_, A>, lock: &CpiLock<A>) -> Res {
    let (used, edit_gen) = lock.parts();
    h.inner.preflight_unlock_cpi(meta::<A>(), used, edit_gen)
}

#[inline(always)]
fn unlock_handle<A: Account>(h: &mut Handle<'_, A>, lock: CpiLock<A>) -> Res {
    let (used, edit_gen) = lock.parts();
    h.inner.unlock_cpi(meta::<A>(), used, edit_gen)
}

impl<A: Account> sealed::Sealed for &mut Handle<'_, A> {}
impl<A: Account> CpiLockSet<1> for &mut Handle<'_, A> {
    type Locks = CpiLock<A>;
    #[inline(always)]
    fn addresses(&self) -> [&Address; 1] {
        [self.inner.view.address()]
    }
    #[inline(always)]
    fn views(&self) -> [&View; 1] {
        [&*self.inner.view]
    }
    #[inline]
    fn lock_all(&mut self) -> Res<Self::Locks> {
        lock_handle(self)
    }
    #[inline]
    fn preflight_unlock_all(&self, lock: &Self::Locks) -> Res {
        preflight_handle_unlock(self, lock)
    }
    #[inline]
    fn unlock_all(&mut self, lock: Self::Locks) -> Res {
        unlock_handle(self, lock)
    }
}

macro_rules! cpi_lock_step {
    ($self:ident, [], $ret:expr, [$(($li:tt, $lv:ident)),*]) => {
        Ok($ret)
    };
    ($self:ident, [($idx:tt, $var:ident) $(, $rest:tt)*], $ret:expr, [$(($li:tt, $lv:ident)),*]) => {
        match lock_handle($self.$idx) {
            Ok($var) => cpi_lock_step!($self, [$($rest),*], $ret, [($idx, $var) $(, ($li, $lv))*]),
            Err(e) => {
                $(let _ = unlock_handle($self.$li, $lv);)*
                Err(e)
            }
        }
    };
}

macro_rules! impl_cpi_lock_tuple {
    ($n:literal; $(($ty:ident, $idx:tt, $var:ident)),+) => {
        impl<$($ty: Account),+> sealed::Sealed for ($(&mut Handle<'_, $ty>),+) {}
        impl<$($ty: Account),+> CpiLockSet<$n> for ($(&mut Handle<'_, $ty>),+) {
            type Locks = ($(CpiLock<$ty>),+);
            #[inline(always)]
            fn addresses(&self) -> [&Address; $n] {
                [$(self.$idx.inner.view.address()),+]
            }
            #[inline(always)]
            fn views(&self) -> [&View; $n] {
                [$(&*self.$idx.inner.view),+]
            }
            #[inline]
            fn lock_all(&mut self) -> Res<Self::Locks> {
                cpi_lock_step!(self, [$(($idx, $var)),+], ($($var),+), [])
            }
            #[inline]
            fn preflight_unlock_all(&self, locks: &Self::Locks) -> Res {
                $(preflight_handle_unlock(self.$idx, &locks.$idx)?;)+
                Ok(())
            }
            #[inline]
            fn unlock_all(&mut self, locks: Self::Locks) -> Res {
                $(unlock_handle(self.$idx, locks.$idx)?;)+
                Ok(())
            }
        }
    };
}

impl_cpi_lock_tuple!(2; (A, 0, la), (B, 1, lb));
impl_cpi_lock_tuple!(3; (A, 0, la), (B, 1, lb), (C, 2, lc));
impl_cpi_lock_tuple!(4; (A, 0, la), (B, 1, lb), (C, 2, lc), (D, 3, ld));

/// Arms `FLAG_CPI_LOCK` on `1..=4` pairwise-distinct [`Handle`]s, drops all data borrows,
/// executes `f` with concrete `[&View; N]`, and runs a 2-phase fail-closed `O(1)` unlock.
///
/// If any locked account was tampered with during `f`, ZERO locks are cleared (all remain
/// fail-closed locked) and the tamper error overrides `f`'s return value.
#[inline]
pub fn cpi_locked<const N: usize, S: CpiLockSet<N>, R>(
    mut handles: S,
    f: impl FnOnce([&View; N]) -> Res<R>,
) -> Res<R> {
    guard::require_distinct(&handles.addresses())?;
    let locks = handles.lock_all()?;
    let cpi_res = f(handles.views());
    handles.preflight_unlock_all(&locks)?;
    handles.unlock_all(locks)?;
    cpi_res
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

// ============================================================================
// Internal non-generic cold helpers (stack- & CU-friendly)
// ============================================================================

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
fn check_writable_non_sys(a: &View) -> Res {
    let is_sys = address_eq(a.address(), &pinocchio_system::ID);
    ensure(!is_sys, Ek::DuplicateAccount)?;
    ensure(a.is_writable(), Ek::NotWritable)?;
    ensure(!a.executable(), Ek::Unauthorized)?;
    a.check_borrow_mut()
}

#[inline(always)]
fn check_funding(s: &View, o: &Address, payer: Payer<'_>) -> Res {
    let Some((from, sys, seeds)) = payer.parts() else {
        return Ok(());
    };
    check_funding_cold(s, o, from, sys, seeds)
}

#[inline(never)]
fn check_funding_cold(
    s: &View,
    o: &Address,
    from: &View,
    sys: &View,
    seeds: Option<&[&[u8]]>,
) -> Res {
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

#[inline(never)]
fn pack_seeds<'a>(s: &[&'a [u8]], bump: Option<&'a [u8; 1]>) -> Res<SeedBuf<'a>> {
    let n = s.len();
    let total = n.saturating_add(usize::from(bump.is_some()));
    if total > MAX_SEEDS {
        return Err(Pe::InvalidSeeds);
    }
    let mut out = core::array::from_fn(|_| Seed::from(&[][..]));
    let mut i = 0;
    while i < n {
        out[i] = Seed::from(s[i]);
        i += 1;
    }
    if let Some(b) = bump {
        out[n] = Seed::from(b.as_slice());
    }
    Ok((out, total))
}

fn rent_deficit(s: &View, len: usize, p: Payer<'_>) -> Res<u64> {
    let rent = Rent::get()?;
    let deficit = rent.try_minimum_balance(len)?.saturating_sub(s.lamports());
    if deficit > 0 {
        let (from, _, _) = ok_or(p.parts(), Ek::RentShortfall)?;
        let min = rent.try_minimum_balance(from.data_len())?;
        rent_math::check_payer_post_balance(from.lamports(), deficit, min)?;
    }
    Ok(deficit)
}

#[cold]
#[inline(never)]
fn transfer_signed(from: &View, to: &View, lamports: u64, seeds: &[&[u8]]) -> Res {
    let (buf, len) = pack_seeds(seeds, None)?;
    Transfer { from, to, lamports }.invoke_signed(&[Signer::from(&buf[..len])])
}

#[inline(never)]
fn resize_up_with_fallback(view: &mut View, cur: u32, ceiling: u32) -> Res<u32> {
    if ceiling <= cur {
        return Ok(cur);
    }
    match view.resize(ceiling as usize) {
        Ok(()) => Ok(ceiling),
        Err(Pe::InvalidRealloc) => {
            let (mut lo, mut hi) = (cur, ceiling);
            while lo < hi {
                let mid = lo + (hi - lo).div_ceil(2);
                match view.resize(mid as usize) {
                    Ok(()) => lo = mid,
                    Err(Pe::InvalidRealloc) => hi = mid - 1,
                    Err(e) => return Err(e),
                }
            }
            if view.data_len() != lo as usize {
                view.resize(lo as usize)?;
            }
            Ok(lo)
        }
        Err(e) => Err(e),
    }
}

#[inline(always)]
fn resize_exact_checked(view: &mut View, target: u32) -> Res {
    view.resize(target as usize).map_err(|e| {
        if e == Pe::InvalidRealloc {
            err(Ek::GrowthLimit)
        } else {
            e
        }
    })
}

#[inline(always)]
fn invoke_rent_transfer(p: Payer<'_>, to: &View, lamports: u64) -> Res {
    let (from, _, seeds) = ok_or(p.parts(), Ek::RentShortfall)?;
    match seeds {
        Some(sd) => transfer_signed(from, to, lamports, sd),
        None => Transfer { from, to, lamports }.invoke(),
    }
}

#[inline(never)]
fn fund_growth(to: &mut View, target: u32, p: Payer<'_>) -> Res<u64> {
    if matches!(p, Payer::Prepaid) {
        return Ok(0);
    }
    let lamports = rent_deficit(to, target as usize, p)?;
    if lamports == 0 {
        return Ok(0);
    }
    invoke_rent_transfer(p, to, lamports)?;
    Ok(lamports)
}

#[inline(never)]
fn grow_and_fund_exact(to: &mut View, cur: u32, target: u32, p: Payer<'_>) -> Res<u64> {
    if matches!(p, Payer::Prepaid) {
        resize_exact_checked(to, target)?;
        return Ok(0);
    }
    let lamports = rent_deficit(to, target as usize, p)?;
    resize_exact_checked(to, target)?;
    if lamports == 0 {
        return Ok(0);
    }
    let res = invoke_rent_transfer(p, to, lamports);
    if res.is_err() {
        let _ = to.resize(cur as usize);
    }
    res.map(|()| lamports)
}

#[inline(always)]
fn check_latch_min(bytes: &[u8], expected_len: u32, expected_tail: u32, min_len: u32) -> Res<u32> {
    ensure(bytes.len() == expected_len as usize, Ek::UsedLength)?;
    let min = if min_len > HDR_LEN { min_len } else { HDR_LEN };
    ensure(bytes.len() >= min as usize, Ek::Truncated)?;
    let Some((hdr, _)) = bytes.split_first_chunk::<16>() else {
        return Err(err(Ek::Truncated));
    };
    let tail = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
    ensure(tail == expected_tail, Ek::CpiLocked)?;
    let used = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
    ensure(used >= min && used <= expected_len, Ek::UsedLength)?;
    Ok(used)
}

#[inline(always)]
fn check_latch(bytes: &[u8], expected_len: u32, expected_tail: u32) -> Res<u32> {
    check_latch_min(bytes, expected_len, expected_tail, HDR_LEN)
}

#[inline(never)]
fn check_header_slice(
    bytes: &[u8],
    expected_len: u32,
    expected_tail: u32,
    m: &AccountMeta,
) -> Res<u32> {
    ensure(bytes.len() == expected_len as usize, Ek::UsedLength)?;
    let hdr = envelope::parse_header_fast(bytes, m.disc, m.min_len, m.fixed)?;
    ensure(make_tail(hdr.edit_gen) == expected_tail, Ek::CpiLocked)?;
    Ok(hdr.used_len)
}

impl HandleInner<'_> {
    #[inline(always)]
    fn check_latch_mut(&mut self) -> Res<u32> {
        let g = self.view.try_borrow_mut()?;
        check_latch(&g, self.expected_len, self.expected_tail)
    }

    #[inline(always)]
    fn check_header(&mut self, m: &AccountMeta) -> Res<u32> {
        let g = self.view.try_borrow_mut()?;
        check_header_slice(&g, self.expected_len, self.expected_tail, m)
    }

    #[cold]
    #[inline(never)]
    fn bump_gen(&mut self) -> Res {
        let next_gen = {
            let mut g = self.view.try_borrow_mut()?;
            envelope::bump_edit_gen(&mut g)?
        };
        self.expected_tail = make_tail(next_gen);
        Ok(())
    }

    #[inline(always)]
    fn reserve_prepaid(&mut self, spare: u32) -> Res {
        let cur = self.expected_len;
        let used = self.check_latch_mut()?;
        let Some(target) =
            rent_math::check_spare_growth(cur, used, spare, false, self.resize_ceiling)?
        else {
            return Ok(());
        };
        resize_exact_checked(self.view, target)?;
        self.expected_len = target;
        self.bump_gen()
    }

    #[inline(never)]
    fn edit_grow_prep(&mut self, m: &AccountMeta, payer: Payer<'_>) -> Res<(u32, u32, u32)> {
        check_funding(self.view, self.owner, payer)?;
        let initial_used = self.check_latch_mut()?;
        let orig_len = self.expected_len;
        let expanded_len = if !m.fixed && orig_len < self.resize_ceiling {
            let actual = resize_up_with_fallback(self.view, orig_len, self.resize_ceiling)?;
            self.resize_ceiling = actual;
            actual
        } else {
            orig_len
        };
        Ok((orig_len, initial_used, expanded_len))
    }

    #[cold]
    #[inline(never)]
    fn edit_grow_rollback_cold(&mut self, orig_len: u32, expanded_len: u32) {
        let dirty_used = self
            .view
            .try_borrow_mut()
            .ok()
            .filter(|g| g.len() >= HDR_LEN as usize)
            .map_or(orig_len, |g| u32::from_le_bytes([g[8], g[9], g[10], g[11]]));
        let restore = orig_len.max(dirty_used).min(expanded_len);
        let _ = self.view.resize(restore as usize);
        self.expected_len = self.view.data_len() as u32;
        if self.expected_len != orig_len {
            let _ = self.bump_gen();
        }
    }

    #[inline(never)]
    fn edit_grow_settle_cold(
        &mut self,
        orig_len: u32,
        expanded_len: u32,
        new_used: u32,
        payer: Payer<'_>,
    ) -> Res {
        let final_len = orig_len.max(new_used);
        if final_len != expanded_len {
            if let Err(e) = self.view.resize(final_len as usize) {
                self.expected_len = self.view.data_len() as u32;
                return Err(e);
            }
        }
        self.expected_len = final_len;
        if final_len > orig_len {
            let transferred = fund_growth(self.view, final_len, payer)?;
            self.funded_lamports = self.funded_lamports.saturating_add(transferred);
        }
        Ok(())
    }

    #[inline(never)]
    fn reserve(&mut self, m: &AccountMeta, spare: u32, payer: Payer<'_>) -> Res {
        check_funding(self.view, self.owner, payer)?;
        let cur = self.expected_len;
        let used = self.check_latch_mut()?;
        let Some(target) =
            rent_math::check_spare_growth(cur, used, spare, m.fixed, self.resize_ceiling)?
        else {
            return Ok(());
        };
        let transferred = grow_and_fund_exact(self.view, cur, target, payer)?;
        self.funded_lamports = self.funded_lamports.saturating_add(transferred);
        self.expected_len = target;
        self.bump_gen()
    }

    #[inline(never)]
    fn trim_no_refund(&mut self) -> Res<u64> {
        let cur = self.expected_len;
        let used = self.check_latch_mut()?;
        if used < cur {
            self.view.resize(used as usize)?;
            self.expected_len = used;
            if used <= self.initial_len {
                self.initial_len = used;
                self.funded_lamports = 0;
            }
            self.bump_gen()?;
        }
        Ok(0)
    }

    #[inline(never)]
    fn trim_with_refund(&mut self, recipient: &mut View) -> Res<u64> {
        let cur = self.expected_len;
        let used = self.check_latch_mut()?;
        check_distinct(self.view, recipient)?;
        check_writable_non_sys(recipient)?;
        if used >= cur {
            if used <= self.initial_len {
                self.funded_lamports = 0;
            }
            return Ok(0);
        }
        let rent = Rent::get()?;
        let new_min = rent.try_minimum_balance(used as usize)?;
        let old_min = rent.try_minimum_balance(cur as usize)?;
        let wm_min = if self.initial_len == cur {
            old_min
        } else {
            rent.try_minimum_balance(self.initial_len as usize)?
        };
        let r_min = rent.try_minimum_balance(recipient.data_len())?;
        let plan = rent_math::decide_trim_refund_capped(
            self.view.lamports(),
            new_min,
            old_min,
            wm_min,
            self.funded_lamports,
            recipient.lamports(),
            r_min,
        )?;
        self.view.resize(used as usize)?;
        self.expected_len = used;
        let lowered_watermark = used <= self.initial_len;
        if lowered_watermark {
            self.initial_len = used;
        }
        self.bump_gen()?;
        match plan {
            TrimRefundPlan::NoTransfer => {
                if lowered_watermark {
                    self.funded_lamports = 0;
                }
                Ok(0)
            }
            TrimRefundPlan::Transfer {
                amount,
                state_lamports,
                recipient_lamports,
                new_funded_lamports,
            } => {
                self.view.set_lamports(state_lamports);
                recipient.set_lamports(recipient_lamports);
                self.funded_lamports = new_funded_lamports;
                Ok(amount)
            }
        }
    }

    #[inline(never)]
    fn migrate_grow(
        &mut self,
        m: &AccountMeta,
        old_prefix: usize,
        new_prefix: usize,
        payer: Payer<'_>,
    ) -> Res {
        check_funding(self.view, self.owner, payer)?;
        let cur = self.expected_len;
        let used = self.check_header(m)?;
        let extra = new_prefix.saturating_sub(old_prefix);
        let needed = ok_or(
            used.checked_add(ok_or(u32::try_from(extra).ok(), Ek::ArithmeticOverflow)?),
            Ek::ArithmeticOverflow,
        )?;
        if needed > cur {
            ensure(needed <= MAX_ACCOUNT_DATA_LEN as u32, Ek::Capacity)?;
            ensure(needed <= self.resize_ceiling, Ek::GrowthLimit)?;
            ensure(
                needed - cur <= MAX_PERMITTED_DATA_INCREASE as u32,
                Ek::GrowthLimit,
            )?;
            let transferred = grow_and_fund_exact(self.view, cur, needed, payer)?;
            self.funded_lamports = self.funded_lamports.saturating_add(transferred);
            self.expected_len = needed;
        }
        Ok(())
    }

    #[inline(never)]
    fn lock_cpi(&mut self, m: &AccountMeta) -> Res<(u32, u16)> {
        let mut g = self.view.try_borrow_mut()?;
        let used = check_header_slice(&g, self.expected_len, self.expected_tail, m)?;
        envelope::set_cpi_lock(&mut g, m.disc, m.min_len, m.fixed)?;
        Ok((used, (self.expected_tail >> 16) as u16))
    }

    #[inline(never)]
    fn preflight_unlock_cpi(&self, m: &AccountMeta, expected_used: u32, expected_gen: u16) -> Res {
        check_writable_auth_no_borrow(self.view, self.owner)?;
        let g = self.view.try_borrow()?;
        ensure(g.len() == self.expected_len as usize, Ek::UsedLength)?;
        let hdr = envelope::parse_cpi_locked_header(&g, m.disc, m.min_len, m.fixed)?;
        ensure(hdr.used_len == expected_used, Ek::UsedLength)?;
        ensure(hdr.edit_gen == expected_gen, Ek::InvalidFlags)
    }

    #[inline(never)]
    fn unlock_cpi(&mut self, m: &AccountMeta, expected_used: u32, expected_gen: u16) -> Res {
        let mut g = self.view.try_borrow_mut()?;
        let hdr = envelope::parse_cpi_locked_header(&g, m.disc, m.min_len, m.fixed)?;
        ensure(hdr.used_len == expected_used, Ek::UsedLength)?;
        ensure(hdr.edit_gen == expected_gen, Ek::InvalidFlags)?;
        envelope::unlock_cpi_checked(&mut g, m.disc, m.min_len, m.fixed)?;
        Ok(())
    }

    #[inline(never)]
    fn close(&mut self, m: &AccountMeta, r: &mut View) -> Res {
        check_distinct(self.view, r)?;
        check_writable_non_sys(r)?;
        let _ = self.check_header(m)?;
        let next = ok_or(
            r.lamports().checked_add(self.view.lamports()),
            Ek::ArithmeticOverflow,
        )?;
        let ok = next == 0 || next >= Rent::get()?.try_minimum_balance(r.data_len())?;
        ensure(ok, Ek::RentShortfall)?;
        envelope::tombstone_in_place(&mut self.view.try_borrow_mut()?, m.disc, m.min_len, m.fixed)?;
        self.view.set_lamports(0);
        r.set_lamports(next);
        self.view.close()
    }

    #[inline(never)]
    fn tombstone(&mut self, m: &AccountMeta, r: &mut View) -> Res<u64> {
        check_distinct(self.view, r)?;
        check_writable_non_sys(r)?;
        let _ = self.check_header(m)?;
        let rent = Rent::get()?;
        let tomb_min = rent.try_minimum_balance(HDR_LEN as usize)?;
        let r_min = rent.try_minimum_balance(r.data_len())?;
        let surplus = ok_or(
            self.view.lamports().checked_sub(tomb_min),
            Ek::RentShortfall,
        )?;
        let next_r = ok_or(r.lamports().checked_add(surplus), Ek::ArithmeticOverflow)?;
        if surplus > 0 {
            ensure(next_r >= r_min, Ek::RentShortfall)?;
        }
        envelope::tombstone_in_place(&mut self.view.try_borrow_mut()?, m.disc, m.min_len, m.fixed)?;
        if self.expected_len > HDR_LEN {
            self.view.resize(HDR_LEN as usize)?;
        }
        if surplus > 0 {
            self.view.set_lamports(tomb_min);
            r.set_lamports(next_r);
        }
        Ok(surplus)
    }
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
        let (first_buf, first_len) = pack_seeds(first.0, first.1)?;
        match second {
            Some(second_seeds) => self.invoke_dual_pda(&first_buf[..first_len], second_seeds),
            None => self.invoke(&[Signer::from(&first_buf[..first_len])]),
        }
    }

    #[cold]
    #[inline(never)]
    fn invoke_dual_pda(&self, first: &[Seed], second: &[&[u8]]) -> Res {
        let (second_buf, second_len) = pack_seeds(second, None)?;
        self.invoke(&[Signer::from(first), Signer::from(&second_buf[..second_len])])
    }
}

#[inline(never)]
fn create_account_cpi(
    s: &View,
    o: &Address,
    sp: u32,
    p: Payer<'_>,
    pda_seeds: Option<&[&[u8]]>,
) -> Res {
    check_funding(s, o, p)?;
    check_writable_non_sys(s)?;
    let fresh = s.owned_by(&pinocchio_system::ID) && s.is_data_empty();
    ensure(fresh, Ek::AlreadyInitialized)?;
    rent_math::check_creation_space(sp)?;
    let mut bump = [0u8; 1];
    let state_s: Option<PdaSigner<'_>> = match pda_seeds {
        None => {
            guard::require_signer(s)?;
            None
        }
        Some(seeds) => {
            bump[0] = guard::require_canonical_pda(s.address(), o, seeds)?;
            Some((seeds, Some(&bump)))
        }
    };
    let lam = rent_deficit(s, sp as usize, p)?;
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
