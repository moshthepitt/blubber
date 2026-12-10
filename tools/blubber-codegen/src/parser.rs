//! `syn`-based Rust frontend translating `#[blubber::schema]` and
//! `#[derive(blubber::Fixed)]` definitions into a validated [`SchemaDocument`].
//!
//! Attribute parsing and structural validation intentionally mirror
//! `crates/blubber-derive/src/{schema.rs,enums.rs,fixed.rs}` so unsupported or
//! ambiguous constructs fail loudly instead of emitting guessed wire layouts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use syn::{
    punctuated::Punctuated, Attribute, Expr, Fields, GenericArgument, Item, ItemEnum, ItemMod,
    ItemStruct, ItemType, Lit, Meta, PathArguments, Token, Type,
};

use crate::ir::{
    format_hex, AccountDef, CodegenError, FieldDef, NamedType, NamedTypeKind, Result,
    SchemaDocument, SchemaType, TypeEnv, VariantDef, VariantPayload, SCHEMA_IR_VERSION,
};

/// Parse one or more Rust source strings into a validated [`SchemaDocument`].
pub fn parse_sources(sources: &[&str]) -> Result<SchemaDocument> {
    let mut parsed_files = Vec::with_capacity(sources.len());
    for (idx, src) in sources.iter().enumerate() {
        let file = syn::parse_file(src)
            .map_err(|e| CodegenError::new(format!("Rust syntax error in input #{idx}: {e}")))?;
        parsed_files.push(file);
    }
    build_document(&parsed_files)
}

/// Parse one or more `.rs` file or directory paths (walking directories in
/// deterministic sorted order) into a validated [`SchemaDocument`].
pub fn parse_paths(paths: &[PathBuf]) -> Result<SchemaDocument> {
    let mut rs_files = Vec::new();
    for path in paths {
        collect_rs_files(path, &mut rs_files)?;
    }
    rs_files.sort();
    rs_files.dedup();
    if rs_files.is_empty() {
        return Err(CodegenError::new("no .rs files found in input paths"));
    }
    let mut parsed = Vec::with_capacity(rs_files.len());
    for file_path in rs_files {
        let src = fs::read_to_string(&file_path).map_err(|e| {
            CodegenError::new(format!("failed to read `{}`: {e}", file_path.display()))
        })?;
        let file = syn::parse_file(&src).map_err(|e| {
            CodegenError::new(format!(
                "Rust syntax error in `{}`: {e}",
                file_path.display()
            ))
        })?;
        parsed.push(file);
    }
    build_document(&parsed)
}

fn collect_rs_files(path: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if path.is_file() {
        if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path.to_path_buf());
        }
        return Ok(());
    }
    if path.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(path)
            .map_err(|e| {
                CodegenError::new(format!(
                    "failed to read directory `{}`: {e}",
                    path.display()
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| CodegenError::new(format!("failed to list `{}`: {e}", path.display())))?
            .into_iter()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for entry in entries {
            let name = entry.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, "target" | ".git" | "node_modules") {
                continue;
            }
            collect_rs_files(&entry, out)?;
        }
        return Ok(());
    }
    Err(CodegenError::new(format!(
        "input path does not exist: `{}`",
        path.display()
    )))
}

struct PendingAccount {
    name: String,
    namespace: String,
    semantic_epoch: u32,
    discriminator_override: Option<[u8; 8]>,
    docs: Vec<String>,
    fields: Vec<FieldDef>,
}

