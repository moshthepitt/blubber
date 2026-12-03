//! Scalar domains, composed fixed values, and exact tagged partitions.

use crate::layout::fixed_width;
#[cfg(verus_only)]
use crate::layout::{descriptor_fields, descriptor_valid, width_spec};
use crate::LayoutHead;
use crate::{check_layout, fixed_region, Error, ErrorKind, Layout, Leaf, Result, Span, MAX_DEPTH};
use vstd::prelude::*;

verus! {

/// IEEE 754 binary32 canonical domain: rejects non-canonical NaNs (`0x7fc00000` only).
#[verifier::opaque]
pub open spec fn f32_bytes_valid(bytes: Seq<u8>) -> bool {
    bytes.len() == 4 && (
        !((bytes[3] == 0x7f || bytes[3] == 0xff)
            && bytes[2] >= 0x80
            && (bytes[2] > 0x80 || bytes[1] != 0 || bytes[0] != 0))
        || (bytes[3] == 0x7f && bytes[2] == 0xc0 && bytes[1] == 0 && bytes[0] == 0)
    )
}

/// Checks four little-endian bytes for IEEE 754 binary32 with canonical NaN.
#[inline(always)]
pub fn is_valid_f32_bytes(bytes: &[u8]) -> (result: bool)
    ensures result == f32_bytes_valid(bytes@),
    no_unwind
{
    proof { reveal(f32_bytes_valid); }
    if bytes.len() != 4 {
        return false;
    }
    let is_nan = (bytes[3] == 0x7f || bytes[3] == 0xff)
        && bytes[2] >= 0x80
        && (bytes[2] > 0x80 || bytes[1] != 0 || bytes[0] != 0);
    !is_nan || (bytes[3] == 0x7f && bytes[2] == 0xc0 && bytes[1] == 0 && bytes[0] == 0)
}

/// IEEE 754 binary64 canonical domain: rejects non-canonical NaNs (`0x7ff8000000000000` only).
#[verifier::opaque]
pub open spec fn f64_bytes_valid(bytes: Seq<u8>) -> bool {
    bytes.len() == 8 && (
        !((bytes[7] == 0x7f || bytes[7] == 0xff)
            && bytes[6] >= 0xf0
            && (bytes[6] > 0xf0 || bytes[5] != 0 || bytes[4] != 0
                || bytes[3] != 0 || bytes[2] != 0 || bytes[1] != 0 || bytes[0] != 0))
        || (bytes[7] == 0x7f && bytes[6] == 0xf8 && bytes[5] == 0 && bytes[4] == 0
            && bytes[3] == 0 && bytes[2] == 0 && bytes[1] == 0 && bytes[0] == 0)
    )
}

/// Checks eight little-endian bytes for IEEE 754 binary64 with canonical NaN.
#[inline(always)]
pub fn is_valid_f64_bytes(bytes: &[u8]) -> (result: bool)
    ensures result == f64_bytes_valid(bytes@),
    no_unwind
{
    proof { reveal(f64_bytes_valid); }
    if bytes.len() != 8 {
        return false;
    }
    let is_nan = (bytes[7] == 0x7f || bytes[7] == 0xff)
        && bytes[6] >= 0xf0
        && (bytes[6] > 0xf0 || bytes[5] != 0 || bytes[4] != 0
            || bytes[3] != 0 || bytes[2] != 0 || bytes[1] != 0 || bytes[0] != 0);
    !is_nan || (bytes[7] == 0x7f && bytes[6] == 0xf8 && bytes[5] == 0 && bytes[4] == 0
        && bytes[3] == 0 && bytes[2] == 0 && bytes[1] == 0 && bytes[0] == 0)
}

/// Domain validity of an exact fixed value, independently of metadata checking.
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
                Ok(partition) => if let Some((span, child)) = partition.payload {
                    fixed_value_valid(bytes.subrange(span.start as int, span.end as int),
                        child, (budget - 1) as nat)
                } else { true },
                Err(_) => false,
            },
            _ => false,
        }
}

/// Every remaining packed fixed child has valid bits in its exact region.
pub open spec fn fixed_fields_valid(
    bytes: Seq<u8>, fixed: Seq<crate::Field>, i: int, budget: nat,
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
                && fixed_value_valid(bytes.subrange(field.offset as int,
                    field.offset as int + width), field.layout, (budget - 1) as nat)
                && fixed_fields_valid(bytes, fixed, i + 1, budget),
            None => false,
        }
    }
}

/// Acceptance and rejection completeness for checked fixed scalar/struct values.
pub open spec fn fixed_valid_iff(result: Result<()>, bytes: Seq<u8>, layout: Layout) -> bool {
    result.is_ok() == (descriptor_valid(layout, MAX_DEPTH as nat)
        && fixed_value_valid(bytes, layout, MAX_DEPTH as nat))
}

