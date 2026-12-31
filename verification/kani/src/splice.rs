//! Pruned high-ROI `blubber::collections` Kani harnesses (`6` harnesses; `splice_region`,
//! `disjoint`, and `chunked_list` invariants are Verus-proven in `blubber-core`).

use blubber::prelude::*;
use blubber_core::chunked_list;

#[blubber::account]
struct KaniListAcct {
    items: List<u16>,
}

#[blubber::account]
struct KaniMapAcct {
    entries: Map<u8, u16>,
}

#[kani::proof]
#[kani::unwind(12)]
fn list_get_disjoint_mut_arbitrary_indices() {
    let vals: [u16; 3] = kani::any();
    let mut buf = [0u8; 26]; // 16 hdr + 4 count + 6 items
    let used = KaniListAcct::init(&mut buf, KaniListAcctInit { items: &vals }).unwrap();
    assert_eq!(used, 26);
    let before = buf;

    let i: u32 = kani::any();
    let j: u32 = kani::any();
    kani::assume(i <= 3 && j <= 3);

    KaniListAcct::edit(&mut buf, |mut acc| {
        let mut list = acc.items();
        let res = list.get_disjoint_mut([i, j]);
        if i >= 3 || j >= 3 {
            assert_eq!(
                res.err(),
                Some(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET))
            );
        } else if i == j {
            assert_eq!(
                res.err(),
                Some(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET))
            );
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
        Ok(())
    })
    .unwrap();
    if i >= 3 || j >= 3 || i == j {
        assert_eq!(&buf[16..], &before[16..]);
    }
    kani::cover!(i == j && i < 3, "duplicate list index rejected");
    kani::cover!(i != j && i < 3 && j < 3, "distinct list pair swapped");
    kani::cover!(i == 3 || j == 3, "oob list index rejected");
}

#[kani::proof]
#[kani::unwind(10)]
fn map_get_disjoint_mut_arbitrary_keys() {
    let v1: u16 = kani::any();
    let v2: u16 = kani::any();
    let mut buf = [0u8; 26]; // 16 hdr + 4 count + 2 * 3 entries
    let used = KaniMapAcct::init(
        &mut buf,
        KaniMapAcctInit {
            entries: &[(10, v1), (20, v2)],
        },
    )
    .unwrap();
    assert_eq!(used, 26);

    let k1: u8 = kani::any();
    let k2: u8 = kani::any();
    kani::assume((k1 == 10 || k1 == 20 || k1 == 30) && (k2 == 10 || k2 == 20 || k2 == 30));

    KaniMapAcct::edit(&mut buf, |mut acc| {
        let mut map = acc.entries();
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
        Ok(())
    })
    .unwrap();
    kani::cover!(k1 == k2 && k1 != 30, "duplicate map key rejected");
    kani::cover!(
        k1 != k2 && k1 != 30 && k2 != 30,
        "distinct map keys swapped"
    );
    kani::cover!(k1 == 30 || k2 == 30, "missing map key rejected");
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
            assert_eq!(meas, Ok(19));
            let mut buf = [0x5Au8; 21];
            <Map<Str, Str> as Schema>::encode(&init, &mut buf[1..20]).unwrap();
            assert_eq!(buf[0], 0x5A);
            assert_eq!(buf[20], 0x5A);
            assert_eq!(chunked_list::read_outer_header(&buf[1..20]), Ok((2, 1)));
            assert_eq!(buf[13], 1);
            assert_eq!(buf[14], b'a');
            assert_eq!(buf[15], b'x');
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
