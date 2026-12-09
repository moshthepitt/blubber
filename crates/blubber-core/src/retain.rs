//! Streaming single-pass in-place compaction (`retain` / `try_retain`) for all 4 collection layouts.
//!
//! Strictly non-growing (`delta <= 0`), zero heap allocation, and overlap-safe:
//! - Fixed `List<T>` (`stride = W`) and Fixed `Map<K, V>` (`stride = KW + VW`):
//!   when `kept < read`, copy slot `read` leftward to slot `kept`.
//! - Indexed `List<T>` (`4 + 4*(n-1)` directory + payload):
//!   only write directory entry `4 + 4*kept` when `kept < read` (so `kept <= n - 2`
//!   and `4 + 4*kept + 4 <= old_payload`), compact payload leftward within `[old_payload..)`,
//!   then shift compacted payload leftward to `new_payload` in `finish`.
//! - Indexed `Map<K, V>` (`4 + n*(KW+4)` directory + payload):
//!   when `kept < read`, copy key and write new end at `4 + kept*(KW+4)`,
//!   compact payload leftward within `[old_payload..)`, then shift payload leftward in `finish`.
//! - Sticky poison is armed only on the first actual byte write (`kept < read` in `step(true)`,
//!   or entering byte mutation in `finish` when `kept < count`), and cleared only after
//!   successful publication. When `kept == count`, zero bytes are written.
#![cfg_attr(verus_only, allow(missing_docs))]
#![allow(non_shorthand_field_patterns)]

use super::*;
use crate::KeyDomain;
#[cfg(verus_only)]
use crate::{list_layout, map_layout, preservation, search};
use core::cmp::Ordering;

verus! {

/// Account-relative spans for the currently inspected collection entry.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetainItem {
    /// Key span for maps, or `Span { start: 0, end: 0 }` for lists.
    pub key: Span,
    /// Value/element span.
    pub value: Span,
}

/// Geometry descriptor for a retain session over one collection.
#[derive(Clone, Copy)]
struct RetainGeometry {
    region: Span,
    count: u32,
    is_map: bool,
    bool_key: bool,
    key_width: u32,
    fixed_value: Option<u32>,
    stride: u32,
    old_payload: u32,
    payload_len: u32,
}

/// Exact structural correspondence between a collection's layout and `RetainGeometry`.
spec fn geometry_valid(bytes: Seq<u8>, layout: Layout, g: RetainGeometry) -> bool {
    let local = bytes.subrange(g.region.start as int, g.region.end as int);
    &&& 12 <= g.region.start <= g.region.end <= bytes.len() <= u32::MAX
    &&& g.region.end - g.region.start >= 4
    &&& g.count == words::le_word(local, 0)
    &&& crate::layout::descriptor_valid(layout, MAX_DEPTH as nat)
    &&& match layout.head() {
        LayoutHead::List { element } => {
            &&& !g.is_map && !g.bool_key && g.key_width == 0
            &&& g.fixed_value == width_spec(element)
            &&& list_layout::header_shape(local, layout)
            &&& match width_spec(element) {
                Some(w) => g.stride == w && w > 0
                    && g.old_payload == g.region.start + 4
                    && g.payload_len == g.region.end - g.old_payload
                    && local.len() == 4 + g.count as int * w,
                None => g.stride == 4
                    && g.old_payload == g.region.start + list_layout::payload_start(local, layout)
                    && g.old_payload <= g.region.end
                    && g.payload_len == g.region.end - g.old_payload,
            }
        },
        LayoutHead::Map { key, value } => {
            &&& g.is_map
            &&& g.bool_key == matches!(key.domain, KeyDomain::Bool)
            &&& g.key_width == key.width && g.key_width > 0
            &&& g.fixed_value == width_spec(value)
            &&& map_layout::header_shape(local, layout)
            &&& (g.count > 0 ==> g.stride == map_layout::entry_stride(layout))
            &&& (g.count == 0 ==> g.stride == 0)
            &&& match width_spec(value) {
                Some(w) => w > 0
                    && g.old_payload == g.region.start + 4
                    && g.payload_len == g.region.end - g.old_payload
                    && local.len() == 4 + g.count as int * map_layout::entry_stride(layout),
                None => g.old_payload == g.region.start + map_layout::payload_start(local, layout)
                    && g.old_payload <= g.region.end
                    && g.payload_len == g.region.end - g.old_payload,
            }
        },
        _ => false,
    }
}

/// Strictly ascending original indices selected so far.
spec fn indices_valid(kept_indices: Seq<int>, kept: int, read: int) -> bool {
    &&& kept_indices.len() == kept
    &&& 0 <= kept <= read
    &&& forall|j: int| 0 <= j < kept ==> 0 <= #[trigger] kept_indices[j] < read
    &&& forall|a: int, b: int| 0 <= a < b < kept ==> #[trigger] kept_indices[a] < #[trigger] kept_indices[b]
}

/// Monotonic cumulative ends for compacted indexed payload bytes.
spec fn ends_valid(kept_ends: Seq<int>, kept: int, write_pay: int, read_pay: int) -> bool {
    &&& kept_ends.len() == kept + 1
    &&& kept_ends[0] == 0
    &&& kept_ends[kept] == write_pay
    &&& 0 <= write_pay <= read_pay
    &&& forall|j: int| 0 <= j < kept ==> #[trigger] kept_ends[j] <= kept_ends[j + 1]
}

/// Original element/value span in account-relative coordinates for `orig_idx`.
#[verifier::opaque]
spec fn orig_item_span(original: Seq<u8>, layout: Layout, g: RetainGeometry, orig_idx: int) -> Span {
    let local = original.subrange(g.region.start as int, g.region.end as int);
    let rel = if g.is_map {
        map_layout::value_span(local, layout, orig_idx as u32)
    } else {
        list_layout::element_span(local, layout, orig_idx as u32)
    };
    Span { start: (g.region.start + rel.start) as u32, end: (g.region.start + rel.end) as u32 }
}

/// Original key span in account-relative coordinates for map entry `orig_idx`.
spec fn orig_key_span(g: RetainGeometry, orig_idx: int) -> Span {
    Span {
        start: (g.region.start + 4 + orig_idx * g.stride) as u32,
        end: (g.region.start + 4 + orig_idx * g.stride + g.key_width) as u32,
    }
}

/// All original directory ends in `0..read` have been verified monotonic and bounded.
spec fn read_prefix_ends(original: Seq<u8>, g: RetainGeometry, read: int, read_pay: int) -> bool {
    if g.fixed_value.is_some() {
        true
    } else if g.is_map {
        &&& (read == 0 ==> read_pay == 0)
        &&& (read > 0 ==> read_pay == words::le_word(original, g.region.start + 4 + (read - 1) * g.stride + g.key_width))
        &&& forall|i: int| 0 <= i < read ==> {
            let end = #[trigger] words::le_word(original, g.region.start + 4 + i * g.stride + g.key_width);
            &&& 0 <= end <= g.payload_len
            &&& (i > 0 ==> words::le_word(original, g.region.start + 4 + (i - 1) * g.stride + g.key_width) <= end)
        }
    } else {
        &&& (read == 0 ==> read_pay == 0)
        &&& (0 < read < g.count ==> read_pay == words::le_word(original, g.region.start + 4 + 4 * (read - 1)))
        &&& (g.count > 0 && read == g.count ==> read_pay == g.payload_len)
        &&& forall|i: int| 0 <= i < read && i < g.count - 1 ==> {
            let end = #[trigger] words::le_word(original, g.region.start + 4 + 4 * i);
            &&& 0 <= end <= g.payload_len
            &&& (i > 0 ==> words::le_word(original, g.region.start + 4 + 4 * (i - 1)) <= end)
        }
    }
}

/// Compacted prefix matches the exact retained subsequence of original bytes.
spec fn compacted_prefix(
    original: Seq<u8>,
    bytes: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
) -> bool {
    if g.fixed_value.is_some() {
        forall|j: int| 0 <= j < kept ==> {
            let orig = kept_indices[j];
            #[trigger] bytes.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + (j + 1) * g.stride)
                == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + (orig + 1) * g.stride)
        }
    } else if g.is_map {
        &&& forall|j: int| 0 <= j < kept ==> {
            let orig = kept_indices[j];
            &&& #[trigger] words::le_word(bytes, g.region.start + 4 + j * g.stride + g.key_width) == kept_ends[j + 1]
            &&& bytes.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + j * g.stride + g.key_width)
                == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + orig * g.stride + g.key_width)
            &&& bytes.subrange(g.old_payload + kept_ends[j], g.old_payload + kept_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int)
        }
    } else {
        &&& forall|j: int| 0 <= j < kept ==> {
            let orig = kept_indices[j];
            &&& (j < g.count - 1 ==> #[trigger] words::le_word(bytes, g.region.start + 4 + 4 * j) == kept_ends[j + 1])
            &&& bytes.subrange(g.old_payload + kept_ends[j], g.old_payload + kept_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int)
        }
    }
}

/// Unread suffix and outer account bytes remain byte-identical to `original`.
spec fn unread_and_outer_frame(
    original: Seq<u8>,
    bytes: Seq<u8>,
    g: RetainGeometry,
    kept: int,
    read: int,
    read_pay: int,
    mutated: bool,
) -> bool {
    &&& bytes.len() == original.len()
    &&& (!mutated ==> bytes == original)
    &&& (mutated ==> kept < read)
    &&& forall|p: int| 0 <= p < bytes.len() && (p < g.region.start + 4 || p >= g.region.end)
        ==> #[trigger] bytes[p] == original[p]
    &&& if g.fixed_value.is_some() {
        forall|p: int| g.region.start + 4 + read * g.stride <= p < g.region.end
            ==> #[trigger] bytes[p] == original[p]
    } else {
        &&& forall|p: int| g.region.start + 4 + kept * g.stride <= p < g.old_payload
            ==> #[trigger] bytes[p] == original[p]
        &&& forall|p: int| g.old_payload + read_pay <= p < g.region.end
            ==> #[trigger] bytes[p] == original[p]
    }
    &&& (g.is_map && read > 0 ==>
        bytes.subrange(g.region.start + 4 + (read - 1) * g.stride,
            g.region.start + 4 + (read - 1) * g.stride + g.key_width)
        == original.subrange(g.region.start + 4 + (read - 1) * g.stride,
            g.region.start + 4 + (read - 1) * g.stride + g.key_width))
}

/// Exclusive in-place compaction session for one `List` or `Map` inside an account.
#[doc(hidden)]
pub struct RetainSession<'a> {
    bytes: &'a mut [u8],
    trail: Trail,
    path: InlinePath,
    used: u32,
    geom: RetainGeometry,
    read: u32,
    kept: u32,
    read_pay: u32,
    write_pay: u32,
    next_end: u32,
    peeked: bool,
    mutated: bool,
    phase: u8,
    #[cfg_attr(not(verus_only), allow(dead_code))]
    original: Ghost<Seq<u8>>,
    #[cfg_attr(not(verus_only), allow(dead_code))]
    kept_indices: Ghost<Seq<int>>,
    #[cfg_attr(not(verus_only), allow(dead_code))]
    kept_ends: Ghost<Seq<int>>,
}

/// Exact original account bytes captured at session start.
pub closed spec fn retain_original(s: RetainSession) -> Seq<u8> { s.original@ }
/// Exact storage slice held by the session.
pub closed spec fn retain_storage<'a>(s: RetainSession<'a>) -> &'a mut [u8] { s.bytes }
/// Exact element count of the target collection.
pub closed spec fn retain_count(s: RetainSession) -> u32 { s.geom.count }
/// Exact retained element count so far.
pub closed spec fn retain_kept(s: RetainSession) -> u32 { s.kept }
/// Exact read cursor so far.
pub closed spec fn retain_read(s: RetainSession) -> u32 { s.read }
/// Whether any byte has been written so far.
pub closed spec fn retain_mutated(s: RetainSession) -> bool { s.mutated }
/// Whether `peek` has yielded an item awaiting `step`.
pub closed spec fn retain_peeked(s: RetainSession) -> bool { s.peeked }
/// Exact resolved root layout.
pub closed spec fn retain_root(s: RetainSession) -> Layout { s.trail.root }
/// Exact resolved selected layout.
pub closed spec fn retain_selected(s: RetainSession) -> Layout { s.trail.selected }
/// Exact resolved path.
pub closed spec fn retain_path(s: RetainSession) -> InlinePath { s.path }
/// Exact original used length.
pub closed spec fn retain_used(s: RetainSession) -> u32 { s.used }
/// Exact selected collection span.
pub closed spec fn retain_region(s: RetainSession) -> Span { s.geom.region }
/// Exact ghost kept-index subsequence.
pub closed spec fn retain_kept_indices(s: RetainSession) -> Seq<int> { s.kept_indices@ }

/// Exact new byte length of the compacted collection.
spec fn compacted_len(g: RetainGeometry, kept: int, write_pay: int) -> int {
    if g.fixed_value.is_some() {
        4 + kept * g.stride
    } else if g.is_map {
        4 + kept * g.stride + write_pay
    } else {
        4 + (if kept == 0 { 0int } else { (kept - 1) * 4 }) + write_pay
    }
}

/// Exact new payload start in account coordinates for indexed layouts.
spec fn compacted_payload_start(g: RetainGeometry, kept: int) -> int {
    if g.is_map {
        g.region.start + 4 + kept * g.stride
    } else {
        g.region.start + 4 + if kept == 0 { 0int } else { (kept - 1) * 4 }
    }
}

/// Complete post-publication contract for a finished retain session.
pub closed spec fn retain_finished(
    before: Seq<u8>,
    after: Seq<u8>,
    root: Layout,
    selected: Layout,
    path: InlinePath,
    old_used: u32,
    new_used: u32,
    region: Span,
    kept: u32,
    kept_indices: Seq<int>,
) -> bool {
    &&& after.len() == before.len()
    &&& 12 <= new_used <= old_used <= before.len() <= u32::MAX
    &&& words::le_word(after, 8) == new_used
    &&& after.subrange(0, 8) == before.subrange(0, 8)
    &&& after.subrange(old_used as int, before.len() as int) == before.subrange(old_used as int, before.len() as int)
    &&& (forall|p: int| new_used <= p < old_used ==> #[trigger] after[p] == 0u8)
    &&& (validation::schema_valid(before.subrange(12, old_used as int), root, MAX_DEPTH as nat, true)
        ==> validation::schema_valid(after.subrange(12, new_used as int), root, MAX_DEPTH as nat, true))
    &&& ({
        let delta = new_used as int - old_used as int;
        let new_len = (region.end - region.start) + delta;
        let old_local = before.subrange(region.start as int, region.end as int);
        let new_local = after.subrange(region.start as int, region.start + new_len);
        &&& 4 <= new_len <= region.end - region.start
        &&& words::le_word(new_local, 0) == kept
        &&& indices_valid(kept_indices, kept as int, words::le_word(old_local, 0))
        &&& (validation::local_valid(old_local, selected, true) ==>
            forall|j: int| 0 <= j < kept ==> {
                let orig = #[trigger] kept_indices[j];
                let old_s = validation::child_span(old_local, selected, orig);
                let new_s = validation::child_span(new_local, selected, j);
                &&& new_local.subrange(new_s.start as int, new_s.end as int)
                    == old_local.subrange(old_s.start as int, old_s.end as int)
                &&& (matches!(selected.head(), LayoutHead::Map { .. }) ==>
                    search::encoded_key(new_local, selected, j)
                        == search::encoded_key(old_local, selected, orig))
            })
    })
}

/// Complete post-finish predicate relating a session to the final account bytes.
pub closed spec fn session_finished(s: RetainSession, after: Seq<u8>, removed: u32) -> bool {
    let new_len = compacted_len(s.geom, s.kept as int, s.write_pay as int);
    let delta = new_len - (s.geom.region.end - s.geom.region.start);
    let new_used = (s.used as int + delta) as u32;
    &&& removed == s.geom.count - s.kept
    &&& (s.kept == s.geom.count ==> after == s.original@ && removed == 0)
    &&& retain_finished(
        s.original@, after, s.trail.root, s.trail.selected, s.path,
        s.used, new_used, s.geom.region, s.kept, s.kept_indices@,
    )
}

proof fn word_in_subrange(full: Seq<u8>, base: int, len: int, rel: int)
    requires 0 <= base, 0 <= len, base + len <= full.len(), 0 <= rel, rel + 4 <= len,
    ensures words::le_word(full.subrange(base, base + len), rel) == words::le_word(full, base + rel),
{
    let part = full.subrange(base, base + len);
    assert(part[rel] == full[base + rel]);
    assert(part[rel + 1] == full[base + rel + 1]);
    assert(part[rel + 2] == full[base + rel + 2]);
    assert(part[rel + 3] == full[base + rel + 3]);
}

proof fn same_word_range(a: Seq<u8>, b: Seq<u8>, at: int)
    requires 0 <= at, at + 4 <= a.len(), at + 4 <= b.len(),
        forall|p: int| at <= p < at + 4 ==> a[p] == b[p],
    ensures words::le_word(a, at) == words::le_word(b, at),
{
}

/// Post-compaction local collection slice invariant shared across finish proofs.
#[verifier::opaque]
spec fn compacted_local_match(
    original: Seq<u8>,
    after_local: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
) -> bool {
    &&& (g.fixed_value.is_some() ==> forall|j: int| 0 <= j < kept ==> {
        let orig = #[trigger] kept_indices[j];
        after_local.subrange(4 + j * g.stride, 4 + (j + 1) * g.stride)
            == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + (orig + 1) * g.stride)
    })
    &&& (g.fixed_value.is_none() && g.is_map ==> {
        &&& forall|j: int| 0 <= j < kept ==>
            #[trigger] words::le_word(after_local, 4 + j * g.stride + g.key_width) == kept_ends[j + 1]
        &&& forall|j: int| #![trigger kept_indices[j]] 0 <= j < kept ==> {
            let orig = kept_indices[j];
            &&& after_local.subrange(4 + j * g.stride, 4 + j * g.stride + g.key_width)
                == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + orig * g.stride + g.key_width)
            &&& after_local.subrange(4 + kept * g.stride + kept_ends[j], 4 + kept * g.stride + kept_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int)
        }
    })
    &&& (g.fixed_value.is_none() && !g.is_map ==> {
        let new_p = 4 + (kept - 1) * 4;
        &&& forall|j: int| 0 <= j < kept - 1 ==>
            #[trigger] words::le_word(after_local, 4 + 4 * j) == kept_ends[j + 1]
        &&& forall|j: int| 0 <= j < kept ==> {
            let orig = #[trigger] kept_indices[j];
            after_local.subrange(new_p + kept_ends[j], new_p + kept_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int)
        }
    })
}

