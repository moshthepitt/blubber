//! Type-directed field traversal, exact struct destination loans, and const field metadata.
//!
//! Sources are trusted typed projections. The library owns the traversal and
//! packing algorithms; a projection supplies only child codec operations.

// Explicit matches retain panic-free error propagation under Verus.
#![allow(clippy::question_mark)]
#![cfg_attr(verus_only, allow(missing_docs))]

use crate::encode::primitives::private;
use crate::{Error, ErrorKind, FixedField, Layout, Result, VariableField};
use vstd::prelude::*;

verus! {

// ============================================================================
// Graph markers, Source trait, Field/Pair product traversal
// ============================================================================

/// Trusted codec and replay markers for a complete projected field graph.
#[derive(Clone, Copy)]
pub struct Markers {
    /// Exact schema-valid encoding contract.
    pub encoder: bool,
    /// Pure deterministic measurement and replay contract.
    pub replay: bool,
}

/// Combines adjacent graphs before any child codec operation runs.
pub const fn join(left: Markers, right: Markers) -> (result: Markers)
    ensures result.encoder == (left.encoder && right.encoder),
        result.replay == (left.replay && right.replay),
    no_unwind
{ Markers { encoder: left.encoder && right.encoder, replay: left.replay && right.replay } }

/// Selects the contract route entirely from immutable monomorphized constants.
pub const fn contract(markers: Markers) -> (result: bool)
    ensures result == (markers.encoder && markers.replay),
    no_unwind
{ markers.encoder && markers.replay }

/// Child operations supplied by a typed library projection.
pub trait Source {
    /// Trusted projection and child-codec premise.
    spec fn trusted_input(&self) -> bool;
    /// Exact child bytes, independent of the destination history.
    spec fn bytes(&self) -> Seq<u8>;
    /// Deterministic measurement observation, including the first child error.
    spec fn measurement(&self) -> Result<u32>;
    /// Descriptor selected by the same trusted child type.
    spec fn layout(&self) -> crate::Layout;
    /// Whether the child occupies the packed fixed prefix.
    spec fn fixed(&self) -> bool;

    /// Reads the child's statically selected storage kind.
    fn is_fixed(&self) -> (result: bool)
        ensures result == self.fixed(),
        no_unwind;

    /// Measures this child, preserving the existing codec call.
    fn measure(&self) -> (result: Result<u32>)
        requires self.trusted_input(),
        ensures result == self.measurement(),
            result.is_ok() == (self.bytes().len() <= u32::MAX),
            result.is_ok() ==> result.unwrap() == self.bytes().len(),
        no_unwind;

    /// Writes a child into its exact previously measured loan.
    fn encode(&self, destination: &mut [u8])
        requires self.trusted_input(), old(destination).len() == self.bytes().len(),
        ensures final(destination)@ == self.bytes(),
        no_unwind;
}

/// A projected leaf in a declaration-ordered field tree.
pub struct Field<S> {
    /// Borrowed typed child projection.
    pub source: S,
}

/// Balanced grouping of adjacent declaration-ordered fields.
///
/// Grouping adds no descriptor node or wire depth.
pub struct Pair<L, R> {
    /// Earlier declarations.
    pub left: L,
    /// Later declarations.
    pub right: R,
}

/// Checked cursor through a struct's three disjoint output regions.
#[derive(Clone, Copy)]
pub struct Cursor {
    /// Current fixed coordinate.
    pub fixed: usize,
    /// Current fixed limit coordinate.
    pub fixed_limit: usize,
    /// Current directory coordinate.
    pub directory: usize,
    /// Current directory limit coordinate.
    pub directory_limit: usize,
    /// Current payload coordinate.
    pub payload: usize,
    /// Current end coordinate.
    pub end: u32,
}

/// One field's abstract byte view and storage class.
pub ghost struct Item {
    /// Exact child bytes.
    pub bytes: Seq<u8>,
    /// Packed-prefix selection.
    pub fixed: bool,
    /// Descriptor selected by the trusted child type.
    pub layout: crate::Layout,
}

/// Cursor geometry before the next projected child.
pub open spec fn geometry(cursor: Cursor, length: int) -> bool {
    cursor.fixed <= cursor.fixed_limit <= cursor.directory <= cursor.directory_limit
        <= cursor.payload <= length <= u32::MAX
        && (cursor.directory_limit - cursor.directory) % 4 == 0
        && cursor.end <= cursor.payload
}

/// Cursor following one exact child loan.
pub open spec fn next(cursor: Cursor, item: Item) -> Cursor {
    if item.fixed {
        Cursor { fixed: (cursor.fixed + item.bytes.len()) as usize, ..cursor }
    } else {
        Cursor {
            payload: (cursor.payload + item.bytes.len()) as usize,
            end: (cursor.end + item.bytes.len()) as u32,
            directory: if cursor.directory < cursor.directory_limit {
                (cursor.directory + 4) as usize
            } else { cursor.directory },
            ..cursor
        }
    }
}

/// An exact field fits its selected region without arithmetic overflow.
pub open spec fn fits(cursor: Cursor, length: int, item: Item) -> bool {
    geometry(cursor, length) && item.bytes.len() <= u32::MAX
        && if item.fixed { cursor.fixed + item.bytes.len() <= cursor.fixed_limit }
        else { cursor.payload + item.bytes.len() <= length
            && cursor.end + item.bytes.len() <= u32::MAX }
}

/// Replaces one interval while preserving the surrounding bytes.
pub open spec fn splice(before: Seq<u8>, at: int, value: Seq<u8>) -> Seq<u8> {
    before.subrange(0, at) + value
        + before.subrange(at + value.len(), before.len() as int)
}

/// Canonical little-endian directory word.
pub open spec fn word(value: int) -> Seq<u8> {
    seq![value as u8, (value / 256) as u8, (value / 65536) as u8,
        (value / 16777216) as u8]
}

/// Complete writes of one child, including its nonterminal cumulative end.
pub open spec fn paint(before: Seq<u8>, cursor: Cursor, item: Item) -> Seq<u8> {
    if item.fixed { splice(before, cursor.fixed as int, item.bytes) }
    else {
        let body = splice(before, cursor.payload as int, item.bytes);
        if cursor.directory < cursor.directory_limit {
            splice(body, cursor.directory as int, word(cursor.end + item.bytes.len()))
        } else { body }
    }
}

/// Recursive field traversal specification, independent of tree grouping.
pub open spec fn fits_all(cursor: Cursor, length: int, items: Seq<Item>) -> bool
    decreases items.len(),
{
    items.len() == 0 || (fits(cursor, length, items[0])
        && fits_all(next(cursor, items[0]), length, items.drop_first()))
}

/// Cursor after a declaration-ordered sequence.
pub open spec fn advance(cursor: Cursor, items: Seq<Item>) -> Cursor
    decreases items.len(),
{
    if items.len() == 0 { cursor }
    else { advance(next(cursor, items[0]), items.drop_first()) }
}

/// Output after a declaration-ordered sequence of exact child writes.
pub open spec fn paint_all(before: Seq<u8>, cursor: Cursor, items: Seq<Item>) -> Seq<u8>
    decreases items.len(),
{
    if items.len() == 0 { before }
    else { paint_all(paint(before, cursor, items[0]), next(cursor, items[0]), items.drop_first()) }
}

/// Sum of field bytes, used by measurement without constructing byte views.
pub open spec fn extent(items: Seq<Item>) -> nat
    decreases items.len(),
{
    if items.len() == 0 { 0 } else { items[0].bytes.len() + extent(items.drop_first()) }
}

/// Library field traversal, instantiated by `Field` and balanced `Pair`.
pub trait Fields: private::Sealed {
    /// Declaration-ordered child views.
    spec fn items(&self) -> Seq<Item>;
    /// Trusted projected child operations.
    spec fn trusted_input(&self) -> bool;
    /// Full left-to-right result, including the first child or extent error.
    spec fn measurement(&self, total: u32) -> Result<u32>;

    /// Accumulates measured extents in declaration order, preserving first errors.
    fn measure_from(&self, total: u32) -> (result: Result<u32>)
        requires self.trusted_input(),
        ensures result.is_ok() == (total + extent(self.items()) <= u32::MAX),
            result.is_ok() ==> result.unwrap() == total + extent(self.items()),
            result == self.measurement(total),
        no_unwind;

    /// Writes each child immediately after measuring it, with no staged input tree.
    fn write(&self, destination: &mut [u8], cursor: Cursor) -> (result: Cursor)
        requires self.trusted_input(), fits_all(cursor, old(destination).len() as int, self.items()),
        ensures final(destination).len() == old(destination).len(),
            result == advance(cursor, self.items()),
            final(destination)@ == paint_all(old(destination)@, cursor, self.items()),
        no_unwind;
}

impl<S: Source> private::Sealed for Field<S> {}
impl<L: Fields, R: Fields> private::Sealed for Pair<L, R> {}

impl<S: Source> Fields for Field<S> {
    open spec fn items(&self) -> Seq<Item> {
        seq![Item { bytes: self.source.bytes(), fixed: self.source.fixed(), layout: self.source.layout() }]
    }
    open spec fn trusted_input(&self) -> bool { self.source.trusted_input() }
    open spec fn measurement(&self, total: u32) -> Result<u32> {
        match self.source.measurement() {
            Err(error) => Err(error),
            Ok(size) => if total + size <= u32::MAX { Ok((total + size) as u32) }
                else { Err(Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: u32::MAX }) },
        }
    }

    #[inline(always)]
    fn measure_from(&self, total: u32) -> (result: Result<u32>)
        ensures result.is_ok() == (total + extent(self.items()) <= u32::MAX),
            result.is_ok() ==> result.unwrap() == total + extent(self.items()),
            result == self.measurement(total),
    {
        proof { reveal_with_fuel(extent, 2); }
        let size = match self.source.measure() {
            Ok(size) => size,
            Err(error) => return Err(error),
        };
        match total.checked_add(size) {
            Some(value) => Ok(value),
            None => Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
        }
    }

    #[inline(always)]
    fn write(&self, destination: &mut [u8], cursor: Cursor) -> (result: Cursor)
        ensures final(destination).len() == old(destination).len(),
            result == advance(cursor, self.items()),
            final(destination)@ == paint_all(old(destination)@, cursor, self.items()),
    {
        proof { reveal_with_fuel(fits_all, 2); }
        let size = match self.source.measure() {
            Ok(size) => size as usize,
            Err(error) => panic!("previously measured schema input: {:?}", error),
        };
        let mut result = cursor;
        let ghost before = destination@;
        let ghost item = self.items()[0];
        if self.source.is_fixed() {
            let (prefix, _) = destination.split_at_mut(cursor.fixed_limit);
            let (_, rest) = prefix.split_at_mut(cursor.fixed);
            let (child, _) = rest.split_at_mut(size);
            self.source.encode(child);
            result.fixed = crate::words::add_bounded(result.fixed, size);
        } else {
            let (_, rest) = destination.split_at_mut(cursor.payload);
            let (child, _) = rest.split_at_mut(size);
            self.source.encode(child);
            proof { assert(destination@ == splice(before, cursor.payload as int, item.bytes)); }
            result.payload = crate::words::add_bounded(result.payload, size);
            result.end = crate::words::add_bounded(result.end as usize, size) as u32;
            if cursor.directory < cursor.directory_limit {
                let encoded = [result.end as u8, (result.end / 256) as u8,
                    (result.end / 65536) as u8, (result.end / 16777216) as u8];
                let (_, rest) = destination.split_at_mut(cursor.directory);
                let (slot, _) = rest.split_at_mut(4);
                crate::encode::primitives::encode_array(&encoded, slot);
                result.directory = crate::words::add_bounded(result.directory, 4);
            }
        }
        proof {
            reveal_with_fuel(fits_all, 2);
            reveal_with_fuel(advance, 2);
            reveal_with_fuel(paint_all, 2);
        }
        result
    }
}

