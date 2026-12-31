//! Recursive schema framing, container preservation, and end-to-end validity preservation proofs
//! directly wired to [`crate::splice::splice_region`] and [`crate::splice::splice_indexed`].
//!
//! Every lemma in this module connects directly into the top-level preservation theorems
//! [`lemma_splice_region_preserves_valid`] and [`lemma_splice_indexed_preserves_valid`],
//! proving unbounded-depth preservation of [`schema_valid`] under `--no-cheating`.

use crate::search::{lex_less, lex_transitive};
use crate::spec_schema::{
    active_child_layout, bool_keys, child_count, child_layout, child_span, child_valid,
    children_split, children_valid, descriptor_fields, descriptor_valid, encoded_key,
    enum_child_span, enum_padding_start, enum_padding_valid, enum_partition,
    enum_partition_metadata, enum_payload_replacement, fixed_option_padding_valid,
    fixed_option_shape, head_spec, key_span, keys_canonical, keys_ordered, list_layout,
    local_valid, map_layout, schema_valid, struct_layout, tagged_value_extent, width_spec, Field,
    KeyDomain, KeyLayout, Layout, LayoutHead,
};
use crate::splice::{
    dir_run_end, dir_run_within, dir_runs_non_overlapping, in_count_patch, in_dir_run, in_runs,
    lemma_dir_run_word_bounds, shifted_dir_run, splice_indexed_post, splice_region_post,
    CountPatch, DirRun,
};
use crate::words::{le_u16, le_word, word_subrange, zero_bytes_valid};
use crate::{Span, MAX_DEPTH};
use vstd::prelude::*;

verus! {

/// Equal 4-byte slices decode to equal `le_word` values without unfolding `le_word` everywhere.
proof fn lemma_le_word_bytes_eq(a: Seq<u8>, b: Seq<u8>, at: int)
    requires
        0 <= at,
        at + 4 <= a.len(),
        at + 4 <= b.len(),
        a[at] == b[at],
        a[at + 1] == b[at + 1],
        a[at + 2] == b[at + 2],
        a[at + 3] == b[at + 3],
    ensures
        le_word(a, at) == le_word(b, at),
{
}

/// Bounds any `le_word` decode to `[0, u32::MAX]` without unfolding `le_word` everywhere.
proof fn lemma_le_word_bounds(bytes: Seq<u8>, at: int)
    ensures
        0 <= le_word(bytes, at) <= u32::MAX,
{
}

/// Relocation preserves validity when the exact subtree bytes and layout agree.
pub(crate) proof fn subtree_frame(before: Seq<u8>, after: Seq<u8>, old: Span, new: Span,
    layout: Layout, budget: nat, semantic: bool)
    requires old.start <= old.end <= before.len(), new.start <= new.end <= after.len(),
        before.subrange(old.start as int, old.end as int)
            == after.subrange(new.start as int, new.end as int),
    ensures schema_valid(before.subrange(old.start as int, old.end as int), layout, budget, semantic)
        == schema_valid(after.subrange(new.start as int, new.end as int), layout, budget, semantic),
{ }

/// Extracts one child from the recursive suffix relation.
pub(crate) proof fn child_from_children(bytes: Seq<u8>, layout: Layout, next: int,
    index: int, budget: nat, semantic: bool)
    requires children_valid(bytes, layout, next, budget, semantic),
        0 <= next <= index < child_count(bytes, layout),
    ensures child_valid(bytes, layout, index, budget, semantic),
    decreases index - next,
{
    reveal_with_fuel(children_valid, 2);
    if next < index {
        child_from_children(bytes, layout, next + 1, index, budget, semantic);
    }
}

/// Pointwise child validity rebuilds the finite recursive suffix relation.
pub(crate) proof fn children_from_all(bytes: Seq<u8>, layout: Layout, next: int,
    budget: nat, semantic: bool)
    requires 0 <= next <= child_count(bytes, layout),
        forall|i: int| next <= i < child_count(bytes, layout)
            ==> #[trigger] child_valid(bytes, layout, i, budget, semantic),
    ensures children_valid(bytes, layout, next, budget, semantic),
    decreases child_count(bytes, layout) - next,
{
    hide(child_valid);
    reveal_with_fuel(children_valid, 2);
    if next < child_count(bytes, layout) {
        children_from_all(bytes, layout, next + 1, budget, semantic);
        assert(child_valid(bytes, layout, next, budget, semantic));
        assert(children_valid(bytes, layout, next + 1, budget, semantic));
        children_split(bytes, layout, next, budget, semantic);
    }
}

/// The recursive suffix relation is equivalent to validity at every ordinal.
pub(crate) proof fn children_all(bytes: Seq<u8>, layout: Layout, next: int,
    budget: nat, semantic: bool)
    requires 0 <= next <= child_count(bytes, layout),
    ensures children_valid(bytes, layout, next, budget, semantic)
        == (forall|i: int| next <= i < child_count(bytes, layout)
            ==> #[trigger] child_valid(bytes, layout, i, budget, semantic)),
{
    if children_valid(bytes, layout, next, budget, semantic) {
        assert forall|i: int| next <= i < child_count(bytes, layout)
            implies #[trigger] child_valid(bytes, layout, i, budget, semantic) by {
            child_from_children(bytes, layout, next, i, budget, semantic);
        }
    } else if forall|i: int| next <= i < child_count(bytes, layout)
        ==> #[trigger] child_valid(bytes, layout, i, budget, semantic) {
        children_from_all(bytes, layout, next, budget, semantic);
    }
}

/// Exact containment and byte identity for one relocated sibling interval.
pub(crate) open spec fn sibling_same(before: Seq<u8>, after: Seq<u8>, layout: Layout, i: int) -> bool {
    let old = child_span(before, layout, i);
    let new = child_span(after, layout, i);
    &&& old.start <= old.end <= before.len()
    &&& new.start <= new.end <= after.len()
    &&& before.subrange(old.start as int, old.end as int)
        == after.subrange(new.start as int, new.end as int)
}

/// Every unselected child retains its exact bytes in a contained new interval.
pub(crate) open spec fn siblings_same(before: Seq<u8>, after: Seq<u8>, layout: Layout, selected: int) -> bool {
    forall|i: int| 0 <= i < child_count(before, layout) && (i < selected || selected < i)
        ==> #[trigger] sibling_same(before, after, layout, i)
}

/// Rebuilds a parent from a valid edited child and byte-identical siblings.
pub(crate) proof fn parent_join(before: Seq<u8>, after: Seq<u8>, layout: Layout,
    selected: int, budget: nat, semantic: bool)
    requires schema_valid(before, layout, budget, semantic),
        local_valid(after, layout, semantic),
        child_count(after, layout) == child_count(before, layout),
        0 <= selected < child_count(before, layout),
        child_valid(after, layout, selected, (budget - 1) as nat, semantic),
        siblings_same(before, after, layout, selected),
    ensures schema_valid(after, layout, budget, semantic),
{
    children_all(before, layout, 0, (budget - 1) as nat, semantic);
    assert forall|i: int| 0 <= i < child_count(after, layout)
        implies #[trigger] child_valid(after, layout, i, (budget - 1) as nat, semantic) by {
        if i != selected {
            assert(!matches!(layout.head(), LayoutHead::Enum { .. }));
            assert(sibling_same(before, after, layout, i));
            let old = child_span(before, layout, i);
            let new = child_span(after, layout, i);
            assert(child_valid(before, layout, i, (budget - 1) as nat, semantic));
            subtree_frame(before, after, old, new, child_layout(layout, i),
                (budget - 1) as nat, semantic);
            assert(schema_valid(after.subrange(new.start as int, new.end as int),
                child_layout(layout, i), (budget - 1) as nat, semantic));
        }
    }
    children_all(after, layout, 0, (budget - 1) as nat, semantic);
}

/// Exact sibling frames and new local partitions along an ordinal path.
pub(crate) open spec fn framed_path(before: Seq<u8>, after: Seq<u8>, layout: Layout,
    path: Seq<int>, semantic: bool) -> bool
    decreases path.len(),
{
    if path.len() == 0 { true } else {
        let selected = path[0];
        let old = child_span(before, layout, selected);
        let new = child_span(after, layout, selected);
        &&& local_valid(after, layout, semantic)
        &&& child_count(before, layout) == child_count(after, layout)
        &&& 0 <= selected < child_count(before, layout)
        &&& old.start <= old.end <= before.len()
        &&& new.start <= new.end <= after.len()
        &&& active_child_layout(before, layout, selected) == active_child_layout(after, layout, selected)
        &&& (layout.head() is Enum ==> before[0] == after[0])
        &&& siblings_same(before, after, layout, selected)
        &&& framed_path(before.subrange(old.start as int, old.end as int),
            after.subrange(new.start as int, new.end as int), active_child_layout(before, layout, selected),
            path.subrange(1, path.len() as int), semantic)
    }
}

/// Validity of just the final edited subtree, at its remaining depth budget.
pub(crate) open spec fn edited_path_valid(after: Seq<u8>, layout: Layout, path: Seq<int>,
    budget: nat, semantic: bool) -> bool
    decreases path.len(),
{
    if path.len() == 0 { schema_valid(after, layout, budget, semantic) } else {
        let span = child_span(after, layout, path[0]);
        budget > 0 && edited_path_valid(after.subrange(span.start as int, span.end as int),
            active_child_layout(after, layout, path[0]), path.subrange(1, path.len() as int),
            (budget - 1) as nat, semantic)
    }
}

/// Induction lifts one valid edited subtree through framed parent partitions.
pub(crate) proof fn nested_schema_join(before: Seq<u8>, after: Seq<u8>, layout: Layout,
    path: Seq<int>, budget: nat, semantic: bool)
    requires schema_valid(before, layout, budget, semantic),
        framed_path(before, after, layout, path, semantic),
        edited_path_valid(after, layout, path, budget, semantic),
    ensures schema_valid(after, layout, budget, semantic),
    decreases path.len(),
{
    hide(le_word);
    reveal_with_fuel(framed_path, 2);
    reveal_with_fuel(edited_path_valid, 2);
    if path.len() > 0 {
        let selected = path[0];
        let old = child_span(before, layout, selected);
        let new = child_span(after, layout, selected);
        child_from_children(before, layout, 0, selected, (budget - 1) as nat, semantic);
        nested_schema_join(before.subrange(old.start as int, old.end as int),
            after.subrange(new.start as int, new.end as int), active_child_layout(before, layout, selected),
            path.subrange(1, path.len() as int), (budget - 1) as nat, semantic);
        parent_join(before, after, layout, selected, budget, semantic);
    }
}

/// Adjacent monotone 4-byte ends imply order between any two directory entries.
pub(crate) proof fn directory_order(bytes: Seq<u8>, first: int, count: int, i: int, j: int)
    requires 0 <= i <= j < count,
        forall|k: int| 0 < k < count ==> #[trigger] le_word(bytes, first + 4 * (k - 1))
            <= le_word(bytes, first + 4 * k),
    ensures le_word(bytes, first + 4 * i) <= le_word(bytes, first + 4 * j),
    decreases j - i,
{
    if i < j {
        directory_order(bytes, first, count, i, j - 1);
    }
}

/// Adjacent monotone strided ends imply order between any two directory entries.
pub(crate) proof fn strided_directory_order(
    bytes: Seq<u8>,
    first: int,
    stride: int,
    count: int,
    i: int,
    j: int,
)
    requires
        stride >= 4,
        0 <= i <= j < count,
        forall|k: int| 0 < k < count ==>
            #[trigger] le_word(bytes, first + (k - 1) * stride)
                <= le_word(bytes, first + k * stride),
    ensures
        le_word(bytes, first + i * stride) <= le_word(bytes, first + j * stride),
    decreases j - i,
{
    if i < j {
        strided_directory_order(bytes, first, stride, count, i, j - 1);
    }
}

/// A present Option keeps its tag and validates the replacement's exact span.
pub(crate) proof fn option_parent(after: Seq<u8>, layout: Layout, budget: nat, semantic: bool)
    requires budget > 1, descriptor_valid(layout, MAX_DEPTH as nat),
        matches!(layout.head(), LayoutHead::Option { .. }),
        1 <= after.len() <= u32::MAX, after[0] == 1,
        width_spec(child_layout(layout, 0)).is_some()
            ==> after.len() == 1 + width_spec(child_layout(layout, 0)).unwrap(),
        schema_valid(after.subrange(1, after.len() as int), child_layout(layout, 0),
            (budget - 1) as nat, semantic),
    ensures schema_valid(after, layout, budget, semantic),
{
    assert(local_valid(after, layout, semantic));
    assert(child_count(after, layout) == 1);
    assert(child_valid(after, layout, 0, (budget - 1) as nat, semantic));
    reveal_with_fuel(children_valid, 3);
}

/// A present FixedOption keeps its tag, width, and exact child span.
pub(crate) proof fn fixed_option_preservation(
    before: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    semantic: bool,
)
    requires
        local_valid(before, layout, semantic),
        matches!(layout.head(), LayoutHead::FixedOption { .. }),
        before.len() >= 1 && before[0] == 1,
        after.len() == before.len(),
        after[0] == 1,
    ensures
        local_valid(after, layout, semantic),
        child_count(after, layout) == 1,
        child_span(after, layout, 0) == (Span { start: 1, end: after.len() as u32 }),
{
    reveal(fixed_option_shape);
    reveal(fixed_option_padding_valid);
}

/// Preserves an admitted Enum's local validity, active child layout, and payload span.
///
/// Covers both fixed-width enums (requiring `delta == 0` and unchanged trailing zero padding)
/// and variable-width enums (preserving tag and exact payload span `[1, after.len())`).
pub(crate) proof fn enum_payload_preservation(
    before: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    delta: int,
    semantic: bool,
)
    requires
        local_valid(before, layout, semantic),
        layout.head() is Enum,
        enum_partition(before, layout).is_ok(),
        enum_partition(before, layout).unwrap().payload.is_some(),
        1 <= after.len() <= u32::MAX,
        after.len() == before.len() + delta,
        after[0] == before[0],
        width_spec(layout).is_some() ==> delta == 0,
        width_spec(active_child_layout(before, layout, 0)).is_some() ==> delta == 0,
        width_spec(layout).is_some() ==> ({
            let old_span = enum_child_span(before, layout);
            after.subrange(old_span.end as int, after.len() as int)
                == before.subrange(old_span.end as int, before.len() as int)
        }),
    ensures
        local_valid(after, layout, semantic),
        child_count(after, layout) == 1,
        active_child_layout(after, layout, 0) == active_child_layout(before, layout, 0),
        enum_child_span(after, layout) == (Span {
            start: 1,
            end: (enum_child_span(before, layout).end as int + delta) as u32,
        }),
{
    reveal(enum_partition);
    reveal(enum_child_span);
    reveal(enum_padding_valid);
    reveal(zero_bytes_valid);
    enum_partition_metadata(before, layout, MAX_DEPTH as nat);
    let old_part = enum_partition(before, layout).unwrap();
    let (old_span, child) = old_part.payload.unwrap();
    if width_spec(layout).is_none() && width_spec(child).is_some() {
        tagged_value_extent(before.len() as int, true, width_spec(child));
        assert(before.len() == 1 + width_spec(child).unwrap());
        assert(after.len() == 1 + width_spec(child).unwrap());
    }
    enum_payload_replacement(before, after, layout, child);
    let new_part = enum_partition(after, layout).unwrap();
    let new_span = new_part.payload.unwrap().0;
    if width_spec(layout).is_some() {
        assert(delta == 0);
        assert(new_span == old_span);
        assert(enum_padding_start(new_part) == enum_padding_start(old_part));
        if semantic {
            let start = enum_padding_start(new_part) as int;
            assert(after.subrange(start, after.len() as int)
                =~= before.subrange(start, before.len() as int));
        }
    } else {
        assert(old_span.end == before.len());
        assert(new_span.end == after.len());
        assert(enum_padding_start(new_part) == after.len());
        assert(after.subrange(after.len() as int, after.len() as int).len() == 0);
    }
}

/// A uniform shift of a struct's variable ends preserves its local partition.
pub(crate) proof fn struct_variable_join(before: Seq<u8>, after: Seq<u8>, layout: Layout,
    index: int, delta: int, semantic: bool)
    requires local_valid(before, layout, semantic),
        matches!(layout.head(), LayoutHead::Struct { .. }),
        0 <= after.len() <= u32::MAX, after.len() == before.len() + delta,
        (match layout.head() { LayoutHead::Struct { fixed_bytes, variable, .. } => {
            &&& 0 <= index < variable.len() <= 65535
            &&& forall|i: int| 0 <= i < variable.len() - 1 ==> #[trigger]
                le_word(after, fixed_bytes as int + 4 * i)
                    == le_word(before, fixed_bytes as int + 4 * i) + if i < index { 0int } else { delta }
            &&& struct_layout::payload_start(layout)
                <= struct_layout::variable_span(before, layout, index as u16).start
                <= struct_layout::variable_span(before, layout, index as u16).end as int + delta
        }, _ => false }),
    ensures local_valid(after, layout, semantic),
        child_count(after, layout) == child_count(before, layout),
{
    let (fixed_bytes, fixed, variable) = match layout.head() {
        LayoutHead::Struct { fixed_bytes, fixed, variable } => (fixed_bytes, fixed, variable),
        _ => { assert(false); return; },
    };
    let p = struct_layout::payload_start(layout);
    let selected = struct_layout::variable_span(before, layout, index as u16);
    assert(p <= after.len()) by {
        if index + 1 == variable.len() {
            assert(selected.end == before.len());
        } else {
            assert(le_word(before, fixed_bytes as int + 4 * index) <= before.len() - p);
            assert(selected.end == p + le_word(before, fixed_bytes as int + 4 * index));
        }
    }
    assert forall|i: int| 0 <= i < variable.len() - 1 implies {
        let end = #[trigger] le_word(after, fixed_bytes as int + 4 * i);
        &&& end <= after.len() - p
        &&& if i == 0 { 0 <= end }
            else { le_word(after, fixed_bytes as int + 4 * (i - 1)) <= end }
    } by {
        let old_end = le_word(before, fixed_bytes as int + 4 * i);
        assert(old_end <= before.len() - p);
        if i < index {
            assert(old_end <= selected.start - p) by {
                directory_order(before, fixed_bytes as int, variable.len() - 1,
                    i, index - 1);
            }
        } else if i == index && i > 0 {
            assert(selected.start == p + le_word(before, fixed_bytes as int + 4 * (i - 1)));
            assert(selected.end == p + old_end);
        }
    }
    assert(struct_layout::struct_shape(after, layout));
}

/// Fixed struct fields pack strictly in order within `[0, size)`, so distinct fields are disjoint.
proof fn fixed_fields_disjoint_and_bounded(
    fixed: Seq<Field>,
    variable: Seq<Field>,
    size: u32,
    i: int,
    j: int,
    offset: int,
    budget: nat,
)
    requires
        descriptor_fields(fixed, variable, size, i, j, offset, budget),
    ensures
        offset <= size,
        forall|k: int| #![trigger fixed[k]] i <= k < fixed.len() ==> {
            let f = fixed[k];
            &&& width_spec(f.layout).is_some()
            &&& offset <= f.offset
            &&& f.offset + width_spec(f.layout).unwrap() <= size
        },
        forall|a: int, b: int| #![trigger fixed[a], fixed[b]] i <= a < b < fixed.len() ==>
            fixed[a].offset + width_spec(fixed[a].layout).unwrap() <= fixed[b].offset,
    decreases fixed.len() + variable.len() - i - j,
{
    reveal_with_fuel(descriptor_fields, 2);
    if i < fixed.len() && (j == variable.len() || fixed[i].declaration <= variable[j].declaration) {
        let width = width_spec(fixed[i].layout).unwrap();
        fixed_fields_disjoint_and_bounded(fixed, variable, size, i + 1, j, offset + width, budget);
    } else if j < variable.len() {
        fixed_fields_disjoint_and_bounded(fixed, variable, size, i, j + 1, offset, budget);
    }
}

/// Every retained child of a fixed-stride list is checked at its new ordinal.
pub(crate) proof fn fixed_list_parent(before: Seq<u8>, after: Seq<u8>, layout: Layout,
    source: Seq<int>, inserted: Option<int>, input: Seq<u8>, budget: nat, semantic: bool)
    requires schema_valid(before, layout, budget, semantic),
        matches!(layout.head(), LayoutHead::List { .. }),
        width_spec(child_layout(layout, 0)).is_some(),
        4 <= after.len() <= u32::MAX,
        after.len() == 4 + le_word(after, 0)
            * width_spec(child_layout(layout, 0)).unwrap(),
        source.len() == le_word(after, 0),
        inserted.is_some() ==> 0 <= inserted.unwrap() < source.len()
            && schema_valid(input, child_layout(layout, 0), (budget - 1) as nat, semantic),
        forall|i: int| #![trigger child_span(after, layout, i)] 0 <= i < source.len() ==> {
            let new = child_span(after, layout, i);
            &&& new.start <= new.end <= after.len()
            &&& if inserted == Some(i) {
                after.subrange(new.start as int, new.end as int) == input
            } else {
                let old = child_span(before, layout, source[i]);
                &&& 0 <= source[i] < child_count(before, layout)
                &&& old.start <= old.end <= before.len()
                &&& after.subrange(new.start as int, new.end as int)
                    == before.subrange(old.start as int, old.end as int)
            }
        },
    ensures schema_valid(after, layout, budget, semantic),
{
    assert(local_valid(after, layout, semantic));
    children_all(before, layout, 0, (budget - 1) as nat, semantic);
    assert forall|i: int| 0 <= i < child_count(after, layout)
        implies #[trigger] child_valid(after, layout, i, (budget - 1) as nat, semantic) by {
        if inserted != Some(i) {
            let old = child_span(before, layout, source[i]);
            let new = child_span(after, layout, i);
            assert(child_layout(layout, source[i]) == child_layout(layout, i));
            assert(child_valid(before, layout, source[i], (budget - 1) as nat, semantic));
            subtree_frame(before, after, old, new, child_layout(layout, i),
                (budget - 1) as nat, semantic);
        }
    }
    children_all(after, layout, 0, (budget - 1) as nat, semantic);
}

/// Uniform shift of a variable-element list's directory words preserves `list_shape` & `child_count`.
pub(crate) proof fn var_list_ancestor_join(
    before: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    selected: int,
    delta: int,
    semantic: bool,
)
    requires
        local_valid(before, layout, semantic),
        matches!(layout.head(), LayoutHead::List { .. }),
        list_layout::element_width(layout).is_none(),
        4 <= after.len() <= u32::MAX,
        after.len() == before.len() + delta,
        0 <= selected < le_word(before, 0),
        le_word(after, 0) == le_word(before, 0),
        forall|i: int| 0 <= i < le_word(before, 0) - 1 ==>
            #[trigger] le_word(after, 4 + 4 * i)
                == le_word(before, 4 + 4 * i) + if i < selected { 0int } else { delta },
        list_layout::payload_start(before, layout)
            <= list_layout::element_span(before, layout, selected as u32).start
            <= list_layout::element_span(before, layout, selected as u32).end as int + delta,
    ensures
        local_valid(after, layout, semantic),
        child_count(after, layout) == child_count(before, layout),
{
    let count = le_word(before, 0);
    let p = list_layout::payload_start(before, layout);
    let sel_span = list_layout::element_span(before, layout, selected as u32);
    assert(list_layout::payload_start(after, layout) == p);
    assert(p <= after.len()) by {
        if selected + 1 == count {
            assert(sel_span.end == before.len());
        } else {
            assert(le_word(before, 4 + 4 * selected) <= before.len() - p);
            assert(sel_span.end == p + le_word(before, 4 + 4 * selected));
        }
    }
    assert forall|i: int| 0 <= i < count - 1 implies {
        let end = #[trigger] le_word(after, 4 + 4 * i);
        &&& end <= after.len() - p
        &&& if i == 0 { 0 <= end } else { le_word(after, 4 + 4 * (i - 1)) <= end }
    } by {
        let old_end = le_word(before, 4 + 4 * i);
        assert(old_end <= before.len() - p);
        if i < selected {
            assert(old_end <= sel_span.start - p) by {
                directory_order(before, 4, count - 1, i, selected - 1);
            }
        } else if i == selected && i > 0 {
            assert(sel_span.start == p + le_word(before, 4 + 4 * (i - 1)));
            assert(sel_span.end == p + old_end);
        }
    }
    assert(list_layout::list_shape(after, layout));
}

