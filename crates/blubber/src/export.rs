//! Schema JSON exporter for `blubber-codegen` (host-only, `alloc`, omitted on Solana SBF).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;

use blubber_core::{envelope as env, ErrorKind::InvalidSchema as Bad, Result, MAX_DEPTH};

pub use crate::identity::AccountExport;
use crate::identity::{EnumRule, OptionRule, StructFieldDesc, WireDescriptor as W};

/// Current canonical schema JSON format version.
pub const SCHEMA_IR_VERSION: u32 = 3;

fn q(s: &str) -> String {
    const ESC: [&str; 7] = ["\\\"", "\\\\", "\\n", "\\r", "\\t", "\\b", "\\f"];
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if let Some(i) = "\"\\\n\r\t\x08\x0c".find(c) {
            out.push_str(ESC[i]);
        } else if (c as u32) < 0x20 {
            let _ = write!(out, "\\u{:04x}", c as u32);
        } else {
            out.push(c);
        }
    }
    out.push('"');
    out
}

const RESERVED_TS_IDENTS: &str = "break case catch class const continue debugger default delete do else enum export extends false finally for function if import in instanceof new null return super switch this throw true try typeof var void while with yield let static implements interface package private protected public as await eval arguments any unknown never object string number boolean bigint symbol undefined keyof unique infer readonly ReturnType Uint8Array b Infer InferInput kitAccount kitRegistry AddressLike PROGRAM_ADDRESS";

const ACCOUNT_SYMS: &str =
    ",Schema,Data,Input,DataArgs,create:Kit,get:DataDecoder,get:DataEncoder,get:DataCodec";
const TYPE_SYMS: &str = ",Schema,Input,Args,get:Decoder,get:Encoder,get:Codec";

fn is_reserved_ts_ident(s: &str) -> bool {
    RESERVED_TS_IDENTS.split(' ').any(|r| r == s)
}

fn syms_free(syms: &BTreeSet<String>, name: &str, spec: &str) -> bool {
    spec.split(',').all(|pat| {
        let (p, s) = pat.split_once(':').unwrap_or(("", pat));
        !syms.contains(&format!("{p}{name}{s}"))
    })
}

fn reserve_syms(syms: &mut BTreeSet<String>, name: &str, spec: &str) -> Result<()> {
    if !is_valid_ts_ident(name) || is_reserved_ts_ident(name) || !syms_free(syms, name, spec) {
        return Err(Bad.into());
    }
    for pat in spec.split(',') {
        let (p, s) = pat.split_once(':').unwrap_or(("", pat));
        syms.insert(format!("{p}{name}{s}"));
    }
    Ok(())
}

fn is_fixed_key(d: &W) -> bool {
    match d {
        W::Unsigned(_) | W::Signed(_) | W::Bool | W::Address => true,
        W::Newtype { repr, .. } | W::Array { elem: repr, .. } => is_fixed_key(repr),
        _ => false,
    }
}

fn is_valid_key(d: &W) -> bool {
    matches!(d, W::Str) || is_fixed_key(d)
}

fn req_pos_width(d: &W, rem_depth: u8) -> Result<u32> {
    try_fixed_width(d, rem_depth)?.ok_or_else(|| Bad.into())
}

