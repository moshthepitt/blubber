#![forbid(unsafe_code)]

//! Lexicographic byte-comparison gateways (`compare_keys`, `compare_lex_bytes`).

use std::cmp::Ordering;

use blubber_core::{compare_keys, compare_lex_bytes};

#[test]
fn exhaustive_byte_pairs_and_equal_prefixes_match_slice_order() {
    for a in 0..=255u8 {
        for b in 0..=255u8 {
            for (left, right) in [
                (vec![a], vec![b]),
                (vec![0, 255, a], vec![0, 255, b]),
                (vec![a, 0], vec![b, 255]),
                (vec![a], vec![b, 0]),
                (vec![a, 255], vec![b]),
            ] {
                assert_eq!(compare_keys(&left, &right), left.cmp(&right));
                assert_eq!(
                    compare_keys(&left, &right),
                    compare_keys(&right, &left).reverse()
                );
                assert_eq!(compare_lex_bytes(&left, &right), left.cmp(&right));
                assert_eq!(
                    compare_lex_bytes(&left, &right),
                    compare_lex_bytes(&right, &left).reverse()
                );
            }
        }
    }
    for a in [&[][..], &[0][..], &[255], &[0, 255]] {
        assert_eq!(compare_keys(a, a), Ordering::Equal);
        assert_eq!(compare_keys(&[], a), [].as_slice().cmp(a));
        assert_eq!(compare_keys(a, &[]), a.cmp(&[]));
        assert_eq!(compare_lex_bytes(a, a), Ordering::Equal);
        assert_eq!(compare_lex_bytes(&[], a), [].as_slice().cmp(a));
        assert_eq!(compare_lex_bytes(a, &[]), a.cmp(&[]));
    }
}

#[test]
fn arbitrary_lengths_totality_transitivity_and_long_prefixes() {
    let mut state = 0x9e37_79b9u32;
    let mut make = |len: usize| {
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect::<Vec<_>>()
    };
    for n in 0..10_000 {
        let a = make(n % 83);
        let b = make(n % 79);
        let c = make(n % 71);
        assert_eq!(compare_keys(&a, &b), a.cmp(&b));
        assert_eq!(compare_keys(&a, &b) == Ordering::Equal, a == b);
        assert_eq!(compare_lex_bytes(&a, &b), a.cmp(&b));
        assert_eq!(compare_lex_bytes(&a, &b) == Ordering::Equal, a == b);
        if compare_keys(&a, &b).is_lt() && compare_keys(&b, &c).is_lt() {
            assert!(compare_keys(&a, &c).is_lt());
            assert!(compare_lex_bytes(&a, &c).is_lt());
        }
    }
    let mut a = vec![0x80; 65_537];
    let mut b = a.clone();
    assert_eq!(compare_keys(&a, &b), Ordering::Equal);
    assert_eq!(compare_lex_bytes(&a, &b), Ordering::Equal);
    b.push(0);
    assert_eq!(compare_keys(&a, &b), Ordering::Less);
    assert_eq!(compare_lex_bytes(&a, &b), Ordering::Less);
    a[65_536] = 0xff;
    assert_eq!(compare_keys(&a, &b), Ordering::Greater);
    assert_eq!(compare_lex_bytes(&a, &b), Ordering::Greater);
}
