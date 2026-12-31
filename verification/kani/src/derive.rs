//! Bounded checks of Blubber derive macros:
//! `#[blubber::record(fixed)]`, `#[blubber::record(fixed, padded)]`,
//! `#[blubber::record]` (struct & variable `#[repr(u8)]` enum + `EnumMut`),
//! `#[blubber::newtype]`, and `#[blubber::account]`.

use blubber::codecs::{Constrained, PodFixed};
use blubber::prelude::*;
use blubber::{account_discriminator, Kind};

#[blubber::newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct KaniOrderId(pub u64);

#[blubber::newtype(repr = f64, no_key)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct KaniMarkPrice(pub f64);

#[blubber::record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KaniPodQuote {
    bid: u64,
    ask: u64,
}

#[blubber::record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KaniLimits {
    enabled: bool,
    limit: u16,
}

#[blubber::record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KaniPair<A, B> {
    first: A,
    second: B,
}

#[blubber::record(fixed)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KaniSide {
    Bid = 0,
    Ask = 1,
}

#[blubber::record(fixed)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KaniEqFixed {
    Left(u16) = 0,
    Right(u16) = 1,
}

#[blubber::record(fixed, padded)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KaniPaddedTier {
    Empty = 0,
    Flag(bool) = 1,
    Word(u16) = 2,
}

#[blubber::record]
struct KaniTwoStr {
    first: Str,
    second: Str,
}

#[blubber::record]
#[repr(u8)]
enum KaniVarEnum {
    Empty = 0,
    Pair { a: u16, ok: bool } = 1,
    Msg { text: Str } = 2,
}

#[blubber::account(namespace = "blubber.kani.vault", semantic_epoch = 1)]
struct KaniVault {
    nonce: u32,
    flag: bool,
    scores: List<u16>,
    status: KaniVarEnum,
}

#[blubber::account(
    namespace = "blubber.kani.counter",
    semantic_epoch = 1,
    discriminator = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]
)]
struct KaniFixedCounter {
    id: KaniOrderId,
    active: bool,
}

fn assert_eq_slice(actual: &[u8], expected: &[u8]) {
    assert_eq!(actual.len(), expected.len());
    if !actual.is_empty() {
        let i: usize = kani::any();
        kani::assume(i < actual.len());
        assert_eq!(actual[i], expected[i]);
    }
}

#[kani::proof]
#[kani::unwind(18)]
fn derive_fixed_pod_struct_roundtrip() {
    let q = KaniPodQuote {
        bid: kani::any(),
        ask: kani::any(),
    };
    assert_eq!(KaniPodQuote::SIZE, 16);
    let mut wire = [0u8; 16];
    q.encode_into(&mut wire);
    assert_eq!(&wire[0..8], &q.bid.to_le_bytes());
    assert_eq!(&wire[8..16], &q.ask.to_le_bytes());
    let decoded: KaniPodQuote = KaniPodQuote::from_exact_bytes(&wire);
    assert_eq!(decoded, q);
    assert_eq!(KaniPodQuote::decode(&wire), Ok(q));
    kani::cover!(q.bid < q.ask, "pod fixed struct roundtrip");
}

#[kani::proof]
#[kani::unwind(6)]
fn derive_fixed_constrained_struct_roundtrip() {
    let value = KaniLimits {
        enabled: kani::any(),
        limit: kani::any(),
    };
    assert_eq!(KaniLimits::SIZE, 3);
    let mut wire = [0u8; 3];
    value.encode_into(&mut wire);
    assert_eq!(
        wire,
        [
            u8::from(value.enabled),
            value.limit as u8,
            (value.limit >> 8) as u8
        ]
    );
    assert_eq!(KaniLimits::decode(&wire), Ok(value));
    assert_eq!(KaniLimits::measure(&value), Ok(3));
    let mut dst: [u8; 3] = kani::any();
    <KaniLimits as Schema>::encode(&value, &mut dst).unwrap();
    assert_eq!(dst, wire);
    kani::cover!(value.enabled, "enabled limits roundtrip");
    kani::cover!(!value.enabled, "disabled limits roundtrip");
}

