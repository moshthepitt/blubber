//! Stateless Verus proof-substrate code generation for `#[blubber::account(..., verus)]`,
//! `#[blubber::record(fixed, verus)]`, and `#[blubber::newtype(..., verus)]`.
//!
//! Emits the account/record/newtype structs and their stateless `&[u8]` / `&mut [u8]` + `u32`
//! cursor methods ONCE unconditionally inside `::vstd::prelude::verus! { ... }`, while gating
//! only the `blubber` GAT / `solana-address` / TS-export traits under `#[cfg(not(verus_only))]`.
//! Zero mirror structs, zero `use` pollution, zero `cfg(verus_only)` inside `crates/blubber/`.

use proc_macro2::{Punct, Spacing, Span, TokenStream, TokenTree};
use quote::{format_ident, quote};
use syn::{GenericArgument, Ident, ItemStruct, PathArguments, Type};

use super::wire_emit::{locals_for, FieldSpec};
use super::{err, retain_non_blubber_fields, split_attrs, split_impl_attrs, NewtypeAttrs};

fn reject_field_cfgs(specs: &[FieldSpec<'_>]) -> syn::Result<()> {
    for spec in specs {
        for attr in &spec.attrs {
            if attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr") {
                return Err(err(
                    attr,
                    "`#[cfg]` / `#[cfg_attr]` on fields is not supported on `verus` schemas",
                ));
            }
        }
    }
    Ok(())
}

/// Builds a multi-character Verus operator with `Spacing::Joint` on every leading punct
/// (standard Rust `quote!` splits `==>`, `&&&`, and `=~=` with `Spacing::Alone`, which
/// `verus_syn` rejects).
fn joint_op(chars: &[char]) -> TokenStream {
    let last = chars.len() - 1;
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let sp = if i == last {
                Spacing::Alone
            } else {
                Spacing::Joint
            };
            TokenTree::Punct(Punct::new(c, sp))
        })
        .collect()
}

/// Resolves the `blubber-core` crate path for Verus-verified and non-Verus consumers.
pub(crate) fn core_path(blubber: &TokenStream) -> TokenStream {
    match proc_macro_crate::crate_name("blubber-core") {
        Ok(proc_macro_crate::FoundCrate::Itself) => quote!(::blubber_core),
        Ok(proc_macro_crate::FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, Span::call_site());
            quote!(::#ident)
        }
        Err(_) => quote!(#blubber::__private::blubber_core),
    }
}

/// Resolves the `vstd` crate path.
pub(crate) fn vstd_path() -> TokenStream {
    match proc_macro_crate::crate_name("vstd") {
        Ok(proc_macro_crate::FoundCrate::Itself) => quote!(::vstd),
        Ok(proc_macro_crate::FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, Span::call_site());
            quote!(::#ident)
        }
        Err(_) => quote!(::vstd),
    }
}

enum VarKind<'a> {
    Str,
    StridedList(&'a Type),
    VarList(&'a Type),
    StridedMap(&'a Type, &'a Type),
    StridedSet(&'a Type),
    Opaque { min_size: u32 },
}

enum FieldClass<'a> {
    Fixed(&'a Type),
    Var(VarKind<'a>),
}

fn peel_group(mut ty: &Type) -> &Type {
    while let Type::Group(g) = ty {
        ty = &g.elem;
    }
    ty
}

fn type_path_last_seg(ty: &Type) -> Option<&syn::PathSegment> {
    let Type::Path(tp) = peel_group(ty) else {
        return None;
    };
    if tp.qself.is_some() {
        return None;
    }
    tp.path.segments.last()
}

fn extract_type_args(args: &PathArguments) -> Vec<&Type> {
    let PathArguments::AngleBracketed(ab) = args else {
        return Vec::new();
    };
    ab.args
        .iter()
        .filter_map(|a| match a {
            GenericArgument::Type(t) => Some(t),
            _ => None,
        })
        .collect()
}

fn is_syntactic_var(ty: &Type) -> bool {
    let Some(seg) = type_path_last_seg(ty) else {
        return false;
    };
    matches!(
        seg.ident.to_string().as_str(),
        "Str" | "List" | "Map" | "Set" | "Option"
    )
}

fn classify_field<'a>(spec: &FieldSpec<'a>) -> FieldClass<'a> {
    if spec.force_var {
        let inferred =
            type_path_last_seg(spec.ty).map_or(0, |seg| match seg.ident.to_string().as_str() {
                "List" | "Map" | "Set" => 4,
                "Option" => 1,
                _ => 0,
            });
        return FieldClass::Var(VarKind::Opaque {
            min_size: spec.var_min_size.unwrap_or(inferred),
        });
    }
    let Some(seg) = type_path_last_seg(spec.ty) else {
        return FieldClass::Fixed(spec.ty);
    };
    let name = seg.ident.to_string();
    let args = extract_type_args(&seg.arguments);
    match (name.as_str(), args.as_slice()) {
        ("Str", []) => FieldClass::Var(VarKind::Str),
        ("Option", [_]) => FieldClass::Var(VarKind::Opaque { min_size: 1 }),
        ("List", [elem]) => {
            if is_syntactic_var(elem) {
                FieldClass::Var(VarKind::VarList(elem))
            } else {
                FieldClass::Var(VarKind::StridedList(elem))
            }
        }
        ("Map", [k, v]) => {
            if !is_syntactic_var(k) && !is_syntactic_var(v) {
                FieldClass::Var(VarKind::StridedMap(k, v))
            } else {
                FieldClass::Var(VarKind::Opaque { min_size: 4 })
            }
        }
        ("Set", [k]) => {
            if !is_syntactic_var(k) {
                FieldClass::Var(VarKind::StridedSet(k))
            } else {
                FieldClass::Var(VarKind::Opaque { min_size: 4 })
            }
        }
        _ => FieldClass::Fixed(spec.ty),
    }
}

fn var_min_size(kind: &VarKind<'_>) -> u32 {
    match kind {
        VarKind::Str => 0,
        VarKind::StridedList(_)
        | VarKind::VarList(_)
        | VarKind::StridedMap(_, _)
        | VarKind::StridedSet(_) => 4,
        VarKind::Opaque { min_size } => *min_size,
    }
}

/// Generates `#[blubber::newtype(..., verus)]`.
///
/// Emits the tuple struct and its `WireFixed` (+ `WireKey` if `!no_key`) impls inside
/// `::vstd::prelude::verus!`, and wraps the `blubber::{Fixed, Key, FixedKey}` impls in
/// `#[cfg(not(verus_only))]`.
pub(crate) fn expand_newtype_verus(
    attrs: &NewtypeAttrs,
    item: &ItemStruct,
    blubber: &TokenStream,
    normal_const_block: TokenStream,
) -> syn::Result<TokenStream> {
    let core = core_path(blubber);
    let vstd = vstd_path();
    let ident = &item.ident;
    let syn::Fields::Unnamed(u) = &item.fields else {
        return Err(err(ident, "`#[blubber::newtype]` requires a tuple struct"));
    };
    let inner_ty = &u.unnamed[0].ty;
    let repr_ty = attrs.repr.as_ref().unwrap_or(inner_ty);
    let impl_pass = split_impl_attrs(&item.attrs);

    let mut emitted = item.clone();
    emitted.attrs.retain(|a| !a.path().is_ident("blubber"));
    retain_non_blubber_fields(&mut emitted.fields);

    let wire_key_impl = (!attrs.no_key).then(|| {
        quote! {
            impl #core::codec::WireKey for #ident {
                open spec fn spec_encode_key(self) -> #vstd::seq::Seq<u8> {
                    <#repr_ty as #core::codec::WireKey>::spec_encode_key(self.0)
                }

                #[inline(always)]
                fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: #core::Result<()>) {
                    <#repr_ty as #core::codec::WireKey>::encode_key_at(self.0, bytes, off)
                }

                #[inline(always)]
                fn decode_key_at(bytes: &[u8], off: u32) -> (result: #core::Result<Self>) {
                    match <#repr_ty as #core::codec::WireKey>::decode_key_at(bytes, off) {
                        ::core::result::Result::Ok(v) => ::core::result::Result::Ok(Self(v)),
                        ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                    }
                }
            }
        }
    });

    let vmod = format_ident!("__blubber_verus_impl_{}", super::unraw_name(ident));

    Ok(quote! {
        #vstd::prelude::verus! {
            #[allow(unexpected_cfgs)]
            #[cfg_attr(verus_only, verifier::allow(autoderive_clone_without_spec))]
            #emitted
        }

        #[doc(hidden)]
        #[allow(non_snake_case, unused_imports)]
        mod #vmod {
            use super::*;
            use #vstd::prelude::*;
            #vstd::prelude::verus! {
                #(#impl_pass)*
                #[allow(missing_docs, clippy::question_mark, clippy::needless_lifetimes)]
                impl #core::codec::WireFixed for #ident {
                    open spec fn spec_size() -> nat {
                        <#repr_ty as #core::codec::WireFixed>::spec_size()
                    }

                    open spec fn spec_valid_bytes(bytes: #vstd::seq::Seq<u8>) -> bool {
                        <#repr_ty as #core::codec::WireFixed>::spec_valid_bytes(bytes)
                    }

                    open spec fn spec_decode(bytes: #vstd::seq::Seq<u8>) -> Self {
                        Self(<#repr_ty as #core::codec::WireFixed>::spec_decode(bytes))
                    }

                    open spec fn spec_encode(self) -> #vstd::seq::Seq<u8> {
                        <#repr_ty as #core::codec::WireFixed>::spec_encode(self.0)
                    }

                    #[inline(always)]
                    fn wire_size() -> (size: u32) {
                        <#repr_ty as #core::codec::WireFixed>::wire_size()
                    }

                    #[inline(always)]
                    fn decode_at(bytes: &[u8], off: u32) -> (result: #core::Result<Self>) {
                        match <#repr_ty as #core::codec::WireFixed>::decode_at(bytes, off) {
                            ::core::result::Result::Ok(v) => ::core::result::Result::Ok(Self(v)),
                            ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                        }
                    }

                    #[inline(always)]
                    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: #core::Result<()>) {
                        <#repr_ty as #core::codec::WireFixed>::encode_at(self.0, bytes, off)
                    }
                }

                #wire_key_impl
            }
        }

        #[allow(unexpected_cfgs)]
        #[cfg(not(verus_only))]
        #normal_const_block
    })
}

