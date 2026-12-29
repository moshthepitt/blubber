//! Verified low-level byte copy primitive.
//!
//! Allocation-free, `no_unwind`, and formally verified by Verus with exact
//! byte-for-byte output specifications.

use vstd::prelude::*;

verus! {

/// Copies an exact byte slice without callbacks or allocation.
///
/// # Panics
/// The destination length must equal the source length; rejection precedes writes.
#[inline]
pub fn encode_bytes(source: &[u8], destination: &mut [u8])
    requires
        old(destination).len() == source.len(),
    ensures
        final(destination)@ == source@,
    no_unwind
{
    assert!(destination.len() == source.len());
    let mut i = 0;
    while i < source.len()
        invariant
            i <= source.len(),
            destination.len() == source.len(),
            forall|j: int| 0 <= j < i ==> destination@[j] == source@[j],
        decreases source.len() - i,
    {
        destination[i] = source[i];
        i += 1;
    }
    assert(destination@ =~= source@);
}

} // verus!
