//! bounded-exhaustive native replacement for variable-record Kani edits.

use crate::shared_exhaustive_record as exhaustive;

#[test]
fn all_327_record_geometries_and_controls() {
    exhaustive::run_all();
}
