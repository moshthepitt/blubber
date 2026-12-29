//! Code generation for `#[blubber::newtype]` (Tag 10 domain-separated fixed/key wrapper).

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Fields, ItemStruct};

use super::{err, retain_non_blubber_fields, split_attrs, unraw_name, NewtypeAttrs};

pub(crate) fn expand(
    attrs: NewtypeAttrs,
    item: ItemStruct,
    v2: &TokenStream,
) -> syn::Result<TokenStream> {
    if !item.generics.params.is_empty() {
        return Err(err(
            &item.generics,
            "`#[blubber::newtype]` cannot be generic",
        ));
    }
    let Fields::Unnamed(u) = &item.fields else {
        return Err(err(
            &item.ident,
            "`#[blubber::newtype]` requires a tuple struct",
        ));
    };
    if u.unnamed.len() != 1 {
        return Err(err(
            &item.ident,
            "`#[blubber::newtype]` requires 1 tuple field",
        ));
    }

    let (ident, inner_ty) = (&item.ident, &u.unnamed[0].ty);
    let repr_ty = attrs.repr.as_ref().unwrap_or(inner_ty);
    let (wire_name, epoch) = (
        attrs.wire_name.unwrap_or_else(|| unraw_name(ident)),
        attrs.epoch,
    );
    let (pass, _) = split_attrs(&item.attrs);

    let mut emitted = item.clone();
    emitted.attrs.retain(|a| !a.path().is_ident("blubber"));
    retain_non_blubber_fields(&mut emitted.fields);

    let repr_check = attrs.repr.is_some().then(|| {
        quote! {
            #[allow(dead_code)] fn __blubber_repr_eq(__v: #inner_ty) -> #repr_ty { __v }
            #[allow(dead_code)] fn __blubber_repr_eq_rev(__v: #repr_ty) -> #inner_ty { __v }
        }
    });

    let key_impls = (!attrs.no_key).then(|| quote! {
        impl #v2::Key for #ident {
            const FIXED_SIZE: ::core::option::Option<u32> = ::core::option::Option::Some(<Self as #v2::Fixed>::SIZE);
            const IS_UTF8: bool = false;
            const NEEDS_VALIDATION: bool = <#repr_ty as #v2::Key>::NEEDS_VALIDATION;
            const WIRE_DESCRIPTOR: &'static #v2::WireDescriptor = <Self as #v2::Fixed>::WIRE_DESCRIPTOR;
            type KeyRef<'a> = &'a Self;
            type KeyInit<'a> = Self;
            type Borrow<'a> = Self;
            #[inline(always)] fn init_as_ref<'a, 'b: 'a>(init: &'a Self) -> &'a Self { init }
            #[inline(always)] fn encoded_key_len(_: &Self) -> #v2::Result<u32> { ::core::result::Result::Ok(<Self as #v2::Fixed>::SIZE) }
            #[inline(always)] fn encode_key_into(k: &Self, d: &mut [u8]) -> #v2::Result<()> {
                #v2::handles::check_exact_len(d, <Self as #v2::Fixed>::SIZE as usize)?;
                <Self as #v2::FixedKey>::encode_key(*k, d);
                ::core::result::Result::Ok(())
            }
            #[inline(always)] fn as_wire_key_bytes<'a>(k: &'a Self::KeyRef<'_>) -> ::core::option::Option<&'a [u8]> { <#repr_ty as #v2::FixedKey>::as_key_bytes(&(*k).0) }
            #[inline(always)] fn validate_key(b: &[u8]) -> #v2::Result<()> { <#repr_ty as #v2::Key>::validate_key(b) }
            #[inline(always)] fn decode_key(b: &[u8]) -> #v2::Result<Self> { <Self as #v2::FixedKey>::decode_fixed_key(b) }
        }
        impl #v2::FixedKey for #ident {
            #[inline(always)] fn encode_key(self, d: &mut [u8]) { <#repr_ty as #v2::FixedKey>::encode_key(self.0, d); }
            #[inline(always)] fn as_key_bytes(&self) -> ::core::option::Option<&[u8]> { <#repr_ty as #v2::FixedKey>::as_key_bytes(&self.0) }
            #[inline(always)] fn decode_fixed_key(b: &[u8]) -> #v2::Result<Self> { <#repr_ty as #v2::FixedKey>::decode_fixed_key(b).map(Self) }
        }
    });

    Ok(quote! {
        #emitted
        #(#pass)* #[forbid(unsafe_code)] #[allow(clippy::needless_lifetimes)]
        const _: () = {
            #repr_check
            impl #v2::__private::MacroSealed for #ident {}
            impl #v2::Fixed for #ident {
                const SIZE: u32 = <#repr_ty as #v2::Fixed>::SIZE;
                type Mode = #v2::codecs::CombinedMode<#v2::codecs::Pod, <#repr_ty as #v2::Fixed>::Mode>;
                const WIRE_DESCRIPTOR: &'static #v2::WireDescriptor = &#v2::WireDescriptor::Newtype {
                    wire_name: #wire_name, epoch: #epoch, repr: <#repr_ty as #v2::Fixed>::WIRE_DESCRIPTOR,
                };
                #[inline(always)] fn read_exact(__b: &[u8]) -> #v2::codecs::FixedOut<Self> {
                    <#v2::codecs::Pod as #v2::codecs::Combine<<#repr_ty as #v2::Fixed>::Mode>>::combine_with(
                        || (), || <#repr_ty as #v2::Fixed>::read_exact(__b), |(), __v| Self(__v),
                    )
                }
                #[inline(always)] fn decode(__b: &[u8]) -> #v2::Result<Self> { <#repr_ty as #v2::Fixed>::decode(__b).map(Self) }
                #[inline(always)] fn encode_into(self, __d: &mut [u8]) { <#repr_ty as #v2::Fixed>::encode_into(self.0, __d); }
            }
            #key_impls
            const _: () = { #v2::handles::assert_schema_const::<#ident>(); };
        };
    })
}