/// Proves that retaining any strictly ascending subsequence preserves local & recursive schema validity.
#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
proof fn compacted_collection_valid(
    original: Seq<u8>,
    after_local: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    write_pay: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
    budget: nat,
)
    requires
        geometry_valid(original, layout, g),
        indices_valid(kept_indices, kept, g.count as int),
        0 <= kept <= g.count,
        0 <= write_pay <= g.payload_len,
        g.fixed_value.is_none() ==> ends_valid(kept_ends, kept, write_pay, g.payload_len as int),
        after_local.len() == compacted_len(g, kept, write_pay),
        words::le_word(after_local, 0) == kept,
        compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends),
        validation::schema_valid(original.subrange(g.region.start as int, g.region.end as int), layout, budget, true),
    ensures
        validation::schema_valid(after_local, layout, budget, true),
        forall|j: int| 0 <= j < kept ==> {
            let orig = #[trigger] kept_indices[j];
            let old_local = original.subrange(g.region.start as int, g.region.end as int);
            let old_s = validation::child_span(old_local, layout, orig);
            let new_s = validation::child_span(after_local, layout, j);
            &&& after_local.subrange(new_s.start as int, new_s.end as int)
                == old_local.subrange(old_s.start as int, old_s.end as int)
            &&& (g.is_map ==>
                search::encoded_key(after_local, layout, j)
                    == search::encoded_key(old_local, layout, orig))
        },
{
    let old_local = original.subrange(g.region.start as int, g.region.end as int);
    assert(validation::local_valid(old_local, layout, true));
    finish_local_elements_match(original, after_local, layout, g, kept, write_pay, kept_indices, kept_ends);
    reveal(compacted_local_match);
    assert(after_local.len() <= old_local.len()) by {
        if g.fixed_value.is_some() {
            assert(kept * g.stride <= g.count * g.stride) by(nonlinear_arith)
                requires 0 <= kept <= g.count, g.stride >= 0;
        } else if g.is_map {
            assert(kept * g.stride <= g.count * g.stride) by(nonlinear_arith)
                requires 0 <= kept <= g.count, g.stride >= 0;
        } else {
            assert((if kept == 0 { 0int } else { (kept - 1) * 4 })
                <= (if g.count == 0 { 0int } else { (g.count - 1) * 4 }));
        }
    }
    assert(4 <= after_local.len() <= u32::MAX);
    if g.is_map {
        assert(map_layout::map_shape(after_local, layout)) by {
            if g.fixed_value.is_some() {
                if kept == 0 {
                    assert(after_local.len() == 4);
                } else {
                    assert(g.count > 0);
                    assert(g.stride == map_layout::entry_stride(layout));
                    assert(after_local.len() == 4 + kept * map_layout::entry_stride(layout));
                }
            } else {
                if kept == 0 {
                    assert(write_pay == 0);
                    assert(after_local.len() == 4);
                } else {
                    assert(g.count > 0);
                    assert(g.stride == map_layout::entry_stride(layout));
                    let p = map_layout::payload_start(after_local, layout);
                    assert(p == 4 + kept * g.stride);
                    assert(after_local.len() - p == write_pay);
                    assert forall|i: int| 0 <= i < kept implies {
                        let end = #[trigger] words::le_word(after_local, 4 + i * g.stride + g.key_width);
                        &&& end <= after_local.len() - p
                        &&& if i == 0 { 0 <= end }
                            else { words::le_word(after_local, 4 + (i - 1) * g.stride + g.key_width) <= end }
                    } by {
                        let _ = kept_indices[i];
                        assert(words::le_word(after_local, 4 + i * g.stride + g.key_width) == kept_ends[i + 1]);
                        if i > 0 {
                            let _ = kept_indices[i - 1];
                            assert(words::le_word(after_local, 4 + (i - 1) * g.stride + g.key_width) == kept_ends[i]);
                            assert(kept_ends[i] <= kept_ends[i + 1]);
                        }
                        ends_monotone(kept_ends, kept, i + 1, kept);
                    }
                    let _ = kept_indices[kept - 1];
                    assert(words::le_word(after_local, 4 + (kept - 1) * g.stride + g.key_width) == kept_ends[kept]);
                }
            }
        }
        assert(search::keys_canonical(after_local, layout, kept)) by {
            assert forall|j: int| 0 <= j < kept implies !search::bool_keys(layout)
                || (#[trigger] search::encoded_key(after_local, layout, j))[0] <= 1 by {
                let orig = kept_indices[j];
                assert(search::encoded_key(after_local, layout, j) == search::encoded_key(old_local, layout, orig));
                assert(search::keys_canonical(old_local, layout, g.count as int));
            }
        }
        assert(search::keys_ordered(after_local, layout, kept)) by {
            assert forall|a: int, b: int| 0 <= a < b < kept implies
                search::lex_less(#[trigger] search::encoded_key(after_local, layout, a),
                    #[trigger] search::encoded_key(after_local, layout, b)) by {
                let oa = kept_indices[a];
                let ob = kept_indices[b];
                assert(0 <= oa < ob < g.count);
                assert(search::keys_ordered(old_local, layout, g.count as int));
                assert(search::lex_less(search::encoded_key(old_local, layout, oa),
                    search::encoded_key(old_local, layout, ob)));
            }
        }
        assert(validation::local_valid(after_local, layout, true));
    } else {
        assert(list_layout::list_shape(after_local, layout)) by {
            if g.fixed_value.is_some() {
                assert(after_local.len() == 4 + kept * g.stride);
            } else {
                if kept == 0 {
                    assert(write_pay == 0);
                    assert(after_local.len() == 4);
                } else {
                    let p = list_layout::payload_start(after_local, layout);
                    assert(p == 4 + (kept - 1) * 4);
                    assert(after_local.len() - p == write_pay);
                    assert forall|i: int| 0 <= i < kept - 1 implies {
                        let end = #[trigger] words::le_word(after_local, 4 + 4 * i);
                        &&& end <= after_local.len() - p
                        &&& if i == 0 { 0 <= end }
                            else { words::le_word(after_local, 4 + 4 * (i - 1)) <= end }
                    } by {
                        assert(words::le_word(after_local, 4 + 4 * i) == kept_ends[i + 1]);
                        if i > 0 {
                            assert(words::le_word(after_local, 4 + 4 * (i - 1)) == kept_ends[i]);
                            assert(kept_ends[i] <= kept_ends[i + 1]);
                        }
                        ends_monotone(kept_ends, kept, i + 1, kept);
                    }
                }
            }
        }
        assert(validation::local_valid(after_local, layout, true));
    }
    assert forall|j: int| 0 <= j < kept implies
        #[trigger] validation::child_valid(after_local, layout, j, (budget - 1) as nat, true) by {
        let orig = kept_indices[j];
        preservation::child_from_children(old_local, layout, 0, orig, (budget - 1) as nat, true);
        validation::child_definition(old_local, layout, orig, (budget - 1) as nat, true);
        validation::child_definition(after_local, layout, j, (budget - 1) as nat, true);
        let old_s = validation::child_span(old_local, layout, orig);
        let new_s = validation::child_span(after_local, layout, j);
        assert(after_local.subrange(new_s.start as int, new_s.end as int)
            == old_local.subrange(old_s.start as int, old_s.end as int));
    }
    preservation::children_from_all(after_local, layout, 0, (budget - 1) as nat, true);
}

proof fn ends_monotone(ends: Seq<int>, kept: int, a: int, b: int)
    requires ends.len() == kept + 1, 0 <= a <= b <= kept,
        forall|j: int| 0 <= j < kept ==> #[trigger] ends[j] <= ends[j + 1],
    ensures ends[a] <= ends[b],
    decreases b - a,
{
    if a < b {
        ends_monotone(ends, kept, a, b - 1);
        assert(ends[b - 1] <= ends[b]);
    }
}

/// Admits ancestor runs for a shrinking retain plan using the unchanged prefix `< region.start`.
#[verifier::spinoff_prover]
#[cfg_attr(target_os = "solana", inline(never))]
fn admit_retain_ancestors(bytes: &[u8], p: &Plan, Ghost(original): Ghost<Seq<u8>>) -> (result: Result<()>)
    requires
        replacement_admitted(original, *p),
        bytes.len() == original.len(),
        forall|at: int| 0 <= at < target(*p).start ==> bytes@[at] == original[at],
    ensures
        result.is_ok() ==> ancestor_edit::admitted(original, *p),
{
    proof { subtree_checked::admitted_geometry_proof(original, *p); }
    let mut i = 0usize;
    while i < p.trail.depth
        invariant
            i <= p.trail.depth < MAX_DEPTH,
            replacement_admitted(original, *p),
            subtree_checked::admitted_geometry(original, *p),
            bytes.len() == original.len(),
            forall|at: int| 0 <= at < target(*p).start ==> bytes@[at] == original[at],
            forall|j: int| 0 <= j < i && p.trail.nodes[j].run.count > 0 ==>
                #[trigger] subtree_checked::bounds_admitted(p.trail.nodes[j].payload_len, p.delta),
            forall|j: int| 0 <= j < i && p.trail.nodes[j].run.stride != 4 ==>
                #[trigger] run_safe(original, p.trail.nodes[j].run, p.delta)
                && (p.delta != 0 ==> run_payload(original, p.trail.nodes[j].run, p.trail.nodes[j].payload_len)),
        decreases p.trail.depth - i,
    {
        let node = p.trail.nodes[i];
        if node.run.count > 0 {
            let lower = if p.delta < 0 { (-p.delta) as u32 } else { 0 };
            if lower > node.payload_len || node.payload_len as i64 + p.delta > u32::MAX as i64 {
                return Err(Error::new(ErrorKind::ArithmeticOverflow, node.run.offset));
            }
        }
        if node.run.stride != 4 {
            proof { subtree_checked::admitted_extent(original, *p, i as int); }
            match check_run(bytes, node.run, p.delta, node.payload_len) {
                Ok(()) => (),
                Err(error) => return Err(error),
            }
            proof {
                assert(run_safe(bytes@, node.run, p.delta));
                if p.delta != 0 { assert(run_payload(bytes@, node.run, node.payload_len)); }
                assert forall|k: int| 0 <= k < node.run.count implies
                    #[trigger] patch_safe_at(original, node.run, p.delta, k) by {
                    assert(patch_safe_at(bytes@, node.run, p.delta, k));
                    run_index_bounds(node.run, p.trail.nodes[i + 1].region.start as int, k);
                    same_word_range(original, bytes@, run_at(node.run, k));
                }
                assert forall|k: int| 0 <= k < node.run.count && p.delta != 0 implies
                    #[trigger] words::le_word(original, node.run.offset + k * node.run.stride) <= node.payload_len by {
                    assert(words::le_word(bytes@, node.run.offset + k * node.run.stride) <= node.payload_len);
                    run_index_bounds(node.run, p.trail.nodes[i + 1].region.start as int, k);
                    same_word_range(original, bytes@, node.run.offset + k * node.run.stride);
                }
                assert(run_safe(original, node.run, p.delta));
                if p.delta != 0 { assert(run_payload(original, node.run, node.payload_len)); }
            }
        }
        assert forall|j: int| 0 <= j < i + 1 && p.trail.nodes[j].run.stride != 4 implies
            #[trigger] run_safe(original, p.trail.nodes[j].run, p.delta)
            && (p.delta != 0 ==> run_payload(original, p.trail.nodes[j].run, p.trail.nodes[j].payload_len)) by {
            if j == i { assert(p.trail.nodes[j] == node); }
        }
        i += 1;
    }
    Ok(())
}

