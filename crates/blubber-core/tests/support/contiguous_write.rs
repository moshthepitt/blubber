//! Direct tests and negative controls for `RewriteStream::write_contiguous`.

use blubber_core::raw::RewritePlan;
use blubber_core::{validate, Error, ErrorKind, KeyDomain, KeyLayout, Layout, Leaf, MAX_DEPTH};

const TEXT_LIST: Layout = Layout::List {
    element: &Layout::Str,
};

const TEXT_MAP_K1: Layout = Layout::Map {
    key: KeyLayout {
        width: 1,
        domain: KeyDomain::Raw,
    },
    value: &Layout::Str,
};

const TEXT_MAP_K4: Layout = Layout::Map {
    key: KeyLayout {
        width: 4,
        domain: KeyDomain::Raw,
    },
    value: &Layout::Str,
};

const FIXED_LIST: Layout = Layout::List {
    element: &Layout::Leaf(Leaf::Raw(4)),
};

fn build_collection(key_width: u32, values: &[&[u8]], spare: usize) -> (Vec<u8>, usize) {
    let count = values.len() as u32;
    let is_map = key_width > 0;
    let payload: usize = values.iter().map(|v| v.len()).sum();
    let stores = if is_map {
        values.len()
    } else {
        values.len().saturating_sub(1)
    };
    let dir_bytes = stores * (key_width as usize + 4);
    let mut bytes = Vec::with_capacity(4 + dir_bytes + payload + spare);
    bytes.extend_from_slice(&count.to_le_bytes());
    let mut running = 0u32;
    for (i, value) in values.iter().enumerate() {
        running += value.len() as u32;
        let k = (0..key_width)
            .map(|b| ((i as u32 * 17 + b * 31 + 1) & 0xff) as u8)
            .collect::<Vec<_>>();
        if is_map {
            bytes.extend_from_slice(&k);
        }
        if i < stores {
            bytes.extend_from_slice(&running.to_le_bytes());
        }
    }
    for value in values {
        bytes.extend_from_slice(value);
    }
    let used = bytes.len();
    bytes.resize(used + spare, 0xa5);
    (bytes, used)
}

#[test]
fn write_contiguous_matches_exact_bytes_across_lists_maps_and_widths() {
    let non_uniform_cases: Vec<Vec<&[u8]>> = vec![
        vec![],
        vec![b""],
        vec![b"hello"],
        vec![b"", b"xy"],
        vec![
            b"a",
            b"",
            b"caf\xc3\xa9",
            b"\xf0\x9f\xa6\x80",
            b"",
            b"tail012345",
            b"z",
            b"",
            b"mid",
            b"end!",
        ],
    ];
    for (layout, key_width) in [
        (&TEXT_LIST, 0u32),
        (&TEXT_MAP_K1, 1u32),
        (&TEXT_MAP_K4, 4u32),
    ] {
        for values in &non_uniform_cases {
            let old_vals: Vec<&[u8]> = values.iter().map(|_| b"old".as_slice()).collect();
            let (mut bytes, old_used) = build_collection(key_width, &old_vals, 256);
            let total: usize = values.iter().map(|v| v.len()).sum();
            let mut payload = Vec::with_capacity(total);
            let mut ends = Vec::with_capacity(values.len().saturating_sub(1));
            let mut acc = 0u32;
            for (i, value) in values.iter().enumerate() {
                payload.extend_from_slice(value);
                acc += value.len() as u32;
                if i + 1 < values.len() {
                    ends.push(acc);
                }
            }
            let plan = RewritePlan::check(
                &bytes[..old_used],
                layout,
                values.len() as u32,
                total as u32,
            )
            .unwrap();
            let new_len = plan.encoded_len() as usize;
            let (mut expected, _) = build_collection(key_width, values, 0);
            if key_width > 0 && !values.is_empty() {
                // Keep exact keys written into the original buffer before rewrite.
                let stride = key_width as usize + 4;
                for i in 0..values.len() {
                    let off = 4 + i * stride;
                    expected[off..off + key_width as usize]
                        .copy_from_slice(&bytes[off..off + key_width as usize]);
                }
            }
            let mut stream = plan.begin(&mut bytes[..new_len]).unwrap();
            stream
                .write_contiguous(&payload, &ends, None, key_width)
                .unwrap();
            stream.finish().unwrap();
            assert_eq!(&bytes[..new_len], &expected[..]);
            validate(&bytes[..new_len], layout, MAX_DEPTH).unwrap();
        }
        for (count, width) in [(0usize, 0u32), (1, 0), (1, 7), (2, 0), (2, 5), (10, 4)] {
            let value = vec![b'x'; width as usize];
            let values: Vec<&[u8]> = vec![value.as_slice(); count];
            let old_vals: Vec<&[u8]> = vec![b"z"; count];
            let (mut bytes, old_used) = build_collection(key_width, &old_vals, 256);
            let total = count * width as usize;
            let payload = vec![b'x'; total];
            let plan =
                RewritePlan::check(&bytes[..old_used], layout, count as u32, total as u32).unwrap();
            let new_len = plan.encoded_len() as usize;
            let (expected, _) = build_collection(key_width, &values, 0);
            let mut stream = plan.begin(&mut bytes[..new_len]).unwrap();
            stream
                .write_contiguous(&payload, &[], Some(width), key_width)
                .unwrap();
            stream.finish().unwrap();
            assert_eq!(&bytes[..new_len], &expected[..]);
            validate(&bytes[..new_len], layout, MAX_DEPTH).unwrap();
        }
    }
}

