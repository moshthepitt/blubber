//! Schema descriptors and bounded, allocation-free metadata checks.

// Verus generates ghost accessors for enum variants; runtime items stay linted.
#![cfg_attr(verus_only, allow(missing_docs))]

use crate::flat_layout::FlatTable;
#[cfg(verus_only)]
use crate::layout_head::{Field, Fields, LayoutHead};
use crate::{Error, ErrorKind, Result};
use vstd::prelude::*;

verus! {

/// Scalar encoding and its leaf validity rule.
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub enum Leaf {
    /// Unsigned little-endian integer, width 1, 2, 4, 8, or 16.
    Unsigned(u8),
    /// Signed two's-complement little-endian integer of a supported width.
    Signed(u8),
    /// One byte whose value must be zero or one.
    Bool,
    /// An arbitrary, positive number of raw bytes.
    Raw(u32),
    /// Four-byte IEEE 754 binary32 little-endian value with canonical NaN.
    F32,
    /// Eight-byte IEEE 754 binary64 little-endian value with canonical NaN.
    F64,
}

/// Order-preserving map-key encoding domain.
///
/// `#[repr(u64)]` paired with `#[repr(C)]` on [`KeyLayout`] puts 4 bytes of padding
/// between `KeyLayout::width` and `KeyLayout::domain`, so `Layout::Map`'s thin
/// `value` pointer (`loc + 12..loc + 16`) always lands in zero padding on Solana
/// `sBPF v0` `ld.lld` regardless of field order while keeping `Layout` at 40 bytes.
#[repr(u64)]
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub enum KeyDomain {
    /// Big-endian unsigned integer.
    Unsigned,
    /// Big-endian integer with its sign bit flipped.
    Signed,
    /// Zero or one in a single byte.
    Bool,
    /// Raw bytes ordered lexicographically.
    Raw,
}

/// Fixed-width map-key descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KeyLayout {
    /// Positive encoded width in bytes.
    pub width: u32,
    /// Canonical encoding domain.
    pub domain: KeyDomain,
}

/// A fixed field's declaration ordinal and packed wire position.
///
/// `#[repr(C)]` keeps `layout` at `+8` and 4 bytes of trailing padding at `+20..+24`
/// (`loc + 12`) so Solana `sBPF v0` `ld.lld` `R_SBF_64_64` relocation writes never
/// clobber `declaration` or `offset` in `.data.rel.ro`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FixedField {
    /// Zero-based ordinal in the original declaration.
    pub declaration: u16,
    /// Exact child descriptor, which must have fixed kind.
    pub layout: &'static Layout,
    /// Offset relative to the struct's beginning.
    pub offset: u32,
}

/// A variable field in declaration order, which is also payload order.
///
/// `#[repr(C)]` keeps `layout` at `+0` and trailing padding at `+12..+16` (`loc + 12`)
/// so Solana `sBPF v0` `ld.lld` `R_SBF_64_64` relocations never clobber `declaration`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VariableField {
    /// Exact child descriptor, which must have variable kind.
    pub layout: &'static Layout,
    /// Zero-based ordinal in the original declaration.
    pub declaration: u16,
}

/// Byte-aligned format-1 schema algebra.
///
/// Public construction is checked by [`check_layout`]. A struct with no variable
/// fields has fixed kind; all strings, options, lists, and maps have variable kind.
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub enum Layout {
    /// Certified flat integer schema table constructed via [`crate::certify`] or [`Layout::from_words`].
    Flat(#[doc(hidden)] FlatTable),
    /// A fixed scalar or raw byte array.
    Leaf(Leaf),
    /// Fixed prefix, elided-end directory, then variable payload.
    Struct {
        /// Exact length of the packed fixed prefix.
        fixed_bytes: u32,
        /// Fixed fields, individually in declaration order.
        fixed: &'static [FixedField],
        /// Variable fields, individually in declaration order.
        variable: &'static [VariableField],
    },
    /// Raw UTF-8 in an exact parent-delimited region.
    Str,
    /// One tag followed by the active child's exact encoding.
    Option {
        /// Schema of a present value.
        value: &'static Layout,
    },
    /// Fixed-width optional: tag zero with zero-padded bytes, or tag one with child.
    FixedOption {
        /// Exact total fixed width (`1 + child_width`).
        width: u32,
        /// Schema of a present fixed-width value.
        value: &'static Layout,
    },
    /// Counted fixed-stride or indexed elements.
    List {
        /// Element schema.
        element: &'static Layout,
    },
    /// Sorted fixed-width keys with fixed-stride or indexed values.
    Map {
        /// Key encoding and width.
        key: KeyLayout,
        /// Value schema.
        value: &'static Layout,
    },
}

/// Supported integer widths in the wire format.
pub open spec fn numeric_width(width: int) -> bool {
    width == 1 || width == 2 || width == 4 || width == 8 || width == 16
}

/// Width classification of a descriptor head, before metadata validation.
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
            let width = layout.view()[layout.root_index()+1];
            if width > 0 { Some(width) } else { None }
        },
        LayoutHead::FixedOption { width, value: _ } => Some(width),
        _ => None,
    }
}

