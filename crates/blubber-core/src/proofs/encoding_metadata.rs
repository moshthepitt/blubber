//! Verus coherence and opacity proofs for const field metadata trees.

use crate::encode::product::{
    count, fixed_inverse, fixed_matches, minimum, prefix, valid, variable_inverse,
    variable_matches, view, width, Item, Markers, Metadata, Node,
};
use crate::{FixedField, Layout, VariableField};
use vstd::prelude::*;

verus! {

/// A larger descriptor budget admits every layout admitted by a smaller one.
pub proof fn descriptor_budget(layout: Layout, small: nat, large: nat)
    requires crate::layout::descriptor_valid(layout, small), small <= large <= crate::MAX_DEPTH,
    ensures crate::layout::descriptor_valid(layout, large),
    decreases small, 1int, 0int,
{
    match layout.head() {
        crate::LayoutHead::Option { value }
            | crate::LayoutHead::FixedOption { value, .. }
            | crate::LayoutHead::Map { value, .. } => {
            descriptor_budget(value, (small - 1) as nat, (large - 1) as nat);
        }
        crate::LayoutHead::List { element } => {
            descriptor_budget(element, (small - 1) as nat, (large - 1) as nat);
        }
        crate::LayoutHead::Struct { fixed_bytes, fixed, variable } => {
            fields_budget(fixed.view(), variable.view(), fixed_bytes, 0, 0, 0, small, large);
        }
        _ => {},
    }
}

proof fn fields_budget(fixed: Seq<crate::Field>, variable: Seq<crate::Field>, bytes: u32,
    i: int, j: int, offset: int, small: nat, large: nat)
    requires crate::layout::descriptor_fields(fixed, variable, bytes, i, j, offset, small),
        small <= large <= crate::MAX_DEPTH,
    ensures crate::layout::descriptor_fields(fixed, variable, bytes, i, j, offset, large),
    decreases small, 0int, fixed.len() + variable.len() - i - j,
{
    reveal_with_fuel(crate::layout::descriptor_fields, 2);
    if i < fixed.len() && (j == variable.len() || fixed[i].declaration <= variable[j].declaration) {
        descriptor_budget(fixed[i].layout, (small - 1) as nat, (large - 1) as nat);
        fields_budget(fixed, variable, bytes, i + 1, j,
            offset + crate::layout::width_spec(fixed[i].layout).unwrap(), small, large);
    } else if j < variable.len() {
        descriptor_budget(variable[j].layout, (small - 1) as nat, (large - 1) as nat);
        fields_budget(fixed, variable, bytes, i, j + 1, offset, small, large);
    }
}

/// Trusted leaf projections agree on type, storage class and fixed extent.
pub open spec fn projected<W: 'static>(meta: &Metadata<W>, items: Seq<Item>) -> bool {
    items.len() == meta.count && (forall|i: int| 0 <= i < items.len() ==> {
        let child = #[trigger] view(meta)[i];
        &&& items[i].layout == child.layout
        &&& items[i].fixed == child.fixed
        &&& child.fixed ==> items[i].bytes.len() == child.width
    })
}

/// Every variable metadata leaf contributes zero packed fixed width.
pub proof fn variable_widths<W: 'static>(meta: &Metadata<W>)
    requires valid(meta),
    ensures forall|i: int| 0 <= i < meta.count && !view(meta)[i].fixed ==> view(meta)[i].width == 0,
    decreases meta,
{
    reveal_with_fuel(valid, 2); reveal_with_fuel(view, 2);
    match meta.node {
        Node::Field { .. } => {},
        Node::Pair(left, right) => { variable_widths(left); variable_widths(right); },
    }
}

/// Type-directed metadata and measured values have identical packed summaries.
pub proof fn projected_sums<W: 'static>(meta: &Metadata<W>, items: Seq<Item>, k: int)
    requires valid(meta), projected(meta, items), 0 <= k <= items.len(),
    ensures width(view(meta).take(k)) == crate::encoding_struct::fixed(items.take(k)),
        count(view(meta).take(k)) == k - crate::encoding_struct::variables(items.take(k)),
    decreases k,
{
    if k > 0 {
        projected_sums(meta, items, k - 1);
        variable_widths(meta);
        prefix(view(meta), k - 1);
        crate::encoding_struct::prefix(items, k - 1);
    }
}