fn build_document(files: &[syn::File]) -> Result<SchemaDocument> {
    // Pass 1: collect local type aliases so field parsing can expand them cleanly.
    let mut aliases = BTreeMap::new();
    for file in files {
        collect_aliases(&file.items, &mut aliases);
    }

    // Pass 2: parse all Blubber structs, enums, and accounts.
    let mut named_types = Vec::new();
    let mut pending_accounts = Vec::new();
    for file in files {
        collect_items(
            &file.items,
            &aliases,
            &mut named_types,
            &mut pending_accounts,
        )?;
    }

    // Pass 3: validate all types and order them topologically.
    let env = TypeEnv::new(&named_types)?;
    let ordered_refs = env.topo_order()?;
    for ty in &ordered_refs {
        let _ = env.named_metrics(ty)?;
    }
    let ordered_types: Vec<NamedType> = ordered_refs.into_iter().cloned().collect();

    // Pass 4: compute authoritative contracts (discriminator + min_account_len + fixed_prefix_len).
    let mut seen_accounts = BTreeSet::new();
    let mut accounts = Vec::with_capacity(pending_accounts.len());
    for acct in pending_accounts {
        if !seen_accounts.insert(acct.name.clone()) {
            return Err(CodegenError::new(format!(
                "duplicate Blubber account definition `{}`",
                acct.name
            )));
        }
        let (disc, min_account_len, fixed_prefix_len) = env.compute_account_contract(
            &acct.name,
            &acct.namespace,
            acct.semantic_epoch,
            acct.discriminator_override,
            &acct.fields,
        )?;
        accounts.push(AccountDef {
            name: acct.name,
            namespace: acct.namespace,
            semantic_epoch: acct.semantic_epoch,
            discriminator_override: acct.discriminator_override,
            discriminator_hex: format_hex(&disc),
            min_account_len,
            fixed_prefix_len,
            docs: acct.docs,
            fields: acct.fields,
        });
    }

    Ok(SchemaDocument {
        version: SCHEMA_IR_VERSION,
        types: ordered_types,
        accounts,
    })
}

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<Meta>()
                .is_ok_and(|meta| matches!(meta, Meta::Path(p) if p.is_ident("test")))
    })
}

fn collect_aliases(items: &[Item], aliases: &mut BTreeMap<String, Type>) {
    for item in items {
        match item {
            Item::Type(ItemType {
                attrs,
                ident,
                generics,
                ty,
                ..
            }) if !is_cfg_test(attrs) && generics.params.is_empty() => {
                aliases.insert(ident.to_string(), (**ty).clone());
            }
            Item::Mod(ItemMod {
                attrs,
                content: Some((_, inner)),
                ..
            }) if !is_cfg_test(attrs) => collect_aliases(inner, aliases),
            _ => {}
        }
    }
}

fn collect_items(
    items: &[Item],
    aliases: &BTreeMap<String, Type>,
    named_types: &mut Vec<NamedType>,
    accounts: &mut Vec<PendingAccount>,
) -> Result<()> {
    for item in items {
        match item {
            Item::Struct(s) if !is_cfg_test(&s.attrs) => {
                parse_struct(s, aliases, named_types, accounts)?
            }
            Item::Enum(e) if !is_cfg_test(&e.attrs) => parse_enum(e, aliases, named_types)?,
            Item::Mod(ItemMod {
                attrs,
                content: Some((_, inner)),
                ..
            }) if !is_cfg_test(attrs) => collect_items(inner, aliases, named_types, accounts)?,
            _ => {}
        }
    }
    Ok(())
}

#[derive(Default)]
struct SchemaAttrOptions {
    account: bool,
    namespace: Option<String>,
    semantic_epoch: Option<u32>,
    discriminator: Option<[u8; 8]>,
}

fn find_schema_attr(attrs: &[Attribute]) -> Result<Option<SchemaAttrOptions>> {
    let mut found = None;
    for attr in attrs {
        if !is_blubber_schema_attr(attr.path()) {
            continue;
        }
        if found.is_some() {
            return Err(CodegenError::new("duplicate #[blubber::schema] attribute"));
        }
        let mut opts = SchemaAttrOptions::default();
        if let Meta::List(list) = &attr.meta {
            let metas = list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .map_err(|e| CodegenError::new(format!("invalid #[blubber::schema] args: {e}")))?;
            for meta in metas {
                match meta {
                    Meta::Path(p) if p.is_ident("account") && !opts.account => {
                        opts.account = true;
                    }
                    Meta::NameValue(nv)
                        if nv.path.is_ident("namespace") && opts.namespace.is_none() =>
                    {
                        let Expr::Lit(syn::ExprLit {
                            lit: Lit::Str(s), ..
                        }) = nv.value
                        else {
                            return Err(CodegenError::new("namespace requires a string literal"));
                        };
                        opts.namespace = Some(s.value());
                    }
                    Meta::NameValue(nv)
                        if nv.path.is_ident("semantic_epoch") && opts.semantic_epoch.is_none() =>
                    {
                        opts.semantic_epoch = Some(parse_unsigned_lit::<u32>(
                            &nv.value,
                            "semantic_epoch requires a u32 literal",
                        )?);
                    }
                    Meta::NameValue(nv)
                        if nv.path.is_ident("discriminator") && opts.discriminator.is_none() =>
                    {
                        let Expr::Array(arr) = &nv.value else {
                            return Err(CodegenError::new(
                                "discriminator requires exactly eight byte literals",
                            ));
                        };
                        if arr.elems.len() != 8 {
                            return Err(CodegenError::new(
                                "discriminator requires exactly eight byte literals",
                            ));
                        }
                        let mut bytes = [0u8; 8];
                        for (slot, expr) in bytes.iter_mut().zip(&arr.elems) {
                            *slot = parse_unsigned_lit::<u8>(
                                expr,
                                "discriminator element must be a byte literal in 0..=255",
                            )?;
                        }
                        if bytes == [0; 8] {
                            return Err(CodegenError::new(
                                "all-zero discriminator is reserved for uninitialized storage",
                            ));
                        }
                        opts.discriminator = Some(bytes);
                    }
                    _ => {
                        return Err(CodegenError::new(
                            "unsupported or duplicate #[blubber::schema(...)] option",
                        ));
                    }
                }
            }
        }
        if (opts.namespace.is_some()
            || opts.semantic_epoch.is_some()
            || opts.discriminator.is_some())
            && !opts.account
        {
            return Err(CodegenError::new(
                "namespace, semantic_epoch, and discriminator require #[blubber::schema(account)]",
            ));
        }
        found = Some(opts);
    }
    Ok(found)
}