impl<L: Fields, R: Fields> Fields for Pair<L, R> {
    open spec fn items(&self) -> Seq<Item> { self.left.items() + self.right.items() }
    open spec fn trusted_input(&self) -> bool {
        self.left.trusted_input() && self.right.trusted_input()
    }
    open spec fn measurement(&self, total: u32) -> Result<u32> {
        match self.left.measurement(total) {
            Err(error) => Err(error), Ok(next) => self.right.measurement(next),
        }
    }

    #[inline(always)]
    fn measure_from(&self, total: u32) -> (result: Result<u32>)
        ensures result.is_ok() == (total + extent(self.items()) <= u32::MAX),
            result.is_ok() ==> result.unwrap() == total + extent(self.items()),
            result == self.measurement(total),
    {
        proof { grouping(Seq::empty(), arbitrary(), self.left.items(), self.right.items()); }
        let size = match self.left.measure_from(total) {
            Ok(size) => size,
            Err(error) => return Err(error),
        };
        self.right.measure_from(size)
    }

    #[inline(always)]
    fn write(&self, destination: &mut [u8], cursor: Cursor) -> (result: Cursor)
        ensures final(destination).len() == old(destination).len(),
            result == advance(cursor, self.items()),
            final(destination)@ == paint_all(old(destination)@, cursor, self.items()),
    {
        proof { grouping(destination@, cursor, self.left.items(), self.right.items()); }
        let cursor = self.left.write(destination, cursor);
        self.right.write(destination, cursor)
    }
}