fn try_fixed_width(d: &W, rem_depth: u8) -> Result<Option<u32>> {
    if rem_depth == 0 {
        return Err(Bad.into());
    }
    let next = rem_depth - 1;
    match d {
        W::Unsigned(w) | W::Signed(w) => {
            if matches!(*w, 1 | 2 | 4 | 8 | 16) {
                Ok(Some(u32::from(*w)))
            } else {
                Err(Bad.into())
            }
        }
        W::Bool => Ok(Some(1)),
        W::Address => Ok(Some(32)),
        W::F32 => Ok(Some(4)),
        W::F64 => Ok(Some(8)),
        W::Str => Ok(None),
        W::Option {
            rule: OptionRule::Variable,
            child,
        } => {
            try_fixed_width(child, next)?;
            Ok(None)
        }
        W::Option {
            rule: OptionRule::Fixed,
            child,
        } => Ok(Some(req_pos_width(child, next)?.checked_add(1).ok_or(Bad)?)),
        W::List { elem } => {
            try_fixed_width(elem, next)?;
            Ok(None)
        }
        W::Map { key, val } => {
            try_fixed_width(key, next)?;
            if !is_valid_key(key) {
                return Err(Bad.into());
            }
            try_fixed_width(val, next)?;
            Ok(None)
        }
        W::Set { key } => {
            try_fixed_width(key, next)?;
            if !is_valid_key(key) {
                return Err(Bad.into());
            }
            Ok(None)
        }
        W::Array { len, elem } => {
            if *len == 0 {
                return Err(Bad.into());
            }
            Ok(Some(
                len.checked_mul(req_pos_width(elem, next)?).ok_or(Bad)?,
            ))
        }
        W::Newtype { repr, .. } => Ok(Some(req_pos_width(repr, next)?)),
        W::Struct {
            fixed_bytes,
            fields,
            ..
        } => {
            if fields.is_empty() || u16::try_from(fields.len()).is_err() {
                return Err(Bad.into());
            }
            let (mut sum, mut all_fixed) = (0u32, true);
            for f in *fields {
                match try_fixed_width(f.desc, next)? {
                    Some(w) => sum = sum.checked_add(w).ok_or(Bad)?,
                    None => all_fixed = false,
                }
            }
            if sum != *fixed_bytes {
                return Err(Bad.into());
            }
            Ok(all_fixed.then_some(sum))
        }
        W::Enum { rule, variants, .. } => {
            if variants.is_empty() {
                return Err(Bad.into());
            }
            let (mut prev, mut lo, mut hi) = (None::<u8>, u32::MAX, 0u32);
            for v in *variants {
                if prev.is_some_and(|p| v.tag <= p) {
                    return Err(Bad.into());
                }
                prev = Some(v.tag);
                if matches!(rule, EnumRule::Variable) {
                    if let Some(p) = v.payload {
                        try_fixed_width(p, next)?;
                    }
                } else {
                    let w = match v.payload {
                        Some(p) => req_pos_width(p, next)?,
                        None => 0,
                    };
                    lo = lo.min(w);
                    hi = hi.max(w);
                }
            }
            match rule {
                EnumRule::Variable => Ok(None),
                EnumRule::EqualFixed | EnumRule::PaddedFixed
                    if (lo == hi) == matches!(rule, EnumRule::EqualFixed) =>
                {
                    let total = hi.checked_add(1).ok_or(Bad)?;
                    if total > 128 {
                        return Err(Bad.into());
                    }
                    Ok(Some(total))
                }
                _ => Err(Bad.into()),
            }
        }
    }
}

fn check_unique_item(
    seen_n: &mut BTreeSet<&'static str>,
    seen_wn: &mut BTreeSet<&'static str>,
    name: &'static str,
    wire_name: &'static str,
    forbid_kind: bool,
) -> Result<()> {
    let wn_eff = if wire_name.is_empty() {
        name
    } else {
        wire_name
    };
    if name.is_empty()
        || name == "__proto__"
        || (forbid_kind && name == "__kind")
        || !seen_n.insert(name)
        || !seen_wn.insert(wn_eff)
    {
        return Err(Bad.into());
    }
    Ok(())
}

#[derive(Default)]
struct Collector {
    syms: BTreeSet<String>,
    by_body: BTreeMap<(&'static str, String), String>,
    resolved: BTreeMap<usize, String>,
    ordered: Vec<String>,
}

impl Collector {
    fn fields(&mut self, fs: &[StructFieldDesc], forbid_kind: bool) -> Result<String> {
        let (mut off, mut ord, mut items) = (0u32, 0u32, Vec::with_capacity(fs.len()));
        let (mut seen_n, mut seen_wn) = (BTreeSet::new(), BTreeSet::new());
        for f in fs {
            check_unique_item(&mut seen_n, &mut seen_wn, f.name, f.wire_name, forbid_kind)?;
            let pos = if let Some(n) = try_fixed_width(f.desc, MAX_DEPTH as u8)? {
                let s = format!("\"fixed_offset\": {off}");
                off = off.checked_add(n).ok_or(Bad)?;
                s
            } else {
                ord += 1;
                format!("\"var_ordinal\": {}", ord - 1)
            };
            let (n, wn, ty) = (q(f.name), q(f.wire_name), self.ty(f.desc)?);
            let s = format!("{{ \"name\": {n}, \"wire_name\": {wn}, {pos}, \"ty\": {ty} }}");
            items.push(s);
        }
        Ok(format!("[{}]", items.join(", ")))
    }

