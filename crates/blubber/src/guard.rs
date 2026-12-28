//! Built-in `#![no_std]` security guards and exact instruction parsing for Pinocchio programs.
//!
//! Blubber checks ownership, non-executable state, liveness, writability, borrow safety,
//! discriminators, rent exemption and safe closing on every account operation. This module
//! covers the remaining handler checks: signers, authorities, duplicate accounts, CPI program
//! IDs, PDAs, raw SPL Token / Token-2022 accounts, and exact instruction decoding.

use crate::{Error, ErrorKind as Ek};
use ::pinocchio::address::{address_eq, MAX_SEEDS};
use ::pinocchio::{error::ProgramError as Pe, AccountView, Address};

type Res<T = ()> = Result<T, Pe>;

/// Byte length of a classic SPL Token (and Token-2022 base-layout) token account.
pub const SPL_TOKEN_ACCOUNT_LEN: usize = 165;

const TOKEN_2022_ACCOUNT_TYPE: u8 = 2;
const BAD_IX: Pe = Pe::InvalidInstructionData;
const BAD_ACC: Pe = Pe::InvalidAccountData;

fn err(kind: Ek) -> Pe {
    Error::new(kind, Error::NO_OFFSET).into()
}

fn check(cond: bool, e: Pe) -> Res {
    cond.then_some(()).ok_or(e)
}

/// Verify that `account` signed the transaction and return its address.
pub fn require_signer(account: &AccountView) -> Res<&Address> {
    check(account.is_signer(), Pe::MissingRequiredSignature)?;
    Ok(account.address())
}

/// Verify that `account` is writable.
pub fn require_writable(account: &AccountView) -> Res {
    check(account.is_writable(), err(Ek::NotWritable))
}

/// Verify that `account` is both a signer and writable, returning its address.
pub fn require_signer_writable(account: &AccountView) -> Res<&Address> {
    let addr = require_signer(account)?;
    require_writable(account)?;
    Ok(addr)
}

/// Verify that a stored authority `expected` matches a verified signer address `actual`.
pub fn require_authority(expected: Address, actual: &Address) -> Res {
    check(address_eq(&expected, actual), err(Ek::Unauthorized))
}

/// Reject passing the same account in two distinct roles.
pub fn require_distinct(a: &AccountView, b: &AccountView) -> Res {
    let dup = address_eq(a.address(), b.address());
    check(!dup, err(Ek::DuplicateAccount))
}

/// Reject any duplicate address across `accounts`.
pub fn require_all_distinct(mut accounts: &[&AccountView]) -> Res {
    while let Some((first, rest)) = accounts.split_first() {
        for other in rest {
            require_distinct(first, other)?;
        }
        accounts = rest;
    }
    Ok(())
}

/// Verify that `account` is the expected executable CPI target program.
pub fn require_program(account: &AccountView, expected: &Address) -> Res {
    let ok = address_eq(account.address(), expected) && account.executable();
    check(ok, Pe::IncorrectProgramId)
}

/// Verify that `account` is the executable Solana System Program.
pub fn require_system_program(account: &AccountView) -> Res {
    require_program(account, &pinocchio_system::ID)
}

/// Verify that `actual` matches the PDA derived from complete `seeds` (including bump).
#[inline(never)]
pub(crate) fn verify_pda_address(actual: &Address, pid: &Address, seeds: &[&[u8]]) -> Res {
    let exp = Address::create_program_address(seeds, pid).map_err(|_| Pe::InvalidSeeds)?;
    check(address_eq(actual, &exp), Pe::InvalidSeeds)
}

/// Verify that `actual` matches the PDA derived from `seeds` and `bump` under `program_id`.
#[inline(never)]
pub fn require_pda_address_with_bump(a: &Address, pid: &Address, s: &[&[u8]], bump: u8) -> Res {
    check(s.len() < MAX_SEEDS, Pe::InvalidSeeds)?;
    let b = [bump];
    let mut full: [&[u8]; MAX_SEEDS] = [&[]; MAX_SEEDS];
    full[..s.len()].copy_from_slice(s);
    full[s.len()] = &b;
    verify_pda_address(a, pid, &full[..=s.len()])
}

/// Verify that `account` matches the PDA derived from `seeds` and `bump` under `program_id`.
#[inline(never)]
pub fn require_pda_with_bump(acc: &AccountView, pid: &Address, s: &[&[u8]], bump: u8) -> Res {
    require_pda_address_with_bump(acc.address(), pid, s, bump)
}

/// Derive the canonical PDA for `seeds` under `program_id`, verify `actual` matches, and
/// return the canonical bump.
#[inline(never)]
pub fn require_canonical_pda_address(a: &Address, pid: &Address, s: &[&[u8]]) -> Res<u8> {
    let (exp, bump) = Address::try_find_program_address(s, pid).ok_or(Pe::InvalidSeeds)?;
    check(address_eq(a, &exp), Pe::InvalidSeeds)?;
    Ok(bump)
}

