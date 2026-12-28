//! Standalone schema JSON (`blubber-schema.json`) -> TypeScript / Codama code generator
//! for [Blubber](https://github.com/moshthepitt/blubber) accounts.
//!
//! Consumes pre-resolved schema JSON emitted by `blubber::export_schema_json`
//! without duplicating layout, offset, width, or SHA-256 discriminator calculations.

#![forbid(unsafe_code)]

pub mod emit_codama;
pub mod emit_ts;
pub mod ir;

pub use emit_codama::emit_codama_adapter;
pub use emit_ts::{emit_typescript, TsEmitOptions};
pub use ir::*;