/// Checks account envelope, resolves target collection, and starts an in-place retain session.
///
/// When `lazy` is `false`, validates the full path and target collection upfront so any
/// corruption fails read-only with poison clear. When `lazy` is `true`, validates headers
/// along the path and arms `poisoned` on any source fault.
#[doc(hidden)]
#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
#[cfg_attr(target_os = "solana", inline(never))]
pub fn prepare_retain<'a>(
    bytes: &'a mut [u8],
    discriminator: [u8; 8],
    minimum: u32,
    layout: &Layout,
    path: &InlinePath,
    lazy: bool,
    poisoned: &mut bool,
) -> (result: Result<RetainSession<'a>>)
    ensures
        result.is_err() ==> final(bytes)@ == old(bytes)@,
        result.is_ok() ==> {
            let s = result.unwrap();
            &&& retain_original(s) == old(bytes)@
            &&& retain_storage(s)@ == old(bytes)@
            &&& !retain_mutated(s) && !retain_peeked(s)
            &&& retain_read(s) == 0 && retain_kept(s) == 0
            &&& retain_root(s) == *layout && retain_path(s) == *path
            &&& retain_used(s) == words::le_word(old(bytes)@, 8)
            &&& *final(poisoned) == *old(poisoned)
        },
{
    if discriminator == [0u8; 8] { return Err(ErrorKind::InvalidSchema.into()); }
    if let Err(error) = checked_u32(bytes.len()) {
        if lazy { list_patch::source_error(error, poisoned); }
        return Err(error);
    }
    if bytes.len() < 12 {
        let error = Error::new(ErrorKind::Truncated, 0);
        if lazy { list_patch::source_error(error, poisoned); }
        return Err(error);
    }
    if bytes[0] != discriminator[0] || bytes[1] != discriminator[1]
        || bytes[2] != discriminator[2] || bytes[3] != discriminator[3]
        || bytes[4] != discriminator[4] || bytes[5] != discriminator[5]
        || bytes[6] != discriminator[6] || bytes[7] != discriminator[7]
    {
        let error = Error::new(ErrorKind::Discriminator, 0);
        if lazy { list_patch::source_error(error, poisoned); }
        return Err(error);
    }
    let minimum_used = match checked_delta(12, minimum as i64) {
        Ok(v) => v,
        Err(error) => {
            if lazy { list_patch::source_error(error, poisoned); }
            return Err(error);
        }
    };
    let used = match read_u32(bytes, 8) {
        Ok(v) => v,
        Err(error) => {
            if lazy { list_patch::source_error(error, poisoned); }
            return Err(error);
        }
    };
    if used < minimum_used || used as usize > bytes.len() {
        let error = Error::new(ErrorKind::UsedLength, 8);
        if lazy { list_patch::source_error(error, poisoned); }
        return Err(error);
    }
    let trail = if lazy {
        match trace_local(bytes, used, layout, path) {
            Ok(t) => t,
            Err(error) => { list_patch::source_error(error, poisoned); return Err(error); }
        }
    } else {
        trace(bytes, used, layout, path)?
    };
    let node = trail.nodes[trail.depth];
    let region = node.region;
    let local = &bytes[region.start as usize..region.end as usize];
    if !lazy {
        crate::validate(local, &trail.selected, MAX_DEPTH - trail.depth).map_err(|e: Error| e.rebase(region.start))?;
    }
    let count = match read_u32(local, 0) {
        Ok(v) => v,
        Err(error) => {
            let error = error.rebase(region.start);
            if lazy { list_patch::source_error(error, poisoned); }
            return Err(error);
        }
    };
    let (is_map, bool_key, key_width, fixed_value, stride, old_payload) = match trail.selected.head() {
        LayoutHead::List { element } => {
            proof {
                assert(crate::edit_layout::header_valid(local@, trail.selected));
                assert(list_layout::header_shape(local@, trail.selected));
                assert(words::le_word(local@, 0) == count);
            }
            match fixed_width(&element) {
                Some(w) => {
                    if w == 0 { return Err(ErrorKind::InvalidSchema.into()); }
                    proof {
                        assert(local@.len() == 4 + count as int * w);
                    }
                    (false, false, 0u32, Some(w), w, region.start + 4)
                }
                None => {
                    let dir_words = if count == 0 { 0u32 } else { count - 1 };
                    proof {
                        assert(list_layout::element_width(trail.selected).is_none());
                        assert(crate::struct_layout::directory_size(count as int) == 4 * dir_words as int);
                        assert(list_layout::payload_start(local@, trail.selected)
                            == 4 + 4 * dir_words as int);
                        assert(4 + dir_words as int * 4 <= local@.len());
                    }
                    let old_p = (region.start as u64 + 4 + dir_words as u64 * 4) as u32;
                    (false, false, 0u32, None, 4u32, old_p)
                }
            }
        }
        LayoutHead::Map { key, value } => {
            let bk = matches!(key.domain, KeyDomain::Bool);
            proof {
                assert(crate::edit_layout::header_valid(local@, trail.selected));
                assert(map_layout::header_shape(local@, trail.selected));
                assert(words::le_word(local@, 0) == count);
                assert(key.width > 0);
                if count > 0 {
                    assert(count as int * map_layout::entry_stride(trail.selected) <= local@.len() - 4);
                    assert(map_layout::entry_stride(trail.selected) <= local@.len() - 4) by(nonlinear_arith)
                        requires count >= 1, map_layout::entry_stride(trail.selected) >= 0,
                            count as int * map_layout::entry_stride(trail.selected) <= local@.len() - 4;
                }
            }
            match fixed_width(&value) {
                Some(w) => {
                    if w == 0 { return Err(ErrorKind::InvalidSchema.into()); }
                    proof {
                        assert(map_layout::entry_stride(trail.selected) == key.width as int + w as int);
                    }
                    let s = if count == 0 { 0u32 } else { key.width + w };
                    (true, bk, key.width, Some(w), s, region.start + 4)
                }
                None => {
                    proof {
                        assert(map_layout::entry_stride(trail.selected) == key.width as int + 4);
                    }
                    let s = if count == 0 { 0u32 } else { key.width + 4 };
                    let old_p = (region.start as u64 + 4 + count as u64 * s as u64) as u32;
                    (true, bk, key.width, None, s, old_p)
                }
            }
        }
        _ => return Err(ErrorKind::InvalidSchema.into()),
    };
    let payload_len = region.end - old_payload;
    let geom = RetainGeometry {
        region, count, is_map, bool_key, key_width, fixed_value, stride, old_payload, payload_len,
    };
    let original = Ghost(bytes@);
    proof {
        assert(local@ == original@.subrange(region.start as int, region.end as int));
        assert(words::le_word(local@, 0) == count);
        assert(geometry_valid(original@, trail.selected, geom));
    }
    Ok(RetainSession {
        bytes,
        trail,
        path: *path,
        used,
        geom,
        read: 0,
        kept: 0,
        read_pay: 0,
        write_pay: 0,
        next_end: 0,
        peeked: false,
        mutated: false,
        phase: 0,
        original,
        kept_indices: Ghost(Seq::<int>::empty()),
        kept_ends: Ghost(Seq::<int>::empty().push(0int)),
    })
}

impl<'a> RetainSession<'a> {
    spec fn state_valid(self) -> bool {
        let g = self.geom;
        &&& 12 <= self.used <= self.original@.len() <= u32::MAX
        &&& words::le_word(self.original@, 8) == self.used
        &&& trail_valid(self.original@, self.trail.root, self.path, self.trail, self.used)
        &&& g.region == self.trail.nodes[self.trail.depth as int].region
        &&& geometry_valid(self.original@, self.trail.selected, g)
        &&& 0 <= self.kept <= self.read <= g.count
        &&& (self.peeked ==> self.read < g.count)
        &&& 0 <= self.write_pay <= self.read_pay <= g.payload_len
        &&& (self.fixed_value_is_some() ==> self.read_pay == 0 && self.write_pay == 0 && self.next_end == 0)
        &&& (self.peeked && g.fixed_value.is_none() ==> self.read_pay <= self.next_end <= g.payload_len
            && self.next_end == if !g.is_map && self.read + 1 == g.count { g.payload_len as int }
                else if !g.is_map { words::le_word(self.original@, g.region.start + 4 + 4 * self.read) }
                else { words::le_word(self.original@, g.region.start + 4 + self.read * g.stride + g.key_width) })
        &&& (self.kept == self.read ==> !self.mutated && self.write_pay == self.read_pay)
        &&& (!self.mutated ==> forall|j: int| 0 <= j < self.kept ==> #[trigger] self.kept_indices@[j] == j)
        &&& indices_valid(self.kept_indices@, self.kept as int, self.read as int)
        &&& (g.fixed_value.is_none() ==> ends_valid(self.kept_ends@, self.kept as int, self.write_pay as int, self.read_pay as int))
        &&& read_prefix_ends(self.original@, g, self.read as int, self.read_pay as int)
        &&& compacted_prefix(self.original@, self.bytes@, self.trail.selected, g,
            self.kept as int, self.kept_indices@, self.kept_ends@)
        &&& unread_and_outer_frame(self.original@, self.bytes@, g,
            self.kept as int, self.read as int, self.read_pay as int, self.mutated)
    }

    #[verifier::type_invariant]
    closed spec fn valid(self) -> bool {
        self.phase == 0 ==> self.state_valid()
    }

    spec fn fixed_value_is_some(self) -> bool { self.geom.fixed_value.is_some() }

    /// Total element count of the collection at session start.
    #[inline(always)]
    pub fn count(&self) -> (result: u32)
        ensures result == retain_count(*self),
        no_unwind
    { self.geom.count }

    /// Number of elements retained so far.
    #[inline(always)]
    pub fn kept(&self) -> (result: u32)
        ensures result == retain_kept(*self),
        no_unwind
    { self.kept }

    /// Whether any byte in account storage has been modified so far.
    #[inline(always)]
    pub fn mutated(&self) -> (result: bool)
        ensures result == retain_mutated(*self),
        no_unwind
    { self.mutated }

    /// Read-only view of the underlying account slice for decoding the peeked item.
    #[inline(always)]
    pub fn inspect(&self) -> (result: &[u8])
        ensures result@ == retain_storage(*self)@,
        no_unwind
    { self.bytes }

    /// Inspects the next unread item without mutating any byte.
    ///
    /// Returns `Ok(None)` when all elements have been processed.
    /// For maps, checks bool key domain and strict ascending key order against the previous entry.
    /// For indexed layouts, validates the element's directory end word.
    #[verifier::spinoff_prover]
    #[verifier::rlimit(180)]
    pub fn peek(&mut self, poisoned: &mut bool) -> (result: Result<Option<RetainItem>>)
        ensures
            retain_storage(*final(self))@ == retain_storage(*old(self))@,
            retain_original(*final(self)) == retain_original(*old(self)),
            retain_mutated(*final(self)) == retain_mutated(*old(self)),
            retain_kept(*final(self)) == retain_kept(*old(self)),
            retain_read(*final(self)) == retain_read(*old(self)),
            retain_kept_indices(*final(self)) == retain_kept_indices(*old(self)),
            *old(poisoned) ==> *final(poisoned),
            result.is_ok() ==> *final(poisoned) == *old(poisoned),
            match result {
                Ok(None) => !retain_peeked(*final(self)) && retain_read(*final(self)) == retain_count(*old(self)),
                Ok(Some(item)) => retain_peeked(*final(self))
                    && item.key.start <= item.key.end <= retain_storage(*final(self)).len()
                    && item.value.start <= item.value.end <= retain_storage(*final(self)).len(),
                Err(_) => true,
            },
        no_unwind
    {
        hide(compacted_prefix);
        hide(read_prefix_ends);
        hide(indices_valid);
        hide(ends_valid);
        proof { use_type_invariant(&*self); }
        if self.phase != 0 || self.peeked {
            return Err(Error::new(ErrorKind::InvalidPlan, Error::NO_OFFSET));
        }
        let g = self.geom;
        if self.read == g.count { return Ok(None); }
        proof {
            if g.fixed_value.is_some() {
                assert(g.region.end - g.region.start == 4 + g.count as int * g.stride);
                assert(self.read as int * g.stride + g.stride <= g.count as int * g.stride) by(nonlinear_arith)
                    requires self.read < g.count, g.stride >= 0;
                assert(self.read as int * g.stride + g.stride <= g.region.end - g.region.start - 4);
            } else {
                let entries = if g.is_map { g.count as int } else { g.count as int - 1 };
                let local = self.original@.subrange(g.region.start as int, g.region.end as int);
                if !g.is_map {
                    assert(list_layout::element_width(self.trail.selected).is_none());
                    assert(list_layout::payload_start(local, self.trail.selected) == 4 + entries * 4);
                } else {
                    assert(map_layout::value_width(self.trail.selected).is_none());
                    assert(map_layout::payload_start(local, self.trail.selected) == 4 + entries * g.stride);
                }
                assert(g.old_payload == g.region.start + 4 + entries * g.stride);
                assert(self.read as int * g.stride <= entries * g.stride) by(nonlinear_arith)
                    requires self.read < g.count,
                        entries == if g.is_map { g.count as int } else { g.count as int - 1 },
                        g.stride >= 0;
                if g.is_map || self.read + 1 < g.count {
                    assert(self.read as int * g.stride + g.stride <= entries * g.stride) by(nonlinear_arith)
                        requires (g.is_map && self.read < g.count) || (!g.is_map && self.read + 1 < g.count),
                            entries == if g.is_map { g.count as int } else { g.count as int - 1 },
                            g.stride >= 0;
                }
                assert(self.read as int * g.stride <= g.old_payload - g.region.start - 4);
            }
            if self.read > 0 {
                assert((self.read as int - 1) * g.stride <= self.read as int * g.stride) by(nonlinear_arith)
                    requires self.read > 0, g.stride >= 0;
            }
        }
        let entry_at = (g.region.start as u64 + 4 + self.read as u64 * g.stride as u64) as u32;
        let key_span = if g.is_map {
            let k_end = entry_at + g.key_width;
            if g.bool_key && self.bytes[entry_at as usize] > 1 {
                let error = Error::new(ErrorKind::InvalidBool, entry_at);
                if self.trail.local { list_patch::source_error(error, poisoned); }
                return Err(error);
            }
            if self.read > 0 {
                let prev_at = (g.region.start as u64 + 4 + (self.read - 1) as u64 * g.stride as u64) as u32;
                let (_, prev_tail) = self.bytes.split_at(prev_at as usize);
                let (prev_key, _) = prev_tail.split_at(g.key_width as usize);
                let (_, cur_tail) = self.bytes.split_at(entry_at as usize);
                let (cur_key, _) = cur_tail.split_at(g.key_width as usize);
                match crate::compare_keys(prev_key, cur_key) {
                    Ordering::Less => (),
                    Ordering::Equal => {
                        let error = Error::new(ErrorKind::DuplicateKey, entry_at);
                        if self.trail.local { list_patch::source_error(error, poisoned); }
                        return Err(error);
                    }
                    Ordering::Greater => {
                        let error = Error::new(ErrorKind::UnsortedKeys, entry_at);
                        if self.trail.local { list_patch::source_error(error, poisoned); }
                        return Err(error);
                    }
                }
            }
            Span { start: entry_at, end: k_end }
        } else {
            Span { start: 0, end: 0 }
        };
        let value_span = match g.fixed_value {
            Some(w) => Span { start: entry_at + g.key_width, end: entry_at + g.key_width + w },
            None => {
                let (word_at, end) = if !g.is_map && self.read + 1 == g.count {
                    (g.region.start, g.payload_len)
                } else {
                    let at = entry_at + g.key_width;
                    let w = match read_u32(self.bytes, at) {
                        Ok(v) => v,
                        Err(_) => panic!("contained directory word"),
                    };
                    proof {
                        assert(at >= g.region.start + 4 + self.kept * g.stride) by(nonlinear_arith)
                            requires self.kept <= self.read, g.stride >= 0,
                                entry_at == g.region.start + 4 + self.read * g.stride, at == entry_at + g.key_width;
                        same_word_range(self.original@, self.bytes@, at as int);
                    }
                    (at, w)
                };
                if end < self.read_pay || end > g.payload_len {
                    let error = Error::new(ErrorKind::InvalidBoundary, word_at);
                    if self.trail.local { list_patch::source_error(error, poisoned); }
                    return Err(error);
                }
                self.phase = 1;
                self.next_end = end;
                self.peeked = true;
                self.phase = 0;
                return Ok(Some(RetainItem { key: key_span, value: Span { start: g.old_payload + self.read_pay, end: g.old_payload + end } }));
            }
        };
        self.peeked = true;
        Ok(Some(RetainItem { key: key_span, value: value_span }))
    }

    /// Commits the keep/drop decision for the currently peeked item.
    ///
    /// Never writes bytes when dropping (`keep == false`) or while in the no-write prefix
    /// (`kept == read`). Arms `*poisoned = true` immediately before the first actual byte write.
    #[verifier::spinoff_prover]
    #[verifier::rlimit(240)]
    pub fn step(&mut self, keep: bool, poisoned: &mut bool) -> (result: Result<()>)
        ensures
            retain_original(*final(self)) == retain_original(*old(self)),
            *old(poisoned) ==> *final(poisoned),
            result.is_ok() ==> {
                &&& !retain_peeked(*final(self))
                &&& retain_read(*final(self)) == retain_read(*old(self)) + 1
                &&& retain_kept(*final(self)) == retain_kept(*old(self)) + if keep { 1int } else { 0int }
                &&& ((!keep || retain_kept(*old(self)) == retain_read(*old(self))) ==>
                    retain_storage(*final(self))@ == retain_storage(*old(self))@
                    && retain_mutated(*final(self)) == retain_mutated(*old(self))
                    && *final(poisoned) == *old(poisoned))
                &&& ((keep && retain_kept(*old(self)) < retain_read(*old(self))) ==>
                    *final(poisoned) && retain_mutated(*final(self)))
            },
        no_unwind
    {
        hide(compacted_prefix);
        hide(read_prefix_ends);
        hide(unread_and_outer_frame);
        proof { use_type_invariant(&*self); }
        if self.phase != 0 || !self.peeked || self.read >= self.geom.count {
            return Err(Error::new(ErrorKind::InvalidPlan, Error::NO_OFFSET));
        }
        let g = self.geom;
        let r = self.read;
        let k = self.kept;
        let ghost before = self.bytes@;
        let ghost old_indices = self.kept_indices@;
        let ghost old_ends = self.kept_ends@;
        let ghost old_read_pay = self.read_pay;
        let ghost old_write_pay = self.write_pay;
        let next_pay = self.next_end;
        self.phase = 1;
        self.peeked = false;
        if !keep {
            self.read = r + 1;
            if g.fixed_value.is_none() {
                self.read_pay = next_pay;
            }
            proof {
                step_drop_proof(
                    self.original@, self.bytes@, self.trail.selected, g,
                    k as int, r as int, old_read_pay as int, old_write_pay as int,
                    self.read_pay as int, self.mutated, old_indices, old_ends,
                );
            }
            self.phase = 0;
            return Ok(());
        }
        if k == r {
            self.kept = k + 1;
            self.read = r + 1;
            if g.fixed_value.is_none() {
                self.write_pay = next_pay;
                self.read_pay = next_pay;
            }
            self.kept_indices = Ghost(old_indices.push(r as int));
            if g.fixed_value.is_none() {
                self.kept_ends = Ghost(old_ends.push(next_pay as int));
            }
            proof {
                assert(self.bytes@ == self.original@) by { reveal(unread_and_outer_frame); }
                step_noop_keep_proof(
                    self.original@, self.bytes@, self.trail.selected, g,
                    k as int, old_read_pay as int, self.read_pay as int,
                    old_indices, old_ends,
                );
            }
            self.phase = 0;
            return Ok(());
        }
        // k < r: first or subsequent actual byte write. Arm sticky poison BEFORE any mutation!
        *poisoned = true;
        self.mutated = true;
        match g.fixed_value {
            Some(_) => {
                step_fixed_move(
                    self.bytes, g, self.trail.selected, k, r,
                    self.original, self.kept_indices, self.kept_ends,
                );
                self.kept = k + 1;
                self.read = r + 1;
                self.kept_indices = Ghost(old_indices.push(r as int));
                proof {
                    assert(indices_valid(self.kept_indices@, self.kept as int, self.read as int));
                    assert(read_prefix_ends(self.original@, g, self.read as int, 0)) by {
                        reveal(read_prefix_ends);
                    }
                }
            }
            None => {
                let new_end = step_indexed_move(
                    self.bytes, g, self.trail.selected, k, r,
                    self.read_pay, self.write_pay, next_pay,
                    self.original, self.kept_indices, self.kept_ends,
                );
                self.write_pay = new_end;
                self.read_pay = next_pay;
                self.kept = k + 1;
                self.read = r + 1;
                self.kept_indices = Ghost(old_indices.push(r as int));
                self.kept_ends = Ghost(old_ends.push(new_end as int));
                proof {
                    assert(indices_valid(self.kept_indices@, self.kept as int, self.read as int));
                }
            }
        }
        self.phase = 0;
        Ok(())
    }

    /// Finalizes compaction, updates `count`, shifts outer tail, patches ancestors, zeroes freed tail,
    /// updates `used_len`, clears `*poisoned` on success, and returns the removed element count.
    #[verifier::spinoff_prover]
    #[verifier::rlimit(240)]
    #[cfg_attr(target_os = "solana", inline(never))]
    pub fn finish(self, poisoned: &mut bool) -> (result: Result<u32>)
        ensures
            match result {
                Ok(removed) => session_finished(self, final(retain_storage(self))@, removed)
                    && (retain_kept(self) == retain_count(self) ==> *final(poisoned) == *old(poisoned))
                    && (retain_kept(self) < retain_count(self) ==> !*final(poisoned)),
                Err(_) => *old(poisoned) ==> *final(poisoned),
            },
    {
        hide(compacted_prefix);
        hide(read_prefix_ends);
        hide(unread_and_outer_frame);
        proof { use_type_invariant(&self); }
        if self.phase != 0 || self.peeked || self.read != self.geom.count {
            return Err(Error::new(ErrorKind::InvalidPlan, Error::NO_OFFSET));
        }
        let g = self.geom;
        if self.kept == g.count {
            proof {
                reveal(compacted_prefix);
                reveal(read_prefix_ends);
                reveal(unread_and_outer_frame);
                // No-op: every element was kept, zero bytes were ever written.
                assert(!self.mutated);
                assert(self.bytes@ == self.original@);
                noop_session_finished(self);
            }
            return Ok(0);
        }
        let RetainSession {
            bytes, trail, path, used, geom: _, read: _, kept, read_pay: _, write_pay,
            next_end: _, peeked: _, mutated: _, phase: _, original,
            kept_indices: _kept_indices, kept_ends: _kept_ends,
        } = self;
        proof {
            assert(bytes@.len() == original@.len()
                && forall|p: int| 0 <= p < bytes@.len() && (p < g.region.start + 4 || p >= g.region.end)
                    ==> #[trigger] bytes@[p] == original@[p]) by {
                reveal(unread_and_outer_frame);
            }
            if g.fixed_value.is_some() {
                assert(g.region.end - g.region.start == 4 + g.count as int * g.stride);
                assert(kept as int * g.stride <= g.count as int * g.stride) by(nonlinear_arith)
                    requires kept < g.count, g.stride >= 0;
            } else if g.is_map {
                assert(g.old_payload == g.region.start + 4 + g.count as int * g.stride);
                assert(kept as int * g.stride <= g.count as int * g.stride) by(nonlinear_arith)
                    requires kept < g.count, g.stride >= 0;
            } else {
                assert(g.old_payload == g.region.start + 4 + (g.count - 1) * 4);
            }
        }
        let new_dir_bytes: u32 = if g.fixed_value.is_some() || g.is_map {
            (kept as u64 * g.stride as u64) as u32
        } else if kept == 0 {
            0u32
        } else {
            ((kept - 1) as u64 * 4) as u32
        };
        let new_payload: u32 = g.region.start + 4 + new_dir_bytes;
        let new_len: u32 = if g.fixed_value.is_some() {
            4 + new_dir_bytes
        } else {
            4 + new_dir_bytes + write_pay
        };
        let old_len = g.region.end - g.region.start;
        proof {
            assert(4 <= new_len <= old_len);
        }
        let delta: i64 = new_len as i64 - old_len as i64;
        let new_used: u32 = (used as i64 + delta) as u32;
        let plan = Plan {
            key: &[],
            map: None,
            variable_map: None,
            region: g.region,
            indexed: None,
            splice: None,
            list: None,
            trail,
            path,
            discriminator: [bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]],
            old_used: used,
            replacement_len: new_len,
            delta,
            new_used,
            required: used,
            storage_limit: bytes.len() as u32,
        };
        proof {
            reveal(replacement_admitted); reveal(subtree_plan);
            reveal(list_checked); reveal(fixed_map::map_checked);
            reveal(indexed_map::checked); reveal(indexed_insert::indexed_checked);
            reveal(indexed_remove::splice_checked); reveal(target);
            assert(replacement_admitted(original@, plan));
            assert(subtree_plan(plan));
        }
        match admit_retain_ancestors(bytes, &plan, original) {
            Ok(()) => (),
            Err(error) => {
                if trail.local { list_patch::source_error(error, poisoned); }
                return Err(error);
            }
        }
        // Arm sticky poison before mutating bytes in finish.
        *poisoned = true;
        let ghost before_shift = bytes@;
        if g.fixed_value.is_none() && write_pay > 0 && new_payload < g.old_payload {
            match crate::move_bytes(
                bytes,
                Span { start: g.old_payload, end: g.old_payload + write_pay },
                new_payload,
            ) {
                Ok(()) => (),
                Err(_) => panic!("checked indexed finish payload shift"),
            }
        }
        let ghost after_pay = bytes@;
        crate::words::write_contained_word(bytes, g.region.start as usize, kept);
        let ghost after_count = bytes@;
        if delta < 0 && g.region.end < used {
            match crate::move_bytes(
                bytes,
                Span { start: g.region.end, end: used },
                g.region.start + new_len,
            ) {
                Ok(()) => (),
                Err(_) => panic!("checked outer tail shift"),
            }
        }
        let ghost encoded = bytes@;
        proof {
        assert(payload_frame(original@, encoded, plan)) by {
            finish_payload_frame(original@, after_count, encoded, plan, g, used, new_len, delta, new_used);
        }
        }
        match ancestor_edit::finish_replacement(bytes, &plan, original) {
            Ok(()) => (),
            Err(error) => return Err(error),
        }
        *poisoned = false;
        proof {
            finish_post_proof(
                original@, before_shift, after_pay, after_count, encoded, bytes@,
                plan, g, used, kept, write_pay, new_payload, new_len,
                _kept_indices@, _kept_ends@,
            );
            assert(session_finished(self, bytes@, (g.count - kept) as u32));
        }
        Ok(g.count - kept)
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
proof fn step_drop_proof(
    original: Seq<u8>,
    bytes: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    k: int,
    r: int,
    old_read_pay: int,
    old_write_pay: int,
    new_read_pay: int,
    mutated: bool,
    old_indices: Seq<int>,
    old_ends: Seq<int>,
)
    requires
        geometry_valid(original, layout, g),
        0 <= k <= r < g.count,
        0 <= old_write_pay <= old_read_pay <= new_read_pay <= g.payload_len,
        g.fixed_value.is_some() ==> old_read_pay == 0 && old_write_pay == 0 && new_read_pay == 0,
        g.fixed_value.is_none() ==> new_read_pay == if !g.is_map && r + 1 == g.count { g.payload_len as int }
            else if !g.is_map { words::le_word(original, g.region.start + 4 + 4 * r) }
            else { words::le_word(original, g.region.start + 4 + r * g.stride + g.key_width) },
        indices_valid(old_indices, k, r),
        g.fixed_value.is_none() ==> ends_valid(old_ends, k, old_write_pay, old_read_pay),
        read_prefix_ends(original, g, r, old_read_pay),
        unread_and_outer_frame(original, bytes, g, k, r, old_read_pay, mutated),
    ensures
        indices_valid(old_indices, k, r + 1),
        g.fixed_value.is_none() ==> ends_valid(old_ends, k, old_write_pay, new_read_pay),
        read_prefix_ends(original, g, r + 1, new_read_pay),
        unread_and_outer_frame(original, bytes, g, k, r + 1, new_read_pay, mutated),
{
    assert(indices_valid(old_indices, k, r + 1));
    if g.fixed_value.is_none() {
        assert(ends_valid(old_ends, k, old_write_pay, new_read_pay));
        assert(read_prefix_ends(original, g, r + 1, new_read_pay));
    }
    assert(unread_and_outer_frame(original, bytes, g, k, r + 1, new_read_pay, mutated)) by {
        if g.fixed_value.is_some() {
            assert((r + 1) * g.stride >= r * g.stride) by(nonlinear_arith) requires g.stride >= 0;
            if g.is_map {
                assert(r * g.stride + g.stride <= g.count * g.stride) by(nonlinear_arith)
                    requires r < g.count, g.stride >= 0;
                assert(bytes.subrange(g.region.start + 4 + r * g.stride, g.region.start + 4 + r * g.stride + g.key_width)
                    =~= original.subrange(g.region.start + 4 + r * g.stride, g.region.start + 4 + r * g.stride + g.key_width));
            }
        } else if g.is_map {
            assert(k * g.stride <= r * g.stride) by(nonlinear_arith) requires k <= r, g.stride >= 0;
            assert(r * g.stride + g.stride <= g.count * g.stride) by(nonlinear_arith)
                requires r < g.count, g.stride >= 0;
            assert(bytes.subrange(g.region.start + 4 + r * g.stride, g.region.start + 4 + r * g.stride + g.key_width)
                =~= original.subrange(g.region.start + 4 + r * g.stride, g.region.start + 4 + r * g.stride + g.key_width));
        }
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
proof fn step_noop_keep_proof(
    original: Seq<u8>,
    bytes: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    k: int,
    old_read_pay: int,
    new_read_pay: int,
    old_indices: Seq<int>,
    old_ends: Seq<int>,
)
    requires
        geometry_valid(original, layout, g),
        0 <= k < g.count,
        0 <= old_read_pay <= new_read_pay <= g.payload_len,
        bytes == original,
        g.fixed_value.is_some() ==> old_read_pay == 0 && new_read_pay == 0,
        g.fixed_value.is_none() ==> new_read_pay == if !g.is_map && k + 1 == g.count { g.payload_len as int }
            else if !g.is_map { words::le_word(original, g.region.start + 4 + 4 * k) }
            else { words::le_word(original, g.region.start + 4 + k * g.stride + g.key_width) },
        indices_valid(old_indices, k, k),
        forall|j: int| 0 <= j < k ==> #[trigger] old_indices[j] == j,
        g.fixed_value.is_none() ==> ends_valid(old_ends, k, old_read_pay, old_read_pay),
        read_prefix_ends(original, g, k, old_read_pay),
        compacted_prefix(original, bytes, layout, g, k, old_indices, old_ends),
    ensures
        ({
            let new_indices = old_indices.push(k);
            let new_ends = if g.fixed_value.is_none() { old_ends.push(new_read_pay) } else { old_ends };
            &&& indices_valid(new_indices, k + 1, k + 1)
            &&& forall|j: int| 0 <= j < k + 1 ==> #[trigger] new_indices[j] == j
            &&& (g.fixed_value.is_none() ==> ends_valid(new_ends, k + 1, new_read_pay, new_read_pay))
            &&& read_prefix_ends(original, g, k + 1, new_read_pay)
            &&& compacted_prefix(original, bytes, layout, g, k + 1, new_indices, new_ends)
            &&& unread_and_outer_frame(original, bytes, g, k + 1, k + 1, new_read_pay, false)
        }),
{
    hide(unread_and_outer_frame);
    hide(read_prefix_ends);
    let new_indices = old_indices.push(k);
    let new_ends = if g.fixed_value.is_none() { old_ends.push(new_read_pay) } else { old_ends };
    if g.fixed_value.is_none() {
        orig_span_from_prefix(original, layout, g, k, old_read_pay, new_read_pay);
        assert(ends_valid(new_ends, k + 1, new_read_pay, new_read_pay));
        assert(read_prefix_ends(original, g, k + 1, new_read_pay)) by { reveal(read_prefix_ends); }
    } else {
        assert(read_prefix_ends(original, g, k + 1, new_read_pay)) by { reveal(read_prefix_ends); }
    }
    assert(compacted_prefix(original, bytes, layout, g, k + 1, new_indices, new_ends)) by {
        if g.fixed_value.is_some() {
            assert forall|j: int| 0 <= j < k + 1 implies {
                let orig = new_indices[j];
                #[trigger] bytes.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + (j + 1) * g.stride)
                    == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + (orig + 1) * g.stride)
            } by {
                assert(new_indices[j] == j);
            }
        } else if g.is_map {
            assert forall|j: int| 0 <= j < k + 1 implies {
                let orig = new_indices[j];
                &&& #[trigger] words::le_word(bytes, g.region.start + 4 + j * g.stride + g.key_width) == new_ends[j + 1]
                &&& bytes.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + j * g.stride + g.key_width)
                    == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + orig * g.stride + g.key_width)
                &&& bytes.subrange(g.old_payload + new_ends[j], g.old_payload + new_ends[j + 1])
                    == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                        orig_item_span(original, layout, g, orig).end as int)
            } by {
                if j < k {
                    assert(new_indices[j] == old_indices[j]);
                    assert(new_ends[j] == old_ends[j] && new_ends[j + 1] == old_ends[j + 1]);
                } else {
                    assert(new_ends[k] == old_read_pay && new_ends[k + 1] == new_read_pay);
                }
            }
        } else {
            assert forall|j: int| 0 <= j < k + 1 implies {
                let orig = new_indices[j];
                &&& (j < g.count - 1 ==> #[trigger] words::le_word(bytes, g.region.start + 4 + 4 * j) == new_ends[j + 1])
                &&& bytes.subrange(g.old_payload + new_ends[j], g.old_payload + new_ends[j + 1])
                    == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                        orig_item_span(original, layout, g, orig).end as int)
            } by {
                if j < k {
                    assert(new_indices[j] == old_indices[j]);
                    assert(new_ends[j] == old_ends[j] && new_ends[j + 1] == old_ends[j + 1]);
                } else {
                    assert(new_ends[k] == old_read_pay && new_ends[k + 1] == new_read_pay);
                }
            }
        }
    }
    assert(unread_and_outer_frame(original, bytes, g, k + 1, k + 1, new_read_pay, false)) by {
        reveal(unread_and_outer_frame);
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
proof fn finish_post_proof(
    original: Seq<u8>,
    before_shift: Seq<u8>,
    after_pay: Seq<u8>,
    after_count: Seq<u8>,
    encoded: Seq<u8>,
    after: Seq<u8>,
    plan: Plan,
    g: RetainGeometry,
    used: u32,
    kept: u32,
    write_pay: u32,
    new_payload: u32,
    new_len: u32,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
)
    requires
        geometry_valid(original, plan.trail.selected, g),
        0 <= kept < g.count,
        0 <= write_pay <= g.payload_len,
        indices_valid(kept_indices, kept as int, g.count as int),
        g.fixed_value.is_none() ==> ends_valid(kept_ends, kept as int, write_pay as int, g.payload_len as int),
        g.fixed_value.is_none() ==> new_payload == compacted_payload_start(g, kept as int),
        new_len == compacted_len(g, kept as int, write_pay as int),
        target(plan) == g.region,
        plan.old_used == used,
        plan.replacement_len == new_len,
        plan.delta == new_len as int - (g.region.end - g.region.start),
        plan.new_used == used as int + plan.delta,
        plan.required == used,
        12 <= plan.new_used <= used <= original.len() <= u32::MAX,
        words::le_word(original, 8) == used,
        trail_valid(original, plan.trail.root, plan.path, plan.trail, used),
        g.region == plan.trail.nodes[plan.trail.depth as int].region,
        replacement_checked(original, plan),
        subtree_plan(plan),
        payload_frame(original, encoded, plan),
        replacement_result(original, encoded, after, plan),
        compacted_prefix(original, before_shift, plan.trail.selected, g, kept as int, kept_indices, kept_ends),
        before_shift.len() == original.len(),
        after_pay.len() == original.len(),
        after_count.len() == original.len(),
        encoded.len() == original.len(),
        forall|p: int| 0 <= p < original.len() ==> #[trigger] after_pay[p] ==
            if g.fixed_value.is_none() && write_pay > 0 && new_payload < g.old_payload
                && new_payload <= p < new_payload + write_pay
            { before_shift[g.old_payload + (p - new_payload)] } else { before_shift[p] },
        words::encode_frame(after_pay, after_count, g.region.start as int),
        words::le_word(after_count, g.region.start as int) == kept,
        forall|p: int| 0 <= p < original.len() && p < g.region.start + new_len ==> #[trigger] encoded[p] == after_count[p],
    ensures
        retain_finished(
            original, after, plan.trail.root, plan.trail.selected, plan.path,
            used, plan.new_used, g.region, kept, kept_indices,
        ),
{
    hide(compacted_prefix);
    let after_local = encoded.subrange(g.region.start as int, g.region.start + new_len);
    assert(words::le_word(after_local, 0) == kept) by {
        same_word_range(after_count, encoded, g.region.start as int);
        word_in_subrange(encoded, g.region.start as int, new_len as int, 0);
    }
    assert(after_local == after.subrange(g.region.start as int, g.region.start + new_len)) by {
        reveal(replacement_result); reveal(target);
        assert(after.subrange(g.region.start as int, g.region.start + new_len)
            =~= encoded.subrange(g.region.start as int, g.region.start + new_len));
    }
    finish_local_subsequence(
        original, before_shift, after_pay, after_count, encoded,
        plan.trail.selected, g, kept as int, write_pay as int,
        kept_indices, kept_ends, new_payload as int, new_len as int,
    );
    if validation::schema_valid(original.subrange(12, used as int), plan.trail.root, MAX_DEPTH as nat, true) {
        nested::trail_schema(original, plan, MAX_DEPTH as nat, true, plan.trail.depth as int);
        compacted_collection_valid(
            original, after_local, plan.trail.selected, g,
            kept as int, write_pay as int, kept_indices, kept_ends,
            (MAX_DEPTH - plan.trail.depth) as nat,
        );
        subtree_replace_preserves(original, encoded, after, plan);
    } else if validation::local_valid(original.subrange(g.region.start as int, g.region.end as int), plan.trail.selected, true) {
        finish_local_elements_match(
            original, after_local, plan.trail.selected, g,
            kept as int, write_pay as int, kept_indices, kept_ends,
        );
    }
    reveal(replacement_result); reveal(target);
    assert(after.subrange(0, 8) =~= original.subrange(0, 8));
    assert(after.subrange(used as int, after.len() as int) =~= original.subrange(used as int, original.len() as int));
}

#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn step_fixed_move(
    bytes: &mut [u8],
    g: RetainGeometry,
    _layout: Layout,
    k: u32,
    r: u32,
    Ghost(original): Ghost<Seq<u8>>,
    Ghost(old_indices): Ghost<Seq<int>>,
    Ghost(old_ends): Ghost<Seq<int>>,
)
    requires
        geometry_valid(original, _layout, g),
        g.fixed_value.is_some(),
        0 <= k < r < g.count,
        indices_valid(old_indices, k as int, r as int),
        compacted_prefix(original, old(bytes)@, _layout, g, k as int, old_indices, old_ends),
        unread_and_outer_frame(original, old(bytes)@, g, k as int, r as int, 0, true)
            || unread_and_outer_frame(original, old(bytes)@, g, k as int, r as int, 0, false),
    ensures
        final(bytes).len() == old(bytes).len(),
        compacted_prefix(original, final(bytes)@, _layout, g, (k + 1) as int, old_indices.push(r as int), old_ends),
        unread_and_outer_frame(original, final(bytes)@, g, (k + 1) as int, (r + 1) as int, 0, true),
    no_unwind
{
    let ghost before = bytes@;
    proof {
        assert(g.region.end - g.region.start == 4 + g.count as int * g.stride);
        assert(r as int * g.stride + g.stride <= g.count as int * g.stride) by(nonlinear_arith)
            requires r < g.count, g.stride >= 0;
        assert(k as int * g.stride + g.stride <= r as int * g.stride) by(nonlinear_arith)
            requires k < r, g.stride >= 0;
    }
    let src_start = (g.region.start as u64 + 4 + r as u64 * g.stride as u64) as u32;
    let dst_start = (g.region.start as u64 + 4 + k as u64 * g.stride as u64) as u32;
    match crate::move_bytes(bytes, Span { start: src_start, end: src_start + g.stride }, dst_start) {
        Ok(()) => (),
        Err(_) => panic!("checked fixed retain move"),
    }
    proof {
        let new_indices = old_indices.push(r as int);
        assert forall|j: int| 0 <= j < k + 1 implies {
            let orig = new_indices[j];
            #[trigger] bytes@.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + (j + 1) * g.stride)
                == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + (orig + 1) * g.stride)
        } by {
            if j < k {
                assert(0 <= j * g.stride && j * g.stride <= (j + 1) * g.stride
                    && (j + 1) * g.stride <= k * g.stride
                    && k * g.stride <= r * g.stride
                    && r * g.stride <= g.count * g.stride) by(nonlinear_arith)
                    requires 0 <= j < k < r < g.count, g.stride >= 0;
                assert(bytes@.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + (j + 1) * g.stride)
                    =~= before.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + (j + 1) * g.stride));
            } else {
                assert(g.region.start + 4 + (k + 1) * g.stride == dst_start + g.stride) by(nonlinear_arith)
                    requires dst_start == g.region.start + 4 + k * g.stride;
                assert(g.region.start + 4 + (r + 1) * g.stride == src_start + g.stride) by(nonlinear_arith)
                    requires src_start == g.region.start + 4 + r * g.stride;
                assert(bytes@.subrange(dst_start as int, dst_start + g.stride)
                    =~= before.subrange(src_start as int, src_start + g.stride));
                assert(before.subrange(src_start as int, src_start + g.stride)
                    =~= original.subrange(src_start as int, src_start + g.stride));
            }
        }
        assert(unread_and_outer_frame(original, bytes@, g, (k + 1) as int, (r + 1) as int, 0, true)) by {
            assert((r + 1) * g.stride >= r * g.stride) by(nonlinear_arith) requires g.stride >= 0;
            if g.is_map {
                assert(bytes@.subrange(src_start as int, src_start + g.key_width)
                    =~= original.subrange(src_start as int, src_start + g.key_width));
            }
        }
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn step_indexed_move(
    bytes: &mut [u8],
    g: RetainGeometry,
    _layout: Layout,
    k: u32,
    r: u32,
    old_read_pay: u32,
    old_write_pay: u32,
    next_pay: u32,
    Ghost(original): Ghost<Seq<u8>>,
    Ghost(old_indices): Ghost<Seq<int>>,
    Ghost(old_ends): Ghost<Seq<int>>,
) -> (new_end: u32)
    requires
        geometry_valid(original, _layout, g),
        g.fixed_value.is_none(),
        0 <= k < r < g.count,
        0 <= old_write_pay <= old_read_pay <= next_pay <= g.payload_len,
        next_pay == if !g.is_map && r + 1 == g.count { g.payload_len as int }
            else if !g.is_map { words::le_word(original, g.region.start + 4 + 4 * r) }
            else { words::le_word(original, g.region.start + 4 + r * g.stride + g.key_width) },
        indices_valid(old_indices, k as int, r as int),
        ends_valid(old_ends, k as int, old_write_pay as int, old_read_pay as int),
        read_prefix_ends(original, g, r as int, old_read_pay as int),
        compacted_prefix(original, old(bytes)@, _layout, g, k as int, old_indices, old_ends),
        unread_and_outer_frame(original, old(bytes)@, g, k as int, r as int, old_read_pay as int, true)
            || unread_and_outer_frame(original, old(bytes)@, g, k as int, r as int, old_read_pay as int, false),
    ensures
        new_end == old_write_pay + (next_pay - old_read_pay),
        new_end <= next_pay <= g.payload_len,
        final(bytes).len() == old(bytes).len(),
        ends_valid(old_ends.push(new_end as int), (k + 1) as int, new_end as int, next_pay as int),
        read_prefix_ends(original, g, (r + 1) as int, next_pay as int),
        compacted_prefix(original, final(bytes)@, _layout, g, (k + 1) as int, old_indices.push(r as int), old_ends.push(new_end as int)),
        unread_and_outer_frame(original, final(bytes)@, g, (k + 1) as int, (r + 1) as int, next_pay as int, true),
    no_unwind
{
    hide(compacted_prefix);
    hide(read_prefix_ends);
    hide(unread_and_outer_frame);
    let ghost before = bytes@;
    let len = next_pay - old_read_pay;
    let new_end = old_write_pay + len;
    proof {
        assert(bytes@.len() == original.len()) by { reveal(unread_and_outer_frame); }
        assert(k + 1 <= r && r < g.count);
        if !g.is_map {
            assert(k <= g.count - 2);
            assert(list_layout::element_width(_layout).is_none());
            assert(g.old_payload == g.region.start + 4 + (g.count - 1) * 4);
            assert(r as int * g.stride <= (g.count - 1) * 4);
            assert(k as int * g.stride + 4 <= (g.count - 1) * 4);
        } else {
            assert(map_layout::value_width(_layout).is_none());
            assert(g.old_payload == g.region.start + 4 + g.count as int * g.stride);
            assert(k as int * g.stride + g.stride <= r as int * g.stride) by(nonlinear_arith)
                requires k < r, g.stride >= 0;
            assert(r as int * g.stride + g.stride <= g.count as int * g.stride) by(nonlinear_arith)
                requires r < g.count, g.stride >= 0;
        }
        assert(new_end <= next_pay <= g.payload_len);
    }
    let src_dir = (g.region.start as u64 + 4 + r as u64 * g.stride as u64) as u32;
    let dst_dir = (g.region.start as u64 + 4 + k as u64 * g.stride as u64) as u32;
    if g.is_map {
        match crate::move_bytes(bytes, Span { start: src_dir, end: src_dir + g.key_width }, dst_dir) {
            Ok(()) => (),
            Err(_) => panic!("checked indexed map key move"),
        }
    }
    let ghost after_key = bytes@;
    crate::words::write_contained_word(bytes, (dst_dir + g.key_width) as usize, new_end);
    let ghost after_word = bytes@;
    if old_write_pay < old_read_pay && len > 0 {
        match crate::move_bytes(
            bytes,
            Span { start: g.old_payload + old_read_pay, end: g.old_payload + next_pay },
            g.old_payload + old_write_pay,
        ) {
            Ok(()) => (),
            Err(_) => panic!("checked indexed payload move"),
        }
    }
    proof {
        if g.is_map {
            step_indexed_map_proof(
                original, before, after_key, after_word, bytes@,
                _layout, g, k as int, r as int,
                old_read_pay as int, old_write_pay as int, next_pay as int, new_end as int,
                src_dir as int, dst_dir as int, old_indices, old_ends,
            );
        } else {
            step_indexed_list_proof(
                original, before, after_word, bytes@,
                _layout, g, k as int, r as int,
                old_read_pay as int, old_write_pay as int, next_pay as int, new_end as int,
                dst_dir as int, old_indices, old_ends,
            );
        }
    }
    new_end
}

#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
proof fn step_indexed_map_proof(
    original: Seq<u8>,
    before: Seq<u8>,
    after_key: Seq<u8>,
    after_word: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    k: int,
    r: int,
    old_read_pay: int,
    old_write_pay: int,
    next_pay: int,
    new_end: int,
    src_dir: int,
    dst_dir: int,
    old_indices: Seq<int>,
    old_ends: Seq<int>,
)
    requires
        geometry_valid(original, layout, g),
        g.fixed_value.is_none(),
        g.is_map,
        0 <= k < r < g.count,
        0 <= old_write_pay <= old_read_pay <= next_pay <= g.payload_len,
        new_end == old_write_pay + (next_pay - old_read_pay),
        src_dir == g.region.start + 4 + r * g.stride,
        dst_dir == g.region.start + 4 + k * g.stride,
        next_pay == words::le_word(original, g.region.start + 4 + r * g.stride + g.key_width),
        indices_valid(old_indices, k, r),
        ends_valid(old_ends, k, old_write_pay, old_read_pay),
        read_prefix_ends(original, g, r, old_read_pay),
        compacted_prefix(original, before, layout, g, k, old_indices, old_ends),
        unread_and_outer_frame(original, before, g, k, r, old_read_pay, true)
            || unread_and_outer_frame(original, before, g, k, r, old_read_pay, false),
        after_key.len() == original.len(),
        after_word.len() == original.len(),
        after.len() == original.len(),
        forall|p: int| 0 <= p < original.len() ==> #[trigger] after_key[p] ==
            if dst_dir <= p < dst_dir + g.key_width { before[src_dir + (p - dst_dir)] }
            else { before[p] },
        words::encode_frame(after_key, after_word, dst_dir + g.key_width),
        words::le_word(after_word, dst_dir + g.key_width) == new_end,
        forall|p: int| 0 <= p < original.len() ==> #[trigger] after[p] ==
            if old_write_pay < old_read_pay && next_pay > old_read_pay
                && g.old_payload + old_write_pay <= p < g.old_payload + new_end
            { after_word[g.old_payload + old_read_pay + (p - (g.old_payload + old_write_pay))] }
            else { after_word[p] },
    ensures
        ends_valid(old_ends.push(new_end), k + 1, new_end, next_pay),
        read_prefix_ends(original, g, r + 1, next_pay),
        compacted_prefix(original, after, layout, g, k + 1, old_indices.push(r), old_ends.push(new_end)),
        unread_and_outer_frame(original, after, g, k + 1, r + 1, next_pay, true),
{
    hide(read_prefix_ends);
    hide(unread_and_outer_frame);
    hide(compacted_prefix);
    let new_indices = old_indices.push(r);
    let new_ends = old_ends.push(new_end);
    orig_span_from_prefix(original, layout, g, r, old_read_pay, next_pay);
    assert(g.stride == g.key_width + 4);
    assert(0 <= k * g.stride && k * g.stride + g.stride == (k + 1) * g.stride
        && (k + 1) * g.stride <= r * g.stride
        && r * g.stride + g.stride <= g.count * g.stride) by(nonlinear_arith)
        requires 0 <= k < r < g.count, g.stride >= 0;
    assert(dst_dir + g.stride == g.region.start + 4 + (k + 1) * g.stride);
    assert(dst_dir + g.key_width + 4 == g.region.start + 4 + (k + 1) * g.stride);
    assert(g.region.start + 4 + (k + 1) * g.stride <= src_dir);
    assert(src_dir + g.stride <= g.old_payload);
    assert(ends_valid(new_ends, k + 1, new_end, next_pay));
    assert(read_prefix_ends(original, g, r + 1, next_pay)) by { reveal(read_prefix_ends); }
    assert(before.len() == original.len()
        && before.subrange(src_dir, src_dir + g.key_width)
            == original.subrange(src_dir, src_dir + g.key_width)
        && before.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay)
            == original.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay)) by {
        reveal(unread_and_outer_frame);
        assert(before.subrange(src_dir, src_dir + g.key_width)
            =~= original.subrange(src_dir, src_dir + g.key_width));
        assert(before.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay)
            =~= original.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay));
    }
    assert(compacted_prefix(original, after, layout, g, k + 1, new_indices, new_ends)) by {
        reveal(compacted_prefix);
        assert forall|j: int| 0 <= j < k + 1 implies {
            let orig = new_indices[j];
            &&& #[trigger] words::le_word(after, g.region.start + 4 + j * g.stride + g.key_width) == new_ends[j + 1]
            &&& after.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + j * g.stride + g.key_width)
                == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + orig * g.stride + g.key_width)
            &&& after.subrange(g.old_payload + new_ends[j], g.old_payload + new_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int)
        } by {
            if j < k {
                assert(0 <= j * g.stride && j * g.stride + g.stride == (j + 1) * g.stride
                    && (j + 1) * g.stride <= k * g.stride) by(nonlinear_arith)
                    requires 0 <= j < k, g.stride >= 0;
                assert forall|p: int| g.region.start + 4 + j * g.stride <= p < g.region.start + 4 + (j + 1) * g.stride
                    implies #[trigger] after[p] == before[p] by {
                    assert(after[p] == after_word[p] && after_word[p] == after_key[p] && after_key[p] == before[p]);
                }
                same_word_range(before, after, g.region.start + 4 + j * g.stride + g.key_width);
                assert(after.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + j * g.stride + g.key_width)
                    =~= before.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + j * g.stride + g.key_width));
                ends_monotone(old_ends, k, 0, j);
                ends_monotone(old_ends, k, j + 1, k);
                assert forall|p: int| g.old_payload + old_ends[j] <= p < g.old_payload + old_ends[j + 1]
                    implies #[trigger] after[p] == before[p] by {
                    assert(after[p] == after_word[p] && after_word[p] == after_key[p] && after_key[p] == before[p]);
                }
                assert(after.subrange(g.old_payload + new_ends[j], g.old_payload + new_ends[j + 1])
                    =~= before.subrange(g.old_payload + old_ends[j], g.old_payload + old_ends[j + 1]));
            } else {
                same_word_range(after_word, after, dst_dir + g.key_width);
                assert(after.subrange(dst_dir, dst_dir + g.key_width)
                    =~= after_key.subrange(dst_dir, dst_dir + g.key_width));
                assert(after_key.subrange(dst_dir, dst_dir + g.key_width)
                    =~= before.subrange(src_dir, src_dir + g.key_width));
                assert(after_word.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay)
                    =~= before.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay));
                assert(after.subrange(g.old_payload + old_write_pay, g.old_payload + new_end)
                    =~= original.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay));
            }
        }
    }
    assert(unread_and_outer_frame(original, after, g, k + 1, r + 1, next_pay, true)) by {
        reveal(unread_and_outer_frame);
        assert forall|p: int| 0 <= p < after.len() && (p < g.region.start + 4 || p >= g.region.end)
            implies #[trigger] after[p] == original[p] by {
            assert(after[p] == after_word[p] && after_word[p] == after_key[p] && after_key[p] == before[p]);
        }
        assert forall|p: int| g.region.start + 4 + (k + 1) * g.stride <= p < g.old_payload
            implies #[trigger] after[p] == original[p] by {
            assert(after[p] == after_word[p] && after_word[p] == after_key[p] && after_key[p] == before[p]);
        }
        assert forall|p: int| g.old_payload + next_pay <= p < g.region.end
            implies #[trigger] after[p] == original[p] by {
            assert(after[p] == after_word[p] && after_word[p] == after_key[p] && after_key[p] == before[p]);
        }
        assert(after.subrange(src_dir, src_dir + g.key_width)
            =~= original.subrange(src_dir, src_dir + g.key_width));
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
proof fn step_indexed_list_proof(
    original: Seq<u8>,
    before: Seq<u8>,
    after_word: Seq<u8>,
    after: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    k: int,
    r: int,
    old_read_pay: int,
    old_write_pay: int,
    next_pay: int,
    new_end: int,
    dst_dir: int,
    old_indices: Seq<int>,
    old_ends: Seq<int>,
)
    requires
        geometry_valid(original, layout, g),
        g.fixed_value.is_none(),
        !g.is_map,
        0 <= k < r < g.count,
        0 <= old_write_pay <= old_read_pay <= next_pay <= g.payload_len,
        new_end == old_write_pay + (next_pay - old_read_pay),
        dst_dir == g.region.start + 4 + 4 * k,
        next_pay == if r + 1 == g.count { g.payload_len as int }
            else { words::le_word(original, g.region.start + 4 + 4 * r) },
        indices_valid(old_indices, k, r),
        ends_valid(old_ends, k, old_write_pay, old_read_pay),
        read_prefix_ends(original, g, r, old_read_pay),
        compacted_prefix(original, before, layout, g, k, old_indices, old_ends),
        unread_and_outer_frame(original, before, g, k, r, old_read_pay, true)
            || unread_and_outer_frame(original, before, g, k, r, old_read_pay, false),
        after_word.len() == original.len(),
        after.len() == original.len(),
        words::encode_frame(before, after_word, dst_dir),
        words::le_word(after_word, dst_dir) == new_end,
        forall|p: int| 0 <= p < original.len() ==> #[trigger] after[p] ==
            if old_write_pay < old_read_pay && next_pay > old_read_pay
                && g.old_payload + old_write_pay <= p < g.old_payload + new_end
            { after_word[g.old_payload + old_read_pay + (p - (g.old_payload + old_write_pay))] }
            else { after_word[p] },
    ensures
        ends_valid(old_ends.push(new_end), k + 1, new_end, next_pay),
        read_prefix_ends(original, g, r + 1, next_pay),
        compacted_prefix(original, after, layout, g, k + 1, old_indices.push(r), old_ends.push(new_end)),
        unread_and_outer_frame(original, after, g, k + 1, r + 1, next_pay, true),
{
    hide(read_prefix_ends);
    hide(unread_and_outer_frame);
    hide(compacted_prefix);
    let new_indices = old_indices.push(r);
    let new_ends = old_ends.push(new_end);
    orig_span_from_prefix(original, layout, g, r, old_read_pay, next_pay);
    assert(g.stride == 4 && dst_dir + 4 == g.region.start + 4 + (k + 1) * 4);
    assert(dst_dir + 4 <= g.old_payload);
    assert(ends_valid(new_ends, k + 1, new_end, next_pay));
    assert(read_prefix_ends(original, g, r + 1, next_pay)) by { reveal(read_prefix_ends); }
    assert(before.len() == original.len()
        && before.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay)
            == original.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay)) by {
        reveal(unread_and_outer_frame);
        assert(before.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay)
            =~= original.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay));
    }
    assert(compacted_prefix(original, after, layout, g, k + 1, new_indices, new_ends)) by {
        reveal(compacted_prefix);
        assert forall|j: int| 0 <= j < k + 1 implies {
            let orig = new_indices[j];
            &&& (j < g.count - 1 ==> #[trigger] words::le_word(after, g.region.start + 4 + 4 * j) == new_ends[j + 1])
            &&& after.subrange(g.old_payload + new_ends[j], g.old_payload + new_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int)
        } by {
            if j < k {
                assert forall|p: int| g.region.start + 4 + 4 * j <= p < g.region.start + 4 + 4 * (j + 1)
                    implies #[trigger] after[p] == before[p] by {
                    assert(after[p] == after_word[p] && after_word[p] == before[p]);
                }
                same_word_range(before, after, g.region.start + 4 + 4 * j);
                ends_monotone(old_ends, k, 0, j);
                ends_monotone(old_ends, k, j + 1, k);
                assert forall|p: int| g.old_payload + old_ends[j] <= p < g.old_payload + old_ends[j + 1]
                    implies #[trigger] after[p] == before[p] by {
                    assert(after[p] == after_word[p] && after_word[p] == before[p]);
                }
                assert(after.subrange(g.old_payload + new_ends[j], g.old_payload + new_ends[j + 1])
                    =~= before.subrange(g.old_payload + old_ends[j], g.old_payload + old_ends[j + 1]));
            } else {
                same_word_range(after_word, after, dst_dir);
                assert(after_word.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay)
                    =~= before.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay));
                assert(after.subrange(g.old_payload + old_write_pay, g.old_payload + new_end)
                    =~= original.subrange(g.old_payload + old_read_pay, g.old_payload + next_pay));
            }
        }
    }
    assert(unread_and_outer_frame(original, after, g, k + 1, r + 1, next_pay, true)) by {
        reveal(unread_and_outer_frame);
        assert forall|p: int| 0 <= p < after.len() && (p < g.region.start + 4 || p >= g.region.end)
            implies #[trigger] after[p] == original[p] by {
            assert(after[p] == after_word[p] && after_word[p] == before[p]);
        }
        assert forall|p: int| g.region.start + 4 + (k + 1) * g.stride <= p < g.old_payload
            implies #[trigger] after[p] == original[p] by {
            assert(after[p] == after_word[p] && after_word[p] == before[p]);
        }
        assert forall|p: int| g.old_payload + next_pay <= p < g.region.end
            implies #[trigger] after[p] == original[p] by {
            assert(after[p] == after_word[p] && after_word[p] == before[p]);
        }
    }
}

