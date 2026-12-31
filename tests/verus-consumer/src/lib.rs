//! Consumer verification crate for `#[blubber::account(verus)]`,
//! `#[blubber::record(fixed, verus)]`, and `#[blubber::newtype(verus)]`.
//!
//! Verified directly with `cargo verus verify -p blubber-verus-consumer -- --no-cheating --rlimit 60`
//! and tested under normal Rust (including MSRV 1.89.0) for 100% wire parity.

#![no_std]
#![forbid(unsafe_code)]
#![allow(clippy::question_mark)]

use blubber::{List, Map, Set, Str};
use blubber_core::codec::{FixedOption, WireAddress};
use blubber_core::{Error, ErrorKind, Result};
use vstd::prelude::*;

/// Domain-separated market identifier verified as both `WireFixed` and `WireKey`.
#[blubber::newtype(verus, wire_name = "market_id", epoch = 1)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MarketId(pub u64);

/// Fixed-size trading position record verified via `WireFixed`.
#[blubber::record(fixed, verus)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    /// Signed position size.
    pub size: i64,
    /// Unsigned entry price.
    pub entry_price: u64,
    /// Optional stop price.
    pub stop_price: FixedOption<u64>,
}

/// Fixed-only account verified directly on `&mut [u8]` bytes.
#[blubber::account(namespace = "verus_consumer::Vault", verus)]
pub struct Vault {
    /// Vault owner address (`WireAddress` == Tag-4 `Address` on wire).
    pub authority: WireAddress,
    /// Market identifier newtype.
    pub market: MarketId,
    /// Active principal balance.
    pub balance: u64,
    /// Insurance reserve balance.
    pub reserve: u64,
    /// Current position record.
    pub position: Position,
}

/// Type alias to verify `#[blubber(var)]` override on aliased variable fields.
#[cfg(not(verus_only))]
pub type AliasTag = Str;
/// Under `verus_only`, `#[blubber(var)]` fields do not need `blubber::Str` in scope.
#[cfg(verus_only)]
pub struct AliasTag;

/// Variable-length account exercising strided `List`, `Map`, `Set`, `Str`,
/// 1-level chunked `List<Str>`, and `#[blubber(var)]`.
#[blubber::account(namespace = "verus_consumer::Ledger", verus)]
pub struct Ledger {
    /// Ledger authority.
    pub authority: WireAddress,
    /// Total credited balance (must remain untouched by all variable mutations).
    pub total: u64,
    /// Fixed-stride list of deposits.
    pub deposits: List<u64>,
    /// Fixed-stride sorted map of `(MarketId -> Position)`.
    pub positions: Map<MarketId, Position>,
    /// Fixed-stride sorted set of whitelisted authorities.
    pub allowlist: Set<WireAddress>,
    /// UTF-8 label string.
    pub label: Str,
    /// 1-level chunked variable list of UTF-8 notes.
    pub notes: List<Str>,
    /// Aliased variable field annotated with `#[blubber(var)]`.
    #[blubber(var)]
    pub extra: AliasTag,
}

/// Separate module with ZERO `use vstd::prelude::*;` to prove macro hygiene,
/// plus edge-case schemas: 0 fixed fields, 1-field record, `repr`/`no_key` newtype,
/// fixed field named `bytes`, raw identifier field, and `#[blubber(var, min_size = 4)]`.
pub mod no_prelude_hygiene {
    use blubber::{List, Str};
    use blubber_core::codec::WireAddress;

    /// Hygiene-checked fixed account without `vstd::prelude::*` in scope.
    #[blubber::account(namespace = "verus_consumer::HygieneAcct", verus)]
    pub struct HygieneAcct {
        /// Owner.
        pub owner: WireAddress,
        /// Counter.
        pub counter: u64,
    }