#[inline(always)]
pub(crate) fn flat_fixed_width(checked: FlatTable) -> (result: Option<u32>)
    ensures result == width_spec(Layout::Flat(checked)),
{
    checked.witness();
    proof {
        certified_width(checked);
        checked.metadata();
        reveal(crate::layout_head::head_spec);
    }
    if checked.is_fixed() {
        Some(checked.header(1))
    } else {
        None
    }
}

#[inline(always)]
const fn unflat_fixed_width(layout: &Layout) -> (result: Option<u32>)
    requires !matches!(layout, Layout::Flat(_)),
    ensures result == width_spec(*layout),
{
    proof { reveal(crate::layout_head::head_spec); }
    match layout {
        Layout::Leaf(leaf) => Some(match leaf {
            Leaf::Unsigned(width) | Leaf::Signed(width) => *width as u32,
            Leaf::Bool => 1,
            Leaf::Raw(width) => *width,
            Leaf::F32 => 4,
            Leaf::F64 => 8,
        }),
        Layout::Struct { fixed_bytes, fixed: _, variable } =>
            if variable.is_empty() { Some(*fixed_bytes) } else { None },
        Layout::FixedOption { width, value: _ } => Some(*width),
        _ => None,
    }
}

#[inline(always)]
pub(crate) const fn fixed_width(layout: &Layout) -> (result: Option<u32>)
    ensures result == width_spec(*layout),
{
    if let Layout::Flat(checked) = layout {
        checked.witness();
        proof {
            certified_width(*checked);
            checked.metadata();
            reveal(crate::layout_head::head_spec);
        }
        return if checked.is_fixed() {
            Some(checked.header(1))
        } else {
            None
        };
    }
    unflat_fixed_width(layout)
}

impl Layout {
    /// Certifies a flat integer schema table, returning `Layout::Flat` on success.
    #[inline(always)]
    pub const fn from_words(words: &'static [u32], root: usize, budget: usize) -> (result: Option<Self>)
        ensures result.is_some() == crate::flat_layout::layout_valid(words@, root as int, budget as int),
            match result {
                Some(Layout::Flat(checked)) => checked.view() == words@
                    && checked.root_index() == root && checked.depth_budget() == budget
                    && checked.valid(),
                Some(_) => false,
                None => true,
            },
    {
        crate::flat_layout::certify(words, root, budget)
    }

    /// Checks whether a flat integer schema table is valid without requiring `'static` storage.
    #[inline(always)]
    pub const fn check_words(words: &[u32], root: usize, budget: usize) -> (result: bool)
        ensures result == crate::flat_layout::layout_valid(words@, root as int, budget as int),
    {
        crate::flat_layout::check_flat_table(words, root, budget)
    }

    /// Returns the certified flat word table when this layout is flat.
    #[inline(always)]
    pub const fn flat_words(&self) -> Option<&'static [u32]> {
        match self {
            Layout::Flat(checked) => Some(checked.words()),
            _ => None,
        }
    }

    /// Returns the root word index when this layout is flat.
    #[inline(always)]
    pub const fn flat_root(&self) -> Option<usize> {
        match self {
            Layout::Flat(checked) => Some(checked.root()),
            _ => None,
        }
    }

    /// Returns the certified depth budget when this layout is flat.
    #[inline(always)]
    pub const fn flat_budget(&self) -> Option<usize> {
        match self {
            Layout::Flat(checked) => Some(checked.budget()),
            _ => None,
        }
    }