fn is_blubber_schema_attr(path: &syn::Path) -> bool {
    let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    matches!(
        segs.as_slice(),
        [a, b] if (a == "blubber" || a == "crate") && b == "schema"
    ) || matches!(segs.as_slice(), [a] if a == "schema")
}

fn has_derive_fixed(attrs: &[Attribute]) -> Result<bool> {
    for attr in attrs {
        if !attr.path().is_ident("derive") {
            continue;
        }
        let paths = attr
            .parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)
            .map_err(|e| CodegenError::new(format!("invalid #[derive(...)] attribute: {e}")))?;
        for path in paths {
            let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
            if matches!(segs.as_slice(), [a] if a == "Fixed")
                || matches!(segs.as_slice(), [a, b] if (a == "blubber" || a == "crate") && b == "Fixed")
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn parse_padded_attr(attrs: &[Attribute], item_name: &str, fixed_enum: bool) -> Result<bool> {
    let mut padded = false;
    for attr in attrs {
        if !attr.path().is_ident("blubber") {
            continue;
        }
        if !fixed_enum {
            return Err(CodegenError::new(format!(
                "#[blubber(padded)] on `{item_name}` is only supported on #[derive(blubber::Fixed)] enums"
            )));
        }
        let args = attr
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .map_err(|e| {
                CodegenError::new(format!("invalid #[blubber(...)] on `{item_name}`: {e}"))
            })?;
        if args.len() != 1 || !matches!(&args[0], Meta::Path(p) if p.is_ident("padded")) {
            return Err(CodegenError::new(format!(
                "expected #[blubber(padded)] on `{item_name}`"
            )));
        }
        if padded {
            return Err(CodegenError::new(format!(
                "duplicate #[blubber(padded)] on `{item_name}`"
            )));
        }
        padded = true;
    }
    Ok(padded)
}

fn require_repr_u8(attrs: &[Attribute], enum_name: &str) -> Result<()> {
    let mut repr_u8 = false;
    for attr in attrs {
        if !attr.path().is_ident("repr") {
            continue;
        }
        let args = attr
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .map_err(|e| {
                CodegenError::new(format!("invalid #[repr(...)] on `{enum_name}`: {e}"))
            })?;
        if args.len() != 1 || !matches!(&args[0], Meta::Path(p) if p.is_ident("u8")) || repr_u8 {
            return Err(CodegenError::new(format!(
                "enum `{enum_name}` requires a single #[repr(u8)] attribute"
            )));
        }
        repr_u8 = true;
    }
    if !repr_u8 {
        return Err(CodegenError::new(format!(
            "enum `{enum_name}` requires #[repr(u8)]"
        )));
    }
    Ok(())
}

fn extract_docs(attrs: &[Attribute]) -> Vec<String> {
    let mut lines = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let Meta::NameValue(nv) = &attr.meta {
            if let Expr::Lit(syn::ExprLit {
                lit: Lit::Str(s), ..
            }) = &nv.value
            {
                let line = s.value();
                lines.push(line.strip_prefix(' ').unwrap_or(&line).to_string());
            }
        }
    }
    lines
}

fn clean_ident(ident: &syn::Ident) -> String {
    let raw = ident.to_string();
    raw.strip_prefix("r#").unwrap_or(&raw).to_string()
}

fn parse_unsigned_lit<T>(expr: &Expr, err_msg: &str) -> Result<T>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    let Expr::Lit(syn::ExprLit {
        lit: Lit::Int(n), ..
    }) = expr
    else {
        return Err(CodegenError::new(err_msg));
    };
    if n.base10_digits().starts_with('-') {
        return Err(CodegenError::new(err_msg));
    }
    n.base10_parse::<T>()
        .map_err(|_| CodegenError::new(err_msg))
}

