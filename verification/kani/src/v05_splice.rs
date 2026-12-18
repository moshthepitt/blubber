//! Bounded model checks for the v0.5 splice kernel, `get_disjoint_mut<N>`, `#[blubber::account]`,
//! `#[blubber::record]`, variable/fixed enums, constrained `[bool; 3]`, and batch map operations.

use blubber::prelude::*;
use blubber::session::{SliceFixedListMut, SliceFixedMapMut};
use blubber_core::splice::{splice_indexed_reserve, splice_region, CountPatch, DirRun};
use blubber_core::{list_element, Span};

#[blubber::account]
struct KaniVault {
    nonce: u32,
    flag: bool,
    scores: List<u16>,
}

#[blubber::record]
struct KaniTwoStr {
    first: Str,
    second: Str,
}

#[blubber::schema]
#[repr(u8)]
enum KaniVarEnum {
    Empty = 0,
    Pair { a: u16, ok: bool } = 1,
    Msg { text: Str } = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Fixed)]
#[blubber(padded)]
#[repr(u8)]
enum KaniPaddedFixed {
    Empty = 0,
    Small(u8) = 1,
    Wide(u32) = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Fixed)]
#[repr(u8)]
enum KaniEqFixed {
    Left(u16) = 0,
    Right(u16) = 1,
}

#[blubber::account]
struct KaniEnumAccount {
    tag_val: KaniVarEnum,
    opt_padded: Option<KaniPaddedFixed>,
}

/// Universally quantifies byte equality across every index in `O(1)` CBMC steps (zero loop unrolling).
fn assert_eq_slice(actual: &[u8], expected: &[u8]) {
    assert_eq!(actual.len(), expected.len());
    if !actual.is_empty() {
        let i: usize = kani::any();
        kani::assume(i < actual.len());
        assert_eq!(actual[i], expected[i]);
    }
}

#[kani::proof]
#[kani::unwind(10)]
fn v05_splice_region_zero_writes_on_err() {
    // Valid 2-field variable struct wire image: [end0=2: u32 LE]["ab"]["cd"].
    let mut bytes = [0u8; 10];
    bytes[0..4].copy_from_slice(&2u32.to_le_bytes());
    bytes[4] = b'a';
    bytes[5] = b'b';
    bytes[6] = b'c';
    bytes[7] = b'd';
    let before = bytes;
    let init_used = 8u32;
    let mut used = init_used;

    let corrupt_start: bool = kani::any();
    let start = if corrupt_start { 9u32 } else { 4u32 };
    let end = 6u32;
    let grow: bool = kani::any();
    let repl = [b'x', b'y', b'z', b'w'];
    let cap_ok: bool = kani::any();
    let slice: &[u8] = if grow {
        if cap_ok {
            &repl[..4]
        } else {
            &repl[..4]
        }
    } else {
        &repl[..1]
    };
    let buf_len = if cap_ok { 10usize } else { 9usize };

    let run = DirRun {
        offset: 0,
        stride: 4,
        count: 1,
        payload_len: init_used - 4,
        check_monotone: false,
    };
    let res = splice_region(
        &mut used,
        0,
        &mut bytes[..buf_len],
        Span { start, end },
        slice,
        None,
        &[run],
    );
    match res {
        Err(_) => {
            assert_eq_slice(&bytes, &before);
            assert_eq!(used, init_used);
        }
        Ok(new_used) => {
            assert_eq!(used, new_used);
            assert!(!corrupt_start);
            assert_eq!(
                new_used as usize,
                (init_used as usize) - (end - start) as usize + slice.len()
            );
            // Active DirRun updated end0 to exact replacement length and preserved sibling "cd".
            let end0 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            assert_eq!(end0, slice.len() as u32);
            assert_eq!(bytes[4], b'x');
            assert_eq!(bytes[4 + slice.len()], b'c');
            assert_eq!(bytes[4 + slice.len() + 1], b'd');
        }
    }
    kani::cover!(
        res.is_ok() && grow,
        "splice_region grow with active DirRun valid"
    );
    kani::cover!(
        res.is_ok() && !grow,
        "splice_region shrink with active DirRun valid"
    );
    kani::cover!(
        res.is_err() && !corrupt_start,
        "splice_region tight capacity zero writes"
    );
    kani::cover!(
        res.is_err() && corrupt_start,
        "splice_region invalid span zero writes"
    );
}

