//! Integration tests for Blubber sealed codecs, Rust 1.89 `ReadMode`/`PodFixed` dispatch,
//! `Schema`, single `Account` trait, Identity (`WireDescriptor` tags 1–15),
//! and pre-resolved Schema IR v3 JSON export.

use blubber::codecs::{
    Combine, CombinedMode, Constrained, Pod, PodFixed, CANONICAL_F32_NAN_BITS,
    CANONICAL_F64_NAN_BITS,
};
use blubber::identity::{
    assert_valid_discriminator, EnumRule, EnumVariantDesc, OptionRule, StructFieldDesc,
    WireDescriptor,
};
use blubber::{
    __private, account_discriminator, Account, Address, Error, ErrorKind, Fixed, FixedKey,
    FixedMut, FixedOption, Key, Kind, List, Map, Result, Schema, Set, Str,
};
use blubber_core::envelope;

// ============================================================================
// 1. Sealed Fixed, Blanket PodFixed, Type-Alias-Safe ReadMode & Combine
// ============================================================================

fn assert_pod_fixed<T: PodFixed>() {}
fn assert_constrained_fixed<T: Fixed<Mode = Constrained>>() {}
fn assert_key<K: Key>() {}
fn assert_fixed_key<K: FixedKey>() {}

type Lamports = u64;
type Flag = bool;
type Key32 = [u8; 32];
type MaybeAmt = FixedOption<u64>;

#[test]
fn pod_vs_constrained_primitives_arrays_and_type_aliases() {
    assert_pod_fixed::<u8>();
    assert_pod_fixed::<u16>();
    assert_pod_fixed::<u32>();
    assert_pod_fixed::<u64>();
    assert_pod_fixed::<u128>();
    assert_pod_fixed::<i8>();
    assert_pod_fixed::<i16>();
    assert_pod_fixed::<i32>();
    assert_pod_fixed::<i64>();
    assert_pod_fixed::<i128>();
    assert_pod_fixed::<Address>();
    assert_pod_fixed::<[u8; 32]>();
    assert_pod_fixed::<[u64; 4]>();
    assert_pod_fixed::<[Address; 2]>();
    assert_pod_fixed::<[[u16; 3]; 2]>();
    assert_pod_fixed::<Lamports>();
    assert_pod_fixed::<Key32>();

    assert_constrained_fixed::<bool>();
    assert_constrained_fixed::<f32>();
    assert_constrained_fixed::<f64>();
    assert_constrained_fixed::<FixedOption<u64>>();
    assert_constrained_fixed::<FixedOption<bool>>();
    assert_constrained_fixed::<[bool; 4]>();
    assert_constrained_fixed::<[f32; 2]>();
    assert_constrained_fixed::<[FixedOption<u16>; 2]>();
    assert_constrained_fixed::<Flag>();
    assert_constrained_fixed::<MaybeAmt>();

    // Type-alias-safe Fixed::read_exact dispatch: Pod returns T directly, Constrained returns Result<T>.
    let mut raw = [0u8; 64];
    42_000u64.encode_into(&mut raw[0..8]);
    true.encode_into(&mut raw[8..9]);
    FixedOption::some(77u64).encode_into(&mut raw[9..18]);
    let key_bytes = [0xABu8; 32];
    key_bytes.encode_into(&mut raw[18..50]);

    let lamports: u64 = <Lamports as Fixed>::read_exact(&raw[0..8]);
    assert_eq!(lamports, 42_000);
    let k32: [u8; 32] = <Key32 as Fixed>::read_exact(&raw[18..50]);
    assert_eq!(k32, key_bytes);
    let flag: Result<bool> = <Flag as Fixed>::read_exact(&raw[8..9]);
    assert_eq!(flag, Ok(true));
    let maybe: Result<FixedOption<u64>> = <MaybeAmt as Fixed>::read_exact(&raw[9..18]);
    assert_eq!(maybe, Ok(FixedOption::some(77)));

    // Corrupt constrained bytes -> exact errors, zero panics.
    raw[8] = 2;
    assert_eq!(
        <Flag as Fixed>::read_exact(&raw[8..9]),
        Err(Error::new(ErrorKind::InvalidBool, 0))
    );
    raw[9..18].fill(0);
    raw[12] = 1; // nonzero padding at payload byte 2 -> rebased offset 3
    assert_eq!(
        <MaybeAmt as Fixed>::read_exact(&raw[9..18]),
        Err(Error::new(ErrorKind::InvalidPadding, 3))
    );
}