/// Const builder outputs agree with every matching typed byte projection.
pub proof fn descriptor_agrees<W: 'static>(meta: &Metadata<W>, items: Seq<Item>,
    fixed: &'static [FixedField], variable: &'static [VariableField])
    requires valid(meta), meta.count <= u16::MAX, projected(meta, items),
        fixed.len() == meta.fixed_count, variable.len() == meta.count - meta.fixed_count,
        fixed_matches(meta, fixed@, meta.count as int), fixed_inverse(meta, fixed@, meta.fixed_count as int),
        variable_matches(meta, variable@, meta.count as int),
        variable_inverse(meta, variable@, (meta.count - meta.fixed_count) as int),
        forall|i: int| 0 <= i < meta.count && view(meta)[i].fixed ==>
            crate::layout::width_spec(view(meta)[i].layout) == Some(view(meta)[i].width as u32)
                && view(meta)[i].width <= u32::MAX,
    ensures crate::encoding_struct::agrees(items, Layout::Struct { fixed_bytes: meta.fixed_bytes, fixed, variable }),
{
    hide(view); hide(valid); hide(width); hide(count);
    hide(crate::encoding_struct::fixed); hide(crate::encoding_struct::variables);
    assert(meta.count == view(meta).len() && meta.fixed_count == count(view(meta))
        && meta.fixed_bytes == width(view(meta))) by { reveal(valid); }
    projected_sums(meta, items, items.len() as int);
    assert(view(meta).take(items.len() as int) =~= view(meta));
    assert(items.take(items.len() as int) =~= items);
    reveal(crate::layout_head::head_spec);
    assert forall|slot: int| 0 <= slot < fixed.len() implies {
        let f = #[trigger] fixed@[slot];
        let d = f.declaration as int;
        &&& d < items.len() && items[d].fixed
        &&& slot == d - crate::encoding_struct::variables(items.take(d))
        &&& f.offset == crate::encoding_struct::fixed(items.take(d))
        &&& *f.layout == items[d].layout
        &&& crate::layout::width_spec(*f.layout) == Some(items[d].bytes.len() as u32)
        &&& items[d].bytes.len() <= u32::MAX
    } by {
        let d = fixed@[slot].declaration as int;
        projected_sums(meta, items, d);
    }
    assert forall|slot: int| 0 <= slot < variable.len() implies {
        let f = #[trigger] variable@[slot];
        let d = f.declaration as int;
        &&& d < items.len() && !items[d].fixed
        &&& slot == crate::encoding_struct::variables(items.take(d))
        &&& *f.layout == items[d].layout
    } by {
        let d = variable@[slot].declaration as int;
        projected_sums(meta, items, d);
    }
}

/// Child descriptor facts supplied by trusted library type metadata.
pub open spec fn child_contract<W: 'static>(meta: &Metadata<W>, budget: nat) -> bool {
    forall|i: int| 0 <= i < meta.count ==> {
        let child = #[trigger] view(meta)[i];
        &&& crate::layout::descriptor_valid(child.layout, (budget - 1) as nat)
        &&& if child.fixed { 0 < child.width <= u32::MAX
            && crate::layout::width_spec(child.layout) == Some(child.width as u32) }
            else { child.width == 0 && crate::layout::width_spec(child.layout).is_none() }
    }
}

