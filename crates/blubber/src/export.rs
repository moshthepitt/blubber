//! Pre-resolved schema JSON exporter (host-only, `alloc`, stripped on Solana SBF).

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
const TYPE_SYMS: &str = ",Schema,Input";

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

#[derive(Default)]
struct Collector {
    syms: BTreeSet<String>,
    by_body: BTreeMap<(&'static str, String), String>,
    resolved: BTreeMap<usize, String>,
    visiting: BTreeSet<usize>,
    ordered: Vec<String>,
}

impl Collector {
    fn fields(&mut self, fs: &[StructFieldDesc]) -> Result<String> {
        if fs.is_empty() {
            return Err(Bad.into());
        }
        let (mut off, mut ord, mut items) = (0u32, 0u32, Vec::with_capacity(fs.len()));
        let (mut seen_n, mut seen_wn) = (BTreeSet::new(), BTreeSet::new());
        for f in fs {
            let wn_eff = if f.wire_name.is_empty() {
                f.name
            } else {
                f.wire_name
            };
            if f.name.is_empty()
                || f.name == "__proto__"
                || !seen_n.insert(f.name)
                || !seen_wn.insert(wn_eff)
            {
                return Err(Bad.into());
            }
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
                let (mut seen_n, mut seen_wn) = (BTreeSet::new(), BTreeSet::new());
                for v in *variants {
                    let wn_eff = if v.wire_name.is_empty() {
                        v.name
                    } else {
                        v.wire_name
                    };
                    if v.name.is_empty()
                        || v.name == "__proto__"
                        || !seen_n.insert(v.name)
                        || !seen_wn.insert(wn_eff)
                    {
                        return Err(Bad.into());
                    }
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

    fn register(&mut self, ptr: usize, raw_base: &'static str, d: &'static W) -> Result<()> {
        if raw_base.is_empty() || !self.visiting.insert(ptr) {
            return Err(Bad.into());
        }
        let base_owned = sanitize_ts_ident(raw_base);
        let base = base_owned.as_str();
        let body = self.body(d);
        self.visiting.remove(&ptr);
        let body = body?;
        let key = (raw_base, body.clone());
        if !self.by_body.contains_key(&key) {
            let ok = |c: &str| {
                is_valid_ts_ident(c)
                    && !is_reserved_ts_ident(c)
                    && syms_free(&self.syms, c, TYPE_SYMS)
            };
            let name = if ok(base) {
                String::from(base)
            } else {
                (2usize..)
                    .map(|n| format!("{base}{n}"))
                    .find(|c| ok(c))
                    .ok_or(Bad)?
            };
            reserve_syms(&mut self.syms, &name, TYPE_SYMS)?;
            self.ordered
                .push(format!("{{ \"name\": {}, {body}", q(&name)));
            self.by_body.insert(key.clone(), name);
        }
        self.resolved.insert(ptr, self.by_body[&key].clone());
        Ok(())
    }
}

/// Exports compiled [`AccountExport`] definitions into canonical schema JSON.
pub fn export_schema_json(accounts: &[AccountExport]) -> Result<String> {
    if accounts.is_empty() {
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