#[kani::proof]
#[kani::unwind(6)]
fn derive_fixed_constrained_struct_corrupted() {
    let bytes: [u8; 3] = kani::any();
    let decoded = KaniLimits::decode(&bytes);
    assert_eq!(decoded.is_ok(), bytes[0] <= 1);
    match decoded {
        Ok(value) => {
            assert_eq!(value.enabled, bytes[0] == 1);
            assert_eq!(value.limit, u16::from_le_bytes([bytes[1], bytes[2]]));
        }
        Err(error) => assert_eq!(error, Error::new(ErrorKind::InvalidBool, 0)),
    }
    kani::cover!(decoded.is_ok(), "valid limits accepted");
    kani::cover!(decoded.is_err(), "corrupted limits rejected");
}

#[kani::proof]
#[kani::unwind(10)]
fn derive_fixed_generic_pair_pod_and_constrained() {
    // Pod + Pod => PodFixed
    let p_pod = KaniPair {
        first: kani::any::<u16>(),
        second: kani::any::<u32>(),
    };
    assert_eq!(KaniPair::<u16, u32>::SIZE, 6);
    let mut buf = [0u8; 6];
    p_pod.encode_into(&mut buf);
    let out: KaniPair<u16, u32> = KaniPair::<u16, u32>::from_exact_bytes(&buf);
    assert_eq!(out, p_pod);

    // Pod + Constrained => Constrained with exact offset rebasing
    let raw: [u8; 3] = kani::any();
    let dec: Result<KaniPair<u16, bool>> = KaniPair::<u16, bool>::decode(&raw);
    assert_eq!(dec.is_ok(), raw[2] <= 1);
    if raw[2] > 1 {
        assert_eq!(dec, Err(Error::new(ErrorKind::InvalidBool, 2)));
    }
    kani::cover!(raw[2] > 1, "generic pair rebases second field fault to 2");
    kani::cover!(raw[2] <= 1, "generic constrained pair accepted");
}

#[kani::proof]
#[kani::unwind(6)]
fn derive_fixed_struct_exact_lengths() {
    let bytes: [u8; 5] = kani::any();
    let len: u8 = kani::any();
    kani::assume(len <= 5);
    let region = &bytes[..len as usize];
    let res = KaniLimits::decode(region);
    if len < 3 {
        assert_eq!(res, Err(Error::new(ErrorKind::Truncated, len as u32)));
    } else if len > 3 {
        assert_eq!(res, Err(Error::new(ErrorKind::InvalidBoundary, 3)));
    } else {
        assert_eq!(res.is_ok(), bytes[0] <= 1);
    }
    kani::cover!(len < 3, "truncated fixed struct rejected");
    kani::cover!(len > 3, "oversized fixed struct rejected");
    kani::cover!(len == 3 && bytes[0] <= 1, "exact fixed struct accepted");
}

#[kani::proof]
#[kani::unwind(4)]
fn derive_fixed_unit_enum_side() {
    let byte: u8 = kani::any();
    let dec = KaniSide::decode(&[byte]);
    match byte {
        0 => assert_eq!(dec, Ok(KaniSide::Bid)),
        1 => assert_eq!(dec, Ok(KaniSide::Ask)),
        _ => assert_eq!(dec, Err(Error::new(ErrorKind::InvalidTag, 0))),
    }
    if let Ok(side) = dec {
        let mut out = [0u8; 1];
        side.encode_into(&mut out);
        assert_eq!(out, [byte]);
    }
    kani::cover!(byte == 1, "unit fixed enum Ask accepted");
    kani::cover!(byte >= 2, "invalid unit fixed enum tag rejected");
}

#[kani::proof]
#[kani::unwind(6)]
fn derive_fixed_equal_width_enum() {
    let raw: [u8; 3] = kani::any();
    let dec = KaniEqFixed::decode(&raw);
    assert_eq!(dec.is_ok(), raw[0] <= 1);
    if let Ok(val) = dec {
        let mut out = [0u8; 3];
        val.encode_into(&mut out);
        assert_eq!(out, raw);
    } else {
        assert_eq!(dec, Err(Error::new(ErrorKind::InvalidTag, 0)));
    }
    kani::cover!(raw[0] == 0, "equal-width Left accepted");
    kani::cover!(raw[0] == 1, "equal-width Right accepted");
    kani::cover!(raw[0] >= 2, "equal-width invalid tag rejected");
}

