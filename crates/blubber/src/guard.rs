//! Built-in `#![no_std]` domain-agnostic security guards and generic exact instruction parsing
//! for Pinocchio programs (`7` guards, `decode_ix`, and `IxCursor::take<T: Fixed>`).
//!
//! Token/Token-2022 parsing is intentionally omitted so Blubber stays domain-agnostic; use Anza's
//! `pinocchio-token` / `pinocchio-token-2022` directly for SPL token accounts.

use crate::codecs::Fixed;
use crate::{Error, ErrorKind as Ek};
use ::pinocchio::address::{address_eq, MAX_SEEDS};
use ::pinocchio::{error::ProgramError as Pe, AccountView, Address};

type Res<T = ()> = Result<T, Pe>;

const BAD_IX: Pe = Pe::InvalidInstructionData;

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

/// Verify that a stored authority `expected` matches a verified signer address `actual`.
pub fn require_authority(expected: impl AsRef<[u8]>, actual: &Address) -> Res {
    check(
        expected.as_ref() == actual.as_array().as_slice(),
        err(Ek::Unauthorized),
    )
}

/// Reject any duplicate address in `addresses`.
pub fn require_distinct(mut addresses: &[&Address]) -> Res {
    while let Some((first, rest)) = addresses.split_first() {
        for other in rest {
            check(!address_eq(first, other), err(Ek::DuplicateAccount))?;
        }
        addresses = rest;
    }
    Ok(())
}

/// Verify that `account` is the expected executable CPI target program.
pub fn require_program(account: &AccountView, expected: &Address) -> Res {
    let ok = address_eq(account.address(), expected) && account.executable();
    check(ok, Pe::IncorrectProgramId)
}

/// Verify that `actual` matches the PDA derived from complete `seeds` (including bump).
#[inline(never)]
pub(crate) fn verify_pda_address(actual: &Address, pid: &Address, seeds: &[&[u8]]) -> Res {
    let exp = Address::create_program_address(seeds, pid).map_err(|_| Pe::InvalidSeeds)?;
    check(address_eq(actual, &exp), Pe::InvalidSeeds)
}

/// Verify that `actual` matches the PDA derived from `seeds` and `bump` under `program_id`.
///
/// **Security note:** Only pass a `bump` previously derived via [`require_canonical_pda`] and
/// stored in verified on-chain state; never accept an untrusted caller-supplied bump for a
/// fresh PDA creation.
#[inline(never)]
pub fn require_pda(actual: &Address, program_id: &Address, seeds: &[&[u8]], bump: u8) -> Res {
    check(seeds.len() < MAX_SEEDS, Pe::InvalidSeeds)?;
    let b = [bump];
    let mut full: [&[u8]; MAX_SEEDS] = [&[]; MAX_SEEDS];
    full[..seeds.len()].copy_from_slice(seeds);
    full[seeds.len()] = &b;
    verify_pda_address(actual, program_id, &full[..=seeds.len()])
}

/// Derive the canonical PDA for `seeds` under `program_id`, verify `actual` matches, and
/// return the canonical bump.
#[inline(never)]
pub fn require_canonical_pda(actual: &Address, program_id: &Address, seeds: &[&[u8]]) -> Res<u8> {
    let (exp, bump) =
        Address::try_find_program_address(seeds, program_id).ok_or(Pe::InvalidSeeds)?;
    check(address_eq(actual, &exp), Pe::InvalidSeeds)?;
    Ok(bump)
}

/// Validates and decodes Blubber instruction bytes into a zero-copy view,
/// returning `ProgramError::InvalidInstructionData` if the bytes are invalid.
#[inline(never)]
pub fn decode_ix<'a, T: crate::Schema>(data: &'a [u8]) -> Res<T::Ref<'a>> {
    T::decode_slice(data).map_err(|_| BAD_IX)
}

/// Zero-copy, exact-length cursor for decoding little-endian instruction payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IxCursor<'a> {
    rest: &'a [u8],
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

    /// Decode any [`Fixed`] Blubber wire type (`u8..=i128`, `bool`, `f32`, `f64`, `Address`,
    /// `WireAddress`, `FixedOption<T>`, `[T; N]`, `#[blubber::newtype]`, `#[blubber::record(fixed)]`).
    #[inline(always)]
    pub fn take<T: Fixed>(&mut self) -> Res<T> {
        let (head, tail) = self.rest.split_at_checked(T::SIZE as usize).ok_or(BAD_IX)?;
        let val = T::decode(head).map_err(|_| BAD_IX)?;
        self.rest = tail;
        Ok(val)
    }

    /// Read an exact `len`-byte slice from the cursor.
    pub fn take_bytes(&mut self, len: usize) -> Res<&'a [u8]> {
        let (head, tail) = self.rest.split_at_checked(len).ok_or(BAD_IX)?;
        self.rest = tail;
        Ok(head)
    }

    /// Read a little-endian `u16`-length-prefixed byte slice.
    pub fn take_bytes_u16(&mut self) -> Res<&'a [u8]> {
        self.atomic(|c| {
            let n = usize::from(c.take::<u16>()?);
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
