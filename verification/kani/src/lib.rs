//! Bounded checks of production v0.5 codecs, splice kernel, and account sessions.

#![forbid(unsafe_code)]

#[cfg(kani)]
mod arithmetic;

#[cfg(kani)]
mod leaf;

#[cfg(kani)]
mod derive_encode;

#[cfg(kani)]
mod error_codes;

#[cfg(kani)]
mod map_key;

#[cfg(kani)]
mod fixed_struct;

#[cfg(kani)]
mod tagged;

#[cfg(kani)]
mod v05_splice;
