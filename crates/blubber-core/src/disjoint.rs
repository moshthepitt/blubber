//! Verified pairwise-disjoint index validation primitives.

use crate::error::{Error, ErrorKind, Result};
use vstd::prelude::*;

verus! {

/// Every requested index lies strictly below `len`.
pub open spec fn indices_in_bounds(indices: Seq<u32>, len: u32) -> bool {
    forall|i: int| 0 <= i < indices.len() ==> #[trigger] indices[i] < len
}

/// Every ordered pair of positions holds distinct indices.
pub open spec fn indices_distinct(indices: Seq<u32>) -> bool {
    forall|i: int, j: int| 0 <= i < j < indices.len() ==> indices[i] != indices[j]
}

/// Position `i` is both in bounds and distinct from every later position.
pub open spec fn index_clean_at(indices: Seq<u32>, len: u32, i: int) -> bool {
    indices[i] < len && forall|j: int| i < j < indices.len() ==> indices[i] != indices[j]
}

/// Exact error precedence matching `session::list::check_disjoint_indices`:
/// scans `i = 0..N`; at the first offending position `i`, an out-of-bounds
/// index reports `IndexOutOfBounds`, otherwise a later duplicate reports
/// `DuplicateIndex`.
pub open spec fn disjoint_error_exact(result: Result<()>, indices: Seq<u32>, len: u32) -> bool {
    match result {
        Ok(()) => indices_in_bounds(indices, len) && indices_distinct(indices),
        Err(err) => exists|i: int|
            0 <= i < indices.len()
            && (forall|k: int| 0 <= k < i ==> #[trigger] index_clean_at(indices, len, k))
            && if indices[i] >= len {
                err == (Error::Fault { kind: ErrorKind::IndexOutOfBounds, offset: Error::NO_OFFSET })
            } else {
                (exists|j: int| i < j < indices.len() && indices[i] == indices[j])
                    && err == (Error::Fault { kind: ErrorKind::DuplicateIndex, offset: Error::NO_OFFSET })
            },
    }
}

/// Checks that all `N` indices are in bounds (`< len`) and pairwise distinct.
///
/// Scans positions `0..N` in order (matching `blubber`'s `get_disjoint_mut`
/// error precedence): for each `i`, rejects `indices[i] >= len` with
/// [`ErrorKind::IndexOutOfBounds`], then checks `indices[i] != indices[j]`
/// for all `j > i`, rejecting collisions with [`ErrorKind::DuplicateIndex`].
/// Both faults carry [`Error::NO_OFFSET`].
#[inline(always)]
pub fn check_disjoint_indices<const N: usize>(indices: &[u32; N], len: u32) -> (result: Result<()>)
    ensures
        result.is_ok() == (indices_in_bounds(indices@, len) && indices_distinct(indices@)),
        disjoint_error_exact(result, indices@, len),
        result.is_err() ==> (
            (result.unwrap_err() == (Error::Fault { kind: ErrorKind::IndexOutOfBounds, offset: Error::NO_OFFSET })
                && !indices_in_bounds(indices@, len))
            || (result.unwrap_err() == (Error::Fault { kind: ErrorKind::DuplicateIndex, offset: Error::NO_OFFSET })
                && !indices_distinct(indices@))
        ),
    no_unwind
{
    let mut i: usize = 0;
    while i < N
        invariant
            i <= N,
            forall|k: int| 0 <= k < i ==> #[trigger] index_clean_at(indices@, len, k),
        decreases N - i,
    {
        if indices[i] >= len {
            return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
        }
        let mut j: usize = i + 1;
        while j < N
            invariant
                i < N,
                i < j <= N,
                indices@[i as int] < len,
                forall|k: int| 0 <= k < i ==> #[trigger] index_clean_at(indices@, len, k),
                forall|m: int| i < m < j ==> indices@[i as int] != indices@[m],
            decreases N - j,
        {
            if indices[i] == indices[j] {
                return Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET));
            }
            j += 1;
        }
        i += 1;
    }
    proof {
        assert forall|k: int| 0 <= k < N implies #[trigger] indices@[k] < len by {
            assert(index_clean_at(indices@, len, k));
        }
        assert forall|a: int, b: int| 0 <= a < b < N implies indices@[a] != indices@[b] by {
            assert(index_clean_at(indices@, len, a));
        }
    }
    Ok(())
}

}