spec fn fixed_domain_fault(error: Error, bytes: Seq<u8>) -> bool {
    match error {
        Error::Fault { kind: ErrorKind::InvalidBool, offset } =>
            offset < bytes.len() && bytes[offset as int] > 1,
        Error::Fault { kind: ErrorKind::InvalidFloat, offset } =>
            (offset + 4 <= bytes.len() && !f32_bytes_valid(bytes.subrange(offset as int, offset + 4)))
            || (offset + 8 <= bytes.len() && !f64_bytes_valid(bytes.subrange(offset as int, offset + 8))),
        Error::Fault { kind: ErrorKind::InvalidTag, offset } => offset < bytes.len(),
        _ => false,
    }
}

proof fn fixed_fault_rebase(error: Error, bytes: Seq<u8>, start: u32, end: u32)
    requires start <= end <= bytes.len() <= u32::MAX,
        fixed_domain_fault(error, bytes.subrange(start as int, end as int)),
    ensures fixed_domain_fault(crate::validation::absolute_fault(error, start as int), bytes),
        crate::error::fault_within(error, (end-start) as nat),
{
    let child = bytes.subrange(start as int, end as int);
    if let Error::Fault { kind: ErrorKind::InvalidFloat, offset } = error {
        if offset + 4 <= child.len() && !f32_bytes_valid(child.subrange(offset as int, offset + 4)) {
            assert(bytes.subrange(start + offset, start + offset + 4)
                =~= child.subrange(offset as int, offset + 4));
        } else {
            assert(bytes.subrange(start + offset, start + offset + 8)
                =~= child.subrange(offset as int, offset + 8));
        }
    }
}

#[cold]
#[inline(never)]
fn validate_float_leaf(bytes: &[u8], is_f64: bool) -> (result: Result<()>)
    requires
        !is_f64 ==> bytes.len() == 4,
        is_f64 ==> bytes.len() == 8,
    ensures
        !is_f64 ==> (result.is_ok() == f32_bytes_valid(bytes@)),
        is_f64 ==> (result.is_ok() == f64_bytes_valid(bytes@)),
        result.is_err() ==> result == Err(Error::Fault { kind: ErrorKind::InvalidFloat, offset: 0 }),
{
    if !is_f64 {
        if !is_valid_f32_bytes(bytes) {
            proof { assert(bytes@ =~= bytes@.subrange(0, 4)); }
            return Err(Error::new(ErrorKind::InvalidFloat, 0));
        }
    } else if !is_valid_f64_bytes(bytes) {
        proof { assert(bytes@ =~= bytes@.subrange(0, 8)); }
        return Err(Error::new(ErrorKind::InvalidFloat, 0));
    }
    Ok(())
}

// Metadata and the exact length have already been checked at the safe gateway.
// The decreasing node budget bounds recursion even for public descriptors.
fn validate_fixed_inner(bytes: &[u8], layout: &Layout, _budget: usize) -> (result: Result<()>)
    requires
        descriptor_valid(*layout, _budget as nat),
        bytes.len() <= u32::MAX,
        width_spec(*layout) == Some(bytes.len() as u32),
    ensures
        result.is_ok() == fixed_value_valid(bytes@, *layout, _budget as nat),
        result.is_err() && *layout == Layout::Leaf(Leaf::Bool)
            ==> result == Err(Error::Fault { kind: ErrorKind::InvalidBool, offset: 0 }),
        result.is_err() && *layout == Layout::Leaf(Leaf::F32) && bytes@.len() == 4
            ==> result == Err(Error::Fault { kind: ErrorKind::InvalidFloat, offset: 0 }),
        result.is_err() && *layout == Layout::Leaf(Leaf::F64) && bytes@.len() == 8
            ==> result == Err(Error::Fault { kind: ErrorKind::InvalidFloat, offset: 0 }),
        result.is_err() ==> fixed_domain_fault(result.unwrap_err(), bytes@),
    decreases _budget,
{
    proof { reveal(crate::layout_head::head_spec); }
    if let Layout::Flat {checked}=layout {
        return validate_fixed_flat(bytes,*checked,_budget);
    }
    match layout.head() {
        LayoutHead::Leaf(Leaf::Bool) => {
            if bytes[0] > 1 {
                return Err(Error::new(ErrorKind::InvalidBool, 0));
            }
        },
        LayoutHead::Leaf(leaf) => {
            if matches!(leaf, Leaf::F32 | Leaf::F64) {
                proof {
                    if matches!(leaf, Leaf::F32) {
                        assert(bytes@.subrange(0, 4) =~= bytes@);
                    } else {
                        assert(bytes@.subrange(0, 8) =~= bytes@);
                    }
                }
                validate_float_leaf(bytes, matches!(leaf, Leaf::F64))?;
            }
        },
        LayoutHead::Struct { fixed_bytes: _fixed_bytes, fixed, variable: _variable } => {
            proof {
                assert(_variable.view() =~= Seq::<crate::Field>::empty());
                assert(*layout != Layout::Leaf(Leaf::Bool));
                assert(*layout != Layout::Leaf(Leaf::F32));
                assert(*layout != Layout::Leaf(Leaf::F64));
            }
            let mut i = 0usize;
            let mut offset = 0u32;
            while i < fixed.len()
                invariant
                    i <= fixed.len(), _budget > 0,
                    *layout != Layout::Leaf(Leaf::Bool),
                    *layout != Layout::Leaf(Leaf::F32),
                    *layout != Layout::Leaf(Leaf::F64),
                    bytes.len() == _fixed_bytes,
                    fixed_value_valid(bytes@, *layout, _budget as nat)
                        == fixed_fields_valid(bytes@, fixed.view(), 0, _budget as nat),
                    descriptor_fields(fixed.view(), Seq::empty(), _fixed_bytes,
                        i as int, 0, offset as int, _budget as nat),
                    fixed_fields_valid(bytes@, fixed.view(), 0, _budget as nat)
                        == fixed_fields_valid(bytes@, fixed.view(), i as int, _budget as nat),
                decreases fixed.len() - i,
            {
                proof {
                    reveal_with_fuel(descriptor_fields, 2);
                    reveal_with_fuel(fixed_fields_valid, 2);
                }
                let field = &fixed.get(i);
                let width = match fixed_width(&field.layout) {
                    Some(width) => width,
                    None => { assert(false); return Err(ErrorKind::InvalidSchema.into()); },
                };
                let end = offset + width;
                // The packed metadata relation bounds this child's end by the
                // complete fixed extent; the proof below unfolds the suffix.
                proof { fixed_suffix_bound(fixed.view(), _fixed_bytes, i as int,
                    offset as int, _budget as nat); }
                let child = &bytes[offset as usize..end as usize];
                match validate_fixed_inner(child, &field.layout, _budget - 1) {
                    Ok(()) => {},
                    Err(error) => {
                        proof { fixed_fault_rebase(error, bytes@, offset, end); }
                        return Err(error.rebase(offset));
                    },
                }
                offset = end;
                i += 1;
            }
        },
        _ => { assert(false); return Err(ErrorKind::InvalidSchema.into()); },
    }
    Ok(())
}