#[kani::proof]
#[kani::unwind(10)]
fn v05_splice_rejects_overlapping_count_and_dir_runs() {
    let mut bytes = [0u8; 16];
    bytes[4..8].copy_from_slice(&2u32.to_le_bytes());
    bytes[8..12].copy_from_slice(&4u32.to_le_bytes());
    let before = bytes;
    let mut used = 14u32;

    let cp_offset: u32 = kani::any();
    let run_offset: u32 = kani::any();
    let run_count: u32 = kani::any();
    kani::assume(cp_offset <= 10 && run_offset <= 10 && (run_count == 1 || run_count == 2));

    let run = DirRun {
        offset: run_offset,
        stride: 4,
        count: run_count,
        payload_len: 14,
        check_monotone: false,
    };
    let patch = CountPatch {
        offset: cp_offset,
        new_count: 1,
    };
    let res = splice_region(
        &mut used,
        0,
        &mut bytes,
        Span { start: 12, end: 12 },
        &[1, 2],
        Some(patch),
        &[run],
    );
    let run_end = run_offset + run_count * 4;
    let overlaps = cp_offset < run_end && cp_offset + 4 > run_offset;
    if overlaps {
        assert!(res.is_err());
        assert_eq_slice(&bytes, &before);
        assert_eq!(used, 14);
    } else if res.is_err() {
        assert_eq_slice(&bytes, &before);
        assert_eq!(used, 14);
    }
    kani::cover!(
        overlaps,
        "symbolic overlapping DirRun and CountPatch rejected"
    );
    kani::cover!(
        !overlaps && res.is_ok(),
        "symbolic disjoint DirRun and CountPatch succeeded"
    );
}

#[kani::proof]
#[kani::unwind(10)]
fn v05_splice_indexed_reserve_preserves_validity_and_theorem_a() {
    // Indexed List<Str> with 1 element ("a") -> insert a second element at index 0.
    let cap: usize = if kani::any() { 9 } else { 12 };
    let mut backing = [0u8; 12];
    backing[0..4].copy_from_slice(&1u32.to_le_bytes());
    backing[4] = b'a';
    let before = backing;
    let bytes = &mut backing[..cap];

    let mut used = 5u32;
    let val_len: u32 = kani::any();
    kani::assume(val_len <= 3);
    let dir_word = val_len.to_le_bytes();
    let res = splice_indexed_reserve(
        &mut used,
        0,
        bytes,
        Span { start: 4, end: 4 },
        &dir_word,
        Span { start: 4, end: 4 },
        val_len,
        Some(CountPatch {
            offset: 0,
            new_count: 2,
        }),
        &[],
        None,
    );
    match res {
        Err(_) => {
            assert_eq_slice(bytes, &before[..cap]);
            assert_eq!(used, 5);
        }
        Ok(val_slot) => {
            assert_eq!(val_slot.end - val_slot.start, val_len);
            let mut k = val_slot.start as usize;
            while k < val_slot.end as usize {
                bytes[k] = b'b';
                k += 1;
            }
            assert_eq!(used, 5 + 4 + val_len);
            let active = &bytes[..used as usize];
            let p0 = list_element(active, <List<Str> as Schema>::LAYOUT, 0).unwrap();
            let p1 = list_element(active, <List<Str> as Schema>::LAYOUT, 1).unwrap();
            assert_eq!(p0.end - p0.start, val_len);
            assert_eq!(p1.end - p1.start, 1);
            assert_eq!(active[p1.start as usize], b'a');
        }
    }
    kani::cover!(
        res.is_ok(),
        "splice_indexed_reserve produced valid 2-element List<Str>"
    );
    kani::cover!(
        res.is_err(),
        "splice_indexed_reserve rejected tight capacity with zero writes"
    );
}

