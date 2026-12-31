//! Schema JSON (`blubber-schema.json`) parser and validator.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Canonical schema JSON format version.
pub const SCHEMA_IR_VERSION: u32 = 3;
/// Maximum nesting depth supported by Blubber (`blubber_core::MAX_DEPTH`).
pub const MAX_DEPTH: u32 = 16;
/// Byte width of the 16-byte account header.
pub const HEADER_LEN: u32 = 16;

const fn default_max_depth() -> u32 {
    MAX_DEPTH
}

/// Error returned by parsing, structural validation, or CLI checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodegenError(pub String);

impl CodegenError {
    pub fn new(m: impl Into<String>) -> Self {
        Self(m.into())
    }
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CodegenError {}

pub type Result<T> = std::result::Result<T, CodegenError>;

fn req(ok: bool, msg: &str) -> Result<()> {
    ok.then_some(()).ok_or_else(|| CodegenError(msg.into()))
}

/// Formats bytes as lowercase hexadecimal.
pub fn format_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn uniq<'a>(
    ns: &mut BTreeSet<&'a str>,
    wns: &mut BTreeSet<&'a str>,
    n: &'a str,
    wn: &'a str,
) -> bool {
    let w = if wn.is_empty() { n } else { wn };
    !n.is_empty() && !w.is_empty() && ns.insert(n) && wns.insert(w)
}

pub(crate) fn is_js_ident(s: &str) -> bool {
    let mut c = s.chars();
    let head = c
        .next()
        .is_some_and(|x| x.is_ascii_alphabetic() || x == '_' || x == '$');
    head && c.all(|x| x.is_ascii_alphanumeric() || x == '_' || x == '$')
}

/// Top-level schema JSON document emitted by `export_schema_json` / `export_schema_json_with_types`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaIr {
    pub version: u32,
    #[serde(default = "default_max_depth")]
    pub max_depth: u32,
    #[serde(default)]
    pub types: Vec<NamedTypeIr>,
    #[serde(default)]
    pub accounts: Vec<AccountIr>,
}

/// Named struct, newtype, or enum exported standalone or referenced by accounts and other types.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedTypeIr {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
    pub fixed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_bytes: Option<u32>,
    pub kind: NamedTypeKindIr,
}

/// Enum wire layout rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EnumRuleIr {
    Variable,
    EqualFixed,
    PaddedFixed,
}

/// Named type body in schema JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum NamedTypeKindIr {
    Struct {
        fields: Vec<FieldIr>,
    },
    Newtype {
        wire_name: String,
        #[serde(default)]
        epoch: u32,
        repr: TypeIr,
    },
    Enum {
        rule: EnumRuleIr,
        variants: Vec<VariantIr>,
    },
}

/// On-chain Blubber account definition in schema JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountIr {
    pub name: String,
    pub namespace: String,
    #[serde(default)]
    pub semantic_epoch: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discriminator_override: Option<[u8; 8]>,
    pub discriminator_hex: String,
    pub fixed_prefix_len: u32,
    pub min_account_len: u32,
    pub depth: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
    pub fields: Vec<FieldIr>,
}

/// Declaration-ordered struct or account field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldIr {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wire_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub var_ordinal: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
    pub ty: TypeIr,
}

/// Explicitly tagged enum variant (`#[repr(u8)]`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantIr {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wire_name: String,
    pub tag: u8,
    #[serde(default)]
    pub payload: Option<TypeIr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldIr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
}

/// Canonical schema JSON type node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TypeIr {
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
    #[serde(alias = "fixedArray")]
    Array {
        len: u32,
        #[serde(alias = "element")]
        elem: Box<TypeIr>,
    },
    Option {
        child: Box<TypeIr>,
    },
    FixedOption {
        child: Box<TypeIr>,
    },
    List {
        elem: Box<TypeIr>,
    },
    Map {
        key: Box<TypeIr>,
        #[serde(alias = "value")]
        val: Box<TypeIr>,
    },
    Set {
        key: Box<TypeIr>,
    },
    Newtype {
        wire_name: String,
        #[serde(default)]
        epoch: u32,
        repr: Box<TypeIr>,
    },
    Ref {
        name: String,
    },
}

impl TypeIr {
    fn is_fixed(&self, map: &BTreeMap<&str, &NamedTypeIr>) -> bool {
        match self {
            Self::U8
            | Self::U16
            | Self::U32
            | Self::U64
            | Self::U128
            | Self::I8
            | Self::I16
            | Self::I32
            | Self::I64
            | Self::I128
            | Self::Bool
            | Self::F32
            | Self::F64
            | Self::Address => true,
            Self::Array { elem, .. } => elem.is_fixed(map),
            Self::FixedOption { child } => child.is_fixed(map),
            Self::Newtype { repr, .. } => repr.is_fixed(map),
            Self::Ref { name } => map.get(name.as_str()).is_some_and(|t| t.fixed),
            Self::Str
            | Self::Option { .. }
            | Self::List { .. }
            | Self::Map { .. }
            | Self::Set { .. } => false,
        }
    }