// Flat roots carry only integer metadata through the recursive byte walk.
fn validate_fixed_flat(bytes: &[u8], checked: crate::CheckedLayout<'static>, _budget: usize)
    -> (result: Result<()>)
    requires descriptor_valid(Layout::Flat {checked}, _budget as nat),
        bytes.len() <= u32::MAX,
        width_spec(Layout::Flat {checked}) == Some(bytes.len() as u32),
    ensures result.is_ok() == fixed_value_valid(bytes@, Layout::Flat {checked}, _budget as nat),
        result.is_err() ==> fixed_domain_fault(result.unwrap_err(), bytes@),
    decreases _budget, 1int,
{
    checked.witness();
    proof {reveal(crate::layout_head::head_spec);}
    let tag=checked.header(0);
    if tag < 9 {
        if tag == 3 && bytes[0] > 1 {return Err(Error::new(ErrorKind::InvalidBool,0));}
        return Ok(());
    }
    if tag > 9 {
        if tag == 11 {
            return validate_fixed_enum(bytes, checked, _budget);
        }
        proof {
            crate::layout::certified_width(checked);
            if tag == 13 {
                assert(bytes@.subrange(0, 4) =~= bytes@);
            } else {
                assert(bytes@.subrange(0, 8) =~= bytes@);
            }
        }
        let ok = if tag == 13 {
            is_valid_f32_bytes(bytes)
        } else {
            is_valid_f64_bytes(bytes)
        };
        if !ok {
            return Err(Error::new(ErrorKind::InvalidFloat, 0));
        }
        return Ok(());
    }
    let _fixed_bytes=checked.header(1);
    let nf=checked.header(3) as usize;
    let ghost layout=Layout::Flat {checked};
    let ghost fixed=crate::Fields::Flat {layout:&checked,variable:false}.view();
    proof {
        assert(crate::Fields::Flat {layout:&checked,variable:true}.view() =~= Seq::<crate::Field>::empty());
    }
    let mut i=0usize;
    let mut offset=0u32;
    while i<nf
        invariant i<=nf, nf==fixed.len(), _budget>0,
            nf==checked.view()[checked.root_index()+3],
            checked.view()[checked.root_index()]==9,
            checked.view()[checked.root_index()+4]==0,
            fixed==(crate::Fields::Flat {layout:&checked,variable:false}).view(),
            _fixed_bytes==checked.view()[checked.root_index()+1],
            layout==(Layout::Flat {checked}),
            bytes.len()==_fixed_bytes,
            fixed_value_valid(bytes@,layout,_budget as nat)
                ==fixed_fields_valid(bytes@,fixed,0,_budget as nat),
            descriptor_fields(fixed,Seq::empty(),_fixed_bytes,i as int,0,offset as int,_budget as nat),
            fixed_fields_valid(bytes@,fixed,0,_budget as nat)
                ==fixed_fields_valid(bytes@,fixed,i as int,_budget as nat),
        decreases nf-i,
    {
        proof {
            reveal_with_fuel(descriptor_fields,2);
            reveal_with_fuel(fixed_fields_valid,2);
        }
        let (_,_field_offset,child)=checked.field(i,false);
        proof {crate::layout::certified_width(child);}
        let width=child.header(1);
        proof {
            assert(fixed[i as int].layout==Layout::Flat {checked:child});
            assert(_field_offset==offset);
            fixed_suffix_bound(fixed,_fixed_bytes,i as int,offset as int,_budget as nat);
        }
        let end=offset+width;
        match validate_fixed_flat(&bytes[offset as usize..end as usize],child,_budget-1) {
            Ok(())=>{},
            Err(error)=> {
                proof { fixed_fault_rebase(error, bytes@, offset, end); }
                return Err(error.rebase(offset));
            },
        }
        offset=end;
        i+=1;
    }
    Ok(())
}

#[cold]
#[inline(never)]
fn validate_fixed_enum(bytes: &[u8], checked: crate::CheckedLayout<'static>, budget: usize)
    -> (result: Result<()>)
    requires checked.view()[checked.root_index()] == 11,
        descriptor_valid(Layout::Flat { checked }, budget as nat),
        width_spec(Layout::Flat { checked }).is_some(),
    ensures
        result.is_ok() == fixed_value_valid(bytes@, Layout::Flat { checked }, budget as nat),
        result.is_err() ==> crate::error::fault_within(result.unwrap_err(), bytes@.len()),
        result.is_err() && width_spec(Layout::Flat { checked }).unwrap() == bytes@.len()
            ==> fixed_domain_fault(result.unwrap_err(), bytes@),
    decreases budget, 0int,
{
    let layout = Layout::Flat { checked };
    proof {
        reveal(crate::layout_head::head_spec);
        enum_partition_metadata(bytes@,layout,budget as nat);
    }
    let partition = partition_enum(bytes, &layout)?;
    if let Some((span, child)) = partition.payload {
        let Layout::Flat { checked: child } = child else {
            proof { assert(false); }
            return Err(ErrorKind::InvalidSchema.into());
        };
        let candidate = &bytes[span.start as usize..span.end as usize];
        if let Err(error) = validate_fixed_flat(candidate, child, budget-1) {
            proof { fixed_fault_rebase(error, bytes@, span.start, span.end); }
            return Err(error.rebase(span.start));
        }
    }
    Ok(())
}

/// A packed metadata suffix never extends past the complete fixed extent.
proof fn fixed_suffix_bound(
    fixed: Seq<crate::Field>, size: u32, i: int, offset: int, budget: nat,
)
    requires descriptor_fields(fixed, Seq::empty(), size, i, 0, offset, budget),
    ensures
        offset <= size,
        i < fixed.len() ==> offset + width_spec(fixed[i].layout).unwrap() <= size,
    decreases fixed.len() - i,
{
    reveal_with_fuel(descriptor_fields, 2);
    if i < fixed.len() {
        let width = width_spec(fixed[i].layout).unwrap();
        fixed_suffix_bound(fixed, size, i + 1, offset + width, budget);
    }
}

/// Checks the exact encoding and every leaf domain of a fixed-kind value.
///
/// Checks fixed kind and exact width, then visits packed fixed fields in wire order.
/// A fixed enum root checks its tag before its width. Domain faults report the
/// offset relative to `bytes`, including inside nested fixed structs and enums.
/// Traversal is bounded by [`MAX_DEPTH`] and uses no heap.
pub fn validate_fixed(bytes: &[u8], layout: &Layout) -> (result: Result<()>)
    ensures fixed_valid_iff(result, bytes@, *layout),
        result.is_err() && *layout == Layout::Leaf(Leaf::Bool) && bytes@.len() == 1
            ==> result == Err(Error::Fault { kind: ErrorKind::InvalidBool, offset: 0 }),
        result.is_err() && *layout == Layout::Leaf(Leaf::F32) && bytes@.len() == 4
            ==> result == Err(Error::Fault { kind: ErrorKind::InvalidFloat, offset: 0 }),
        result.is_err() && *layout == Layout::Leaf(Leaf::F64) && bytes@.len() == 8
            ==> result == Err(Error::Fault { kind: ErrorKind::InvalidFloat, offset: 0 }),
        result.is_err() ==> crate::error::fault_within(result.unwrap_err(), bytes@.len()),
{
    proof { reveal(crate::layout_head::head_spec); }
    if let Layout::Flat { checked } = layout {
        if checked.header(0) == 11 {
            checked.witness();
            proof {
                crate::layout::certified_descriptor(*checked, MAX_DEPTH as nat);
                crate::layout::certified_width(*checked);
            }
            if checked.header(1) == 0 { return Err(ErrorKind::InvalidSchema.into()); }
            return validate_fixed_enum(bytes, *checked, MAX_DEPTH);
        }
    }
    fixed_region(bytes, layout)?;
    validate_fixed_inner(bytes, layout, MAX_DEPTH)
}

/// Exact tag/extent shape of an option, excluding its active child's bit domain.
pub open spec fn option_shape(bytes: Seq<u8>, layout: Layout) -> bool {
    match layout.head() {
        LayoutHead::Option { value } => 1 <= bytes.len() <= u32::MAX
            && (if bytes[0] == 0 { bytes.len() == 1 }
                else { bytes[0] == 1 && match width_spec(value) {
                    Some(width) => bytes.len() == 1 + width,
                    None => true,
                } }),
        _ => false,
    }
}

/// Option partition iff valid metadata and exact tag/extent, with exact suffix.
pub open spec fn option_partition_iff(
    result: Result<Option<Span>>, bytes: Seq<u8>, layout: Layout,
) -> bool {
    let valid = descriptor_valid(layout, MAX_DEPTH as nat) && option_shape(bytes, layout);
    match result {
        Ok(payload) => valid && payload == if bytes[0] == 0 { None }
            else { Some(Span { start: 1, end: bytes.len() as u32 }) },
        Err(_) => !valid,
    }
}

/// Option admission in the order used by variant resolution.
pub open spec fn option_partition(bytes: Seq<u8>, layout: Layout) -> Result<Option<Span>> {
    if !descriptor_valid(layout, MAX_DEPTH as nat) || !(layout.head() is Option) {
        Err(Error::Fault { kind: ErrorKind::InvalidSchema, offset: Error::NO_OFFSET })
    } else if bytes.len() > u32::MAX {
        Err(Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: Error::NO_OFFSET })
    } else if bytes.len() == 0 {
        Err(Error::Fault { kind: ErrorKind::Truncated, offset: 0 })
    } else if bytes[0] == 0 {
        tagged_extent(bytes.len() as int, false, None)
    } else if bytes[0] == 1 {
        tagged_extent(bytes.len() as int, true, match layout.head() { LayoutHead::Option { value } => width_spec(value), _ => None })
    } else {
        Err(Error::Fault { kind: ErrorKind::InvalidTag, offset: 0 })
    }
}

/// The exact payload of an admitted tag, before validating the child bytes.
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

/// Unit and payload tags partition an entire region into tag and exact suffix.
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

#[inline(always)]
fn tagged_payload(len: usize, present: bool, width: Option<u32>) -> (result: Result<Option<Span>>)
    requires 1 <= len <= u32::MAX,
    ensures result == tagged_extent(len as int, present, width),
{
    if !present {
        if len != 1 { return Err(Error::new(ErrorKind::InvalidBoundary, 1)); }
        return Ok(None);
    }
    if let Some(width) = width {
        let expected = match width.checked_add(1) {
            Some(expected) => expected,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        };
        if len - 1 < width as usize {
            return Err(Error::new(ErrorKind::Truncated, 1));
        }
        if len - 1 != width as usize {
            return Err(Error::new(ErrorKind::InvalidBoundary, expected));
        }
    }
    Ok(Some(Span { start: 1, end: len as u32 }))
}

/// Checks an option's tag and returns its exact active payload, if present.
///
/// Metadata is checked first, then wire-length overflow, a missing tag, the tag
/// domain, and exact extent. None is exactly `[0]`. Some consumes the complete
/// suffix and checks its width when the child has fixed kind. An empty variable
/// payload is allowed here. Child domains and variable structure are checked by
/// their own validators. Faults identify the tag at zero, trailing None bytes
/// at one, or a fixed payload's length fault rebased by one.
pub fn partition_option(bytes: &[u8], layout: &Layout) -> (result: Result<Option<Span>>)
    ensures option_partition_iff(result, bytes@, *layout),
        result == option_partition(bytes@, *layout),
        result.is_err() ==> crate::error::fault_within(result.unwrap_err(), bytes@.len()),
{
    check_layout(layout, MAX_DEPTH)?;
    let value = if let Layout::Flat { checked } = layout {
        proof { reveal(crate::layout_head::head_spec); }
        if checked.header(0) != 6 { return Err(ErrorKind::InvalidSchema.into()); }
        Layout::Flat { checked: checked.only_child() }
    } else { match layout.head() {
        LayoutHead::Option { value } => value,
        _ => return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET)),
    }};
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if bytes.is_empty() {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    let result = match bytes[0] {
        0 => tagged_payload(bytes.len(), false, None),
        1 => tagged_payload(bytes.len(), true, fixed_width(&value)),
        _ => Err(Error::new(ErrorKind::InvalidTag, 0)),
    };
    proof {
        if bytes@[0] == 0 { tagged_value_extent(bytes@.len() as int, false, None); }
        if bytes@[0] == 1 { tagged_value_extent(bytes@.len() as int, true, width_spec(value)); }
    }
    result
}