#[test]
fn combine_mode_monoid_and_constrained_validation() {
    // Pod + Pod = Pod (infallible)
    let sum: u64 = <Pod as Combine<Pod>>::combine_with(|| 10u64, || 32u64, |a, b| a + b);
    assert_eq!(sum, 42);
    let _: CombinedMode<Pod, Pod> = Pod;
    let _: CombinedMode<Pod, Constrained> = Constrained;
    let _: CombinedMode<Constrained, Pod> = Constrained;
    let _: CombinedMode<Constrained, Constrained> = Constrained;

    let r1: Result<u64> =
        <Pod as Combine<Constrained>>::combine_with(|| 5u64, || Ok(7u64), |a, b| a + b);
    assert_eq!(r1, Ok(12));
    let r2: Result<u64> = <Constrained as Combine<Pod>>::combine_with(
        || Err(Error::new(ErrorKind::InvalidBool, 0)),
        || 7u64,
        |a: u64, b| a + b,
    );
    assert_eq!(r2, Err(Error::new(ErrorKind::InvalidBool, 0)));

    // Canonical NaN enforcement for f32 / f64.
    let mut b4 = [0u8; 4];
    f32::from_bits(0x7fc0_1234).encode_into(&mut b4);
    assert_eq!(u32::from_exact_bytes(&b4), CANONICAL_F32_NAN_BITS);
    assert!(f32::decode(&b4).unwrap().is_nan());
    assert_eq!(
        f32::decode(&0x7fc0_0001u32.to_le_bytes()),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );

    let mut b8 = [0u8; 8];
    f64::from_bits(0x7ff8_0000_0000_0005).encode_into(&mut b8);
    assert_eq!(u64::from_exact_bytes(&b8), CANONICAL_F64_NAN_BITS);
    assert!(f64::decode(&b8).unwrap().is_nan());
    assert_eq!(
        f64::decode(&0x7ff8_0000_0000_0001u64.to_le_bytes()),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );

    // Constrained array error rebasing.
    let bad_bools = [0u8, 1u8, 9u8, 0u8];
    assert_eq!(
        <[bool; 4] as Fixed>::read_exact(&bad_bools),
        Err(Error::new(ErrorKind::InvalidBool, 2))
    );
    assert_eq!(
        <[bool; 4] as Fixed>::decode(&bad_bools),
        Err(Error::new(ErrorKind::InvalidBool, 2))
    );
    assert_eq!(
        <[bool; 4] as Fixed>::decode(&[0, 1]),
        Err(Error::new(ErrorKind::Truncated, 2))
    );
    assert_eq!(
        <[bool; 4] as Fixed>::decode(&[0, 1, 0, 1, 0]),
        Err(Error::new(ErrorKind::InvalidBoundary, 4))
    );

    // FixedMut handle works for Pod and Constrained without panics.
    let mut cell_bytes = [0u8; 8];
    let mut cell = FixedMut::<u64>::new(&mut cell_bytes).unwrap();
    cell.set(999);
    let val: u64 = cell.rb().get();
    assert_eq!(val, 999);
    assert_eq!(cell.get_checked(), Ok(999));
}