/// Balanced grouping preserves declaration order, extents and every write.
pub proof fn grouping(before: Seq<u8>, cursor: Cursor, left: Seq<Item>, right: Seq<Item>)
    ensures extent(left + right) == extent(left) + extent(right),
        advance(cursor, left + right) == advance(advance(cursor, left), right),
        paint_all(before, cursor, left + right)
            == paint_all(paint_all(before, cursor, left), advance(cursor, left), right),
        fits_all(cursor, before.len() as int, left + right)
            ==> fits_all(cursor, before.len() as int, left)
                && fits_all(advance(cursor, left), before.len() as int, right),
    decreases left.len(),
{
    if left.len() > 0 {
        assert((left + right).drop_first() =~= left.drop_first() + right);
        grouping(paint(before, cursor, left[0]), next(cursor, left[0]), left.drop_first(), right);
    }
}

/// Runs the library field traversal with its generic exact-write contract.
#[inline(always)]
pub fn write_fields<F: Fields>(source: &F, destination: &mut [u8], cursor: Cursor) -> (result: Cursor)
    requires source.trusted_input(), fits_all(cursor, old(destination).len() as int, source.items()),
    ensures final(destination).len() == old(destination).len(),
        result == advance(cursor, source.items()),
        final(destination)@ == paint_all(old(destination)@, cursor, source.items()),
    no_unwind
{ source.write(destination, cursor) }