#[kani::proof]
#[kani::unwind(6)]
fn derive_fixed_padded_enum_corrupted_and_roundtrip() {
    let bytes: [u8; 3] = kani::any();
    let decoded = KaniPaddedTier::decode(&bytes);
    let expected_err = match bytes[0] {
        0 => {
            if bytes[1] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 1))
            } else if bytes[2] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 2))
            } else {
                None
            }
        }
        1 => {
            if bytes[1] > 1 {
                Some(Error::new(ErrorKind::InvalidBool, 1))
            } else if bytes[2] != 0 {
                Some(Error::new(ErrorKind::InvalidPadding, 2))
            } else {
                None
            }
        }
        2 => None,
        _ => Some(Error::new(ErrorKind::InvalidTag, 0)),
    };
    assert_eq!(decoded.err(), expected_err);
    assert_eq!(
        <KaniPaddedTier as Schema>::validate(&bytes).err(),
        expected_err
    );
    if let Ok(value) = decoded {
        let mut out: [u8; 3] = kani::any();
        value.encode_into(&mut out);
        assert_eq!(out, bytes);
    }
    kani::cover!(bytes[0] == 0 && expected_err.is_none(), "padded unit valid");
    kani::cover!(
        bytes[0] == 1 && bytes[1] > 1 && bytes[2] != 0,
        "payload fault precedes padding fault"
    );
    kani::cover!(
        bytes[0] == 1 && bytes[1] <= 1 && bytes[2] != 0,
        "flag nonzero pad rejected"
    );
    kani::cover!(bytes[0] == 2, "widest variant accepted");
}

#[kani::proof]
#[kani::unwind(6)]
fn derive_fixed_padded_enum_encode_zeroes_padding() {
    let v_kind: u8 = kani::any();
    kani::assume(v_kind <= 2);
    let val = match v_kind {
        0 => KaniPaddedTier::Empty,
        1 => KaniPaddedTier::Flag(kani::any()),
        _ => KaniPaddedTier::Word(kani::any()),
    };
    let mut out = [0xFFu8; 3];
    val.encode_into(&mut out);
    assert_eq!(KaniPaddedTier::decode(&out), Ok(val));
    if v_kind == 0 {
        assert_eq!(out, [0, 0, 0]);
    } else if v_kind == 1 {
        assert_eq!(out[2], 0);
    }
    kani::cover!(v_kind == 0, "Empty zeroes trailing bytes");
    kani::cover!(v_kind == 1, "Flag zeroes trailing byte");
}

#[kani::proof]
#[kani::unwind(12)]
fn derive_record_two_str_framing() {
    fn check(first: &str) {
        let init = KaniTwoStrInit { first, second: "y" };
        let len = <KaniTwoStr as Schema>::measure(&init).unwrap() as usize;
        assert_eq!(len, 4 + first.len() + 1);
        let mut buf = [0x5Au8; 10];
        <KaniTwoStr as Schema>::encode(&init, &mut buf[1..1 + len]).unwrap();
        assert_eq!(buf[0], 0x5A);
        assert_eq!(buf[1 + len], 0x5A);
        assert!(<KaniTwoStr as Schema>::validate(&buf[1..1 + len]).is_ok());
        let view = <KaniTwoStr as Schema>::open_ref(&buf[1..1 + len], 1).unwrap();
        assert_eq!(view.first(), Ok(first));
        assert_eq!(view.second(), Ok("y"));
    }
    let long_first: bool = kani::any();
    if long_first {
        check("abc");
    } else {
        check("x");
    }
    kani::cover!(long_first, "long first str record verified");
    kani::cover!(!long_first, "short first str record verified");
}