    /// Reads one word (`slot < 8`) from a flat root header, or `None` if unflat or out of range.
    #[inline(always)]
    pub const fn flat_header(&self, slot: usize) -> Option<u32> {
        if slot >= 8 {
            return None;
        }
        match self {
            Layout::Flat(checked) => Some(checked.header(slot)),
            _ => None,
        }
    }

    /// Selects another aligned node inside the same certified flat table.
    #[inline(always)]
    pub const fn flat_subroot(&self, root: usize) -> Option<Self> {
        match self {
            Layout::Flat(checked) => match checked.subroot(root) {
                Some(child) => Some(Layout::Flat(child)),
                None => None,
            },
            _ => None,
        }
    }

    /// Maps a struct declaration ordinal to its wire field index in a flat struct table.
    #[inline(always)]
    pub fn flat_declaration_index(&self, declaration: u16) -> Option<usize> {
        match self {
            Layout::Flat(checked) => checked.declaration_index(declaration),
            _ => None,
        }
    }

    /// Selects a flat struct field `(declaration, offset, child)` without panicking.
    #[inline(always)]
    pub fn flat_field(&self, index: usize, variable: bool) -> Option<(u16, u32, Self)> {
        match self {
            Layout::Flat(checked) => {
                checked.witness();
                let count = checked.header(if variable { 4 } else { 3 }) as usize;
                if index >= count || checked.header(0) == 11 {
                    return None;
                }
                let (decl, offset, child) = checked.field(index, variable);
                Some((decl, offset, Layout::Flat(child)))
            }
            _ => None,
        }
    }

    /// Selects a flat child layout by field index without panicking.
    #[inline(always)]
    pub fn flat_child(&self, index: usize, variable: bool) -> Option<Self> {
        match self {
            Layout::Flat(checked) => {
                checked.witness();
                let count = checked.header(if variable { 4 } else { 3 }) as usize;
                if index >= count || checked.header(0) == 11 {
                    return None;
                }
                Some(Layout::Flat(checked.child(index, variable)))
            }
            _ => None,
        }
    }

    /// Returns whether this fixed descriptor admits every bit pattern without semantic checks.
    #[inline(always)]
    pub const fn is_unrestricted(&self) -> bool {
        match self {
            Layout::Flat(checked) => checked.is_unrestricted(),
            Layout::Leaf(Leaf::Unsigned(_) | Leaf::Signed(_) | Leaf::Raw(_)) => true,
            _ => false,
        }
    }

    /// Returns the exact fixed wire width when this layout has fixed kind, or `None` if variable.
    #[inline(always)]
    pub const fn fixed_size(&self) -> (result: Option<u32>)
        ensures result == width_spec(*self),
    {
        fixed_width(self)
    }

    /// Classifies a node tag without decoding unused child or key metadata.
    #[inline(always)]
    pub fn tag(&self) -> (result: u32)
        ensures
            matches!(self.head(), LayoutHead::Leaf(Leaf::Bool)) <==> (result == 3),
            matches!(self.head(), LayoutHead::Leaf(Leaf::F32 | Leaf::F64)) <==> (result == 13 || result == 14),
            match self.head() {
                LayoutHead::Leaf(_) => crate::flat_layout::is_fixed_leaf_tag(result),
                LayoutHead::Str => result == 5,
                LayoutHead::Option { .. } => result == 6,
                LayoutHead::FixedOption { .. } => result == 15,
                LayoutHead::List { .. } => result == 7,
                LayoutHead::Map { .. } => result == 8,
                LayoutHead::Struct { .. } => result == 9,
                LayoutHead::Enum { .. } => result == 11,
            },
    {
        proof { reveal(crate::layout_head::head_spec); }
        match self {
            Layout::Flat(checked) => {
                checked.witness();
                checked.header(0)
            }
            Layout::Leaf(Leaf::Unsigned(_)) => 1,
            Layout::Leaf(Leaf::Signed(_)) => 2,
            Layout::Leaf(Leaf::Bool) => 3,
            Layout::Leaf(Leaf::Raw(_)) => 4,
            Layout::Leaf(Leaf::F32) => 13,
            Layout::Leaf(Leaf::F64) => 14,
            Layout::Str => 5,
            Layout::Option { .. } => 6,
            Layout::FixedOption { .. } => 15,
            Layout::List { .. } => 7,
            Layout::Map { .. } => 8,
            Layout::Struct { .. } => 9,
        }
    }
}

