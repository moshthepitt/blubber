//! Procedural macros for [`blubber`](https://docs.rs/blubber/0.5.0/blubber/). [`#[account]`][macro@account], [`#[record]`][macro@record] and [`#[schema]`][macro@schema] generate initialisers, borrowed views and editors for fixed- and variable-size records. [`#[derive(Fixed)]`][Fixed] generates packed fixed-width codecs without native Rust padding.
//!
//! ## Invoke the macros directly
//!
//! Most programs use the default `derive` feature on `blubber` and write `#[blubber::account]` or `#[blubber::record]`. If you depend on `blubber-derive` directly, also depend on `blubber`, because the expanded code resolves `Schema` and `Schema::measure` through that dependency.
//!
//! ```
//! #[blubber_derive::schema]
//! struct Position { x: u64, y: u64 }
//!
//! let input = PositionInit { x: 3, y: 4 };
//! assert_eq!(<Position as blubber::Schema>::measure(&input)?, 16);
//! # Ok::<(), blubber::Error>(())
//! ```
//!
//! See the [crate README](https://github.com/moshthepitt/blubber/blob/v0.5.0/crates/blubber-derive/README.md#choose-a-macro).

#![forbid(unsafe_code)]

mod account;
mod enum_schema;
mod enums;
mod fixed;
mod fixed_enum;
mod generic_schema;
mod hygiene;
mod product;
mod schema;
mod schema_read;
mod v05;

pub(crate) fn extract_docs(attrs: &[syn::Attribute]) -> Vec<String> {
    let mut lines = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let syn::Meta::NameValue(nv) = &attr.meta {
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) = &nv.value
            {
                for raw in s.value().lines() {
                    let trimmed = raw.strip_prefix(' ').unwrap_or(raw);
                    lines.push(trimmed.trim_end().to_string());
                }
            }
        }
    }
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

// Const items have call-site name resolution even inside an anonymous const.
// Avoid capturing identifiers embedded in consumer field types or const exprs.
fn fresh_ident(input: &impl quote::ToTokens, base: &str) -> proc_macro2::Ident {
    fn collect(tokens: proc_macro2::TokenStream, names: &mut std::collections::BTreeSet<String>) {
        for token in tokens {
            match token {
                proc_macro2::TokenTree::Ident(ident) => {
                    use syn::ext::IdentExt;
                    names.insert(ident.unraw().to_string());
                }
                proc_macro2::TokenTree::Group(group) => collect(group.stream(), names),
                _ => {}
            }
        }
    }
    let mut names = std::collections::BTreeSet::new();
    collect(input.to_token_stream(), &mut names);
    let mut candidate = base.to_owned();
    let mut suffix = 0;
    while names.contains(&candidate) {
        suffix += 1;
        candidate = format!("{base}_{suffix}");
    }
    proc_macro2::Ident::new(&candidate, proc_macro2::Span::mixed_site())
}