/// Generates `#[blubber::record(fixed, verus)]`.
///
/// Emits the struct and its Verus-verified `WireFixed` implementation (zero-write preflight,
/// explicit `match`, `no_unwind`) inside `::vstd::prelude::verus!`, and wraps the `blubber::Fixed`
/// impl in `#[cfg(not(verus_only))]`.
pub(crate) fn expand_fixed_record_verus(
    item: &ItemStruct,
    specs: &[FieldSpec<'_>],
    blubber: &TokenStream,
    normal_const_block: TokenStream,
) -> syn::Result<TokenStream> {
    if !item.generics.params.is_empty() {
        return Err(err(
            &item.generics,
            "`#[blubber::record(fixed, verus)]` cannot be generic",
        ));
    }
    if specs.is_empty() {
        return Err(err(
            &item.ident,
            "`#[blubber::record(fixed, verus)]` requires at least one field",
        ));
    }
    reject_field_cfgs(specs)?;
    let core = core_path(blubber);
    let vstd = vstd_path();
    let ext_eq = joint_op(&['=', '~', '=']);
    let ident = &item.ident;
    let impl_pass = split_impl_attrs(&item.attrs);

    let mut emitted = item.clone();
    emitted.attrs.retain(|a| !a.path().is_ident("blubber"));
    retain_non_blubber_fields(&mut emitted.fields);

    let fids: Vec<&Ident> = specs.iter().map(|f| f.ident.unwrap()).collect();
    let ftys: Vec<&Type> = specs.iter().map(|f| f.ty).collect();
    let locals = locals_for(specs.len());

    let mut off_specs: Vec<TokenStream> = Vec::with_capacity(specs.len() + 1);
    off_specs.push(quote!((0 as #vstd::prelude::nat)));
    for ty in &ftys {
        let prev = off_specs.last().unwrap().clone();
        off_specs.push(quote!((#prev + <#ty as #core::codec::WireFixed>::spec_size())));
    }
    let total_spec = off_specs.last().unwrap().clone();
    let field_offs = &off_specs[..specs.len()];

    let valid_clauses = ftys.iter().zip(field_offs.iter()).map(|(ty, off)| {
        quote! {
            <#ty as #core::codec::WireFixed>::spec_valid_bytes(
                bytes.subrange((#off) as #vstd::prelude::int, (#off + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
            )
        }
    });

    let decode_fields = fids
        .iter()
        .zip(ftys.iter())
        .zip(field_offs.iter())
        .map(|((fid, ty), off)| {
            quote! {
                #fid: <#ty as #core::codec::WireFixed>::spec_decode(
                    bytes.subrange((#off) as #vstd::prelude::int, (#off + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                )
            }
        });

    let encode_expr = {
        let first_fid = fids[0];
        let first_ty = ftys[0];
        let rest_fids = &fids[1..];
        let rest_tys = &ftys[1..];
        quote! {
            <#first_ty as #core::codec::WireFixed>::spec_encode(self.#first_fid)
            #( + <#rest_tys as #core::codec::WireFixed>::spec_encode(self.#rest_fids) )*
        }
    };

    let wire_size_expr = {
        let first_ty = ftys[0];
        let rest_tys = &ftys[1..];
        quote! {
            <#first_ty as #core::codec::WireFixed>::wire_size()
            #( + <#rest_tys as #core::codec::WireFixed>::wire_size() )*
        }
    };

    let decode_steps = ftys
        .iter()
        .zip(locals.iter())
        .zip(field_offs.iter())
        .enumerate()
        .map(|(idx, ((ty, loc), off))| {
            let is_last = idx + 1 == ftys.len();
            let advance = (!is_last).then(|| {
                quote! { __cur += <#ty as #core::codec::WireFixed>::wire_size(); }
            });
            quote! {
                let #loc = match <#ty as #core::codec::WireFixed>::decode_at(bytes, __cur) {
                    ::core::result::Result::Ok(v) => v,
                    ::core::result::Result::Err(e) => {
                        proof {
                            let __sub = bytes@.subrange(off as #vstd::prelude::int, __end as #vstd::prelude::int);
                            assert(__sub.subrange((#off) as #vstd::prelude::int, (#off + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                                #ext_eq bytes@.subrange(__cur as #vstd::prelude::int, __cur as #vstd::prelude::int + <#ty as #core::codec::WireFixed>::spec_size() as #vstd::prelude::int));
                        }
                        return ::core::result::Result::Err(e);
                    },
                };
                proof {
                    let __sub = bytes@.subrange(off as #vstd::prelude::int, __end as #vstd::prelude::int);
                    assert(__sub.subrange((#off) as #vstd::prelude::int, (#off + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                        #ext_eq bytes@.subrange(__cur as #vstd::prelude::int, __cur as #vstd::prelude::int + <#ty as #core::codec::WireFixed>::spec_size() as #vstd::prelude::int));
                }
                #advance
            }
        });

    let encode_steps = fids
        .iter()
        .zip(ftys.iter())
        .enumerate()
        .map(|(idx, (fid, ty))| {
            let is_last = idx + 1 == ftys.len();
            let advance = (!is_last).then(|| {
                quote! { __cur += <#ty as #core::codec::WireFixed>::wire_size(); }
            });
            let acc_update = if idx == 0 {
                quote! { __acc = <#ty as #core::codec::WireFixed>::spec_encode(self.#fid); }
            } else {
                quote! { __acc = __acc + <#ty as #core::codec::WireFixed>::spec_encode(self.#fid); }
            };
            quote! {
                let ghost __prev = bytes@;
                match <#ty as #core::codec::WireFixed>::encode_at(self.#fid, bytes, __cur) {
                    ::core::result::Result::Ok(()) => {},
                    ::core::result::Result::Err(e) => return ::core::result::Result::Err(e),
                }
                proof {
                    assert(bytes@.subrange(off as #vstd::prelude::int, __cur as #vstd::prelude::int)
                        #ext_eq __prev.subrange(off as #vstd::prelude::int, __cur as #vstd::prelude::int));
                    assert(bytes@.subrange(0, off as #vstd::prelude::int)
                        #ext_eq __prev.subrange(0, off as #vstd::prelude::int));
                    assert(bytes@.subrange(__end as #vstd::prelude::int, bytes@.len() as #vstd::prelude::int)
                        #ext_eq __prev.subrange(__end as #vstd::prelude::int, __prev.len() as #vstd::prelude::int));
                    #acc_update
                    assert(bytes@.subrange(off as #vstd::prelude::int, __cur as #vstd::prelude::int + <#ty as #core::codec::WireFixed>::spec_size() as #vstd::prelude::int)
                        #ext_eq __acc);
                }
                #advance
            }
        });

    let final_enc_asserts = fids
        .iter()
        .zip(ftys.iter())
        .zip(field_offs.iter())
        .map(|((fid, ty), off)| {
            quote! {
                assert(__enc.subrange((#off) as #vstd::prelude::int, (#off + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                    #ext_eq <#ty as #core::codec::WireFixed>::spec_encode(self.#fid));
            }
        });

    let vmod = format_ident!("__blubber_verus_impl_{}", super::unraw_name(ident));

    Ok(quote! {
        #vstd::prelude::verus! {
            #[allow(unexpected_cfgs)]
            #[cfg_attr(verus_only, verifier::allow(autoderive_clone_without_spec))]
            #emitted
        }

        #[doc(hidden)]
        #[allow(non_snake_case, unused_imports)]
        mod #vmod {
            use super::*;
            use #vstd::prelude::*;
            #vstd::prelude::verus! {
                #(#impl_pass)*
                #[allow(missing_docs, clippy::question_mark, clippy::needless_lifetimes, unused_assignments, unused_mut)]
                impl #core::codec::WireFixed for #ident {
                open spec fn spec_size() -> #vstd::prelude::nat {
                    #total_spec
                }

                open spec fn spec_valid_bytes(bytes: #vstd::seq::Seq<u8>) -> bool {
                    bytes.len() == Self::spec_size()
                    #( && #valid_clauses )*
                }

                open spec fn spec_decode(bytes: #vstd::seq::Seq<u8>) -> Self {
                    Self {
                        #(#decode_fields,)*
                    }
                }

                open spec fn spec_encode(self) -> #vstd::seq::Seq<u8> {
                    #encode_expr
                }

                #[inline(always)]
                fn wire_size() -> (size: u32) {
                    #wire_size_expr
                }

                #[inline(always)]
                fn decode_at(bytes: &[u8], off: u32) -> (result: #core::Result<Self>) {
                    let __total = Self::wire_size();
                    let __end = match off.checked_add(__total) {
                        ::core::option::Option::Some(v) => v,
                        ::core::option::Option::None => return ::core::result::Result::Err(#core::Error::new(#core::ErrorKind::ArithmeticOverflow, off)),
                    };
                    if (__end as usize) > bytes.len() {
                        return ::core::result::Result::Err(#core::Error::new(#core::ErrorKind::Truncated, off));
                    }
                    let mut __cur: u32 = off;
                    #(#decode_steps)*
                    ::core::result::Result::Ok(Self { #(#fids: #locals,)* })
                }

                #[inline(always)]
                fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: #core::Result<()>) {
                    let __total = Self::wire_size();
                    let __end = match off.checked_add(__total) {
                        ::core::option::Option::Some(v) => v,
                        ::core::option::Option::None => return ::core::result::Result::Err(#core::Error::new(#core::ErrorKind::ArithmeticOverflow, off)),
                    };
                    if (__end as usize) > bytes.len() {
                        return ::core::result::Result::Err(#core::Error::new(#core::ErrorKind::Truncated, off));
                    }
                    let ghost __before = bytes@;
                    let ghost mut __acc: #vstd::seq::Seq<u8> = #vstd::seq::Seq::empty();
                    let mut __cur: u32 = off;
                    #(#encode_steps)*
                    proof {
                        let __enc = Self::spec_encode(self);
                        assert(__acc #ext_eq __enc);
                        assert(__enc.len() == Self::spec_size());
                        #(#final_enc_asserts)*
                        assert(bytes@.subrange(off as #vstd::prelude::int, __end as #vstd::prelude::int) #ext_eq __enc);
                        assert forall|__p: #vstd::prelude::int| 0 <= __p < __before.len() && !(off as #vstd::prelude::int <= __p < __end as #vstd::prelude::int)
                            implies #[trigger] bytes@[__p] == __before[__p] by {
                            if __p < off as #vstd::prelude::int {
                                assert(bytes@.subrange(0, off as #vstd::prelude::int)[__p] == __before.subrange(0, off as #vstd::prelude::int)[__p]);
                            } else {
                                assert(bytes@.subrange(__end as #vstd::prelude::int, bytes@.len() as #vstd::prelude::int)[__p - __end as #vstd::prelude::int]
                                    == __before.subrange(__end as #vstd::prelude::int, __before.len() as #vstd::prelude::int)[__p - __end as #vstd::prelude::int]);
                            }
                        }
                        assert(Self::spec_valid_bytes(__enc));
                        assert(Self::spec_decode(__enc) == self);
                    }
                    ::core::result::Result::Ok(())
                }
            }
            }
        }

        #[allow(unexpected_cfgs)]
        #[cfg(not(verus_only))]
        #normal_const_block
    })
}

struct FixedFieldInfo<'a> {
    spec: &'a FieldSpec<'a>,
    ty: &'a Type,
    off_spec: TokenStream,
    off_exec: TokenStream,
    spec_off_fn: Ident,
    spec_valid_fn: Ident,
    spec_get_fn: Ident,
    exec_off_fn: Ident,
    exec_get_fn: Ident,
    exec_set_fn: Ident,
}

struct VarFieldInfo<'a> {
    spec: &'a FieldSpec<'a>,
    kind: VarKind<'a>,
    ord: u16,
}

/// Generates `#[blubber::account(..., verus)]`.
///
/// Emits `pub struct #ident;`, `pub struct #prefix_id { ... }`, and all stateless `&[u8]` /
/// `&mut [u8]` specs & methods ONCE inside `::vstd::prelude::verus!`, while wrapping the
/// `blubber` GAT types/impls (`FooInit`, `FooRef`, `FooMut`, `impl Schema`, `impl Account`,
/// `EXPORT`) and compile-time fixed/var consistency assertions under `#[cfg(not(verus_only))]`.
pub(crate) fn expand_account_verus(
    item: &ItemStruct,
    specs: &[FieldSpec<'_>],
    blubber: &TokenStream,
    normal_tokens: TokenStream,
) -> syn::Result<TokenStream> {
    reject_field_cfgs(specs)?;
    let core = core_path(blubber);
    let vstd = vstd_path();
    let ext_eq = joint_op(&['=', '~', '=']);
    let implies = joint_op(&['=', '=', '>']);
    let big_and = joint_op(&['&', '&', '&']);
    let (vis, ident) = (&item.vis, &item.ident);
    let prefix_id = format_ident!("{ident}Prefix");
    let (pass, docs_attrs) = split_attrs(&item.attrs);
    let impl_pass = split_impl_attrs(&item.attrs);

    let mut fixed_fields: Vec<FixedFieldInfo<'_>> = Vec::new();
    let mut var_fields: Vec<VarFieldInfo<'_>> = Vec::new();
    let mut cur_off_spec = quote!((0 as #vstd::prelude::nat));
    let mut cur_off_exec = quote!(0u32);
    let mut var_min_sum: u32 = 0;

    for spec in specs {
        let fid = spec.ident.unwrap();
        let rn = &spec.rust_name;
        match classify_field(spec) {
            FieldClass::Fixed(ty) => {
                let off_spec = cur_off_spec.clone();
                let off_exec = cur_off_exec.clone();
                cur_off_spec =
                    quote!((#cur_off_spec + <#ty as #core::codec::WireFixed>::spec_size()));
                cur_off_exec =
                    quote!((#cur_off_exec + <#ty as #core::codec::WireFixed>::wire_size()));
                fixed_fields.push(FixedFieldInfo {
                    spec,
                    ty,
                    off_spec,
                    off_exec,
                    spec_off_fn: format_ident!("spec_offset_{rn}", span = fid.span()),
                    spec_valid_fn: format_ident!("spec_valid_{rn}", span = fid.span()),
                    spec_get_fn: format_ident!("spec_{rn}", span = fid.span()),
                    exec_off_fn: format_ident!("offset_{rn}", span = fid.span()),
                    exec_get_fn: format_ident!("get_{rn}", span = fid.span()),
                    exec_set_fn: format_ident!("set_{rn}", span = fid.span()),
                });
            }
            FieldClass::Var(kind) => {
                let ord = u16::try_from(var_fields.len())
                    .map_err(|_| err(fid, "too many variable fields"))?;
                var_min_sum = var_min_sum
                    .checked_add(var_min_size(&kind))
                    .ok_or_else(|| err(fid, "variable field minimum size overflow"))?;
                var_fields.push(VarFieldInfo { spec, kind, ord });
            }
        }
    }

    let var_count: u16 =
        u16::try_from(var_fields.len()).map_err(|_| err(ident, "too many variable fields"))?;
    let is_fixed = var_count == 0;
    let dir_len: u32 = if var_count <= 1 {
        0
    } else {
        ((var_count - 1) as u32) * 4
    };
    let tail_min: u32 = dir_len
        .checked_add(var_min_sum)
        .ok_or_else(|| err(ident, "account minimum size overflow"))?;
    let emit_field_frames = fixed_fields.len() <= 24;

    // Prefix struct (shared unconditionally between `verus_only` and `not(verus_only)`).
    let prefix_doc = format!(
        "Exhaustive fixed-prefix snapshot for [`{}`] (variable fields use [`Var`]).",
        super::unraw_name(ident)
    );
    let prefix_field_defs = specs.iter().map(|spec| {
        let (fv, fi, fa) = (spec.vis.unwrap(), spec.ident.unwrap(), &spec.attrs);
        match classify_field(spec) {
            FieldClass::Fixed(ty) => quote!(#(#fa)* #fv #fi: #ty),
            FieldClass::Var(_) => quote!(#(#fa)* #fv #fi: #core::codec::Var),
        }
    });

    // Helper: subrange preservation clauses & proofs for all fixed fields.
    let all_fixed_preserve_ensures: Vec<TokenStream> = if emit_field_frames {
        fixed_fields
            .iter()
            .map(|f| {
                let (so, sg, ty) = (&f.spec_off_fn, &f.spec_get_fn, f.ty);
                quote! {
                    #vstd::prelude::old(bytes)@.len() >= (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int #implies (
                        final(bytes)@.subrange(Self::#so() as #vstd::prelude::int, (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                            == #vstd::prelude::old(bytes)@.subrange(Self::#so() as #vstd::prelude::int, (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                        && Self::#sg(final(bytes)@) == Self::#sg(#vstd::prelude::old(bytes)@)
                    )
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    let all_fixed_preserve_proofs: Vec<TokenStream> = if emit_field_frames {
        fixed_fields
            .iter()
            .map(|f| {
                let (so, ty) = (&f.spec_off_fn, f.ty);
                quote! {
                    if __before.len() >= (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int {
                        assert(
                            bytes@.subrange(Self::#so() as #vstd::prelude::int, (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                                #ext_eq __before.subrange(Self::#so() as #vstd::prelude::int, (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                        );
                    }
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    // Fixed field specs, getters, and setters (reusing `all_fixed_preserve_*` filtered by `j != i`).
    let fixed_methods = fixed_fields.iter().enumerate().map(|(i, f)| {
        let (ty, off_s, off_e) = (f.ty, &f.off_spec, &f.off_exec);
        let (so, sv, sg) = (&f.spec_off_fn, &f.spec_valid_fn, &f.spec_get_fn);
        let (eo, eg, es) = (&f.exec_off_fn, &f.exec_get_fn, &f.exec_set_fn);

        let other_ensures: Vec<&TokenStream> = all_fixed_preserve_ensures
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, ts)| ts)
            .collect();
        let other_proofs: Vec<&TokenStream> = all_fixed_preserve_proofs
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, ts)| ts)
            .collect();

        quote! {
            pub open spec fn #so() -> #vstd::prelude::nat {
                (16 as #vstd::prelude::nat) + #off_s
            }

            pub open spec fn #sv(bytes: #vstd::seq::Seq<u8>) -> bool {
                bytes.len() >= (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int
                    && <#ty as #core::codec::WireFixed>::spec_valid_bytes(
                        bytes.subrange(Self::#so() as #vstd::prelude::int, (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                    )
            }

            pub open spec fn #sg(bytes: #vstd::seq::Seq<u8>) -> #ty {
                <#ty as #core::codec::WireFixed>::spec_decode(
                    bytes.subrange(Self::#so() as #vstd::prelude::int, (Self::#so() + <#ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                )
            }

            #[inline(always)]
            pub fn #eo() -> (off: u32)
                requires
                    Self::spec_fixed_base() <= u32::MAX,
                ensures
                    off as #vstd::prelude::nat == Self::#so(),
                no_unwind
            {
                16u32 + #off_e
            }

            #[inline(always)]
            pub fn #eg(bytes: &[u8]) -> (result: #core::Result<#ty>)
                requires
                    Self::spec_fixed_base() <= u32::MAX,
                ensures
                    match result {
                        ::core::result::Result::Ok(v) =>
                            #core::codec::fixed_fits(bytes@.len() as #vstd::prelude::int, Self::#so() as u32, <#ty as #core::codec::WireFixed>::spec_size())
                            && Self::#sv(bytes@)
                            && v == Self::#sg(bytes@),
                        ::core::result::Result::Err(_) =>
                            !#core::codec::fixed_fits(bytes@.len() as #vstd::prelude::int, Self::#so() as u32, <#ty as #core::codec::WireFixed>::spec_size())
                            || !Self::#sv(bytes@),
                    },
                no_unwind
            {
                <#ty as #core::codec::WireFixed>::decode_at(bytes, Self::#eo())
            }

            #[inline(always)]
            pub fn #es(bytes: &mut [u8], val: #ty) -> (result: #core::Result<()>)
                requires
                    Self::spec_fixed_base() <= u32::MAX,
                ensures
                    final(bytes)@.len() == #vstd::prelude::old(bytes)@.len(),
                    match result {
                        ::core::result::Result::Ok(()) => {
                            #big_and #core::codec::fixed_fits(#vstd::prelude::old(bytes)@.len() as #vstd::prelude::int, Self::#so() as u32, <#ty as #core::codec::WireFixed>::spec_size())
                            #big_and #core::codec::fixed_write_frame(
                                #vstd::prelude::old(bytes)@,
                                final(bytes)@,
                                Self::#so() as #vstd::prelude::int,
                                <#ty as #core::codec::WireFixed>::spec_encode(val),
                            )
                            #big_and Self::#sv(final(bytes)@)
                            #big_and Self::#sg(final(bytes)@) == val
                            #( #big_and (#other_ensures) )*
                        },
                        ::core::result::Result::Err(_) =>
                            !#core::codec::fixed_fits(#vstd::prelude::old(bytes)@.len() as #vstd::prelude::int, Self::#so() as u32, <#ty as #core::codec::WireFixed>::spec_size())
                            && final(bytes)@ == #vstd::prelude::old(bytes)@,
                    },
                no_unwind
            {
                let ghost __before = bytes@;
                match <#ty as #core::codec::WireFixed>::encode_at(val, bytes, Self::#eo()) {
                    ::core::result::Result::Ok(()) => {
                        proof {
                            #(#other_proofs)*
                        }
                        ::core::result::Result::Ok(())
                    },
                    ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                }
            }
        }
    });

    // Prefix read/write methods (use hygienic locals so a field named `bytes` never shadows `&[u8]`).
    let prefix_locals = locals_for(fixed_fields.len());
    let prefix_read_steps = fixed_fields
        .iter()
        .zip(prefix_locals.iter())
        .map(|(f, loc)| {
            let eg = &f.exec_get_fn;
            quote! {
                let #loc = match Self::#eg(bytes) {
                    ::core::result::Result::Ok(v) => v,
                    ::core::result::Result::Err(e) => return ::core::result::Result::Err(e),
                };
            }
        });
    let mut fixed_local_idx = 0usize;
    let prefix_construct_fields: Vec<TokenStream> = specs
        .iter()
        .map(|spec| {
            let fid = spec.ident.unwrap();
            match classify_field(spec) {
                FieldClass::Fixed(_) => {
                    let loc = &prefix_locals[fixed_local_idx];
                    fixed_local_idx += 1;
                    quote!(#fid: #loc)
                }
                FieldClass::Var(_) => quote!(#fid: #core::codec::Var),
            }
        })
        .collect();
    let prefix_read_ensures = fixed_fields.iter().map(|f| {
        let fid = f.spec.ident.unwrap();
        let sg = &f.spec_get_fn;
        quote!(p.#fid == Self::#sg(bytes@))
    });
    let prefix_all_valid = fixed_fields.iter().map(|f| {
        let sv = &f.spec_valid_fn;
        quote!(Self::#sv(bytes@))
    });
    let prefix_param = if fixed_fields.is_empty() {
        quote!(_prefix)
    } else {
        quote!(prefix)
    };

    let prefix_write_steps = fixed_fields.iter().map(|f| {
        let fid = f.spec.ident.unwrap();
        let es = &f.exec_set_fn;
        quote! {
            match Self::#es(bytes, prefix.#fid) {
                ::core::result::Result::Ok(()) => {},
                ::core::result::Result::Err(e) => return ::core::result::Result::Err(e),
            }
        }
    });
    let prefix_write_ensures: Vec<TokenStream> = if emit_field_frames {
        fixed_fields
            .iter()
            .map(|f| {
                let fid = f.spec.ident.unwrap();
                let sg = &f.spec_get_fn;
                quote!(Self::#sg(final(bytes)@) == prefix.#fid)
            })
            .collect()
    } else {
        Vec::new()
    };

    // Variable field methods.
    let var_methods = var_fields.iter().map(|vf| {
        let rn = &vf.spec.rust_name;
        let fspan = vf.spec.ident.unwrap().span();
        let ord = vf.ord;
        let span_fn = format_ident!("{rn}_span", span = fspan);

        let base_span = quote! {
            #[inline(always)]
            pub fn #span_fn(bytes: &[u8], used_len: u32) -> (result: #core::Result<#core::Span>)
                requires
                    Self::spec_fixed_base() <= u32::MAX,
                ensures
                    match result {
                        ::core::result::Result::Ok(s) =>
                            Self::spec_fixed_base() <= s.start
                            && s.start <= s.end
                            && s.end <= used_len
                            && (used_len as usize) <= bytes@.len(),
                        ::core::result::Result::Err(_) => true,
                    },
                no_unwind
            {
                #core::strided::var_field_span_in_struct(bytes, used_len, Self::fixed_base(), #var_count, #ord)
            }
        };

        // Shared Verus `ensures` + body frame for growing/shrinking variable-field mutators.
        let emit_var_mutator_frame =
            |ok_pat: TokenStream, extra_ok: TokenStream, call_expr: TokenStream| -> TokenStream {
                quote! {
                    ensures
                        final(bytes)@.len() == #vstd::prelude::old(bytes)@.len(),
                        match result {
                            ::core::result::Result::Err(_) => final(bytes)@ == #vstd::prelude::old(bytes)@ && *final(used_len) == *#vstd::prelude::old(used_len),
                            ::core::result::Result::Ok(#ok_pat) => {
                                #big_and *final(used_len) == next_used
                                #big_and Self::spec_fixed_base() <= next_used
                                #big_and (next_used as usize) <= final(bytes)@.len()
                                #extra_ok
                                #big_and forall|__i: #vstd::prelude::int| 0 <= __i < Self::spec_fixed_base() as #vstd::prelude::int
                                    #implies #[trigger] final(bytes)@[__i] == #vstd::prelude::old(bytes)@[__i]
                                #( #big_and (#all_fixed_preserve_ensures) )*
                            },
                        },
                    {
                        let ghost __before = bytes@;
                        match #call_expr {
                            ::core::result::Result::Ok(res) => {
                                proof { #(#all_fixed_preserve_proofs)* }
                                ::core::result::Result::Ok(res)
                            },
                            ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                        }
                    }
                }
            };

        let extra = match vf.kind {
            VarKind::Str => {
                let rep_fn = format_ident!("replace_{rn}", span = fspan);
                let frame = emit_var_mutator_frame(
                    quote!(next_used),
                    quote!(),
                    quote!(#core::strided::str_field_replace_in_struct(bytes, used_len, Self::fixed_base(), #var_count, #ord, new_utf8)),
                );
                quote! {
                    #[inline(always)]
                    pub fn #rep_fn(bytes: &mut [u8], used_len: &mut u32, new_utf8: &[u8]) -> (result: #core::Result<u32>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                        #frame
                }
            }
            VarKind::StridedList(elem_ty) => {
                let len_fn = format_ident!("{rn}_len", span = fspan);
                let get_fn = format_ident!("{rn}_get", span = fspan);
                let set_fn = format_ident!("{rn}_set", span = fspan);
                let push_fn = format_ident!("{rn}_push", span = fspan);
                let push_frame = emit_var_mutator_frame(
                    quote!(next_used),
                    quote!(#big_and next_used as #vstd::prelude::int == *#vstd::prelude::old(used_len) as #vstd::prelude::int + <#elem_ty as #core::codec::WireFixed>::spec_size() as #vstd::prelude::int),
                    quote!(#core::strided::strided_list_push_in_struct::<#elem_ty>(bytes, used_len, Self::fixed_base(), #var_count, #ord, val)),
                );
                quote! {
                    #[inline(always)]
                    pub fn #len_fn(bytes: &[u8], used_len: u32) -> (result: #core::Result<u32>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#elem_ty as #core::codec::WireFixed>::spec_size() <= u32::MAX,
                        no_unwind
                    {
                        #core::strided::strided_field_len_in_struct(
                            bytes, used_len, Self::fixed_base(), #var_count, #ord,
                            <#elem_ty as #core::codec::WireFixed>::wire_size(),
                        )
                    }

                    #[inline(always)]
                    pub fn #get_fn(bytes: &[u8], used_len: u32, index: u32) -> (result: #core::Result<#elem_ty>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#elem_ty as #core::codec::WireFixed>::spec_size() <= u32::MAX,
                        no_unwind
                    {
                        #core::strided::strided_list_get_in_struct::<#elem_ty>(
                            bytes, used_len, Self::fixed_base(), #var_count, #ord, index,
                        )
                    }

                    #[inline(always)]
                    pub fn #set_fn(bytes: &mut [u8], used_len: u32, index: u32, val: #elem_ty) -> (result: #core::Result<()>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#elem_ty as #core::codec::WireFixed>::spec_size() <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                        ensures
                            final(bytes)@.len() == #vstd::prelude::old(bytes)@.len(),
                            result.is_err() #implies final(bytes)@ == #vstd::prelude::old(bytes)@,
                            forall|__i: #vstd::prelude::int| 0 <= __i < Self::spec_fixed_base() as #vstd::prelude::int && __i < final(bytes)@.len()
                                #implies #[trigger] final(bytes)@[__i] == #vstd::prelude::old(bytes)@[__i],
                            #( (#all_fixed_preserve_ensures), )*
                    {
                        let ghost __before = bytes@;
                        match #core::strided::strided_list_set_in_struct::<#elem_ty>(
                            bytes, used_len, Self::fixed_base(), #var_count, #ord, index, val,
                        ) {
                            ::core::result::Result::Ok(()) => {
                                proof { #(#all_fixed_preserve_proofs)* }
                                ::core::result::Result::Ok(())
                            },
                            ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                        }
                    }

                    #[inline(always)]
                    pub fn #push_fn(bytes: &mut [u8], used_len: &mut u32, val: #elem_ty) -> (result: #core::Result<u32>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#elem_ty as #core::codec::WireFixed>::spec_size() <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                        #push_frame
                }
            }
            VarKind::VarList(_) => {
                let len_fn = format_ident!("{rn}_len", span = fspan);
                let item_span_fn = format_ident!("{rn}_item_span", span = fspan);
                quote! {
                    #[inline(always)]
                    pub fn #len_fn(bytes: &[u8], used_len: u32) -> (result: #core::Result<u32>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                        no_unwind
                    {
                        #core::strided::chunked_list_len_in_struct(bytes, used_len, Self::fixed_base(), #var_count, #ord)
                    }

                    #[inline(always)]
                    pub fn #item_span_fn(bytes: &[u8], used_len: u32, index: u32) -> (result: #core::Result<#core::Span>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                        ensures
                            match result {
                                ::core::result::Result::Ok(s) =>
                                    Self::spec_fixed_base() <= s.start
                                    && s.start <= s.end
                                    && s.end <= used_len
                                    && (used_len as usize) <= bytes@.len(),
                                ::core::result::Result::Err(_) => true,
                            },
                        no_unwind
                    {
                        #core::strided::chunked_list_item_span_in_struct(bytes, used_len, Self::fixed_base(), #var_count, #ord, index)
                    }
                }
            }
            VarKind::StridedMap(k_ty, v_ty) => {
                let len_fn = format_ident!("{rn}_len", span = fspan);
                let get_fn = format_ident!("{rn}_get", span = fspan);
                let upsert_fn = format_ident!("{rn}_upsert", span = fspan);
                let remove_fn = format_ident!("{rn}_remove", span = fspan);
                let upsert_frame = emit_var_mutator_frame(
                    quote!((next_used, inserted)),
                    quote! {
                        #big_and (!inserted #implies next_used == *#vstd::prelude::old(used_len))
                        #big_and (inserted #implies next_used as #vstd::prelude::int == *#vstd::prelude::old(used_len) as #vstd::prelude::int + (<#k_ty as #core::codec::WireFixed>::spec_size() + <#v_ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                    },
                    quote!(#core::strided::strided_map_upsert_in_struct::<#k_ty, #v_ty>(bytes, used_len, Self::fixed_base(), #var_count, #ord, key, val)),
                );
                let remove_frame = emit_var_mutator_frame(
                    quote!((next_used, removed)),
                    quote! {
                        #big_and (!removed #implies final(bytes)@ == #vstd::prelude::old(bytes)@ && next_used == *#vstd::prelude::old(used_len))
                        #big_and (removed #implies next_used as #vstd::prelude::int == *#vstd::prelude::old(used_len) as #vstd::prelude::int - (<#k_ty as #core::codec::WireFixed>::spec_size() + <#v_ty as #core::codec::WireFixed>::spec_size()) as #vstd::prelude::int)
                    },
                    quote!(#core::strided::strided_map_remove_in_struct::<#k_ty, #v_ty>(bytes, used_len, Self::fixed_base(), #var_count, #ord, key)),
                );
                quote! {
                    #[inline(always)]
                    pub fn #len_fn(bytes: &[u8], used_len: u32) -> (result: #core::Result<u32>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#k_ty as #core::codec::WireFixed>::spec_size() + <#v_ty as #core::codec::WireFixed>::spec_size() <= u32::MAX,
                        no_unwind
                    {
                        let __stride = match <#k_ty as #core::codec::WireFixed>::wire_size()
                            .checked_add(<#v_ty as #core::codec::WireFixed>::wire_size())
                        {
                            ::core::option::Option::Some(v) => v,
                            ::core::option::Option::None => return ::core::result::Result::Err(#core::Error::new(#core::ErrorKind::ArithmeticOverflow, #core::Error::NO_OFFSET)),
                        };
                        #core::strided::strided_field_len_in_struct(bytes, used_len, Self::fixed_base(), #var_count, #ord, __stride)
                    }

                    #[inline(always)]
                    pub fn #get_fn(bytes: &[u8], used_len: u32, key: #k_ty) -> (result: #core::Result<::core::option::Option<#v_ty>>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#k_ty as #core::codec::WireFixed>::spec_size() <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                            <#k_ty as #core::codec::WireFixed>::spec_size() + <#v_ty as #core::codec::WireFixed>::spec_size() <= u32::MAX,
                    {
                        #core::strided::strided_map_get_in_struct::<#k_ty, #v_ty>(
                            bytes, used_len, Self::fixed_base(), #var_count, #ord, key,
                        )
                    }

                    #[inline(always)]
                    pub fn #upsert_fn(bytes: &mut [u8], used_len: &mut u32, key: #k_ty, val: #v_ty) -> (result: #core::Result<(u32, bool)>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#k_ty as #core::codec::WireFixed>::spec_size() + <#v_ty as #core::codec::WireFixed>::spec_size() <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                        #upsert_frame

                    #[inline(always)]
                    pub fn #remove_fn(bytes: &mut [u8], used_len: &mut u32, key: #k_ty) -> (result: #core::Result<(u32, bool)>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#k_ty as #core::codec::WireFixed>::spec_size() <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                            <#k_ty as #core::codec::WireFixed>::spec_size() + <#v_ty as #core::codec::WireFixed>::spec_size() <= u32::MAX,
                        #remove_frame
                }
            }
            VarKind::StridedSet(k_ty) => {
                let len_fn = format_ident!("{rn}_len", span = fspan);
                let contains_fn = format_ident!("{rn}_contains", span = fspan);
                let insert_fn = format_ident!("{rn}_insert", span = fspan);
                let remove_fn = format_ident!("{rn}_remove", span = fspan);
                let insert_frame = emit_var_mutator_frame(
                    quote!((next_used, inserted)),
                    quote! {
                        #big_and (!inserted #implies next_used == *#vstd::prelude::old(used_len))
                        #big_and (inserted #implies next_used as #vstd::prelude::int == *#vstd::prelude::old(used_len) as #vstd::prelude::int + <#k_ty as #core::codec::WireFixed>::spec_size() as #vstd::prelude::int)
                    },
                    quote!(#core::strided::strided_set_insert_in_struct::<#k_ty>(bytes, used_len, Self::fixed_base(), #var_count, #ord, key)),
                );
                let remove_frame = emit_var_mutator_frame(
                    quote!((next_used, removed)),
                    quote! {
                        #big_and (!removed #implies final(bytes)@ == #vstd::prelude::old(bytes)@ && next_used == *#vstd::prelude::old(used_len))
                        #big_and (removed #implies next_used as #vstd::prelude::int == *#vstd::prelude::old(used_len) as #vstd::prelude::int - <#k_ty as #core::codec::WireFixed>::spec_size() as #vstd::prelude::int)
                    },
                    quote!(#core::strided::strided_set_remove_in_struct::<#k_ty>(bytes, used_len, Self::fixed_base(), #var_count, #ord, key)),
                );
                quote! {
                    #[inline(always)]
                    pub fn #len_fn(bytes: &[u8], used_len: u32) -> (result: #core::Result<u32>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#k_ty as #core::codec::WireFixed>::spec_size() <= u32::MAX,
                        no_unwind
                    {
                        #core::strided::strided_field_len_in_struct(
                            bytes, used_len, Self::fixed_base(), #var_count, #ord,
                            <#k_ty as #core::codec::WireFixed>::wire_size(),
                        )
                    }

                    #[inline(always)]
                    pub fn #contains_fn(bytes: &[u8], used_len: u32, key: #k_ty) -> (result: #core::Result<bool>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#k_ty as #core::codec::WireFixed>::spec_size() <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                    {
                        #core::strided::strided_set_contains_in_struct::<#k_ty>(
                            bytes, used_len, Self::fixed_base(), #var_count, #ord, key,
                        )
                    }

                    #[inline(always)]
                    pub fn #insert_fn(bytes: &mut [u8], used_len: &mut u32, key: #k_ty) -> (result: #core::Result<(u32, bool)>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#k_ty as #core::codec::WireFixed>::spec_size() <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                        #insert_frame

                    #[inline(always)]
                    pub fn #remove_fn(bytes: &mut [u8], used_len: &mut u32, key: #k_ty) -> (result: #core::Result<(u32, bool)>)
                        requires
                            Self::spec_fixed_base() <= u32::MAX,
                            <#k_ty as #core::codec::WireFixed>::spec_size() <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                        #remove_frame
                }
            }
            VarKind::Opaque { .. } => quote!(),
        };

        quote! {
            #base_span
            #extra
        }
    });

    // Compile-time classification, `MIN_SIZE`, and `MAX_VERUS_ENTRY_BYTES` checks under `not(verus_only)`.
    let classify_asserts = specs.iter().map(|spec| {
        let ty = spec.ty;
        match classify_field(spec) {
            FieldClass::Fixed(_) => quote! {
                ::core::assert!(
                    <#ty as #blubber::Schema>::FIXED_SIZE.is_some(),
                    "field classified as fixed for `verus` has variable `Schema`; annotate with `#[blubber(var)]`",
                );
            },
            FieldClass::Var(ref kind) => {
                let expected_min = var_min_size(kind);
                let kind_asserts = match kind {
                    VarKind::StridedList(elem) => quote! {
                        ::core::assert!(
                            <#elem as #blubber::Schema>::FIXED_SIZE.is_some(),
                            "`List<T>` element is variable; annotate field with `#[blubber(var)]` or use `List<Str>` / explicit variable type",
                        );
                        ::core::assert!(
                            (<#elem as #blubber::Fixed>::SIZE as usize) <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                            "`List<T>` element exceeds `MAX_VERUS_ENTRY_BYTES` (512 B); annotate with `#[blubber(var)]`",
                        );
                    },
                    VarKind::VarList(elem) => quote! {
                        ::core::assert!(
                            <#elem as #blubber::Schema>::FIXED_SIZE.is_none(),
                            "chunked `List<T>` element is fixed",
                        );
                    },
                    VarKind::StridedMap(k, v) => quote! {
                        ::core::assert!(
                            <#k as #blubber::Schema>::FIXED_SIZE.is_some() && <#v as #blubber::Schema>::FIXED_SIZE.is_some(),
                            "`Map<K, V>` has variable key/value; annotate field with `#[blubber(var)]`",
                        );
                        ::core::assert!(
                            (<#k as #blubber::Fixed>::SIZE as usize) + (<#v as #blubber::Fixed>::SIZE as usize) <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                            "`Map<K, V>` entry exceeds `MAX_VERUS_ENTRY_BYTES` (512 B); annotate with `#[blubber(var)]`",
                        );
                    },
                    VarKind::StridedSet(k) => quote! {
                        ::core::assert!(
                            <#k as #blubber::Schema>::FIXED_SIZE.is_some(),
                            "`Set<K>` has variable key; annotate field with `#[blubber(var)]`",
                        );
                        ::core::assert!(
                            (<#k as #blubber::Fixed>::SIZE as usize) <= #core::strided::MAX_VERUS_ENTRY_BYTES,
                            "`Set<K>` key exceeds `MAX_VERUS_ENTRY_BYTES` (512 B); annotate with `#[blubber(var)]`",
                        );
                    },
                    VarKind::Str | VarKind::Opaque { .. } => quote!(),
                };
                quote! {
                    ::core::assert!(
                        <#ty as #blubber::Schema>::FIXED_SIZE.is_none(),
                        "field classified as variable for `verus` is actually fixed",
                    );
                    #kind_asserts
                    ::core::assert!(
                        <#ty as #blubber::Schema>::MIN_SIZE == #expected_min,
                        "variable field `MIN_SIZE` differs from Verus syntactic minimum; annotate with `#[blubber(var, min_size = N)]`",
                    );
                }
            }
        }
    });

    let vmod = format_ident!("__blubber_verus_impl_{}", super::unraw_name(ident));

    Ok(quote! {
        #vstd::prelude::verus! {
            #(#pass)*
            #(#docs_attrs)*
            #[allow(unexpected_cfgs)]
            #[cfg_attr(verus_only, verifier::allow(autoderive_clone_without_spec))]
            #[derive(Clone, Copy, Debug)]
            #vis struct #ident;

            #(#pass)*
            #[doc = #prefix_doc]
            #[allow(missing_docs, unexpected_cfgs)]
            #[cfg_attr(verus_only, verifier::allow(autoderive_clone_without_spec))]
            #[derive(Clone, Copy)]
            #vis struct #prefix_id {
                #(#prefix_field_defs,)*
            }
        }

        #[doc(hidden)]
        #[allow(non_snake_case, unused_imports)]
        mod #vmod {
            use super::*;
            use #vstd::prelude::*;
            #vstd::prelude::verus! {
            #(#impl_pass)*
            #[allow(missing_docs, unused_variables, clippy::question_mark, clippy::needless_lifetimes, clippy::too_many_arguments)]
            impl #ident {
                pub open spec fn spec_fixed_prefix_len() -> #vstd::prelude::nat {
                    #cur_off_spec
                }

                pub open spec fn spec_var_count() -> u16 {
                    #var_count
                }

                pub open spec fn spec_is_fixed() -> bool {
                    #is_fixed
                }

                pub open spec fn spec_fixed_base() -> #vstd::prelude::nat {
                    (16 as #vstd::prelude::nat) + Self::spec_fixed_prefix_len()
                }

                pub open spec fn spec_min_account_len() -> #vstd::prelude::nat {
                    Self::spec_fixed_base() + (#tail_min as #vstd::prelude::nat)
                }

                pub open spec fn spec_header_ok(bytes: #vstd::seq::Seq<u8>, expected_disc: [u8; 8]) -> bool {
                    Self::spec_min_account_len() <= u32::MAX
                        && #core::envelope::header_valid(
                            bytes,
                            expected_disc,
                            Self::spec_min_account_len() as u32,
                            Self::spec_is_fixed(),
                        )
                }

                #[inline(always)]
                pub fn fixed_prefix_len() -> (len: u32)
                    requires
                        Self::spec_fixed_base() <= u32::MAX,
                    ensures
                        len as #vstd::prelude::nat == Self::spec_fixed_prefix_len(),
                    no_unwind
                {
                    #cur_off_exec
                }

                #[inline(always)]
                pub fn fixed_base() -> (base: u32)
                    requires
                        Self::spec_fixed_base() <= u32::MAX,
                    ensures
                        base as #vstd::prelude::nat == Self::spec_fixed_base(),
                    no_unwind
                {
                    16u32 + Self::fixed_prefix_len()
                }

                #[inline(always)]
                pub fn min_account_len() -> (len: u32)
                    requires
                        Self::spec_min_account_len() <= u32::MAX,
                    ensures
                        len as #vstd::prelude::nat == Self::spec_min_account_len(),
                    no_unwind
                {
                    Self::fixed_base() + #tail_min
                }

                #[inline(always)]
                pub fn open_edit_with_disc(
                    bytes: &[u8],
                    expected_disc: &[u8; 8],
                ) -> (result: #core::Result<#core::envelope::EnvelopeHeader>)
                    requires
                        Self::spec_min_account_len() <= u32::MAX,
                    ensures
                        #core::envelope::parse_header_iff(
                            result,
                            bytes@,
                            *expected_disc,
                            Self::spec_min_account_len() as u32,
                            Self::spec_is_fixed(),
                        ),
                    no_unwind
                {
                    #core::envelope::parse_header_fast(bytes, expected_disc, Self::min_account_len(), #is_fixed)
                }

                #[inline(always)]
                pub fn commit_edit(
                    bytes: &mut [u8],
                    expected_disc: &[u8; 8],
                    new_used_len: u32,
                ) -> (result: #core::Result<u16>)
                    requires
                        Self::spec_min_account_len() <= u32::MAX,
                    ensures
                        final(bytes)@.len() == #vstd::prelude::old(bytes)@.len(),
                        match result {
                            ::core::result::Result::Ok(next_gen) => {
                                #big_and Self::spec_header_ok(final(bytes)@, *expected_disc)
                                #big_and #vstd::prelude::old(bytes)@.len() >= 16
                                #big_and Self::spec_min_account_len() <= new_used_len
                                #big_and (new_used_len as usize) <= #vstd::prelude::old(bytes)@.len()
                                #big_and (!Self::spec_is_fixed() || new_used_len as #vstd::prelude::nat == Self::spec_min_account_len())
                                #big_and #core::envelope::le_word(final(bytes)@, 8) == new_used_len as #vstd::prelude::int
                                #big_and next_gen as #vstd::prelude::int == #core::envelope::le_u16(final(bytes)@, 14)
                                #big_and next_gen as #vstd::prelude::int == (#core::envelope::le_u16(#vstd::prelude::old(bytes)@, 14) + 1) % 65536
                                #big_and forall|__i: #vstd::prelude::int| 0 <= __i < #vstd::prelude::old(bytes)@.len() && !(8 <= __i < 12) && !(14 <= __i < 16)
                                    #implies #[trigger] final(bytes)@[__i] == #vstd::prelude::old(bytes)@[__i]
                                #( #big_and (#all_fixed_preserve_ensures) )*
                            },
                            ::core::result::Result::Err(_) => {
                                #big_and final(bytes)@ == #vstd::prelude::old(bytes)@
                                #big_and !(#core::envelope::valid_schema_disc(*expected_disc)
                                    && #vstd::prelude::old(bytes)@.len() >= 16
                                    && #core::envelope::bytes_eq_8(#vstd::prelude::old(bytes)@, *expected_disc)
                                    && #vstd::prelude::old(bytes)@[12] == #core::envelope::WIRE_VERSION
                                    && (#vstd::prelude::old(bytes)@[13] & !#core::envelope::KNOWN_FLAGS_MASK) == 0
                                    && (#vstd::prelude::old(bytes)@[13] & #core::envelope::FLAG_CLOSED) == 0
                                    && (#vstd::prelude::old(bytes)@[13] & #core::envelope::FLAG_CPI_LOCK) == 0
                                    && Self::spec_min_account_len() <= new_used_len
                                    && (new_used_len as usize) <= #vstd::prelude::old(bytes)@.len()
                                    && (!Self::spec_is_fixed() || new_used_len as #vstd::prelude::nat == Self::spec_min_account_len()))
                            },
                        },
                    no_unwind
                {
                    let ghost __before = bytes@;
                    match #core::envelope::commit_edit_header_checked(
                        bytes,
                        expected_disc,
                        Self::min_account_len(),
                        #is_fixed,
                        new_used_len,
                    ) {
                        ::core::result::Result::Ok(next_gen) => {
                            proof {
                                #(#all_fixed_preserve_proofs)*
                            }
                            ::core::result::Result::Ok(next_gen)
                        },
                        ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                    }
                }

                #(#fixed_methods)*

                #[inline]
                pub fn read_prefix_bytes(bytes: &[u8]) -> (result: #core::Result<#prefix_id>)
                    requires
                        Self::spec_fixed_base() <= u32::MAX,
                    ensures
                        match result {
                            ::core::result::Result::Ok(p) => {
                                #big_and bytes@.len() >= Self::spec_fixed_base() as #vstd::prelude::int
                                #( #big_and (#prefix_read_ensures) )*
                            },
                            ::core::result::Result::Err(_) =>
                                !(bytes@.len() >= Self::spec_fixed_base() as #vstd::prelude::int
                                    #( && (#prefix_all_valid) )*),
                        },
                    no_unwind
                {
                    if bytes.len() < Self::fixed_base() as usize {
                        return ::core::result::Result::Err(#core::Error::new(#core::ErrorKind::Truncated, bytes.len() as u32));
                    }
                    #(#prefix_read_steps)*
                    ::core::result::Result::Ok(#prefix_id { #(#prefix_construct_fields,)* })
                }

                #[inline]
                pub fn write_prefix_bytes(bytes: &mut [u8], #prefix_param: &#prefix_id) -> (result: #core::Result<()>)
                    requires
                        Self::spec_fixed_base() <= u32::MAX,
                    ensures
                        final(bytes)@.len() == #vstd::prelude::old(bytes)@.len(),
                        match result {
                            ::core::result::Result::Ok(()) => {
                                #big_and #vstd::prelude::old(bytes)@.len() >= Self::spec_fixed_base() as #vstd::prelude::int
                                #big_and forall|__i: #vstd::prelude::int| 0 <= __i < #vstd::prelude::old(bytes)@.len()
                                    && !(16 <= __i < Self::spec_fixed_base() as #vstd::prelude::int)
                                    #implies #[trigger] final(bytes)@[__i] == #vstd::prelude::old(bytes)@[__i]
                                #( #big_and (#prefix_write_ensures) )*
                            },
                            ::core::result::Result::Err(_) => {
                                #big_and final(bytes)@ == #vstd::prelude::old(bytes)@
                                #big_and #vstd::prelude::old(bytes)@.len() < Self::spec_fixed_base() as #vstd::prelude::int
                            },
                        },
                    no_unwind
                {
                    if bytes.len() < Self::fixed_base() as usize {
                        return ::core::result::Result::Err(#core::Error::new(#core::ErrorKind::Truncated, bytes.len() as u32));
                    }
                    #(#prefix_write_steps)*
                    ::core::result::Result::Ok(())
                }

                #(#var_methods)*
            }
            }
        }

        #[allow(unexpected_cfgs)]
        #[cfg(not(verus_only))]
        const _: () = {
            #(#classify_asserts)*
        };

        #normal_tokens
    })
}
