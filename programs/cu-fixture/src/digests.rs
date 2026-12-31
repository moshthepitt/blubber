//! Canonical Identity v2 WireDescriptor digests, read dynamically on host and SBF.
use blubber::identity::WireDescriptor;
use blubber::prelude::*;

#[allow(dead_code)]
#[path = "../../blubber-demo/src/state.rs"]
mod demo;

#[blubber::record(fixed)]
#[derive(Clone, Copy)]
struct Packed {
    byte: u8,
    word: u64,
    flag: bool,
    tail: u16,
}

#[blubber::record]
struct Sentinels {
    before: [u8; 257],
    text: Str,
    packed: Packed,
    after: u32,
}

#[blubber::newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DigestId(pub u64);

/// Number of concrete representative Wire v2 schemas in this build.
pub const fn count() -> usize {
    10
}

/// Representative Wire v2 descriptors checked identically on host and SBF.
pub fn table(index: usize) -> Option<(&'static str, &'static WireDescriptor)> {
    Some(match index {
        0 => ("demo", <demo::MyAccount as Schema>::WIRE_DESCRIPTOR),
        1 => ("sentinels", <Sentinels as Schema>::WIRE_DESCRIPTOR),
        2 => ("list_fixed", <List<Packed> as Schema>::WIRE_DESCRIPTOR),
        3 => ("list_str", <List<Str> as Schema>::WIRE_DESCRIPTOR),
        4 => (
            "map_addr_u64",
            <Map<Address, u64> as Schema>::WIRE_DESCRIPTOR,
        ),
        5 => ("map_str_str", <Map<Str, Str> as Schema>::WIRE_DESCRIPTOR),
        6 => ("set_newtype", <Set<DigestId> as Schema>::WIRE_DESCRIPTOR),
        7 => ("set_str", <Set<Str> as Schema>::WIRE_DESCRIPTOR),
        8 => (
            "depth8",
            <List<List<List<List<List<List<List<u64>>>>>>> as Schema>::WIRE_DESCRIPTOR,
        ),
        9 => (
            "depth16",
            <List<
                List<
                    List<
                        List<List<List<List<List<List<List<List<List<List<List<List<u64>>>>>>>>>>>>,
                    >,
                >,
            > as Schema>::WIRE_DESCRIPTOR,
        ),
        _ => return None,
    })
}

fn mix(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash = (*hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
}

fn mix_str(hash: &mut u64, s: &str) {
    mix(hash, &(s.len() as u32).to_le_bytes());
    mix(hash, s.as_bytes());
}

fn hash_desc(hash: &mut u64, desc: &WireDescriptor) {
    match core::hint::black_box(desc) {
        WireDescriptor::Unsigned(w) => mix(hash, &[1, *w]),
        WireDescriptor::Signed(w) => mix(hash, &[2, *w]),
        WireDescriptor::Bool => mix(hash, &[3]),
        WireDescriptor::Address => mix(hash, &[4]),
        WireDescriptor::Str => mix(hash, &[5]),
        WireDescriptor::Option { rule, child } => {
            mix(hash, &[6, *rule as u8]);
            hash_desc(hash, child);
        }
        WireDescriptor::List { elem } => {
            mix(hash, &[7]);
            hash_desc(hash, elem);
        }
        WireDescriptor::Map { key, val } => {
            mix(hash, &[8]);
            hash_desc(hash, key);
            hash_desc(hash, val);
        }
        WireDescriptor::Struct {
            fixed_bytes,
            fields,
            ..
        } => {
            mix(hash, &[9]);
            mix(hash, &fixed_bytes.to_le_bytes());
            mix(hash, &(fields.len() as u16).to_le_bytes());
            for f in *fields {
                mix_str(hash, f.wire_name);
                hash_desc(hash, f.desc);
            }
        }
        WireDescriptor::Newtype {
            wire_name,
            epoch,
            repr,
        } => {
            mix(hash, &[10]);
            mix_str(hash, wire_name);
            mix(hash, &epoch.to_le_bytes());
            hash_desc(hash, repr);
        }
        WireDescriptor::Enum { rule, variants, .. } => {
            mix(hash, &[11, *rule as u8]);
            mix(hash, &(variants.len() as u16).to_le_bytes());
            for v in *variants {
                mix(hash, &[v.tag]);
                mix_str(hash, v.wire_name);
                mix(hash, &[u8::from(v.payload.is_some())]);
                if let Some(p) = v.payload {
                    hash_desc(hash, p);
                }
            }
        }
        WireDescriptor::Array { len, elem } => {
            mix(hash, &[12]);
            mix(hash, &len.to_le_bytes());
            hash_desc(hash, elem);
        }
        WireDescriptor::F32 => mix(hash, &[13]),
        WireDescriptor::F64 => mix(hash, &[14]),
        WireDescriptor::Set { key } => {
            mix(hash, &[15]);
            hash_desc(hash, key);
        }
    }
}

/// Hashes canonical `WireDescriptor` fields dynamically across host and SBF.
/// The input seed prevents constant folding.
pub fn digest(desc: &WireDescriptor, seed: u8) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ u64::from(seed);
    hash_desc(&mut hash, desc);
    hash
}
