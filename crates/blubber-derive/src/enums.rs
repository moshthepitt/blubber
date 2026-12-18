//! Declaration checks and wire metadata shared by both enum derives.

use std::collections::BTreeSet;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{
    ext::IdentExt, punctuated::Punctuated, Attribute, Data, DeriveInput, Expr, Fields, Ident, Lit,
    Meta, Token,
};

pub(crate) struct Variant<'a> {
    pub tag: u8,
    pub ident: &'a Ident,
    pub attrs: &'a [Attribute],
    pub fields: &'a Fields,
}

pub(crate) fn parse_padded(input: &DeriveInput) -> syn::Result<bool> {
    let mut padded = false;
    for attr in &input.attrs {
        if !attr.path().is_ident("blubber") {
            continue;
        }
        let args = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        if args.len() != 1 || !matches!(&args[0], Meta::Path(path) if path.is_ident("padded")) {
            return Err(syn::Error::new_spanned(
                attr,
                "expected #[blubber(padded)] on a #[derive(blubber::Fixed)] enum",
            ));
        }
        if padded {
            return Err(syn::Error::new_spanned(
                attr,
                "duplicate #[blubber(padded)] attribute",
            ));
        }
        padded = true;
    }
    Ok(padded)
}

pub(crate) fn variants(input: &DeriveInput, fixed: bool) -> syn::Result<Vec<Variant<'_>>> {
    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(input, "expected an enum"));
    };
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "generic enums are unsupported",
        ));
    }
    if !fixed {
        if let Some(attr) = input
            .attrs
            .iter()
            .find(|attr| attr.path().is_ident("blubber"))
        {
            return Err(syn::Error::new_spanned(
                attr,
                "#[blubber(padded)] is only supported on #[derive(blubber::Fixed)] enums",
            ));
        }
    }
    let reprs = input
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("repr"));
    let mut repr_u8 = false;
    for attr in reprs {
        let repr = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        if repr.len() != 1
            || !matches!(&repr[0], Meta::Path(path) if path.is_ident("u8"))
            || repr_u8
        {
            return Err(syn::Error::new_spanned(attr, "enum requires #[repr(u8)]"));
        }
        repr_u8 = true;
    }
    if !repr_u8 {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "enum requires #[repr(u8)]",
        ));
    }
    if data.variants.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "enum requires at least one variant",
        ));
    }

    let mut declared = BTreeSet::new();
    let mut variants = Vec::new();
    for variant in &data.variants {
        validate_attributes(&variant.attrs, false)?;
        let Some((_, expr)) = &variant.discriminant else {
            return Err(syn::Error::new_spanned(
                &variant.ident,
                "variant requires an explicit integer tag",
            ));
        };
        let Expr::Lit(syn::ExprLit {
            lit: Lit::Int(tag), ..
        }) = expr
        else {
            return Err(syn::Error::new_spanned(
                expr,
                "variant tag must be an integer literal in 0..=255",
            ));
        };
        let tag = tag.base10_parse::<u8>().map_err(|_| {
            syn::Error::new_spanned(tag, "variant tag must be an integer literal in 0..=255")
        })?;
        if !declared.insert(tag) {
            return Err(syn::Error::new_spanned(
                expr,
                format!("duplicate enum tag {tag}"),
            ));
        }
        match &variant.fields {
            Fields::Named(fields) if fields.named.is_empty() => {
                return Err(syn::Error::new_spanned(
                    fields,
                    "use a unit variant without braces",
                ));
            }
            Fields::Unnamed(fields) if fields.unnamed.is_empty() => {
                return Err(syn::Error::new_spanned(
                    fields,
                    "use a unit variant without parentheses",
                ));
            }
            _ => {}
        }
        for field in &variant.fields {
            validate_attributes(&field.attrs, !fixed && variant.fields.len() > 1)?;
        }
        variants.push(Variant {
            tag,
            ident: &variant.ident,
            attrs: &variant.attrs,
            fields: &variant.fields,
        });
    }
    variants.sort_unstable_by_key(|variant| variant.tag);
    Ok(variants)
}

fn validate_attributes(attrs: &[Attribute], accessor: bool) -> syn::Result<()> {
    for attr in attrs {
        if attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr") {
            return Err(syn::Error::new_spanned(attr, "conditional enum variants and payload fields are unsupported; condition the whole enum instead"));
        }
        if attr.path().is_ident("blubber") && !accessor {
            return Err(syn::Error::new_spanned(
                attr,
                "accessor override requires a field of a multi-field schema variant",
            ));
        }
    }
    Ok(())
}

