//! Procedural macros for [`blubber`](https://docs.rs/blubber/0.8.1/blubber/):
//! [`#[account]`][macro@account], [`#[record]`][macro@record], and [`#[newtype]`][macro@newtype].
//!
//! ```
//! #[blubber_derive::record(fixed)]
//! #[derive(Clone, Copy)]
//! struct Position { x: u64, y: u64 }
//!
//! assert_eq!(<Position as blubber::Fixed>::SIZE, 16);
//! ```

#![forbid(unsafe_code)]

mod enum_gen;
mod newtype_gen;
mod struct_gen;
mod verus_emit;
mod wire_emit;

use std::collections::BTreeSet;

use proc_macro2::{Span, TokenStream};
use quote::ToTokens;
use syn::{
    ext::IdentExt, parse::Parser, punctuated::Punctuated, Attribute, Expr, ExprLit, Fields, Ident,
    Item, Lit, Meta, Token, Type,
};

pub(crate) struct AccountAttrs {
    pub namespace: Option<String>,
    pub semantic_epoch: u32,
    pub discriminator: Option<[u8; 8]>,
    pub verus: bool,
}

pub(crate) struct NewtypeAttrs {
    pub repr: Option<Type>,
    pub epoch: u32,
    pub wire_name: Option<String>,
    pub no_key: bool,
    pub verus: bool,
}

pub(crate) fn extract_docs(attrs: &[Attribute]) -> Vec<String> {
    let mut lines = Vec::new();
    for attr in attrs.iter().filter(|a| a.path().is_ident("doc")) {
        if let Meta::NameValue(nv) = &attr.meta {
            if let Expr::Lit(ExprLit {
                lit: Lit::Str(s), ..
            }) = &nv.value
            {
                for raw in s.value().lines() {
                    lines.push(raw.strip_prefix(' ').unwrap_or(raw).trim_end().to_string());
                }
            }
        }
    }
    while lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

fn library_path() -> syn::Result<TokenStream> {
    match proc_macro_crate::crate_name("blubber") {
        Ok(proc_macro_crate::FoundCrate::Itself) => Ok(quote::quote!(::blubber)),
        Ok(proc_macro_crate::FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, Span::call_site());
            Ok(quote::quote!(::#ident))
        }
        Err(error) => Err(syn::Error::new(Span::call_site(), error)),
    }
}

pub(crate) fn err(t: impl ToTokens, msg: impl std::fmt::Display) -> syn::Error {
    syn::Error::new_spanned(t, msg)
}

pub(crate) fn unraw_name(id: &Ident) -> String {
    id.unraw().to_string()
}

pub(crate) fn to_snake_case(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 4);
    for (i, &c) in cs.iter().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0
                && (cs[i - 1].is_ascii_lowercase()
                    || cs[i - 1].is_ascii_digit()
                    || (cs[i - 1].is_ascii_uppercase()
                        && cs.get(i + 1).is_some_and(char::is_ascii_lowercase)))
            {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

pub(crate) fn retain_non_blubber_fields(fields: &mut Fields) {
    let keep = |a: &Attribute| !a.path().is_ident("blubber");
    match fields {
        Fields::Named(n) => n.named.iter_mut().for_each(|x| x.attrs.retain(keep)),
        Fields::Unnamed(u) => u.unnamed.iter_mut().for_each(|x| x.attrs.retain(keep)),
        Fields::Unit => {}
    }
}

pub(crate) fn split_attrs(attrs: &[Attribute]) -> (Vec<&Attribute>, Vec<&Attribute>) {
    const PASS: [&str; 6] = ["cfg", "cfg_attr", "allow", "warn", "deny", "forbid"];
    (
        attrs
            .iter()
            .filter(|a| PASS.iter().any(|k| a.path().is_ident(k)))
            .collect(),
        attrs.iter().filter(|a| a.path().is_ident("doc")).collect(),
    )
}

pub(crate) fn split_impl_attrs(attrs: &[Attribute]) -> Vec<&Attribute> {
    const PASS: [&str; 5] = ["cfg", "allow", "warn", "deny", "forbid"];
    attrs
        .iter()
        .filter(|a| {
            if PASS.iter().any(|k| a.path().is_ident(k)) {
                return true;
            }
            if a.path().is_ident("cfg_attr") {
                // Keep `cfg_attr` on `impl` blocks only when it does not expand to `derive(...)`.
                return !a.meta.to_token_stream().to_string().contains("derive");
            }
            false
        })
        .collect()
}

pub(crate) fn parse_field_attrs(
    attrs: &[Attribute],
    default: &str,
) -> syn::Result<(String, bool, Option<u32>)> {
    let (mut found, mut force_var, mut var_min_size, mut min_size_span) = (None, false, None, None);
    for a in attrs.iter().filter(|a| a.path().is_ident("blubber")) {
        for m in a.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
            match m {
                Meta::NameValue(nv) if nv.path.is_ident("wire_name") && found.is_none() => {
                    found = Some(parse_str(&nv.value, "wire_name")?);
                }
                Meta::Path(p) if p.is_ident("var") && !force_var => {
                    force_var = true;
                }
                Meta::NameValue(nv) if nv.path.is_ident("min_size") && var_min_size.is_none() => {
                    min_size_span = Some(syn::spanned::Spanned::span(&nv.path));
                    var_min_size = Some(parse_uint::<u32>(&nv.value, "expected u32")?);
                }
                other => {
                    return Err(err(
                        other,
                        "expected `wire_name = \"...\"`, `var`, or `min_size = <u32>`",
                    ))
                }
            }
        }
    }
    if var_min_size.is_some() && !force_var {
        return Err(syn::Error::new(
            min_size_span.unwrap_or_else(Span::call_site),
            "`#[blubber(min_size = ...)]` requires `var`",
        ));
    }
    Ok((
        found.unwrap_or_else(|| default.to_owned()),
        force_var,
        var_min_size,
    ))
}

pub(crate) fn parse_wire_name(attrs: &[Attribute], default: &str) -> syn::Result<String> {
    let mut found = None;
    for a in attrs.iter().filter(|a| a.path().is_ident("blubber")) {
        for m in a.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
            match m {
                Meta::NameValue(nv) if nv.path.is_ident("wire_name") && found.is_none() => {
                    found = Some(parse_str(&nv.value, "wire_name")?);
                }
                other => return Err(err(other, "expected `wire_name = \"...\"`")),
            }
        }
    }
    Ok(found.unwrap_or_else(|| default.to_owned()))
}

pub(crate) fn check_unique_wire_names(items: &[(String, Span)], kind: &str) -> syn::Result<()> {
    let mut seen = BTreeSet::new();
    for (name, span) in items {
        if !seen.insert(name.as_str()) {
            return Err(syn::Error::new(
                *span,
                format!("duplicate {kind} wire_name `{name}`"),
            ));
        }
    }
    Ok(())
}

pub(crate) fn has_repr_u8(attrs: &[Attribute]) -> bool {
    attrs.iter().filter(|a| a.path().is_ident("repr")).any(|a| {
        a.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|ns| {
                ns.iter()
                    .any(|m| matches!(m, Meta::Path(p) if p.is_ident("u8")))
            })
    })
}

