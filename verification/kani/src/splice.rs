//! Bounded checks of the v0.7 splice kernel (`DirRun::new_u32` & `DirRun::new_u16`),
//! disjoint index checks, `ListMut`/`MapMut` `get_disjoint_mut`, `chunked_list` widening,
//! and unified `List<Str>`, `Map<Str, u64>`, `Map<Str, Str>`, and `Set<Str>`.

use blubber::collections::{ListMut, MapMut};
use blubber::handles::VarRegion;
use blubber::prelude::*;
use blubber_core::chunked_list::{self, DEFAULT_CHUNK_SIZE, NARROW_PAYLOAD_LIMIT, WIDE_CHUNK_FLAG};
use blubber_core::disjoint::check_disjoint_indices;
use blubber_core::splice::{splice_indexed, splice_region, splice_reserve, CountPatch, DirRun};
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

    let run = DirRun::new_u32(0, 1, 4, init_used - 4, false);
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

    let run = DirRun::new_u32(run_offset, run_count, 4, 14, false);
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
    let parent_run = DirRun::new_u32(0, 1, 4, 11, false);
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
fn splice_dir_run_u16_narrow_shift_and_limit_guard() {
    let overflow_narrow: bool = kani::any();
    let mut buf = [0u8; 10];
    let init_end: u16 = if overflow_narrow {
        NARROW_PAYLOAD_LIMIT as u16
    } else {
        2u16
    };
    buf[0..2].copy_from_slice(&init_end.to_le_bytes());
    buf[2..6].copy_from_slice(b"abcd");
    let before = buf;
    let mut used = 6u32;

    let grow: bool = kani::any();
    let repl: &[u8] = if grow { b"xyz" } else { b"x" };
    let run = DirRun::new_u16(0, 1, NARROW_PAYLOAD_LIMIT, false);
    let res = splice_region(
        &mut used,
        0,
        &mut buf,
        Span { start: 2, end: 4 },
        repl,
        None,
        &[run],
    );
    if overflow_narrow && grow {
        assert!(res.is_err());
        assert_eq_slice(&buf, &before);
        assert_eq!(used, 6);
    } else {
        let new_used = res.unwrap();
        let expected_used = if grow { 7 } else { 5 };
        assert_eq!(new_used, expected_used);
        let expected_end = if grow { init_end + 1 } else { init_end - 1 };
        assert_eq!(u16::from_le_bytes([buf[0], buf[1]]), expected_end);
        assert_eq!(buf[2], b'x');
        assert_eq!(buf[2 + repl.len()], b'c');
        assert_eq!(buf[2 + repl.len() + 1], b'd');
    }
    kani::cover!(
        overflow_narrow && grow && res.is_err(),
        "DirRun::new_u16 rejects overflow past NARROW_PAYLOAD_LIMIT with zero writes"
    );
    kani::cover!(
        !overflow_narrow && grow && res.is_ok(),
        "DirRun::new_u16 grows narrow end cleanly"
    );
    kani::cover!(
        !overflow_narrow && !grow && res.is_ok(),
        "DirRun::new_u16 shrinks narrow end cleanly"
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
            assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 2);
            assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
            assert_eq!(bytes[8], 1);
            assert_eq!(bytes[9], payload_byte);
            assert_eq!(bytes[10], 0);
        }
    }
    kani::cover!(
        res.is_ok(),
        "splice_indexed inserted 2-byte item + dir word"
    );
    kani::cover!(res.is_err(), "splice_indexed tight cap zero writes");
}

