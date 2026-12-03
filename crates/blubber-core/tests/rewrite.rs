//! Independent whole-container rewrite oracle and failure controls.
#![forbid(unsafe_code)]
#[path = "support/rewrite.rs"]
mod cases;

#[path = "support/uniform_fill.rs"]
mod uniform_fill;

#[path = "support/contiguous_write.rs"]
mod contiguous_write;
