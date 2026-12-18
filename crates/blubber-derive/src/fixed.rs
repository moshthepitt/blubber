//! Native fixed structs, encoded field by field without inspecting their layout.

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::{ext::IdentExt, spanned::Spanned, Data, DeriveInput, Fields};

pub(crate) fn expand(input: &DeriveInput, library: &TokenStream) -> syn::Result<TokenStream> {
    if matches!(input.data, Data::Enum(_)) {
        return crate::fixed_enum::expand(input, library);
    }
    if let Some(attr) = input
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("blubber"))
    {
        return Err(syn::Error::new_spanned(
            attr,
            "blubber attributes require #[blubber::schema]",
        ));
    }
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "Fixed requires a nongeneric struct",
        ));
    }
    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) if !fields.named.is_empty() => &fields.named,
            _ => {
                return Err(syn::Error::new_spanned(
                    &data.fields,
                    "Fixed requires a nonempty struct with named fields",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                input,
                "Fixed requires a struct with named fields",
            ));
        }
    };
    for field in fields {
        if let Some(attr) = field
            .attrs
            .iter()
            .find(|attr| attr.path().is_ident("blubber"))
        {
            return Err(syn::Error::new_spanned(
                attr,
                "accessor overrides require a schema declaration",
            ));
        }
    }
    if fields.len() > u16::MAX as usize {
        return Err(syn::Error::new_spanned(
            fields,
            "Fixed supports at most 65535 fields",
        ));
    }

    let offsets = crate::fresh_ident(input, "__BLUBBER_OFFSETS");
    let lifetime = crate::hygiene::lifetime(input);
    let name = &input.ident;
    let count = fields.len();
    let boundaries = count + 1;
    let mut decode = Vec::with_capacity(count);
    let mut encode = Vec::with_capacity(count);
    for (index, field) in fields.iter().enumerate() {
        let ty = &field.ty;
        let ident = field.ident.as_ref().expect("named field");
        let end = index + 1;
        decode.push(quote_spanned! { ty.span()=>
            #ident: <#ty as #library::Fixed>::__decode_region(
                &bytes[#offsets[#index] as ::core::primitive::usize..#offsets[#end] as ::core::primitive::usize],
            ).map_err(|error| error.rebase(#offsets[#index]))?
        });
        encode.push(quote_spanned! { ty.span()=>
            <#ty as #library::Fixed>::encode_into(
                self.#ident,
                &mut destination[#offsets[#index] as ::core::primitive::usize..#offsets[#end] as ::core::primitive::usize],
            );
        });
    }
    let field_refs = fields.iter().collect::<Vec<_>>();
    let field_types = field_refs.iter().map(|field| &field.ty).collect::<Vec<_>>();
    let representation = crate::product::types(&field_types, library);
    let struct_name_str = name.unraw().to_string();
    let struct_docs = crate::extract_docs(&input.attrs);
    let meta_fields: Vec<TokenStream> = fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            let f_name = field.ident.as_ref().unwrap().unraw().to_string();
            let f_ty = &field.ty;
            let f_docs = crate::extract_docs(&field.attrs);
            quote! {
                #library::meta::FieldMeta {
                    name: #f_name,
                    fixed_offset: ::core::option::Option::Some(#offsets[#index]),
                    docs: &[#(#f_docs),*],
                    schema: <#f_ty as #library::Schema>::META,
                }
            }
        })
        .collect();

    let children = crate::schema::children(field_types.iter().copied(), library);
    let root = crate::schema::root(name, library);
    let schema = scalar_schema(&lifetime, library);
    let owned_schema = scalar_owned_schema(name, library);
    let check_width = check_width(library);
    let inline_attr = if count <= 8 {
        quote!(#[inline(always)])
    } else {
        quote!(#[inline])
    };
    Ok(quote! {
        // Keep generated constants out of the application's item namespace.
        #[forbid(unsafe_code)]
        const _: () = {
            const #offsets: [::core::primitive::u32; #boundaries] = {
                let () = <#representation as #library::__private::product::NativeTypes>::CHECK;
                #library::__private::product::offsets::<#representation, #boundaries>()
            };

            // Force width and depth checks even when no codec is called.
            const _: () = { let _ = #offsets; };

            impl #library::Fixed for #name {
                const __ENCODER_AUDITED: ::core::primitive::bool = <#representation as #library::__private::product::NativeTypes>::AUDITED;
                const SIZE: ::core::primitive::u32 = #offsets[#count];
                const UNCONSTRAINED: ::core::primitive::bool = true #(&& <#field_types as #library::Fixed>::UNCONSTRAINED)*;

                #inline_attr
                fn decode(bytes: &[::core::primitive::u8]) -> #library::Result<Self> {
                    #check_width
                    ::core::result::Result::Ok(Self { #(#decode),* })
                }

                #inline_attr
                fn encode_into(self, destination: &mut [::core::primitive::u8]) {
                    if destination.len() != #offsets[#count] as ::core::primitive::usize {
                        ::core::panic!("Fixed destination length mismatch");
                    }
                    #(#encode)*
                }
            }

            #root

            impl #library::Schema for #name {
                const __ENCODER_AUDITED: ::core::primitive::bool = <Self as #library::Fixed>::__ENCODER_AUDITED;
                const __MEASURE_REUSABLE: ::core::primitive::bool = true;
                const WIRE_DESCRIPTOR: &'static #library::identity::WireDescriptor =
                    &#library::identity::WireDescriptor::Struct(
                        &#library::__private::product::wire::<#representation, #count>());
                #library::__private::with_meta! {
                    const META: &'static #library::meta::SchemaMeta = &#library::meta::SchemaMeta::Struct {
                        name: #struct_name_str,
                        fixed: true,
                        docs: &[#(#struct_docs),*],
                        fields: &[#(#meta_fields),*],
                    };
                }
                const KIND: #library::Kind = #library::Kind::Fixed;
                const FIXED_SIZE: ::core::option::Option<::core::primitive::u32> =
                    ::core::option::Option::Some(<Self as #library::Fixed>::SIZE);
                const MIN_SIZE: ::core::primitive::u32 = <Self as #library::Fixed>::SIZE;
                const LAYOUT: &'static #library::__private::Layout = &#library::__layout_of!(#name);
                const __LEN: ::core::primitive::usize =
                    <Self::__Children as #library::__private::SchemaList>::LEN + 8*(1+#count);
                const __HEADER: &'static [::core::primitive::u32] =
                    &#library::__private::product::header::<#representation, {8+2*#count}>();
                type __Children = #children;
                #schema
            }

            #owned_schema
        };
    })
}

pub(crate) fn check_width(library: &TokenStream) -> TokenStream {
    quote! {
        let size = <Self as #library::Fixed>::SIZE as ::core::primitive::usize;
        if bytes.len() != size {
            return ::core::result::Result::Err(#library::__private::exact_array_error(
                bytes.len(),
                size,
            ));
        }
    }
}

