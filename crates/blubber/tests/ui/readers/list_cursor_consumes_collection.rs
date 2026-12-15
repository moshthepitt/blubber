#![no_std]
#![forbid(unsafe_code)]
#![deny(warnings, missing_docs)]
//! Reader consumer.

        #[wire::schema(account)] pub struct Collections {
            pub rows: wire::List<foreign::Record>,
            pub map: wire::Map<u16, foreign::Record>,
            pub option: ::core::option::Option<foreign::Record>,
        }

/// Reject overlapping lending or callback borrows.
pub fn bad(store: &mut dyn wire::WriteStorage) -> wire::Result<()> {
 let mut account = Collections::load_mut(store)?;

            let rows = account.rows_mut();
            let mut cursor = rows.cursor_mut()?;
            let _ = rows.len();
            let _ = cursor.next()?;

 ::core::result::Result::Ok(())
}

use foreign as _;
