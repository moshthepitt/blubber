//! Canonical Blubber schema IR (`blubber-schema.json`), layout analysis, and
//! canonical wire-descriptor encoding.
//!
//! Layout widths, minimum sizes, nesting depths, and wire descriptors are
//! evaluated in a single place so the JSON IR, TypeScript emitter, and Codama
//! adapter can never drift from each other.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use blubber::identity::account_identity;
use serde::{Deserialize, Serialize};

/// Current `blubber-schema.json` format version.
pub const SCHEMA_IR_VERSION: u32 = 1;

/// Maximum nesting depth supported by Blubber (`max-depth-16`).
pub const MAX_DEPTH: u32 = 16;

/// Error returned by parsing, layout analysis, or contract verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodegenError {
    pub message: String,
}

impl CodegenError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CodegenError {}

pub type Result<T> = std::result::Result<T, CodegenError>;

/// Top-level `blubber-schema.json` document shared by the `syn` frontend today
/// and the future compiler-driven `blubber/schema-ir` frontend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaDocument {
    pub version: u32,
    pub types: Vec<NamedType>,
    pub accounts: Vec<AccountDef>,
}

/// A named non-account Blubber struct or enum referenced by accounts or other types.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedType {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
    pub fixed: bool,
    pub kind: NamedTypeKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum NamedTypeKind {
    Struct {
        fields: Vec<FieldDef>,
    },
    Enum {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        padded: bool,
        variants: Vec<VariantDef>,
    },
}

/// An on-chain Blubber account (`#[blubber::schema(account, ...)]`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountDef {
    pub name: String,
    pub namespace: String,
    pub semantic_epoch: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discriminator_override: Option<[u8; 8]>,
    pub discriminator_hex: String,
    pub min_account_len: u32,
    pub fixed_prefix_len: u32,
    #[serde(default)]
    pub depth: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
    pub fields: Vec<FieldDef>,
}

/// A named field inside a struct or named enum variant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    pub ty: SchemaType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
}

/// One explicitly tagged enum variant (`#[repr(u8)]`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantDef {
    pub name: String,
    pub tag: u8,
    pub payload: VariantPayload,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum VariantPayload {
    Unit,
    Tuple { ty: SchemaType },
    Struct { fields: Vec<FieldDef> },
}

/// Canonical Blubber field/value type tree.
///
/// Preserves semantic distinctions (`Address` vs `[u8; 32]`, `ByteList` vs
/// `List<u8>`) that collapse in raw wire descriptors so TypeScript emitters
/// produce idiomatic `b.address()` and `b.byteList()` schemas.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SchemaType {
    U8,
    U16,
    U32,
    U64,
    U128,
    I8,
    I16,
    I32,
    I64,
    I128,
    Bool,
    F32,
    F64,
    Address,
    Str,
    ByteList,
    Bytes {
        len: u32,
    },
    Option {
        child: Box<SchemaType>,
    },
    FixedOption {
        child: Box<SchemaType>,
    },
    List {
        child: Box<SchemaType>,
    },
    Map {
        key: Box<SchemaType>,
        value: Box<SchemaType>,
    },
    Ref {
        name: String,
    },
}

/// Computed Blubber layout properties for any `SchemaType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutMetrics {
    pub fixed_width: Option<u32>,
    pub min_size: u32,
    pub depth: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyDomainTag {
    Unsigned = 1,
    Signed = 2,
    Bool = 3,
    Raw = 4,
}

/// Single source of truth for primitive type wire tags, widths, and MapKey domains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PrimitiveSpec {
    wire_tag: u8,
    encode_width: bool,
    width: u32,
    key_domain: Option<KeyDomainTag>,
}

