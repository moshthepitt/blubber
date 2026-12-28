//! Code generation for `#[blubber::account]`, `#[blubber::record]` structs, and `#[blubber::record(fixed)]` structs.

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{Fields, GenericParam, Ident, ItemStruct, Type, WherePredicate};

use super::wire_emit::{
    emit_field_access_impl, emit_fixed_codec_loops, emit_nested_mut_accessors, emit_struct_codecs,
    emit_struct_desc_fields, emit_struct_layout_expr, locals_for, parse_named_specs, FieldSpec,
};
use super::{err, retain_non_blubber_fields, split_attrs, unraw_name, AccountAttrs};

fn struct_named_specs<'a>(
    fields: &'a Fields,
    mac: &str,
    id: &Ident,
) -> syn::Result<Vec<FieldSpec<'a>>> {
    let Fields::Named(named) = fields else {
        return Err(err(id, format!("`{mac}` requires named fields")));
    };
    if named.named.is_empty() || named.named.len() > u16::MAX as usize {
        return Err(err(id, format!("`{mac}` requires 1..=65535 fields")));
    }
    parse_named_specs(named, "field")
}

pub(crate) fn expand_schema_struct(
    account: Option<AccountAttrs>,
    item: ItemStruct,
    v2: &TokenStream,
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
    let specs = struct_named_specs(&item.fields, mac, ident)?;
    let n = specs.len();

    let (init_id, ref_id, mut_id) = (
        format_ident!("{ident}Init"),
        format_ident!("{ident}Ref"),
        format_ident!("{ident}Mut"),
    );
    let (layout_expr, desc_fields, lr) = (
        emit_struct_layout_expr(v2, &specs),
        emit_struct_desc_fields(v2, &specs, false),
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
        v2,
        &specs,
        &init_exprs,
        &bytes_id,
        &dst_id,
        &quote!(<Self as #v2::Schema>::measure(#init_arg)?),
        &lr,
    );

    let init_fields = specs.iter().map(|f| {
        let (fv, fi, ty, fa) = (f.vis.unwrap(), f.ident.unwrap(), f.ty, &f.attrs);
        quote!(#(#fa)* #fv #fi: <#ty as #v2::Schema>::Init<'a>)
    });
    let ref_getters = specs.iter().enumerate().map(|(i, f)| {
        let (fi, ty, doc) = (f.ident.unwrap(), f.ty, format!("Reads `{}`.", f.rust_name));
        quote!(#[doc = #doc] #[inline(always)] pub fn #fi(&self) -> <#ty as #v2::handles::FieldAccess>::ReadOut<'a> { <#ty as #v2::handles::FieldAccess>::read_struct_field(self.__blubber_bytes, self.__blubber_base, #lr.0, #lr.1, #lr.2[#i]) })
    });
    let (di, dr, dm) = (
        format!("Initializer for [`{name_str}`]."),
        format!("View over [`{name_str}`]."),
        format!("Mutable handle for [`{name_str}`]."),
    );
    let ctfe = quote!(#v2::handles::assert_schema_const::<#ident>(););

    let (ref_xf, ref_xi, ref_xm, mut_def, mut_impl, marker_x, trait_x, ctfe_x) = if let Some(acct) =
        account
    {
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
                quote!(#v2::account_discriminator(#ns, #epoch, <Self as #v2::Schema>::WIRE_DESCRIPTOR)),
                quote!(::core::option::Option::None),
            ),
        };
        let mm = specs.iter().enumerate().map(|(i, f)| {
            let (fi, ty, rn) = (f.ident.unwrap(), f.ty, &f.rust_name);
            let (sid, rid) = (format_ident!("set_{rn}", span = fi.span()), format_ident!("read_{rn}", span = fi.span()));
            quote! {
                #[inline(always)] pub fn #fi(&mut self) -> <#ty as #v2::handles::FieldAccess>::RootMutOut<'_> { <#ty as #v2::handles::FieldAccess>::root_field_mut(&mut self.__blubber_buf, #lr.1, #lr.2[#i]) }
                #[inline(always)] pub fn #rid(&self) -> <#ty as #v2::handles::FieldAccess>::ReadOut<'_> { <#ty as #v2::handles::FieldAccess>::read_root_field(&self.__blubber_buf, #lr.1, #lr.2[#i]) }
                #[inline(always)] pub fn #sid(&mut self, __v: <#ty as #v2::handles::FieldAccess>::SetVal<'_>) -> <#ty as #v2::handles::FieldAccess>::SetOut { <#ty as #v2::handles::FieldAccess>::set_root_field(&mut self.__blubber_buf, #lr.1, #lr.2[#i], __v) }
            }
        });
        (
            quote!(__blubber_checked: bool,),
            quote!(__blubber_checked: false,),
            quote!(
                #[inline(always)]
                pub const fn is_path_checked(&self) -> bool {
                    self.__blubber_checked
                }
            ),
            quote!(__blubber_buf: #v2::handles::VarEditBuf<'a>),
            quote! {
                #[inline(always)] pub fn rb(&mut self) -> #mut_id<'_> { #mut_id { __blubber_buf: self.__blubber_buf.rb() } }
                #[inline(always)] pub fn used_len(&self) -> u32 { self.__blubber_buf.used_len() }
                #[inline(always)] pub fn spare_len(&self) -> u32 { self.__blubber_buf.spare_len() }
                #[inline(always)] pub fn edit_gen(&self) -> u16 { self.__blubber_buf.edit_gen() }
                #(#mm)*
            },
            quote! {
                pub const DISCRIMINATOR: [u8; 8] = <Self as #v2::Account>::DISCRIMINATOR;
                pub const NAMESPACE: &'static str = <Self as #v2::Account>::NAMESPACE;
                pub const SEMANTIC_EPOCH: u32 = <Self as #v2::Account>::SEMANTIC_EPOCH;
                pub const FIXED_PREFIX_LEN: usize = <Self as #v2::Account>::FIXED_PREFIX_LEN;
                pub const MIN_ACCOUNT_LEN: u32 = <Self as #v2::Account>::MIN_ACCOUNT_LEN;
                #[cfg(not(target_os = "solana"))] pub const EXPORT: #v2::AccountExport = <Self as #v2::Account>::EXPORT;
                #[inline(always)] pub const fn space(spare: u32) -> #v2::Result<u32> { #v2::handles::check_add_u32(Self::MIN_ACCOUNT_LEN, spare) }
                #[inline(always)] pub fn encoded_len_of(init: &#init_id<'_>) -> #v2::Result<u32> { #v2::handles::check_add_u32(16, <Self as #v2::Schema>::measure(init)?) }
                #[inline(always)] pub fn init(b: &mut [u8], init: #init_id<'_>) -> #v2::Result<u32> { <Self as #v2::Account>::init(b, init) }
                #[inline(always)] pub fn open<'a>(b: &'a [u8]) -> #v2::Result<#ref_id<'a>> { <Self as #v2::Account>::open(b) }
                #[inline(always)] pub fn open_path_checked<'a>(b: &'a [u8]) -> #v2::Result<#ref_id<'a>> { <Self as #v2::Account>::open_path_checked(b) }
                #[inline(always)] pub fn open_verified<'a>(b: &'a [u8]) -> #v2::Result<#ref_id<'a>> { <Self as #v2::Account>::open_verified(b) }
                #[inline(always)] pub fn edit<R>(b: &mut [u8], f: impl ::core::ops::FnOnce(#mut_id<'_>) -> #v2::Result<R>) -> #v2::Result<R> { <Self as #v2::Account>::edit(b, f) }
                #[inline(always)] pub fn edit_verified<R>(b: &mut [u8], f: impl ::core::ops::FnOnce(#mut_id<'_>) -> #v2::Result<R>) -> #v2::Result<R> { <Self as #v2::Account>::edit_verified(b, f) }
            },
            quote! {
                #[allow(unexpected_cfgs)]
                impl #v2::Account for #ident {
                    const DISCRIMINATOR: [u8; 8] = #disc;
                    const NAMESPACE: &'static str = #ns;
                    const SEMANTIC_EPOCH: u32 = #epoch;
                    const FIXED_PREFIX_LEN: usize = #lr.0 as usize;
                    const MIN_ACCOUNT_LEN: u32 = match 16u32.checked_add(<Self as #v2::Schema>::MIN_SIZE) { ::core::option::Option::Some(__v) => __v, ::core::option::Option::None => ::core::panic!("MIN_ACCOUNT_LEN overflow") };
                    #[cfg(not(target_os = "solana"))]
                    const EXPORT: #v2::AccountExport = #v2::AccountExport {
                        name: #name_str, namespace: Self::NAMESPACE, semantic_epoch: Self::SEMANTIC_EPOCH,
                        discriminator_override: #ovr, discriminator: Self::DISCRIMINATOR, fixed_prefix_len: #lr.0,
                        min_account_len: Self::MIN_ACCOUNT_LEN, depth: <Self as #v2::Schema>::DEPTH,
                        docs: &[#(#doc_lines),*], descriptor: <Self as #v2::Schema>::WIRE_DESCRIPTOR,
                    };
                    #[inline(always)] fn open_mut<'a>(b: &'a mut [u8], used: &'a mut u32) -> #v2::Result<Self::Mut<'a>> {
                        ::core::result::Result::Ok(#mut_id { __blubber_buf: #v2::handles::VarEditBuf::open_mut::<Self>(b, used)? })
                    }
                    #[inline(always)] fn open_ref_path_checked<'a>(b: &'a [u8], base: u32) -> #v2::Result<Self::Ref<'a>> {
                        let mut __r = <Self as #v2::Schema>::open_ref(b, base)?;
                        __r.__blubber_checked = true;
                        ::core::result::Result::Ok(__r)
                    }
                }
            },
            quote!(#v2::assert_valid_discriminator(<#ident as #v2::Account>::DISCRIMINATOR); ::core::assert!(<#ident as #v2::Account>::FIXED_PREFIX_LEN == (#lr.0 as usize));),
        )
    } else {
        let mm = emit_nested_mut_accessors(v2, &specs, ident.span(), true, &lr);
        let fa = emit_field_access_impl(v2, ident, None);
        (
            quote!(),
            quote!(),
            quote!(),
            quote!(__blubber_inner: #v2::handles::RecordHandle<'a, #ident>),
            quote! {
                #[inline(always)] pub fn rb(&mut self) -> #mut_id<'_> { #mut_id { __blubber_inner: self.__blubber_inner.rb() } }
                #[inline(always)] pub fn get(&self) -> #v2::Result<#ref_id<'_>> { self.__blubber_inner.get() }
                #[inline(always)] pub fn set(&mut self, init: #init_id<'_>) -> #v2::Result<()> { self.__blubber_inner.set(&init) }
                #(#mm)*
            },
            quote!(),
            quote! {
                impl #v2::handles::MutFromRegion for #ident {
                    #[inline(always)] fn from_var_region<'a>(r: #v2::handles::VarRegion<'a>) -> #v2::Result<Self::Mut<'a>> {
                        ::core::result::Result::Ok(#mut_id { __blubber_inner: #v2::handles::RecordHandle::new(#v2::handles::RecordRegion::new(r, #lr.0, #lr.1)?) })
                    }
                }
                #fa
            },
            quote!(),
        )
    };

    Ok(quote! {
        #(#pass)* #(#docs_attrs)* #[derive(Clone, Copy, Debug)] #vis struct #ident;
        #(#pass)* #[doc = #di] #[allow(missing_docs)] #[derive(Clone, Copy)] #vis struct #init_id<'a> { #(#init_fields,)* }
        #(#pass)* #[doc = #dr] #[derive(Clone, Copy)] #vis struct #ref_id<'a> { __blubber_bytes: &'a [u8], __blubber_base: u32, #ref_xf }
        #(#pass)* #[doc = #dm] #vis struct #mut_id<'a> { #mut_def }
        #(#pass)* #[allow(missing_docs, unexpected_cfgs)] impl #ident { #[doc(hidden)] const __BLUBBER_LAYOUT: (u32, u16, [u32; #n], u32, u32) = #layout_expr; #marker_x }
        #(#pass)* #[allow(missing_docs)] impl<'a> #ref_id<'a> {
            #[inline(always)] pub const fn as_bytes(&self) -> &'a [u8] { self.__blubber_bytes }
            #ref_xm #(#ref_getters)*
        }
        #(#pass)* #[allow(missing_docs)] impl<'a> #mut_id<'a> { #mut_impl }
        #(#pass)* #[forbid(unsafe_code)] #[allow(unexpected_cfgs, unused_assignments, unused_mut, unused_variables, clippy::needless_lifetimes, clippy::unused_unit)]
        const _: () = {
            impl #v2::__private::MacroSealed for #ident {}
            impl #v2::Schema for #ident {
                const KIND: #v2::Kind = if #lr.1 == 0 { #v2::Kind::Fixed } else { #v2::Kind::Variable };
                const FIXED_SIZE: ::core::option::Option<u32> = if #lr.1 == 0 { ::core::option::Option::Some(#lr.0) } else { ::core::option::Option::None };
                const MIN_SIZE: u32 = #lr.4;
                const DEPTH: u8 = Self::WIRE_DESCRIPTOR.depth();
                const WIRE_DESCRIPTOR: &'static #v2::WireDescriptor = &#v2::WireDescriptor::Struct { name: #name_str, fixed_bytes: #lr.0, fields: #desc_fields };
                type Init<'a> = #init_id<'a>;
                type Ref<'a> = #ref_id<'a>;
                type Mut<'a> = #mut_id<'a>;
                #[inline] fn validate(#bytes_id: &[u8]) -> #v2::Result<()> { #val_body }
                #[inline] fn measure(#init_arg: &Self::Init<'_>) -> #v2::Result<u32> { #meas_body }
                #[inline] fn encode(#init_arg: &Self::Init<'_>, #dst_id: &mut [u8]) -> #v2::Result<()> { #enc_body }
                #[inline(always)] fn open_ref<'a>(b: &'a [u8], base: u32) -> #v2::Result<Self::Ref<'a>> {
                    #v2::handles::check_struct_open_len(b, base, #lr.0, #lr.1, #lr.3)?;
                    ::core::result::Result::Ok(#ref_id { __blubber_bytes: b, __blubber_base: base, #ref_xi })
                }
            }
            #trait_x
            const _: () = { #ctfe #ctfe_x };
        };
    })
}

pub(crate) fn expand_fixed_record(item: ItemStruct, v2: &TokenStream) -> syn::Result<TokenStream> {
    let (ident, name_str) = (&item.ident, unraw_name(&item.ident));
    let (pass, _) = split_attrs(&item.attrs);
    let is_gen = !item.generics.params.is_empty();
    for p in &item.generics.params {
        if matches!(p, GenericParam::Lifetime(_)) {
            return Err(err(
                p,
                "`#[blubber::record(fixed)]` cannot have lifetime params",
            ));
        }
    }
    let specs = struct_named_specs(&item.fields, "#[blubber::record(fixed)]", ident)?;
    let desc_fields = emit_struct_desc_fields(v2, &specs, true);
    let fids: Vec<&Ident> = specs.iter().map(|f| f.ident.unwrap()).collect();
    let ftys: Vec<&Type> = specs.iter().map(|f| f.ty).collect();
    let locals = locals_for(specs.len());
    let self_fields: Vec<TokenStream> = fids.iter().map(|fi| quote!(self.#fi)).collect();
    let (dec_loop, enc_loop) = emit_fixed_codec_loops(v2, &ftys, &locals, &self_fields);

    let (mut preds, mut acc_mode, mut step_modes) =
        (Vec::<WherePredicate>::new(), quote!(#v2::Pod), Vec::new());
    for ty in &ftys {
        if is_gen {
            preds.push(syn::parse2(quote!(#ty: #v2::Fixed))?);
            preds.push(syn::parse2(
                quote!(#acc_mode: #v2::Combine<<#ty as #v2::Fixed>::Mode>),
            )?);
        }
        step_modes.push(acc_mode.clone());
        acc_mode = quote!(#v2::CombinedMode<#acc_mode, <#ty as #v2::Fixed>::Mode>);
    }

    let (mut pat, mut chain) = (quote!(()), quote!(|| ()));
    for (i, ((ty, loc), pm)) in ftys.iter().zip(&locals).zip(&step_modes).enumerate() {
        let prev = &ftys[..i];
        let off = quote!(0u32 #(+ <#prev as #v2::Fixed>::SIZE)*);
        let last = i + 1 == ftys.len();
        let (fn_pat, body) = if last {
            (pat.clone(), quote!(Self { #(#fids: #locals,)* }))
        } else {
            (quote!(__a), quote!((__a, #loc)))
        };
        let call = quote!(<#pm as #v2::Combine<<#ty as #v2::Fixed>::Mode>>::combine_with(#chain, || {
            let (__o, __w) = (#off, <#ty as #v2::Fixed>::SIZE);
            <<#ty as #v2::Fixed>::Mode as #v2::ReadMode>::rebase(<#ty as #v2::Fixed>::read_exact(&__b[__o as usize..(__o + __w) as usize]), __o)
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
            sc.predicates.push(syn::parse2(quote!(#ty: #v2::Fixed))?);
        }
    }

    let mut emitted = item.clone();
    emitted.attrs.retain(|a| !a.path().is_ident("blubber"));
    retain_non_blubber_fields(&mut emitted.fields);
    let ctfe = (!is_gen)
        .then(|| quote!(const _: () = { #v2::handles::assert_schema_const::<#ident>(); };));

    Ok(quote! {
        #emitted
        #(#pass)* #[forbid(unsafe_code)] #[allow(unused_assignments, unused_mut, unused_variables, clippy::needless_lifetimes, clippy::type_complexity)]
        const _: () = {
            impl #impl_g #v2::__private::MacroSealed for #ident #ty_g #sw {}
            impl #impl_g #v2::Fixed for #ident #ty_g #fw {
                const SIZE: u32 = #v2::handles::sum_fixed_widths(&[#(<#ftys as #v2::Fixed>::SIZE),*]);
                type Mode = #acc_mode;
                const WIRE_DESCRIPTOR: &'static #v2::WireDescriptor = &#v2::WireDescriptor::Struct { name: #name_str, fixed_bytes: <Self as #v2::Fixed>::SIZE, fields: #desc_fields };
                #[inline(always)] fn read_exact(__b: &[u8]) -> #v2::FixedOut<Self> { let _ = <Self as #v2::Fixed>::SIZE; #chain }
                #[inline(always)] fn decode(__b: &[u8]) -> #v2::Result<Self> {
                    #v2::handles::check_exact_len(__b, <Self as #v2::Fixed>::SIZE as usize)?;
                    let mut __o: u32 = 0; #dec_loop
                    ::core::result::Result::Ok(Self { #(#fids: #locals,)* })
                }
                #[inline(always)] fn encode_into(self, __d: &mut [u8]) { let _ = <Self as #v2::Fixed>::SIZE; let mut __o: u32 = 0; #enc_loop }
            }
            #ctfe
        };
    })
}
