//! Account identity wire descriptors (`WireDescriptor` tags 1..=15) and
//! compile-time SHA-256 account discriminator derivation.

use sha2_const_stable::Sha256;

/// Blubber wire format version word included in identity derivation.
pub const WIRE_VERSION: u32 = 2;

/// Domain separation prefix for SHA-256 account discriminator derivation.
pub const IDENTITY_DOMAIN: &[u8] = b"blubber\0schema\0v2\0";

/// Optional encoding rule (Tag 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OptionRule {
    /// Variable-width optional (`Option<T>`).
    Variable = 1,
    /// Fixed-width zero-padded optional (`FixedOption<T>`).
    Fixed = 2,
}

/// Enum encoding rule (Tag 11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EnumRule {
    /// Variable-width tagged enum.
    Variable = 1,
    /// Fixed-width tagged enum with equal payload widths across variants.
    EqualFixed = 2,
    /// Fixed-width zero-padded tagged enum with unequal payload widths.
    PaddedFixed = 3,
}

/// One declaration-ordered field inside [`WireDescriptor::Struct`].
#[derive(Clone, Copy, Debug)]
pub struct StructFieldDesc {
    /// Rust field identifier (for off-chain schema JSON export; not hashed).
    pub name: &'static str,
    /// Wire field name hashed into account identity (defaults to `name`).
    pub wire_name: &'static str,
    /// Field wire descriptor.
    pub desc: &'static WireDescriptor,
}

/// One explicitly tagged variant inside [`WireDescriptor::Enum`], in ascending tag order.
#[derive(Clone, Copy, Debug)]
pub struct EnumVariantDesc {
    /// Rust variant identifier (for off-chain schema JSON export; not hashed).
    pub name: &'static str,
    /// Wire variant name hashed into account identity (defaults to `name`).
    pub wire_name: &'static str,
    /// Explicit wire discriminant tag byte (`0..=255`).
    pub tag: u8,
    /// Payload wire descriptor, or `None` for a unit variant.
    pub payload: Option<&'static WireDescriptor>,
}

