//! Runtime verification of fast strided `DirRun` splicing (`stride = 4`, `36`, `12`),
//! byte-level frame preservation (interleaved map keys, middle-region shift, upper spare),
//! schema validity preservation (`validate`), and Theorem A zero-writes-on-`Err`.

#![forbid(unsafe_code)]

use blubber_core::splice::{preflight_dir_runs, splice_indexed, splice_region, CountPatch, DirRun};
use blubber_core::{compare_lex_bytes, validate_utf8, Error, ErrorKind, Span};
use core::cmp::Ordering;

fn write_le32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn read_le32(buf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(buf[at..at + 4].try_into().unwrap())
}

fn check_var_list_str(bytes: &[u8]) {
    let count = read_le32(bytes, 0) as usize;
    let payload_start = 4 + count.saturating_sub(1) * 4;
    let payload_len = bytes.len() - payload_start;
    let mut prev = 0usize;
    for i in 0..count {
        let end = if i + 1 == count {
            payload_len
        } else {
            read_le32(bytes, 4 + i * 4) as usize
        };
        assert!(prev <= end && end <= payload_len);
        validate_utf8(&bytes[payload_start + prev..payload_start + end]).unwrap();
        prev = end;
    }
}

fn var_list_element(bytes: &[u8], index: u32) -> Span {
    let count = read_le32(bytes, 0);
    assert!(index < count);
    let payload_start = 4 + count.saturating_sub(1) * 4;
    let start = if index == 0 {
        0
    } else {
        read_le32(bytes, 4 + (index as usize - 1) * 4)
    };
    let end = if index + 1 == count {
        bytes.len() as u32 - payload_start
    } else {
        read_le32(bytes, 4 + index as usize * 4)
    };
    Span {
        start: payload_start + start,
        end: payload_start + end,
    }
}

fn check_var_map_str(bytes: &[u8], key_width: usize) {
    let count = read_le32(bytes, 0) as usize;
    let stride = key_width + 4;
    let payload_start = 4 + count * stride;
    let payload_len = bytes.len() - payload_start;
    let mut prev_end = 0usize;
    let mut prev_key: Option<&[u8]> = None;
    for i in 0..count {
        let k_off = 4 + i * stride;
        let k = &bytes[k_off..k_off + key_width];
        if let Some(pk) = prev_key {
            assert_eq!(compare_lex_bytes(pk, k), Ordering::Less);
        }
        prev_key = Some(k);
        let end = read_le32(bytes, k_off + key_width) as usize;
        assert!(prev_end <= end && end <= payload_len);
        validate_utf8(&bytes[payload_start + prev_end..payload_start + end]).unwrap();
        prev_end = end;
    }
    if count > 0 {
        assert_eq!(prev_end, payload_len);
    } else {
        assert_eq!(payload_len, 0);
    }
}

fn var_map_key(bytes: &[u8], key_width: usize, index: u32) -> Span {
    let count = read_le32(bytes, 0);
    assert!(index < count);
    let start = 4 + index * (key_width as u32 + 4);
    Span {
        start,
        end: start + key_width as u32,
    }
}

fn var_map_value(bytes: &[u8], key_width: usize, index: u32) -> Span {
    let count = read_le32(bytes, 0);
    assert!(index < count);
    let stride = key_width as u32 + 4;
    let payload_start = 4 + count * stride;
    let start = if index == 0 {
        0
    } else {
        read_le32(
            bytes,
            (4 + (index - 1) * stride + key_width as u32) as usize,
        )
    };
    let end = read_le32(bytes, (4 + index * stride + key_width as u32) as usize);
    Span {
        start: payload_start + start,
        end: payload_start + end,
    }
}