pub(crate) fn parse_uint<T: std::str::FromStr>(e: &Expr, msg: &str) -> syn::Result<T>
where
    T::Err: std::fmt::Display,
{
    if let Expr::Lit(ExprLit {
        lit: Lit::Int(i), ..
    }) = e
    {
        if !i.base10_digits().starts_with('-') {
            return i.base10_parse();
        }
    }
    Err(err(e, msg))
}

fn parse_str(e: &Expr, key: &str) -> syn::Result<String> {
    if let Expr::Lit(ExprLit {
        lit: Lit::Str(s), ..
    }) = e
    {
        if !s.value().is_empty() {
            return Ok(s.value());
        }
    }
    Err(err(e, format!("{key} requires a non-empty string")))
}

fn parse_metas(tokens: TokenStream) -> syn::Result<Punctuated<Meta, Token![,]>> {
    Punctuated::<Meta, Token![,]>::parse_terminated.parse2(tokens)
}

fn parse_account_attrs(tokens: TokenStream) -> syn::Result<AccountAttrs> {
    let (mut namespace, mut epoch, mut discriminator, mut verus) = (None, None, None, false);
    for m in parse_metas(tokens)? {
        match m {
            Meta::NameValue(nv) if nv.path.is_ident("namespace") && namespace.is_none() => {
                namespace = Some(parse_str(&nv.value, "namespace")?);
            }
            Meta::NameValue(nv) if nv.path.is_ident("semantic_epoch") && epoch.is_none() => {
                epoch = Some(parse_uint::<u32>(&nv.value, "expected u32")?);
            }
            Meta::NameValue(nv) if nv.path.is_ident("discriminator") && discriminator.is_none() => {
                let Expr::Array(arr) = &nv.value else {
                    return Err(err(&nv.value, "expected [u8; 8]"));
                };
                if arr.elems.len() != 8 {
                    return Err(err(arr, "expected 8 bytes"));
                }
                let mut b = [0u8; 8];
                for (s, e) in b.iter_mut().zip(&arr.elems) {
                    *s = parse_uint::<u8>(e, "expected u8")?;
                }
                if b == [0; 8] || b == [0xFF; 8] {
                    return Err(err(arr, "[0;8]/[0xFF;8] reserved"));
                }
                discriminator = Some(b);
            }
            Meta::Path(p) if p.is_ident("verus") && !verus => {
                verus = true;
            }
            other => {
                return Err(err(
                    other,
                    "expected `namespace`, `semantic_epoch`, `discriminator`, or `verus`",
                ))
            }
        }
    }
    Ok(AccountAttrs {
        namespace,
        semantic_epoch: epoch.unwrap_or(0),
        discriminator,
        verus,
    })
}

