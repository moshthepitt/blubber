//! Comprehensive differential, boundary, UTF-8, and Theorem A tests for Wire Format v2
//! `ChunkedList<B=32>` primitives in `blubber_core::chunked_list`.

use blubber_core::chunked_list::{
    chunk_span, lookup_item, push_item, remove_item, replace_item, split_chunk_in_place,
    validate_chunked_list_structure, validate_chunked_str_list, CHUNK_COUNT_MASK,
    DEFAULT_CHUNK_SIZE, NARROW_PAYLOAD_LIMIT, WIDE_CHUNK_FLAG,
};
use blubber_core::{Error, ErrorKind};

fn init_empty(cap: usize) -> (Vec<u8>, u32) {
    assert!(cap >= 4);
    let mut buf = vec![0xAAu8; cap];
    buf[0..4].copy_from_slice(&0u32.to_le_bytes());
    (buf, 4)
}

fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn write_u16_le(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn write_u32_le(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn assert_matches_oracle(buf: &[u8], used_len: u32, oracle: &[Vec<u8>], max_chunk_items: u16) {
    let region = &buf[..used_len as usize];
    let count = validate_chunked_list_structure(region, max_chunk_items)
        .expect("list structure must remain valid");
    assert_eq!(count as usize, oracle.len());

    if oracle.is_empty() {
        assert_eq!(used_len, 4);
        assert_eq!(
            lookup_item(region, 0, max_chunk_items),
            Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
        assert_eq!(
            chunk_span(region, 0),
            Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
        return;
    }

    let chunk_count = read_u32_le(region, 4);
    assert!(chunk_count >= 1);
    for c in 0..chunk_count {
        let sp = chunk_span(region, c).expect("chunk_span must succeed");
        assert!(sp.start < sp.end && sp.end <= used_len);
    }
    assert_eq!(
        chunk_span(region, chunk_count),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );

    for (i, exp) in oracle.iter().enumerate() {
        let loc = lookup_item(region, i as u32, max_chunk_items)
            .expect("lookup_item must succeed for valid index");
        assert!(loc.chunk_idx < chunk_count);
        assert_eq!(chunk_span(region, loc.chunk_idx).unwrap(), loc.chunk_span);
        assert!(loc.chunk_span.start <= loc.item_span.start);
        assert!(loc.item_span.start <= loc.item_span.end);
        assert!(loc.item_span.end <= loc.chunk_span.end);
        assert!(loc.item_in_chunk < loc.chunk_items);
        assert!(loc.chunk_items <= max_chunk_items);
        let got = &region[loc.item_span.start as usize..loc.item_span.end as usize];
        assert_eq!(got, exp.as_slice(), "mismatch at item {i}");
    }
    assert_eq!(
        lookup_item(region, oracle.len() as u32, max_chunk_items),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
}

#[test]
fn lifecycle_push_100_replace_and_remove_to_empty() {
    let (mut buf, mut used) = init_empty(16_384);
    let mut oracle: Vec<Vec<u8>> = Vec::new();
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert_eq!(
        validate_chunked_str_list(&buf[..used as usize], DEFAULT_CHUNK_SIZE),
        Ok(0)
    );

    // Push 100 UTF-8 items (including empty and multi-byte scalars) across 4 chunks.
    for i in 0u32..100 {
        let s = if i % 11 == 0 {
            String::new()
        } else if i % 5 == 0 {
            format!("héllo-λ-🚀-{i:03}")
        } else {
            format!("item-{i:03}")
        };
        used = push_item(&mut buf, used, s.as_bytes(), DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(s.into_bytes());
        assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    }
    assert_eq!(
        validate_chunked_str_list(&buf[..used as usize], DEFAULT_CHUNK_SIZE),
        Ok(100)
    );
    assert_eq!(read_u32_le(&buf, 4), 4); // 32 + 32 + 32 + 4

    // Equal-length fast-path replace (front, middle, back).
    for &idx in &[0u32, 31, 32, 63, 64, 99] {
        let old_len = oracle[idx as usize].len();
        let replacement = vec![b'Z'; old_len];
        let before_used = used;
        used = replace_item(&mut buf, used, idx, &replacement, DEFAULT_CHUNK_SIZE).unwrap();
        assert_eq!(used, before_used);
        oracle[idx as usize] = replacement;
        assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    }

    // Grow and shrink replacements across chunks.
    for &idx in &[0u32, 15, 31, 32, 50, 95, 99] {
        let grown = format!("much-longer-replacement-payload-for-index-{idx}-🌟").into_bytes();
        used = replace_item(&mut buf, used, idx, &grown, DEFAULT_CHUNK_SIZE).unwrap();
        oracle[idx as usize] = grown;
        assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);

        let shrunk = if idx % 2 == 0 {
            b"".to_vec()
        } else {
            b"x".to_vec()
        };
        used = replace_item(&mut buf, used, idx, &shrunk, DEFAULT_CHUNK_SIZE).unwrap();
        oracle[idx as usize] = shrunk;
        assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    }
    assert_eq!(
        validate_chunked_str_list(&buf[..used as usize], DEFAULT_CHUNK_SIZE),
        Ok(100)
    );

    // Remove alternating front, middle, and back down to 0!
    let mut step = 0usize;
    while !oracle.is_empty() {
        let idx = match step % 3 {
            0 => 0,
            1 => oracle.len() / 2,
            _ => oracle.len() - 1,
        };
        used = remove_item(&mut buf, used, idx as u32, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.remove(idx);
        assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
        step += 1;
    }
    assert_eq!(used, 4);
    assert_eq!(&buf[0..4], &0u32.to_le_bytes());
}

#[test]
fn narrow_wide_boundary_push_replace_and_remove() {
    let (mut buf, mut used) = init_empty(100_000);
    let mut oracle: Vec<Vec<u8>> = Vec::new();

    // Push 3 items totaling exactly NARROW_PAYLOAD_LIMIT (32_767 B): still narrow!
    let a = vec![b'a'; 10_000];
    let b = vec![b'b'; 10_000];
    let c = vec![b'c'; 12_767];
    for item in [&a, &b, &c] {
        used = push_item(&mut buf, used, item, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(item.clone());
    }
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        !lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // Push 1 more byte -> crosses 32_767 -> promotes narrow u16 to wide u32!
    used = push_item(&mut buf, used, b"d", DEFAULT_CHUNK_SIZE).unwrap();
    oracle.push(b"d".to_vec());
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // Remove 1-byte item -> payload drops back to 32_767 -> demotes wide u32 to narrow u16!
    used = remove_item(&mut buf, used, 3, DEFAULT_CHUNK_SIZE).unwrap();
    oracle.remove(3);
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        !lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // Replace item 1 (10_000 B -> 10_001 B) -> promotes narrow u16 to wide u32!
    let b_big = vec![b'B'; 10_001];
    used = replace_item(&mut buf, used, 1, &b_big, DEFAULT_CHUNK_SIZE).unwrap();
    oracle[1] = b_big;
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&buf[..used as usize], 1, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // Replace item 1 (10_001 B -> 10 B) -> demotes wide u32 back to narrow u16!
    let b_small = vec![b's'; 10];
    used = replace_item(&mut buf, used, 1, &b_small, DEFAULT_CHUNK_SIZE).unwrap();
    oracle[1] = b_small;
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        !lookup_item(&buf[..used as usize], 1, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // Push a single item > 32_767 B into an empty list -> initial 1-item wide chunk!
    let (mut ebuf, mut eused) = init_empty(40_000);
    let huge = vec![b'H'; (NARROW_PAYLOAD_LIMIT + 1) as usize];
    eused = push_item(&mut ebuf, eused, &huge, DEFAULT_CHUNK_SIZE).unwrap();
    assert_matches_oracle(&ebuf, eused, &[huge], DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&ebuf[..eused as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
}

#[test]
fn split_chunk_all_five_width_transitions_and_large_rotation_fallback() {
    // 1. u16 -> (u16, u16) across first, middle, and last chunks
    let (mut buf, mut used) = init_empty(16_384);
    let mut oracle = Vec::new();
    for i in 0..80 {
        let s = format!("narrow-{i:03}").into_bytes();
        used = push_item(&mut buf, used, &s, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(s);
    }
    // Split middle chunk (idx 1), then first (idx 0), then last.
    used = split_chunk_in_place(&mut buf, used, 1, DEFAULT_CHUNK_SIZE).unwrap();
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    used = split_chunk_in_place(&mut buf, used, 0, DEFAULT_CHUNK_SIZE).unwrap();
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    let last_c = read_u32_le(&buf, 4) - 1;
    used = split_chunk_in_place(&mut buf, used, last_c, DEFAULT_CHUNK_SIZE).unwrap();
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);

    // 2. u32 -> (u16, u16) shrinking split (32 * 1200 = 38_400 B -> two 19_200 B narrow chunks)
    // Add a trailing chunk too so outer-suffix patching on shrink is exercised!
    let (mut buf, mut used) = init_empty(90_000);
    let mut oracle = Vec::new();
    for i in 0u8..36 {
        let len = if i < 32 { 1200 } else { 15 };
        let mut v = vec![b'a' + (i % 26); len];
        v[0] = b'0' + (i % 10);
        used = push_item(&mut buf, used, &v, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(v);
    }
    assert!(
        lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    let before = used;
    used = split_chunk_in_place(&mut buf, used, 0, DEFAULT_CHUNK_SIZE).unwrap();
    assert!(
        used < before,
        "u32 -> (u16, u16) split should shrink total bytes"
    );
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        !lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    assert!(
        !lookup_item(&buf[..used as usize], 16, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // 3. u32 -> (u32, u16) asymmetric split
    let (mut buf, mut used) = init_empty(90_000);
    let mut oracle = Vec::new();
    for i in 0u8..35 {
        let len = if i < 16 { 2500 } else { 100 };
        let v = vec![b'A' + (i % 26); len];
        used = push_item(&mut buf, used, &v, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(v);
    }
    used = split_chunk_in_place(&mut buf, used, 0, DEFAULT_CHUNK_SIZE).unwrap();
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    assert!(
        !lookup_item(&buf[..used as usize], 16, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // 4. u32 -> (u16, u32) reverse asymmetric split (including zero-byte left items!)
    let (mut buf, mut used) = init_empty(90_000);
    let mut oracle = Vec::new();
    for i in 0u8..35 {
        let len = if i < 16 {
            0
        } else if i < 32 {
            2500
        } else {
            50
        };
        let v = vec![b'a' + (i % 26); len];
        used = push_item(&mut buf, used, &v, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(v);
    }
    used = split_chunk_in_place(&mut buf, used, 0, DEFAULT_CHUNK_SIZE).unwrap();
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        !lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    assert!(
        lookup_item(&buf[..used as usize], 16, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // 5. u32 -> (u32, u32) both halves remain wide
    let (mut buf, mut used) = init_empty(120_000);
    let mut oracle = Vec::new();
    for i in 0u8..34 {
        let len = if i < 32 { 2500 } else { 20 };
        let v = vec![b'0' + (i % 10); len];
        used = push_item(&mut buf, used, &v, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(v);
    }
    used = split_chunk_in_place(&mut buf, used, 0, DEFAULT_CHUNK_SIZE).unwrap();
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    assert!(
        lookup_item(&buf[..used as usize], 16, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // 6. Large chunk (max_chunk_items = 100, n = 80) exercises `R_new > 64` 3-reversal fallback!
    let (mut buf, mut used) = init_empty(32_768);
    let mut oracle = Vec::new();
    for i in 0u32..85 {
        let v = format!("big-chunk-item-{i:03}").into_bytes();
        used = push_item(&mut buf, used, &v, 100).unwrap();
        oracle.push(v);
    }
    used = split_chunk_in_place(&mut buf, used, 0, 100).unwrap();
    assert_matches_oracle(&buf, used, &oracle, 100);
}

#[test]
fn max_chunk_items_one_works_end_to_end() {
    let (mut buf, mut used) = init_empty(4096);
    let mut oracle = Vec::new();
    for i in 0u32..10 {
        let v = format!("solo-{i}").into_bytes();
        used = push_item(&mut buf, used, &v, 1).unwrap();
        oracle.push(v);
        assert_matches_oracle(&buf, used, &oracle, 1);
    }
    assert_eq!(read_u32_le(&buf, 4), 10);
    // Cannot split a 1-item chunk (Theorem A: buf unchanged).
    let snap = buf.clone();
    assert_eq!(
        split_chunk_in_place(&mut buf, used, 0, 1),
        Err(Error::new(
            ErrorKind::InvalidBoundary,
            chunk_span(&snap[..used as usize], 0).unwrap().start
        ))
    );
    assert_eq!(buf, snap);

    // Replace & remove down to empty.
    used = replace_item(&mut buf, used, 5, b"replaced-solo-5", 1).unwrap();
    oracle[5] = b"replaced-solo-5".to_vec();
    assert_matches_oracle(&buf, used, &oracle, 1);
    while !oracle.is_empty() {
        let idx = oracle.len() / 2;
        used = remove_item(&mut buf, used, idx as u32, 1).unwrap();
        oracle.remove(idx);
        assert_matches_oracle(&buf, used, &oracle, 1);
    }
    assert_eq!(used, 4);
}

#[test]
fn pseudo_random_differential_fuzz_against_oracle() {
    let mut seed: u64 = 0xDEAD_BEEF_CAFE_BABE;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for &max_chunk in &[2u16, 4, 8, 32, 70] {
        let (mut buf, mut used) = init_empty(131_072);
        let mut oracle: Vec<Vec<u8>> = Vec::new();

        for _step in 0..250 {
            let op = next_u64() % 10;
            match op {
                0..=3 => {
                    // Push
                    let len = (next_u64() % 48) as usize;
                    let item: Vec<u8> = (0..len).map(|_| b'a' + (next_u64() % 26) as u8).collect();
                    used = push_item(&mut buf, used, &item, max_chunk).unwrap();
                    oracle.push(item);
                }
                4..=6 if !oracle.is_empty() => {
                    // Replace (equal, grow, shrink, or empty)
                    let idx = (next_u64() as usize) % oracle.len();
                    let len = match next_u64() % 4 {
                        0 => 0,
                        1 => oracle[idx].len(),
                        2 => oracle[idx].len() + 1 + (next_u64() % 40) as usize,
                        _ => (next_u64() % 10) as usize,
                    };
                    let item: Vec<u8> = (0..len).map(|_| b'A' + (next_u64() % 26) as u8).collect();
                    used = replace_item(&mut buf, used, idx as u32, &item, max_chunk).unwrap();
                    oracle[idx] = item;
                }
                7..=8 if !oracle.is_empty() => {
                    // Remove
                    let idx = (next_u64() as usize) % oracle.len();
                    used = remove_item(&mut buf, used, idx as u32, max_chunk).unwrap();
                    oracle.remove(idx);
                }
                _ if !oracle.is_empty() => {
                    // Split a random chunk with >= 2 items if any
                    let chunk_count = read_u32_le(&buf, 4);
                    let c = (next_u64() as u32) % chunk_count;
                    let sp = chunk_span(&buf[..used as usize], c).unwrap();
                    let n = read_u16_le(&buf, sp.start as usize) & CHUNK_COUNT_MASK;
                    if n >= 2 {
                        used = split_chunk_in_place(&mut buf, used, c, max_chunk).unwrap();
                    }
                }
                _ => {
                    let len = (next_u64() % 24) as usize;
                    let item: Vec<u8> = (0..len).map(|_| b'a' + (next_u64() % 26) as u8).collect();
                    used = push_item(&mut buf, used, &item, max_chunk).unwrap();
                    oracle.push(item);
                }
            }
            assert_matches_oracle(&buf, used, &oracle, max_chunk);
        }
    }
}

#[test]
fn utf8_validation_and_split_codepoint_rejection() {
    // 2-byte "é" = [0xC3, 0xA9] split across 2 items!
    let (mut buf, mut used) = init_empty(512);
    used = push_item(&mut buf, used, &[0xC3], DEFAULT_CHUNK_SIZE).unwrap();
    used = push_item(&mut buf, used, &[0xA9], DEFAULT_CHUNK_SIZE).unwrap();
    assert_eq!(
        validate_chunked_list_structure(&buf[..used as usize], DEFAULT_CHUNK_SIZE),
        Ok(2)
    );
    let err = validate_chunked_str_list(&buf[..used as usize], DEFAULT_CHUNK_SIZE).unwrap_err();
    assert!(matches!(
        err,
        Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        }
    ));

    // 3-byte "€" = [0xE2, 0x82, 0xAC] split at byte 1 and byte 2!
    let (mut buf, mut used) = init_empty(512);
    used = push_item(&mut buf, used, &[0xE2, 0x82], DEFAULT_CHUNK_SIZE).unwrap();
    used = push_item(&mut buf, used, &[0xAC], DEFAULT_CHUNK_SIZE).unwrap();
    assert!(validate_chunked_list_structure(&buf[..used as usize], DEFAULT_CHUNK_SIZE).is_ok());
    assert!(matches!(
        validate_chunked_str_list(&buf[..used as usize], DEFAULT_CHUNK_SIZE),
        Err(Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        })
    ));

    // 4-byte "🚀" = [0xF0, 0x9F, 0x9A, 0x80] split across 4 items!
    let (mut buf, mut used) = init_empty(512);
    for &b in &[0xF0u8, 0x9F, 0x9A, 0x80] {
        used = push_item(&mut buf, used, &[b], DEFAULT_CHUNK_SIZE).unwrap();
    }
    assert!(validate_chunked_list_structure(&buf[..used as usize], DEFAULT_CHUNK_SIZE).is_ok());
    assert!(matches!(
        validate_chunked_str_list(&buf[..used as usize], DEFAULT_CHUNK_SIZE),
        Err(Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        })
    ));

    // Direct invalid UTF-8 byte (0xFF) inside second chunk!
    let (mut buf, mut used) = init_empty(1024);
    for i in 0..33 {
        let item: &[u8] = if i == 32 {
            &[b'o', b'k', 0xFF]
        } else {
            b"ascii"
        };
        used = push_item(&mut buf, used, item, DEFAULT_CHUNK_SIZE).unwrap();
    }
    assert!(validate_chunked_list_structure(&buf[..used as usize], DEFAULT_CHUNK_SIZE).is_ok());
    assert!(matches!(
        validate_chunked_str_list(&buf[..used as usize], DEFAULT_CHUNK_SIZE),
        Err(Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            ..
        })
    ));
}

#[test]
fn corrupt_bytes_and_invalid_schema_rejected() {
    // Invalid max_chunk_items (0 and 0x8000)
    let empty = 0u32.to_le_bytes();
    assert_eq!(
        validate_chunked_list_structure(&empty, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        validate_chunked_list_structure(&empty, WIDE_CHUNK_FLAG),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        validate_chunked_str_list(&empty, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );

    // Truncated (< 4 bytes) and extra byte on count == 0
    assert!(validate_chunked_list_structure(&[0, 0, 0], DEFAULT_CHUNK_SIZE).is_err());
    assert!(validate_chunked_list_structure(&[0, 0, 0, 0, 0], DEFAULT_CHUNK_SIZE).is_err());

    // Build a valid 2-chunk list (4 items, max_chunk_items = 2), then systematically corrupt it.
    let (mut buf, mut used) = init_empty(512);
    for s in [b"aa", b"bb", b"cc", b"dd"] {
        used = push_item(&mut buf, used, s, 2).unwrap();
    }
    let valid = buf[..used as usize].to_vec();
    assert_eq!(validate_chunked_list_structure(&valid, 2), Ok(4));

    // 1. chunk_count == 0
    let mut bad = valid.clone();
    write_u32_le(&mut bad, 4, 0);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());

    // 2. Non-canonical wide flag on narrow payload (bit 15 flipped on chunk 0)
    let mut bad = valid.clone();
    let sp0 = chunk_span(&valid, 0).unwrap();
    let hdr0 = read_u16_le(&bad, sp0.start as usize);
    write_u16_le(&mut bad, sp0.start as usize, hdr0 | WIDE_CHUNK_FLAG);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());

    // 3. Chunk n > max_chunk_items (validate with max_chunk_items = 1)
    assert!(validate_chunked_list_structure(&valid, 1).is_err());

    // 4. Chunk n == 0
    let mut bad = valid.clone();
    write_u16_le(&mut bad, sp0.start as usize, 0);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());

    // 5. Outer cum_items mismatch (set cum_items[0] = 3 instead of 2)
    let mut bad = valid.clone();
    write_u32_le(&mut bad, 8, 3);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());

    // 6. Outer cum_items >= count before final chunk
    let mut bad = valid.clone();
    write_u32_le(&mut bad, 8, 4);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());

    // 7. Outer end out of bounds
    let mut bad = valid.clone();
    write_u32_le(&mut bad, 12, 9999);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());

    // 8. Inner end > payload_len
    let mut bad = valid.clone();
    write_u16_le(&mut bad, sp0.start as usize + 2, 999);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());
}

#[test]
fn theorem_a_zero_writes_on_capacity_and_other_errors() {
    // 1. push_item into empty list with insufficient capacity
    let (mut buf, used) = init_empty(12); // needs 10 + 5 = 15 > 12
    let snap = buf.clone();
    assert_eq!(
        push_item(&mut buf, used, b"hello", DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        buf, snap,
        "push_item (empty) must not mutate buf on Capacity error"
    );

    // 2. push_item appending to tail chunk with insufficient capacity
    let (mut buf, mut used) = init_empty(64);
    used = push_item(&mut buf, used, b"first", DEFAULT_CHUNK_SIZE).unwrap();
    let mut tight = buf[..used as usize + 5].to_vec(); // needs +2 (inner end) + 5 = +7 > +5
    let snap = tight.clone();
    assert_eq!(
        push_item(&mut tight, used, b"12345", DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "push_item (tail) must not mutate buf on Capacity error"
    );

    // 3. push_item appending a new chunk when tail is full (max_chunk_items = 2)
    let (mut buf, mut used) = init_empty(64);
    used = push_item(&mut buf, used, b"a", 2).unwrap();
    used = push_item(&mut buf, used, b"b", 2).unwrap();
    let mut tight = buf[..used as usize + 10].to_vec(); // needs +8 (outer) + 2 (hdr) + 3 = +13 > +10
    let snap = tight.clone();
    assert_eq!(
        push_item(&mut tight, used, b"ccc", 2),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "push_item (new chunk) must not mutate buf on Capacity error"
    );

    // 4. push_item narrow->wide promotion with insufficient capacity
    let (mut buf, mut used) = init_empty(40_000);
    used = push_item(&mut buf, used, &vec![b'a'; 20_000], DEFAULT_CHUNK_SIZE).unwrap();
    used = push_item(&mut buf, used, &vec![b'b'; 12_000], DEFAULT_CHUNK_SIZE).unwrap();
    let mut tight = buf[..used as usize + 1000].to_vec(); // pushing 1000 B needs 1000 + dir_grow(6) > 1000
    let snap = tight.clone();
    assert_eq!(
        push_item(&mut tight, used, &vec![b'c'; 1000], DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "push_item (narrow->wide) must not mutate buf on Capacity error"
    );

    // 5. replace_item growing with insufficient capacity (and narrow->wide promotion!)
    let mut tight = buf[..used as usize + 999].to_vec();
    let snap = tight.clone();
    assert_eq!(
        replace_item(&mut tight, used, 1, &vec![b'B'; 13_000], DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "replace_item must not mutate buf on Capacity error"
    );

    // 6. split_chunk_in_place with insufficient capacity (1 byte short!)
    let (mut buf, mut used) = init_empty(256);
    for s in [&b"alpha"[..], b"beta", b"gamma", b"delta"] {
        used = push_item(&mut buf, used, s, DEFAULT_CHUNK_SIZE).unwrap();
    }
    // Narrow u16 split adds +8 bytes (1 outer entry; chunk dirs stay 2+3*2=8 vs (2+2)+(2+2)=8).
    let mut tight = buf[..used as usize + 7].to_vec();
    let snap = tight.clone();
    assert_eq!(
        split_chunk_in_place(&mut tight, used, 0, DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "split_chunk_in_place must not mutate buf on Capacity error"
    );

    // 7. Out-of-bounds / bad used_len errors leave buf untouched across all mutators.
    let snap = buf.clone();
    assert_eq!(
        replace_item(&mut buf, used, 99, b"x", DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        remove_item(&mut buf, used, 99, DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        split_chunk_in_place(&mut buf, used, 99, DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        push_item(&mut buf, 9999, b"x", DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
}