fn check_fixed_map(bytes: &[u8], key_width: usize, val_width: usize) {
    let count = read_le32(bytes, 0) as usize;
    let stride = key_width + val_width;
    assert_eq!(bytes.len(), 4 + count * stride);
    for i in 1..count {
        let pk = &bytes[4 + (i - 1) * stride..4 + (i - 1) * stride + key_width];
        let ck = &bytes[4 + i * stride..4 + i * stride + key_width];
        assert_eq!(compare_lex_bytes(pk, ck), Ordering::Less);
    }
}

fn check_two_var_struct(bytes: &[u8], check_first: impl Fn(&[u8])) {
    let end0 = read_le32(bytes, 0) as usize;
    assert!(4 + end0 <= bytes.len());
    check_first(&bytes[4..4 + end0]);
    validate_utf8(&bytes[4 + end0..]).unwrap();
}

fn encode_var_list_str(items: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    if items.len() > 1 {
        let mut acc = 0u32;
        for item in &items[..items.len() - 1] {
            acc += item.len() as u32;
            out.extend_from_slice(&acc.to_le_bytes());
        }
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

fn encode_var_map_str(key_width: usize, entries: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    let mut acc = 0u32;
    for (k, v) in entries {
        assert_eq!(k.len(), key_width);
        acc += v.len() as u32;
        out.extend_from_slice(k);
        out.extend_from_slice(&acc.to_le_bytes());
    }
    for (_, v) in entries {
        out.extend_from_slice(v);
    }
    out
}

fn encode_var_struct(fields: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    if fields.len() > 1 {
        let mut acc = 0u32;
        for f in &fields[..fields.len() - 1] {
            acc += f.len() as u32;
            out.extend_from_slice(&acc.to_le_bytes());
        }
    }
    for f in fields {
        out.extend_from_slice(f);
    }
    out
}

fn make_key(width: usize, tag: u8) -> Vec<u8> {
    let mut k = vec![0u8; width];
    k[0] = tag;
    for (i, b) in k.iter_mut().enumerate().skip(1) {
        *b = tag.wrapping_mul(17).wrapping_add(i as u8);
    }
    k
}

#[test]
fn splice_region_stride4_list_str_grow_and_shrink_validates() {
    let initial = encode_var_list_str(&[b"alpha", b"beta", b"gamma", b"delta"]);
    let fixed_base = 12u32;
    let mut var = vec![0xE5u8; 128];
    var[..initial.len()].copy_from_slice(&initial);
    let mut used = fixed_base + initial.len() as u32;

    check_var_list_str(&var[..initial.len()]);

    // Grow element 1 ("beta" -> "BETA_LONG_STRING", delta = +12)
    let span1 = var_list_element(&var[..(used - fixed_base) as usize], 1);
    let payload_len = (used - fixed_base) - 16; // 4 count + 3*4 dir = 16
    let runs = [DirRun {
        offset: 4 + 4, // dir[1], dir[2]
        count: 2,
        stride: 4,
        payload_len,
        check_monotone: true,
        is_u16: false,
    }];
    let new_used = splice_region(
        &mut used,
        fixed_base,
        &mut var,
        span1,
        b"BETA_LONG_STRING",
        None,
        &runs,
    )
    .unwrap();
    let var_used = (new_used - fixed_base) as usize;
    check_var_list_str(&var[..var_used]);

    // Untouched prefix dir[0] == 5, patched dir[1] == 21, dir[2] == 26
    assert_eq!(read_le32(&var, 0), 4);
    assert_eq!(read_le32(&var, 4), 5);
    assert_eq!(read_le32(&var, 8), 21);
    assert_eq!(read_le32(&var, 12), 26);
    for (i, expected) in [&b"alpha"[..], b"BETA_LONG_STRING", b"gamma", b"delta"]
        .iter()
        .enumerate()
    {
        let s = var_list_element(&var[..var_used], i as u32);
        assert_eq!(&var[s.start as usize..s.end as usize], *expected);
    }
    // Upper spare bytes untouched
    assert!(var[var_used..].iter().all(|&b| b == 0xE5));

    // Shrink element 0 ("alpha" -> "", delta = -5)
    let span0 = var_list_element(&var[..var_used], 0);
    let runs_shrink = [DirRun {
        offset: 4,
        count: 3,
        stride: 4,
        payload_len: (var_used - 16) as u32,
        check_monotone: true,
        is_u16: false,
    }];
    let after_used = splice_region(
        &mut used,
        fixed_base,
        &mut var,
        span0,
        b"",
        None,
        &runs_shrink,
    )
    .unwrap();
    let after_var_used = (after_used - fixed_base) as usize;
    check_var_list_str(&var[..after_var_used]);
    for (i, expected) in [&b""[..], b"BETA_LONG_STRING", b"gamma", b"delta"]
        .iter()
        .enumerate()
    {
        let s = var_list_element(&var[..after_var_used], i as u32);
        assert_eq!(&var[s.start as usize..s.end as usize], *expected);
    }
    assert!(var[var_used..].iter().all(|&b| b == 0xE5));
}

#[test]
fn splice_region_stride36_map_address_str_keys_untouched_and_validates() {
    let keys: Vec<Vec<u8>> = (1..=5).map(|t| make_key(32, t * 10)).collect();
    let vals: [&[u8]; 5] = [b"v0", b"val1", b"value_2", b"v3", b"final4"];
    let entries: Vec<(&[u8], &[u8])> = keys
        .iter()
        .zip(vals.iter())
        .map(|(k, v)| (k.as_slice(), *v))
        .collect();
    let initial = encode_var_map_str(32, &entries);
    let fixed_base = 12u32;
    let mut var = vec![0xD3u8; 512];
    var[..initial.len()].copy_from_slice(&initial);
    let mut used = fixed_base + initial.len() as u32;

    check_var_map_str(&var[..initial.len()], 32);

    // Grow entry 1 ("val1" -> "VAL1_EXPANDED_15", delta = +12) using stride = 36 fast path
    let vspan = var_map_value(&var[..(used - fixed_base) as usize], 32, 1);
    let dir_end = 4 + 5 * 36;
    let payload_len = (used - fixed_base) - dir_end as u32;
    let runs = [DirRun {
        offset: (4 + 36 + 32) as u32, // end word of entry 1
        count: 4,                     // entries 1, 2, 3, 4
        stride: 36,
        payload_len,
        check_monotone: true,
        is_u16: false,
    }];
    let new_used = splice_region(
        &mut used,
        fixed_base,
        &mut var,
        vspan,
        b"VAL1_EXPANDED_15",
        None,
        &runs,
    )
    .unwrap();
    let var_used = (new_used - fixed_base) as usize;
    check_var_map_str(&var[..var_used], 32);

    // Verify EVERY 32-byte interleaved key is 100% untouched!
    let expected_vals: [&[u8]; 5] = [b"v0", b"VAL1_EXPANDED_15", b"value_2", b"v3", b"final4"];
    for i in 0..5 {
        let ks = var_map_key(&var[..var_used], 32, i as u32);
        assert_eq!(&var[ks.start as usize..ks.end as usize], keys[i].as_slice());
        let vs = var_map_value(&var[..var_used], 32, i as u32);
        assert_eq!(&var[vs.start as usize..vs.end as usize], expected_vals[i]);
    }
    assert!(var[var_used..].iter().all(|&b| b == 0xD3));

    // Shrink entry 1 ("VAL1_EXPANDED_15" -> "x", delta = -15) with stride = 36
    let shrink_span = var_map_value(&var[..var_used], 32, 1);
    let shrink_runs = [DirRun {
        offset: (4 + 36 + 32) as u32,
        count: 4,
        stride: 36,
        payload_len: (var_used - dir_end) as u32,
        check_monotone: true,
        is_u16: false,
    }];
    let after_used = splice_region(
        &mut used,
        fixed_base,
        &mut var,
        shrink_span,
        b"x",
        None,
        &shrink_runs,
    )
    .unwrap();
    let after_var_used = (after_used - fixed_base) as usize;
    check_var_map_str(&var[..after_var_used], 32);
    let expected_after_shrink: [&[u8]; 5] = [b"v0", b"x", b"value_2", b"v3", b"final4"];
    for i in 0..5 {
        let ks = var_map_key(&var[..after_var_used], 32, i as u32);
        assert_eq!(&var[ks.start as usize..ks.end as usize], keys[i].as_slice());
        let vs = var_map_value(&var[..after_var_used], 32, i as u32);
        assert_eq!(
            &var[vs.start as usize..vs.end as usize],
            expected_after_shrink[i]
        );
    }
    assert!(var[var_used..].iter().all(|&b| b == 0xD3));
}

#[test]
fn splice_region_generic_stride12_map_u64_str_keys_untouched_and_validates() {
    let keys: Vec<Vec<u8>> = (1..=4).map(|t| make_key(8, t * 20)).collect();
    let vals: [&[u8]; 4] = [b"zero", b"one", b"two", b"three"];
    let entries: Vec<(&[u8], &[u8])> = keys
        .iter()
        .zip(vals.iter())
        .map(|(k, v)| (k.as_slice(), *v))
        .collect();
    let initial = encode_var_map_str(8, &entries);
    let fixed_base = 12u32;
    let mut var = vec![0xB7u8; 256];
    var[..initial.len()].copy_from_slice(&initial);
    let mut used = fixed_base + initial.len() as u32;

    check_var_map_str(&var[..initial.len()], 8);

    // Test both check_monotone = true and check_monotone = false on generic stride = 12
    for (idx, repl, check_mono) in [(0usize, &b"ZERO_GROWN"[..], true), (2usize, b"2", false)] {
        let cur_used = (used - fixed_base) as usize;
        let vspan = var_map_value(&var[..cur_used], 8, idx as u32);
        let dir_end = 4 + 4 * 12;
        let runs = [DirRun {
            offset: (4 + idx * 12 + 8) as u32,
            count: (4 - idx) as u32,
            stride: 12,
            payload_len: (cur_used - dir_end) as u32,
            check_monotone: check_mono,
            is_u16: false,
        }];
        let new_used =
            splice_region(&mut used, fixed_base, &mut var, vspan, repl, None, &runs).unwrap();
        let next_used = (new_used - fixed_base) as usize;
        check_var_map_str(&var[..next_used], 8);
        for (i, key) in keys.iter().enumerate() {
            let ks = var_map_key(&var[..next_used], 8, i as u32);
            assert_eq!(&var[ks.start as usize..ks.end as usize], key.as_slice());
        }
    }

    let final_used = (used - fixed_base) as usize;
    let expected: [&[u8]; 4] = [b"ZERO_GROWN", b"one", b"2", b"three"];
    for (i, exp) in expected.iter().enumerate() {
        let vs = var_map_value(&var[..final_used], 8, i as u32);
        assert_eq!(&var[vs.start as usize..vs.end as usize], *exp);
    }
}

#[test]
fn splice_indexed_stride4_nested_var_list_insert_remove_validates() {
    let list_bytes = encode_var_list_str(&[b"aa", b"bbb", b"cccc"]);
    let initial = encode_var_struct(&[&list_bytes, b"TAIL_SIBLING"]);
    let fixed_base = 12u32;
    let mut var = vec![0x99u8; 256];
    var[..initial.len()].copy_from_slice(&initial);
    let mut used = fixed_base + initial.len() as u32;

    check_two_var_struct(&var[..initial.len()], check_var_list_str);

    let new_end_word = 6u32.to_le_bytes();
    let new_used = splice_indexed(
        &mut used,
        fixed_base,
        &mut var,
        Span { start: 12, end: 12 },
        &new_end_word,
        Span { start: 18, end: 18 },
        b"INS!",
        Some(CountPatch {
            offset: 4,
            new_count: 4,
        }),
        &[DirRun {
            offset: 0,
            count: 1,
            stride: 4,
            payload_len: (initial.len() - 4) as u32,
            check_monotone: true,
            is_u16: false,
        }],
        Some(DirRun {
            offset: 12,
            count: 1,
            stride: 4,
            payload_len: 9, // "aa"+"bbb"+"cccc"
            check_monotone: true,
            is_u16: false,
        }),
    )
    .unwrap();
    let var_used = (new_used - fixed_base) as usize;
    check_two_var_struct(&var[..var_used], check_var_list_str);

    let list_end = 4 + read_le32(&var, 0) as usize;
    assert_eq!(&var[list_end..var_used], b"TAIL_SIBLING");
    let list_slice = &var[4..list_end];
    for (i, expected) in [&b"aa"[..], b"INS!", b"bbb", b"cccc"].iter().enumerate() {
        let s = var_list_element(list_slice, i as u32);
        assert_eq!(&list_slice[s.start as usize..s.end as usize], *expected);
    }
    assert!(var[var_used..].iter().all(|&b| b == 0x99));

    // Remove index 1 ("INS!") back out -> must restore exact original bytes!
    let after_used = splice_indexed(
        &mut used,
        fixed_base,
        &mut var,
        Span { start: 12, end: 16 },
        b"",
        Span { start: 22, end: 26 },
        b"",
        Some(CountPatch {
            offset: 4,
            new_count: 3,
        }),
        &[DirRun {
            offset: 0,
            count: 1,
            stride: 4,
            payload_len: (var_used - 4) as u32,
            check_monotone: true,
            is_u16: false,
        }],
        Some(DirRun {
            offset: 16,
            count: 1,
            stride: 4,
            payload_len: 13,
            check_monotone: true,
            is_u16: false,
        }),
    )
    .unwrap();
    let after_var_used = (after_used - fixed_base) as usize;
    check_two_var_struct(&var[..after_var_used], check_var_list_str);
    assert_eq!(&var[..after_var_used], initial.as_slice());
}

fn run_nested_var_map_indexed_roundtrip(key_width: usize) {
    let k0 = make_key(key_width, 10);
    let k1 = make_key(key_width, 20);
    let k2 = make_key(key_width, 30);
    let k3 = make_key(key_width, 40);
    let stride = key_width + 4;

    let map_bytes = encode_var_map_str(key_width, &[(&k0, b"v0"), (&k2, b"val2"), (&k3, b"v333")]);
    let initial = encode_var_struct(&[&map_bytes, b"SIBLING_AFTER_MAP"]);
    let fixed_base = 12u32;
    let mut var = vec![0x6Au8; 512];
    var[..initial.len()].copy_from_slice(&initial);
    let mut used = fixed_base + initial.len() as u32;

    check_two_var_struct(&var[..initial.len()], |m| check_var_map_str(m, key_width));

    let dir_ins_at = (8 + stride) as u32;
    let payload_start = 8 + 3 * stride;
    let val_ins_at = (payload_start + 2) as u32;

    let mut dir_repl = Vec::with_capacity(stride);
    dir_repl.extend_from_slice(&k1);
    dir_repl.extend_from_slice(&(2u32 + 10u32).to_le_bytes()); // end = len("v0") + len("MIDDLE_VAL") = 12

    let new_used = splice_indexed(
        &mut used,
        fixed_base,
        &mut var,
        Span {
            start: dir_ins_at,
            end: dir_ins_at,
        },
        &dir_repl,
        Span {
            start: val_ins_at,
            end: val_ins_at,
        },
        b"MIDDLE_VAL",
        Some(CountPatch {
            offset: 4,
            new_count: 4,
        }),
        &[DirRun {
            offset: 0,
            count: 1,
            stride: 4,
            payload_len: (initial.len() - 4) as u32,
            check_monotone: true,
            is_u16: false,
        }],
        Some(DirRun {
            offset: dir_ins_at + key_width as u32, // end word of k2 (and k3) in middle region
            count: 2,
            stride: stride as u32,
            payload_len: 10, // len("v0") + len("val2") + len("v333")
            check_monotone: true,
            is_u16: false,
        }),
    )
    .unwrap();
    let var_used = (new_used - fixed_base) as usize;
    check_two_var_struct(&var[..var_used], |m| check_var_map_str(m, key_width));

    let map_end = 4 + read_le32(&var, 0) as usize;
    assert_eq!(&var[map_end..var_used], b"SIBLING_AFTER_MAP");
    let map_slice = &var[4..map_end];

    let expected_keys = [&k0, &k1, &k2, &k3];
    let expected_vals: [&[u8]; 4] = [b"v0", b"MIDDLE_VAL", b"val2", b"v333"];
    for i in 0..4 {
        let ks = var_map_key(map_slice, key_width, i as u32);
        assert_eq!(
            &map_slice[ks.start as usize..ks.end as usize],
            expected_keys[i].as_slice()
        );
        let vs = var_map_value(map_slice, key_width, i as u32);
        assert_eq!(
            &map_slice[vs.start as usize..vs.end as usize],
            expected_vals[i]
        );
    }
    assert!(var[var_used..].iter().all(|&b| b == 0x6A));

    // Now remove (k1, b"MIDDLE_VAL") back out via splice_indexed -> exact original bytes!
    let new_payload_start = 8 + 4 * stride;
    let after_used = splice_indexed(
        &mut used,
        fixed_base,
        &mut var,
        Span {
            start: dir_ins_at,
            end: dir_ins_at + stride as u32,
        },
        b"",
        Span {
            start: (new_payload_start + 2) as u32,
            end: (new_payload_start + 12) as u32,
        },
        b"",
        Some(CountPatch {
            offset: 4,
            new_count: 3,
        }),
        &[DirRun {
            offset: 0,
            count: 1,
            stride: 4,
            payload_len: (var_used - 4) as u32,
            check_monotone: true,
            is_u16: false,
        }],
        Some(DirRun {
            offset: dir_ins_at + stride as u32 + key_width as u32, // k2 & k3 end words
            count: 2,
            stride: stride as u32,
            payload_len: 20,
            check_monotone: true,
            is_u16: false,
        }),
    )
    .unwrap();
    let after_var_used = (after_used - fixed_base) as usize;
    check_two_var_struct(&var[..after_var_used], |m| check_var_map_str(m, key_width));
    assert_eq!(&var[..after_var_used], initial.as_slice());
}

#[test]
fn splice_indexed_stride36_var_map_insert_remove_interleaved_keys_validates() {
    run_nested_var_map_indexed_roundtrip(32);
}

#[test]
fn splice_indexed_generic_stride12_var_map_insert_remove_validates() {
    run_nested_var_map_indexed_roundtrip(8);
}

#[test]
fn theorem_a_zero_writes_on_err_all_strides() {
    for stride in [4u32, 36u32, 12u32] {
        let count = 3u32;
        let dir_bytes = (count as usize) * (stride as usize);
        let target_start = dir_bytes as u32;
        let mut var = vec![0x42u8; dir_bytes + 64];
        let fixed_base = 12u32;
        let mut used = fixed_base + target_start + 16;

        // Place valid ascending words [5, 10, 15] at stride offsets
        write_le32(&mut var, 0, 5);
        write_le32(&mut var, stride as usize, 10);
        write_le32(&mut var, (2 * stride) as usize, 15);
        var[dir_bytes..dir_bytes + 16].copy_from_slice(b"0123456789abcdef");

        // 1. Underflow (word 0 = 5, delta = -6 -> 5 - 6 < 0) with check_monotone = true and false
        for mono in [true, false] {
            let before = var.clone();
            let before_used = used;
            let err = splice_region(
                &mut used,
                fixed_base,
                &mut var,
                Span {
                    start: target_start,
                    end: target_start + 8,
                },
                b"ab", // delta = -6
                None,
                &[DirRun {
                    offset: 0,
                    count,
                    stride,
                    payload_len: 16,
                    check_monotone: mono,
                    is_u16: false,
                }],
            )
            .unwrap_err();
            assert!(matches!(
                err,
                Error::Fault {
                    kind: ErrorKind::ArithmeticOverflow,
                    ..
                }
            ));
            assert_eq!(used, before_used);
            assert_eq!(var, before);
        }

        // 2. Exceeds payload_len (word 2 = 15 > payload_len = 12)
        for mono in [true, false] {
            let before = var.clone();
            let before_used = used;
            let err = splice_region(
                &mut used,
                fixed_base,
                &mut var,
                Span {
                    start: target_start,
                    end: target_start + 2,
                },
                b"abcd",
                None,
                &[DirRun {
                    offset: 0,
                    count,
                    stride,
                    payload_len: 12,
                    check_monotone: mono,
                    is_u16: false,
                }],
            )
            .unwrap_err();
            assert!(matches!(
                err,
                Error::Fault {
                    kind: ErrorKind::InvalidBoundary,
                    ..
                }
            ));
            assert_eq!(used, before_used);
            assert_eq!(var, before);
        }

        // 3. Non-monotone word (10 > 7) rejected when check_monotone = true
        write_le32(&mut var, (2 * stride) as usize, 7);
        let before = var.clone();
        let before_used = used;
        let err = splice_region(
            &mut used,
            fixed_base,
            &mut var,
            Span {
                start: target_start,
                end: target_start + 2,
            },
            b"abcd",
            None,
            &[DirRun {
                offset: 0,
                count,
                stride,
                payload_len: 16,
                check_monotone: true,
                is_u16: false,
            }],
        )
        .unwrap_err();
        assert!(matches!(
            err,
            Error::Fault {
                kind: ErrorKind::InvalidBoundary,
                ..
            }
        ));
        assert_eq!(used, before_used);
        assert_eq!(var, before);

        // 4. Positive overflow (u32::MAX + 2 > u32::MAX)
        write_le32(&mut var, (2 * stride) as usize, u32::MAX);
        for mono in [true, false] {
            let before = var.clone();
            let before_used = used;
            let err = splice_region(
                &mut used,
                fixed_base,
                &mut var,
                Span {
                    start: target_start,
                    end: target_start + 2,
                },
                b"abcd", // delta = +2
                None,
                &[DirRun {
                    offset: 0,
                    count,
                    stride,
                    payload_len: u32::MAX,
                    check_monotone: mono,
                    is_u16: false,
                }],
            )
            .unwrap_err();
            assert!(matches!(
                err,
                Error::Fault {
                    kind: ErrorKind::ArithmeticOverflow,
                    ..
                }
            ));
            assert_eq!(used, before_used);
            assert_eq!(var, before);
        }

        // 5. Invalid self_dir_run in splice_indexed -> zero writes!
        write_le32(&mut var, (2 * stride) as usize, 15);
        let before = var.clone();
        let before_used = used;
        let err = splice_indexed(
            &mut used,
            fixed_base,
            &mut var,
            Span { start: 0, end: 0 },
            b"ABCD",
            Span {
                start: target_start,
                end: target_start + 10,
            },
            b"x", // val_delta = -9 -> underflows word 0 (= 5)
            None,
            &[],
            Some(DirRun {
                offset: 0,
                count,
                stride,
                payload_len: 16,
                check_monotone: true,
                is_u16: false,
            }),
        )
        .unwrap_err();
        assert!(matches!(
            err,
            Error::Fault {
                kind: ErrorKind::ArithmeticOverflow,
                ..
            }
        ));
        assert_eq!(used, before_used);
        assert_eq!(var, before);

        // 6. preflight_dir_runs agrees with splice_region admission
        assert!(preflight_dir_runs(
            &var,
            &[DirRun {
                offset: 0,
                count,
                stride,
                payload_len: 16,
                check_monotone: true,
                is_u16: false,
            }],
            3,
            target_start,
            None,
        )
        .is_ok());
        assert!(preflight_dir_runs(
            &var,
            &[DirRun {
                offset: 0,
                count,
                stride: 2, // < 4 -> InvalidSchema
                payload_len: 16,
                check_monotone: true,
                is_u16: false,
            }],
            3,
            target_start,
            None,
        )
        .is_err());
    }
}

#[test]
fn splice_region_fixed_map_insert_preserves_valid() {
    let mut var = vec![0x7Eu8; 64];
    let fixed_base = 12u32;
    // Initial 2-entry fixed map: count=2, (k=10, v=100), (k=30, v=300)
    write_le32(&mut var, 0, 2);
    var[4..8].copy_from_slice(&[0, 0, 0, 10]);
    write_le32(&mut var, 8, 100);
    var[12..16].copy_from_slice(&[0, 0, 0, 30]);
    write_le32(&mut var, 16, 300);
    let mut used = fixed_base + 20;
    check_fixed_map(&var[..20], 4, 4);

    // Insert (k=20, v=200) at offset 12 with count_patch -> 3
    let mut entry = [0u8; 8];
    entry[0..4].copy_from_slice(&[0, 0, 0, 20]);
    entry[4..8].copy_from_slice(&200u32.to_le_bytes());
    let new_used = splice_region(
        &mut used,
        fixed_base,
        &mut var,
        Span { start: 12, end: 12 },
        &entry,
        Some(CountPatch {
            offset: 0,
            new_count: 3,
        }),
        &[],
    )
    .unwrap();
    let var_used = (new_used - fixed_base) as usize;
    check_fixed_map(&var[..var_used], 4, 4);
    assert_eq!(var_used, 28);
    assert!(var[28..].iter().all(|&b| b == 0x7E));
}

#[test]
fn monotone_corrupt_word_reports_exact_first_offending_offset() {
    // Regression test for exact first-offending-offset precedence in monotone DirRuns:
    // dir[2] = 9_999 (> payload_len) followed by dir[3] = 20 (< prev) must report
    // dir[2]'s exact offset (InvalidBoundary), not dir[3]'s offset, across strides 4, 36, 12.
    for stride in [4u32, 36, 12] {
        let base_off = 20u32;
        let count = 4u32;
        let payload_len = 100u32;
        let limit = base_off + count * stride;
        let mut buf = vec![0xAAu8; (limit + 16) as usize];
        let vals = [10u32, 15, 9_999, 20];
        for (i, &w) in vals.iter().enumerate() {
            write_le32(&mut buf, (base_off + i as u32 * stride) as usize, w);
        }
        let err = preflight_dir_runs(
            &buf,
            &[DirRun {
                offset: base_off,
                count,
                stride,
                payload_len,
                check_monotone: true,
                is_u16: false,
            }],
            4,
            limit,
            None,
        )
        .unwrap_err();
        assert_eq!(
            err,
            Error::new(ErrorKind::InvalidBoundary, base_off + 2 * stride)
        );

        // Also test monotone ascending overflow past payload_len (e.g. dir[1]=500, dir[2]=600):
        // must report dir[1]'s offset, not dir[3]'s offset.
        let vals_asc = [10u32, 500, 600, 700];
        for (i, &w) in vals_asc.iter().enumerate() {
            write_le32(&mut buf, (base_off + i as u32 * stride) as usize, w);
        }
        let err_asc = preflight_dir_runs(
            &buf,
            &[DirRun {
                offset: base_off,
                count,
                stride,
                payload_len,
                check_monotone: true,
                is_u16: false,
            }],
            4,
            limit,
            None,
        )
        .unwrap_err();
        assert_eq!(
            err_asc,
            Error::new(ErrorKind::InvalidBoundary, base_off + stride)
        );
    }
}
