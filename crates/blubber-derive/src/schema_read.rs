//! Local reader methods and account root handles.

use std::collections::BTreeSet;

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::{ext::IdentExt, spanned::Spanned, ItemStruct};

pub(crate) struct Payload {
    pub name: syn::Ident,
    pub enum_owned: syn::Ident,
    pub variant: syn::Ident,
    pub is_tuple: bool,
}

pub(crate) fn view_name(name: &syn::Ident, payload: Option<&Payload>) -> syn::Ident {
    let stem = payload.map_or(name, |payload| &payload.name).unraw();
    format_ident!("{}Ref", stem)
}

pub(crate) fn accessor(attrs: &[syn::Attribute]) -> syn::Result<Option<syn::Ident>> {
    let mut accessor = None;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("blubber")) {
        let mut found = false;
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("accessor") || accessor.is_some() {
                return Err(meta.error("expected accessor = \"name\", without duplicates"));
            }
            let value: syn::LitStr = meta.value()?.parse()?;
            let mut name = syn::parse_str::<syn::Ident>(&value.value()).map_err(|_| {
                syn::Error::new_spanned(&value, "accessor must be a Rust identifier")
            })?;
            name.set_span(value.span());
            accessor = Some(name);
            found = true;
            Ok(())
        })?;
        if !found {
            return Err(syn::Error::new_spanned(
                attr,
                "expected accessor = \"name\"",
            ));
        }
    }
    Ok(accessor)
}

