//! Pre-resolved schema JSON exporter (host-only, `alloc`, stripped on Solana SBF).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;

use blubber_core::{envelope as env, ErrorKind::InvalidSchema as Bad, Result, MAX_DEPTH};

pub use crate::identity::AccountExport;
use crate::identity::{
    EnumRule, ListRule, MapRule, OptionRule, StructFieldDesc, WireDescriptor as W,
};

/// Current canonical schema JSON format version.
pub const SCHEMA_IR_VERSION: u32 = 2;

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

#[derive(Default)]
struct Collector {
    reserved: BTreeSet<String>,
    reg: bool,
    by_body: BTreeMap<(&'static str, String), String>,
    used: BTreeSet<String>,
    resolved: BTreeMap<usize, String>,
    visiting: BTreeSet<usize>,
    ordered: Vec<String>,
}

impl Collector {
    fn fields(&mut self, fs: &[StructFieldDesc]) -> Result<String> {
        let (mut off, mut ord, mut items) = (0u32, 0u32, Vec::with_capacity(fs.len()));
        for f in fs {
            let pos = if let Some(n) = f.desc.fixed_width() {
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
            W::List {
                rule,
                block_size,
                elem,
            } => {
                let et = self.ty(elem)?;
                if matches!(rule, ListRule::Flat) {
                    format!("{{ \"kind\": \"flatList\", \"elem\": {et} }}")
                } else {
                    format!("{{ \"kind\": \"chunkedList\", \"block_size\": {block_size}, \"elem\": {et} }}")
                }
            }
            W::Array { len, elem } if *len > 0 => {
                let e = self.ty(elem)?;
                format!("{{ \"kind\": \"array\", \"len\": {len}, \"elem\": {e} }}")
            }
            W::Map {
                rule,
                page_size,
                key,
                val,
            } => {
                let (kind, paged) = match (rule, val) {
                    (MapRule::FlatMap, Some(_)) => ("flatMap", false),
                    (MapRule::PagedMap, Some(_)) => ("pagedMap", true),
                    (MapRule::FlatSet, None) => ("flatSet", false),
                    (MapRule::PagedSet, None) => ("pagedSet", true),
                    _ => return Err(Bad.into()),
                };
                let p = if paged {
                    format!("\"page_size\": {page_size}, ")
                } else {
                    String::new()
                };
                let kt = self.ty(key)?;
                let vt = match val {
                    Some(t) => format!(", \"val\": {}", self.ty(t)?),
                    None => String::new(),
                };
                format!("{{ \"kind\": \"{kind}\", {p}\"key\": {kt}{vt} }}")
            }
            W::Struct { name: n, .. }
            | W::Enum { name: n, .. }
            | W::Newtype { wire_name: n, .. } => {
                let ptr = (d as *const W) as usize;
                if !self.resolved.contains_key(&ptr) {
                    self.register(ptr, n, d)?;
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
                let fx = fields.iter().all(|f| f.desc.fixed_width().is_some());
                let fl = self.fields(fields)?;
                format!("\"fixed\": {fx}, \"fixed_bytes\": {fixed_bytes}, \"kind\": {{ \"type\": \"struct\", \"fields\": {fl} }} }}")
            }
            W::Newtype {
                wire_name,
                epoch,
                repr,
            } => {
                let (w, rt, qn) = (repr.fixed_width().ok_or(Bad)?, self.ty(repr)?, q(wire_name));
                format!("\"fixed\": true, \"fixed_bytes\": {w}, \"kind\": {{ \"type\": \"newtype\", \"wire_name\": {qn}, \"epoch\": {epoch}, \"repr\": {rt} }} }}")
            }
            W::Enum { rule, variants, .. } => {
                let (fx, rs) = match rule {
                    EnumRule::Variable => (false, "variable"),
                    EnumRule::EqualFixed => (true, "equalFixed"),
                    EnumRule::PaddedFixed => (true, "paddedFixed"),
                };
                let fb = d
                    .fixed_width()
                    .map_or(String::new(), |b| format!("\"fixed_bytes\": {b}, "));
                let mut vs = Vec::with_capacity(variants.len());
                for v in *variants {
                    let p = v.payload.map_or(Ok(String::from("null")), |p| self.ty(p))?;
                    let (n, wn, t) = (q(v.name), q(v.wire_name), v.tag);
                    let s = format!(
                        "{{ \"name\": {n}, \"wire_name\": {wn}, \"tag\": {t}, \"payload\": {p} }}"
                    );
                    vs.push(s);
                }
                format!("\"fixed\": {fx}, {fb}\"kind\": {{ \"type\": \"enum\", \"rule\": \"{rs}\", \"variants\": [{}] }} }}", vs.join(", "))
            }
            _ => return Err(Bad.into()),
        })
    }

    fn register(&mut self, ptr: usize, base: &'static str, d: &'static W) -> Result<()> {
        if base.is_empty() || !self.visiting.insert(ptr) {
            return Err(Bad.into());
        }
        let body = self.body(d);
        self.visiting.remove(&ptr);
        let body = body?;
        let key = (base, body.clone());
        if !self.by_body.contains_key(&key) {
            let clash =
                |n: &str| self.reserved.contains(n) || (self.reg && n == "AccountsRegistry");
            let name = if !self.used.contains(base) {
                if clash(base) {
                    return Err(Bad.into());
                }
                String::from(base)
            } else {
                (2usize..)
                    .map(|n| format!("{base}{n}"))
                    .find(|c| !self.used.contains(c) && !clash(c))
                    .ok_or(Bad)?
            };
            self.ordered
                .push(format!("{{ \"name\": {}, {body}", q(&name)));
            self.used.insert(name.clone());
            self.by_body.insert(key.clone(), name);
        }
        self.resolved.insert(ptr, self.by_body[&key].clone());
        Ok(())
    }
}

/// Exports compiled [`AccountExport`] definitions into canonical schema JSON.
pub fn export_schema_json(accounts: &[AccountExport]) -> Result<String> {
    let (mut seen_id, mut seen_d, mut counts) = (BTreeSet::new(), BTreeSet::new(), BTreeMap::new());
    for a in accounts {
        let ok = !a.namespace.is_empty()
            && !a.name.is_empty()
            && a.discriminator != env::UNINIT_DISCRIMINATOR
            && a.discriminator != env::TOMBSTONE_DISCRIMINATOR
            && a.min_account_len >= env::HEADER_LEN
            && usize::from(a.depth) <= MAX_DEPTH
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
    col.reg = reg;
    for (a, cand) in accounts.iter().zip(&cands) {
        let name = match cands.iter().filter(|x| *x == cand).count() {
            1 => cand.clone(),
            _ => format!("{cand}Epoch{}", a.semantic_epoch),
        };
        if (reg && name == "AccountsRegistry") || !col.reserved.insert(name.clone()) {
            return Err(Bad.into());
        }
        rnames.push(name);
    }
    let mut rendered = Vec::with_capacity(accounts.len());
    for (a, name) in accounts.iter().zip(&rnames) {
        let W::Struct { fields, .. } = a.descriptor else {
            return Err(Bad.into());
        };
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
        let (n, ns, fl) = (q(name), q(a.namespace), col.fields(fields)?);
        let dh = q(&format_hex(&a.discriminator));
        rendered.push(format!("{{ \"name\": {n}, \"namespace\": {ns}, \"semantic_epoch\": {}, {ov}\"discriminator_hex\": {dh}, \"fixed_prefix_len\": {}, \"min_account_len\": {}, \"depth\": {}, {docs}\"fields\": {fl} }}", a.semantic_epoch, a.fixed_prefix_len, a.min_account_len, a.depth));
    }
    let (ts, ac) = (col.ordered.join(", "), rendered.join(", "));
    Ok(format!("{{\n  \"version\": {SCHEMA_IR_VERSION}, \"max_depth\": {MAX_DEPTH}, \"types\": [{ts}], \"accounts\": [{ac}]\n}}\n"))
}

/// Converts an account namespace into a PascalCase TypeScript identifier.
pub fn namespace_to_pascal_ident(namespace: &str, fallback: &str) -> String {
    let mut out = String::new();
    for part in namespace.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut ch = part.chars();
        if let Some(f) = ch.next() {
            out.push(f.to_ascii_uppercase());
            out.push_str(ch.as_str());
        }
    }
    match out.as_bytes().first() {
        None => String::from(fallback),
        Some(b) if b.is_ascii_digit() => format!("Account{out}"),
        _ => out,
    }
}

/// Formats a byte slice as lowercase hexadecimal.
pub fn format_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