    fn is_fixed_key(&self, map: &BTreeMap<&str, &NamedTypeIr>) -> bool {
        match self {
            Self::U8
            | Self::U16
            | Self::U32
            | Self::U64
            | Self::U128
            | Self::I8
            | Self::I16
            | Self::I32
            | Self::I64
            | Self::I128
            | Self::Bool
            | Self::Address => true,
            Self::Newtype { repr, .. } => repr.is_fixed_key(map),
            Self::Array { elem, .. } => elem.is_fixed_key(map),
            Self::Ref { name } => matches!(
                map.get(name.as_str()).map(|t| &t.kind),
                Some(NamedTypeKindIr::Newtype { repr, .. }) if repr.is_fixed_key(map)
            ),
            _ => false,
        }
    }

    fn is_key(&self, map: &BTreeMap<&str, &NamedTypeIr>) -> bool {
        matches!(self, Self::Str) || self.is_fixed_key(map)
    }

    fn check<'a>(
        &'a self,
        map: &BTreeMap<&'a str, &'a NamedTypeIr>,
        f: &mut impl FnMut(&'a str) -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::Array { len, elem } => {
                req(*len >= 1, "invalid array len")?;
                elem.check(map, f)?;
                req(elem.is_fixed(map), "array elem must be fixed-width")
            }
            Self::Newtype {
                wire_name: w, repr, ..
            } => {
                req(!w.is_empty(), "empty newtype wire_name")?;
                repr.check(map, f)?;
                req(repr.is_fixed(map), "newtype repr must be fixed-width")
            }
            Self::FixedOption { child } => {
                child.check(map, f)?;
                req(child.is_fixed(map), "fixedOption child must be fixed-width")
            }
            Self::List { elem } | Self::Option { child: elem } => elem.check(map, f),
            Self::Set { key } => {
                key.check(map, f)?;
                req(key.is_key(map), "invalid set key type")
            }
            Self::Map { key, val } => {
                key.check(map, f)?;
                req(key.is_key(map), "invalid map key type")?;
                val.check(map, f)
            }
            Self::Ref { name } => f(name),
            _ => Ok(()),
        }
    }
}

/// Parses and validates a schema JSON document.
pub fn load_schema_json(json: &str) -> Result<SchemaIr> {
    let mut doc: SchemaIr = serde_json::from_str(json)
        .map_err(|e| CodegenError::new(format!("invalid schema JSON: {e}")))?;
    let ok = doc.version == SCHEMA_IR_VERSION
        && (1..=MAX_DEPTH).contains(&doc.max_depth)
        && !(doc.accounts.is_empty() && doc.types.is_empty());
    req(ok, "invalid schema JSON")?;

    let (mut map, mut st) = (BTreeMap::new(), BTreeMap::new());
    let (mut ordered, mut syms) = (Vec::new(), BTreeSet::new());
    for t in &doc.types {
        req(map.insert(t.name.as_str(), t).is_none(), "dup type")?;
    }
    for t in &doc.types {
        visit_type(&t.name, &map, &mut st, &mut ordered, &mut syms)?;
    }
    if doc.accounts.len() >= 2 {
        reserve(&mut syms, "AccountsRegistry", ",create:Kit")?;
    }

    let (mut ids, mut discs) = (BTreeSet::new(), BTreeSet::new());
    for a in &doc.accounts {
        validate_ident(&a.name)?;
        let h = &a.discriminator_hex;
        let hex_ok = h.len() == 16 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let live = h != "0000000000000000" && h != "ffffffffffffffff";
        let ov_ok = a
            .discriminator_override
            .is_none_or(|o| format_hex(&o) == *h);
        let floor = HEADER_LEN.checked_add(a.fixed_prefix_len);
        let ok = hex_ok
            && live
            && ov_ok
            && discs.insert(h.as_str())
            && !a.namespace.is_empty()
            && ids.insert((&a.namespace, a.semantic_epoch))
            && floor.is_some_and(|f| a.min_account_len >= f)
            && (1..=doc.max_depth).contains(&u32::from(a.depth));
        req(ok, "invalid account metadata or discriminator")?;
        validate_fields(&a.fields, &map, &mut |r| {
            req(map.contains_key(r), "bad ref")
        })?;
        let p =
            ",Schema,Data,Input,DataArgs,create:Kit,get:DataDecoder,get:DataEncoder,get:DataCodec";
        reserve(&mut syms, &a.name, p)?;
    }
    doc.types = ordered.into_iter().cloned().collect();
    Ok(doc)
}

/// Reads and validates a schema JSON file from disk.
pub fn load_schema_path(path: &Path) -> Result<SchemaIr> {
    load_schema_json(
        &std::fs::read_to_string(path).map_err(|e| CodegenError(format!("read: {e}")))?,
    )
}