pub(crate) fn expand(
    item: &ItemStruct,
    library: &TokenStream,
    account: bool,
    payload: Option<&Payload>,
) -> syn::Result<TokenStream> {
    let lifetime = crate::hygiene::lifetime(item);
    let name = &item.ident;
    let ref_name = view_name(name, payload);
    let owned_name = format_ident!("{}Owned", name.unraw());
    let visibility = &item.vis;
    let (owned_return, owned_conversion) = match payload {
        Some(payload) => {
            let enum_owned = &payload.enum_owned;
            let variant = &payload.variant;
            let fields = item
                .fields
                .iter()
                .map(|field| &field.ident)
                .collect::<Vec<_>>();
            let constructed = if payload.is_tuple {
                quote!(#enum_owned::#variant(#(#fields),*))
            } else {
                quote!(#enum_owned::#variant { #(#fields),* })
            };
            (
                enum_owned,
                quote! {
                    let #owned_name { #(#fields),* } = owned;
                    ::core::result::Result::Ok(#constructed)
                },
            )
        }
        None => (&owned_name, quote!(::core::result::Result::Ok(owned))),
    };
    let attributes = item
        .attrs
        .iter()
        .filter(|attr| {
            ["cfg", "cfg_attr", "allow", "warn", "deny", "forbid"]
                .iter()
                .any(|name| attr.path().is_ident(name))
        })
        .collect::<Vec<_>>();
    let reserved = [
        "reborrow",
        "validate",
        "used_len",
        "storage_len",
        "to_owned",
    ];
    let mut occupied = reserved
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    if account {
        occupied.insert("verify".to_owned());
    }
    let mut reads = Vec::new();
    let mut offset_assertions = Vec::new();
    let mut field_contracts = Vec::new();
    let index_local = crate::fresh_ident(item, "__blubber_index");
    let offset_local = crate::fresh_ident(item, "__blubber_offset");
    for (index, field) in item.fields.iter().enumerate() {
        let ident = field.ident.as_ref().expect("named field");
        let accessor = accessor(&field.attrs)?.unwrap_or_else(|| ident.clone());
        let plain = accessor.unraw().to_string();
        if !occupied.insert(plain.clone()) {
            return Err(syn::Error::new_spanned(
                field,
                format!(
                    "accessor collision for `{plain}`; use #[blubber(accessor = \"other_name\")]"
                ),
            ));
        }
        let ty = &field.ty;
        let vis = &field.vis;
        let ordinal = index as u16;
        let docs = field
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("doc"))
            .collect::<Vec<_>>();
        let read_doc = format!(
            "Reads `{}`, reporting detected corruption with its account offset.",
            ident.unraw()
        );
        let receiver = if account { quote!(&self) } else { quote!(self) };
        let read_expr = if item.generics.params.is_empty() {
            quote!(self.view.read_concrete_field::<#name, #ordinal>())
        } else {
            quote!(self.view.field(#ordinal)?.read::<#ty>())
        };
        reads.push(quote_spanned! { field.span()=>
            #(#docs)*
            #[doc = #read_doc]
            #[allow(dead_code)]
            #[inline(always)]
            #vis fn #accessor(#receiver) -> #library::Result<<#ty as #library::Schema>::Read<#lifetime>> {
                #read_expr
            }
        });
        let preceding = item
            .fields
            .iter()
            .take(index)
            .map(|f| &f.ty)
            .collect::<Vec<_>>();
        let fixed_position = if preceding.is_empty() {
            quote!((0u16, 0u32))
        } else {
            quote!({
                let mut #index_local = 0u16;
                let mut #offset_local = 0u32;
                #(if let ::core::option::Option::Some(width) = <#preceding as #library::Schema>::FIXED_SIZE {
                    #index_local += 1;
                    #offset_local += width;
                })*
                (#index_local, #offset_local)
            })
        };
        if item.generics.params.is_empty() {
            offset_assertions.push(quote! {
                #(#attributes)*
                const _: () = {
                    if <#ty as #library::Schema>::FIXED_SIZE.is_some() {
                        let (index, offset) = #fixed_position;
                        let table = #library::__layout_of!(#name);
                        let (::core::option::Option::Some(words), ::core::option::Option::Some(fields_start)) =
                            (table.flat_words(), table.flat_header(5))
                        else {
                            ::core::panic!("expected flat schema table");
                        };
                        ::core::assert!(offset == words[fields_start as ::core::primitive::usize
                            + index as ::core::primitive::usize * 8 + 2],
                            "generated const offset differs from schema-table field offset");
                    }
                };
            });
        }
        field_contracts.push(quote! {
            #(#attributes)*
            impl #library::__private::ProjectField<#ordinal> for #name {
                type Field = #ty;
                const FIXED: ::core::option::Option<(::core::primitive::u16, ::core::primitive::u32)> =
                    if <#ty as #library::Schema>::FIXED_SIZE.is_some() {
                        ::core::option::Option::Some(#fixed_position)
                    } else { ::core::option::Option::None };
            }
        });
    }
    let storage_field = account.then(
        || quote! { used_len: ::core::primitive::u32, storage_len: ::core::primitive::u32, root_origin: ::core::primitive::bool, },
    );
    let root_verify = account.then(|| {
        quote! {
            /// Verifies the complete loaded account root, excluding spare storage.
            /// Bare account subtrees return `InvalidBoundary`; use `validate()` there.
            pub fn verify(&self) -> #library::Result<()> {
                if !self.root_origin {
                    return ::core::result::Result::Err(#library::ErrorKind::InvalidBoundary.into());
                }
                self.view.validate()
            }
        }
    });
    let lengths = account.then(|| {
        quote! {
            /// Logical account length, including the twelve-byte envelope.
            pub fn used_len(&self) -> ::core::primitive::u32 {
                self.used_len
            }
            /// Loaded storage length, or envelope plus root length for a bare schema read.
            pub fn storage_len(&self) -> ::core::primitive::u32 { self.storage_len }
        }
    });
    let ref_doc = format!(
        "Copyable checked reader for `{}`; fields validate lazily.",
        name.unraw()
    );
    let receiver = if account { quote!(&self) } else { quote!(self) };
    Ok(quote! {
        #(#offset_assertions)*
        #(#field_contracts)*
        #(#attributes)*
        #[doc = #ref_doc]
        #[derive(::core::clone::Clone, ::core::marker::Copy)]
        #[forbid(unsafe_code)]
        #visibility struct #ref_name<#lifetime> { view: #library::View<#lifetime>, #storage_field }
        #(#attributes)*
        impl<#lifetime> ::core::fmt::Debug for #ref_name<#lifetime> {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.debug_struct(::core::stringify!(#ref_name)).finish_non_exhaustive()
            }
        }

        #(#attributes)*
        #[forbid(unsafe_code)]
        impl<#lifetime> #ref_name<#lifetime> {
            #(#reads)*
            /// Checks every boundary and leaf in this exact subtree.
            pub fn validate(#receiver) -> #library::Result<()> { self.view.validate_complete::<#name>() }
            #library::__private::with_alloc! {
                /// Validates and copies this subtree, returning allocation failures.
                #[allow(dead_code)]
                pub fn to_owned(&self) -> #library::Result<#owned_return> {
                    let owned = <#name as #library::OwnedSchema>::decode_owned(self.view)?;
                    #owned_conversion
                }
            }
            #root_verify
            #lengths
        }
    })
}