/// A declared enum tag and its optional payload in the exact input region.
#[derive(Clone, Copy, Debug)]
pub struct EnumPartition {
    /// The admitted wire tag byte.
    pub tag: u8,
    /// Exact payload span and certified child descriptor, if present.
    pub payload: Option<(Span, Layout)>,
}

/// Child selected by a certified variant record.
pub open spec fn enum_variant_child(checked: crate::CheckedLayout<'static>, i: int) -> Option<Layout> {
    let w = checked.view();
    let at = w[checked.root_index()+5] + 8*i;
    if w[at+2] == 1 { Some(Layout::Flat { checked: checked.retarget(w[at+3] as int) }) }
    else { None }
}

/// Enum admission with exact diagnostics in their evaluation order.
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
            let i = crate::flat_layout::variant_index(checked.view(), checked.root_index(), bytes[0], 0);
            if i >= checked.view()[checked.root_index()+3] {
                Err(Error::Fault { kind: ErrorKind::InvalidTag, offset: 0 })
            } else {
                let child = enum_variant_child(*checked, i);
                let width = if child.is_some() { width_spec(child.unwrap()) } else { None };
                match tagged_extent(bytes.len() as int, child.is_some(), width) {
                    Ok(span) => Ok(EnumPartition { tag: bytes[0], payload: if child.is_some() {
                        Some((span.unwrap(), child.unwrap()))
                    } else { None }}),
                    Err(error) => Err(error),
                }
            }
        }
    } else {
        Err(Error::Fault { kind: ErrorKind::InvalidSchema, offset: Error::NO_OFFSET })
    }
}

