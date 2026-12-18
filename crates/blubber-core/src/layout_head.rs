//! Verus-only specification heads for uniform reasoning across flat and tree descriptors.
#![cfg_attr(verus_only, allow(missing_docs))]
use crate::flat_layout::FlatTable;
use crate::{FixedField, KeyDomain, KeyLayout, Layout, Leaf, VariableField};
use vstd::prelude::*;

verus! {
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub enum LayoutHead<'a> {
    Leaf(Leaf),
    Str,
    Struct {
        fixed_bytes: u32,
        fixed: Fields<'a>,
        variable: Fields<'a>,
    },
    Option {
        value: Layout,
    },
    FixedOption {
        width: u32,
        value: Layout,
    },
    List {
        element: Layout,
    },
    Map {
        key: KeyLayout,
        value: Layout,
    },
    Enum {
        layout: &'a FlatTable,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum Fields<'a> {
    Fixed(&'static [FixedField]),
    Variable(&'static [VariableField]),
    Flat {
        layout: &'a FlatTable,
        variable: bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub declaration: u16,
    pub offset: u32,
    pub layout: Layout,
}

impl Fields<'_> {
    pub open spec fn view(self) -> Seq<Field> {
        match self {
            Self::Fixed(fields) => Seq::new(fields.len() as nat, |i:int| Field {
                declaration: fields[i].declaration, offset: fields[i].offset,
                layout: *fields[i].layout,
            }),
            Self::Variable(fields) => Seq::new(fields.len() as nat, |i:int| Field {
                declaration: fields[i].declaration, offset: 0, layout: *fields[i].layout,
            }),
            Self::Flat { layout, variable } => {
                let w = layout.view(); let r = layout.root_index();
                let n = if w[r] == 11 { 0nat }
                    else { w[r + if variable { 4int } else { 3int }] as nat };
                let first = w[r+5] + if variable { 8*w[r+3] } else { 0int };
                Seq::new(n, |i:int| Field { declaration: w[first+8*i+1] as u16,
                    offset: w[first+8*i+2], layout: Layout::Flat(
                        layout.retarget(w[first+8*i+3] as int),
                    ),
                })
            },
        }
    }
    pub open spec fn len(self) -> usize { self.view().len() as usize }
    pub open spec fn is_empty(self) -> bool { self.view().len() == 0 }
    pub open spec fn get(self, index: usize) -> Field { self.view()[index as int] }
}

#[verifier::opaque]
pub open spec fn head_spec<'a>(layout: &'a Layout) -> LayoutHead<'a> {
    match layout {
        Layout::Leaf(leaf) => LayoutHead::Leaf(*leaf),
        Layout::Str => LayoutHead::Str,
        Layout::Struct { fixed_bytes, fixed, variable } => LayoutHead::Struct {
            fixed_bytes: *fixed_bytes, fixed: Fields::Fixed(fixed), variable: Fields::Variable(variable),
        },
        Layout::Option { value } => LayoutHead::Option { value: **value },
        Layout::FixedOption { width, value } => LayoutHead::FixedOption { width: *width, value: **value },
        Layout::List { element } => LayoutHead::List { element: **element },
        Layout::Map { key, value } => LayoutHead::Map { key: *key, value: **value },
        Layout::Flat(checked) => {
            let w = checked.view(); let r = checked.root_index();
            let child = Layout::Flat(checked.retarget(w[w[r+5] as int+3] as int));
            match w[r] {
                1 => LayoutHead::Leaf(Leaf::Unsigned(w[r+1] as u8)),
                2 => LayoutHead::Leaf(Leaf::Signed(w[r+1] as u8)),
                3 => LayoutHead::Leaf(Leaf::Bool),
                4 => LayoutHead::Leaf(Leaf::Raw(w[r+1])),
                5 => LayoutHead::Str,
                13 => LayoutHead::Leaf(Leaf::F32),
                14 => LayoutHead::Leaf(Leaf::F64),
                6 => LayoutHead::Option { value: child },
                7 => LayoutHead::List { element: child },
                8 => LayoutHead::Map { key: KeyLayout { width: w[r+6], domain: match w[r+7] {
                    1 => KeyDomain::Unsigned, 2 => KeyDomain::Signed,
                    3 => KeyDomain::Bool, _ => KeyDomain::Raw,
                } }, value: child },
                11 => LayoutHead::Enum { layout: checked },
                15 => LayoutHead::FixedOption { width: w[r+1], value: child },
                _ => LayoutHead::Struct { fixed_bytes: w[r+1],
                    fixed: Fields::Flat { layout: checked, variable: false },
                    variable: Fields::Flat { layout: checked, variable: true },
                },
            }
        },
    }
}

impl Layout {
    pub open spec fn head(&self) -> LayoutHead<'_> { head_spec(self) }
}
}
