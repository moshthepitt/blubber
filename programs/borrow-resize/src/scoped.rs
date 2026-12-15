//! Generated scoped sessions and signer/PDA creation with SDK Address fields.

use blubber::{
    pinocchio::{CreateOptions, EditOptions, Funding, Headroom, PdaPayer, Store},
    ErrorKind, Map, RootSchema, Schema, Str,
};
use pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};

#[blubber::schema(account)]
struct Book {
    authority: Address,
    balances: Map<Address, u64>,
    text: Str,
}

#[blubber::schema(account)]
struct Numbers {
    values: blubber::List<u64>,
}

#[blubber::schema(account, discriminator = [84, 88, 84, 70, 65, 73, 76, 49])]
struct Texts {
    values: blubber::List<Str>,
}

#[blubber::schema(account, discriminator = [70, 73, 88, 87, 79, 82, 68, 49])]
struct FixedWord {
    value: u64,
}

pub(super) fn run(id: &Address, accounts: &mut [AccountView], ix: &[u8]) -> ProgramResult {
    let [70, action, bump] = *ix else {
        if ix.len() >= 4 && ix[0] == 70 && ix[1] >= 40 {
            return ergonomics_03(id, accounts, ix);
        }
        return Err(ProgramError::InvalidInstructionData);
    };
    let [state, payer, system_program] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    match action {
        24..=30 | 33..=38 => return complete_numbers(state, payer, system_program, id, action),
        32 => return interrupt_growth(state, id),
        _ => (),
    }
    if (17..=23).contains(&action) {
        if action == 17 {
            Numbers::create(
                state,
                payer,
                system_program,
                id,
                NumbersInit { values: &[1] },
            )?;
        } else if action == 20 || action == 21 {
            // Default capacity uses only opening spare; reject before any write.
            let alias = *state;
            let opening = state.data_len();
            let mut before = [0; 128];
            before[..opening].copy_from_slice(&state.try_borrow()?);
            Numbers::with_edit(state, id, Funding::Prepaid, |root| {
                assert_eq!(alias.data_len(), opening);
                let result = root.values_mut().push(2);
                if action == 20 {
                    assert_eq!(result, Err(blubber::ErrorKind::Capacity.into()));
                    // A capacity error leaves the session usable and unpoisoned.
                    root.values_mut()
                        .get_mut(0)?
                        .ok_or(blubber::ErrorKind::InvalidBoundary)?
                        .set(1)?;
                    root.verify()?;
                    assert_eq!(root.values().len(), 1);
                } else {
                    result?;
                    assert_eq!(root.values().len(), 2);
                }
                Ok(())
            })?;
            if action == 20 {
                assert_eq!(&*state.try_borrow()?, &before[..opening]);
            }
        } else if action == 22 {
            // One numeric push needs eight bytes beyond the exact creation size.
            Numbers::with_edit_checked_options(
                state,
                id,
                EditOptions::default()
                    .with_headroom(Headroom::UpTo(8))
                    .with_refund(payer)
                    .with_sweep_surplus(true),
                |root| root.values_mut().push(2),
            )?;
        } else if action == 23 {
            let result =
                Numbers::with_edit_checked_options(state, id, Funding::Prepaid.into(), |root| {
                    root.values_mut()
                        .get_mut(0)?
                        .ok_or(blubber::ErrorKind::InvalidBoundary)?
                        .set(2)?;
                    Err::<(), _>(blubber::ErrorKind::Unauthorized.into())
                });
            assert_eq!(result, Err(blubber::ErrorKind::Unauthorized.into()));
            Numbers::with_read_checked(state, id, |root| {
                assert_eq!(root.values().get(0), Some(2));
                Ok(())
            })?;
        } else {
            Numbers::with_edit_options(
                state,
                id,
                EditOptions::new(Funding::TopUp {
                    payer,
                    system_program,
                })
                .with_headroom(Headroom::UpTo(if action == 18 { 0 } else { 8 })),
                |root| {
                    if action == 18 {
                        root.values_mut().get_mut(0)?.unwrap().set(2)
                    } else {
                        root.values_mut().push(2)
                    }
                },
            )?;
        }
        return Ok(());
    }
    let authority = *payer.address();
    let init = BookInit {
        authority,
        balances: &[],
        text: "seed",
    };
    if action <= 4 {
        let bump = [bump];
        let seeds = [&b"scoped"[..], &bump];
        let receipt = match action {
            0 => Book::create(state, payer, system_program, id, init)?,
            2 => Book::create_pda(state, payer, system_program, id, &seeds, init)?,
            #[allow(deprecated)]
            3 => Book::allocate_account(state, payer, system_program, id, init)?,
            #[allow(deprecated)]
            4 => Book::allocate_pda(state, payer, system_program, id, &seeds, init)?,
            _ => return Err(ProgramError::InvalidInstructionData),
        };
        assert_eq!(receipt.used_len, Book::encoded_len_of(&init)?);
        assert_eq!(receipt.used_len, receipt.storage_len);
        assert_eq!(receipt.topped_up, 0);
        assert!(!state.is_borrowed());
    } else if action == 5 {
        // The map insertion and longer text need capacity beyond exact creation.
        let (value, receipt) = Book::with_edit_options(
            state,
            id,
            EditOptions::new(Funding::TopUp {
                payer,
                system_program,
            })
            .with_headroom(Headroom::UpTo(45)), // Fixed 40-byte pair + five-byte text growth.
            |book| {
                assert_eq!(book.authority(), authority);
                book.balances_mut().insert(authority, 42)?;
                book.text_mut().set("committed")?;
                Ok(123u64)
            },
        )?;
        assert_eq!(value, 123);
        assert_eq!(receipt.storage_len, receipt.used_len);
        assert!(!state.is_borrowed());
    } else if action == 6 || action == 7 {
        let balance = state.lamports();
        // Retain the completed longer text when the callback returns an error.
        let result = Book::with_edit_options(
            state,
            id,
            EditOptions::new(Funding::TopUp {
                payer,
                system_program,
            })
            .with_headroom(Headroom::UpTo(36)), // Replacement text exceeds the four opening bytes.
            |book| {
                book.text_mut()
                    .set("callback error leaves this complete edit")?;
                Err::<(), _>(blubber::ErrorKind::Unauthorized.into())
            },
        );
        assert_eq!(result, Err(blubber::ErrorKind::Unauthorized.into()));
        assert!(!state.is_borrowed());
        assert_eq!(
            state.lamports(),
            balance,
            "callback Err must not settle rent"
        );
        if action == 7 {
            result?;
        }
    } else if action == 8 {
        // Invalid input must be rejected before creating or funding state.
        let entries = [(authority, 1), (authority, 2)];
        let init = BookInit {
            authority,
            balances: &entries,
            text: "bad map",
        };
        assert!(Book::create(state, payer, system_program, id, init).is_err());
        assert_eq!(state.lamports(), 0);
        assert!(state.is_data_empty());
        assert!(!state.is_borrowed());
        return Ok(());
    } else if action == 16 {
        use blubber::{
            pinocchio::{Headroom, Store},
            ReadStorage, WriteStorage,
        };
        let opening = state.data_len();
        let mut before = [0u8; 256];
        before[..opening].copy_from_slice(&state.try_borrow()?);
        let store = Store::new_with_headroom(state, id, Funding::Prepaid, Headroom::UpTo(0))?;
        assert_eq!(
            store.check_resize(opening + 8),
            Err(blubber::ErrorKind::Capacity.into())
        );
        assert_eq!(store.bytes(), &before[..opening]);
        drop(store);
        return Ok(());
    } else if (11..=15).contains(&action) {
        use blubber::pinocchio::{EditOptions, Headroom};
        let alias = *state;
        let opening = state.data_len();
        let mut before = [0u8; 256];
        before[..opening].copy_from_slice(&state.try_borrow()?);
        let room = match action {
            11 => 0,
            13 => 7,
            14 => 16,
            15 => usize::MAX,
            _ => 8,
        };
        let result = Book::with_edit_options(
            state,
            id,
            EditOptions::new(Funding::TopUp {
                payer,
                system_program,
            })
            .with_headroom(Headroom::UpTo(room)),
            |book| {
                assert!(alias.is_borrowed_mut());
                assert_eq!(alias.data_len(), opening + room);
                book.text_mut()
                    .set(if action == 11 { "same" } else { "twelve bytes" })?;
                if action == 14 {
                    book.text_mut().set("twenty bytes of text")?;
                }
                Ok(())
            },
        );
        if action == 13 || action == 15 {
            let expected = if action == 13 {
                blubber::ErrorKind::Capacity
            } else {
                blubber::ErrorKind::ArithmeticOverflow
            };
            assert_eq!(result, Err(expected.into()));
            assert_eq!(&*state.try_borrow()?, &before[..opening]);
            assert_eq!(state.data_len(), opening);
        } else {
            let (_, receipt) = result?;
            assert_eq!(receipt.used_len as usize, opening + room);
            assert_eq!(receipt.storage_len, receipt.used_len);
        }
        assert!(!state.is_borrowed());
        return Ok(());
    } else if action == 10 {
        let denied: blubber::Result<()> = Book::with_read_checked(state, id, |_| {
            panic!("invalid ingress reached read callback")
        });
        assert!(denied.is_err());
        assert!(!state.is_borrowed());
        let denied = Book::with_edit_checked::<()>(state, id, Funding::Prepaid, |_| {
            panic!("invalid ingress reached edit callback")
        });
        assert!(denied.is_err());
        assert!(!state.is_borrowed());
        let mut called = false;
        let denied = Book::with_edit_checked_options(state, id, Funding::Prepaid.into(), |_| {
            called = true;
            Ok(())
        });
        assert!(denied.is_err());
        assert!(!called);
        assert!(!state.is_borrowed());
        Book::with_read(state, id, |book| {
            assert!(book.try_text().is_err());
            Ok(())
        })?;
        Book::with_edit(state, id, Funding::Prepaid, |book| {
            book.text_mut().set("okay")?;
            Ok(())
        })?;
        Book::with_read(state, id, |book| {
            assert_eq!(book.text(), "okay");
            Ok(())
        })?;
        assert!(!state.is_borrowed());
        return Ok(());
    } else if action != 9 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let alias = *state;
    let length = state.data_len();
    let value = Book::with_read(state, id, |book| {
        assert!(alias.is_borrowed());
        assert_eq!(book.authority(), authority);
        if action == 5 {
            assert_eq!(book.balances().get(&authority), Some(42));
        }
        book.validate()?;
        Ok(book.text().len())
    })?;
    assert!(value > 0);
    assert_eq!(state.data_len(), length);
    assert!(!state.is_borrowed());
    assert_eq!(
        Book::with_read(state, id, |_| Err::<(), _>(
            blubber::ErrorKind::Unauthorized.into()
        )),
        Err(blubber::ErrorKind::Unauthorized.into())
    );
    assert!(!state.is_borrowed());
    Ok(())
}

