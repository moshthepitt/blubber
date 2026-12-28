//! Differential, compaction, multi-level split, and adversarial tests for
//! Wire Format v2 `PagedMap<P=2048>` & `PagedSet<P=2048>` (`blubber_core::paged_map`).

use blubber_core::paged_map::{
    compact_leaf_in_place, count, init_empty, path_checked_get, remove, upsert, validate_full_tree,
    verify_leaf_page, DEFAULT_PAGE_SIZE, INLINE_HEADER_LEN, INTERNAL_HEADER_LEN, INTERNAL_SLOT_LEN,
    LEAF_HEADER_LEN, LEAF_SLOT_LEN, MAX_PAGE_SIZE, MAX_TREE_HEIGHT, MIN_PAGE_SIZE, NO_PAGE,
    PAGED_HEADER_LEN, PAGE_KIND_INTERNAL, PAGE_KIND_LEAF,
};
use blubber_core::{Error, ErrorKind};
use std::collections::BTreeMap;

fn read_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn write_u16(buf: &mut [u8], off: usize, v: u16) {
    let b = v.to_le_bytes();
    buf[off] = b[0];
    buf[off + 1] = b[1];
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn write_u32(buf: &mut [u8], off: usize, v: u32) {
    let b = v.to_le_bytes();
    buf[off..off + 4].copy_from_slice(&b);
}

fn assert_matches_model(
    region: &[u8],
    model: &BTreeMap<Vec<u8>, Vec<u8>>,
    page_size: u16,
    check_utf8: bool,
) {
    assert_eq!(count(region).unwrap() as usize, model.len());
    assert_eq!(
        validate_full_tree(region, page_size, check_utf8).unwrap() as usize,
        model.len()
    );
    for (k, v) in model {
        let span = path_checked_get(region, k, page_size, check_utf8)
            .unwrap()
            .expect("key present in model must be found");
        assert_eq!(
            &region[span.start as usize..span.end as usize],
            v.as_slice()
        );
    }
    assert_eq!(
        path_checked_get(
            region,
            b"__definitely_absent_key_99999__",
            page_size,
            check_utf8
        )
        .unwrap(),
        None
    );
}

fn make_addr(id: u32) -> [u8; 32] {
    let mut a = [0u8; 32];
    // Spread entropy across all 32 bytes deterministically.
    let mut x = id.wrapping_mul(0x9E37_79B9).wrapping_add(1);
    for i in 0..8 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        a[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    a
}

#[test]
fn inline_mode_zero_padding_crud_and_theorem_a() {
    let mut tiny = [0xAAu8; 3];
    let snap = tiny;
    assert_eq!(
        init_empty(&mut tiny),
        Err(Error::new(ErrorKind::Capacity, 0))
    );
    assert_eq!(
        tiny, snap,
        "Theorem A: init_empty must not write on Capacity"
    );

    let mut buf = vec![0xCCu8; 4096];
    let mut used = init_empty(&mut buf).unwrap();
    assert_eq!(used, INLINE_HEADER_LEN);
    assert_eq!(count(&buf[..used as usize]).unwrap(), 0);
    assert_eq!(
        validate_full_tree(&buf[..used as usize], DEFAULT_PAGE_SIZE, true).unwrap(),
        0
    );
    assert_eq!(
        path_checked_get(&buf[..used as usize], b"a", DEFAULT_PAGE_SIZE, true).unwrap(),
        None
    );

    let mut model = BTreeMap::new();
    let (n_inline, n_upd): (u32, u32) = if cfg!(miri) { (10, 4) } else { (40, 10) };
    // Insert entries in scrambled order; verify 0% page padding in Mode 0.
    for step in 0u32..n_inline {
        let id = if cfg!(miri) {
            (step * 7 + 3) % n_inline
        } else {
            (step * 17 + 7) % n_inline
        };
        let k = format!("k_{id:03}").into_bytes();
        let v = format!("val_{id:04}").into_bytes();
        used = upsert(&mut buf, used, &k, &v, DEFAULT_PAGE_SIZE).unwrap();
        model.insert(k, v);
        assert_eq!(buf[0], 0, "must stay in Mode 0 inline root");

        let exact_payload: usize = model.iter().map(|(kk, vv)| kk.len() + vv.len()).sum();
        let exact_expected =
            INLINE_HEADER_LEN as usize + model.len() * (LEAF_SLOT_LEN as usize) + exact_payload;
        assert_eq!(
            used as usize, exact_expected,
            "Mode 0 must have 0% page-padding waste"
        );
        if !cfg!(miri) || step + 1 == n_inline {
            assert_matches_model(&buf[..used as usize], &model, DEFAULT_PAGE_SIZE, true);
        }
    }

    // Update existing keys: same size, grow, and shrink.
    for id in 0u32..n_upd {
        let k = format!("k_{id:03}").into_bytes();
        let v = if id % 3 == 0 {
            b"x".to_vec()
        } else if id % 3 == 1 {
            format!("much_longer_updated_value_{id:08}").into_bytes()
        } else {
            format!("same_{id:03}").into_bytes()
        };
        used = upsert(&mut buf, used, &k, &v, DEFAULT_PAGE_SIZE).unwrap();
        model.insert(k, v);
        assert_eq!(buf[0], 0);
        if !cfg!(miri) || id + 1 == n_upd {
            assert_matches_model(&buf[..used as usize], &model, DEFAULT_PAGE_SIZE, true);
        }
    }

    // Theorem A: inline insert failing due to exact capacity leaves bytes untouched.
    let mut tight = buf[..used as usize + 4].to_vec();
    let tight_snap = tight.clone();
    assert_eq!(
        upsert(
            &mut tight,
            used,
            b"new_key_xyz",
            b"new_val_xyz",
            DEFAULT_PAGE_SIZE
        ),
        Err(Error::new(ErrorKind::Capacity, 0))
    );
    assert_eq!(tight, tight_snap);

    // Remove missing key -> no change.
    let before_missing = buf[..used as usize].to_vec();
    let (u2, removed) = remove(&mut buf, used, b"absent", DEFAULT_PAGE_SIZE).unwrap();
    assert!(!removed);
    assert_eq!(u2, used);
    assert_eq!(&buf[..used as usize], before_missing.as_slice());

    // Remove every key in scrambled order back down to 4 bytes!
    for step in 0u32..n_inline {
        let id = if cfg!(miri) {
            (step * 3 + 1) % n_inline
        } else {
            (step * 23 + 5) % n_inline
        };
        let k = format!("k_{id:03}").into_bytes();
        let (new_u, removed) = remove(&mut buf, used, &k, DEFAULT_PAGE_SIZE).unwrap();
        assert!(removed);
        used = new_u;
        model.remove(&k);
        if !cfg!(miri) || step + 1 == n_inline {
            assert_matches_model(&buf[..used as usize], &model, DEFAULT_PAGE_SIZE, true);
        }
    }
    assert_eq!(used, INLINE_HEADER_LEN);
    assert_eq!(count(&buf[..used as usize]).unwrap(), 0);
}

#[test]
fn fixed_address_u64_320_entries_promotes_and_splits_at_p2048() {
    let (psize, n_items, n_upd): (u16, u32, u32) = if cfg!(miri) {
        (256, 24, 8)
    } else {
        (DEFAULT_PAGE_SIZE, 320, 100)
    };
    let mut buf = vec![0u8; PAGED_HEADER_LEN as usize + 64 * psize as usize];
    let mut used = init_empty(&mut buf).unwrap();
    let mut model = BTreeMap::new();

    for i in 0u32..n_items {
        let k = make_addr(i).to_vec();
        let v = (i as u64 * 1_000_003).to_le_bytes().to_vec();
        used = upsert(&mut buf, used, &k, &v, psize).unwrap();
        model.insert(k, v);
        if !cfg!(miri) && i % 32 == 31 {
            assert_matches_model(&buf[..used as usize], &model, psize, false);
        }
    }

    assert!(
        buf[0] >= 1,
        "expected Mode 1 paged B+Tree after {n_items} Address->u64 entries"
    );
    assert_matches_model(&buf[..used as usize], &model, psize, false);

    // Update entries in place and remove a quarter of entries.
    for i in 0u32..n_upd {
        let k = make_addr(i).to_vec();
        let v = (i as u64 + 42).to_le_bytes().to_vec();
        used = upsert(&mut buf, used, &k, &v, psize).unwrap();
        model.insert(k, v);
    }
    for i in (0u32..n_items).step_by(4) {
        let k = make_addr(i).to_vec();
        let (new_u, rem) = remove(&mut buf, used, &k, psize).unwrap();
        assert!(rem);
        used = new_u;
        model.remove(&k);
    }
    assert_matches_model(&buf[..used as usize], &model, psize, false);
}

#[test]
fn variable_address_to_str_and_str_to_str_utf8_320_entries() {
    let (psize, n_items, grow_rep): (u16, u32, usize) = if cfg!(miri) {
        (256, 24, 3)
    } else {
        (DEFAULT_PAGE_SIZE, 320, 12)
    };
    // 1. Address -> Str (variable values growing & shrinking across splits)
    let mut buf = vec![0u8; PAGED_HEADER_LEN as usize + 128 * psize as usize];
    let mut used = init_empty(&mut buf).unwrap();
    let mut model = BTreeMap::new();

    for i in 0u32..n_items {
        let k = make_addr(i).to_vec();
        let repeat = (i as usize % 5) + 1;
        let v = format!("note_{i:04}_").repeat(repeat).into_bytes();
        used = upsert(&mut buf, used, &k, &v, psize).unwrap();
        model.insert(k, v);
    }
    assert_matches_model(&buf[..used as usize], &model, psize, false);

    // Grow some values sharply to trigger compaction AND update-induced leaf splits!
    for i in (0u32..n_items).step_by(5) {
        let k = make_addr(i).to_vec();
        let v = format!("expanded_payload_{i:04}_")
            .repeat(grow_rep)
            .into_bytes();
        used = upsert(&mut buf, used, &k, &v, psize).unwrap();
        model.insert(k, v);
    }
    assert_matches_model(&buf[..used as usize], &model, psize, false);

    // 2. Str -> Str with multibyte UTF-8 keys + empty key/value (`check_utf8_keys = true`)
    let mut sbuf = vec![0u8; PAGED_HEADER_LEN as usize + 128 * psize as usize];
    let mut sused = init_empty(&mut sbuf).unwrap();
    let mut smodel = BTreeMap::new();

    sused = upsert(&mut sbuf, sused, b"", b"", psize).unwrap();
    smodel.insert(b"".to_vec(), b"".to_vec());

    for step in 0u32..n_items {
        let id = if cfg!(miri) {
            step
        } else {
            (step * 73 + 19) % n_items
        };
        let k = match id % 4 {
            0 => format!("λ_key_{id:04}").into_bytes(),
            1 => format!("café_{id:04}").into_bytes(),
            2 => format!("🚀_{id:04}_rocket").into_bytes(),
            _ => format!("ascii_key_{id:04}").into_bytes(),
        };
        let v = format!("v_{id:04}_")
            .repeat((id as usize % 4) + 1)
            .into_bytes();
        sused = upsert(&mut sbuf, sused, &k, &v, psize).unwrap();
        smodel.insert(k, v);
    }
    assert!(sbuf[0] >= 1);
    assert_matches_model(&sbuf[..sused as usize], &smodel, psize, true);
}

#[test]
fn paged_set_zero_byte_values_350_entries() {
    let (psize, n_items, n_re): (u16, u32, u32) = if cfg!(miri) {
        (256, 24, 6)
    } else {
        (DEFAULT_PAGE_SIZE, 350, 50)
    };
    let mut buf = vec![0u8; PAGED_HEADER_LEN as usize + 64 * psize as usize];
    let mut used = init_empty(&mut buf).unwrap();
    let mut model = BTreeMap::new();

    for i in 0u32..n_items {
        let k = make_addr(i).to_vec();
        used = upsert(&mut buf, used, &k, b"", psize).unwrap();
        model.insert(k, Vec::new());
    }
    assert!(buf[0] >= 1);
    assert_matches_model(&buf[..used as usize], &model, psize, false);

    // Idempotent re-insert of existing set members must keep count unchanged.
    for i in 0u32..n_re {
        let k = make_addr(i).to_vec();
        used = upsert(&mut buf, used, &k, b"", psize).unwrap();
    }
    assert_matches_model(&buf[..used as usize], &model, psize, false);

    // Remove half and verify.
    for i in (0u32..n_items).step_by(2) {
        let k = make_addr(i).to_vec();
        let (new_u, rem) = remove(&mut buf, used, &k, psize).unwrap();
        assert!(rem);
        used = new_u;
        model.remove(&k);
    }
    assert_matches_model(&buf[..used as usize], &model, psize, false);
}

#[test]
fn deep_tree_height_1_to_3_and_height_4_with_depth_exceeded_theorem_a() {
    // Use `page_size = 128` to rapidly drive height 0 -> 1 -> 2 -> 3 -> 4 and verify
    // every single internal split & root split level!
    if !cfg!(miri) {
        let psize: u16 = 128;
        let mut buf = vec![0u8; PAGED_HEADER_LEN as usize + 1200 * psize as usize];
        let mut used = init_empty(&mut buf).unwrap();
        let mut model = BTreeMap::new();

        let mut seen_heights = [false; 5];
        seen_heights[0] = true;

        for i in 0u32..600 {
            let id = (i * 197 + 11) % 600;
            let k = format!("k{id:04}").into_bytes(); // 5 B
            let v = format!("v{id:04}_payload_1234").into_bytes(); // 18 B -> ~29 B/entry => ~3 entries/leaf
            used = upsert(&mut buf, used, &k, &v, psize).unwrap();
            model.insert(k, v);
            let h = buf[0] as usize;
            assert!(h <= MAX_TREE_HEIGHT as usize);
            seen_heights[h] = true;
            if i % 60 == 59 {
                assert_matches_model(&buf[..used as usize], &model, psize, true);
            }
        }

        assert!(seen_heights[0], "must observe height 0");
        assert!(seen_heights[1], "must observe height 1");
        assert!(seen_heights[2], "must observe height 2");
        assert!(seen_heights[3], "must observe height 3");
        assert_matches_model(&buf[..used as usize], &model, psize, true);
    }

    // Also drive P=64 all the way to height 4 and hit DepthExceeded with Theorem A!
    let tiny_p: u16 = 64;
    let mut tbuf = vec![0u8; PAGED_HEADER_LEN as usize + 600 * tiny_p as usize];
    let mut tused = init_empty(&mut tbuf).unwrap();
    let mut tmodel = BTreeMap::new();
    let mut hit_h4 = false;
    let mut hit_depth_exceeded = false;

    for i in 0u32..400 {
        let k = format!("k{i:04}").into_bytes(); // 5 B
        let v = format!("val_{i:04}_abcdefghij").into_bytes(); // 19 B -> 30 B/entry => 1-2/leaf, ~4 seps/internal
        let snap = tbuf[..tused as usize + 6 * tiny_p as usize].to_vec();
        match upsert(&mut tbuf, tused, &k, &v, tiny_p) {
            Ok(nu) => {
                tused = nu;
                tmodel.insert(k, v);
                if tbuf[0] == MAX_TREE_HEIGHT {
                    hit_h4 = true;
                }
            }
            Err(e) if e == Error::new(ErrorKind::DepthExceeded, 0) => {
                assert_eq!(
                    &tbuf[..snap.len()],
                    snap.as_slice(),
                    "Theorem A: DepthExceeded must leave buffer completely untouched"
                );
                hit_depth_exceeded = true;
                break;
            }
            Err(e) => panic!("unexpected error at i={i}: {e:?}"),
        }
    }
    assert!(hit_h4, "expected tree to reach MAX_TREE_HEIGHT (4)");
    assert!(
        hit_depth_exceeded,
        "expected DepthExceeded when splitting root at height 4"
    );
    assert_matches_model(&tbuf[..tused as usize], &tmodel, tiny_p, true);
}

#[test]
fn multipass_leaf_compaction_over_64_entries_and_swiss_cheese() {
    // Build a Mode 1 tree with a single leaf? Or construct a standalone slotted leaf
    // page with > 64 entries (120 entries) + Swiss-cheese fragmentation and verify
    // `compact_leaf_in_place` + `verify_leaf_page`!
    let psize = DEFAULT_PAGE_SIZE as usize;
    let mut page = vec![0u8; psize];
    page[0] = PAGE_KIND_LEAF;
    page[1] = 0;
    write_u16(&mut page, 2, 0);
    write_u16(&mut page, 4, LEAF_HEADER_LEN);
    write_u16(&mut page, 6, DEFAULT_PAGE_SIZE);
    write_u32(&mut page, 8, NO_PAGE);

    // Pack > 64 sorted entries with deliberate dead gaps between them (Swiss cheese),
    // including an empty (b"", b"") entry at slot 0!
    let extra_n: u32 = if cfg!(miri) { 67 } else { 119 };
    let total_n = (extra_n + 1) as u16;
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    entries.push((b"".to_vec(), b"".to_vec()));
    for i in 0u32..extra_n {
        let k = format!("k{i:02x}").into_bytes(); // 3 B
        let v = format!("v{i:03x}").into_bytes(); // 4 B
        entries.push((k, v));
    }
    // Total live payload = extra_n * 7; slots = total_n * 6; header = 12 B.
    let mut cursor = psize;
    for (idx, (k, v)) in entries.iter().enumerate() {
        let total = k.len() + v.len();
        let gap = if idx > 0 && idx % 2 == 0 { 3 } else { 0 };
        cursor -= gap;
        if total > 0 {
            cursor -= total;
            page[cursor..cursor + k.len()].copy_from_slice(k);
            page[cursor + k.len()..cursor + total].copy_from_slice(v);
        }
        let sbase = LEAF_HEADER_LEN as usize + idx * LEAF_SLOT_LEN as usize;
        write_u16(&mut page, sbase, cursor as u16);
        write_u16(&mut page, sbase + 2, k.len() as u16);
        write_u16(&mut page, sbase + 4, v.len() as u16);
    }
    write_u16(&mut page, 2, entries.len() as u16);
    write_u16(
        &mut page,
        4,
        LEAF_HEADER_LEN + (entries.len() as u16) * LEAF_SLOT_LEN,
    );
    write_u16(&mut page, 6, cursor as u16);

    let old_free_hi = read_u16(&page, 6);
    assert_eq!(
        verify_leaf_page(&page, DEFAULT_PAGE_SIZE, true).unwrap(),
        total_n
    );

    compact_leaf_in_place(&mut page, DEFAULT_PAGE_SIZE).unwrap();
    let new_free_hi = read_u16(&page, 6);
    assert!(
        new_free_hi > old_free_hi,
        "compaction must reclaim Swiss-cheese holes"
    );
    let exact_payload: usize = entries.iter().map(|(k, v)| k.len() + v.len()).sum();
    assert_eq!(new_free_hi as usize, psize - exact_payload);
    assert_eq!(
        verify_leaf_page(&page, DEFAULT_PAGE_SIZE, true).unwrap(),
        total_n
    );

    // Verify every single entry survived multi-pass compaction byte-for-byte.
    for (idx, (k, v)) in entries.iter().enumerate() {
        let sbase = LEAF_HEADER_LEN as usize + idx * LEAF_SLOT_LEN as usize;
        let off = read_u16(&page, sbase) as usize;
        let kl = read_u16(&page, sbase + 2) as usize;
        let vl = read_u16(&page, sbase + 4) as usize;
        assert_eq!(&page[off..off + kl], k.as_slice());
        assert_eq!(&page[off + kl..off + kl + vl], v.as_slice());
    }
}

#[test]
fn adversarial_corruption_and_theorem_a_on_capacity_and_page_capacity() {
    // 1. Build a small valid height-1 Mode 1 tree (3 pages: root 0, leaf 1, leaf 2).
    let psize: u16 = 256;
    let mut buf = vec![0u8; PAGED_HEADER_LEN as usize + 16 * psize as usize];
    let mut used = init_empty(&mut buf).unwrap();
    let mut model = BTreeMap::new();
    for i in 0u32..20 {
        let k = format!("key_{i:03}").into_bytes();
        let v = format!("value_{i:04}_abc").into_bytes();
        used = upsert(&mut buf, used, &k, &v, psize).unwrap();
        model.insert(k, v);
    }
    assert_eq!(buf[0], 1, "expected height-1 tree");
    assert_matches_model(&buf[..used as usize], &model, psize, true);

    let root_id = read_u32(&buf, 12);
    let root_base = PAGED_HEADER_LEN as usize + (root_id as usize) * (psize as usize);
    let leftmost_id = read_u32(&buf, root_base + 4);
    let leaf1_base = PAGED_HEADER_LEN as usize + (leftmost_id as usize) * (psize as usize);

    // Adversarial 1: Self-cycle (root leftmost_child points to root itself -> level mismatch!).
    let mut bad_cycle = buf[..used as usize].to_vec();
    write_u32(&mut bad_cycle, root_base + 4, root_id);
    assert!(path_checked_get(&bad_cycle, b"key_000", psize, true).is_err());
    assert!(validate_full_tree(&bad_cycle, psize, true).is_err());

    // Adversarial 2: Level violation (change leaf level from 0 to 1).
    let mut bad_level = buf[..used as usize].to_vec();
    bad_level[leaf1_base + 1] = 1;
    assert!(path_checked_get(&bad_level, b"key_000", psize, true).is_err());
    assert!(validate_full_tree(&bad_level, psize, true).is_err());

    // Adversarial 3: Separator bound violation (overwrite leftmost leaf's last key with "zzz_999").
    let mut bad_sep = buf[..used as usize].to_vec();
    let leaf1_n = read_u16(&bad_sep, leaf1_base + 2) as usize;
    assert!(leaf1_n >= 1);
    let last_slot = leaf1_base + LEAF_HEADER_LEN as usize + (leaf1_n - 1) * LEAF_SLOT_LEN as usize;
    let last_off = read_u16(&bad_sep, last_slot) as usize;
    let last_klen = read_u16(&bad_sep, last_slot + 2) as usize;
    assert_eq!(last_klen, 7);
    bad_sep[leaf1_base + last_off..leaf1_base + last_off + 7].copy_from_slice(b"zzz_999");
    assert_eq!(
        path_checked_get(&bad_sep, b"key_000", psize, true).unwrap_err(),
        Error::new(ErrorKind::UnsortedKeys, (leaf1_base + last_off) as u32)
    );
    assert!(validate_full_tree(&bad_sep, psize, true).is_err());

    // Adversarial 4: Duplicate offset & 1-byte partial overlap inside a leaf page!
    let mut bad_dup = buf[leaf1_base..leaf1_base + psize as usize].to_vec();
    assert!(read_u16(&bad_dup, 2) >= 2);
    let off0 = read_u16(&bad_dup, LEAF_HEADER_LEN as usize);
    let klen0 = read_u16(&bad_dup, LEAF_HEADER_LEN as usize + 2);
    let vlen0 = read_u16(&bad_dup, LEAF_HEADER_LEN as usize + 4);
    write_u16(
        &mut bad_dup,
        LEAF_HEADER_LEN as usize + LEAF_SLOT_LEN as usize,
        off0,
    );
    write_u16(
        &mut bad_dup,
        LEAF_HEADER_LEN as usize + LEAF_SLOT_LEN as usize + 2,
        klen0,
    );
    write_u16(
        &mut bad_dup,
        LEAF_HEADER_LEN as usize + LEAF_SLOT_LEN as usize + 4,
        vlen0,
    );
    let bad_dup_snap = bad_dup.clone();
    assert!(verify_leaf_page(&bad_dup, psize, false).is_err());
    assert!(compact_leaf_in_place(&mut bad_dup, psize).is_err());
    assert_eq!(
        bad_dup, bad_dup_snap,
        "Theorem A: compact_leaf_in_place must not write on overlap"
    );

    let mut bad_partial = buf[leaf1_base..leaf1_base + psize as usize].to_vec();
    let total0 = klen0 + vlen0;
    let overlap_off = off0 - total0 + 1; // overlaps by 1 byte!
    write_u16(
        &mut bad_partial,
        LEAF_HEADER_LEN as usize + LEAF_SLOT_LEN as usize,
        overlap_off,
    );
    if overlap_off < read_u16(&bad_partial, 6) {
        write_u16(&mut bad_partial, 6, overlap_off);
    }
    let bad_partial_snap = bad_partial.clone();
    assert!(verify_leaf_page(&bad_partial, psize, false).is_err());
    assert!(compact_leaf_in_place(&mut bad_partial, psize).is_err());
    assert_eq!(bad_partial, bad_partial_snap);

    // Adversarial 5: Invalid UTF-8 key rejected when check_utf8_keys=true, accepted when false.
    let mut utf8_buf = vec![0u8; 4096];
    let mut u8_used = init_empty(&mut utf8_buf).unwrap();
    u8_used = upsert(
        &mut utf8_buf,
        u8_used,
        &[0xff, 0xfe],
        b"val",
        DEFAULT_PAGE_SIZE,
    )
    .unwrap();
    assert!(path_checked_get(
        &utf8_buf[..u8_used as usize],
        &[0xff, 0xfe],
        DEFAULT_PAGE_SIZE,
        false
    )
    .unwrap()
    .is_some());
    assert!(path_checked_get(
        &utf8_buf[..u8_used as usize],
        &[0xff, 0xfe],
        DEFAULT_PAGE_SIZE,
        true
    )
    .is_err());
    assert!(validate_full_tree(&utf8_buf[..u8_used as usize], DEFAULT_PAGE_SIZE, true).is_err());

    // Adversarial 6: PageCapacity rejection + Theorem A (both Mode 0 and Mode 1).
    let max_entry = (DEFAULT_PAGE_SIZE - LEAF_HEADER_LEN - LEAF_SLOT_LEN) as usize;
    let oversized_val = vec![b'x'; max_entry + 1];
    let snap_m0 = utf8_buf.clone();
    assert_eq!(
        upsert(
            &mut utf8_buf,
            u8_used,
            b"",
            &oversized_val,
            DEFAULT_PAGE_SIZE
        ),
        Err(Error::new(ErrorKind::PageCapacity, Error::NO_OFFSET))
    );
    assert_eq!(utf8_buf, snap_m0);

    let snap_m1 = buf.clone();
    assert_eq!(
        upsert(
            &mut buf,
            used,
            b"k",
            &vec![b'y'; (psize - LEAF_HEADER_LEN) as usize],
            psize
        ),
        Err(Error::new(ErrorKind::PageCapacity, Error::NO_OFFSET))
    );
    assert_eq!(buf, snap_m1);

    // Adversarial 7: Theorem A during inline -> paged promotion when buffer too small!
    let mut promo_buf = vec![0u8; (psize as usize) + 100]; // fits inline, NOT 16 + 3*psize!
    let mut pused = init_empty(&mut promo_buf).unwrap();
    let mut hit_promo_cap = false;
    for i in 0u32..30 {
        let k = format!("pk_{i:02}").into_bytes();
        let v = format!("pv_{i:02}_1234567890").into_bytes();
        let snap = promo_buf.clone();
        match upsert(&mut promo_buf, pused, &k, &v, psize) {
            Ok(nu) => pused = nu,
            Err(e) => {
                assert_eq!(e, Error::new(ErrorKind::Capacity, 0));
                assert_eq!(
                    promo_buf, snap,
                    "Theorem A violated during promotion Capacity error"
                );
                hit_promo_cap = true;
                break;
            }
        }
    }
    assert!(hit_promo_cap, "expected Capacity error on promotion");

    // Adversarial 8: Theorem A during Mode 1 leaf split when buffer has exact `used` bytes (0 spare)!
    let mut split_buf = buf[..used as usize].to_vec();
    let mut hit_split_cap = false;
    for i in 100u32..200 {
        let k = format!("key_{i:03}").into_bytes();
        let v = format!("value_{i:04}_abc").into_bytes();
        let snap = split_buf.clone();
        match upsert(&mut split_buf, used, &k, &v, psize) {
            Ok(nu) => {
                assert_eq!(nu, used);
            }
            Err(e) => {
                assert_eq!(e, Error::new(ErrorKind::Capacity, 0));
                assert_eq!(
                    split_buf, snap,
                    "Theorem A violated during Mode 1 split Capacity error"
                );
                hit_split_cap = true;
                break;
            }
        }
    }
    assert!(
        hit_split_cap,
        "expected Capacity error on Mode 1 leaf split"
    );

    // Adversarial 9: Unused orphan page rejected by validate_full_tree!
    let mut orphan = buf[..used as usize].to_vec();
    let old_pc = read_u32(&orphan, 8);
    orphan.extend_from_slice(&vec![0u8; psize as usize]);
    write_u32(&mut orphan, 8, old_pc + 1);
    assert!(validate_full_tree(&orphan, psize, true).is_err());

    // Adversarial 10: Internal page header size constant sanity.
    assert_eq!(INTERNAL_HEADER_LEN, 8);
    assert_eq!(PAGE_KIND_INTERNAL, 1);
}

#[test]
fn randomized_differential_state_machine() {
    let psize: u16 = 256;
    let mut buf = vec![0u8; PAGED_HEADER_LEN as usize + 256 * psize as usize];
    let mut used = init_empty(&mut buf).unwrap();
    let mut model: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();

    // Deterministic xorshift64 PRNG.
    let mut rng: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
    let mut next_u64 = || -> u64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    let steps: usize = if cfg!(miri) { 60 } else { 600 };
    for step in 0..steps {
        let op = next_u64() % 10;
        let kid = (next_u64() % 180) as u32;
        let k = format!("k_{kid:03}").into_bytes();

        if op < 6 {
            // Upsert with variable length 0..48 B
            let vlen = (next_u64() % 49) as usize;
            let ch = b'a' + ((next_u64() % 26) as u8);
            let v = vec![ch; vlen];
            used = upsert(&mut buf, used, &k, &v, psize).unwrap();
            model.insert(k, v);
        } else if op < 9 {
            // Remove
            let (new_u, rem) = remove(&mut buf, used, &k, psize).unwrap();
            used = new_u;
            let expected_rem = model.remove(&k).is_some();
            assert_eq!(rem, expected_rem);
        } else {
            // Lookup
            let got = path_checked_get(&buf[..used as usize], &k, psize, true)
                .unwrap()
                .map(|sp| buf[sp.start as usize..sp.end as usize].to_vec());
            assert_eq!(got, model.get(&k).cloned());
        }

        if !cfg!(miri) && step % 50 == 49 {
            assert_matches_model(&buf[..used as usize], &model, psize, true);
        }
    }
    assert_matches_model(&buf[..used as usize], &model, psize, true);
}

#[test]
fn red_team_p0_max_page_size_and_expected_page_size_enforcement() {
    assert_eq!(MIN_PAGE_SIZE, 64);
    assert_eq!(MAX_PAGE_SIZE, 4096);

    // 1. Reject out-of-range page sizes (< MIN_PAGE_SIZE or > MAX_PAGE_SIZE) across all APIs.
    let mut buf = vec![0u8; 64];
    let used = init_empty(&mut buf).unwrap();
    for bad_ps in [
        0u16,
        32,
        MIN_PAGE_SIZE - 1,
        MAX_PAGE_SIZE + 1,
        8192,
        u16::MAX,
    ] {
        let snap = buf.clone();
        assert!(upsert(&mut buf, used, b"a", b"b", bad_ps).is_err());
        assert_eq!(buf, snap, "Theorem A on bad page_size in upsert");
        assert!(remove(&mut buf, used, b"a", bad_ps).is_err());
        assert_eq!(buf, snap, "Theorem A on bad page_size in remove");
        assert!(path_checked_get(&buf[..used as usize], b"a", bad_ps, true).is_err());
        assert!(validate_full_tree(&buf[..used as usize], bad_ps, true).is_err());

        let mut pg = vec![0u8; bad_ps.max(16) as usize];
        assert!(verify_leaf_page(&pg, bad_ps, false).is_err());
        assert!(compact_leaf_in_place(&mut pg, bad_ps).is_err());
    }

    // 2. Reject mismatched expected_page_size on a valid Mode 1 tree.
    let psize: u16 = 256;
    let mut tbuf = vec![0u8; PAGED_HEADER_LEN as usize + 16 * psize as usize];
    let mut tused = init_empty(&mut tbuf).unwrap();
    for i in 0u32..20 {
        let k = format!("k_{i:03}").into_bytes();
        let v = format!("v_{i:04}_payload").into_bytes();
        tused = upsert(&mut tbuf, tused, &k, &v, psize).unwrap();
    }
    assert_eq!(tbuf[0], 1);
    assert!(path_checked_get(&tbuf[..tused as usize], b"k_000", DEFAULT_PAGE_SIZE, true).is_err());
    assert!(validate_full_tree(&tbuf[..tused as usize], DEFAULT_PAGE_SIZE, true).is_err());
    let snap = tbuf.clone();
    assert!(remove(&mut tbuf, tused, b"k_000", DEFAULT_PAGE_SIZE).is_err());
    assert_eq!(tbuf, snap, "Theorem A on mismatched page_size in remove");

    // 3. Reject Mode 0 inline root exceeding expected_page_size.
    let mut ibuf = vec![0u8; 256];
    let mut iused = init_empty(&mut ibuf).unwrap();
    for i in 0u32..8 {
        let k = format!("k{i:02}").into_bytes();
        let v = b"1234567890".to_vec();
        iused = upsert(&mut ibuf, iused, &k, &v, 256).unwrap();
    }
    assert_eq!(ibuf[0], 0);
    assert!(iused > 64);
    assert!(path_checked_get(&ibuf[..iused as usize], b"k00", 64, true).is_err());
    assert!(validate_full_tree(&ibuf[..iused as usize], 64, true).is_err());
    let isnap = ibuf.clone();
    assert!(remove(&mut ibuf, iused, b"k00", 64).is_err());
    assert_eq!(ibuf, isnap);
}

#[test]
fn red_team_p0_monotonic_fast_paths_and_heap_fallback_over_64_entries() {
    // Exercise all three non-overlap verification & compaction paths on > 64 entries (120 entries):
    //   0 = strictly descending offsets (monotonic fast-path 1)
    //   1 = strictly ascending offsets (monotonic fast-path 2)
    //   2 = arbitrary shuffled offsets (64-element binary min-heap fallback)
    let psize = DEFAULT_PAGE_SIZE as usize;
    let extra_n: u32 = if cfg!(miri) { 67 } else { 119 };
    let total_n = (extra_n + 1) as u16;
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    entries.push((b"".to_vec(), b"".to_vec()));
    for i in 0u32..extra_n {
        entries.push((
            format!("k{i:02x}").into_bytes(),
            format!("v{i:03x}").into_bytes(),
        ));
    }
    let exact_payload: usize = entries.iter().map(|(k, v)| k.len() + v.len()).sum();

    for mode in 0..3 {
        let mut page = vec![0u8; psize];
        page[0] = PAGE_KIND_LEAF;
        page[1] = 0;
        let n = entries.len();
        let free_lo = LEAF_HEADER_LEN as usize + n * LEAF_SLOT_LEN as usize;
        write_u16(&mut page, 2, n as u16);
        write_u16(&mut page, 4, free_lo as u16);
        write_u32(&mut page, 8, NO_PAGE);

        // Placement order of the 120 slots in the payload region (slot directory stays sorted!).
        let mut order: Vec<usize> = (0..n).collect();
        match mode {
            0 => {} // descending payload placement (slot 0 near page_size, slot 119 near free_hi)
            1 => order.reverse(), // ascending payload placement (slot 0 at lowest offset)
            _ => {
                // Deterministic pseudo-random permutation of payload placement.
                let mut x = 0x1234_5678u32;
                for i in (1..n).rev() {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    let j = (x as usize) % (i + 1);
                    order.swap(i, j);
                }
            }
        }

        let mut cursor = psize;
        for (step, &slot_idx) in order.iter().enumerate() {
            let (ref k, ref v) = entries[slot_idx];
            let total = k.len() + v.len();
            let gap = if step % 3 == 1 { 2 } else { 0 };
            cursor -= gap;
            if total > 0 {
                cursor -= total;
                page[cursor..cursor + k.len()].copy_from_slice(k);
                page[cursor + k.len()..cursor + total].copy_from_slice(v);
            }
            let sb = LEAF_HEADER_LEN as usize + slot_idx * LEAF_SLOT_LEN as usize;
            write_u16(&mut page, sb, cursor as u16);
            write_u16(&mut page, sb + 2, k.len() as u16);
            write_u16(&mut page, sb + 4, v.len() as u16);
        }
        write_u16(&mut page, 6, cursor as u16);

        assert_eq!(
            verify_leaf_page(&page, DEFAULT_PAGE_SIZE, true).unwrap(),
            total_n
        );

        // In shuffled mode (mode == 2), also test that a 1-byte overlap between two
        // non-adjacent slots is caught by the binary min-heap fallback!
        if mode == 2 {
            let mut bad = page.clone();
            // Point slot 65's offset 1 byte inside slot 11's payload.
            let off11 = read_u16(&bad, LEAF_HEADER_LEN as usize + 11 * LEAF_SLOT_LEN as usize);
            let kl11 = read_u16(
                &bad,
                LEAF_HEADER_LEN as usize + 11 * LEAF_SLOT_LEN as usize + 2,
            );
            let vl11 = read_u16(
                &bad,
                LEAF_HEADER_LEN as usize + 11 * LEAF_SLOT_LEN as usize + 4,
            );
            assert!(kl11 + vl11 >= 2);
            write_u16(
                &mut bad,
                LEAF_HEADER_LEN as usize + 65 * LEAF_SLOT_LEN as usize,
                off11 + 1,
            );
            assert!(verify_leaf_page(&bad, DEFAULT_PAGE_SIZE, false).is_err());
            let bad_snap = bad.clone();
            assert!(compact_leaf_in_place(&mut bad, DEFAULT_PAGE_SIZE).is_err());
            assert_eq!(bad, bad_snap);
        }

        // Exact compaction reclamation (P1-2): free_hi == page_size - exact_payload.
        compact_leaf_in_place(&mut page, DEFAULT_PAGE_SIZE).unwrap();
        assert_eq!(read_u16(&page, 6) as usize, psize - exact_payload);
        assert_eq!(
            verify_leaf_page(&page, DEFAULT_PAGE_SIZE, true).unwrap(),
            total_n
        );
        for (slot_idx, (k, v)) in entries.iter().enumerate() {
            let sb = LEAF_HEADER_LEN as usize + slot_idx * LEAF_SLOT_LEN as usize;
            let off = read_u16(&page, sb) as usize;
            let kl = read_u16(&page, sb + 2) as usize;
            let vl = read_u16(&page, sb + 4) as usize;
            assert_eq!(&page[off..off + kl], k.as_slice());
            assert_eq!(&page[off + kl..off + kl + vl], v.as_slice());
        }
    }
}

#[test]
fn red_team_p1_count_header_and_length_validation() {
    // Mode 0: len > u16::MAX rejected.
    let mut huge_m0 = vec![0u8; (u16::MAX as usize) + 1];
    huge_m0[0] = 0;
    assert!(count(&huge_m0).is_err());

    // Mode 0: 4 + cnt * 6 > bytes.len() rejected.
    let mut bad_m0_dir = vec![0u8; 10]; // only room for 1 slot (4+6), claim cnt=2 (4+12=16)
    bad_m0_dir[0] = 0;
    write_u16(&mut bad_m0_dir, 2, 2);
    assert!(count(&bad_m0_dir).is_err());

    // Mode 1: page_count == 0 rejected.
    let mut bad_pc0 = vec![0u8; PAGED_HEADER_LEN as usize];
    bad_pc0[0] = 1;
    write_u16(&mut bad_pc0, 2, DEFAULT_PAGE_SIZE);
    write_u32(&mut bad_pc0, 4, 0);
    write_u32(&mut bad_pc0, 8, 0);
    write_u32(&mut bad_pc0, 12, 0);
    assert!(count(&bad_pc0).is_err());

    // Mode 1: root_page >= page_count rejected.
    let mut bad_root = vec![0u8; PAGED_HEADER_LEN as usize + DEFAULT_PAGE_SIZE as usize];
    bad_root[0] = 1;
    write_u16(&mut bad_root, 2, DEFAULT_PAGE_SIZE);
    write_u32(&mut bad_root, 4, 1);
    write_u32(&mut bad_root, 8, 1);
    write_u32(&mut bad_root, 12, 1); // root_page == page_count -> invalid!
    assert!(count(&bad_root).is_err());

    // Mode 1: 16 + page_count * page_size != bytes.len() rejected.
    let mut bad_len = vec![0u8; PAGED_HEADER_LEN as usize + DEFAULT_PAGE_SIZE as usize + 1];
    bad_len[0] = 1;
    write_u16(&mut bad_len, 2, DEFAULT_PAGE_SIZE);
    write_u32(&mut bad_len, 4, 1);
    write_u32(&mut bad_len, 8, 1);
    write_u32(&mut bad_len, 12, 0);
    assert!(count(&bad_len).is_err());

    // Mode 1: page_size > MAX_PAGE_SIZE rejected.
    let big_ps: u16 = MAX_PAGE_SIZE + 1;
    let mut bad_ps = vec![0u8; PAGED_HEADER_LEN as usize + big_ps as usize];
    bad_ps[0] = 1;
    write_u16(&mut bad_ps, 2, big_ps);
    write_u32(&mut bad_ps, 4, 1);
    write_u32(&mut bad_ps, 8, 1);
    write_u32(&mut bad_ps, 12, 0);
    assert!(count(&bad_ps).is_err());
}

#[test]
fn red_team_p1_strict_lo_lt_sep_key_for_internal_pages() {
    // Build a valid height-2 tree with page_size = 128 so there is a root internal page (level 2)
    // pointing to child internal pages (level 1).
    let psize: u16 = 128;
    let mut buf = vec![0u8; PAGED_HEADER_LEN as usize + 300 * psize as usize];
    let mut used = init_empty(&mut buf).unwrap();
    for i in 0u32..120 {
        let k = format!("k{i:04}").into_bytes(); // fixed 5-byte keys!
        let v = format!("v{i:04}_payload_1234").into_bytes();
        used = upsert(&mut buf, used, &k, &v, psize).unwrap();
        if buf[0] == 2 {
            // Keep inserting a few more so the right level-1 child has >= 1 separator key.
            if i > 50 {
                break;
            }
        }
    }
    assert_eq!(buf[0], 2, "expected height-2 tree");
    assert!(validate_full_tree(&buf[..used as usize], psize, true).is_ok());

    // Read root (level 2) slot 0: its separator key is `lo` for its right child `child_id` (level 1).
    let root_id = read_u32(&buf, 12) as usize;
    let root_base = PAGED_HEADER_LEN as usize + root_id * (psize as usize);
    assert_eq!(buf[root_base], PAGE_KIND_INTERNAL);
    assert_eq!(buf[root_base + 1], 2);
    let root_nk = read_u16(&buf, root_base + 2) as usize;
    assert!(root_nk >= 1);

    let rslot0 = root_base + INTERNAL_HEADER_LEN as usize;
    let lo_off = read_u16(&buf, rslot0) as usize;
    let lo_len = read_u16(&buf, rslot0 + 2) as usize;
    let child_id = read_u32(&buf, rslot0 + 4) as usize;
    let lo_key = buf[root_base + lo_off..root_base + lo_off + lo_len].to_vec();

    // Locate child internal page (level 1) and overwrite its first separator key with `lo_key`
    // (making `sep_key == lo`, which violates strict `lo < sep_key < hi`!).
    let child_base = PAGED_HEADER_LEN as usize + child_id * (psize as usize);
    assert_eq!(buf[child_base], PAGE_KIND_INTERNAL);
    assert_eq!(buf[child_base + 1], 1);
    let child_nk = read_u16(&buf, child_base + 2) as usize;
    assert!(child_nk >= 1);
    let cslot0 = child_base + INTERNAL_HEADER_LEN as usize;
    let csep0_off = read_u16(&buf, cslot0) as usize;
    let csep0_len = read_u16(&buf, cslot0 + 2) as usize;
    assert_eq!(csep0_len, lo_key.len(), "fixed 5-byte keys");
    assert!(
        &buf[child_base + csep0_off..child_base + csep0_off + csep0_len] > lo_key.as_slice(),
        "valid tree must satisfy lo < sep_key"
    );

    let mut bad = buf[..used as usize].to_vec();
    bad[child_base + csep0_off..child_base + csep0_off + csep0_len].copy_from_slice(&lo_key);

    // Both path_checked_get (descending into `child_id` via `lo_key`) and validate_full_tree
    // MUST reject `sep_key == lo` with ErrorKind::UnsortedKeys!
    let expected_err = Error::new(ErrorKind::UnsortedKeys, (child_base + csep0_off) as u32);
    assert_eq!(
        path_checked_get(&bad, &lo_key, psize, true).unwrap_err(),
        expected_err
    );
    assert_eq!(
        validate_full_tree(&bad, psize, true).unwrap_err(),
        expected_err
    );
    let _ = INTERNAL_SLOT_LEN;
}