/// Accumulates field measurements through the generic library contract.
#[inline(always)]
pub fn measure_fields<F: Fields>(source: &F, total: u32) -> (result: Result<u32>)
    requires source.trusted_input(),
    ensures result.is_ok() == (total + extent(source.items()) <= u32::MAX),
        result.is_ok() ==> result.unwrap() == total + extent(source.items()),
        result == source.measurement(total),
    no_unwind
{ source.measure_from(total) }

/// Initializes exact fixed, directory and payload regions.
#[inline(always)]
pub fn cursor(length: usize, fixed: usize, directory: usize) -> (result: Cursor)
    requires fixed + directory <= length <= u32::MAX, directory % 4 == 0,
    ensures geometry(result, length as int), result.fixed == 0,
        result.fixed_limit == fixed, result.directory == fixed,
        result.directory_limit == fixed + directory,
        result.payload == fixed + directory, result.end == 0,
    no_unwind
{
    let start = match fixed.checked_add(directory) {
        Some(start) => start,
        None => panic!("struct header extent"),
    };
    assert!(start <= length);
    Cursor { fixed: 0, fixed_limit: fixed, directory: fixed,
        directory_limit: fixed + directory, payload: fixed + directory, end: 0 }
}

/// Rejects an inexact destination after all existing child callbacks complete.
#[inline(always)]
pub fn finish(cursor: Cursor, length: usize)
    requires cursor.fixed == cursor.fixed_limit,
        cursor.directory == cursor.directory_limit, cursor.payload == length,
    ensures true,
    no_unwind
{
    assert!(cursor.fixed == cursor.fixed_limit && cursor.directory == cursor.directory_limit
        && cursor.payload == length, "destination must have measured length");
}

// ============================================================================
// Const field metadata shared by typed encoders and descriptor construction
// ============================================================================

/// Resolves a child width from its kind, rejecting an absent fixed width.
pub const fn field_width(fixed: bool, width: Option<u32>) -> (result: u32)
    requires fixed ==> width.is_some(),
    ensures result == if fixed { width.unwrap() } else { 0u32 },
    no_unwind
{
    if fixed {
        match width {
            Some(width) => width,
            None => panic!("fixed field has no width"),
        }
    } else { 0 }
}

/// Metadata selected by the same field types used by projected encoders.
pub struct Metadata<W: 'static> {
    /// Child metadata or two adjacent field groups.
    pub node: Node<W>,
    /// Total declaration count.
    pub count: usize,
    /// Fixed declaration count.
    pub fixed_count: usize,
    /// Total packed fixed width.
    pub fixed_bytes: u32,
    /// Sum of child minima, excluding the parent directory.
    pub minimum: u32,
    /// Conjunction of every child encoder and replay marker.
    pub markers: Markers,
}

/// Grouping that adds no descriptor node.
pub enum Node<W: 'static> {
    /// One child schema and its identity view.
    Field {
        /// Independent schema descriptor.
        layout: &'static Layout,
        /// Canonical wire descriptor selected by the same child type.
        wire: &'static W,
        /// Whether the child is in the fixed prefix.
        fixed: bool,
    },
    /// Adjacent groups, in declaration order.
    Pair(&'static Metadata<W>, &'static Metadata<W>),
}

/// One child's metadata before packed offsets are assigned.
pub ghost struct Declaration<W: 'static> {
    /// Independent child layout.
    pub layout: Layout,
    /// Canonical child identity view.
    pub wire: &'static W,
    /// Packed fixed storage selection.
    pub fixed: bool,
    /// Packed width, zero for variable storage.
    pub width: nat,
    /// Minimum child extent.
    pub minimum: nat,
    /// Complete child graph markers.
    pub markers: Markers,
}