#[inline(never)]
fn complete_numbers(
    state: &mut AccountView,
    payer: &mut AccountView,
    system_program: &AccountView,
    id: &Address,
    action: u8,
) -> ProgramResult {
    if action == 24 {
        for headroom in [Headroom::UpTo(16), Headroom::UpTo(usize::MAX)] {
            let result: blubber::Result<((), _)> = Numbers::with_edit_options(
                state,
                id,
                EditOptions::default().with_headroom(headroom),
                |_| unreachable!("invalid account reached callback"),
            );
            assert_eq!(
                result,
                Err(blubber::Error::new(ErrorKind::Discriminator, 0))
            );
            let checked: blubber::Result<((), _)> = Numbers::with_edit_checked_options(
                state,
                id,
                EditOptions::default().with_headroom(headroom),
                |_| unreachable!("invalid account reached checked callback"),
            );
            assert_eq!(
                checked,
                Err(blubber::Error::new(ErrorKind::Discriminator, 0))
            );
        }
        return Ok(());
    }
    if action == 35 {
        for headroom in [Headroom::UpTo(16), Headroom::UpTo(usize::MAX)] {
            let result: blubber::Result<((), _)> = Numbers::with_edit_options(
                state,
                id,
                EditOptions::default()
                    .with_headroom(headroom)
                    .with_refund(payer),
                |_| unreachable!("invalid refund reached callback"),
            );
            assert_eq!(result, Err(ErrorKind::NotWritable.into()));
            let checked: blubber::Result<((), _)> = Numbers::with_edit_checked_options(
                state,
                id,
                EditOptions::default()
                    .with_headroom(headroom)
                    .with_refund(payer),
                |_| unreachable!("invalid refund reached checked callback"),
            );
            assert_eq!(checked, Err(ErrorKind::NotWritable.into()));
        }
        return Ok(());
    }
    if action == 36 {
        let opening = state.data_len();
        for headroom in [Headroom::UpTo(16), Headroom::Max] {
            let mut store = Store::new_with_headroom(state, id, Funding::Prepaid, headroom)?;
            assert!(matches!(
                store.load::<FixedWord>(),
                Err(error) if error == blubber::Error::new(ErrorKind::UsedLength, 8)
            ));
            assert!(matches!(
                store.load_checked::<FixedWord>(),
                Err(error) if error == blubber::Error::new(ErrorKind::UsedLength, 8)
            ));
            drop(store);
            assert_eq!(state.data_len(), opening);
            assert!(!state.is_borrowed());
        }
        return Ok(());
    }
    if matches!(action, 37 | 38) {
        let funding = if action == 38 {
            Funding::TopUp {
                payer,
                system_program,
            }
        } else {
            Funding::Prepaid
        };
        let (_, receipt) = Numbers::with_edit_options(
            state,
            id,
            EditOptions::new(funding).with_headroom(Headroom::UpTo(0)),
            |root| root.values_mut().push(2),
        )?;
        assert_eq!(receipt.topped_up, 0);
        assert_eq!(receipt.refunded, 0);
        assert!(!state.is_borrowed());
        return Ok(());
    }
    let payer_handle = *payer;
    let funding = if matches!(action, 33 | 34) {
        Funding::TopUp {
            payer: &payer_handle,
            system_program,
        }
    } else {
        Funding::Prepaid
    };
    let mut options = EditOptions::new(funding)
        .with_headroom(Headroom::UpTo(match action {
            27 => 24,
            33 => 8,
            _ => 0,
        }))
        .with_sweep_surplus(action == 26);
    if matches!(action, 25 | 26 | 33 | 34) {
        options = options.with_refund(payer);
    }
    let result = Numbers::with_edit_options(state, id, options, |root| {
        let value = if action == 28 { 3 } else { 2 };
        root.values_mut().get_mut(0)?.unwrap().set(value)?;
        if action == 33 {
            root.values_mut().push(3)?;
        } else if action == 34 {
            root.values_mut().remove(1)?;
        }
        if matches!(action, 25 | 26 | 29 | 34) {
            root.shrink_to_fit()?;
        }
        if action == 27 {
            root.reserve(24)?;
        }
        if matches!(action, 29 | 30) {
            return Err(ErrorKind::Unauthorized.into());
        }
        Ok(())
    });
    if matches!(action, 29 | 30) {
        assert_eq!(result, Err(ErrorKind::Unauthorized.into()));
    } else {
        result?;
    }
    assert!(!state.is_borrowed());
    Ok(())
}