#[verifier::spinoff_prover]
proof fn finish_payload_frame(
    original: Seq<u8>,
    after_count: Seq<u8>,
    encoded: Seq<u8>,
    plan: Plan,
    g: RetainGeometry,
    used: u32,
    new_len: u32,
    delta: i64,
    new_used: u32,
)
    requires
        target(plan) == g.region,
        plan.replacement_len == new_len,
        plan.delta == delta,
        plan.old_used == used,
        plan.new_used == new_used,
        plan.required == used,
        12 <= g.region.start,
        g.region.start + 4 <= g.region.start + new_len <= g.region.end <= used <= original.len(),
        delta == new_len as int - (g.region.end - g.region.start),
        new_used == used as int + delta,
        after_count.len() == original.len(),
        encoded.len() == original.len(),
        forall|p: int| 0 <= p < original.len() && (p < g.region.start || p >= g.region.end)
            ==> #[trigger] after_count[p] == original[p],
        forall|p: int| 0 <= p < original.len() ==> #[trigger] encoded[p] ==
            if delta < 0 && g.region.end < used && g.region.start + new_len <= p < new_used {
                after_count[g.region.end + (p - (g.region.start + new_len))]
            } else { after_count[p] },
    ensures
        payload_frame(original, encoded, plan),
{
    assert forall|p: int| 0 <= p < original.len() implies {
        &&& (p < target(plan).start || plan.required <= p) ==> encoded[p] == original[p]
        &&& target(plan).start + plan.replacement_len <= p < plan.new_used ==> encoded[p] == original[p - plan.delta]
    } by {
        if g.region.start + new_len <= p < new_used {
            if delta < 0 {
                assert(g.region.end < used);
                assert(after_count[g.region.end + (p - (g.region.start + new_len))] == original[p - delta]);
            } else {
                assert(delta == 0);
                assert(g.region.start + new_len == g.region.end);
                assert(p >= g.region.end);
                assert(encoded[p] == after_count[p] && after_count[p] == original[p]);
            }
        }
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
proof fn orig_span_from_prefix(
    original: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    r: int,
    read_pay: int,
    next_end: int,
)
    requires
        geometry_valid(original, layout, g),
        g.fixed_value.is_none(),
        0 <= r < g.count,
        0 <= read_pay <= next_end <= g.payload_len,
        read_prefix_ends(original, g, r, read_pay),
        next_end == if !g.is_map && r + 1 == g.count { g.payload_len as int }
            else if !g.is_map { words::le_word(original, g.region.start + 4 + 4 * r) }
            else { words::le_word(original, g.region.start + 4 + r * g.stride + g.key_width) },
    ensures
        orig_item_span(original, layout, g, r) == (Span {
            start: (g.old_payload + read_pay) as u32,
            end: (g.old_payload + next_end) as u32,
        }),
{
    reveal(orig_item_span);
    let local = original.subrange(g.region.start as int, g.region.end as int);
    if g.is_map {
        assert(g.stride == g.key_width + 4 && g.stride == map_layout::entry_stride(layout));
        assert(0 <= r * g.stride && r * g.stride + g.stride <= g.count * g.stride) by(nonlinear_arith)
            requires 0 <= r < g.count, g.stride >= 0;
        if r > 0 {
            assert(0 <= (r - 1) * g.stride && (r - 1) * g.stride + g.stride == r * g.stride) by(nonlinear_arith)
                requires r > 0, g.stride >= 0;
            word_in_subrange(original, g.region.start as int, g.region.end - g.region.start,
                4 + (r - 1) * g.stride + g.key_width);
        }
        word_in_subrange(original, g.region.start as int, g.region.end - g.region.start,
            4 + r * g.stride + g.key_width);
    } else {
        if r > 0 {
            word_in_subrange(original, g.region.start as int, g.region.end - g.region.start,
                4 + 4 * (r - 1));
        }
        if r + 1 < g.count {
            word_in_subrange(original, g.region.start as int, g.region.end - g.region.start,
                4 + 4 * r);
        }
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
proof fn finish_local_subsequence(
    original: Seq<u8>,
    before_shift: Seq<u8>,
    after_pay: Seq<u8>,
    after_count: Seq<u8>,
    encoded: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    write_pay: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
    new_payload: int,
    new_len: int,
)
    requires
        geometry_valid(original, layout, g),
        0 <= kept < g.count,
        0 <= write_pay <= g.payload_len,
        indices_valid(kept_indices, kept, g.count as int),
        g.fixed_value.is_none() ==> ends_valid(kept_ends, kept, write_pay, g.payload_len as int),
        g.fixed_value.is_none() ==> new_payload == compacted_payload_start(g, kept as int),
        new_len == compacted_len(g, kept, write_pay),
        compacted_prefix(original, before_shift, layout, g, kept, kept_indices, kept_ends),
        before_shift.len() == original.len(),
        after_pay.len() == original.len(),
        after_count.len() == original.len(),
        encoded.len() == original.len(),
        forall|p: int| 0 <= p < original.len() ==> #[trigger] after_pay[p] ==
            if g.fixed_value.is_none() && write_pay > 0 && new_payload < g.old_payload
                && new_payload <= p < new_payload + write_pay
            { before_shift[g.old_payload + (p - new_payload)] } else { before_shift[p] },
        words::encode_frame(after_pay, after_count, g.region.start as int),
        forall|p: int| 0 <= p < original.len() && p < g.region.start + new_len ==> #[trigger] encoded[p] == after_count[p],
    ensures
        compacted_local_match(
            original,
            encoded.subrange(g.region.start as int, g.region.start + new_len),
            layout, g, kept, kept_indices, kept_ends,
        ),
{
    reveal(compacted_local_match);
    let after_local = encoded.subrange(g.region.start as int, g.region.start + new_len);
    assert(4 <= new_len <= g.region.end - g.region.start) by {
        if g.fixed_value.is_some() || g.is_map {
            assert(kept * g.stride <= g.count * g.stride) by(nonlinear_arith)
                requires 0 <= kept < g.count, g.stride >= 0;
        }
    }
    if g.fixed_value.is_some() {
        assert forall|j: int| 0 <= j < kept implies {
            let orig = #[trigger] kept_indices[j];
            after_local.subrange(4 + j * g.stride, 4 + (j + 1) * g.stride)
                == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + (orig + 1) * g.stride)
        } by {
            assert(0 <= j * g.stride && j * g.stride + g.stride == (j + 1) * g.stride
                && (j + 1) * g.stride <= kept * g.stride) by(nonlinear_arith)
                requires 0 <= j < kept, g.stride >= 0;
            assert forall|p: int| 0 <= p < g.stride implies
                #[trigger] after_local.subrange(4 + j * g.stride, 4 + (j + 1) * g.stride)[p]
                    == before_shift.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + (j + 1) * g.stride)[p] by {
                let q = g.region.start + 4 + j * g.stride + p;
                assert(encoded[q] == after_count[q]);
                assert(after_count[q] == after_pay[q]);
                assert(after_pay[q] == before_shift[q]);
            }
            assert(after_local.subrange(4 + j * g.stride, 4 + (j + 1) * g.stride)
                =~= before_shift.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + (j + 1) * g.stride));
        }
        assert(compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends));
    } else if g.is_map {
        assert(new_payload < g.old_payload) by(nonlinear_arith)
            requires kept < g.count, g.stride >= 5,
                new_payload == g.region.start + 4 + kept * g.stride,
                g.old_payload == g.region.start + 4 + g.count * g.stride;
        assert forall|j: int| 0 <= j < kept implies
            #[trigger] words::le_word(after_local, 4 + j * g.stride + g.key_width) == kept_ends[j + 1] by {
            assert(0 <= j * g.stride && j * g.stride + g.stride == (j + 1) * g.stride
                && (j + 1) * g.stride <= kept * g.stride) by(nonlinear_arith)
                requires 0 <= j < kept, g.stride >= 0;
            word_in_subrange(encoded, g.region.start as int, new_len, 4 + j * g.stride + g.key_width);
            same_word_range(before_shift, encoded, g.region.start + 4 + j * g.stride + g.key_width);
            assert(words::le_word(before_shift, g.region.start + 4 + j * g.stride + g.key_width) == kept_ends[j + 1]);
        }
        assert forall|j: int| #![trigger kept_indices[j]] 0 <= j < kept implies {
            let orig = kept_indices[j];
            &&& after_local.subrange(4 + j * g.stride, 4 + j * g.stride + g.key_width)
                == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + orig * g.stride + g.key_width)
            &&& after_local.subrange(4 + kept * g.stride + kept_ends[j], 4 + kept * g.stride + kept_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int)
        } by {
            let orig = kept_indices[j];
            let new_p = 4 + kept * g.stride;
            assert(0 <= j * g.stride && j * g.stride + g.stride == (j + 1) * g.stride
                && (j + 1) * g.stride <= kept * g.stride) by(nonlinear_arith)
                requires 0 <= j < kept, g.stride >= 0;
            assert(after_local.subrange(4 + j * g.stride, 4 + j * g.stride + g.key_width)
                =~= before_shift.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + j * g.stride + g.key_width));
            ends_monotone(kept_ends, kept, 0, j);
            ends_monotone(kept_ends, kept, j + 1, kept);
            assert forall|p: int| 0 <= p < kept_ends[j + 1] - kept_ends[j] implies
                #[trigger] after_local.subrange(new_p + kept_ends[j], new_p + kept_ends[j + 1])[p]
                    == before_shift.subrange(g.old_payload + kept_ends[j], g.old_payload + kept_ends[j + 1])[p] by {
                let q = new_payload + kept_ends[j] + p;
                assert(write_pay > 0);
                assert(encoded[q] == after_count[q]);
                assert(after_count[q] == after_pay[q]);
                assert(after_pay[q] == before_shift[g.old_payload + kept_ends[j] + p]);
            }
            assert(after_local.subrange(new_p + kept_ends[j], new_p + kept_ends[j + 1])
                =~= before_shift.subrange(g.old_payload + kept_ends[j], g.old_payload + kept_ends[j + 1]));
            assert(words::le_word(before_shift, g.region.start + 4 + j * g.stride + g.key_width) == kept_ends[j + 1]);
            assert(before_shift.subrange(g.region.start + 4 + j * g.stride, g.region.start + 4 + j * g.stride + g.key_width)
                == original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + orig * g.stride + g.key_width));
            assert(before_shift.subrange(g.old_payload + kept_ends[j], g.old_payload + kept_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int));
        }
        assert(compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends));
    } else {
        let new_p = 4 + (kept - 1) * 4;
        assert(kept > 0 ==> new_payload == g.region.start + new_p && new_payload < g.old_payload);
        assert forall|j: int| 0 <= j < kept - 1 implies
            #[trigger] words::le_word(after_local, 4 + 4 * j) == kept_ends[j + 1] by {
            word_in_subrange(encoded, g.region.start as int, new_len, 4 + 4 * j);
            same_word_range(before_shift, encoded, g.region.start + 4 + 4 * j);
        }
        assert forall|j: int| 0 <= j < kept implies {
            let orig = #[trigger] kept_indices[j];
            after_local.subrange(new_p + kept_ends[j], new_p + kept_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, orig).start as int,
                    orig_item_span(original, layout, g, orig).end as int)
        } by {
            ends_monotone(kept_ends, kept, 0, j);
            ends_monotone(kept_ends, kept, j + 1, kept);
            assert forall|p: int| 0 <= p < kept_ends[j + 1] - kept_ends[j] implies
                #[trigger] after_local.subrange(new_p + kept_ends[j], new_p + kept_ends[j + 1])[p]
                    == before_shift.subrange(g.old_payload + kept_ends[j], g.old_payload + kept_ends[j + 1])[p] by {
                let q = new_payload + kept_ends[j] + p;
                assert(write_pay > 0);
                assert(encoded[q] == after_count[q]);
                assert(after_count[q] == after_pay[q]);
                assert(after_pay[q] == before_shift[g.old_payload + kept_ends[j] + p]);
            }
            assert(after_local.subrange(new_p + kept_ends[j], new_p + kept_ends[j + 1])
                =~= before_shift.subrange(g.old_payload + kept_ends[j], g.old_payload + kept_ends[j + 1]));
            assert(j < g.count - 1 ==> words::le_word(before_shift, g.region.start + 4 + 4 * j) == kept_ends[j + 1]);
            assert(before_shift.subrange(g.old_payload + kept_ends[j], g.old_payload + kept_ends[j + 1])
                == original.subrange(orig_item_span(original, layout, g, kept_indices[j]).start as int,
                    orig_item_span(original, layout, g, kept_indices[j]).end as int));
        }
        assert(compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends));
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
proof fn finish_match_fixed(
    original: Seq<u8>,
    after_local: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
)
    requires
        geometry_valid(original, layout, g),
        g.fixed_value.is_some(),
        0 <= kept <= g.count,
        indices_valid(kept_indices, kept, g.count as int),
        after_local.len() == compacted_len(g, kept, 0),
        words::le_word(after_local, 0) == kept,
        compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends),
    ensures
        forall|j: int| 0 <= j < kept ==> {
            let orig = #[trigger] kept_indices[j];
            let old_local = original.subrange(g.region.start as int, g.region.end as int);
            let old_s = validation::child_span(old_local, layout, orig);
            let new_s = validation::child_span(after_local, layout, j);
            &&& after_local.subrange(new_s.start as int, new_s.end as int)
                == old_local.subrange(old_s.start as int, old_s.end as int)
            &&& (g.is_map ==>
                search::encoded_key(after_local, layout, j)
                    == search::encoded_key(old_local, layout, orig))
        },
{
    reveal(compacted_local_match);
    let old_local = original.subrange(g.region.start as int, g.region.end as int);
    assert(kept * g.stride <= g.count * g.stride) by(nonlinear_arith)
        requires 0 <= kept <= g.count, g.stride >= 0;
    assert forall|j: int| 0 <= j < kept implies {
        let orig = #[trigger] kept_indices[j];
        let old_s = validation::child_span(old_local, layout, orig);
        let new_s = validation::child_span(after_local, layout, j);
        &&& after_local.subrange(new_s.start as int, new_s.end as int)
            == old_local.subrange(old_s.start as int, old_s.end as int)
        &&& (g.is_map ==>
            search::encoded_key(after_local, layout, j)
                == search::encoded_key(old_local, layout, orig))
    } by {
        let orig = kept_indices[j];
        let old_s = validation::child_span(old_local, layout, orig);
        let new_s = validation::child_span(after_local, layout, j);
        let a_start = 4 + j * g.stride;
        let o_start = 4 + orig * g.stride;
        assert(0 <= j * g.stride && (j + 1) * g.stride <= kept * g.stride) by(nonlinear_arith)
            requires 0 <= j < kept, g.stride >= 0;
        assert(0 <= orig * g.stride && (orig + 1) * g.stride <= g.count * g.stride) by(nonlinear_arith)
            requires 0 <= orig < g.count, g.stride >= 0;
        let s_new = after_local.subrange(4 + j * g.stride, 4 + (j + 1) * g.stride);
        let s_old = original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + (orig + 1) * g.stride);
        assert(4 + (j + 1) * g.stride == a_start + g.stride) by(nonlinear_arith)
            requires a_start == 4 + j * g.stride;
        assert(4 + (orig + 1) * g.stride == o_start + g.stride) by(nonlinear_arith)
            requires o_start == 4 + orig * g.stride;
        assert(s_new == s_old);
        if g.is_map {
            assert(g.count > 0 && g.stride == map_layout::entry_stride(layout));
            assert(new_s.start == a_start + g.key_width && new_s.end == a_start + g.stride);
            assert(old_s.start == o_start + g.key_width && old_s.end == o_start + g.stride);
            assert(after_local.subrange(a_start, a_start + g.key_width) =~= s_new.subrange(0, g.key_width as int));
            assert(old_local.subrange(o_start, o_start + g.key_width) =~= s_old.subrange(0, g.key_width as int));
            assert(after_local.subrange(new_s.start as int, new_s.end as int)
                =~= s_new.subrange(g.key_width as int, g.stride as int));
            assert(old_local.subrange(old_s.start as int, old_s.end as int)
                =~= s_old.subrange(g.key_width as int, g.stride as int));
        } else {
            assert(list_layout::element_width(layout) == Some(g.stride));
            assert(new_s.start == a_start && new_s.end == a_start + g.stride);
            assert(old_s.start == o_start && old_s.end == o_start + g.stride);
            assert(after_local.subrange(new_s.start as int, new_s.end as int) =~= s_new);
            assert(old_local.subrange(old_s.start as int, old_s.end as int) =~= s_old);
        }
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
proof fn finish_match_indexed_map_at(
    original: Seq<u8>,
    after_local: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    write_pay: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
    j: int,
)
    requires
        geometry_valid(original, layout, g),
        map_layout::map_shape(original.subrange(g.region.start as int, g.region.end as int), layout),
        g.fixed_value.is_none(),
        g.is_map,
        0 <= j < kept <= g.count,
        0 <= write_pay <= g.payload_len,
        indices_valid(kept_indices, kept, g.count as int),
        ends_valid(kept_ends, kept, write_pay, g.payload_len as int),
        after_local.len() == compacted_len(g, kept, write_pay),
        words::le_word(after_local, 0) == kept,
        compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends),
    ensures
        ({
            let orig = kept_indices[j];
            let old_local = original.subrange(g.region.start as int, g.region.end as int);
            let old_s = validation::child_span(old_local, layout, orig);
            let new_s = validation::child_span(after_local, layout, j);
            &&& after_local.subrange(new_s.start as int, new_s.end as int)
                == old_local.subrange(old_s.start as int, old_s.end as int)
            &&& search::encoded_key(after_local, layout, j)
                == search::encoded_key(old_local, layout, orig)
        }),
{
    reveal(compacted_local_match);
    reveal(orig_item_span);
    let old_local = original.subrange(g.region.start as int, g.region.end as int);
    let orig = kept_indices[j];
    assert(g.count > 0 && g.stride == map_layout::entry_stride(layout));
    assert(kept * g.stride <= g.count * g.stride) by(nonlinear_arith)
        requires 0 <= kept <= g.count, g.stride >= 0;
    let new_p = 4 + kept * g.stride;
    assert(map_layout::payload_start(after_local, layout) == new_p);
    assert(map_layout::payload_start(old_local, layout) == g.old_payload - g.region.start);
    ends_monotone(kept_ends, kept, 0, j);
    ends_monotone(kept_ends, kept, j + 1, kept);
    assert(0 <= orig * g.stride && orig * g.stride + g.stride <= g.count * g.stride) by(nonlinear_arith)
        requires 0 <= orig < g.count, g.stride >= 0;
    assert(0 <= j * g.stride && j * g.stride + g.stride <= kept * g.stride) by(nonlinear_arith)
        requires 0 <= j < kept, g.stride >= 0;
    assert(old_local.subrange(4 + orig * g.stride, 4 + orig * g.stride + g.key_width)
        =~= original.subrange(g.region.start + 4 + orig * g.stride, g.region.start + 4 + orig * g.stride + g.key_width));
    assert(search::encoded_key(after_local, layout, j) == search::encoded_key(old_local, layout, orig));
    let old_s = validation::child_span(old_local, layout, orig);
    let new_s = validation::child_span(after_local, layout, j);
    assert(new_s.start == new_p + kept_ends[j]) by {
        if j > 0 {
            assert(0 <= (j - 1) * g.stride && (j - 1) * g.stride + g.stride == j * g.stride) by(nonlinear_arith)
                requires j > 0, g.stride >= 0;
            assert(words::le_word(after_local, 4 + (j - 1) * g.stride + g.key_width) == kept_ends[j]);
        }
    }
    assert(new_s.end == new_p + kept_ends[j + 1]);
    assert(old_s.start <= old_s.end <= old_local.len()) by {
        if orig > 0 {
            assert(0 <= (orig - 1) * g.stride && (orig - 1) * g.stride + g.stride == orig * g.stride) by(nonlinear_arith)
                requires orig > 0, g.stride >= 0;
            assert(words::le_word(old_local, 4 + (orig - 1) * g.stride + g.key_width)
                <= words::le_word(old_local, 4 + orig * g.stride + g.key_width));
        }
        assert(words::le_word(old_local, 4 + orig * g.stride + g.key_width) <= old_local.len() - (g.old_payload - g.region.start));
    }
    assert(old_local.subrange(old_s.start as int, old_s.end as int)
        =~= original.subrange(orig_item_span(original, layout, g, orig).start as int,
            orig_item_span(original, layout, g, orig).end as int));
}