/// Flattened declaration order; internal groups are absent from this view.
pub open spec fn view<W: 'static>(meta: &Metadata<W>) -> Seq<Declaration<W>>
    decreases meta,
{
    match meta.node {
        Node::Field { layout, wire, fixed } => seq![Declaration {
            layout: *layout, wire, fixed, width: meta.fixed_bytes as nat,
            minimum: meta.minimum as nat, markers: meta.markers,
        }],
        Node::Pair(left, right) => view(left) + view(right),
    }
}

/// Number of fixed fields in a declaration prefix.
pub open spec fn count<W: 'static>(items: Seq<Declaration<W>>) -> nat
    decreases items.len(),
{
    if items.len() == 0 { 0 }
    else { count(items.drop_last()) + if items.last().fixed { 1nat } else { 0nat } }
}

/// Packed width of a declaration prefix.
pub open spec fn width<W: 'static>(items: Seq<Declaration<W>>) -> nat
    decreases items.len(),
{
    if items.len() == 0 { 0 } else { width(items.drop_last()) + items.last().width }
}

/// Sum of child minima in a declaration prefix.
pub open spec fn minimum<W: 'static>(items: Seq<Declaration<W>>) -> nat
    decreases items.len(),
{
    if items.len() == 0 { 0 } else { minimum(items.drop_last()) + items.last().minimum }
}

/// Cached summaries agree with the finite balanced tree.
pub open spec fn valid<W: 'static>(meta: &Metadata<W>) -> bool
    decreases meta,
{
    meta.fixed_count <= meta.count
        && meta.count == view(meta).len() && meta.fixed_count == count(view(meta))
        && meta.fixed_bytes == width(view(meta)) && meta.minimum == minimum(view(meta))
        && match meta.node {
            Node::Field { fixed, .. } => fixed || meta.fixed_bytes == 0,
            Node::Pair(left, right) => valid(left) && valid(right)
                && meta.count == left.count + right.count
                && meta.fixed_count == left.fixed_count + right.fixed_count
                && meta.fixed_bytes == left.fixed_bytes + right.fixed_bytes
                && meta.minimum == left.minimum + right.minimum
                && meta.markers.encoder == (left.markers.encoder && right.markers.encoder)
                && meta.markers.replay == (left.markers.replay && right.markers.replay),
        }
}

/// Prefix arithmetic and one-field extension, shared by all const builders.
pub proof fn prefix<W: 'static>(items: Seq<Declaration<W>>, index: int)
    requires 0 <= index < items.len(),
    ensures count(items.take(index + 1)) == count(items.take(index))
                + if items[index].fixed { 1nat } else { 0nat },
        width(items.take(index + 1)) == width(items.take(index)) + items[index].width,
        count(items.take(index)) <= index,
        count(items.take(index + 1)) <= index + 1,
        count(items.take(index)) <= count(items),
        count(items.take(index + 1)) <= count(items),
        index - count(items.take(index)) <= items.len() - count(items),
        index + 1 - count(items.take(index + 1)) <= items.len() - count(items),
        width(items.take(index)) <= width(items),
        width(items.take(index + 1)) <= width(items),
{
    assert(items.take(index + 1).drop_last() =~= items.take(index));
    assert(items.take(index + 1).last() == items[index]);
    stats_bounds(items.take(index));
    stats_bounds(items.take(index + 1));
    stats_bounds(items.skip(index));
    stats_bounds(items.skip(index + 1));
    assert(items =~= items.take(index) + items.skip(index));
    assert(items =~= items.take(index + 1) + items.skip(index + 1));
    sums(items.take(index), items.skip(index));
    sums(items.take(index + 1), items.skip(index + 1));
}

/// Prefix counts fit their declaration count.
pub proof fn stats_bounds<W: 'static>(items: Seq<Declaration<W>>)
    ensures count(items) <= items.len(),
    decreases items.len(),
{
    if items.len() > 0 { stats_bounds(items.drop_last()); }
}

/// Adjacent groups have additive summaries.
pub proof fn sums<W: 'static>(left: Seq<Declaration<W>>, right: Seq<Declaration<W>>)
    ensures count(left + right) == count(left) + count(right),
        width(left + right) == width(left) + width(right),
        minimum(left + right) == minimum(left) + minimum(right),
    decreases right.len(),
{
    if right.len() > 0 {
        assert((left + right).drop_last() =~= left + right.drop_last());
        sums(left, right.drop_last());
    }
}