#[kani::proof]
#[kani::unwind(10)]
fn v05_padded_fixed_enum_rejects_variant_projection() {
    // Fixed padded enum inside Option<T> must reject variable variant projection for ANY tag.
    // Wire layout of KaniEnumAccount: [disc:8][used=25:4][dir0=3:4][tag_val=Msg("hi"):3][opt=Some(Small(7)):6]
    let mut buf = [0u8; 25];
    buf[0..8].copy_from_slice(&KaniEnumAccount::DISCRIMINATOR);
    buf[8..12].copy_from_slice(&25u32.to_le_bytes());
    buf[12..16].copy_from_slice(&3u32.to_le_bytes());
    buf[16] = 2;
    buf[17] = b'h';
    buf[18] = b'i';
    buf[19] = 1; // Option::Some
    buf[20] = 1; // KaniPaddedFixed::Small
    buf[21] = 7;
    let before = buf;

    let expected_tag: u8 = kani::any();
    kani::assume(expected_tag <= 3);
    let err = KaniEnumAccount::edit_unchecked(&mut buf, |acc| {
        acc.opt_padded()
            .some_mut()?
            .into_variant_payload::<u8>(expected_tag)
            .map(|_| ())
    })
    .unwrap_err();
    assert!(matches!(
        err,
        blubber::Error::Fault {
            kind: ErrorKind::InvalidSchema,
            ..
        }
    ));
    assert_eq_slice(&buf, &before);
    kani::cover!(
        expected_tag == 1,
        "padded fixed enum rejected on matching tag"
    );
}

#[kani::proof]
#[kani::unwind(10)]
fn v05_var_enum_codec_and_framing() {
    // Symbolic variable #[blubber::schema] enum measure + encode exact wire bytes & outside framing.
    let init_variant: u8 = kani::any();
    kani::assume(init_variant <= 2);
    let a_val: u16 = kani::any();
    let ok_val: bool = kani::any();
    let tag_init = match init_variant {
        0 => KaniVarEnumInit::Empty,
        1 => KaniVarEnumInit::Pair {
            a: a_val,
            ok: ok_val,
        },
        _ => KaniVarEnumInit::Msg { text: "hi" },
    };
    let expected_len = <KaniVarEnum as Schema>::measure(&tag_init).unwrap() as usize;
    let mut buf = [0xA5u8; 8];
    <KaniVarEnum as Schema>::encode(&tag_init, &mut buf[1..1 + expected_len]);
    // Outside sentinel bytes preserved.
    assert_eq!(buf[0], 0xA5);
    assert_eq!(buf[1 + expected_len], 0xA5);
    match init_variant {
        0 => {
            assert_eq!(expected_len, 1);
            assert_eq!(buf[1], 0);
        }
        1 => {
            assert_eq!(expected_len, 4);
            let a_le = a_val.to_le_bytes();
            assert_eq!(buf[1], 1);
            assert_eq!(buf[2], a_le[0]);
            assert_eq!(buf[3], a_le[1]);
            assert_eq!(buf[4], u8::from(ok_val));
        }
        _ => {
            assert_eq!(expected_len, 3);
            assert_eq!(buf[1], 2);
            assert_eq!(buf[2], b'h');
            assert_eq!(buf[3], b'i');
        }
    }
    kani::cover!(init_variant == 0, "unit variant wire bytes verified");
    kani::cover!(init_variant == 1, "struct variant wire bytes verified");
    kani::cover!(init_variant == 2, "string variant wire bytes verified");
}

#[kani::proof]
#[kani::unwind(8)]
fn v05_equal_width_fixed_enum_and_constrained_array_roundtrip() {
    // 1. Constrained fixed array `[bool; 3]` roundtrip & invalid-byte rejection.
    let raw: [u8; 3] = kani::any();
    let dec = <[bool; 3] as Fixed>::decode(&raw);
    let all_valid = raw[0] <= 1 && raw[1] <= 1 && raw[2] <= 1;
    assert_eq!(dec.is_ok(), all_valid);
    if let Ok(arr) = dec {
        let mut out = [0u8; 3];
        arr.encode_into(&mut out);
        assert_eq!(out, raw);
    }

    // 2. Equal-width non-padded fixed enum `KaniEqFixed` exact codec roundtrip & invalid tag check.
    let eq_raw: [u8; 3] = kani::any();
    let eq_dec = <KaniEqFixed as Fixed>::decode(&eq_raw);
    assert_eq!(eq_dec.is_ok(), eq_raw[0] <= 1);
    if let Ok(val) = eq_dec {
        let mut out = [0u8; 3];
        val.encode_into(&mut out);
        assert_eq!(out, eq_raw);
    }
    kani::cover!(
        all_valid && eq_raw[0] == 1,
        "equal-width fixed enum and [bool; 3] verified"
    );
    kani::cover!(
        !all_valid && eq_raw[0] >= 2,
        "invalid bool byte and enum tag rejected"
    );
}