/// Preserves `schema_valid` for a variable-element `List<Var>` across indexed insert/remove edits.
pub(crate) proof fn var_list_dir_preservation(
    before: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    source: Seq<int>,
    inserted: Option<int>,
    input: Seq<u8>,
    budget: nat,
    semantic: bool,
)
    requires
        schema_valid(before, layout, budget, semantic),
        matches!(layout.head(), LayoutHead::List { .. }),
        list_layout::element_width(layout).is_none(),
        list_layout::list_shape(after, layout),
        source.len() == le_word(after, 0),
        inserted.is_some() ==> 0 <= inserted.unwrap() < source.len()
            && schema_valid(input, child_layout(layout, 0), (budget - 1) as nat, semantic),
        forall|i: int| #![trigger child_span(after, layout, i)] 0 <= i < source.len() ==> {
            let new = child_span(after, layout, i);
            &&& new.start <= new.end <= after.len()
            &&& if inserted == Some(i) {
                after.subrange(new.start as int, new.end as int) == input
            } else {
                let old = child_span(before, layout, source[i]);
                &&& 0 <= source[i] < child_count(before, layout)
                &&& old.start <= old.end <= before.len()
                &&& after.subrange(new.start as int, new.end as int)
                    == before.subrange(old.start as int, old.end as int)
            }
        },
    ensures
        schema_valid(after, layout, budget, semantic),
{
    assert(local_valid(after, layout, semantic));
    children_all(before, layout, 0, (budget - 1) as nat, semantic);
    assert forall|i: int| 0 <= i < child_count(after, layout)
        implies #[trigger] child_valid(after, layout, i, (budget - 1) as nat, semantic)
    by {
        if inserted != Some(i) {
            let old = child_span(before, layout, source[i]);
            let new = child_span(after, layout, i);
            assert(child_layout(layout, source[i]) == child_layout(layout, i));
            assert(child_valid(before, layout, source[i], (budget - 1) as nat, semantic));
            subtree_frame(before, after, old, new, child_layout(layout, i),
                (budget - 1) as nat, semantic);
        }
    }
    children_all(after, layout, 0, (budget - 1) as nat, semantic);
}