/// Constructs the metadata of one trusted typed child projection.
#[inline(always)]
pub const fn leaf<W: 'static>(layout: &'static Layout, wire: &'static W,
    fixed: bool, bytes: u32, minimum: u32, markers: Markers) -> (result: Metadata<W>)
    requires fixed || bytes == 0,
    ensures valid(&result), result.count == 1, result.fixed_count == (if fixed { 1int } else { 0int }),
        result.fixed_bytes == bytes, result.minimum == minimum,
        view(&result)[0] == (Declaration { layout: *layout, wire, fixed,
            width: bytes as nat, minimum: minimum as nat, markers }),
        result.markers == markers,
    no_unwind
{
    proof { reveal_with_fuel(count, 2); reveal_with_fuel(width, 2); reveal_with_fuel(self::minimum, 2); }
    Metadata { node: Node::Field { layout, wire, fixed }, count: 1,
        fixed_count: if fixed { 1 } else { 0 }, fixed_bytes: bytes, minimum, markers }
}

/// Joins adjacent groups without adding wire depth or changing declaration order.
pub const fn pair<W: 'static>(left: &'static Metadata<W>, right: &'static Metadata<W>) -> (result: Metadata<W>)
    requires valid(left), valid(right), left.count + right.count <= usize::MAX,
        left.fixed_bytes + right.fixed_bytes <= u32::MAX,
        left.minimum + right.minimum <= u32::MAX,
    ensures valid(&result), view(&result) == view(left) + view(right),
    no_unwind
{
    proof { sums(view(left), view(right)); }
    assert!(left.count <= usize::MAX - right.count, "schema field count exceeds usize");
    assert!(left.fixed_bytes <= u32::MAX - right.fixed_bytes, "schema wire width exceeds u32");
    assert!(left.minimum <= u32::MAX - right.minimum, "schema minimum exceeds u32");
    Metadata { node: Node::Pair(left, right), count: left.count + right.count,
        fixed_count: left.fixed_count + right.fixed_count,
        fixed_bytes: left.fixed_bytes + right.fixed_bytes, minimum: left.minimum + right.minimum,
        markers: join(left.markers, right.markers) }
}

/// Selects a field in declaration order without exposing internal groups.
pub const fn field<W: 'static>(meta: &Metadata<W>, index: usize) -> (result: &Metadata<W>)
    requires valid(meta), index < meta.count,
    ensures valid(result), result.count == 1, view(result)[0] == view(meta)[index as int],
        result.fixed_bytes == view(meta)[index as int].width,
        !view(meta)[index as int].fixed ==> result.fixed_bytes == 0,
        match result.node { Node::Field { layout, wire, fixed } =>
            *layout == view(meta)[index as int].layout && wire == view(meta)[index as int].wire
                && fixed == view(meta)[index as int].fixed,
            _ => false },
    decreases meta,
    no_unwind
{
    proof { reveal_with_fuel(valid, 2); reveal_with_fuel(view, 2); }
    match meta.node {
        Node::Field { .. } => {
            assert!(index == 0, "field ordinal outside representation");
            meta
        }
        Node::Pair(left, right) => {
            if index < left.count {
                let result = field(left, index);
                assert(view(meta)[index as int] == view(left)[index as int]);
                result
            } else {
                let result = field(right, index - left.count);
                assert(view(meta)[index as int] == view(right)[index as int - left.count]);
                result
            }
        }
    }
}

/// Canonical identity children in declaration order, from the shared type.
pub const fn wire<W: 'static, const N: usize>(meta: &Metadata<W>, fallback: &'static W) -> (result: [&'static W; N])
    requires valid(meta), N == meta.count,
    ensures forall|i: int| 0 <= i < N ==> result@[i] == view(meta)[i].wire,
{
    assert!(N == meta.count, "wire field count mismatch");
    let mut result = [fallback; N];
    let mut index = 0;
    while index < N
        invariant valid(meta), N == meta.count, index <= N,
            forall|i: int| 0 <= i < index ==> result@[i] == view(meta)[i].wire,
        decreases N - index,
    {
        if let Node::Field { wire, .. } = field(meta, index).node { result[index] = wire; }
        index += 1;
    }
    result
}

/// Fixed metadata agrees with each declaration and its exact prefix width.
pub open spec fn fixed_matches<W: 'static>(meta: &Metadata<W>, result: Seq<FixedField>, end: int) -> bool {
    forall|i: int| 0 <= i < end && view(meta)[i].fixed ==> {
        let slot = count(view(meta).take(i)) as int;
        &&& 0 <= slot < result.len()
        &&& result[slot].declaration == i
        &&& result[slot].offset == width(view(meta).take(i))
        &&& *result[slot].layout == view(meta)[i].layout
    }
}

/// Each initialized fixed slot points back to its unique declaration.
pub open spec fn fixed_inverse<W: 'static>(meta: &Metadata<W>, result: Seq<FixedField>, slots: int) -> bool {
    forall|slot: int| 0 <= slot < slots ==> {
        let i = #[trigger] result[slot].declaration as int;
        &&& i < meta.count
        &&& view(meta)[i].fixed
        &&& count(view(meta).take(i)) == slot
    }
}

