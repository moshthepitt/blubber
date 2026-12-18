//! Borrowed variable enums and their exclusive projections.

use std::collections::BTreeSet;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{ext::IdentExt, DeriveInput, Ident, ItemEnum};

use crate::{enums::Variant, schema_read::Payload};

struct Names<'a> {
    input: &'a DeriveInput,
    library: &'a TokenStream,
    lifetime: syn::Lifetime,
    init: Ident,
    read: Ident,
    owned: Ident,
}

impl<'a> Names<'a> {
    fn new(input: &'a DeriveInput, library: &'a TokenStream) -> Self {
        let stem = input.ident.unraw();
        Self {
            input,
            library,
            lifetime: crate::hygiene::lifetime(input),
            init: format_ident!("{stem}Init"),
            read: format_ident!("{stem}Ref"),
            owned: format_ident!("{stem}Owned"),
        }
    }
}

pub(crate) fn expand(item: ItemEnum, library: &TokenStream) -> syn::Result<TokenStream> {
    let mut input: DeriveInput = syn::parse2(quote!(#item))?;
    crate::hygiene::fixed_self(&mut input)?;
    let types = crate::hygiene::field_types(&mut input, library)?;
    let variants = crate::enums::variants(&input, false)?;
    let names = Names::new(&input, library);
    let generated = generate(&names, &variants)?;
    crate::hygiene::bindings(&input, generated, types)
}

fn generate(names: &Names<'_>, variants: &[Variant<'_>]) -> syn::Result<TokenStream> {
    let Names {
        input,
        library,
        lifetime,
        init,
        read,
        owned,
    } = names;
    let name = &input.ident;
    let visibility = &input.vis;
    let attributes = input
        .attrs
        .iter()
        .filter(|attr| !attr.path().is_ident("repr"));
    let conditions = input
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr"))
        .collect::<Vec<_>>();
    let lints = input
        .attrs
        .iter()
        .filter(|attr| {
            attr.path().is_ident("allow")
                || attr.path().is_ident("warn")
                || attr.path().is_ident("deny")
                || attr.path().is_ident("forbid")
        })
        .collect::<Vec<_>>();
    let has_payload = variants.iter().any(|variant| !variant.fields.is_empty());
    let declaration = has_payload.then(|| quote!(<#lifetime>));
    let mut occupied_types = [name, init, read, owned]
        .into_iter()
        .map(|ident| ident.unraw().to_string())
        .collect::<BTreeSet<_>>();

    let mut init_arms = Vec::new();
    let mut ref_arms = Vec::new();
    let mut init_debug = Vec::new();
    let mut ref_debug = Vec::new();
    let mut owned_arms = Vec::new();
    let mut read_arms = Vec::new();
    let mut measure_arms = Vec::new();
    let mut encode_arms = Vec::new();
    let mut from_ref_arms = Vec::new();
    let mut decode_arms = Vec::new();
    let mut measure_owned_arms = Vec::new();
    let mut encode_owned_arms = Vec::new();
    let mut payloads = TokenStream::new();
    let mut helpers = TokenStream::new();
    let mut owned_helpers = TokenStream::new();

    for variant in variants {
        let ident = variant.ident;
        let tag = variant.tag;
        let docs = variant
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("doc"))
            .collect::<Vec<_>>();
        let doc = format!("Wire variant with tag {tag}.");
        let declaration = |arm: TokenStream| quote!(#(#docs)* #[doc = #doc] #arm);
        let fields = variant
            .fields
            .iter()
            .map(|field| &field.ty)
            .collect::<Vec<_>>();
        let field_types = |trait_path: TokenStream, assoc: &Ident, lifetime: TokenStream| {
            fields
                .iter()
                .map(move |ty| quote!(<#ty as #trait_path>::#assoc #lifetime))
                .collect::<Vec<_>>()
        };
        init_arms.push(declaration(variant.arm(
            quote!(),
            field_types(
                quote!(#library::Schema),
                &format_ident!("Init"),
                quote!(<#lifetime>),
            ),
            true,
        )));
        owned_arms.push(declaration(variant.arm(
            quote!(),
            field_types(
                quote!(#library::OwnedSchema),
                &format_ident!("Owned"),
                quote!(),
            ),
            true,
        )));

        let (init_pattern, ref_pattern) = match variant.fields {
            syn::Fields::Unit => (quote!(Self::#ident), quote!(Self::#ident)),
            syn::Fields::Unnamed(_) => (quote!(Self::#ident(..)), quote!(Self::#ident(..))),
            syn::Fields::Named(_) if fields.len() == 1 => {
                (quote!(Self::#ident { .. }), quote!(Self::#ident { .. }))
            }
            syn::Fields::Named(_) => (quote!(Self::#ident { .. }), quote!(Self::#ident(..))),
        };
        let variant_name = ident.unraw().to_string();
        init_debug.push(quote!(#init_pattern => #variant_name));
        ref_debug.push(quote!(#ref_pattern => #variant_name));

        let Some(payload) = variant.payload(input) else {
            ref_arms.push(declaration(quote!(#ident)));
            read_arms.push(quote!(#tag => ::core::result::Result::Ok(#read::#ident)));
            measure_arms.push(quote!(#init::#ident => ::core::result::Result::Ok(1)));
            encode_arms.push(quote!(#init::#ident => #library::__private::encode_enum(#tag, destination, |_| {})));
            from_ref_arms.push(quote!(#read::#ident => ::core::result::Result::Ok(#owned::#ident)));
            decode_arms.push(quote!(#tag => ::core::result::Result::Ok(#owned::#ident)));
            measure_owned_arms.push(quote!(#owned::#ident => ::core::result::Result::Ok(1)));
            encode_owned_arms.push(quote!(#owned::#ident => #library::__private::encode_enum(#tag, destination, |_| {})));
            continue;
        };

        let bindings = variant.bindings();
        let (ref_arm, read_value, owned_from_ref, owned_from_view) = if fields.len() == 1 {
            let ref_arm = variant.arm(
                quote!(),
                field_types(
                    quote!(#library::Schema),
                    &format_ident!("Read"),
                    quote!(<#lifetime>),
                ),
                true,
            );
            let read_value = variant.arm(
                quote!(#read::),
                [quote!(payload.read::<#payload>()?)],
                false,
            );
            let pattern = variant.arm(quote!(#read::), [quote!(read)], false);
            let converted = variant.arm(
                quote!(#owned::),
                [quote!(<#payload as #library::OwnedSchema>::__read_to_owned(read)?)],
                false,
            );
            let decoded = variant.arm(
                quote!(#owned::),
                [quote!(<#payload as #library::OwnedSchema>::decode_owned(payload)?)],
                false,
            );
            (
                ref_arm,
                read_value,
                quote!(#pattern => ::core::result::Result::Ok(#converted)),
                quote!(::core::result::Result::Ok(#decoded)),
            )
        } else {
            let config = Payload {
                name: variant.payload_name(name),
                enum_owned: owned.clone(),
                variant: ident.clone(),
                is_tuple: variant.is_tuple(),
            };
            let payload_ref = crate::schema_read::view_name(name, Some(&config));
            if !occupied_types.insert(payload_ref.to_string()) {
                return Err(syn::Error::new_spanned(
                    ident,
                    format!("enum companion type collision for `{payload_ref}`"),
                ));
            }
            let backing = variant.backing_name(input);
            let backing_owned = format_ident!("{backing}Owned");
            let backing_fields = variant.backing_field_idents();
            let field_defs =
                variant
                    .fields
                    .iter()
                    .zip(&backing_fields)
                    .map(|(field, field_ident)| {
                        let attrs = &field.attrs;
                        let ty = &field.ty;
                        quote!(#(#attrs)* pub #field_ident: #ty)
                    });
            payloads.extend(crate::schema::expand_payload(
                quote! {
                    #(#conditions)*
                    #(#lints)*
                    #[doc(hidden)]
                    #visibility struct #backing { #(#field_defs),* }
                },
                library,
                &config,
            )?);
            let owned_arm = variant.arm(
                quote!(#owned::),
                backing_fields.iter().map(|field| quote!(#field)),
                false,
            );
            (
                quote!(#ident(#payload_ref<#lifetime>)),
                quote!(#read::#ident(payload.read::<#payload>()?)),
                quote!(#read::#ident(read) => read.to_owned()),
                quote! {
                    let #backing_owned { #(#backing_fields),* } =
                        <#payload as #library::OwnedSchema>::decode_owned(payload)?;
                    ::core::result::Result::Ok(#owned_arm)
                },
            )
        };

        ref_arms.push(declaration(ref_arm));
        from_ref_arms.push(owned_from_ref);
        let read_helper = format_ident!("__read_tag_{tag}");
        let decode_helper = format_ident!("__decode_tag_{tag}");
        let helper_inline = if variants.len() > 4 {
            quote!(#[inline(never)])
        } else {
            quote!(#[inline(always)])
        };
        read_arms.push(
            quote!(#tag => Self::#read_helper(payload.ok_or(#library::ErrorKind::InvalidSchema)?)),
        );
        decode_arms.push(quote!(#tag => Self::#decode_helper(payload.ok_or(#library::ErrorKind::InvalidSchema)?)));
        helpers.extend(quote! {
            #helper_inline
            fn #read_helper<#lifetime>(payload: #library::View<#lifetime>) -> #library::Result<#read<#lifetime>> {
                ::core::result::Result::Ok(#read_value)
            }
        });
        owned_helpers.extend(quote! {
            #helper_inline
            fn #decode_helper(payload: #library::View<'_>) -> #library::Result<#owned> {
                #owned_from_view
            }
        });

        let mut codecs = |owned_codec| {
            let ty = if owned_codec { owned } else { init };
            let (measure, encode, assoc) = if owned_codec {
                ("measure_owned", "encode_owned", format_ident!("Owned"))
            } else {
                ("measure", "encode", format_ident!("Init"))
            };
            let measure_helper = format_ident!("__{measure}_tag_{tag}");
            let encode_helper = format_ident!("__{encode}_tag_{tag}");
            let measure = format_ident!("{measure}");
            let encode = format_ident!("{encode}");
            let trait_path = if owned_codec {
                quote!(#library::OwnedSchema)
            } else {
                quote!(#library::Schema)
            };
            let types = field_types(
                trait_path.clone(),
                &assoc,
                if owned_codec {
                    quote!()
                } else {
                    quote!(<#lifetime>)
                },
            );
            let lifetime = (!owned_codec).then(|| quote!(<#lifetime>));
            let pattern = variant.arm(
                quote!(#ty::),
                bindings.iter().map(|binding| quote!(#binding)),
                false,
            );
            let (measure_payload, encode_payload) = match fields.as_slice() {
                [field] => {
                    let binding = &bindings[0];
                    (
                        quote!(<#field as #trait_path>::#measure(#binding)),
                        quote!(<#field as #trait_path>::#encode(#binding, payload)),
                    )
                }
                _ => {
                    let adapter = if owned_codec {
                        quote!(owned)
                    } else {
                        quote!(borrowed)
                    };
                    let representation = crate::product::types(&fields, library);
                    let input = crate::product::bind(&fields, &bindings, adapter, library);
                    (
                        quote!(#library::__private::product::#measure::<#representation>(&#input)),
                        quote!(#library::__private::product::#encode::<#representation>(&#input, payload)),
                    )
                }
            };
            let targets = if owned_codec {
                (
                    &mut measure_owned_arms,
                    &mut encode_owned_arms,
                    &mut owned_helpers,
                )
            } else {
                (&mut measure_arms, &mut encode_arms, &mut helpers)
            };
            targets
                .0
                .push(quote!(#pattern => Self::#measure_helper(#(#bindings),*)));
            targets
                .1
                .push(quote!(#pattern => Self::#encode_helper(destination, #(#bindings),*)));
            targets.2.extend(quote! {
                #[inline(never)]
                fn #measure_helper #lifetime (#(#bindings: &#types),*) -> #library::Result<::core::primitive::u32> {
                    #library::__private::checked_add(1, #measure_payload?)
                }

                #[inline(never)]
                fn #encode_helper #lifetime (destination: &mut [::core::primitive::u8], #(#bindings: &#types),*) {
                    #library::__private::encode_enum(#tag, destination, |payload| #encode_payload);
                }
            });
        };
        codecs(false);
        codecs(true);
    }

    let metadata = crate::enums::metadata(input, variants, library, false, false);
    let root = crate::schema::root(name, library);
    let payload_binding = if has_payload {
        quote!(payload)
    } else {
        quote!(_)
    };
    Ok(quote! {
        #(#attributes)*
        /// Marker for a variable-width tagged schema.
        #[forbid(unsafe_code)]
        #visibility struct #name;

        #(#conditions)*
        #(#lints)*
        /// Borrowed input for encoding a tagged value.
        #[derive(::core::clone::Clone, ::core::marker::Copy)]
        #[forbid(unsafe_code)]
        #visibility enum #init #declaration { #(#init_arms),* }

        #(#conditions)*
        #(#lints)*
        /// Checked tag and lazy active payload.
        #[derive(::core::clone::Clone, ::core::marker::Copy)]
        #[forbid(unsafe_code)]
        #visibility enum #read #declaration { #(#ref_arms),* }

        #(#conditions)*
        #(#lints)*
        impl #declaration ::core::fmt::Debug for #init #declaration {
            fn fmt(&self, formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                formatter.debug_struct(match self { #(#init_debug),* }).finish_non_exhaustive()
            }
        }

        #(#conditions)*
        #(#lints)*
        impl #declaration ::core::fmt::Debug for #read #declaration {
            fn fmt(&self, formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                formatter.debug_struct(match self { #(#ref_debug),* }).finish_non_exhaustive()
            }
        }

        #library::__private::with_alloc! {
            #(#conditions)*
            #(#lints)*
            /// Owned active tag and payload.
            #[forbid(unsafe_code)]
            #visibility enum #owned { #(#owned_arms),* }

            #(#conditions)*
            #(#lints)*
            impl #declaration #read #declaration {
                /// Validates and copies the active payload.
                pub fn to_owned(&self) -> #library::Result<#owned> {
                    match self { #(#from_ref_arms),* }
                }
            }
        }

        #payloads

        #(#conditions)*
        #[forbid(unsafe_code)]
        const _: () = {
            const _: () = #library::__private::assert_schema::<#name>(#library::__private::MAX_DEPTH);
            #root
            impl #name {
                #helpers
                #library::__private::with_alloc! { #owned_helpers }
            }

            impl #library::Schema for #name {
                #metadata
                const __ENCODER_AUDITED: ::core::primitive::bool =
                    <Self::__Children as #library::__private::SchemaList>::ENCODER_AUDITED;
                const __MEASURE_REUSABLE: ::core::primitive::bool =
                    <Self::__Children as #library::__private::SchemaList>::MEASURE_REUSABLE;
                type Init<#lifetime> = #init #declaration;
                type Read<#lifetime> = #read #declaration;
                type Removed = ();

                fn read<#lifetime>(view: #library::View<#lifetime>) -> #library::Result<Self::Read<#lifetime>> {
                    let (tag, #payload_binding) = view.__enum_parts::<Self>()?;
                    match tag {
                        #(#read_arms,)*
                        _ => ::core::result::Result::Err(#library::ErrorKind::InvalidSchema.into()),
                    }
                }

                fn read_removed(view: #library::View<'_>) -> #library::Result<()> {
                    view.validate()
                }

                fn measure(init: &Self::Init<'_>) -> #library::Result<::core::primitive::u32> {
                    match init { #(#measure_arms),* }
                }

                fn encode(init: &Self::Init<'_>, destination: &mut [::core::primitive::u8]) {
                    match init { #(#encode_arms),* }
                }
            }

            impl #library::session::VarMutSchema for #name {
                type VarMut<'__m> = #library::session::VarValueMut<'__m, Self>;

                #[inline(always)]
                fn from_var_path<'__m>(
                    var: #library::session::VarSlice<'__m>,
                    path: #library::session::VarPath,
                ) -> Self::VarMut<'__m> {
                    #library::session::VarValueMut::from_parts(var, path)
                }
            }

            #library::__private::with_alloc! {
                impl #library::OwnedSchema for #name {
                    type Owned = #owned;

                    fn __read_to_owned(read: &Self::Read<'_>) -> #library::Result<Self::Owned> {
                        read.to_owned()
                    }

                    fn measure_owned(value: &Self::Owned) -> #library::Result<::core::primitive::u32> {
                        match value { #(#measure_owned_arms),* }
                    }

                    fn encode_owned(value: &Self::Owned, destination: &mut [::core::primitive::u8]) {
                        match value { #(#encode_owned_arms),* }
                    }

                    fn decode_owned(view: #library::View<'_>) -> #library::Result<Self::Owned> {
                        let (tag, #payload_binding) = view.__enum_parts::<Self>()?;
                        match tag {
                            #(#decode_arms,)*
                            _ => ::core::result::Result::Err(#library::ErrorKind::InvalidSchema.into()),
                        }
                    }
                }
            }
        };
    })
}
