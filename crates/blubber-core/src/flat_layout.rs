//! Integer-only schema tables and const certification of exact immutable words.
//!
//! Every record occupies eight words. Field records precede their owning node;
//! child nodes precede the field records. Word indices are absolute in the table.
#![cfg_attr(verus_only, allow(missing_docs))]
use vstd::prelude::*;

verus! {

/// Number of words in every node or field record.
pub const RECORD_WORDS: usize = 8;

/// Internal metadata certificate for a flat integer schema table, root word index,
/// and depth budget. Exposed only as the payload of [`crate::Layout::Flat`].
///
/// `#[repr(C)]` keeps `words` at `+0..+16` so its `loc + 12..loc + 16` sits in the
/// zero upper half of the slice length on Solana `sBPF v0`.
#[doc(hidden)]
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlatTable {
    words: &'static [u32],
    root: u32,
    budget: usize,
}

/// Valid flat node tags, including shared scalar, aggregate, float, and fixed-option tags.
pub open spec fn is_node_tag(tag: u32) -> bool {
    1 <= tag && tag <= 15 && tag != 10 && tag != 12
}

/// Returns whether `tag` identifies a valid flat node record.
#[inline(always)]
pub const fn node_tag(tag: u32) -> (result: bool)
    ensures result == is_node_tag(tag),
    no_unwind
{
    let res = tag <= 15 && ((0xEBFEu32 >> tag) & 1u32) != 0;
    proof {
        assert((tag <= 15u32 && ((0xEBFEu32 >> tag) & 1u32) != 0u32)
            == (1u32 <= tag && tag <= 15u32 && tag != 10u32 && tag != 12u32)) by(bit_vector);
    }
    res
}

/// Valid flat leaf tags (scalars, floats, and UTF-8 strings).
pub open spec fn is_leaf_tag(tag: u32) -> bool {
    1 <= tag && tag <= 14 && (tag <= 5 || tag >= 13)
}

/// Returns whether `tag` identifies a valid flat leaf node.
#[inline(always)]
pub const fn leaf_tag(tag: u32) -> (result: bool)
    ensures result == is_leaf_tag(tag),
    no_unwind
{
    let res = tag <= 14 && ((0x603Eu32 >> tag) & 1u32) != 0;
    proof {
        assert((tag <= 14u32 && ((0x603Eu32 >> tag) & 1u32) != 0u32)
            == (1u32 <= tag && tag <= 14u32 && (tag <= 5u32 || tag >= 13u32))) by(bit_vector);
    }
    res
}

/// Fixed-width leaf node tags.
#[verifier::inline]
pub open spec fn is_fixed_leaf_tag(tag: u32) -> bool {
    1 <= tag && tag <= 14 && (tag <= 4 || tag >= 13)
}

/// Returns whether `tag` identifies a fixed-width leaf node.
#[inline(always)]
pub const fn fixed_leaf_tag(tag: u32) -> (result: bool)
    ensures result == is_fixed_leaf_tag(tag),
    no_unwind
{
    matches!(tag, 1..=4 | 13..=14)
}

/// A supported integer width.
pub open spec fn number_width(width: int) -> bool {
    width == 1 || width == 2 || width == 4 || width == 8 || width == 16
}

/// Fixed kind is determined by the node tag, struct field counts and enum width.
pub open spec fn is_fixed(words: Seq<u32>, at: int) -> bool {
    is_fixed_leaf_tag(words[at]) || (words[at] == 9 && words[at + 4] == 0)
        || (words[at] == 11 && words[at + 1] > 0)
        || words[at] == 15
}

/// Certified sufficient condition for a fixed type with no invalid bit patterns.
/// A zero struct flag retains the ordinary validator for older table producers.
pub open spec fn unrestricted(words: Seq<u32>, at: int) -> bool {
    words[at] == 1 || words[at] == 2 || words[at] == 4
        || (words[at] == 9 && words[at+6] == 1)
}

/// Every field of a flagged fixed struct is itself unrestricted.
#[verifier::opaque]
pub open spec fn unrestricted_fields(words: Seq<u32>, start: int, count: int) -> bool {
    forall|i:int| 0 <= i < count ==>
        #[trigger] unrestricted(words, words[start+8*i+3] as int)
}

/// Local field-record relation. Field children are earlier aligned node records.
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

/// Local validity of a variant slot, including unreferenced slots.
pub open spec fn variant_valid(words: Seq<u32>, at: int) -> bool {
    &&& 0 <= at && at % 8 == 0 && at + 8 <= words.len()
    &&& words[at] == 12 && words[at + 1] <= 255
    &&& words[at + 4] == 0 && words[at + 5] == 0
    &&& words[at + 6] == 0 && words[at + 7] == 0
    &&& if words[at + 2] == 0 { words[at + 3] == 0 }
        else {
            let child = words[at + 3] as int;
            words[at + 2] == 1 && child < at && child % 8 == 0 && is_node_tag(words[child])
        }
}

/// A unit record consumes no child depth.
pub open spec fn variant_depth(words: Seq<u32>, at: int) -> int {
    if words[at + 2] == 0 { 0 }
    else { words[words[at + 3] as int + 2] as int }
}

/// A unit record has zero active payload width.
pub open spec fn variant_width(words: Seq<u32>, at: int) -> int {
    if words[at + 2] == 0 { 0 }
    else { words[words[at + 3] as int + 1] as int }
}

/// Per-variant constraints imposed by its owning enum.
pub open spec fn enum_variant_valid(words: Seq<u32>, root: int, i: int) -> bool {
    let start = words[root + 5] as int;
    let at = start + 8*i;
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

/// Exact enum block geometry, maximum child depth, and tight fixed slot width.
#[verifier::opaque]
pub open spec fn enum_node_valid(words: Seq<u32>, root: int) -> bool {
    let count = words[root + 3] as int;
    let start = words[root + 5] as int;
    &&& 1 <= count <= 256
    &&& start + 8*count == root && start % 8 == 0
    &&& words[root + 4] == 0 && words[root + 6] == 0 && words[root + 7] == 0
    &&& forall|i:int| 0 <= i < count ==> #[trigger] enum_variant_valid(words, root, i)
    &&& exists|i:int| 0 <= i < count
        && #[trigger] variant_depth(words, start + 8*i) + 1 == words[root + 2]
    &&& (words[root + 1] > 0 ==> exists|i:int| 0 <= i < count
        && #[trigger] variant_width(words, start + 8*i) + 1 == words[root + 1])
}

/// First matching variant index, or the count if the tag is undeclared.
pub open spec fn variant_index(words: Seq<u32>, root: int, tag: u8, i: int) -> int
    decreases words[root+3] - i,
{
    if i >= words[root+3] || words[words[root+5] + 8*i + 1] == tag { i }
    else { variant_index(words, root, tag, i+1) }
}

/// A struct's two declaration-ordered field spans merge to dense ordinals.
pub open spec fn struct_fields(
    words: Seq<u32>, at: int, start: int, nf: int, nv: int,
    i: int, j: int, offset: int, depth: int,
) -> bool
    decreases nf + nv - i - j,
{
    if !(0 <= i <= nf && 0 <= j <= nv) { false }
    else if i == nf && j == nv { offset == words[at + 1] }
    else if i < nf && (j == nv || words[start + 8*i + 1] <= words[start + 8*(nf+j) + 1]) {
        let f = start + 8*i;
        let child = words[f + 3] as int;
        &&& field_valid(words, f) && child < start
        &&& words[f + 1] == i + j && words[f + 2] == offset
        &&& words[start+8*(i+j)+4] == i
        &&& is_fixed(words, child) && words[child + 1] > 0
        &&& offset + words[child + 1] <= u32::MAX
        &&& words[child + 2] < depth
        &&& struct_fields(words, at, start, nf, nv, i+1, j,
                offset + words[child + 1], depth)
    } else {
        let f = start + 8*(nf+j);
        let child = words[f + 3] as int;
        &&& field_valid(words, f) && child < start
        &&& words[f + 1] == i + j && words[f + 2] == 0
        &&& words[start+8*(i+j)+4] == nf+j
        &&& !is_fixed(words, child) && words[child + 2] < depth
        &&& struct_fields(words, at, start, nf, nv, i, j+1, offset, depth)
    }
}

proof fn struct_field_member(
    words: Seq<u32>, at: int, start: int, nf: int, nv: int,
    i: int, j: int, offset: int, depth: int, index: int,
)
    requires struct_fields(words, at, start, nf, nv, i, j, offset, depth),
        (i <= index < nf || nf+j <= index < nf+nv),
    ensures field_valid(words, start+8*index)
        && words[start+8*index+3] < start,
    decreases nf+nv-i-j,
{
    reveal_with_fuel(struct_fields, 2);
    if i < nf && (j == nv || words[start+8*i+1] <= words[start+8*(nf+j)+1]) {
        if index != i {
            struct_field_member(words, at, start, nf, nv, i+1, j,
                offset+words[words[start+8*i+3] as int+1], depth, index);
        }
    } else if index != nf+j {
        struct_field_member(words, at, start, nf, nv, i, j+1, offset, depth, index);
    }
}

proof fn struct_declaration_member(
    words: Seq<u32>, at: int, start: int, nf: int, nv: int,
    i: int, j: int, offset: int, depth: int, declaration: int,
)
    requires struct_fields(words,at,start,nf,nv,i,j,offset,depth),
        i+j <= declaration < nf+nv,
    ensures {
        let index=words[start+8*declaration+4] as int;
        0 <= index < nf+nv && words[start+8*index+1]==declaration
    },
    decreases nf+nv-i-j,
{
    reveal_with_fuel(struct_fields,2);
    if i<nf && (j==nv || words[start+8*i+1] <= words[start+8*(nf+j)+1]) {
        if declaration>i+j {
            struct_declaration_member(words,at,start,nf,nv,i+1,j,
                offset+words[words[start+8*i+3] as int+1],depth,declaration);
        }
    } else if declaration>i+j {
        struct_declaration_member(words,at,start,nf,nv,i,j+1,offset,depth,declaration);
    }
}

/// Depth of the child selected by one field record.
pub open spec fn field_depth(words: Seq<u32>, start: int, index: int) -> int {
    words[words[start + 8*index + 3] as int + 2] as int
}

/// Local node relation, including exact header domains and child spans.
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
            &&& words[f + 1] == 0 && words[f + 2] == 0 && words[f+4] == 0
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
            &&& start + 8*(nf+nv) == at
            &&& words[at + 6] <= 1 && words[at + 7] == 0
            &&& (words[at+6] == 1 ==> nv == 0 && unrestricted_fields(words, start, nf))
            &&& (nv > 0 || words[at + 1] > 0)
            &&& struct_fields(words, at, start, nf, nv, 0, 0, 0, words[at + 2] as int)
            &&& exists|i:int| 0 <= i < nf+nv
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

/// Complete table validity, with an exact admitted root and node-depth budget.
pub open spec fn layout_valid(words: Seq<u32>, root: int, budget: int) -> bool {
    &&& 0 < budget <= crate::MAX_DEPTH
    &&& words.len() > 0 && words.len() % 8 == 0 && words.len() <= u32::MAX
    &&& 0 <= root < words.len() && root % 8 == 0
    &&& is_node_tag(words[root])
    &&& forall|i:int| 0 <= i < words.len()/8 ==>
        (#[trigger] node_valid(words, 8*i, budget) || field_valid(words, 8*i)
            || variant_valid(words, 8*i))
}

impl FlatTable {
    #[verifier::type_invariant]
    spec fn invariant(self) -> bool { self.valid() }

    /// Returns the certified metadata fact without rechecking table words.
    #[inline(always)]
    pub const fn witness(self)
        ensures self.valid(), node_valid(self.view(), self.root_index(), self.depth_budget()),
    { proof {
        use_type_invariant(&self);
        assert(node_valid(self.words@, 8*(self.root/8), self.budget as int)
            || field_valid(self.words@, 8*(self.root/8)) || variant_valid(self.words@, 8*(self.root/8)));
    } }

    /// Selects an aligned node from this already certified table.
    /// Only the requested root's bounds and tag are inspected.
    pub const fn subroot(self, root: usize) -> (result: Option<Self>)
        ensures result.is_some() == (root < self.view().len() && root % 8 == 0
            && is_node_tag(self.view()[root as int])),
            result.is_some() ==> result.unwrap().valid()
                && result.unwrap().view() == self.view()
                && result.unwrap().root_index() == root
                && result.unwrap().depth_budget() == self.depth_budget(),
    {
        proof { use_type_invariant(&self); }
        if root >= self.words.len() || !root.is_multiple_of(8)
            || !node_tag(self.words[root]) { return None; }
        Some(Self { words: self.words, root: root as u32, budget: self.budget })
    }

    /// Reads one word from the root's eight-word node header (crate-internal unchecked fast path).
    #[inline(always)]
    pub(crate) const fn header(self, slot: usize) -> (result: u32)
        requires slot < 8,
        ensures result == self.view()[self.root_index() + slot], self.valid(),
    {
        proof { use_type_invariant(&self); }
        self.words[(self.root as usize).wrapping_add(slot)]
    }

    /// Reads one word from the root's eight-word node header, returning `None` if `slot >= 8`.
    #[doc(hidden)]
    #[inline(always)]
    pub const fn try_header(self, slot: usize) -> (result: Option<u32>)
        ensures result == if slot < 8 { Some(self.view()[self.root_index() + slot]) } else { None },
            self.valid(),
    {
        proof { use_type_invariant(&self); }
        if slot < 8 {
            Some(self.words[(self.root as usize).wrapping_add(slot)])
        } else {
            None
        }
    }


    /// Exposes the checked root's local record relation to kernel proofs.
    pub proof fn metadata(self)
        requires self.valid(),
        ensures node_valid(self.view(), self.root_index(), self.depth_budget()),
    {
        assert(node_valid(self.words@, 8*(self.root/8), self.budget as int)
            || field_valid(self.words@, 8*(self.root/8)) || variant_valid(self.words@, 8*(self.root/8)));
    }

    /// Reuses complete table validity at another aligned node.
    pub proof fn retarget_valid(self, root: int)
        requires self.valid(), 0 <= root < self.view().len(), root % 8 == 0,
            is_node_tag(self.view()[root]),
        ensures self.retarget(root).valid(), self.retarget(root).view() == self.view(),
            self.retarget(root).root_index() == root,
            self.retarget(root).depth_budget() == self.depth_budget(),
            node_valid(self.view(), root, self.depth_budget()),
    {
        assert(node_valid(self.words@, 8*(root/8), self.budget as int)
            || field_valid(self.words@, 8*(root/8)) || variant_valid(self.words@, 8*(root/8)));
    }

    /// Every enum payload inherits an earlier certified node and a smaller depth.
    pub(crate) proof fn variant_metadata(self, index: int)
        requires self.valid(), self.view()[self.root_index()] == 11,
            0 <= index < self.view()[self.root_index()+3],
        ensures
            enum_variant_valid(self.view(), self.root_index(), index),
            ({
                let w = self.view();
                let r = self.root_index();
                let at = w[r+5] + 8*index;
                let child = w[at+3] as int;
                &&& 0 <= at && at+8 <= r
                &&& w[at+2] == 1 ==> self.retarget(child).valid()
                    && self.retarget(child).root_index() == child
                    && self.retarget(child).view() == w
                    && node_valid(w, child, self.depth_budget())
            }),
    {
        self.metadata();
        reveal(enum_node_valid);
        let w = self.view();
        let at = w[self.root_index()+5] + 8*index;
        assert(enum_variant_valid(w, self.root_index(), index));
        if w[at+2] == 1 { self.retarget_valid(w[at+3] as int); }
    }

    /// Finds a declared byte tag and returns the absolute record index.
    pub(crate) fn find_variant(self, tag: u8) -> (result: Option<usize>)
        requires self.view()[self.root_index()] == 11,
        ensures
            self.valid(),
            ({
                let w = self.view();
                let r = self.root_index();
                let i = variant_index(w, r, tag, 0);
                &&& 0 <= i <= w[r+3]
                &&& result.is_some() == (i < w[r+3])
                &&& result.is_some() ==> result.unwrap() == w[r+5] + 8*i
            }),
    {
        self.witness();
        let start = self.header(5) as usize;
        let count = self.header(3) as usize;
        let ghost w = self.view();
        let ghost r = self.root_index();
        proof { reveal(enum_node_valid); }
        let mut i = 0usize;
        while i < count
            invariant self.valid(), w == self.view(), r == self.root_index(),
                start == w[r+5], count == w[r+3], start + 8*count == r, i <= count,
                variant_index(w, r, tag, 0) == variant_index(w, r, tag, i as int),
            decreases count-i,
        {
            let at = start + 8*i;
            proof { reveal_with_fuel(variant_index, 2); }
            if self.words[at+1] == tag as u32 { return Some(at); }
            i += 1;
        }
        proof { reveal_with_fuel(variant_index, 1); }
        None
    }

    /// Inherits the child of a selected enum record, if it has a payload.
    pub(crate) fn variant_child(self, at: usize, Ghost(i): Ghost<int>)
        -> (result: Option<Self>)
        requires self.view()[self.root_index()] == 11,
            0 <= i < self.view()[self.root_index()+3],
            at == self.view()[self.root_index()+5] + 8*i,
        ensures ({
            let w = self.view();
            &&& self.valid()
            &&& result.is_some() == (w[at as int+2] == 1)
            &&& result.is_some() ==> result.unwrap() == self.retarget(w[at as int+3] as int)
                && result.unwrap().valid()
        }),
    {
        proof { use_type_invariant(&self); self.variant_metadata(i); }
        if self.words[at+2] == 0 { return None; }
        let root = self.words[at+3];
        Some(Self { root, ..self })
    }

    /// The same table and budget with another mathematical root.
    pub closed spec fn retarget(self, root: int) -> Self {
        Self { words: self.words, root: root as u32, budget: self.budget }
    }

    /// Looks up a struct declaration through the certified ordinal-to-wire map.
    /// This reads metadata only and never traverses or validates account bytes.
    #[inline(always)]
    pub fn declaration_index(self,declaration:u16)->(result:Option<usize>)
        ensures result.is_some() == (self.view()[self.root_index()]==9
                && declaration < self.view()[self.root_index()+3] + self.view()[self.root_index()+4]),
            result.is_some() ==> result.unwrap()
                == self.view()[self.view()[self.root_index()+5] + 8*(declaration as int) + 4],
            result.is_some() ==> result.unwrap()
                < self.view()[self.root_index()+3] + self.view()[self.root_index()+4],
            result.is_some() ==> self.view()[self.view()[self.root_index()+5]
                + 8*(result.unwrap() as int) + 1] == declaration,
    {
        self.witness();
        if self.header(0)!=9 {return None;}
        let nf=self.header(3) as usize;
        let nv=self.header(4) as usize;
        if declaration as usize>=nf+nv {return None;}
        let start=self.header(5) as usize;
        proof {
            struct_declaration_member(self.words@,self.root as int,start as int,
                nf as int,nv as int,0,0,0,self.words[self.root as usize+2] as int,declaration as int);
            vstd::arithmetic::div_mod::lemma_small_mod(declaration as nat*8,usize::MAX as nat+1);
        }
        let offset=(declaration as usize).wrapping_mul(8);
        proof {assert(offset as int==8*(declaration as int));}
        Some(self.words[start.wrapping_add(offset).wrapping_add(4)] as usize)
    }

    /// Local field selection facts inherited from complete table certification.
    pub proof fn field_metadata(self, index: int, variable: bool)
        requires self.valid(), self.view()[self.root_index()] != 11,
            0 <= index < self.view()[self.root_index() + if variable { 4int } else { 3int }],
        ensures node_valid(self.view(), self.root_index(), self.depth_budget()), {
            let f = self.view()[self.root_index()+5] + 8*(index + if variable { self.view()[self.root_index()+3] as int } else { 0int });
            0 <= f && f+8 <= self.view().len() && field_valid(self.view(),f)
        },
    {
        self.metadata();
        let w=self.words@; let r=self.root as int;
        let nf=w[r+3] as int; let nv=w[r+4] as int; let start=w[r+5] as int;
        let ordinal=index+if variable {nf} else {0int};
        if w[r]==9 { struct_field_member(w,r,start,nf,nv,0,0,0,w[r+2] as int,ordinal); }
    }

    /// Reads one integer field word after checking its field ordinal (crate-internal).
    #[inline(always)]
    pub(crate) fn field_word(self, index: usize, variable: bool, slot: usize) -> (result: u32)
        requires slot < 8, self.view()[self.root_index()] != 11,
            index < self.view()[self.root_index() + if variable {4int} else {3int}],
        ensures result == self.view()[self.view()[self.root_index()+5]
            + 8*(index + if variable {self.view()[self.root_index()+3] as int} else {0int}) + slot],
    {
        proof { use_type_invariant(&self); self.field_metadata(index as int,variable); }
        assert!(index < self.header(if variable {4} else {3}) as usize
            && (variable || self.header(0) != 11), "schema field out of bounds");
        let start=self.header(5) as usize;
        let ordinal=index.wrapping_add(if variable {self.header(3) as usize} else {0});
        proof {
            assert(index + if variable {self.view()[self.root_index()+3] as int} else {0int} <= 65535);
            assert(ordinal as int == index + if variable {self.view()[self.root_index()+3] as int} else {0int});
            assert(start + 8*(ordinal as int) + slot < self.words@.len());
        }
        proof { vstd::arithmetic::div_mod::lemma_small_mod(ordinal as nat * 8, usize::MAX as nat + 1); }
        let offset=ordinal.wrapping_mul(8);
        proof { assert(offset as int == 8*(ordinal as int)); }
        let at=start.wrapping_add(offset).wrapping_add(slot);
        proof { assert(at as int == start + 8*(ordinal as int) + slot); }
        self.words[at]
    }

    /// Returns whether this certified flat node has fixed width.
    #[inline(always)]
    pub const fn is_fixed(self) -> (result: bool)
        ensures result == is_fixed(self.view(), self.root_index()),
    {
        proof {
            use_type_invariant(&self);
            assert(node_valid(self.words@, 8*(self.root/8), self.budget as int)
                || field_valid(self.words@, 8*(self.root/8))
                || variant_valid(self.words@, 8*(self.root/8)));
        }
        fixed(self.words, self.root as usize)
    }

    /// Inherits the sole schema child of a certified collection or option.
    #[inline(always)]
    pub(crate) fn only_child(self)->(result:Self)
        requires (6<=self.view()[self.root_index()]<=8) || self.view()[self.root_index()]==15,
        ensures result==self.retarget(self.view()[self.view()[self.root_index()+5] as int+3] as int),
            result.valid(),
    {
        self.witness();
        // Unary field records immediately precede their parent node.
        let root=self.words[(self.root as usize).wrapping_sub(5)] as usize;
        Self{words:self.words,root:root as u32,budget:self.budget}
    }

    /// Inherits one checked child after checking its field ordinal (crate-internal).
    #[inline(always)]
    pub(crate) fn child(self, index: usize, variable: bool) -> (result: Self)
        requires self.view()[self.root_index()] != 11,
            index < self.view()[self.root_index() + if variable {4int} else {3int}],
        ensures result == self.retarget(self.view()[self.view()[self.root_index()+5]
            + 8*(index + if variable {self.view()[self.root_index()+3] as int} else {0int}) + 3] as int),
            result.valid(),
    {
        if variable && index == 0 {
            let kind = self.header(0);
            if matches!(kind, 6..=8 | 15) {
                proof { self.metadata(); }
                return self.only_child();
            }
        }
        let root=self.field_word(index,variable,3) as usize;
        proof { use_type_invariant(&self); self.field_metadata(index as int,variable); }
        Self {words:self.words,root:root as u32,budget:self.budget}
    }

    /// Selects a field and inherits its checked child root without certification (crate-internal).
    #[inline(always)]
    pub(crate) fn field(self, index: usize, variable: bool) -> (result: (u16, u32, Self))
        requires self.view()[self.root_index()] != 11,
            index < self.view()[self.root_index() + if variable { 4int } else { 3int }],
        ensures
            result.0 == self.view()[self.view()[self.root_index()+5]
                + 8*(index + if variable { self.view()[self.root_index()+3] as int } else { 0int }) + 1] as u16,
            result.1 == self.view()[self.view()[self.root_index()+5]
                + 8*(index + if variable { self.view()[self.root_index()+3] as int } else { 0int }) + 2],
            result.2 == self.retarget(self.view()[self.view()[self.root_index()+5]
                + 8*(index + if variable { self.view()[self.root_index()+3] as int } else { 0int }) + 3] as int),
            result.2.valid(),
    {
        proof { use_type_invariant(&self); self.field_metadata(index as int, variable); }
        assert!(index < self.header(if variable {4} else {3}) as usize
            && (variable || self.header(0) != 11), "schema field out of bounds");
        let start = self.header(5) as usize;
        let ordinal = index.wrapping_add(if variable {self.header(3) as usize} else {0});
        proof {
            assert(index + if variable {self.view()[self.root_index()+3] as int} else {0int} <= 65535);
            assert(ordinal as int == index + if variable {self.view()[self.root_index()+3] as int} else {0int});
            assert(start + 8*(ordinal as int) + 8 <= self.words@.len());
        }
        proof { vstd::arithmetic::div_mod::lemma_small_mod(ordinal as nat * 8, usize::MAX as nat + 1); }
        let offset=ordinal.wrapping_mul(8);
        proof { assert(offset as int == 8*(ordinal as int)); }
        let f=start.wrapping_add(offset);
        proof { assert(f as int == start + 8*(ordinal as int)); }
        let field=&self.words[f..f.wrapping_add(8)];
        let result=Self {words:self.words,root:field[3],budget:self.budget};
        (field[1] as u16,field[2],result)
    }

    /// Non-panicking checked child inheritance for downstream view helpers.
    #[doc(hidden)]
    #[inline(always)]
    pub fn try_child(self, index: usize, variable: bool) -> (result: Option<Self>)
        ensures match result {
            Some(child) => self.view()[self.root_index()] != 11
                && index < self.view()[self.root_index() + if variable { 4int } else { 3int }]
                && child == self.retarget(self.view()[self.view()[self.root_index() + 5]
                    + 8 * (index + if variable { self.view()[self.root_index() + 3] as int } else { 0int }) + 3] as int)
                && child.valid(),
            None => self.view()[self.root_index()] == 11
                || index >= self.view()[self.root_index() + if variable { 4int } else { 3int }],
        },
    {
        if self.header(0) == 11 || index >= self.header(if variable { 4 } else { 3 }) as usize {
            return None;
        }
        Some(self.child(index, variable))
    }

    /// Non-panicking checked field selection for downstream view helpers.
    #[doc(hidden)]
    #[inline(always)]
    pub fn try_field(self, index: usize, variable: bool) -> (result: Option<(u16, u32, Self)>)
        ensures match result {
            Some((decl, offset, child)) => self.view()[self.root_index()] != 11
                && index < self.view()[self.root_index() + if variable { 4int } else { 3int }]
                && decl == self.view()[self.view()[self.root_index() + 5]
                    + 8 * (index + if variable { self.view()[self.root_index() + 3] as int } else { 0int }) + 1] as u16
                && offset == self.view()[self.view()[self.root_index() + 5]
                    + 8 * (index + if variable { self.view()[self.root_index() + 3] as int } else { 0int }) + 2]
                && child == self.retarget(self.view()[self.view()[self.root_index() + 5]
                    + 8 * (index + if variable { self.view()[self.root_index() + 3] as int } else { 0int }) + 3] as int)
                && child.valid(),
            None => self.view()[self.root_index()] == 11
                || index >= self.view()[self.root_index() + if variable { 4int } else { 3int }],
        },
    {
        if self.header(0) == 11 || index >= self.header(if variable { 4 } else { 3 }) as usize {
            return None;
        }
        Some(self.field(index, variable))
    }

    /// Exact integer table identified by this witness.
    #[inline(always)]
    pub const fn words(self) -> (result: &'static [u32])
        ensures result@ == self.view(),
    { self.words }

    /// Root's absolute word index.
    #[inline(always)]
    pub const fn root(self) -> (result: usize)
        ensures result == self.root_index(),
    { self.root as usize }

    /// Depth budget checked when this witness was constructed.
    #[inline(always)]
    pub const fn budget(self) -> (result: usize)
        ensures result == self.depth_budget(),
    { self.budget }

    /// Whether this certified fixed type admits every bit pattern.
    #[inline(always)]
    pub const fn is_unrestricted(self) -> (result: bool)
        ensures result == unrestricted(self.view(), self.root_index()),
    {
        self.header(0) == 1 || self.header(0) == 2 || self.header(0) == 4
            || (self.header(0) == 9 && self.header(6) == 1)
    }

    /// Exact immutable words in the certificate.
    pub closed spec fn view(self) -> Seq<u32> { self.words@ }
    /// Exact root word index in the certificate.
    pub closed spec fn root_index(self) -> int { self.root as int }
    /// Exact admitted depth budget in the certificate.
    pub closed spec fn depth_budget(self) -> int { self.budget as int }

    /// Metadata fact carried by a successfully constructed witness.
    pub open spec fn valid(self) -> bool {
        layout_valid(self.view(), self.root_index(), self.depth_budget())
    }
}

const fn check_field(words: &[u32], at: usize) -> (result: bool)
    requires at % 8 == 0, at <= words.len(), words.len() - at >= 8,
    ensures result == field_valid(words@, at as int),
{
    if words[at] != 10 || words[at+1] >= 65535 || words[at+3] as usize >= at
        || !words[at+3].is_multiple_of(8) || words[at+4] >= 65535 || words[at+5] != 0
        || words[at+6] != 0 || words[at+7] != 0 { return false; }
    let child = words[at+3] as usize;
    node_tag(words[child])
}

const fn check_variant(words: &[u32], at: usize) -> (result: bool)
    requires at % 8 == 0, at <= words.len(), words.len() - at >= 8,
    ensures result == variant_valid(words@, at as int),
{
    if words[at] != 12 || words[at+1] > 255 || words[at+4] != 0
        || words[at+5] != 0 || words[at+6] != 0 || words[at+7] != 0 {
        return false;
    }
    let child = words[at+3] as usize;
    if words[at+2] == 0 { return child == 0; }
    words[at+2] == 1 && child < at && child.is_multiple_of(8) && node_tag(words[child])
}

#[inline(always)]
const fn fixed(words: &[u32], at: usize) -> (result: bool)
    requires at <= words.len(), words.len() - at >= 8,
        is_node_tag(words@[at as int]),
    ensures result == is_fixed(words@, at as int),
{
    let tag = words[at];
    tag <= 4 || (tag > 8 && if tag == 9 { words[at+4] == 0 }
        else { tag != 11 || words[at+1] != 0 })
}

const fn check_enum(words: &[u32], root: usize) -> (result: bool)
    requires root % 8 == 0, root <= words.len(), words.len() - root >= 8,
        words.len() <= u32::MAX, words@[root as int + 2] > 0,
    ensures result == enum_node_valid(words@, root as int),
{
    reveal(enum_node_valid);
    let start = words[root+5] as usize;
    let count = words[root+3] as usize;
    let width = words[root+1];
    let depth = words[root+2];
    if count == 0 || count > 256 || !start.is_multiple_of(8)
        || start as u64 + 8 * count as u64 != root as u64
        || words[root+4] != 0 || words[root+6] != 0 || words[root+7] != 0 {
        return false;
    }
    let mut i = 0usize;
    let mut maximum = 0u32;
    let ghost mut deepest = 0int;
    let mut max_width = 0u32;
    let ghost mut widest = 0int;
    while i < count
        invariant
            root <= words.len(), words.len() - root >= 8,
            words.len() <= u32::MAX,
            start == words@[root as int+5], count == words@[root as int+3],
            width == words@[root as int+1], depth == words@[root as int+2], depth > 0,
            words@[root as int+4] == 0, words@[root as int+6] == 0, words@[root as int+7] == 0,
            0 < count <= 256, i <= count, start % 8 == 0, start + 8*count == root,
            maximum < depth,
            width > 0 ==> max_width < width,
            forall|j:int| 0 <= j < i ==> #[trigger] enum_variant_valid(words@, root as int, j),
            forall|j:int| 0 <= j < i ==> #[trigger] variant_depth(words@, start + 8*j) <= maximum,
            i > 0 ==> 0 <= deepest < i && variant_depth(words@, start + 8*deepest) == maximum,
            forall|j:int| 0 <= j < i ==> #[trigger] variant_width(words@, start + 8*j) <= max_width,
            i > 0 ==> 0 <= widest < i && variant_width(words@, start + 8*widest) == max_width,
        decreases count-i,
    {
        let at = start + 8*i;
        assert(at % 8 == 0) by(nonlinear_arith) requires start % 8 == 0, at == start+8*i;
        if !check_variant(words, at) || (i > 0 && words[at-7] >= words[at+1]) {
            proof { bad_variant(words@, root as int, i as int); }
            return false;
        }
        let child = words[at+3] as usize;
        let (child_depth, child_width) = if words[at+2] == 0 {
            (0, 0)
        } else {
            if child >= start || (width != 0 && (!fixed(words, child)
                || words[child+1] == 0 || words[child+1] as u64 + 1 > width as u64)) {
                proof { bad_variant(words@, root as int, i as int); }
                return false;
            }
            (words[child+2], words[child+1])
        };
        if child_depth >= depth {
            proof { bad_variant(words@, root as int, i as int); }
            return false;
        }
        assert(enum_variant_valid(words@, root as int, i as int));
        if i == 0 || child_depth > maximum {
            maximum = child_depth;
            proof { deepest = i as int; }
        }
        if i == 0 || child_width > max_width {
            max_width = child_width;
            proof { widest = i as int; }
        }
        i += 1;
    }
    proof {
        if maximum + 1 == depth {
            assert(variant_depth(words@, start + 8*deepest) + 1 == depth);
            assert(exists|i:int| 0 <= i < count
                && #[trigger] variant_depth(words@, start + 8*i) + 1 == depth);
        } else if exists|i:int| 0 <= i < count
            && #[trigger] variant_depth(words@, start + 8*i) + 1 == depth {
            let i = choose|i:int| 0 <= i < count
                && #[trigger] variant_depth(words@, start + 8*i) + 1 == depth;
            assert(variant_depth(words@, start + 8*i) <= maximum);
            assert(false);
        }
        if width > 0 {
            if max_width + 1 == width {
                assert(variant_width(words@, start + 8*widest) + 1 == width);
                assert(exists|i:int| 0 <= i < count
                    && #[trigger] variant_width(words@, start + 8*i) + 1 == width);
            } else if exists|i:int| 0 <= i < count
                && #[trigger] variant_width(words@, start + 8*i) + 1 == width {
                let i = choose|i:int| 0 <= i < count
                    && #[trigger] variant_width(words@, start + 8*i) + 1 == width;
                assert(variant_width(words@, start + 8*i) <= max_width);
                assert(false);
            }
        }
    }
    maximum as u64 + 1 == depth as u64 && (width == 0 || max_width as u64 + 1 == width as u64)
}

proof fn bad_variant(words: Seq<u32>, root: int, index: int)
    requires 0 <= index < words[root+3], !enum_variant_valid(words, root, index),
    ensures !enum_node_valid(words, root),
{
    reveal(enum_node_valid);
}

const fn check_node(words: &[u32], at: usize, budget: usize) -> (result: bool)
    requires at % 8 == 0, at <= words.len(), words.len() - at >= 8,
        words.len() <= u32::MAX, budget <= crate::MAX_DEPTH,
    ensures result == node_valid(words@, at as int, budget as int),
{
    reveal(unrestricted_fields);
    let tag = words[at];
    let width = words[at+1];
    let depth = words[at+2];
    if depth == 0 || depth as usize > budget { return false; }
    if leaf_tag(tag) {
        if depth != 1 || words[at+3] != 0 || words[at+4] != 0 || words[at+5] != 0
            || words[at+6] != 0 || words[at+7] != 0 { return false; }
        return match tag {
            1 | 2 => width == 1 || width == 2 || width == 4 || width == 8 || width == 16,
            3 => width == 1,
            4 => width > 0,
            13 => width == 4,
            14 => width == 8,
            _ => width == 0,
        };
    }
    if (tag >= 6 && tag <= 8) || tag == 15 {
        if at < 8 { return false; }
        let f = at - 8;
        if !check_field(words, f) { return false; }
        let child = words[f+3] as usize;
        if child >= f || words[f+1] != 0 || words[f+2] != 0 || words[f+4] != 0
            || words[at+3] != 0 || words[at+4] != 1
            || words[at+5] as usize != f || words[child+2] as u64 + 1 != depth as u64 {
            return false;
        }
        if tag == 15 {
            return fixed(words, child) && words[child+1] > 0
                && words[child+1] as u64 + 1 == width as u64
                && words[at+6] == 0 && words[at+7] == 0;
        }
        if width != 0 { return false; }
        return if tag == 8 {
            let kw = words[at+6];
            match words[at+7] {
                1 | 2 => kw == 1 || kw == 2 || kw == 4 || kw == 8 || kw == 16,
                3 => kw == 1,
                4 => kw > 0,
                _ => false,
            }
        } else { words[at+6] == 0 && words[at+7] == 0 };
    }
    if tag != 9 { return tag == 11 && check_enum(words, at); }
    let nf = words[at+3] as usize;
    let nv = words[at+4] as usize;
    let start = words[at+5] as usize;
    if nf > 65535 || nv > 65535 - nf || nf+nv == 0
        || start as u64 + 8*(nf as u64+nv as u64) != at as u64
        || words[at+6] > 1 || words[at+7] != 0 || (nv == 0 && width == 0)
        || (words[at+6] == 1 && nv != 0) {
        return false;
    }
    let mut i = 0usize;
    let mut j = 0usize;
    let mut offset = 0u32;
    let mut maximum = 0u32;
    let ghost mut maximum_slot: int = 0;
    while i < nf || j < nv
        invariant
            at % 8 == 0, at + 8 <= words.len(), words.len() <= u32::MAX,
            nf <= 65535, nv <= 65535 - nf, nf+nv > 0,
            words[at as int] == 9, words[at as int + 1] == width,
            words[at as int + 2] == depth, 0 < depth <= budget,
            words[at as int + 3] == nf, words[at as int + 4] == nv,
            words[at as int + 5] == start, words[at as int + 6] <= 1,
            words[at as int + 6] == 1 ==> nv == 0,
            words[at as int + 6] == 1 ==> (forall|k:int| 0 <= k < i ==>
                #[trigger] unrestricted(words@, words@[start+8*k+3] as int)),
            words[at as int + 7] == 0, nv > 0 || width > 0,
            start + 8*(nf+nv) == at, i <= nf, j <= nv,
            struct_fields(words@, at as int, start as int, nf as int, nv as int,
                0, 0, 0, depth as int)
            == struct_fields(words@, at as int, start as int, nf as int, nv as int,
                i as int, j as int, offset as int, depth as int),
            maximum < depth,
            forall|k:int| (0 <= k < i || nf <= k < nf+j) ==>
                #[trigger] field_depth(words@, start as int, k) <= maximum,
            i+j > 0 ==> (0 <= maximum_slot < i || nf <= maximum_slot < nf+j)
                && field_depth(words@, start as int, maximum_slot) == maximum,
        decreases nf + nv - i - j,
    {
        proof { reveal_with_fuel(struct_fields, 2); }
        let use_fixed = i < nf && (j == nv || words[start+8*i+1] <= words[start+8*(nf+j)+1]);
        let index = if use_fixed { i } else { nf+j };
        let f = start + 8*index;
        if !check_field(words, f) { return false; }
        let child = words[f+3] as usize;
        if child >= start || words[f+1] as usize != i+j || words[child+2] >= depth
            || words[start+8*(i+j)+4] as usize != index {
            return false;
        }
        if i+j == 0 || words[child+2] > maximum {
            maximum = words[child+2];
            proof { maximum_slot = index as int; }
        }
        if words[at+6] == 1
            && !(words[child] == 1 || words[child] == 2 || words[child] == 4
                || (words[child] == 9 && words[child+6] == 1)) {
                assert(index == i && i < nf);
                assert(!unrestricted(words@,words@[start+8*(i as int)+3] as int));
                assert(!unrestricted_fields(words@,start as int,nf as int)) by {reveal(unrestricted_fields);}
                return false;
        }
        if use_fixed {
            if !fixed(words, child) || words[child+1] == 0 || words[f+2] != offset {
                return false;
            }
            offset = match offset.checked_add(words[child+1]) {
                Some(next) => next,
                None => return false,
            };
            i += 1;
        } else {
            if fixed(words, child) || words[f+2] != 0 { return false; }
            j += 1;
        }
    }
    proof {
        assert forall|k:int| 0 <= k < nf+nv implies
            #[trigger] field_depth(words@, start as int, k) <= maximum by { }
        assert((exists|k:int| 0 <= k < nf+nv
            && #[trigger] field_depth(words@, start as int, k) + 1 == depth)
            == (maximum + 1 == depth));
        reveal_with_fuel(struct_fields, 2);
        assert(struct_fields(words@, at as int, start as int, nf as int, nv as int,
            0, 0, 0, depth as int) == (offset == width));
        assert(node_valid(words@, at as int, budget as int)
            == (offset == width && maximum + 1 == depth));
    }
    offset == width && maximum as u64 + 1 == depth as u64
}

/// Checks all table records and the exact root without requiring `'static` storage.
///
/// Returns `true` if and only if `(words, root, budget)` satisfies every flat
/// layout invariant.
pub const fn check_flat_table(words: &[u32], root: usize, budget: usize) -> (result: bool)
    ensures result == layout_valid(words@, root as int, budget as int),
{
    if budget == 0 || budget > crate::MAX_DEPTH || words.is_empty()
        || !words.len().is_multiple_of(8) || words.len() > u32::MAX as usize
        || root >= words.len() || !root.is_multiple_of(8) { return false; }
    if !node_tag(words[root]) { return false; }
    let mut i = 0usize;
    while i < words.len()/8
        invariant
            words.len() > 0, words.len() % 8 == 0, words.len() <= u32::MAX,
            0 < budget <= crate::MAX_DEPTH, root < words.len(), root % 8 == 0,
            is_node_tag(words[root as int]), i <= words.len()/8,
            forall|k:int| 0 <= k < i ==>
                (#[trigger] node_valid(words@, 8*k, budget as int) || field_valid(words@, 8*k)
                    || variant_valid(words@, 8*k)),
        decreases words.len()/8-i,
    {
        let at = 8*i;
        if !check_node(words, at, budget) && !check_field(words, at) && !check_variant(words, at) {
            return false;
        }
        i += 1;
    }
    true
}

/// Internal const certification returning the raw `FlatTable` struct directly.
#[doc(hidden)]
pub const fn certify_table(words: &'static [u32], root: usize, budget: usize)
    -> (result: Option<FlatTable>)
    ensures result.is_some() == layout_valid(words@, root as int, budget as int),
        result.is_some() ==> result.unwrap().view() == words@
            && result.unwrap().root_index() == root && result.unwrap().depth_budget() == budget
            && result.unwrap().valid(),
{
    if !check_flat_table(words, root, budget) { return None; }
    Some(FlatTable { words, root: root as u32, budget })
}

/// Certifies all table records and the exact root, or rejects malformed metadata.
/// This same body runs during const evaluation and at arbitrary-table gateways.
/// No witness can be constructed by bypassing this check in ordinary safe Rust.
pub const fn certify(words: &'static [u32], root: usize, budget: usize)
    -> (result: Option<crate::Layout>)
    ensures result.is_some() == layout_valid(words@, root as int, budget as int),
        match result {
            Some(crate::Layout::Flat(checked)) => checked.view() == words@
                && checked.root_index() == root && checked.depth_budget() == budget
                && checked.valid(),
            Some(_) => false,
            None => true,
        },
{
    match certify_table(words, root, budget) {
        Some(table) => Some(crate::Layout::Flat(table)),
        None => None,
    }
}

/// Flat descriptor certification for tags 13 (`f32`) and 14 (`f64`) rejects unrestricted optimization.
pub proof fn float_descriptor_certified(checked: FlatTable)
    requires
        checked.valid(),
        checked.view()[checked.root_index()] == 13 || checked.view()[checked.root_index()] == 14,
        checked.view()[checked.root_index() + 2] <= checked.depth_budget(),
    ensures
        !unrestricted(checked.view(), checked.root_index()),
        is_node_tag(checked.view()[checked.root_index()]),
        is_leaf_tag(checked.view()[checked.root_index()]),
        is_fixed_leaf_tag(checked.view()[checked.root_index()]),
        is_fixed(checked.view(), checked.root_index()),
        checked.view()[checked.root_index()] == 13 ==> checked.view()[checked.root_index() + 1] == 4,
        checked.view()[checked.root_index()] == 14 ==> checked.view()[checked.root_index() + 1] == 8,
        crate::layout::descriptor_valid(crate::Layout::Flat(checked), checked.depth_budget() as nat),
{
    let words = checked.view();
    let root = checked.root_index();
    let budget = checked.depth_budget();
    assert(node_valid(words, 8 * (root / 8), budget) || field_valid(words, 8 * (root / 8)));
    crate::layout::certified_descriptor(checked, budget as nat);
}

#[cfg(verus_only)]
const F32_WITNESS_WORDS: [u32; 8] = [13u32, 4, 1, 0, 0, 0, 0, 0];
#[cfg(verus_only)]
const F64_WITNESS_WORDS: [u32; 8] = [14u32, 8, 1, 0, 0, 0, 0, 0];

#[verifier::spinoff_prover]
proof fn float_descriptor_witness()
{
    broadcast use vstd::array::group_array_axioms;
    let checked32 = FlatTable { words: &F32_WITNESS_WORDS, root: 0, budget: 1 };
    let checked64 = FlatTable { words: &F64_WITNESS_WORDS, root: 0, budget: 1 };
    assert(checked32.view() =~= seq![13u32, 4, 1, 0, 0, 0, 0, 0]);
    assert(checked64.view() =~= seq![14u32, 8, 1, 0, 0, 0, 0, 0]);
    assert(node_valid(checked32.view(), 0, 1));
    assert(layout_valid(checked32.view(), 0, 1));
    assert(node_valid(checked64.view(), 0, 1));
    assert(layout_valid(checked64.view(), 0, 1));
    float_descriptor_certified(checked32);
    float_descriptor_certified(checked64);
}

/// Certified enum slots have exact block geometry and validated child nodes.
pub proof fn enum_descriptor_certified(checked: FlatTable, index: int)
    requires checked.valid(), checked.view()[checked.root_index()] == 11,
        0 <= index < checked.view()[checked.root_index()+3],
    ensures enum_node_valid(checked.view(), checked.root_index()),
        enum_variant_valid(checked.view(), checked.root_index(), index),
        !unrestricted(checked.view(), checked.root_index()),
        crate::layout::descriptor_valid(crate::Layout::Flat(checked), checked.depth_budget() as nat),
{
    checked.metadata();
    checked.variant_metadata(index);
    crate::layout::certified_descriptor(checked, checked.depth_budget() as nat);
}

#[cfg(verus_only)]
const ENUM_WITNESS_WORDS: [u32; 24] = [
    3u32, 1, 1, 0, 0, 0, 0, 0,
    12, 7, 1, 0, 0, 0, 0, 0,
    11, 2, 2, 1, 0, 8, 0, 0,
];

#[verifier::spinoff_prover]
pub(crate) proof fn enum_checked_fixture() -> (checked: FlatTable)
    ensures checked.valid(), checked.root_index() == 16, checked.depth_budget() == 2,
        checked.view() == seq![3u32,1,1,0,0,0,0,0,12,7,1,0,0,0,0,0,11,2,2,1,0,8,0,0],
{
    broadcast use vstd::array::group_array_axioms;
    let checked = FlatTable { words: &ENUM_WITNESS_WORDS, root: 16, budget: 2 };
    let w = checked.view();
    assert(w =~= seq![3u32,1,1,0,0,0,0,0,12,7,1,0,0,0,0,0,11,2,2,1,0,8,0,0]);
    reveal(enum_node_valid);
    assert(enum_variant_valid(w, 16, 0));
    assert(variant_depth(w, 8) == 1);
    assert(variant_width(w, 8) == 1);
    assert(node_valid(w, 16, 2));
    assert forall|i:int| 0 <= i < 3 implies
        (#[trigger] node_valid(w, 8*i, 2) || field_valid(w, 8*i) || variant_valid(w, 8*i)) by {
        if i == 0 { assert(node_valid(w, 0, 2)); }
        else if i == 1 { assert(variant_valid(w, 8)); }
    }
    assert(layout_valid(w, 16, 2));
    checked
}

proof fn enum_descriptor_witness()
{
    let checked = enum_checked_fixture();
    enum_descriptor_certified(checked, 0);
}

/// Certified tag-15 fixed options are fixed-width, non-unrestricted, and have a certified fixed child.
pub proof fn fixed_option_descriptor_certified(checked: FlatTable)
    requires checked.valid(), checked.view()[checked.root_index()] == 15,
    ensures
        is_fixed(checked.view(), checked.root_index()),
        !unrestricted(checked.view(), checked.root_index()),
        ({
            let w = checked.view();
            let r = checked.root_index();
            let child = w[w[r + 5] as int + 3] as int;
            &&& is_fixed(w, child)
            &&& w[child + 1] > 0
            &&& w[r + 1] == w[child + 1] + 1
            &&& w[r + 2] == w[child + 2] + 1
        }),
        crate::layout::descriptor_valid(crate::Layout::Flat(checked), checked.depth_budget() as nat),
{
    checked.metadata();
    crate::layout::certified_descriptor(checked, checked.depth_budget() as nat);
}

#[cfg(verus_only)]
const FIXED_OPTION_WITNESS_WORDS: [u32; 24] = [
    3u32, 1, 1, 0, 0, 0, 0, 0,
    10, 0, 0, 0, 0, 0, 0, 0,
    15, 2, 2, 0, 1, 8, 0, 0,
];

#[verifier::spinoff_prover]
pub(crate) proof fn fixed_option_checked_fixture() -> (checked: FlatTable)
    ensures checked.valid(), checked.root_index() == 16, checked.depth_budget() == 2,
        checked.view() == seq![3u32,1,1,0,0,0,0,0,10,0,0,0,0,0,0,0,15,2,2,0,1,8,0,0],
{
    broadcast use vstd::array::group_array_axioms;
    let checked = FlatTable { words: &FIXED_OPTION_WITNESS_WORDS, root: 16, budget: 2 };
    let w = checked.view();
    assert(w =~= seq![3u32,1,1,0,0,0,0,0,10,0,0,0,0,0,0,0,15,2,2,0,1,8,0,0]);
    assert(node_valid(w, 0, 2));
    assert(field_valid(w, 8));
    assert(node_valid(w, 16, 2));
    assert forall|i:int| 0 <= i < 3 implies
        (#[trigger] node_valid(w, 8*i, 2) || field_valid(w, 8*i) || variant_valid(w, 8*i)) by {
        if i == 0 { assert(node_valid(w, 0, 2)); }
        else if i == 1 { assert(field_valid(w, 8)); }
    }
    assert(layout_valid(w, 16, 2));
    checked
}

proof fn fixed_option_descriptor_witness()
{
    let checked = fixed_option_checked_fixture();
    fixed_option_descriptor_certified(checked);
}

}
