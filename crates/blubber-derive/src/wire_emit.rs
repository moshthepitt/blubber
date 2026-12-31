//! Shared Blubber binary format struct layout, codec, `FieldAccess`, and compile-time emitters.

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{FieldsNamed, Ident, Type};

use super::{check_unique_wire_names, err, parse_field_attrs, parse_wire_name, unraw_name};

pub(crate) struct FieldSpec<'a> {
    pub vis: Option<&'a syn::Visibility>,
    pub ident: Option<&'a Ident>,
    pub attrs: Vec<&'a syn::Attribute>,
    pub rust_name: String,
    pub wire_name: String,
    pub force_var: bool,
    pub var_min_size: Option<u32>,
    pub ty: &'a Type,
}

pub(crate) fn locals_for(n: usize) -> Vec<Ident> {
    (0..n)
        .map(|i| format_ident!("__blubber_f{i}", span = Span::mixed_site()))
        .collect()
}

pub(crate) fn parse_named_specs<'a>(
    named: &'a FieldsNamed,
    kind: &str,
    allow_var_hints: bool,
) -> syn::Result<Vec<FieldSpec<'a>>> {
    let (mut out, mut names) = (Vec::with_capacity(named.named.len()), Vec::new());
    for f in &named.named {
        let fid = f
            .ident
            .as_ref()
            .ok_or_else(|| err(f, "expected named field"))?;
        let rn = unraw_name(fid);
        let (wn, force_var, var_min_size) = if allow_var_hints {
            parse_field_attrs(&f.attrs, &rn)?
        } else {
            (parse_wire_name(&f.attrs, &rn)?, false, None)
        };
        names.push((wn.clone(), fid.span()));
        out.push(FieldSpec {
            vis: Some(&f.vis),
            ident: Some(fid),
            attrs: f
                .attrs
                .iter()
                .filter(|a| !a.path().is_ident("blubber"))
                .collect(),
            rust_name: rn,
            wire_name: wn,
            force_var,
            var_min_size,
            ty: &f.ty,
        });
    }
    check_unique_wire_names(&names, kind)?;
    Ok(out)
}