/// Derive the canonical PDA for `seeds` under `program_id`, verify `account` matches, and
/// return the canonical bump.
#[inline(never)]
pub fn require_canonical_pda(acc: &AccountView, pid: &Address, s: &[&[u8]]) -> Res<u8> {
    require_canonical_pda_address(acc.address(), pid, s)
}

/// Validate raw classic SPL Token (`len == 165`) or Token-2022 extended
/// (`len > 165 && data[165] == 2`, `AccountType::Account`) account bytes and return `amount`.
pub fn parse_spl_token_account_bytes(d: &[u8], m: &Address, o: Option<&Address>) -> Res<u64> {
    let (base, ext) = d
        .split_first_chunk::<SPL_TOKEN_ACCOUNT_LEN>()
        .ok_or(BAD_ACC)?;
    // Base layout: [mint: 0..32][owner: 32..64][amount: 64..72]...[state: 108] (1 = Initialized).
    check(
        (ext.is_empty() || ext[0] == TOKEN_2022_ACCOUNT_TYPE) && base[108] == 1,
        BAD_ACC,
    )?;
    let mut c = IxCursor::new(base);
    let (Ok(mint), Ok(owner), Ok(amt)) = (c.take_address(), c.take_address(), c.take_u64()) else {
        return Err(BAD_ACC);
    };
    check(address_eq(&mint, m), BAD_ACC)?;
    if let Some(exp) = o {
        require_authority(owner, exp)?;
    }
    Ok(amt)
}

/// Verify a classic SPL Token or Token-2022 token account and return its token `amount`.
#[inline(never)]
pub fn check_spl_token_account(
    acc: &AccountView,
    prog: &Address,
    mint: &Address,
    owner: Option<&Address>,
) -> Res<u64> {
    check(acc.owned_by(prog), Pe::IllegalOwner)?;
    let data = acc.try_borrow().map_err(|_| Pe::AccountBorrowFailed)?;
    parse_spl_token_account_bytes(&data, mint, owner)
}

/// Zero-copy, exact-length cursor for decoding little-endian instruction payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IxCursor<'a> {
    rest: &'a [u8],
}

macro_rules! impl_take_le {
    ($($(#[$doc:meta])+ $name:ident => $ty:ty,)+) => {$(
        $(#[$doc])+
        pub fn $name(&mut self) -> Res<$ty> {
            Ok(<$ty>::from_le_bytes(self.take_array::<{ core::mem::size_of::<$ty>() }>()?))
        }
    )+};
}

impl<'a> IxCursor<'a> {
    /// Create a new cursor over `data`.
    pub const fn new(data: &'a [u8]) -> Self {
        Self { rest: data }
    }

    /// Return the remaining unread bytes.
    pub const fn remaining(&self) -> &'a [u8] {
        self.rest
    }

    /// Return `true` when no unread bytes remain.
    pub const fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    fn atomic<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        let saved = self.rest;
        f(self).inspect_err(|_| self.rest = saved)
    }

    /// Read an exact `N`-byte array from the cursor.
    pub fn take_array<const N: usize>(&mut self) -> Res<[u8; N]> {
        let (head, tail) = self.rest.split_first_chunk::<N>().ok_or(BAD_IX)?;
        self.rest = tail;
        Ok(*head)
    }

    /// Read an exact `len`-byte slice from the cursor.
    pub fn take_bytes(&mut self, len: usize) -> Res<&'a [u8]> {
        let (head, tail) = self.rest.split_at_checked(len).ok_or(BAD_IX)?;
        self.rest = tail;
        Ok(head)
    }

    impl_take_le! {
        /// Read a `u8`.
        take_u8 => u8,
        /// Read a little-endian `u16`.
        take_u16 => u16,
        /// Read a little-endian `u32`.
        take_u32 => u32,
        /// Read a little-endian `u64`.
        take_u64 => u64,
        /// Read a little-endian `u128`.
        take_u128 => u128,
        /// Read a little-endian `i64`.
        take_i64 => i64,
    }

    /// Read a canonical boolean byte (`0` = `false`, `1` = `true`), rejecting any other byte.
    pub fn take_bool(&mut self) -> Res<bool> {
        let (&b, tail) = self.rest.split_first().ok_or(BAD_IX)?;
        check(b <= 1, BAD_IX)?;
        self.rest = tail;
        Ok(b == 1)
    }

    /// Read a 32-byte Solana [`Address`].
    pub fn take_address(&mut self) -> Res<Address> {
        Ok(Address::new_from_array(self.take_array::<32>()?))
    }

    /// Read a little-endian `u16`-length-prefixed byte slice.
    pub fn take_bytes_u16(&mut self) -> Res<&'a [u8]> {
        self.atomic(|c| {
            let n = usize::from(c.take_u16()?);
            c.take_bytes(n)
        })
    }

    /// Read a little-endian `u16`-length-prefixed UTF-8 string slice.
    pub fn take_str_u16(&mut self) -> Res<&'a str> {
        self.atomic(|c| core::str::from_utf8(c.take_bytes_u16()?).map_err(|_| BAD_IX))
    }

    /// Assert that all instruction bytes were consumed, rejecting trailing garbage.
    pub fn finish(self) -> Res {
        check(self.rest.is_empty(), BAD_IX)
    }
}
