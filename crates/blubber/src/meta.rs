//! Compile-time structural metadata (`const META`) for compiler-resolved schema export.
//!
//! Emitted alongside `const LAYOUT` by `#[blubber::account]`, `#[blubber::record]`,
//! `#[blubber::schema]`, and `#[derive(blubber::Fixed)]`.
//! Completely stripped from on-chain Solana SBF binaries via `#[cfg(not(target_os = "solana"))]`.

use crate::identity::WireDescriptor;
use blubber_core::KeyDomain;

/// Current canonical `blubber-schema.json` format version.
pub const SCHEMA_IR_VERSION: u32 = 1;

/// Top-level account metadata exported to off-chain codegen (`blubber::meta::export_schema_json`).
#[derive(Clone, Copy, Debug)]
pub struct AccountMeta {
    /// Rust struct name (for example `"Vault"`).
    pub name: &'static str,
    /// Stable application namespace (for example `"account:Vault"`).
    pub namespace: &'static str,
    /// Application semantic epoch included in discriminator derivation.
    pub semantic_epoch: u32,
    /// Explicit discriminator override, if declared via `discriminator = [...]`.
    pub discriminator_override: Option<[u8; 8]>,
    /// Eight-byte Format 1 account discriminator.
    pub discriminator: [u8; 8],
    /// Minimum valid account length in bytes, including the 12-byte envelope.
    pub min_account_len: u32,
    /// Byte length of the 12-byte envelope plus the packed fixed prefix.
    pub fixed_prefix_len: u32,
    /// Maximum nesting depth of this account schema.
    pub depth: u8,
    /// Canonical Format 1 wire descriptor bytes.
    pub wire_descriptor_bytes: &'static [u8],
    /// Rust doc-comment lines on the account struct.
    pub docs: &'static [&'static str],
    /// Full field/type metadata tree for codegen.
    pub schema: &'static SchemaMeta,
}

/// Named field inside a struct schema or struct enum variant.
#[derive(Clone, Copy, Debug)]
pub struct FieldMeta {
    /// Field identifier as declared in Rust.
    pub name: &'static str,
    /// Packed wire byte offset for fixed-prefix fields, or `None` for variable fields.
    pub fixed_offset: Option<u32>,
    /// Rust doc-comment lines on this field.
    pub docs: &'static [&'static str],
    /// Field type metadata.
    pub schema: &'static SchemaMeta,
}