/// Fixed metadata in packed wire order; unused slots support generic constants.
pub const fn fixed<W: 'static, const N: usize>(meta: &Metadata<W>) -> (result: [FixedField; N])
    requires valid(meta), meta.count <= u16::MAX, N >= meta.fixed_count,
    ensures fixed_matches(meta, result@, meta.count as int),
        fixed_inverse(meta, result@, meta.fixed_count as int),
{
    hide(valid); hide(view); hide(count); hide(width); hide(minimum);
    assert!(N >= meta.fixed_count, "fixed field count mismatch");
    let mut result = [FixedField { declaration: 0, offset: 0, layout: &Layout::Str }; N];
    let mut index = 0;
    let mut slot = 0;
    let mut offset = 0;
    proof {
        reveal(valid); reveal_with_fuel(count, 1); reveal_with_fuel(width, 1);
        assert(meta.count == view(meta).len());
        assert(meta.fixed_count == count(view(meta)));
        assert(meta.fixed_bytes == width(view(meta)));
        assert(count(view(meta).take(0)) == 0);
        assert(width(view(meta).take(0)) == 0);
    }
    while index < meta.count
        invariant valid(meta), meta.count <= u16::MAX, N >= meta.fixed_count,
            meta.count == view(meta).len(), meta.fixed_count == count(view(meta)),
            meta.fixed_bytes == width(view(meta)),
            index <= meta.count, slot == count(view(meta).take(index as int)),
            offset == width(view(meta).take(index as int)), fixed_matches(meta, result@, index as int),
            fixed_inverse(meta, result@, slot as int),
        decreases meta.count - index,
    {
        proof { prefix(view(meta), index as int); }
        let value = field(meta, index);
        if let Node::Field { layout, fixed: true, .. } = value.node {
            proof {
                assert forall|i: int| 0 <= i < index && view(meta)[i].fixed implies
                    count(view(meta).take(i)) < slot by {
                    prefix(view(meta).take(index as int), i);
                    assert(view(meta).take(index as int).take(i) =~= view(meta).take(i));
                    assert(view(meta).take(index as int)[i] == view(meta)[i]);
                }
            }
            result[slot] = FixedField { declaration: index as u16, offset, layout };
            slot += 1;
            offset += value.fixed_bytes;
        }
        index += 1;
    }
    proof { assert(view(meta).take(index as int) =~= view(meta)); }
    result
}

/// Variable metadata agrees with declarations after excluding fixed fields.
pub open spec fn variable_matches<W: 'static>(meta: &Metadata<W>, result: Seq<VariableField>, end: int) -> bool {
    forall|i: int| 0 <= i < end && !view(meta)[i].fixed ==> {
        let slot = i - count(view(meta).take(i));
        &&& 0 <= slot < result.len()
        &&& result[slot].declaration == i
        &&& *result[slot].layout == view(meta)[i].layout
    }
}

/// Each initialized variable slot points back to its unique declaration.
pub open spec fn variable_inverse<W: 'static>(meta: &Metadata<W>, result: Seq<VariableField>, slots: int) -> bool {
    forall|slot: int| 0 <= slot < slots ==> {
        let i = #[trigger] result[slot].declaration as int;
        &&& i < meta.count
        &&& !view(meta)[i].fixed
        &&& i - count(view(meta).take(i)) == slot
    }
}

