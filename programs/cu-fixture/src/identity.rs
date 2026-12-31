//! Identity v2 vectors shared by host and SBF fixtures.
#![forbid(unsafe_code)]

use blubber::identity::WireDescriptor;
use blubber::prelude::*;

/// Source-independent Identity v2 vector exported as ordinary constant data.
pub struct Vector {
    /// Human-readable vector name.
    pub name: &'static str,
    /// 8-byte Identity v2 discriminator.
    pub discriminator: [u8; 8],
    /// Account namespace.
    pub namespace: &'static str,
    /// Semantic epoch.
    pub semantic_epoch: u32,
    /// Canonical Identity v2 wire descriptor.
    pub descriptor: &'static WireDescriptor,
    /// Byte length of canonical wire descriptor bytes.
    pub desc_len: u32,
    /// Fixed prefix length in bytes.
    pub fixed_prefix_len: u32,
    /// Minimum valid account length in bytes.
    pub min_account_len: u32,
    /// Schema nesting depth.
    pub depth: u8,
}

impl Vector {
    /// Encodes this vector's deterministic 21-byte fingerprint `[disc:8][desc_len:4][fixed:4][min:4][depth:1]`.
    pub fn fingerprint(&self) -> [u8; 21] {
        let mut out = [0u8; 21];
        out[0..8].copy_from_slice(&self.discriminator);
        out[8..12].copy_from_slice(&self.desc_len.to_le_bytes());
        out[12..16].copy_from_slice(&self.fixed_prefix_len.to_le_bytes());
        out[16..20].copy_from_slice(&self.min_account_len.to_le_bytes());
        out[20] = self.depth;
        out
    }
}

/// Default namespace and epoch remain source compatible.
#[blubber::account]
pub struct DefaultState {
    /// Scalar value.
    pub value: u64,
}

macro_rules! state {
    ($module:ident, $($field:ident : $ty:ty),+ $(,)?) => {
        mod $module {
            #[allow(unused_imports)]
            use super::*;
            #[blubber::account(namespace = "test:state")]
            pub struct State { $(pub $field: $ty),+ }
        }
    };
}
state!(unsigned, value: u64);
state!(signed, value: i64);
state!(boolean, value: bool);
state!(byte, value: u8);
state!(raw, value: [u8; 8]);
state!(first, text: Str, value: u64, flag: bool);
state!(second, value: u64, text: Str, flag: bool);
state!(unsigned_key, values: Map<u16, Str>);
state!(signed_key, values: Map<i16, Str>);
state!(bool_key, values: Map<bool, u8>);
state!(raw_key, values: Map<[u8; 2], Str>);
state!(nested, values: List<Option<Str>>);

/// Same wire name and namespace after a Rust field rename.
#[blubber::account(namespace = "test:state")]
pub struct Renamed {
    /// Wire name matches `unsigned::State::value`.
    #[blubber(wire_name = "value")]
    pub other_name: u64,
}
/// Same wire bytes with a new semantic interpretation.
#[blubber::account(namespace = "test:state", semantic_epoch = 1)]
pub struct Epoch {
    /// Scalar value.
    pub value: u64,
}
/// UTF-8 namespaces use byte counts, including embedded nulls.
#[blubber::account(namespace = "ledger:λ\0v1", semantic_epoch = 4294967295)]
pub struct Unicode {
    /// Scalar value.
    pub value: u64,
}
/// Explicit overrides preserve legacy identities independently of the layout hash.
#[blubber::account(discriminator = [1, 2, 3, 4, 5, 6, 7, 255])]
pub struct Override {
    /// Signed scalar value.
    pub value: i64,
}
/// Native padding never enters a fixed codec descriptor.
#[blubber::record(fixed)]
#[derive(Clone, Copy)]
pub struct Padded {
    /// Checked boolean byte.
    pub flag: bool,
    /// Packed integer without native alignment.
    pub value: u64,
}
/// Variable record with identical packed fields.
#[blubber::record]
pub struct Packed {
    /// Checked boolean byte.
    pub flag: bool,
    /// Packed integer.
    pub value: u64,
}
/// Generic fixed record preserves the resolved child's descriptor.
#[blubber::record(fixed)]
#[derive(Clone, Copy)]
pub struct Generic<T> {
    /// Inner value.
    pub value: T,
}
/// Domain-separated newtype (Tag 10).
#[blubber::newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DomainId(pub u64);

/// Renamed scalar aliases have identical descriptors.
pub type Count = u64;
state!(alias, value: Count);
state!(padded, value: Padded);
state!(packed, value: Packed);
state!(generic, value: Generic<u64>);
state!(bytes, value: List<u8>);
state!(list_str, value: List<Str>);
state!(map_str, value: Map<Str, u64>);
state!(set_addr, value: Set<Address>);
state!(set_str, value: Set<Str>);
state!(newtype_id, value: DomainId);
state!(pubkey, value: Address);
state!(array, value: [u8; 32]);
state!(f32_scalar, value: f32);
state!(f64_scalar, value: f64);

/// Number of pinned Identity v2 vectors.
pub const COUNT: usize = 31;

fn of<T: Account>(name: &'static str) -> Vector {
    Vector {
        name,
        discriminator: T::DISCRIMINATOR,
        namespace: T::NAMESPACE,
        semantic_epoch: T::SEMANTIC_EPOCH,
        descriptor: T::WIRE_DESCRIPTOR,
        desc_len: T::WIRE_DESCRIPTOR.encoded_len() as u32,
        fixed_prefix_len: T::FIXED_PREFIX_LEN as u32,
        min_account_len: T::MIN_ACCOUNT_LEN,
        depth: T::DEPTH,
    }
}

/// Selects an exact Identity v2 vector without runtime hashing.
pub fn vector(index: usize) -> Option<Vector> {
    Some(match index {
        0 => of::<DefaultState>("default"),
        1 => of::<unsigned::State>("unsigned"),
        2 => of::<signed::State>("signed"),
        3 => of::<boolean::State>("bool"),
        4 => of::<byte::State>("byte"),
        5 => of::<raw::State>("raw"),
        6 => of::<first::State>("first"),
        7 => of::<second::State>("second"),
        8 => of::<unsigned_key::State>("unsigned_key"),
        9 => of::<signed_key::State>("signed_key"),
        10 => of::<bool_key::State>("bool_key"),
        11 => of::<raw_key::State>("raw_key"),
        12 => of::<nested::State>("nested"),
        13 => of::<Renamed>("renamed"),
        14 => of::<Epoch>("epoch"),
        15 => of::<Unicode>("unicode"),
        16 => of::<Override>("override"),
        17 => of::<alias::State>("alias"),
        18 => of::<padded::State>("padded"),
        19 => of::<packed::State>("packed"),
        20 => of::<generic::State>("generic"),
        21 => of::<bytes::State>("bytes"),
        22 => of::<list_str::State>("list_str"),
        23 => of::<map_str::State>("map_str"),
        24 => of::<set_addr::State>("set_addr"),
        25 => of::<set_str::State>("set_str"),
        26 => of::<newtype_id::State>("newtype_id"),
        27 => of::<pubkey::State>("pubkey"),
        28 => of::<array::State>("array"),
        29 => of::<f32_scalar::State>("f32"),
        30 => of::<f64_scalar::State>("f64"),
        _ => return None,
    })
}
