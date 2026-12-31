//! Generates TypeScript and Codama modules from `blubber-schema.json`
//! (emitted by `blubber::export_schema_json` or `blubber::export_schema_json_with_types`)
//! for [Blubber](https://github.com/moshthepitt/blubber) accounts and standalone types.

#![forbid(unsafe_code)]

pub mod emit_codama;
pub mod emit_ts;
pub mod ir;

pub use emit_codama::emit_codama_adapter;
pub use emit_ts::{emit_typescript, TsEmitOptions};
pub use ir::*;