#[inline(never)]
fn interrupt_growth(state: &mut AccountView, id: &Address) -> ProgramResult {
    use blubber::{
        __private::Layout,
        raw::{core::InlinePath, prepare_list, rewrite_collection},
        WriteStorage,
    };

    let opening = state.data_len();
    let mut store = Store::new_with_headroom(state, id, Funding::Prepaid, Headroom::UpTo(16))?;
    Texts::load_mut(&mut store)?;
    let result = rewrite_collection(
        &mut store,
        &Layout::Flat {
            checked: Texts::__layout(),
        },
        &InlinePath::root_field(0),
        (Texts::DISCRIMINATOR, Texts::MIN_SIZE),
        |view| prepare_list::<Str>(view, false, &["longer than seed"]),
        |(), stream| {
            stream.prepare_slot(16)?;
            stream.destination()[0] = 0xff;
            Err(ErrorKind::InvalidUtf8.into())
        },
    );
    assert_eq!(result, Err(ErrorKind::InvalidUtf8.into()));
    assert!(store.is_poisoned());
    assert!(
        matches!(Texts::load_mut(&mut store), Err(error) if error == ErrorKind::Poisoned.into())
    );
    drop(store);
    assert_eq!(state.data_len(), opening + 16);
    assert!(!state.is_borrowed());
    assert!(Texts::with_read_checked(state, id, |_| Ok(())).is_err());
    Ok(())
}