/// Metadata relation for the remaining declaration-ordered merge of two arrays.
///
/// The merge consumes every ordinal exactly once and accumulates packed fixed
/// widths. It describes metadata only, independently of all byte predicates.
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
                && descriptor_fields(fixed, variable, fixed_bytes,
                    i + 1, j, offset + width, budget),
            None => false,
        }
    } else {
        variable[j].declaration == i + j && width_spec(variable[j].layout).is_none()
            && budget > 0 && descriptor_valid(variable[j].layout, (budget - 1) as nat)
            && descriptor_fields(fixed, variable, fixed_bytes, i, j + 1, offset, budget)
    }
}

/// Exposes one merge transition while keeping recursive descriptor facts folded.
pub(crate) proof fn descriptor_fields_step(
    fixed: Seq<Field>, variable: Seq<Field>, fixed_bytes: u32,
    i: int, j: int, offset: int, budget: nat,
)
    ensures descriptor_fields(fixed, variable, fixed_bytes, i, j, offset, budget) == (
        if !(0 <= i <= fixed.len() && 0 <= j <= variable.len()) { false }
        else if i == fixed.len() && j == variable.len() { offset == fixed_bytes }
        else if i < fixed.len()
            && (j == variable.len() || fixed[i].declaration <= variable[j].declaration) {
            match width_spec(fixed[i].layout) {
                Some(width) => width > 0 && fixed[i].declaration == i + j
                    && fixed[i].offset == offset && offset + width <= u32::MAX
                    && budget > 0 && descriptor_valid(fixed[i].layout, (budget - 1) as nat)
                    && descriptor_fields(fixed, variable, fixed_bytes, i + 1, j, offset + width, budget),
                None => false,
            }
        } else {
            variable[j].declaration == i + j && width_spec(variable[j].layout).is_none()
                && budget > 0 && descriptor_valid(variable[j].layout, (budget - 1) as nat)
                && descriptor_fields(fixed, variable, fixed_bytes, i, j + 1, offset, budget)
        }),
{
    reveal_with_fuel(descriptor_fields, 2);
}

/// Flat enum metadata holds independently of the current traversal budget.
#[verifier::opaque]
pub open spec fn enum_certificate(checked: FlatTable) -> bool {
    checked.valid()
}

/// Complete descriptor validity with a finite root-to-leaf node budget.
pub open spec fn descriptor_valid(layout: Layout, budget: nat) -> bool
    decreases budget, 1int, 0int,
{
    0 < budget <= crate::MAX_DEPTH && match layout.head() {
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
            && layout.view()[layout.root_index()+2] <= budget,
        LayoutHead::FixedOption { width, value } =>
            match width_spec(value) {
                Some(child_width) => child_width > 0 && width == child_width + 1
                    && descriptor_valid(value, (budget - 1) as nat),
                None => false,
            },
    }
}

/// Descriptor validity is monotone in the available node budget up to `MAX_DEPTH`.
pub(crate) proof fn descriptor_valid_monotone(layout: Layout, small: nat, large: nat)
    requires
        descriptor_valid(layout, small),
        small <= large <= crate::MAX_DEPTH,
    ensures
        descriptor_valid(layout, large),
    decreases small, 1int, 0int,
{
    reveal_with_fuel(descriptor_valid, 2);
    match layout.head() {
        LayoutHead::Option { value }
        | LayoutHead::Map { value, .. }
        | LayoutHead::FixedOption { value, .. } => {
            descriptor_valid_monotone(value, (small - 1) as nat, (large - 1) as nat);
        },
        LayoutHead::List { element } => {
            descriptor_valid_monotone(element, (small - 1) as nat, (large - 1) as nat);
        },
        LayoutHead::Struct { fixed_bytes, fixed, variable } => {
            descriptor_fields_monotone(fixed.view(), variable.view(), fixed_bytes, 0, 0, 0, small, large);
        },
        _ => {},
    }
}