proof fn merge_fields<W: 'static>(meta: &Metadata<W>, fixed: &'static [FixedField],
    variable: &'static [VariableField], budget: nat, k: int)
    requires valid(meta), meta.count <= u16::MAX, 1 < budget <= crate::MAX_DEPTH,
        child_contract(meta, budget), fixed.len() == meta.fixed_count,
        variable.len() == meta.count - meta.fixed_count,
        fixed_matches(meta, fixed@, meta.count as int), fixed_inverse(meta, fixed@, meta.fixed_count as int),
        variable_matches(meta, variable@, meta.count as int),
        variable_inverse(meta, variable@, (meta.count - meta.fixed_count) as int),
        0 <= k <= meta.count,
    ensures crate::layout::descriptor_fields(crate::layout_head::Fields::Fixed(fixed).view(),
        crate::layout_head::Fields::Variable(variable).view(), meta.fixed_bytes,
        count(view(meta).take(k)) as int, k - count(view(meta).take(k)), width(view(meta).take(k)) as int, budget),
    decreases meta.count - k,
{
    hide(valid); hide(view); hide(count); hide(width); hide(minimum);
    hide(crate::layout::descriptor_valid); hide(crate::layout::width_spec);
    hide(crate::layout::descriptor_fields);
    assert(meta.count == view(meta).len() && meta.fixed_count == count(view(meta))
        && meta.fixed_bytes == width(view(meta))) by { reveal(valid); }
    let items = view(meta);
    let i = count(items.take(k)) as int;
    let j = k - i;
    if k < meta.count {
        prefix(items, k);
        merge_fields(meta, fixed, variable, budget, k + 1);
        if items[k].fixed {
            assert(i < fixed.len());
            assert(fixed@[i].declaration == k && fixed@[i].offset == width(items.take(k))
                && *fixed@[i].layout == items[k].layout);
            assert(crate::layout::descriptor_valid(*fixed@[i].layout, (budget - 1) as nat));
            assert(crate::layout::width_spec(*fixed@[i].layout) == Some(items[k].width as u32));
            if j < variable.len() {
                let d = variable@[j].declaration as int;
                assert(!items[d].fixed && d - count(items.take(d)) == j);
                if d < k {
                    prefix(items.take(k), d);
                    assert(items.take(k).take(d) =~= items.take(d));
                    assert(items.take(k)[d] == items[d]);
                    assert(false);
                }
                assert(k < d);
            }
        } else {
            assert(j < variable.len());
            assert(variable@[j].declaration == k && *variable@[j].layout == items[k].layout);
            assert(crate::layout::descriptor_valid(*variable@[j].layout, (budget - 1) as nat));
            assert(crate::layout::width_spec(*variable@[j].layout).is_none());
            if i < fixed.len() {
                let d = fixed@[i].declaration as int;
                assert(items[d].fixed && count(items.take(d)) == i);
                if d < k {
                    prefix(items.take(k), d);
                    assert(items.take(k).take(d) =~= items.take(d));
                    assert(items.take(k)[d] == items[d]);
                    assert(false);
                }
                assert(k < d);
            }
        }
    } else {
        assert(items.take(k) =~= items);
    }
    let f = crate::layout_head::Fields::Fixed(fixed).view();
    let v = crate::layout_head::Fields::Variable(variable).view();
    assert(0 <= i <= f.len() && 0 <= j <= v.len());
    crate::layout::descriptor_fields_step(f, v, meta.fixed_bytes, i, j, width(items.take(k)) as int, budget);
    if k < meta.count {
        if items[k].fixed {
            assert(i < f.len() && (j == v.len() || f[i].declaration <= v[j].declaration));
            assert(f[i].declaration == i + j && f[i].offset == width(items.take(k)));
            assert(crate::layout::descriptor_fields(f, v, meta.fixed_bytes,
                i + 1, j, width(items.take(k)) + crate::layout::width_spec(f[i].layout).unwrap(), budget));
            assert(width(items.take(k)) + crate::layout::width_spec(f[i].layout).unwrap() <= u32::MAX);
            assert(crate::layout::width_spec(f[i].layout).unwrap() > 0);
            assert(crate::layout::descriptor_valid(f[i].layout, (budget - 1) as nat));
            assert(0 < budget);
            assert(!(i == f.len() && j == v.len()));
            assert(match crate::layout::width_spec(f[i].layout) {
                Some(w) => w > 0 && f[i].declaration == i + j
                    && f[i].offset == width(items.take(k))
                    && width(items.take(k)) + w <= u32::MAX
                    && crate::layout::descriptor_valid(f[i].layout, (budget - 1) as nat)
                    && crate::layout::descriptor_fields(f, v, meta.fixed_bytes, i + 1, j,
                        width(items.take(k)) + w, budget),
                None => false,
            });
            assert(crate::layout::descriptor_fields(f, v, meta.fixed_bytes, i, j, width(items.take(k)) as int, budget)) by {
                reveal_with_fuel(crate::layout::descriptor_fields, 3);
            }
        } else {
            assert(!(i < f.len() && (j == v.len() || f[i].declaration <= v[j].declaration)));
            assert(crate::layout::descriptor_fields(f, v, meta.fixed_bytes,
                i, j + 1, width(items.take(k)) as int, budget));
            assert(v[j].declaration == i + j);
            assert(crate::layout::width_spec(v[j].layout).is_none());
            assert(crate::layout::descriptor_valid(v[j].layout, (budget - 1) as nat));
            assert(0 < budget);
            assert(!(i == f.len() && j == v.len()));
            assert(v[j].declaration == i+j && crate::layout::width_spec(v[j].layout).is_none()
                && crate::layout::descriptor_valid(v[j].layout, (budget - 1) as nat)
                && crate::layout::descriptor_fields(f, v, meta.fixed_bytes, i, j+1, width(items.take(k)) as int, budget));
            assert(crate::layout::descriptor_fields(f, v, meta.fixed_bytes, i, j, width(items.take(k)) as int, budget)) by {
                reveal_with_fuel(crate::layout::descriptor_fields, 3);
            }
        }
    } else {
        assert(i == f.len() && j == v.len() && width(items.take(k)) == meta.fixed_bytes);
    }
    reveal_with_fuel(crate::layout::descriptor_fields, 2);
}

