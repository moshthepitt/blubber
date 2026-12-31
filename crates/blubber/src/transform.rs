//! Zero-heap, Verus-verified in-place account migrations (stale-byte-proof).
//!
//! Both functions enforce:
//! - Rejection of closed tombstones, `FLAG_CLOSED`, and `FLAG_CPI_LOCK` before any mutation.
//! - Overlap-safe tail shifting via [`blubber_core::move_bytes`].
//! - Mandatory zero-fill of `[16 .. new_prefix_len)` (eliminating stale prefix bytes)
//!   and `[new_used_len .. bytes.len())`.
//! - Full `New::validate` over the migrated payload BEFORE publishing the new header.
//! - Writing `New::DISCRIMINATOR` strictly **last** (`edit_gen++` for account migrations, `0` for legacy).

use blubber_core::envelope::HEADER_LEN as HDR;
use blubber_core::transform::{
    preflight_migrate_account, preflight_migrate_legacy, prepare_migrate_bytes,
    publish_migrated_header, MigratePlan,
};
use blubber_core::{checked_u32, Error, ErrorKind as K, Result};

use crate::identity::wire_var_tail_eq;
use crate::schema::{Account, Kind};

const fn is_fixed<A: Account>() -> bool {
    matches!(A::KIND, Kind::Fixed)
}

#[inline(always)]
fn add_hdr(prefix_len: usize) -> Result<u32> {
    HDR.checked_add(checked_u32(prefix_len)?)
        .ok_or_else(|| Error::new(K::ArithmeticOverflow, Error::NO_OFFSET))
}

fn finish_migrate<New: Account>(
    bytes: &mut [u8],
    plan: MigratePlan,
    new_prefix_len: u32,
    new_prefix: &New::Prefix,
) -> Result<u32> {
    prepare_migrate_bytes(bytes, plan)?;
    New::write_prefix(
        new_prefix,
        &mut bytes[HDR as usize..new_prefix_len as usize],
    )?;
    New::validate(&bytes[HDR as usize..plan.new_used_len as usize]).map_err(|e| e.rebase(HDR))?;
    publish_migrated_header(
        bytes,
        &New::DISCRIMINATOR,
        New::MIN_ACCOUNT_LEN,
        is_fixed::<New>(),
        plan.new_used_len,
        plan.next_edit_gen,
    )?;
    Ok(plan.new_used_len)
}

/// Migrates a live Blubber [`Account`] `Old` into `New` in place with zero heap allocation.
///
/// Enforces at compile time that `Old` and `New` have identical ordered variable-field tails
/// (`wire_var_tail_eq`), passes `Old::Prefix` exhaustively to `map` to construct `New::Prefix`,
/// shifts the variable tail via Verus-verified [`blubber_core::transform::prepare_migrate_bytes`]
/// (zero-filling `[16 .. new_prefix_len)` and `[new_used_len ..)`), validates the complete `New`
/// payload, increments `edit_gen`, and writes `New::DISCRIMINATOR` strictly **last**.
///
/// **Atomicity:** Any error during preflight, `Old::read_prefix`, or `map` leaves `bytes`
/// completely untouched. If `New::write_prefix` or `New::validate` fails after in-place shifting,
/// `bytes[0..8]` still holds `Old::DISCRIMINATOR` while `[16..]` has been rewritten; on-chain
/// callers propagate `?` for atomic transaction rollback, and off-chain callers must discard the
/// buffer on error.
pub fn migrate<Old: Account, New: Account>(
    bytes: &mut [u8],
    map: impl FnOnce(Old::Prefix) -> Result<New::Prefix>,
) -> Result<u32> {
    const {
        assert!(
            wire_var_tail_eq(Old::WIRE_DESCRIPTOR, New::WIRE_DESCRIPTOR),
            "transform::migrate requires identical ordered variable-field tails between Old and New"
        );
    }
    let old_prefix_len = add_hdr(Old::FIXED_PREFIX_LEN)?;
    let new_prefix_len = add_hdr(New::FIXED_PREFIX_LEN)?;
    let plan = preflight_migrate_account(
        bytes,
        &Old::DISCRIMINATOR,
        Old::MIN_ACCOUNT_LEN,
        is_fixed::<Old>(),
        old_prefix_len,
        &New::DISCRIMINATOR,
        New::MIN_ACCOUNT_LEN,
        is_fixed::<New>(),
        new_prefix_len,
    )?;
    let old_prefix = Old::read_prefix(&bytes[HDR as usize..old_prefix_len as usize])?;
    let new_prefix = map(old_prefix)?;
    finish_migrate::<New>(bytes, plan, new_prefix_len, &new_prefix)
}

/// Migrates a legacy (non-Blubber) account into a Blubber [`Account`] `New` in place with zero
/// heap allocation.
///
/// Verifies `legacy_disc` matches `bytes[0..8]` (rejecting tombstones `[0xFF; 8]`), parses the
/// legacy fixed prefix `[0 .. old_prefix_len)` into `New::Prefix`, shifts the preserved trailing
/// bytes `[old_prefix_len .. old_used_len)` to `16 + New::FIXED_PREFIX_LEN` while zero-filling
/// `[16 .. new_prefix_len)` and `[new_used_len ..)`, validates the complete `New` payload, and
/// publishes the Blubber header (`edit_gen = 0`, `New::DISCRIMINATOR` written strictly **last**).
///
/// **Atomicity:** Any error during preflight or `parse` leaves `bytes` completely untouched.
/// If `New::write_prefix` or `New::validate` fails after in-place shifting, `bytes[0..8]` still
/// holds `legacy_disc` while `[16..]` has been rewritten; on-chain callers propagate `?` for atomic
/// transaction rollback, and off-chain callers must discard the buffer on error.
pub fn migrate_legacy<New: Account>(
    bytes: &mut [u8],
    legacy_disc: &[u8; 8],
    old_prefix_len: u32,
    old_used_len: u32,
    parse: impl FnOnce(&[u8]) -> Result<New::Prefix>,
) -> Result<u32> {
    let new_prefix_len = add_hdr(New::FIXED_PREFIX_LEN)?;
    let plan = preflight_migrate_legacy(
        bytes,
        old_prefix_len,
        old_used_len,
        &New::DISCRIMINATOR,
        New::MIN_ACCOUNT_LEN,
        is_fixed::<New>(),
        new_prefix_len,
    )?;
    if &bytes[0..8] != legacy_disc {
        return Err(Error::new(K::Discriminator, 0));
    }
    let new_prefix = parse(&bytes[..old_prefix_len as usize])?;
    finish_migrate::<New>(bytes, plan, new_prefix_len, &new_prefix)
}