fn has_cfg_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| attr.path().is_ident("cfg"))
}

fn parse_named_fields(
    named: &syn::FieldsNamed,
    aliases: &BTreeMap<String, Type>,
    forbid_kind_owner: Option<(&str, &str)>,
) -> Result<Vec<FieldDef>> {
    let mut fields = Vec::with_capacity(named.named.len());
    for field in &named.named {
        let ident = field
            .ident
            .as_ref()
            .ok_or_else(|| CodegenError::new("expected named field"))?;
        let field_name = clean_ident(ident);
        if has_cfg_attr(&field.attrs) {
            return Err(CodegenError::new(format!(
                "conditional #[cfg(...)] field `{field_name}` is not supported by the standalone syn frontend"
            )));
        }
        if let Some((enum_name, variant_name)) = forbid_kind_owner {
            if field_name == "__kind" {
                return Err(CodegenError::new(format!(
                    "variant `{enum_name}::{variant_name}` field cannot be named `__kind`"
                )));
            }
        }
        let ty = parse_type(&field.ty, aliases, &mut BTreeSet::new())?;
        fields.push(FieldDef {
            name: field_name,
            ty,
            docs: extract_docs(&field.attrs),
        });
    }
    Ok(fields)
}

fn parse_struct(
    item: &ItemStruct,
    aliases: &BTreeMap<String, Type>,
    named_types: &mut Vec<NamedType>,
    accounts: &mut Vec<PendingAccount>,
) -> Result<()> {
    let schema_attr = find_schema_attr(&item.attrs)?;
    let is_fixed = has_derive_fixed(&item.attrs)?;
    if schema_attr.is_none() && !is_fixed {
        return Ok(());
    }
    let name = clean_ident(&item.ident);
    if schema_attr.is_some() && is_fixed {
        return Err(CodegenError::new(format!(
            "struct `{name}` cannot combine #[blubber::schema] and #[derive(Fixed)]"
        )));
    }
    let _ = parse_padded_attr(&item.attrs, &name, false)?;
    if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
        return Err(CodegenError::new(format!(
            "generic struct `{name}` is not supported by the standalone syn frontend"
        )));
    }
    let Fields::Named(named) = &item.fields else {
        return Err(CodegenError::new(format!(
            "struct `{name}` must have named fields (tuple and unit structs are unsupported by Blubber)"
        )));
    };
    if named.named.is_empty() {
        return Err(CodegenError::new(format!(
            "struct `{name}` must have at least one field"
        )));
    }
    let fields = parse_named_fields(named, aliases, None)?;
    let docs = extract_docs(&item.attrs);
    if let Some(opts) = schema_attr {
        if opts.account {
            let namespace = opts.namespace.unwrap_or_else(|| format!("account:{name}"));
            accounts.push(PendingAccount {
                name,
                namespace,
                semantic_epoch: opts.semantic_epoch.unwrap_or(0),
                discriminator_override: opts.discriminator,
                docs,
                fields,
            });
            return Ok(());
        }
    }
    named_types.push(NamedType {
        name,
        docs,
        fixed: is_fixed,
        kind: NamedTypeKind::Struct { fields },
    });
    Ok(())
}

