//! Verified primitive, UTF-8, tagged, and optional Format 1 encoders.
//!
//! Theorems start at well-typed projected input satisfying `trusted_input`.
//! Library implementations verify their contracts; derive projection glue and
//! handwritten true markers are trusted implementer premises.

use crate::{checked_delta, Result};
#[cfg(verus_only)]
use crate::{Layout, Leaf, MAX_DEPTH};
use vstd::prelude::*;
#[cfg(verus_only)]
use vstd::string::StringSliceAdditionalSpecFns;

pub(crate) mod private {
    vstd::prelude::verus! {
        /// Keeps executable encoder implementations in the library.
        pub trait Sealed {}
    }
}

mod source_impls {
    use super::{Array, Text};
    use crate::encode::product::Source;
    #[cfg(verus_only)]
    use crate::Layout;
    use crate::Result;
    use vstd::prelude::*;

    verus! {
        impl<'a, const N: usize> Source for Array<'a, N> {
            open spec fn trusted_input(&self) -> bool {
                super::Encoder::bytes(self).len() <= u32::MAX && super::Encoder::trusted_input(self)
            }
            open spec fn bytes(&self) -> Seq<u8> { super::Encoder::bytes(self) }
            open spec fn measurement(&self) -> Result<u32> { Ok(self.bytes().len() as u32) }
            open spec fn fixed(&self) -> bool { true }
            open spec fn layout(&self) -> Layout { Layout::Leaf(self.kind()) }

            #[inline(always)]
            fn is_fixed(&self) -> (result: bool)
                ensures result == self.fixed(),
            { true }

            #[inline(always)]
            fn measure(&self) -> (result: Result<u32>)
                ensures result.is_ok() == (self.bytes().len() <= u32::MAX),
                    result.is_ok() ==> result.unwrap() == self.bytes().len(),
            {
                let size = super::Encoder::measure(self);
                assert(size == super::Encoder::bytes(self).len());
                Ok(size as u32)
            }

            #[inline(always)]
            fn encode(&self, destination: &mut [u8])
                ensures final(destination)@ == self.bytes(),
            { super::Encoder::encode(self, destination); }
        }

        impl<'a> Source for Text<'a> {
            open spec fn trusted_input(&self) -> bool {
                super::Encoder::trusted_input(self) && super::Encoder::bytes(self).len() <= u32::MAX
            }
            open spec fn bytes(&self) -> Seq<u8> { super::Encoder::bytes(self) }
            open spec fn measurement(&self) -> Result<u32> { Ok(self.bytes().len() as u32) }
            open spec fn fixed(&self) -> bool { false }
            open spec fn layout(&self) -> Layout { Layout::Str }

            #[inline(always)]
            fn is_fixed(&self) -> (result: bool)
                ensures result == self.fixed(),
            { false }

            #[inline(always)]
            fn measure(&self) -> (result: Result<u32>)
                ensures result.is_ok() == (self.bytes().len() <= u32::MAX),
                    result.is_ok() ==> result.unwrap() == self.bytes().len(),
            {
                let size = super::Encoder::measure(self);
                Ok(size as u32)
            }

            #[inline(always)]
            fn encode(&self, destination: &mut [u8])
                ensures final(destination)@ == self.bytes(),
            { super::Encoder::encode(self, destination); }
        }
    }
}