/// A successful enum dispatch selects a contained suffix with a smaller layout depth.
pub proof fn enum_partition_metadata(bytes: Seq<u8>, layout: Layout, budget: nat)
    requires descriptor_valid(layout, budget), matches!(layout.head(), LayoutHead::Enum { .. }),
    ensures ({
        match enum_partition(bytes, layout) {
            Ok(partition) => {
                &&& 1 <= bytes.len() <= u32::MAX
                &&& partition.tag == bytes[0]
                &&& (width_spec(layout).is_some() ==> width_spec(layout).unwrap() == bytes.len())
                &&& if let Some((span, child)) = partition.payload {
                    &&& span.start == 1 && span.end == bytes.len()
                    &&& budget > 1 && matches!(child, Layout::Flat { .. })
                    &&& descriptor_valid(child, (budget-1) as nat)
                    &&& (width_spec(layout).is_some()
                        ==> width_spec(child) == Some((span.end - span.start) as u32))
                } else { bytes.len() == 1 }
            },
            Err(error) => width_spec(layout).is_some() && width_spec(layout).unwrap() == bytes.len()
                ==> error == (Error::Fault { kind: ErrorKind::InvalidTag, offset: 0 }),
        }
    }),
{
    reveal(enum_partition);
    reveal(crate::layout_head::head_spec);
    reveal(crate::layout::enum_certificate);
    if let LayoutHead::Enum { layout: checked } = layout.head() {
        let w = checked.view();
        let r = checked.root_index();
        checked.metadata();
        crate::layout::certified_descriptor(*checked, MAX_DEPTH as nat);
        crate::layout::certified_width(*checked);
        reveal(crate::flat_layout::enum_node_valid);
        let i = crate::flat_layout::variant_index(w, r, bytes[0], 0);
        if 0 < bytes.len() <= u32::MAX && i < w[r+3] {
            variant_index_lower_bound(w, r, bytes[0], 0);
            checked.variant_metadata(i);
            let at = w[r+5] + 8*i;
            let child = enum_variant_child(*checked,i);
            let width = if let Some(Layout::Flat { checked: child }) = child {
                crate::layout::certified_descriptor(child, (budget-1) as nat);
                crate::layout::certified_width(child);
                width_spec(Layout::Flat { checked: child })
            } else { None };
            tagged_value_extent(bytes.len() as int, child.is_some(), width);
        }
    }
}

