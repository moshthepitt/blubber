//! Consumer of local generated Blubber methods without extension-trait imports.

#![no_std]
#![forbid(unsafe_code)]
#![deny(warnings, missing_docs)]

pub mod model;

/// Schema aliases deliberately defined outside the schema declaration module.
pub mod aliases {
    /// UTF-8 schema alias.
    pub type Text = wire::Str;
    /// List alias containing a record from another module.
    pub type Rows = wire::List<crate::model::Record>;
    /// List alias containing an aliased string.
    pub type Notes = wire::List<Text>;
    /// Map alias with variable values.
    pub type Labels = wire::Map<u16, Text>;
}

use model::{
    Account, AccountMut, AccountRef, Meta, RecordInit as RowInit, RecordMut as RowMut, RowId,
};

/// Returns a selected mutable record handle through a marker alias.
pub fn select<'a>(account: &'a mut AccountMut<'_>) -> wire::Result<RowMut<'a>> {
    account.rows().at_mut(0)
}

/// Reads a helper-returned reference after temporary collection views end.
pub fn first_name<'a>(account: &'a AccountRef<'a>) -> wire::Result<Option<&'a str>> {
    match account.rows()?.get(0)? {
        Some(row) => row.display_name().map(Some),
        None => Ok(None),
    }
}

/// Exercises retained records, bound lists, maps, newtypes, and inherent application helpers.
pub fn edit(mut account: AccountMut<'_>) -> wire::Result<()> {
    account.append_named(1, "first")?;
    {
        let mut row = select(&mut account)?;
        row.annotate("renamed")?;
        row.rb().name()?.append(" record")?;
        let mut tags = row.rb().tags()?;
        tags.extend(&[8])?;
        tags.set(0, 9)?;
        tags.set(1, 10)?;
    }
    account.notes().push("note-1")?;
    let _ = account.labels().upsert(&1, "label value")?;
    account.rows().push(RowInit {
        meta: Meta {
            id: RowId(2),
            active: false,
        },
        name: "second",
        tags: &[],
    })?;
    account.rows().at_mut(0)?.name()?.append("!")?;
    account.rows().at_mut(1)?.name()?.append("!")?;
    account.set_title("complete")?;
    Ok(())
}

/// Loads an aliased account and uses its generated getters and application helper.
pub fn inspect(bytes: &[u8]) -> wire::Result<&str> {
    Account::verify(bytes)?;
    let account = Account::open(bytes)?;
    account.rows()?.get(0)?.unwrap().display_name()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renamed_dependency_aliases_and_inherent_helpers_execute() -> wire::Result<()> {
        let mut room = [0u8; 512];
        Account::init(
            &mut room,
            model::AccountInit {
                rows: &[],
                notes: &[],
                labels: &[],
                title: "ready",
            },
        )?;
        Account::edit(&mut room, edit)?;
        Account::verify(&room)?;
        let view = Account::open(&room)?;
        assert_eq!(first_name(&view)?, Some("renamed record!"));
        let first_row = view.rows()?.get(0)?.unwrap();
        assert_eq!(first_row.meta()?.id, RowId(1));
        assert_eq!(first_row.tags()?.get(0)?, Some(9));
        assert_eq!(first_row.tags()?.get(1)?, Some(10));
        assert_eq!(view.rows()?.get(1)?.unwrap().name()?, "second!");
        assert_eq!(view.notes()?.get(0)?, Some("note-1"));
        assert_eq!(view.labels()?.get(&1)?, Some("label value"));
        assert_eq!(view.title()?, "complete");
        assert_eq!(inspect(&room)?, "renamed record!");
        Ok(())
    }
}
