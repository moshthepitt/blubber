//! Standalone Rust-to-TypeScript / `blubber-schema.json` / Codama code generator
//! for [Blubber](https://github.com/moshthepitt/blubber) accounts.

#![forbid(unsafe_code)]

pub mod emit_codama;
pub mod emit_ts;
pub mod ir;
pub mod parser;
pub mod verify;

pub use emit_codama::emit_codama_adapter;
pub use emit_ts::{emit_typescript, TsEmitOptions};
pub use ir::{
    format_hex, AccountDef, CodegenError, FieldDef, LayoutMetrics, NamedType, NamedTypeKind,
    Result, SchemaDocument, SchemaType, TypeEnv, VariantDef, VariantPayload, SCHEMA_IR_VERSION,
};
pub use parser::{parse_paths, parse_sources};
pub use verify::assert_ts_contract;
