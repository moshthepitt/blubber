//! Bounded checks of the v0.6 splice kernel, disjoint index checks,
//! `FlatListMut`/`FlatMapMut` `get_disjoint_mut`, `ChunkedList`, and `PagedMap`.

use blubber::collections::{FlatListMut, FlatMapMut};
use blubber::handles::VarRegion;
use blubber::prelude::*;
use blubber_core::chunked_list;
use blubber_core::disjoint::check_disjoint_indices;
use blubber_core::paged_map;
use blubber_core::splice::{
    splice_indexed, splice_indexed_reserve, splice_region, CountPatch, DirRun,
};
use blubber_core::Span;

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
fn splice_region_zero_writes_on_err() {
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
    let slice: &[u8] = if grow { &repl[..4] } else { &repl[..1] };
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
            let end0 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            assert_eq!(end0, slice.len() as u32);
            assert_eq!(bytes[4], b'x');
            assert_eq!(bytes[4 + slice.len()], b'c');
            assert_eq!(bytes[4 + slice.len() + 1], b'd');
        }
    }
    kani::cover!(res.is_ok() && grow, "splice_region grow valid");
    kani::cover!(res.is_ok() && !grow, "splice_region shrink valid");
    kani::cover!(
        res.is_err() && !corrupt_start,
        "splice_region tight capacity"
    );
    kani::cover!(res.is_err() && corrupt_start, "splice_region invalid span");
}

#[kani::proof]
#[kani::unwind(10)]
fn splice_rejects_overlapping_count_and_dir_runs() {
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
    kani::cover!(overlaps, "overlapping DirRun and CountPatch rejected");
    kani::cover!(
        !overlaps && res.is_ok(),
        "disjoint DirRun and CountPatch ok"
    );
}

#[kani::proof]
#[kani::unwind(10)]
fn splice_dir_run_and_count_patch_composition() {
    let tight: bool = kani::any();
    let cap: usize = if tight { 16 } else { 18 };
    let mut backing = [0u8; 18];
    backing[0..4].copy_from_slice(&10u32.to_le_bytes());
    backing[4..8].copy_from_slice(&2u32.to_le_bytes());
    backing[8] = 10;
    backing[9..11].copy_from_slice(&100u16.to_le_bytes());
    backing[11] = 30;
    backing[12..14].copy_from_slice(&300u16.to_le_bytes());
    backing[14] = b'z';
    let before = backing;
    let mut used = 15u32;

    let entry = [20u8, 0x09, 0x03];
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
            assert_eq!(u32::from_le_bytes(backing[0..4].try_into().unwrap()), 13);
            assert_eq!(u32::from_le_bytes(backing[4..8].try_into().unwrap()), 3);
            assert_eq!(backing[11], 20);
            assert_eq!(backing[17], b'z');
        }
    }
    kani::cover!(res.is_ok(), "CountPatch + parent DirRun composed");
    kani::cover!(
        res.is_err(),
        "CountPatch + parent DirRun tight cap zero writes"
    );
}

#[kani::proof]
#[kani::unwind(10)]
fn splice_indexed_preserves_validity_and_theorem_a() {
    let tight: bool = kani::any();
    let cap: usize = if tight { 10 } else { 11 };
    let mut backing = [0u8; 11];
    backing[0..4].copy_from_slice(&1u32.to_le_bytes());
    backing[4] = 0; // Option::<u8>::None
    let before = backing;
    let bytes = &mut backing[..cap];
    let mut used = 5u32;

    let payload_byte: u8 = kani::any();
    let repl_buf = [1u8, payload_byte];
    let dir_word = 2u32.to_le_bytes();
    let res = splice_indexed(
        &mut used,
        0,
        bytes,
        Span { start: 4, end: 4 },
        &dir_word,
        Span { start: 4, end: 4 },
        &repl_buf,
        Some(CountPatch {
            offset: 0,
            new_count: 2,
        }),
        &[],
        None,
    );
    match res {
        Err(_) => {
            assert!(tight);
            assert_eq_slice(bytes, &before[..cap]);
            assert_eq!(used, 5);
        }
        Ok(new_used) => {
            assert!(!tight);
            assert_eq!(new_used, 11);
            assert_eq!(used, 11);
            assert!(<FlatList<Option<u8>> as Schema>::validate(&bytes[..11]).is_ok());
            let list = <FlatList<Option<u8>> as Schema>::open_ref(&bytes[..11], 0).unwrap();
            assert_eq!(list.len(), Ok(2));
            assert_eq!(list.get(0), Ok(Some(Some(payload_byte))));
            assert_eq!(list.get(1), Ok(Some(None)));
        }
    }
    kani::cover!(
        res.is_ok(),
        "splice_indexed produced valid 2-element FlatList<Option<u8>>"
    );
    kani::cover!(res.is_err(), "splice_indexed tight cap zero writes");
}