fn library_path() -> syn::Result<proc_macro2::TokenStream> {
    match proc_macro_crate::crate_name("blubber") {
        // The absolute name works in both the library and its integration tests.
        Ok(proc_macro_crate::FoundCrate::Itself) => Ok(quote::quote!(::blubber)),
        Ok(proc_macro_crate::FoundCrate::Name(name)) => {
            let ident = syn::Ident::new(&name, proc_macro2::Span::call_site());
            Ok(quote::quote!(::#ident))
        }
        Err(error) => Err(syn::Error::new(proc_macro2::Span::call_site(), error)),
    }
}

/// Derives packed fixed-width codecs and schema metadata for a native struct or enum.
///
/// Accepts non-empty, named, non-generic structs that implement `Copy`. Every
/// field must implement Blubber's `Fixed` and fixed-kind `Schema` contracts.
/// Fields encode in declaration order; native padding is not encoded.
/// Enums require `#[repr(u8)]`, explicit byte tags and either equal fixed payload widths
/// or `#[blubber(padded)]` to zero-pad shorter variants.
/// The total enum width, including its tag, is limited to 128 bytes.
/// Inside field macros, spell the owner type explicitly instead of `Self`.
#[proc_macro_derive(Fixed, attributes(blubber))]
pub fn derive_fixed(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let mut input = syn::parse_macro_input!(input as syn::DeriveInput);
    (|| {
        hygiene::fixed_self(&mut input)?;
        let library = library_path()?;
        let types = hygiene::field_types(&mut input, &library)?;
        let output = fixed::expand(&input, &library)?;
        hygiene::bindings(&input, output, types)
    })()
    .unwrap_or_else(syn::Error::into_compile_error)
    .into()
}

/// Low-level schema macro generating `Schema`, `Init`, borrowed `Ref`, and `Owned` (under `alloc`).
///
/// Prefer [`macro@account`] for account roots (which adds `<Name>View`, `<Name>Edit`,
/// `<Name>FixedMut`, `<Name>VarEdit`, `Account`, and `&mut [u8]` slice entry points) and
/// [`macro@record`] for nested structs (which adds `<Name>Edit`, `<Name>FixedMut`, and
/// `VarMutSchema`). Use `#[blubber::schema]` directly only when you want the raw
/// `Schema`/`RootSchema`/`Init`/`Ref`/`Owned` layer without v0.5 session handles.
///
/// Accepts non-empty named structs (including type and const generics for nested schemas)
/// and non-generic `#[repr(u8)]` enums with explicit byte tags (unit, single- or multi-field
/// tuple, and struct variants). Generic structs do not implement `RootSchema` and cannot use
/// `account`. Inside field macros, spell the owner type explicitly instead of `Self`.
/// Field accessor names can be overridden with `#[blubber(accessor = "other_name")]`.
///
/// With `#[blubber::schema(account)]` on a concrete struct, Blubber also implements
/// `AccountSchema`, computes the canonical SHA-256 layout-bound discriminator at compile time
/// (configured via `namespace = "..."`, `semantic_epoch = N`, or explicit `discriminator = [..]`),
/// and emits `space`, `encoded_len_of`, `load_fixed_prefix`, and `const META` (stripped on SBF).
///
/// On docs.rs, [`blubber::example_generated`](https://docs.rs/blubber/0.5.0/blubber/example_generated/index.html)
/// shows the full `#[blubber::account]` expansion for `Queue`. See the
/// [guide](https://github.com/moshthepitt/blubber/blob/v0.5.0/docs/guide.md#define-a-schema).
///
/// # Generated account API
///
/// The [example expansion](https://docs.rs/blubber/0.5.0/blubber/example_generated/index.html) uses
/// a concrete `#[blubber::account]` with two public fields, `authority: Address` and
/// `values: List<u64>`.
///
/// ## Types and traits
///
/// | Generated item | Purpose |
/// | --- | --- |
/// | [`Schema`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#impl-Schema-for-Queue) | Defines the wire layout (`Layout::Flat`) and codecs. |
/// | [`RootSchema`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#impl-RootSchema-for-Queue) | Supplies the certified flat layout table for a concrete root. |
/// | [`AccountSchema`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#impl-AccountSchema-for-Queue) | Supplies account identity, `FIXED_PREFIX_LEN` and `MIN_ACCOUNT_LEN`. |
/// | [`Queue`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html) | Schema marker and account entry points (`#[blubber::account]`). |
/// | [`QueueInit`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.QueueInit.html) | Borrowed initialiser with one field per schema field. |
/// | [`QueueRef`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.QueueRef.html) | Copyable `View`-backed reader over borrowed bytes. |
/// | [`QueueOwned`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.QueueOwned.html) | Independent owned mirror under `alloc`. |
/// | `QueueView` / `QueueEdit` / `QueueFixedMut` / `QueueVarEdit` | Split-borrow view and mutable editor types (generated by `#[blubber::account]`). |
///
/// ## Identity and sizing
///
/// | Generated item | Purpose |
/// | --- | --- |
/// | [`Queue::DISCRIMINATOR`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#associatedconstant.DISCRIMINATOR) | Eight-byte account identity. |
/// | [`Queue::NAMESPACE`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#associatedconstant.NAMESPACE) | Namespace used for account identity. |
/// | [`Queue::SEMANTIC_EPOCH`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#associatedconstant.SEMANTIC_EPOCH) | Application version used for account identity. |
/// | [`Queue::WIRE_DESCRIPTOR_BYTES`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#associatedconstant.WIRE_DESCRIPTOR_BYTES) | Canonical wire descriptor. |
/// | [`Queue::MIN_ACCOUNT_LEN`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#associatedconstant.MIN_ACCOUNT_LEN) | Minimum encoded size including the header. |
/// | [`Queue::FIXED_PREFIX_LEN`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#associatedconstant.FIXED_PREFIX_LEN) | Byte length of the header plus all fixed-width fields. |
/// | [`Queue::space`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#method.space) | Add spare capacity to the minimum size. |
/// | [`Queue::encoded_len_of`](https://docs.rs/blubber/0.5.0/blubber/example_generated/struct.Queue.html#method.encoded_len_of) | Measure and validate a specific initialiser. |
///
/// ## Direct `&mut [u8]` slice entry points (`#[blubber::account]`)
///
/// | Generated item | Purpose |
/// | --- | --- |
/// | `Queue::init(&mut [u8], QueueInit)` | Write an initialiser into zero-identity account bytes. |
/// | `Queue::read(&[u8])` | Validate the complete format 1 account and open `QueueView`. |
/// | `Queue::read_unchecked(&[u8])` | Check the 12-byte header and minimum length (`used_len == MIN_ACCOUNT_LEN` on all-fixed accounts) and open `QueueView`. |
/// | `Queue::edit(&mut [u8], \|q\| ...)` | Validate the complete format 1 account and run a closure on `QueueEdit`. |
/// | `Queue::edit_unchecked(&mut [u8], \|q\| ...)` | Check the 12-byte header and minimum length (`used_len == MIN_ACCOUNT_LEN` on all-fixed accounts) and run a closure on `QueueEdit`. |
///
/// ## Pinocchio runtime helpers (with `pinocchio`)
///
/// Use the closure adapter in `blubber::pinocchio` (`create`, `read`, `edit`,
/// `read_unchecked`, `edit_unchecked`, `migrate_prefix`, `migrate`, `trim`, `close`)
/// with `Grow::{None, Spare}` and `Payer::{Prepaid, Signer, Pda}`.
///
/// ## View and editor methods (`QueueView` / `QueueEdit`)
///
/// - Fixed-prefix fields where every byte pattern is valid (integers, `Address`, `[u16; 4]`) get direct getters with no `Result` (`q.authority()`).
/// - Constrained fixed fields (`bool`, `f32`, `f64`, `FixedOption`, fixed enums) and all variable fields (`q.values()`) return `Result`.
/// - `split_fixed_mut()` and `split_mut()` return disjoint mutable fixed cells and a variable-region editor.
/// - Mutable variable accessors (`q.values()`) route every resize or shift through `blubber_core::splice`, never lock a handle after a failed edit, and never mutate in `Drop`.
/// - Outside `target_os = "solana"`, `#[blubber::account]` emits `const META` unconditionally; under `alloc`, it also generates `QueueOwned` (`OwnedSchema`) and enables `blubber::meta::export_schema_json`.
#[proc_macro_attribute]
pub fn schema(
    attributes: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    library_path()
        .and_then(|library| {
            let input: proc_macro2::TokenStream = input.into();
            schema::expand(attributes.into(), input, &library)
        })
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Defines a top-level format 1 Blubber account with split-borrow `&[u8]` / `&mut [u8]`
/// `init`, `read`, `read_unchecked`, `edit`, `edit_unchecked` entry points and off-chain
/// `const META` (stripped on SBF).
#[proc_macro_attribute]
pub fn account(
    attributes: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    library_path()
        .and_then(|library| {
            let input: proc_macro2::TokenStream = input.into();
            v05::expand_account(attributes.into(), input, &library)
        })
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Defines a nested format 1 Blubber record (struct or `#[repr(u8)]` enum).
#[proc_macro_attribute]
pub fn record(
    attributes: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    library_path()
        .and_then(|library| {
            let input: proc_macro2::TokenStream = input.into();
            v05::expand_record(attributes.into(), input, &library)
        })
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