verus! {

// ============================================================================
// Generic borrowed Encoder contract & raw byte slice encoder
// ============================================================================

/// Library-only source operations, with exact output and immutable source views.
pub trait Encoder: private::Sealed {
    /// Whether trusted projection and true-marker input contracts hold.
    spec fn trusted_input(&self) -> bool;

    /// Abstract output determined by the borrowed source.
    spec fn bytes(&self) -> Seq<u8>;

    /// Reports the exact output extent for a source satisfying its input contract.
    fn measure(&self) -> (n: usize)
        requires self.trusted_input(),
        ensures n == self.bytes().len(),
        no_unwind;

    /// Writes an exact destination using only shared source loans.
    ///
    /// # Panics
    /// The source must satisfy its input contract and the destination length
    /// must equal the measured extent. Violating those preconditions may panic.
    fn encode(&self, destination: &mut [u8])
        requires self.trusted_input(), old(destination).len() == self.bytes().len(),
        ensures final(destination)@ == self.bytes(),
        no_unwind;
}

/// Immutable borrowed bytes accepted by the generic encoder drivers.
pub struct Bytes<'a> {
    source: &'a [u8],
}

impl<'a> private::Sealed for Bytes<'a> {}

impl<'a> Encoder for Bytes<'a> {
    open spec fn trusted_input(&self) -> bool { true }
    closed spec fn bytes(&self) -> Seq<u8> { self.source@ }

    #[inline(always)]
    fn measure(&self) -> (n: usize)
        ensures n == self.bytes().len(),
    { self.source.len() }

    #[inline(always)]
    fn encode(&self, destination: &mut [u8])
        ensures final(destination)@ == self.bytes(),
    {
        encode_bytes(self.source, destination);
    }
}

/// Borrows source data without allocating a shadow representation.
pub fn bytes(source: &[u8]) -> (value: Bytes<'_>)
    ensures value.bytes() == source@, value.trusted_input(),
    no_unwind
{ Bytes { source } }

/// Composes arbitrary implementing children, with no concrete child enumeration.
///
/// # Panics
/// The destination must have the sum of the children's measured lengths.
/// Both borrowed sources must satisfy the documented trusted input contract.
pub fn encode_pair<L: Encoder, R: Encoder>(
    left: &L, right: &R, destination: &mut [u8],
)
    requires left.trusted_input(), right.trusted_input(),
        old(destination).len() == left.bytes().len() + right.bytes().len(),
    ensures final(destination)@ == left.bytes() + right.bytes(),
    no_unwind
{
    let width = left.measure();
    let (first, second) = destination.split_at_mut(width);
    left.encode(first);
    right.encode(second);
    proof {
        assert(final(destination)@.subrange(0, left.bytes().len() as int) =~= left.bytes());
        assert(final(destination)@.subrange(left.bytes().len() as int,
            final(destination).len() as int) =~= right.bytes());
        encoder_trait_composition(left, right, final(destination)@);
    }
}

/// Writes an exact loan and preserves every surrounding destination byte.
///
/// # Panics
/// The start and measured source length must fit the destination. The borrowed
/// source must satisfy the documented trusted input contract.
pub fn encode_frame<E: Encoder>(source: &E, destination: &mut [u8], start: usize)
    requires
        source.trusted_input(),
        start <= old(destination).len(),
        source.bytes().len() <= old(destination).len() - start,
    ensures
        final(destination).len() == old(destination).len(),
        final(destination)@.subrange(start as int, start as int + source.bytes().len()) == source.bytes(),
        forall|i: int| 0 <= i < old(destination).len()
            && !(start <= i < start + source.bytes().len())
            ==> final(destination)@[i] == old(destination)@[i],
    no_unwind
{
    let ghost before = destination@;
    let width = source.measure();
    let (_, suffix) = destination.split_at_mut(start);
    let (slot, _) = suffix.split_at_mut(width);
    source.encode(slot);
    proof {
        assert(final(destination)@ =~= before.subrange(0, start as int) + source.bytes()
            + before.subrange(start as int + source.bytes().len(), before.len() as int));
        encoder_source_frame(source, before, final(destination)@, start as int);
    }
}

/// Joins arbitrary child encoder contracts into the complete output.
pub proof fn encoder_trait_composition<L: Encoder, R: Encoder>(
    left: &L, right: &R, after: Seq<u8>,
)
    requires
        left.trusted_input(), right.trusted_input(),
        after.len() == left.bytes().len() + right.bytes().len(),
        after.subrange(0, left.bytes().len() as int) == left.bytes(),
        after.subrange(left.bytes().len() as int, after.len() as int) == right.bytes(),
    ensures after == left.bytes() + right.bytes(),
{
    assert(after =~= left.bytes() + right.bytes());
}

/// Reconstructs the full destination from the exact loan and unchanged regions.
pub proof fn encoder_source_frame<E: Encoder>(
    source: &E, before: Seq<u8>, after: Seq<u8>, start: int,
)
    requires
        source.trusted_input(),
        0 <= start <= before.len(),
        source.bytes().len() <= before.len() - start,
        after == before.subrange(0, start) + source.bytes()
            + before.subrange(start + source.bytes().len(), before.len() as int),
    ensures
        after.len() == before.len(),
        after.subrange(start, start + source.bytes().len()) == source.bytes(),
        forall|i: int| 0 <= i < before.len()
            && !(start <= i < start + source.bytes().len())
            ==> #[trigger] after[i] == before[i],
{
    assert forall|i: int| 0 <= i < before.len()
        && !(start <= i < start + source.bytes().len())
        implies #[trigger] after[i] == before[i] by { }
    assert(after.subrange(start, start + source.bytes().len()) =~= source.bytes());
}

// ============================================================================
// Fixed-width leaf array encoders & key comparison
// ============================================================================

/// Borrowed fixed bytes with an erased leaf descriptor.
pub struct Array<'a, const N: usize> {
    source: &'a [u8; N],
    #[cfg(verus_only)]
    ghost _leaf: Leaf,
}

