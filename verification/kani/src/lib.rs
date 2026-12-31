//! Pruned high-ROI bounded Kani model checks (`37` harnesses, `0` Verus duplication):
//! composite codecs (`11`), error-code mapping (`3`), derive macros (`17`), and collections (`6`).

#![forbid(unsafe_code)]

#[cfg(not(kani))]
use {blubber as _, blubber_core as _, solana_program_error as _};

#[cfg(kani)]
mod error_codes;

#[cfg(kani)]
mod codecs;

#[cfg(kani)]
mod derive;

#[cfg(kani)]
mod splice;