proof fn descriptor_fields_monotone(
    fixed: Seq<Field>, variable: Seq<Field>, fixed_bytes: u32,
    i: int, j: int, offset: int, small: nat, large: nat,
)
    requires
        descriptor_fields(fixed, variable, fixed_bytes, i, j, offset, small),
        0 < small <= large <= crate::MAX_DEPTH,
    ensures
        descriptor_fields(fixed, variable, fixed_bytes, i, j, offset, large),
    decreases small, 0int, fixed.len() + variable.len() - i - j,
{
    descriptor_fields_step(fixed, variable, fixed_bytes, i, j, offset, small);
    descriptor_fields_step(fixed, variable, fixed_bytes, i, j, offset, large);
    if i < fixed.len() || j < variable.len() {
        if i < fixed.len() && (j == variable.len() || fixed[i].declaration <= variable[j].declaration) {
            let width = width_spec(fixed[i].layout).unwrap();
            descriptor_valid_monotone(fixed[i].layout, (small - 1) as nat, (large - 1) as nat);
            descriptor_fields_monotone(fixed, variable, fixed_bytes, i + 1, j, offset + width, small, large);
        } else {
            descriptor_valid_monotone(variable[j].layout, (small - 1) as nat, (large - 1) as nat);
            descriptor_fields_monotone(fixed, variable, fixed_bytes, i, j + 1, offset, small, large);
        }
    }
}

/// Certified integer widths agree with the descriptor head seen by byte proofs.
pub(crate) proof fn certified_width(checked: FlatTable)
    requires checked.valid(),
    ensures width_spec(Layout::Flat(checked)) ==
        if crate::flat_layout::is_fixed(checked.view(), checked.root_index()) {
            Some(checked.view()[checked.root_index()+1])
        } else { None },
{
    checked.metadata();
    reveal(crate::layout_head::head_spec);
}

/// Local flat field rules compose into the existing recursive metadata relation.
proof fn certified_fields(
    checked: FlatTable, i: int, j: int, offset: int, budget: nat,
)
    requires checked.valid(), checked.view()[checked.root_index()] == 9,
        0 < budget <= crate::MAX_DEPTH,
        checked.view()[checked.root_index()+2] <= budget,
        crate::flat_layout::struct_fields(checked.view(), checked.root_index(),
            checked.view()[checked.root_index()+5] as int,
            checked.view()[checked.root_index()+3] as int,
            checked.view()[checked.root_index()+4] as int,
            i,j,offset,checked.view()[checked.root_index()+2] as int),
    ensures descriptor_fields(
        Fields::Flat { layout: &checked, variable: false }.view(),
        Fields::Flat { layout: &checked, variable: true }.view(),
        checked.view()[checked.root_index()+1], i,j,offset,budget),
    decreases budget, 0int,
        checked.view()[checked.root_index()+3] + checked.view()[checked.root_index()+4] - i-j,
{
    let w = checked.view(); let r = checked.root_index();
    let nf = w[r+3] as int; let nv = w[r+4] as int; let start = w[r+5] as int;
    reveal_with_fuel(crate::flat_layout::struct_fields, 2);
    reveal_with_fuel(descriptor_fields, 2);
    if i < nf || j < nv {
        let fixed = i < nf && (j == nv || w[start+8*i+1] <= w[start+8*(nf+j)+1]);
        let index = if fixed { i } else { nf+j };
        let f = start+8*index;
        let child = w[f+3] as int;
        checked.retarget_valid(child);
        certified_width(checked.retarget(child));
        certified_descriptor(checked.retarget(child), (budget-1) as nat);
        if fixed {
            certified_fields(checked, i+1,j,offset+w[child+1],budget);
        } else {
            certified_fields(checked, i,j+1,offset,budget);
        }
    }
}

/// A valid exact table certificate establishes the recursive kernel relation.
pub(crate) proof fn certified_descriptor(checked: FlatTable, budget: nat)
    requires checked.valid(), 0 < budget <= crate::MAX_DEPTH,
        checked.view()[checked.root_index()+2] <= budget,
    ensures descriptor_valid(Layout::Flat(checked), budget),
    decreases budget, 1int, 0int,
{
    checked.metadata();
    reveal(crate::layout_head::head_spec);
    let w = checked.view(); let r = checked.root_index();
    match w[r] {
        6 | 7 | 8 | 15 => {
            let child = w[w[r+5] as int+3] as int;
            checked.retarget_valid(child);
            if w[r] == 15 { certified_width(checked.retarget(child)); }
            certified_descriptor(checked.retarget(child), (budget-1) as nat);
        },
        9 => { certified_fields(checked,0,0,0,budget); },
        11 => { reveal(enum_certificate); },
        _ => {},
    }
}

