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
    edit: Ident,
    projected: Ident,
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
            edit: format_ident!("{stem}Mut"),
            projected: format_ident!("{stem}VariantMut"),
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
        edit,
        projected,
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
    let borrowed = has_payload.then(|| quote!(<'_>));
    let mut occupied_types = [name, init, read, edit, projected, owned]
        .into_iter()
        .map(|ident| ident.unraw().to_string())
        .collect::<BTreeSet<_>>();
    let mut occupied_methods = BTreeSet::from(["variant_mut".to_owned()]);

    let mut init_arms = Vec::new();
    let mut ref_arms = Vec::new();
    let mut init_debug = Vec::new();
    let mut ref_debug = Vec::new();
    let mut mut_arms = Vec::new();
    let mut owned_arms = Vec::new();
    let mut read_arms = Vec::new();
    let mut project_arms = Vec::new();
    let mut measure_arms = Vec::new();
    let mut encode_arms = Vec::new();
    let mut from_ref_arms = Vec::new();
    let mut decode_arms = Vec::new();
    let mut measure_owned_arms = Vec::new();
    let mut encode_owned_arms = Vec::new();
    let mut payloads = TokenStream::new();
    let mut methods = TokenStream::new();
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

        let stem = crate::schema_read::accessor(variant.attrs)?
            .map_or_else(|| snake_case(ident), |ident| ident.unraw().to_string());
        // Parse the full method names so diagnostics point at the declaration.
        let accessor = if fields.is_empty() {
            format!("is_{stem}")
        } else {
            format!("{stem}_mut")
        };
        let accessor = syn::parse_str::<Ident>(&accessor).map_err(|_| {
            syn::Error::new_spanned(ident, "variant accessor must form a Rust method name")
        })?;
        if !occupied_methods.insert(accessor.to_string()) {
            return Err(syn::Error::new_spanned(ident,
                format!("accessor collision for `{accessor}`; use #[blubber(accessor = \"other_name\")]")));
        }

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
            mut_arms.push(declaration(quote!(#ident)));
            methods.extend(quote! {
                /// Checks whether this unit variant is active.
                pub fn #accessor(&self) -> #library::Result<::core::primitive::bool> {
                    self.edit.is_variant::<#tag>()
                }
            });
            read_arms.push(quote!(#tag => ::core::result::Result::Ok(#read::#ident)));
            project_arms.push(quote!(#tag => ::core::result::Result::Ok(#projected::#ident)));
            measure_arms.push(quote!(#init::#ident => ::core::result::Result::Ok(1)));
            encode_arms.push(quote!(#init::#ident => #library::__private::encode_enum(#tag, destination, |_| {})));
            from_ref_arms.push(quote!(#read::#ident => ::core::result::Result::Ok(#owned::#ident)));
            decode_arms.push(quote!(#tag => ::core::result::Result::Ok(#owned::#ident)));
            measure_owned_arms.push(quote!(#owned::#ident => ::core::result::Result::Ok(1)));
            encode_owned_arms.push(quote!(#owned::#ident => #library::__private::encode_enum(#tag, destination, |_| {})));
            continue;
        };

        let bindings = variant.bindings();
        let (ref_arm, mut_arm, read_value, project_value, owned_from_ref, owned_from_view) =
            if fields.len() == 1 {
                let ref_arm = variant.arm(
                    quote!(),
                    field_types(
                        quote!(#library::Schema),
                        &format_ident!("Read"),
                        quote!(<#lifetime>),
                    ),
                    true,
                );
                let mut_arm = variant.arm(
                    quote!(),
                    field_types(
                        quote!(#library::Schema),
                        &format_ident!("Mut"),
                        quote!(<#lifetime>),
                    ),
                    true,
                );
                let read_value = variant.arm(
                    quote!(#read::),
                    [quote!(payload.read::<#payload>()?)],
                    false,
                );
                let project_value = variant.arm(
                    quote!(#projected::),
                    [quote!(<#payload as #library::Schema>::project(
                        active.finish::<#tag>()?
                    ))],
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
                    mut_arm,
                    read_value,
                    project_value,
                    quote!(#pattern => ::core::result::Result::Ok(#converted)),
                    quote!(::core::result::Result::Ok(#decoded)),
                )
            } else {
                let config = Payload {
                    name: variant.payload_name(name),
                    enum_owned: owned.clone(),
                    variant: ident.clone(),
                };
                let (payload_ref, payload_mut) =
                    crate::schema_read::view_names(name, Some(&config));
                for ty in [&payload_ref, &payload_mut] {
                    if !occupied_types.insert(ty.to_string()) {
                        return Err(syn::Error::new_spanned(
                            ident,
                            format!("enum companion type collision for `{ty}`"),
                        ));
                    }
                }
                let backing = variant.backing_name(input);
                let backing_owned = format_ident!("{backing}Owned");
                let field_defs = variant.named_fields().map(|field| {
                    let attrs = &field.attrs;
                    let ident = &field.ident;
                    let ty = &field.ty;
                    quote!(#(#attrs)* pub #ident: #ty)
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
                let fields = variant
                    .named_fields()
                    .map(|field| &field.ident)
                    .collect::<Vec<_>>();
                (
                    quote!(#ident(#payload_ref<#lifetime>)),
                    quote!(#ident(#payload_mut<#lifetime>)),
                    quote!(#read::#ident(payload.read::<#payload>()?)),
                    quote!(#projected::#ident(<#payload as #library::Schema>::project(
                        active.finish::<#tag>()?
                    ))),
                    quote!(#read::#ident(read) => read.to_owned()),
                    quote! {
                        let #backing_owned { #(#fields),* } =
                            <#payload as #library::OwnedSchema>::decode_owned(payload)?;
                        ::core::result::Result::Ok(#owned::#ident { #(#fields),* })
                    },
                )
            };

        ref_arms.push(declaration(ref_arm));
        mut_arms.push(declaration(mut_arm));
        from_ref_arms.push(owned_from_ref);
        let read_helper = format_ident!("__read_tag_{tag}");
        let project_helper = format_ident!("__project_tag_{tag}");
        let decode_helper = format_ident!("__decode_tag_{tag}");
        let helper_inline = if variants.len() > 4 {
            quote!(#[inline(never)])
        } else {
            quote!(#[inline(always)])
        };
        read_arms.push(
            quote!(#tag => Self::#read_helper(payload.ok_or(#library::ErrorKind::InvalidSchema)?)),
        );
        project_arms.push(quote!(#tag => Self::#project_helper(active)));
        decode_arms.push(quote!(#tag => Self::#decode_helper(payload.ok_or(#library::ErrorKind::InvalidSchema)?)));
        methods.extend(quote! {
            /// Borrows the payload of this variant after checking its tag and extent.
            pub fn #accessor(&mut self) -> #library::Result<<#payload as #library::Schema>::Mut<'_>> {
                self.edit.select_variant_mut::<#tag>().map(<#payload as #library::Schema>::project)
            }

            #helper_inline
            fn #project_helper(active: #library::__private::ActiveVariant<'_, #name>) -> #library::Result<#projected<'_>> {
                ::core::result::Result::Ok(#project_value)
            }
        });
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
        payloads.extend(quote! {
            #(#conditions)*
            impl #library::__private::ProjectVariant<#tag> for #name {
                type Payload = #payload;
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

        #(#conditions)*
        #(#lints)*
        /// Exclusive borrow of the admitted active variant.
        #[forbid(unsafe_code)]
        #visibility enum #projected #declaration { #(#mut_arms),* }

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
        #(#lints)*
        /// Exclusive editor for a variable-width tagged value.
        #[forbid(unsafe_code)]
        #visibility struct #edit<#lifetime> { edit: #library::__private::Projection<#lifetime, #name> }

        #(#conditions)*
        #(#lints)*
        #[forbid(unsafe_code)]
        impl<#lifetime> #edit<#lifetime> {
            /// Reads the current variant, panicking on detected corruption or invalid state.
            pub fn get(&self) -> #read #borrowed {
                #library::__private::infallible_read(self.try_get())
            }
            /// Reads the active variant with checks appropriate for its payload.
            pub fn try_get(&self) -> #library::Result<#read #borrowed> {
                self.edit.view()?.read::<#name>()
            }
            /// Exclusively borrows the active variant.
            pub fn variant_mut(&mut self) -> #library::Result<#projected #borrowed> {
                let active = self.edit.__active_variant_mut()?;
                match active.tag() {
                    #(#project_arms,)*
                    _ => ::core::result::Result::Err(#library::ErrorKind::InvalidSchema.into()),
                }
            }
            /// Replaces the complete tag and payload.
            pub fn set(&mut self, value: #init #borrowed) -> #library::Result<()> {
                self.edit.set_tagged(&value)
            }
            /// Checks the complete active subtree.
            pub fn validate(&self) -> #library::Result<()> { self.edit.validate() }
            /// Temporarily reborrows this editor.
            pub fn reborrow(&mut self) -> #edit<'_> { #edit { edit: self.edit.reborrow() } }

            #library::__private::with_alloc! {
                /// Validates and copies the current value.
                pub fn to_owned(&self) -> #library::Result<#owned> {
                    <#name as #library::OwnedSchema>::decode_owned(self.edit.view()?)
                }
            }
            #methods
        }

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
                type Mut<#lifetime> = #edit<#lifetime>;
                type Removed = ();

                fn project<#lifetime>(edit: #library::__private::Projection<#lifetime, Self>) -> Self::Mut<#lifetime> {
                    #edit { edit }
                }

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

fn snake_case(ident: &Ident) -> String {
    let name = ident.unraw().to_string();
    let mut result = String::new();
    let mut previous = None;
    let mut chars = name.chars().peekable();
    while let Some(current) = chars.next() {
        if current.is_uppercase()
            && previous.is_some_and(|prev: char| {
                prev.is_lowercase()
                    || prev.is_numeric()
                    || (prev.is_uppercase() && chars.peek().is_some_and(|next| next.is_lowercase()))
            })
        {
            result.push('_');
        }
        result.extend(current.to_lowercase());
        previous = Some(current);
    }
    result
}