#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
proof fn finish_match_indexed_map(
    original: Seq<u8>,
    after_local: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    write_pay: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
)
    requires
        geometry_valid(original, layout, g),
        validation::local_valid(original.subrange(g.region.start as int, g.region.end as int), layout, true),
        g.fixed_value.is_none(),
        g.is_map,
        0 <= kept <= g.count,
        0 <= write_pay <= g.payload_len,
        indices_valid(kept_indices, kept, g.count as int),
        ends_valid(kept_ends, kept, write_pay, g.payload_len as int),
        after_local.len() == compacted_len(g, kept, write_pay),
        words::le_word(after_local, 0) == kept,
        compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends),
    ensures
        forall|j: int| 0 <= j < kept ==> {
            let orig = #[trigger] kept_indices[j];
            let old_local = original.subrange(g.region.start as int, g.region.end as int);
            let old_s = validation::child_span(old_local, layout, orig);
            let new_s = validation::child_span(after_local, layout, j);
            &&& after_local.subrange(new_s.start as int, new_s.end as int)
                == old_local.subrange(old_s.start as int, old_s.end as int)
            &&& search::encoded_key(after_local, layout, j)
                == search::encoded_key(old_local, layout, orig)
        },
{
    hide(search::keys_ordered);
    hide(search::keys_canonical);
    let old_local = original.subrange(g.region.start as int, g.region.end as int);
    assert(map_layout::map_shape(old_local, layout));
    assert forall|j: int| 0 <= j < kept implies {
        let orig = #[trigger] kept_indices[j];
        let old_s = validation::child_span(old_local, layout, orig);
        let new_s = validation::child_span(after_local, layout, j);
        &&& after_local.subrange(new_s.start as int, new_s.end as int)
            == old_local.subrange(old_s.start as int, old_s.end as int)
        &&& search::encoded_key(after_local, layout, j)
            == search::encoded_key(old_local, layout, orig)
    } by {
        finish_match_indexed_map_at(original, after_local, layout, g, kept, write_pay, kept_indices, kept_ends, j);
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
proof fn finish_match_indexed_list(
    original: Seq<u8>,
    after_local: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    write_pay: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
)
    requires
        geometry_valid(original, layout, g),
        validation::local_valid(original.subrange(g.region.start as int, g.region.end as int), layout, true),
        g.fixed_value.is_none(),
        !g.is_map,
        0 <= kept <= g.count,
        0 <= write_pay <= g.payload_len,
        indices_valid(kept_indices, kept, g.count as int),
        ends_valid(kept_ends, kept, write_pay, g.payload_len as int),
        after_local.len() == compacted_len(g, kept, write_pay),
        words::le_word(after_local, 0) == kept,
        compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends),
    ensures
        forall|j: int| 0 <= j < kept ==> {
            let orig = #[trigger] kept_indices[j];
            let old_local = original.subrange(g.region.start as int, g.region.end as int);
            let old_s = validation::child_span(old_local, layout, orig);
            let new_s = validation::child_span(after_local, layout, j);
            after_local.subrange(new_s.start as int, new_s.end as int)
                == old_local.subrange(old_s.start as int, old_s.end as int)
        },
{
    hide(search::keys_ordered);
    hide(search::keys_canonical);
    reveal(compacted_local_match);
    reveal(orig_item_span);
    let old_local = original.subrange(g.region.start as int, g.region.end as int);
    let new_p = 4 + (kept - 1) * 4;
    assert forall|j: int| 0 <= j < kept implies {
        let orig = #[trigger] kept_indices[j];
        let old_s = validation::child_span(old_local, layout, orig);
        let new_s = validation::child_span(after_local, layout, j);
        after_local.subrange(new_s.start as int, new_s.end as int)
            == old_local.subrange(old_s.start as int, old_s.end as int)
    } by {
        let orig = kept_indices[j];
        let old_s = validation::child_span(old_local, layout, orig);
        let new_s = validation::child_span(after_local, layout, j);
        ends_monotone(kept_ends, kept, 0, j);
        ends_monotone(kept_ends, kept, j + 1, kept);
        assert(new_s.start == new_p + kept_ends[j]) by {
            if j > 0 { assert(words::le_word(after_local, 4 + 4 * (j - 1)) == kept_ends[j]); }
        }
        assert(new_s.end == new_p + kept_ends[j + 1]) by {
            if j + 1 == kept { assert(new_s.end == after_local.len()); }
            else { assert(words::le_word(after_local, 4 + 4 * j) == kept_ends[j + 1]); }
        }
        assert(old_s.start <= old_s.end <= old_local.len());
        assert(old_local.subrange(old_s.start as int, old_s.end as int)
            =~= original.subrange(orig_item_span(original, layout, g, orig).start as int,
                orig_item_span(original, layout, g, orig).end as int));
    }
}

#[verifier::spinoff_prover]
proof fn finish_local_elements_match(
    original: Seq<u8>,
    after_local: Seq<u8>,
    layout: Layout,
    g: RetainGeometry,
    kept: int,
    write_pay: int,
    kept_indices: Seq<int>,
    kept_ends: Seq<int>,
)
    requires
        geometry_valid(original, layout, g),
        validation::local_valid(original.subrange(g.region.start as int, g.region.end as int), layout, true),
        0 <= kept <= g.count,
        0 <= write_pay <= g.payload_len,
        indices_valid(kept_indices, kept, g.count as int),
        g.fixed_value.is_none() ==> ends_valid(kept_ends, kept, write_pay, g.payload_len as int),
        after_local.len() == compacted_len(g, kept, write_pay),
        words::le_word(after_local, 0) == kept,
        compacted_local_match(original, after_local, layout, g, kept, kept_indices, kept_ends),
    ensures
        forall|j: int| 0 <= j < kept ==> {
            let orig = #[trigger] kept_indices[j];
            let old_local = original.subrange(g.region.start as int, g.region.end as int);
            let old_s = validation::child_span(old_local, layout, orig);
            let new_s = validation::child_span(after_local, layout, j);
            &&& after_local.subrange(new_s.start as int, new_s.end as int)
                == old_local.subrange(old_s.start as int, old_s.end as int)
            &&& (g.is_map ==>
                search::encoded_key(after_local, layout, j)
                    == search::encoded_key(old_local, layout, orig))
        },
{
    if g.fixed_value.is_some() {
        finish_match_fixed(original, after_local, layout, g, kept, kept_indices, kept_ends);
    } else if g.is_map {
        finish_match_indexed_map(original, after_local, layout, g, kept, write_pay, kept_indices, kept_ends);
    } else {
        finish_match_indexed_list(original, after_local, layout, g, kept, write_pay, kept_indices, kept_ends);
    }
}

#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
proof fn noop_session_finished(s: RetainSession)
    requires s.valid(), s.phase == 0, s.read == s.geom.count, s.kept == s.geom.count, !s.mutated,
    ensures session_finished(s, s.original@, 0),
{
    hide(compacted_prefix);
    hide(unread_and_outer_frame);
    let g = s.geom;
    assert(g.fixed_value.is_none() ==> s.write_pay == g.payload_len) by {
        if g.fixed_value.is_none() && g.count > 0 {
            if g.is_map {
                assert(0 <= (g.count - 1) * g.stride && (g.count - 1) * g.stride + g.stride == g.count * g.stride) by(nonlinear_arith)
                    requires g.count > 0, g.stride >= 0;
                word_in_subrange(s.original@, g.region.start as int, g.region.end - g.region.start,
                    4 + (g.count - 1) * g.stride + g.key_width);
            }
        }
    }
    assert(compacted_len(g, g.count as int, s.write_pay as int) == g.region.end - g.region.start);
    let old_local = s.original@.subrange(g.region.start as int, g.region.end as int);
    assert(s.original@.subrange(g.region.start as int, g.region.start + (g.region.end - g.region.start)) =~= old_local);
    assert forall|j: int| 0 <= j < g.count implies {
        let orig = #[trigger] s.kept_indices@[j];
        let old_s = validation::child_span(old_local, s.trail.selected, orig);
        let new_s = validation::child_span(old_local, s.trail.selected, j);
        &&& old_local.subrange(new_s.start as int, new_s.end as int)
            == old_local.subrange(old_s.start as int, old_s.end as int)
        &&& (matches!(s.trail.selected.head(), LayoutHead::Map { .. }) ==>
            search::encoded_key(old_local, s.trail.selected, j)
                == search::encoded_key(old_local, s.trail.selected, orig))
    } by {
        assert(s.kept_indices@[j] == j);
    }
    assert(s.original@.subrange(0, 8) =~= s.original@.subrange(0, 8));
    assert(s.original@.subrange(s.used as int, s.original@.len() as int)
        =~= s.original@.subrange(s.used as int, s.original@.len() as int));
}

// =========================================================================
// Root Theorems & Concrete Premise Witnesses (for verification/root-theorems.tsv)
// =========================================================================

/// Fixed-list retain preserves whole-root schema validity, physical framing, and retained element order.
#[verifier::spinoff_prover]
proof fn retain_fixed_list_preserves(
    before: Seq<u8>,
    after: Seq<u8>,
    root: Layout,
    selected: Layout,
    path: InlinePath,
    old_used: u32,
    new_used: u32,
    region: Span,
    kept: u32,
    kept_indices: Seq<int>,
)
    requires
        matches!(selected.head(), LayoutHead::List { .. }),
        list_layout::element_width(selected).is_some(),
        retain_finished(before, after, root, selected, path, old_used, new_used, region, kept, kept_indices),
        validation::schema_valid(before.subrange(12, old_used as int), root, MAX_DEPTH as nat, true),
    ensures
        validation::schema_valid(after.subrange(12, new_used as int), root, MAX_DEPTH as nat, true),
        after.subrange(0, 8) == before.subrange(0, 8),
        after.subrange(old_used as int, before.len() as int) == before.subrange(old_used as int, before.len() as int),
        forall|p: int| new_used <= p < old_used ==> #[trigger] after[p] == 0u8,
{
}

/// Indexed-list retain preserves whole-root schema validity, physical framing, and retained element order.
#[verifier::spinoff_prover]
proof fn retain_indexed_list_preserves(
    before: Seq<u8>,
    after: Seq<u8>,
    root: Layout,
    selected: Layout,
    path: InlinePath,
    old_used: u32,
    new_used: u32,
    region: Span,
    kept: u32,
    kept_indices: Seq<int>,
)
    requires
        matches!(selected.head(), LayoutHead::List { .. }),
        list_layout::element_width(selected).is_none(),
        retain_finished(before, after, root, selected, path, old_used, new_used, region, kept, kept_indices),
        validation::schema_valid(before.subrange(12, old_used as int), root, MAX_DEPTH as nat, true),
    ensures
        validation::schema_valid(after.subrange(12, new_used as int), root, MAX_DEPTH as nat, true),
        after.subrange(0, 8) == before.subrange(0, 8),
        after.subrange(old_used as int, before.len() as int) == before.subrange(old_used as int, before.len() as int),
        forall|p: int| new_used <= p < old_used ==> #[trigger] after[p] == 0u8,
{
}

/// Fixed-map retain preserves whole-root schema validity, strict key order, and physical framing.
#[verifier::spinoff_prover]
proof fn retain_fixed_map_preserves(
    before: Seq<u8>,
    after: Seq<u8>,
    root: Layout,
    selected: Layout,
    path: InlinePath,
    old_used: u32,
    new_used: u32,
    region: Span,
    kept: u32,
    kept_indices: Seq<int>,
)
    requires
        matches!(selected.head(), LayoutHead::Map { .. }),
        map_layout::value_width(selected).is_some(),
        retain_finished(before, after, root, selected, path, old_used, new_used, region, kept, kept_indices),
        validation::schema_valid(before.subrange(12, old_used as int), root, MAX_DEPTH as nat, true),
    ensures
        validation::schema_valid(after.subrange(12, new_used as int), root, MAX_DEPTH as nat, true),
        after.subrange(0, 8) == before.subrange(0, 8),
        after.subrange(old_used as int, before.len() as int) == before.subrange(old_used as int, before.len() as int),
        forall|p: int| new_used <= p < old_used ==> #[trigger] after[p] == 0u8,
{
}

/// Indexed-map retain preserves whole-root schema validity, strict key order, and physical framing.
#[verifier::spinoff_prover]
proof fn retain_indexed_map_preserves(
    before: Seq<u8>,
    after: Seq<u8>,
    root: Layout,
    selected: Layout,
    path: InlinePath,
    old_used: u32,
    new_used: u32,
    region: Span,
    kept: u32,
    kept_indices: Seq<int>,
)
    requires
        matches!(selected.head(), LayoutHead::Map { .. }),
        map_layout::value_width(selected).is_none(),
        retain_finished(before, after, root, selected, path, old_used, new_used, region, kept, kept_indices),
        validation::schema_valid(before.subrange(12, old_used as int), root, MAX_DEPTH as nat, true),
    ensures
        validation::schema_valid(after.subrange(12, new_used as int), root, MAX_DEPTH as nat, true),
        after.subrange(0, 8) == before.subrange(0, 8),
        after.subrange(old_used as int, before.len() as int) == before.subrange(old_used as int, before.len() as int),
        forall|p: int| new_used <= p < old_used ==> #[trigger] after[p] == 0u8,
{
}

/// Keeping every element writes zero bytes and leaves storage and validity untouched.
#[verifier::spinoff_prover]
proof fn retain_noop_preserves(
    before: Seq<u8>,
    after: Seq<u8>,
    root: Layout,
    selected: Layout,
    path: InlinePath,
    used: u32,
    region: Span,
    count: u32,
    kept_indices: Seq<int>,
)
    requires
        after == before,
        retain_finished(before, after, root, selected, path, used, used, region, count, kept_indices),
        validation::schema_valid(before.subrange(12, used as int), root, MAX_DEPTH as nat, true),
    ensures
        after == before,
        validation::schema_valid(after.subrange(12, used as int), root, MAX_DEPTH as nat, true),
{
}

/// Strict `kept < read` non-overlap precondition for indexed-list and indexed-map directory writes.
#[verifier::spinoff_prover]
proof fn retain_step_non_overlap(
    region_start: int,
    count: int,
    stride: int,
    is_map: bool,
    kept: int,
    read: int,
)
    requires
        12 <= region_start,
        0 <= kept < read < count,
        if is_map { stride >= 5 } else { stride == 4 },
    ensures
        region_start + 4 + kept * stride + stride <= region_start + 4 + read * stride,
        region_start + 4 + kept * stride + stride <= region_start + 4 + (if is_map { count } else { count - 1 }) * stride,
        !is_map ==> kept <= count - 2,
{
    assert(kept * stride + stride <= read * stride) by(nonlinear_arith)
        requires kept < read, stride > 0;
    assert(kept * stride + stride <= (if is_map { count } else { count - 1 }) * stride) by(nonlinear_arith)
        requires kept < read, read < count, stride > 0;
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
proof fn retain_fixed_witness()
{
    broadcast use vstd::array::group_array_axioms;
    reveal(crate::layout_head::head_spec);
    reveal_with_fuel(crate::layout::descriptor_valid, 4);
    reveal_with_fuel(validation::schema_valid, 4);
    reveal_with_fuel(validation::children_valid, 5);
    let path = witnesses::path();
    // Fixed List<u8>: [10, 20] -> retain [20]
    let list_layout = witnesses::FIXED_LIST;
    let before_list = seq![1u8, 2, 3, 4, 5, 6, 7, 8, 18, 0, 0, 0, 2, 0, 0, 0, 10, 20];
    let after_list = seq![1u8, 2, 3, 4, 5, 6, 7, 8, 17, 0, 0, 0, 1, 0, 0, 0, 20, 0];
    let list_reg = Span { start: 12, end: 18 };
    let list_kept = seq![1int];
    assert(after_list.subrange(0, 8) =~= before_list.subrange(0, 8));
    assert(after_list.subrange(18, 18) =~= before_list.subrange(18, 18));
    assert(after_list.subrange(12, 17).subrange(4, 5) =~= before_list.subrange(12, 18).subrange(5, 6));
    retain_fixed_list_preserves(before_list, after_list, list_layout, list_layout, path, 18, 17, list_reg, 1, list_kept);
    // Noop retain witness on [10, 20]
    let noop_kept = seq![0int, 1int];
    assert(before_list.subrange(12, 18).subrange(4, 5) =~= before_list.subrange(12, 18).subrange(4, 5));
    retain_noop_preserves(before_list, before_list, list_layout, list_layout, path, 18, list_reg, 2, noop_kept);
    // Fixed Map<u8, u8>: [(1, 10), (2, 20)] -> retain [(2, 20)]
    let map_layout = witnesses::FIXED_MAP;
    let before_map = seq![1u8, 2, 3, 4, 5, 6, 7, 8, 20, 0, 0, 0, 2, 0, 0, 0, 1, 10, 2, 20];
    let after_map = seq![1u8, 2, 3, 4, 5, 6, 7, 8, 18, 0, 0, 0, 1, 0, 0, 0, 2, 20, 0, 0];
    let map_reg = Span { start: 12, end: 20 };
    let map_kept = seq![1int];
    assert(after_map.subrange(0, 8) =~= before_map.subrange(0, 8));
    assert(after_map.subrange(20, 20) =~= before_map.subrange(20, 20));
    assert(search::lex_less(
        search::encoded_key(before_map.subrange(12, 20), map_layout, 0),
        search::encoded_key(before_map.subrange(12, 20), map_layout, 1),
    )) by {
        assert(search::same_prefix(
            search::encoded_key(before_map.subrange(12, 20), map_layout, 0),
            search::encoded_key(before_map.subrange(12, 20), map_layout, 1), 0));
    }
    assert(after_map.subrange(12, 18).subrange(4, 5) =~= before_map.subrange(12, 20).subrange(6, 7));
    assert(after_map.subrange(12, 18).subrange(5, 6) =~= before_map.subrange(12, 20).subrange(7, 8));
    retain_fixed_map_preserves(before_map, after_map, map_layout, map_layout, path, 20, 18, map_reg, 1, map_kept);
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(180)]
proof fn retain_indexed_witness()
{
    broadcast use vstd::array::group_array_axioms;
    reveal(crate::layout_head::head_spec);
    reveal_with_fuel(crate::layout::descriptor_valid, 4);
    reveal_with_fuel(validation::schema_valid, 4);
    reveal_with_fuel(validation::children_valid, 5);
    reveal_with_fuel(crate::utf8::utf8_valid, 4);
    let path = witnesses::path();
    retain_step_non_overlap(12, 2, 4, false, 0, 1);
    retain_step_non_overlap(12, 2, 5, true, 0, 1);
    // Indexed List<Str>: ["a", "b"] -> retain ["b"]
    let list_layout = witnesses::INDEXED_LIST;
    let before_list = seq![1u8, 2, 3, 4, 5, 6, 7, 8, 22, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, b'a', b'b'];
    let after_list = seq![1u8, 2, 3, 4, 5, 6, 7, 8, 17, 0, 0, 0, 1, 0, 0, 0, b'b', 0, 0, 0, 0, 0];
    let list_reg = Span { start: 12, end: 22 };
    let list_kept = seq![1int];
    assert(after_list.subrange(0, 8) =~= before_list.subrange(0, 8));
    assert(after_list.subrange(22, 22) =~= before_list.subrange(22, 22));
    assert(after_list.subrange(12, 17).subrange(4, 5) =~= before_list.subrange(12, 22).subrange(9, 10));
    retain_indexed_list_preserves(before_list, after_list, list_layout, list_layout, path, 22, 17, list_reg, 1, list_kept);
    // Indexed Map<u8, Str>: [(1, "a"), (2, "b")] -> retain [(2, "b")]
    let map_layout = witnesses::INDEXED_MAP;
    let before_map = seq![
        1u8, 2, 3, 4, 5, 6, 7, 8, 28, 0, 0, 0,
        2, 0, 0, 0,
        1, 1, 0, 0, 0,
        2, 2, 0, 0, 0,
        b'a', b'b',
    ];
    let after_map = seq![
        1u8, 2, 3, 4, 5, 6, 7, 8, 22, 0, 0, 0,
        1, 0, 0, 0,
        2, 1, 0, 0, 0,
        b'b',
        0, 0, 0, 0, 0, 0,
    ];
    let map_reg = Span { start: 12, end: 28 };
    let map_kept = seq![1int];
    assert(after_map.subrange(0, 8) =~= before_map.subrange(0, 8));
    assert(after_map.subrange(28, 28) =~= before_map.subrange(28, 28));
    assert(search::lex_less(
        search::encoded_key(before_map.subrange(12, 28), map_layout, 0),
        search::encoded_key(before_map.subrange(12, 28), map_layout, 1),
    )) by {
        assert(search::same_prefix(
            search::encoded_key(before_map.subrange(12, 28), map_layout, 0),
            search::encoded_key(before_map.subrange(12, 28), map_layout, 1), 0));
    }
    assert(after_map.subrange(12, 22).subrange(4, 5) =~= before_map.subrange(12, 28).subrange(9, 10));
    assert(after_map.subrange(12, 22).subrange(9, 10) =~= before_map.subrange(12, 28).subrange(15, 16));
    retain_indexed_map_preserves(before_map, after_map, map_layout, map_layout, path, 28, 22, map_reg, 1, map_kept);
}

}