#[kani::proof]
#[kani::unwind(10)]
fn v05_account_mixed_record_init_and_capacity_theorem_a() {
    // 1. #[blubber::record] KaniTwoStr direct measure + encode exact wire layout & framing.
    let long_first: bool = kani::any();
    let first = if long_first { "abc" } else { "x" };
    let init = KaniTwoStrInit { first, second: "y" };
    let len = <KaniTwoStr as Schema>::measure(&init).unwrap() as usize;
    assert_eq!(len, 4 + first.len() + 1);
    let mut rec_buf = [0x5Au8; 10];
    <KaniTwoStr as Schema>::encode(&init, &mut rec_buf[1..1 + len]);
    assert_eq!(rec_buf[0], 0x5A);
    assert_eq!(rec_buf[1 + len], 0x5A);
    let end0 = u32::from_le_bytes([rec_buf[1], rec_buf[2], rec_buf[3], rec_buf[4]]) as usize;
    assert_eq!(end0, first.len());
    assert_eq!(rec_buf[5 + first.len()], b'y');

    // 2. #[blubber::account] KaniVault tight-capacity init rejects with zero writes (Theorem A).
    let tight: bool = kani::any();
    let cap: usize = if tight { 22 } else { 24 }; // exact needed is 23 B
    let mut backing = [0u8; 24];
    let before = backing;
    let buf = &mut backing[..cap];
    let res = KaniVault::init(
        buf,
        KaniVaultInit {
            nonce: kani::any(),
            flag: kani::any(),
            scores: &[kani::any()],
        },
    );
    match res {
        Err(_) => {
            assert!(tight);
            assert_eq_slice(buf, &before[..cap]);
        }
        Ok(used) => {
            assert!(!tight);
            assert_eq!(used, 23);
        }
    }
    kani::cover!(
        res.is_ok() && long_first,
        "record codec + account init verified"
    );
    kani::cover!(res.is_err(), "account tight-capacity init wrote zero bytes");
}

#[kani::proof]
#[kani::unwind(10)]
fn v05_splice_dir_run_and_count_patch_composition() {
    // Wire layout: parent 2-var-field struct [dir0=10:4][Map<u8, u16> count=2, (10,100), (30,300)][sibling "z"].
    // Splice inserts 3-byte entry (20, 777) at offset 11 (between (10,100) and (30,300)),
    // patching BOTH child CountPatch (offset 4: 2 -> 3) AND parent DirRun (offset 0: 10 -> 13).
    let tight: bool = kani::any();
    let cap: usize = if tight { 16 } else { 18 };
    let mut backing = [0u8; 18];
    backing[0..4].copy_from_slice(&10u32.to_le_bytes()); // parent dir0 = 10
    backing[4..8].copy_from_slice(&2u32.to_le_bytes()); // map count = 2
    backing[8] = 10;
    backing[9..11].copy_from_slice(&100u16.to_le_bytes());
    backing[11] = 30;
    backing[12..14].copy_from_slice(&300u16.to_le_bytes());
    backing[14] = b'z'; // sibling after map
    let before = backing;
    let mut used = 15u32;

    let entry = [20u8, 0x09, 0x03]; // (20, 777u16 LE)
    let parent_run = DirRun {
        offset: 0,
        stride: 4,
        count: 1,
        payload_len: 11,
        check_monotone: false,
    };
    let count_patch = CountPatch {
        offset: 4,
        new_count: 3,
    };
    let res = splice_region(
        &mut used,
        0,
        &mut backing[..cap],
        Span { start: 11, end: 11 },
        &entry,
        Some(count_patch),
        &[parent_run],
    );
    match res {
        Err(_) => {
            assert!(tight);
            assert_eq_slice(&backing[..cap], &before[..cap]);
            assert_eq!(used, 15);
        }
        Ok(new_used) => {
            assert!(!tight);
            assert_eq!(new_used, 18);
            assert_eq!(
                u32::from_le_bytes([backing[0], backing[1], backing[2], backing[3]]),
                13
            );
            assert_eq!(
                u32::from_le_bytes([backing[4], backing[5], backing[6], backing[7]]),
                3
            );
            assert_eq!(backing[8], 10);
            assert_eq!(backing[11], 20);
            assert_eq!(backing[14], 30);
            assert_eq!(backing[17], b'z'); // sibling preserved!
        }
    }
    kani::cover!(res.is_ok(), "CountPatch + parent DirRun composed cleanly");
    kani::cover!(
        res.is_err(),
        "CountPatch + parent DirRun tight capacity wrote zero bytes"
    );
}