pub(crate) fn emit_struct_desc_fields(
    blubber: &TokenStream,
    fields: &[FieldSpec<'_>],
    fixed: bool,
) -> TokenStream {
    let es = fields.iter().map(|f| {
        let (rn, wn, ty) = (&f.rust_name, &f.wire_name, f.ty);
        let d = if fixed {
            quote!(<#ty as #blubber::Fixed>::WIRE_DESCRIPTOR)
        } else {
            quote!(<#ty as #blubber::Schema>::WIRE_DESCRIPTOR)
        };
        quote!(#blubber::identity::StructFieldDesc::with_wire_name(#rn, #wn, #d))
    });
    quote!(&[#(#es),*])
}

pub(crate) fn emit_struct_layout_expr(
    blubber: &TokenStream,
    fields: &[FieldSpec<'_>],
) -> TokenStream {
    let (n, tys): (usize, Vec<&Type>) = (fields.len(), fields.iter().map(|f| f.ty).collect());
    quote!(#blubber::handles::compute_struct_layout::<#n>([#(<#tys as #blubber::Schema>::FIXED_SIZE),*], [#(<#tys as #blubber::Schema>::MIN_SIZE),*]))
}

pub(crate) fn emit_struct_header_check(
    blubber: &TokenStream,
    bytes_id: &Ident,
    lr: &TokenStream,
) -> TokenStream {
    quote!(
        let (__fl, __vc, __ps) = ((#lr).0, (#lr).1, (#lr).3);
        let __tot = #blubber::handles::checked_u32(#bytes_id.len())?;
        if __vc == 0 { #blubber::handles::check_exact_len(#bytes_id, __fl as usize)?; }
        else if __tot < __ps { return ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::Truncated, __tot)); }
    )
}

pub(crate) fn emit_struct_codecs(
    blubber: &TokenStream,
    fields: &[FieldSpec<'_>],
    exprs: &[TokenStream],
    bytes_id: &Ident,
    dst: &Ident,
    exp: &TokenStream,
    lr: &TokenStream,
) -> (TokenStream, TokenStream, TokenStream) {
    let fixed_val = fields.iter().enumerate().map(|(i, f)| {
        let ty = f.ty;
        quote!(if let ::core::option::Option::Some(__w) = <#ty as #blubber::Schema>::FIXED_SIZE {
            let __o = (#lr).2[#i];
            <#ty as #blubber::Schema>::validate(&#bytes_id[__o as usize..(__o + __w) as usize]).map_err(|__e| __e.rebase(__o))?;
        })
    });
    let var_val = fields.iter().enumerate().map(|(i, f)| {
        let ty = f.ty;
        quote!(if <#ty as #blubber::Schema>::FIXED_SIZE.is_none() {
            let (__sl, __s) = #blubber::handles::next_struct_var_slice(#bytes_id, __fl, __ps, __pl, __vc, (#lr).2[#i], &mut __prev)?;
            <#ty as #blubber::Schema>::validate(__sl).map_err(|__e| __e.rebase(__s))?;
        })
    });
    let hdr = emit_struct_header_check(blubber, bytes_id, lr);
    let val = quote!({
        #hdr
        #(#fixed_val)*
        if __vc > 0 { let (__pl, mut __prev) = (__tot - __ps, 0u32); #(#var_val)* }
        ::core::result::Result::Ok(())
    });
    let meas_steps = fields.iter().zip(exprs).map(|(f, e)| {
        let ty = f.ty;
        quote!(if <#ty as #blubber::Schema>::FIXED_SIZE.is_none() { __tot = #blubber::handles::check_add_u32(__tot, <#ty as #blubber::Schema>::measure(#e)?)?; })
    });
    let meas =
        quote!({ let mut __tot: u32 = (#lr).3; #(#meas_steps)* ::core::result::Result::Ok(__tot) });
    let enc_steps = fields.iter().zip(exprs).enumerate().map(|(i, (f, e))| {
        let ty = f.ty;
        quote!(if let ::core::option::Option::Some(__w) = <#ty as #blubber::Schema>::FIXED_SIZE {
            let __o = (#lr).2[#i] as usize;
            <#ty as #blubber::Schema>::encode(#e, &mut #dst[__o..__o + __w as usize])?;
        } else {
            let (__ord, __len) = ((#lr).2[#i], <#ty as #blubber::Schema>::measure(#e)?);
            let __s = (__ps + __cur) as usize;
            <#ty as #blubber::Schema>::encode(#e, &mut #dst[__s..__s + __len as usize])?;
            __cur += __len;
            if __ord + 1 < __vc as u32 { let __d = (__fl + __ord * 4) as usize; #dst[__d..__d + 4].copy_from_slice(&__cur.to_le_bytes()); }
        })
    });
    let enc = quote!({
        let __exp: u32 = #exp;
        #blubber::handles::check_exact_len(#dst, __exp as usize)?;
        let (__fl, __vc, __ps, mut __cur) = ((#lr).0, (#lr).1, (#lr).3, 0u32);
        #(#enc_steps)*
        ::core::result::Result::Ok(())
    });
    (val, meas, enc)
}

pub(crate) fn emit_nested_mut_accessors(
    blubber: &TokenStream,
    fields: &[FieldSpec<'_>],
    fb_span: Span,
    via_handle: bool,
    lr: &TokenStream,
) -> Vec<TokenStream> {
    let (into_reg, setup, rref) = if via_handle {
        (
            quote!(self.__blubber_inner.into_region()),
            quote!(let mut __reg = self.__blubber_inner.rb().into_region();),
            quote!(&mut __reg),
        )
    } else {
        (
            quote!(self.__blubber_inner),
            quote!(),
            quote!(&mut self.__blubber_inner),
        )
    };
    fields.iter().enumerate().map(|(i, f)| {
        let ty = f.ty;
        let (gf, sf) = match f.ident {
            Some(fid) => (fid.clone(), format_ident!("set_{}", &f.rust_name, span = fid.span())),
            None => (format_ident!("f{i}", span = fb_span), format_ident!("set_f{i}", span = fb_span)),
        };
        quote! {
            #[inline(always)] pub fn #gf(self) -> <#ty as #blubber::handles::FieldAccess>::NestedMutOut<'a> { <#ty as #blubber::handles::FieldAccess>::nested_field_mut(#into_reg, #lr.2[#i]) }
            #[inline(always)] pub fn #sf(&mut self, __v: <#ty as #blubber::handles::FieldAccess>::SetVal<'_>) -> <#ty as #blubber::handles::FieldAccess>::SetOut { #setup <#ty as #blubber::handles::FieldAccess>::set_record_field(#rref, #lr.2[#i], __v) }
        }
    }).collect()
}

pub(crate) fn emit_fixed_codec_loops(
    blubber: &TokenStream,
    tys: &[&Type],
    locals: &[Ident],
    vals: &[TokenStream],
) -> (TokenStream, TokenStream) {
    let dec = quote!(#(
        let __fw = <#tys as #blubber::Fixed>::SIZE;
        let #locals = <#tys as #blubber::Fixed>::decode(&__b[__o as usize..(__o + __fw) as usize]).map_err(|__e| __e.rebase(__o))?;
        __o += __fw;
    )*);
    let enc = quote!(#(
        let __fw = <#tys as #blubber::Fixed>::SIZE;
        <#tys as #blubber::Fixed>::encode_into(#vals, &mut __d[__o as usize..(__o + __fw) as usize]);
        __o += __fw;
    )*);
    (dec, enc)
}

pub(crate) fn emit_field_access_impl(
    blubber: &TokenStream,
    ident: &Ident,
    mut_id: Option<&Ident>,
) -> TokenStream {
    let (rty, rbody) = match mut_id {
        Some(m) => (
            quote!(Self::Mut<'a>),
            quote!(#m::from_region(buf.var_region(slot as u16, vc))),
        ),
        None => (
            quote!(#blubber::Result<Self::Mut<'a>>),
            quote!(#blubber::handles::root_record_mut::<Self>(buf, vc, slot)),
        ),
    };
    quote! {
        impl #blubber::handles::FieldAccess for #ident {
            type PrefixField = #blubber::Var;
            type ReadOut<'a> = #blubber::Result<Self::Ref<'a>>;
            type RootMutOut<'a> = #rty;
            type NestedMutOut<'a> = #blubber::Result<Self::Mut<'a>>;
            type SetVal<'v> = Self::Init<'v>;
            type SetOut = #blubber::Result<()>;
            #[inline(always)] fn read_prefix_field(_b: &[u8], _off: u32) -> #blubber::Result<#blubber::Var> {
                if <Self as #blubber::Schema>::FIXED_SIZE.is_some() {
                    return ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::InvalidSchema, #blubber::Error::NO_OFFSET));
                }
                ::core::result::Result::Ok(#blubber::Var)
            }
            #[inline(always)] fn write_prefix_field(_v: &#blubber::Var, _d: &mut [u8], _off: u32) -> #blubber::Result<()> {
                if <Self as #blubber::Schema>::FIXED_SIZE.is_some() {
                    return ::core::result::Result::Err(#blubber::Error::new(#blubber::ErrorKind::InvalidSchema, #blubber::Error::NO_OFFSET));
                }
                ::core::result::Result::Ok(())
            }
            #[inline(always)] fn read_struct_field<'a>(b: &'a [u8], base: u32, fl: u32, vc: u16, slot: u32) -> #blubber::Result<Self::Ref<'a>> { #blubber::handles::read_record_field::<Self>(b, base, fl, vc, slot) }
            #[inline(always)] fn read_root_field<'a>(buf: &'a #blubber::handles::AccountEdit<'_>, vc: u16, slot: u32) -> #blubber::Result<Self::Ref<'a>> { #blubber::handles::read_root_record_field::<Self>(buf, vc, slot) }
            #[inline(always)] fn root_field_mut<'a>(buf: &'a mut #blubber::handles::AccountEdit<'_>, vc: u16, slot: u32) -> #rty { #rbody }
            #[inline(always)] fn set_root_field(buf: &mut #blubber::handles::AccountEdit<'_>, vc: u16, slot: u32, val: Self::Init<'_>) -> #blubber::Result<()> { #blubber::handles::set_root_record_field::<Self>(buf, vc, slot, val) }
            #[inline(always)] fn nested_field_mut<'a>(rec: #blubber::handles::RecordRegion<'a>, slot: u32) -> #blubber::Result<Self::Mut<'a>> { #blubber::handles::nested_record_mut::<Self>(rec, slot) }
            #[inline(always)] fn set_record_field(rec: &mut #blubber::handles::RecordRegion<'_>, slot: u32, val: Self::Init<'_>) -> #blubber::Result<()> { #blubber::handles::set_nested_record_field::<Self>(rec, slot, val) }
        }
    }
}
