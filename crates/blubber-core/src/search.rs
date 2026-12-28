//! Verified lexicographic byte-slice comparison and binary-search progress bounds.

use core::cmp::Ordering;
use vstd::prelude::*;

verus! {

/// A lookup's matching ordinal or insertion position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Search {
    /// Matching entry, or insertion position in `0..=count` on ordered maps.
    pub index: u32,
    /// Whether the selected key equals the supplied encoded key.
    pub found: bool,
}

/// Two byte sequences agree on a bounded prefix.
pub open spec fn same_prefix(a: Seq<u8>, b: Seq<u8>, n: int) -> bool {
    0 <= n <= a.len() && n <= b.len()
        && forall|i: int| 0 <= i < n ==> #[trigger] a[i] == b[i]
}

/// Strict lexicographic order, including the proper-prefix case.
pub open spec fn lex_less(a: Seq<u8>, b: Seq<u8>) -> bool {
    (a.len() < b.len() && same_prefix(a, b, a.len() as int))
        || exists|i: int| 0 <= i < a.len() && i < b.len()
            && same_prefix(a, b, i) && a[i] < b[i]
}

/// Total lexicographic comparison of two arbitrary byte sequences.
pub open spec fn lex_cmp(a: Seq<u8>, b: Seq<u8>) -> Ordering {
    if lex_less(a, b) {
        Ordering::Less
    } else if lex_less(b, a) {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// The comparator returns exactly the total byte-sequence order.
pub open spec fn lex_total(result: Ordering, a: Seq<u8>, b: Seq<u8>) -> bool {
    (result == Ordering::Less) == lex_less(a, b)
        && (result == Ordering::Greater) == lex_less(b, a)
        && (result == Ordering::Equal) == (a == b)
}

/// Equality is reported iff the complete byte sequences are identical.
pub open spec fn lex_equal_iff(result: Ordering, a: Seq<u8>, b: Seq<u8>) -> bool {
    (result == Ordering::Equal) == (a == b)
}

/// A less-than witness is the first difference or the shorter sequence's end.
pub open spec fn lex_witness(a: Seq<u8>, b: Seq<u8>, i: int) -> bool {
    same_prefix(a, b, i) && i < b.len()
        && (i == a.len() || (i < a.len() && a[i] < b[i]))
}

proof fn less_witness(a: Seq<u8>, b: Seq<u8>) -> (i: int)
    requires lex_less(a, b),
    ensures lex_witness(a, b, i),
{
    if a.len() < b.len() && same_prefix(a, b, a.len() as int) {
        a.len() as int
    } else {
        choose|i: int| 0 <= i < a.len() && i < b.len()
            && same_prefix(a, b, i) && a[i] < b[i]
    }
}

/// Reversing the operands reverses their strict order.
pub proof fn lex_antisymmetric(a: Seq<u8>, b: Seq<u8>)
    ensures !(lex_less(a, b) && lex_less(b, a)),
{
    if lex_less(a, b) && lex_less(b, a) {
        let i = less_witness(a, b);
        let j = less_witness(b, a);
        if i < j { assert(b[i] == a[i]); }
        else if j < i { assert(a[j] == b[j]); }
    }
}

/// Byte-sequence lexicographic order is transitive for arbitrary lengths.
pub proof fn lex_transitive(a: Seq<u8>, b: Seq<u8>, c: Seq<u8>)
    requires lex_less(a, b), lex_less(b, c),
    ensures lex_less(a, c),
{
    let i = less_witness(a, b);
    let j = less_witness(b, c);
    let k = if i <= j { i } else { j };
    assert(same_prefix(a, c, k)) by {
        assert forall|p: int| 0 <= p < k implies #[trigger] a[p] == c[p] by {
            assert(a[p] == b[p]);
            assert(b[p] == c[p]);
        }
    }
    if i < j { assert(b[i] == c[i]); }
    else if j < i { assert(a[j] == b[j]); }
    assert(lex_witness(a, c, k));
    if k < a.len() {
        assert(exists|p: int| 0 <= p < a.len() && p < c.len()
            && same_prefix(a, c, p) && a[p] < c[p]);
    }
}

/// Equal byte sequences admit neither strict direction.
pub proof fn lex_irreflexive(a: Seq<u8>, b: Seq<u8>)
    requires a == b,
    ensures !lex_less(a, b), !lex_less(b, a),
{
    if lex_less(a, b) {
        let _i = less_witness(a, b);
    }
}

// The executable scan supplies the first differing position or a sequence end.
proof fn compare_at(a: Seq<u8>, b: Seq<u8>, i: int, result: Ordering)
    requires
        same_prefix(a, b, i),
        i == a.len() || i == b.len() || a[i] != b[i],
        result == if i == a.len() {
            if i == b.len() { Ordering::Equal } else { Ordering::Less }
        } else if i == b.len() { Ordering::Greater }
        else if a[i] < b[i] { Ordering::Less } else { Ordering::Greater },
    ensures lex_total(result, a, b),
{
    if result == Ordering::Equal {
        assert(a =~= b);
        lex_irreflexive(a, b);
    } else {
        if result == Ordering::Less {
            assert(lex_witness(a, b, i));
            if i < a.len() {
                assert(exists|p: int| 0 <= p < a.len() && p < b.len()
                    && same_prefix(a, b, p) && a[p] < b[p]);
            }
        } else {
            assert(same_prefix(b, a, i));
            assert(lex_witness(b, a, i));
            if i < b.len() {
                assert(exists|p: int| 0 <= p < b.len() && p < a.len()
                    && same_prefix(b, a, p) && b[p] < a[p]);
            }
        }
        lex_antisymmetric(a, b);
        if a == b { lex_irreflexive(a, b); }
    }
}

/// Byte-swap of a little-endian 64-bit word into big-endian order for unsigned comparison.
#[verifier::opaque]
pub open spec fn be64_raw(raw: u64) -> u64 {
    (((raw & 0x00000000000000ffu64) << 56)
        | ((raw & 0x000000000000ff00u64) << 40)
        | ((raw & 0x0000000000ff0000u64) << 24)
        | ((raw & 0x00000000ff000000u64) << 8)
        | ((raw & 0x000000ff00000000u64) >> 8)
        | ((raw & 0x0000ff0000000000u64) >> 24)
        | ((raw & 0x00ff000000000000u64) >> 40)
        | ((raw & 0xff00000000000000u64) >> 56))
}

#[inline(always)]
fn be64(raw: u64) -> (result: u64)
    ensures
        result == be64_raw(raw),
    no_unwind
{
    proof { reveal(be64_raw); }
    ((raw & 0x00000000000000ffu64) << 56)
        | ((raw & 0x000000000000ff00u64) << 40)
        | ((raw & 0x0000000000ff0000u64) << 24)
        | ((raw & 0x00000000ff000000u64) << 8)
        | ((raw & 0x000000ff00000000u64) >> 8)
        | ((raw & 0x0000ff0000000000u64) >> 24)
        | ((raw & 0x00ff000000000000u64) >> 40)
        | ((raw & 0xff00000000000000u64) >> 56)
}

/// Returns the subslice `bytes[start..start + len]` using `split_at` so `no_unwind` holds.
#[inline(always)]
pub(crate) fn subslice(bytes: &[u8], start: usize, len: usize) -> (result: &[u8])
    requires start + len <= bytes.len(),
    ensures result@ == bytes@.subrange(start as int, (start + len) as int),
    no_unwind
{
    let (_, tail) = bytes.split_at(start);
    let (sub, _) = tail.split_at(len);
    proof { assert(sub@ =~= bytes@.subrange(start as int, (start + len) as int)); }
    sub
}

proof fn be64_order_proof(a: u64, b: u64, left: Seq<u8>, right: Seq<u8>, result: Ordering)
    requires left.len() == 8, right.len() == 8,
        a == be64_raw(vstd::bytes::spec_u64_from_le_bytes(left)),
        b == be64_raw(vstd::bytes::spec_u64_from_le_bytes(right)),
        result == if a < b { Ordering::Less } else if a > b { Ordering::Greater } else { Ordering::Equal },
    ensures lex_total(result, left, right),
{
    reveal(be64_raw);
    let raw_a = vstd::bytes::spec_u64_from_le_bytes(left);
    let raw_b = vstd::bytes::spec_u64_from_le_bytes(right);
    vstd::bytes::lemma_auto_spec_u64_to_from_le_bytes();
    vstd::bytes::spec_u64_to_le_bytes_to_open(raw_a);
    vstd::bytes::spec_u64_to_le_bytes_to_open(raw_b);
    assert(vstd::bytes::spec_u64_to_le_bytes_open(raw_a) == left);
    assert(vstd::bytes::spec_u64_to_le_bytes_open(raw_b) == right);
    let a0 = left[0]; let a1 = left[1]; let a2 = left[2]; let a3 = left[3];
    let a4 = left[4]; let a5 = left[5]; let a6 = left[6]; let a7 = left[7];
    assert(raw_a == (((a0 as u64) << 0) | ((a1 as u64) << 8) | ((a2 as u64) << 16) | ((a3 as u64) << 24) | ((a4 as u64) << 32) | ((a5 as u64) << 40) | ((a6 as u64) << 48) | ((a7 as u64) << 56))) by(bit_vector)
        requires ((raw_a & 0xff) as u8) == a0, (((raw_a >> 8) & 0xff) as u8) == a1, (((raw_a >> 16) & 0xff) as u8) == a2, (((raw_a >> 24) & 0xff) as u8) == a3, (((raw_a >> 32) & 0xff) as u8) == a4, (((raw_a >> 40) & 0xff) as u8) == a5, (((raw_a >> 48) & 0xff) as u8) == a6, (((raw_a >> 56) & 0xff) as u8) == a7;
    assert(a == (((a0 as u64) << 56) | ((a1 as u64) << 48) | ((a2 as u64) << 40) | ((a3 as u64) << 32) | ((a4 as u64) << 24) | ((a5 as u64) << 16) | ((a6 as u64) << 8) | ((a7 as u64) << 0))) by(bit_vector)
        requires raw_a == (((a0 as u64) << 0) | ((a1 as u64) << 8) | ((a2 as u64) << 16) | ((a3 as u64) << 24) | ((a4 as u64) << 32) | ((a5 as u64) << 40) | ((a6 as u64) << 48) | ((a7 as u64) << 56)), a == (((raw_a & 0x00000000000000ffu64) << 56) | ((raw_a & 0x000000000000ff00u64) << 40) | ((raw_a & 0x0000000000ff0000u64) << 24) | ((raw_a & 0x00000000ff000000u64) << 8) | ((raw_a & 0x000000ff00000000u64) >> 8) | ((raw_a & 0x0000ff0000000000u64) >> 24) | ((raw_a & 0x00ff000000000000u64) >> 40) | ((raw_a & 0xff00000000000000u64) >> 56));
    let b0 = right[0]; let b1 = right[1]; let b2 = right[2]; let b3 = right[3];
    let b4 = right[4]; let b5 = right[5]; let b6 = right[6]; let b7 = right[7];
    assert(raw_b == (((b0 as u64) << 0) | ((b1 as u64) << 8) | ((b2 as u64) << 16) | ((b3 as u64) << 24) | ((b4 as u64) << 32) | ((b5 as u64) << 40) | ((b6 as u64) << 48) | ((b7 as u64) << 56))) by(bit_vector)
        requires ((raw_b & 0xff) as u8) == b0, (((raw_b >> 8) & 0xff) as u8) == b1, (((raw_b >> 16) & 0xff) as u8) == b2, (((raw_b >> 24) & 0xff) as u8) == b3, (((raw_b >> 32) & 0xff) as u8) == b4, (((raw_b >> 40) & 0xff) as u8) == b5, (((raw_b >> 48) & 0xff) as u8) == b6, (((raw_b >> 56) & 0xff) as u8) == b7;
    assert(b == (((b0 as u64) << 56) | ((b1 as u64) << 48) | ((b2 as u64) << 40) | ((b3 as u64) << 32) | ((b4 as u64) << 24) | ((b5 as u64) << 16) | ((b6 as u64) << 8) | ((b7 as u64) << 0))) by(bit_vector)
        requires raw_b == (((b0 as u64) << 0) | ((b1 as u64) << 8) | ((b2 as u64) << 16) | ((b3 as u64) << 24) | ((b4 as u64) << 32) | ((b5 as u64) << 40) | ((b6 as u64) << 48) | ((b7 as u64) << 56)), b == (((raw_b & 0x00000000000000ffu64) << 56) | ((raw_b & 0x000000000000ff00u64) << 40) | ((raw_b & 0x0000000000ff0000u64) << 24) | ((raw_b & 0x00000000ff000000u64) << 8) | ((raw_b & 0x000000ff00000000u64) >> 8) | ((raw_b & 0x0000ff0000000000u64) >> 24) | ((raw_b & 0x00ff000000000000u64) >> 40) | ((raw_b & 0xff00000000000000u64) >> 56));
    assert(((((a0 as u64) << 56) | ((a1 as u64) << 48) | ((a2 as u64) << 40) | ((a3 as u64) << 32) | ((a4 as u64) << 24) | ((a5 as u64) << 16) | ((a6 as u64) << 8) | ((a7 as u64) << 0)) < (((b0 as u64) << 56) | ((b1 as u64) << 48) | ((b2 as u64) << 40) | ((b3 as u64) << 32) | ((b4 as u64) << 24) | ((b5 as u64) << 16) | ((b6 as u64) << 8) | ((b7 as u64) << 0))) == (if a0 != b0 { a0 < b0 } else { if a1 != b1 { a1 < b1 } else { if a2 != b2 { a2 < b2 } else { if a3 != b3 { a3 < b3 } else { if a4 != b4 { a4 < b4 } else { if a5 != b5 { a5 < b5 } else { if a6 != b6 { a6 < b6 } else { a7 < b7 } } } } } } })) by(bit_vector);
    assert(((((a0 as u64) << 56) | ((a1 as u64) << 48) | ((a2 as u64) << 40) | ((a3 as u64) << 32) | ((a4 as u64) << 24) | ((a5 as u64) << 16) | ((a6 as u64) << 8) | ((a7 as u64) << 0)) == (((b0 as u64) << 56) | ((b1 as u64) << 48) | ((b2 as u64) << 40) | ((b3 as u64) << 32) | ((b4 as u64) << 24) | ((b5 as u64) << 16) | ((b6 as u64) << 8) | ((b7 as u64) << 0))) == (a0 == b0 && a1 == b1 && a2 == b2 && a3 == b3 && a4 == b4 && a5 == b5 && a6 == b6 && a7 == b7)) by(bit_vector);
    let k = if a0 != b0 { 0int } else { if a1 != b1 { 1int } else { if a2 != b2 { 2int } else { if a3 != b3 { 3int } else { if a4 != b4 { 4int } else { if a5 != b5 { 5int } else { if a6 != b6 { 6int } else { if a7 != b7 { 7int } else { 8int } } } } } } } };
    assert(same_prefix(left, right, k)) by {
        assert forall|i: int| 0 <= i < k implies left[i] == right[i] by {}
    }
    compare_at(left, right, k, result);
}

#[inline(always)]
fn decoded_block_order(
    raw_a: u64,
    raw_b: u64,
    Ghost(left): Ghost<Seq<u8>>,
    Ghost(right): Ghost<Seq<u8>>,
) -> (result: Ordering)
    requires left.len() == 8, right.len() == 8,
        raw_a == vstd::bytes::spec_u64_from_le_bytes(left),
        raw_b == vstd::bytes::spec_u64_from_le_bytes(right),
    ensures lex_total(result, left, right),
    no_unwind
{
    let a = be64(raw_a);
    let b = be64(raw_b);
    let result = if a < b { Ordering::Less } else if a > b { Ordering::Greater } else { Ordering::Equal };
    proof { be64_order_proof(a, b, left, right, result); }
    result
}

proof fn block_order_at(left: Seq<u8>, right: Seq<u8>, at: int, order: Ordering)
    requires at + 8 <= left.len(), at + 8 <= right.len(), same_prefix(left, right, at),
        lex_total(order, left.subrange(at, at + 8), right.subrange(at, at + 8)),
        order != Ordering::Equal,
    ensures lex_total(order, left, right),
{
    let a = left.subrange(at, at + 8);
    let b = right.subrange(at, at + 8);
    let k = if order == Ordering::Less { less_witness(a, b) } else { less_witness(b, a) };
    assert(same_prefix(left, right, at + k)) by {
        assert forall|i: int| 0 <= i < at + k implies left[i] == right[i] by {
            if i >= at { assert(a[i - at] == b[i - at]); }
        }
    }
    compare_at(left, right, at + k, order);
}

/// Compares arbitrary byte slices lexicographically with a bounded scalar loop.
///
/// Equal prefixes sort by length. No allocation, user callback, alignment assumption
/// or platform memcmp is used.
pub fn compare_keys(left: &[u8], right: &[u8]) -> (result: Ordering)
    ensures lex_total(result, left@, right@), lex_equal_iff(result, left@, right@),
    no_unwind
{
    let mut at = 0usize;
    while at < left.len() && at < right.len()
        invariant same_prefix(left@, right@, at as int),
        decreases left.len() - at,
    {
        if left[at] < right[at] {
            proof { compare_at(left@, right@, at as int, Ordering::Less); }
            return Ordering::Less;
        }
        if left[at] > right[at] {
            proof { compare_at(left@, right@, at as int, Ordering::Greater); }
            return Ordering::Greater;
        }
        at += 1;
    }
    let result = if left.len() < right.len() { Ordering::Less }
        else if left.len() > right.len() { Ordering::Greater }
        else { Ordering::Equal };
    proof { compare_at(left@, right@, at as int, result); }
    result
}

/// Compares two arbitrary-length byte slices in exact lexicographic order.
///
/// Designed for both fixed-width keys and variable-length keys such as UTF-8 strings
/// (`PagedMap<Str, V>`, `Set<Str>`). Shorter prefixes sort before longer slices with the
/// same prefix. Compares 8-byte blocks while at least 8 bytes remain in both slices, then
/// finishes with a bounded scalar loop over the remaining tail.
/// No allocation, user callback, alignment assumption or platform memcmp is used.
pub fn compare_lex_bytes(left: &[u8], right: &[u8]) -> (result: Ordering)
    ensures
        lex_total(result, left@, right@),
        lex_equal_iff(result, left@, right@),
        result == lex_cmp(left@, right@),
    no_unwind
{
    let min_len = if left.len() <= right.len() { left.len() } else { right.len() };
    let mut at = 0usize;
    while min_len - at >= 8
        invariant
            at <= min_len,
            min_len <= left.len(),
            min_len <= right.len(),
            min_len == left.len() || min_len == right.len(),
            same_prefix(left@, right@, at as int),
        decreases min_len - at,
    {
        let end = crate::words::add_bounded(at, 8);
        let a = crate::words::key_word64(subslice(left, at, 8));
        let b = crate::words::key_word64(subslice(right, at, 8));
        let ghost x = left@.subrange(at as int, end as int);
        let ghost y = right@.subrange(at as int, end as int);
        if a != b {
            let order = decoded_block_order(a, b, Ghost(x), Ghost(y));
            proof { block_order_at(left@, right@, at as int, order); }
            return order;
        }
        proof {
            vstd::bytes::lemma_auto_spec_u64_to_from_le_bytes();
            assert(vstd::bytes::spec_u64_to_le_bytes(a) == x);
            assert(vstd::bytes::spec_u64_to_le_bytes(b) == y);
            assert(x == y);
            assert(same_prefix(left@, right@, end as int)) by {
                assert forall|i: int| 0 <= i < end implies left@[i] == right@[i] by {
                    if i >= at { assert(x[i - at] == y[i - at]); }
                }
            }
        }
        at = end;
    }
    while at < min_len
        invariant
            at <= min_len,
            min_len <= left.len(),
            min_len <= right.len(),
            min_len == left.len() || min_len == right.len(),
            same_prefix(left@, right@, at as int),
        decreases min_len - at,
    {
        if left[at] < right[at] {
            proof { compare_at(left@, right@, at as int, Ordering::Less); }
            return Ordering::Less;
        }
        if left[at] > right[at] {
            proof { compare_at(left@, right@, at as int, Ordering::Greater); }
            return Ordering::Greater;
        }
        at = crate::words::add_bounded(at, 1);
    }
    let result = if left.len() < right.len() {
        Ordering::Less
    } else if left.len() > right.len() {
        Ordering::Greater
    } else {
        Ordering::Equal
    };
    proof { compare_at(left@, right@, at as int, result); }
    result
}

/// `lex_cmp` is reflexive on identical byte sequences.
pub proof fn lex_cmp_reflexive(a: Seq<u8>)
    ensures lex_cmp(a, a) == Ordering::Equal,
{
    lex_irreflexive(a, a);
}

/// `lex_cmp` reverses strict order when operands are swapped.
pub proof fn lex_cmp_antisymmetric(a: Seq<u8>, b: Seq<u8>)
    ensures
        (lex_cmp(a, b) == Ordering::Less) == (lex_cmp(b, a) == Ordering::Greater),
        (lex_cmp(a, b) == Ordering::Equal) == (a == b),
{
    lex_antisymmetric(a, b);
    if a == b {
        lex_irreflexive(a, b);
    } else {
        lex_diff_trichotomy(a, b, 0);
    }
}

proof fn lex_diff_trichotomy(a: Seq<u8>, b: Seq<u8>, at: int)
    requires 0 <= at, same_prefix(a, b, at),
    ensures lex_less(a, b) || lex_less(b, a) || a == b,
    decreases (if a.len() <= b.len() { a.len() } else { b.len() }) - at,
{
    if at == a.len() {
        if at == b.len() {
            assert(a =~= b);
        } else {
            assert(lex_less(a, b));
        }
    } else if at == b.len() {
        assert(same_prefix(b, a, at));
        assert(lex_less(b, a));
    } else if a[at] < b[at] {
        assert(lex_less(a, b));
    } else if b[at] < a[at] {
        assert(same_prefix(b, a, at));
        assert(lex_less(b, a));
    } else {
        assert(same_prefix(a, b, at + 1));
        lex_diff_trichotomy(a, b, at + 1);
    }
}

/// `lex_cmp` is transitive for strict less-than comparisons.
pub proof fn lex_cmp_transitive(a: Seq<u8>, b: Seq<u8>, c: Seq<u8>)
    requires lex_cmp(a, b) == Ordering::Less, lex_cmp(b, c) == Ordering::Less,
    ensures lex_cmp(a, c) == Ordering::Less,
{
    lex_transitive(a, b, c);
}

/// Worst-case binary-search probe budget: zero for empty, one plus the half-range budget.
pub open spec fn search_budget(count: nat) -> nat
    decreases count,
{
    if count == 0 { 0 } else { 1 + search_budget(count / 2) }
}

proof fn budget_monotone(a: nat, b: nat)
    requires a <= b,
    ensures search_budget(a) <= search_budget(b),
    decreases b,
{
    if a > 0 { budget_monotone(a / 2, b / 2); }
}

/// Each nonterminal binary-search probe halves the remaining range and consumes one budget.
pub proof fn search_progress(old: nat, new: nat)
    requires old > 0, new <= old / 2,
    ensures new < old, search_budget(new) + 1 <= search_budget(old),
{
    budget_monotone(new, old / 2);
}

} // verus!