fn visit_type<'a>(
    name: &'a str,
    map: &BTreeMap<&'a str, &'a NamedTypeIr>,
    st: &mut BTreeMap<&'a str, u8>,
    out: &mut Vec<&'a NamedTypeIr>,
    syms: &mut BTreeSet<String>,
) -> Result<()> {
    if st.get(name) == Some(&2) {
        return Ok(());
    }
    req(st.get(name) != Some(&1), "cyclic type reference")?;
    let ty = *map
        .get(name)
        .ok_or_else(|| CodegenError::new("unresolved ref"))?;
    st.insert(name, 1);
    let mut on_ref = |r: &'a str| visit_type(r, map, st, out, syms);
    match &ty.kind {
        NamedTypeKindIr::Struct { fields } => {
            req(!ty.fixed || ty.fixed_bytes != Some(0), "zero struct")?;
            validate_fields(fields, map, &mut on_ref)?;
        }
        NamedTypeKindIr::Newtype {
            wire_name: w, repr, ..
        } => {
            let ok = ty.fixed && !w.is_empty() && ty.fixed_bytes != Some(0);
            req(ok, "bad newtype")?;
            repr.check(map, &mut on_ref)?;
            req(repr.is_fixed(map), "newtype repr must be fixed-width")?;
        }
        NamedTypeKindIr::Enum { rule, variants } => {
            let fx = !matches!(rule, EnumRuleIr::Variable);
            let ok = ty.fixed == fx
                && (!fx || ty.fixed_bytes.is_some_and(|b| (1..=128).contains(&b)))
                && (1..=256).contains(&variants.len());
            req(ok, "invalid enum")?;
            let (mut prev, mut ns, mut wns) = (None, BTreeSet::new(), BTreeSet::new());
            for v in variants {
                let ok = prev.is_none_or(|p| v.tag > p)
                    && v.name != "__proto__"
                    && uniq(&mut ns, &mut wns, &v.name, &v.wire_name);
                req(ok, "invalid or duplicate variant")?;
                prev = Some(v.tag);
                req(
                    !(v.payload.is_some() && !v.fields.is_empty()),
                    "variant cannot specify both payload and inline fields",
                )?;
                if !v.fields.is_empty() {
                    validate_fields(&v.fields, map, &mut on_ref)?;
                    req(
                        !v.fields.iter().any(|f| f.name == "__kind"),
                        "inline enum variant field cannot be named `__kind`",
                    )?;
                    if ty.fixed {
                        req(
                            v.fields.iter().all(|f| f.ty.is_fixed(map)),
                            "fixed enum inline variant fields must be fixed-width",
                        )?;
                    }
                }
                if let Some(p) = &v.payload {
                    p.check(map, &mut on_ref)?;
                    if ty.fixed {
                        req(
                            p.is_fixed(map),
                            "fixed enum variant payload must be fixed-width",
                        )?;
                    }
                }
            }
        }
    }
    validate_ident(&ty.name)?;
    reserve(
        syms,
        &ty.name,
        ",Schema,Input,Args,get:Decoder,get:Encoder,get:Codec",
    )?;
    st.insert(name, 2);
    out.push(ty);
    Ok(())
}

pub(crate) fn is_tuple_fields(fields: &[FieldIr]) -> bool {
    fields.iter().enumerate().all(|(i, f)| {
        let s = f.name.as_str();
        (s == "0" && i == 0) || (!s.starts_with('0') && s.parse::<usize>().ok() == Some(i))
    })
}

fn validate_fields<'a>(
    fields: &'a [FieldIr],
    map: &BTreeMap<&'a str, &'a NamedTypeIr>,
    f: &mut impl FnMut(&'a str) -> Result<()>,
) -> Result<()> {
    let ok = (1..=usize::from(u16::MAX)).contains(&fields.len());
    req(ok, "bad field count")?;
    let (mut ns, mut wns, mut idx) = (BTreeSet::new(), BTreeSet::new(), false);
    for fld in fields {
        let ok = fld.name != "__proto__" && uniq(&mut ns, &mut wns, &fld.name, &fld.wire_name);
        req(ok, "bad or duplicate field")?;
        idx |= fld.name == "0"
            || (!fld.name.starts_with('0') && fld.name.parse::<u32>().is_ok_and(|n| n < u32::MAX));
        fld.ty.check(map, f)?;
    }
    let ok = !idx || is_tuple_fields(fields);
    req(ok, "bad tuple fields")
}

fn reserve(syms: &mut BTreeSet<String>, name: &str, spec: &str) -> Result<()> {
    spec.split(',').try_for_each(|pat| {
        let (p, s) = pat.split_once(':').unwrap_or(("", pat));
        req(syms.insert(format!("{p}{name}{s}")), "dup TS symbol")
    })
}

fn validate_ident(name: &str) -> Result<()> {
    const RESERVED: &str = "break case catch class const continue debugger default delete do else enum export extends false finally for function if import in instanceof new null return super switch this throw true try typeof var void while with yield let static implements interface package private protected public as await eval arguments any unknown never object string number boolean bigint symbol undefined keyof unique infer readonly ReturnType Uint8Array b Infer InferInput kitAccount kitRegistry AddressLike PROGRAM_ADDRESS";
    let ok = is_js_ident(name) && !RESERVED.split(' ').any(|r| r == name);
    req(ok, "invalid or reserved TS ident")
}
