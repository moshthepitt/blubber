//! Compiled user-document examples for this repository.
//!
//! ## Quickstart example
//!
//! ```
//! # #[cfg(feature = "derive")]
//! # fn main() -> blubber::Result<()> {
//! use blubber::prelude::*;
//!
//! #[blubber::account]
//! pub struct Ledger {
//!     pub authority: Address,
//!     pub notes: ChunkedList<Str, 8>,
//!     pub balances: PagedMap<Address, u64>,
//! }
//!
//! let mut buf = vec![0u8; 512];
//! let auth = Address::new_from_array([1; 32]);
//! let _ = Ledger::init(
//!     &mut buf,
//!     LedgerInit {
//!         authority: auth,
//!         notes: &["genesis"],
//!         balances: &[(auth, 100)],
//!     },
//! )?;
//! Ledger::edit(&mut buf, |mut acct| {
//!     acct.notes().push("next")?;
//!     acct.balances().upsert(auth, 250)
//! })?;
//! let view = Ledger::open_verified(&buf)?;
//! assert_eq!(view.notes()?.get(1)?, Some("next"));
//! assert_eq!(view.balances()?.get(auth)?, Some(250));
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "derive"))]
//! # fn main() {}
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(doctest, doc = include_str!(concat!(env!("OUT_DIR"), "/readme.md")))]

// Keep `blubber` referenced in the library target so doctests can import it cleanly.
const _: u32 = blubber::Error::NO_OFFSET;

#[cfg(doctest)]
#[doc = include_str!(concat!(env!("OUT_DIR"), "/guide.md"))]
mod guide {}

#[cfg(doctest)]
#[doc = include_str!(concat!(env!("OUT_DIR"), "/recipes.md"))]
mod recipes {}

#[cfg(doctest)]
#[doc = include_str!(concat!(env!("OUT_DIR"), "/trust-model.md"))]
mod trust_model {}

#[cfg(doctest)]
#[doc = include_str!(concat!(env!("OUT_DIR"), "/performance.md"))]
mod performance {}

#[cfg(doctest)]
#[doc = include_str!(concat!(env!("OUT_DIR"), "/crates-blubber-readme.md"))]
mod crates_blubber_readme {}

#[cfg(all(test, feature = "derive"))]
mod tests {
    use blubber::prelude::*;

    #[blubber::account]
    struct Notes {
        messages: FlatList<Str>,
        following: Str,
    }

    #[test]
    fn indexed_append_preserves_sibling() -> blubber::Result<()> {
        let init = NotesInit {
            messages: &["old"],
            following: "keep",
        };
        let used = Notes::encoded_len_of(&init)? as usize;
        let mut bytes = vec![0u8; used + 7];
        Notes::init(&mut bytes, init)?;
        let new = "new";
        let final_used = Notes::edit(&mut bytes, |mut notes| {
            notes.messages().push(new)?;
            Ok(notes.used_len() as usize)
        })?;
        let growth = final_used - used;
        assert_eq!(new.len(), 3);
        assert_eq!(growth, 7);
        let runtime_spare = 4;
        assert_eq!(growth - runtime_spare, 3);

        let notes = Notes::open_verified(&bytes)?;
        assert_eq!(notes.messages()?.get(1)?, Some("new"));
        assert_eq!(notes.following()?, "keep");
        Ok(())
    }

    #[test]
    fn list_callback_absence_and_partial_progress() -> blubber::Result<()> {
        let mut bytes = [0u8; 96];
        Notes::init(
            &mut bytes,
            NotesInit {
                messages: &["old"],
                following: "keep",
            },
        )?;
        let absent = Notes::edit(&mut bytes, |mut notes| {
            assert!(notes.messages().at_mut(9).is_err());
            Ok(())
        });
        assert_eq!(absent, Ok(()));

        let edit = Notes::edit(&mut bytes, |mut notes| {
            notes.messages().at_mut(0)?.set("written")?;
            Err::<(), blubber::Error>(ErrorKind::InvalidBoundary.into())
        });
        assert_eq!(edit, Err(ErrorKind::InvalidBoundary.into()));
        let notes = Notes::open_verified(&bytes)?;
        assert_eq!(notes.messages()?.get(0)?, Some("written"));
        Ok(())
    }
}