/// Payload shape of an enum variant.
#[derive(Clone, Copy, Debug)]
pub enum VariantPayloadMeta {
    /// Unit variant (`Empty = 0`).
    Unit,
    /// Single-element tuple variant (`Text(Str) = 1`).
    Tuple(&'static SchemaMeta),
    /// Named-field struct variant (`Transfer { amount: u64, memo: Str } = 2`).
    Struct(&'static [FieldMeta]),
}

/// Named variant inside an enum schema.
#[derive(Clone, Copy, Debug)]
pub struct VariantMeta {
    /// Variant identifier as declared in Rust.
    pub name: &'static str,
    /// Wire discriminant tag byte.
    pub tag: u8,
    /// Rust doc-comment lines on this variant.
    pub docs: &'static [&'static str],
    /// Variant payload shape and metadata.
    pub payload: VariantPayloadMeta,
}

/// Map key metadata.
#[derive(Clone, Copy, Debug)]
pub struct KeyMeta {
    /// Wire width of the key in bytes.
    pub width: u32,
    /// Canonical wire key domain.
    pub domain: KeyDomain,
    /// Whether this key is a Solana [`Address`](crate::Address) rather than raw `[u8; 32]`.
    pub is_address: bool,
}

/// Recursive compile-time type & name tree mirroring Format 1 wire descriptors.
#[derive(Clone, Copy, Debug)]
pub enum SchemaMeta {
    /// Unsigned LE integer of width `1 | 2 | 4 | 8 | 16`.
    Unsigned(u8),
    /// Signed LE integer of width `1 | 2 | 4 | 8 | 16`.
    Signed(u8),
    /// Boolean (`0 | 1`).
    Bool,
    /// Canonical IEEE-754 binary32 float.
    F32,
    /// Canonical IEEE-754 binary64 float.
    F64,
    /// Solana 32-byte address.
    Address,
    /// Fixed-width raw byte array `[u8; N]`.
    Raw(u32),
    /// Fixed-width homogeneous array `[T; N]` with total wire byte width `width`.
    FixedArray {
        /// Element schema.
        element: &'static SchemaMeta,
        /// Number of elements (`N > 0`).
        len: u32,
        /// Total wire width in bytes (`N * T::SIZE`).
        width: u32,
    },
    /// Parent-delimited UTF-8 string.
    Str,
    /// Variable-width optional (`0` or `1 + T`).
    Option(&'static SchemaMeta),
    /// Fixed-width zero-padded optional (`0 + zeros` or `1 + T`).
    FixedOption(&'static SchemaMeta),
    /// Counted list (`List<T>`).
    List(&'static SchemaMeta),
    /// Sorted counted map (`Map<K, V>`).
    Map {
        /// Key schema & domain.
        key: KeyMeta,
        /// Value schema.
        value: &'static SchemaMeta,
    },
    /// Named record/account struct with fields in declaration order.
    Struct {
        /// Struct name.
        name: &'static str,
        /// Whether the struct has fixed wire width (`Kind::Fixed`).
        fixed: bool,
        /// Rust doc-comment lines on this struct.
        docs: &'static [&'static str],
        /// Fields in declaration order.
        fields: &'static [FieldMeta],
    },
    /// Named tagged enum.
    Enum {
        /// Enum name.
        name: &'static str,
        /// Whether the enum has fixed wire width (`#[derive(Fixed)]`).
        fixed: bool,
        /// Whether variants are zero-padded to fixed width (`#[blubber(padded)]`).
        padded: bool,
        /// Rust doc-comment lines on this enum.
        docs: &'static [&'static str],
        /// Variants in declaration order.
        variants: &'static [VariantMeta],
    },
    /// Fallback derived from a `WireDescriptor` when a custom type does not supply names.
    Wire(&'static WireDescriptor),
}

#[cfg(feature = "alloc")]
mod export {
    use alloc::{
        collections::{BTreeMap, BTreeSet},
        format,
        string::String,
        vec::Vec,
    };
    use core::fmt::Write as _;

    use super::{
        AccountMeta, FieldMeta, KeyMeta, SchemaMeta, VariantMeta, VariantPayloadMeta,
        SCHEMA_IR_VERSION,
    };
    use crate::{ErrorKind, Result};
    use blubber_core::KeyDomain;

    struct Collector<'a> {
        /// Maps `(base_name, body_json)` -> assigned unique export name so identical definitions
        /// deduplicate while colliding generics / sibling modules (`Pair<u8>` vs `Pair<u16>`)
        /// disambiguate cleanly (`Pair`, `Pair2`, ...).
        body_to_name: BTreeMap<(&'static str, String), String>,
        used_names: BTreeSet<String>,
        reserved_account_names: &'a BTreeSet<String>,
        has_registry: bool,
        resolved: BTreeMap<usize, String>,
        visiting: BTreeSet<usize>,
        ordered: Vec<String>,
    }

    impl<'a> Collector<'a> {
        fn new(reserved_account_names: &'a BTreeSet<String>, has_registry: bool) -> Self {
            Self {
                body_to_name: BTreeMap::new(),
                used_names: BTreeSet::new(),
                reserved_account_names,
                has_registry,
                resolved: BTreeMap::new(),
                visiting: BTreeSet::new(),
                ordered: Vec::new(),
            }
        }

        fn conflicts_with_account(&self, name: &str) -> bool {
            self.reserved_account_names.contains(name)
                || (self.has_registry && name == "AccountsRegistry")
        }

        fn visit_schema(&mut self, meta: &'static SchemaMeta) -> Result<()> {
            let ptr = (meta as *const SchemaMeta) as usize;
            if self.resolved.contains_key(&ptr) {
                return Ok(());
            }
            match meta {
                SchemaMeta::Unsigned(_)
                | SchemaMeta::Signed(_)
                | SchemaMeta::Bool
                | SchemaMeta::F32
                | SchemaMeta::F64
                | SchemaMeta::Address
                | SchemaMeta::Raw(_)
                | SchemaMeta::FixedArray { .. }
                | SchemaMeta::Str => Ok(()),
                SchemaMeta::Option(inner)
                | SchemaMeta::FixedOption(inner)
                | SchemaMeta::List(inner) => self.visit_schema(inner),
                SchemaMeta::Map { value, .. } => self.visit_schema(value),
                SchemaMeta::Struct {
                    name,
                    fixed,
                    docs,
                    fields,
                } => self.register_named(ptr, name, |this| {
                    for f in *fields {
                        this.visit_schema(f.schema)?;
                    }
                    render_named_struct_body(*fixed, docs, fields, &this.resolved)
                }),
                SchemaMeta::Enum {
                    name,
                    fixed,
                    padded,
                    docs,
                    variants,
                } => self.register_named(ptr, name, |this| {
                    for v in *variants {
                        match v.payload {
                            VariantPayloadMeta::Unit => {}
                            VariantPayloadMeta::Tuple(ty) => this.visit_schema(ty)?,
                            VariantPayloadMeta::Struct(fields) => {
                                for f in fields {
                                    this.visit_schema(f.schema)?;
                                }
                            }
                        }
                    }
                    render_named_enum_body(*fixed, *padded, docs, variants, &this.resolved)
                }),
                SchemaMeta::Wire(desc) => {
                    // Validate that fallback wire descriptor can be rendered without anonymous structs/enums.
                    let _ = render_wire_type(desc)?;
                    Ok(())
                }
            }
        }

        fn register_named(
            &mut self,
            ptr: usize,
            base_name: &'static str,
            build_body: impl FnOnce(&mut Self) -> Result<String>,
        ) -> Result<()> {
            if self.visiting.contains(&ptr) {
                return Err(ErrorKind::InvalidSchema.into());
            }
            self.visiting.insert(ptr);
            let body = build_body(self);
            self.visiting.remove(&ptr);
            let body = body?;

            let key = (base_name, body.clone());
            if let Some(existing_name) = self.body_to_name.get(&key) {
                self.resolved.insert(ptr, existing_name.clone());
                return Ok(());
            }
            let assigned = if !self.used_names.contains(base_name) {
                if self.conflicts_with_account(base_name) {
                    return Err(ErrorKind::InvalidSchema.into());
                }
                String::from(base_name)
            } else {
                let mut n = 2usize;
                loop {
                    let cand = format!("{base_name}{n}");
                    if !self.used_names.contains(&cand) && !self.conflicts_with_account(&cand) {
                        break cand;
                    }
                    n += 1;
                }
            };
            let rendered_json = format!("{{\n  \"name\": {},\n{body}", json_str(&assigned));
            self.used_names.insert(assigned.clone());
            self.body_to_name.insert(key, assigned.clone());
            self.resolved.insert(ptr, assigned.clone());
            self.ordered.push(rendered_json);
            Ok(())
        }
    }

    /// Exports compiler-resolved `AccountMeta` definitions into canonical `blubber-schema.json` IR.
    ///
    /// Named nested structs and enums are emitted in topological dependency order (children before
    /// parents), with exact `discriminator_hex`, `min_account_len`, `fixed_prefix_len`, and `depth`
    /// straight from `rustc`.
    ///
    /// Accounts in different modules may share the same bare Rust struct name (`v1::Queue` and
    /// `v2::Queue`) as long as their `(namespace, semantic_epoch)` and `discriminator` are
    /// distinct and their namespace-derived TypeScript export names do not collide.
    pub fn export_schema_json(accounts: &[AccountMeta]) -> Result<String> {
        let mut seen_identities = BTreeSet::new();
        let mut seen_discs = BTreeSet::new();
        let mut name_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
        for acct in accounts {
            *name_counts.entry(acct.name).or_insert(0) += 1;
        }

        let candidates: Vec<String> = accounts
            .iter()
            .map(|acct| {
                if name_counts[acct.name] == 1 {
                    String::from(acct.name)
                } else {
                    namespace_to_pascal_ident(acct.namespace, acct.name)
                }
            })
            .collect();
        let mut cand_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for c in &candidates {
            *cand_counts.entry(c.as_str()).or_insert(0) += 1;
        }

        // Precompute all account export names first so nested-type disambiguation never collides
        // with an account export name or `AccountsRegistry`.
        let mut resolved_names = BTreeSet::new();
        for (acct, cand) in accounts.iter().zip(candidates.iter()) {
            if !seen_identities.insert((acct.namespace, acct.semantic_epoch)) {
                return Err(ErrorKind::InvalidSchema.into());
            }
            if !seen_discs.insert(acct.discriminator) {
                return Err(ErrorKind::InvalidSchema.into());
            }
            let export_name = if cand_counts[cand.as_str()] > 1 {
                format!("{cand}Epoch{}", acct.semantic_epoch)
            } else {
                cand.clone()
            };
            if accounts.len() >= 2 && export_name == "AccountsRegistry" {
                return Err(ErrorKind::InvalidSchema.into());
            }
            if !resolved_names.insert(export_name) {
                return Err(ErrorKind::InvalidSchema.into());
            }
        }

        let mut collector = Collector::new(&resolved_names, accounts.len() >= 2);
        let mut rendered_accounts = Vec::with_capacity(accounts.len());
        for acct in accounts {
            let SchemaMeta::Struct { fields, .. } = acct.schema else {
                return Err(ErrorKind::InvalidSchema.into());
            };
            for field in *fields {
                collector.visit_schema(field.schema)?;
            }
            rendered_accounts.push(render_account(acct, fields, &collector.resolved)?);
        }

        let mut out = String::new();
        out.push_str("{\n");
        let _ = writeln!(out, "  \"version\": {SCHEMA_IR_VERSION},");
        if collector.ordered.is_empty() {
            out.push_str("  \"types\": [],\n");
        } else {
            out.push_str("  \"types\": [\n");
            for (i, rendered_json) in collector.ordered.iter().enumerate() {
                push_indented(&mut out, rendered_json, "    ");
                if i + 1 < collector.ordered.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("  ],\n");
        }
        if rendered_accounts.is_empty() {
            out.push_str("  \"accounts\": []\n");
        } else {
            out.push_str("  \"accounts\": [\n");
            for (i, acct_json) in rendered_accounts.iter().enumerate() {
                push_indented(&mut out, acct_json, "    ");
                if i + 1 < rendered_accounts.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("  ]\n");
        }
        out.push_str("}\n");
        Ok(out)
    }

    fn render_account(
        acct: &AccountMeta,
        fields: &[FieldMeta],
        resolved: &BTreeMap<usize, String>,
    ) -> Result<String> {
        let mut out = String::new();
        out.push_str("{\n");
        let _ = writeln!(out, "  \"name\": {},", json_str(acct.name));
        let _ = writeln!(out, "  \"namespace\": {},", json_str(acct.namespace));
        let _ = writeln!(out, "  \"semantic_epoch\": {},", acct.semantic_epoch);
        if let Some(disc) = acct.discriminator_override {
            let elems: Vec<String> = disc.iter().map(|b| format!("{b}")).collect();
            let _ = writeln!(out, "  \"discriminator_override\": [{}],", elems.join(", "));
        }
        let _ = writeln!(
            out,
            "  \"discriminator_hex\": {},",
            json_str(&format_hex(&acct.discriminator))
        );
        let _ = writeln!(out, "  \"min_account_len\": {},", acct.min_account_len);
        let _ = writeln!(out, "  \"fixed_prefix_len\": {},", acct.fixed_prefix_len);
        let _ = writeln!(out, "  \"depth\": {},", acct.depth);
        if !acct.docs.is_empty() {
            let _ = writeln!(out, "  \"docs\": {},", render_str_array(acct.docs));
        }
        let _ = writeln!(
            out,
            "  \"fields\": {}",
            render_fields(fields, "  ", resolved)?
        );
        out.push('}');
        Ok(out)
    }

    fn render_named_struct_body(
        fixed: bool,
        docs: &[&str],
        fields: &[FieldMeta],
        resolved: &BTreeMap<usize, String>,
    ) -> Result<String> {
        let mut out = String::new();
        if !docs.is_empty() {
            let _ = writeln!(out, "  \"docs\": {},", render_str_array(docs));
        }
        let _ = writeln!(out, "  \"fixed\": {fixed},");
        out.push_str("  \"kind\": {\n");
        out.push_str("    \"type\": \"struct\",\n");
        let _ = writeln!(
            out,
            "    \"fields\": {}",
            render_fields(fields, "    ", resolved)?
        );
        out.push_str("  }\n");
        out.push('}');
        Ok(out)
    }

    fn render_named_enum_body(
        fixed: bool,
        padded: bool,
        docs: &[&str],
        variants: &[VariantMeta],
        resolved: &BTreeMap<usize, String>,
    ) -> Result<String> {
        let mut out = String::new();
        if !docs.is_empty() {
            let _ = writeln!(out, "  \"docs\": {},", render_str_array(docs));
        }
        let _ = writeln!(out, "  \"fixed\": {fixed},");
        out.push_str("  \"kind\": {\n");
        out.push_str("    \"type\": \"enum\",\n");
        if padded {
            out.push_str("    \"padded\": true,\n");
        }
        let _ = writeln!(
            out,
            "    \"variants\": {}",
            render_variants(variants, "    ", resolved)?
        );
        out.push_str("  }\n");
        out.push('}');
        Ok(out)
    }

    fn render_variants(
        variants: &[VariantMeta],
        indent: &str,
        resolved: &BTreeMap<usize, String>,
    ) -> Result<String> {
        if variants.is_empty() {
            return Ok(String::from("[]"));
        }
        let mut out = String::from("[\n");
        let child_indent = format!("{indent}  ");
        let body_indent = format!("{indent}    ");
        for (i, v) in variants.iter().enumerate() {
            let _ = writeln!(out, "{child_indent}{{");
            let _ = writeln!(out, "{body_indent}\"name\": {},", json_str(v.name));
            let _ = writeln!(out, "{body_indent}\"tag\": {},", v.tag);
            let payload_json = match v.payload {
                VariantPayloadMeta::Unit => String::from("{ \"kind\": \"unit\" }"),
                VariantPayloadMeta::Tuple(ty) => {
                    format!(
                        "{{ \"kind\": \"tuple\", \"ty\": {} }}",
                        render_type(ty, resolved)?
                    )
                }
                VariantPayloadMeta::Struct(fields) => {
                    format!(
                        "{{ \"kind\": \"struct\", \"fields\": {} }}",
                        render_fields(fields, &body_indent, resolved)?
                    )
                }
            };
            if v.docs.is_empty() {
                let _ = writeln!(out, "{body_indent}\"payload\": {payload_json}");
            } else {
                let _ = writeln!(out, "{body_indent}\"payload\": {payload_json},");
                let _ = writeln!(out, "{body_indent}\"docs\": {}", render_str_array(v.docs));
            }
            if i + 1 < variants.len() {
                let _ = writeln!(out, "{child_indent}}},");
            } else {
                let _ = writeln!(out, "{child_indent}}}");
            }
        }
        let _ = write!(out, "{indent}]");
        Ok(out)
    }

    fn render_fields(
        fields: &[FieldMeta],
        indent: &str,
        resolved: &BTreeMap<usize, String>,
    ) -> Result<String> {
        if fields.is_empty() {
            return Ok(String::from("[]"));
        }
        let mut out = String::from("[\n");
        let child_indent = format!("{indent}  ");
        let body_indent = format!("{indent}    ");
        for (i, f) in fields.iter().enumerate() {
            let _ = writeln!(out, "{child_indent}{{");
            let _ = writeln!(out, "{body_indent}\"name\": {},", json_str(f.name));
            let ty_json = render_type(f.schema, resolved)?;
            if f.docs.is_empty() {
                let _ = writeln!(out, "{body_indent}\"ty\": {ty_json}");
            } else {
                let _ = writeln!(out, "{body_indent}\"ty\": {ty_json},");
                let _ = writeln!(out, "{body_indent}\"docs\": {}", render_str_array(f.docs));
            }
            if i + 1 < fields.len() {
                let _ = writeln!(out, "{child_indent}}},");
            } else {
                let _ = writeln!(out, "{child_indent}}}");
            }
        }
        let _ = write!(out, "{indent}]");
        Ok(out)
    }

    fn render_int_kind(signed: bool, width: u32) -> Result<String> {
        let kind = match (signed, width) {
            (false, 1) => "u8",
            (false, 2) => "u16",
            (false, 4) => "u32",
            (false, 8) => "u64",
            (false, 16) => "u128",
            (true, 1) => "i8",
            (true, 2) => "i16",
            (true, 4) => "i32",
            (true, 8) => "i64",
            (true, 16) => "i128",
            _ => return Err(ErrorKind::InvalidSchema.into()),
        };
        Ok(format!("{{ \"kind\": \"{kind}\" }}"))
    }

    fn render_type(meta: &SchemaMeta, resolved: &BTreeMap<usize, String>) -> Result<String> {
        Ok(match meta {
            SchemaMeta::Unsigned(w) => render_int_kind(false, u32::from(*w))?,
            SchemaMeta::Signed(w) => render_int_kind(true, u32::from(*w))?,
            SchemaMeta::Bool => String::from("{ \"kind\": \"bool\" }"),
            SchemaMeta::F32 => String::from("{ \"kind\": \"f32\" }"),
            SchemaMeta::F64 => String::from("{ \"kind\": \"f64\" }"),
            SchemaMeta::Address => String::from("{ \"kind\": \"address\" }"),
            SchemaMeta::Raw(len) => format!("{{ \"kind\": \"bytes\", \"len\": {len} }}"),
            SchemaMeta::FixedArray { width, .. } => {
                format!("{{ \"kind\": \"bytes\", \"len\": {width} }}")
            }
            SchemaMeta::Str => String::from("{ \"kind\": \"str\" }"),
            SchemaMeta::Option(inner) => {
                format!(
                    "{{ \"kind\": \"option\", \"child\": {} }}",
                    render_type(inner, resolved)?
                )
            }
            SchemaMeta::FixedOption(inner) => {
                format!(
                    "{{ \"kind\": \"fixedOption\", \"child\": {} }}",
                    render_type(inner, resolved)?
                )
            }
            SchemaMeta::List(SchemaMeta::Unsigned(1)) => String::from("{ \"kind\": \"byteList\" }"),
            SchemaMeta::List(inner) => {
                format!(
                    "{{ \"kind\": \"list\", \"child\": {} }}",
                    render_type(inner, resolved)?
                )
            }
            SchemaMeta::Map { key, value } => {
                format!(
                    "{{ \"kind\": \"map\", \"key\": {}, \"value\": {} }}",
                    render_key(*key)?,
                    render_type(value, resolved)?
                )
            }
            SchemaMeta::Struct { name, .. } | SchemaMeta::Enum { name, .. } => {
                let ptr = (meta as *const SchemaMeta) as usize;
                let assigned = resolved.get(&ptr).map(String::as_str).unwrap_or(name);
                format!("{{ \"kind\": \"ref\", \"name\": {} }}", json_str(assigned))
            }
            SchemaMeta::Wire(desc) => render_wire_type(desc)?,
        })
    }

    fn render_key(key: KeyMeta) -> Result<String> {
        if key.is_address && key.width == 32 && matches!(key.domain, KeyDomain::Raw) {
            return Ok(String::from("{ \"kind\": \"address\" }"));
        }
        Ok(match (key.domain, key.width) {
            (KeyDomain::Unsigned, w) => render_int_kind(false, w)?,
            (KeyDomain::Signed, w) => render_int_kind(true, w)?,
            (KeyDomain::Bool, 1) => String::from("{ \"kind\": \"bool\" }"),
            (KeyDomain::Raw, len) if len > 0 => {
                format!("{{ \"kind\": \"bytes\", \"len\": {len} }}")
            }
            _ => return Err(ErrorKind::InvalidSchema.into()),
        })
    }

    fn render_wire_type(desc: &crate::identity::WireDescriptor) -> Result<String> {
        use crate::identity::WireDescriptor;
        Ok(match desc {
            WireDescriptor::Unsigned(w) => render_int_kind(false, *w)?,
            WireDescriptor::Signed(w) => render_int_kind(true, *w)?,
            WireDescriptor::Bool => String::from("{ \"kind\": \"bool\" }"),
            WireDescriptor::F32 => String::from("{ \"kind\": \"f32\" }"),
            WireDescriptor::F64 => String::from("{ \"kind\": \"f64\" }"),
            WireDescriptor::Raw(len) => format!("{{ \"kind\": \"bytes\", \"len\": {len} }}"),
            WireDescriptor::Str => String::from("{ \"kind\": \"str\" }"),
            WireDescriptor::Option(inner) => format!(
                "{{ \"kind\": \"option\", \"child\": {} }}",
                render_wire_type(inner)?
            ),
            WireDescriptor::FixedOption(inner) => format!(
                "{{ \"kind\": \"fixedOption\", \"child\": {} }}",
                render_wire_type(inner)?
            ),
            WireDescriptor::List(WireDescriptor::Unsigned(1)) => {
                String::from("{ \"kind\": \"byteList\" }")
            }
            WireDescriptor::List(inner) => format!(
                "{{ \"kind\": \"list\", \"child\": {} }}",
                render_wire_type(inner)?
            ),
            WireDescriptor::Map {
                key: Some(k),
                value,
            } if k.codec.is_none() => format!(
                "{{ \"kind\": \"map\", \"key\": {}, \"value\": {} }}",
                render_key(KeyMeta {
                    width: k.layout.width,
                    domain: k.layout.domain,
                    is_address: false,
                })?,
                render_wire_type(value)?
            ),
            _ => return Err(ErrorKind::InvalidSchema.into()),
        })
    }

    /// Converts an account namespace (for example `"v1::Queue"`) into a PascalCase identifier.
    pub fn namespace_to_pascal_ident(namespace: &str, fallback: &str) -> String {
        let mut out = String::new();
        for part in namespace.split(|c: char| !c.is_ascii_alphanumeric()) {
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
        }
        if out.is_empty() {
            return String::from(fallback);
        }
        if out.as_bytes()[0].is_ascii_digit() {
            format!("Account{out}")
        } else {
            out
        }
    }

    /// Formats a byte slice as lowercase hexadecimal.
    pub fn format_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    fn render_str_array(items: &[&str]) -> String {
        let parts: Vec<String> = items.iter().map(|s| json_str(s)).collect();
        format!("[{}]", parts.join(", "))
    }

    fn json_str(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{08}' => out.push_str("\\b"),
                '\u{0C}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }

    fn push_indented(out: &mut String, block: &str, indent: &str) {
        for (i, line) in block.lines().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(indent);
            out.push_str(line);
        }
    }
}

#[cfg(feature = "alloc")]
pub use export::{export_schema_json, format_hex, namespace_to_pascal_ident};