fn parse_enum(
    item: &ItemEnum,
    aliases: &BTreeMap<String, Type>,
    named_types: &mut Vec<NamedType>,
) -> Result<()> {
    let schema_attr = find_schema_attr(&item.attrs)?;
    let is_fixed = has_derive_fixed(&item.attrs)?;
    if schema_attr.is_none() && !is_fixed {
        return Ok(());
    }
    let name = clean_ident(&item.ident);
    if schema_attr.is_some() && is_fixed {
        return Err(CodegenError::new(format!(
            "enum `{name}` cannot combine #[blubber::schema] and #[derive(Fixed)]"
        )));
    }
    if schema_attr.as_ref().is_some_and(|o| o.account) {
        return Err(CodegenError::new(format!(
            "enum `{name}` cannot be an account root (Blubber requires a struct for account)"
        )));
    }
    if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
        return Err(CodegenError::new(format!(
            "generic enum `{name}` is unsupported by Blubber"
        )));
    }
    let padded = parse_padded_attr(&item.attrs, &name, is_fixed)?;
    require_repr_u8(&item.attrs, &name)?;
    if item.variants.is_empty() {
        return Err(CodegenError::new(format!(
            "enum `{name}` requires at least one variant"
        )));
    }
    let mut variants = Vec::with_capacity(item.variants.len());
    for variant in &item.variants {
        let vname = clean_ident(&variant.ident);
        if has_cfg_attr(&variant.attrs) {
            return Err(CodegenError::new(format!(
                "conditional #[cfg(...)] variant `{name}::{vname}` is not supported by the standalone syn frontend"
            )));
        }
        let Some((_, expr)) = &variant.discriminant else {
            return Err(CodegenError::new(format!(
                "variant `{name}::{vname}` requires an explicit integer tag (e.g. `= 0`)"
            )));
        };
        let tag = parse_unsigned_lit::<u8>(
            expr,
            &format!("variant `{name}::{vname}` tag must be an integer literal in 0..=255"),
        )?;
        let payload = match &variant.fields {
            Fields::Unit => VariantPayload::Unit,
            Fields::Unnamed(unnamed) => {
                if unnamed.unnamed.len() != 1 {
                    return Err(CodegenError::new(format!(
                        "tuple variant `{name}::{vname}` must have exactly one field"
                    )));
                }
                let ty = parse_type(&unnamed.unnamed[0].ty, aliases, &mut BTreeSet::new())?;
                VariantPayload::Tuple { ty }
            }
            Fields::Named(named) => {
                if named.named.is_empty() {
                    return Err(CodegenError::new(format!(
                        "variant `{name}::{vname}` has empty braces; use a unit variant"
                    )));
                }
                let fields = parse_named_fields(named, aliases, Some((&name, &vname)))?;
                VariantPayload::Struct { fields }
            }
        };
        variants.push(VariantDef {
            name: vname,
            tag,
            payload,
            docs: extract_docs(&variant.attrs),
        });
    }
    variants.sort_by_key(|v| v.tag);
    named_types.push(NamedType {
        name,
        docs: extract_docs(&item.attrs),
        fixed: is_fixed,
        kind: NamedTypeKind::Enum { padded, variants },
    });
    Ok(())
}