proof fn descriptor_fields_member(
    fixed: Seq<Field>, variable: Seq<Field>, fixed_bytes: u32,
    i: int, j: int, offset: int, budget: nat, index: int,
)
    requires descriptor_fields(fixed, variable, fixed_bytes, i, j, offset, budget),
        (i <= index < fixed.len() || fixed.len() + j <= index < fixed.len() + variable.len()),
    ensures budget > 0,
        if index < fixed.len() { descriptor_valid(fixed[index].layout, (budget - 1) as nat) }
        else { descriptor_valid(variable[index - fixed.len()].layout, (budget - 1) as nat) },
    decreases fixed.len() + variable.len() - i - j,
{
    reveal_with_fuel(descriptor_fields, 2);
    if i < fixed.len() && (j == variable.len() || fixed[i].declaration <= variable[j].declaration) {
        if index != i {
            let width = width_spec(fixed[i].layout).unwrap();
            descriptor_fields_member(fixed, variable, fixed_bytes, i + 1, j, offset + width, budget, index);
        }
    } else if index != fixed.len() + j {
        descriptor_fields_member(fixed, variable, fixed_bytes, i, j + 1, offset, budget, index);
    }
}

/// Certified flat node depth is exact: `descriptor_valid` holds iff `header(2) <= budget`.
proof fn certified_depth_exact(checked: FlatTable, budget: nat)
    requires checked.valid(), descriptor_valid(Layout::Flat(checked), budget),
    ensures checked.view()[checked.root_index() + 2] <= budget,
    decreases budget,
{
    checked.metadata();
    reveal(crate::layout_head::head_spec);
    reveal_with_fuel(descriptor_valid, 2);
    let w = checked.view(); let r = checked.root_index();
    match w[r] {
        6 | 7 | 8 | 15 => {
            let child = w[w[r + 5] as int + 3] as int;
            checked.retarget_valid(child);
            certified_depth_exact(checked.retarget(child), (budget - 1) as nat);
        },
        9 => {
            let nf = w[r + 3] as int;
            let nv = w[r + 4] as int;
            let start = w[r + 5] as int;
            let k = choose|i: int| 0 <= i < nf + nv
                && #[trigger] crate::flat_layout::field_depth(w, start, i) + 1 == w[r + 2];
            let fixed = Fields::Flat { layout: &checked, variable: false }.view();
            let variable = Fields::Flat { layout: &checked, variable: true }.view();
            descriptor_fields_member(fixed, variable, w[r + 1], 0, 0, 0, budget, k);
            let child = w[start + 8 * k + 3] as int;
            checked.field_metadata(if k < nf { k } else { k - nf }, k >= nf);
            checked.retarget_valid(child);
            if k < nf {
                assert(fixed[k].layout == Layout::Flat(checked.retarget(child)));
            } else {
                assert(variable[k - nf].layout == Layout::Flat(checked.retarget(child)));
            }
            certified_depth_exact(checked.retarget(child), (budget - 1) as nat);
        },
        _ => {},
    }
}

/// Checks all descriptor metadata without reading encoded bytes.
///
/// Rejects unsupported or zero widths, nonpacked offsets, missing/duplicate
/// declaration ordinals, kind mismatches, empty fixed structs, and paths longer
/// than `max_depth` (including cycles). Budgets above [`crate::MAX_DEPTH`] are
/// rejected to bound the call stack. Every rejection is `InvalidSchema` with
/// no byte offset. The root consumes one depth unit. Traversal uses no heap.
#[inline(always)]
pub fn check_layout(layout: &Layout, max_depth: usize) -> (result: Result<()>)
    ensures result.is_ok() == descriptor_valid(*layout, max_depth as nat),
        result.is_err() ==> result == Err(Error::Fault {
            kind: ErrorKind::InvalidSchema, offset: u32::MAX,
        }),
{
    if max_depth == crate::MAX_DEPTH {
        if let Layout::Flat(checked) = layout {
            checked.witness();
            proof { certified_descriptor(*checked, max_depth as nat); }
            return Ok(());
        }
    }
    check_layout_inner(layout, max_depth)
}

