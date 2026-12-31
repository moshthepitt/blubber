//! Comprehensive differential, boundary, UTF-8, and Theorem A tests for Wire Format v2
//! chunked variable collection primitives in `blubber_core::chunked_list`.

use blubber_core::chunked_list::{
    chunk_item_span, lookup_item, narrow_chunk_in_place, preflight_narrow_chunk,
    preflight_widen_chunk, read_chunk_meta, read_outer_header, remove_chunk_item, remove_item,
    reserve_insert_item_at, reserve_push_item, reserve_replace_chunk_item,
    validate_chunked_list_structure, validate_chunked_str_list, widen_chunk_in_place, ChunkMeta,
    CHUNK_COUNT_MASK, DEFAULT_CHUNK_SIZE, NARROW_PAYLOAD_LIMIT, WIDE_CHUNK_FLAG,
};
use blubber_core::splice::{splice_reserve, DirRun};
use blubber_core::{Error, ErrorKind, Span};

fn push_item_helper(
    buf: &mut [u8],
    used_len: u32,
    item: &[u8],
    max_chunk_items: u16,
) -> Result<u32, Error> {
    let item_len = u32::try_from(item.len())
        .map_err(|_| Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))?;
    let (new_used, slot) = reserve_push_item(buf, used_len, max_chunk_items, item_len)?;
    buf[slot.start as usize..slot.end as usize].copy_from_slice(item);
    Ok(new_used)
}

fn replace_item_helper(
    buf: &mut [u8],
    used_len: u32,
    index: u32,
    new_item: &[u8],
    max_chunk_items: u16,
) -> Result<u32, Error> {
    let new_len = u32::try_from(new_item.len())
        .map_err(|_| Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))?;
    if (used_len as usize) > buf.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let loc = lookup_item(&buf[..used_len as usize], index, max_chunk_items)?;
    let (new_used, slot) = reserve_replace_chunk_item(
        buf,
        used_len,
        max_chunk_items,
        loc.chunk_idx,
        loc.item_in_chunk,
        new_len,
    )?;
    buf[slot.start as usize..slot.end as usize].copy_from_slice(new_item);
    Ok(new_used)
}