#[kani::proof]
#[kani::unwind(12)]
fn derive_var_enum_codec_and_validation() {
    let variant: u8 = kani::any();
    kani::assume(variant <= 2);
    let a_val: u16 = kani::any();
    let ok_val: bool = kani::any();
    let init = match variant {
        0 => KaniVarEnumInit::Empty,
        1 => KaniVarEnumInit::Pair {
            a: a_val,
            ok: ok_val,
        },
        _ => KaniVarEnumInit::Msg { text: "hi" },
    };
    let len = <KaniVarEnum as Schema>::measure(&init).unwrap() as usize;
    let mut buf = [0xA5u8; 8];
    <KaniVarEnum as Schema>::encode(&init, &mut buf[1..1 + len]).unwrap();
    assert_eq!(buf[0], 0xA5);
    assert_eq!(buf[1 + len], 0xA5);
    assert!(<KaniVarEnum as Schema>::validate(&buf[1..1 + len]).is_ok());
    let view = <KaniVarEnum as Schema>::open_ref(&buf[1..1 + len], 1).unwrap();
    match (variant, view) {
        (0, KaniVarEnumRef::Empty) => assert_eq!(len, 1),
        (1, KaniVarEnumRef::Pair { a, ok }) => {
            assert_eq!(len, 4);
            assert_eq!(a, a_val);
            assert_eq!(ok, ok_val);
        }
        (2, KaniVarEnumRef::Msg { text }) => {
            assert_eq!(len, 3);
            assert_eq!(text, "hi");
        }
        _ => panic!("mismatched decoded variant"),
    }
    kani::cover!(variant == 0, "Empty variant");
    kani::cover!(variant == 1, "Pair variant");
    kani::cover!(variant == 2, "Msg variant");
}

#[kani::proof]
#[kani::unwind(12)]
fn derive_var_enum_corrupted_bytes() {
    let raw: [u8; 4] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 4);
    let slice = &raw[..len];
    let res = <KaniVarEnum as Schema>::validate(slice);
    let expected_ok = match (len, raw[0]) {
        (0, _) => false,
        (1, 0) => true,
        (_, 0) => false,
        (4, 1) => raw[3] <= 1,
        (_, 1) => false,
        (_, 2) => core::str::from_utf8(&slice[1..]).is_ok(),
        _ => false,
    };
    assert_eq!(res.is_ok(), expected_ok);
    kani::cover!(
        len == 4 && raw[0] == 1 && raw[3] > 1,
        "bad bool in Pair rejected"
    );
    kani::cover!(
        len == 2 && raw[0] == 2 && !expected_ok,
        "bad utf8 in Msg rejected"
    );
    kani::cover!(len > 0 && raw[0] > 2, "bad tag rejected");
}

#[kani::proof]
#[kani::unwind(10)]
fn derive_newtype_pod_fixed_key_and_identity() {
    let a = KaniOrderId(kani::any());
    let b = KaniOrderId(kani::any());
    assert_eq!(KaniOrderId::SIZE, 8);
    let mut raw = [0u8; 8];
    a.encode_into(&mut raw);
    assert_eq!(KaniOrderId::from_exact_bytes(&raw), a);
    assert_eq!(KaniOrderId::decode(&raw), Ok(a));

    let mut ka = [0u8; 8];
    let mut kb = [0u8; 8];
    a.encode_key(&mut ka);
    b.encode_key(&mut kb);
    assert_eq!(a.cmp(&b), ka.cmp(&kb));
    assert_eq!(KaniOrderId::decode_fixed_key(&ka), Ok(a));

    // Tag 10 Newtype identity is distinct from raw u64.
    const D_RAW: [u8; 8] = account_discriminator("kani", 1, <u64 as Fixed>::WIRE_DESCRIPTOR);
    const D_NT: [u8; 8] = account_discriminator("kani", 1, <KaniOrderId as Fixed>::WIRE_DESCRIPTOR);
    assert_ne!(D_RAW, D_NT);
    kani::cover!(a < b, "newtype ordering matches canonical key bytes");
}

#[kani::proof]
#[kani::unwind(10)]
fn derive_newtype_constrained_f64() {
    fn check_constrained<T: Fixed<Mode = Constrained>>() {}
    check_constrained::<KaniMarkPrice>();
    let raw: [u8; 8] = kani::any();
    let dec = KaniMarkPrice::decode(&raw);
    let bits = u64::from_le_bytes(raw);
    let is_nan = ((bits >> 52) & 0x7ff) == 0x7ff && (bits & 0x000f_ffff_ffff_ffff) != 0;
    let expected_ok = !is_nan || bits == blubber::codecs::CANONICAL_F64_NAN_BITS;
    assert_eq!(dec.is_ok(), expected_ok);
    if let Ok(mp) = dec {
        let mut out = [0u8; 8];
        mp.encode_into(&mut out);
        assert_eq!(out, raw);
    }
    kani::cover!(dec.is_err(), "non-canonical NaN newtype rejected");
    kani::cover!(dec.is_ok(), "valid f64 newtype accepted");
}