impl<'a, const N: usize> private::Sealed for Array<'a, N> {}

impl<'a, const N: usize> Array<'a, N> {
    /// Erased descriptor chosen by the primitive projection adapter.
    pub closed spec fn kind(&self) -> Leaf { self._leaf }
    /// Complete projected value before the exact copy.
    pub closed spec fn projected(&self) -> Seq<u8> { self.source@ }
}

impl<'a, const N: usize> Encoder for Array<'a, N> {
    closed spec fn trusted_input(&self) -> bool {
        0 < N <= u32::MAX
            && crate::layout::descriptor_valid(Layout::Leaf(self._leaf), MAX_DEPTH as nat)
            && crate::layout::width_spec(Layout::Leaf(self._leaf)) == Some(N as u32)
            && (self._leaf == Leaf::Bool ==> self.source@[0] <= 1)
            && (self._leaf == Leaf::F32 ==> crate::leaves::f32_bytes_valid(self.source@))
            && (self._leaf == Leaf::F64 ==> crate::leaves::f64_bytes_valid(self.source@))
    }
    closed spec fn bytes(&self) -> Seq<u8> { self.source@ }

    #[inline(always)]
    fn measure(&self) -> (n: usize)
        ensures n == Encoder::bytes(self).len(),
    { N }

    #[inline(always)]
    fn encode(&self, destination: &mut [u8])
        ensures final(destination)@ == Encoder::bytes(self),
    {
        encode_array(self.source, destination);
        proof { encoder_leaf_valid(self, destination@, MAX_DEPTH as nat); }
    }
}