impl Variant<'_> {
    pub(crate) fn payload_name(&self, name: &Ident) -> Ident {
        format_ident!("{}{}", name.unraw(), self.ident.unraw())
    }

    pub(crate) fn backing_name(&self, input: &DeriveInput) -> Ident {
        crate::fresh_ident(
            input,
            &format!("__Blubber{}Payload{}", input.ident.unraw(), self.tag),
        )
    }

    /// Uses declaration shape for an arm declaration, pattern, or expression.
    pub(crate) fn arm(
        &self,
        head: TokenStream,
        values: impl IntoIterator<Item = TokenStream>,
        field_attrs: bool,
    ) -> TokenStream {
        let ident = self.ident;
        match self.fields {
            Fields::Unit => quote!(#head #ident),
            Fields::Unnamed(fields) => {
                let values = fields.unnamed.iter().zip(values).map(|(field, value)| {
                    let attrs = field
                        .attrs
                        .iter()
                        .filter(|attr| field_attrs && attr.path().is_ident("doc"));
                    quote!(#(#attrs)* #value)
                });
                quote!(#head #ident(#(#values),*))
            }
            Fields::Named(fields) => {
                let values = fields.named.iter().zip(values).map(|(field, value)| {
                    let ident = &field.ident;
                    let attrs = field
                        .attrs
                        .iter()
                        .filter(|attr| field_attrs && attr.path().is_ident("doc"));
                    let doc = field_attrs.then(|| quote!(#[doc = "Variant payload field."]));
                    quote!(#(#attrs)* #doc #ident: #value)
                });
                quote!(#head #ident { #(#values),* })
            }
        }
    }

    pub(crate) fn bindings(&self) -> Vec<Ident> {
        (0..self.fields.len())
            .map(|index| format_ident!("field_{index}"))
            .collect()
    }

    pub(crate) fn payload(&self, input: &DeriveInput) -> Option<syn::Type> {
        self.fields.iter().next().map(|field| {
            if self.fields.len() == 1 {
                field.ty.clone()
            } else {
                let backing = self.backing_name(input);
                syn::parse_quote!(#backing)
            }
        })
    }

    pub(crate) fn is_tuple(&self) -> bool {
        matches!(self.fields, Fields::Unnamed(_))
    }

    pub(crate) fn backing_field_idents(&self) -> Vec<Ident> {
        match self.fields {
            Fields::Named(fields) => fields
                .named
                .iter()
                .map(|field| field.ident.as_ref().expect("named field").clone())
                .collect(),
            Fields::Unnamed(fields) => (0..fields.unnamed.len())
                .map(|index| format_ident!("f{index}"))
                .collect(),
            Fields::Unit => Vec::new(),
        }
    }
}

pub(crate) fn metadata(
    input: &DeriveInput,
    variants: &[Variant<'_>],
    library: &TokenStream,
    fixed: bool,
    padded: bool,
) -> TokenStream {
    let payloads = variants
        .iter()
        .map(|variant| variant.payload(input))
        .collect::<Vec<_>>();
    let children = children(&payloads.iter().flatten().collect::<Vec<_>>(), library);
    let tags = variants.iter().map(|variant| variant.tag as u32);
    let presence = payloads.iter().map(|payload| u32::from(payload.is_some()));
    let descriptors = variants.iter().zip(&payloads).map(|(variant, payload)| {
        let tag = variant.tag;
        let payload = if let Some(ty) = payload {
            quote!(::core::option::Option::Some(<#ty as #library::Schema>::WIRE_DESCRIPTOR))
        } else {
            quote!(::core::option::Option::None)
        };
        quote!(#library::identity::WireVariant { tag: #tag, payload: #payload })
    });
    let count = variants.len();
    let count_word = count as u32;
    let name = &input.ident;
    let (kind, width, fixed_size, minimum) = if fixed {
        let width = quote!(<Self as #library::Fixed>::SIZE);
        (
            quote!(Fixed),
            width.clone(),
            quote!(::core::option::Option::Some(#width)),
            width,
        )
    } else {
        let sizes = payloads.iter().map(|payload| {
            payload.as_ref().map_or_else(
                || quote!(0u32),
                |ty| quote!(<#ty as #library::Schema>::MIN_SIZE),
            )
        });
        let minimum = quote!(#library::__private::enum_minimum(&[#(#sizes),*]));
        (
            quote!(Variable),
            quote!(0u32),
            quote!(::core::option::Option::None),
            minimum,
        )
    };
    let wire_descriptor = if padded {
        quote!(&#library::identity::WireDescriptor::PaddedEnum { variants: &[#(#descriptors),*] })
    } else {
        quote!(&#library::identity::WireDescriptor::Enum { kind: Self::KIND, variants: &[#(#descriptors),*] })
    };
    let enum_name_str = name.unraw().to_string();
    let enum_docs = crate::extract_docs(&input.attrs);
    let meta_variants: Vec<TokenStream> = variants
        .iter()
        .map(|variant| {
            let v_name = variant.ident.unraw().to_string();
            let v_tag = variant.tag;
            let v_docs = crate::extract_docs(variant.attrs);
            let payload_meta = match variant.fields {
                Fields::Unit => quote!(#library::meta::VariantPayloadMeta::Unit),
                Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                    let ty = &fields.unnamed[0].ty;
                    quote!(#library::meta::VariantPayloadMeta::Tuple(<#ty as #library::Schema>::META))
                }
                Fields::Unnamed(_) | Fields::Named(_) => {
                    let field_list: Vec<_> = variant.fields.iter().collect();
                    let ftypes: Vec<_> = field_list.iter().map(|f| &f.ty).collect();
                    let f_metas: Vec<TokenStream> = field_list
                        .iter()
                        .enumerate()
                        .map(|(i, f)| {
                            let fname = match &f.ident {
                                Some(ident) => ident.unraw().to_string(),
                                None => i.to_string(),
                            };
                            let fty = &f.ty;
                            let fdocs = crate::extract_docs(&f.attrs);
                            let prefix_tys = &ftypes[..i];
                            quote! {
                                #library::meta::FieldMeta {
                                    name: #fname,
                                    fixed_offset: const {
                                        if <#fty as #library::Schema>::FIXED_SIZE.is_some() {
                                            let mut acc: ::core::primitive::u32 = 0;
                                            #(
                                                if let ::core::option::Option::Some(sz) = <#prefix_tys as #library::Schema>::FIXED_SIZE {
                                                    acc += sz;
                                                }
                                            )*
                                            ::core::option::Option::Some(acc)
                                        } else {
                                            ::core::option::Option::None
                                        }
                                    },
                                    docs: &[#(#fdocs),*],
                                    schema: <#fty as #library::Schema>::META,
                                }
                            }
                        })
                        .collect();
                    quote!(#library::meta::VariantPayloadMeta::Struct(&[#(#f_metas),*]))
                }
            };
            quote! {
                #library::meta::VariantMeta {
                    name: #v_name,
                    tag: #v_tag,
                    docs: &[#(#v_docs),*],
                    payload: #payload_meta,
                }
            }
        })
        .collect();
    quote! {
        const KIND: #library::Kind = #library::Kind::#kind;
        const FIXED_SIZE: ::core::option::Option<::core::primitive::u32> = #fixed_size;
        const MIN_SIZE: ::core::primitive::u32 = #minimum;
        const WIRE_DESCRIPTOR: &'static #library::identity::WireDescriptor = #wire_descriptor;
        #library::__private::with_meta! {
            const META: &'static #library::meta::SchemaMeta = &#library::meta::SchemaMeta::Enum {
                name: #enum_name_str,
                fixed: #fixed,
                padded: #padded,
                docs: &[#(#enum_docs),*],
                variants: &[#(#meta_variants),*],
            };
        }
        const LAYOUT: &'static #library::__private::Layout = &#library::__layout_of!(#name);
        type __Children = #children;
        const __LEN: ::core::primitive::usize =
            <Self::__Children as #library::__private::SchemaList>::LEN + 8 * (1 + #count);
        const __HEADER: &'static [::core::primitive::u32] =
            &[11, #width, 0, #count_word, 0, 0, 0, 0, #(#tags, #presence),*];
    }
}

fn children(payloads: &[&syn::Type], library: &TokenStream) -> TokenStream {
    if payloads.len() <= 8 {
        return crate::schema::children(payloads.iter().copied(), library);
    }
    let head = payloads[0];
    let (left, right) = payloads[1..].split_at(payloads.len() / 2);
    let left = children(left, library);
    let right = children(right, library);
    quote!(#library::__private::Split<#head, #left, #right>)
}