    /// 1-field fixed record.
    #[blubber::record(fixed, verus)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SingleFieldRec {
        /// Single value.
        pub only: u32,
    }

    /// `repr` + `no_key` newtype.
    #[blubber::newtype(repr = u32, no_key, verus)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Nonce(pub u32);

    /// Aliased list requiring `#[blubber(var, min_size = 4)]`.
    #[cfg(not(verus_only))]
    pub type AliasU64List = List<u64>;
    /// Verus-mode opaque alias stand-in.
    #[cfg(verus_only)]
    pub struct AliasU64List;

    /// Account with 0 fixed fields and `#[blubber(var, min_size = 4)]`.
    #[blubber::account(namespace = "verus_consumer::VarOnlyAcct", verus)]
    pub struct VarOnlyAcct {
        /// UTF-8 label.
        pub label: Str,
        /// Aliased variable list with explicit `min_size = 4`.
        #[blubber(var, min_size = 4)]
        pub numbers: AliasU64List,
    }

    /// Account with a fixed field named `bytes` and raw identifier field `r#type`.
    #[blubber::account(namespace = "verus_consumer::EdgeFieldAcct", verus)]
    pub struct EdgeFieldAcct {
        /// Fixed field literally named `bytes` (must not shadow `&[u8]`).
        pub bytes: u64,
        /// Raw identifier field.
        pub r#type: u8,
        /// 1-field record.
        pub rec: SingleFieldRec,
        /// `no_key` newtype.
        pub nonce: Nonce,
    }
}