/// Shared field types determine packed descriptors and identity child order.
#[verifier::spinoff_prover]
#[verifier::rlimit(360)]
pub proof fn encoder_descriptor_coherent<W: 'static>(meta: &Metadata<W>, fixed: &'static [FixedField],
    variable: &'static [VariableField], wire: Seq<&'static W>, budget: nat)
    requires valid(meta), 0 < meta.count <= u16::MAX, 1 < budget <= crate::MAX_DEPTH,
        child_contract(meta, budget), fixed.len() == meta.fixed_count,
        variable.len() == meta.count - meta.fixed_count,
        fixed_matches(meta, fixed@, meta.count as int), fixed_inverse(meta, fixed@, meta.fixed_count as int),
        variable_matches(meta, variable@, meta.count as int),
        variable_inverse(meta, variable@, (meta.count - meta.fixed_count) as int),
        wire.len() == meta.count,
        forall|i: int| 0 <= i < wire.len() ==> #[trigger] wire[i] == view(meta)[i].wire,
    ensures crate::layout::descriptor_valid(Layout::Struct { fixed_bytes: meta.fixed_bytes, fixed, variable }, budget),
        forall|i: int| 0 <= i < meta.count ==> #[trigger] wire[i] == view(meta)[i].wire,
        forall|items: Seq<Item>| projected(meta, items) ==>
            crate::encoding_struct::agrees(items, Layout::Struct { fixed_bytes: meta.fixed_bytes, fixed, variable }),
{
    hide(projected); hide(crate::encoding_struct::agrees);
    assert forall|items: Seq<Item>| projected(meta, items) implies
        crate::encoding_struct::agrees(items, Layout::Struct { fixed_bytes: meta.fixed_bytes, fixed, variable }) by {
        descriptor_agrees(meta, items, fixed, variable);
    }
    reveal(crate::layout_head::head_spec);
    merge_fields(meta, fixed, variable, budget, 0);
    if variable.len() == 0 {
        prefix(view(meta), 0);
        assert(view(meta)[0].fixed);
        assert(0 < view(meta)[0].width);
        assert(width(view(meta).take(1)) == view(meta)[0].width);
        assert(0 < meta.fixed_bytes);
    }
}