/// Variable metadata in payload order, from the shared field representation.
pub const fn variable<W: 'static, const N: usize>(meta: &Metadata<W>) -> (result: [VariableField; N])
    requires valid(meta), meta.count <= u16::MAX, N >= meta.count - meta.fixed_count,
    ensures variable_matches(meta, result@, meta.count as int),
        variable_inverse(meta, result@, (meta.count - meta.fixed_count) as int),
{
    hide(valid); hide(view); hide(count); hide(width); hide(minimum);
    proof { assert(meta.fixed_count <= meta.count) by { reveal(valid); } }
    assert!(N >= meta.count - meta.fixed_count, "variable field count mismatch");
    let mut result = [VariableField { declaration: 0, layout: &Layout::Str }; N];
    let mut index = 0;
    let mut slot = 0;
    proof {
        reveal(valid); reveal_with_fuel(count, 1); reveal_with_fuel(width, 1);
        assert(meta.count == view(meta).len());
        assert(meta.fixed_count == count(view(meta)));
        assert(count(view(meta).take(0)) == 0);
    }
    while index < meta.count
        invariant valid(meta), meta.count <= u16::MAX, N >= meta.count - meta.fixed_count,
            meta.count == view(meta).len(), meta.fixed_count == count(view(meta)),
            index <= meta.count, slot == index - count(view(meta).take(index as int)),
            variable_matches(meta, result@, index as int),
            variable_inverse(meta, result@, slot as int),
        decreases meta.count - index,
    {
        proof { prefix(view(meta), index as int); }
        if let Node::Field { layout, fixed: false, .. } = field(meta, index).node {
            proof {
                assert forall|i: int| 0 <= i < index && !view(meta)[i].fixed implies
                    i - count(view(meta).take(i)) < slot by {
                    prefix(view(meta).take(index as int), i);
                    assert(view(meta).take(index as int).take(i) =~= view(meta).take(i));
                    assert(view(meta).take(index as int)[i] == view(meta)[i]);
                }
            }
            result[slot] = VariableField { declaration: index as u16, layout };
            slot += 1;
        }
        index += 1;
    }
    proof { assert(view(meta).take(index as int) =~= view(meta)); }
    result
}

/// Flat struct header and declaration ordinals, from the same field types.
pub const fn header<W: 'static, const N: usize>(meta: &Metadata<W>) -> (result: [u32; N])
    requires valid(meta), meta.count <= u16::MAX, N == 8 + 2 * meta.count,
    ensures result@[0] == 9, result@[1] == meta.fixed_bytes,
        result@[3] == meta.fixed_count, result@[4] == meta.count - meta.fixed_count,
        forall|i: int| 0 <= i < meta.count ==> result@[8 + 2*i] == i
            && (view(meta)[i].fixed ==> result@[9 + 2*i] == width(view(meta).take(i))),
{
    assert!(N == 8 + 2 * meta.count, "struct header length mismatch");
    let mut result = [0; N];
    result[0] = 9; result[1] = meta.fixed_bytes;
    result[3] = meta.fixed_count as u32; result[4] = (meta.count - meta.fixed_count) as u32;
    let mut index = 0;
    let mut offset = 0;
    while index < meta.count
        invariant valid(meta), meta.count <= u16::MAX, N == 8 + 2 * meta.count,
            index <= meta.count, offset == width(view(meta).take(index as int)),
            result@[0] == 9, result@[1] == meta.fixed_bytes,
            result@[3] == meta.fixed_count, result@[4] == meta.count - meta.fixed_count,
            forall|i: int| 0 <= i < index ==> result@[8 + 2*i] == i
                && (view(meta)[i].fixed ==> result@[9 + 2*i] == width(view(meta).take(i))),
        decreases meta.count - index,
    {
        proof { prefix(view(meta), index as int); }
        let value = field(meta, index);
        result[8 + 2 * index] = index as u32;
        if let Node::Field { fixed: true, .. } = value.node {
            result[9 + 2 * index] = offset;
            offset += value.fixed_bytes;
        }
        index += 1;
    }
    result
}

/// Native fixed boundaries are exact prefix widths of the shared representation.
pub const fn offsets<W: 'static, const N: usize>(meta: &Metadata<W>) -> (result: [u32; N])
    requires valid(meta), N == meta.count + 1, meta.count <= u16::MAX,
        meta.fixed_count == meta.count,
        forall|i: int| 0 <= i < meta.count ==> (#[trigger] view(meta)[i]).fixed && view(meta)[i].width > 0,
    ensures forall|i: int| 0 <= i < N ==> result@[i] == width(view(meta).take(i)),
{
    assert!(N == meta.count + 1, "fixed boundary count mismatch");
    assert!(meta.fixed_count == meta.count, "Fixed requires fixed-kind fields");
    let mut result = [0; N];
    let mut index = 0;
    while index < meta.count
        invariant valid(meta), N == meta.count + 1, meta.count <= u16::MAX,
            meta.fixed_count == meta.count, index <= meta.count,
            forall|i: int| 0 <= i < meta.count ==> (#[trigger] view(meta)[i]).fixed && view(meta)[i].width > 0,
            forall|i: int| 0 <= i <= index ==> result@[i] == width(view(meta).take(i)),
        decreases meta.count - index,
    {
        proof { prefix(view(meta), index as int); }
        let value = field(meta, index);
        assert!(value.fixed_bytes > 0, "Fixed field must have positive width");
        result[index + 1] = result[index] + value.fixed_bytes;
        index += 1;
    }
    result
}

}
