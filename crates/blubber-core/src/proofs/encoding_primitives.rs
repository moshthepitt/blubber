//! Verus proofs and executable non-vacuity witnesses for primitive, UTF-8, and option encoders.

use crate::encode::primitives::{
    self as prim, bool_bytes, boolean, bytes, compare_array, encode_frame, encode_option,
    encode_pair, encoder_key_canonical, encoder_key_order, encoder_leaf_valid,
    encoder_primitive_measure_pure, encoder_source_frame, encoder_string_valid,
    encoder_trait_composition, measure_twice, option_bytes, tagged_trusted, text, unsigned, Array,
    Encoder,
};
use crate::encode::product::Source;
use crate::{Layout, MAX_DEPTH};
use vstd::prelude::*;
use vstd::utf8::*;

verus! {

/// One standard UTF-8 scalar satisfies the independent weighted-byte relation.
pub proof fn scalar_bridge(bytes: Seq<u8>)
    requires bytes.len() > 0, valid_utf8(bytes),
    ensures
        length_of_first_scalar(bytes) == crate::utf8::scalar_width(bytes[0]),
        crate::utf8::scalar_width(bytes[0]) <= bytes.len(),
        crate::utf8::scalar_encoding(bytes, 0, crate::utf8::scalar_width(bytes[0])),
{
    reveal_with_fuel(valid_utf8, 2);
    let a = bytes[0];
    if a <= 0x7f {
    } else if a <= 0xdf {
        let b = bytes[1];
        assert(0xc0 <= a <= 0xdf && 0x80 <= b <= 0xbf);
        assert(codepoint_width_2(a, b) == 64u32 * (a as u32 - 0xc0) + (b as u32 - 0x80))
            by(bit_vector)
            requires 0xc0u8 <= a <= 0xdfu8, 0x80u8 <= b <= 0xbfu8;
    } else if a <= 0xef {
        let b = bytes[1]; let c = bytes[2];
        assert(0xe0 <= a <= 0xef && 0x80 <= b <= 0xbf && 0x80 <= c <= 0xbf);
        assert(codepoint_width_3(a, b, c) == 4096u32 * (a as u32 - 0xe0)
            + 64u32 * (b as u32 - 0x80) + (c as u32 - 0x80))
            by(bit_vector)
            requires 0xe0u8 <= a <= 0xefu8, 0x80u8 <= b <= 0xbfu8, 0x80u8 <= c <= 0xbfu8;
    } else {
        let b = bytes[1]; let c = bytes[2]; let d = bytes[3];
        assert(0xf0 <= a <= 0xf7 && 0x80 <= b <= 0xbf && 0x80 <= c <= 0xbf && 0x80 <= d <= 0xbf);
        assert(codepoint_width_4(a, b, c, d) == 262144u32 * (a as u32 - 0xf0)
            + 4096u32 * (b as u32 - 0x80) + 64u32 * (c as u32 - 0x80) + (d as u32 - 0x80))
            by(bit_vector)
            requires 0xf0u8 <= a <= 0xf7u8, 0x80u8 <= b <= 0xbfu8,
                0x80u8 <= c <= 0xbfu8, 0x80u8 <= d <= 0xbfu8;
    }
}

/// Induct over every scalar in an arbitrary suffix of a Rust byte string.
pub proof fn string_bridge(bytes: Seq<u8>, at: int)
    requires 0 <= at <= bytes.len(), valid_utf8(bytes.subrange(at, bytes.len() as int)),
    ensures crate::utf8::utf8_valid(bytes, at),
    decreases bytes.len() - at,
{
    if at < bytes.len() {
        let suffix = bytes.subrange(at, bytes.len() as int);
        scalar_bridge(suffix);
        let end = at + crate::utf8::scalar_width(bytes[at]);
        assert(crate::utf8::scalar_encoding(bytes, at, end));
        assert(pop_first_scalar(suffix) =~= bytes.subrange(end, bytes.len() as int));
        string_bridge(bytes, end);
    }
    reveal_with_fuel(crate::utf8::utf8_valid, 2);
}

/// Exact generic optional encoding establishes the independent schema relation.
pub proof fn encoder_option_valid<S: Source>(
    source: Option<&S>, child: Layout, after: Seq<u8>, budget: nat,
)
    requires tagged_trusted(source), after == option_bytes(source), after.len() <= u32::MAX,
        1 < budget <= MAX_DEPTH,
        crate::layout::descriptor_valid(child, (budget - 1) as nat),
        match source { None => true, Some(value) => value.layout() == child
            && crate::validation::schema_valid(value.bytes(), child, (budget - 1) as nat, true) },
    ensures crate::validation::schema_valid(after, Layout::Option { value: &child }, budget, true),
{
    reveal(crate::layout_head::head_spec);
    reveal_with_fuel(crate::validation::children_valid, 3);
    let layout = Layout::Option { value: &child };
    assert(crate::layout::descriptor_valid(layout, budget));
    crate::encoding_metadata::descriptor_budget(child, (budget - 1) as nat, (MAX_DEPTH - 1) as nat);
    assert(crate::layout::descriptor_valid(layout, MAX_DEPTH as nat));
    if let Some(value) = source {
        assert(after.subrange(1, after.len() as int) =~= value.bytes());
        assert(crate::validation::local_valid(value.bytes(), child, true));
        match child.head() {
            crate::LayoutHead::Leaf(_) => {},
            crate::LayoutHead::Struct { .. } => {},
            crate::LayoutHead::FixedOption { .. } => {},
            _ => {},
        }
        assert(crate::layout::width_spec(child).is_some() ==>
            value.bytes().len() == crate::layout::width_spec(child).unwrap());
        assert(crate::leaves::option_shape(after, layout));
        assert(crate::validation::child_valid(after, layout, 0, (budget - 1) as nat, true));
        assert(crate::validation::child_count(after, layout) == 1);
        reveal_with_fuel(crate::validation::children_valid, 2);
        assert(crate::validation::children_valid(after, layout, 0, (budget - 1) as nat, true));
    } else {
        assert(after == seq![0u8]);
        assert(crate::validation::child_count(after, layout) == 0);
        reveal_with_fuel(crate::validation::children_valid, 1);
        assert(crate::validation::children_valid(after, layout, 0, (budget - 1) as nat, true));
    }
    assert(crate::validation::local_valid(after, layout, true));
}

/// Discharges repeated measurements for every library composition operation.
pub(crate) fn constructors_measure_pure<
    S: crate::encode::product::Source,
    F: crate::encode::product::Fields,
    E: crate::encode::list::Elements,
    M: crate::encode::map::Entries,
>(
    child: &S, fields: &F, elements: &E, entries: &M,
    total: u32, indexed: bool, stride: Option<u32>, key: u32, fixed: Option<u32>,
)
    requires child.trusted_input(), fields.trusted_input(), elements.trusted_input(), entries.trusted_input(),
        stride.is_some() ==> !indexed && crate::encode::list::uniform(elements.items(), stride),
    ensures true,
    no_unwind
{
    let a = child.measure(); let b = child.measure(); assert(a == b);
    let a = prim::measure_option(Some(child)); let b = prim::measure_option(Some(child)); assert(a == b);
    let a = crate::encode::product::measure_fields(fields, total);
    let b = crate::encode::product::measure_fields(fields, total); assert(a == b);
    let a = crate::encode::list::measure(elements, indexed, stride);
    let b = crate::encode::list::measure(elements, indexed, stride); assert(a == b);
    let a = crate::encode::map::measure(entries, key, indexed, fixed);
    let b = crate::encode::map::measure(entries, key, indexed, fixed); assert(a == b);
}

/// Concrete no-premise check of generic composition, including an empty child.
pub(crate) fn composition_witness()
    ensures true,
{
    let left = bytes(&[]);
    let right = bytes(&[3, 5]);
    let mut destination = [19; 2];
    encode_pair(&left, &right, &mut destination);
    proof {
        assert(destination@.subrange(0, left.bytes().len() as int) =~= left.bytes());
        assert(destination@.subrange(left.bytes().len() as int,
            destination.len() as int) =~= right.bytes());
        encoder_trait_composition(&left, &right, destination@);
    }
    assert(destination@ == seq![3u8, 5u8]);
}

/// Concrete no-premise check of a nonempty source and two surrounding frames.
pub(crate) fn frame_witness()
    ensures true,
{
    let source = bytes(&[3, 5]);
    let mut destination = [19; 4];
    encode_frame(&source, &mut destination, 1);
    proof {
        assert(destination@ =~= seq![19u8, 19, 19, 19].subrange(0, 1) + source.bytes()
            + seq![19u8, 19, 19, 19].subrange(3, 4));
        encoder_source_frame(&source, seq![19u8, 19, 19, 19], destination@, 1);
    }
    assert(destination@ == seq![19u8, 3u8, 5u8, 19u8]);
}

/// Concrete leaf-validity witness through the actual array encoder.
pub(crate) fn leaf_witness()
    ensures true,
{
    let source = [255u8, 3]; let value = unsigned(&source);
    let mut output = [19u8; 2];
    Encoder::encode(&value, &mut output);
    proof { encoder_leaf_valid(&value, output@, 1); }
    assert(output@ == seq![255u8, 3]);
}

/// Concrete key-domain and injectivity witness with both Boolean values.
pub(crate) fn canonical_witness()
    ensures true,
{
    let a = bool_bytes(false); let b = bool_bytes(true);
    let left = boolean(&a); let right = boolean(&b);
    proof { encoder_key_canonical(&left, &right, Encoder::bytes(&left), Encoder::bytes(&right)); }
    assert(Encoder::bytes(&left) != Encoder::bytes(&right));
}

/// Concrete first-difference witness for the unbounded ordering theorem.
pub(crate) fn order_witness()
    ensures true,
{
    let a = [3u8, 5]; let b = [3u8, 7];
    let order = compare_array(&a, &b);
    proof { encoder_key_order(a@, b@, 1, core::cmp::Ordering::Less); }
    assert(order == core::cmp::Ordering::Less);
}

/// Concrete pure measurement witness, including an empty string.
pub(crate) fn measure_witness()
    ensures true,
{
    proof { reveal_strlit(""); }
    let source = text(""); let _first = Encoder::measure(&source); let second = measure_twice(&source);
    proof { encoder_primitive_measure_pure(Encoder::bytes(&source), _first, second); }
    assert(second == 0);
}

/// Concrete multibyte string witness through the actual text encoder.
pub(crate) fn string_witness()
    ensures true,
{
    proof { reveal_strlit("\u{80}"); }
    let value = text("\u{80}"); let mut output = [19u8; 2];
    proof {
        reveal_with_fuel(vstd::utf8::encode_utf8, 3);
        assert(Encoder::bytes(&value).len() == 2);
    }
    Encoder::encode(&value, &mut output);
    proof { encoder_string_valid(&value, output@, 1); }
}

/// Present and absent cases use actual primitive sources and the generic writer.
pub(crate) fn option_witness()
    ensures true,
{
    proof { reveal(crate::layout_head::head_spec); }
    let child = boolean(&[1]);
    let mut present = [19u8; 2];
    encode_option(Some(&child), &mut present);
    proof {
        encoder_leaf_valid(&child, Encoder::bytes(&child), 1);
        encoder_option_valid(Some(&child), child.layout(), present@, 2);
    }
    let mut absent = [19u8; 1];
    encode_option::<Array<'_, 1>>(None, &mut absent);
    proof { encoder_option_valid::<Array<'_, 1>>(None, child.layout(), absent@, 2); }
    assert(present@ == seq![1u8, 1u8] && absent@ == seq![0u8]);
}

}
