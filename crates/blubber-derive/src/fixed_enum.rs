//! Native fixed enum codecs with equal active payload widths.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

pub(crate) fn expand(input: &syn::DeriveInput, library: &TokenStream) -> syn::Result<TokenStream> {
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
            decode_arms.push(quote!(#tag => ::core::result::Result::Ok(Self::#ident)));
            encode_arms.push(quote!(Self::#ident => #library::__private::encode_enum(#tag, &mut destination, |_| {})));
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
            let fields = variant
                .named_fields()
                .map(|field| &field.ident)
                .collect::<Vec<_>>();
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
            (
                quote!({
                    let #backing { #(#fields),* } = value;
                    Self::#ident { #(#fields),* }
                }),
                quote!(#backing { #(#fields: #bindings),* }),
            )
        };
        // Keep each payload codec in its own frame, even when dispatch has many arms.
        helpers.extend(quote! {
            #[inline(never)]
            fn #decode_helper(bytes: &[::core::primitive::u8]) -> #library::Result<Self> {
                let value = <#payload as #library::Fixed>::decode(bytes).map_err(|error| error.rebase(1))?;
                ::core::result::Result::Ok(#decoded)
            }

            #[inline(never)]
            fn #encode_helper(destination: &mut [::core::primitive::u8], #(#bindings: #field_types),*) {
                let encoded = <#payload as #library::Fixed>::encode(#encoded);
                #library::__private::encode_enum(#tag, destination, |payload| {
                    payload.copy_from_slice(::core::convert::AsRef::<[::core::primitive::u8]>::as_ref(&encoded));
                });
            }
        });
        decode_arms.push(quote!(#tag => Self::#decode_helper(payload)));
        encode_arms
            .push(quote!(#pattern => Self::#encode_helper(&mut destination, #(#bindings),*)));
    }

    let metadata = crate::enums::metadata(input, &variants, library, true);
    let root = crate::schema::root(name, library);
    let schema = crate::fixed::scalar_schema(&lifetime, library);
    let check_width = crate::fixed::check_width(library);
    let payload_binding = if audited.is_empty() {
        quote!(_)
    } else {
        quote!(payload)
    };
    Ok(quote! {
        #payloads

        #(#conditions)*
        #[forbid(unsafe_code)]
        const _: () = {
            const #width: ::core::primitive::u32 = {
                #checks
                let widths = [#(#widths),*];
                let first = widths[0];
                let mut index = 1;
                while index < widths.len() {
                    ::core::assert!(widths[index] == first, "Fixed enum variants must have identical payload widths");
                    index += 1;
                }
                ::core::assert!(first < 128, "Fixed enum encoded size must be at most 128 bytes");
                1 + first
            };
            const _: () = #library::__private::assert_schema::<#name>(#library::__private::MAX_DEPTH);
            #root
            impl #name { #helpers }

            impl #library::Fixed for #name {
                const __ENCODER_AUDITED: ::core::primitive::bool = true #(&& #audited)*;
                const SIZE: ::core::primitive::u32 = #width;
                type Encoded = [::core::primitive::u8; #width as ::core::primitive::usize];

                fn decode(bytes: &[::core::primitive::u8]) -> #library::Result<Self> {
                    #check_width
                    let (tag, #payload_binding) = bytes.split_at(1);
                    match tag[0] {
                        #(#decode_arms,)*
                        _ => ::core::result::Result::Err(#library::Error::new(#library::ErrorKind::InvalidTag, 0)),
                    }
                }

                fn encode(self) -> Self::Encoded {
                    let mut destination = [0u8; #width as ::core::primitive::usize];
                    match self { #(#encode_arms),* }
                    destination
                }
            }

            impl #library::Schema for #name {
                #metadata
                const __ENCODER_AUDITED: ::core::primitive::bool = <Self as #library::Fixed>::__ENCODER_AUDITED;
                const __MEASURE_REUSABLE: ::core::primitive::bool = true;
                #schema
            }
        };
    })
}
