//! Code generation for `#[blubber::account]`, `#[blubber::record]` structs, and `#[blubber::record(fixed)]` structs.

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{Fields, GenericParam, Ident, ItemStruct, Type, WherePredicate};

use super::verus_emit::{expand_account_verus, expand_fixed_record_verus};
use super::wire_emit::{
    emit_field_access_impl, emit_fixed_codec_loops, emit_nested_mut_accessors, emit_struct_codecs,
    emit_struct_desc_fields, emit_struct_layout_expr, locals_for, parse_named_specs, FieldSpec,
};
use super::{
    err, retain_non_blubber_fields, split_attrs, split_impl_attrs, unraw_name, AccountAttrs,
};

fn struct_named_specs<'a>(
    fields: &'a Fields,
    mac: &str,
    id: &Ident,
    allow_var_hints: bool,
) -> syn::Result<Vec<FieldSpec<'a>>> {
    let Fields::Named(named) = fields else {
        return Err(err(id, format!("`{mac}` requires named fields")));
    };
    if named.named.is_empty() || named.named.len() > u16::MAX as usize {
        return Err(err(id, format!("`{mac}` requires 1..=65535 fields")));
    }
    parse_named_specs(named, "field", allow_var_hints)
}

pub(crate) fn expand_schema_struct(
    account: Option<AccountAttrs>,
    item: ItemStruct,
    blubber: &TokenStream,
) -> syn::Result<TokenStream> {
    let mac = if account.is_some() {
        "#[blubber::account]"
    } else {
        "#[blubber::record]"
    };
    if !item.generics.params.is_empty() {
        return Err(err(
            &item.generics,
            format!("`{mac}` structs cannot be generic"),
        ));
    }
    let (vis, ident, name_str) = (&item.vis, &item.ident, unraw_name(&item.ident));
    let (pass, docs_attrs) = split_attrs(&item.attrs);
    let impl_pass = split_impl_attrs(&item.attrs);
    let specs = struct_named_specs(
        &item.fields,
        mac,
        ident,
        account.as_ref().is_some_and(|a| a.verus),
    )?;
    let n = specs.len();

    let (init_id, ref_id, mut_id) = (
        format_ident!("{ident}Init"),
        format_ident!("{ident}Ref"),
        format_ident!("{ident}Mut"),
    );
    let (layout_expr, desc_fields, lr) = (
        emit_struct_layout_expr(blubber, &specs),
        emit_struct_desc_fields(blubber, &specs, false),
        quote!(#ident::__BLUBBER_LAYOUT),
    );
    let (bytes_id, dst_id, init_arg) = (
        Ident::new("__blubber_bytes", Span::mixed_site()),
        Ident::new("__blubber_dst", Span::mixed_site()),
        Ident::new("__blubber_init", Span::mixed_site()),
    );
    let init_exprs: Vec<TokenStream> = specs
        .iter()
        .map(|f| {
            let fi = f.ident.unwrap();
            quote!(&#init_arg.#fi)
        })
        .collect();
    let (val_body, meas_body, enc_body) = emit_struct_codecs(
        blubber,
        &specs,
        &init_exprs,
        &bytes_id,
        &dst_id,
        &quote!(<Self as #blubber::Schema>::measure(#init_arg)?),
        &lr,
    );

    let ftys: Vec<_> = specs.iter().map(|f| f.ty).collect();
    let init_fields = specs.iter().map(|f| {
        let (fv, fi, ty, fa) = (f.vis.unwrap(), f.ident.unwrap(), f.ty, &f.attrs);
        quote!(#(#fa)* #fv #fi: <#ty as #blubber::Schema>::Init<'a>)
    });
    let ref_getters = specs.iter().enumerate().map(|(i, f)| {
        let (fi, ty, doc) = (f.ident.unwrap(), f.ty, format!("Reads `{}`.", f.rust_name));
        quote!(#[doc = #doc] #[inline(always)] pub fn #fi(&self) -> <#ty as #blubber::handles::FieldAccess>::ReadOut<'a> { <#ty as #blubber::handles::FieldAccess>::read_struct_field(self.__blubber_bytes, self.__blubber_base, #lr.0, #lr.1, #lr.2[#i]) })
    });
    let (di, dr, dm) = (
        format!("Initializer for [`{name_str}`]."),
        format!("View over [`{name_str}`]."),
        format!("Mutable handle for [`{name_str}`]."),
    );
    let ctfe = quote!(#blubber::handles::assert_schema_const::<#ident>(); #(#blubber::handles::assert_schema_const::<#ftys>();)*);

    let is_verus_acct = account.as_ref().is_some_and(|a| a.verus);
    let (prefix_def, mut_def, mut_impl, marker_x, trait_x, ctfe_x) = if let Some(acct) = account {
        let prefix_id = format_ident!("{ident}Prefix");
        let dp = format!("Exhaustive fixed-prefix snapshot for [`{name_str}`] (variable fields use [`blubber::Var`]).");
        let prefix_fields = specs.iter().map(|f| {
            let (fv, fi, ty, fa) = (f.vis.unwrap(), f.ident.unwrap(), f.ty, &f.attrs);
            quote!(#(#fa)* #fv #fi: <#ty as #blubber::handles::FieldAccess>::PrefixField)
        });
        let prefix_reads = specs.iter().enumerate().map(|(i, f)| {
            let (fi, ty) = (f.ident.unwrap(), f.ty);
            quote!(#fi: <#ty as #blubber::handles::FieldAccess>::read_prefix_field(__b, #lr.2[#i])?)
        });
        let prefix_writes = specs.iter().enumerate().map(|(i, f)| {
            let (fi, ty) = (f.ident.unwrap(), f.ty);
            quote!(<#ty as #blubber::handles::FieldAccess>::write_prefix_field(&__p.#fi, __d, #lr.2[#i])?;)
        });
        let (ns, epoch, doc_lines) = (
            acct.namespace.unwrap_or_else(|| name_str.clone()),
            acct.semantic_epoch,
            crate::extract_docs(&item.attrs),
        );
        let (disc, ovr) = match acct.discriminator {
            Some(b) => (
                quote!([#(#b),*]),
                quote!(::core::option::Option::Some([#(#b),*])),
            ),
            None => (
                quote!(#blubber::account_discriminator(#ns, #epoch, <Self as #blubber::Schema>::WIRE_DESCRIPTOR)),
                quote!(::core::option::Option::None),
            ),
        };
        let mm = specs.iter().enumerate().map(|(i, f)| {
            let (fi, ty, rn) = (f.ident.unwrap(), f.ty, &f.rust_name);
            let (sid, rid) = (format_ident!("set_{rn}", span = fi.span()), format_ident!("read_{rn}", span = fi.span()));
            quote! {
                #[inline(always)] pub fn #fi(&mut self) -> <#ty as #blubber::handles::FieldAccess>::RootMutOut<'_> { <#ty as #blubber::handles::FieldAccess>::root_field_mut(&mut self.__blubber_buf, #lr.1, #lr.2[#i]) }
                #[inline(always)] pub fn #rid(&self) -> <#ty as #blubber::handles::FieldAccess>::ReadOut<'_> { <#ty as #blubber::handles::FieldAccess>::read_root_field(&self.__blubber_buf, #lr.1, #lr.2[#i]) }
                #[inline(always)] pub fn #sid(&mut self, __v: <#ty as #blubber::handles::FieldAccess>::SetVal<'_>) -> <#ty as #blubber::handles::FieldAccess>::SetOut { <#ty as #blubber::handles::FieldAccess>::set_root_field(&mut self.__blubber_buf, #lr.1, #lr.2[#i], __v) }
            }
        });
        (
            quote!(#(#pass)* #[doc = #dp] #[allow(missing_docs)] #[derive(Clone, Copy)] #vis struct #prefix_id { #(#prefix_fields,)* }),
            quote!(__blubber_buf: #blubber::handles::AccountEdit<'a>),
            quote! {
                #[inline(always)] pub fn rb(&mut self) -> #mut_id<'_> { #mut_id { __blubber_buf: self.__blubber_buf.rb() } }
                #[inline(always)] pub fn used_len(&self) -> u32 { self.__blubber_buf.used_len() }
                #[inline(always)] pub fn spare_len(&self) -> u32 { self.__blubber_buf.spare_len() }
                #[inline(always)] pub fn edit_gen(&self) -> u16 { self.__blubber_buf.edit_gen() }
                #(#mm)*
            },
            quote! {
                pub const DISCRIMINATOR: [u8; 8] = <Self as #blubber::Account>::DISCRIMINATOR;
                pub const NAMESPACE: &'static str = <Self as #blubber::Account>::NAMESPACE;
                pub const SEMANTIC_EPOCH: u32 = <Self as #blubber::Account>::SEMANTIC_EPOCH;
                pub const FIXED_PREFIX_LEN: usize = <Self as #blubber::Account>::FIXED_PREFIX_LEN;
                pub const MIN_ACCOUNT_LEN: u32 = <Self as #blubber::Account>::MIN_ACCOUNT_LEN;
                pub const CHUNK_OVERHEAD: u32 = <Self as #blubber::Account>::CHUNK_OVERHEAD;
                #[cfg(not(target_os = "solana"))] pub const EXPORT: #blubber::AccountExport = <Self as #blubber::Account>::EXPORT;
                #[inline(always)] pub const fn space(spare: u32) -> #blubber::Result<u32> { #blubber::handles::check_add_u32(Self::MIN_ACCOUNT_LEN, spare) }
                #[inline(always)] pub fn encoded_len_of(init: &#init_id<'_>) -> #blubber::Result<u32> { #blubber::handles::check_add_u32(16, <Self as #blubber::Schema>::measure(init)?) }
                #[inline(always)] pub fn init(b: &mut [u8], init: #init_id<'_>) -> #blubber::Result<u32> { <Self as #blubber::Account>::init(b, init) }
                #[inline(always)] pub fn header(b: &[u8]) -> #blubber::Result<#blubber::EnvelopeHeader> { <Self as #blubber::Account>::header(b) }
                #[inline(always)] pub fn open<'a>(b: &'a [u8]) -> #blubber::Result<#ref_id<'a>> { <Self as #blubber::Account>::open(b) }
                #[inline(always)] pub fn verify(b: &[u8]) -> #blubber::Result<()> { <Self as #blubber::Account>::verify(b) }
                #[inline(always)] pub fn edit<R>(b: &mut [u8], f: impl ::core::ops::FnOnce(#mut_id<'_>) -> #blubber::Result<R>) -> #blubber::Result<R> { <Self as #blubber::Account>::edit(b, f) }
                #[inline(always)] pub fn lock_for_cpi(b: &mut [u8]) -> #blubber::Result<#blubber::CpiLock<Self>> { <Self as #blubber::Account>::lock_for_cpi(b) }
                #[inline(always)] pub fn close(b: &mut [u8]) -> #blubber::Result<()> { <Self as #blubber::Account>::close(b) }
            },
            quote! {
                #[allow(unexpected_cfgs)]
                impl #blubber::Account for #ident {
                    type Prefix = #prefix_id;
                    const DISCRIMINATOR: [u8; 8] = #disc;
                    const NAMESPACE: &'static str = #ns;
                    const SEMANTIC_EPOCH: u32 = #epoch;
                    const FIXED_PREFIX_LEN: usize = #lr.0 as usize;
                    const MIN_ACCOUNT_LEN: u32 = match 16u32.checked_add(<Self as #blubber::Schema>::MIN_SIZE) { ::core::option::Option::Some(__v) => __v, ::core::option::Option::None => ::core::panic!("MIN_ACCOUNT_LEN overflow") };
                    #[cfg(not(target_os = "solana"))]
                    const EXPORT: #blubber::AccountExport = #blubber::AccountExport {
                        name: #name_str, namespace: Self::NAMESPACE, semantic_epoch: Self::SEMANTIC_EPOCH,
                        discriminator_override: #ovr, discriminator: Self::DISCRIMINATOR, fixed_prefix_len: #lr.0,
                        min_account_len: Self::MIN_ACCOUNT_LEN, depth: <Self as #blubber::Schema>::DEPTH,
                        docs: &[#(#doc_lines),*], descriptor: <Self as #blubber::Schema>::WIRE_DESCRIPTOR,
                    };
                    #[inline(always)] fn open_mut<'a>(b: &'a mut [u8], used: &'a mut u32, __seal: #blubber::__private::Seal) -> #blubber::Result<Self::Mut<'a>> {
                        ::core::result::Result::Ok(#mut_id { __blubber_buf: #blubber::handles::AccountEdit::open_mut::<Self>(b, used, __seal)? })
                    }
                    #[inline] fn read_prefix(__b: &[u8]) -> #blubber::Result<Self::Prefix> {
                        #blubber::handles::check_exact_len(__b, Self::FIXED_PREFIX_LEN)?;
                        ::core::result::Result::Ok(#prefix_id { #(#prefix_reads,)* })
                    }
                    #[inline] fn write_prefix(__p: &Self::Prefix, __d: &mut [u8]) -> #blubber::Result<()> {
                        #blubber::handles::check_exact_len(__d, Self::FIXED_PREFIX_LEN)?;
                        #(#prefix_writes)*
                        ::core::result::Result::Ok(())
                    }
                }
            },
            quote!(#blubber::identity::assert_valid_discriminator(<#ident as #blubber::Account>::DISCRIMINATOR); ::core::assert!(<#ident as #blubber::Account>::FIXED_PREFIX_LEN == (#lr.0 as usize));),
        )
    } else {
        let mm = emit_nested_mut_accessors(blubber, &specs, ident.span(), true, &lr);
        let fa = emit_field_access_impl(blubber, ident, None);
        (
            quote!(),
            quote!(__blubber_inner: #blubber::handles::RecordHandle<'a, #ident>),
            quote! {
                #[inline(always)] pub fn rb(&mut self) -> #mut_id<'_> { #mut_id { __blubber_inner: self.__blubber_inner.rb() } }
                #[inline(always)] pub fn get(&self) -> #blubber::Result<#ref_id<'_>> { self.__blubber_inner.get() }
                #[inline(always)] pub fn set(&mut self, init: #init_id<'_>) -> #blubber::Result<()> { self.__blubber_inner.set(&init) }
                #(#mm)*
            },
            quote!(),
            quote! {
                impl #blubber::handles::MutFromRegion for #ident {
                    #[inline(always)] fn from_var_region<'a>(r: #blubber::handles::VarRegion<'a>) -> #blubber::Result<Self::Mut<'a>> {
                        ::core::result::Result::Ok(#mut_id { __blubber_inner: #blubber::handles::RecordHandle::new(#blubber::handles::RecordRegion::new(r, #lr.0, #lr.1)?) })
                    }
                }
                #fa
            },
            quote!(),
        )
    };

    let verus_gate =
        is_verus_acct.then(|| quote!(#[allow(unexpected_cfgs)] #[cfg(not(verus_only))]));
    let common_tokens = quote! {
        #verus_gate #(#pass)* #[doc = #di] #[allow(missing_docs)] #[derive(Clone, Copy)] #vis struct #init_id<'a> { #(#init_fields,)* }
        #verus_gate #(#pass)* #[doc = #dr] #[derive(Clone, Copy)] #vis struct #ref_id<'a> { __blubber_bytes: &'a [u8], __blubber_base: u32 }
        #verus_gate #(#pass)* #[doc = #dm] #vis struct #mut_id<'a> { #mut_def }
        #verus_gate #(#impl_pass)* #[allow(missing_docs, unexpected_cfgs)] impl #ident { #[doc(hidden)] const __BLUBBER_LAYOUT: (u32, u16, [u32; #n], u32, u32) = #layout_expr; #marker_x }
        #verus_gate #(#impl_pass)* #[allow(missing_docs)] impl<'a> #ref_id<'a> {
            #[inline(always)] pub const fn as_bytes(&self) -> &'a [u8] { self.__blubber_bytes }
            #(#ref_getters)*
        }
        #verus_gate #(#impl_pass)* #[allow(missing_docs)] impl<'a> #mut_id<'a> { #mut_impl }
        #verus_gate #(#impl_pass)* #[forbid(unsafe_code)] #[allow(unexpected_cfgs, unused_assignments, unused_mut, unused_variables, clippy::needless_lifetimes, clippy::unused_unit)]
        const _: () = {
            impl #blubber::__private::MacroSealed for #ident {}
            impl #blubber::Schema for #ident {
                const KIND: #blubber::Kind = if #lr.1 == 0 { #blubber::Kind::Fixed } else { #blubber::Kind::Variable };
                const FIXED_SIZE: ::core::option::Option<u32> = if #lr.1 == 0 { ::core::option::Option::Some(#lr.0) } else { ::core::option::Option::None };
                const MIN_SIZE: u32 = #lr.4;
                const DEPTH: u8 = Self::WIRE_DESCRIPTOR.depth();
                const WIRE_DESCRIPTOR: &'static #blubber::identity::WireDescriptor = &#blubber::identity::WireDescriptor::Struct { name: #name_str, fixed_bytes: #lr.0, fields: #desc_fields };
                const NEEDS_VALIDATION: bool = #lr.1 != 0 #( || <#ftys as #blubber::Schema>::NEEDS_VALIDATION )*;
                type Init<'a> = #init_id<'a>;
                type Ref<'a> = #ref_id<'a>;
                type Mut<'a> = #mut_id<'a>;
                #[inline] fn validate(#bytes_id: &[u8]) -> #blubber::Result<()> { #val_body }
                #[inline] fn measure(#init_arg: &Self::Init<'_>) -> #blubber::Result<u32> { #meas_body }
                #[inline] fn encode(#init_arg: &Self::Init<'_>, #dst_id: &mut [u8]) -> #blubber::Result<()> { #enc_body }
                #[inline(always)] fn open_ref<'a>(b: &'a [u8], base: u32) -> #blubber::Result<Self::Ref<'a>> {
                    #blubber::handles::check_struct_open_len(b, base, #lr.0, #lr.1, #lr.3)?;
                    ::core::result::Result::Ok(#ref_id { __blubber_bytes: b, __blubber_base: base })
                }
            }
            #trait_x
            const _: () = { #ctfe #ctfe_x };
        };
    };

    if is_verus_acct {
        return expand_account_verus(&item, &specs, blubber, common_tokens);
    }

    Ok(quote! {
        #(#pass)* #(#docs_attrs)* #[derive(Clone, Copy, Debug)] #vis struct #ident;
        #prefix_def
        #common_tokens
    })
}

pub(crate) fn expand_fixed_record(
    item: ItemStruct,
    verus: bool,
    blubber: &TokenStream,
) -> syn::Result<TokenStream> {
    let (ident, name_str) = (&item.ident, unraw_name(&item.ident));
    let impl_pass = split_impl_attrs(&item.attrs);
    let is_gen = !item.generics.params.is_empty();
    for p in &item.generics.params {
        if matches!(p, GenericParam::Lifetime(_)) {
            return Err(err(
                p,
                "`#[blubber::record(fixed)]` cannot have lifetime params",
            ));
        }
    }
    let specs = struct_named_specs(&item.fields, "#[blubber::record(fixed)]", ident, false)?;
    let desc_fields = emit_struct_desc_fields(blubber, &specs, true);
    let fids: Vec<&Ident> = specs.iter().map(|f| f.ident.unwrap()).collect();
    let ftys: Vec<&Type> = specs.iter().map(|f| f.ty).collect();
    let locals = locals_for(specs.len());
    let self_fields: Vec<TokenStream> = fids.iter().map(|fi| quote!(self.#fi)).collect();
    let (dec_loop, enc_loop) = emit_fixed_codec_loops(blubber, &ftys, &locals, &self_fields);

    let (mut preds, mut acc_mode, mut step_modes) = (
        Vec::<WherePredicate>::new(),
        quote!(#blubber::codecs::Pod),
        Vec::new(),
    );
    for ty in &ftys {
        if is_gen {
            preds.push(syn::parse2(quote!(#ty: #blubber::Fixed))?);
            preds.push(syn::parse2(
                quote!(#acc_mode: #blubber::codecs::Combine<<#ty as #blubber::Fixed>::Mode>),
            )?);
        }
        step_modes.push(acc_mode.clone());
        acc_mode =
            quote!(#blubber::codecs::CombinedMode<#acc_mode, <#ty as #blubber::Fixed>::Mode>);
    }

    let (mut pat, mut chain) = (quote!(()), quote!(|| ()));
    for (i, ((ty, loc), pm)) in ftys.iter().zip(&locals).zip(&step_modes).enumerate() {
        let prev = &ftys[..i];
        let off = quote!(0u32 #(+ <#prev as #blubber::Fixed>::SIZE)*);
        let last = i + 1 == ftys.len();
        let (fn_pat, body) = if last {
            (pat.clone(), quote!(Self { #(#fids: #locals,)* }))
        } else {
            (quote!(__a), quote!((__a, #loc)))
        };
        let call = quote!(<#pm as #blubber::codecs::Combine<<#ty as #blubber::Fixed>::Mode>>::combine_with(#chain, || {
            let (__o, __w) = (#off, <#ty as #blubber::Fixed>::SIZE);
            <<#ty as #blubber::Fixed>::Mode as #blubber::codecs::ReadMode>::rebase(<#ty as #blubber::Fixed>::read_exact(&__b[__o as usize..(__o + __w) as usize]), __o)
        }, |#fn_pat, #loc| #body));
        chain = if last { call } else { quote!(|| #call) };
        pat = quote!((#pat, #loc));
    }

    let (impl_g, ty_g, orig_w) = item.generics.split_for_impl();
    let (mut sw, mut fw) = (orig_w.cloned(), orig_w.cloned());
    if is_gen {
        fw.get_or_insert_with(|| syn::parse_quote!(where))
            .predicates
            .extend(preds);
        let sc = sw.get_or_insert_with(|| syn::parse_quote!(where));
        for ty in &ftys {
            sc.predicates
                .push(syn::parse2(quote!(#ty: #blubber::Fixed))?);
        }
    }

    let mut emitted = item.clone();
    emitted.attrs.retain(|a| !a.path().is_ident("blubber"));
    retain_non_blubber_fields(&mut emitted.fields);
    let ctfe = (!is_gen)
        .then(|| quote!(const _: () = { #blubber::handles::assert_schema_const::<#ident>(); };));

    let normal_const_block = quote! {
        #(#impl_pass)* #[forbid(unsafe_code)] #[allow(unused_assignments, unused_mut, unused_variables, clippy::needless_lifetimes, clippy::type_complexity)]
        const _: () = {
            impl #impl_g #blubber::__private::MacroSealed for #ident #ty_g #sw {}
            impl #impl_g #blubber::Fixed for #ident #ty_g #fw {
                const SIZE: u32 = #blubber::handles::sum_fixed_widths(&[#(<#ftys as #blubber::Fixed>::SIZE),*]);
                type Mode = #acc_mode;
                const WIRE_DESCRIPTOR: &'static #blubber::identity::WireDescriptor = &#blubber::identity::WireDescriptor::Struct { name: #name_str, fixed_bytes: <Self as #blubber::Fixed>::SIZE, fields: #desc_fields };
                #[inline(always)] fn read_exact(__b: &[u8]) -> #blubber::codecs::FixedOut<Self> { let _ = <Self as #blubber::Fixed>::SIZE; #chain }
                #[inline(always)] fn decode(__b: &[u8]) -> #blubber::Result<Self> {
                    #blubber::handles::check_exact_len(__b, <Self as #blubber::Fixed>::SIZE as usize)?;
                    let mut __o: u32 = 0; #dec_loop
                    ::core::result::Result::Ok(Self { #(#fids: #locals,)* })
                }
                #[inline(always)] fn encode_into(self, __d: &mut [u8]) { let _ = <Self as #blubber::Fixed>::SIZE; let mut __o: u32 = 0; #enc_loop }
            }
            #ctfe
        };
    };

    if verus {
        return expand_fixed_record_verus(&item, &specs, blubber, normal_const_block);
    }

    Ok(quote! {
        #emitted
        #normal_const_block
    })
}