/// Preserves strict key ordering and key canonization across an order-preserving map edit
/// (insert, remove, or replace), using [`lex_transitive`] for pairs crossing an inserted key.
proof fn map_keys_order_preservation(
    before: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    source: Seq<int>,
    inserted: Option<int>,
    semantic: bool,
)
    requires
        local_valid(before, layout, semantic),
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::map_shape(after, layout),
        source.len() == le_word(after, 0),
        forall|i: int| #![trigger source[i]] #![trigger encoded_key(after, layout, i)]
            0 <= i < source.len() && inserted != Some(i) ==>
                0 <= source[i] < le_word(before, 0)
                && encoded_key(after, layout, i) == encoded_key(before, layout, source[i]),
        forall|i: int, j: int| #![trigger source[i], source[j]]
            0 <= i < j < source.len() && inserted != Some(i) && inserted != Some(j)
            ==> source[i] < source[j],
        inserted.is_some() ==> ({
            let ins = inserted.unwrap();
            &&& 0 <= ins < source.len()
            &&& (semantic ==> (!bool_keys(layout) || encoded_key(after, layout, ins)[0] <= 1))
            &&& (semantic && ins > 0 ==>
                lex_less(encoded_key(after, layout, ins - 1), encoded_key(after, layout, ins)))
            &&& (semantic && ins + 1 < source.len() ==>
                lex_less(encoded_key(after, layout, ins), encoded_key(after, layout, ins + 1)))
        }),
    ensures
        local_valid(after, layout, semantic),
{
    if semantic {
        let n = le_word(after, 0);
        assert(keys_canonical(after, layout, n)) by {
            assert forall|i: int| 0 <= i < n implies !bool_keys(layout)
                || (#[trigger] encoded_key(after, layout, i))[0] <= 1
            by {
                if inserted != Some(i) {
                    assert(encoded_key(after, layout, i) == encoded_key(before, layout, source[i]));
                }
            }
        }
        assert(keys_ordered(after, layout, n)) by {
            assert forall|i: int, j: int| 0 <= i < j < n implies
                lex_less(#[trigger] encoded_key(after, layout, i), #[trigger] encoded_key(after, layout, j))
            by {
                if inserted != Some(i) && inserted != Some(j) {
                    assert(source[i] < source[j]);
                    assert(encoded_key(after, layout, i) == encoded_key(before, layout, source[i]));
                    assert(encoded_key(after, layout, j) == encoded_key(before, layout, source[j]));
                } else if inserted == Some(i) {
                    let ins = i;
                    assert(ins + 1 <= j);
                    if j == ins + 1 {
                        assert(lex_less(encoded_key(after, layout, ins), encoded_key(after, layout, ins + 1)));
                    } else {
                        assert(source[ins + 1] < source[j]);
                        assert(lex_less(encoded_key(after, layout, ins), encoded_key(after, layout, ins + 1)));
                        assert(lex_less(encoded_key(after, layout, ins + 1), encoded_key(after, layout, j)));
                        lex_transitive(
                            encoded_key(after, layout, ins),
                            encoded_key(after, layout, ins + 1),
                            encoded_key(after, layout, j),
                        );
                    }
                } else {
                    let ins = j;
                    assert(i <= ins - 1);
                    if i == ins - 1 {
                        assert(lex_less(encoded_key(after, layout, ins - 1), encoded_key(after, layout, ins)));
                    } else {
                        assert(source[i] < source[ins - 1]);
                        assert(lex_less(encoded_key(after, layout, i), encoded_key(after, layout, ins - 1)));
                        assert(lex_less(encoded_key(after, layout, ins - 1), encoded_key(after, layout, ins)));
                        lex_transitive(
                            encoded_key(after, layout, i),
                            encoded_key(after, layout, ins - 1),
                            encoded_key(after, layout, ins),
                        );
                    }
                }
            }
        }
    }
}

/// Preserves `schema_valid` for a fixed-value `Map<K, Fixed>` across insert, remove, or replace splices.
pub(crate) proof fn fixed_map_splice_preservation(
    before: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    source: Seq<int>,
    inserted: Option<int>,
    input_val: Seq<u8>,
    budget: nat,
    semantic: bool,
)
    requires
        schema_valid(before, layout, budget, semantic),
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_some(),
        4 <= after.len() <= u32::MAX,
        after.len() == 4 + le_word(after, 0) * map_layout::entry_stride(layout),
        source.len() == le_word(after, 0),
        forall|i: int| #![trigger source[i]] #![trigger encoded_key(after, layout, i)]
            0 <= i < source.len() && inserted != Some(i) ==>
                0 <= source[i] < child_count(before, layout)
                && encoded_key(after, layout, i) == encoded_key(before, layout, source[i]),
        forall|i: int, j: int| #![trigger source[i], source[j]]
            0 <= i < j < source.len() && inserted != Some(i) && inserted != Some(j)
            ==> source[i] < source[j],
        inserted.is_some() ==> ({
            let ins = inserted.unwrap();
            &&& 0 <= ins < source.len()
            &&& schema_valid(input_val, child_layout(layout, 0), (budget - 1) as nat, semantic)
            &&& (semantic ==> (!bool_keys(layout) || encoded_key(after, layout, ins)[0] <= 1))
            &&& (semantic && ins > 0 ==>
                lex_less(encoded_key(after, layout, ins - 1), encoded_key(after, layout, ins)))
            &&& (semantic && ins + 1 < source.len() ==>
                lex_less(encoded_key(after, layout, ins), encoded_key(after, layout, ins + 1)))
        }),
        forall|i: int| #![trigger child_span(after, layout, i)] 0 <= i < source.len() ==> {
            let new = child_span(after, layout, i);
            &&& new.start <= new.end <= after.len()
            &&& if inserted == Some(i) {
                after.subrange(new.start as int, new.end as int) == input_val
            } else {
                let old = child_span(before, layout, source[i]);
                &&& old.start <= old.end <= before.len()
                &&& after.subrange(new.start as int, new.end as int)
                    == before.subrange(old.start as int, old.end as int)
            }
        },
    ensures
        schema_valid(after, layout, budget, semantic),
{
    hide(le_word);
    assert(map_layout::map_shape(after, layout));
    map_keys_order_preservation(before, after, layout, source, inserted, semantic);
    children_all(before, layout, 0, (budget - 1) as nat, semantic);
    assert forall|i: int| 0 <= i < child_count(after, layout)
        implies #[trigger] child_valid(after, layout, i, (budget - 1) as nat, semantic)
    by {
        if inserted != Some(i) {
            let old = child_span(before, layout, source[i]);
            let new = child_span(after, layout, i);
            assert(0 <= source[i] < child_count(before, layout));
            assert(child_layout(layout, source[i]) == child_layout(layout, i));
            assert(child_valid(before, layout, source[i], (budget - 1) as nat, semantic));
            subtree_frame(before, after, old, new, child_layout(layout, i),
                (budget - 1) as nat, semantic);
        }
    }
    children_all(after, layout, 0, (budget - 1) as nat, semantic);
}

/// Uniform shift of a variable-value map's directory ends with untouched keys preserves `local_valid`.
pub(crate) proof fn var_map_ancestor_join(
    before: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    selected: int,
    delta: int,
    semantic: bool,
)
    requires
        local_valid(before, layout, semantic),
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_none(),
        4 <= after.len() <= u32::MAX,
        after.len() == before.len() + delta,
        0 <= selected < le_word(before, 0),
        le_word(after, 0) == le_word(before, 0),
        forall|i: int| 0 <= i < le_word(before, 0) ==>
            #[trigger] encoded_key(after, layout, i) == encoded_key(before, layout, i),
        forall|i: int| 0 <= i < le_word(before, 0) ==>
            #[trigger] le_word(after, 4 + i * map_layout::entry_stride(layout) + map_layout::key_width(layout))
                == le_word(before, 4 + i * map_layout::entry_stride(layout) + map_layout::key_width(layout))
                    + if i < selected { 0int } else { delta },
        map_layout::payload_start(before, layout)
            <= map_layout::value_span(before, layout, selected as u32).start
            <= map_layout::value_span(before, layout, selected as u32).end as int + delta,
    ensures
        local_valid(after, layout, semantic),
        child_count(after, layout) == child_count(before, layout),
{
    let count = le_word(before, 0);
    let stride = map_layout::entry_stride(layout);
    let kw = map_layout::key_width(layout) as int;
    let p = map_layout::payload_start(before, layout);
    let sel_span = map_layout::value_span(before, layout, selected as u32);
    assert(stride == kw + 4 && stride >= 4);
    assert(map_layout::payload_start(after, layout) == p);
    assert(le_word(before, 4 + selected * stride + kw) <= before.len() - p);
    assert(sel_span.end == p + le_word(before, 4 + selected * stride + kw));
    assert(p <= after.len());
    assert(le_word(after, 4 + (count - 1) * stride + kw) == after.len() - p);
    assert forall|i: int| 0 <= i < count implies {
        let end = #[trigger] le_word(after, 4 + i * stride + kw);
        &&& end <= after.len() - p
        &&& if i == 0 { 0 <= end }
            else { le_word(after, 4 + (i - 1) * stride + kw) <= end }
    } by {
        let old_end = le_word(before, 4 + i * stride + kw);
        assert(old_end <= before.len() - p);
        if i < selected {
            assert(old_end <= sel_span.start - p) by {
                assert forall|k: int| 0 < k < count implies
                    #[trigger] le_word(before, (4 + kw) + (k - 1) * stride)
                        <= le_word(before, (4 + kw) + k * stride)
                by {
                    assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
                    assert((4 + kw) + k * stride == 4 + k * stride + kw);
                }
                strided_directory_order(before, 4 + kw, stride, count, i, selected - 1);
                assert((4 + kw) + i * stride == 4 + i * stride + kw);
                assert((4 + kw) + (selected - 1) * stride == 4 + (selected - 1) * stride + kw);
            }
        } else if i == selected && i > 0 {
            assert(sel_span.start == p + le_word(before, 4 + (i - 1) * stride + kw));
            assert(sel_span.end == p + old_end);
        }
    }
    assert(map_layout::map_shape(after, layout));
    if semantic {
        assert(keys_canonical(after, layout, count)) by {
            assert forall|i: int| 0 <= i < count implies !bool_keys(layout)
                || (#[trigger] encoded_key(after, layout, i))[0] <= 1
            by {
                assert(encoded_key(after, layout, i) == encoded_key(before, layout, i));
            }
        }
        assert(keys_ordered(after, layout, count)) by {
            assert forall|i: int, j: int| 0 <= i < j < count implies
                lex_less(#[trigger] encoded_key(after, layout, i), #[trigger] encoded_key(after, layout, j))
            by {
                assert(encoded_key(after, layout, i) == encoded_key(before, layout, i));
                assert(encoded_key(after, layout, j) == encoded_key(before, layout, j));
            }
        }
    }
}

/// Preserves `schema_valid` for a variable-value `Map<K, Var>` across indexed insert/remove edits.
pub(crate) proof fn var_map_dir_preservation(
    before: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    source: Seq<int>,
    inserted: Option<int>,
    input_val: Seq<u8>,
    budget: nat,
    semantic: bool,
)
    requires
        schema_valid(before, layout, budget, semantic),
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_none(),
        map_layout::map_shape(after, layout),
        source.len() == le_word(after, 0),
        forall|i: int| #![trigger source[i]] #![trigger encoded_key(after, layout, i)]
            0 <= i < source.len() && inserted != Some(i) ==>
                0 <= source[i] < child_count(before, layout)
                && encoded_key(after, layout, i) == encoded_key(before, layout, source[i]),
        forall|i: int, j: int| #![trigger source[i], source[j]]
            0 <= i < j < source.len() && inserted != Some(i) && inserted != Some(j)
            ==> source[i] < source[j],
        inserted.is_some() ==> ({
            let ins = inserted.unwrap();
            &&& 0 <= ins < source.len()
            &&& schema_valid(input_val, child_layout(layout, 0), (budget - 1) as nat, semantic)
            &&& (semantic ==> (!bool_keys(layout) || encoded_key(after, layout, ins)[0] <= 1))
            &&& (semantic && ins > 0 ==>
                lex_less(encoded_key(after, layout, ins - 1), encoded_key(after, layout, ins)))
            &&& (semantic && ins + 1 < source.len() ==>
                lex_less(encoded_key(after, layout, ins), encoded_key(after, layout, ins + 1)))
        }),
        forall|i: int| #![trigger child_span(after, layout, i)] 0 <= i < source.len() ==> {
            let new = child_span(after, layout, i);
            &&& new.start <= new.end <= after.len()
            &&& if inserted == Some(i) {
                after.subrange(new.start as int, new.end as int) == input_val
            } else {
                let old = child_span(before, layout, source[i]);
                &&& old.start <= old.end <= before.len()
                &&& after.subrange(new.start as int, new.end as int)
                    == before.subrange(old.start as int, old.end as int)
            }
        },
    ensures
        schema_valid(after, layout, budget, semantic),
{
    hide(le_word);
    map_keys_order_preservation(before, after, layout, source, inserted, semantic);
    children_all(before, layout, 0, (budget - 1) as nat, semantic);
    assert forall|i: int| 0 <= i < child_count(after, layout)
        implies #[trigger] child_valid(after, layout, i, (budget - 1) as nat, semantic)
    by {
        if inserted != Some(i) {
            let old = child_span(before, layout, source[i]);
            let new = child_span(after, layout, i);
            assert(0 <= source[i] < child_count(before, layout));
            assert(child_layout(layout, source[i]) == child_layout(layout, i));
            assert(child_valid(before, layout, source[i], (budget - 1) as nat, semantic));
            subtree_frame(before, after, old, new, child_layout(layout, i),
                (budget - 1) as nat, semantic);
        }
    }
    children_all(after, layout, 0, (budget - 1) as nat, semantic);
}

// ============================================================================
// Direct End-to-End Wiring to `crate::splice` (validity preservation, Unbounded Depth)
// ============================================================================

/// Proves that no byte of any interleaved map key falls inside a strided map end-word `DirRun`.
pub(crate) proof fn lemma_map_key_not_in_dir_run(
    base: int,
    key_width: int,
    count: int,
    first_idx: int,
    key_idx: int,
    p: int,
    run: DirRun,
)
    requires
        key_width >= 1,
        0 <= first_idx <= count,
        0 <= key_idx < count,
        run.offset as int == base + 4 + first_idx * (key_width + 4) + key_width,
        run.count as int == count - first_idx,
        run.stride as int == key_width + 4,
        base + 4 + key_idx * (key_width + 4) <= p,
        p < base + 4 + key_idx * (key_width + 4) + key_width,
    ensures
        !in_dir_run(p, run),
{
    let stride = key_width + 4;
    if key_idx <= first_idx {
        assert(key_idx * stride <= first_idx * stride) by(nonlinear_arith)
            requires key_idx <= first_idx, stride >= 5;
        assert(p < run.offset as int);
    } else {
        let k = key_idx - first_idx - 1;
        let off = p - (base + 4 + key_idx * stride);
        assert(k >= 0 && 0 <= off < key_width);
        assert(p - run.offset as int == stride * k + (4 + off)) by(nonlinear_arith)
            requires
                stride == key_width + 4,
                k == key_idx - first_idx - 1,
                off == p - (base + 4 + key_idx * stride),
                run.offset as int == base + 4 + first_idx * stride + key_width;
        vstd::arithmetic::div_mod::lemma_mod_multiples_vanish(k, 4 + off, stride);
        vstd::arithmetic::div_mod::lemma_small_mod((4 + off) as nat, stride as nat);
        assert((p - run.offset as int) % stride == 4 + off);
        assert((p - run.offset as int) % stride >= 4);
    }
}

/// Common byte-level effect of `splice_region` and `splice_indexed` outside an edited subtree
/// `[edit_start, edit_end)` whose post-splice extent is `[edit_start, edit_end + delta)`.
pub(crate) open spec fn ancestor_splice_effect(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
) -> bool {
    let edit_new_end = edit_end + delta;
    &&& 0 <= edit_start <= edit_end <= old_used <= before.len()
    &&& 0 <= edit_start <= edit_new_end <= new_used <= after.len()
    &&& new_used == old_used + delta
    &&& after.len() == before.len()
    &&& after.subrange(edit_new_end, new_used) == before.subrange(edit_end, old_used)
    &&& forall|p: int| 0 <= p < edit_start && !in_runs(p, runs)
            ==> #[trigger] after[p] == before[p]
    &&& dir_runs_non_overlapping(runs, edit_start)
    &&& forall|r: int, j: int|
            0 <= r < runs.len() && !runs[r].is_u16 && 0 <= j < runs[r].count ==>
                #[trigger] le_word(after, runs[r].offset as int + j * runs[r].stride as int)
                    == le_word(before, runs[r].offset as int + j * runs[r].stride as int) + delta
}

/// Number of `DirRun` entries consumed by one ancestor node at `selected`.
pub(crate) open spec fn ancestor_node_consumes_run(
    node_bytes: Seq<u8>,
    layout: Layout,
    selected: int,
) -> bool {
    match layout.head() {
        LayoutHead::Struct { fixed, variable, .. } =>
            selected >= fixed.len() && (variable.len() - 1 - (selected - fixed.len())) > 0,
        LayoutHead::List { element } =>
            width_spec(element).is_none() && (le_word(node_bytes, 0) - 1 - selected) > 0,
        LayoutHead::Map { value, .. } =>
            width_spec(value).is_none() && (le_word(node_bytes, 0) - selected) > 0,
        _ => false,
    }
}

/// Exact `DirRun` geometry expected for one variable-directory ancestor node at `base`.
pub(crate) open spec fn ancestor_node_run_matches(
    node_bytes: Seq<u8>,
    base: int,
    layout: Layout,
    selected: int,
    run: DirRun,
) -> bool {
    match layout.head() {
        LayoutHead::Struct { fixed_bytes, fixed, variable } => {
            let v = selected - fixed.len();
            &&& !run.is_u16
            &&& run.offset as int == base + fixed_bytes as int + 4 * v
            &&& run.count as int == variable.len() - 1 - v
            &&& run.stride == 4
        },
        LayoutHead::List { .. } => {
            let count = le_word(node_bytes, 0);
            &&& !run.is_u16
            &&& run.offset as int == base + 4 + 4 * selected
            &&& run.count as int == count - 1 - selected
            &&& run.stride == 4
        },
        LayoutHead::Map { key, .. } => {
            let count = le_word(node_bytes, 0);
            let stride = key.width as int + 4;
            &&& !run.is_u16
            &&& run.offset as int == base + 4 + selected * stride + key.width as int
            &&& run.count as int == count - selected
            &&& run.stride as int == stride
        },
        _ => false,
    }
}

/// Layout of the leaf node reached by descending `path` from `layout` inside `bytes[base..base+len]`.
pub(crate) open spec fn path_leaf_layout(
    bytes: Seq<u8>,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
) -> Layout
    decreases path.len(),
{
    if path.len() == 0 {
        layout
    } else {
        let node = bytes.subrange(base, base + len);
        let selected = path[0];
        let cspan = child_span(node, layout, selected);
        path_leaf_layout(
            bytes,
            base + cspan.start as int,
            cspan.end as int - cspan.start as int,
            active_child_layout(node, layout, selected),
            path.subrange(1, path.len() as int),
        )
    }
}

/// Valid ancestor `DirRun` chain matching every variable-directory ancestor along `path`
/// from `[base, base + len)` down to the target subtree `[edit_start, edit_end)`.
pub(crate) open spec fn valid_ancestor_runs(
    before: Seq<u8>,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
) -> bool
    decreases path.len(),
{
    &&& 0 <= base <= base + len <= before.len()
    &&& 0 <= run_idx <= runs.len()
    &&& forall|r: int| 0 <= r < run_idx && (#[trigger] runs[r]).count > 0
            ==> dir_run_end(runs[r]) <= base
    &&& if path.len() == 0 {
            &&& base == edit_start
            &&& base + len == edit_end
            &&& run_idx == runs.len()
        } else {
            let node = before.subrange(base, base + len);
            let selected = path[0];
            let cspan = child_span(node, layout, selected);
            let child_base = base + cspan.start as int;
            let child_len = cspan.end as int - cspan.start as int;
            let consumes = ancestor_node_consumes_run(node, layout, selected);
            let next_run_idx = if consumes { run_idx + 1 } else { run_idx };
            &&& 0 <= selected < child_count(node, layout)
            &&& cspan.start <= cspan.end <= len
            &&& child_base <= edit_start <= edit_end <= child_base + child_len
            &&& (match layout.head() {
                    LayoutHead::Struct { fixed, .. } => selected < fixed.len() ==> delta == 0,
                    LayoutHead::Option { value } => width_spec(value).is_some() ==> delta == 0,
                    LayoutHead::FixedOption { .. } => delta == 0,
                    LayoutHead::Enum { .. } =>
                        (width_spec(layout).is_some() ==> delta == 0)
                        && (width_spec(active_child_layout(node, layout, 0)).is_some() ==> delta == 0),
                    LayoutHead::List { element } => width_spec(element).is_some() ==> delta == 0,
                    LayoutHead::Map { value, .. } => width_spec(value).is_some() ==> delta == 0,
                    _ => false,
                })
            &&& (consumes ==> run_idx < runs.len()
                    && ancestor_node_run_matches(node, base, layout, selected, runs[run_idx]))
            &&& forall|r: int| next_run_idx <= r < runs.len() && (#[trigger] runs[r]).count > 0
                    ==> child_base <= runs[r].offset as int
            &&& valid_ancestor_runs(
                    before,
                    child_base,
                    child_len,
                    active_child_layout(node, layout, selected),
                    path.subrange(1, path.len() as int),
                    edit_start,
                    edit_end,
                    delta,
                    runs,
                    next_run_idx,
                )
        }
}

/// Proves that any byte `p` in `[base, child_base)` outside this level's optional run is outside `runs`.
proof fn lemma_prefix_byte_not_in_runs(
    p: int,
    base: int,
    child_base: int,
    runs: Seq<DirRun>,
    run_idx: int,
    consumes: bool,
)
    requires
        base <= p < child_base,
        0 <= run_idx <= runs.len(),
        consumes ==> run_idx < runs.len() && !in_dir_run(p, runs[run_idx]),
        forall|r: int| 0 <= r < run_idx && (#[trigger] runs[r]).count > 0
            ==> dir_run_end(runs[r]) <= base,
        forall|r: int| (if consumes { run_idx + 1 } else { run_idx }) <= r < runs.len()
            && (#[trigger] runs[r]).count > 0
            ==> child_base <= runs[r].offset as int,
    ensures
        !in_runs(p, runs),
{
    let next_idx = if consumes { run_idx + 1 } else { run_idx };
    assert forall|r: int| 0 <= r < runs.len() implies !#[trigger] in_dir_run(p, runs[r]) by {
        if runs[r].count > 0 {
            if r < run_idx {
                assert(dir_run_end(runs[r]) <= base <= p);
            } else if consumes && r == run_idx {
                assert(!in_dir_run(p, runs[run_idx]));
            } else {
                assert(r >= next_idx);
                assert(p < child_base <= runs[r].offset as int);
            }
        }
    }
}

/// Proves that every sibling `i != selected` of a variable-directory container (Struct/List/Map)
/// preserves its exact bytes across `ancestor_splice_effect`.
proof fn lemma_var_container_siblings_same(
    before: Seq<u8>,
    after: Seq<u8>,
    base: int,
    len: int,
    old_used: int,
    new_used: int,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    layout: Layout,
    selected: int,
    semantic: bool,
)
    requires
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        local_valid(before.subrange(base, base + len), layout, semantic),
        local_valid(after.subrange(base, base + len + delta), layout, semantic),
        child_count(after.subrange(base, base + len + delta), layout)
            == child_count(before.subrange(base, base + len), layout),
        0 <= selected < child_count(before.subrange(base, base + len), layout),
        ({
            let node_b = before.subrange(base, base + len);
            let node_a = after.subrange(base, base + len + delta);
            let cspan = child_span(node_b, layout, selected);
            let child_base = base + cspan.start as int;
            let consumes = ancestor_node_consumes_run(node_b, layout, selected);
            let next_run_idx = if consumes { run_idx + 1 } else { run_idx };
            &&& 0 <= run_idx <= runs.len()
            &&& cspan.start <= cspan.end <= len
            &&& child_base <= edit_start <= edit_end <= base + cspan.end as int
            &&& (consumes ==> run_idx < runs.len()
                    && ancestor_node_run_matches(node_b, base, layout, selected, runs[run_idx])
                    && dir_run_end(runs[run_idx]) <= child_base)
            &&& forall|r: int| 0 <= r < run_idx && (#[trigger] runs[r]).count > 0
                    ==> dir_run_end(runs[r]) <= base
            &&& forall|r: int| next_run_idx <= r < runs.len() && (#[trigger] runs[r]).count > 0
                    ==> child_base <= runs[r].offset as int
            &&& forall|i: int| #![trigger child_span(node_b, layout, i)]
                    0 <= i < child_count(node_b, layout) && (i < selected || selected < i) ==> {
                    let old_s = child_span(node_b, layout, i);
                    let new_s = child_span(node_a, layout, i);
                    &&& old_s.start <= old_s.end <= len
                    &&& new_s.start <= new_s.end <= len + delta
                    &&& (old_s.end <= cspan.start && new_s == old_s
                            && (consumes ==> forall|q: int| base + old_s.start as int <= q < base + old_s.end as int
                                ==> !#[trigger] in_dir_run(q, runs[run_idx])))
                        || (cspan.end <= old_s.start
                            && new_s.start as int == old_s.start as int + delta
                            && new_s.end as int == old_s.end as int + delta)
                }
        }),
    ensures
        siblings_same(
            before.subrange(base, base + len),
            after.subrange(base, base + len + delta),
            layout,
            selected,
        ),
{
    hide(le_word);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let cspan = child_span(node_b, layout, selected);
    let child_base = base + cspan.start as int;
    let consumes = ancestor_node_consumes_run(node_b, layout, selected);
    assert forall|i: int| 0 <= i < child_count(node_b, layout) && (i < selected || selected < i)
        implies #[trigger] sibling_same(node_b, node_a, layout, i)
    by {
        let old_s = child_span(node_b, layout, i);
        let new_s = child_span(node_a, layout, i);
        if old_s.end <= cspan.start && new_s == old_s {
            assert(node_b.subrange(old_s.start as int, old_s.end as int)
                =~= node_a.subrange(new_s.start as int, new_s.end as int)) by {
                assert forall|k: int| 0 <= k < old_s.end - old_s.start implies
                    #[trigger] node_b[old_s.start as int + k] == node_a[new_s.start as int + k]
                by {
                    let p = base + old_s.start as int + k;
                    lemma_prefix_byte_not_in_runs(p, base, child_base, runs, run_idx, consumes);
                    assert(after[p] == before[p]);
                }
            }
        } else {
            assert(cspan.end <= old_s.start);
            assert(node_b.subrange(old_s.start as int, old_s.end as int)
                =~= node_a.subrange(new_s.start as int, new_s.end as int)) by {
                assert forall|k: int| 0 <= k < old_s.end - old_s.start implies
                    #[trigger] node_b.subrange(old_s.start as int, old_s.end as int)[k]
                        == node_a.subrange(new_s.start as int, new_s.end as int)[k]
                by {
                    let old_p = base + old_s.start as int + k;
                    let rel = old_p - edit_end;
                    assert(0 <= rel < old_used - edit_end);
                    assert(edit_end + delta + rel == base + new_s.start as int + k);
                    assert(after.subrange(edit_end + delta, new_used)[rel]
                        == before.subrange(edit_end, old_used)[rel]);
                    assert(after[base + new_s.start as int + k] == before[old_p]);
                }
            }
        }
    }
}

/// Fixed-field branch of [`lemma_ancestor_step_struct`].
#[verifier::spinoff_prover]
proof fn lemma_ancestor_step_struct_fixed(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        match layout.head() { LayoutHead::Struct { fixed, .. } => path[0] < fixed.len(), _ => false },
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    hide(le_word);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let selected = path[0];
    let old_c = child_span(node_b, layout, selected);
    let (fixed_bytes, fixed, variable) = match layout.head() {
        LayoutHead::Struct { fixed_bytes, fixed, variable } => (fixed_bytes, fixed, variable),
        _ => { assert(false); return; },
    };
    let p = struct_layout::payload_start(layout);
    reveal_with_fuel(descriptor_valid, 2);
    fixed_fields_disjoint_and_bounded(fixed.view(), variable.view(), fixed_bytes, 0, 0, 0, MAX_DEPTH as nat);
    assert(delta == 0 && !ancestor_node_consumes_run(node_b, layout, selected));
    assert(node_a.len() == node_b.len());
    assert forall|i: int| 0 <= i < variable.len() - 1 implies
        #[trigger] le_word(node_a, fixed_bytes as int + 4 * i)
            == le_word(node_b, fixed_bytes as int + 4 * i)
    by {
        let at = base + fixed_bytes as int + 4 * i;
        assert(at >= edit_end && at + 4 <= base + len);
        assert(after.subrange(edit_end, new_used)[at - edit_end]
            == before.subrange(edit_end, old_used)[at - edit_end]);
        assert(after.subrange(edit_end, new_used)[at + 1 - edit_end]
            == before.subrange(edit_end, old_used)[at + 1 - edit_end]);
        assert(after.subrange(edit_end, new_used)[at + 2 - edit_end]
            == before.subrange(edit_end, old_used)[at + 2 - edit_end]);
        assert(after.subrange(edit_end, new_used)[at + 3 - edit_end]
            == before.subrange(edit_end, old_used)[at + 3 - edit_end]);
        lemma_le_word_bytes_eq(after, before, at);
        word_subrange(after, base, base + len, fixed_bytes as int + 4 * i);
        word_subrange(before, base, base + len, fixed_bytes as int + 4 * i);
    }
    assert(struct_layout::struct_shape(node_a, layout));
    assert(local_valid(node_a, layout, semantic));
    assert forall|i: int| #![trigger child_span(node_b, layout, i)]
        0 <= i < child_count(node_b, layout) && (i < selected || selected < i) implies {
        let old_s = child_span(node_b, layout, i);
        let new_s = child_span(node_a, layout, i);
        &&& old_s.start <= old_s.end <= len
        &&& new_s.start <= new_s.end <= len + delta
        &&& (old_s.end <= old_c.start && new_s == old_s)
            || (old_c.end <= old_s.start && new_s.start as int == old_s.start as int + delta
                && new_s.end as int == old_s.end as int + delta)
    } by {
        if i >= fixed.len() {
            let vi = i - fixed.len();
            let old_s = struct_layout::variable_span(node_b, layout, vi as u16);
            if vi > 0 {
                directory_order(node_b, fixed_bytes as int, variable.len() - 1, 0, vi - 1);
            }
            if vi + 1 < variable.len() {
                directory_order(node_b, fixed_bytes as int, variable.len() - 1, 0, vi);
            }
            if vi > 0 && vi + 1 < variable.len() {
                directory_order(node_b, fixed_bytes as int, variable.len() - 1, vi - 1, vi);
            }
            assert(p <= old_s.start <= old_s.end <= len);
            assert(old_c.end <= fixed_bytes <= p <= old_s.start);
        }
    }
    lemma_var_container_siblings_same(
        before, after, base, len, old_used, new_used,
        edit_start, edit_end, delta, runs, run_idx, layout, selected, semantic,
    );
}

/// Sibling-preservation helper for [`lemma_ancestor_step_struct_var`].
#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
proof fn lemma_ancestor_step_struct_var_siblings(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    selected: int,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    semantic: bool,
)
    requires
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::Struct { .. }),
        match layout.head() { LayoutHead::Struct { fixed, .. } => selected >= fixed.len(), _ => false },
        descriptor_valid(layout, MAX_DEPTH as nat),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        local_valid(before.subrange(base, base + len), layout, semantic),
        local_valid(after.subrange(base, base + len + delta), layout, semantic),
        ({
            let node_b = before.subrange(base, base + len);
            let node_a = after.subrange(base, base + len + delta);
            let old_c = child_span(node_b, layout, selected);
            let child_base = base + old_c.start as int;
            let consumes = ancestor_node_consumes_run(node_b, layout, selected);
            let next_run_idx = if consumes { run_idx + 1 } else { run_idx };
            match layout.head() {
                LayoutHead::Struct { fixed_bytes, fixed, variable } => {
                    let v = selected - fixed.len();
                    &&& 0 <= selected < fixed.len() + variable.len()
                    &&& 0 <= run_idx <= runs.len()
                    &&& old_c.start <= old_c.end <= len
                    &&& child_base <= edit_start <= edit_end <= base + old_c.end as int
                    &&& (consumes ==> run_idx < runs.len()
                            && ancestor_node_run_matches(node_b, base, layout, selected, runs[run_idx])
                            && dir_run_end(runs[run_idx]) <= base + struct_layout::payload_start(layout)
                            && dir_run_end(runs[run_idx]) <= child_base)
                    &&& forall|r: int| 0 <= r < run_idx && (#[trigger] runs[r]).count > 0
                            ==> dir_run_end(runs[r]) <= base
                    &&& forall|r: int| next_run_idx <= r < runs.len() && (#[trigger] runs[r]).count > 0
                            ==> child_base <= runs[r].offset as int
                    &&& forall|i: int| 0 <= i < variable.len() - 1 ==>
                            #[trigger] le_word(node_a, fixed_bytes as int + 4 * i)
                                == le_word(node_b, fixed_bytes as int + 4 * i) + if i < v { 0int } else { delta }
                },
                _ => false,
            }
        }),
    ensures
        siblings_same(
            before.subrange(base, base + len),
            after.subrange(base, base + len + delta),
            layout,
            selected,
        ),
{
    hide(le_word);
    hide(ancestor_splice_effect);
    assert(old_used <= before.len() && new_used <= after.len()) by {
        reveal(ancestor_splice_effect);
    }
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let old_c = child_span(node_b, layout, selected);
    let consumes = ancestor_node_consumes_run(node_b, layout, selected);
    let (fixed_bytes, fixed, variable) = match layout.head() {
        LayoutHead::Struct { fixed_bytes, fixed, variable } => (fixed_bytes, fixed, variable),
        _ => { assert(false); return; },
    };
    let p = struct_layout::payload_start(layout);
    let v = selected - fixed.len();
    reveal_with_fuel(descriptor_valid, 2);
    fixed_fields_disjoint_and_bounded(fixed.view(), variable.view(), fixed_bytes, 0, 0, 0, MAX_DEPTH as nat);
    if v > 0 {
        directory_order(node_b, fixed_bytes as int, variable.len() - 1, 0, v - 1);
    }
    if v + 1 < variable.len() {
        directory_order(node_b, fixed_bytes as int, variable.len() - 1, 0, v);
    }
    assert forall|i: int| #![trigger child_span(node_b, layout, i)]
        0 <= i < child_count(node_b, layout) && (i < selected || selected < i) implies {
        let old_s = child_span(node_b, layout, i);
        let new_s = child_span(node_a, layout, i);
        &&& old_s.start <= old_s.end <= len
        &&& new_s.start <= new_s.end <= len + delta
        &&& (old_s.end <= old_c.start && new_s == old_s
                && (consumes ==> forall|q: int| base + old_s.start as int <= q < base + old_s.end as int
                    ==> !#[trigger] in_dir_run(q, runs[run_idx])))
            || (old_c.end <= old_s.start
                && new_s.start as int == old_s.start as int + delta
                && new_s.end as int == old_s.end as int + delta)
    } by {
        if i < fixed.len() {
            let old_s = child_span(node_b, layout, i);
            assert(old_s.end <= fixed_bytes <= p <= old_c.start);
            if consumes {
                assert(base + fixed_bytes as int <= runs[run_idx].offset as int);
            }
        } else {
            let vi = i - fixed.len();
            assert(0 <= vi < variable.len() <= 65535);
            assert(0 <= v < variable.len() <= 65535);
            let old_s = struct_layout::variable_span(node_b, layout, vi as u16);
            let new_s = struct_layout::variable_span(node_a, layout, vi as u16);
            if vi > 0 {
                directory_order(node_b, fixed_bytes as int, variable.len() - 1, 0, vi - 1);
                directory_order(node_a, fixed_bytes as int, variable.len() - 1, 0, vi - 1);
                assert(le_word(node_a, fixed_bytes as int + 4 * (vi - 1))
                    == le_word(node_b, fixed_bytes as int + 4 * (vi - 1))
                        + if vi - 1 < v { 0int } else { delta });
            }
            if vi + 1 < variable.len() {
                directory_order(node_b, fixed_bytes as int, variable.len() - 1, 0, vi);
                directory_order(node_a, fixed_bytes as int, variable.len() - 1, 0, vi);
                assert(le_word(node_a, fixed_bytes as int + 4 * vi)
                    == le_word(node_b, fixed_bytes as int + 4 * vi)
                        + if vi < v { 0int } else { delta });
            }
            if vi > 0 && vi + 1 < variable.len() {
                directory_order(node_b, fixed_bytes as int, variable.len() - 1, vi - 1, vi);
            }
            if vi < v {
                if vi < v - 1 {
                    directory_order(node_b, fixed_bytes as int, variable.len() - 1, vi, v - 1);
                }
                assert(old_s.end <= old_c.start && new_s == old_s);
                if consumes {
                    assert(dir_run_end(runs[run_idx]) <= base + p <= base + old_s.start as int);
                }
            } else {
                assert(v < vi);
                if v < vi - 1 {
                    directory_order(node_b, fixed_bytes as int, variable.len() - 1, v, vi - 1);
                }
                assert(old_c.end <= old_s.start);
                assert(new_s.start as int == old_s.start as int + delta);
                assert(new_s.end as int == old_s.end as int + delta);
            }
        }
    }
    lemma_var_container_siblings_same(
        before, after, base, len, old_used, new_used,
        edit_start, edit_end, delta, runs, run_idx, layout, selected, semantic,
    );
}

/// Variable-field branch of [`lemma_ancestor_step_struct`].
#[verifier::spinoff_prover]
proof fn lemma_ancestor_step_struct_var(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        match layout.head() { LayoutHead::Struct { fixed, .. } => path[0] >= fixed.len(), _ => false },
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    hide(le_word);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let selected = path[0];
    let old_c = child_span(node_b, layout, selected);
    let child_base = base + old_c.start as int;
    let consumes = ancestor_node_consumes_run(node_b, layout, selected);
    let (fixed_bytes, fixed, variable) = match layout.head() {
        LayoutHead::Struct { fixed_bytes, fixed, variable } => (fixed_bytes, fixed, variable),
        _ => { assert(false); return; },
    };
    let p = struct_layout::payload_start(layout);
    let v = selected - fixed.len();
    if v > 0 {
        directory_order(node_b, fixed_bytes as int, variable.len() - 1, 0, v - 1);
        assert(0 <= le_word(node_b, fixed_bytes as int + 4 * (v - 1)) <= len - p);
    }
    assert(p <= old_c.start);
    assert(base + p <= child_base);
    assert forall|i: int| 0 <= i < variable.len() - 1 implies
        #[trigger] le_word(node_a, fixed_bytes as int + 4 * i)
            == le_word(node_b, fixed_bytes as int + 4 * i) + if i < v { 0int } else { delta }
    by {
        let abs_at = base + fixed_bytes as int + 4 * i;
        word_subrange(before, base, base + len, fixed_bytes as int + 4 * i);
        word_subrange(after, base, base + len + delta, fixed_bytes as int + 4 * i);
        if i < v {
            assert forall|q: int| abs_at <= q < abs_at + 4 implies #[trigger] after[q] == before[q] by {
                if consumes {
                    assert(q < runs[run_idx].offset as int);
                    assert(!in_dir_run(q, runs[run_idx]));
                }
                lemma_prefix_byte_not_in_runs(q, base, child_base, runs, run_idx, consumes);
            }
            lemma_le_word_bytes_eq(after, before, abs_at);
        } else {
            assert(consumes);
            let j = i - v;
            assert(0 <= j < runs[run_idx].count);
            assert(abs_at == runs[run_idx].offset as int + j * runs[run_idx].stride as int);
            assert(le_word(after, abs_at) == le_word(before, abs_at) + delta);
        }
    }
    struct_variable_join(node_b, node_a, layout, v, delta, semantic);
    lemma_ancestor_step_struct_var_siblings(
        before, after, old_used, new_used, base, len, layout, selected,
        edit_start, edit_end, delta, runs, run_idx, semantic,
    );
}

/// Struct ancestor step helper for [`lemma_ancestor_step_framed`].
proof fn lemma_ancestor_step_struct(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::Struct { .. }),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    match layout.head() {
        LayoutHead::Struct { fixed, .. } => {
            if path[0] < fixed.len() {
                lemma_ancestor_step_struct_fixed(
                    before, after, old_used, new_used, base, len, layout, path,
                    edit_start, edit_end, delta, runs, run_idx, budget, semantic,
                );
            } else {
                lemma_ancestor_step_struct_var(
                    before, after, old_used, new_used, base, len, layout, path,
                    edit_start, edit_end, delta, runs, run_idx, budget, semantic,
                );
            }
        },
        _ => {},
    }
}

/// Fixed-element branch of [`lemma_ancestor_step_list`].
#[verifier::spinoff_prover]
proof fn lemma_ancestor_step_list_fixed(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::List { .. }),
        list_layout::element_width(layout).is_some(),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    hide(le_word);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let selected = path[0];
    let old_c = child_span(node_b, layout, selected);
    let child_base = base + old_c.start as int;
    lemma_le_word_bounds(node_b, 0);
    let count = le_word(node_b, 0);
    let w = list_layout::element_width(layout).unwrap() as int;
    assert(0 <= selected < count && selected <= u32::MAX);
    assert(0 <= selected * w && 4 + selected * w <= 4 + (selected + 1) * w && 4 + (selected + 1) * w <= len)
        by(nonlinear_arith)
        requires 0 <= selected < count, w >= 0, len == 4 + count * w;
    assert(4 <= old_c.start && delta == 0 && !ancestor_node_consumes_run(node_b, layout, selected));
    word_subrange(before, base, base + len, 0);
    word_subrange(after, base, base + len + delta, 0);
    assert forall|q: int| base <= q < base + 4 implies #[trigger] after[q] == before[q] by {
        lemma_prefix_byte_not_in_runs(q, base, child_base, runs, run_idx, false);
    }
    lemma_le_word_bytes_eq(after, before, base);
    assert(le_word(node_a, 0) == count);
    assert(list_layout::list_shape(node_a, layout));
    assert forall|i: int| #![trigger child_span(node_b, layout, i)]
        0 <= i < count && (i < selected || selected < i) implies {
        let old_s = child_span(node_b, layout, i);
        let new_s = child_span(node_a, layout, i);
        &&& old_s.start <= old_s.end <= len
        &&& new_s.start <= new_s.end <= len + delta
        &&& (old_s.end <= old_c.start && new_s == old_s)
            || (old_c.end <= old_s.start && new_s.start as int == old_s.start as int + delta
                && new_s.end as int == old_s.end as int + delta)
    } by {
        assert(0 <= i * w && 4 + i * w <= 4 + (i + 1) * w && 4 + (i + 1) * w <= len) by(nonlinear_arith)
            requires 0 <= i < count, w >= 0, len == 4 + count * w;
        if i < selected {
            assert((i + 1) * w <= selected * w) by(nonlinear_arith)
                requires 0 <= i < selected, w >= 0;
        } else {
            assert((selected + 1) * w <= i * w) by(nonlinear_arith)
                requires 0 <= selected < i, w >= 0;
        }
    }
    lemma_var_container_siblings_same(
        before, after, base, len, old_used, new_used,
        edit_start, edit_end, delta, runs, run_idx, layout, selected, semantic,
    );
}

/// Sibling-preservation helper for [`lemma_ancestor_step_list_var`].
#[verifier::spinoff_prover]
proof fn lemma_ancestor_step_list_var_siblings(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    selected: int,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    semantic: bool,
)
    requires
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::List { .. }),
        list_layout::element_width(layout).is_none(),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        local_valid(before.subrange(base, base + len), layout, semantic),
        local_valid(after.subrange(base, base + len + delta), layout, semantic),
        ({
            let node_b = before.subrange(base, base + len);
            let node_a = after.subrange(base, base + len + delta);
            let count = le_word(node_b, 0);
            let old_c = child_span(node_b, layout, selected);
            let child_base = base + old_c.start as int;
            let consumes = ancestor_node_consumes_run(node_b, layout, selected);
            let next_run_idx = if consumes { run_idx + 1 } else { run_idx };
            &&& 0 <= selected < count
            &&& le_word(node_a, 0) == count
            &&& 0 <= run_idx <= runs.len()
            &&& old_c.start <= old_c.end <= len
            &&& child_base <= edit_start <= edit_end <= base + old_c.end as int
            &&& (consumes ==> run_idx < runs.len()
                    && ancestor_node_run_matches(node_b, base, layout, selected, runs[run_idx])
                    && dir_run_end(runs[run_idx]) <= base + list_layout::payload_start(node_b, layout)
                    && dir_run_end(runs[run_idx]) <= child_base)
            &&& forall|r: int| 0 <= r < run_idx && (#[trigger] runs[r]).count > 0
                    ==> dir_run_end(runs[r]) <= base
            &&& forall|r: int| next_run_idx <= r < runs.len() && (#[trigger] runs[r]).count > 0
                    ==> child_base <= runs[r].offset as int
            &&& forall|i: int| 0 <= i < count - 1 ==>
                    #[trigger] le_word(node_a, 4 + 4 * i)
                        == le_word(node_b, 4 + 4 * i) + if i < selected { 0int } else { delta }
        }),
    ensures
        siblings_same(
            before.subrange(base, base + len),
            after.subrange(base, base + len + delta),
            layout,
            selected,
        ),
{
    hide(le_word);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    lemma_le_word_bounds(node_b, 0);
    let count = le_word(node_b, 0);
    let p = list_layout::payload_start(node_b, layout);
    let old_c = child_span(node_b, layout, selected);
    let consumes = ancestor_node_consumes_run(node_b, layout, selected);
    if selected > 0 {
        directory_order(node_b, 4, count - 1, 0, selected - 1);
    }
    if selected + 1 < count {
        directory_order(node_b, 4, count - 1, 0, selected);
    }
    assert forall|i: int| #![trigger child_span(node_b, layout, i)]
        0 <= i < count && (i < selected || selected < i) implies {
        let old_s = child_span(node_b, layout, i);
        let new_s = child_span(node_a, layout, i);
        &&& old_s.start <= old_s.end <= len
        &&& new_s.start <= new_s.end <= len + delta
        &&& (old_s.end <= old_c.start && new_s == old_s
                && (consumes ==> forall|q: int| base + old_s.start as int <= q < base + old_s.end as int
                    ==> !#[trigger] in_dir_run(q, runs[run_idx])))
            || (old_c.end <= old_s.start
                && new_s.start as int == old_s.start as int + delta
                && new_s.end as int == old_s.end as int + delta)
    } by {
        let old_s = list_layout::element_span(node_b, layout, i as u32);
        let new_s = list_layout::element_span(node_a, layout, i as u32);
        if i > 0 {
            directory_order(node_b, 4, count - 1, 0, i - 1);
        }
        if i + 1 < count {
            directory_order(node_b, 4, count - 1, 0, i);
        }
        if i > 0 && i + 1 < count {
            directory_order(node_b, 4, count - 1, i - 1, i);
        }
        if i < selected {
            if i < selected - 1 {
                directory_order(node_b, 4, count - 1, i, selected - 1);
            }
            assert(old_s.end <= old_c.start && new_s == old_s);
            if consumes {
                assert(dir_run_end(runs[run_idx]) <= base + p <= base + old_s.start as int);
            }
        } else {
            if selected < i - 1 {
                directory_order(node_b, 4, count - 1, selected, i - 1);
            }
            assert(old_c.end <= old_s.start);
            assert(new_s.start as int == old_s.start as int + delta);
            assert(new_s.end as int == old_s.end as int + delta);
        }
    }
    lemma_var_container_siblings_same(
        before, after, base, len, old_used, new_used,
        edit_start, edit_end, delta, runs, run_idx, layout, selected, semantic,
    );
}

/// Variable-element branch of [`lemma_ancestor_step_list`].
#[verifier::spinoff_prover]
proof fn lemma_ancestor_step_list_var(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::List { .. }),
        list_layout::element_width(layout).is_none(),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    hide(le_word);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let selected = path[0];
    let old_c = child_span(node_b, layout, selected);
    let child_base = base + old_c.start as int;
    let consumes = ancestor_node_consumes_run(node_b, layout, selected);
    lemma_le_word_bounds(node_b, 0);
    let count = le_word(node_b, 0);
    let p = list_layout::payload_start(node_b, layout);
    assert(0 <= selected < count && selected <= u32::MAX);
    if selected > 0 {
        directory_order(node_b, 4, count - 1, 0, selected - 1);
        assert(0 <= le_word(node_b, 4 + 4 * (selected - 1)) <= len - p);
    }
    assert(4 <= p <= old_c.start <= old_c.end as int + delta <= len + delta);
    word_subrange(before, base, base + len, 0);
    word_subrange(after, base, base + len + delta, 0);
    assert forall|q: int| base <= q < base + 4 implies #[trigger] after[q] == before[q] by {
        if consumes {
            assert(q < runs[run_idx].offset as int);
        }
        lemma_prefix_byte_not_in_runs(q, base, child_base, runs, run_idx, consumes);
    }
    lemma_le_word_bytes_eq(after, before, base);
    assert(le_word(node_a, 0) == count);
    assert forall|i: int| 0 <= i < count - 1 implies
        #[trigger] le_word(node_a, 4 + 4 * i)
            == le_word(node_b, 4 + 4 * i) + if i < selected { 0int } else { delta }
    by {
        let abs_at = base + 4 + 4 * i;
        word_subrange(before, base, base + len, 4 + 4 * i);
        word_subrange(after, base, base + len + delta, 4 + 4 * i);
        if i < selected {
            assert forall|q: int| abs_at <= q < abs_at + 4 implies #[trigger] after[q] == before[q] by {
                if consumes {
                    assert(q < runs[run_idx].offset as int);
                }
                lemma_prefix_byte_not_in_runs(q, base, child_base, runs, run_idx, consumes);
            }
            lemma_le_word_bytes_eq(after, before, abs_at);
        } else {
            assert(consumes);
            let j = i - selected;
            assert(abs_at == runs[run_idx].offset as int + j * runs[run_idx].stride as int);
        }
    }
    var_list_ancestor_join(node_b, node_a, layout, selected, delta, semantic);
    lemma_ancestor_step_list_var_siblings(
        before, after, old_used, new_used, base, len, layout, selected,
        edit_start, edit_end, delta, runs, run_idx, semantic,
    );
}

/// List ancestor step helper for [`lemma_ancestor_step_framed`].
proof fn lemma_ancestor_step_list(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::List { .. }),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    if list_layout::element_width(layout).is_some() {
        lemma_ancestor_step_list_fixed(
            before, after, old_used, new_used, base, len, layout, path,
            edit_start, edit_end, delta, runs, run_idx, budget, semantic,
        );
    } else {
        lemma_ancestor_step_list_var(
            before, after, old_used, new_used, base, len, layout, path,
            edit_start, edit_end, delta, runs, run_idx, budget, semantic,
        );
    }
}

/// Fixed-value branch of [`lemma_ancestor_step_map`].
#[verifier::spinoff_prover]
proof fn lemma_ancestor_step_map_fixed(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_some(),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    hide(le_word);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let selected = path[0];
    let old_c = child_span(node_b, layout, selected);
    let child_base = base + old_c.start as int;
    lemma_le_word_bounds(node_b, 0);
    let count = le_word(node_b, 0);
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    reveal_with_fuel(descriptor_valid, 2);
    assert(0 <= selected < count && selected <= u32::MAX);
    assert(kw >= 1 && kw <= stride && stride >= 1);
    assert(0 <= selected * stride
        && 4 + selected * stride + kw <= 4 + selected * stride + stride
        && 4 + selected * stride + stride == 4 + (selected + 1) * stride
        && 4 + (selected + 1) * stride <= len) by(nonlinear_arith)
        requires 0 <= selected < count, kw >= 1, kw <= stride, len == 4 + count * stride;
    assert(old_c.start as int == 4 + selected * stride + kw);
    assert(old_c.end as int == 4 + (selected + 1) * stride);
    assert(4 <= old_c.start && delta == 0 && !ancestor_node_consumes_run(node_b, layout, selected));
    word_subrange(before, base, base + len, 0);
    word_subrange(after, base, base + len + delta, 0);
    assert forall|q: int| base <= q < base + 4 implies #[trigger] after[q] == before[q] by {
        lemma_prefix_byte_not_in_runs(q, base, child_base, runs, run_idx, false);
    }
    lemma_le_word_bytes_eq(after, before, base);
    assert(le_word(node_a, 0) == count);
    assert(map_layout::map_shape(node_a, layout));
    assert forall|i: int| 0 <= i < count implies
        #[trigger] encoded_key(node_a, layout, i) == encoded_key(node_b, layout, i)
    by {
        let ks = key_span(layout, i);
        assert(0 <= i * stride && 4 + (i + 1) * stride <= len) by(nonlinear_arith)
            requires 0 <= i < count, stride >= 1, len == 4 + count * stride;
        assert(4 + i * stride + kw <= 4 + (i + 1) * stride) by(nonlinear_arith)
            requires kw <= stride;
        assert(ks.start as int == 4 + i * stride && ks.end as int == 4 + i * stride + kw);
        assert(node_a.subrange(ks.start as int, ks.end as int)
            =~= node_b.subrange(ks.start as int, ks.end as int)) by {
            assert forall|k: int| 0 <= k < kw implies
                #[trigger] node_a.subrange(ks.start as int, ks.end as int)[k]
                    == node_b.subrange(ks.start as int, ks.end as int)[k]
            by {
                let p = base + ks.start as int + k;
                if i <= selected {
                    assert(0 <= i * stride <= selected * stride) by(nonlinear_arith)
                        requires 0 <= i <= selected, stride >= 1;
                    assert(old_c.start == 4 + selected * stride + kw);
                    assert(ks.end <= old_c.start);
                    lemma_prefix_byte_not_in_runs(p, base, child_base, runs, run_idx, false);
                } else {
                    assert((selected + 1) * stride <= i * stride) by(nonlinear_arith)
                        requires 0 <= selected < i, stride >= 1;
                    assert(old_c.end == 4 + (selected + 1) * stride);
                    assert(old_c.end <= ks.start);
                    let rel = p - edit_end;
                    assert(after.subrange(edit_end, new_used)[rel] == before.subrange(edit_end, old_used)[rel]);
                }
            }
        }
    }
    if semantic {
        assert(keys_canonical(node_a, layout, count)) by {
            assert forall|i: int| 0 <= i < count implies !bool_keys(layout)
                || (#[trigger] encoded_key(node_a, layout, i))[0] <= 1
            by {
                assert(encoded_key(node_a, layout, i) == encoded_key(node_b, layout, i));
            }
        }
        assert(keys_ordered(node_a, layout, count)) by {
            assert forall|i: int, j: int| 0 <= i < j < count implies
                lex_less(#[trigger] encoded_key(node_a, layout, i), #[trigger] encoded_key(node_a, layout, j))
            by {
                assert(encoded_key(node_a, layout, i) == encoded_key(node_b, layout, i));
                assert(encoded_key(node_a, layout, j) == encoded_key(node_b, layout, j));
            }
        }
    }
    assert(local_valid(node_a, layout, semantic));
    assert forall|i: int| #![trigger child_span(node_b, layout, i)]
        0 <= i < count && (i < selected || selected < i) implies {
        let old_s = child_span(node_b, layout, i);
        let new_s = child_span(node_a, layout, i);
        &&& old_s.start <= old_s.end <= len
        &&& new_s.start <= new_s.end <= len + delta
        &&& (old_s.end <= old_c.start && new_s == old_s)
            || (old_c.end <= old_s.start && new_s.start as int == old_s.start as int + delta
                && new_s.end as int == old_s.end as int + delta)
    } by {
        assert(0 <= i * stride
            && 4 + i * stride + kw <= 4 + i * stride + stride
            && 4 + i * stride + stride == 4 + (i + 1) * stride
            && 4 + (i + 1) * stride <= len) by(nonlinear_arith)
            requires 0 <= i < count, kw >= 1, kw <= stride, len == 4 + count * stride;
        if i < selected {
            assert((i + 1) * stride <= selected * stride) by(nonlinear_arith)
                requires 0 <= i < selected, stride > 0;
        } else {
            assert((selected + 1) * stride <= i * stride) by(nonlinear_arith)
                requires 0 <= selected < i, stride > 0;
        }
    }
    lemma_var_container_siblings_same(
        before, after, base, len, old_used, new_used,
        edit_start, edit_end, delta, runs, run_idx, layout, selected, semantic,
    );
}

/// Sibling-preservation helper for [`lemma_ancestor_step_map_var`].
#[verifier::spinoff_prover]
proof fn lemma_ancestor_step_map_var_siblings(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    selected: int,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    semantic: bool,
)
    requires
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_none(),
        map_layout::key_width(layout) >= 1,
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        local_valid(before.subrange(base, base + len), layout, semantic),
        local_valid(after.subrange(base, base + len + delta), layout, semantic),
        ({
            let node_b = before.subrange(base, base + len);
            let node_a = after.subrange(base, base + len + delta);
            let count = le_word(node_b, 0);
            let kw = map_layout::key_width(layout) as int;
            let stride = map_layout::entry_stride(layout);
            let old_c = child_span(node_b, layout, selected);
            let child_base = base + old_c.start as int;
            &&& 0 <= selected < count
            &&& le_word(node_a, 0) == count
            &&& 0 <= run_idx < runs.len()
            &&& old_c.start <= old_c.end <= len
            &&& child_base <= edit_start <= edit_end <= base + old_c.end as int
            &&& ancestor_node_run_matches(node_b, base, layout, selected, runs[run_idx])
            &&& dir_run_end(runs[run_idx]) == base + map_layout::payload_start(node_b, layout)
            &&& dir_run_end(runs[run_idx]) <= child_base
            &&& forall|r: int| 0 <= r < run_idx && (#[trigger] runs[r]).count > 0
                    ==> dir_run_end(runs[r]) <= base
            &&& forall|r: int| run_idx + 1 <= r < runs.len() && (#[trigger] runs[r]).count > 0
                    ==> child_base <= runs[r].offset as int
            &&& forall|i: int| 0 <= i < count ==>
                    #[trigger] le_word(node_a, 4 + i * stride + kw)
                        == le_word(node_b, 4 + i * stride + kw) + if i < selected { 0int } else { delta }
        }),
    ensures
        siblings_same(
            before.subrange(base, base + len),
            after.subrange(base, base + len + delta),
            layout,
            selected,
        ),
{
    hide(le_word);
    hide(ancestor_splice_effect);
    hide(dir_run_end);
    hide(keys_ordered);
    hide(keys_canonical);
    hide(map_layout::map_shape);
    assert(old_used <= before.len() && new_used <= after.len()) by {
        reveal(ancestor_splice_effect);
    }
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    lemma_le_word_bounds(node_b, 0);
    let count = le_word(node_b, 0);
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let p = map_layout::payload_start(node_b, layout);
    assert(map_layout::payload_start(node_a, layout) == p);
    let old_c = child_span(node_b, layout, selected);
    assert(map_layout::map_shape(node_b, layout) && map_layout::map_shape(node_a, layout));
    assert forall|k: int| 0 < k < count implies
        #[trigger] le_word(node_b, (4 + kw) + (k - 1) * stride)
            <= le_word(node_b, (4 + kw) + k * stride)
    by {
        reveal(map_layout::map_shape);
        assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
        assert((4 + kw) + k * stride == 4 + k * stride + kw);
    }
    assert(0 <= le_word(node_b, (4 + kw) + 0 * stride)) by {
        reveal(map_layout::map_shape);
        assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
    }
    if selected > 0 {
        strided_directory_order(node_b, 4 + kw, stride, count, 0, selected - 1);
        assert((4 + kw) + (selected - 1) * stride == 4 + (selected - 1) * stride + kw);
    }
    strided_directory_order(node_b, 4 + kw, stride, count, 0, selected);
    assert((4 + kw) + selected * stride == 4 + selected * stride + kw);
    lemma_var_map_span_exact(node_b, layout, selected);
    assert forall|i: int| #![trigger child_span(node_b, layout, i)]
        0 <= i < count && (i < selected || selected < i) implies {
        let old_s = child_span(node_b, layout, i);
        let new_s = child_span(node_a, layout, i);
        &&& old_s.start <= old_s.end <= len
        &&& new_s.start <= new_s.end <= len + delta
        &&& (old_s.end <= old_c.start && new_s == old_s
                && (forall|q: int| base + old_s.start as int <= q < base + old_s.end as int
                    ==> !#[trigger] in_dir_run(q, runs[run_idx])))
            || (old_c.end <= old_s.start
                && new_s.start as int == old_s.start as int + delta
                && new_s.end as int == old_s.end as int + delta)
    } by {
        lemma_var_map_span_exact(node_b, layout, i);
        lemma_var_map_span_exact(node_a, layout, i);
        let old_s = map_layout::value_span(node_b, layout, i as u32);
        let new_s = map_layout::value_span(node_a, layout, i as u32);
        if i > 0 {
            strided_directory_order(node_b, 4 + kw, stride, count, 0, i - 1);
            assert((4 + kw) + (i - 1) * stride == 4 + (i - 1) * stride + kw);
        }
        strided_directory_order(node_b, 4 + kw, stride, count, 0, i);
        assert((4 + kw) + i * stride == 4 + i * stride + kw);
        if i < selected {
            if i < selected - 1 {
                strided_directory_order(node_b, 4 + kw, stride, count, i, selected - 1);
                assert((4 + kw) + (selected - 1) * stride == 4 + (selected - 1) * stride + kw);
            }
            assert(old_s.start <= old_s.end <= old_c.start <= len);
            assert(new_s == old_s);
            assert(dir_run_end(runs[run_idx]) == base + p <= base + old_s.start as int);
            assert forall|q: int| base + old_s.start as int <= q < base + old_s.end as int
                implies !#[trigger] in_dir_run(q, runs[run_idx])
            by {
                assert(dir_run_end(runs[run_idx]) <= q);
            };
        } else {
            if selected < i - 1 {
                strided_directory_order(node_b, 4 + kw, stride, count, selected, i - 1);
                assert((4 + kw) + (i - 1) * stride == 4 + (i - 1) * stride + kw);
            }
            assert(old_c.end <= old_s.start <= old_s.end <= len);
            assert(new_s.start as int == old_s.start as int + delta);
            assert(new_s.end as int == old_s.end as int + delta);
            assert(new_s.start <= new_s.end <= len + delta);
        }
    }
    lemma_var_container_siblings_same(
        before, after, base, len, old_used, new_used,
        edit_start, edit_end, delta, runs, run_idx, layout, selected, semantic,
    );
}

/// Variable-value branch of [`lemma_ancestor_step_map`].
#[verifier::spinoff_prover]
proof fn lemma_ancestor_step_map_var(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_none(),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    hide(le_word);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let selected = path[0];
    let old_c = child_span(node_b, layout, selected);
    let child_base = base + old_c.start as int;
    lemma_le_word_bounds(node_b, 0);
    let count = le_word(node_b, 0);
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let p = map_layout::payload_start(node_b, layout);
    reveal_with_fuel(descriptor_valid, 2);
    assert(0 <= selected < count && selected <= u32::MAX);
    assert(kw >= 1 && stride == kw + 4 && ancestor_node_consumes_run(node_b, layout, selected));
    assert(count * stride >= 0) by(nonlinear_arith) requires 0 <= count, stride >= 5;
    assert forall|k: int| 0 < k < count implies
        #[trigger] le_word(node_b, (4 + kw) + (k - 1) * stride)
            <= le_word(node_b, (4 + kw) + k * stride)
    by {
        assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
        assert((4 + kw) + k * stride == 4 + k * stride + kw);
    }
    assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
    assert(0 <= le_word(node_b, (4 + kw) + 0 * stride));
    if selected > 0 {
        strided_directory_order(node_b, 4 + kw, stride, count, 0, selected - 1);
        assert((4 + kw) + (selected - 1) * stride == 4 + (selected - 1) * stride + kw);
        assert(0 <= le_word(node_b, 4 + (selected - 1) * stride + kw) <= len - p);
    }
    assert(4 <= p <= old_c.start <= old_c.end as int + delta <= len + delta);
    word_subrange(before, base, base + len, 0);
    word_subrange(after, base, base + len + delta, 0);
    assert forall|q: int| base <= q < base + 4 implies #[trigger] after[q] == before[q] by {
        assert(q < runs[run_idx].offset as int);
        lemma_prefix_byte_not_in_runs(q, base, child_base, runs, run_idx, true);
    }
    lemma_le_word_bytes_eq(after, before, base);
    assert(le_word(node_a, 0) == count);
    assert(runs[run_idx].offset as int + (runs[run_idx].count as int - 1) * stride + 4
        == base + p) by(nonlinear_arith)
        requires
            runs[run_idx].offset as int == base + 4 + selected * stride + kw,
            runs[run_idx].count as int == count - selected,
            runs[run_idx].stride as int == stride,
            stride == kw + 4,
            kw >= 1,
            p == 4 + count * stride,
            0 <= selected < count;
    assert(dir_run_end(runs[run_idx]) == base + p);
    assert forall|i: int| 0 <= i < count implies
        #[trigger] encoded_key(node_a, layout, i) == encoded_key(node_b, layout, i)
    by {
        let ks = key_span(layout, i);
        assert(0 <= i * stride && 4 + (i + 1) * stride <= p) by(nonlinear_arith)
            requires 0 <= i < count, stride > 0, p == 4 + count * stride;
        assert(4 + i * stride + kw <= 4 + (i + 1) * stride) by(nonlinear_arith)
            requires kw < stride;
        assert(ks.start as int == 4 + i * stride && ks.end as int == 4 + i * stride + kw);
        assert(node_a.subrange(ks.start as int, ks.end as int)
            =~= node_b.subrange(ks.start as int, ks.end as int)) by {
            assert forall|k: int| 0 <= k < kw implies
                #[trigger] node_a.subrange(ks.start as int, ks.end as int)[k]
                    == node_b.subrange(ks.start as int, ks.end as int)[k]
            by {
                let q = base + ks.start as int + k;
                lemma_map_key_not_in_dir_run(base, kw, count, selected, i, q, runs[run_idx]);
                lemma_prefix_byte_not_in_runs(q, base, child_base, runs, run_idx, true);
            }
        }
    }
    assert forall|i: int| 0 <= i < count implies
        #[trigger] le_word(node_a, 4 + i * stride + kw)
            == le_word(node_b, 4 + i * stride + kw) + if i < selected { 0int } else { delta }
    by {
        let rel_at = 4 + i * stride + kw;
        let abs_at = base + rel_at;
        assert(rel_at + 4 <= p) by(nonlinear_arith)
            requires 0 <= i < count, stride == kw + 4, kw >= 1,
                rel_at == 4 + i * stride + kw, p == 4 + count * stride;
        word_subrange(before, base, base + len, rel_at);
        word_subrange(after, base, base + len + delta, rel_at);
        if i < selected {
            assert(abs_at + 4 <= runs[run_idx].offset as int) by(nonlinear_arith)
                requires 0 <= i < selected, stride == kw + 4, kw >= 1,
                    abs_at == base + 4 + i * stride + kw,
                    runs[run_idx].offset as int == base + 4 + selected * stride + kw;
            assert forall|q: int| abs_at <= q < abs_at + 4 implies #[trigger] after[q] == before[q] by {
                assert(!in_dir_run(q, runs[run_idx]));
                lemma_prefix_byte_not_in_runs(q, base, child_base, runs, run_idx, true);
            }
            lemma_le_word_bytes_eq(after, before, abs_at);
        } else {
            let j = i - selected;
            assert(abs_at == runs[run_idx].offset as int + j * stride) by(nonlinear_arith)
                requires j == i - selected,
                    abs_at == base + 4 + i * stride + kw,
                    runs[run_idx].offset as int == base + 4 + selected * stride + kw;
        }
    }
    var_map_ancestor_join(node_b, node_a, layout, selected, delta, semantic);
    lemma_ancestor_step_map_var_siblings(
        before, after, old_used, new_used, base, len, layout, selected,
        edit_start, edit_end, delta, runs, run_idx, semantic,
    );
}

/// Map ancestor step helper for [`lemma_ancestor_step_framed`].
proof fn lemma_ancestor_step_map(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        matches!(layout.head(), LayoutHead::Map { .. }),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    if map_layout::value_width(layout).is_some() {
        lemma_ancestor_step_map_fixed(
            before, after, old_used, new_used, base, len, layout, path,
            edit_start, edit_end, delta, runs, run_idx, budget, semantic,
        );
    } else {
        lemma_ancestor_step_map_var(
            before, after, old_used, new_used, base, len, layout, path,
            edit_start, edit_end, delta, runs, run_idx, budget, semantic,
        );
    }
}

/// One ancestor step: derives `local_valid(after_node)`, `child_count`, `active_child_layout`,
/// `child_span` shift, and `siblings_same` directly from `ancestor_splice_effect` + `valid_ancestor_runs`.
proof fn lemma_ancestor_step_framed(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        path.len() > 0,
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures ({
        let node_b = before.subrange(base, base + len);
        let node_a = after.subrange(base, base + len + delta);
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        &&& local_valid(node_a, layout, semantic)
        &&& child_count(node_b, layout) == child_count(node_a, layout)
        &&& 0 <= selected < child_count(node_b, layout)
        &&& old_c.start <= old_c.end <= len
        &&& new_c.start == old_c.start
        &&& new_c.end as int == old_c.end as int + delta
        &&& new_c.start <= new_c.end <= len + delta
        &&& active_child_layout(node_b, layout, selected) == active_child_layout(node_a, layout, selected)
        &&& (layout.head() is Enum ==> node_b[0] == node_a[0])
        &&& siblings_same(node_b, node_a, layout, selected)
    }),
{
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    let selected = path[0];
    let old_c = child_span(node_b, layout, selected);
    let child_base = base + old_c.start as int;
    match layout.head() {
        LayoutHead::Struct { .. } => {
            lemma_ancestor_step_struct(
                before, after, old_used, new_used, base, len, layout, path,
                edit_start, edit_end, delta, runs, run_idx, budget, semantic,
            );
        },
        LayoutHead::Option { .. } => {
            assert(selected == 0 && old_c == (Span { start: 1, end: len as u32 }));
            lemma_prefix_byte_not_in_runs(base, base, child_base, runs, run_idx, false);
            assert(after[base] == before[base]);
            assert(node_a[0] == 1);
            assert(local_valid(node_a, layout, semantic));
            assert(siblings_same(node_b, node_a, layout, 0));
        },
        LayoutHead::FixedOption { .. } => {
            assert(selected == 0 && delta == 0);
            lemma_prefix_byte_not_in_runs(base, base, child_base, runs, run_idx, false);
            assert(after[base] == before[base]);
            assert(node_a[0] == 1);
            fixed_option_preservation(node_b, node_a, layout, semantic);
            assert(siblings_same(node_b, node_a, layout, 0));
        },
        LayoutHead::Enum { .. } => {
            reveal(enum_child_span);
            enum_partition_metadata(node_b, layout, MAX_DEPTH as nat);
            assert(selected == 0 && old_c.start == 1);
            lemma_prefix_byte_not_in_runs(base, base, child_base, runs, run_idx, false);
            assert(after[base] == before[base]);
            assert(node_a[0] == node_b[0]);
            if width_spec(layout).is_some() {
                assert(delta == 0);
                assert(node_a.subrange(old_c.end as int, node_a.len() as int)
                    =~= node_b.subrange(old_c.end as int, node_b.len() as int)) by {
                    assert forall|k: int| 0 <= k < len - old_c.end implies
                        #[trigger] node_a.subrange(old_c.end as int, node_a.len() as int)[k]
                            == node_b.subrange(old_c.end as int, node_b.len() as int)[k]
                    by {
                        let abs_p = base + old_c.end as int + k;
                        let rel = abs_p - edit_end;
                        assert(after.subrange(edit_end, new_used)[rel] == before.subrange(edit_end, old_used)[rel]);
                    }
                }
            }
            enum_payload_preservation(node_b, node_a, layout, delta, semantic);
            assert(siblings_same(node_b, node_a, layout, 0));
        },
        LayoutHead::List { .. } => {
            lemma_ancestor_step_list(
                before, after, old_used, new_used, base, len, layout, path,
                edit_start, edit_end, delta, runs, run_idx, budget, semantic,
            );
        },
        LayoutHead::Map { .. } => {
            lemma_ancestor_step_map(
                before, after, old_used, new_used, base, len, layout, path,
                edit_start, edit_end, delta, runs, run_idx, budget, semantic,
            );
        },
        _ => { assert(false); },
    }
}

/// Inductively builds `framed_path` and `edited_path_valid` along an arbitrary-depth `path`
/// from `ancestor_splice_effect` + `valid_ancestor_runs`, then applies `nested_schema_join`.
proof fn lemma_ancestor_chain_framed_and_valid(
    before: Seq<u8>,
    after: Seq<u8>,
    old_used: int,
    new_used: int,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        old_used <= u32::MAX,
        new_used <= u32::MAX,
        0 <= base <= base + len <= old_used,
        len + delta >= 0,
        base + len + delta <= new_used,
        budget > path.len(),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        ancestor_splice_effect(before, after, old_used, new_used, edit_start, edit_end, delta, runs),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
        schema_valid(
            after.subrange(edit_start, edit_end + delta),
            path_leaf_layout(before, base, len, layout, path),
            (budget - path.len()) as nat,
            semantic,
        ),
    ensures
        framed_path(before.subrange(base, base + len), after.subrange(base, base + len + delta), layout, path, semantic),
        edited_path_valid(after.subrange(base, base + len + delta), layout, path, budget, semantic),
        schema_valid(after.subrange(base, base + len + delta), layout, budget, semantic),
    decreases path.len(),
{
    hide(le_word);
    reveal_with_fuel(framed_path, 2);
    reveal_with_fuel(edited_path_valid, 2);
    let node_b = before.subrange(base, base + len);
    let node_a = after.subrange(base, base + len + delta);
    if path.len() == 0 {
        assert(node_a =~= after.subrange(edit_start, edit_end + delta));
    } else {
        lemma_ancestor_step_framed(
            before, after, old_used, new_used, base, len, layout, path,
            edit_start, edit_end, delta, runs, run_idx, budget, semantic,
        );
        let selected = path[0];
        let old_c = child_span(node_b, layout, selected);
        let new_c = child_span(node_a, layout, selected);
        let child_base = base + old_c.start as int;
        let child_len = old_c.end as int - old_c.start as int;
        let child_lay = active_child_layout(node_b, layout, selected);
        let consumes = ancestor_node_consumes_run(node_b, layout, selected);
        let next_run_idx = if consumes { run_idx + 1 } else { run_idx };
        child_from_children(node_b, layout, 0, selected, (budget - 1) as nat, semantic);
        assert(node_b.subrange(old_c.start as int, old_c.end as int)
            =~= before.subrange(child_base, child_base + child_len));
        assert(node_a.subrange(new_c.start as int, new_c.end as int)
            =~= after.subrange(child_base, child_base + child_len + delta));
        lemma_ancestor_chain_framed_and_valid(
            before, after, old_used, new_used, child_base, child_len, child_lay,
            path.subrange(1, path.len() as int), edit_start, edit_end, delta,
            runs, next_run_idx, (budget - 1) as nat, semantic,
        );
        if layout.head() is Option {
            option_parent(node_a, layout, budget, semantic);
        } else {
            nested_schema_join(node_b, node_a, layout, path, budget, semantic);
        }
    }
}

/// Top-level end-to-end validity preservation for [`crate::splice::splice_region`] (unbounded depth):
///
/// Directly consumes [`splice_region_post`] (the exact postcondition proven for `splice_region`),
/// handling:
/// 1. Subtree replacement (`count_patch == None`) at any depth along `path`
/// 2. Fixed-stride `List<Fixed>` insert/remove/replace (`count_patch == Some(...)`) at any depth
/// 3. Fixed-value `Map<K, Fixed>` insert/remove/replace (`count_patch == Some(...)`) at any depth
#[verifier::spinoff_prover]
pub(crate) proof fn lemma_splice_region_preserves_valid(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    root_layout: Layout,
    path: Seq<int>,
    node_start: int,
    node_end: int,
    target: Span,
    replacement: Seq<u8>,
    count_patch: Option<CountPatch>,
    runs: Seq<DirRun>,
    budget: nat,
    semantic: bool,
    // Optional fixed-list / fixed-map edit witnesses (used when `count_patch.is_some()`):
    source: Seq<int>,
    inserted: Option<int>,
    input_val: Seq<u8>,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        budget > path.len(),
        schema_valid(before.subrange(0, old_var_used), root_layout, budget, semantic),
        splice_region_post(before, after, old_var_used, new_var_used, target, replacement, count_patch, runs),
        ({
            let delta = replacement.len() - (target.end as int - target.start as int);
            let leaf_layout = path_leaf_layout(before, 0, old_var_used, root_layout, path);
            let leaf_budget = (budget - path.len()) as nat;
            &&& valid_ancestor_runs(before, 0, old_var_used, root_layout, path, node_start, node_end, delta, runs, 0)
            &&& match count_patch {
                    None => {
                        &&& node_start == target.start as int
                        &&& node_end == target.end as int
                        &&& schema_valid(replacement, leaf_layout, leaf_budget, semantic)
                    },
                    Some(cp) => {
                        let node_b = before.subrange(node_start, node_end);
                        let node_a = after.subrange(node_start, node_end + delta);
                        &&& cp.offset as int == node_start
                        &&& node_start + 4 <= target.start as int <= target.end as int <= node_end
                        &&& forall|r: int| 0 <= r < runs.len() && (#[trigger] runs[r]).count > 0
                                ==> dir_run_end(runs[r]) <= node_start
                        &&& match leaf_layout.head() {
                                LayoutHead::List { element } => {
                                    &&& width_spec(element).is_some()
                                    &&& node_a.len() == 4 + cp.new_count as int * width_spec(element).unwrap()
                                    &&& source.len() == cp.new_count as int
                                    &&& (inserted.is_some() ==> 0 <= inserted.unwrap() < source.len()
                                            && schema_valid(input_val, child_layout(leaf_layout, 0),
                                                (leaf_budget - 1) as nat, semantic))
                                    &&& forall|i: int| #![trigger child_span(node_a, leaf_layout, i)]
                                            0 <= i < source.len() ==> {
                                                let new = child_span(node_a, leaf_layout, i);
                                                &&& new.start <= new.end <= node_a.len()
                                                &&& if inserted == Some(i) {
                                                    node_a.subrange(new.start as int, new.end as int) == input_val
                                                } else {
                                                    let old = child_span(node_b, leaf_layout, source[i]);
                                                    &&& 0 <= source[i] < child_count(node_b, leaf_layout)
                                                    &&& old.start <= old.end <= node_b.len()
                                                    &&& node_a.subrange(new.start as int, new.end as int)
                                                        == node_b.subrange(old.start as int, old.end as int)
                                                }
                                            }
                                },
                                LayoutHead::Map { value, .. } => {
                                    &&& width_spec(value).is_some()
                                    &&& node_a.len() == 4 + cp.new_count as int * map_layout::entry_stride(leaf_layout)
                                    &&& source.len() == cp.new_count as int
                                    &&& forall|i: int| #![trigger source[i]] #![trigger encoded_key(node_a, leaf_layout, i)]
                                            0 <= i < source.len() && inserted != Some(i) ==>
                                                0 <= source[i] < child_count(node_b, leaf_layout)
                                                && encoded_key(node_a, leaf_layout, i)
                                                    == encoded_key(node_b, leaf_layout, source[i])
                                    &&& forall|i: int, j: int| #![trigger source[i], source[j]]
                                            0 <= i < j < source.len() && inserted != Some(i) && inserted != Some(j)
                                            ==> source[i] < source[j]
                                    &&& (inserted.is_some() ==> ({
                                            let ins = inserted.unwrap();
                                            &&& 0 <= ins < source.len()
                                            &&& schema_valid(input_val, child_layout(leaf_layout, 0),
                                                    (leaf_budget - 1) as nat, semantic)
                                            &&& (semantic ==> (!bool_keys(leaf_layout)
                                                    || encoded_key(node_a, leaf_layout, ins)[0] <= 1))
                                            &&& (semantic && ins > 0 ==>
                                                    lex_less(encoded_key(node_a, leaf_layout, ins - 1),
                                                        encoded_key(node_a, leaf_layout, ins)))
                                            &&& (semantic && ins + 1 < source.len() ==>
                                                    lex_less(encoded_key(node_a, leaf_layout, ins),
                                                        encoded_key(node_a, leaf_layout, ins + 1)))
                                        }))
                                    &&& forall|i: int| #![trigger child_span(node_a, leaf_layout, i)]
                                            0 <= i < source.len() ==> {
                                                let new = child_span(node_a, leaf_layout, i);
                                                &&& new.start <= new.end <= node_a.len()
                                                &&& if inserted == Some(i) {
                                                    node_a.subrange(new.start as int, new.end as int) == input_val
                                                } else {
                                                    let old = child_span(node_b, leaf_layout, source[i]);
                                                    &&& old.start <= old.end <= node_b.len()
                                                    &&& node_a.subrange(new.start as int, new.end as int)
                                                        == node_b.subrange(old.start as int, old.end as int)
                                                }
                                            }
                                },
                                _ => false,
                            }
                    },
                }
        }),
    ensures
        schema_valid(after.subrange(0, new_var_used), root_layout, budget, semantic),
{
    hide(le_word);
    hide(le_u16);
    let delta = replacement.len() - (target.end as int - target.start as int);
    let leaf_layout = path_leaf_layout(before, 0, old_var_used, root_layout, path);
    let leaf_budget = (budget - path.len()) as nat;
    let node_b = before.subrange(node_start, node_end);
    let node_a = after.subrange(node_start, node_end + delta);

    // Derive `ancestor_splice_effect` outside `[node_start, node_end)` directly from `splice_region_post`.
    assert(ancestor_splice_effect(
        before, after, old_var_used, new_var_used, node_start, node_end, delta, runs,
    )) by {
        assert(after.subrange(node_end + delta, new_var_used)
            =~= before.subrange(node_end, old_var_used)) by {
            assert forall|i: int| 0 <= i < old_var_used - node_end implies
                #[trigger] after.subrange(node_end + delta, new_var_used)[i]
                    == before.subrange(node_end, old_var_used)[i]
            by {
                let rel = (node_end - target.end as int) + i;
                assert(0 <= rel < old_var_used - target.end as int);
                assert(target.start as int + replacement.len() + rel == node_end + delta + i);
                assert(after.subrange(target.start as int + replacement.len(), new_var_used)[rel]
                    == before.subrange(target.end as int, old_var_used)[rel]);
            }
        }
        assert forall|p: int| 0 <= p < node_start && !in_runs(p, runs)
            implies #[trigger] after[p] == before[p]
        by {
            assert(!in_count_patch(p, count_patch));
        }
        assert(dir_runs_non_overlapping(runs, node_start)) by {
            assert forall|r: int| 0 <= r < runs.len() implies dir_run_within(#[trigger] runs[r], node_start) by {
                if runs[r].count > 0 {
                    assert(dir_run_end(runs[r]) <= node_start);
                }
            }
        }
    }

    // Establish `schema_valid(node_a, leaf_layout, leaf_budget, semantic)`.
    match count_patch {
        None => {
            assert(node_a =~= replacement);
        },
        Some(cp) => {
            lemma_path_leaf_valid(before, 0, old_var_used, root_layout, path, node_start, node_end, delta, runs, 0, budget, semantic);
            word_subrange(after, node_start, node_end + delta, 0);
            assert(le_word(node_a, 0) == cp.new_count as int);
            match leaf_layout.head() {
                LayoutHead::List { .. } => {
                    assert forall|i: int| 0 <= i < source.len() implies ({
                        let new = #[trigger] child_span(node_a, leaf_layout, i);
                        &&& new.start <= new.end <= node_a.len()
                        &&& if inserted == Some(i) {
                            node_a.subrange(new.start as int, new.end as int) == input_val
                        } else {
                            let old = child_span(node_b, leaf_layout, source[i]);
                            &&& 0 <= source[i] < child_count(node_b, leaf_layout)
                            &&& old.start <= old.end <= node_b.len()
                            &&& node_a.subrange(new.start as int, new.end as int)
                                == node_b.subrange(old.start as int, old.end as int)
                        }
                    }) by {};
                    fixed_list_parent(node_b, node_a, leaf_layout, source, inserted, input_val, leaf_budget, semantic);
                },
                LayoutHead::Map { .. } => {
                    fixed_map_splice_preservation(node_b, node_a, leaf_layout, source, inserted, input_val, leaf_budget, semantic);
                },
                _ => { assert(false); },
            }
        },
    }

    // Lift leaf validity through the unbounded ancestor chain to root validity!
    lemma_ancestor_chain_framed_and_valid(
        before, after, old_var_used, new_var_used, 0, old_var_used, root_layout, path,
        node_start, node_end, delta, runs, 0, budget, semantic,
    );
}

/// Extracts `schema_valid` of the target leaf node from the root's `schema_valid` along `path`.
#[verifier::spinoff_prover]
proof fn lemma_path_leaf_valid(
    before: Seq<u8>,
    base: int,
    len: int,
    layout: Layout,
    path: Seq<int>,
    edit_start: int,
    edit_end: int,
    delta: int,
    runs: Seq<DirRun>,
    run_idx: int,
    budget: nat,
    semantic: bool,
)
    requires
        budget > path.len(),
        schema_valid(before.subrange(base, base + len), layout, budget, semantic),
        valid_ancestor_runs(before, base, len, layout, path, edit_start, edit_end, delta, runs, run_idx),
    ensures
        schema_valid(
            before.subrange(edit_start, edit_end),
            path_leaf_layout(before, base, len, layout, path),
            (budget - path.len()) as nat,
            semantic,
        ),
    decreases path.len(),
{
    if path.len() > 0 {
        let node = before.subrange(base, base + len);
        let selected = path[0];
        let cspan = child_span(node, layout, selected);
        let child_base = base + cspan.start as int;
        let child_len = cspan.end as int - cspan.start as int;
        let consumes = ancestor_node_consumes_run(node, layout, selected);
        let next_run_idx = if consumes { run_idx + 1 } else { run_idx };
        child_from_children(node, layout, 0, selected, (budget - 1) as nat, semantic);
        assert(node.subrange(cspan.start as int, cspan.end as int)
            =~= before.subrange(child_base, child_base + child_len));
        lemma_path_leaf_valid(
            before, child_base, child_len, active_child_layout(node, layout, selected),
            path.subrange(1, path.len() as int), edit_start, edit_end, delta,
            runs, next_run_idx, (budget - 1) as nat, semantic,
        );
    }
}

/// Exact `splice_indexed` plan for inserting (`is_insert == true`) or removing (`is_insert == false`)
/// entry `op_idx` of a variable-value `Map<K, Var>` at `[node_start, node_end)`.
pub(crate) open spec fn var_map_indexed_plan(
    before: Seq<u8>,
    node_start: int,
    node_end: int,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    self_dir_run: Option<DirRun>,
    leaf_budget: nat,
    semantic: bool,
) -> bool {
    let node_b = before.subrange(node_start, node_end);
    let old_count = le_word(node_b, 0);
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let old_p = map_layout::payload_start(node_b, layout);
    &&& matches!(layout.head(), LayoutHead::Map { .. })
    &&& map_layout::value_width(layout).is_none()
    &&& kw >= 1 && stride == kw + 4
    &&& count_patch.is_some()
    &&& count_patch.unwrap().offset as int == node_start
    &&& if is_insert {
            let val_start_rel = if op_idx == 0 {
                0int
            } else {
                le_word(node_b, 4 + (op_idx - 1) * stride + kw)
            };
            &&& 0 <= op_idx <= old_count
            &&& count_patch.unwrap().new_count as int == old_count + 1
            &&& dir_target.start as int == node_start + 4 + op_idx * stride
            &&& dir_target.end == dir_target.start
            &&& dir_repl.len() == stride
            &&& le_word(dir_repl, kw) == val_start_rel + val_repl.len()
            &&& val_target.start as int == node_start + old_p + val_start_rel
            &&& val_target.end == val_target.start
            &&& schema_valid(val_repl, child_layout(layout, 0), (leaf_budget - 1) as nat, semantic)
            &&& (semantic ==> (!bool_keys(layout) || dir_repl[0] <= 1))
            &&& (semantic && op_idx > 0 ==>
                    lex_less(encoded_key(node_b, layout, op_idx - 1), dir_repl.subrange(0, kw)))
            &&& (semantic && op_idx < old_count ==>
                    lex_less(dir_repl.subrange(0, kw), encoded_key(node_b, layout, op_idx)))
            &&& if op_idx < old_count {
                    &&& self_dir_run.is_some()
                    &&& !self_dir_run.unwrap().is_u16
                    &&& self_dir_run.unwrap().offset as int == dir_target.end as int + kw
                    &&& self_dir_run.unwrap().count as int == old_count - op_idx
                    &&& self_dir_run.unwrap().stride as int == stride
                } else {
                    self_dir_run.is_none()
                }
        } else {
            let old_span = map_layout::value_span(node_b, layout, op_idx as u32);
            &&& 0 <= op_idx < old_count
            &&& count_patch.unwrap().new_count as int == old_count - 1
            &&& dir_target.start as int == node_start + 4 + op_idx * stride
            &&& dir_target.end as int == node_start + 4 + (op_idx + 1) * stride
            &&& dir_repl.len() == 0
            &&& val_target.start as int == node_start + old_span.start as int
            &&& val_target.end as int == node_start + old_span.end as int
            &&& val_repl.len() == 0
            &&& if op_idx + 1 < old_count {
                    &&& self_dir_run.is_some()
                    &&& !self_dir_run.unwrap().is_u16
                    &&& self_dir_run.unwrap().offset as int == dir_target.end as int + kw
                    &&& self_dir_run.unwrap().count as int == old_count - 1 - op_idx
                    &&& self_dir_run.unwrap().stride as int == stride
                } else {
                    self_dir_run.is_none()
                }
        }
}

/// Step 1 of [`lemma_var_map_indexed_from_post`]: proves every key and stored end in `node_a`
/// directly from [`splice_indexed_post`] using [`lemma_splice_indexed_self_run_preserves_middle_keys`].
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_keys_and_ends(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    node_start: int,
    node_end: int,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
    leaf_budget: nat,
    semantic: bool,
    source: Seq<int>,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        0 <= node_start <= node_end <= old_var_used,
        forall|r: int| 0 <= r < ancestor_runs.len() && (#[trigger] ancestor_runs[r]).count > 0
            ==> dir_run_end(ancestor_runs[r]) <= node_start,
        schema_valid(before.subrange(node_start, node_end), layout, leaf_budget, semantic),
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, self_dir_run,
        ),
        var_map_indexed_plan(
            before, node_start, node_end, layout, op_idx, is_insert,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, self_dir_run, leaf_budget, semantic,
        ),
        source.len() == count_patch.unwrap().new_count as int,
        forall|i: int| 0 <= i < source.len() ==> source[i] == if is_insert {
            if i < op_idx { i } else { i - 1 }
        } else {
            if i < op_idx { i } else { i + 1 }
        },
        ({
            let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
            let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
            let total_delta = dir_delta + val_delta;
            let node_a = after.subrange(node_start, node_end + total_delta);
            &&& node_start + 4 <= node_end + total_delta <= new_var_used
            &&& 4 <= node_a.len() <= u32::MAX
            &&& le_word(node_a, 0) == count_patch.unwrap().new_count as int
            &&& map_layout::payload_start(node_a, layout) <= node_a.len()
        }),
    ensures ({
        let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
        let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
        let total_delta = dir_delta + val_delta;
        let node_b = before.subrange(node_start, node_end);
        let node_a = after.subrange(node_start, node_end + total_delta);
        let old_count = le_word(node_b, 0);
        let new_count = count_patch.unwrap().new_count as int;
        let kw = map_layout::key_width(layout) as int;
        let stride = map_layout::entry_stride(layout);
        let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };
        forall|i: int| 0 <= i < new_count ==> {
            let rel_end = 4 + i * stride + kw;
            &&& (inserted != Some(i) ==>
                    0 <= source[i] < old_count
                    && #[trigger] encoded_key(node_a, layout, i) == encoded_key(node_b, layout, source[i])
                    && le_word(node_a, rel_end) == le_word(node_b, 4 + source[i] * stride + kw)
                        + if i < op_idx { 0int } else { val_delta })
            &&& (inserted == Some(i) ==>
                    encoded_key(node_a, layout, i) == dir_repl.subrange(0, kw)
                    && le_word(node_a, rel_end) == le_word(dir_repl, kw))
        }
    }),
{
    hide(le_word);
    hide(map_layout::map_shape);
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    let node_b = before.subrange(node_start, node_end);
    let node_a = after.subrange(node_start, node_end + total_delta);
    let old_count = le_word(node_b, 0);
    let new_count = count_patch.unwrap().new_count as int;
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let new_p = map_layout::payload_start(node_a, layout);
    let dir_repl_end = dir_target.start as int + dir_repl.len();
    let first_shifted = if is_insert { op_idx } else { op_idx + 1 };
    let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };

    assert(node_end + total_delta <= new_var_used <= after.len());
    assert(map_layout::payload_start(node_b, layout) <= node_b.len()) by {
        reveal(map_layout::map_shape);
    };
    assert forall|i: int| 0 <= i < new_count implies {
        let rel_end = 4 + i * stride + kw;
        &&& (inserted != Some(i) ==>
                0 <= source[i] < old_count
                && #[trigger] encoded_key(node_a, layout, i) == encoded_key(node_b, layout, source[i])
                && le_word(node_a, rel_end) == le_word(node_b, 4 + source[i] * stride + kw)
                    + if i < op_idx { 0int } else { val_delta })
        &&& (inserted == Some(i) ==>
                encoded_key(node_a, layout, i) == dir_repl.subrange(0, kw)
                && le_word(node_a, rel_end) == le_word(dir_repl, kw))
    } by {
        let rel_key = 4 + i * stride;
        let rel_end = rel_key + kw;
        assert(rel_end + 4 <= new_p) by(nonlinear_arith)
            requires 0 <= i < new_count, stride == kw + 4, kw >= 1, new_p == 4 + new_count * stride,
                rel_end == 4 + i * stride + kw;
        word_subrange(after, node_start, node_end + total_delta, rel_end);
        if i < op_idx {
            assert(rel_end + 4 <= map_layout::payload_start(node_b, layout)) by(nonlinear_arith)
                requires 0 <= i < op_idx, op_idx <= old_count, stride == kw + 4, kw >= 1,
                    rel_end == 4 + i * stride + kw,
                    map_layout::payload_start(node_b, layout) == 4 + old_count * stride;
            assert(node_start + rel_end + 4 <= dir_target.start as int) by(nonlinear_arith)
                requires 0 <= i < op_idx, stride == kw + 4, kw >= 1,
                    rel_end == 4 + i * stride + kw,
                    dir_target.start as int == node_start + 4 + op_idx * stride;
            assert forall|q: int| node_start + rel_key <= q < node_start + rel_end + 4
                implies #[trigger] after[q] == before[q]
            by {
                assert(!in_count_patch(q, count_patch));
                assert forall|r: int| 0 <= r < ancestor_runs.len()
                    implies !#[trigger] in_dir_run(q, ancestor_runs[r])
                by {
                    if ancestor_runs[r].count > 0 {
                        assert(dir_run_end(ancestor_runs[r]) <= node_start <= q);
                    }
                }
                assert(!in_runs(q, ancestor_runs));
            }
            assert(encoded_key(node_a, layout, i) =~= encoded_key(node_b, layout, i));
            word_subrange(before, node_start, node_end, rel_end);
            lemma_le_word_bytes_eq(after, before, node_start + rel_end);
            assert(le_word(node_a, rel_end) == le_word(node_b, rel_end));
        } else if is_insert && i == op_idx {
            assert(node_start + rel_key == dir_target.start as int);
            assert(encoded_key(node_a, layout, i) =~= dir_repl.subrange(0, kw));
            word_subrange(after, dir_target.start as int, dir_repl_end, kw);
            assert(le_word(node_a, rel_end) == le_word(dir_repl, kw));
        } else {
            let old_i = source[i];
            assert(first_shifted <= old_i < old_count);
            assert(self_dir_run.is_some());
            let sr = self_dir_run.unwrap();
            assert(node_start + 4 + old_count * stride <= val_target.start as int) by {
                reveal(map_layout::map_shape);
                if op_idx > 0 {
                    assert forall|k: int| 0 < k < old_count implies
                        #[trigger] le_word(node_b, (4 + kw) + (k - 1) * stride)
                            <= le_word(node_b, (4 + kw) + k * stride)
                    by {
                        assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
                        assert((4 + kw) + k * stride == 4 + k * stride + kw);
                    }
                    assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
                    assert(0 <= le_word(node_b, (4 + kw) + 0 * stride));
                    strided_directory_order(node_b, 4 + kw, stride, old_count, 0, op_idx - 1);
                    assert((4 + kw) + (op_idx - 1) * stride == 4 + (op_idx - 1) * stride + kw);
                    assert(0 <= le_word(node_b, 4 + (op_idx - 1) * stride + kw) <= node_b.len() - map_layout::payload_start(node_b, layout));
                }
            }
            lemma_splice_indexed_self_run_preserves_middle_keys(
                before, after, old_var_used, new_var_used, node_start, kw, old_count,
                first_shifted, dir_target, dir_repl, val_target, val_repl,
                count_patch, ancestor_runs, sr, old_i,
            );
            assert(i - (if is_insert { op_idx + 1 } else { op_idx }) == old_i - first_shifted);
            assert(node_start + rel_key == dir_repl_end + (old_i - first_shifted) * stride)
                by(nonlinear_arith)
                requires
                    rel_key == 4 + i * stride,
                    dir_repl_end == dir_target.start as int + if is_insert { stride } else { 0int },
                    dir_target.start as int == node_start + 4 + op_idx * stride,
                    old_i - first_shifted == i - if is_insert { op_idx + 1 } else { op_idx };
            let old_rel_key = 4 + old_i * stride;
            assert(old_rel_key + kw + 4 <= map_layout::payload_start(node_b, layout)) by(nonlinear_arith)
                requires 0 <= old_i < old_count, stride == kw + 4, kw >= 1,
                    old_rel_key == 4 + old_i * stride,
                    map_layout::payload_start(node_b, layout) == 4 + old_count * stride;
            assert(encoded_key(node_a, layout, i) =~= after.subrange(node_start + rel_key, node_start + rel_key + kw));
            assert(encoded_key(node_b, layout, old_i) =~= before.subrange(node_start + old_rel_key, node_start + old_rel_key + kw));
            assert(encoded_key(node_a, layout, i) =~= encoded_key(node_b, layout, old_i));
            word_subrange(before, node_start, node_end, 4 + old_i * stride + kw);
            assert(le_word(node_a, rel_end) == le_word(node_b, 4 + old_i * stride + kw) + val_delta);
        }
    }
}

/// Per-entry monotonicity helper for [`lemma_var_map_indexed_shape`].
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_shape_at(
    node_b: Seq<u8>,
    node_a: Seq<u8>,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    val_delta: int,
    ins_end: int,
    source: Seq<int>,
    i: int,
)
    requires
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_none(),
        map_layout::map_shape(node_b, layout),
        4 <= node_a.len() <= u32::MAX,
        map_layout::key_width(layout) >= 1,
        ({
            let old_count = le_word(node_b, 0);
            let new_count = le_word(node_a, 0);
            let kw = map_layout::key_width(layout) as int;
            let stride = map_layout::entry_stride(layout);
            let old_p = map_layout::payload_start(node_b, layout);
            let new_p = map_layout::payload_start(node_a, layout);
            let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };
            &&& new_count > 0
            &&& 0 <= i < new_count
            &&& new_count == if is_insert { old_count + 1 } else { old_count - 1 }
            &&& new_p <= node_a.len()
            &&& node_a.len() - new_p == (node_b.len() - old_p) + val_delta
            &&& source.len() == new_count
            &&& forall|k: int| 0 <= k < new_count ==> source[k] == if is_insert {
                    if k < op_idx { k } else { k - 1 }
                } else {
                    if k < op_idx { k } else { k + 1 }
                }
            &&& if is_insert {
                    let val_start_rel = if op_idx == 0 {
                        0int
                    } else {
                        le_word(node_b, 4 + (op_idx - 1) * stride + kw)
                    };
                    0 <= op_idx <= old_count && val_delta >= 0 && ins_end == val_start_rel + val_delta
                } else {
                    let old_span = map_layout::value_span(node_b, layout, op_idx as u32);
                    0 <= op_idx < old_count && val_delta == -(old_span.end as int - old_span.start as int)
                }
            &&& forall|k: int| #![trigger le_word(node_a, 4 + k * stride + kw)]
                    0 <= k < new_count ==> {
                    &&& (inserted != Some(k) ==>
                            le_word(node_a, 4 + k * stride + kw)
                                == le_word(node_b, 4 + source[k] * stride + kw)
                                    + if k < op_idx { 0int } else { val_delta })
                    &&& (inserted == Some(k) ==> le_word(node_a, 4 + k * stride + kw) == ins_end)
                }
        }),
    ensures ({
        let kw = map_layout::key_width(layout) as int;
        let stride = map_layout::entry_stride(layout);
        let new_p = map_layout::payload_start(node_a, layout);
        let end = le_word(node_a, 4 + i * stride + kw);
        &&& end <= node_a.len() - new_p
        &&& if i == 0 { 0 <= end }
            else { le_word(node_a, 4 + (i - 1) * stride + kw) <= end }
    }),
{
    hide(le_word);
    lemma_le_word_bounds(node_b, 0);
    lemma_le_word_bounds(node_a, 0);
    let old_count = le_word(node_b, 0);
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let old_p = map_layout::payload_start(node_b, layout);
    let end = le_word(node_a, 4 + i * stride + kw);
    assert forall|k: int| 0 < k < old_count implies
        #[trigger] le_word(node_b, (4 + kw) + (k - 1) * stride)
            <= le_word(node_b, (4 + kw) + k * stride)
    by {
        assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
        assert((4 + kw) + k * stride == 4 + k * stride + kw);
    }
    assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
    if i < op_idx {
        assert(end == le_word(node_b, 4 + i * stride + kw));
        if !is_insert {
            assert(0 <= le_word(node_b, (4 + kw) + 0 * stride));
            strided_directory_order(node_b, 4 + kw, stride, old_count, 0, op_idx - 1);
            strided_directory_order(node_b, 4 + kw, stride, old_count, 0, op_idx);
            assert((4 + kw) + (op_idx - 1) * stride == 4 + (op_idx - 1) * stride + kw);
            assert((4 + kw) + op_idx * stride == 4 + op_idx * stride + kw);
            if i < op_idx - 1 {
                strided_directory_order(node_b, 4 + kw, stride, old_count, i, op_idx - 1);
                assert((4 + kw) + i * stride == 4 + i * stride + kw);
            }
            let old_span = map_layout::value_span(node_b, layout, op_idx as u32);
            assert(0 <= old_p + le_word(node_b, 4 + (op_idx - 1) * stride + kw) <= node_b.len() <= u32::MAX);
            assert(0 <= old_p + le_word(node_b, 4 + op_idx * stride + kw) <= node_b.len() <= u32::MAX);
            assert(end <= old_span.start - old_p);
            assert(old_span.end <= node_b.len());
        }
    } else if is_insert && i == op_idx {
        let val_start_rel = if op_idx == 0 {
            0int
        } else {
            assert(0 <= le_word(node_b, (4 + kw) + 0 * stride));
            strided_directory_order(node_b, 4 + kw, stride, old_count, 0, op_idx - 1);
            assert((4 + kw) + (op_idx - 1) * stride == 4 + (op_idx - 1) * stride + kw);
            le_word(node_b, 4 + (op_idx - 1) * stride + kw)
        };
        assert(end == val_start_rel + val_delta);
        assert(val_start_rel <= node_b.len() - old_p);
    } else {
        let old_i = source[i];
        assert(end == le_word(node_b, 4 + old_i * stride + kw) + val_delta);
        if i > 0 {
            if is_insert && i - 1 == op_idx {
                let val_start_rel = if op_idx == 0 {
                    0int
                } else {
                    le_word(node_b, 4 + (op_idx - 1) * stride + kw)
                };
                assert(old_i == op_idx);
                assert(val_start_rel <= le_word(node_b, 4 + op_idx * stride + kw));
            } else if !is_insert && i == op_idx {
                assert(old_i == op_idx + 1);
                assert(0 <= le_word(node_b, (4 + kw) + 0 * stride));
                strided_directory_order(node_b, 4 + kw, stride, old_count, 0, op_idx - 1);
                strided_directory_order(node_b, 4 + kw, stride, old_count, 0, op_idx);
                assert((4 + kw) + (op_idx - 1) * stride == 4 + (op_idx - 1) * stride + kw);
                assert((4 + kw) + op_idx * stride == 4 + op_idx * stride + kw);
                let old_span = map_layout::value_span(node_b, layout, op_idx as u32);
                assert(0 <= old_p + le_word(node_b, 4 + (op_idx - 1) * stride + kw) <= node_b.len() <= u32::MAX);
                assert(0 <= old_p + le_word(node_b, 4 + op_idx * stride + kw) <= node_b.len() <= u32::MAX);
                assert(le_word(node_b, 4 + (op_idx - 1) * stride + kw) == old_span.start - old_p);
                assert(le_word(node_b, 4 + op_idx * stride + kw) == old_span.end - old_p);
                assert(le_word(node_b, 4 + (op_idx + 1) * stride + kw)
                    >= le_word(node_b, 4 + op_idx * stride + kw));
            } else {
                assert(source[i - 1] == old_i - 1);
            }
        } else {
            assert(!is_insert && op_idx == 0 && old_i == 1);
            let old_span = map_layout::value_span(node_b, layout, 0);
            assert(0 <= old_p + le_word(node_b, 4 + 0 * stride + kw) <= node_b.len() <= u32::MAX);
            assert(old_span.start == old_p);
            assert(le_word(node_b, 4 + stride + kw) >= le_word(node_b, 4 + kw));
        }
    }
}

/// Step 2 of [`lemma_var_map_indexed_from_post`]: proves `map_shape(node_a, layout)` from the
/// exact directory word shift equations.
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_shape(
    node_b: Seq<u8>,
    node_a: Seq<u8>,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    val_delta: int,
    ins_end: int,
    source: Seq<int>,
)
    requires
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_none(),
        map_layout::map_shape(node_b, layout),
        4 <= node_a.len() <= u32::MAX,
        map_layout::key_width(layout) >= 1,
        ({
            let old_count = le_word(node_b, 0);
            let new_count = le_word(node_a, 0);
            let kw = map_layout::key_width(layout) as int;
            let stride = map_layout::entry_stride(layout);
            let old_p = map_layout::payload_start(node_b, layout);
            let new_p = map_layout::payload_start(node_a, layout);
            let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };
            &&& new_count == if is_insert { old_count + 1 } else { old_count - 1 }
            &&& new_p <= node_a.len()
            &&& node_a.len() - new_p == (node_b.len() - old_p) + val_delta
            &&& source.len() == new_count
            &&& forall|i: int| 0 <= i < new_count ==> source[i] == if is_insert {
                    if i < op_idx { i } else { i - 1 }
                } else {
                    if i < op_idx { i } else { i + 1 }
                }
            &&& if is_insert {
                    let val_start_rel = if op_idx == 0 {
                        0int
                    } else {
                        le_word(node_b, 4 + (op_idx - 1) * stride + kw)
                    };
                    0 <= op_idx <= old_count && val_delta >= 0 && ins_end == val_start_rel + val_delta
                } else {
                    let old_span = map_layout::value_span(node_b, layout, op_idx as u32);
                    0 <= op_idx < old_count && val_delta == -(old_span.end as int - old_span.start as int)
                }
            &&& forall|i: int| #![trigger le_word(node_a, 4 + i * stride + kw)]
                    0 <= i < new_count ==> {
                    &&& (inserted != Some(i) ==>
                            le_word(node_a, 4 + i * stride + kw)
                                == le_word(node_b, 4 + source[i] * stride + kw)
                                    + if i < op_idx { 0int } else { val_delta })
                    &&& (inserted == Some(i) ==> le_word(node_a, 4 + i * stride + kw) == ins_end)
                }
        }),
    ensures
        map_layout::map_shape(node_a, layout),
{
    hide(le_word);
    lemma_le_word_bounds(node_b, 0);
    lemma_le_word_bounds(node_a, 0);
    let old_count = le_word(node_b, 0);
    let new_count = le_word(node_a, 0);
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let old_p = map_layout::payload_start(node_b, layout);
    let new_p = map_layout::payload_start(node_a, layout);
    if new_count == 0 {
        assert(!is_insert && old_count == 1 && op_idx == 0);
        let old_span = map_layout::value_span(node_b, layout, 0);
        assert(old_span.start == old_p && old_span.end == node_b.len());
        assert(node_a.len() == 4);
    } else {
        assert forall|i: int| 0 <= i < new_count implies {
            let end = #[trigger] le_word(node_a, 4 + i * stride + kw);
            &&& end <= node_a.len() - new_p
            &&& if i == 0 { 0 <= end }
                else { le_word(node_a, 4 + (i - 1) * stride + kw) <= end }
        } by {
            lemma_var_map_indexed_shape_at(
                node_b, node_a, layout, op_idx, is_insert, val_delta, ins_end, source, i,
            );
        }
        let last = new_count - 1;
        let last_end = le_word(node_a, 4 + last * stride + kw);
        if is_insert && op_idx == old_count {
            let prev_end = if old_count == 0 {
                0int
            } else {
                le_word(node_b, 4 + (old_count - 1) * stride + kw)
            };
            assert(prev_end == node_b.len() - old_p);
            assert(last_end == prev_end + val_delta);
        } else if !is_insert && op_idx == old_count - 1 {
            assert forall|k: int| 0 < k < old_count implies
                #[trigger] le_word(node_b, (4 + kw) + (k - 1) * stride)
                    <= le_word(node_b, (4 + kw) + k * stride)
            by {
                assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
                assert((4 + kw) + k * stride == 4 + k * stride + kw);
            }
            assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
            assert(0 <= le_word(node_b, (4 + kw) + 0 * stride));
            strided_directory_order(node_b, 4 + kw, stride, old_count, 0, op_idx - 1);
            assert((4 + kw) + (op_idx - 1) * stride == 4 + (op_idx - 1) * stride + kw);
            let old_span = map_layout::value_span(node_b, layout, op_idx as u32);
            assert(0 <= old_p + le_word(node_b, 4 + (op_idx - 1) * stride + kw) <= node_b.len() <= u32::MAX);
            assert(le_word(node_b, 4 + op_idx * stride + kw) == node_b.len() - old_p);
            assert(0 <= old_p + le_word(node_b, 4 + op_idx * stride + kw) <= node_b.len() <= u32::MAX);
            assert(old_span.end == node_b.len());
            assert(last_end == old_span.start - old_p);
        } else {
            assert(source[last] == old_count - 1);
            assert(last_end == le_word(node_b, 4 + (old_count - 1) * stride + kw) + val_delta);
        }
        assert(last_end == node_a.len() - new_p);
    }
}

/// Length and header-word helper for [`lemma_var_map_indexed_from_post`].
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_header(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    node_start: int,
    node_end: int,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
    leaf_budget: nat,
    semantic: bool,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        0 <= node_start <= node_end <= old_var_used,
        map_layout::map_shape(before.subrange(node_start, node_end), layout),
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, self_dir_run,
        ),
        var_map_indexed_plan(
            before, node_start, node_end, layout, op_idx, is_insert,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, self_dir_run, leaf_budget, semantic,
        ),
    ensures ({
        let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
        let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
        let total_delta = dir_delta + val_delta;
        let node_b = before.subrange(node_start, node_end);
        let node_a = after.subrange(node_start, node_end + total_delta);
        let stride = map_layout::entry_stride(layout);
        &&& dir_delta == if is_insert { stride } else { -stride }
        &&& node_start + 4 <= node_end + total_delta <= new_var_used <= after.len()
        &&& node_a.len() <= u32::MAX
        &&& le_word(node_a, 0) == count_patch.unwrap().new_count as int
        &&& map_layout::payload_start(node_a, layout) == map_layout::payload_start(node_b, layout) + dir_delta
        &&& map_layout::payload_start(node_a, layout) <= node_a.len()
        &&& node_a.len() - map_layout::payload_start(node_a, layout)
            == (node_b.len() - map_layout::payload_start(node_b, layout)) + val_delta
    }),
{
    hide(le_word);
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    let node_b = before.subrange(node_start, node_end);
    lemma_le_word_bounds(node_b, 0);
    let old_count = le_word(node_b, 0);
    let new_count = count_patch.unwrap().new_count as int;
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let old_p = map_layout::payload_start(node_b, layout);

    assert(dir_delta == if is_insert { stride } else { -stride }) by {
        if !is_insert {
            assert((op_idx + 1) * stride - op_idx * stride == stride) by(nonlinear_arith);
        }
    }
    assert(node_end + total_delta <= new_var_used <= after.len());
    assert(node_start + old_p + dir_delta <= node_end + total_delta && 4 <= old_p + dir_delta) by {
        if is_insert {
            assert(val_delta >= 0);
            assert(old_p <= node_b.len());
            assert(4 <= old_p);
            assert(stride >= 5);
        } else {
            let old_span = map_layout::value_span(node_b, layout, op_idx as u32);
            assert forall|k: int| 0 < k < old_count implies
                #[trigger] le_word(node_b, (4 + kw) + (k - 1) * stride)
                    <= le_word(node_b, (4 + kw) + k * stride)
            by {
                assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
                assert((4 + kw) + k * stride == 4 + k * stride + kw);
            }
            assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
            assert(0 <= le_word(node_b, (4 + kw) + 0 * stride));
            if op_idx > 0 {
                strided_directory_order(node_b, 4 + kw, stride, old_count, 0, op_idx - 1);
                strided_directory_order(node_b, 4 + kw, stride, old_count, op_idx - 1, op_idx);
                assert((4 + kw) + (op_idx - 1) * stride == 4 + (op_idx - 1) * stride + kw);
                assert((4 + kw) + op_idx * stride == 4 + op_idx * stride + kw);
            } else {
                assert(le_word(node_b, 4 + 0 * stride + kw) >= 0);
            }
            assert(old_p <= old_span.start <= old_span.end <= node_b.len());
            assert(4 + new_count * stride == old_p - stride && new_count * stride >= 0) by(nonlinear_arith)
                requires old_p == 4 + old_count * stride, new_count == old_count - 1, new_count >= 0, stride >= 5;
            assert(val_delta == -(old_span.end as int - old_span.start as int));
            assert((node_b.len() - old_p) + val_delta >= 0);
        }
    }
    let node_a = after.subrange(node_start, node_end + total_delta);
    word_subrange(after, node_start, node_end + total_delta, 0);
    assert(le_word(node_a, 0) == new_count);
    let new_p = map_layout::payload_start(node_a, layout);
    assert(new_p == old_p + dir_delta) by(nonlinear_arith)
        requires
            old_p == 4 + old_count * stride,
            new_p == 4 + new_count * stride,
            new_count == if is_insert { old_count + 1 } else { old_count - 1 },
            dir_delta == if is_insert { stride } else { -stride };
}

/// Derives full `Map<K, Var>` `schema_valid` directly from [`splice_indexed_post`] + [`var_map_indexed_plan`],
/// proving `map_shape`, untouched interleaved keys (via [`lemma_splice_indexed_self_run_preserves_middle_keys`]),
/// exact retained values, and calling [`var_map_dir_preservation`].
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_from_post(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    node_start: int,
    node_end: int,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
    leaf_budget: nat,
    semantic: bool,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        0 <= node_start <= node_end <= old_var_used,
        forall|r: int| 0 <= r < ancestor_runs.len() && (#[trigger] ancestor_runs[r]).count > 0
            ==> dir_run_end(ancestor_runs[r]) <= node_start,
        schema_valid(before.subrange(node_start, node_end), layout, leaf_budget, semantic),
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, self_dir_run,
        ),
        var_map_indexed_plan(
            before, node_start, node_end, layout, op_idx, is_insert,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, self_dir_run, leaf_budget, semantic,
        ),
    ensures ({
        let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
        let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
        let total_delta = dir_delta + val_delta;
        schema_valid(after.subrange(node_start, node_end + total_delta), layout, leaf_budget, semantic)
    }),
{
    hide(le_word);
    hide(splice_indexed_post);
    hide(schema_valid);
    hide(map_layout::map_shape);
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    let node_b = before.subrange(node_start, node_end);
    let new_count = count_patch.unwrap().new_count as int;
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    assert(map_layout::map_shape(node_b, layout)) by {
        reveal(schema_valid);
    }

    // 0. Prove post-splice length bounds, header count, and `payload_start`.
    lemma_var_map_indexed_header(
        before, after, old_var_used, new_var_used, node_start, node_end, layout,
        op_idx, is_insert, dir_target, dir_repl, val_target, val_repl,
        count_patch, ancestor_runs, self_dir_run, leaf_budget, semantic,
    );
    let node_a = after.subrange(node_start, node_end + total_delta);

    let source = Seq::new(new_count as nat, |i: int|
        if is_insert {
            if i < op_idx { i } else { i - 1 }
        } else {
            if i < op_idx { i } else { i + 1 }
        }
    );
    let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };

    // 1. Prove every key & stored end in `node_a`.
    lemma_var_map_indexed_keys_and_ends(
        before, after, old_var_used, new_var_used, node_start, node_end, layout,
        op_idx, is_insert, dir_target, dir_repl, val_target, val_repl,
        count_patch, ancestor_runs, self_dir_run, leaf_budget, semantic, source,
    );
    let ins_end = if is_insert { le_word(dir_repl, kw) } else { 0int };
    assert forall|i: int| #![trigger le_word(node_a, 4 + i * stride + kw)]
        0 <= i < new_count implies {
        &&& (inserted != Some(i) ==>
                0 <= source[i] < le_word(node_b, 0)
                && le_word(node_a, 4 + i * stride + kw)
                    == le_word(node_b, 4 + source[i] * stride + kw)
                        + if i < op_idx { 0int } else { val_delta })
        &&& (inserted == Some(i) ==>
                le_word(node_a, 4 + i * stride + kw) == ins_end)
    } by {
        let _k = encoded_key(node_a, layout, i);
    }

    // 2. Prove `map_shape(node_a, layout)` (monotone stored ends + exact terminal end).
    lemma_var_map_indexed_shape(node_b, node_a, layout, op_idx, is_insert, val_delta, ins_end, source);

    // 3. Prove every value span in `node_a` matches `val_repl` or its retained old value span!
    lemma_var_map_indexed_values(
        before, after, old_var_used, new_var_used, node_start, node_end, layout,
        op_idx, is_insert, dir_target, dir_repl, val_target, val_repl,
        count_patch, ancestor_runs, self_dir_run, leaf_budget, semantic, source,
    );

    // 4. Finish via `var_map_dir_preservation`!
    if is_insert {
        assert(encoded_key(node_a, layout, op_idx) == dir_repl.subrange(0, kw));
        if op_idx > 0 {
            assert(encoded_key(node_a, layout, op_idx - 1) == encoded_key(node_b, layout, op_idx - 1));
        }
        if op_idx + 1 < new_count {
            assert(encoded_key(node_a, layout, op_idx + 1) == encoded_key(node_b, layout, op_idx));
        }
    }
    var_map_dir_preservation(node_b, node_a, layout, source, inserted, val_repl, leaf_budget, semantic);
}

/// Exact non-wrapping bounds and endpoints for one variable-value `Map<K, Var>` entry span.
#[verifier::spinoff_prover]
proof fn lemma_var_map_span_exact(node: Seq<u8>, layout: Layout, i: int)
    requires
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_none(),
        map_layout::map_shape(node, layout),
        0 <= i < le_word(node, 0),
    ensures ({
        let kw = map_layout::key_width(layout) as int;
        let stride = map_layout::entry_stride(layout);
        let p = map_layout::payload_start(node, layout);
        let s = map_layout::value_span(node, layout, i as u32);
        &&& 0 <= i <= u32::MAX
        &&& p <= s.start <= s.end <= node.len()
        &&& s.start as int == p + if i == 0 { 0int } else { le_word(node, 4 + (i - 1) * stride + kw) }
        &&& s.end as int == p + le_word(node, 4 + i * stride + kw)
    }),
{
    hide(le_word);
    lemma_le_word_bounds(node, 0);
    let count = le_word(node, 0);
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    assert forall|k: int| 0 < k < count implies
        #[trigger] le_word(node, (4 + kw) + (k - 1) * stride)
            <= le_word(node, (4 + kw) + k * stride)
    by {
        assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
        assert((4 + kw) + k * stride == 4 + k * stride + kw);
    }
    assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
    assert(0 <= le_word(node, (4 + kw) + 0 * stride));
    if i > 0 {
        strided_directory_order(node, 4 + kw, stride, count, 0, i - 1);
        assert((4 + kw) + (i - 1) * stride == 4 + (i - 1) * stride + kw);
    }
    strided_directory_order(node, 4 + kw, stride, count, 0, i);
    assert((4 + kw) + i * stride == 4 + i * stride + kw);
}

/// Monotonicity of stored ends in a valid variable-value `Map<K, Var>` without keeping `map_shape` open.
#[verifier::spinoff_prover]
proof fn lemma_var_map_end_order(node: Seq<u8>, layout: Layout, i: int, j: int)
    requires
        matches!(layout.head(), LayoutHead::Map { .. }),
        map_layout::value_width(layout).is_none(),
        map_layout::map_shape(node, layout),
        0 <= i <= j < le_word(node, 0),
    ensures ({
        let kw = map_layout::key_width(layout) as int;
        let stride = map_layout::entry_stride(layout);
        0 <= le_word(node, 4 + i * stride + kw) <= le_word(node, 4 + j * stride + kw)
    }),
{
    hide(le_word);
    let count = le_word(node, 0);
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    assert forall|k: int| 0 < k < count implies
        #[trigger] le_word(node, (4 + kw) + (k - 1) * stride)
            <= le_word(node, (4 + kw) + k * stride)
    by {
        assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
        assert((4 + kw) + k * stride == 4 + k * stride + kw);
    }
    assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
    assert(0 <= le_word(node, (4 + kw) + 0 * stride));
    strided_directory_order(node, 4 + kw, stride, count, 0, i);
    strided_directory_order(node, 4 + kw, stride, count, i, j);
    assert((4 + kw) + i * stride == 4 + i * stride + kw);
    assert((4 + kw) + j * stride == 4 + j * stride + kw);
}

/// Per-entry value-span helper for [`lemma_var_map_indexed_values`] (case `i < op_idx`, middle region).
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_value_before(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    node_start: int,
    node_end: int,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
    leaf_budget: nat,
    semantic: bool,
    i: int,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        0 <= node_start <= node_end <= old_var_used,
        map_layout::map_shape(before.subrange(node_start, node_end), layout),
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, self_dir_run,
        ),
        var_map_indexed_plan(
            before, node_start, node_end, layout, op_idx, is_insert,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, self_dir_run, leaf_budget, semantic,
        ),
        ({
            let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
            let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
            let total_delta = dir_delta + val_delta;
            let node_b = before.subrange(node_start, node_end);
            let node_a = after.subrange(node_start, node_end + total_delta);
            let new_count = count_patch.unwrap().new_count as int;
            let kw = map_layout::key_width(layout) as int;
            let stride = map_layout::entry_stride(layout);
            &&& 0 <= i < op_idx && i < new_count
            &&& node_start + 4 <= node_end + total_delta <= new_var_used <= after.len()
            &&& map_layout::map_shape(node_a, layout)
            &&& le_word(node_a, 0) == new_count
            &&& dir_delta == if is_insert { stride } else { -stride }
            &&& map_layout::payload_start(node_a, layout) == map_layout::payload_start(node_b, layout) + dir_delta
            &&& le_word(node_a, 4 + i * stride + kw) == le_word(node_b, 4 + i * stride + kw)
            &&& (i > 0 ==> le_word(node_a, 4 + (i - 1) * stride + kw) == le_word(node_b, 4 + (i - 1) * stride + kw))
        }),
    ensures ({
        let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
        let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
        let total_delta = dir_delta + val_delta;
        let node_b = before.subrange(node_start, node_end);
        let node_a = after.subrange(node_start, node_end + total_delta);
        let new_s = child_span(node_a, layout, i);
        let old_s = child_span(node_b, layout, i);
        &&& new_s.start <= new_s.end <= node_a.len()
        &&& old_s.start <= old_s.end <= node_b.len()
        &&& node_a.subrange(new_s.start as int, new_s.end as int)
            == node_b.subrange(old_s.start as int, old_s.end as int)
    }),
{
    hide(le_word);
    hide(splice_indexed_post);
    hide(var_map_indexed_plan);
    hide(map_layout::map_shape);
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    let node_b = before.subrange(node_start, node_end);
    let node_a = after.subrange(node_start, node_end + total_delta);
    lemma_le_word_bounds(node_b, 0);
    lemma_le_word_bounds(node_a, 0);
    let old_count = le_word(node_b, 0);
    let new_count = count_patch.unwrap().new_count as int;
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let old_p = map_layout::payload_start(node_b, layout);
    let new_p = map_layout::payload_start(node_a, layout);
    let dir_repl_end = dir_target.start as int + dir_repl.len();
    let mid_len = val_target.start as int - dir_target.end as int;
    let val_dst = dir_repl_end + mid_len;
    let first_shifted = if is_insert { op_idx } else { op_idx + 1 };

    assert(matches!(layout.head(), LayoutHead::Map { .. })
        && map_layout::value_width(layout).is_none()
        && kw >= 1 && stride == kw + 4
        && new_count == (if is_insert { old_count + 1 } else { old_count - 1 })
        && 0 <= op_idx <= (if is_insert { old_count } else { old_count - 1 })
        && dir_target.start as int == node_start + 4 + op_idx * stride
        && dir_target.end as int == node_start + 4 + (if is_insert { op_idx } else { op_idx + 1 }) * stride
        && dir_repl.len() == (if is_insert { stride } else { 0int })
        && val_target.start as int == node_start + if is_insert {
            old_p + le_word(node_b, 4 + (op_idx - 1) * stride + kw)
        } else {
            map_layout::value_span(node_b, layout, op_idx as u32).start as int
        }
        && match self_dir_run {
            Some(sr) => sr.count > 0
                && !sr.is_u16
                && sr.offset as int == node_start + 4 + first_shifted * stride + kw
                && sr.count as int == old_count - first_shifted
                && sr.stride as int == stride,
            None => true,
        }) by {
        reveal(var_map_indexed_plan);
    }

    if !is_insert {
        lemma_var_map_span_exact(node_b, layout, op_idx);
    }
    lemma_var_map_span_exact(node_b, layout, i);
    lemma_var_map_span_exact(node_a, layout, i);
    lemma_var_map_end_order(node_b, layout, i, op_idx - 1);
    let old_s = map_layout::value_span(node_b, layout, i as u32);
    let new_s = map_layout::value_span(node_a, layout, i as u32);
    assert(node_start + old_s.end as int <= val_target.start as int);
    assert(new_s.start as int == old_s.start as int + dir_delta);
    assert(new_s.end as int == old_s.end as int + dir_delta);
    assert(dir_repl_end == node_start + 4 + (if is_insert { op_idx + 1 } else { op_idx }) * stride
        && dir_repl_end <= node_start + new_p) by(nonlinear_arith)
        requires
            dir_repl_end == node_start + 4 + op_idx * stride + (if is_insert { stride } else { 0int }),
            new_p == 4 + new_count * stride,
            new_count == if is_insert { old_count + 1 } else { old_count - 1 },
            0 <= op_idx <= if is_insert { old_count } else { old_count - 1 },
            stride >= 5;
    assert(0 <= dir_repl_end <= node_start + new_p <= node_end + total_delta <= new_var_used <= u32::MAX);
    assert(old_var_used <= before.len()
        && forall|p: int| dir_repl_end <= p < val_dst
            && match self_dir_run {
                Some(sr) => !in_dir_run(p, shifted_dir_run(sr, dir_target.end, dir_repl_end as u32)),
                None => true,
            }
            ==> #[trigger] after[p] == before[dir_target.end as int + (p - dir_repl_end)]) by {
        reveal(splice_indexed_post);
        if self_dir_run.is_none() {
            assert forall|p: int| dir_repl_end <= p < val_dst implies
                #[trigger] after[p] == before[dir_target.end as int + (p - dir_repl_end)]
            by {
                let rel = p - dir_repl_end;
                assert(after.subrange(dir_repl_end, val_dst)[rel]
                    == before.subrange(dir_target.end as int, val_target.start as int)[rel]);
            }
        }
    }
    if let Some(sr) = self_dir_run {
        assert(dir_target.end as int == node_start + 4 + first_shifted * stride
            && dir_repl_end + kw + 4 <= node_start + new_p) by(nonlinear_arith)
            requires
                dir_target.end as int == node_start + 4 + (if is_insert { op_idx } else { op_idx + 1 }) * stride,
                first_shifted == if is_insert { op_idx } else { op_idx + 1 },
                dir_repl_end == node_start + 4 + (if is_insert { op_idx + 1 } else { op_idx }) * stride,
                sr.count as int == old_count - first_shifted,
                sr.count > 0,
                stride == kw + 4,
                kw >= 1,
                new_p == 4 + (if is_insert { old_count + 1 } else { old_count - 1 }) * stride;
        let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end as u32);
        assert(shifted.offset as int == dir_repl_end + kw);
        assert(shifted.offset as int + (shifted.count as int - 1) * stride + 4
            == node_start + new_p) by(nonlinear_arith)
            requires
                shifted.offset as int == dir_repl_end + kw,
                shifted.count as int == old_count - first_shifted,
                shifted.count > 0,
                shifted.stride as int == stride,
                stride == kw + 4,
                dir_repl_end == node_start + 4 + (if is_insert { op_idx + 1 } else { op_idx }) * stride,
                first_shifted == if is_insert { op_idx } else { op_idx + 1 },
                new_p == 4 + (if is_insert { old_count + 1 } else { old_count - 1 }) * stride;
        assert(dir_run_end(shifted) == node_start + new_p);
    }
    assert(node_a.subrange(new_s.start as int, new_s.end as int)
        =~= node_b.subrange(old_s.start as int, old_s.end as int)) by {
        assert forall|k: int| 0 <= k < old_s.end - old_s.start implies
            #[trigger] node_a.subrange(new_s.start as int, new_s.end as int)[k]
                == node_b.subrange(old_s.start as int, old_s.end as int)[k]
        by {
            let p = node_start + new_s.start as int + k;
            assert(dir_repl_end <= node_start + new_p <= p < val_dst);
            assert(dir_target.end as int + (p - dir_repl_end) == node_start + old_s.start as int + k);
            if let Some(sr) = self_dir_run {
                let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end as u32);
                assert(!in_dir_run(p, shifted));
            }
            assert(after[p] == before[dir_target.end as int + (p - dir_repl_end)]);
            assert(node_a[new_s.start as int + k] == after[p]);
            assert(node_b[old_s.start as int + k] == before[node_start + old_s.start as int + k]);
        }
    }
}

/// Per-entry value-span helper for [`lemma_var_map_indexed_values`] (inserted entry `i == op_idx`).
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_value_inserted(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    node_start: int,
    node_end: int,
    layout: Layout,
    op_idx: int,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
    leaf_budget: nat,
    semantic: bool,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        0 <= node_start <= node_end <= old_var_used,
        map_layout::map_shape(before.subrange(node_start, node_end), layout),
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, self_dir_run,
        ),
        var_map_indexed_plan(
            before, node_start, node_end, layout, op_idx, true,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, self_dir_run, leaf_budget, semantic,
        ),
        ({
            let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
            let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
            let total_delta = dir_delta + val_delta;
            let node_b = before.subrange(node_start, node_end);
            let node_a = after.subrange(node_start, node_end + total_delta);
            let new_count = count_patch.unwrap().new_count as int;
            let kw = map_layout::key_width(layout) as int;
            let stride = map_layout::entry_stride(layout);
            &&& 0 <= op_idx < new_count
            &&& node_start + 4 <= node_end + total_delta <= new_var_used <= after.len()
            &&& map_layout::map_shape(node_a, layout)
            &&& le_word(node_a, 0) == new_count
            &&& dir_delta == stride
            &&& map_layout::payload_start(node_a, layout) == map_layout::payload_start(node_b, layout) + dir_delta
            &&& le_word(node_a, 4 + op_idx * stride + kw) == le_word(dir_repl, kw)
            &&& (op_idx > 0 ==> le_word(node_a, 4 + (op_idx - 1) * stride + kw)
                    == le_word(node_b, 4 + (op_idx - 1) * stride + kw))
        }),
    ensures ({
        let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
        let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
        let total_delta = dir_delta + val_delta;
        let node_a = after.subrange(node_start, node_end + total_delta);
        let new_s = child_span(node_a, layout, op_idx);
        &&& new_s.start <= new_s.end <= node_a.len()
        &&& node_a.subrange(new_s.start as int, new_s.end as int) == val_repl
    }),
{
    hide(le_word);
    hide(splice_indexed_post);
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    let node_a = after.subrange(node_start, node_end + total_delta);
    lemma_le_word_bounds(node_a, 0);
    let new_count = count_patch.unwrap().new_count as int;
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let new_p = map_layout::payload_start(node_a, layout);
    let dir_repl_end = dir_target.start as int + dir_repl.len();
    let mid_len = val_target.start as int - dir_target.end as int;
    let val_dst = dir_repl_end + mid_len;
    let val_repl_end = val_dst + val_repl.len();
    assert forall|k: int| 0 < k < new_count implies
        #[trigger] le_word(node_a, (4 + kw) + (k - 1) * stride)
            <= le_word(node_a, (4 + kw) + k * stride)
    by {
        assert((4 + kw) + (k - 1) * stride == 4 + (k - 1) * stride + kw);
        assert((4 + kw) + k * stride == 4 + k * stride + kw);
    }
    assert((4 + kw) + 0 * stride == 4 + 0 * stride + kw);
    assert(0 <= le_word(node_a, (4 + kw) + 0 * stride));
    if op_idx > 0 {
        strided_directory_order(node_a, 4 + kw, stride, new_count, 0, op_idx - 1);
        assert((4 + kw) + (op_idx - 1) * stride == 4 + (op_idx - 1) * stride + kw);
    }
    strided_directory_order(node_a, 4 + kw, stride, new_count, 0, op_idx);
    assert((4 + kw) + op_idx * stride == 4 + op_idx * stride + kw);
    let new_s = map_layout::value_span(node_a, layout, op_idx as u32);
    assert(new_p <= new_s.start <= new_s.end <= node_a.len());
    assert(node_start + new_s.start as int == val_dst);
    assert(node_start + new_s.end as int == val_repl_end);
    assert(after.subrange(val_dst, val_repl_end) == val_repl) by {
        reveal(splice_indexed_post);
    }
    assert(node_a.subrange(new_s.start as int, new_s.end as int) =~= val_repl) by {
        assert forall|k: int| 0 <= k < val_repl.len() implies
            #[trigger] node_a.subrange(new_s.start as int, new_s.end as int)[k] == val_repl[k]
        by {
            assert(node_a[new_s.start as int + k] == after[val_dst + k]);
            assert(after.subrange(val_dst, val_repl_end)[k] == val_repl[k]);
        }
    }
}

/// Per-entry value-span helper for [`lemma_var_map_indexed_values`] (tail entry after `op_idx`).
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_value_tail(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    node_start: int,
    node_end: int,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
    leaf_budget: nat,
    semantic: bool,
    source: Seq<int>,
    i: int,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        0 <= node_start <= node_end <= old_var_used,
        map_layout::map_shape(before.subrange(node_start, node_end), layout),
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, self_dir_run,
        ),
        var_map_indexed_plan(
            before, node_start, node_end, layout, op_idx, is_insert,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, self_dir_run, leaf_budget, semantic,
        ),
        ({
            let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
            let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
            let total_delta = dir_delta + val_delta;
            let node_b = before.subrange(node_start, node_end);
            let node_a = after.subrange(node_start, node_end + total_delta);
            let old_count = le_word(node_b, 0);
            let new_count = count_patch.unwrap().new_count as int;
            let kw = map_layout::key_width(layout) as int;
            let stride = map_layout::entry_stride(layout);
            let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };
            &&& (if is_insert { op_idx < i } else { op_idx <= i })
            &&& i < new_count
            &&& node_start + 4 <= node_end + total_delta <= new_var_used <= after.len()
            &&& map_layout::map_shape(node_a, layout)
            &&& le_word(node_a, 0) == new_count
            &&& dir_delta == if is_insert { stride } else { -stride }
            &&& map_layout::payload_start(node_a, layout) == map_layout::payload_start(node_b, layout) + dir_delta
            &&& source.len() == new_count
            &&& forall|k: int| 0 <= k < new_count ==> source[k] == if is_insert {
                    if k < op_idx { k } else { k - 1 }
                } else {
                    if k < op_idx { k } else { k + 1 }
                }
            &&& 0 <= source[i] < old_count
            &&& le_word(node_a, 4 + i * stride + kw)
                == le_word(node_b, 4 + source[i] * stride + kw) + val_delta
            &&& (i > 0 && inserted != Some(i - 1) ==>
                    0 <= source[i - 1] < old_count
                    && le_word(node_a, 4 + (i - 1) * stride + kw)
                        == le_word(node_b, 4 + source[i - 1] * stride + kw)
                            + if i - 1 < op_idx { 0int } else { val_delta })
            &&& (i > 0 && inserted == Some(i - 1) ==>
                    le_word(node_a, 4 + (i - 1) * stride + kw) == le_word(dir_repl, kw))
        }),
    ensures ({
        let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
        let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
        let total_delta = dir_delta + val_delta;
        let node_b = before.subrange(node_start, node_end);
        let node_a = after.subrange(node_start, node_end + total_delta);
        let new_s = child_span(node_a, layout, i);
        let old_s = child_span(node_b, layout, source[i]);
        &&& new_s.start <= new_s.end <= node_a.len()
        &&& old_s.start <= old_s.end <= node_b.len()
        &&& node_a.subrange(new_s.start as int, new_s.end as int)
            == node_b.subrange(old_s.start as int, old_s.end as int)
    }),
{
    hide(le_word);
    hide(splice_indexed_post);
    hide(var_map_indexed_plan);
    hide(map_layout::map_shape);
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    let node_b = before.subrange(node_start, node_end);
    let node_a = after.subrange(node_start, node_end + total_delta);
    lemma_le_word_bounds(node_b, 0);
    lemma_le_word_bounds(node_a, 0);
    let old_count = le_word(node_b, 0);
    let new_count = count_patch.unwrap().new_count as int;
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let old_p = map_layout::payload_start(node_b, layout);
    let new_p = map_layout::payload_start(node_a, layout);
    let dir_repl_end = dir_target.start as int + dir_repl.len();
    let mid_len = val_target.start as int - dir_target.end as int;
    let val_dst = dir_repl_end + mid_len;
    let val_repl_end = val_dst + val_repl.len();
    let first_shifted = if is_insert { op_idx } else { op_idx + 1 };

    assert(matches!(layout.head(), LayoutHead::Map { .. })
        && map_layout::value_width(layout).is_none()
        && kw >= 1 && stride == kw + 4
        && (if is_insert {
            let val_start_rel = if op_idx == 0 {
                0int
            } else {
                le_word(node_b, 4 + (op_idx - 1) * stride + kw)
            };
            0 <= op_idx <= old_count
            && val_target.start as int == node_start + old_p + val_start_rel
            && val_target.end == val_target.start
            && le_word(dir_repl, kw) == val_start_rel + val_repl.len()
        } else {
            let old_span = map_layout::value_span(node_b, layout, op_idx as u32);
            0 <= op_idx < old_count
            && val_target.start as int == node_start + old_span.start as int
            && val_target.end as int == node_start + old_span.end as int
            && val_repl.len() == 0
        })) by {
        reveal(var_map_indexed_plan);
    }
    assert(val_repl_end == val_target.end as int + total_delta);

    let old_i = source[i];
    lemma_var_map_span_exact(node_a, layout, i);
    lemma_var_map_span_exact(node_b, layout, old_i);
    if !is_insert {
        lemma_var_map_span_exact(node_b, layout, op_idx);
    }
    if first_shifted > 0 && old_i > first_shifted {
        lemma_var_map_end_order(node_b, layout, first_shifted - 1, old_i - 1);
    }
    let new_s = map_layout::value_span(node_a, layout, i as u32);
    let old_s = map_layout::value_span(node_b, layout, old_i as u32);
    assert(val_target.end as int <= node_start + old_s.start as int);
    assert(new_s.start as int == old_s.start as int + total_delta);
    assert(new_s.end as int == old_s.end as int + total_delta);
    assert(old_var_used <= before.len()
        && after.subrange(val_repl_end, new_var_used)
            == before.subrange(val_target.end as int, old_var_used)) by {
        reveal(splice_indexed_post);
    }
    assert(node_a.subrange(new_s.start as int, new_s.end as int)
        =~= node_b.subrange(old_s.start as int, old_s.end as int)) by {
        assert forall|k: int| 0 <= k < old_s.end - old_s.start implies
            #[trigger] node_a.subrange(new_s.start as int, new_s.end as int)[k]
                == node_b.subrange(old_s.start as int, old_s.end as int)[k]
        by {
            let old_p_abs = node_start + old_s.start as int + k;
            let rel = old_p_abs - val_target.end as int;
            assert(0 <= rel < old_var_used - val_target.end as int);
            assert(val_repl_end + rel == node_start + new_s.start as int + k);
            assert(after.subrange(val_repl_end, new_var_used)[rel]
                == before.subrange(val_target.end as int, old_var_used)[rel]);
            assert(node_a[new_s.start as int + k] == after[val_repl_end + rel]);
            assert(node_b[old_s.start as int + k] == before[old_p_abs]);
        }
    }
}

/// Step 3 of [`lemma_var_map_indexed_from_post`]: proves every post-splice value span in `node_a`
/// matches `val_repl` (at `inserted`) or its exact retained old value bytes in `node_b`.
#[verifier::spinoff_prover]
proof fn lemma_var_map_indexed_values(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    node_start: int,
    node_end: int,
    layout: Layout,
    op_idx: int,
    is_insert: bool,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
    leaf_budget: nat,
    semantic: bool,
    source: Seq<int>,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        0 <= node_start <= node_end <= old_var_used,
        map_layout::map_shape(before.subrange(node_start, node_end), layout),
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, self_dir_run,
        ),
        var_map_indexed_plan(
            before, node_start, node_end, layout, op_idx, is_insert,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, self_dir_run, leaf_budget, semantic,
        ),
        ({
            let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
            let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
            let total_delta = dir_delta + val_delta;
            let node_b = before.subrange(node_start, node_end);
            let node_a = after.subrange(node_start, node_end + total_delta);
            let old_count = le_word(node_b, 0);
            let new_count = count_patch.unwrap().new_count as int;
            let kw = map_layout::key_width(layout) as int;
            let stride = map_layout::entry_stride(layout);
            let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };
            &&& node_start + 4 <= node_end + total_delta <= new_var_used <= after.len()
            &&& map_layout::map_shape(node_a, layout)
            &&& le_word(node_a, 0) == new_count
            &&& dir_delta == if is_insert { stride } else { -stride }
            &&& map_layout::payload_start(node_a, layout) == map_layout::payload_start(node_b, layout) + dir_delta
            &&& source.len() == new_count
            &&& forall|i: int| 0 <= i < new_count ==> source[i] == if is_insert {
                    if i < op_idx { i } else { i - 1 }
                } else {
                    if i < op_idx { i } else { i + 1 }
                }
            &&& forall|i: int| #![trigger le_word(node_a, 4 + i * stride + kw)]
                    0 <= i < new_count ==> {
                    &&& (inserted != Some(i) ==>
                            0 <= source[i] < old_count
                            && le_word(node_a, 4 + i * stride + kw)
                                == le_word(node_b, 4 + source[i] * stride + kw)
                                    + if i < op_idx { 0int } else { val_delta })
                    &&& (inserted == Some(i) ==>
                            le_word(node_a, 4 + i * stride + kw) == le_word(dir_repl, kw))
                }
        }),
    ensures ({
        let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
        let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
        let total_delta = dir_delta + val_delta;
        let node_b = before.subrange(node_start, node_end);
        let node_a = after.subrange(node_start, node_end + total_delta);
        let new_count = count_patch.unwrap().new_count as int;
        let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };
        forall|i: int| #![trigger child_span(node_a, layout, i)] 0 <= i < new_count ==> {
            let new_s = child_span(node_a, layout, i);
            &&& new_s.start <= new_s.end <= node_a.len()
            &&& if inserted == Some(i) {
                node_a.subrange(new_s.start as int, new_s.end as int) == val_repl
            } else {
                let old_s = child_span(node_b, layout, source[i]);
                &&& old_s.start <= old_s.end <= node_b.len()
                &&& node_a.subrange(new_s.start as int, new_s.end as int)
                    == node_b.subrange(old_s.start as int, old_s.end as int)
            }
        }
    }),
{
    hide(le_word);
    hide(splice_indexed_post);
    hide(var_map_indexed_plan);
    hide(map_layout::map_shape);
    hide(child_span);
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    let node_b = before.subrange(node_start, node_end);
    let node_a = after.subrange(node_start, node_end + total_delta);
    let new_count = count_patch.unwrap().new_count as int;
    let kw = map_layout::key_width(layout) as int;
    let stride = map_layout::entry_stride(layout);
    let inserted: Option<int> = if is_insert { Some(op_idx) } else { None };
    assert forall|i: int| #![trigger child_span(node_a, layout, i)]
        0 <= i < new_count implies {
        let new_s = child_span(node_a, layout, i);
        &&& new_s.start <= new_s.end <= node_a.len()
        &&& if inserted == Some(i) {
            node_a.subrange(new_s.start as int, new_s.end as int) == val_repl
        } else {
            let old_s = child_span(node_b, layout, source[i]);
            &&& old_s.start <= old_s.end <= node_b.len()
            &&& node_a.subrange(new_s.start as int, new_s.end as int)
                == node_b.subrange(old_s.start as int, old_s.end as int)
        }
    } by {
        let _w_i = le_word(node_a, 4 + i * stride + kw);
        if i > 0 {
            let _w_prev = le_word(node_a, 4 + (i - 1) * stride + kw);
        }
        if i < op_idx {
            assert(source[i] == i);
            lemma_var_map_indexed_value_before(
                before, after, old_var_used, new_var_used, node_start, node_end, layout,
                op_idx, is_insert, dir_target, dir_repl, val_target, val_repl,
                count_patch, ancestor_runs, self_dir_run, leaf_budget, semantic, i,
            );
        } else if is_insert && i == op_idx {
            lemma_var_map_indexed_value_inserted(
                before, after, old_var_used, new_var_used, node_start, node_end, layout,
                op_idx, dir_target, dir_repl, val_target, val_repl,
                count_patch, ancestor_runs, self_dir_run, leaf_budget, semantic,
            );
        } else {
            lemma_var_map_indexed_value_tail(
                before, after, old_var_used, new_var_used, node_start, node_end, layout,
                op_idx, is_insert, dir_target, dir_repl, val_target, val_repl,
                count_patch, ancestor_runs, self_dir_run, leaf_budget, semantic, source, i,
            );
        }
    }
}

/// Top-level end-to-end validity preservation for [`crate::splice::splice_indexed`] (unbounded depth):
///
/// Directly consumes [`splice_indexed_post`] (the exact postcondition proven for `splice_indexed`,
/// including `CountPatch`, `self_dir_run` word deltas, middle-region shift, untouched interleaved
/// map keys, and ancestor `DirRun` chain) and proves `schema_valid` of the full post-splice
/// root encoding for both variable-element `List<Var>` and variable-value `Map<K, Var>` targets!
#[verifier::spinoff_prover]
pub(crate) proof fn lemma_splice_indexed_preserves_valid(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    root_layout: Layout,
    path: Seq<int>,
    node_start: int,
    node_end: int,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
    budget: nat,
    semantic: bool,
    // For `List<Var>`: retained-ordinal map & optional inserted ordinal.
    source: Seq<int>,
    inserted: Option<int>,
    // For `Map<K, Var>`: exact operation ordinal & insert/remove flag (derived directly from `splice_indexed_post`!).
    map_op_idx: int,
    map_is_insert: bool,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        budget > path.len(),
        schema_valid(before.subrange(0, old_var_used), root_layout, budget, semantic),
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, self_dir_run,
        ),
        ({
            let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
            let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
            let total_delta = dir_delta + val_delta;
            let leaf_layout = path_leaf_layout(before, 0, old_var_used, root_layout, path);
            let leaf_budget = (budget - path.len()) as nat;
            let node_b = before.subrange(node_start, node_end);
            let node_a = after.subrange(node_start, node_end + total_delta);
            &&& valid_ancestor_runs(
                    before, 0, old_var_used, root_layout, path,
                    node_start, node_end, total_delta, ancestor_runs, 0,
                )
            &&& count_patch.is_some()
            &&& count_patch.unwrap().offset as int == node_start
            &&& node_start + 4 <= dir_target.start as int
            &&& val_target.end as int <= node_end
            &&& forall|r: int| 0 <= r < ancestor_runs.len() && (#[trigger] ancestor_runs[r]).count > 0
                    ==> dir_run_end(ancestor_runs[r]) <= node_start
            &&& match leaf_layout.head() {
                    LayoutHead::List { element } => {
                        &&& width_spec(element).is_none()
                        &&& source.len() == count_patch.unwrap().new_count as int
                        &&& (inserted.is_some() ==> 0 <= inserted.unwrap() < source.len()
                                && schema_valid(val_repl, child_layout(leaf_layout, 0),
                                    (leaf_budget - 1) as nat, semantic))
                        &&& list_layout::list_shape(node_a, leaf_layout)
                        &&& forall|i: int| #![trigger child_span(node_a, leaf_layout, i)]
                                0 <= i < source.len() ==> {
                                    let new = child_span(node_a, leaf_layout, i);
                                    &&& new.start <= new.end <= node_a.len()
                                    &&& if inserted == Some(i) {
                                        node_a.subrange(new.start as int, new.end as int) == val_repl
                                    } else {
                                        let old = child_span(node_b, leaf_layout, source[i]);
                                        &&& 0 <= source[i] < child_count(node_b, leaf_layout)
                                        &&& old.start <= old.end <= node_b.len()
                                        &&& node_a.subrange(new.start as int, new.end as int)
                                            == node_b.subrange(old.start as int, old.end as int)
                                    }
                                }
                    },
                    LayoutHead::Map { .. } => var_map_indexed_plan(
                        before, node_start, node_end, leaf_layout, map_op_idx, map_is_insert,
                        dir_target, dir_repl, val_target, val_repl,
                        count_patch, self_dir_run, leaf_budget, semantic,
                    ),
                    _ => false,
                }
        }),
    ensures
        schema_valid(after.subrange(0, new_var_used), root_layout, budget, semantic),
{
    hide(le_word);
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    let leaf_layout = path_leaf_layout(before, 0, old_var_used, root_layout, path);
    let leaf_budget = (budget - path.len()) as nat;
    let node_b = before.subrange(node_start, node_end);
    let node_a = after.subrange(node_start, node_end + total_delta);

    // Derive `ancestor_splice_effect` outside `[node_start, node_end)` directly from `splice_indexed_post`.
    assert(ancestor_splice_effect(
        before, after, old_var_used, new_var_used, node_start, node_end, total_delta, ancestor_runs,
    )) by {
        let dir_repl_end = dir_target.start as int + dir_repl.len();
        let mid_len = val_target.start as int - dir_target.end as int;
        let val_dst = dir_repl_end + mid_len;
        let val_repl_end = val_dst + val_repl.len();
        assert(val_repl_end == val_target.end as int + total_delta);
        assert(after.subrange(node_end + total_delta, new_var_used)
            =~= before.subrange(node_end, old_var_used)) by {
            assert forall|i: int| 0 <= i < old_var_used - node_end implies
                #[trigger] after.subrange(node_end + total_delta, new_var_used)[i]
                    == before.subrange(node_end, old_var_used)[i]
            by {
                let rel = (node_end - val_target.end as int) + i;
                assert(0 <= rel < old_var_used - val_target.end as int);
                assert(val_repl_end + rel == node_end + total_delta + i);
                assert(after.subrange(val_repl_end, new_var_used)[rel]
                    == before.subrange(val_target.end as int, old_var_used)[rel]);
            }
        }
        assert forall|p: int| 0 <= p < node_start && !in_runs(p, ancestor_runs)
            implies #[trigger] after[p] == before[p]
        by {
            assert(!in_count_patch(p, count_patch));
        }
        assert(dir_runs_non_overlapping(ancestor_runs, node_start)) by {
            assert forall|r: int| 0 <= r < ancestor_runs.len()
                implies dir_run_within(#[trigger] ancestor_runs[r], node_start)
            by {
                if ancestor_runs[r].count > 0 {
                    assert(dir_run_end(ancestor_runs[r]) <= node_start);
                }
            }
        }
    }

    // Establish `schema_valid(node_a, leaf_layout, leaf_budget, semantic)`.
    lemma_path_leaf_valid(
        before, 0, old_var_used, root_layout, path,
        node_start, node_end, total_delta, ancestor_runs, 0, budget, semantic,
    );
    match leaf_layout.head() {
        LayoutHead::List { .. } => {
            word_subrange(after, node_start, node_end + total_delta, 0);
            assert(le_word(node_a, 0) == count_patch.unwrap().new_count as int);
            var_list_dir_preservation(
                node_b, node_a, leaf_layout, source, inserted, val_repl, leaf_budget, semantic,
            );
        },
        LayoutHead::Map { .. } => {
            lemma_var_map_indexed_from_post(
                before, after, old_var_used, new_var_used, node_start, node_end,
                leaf_layout, map_op_idx, map_is_insert, dir_target, dir_repl,
                val_target, val_repl, count_patch, ancestor_runs, self_dir_run,
                leaf_budget, semantic,
            );
        },
        _ => { assert(false); },
    }

    // Lift target container validity through the unbounded ancestor chain to root validity!
    lemma_ancestor_chain_framed_and_valid(
        before, after, old_var_used, new_var_used, 0, old_var_used, root_layout, path,
        node_start, node_end, total_delta, ancestor_runs, 0, budget, semantic,
    );
}

/// Proves that `splice_indexed_post` with a `self_dir_run` for `Map<K, Var>` preserves
/// every interleaved key in the shifted middle region `[dir_repl_end, val_dst)` verbatim
/// while shifting every trailing directory end word by `+val_delta`.
pub(crate) proof fn lemma_splice_indexed_self_run_preserves_middle_keys(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    node_start: int,
    key_width: int,
    old_count: int,
    first_shifted_idx: int,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    sr: DirRun,
    key_idx: int,
)
    requires
        old_var_used <= u32::MAX,
        new_var_used <= u32::MAX,
        splice_indexed_post(
            before, after, old_var_used, new_var_used,
            dir_target, dir_repl, val_target, val_repl,
            count_patch, ancestor_runs, Some(sr),
        ),
        key_width >= 1,
        0 <= first_shifted_idx <= key_idx < old_count,
        dir_target.end as int == node_start + 4 + first_shifted_idx * (key_width + 4),
        node_start + 4 + old_count * (key_width + 4) <= val_target.start as int,
        sr.offset as int == dir_target.end as int + key_width,
        sr.count as int == old_count - first_shifted_idx,
        sr.stride as int == key_width + 4,
    ensures ({
        let stride = key_width + 4;
        let dir_repl_end = dir_target.start as int + dir_repl.len();
        let old_key_start = node_start + 4 + key_idx * stride;
        let new_key_start = dir_repl_end + (key_idx - first_shifted_idx) * stride;
        let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
        &&& after.subrange(new_key_start, new_key_start + key_width)
                == before.subrange(old_key_start, old_key_start + key_width)
        &&& le_word(after, new_key_start + key_width)
                == le_word(before, old_key_start + key_width) + val_delta
    }),
{
    hide(le_word);
    let stride = key_width + 4;
    let dir_repl_end = dir_target.start as int + dir_repl.len();
    let mid_len = val_target.start as int - dir_target.end as int;
    let val_dst = dir_repl_end + mid_len;
    let j = key_idx - first_shifted_idx;
    let old_key_start = node_start + 4 + key_idx * stride;
    let new_key_start = dir_repl_end + j * stride;
    let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end as u32);
    assert(dir_repl_end <= val_dst <= new_var_used <= u32::MAX);
    assert(shifted.offset as int == dir_repl_end + key_width);
    assert(old_key_start == dir_target.end as int + j * stride) by(nonlinear_arith)
        requires
            old_key_start == node_start + 4 + key_idx * stride,
            dir_target.end as int == node_start + 4 + first_shifted_idx * stride,
            j == key_idx - first_shifted_idx;
    assert(old_key_start + stride <= val_target.start as int) by(nonlinear_arith)
        requires
            0 <= key_idx < old_count,
            stride > 0,
            old_key_start == node_start + 4 + key_idx * stride,
            node_start + 4 + old_count * stride <= val_target.start as int;
    assert(after.subrange(new_key_start, new_key_start + key_width)
        =~= before.subrange(old_key_start, old_key_start + key_width)) by {
        assert forall|k: int| 0 <= k < key_width implies
            #[trigger] after.subrange(new_key_start, new_key_start + key_width)[k]
                == before.subrange(old_key_start, old_key_start + key_width)[k]
        by {
            let p = new_key_start + k;
            lemma_map_key_not_in_dir_run(
                dir_repl_end - 4,
                key_width,
                old_count - first_shifted_idx,
                0,
                j,
                p,
                shifted,
            );
            assert(dir_repl_end <= p < val_dst);
            assert(!in_dir_run(p, shifted));
            assert(dir_target.end as int + (p - dir_repl_end) == old_key_start + k);
        }
    }
    lemma_dir_run_word_bounds(sr, val_target.start as int, j);
    assert(shifted.offset as int + j * stride == new_key_start + key_width) by(nonlinear_arith)
        requires
            shifted.offset as int == dir_repl_end + key_width,
            new_key_start == dir_repl_end + j * stride;
    assert(sr.offset as int + j * stride == old_key_start + key_width) by(nonlinear_arith)
        requires
            sr.offset as int == dir_target.end as int + key_width,
            old_key_start == dir_target.end as int + j * stride;
}

/// Concrete non-vacuity witness for [`lemma_splice_region_preserves_valid`]:
/// grows element `0` of a 2-element `List<Str>` from `"a"` to `"xy"` (`delta = +1`)
/// with a live ancestor `DirRun` at offset `4`.
#[verifier::spinoff_prover]
proof fn lemma_splice_region_preserves_valid_witness()
    ensures
        true,
{
    let root_layout = Layout::List { element: &Layout::Str };
    let before = seq![2u8, 0, 0, 0, 1, 0, 0, 0, 97, 98, 0];
    let after = seq![2u8, 0, 0, 0, 2, 0, 0, 0, 120, 121, 98];
    let target = Span { start: 8, end: 9 };
    let replacement = seq![120u8, 121];
    let run = DirRun { offset: 4, count: 1, stride: 4, payload_len: 2, check_monotone: true, is_u16: false };
    let runs = seq![run];
    let path = seq![0int];
    reveal(head_spec);
    reveal_with_fuel(descriptor_valid, 3);
    reveal_with_fuel(schema_valid, 3);
    reveal_with_fuel(children_valid, 4);
    reveal_with_fuel(child_valid, 3);
    reveal_with_fuel(valid_ancestor_runs, 3);
    reveal_with_fuel(path_leaf_layout, 3);
    let node_b = before.subrange(0, 10);
    assert(node_b =~= seq![2u8, 0, 0, 0, 1, 0, 0, 0, 97, 98]);
    assert(after.subrange(0, 11) =~= after);
    assert(after.subrange(8, 10) =~= replacement);
    assert(after.subrange(10, 11) =~= before.subrange(9, 10));
    assert(after.subrange(11, 11) =~= before.subrange(11, 11));
    assert(le_word(node_b, 0) == 2);
    assert(le_word(node_b, 4) == 1);
    assert(le_word(before, 4) == 1);
    assert(le_word(after, 4) == 2);
    assert(node_b.subrange(8, 9) =~= seq![97u8]);
    assert(node_b.subrange(9, 10) =~= seq![98u8]);
    assert(child_valid(node_b, root_layout, 0, 2nat, false));
    assert(child_valid(node_b, root_layout, 1, 2nat, false));
    assert(children_valid(node_b, root_layout, 0, 2nat, false));
    assert(schema_valid(node_b, root_layout, 3nat, false));
    assert(schema_valid(replacement, Layout::Str, 2nat, false));
    assert(in_dir_run(4, run) && in_dir_run(5, run) && in_dir_run(6, run) && in_dir_run(7, run));
    assert(forall|p: int| 0 <= p < 8 && !in_runs(p, runs) ==> #[trigger] after[p] == before[p]) by {
        assert forall|p: int| 0 <= p < 8 && !in_runs(p, runs) implies #[trigger] after[p] == before[p] by {
            if 4 <= p < 8 {
                assert(in_dir_run(p, runs[0]));
            }
        }
    }
    assert(dir_runs_non_overlapping(runs, 8));
    assert(crate::splice::dir_runs_disjoint_from_count(runs, None));
    assert(splice_region_post(before, after, 10, 11, target, replacement, None, runs));
    assert(path.subrange(1, 1) =~= Seq::<int>::empty());
    assert(valid_ancestor_runs(before, 0, 10, root_layout, path, 8, 9, 1, runs, 0));
    lemma_splice_region_preserves_valid(
        before, after, 10, 11, root_layout, path, 8, 9, target, replacement, None, runs,
        3nat, false, Seq::empty(), None, Seq::empty(),
    );
    assert(schema_valid(after.subrange(0, 11), root_layout, 3nat, false));
}

/// Concrete non-vacuity witness for [`lemma_splice_indexed_preserves_valid`]:
/// inserts `(0x05, "x")` at ordinal `0` of `Map<u8, Str>` containing `[(0x10, "a")]`,
/// exercising `CountPatch`, middle-region shift, untouched interleaved key `0x10`,
/// and `self_dir_run` word delta (`1 -> 2`).
#[verifier::spinoff_prover]
proof fn lemma_splice_indexed_preserves_valid_witness()
    ensures
        true,
{
    let root_layout = Layout::Map {
        key: KeyLayout { domain: KeyDomain::Unsigned, width: 1 },
        value: &Layout::Str,
    };
    let before = seq![1u8, 0, 0, 0, 16, 1, 0, 0, 0, 97, 0, 0, 0, 0, 0, 0];
    let after = seq![2u8, 0, 0, 0, 5, 1, 0, 0, 0, 16, 2, 0, 0, 0, 120, 97];
    let dir_target = Span { start: 4, end: 4 };
    let dir_repl = seq![5u8, 1, 0, 0, 0];
    let val_target = Span { start: 9, end: 9 };
    let val_repl = seq![120u8];
    let cp = CountPatch { offset: 0, new_count: 2 };
    let sr = DirRun { offset: 5, count: 1, stride: 5, payload_len: 1, check_monotone: true, is_u16: false };
    let ancestor_runs = Seq::<DirRun>::empty();
    let path = Seq::<int>::empty();
    reveal(head_spec);
    reveal_with_fuel(descriptor_valid, 3);
    reveal_with_fuel(schema_valid, 3);
    reveal_with_fuel(children_valid, 3);
    reveal_with_fuel(child_valid, 3);
    let node_b = before.subrange(0, 10);
    assert(node_b =~= seq![1u8, 0, 0, 0, 16, 1, 0, 0, 0, 97]);
    assert(after.subrange(0, 16) =~= after);
    assert(after.subrange(4, 9) =~= dir_repl);
    assert(after.subrange(14, 15) =~= val_repl);
    assert(after.subrange(15, 16) =~= before.subrange(9, 10));
    assert(after.subrange(16, 16) =~= before.subrange(16, 16));
    assert(le_word(node_b, 0) == 1);
    assert(le_word(node_b, 5) == 1);
    assert(le_word(before, 5) == 1);
    assert(le_word(after, 0) == 2);
    assert(le_word(after, 10) == 2);
    assert(le_word(dir_repl, 1) == 1);
    assert(node_b.subrange(9, 10) =~= seq![97u8]);
    assert(schema_valid(node_b, root_layout, 3nat, false));
    assert(schema_valid(val_repl, Layout::Str, 2nat, false));
    assert(splice_indexed_post(
        before, after, 10, 16, dir_target, dir_repl, val_target, val_repl,
        Some(cp), ancestor_runs, Some(sr),
    ));
    assert(valid_ancestor_runs(before, 0, 10, root_layout, path, 0, 10, 6, ancestor_runs, 0));
    assert(var_map_indexed_plan(
        before, 0, 10, root_layout, 0, true, dir_target, dir_repl, val_target, val_repl,
        Some(cp), Some(sr), 3nat, false,
    ));
    lemma_splice_indexed_preserves_valid(
        before, after, 10, 16, root_layout, path, 0, 10,
        dir_target, dir_repl, val_target, val_repl,
        Some(cp), ancestor_runs, Some(sr), 3nat, false,
        Seq::empty(), None, 0, true,
    );
    assert(schema_valid(after.subrange(0, 16), root_layout, 3nat, false));
}

} // verus!
