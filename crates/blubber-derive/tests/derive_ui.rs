//! Compile consumers for `#[blubber::account]`, `#[blubber::record]`, and `#[blubber::newtype]`
//! under renamed dependencies, `#![no_std]`, `#![forbid(unsafe_code)]`, and `#![deny(warnings, missing_docs)]`.

#![forbid(unsafe_code)]

#[path = "support/consumer.rs"]
mod consumer;
use consumer::{repo_root, Consumer};

#[test]
fn macros_compile_under_renamed_dependency_and_reject_invalid_inputs() {
    let root = repo_root(env!("CARGO_MANIFEST_DIR"));
    let consumer = Consumer::new(
        root,
        "derive-ui",
        format!(
            "[package]\nname = \"blubber-derive-fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\
             [workspace]\n\
             [lints.rust]\nunexpected_cfgs = {{ level = \"warn\", check-cfg = [\"cfg(verus_only)\"] }}\n\
             [dependencies]\nwire = {{ package = \"blubber\", path = {:?} }}\n",
            root.join("crates/blubber")
        ),
        None,
    );
    let header =
        "#![no_std]\n#![forbid(unsafe_code)]\n#![deny(warnings, missing_docs)]\n//! Fixture.\n";

    let valid = format!(
        "{header}
        /// Order identifier.
        #[wire::newtype(repr = u64, epoch = 1)]
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub struct OrderId(pub u64);

        /// Fixed struct.
        #[wire::record(fixed)]
        #[derive(Clone, Copy)]
        pub struct Point {{
            /// X coordinate.
            pub x: u64,
            /// Y coordinate.
            pub y: u64,
        }}

        /// Padded fixed enum.
        #[wire::record(fixed, padded)]
        #[derive(Clone, Copy)]
        #[repr(u8)]
        pub enum Tag {{
            /// Empty variant.
            Empty = 0,
            /// Value variant.
            Val(u32) = 1,
        }}

        /// Nested variable struct.
        #[wire::record]
        pub struct Note {{
            /// Identifier.
            pub id: OrderId,
            /// Body text.
            pub body: wire::Str,
        }}

        /// Top-level account.
        #[wire::account(namespace = \"ui.test\", semantic_epoch = 1)]
        pub struct Vault {{
            /// Owner address.
            pub owner: wire::Address,
            /// Point value.
            pub pos: Point,
            /// Tag value.
            pub tag: Tag,
            /// Notes list.
            pub notes: wire::List<Note>,
        }}

        /// Typed instruction enum gated for Verus compatibility.
        #[cfg(not(verus_only))]
        #[wire::record]
        #[repr(u8)]
        pub enum ProgramIx {{
            /// Unit variant.
            Close = 0,
            /// Single payload.
            SetNote(Note) = 1,
            /// Multi-field struct variant.
            Update {{
                /// New body.
                body: wire::Str,
                /// New point.
                pos: Point,
            }} = 2,
        }}
        "
    );
    consumer.check_source("valid_renamed_no_std", "src/lib.rs", &valid, None, &[]);

    let cases = [
        (
            "padded_without_fixed",
            "#[wire::record(padded)]\n#[repr(u8)]\npub enum Bad { A = 0 }",
            Some("`padded` requires `fixed`"),
        ),
        (
            "padded_struct",
            "#[wire::record(fixed, padded)]\npub struct Bad { pub a: u8 }",
            Some("`padded` is only valid on fixed enums"),
        ),
        (
            "account_on_enum",
            "#[wire::account]\n#[repr(u8)]\npub enum Bad { A = 0 }",
            Some("`#[blubber::account]` requires a named struct"),
        ),
        (
            "newtype_generic",
            "#[wire::newtype]\npub struct Bad<T>(pub T);",
            Some("`#[blubber::newtype]` cannot be generic"),
        ),
        (
            "newtype_removed_key_attr",
            "#[wire::newtype(key)]\npub struct Bad(pub u64);",
            Some("expected `repr`, `epoch`, `wire_name`, `no_key`, or `verus`"),
        ),
        (
            "record_verus_requires_fixed",
            "#[wire::record(verus)]\npub struct Bad { pub a: u8 }",
            Some("`verus` on `#[blubber::record]` requires `fixed`"),
        ),
        (
            "record_verus_enum_rejected",
            "#[wire::record(fixed, verus)]\n#[repr(u8)]\npub enum Bad { A = 0 }",
            Some("`verus` is only supported on `#[blubber::record(fixed, verus)]` structs"),
        ),
        (
            "reserved_disc",
            "#[wire::account(discriminator = [0, 0, 0, 0, 0, 0, 0, 0])]\npub struct Bad { pub x: u8 }",
            Some("[0;8]/[0xFF;8] reserved"),
        ),
        (
            "var_enum_reserved_kind_field",
            "#[wire::record]\n#[repr(u8)]\npub enum Bad { A { __kind: u8 } = 0 }",
            Some("cannot be named `__kind`"),
        ),
        (
            "fixed_enum_reserved_kind_field",
            "#[wire::record(fixed)]\n#[derive(Clone, Copy)]\n#[repr(u8)]\npub enum Bad { A { __kind: u8 } = 0 }",
            Some("cannot be named `__kind`"),
        ),
    ];
    for (name, body, expected) in cases {
        let src = format!("{header}{body}\n");
        consumer.check_source(name, "src/lib.rs", &src, expected, &[]);
    }
}