    fn ty(&mut self, d: &'static W) -> Result<String> {
        Ok(match d {
            W::Bool => "{ \"kind\": \"bool\" }".into(),
            W::Address => "{ \"kind\": \"address\" }".into(),
            W::Str => "{ \"kind\": \"str\" }".into(),
            W::F32 => "{ \"kind\": \"f32\" }".into(),
            W::F64 => "{ \"kind\": \"f64\" }".into(),
            W::Unsigned(n) | W::Signed(n) if matches!(*n, 1 | 2 | 4 | 8 | 16) => {
                let p = ['i', 'u'][usize::from(matches!(d, W::Unsigned(_)))];
                format!("{{ \"kind\": \"{p}{}\" }}", u16::from(*n) * 8)
            }
            W::Option { rule: r, child: c } => {
                let k = ["fixedOption", "option"][usize::from(matches!(r, OptionRule::Variable))];
                format!("{{ \"kind\": \"{k}\", \"child\": {} }}", self.ty(c)?)
            }
            W::List { elem } => {
                let et = self.ty(elem)?;
                format!("{{ \"kind\": \"list\", \"elem\": {et} }}")
            }
            W::Array { len, elem } if *len > 0 => {
                let e = self.ty(elem)?;
                format!("{{ \"kind\": \"array\", \"len\": {len}, \"elem\": {e} }}")
            }
            W::Map { key, val } => {
                let kt = self.ty(key)?;
                let vt = self.ty(val)?;
                format!("{{ \"kind\": \"map\", \"key\": {kt}, \"val\": {vt} }}")
            }
            W::Set { key } => {
                let kt = self.ty(key)?;
                format!("{{ \"kind\": \"set\", \"key\": {kt} }}")
            }
            W::Struct { name: n, .. }
            | W::Enum { name: n, .. }
            | W::Newtype { wire_name: n, .. } => {
                let ptr = (d as *const W) as usize;
                if !self.resolved.contains_key(&ptr) {
                    self.register(ptr, n, d, false)?;
                }
                let r = q(&self.resolved[&ptr]);
                format!("{{ \"kind\": \"ref\", \"name\": {r} }}")
            }
            _ => return Err(Bad.into()),
        })
    }

    fn body(&mut self, d: &'static W) -> Result<String> {
        Ok(match d {
            W::Struct {
                fixed_bytes,
                fields,
                ..
            } => {
                let fx = try_fixed_width(d, MAX_DEPTH as u8)?.is_some();
                let fl = self.fields(fields, false)?;
                format!("\"fixed\": {fx}, \"fixed_bytes\": {fixed_bytes}, \"kind\": {{ \"type\": \"struct\", \"fields\": {fl} }} }}")
            }
            W::Newtype {
                wire_name,
                epoch,
                repr,
            } => {
                let w = req_pos_width(repr, MAX_DEPTH as u8)?;
                let (rt, qn) = (self.ty(repr)?, q(wire_name));
                format!("\"fixed\": true, \"fixed_bytes\": {w}, \"kind\": {{ \"type\": \"newtype\", \"wire_name\": {qn}, \"epoch\": {epoch}, \"repr\": {rt} }} }}")
            }
            W::Enum { rule, variants, .. } => {
                let (fx, rs) = match rule {
                    EnumRule::Variable => (false, "variable"),
                    EnumRule::EqualFixed => (true, "equalFixed"),
                    EnumRule::PaddedFixed => (true, "paddedFixed"),
                };
                let fb = try_fixed_width(d, MAX_DEPTH as u8)?
                    .map_or(String::new(), |b| format!("\"fixed_bytes\": {b}, "));
                let mut vs = Vec::with_capacity(variants.len());
                let (mut seen_n, mut seen_wn) = (BTreeSet::new(), BTreeSet::new());
                for v in *variants {
                    check_unique_item(&mut seen_n, &mut seen_wn, v.name, v.wire_name, false)?;
                    let (n, wn, t) = (q(v.name), q(v.wire_name), v.tag);
                    let s = if let Some(W::Struct {
                        name: "", fields, ..
                    }) = v.payload
                    {
                        let fl = self.fields(fields, true)?;
                        format!(
                            "{{ \"name\": {n}, \"wire_name\": {wn}, \"tag\": {t}, \"payload\": null, \"fields\": {fl} }}"
                        )
                    } else {
                        let p = v.payload.map_or(Ok(String::from("null")), |p| self.ty(p))?;
                        format!(
                            "{{ \"name\": {n}, \"wire_name\": {wn}, \"tag\": {t}, \"payload\": {p} }}"
                        )
                    };
                    vs.push(s);
                }
                format!("\"fixed\": {fx}, {fb}\"kind\": {{ \"type\": \"enum\", \"rule\": \"{rs}\", \"variants\": [{}] }} }}", vs.join(", "))
            }
            _ => return Err(Bad.into()),
        })
    }

