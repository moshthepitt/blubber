//! Consumer of local generated methods without extension-trait imports.

#![no_std]
#![forbid(unsafe_code)]
#![deny(warnings, missing_docs)]

pub mod model;

/// Schema aliases deliberately defined outside the schema declaration module.
pub mod aliases {
    /// UTF-8 schema alias.
    pub type Text = wire::Str;
    /// Collection alias containing an aliased marker from another module.
    pub type Rows = wire::List<crate::model::Record>;
    /// Map alias with variable values.
    pub type Labels = wire::Map<u16, Text>;
}

use model::{Account, AccountEdit, AccountView, RecordEdit as RowEdit, RecordInit as RowInit};

/// Returns a selected editor through temporary projections and a marker alias.
pub fn select<'a>(account: &'a mut AccountEdit<'_>) -> wire::Result<RowEdit<'a>> {
    account.rows_mut().at_mut(0)
}

/// Reads a helper-returned reference after temporary collection views end.
pub fn first_name<'a>(account: &'a AccountView<'a>) -> wire::Result<Option<&'a str>> {
    match account.rows()?.get(0)? {
        Some(row) => row.display_name().map(Some),
        None => Ok(None),
    }
}

/// Exercises retained records, bound lists, maps, and inherent application helpers.
pub fn edit(account: &mut AccountEdit<'_>) -> wire::Result<()> {
    account.append_named("first")?;
    let mut row = select(account)?;
    row.annotate("renamed")?;
    row.name_mut()?.append(" record")?;
    {
        let mut tags = row.tags()?;
        tags.extend(&[8])?;
        tags.reborrow().fixed_mut()?.set(0, 9)?;
        tags.fixed_mut()?.set(1, 10)?;
    }
    account
        .labels_mut()
        .entry_or_insert(1, "label")?
        .append(" value")?;
    account.rows_mut().push(RowInit {
        name: "second",
        tags: &[],
    })?;
    account.rows_mut().at_mut(0)?.name_mut()?.append("!")?;
    account.rows_mut().at_mut(1)?.name_mut()?.append("!")?;
    account.set_title("complete")?;
    account.validate()
}

/// Loads an aliased account and uses its generated getters and application helper.
pub fn inspect(bytes: &[u8]) -> wire::Result<&str> {
    let account = Account::read(bytes)?;
    account.rows()?.get(0)?.unwrap().display_name()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renamed_dependency_aliases_and_inherent_helpers_execute() -> wire::Result<()> {
        let mut room = [0; 512];
        Account::init(
            &mut room,
            model::AccountInit {
                rows: &[],
                labels: &[],
                title: "ready",
            },
        )?;
        Account::edit(&mut room, edit)?;
        let view = Account::read(&room)?;
        assert_eq!(first_name(&view)?, Some("renamed record!"));
        assert_eq!(view.rows()?.get(0)?.unwrap().tags()?.get(0)?, Some(9));
        assert_eq!(view.rows()?.get(0)?.unwrap().tags()?.get(1)?, Some(10));
        assert_eq!(view.rows()?.get(1)?.unwrap().name()?, "second!");
        assert_eq!(view.labels()?.get(&1)?, Some("label value"));
        assert_eq!(view.title()?, "complete");
        assert_eq!(inspect(&room)?, "renamed record!");
        Ok(())
    }
}
