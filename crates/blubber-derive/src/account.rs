//! SDK-independent account metadata.

use proc_macro2::TokenStream;
use quote::quote;
use syn::ItemStruct;

pub(crate) fn expand(
    item: &ItemStruct,
    library: &TokenStream,
    override_bytes: Option<[u8; 8]>,
) -> TokenStream {
    let name = &item.ident;
    let conditional = item
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
        .collect::<Vec<_>>();
    let lints = item
        .attrs
        .iter()
        .filter(|a| {
            ["allow", "warn", "deny", "forbid"]
                .iter()
                .any(|name| a.path().is_ident(name))
        })
        .collect::<Vec<_>>();
    let override_value = match override_bytes {
        Some(bytes) => quote!(::core::option::Option::Some([#(#bytes),*])),
        None => quote!(::core::option::Option::None),
    };
    quote! {
        #(#conditional)*
        #(#lints)*
        #[forbid(unsafe_code)]
        const _: () = {
            impl #library::AccountSchema for #name {
                const DISCRIMINATOR: [::core::primitive::u8; 8] = Self::DISCRIMINATOR;
                const DISCRIMINATOR_OVERRIDE: ::core::option::Option<[::core::primitive::u8; 8]> = #override_value;
                const NAMESPACE: &'static ::core::primitive::str = Self::NAMESPACE;
                const SEMANTIC_EPOCH: ::core::primitive::u32 = Self::SEMANTIC_EPOCH;
                const WIRE_DESCRIPTOR_BYTES: &'static [::core::primitive::u8] = Self::WIRE_DESCRIPTOR_BYTES;
                const MIN_ACCOUNT_LEN: ::core::primitive::u32 = Self::MIN_ACCOUNT_LEN;
                #[inline(always)]
                fn __read_account(bytes: &[::core::primitive::u8], checked: ::core::primitive::bool) -> #library::Result<Self::Read<'_>> {
                    if checked { Self::load(bytes) } else { Self::load_trusted(bytes) }
                }
            }
        };
    }
}