#[kani::proof]
#[kani::unwind(10)]
fn splice_indexed_reserve_exact_slot() {
    let mut backing = [0u8; 14];
    backing[0..4].copy_from_slice(&1u32.to_le_bytes());
    backing[4] = b'z';
    let before = backing;
    let mut used = 5u32;
    let val_len: u32 = kani::any();
    kani::assume(val_len <= 5);
    let dir_word = val_len.to_le_bytes();
    let cap: usize = if kani::any() { 10 } else { 14 };
    let res = splice_indexed_reserve(
        &mut used,
        0,
        &mut backing[..cap],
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
            assert_eq_slice(&backing[..cap], &before[..cap]);
            assert_eq!(used, 5);
        }
        Ok(slot) => {
            assert_eq!(slot.start, 8);
            assert_eq!(slot.end, 8 + val_len);
            assert_eq!(backing[(8 + val_len) as usize], b'z');
        }
    }
    kani::cover!(res.is_ok(), "splice_indexed_reserve returned exact slot");
    kani::cover!(res.is_err(), "splice_indexed_reserve zero writes on Err");
}

#[kani::proof]
#[kani::unwind(5)]
fn disjoint_indices_pair_exact_precedence() {
    let i: u32 = kani::any();
    let j: u32 = kani::any();
    let len: u32 = kani::any();
    let res = check_disjoint_indices(&[i, j], len);
    let expected = if i >= len {
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    } else if i == j {
        Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
    } else if j >= len {
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    } else {
        Ok(())
    };
    assert_eq!(res, expected);
    kani::cover!(res.is_ok(), "distinct pair in bounds");
    kani::cover!(
        res == Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET)),
        "duplicate pair rejected"
    );
    kani::cover!(
        res == Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET)),
        "oob pair rejected"
    );
}

#[kani::proof]
#[kani::unwind(6)]
fn disjoint_indices_triple_exact_precedence() {
    let a: u32 = kani::any();
    let b: u32 = kani::any();
    let c: u32 = kani::any();
    let len: u32 = kani::any();
    let res = check_disjoint_indices(&[a, b, c], len);
    let expected = if a >= len {
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    } else if a == b || a == c {
        Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
    } else if b >= len {
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    } else if b == c {
        Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
    } else if c >= len {
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    } else {
        Ok(())
    };
    assert_eq!(res, expected);
    kani::cover!(res.is_ok(), "distinct triple in bounds");
    kani::cover!(
        a < len && a == c && b >= len,
        "dup at i=0 precedes oob at i=1"
    );
}