/// A fixed field and empty variable field instantiate all descriptor premises.
pub(crate) fn descriptor_witness()
    ensures true,
{
    let ghost left = Metadata::<u8> { node: Node::Field {
        layout: &Layout::Leaf(crate::Leaf::Unsigned(4)), wire: &0u8, fixed: true },
        count: 1, fixed_count: 1, fixed_bytes: 4, minimum: 4,
        markers: Markers { encoder: true, replay: true } };
    let ghost right = Metadata::<u8> { node: Node::Field { layout: &Layout::Str, wire: &0u8, fixed: false },
        count: 1, fixed_count: 0, fixed_bytes: 0, minimum: 0,
        markers: Markers { encoder: true, replay: true } };
    let ghost meta = Metadata::<u8> { node: Node::Pair(&left, &right),
        count: 2, fixed_count: 1, fixed_bytes: 4, minimum: 4,
        markers: Markers { encoder: true, replay: true } };
    let ghost f = [FixedField { declaration: 0, offset: 0, layout: &Layout::Leaf(crate::Leaf::Unsigned(4)) }];
    let ghost v = [VariableField { declaration: 1, layout: &Layout::Str }];
    proof {
        reveal(crate::layout_head::head_spec);
        reveal_with_fuel(view, 3); reveal_with_fuel(valid, 3);
        reveal_with_fuel(count, 3); reveal_with_fuel(width, 3); reveal_with_fuel(minimum, 3);
        assert forall|i: int| 0 <= i < 2 implies view(&meta)[i].wire == &0u8 by { }
        encoder_descriptor_coherent(&meta, &f, &v, seq![&0u8, &0u8], 2);
        let inputs = seq![Item { bytes: seq![0u8, 0, 0, 0], fixed: true,
            layout: Layout::Leaf(crate::Leaf::Unsigned(4)) },
            Item { bytes: Seq::empty(), fixed: false, layout: Layout::Str }];
        assert(projected(&meta, inputs));
        assert(crate::encoding_struct::agrees(inputs, Layout::Struct { fixed_bytes: 4, fixed: &f, variable: &v }));
    }
}

/// An opaque child keeps every enclosing balanced product on the checked route.
pub proof fn encoder_opacity_preserved<W: 'static>(meta: &Metadata<W>, index: int)
    requires valid(meta), 0 <= index < meta.count,
        !(view(meta)[index].markers.encoder && view(meta)[index].markers.replay),
    ensures !(meta.markers.encoder && meta.markers.replay),
    decreases meta,
{
    reveal_with_fuel(valid, 2);
    reveal_with_fuel(view, 2);
    match meta.node {
        Node::Field { .. } => {},
        Node::Pair(left, right) => {
            if index < left.count { encoder_opacity_preserved(left, index); }
            else { encoder_opacity_preserved(right, index - left.count); }
        }
    }
}

/// Concrete opaque child, true sibling and enclosing graph need no codec call.
pub(crate) fn opacity_witness()
    ensures true,
{
    let ghost left = Metadata::<u8> { node: Node::Field { layout: &Layout::Str, wire: &0u8, fixed: false },
        count: 1, fixed_count: 0, fixed_bytes: 0, minimum: 0,
        markers: Markers { encoder: false, replay: true } };
    let ghost right = Metadata::<u8> { node: Node::Field { layout: &Layout::Str, wire: &0u8, fixed: false },
        count: 1, fixed_count: 0, fixed_bytes: 0, minimum: 0,
        markers: Markers { encoder: true, replay: true } };
    let ghost parent = Metadata::<u8> { node: Node::Pair(&left, &right),
        count: 2, fixed_count: 0, fixed_bytes: 0, minimum: 0,
        markers: Markers { encoder: false, replay: true } };
    proof {
        reveal_with_fuel(view, 3); reveal_with_fuel(valid, 3);
        reveal_with_fuel(count, 3); reveal_with_fuel(width, 3); reveal_with_fuel(minimum, 3);
        encoder_opacity_preserved(&parent, 0);
    }
}

}
