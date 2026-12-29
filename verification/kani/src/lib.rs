//! Bounded Kani model checks of production v0.7 arithmetic, Envelope v2, codecs,
//! monomorphized derive macros, splice kernel, disjoint indexing, and unified `List`/`Map`/`Set`.

#![forbid(unsafe_code)]

#[cfg(not(kani))]
use {blubber as _, blubber_core as _, solana_program_error as _};

#[cfg(kani)]
mod arithmetic;

#[cfg(kani)]
mod error_codes;

#[cfg(kani)]
mod envelope;

#[cfg(kani)]
mod codecs;

#[cfg(kani)]
mod derive;

#[cfg(kani)]
mod splice;