#[kani::proof]
#[kani::unwind(12)]
fn flat_list_get_disjoint_mut_arbitrary_indices() {
    let vals: [u16; 3] = kani::any();
    let mut buf = [0u8; 10];
    buf[0..4].copy_from_slice(&3u32.to_le_bytes());
    buf[4..6].copy_from_slice(&vals[0].to_le_bytes());
    buf[6..8].copy_from_slice(&vals[1].to_le_bytes());
    buf[8..10].copy_from_slice(&vals[2].to_le_bytes());
    let before = buf;
    let mut used = 10u32;

    let i: u32 = kani::any();
    let j: u32 = kani::any();
    kani::assume(i <= 3 && j <= 3);

    let region = VarRegion::standalone_full(&mut buf, &mut used).unwrap();
    let mut list = FlatListMut::<u16>::from_region(region);
    let res = list.get_disjoint_mut([i, j]);
    if i >= 3 || j >= 3 {
        assert_eq!(
            res.err(),
            Some(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
        assert_eq!(buf, before);
    } else if i == j {
        assert_eq!(
            res.err(),
            Some(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
        );
        assert_eq!(buf, before);
    } else {
        let [mut a, mut b] = res.unwrap();
        let va = a.get();
        let vb = b.get();
        assert_eq!(va, vals[i as usize]);
        assert_eq!(vb, vals[j as usize]);
        a.set(vb);
        b.set(va);
        assert_eq!(list.get(i).unwrap(), Some(vals[j as usize]));
        assert_eq!(list.get(j).unwrap(), Some(vals[i as usize]));
    }
    kani::cover!(i == j && i < 3, "duplicate list index rejected");
    kani::cover!(i != j && i < 3 && j < 3, "distinct list pair swapped");
    kani::cover!(i == 3 || j == 3, "oob list index rejected");
}

#[kani::proof]
#[kani::unwind(8)]
fn flat_map_get_disjoint_mut_arbitrary_keys() {
    let v1: u16 = kani::any();
    let v2: u16 = kani::any();
    let mut buf = [0u8; 10];
    buf[0..4].copy_from_slice(&2u32.to_le_bytes());
    buf[4] = 10;
    buf[5..7].copy_from_slice(&v1.to_le_bytes());
    buf[7] = 20;
    buf[8..10].copy_from_slice(&v2.to_le_bytes());
    let mut used = 10u32;

    let k1: u8 = kani::any();
    let k2: u8 = kani::any();
    kani::assume((k1 == 10 || k1 == 20 || k1 == 30) && (k2 == 10 || k2 == 20 || k2 == 30));

    let region = VarRegion::standalone_full(&mut buf, &mut used).unwrap();
    let mut map = FlatMapMut::<u8, u16>::from_region(region);
    let res = map.get_disjoint_mut([&k1, &k2]);
    if k1 == 30 || k2 == 30 {
        assert_eq!(
            res.err(),
            Some(Error::new(ErrorKind::MissingKey, Error::NO_OFFSET))
        );
    } else if k1 == k2 {
        assert_eq!(
            res.err(),
            Some(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
        );
    } else {
        let [mut a, mut b] = res.unwrap();
        let va = a.get();
        let vb = b.get();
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

/// Builds a minimal valid 1-chunk 2-item ChunkedList ("aa", "bb") in 16 bytes:
/// [count=2:4][chunks=1:4][hdr=2:2][inner_end0=2:2]["aa"]["bb"] -> used=16.
fn two_item_chunked_fixture() -> [u8; 16] {
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&2u32.to_le_bytes());
    buf[4..8].copy_from_slice(&1u32.to_le_bytes());
    buf[8..10].copy_from_slice(&2u16.to_le_bytes());
    buf[10..12].copy_from_slice(&2u16.to_le_bytes());
    buf[12..16].copy_from_slice(b"aabb");
    buf
}

#[kani::proof]
#[kani::unwind(6)]
fn chunked_list_encode_validate_and_lookup_bounded() {
    let long0: bool = kani::any();
    let s0 = if long0 { "ab" } else { &"ab"[..1] };
    let init: &[&str] = &[s0, "y"];
    let len = <ChunkedList<Str, 4> as Schema>::measure(&init).unwrap() as usize;
    let mut buf = [0xA5u8; 18];
    <ChunkedList<Str, 4> as Schema>::encode(&init, &mut buf[1..1 + len]).unwrap();
    assert_eq!(buf[0], 0xA5);
    assert_eq!(buf[1 + len], 0xA5);

    let active = &buf[1..1 + len];
    let idx: u32 = kani::any();
    kani::assume(idx <= 2);
    let loc = chunked_list::lookup_item(active, idx, 4);
    if idx == 2 {
        assert_eq!(
            loc.err(),
            Some(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
    } else {
        let l = loc.unwrap();
        let expected = if idx == 0 {
            s0.as_bytes()
        } else {
            b"y".as_slice()
        };
        assert_eq_slice(
            &active[l.item_span.start as usize..l.item_span.end as usize],
            expected,
        );
    }
    kani::cover!(idx == 0 && long0, "lookup chunked item 0");
    kani::cover!(idx == 1 && !long0, "lookup chunked item 1");
    kani::cover!(idx == 2, "oob lookup rejected");
}

#[kani::proof]
#[kani::unwind(8)]
fn chunked_list_multi_chunk_span_and_lookup() {
    // B=1 forces 2 chunks for 2 items ("a", "bc").
    let init: &[&str] = &["a", "bc"];
    let len = <ChunkedList<Str, 1> as Schema>::measure(&init).unwrap() as usize;
    let mut buf = [0u8; 24];
    <ChunkedList<Str, 1> as Schema>::encode(&init, &mut buf[..len]).unwrap();
    let active = &buf[..len];
    assert_eq!(
        chunked_list::validate_chunked_list_structure(active, 1),
        Ok(2)
    );
    let cidx: u32 = kani::any();
    kani::assume(cidx <= 2);
    let cspan = chunked_list::chunk_span(active, cidx);
    if cidx == 2 {
        assert_eq!(
            cspan.err(),
            Some(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
    } else {
        let sp = cspan.unwrap();
        assert!(sp.start < sp.end && (sp.end as usize) <= len);
        let loc = chunked_list::lookup_item(active, cidx, 1).unwrap();
        assert_eq!(loc.chunk_idx, cidx);
        assert_eq!(loc.item_in_chunk, 0);
    }
    kani::cover!(cidx == 0, "multi-chunk 0 resolved");
    kani::cover!(cidx == 1, "multi-chunk 1 resolved");
    kani::cover!(cidx == 2, "oob chunk_span rejected");
}

#[kani::proof]
#[kani::unwind(6)]
fn chunked_list_corrupted_utf8_boundary_rejected() {
    let mut buf = two_item_chunked_fixture();
    // Corrupt either an inner UTF-8 byte or the inner boundary offset.
    let case: u8 = kani::any();
    kani::assume(case < 4);
    match case {
        0 => {}                                                // valid ("aa", "bb")
        1 => buf[12] = 0xFF,                                   // invalid UTF-8 byte
        2 => buf[10..12].copy_from_slice(&5u16.to_le_bytes()), // inner end > payload_len (4)
        _ => buf[12..16].copy_from_slice(b"a\xc3\xa9b"), // multi-byte UTF-8 split at offset 2!
    }
    let res = chunked_list::validate_chunked_str_list(&buf, 2);
    assert_eq!(res.is_ok(), case == 0);
    kani::cover!(case == 0 && res.is_ok(), "valid chunked UTF-8 accepted");
    kani::cover!(case == 1 && res.is_err(), "invalid UTF-8 byte rejected");
    kani::cover!(case == 2 && res.is_err(), "oob inner end rejected");
    kani::cover!(case == 3 && res.is_err(), "mid-codepoint boundary rejected");
}

#[kani::proof]
#[kani::unwind(8)]
fn paged_map_inline_encode_and_count_roundtrip() {
    let k0: u8 = kani::any();
    let k1: u8 = kani::any();
    let v0: u16 = kani::any();
    let v1: u16 = kani::any();
    let pairs = [(k0, v0), (k1, v1)];
    let init = pairs.as_slice();
    let meas = <PagedMap<u8, u16, 64> as Schema>::measure(&init);
    if k0 < k1 {
        let len = meas.unwrap() as usize;
        // 4 (hdr) + 2*6 (slots) + 2*(1+2) (payloads) = 22 bytes
        assert_eq!(len, 22);
        let mut buf = [0x5Au8; 24];
        <PagedMap<u8, u16, 64> as Schema>::encode(&init, &mut buf[1..1 + len]).unwrap();
        assert_eq!(buf[0], 0x5A);
        assert_eq!(buf[1 + len], 0x5A);
        assert_eq!(paged_map::count(&buf[1..1 + len]), Ok(2));
    } else {
        let expected_kind = if k0 == k1 {
            ErrorKind::DuplicateKey
        } else {
            ErrorKind::UnsortedKeys
        };
        assert_eq!(
            meas.err(),
            Some(Error::new(expected_kind, Error::NO_OFFSET))
        );
    }
    kani::cover!(k0 < k1, "sorted inline PagedMap encoded");
    kani::cover!(k0 == k1, "duplicate inline PagedMap keys rejected");
    kani::cover!(k0 > k1, "unsorted inline PagedMap keys rejected");
}

#[kani::proof]
#[kani::unwind(8)]
fn paged_set_inline_encode_and_count_roundtrip() {
    let k0: u8 = kani::any();
    let k1: u8 = kani::any();
    let keys = [k0, k1];
    let init = keys.as_slice();
    let meas = <PagedSet<u8, 64> as Schema>::measure(&init);
    if k0 < k1 {
        let len = meas.unwrap() as usize;
        // 4 (hdr) + 2*6 (slots) + 2*(1+0) (0-byte values) = 18 bytes
        assert_eq!(len, 18);
        let mut buf = [0xA5u8; 20];
        <PagedSet<u8, 64> as Schema>::encode(&init, &mut buf[1..1 + len]).unwrap();
        assert_eq!(buf[0], 0xA5);
        assert_eq!(buf[1 + len], 0xA5);
        assert_eq!(paged_map::count(&buf[1..1 + len]), Ok(2));
        // Verify both slots have exact 0-byte value length.
        assert_eq!(u16::from_le_bytes([buf[9], buf[10]]), 0);
        assert_eq!(u16::from_le_bytes([buf[15], buf[16]]), 0);
    } else {
        assert!(meas.is_err());
    }
    kani::cover!(k0 < k1, "sorted inline PagedSet encoded with 0-byte values");
    kani::cover!(k0 >= k1, "unsorted/dup PagedSet rejected");
}

#[kani::proof]
#[kani::unwind(5)]
fn flat_set_encode_validate_and_contains() {
    let k0: u8 = kani::any();
    let k1: u8 = kani::any();
    let keys = [k0, k1];
    let init = keys.as_slice();
    let meas = <FlatSet<u8> as Schema>::measure(&init);
    if k0 < k1 {
        assert_eq!(meas, Ok(6));
        let mut buf = [0x5Au8; 8];
        <FlatSet<u8> as Schema>::encode(&init, &mut buf[1..7]).unwrap();
        assert_eq!(buf[0], 0x5A);
        assert_eq!(buf[1], 2);
        assert_eq!(buf[2], 0);
        assert_eq!(buf[3], 0);
        assert_eq!(buf[4], 0);
        assert_eq!(buf[5], k0);
        assert_eq!(buf[6], k1);
        assert_eq!(buf[7], 0x5A);
        assert!(<FlatSet<u8> as Schema>::validate(&buf[1..7]).is_ok());
    } else {
        let expected_kind = if k0 == k1 {
            ErrorKind::DuplicateKey
        } else {
            ErrorKind::UnsortedKeys
        };
        assert_eq!(
            meas.err(),
            Some(Error::new(expected_kind, Error::NO_OFFSET))
        );
    }
    kani::cover!(k0 < k1, "FlatSet encoded and validated");
    kani::cover!(k0 == k1, "FlatSet duplicate key rejected");
    kani::cover!(k0 > k1, "FlatSet unsorted key rejected");
}

#[kani::proof]
#[kani::unwind(6)]
fn paged_map_init_empty_and_count() {
    let len: usize = kani::any();
    kani::assume(len <= 8);
    let mut buf = [0xAAu8; 8];
    let before = buf;
    let res = paged_map::init_empty(&mut buf[..len]);
    if len < 4 {
        assert_eq!(res, Err(Error::new(ErrorKind::Capacity, 0)));
        assert_eq_slice(&buf, &before);
    } else {
        assert_eq!(res, Ok(4));
        assert_eq!(&buf[..4], &[0, 0, 0, 0]);
        assert_eq!(&buf[4..], &before[4..]);
        assert_eq!(paged_map::count(&buf[..4]), Ok(0));
    }
    kani::cover!(len < 4, "short buffer rejected with zero writes");
    kani::cover!(
        len >= 4,
        "init_empty writes 4-byte inline root and preserves tail"
    );
}