fn check_layout_inner(layout: &Layout, max_depth: usize) -> (result: Result<()>)
    ensures
        result.is_ok() == descriptor_valid(*layout, max_depth as nat),
        result.is_err() ==> result == Err(Error::Fault {
            kind: ErrorKind::InvalidSchema, offset: u32::MAX,
        }),
    decreases max_depth,
{
    if max_depth == 0 || max_depth > crate::MAX_DEPTH {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    proof { reveal(crate::layout_head::head_spec); }
    match layout {
        Layout::Flat(checked) => {
            checked.witness();
            if checked.header(2) as usize <= max_depth {
                proof { certified_descriptor(*checked, max_depth as nat); }
            } else {
                proof {
                    if descriptor_valid(*layout, max_depth as nat) {
                        certified_depth_exact(*checked, max_depth as nat);
                        assert(false);
                    }
                }
                return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
            }
        },
        Layout::Leaf(leaf) => {
            let valid = match *leaf {
                Leaf::Unsigned(width) | Leaf::Signed(width) =>
                    width == 1 || width == 2 || width == 4 || width == 8 || width == 16,
                Leaf::Bool | Leaf::F32 | Leaf::F64 => true,
                Leaf::Raw(width) => width > 0,
            };
            if !valid { return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET)); }
        },
        Layout::Str => {},
        Layout::Option { value } => {
            check_layout_inner(value, max_depth - 1)?;
        },
        Layout::FixedOption { width, value } => {
            let child_width = match fixed_width(value) {
                Some(child_width) if child_width > 0 => child_width,
                _ => return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET)),
            };
            if child_width.checked_add(1) != Some(*width) {
                return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
            }
            check_layout_inner(value, max_depth - 1)?;
        },
        Layout::List { element } => {
            check_layout_inner(element, max_depth - 1)?;
        },
        Layout::Map { key, value } => {
            let valid = match key.domain {
                KeyDomain::Unsigned | KeyDomain::Signed =>
                    key.width == 1 || key.width == 2 || key.width == 4
                        || key.width == 8 || key.width == 16,
                KeyDomain::Bool => key.width == 1,
                KeyDomain::Raw => key.width > 0,
            };
            if !valid { return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET)); }
            check_layout_inner(value, max_depth - 1)?;
        },
        Layout::Struct { fixed_bytes, fixed, variable } => {
            let fixed_bytes = *fixed_bytes;
            if fixed.len() > 65535 || variable.len() > 65535 - fixed.len()
                || fixed.len() + variable.len() == 0
                || (variable.is_empty() && fixed_bytes == 0) {
                return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
            }
            let mut i = 0usize;
            let mut j = 0usize;
            let mut offset = 0u32;
            while i < fixed.len() || j < variable.len()
                invariant
                    i <= fixed.len(), j <= variable.len(),
                    fixed.len() + variable.len() <= 65535,
                    max_depth > 0,
                    descriptor_valid(*layout, max_depth as nat)
                        == descriptor_fields(Fields::Fixed(fixed).view(), Fields::Variable(variable).view(), fixed_bytes, 0, 0, 0, max_depth as nat),
                    descriptor_fields(Fields::Fixed(fixed).view(), Fields::Variable(variable).view(), fixed_bytes, 0, 0, 0, max_depth as nat)
                        == descriptor_fields(Fields::Fixed(fixed).view(), Fields::Variable(variable).view(), fixed_bytes,
                            i as int, j as int, offset as int, max_depth as nat),
                decreases fixed.len() + variable.len() - i - j,
            {
                proof { reveal_with_fuel(descriptor_fields, 2); }
                let declaration = (i + j) as u16;
                if i < fixed.len()
                    && (j == variable.len() || fixed[i].declaration <= variable[j].declaration) {
                    let field = &fixed[i];
                    let width = match fixed_width(field.layout) {
                        Some(width) => width,
                        None => return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET)),
                    };
                    if width == 0 || field.declaration != declaration || field.offset != offset {
                        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
                    }
                    let end = match offset.checked_add(width) {
                        Some(end) => end,
                        None => return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET)),
                    };
                    check_layout_inner(field.layout, max_depth - 1)?;
                    offset = end;
                    i += 1;
                } else {
                    let field = &variable[j];
                    if field.declaration != declaration || fixed_width(field.layout).is_some() {
                        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
                    }
                    check_layout_inner(field.layout, max_depth - 1)?;
                    j += 1;
                }
            }
            if offset != fixed_bytes {
                return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
            }
        },
    }
    Ok(())
}

#[cfg(verus_only)]
impl vstd::std_specs::convert::FromSpecImpl<&Layout> for Layout {
    open spec fn obeys_from_spec() -> bool { true }
    open spec fn from_spec(source: &Layout) -> Self { *source }
}
impl From<&Layout> for Layout {
    fn from(source: &Layout) -> (result: Self)
        ensures result == *source,
    { *source }
}

}