    fn register(
        &mut self,
        ptr: usize,
        raw_base: &'static str,
        d: &'static W,
        strict_name: bool,
    ) -> Result<()> {
        if raw_base.is_empty() {
            return Err(Bad.into());
        }
        let base_owned = sanitize_ts_ident(raw_base);
        let base = base_owned.as_str();
        if let Some(existing) = self.resolved.get(&ptr) {
            if strict_name && existing != base {
                return Err(Bad.into());
            }
            return Ok(());
        }
        let body = self.body(d)?;
        let key = (raw_base, body.clone());
        let name = if let Some(existing) = self.by_body.get(&key) {
            if strict_name && existing != base {
                return Err(Bad.into());
            }
            existing.clone()
        } else {
            let ok = |c: &str| {
                is_valid_ts_ident(c)
                    && !is_reserved_ts_ident(c)
                    && syms_free(&self.syms, c, TYPE_SYMS)
            };
            let name = if ok(base) {
                String::from(base)
            } else if strict_name {
                return Err(Bad.into());
            } else {
                (2usize..)
                    .map(|n| format!("{base}{n}"))
                    .find(|c| ok(c))
                    .ok_or(Bad)?
            };
            reserve_syms(&mut self.syms, &name, TYPE_SYMS)?;
            self.ordered
                .push(format!("{{ \"name\": {}, {body}", q(&name)));
            self.by_body.insert(key, name.clone());
            name
        };
        self.resolved.insert(ptr, name);
        Ok(())
    }
}

/// Exports compiled [`AccountExport`] definitions into canonical schema JSON.
pub fn export_schema_json(accounts: &[AccountExport]) -> Result<String> {
    export_schema_json_with_types(accounts, &[])
}

/// Exports accounts alongside standalone types (such as `#[blubber::record]` instruction enums,
/// structs, or newtypes) as schema JSON for `blubber-codegen`.
///
/// Pass an empty `accounts` slice to export standalone types only.
pub fn export_schema_json_with_types(
    accounts: &[AccountExport],
    types: &[&'static W],
) -> Result<String> {
    if accounts.is_empty() && types.is_empty() {
        return Err(Bad.into());
    }
    let (mut seen_id, mut seen_d, mut counts) = (BTreeSet::new(), BTreeSet::new(), BTreeMap::new());
    for a in accounts {
        let floor = env::HEADER_LEN.checked_add(a.fixed_prefix_len);
        let ov_ok = a
            .discriminator_override
            .is_none_or(|o| o == a.discriminator);
        let ok = !a.namespace.is_empty()
            && !a.name.is_empty()
            && a.discriminator != env::UNINIT_DISCRIMINATOR
            && a.discriminator != env::TOMBSTONE_DISCRIMINATOR
            && ov_ok
            && floor.is_some_and(|f| a.min_account_len >= f)
            && (1..=MAX_DEPTH).contains(&usize::from(a.depth))
            && seen_id.insert((a.namespace, a.semantic_epoch))
            && seen_d.insert(a.discriminator);
        if !ok {
            return Err(Bad.into());
        }
        *counts.entry(a.name).or_insert(0usize) += 1;
    }
    let to_cand = |a: &AccountExport| match counts[a.name] {
        1 => String::from(a.name),
        _ => namespace_to_pascal_ident(a.namespace, a.name),
    };
    let cands: Vec<String> = accounts.iter().map(to_cand).collect();
    let mut col = Collector::default();
    let (mut rnames, reg) = (Vec::with_capacity(accounts.len()), accounts.len() >= 2);
    if reg {
        reserve_syms(&mut col.syms, "AccountsRegistry", ",create:Kit")?;
    }
    for (a, cand) in accounts.iter().zip(&cands) {
        let name = match cands.iter().filter(|x| *x == cand).count() {
            1 => cand.clone(),
            _ => format!("{cand}Epoch{}", a.semantic_epoch),
        };
        reserve_syms(&mut col.syms, &name, ACCOUNT_SYMS)?;
        rnames.push(name);
    }
    let mut rendered = Vec::with_capacity(accounts.len());
    for (a, name) in accounts.iter().zip(&rnames) {
        let W::Struct { fields, .. } = a.descriptor else {
            return Err(Bad.into());
        };
        try_fixed_width(a.descriptor, MAX_DEPTH as u8)?;
        let ov = a.discriminator_override.map_or(String::new(), |d| {
            let s = d.map(|b| format!("{b}")).join(", ");
            format!("\"discriminator_override\": [{s}], ")
        });
        let ds: Vec<_> = a.docs.iter().map(|s| q(s)).collect();
        let docs = if ds.is_empty() {
            String::new()
        } else {
            format!("\"docs\": [{}], ", ds.join(", "))
        };
        let (n, ns, fl) = (q(name), q(a.namespace), col.fields(fields, false)?);
        let dh = q(&format_hex(&a.discriminator));
        rendered.push(format!("{{ \"name\": {n}, \"namespace\": {ns}, \"semantic_epoch\": {}, {ov}\"discriminator_hex\": {dh}, \"fixed_prefix_len\": {}, \"min_account_len\": {}, \"depth\": {}, {docs}\"fields\": {fl} }}", a.semantic_epoch, a.fixed_prefix_len, a.min_account_len, a.depth));
    }
    for &d in types {
        let raw_base = match d {
            W::Struct { name, .. }
            | W::Enum { name, .. }
            | W::Newtype {
                wire_name: name, ..
            } => *name,
            _ => return Err(Bad.into()),
        };
        try_fixed_width(d, MAX_DEPTH as u8)?;
        col.register((d as *const W) as usize, raw_base, d, true)?;
    }
    let (ts, ac) = (col.ordered.join(", "), rendered.join(", "));
    Ok(format!("{{\n  \"version\": {SCHEMA_IR_VERSION}, \"max_depth\": {MAX_DEPTH}, \"types\": [{ts}], \"accounts\": [{ac}]\n}}\n"))
}

fn is_valid_ts_ident(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn pascal_ident(raw: &str, empty_fallback: &str, digit_prefix: &str) -> String {
    let mut out = String::new();
    for part in raw.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut ch = part.chars();
        if let Some(f) = ch.next() {
            out.push(f.to_ascii_uppercase());
            out.push_str(ch.as_str());
        }
    }
    match out.as_bytes().first() {
        None => String::from(empty_fallback),
        Some(b) if b.is_ascii_digit() => format!("{digit_prefix}{out}"),
        _ => out,
    }
}

fn sanitize_ts_ident(raw: &str) -> String {
    if is_valid_ts_ident(raw) {
        return String::from(raw);
    }
    pascal_ident(raw, "Type", "Type")
}

/// Converts an account namespace into a PascalCase TypeScript identifier.
pub fn namespace_to_pascal_ident(namespace: &str, fallback: &str) -> String {
    pascal_ident(namespace, fallback, "Account")
}

/// Formats a byte slice as lowercase hexadecimal.
pub fn format_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
