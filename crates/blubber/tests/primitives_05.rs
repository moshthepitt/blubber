//! Tests for v0.5 primitives: `[T; N]: Fixed + Schema`, `get_disjoint_mut<const N>`,
//! `ErrorKind::DuplicateIndex`, and `blubber::prelude::*`.

#![forbid(unsafe_code)]
#![cfg(feature = "derive")]

use blubber::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Fixed)]
struct Point {
    x: i64,
    y: i64,
}

#[blubber::account]
struct Vault {
    authority: Address,
    fees_bps: [u16; 4],
    corners: [Point; 2],
    signers: [Address; 2],
    scores: List<u64>,
    balances: Map<Address, u64>,
}

#[test]
fn generic_fixed_arrays_work_for_primitives_addresses_and_fixed_structs() {
    let auth = Address::new_from_array([1u8; 32]);
    let s0 = Address::new_from_array([2u8; 32]);
    let s1 = Address::new_from_array([3u8; 32]);
    let fees = [10u16, 25, 100, 500];
    let corners = [Point { x: -5, y: 10 }, Point { x: 42, y: -99 }];

    let mut buf = [0u8; 512];
    let used = Vault::init(
        &mut buf,
        VaultInit {
            authority: auth,
            fees_bps: fees,
            corners,
            signers: [s0, s1],
            scores: &[100, 200, 300, 400, 500],
            balances: &[(auth, 1000), (s0, 250), (s1, 50)],
        },
    )
    .unwrap();

    let view = Vault::read(&buf[..used as usize]).unwrap();
    assert_eq!(view.authority(), auth);
    assert_eq!(view.fees_bps(), fees);
    assert_eq!(view.corners().unwrap(), corners);
    assert_eq!(view.signers(), [s0, s1]);

    // Constrained [bool; 3] works as Fixed and rebases element faults accurately
    let mut bool_buf = [0u8; 3];
    [true, false, true].encode_into(&mut bool_buf);
    assert_eq!(bool_buf, [1, 0, 1]);
    assert_eq!(
        <[bool; 3] as Fixed>::decode(&bool_buf).unwrap(),
        [true, false, true]
    );
    assert_eq!(
        <[bool; 3] as Fixed>::decode(&[1, 0, 2]).unwrap_err(),
        Error::new(ErrorKind::InvalidBool, 2)
    );
}

#[test]
fn fixed_list_and_map_get_disjoint_mut_support_arbitrary_n_and_reject_duplicates() {
    let from = Address::new_from_array([1u8; 32]);
    let to = Address::new_from_array([2u8; 32]);
    let fee_vault = Address::new_from_array([3u8; 32]);
    let missing = Address::new_from_array([9u8; 32]);

    let mut buf = [0u8; 512];
    let _ = Vault::init(
        &mut buf,
        VaultInit {
            authority: from,
            fees_bps: [1, 2, 3, 4],
            corners: [Point { x: 0, y: 0 }, Point { x: 1, y: 1 }],
            signers: [to, fee_vault],
            scores: &[10, 20, 30, 40, 50, 60, 70, 80],
            balances: &[(from, 1_000), (to, 250), (fee_vault, 50)],
        },
    )
    .unwrap();

    Vault::edit(&mut buf, |vault| {
        // 3-way transfer by key in non-sorted order: [fee_vault, from, to]
        {
            let mut bal = vault.balances().fixed_mut()?;
            assert_eq!(
                bal.get_disjoint_mut([&from, &to, &from]).err(),
                Some(ErrorKind::DuplicateIndex.into())
            );
            assert_eq!(
                bal.get_disjoint_mut([&from, &missing]).err(),
                Some(ErrorKind::MissingKey.into())
            );

            let [mut fee, mut src, mut dst] = bal.get_disjoint_mut([&fee_vault, &from, &to])?;
            src.update(|x| *x -= 100)?;
            dst.update(|x| *x += 99)?;
            fee.update(|x| *x += 1)?;
        }

        // 4-way and 0-way list disjoint borrows in arbitrary order
        {
            let mut scores = vault.scores().fixed_mut()?;
            assert_eq!(
                scores.get_disjoint_mut([3, 1, 3]).err(),
                Some(ErrorKind::DuplicateIndex.into())
            );
            assert_eq!(
                scores.get_disjoint_mut([0, 99]).err(),
                Some(ErrorKind::IndexOutOfBounds.into())
            );
            let [] = scores.get_disjoint_mut([])?;
            let [mut a, mut b, mut c, mut d] = scores.get_disjoint_mut([7, 0, 5, 2])?;
            a.set(800);
            b.set(100);
            c.set(600);
            d.set(300);
        }
        Ok(())
    })
    .unwrap();

    let view = Vault::read(&buf).unwrap();
    assert_eq!(view.balances().unwrap().get(&from).unwrap(), Some(900));
    assert_eq!(view.balances().unwrap().get(&to).unwrap(), Some(349));
    assert_eq!(view.balances().unwrap().get(&fee_vault).unwrap(), Some(51));
    assert_eq!(view.scores().unwrap().get(0).unwrap(), Some(100));
    assert_eq!(view.scores().unwrap().get(2).unwrap(), Some(300));
    assert_eq!(view.scores().unwrap().get(5).unwrap(), Some(600));
    assert_eq!(view.scores().unwrap().get(7).unwrap(), Some(800));
}