#[kani::proof]
#[kani::unwind(10)]
fn splice_reserve_exact_slot() {
    let mut backing = [0u8; 14];
    backing[0..4].copy_from_slice(&2u32.to_le_bytes());
    backing[4] = b'a';
    backing[5] = b'b';
    backing[6] = b'z';
    let before = backing;
    let mut used = 7u32;
    let repl_len: u32 = kani::any();
    kani::assume(repl_len <= 6);
    let cap: usize = if kani::any() { 9 } else { 14 };
    let run = DirRun::new_u32(0, 1, 4, 3, false);
    let res = splice_reserve(
        &mut used,
        0,
        &mut backing[..cap],
        Span { start: 4, end: 6 },
        repl_len,
        None,
        &[run],
    );
    match res {
        Err(_) => {
            assert_eq_slice(&backing[..cap], &before[..cap]);
            assert_eq!(used, 7);
        }
        Ok(slot) => {
            assert_eq!(slot.start, 4);
            assert_eq!(slot.end, 4 + repl_len);
            assert_eq!(used, 5 + repl_len);
            assert_eq!(
                u32::from_le_bytes(backing[0..4].try_into().unwrap()),
                repl_len
            );
            assert_eq!(backing[(4 + repl_len) as usize], b'z');
        }
    }
    kani::cover!(res.is_ok(), "splice_reserve returned exact slot");
    kani::cover!(res.is_err(), "splice_reserve zero writes on Err");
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
fn list_get_disjoint_mut_arbitrary_indices() {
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
    let mut list = ListMut::<u16>::from_region(region);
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
fn map_get_disjoint_mut_arbitrary_keys() {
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
    let mut map = MapMut::<u8, u16>::from_region(region);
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

/// Builds a minimal valid 1-chunk 2-item chunked list ("aa", "bb") in 16 bytes:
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
    let len = <List<Str> as Schema>::measure(&init).unwrap() as usize;
    let mut buf = [0xA5u8; 18];
    <List<Str> as Schema>::encode(&init, &mut buf[1..1 + len]).unwrap();
    assert_eq!(buf[0], 0xA5);
    assert_eq!(buf[1 + len], 0xA5);

    let active = &buf[1..1 + len];
    let idx: u32 = kani::any();
    kani::assume(idx <= 2);
    let loc = chunked_list::lookup_item(active, idx, DEFAULT_CHUNK_SIZE);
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
fn chunked_list_multi_chunk_meta_and_lookup() {
    // 2 chunks (B = 1): [count=2:4][chunks=2:4][cum0=1:4][end0=3:4][hdr=1:2]["a"][hdr=1:2]["bc"] = 23 B
    let mut buf = [0u8; 23];
    buf[0..4].copy_from_slice(&2u32.to_le_bytes());
    buf[4..8].copy_from_slice(&2u32.to_le_bytes());
    buf[8..12].copy_from_slice(&1u32.to_le_bytes());
    buf[12..16].copy_from_slice(&3u32.to_le_bytes());
    buf[16..18].copy_from_slice(&1u16.to_le_bytes());
    buf[18] = b'a';
    buf[19..21].copy_from_slice(&1u16.to_le_bytes());
    buf[21..23].copy_from_slice(b"bc");
    assert_eq!(
        chunked_list::validate_chunked_list_structure(&buf, 1),
        Ok(2)
    );
    let cidx: u32 = kani::any();
    kani::assume(cidx <= 2);
    let meta = chunked_list::read_chunk_meta(&buf, 1, cidx);
    if cidx == 2 {
        assert_eq!(
            meta.err(),
            Some(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
    } else {
        let m = meta.unwrap();
        assert!(m.chunk_start < m.chunk_end && (m.chunk_end as usize) <= buf.len());
        let loc = chunked_list::lookup_item(&buf, cidx, 1).unwrap();
        assert_eq!(loc.chunk_idx, cidx);
        assert_eq!(loc.chunk_span.start, m.chunk_start);
        assert_eq!(loc.chunk_span.end, m.chunk_end);
        assert_eq!(loc.item_in_chunk, 0);
    }
    kani::cover!(cidx == 0, "multi-chunk 0 resolved");
    kani::cover!(cidx == 1, "multi-chunk 1 resolved");
    kani::cover!(cidx == 2, "oob read_chunk_meta rejected");
}

#[kani::proof]
#[kani::unwind(6)]
fn chunked_list_corrupted_utf8_boundary_rejected() {
    let mut buf = two_item_chunked_fixture();
    let case: u8 = kani::any();
    kani::assume(case < 4);
    match case {
        0 => {}                                                // valid ("aa", "bb")
        1 => buf[12] = 0xFF,                                   // invalid UTF-8 byte
        2 => buf[10..12].copy_from_slice(&5u16.to_le_bytes()), // inner end > payload_len (4)
        _ => buf[12..16].copy_from_slice(b"a\xc3\xa9b"),       // multi-byte UTF-8 split at offset 2
    }
    let res = chunked_list::validate_chunked_str_list(&buf, 2);
    assert_eq!(res.is_ok(), case == 0);
    kani::cover!(case == 0 && res.is_ok(), "valid chunked UTF-8 accepted");
    kani::cover!(case == 1 && res.is_err(), "invalid UTF-8 byte rejected");
    kani::cover!(case == 2 && res.is_err(), "oob inner end rejected");
    kani::cover!(case == 3 && res.is_err(), "mid-codepoint boundary rejected");
}

#[kani::proof]
#[kani::unwind(6)]
fn chunked_widen_in_place_and_theorem_a() {
    let tight: bool = kani::any();
    let mut buf = [0u8; 18];
    buf[..16].copy_from_slice(&two_item_chunked_fixture());
    let before = buf;
    if tight {
        let res = chunked_list::widen_chunk_in_place(&mut buf[..17], 16, DEFAULT_CHUNK_SIZE, 0);
        assert!(res.is_err());
        assert_eq_slice(&buf[..17], &before[..17]);
    } else {
        let (new_used, dir_growth) =
            chunked_list::widen_chunk_in_place(&mut buf[..18], 16, DEFAULT_CHUNK_SIZE, 0).unwrap();
        assert_eq!(dir_growth, 2);
        assert_eq!(new_used, 18);
        let hdr = u16::from_le_bytes([buf[8], buf[9]]);
        assert_eq!(hdr, 2 | WIDE_CHUNK_FLAG);
        assert_eq!(u32::from_le_bytes(buf[10..14].try_into().unwrap()), 2);
        assert_eq!(buf[14], b'a');
        assert_eq!(buf[15], b'a');
        assert_eq!(buf[16], b'b');
        assert_eq!(buf[17], b'b');
    }
    kani::cover!(!tight, "narrow chunk widened cleanly");
    kani::cover!(tight, "tight cap widen rejected with zero writes");
}

#[kani::proof]
#[kani::unwind(6)]
fn chunked_list_reserve_insert_at_and_theorem_a() {
    let tight: bool = kani::any();
    let local_idx: u16 = kani::any();
    kani::assume(local_idx <= 2);
    let mut buf = [0u8; 20];
    buf[..16].copy_from_slice(&two_item_chunked_fixture());
    let before = buf;
    if tight {
        // Needs +2 (u16 inner end) + 2 ("cc") = +4 => 20 bytes; 19 bytes must fail cleanly.
        let res = chunked_list::reserve_insert_item_at(
            &mut buf[..19],
            16,
            DEFAULT_CHUNK_SIZE,
            0,
            local_idx,
            2,
        );
        assert!(res.is_err());
        assert_eq_slice(&buf[..19], &before[..19]);
    } else {
        let (new_used, slot) = chunked_list::reserve_insert_item_at(
            &mut buf[..20],
            16,
            DEFAULT_CHUNK_SIZE,
            0,
            local_idx,
            2,
        )
        .unwrap();
        assert_eq!(new_used, 20);
        assert_eq!(slot.end - slot.start, 2);
        buf[slot.start as usize] = b'c';
        buf[slot.start as usize + 1] = b'c';
        assert_eq!(chunked_list::read_outer_header(&buf), Ok((3, 1)));
        let loc =
            chunked_list::lookup_item(&buf, u32::from(local_idx), DEFAULT_CHUNK_SIZE).unwrap();
        assert_eq!(loc.item_span, slot);
        assert_eq!(buf[loc.item_span.start as usize], b'c');
        assert_eq!(buf[loc.item_span.start as usize + 1], b'c');
    }
    kani::cover!(!tight && local_idx == 0, "chunked reserve_insert at front");
    kani::cover!(!tight && local_idx == 1, "chunked reserve_insert in middle");
    kani::cover!(!tight && local_idx == 2, "chunked reserve_insert at back");
    kani::cover!(tight, "tight cap reserve_insert rejected with zero writes");
}

#[kani::proof]
#[kani::unwind(5)]
fn set_fixed_encode_validate_and_contains() {
    let k0: u8 = kani::any();
    let k1: u8 = kani::any();
    let keys = [k0, k1];
    let init = keys.as_slice();
    let meas = <Set<u8> as Schema>::measure(&init);
    if k0 < k1 {
        assert_eq!(meas, Ok(6));
        let mut buf = [0x5Au8; 8];
        <Set<u8> as Schema>::encode(&init, &mut buf[1..7]).unwrap();
        assert_eq!(buf[0], 0x5A);
        assert_eq!(buf[1], 2);
        assert_eq!(buf[2], 0);
        assert_eq!(buf[3], 0);
        assert_eq!(buf[4], 0);
        assert_eq!(buf[5], k0);
        assert_eq!(buf[6], k1);
        assert_eq!(buf[7], 0x5A);
        assert!(<Set<u8> as Schema>::validate(&buf[1..7]).is_ok());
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
    kani::cover!(k0 < k1, "Set<u8> encoded and validated");
    kani::cover!(k0 == k1, "Set<u8> duplicate key rejected");
    kani::cover!(k0 > k1, "Set<u8> unsorted key rejected");
}

#[kani::proof]
#[kani::unwind(10)]
fn unified_map_str_u64_encode_and_ordering() {
    let order: u8 = kani::any();
    kani::assume(order < 3);
    let v0: u64 = kani::any();
    let v1: u64 = kani::any();
    let pairs: [(&str, u64); 2] = match order {
        0 => [("a", v0), ("b", v1)],
        1 => [("a", v0), ("a", v1)],
        _ => [("b", v0), ("a", v1)],
    };
    let init = pairs.as_slice();
    let meas = <Map<Str, u64> as Schema>::measure(&init);
    match order {
        0 => {
            // 8 (outer hdr) + 2 (chunk hdr) + 2 (inner_end0) + (1+8) + (1+8) = 30 B
            assert_eq!(meas, Ok(30));
            let mut buf = [0x5Au8; 32];
            <Map<Str, u64> as Schema>::encode(&init, &mut buf[1..31]).unwrap();
            assert_eq!(buf[0], 0x5A);
            assert_eq!(buf[31], 0x5A);
            assert_eq!(chunked_list::read_outer_header(&buf[1..31]), Ok((2, 1)));
            assert_eq!(buf[13], b'a');
            assert_eq!(u64::from_le_bytes(buf[14..22].try_into().unwrap()), v0);
            assert_eq!(buf[22], b'b');
            assert_eq!(u64::from_le_bytes(buf[23..31].try_into().unwrap()), v1);
        }
        1 => assert_eq!(
            meas.err(),
            Some(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
        ),
        _ => assert_eq!(
            meas.err(),
            Some(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET))
        ),
    }
    kani::cover!(order == 0, "Map<Str, u64> sorted encode");
    kani::cover!(order == 1, "Map<Str, u64> duplicate key rejected");
    kani::cover!(order == 2, "Map<Str, u64> unsorted key rejected");
}

#[kani::proof]
#[kani::unwind(6)]
fn unified_map_str_str_encode_and_ordering() {
    let order: u8 = kani::any();
    kani::assume(order < 3);
    let pairs: [(&str, &str); 2] = match order {
        0 => [("a", "x"), ("b", "yz")],
        1 => [("a", "x"), ("a", "yz")],
        _ => [("b", "x"), ("a", "yz")],
    };
    let init = pairs.as_slice();
    let meas = <Map<Str, Str> as Schema>::measure(&init);
    match order {
        0 => {
            // 8 (outer) + 2 (hdr) + 2 (inner_end0) + (1 klen + 1 "a" + 1 "x") + (1 klen + 1 "b" + 2 "yz") = 19 B
            assert_eq!(meas, Ok(19));
            let mut buf = [0x5Au8; 21];
            <Map<Str, Str> as Schema>::encode(&init, &mut buf[1..20]).unwrap();
            assert_eq!(buf[0], 0x5A);
            assert_eq!(buf[20], 0x5A);
            assert_eq!(chunked_list::read_outer_header(&buf[1..20]), Ok((2, 1)));
            // Entry 0 at buf[13..16]: [klen=1, 'a', 'x']
            assert_eq!(buf[13], 1);
            assert_eq!(buf[14], b'a');
            assert_eq!(buf[15], b'x');
            // Entry 1 at buf[16..20]: [klen=1, 'b', 'y', 'z']
            assert_eq!(buf[16], 1);
            assert_eq!(buf[17], b'b');
            assert_eq!(buf[18], b'y');
            assert_eq!(buf[19], b'z');
        }
        1 => assert_eq!(
            meas.err(),
            Some(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
        ),
        _ => assert_eq!(
            meas.err(),
            Some(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET))
        ),
    }
    kani::cover!(order == 0, "Map<Str, Str> sorted encode with 1B klen");
    kani::cover!(order == 1, "Map<Str, Str> duplicate key rejected");
    kani::cover!(order == 2, "Map<Str, Str> unsorted key rejected");
}

#[kani::proof]
#[kani::unwind(6)]
fn unified_set_str_encode_and_ordering() {
    let order: u8 = kani::any();
    kani::assume(order < 3);
    match order {
        0 => {
            let init: &[&str] = &["a", "bc"];
            // 8 (outer hdr) + 2 (chunk hdr) + 2 (inner_end0) + 1 ("a") + 2 ("bc") = 15 B
            assert_eq!(<Set<Str> as Schema>::measure(&init), Ok(15));
            let mut buf = [0xA5u8; 17];
            <Set<Str> as Schema>::encode(&init, &mut buf[1..16]).unwrap();
            assert_eq!(buf[0], 0xA5);
            assert_eq!(buf[16], 0xA5);
            assert_eq!(chunked_list::read_outer_header(&buf[1..16]), Ok((2, 1)));
            assert_eq!(buf[13], b'a');
            assert_eq!(buf[14], b'b');
            assert_eq!(buf[15], b'c');
        }
        1 => {
            let init: &[&str] = &["a", "a"];
            assert_eq!(
                <Set<Str> as Schema>::measure(&init).err(),
                Some(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET))
            );
        }
        _ => {
            let init: &[&str] = &["bc", "a"];
            assert_eq!(
                <Set<Str> as Schema>::measure(&init).err(),
                Some(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET))
            );
        }
    }
    kani::cover!(order == 0, "Set<Str> sorted encode");
    kani::cover!(order == 1, "Set<Str> duplicate key rejected");
    kani::cover!(order == 2, "Set<Str> unsorted key rejected");
}