#[test]
fn write_contiguous_rejects_invalid_inputs_before_writing_any_byte() {
    let mut fixed_bytes = vec![2, 0, 0, 0, b'a', b'b', b'c', b'd', b'e', b'f', b'g', b'h'];
    let fixed_before = fixed_bytes.clone();
    let fixed_plan = RewritePlan::check(&fixed_bytes, &FIXED_LIST, 2, 8).unwrap();
    let mut fixed_stream = fixed_plan.begin(&mut fixed_bytes).unwrap();
    assert_eq!(
        fixed_stream.write_contiguous(b"12345678", &[4], None, 0),
        Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET))
    );
    assert!(fixed_stream.finish().is_err());
    assert_eq!(fixed_bytes, fixed_before);

    let (orig_map, orig_used) = build_collection(1, &[b"aa", b"bbb"], 16);
    let check_rejected =
        |payload: &[u8], ends: &[u32], uniform: Option<u32>, key: u32, expected_kind: ErrorKind| {
            let mut bytes = orig_map.clone();
            let plan = RewritePlan::check(&bytes[..orig_used], &TEXT_MAP_K1, 2, 5).unwrap();
            let new_len = plan.encoded_len() as usize;
            let snapshot = bytes.clone();
            let mut stream = plan.begin(&mut bytes[..new_len]).unwrap();
            assert_eq!(
                stream.write_contiguous(payload, ends, uniform, key),
                Err(Error::new(expected_kind, Error::NO_OFFSET))
            );
            assert!(stream.finish().is_err());
            assert_eq!(bytes, snapshot);
        };
    check_rejected(b"12345", &[2], None, 0, ErrorKind::InvalidSchema);
    check_rejected(b"1234", &[2], None, 1, ErrorKind::InvalidBoundary);
    check_rejected(b"123456", &[2], None, 1, ErrorKind::InvalidBoundary);
    check_rejected(b"12345", &[], None, 1, ErrorKind::InvalidBoundary);
    check_rejected(b"12345", &[2, 5], None, 1, ErrorKind::InvalidBoundary);
    check_rejected(b"12345", &[4, 3], None, 1, ErrorKind::InvalidBoundary);
    check_rejected(b"12345", &[6], None, 1, ErrorKind::InvalidBoundary);
    check_rejected(b"12345", &[2], Some(2), 1, ErrorKind::InvalidBoundary);
    check_rejected(b"12345", &[], Some(2), 1, ErrorKind::InvalidBoundary);
    check_rejected(b"12345", &[], Some(u32::MAX), 1, ErrorKind::InvalidBoundary);

    let (mut three_bytes, three_used) = build_collection(1, &[b"a", b"bb", b"cc"], 16);
    let three_plan = RewritePlan::check(&three_bytes[..three_used], &TEXT_MAP_K1, 3, 5).unwrap();
    let three_len = three_plan.encoded_len() as usize;
    let three_snapshot = three_bytes.clone();
    let mut three_stream = three_plan.begin(&mut three_bytes[..three_len]).unwrap();
    assert_eq!(
        three_stream.write_contiguous(b"12345", &[4, 3], None, 1),
        Err(Error::new(ErrorKind::InvalidBoundary, Error::NO_OFFSET))
    );
    assert!(three_stream.finish().is_err());
    assert_eq!(three_bytes, three_snapshot);

    let (mut empty_bytes, empty_used) = build_collection(1, &[], 0);
    let empty_before = empty_bytes.clone();
    let empty_plan = RewritePlan::check(&empty_bytes[..empty_used], &TEXT_MAP_K1, 0, 0).unwrap();
    let mut empty_stream = empty_plan.begin(&mut empty_bytes).unwrap();
    assert_eq!(
        empty_stream.write_contiguous(b"", &[0], None, 1),
        Err(Error::new(ErrorKind::InvalidBoundary, Error::NO_OFFSET))
    );
    empty_stream.write_contiguous(b"", &[], None, 1).unwrap();
    empty_stream.finish().unwrap();
    assert_eq!(empty_bytes, empty_before);

    let (mut started_bytes, started_used) = build_collection(1, &[b"aa", b"bbb"], 16);
    let plan = RewritePlan::check(&started_bytes[..started_used], &TEXT_MAP_K1, 2, 5).unwrap();
    let new_len = plan.encoded_len() as usize;
    let mut stream = plan.begin(&mut started_bytes[..new_len]).unwrap();
    stream.prepare_slot(2).unwrap();
    assert_eq!(
        stream.write_contiguous(b"12345", &[2], None, 1),
        Err(Error::new(ErrorKind::InvalidBoundary, Error::NO_OFFSET))
    );
    stream.destination().copy_from_slice(b"12");
    stream.advance(2).unwrap();
    assert_eq!(
        stream.write_contiguous(b"12345", &[2], None, 1),
        Err(Error::new(ErrorKind::InvalidBoundary, Error::NO_OFFSET))
    );
    assert!(stream.finish().is_err());
}