pub(crate) fn scalar_schema(lifetime: &syn::Lifetime, library: &TokenStream) -> TokenStream {
    quote! {
        type Read<#lifetime> = Self;
        type Init<#lifetime> = Self;
        type Removed = Self;

        fn read<#lifetime>(view: #library::View<#lifetime>) -> #library::Result<Self> {
            view.read_fixed::<Self>()
        }

        const __READ_REGION_NEEDS_LAYOUT: ::core::primitive::bool = false;

        #[inline(always)]
        fn read_region<#lifetime>(bytes: &#lifetime [::core::primitive::u8],
            _layout: #library::__private::Layout, base: ::core::primitive::u32) -> #library::Result<Self> {
            <Self as #library::Fixed>::__decode_region(bytes).map_err(|error| error.rebase(base))
        }

        fn read_removed(view: #library::View<'_>) -> #library::Result<Self> {
            view.read_fixed::<Self>()
        }

        fn measure(_: &Self) -> #library::Result<::core::primitive::u32> {
            ::core::result::Result::Ok(<Self as #library::Fixed>::SIZE)
        }

        fn encode(init: &Self, destination: &mut [::core::primitive::u8]) {
            <Self as #library::Fixed>::encode_into(*init, destination);
        }
    }
}

pub(crate) fn scalar_owned_schema(name: &syn::Ident, library: &TokenStream) -> TokenStream {
    quote! {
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
                type Owned = Self;
                fn __read_to_owned(read: &Self) -> #library::Result<Self> {
                    ::core::result::Result::Ok(*read)
                }
                fn measure_owned(value: &Self) -> #library::Result<::core::primitive::u32> {
                    <Self as #library::Schema>::measure(value)
                }
                fn encode_owned(value: &Self, destination: &mut [::core::primitive::u8]) {
                    <Self as #library::Schema>::encode(value, destination);
                }
                fn decode_owned(view: #library::View<'_>) -> #library::Result<Self> {
                    <Self as #library::Schema>::read(view)
                }
            }
        }
    }
}