fn insert_item_at_helper(
    buf: &mut [u8],
    used_len: u32,
    block_size: u16,
    chunk_idx: u32,
    local_idx: u16,
    item: &[u8],
) -> Result<u32, Error> {
    let item_len = u32::try_from(item.len())
        .map_err(|_| Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))?;
    let (new_used, slot) =
        reserve_insert_item_at(buf, used_len, block_size, chunk_idx, local_idx, item_len)?;
    buf[slot.start as usize..slot.end as usize].copy_from_slice(item);
    Ok(new_used)
}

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
            read_chunk_meta(region, max_chunk_items, 0),
            Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
        return;
    }

    let chunk_count = read_u32_le(region, 4);
    assert!(chunk_count >= 1);
    for c in 0..chunk_count {
        let meta =
            read_chunk_meta(region, max_chunk_items, c).expect("read_chunk_meta must succeed");
        assert!(meta.chunk_start < meta.chunk_end && meta.chunk_end <= used_len);
    }
    assert_eq!(
        read_chunk_meta(region, max_chunk_items, chunk_count),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );

    for (i, exp) in oracle.iter().enumerate() {
        let loc = lookup_item(region, i as u32, max_chunk_items)
            .expect("lookup_item must succeed for valid index");
        assert!(loc.chunk_idx < chunk_count);
        let meta = read_chunk_meta(region, max_chunk_items, loc.chunk_idx).unwrap();
        assert_eq!(
            Span {
                start: meta.chunk_start,
                end: meta.chunk_end,
            },
            loc.chunk_span
        );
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
        used = push_item_helper(&mut buf, used, s.as_bytes(), DEFAULT_CHUNK_SIZE).unwrap();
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
        used = replace_item_helper(&mut buf, used, idx, &replacement, DEFAULT_CHUNK_SIZE).unwrap();
        assert_eq!(used, before_used);
        oracle[idx as usize] = replacement;
        assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    }

    // Grow and shrink replacements across chunks.
    for &idx in &[0u32, 15, 31, 32, 50, 95, 99] {
        let grown = format!("much-longer-replacement-payload-for-index-{idx}-🌟").into_bytes();
        used = replace_item_helper(&mut buf, used, idx, &grown, DEFAULT_CHUNK_SIZE).unwrap();
        oracle[idx as usize] = grown;
        assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);

        let shrunk = if idx % 2 == 0 {
            b"".to_vec()
        } else {
            b"x".to_vec()
        };
        used = replace_item_helper(&mut buf, used, idx, &shrunk, DEFAULT_CHUNK_SIZE).unwrap();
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
        used = push_item_helper(&mut buf, used, item, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(item.clone());
    }
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        !lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // Push 1 more byte -> crosses 32_767 -> promotes narrow u16 to wide u32!
    used = push_item_helper(&mut buf, used, b"d", DEFAULT_CHUNK_SIZE).unwrap();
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
    used = replace_item_helper(&mut buf, used, 1, &b_big, DEFAULT_CHUNK_SIZE).unwrap();
    oracle[1] = b_big;
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&buf[..used as usize], 1, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // Replace item 1 (10_001 B -> 10 B) -> demotes wide u32 back to narrow u16!
    let b_small = vec![b's'; 10];
    used = replace_item_helper(&mut buf, used, 1, &b_small, DEFAULT_CHUNK_SIZE).unwrap();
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
    eused = push_item_helper(&mut ebuf, eused, &huge, DEFAULT_CHUNK_SIZE).unwrap();
    assert_matches_oracle(&ebuf, eused, &[huge], DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&ebuf[..eused as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
}

#[test]
fn split_chunk_all_five_width_transitions_and_large_rotation_fallback() {
    // All 5 canonical split width transitions + large `R_new > 64` 3-reversal fallback,
    // exercised directly through production `reserve_insert_item_at` on full chunks!
    // 1. u16 -> (u16, u16) across middle, first, and last full chunks
    let (mut buf, mut used) = init_empty(16_384);
    let mut oracle = Vec::new();
    for i in 0..96 {
        let s = format!("narrow-{i:03}").into_bytes();
        used = push_item_helper(&mut buf, used, &s, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(s);
    }
    // Split full middle chunk (idx 1), then full first chunk (idx 0), then full last chunk.
    used = insert_item_at_helper(&mut buf, used, DEFAULT_CHUNK_SIZE, 1, 0, b"ins-mid").unwrap();
    oracle.insert(32, b"ins-mid".to_vec());
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);

    used = insert_item_at_helper(&mut buf, used, DEFAULT_CHUNK_SIZE, 0, 0, b"ins-fst").unwrap();
    oracle.insert(0, b"ins-fst".to_vec());
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);

    let last_c = read_u32_le(&buf, 4) - 1;
    let last_pos = oracle.len() - 32;
    used =
        insert_item_at_helper(&mut buf, used, DEFAULT_CHUNK_SIZE, last_c, 0, b"ins-lst").unwrap();
    oracle.insert(last_pos, b"ins-lst".to_vec());
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);

    // 2. u32 -> (u16, u16) shrinking split (32 * 1200 = 38_400 B -> two narrow chunks)
    // Add a trailing chunk too so outer-suffix patching on shrink is exercised!
    let (mut buf, mut used) = init_empty(90_000);
    let mut oracle = Vec::new();
    for i in 0u8..36 {
        let len = if i < 32 { 1200 } else { 15 };
        let mut v = vec![b'a' + (i % 26); len];
        v[0] = b'0' + (i % 10);
        used = push_item_helper(&mut buf, used, &v, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(v);
    }
    assert!(
        lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    let before = used;
    used = insert_item_at_helper(&mut buf, used, DEFAULT_CHUNK_SIZE, 0, 0, b"x").unwrap();
    oracle.insert(0, b"x".to_vec());
    assert!(
        used < before,
        "u32 -> (u16, u16) split+1B insert should shrink total bytes"
    );
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        !lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    assert!(
        !lookup_item(&buf[..used as usize], 17, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // 3. u32 -> (u32, u16) asymmetric split
    let (mut buf, mut used) = init_empty(90_000);
    let mut oracle = Vec::new();
    for i in 0u8..35 {
        let len = if i < 16 { 2500 } else { 100 };
        let v = vec![b'A' + (i % 26); len];
        used = push_item_helper(&mut buf, used, &v, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(v);
    }
    used = insert_item_at_helper(&mut buf, used, DEFAULT_CHUNK_SIZE, 0, 0, b"y").unwrap();
    oracle.insert(0, b"y".to_vec());
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    assert!(
        !lookup_item(&buf[..used as usize], 17, DEFAULT_CHUNK_SIZE)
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
        used = push_item_helper(&mut buf, used, &v, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(v);
    }
    used = insert_item_at_helper(&mut buf, used, DEFAULT_CHUNK_SIZE, 0, 0, b"z").unwrap();
    oracle.insert(0, b"z".to_vec());
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        !lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    assert!(
        lookup_item(&buf[..used as usize], 17, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // 5. u32 -> (u32, u32) both halves remain wide
    let (mut buf, mut used) = init_empty(120_000);
    let mut oracle = Vec::new();
    for i in 0u8..34 {
        let len = if i < 32 { 2500 } else { 20 };
        let v = vec![b'0' + (i % 10); len];
        used = push_item_helper(&mut buf, used, &v, DEFAULT_CHUNK_SIZE).unwrap();
        oracle.push(v);
    }
    used = insert_item_at_helper(&mut buf, used, DEFAULT_CHUNK_SIZE, 0, 0, b"w").unwrap();
    oracle.insert(0, b"w".to_vec());
    assert_matches_oracle(&buf, used, &oracle, DEFAULT_CHUNK_SIZE);
    assert!(
        lookup_item(&buf[..used as usize], 0, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );
    assert!(
        lookup_item(&buf[..used as usize], 17, DEFAULT_CHUNK_SIZE)
            .unwrap()
            .chunk_wide
    );

    // 6. Large full chunk (max_chunk_items = 80, n = 80 -> right_dir = 78 B > 64 B)
    // exercises `rotate_left_bytes` 3-reversal fallback!
    let (mut buf, mut used) = init_empty(32_768);
    let mut oracle = Vec::new();
    for i in 0u32..85 {
        let v = format!("big-chunk-item-{i:03}").into_bytes();
        used = push_item_helper(&mut buf, used, &v, 80).unwrap();
        oracle.push(v);
    }
    used = insert_item_at_helper(&mut buf, used, 80, 0, 0, b"big-ins").unwrap();
    oracle.insert(0, b"big-ins".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 80);
}

#[test]
fn max_chunk_items_one_works_end_to_end() {
    let (mut buf, mut used) = init_empty(4096);
    let mut oracle = Vec::new();
    for i in 0u32..10 {
        let v = format!("solo-{i}").into_bytes();
        used = push_item_helper(&mut buf, used, &v, 1).unwrap();
        oracle.push(v);
        assert_matches_oracle(&buf, used, &oracle, 1);
    }
    assert_eq!(read_u32_le(&buf, 4), 10);

    // Replace & remove down to empty.
    used = replace_item_helper(&mut buf, used, 5, b"replaced-solo-5", 1).unwrap();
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
                    used = push_item_helper(&mut buf, used, &item, max_chunk).unwrap();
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
                    used =
                        replace_item_helper(&mut buf, used, idx as u32, &item, max_chunk).unwrap();
                    oracle[idx] = item;
                }
                7..=8 if !oracle.is_empty() => {
                    // Remove
                    let idx = (next_u64() as usize) % oracle.len();
                    used = remove_item(&mut buf, used, idx as u32, max_chunk).unwrap();
                    oracle.remove(idx);
                }
                _ if !oracle.is_empty() => {
                    // Insert at a random position (triggers interior splits when chunk is full!)
                    let idx = (next_u64() as usize) % oracle.len();
                    let loc = lookup_item(&buf[..used as usize], idx as u32, max_chunk).unwrap();
                    let len = (next_u64() % 24) as usize;
                    let item: Vec<u8> = (0..len).map(|_| b'0' + (next_u64() % 10) as u8).collect();
                    used = insert_item_at_helper(
                        &mut buf,
                        used,
                        max_chunk,
                        loc.chunk_idx,
                        loc.item_in_chunk,
                        &item,
                    )
                    .unwrap();
                    oracle.insert(idx, item);
                }
                _ => {
                    let len = (next_u64() % 24) as usize;
                    let item: Vec<u8> = (0..len).map(|_| b'a' + (next_u64() % 26) as u8).collect();
                    used = push_item_helper(&mut buf, used, &item, max_chunk).unwrap();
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
    used = push_item_helper(&mut buf, used, &[0xC3], DEFAULT_CHUNK_SIZE).unwrap();
    used = push_item_helper(&mut buf, used, &[0xA9], DEFAULT_CHUNK_SIZE).unwrap();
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
    used = push_item_helper(&mut buf, used, &[0xE2, 0x82], DEFAULT_CHUNK_SIZE).unwrap();
    used = push_item_helper(&mut buf, used, &[0xAC], DEFAULT_CHUNK_SIZE).unwrap();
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
        used = push_item_helper(&mut buf, used, &[b], DEFAULT_CHUNK_SIZE).unwrap();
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
        used = push_item_helper(&mut buf, used, item, DEFAULT_CHUNK_SIZE).unwrap();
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
        used = push_item_helper(&mut buf, used, s, 2).unwrap();
    }
    let valid = buf[..used as usize].to_vec();
    assert_eq!(validate_chunked_list_structure(&valid, 2), Ok(4));

    // 1. chunk_count == 0
    let mut bad = valid.clone();
    write_u32_le(&mut bad, 4, 0);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());

    // 2. Non-canonical wide flag on narrow payload (bit 15 flipped on chunk 0)
    let mut bad = valid.clone();
    let m0 = read_chunk_meta(&valid, 2, 0).unwrap();
    let hdr0 = read_u16_le(&bad, m0.chunk_start as usize);
    write_u16_le(&mut bad, m0.chunk_start as usize, hdr0 | WIDE_CHUNK_FLAG);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());

    // 3. Chunk n > max_chunk_items (validate with max_chunk_items = 1)
    assert!(validate_chunked_list_structure(&valid, 1).is_err());

    // 4. Chunk n == 0
    let mut bad = valid.clone();
    write_u16_le(&mut bad, m0.chunk_start as usize, 0);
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
    write_u16_le(&mut bad, m0.chunk_start as usize + 2, 999);
    assert!(validate_chunked_list_structure(&bad, 2).is_err());
}

#[test]
fn theorem_a_zero_writes_on_capacity_and_other_errors() {
    // 1. push_item into empty list with insufficient capacity
    let (mut buf, used) = init_empty(12); // needs 10 + 5 = 15 > 12
    let snap = buf.clone();
    assert_eq!(
        push_item_helper(&mut buf, used, b"hello", DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        buf, snap,
        "push_item (empty) must not mutate buf on Capacity error"
    );

    // 2. push_item appending to tail chunk with insufficient capacity
    let (mut buf, mut used) = init_empty(64);
    used = push_item_helper(&mut buf, used, b"first", DEFAULT_CHUNK_SIZE).unwrap();
    let mut tight = buf[..used as usize + 5].to_vec(); // needs +2 (inner end) + 5 = +7 > +5
    let snap = tight.clone();
    assert_eq!(
        push_item_helper(&mut tight, used, b"12345", DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "push_item (tail) must not mutate buf on Capacity error"
    );

    // 3. push_item appending a new chunk when tail is full (max_chunk_items = 2)
    let (mut buf, mut used) = init_empty(64);
    used = push_item_helper(&mut buf, used, b"a", 2).unwrap();
    used = push_item_helper(&mut buf, used, b"b", 2).unwrap();
    let mut tight = buf[..used as usize + 10].to_vec(); // needs +8 (outer) + 2 (hdr) + 3 = +13 > +10
    let snap = tight.clone();
    assert_eq!(
        push_item_helper(&mut tight, used, b"ccc", 2),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "push_item (new chunk) must not mutate buf on Capacity error"
    );

    // 4. push_item narrow->wide promotion with insufficient capacity
    let (mut buf, mut used) = init_empty(40_000);
    used = push_item_helper(&mut buf, used, &vec![b'a'; 20_000], DEFAULT_CHUNK_SIZE).unwrap();
    used = push_item_helper(&mut buf, used, &vec![b'b'; 12_000], DEFAULT_CHUNK_SIZE).unwrap();
    let mut tight = buf[..used as usize + 1000].to_vec(); // pushing 1000 B needs 1000 + dir_grow(6) > 1000
    let snap = tight.clone();
    assert_eq!(
        push_item_helper(&mut tight, used, &vec![b'c'; 1000], DEFAULT_CHUNK_SIZE),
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
        replace_item_helper(&mut tight, used, 1, &vec![b'B'; 13_000], DEFAULT_CHUNK_SIZE),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "replace_item must not mutate buf on Capacity error"
    );

    // 6. reserve_insert_item_at on a full chunk with insufficient capacity (1 byte short!)
    let (mut buf, mut used) = init_empty(256);
    for s in [&b"alpha"[..], b"beta", b"gamma", b"delta"] {
        used = push_item_helper(&mut buf, used, s, 4).unwrap();
    }
    // Narrow u16 split (+8 outer) + insert (+2 inner end + 1 payload) = +11 bytes.
    let mut tight = buf[..used as usize + 10].to_vec();
    let snap = tight.clone();
    assert_eq!(
        reserve_insert_item_at(&mut tight, used, 4, 0, 0, 1),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "reserve_insert_item_at (split+insert) must not mutate buf on Capacity error"
    );

    // 7. Out-of-bounds / bad used_len errors leave buf untouched across all mutators.
    let snap = buf.clone();
    assert_eq!(
        replace_item_helper(&mut buf, used, 99, b"x", 4),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        remove_item(&mut buf, used, 99, 4),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        reserve_insert_item_at(&mut buf, used, 4, 99, 0, 1),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        push_item_helper(&mut buf, 9999, b"x", 4),
        Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
}

#[test]
fn read_outer_header_chunk_meta_and_item_span_cover_narrow_wide_and_corrupt() {
    // 1. Empty list
    let (buf, used) = init_empty(16);
    assert_eq!(read_outer_header(&buf[..used as usize]), Ok((0, 0)));
    assert_eq!(
        read_chunk_meta(&buf[..used as usize], DEFAULT_CHUNK_SIZE, 0),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    // Corrupt empty list with extra trailing byte
    assert!(read_outer_header(&buf[..5]).is_err());
    // Truncated < 4 bytes
    assert!(read_outer_header(&buf[..3]).is_err());

    // 2. Single-item narrow chunk, multi-chunk narrow + wide
    let (mut buf, mut used) = init_empty(100_000);
    let mut oracle = Vec::new();
    // Chunk 0 (block_size = 3): 3 narrow items
    for s in [&b"alpha"[..], b"", b"gamma-123"] {
        used = push_item_helper(&mut buf, used, s, 3).unwrap();
        oracle.push(s.to_vec());
    }
    // Chunk 1: 2 wide items totaling > 32_767 B
    let big0 = vec![b'X'; 20_000];
    let big1 = vec![b'Y'; 15_000];
    used = push_item_helper(&mut buf, used, &big0, 3).unwrap();
    oracle.push(big0.clone());
    used = push_item_helper(&mut buf, used, &big1, 3).unwrap();
    oracle.push(big1.clone());
    // Chunk 1 gets a 3rd item so Chunk 2 starts as a 1-item chunk
    used = push_item_helper(&mut buf, used, b"z", 3).unwrap();
    oracle.push(b"z".to_vec());
    used = push_item_helper(&mut buf, used, b"solo-tail", 3).unwrap();
    oracle.push(b"solo-tail".to_vec());

    let region = &buf[..used as usize];
    assert_eq!(read_outer_header(region), Ok((7, 3)));

    // Verify all 3 chunks via read_chunk_meta + chunk_item_span
    let m0 = read_chunk_meta(region, 3, 0).unwrap();
    assert_eq!(m0.n_items, 3);
    assert!(!m0.wide);
    assert_eq!(m0.inner_dir_off, m0.chunk_start + 2);
    assert_eq!(m0.payload_start, m0.chunk_start + 2 + 2 * 2);
    assert_eq!(m0.payload_len, 5 + 9);

    let m1 = read_chunk_meta(region, 3, 1).unwrap();
    assert_eq!(m1.n_items, 3);
    assert!(m1.wide);
    assert_eq!(m1.payload_start, m1.chunk_start + 2 + 2 * 4);
    assert_eq!(m1.payload_len, 20_000 + 15_000 + 1);

    let m2 = read_chunk_meta(region, 3, 2).unwrap();
    assert_eq!(m2.n_items, 1);
    assert!(!m2.wide);
    assert_eq!(m2.payload_start, m2.chunk_start + 2);
    assert_eq!(m2.payload_len, 9);

    let mut flat_idx = 0usize;
    for c in 0..3u32 {
        let meta = read_chunk_meta(region, 3, c).unwrap();
        for l in 0..meta.n_items {
            let sp = chunk_item_span(region, meta, l).unwrap();
            assert_eq!(
                &region[sp.start as usize..sp.end as usize],
                oracle[flat_idx].as_slice()
            );
            flat_idx += 1;
        }
        assert_eq!(
            chunk_item_span(region, meta, meta.n_items),
            Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
        );
    }
    assert_eq!(
        read_chunk_meta(region, 3, 3),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(
        read_chunk_meta(region, 0, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );

    // 3. Corrupt inputs rejected cleanly
    let mut bad = region.to_vec();
    // Flip wide flag on narrow chunk 0
    let hdr0 = read_u16_le(&bad, m0.chunk_start as usize);
    write_u16_le(&mut bad, m0.chunk_start as usize, hdr0 | WIDE_CHUNK_FLAG);
    assert!(read_chunk_meta(&bad, 3, 0).is_err());

    // Non-monotonic inner ends in chunk 0 (end[0] = 10 > end[1] = 5)
    let mut bad_non_monotone = region.to_vec();
    write_u16_le(&mut bad_non_monotone, m0.inner_dir_off as usize, 10);
    write_u16_le(&mut bad_non_monotone, m0.inner_dir_off as usize + 2, 5);
    assert!(chunk_item_span(&bad_non_monotone, m0, 1).is_err());

    // Forged ChunkMeta passed to chunk_item_span
    let forged = ChunkMeta {
        payload_start: m0.payload_start + 1,
        ..m0
    };
    assert!(chunk_item_span(region, forged, 0).is_err());
    let zero_n = ChunkMeta { n_items: 0, ..m0 };
    assert!(chunk_item_span(region, zero_n, 0).is_err());
}

#[test]
fn reserve_insert_item_at_all_cases_splits_promotions_and_zero_writes() {
    // 1. Empty list: invalid (chunk, local) fails with 0 writes; (0, 0) succeeds.
    let (mut buf, mut used) = init_empty(16_384);
    let snap = buf.clone();
    assert_eq!(
        reserve_insert_item_at(&mut buf, used, 4, 1, 0, 3),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        reserve_insert_item_at(&mut buf, used, 4, 0, 1, 3),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);

    let (nu, sp) = reserve_insert_item_at(&mut buf, used, 4, 0, 0, 3).unwrap();
    buf[sp.start as usize..sp.end as usize].copy_from_slice(b"mid");
    used = nu;
    let mut oracle = vec![b"mid".to_vec()];
    assert_matches_oracle(&buf, used, &oracle, 4);

    // 2. Non-full chunk: front (local=0), middle (local=1), back (local=n)
    used = insert_item_at_helper(&mut buf, used, 4, 0, 0, b"front").unwrap();
    oracle.insert(0, b"front".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 4);

    used = insert_item_at_helper(&mut buf, used, 4, 0, 1, b"m1").unwrap();
    oracle.insert(1, b"m1".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 4);

    used = insert_item_at_helper(&mut buf, used, 4, 0, 3, b"tail").unwrap();
    oracle.push(b"tail".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 4);
    assert_eq!(read_outer_header(&buf[..used as usize]), Ok((4, 1)));

    // 3. Case 3: Full tail chunk at (last_chunk, n) -> appends new tail chunk!
    used = insert_item_at_helper(&mut buf, used, 4, 0, 4, b"c1-0").unwrap();
    oracle.push(b"c1-0".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 4);
    assert_eq!(read_outer_header(&buf[..used as usize]), Ok((5, 2)));

    // 4. Case 4: Full interior chunk (chunk 0 has 4 items, block_size = 4)
    // Test capacity shortfall BEFORE split -> 0 bytes written!
    // Split adds +8 bytes (outer entry) and insert adds +2 (u16 inner end) + 6 ("split0") = +16 bytes.
    let mut tight = buf[..used as usize + 15].to_vec(); // 1 byte short!
    let snap = tight.clone();
    assert_eq!(
        reserve_insert_item_at(&mut tight, used, 4, 0, 0, 6),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(
        tight, snap,
        "full-chunk split+insert capacity error must write ZERO bytes (no partial split!)"
    );

    // Now succeed on front (local=0), middle-left (local=left), middle-right (local=left+1), back (local=n)
    used = insert_item_at_helper(&mut buf, used, 4, 0, 0, b"split0").unwrap();
    oracle.insert(0, b"split0".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 4);
    assert_eq!(read_outer_header(&buf[..used as usize]), Ok((6, 3)));

    // Fill chunk 0 (now 3 items) to 4, then split-insert into right half (local = 3 > left = 2)
    used = insert_item_at_helper(&mut buf, used, 4, 0, 3, b"fill0").unwrap();
    oracle.insert(3, b"fill0".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 4);

    used = insert_item_at_helper(&mut buf, used, 4, 0, 3, b"right-half").unwrap();
    oracle.insert(3, b"right-half".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 4);
    assert_eq!(read_outer_header(&buf[..used as usize]), Ok((8, 4)));

    // Fill chunk 1 (currently 3 items) to 4, then split-insert at back of interior chunk (local = 4)
    {
        let m1 = read_chunk_meta(&buf[..used as usize], 4, 1).unwrap();
        assert_eq!(m1.n_items, 3);
        let pos = read_chunk_meta(&buf[..used as usize], 4, 0)
            .unwrap()
            .n_items as usize
            + m1.n_items as usize;
        used = insert_item_at_helper(&mut buf, used, 4, 1, m1.n_items, b"k1").unwrap();
        oracle.insert(pos, b"k1".to_vec());
        assert_matches_oracle(&buf, used, &oracle, 4);
    }
    let m1 = read_chunk_meta(&buf[..used as usize], 4, 1).unwrap();
    assert_eq!(m1.n_items, 4);
    let pos_end_c1 = read_chunk_meta(&buf[..used as usize], 4, 0)
        .unwrap()
        .n_items as usize
        + 4;
    used = insert_item_at_helper(&mut buf, used, 4, 1, 4, b"back-of-full-interior").unwrap();
    oracle.insert(pos_end_c1, b"back-of-full-interior".to_vec());
    assert_matches_oracle(&buf, used, &oracle, 4);

    // 5. Full B=32 chunk split-insert (front, mid, back) + narrow -> wide promotion (32_767 -> 32_768 B)
    let (mut wbuf, mut wused) = init_empty(120_000);
    let mut woracle = Vec::new();
    // Push 2 items totaling exactly 32_767 B (narrow)
    let p1 = vec![b'a'; 16_000];
    let p2 = vec![b'b'; 16_767];
    wused = push_item_helper(&mut wbuf, wused, &p1, DEFAULT_CHUNK_SIZE).unwrap();
    woracle.push(p1);
    wused = push_item_helper(&mut wbuf, wused, &p2, DEFAULT_CHUNK_SIZE).unwrap();
    woracle.push(p2);
    assert!(
        !read_chunk_meta(&wbuf[..wused as usize], DEFAULT_CHUNK_SIZE, 0)
            .unwrap()
            .wide
    );

    // Insert 1-byte item at local = 1 -> crosses 32_767 -> 32_768 B -> promotes narrow -> wide!
    wused = insert_item_at_helper(&mut wbuf, wused, DEFAULT_CHUNK_SIZE, 0, 1, b"!").unwrap();
    woracle.insert(1, b"!".to_vec());
    assert_matches_oracle(&wbuf, wused, &woracle, DEFAULT_CHUNK_SIZE);
    assert!(
        read_chunk_meta(&wbuf[..wused as usize], DEFAULT_CHUNK_SIZE, 0)
            .unwrap()
            .wide
    );

    // Fill to 32 items and test split-insert at front, mid, back on B = 32
    for i in 0..29u8 {
        let v = vec![b'0' + (i % 10); 10];
        wused = push_item_helper(&mut wbuf, wused, &v, DEFAULT_CHUNK_SIZE).unwrap();
        woracle.push(v);
    }
    assert_eq!(
        read_chunk_meta(&wbuf[..wused as usize], DEFAULT_CHUNK_SIZE, 0)
            .unwrap()
            .n_items,
        32
    );
    // Split-insert at local = 16 (boundary between left and right halves!)
    wused = insert_item_at_helper(&mut wbuf, wused, DEFAULT_CHUNK_SIZE, 0, 16, b"mid-32").unwrap();
    woracle.insert(16, b"mid-32".to_vec());
    assert_matches_oracle(&wbuf, wused, &woracle, DEFAULT_CHUNK_SIZE);
    assert_eq!(read_outer_header(&wbuf[..wused as usize]), Ok((33, 2)));

    // 6. block_size == 1 interior insert (front, middle, back)
    let (mut sbuf, mut sused) = init_empty(4096);
    let mut soracle = Vec::new();
    sused = insert_item_at_helper(&mut sbuf, sused, 1, 0, 0, b"b").unwrap();
    soracle.push(b"b".to_vec());
    sused = insert_item_at_helper(&mut sbuf, sused, 1, 0, 0, b"a").unwrap();
    soracle.insert(0, b"a".to_vec());
    sused = insert_item_at_helper(&mut sbuf, sused, 1, 1, 1, b"d").unwrap();
    soracle.push(b"d".to_vec());
    sused = insert_item_at_helper(&mut sbuf, sused, 1, 1, 1, b"c").unwrap();
    soracle.insert(2, b"c".to_vec());
    assert_matches_oracle(&sbuf, sused, &soracle, 1);
}

#[test]
fn sorted_set_simulation_zero_separator_key_binary_search_and_direct_ops() {
    // Simulates a sorted Set<Str> powered purely by the verified chunked engine:
    // read_outer_header + read_chunk_meta + chunk_item_span + reserve_insert_item_at
    // + reserve_replace_chunk_item + remove_chunk_item!
    let (mut buf, mut used) = init_empty(32_768);
    let mut oracle: Vec<Vec<u8>> = Vec::new();
    let block_size = 4u16;

    // Zero-separator-key binary search over chunks, then within chunk.
    let find_pos = |region: &[u8], key: &[u8]| -> (bool, u32, u16) {
        let (count, chunk_count) = read_outer_header(region).unwrap();
        if count == 0 {
            return (false, 0, 0);
        }
        // Binary search chunks by comparing key against each chunk's last item!
        let mut lo = 0u32;
        let mut hi = chunk_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let meta = read_chunk_meta(region, block_size, mid).unwrap();
            let last_sp = chunk_item_span(region, meta, meta.n_items - 1).unwrap();
            if &region[last_sp.start as usize..last_sp.end as usize] < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == chunk_count {
            let last_meta = read_chunk_meta(region, block_size, chunk_count - 1).unwrap();
            return (false, chunk_count - 1, last_meta.n_items);
        }
        let meta = read_chunk_meta(region, block_size, lo).unwrap();
        let mut llo = 0u16;
        let mut lhi = meta.n_items;
        while llo < lhi {
            let lmid = llo + (lhi - llo) / 2;
            let sp = chunk_item_span(region, meta, lmid).unwrap();
            match region[sp.start as usize..sp.end as usize].cmp(key) {
                std::cmp::Ordering::Less => llo = lmid + 1,
                std::cmp::Ordering::Equal => return (true, lo, lmid),
                std::cmp::Ordering::Greater => lhi = lmid,
            }
        }
        (false, lo, llo)
    };

    // Insert 40 keys in pseudo-random order
    for step in 0u32..40 {
        let k = format!("key-{:03}", (step * 17 + 5) % 40).into_bytes();
        let (found, c, l) = find_pos(&buf[..used as usize], &k);
        assert!(!found);
        let (nu, sp) =
            reserve_insert_item_at(&mut buf, used, block_size, c, l, k.len() as u32).unwrap();
        buf[sp.start as usize..sp.end as usize].copy_from_slice(&k);
        used = nu;
        let idx = oracle.binary_search(&k).unwrap_err();
        oracle.insert(idx, k);
        assert_matches_oracle(&buf, used, &oracle, block_size);
    }

    // Replace every 4th key's value via reserve_replace_chunk_item directly
    for i in (0..oracle.len()).step_by(4) {
        let key = oracle[i].clone();
        let (found, c, l) = find_pos(&buf[..used as usize], &key);
        assert!(found);
        let updated = format!("{}-v2", String::from_utf8(key).unwrap()).into_bytes();
        let (nu, sp) =
            reserve_replace_chunk_item(&mut buf, used, block_size, c, l, updated.len() as u32)
                .unwrap();
        buf[sp.start as usize..sp.end as usize].copy_from_slice(&updated);
        used = nu;
        oracle[i] = updated;
        assert_matches_oracle(&buf, used, &oracle, block_size);
    }

    // Remove every key via remove_chunk_item until empty!
    while !oracle.is_empty() {
        let key = oracle.remove(oracle.len() / 2);
        let (found, c, l) = find_pos(&buf[..used as usize], &key);
        assert!(found);
        used = remove_chunk_item(&mut buf, used, block_size, c, l).unwrap();
        assert_matches_oracle(&buf, used, &oracle, block_size);
    }
    assert_eq!(used, 4);
    assert_eq!(read_outer_header(&buf[..4]), Ok((0, 0)));
}

#[test]
fn remove_chunk_item_single_item_last_item_interior_and_errors() {
    let (mut buf, mut used) = init_empty(4096);
    let mut oracle = Vec::new();
    for s in [&b"c0-0"[..], b"c0-1", b"c1-0", b"c1-1", b"c2-0"] {
        let (nu, sp) = reserve_push_item(&mut buf, used, 2, s.len() as u32).unwrap();
        buf[sp.start as usize..sp.end as usize].copy_from_slice(s);
        used = nu;
        oracle.push(s.to_vec());
    }
    assert_eq!(read_outer_header(&buf[..used as usize]), Ok((5, 3)));

    // Out-of-bounds (chunk_idx, local_idx) -> 0 writes
    let snap = buf.clone();
    assert_eq!(
        remove_chunk_item(&mut buf, used, 2, 3, 0),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);
    assert_eq!(
        remove_chunk_item(&mut buf, used, 2, 2, 1),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap);

    // Remove single-item tail chunk (chunk 2, local 0)
    used = remove_chunk_item(&mut buf, used, 2, 2, 0).unwrap();
    oracle.remove(4);
    assert_matches_oracle(&buf, used, &oracle, 2);
    assert_eq!(read_outer_header(&buf[..used as usize]), Ok((4, 2)));

    // Remove interior item (chunk 0, local 1), then single-item interior chunk (chunk 0, local 0)
    used = remove_chunk_item(&mut buf, used, 2, 0, 1).unwrap();
    oracle.remove(1);
    assert_matches_oracle(&buf, used, &oracle, 2);

    used = remove_chunk_item(&mut buf, used, 2, 0, 0).unwrap();
    oracle.remove(0);
    assert_matches_oracle(&buf, used, &oracle, 2);
    assert_eq!(read_outer_header(&buf[..used as usize]), Ok((2, 1)));

    // Remove down to empty -> exact 4-byte [0u32 LE]
    used = remove_chunk_item(&mut buf, used, 2, 0, 1).unwrap();
    oracle.remove(1);
    assert_matches_oracle(&buf, used, &oracle, 2);
    used = remove_chunk_item(&mut buf, used, 2, 0, 0).unwrap();
    oracle.remove(0);
    assert_eq!(used, 4);
    assert_eq!(&buf[0..4], &0u32.to_le_bytes());
    assert_matches_oracle(&buf, used, &oracle, 2);
}

#[test]
fn widen_chunk_in_place_narrow_to_wide_noop_and_zero_writes() {
    // 1. Multi-chunk list: chunk 0 has 3 narrow items (30_000 B total), chunk 1 has 2 narrow items.
    let (mut buf, mut used) = init_empty(100_000);
    let a = vec![b'a'; 10_000];
    let b = vec![b'b'; 10_000];
    let c = vec![b'c'; 10_000];
    let d = b"chunk1-item0".to_vec();
    let e = b"chunk1-item1".to_vec();
    for item in [&a, &b, &c, &d, &e] {
        used = push_item_helper(&mut buf, used, item, 3).unwrap();
    }
    let m0_before = read_chunk_meta(&buf[..used as usize], 3, 0).unwrap();
    assert!(!m0_before.wide);
    assert_eq!(m0_before.n_items, 3);

    // Capacity shortfall (1 byte short: growth = (3 - 1) * 2 = 4 bytes) -> 0 bytes written!
    let mut tight = buf[..used as usize + 3].to_vec();
    let snap = tight.clone();
    assert_eq!(
        widen_chunk_in_place(&mut tight, used, 3, 0),
        Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET))
    );
    assert_eq!(tight, snap);

    // Widen chunk 0 in-place: grows by (3 - 1) * 2 = 4 bytes!
    let (new_used, dir_growth) = widen_chunk_in_place(&mut buf, used, 3, 0).unwrap();
    assert_eq!(dir_growth, 4);
    assert_eq!(new_used, used + 4);
    used = new_used;

    // Now simulate nested `at_mut` splice growing item 0 inside widened chunk 0 from 10_000 -> 15_000 B
    // (total chunk 0 payload becomes 35_000 B > 32_767 B — canonical wide!).
    let chunk0_start = read_u32_le(&buf, 12); // outer[0].end
    assert_eq!(
        chunk0_start,
        (m0_before.chunk_end - m0_before.chunk_start) + 4
    );
    let new_dir0_len = 2 + 2 * 4; // 10 bytes
    let item0_start = 16 + new_dir0_len; // chunks_base=16 (8 + 1*8), chunk0 starts at 16
    let item0_end = item0_start + 10_000;
    let runs = [
        // Outer chunk 0 `end` word at offset 12 (stride 8)
        DirRun::new_u32(12, 1, 8, used - 16, true),
        // Widened chunk 0 inner `u32` ends at offset 16 + 2 = 18 (2 words, stride 4)
        DirRun::new_u32(18, 2, 4, 30_000, true),
    ];
    let mut acct_used = used;
    let slot = splice_reserve(
        &mut acct_used,
        0,
        &mut buf,
        blubber_core::Span {
            start: item0_start,
            end: item0_end,
        },
        15_000,
        None,
        &runs,
    )
    .unwrap();
    let grown_a = vec![b'A'; 15_000];
    buf[slot.start as usize..slot.end as usize].copy_from_slice(&grown_a);
    used = acct_used;

    // Now the full list is 100% canonically valid again!
    assert_matches_oracle(&buf, used, &[grown_a, b, c, d, e], 3);
    assert!(read_chunk_meta(&buf[..used as usize], 3, 0).unwrap().wide);

    // Calling widen_chunk_in_place on an ALREADY wide chunk is a zero-write no-op returning (used, 0)!
    let snap = buf.clone();
    assert_eq!(widen_chunk_in_place(&mut buf, used, 3, 0), Ok((used, 0)));
    assert_eq!(buf, snap);
}

#[test]
fn preflight_widen_chunk_valid_noop_tight_buf_and_corrupt_rejection() {
    // 1. n = 1 chunk -> dir_growth = 0 on tight buffer.
    let (mut single_buf, mut single_used) = init_empty(128);
    single_used =
        push_item_helper(&mut single_buf, single_used, b"solo", DEFAULT_CHUNK_SIZE).unwrap();
    let single_tight = &single_buf[..single_used as usize];
    assert_eq!(
        preflight_widen_chunk(single_tight, single_used, DEFAULT_CHUNK_SIZE, 0),
        Ok(0)
    );

    // 2. Multi-chunk list: chunk 0 has 32 narrow items, chunk 1 has 2 items.
    //    Preflight succeeds on a TIGHT buffer (buf.len() == used, no spare capacity required!).
    let (mut buf, mut used) = init_empty(8192);
    for i in 0..34u32 {
        let s = format!("item-{i:02}");
        used = push_item_helper(&mut buf, used, s.as_bytes(), DEFAULT_CHUNK_SIZE).unwrap();
    }
    let tight = &buf[..used as usize];
    assert_eq!(
        preflight_widen_chunk(tight, used, DEFAULT_CHUNK_SIZE, 0),
        Ok(2 * 31)
    );
    assert_eq!(
        preflight_widen_chunk(tight, used, DEFAULT_CHUNK_SIZE, 1),
        Ok(2)
    );

    // 3. Invalid schema / length / bounds.
    assert_eq!(
        preflight_widen_chunk(tight, used, 0, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        preflight_widen_chunk(tight, used, CHUNK_COUNT_MASK + 1, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        preflight_widen_chunk(tight, used + 1, DEFAULT_CHUNK_SIZE, 0),
        Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET))
    );
    assert_eq!(
        preflight_widen_chunk(tight, used, DEFAULT_CHUNK_SIZE, 2),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );

    // 4. Already-wide canonical chunk -> Ok(0).
    let (mut wide_buf, mut wide_used) = init_empty(80_000);
    let big = vec![b'z'; 40_000];
    wide_used = push_item_helper(&mut wide_buf, wide_used, &big, DEFAULT_CHUNK_SIZE).unwrap();
    wide_used = push_item_helper(&mut wide_buf, wide_used, b"tail", DEFAULT_CHUNK_SIZE).unwrap();
    assert_eq!(
        preflight_widen_chunk(
            &wide_buf[..wide_used as usize],
            wide_used,
            DEFAULT_CHUNK_SIZE,
            0
        ),
        Ok(0)
    );

    // 5. Corrupt non-monotonic inner ends in chunk 0 -> Err(InvalidBoundary).
    let mut bad_inner = buf[..used as usize].to_vec();
    let m0 = read_chunk_meta(&bad_inner, DEFAULT_CHUNK_SIZE, 0).unwrap();
    // Set inner_end[0] > inner_end[1]
    write_u16_le(&mut bad_inner, m0.inner_dir_off as usize, 100);
    write_u16_le(&mut bad_inner, m0.inner_dir_off as usize + 2, 50);
    assert!(matches!(
        preflight_widen_chunk(&bad_inner, used, DEFAULT_CHUNK_SIZE, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));

    // 6. Corrupt outer suffix (3 chunks: corrupt chunk 1 outer end > total_chunks_len) -> Err.
    let (mut multi_buf, mut multi_used) = init_empty(4096);
    for i in 0..5u32 {
        let s = format!("k{i}");
        multi_used = push_item_helper(&mut multi_buf, multi_used, s.as_bytes(), 2).unwrap();
    }
    assert_eq!(
        read_outer_header(&multi_buf[..multi_used as usize]),
        Ok((5, 3))
    );
    let mut bad_outer = multi_buf[..multi_used as usize].to_vec();
    write_u32_le(&mut bad_outer, 8 + 8 + 4, 999_999);
    assert!(matches!(
        preflight_widen_chunk(&bad_outer, multi_used, 2, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));

    // 7. Non-canonical wide flag on small payload -> rejected by preflight_widen_chunk.
    let mut non_canon = buf[..used as usize].to_vec();
    let hdr = read_u16_le(&non_canon, m0.chunk_start as usize);
    write_u16_le(
        &mut non_canon,
        m0.chunk_start as usize,
        hdr | WIDE_CHUNK_FLAG,
    );
    assert!(matches!(
        preflight_widen_chunk(&non_canon, used, DEFAULT_CHUNK_SIZE, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));
}

#[test]
fn narrow_chunk_in_place_n1_n2_n32_roundtrip_and_zero_writes() {
    // 1. n = 1 chunk: widen sets WIDE_CHUNK_FLAG (growth=0), narrow clears it (shrink=0),
    //    bytes outside [0..list_len] strictly untouched.
    let (mut buf1, mut used1) = init_empty(256);
    used1 = push_item_helper(&mut buf1, used1, b"single-item", DEFAULT_CHUNK_SIZE).unwrap();
    let orig1 = buf1.clone();
    let trailing1 = buf1[used1 as usize..].to_vec();
    assert_eq!(
        widen_chunk_in_place(&mut buf1, used1, DEFAULT_CHUNK_SIZE, 0),
        Ok((used1, 0))
    );
    // Transiently non-canonical wide chunk (wide flag set, payload_len = 11 <= 32_767).
    assert_ne!(read_u16_le(&buf1, 8) & WIDE_CHUNK_FLAG, 0);
    assert_eq!(
        narrow_chunk_in_place(&mut buf1, used1, DEFAULT_CHUNK_SIZE, 0),
        Ok((used1, 0))
    );
    assert_eq!(buf1, orig1);
    assert_eq!(&buf1[used1 as usize..], &trailing1[..]);
    assert_matches_oracle(&buf1, used1, &[b"single-item".to_vec()], DEFAULT_CHUNK_SIZE);

    // 2. n = 2 multi-chunk roundtrip (widen -> narrow restores exact original bytes).
    let (mut buf2, mut used2) = init_empty(1024);
    let oracle2 = vec![
        b"alpha".to_vec(),
        b"beta".to_vec(),
        b"gamma".to_vec(),
        b"delta".to_vec(),
    ];
    for item in &oracle2 {
        used2 = push_item_helper(&mut buf2, used2, item, 2).unwrap();
    }
    let orig2_active = buf2[..used2 as usize].to_vec();
    let dg2 = preflight_widen_chunk(&buf2, used2, 2, 0).unwrap();
    assert_eq!(dg2, 2);
    let (widened2, g2) = widen_chunk_in_place(&mut buf2, used2, 2, 0).unwrap();
    assert_eq!(g2, 2);
    assert_eq!(widened2, used2 + 2);
    let trailing2 = buf2[widened2 as usize..].to_vec();
    let (narrowed2, s2) = narrow_chunk_in_place(&mut buf2, widened2, 2, 0).unwrap();
    assert_eq!(s2, 2);
    assert_eq!(narrowed2, used2);
    assert_eq!(&buf2[..narrowed2 as usize], &orig2_active[..]);
    assert_eq!(&buf2[widened2 as usize..], &trailing2[..]);
    assert_matches_oracle(&buf2, narrowed2, &oracle2, 2);

    // 3. n = 32 multi-chunk roundtrip (chunk 0 has 32 items, chunk 1 has 3 items).
    let (mut buf32, mut used32) = init_empty(8192);
    let mut oracle32 = Vec::new();
    for i in 0..35u32 {
        let s = format!("entry-{i:03}-payload").into_bytes();
        used32 = push_item_helper(&mut buf32, used32, &s, DEFAULT_CHUNK_SIZE).unwrap();
        oracle32.push(s);
    }
    let orig32_active = buf32[..used32 as usize].to_vec();
    assert_eq!(
        preflight_widen_chunk(&buf32, used32, DEFAULT_CHUNK_SIZE, 0),
        Ok(62)
    );
    let (widened32, g32) = widen_chunk_in_place(&mut buf32, used32, DEFAULT_CHUNK_SIZE, 0).unwrap();
    assert_eq!(g32, 62);
    assert_eq!(widened32, used32 + 62);
    let trailing32 = buf32[widened32 as usize..].to_vec();
    let (narrowed32, s32) =
        narrow_chunk_in_place(&mut buf32, widened32, DEFAULT_CHUNK_SIZE, 0).unwrap();
    assert_eq!(s32, 62);
    assert_eq!(narrowed32, used32);
    assert_eq!(&buf32[..narrowed32 as usize], &orig32_active[..]);
    assert_eq!(&buf32[widened32 as usize..], &trailing32[..]);
    assert_matches_oracle(&buf32, narrowed32, &oracle32, DEFAULT_CHUNK_SIZE);

    // 4. Full grow -> canonical wide -> shrink -> narrow demotion cycle + no-op checks.
    let (mut buf, mut used) = init_empty(100_000);
    let a = vec![b'a'; 10_000];
    let b = vec![b'b'; 10_000];
    let c = vec![b'c'; 10_000];
    let d = b"chunk1-0".to_vec();
    let e = b"chunk1-1".to_vec();
    for item in [&a, &b, &c, &d, &e] {
        used = push_item_helper(&mut buf, used, item, 3).unwrap();
    }
    // Already narrow -> zero-write no-op!
    let snap = buf.clone();
    assert_eq!(narrow_chunk_in_place(&mut buf, used, 3, 0), Ok((used, 0)));
    assert_eq!(buf, snap);

    // Widen chunk 0 (+4 B), grow item 0 to 15_000 B (payload = 35_000 B > 32_767 B).
    let (nu, g) = widen_chunk_in_place(&mut buf, used, 3, 0).unwrap();
    assert_eq!(g, 4);
    used = nu;
    let item0_start = 16 + 10; // chunks_base=16, wide dir(3)=10
    let runs_grow = [
        DirRun::new_u32(12, 1, 8, used - 16, true),
        DirRun::new_u32(18, 2, 4, 30_000, true),
    ];
    let slot = splice_reserve(
        &mut used,
        0,
        &mut buf,
        blubber_core::Span {
            start: item0_start,
            end: item0_start + 10_000,
        },
        15_000,
        None,
        &runs_grow,
    )
    .unwrap();
    buf[slot.start as usize..slot.end as usize].fill(b'A');
    assert!(read_chunk_meta(&buf[..used as usize], 3, 0).unwrap().wide);

    // Still > 32_767 B -> narrow_chunk_in_place is a zero-write no-op!
    let snap = buf.clone();
    assert_eq!(narrow_chunk_in_place(&mut buf, used, 3, 0), Ok((used, 0)));
    assert_eq!(buf, snap);

    // Shrink item 0 from 15_000 B -> 5_000 B (payload = 25_000 B <= 32_767 B, transiently over-wide).
    let runs_shrink = [
        DirRun::new_u32(12, 1, 8, used - 16, true),
        DirRun::new_u32(18, 2, 4, 35_000, true),
    ];
    let slot = splice_reserve(
        &mut used,
        0,
        &mut buf,
        blubber_core::Span {
            start: item0_start,
            end: item0_start + 15_000,
        },
        5_000,
        None,
        &runs_shrink,
    )
    .unwrap();
    let shrunk_a = vec![b'x'; 5_000];
    buf[slot.start as usize..slot.end as usize].copy_from_slice(&shrunk_a);

    // Demote wide -> narrow via narrow_chunk_in_place!
    let (demoted_used, shrink) = narrow_chunk_in_place(&mut buf, used, 3, 0).unwrap();
    assert_eq!(shrink, 4);
    assert_eq!(demoted_used + shrink, used);
    used = demoted_used;
    assert!(!read_chunk_meta(&buf[..used as usize], 3, 0).unwrap().wide);
    assert_matches_oracle(&buf, used, &[shrunk_a, b, c, d, e], 3);

    // 5. Corrupt wide inner end (> 32_767) -> Err with 0 bytes written!
    let (mut bad_end, mut bad_end_len) = init_empty(1024);
    for s in [&b"aa"[..], b"bb", b"cc", b"dd"] {
        bad_end_len = push_item_helper(&mut bad_end, bad_end_len, s, 2).unwrap();
    }
    let (bad_end_len, _) = widen_chunk_in_place(&mut bad_end, bad_end_len, 2, 0).unwrap();
    // Chunk 0 starts at chunks_base = 16; wide inner_end[0] is at 18..22.
    write_u32_le(&mut bad_end, 18, NARROW_PAYLOAD_LIMIT + 1);
    let snap = bad_end.clone();
    assert!(matches!(
        narrow_chunk_in_place(&mut bad_end, bad_end_len, 2, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));
    assert_eq!(bad_end, snap);

    // 6. Corrupt outer suffix (3 chunks: corrupt outer[1].end) -> Err with 0 bytes written!
    let (mut bad_suf, mut bad_suf_len) = init_empty(1024);
    for s in [&b"c0a"[..], b"c0b", b"c1a", b"c1b", b"c2a"] {
        bad_suf_len = push_item_helper(&mut bad_suf, bad_suf_len, s, 2).unwrap();
    }
    let (bad_suf_len, _) = widen_chunk_in_place(&mut bad_suf, bad_suf_len, 2, 0).unwrap();
    // outer[1].end is at 8 + 8 + 4 = 20; corrupt it to exceed total_chunks_len.
    write_u32_le(&mut bad_suf, 20, 999_999);
    let snap = bad_suf.clone();
    assert!(matches!(
        narrow_chunk_in_place(&mut bad_suf, bad_suf_len, 2, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));
    assert_eq!(bad_suf, snap);

    // Also corrupt outer[1].end to be < chunk 0 end (would underflow if not checked).
    write_u32_le(&mut bad_suf, 20, 1);
    let snap = bad_suf.clone();
    assert!(matches!(
        narrow_chunk_in_place(&mut bad_suf, bad_suf_len, 2, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));
    assert_eq!(bad_suf, snap);
}

#[test]
fn preflight_narrow_chunk_valid_noop_transient_and_corrupt_rejection() {
    // 1. Narrow chunk returns Ok(0).
    let (mut buf_n, mut used_n) = init_empty(1024);
    for i in 0..5u32 {
        let s = format!("narrow-{i}");
        used_n = push_item_helper(&mut buf_n, used_n, s.as_bytes(), DEFAULT_CHUNK_SIZE).unwrap();
    }
    assert_eq!(
        preflight_narrow_chunk(&buf_n[..used_n as usize], used_n, DEFAULT_CHUNK_SIZE, 0),
        Ok(0)
    );

    // 2. Canonical wide chunk (before shrink) returns 2 * (n - 1).
    let (mut buf_w, mut used_w) = init_empty(100_000);
    let big = vec![b'w'; 35_000];
    used_w = push_item_helper(&mut buf_w, used_w, &big, DEFAULT_CHUNK_SIZE).unwrap();
    for i in 0..31u32 {
        let s = format!("tail-{i:02}");
        used_w = push_item_helper(&mut buf_w, used_w, s.as_bytes(), DEFAULT_CHUNK_SIZE).unwrap();
    }
    // Add a second chunk so chunk 0 is not the last chunk (exercises outer suffix check).
    used_w = push_item_helper(&mut buf_w, used_w, b"chunk1-item0", DEFAULT_CHUNK_SIZE).unwrap();
    assert_eq!(
        preflight_narrow_chunk(&buf_w[..used_w as usize], used_w, DEFAULT_CHUNK_SIZE, 0),
        Ok(2 * 31)
    );
    // Chunk 1 is narrow -> Ok(0).
    assert_eq!(
        preflight_narrow_chunk(&buf_w[..used_w as usize], used_w, DEFAULT_CHUNK_SIZE, 1),
        Ok(0)
    );

    // 3. Transiently over-wide chunk (after shrink / after widen_chunk_in_place) returns 2 * (n - 1),
    //    and 1-item wide chunk returns Ok(0).
    let (mut buf_t, mut used_t) = init_empty(1024);
    for s in [&b"aa"[..], b"bb", b"cc", b"dd", b"ee"] {
        used_t = push_item_helper(&mut buf_t, used_t, s, 2).unwrap();
    }
    let (used_t, _) = widen_chunk_in_place(&mut buf_t, used_t, 2, 0).unwrap();
    assert_eq!(
        preflight_narrow_chunk(&buf_t[..used_t as usize], used_t, 2, 0),
        Ok(2)
    );
    // Widen single-item chunk 2 -> returns Ok(0).
    let (used_t, _) = widen_chunk_in_place(&mut buf_t, used_t, 2, 2).unwrap();
    assert_eq!(
        preflight_narrow_chunk(&buf_t[..used_t as usize], used_t, 2, 2),
        Ok(0)
    );

    // 4. Invalid schema / used_len / chunk_idx bounds.
    let tight = &buf_w[..used_w as usize];
    assert_eq!(
        preflight_narrow_chunk(tight, used_w, 0, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        preflight_narrow_chunk(tight, used_w, CHUNK_COUNT_MASK + 1, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert_eq!(
        preflight_narrow_chunk(tight, used_w + 1, DEFAULT_CHUNK_SIZE, 0),
        Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET))
    );
    assert_eq!(
        preflight_narrow_chunk(tight, used_w, DEFAULT_CHUNK_SIZE, 2),
        Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
    );

    // 5. Corrupt inner end > payload_len -> Err(InvalidBoundary).
    let mut bad_inner = buf_t[..used_t as usize].to_vec();
    // 3 chunks -> chunks_base = 8 + 2 * 8 = 24; chunk 0 wide inner_end[0] is at 26..30.
    write_u32_le(&mut bad_inner, 26, 999);
    assert!(matches!(
        preflight_narrow_chunk(&bad_inner, used_t, 2, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));

    // 6. Corrupt outer suffix -> Err(InvalidBoundary).
    let mut bad_outer_hi = buf_t[..used_t as usize].to_vec();
    // outer[1].end is at 8 + 8 + 4 = 20; exceed total_chunks_len.
    write_u32_le(&mut bad_outer_hi, 20, 999_999);
    assert!(matches!(
        preflight_narrow_chunk(&bad_outer_hi, used_t, 2, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));
    let mut bad_outer_lo = buf_t[..used_t as usize].to_vec();
    // outer[1].end < chunk 0 end -> underflow/boundary error.
    write_u32_le(&mut bad_outer_lo, 20, 1);
    assert!(matches!(
        preflight_narrow_chunk(&bad_outer_lo, used_t, 2, 0),
        Err(Error::Fault {
            kind: ErrorKind::InvalidBoundary,
            ..
        })
    ));
}
