//! Clean v0.5 `#[blubber::account]` and `#[blubber::record]` expansion.
//!
//! Emits:
//! - Three-way split-borrow `<Name>View<'a>` and `<Name>Edit<'a>` over `&[u8]` / `&mut [u8]`
//! - `impl blubber::Account for <Name>` (`init`, `read`, `read_unchecked`, `edit`, `edit_unchecked`)
//! - Infallible getters on built-in unconstrained fixed fields, fallible getters on constrained
//!   and variable fields (zero panicking getters!)
//! - Compiler-resolved `const META: blubber::meta::AccountMeta` (stripped on SBF)

use std::collections::BTreeSet;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{ext::IdentExt, GenericArgument, ItemStruct, PathArguments, Type, TypePath};

enum FieldShape<'a> {
    BuiltinUnconstrained,
    BuiltinConstrainedFixed,
    List(&'a Type),
    Map(&'a Type, &'a Type),
    Str,
    Option(&'a Type),
    Generic,
}

fn is_primitive_path(tp: &TypePath, names: &[&str]) -> bool {
    let segs: Vec<_> = tp.path.segments.iter().collect();
    match segs.as_slice() {
        [last] if tp.path.leading_colon.is_none() => {
            matches!(last.arguments, PathArguments::None)
                && names.contains(&last.ident.to_string().as_str())
        }
        [root, prim, last] => {
            matches!(root.ident.to_string().as_str(), "core" | "std")
                && prim.ident == "primitive"
                && matches!(last.arguments, PathArguments::None)
                && names.contains(&last.ident.to_string().as_str())
        }
        _ => false,
    }
}

fn library_root_name(library: &TokenStream) -> Option<String> {
    syn::parse2::<syn::Path>(library.clone())
        .ok()
        .and_then(|p| p.segments.first().map(|s| s.ident.to_string()))
}

fn is_blubber_item_path(tp: &TypePath, expected: &str, lib_root: Option<&str>) -> bool {
    let segs: Vec<_> = tp.path.segments.iter().collect();
    let is_lib = |r: &str| r == "blubber" || lib_root == Some(r);
    match segs.as_slice() {
        [last] if tp.path.leading_colon.is_none() => last.ident == expected,
        [root, last] => {
            let r = root.ident.to_string();
            (is_lib(&r)
                || (expected == "Address" && matches!(r.as_str(), "solana_address" | "pinocchio")))
                && last.ident == expected
        }
        [root, sub, last] => {
            let r = root.ident.to_string();
            let s = sub.ident.to_string();
            ((is_lib(&r)
                && matches!(
                    s.as_str(),
                    "schema" | "prelude" | "codecs" | "pinocchio_sdk"
                ))
                || (expected == "Address" && is_lib(&r) && s == "pinocchio"))
                && last.ident == expected
        }
        _ => false,
    }
}

fn is_option_path(tp: &TypePath) -> bool {
    let segs: Vec<_> = tp.path.segments.iter().collect();
    match segs.as_slice() {
        [last] if tp.path.leading_colon.is_none() => last.ident == "Option",
        [root, opt, last] => {
            matches!(root.ident.to_string().as_str(), "core" | "std")
                && opt.ident == "option"
                && last.ident == "Option"
        }
        _ => false,
    }
}

fn is_builtin_unconstrained(ty: &Type, lib_root: Option<&str>) -> bool {
    match ty {
        Type::Path(tp) if tp.qself.is_none() => {
            is_primitive_path(
                tp,
                &[
                    "u8", "u16", "u32", "u64", "u128", "i8", "i16", "i32", "i64", "i128",
                ],
            ) || (is_blubber_item_path(tp, "Address", lib_root)
                && tp
                    .path
                    .segments
                    .last()
                    .is_some_and(|s| matches!(s.arguments, PathArguments::None)))
        }
        Type::Array(arr) => is_builtin_unconstrained(&arr.elem, lib_root),
        _ => false,
    }
}

fn classify_field<'a>(ty: &'a Type, lib_root: Option<&str>) -> FieldShape<'a> {
    if is_builtin_unconstrained(ty, lib_root) {
        return FieldShape::BuiltinUnconstrained;
    }
    if let Type::Path(tp) = ty {
        if tp.qself.is_none() {
            if is_primitive_path(tp, &["bool", "f32", "f64"]) {
                return FieldShape::BuiltinConstrainedFixed;
            }
            if let Some(seg) = tp.path.segments.last() {
                if is_blubber_item_path(tp, "FixedOption", lib_root)
                    && matches!(seg.arguments, PathArguments::AngleBracketed(_))
                {
                    return FieldShape::BuiltinConstrainedFixed;
                }
                if is_blubber_item_path(tp, "Str", lib_root)
                    && matches!(seg.arguments, PathArguments::None)
                {
                    return FieldShape::Str;
                }
                if is_blubber_item_path(tp, "List", lib_root) {
                    if let PathArguments::AngleBracketed(args) = &seg.arguments {
                        if args.args.len() == 1 {
                            if let Some(GenericArgument::Type(elem)) = args.args.first() {
                                return FieldShape::List(elem);
                            }
                        }
                    }
                }
                if is_option_path(tp) {
                    if let PathArguments::AngleBracketed(args) = &seg.arguments {
                        if args.args.len() == 1 {
                            if let Some(GenericArgument::Type(elem)) = args.args.first() {
                                return FieldShape::Option(elem);
                            }
                        }
                    }
                }
                if is_blubber_item_path(tp, "Map", lib_root) {
                    if let PathArguments::AngleBracketed(args) = &seg.arguments {
                        if args.args.len() == 2 {
                            let mut it = args.args.iter();
                            if let (
                                Some(GenericArgument::Type(k)),
                                Some(GenericArgument::Type(v)),
                            ) = (it.next(), it.next())
                            {
                                return FieldShape::Map(k, v);
                            }
                        }
                    }
                }
            }
        }
    }
    FieldShape::Generic
}

fn reserve_method(
    occupied: &mut BTreeSet<String>,
    field: &syn::Field,
    method: String,
) -> syn::Result<()> {
    if !occupied.insert(method.clone()) {
        return Err(syn::Error::new_spanned(
            field,
            format!("accessor collision for `{method}`; use #[blubber(accessor = \"other_name\")]"),
        ));
    }
    Ok(())
}