#[kani::proof]
#[kani::unwind(8)]
fn v05_fixed_list_get_disjoint_mut_arbitrary_indices() {
    let vals: [u16; 3] = kani::any();
    let mut buf = [0u8; 6];
    buf[0..2].copy_from_slice(&vals[0].to_le_bytes());
    buf[2..4].copy_from_slice(&vals[1].to_le_bytes());
    buf[4..6].copy_from_slice(&vals[2].to_le_bytes());
    let before = buf;

    let i: usize = kani::any();
    let j: usize = kani::any();
    kani::assume(i <= 3 && j <= 3);

    let mut list = SliceFixedListMut::<u16>::from_payload(&mut buf, 16).unwrap();
    let res = list.get_disjoint_mut([i, j]);
    if i >= 3 || j >= 3 {
        assert!(matches!(
            res,
            Err(blubber::Error::Fault {
                kind: ErrorKind::IndexOutOfBounds,
                ..
            })
        ));
        assert_eq!(buf, before);
    } else if i == j {
        assert!(matches!(
            res,
            Err(blubber::Error::Fault {
                kind: ErrorKind::DuplicateIndex,
                ..
            })
        ));
        assert_eq!(buf, before);
    } else {
        let [mut a, mut b] = res.unwrap();
        let va = a.get().unwrap();
        let vb = b.get().unwrap();
        assert_eq!(va, vals[i]);
        assert_eq!(vb, vals[j]);
        a.set(vb);
        b.set(va);
        assert_eq!(list.get(i).unwrap(), Some(vals[j]));
        assert_eq!(list.get(j).unwrap(), Some(vals[i]));
    }
    kani::cover!(i == j && i < 3, "duplicate index rejected");
    kani::cover!(i != j && i < 3 && j < 3, "distinct pair swapped");
    kani::cover!(i == 3 || j == 3, "oob index rejected");
}

#[kani::proof]
#[kani::unwind(8)]
fn v05_fixed_map_get_disjoint_mut_arbitrary_keys() {
    let v1: u16 = kani::any();
    let v2: u16 = kani::any();
    let mut buf = [0u8; 6];
    buf[0] = 10;
    buf[1..3].copy_from_slice(&v1.to_le_bytes());
    buf[3] = 20;
    buf[4..6].copy_from_slice(&v2.to_le_bytes());

    let k1: u8 = kani::any();
    let k2: u8 = kani::any();
    kani::assume((k1 == 10 || k1 == 20 || k1 == 30) && (k2 == 10 || k2 == 20 || k2 == 30));

    let mut map = SliceFixedMapMut::<u8, u16>::from_payload(&mut buf, 16).unwrap();
    let res = map.get_disjoint_mut([&k1, &k2]);
    if k1 == 30 || k2 == 30 {
        assert!(matches!(
            res,
            Err(blubber::Error::Fault {
                kind: ErrorKind::MissingKey,
                ..
            })
        ));
    } else if k1 == k2 {
        assert!(matches!(
            res,
            Err(blubber::Error::Fault {
                kind: ErrorKind::DuplicateIndex,
                ..
            })
        ));
    } else {
        let [mut a, mut b] = res.unwrap();
        let va = a.get().unwrap();
        let vb = b.get().unwrap();
        a.set(vb);
        b.set(va);
        assert_eq!(map.get(&10).unwrap(), Some(v2));
        assert_eq!(map.get(&20).unwrap(), Some(v1));
    }
    kani::cover!(k1 == k2 && k1 != 30, "duplicate map key rejected");
    kani::cover!(
        k1 != k2 && k1 != 30 && k2 != 30,
        "distinct map keys swapped"
    );
    kani::cover!(k1 == 30 || k2 == 30, "missing map key rejected");
}

#[kani::proof]
#[kani::unwind(12)]
fn v05_account_init_and_read_roundtrip() {
    let nonce: u32 = kani::any();
    let flag: bool = kani::any();
    let score: u16 = kani::any();
    let mut buf = [0u8; 24];
    let used = KaniVault::init(
        &mut buf,
        KaniVaultInit {
            nonce,
            flag,
            scores: &[score],
        },
    )
    .unwrap();
    assert_eq!(used, 12 + 5 + 4 + 2);
    assert_eq!(buf[23], 0);
    let view = KaniVault::read_unchecked(&buf).unwrap();
    assert_eq!(view.nonce(), nonce);
    assert_eq!(view.flag(), Ok(flag));
    assert_eq!(view.scores().unwrap().get(0), Ok(Some(score)));
    kani::cover!(flag, "init + read_unchecked roundtrip verified");
}