#[kani::proof]
#[kani::unwind(24)]
fn derive_account_init_open_edit_and_enum_mut() {
    let nonce: u32 = kani::any();
    let flag: bool = kani::any();
    let score: u16 = kani::any();
    let mut buf = [0u8; 36];
    let used = KaniVault::init(
        &mut buf,
        KaniVaultInit {
            nonce,
            flag,
            scores: &[score],
            status: KaniVarEnumInit::Msg { text: "ab" },
        },
    )
    .unwrap();
    // 16 (envelope) + 5 (fixed: u32+bool) + 4 (1 var dir word) + 6 (List<u16> len 1) + 3 (Msg "ab") = 34
    assert_eq!(used, 34);
    {
        let view = KaniVault::open(&buf).unwrap();
        assert_eq!(view.nonce(), nonce);
        assert_eq!(view.flag(), Ok(flag));
        assert_eq!(view.scores().unwrap().get(0), Ok(Some(score)));
    }

    // Edit in place via typed EnumMut `as_msg_mut()` and verify edit_gen bumped.
    KaniVault::edit(&mut buf, |mut acc| {
        acc.set_nonce(nonce.wrapping_add(1));
        if let Some(mut msg) = acc.status().as_msg_mut()? {
            msg.rb().text()?.set("xyz")?;
        }
        Ok(())
    })
    .unwrap();

    let after = KaniVault::open(&buf).unwrap();
    assert_eq!(after.nonce(), nonce.wrapping_add(1));
    assert_eq!(after.flag(), Ok(flag));
    assert_eq!(after.scores().unwrap().get(0), Ok(Some(score)));
    assert_eq!(u16::from_le_bytes([buf[14], buf[15]]), 1);
    assert_eq!(u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]), 35);
    assert_eq!(&buf[31..35], &[2, b'x', b'y', b'z']);
    kani::cover!(flag, "account init + open + EnumMut edit verified");
}

#[kani::proof]
#[kani::unwind(24)]
fn derive_account_tight_capacity_theorem_a() {
    let tight: bool = kani::any();
    let cap: usize = if tight { 33 } else { 34 }; // exact needed is 34 B
    let mut backing = [0u8; 34];
    let before = backing;
    let res = KaniVault::init(
        &mut backing[..cap],
        KaniVaultInit {
            nonce: kani::any(),
            flag: kani::any(),
            scores: &[kani::any()],
            status: KaniVarEnumInit::Msg { text: "ab" },
        },
    );
    match res {
        Err(_) => {
            assert!(tight);
            assert_eq_slice(&backing[..cap], &before[..cap]);
        }
        Ok(used) => {
            assert!(!tight);
            assert_eq!(used, 34);
        }
    }
    kani::cover!(res.is_ok(), "exact capacity init succeeded");
    kani::cover!(res.is_err(), "tight capacity init wrote zero bytes");
}

#[kani::proof]
#[kani::unwind(28)]
fn derive_fixed_account_exact_len_and_edit() {
    assert_eq!(KaniFixedCounter::KIND, Kind::Fixed);
    assert_eq!(KaniFixedCounter::MIN_ACCOUNT_LEN, 16 + 9);
    let id = KaniOrderId(kani::any());
    let active: bool = kani::any();
    let mut buf = [0u8; 32];
    let used = KaniFixedCounter::init(&mut buf, KaniFixedCounterInit { id, active }).unwrap();
    assert_eq!(used, 25);
    KaniFixedCounter::verify(&buf).unwrap();
    KaniFixedCounter::edit(&mut buf, |mut c| {
        assert_eq!(c.id(), id);
        assert_eq!(c.active(), Ok(active));
        c.set_active(!active);
        Ok(())
    })
    .unwrap();
    KaniFixedCounter::verify(&buf).unwrap();
    let view = KaniFixedCounter::open(&buf).unwrap();
    assert_eq!(view.id(), id);
    assert_eq!(view.active(), Ok(!active));
    assert_eq!(u16::from_le_bytes([buf[14], buf[15]]), 1);
    kani::cover!(
        active,
        "fixed account edit toggled bool and bumped edit_gen"
    );
}