fn parse_newtype_attrs(tokens: TokenStream) -> syn::Result<NewtypeAttrs> {
    let (mut repr, mut epoch, mut wire_name, mut no_key, mut verus) =
        (None, None, None, false, false);
    (|inp: syn::parse::ParseStream<'_>| -> syn::Result<()> {
        while !inp.is_empty() {
            let k: Ident = inp.parse()?;
            if k == "repr" && repr.is_none() {
                inp.parse::<Token![=]>()?;
                repr = Some(inp.parse()?);
            } else if k == "epoch" && epoch.is_none() {
                inp.parse::<Token![=]>()?;
                epoch = Some(parse_uint::<u32>(&inp.parse()?, "expected u32")?);
            } else if k == "wire_name" && wire_name.is_none() {
                inp.parse::<Token![=]>()?;
                wire_name = Some(parse_str(&inp.parse()?, "wire_name")?);
            } else if k == "no_key" && !no_key {
                no_key = true;
            } else if k == "verus" && !verus {
                verus = true;
            } else {
                return Err(err(
                    k,
                    "expected `repr`, `epoch`, `wire_name`, `no_key`, or `verus`",
                ));
            }
            if !inp.is_empty() {
                inp.parse::<Token![,]>()?;
            }
        }
        Ok(())
    })
    .parse2(tokens)?;
    Ok(NewtypeAttrs {
        repr,
        epoch: epoch.unwrap_or(0),
        wire_name,
        no_key,
        verus,
    })
}

fn run_macro(f: impl FnOnce(TokenStream) -> syn::Result<TokenStream>) -> proc_macro::TokenStream {
    library_path()
        .and_then(f)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Defines a top-level Blubber account, generating `Name`, `NameInit`, `NamePrefix`, `NameRef`,
/// and `NameMut` plus `Schema`, `Account`, and host-only `EXPORT`.
#[proc_macro_attribute]
pub fn account(
    attributes: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    run_macro(|lib| {
        let opts = parse_account_attrs(attributes.into())?;
        match syn::parse2::<Item>(input.into())? {
            Item::Struct(s) => struct_gen::expand_schema_struct(Some(opts), s, &lib),
            other => Err(err(other, "`#[blubber::account]` requires a named struct")),
        }
    })
}

/// Defines a Blubber record (`#[blubber::record]`, `#[blubber::record(fixed)]`,
/// `#[blubber::record(fixed, verus)]`, or `#[blubber::record(fixed, padded)]`) on a struct or `#[repr(u8)]` enum
/// for nested fields or standalone instruction payloads.
#[proc_macro_attribute]
pub fn record(
    attributes: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    run_macro(|lib| {
        let (mut fixed, mut padded, mut verus) = (false, false, false);
        for m in parse_metas(attributes.into())? {
            match m {
                Meta::Path(p) if p.is_ident("fixed") && !fixed => fixed = true,
                Meta::Path(p) if p.is_ident("padded") && !padded => padded = true,
                Meta::Path(p) if p.is_ident("verus") && !verus => verus = true,
                other => return Err(err(other, "expected `fixed`, `padded`, and/or `verus`")),
            }
        }
        if padded && !fixed {
            return Err(syn::Error::new(
                Span::call_site(),
                "`padded` requires `fixed`",
            ));
        }
        if verus && !fixed {
            return Err(syn::Error::new(
                Span::call_site(),
                "`verus` on `#[blubber::record]` requires `fixed`",
            ));
        }
        match syn::parse2::<Item>(input.into())? {
            Item::Struct(s) if padded => Err(err(s.ident, "`padded` is only valid on fixed enums")),
            Item::Struct(s) if fixed => struct_gen::expand_fixed_record(s, verus, &lib),
            Item::Struct(s) => struct_gen::expand_schema_struct(None, s, &lib),
            Item::Enum(e) if verus => Err(err(
                e.ident,
                "`verus` is only supported on `#[blubber::record(fixed, verus)]` structs",
            )),
            Item::Enum(e) if fixed => enum_gen::expand_fixed_enum(e, padded, &lib),
            Item::Enum(e) => enum_gen::expand_var_enum(e, &lib),
            other => Err(err(other, "`#[blubber::record]` requires a struct or enum")),
        }
    })
}

/// Defines a domain-separated fixed/key newtype
/// (`#[blubber::newtype]`, `#[blubber::newtype(repr = T, epoch = N, wire_name = "...")]`).
#[proc_macro_attribute]
pub fn newtype(
    attributes: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    run_macro(|lib| {
        let opts = parse_newtype_attrs(attributes.into())?;
        match syn::parse2::<Item>(input.into())? {
            Item::Struct(s) => newtype_gen::expand(opts, s, &lib),
            other => Err(err(other, "`#[blubber::newtype]` requires a tuple struct")),
        }
    })
}
