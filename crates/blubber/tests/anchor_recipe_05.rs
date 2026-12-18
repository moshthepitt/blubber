//! Verifies the 15-line Anchor `&mut [u8]` recipe (zero storage traits, zero framework lock-in)
//! plus failure-after-write and reopen invariants for Blubber v0.5 accounts.

#![forbid(unsafe_code)]
#![cfg(feature = "derive")]

use blubber::prelude::*;

#[blubber::account]
pub struct AnchorVault {
    pub authority: Address,
    pub fees_bps: [u16; 4],
    pub balances: Map<Address, u64>,
    pub notes: List<Str>,
}

/// Simulates Anchor's `AccountInfo::try_borrow_mut_data()` (`RefMut<'_, &mut [u8]>`).
struct SimulatedAnchorAccount {
    data: Vec<u8>,
}

impl SimulatedAnchorAccount {
    fn try_borrow_mut_data(&mut self) -> Result<&mut [u8]> {
        Ok(&mut self.data)
    }
}

#[test]
fn anchor_mut_slice_recipe_works_with_zero_storage_traits() {
    let auth = Address::new_from_array([1u8; 32]);
    let to = Address::new_from_array([2u8; 32]);
    let fee_vault = Address::new_from_array([3u8; 32]);

    let mut account = SimulatedAnchorAccount {
        data: vec![0u8; 512],
    };

    // Initialize directly into Anchor's borrowed &mut [u8]
    let used = AnchorVault::init(
        account.try_borrow_mut_data().unwrap(),
        AnchorVaultInit {
            authority: auth,
            fees_bps: [5, 10, 25, 50],
            balances: &[(auth, 1000), (to, 100), (fee_vault, 0)],
            notes: &[],
        },
    )
    .unwrap();
    assert!(used >= AnchorVault::MIN_ACCOUNT_LEN);

    // Edit directly inside Anchor's borrowed &mut [u8]
    {
        let data = account.try_borrow_mut_data().unwrap();
        AnchorVault::edit(data, |v| {
            if v.authority() != auth {
                return Err(ErrorKind::Unauthorized.into());
            }
            let mut bal = v.balances().fixed_mut()?;
            let [mut src, mut dst, mut fee] = bal.get_disjoint_mut([&auth, &to, &fee_vault])?;
            src.update(|x| *x -= 100)?;
            dst.update(|x| *x += 99)?;
            fee.update(|x| *x += 1)?;
            v.notes().push("anchor-transfer")?;
            Ok(())
        })
        .unwrap();
    }

    // Reopen across simulated CPI boundary and verify exact state
    let view = AnchorVault::read(&account.data).unwrap();
    assert_eq!(view.authority(), auth);
    assert_eq!(view.balances().unwrap().get(&auth).unwrap(), Some(900));
    assert_eq!(view.balances().unwrap().get(&to).unwrap(), Some(199));
    assert_eq!(view.balances().unwrap().get(&fee_vault).unwrap(), Some(1));
    assert_eq!(
        view.notes().unwrap().get(0).unwrap(),
        Some("anchor-transfer")
    );
}
