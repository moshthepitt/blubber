//! Code generation for `#[blubber::record]` variable `#[repr(u8)]` enums and `#[blubber::record(fixed[, padded])]` enums.

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{Fields, Ident, ItemEnum, Type};

use super::wire_emit::{
    emit_field_access_impl, emit_fixed_codec_loops, emit_nested_mut_accessors, emit_struct_codecs,
    emit_struct_desc_fields, emit_struct_header_check, emit_struct_layout_expr, locals_for,
    parse_named_specs, FieldSpec,
};
use super::{
    check_unique_wire_names, err, has_repr_u8, parse_uint, parse_wire_name,
    retain_non_blubber_fields, split_attrs, split_impl_attrs, to_snake_case, unraw_name,
};

enum Shape<'a> {
    Unit,
    Single(&'a Type),
    Multi(bool, Vec<FieldSpec<'a>>),
}

struct Variant<'a> {
    ident: &'a Ident,
    rust_name: String,
    wire_name: String,
    snake_name: String,
    tag: u8,
    shape: Shape<'a>,
}

fn v_expr(
    prefix: &TokenStream,
    vid: &Ident,
    named: bool,
    specs: &[FieldSpec<'_>],
    locs: &[Ident],
) -> TokenStream {
    if !named {
        return quote!(#prefix::#vid(#(#locs),*));
    }
    let bs = specs.iter().zip(locs).map(|(f, l)| {
        let fid = f.ident.unwrap();
        quote!(#fid: #l)
    });
    quote!(#prefix::#vid { #(#bs),* })
}

fn v_decl(
    blubber: &TokenStream,
    vid: &Ident,
    named: bool,
    specs: &[FieldSpec<'_>],
    assoc: &Ident,
    keep: bool,
) -> TokenStream {
    let items = specs.iter().map(|f| {
        let (ty, a) = (f.ty, if keep { &f.attrs[..] } else { &[] });
        match f.ident.filter(|_| named) {
            Some(fid) => quote!(#(#a)* #fid: <#ty as #blubber::Schema>::#assoc<'a>),
            None => quote!(<#ty as #blubber::Schema>::#assoc<'a>),
        }
    });
    if named {
        quote!(#vid { #(#items,)* })
    } else {
        quote!(#vid(#(#items),*))
    }
}

fn v_desc(blubber: &TokenStream, v: &Variant<'_>, payload: TokenStream) -> TokenStream {
    let (rn, wn, tag) = (&v.rust_name, &v.wire_name, v.tag);
    quote!(#blubber::identity::EnumVariantDesc::with_wire_name(#rn, #wn, #tag, #payload))
}

fn parse_variants<'a>(item: &'a ItemEnum, mac: &str) -> syn::Result<Vec<Variant<'a>>> {
    if !item.generics.params.is_empty() {
        return Err(err(&item.generics, "enums cannot be generic"));
    }
    if !has_repr_u8(&item.attrs) {
        return Err(err(&item.ident, "enums require `#[repr(u8)]`"));
    }
    if item.variants.is_empty() || item.variants.len() > 256 {
        return Err(err(
            &item.ident,
            format!("`{mac}` requires 1..=256 variants"),
        ));
    }
    let (mut out, mut v_names, mut prev) = (
        Vec::with_capacity(item.variants.len()),
        Vec::new(),
        None::<u8>,
    );
    for v in &item.variants {
        let Some((_, disc)) = &v.discriminant else {
            return Err(err(&v.ident, "every variant requires an explicit `u8` tag"));
        };
        let tag = parse_uint::<u8>(disc, "enum tag must be a u8 literal (`0..=255`)")?;
        if prev.is_some_and(|p| tag <= p) {
            return Err(err(disc, "enum discriminants must be strictly ascending"));
        }
        prev = Some(tag);
        let rn = unraw_name(&v.ident);
        let wn = parse_wire_name(&v.attrs, &rn)?;
        v_names.push((wn.clone(), v.ident.span()));
        let shape = match &v.fields {
            Fields::Unit => Shape::Unit,
            Fields::Unnamed(u) if u.unnamed.is_empty() => {
                return Err(err(&v.ident, "empty tuple variant unsupported"))
            }
            Fields::Unnamed(u) if u.unnamed.len() == 1 => {
                if let Some(bad) = u.unnamed[0]
                    .attrs
                    .iter()
                    .find(|a| a.path().is_ident("blubber"))
                {
                    return Err(err(
                        bad,
                        "field-level `#[blubber(...)]` is not supported on single-field tuple variants; annotate the variant instead",
                    ));
                }
                Shape::Single(&u.unnamed[0].ty)
            }
            Fields::Unnamed(u) => {
                let mut tuple_wns = Vec::with_capacity(u.unnamed.len());
                let specs = u
                    .unnamed
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        let s = i.to_string();
                        let wn = parse_wire_name(&f.attrs, &s)?;
                        tuple_wns.push((wn.clone(), syn::spanned::Spanned::span(&f.ty)));
                        Ok(FieldSpec {
                            vis: None,
                            ident: None,
                            attrs: f
                                .attrs
                                .iter()
                                .filter(|a| !a.path().is_ident("blubber"))
                                .collect(),
                            wire_name: wn,
                            rust_name: s,
                            force_var: false,
                            var_min_size: None,
                            ty: &f.ty,
                        })
                    })
                    .collect::<syn::Result<Vec<_>>>()?;
                check_unique_wire_names(&tuple_wns, "tuple variant field")?;
                Shape::Multi(false, specs)
            }
            Fields::Named(n) if n.named.is_empty() => {
                return Err(err(&v.ident, "empty struct variant unsupported"))
            }
            Fields::Named(n) => {
                let specs = parse_named_specs(n, "variant field", false)?;
                for f in &specs {
                    if f.rust_name == "__kind" {
                        return Err(err(
                            f.ident.unwrap(),
                            "enum struct variant field cannot be named `__kind` (reserved for TypeScript discriminant)",
                        ));
                    }
                }
                Shape::Multi(true, specs)
            }
        };
        out.push(Variant {
            ident: &v.ident,
            snake_name: to_snake_case(&rn),
            rust_name: rn,
            wire_name: wn,
            tag,
            shape,
        });
    }
    check_unique_wire_names(&v_names, "variant")?;
    Ok(out)
}

pub(crate) fn expand_var_enum(item: ItemEnum, blubber: &TokenStream) -> syn::Result<TokenStream> {
    let (vis, ident, name_str) = (&item.vis, &item.ident, unraw_name(&item.ident));
    let (pass, docs_attrs) = split_attrs(&item.attrs);
    let impl_pass = split_impl_attrs(&item.attrs);
    let variants = parse_variants(&item, "#[blubber::record]")?;
    let (init_id, ref_id, mut_id) = (
        format_ident!("{ident}Init"),
        format_ident!("{ident}Ref"),
        format_ident!("{ident}Mut"),
    );
    let (init_assoc, ref_assoc) = (format_ident!("Init"), format_ident!("Ref"));
    let (mut init_vs, mut ref_vs, mut desc_vs) = (Vec::new(), Vec::new(), Vec::new());
    let (mut layouts, mut extra_muts, mut as_muts) = (Vec::new(), Vec::new(), Vec::new());
    let (mut val_arms, mut meas_arms, mut enc_arms) = (Vec::new(), Vec::new(), Vec::new());
    let (mut ref_arms, mut dec_arms, mut min_exprs) = (Vec::new(), Vec::new(), Vec::new());
    let rest_id = Ident::new("__blubber_rest", Span::mixed_site());
    let dst_rest = Ident::new("__blubber_dst_rest", Span::mixed_site());

    for (vi, v) in variants.iter().enumerate() {
        let (vid, tag, rn) = (v.ident, v.tag, &v.rust_name);
        let as_fn = format_ident!("as_{}_mut", v.snake_name, span = vid.span());
        match &v.shape {
            Shape::Unit => {
                let unit_rest = |off: TokenStream, ok_val: TokenStream| quote!(if #rest_id.is_empty() { ::core::result::Result::Ok(#ok_val) } else { ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::InvalidBoundary, #off)) });
                init_vs.push(quote!(#vid));
                ref_vs.push(quote!(#vid));
                desc_vs.push(v_desc(blubber, v, quote!(::core::option::Option::None)));
                min_exprs.push(quote!(1u32));
                let val_u = unit_rest(quote!(1), quote!(()));
                let ref_u = unit_rest(quote!(__base.saturating_add(1)), quote!(#ref_id::#vid));
                let dec_u = unit_rest(quote!(1), quote!(#ref_id::#vid));
                val_arms.push(quote!(#tag => #val_u));
                meas_arms.push(quote!(#init_id::#vid => ::core::result::Result::Ok(1u32)));
                enc_arms.push(quote!(#init_id::#vid => { #blubber::handles::check_exact_len(__dst, 1)?; __dst[0] = #tag; ::core::result::Result::Ok(()) }));
                ref_arms.push(quote!(#tag => #ref_u));
                dec_arms.push(quote!(#tag => #dec_u));
                as_muts.push(quote!(#[inline(always)] pub fn #as_fn(self) -> #blubber::Result<::core::option::Option<()>> { self.__blubber_inner.as_variant_unit(#tag) }));
            }
            Shape::Single(ty) => {
                init_vs.push(quote!(#vid(<#ty as #blubber::Schema>::Init<'a>)));
                ref_vs.push(quote!(#vid(<#ty as #blubber::Schema>::Ref<'a>)));
                desc_vs.push(v_desc(
                    blubber,
                    v,
                    quote!(::core::option::Option::Some(<#ty as #blubber::Schema>::WIRE_DESCRIPTOR)),
                ));
                min_exprs.push(quote!(1u32 + <#ty as #blubber::Schema>::MIN_SIZE));
                val_arms.push(quote!(#tag => <#ty as #blubber::Schema>::validate(#rest_id).map_err(|__e| __e.rebase(1))));
                meas_arms.push(quote!(#init_id::#vid(__v) => #blubber::handles::check_add_u32(1, <#ty as #blubber::Schema>::measure(__v)?)));
                enc_arms.push(quote!(#init_id::#vid(__v) => {
                    let __tot = #blubber::handles::check_add_u32(1, <#ty as #blubber::Schema>::measure(__v)?)?;
                    #blubber::handles::check_exact_len(__dst, __tot as usize)?;
                    __dst[0] = #tag;
                    <#ty as #blubber::Schema>::encode(__v, &mut __dst[1..])
                }));
                ref_arms.push(quote!(#tag => ::core::result::Result::Ok(#ref_id::#vid(<#ty as #blubber::Schema>::open_ref(#rest_id, #blubber::handles::check_add_u32(__base, 1)?)?))));
                dec_arms.push(quote!(#tag => ::core::result::Result::Ok(#ref_id::#vid(<#ty as #blubber::Schema>::decode_slice(#rest_id).map_err(|__e| __e.rebase(1))?))));
                as_muts.push(quote!(#[inline(always)] pub fn #as_fn(self) -> #blubber::Result<::core::option::Option<<#ty as #blubber::Schema>::Mut<'a>>> { self.__blubber_inner.as_variant_payload::<#ty>(#tag) }));
            }
            Shape::Multi(is_struct, specs) => {
                let (n, lc, v_mut) = (
                    specs.len(),
                    format_ident!("__BLUBBER_V{vi}_LAYOUT"),
                    format_ident!("{ident}{vid}Mut"),
                );
                let lp = quote!(#ident::#lc);
                let (le, df) = (
                    emit_struct_layout_expr(blubber, specs),
                    emit_struct_desc_fields(blubber, specs, false),
                );
                layouts
                    .push(quote!(#[doc(hidden)] const #lc: (u32, u16, [u32; #n], u32, u32) = #le;));
                desc_vs.push(v_desc(blubber, v, quote!(::core::option::Option::Some(&#blubber::identity::WireDescriptor::Struct { name: "", fixed_bytes: #lp.0, fields: #df }))));
                min_exprs.push(quote!(1u32 + #lp.4));
                init_vs.push(v_decl(blubber, vid, *is_struct, specs, &init_assoc, true));
                ref_vs.push(v_decl(blubber, vid, *is_struct, specs, &ref_assoc, false));

                let locals = locals_for(specs.len());
                let lrefs: Vec<TokenStream> = locals.iter().map(|l| quote!(#l)).collect();
                let pat = v_expr(&quote!(#init_id), vid, *is_struct, specs, &locals);
                let rctor = v_expr(&quote!(#ref_id), vid, *is_struct, specs, &locals);
                let (vb, mb, eb) = emit_struct_codecs(
                    blubber,
                    specs,
                    &lrefs,
                    &rest_id,
                    &dst_rest,
                    &quote!(__body),
                    &lp,
                );
                val_arms.push(
                    quote!(#tag => (|| -> #blubber::Result<()> { #vb })().map_err(|__e| __e.rebase(1))),
                );
                meas_arms.push(quote!(#pat => #blubber::handles::check_add_u32(1, (|| -> #blubber::Result<u32> { #mb })()?)));
                enc_arms.push(quote!(#pat => {
                    let __body = (|| -> #blubber::Result<u32> { #mb })()?;
                    let __tot = #blubber::handles::check_add_u32(1, __body)?;
                    #blubber::handles::check_exact_len(__dst, __tot as usize)?;
                    __dst[0] = #tag;
                    let #dst_rest = &mut __dst[1..];
                    #eb
                }));
                let rreads = specs.iter().zip(&locals).enumerate().map(|(i, (f, l))| {
                    let ty = f.ty;
                    quote!(let #l: <#ty as #blubber::Schema>::Ref<'a> = #blubber::handles::read_record_field::<#ty>(#rest_id, __cb, #lp.0, #lp.1, #lp.2[#i])?;)
                });
                ref_arms.push(quote!(#tag => {
                    let __cb = #blubber::handles::check_add_u32(__base, 1)?;
                    #blubber::handles::check_struct_open_len(#rest_id, __cb, #lp.0, #lp.1, #lp.3)?;
                    #(#rreads)*
                    ::core::result::Result::Ok(#rctor)
                }));
                let dec_inits = specs.iter().zip(&locals).map(|(f, l)| {
                    let ty = f.ty;
                    quote!(let mut #l: ::core::option::Option<<#ty as #blubber::Schema>::Ref<'a>> = ::core::option::Option::None;)
                });
                let dec_fixed = specs.iter().zip(&locals).enumerate().map(|(i, (f, l))| {
                    let ty = f.ty;
                    quote!(if let ::core::option::Option::Some(__w) = <#ty as #blubber::Schema>::FIXED_SIZE {
                        let __o = #lp.2[#i];
                        #l = ::core::option::Option::Some(<#ty as #blubber::Schema>::decode_slice(&#rest_id[__o as usize..(__o + __w) as usize]).map_err(|__e| __e.rebase(__o))?);
                    })
                });
                let dec_var = specs.iter().zip(&locals).enumerate().map(|(i, (f, l))| {
                    let ty = f.ty;
                    quote!(if <#ty as #blubber::Schema>::FIXED_SIZE.is_none() {
                        let (__sl, __s) = #blubber::handles::next_struct_var_slice(#rest_id, __fl, __ps, __pl, __vc, #lp.2[#i], &mut __prev)?;
                        #l = ::core::option::Option::Some(<#ty as #blubber::Schema>::decode_slice(__sl).map_err(|__e| __e.rebase(__s))?);
                    })
                });
                let dec_unwrap = locals.iter().map(|l| {
                    quote!(let ::core::option::Option::Some(#l) = #l else { return ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::InvalidSchema, #blubber::Error::NO_OFFSET)); };)
                });
                let dec_hdr = emit_struct_header_check(blubber, &rest_id, &lp);
                dec_arms.push(quote!(#tag => (|| -> #blubber::Result<#ref_id<'a>> {
                    #dec_hdr
                    #(#dec_inits)*
                    #(#dec_fixed)*
                    if __vc > 0 { let (__pl, mut __prev) = (__tot - __ps, 0u32); #(#dec_var)* }
                    #(#dec_unwrap)*
                    ::core::result::Result::Ok(#rctor)
                })().map_err(|__e| __e.rebase(1))));
                let vacc = emit_nested_mut_accessors(blubber, specs, vid.span(), false, &lp);
                let doc_vm = format!("Mutable handle for `{name_str}::{rn}`.");
                extra_muts.push(quote! {
                    #(#pass)* #[doc = #doc_vm] #vis struct #v_mut<'a> { __blubber_inner: #blubber::handles::RecordRegion<'a> }
                    #(#impl_pass)* #[allow(missing_docs)] impl<'a> #v_mut<'a> {
                        #[inline(always)] pub fn rb(&mut self) -> #v_mut<'_> { #v_mut { __blubber_inner: self.__blubber_inner.rb() } }
                        #(#vacc)*
                    }
                });
                as_muts.push(quote!(#[inline(always)] pub fn #as_fn(self) -> #blubber::Result<::core::option::Option<#v_mut<'a>>> {
                    ::core::result::Result::Ok(self.__blubber_inner.as_variant_record(#tag, #lp.0, #lp.1)?.map(|__r| #v_mut { __blubber_inner: __r }))
                }));
            }
        }
    }

    let fa = emit_field_access_impl(blubber, ident, Some(&mut_id));
    let (di, dr, dm) = (
        format!("Initializer for [`{name_str}`]."),
        format!("View over [`{name_str}`]."),
        format!("Mutable handle for [`{name_str}`]."),
    );

    Ok(quote! {
        #(#pass)* #(#docs_attrs)* #[derive(Clone, Copy, Debug)] #vis struct #ident;
        #(#pass)* #[doc = #di] #[allow(missing_docs)] #[derive(Clone, Copy)] #vis enum #init_id<'a> { #(#init_vs,)* }
        #(#pass)* #[doc = #dr] #[allow(missing_docs)] #[derive(Clone, Copy)] #vis enum #ref_id<'a> { #(#ref_vs,)* }
        #(#pass)* #[doc = #dm] #vis struct #mut_id<'a> { __blubber_inner: #blubber::handles::EnumMut<'a, #ident> }
        #(#extra_muts)*
        #(#impl_pass)* impl #ident { #(#layouts)* }
        #(#impl_pass)* #[allow(missing_docs)] impl<'a> #mut_id<'a> {
            #[inline(always)] pub const fn from_region(r: #blubber::handles::VarRegion<'a>) -> Self { Self { __blubber_inner: #blubber::handles::EnumMut::from_region(r) } }
            #[inline(always)] pub fn rb(&mut self) -> #mut_id<'_> { #mut_id { __blubber_inner: self.__blubber_inner.rb() } }
            #[inline(always)] pub fn tag(&self) -> #blubber::Result<u8> { self.__blubber_inner.tag() }
            #[inline(always)] pub fn get(&self) -> #blubber::Result<#ref_id<'_>> { self.__blubber_inner.get() }
            #[inline(always)] pub fn set(&mut self, init: #init_id<'_>) -> #blubber::Result<()> { self.__blubber_inner.set(&init) }
            #(#as_muts)*
        }
        #(#impl_pass)* #[forbid(unsafe_code)] #[allow(unused_assignments, unused_mut, unused_variables, clippy::needless_lifetimes, clippy::unused_unit)]
        const _: () = {
            impl #blubber::__private::MacroSealed for #ident {}
            impl #blubber::Schema for #ident {
                const KIND: #blubber::Kind = #blubber::Kind::Variable;
                const FIXED_SIZE: ::core::option::Option<u32> = ::core::option::Option::None;
                const MIN_SIZE: u32 = #blubber::handles::min_u32(&[#(#min_exprs),*]);
                const DEPTH: u8 = Self::WIRE_DESCRIPTOR.depth();
                const WIRE_DESCRIPTOR: &'static #blubber::identity::WireDescriptor = &#blubber::identity::WireDescriptor::Enum { name: #name_str, rule: #blubber::identity::EnumRule::Variable, variants: &[#(#desc_vs),*] };
                type Init<'a> = #init_id<'a>;
                type Ref<'a> = #ref_id<'a>;
                type Mut<'a> = #mut_id<'a>;
                #[inline] fn validate(__b: &[u8]) -> #blubber::Result<()> {
                    let (&__t, #rest_id) = __b.split_first().ok_or_else(|| #blubber::Error::new(#blubber::ErrorKind::Truncated, 0))?;
                    match __t { #(#val_arms,)* _ => ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::InvalidTag, 0)) }
                }
                #[inline] fn measure(__i: &Self::Init<'_>) -> #blubber::Result<u32> { match __i { #(#meas_arms,)* } }
                #[inline] fn encode(__i: &Self::Init<'_>, __dst: &mut [u8]) -> #blubber::Result<()> { match __i { #(#enc_arms,)* } }
                #[inline] fn open_ref<'a>(__b: &'a [u8], __base: u32) -> #blubber::Result<Self::Ref<'a>> {
                    let (&__t, #rest_id) = __b.split_first().ok_or_else(|| #blubber::Error::new(#blubber::ErrorKind::Truncated, __base))?;
                    match __t { #(#ref_arms,)* _ => ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::InvalidTag, __base)) }
                }
                fn decode_slice<'a>(__b: &'a [u8]) -> #blubber::Result<Self::Ref<'a>> {
                    let (&__t, #rest_id) = __b.split_first().ok_or_else(|| #blubber::Error::new(#blubber::ErrorKind::Truncated, 0))?;
                    match __t { #(#dec_arms,)* _ => ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::InvalidTag, 0)) }
                }
            }
            impl #blubber::handles::MutFromRegion for #ident {
                #[inline(always)] fn from_var_region<'a>(r: #blubber::handles::VarRegion<'a>) -> #blubber::Result<Self::Mut<'a>> { ::core::result::Result::Ok(#mut_id::from_region(r)) }
            }
            #fa
            const _: () = { #blubber::handles::assert_schema_const::<#ident>(); };
        };
    })
}

pub(crate) fn expand_fixed_enum(
    item: ItemEnum,
    padded: bool,
    blubber: &TokenStream,
) -> syn::Result<TokenStream> {
    let (ident, name_str) = (&item.ident, unraw_name(&item.ident));
    let impl_pass = split_impl_attrs(&item.attrs);
    let variants = parse_variants(&item, "#[blubber::record(fixed)]")?;
    let (mut ws, mut desc_vs, mut dec_arms, mut enc_arms) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    for v in &variants {
        let (vid, tag) = (v.ident, v.tag);
        match &v.shape {
            Shape::Unit => {
                ws.push(quote!(0u32));
                desc_vs.push(v_desc(blubber, v, quote!(::core::option::Option::None)));
                let pad = if padded {
                    quote!(#blubber::handles::check_zero_padding(&__b[1..]).map_err(|__e| __e.rebase(1))?;)
                } else {
                    quote!()
                };
                dec_arms.push(quote!(#tag => { #pad ::core::result::Result::Ok(Self::#vid) }));
                enc_arms.push(quote!(Self::#vid => { __d[0] = #tag; __d[1..].fill(0); }));
            }
            Shape::Single(ty) => {
                let w = quote!(<#ty as #blubber::Fixed>::SIZE);
                ws.push(w.clone());
                desc_vs.push(v_desc(
                    blubber,
                    v,
                    quote!(::core::option::Option::Some(<#ty as #blubber::Fixed>::WIRE_DESCRIPTOR)),
                ));
                dec_arms.push(quote!(#tag => {
                    let __w = #w;
                    let __v = <#ty as #blubber::Fixed>::decode(&__b[1..(1 + __w) as usize]).map_err(|__e| __e.rebase(1))?;
                    #blubber::handles::check_trailing_zero_padding(__b, 1 + __w)?;
                    ::core::result::Result::Ok(Self::#vid(__v))
                }));
                enc_arms.push(quote!(Self::#vid(__v) => {
                    let __p = (1 + #w) as usize;
                    __d[0] = #tag;
                    <#ty as #blubber::Fixed>::encode_into(__v, &mut __d[1..__p]);
                    if __p < __d.len() { __d[__p..].fill(0); }
                }));
            }
            Shape::Multi(is_struct, specs) => {
                let tys: Vec<&Type> = specs.iter().map(|f| f.ty).collect();
                let locs = locals_for(specs.len());
                let lvals: Vec<TokenStream> = locs.iter().map(|l| quote!(#l)).collect();
                let (dec_loop, enc_loop) = emit_fixed_codec_loops(blubber, &tys, &locs, &lvals);
                let w = quote!({ 0u32 #(+ <#tys as #blubber::Fixed>::SIZE)* });
                ws.push(w.clone());
                let df = emit_struct_desc_fields(blubber, specs, true);
                desc_vs.push(v_desc(blubber, v, quote!(::core::option::Option::Some(&#blubber::identity::WireDescriptor::Struct { name: "", fixed_bytes: #w, fields: #df }))));
                let ctor = v_expr(&quote!(Self), vid, *is_struct, specs, &locs);
                dec_arms.push(quote!(#tag => { let mut __o: u32 = 1; #dec_loop #blubber::handles::check_trailing_zero_padding(__b, __o)?; ::core::result::Result::Ok(#ctor) }));
                enc_arms.push(quote!(#ctor => { __d[0] = #tag; let mut __o: u32 = 1; #enc_loop if (__o as usize) < __d.len() { __d[__o as usize..].fill(0); } }));
            }
        }
    }

    let mut emitted = item.clone();
    emitted.attrs.retain(|a| !a.path().is_ident("blubber"));
    emitted.variants.iter_mut().for_each(|v| {
        v.attrs.retain(|a| !a.path().is_ident("blubber"));
        retain_non_blubber_fields(&mut v.fields);
    });
    let rule = if padded {
        quote!(#blubber::identity::EnumRule::PaddedFixed)
    } else {
        quote!(#blubber::identity::EnumRule::EqualFixed)
    };

    Ok(quote! {
        #emitted
        #(#impl_pass)* #[forbid(unsafe_code)] #[allow(unused_assignments, unused_mut, unused_variables)]
        const _: () = {
            impl #blubber::__private::MacroSealed for #ident {}
            impl #blubber::Fixed for #ident {
                const SIZE: u32 = #blubber::handles::compute_fixed_enum_size(&[#(#ws),*], #padded);
                type Mode = #blubber::codecs::Constrained;
                const WIRE_DESCRIPTOR: &'static #blubber::identity::WireDescriptor = &#blubber::identity::WireDescriptor::Enum { name: #name_str, rule: #rule, variants: &[#(#desc_vs),*] };
                #[inline] fn read_exact(__b: &[u8]) -> #blubber::Result<Self> { match __b[0] { #(#dec_arms,)* _ => ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::InvalidTag, 0)) } }
                #[inline] fn decode(__b: &[u8]) -> #blubber::Result<Self> { #blubber::handles::check_exact_len(__b, <Self as #blubber::Fixed>::SIZE as usize)?; Self::read_exact(__b) }
                #[inline] fn encode_into(self, __d: &mut [u8]) { match self { #(#enc_arms,)* } }
            }
            const _: () = { #blubber::handles::assert_schema_const::<#ident>(); };
        };
    })
}