#[test]
fn sealed_keys_fixed_and_variable_str_canonical_order() {
    assert_fixed_key::<u8>();
    assert_fixed_key::<u64>();
    assert_fixed_key::<i64>();
    assert_fixed_key::<bool>();
    assert_fixed_key::<Address>();
    assert_fixed_key::<[u8; 32]>();
    assert_fixed_key::<[i32; 2]>();
    assert_key::<Str>();

    // Signed integer key order matches Rust Ord across negative, zero, and positive values.
    let vals = [i64::MIN, -1000, -1, 0, 1, 1000, i64::MAX];
    let mut prev = [0u8; 8];
    for (idx, &v) in vals.iter().enumerate() {
        let mut cur = [0u8; 8];
        <i64 as Key>::encode_key_into(&v, &mut cur).unwrap();
        assert_eq!(<i64 as Key>::decode_key(&cur), Ok(v));
        if idx > 0 {
            assert!(prev < cur, "canonical key bytes must preserve i64 Ord");
        }
        prev = cur;
    }

    // Composite fixed array key [i32; 2] preserves lexicographic Ord.
    let pairs = [[-5i32, 10], [-5, 11], [0, -1], [0, 0], [1, i32::MIN]];
    let mut prev_pair = [0u8; 8];
    for (idx, &p) in pairs.iter().enumerate() {
        let mut cur = [0u8; 8];
        <[i32; 2] as Key>::encode_key_into(&p, &mut cur).unwrap();
        assert_eq!(<[i32; 2] as Key>::validate_key(&cur), Ok(()));
        assert_eq!(<[i32; 2] as Key>::decode_key(&cur), Ok(p));
        if idx > 0 {
            assert!(prev_pair < cur);
        }
        prev_pair = cur;
    }

    // Variable Str key (and non-Str keys reject default decode_str_trusted with InvalidSchema).
    assert_eq!(<Str as Key>::FIXED_SIZE, None);
    assert_eq!(
        <u64 as Key>::decode_str_trusted(""),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    const { assert!(<Str as Key>::IS_UTF8) };
    assert_eq!(<Str as Key>::encoded_key_len("solana-λ"), Ok(9));
    let mut sbuf = [0u8; 9];
    <Str as Key>::encode_key_into("solana-λ", &mut sbuf).unwrap();
    assert_eq!(<Str as Key>::validate_key(&sbuf), Ok(()));
    assert_eq!(<Str as Key>::decode_key(&sbuf), Ok("solana-λ"));
    assert_eq!(
        <Str as Key>::validate_key(&[b'a', 0xff]),
        Err(Error::new(ErrorKind::InvalidUtf8, 1))
    );

    // Schema for Str and Option<T>.
    let opt_init: Option<&str> = Some("hello");
    assert_eq!(<Option<Str> as Schema>::measure(&opt_init), Ok(6));
    let mut obuf = [0u8; 6];
    <Option<Str> as Schema>::encode(&opt_init, &mut obuf).unwrap();
    assert_eq!(<Option<Str> as Schema>::validate(&obuf), Ok(()));
    assert_eq!(
        <Option<Str> as Schema>::open_ref(&obuf, 16),
        Ok(Some("hello"))
    );
    assert_eq!(
        <Option<Str> as Schema>::open_ref(&[0, 99], 16),
        Err(Error::new(ErrorKind::InvalidBoundary, 17))
    );
}

// ============================================================================
// 2. Identity v2: Zero Collisions, wire_name Hashing & Override, Preimage Match
// ============================================================================

#[test]
fn identity_v2_zero_collisions_and_wire_name_semantics() {
    // Address vs [u8; 32] vs [u64; 4] vs [u32; 8] — all 32 bytes wide, all distinct descriptors!
    const D_ADDR: [u8; 8] = account_discriminator("ns", 1, <Address as Fixed>::WIRE_DESCRIPTOR);
    const D_U8_32: [u8; 8] = account_discriminator("ns", 1, <[u8; 32] as Fixed>::WIRE_DESCRIPTOR);
    const D_U64_4: [u8; 8] = account_discriminator("ns", 1, <[u64; 4] as Fixed>::WIRE_DESCRIPTOR);
    const D_U32_8: [u8; 8] = account_discriminator("ns", 1, <[u32; 8] as Fixed>::WIRE_DESCRIPTOR);
    let thirty_two_byte_discs = [D_ADDR, D_U8_32, D_U64_4, D_U32_8];
    for i in 0..thirty_two_byte_discs.len() {
        for j in (i + 1)..thirty_two_byte_discs.len() {
            assert_ne!(thirty_two_byte_discs[i], thirty_two_byte_discs[j]);
        }
    }

    // Map<Address, u64> vs Map<[u8; 32], u64>, plus Str keys, Sets, and Lists.
    const D_M_ADDR: [u8; 8] = account_discriminator("ns", 1, Map::<Address, u64>::WIRE_DESCRIPTOR);
    const D_M_RAW32: [u8; 8] =
        account_discriminator("ns", 1, Map::<[u8; 32], u64>::WIRE_DESCRIPTOR);
    const D_M_STR: [u8; 8] = account_discriminator("ns", 1, Map::<Str, u64>::WIRE_DESCRIPTOR);
    const D_M_STR_STR: [u8; 8] = account_discriminator("ns", 1, Map::<Str, Str>::WIRE_DESCRIPTOR);
    const D_S_STR: [u8; 8] = account_discriminator("ns", 1, Set::<Str>::WIRE_DESCRIPTOR);
    const D_S_ADDR: [u8; 8] = account_discriminator("ns", 1, Set::<Address>::WIRE_DESCRIPTOR);
    const D_L_STR: [u8; 8] = account_discriminator("ns", 1, List::<Str>::WIRE_DESCRIPTOR);
    const D_L_U64: [u8; 8] = account_discriminator("ns", 1, List::<u64>::WIRE_DESCRIPTOR);
    let col_discs = [
        D_M_ADDR,
        D_M_RAW32,
        D_M_STR,
        D_M_STR_STR,
        D_S_STR,
        D_S_ADDR,
        D_L_STR,
        D_L_U64,
    ];
    for i in 0..col_discs.len() {
        for j in (i + 1)..col_discs.len() {
            assert_ne!(col_discs[i], col_discs[j]);
        }
    }

    // Swapped struct field wire_names produce distinct discriminators; #[wire_name] override preserves identity.
    const BOOK_A: WireDescriptor = WireDescriptor::Struct {
        name: "Book",
        fixed_bytes: 16,
        fields: &[
            StructFieldDesc::new("bid_price", <u64 as Fixed>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("ask_price", <u64 as Fixed>::WIRE_DESCRIPTOR),
        ],
    };
    const BOOK_SWAPPED: WireDescriptor = WireDescriptor::Struct {
        name: "Book",
        fixed_bytes: 16,
        fields: &[
            StructFieldDesc::new("ask_price", <u64 as Fixed>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("bid_price", <u64 as Fixed>::WIRE_DESCRIPTOR),
        ],
    };
    const BOOK_REFACTORED_OVERRIDE: WireDescriptor = WireDescriptor::Struct {
        name: "OrderBookRenamed",
        fixed_bytes: 16,
        fields: &[
            StructFieldDesc::with_wire_name(
                "best_bid",
                "bid_price",
                <u64 as Fixed>::WIRE_DESCRIPTOR,
            ),
            StructFieldDesc::with_wire_name(
                "best_ask",
                "ask_price",
                <u64 as Fixed>::WIRE_DESCRIPTOR,
            ),
        ],
    };
    let da = account_discriminator("dex:Book", 1, &BOOK_A);
    let ds = account_discriminator("dex:Book", 1, &BOOK_SWAPPED);
    let dr = account_discriminator("dex:Book", 1, &BOOK_REFACTORED_OVERRIDE);
    assert_ne!(
        da, ds,
        "swapping struct field wire_names must change discriminator"
    );
    assert_eq!(
        da, dr,
        "wire_name override must preserve exact discriminator across Rust renames"
    );

    // Swapped enum variant wire_names produce distinct discriminators; #[wire_name] override preserves identity.
    const SIDE_A: WireDescriptor = WireDescriptor::Enum {
        name: "Side",
        rule: EnumRule::EqualFixed,
        variants: &[
            EnumVariantDesc::unit("Buy", 0),
            EnumVariantDesc::unit("Sell", 1),
        ],
    };
    const SIDE_SWAPPED: WireDescriptor = WireDescriptor::Enum {
        name: "Side",
        rule: EnumRule::EqualFixed,
        variants: &[
            EnumVariantDesc::unit("Sell", 0),
            EnumVariantDesc::unit("Buy", 1),
        ],
    };
    const SIDE_OVERRIDE: WireDescriptor = WireDescriptor::Enum {
        name: "OrderSideRenamed",
        rule: EnumRule::EqualFixed,
        variants: &[
            EnumVariantDesc::with_wire_name("Bid", "Buy", 0, None),
            EnumVariantDesc::with_wire_name("Ask", "Sell", 1, None),
        ],
    };
    assert_ne!(
        account_discriminator("dex:Side", 1, &SIDE_A),
        account_discriminator("dex:Side", 1, &SIDE_SWAPPED)
    );
    assert_eq!(
        account_discriminator("dex:Side", 1, &SIDE_A),
        account_discriminator("dex:Side", 1, &SIDE_OVERRIDE)
    );

    // Newtype domain separation.
    const ORDER_ID: WireDescriptor = WireDescriptor::Newtype {
        wire_name: "OrderId",
        epoch: 1,
        repr: <u64 as Fixed>::WIRE_DESCRIPTOR,
    };
    const USER_ID: WireDescriptor = WireDescriptor::Newtype {
        wire_name: "UserId",
        epoch: 1,
        repr: <u64 as Fixed>::WIRE_DESCRIPTOR,
    };
    assert_ne!(
        account_discriminator("ns", 1, &ORDER_ID),
        account_discriminator("ns", 1, <u64 as Fixed>::WIRE_DESCRIPTOR)
    );
    assert_ne!(
        account_discriminator("ns", 1, &ORDER_ID),
        account_discriminator("ns", 1, &USER_ID)
    );
}

#[cfg(feature = "alloc")]
#[test]
fn streaming_const_sha256_matches_materialized_preimage_across_all_15_tags() {
    use blubber::{MAX_DEPTH, WIRE_VERSION};
    use sha2::{Digest, Sha256};

    const ORDER_ID: WireDescriptor = WireDescriptor::Newtype {
        wire_name: "OrderId",
        epoch: 1,
        repr: <u64 as Fixed>::WIRE_DESCRIPTOR,
    };
    const INNER_FIXED: WireDescriptor = WireDescriptor::Struct {
        name: "Tick",
        fixed_bytes: 17,
        fields: &[
            StructFieldDesc::new("price", <u64 as Fixed>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("delta", <i32 as Fixed>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("active", <bool as Fixed>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("weight", <f32 as Fixed>::WIRE_DESCRIPTOR),
        ],
    };
    const STATUS: WireDescriptor = WireDescriptor::Enum {
        name: "Status",
        rule: EnumRule::Variable,
        variants: &[
            EnumVariantDesc::unit("Open", 0),
            EnumVariantDesc::with_payload("Memo", 1, <Str as Schema>::WIRE_DESCRIPTOR),
        ],
    };
    const ALL_TAGS: WireDescriptor = WireDescriptor::Struct {
        name: "AllTags",
        fixed_bytes: 108,
        fields: &[
            StructFieldDesc::new("owner", <Address as Fixed>::WIRE_DESCRIPTOR), // 32
            StructFieldDesc::new("ratio", <f64 as Fixed>::WIRE_DESCRIPTOR),     // 8
            StructFieldDesc::new(
                "opt_id",
                &WireDescriptor::Option {
                    // 9
                    rule: OptionRule::Fixed,
                    child: &ORDER_ID,
                },
            ),
            StructFieldDesc::new(
                "ticks",
                &WireDescriptor::Array {
                    // 34
                    len: 2,
                    elem: &INNER_FIXED,
                },
            ),
            StructFieldDesc::new("tag_u8", <u8 as Fixed>::WIRE_DESCRIPTOR), // 1
            StructFieldDesc::new("tag_i16", <i16 as Fixed>::WIRE_DESCRIPTOR), // 2
            StructFieldDesc::new("pad_u64", <u64 as Fixed>::WIRE_DESCRIPTOR), // 8
            StructFieldDesc::new("pad_i64", <i64 as Fixed>::WIRE_DESCRIPTOR), // 8
            StructFieldDesc::new("pad_f32", <f32 as Fixed>::WIRE_DESCRIPTOR), // 4
            StructFieldDesc::new("pad_u16", <u16 as Fixed>::WIRE_DESCRIPTOR), // 2 -> sum 108
            StructFieldDesc::new("title", <Str as Schema>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("maybe_note", <Option<Str> as Schema>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("chunks", List::<Str>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("str_map", Map::<Str, u64>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("str_set", Set::<Str>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("status", &STATUS),
        ],
    };

    assert_eq!(ALL_TAGS.fixed_width(), None);
    assert!(ALL_TAGS.depth() <= MAX_DEPTH as u8);
    let const_disc = account_discriminator("app:AllTags", 3, &ALL_TAGS);
    let preimage = blubber::identity::identity_preimage_vec("app:AllTags", 3, &ALL_TAGS);
    assert!(preimage.starts_with(b"blubber\0schema\0v2\0"));
    assert_eq!(&preimage[18..22], &WIRE_VERSION.to_le_bytes());

    let digest = Sha256::digest(&preimage);
    assert_eq!(&const_disc[..], &digest[..8]);
}

#[test]
#[should_panic(expected = "all-zero discriminator")]
fn rejects_all_zero_discriminator() {
    assert_valid_discriminator([0u8; 8]);
}

#[test]
#[should_panic(expected = "all-0xFF discriminator")]
fn rejects_tombstone_discriminator() {
    assert_valid_discriminator([0xFFu8; 8]);
}

#[test]
fn accepts_non_reserved_discriminator() {
    assert_valid_discriminator([0x01, 0, 0, 0, 0, 0, 0, 0]);
    assert_valid_discriminator([0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
}

// ============================================================================
// 3. Single Account Trait Backed by 16-Byte Envelope v2 (Downstream Coherence Test)
// ============================================================================

struct CounterAccount;

#[derive(Copy, Clone)]
struct CounterRef<'a> {
    bytes: &'a [u8],
}

impl<'a> CounterRef<'a> {
    fn count(&self) -> u64 {
        <u64 as Fixed>::read_exact(&self.bytes[0..8])
    }
    fn active(&self) -> Result<bool> {
        <bool as Fixed>::read_exact(&self.bytes[8..9])
    }
}

struct CounterMut<'a> {
    bytes: &'a mut [u8],
}

impl<'a> CounterMut<'a> {
    fn set_count(&mut self, value: u64) {
        value.encode_into(&mut self.bytes[16..24]);
    }
}

const COUNTER_DESC: WireDescriptor = WireDescriptor::Struct {
    name: "CounterAccount",
    fixed_bytes: 9,
    fields: &[
        StructFieldDesc::new("count", <u64 as Fixed>::WIRE_DESCRIPTOR),
        StructFieldDesc::new("active", <bool as Fixed>::WIRE_DESCRIPTOR),
    ],
};

impl blubber::__private::MacroSealed for CounterAccount {}
impl Schema for CounterAccount {
    const KIND: Kind = Kind::Fixed;
    const FIXED_SIZE: Option<u32> = Some(9);
    const MIN_SIZE: u32 = 9;
    const DEPTH: u8 = COUNTER_DESC.depth();
    const WIRE_DESCRIPTOR: &'static WireDescriptor = &COUNTER_DESC;
    type Init<'a> = (u64, bool);
    type Ref<'a> = CounterRef<'a>;
    type Mut<'a> = CounterMut<'a>;

    fn validate(bytes: &[u8]) -> Result<()> {
        if bytes.len() != 9 {
            return Err(Error::new(ErrorKind::UsedLength, 0));
        }
        let _ = bool::decode(&bytes[8..9]).map_err(|e| e.rebase(8))?;
        Ok(())
    }

    fn measure(_init: &(u64, bool)) -> Result<u32> {
        Ok(9)
    }

    fn encode(init: &(u64, bool), dst: &mut [u8]) -> Result<()> {
        if dst.len() != 9 {
            return Err(Error::new(ErrorKind::Capacity, 0));
        }
        init.0.encode_into(&mut dst[0..8]);
        init.1.encode_into(&mut dst[8..9]);
        Ok(())
    }

    fn open_ref<'a>(bytes: &'a [u8], _base: u32) -> Result<CounterRef<'a>> {
        Ok(CounterRef { bytes })
    }
}

impl Account for CounterAccount {
    type Prefix = (u64, bool);
    const DISCRIMINATOR: [u8; 8] = account_discriminator("test:Counter", 1, &COUNTER_DESC);
    const NAMESPACE: &'static str = "test:Counter";
    const SEMANTIC_EPOCH: u32 = 1;
    const FIXED_PREFIX_LEN: usize = 9;
    const MIN_ACCOUNT_LEN: u32 = 16 + 9;
    #[cfg(not(target_os = "solana"))]
    const EXPORT: blubber::AccountExport = blubber::AccountExport {
        name: "CounterAccount",
        namespace: Self::NAMESPACE,
        semantic_epoch: Self::SEMANTIC_EPOCH,
        discriminator_override: None,
        discriminator: Self::DISCRIMINATOR,
        fixed_prefix_len: 9,
        min_account_len: Self::MIN_ACCOUNT_LEN,
        depth: Self::DEPTH,
        docs: &["Simple test counter account."],
        descriptor: &COUNTER_DESC,
    };

    fn open_mut<'a>(
        bytes: &'a mut [u8],
        _used_len: &'a mut u32,
        _seal: __private::Seal,
    ) -> Result<CounterMut<'a>> {
        Ok(CounterMut { bytes })
    }

    fn read_prefix(fixed_bytes: &[u8]) -> Result<(u64, bool)> {
        Ok((
            u64::decode(&fixed_bytes[0..8])?,
            bool::decode(&fixed_bytes[8..9])?,
        ))
    }

    fn write_prefix(prefix: &(u64, bool), dst: &mut [u8]) -> Result<()> {
        prefix.0.encode_into(&mut dst[0..8]);
        prefix.1.encode_into(&mut dst[8..9]);
        Ok(())
    }
}

#[test]
fn single_account_trait_header_lifecycle() {
    let mut buf = [0u8; 25];
    let used = CounterAccount::init(&mut buf, (100, true)).unwrap();
    assert_eq!(used, 25);
    assert_eq!(&buf[0..8], &CounterAccount::DISCRIMINATOR);
    assert_eq!(buf[12], envelope::WIRE_VERSION);
    assert_eq!(buf[13], 0);
    assert_eq!(u16::from_le_bytes([buf[14], buf[15]]), 0);

    // Double init rejected without modifying bytes.
    let snap = buf;
    assert_eq!(
        CounterAccount::init(&mut buf, (200, false)),
        Err(Error::new(ErrorKind::AlreadyInitialized, 0))
    );
    assert_eq!(buf, snap);

    // Safe lazy open and full verify both succeed.
    let r = CounterAccount::open(&buf).unwrap();
    assert_eq!(r.count(), 100);
    assert_eq!(r.active(), Ok(true));
    assert_eq!(CounterAccount::verify(&buf), Ok(()));

    // Edit mutates in place and bumps edit_gen.
    CounterAccount::edit(&mut buf, |mut m| {
        m.set_count(555);
        Ok(())
    })
    .unwrap();
    assert_eq!(CounterAccount::open(&buf).unwrap().count(), 555);
    assert_eq!(u16::from_le_bytes([buf[14], buf[15]]), 1);

    // CPI lock blocks open/edit until cleared.
    envelope::set_cpi_lock(&mut buf, &CounterAccount::DISCRIMINATOR, 25, true).unwrap();
    assert_eq!(
        CounterAccount::open(&buf).err(),
        Some(Error::new(ErrorKind::CpiLocked, 13))
    );
    envelope::clear_cpi_lock(&mut buf, &CounterAccount::DISCRIMINATOR).unwrap();

    // Corrupted bool detected by verify with exact rebased offset (16 + 8 = 24).
    buf[24] = 9;
    assert_eq!(
        CounterAccount::verify(&buf),
        Err(Error::new(ErrorKind::InvalidBool, 24))
    );
    buf[24] = 1;

    // Tombstone closes account permanently.
    envelope::write_tombstone(&mut buf).unwrap();
    assert_eq!(
        CounterAccount::open(&buf).err(),
        Some(Error::new(ErrorKind::Closed, 0))
    );
    assert_eq!(
        CounterAccount::init(&mut buf, (1, true)),
        Err(Error::new(ErrorKind::Closed, 0))
    );
}

// ============================================================================
// 4. Schema IR v2 JSON Export (Including Array.elem & Map.key Recursive Traversal)
// ============================================================================

#[cfg(feature = "alloc")]
#[test]
fn schema_ir_v3_json_export_collects_array_elem_and_map_key_types() {
    use blubber::{export_schema_json, format_hex, AccountExport, MAX_DEPTH, SCHEMA_IR_VERSION};
    use serde_json::Value;

    const MY_FIXED_STRUCT: WireDescriptor = WireDescriptor::Struct {
        name: "MyFixedStruct",
        fixed_bytes: 16,
        fields: &[
            StructFieldDesc::new("price", <u64 as Fixed>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("qty", <u64 as Fixed>::WIRE_DESCRIPTOR),
        ],
    };
    const ORDER_ID: WireDescriptor = WireDescriptor::Newtype {
        wire_name: "OrderId",
        epoch: 1,
        repr: <u64 as Fixed>::WIRE_DESCRIPTOR,
    };
    const ORDER_STATE: WireDescriptor = WireDescriptor::Enum {
        name: "OrderState",
        rule: EnumRule::Variable,
        variants: &[
            EnumVariantDesc::unit("Active", 0),
            EnumVariantDesc::with_wire_name(
                "Cancelled",
                "Canceled",
                1,
                Some(<Str as Schema>::WIRE_DESCRIPTOR),
            ),
        ],
    };
    const MARKET_DESC: WireDescriptor = WireDescriptor::Struct {
        name: "Market",
        fixed_bytes: 64,
        fields: &[
            StructFieldDesc::with_wire_name(
                "admin",
                "authority",
                <Address as Fixed>::WIRE_DESCRIPTOR,
            ),
            StructFieldDesc::new(
                "levels",
                &WireDescriptor::Array {
                    len: 2,
                    elem: &MY_FIXED_STRUCT,
                },
            ),
            StructFieldDesc::new("str_scores", Map::<Str, u64>::WIRE_DESCRIPTOR),
            StructFieldDesc::new(
                "orders",
                &WireDescriptor::Map {
                    key: &ORDER_ID,
                    val: &ORDER_STATE,
                },
            ),
            StructFieldDesc::new("notes", List::<Str>::WIRE_DESCRIPTOR),
            StructFieldDesc::new("tags", Set::<Str>::WIRE_DESCRIPTOR),
        ],
    };

    const MARKET_DISC: [u8; 8] = account_discriminator("dex:Market", 2, &MARKET_DESC);
    let market = AccountExport {
        name: "Market",
        namespace: "dex:Market",
        semantic_epoch: 2,
        discriminator_override: None,
        discriminator: MARKET_DISC,
        fixed_prefix_len: 64,
        min_account_len: 16 + 64 + 12 + 16,
        depth: MARKET_DESC.depth(),
        docs: &["Order book market state."],
        descriptor: &MARKET_DESC,
    };

    let json_text = export_schema_json(&[market]).unwrap();
    let doc: Value = serde_json::from_str(&json_text).expect("valid Schema IR v3 JSON");

    assert_eq!(doc["version"], SCHEMA_IR_VERSION);
    assert_eq!(doc["version"], 3);
    assert_eq!(doc["max_depth"], MAX_DEPTH);

    // Collected named types must include MyFixedStruct (via Array.elem), OrderId (via Map.key),
    // and OrderState (via Map.val) — none dropped!
    let type_names: Vec<&str> = doc["types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        type_names.contains(&"MyFixedStruct"),
        "Array.elem struct must be collected, got: {type_names:?}"
    );
    assert!(
        type_names.contains(&"OrderId"),
        "Map.key newtype must be collected, got: {type_names:?}"
    );
    assert!(
        type_names.contains(&"OrderState"),
        "Map.val enum must be collected, got: {type_names:?}"
    );

    let acct = &doc["accounts"][0];
    assert_eq!(acct["name"], "Market");
    assert_eq!(acct["namespace"], "dex:Market");
    assert_eq!(acct["semantic_epoch"], 2);
    assert_eq!(acct["discriminator_hex"], format_hex(&MARKET_DISC));
    assert_eq!(acct["fixed_prefix_len"], 64);
    assert_eq!(acct["min_account_len"], 16 + 64 + 12 + 16);
    assert_eq!(acct["depth"], MARKET_DESC.depth());

    let fields = acct["fields"].as_array().unwrap();
    assert_eq!(fields[0]["name"], "admin");
    assert_eq!(fields[0]["wire_name"], "authority");
    assert_eq!(fields[0]["fixed_offset"], 0);
    assert_eq!(fields[0]["ty"]["kind"], "address");

    // Nested [MyFixedStruct; 2] uses "array" (NO "Raw"/"bytes") referencing MyFixedStruct!
    assert_eq!(fields[1]["fixed_offset"], 32);
    assert_eq!(fields[1]["ty"]["kind"], "array");
    assert_eq!(fields[1]["ty"]["len"], 2);
    assert_eq!(fields[1]["ty"]["elem"]["kind"], "ref");
    assert_eq!(fields[1]["ty"]["elem"]["name"], "MyFixedStruct");

    // Map<Str, u64>
    assert_eq!(fields[2]["var_ordinal"], 0);
    assert_eq!(fields[2]["ty"]["kind"], "map");
    assert_eq!(fields[2]["ty"]["key"]["kind"], "str");
    assert_eq!(fields[2]["ty"]["val"]["kind"], "u64");

    // Map<OrderId, OrderState>
    assert_eq!(fields[3]["var_ordinal"], 1);
    assert_eq!(fields[3]["ty"]["kind"], "map");
    assert_eq!(fields[3]["ty"]["key"]["kind"], "ref");
    assert_eq!(fields[3]["ty"]["key"]["name"], "OrderId");
    assert_eq!(fields[3]["ty"]["val"]["kind"], "ref");
    assert_eq!(fields[3]["ty"]["val"]["name"], "OrderState");

    // List<Str>
    assert_eq!(fields[4]["var_ordinal"], 2);
    assert_eq!(fields[4]["ty"]["kind"], "list");
    assert_eq!(fields[4]["ty"]["elem"]["kind"], "str");

    // Set<Str>
    assert_eq!(fields[5]["var_ordinal"], 3);
    assert_eq!(fields[5]["ty"]["kind"], "set");
    assert_eq!(fields[5]["ty"]["key"]["kind"], "str");

    // Export rejects tombstone/zero discriminators and excessive depth cleanly without panicking.
    let mut bad = market;
    bad.discriminator = [0xFF; 8];
    assert_eq!(
        export_schema_json(&[bad]),
        Err(ErrorKind::InvalidSchema.into())
    );
    bad.discriminator = [0x00; 8];
    assert_eq!(
        export_schema_json(&[bad]),
        Err(ErrorKind::InvalidSchema.into())
    );
    bad.discriminator = MARKET_DISC;
    bad.depth = (MAX_DEPTH as u8) + 1;
    assert_eq!(
        export_schema_json(&[bad]),
        Err(ErrorKind::InvalidSchema.into())
    );
}

#[cfg(feature = "alloc")]
#[test]
fn export_schema_json_disambiguates_colliding_account_names_and_emits_enum_fixed_bytes() {
    use blubber::{export_schema_json, AccountExport};
    use serde_json::Value;

    const UNIT_ENUM: WireDescriptor = WireDescriptor::Enum {
        name: "Side",
        rule: EnumRule::EqualFixed,
        variants: &[
            EnumVariantDesc::unit("Bid", 0),
            EnumVariantDesc::unit("Ask", 1),
        ],
    };
    const EQUAL_PAYLOAD_ENUM: WireDescriptor = WireDescriptor::Enum {
        name: "PriceKind",
        rule: EnumRule::EqualFixed,
        variants: &[
            EnumVariantDesc::with_payload("Limit", 0, <u64 as Fixed>::WIRE_DESCRIPTOR),
            EnumVariantDesc::with_payload("Stop", 1, <u64 as Fixed>::WIRE_DESCRIPTOR),
        ],
    };
    const PADDED_ENUM: WireDescriptor = WireDescriptor::Enum {
        name: "Action",
        rule: EnumRule::PaddedFixed,
        variants: &[
            EnumVariantDesc::unit("Idle", 0),
            EnumVariantDesc::with_payload("SetFee", 1, <u32 as Fixed>::WIRE_DESCRIPTOR),
            EnumVariantDesc::with_payload("Transfer", 2, <Address as Fixed>::WIRE_DESCRIPTOR),
        ],
    };
    const VAR_ENUM: WireDescriptor = WireDescriptor::Enum {
        name: "Note",
        rule: EnumRule::Variable,
        variants: &[
            EnumVariantDesc::unit("Empty", 0),
            EnumVariantDesc::with_payload("Text", 1, <Str as Schema>::WIRE_DESCRIPTOR),
        ],
    };
    const VAULT_DESC: WireDescriptor = WireDescriptor::Struct {
        name: "Vault",
        fixed_bytes: 1 + 9 + 33,
        fields: &[
            StructFieldDesc::new("side", &UNIT_ENUM),
            StructFieldDesc::new("price_kind", &EQUAL_PAYLOAD_ENUM),
            StructFieldDesc::new("action", &PADDED_ENUM),
            StructFieldDesc::new("note", &VAR_ENUM),
        ],
    };

    let make_vault = |namespace: &'static str, epoch: u32| AccountExport {
        name: "Vault",
        namespace,
        semantic_epoch: epoch,
        discriminator_override: None,
        discriminator: account_discriminator(namespace, epoch, &VAULT_DESC),
        fixed_prefix_len: 43,
        min_account_len: 16 + 43 + 4 + 1,
        depth: VAULT_DESC.depth(),
        docs: &[],
        descriptor: &VAULT_DESC,
    };

    // Distinct namespaces colliding on struct name "Vault" + same namespace colliding across epochs.
    let a1 = make_vault("treasury:vault", 1);
    let a2 = make_vault("dex:vault", 1);
    let a3 = make_vault("dex:vault", 2);

    let json_text = export_schema_json(&[a1, a2, a3]).unwrap();
    let doc: Value = serde_json::from_str(&json_text).expect("valid JSON");

    let acct_names: Vec<&str> = doc["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        acct_names,
        vec!["TreasuryVault", "DexVaultEpoch1", "DexVaultEpoch2"]
    );

    let find_type = |name: &str| {
        doc["types"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing type {name} in {json_text}"))
    };

    let side = find_type("Side");
    assert_eq!(side["fixed"], true);
    assert_eq!(side["fixed_bytes"], 1);
    assert_eq!(side["kind"]["rule"], "equalFixed");

    let price_kind = find_type("PriceKind");
    assert_eq!(price_kind["fixed"], true);
    assert_eq!(price_kind["fixed_bytes"], 9);
    assert_eq!(price_kind["kind"]["rule"], "equalFixed");

    let action = find_type("Action");
    assert_eq!(action["fixed"], true);
    assert_eq!(action["fixed_bytes"], 33);
    assert_eq!(action["kind"]["rule"], "paddedFixed");

    let note = find_type("Note");
    assert_eq!(note["fixed"], false);
    assert!(note.get("fixed_bytes").is_none());
    assert_eq!(note["kind"]["rule"], "variable");
}

#[test]
fn key_as_wire_key_bytes_zero_copy_for_str_and_address() {
    fn borrowed_len<K: Key>(k: K::KeyRef<'_>) -> Option<usize> {
        K::as_wire_key_bytes(&k).map(|b| b.len())
    }

    let s = "solana-v2";
    assert_eq!(<Str as Key>::as_wire_key_bytes(&s), Some(s.as_bytes()));
    assert_eq!(borrowed_len::<Str>(s), Some(s.len()));

    let addr = Address::new_from_array([0x42; 32]);
    let addr_ref = &addr;
    assert_eq!(
        <Address as Key>::as_wire_key_bytes(&addr_ref),
        Some(addr.as_array().as_slice())
    );
    assert_eq!(borrowed_len::<Address>(&addr), Some(32));

    let num = 7u64;
    let num_ref = &num;
    assert_eq!(<u64 as Key>::as_wire_key_bytes(&num_ref), None);
    assert_eq!(borrowed_len::<u64>(&num), None);
}

#[test]
fn schema_boundary_and_fast_header_checks() {
    assert_eq!(
        <u64 as Schema>::open_str_trusted("x", 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    const { assert!(!<u64 as Schema>::NEEDS_VALIDATION) };
    const { assert!(<bool as Schema>::NEEDS_VALIDATION) };
    assert_eq!(
        <bool as Schema>::validate(&[2]),
        Err(Error::new(ErrorKind::InvalidBool, 0))
    );
    assert_eq!(
        <Str as Schema>::validate(&[0xFF]),
        Err(Error::new(ErrorKind::InvalidUtf8, 0))
    );
    assert_eq!(
        <Option<u32> as Schema>::validate(&[2]),
        Err(Error::new(ErrorKind::InvalidTag, 0))
    );
    assert_eq!(
        <Option<Str> as Schema>::validate(&[1, 0xFF]),
        Err(Error::new(ErrorKind::InvalidUtf8, 1))
    );
}
