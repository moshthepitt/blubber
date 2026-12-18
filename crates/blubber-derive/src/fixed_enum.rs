//! Native fixed enum codecs with equal or explicitly zero-padded payload widths.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

pub(crate) fn expand(input: &syn::DeriveInput, library: &TokenStream) -> syn::Result<TokenStream> {
    let padded = crate::enums::parse_padded(input)?;
    let variants = crate::enums::variants(input, true)?;
    let name = &input.ident;
    let visibility = &input.vis;
    let conditions = input
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr"))
        .collect::<Vec<_>>();
    let width = crate::fresh_ident(input, "__BLUBBER_ENUM_WIDTH");
    let lifetime = crate::hygiene::lifetime(input);
    let mut payloads = TokenStream::new();
    let mut checks = TokenStream::new();
    let mut widths = Vec::new();
    let mut audited = Vec::new();
    let mut decode_arms = Vec::new();
    let mut encode_arms = Vec::new();
    let mut helpers = TokenStream::new();

    for variant in &variants {
        let ident = variant.ident;
        let tag = variant.tag;
        let Some(payload) = variant.payload(input) else {
            widths.push(quote!(0u32));
            if padded {
                decode_arms.push(quote!(#tag => {
                    #library::__private::check_zero_padding(payload).map_err(|error| error.rebase(1))?;
                    ::core::result::Result::Ok(Self::#ident)
                }));
            } else {
                decode_arms.push(quote!(#tag => ::core::result::Result::Ok(Self::#ident)));
            }
            encode_arms.push(
                quote!(Self::#ident => #library::__private::encode_padded_unit(#tag, destination)),
            );
            continue;
        };
        let representation = crate::product::types(&[&payload], library);
        checks.extend(
            quote!(let () = <#representation as #library::__private::product::NativeTypes>::CHECK;),
        );
        widths.push(quote!(<#payload as #library::Fixed>::SIZE));
        audited.push(quote!(<#payload as #library::Fixed>::__ENCODER_AUDITED));

        let bindings = variant.bindings();
        let field_types = variant
            .fields
            .iter()
            .map(|field| &field.ty)
            .collect::<Vec<_>>();
        let decode_helper = format_ident!("__decode_tag_{tag}");
        let encode_helper = format_ident!("__encode_tag_{tag}");
        let pattern = variant.arm(
            quote!(Self::),
            bindings.iter().map(|binding| quote!(#binding)),
            false,
        );
        let (decoded, encoded) = if field_types.len() == 1 {
            let binding = &bindings[0];
            (
                variant.arm(quote!(Self::), [quote!(value)], false),
                quote!(#binding),
            )
        } else {
            let backing = variant.backing_name(input);
            let fields = variant.backing_field_idents();
            let native: syn::DeriveInput = syn::parse2(quote! {
                #visibility struct #backing { #(#fields: #field_types),* }
            })?;
            let implementation = crate::fixed::expand(&native, library)?;
            payloads.extend(quote! {
                #(#conditions)*
                #[doc(hidden)]
                #[derive(::core::clone::Clone, ::core::marker::Copy)]
                #native
                #(#conditions)*
                #implementation
            });
            let decoded_arm = variant.arm(
                quote!(Self::),
                fields.iter().map(|field| quote!(#field)),
                false,
            );
            (
                quote!({
                    let #backing { #(#fields),* } = value;
                    #decoded_arm
                }),
                quote!(#backing { #(#fields: #bindings),* }),
            )
        };
        let decode_body = if padded {
            quote! {
                let active = <#payload as #library::Fixed>::SIZE as ::core::primitive::usize;
                let (head, tail) = bytes.split_at(active);
                let value = <#payload as #library::Fixed>::decode(head).map_err(|error| error.rebase(1))?;
                #library::__private::check_zero_padding(tail)
                    .map_err(|error| error.rebase(1 + <#payload as #library::Fixed>::SIZE))?;
                ::core::result::Result::Ok(#decoded)
            }
        } else {
            quote! {
                let value = <#payload as #library::Fixed>::decode(bytes).map_err(|error| error.rebase(1))?;
                ::core::result::Result::Ok(#decoded)
            }
        };
        // Keep large enum payload codecs in separate frames; inline tiny enums (<= 4 variants).
        let helper_inline = if variants.len() > 4 {
            quote!(#[inline(never)])
        } else {
            quote!(#[inline(always)])
        };
        helpers.extend(quote! {
            #helper_inline
            fn #decode_helper(bytes: &[::core::primitive::u8]) -> #library::Result<Self> {
                #decode_body
            }

            #helper_inline
            fn #encode_helper(destination: &mut [::core::primitive::u8], #(#bindings: #field_types),*) {
                #library::__private::encode_padded_fixed(#tag, #encoded, destination);
            }
        });
        decode_arms.push(quote!(#tag => Self::#decode_helper(payload)));
        encode_arms.push(quote!(#pattern => Self::#encode_helper(destination, #(#bindings),*)));
    }

    let metadata = crate::enums::metadata(input, &variants, library, true, padded);
    let root = crate::schema::root(name, library);
    let schema = crate::fixed::scalar_schema(&lifetime, library);
    let owned_schema = crate::fixed::scalar_owned_schema(name, library);
    let check_width = crate::fixed::check_width(library);
    let payload_binding = if !padded && audited.is_empty() {
        quote!(_)
    } else {
        quote!(payload)
    };
    let width_body = if padded {
        quote! {
            #checks
            let widths = [#(#widths),*];
            let mut min_width = widths[0];
            let mut max_width = widths[0];
            let mut index = 1;
            while index < widths.len() {
                if widths[index] < min_width {
                    min_width = widths[index];
                }
                if widths[index] > max_width {
                    max_width = widths[index];
                }
                index += 1;
            }
            ::core::assert!(
                min_width < max_width,
                "#[blubber(padded)] requires variants with unequal payload widths; remove #[blubber(padded)] for equal-width fixed enums",
            );
            max_width
        }
    } else {
        quote! {
            #checks
            let widths = [#(#widths),*];
            let first = widths[0];
            let mut index = 1;
            while index < widths.len() {
                ::core::assert!(
                    widths[index] == first,
                    "Fixed enum variants must have identical payload widths; add #[blubber(padded)] to zero-pad shorter variants",
                );
                index += 1;
            }
            first
        }
    };
    Ok(quote! {
        #payloads

        #(#conditions)*
        #[forbid(unsafe_code)]
        const _: () = {
            const #width: ::core::primitive::u32 = {
                let payload_width = { #width_body };
                ::core::assert!(payload_width < 128, "Fixed enum encoded size must be at most 128 bytes");
                1 + payload_width
            };
            const _: () = #library::__private::assert_schema::<#name>(#library::__private::MAX_DEPTH);
            #root
            impl #name { #helpers }

            impl #library::Fixed for #name {
                const __ENCODER_AUDITED: ::core::primitive::bool = true #(&& #audited)*;
                const SIZE: ::core::primitive::u32 = #width;

                fn decode(bytes: &[::core::primitive::u8]) -> #library::Result<Self> {
                    #check_width
                    let (tag, #payload_binding) = bytes.split_at(1);
                    match tag[0] {
                        #(#decode_arms,)*
                        _ => ::core::result::Result::Err(#library::Error::new(#library::ErrorKind::InvalidTag, 0)),
                    }
                }

                fn encode_into(self, destination: &mut [::core::primitive::u8]) {
                    if destination.len() != #width as ::core::primitive::usize {
                        ::core::panic!("Fixed destination length mismatch");
                    }
                    match self { #(#encode_arms),* }
                }
            }

            impl #library::Schema for #name {
                #metadata
                const __ENCODER_AUDITED: ::core::primitive::bool = <Self as #library::Fixed>::__ENCODER_AUDITED;
                const __MEASURE_REUSABLE: ::core::primitive::bool = true;
                #schema
            }

            #owned_schema
        };
    })
}
