//! Standalone `blubber-schema.json` -> TypeScript / Codama code generator
//! for [Blubber](https://github.com/moshthepitt/blubber) accounts.
//!
//! Consumes compiler-resolved JSON IR emitted by `blubber::meta::export_schema_json`
//! (zero AST scraping; type aliases, `use` imports, `cfg` flags, and discriminators
//! are resolved directly by `rustc`).

#![forbid(unsafe_code)]

pub mod emit_codama;
pub mod emit_ts;
pub mod ir;

pub use emit_codama::emit_codama_adapter;
pub use emit_ts::{emit_typescript, TsEmitOptions};
pub use ir::{
    format_hex, load_schema_json, load_schema_path, AccountDef, CodegenError, FieldDef,
    LayoutMetrics, NamedType, NamedTypeKind, Result, SchemaDocument, SchemaType, TypeEnv,
    VariantDef, VariantPayload, SCHEMA_IR_VERSION,
};