/// Borrows a positive raw width admitted by the public array codec.
#[inline(always)]
pub fn raw<const N: usize>(source: &[u8; N]) -> (value: Array<'_, N>)
    requires 0 < N <= u32::MAX,
    ensures Encoder::trusted_input(&value), Encoder::bytes(&value) == source@, value.kind() == Leaf::Raw(N as u32),
    no_unwind
{ proof { reveal(crate::layout_head::head_spec); } Array { source, #[cfg(verus_only)] _leaf: Leaf::Raw(N as u32) } }

/// Borrows an unsigned integer projection at an existing wire width (1, 2, 4, 8, or 16).
#[inline(always)]
pub fn unsigned<const N: usize>(source: &[u8; N]) -> (value: Array<'_, N>)
    requires N == 1 || N == 2 || N == 4 || N == 8 || N == 16,
    ensures Encoder::trusted_input(&value), Encoder::bytes(&value) == source@, value.kind() == Leaf::Unsigned(N as u8),
    no_unwind
{ proof { reveal(crate::layout_head::head_spec); } Array { source, #[cfg(verus_only)] _leaf: Leaf::Unsigned(N as u8) } }

/// Borrows a signed integer projection at an existing wire width (1, 2, 4, 8, or 16).
#[inline(always)]
pub fn signed<const N: usize>(source: &[u8; N]) -> (value: Array<'_, N>)
    requires N == 1 || N == 2 || N == 4 || N == 8 || N == 16,
    ensures Encoder::trusted_input(&value), Encoder::bytes(&value) == source@, value.kind() == Leaf::Signed(N as u8),
    no_unwind
{ proof { reveal(crate::layout_head::head_spec); } Array { source, #[cfg(verus_only)] _leaf: Leaf::Signed(N as u8) } }

/// Borrows the one-byte projection produced by `bool_bytes`.
#[inline(always)]
pub fn boolean(source: &[u8; 1]) -> (value: Array<'_, 1>)
    requires source@[0] <= 1,
    ensures Encoder::trusted_input(&value), Encoder::bytes(&value) == source@, value.kind() == Leaf::Bool,
    no_unwind
{ proof { reveal(crate::layout_head::head_spec); } Array { source, #[cfg(verus_only)] _leaf: Leaf::Bool } }

/// Produces the canonical value/key byte for either Rust boolean.
#[inline(always)]
pub fn bool_bytes(source: bool) -> (result: [u8; 1])
    ensures result@[0] == (if source { 1u8 } else { 0u8 }), result@[0] <= 1,
    no_unwind
{ [if source { 1 } else { 0 }] }

/// Copies a fixed array to its exact preflighted destination, at every width.
///
/// # Panics
/// The destination length must equal `N`.
#[inline(always)]
pub fn encode_array<const N: usize>(source: &[u8; N], destination: &mut [u8])
    requires old(destination).len() == N,
    ensures final(destination)@ == source@,
    no_unwind
{
    assert!(destination.len() == N);
    let mut i = 0;
    while i < N
        invariant i <= N, destination.len() == N,
            forall|j: int| 0 <= j < i ==> destination@[j] == source@[j],
        decreases N - i,
    {
        destination[i] = source[i];
        i += 1;
    }
    assert(destination@ =~= source@);
}

/// Exact primitive writes satisfy the independent leaf schema at every depth.
pub proof fn encoder_leaf_valid<const N: usize>(source: &Array<'_, N>, after: Seq<u8>, budget: nat)
    requires Encoder::trusted_input(source), after == Encoder::bytes(source), 0 < budget <= MAX_DEPTH,
    ensures crate::validation::schema_valid(after, Layout::Leaf(source.kind()), budget, true),
{
    reveal(crate::layout_head::head_spec);
    reveal_with_fuel(crate::validation::children_valid, 2);
}

/// Canonical projected keys are complete, injective and in their leaf domain.
pub proof fn encoder_key_canonical<const N: usize>(
    left: &Array<'_, N>, right: &Array<'_, N>, a: Seq<u8>, b: Seq<u8>,
)
    requires Encoder::trusted_input(left), Encoder::trusted_input(right),
        left.kind() == right.kind(), a == Encoder::bytes(left), b == Encoder::bytes(right),
    ensures a.len() == N, b.len() == N,
        (a == b) == (left.projected() == right.projected()),
        left.kind() == Leaf::Bool ==> a[0] <= 1 && b[0] <= 1,
{
}

/// A first differing projected byte determines canonical order at any width.
pub proof fn encoder_key_order(a: Seq<u8>, b: Seq<u8>, at: int, result: core::cmp::Ordering)
    requires a.len() == b.len(), 0 <= at <= a.len(),
        forall|i: int| 0 <= i < at ==> a[i] == b[i],
        if at == a.len() { result == core::cmp::Ordering::Equal }
        else { (result == core::cmp::Ordering::Less && a[at] < b[at])
            || (result == core::cmp::Ordering::Greater && a[at] > b[at]) },
    ensures crate::search::lex_total(result, a, b),
{
    if at == a.len() {
        assert(a =~= b);
        crate::search::lex_irreflexive(a, b);
    } else if a[at] < b[at] {
        assert(crate::search::same_prefix(a, b, at));
        assert(crate::search::lex_witness(a, b, at));
        assert(crate::search::lex_less(a, b));
        crate::search::lex_antisymmetric(a, b);
    } else {
        assert(crate::search::same_prefix(b, a, at));
        assert(crate::search::lex_witness(b, a, at));
        assert(crate::search::lex_less(b, a));
        crate::search::lex_antisymmetric(a, b);
    }
}

/// Compares canonical fixed bytes with no callbacks or allocation.
#[inline(always)]
pub fn compare_array<const N: usize>(left: &[u8; N], right: &[u8; N]) -> (result: core::cmp::Ordering)
    ensures crate::search::lex_total(result, left@, right@),
    no_unwind
{
    let mut i = 0;
    while i < N
        invariant i <= N, forall|j: int| 0 <= j < i ==> left@[j] == right@[j],
        decreases N - i,
    {
        if left[i] < right[i] {
            proof { encoder_key_order(left@, right@, i as int, core::cmp::Ordering::Less); }
            return core::cmp::Ordering::Less;
        }
        if left[i] > right[i] {
            proof { encoder_key_order(left@, right@, i as int, core::cmp::Ordering::Greater); }
            return core::cmp::Ordering::Greater;
        }
        i += 1;
    }
    proof { encoder_key_order(left@, right@, i as int, core::cmp::Ordering::Equal); }
    core::cmp::Ordering::Equal
}

/// Repeated measurement of the same immutable primitive view has one extent.
pub proof fn encoder_primitive_measure_pure(bytes: Seq<u8>, first: usize, second: usize)
    requires first == bytes.len(), second == bytes.len(),
    ensures first == second,
{
}

/// Runs repeated primitive measurement under the verified borrowed contract.
#[inline(always)]
pub fn measure_twice<E: Encoder>(source: &E) -> (result: usize)
    requires source.trusted_input(),
    ensures result == source.bytes().len(),
    no_unwind
{
    let _first = source.measure();
    let second = source.measure();
    proof { encoder_primitive_measure_pure(source.bytes(), _first, second); }
    second
}

// ============================================================================
// UTF-8 text and exact byte-slice encoders
// ============================================================================

/// Borrowed UTF-8 without a count word or terminator.
pub struct Text<'a> {
    source: &'a str,
}

impl<'a> private::Sealed for Text<'a> {}

impl<'a> Encoder for Text<'a> {
    closed spec fn trusted_input(&self) -> bool { self.source.spec_bytes().len() <= u32::MAX }
    closed spec fn bytes(&self) -> Seq<u8> { self.source.spec_bytes() }

    #[inline(always)]
    fn measure(&self) -> (n: usize)
        ensures n == Encoder::bytes(self).len(),
    { self.source.len() }

    #[inline(always)]
    fn encode(&self, destination: &mut [u8])
        ensures final(destination)@ == Encoder::bytes(self),
    {
        encode_bytes(self.source.as_bytes(), destination);
        proof { encoder_string_valid(self, destination@, MAX_DEPTH as nat); }
    }
}

/// Borrows an entire Rust string; preflight admits its byte extent.
#[inline(always)]
pub fn text(source: &str) -> (value: Text<'_>)
    ensures Encoder::bytes(&value) == source.spec_bytes(),
        Encoder::trusted_input(&value) == (source.spec_bytes().len() <= u32::MAX),
    no_unwind
{ Text { source } }

/// Writes a preflighted string through its borrowed primitive encoder.
///
/// # Panics
/// Its byte length must fit `u32` and equal the destination length.
#[inline(always)]
pub fn encode_text(source: &str, destination: &mut [u8])
    requires source.spec_bytes().len() <= u32::MAX,
        old(destination).len() == source.spec_bytes().len(),
    ensures final(destination)@ == source.spec_bytes(),
    no_unwind
{ Encoder::encode(&text(source), destination); }

/// Rust string bytes satisfy the independent wire UTF-8 and schema relations.
pub proof fn encoder_string_valid(source: &Text<'_>, after: Seq<u8>, budget: nat)
    requires Encoder::trusted_input(source), after == Encoder::bytes(source), 0 < budget <= MAX_DEPTH,
    ensures crate::validation::schema_valid(after, Layout::Str, budget, true),
{
    vstd::utf8::encode_utf8_valid_utf8(source.source@);
    assert(after.subrange(0, after.len() as int) =~= after);
    crate::encoding_primitives::string_bridge(after, 0);
    reveal(crate::layout_head::head_spec);
    reveal_with_fuel(crate::validation::children_valid, 2);
}

/// Copies an exact byte slice without callbacks or allocation.
///
/// # Panics
/// The destination length must equal the source length; rejection precedes writes.
#[inline]
pub fn encode_bytes(source: &[u8], destination: &mut [u8])
    requires old(destination).len() == source.len(),
    ensures final(destination)@ == source@,
    no_unwind
{
    assert!(destination.len() == source.len());
    let mut i = 0;
    while i < source.len()
        invariant i <= source.len(), destination.len() == source.len(),
            forall|j: int| 0 <= j < i ==> destination@[j] == source@[j],
        decreases source.len() - i,
    {
        destination[i] = source[i];
        i += 1;
    }
    assert(destination@ =~= source@);
}

// ============================================================================
// Shared tagged & Option encoders
// ============================================================================

/// Exact wire bytes of a unit or payload variant.
pub open spec fn tagged_bytes<S: crate::encode::product::Source>(tag: u8, source: Option<&S>) -> Seq<u8> {
    match source {
        None => seq![tag],
        Some(value) => seq![tag] + value.bytes(),
    }
}

/// A present child supplies its typed projection and codec contract.
pub open spec fn tagged_trusted<S: crate::encode::product::Source>(source: Option<&S>) -> bool {
    match source { None => true, Some(value) => value.trusted_input() }
}

/// Measures a tag and payload while retaining the original child call and first error.
pub open spec fn tagged_measurement<S: crate::encode::product::Source>(source: Option<&S>) -> Result<u32> {
    match source {
        None => Ok(1),
        Some(value) => match value.measurement() {
            Err(error) => Err(error),
            Ok(size) => if size < u32::MAX { Ok((size + 1) as u32) }
                else { Err(crate::Error::Fault { kind: crate::ErrorKind::ArithmeticOverflow, offset: u32::MAX }) },
        },
    }
}

/// Measures the tag and optional payload, preserving the child's first error.
#[inline(always)]
pub fn measure_tagged<S: crate::encode::product::Source>(source: Option<&S>) -> (result: Result<u32>)
    requires tagged_trusted(source),
    ensures result == tagged_measurement(source),
        result.is_ok() == (tagged_bytes(0, source).len() <= u32::MAX),
        result.is_ok() ==> result.unwrap() == tagged_bytes(0, source).len(),
    no_unwind
{
    match source {
        None => Ok(1),
        Some(value) => match value.measure() {
            Ok(size) => checked_delta(size, 1),
            Err(error) => Err(error),
        },
    }
}

/// Exact wire bytes of a fixed-width tagged value with trailing zero padding.
pub open spec fn padded_bytes<S: crate::encode::product::Source>(tag: u8, source: Option<&S>, width: nat) -> Seq<u8> {
    let active = tagged_bytes(tag, source);
    active + Seq::new((width - active.len()) as nat, |_i: int| 0u8)
}

/// Stores the tag byte and encodes the child in the exact suffix.
///
/// # Panics
/// The destination must have the measured length, and the child must satisfy
/// its encoding contract.
#[inline(always)]
pub fn encode_tagged<S: crate::encode::product::Source>(tag: u8, source: Option<&S>, destination: &mut [u8])
    requires tagged_trusted(source), old(destination).len() == tagged_bytes(tag, source).len(),
    ensures final(destination)@ == tagged_bytes(tag, source),
    no_unwind
{
    let (prefix, payload) = destination.split_at_mut(1);
    prefix[0] = tag;
    if let Some(value) = source {
        value.encode(payload);
    }
    assert(destination@ =~= tagged_bytes(tag, source));
}

/// Writes the tag byte, encodes the active payload, and zero-fills trailing padding.
///
/// # Panics
/// `destination` must have at least `1 + payload_len` bytes, and `payload_len`
/// must equal the child's measured length when `source` is `Some` (or `0` when `None`).
#[inline(always)]
pub fn encode_padded<S: crate::encode::product::Source>(
    tag: u8,
    source: Option<&S>,
    payload_len: usize,
    destination: &mut [u8],
)
    requires
        tagged_trusted(source),
        1 + payload_len <= old(destination).len(),
        tagged_bytes(tag, source).len() == 1 + payload_len,
    ensures
        final(destination)@ == padded_bytes(tag, source, old(destination).len() as nat),
    no_unwind
{
    let active_end = 1 + payload_len;
    let (active, padding) = destination.split_at_mut(active_end);
    encode_tagged(tag, source, active);
    let ghost pad_len = padding.len();
    let mut i = 0usize;
    while i < padding.len()
        invariant
            i <= padding.len(),
            padding.len() == pad_len,
            pad_len == old(destination).len() - active_end,
            forall|j: int| 0 <= j < i ==> padding@[j] == 0u8,
        decreases padding.len() - i,
    {
        padding[i] = 0;
        i += 1;
    }
    proof {
        assert(padding@ =~= Seq::new((old(destination).len() - active_end) as nat, |_i: int| 0u8));
        assert(destination@ =~= active@ + padding@);
        assert(destination@ =~= padded_bytes(tag, source, old(destination).len() as nat));
    }
}

/// Exact tagged bytes of an optional projected source (`0` = `None`, `1` = `Some`).
pub open spec fn option_bytes<S: crate::encode::product::Source>(source: Option<&S>) -> Seq<u8> {
    tagged_bytes(if source.is_some() { 1 } else { 0 }, source)
}

/// Measures an optional projected source, preserving the child's first error.
#[inline(always)]
pub fn measure_option<S: crate::encode::product::Source>(source: Option<&S>) -> (result: Result<u32>)
    requires tagged_trusted(source),
    ensures result.is_ok() == (option_bytes(source).len() <= u32::MAX),
        result.is_ok() ==> result.unwrap() == option_bytes(source).len(),
        result == tagged_measurement(source),
    no_unwind
{
    measure_tagged(source)
}

/// Writes an option's tag (`0`/`1`) and exact child loan with no allocation.
///
/// # Panics
/// The destination must have the previously measured length; a present child
/// must satisfy its documented encoding contract.
#[inline(always)]
pub fn encode_option<S: crate::encode::product::Source>(source: Option<&S>, destination: &mut [u8])
    requires tagged_trusted(source), old(destination).len() == option_bytes(source).len(),
    ensures final(destination)@ == option_bytes(source),
    no_unwind
{
    encode_tagged(if source.is_some() { 1 } else { 0 }, source, destination);
}

}