#[inline(never)]
fn ergonomics_03(id: &Address, accounts: &mut [AccountView], ix: &[u8]) -> ProgramResult {
    let action = ix[1];
    let state_bump = [ix[2]];
    let payer_bump = [ix[3]];
    let state_seeds: [&[u8]; 2] = [b"erg_state", &state_bump];
    let payer_seeds: [&[u8]; 2] = [b"erg_payer", &payer_bump];
    let bad_payer_seeds: [&[u8]; 2] = [b"wrong_payer", &payer_bump];
    match action {
        // Direct Book::close(state, id, destination)
        40 => {
            let [state, dest, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let drained = Book::close(state, id, dest)?;
            assert!(!state.is_borrowed());
            pinocchio::cpi::set_return_data(&drained.to_le_bytes());
        }
        // Scoped Book::with_close(state, id, dest, auth)
        41 => {
            let [state, dest, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let dest_addr = *dest.address();
            let (text_len, drained) = Book::with_close(state, id, dest, |book| {
                if book.authority() != dest_addr {
                    return Err(ErrorKind::Unauthorized.into());
                }
                Ok(book.text().len() as u64)
            })?;
            assert!(!state.is_borrowed());
            let mut out = [0u8; 16];
            out[..8].copy_from_slice(&text_len.to_le_bytes());
            out[8..].copy_from_slice(&drained.to_le_bytes());
            pinocchio::cpi::set_return_data(&out);
        }
        // Zero-lamport guard on with_read
        42 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            Book::with_read(state, id, |_| Ok(()))?;
        }
        // Zero-lamport guard on with_edit (Prepaid)
        43 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            Book::with_edit(state, id, Funding::Prepaid, |_| Ok(()))?;
        }
        // Zero-lamport guard on with_edit_options (TopUp — must NOT revive!)
        44 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            Book::with_edit_options(
                state,
                id,
                EditOptions::new(Funding::TopUp {
                    payer,
                    system_program,
                }),
                |_| Ok(()),
            )?;
        }
        // Wrong discriminator rejected on close
        45 => {
            let [state, dest, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let _ = Numbers::close(state, id, dest)?;
        }
        // Close PDA then immediately re-create PDA in the same instruction (zero M7a bricking)
        46 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let drained = Book::close(state, id, payer)?;
            assert_eq!(state.lamports(), 0);
            assert_eq!(state.data_len(), 0);
            let authority = *payer.address();
            let init = BookInit {
                authority,
                balances: &[],
                text: "reborn",
            };
            let receipt = Book::create_with_options(
                state,
                id,
                CreateOptions::new(Funding::TopUp {
                    payer,
                    system_program,
                })
                .with_pda_seeds(&state_seeds),
                init,
            )?;
            assert_eq!(receipt.used_len, Book::encoded_len_of(&init)?);
            pinocchio::cpi::set_return_data(&drained.to_le_bytes());
        }
        // Zero-payer prefunded keypair creation with 64 B reserve
        47 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let init = NumbersInit { values: &[11] };
            let receipt = Numbers::create_with_options(
                state,
                id,
                CreateOptions::new(Funding::Prepaid).with_reserve(64),
                init,
            )?;
            assert_eq!(receipt.used_len + 64, receipt.storage_len);
            assert_eq!(receipt.topped_up, 0);
        }
        // Zero-payer prefunded PDA creation with 64 B reserve
        48 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let init = NumbersInit { values: &[22] };
            let receipt = Numbers::create_with_options(
                state,
                id,
                CreateOptions::new(Funding::Prepaid)
                    .with_reserve(64)
                    .with_pda_seeds(&state_seeds),
                init,
            )?;
            assert_eq!(receipt.used_len + 64, receipt.storage_len);
            assert_eq!(receipt.topped_up, 0);
        }
        // PDA payer (TopUpSigned) creating PDA state with 64 B reserve (2 PDA signers!)
        49 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let pda_payer = PdaPayer {
                payer,
                system_program,
                seeds: &payer_seeds,
            };
            let init = NumbersInit { values: &[33] };
            let receipt = Numbers::create_with_options(
                state,
                id,
                CreateOptions::new(Funding::TopUpSigned(&pda_payer))
                    .with_reserve(64)
                    .with_pda_seeds(&state_seeds),
                init,
            )?;
            assert_eq!(receipt.used_len + 64, receipt.storage_len);
        }
        // Headroom::EnsureSpare(32) with TopUpSigned PDA payer (zero-resize when spare >= 32, shortfall when < 32)
        50 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let pda_payer = PdaPayer {
                payer,
                system_program,
                seeds: &payer_seeds,
            };
            let (_, receipt) = Numbers::with_edit_options(
                state,
                id,
                EditOptions::new(Funding::TopUpSigned(&pda_payer)).with_spare(32),
                |root| root.values_mut().push(99),
            )?;
            pinocchio::cpi::set_return_data(&receipt.storage_len.to_le_bytes());
        }
        // Headroom::EnsureSpare(0) fast path
        51 => {
            let [state, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            Numbers::with_edit_options(state, id, EditOptions::default().with_spare(0), |root| {
                root.values_mut().get_mut(0)?.unwrap().set(77)
            })?;
        }
        // TopUpSigned with payer == refund (shrink + refund to PDA payer)
        52 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let payer_ref = *payer;
            let pda_payer = PdaPayer {
                payer: &payer_ref,
                system_program,
                seeds: &payer_seeds,
            };
            let (_, receipt) = Numbers::with_edit_options(
                state,
                id,
                EditOptions::new(Funding::TopUpSigned(&pda_payer))
                    .with_refund(payer)
                    .with_spare(0),
                |root| {
                    root.values_mut().pop()?;
                    root.shrink_to_fit()?;
                    Ok(())
                },
            )?;
            pinocchio::cpi::set_return_data(&receipt.refunded.to_le_bytes());
        }
        // Invalid PdaPayer seeds rejected at preflight before any byte write
        53 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let bad_payer = PdaPayer {
                payer,
                system_program,
                seeds: &bad_payer_seeds,
            };
            Numbers::with_edit_options(
                state,
                id,
                EditOptions::new(Funding::TopUpSigned(&bad_payer)).with_spare(32),
                |root| root.values_mut().push(123),
            )?;
        }
        // Book::create_pda to set up a PDA Book account for close tests
        54 => {
            let [state, payer, system_program, ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            let authority = *payer.address();
            Book::create_pda(
                state,
                payer,
                system_program,
                id,
                &state_seeds,
                BookInit {
                    authority,
                    balances: &[],
                    text: "hello",
                },
            )?;
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    Ok(())
}
