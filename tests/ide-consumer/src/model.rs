//! Schema aliases across modules and a renamed Blubber v0.6 dependency.

use crate::aliases::{Labels, Notes, Rows, Text};

/// Domain-separated row identifier using `#[wire::newtype]`.
#[wire::newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RowId(pub u32);

/// Fixed-width metadata record using `#[wire::record(fixed)]`.
#[wire::record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    /// Row identifier.
    pub id: RowId,
    /// Whether this row is active.
    pub active: bool,
}

/// A variable record declared against a cross-module alias.
#[wire::record]
pub struct Record {
    /// Fixed metadata header.
    pub meta: Meta,
    /// Borrowed UTF-8 name.
    pub name: Text,
    /// Fixed numeric tags.
    pub tags: wire::FlatList<u32>,
}

/// Account whose fields resolve through aliases in another module.
#[wire::account]
pub struct Account {
    /// Variable records.
    pub rows: Rows,
    /// Chunked notes.
    pub notes: Notes,
    /// Sorted variable map values.
    pub labels: Labels,
    /// UTF-8 title.
    pub title: Text,
}

impl<'a> RecordRef<'a> {
    /// Application helper preserving the original region lifetime.
    pub fn display_name(self) -> wire::Result<&'a str> {
        self.name()
    }
}

impl RecordMut<'_> {
    /// Application helper editing sibling fields through one retained handle.
    pub fn annotate(&mut self, name: &str) -> wire::Result<()> {
        self.set_name(name)?;
        self.rb().tags()?.push(7)
    }
}

impl AccountMut<'_> {
    /// Application helper using inherent generated methods with no trait import.
    pub fn append_named(&mut self, id: u32, name: &str) -> wire::Result<()> {
        self.rows().push(RecordInit {
            meta: Meta {
                id: RowId(id),
                active: true,
            },
            name,
            tags: &[],
        })
    }
}