macro_rules! impl_desc_ctors {
    ($($wd:ty),*) => {$(
        impl StructFieldDesc {
            /// Constructs a field descriptor whose `wire_name` equals `name`.
            pub const fn new(name: &'static str, desc: &'static $wd) -> Self { Self::with_wire_name(name, name, desc) }
            /// Constructs a field descriptor with an explicit `wire_name` override.
            pub const fn with_wire_name(name: &'static str, wire_name: &'static str, desc: &'static $wd) -> Self { Self { name, wire_name, desc } }
        }
        impl EnumVariantDesc {
            /// Constructs a unit variant descriptor whose `wire_name` equals `name`.
            pub const fn unit(name: &'static str, tag: u8) -> Self { Self::with_wire_name(name, name, tag, None) }
            /// Constructs a payload-bearing variant descriptor whose `wire_name` equals `name`.
            pub const fn with_payload(name: &'static str, tag: u8, payload: &'static $wd) -> Self { Self::with_wire_name(name, name, tag, Some(payload)) }
            /// Constructs a variant descriptor with an explicit `wire_name` override.
            pub const fn with_wire_name(name: &'static str, wire_name: &'static str, tag: u8, payload: Option<&'static $wd>) -> Self { Self { name, wire_name, tag, payload } }
        }
    )*};
}
impl_desc_ctors!(WireDescriptor);

/// Canonical account identity wire descriptor tree (tags `1..=15`, zero gaps, no `Raw(N)`).
#[derive(Clone, Copy, Debug)]
pub enum WireDescriptor {
    /// Tag 1: little-endian unsigned integer (`1 | 2 | 4 | 8 | 16` bytes).
    Unsigned(u8),
    /// Tag 2: little-endian two's-complement signed integer (`1 | 2 | 4 | 8 | 16` bytes).
    Signed(u8),
    /// Tag 3: single byte restricted to `0` or `1`.
    Bool,
    /// Tag 4: dedicated 32-byte Solana account address.
    Address,
    /// Tag 5: parent-delimited UTF-8 string.
    Str,
    /// Tag 6: variable (`Option<T>`) or fixed zero-padded (`FixedOption<T>`) optional.
    Option {
        /// Selects variable vs fixed-width option rule.
        rule: OptionRule,
        /// Inner value descriptor.
        child: &'static WireDescriptor,
    },
    /// Tag 7: unified list (`List<T>`: flat when `elem` is fixed, chunked `B = 32` when variable).
    List {
        /// Element wire descriptor.
        elem: &'static WireDescriptor,
    },
    /// Tag 8: unified sorted map (`Map<K, V>`: flat when both `key` and `val` are fixed, chunked `B = 32` otherwise).
    Map {
        /// Recursive key wire descriptor (fixed keys or `Str`).
        key: &'static WireDescriptor,
        /// Value wire descriptor.
        val: &'static WireDescriptor,
    },
    /// Tag 9: declaration-ordered struct with packed fixed prefix and optional variable tail.
    Struct {
        /// Rust struct name (for off-chain export; not hashed).
        name: &'static str,
        /// Exact byte width of the packed fixed prefix.
        fixed_bytes: u32,
        /// Fields in declaration order.
        fields: &'static [StructFieldDesc],
    },
    /// Tag 10: domain-separated fixed/key newtype (`#[blubber::newtype(repr = T)]`).
    Newtype {
        /// Stable wire name hashed into account identity.
        wire_name: &'static str,
        /// Semantic epoch for this newtype domain.
        epoch: u32,
        /// Underlying fixed representation descriptor.
        repr: &'static WireDescriptor,
    },
    /// Tag 11: explicitly tagged `#[repr(u8)]` enum with variants in ascending tag order.
    Enum {
        /// Rust enum name (for off-chain export; not hashed).
        name: &'static str,
        /// Selects variable, equal-fixed, or zero-padded fixed enum rule.
        rule: EnumRule,
        /// Variants in strictly ascending tag order.
        variants: &'static [EnumVariantDesc],
    },
    /// Tag 12: homogeneous fixed-width array `[T; N]` (`len >= 1`).
    Array {
        /// Number of elements (`>= 1`).
        len: u32,
        /// Element wire descriptor (positive fixed width).
        elem: &'static WireDescriptor,
    },
    /// Tag 13: 4-byte IEEE-754 binary32 little-endian float with canonical NaN `0x7fc0_0000`.
    F32,
    /// Tag 14: 8-byte IEEE-754 binary64 little-endian float with canonical NaN `0x7ff8_0000_0000_0000`.
    F64,
    /// Tag 15: unified sorted set (`Set<K>`: flat when `key` is fixed, chunked `B = 32` when `Str`).
    Set {
        /// Recursive key wire descriptor (fixed keys or `Str`).
        key: &'static WireDescriptor,
    },
}

/// Compile-time metadata for off-chain schema JSON export (stripped on Solana SBF).
#[cfg(not(target_os = "solana"))]
#[derive(Clone, Copy, Debug)]
pub struct AccountExport {
    /// Rust struct name.
    pub name: &'static str,
    /// Stable application namespace.
    pub namespace: &'static str,
    /// Application semantic epoch included in account identity derivation.
    pub semantic_epoch: u32,
    /// Explicit discriminator override, if declared via `discriminator = [...]`.
    pub discriminator_override: Option<[u8; 8]>,
    /// Pre-computed 8-byte account discriminator.
    pub discriminator: [u8; 8],
    /// Byte length of the packed fixed prefix, excluding the 16-byte account header.
    pub fixed_prefix_len: u32,
    /// Minimum valid account length in bytes (`16 + MIN_SIZE`).
    pub min_account_len: u32,
    /// Maximum nesting depth of this account schema.
    pub depth: u8,
    /// Rust doc-comment lines on the account struct.
    pub docs: &'static [&'static str],
    /// Root [`WireDescriptor::Struct`] for this account.
    pub descriptor: &'static WireDescriptor,
}

const fn add_len(a: usize, b: usize) -> usize {
    match a.checked_add(b) {
        Some(n) if n <= u32::MAX as usize => n,
        _ => panic!("canonical wire descriptor exceeds u32"),
    }
}

const fn lp_str_len(s: &str) -> usize {
    assert!(
        !s.is_empty(),
        "Blubber wire_name / namespace must be nonempty"
    );
    add_len(4, s.len())
}

const fn req_pos(d: &WireDescriptor) -> u32 {
    match d.fixed_width() {
        Some(w) if w > 0 => w,
        _ => panic!("expected positive fixed width"),
    }
}

/// Single canonical Tag 1..=15 wire encoder shared by `encoded_len`, `hash_into`, and `encode_vec`.
macro_rules! emit_wire_node {
    ($desc:expr, $b:ident => $e:expr, $s:ident => $lp:expr, $c:ident => $ch:expr) => {{
        use WireDescriptor as W;
        macro_rules! e { ($v:expr) => {{ let $b: &[u8] = $v; $e; }}; }
        macro_rules! lp { ($v:expr) => {{ let $s: &str = $v; $lp; }}; }
        macro_rules! ch { ($v:expr) => {{ let $c: &W = $v; $ch; }}; }
        match $desc {
            W::Unsigned(w) => e!(&[1, *w]),
            W::Signed(w) => e!(&[2, *w]),
            W::Bool => e!(&[3]),
            W::Address => e!(&[4]),
            W::Str => e!(&[5]),
            W::Option { rule, child } => { e!(&[6, *rule as u8]); ch!(child); }
            W::List { elem } => { e!(&[7]); ch!(elem); }
            W::Map { key, val } => { e!(&[8]); ch!(key); ch!(val); }
            W::Struct { fixed_bytes, fields, .. } => {
                e!(&[9]); e!(&fixed_bytes.to_le_bytes()); e!(&(fields.len() as u16).to_le_bytes());
                let (mut off, mut ord, mut i) = (0u32, 0u32, 0usize);
                while i < fields.len() {
                    let f = fields[i];
                    if let Some(w) = f.desc.fixed_width() { e!(&[0]); e!(&off.to_le_bytes()); off += w; }
                    else { e!(&[1]); e!(&ord.to_le_bytes()); ord += 1; }
                    lp!(f.wire_name); ch!(f.desc); i += 1;
                }
            }
            W::Newtype { wire_name, epoch, repr } => { e!(&[10]); lp!(wire_name); e!(&epoch.to_le_bytes()); ch!(repr); }
            W::Enum { rule, variants, .. } => {
                e!(&[11, *rule as u8]); e!(&(variants.len() as u16).to_le_bytes());
                let mut i = 0usize;
                while i < variants.len() {
                    assert!(i == 0 || variants[i - 1].tag < variants[i].tag, "Enum tags must be ascending");
                    let v = variants[i];
                    e!(&[v.tag]); lp!(v.wire_name); e!(&[v.payload.is_some() as u8]);
                    if let Some(c) = v.payload { ch!(c); }
                    i += 1;
                }
            }
            W::Array { len, elem } => { e!(&[12]); e!(&len.to_le_bytes()); ch!(elem); }
            W::F32 => e!(&[13]),
            W::F64 => e!(&[14]),
            W::Set { key } => { e!(&[15]); ch!(key); }
        }
    }};
}

const fn struct_width(fixed_bytes: u32, fields: &[StructFieldDesc]) -> Option<u32> {
    assert!(
        !fields.is_empty() && fields.len() <= u16::MAX as usize,
        "bad struct fields"
    );
    let (mut sum, mut all_fixed, mut i) = (0usize, true, 0);
    while i < fields.len() {
        match fields[i].desc.fixed_width() {
            Some(w) => sum = add_len(sum, w as usize),
            None => all_fixed = false,
        }
        i += 1;
    }
    assert!(sum == fixed_bytes as usize, "Struct fixed_bytes mismatch");
    if !all_fixed {
        return None;
    }
    assert!(sum > 0, "Fixed struct must have positive width");
    Some(fixed_bytes)
}

const fn enum_width(rule: EnumRule, variants: &[EnumVariantDesc]) -> Option<u32> {
    assert!(
        !variants.is_empty() && variants.len() <= 256,
        "bad enum variants"
    );
    if matches!(rule, EnumRule::Variable) {
        return None;
    }
    let (mut lo, mut hi, mut i) = (u32::MAX, 0u32, 0);
    while i < variants.len() {
        let w = match variants[i].payload {
            Some(c) => req_pos(c),
            None => 0,
        };
        if w < lo {
            lo = w;
        }
        if w > hi {
            hi = w;
        }
        i += 1;
    }
    let ok = match rule {
        EnumRule::EqualFixed => lo == hi,
        EnumRule::PaddedFixed => lo < hi,
        EnumRule::Variable => true,
    };
    assert!(ok, "enum variant widths violate EnumRule");
    Some(add_len(1, hi as usize) as u32)
}

impl WireDescriptor {
    /// Returns the fixed encoded byte width, or `None` for a variable-width descriptor.
    pub const fn fixed_width(&self) -> Option<u32> {
        match self {
            Self::Unsigned(w) | Self::Signed(w) => {
                assert!(matches!(*w, 1 | 2 | 4 | 8 | 16), "invalid integer width");
                Some(*w as u32)
            }
            Self::Bool => Some(1),
            Self::Address => Some(32),
            Self::F32 => Some(4),
            Self::F64 => Some(8),
            Self::Str
            | Self::List { .. }
            | Self::Map { .. }
            | Self::Set { .. }
            | Self::Option {
                rule: OptionRule::Variable,
                ..
            } => None,
            Self::Option {
                rule: OptionRule::Fixed,
                child,
            } => Some(add_len(1, req_pos(child) as usize) as u32),
            Self::Array { len, elem } => {
                assert!(*len >= 1, "Array length must be >= 1");
                match len.checked_mul(req_pos(elem)) {
                    Some(t) => Some(t),
                    None => panic!("Array width overflows u32"),
                }
            }
            Self::Newtype {
                wire_name, repr, ..
            } => {
                assert!(!wire_name.is_empty(), "Newtype wire_name must be nonempty");
                Some(req_pos(repr))
            }
            Self::Struct {
                fixed_bytes,
                fields,
                ..
            } => struct_width(*fixed_bytes, fields),
            Self::Enum { rule, variants, .. } => enum_width(*rule, variants),
        }
    }

    /// Computes the maximum root-to-leaf descriptor nesting depth (for compile-time cross-checks).
    pub const fn depth(&self) -> u8 {
        let mut best = 0u8;
        emit_wire_node!(self, _b => {}, _s => {}, c => { let d = c.depth(); if d > best { best = d; } });
        best.saturating_add(1)
    }

    /// Exact canonical account identity byte length of this descriptor node (with compile-time checks).
    pub const fn encoded_len(&self) -> usize {
        let _ = self.fixed_width();
        let mut n = 0usize;
        emit_wire_node!(self, b => n = add_len(n, b.len()), s => n = add_len(n, lp_str_len(s)), c => n = add_len(n, add_len(4, c.encoded_len())));
        n
    }

    /// Streams the canonical account identity bytes of this descriptor into a `const` SHA-256 hasher.
    pub const fn hash_into(&self, mut h: Sha256) -> Sha256 {
        let _ = self.encoded_len();
        emit_wire_node!(self, b => h = h.update(b), s => h = hash_lp(h, s), c => h = c.hash_into(h.update(&(c.encoded_len() as u32).to_le_bytes())));
        h
    }

    /// Materializes the canonical account identity descriptor bytes into a `Vec<u8>`.
    #[cfg(feature = "alloc")]
    pub fn encode_vec(&self) -> alloc::vec::Vec<u8> {
        fn go(d: &WireDescriptor, out: &mut alloc::vec::Vec<u8>) {
            emit_wire_node!(d, b => out.extend_from_slice(b), s => { out.extend_from_slice(&(s.len() as u32).to_le_bytes()); out.extend_from_slice(s.as_bytes()); }, c => { out.extend_from_slice(&(c.encoded_len() as u32).to_le_bytes()); go(c, out); });
        }
        let mut out = alloc::vec::Vec::with_capacity(self.encoded_len());
        go(self, &mut out);
        out
    }
}

const fn hash_lp(h: Sha256, s: &str) -> Sha256 {
    h.update(&(add_len(0, s.len()) as u32).to_le_bytes())
        .update(s.as_bytes())
}

/// Compile-time assertion rejecting `[0x00; 8]` (uninitialized) and `[0xFF; 8]` (tombstone).
pub const fn assert_valid_discriminator(disc: [u8; 8]) {
    let v = u64::from_le_bytes(disc);
    assert!(v != 0, "all-zero discriminator [0x00; 8] is reserved");
    assert!(
        v != u64::MAX,
        "all-0xFF discriminator [0xFF; 8] is reserved"
    );
}

/// Computes the 8-byte SHA-256 account discriminator at compile time.
pub const fn account_discriminator(ns: &str, epoch: u32, desc: &WireDescriptor) -> [u8; 8] {
    assert!(!ns.is_empty(), "account namespace must be nonempty");
    let h = Sha256::new()
        .update(IDENTITY_DOMAIN)
        .update(&WIRE_VERSION.to_le_bytes());
    let h = hash_lp(h, ns)
        .update(&epoch.to_le_bytes())
        .update(&(desc.encoded_len() as u32).to_le_bytes());
    let d = desc.hash_into(h).finalize();
    let disc = [d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]];
    assert_valid_discriminator(disc);
    disc
}

/// Materializes the complete account identity SHA-256 preimage bytes for testing and off-chain tools.
#[cfg(feature = "alloc")]
pub fn identity_preimage_vec(ns: &str, epoch: u32, desc: &WireDescriptor) -> alloc::vec::Vec<u8> {
    let db = desc.encode_vec();
    let mut out = alloc::vec::Vec::with_capacity(IDENTITY_DOMAIN.len() + 16 + ns.len() + db.len());
    let (v, nl, ep, dl) = (
        WIRE_VERSION.to_le_bytes(),
        (ns.len() as u32).to_le_bytes(),
        epoch.to_le_bytes(),
        (db.len() as u32).to_le_bytes(),
    );
    for p in [IDENTITY_DOMAIN, &v, &nl, ns.as_bytes(), &ep, &dl, &db] {
        out.extend_from_slice(p);
    }
    out
}

const fn str_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Compile-time structural wire-format equality between two [`WireDescriptor`] trees.
pub const fn wire_desc_eq(a: &WireDescriptor, b: &WireDescriptor) -> bool {
    match (a, b) {
        (WireDescriptor::Unsigned(x), WireDescriptor::Unsigned(y))
        | (WireDescriptor::Signed(x), WireDescriptor::Signed(y)) => *x == *y,
        (WireDescriptor::Bool, WireDescriptor::Bool)
        | (WireDescriptor::Address, WireDescriptor::Address)
        | (WireDescriptor::Str, WireDescriptor::Str)
        | (WireDescriptor::F32, WireDescriptor::F32)
        | (WireDescriptor::F64, WireDescriptor::F64) => true,
        (
            WireDescriptor::Option {
                rule: ra,
                child: ca,
            },
            WireDescriptor::Option {
                rule: rb,
                child: cb,
            },
        ) => (*ra as u8) == (*rb as u8) && wire_desc_eq(ca, cb),
        (WireDescriptor::List { elem: ea }, WireDescriptor::List { elem: eb }) => {
            wire_desc_eq(ea, eb)
        }
        (WireDescriptor::Map { key: ka, val: va }, WireDescriptor::Map { key: kb, val: vb }) => {
            wire_desc_eq(ka, kb) && wire_desc_eq(va, vb)
        }
        (WireDescriptor::Set { key: ka }, WireDescriptor::Set { key: kb }) => wire_desc_eq(ka, kb),
        (
            WireDescriptor::Array { len: la, elem: ea },
            WireDescriptor::Array { len: lb, elem: eb },
        ) => *la == *lb && wire_desc_eq(ea, eb),
        (
            WireDescriptor::Newtype {
                wire_name: na,
                epoch: ea,
                repr: ra,
            },
            WireDescriptor::Newtype {
                wire_name: nb,
                epoch: eb,
                repr: rb,
            },
        ) => str_eq(na, nb) && *ea == *eb && wire_desc_eq(ra, rb),
        (
            WireDescriptor::Struct {
                fixed_bytes: fa,
                fields: fs_a,
                ..
            },
            WireDescriptor::Struct {
                fixed_bytes: fb,
                fields: fs_b,
                ..
            },
        ) => {
            if *fa != *fb || fs_a.len() != fs_b.len() {
                return false;
            }
            let mut i = 0;
            while i < fs_a.len() {
                if !wire_desc_eq(fs_a[i].desc, fs_b[i].desc) {
                    return false;
                }
                i += 1;
            }
            true
        }
        (
            WireDescriptor::Enum {
                rule: ra,
                variants: va,
                ..
            },
            WireDescriptor::Enum {
                rule: rb,
                variants: vb,
                ..
            },
        ) => {
            if (*ra as u8) != (*rb as u8) || va.len() != vb.len() {
                return false;
            }
            let mut i = 0;
            while i < va.len() {
                if va[i].tag != vb[i].tag {
                    return false;
                }
                match (va[i].payload, vb[i].payload) {
                    (None, None) => {}
                    (Some(pa), Some(pb)) => {
                        if !wire_desc_eq(pa, pb) {
                            return false;
                        }
                    }
                    _ => return false,
                }
                i += 1;
            }
            true
        }
        _ => false,
    }
}

/// Compile-time check that two struct [`WireDescriptor`]s have identical ordered variable-field tails
/// (used by [`crate::transform::migrate`] to prevent tail misinterpretation across migrations).
pub const fn wire_var_tail_eq(a: &WireDescriptor, b: &WireDescriptor) -> bool {
    if a.fixed_width().is_some() && b.fixed_width().is_some() {
        return true;
    }
    let (WireDescriptor::Struct { fields: fa, .. }, WireDescriptor::Struct { fields: fb, .. }) =
        (a, b)
    else {
        return false;
    };
    let (mut ia, mut ib) = (0usize, 0usize);
    loop {
        while ia < fa.len() && fa[ia].desc.fixed_width().is_some() {
            ia += 1;
        }
        while ib < fb.len() && fb[ib].desc.fixed_width().is_some() {
            ib += 1;
        }
        if ia == fa.len() && ib == fb.len() {
            return true;
        }
        if ia == fa.len() || ib == fb.len() {
            return false;
        }
        if !wire_desc_eq(fa[ia].desc, fb[ib].desc) {
            return false;
        }
        ia += 1;
        ib += 1;
    }
}

/// Returns `true` if `desc` contains any chunked variable collection (`List`/`Map`/`Set` with
/// variable elements/keys/values), used to compute `Account::CHUNK_OVERHEAD`.
pub const fn wire_has_chunked(desc: &WireDescriptor) -> bool {
    match desc {
        WireDescriptor::List { elem } => elem.fixed_width().is_none() || wire_has_chunked(elem),
        WireDescriptor::Map { key, val } => {
            key.fixed_width().is_none() || val.fixed_width().is_none() || wire_has_chunked(val)
        }
        WireDescriptor::Set { key } => key.fixed_width().is_none(),
        WireDescriptor::Option { child, .. } => wire_has_chunked(child),
        WireDescriptor::Struct { fields, .. } => {
            let mut i = 0;
            while i < fields.len() {
                if wire_has_chunked(fields[i].desc) {
                    return true;
                }
                i += 1;
            }
            false
        }
        WireDescriptor::Enum { variants, .. } => {
            let mut i = 0;
            while i < variants.len() {
                if let Some(p) = variants[i].payload {
                    if wire_has_chunked(p) {
                        return true;
                    }
                }
                i += 1;
            }
            false
        }
        _ => false,
    }
}