verus! {

/// Conservation proof over raw `&mut [u8]`: transferring `amount` from `balance` to `reserve`
/// inside [`Vault`] preserves `balance + reserve` and leaves `authority`, `market`, `position`,
/// and all envelope bytes outside `used_len`/`edit_gen` completely intact.
pub fn vault_rebalance(
    bytes: &mut [u8],
    expected_disc: &[u8; 8],
    amount: u64,
) -> (result: Result<()>)
    requires
        old(bytes)@.len() >= Vault::spec_min_account_len() as int,
        Vault::spec_balance(old(bytes)@) as int + Vault::spec_reserve(old(bytes)@) as int <= u64::MAX,
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Ok(()) => {
                &&& Vault::spec_header_ok(final(bytes)@, *expected_disc)
                &&& Vault::spec_balance(final(bytes)@) as int + Vault::spec_reserve(final(bytes)@) as int
                    == Vault::spec_balance(old(bytes)@) as int + Vault::spec_reserve(old(bytes)@) as int
                &&& Vault::spec_authority(final(bytes)@) == Vault::spec_authority(old(bytes)@)
                &&& Vault::spec_market(final(bytes)@) == Vault::spec_market(old(bytes)@)
                &&& Vault::spec_position(final(bytes)@) == Vault::spec_position(old(bytes)@)
            },
            Err(_) => final(bytes)@ == old(bytes)@,
        },
    no_unwind
{
    let hdr = match Vault::open_edit_with_disc(bytes, expected_disc) {
        Ok(h) => h,
        Err(e) => return Err(e),
    };
    let bal = match Vault::get_balance(bytes) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let res = match Vault::get_reserve(bytes) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if amount > bal {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let new_bal = bal - amount;
    let new_res = match res.checked_add(amount) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    match Vault::set_balance(bytes, new_bal) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    match Vault::set_reserve(bytes, new_res) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    match Vault::commit_edit(bytes, expected_disc, hdr.used_len) {
        Ok(_) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Cross-field framing proof over raw `&mut [u8]`: recording a deposit in `Ledger::deposits`,
/// upserting a position in `Ledger::positions`, inserting an address in `Ledger::allowlist`,
/// replacing `Ledger::label`, and bumping `Ledger::total` preserves `Ledger::authority` and
/// tracks `used_len` accurately through `Ledger::commit_edit`.
pub fn ledger_record_activity(
    bytes: &mut [u8],
    expected_disc: &[u8; 8],
    deposit: u64,
    market: MarketId,
    pos: Position,
    who: WireAddress,
    label_utf8: &[u8],
) -> (result: Result<u32>)
    requires
        old(bytes)@.len() >= Ledger::spec_min_account_len() as int,
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Ok(final_used) => {
                &&& Ledger::spec_header_ok(final(bytes)@, *expected_disc)
                &&& Ledger::spec_min_account_len() <= final_used
                &&& (final_used as usize) <= final(bytes)@.len()
                &&& Ledger::spec_authority(final(bytes)@) == Ledger::spec_authority(old(bytes)@)
                &&& Ledger::spec_total(final(bytes)@) as int == Ledger::spec_total(old(bytes)@) as int + deposit as int
            },
            Err(_) => true,
        },
{
    let hdr = match Ledger::open_edit_with_disc(bytes, expected_disc) {
        Ok(h) => h,
        Err(e) => return Err(e),
    };
    let mut used = hdr.used_len;
    let cur_total = match Ledger::get_total(bytes) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let next_total = match cur_total.checked_add(deposit) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    match Ledger::deposits_push(bytes, &mut used, deposit) {
        Ok(_) => {},
        Err(e) => return Err(e),
    }
    match Ledger::positions_upsert(bytes, &mut used, market, pos) {
        Ok(_) => {},
        Err(e) => return Err(e),
    }
    match Ledger::allowlist_insert(bytes, &mut used, who) {
        Ok(_) => {},
        Err(e) => return Err(e),
    }
    match Ledger::replace_label(bytes, &mut used, label_utf8) {
        Ok(_) => {},
        Err(e) => return Err(e),
    }
    match Ledger::set_total(bytes, next_total) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    match Ledger::commit_edit(bytes, expected_disc, used) {
        Ok(_) => Ok(used),
        Err(e) => Err(e),
    }
}

} // verus!

#[cfg(all(test, not(verus_only)))]
mod tests {
    use super::*;

    #[test]
    fn vault_verus_and_runtime_wire_parity() {
        let auth = WireAddress::new([0x11; 32]);
        let pos = Position {
            size: -42,
            entry_price: 150_000,
            stop_price: FixedOption::some(140_000),
        };
        let mut buf = [0u8; 256];
        let used = Vault::init(
            &mut buf,
            VaultInit {
                authority: auth,
                market: MarketId(7),
                balance: 1_000,
                reserve: 250,
                position: pos,
            },
        )
        .unwrap();

        assert_eq!(used, Vault::MIN_ACCOUNT_LEN);
        assert_eq!(Vault::min_account_len(), Vault::MIN_ACCOUNT_LEN);
        assert_eq!(Vault::fixed_prefix_len() as usize, Vault::FIXED_PREFIX_LEN);

        // Read prefix via Verus stateless method and verify 100% parity.
        let p = Vault::read_prefix_bytes(&buf).unwrap();
        assert_eq!(p.authority, auth);
        assert_eq!(p.market, MarketId(7));
        assert_eq!(p.balance, 1_000);
        assert_eq!(p.reserve, 250);
        assert_eq!(p.position, pos);

        // Execute Verus-proved rebalance on raw account bytes.
        vault_rebalance(&mut buf, &Vault::DISCRIMINATOR, 300).unwrap();

        // Read back through standard Blubber `Account::open` + `Account::verify`.
        Vault::verify(&buf).unwrap();
        let view = Vault::open(&buf).unwrap();
        assert_eq!(view.authority(), auth);
        assert_eq!(view.market(), MarketId(7));
        assert_eq!(view.balance(), 700);
        assert_eq!(view.reserve(), 550);
        assert_eq!(view.position().unwrap(), pos);
        assert_eq!(Vault::header(&buf).unwrap().edit_gen, 1);

        // Overwrite prefix via `write_prefix_bytes` and confirm parity.
        let mut updated = p;
        updated.balance = 500;
        updated.reserve = 750;
        Vault::write_prefix_bytes(&mut buf, &updated).unwrap();
        let updated_view = Vault::open(&buf).unwrap();
        assert_eq!(updated_view.balance(), 500);
        assert_eq!(updated_view.reserve(), 750);
    }

    #[test]
    fn ledger_verus_and_runtime_wire_parity() {
        let auth = WireAddress::new([0x22; 32]);
        let peer = WireAddress::new([0x33; 32]);
        let pos = Position {
            size: 100,
            entry_price: 200_000,
            stop_price: FixedOption::none(),
        };
        let mut buf = [0u8; 512];
        let used0 = Ledger::init(
            &mut buf,
            LedgerInit {
                authority: auth,
                total: 50,
                deposits: &[10, 40],
                positions: &[],
                allowlist: &[auth],
                label: "init",
                notes: &["hello", "world"],
                extra: "alias-ok",
            },
        )
        .unwrap();

        assert_eq!(
            Ledger::fixed_prefix_len() as usize,
            Ledger::FIXED_PREFIX_LEN
        );
        assert_eq!(Ledger::min_account_len(), Ledger::MIN_ACCOUNT_LEN);
        assert_eq!(Ledger::deposits_len(&buf, used0).unwrap(), 2);
        assert_eq!(Ledger::deposits_get(&buf, used0, 1).unwrap(), 40);
        assert_eq!(Ledger::notes_len(&buf, used0).unwrap(), 2);
        let second_note = Ledger::notes_item_span(&buf, used0, 1).unwrap();
        assert_eq!(
            &buf[second_note.start as usize..second_note.end as usize],
            b"world"
        );
        let extra_sp = Ledger::extra_span(&buf, used0).unwrap();
        assert_eq!(
            &buf[extra_sp.start as usize..extra_sp.end as usize],
            b"alias-ok"
        );

        // Execute Verus-proved multi-collection activity function on raw account bytes.
        let used1 = ledger_record_activity(
            &mut buf,
            &Ledger::DISCRIMINATOR,
            25,
            MarketId(9),
            pos,
            peer,
            b"updated",
        )
        .unwrap();

        // Validate full Wire Format v2 integrity via standard Blubber `Account::verify` + `open`!
        Ledger::verify(&buf).unwrap();
        let hdr = Ledger::header(&buf).unwrap();
        assert_eq!(hdr.used_len, used1);
        assert_eq!(hdr.edit_gen, 1);

        let view = Ledger::open(&buf).unwrap();
        assert_eq!(view.authority(), auth);
        assert_eq!(view.total(), 75);
        assert_eq!(view.deposits().unwrap().len().unwrap(), 3);
        assert_eq!(view.deposits().unwrap().get(2).unwrap(), Some(25));
        assert_eq!(
            view.positions().unwrap().get(&MarketId(9)).unwrap(),
            Some(pos)
        );
        assert!(view.allowlist().unwrap().contains(&auth).unwrap());
        assert!(view.allowlist().unwrap().contains(&peer).unwrap());
        assert_eq!(view.label().unwrap(), "updated");
        assert_eq!(view.notes().unwrap().len().unwrap(), 2);
        assert_eq!(view.extra().unwrap(), "alias-ok");

        // Verify Verus stateless read methods agree with standard Blubber readers.
        assert_eq!(
            Ledger::positions_get(&buf, used1, MarketId(9)).unwrap(),
            Some(pos)
        );
        assert!(Ledger::allowlist_contains(&buf, used1, peer).unwrap());
        assert_eq!(Ledger::deposits_get(&buf, used1, 2).unwrap(), 25);

        // Verify map/set remove + list set via Verus stateless methods.
        let mut cur_used = used1;
        Ledger::deposits_set(&mut buf, cur_used, 0, 99).unwrap();
        assert_eq!(Ledger::deposits_get(&buf, cur_used, 0).unwrap(), 99);
        let (_, removed_m) =
            Ledger::positions_remove(&mut buf, &mut cur_used, MarketId(9)).unwrap();
        assert!(removed_m);
        let (_, removed_s) = Ledger::allowlist_remove(&mut buf, &mut cur_used, peer).unwrap();
        assert!(removed_s);
        Ledger::commit_edit(&mut buf, &Ledger::DISCRIMINATOR, cur_used).unwrap();
        Ledger::verify(&buf).unwrap();
        assert_eq!(Ledger::positions_len(&buf, cur_used).unwrap(), 0);
        assert_eq!(Ledger::allowlist_len(&buf, cur_used).unwrap(), 1);
    }

    #[test]
    fn commit_edit_rejects_closed_locked_uninit_and_wrong_disc() {
        let mut buf = [0u8; 256];
        // Uninitialized buffer rejected with zero writes.
        let before_uninit = buf;
        assert!(matches!(
            Vault::commit_edit(&mut buf, &Vault::DISCRIMINATOR, Vault::MIN_ACCOUNT_LEN),
            Err(Error::Fault {
                kind: ErrorKind::Discriminator,
                ..
            })
        ));
        assert_eq!(buf, before_uninit);

        // Initialize valid vault.
        let _ = Vault::init(
            &mut buf,
            VaultInit {
                authority: WireAddress::ZERO,
                market: MarketId(1),
                balance: 10,
                reserve: 20,
                position: Position {
                    size: 0,
                    entry_price: 0,
                    stop_price: FixedOption::none(),
                },
            },
        )
        .unwrap();

        // Wrong discriminator rejected with zero writes.
        let before_wrong_disc = buf;
        assert!(matches!(
            Vault::commit_edit(&mut buf, &Ledger::DISCRIMINATOR, Vault::MIN_ACCOUNT_LEN),
            Err(Error::Fault {
                kind: ErrorKind::Discriminator,
                ..
            })
        ));
        assert_eq!(buf, before_wrong_disc);

        // CPI-locked buffer rejected with zero writes.
        let lock = Vault::lock_for_cpi(&mut buf).unwrap();
        let before_cpi_locked = buf;
        assert!(matches!(
            Vault::commit_edit(&mut buf, &Vault::DISCRIMINATOR, Vault::MIN_ACCOUNT_LEN),
            Err(Error::Fault {
                kind: ErrorKind::CpiLocked,
                ..
            })
        ));
        assert_eq!(buf, before_cpi_locked);
        lock.unlock(&mut buf).unwrap();

        // Closed/tombstoned buffer rejected with zero writes.
        Vault::close(&mut buf).unwrap();
        let before_closed = buf;
        assert!(matches!(
            Vault::commit_edit(&mut buf, &Vault::DISCRIMINATOR, Vault::MIN_ACCOUNT_LEN),
            Err(Error::Fault {
                kind: ErrorKind::Closed,
                ..
            })
        ));
        assert_eq!(buf, before_closed);
    }

    #[test]
    fn edge_schemas_wire_parity() {
        use no_prelude_hygiene::*;

        assert_eq!(
            VarOnlyAcct::fixed_prefix_len() as usize,
            VarOnlyAcct::FIXED_PREFIX_LEN
        );
        assert_eq!(VarOnlyAcct::min_account_len(), VarOnlyAcct::MIN_ACCOUNT_LEN);
        let mut vbuf = [0u8; 128];
        let vused = VarOnlyAcct::init(
            &mut vbuf,
            VarOnlyAcctInit {
                label: "hi",
                numbers: &[1, 2, 3],
            },
        )
        .unwrap();
        let vp = VarOnlyAcct::read_prefix_bytes(&vbuf).unwrap();
        VarOnlyAcct::write_prefix_bytes(&mut vbuf, &vp).unwrap();
        let mut cur = vused;
        VarOnlyAcct::replace_label(&mut vbuf, &mut cur, b"hello").unwrap();
        VarOnlyAcct::commit_edit(&mut vbuf, &VarOnlyAcct::DISCRIMINATOR, cur).unwrap();
        VarOnlyAcct::verify(&vbuf).unwrap();
        assert_eq!(VarOnlyAcct::open(&vbuf).unwrap().label().unwrap(), "hello");

        assert_eq!(
            EdgeFieldAcct::fixed_prefix_len() as usize,
            EdgeFieldAcct::FIXED_PREFIX_LEN
        );
        assert_eq!(
            EdgeFieldAcct::min_account_len(),
            EdgeFieldAcct::MIN_ACCOUNT_LEN
        );
        let mut ebuf = [0u8; 128];
        let _ = EdgeFieldAcct::init(
            &mut ebuf,
            EdgeFieldAcctInit {
                bytes: 0xDEAD_BEEF,
                r#type: 7,
                rec: SingleFieldRec { only: 42 },
                nonce: Nonce(9),
            },
        )
        .unwrap();
        let ep = EdgeFieldAcct::read_prefix_bytes(&ebuf).unwrap();
        assert_eq!(ep.bytes, 0xDEAD_BEEF);
        assert_eq!(ep.r#type, 7);
        assert_eq!(ep.rec, SingleFieldRec { only: 42 });
        assert_eq!(ep.nonce, Nonce(9));
    }
}