fn primitive_spec(ty: &SchemaType) -> Result<Option<PrimitiveSpec>> {
    let spec = match ty {
        SchemaType::U8 => PrimitiveSpec {
            wire_tag: 1,
            encode_width: true,
            width: 1,
            key_domain: Some(KeyDomainTag::Unsigned),
        },
        SchemaType::U16 => PrimitiveSpec {
            wire_tag: 1,
            encode_width: true,
            width: 2,
            key_domain: Some(KeyDomainTag::Unsigned),
        },
        SchemaType::U32 => PrimitiveSpec {
            wire_tag: 1,
            encode_width: true,
            width: 4,
            key_domain: Some(KeyDomainTag::Unsigned),
        },
        SchemaType::U64 => PrimitiveSpec {
            wire_tag: 1,
            encode_width: true,
            width: 8,
            key_domain: Some(KeyDomainTag::Unsigned),
        },
        SchemaType::U128 => PrimitiveSpec {
            wire_tag: 1,
            encode_width: true,
            width: 16,
            key_domain: Some(KeyDomainTag::Unsigned),
        },
        SchemaType::I8 => PrimitiveSpec {
            wire_tag: 2,
            encode_width: true,
            width: 1,
            key_domain: Some(KeyDomainTag::Signed),
        },
        SchemaType::I16 => PrimitiveSpec {
            wire_tag: 2,
            encode_width: true,
            width: 2,
            key_domain: Some(KeyDomainTag::Signed),
        },
        SchemaType::I32 => PrimitiveSpec {
            wire_tag: 2,
            encode_width: true,
            width: 4,
            key_domain: Some(KeyDomainTag::Signed),
        },
        SchemaType::I64 => PrimitiveSpec {
            wire_tag: 2,
            encode_width: true,
            width: 8,
            key_domain: Some(KeyDomainTag::Signed),
        },
        SchemaType::I128 => PrimitiveSpec {
            wire_tag: 2,
            encode_width: true,
            width: 16,
            key_domain: Some(KeyDomainTag::Signed),
        },
        SchemaType::Bool => PrimitiveSpec {
            wire_tag: 3,
            encode_width: false,
            width: 1,
            key_domain: Some(KeyDomainTag::Bool),
        },
        SchemaType::F32 => PrimitiveSpec {
            wire_tag: 13,
            encode_width: false,
            width: 4,
            key_domain: None,
        },
        SchemaType::F64 => PrimitiveSpec {
            wire_tag: 14,
            encode_width: false,
            width: 8,
            key_domain: None,
        },
        SchemaType::Address => PrimitiveSpec {
            wire_tag: 4,
            encode_width: true,
            width: 32,
            key_domain: Some(KeyDomainTag::Raw),
        },
        SchemaType::Bytes { len } => {
            if *len == 0 {
                return Err(CodegenError::new("[u8; 0] is not a valid Blubber type"));
            }
            PrimitiveSpec {
                wire_tag: 4,
                encode_width: true,
                width: *len,
                key_domain: Some(KeyDomainTag::Raw),
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(spec))
}

fn add_u32(a: u32, b: u32) -> Result<u32> {
    a.checked_add(b)
        .ok_or_else(|| CodegenError::new("schema size overflowed u32"))
}

fn checked_u32_len(len: usize) -> Result<u32> {
    u32::try_from(len).map_err(|_| CodegenError::new("descriptor length overflowed u32"))
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_len_prefixed(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    push_u32(out, checked_u32_len(bytes.len())?);
    out.extend_from_slice(bytes);
    Ok(())
}

/// Format an 8-byte discriminator as lowercase 16-char hex.
pub fn format_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Resolved type table + single-pass evaluator for metrics and wire descriptors.
pub struct TypeEnv<'a> {
    types: BTreeMap<&'a str, &'a NamedType>,
}

impl<'a> TypeEnv<'a> {
    pub fn new(named_types: &'a [NamedType]) -> Result<Self> {
        let mut types = BTreeMap::new();
        for ty in named_types {
            if types.insert(ty.name.as_str(), ty).is_some() {
                return Err(CodegenError::new(format!(
                    "duplicate Blubber type definition `{}`",
                    ty.name
                )));
            }
        }
        Ok(Self { types })
    }

    pub fn get(&self, name: &str) -> Result<&'a NamedType> {
        self.types.get(name).copied().ok_or_else(|| {
            CodegenError::new(format!(
                "unresolved Blubber type `{name}` (cross-crate or external schemas are not yet supported by the syn frontend)"
            ))
        })
    }

    /// Topologically order `NamedType`s so every referenced type appears before
    /// its dependents. Fails loudly on cycles.
    pub fn topo_order(&self) -> Result<Vec<&'a NamedType>> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum State {
            Visiting,
            Done,
        }
        fn visit<'a>(
            name: &str,
            env: &TypeEnv<'a>,
            states: &mut BTreeMap<String, State>,
            out: &mut Vec<&'a NamedType>,
        ) -> Result<()> {
            match states.get(name).copied() {
                Some(State::Done) => return Ok(()),
                Some(State::Visiting) => {
                    return Err(CodegenError::new(format!(
                        "cyclic Blubber schema reference involving `{name}`"
                    )));
                }
                None => {}
            }
            states.insert(name.to_string(), State::Visiting);
            let def = env.get(name)?;
            for dep in direct_refs_named(def) {
                visit(&dep, env, states, out)?;
            }
            states.insert(name.to_string(), State::Done);
            out.push(def);
            Ok(())
        }

        let mut states = BTreeMap::new();
        let mut out = Vec::with_capacity(self.types.len());
        for name in self.types.keys() {
            visit(name, self, &mut states, &mut out)?;
        }
        Ok(out)
    }

    /// Validate a named type and compute its Format 1 layout metrics.
    pub fn named_metrics(&self, def: &NamedType) -> Result<LayoutMetrics> {
        let mut stack = BTreeSet::new();
        self.named_metrics_inner(def, &mut stack)
    }

    fn named_metrics_inner(
        &self,
        def: &NamedType,
        stack: &mut BTreeSet<String>,
    ) -> Result<LayoutMetrics> {
        if !stack.insert(def.name.clone()) {
            return Err(CodegenError::new(format!(
                "cyclic Blubber schema reference involving `{}`",
                def.name
            )));
        }
        let res = match &def.kind {
            NamedTypeKind::Struct { fields } => {
                let (m, _) = self.struct_fields_metrics(fields, &def.name, stack)?;
                if def.fixed && m.fixed_width.is_none() {
                    return Err(CodegenError::new(format!(
                        "#[derive(Fixed)] struct `{}` contains a variable-width field",
                        def.name
                    )));
                }
                Ok(m)
            }
            NamedTypeKind::Enum { padded, variants } => {
                self.enum_metrics(&def.name, def.fixed, *padded, variants, stack)
            }
        };
        stack.remove(&def.name);
        res
    }

    pub fn struct_fields_metrics(
        &self,
        fields: &[FieldDef],
        owner: &str,
        stack: &mut BTreeSet<String>,
    ) -> Result<(LayoutMetrics, u32)> {
        if fields.is_empty() || fields.len() > u16::MAX as usize {
            return Err(CodegenError::new(format!(
                "struct `{owner}` must have between 1 and {} fields",
                u16::MAX
            )));
        }
        let mut fixed_bytes = 0u32;
        let mut var_count = 0u32;
        let mut var_min = 0u32;
        let mut max_depth = 0u32;
        for field in fields {
            let m = self.type_metrics_inner(&field.ty, stack)?;
            max_depth = max_depth.max(m.depth);
            if let Some(w) = m.fixed_width {
                fixed_bytes = add_u32(fixed_bytes, w)?;
            } else {
                var_count += 1;
                var_min = add_u32(var_min, m.min_size)?;
            }
        }
        let dir_bytes = if var_count > 1 {
            (var_count - 1)
                .checked_mul(4)
                .ok_or_else(|| CodegenError::new("struct directory overflowed u32"))?
        } else {
            0
        };
        let min_size = add_u32(add_u32(fixed_bytes, dir_bytes)?, var_min)?;
        let depth = add_u32(max_depth, 1)?;
        if depth > MAX_DEPTH {
            return Err(CodegenError::new(format!(
                "struct `{owner}` exceeds max schema depth {MAX_DEPTH}"
            )));
        }
        Ok((
            LayoutMetrics {
                fixed_width: if var_count == 0 {
                    Some(fixed_bytes)
                } else {
                    None
                },
                min_size,
                depth,
            },
            fixed_bytes,
        ))
    }

    fn enum_metrics(
        &self,
        name: &str,
        fixed: bool,
        padded: bool,
        variants: &[VariantDef],
        stack: &mut BTreeSet<String>,
    ) -> Result<LayoutMetrics> {
        if variants.is_empty() || variants.len() > 256 {
            return Err(CodegenError::new(format!(
                "enum `{name}` must have between 1 and 256 variants"
            )));
        }
        if padded && !fixed {
            return Err(CodegenError::new(format!(
                "enum `{name}` uses #[blubber(padded)] without #[derive(Fixed)]"
            )));
        }
        let mut seen_tags = BTreeSet::new();
        let mut seen_names = BTreeSet::new();
        let mut max_depth = 0u32;
        let mut min_size = u32::MAX;
        let mut min_width = u32::MAX;
        let mut max_width = 0u32;
        for variant in variants {
            if !seen_tags.insert(variant.tag) {
                return Err(CodegenError::new(format!(
                    "enum `{name}` has duplicate variant tag {}",
                    variant.tag
                )));
            }
            if !seen_names.insert(variant.name.as_str()) {
                return Err(CodegenError::new(format!(
                    "enum `{name}` has duplicate variant name `{}`",
                    variant.name
                )));
            }
            let payload_m = self.variant_payload_metrics(&variant.payload, name, stack)?;
            if let Some(pm) = payload_m {
                max_depth = max_depth.max(pm.depth);
                min_size = min_size.min(add_u32(1, pm.min_size)?);
                if fixed {
                    let Some(w) = pm.fixed_width else {
                        return Err(CodegenError::new(format!(
                            "fixed enum `{name}::{}` has a variable-width payload",
                            variant.name
                        )));
                    };
                    if w == 0 {
                        return Err(CodegenError::new(format!(
                            "fixed enum `{name}::{}` payload width must be positive",
                            variant.name
                        )));
                    }
                    min_width = min_width.min(w);
                    max_width = max_width.max(w);
                }
            } else {
                min_size = min_size.min(1);
                if fixed {
                    min_width = 0;
                }
            }
        }
        let depth = add_u32(max_depth, 1)?;
        if depth > MAX_DEPTH {
            return Err(CodegenError::new(format!(
                "enum `{name}` exceeds max schema depth {MAX_DEPTH}"
            )));
        }
        if !fixed {
            return Ok(LayoutMetrics {
                fixed_width: None,
                min_size,
                depth,
            });
        }
        let total = add_u32(1, max_width)?;
        if total > 128 {
            return Err(CodegenError::new(format!(
                "fixed enum `{name}` width {total} exceeds 128-byte limit"
            )));
        }
        if padded && min_width == max_width {
            return Err(CodegenError::new(format!(
                "fixed enum `{name}` marks #[blubber(padded)] but all variants have equal payload width {max_width}"
            )));
        }
        if !padded && min_width != max_width {
            return Err(CodegenError::new(format!(
                "fixed enum `{name}` has unequal variant widths ({min_width}..={max_width}); add #[blubber(padded)]"
            )));
        }
        Ok(LayoutMetrics {
            fixed_width: Some(total),
            min_size: total,
            depth,
        })
    }

    fn variant_payload_metrics(
        &self,
        payload: &VariantPayload,
        enum_name: &str,
        stack: &mut BTreeSet<String>,
    ) -> Result<Option<LayoutMetrics>> {
        match payload {
            VariantPayload::Unit => Ok(None),
            VariantPayload::Tuple { ty } => Ok(Some(self.type_metrics_inner(ty, stack)?)),
            VariantPayload::Struct { fields } => {
                if fields.len() == 1 {
                    Ok(Some(self.type_metrics_inner(&fields[0].ty, stack)?))
                } else {
                    let (m, _) = self.struct_fields_metrics(fields, enum_name, stack)?;
                    Ok(Some(m))
                }
            }
        }
    }

    pub fn type_metrics(&self, ty: &SchemaType) -> Result<LayoutMetrics> {
        let mut stack = BTreeSet::new();
        self.type_metrics_inner(ty, &mut stack)
    }

    fn type_metrics_inner(
        &self,
        ty: &SchemaType,
        stack: &mut BTreeSet<String>,
    ) -> Result<LayoutMetrics> {
        if let Some(spec) = primitive_spec(ty)? {
            return Ok(LayoutMetrics {
                fixed_width: Some(spec.width),
                min_size: spec.width,
                depth: 1,
            });
        }
        let m = match ty {
            SchemaType::Str => LayoutMetrics {
                fixed_width: None,
                min_size: 0,
                depth: 1,
            },
            SchemaType::ByteList => LayoutMetrics {
                fixed_width: None,
                min_size: 4,
                depth: 2,
            },
            SchemaType::Option { child } => {
                let cm = self.type_metrics_inner(child, stack)?;
                LayoutMetrics {
                    fixed_width: None,
                    min_size: 1,
                    depth: add_u32(cm.depth, 1)?,
                }
            }
            SchemaType::FixedOption { child } => {
                let cm = self.type_metrics_inner(child, stack)?;
                let Some(cw) = cm.fixed_width else {
                    return Err(CodegenError::new(
                        "FixedOption<T> requires a fixed-width child type",
                    ));
                };
                if cw == 0 {
                    return Err(CodegenError::new(
                        "FixedOption<T> child width must be positive",
                    ));
                }
                let w = add_u32(1, cw)?;
                LayoutMetrics {
                    fixed_width: Some(w),
                    min_size: w,
                    depth: add_u32(cm.depth, 1)?,
                }
            }
            SchemaType::List { child } => {
                let cm = self.type_metrics_inner(child, stack)?;
                LayoutMetrics {
                    fixed_width: None,
                    min_size: 4,
                    depth: add_u32(cm.depth, 1)?,
                }
            }
            SchemaType::Map { key, value } => {
                let _ = self.map_key_domain_width(key)?;
                let vm = self.type_metrics_inner(value, stack)?;
                LayoutMetrics {
                    fixed_width: None,
                    min_size: 4,
                    depth: add_u32(vm.depth, 1)?,
                }
            }
            SchemaType::Ref { name } => {
                let def = self.get(name)?;
                self.named_metrics_inner(def, stack)?
            }
            _ => unreachable!("all primitive variants handled above"),
        };
        if m.depth > MAX_DEPTH {
            return Err(CodegenError::new(format!(
                "schema nesting depth {} exceeds maximum {MAX_DEPTH}",
                m.depth
            )));
        }
        Ok(m)
    }

    fn map_key_domain_width(&self, key: &SchemaType) -> Result<(KeyDomainTag, u32)> {
        if let Some(PrimitiveSpec {
            key_domain: Some(domain),
            width,
            ..
        }) = primitive_spec(key)?
        {
            return Ok((domain, width));
        }
        Err(CodegenError::new(format!(
            "unsupported Map key type `{key:?}` (built-in MapKey types are integers, bool, Address, and [u8; N])"
        )))
    }

    /// Encode Format 1 canonical wire descriptor bytes for any standalone [`SchemaType`]
    /// (with leading u32 version `1`), matching `blubber::identity::WireDescriptor`.
    pub fn encode_wire_descriptor(&self, ty: &SchemaType) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        push_u32(&mut out, 1);
        self.encode_type_node(ty, &mut out)?;
        Ok(out)
    }

    /// Encode Format 1 canonical wire descriptor bytes for a struct's fields
    /// (with leading u32 version `1`), matching `blubber::identity::WireDescriptor`.
    pub fn encode_struct_wire_descriptor(&self, fields: &[FieldDef]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        push_u32(&mut out, 1);
        self.encode_struct_node(fields, &mut out)?;
        Ok(out)
    }

    /// Compute the 8-byte account discriminator via `blubber::identity::account_identity`
    /// (or return the explicit override) plus `min_account_len`, `fixed_prefix_len`, and `depth`.
    pub fn compute_account_contract(
        &self,
        name: &str,
        namespace: &str,
        semantic_epoch: u32,
        discriminator_override: Option<[u8; 8]>,
        fields: &[FieldDef],
    ) -> Result<([u8; 8], u32, u32, u8)> {
        let mut stack = BTreeSet::new();
        let (metrics, fixed_bytes) = self.struct_fields_metrics(fields, name, &mut stack)?;
        let min_account_len = add_u32(12, metrics.min_size)?;
        let fixed_prefix_len = add_u32(12, fixed_bytes)?;
        let depth = u8::try_from(metrics.depth)
            .map_err(|_| CodegenError::new(format!("account `{name}` depth overflowed u8")))?;
        let disc = match discriminator_override {
            Some(bytes) => {
                if bytes == [0; 8] {
                    return Err(CodegenError::new(format!(
                        "account `{name}` cannot use an all-zero discriminator"
                    )));
                }
                bytes
            }
            None => {
                let descriptor = self.encode_struct_wire_descriptor(fields)?;
                // Delegate SHA-256 preimage hashing directly to blubber::identity.
                account_identity(namespace, semantic_epoch, &descriptor)
            }
        };
        Ok((disc, min_account_len, fixed_prefix_len, depth))
    }

    fn encode_struct_node(&self, fields: &[FieldDef], out: &mut Vec<u8>) -> Result<Option<u32>> {
        if fields.is_empty() || fields.len() > u16::MAX as usize {
            return Err(CodegenError::new("invalid struct field count"));
        }
        let mut encoded_fields = Vec::with_capacity(fields.len());
        let mut fixed_bytes = 0u32;
        let mut fixed_count = 0u32;
        for f in fields {
            let mut buf = Vec::new();
            let width = self.encode_type_node(&f.ty, &mut buf)?;
            if let Some(w) = width {
                fixed_bytes = add_u32(fixed_bytes, w)?;
                fixed_count += 1;
            }
            encoded_fields.push((buf, width));
        }
        let var_count = checked_u32_len(fields.len())? - fixed_count;
        out.push(9);
        push_u32(out, fixed_bytes);
        push_u32(out, fixed_count);
        push_u32(out, var_count);
        push_u32(out, checked_u32_len(fields.len())?);
        let mut fixed_ord = 0u32;
        let mut var_ord = 0u32;
        let mut offset = 0u32;
        for (idx, (buf, width)) in encoded_fields.into_iter().enumerate() {
            push_u32(out, checked_u32_len(idx)?);
            if let Some(w) = width {
                out.push(0);
                push_u32(out, fixed_ord);
                push_u32(out, offset);
                fixed_ord += 1;
                offset = add_u32(offset, w)?;
            } else {
                out.push(1);
                push_u32(out, var_ord);
                push_u32(out, 0);
                var_ord += 1;
            }
            push_len_prefixed(out, &buf)?;
        }
        Ok(if var_count == 0 {
            Some(fixed_bytes)
        } else {
            None
        })
    }

    fn encode_type_node(&self, ty: &SchemaType, out: &mut Vec<u8>) -> Result<Option<u32>> {
        if let Some(spec) = primitive_spec(ty)? {
            out.push(spec.wire_tag);
            if spec.encode_width {
                push_u32(out, spec.width);
            }
            return Ok(Some(spec.width));
        }
        match ty {
            SchemaType::Str => {
                out.push(5);
                Ok(None)
            }
            SchemaType::Option { child } => {
                let mut child_buf = Vec::new();
                self.encode_type_node(child, &mut child_buf)?;
                out.push(6);
                out.push(1);
                push_len_prefixed(out, &child_buf)?;
                Ok(None)
            }
            SchemaType::FixedOption { child } => {
                let mut child_buf = Vec::new();
                let Some(cw) = self.encode_type_node(child, &mut child_buf)? else {
                    return Err(CodegenError::new(
                        "FixedOption requires a fixed-width child",
                    ));
                };
                out.push(6);
                out.push(2);
                push_len_prefixed(out, &child_buf)?;
                Ok(Some(add_u32(1, cw)?))
            }
            SchemaType::ByteList | SchemaType::List { .. } => {
                let child = match ty {
                    SchemaType::ByteList => &SchemaType::U8,
                    SchemaType::List { child } => child,
                    _ => unreachable!(),
                };
                let mut child_buf = Vec::new();
                self.encode_type_node(child, &mut child_buf)?;
                out.push(7);
                out.push(1);
                push_len_prefixed(out, &child_buf)?;
                Ok(None)
            }
            SchemaType::Map { key, value } => {
                let (domain, width) = self.map_key_domain_width(key)?;
                let mut key_buf = Vec::with_capacity(6);
                key_buf.push(domain as u8);
                push_u32(&mut key_buf, width);
                key_buf.push(0); // built-in key codec (no custom CodecIdentity)
                let mut val_buf = Vec::new();
                self.encode_type_node(value, &mut val_buf)?;
                out.push(8);
                out.push(1);
                push_len_prefixed(out, &key_buf)?;
                push_len_prefixed(out, &val_buf)?;
                Ok(None)
            }
            SchemaType::Ref { name } => {
                let def = self.get(name)?;
                match &def.kind {
                    NamedTypeKind::Struct { fields } => self.encode_struct_node(fields, out),
                    NamedTypeKind::Enum { padded, variants } => {
                        let m = self.named_metrics(def)?;
                        let mut sorted: Vec<&VariantDef> = variants.iter().collect();
                        sorted.sort_by_key(|v| v.tag);
                        out.push(11);
                        out.push(if !def.fixed {
                            1
                        } else if *padded {
                            3
                        } else {
                            2
                        });
                        push_u32(out, checked_u32_len(sorted.len())?);
                        for variant in sorted {
                            out.push(variant.tag);
                            match &variant.payload {
                                VariantPayload::Unit => out.push(0),
                                VariantPayload::Tuple { ty } => {
                                    out.push(1);
                                    let mut payload_buf = Vec::new();
                                    self.encode_type_node(ty, &mut payload_buf)?;
                                    push_len_prefixed(out, &payload_buf)?;
                                }
                                VariantPayload::Struct { fields } => {
                                    out.push(1);
                                    let mut payload_buf = Vec::new();
                                    if fields.len() == 1 {
                                        self.encode_type_node(&fields[0].ty, &mut payload_buf)?;
                                    } else {
                                        self.encode_struct_node(fields, &mut payload_buf)?;
                                    }
                                    push_len_prefixed(out, &payload_buf)?;
                                }
                            }
                        }
                        Ok(m.fixed_width)
                    }
                }
            }
            _ => unreachable!("all primitive variants handled above"),
        }
    }
}

fn direct_refs_named(def: &NamedType) -> Vec<String> {
    let mut out = Vec::new();
    match &def.kind {
        NamedTypeKind::Struct { fields } => {
            for f in fields {
                collect_refs(&f.ty, &mut out);
            }
        }
        NamedTypeKind::Enum { variants, .. } => {
            for v in variants {
                match &v.payload {
                    VariantPayload::Unit => {}
                    VariantPayload::Tuple { ty } => collect_refs(ty, &mut out),
                    VariantPayload::Struct { fields } => {
                        for f in fields {
                            collect_refs(&f.ty, &mut out);
                        }
                    }
                }
            }
        }
    }
    out
}

fn collect_refs(ty: &SchemaType, out: &mut Vec<String>) {
    match ty {
        SchemaType::Ref { name } => out.push(name.clone()),
        SchemaType::Option { child }
        | SchemaType::FixedOption { child }
        | SchemaType::List { child } => collect_refs(child, out),
        SchemaType::Map { key, value } => {
            collect_refs(key, out);
            collect_refs(value, out);
        }
        _ => {}
    }
}