proof fn variant_index_lower_bound(words: Seq<u32>, root: int, tag: u8, i: int)
    ensures i <= crate::flat_layout::variant_index(words, root, tag, i),
    decreases words[root+3] - i,
{
    reveal_with_fuel(crate::flat_layout::variant_index, 2);
    if i < words[root+3] && words[words[root+5] + 8*i + 1] != tag {
        variant_index_lower_bound(words, root, tag, i+1);
    }
}

#[verifier::spinoff_prover]
proof fn enum_partition_witness()
{
    let checked = crate::flat_layout::enum_checked_fixture();
    let layout = Layout::Flat { checked };
    crate::layout::certified_descriptor(checked, 2);
    reveal(crate::layout_head::head_spec);
    reveal(enum_partition);
    reveal_with_fuel(crate::flat_layout::variant_index, 2);
    let exact = seq![7u8, 1];
    enum_partition_metadata(exact, layout, 2);
    assert(enum_partition(exact, layout).is_ok());
    assert(enum_partition(seq![99u8], layout)
        == Err(Error::Fault { kind: ErrorKind::InvalidTag, offset: 0 }));
    assert(enum_partition(seq![7u8], layout)
        == Err(Error::Fault { kind: ErrorKind::Truncated, offset: 1 }));
}

/// Checks an enum's tag and immediate extent. Child contents remain unvalidated.
///
/// Checks enum metadata, the wire length, and the tag before looking at the
/// active variant's extent. Unit variants occupy one byte. A payload gets the
/// exact suffix after the tag and must match its child's width for fixed kind.
#[cold]
#[inline(never)]
pub fn partition_enum(bytes: &[u8], layout: &Layout) -> (result: Result<EnumPartition>)
    ensures result == enum_partition(bytes@, *layout),
        result.is_err() ==> crate::error::fault_within(result.unwrap_err(), bytes@.len()),
        result.is_ok() ==> descriptor_valid(*layout, MAX_DEPTH as nat) && layout.head() is Enum,
{
    let (partition, _) = partition_enum_indexed(bytes, layout)?;
    Ok(partition)
}