fn emit_layout_consts(
    prefix: &str,
    field_types: &[&Type],
    library: &TokenStream,
    account_check: bool,
) -> TokenStream {
    let n_fields = field_types.len();
    let is_fixed_ident = format_ident!("__BLUBBER_V05_{prefix}IS_FIXED");
    let fixed_offsets_ident = format_ident!("__BLUBBER_V05_{prefix}FIXED_OFFSETS");
    let var_ords_ident = format_ident!("__BLUBBER_V05_{prefix}VAR_ORDS");
    let var_count_ident = format_ident!("__BLUBBER_V05_{prefix}VAR_COUNT");
    let extra_fixed_len = if account_check {
        quote!()
    } else {
        let fixed_len_ident = format_ident!("__BLUBBER_V05_{prefix}FIXED_LEN");
        quote! {
            #[doc(hidden)]
            pub const #fixed_len_ident: ::core::primitive::u32 = {
                let __blubber_sizes: [::core::primitive::usize; #n_fields] = [
                    #(match <#field_types as #library::Schema>::FIXED_SIZE {
                        ::core::option::Option::Some(__blubber_w) => __blubber_w as ::core::primitive::usize,
                        ::core::option::Option::None => 0,
                    }),*
                ];
                let mut __blubber_total = 0usize;
                let mut __blubber_i = 0usize;
                while __blubber_i < #n_fields {
                    if Self::#is_fixed_ident[__blubber_i] {
                        __blubber_total += __blubber_sizes[__blubber_i];
                    }
                    __blubber_i += 1;
                }
                __blubber_total as ::core::primitive::u32
            };
        }
    };
    let assert_fixed = if account_check {
        quote!(::core::assert!(__blubber_acc == Self::__BLUBBER_V05_FIXED_BYTES, "fixed prefix layout mismatch");)
    } else {
        quote!()
    };
    quote! {
        #[doc(hidden)]
        pub const #is_fixed_ident: [::core::primitive::bool; #n_fields] = [
            #(::core::matches!(<#field_types as #library::Schema>::KIND, #library::Kind::Fixed)),*
        ];
        #[doc(hidden)]
        pub const #fixed_offsets_ident: [::core::primitive::usize; #n_fields] = {
            let __blubber_sizes: [::core::primitive::usize; #n_fields] = [
                #(match <#field_types as #library::Schema>::FIXED_SIZE {
                    ::core::option::Option::Some(__blubber_w) => __blubber_w as ::core::primitive::usize,
                    ::core::option::Option::None => 0,
                }),*
            ];
            let mut __blubber_out = [0usize; #n_fields];
            let mut __blubber_acc = 0usize;
            let mut __blubber_i = 0usize;
            while __blubber_i < #n_fields {
                __blubber_out[__blubber_i] = __blubber_acc;
                if Self::#is_fixed_ident[__blubber_i] {
                    __blubber_acc += __blubber_sizes[__blubber_i];
                }
                __blubber_i += 1;
            }
            #assert_fixed
            __blubber_out
        };
        #extra_fixed_len
        #[doc(hidden)]
        pub const #var_ords_ident: [::core::primitive::u16; #n_fields] = {
            let mut __blubber_out = [0u16; #n_fields];
            let mut __blubber_ord = 0u16;
            let mut __blubber_i = 0usize;
            while __blubber_i < #n_fields {
                __blubber_out[__blubber_i] = __blubber_ord;
                if !Self::#is_fixed_ident[__blubber_i] {
                    __blubber_ord += 1;
                }
                __blubber_i += 1;
            }
            __blubber_out
        };
        #[doc(hidden)]
        pub const #var_count_ident: ::core::primitive::u16 = {
            let mut __blubber_ord = 0u16;
            let mut __blubber_i = 0usize;
            while __blubber_i < #n_fields {
                if !Self::#is_fixed_ident[__blubber_i] {
                    __blubber_ord += 1;
                }
                __blubber_i += 1;
            }
            __blubber_ord
        };
    }
}

fn forwarded_type_attrs(attrs: &[syn::Attribute]) -> Vec<&syn::Attribute> {
    attrs
        .iter()
        .filter(|a| {
            ["cfg", "cfg_attr", "allow", "warn", "deny", "forbid"]
                .iter()
                .any(|name| a.path().is_ident(name))
        })
        .collect()
}

fn emit_fixed_split_struct(
    parsed: &ItemStruct,
    cfg_attrs: &[&syn::Attribute],
    fixed_mut_ident: &syn::Ident,
    fields: &[&syn::Field],
    lib_root: Option<&str>,
    library: &TokenStream,
    is_fixed_const: &syn::Ident,
) -> syn::Result<(TokenStream, TokenStream)> {
    let vis = &parsed.vis;
    let name = &parsed.ident;
    let marker_ident = crate::fresh_ident(parsed, "__blubber_marker");
    let mut struct_fields = Vec::new();
    let mut field_inits = Vec::new();
    for (idx, field) in fields.iter().enumerate() {
        let f_ident = crate::schema_read::accessor(&field.attrs)?
            .unwrap_or_else(|| field.ident.as_ref().expect("named field").clone());
        let f_vis = &field.vis;
        let f_ty = &field.ty;
        match classify_field(f_ty, lib_root) {
            FieldShape::BuiltinUnconstrained | FieldShape::BuiltinConstrainedFixed => {
                struct_fields.push(quote! {
                    /// Exclusive fixed-prefix cell for this field.
                    #f_vis #f_ident: #library::session::FixedCell<'a, #f_ty>
                });
                field_inits.push(quote! {
                    #f_ident: #library::session::take_fixed_cell::<#f_ty>(&mut __blubber_rest, &mut __blubber_base)
                });
            }
            FieldShape::Generic => {
                struct_fields.push(quote! {
                    /// Exclusive fixed-prefix cell when fixed, or `()` when variable.
                    #f_vis #f_ident: <#library::session::SplitFixedSelect<{ #name::#is_fixed_const[#idx] }> as #library::session::GenericSplitFixed<'a, #f_ty>>::Cell
                });
                field_inits.push(quote! {
                    #f_ident: <#library::session::SplitFixedSelect<{ #name::#is_fixed_const[#idx] }> as #library::session::GenericSplitFixed<'_, #f_ty>>::take(&mut __blubber_rest, &mut __blubber_base)
                });
            }
            FieldShape::List(_)
            | FieldShape::Map(_, _)
            | FieldShape::Str
            | FieldShape::Option(_) => {}
        }
    }
    let def = quote! {
        /// Disjoint mutable cells over every fixed-prefix field, allowing simultaneous borrows.
        #(#cfg_attrs)*
        #vis struct #fixed_mut_ident<'a> {
            #(#struct_fields,)*
            #marker_ident: ::core::marker::PhantomData<&'a mut [::core::primitive::u8]>,
        }
    };
    let ctor = quote! {
        #fixed_mut_ident {
            #(#field_inits,)*
            #marker_ident: ::core::marker::PhantomData,
        }
    };
    Ok((def, ctor))
}