fn parse_type(
    ty: &Type,
    aliases: &BTreeMap<String, Type>,
    seen_aliases: &mut BTreeSet<String>,
) -> Result<SchemaType> {
    match ty {
        Type::Group(g) => parse_type(&g.elem, aliases, seen_aliases),
        Type::Paren(p) => parse_type(&p.elem, aliases, seen_aliases),
        Type::Array(arr) => {
            let elem = parse_type(&arr.elem, aliases, seen_aliases)?;
            if elem != SchemaType::U8 {
                return Err(CodegenError::new(
                    "Blubber fixed arrays only support `[u8; N]` byte arrays",
                ));
            }
            let len = parse_unsigned_lit::<u32>(
                &arr.len,
                "array length must be a concrete positive integer literal (const generics are unsupported by the syn frontend)",
            )?;
            if len == 0 {
                return Err(CodegenError::new("[u8; 0] is not a valid Blubber type"));
            }
            Ok(SchemaType::Bytes { len })
        }
        Type::Path(tp) if tp.qself.is_none() => {
            let last = tp
                .path
                .segments
                .last()
                .ok_or_else(|| CodegenError::new("empty type path"))?;
            let ident = last.ident.to_string();

            // Expand simple local type aliases (e.g. `type BasisPoints = u16;`).
            if tp.path.segments.len() == 1 && matches!(last.arguments, PathArguments::None) {
                if let Some(target) = aliases.get(&ident) {
                    if !seen_aliases.insert(ident.clone()) {
                        return Err(CodegenError::new(format!("cyclic type alias `{ident}`")));
                    }
                    let resolved = parse_type(target, aliases, seen_aliases)?;
                    seen_aliases.remove(&ident);
                    return Ok(resolved);
                }
            }

            match ident.as_str() {
                "u8" => require_no_args(last, SchemaType::U8),
                "u16" => require_no_args(last, SchemaType::U16),
                "u32" => require_no_args(last, SchemaType::U32),
                "u64" => require_no_args(last, SchemaType::U64),
                "u128" => require_no_args(last, SchemaType::U128),
                "i8" => require_no_args(last, SchemaType::I8),
                "i16" => require_no_args(last, SchemaType::I16),
                "i32" => require_no_args(last, SchemaType::I32),
                "i64" => require_no_args(last, SchemaType::I64),
                "i128" => require_no_args(last, SchemaType::I128),
                "bool" => require_no_args(last, SchemaType::Bool),
                "f32" => require_no_args(last, SchemaType::F32),
                "f64" => require_no_args(last, SchemaType::F64),
                "Address" => require_no_args(last, SchemaType::Address),
                "Str" => require_no_args(last, SchemaType::Str),
                "Option" => {
                    let arg = single_type_arg(last, "Option")?;
                    let child = parse_type(arg, aliases, seen_aliases)?;
                    Ok(SchemaType::Option {
                        child: Box::new(child),
                    })
                }
                "FixedOption" => {
                    let arg = single_type_arg(last, "FixedOption")?;
                    let child = parse_type(arg, aliases, seen_aliases)?;
                    Ok(SchemaType::FixedOption {
                        child: Box::new(child),
                    })
                }
                "List" => {
                    let arg = single_type_arg(last, "List")?;
                    let child = parse_type(arg, aliases, seen_aliases)?;
                    if child == SchemaType::U8 {
                        Ok(SchemaType::ByteList)
                    } else {
                        Ok(SchemaType::List {
                            child: Box::new(child),
                        })
                    }
                }
                "Map" => {
                    let (k_ty, v_ty) = pair_type_args(last, "Map")?;
                    let key = parse_type(k_ty, aliases, seen_aliases)?;
                    let value = parse_type(v_ty, aliases, seen_aliases)?;
                    Ok(SchemaType::Map {
                        key: Box::new(key),
                        value: Box::new(value),
                    })
                }
                _ => {
                    if !matches!(last.arguments, PathArguments::None) {
                        return Err(CodegenError::new(format!(
                            "generic schema type `{ident}<...>` is not supported by the standalone syn frontend"
                        )));
                    }
                    Ok(SchemaType::Ref { name: ident })
                }
            }
        }
        other => Err(CodegenError::new(format!(
            "unsupported Rust field type `{}`",
            quote_type(other)
        ))),
    }
}

fn require_no_args(seg: &syn::PathSegment, ty: SchemaType) -> Result<SchemaType> {
    if !matches!(seg.arguments, PathArguments::None) {
        return Err(CodegenError::new(format!(
            "unexpected generic arguments on `{}`",
            seg.ident
        )));
    }
    Ok(ty)
}

fn single_type_arg<'a>(seg: &'a syn::PathSegment, name: &str) -> Result<&'a Type> {
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return Err(CodegenError::new(format!(
            "`{name}` requires one generic type argument"
        )));
    };
    if args.args.len() != 1 {
        return Err(CodegenError::new(format!(
            "`{name}` requires exactly one generic type argument"
        )));
    }
    match &args.args[0] {
        GenericArgument::Type(t) => Ok(t),
        _ => Err(CodegenError::new(format!(
            "`{name}` expects a type argument"
        ))),
    }
}

fn pair_type_args<'a>(seg: &'a syn::PathSegment, name: &str) -> Result<(&'a Type, &'a Type)> {
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return Err(CodegenError::new(format!(
            "`{name}` requires two generic type arguments"
        )));
    };
    if args.args.len() != 2 {
        return Err(CodegenError::new(format!(
            "`{name}` requires exactly two generic type arguments"
        )));
    }
    match (&args.args[0], &args.args[1]) {
        (GenericArgument::Type(k), GenericArgument::Type(v)) => Ok((k, v)),
        _ => Err(CodegenError::new(format!(
            "`{name}` expects two type arguments"
        ))),
    }
}

fn quote_type(ty: &Type) -> String {
    match ty {
        Type::Tuple(_) => "tuple".to_string(),
        Type::Reference(_) => "reference".to_string(),
        Type::Slice(_) => "slice".to_string(),
        _ => "unsupported type".to_string(),
    }
}