pub(crate) open spec fn enum_ordinal(checked: crate::CheckedLayout<'static>, tag: u8) -> int {
    crate::flat_layout::variant_index(checked.view(), checked.root_index(), tag, 0)
}

#[inline(never)]
pub(crate) fn partition_enum_indexed(bytes: &[u8], layout: &Layout)
    -> (result: Result<(EnumPartition, u32)>)
    ensures (match result { Ok((partition, _)) => Ok(partition), Err(error) => Err(error) }) == enum_partition(bytes@, *layout),
        result.is_err() ==> crate::error::fault_within(result.unwrap_err(), bytes@.len()),
        result.is_ok() ==> descriptor_valid(*layout, MAX_DEPTH as nat) && layout.head() is Enum,
        result.is_ok() ==> match layout.head() {
            LayoutHead::Enum { layout: checked } => {
                let (partition, ordinal) = result.unwrap();
                &&& ordinal == enum_ordinal(*checked, partition.tag)
                &&& ordinal < checked.view()[checked.root_index()+3]
                &&& partition.tag == bytes@[0]
            },
            _ => false,
        },
{
    reveal(enum_partition);
    proof { reveal(crate::layout_head::head_spec); }
    check_layout(layout, MAX_DEPTH)?;
    let checked = match layout {
        Layout::Flat { checked } if checked.header(0) == 11 => *checked,
        _ => return Err(ErrorKind::InvalidSchema.into()),
    };
    if bytes.len() > u32::MAX as usize {
        return Err(ErrorKind::ArithmeticOverflow.into());
    }
    if bytes.is_empty() {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    let tag = bytes[0];
    let Some(at) = checked.find_variant(tag) else {
        return Err(Error::new(ErrorKind::InvalidTag, 0));
    };
    let ghost i = crate::flat_layout::variant_index(checked.view(), checked.root_index(), tag, 0);
    let child = checked.variant_child(at, Ghost(i));
    let width = match child {
        Some(child) => crate::layout::flat_fixed_width(child),
        None => None,
    };
    proof { tagged_value_extent(bytes@.len() as int, child.is_some(), width); }
    let span = tagged_payload(bytes.len(), child.is_some(), width)?;
    let payload = match (span, child) {
        (Some(span), Some(checked)) => Some((span, Layout::Flat { checked })),
        _ => None,
    };
    let ordinal = ((at - checked.header(5) as usize) / 8) as u32;
    Ok((EnumPartition { tag, payload }, ordinal))
}

/// Mutable projection checks source tag and extent before comparing the expected tag.
pub open spec fn enum_projection(bytes: Seq<u8>, layout: Layout, expected: u8) -> Result<(Span, Layout)> {
    match enum_partition(bytes, layout) {
        Err(error) => Err(error),
        Ok(p) if p.tag != expected => Err(Error::Fault {
            kind: ErrorKind::WrongVariant, offset: Error::NO_OFFSET,
        }),
        Ok(p) => match p.payload {
            Some(payload) => Ok(payload),
            None => Err(Error::Fault { kind: ErrorKind::MissingValue, offset: Error::NO_OFFSET }),
        },
    }
}

/// Admits a named enum variant and returns only its payload coordinates.
#[doc(hidden)]
#[inline(never)]
pub fn project_enum_payload(bytes: &[u8], layout: &Layout, expected: u8) -> (result: Result<(Span, Layout)>)
    ensures result == enum_projection(bytes@, *layout, expected),
        result.is_ok() ==> result.unwrap().0 == (Span { start: 1, end: bytes@.len() as u32 })
            && bytes@.len() <= u32::MAX && bytes@[0] == expected,
{
    let partition = partition_enum(bytes, layout)?;
    if partition.tag != expected { return Err(ErrorKind::WrongVariant.into()); }
    proof { enum_partition_metadata(bytes@, *layout, MAX_DEPTH as nat); }
    partition.payload.ok_or(Error::new(ErrorKind::MissingValue, Error::NO_OFFSET))
}

/// Replacing an admitted payload while retaining its tag selects the same child.
pub(crate) proof fn enum_payload_replacement(before: Seq<u8>, after: Seq<u8>,
    layout: Layout, child: Layout)
    requires layout.head() is Enum, descriptor_valid(layout, MAX_DEPTH as nat),
        enum_partition(before, layout).is_ok(),
        enum_partition(before, layout).unwrap().payload.is_some(),
        enum_partition(before, layout).unwrap().payload.unwrap().1 == child,
        1 <= after.len() <= u32::MAX, after[0] == before[0],
        width_spec(child).is_some() ==> after.len() == 1 + width_spec(child).unwrap(),
    ensures enum_partition(after, layout) == Ok(EnumPartition {
        tag: before[0], payload: Some((Span { start: 1, end: after.len() as u32 }, child)),
    }),
        width_spec(layout).is_some() ==> width_spec(layout).unwrap() == after.len(),
{
    enum_partition_metadata(before, layout, MAX_DEPTH as nat);
    reveal(enum_partition);
}

/// Mutable projection contains its payload and preserves source-fault precedence.
proof fn enum_projection_contract(bytes: Seq<u8>, layout: Layout, tag: u8)
    requires layout.head() is Enum, descriptor_valid(layout, MAX_DEPTH as nat),
    ensures match enum_partition(bytes, layout) {
        Err(error) => enum_projection(bytes, layout, tag) == Err(error),
        Ok(p) if p.tag != tag => enum_projection(bytes, layout, tag) == Err(Error::Fault {
            kind: ErrorKind::WrongVariant, offset: Error::NO_OFFSET,
        }),
        Ok(p) => p.payload.is_some() ==> {
            let (span, child) = p.payload.unwrap();
            &&& enum_projection(bytes, layout, tag) == Ok((span, child))
            &&& span.start == 1 && span.end == bytes.len()
            &&& bytes[0] == tag
        },
    },
{
    enum_partition_metadata(bytes, layout, MAX_DEPTH as nat);
}

proof fn enum_edit_witness()
{
    let checked = crate::flat_layout::enum_checked_fixture();
    let layout = Layout::Flat { checked };
    let before = seq![7u8, 1];
    let after = seq![7u8, 0];
    reveal(crate::layout_head::head_spec);
    reveal(enum_partition);
    reveal_with_fuel(crate::flat_layout::variant_index, 2);
    crate::layout::certified_descriptor(checked, MAX_DEPTH as nat);
    checked.variant_metadata(0);
    let child = enum_variant_child(checked, 0).unwrap();
    crate::layout::certified_width(checked.retarget(0));
    enum_projection_contract(before, layout, 7);
    enum_projection_contract(before, layout, 99);
    enum_projection_contract(seq![7u8], layout, 99);
    enum_projection_contract(seq![99u8], layout, 7);
    enum_payload_replacement(before, after, layout, child);
}

/// Float domain predicate matches `fixed_value_valid` for `f32` and `f64` leaves.
pub proof fn float_domain_valid(bytes: Seq<u8>, layout: Layout)
    requires layout == Layout::Leaf(Leaf::F32) || layout == Layout::Leaf(Leaf::F64),
    ensures
        layout == Layout::Leaf(Leaf::F32)
            ==> fixed_value_valid(bytes, layout, MAX_DEPTH as nat) == f32_bytes_valid(bytes),
        layout == Layout::Leaf(Leaf::F64)
            ==> fixed_value_valid(bytes, layout, MAX_DEPTH as nat) == f64_bytes_valid(bytes),
{
    reveal(crate::layout_head::head_spec);
    reveal(f32_bytes_valid);
    reveal(f64_bytes_valid);
}

#[verifier::spinoff_prover]
proof fn float_domain_witness()
{
    reveal(f32_bytes_valid);
    reveal(f64_bytes_valid);
    let f32_layout = Layout::Leaf(Leaf::F32);
    let f64_layout = Layout::Leaf(Leaf::F64);
    let canon32 = seq![0u8, 0, 0xc0, 0x7f];
    let bad32 = seq![1u8, 0, 0xc0, 0x7f];
    let canon64 = seq![0u8, 0, 0, 0, 0, 0, 0xf8, 0x7f];
    let bad64 = seq![1u8, 0, 0, 0, 0, 0, 0xf8, 0x7f];
    float_domain_valid(canon32, f32_layout);
    float_domain_valid(bad32, f32_layout);
    float_domain_valid(canon64, f64_layout);
    float_domain_valid(bad64, f64_layout);
    assert(f32_bytes_valid(canon32));
    assert(!f32_bytes_valid(bad32));
    assert(f64_bytes_valid(canon64));
    assert(!f64_bytes_valid(bad64));
}

}
