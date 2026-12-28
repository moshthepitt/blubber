//! Verus-only pure ghost schema specification model used exclusively by
//! [`crate::preservation`] to prove unbounded-depth validity preservation
//! of recursive container validity under [`crate::splice::splice_region`] and
//! [`crate::splice::splice_indexed`].
//!
//! Contains ZERO `exec` functions and compiles to ZERO bytes in production/SBF builds.

#![cfg_attr(verus_only, allow(missing_docs))]

use crate::search::lex_less;
use crate::utf8::utf8_valid;
use crate::words::{f32_bytes_valid, f64_bytes_valid, le_word, zero_bytes_valid};
use crate::{Error, ErrorKind, Result, Span, MAX_DEPTH};
use vstd::prelude::*;

verus! {

// ============================================================================
// Pure Ghost Schema Types (Zero Runtime Footprint)
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct FlatTable {
    words: &'static [u32],
    root: u32,
    budget: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum Leaf {
    Unsigned(u8),
    Signed(u8),
    Bool,
    Raw(u32),
    F32,
    F64,
}

#[derive(Clone, Copy, Debug)]
pub enum KeyDomain {
    Unsigned,
    Signed,
    Bool,
    Raw,
}

#[derive(Clone, Copy, Debug)]
pub struct KeyLayout {
    pub width: u32,
    pub domain: KeyDomain,
}

#[derive(Clone, Copy, Debug)]
pub struct FixedField {
    pub declaration: u16,
    pub layout: &'static Layout,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct VariableField {
    pub layout: &'static Layout,
    pub declaration: u16,
}

#[derive(Clone, Copy, Debug)]
pub enum Layout {
    Flat(FlatTable),
    Leaf(Leaf),
    Struct {
        fixed_bytes: u32,
        fixed: &'static [FixedField],
        variable: &'static [VariableField],
    },
    Str,
    Option {
        value: &'static Layout,
    },
    FixedOption {
        width: u32,
        value: &'static Layout,
    },
    List {
        element: &'static Layout,
    },
    Map {
        key: KeyLayout,
        value: &'static Layout,
    },
}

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

#[derive(Clone, Copy, Debug)]
pub struct EnumPartition {
    pub tag: u8,
    pub payload: Option<(Span, Layout)>,
}

// ============================================================================
// Pure Ghost FlatTable & Head Relations
// ============================================================================

pub open spec fn is_node_tag(tag: u32) -> bool {
    1 <= tag && tag <= 15 && tag != 10 && tag != 12
}

#[verifier::inline]
pub open spec fn is_fixed_leaf_tag(tag: u32) -> bool {
    1 <= tag && tag <= 14 && (tag <= 4 || tag >= 13)
}

pub open spec fn number_width(width: int) -> bool {
    width == 1 || width == 2 || width == 4 || width == 8 || width == 16
}

pub open spec fn is_fixed(words: Seq<u32>, at: int) -> bool {
    is_fixed_leaf_tag(words[at]) || (words[at] == 9 && words[at + 4] == 0)
        || (words[at] == 11 && words[at + 1] > 0)
        || words[at] == 15
}

pub open spec fn unrestricted(words: Seq<u32>, at: int) -> bool {
    words[at] == 1 || words[at] == 2 || words[at] == 4
        || (words[at] == 9 && words[at + 6] == 1)
}

#[verifier::opaque]
pub open spec fn unrestricted_fields(words: Seq<u32>, start: int, count: int) -> bool {
    forall|i: int| 0 <= i < count ==>
        #[trigger] unrestricted(words, words[start + 8 * i + 3] as int)
}

pub open spec fn field_valid(words: Seq<u32>, at: int) -> bool {
    &&& 0 <= at && at % 8 == 0 && at + 8 <= words.len()
    &&& words[at] == 10
    &&& words[at + 1] < 65535
    &&& words[at + 3] < at
    &&& words[at + 3] % 8 == 0
    &&& is_node_tag(words[words[at + 3] as int])
    &&& words[at + 4] < 65535 && words[at + 5] == 0
    &&& words[at + 6] == 0 && words[at + 7] == 0
}

pub open spec fn variant_valid(words: Seq<u32>, at: int) -> bool {
    &&& 0 <= at && at % 8 == 0 && at + 8 <= words.len()
    &&& words[at] == 12 && words[at + 1] <= 255
    &&& words[at + 4] == 0 && words[at + 5] == 0
    &&& words[at + 6] == 0 && words[at + 7] == 0
    &&& if words[at + 2] == 0 {
        words[at + 3] == 0
    } else {
        let child = words[at + 3] as int;
        words[at + 2] == 1 && child < at && child % 8 == 0 && is_node_tag(words[child])
    }
}

pub open spec fn variant_depth(words: Seq<u32>, at: int) -> int {
    if words[at + 2] == 0 { 0 }
    else { words[words[at + 3] as int + 2] as int }
}

pub open spec fn variant_width(words: Seq<u32>, at: int) -> int {
    if words[at + 2] == 0 { 0 }
    else { words[words[at + 3] as int + 1] as int }
}

pub open spec fn enum_variant_valid(words: Seq<u32>, root: int, i: int) -> bool {
    let start = words[root + 5] as int;
    let at = start + 8 * i;
    let child = words[at + 3] as int;
    let width = words[root + 1] as int;
    &&& variant_valid(words, at)
    &&& (i > 0 ==> words[at - 7] < words[at + 1])
    &&& (words[at + 2] == 1 ==> child < start)
    &&& (width > 0 ==> if words[at + 2] == 0 { width >= 1 } else {
        is_fixed(words, child) && words[child + 1] > 0 && 1 + words[child + 1] <= width
    })
    &&& variant_depth(words, at) < words[root + 2]
}

#[verifier::opaque]
pub open spec fn enum_node_valid(words: Seq<u32>, root: int) -> bool {
    let count = words[root + 3] as int;
    let start = words[root + 5] as int;
    &&& 1 <= count <= 256
    &&& start + 8 * count == root && start % 8 == 0
    &&& words[root + 4] == 0 && words[root + 6] == 0 && words[root + 7] == 0
    &&& forall|i: int| 0 <= i < count ==> #[trigger] enum_variant_valid(words, root, i)
    &&& exists|i: int| 0 <= i < count
        && #[trigger] variant_depth(words, start + 8 * i) + 1 == words[root + 2]
    &&& (words[root + 1] > 0 ==> exists|i: int| 0 <= i < count
        && #[trigger] variant_width(words, start + 8 * i) + 1 == words[root + 1])
}

pub open spec fn variant_index(words: Seq<u32>, root: int, tag: u8, i: int) -> int
    decreases words[root + 3] - i,
{
    if i >= words[root + 3] || words[words[root + 5] + 8 * i + 1] == tag { i }
    else { variant_index(words, root, tag, i + 1) }
}

pub open spec fn struct_fields(
    words: Seq<u32>, at: int, start: int, nf: int, nv: int,
    i: int, j: int, offset: int, depth: int,
) -> bool
    decreases nf + nv - i - j,
{
    if !(0 <= i <= nf && 0 <= j <= nv) { false }
    else if i == nf && j == nv { offset == words[at + 1] }
    else if i < nf && (j == nv || words[start + 8 * i + 1] <= words[start + 8 * (nf + j) + 1]) {
        let f = start + 8 * i;
        let child = words[f + 3] as int;
        &&& field_valid(words, f) && child < start
        &&& words[f + 1] == i + j && words[f + 2] == offset
        &&& words[start + 8 * (i + j) + 4] == i
        &&& is_fixed(words, child) && words[child + 1] > 0
        &&& offset + words[child + 1] <= u32::MAX
        &&& words[child + 2] < depth
        &&& struct_fields(words, at, start, nf, nv, i + 1, j, offset + words[child + 1], depth)
    } else {
        let f = start + 8 * (nf + j);
        let child = words[f + 3] as int;
        &&& field_valid(words, f) && child < start
        &&& words[f + 1] == i + j && words[f + 2] == 0
        &&& words[start + 8 * (i + j) + 4] == nf + j
        &&& !is_fixed(words, child) && words[child + 2] < depth
        &&& struct_fields(words, at, start, nf, nv, i, j + 1, offset, depth)
    }
}

pub open spec fn field_depth(words: Seq<u32>, start: int, index: int) -> int {
    words[words[start + 8 * index + 3] as int + 2] as int
}

pub open spec fn node_valid(words: Seq<u32>, at: int, budget: int) -> bool {
    &&& 0 <= at && at % 8 == 0 && at + 8 <= words.len()
    &&& 1 <= words[at + 2] <= budget
    &&& match words[at] {
        1 | 2 | 3 | 4 | 5 | 13 | 14 => {
            &&& words[at + 2] == 1
            &&& words[at + 3] == 0 && words[at + 4] == 0 && words[at + 5] == 0
            &&& words[at + 6] == 0 && words[at + 7] == 0
            &&& match words[at] {
                1 | 2 => number_width(words[at + 1] as int),
                3 => words[at + 1] == 1,
                4 => words[at + 1] > 0,
                13 => words[at + 1] == 4,
                14 => words[at + 1] == 8,
                _ => words[at + 1] == 0,
            }
        },
        6 | 7 | 8 => {
            let f = at - 8;
            let child = words[f + 3] as int;
            &&& at >= 8 && field_valid(words, f) && child < f
            &&& words[f + 1] == 0 && words[f + 2] == 0 && words[f + 4] == 0
            &&& words[at + 1] == 0 && words[at + 3] == 0
            &&& words[at + 4] == 1 && words[at + 5] == f
            &&& words[at + 2] == words[child + 2] + 1
            &&& if words[at] == 8 {
                match words[at + 7] {
                    1 | 2 => number_width(words[at + 6] as int),
                    3 => words[at + 6] == 1,
                    4 => words[at + 6] > 0,
                    _ => false,
                }
            } else { words[at + 6] == 0 && words[at + 7] == 0 }
        },
        9 => {
            let nf = words[at + 3] as int;
            let nv = words[at + 4] as int;
            let start = words[at + 5] as int;
            &&& 0 < nf + nv <= 65535
            &&& start + 8 * (nf + nv) == at
            &&& words[at + 6] <= 1 && words[at + 7] == 0
            &&& (words[at + 6] == 1 ==> nv == 0 && unrestricted_fields(words, start, nf))
            &&& (nv > 0 || words[at + 1] > 0)
            &&& struct_fields(words, at, start, nf, nv, 0, 0, 0, words[at + 2] as int)
            &&& exists|i: int| 0 <= i < nf + nv
                && #[trigger] field_depth(words, start, i) + 1 == words[at + 2]
        },
        11 => enum_node_valid(words, at),
        15 => {
            let f = at - 8;
            let child = words[f + 3] as int;
            &&& at >= 8 && field_valid(words, f) && child < f
            &&& words[f + 1] == 0 && words[f + 2] == 0 && words[f + 4] == 0
            &&& words[at + 3] == 0 && words[at + 4] == 1 && words[at + 5] == f
            &&& words[at + 6] == 0 && words[at + 7] == 0
            &&& is_fixed(words, child) && words[child + 1] > 0
            &&& words[at + 1] == words[child + 1] + 1
            &&& words[at + 2] == words[child + 2] + 1
        },
        _ => false,
    }
}

pub open spec fn layout_valid(words: Seq<u32>, root: int, budget: int) -> bool {
    &&& 0 < budget <= MAX_DEPTH
    &&& words.len() > 0 && words.len() % 8 == 0 && words.len() <= u32::MAX
    &&& 0 <= root < words.len() && root % 8 == 0
    &&& is_node_tag(words[root])
    &&& forall|i: int| 0 <= i < words.len() / 8 ==>
        (#[trigger] node_valid(words, 8 * i, budget) || field_valid(words, 8 * i)
            || variant_valid(words, 8 * i))
}

impl FlatTable {
    pub closed spec fn view(self) -> Seq<u32> { self.words@ }
    pub closed spec fn root_index(self) -> int { self.root as int }
    pub closed spec fn depth_budget(self) -> int { self.budget as int }

    pub closed spec fn retarget(self, root: int) -> Self {
        Self { words: self.words, root: root as u32, budget: self.budget }
    }

    pub open spec fn valid(self) -> bool {
        layout_valid(self.view(), self.root_index(), self.depth_budget())
    }

    pub proof fn metadata(self)
        requires self.valid(),
        ensures node_valid(self.view(), self.root_index(), self.depth_budget()),
    {
        assert(node_valid(self.words@, 8 * (self.root / 8), self.budget as int)
            || field_valid(self.words@, 8 * (self.root / 8))
            || variant_valid(self.words@, 8 * (self.root / 8)));
    }

    pub proof fn retarget_valid(self, root: int)
        requires self.valid(), 0 <= root < self.view().len(), root % 8 == 0,
            is_node_tag(self.view()[root]),
        ensures self.retarget(root).valid(), self.retarget(root).view() == self.view(),
            self.retarget(root).root_index() == root,
            self.retarget(root).depth_budget() == self.depth_budget(),
            node_valid(self.view(), root, self.depth_budget()),
    {
        assert(node_valid(self.words@, 8 * (root / 8), self.budget as int)
            || field_valid(self.words@, 8 * (root / 8))
            || variant_valid(self.words@, 8 * (root / 8)));
    }

    pub(crate) proof fn variant_metadata(self, index: int)
        requires self.valid(), self.view()[self.root_index()] == 11,
            0 <= index < self.view()[self.root_index() + 3],
        ensures
            enum_variant_valid(self.view(), self.root_index(), index),
            ({
                let w = self.view();
                let r = self.root_index();
                let at = w[r + 5] + 8 * index;
                let child = w[at + 3] as int;
                &&& 0 <= at && at + 8 <= r
                &&& w[at + 2] == 1 ==> self.retarget(child).valid()
                    && self.retarget(child).root_index() == child
                    && self.retarget(child).view() == w
                    && node_valid(w, child, self.depth_budget())
            }),
    {
        self.metadata();
        reveal(enum_node_valid);
        let w = self.view();
        let at = w[self.root_index() + 5] + 8 * index;
        assert(enum_variant_valid(w, self.root_index(), index));
        if w[at + 2] == 1 {
            self.retarget_valid(w[at + 3] as int);
        }
    }
}

impl Fields<'_> {
    pub open spec fn view(self) -> Seq<Field> {
        match self {
            Self::Fixed(fields) => Seq::new(fields.len() as nat, |i: int| Field {
                declaration: fields[i].declaration,
                offset: fields[i].offset,
                layout: *fields[i].layout,
            }),
            Self::Variable(fields) => Seq::new(fields.len() as nat, |i: int| Field {
                declaration: fields[i].declaration,
                offset: 0,
                layout: *fields[i].layout,
            }),
            Self::Flat { layout, variable } => {
                let w = layout.view();
                let r = layout.root_index();
                let n = if w[r] == 11 { 0nat }
                    else { w[r + if variable { 4int } else { 3int }] as nat };
                let first = w[r + 5] + if variable { 8 * w[r + 3] } else { 0int };
                Seq::new(n, |i: int| Field {
                    declaration: w[first + 8 * i + 1] as u16,
                    offset: w[first + 8 * i + 2],
                    layout: Layout::Flat(layout.retarget(w[first + 8 * i + 3] as int)),
                })
            },
        }
    }

    pub open spec fn len(self) -> usize { self.view().len() as usize }
}

#[verifier::opaque]
pub open spec fn head_spec<'a>(layout: &'a Layout) -> LayoutHead<'a> {
    match layout {
        Layout::Leaf(leaf) => LayoutHead::Leaf(*leaf),
        Layout::Str => LayoutHead::Str,
        Layout::Struct { fixed_bytes, fixed, variable } => LayoutHead::Struct {
            fixed_bytes: *fixed_bytes,
            fixed: Fields::Fixed(fixed),
            variable: Fields::Variable(variable),
        },
        Layout::Option { value } => LayoutHead::Option { value: **value },
        Layout::FixedOption { width, value } => LayoutHead::FixedOption { width: *width, value: **value },
        Layout::List { element } => LayoutHead::List { element: **element },
        Layout::Map { key, value } => LayoutHead::Map { key: *key, value: **value },
        Layout::Flat(checked) => {
            let w = checked.view();
            let r = checked.root_index();
            let child = Layout::Flat(checked.retarget(w[w[r + 5] as int + 3] as int));
            match w[r] {
                1 => LayoutHead::Leaf(Leaf::Unsigned(w[r + 1] as u8)),
                2 => LayoutHead::Leaf(Leaf::Signed(w[r + 1] as u8)),
                3 => LayoutHead::Leaf(Leaf::Bool),
                4 => LayoutHead::Leaf(Leaf::Raw(w[r + 1])),
                5 => LayoutHead::Str,
                13 => LayoutHead::Leaf(Leaf::F32),
                14 => LayoutHead::Leaf(Leaf::F64),
                6 => LayoutHead::Option { value: child },
                7 => LayoutHead::List { element: child },
                8 => LayoutHead::Map {
                    key: KeyLayout {
                        width: w[r + 6],
                        domain: match w[r + 7] {
                            1 => KeyDomain::Unsigned,
                            2 => KeyDomain::Signed,
                            3 => KeyDomain::Bool,
                            _ => KeyDomain::Raw,
                        },
                    },
                    value: child,
                },
                11 => LayoutHead::Enum { layout: checked },
                15 => LayoutHead::FixedOption { width: w[r + 1], value: child },
                _ => LayoutHead::Struct {
                    fixed_bytes: w[r + 1],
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

// ============================================================================
// Descriptor Validity & Width Specs
// ============================================================================

pub open spec fn numeric_width(width: int) -> bool {
    width == 1 || width == 2 || width == 4 || width == 8 || width == 16
}

pub open spec fn width_spec(layout: Layout) -> Option<u32> {
    match layout.head() {
        LayoutHead::Leaf(Leaf::Unsigned(width) | Leaf::Signed(width)) => Some(width as u32),
        LayoutHead::Leaf(Leaf::Bool) => Some(1u32),
        LayoutHead::Leaf(Leaf::Raw(width)) => Some(width),
        LayoutHead::Leaf(Leaf::F32) => Some(4u32),
        LayoutHead::Leaf(Leaf::F64) => Some(8u32),
        LayoutHead::Struct { fixed_bytes, fixed: _, variable } =>
            if variable.len() == 0 { Some(fixed_bytes) } else { None },
        LayoutHead::Enum { layout } => {
            let width = layout.view()[layout.root_index() + 1];
            if width > 0 { Some(width) } else { None }
        },
        LayoutHead::FixedOption { width, value: _ } => Some(width),
        _ => None,
    }
}

pub open spec fn descriptor_fields(
    fixed: Seq<Field>, variable: Seq<Field>, fixed_bytes: u32,
    i: int, j: int, offset: int, budget: nat,
) -> bool
    decreases budget, 0int, fixed.len() + variable.len() - i - j,
{
    if !(0 <= i <= fixed.len() && 0 <= j <= variable.len()) { false }
    else if i == fixed.len() && j == variable.len() { offset == fixed_bytes }
    else if i < fixed.len()
        && (j == variable.len() || fixed[i].declaration <= variable[j].declaration) {
        let field = fixed[i];
        match width_spec(field.layout) {
            Some(width) => width > 0 && field.declaration == i + j
                && field.offset == offset && offset + width <= u32::MAX
                && budget > 0 && descriptor_valid(field.layout, (budget - 1) as nat)
                && descriptor_fields(fixed, variable, fixed_bytes, i + 1, j, offset + width, budget),
            None => false,
        }
    } else {
        variable[j].declaration == i + j && width_spec(variable[j].layout).is_none()
            && budget > 0 && descriptor_valid(variable[j].layout, (budget - 1) as nat)
            && descriptor_fields(fixed, variable, fixed_bytes, i, j + 1, offset, budget)
    }
}

#[verifier::opaque]
pub open spec fn enum_certificate(checked: FlatTable) -> bool {
    checked.valid()
}

pub open spec fn descriptor_valid(layout: Layout, budget: nat) -> bool
    decreases budget, 1int, 0int,
{
    0 < budget <= MAX_DEPTH && match layout.head() {
        LayoutHead::Leaf(Leaf::Unsigned(width) | Leaf::Signed(width)) => numeric_width(width as int),
        LayoutHead::Leaf(Leaf::Raw(width)) => width > 0,
        LayoutHead::Leaf(Leaf::Bool) | LayoutHead::Str => true,
        LayoutHead::Leaf(Leaf::F32) | LayoutHead::Leaf(Leaf::F64) => true,
        LayoutHead::Option { value } | LayoutHead::Map { key: _, value } =>
            descriptor_valid(value, (budget - 1) as nat) && match layout.head() {
                LayoutHead::Map { key, value: _ } => match key.domain {
                    KeyDomain::Unsigned | KeyDomain::Signed => numeric_width(key.width as int),
                    KeyDomain::Bool => key.width == 1,
                    KeyDomain::Raw => key.width > 0,
                },
                _ => true,
            },
        LayoutHead::List { element } => descriptor_valid(element, (budget - 1) as nat),
        LayoutHead::Struct { fixed_bytes, fixed, variable } =>
            0 < fixed.len() + variable.len() <= 65535
            && (variable.len() > 0 || fixed_bytes > 0)
            && descriptor_fields(fixed.view(), variable.view(), fixed_bytes, 0, 0, 0, budget),
        LayoutHead::Enum { layout } => enum_certificate(*layout)
            && layout.view()[layout.root_index() + 2] <= budget,
        LayoutHead::FixedOption { width, value } =>
            match width_spec(value) {
                Some(child_width) => child_width > 0 && width == child_width + 1
                    && descriptor_valid(value, (budget - 1) as nat),
                None => false,
            },
    }
}

pub(crate) proof fn certified_width(checked: FlatTable)
    requires checked.valid(),
    ensures width_spec(Layout::Flat(checked)) ==
        if is_fixed(checked.view(), checked.root_index()) {
            Some(checked.view()[checked.root_index() + 1])
        } else { None },
{
    checked.metadata();
    reveal(head_spec);
}

proof fn certified_fields(
    checked: FlatTable, i: int, j: int, offset: int, budget: nat,
)
    requires checked.valid(), checked.view()[checked.root_index()] == 9,
        0 < budget <= MAX_DEPTH,
        checked.view()[checked.root_index() + 2] <= budget,
        struct_fields(
            checked.view(), checked.root_index(),
            checked.view()[checked.root_index() + 5] as int,
            checked.view()[checked.root_index() + 3] as int,
            checked.view()[checked.root_index() + 4] as int,
            i, j, offset, checked.view()[checked.root_index() + 2] as int,
        ),
    ensures descriptor_fields(
        Fields::Flat { layout: &checked, variable: false }.view(),
        Fields::Flat { layout: &checked, variable: true }.view(),
        checked.view()[checked.root_index() + 1], i, j, offset, budget,
    ),
    decreases budget, 0int,
        checked.view()[checked.root_index() + 3] + checked.view()[checked.root_index() + 4] - i - j,
{
    let w = checked.view();
    let r = checked.root_index();
    let nf = w[r + 3] as int;
    let nv = w[r + 4] as int;
    let start = w[r + 5] as int;
    reveal_with_fuel(struct_fields, 2);
    reveal_with_fuel(descriptor_fields, 2);
    if i < nf || j < nv {
        let fixed = i < nf && (j == nv || w[start + 8 * i + 1] <= w[start + 8 * (nf + j) + 1]);
        let index = if fixed { i } else { nf + j };
        let f = start + 8 * index;
        let child = w[f + 3] as int;
        checked.retarget_valid(child);
        certified_width(checked.retarget(child));
        certified_descriptor(checked.retarget(child), (budget - 1) as nat);
        if fixed {
            certified_fields(checked, i + 1, j, offset + w[child + 1], budget);
        } else {
            certified_fields(checked, i, j + 1, offset, budget);
        }
    }
}

pub(crate) proof fn certified_descriptor(checked: FlatTable, budget: nat)
    requires checked.valid(), 0 < budget <= MAX_DEPTH,
        checked.view()[checked.root_index() + 2] <= budget,
    ensures descriptor_valid(Layout::Flat(checked), budget),
    decreases budget, 1int, 0int,
{
    checked.metadata();
    reveal(head_spec);
    let w = checked.view();
    let r = checked.root_index();
    match w[r] {
        6 | 7 | 8 | 15 => {
            let child = w[w[r + 5] as int + 3] as int;
            checked.retarget_valid(child);
            if w[r] == 15 { certified_width(checked.retarget(child)); }
            certified_descriptor(checked.retarget(child), (budget - 1) as nat);
        },
        9 => { certified_fields(checked, 0, 0, 0, budget); },
        11 => { reveal(enum_certificate); },
        _ => {},
    }
}

// ============================================================================
// Pure Ghost Leaf, Option & Enum Specs
// ============================================================================

#[verifier::opaque]
pub open spec fn fixed_option_shape(bytes: Seq<u8>) -> bool {
    bytes.len() >= 1 && (bytes[0] == 0 || bytes[0] == 1)
}

#[verifier::opaque]
pub open spec fn fixed_option_padding_valid(bytes: Seq<u8>) -> bool {
    bytes.len() >= 1 && (bytes[0] == 1 || zero_bytes_valid(bytes.subrange(1, bytes.len() as int)))
}

pub open spec fn enum_padding_start(partition: EnumPartition) -> u32 {
    match partition.payload {
        Some((span, _)) => span.end,
        None => 1u32,
    }
}

#[verifier::opaque]
pub open spec fn enum_child_span(bytes: Seq<u8>, layout: Layout) -> Span {
    match enum_partition(bytes, layout) {
        Ok(p) if p.payload.is_some() => p.payload.unwrap().0,
        _ => Span { start: 1, end: bytes.len() as u32 },
    }
}

#[verifier::opaque]
pub open spec fn enum_padding_valid(bytes: Seq<u8>, layout: Layout) -> bool {
    match enum_partition(bytes, layout) {
        Ok(partition) => {
            let start = enum_padding_start(partition) as int;
            start <= bytes.len() && zero_bytes_valid(bytes.subrange(start, bytes.len() as int))
        },
        Err(_) => false,
    }
}

pub open spec fn fixed_value_valid(bytes: Seq<u8>, layout: Layout, budget: nat) -> bool
    decreases budget, 1int, 0int,
{
    budget > 0 && bytes.len() <= u32::MAX
        && width_spec(layout) == Some(bytes.len() as u32)
        && match layout.head() {
            LayoutHead::Leaf(Leaf::Bool) => bytes.len() == 1 && bytes[0] <= 1,
            LayoutHead::Leaf(Leaf::F32) => f32_bytes_valid(bytes),
            LayoutHead::Leaf(Leaf::F64) => f64_bytes_valid(bytes),
            LayoutHead::Leaf(_) => true,
            LayoutHead::Struct { fixed_bytes: _, fixed, variable } => variable.len() == 0
                && fixed_fields_valid(bytes, fixed.view(), 0, budget),
            LayoutHead::Enum { .. } => match enum_partition(bytes, layout) {
                Ok(partition) => {
                    let pad_start = enum_padding_start(partition) as int;
                    pad_start <= bytes.len()
                        && zero_bytes_valid(bytes.subrange(pad_start, bytes.len() as int))
                        && if let Some((span, child)) = partition.payload {
                            fixed_value_valid(
                                bytes.subrange(span.start as int, span.end as int),
                                child,
                                (budget - 1) as nat,
                            )
                        } else { true }
                },
                Err(_) => false,
            },
            LayoutHead::FixedOption { width: _, value } =>
                bytes.len() >= 1 && if bytes[0] == 0 {
                    zero_bytes_valid(bytes.subrange(1, bytes.len() as int))
                } else if bytes[0] == 1 {
                    fixed_value_valid(bytes.subrange(1, bytes.len() as int), value, (budget - 1) as nat)
                } else {
                    false
                },
            _ => false,
        }
}

pub open spec fn fixed_fields_valid(
    bytes: Seq<u8>, fixed: Seq<Field>, i: int, budget: nat,
) -> bool
    decreases budget, 0int, fixed.len() - i,
{
    if !(0 <= i <= fixed.len()) { false }
    else if i == fixed.len() { true }
    else {
        let field = fixed[i];
        match width_spec(field.layout) {
            Some(width) => budget > 0
                && 0 <= field.offset <= field.offset + width <= bytes.len()
                && fixed_value_valid(
                    bytes.subrange(field.offset as int, field.offset as int + width),
                    field.layout,
                    (budget - 1) as nat,
                )
                && fixed_fields_valid(bytes, fixed, i + 1, budget),
            None => false,
        }
    }
}

pub open spec fn option_shape(bytes: Seq<u8>, layout: Layout) -> bool {
    match layout.head() {
        LayoutHead::Option { value } => 1 <= bytes.len() <= u32::MAX
            && (if bytes[0] == 0 {
                bytes.len() == 1
            } else {
                bytes[0] == 1 && match width_spec(value) {
                    Some(width) => bytes.len() == 1 + width,
                    None => true,
                }
            }),
        _ => false,
    }
}

pub open spec fn tagged_extent(len: int, present: bool, width: Option<u32>) -> Result<Option<Span>> {
    if !present {
        if len == 1 { Ok(None) }
        else { Err(Error::Fault { kind: ErrorKind::InvalidBoundary, offset: 1 }) }
    } else if width.is_some() && width.unwrap() == u32::MAX {
        Err(Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: Error::NO_OFFSET })
    } else if width.is_some() && len < 1 + width.unwrap() {
        Err(Error::Fault { kind: ErrorKind::Truncated, offset: 1 })
    } else if width.is_some() && len != 1 + width.unwrap() {
        Err(Error::Fault { kind: ErrorKind::InvalidBoundary, offset: (1 + width.unwrap()) as u32 })
    } else {
        Ok(Some(Span { start: 1, end: len as u32 }))
    }
}

pub proof fn tagged_value_extent(len: int, present: bool, width: Option<u32>)
    requires 1 <= len <= u32::MAX,
    ensures
        tagged_extent(len, present, width).is_ok()
            == (if present { width.is_none() || len == 1 + width.unwrap() } else { len == 1 }),
        tagged_extent(len, present, width).is_ok() ==> tagged_extent(len, present, width).unwrap()
            == if present { Some(Span { start: 1, end: len as u32 }) } else { None },
        tagged_extent(len, present, width).is_err()
            ==> crate::error::fault_within(tagged_extent(len, present, width).unwrap_err(), len as nat),
{
}

pub open spec fn enum_variant_child(checked: FlatTable, i: int) -> Option<Layout> {
    let w = checked.view();
    let at = w[checked.root_index() + 5] + 8 * i;
    if w[at + 2] == 1 { Some(Layout::Flat(checked.retarget(w[at + 3] as int))) }
    else { None }
}

pub open spec fn fixed_enum_extent(len: int, total_width: u32, child_width: Option<u32>) -> Result<Option<Span>> {
    if len < total_width {
        Err(Error::Fault { kind: ErrorKind::Truncated, offset: 1 })
    } else if len != total_width {
        Err(Error::Fault { kind: ErrorKind::InvalidBoundary, offset: total_width })
    } else {
        match child_width {
            Some(width) => Ok(Some(Span { start: 1, end: (1 + width) as u32 })),
            None => Ok(None),
        }
    }
}

#[verifier::opaque]
pub open spec fn enum_partition(bytes: Seq<u8>, layout: Layout) -> Result<EnumPartition> {
    if let LayoutHead::Enum { layout: checked } = layout.head() {
        if !descriptor_valid(layout, MAX_DEPTH as nat) {
            Err(Error::Fault { kind: ErrorKind::InvalidSchema, offset: Error::NO_OFFSET })
        } else if bytes.len() > u32::MAX {
            Err(Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: Error::NO_OFFSET })
        } else if bytes.len() == 0 {
            Err(Error::Fault { kind: ErrorKind::Truncated, offset: 0 })
        } else {
            let i = variant_index(checked.view(), checked.root_index(), bytes[0], 0);
            if i >= checked.view()[checked.root_index() + 3] {
                Err(Error::Fault { kind: ErrorKind::InvalidTag, offset: 0 })
            } else {
                let child = enum_variant_child(*checked, i);
                let width = if child.is_some() { width_spec(child.unwrap()) } else { None };
                let total_width = checked.view()[checked.root_index() + 1];
                let extent = if total_width > 0 {
                    fixed_enum_extent(bytes.len() as int, total_width, width)
                } else {
                    tagged_extent(bytes.len() as int, child.is_some(), width)
                };
                match extent {
                    Ok(span) => Ok(EnumPartition {
                        tag: bytes[0],
                        payload: if child.is_some() {
                            Some((span.unwrap(), child.unwrap()))
                        } else { None },
                    }),
                    Err(error) => Err(error),
                }
            }
        }
    } else {
        Err(Error::Fault { kind: ErrorKind::InvalidSchema, offset: Error::NO_OFFSET })
    }
}

proof fn variant_index_lower_bound(words: Seq<u32>, root: int, tag: u8, i: int)
    ensures i <= variant_index(words, root, tag, i),
    decreases words[root + 3] - i,
{
    reveal_with_fuel(variant_index, 2);
    if i < words[root + 3] && words[words[root + 5] + 8 * i + 1] != tag {
        variant_index_lower_bound(words, root, tag, i + 1);
    }
}

pub proof fn enum_partition_metadata(bytes: Seq<u8>, layout: Layout, budget: nat)
    requires descriptor_valid(layout, budget), matches!(layout.head(), LayoutHead::Enum { .. }),
    ensures ({
        match enum_partition(bytes, layout) {
            Ok(partition) => {
                &&& 1 <= bytes.len() <= u32::MAX
                &&& partition.tag == bytes[0]
                &&& (width_spec(layout).is_some() ==> width_spec(layout).unwrap() == bytes.len())
                &&& if let Some((span, child)) = partition.payload {
                    &&& span.start == 1
                    &&& span.start <= span.end <= bytes.len()
                    &&& (width_spec(layout).is_none() ==> span.end == bytes.len())
                    &&& budget > 1 && matches!(child, Layout::Flat(_))
                    &&& descriptor_valid(child, (budget - 1) as nat)
                    &&& (width_spec(layout).is_some()
                        ==> width_spec(child) == Some((span.end - span.start) as u32))
                } else {
                    width_spec(layout).is_none() ==> bytes.len() == 1
                }
            },
            Err(error) => width_spec(layout).is_some() && width_spec(layout).unwrap() == bytes.len()
                ==> error == (Error::Fault { kind: ErrorKind::InvalidTag, offset: 0 }),
        }
    }),
{
    reveal(enum_partition);
    reveal(head_spec);
    reveal(enum_certificate);
    if let LayoutHead::Enum { layout: checked } = layout.head() {
        let w = checked.view();
        let r = checked.root_index();
        checked.metadata();
        certified_descriptor(*checked, MAX_DEPTH as nat);
        certified_width(*checked);
        reveal(enum_node_valid);
        let i = variant_index(w, r, bytes[0], 0);
        if 0 < bytes.len() <= u32::MAX && i < w[r + 3] {
            variant_index_lower_bound(w, r, bytes[0], 0);
            checked.variant_metadata(i);
            let child = enum_variant_child(*checked, i);
            let width = if let Some(Layout::Flat(child)) = child {
                certified_descriptor(child, (budget - 1) as nat);
                certified_width(child);
                width_spec(Layout::Flat(child))
            } else { None };
            if w[r + 1] == 0 {
                tagged_value_extent(bytes.len() as int, child.is_some(), width);
            }
        }
    }
}

pub(crate) proof fn enum_payload_replacement(
    before: Seq<u8>, after: Seq<u8>, layout: Layout, child: Layout,
)
    requires layout.head() is Enum, descriptor_valid(layout, MAX_DEPTH as nat),
        enum_partition(before, layout).is_ok(),
        enum_partition(before, layout).unwrap().payload.is_some(),
        enum_partition(before, layout).unwrap().payload.unwrap().1 == child,
        1 <= after.len() <= u32::MAX, after[0] == before[0],
        width_spec(layout).is_some() ==> after.len() == width_spec(layout).unwrap(),
        width_spec(layout).is_none() && width_spec(child).is_some()
            ==> after.len() == 1 + width_spec(child).unwrap(),
    ensures enum_partition(after, layout) == Ok(EnumPartition {
        tag: before[0],
        payload: Some((
            Span {
                start: 1,
                end: if width_spec(layout).is_some() {
                    (1 + width_spec(child).unwrap()) as u32
                } else { after.len() as u32 },
            },
            child,
        )),
    }),
        width_spec(layout).is_some() ==> width_spec(layout).unwrap() == after.len(),
{
    enum_partition_metadata(before, layout, MAX_DEPTH as nat);
    reveal(enum_partition);
}

// ============================================================================
// Pure Ghost Container Shapes & Spans (Struct / List / Map)
// ============================================================================

pub(crate) mod struct_layout {
    use super::*;

    verus! {
    pub open spec fn directory_size(count: int) -> int {
        if count > 0 { 4 * (count - 1) } else { 0 }
    }

    pub open spec fn payload_start(layout: Layout) -> int {
        match layout.head() {
            LayoutHead::Struct { fixed_bytes, fixed: _, variable } =>
                fixed_bytes as int + directory_size(variable.len() as int),
            _ => 0,
        }
    }

    pub open spec fn struct_shape(bytes: Seq<u8>, layout: Layout) -> bool {
        match layout.head() {
            LayoutHead::Struct { fixed_bytes, fixed: _, variable } => {
                let p = payload_start(layout);
                &&& bytes.len() <= u32::MAX
                &&& p <= bytes.len()
                &&& if variable.len() == 0 {
                    bytes.len() == fixed_bytes
                } else {
                    forall|i: int| 0 <= i < variable.len() - 1 ==> {
                        let end = #[trigger] le_word(bytes, fixed_bytes as int + 4 * i);
                        &&& end <= bytes.len() - p
                        &&& if i == 0 { 0 <= end }
                            else { le_word(bytes, fixed_bytes as int + 4 * (i - 1)) <= end }
                    }
                }
            },
            _ => false,
        }
    }

    pub open spec fn variable_span(bytes: Seq<u8>, layout: Layout, index: u16) -> Span {
        match layout.head() {
            LayoutHead::Struct { fixed_bytes, fixed: _, variable } => {
                let p = payload_start(layout);
                Span {
                    start: (p + if index == 0 { 0int }
                        else { le_word(bytes, fixed_bytes as int + 4 * (index as int - 1)) }) as u32,
                    end: if index as int + 1 == variable.len() { bytes.len() as u32 }
                        else { (p + le_word(bytes, fixed_bytes as int + 4 * index)) as u32 },
                }
            },
            _ => Span { start: 0, end: 0 },
        }
    }
    }
}

pub(crate) mod list_layout {
    use super::*;

    verus! {
    pub open spec fn element_width(layout: Layout) -> Option<u32> {
        match layout.head() {
            LayoutHead::List { element } => width_spec(element),
            _ => None,
        }
    }

    pub open spec fn payload_start(bytes: Seq<u8>, layout: Layout) -> int {
        if element_width(layout).is_some() { 4 }
        else { 4 + struct_layout::directory_size(le_word(bytes, 0)) }
    }

    pub open spec fn list_shape(bytes: Seq<u8>, layout: Layout) -> bool {
        match layout.head() {
            LayoutHead::List { element } => {
                &&& 4 <= bytes.len() <= u32::MAX
                &&& match width_spec(element) {
                    Some(width) => bytes.len() == 4 + le_word(bytes, 0) * width,
                    None => {
                        let count = le_word(bytes, 0);
                        let p = payload_start(bytes, layout);
                        &&& p <= bytes.len()
                        &&& if count == 0 {
                            bytes.len() == 4
                        } else {
                            forall|i: int| 0 <= i < count - 1 ==> {
                                let end = #[trigger] le_word(bytes, 4 + 4 * i);
                                &&& end <= bytes.len() - p
                                &&& if i == 0 { 0 <= end }
                                    else { le_word(bytes, 4 + 4 * (i - 1)) <= end }
                            }
                        }
                    },
                }
            },
            _ => false,
        }
    }

    pub open spec fn element_span(bytes: Seq<u8>, layout: Layout, index: u32) -> Span {
        match element_width(layout) {
            Some(width) => Span {
                start: (4 + index as int * width) as u32,
                end: (4 + (index as int + 1) * width) as u32,
            },
            None => {
                let p = payload_start(bytes, layout);
                Span {
                    start: (p + if index == 0 { 0int }
                        else { le_word(bytes, 4 + 4 * (index as int - 1)) }) as u32,
                    end: if index as int + 1 == le_word(bytes, 0) { bytes.len() as u32 }
                        else { (p + le_word(bytes, 4 + 4 * index)) as u32 },
                }
            },
        }
    }
    }
}

pub(crate) mod map_layout {
    use super::*;

    verus! {
    pub open spec fn key_width(layout: Layout) -> u32 {
        match layout.head() { LayoutHead::Map { key, .. } => key.width, _ => 0u32 }
    }

    pub open spec fn value_width(layout: Layout) -> Option<u32> {
        match layout.head() { LayoutHead::Map { value, .. } => width_spec(value), _ => None }
    }

    pub open spec fn entry_stride(layout: Layout) -> int {
        key_width(layout) as int + match value_width(layout) {
            Some(width) => width as int,
            None => 4int,
        }
    }

    pub open spec fn payload_start(bytes: Seq<u8>, layout: Layout) -> int {
        if value_width(layout).is_some() { 4 }
        else { 4 + le_word(bytes, 0) * entry_stride(layout) }
    }

    pub open spec fn map_shape(bytes: Seq<u8>, layout: Layout) -> bool {
        match layout.head() {
            LayoutHead::Map { .. } => {
                let count = le_word(bytes, 0);
                let stride = entry_stride(layout);
                &&& 4 <= bytes.len() <= u32::MAX
                &&& match value_width(layout) {
                    Some(_) => bytes.len() == 4 + count * stride,
                    None => {
                        let p = payload_start(bytes, layout);
                        &&& p <= bytes.len()
                        &&& if count == 0 {
                            bytes.len() == 4
                        } else {
                            &&& forall|i: int| 0 <= i < count ==> {
                                let end = #[trigger] le_word(bytes, 4 + i * stride + key_width(layout));
                                &&& end <= bytes.len() - p
                                &&& if i == 0 { 0 <= end }
                                    else { le_word(bytes, 4 + (i - 1) * stride + key_width(layout)) <= end }
                            }
                            &&& le_word(bytes, 4 + (count - 1) * stride + key_width(layout)) == bytes.len() - p
                        }
                    },
                }
            },
            _ => false,
        }
    }

    pub open spec fn value_span(bytes: Seq<u8>, layout: Layout, index: u32) -> Span {
        let stride = entry_stride(layout);
        match value_width(layout) {
            Some(width) => Span {
                start: (4 + index as int * stride + key_width(layout)) as u32,
                end: (4 + index as int * stride + stride) as u32,
            },
            None => {
                let p = payload_start(bytes, layout);
                Span {
                    start: (p + if index == 0 { 0int }
                        else { le_word(bytes, 4 + (index as int - 1) * stride + key_width(layout)) }) as u32,
                    end: (p + le_word(bytes, 4 + index as int * stride + key_width(layout))) as u32,
                }
            },
        }
    }
    }
}

pub open spec fn key_span(layout: Layout, index: int) -> Span {
    Span {
        start: (4 + index * map_layout::entry_stride(layout)) as u32,
        end: (4 + index * map_layout::entry_stride(layout) + map_layout::key_width(layout)) as u32,
    }
}

pub open spec fn encoded_key(bytes: Seq<u8>, layout: Layout, index: int) -> Seq<u8> {
    let span = key_span(layout, index);
    bytes.subrange(span.start as int, span.end as int)
}

pub open spec fn bool_keys(layout: Layout) -> bool {
    match layout.head() {
        LayoutHead::Map { key, .. } => matches!(key.domain, KeyDomain::Bool),
        _ => false,
    }
}

pub open spec fn keys_canonical(bytes: Seq<u8>, layout: Layout, count: int) -> bool {
    forall|i: int| 0 <= i < count ==> !bool_keys(layout)
        || (#[trigger] encoded_key(bytes, layout, i))[0] <= 1
}

pub open spec fn keys_ordered(bytes: Seq<u8>, layout: Layout, count: int) -> bool {
    forall|i: int, j: int| 0 <= i < j < count ==>
        lex_less(#[trigger] encoded_key(bytes, layout, i), #[trigger] encoded_key(bytes, layout, j))
}

// ============================================================================
// Pure Ghost Recursive Schema Validity Relation
// ============================================================================

pub open spec fn local_valid(bytes: Seq<u8>, layout: Layout, semantic: bool) -> bool {
    descriptor_valid(layout, MAX_DEPTH as nat) && match layout.head() {
        LayoutHead::Leaf(_) => bytes.len() <= u32::MAX
            && width_spec(layout) == Some(bytes.len() as u32)
            && (!semantic || fixed_value_valid(bytes, layout, MAX_DEPTH as nat)),
        LayoutHead::Str => bytes.len() <= u32::MAX && (!semantic || utf8_valid(bytes, 0)),
        LayoutHead::Struct { .. } => struct_layout::struct_shape(bytes, layout),
        LayoutHead::Option { .. } => option_shape(bytes, layout),
        LayoutHead::FixedOption { .. } => bytes.len() <= u32::MAX
            && width_spec(layout) == Some(bytes.len() as u32)
            && fixed_option_shape(bytes)
            && (!semantic || fixed_option_padding_valid(bytes)),
        LayoutHead::Enum { .. } => bytes.len() <= u32::MAX
            && enum_partition(bytes, layout).is_ok()
            && (width_spec(layout).is_some() ==> width_spec(layout).unwrap() == bytes.len())
            && (!semantic || enum_padding_valid(bytes, layout)),
        LayoutHead::List { .. } => list_layout::list_shape(bytes, layout),
        LayoutHead::Map { .. } => map_layout::map_shape(bytes, layout)
            && (!semantic || (keys_canonical(bytes, layout, le_word(bytes, 0))
                && keys_ordered(bytes, layout, le_word(bytes, 0)))),
    }
}

pub open spec fn child_count(bytes: Seq<u8>, layout: Layout) -> int {
    match layout.head() {
        LayoutHead::Struct { fixed, variable, .. } => fixed.len() + variable.len(),
        LayoutHead::Option { .. } | LayoutHead::FixedOption { .. } =>
            if bytes.len() > 0 && bytes[0] == 1 { 1int } else { 0int },
        LayoutHead::Enum { .. } => match enum_partition(bytes, layout) {
            Ok(p) if p.payload.is_some() => 1,
            _ => 0,
        },
        LayoutHead::List { .. } | LayoutHead::Map { .. } => le_word(bytes, 0),
        _ => 0,
    }
}

pub open spec fn child_layout(layout: Layout, index: int) -> Layout {
    match layout.head() {
        LayoutHead::Struct { fixed, variable, .. } => if index < fixed.len() {
            fixed.view()[index].layout
        } else { variable.view()[index - fixed.len()].layout },
        LayoutHead::Option { value } | LayoutHead::FixedOption { value, .. }
            | LayoutHead::Map { value, .. } => value,
        LayoutHead::List { element } => element,
        _ => Layout::Str,
    }
}

pub open spec fn active_child_layout(bytes: Seq<u8>, layout: Layout, index: int) -> Layout {
    match layout.head() {
        LayoutHead::Enum { .. } => match enum_partition(bytes, layout) {
            Ok(p) if p.payload.is_some() => p.payload.unwrap().1,
            _ => Layout::Str,
        },
        _ => child_layout(layout, index),
    }
}

pub open spec fn child_span(bytes: Seq<u8>, layout: Layout, index: int) -> Span {
    match layout.head() {
        LayoutHead::Struct { fixed, .. } => if index < fixed.len() {
            Span {
                start: fixed.view()[index].offset,
                end: (fixed.view()[index].offset + width_spec(fixed.view()[index].layout).unwrap()) as u32,
            }
        } else { struct_layout::variable_span(bytes, layout, (index - fixed.len()) as u16) },
        LayoutHead::Option { .. } | LayoutHead::FixedOption { .. } =>
            Span { start: 1, end: bytes.len() as u32 },
        LayoutHead::Enum { .. } => enum_child_span(bytes, layout),
        LayoutHead::List { .. } => list_layout::element_span(bytes, layout, index as u32),
        LayoutHead::Map { .. } => map_layout::value_span(bytes, layout, index as u32),
        _ => Span { start: 0, end: 0 },
    }
}

pub open spec fn child_valid(
    bytes: Seq<u8>, layout: Layout, index: int, budget: nat, semantic: bool,
) -> bool
    decreases budget, 1int, 0int,
{
    let span = child_span(bytes, layout, index);
    schema_valid(
        bytes.subrange(span.start as int, span.end as int),
        active_child_layout(bytes, layout, index),
        budget,
        semantic,
    )
}

pub open spec fn children_valid(
    bytes: Seq<u8>, layout: Layout, next: int, budget: nat, semantic: bool,
) -> bool
    decreases budget, 2int, child_count(bytes, layout) - next,
{
    0 <= next <= child_count(bytes, layout) && (next == child_count(bytes, layout)
        || (child_valid(bytes, layout, next, budget, semantic)
            && children_valid(bytes, layout, next + 1, budget, semantic)))
}

pub(crate) proof fn children_split(
    bytes: Seq<u8>, layout: Layout, next: int, budget: nat, semantic: bool,
)
    requires 0 <= next < child_count(bytes, layout),
    ensures children_valid(bytes, layout, next, budget, semantic)
        == (child_valid(bytes, layout, next, budget, semantic)
            && children_valid(bytes, layout, next + 1, budget, semantic)),
{
    reveal_with_fuel(children_valid, 2);
}

pub open spec fn schema_valid(
    bytes: Seq<u8>, layout: Layout, budget: nat, semantic: bool,
) -> bool
    decreases budget, 0int, 0int,
{
    budget > 0 && local_valid(bytes, layout, semantic)
        && children_valid(bytes, layout, 0, (budget - 1) as nat, semantic)
}

} // verus!