pub(crate) fn expand_account(
    attributes: TokenStream,
    input: TokenStream,
    library: &TokenStream,
) -> syn::Result<TokenStream> {
    let mut parsed: ItemStruct = syn::parse2(input.clone())?;
    let schema_attrs = if attributes.is_empty() {
        quote!(account)
    } else {
        quote!(account, #attributes)
    };
    let base_expansion = crate::schema::expand(schema_attrs, input, library)?;
    crate::hygiene::normalize(&mut parsed)?;

    let cfg_attrs = forwarded_type_attrs(&parsed.attrs);
    let vis = &parsed.vis;
    let name = &parsed.ident;
    let view_ident = format_ident!("{name}View");
    let edit_ident = format_ident!("{name}Edit");
    let fixed_mut_ident = format_ident!("{name}FixedMut");
    let var_edit_ident = format_ident!("{name}VarEdit");
    let init_ident = format_ident!("{name}Init");

    let syn::Fields::Named(ref named) = parsed.fields else {
        return Ok(base_expansion);
    };
    let fields: Vec<_> = named.named.iter().collect();
    let n_fields = fields.len();
    let field_types: Vec<_> = fields.iter().map(|f| &f.ty).collect();

    let lib_root = library_root_name(library);
    let mut view_methods = Vec::with_capacity(n_fields);
    let mut edit_methods = Vec::with_capacity(n_fields);
    let mut var_edit_methods = Vec::new();
    let mut view_occupied = BTreeSet::from(["used_len".to_owned(), "validate".to_owned()]);
    let mut edit_occupied = BTreeSet::from([
        "used_len".to_owned(),
        "spare_len".to_owned(),
        "validate".to_owned(),
        "split_fixed_mut".to_owned(),
        "split_mut".to_owned(),
    ]);
    let mut var_edit_occupied = BTreeSet::from(["used_len".to_owned(), "spare_len".to_owned()]);

    for (idx, field) in fields.iter().enumerate() {
        let f_ident = crate::schema_read::accessor(&field.attrs)?
            .unwrap_or_else(|| field.ident.as_ref().expect("named field").clone());
        let stem = f_ident.unraw().to_string();
        let f_vis = &field.vis;
        let f_ty = &field.ty;
        let setter_ident = format_ident!("set_{stem}");
        reserve_method(&mut view_occupied, field, stem.clone())?;
        reserve_method(&mut edit_occupied, field, stem.clone())?;

        match classify_field(f_ty, lib_root.as_deref()) {
            FieldShape::BuiltinUnconstrained => {
                reserve_method(&mut edit_occupied, field, format!("set_{stem}"))?;
                view_methods.push(quote! {
                    /// Reads this fixed-prefix field directly from its packed offset.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #f_ty {
                        const { ::core::assert!(#name::__BLUBBER_V05_IS_FIXED[#idx], "fixed-prefix field must be Fixed"); }
                        const OFF: ::core::primitive::usize = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                        self.buf.read_fixed_infallible::<#f_ty, OFF>()
                    }
                });
                edit_methods.push(quote! {
                    /// Reads this fixed-prefix field directly from its packed offset.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #f_ty {
                        const { ::core::assert!(#name::__BLUBBER_V05_IS_FIXED[#idx], "fixed-prefix field must be Fixed"); }
                        const OFF: ::core::primitive::usize = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                        self.buf.read_fixed_infallible::<#f_ty, OFF>()
                    }
                    /// Writes this fixed-prefix field in place without calling the byte splicer.
                    #[inline(always)]
                    #f_vis fn #setter_ident(&mut self, value: #f_ty) {
                        const { ::core::assert!(#name::__BLUBBER_V05_IS_FIXED[#idx], "fixed-prefix field must be Fixed"); }
                        const OFF: ::core::primitive::usize = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                        self.buf.write_fixed::<#f_ty, OFF>(value);
                    }
                });
            }
            FieldShape::BuiltinConstrainedFixed => {
                reserve_method(&mut edit_occupied, field, format!("set_{stem}"))?;
                view_methods.push(quote! {
                    /// Reads and validates this constrained fixed-prefix field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<#f_ty> {
                        const { ::core::assert!(#name::__BLUBBER_V05_IS_FIXED[#idx], "fixed-prefix field must be Fixed"); }
                        const OFF: ::core::primitive::usize = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                        self.buf.read_fixed::<#f_ty, OFF>()
                    }
                });
                edit_methods.push(quote! {
                    /// Reads and validates this constrained fixed-prefix field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<#f_ty> {
                        const { ::core::assert!(#name::__BLUBBER_V05_IS_FIXED[#idx], "fixed-prefix field must be Fixed"); }
                        const OFF: ::core::primitive::usize = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                        self.buf.read_fixed::<#f_ty, OFF>()
                    }
                    /// Writes this fixed-prefix field in place without calling the byte splicer.
                    #[inline(always)]
                    #f_vis fn #setter_ident(&mut self, value: #f_ty) {
                        const { ::core::assert!(#name::__BLUBBER_V05_IS_FIXED[#idx], "fixed-prefix field must be Fixed"); }
                        const OFF: ::core::primitive::usize = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                        self.buf.write_fixed::<#f_ty, OFF>(value);
                    }
                });
            }
            FieldShape::List(elem) => {
                view_methods.push(quote! {
                    /// Borrows a checked read-only view over this list field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<#library::ListRef<'a, #elem>> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::List<#elem>>() };
                        self.buf.read_var_field::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
                edit_methods.push(quote! {
                    /// Borrows a mutable editor over this list field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::session::VarListMut<'_, #elem> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::List<#elem>>() };
                        self.buf.var_list::<#elem>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
                let into_ident = format_ident!("into_{stem}");
                reserve_method(&mut var_edit_occupied, field, stem.clone())?;
                reserve_method(&mut var_edit_occupied, field, format!("into_{stem}"))?;
                var_edit_methods.push(quote! {
                    /// Borrows a mutable editor over this list field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::session::VarListMut<'_, #elem> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::List<#elem>>() };
                        self.var.var_list::<#elem>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                    /// Consumes this variable editor into a mutable editor over this list field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
                    #[inline(always)]
                    #f_vis fn #into_ident(self) -> #library::session::VarListMut<'a, #elem> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::List<#elem>>() };
                        self.var.into_var_mut::<#library::List<#elem>>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
            }
            FieldShape::Map(k, v) => {
                view_methods.push(quote! {
                    /// Borrows a checked read-only view over this map field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<#library::MapRef<'a, #k, #v>> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Map<#k, #v>>() };
                        self.buf.read_var_field::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
                edit_methods.push(quote! {
                    /// Borrows a mutable editor over this map field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::session::VarMapMut<'_, #k, #v> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Map<#k, #v>>() };
                        self.buf.var_map::<#k, #v>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
                let into_ident = format_ident!("into_{stem}");
                reserve_method(&mut var_edit_occupied, field, stem.clone())?;
                reserve_method(&mut var_edit_occupied, field, format!("into_{stem}"))?;
                var_edit_methods.push(quote! {
                    /// Borrows a mutable editor over this map field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::session::VarMapMut<'_, #k, #v> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Map<#k, #v>>() };
                        self.var.var_map::<#k, #v>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                    /// Consumes this variable editor into a mutable editor over this map field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
                    #[inline(always)]
                    #f_vis fn #into_ident(self) -> #library::session::VarMapMut<'a, #k, #v> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Map<#k, #v>>() };
                        self.var.into_var_mut::<#library::Map<#k, #v>>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
            }
            FieldShape::Str => {
                view_methods.push(quote! {
                    /// Reads and validates this UTF-8 string field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<&'a ::core::primitive::str> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Str>() };
                        self.buf.read_var_field::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
                edit_methods.push(quote! {
                    /// Borrows a mutable editor over this UTF-8 string field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::session::VarStrMut<'_> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Str>() };
                        self.buf.var_str(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
                let into_ident = format_ident!("into_{stem}");
                reserve_method(&mut var_edit_occupied, field, stem.clone())?;
                reserve_method(&mut var_edit_occupied, field, format!("into_{stem}"))?;
                var_edit_methods.push(quote! {
                    /// Borrows a mutable editor over this UTF-8 string field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::session::VarStrMut<'_> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Str>() };
                        self.var.var_str(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                    /// Consumes this variable editor into a mutable editor over this UTF-8 string field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
                    #[inline(always)]
                    #f_vis fn #into_ident(self) -> #library::session::VarStrMut<'a> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Str>() };
                        self.var.into_var_mut::<#library::Str>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
            }
            FieldShape::Option(inner) => {
                view_methods.push(quote! {
                    /// Reads this optional field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<::core::option::Option<<#inner as #library::Schema>::Read<'a>>> {
                        const { #library::__private::assert_same_type::<#f_ty, ::core::option::Option<#inner>>() };
                        self.buf.read_var_field::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
                edit_methods.push(quote! {
                    /// Borrows a mutable editor over this optional field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::session::VarOptionMut<'_, #inner> {
                        const { #library::__private::assert_same_type::<#f_ty, ::core::option::Option<#inner>>() };
                        self.buf.var_option::<#inner>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
                let into_ident = format_ident!("into_{stem}");
                reserve_method(&mut var_edit_occupied, field, stem.clone())?;
                reserve_method(&mut var_edit_occupied, field, format!("into_{stem}"))?;
                var_edit_methods.push(quote! {
                    /// Borrows a mutable editor over this optional field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::session::VarOptionMut<'_, #inner> {
                        const { #library::__private::assert_same_type::<#f_ty, ::core::option::Option<#inner>>() };
                        self.var.var_option::<#inner>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                    /// Consumes this variable editor into a mutable editor over this optional field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
                    #[inline(always)]
                    #f_vis fn #into_ident(self) -> #library::session::VarOptionMut<'a, #inner> {
                        const { #library::__private::assert_same_type::<#f_ty, ::core::option::Option<#inner>>() };
                        self.var.into_var_mut::<::core::option::Option<#inner>>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                });
            }
            FieldShape::Generic => {
                let mut_ident = format_ident!("{stem}_mut");
                let into_mut_ident = format_ident!("into_{stem}_mut");
                reserve_method(&mut edit_occupied, field, format!("{stem}_mut"))?;
                reserve_method(&mut var_edit_occupied, field, stem.clone())?;
                reserve_method(&mut var_edit_occupied, field, format!("{stem}_mut"))?;
                reserve_method(&mut var_edit_occupied, field, format!("into_{stem}_mut"))?;
                reserve_method(&mut var_edit_occupied, field, format!("set_{stem}"))?;
                reserve_method(&mut edit_occupied, field, format!("set_{stem}"))?;
                view_methods.push(quote! {
                    /// Reads this field from either the fixed prefix or variable region.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<<#f_ty as #library::Schema>::Read<'a>> {
                        if const { #name::__BLUBBER_V05_IS_FIXED[#idx] } {
                            let __blubber_off = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                            let __blubber_width = match <#f_ty as #library::Schema>::FIXED_SIZE {
                                ::core::option::Option::Some(__blubber_w) => __blubber_w as ::core::primitive::usize,
                                ::core::option::Option::None => 0,
                            };
                            <#f_ty as #library::Schema>::read_region(
                                &self.buf.fixed()[__blubber_off..__blubber_off + __blubber_width],
                                *<#f_ty as #library::Schema>::LAYOUT,
                                (#library::session::ENVELOPE_LEN + __blubber_off) as ::core::primitive::u32,
                            )
                        } else {
                            self.buf.read_var_field::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                        }
                    }
                });
                edit_methods.push(quote! {
                    /// Reads this field from either the fixed prefix or variable region.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<<#f_ty as #library::Schema>::Read<'_>> {
                        if const { #name::__BLUBBER_V05_IS_FIXED[#idx] } {
                            let __blubber_off = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                            let __blubber_width = match <#f_ty as #library::Schema>::FIXED_SIZE {
                                ::core::option::Option::Some(__blubber_w) => __blubber_w as ::core::primitive::usize,
                                ::core::option::Option::None => 0,
                            };
                            <#f_ty as #library::Schema>::read_region(
                                &self.buf.fixed[__blubber_off..__blubber_off + __blubber_width],
                                *<#f_ty as #library::Schema>::LAYOUT,
                                (#library::session::ENVELOPE_LEN + __blubber_off) as ::core::primitive::u32,
                            )
                        } else {
                            self.buf.read_var_field::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                        }
                    }
                    /// Descends into this nested variable field editor (compile-time restricted to variable fields).
                    #[inline(always)]
                    #f_vis fn #mut_ident(&mut self) -> <#f_ty as #library::session::VarMutSchema>::VarMut<'_>
                    where
                        #f_ty: #library::session::VarMutSchema,
                        #library::session::FieldKindCheck<'a, { #name::__BLUBBER_V05_IS_FIXED[#idx] }>: #library::session::IsVariableField<'a>,
                    {
                        self.buf.var_mut::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                    /// Replaces this field atomically (in-place if fixed, via splice if variable).
                    #[inline(always)]
                    #f_vis fn #setter_ident(&mut self, __blubber_value: <#f_ty as #library::Schema>::Init<'_>) -> #library::Result<()> {
                        if const { #name::__BLUBBER_V05_IS_FIXED[#idx] } {
                            let __blubber_off = #name::__BLUBBER_V05_FIXED_OFFSETS[#idx];
                            let __blubber_width = match <#f_ty as #library::Schema>::FIXED_SIZE {
                                ::core::option::Option::Some(__blubber_w) => __blubber_w as ::core::primitive::usize,
                                ::core::option::Option::None => 0,
                            };
                            let __blubber_measured = <#f_ty as #library::Schema>::measure(&__blubber_value)? as ::core::primitive::usize;
                            if __blubber_measured != __blubber_width {
                                return ::core::result::Result::Err(#library::Error::new(
                                    #library::ErrorKind::InvalidBoundary,
                                    (#library::session::ENVELOPE_LEN + __blubber_off) as ::core::primitive::u32,
                                ));
                            }
                            <#f_ty as #library::Schema>::encode(&__blubber_value, &mut self.buf.fixed[__blubber_off..__blubber_off + __blubber_width]);
                            ::core::result::Result::Ok(())
                        } else {
                            self.buf.var_value::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT).set(__blubber_value)
                        }
                    }
                });
                var_edit_methods.push(quote! {
                    /// Reads this variable field (compile-time restricted to variable fields).
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<<#f_ty as #library::Schema>::Read<'_>>
                    where
                        #library::session::FieldKindCheck<'a, { #name::__BLUBBER_V05_IS_FIXED[#idx] }>: #library::session::IsVariableField<'a>,
                    {
                        self.var.read_var_field::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                    /// Descends into this nested variable field editor (compile-time restricted to variable fields).
                    #[inline(always)]
                    #f_vis fn #mut_ident(&mut self) -> <#f_ty as #library::session::VarMutSchema>::VarMut<'_>
                    where
                        #f_ty: #library::session::VarMutSchema,
                        #library::session::FieldKindCheck<'a, { #name::__BLUBBER_V05_IS_FIXED[#idx] }>: #library::session::IsVariableField<'a>,
                    {
                        self.var.var_mut::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                    /// Consumes this variable editor and descends into this nested variable field, avoiding Rust temporary-lifetime errors (`E0716`,
                    /// compile-time restricted to variable fields).
                    #[inline(always)]
                    #f_vis fn #into_mut_ident(self) -> <#f_ty as #library::session::VarMutSchema>::VarMut<'a>
                    where
                        #f_ty: #library::session::VarMutSchema,
                        #library::session::FieldKindCheck<'a, { #name::__BLUBBER_V05_IS_FIXED[#idx] }>: #library::session::IsVariableField<'a>,
                    {
                        self.var.into_var_mut::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT)
                    }
                    /// Replaces this variable field atomically via splice (compile-time restricted to variable fields).
                    #[inline(always)]
                    #f_vis fn #setter_ident(&mut self, __blubber_value: <#f_ty as #library::Schema>::Init<'_>) -> #library::Result<()>
                    where
                        #library::session::FieldKindCheck<'a, { #name::__BLUBBER_V05_IS_FIXED[#idx] }>: #library::session::IsVariableField<'a>,
                    {
                        self.var.var_value::<#f_ty>(#name::__BLUBBER_V05_VAR_ORDS[#idx], #name::__BLUBBER_V05_VAR_COUNT).set(__blubber_value)
                    }
                });
            }
        }
    }

    let account_is_fixed = format_ident!("__BLUBBER_V05_IS_FIXED");
    let (fixed_mut_def, fixed_mut_ctor) = emit_fixed_split_struct(
        &parsed,
        &cfg_attrs,
        &fixed_mut_ident,
        &fields,
        lib_root.as_deref(),
        library,
        &account_is_fixed,
    )?;
    let account_layout_consts = emit_layout_consts("", &field_types, library, true);
    let v05_generated = quote! {
        #(#cfg_attrs)*
        #[allow(dead_code, unexpected_cfgs)]
        impl #name {
            #[doc(hidden)]
            pub const __BLUBBER_V05_FIXED_BYTES: ::core::primitive::usize =
                (<#name as #library::AccountSchema>::FIXED_PREFIX_LEN as ::core::primitive::usize)
                    - #library::session::ENVELOPE_LEN;
            #account_layout_consts
        }

        /// Immutable three-way split view over an account byte slice.
        #(#cfg_attrs)*
        #[derive(::core::clone::Clone, ::core::marker::Copy)]
        #vis struct #view_ident<'a> {
            buf: #library::session::AccountViewBuf<'a, { #name::__BLUBBER_V05_FIXED_BYTES }>,
        }

        #(#cfg_attrs)*
        impl<'a> #view_ident<'a> {
            /// Returns the active account byte length (including the 12-byte envelope).
            #[inline(always)]
            pub const fn used_len(&self) -> ::core::primitive::u32 {
                self.buf.used_len()
            }

            /// Runs full recursive Format 1 schema validation on this view.
            #[inline]
            pub fn validate(&self) -> #library::Result<()> {
                self.buf.validate_with::<#name>()
            }

            #(#view_methods)*
        }

        /// Split-borrow mutable editor over an account byte slice.
        #(#cfg_attrs)*
        #vis struct #edit_ident<'a> {
            buf: #library::session::AccountBuf<'a, { #name::__BLUBBER_V05_FIXED_BYTES }>,
        }

        #(#cfg_attrs)*
        impl<'a> #edit_ident<'a> {
            /// Returns the active account byte length (including the 12-byte envelope).
            #[inline(always)]
            pub fn used_len(&self) -> ::core::primitive::u32 {
                self.buf.used_len()
            }

            /// Returns unused spare bytes currently available for growth without realloc.
            #[inline(always)]
            pub fn spare_len(&self) -> ::core::primitive::usize {
                self.buf.spare_len()
            }

            /// Runs full recursive Format 1 schema validation on the current account state.
            #[inline]
            pub fn validate(&self) -> #library::Result<()> {
                self.buf.validate_with::<#name>()
            }

            /// Splits the fixed prefix into disjoint mutable cells for every fixed field.
            #[inline(always)]
            pub fn split_fixed_mut(&mut self) -> #fixed_mut_ident<'_> {
                #[allow(unused_mut, unused_variables)]
                let mut __blubber_rest: &mut [::core::primitive::u8] = &mut self.buf.fixed[..];
                #[allow(unused_mut, unused_variables)]
                let mut __blubber_base: ::core::primitive::u32 = #library::session::ENVELOPE_LEN as ::core::primitive::u32;
                #fixed_mut_ctor
            }

            /// Splits the account into disjoint mutable fixed-field cells and a variable-region editor.
            #[inline(always)]
            pub fn split_mut(&mut self) -> (#fixed_mut_ident<'_>, #var_edit_ident<'_>) {
                let (__blubber_fixed, __blubber_var) = self.buf.split_parts_mut();
                #[allow(unused_mut, unused_variables)]
                let mut __blubber_rest: &mut [::core::primitive::u8] = &mut __blubber_fixed[..];
                #[allow(unused_mut, unused_variables)]
                let mut __blubber_base: ::core::primitive::u32 = #library::session::ENVELOPE_LEN as ::core::primitive::u32;
                (#fixed_mut_ctor, #var_edit_ident { var: __blubber_var })
            }

            #(#edit_methods)*
        }

        #fixed_mut_def

        /// Disjoint mutable editor over the variable region returned by `split_mut()`.
        #(#cfg_attrs)*
        #vis struct #var_edit_ident<'a> {
            var: #library::session::VarSlice<'a>,
        }

        #(#cfg_attrs)*
        #[allow(dead_code)]
        impl<'a> #var_edit_ident<'a> {
            /// Returns the active account byte length (including the 12-byte envelope).
            #[inline(always)]
            pub fn used_len(&self) -> ::core::primitive::u32 {
                self.var.used_len()
            }

            /// Returns unused spare bytes currently available for growth without realloc.
            #[inline(always)]
            pub fn spare_len(&self) -> ::core::primitive::usize {
                self.var.spare_len()
            }

            #(#var_edit_methods)*
        }

        #(#cfg_attrs)*
        #[allow(unexpected_cfgs)]
        impl #name {
            /// Initializes a new Format 1 account directly into `bytes`, returning `used_len`.
            #[inline]
            pub fn init(bytes: &mut [::core::primitive::u8], init: #init_ident<'_>) -> #library::Result<::core::primitive::u32> {
                #library::session::init_slice::<Self>(bytes, init)
            }

            /// Opens a checked immutable view over `bytes` (full Format 1 validation).
            #[inline]
            pub fn read<'a>(bytes: &'a [::core::primitive::u8]) -> #library::Result<#view_ident<'a>> {
                ::core::result::Result::Ok(#view_ident {
                    buf: #library::session::AccountViewBuf::open_checked::<Self>(bytes)?,
                })
            }

            /// Opens an unchecked immutable view over `bytes` (envelope + `MIN_ACCOUNT_LEN` only).
            #[inline]
            pub fn read_unchecked<'a>(bytes: &'a [::core::primitive::u8]) -> #library::Result<#view_ident<'a>> {
                ::core::result::Result::Ok(#view_ident {
                    buf: #library::session::AccountViewBuf::open_unchecked::<Self>(bytes)?,
                })
            }

            /// Opens a checked mutable edit session over `bytes` (full Format 1 validation).
            #[inline]
            pub fn edit<R>(
                bytes: &mut [::core::primitive::u8],
                f: impl ::core::ops::FnOnce(&mut #edit_ident<'_>) -> #library::Result<R>,
            ) -> #library::Result<R> {
                let mut __blubber_session = #edit_ident {
                    buf: #library::session::AccountBuf::open_checked::<Self>(bytes)?,
                };
                f(&mut __blubber_session)
            }

            /// Opens an unchecked mutable edit session over `bytes` (envelope + `MIN_ACCOUNT_LEN` only).
            #[inline(always)]
            pub fn edit_unchecked<R>(
                bytes: &mut [::core::primitive::u8],
                f: impl ::core::ops::FnOnce(&mut #edit_ident<'_>) -> #library::Result<R>,
            ) -> #library::Result<R> {
                let mut __blubber_session = #edit_ident {
                    buf: #library::session::AccountBuf::open_unchecked::<Self>(bytes)?,
                };
                f(&mut __blubber_session)
            }
        }

        #(#cfg_attrs)*
        impl #library::Account for #name {
            type View<'a> = #view_ident<'a>;
            type Edit<'a> = #edit_ident<'a>;

            #[inline]
            fn read<'a>(bytes: &'a [::core::primitive::u8]) -> #library::Result<Self::View<'a>> {
                Self::read(bytes)
            }

            #[inline]
            fn read_unchecked<'a>(bytes: &'a [::core::primitive::u8]) -> #library::Result<Self::View<'a>> {
                Self::read_unchecked(bytes)
            }

            #[inline]
            fn edit<R>(
                bytes: &mut [::core::primitive::u8],
                f: impl ::core::ops::FnOnce(&mut Self::Edit<'_>) -> #library::Result<R>,
            ) -> #library::Result<R> {
                Self::edit(bytes, f)
            }

            #[inline]
            fn edit_unchecked<R>(
                bytes: &mut [::core::primitive::u8],
                f: impl ::core::ops::FnOnce(&mut Self::Edit<'_>) -> #library::Result<R>,
            ) -> #library::Result<R> {
                Self::edit_unchecked(bytes, f)
            }
        }
    };
    let v05_hygienic = crate::hygiene::bindings(&parsed, v05_generated, quote!())?;
    Ok(quote! {
        #base_expansion
        #v05_hygienic
    })
}

pub(crate) fn expand_record(
    attributes: TokenStream,
    input: TokenStream,
    library: &TokenStream,
) -> syn::Result<TokenStream> {
    if !attributes.is_empty() {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "`#[blubber::record]` takes no arguments; use `#[blubber::account(...)]` for root accounts",
        ));
    }
    let base_expansion = crate::schema::expand(attributes, input.clone(), library)?;
    let Ok(mut parsed) = syn::parse2::<ItemStruct>(input) else {
        // `#[blubber::record]` also accepts `#[repr(u8)] enum` (delegated cleanly to `schema::expand`).
        return Ok(base_expansion);
    };

    if !parsed.generics.params.is_empty() {
        return Ok(base_expansion);
    }
    crate::hygiene::normalize(&mut parsed)?;
    let syn::Fields::Named(ref named) = parsed.fields else {
        return Ok(base_expansion);
    };

    let cfg_attrs = forwarded_type_attrs(&parsed.attrs);
    let vis = &parsed.vis;
    let name = &parsed.ident;
    let edit_ident = format_ident!("{name}Edit");
    let fixed_mut_ident = format_ident!("{name}FixedMut");
    let fields: Vec<_> = named.named.iter().collect();
    let n_fields = fields.len();
    let field_types: Vec<_> = fields.iter().map(|f| &f.ty).collect();

    let lib_root = library_root_name(library);
    let mut edit_methods = Vec::with_capacity(n_fields);
    let mut rec_occupied = BTreeSet::from(["replace".to_owned(), "split_fixed_mut".to_owned()]);
    for (idx, field) in fields.iter().enumerate() {
        let f_ident = crate::schema_read::accessor(&field.attrs)?
            .unwrap_or_else(|| field.ident.as_ref().expect("named field").clone());
        let stem = f_ident.unraw().to_string();
        let f_vis = &field.vis;
        let f_ty = &field.ty;
        let setter_ident = format_ident!("set_{stem}");
        reserve_method(&mut rec_occupied, field, stem.clone())?;

        match classify_field(f_ty, lib_root.as_deref()) {
            FieldShape::BuiltinUnconstrained | FieldShape::BuiltinConstrainedFixed => {
                reserve_method(&mut rec_occupied, field, format!("set_{stem}"))?;
                edit_methods.push(quote! {
                    /// Reads this fixed field of the nested record.
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<#f_ty> {
                        self.buf.read_fixed::<#f_ty>(#name::__BLUBBER_V05_REC_FIXED_OFFSETS[#idx])
                    }
                    /// Writes this fixed field in place without calling the byte splicer.
                    #[inline(always)]
                    #f_vis fn #setter_ident(&mut self, value: #f_ty) -> #library::Result<()> {
                        self.buf.write_fixed::<#f_ty>(#name::__BLUBBER_V05_REC_FIXED_OFFSETS[#idx], value)
                    }
                });
            }
            FieldShape::Str => {
                let into_ident = format_ident!("into_{stem}");
                reserve_method(&mut rec_occupied, field, format!("into_{stem}"))?;
                edit_methods.push(quote! {
                    /// Borrows a mutable editor over this nested `Str` field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::Result<#library::session::VarStrMut<'_>> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Str>() };
                        self.buf.var_str(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                    /// Consumes this record handle into a mutable editor over this nested `Str` field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
                    #[inline(always)]
                    #f_vis fn #into_ident(self) -> #library::Result<#library::session::VarStrMut<'a>> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Str>() };
                        self.buf.into_var_mut::<#library::Str>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                });
            }
            FieldShape::List(elem) => {
                let into_ident = format_ident!("into_{stem}");
                reserve_method(&mut rec_occupied, field, format!("into_{stem}"))?;
                edit_methods.push(quote! {
                    /// Borrows a mutable editor over this nested `List` field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::Result<#library::session::VarListMut<'_, #elem>> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::List<#elem>>() };
                        self.buf.var_list::<#elem>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                    /// Consumes this record handle into a mutable editor over this nested `List` field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
                    #[inline(always)]
                    #f_vis fn #into_ident(self) -> #library::Result<#library::session::VarListMut<'a, #elem>> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::List<#elem>>() };
                        self.buf.into_var_mut::<#library::List<#elem>>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                });
            }
            FieldShape::Map(k, v) => {
                let into_ident = format_ident!("into_{stem}");
                reserve_method(&mut rec_occupied, field, format!("into_{stem}"))?;
                edit_methods.push(quote! {
                    /// Borrows a mutable editor over this nested `Map` field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::Result<#library::session::VarMapMut<'_, #k, #v>> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Map<#k, #v>>() };
                        self.buf.var_map::<#k, #v>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                    /// Consumes this record handle into a mutable editor over this nested `Map` field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
                    #[inline(always)]
                    #f_vis fn #into_ident(self) -> #library::Result<#library::session::VarMapMut<'a, #k, #v>> {
                        const { #library::__private::assert_same_type::<#f_ty, #library::Map<#k, #v>>() };
                        self.buf.into_var_mut::<#library::Map<#k, #v>>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                });
            }
            FieldShape::Option(inner) => {
                let into_ident = format_ident!("into_{stem}");
                reserve_method(&mut rec_occupied, field, format!("into_{stem}"))?;
                edit_methods.push(quote! {
                    /// Borrows a mutable editor over this nested `Option` field.
                    #[inline(always)]
                    #f_vis fn #f_ident(&mut self) -> #library::Result<#library::session::VarOptionMut<'_, #inner>> {
                        const { #library::__private::assert_same_type::<#f_ty, ::core::option::Option<#inner>>() };
                        self.buf.var_option::<#inner>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                    /// Consumes this record handle into a mutable editor over this nested `Option` field so chained calls avoid Rust temporary-lifetime errors (`E0716`).
                    #[inline(always)]
                    #f_vis fn #into_ident(self) -> #library::Result<#library::session::VarOptionMut<'a, #inner>> {
                        const { #library::__private::assert_same_type::<#f_ty, ::core::option::Option<#inner>>() };
                        self.buf.into_var_mut::<::core::option::Option<#inner>>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                });
            }
            FieldShape::Generic => {
                let mut_ident = format_ident!("{stem}_mut");
                let into_mut_ident = format_ident!("into_{stem}_mut");
                reserve_method(&mut rec_occupied, field, format!("{stem}_mut"))?;
                reserve_method(&mut rec_occupied, field, format!("into_{stem}_mut"))?;
                reserve_method(&mut rec_occupied, field, format!("set_{stem}"))?;
                edit_methods.push(quote! {
                    /// Reads this nested record field (from fixed prefix or variable region).
                    #[inline(always)]
                    #f_vis fn #f_ident(&self) -> #library::Result<<#f_ty as #library::Schema>::Read<'_>> {
                        if const { #name::__BLUBBER_V05_REC_IS_FIXED[#idx] } {
                            self.buf.read_fixed_schema::<#f_ty>(#name::__BLUBBER_V05_REC_FIXED_OFFSETS[#idx])
                        } else {
                            self.buf.read_var_field::<#f_ty>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                        }
                    }
                    /// Descends into this nested variable field editor by mutable reference
                    /// (compile-time restricted to variable fields).
                    #[inline(always)]
                    #f_vis fn #mut_ident(&mut self) -> #library::Result<<#f_ty as #library::session::VarMutSchema>::VarMut<'_>>
                    where
                        #f_ty: #library::session::VarMutSchema,
                        #library::session::FieldKindCheck<'a, { #name::__BLUBBER_V05_REC_IS_FIXED[#idx] }>: #library::session::IsVariableField<'a>,
                    {
                        self.buf.var_mut::<#f_ty>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                    /// Consumes this record handle and descends into this nested variable field, avoiding Rust temporary-lifetime errors (`E0716`,
                    /// compile-time restricted to variable fields).
                    #[inline(always)]
                    #f_vis fn #into_mut_ident(self) -> #library::Result<<#f_ty as #library::session::VarMutSchema>::VarMut<'a>>
                    where
                        #f_ty: #library::session::VarMutSchema,
                        #library::session::FieldKindCheck<'a, { #name::__BLUBBER_V05_REC_IS_FIXED[#idx] }>: #library::session::IsVariableField<'a>,
                    {
                        self.buf.into_var_mut::<#f_ty>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])
                    }
                    /// Replaces this nested record field atomically (in-place if fixed, via splice if variable).
                    #[inline(always)]
                    #f_vis fn #setter_ident(&mut self, value: <#f_ty as #library::Schema>::Init<'_>) -> #library::Result<()> {
                        if const { #name::__BLUBBER_V05_REC_IS_FIXED[#idx] } {
                            self.buf.write_fixed_schema::<#f_ty>(#name::__BLUBBER_V05_REC_FIXED_OFFSETS[#idx], value)
                        } else {
                            self.buf.var_value::<#f_ty>(#name::__BLUBBER_V05_REC_VAR_ORDS[#idx])?.set(value)
                        }
                    }
                });
            }
        }
    }

    let rec_is_fixed = format_ident!("__BLUBBER_V05_REC_IS_FIXED");
    let (fixed_mut_def, fixed_mut_ctor) = emit_fixed_split_struct(
        &parsed,
        &cfg_attrs,
        &fixed_mut_ident,
        &fields,
        lib_root.as_deref(),
        library,
        &rec_is_fixed,
    )?;
    let record_layout_consts = emit_layout_consts("REC_", &field_types, library, false);
    let v05_generated = quote! {
        #(#cfg_attrs)*
        #[allow(dead_code, unexpected_cfgs)]
        impl #name {
            #record_layout_consts
        }

        /// Nested mutable editor over a `#name` record inside an account.
        #(#cfg_attrs)*
        #vis struct #edit_ident<'a> {
            buf: #library::session::RecordBuf<'a>,
        }

        #(#cfg_attrs)*
        impl<'a> #edit_ident<'a> {
            /// Replaces the entire nested record atomically.
            #[inline]
            pub fn replace(&mut self, value: <#name as #library::Schema>::Init<'_>) -> #library::Result<()> {
                self.buf.replace::<#name>(value)
            }

            /// Splits this nested record's fixed prefix into disjoint mutable cells for every fixed field.
            #[inline]
            pub fn split_fixed_mut(&mut self) -> #library::Result<#fixed_mut_ident<'_>> {
                #[allow(unused_mut, unused_variables)]
                let (mut __blubber_rest, mut __blubber_base) = self.buf.fixed_prefix_mut()?;
                ::core::result::Result::Ok(#fixed_mut_ctor)
            }

            #(#edit_methods)*
        }

        #fixed_mut_def

        #(#cfg_attrs)*
        impl #library::session::VarMutSchema for #name {
            type VarMut<'a> = #edit_ident<'a>;

            #[inline(always)]
            fn from_var_path<'a>(
                var: #library::session::VarSlice<'a>,
                path: #library::session::VarPath,
            ) -> Self::VarMut<'a> {
                #edit_ident {
                    buf: #library::session::RecordBuf::new(
                        var,
                        path,
                        #name::__BLUBBER_V05_REC_FIXED_LEN,
                        #name::__BLUBBER_V05_REC_VAR_COUNT,
                    ),
                }
            }
        }
    };
    let v05_hygienic = crate::hygiene::bindings(&parsed, v05_generated, quote!())?;
    Ok(quote! {
        #base_expansion
        #v05_hygienic
    })
}
