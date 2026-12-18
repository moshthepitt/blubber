//! End-to-end tests for the v0.5 poison-free split-borrow `&mut [u8]` session,
//! `#[blubber::account]`, infallible unconstrained fixed getters, zero-`E0716`
//! `fixed_mut()`, `get_disjoint_mut<N>`, `extend`, `upsert`, and `const META`.

#![forbid(unsafe_code)]
#![cfg(feature = "derive")]

use blubber::prelude::*;

#[blubber::account]
pub struct Vault {
    pub authority: Address,
    pub fees_bps: [u16; 4],
    pub active: bool,
    pub balances: Map<Address, u64>,
    pub scores: List<u64>,
    pub notes: List<Str>,
    pub labels: Map<u32, Str>,
    pub memo: Str,
    pub pending: Option<u64>,
}

#[test]
fn v05_account_split_borrow_vault_transfer_and_meta() {
    let from = Address::new_from_array([1u8; 32]);
    let to = Address::new_from_array([2u8; 32]);
    let fee_vault = Address::new_from_array([3u8; 32]);
    let newcomer = Address::new_from_array([4u8; 32]);

    let mut buf = [0xAAu8; 1024];
    // Rejects non-zero discriminator with zero writes (re-init protection)
    let init_err = Vault::init(
        &mut buf,
        VaultInit {
            authority: from,
            fees_bps: [10, 25, 50, 100],
            active: true,
            balances: &[],
            scores: &[],
            notes: &[],
            labels: &[],
            memo: "init",
            pending: None,
        },
    );
    assert!(matches!(
        init_err,
        Err(Error::Fault {
            kind: ErrorKind::AlreadyInitialized,
            offset: 0
        })
    ));
    assert!(buf.iter().all(|&b| b == 0xAA));

    buf[..8].fill(0);
    let used = Vault::init(
        &mut buf,
        VaultInit {
            authority: from,
            fees_bps: [10, 25, 50, 100],
            active: true,
            balances: &[(from, 1_000), (to, 250), (fee_vault, 50)],
            scores: &[1, 2],
            notes: &["genesis"],
            labels: &[(10, "ten"), (30, "thirty")],
            memo: "init",
            pending: None,
        },
    )
    .unwrap();
    assert_eq!(
        used as usize,
        u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize
    );

    // init_slice zeroes trailing spare bytes; re-fill sentinel to verify edit high-water bound
    assert!(buf[used as usize..].iter().all(|&b| b == 0));
    buf[used as usize..].fill(0xAA);

    // 1. Unchecked auth check + checked edit on raw &mut [u8] (zero storage traits!)
    let auth_view = Vault::read_unchecked(&buf[..used as usize]).unwrap();
    assert_eq!(auth_view.authority(), from);
    assert_eq!(auth_view.fees_bps(), [10, 25, 50, 100]);
    assert!(auth_view.active().unwrap());

    let high_water = Vault::edit(&mut buf, |v| {
        let mut max_used = v.used_len();
        // Direct fixed-prefix mutation (0 kernel calls)
        v.set_fees_bps([15, 30, 60, 120]);
        v.set_active(false);

        // One-line fixed_mut() (zero E0716!) + 3-way get_disjoint_mut by key + update()
        let mut bal = v.balances().fixed_mut()?;
        let [mut src, mut dst, mut fee] = bal.get_disjoint_mut([&from, &to, &fee_vault])?;
        src.update(|x| *x -= 100)?;
        dst.update(|x| *x += 99)?;
        fee.update(|x| *x += 1)?;

        // Variable list push immediately after fixed_mut without any borrow conflict
        v.notes().push("transfer")?;
        v.notes().insert(0, "audit")?;

        // Atomic batch extend on List<u64>
        v.scores().extend(&[3, 4, 5])?;

        // Stack-copy-then-splice upsert: failing closure does ZERO writes
        let err: Result<()> = v.balances().upsert(newcomer, 0, |x| {
            *x = 999;
            Err(ErrorKind::Unauthorized.into())
        });
        assert_eq!(err, Err(ErrorKind::Unauthorized.into()));
        assert!(!v.balances().contains_key(&newcomer)?);

        // Succeeding upsert inserts newcomer atomically
        v.balances().upsert(newcomer, 0, |x| {
            *x += 500;
            Ok(())
        })?;

        // Variable-value Map<u32, Str> insert, update, remove
        assert!(v.labels().insert(20, "twenty")?);
        assert!(!v.labels().insert(10, "TEN-UPDATED")?);
        max_used = max_used.max(v.used_len());
        assert!(v.labels().remove(&30)?.is_some());

        // Str append & Option set_some
        v.memo().append("-done")?;
        v.pending().set_some(777)?;
        max_used = max_used.max(v.used_len());
        Ok(max_used)
    })
    .unwrap() as usize;

    // 2. Checked read validates the entire Format 1 encoding via blubber_core::validate!
    let final_used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    let view = Vault::read(&buf[..final_used]).unwrap();
    assert_eq!(view.authority(), from);
    assert_eq!(view.fees_bps(), [15, 30, 60, 120]);
    assert!(!view.active().unwrap());
    assert_eq!(view.balances().unwrap().get(&from).unwrap(), Some(900));
    assert_eq!(view.balances().unwrap().get(&to).unwrap(), Some(349));
    assert_eq!(view.balances().unwrap().get(&fee_vault).unwrap(), Some(51));
    assert_eq!(view.balances().unwrap().get(&newcomer).unwrap(), Some(500));
    assert_eq!(view.scores().unwrap().len(), 5);
    assert_eq!(view.scores().unwrap().get(4).unwrap(), Some(5));
    assert_eq!(view.notes().unwrap().len(), 3);
    assert_eq!(view.notes().unwrap().get(0).unwrap(), Some("audit"));
    assert_eq!(view.notes().unwrap().get(1).unwrap(), Some("genesis"));
    assert_eq!(view.notes().unwrap().get(2).unwrap(), Some("transfer"));
    assert_eq!(
        view.labels().unwrap().get(&10).unwrap(),
        Some("TEN-UPDATED")
    );
    assert_eq!(view.labels().unwrap().get(&20).unwrap(), Some("twenty"));
    assert_eq!(view.labels().unwrap().get(&30).unwrap(), None);
    assert_eq!(view.memo().unwrap(), "init-done");
    assert_eq!(view.pending().unwrap(), Some(777));

    // Upper spare bytes above the session high-water mark remain strictly untouched (0xAA)
    assert!(buf[high_water..].iter().all(|&b| b == 0xAA));

    // 3. Capacity failure leaves bytes 100% unchanged & session stays usable (ZERO poison!)
    let mut tight = buf[..final_used].to_vec();
    let before_err = tight.clone();
    Vault::edit(&mut tight, |v| {
        let cap_err = v.notes().push("too-big-for-tight-buf");
        assert!(matches!(
            cap_err,
            Err(Error::Fault {
                kind: ErrorKind::Capacity,
                ..
            })
        ));
        // Still healthy and usable right after failed splice!
        assert_eq!(v.notes().len()?, 3);
        Ok(())
    })
    .unwrap();
    assert_eq!(tight, before_err);

    // 4. Compiler-resolved const META check (host-only)
    assert_eq!(Vault::META.name, "Vault");
    assert_eq!(Vault::META.discriminator, Vault::DISCRIMINATOR);
    assert_eq!(Vault::META.fixed_prefix_len, Vault::FIXED_PREFIX_LEN);
    if let blubber::meta::SchemaMeta::Struct { name, fields, .. } = Vault::META.schema {
        assert_eq!(*name, "Vault");
        assert_eq!(fields.len(), 9);
        assert_eq!(fields[0].name, "authority");
        assert_eq!(fields[0].fixed_offset, Some(0));
        assert_eq!(fields[1].name, "fees_bps");
        assert_eq!(fields[1].fixed_offset, Some(32));
        assert_eq!(fields[2].name, "active");
        assert_eq!(fields[2].fixed_offset, Some(40));
        assert_eq!(fields[3].name, "balances");
        assert_eq!(fields[3].fixed_offset, None);
    } else {
        panic!("expected SchemaMeta::Struct");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
struct RedTeamFlags {
    active: bool,
    tier: u16,
}

#[blubber::record]
#[repr(u8)]
enum RedTeamEnum {
    Empty = 0,
    Named(Str) = 1,
}

#[blubber::record]
struct RecordWithFixedGeneric {
    flags: RedTeamFlags,
    weights: [u16; 2],
    label: Str,
}

#[blubber::account]
struct GenericRecordAccount {
    items: List<RecordWithFixedGeneric>,
    status: RedTeamEnum,
    tail_tag: Str,
}

#[blubber::account]
struct AllFixedAccount {
    id: u64,
    flags: RedTeamFlags,
}

#[test]
fn redteam_fixed_generic_record_and_enum_attribute() {
    let mut buf = [0u8; 512];
    let used = GenericRecordAccount::init(
        &mut buf,
        GenericRecordAccountInit {
            items: &[RecordWithFixedGenericInit {
                flags: RedTeamFlags {
                    active: true,
                    tier: 7,
                },
                weights: [10, 20],
                label: "hello",
            }],
            status: RedTeamEnumInit::Named("ok"),
            tail_tag: "tail",
        },
    )
    .unwrap() as usize;

    GenericRecordAccount::edit(&mut buf, |acct| {
        let items = acct.items();
        let mut rec = items.at_mut(0)?;
        assert_eq!(
            rec.flags()?,
            RedTeamFlags {
                active: true,
                tier: 7
            }
        );
        assert_eq!(rec.weights()?, [10, 20]);
        assert_eq!(rec.label()?.as_str()?, "hello");

        // Writing fixed Generic fields in a #[blubber::record] MUST update the fixed prefix
        // and NEVER touch the variable `label` field.
        rec.set_flags(RedTeamFlags {
            active: false,
            tier: 42,
        })?;
        rec.set_weights([30, 40])?;
        assert_eq!(
            rec.flags()?,
            RedTeamFlags {
                active: false,
                tier: 42
            }
        );
        assert_eq!(rec.weights()?, [30, 40]);
        assert_eq!(rec.label()?.as_str()?, "hello");

        rec.label()?.set("updated")?;
        assert_eq!(
            rec.flags()?,
            RedTeamFlags {
                active: false,
                tier: 42
            }
        );
        Ok(())
    })
    .unwrap();

    let final_used = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    assert!(final_used >= used);
    let view = GenericRecordAccount::read(&buf[..final_used]).unwrap();
    let rec = view.items().unwrap().get(0).unwrap().unwrap();
    assert_eq!(
        rec.flags().unwrap(),
        RedTeamFlags {
            active: false,
            tier: 42
        }
    );
    assert_eq!(rec.weights().unwrap(), [30, 40]);
    assert_eq!(rec.label().unwrap(), "updated");
    assert_eq!(view.tail_tag().unwrap(), "tail");
}

#[test]
fn redteam_all_fixed_trailing_bytes_rejected_in_checked_and_unchecked() {
    let mut buf = [0u8; 64];
    let used = AllFixedAccount::init(
        &mut buf,
        AllFixedAccountInit {
            id: 99,
            flags: RedTeamFlags {
                active: true,
                tier: 3,
            },
        },
    )
    .unwrap();
    assert_eq!(used, AllFixedAccount::MIN_ACCOUNT_LEN);

    // Inflate envelope used_len beyond MIN_ACCOUNT_LEN on an all-fixed account.
    buf[8..12].copy_from_slice(&(used + 4).to_le_bytes());

    assert!(AllFixedAccount::read(&buf).is_err());
    assert!(AllFixedAccount::read_unchecked(&buf).is_err());
    assert!(AllFixedAccount::edit(&mut buf, |_| Ok(())).is_err());
    assert!(AllFixedAccount::edit_unchecked(&mut buf, |_| Ok(())).is_err());
}

#[test]
fn redteam_checked_read_catches_inner_corruption_and_unchecked_handles_corrupt_spans() {
    let mut buf = [0u8; 512];
    let used = GenericRecordAccount::init(
        &mut buf,
        GenericRecordAccountInit {
            items: &[],
            status: RedTeamEnumInit::Empty,
            tail_tag: "tail",
        },
    )
    .unwrap() as usize;

    // Corrupt `tail_tag` UTF-8 byte; checked read MUST fail full recursive validation.
    let mut bad_utf8 = buf[..used].to_vec();
    bad_utf8[used - 1] = 0xFF;
    assert!(GenericRecordAccount::read(&bad_utf8).is_err());

    // Corrupt root directory so `status` (var ordinal 1) has an empty 0-byte span right before `tail_tag`.
    // Layout of GenericRecordAccount: 12-byte envelope + 0 fixed bytes + 2 root boundary words (8 bytes):
    // word 0 = end of `items` (4), word 1 = end of `status` (5), `tail_tag` = 5..9.
    // Set word 1 = 4 so `status` span is 4..4 (empty), while byte 4 is 't' (first byte of tail_tag).
    let mut empty_enum = buf;
    let end_items = u32::from_le_bytes(empty_enum[12..16].try_into().unwrap());
    empty_enum[16..20].copy_from_slice(&end_items.to_le_bytes());

    GenericRecordAccount::edit_unchecked(&mut empty_enum, |acct| {
        let status = acct.status_mut();
        assert!(matches!(
            status.tag(),
            Err(Error::Fault {
                kind: ErrorKind::Truncated,
                ..
            })
        ));
        Ok(())
    })
    .unwrap();

    // Corrupt `items` list count word (at byte 20) to u32::MAX; unchecked access must return Err, never panic.
    let mut huge_count = buf;
    huge_count[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
    GenericRecordAccount::edit_unchecked(&mut huge_count, |acct| {
        assert!(acct.items().at_mut(0).is_err());
        assert!(acct
            .items()
            .push(RecordWithFixedGenericInit {
                flags: RedTeamFlags {
                    active: true,
                    tier: 1,
                },
                weights: [0, 0],
                label: "x",
            })
            .is_err());
        Ok(())
    })
    .unwrap();
}

#[blubber::account]
struct BulkOpsAccount {
    nums: List<u64>,
    words: List<Str>,
    scores: Map<u32, u64>,
    labels: Map<u32, Str>,
}

#[test]
fn bulk_fill_and_replace_are_atomic_and_canonical() {
    let mut buf = [0u8; 512];
    let used = BulkOpsAccount::init(
        &mut buf,
        BulkOpsAccountInit {
            nums: &[1, 2, 3, 4],
            words: &["a", "bb"],
            scores: &[(1, 10), (5, 50)],
            labels: &[(2, "two"), (9, "nine")],
        },
    )
    .unwrap() as usize;

    // 1. fill + fill_values + replace (growing and shrinking)
    BulkOpsAccount::edit(&mut buf, |a| {
        a.nums().fixed_mut()?.fill(77);
        a.scores().fixed_mut()?.fill_values(99);
        a.words().replace(&["alpha", "beta", "gamma"])?;
        a.labels()
            .replace(&[(1, "one"), (2, "two"), (3, "three")])?;
        Ok(())
    })
    .unwrap();

    let view = BulkOpsAccount::read(&buf).unwrap();
    assert_eq!(
        view.nums()
            .unwrap()
            .iter()
            .collect::<Result<Vec<_>>>()
            .unwrap(),
        vec![77; 4]
    );
    assert_eq!(
        view.scores()
            .unwrap()
            .iter()
            .collect::<Result<Vec<_>>>()
            .unwrap(),
        vec![(1, 99), (5, 99)]
    );
    assert_eq!(
        view.words()
            .unwrap()
            .iter()
            .collect::<Result<Vec<_>>>()
            .unwrap(),
        vec!["alpha", "beta", "gamma"]
    );
    assert_eq!(
        view.labels()
            .unwrap()
            .iter()
            .collect::<Result<Vec<_>>>()
            .unwrap(),
        vec![(1, "one"), (2, "two"), (3, "three")]
    );

    let after_used = view.used_len() as usize;

    // 2. Unsorted map keys fail with ZERO bytes modified.
    let snapshot = buf;
    let err = BulkOpsAccount::edit(&mut buf, |a| a.labels().replace(&[(5, "five"), (1, "one")]));
    assert!(err.is_err());
    assert_eq!(buf, snapshot);

    // 3. Capacity overflow fails with ZERO bytes modified.
    let mut tight = buf[..after_used].to_vec();
    let tight_snap = tight.clone();
    let err = BulkOpsAccount::edit(&mut tight, |a| {
        a.words().replace(&["this string definitely overflows"])
    });
    assert!(err.is_err());
    assert_eq!(tight, tight_snap);
    assert!(used > 0);

    // 4. O(1) tail-pop on fixed-value map (`pop_last_n`).
    BulkOpsAccount::edit(&mut buf, |a| {
        a.scores().replace(&[(1, 10), (2, 20), (3, 30), (4, 40)])?;
        assert_eq!(a.scores().pop_last_n(2)?, 2);
        assert_eq!(a.scores().pop_last_n(10)?, 2);
        assert_eq!(a.scores().pop_last_n(1)?, 0);
        Ok(())
    })
    .unwrap();
    let view = BulkOpsAccount::read(&buf).unwrap();
    assert!(view.scores().unwrap().is_empty());
}

#[blubber::account]
struct LargeKeyVarMapAccount {
    items: Map<[u8; 256], Str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BadLenKey(u8);

impl blubber::Fixed for BadLenKey {
    const SIZE: u32 = 2;

    fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != 2 || bytes[0] > 1 {
            return Err(ErrorKind::InvalidBool.into());
        }
        Ok(Self(bytes[0]))
    }

    fn encode_into(self, destination: &mut [u8]) {
        destination[0] = self.0;
        destination[1] = 0;
    }
}

impl blubber::MapKey for BadLenKey {
    const KEY_DESCRIPTOR: Option<blubber::identity::WireKey> =
        <u16 as blubber::MapKey>::KEY_DESCRIPTOR;
    const KEY_LAYOUT: blubber_core::KeyLayout = <u16 as blubber::MapKey>::KEY_LAYOUT;
    type KeyBytes = Vec<u8>;

    fn encode_key(self) -> Self::KeyBytes {
        if self.0 == 99 {
            vec![1] // wrong length!
        } else {
            vec![self.0, 0]
        }
    }

    fn decode_key(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != 2 || bytes[0] > 1 {
            return Err(ErrorKind::InvalidBool.into());
        }
        Ok(Self(bytes[0]))
    }
}

#[blubber::account(discriminator = [1, 2, 3, 4, 5, 6, 7, 8])]
struct RestrictedKeyAccount {
    entries: Map<BadLenKey, u64>,
}

#[test]
fn red_team_session_hardening_regressions() {
    // 1. Variable-value map supports keys larger than 128 bytes (e.g. [u8; 256]).
    let mut big_buf = vec![0u8; 2048];
    LargeKeyVarMapAccount::init(&mut big_buf, LargeKeyVarMapAccountInit { items: &[] }).unwrap();
    let k1 = [0x11u8; 256];
    let k2 = [0x22u8; 256];
    LargeKeyVarMapAccount::edit(&mut big_buf, |a| {
        assert!(a.items().insert(k2, "second")?);
        assert!(a.items().insert(k1, "first")?);
        assert!(!a.items().insert(k1, "first-updated")?);
        Ok(())
    })
    .unwrap();
    let view = LargeKeyVarMapAccount::read(&big_buf).unwrap();
    assert_eq!(
        view.items().unwrap().get(&k1).unwrap(),
        Some("first-updated")
    );
    assert_eq!(view.items().unwrap().get(&k2).unwrap(), Some("second"));

    // 2. VarMapMut::upsert / insert / get / contains_key reject wrong-length and invalid
    //    restricted keys BEFORE mutating any bytes (Theorem A).
    let mut rk_buf = vec![0u8; 256];
    RestrictedKeyAccount::init(&mut rk_buf, RestrictedKeyAccountInit { entries: &[] }).unwrap();
    let snap = rk_buf.clone();
    // Wrong-length key in upsert must return Err(InvalidBoundary) without panicking or writing.
    let err = RestrictedKeyAccount::edit(&mut rk_buf, |a| {
        a.entries().upsert(BadLenKey(99), 0, |v| {
            *v = 42;
            Ok(())
        })
    });
    assert_eq!(err.unwrap_err(), ErrorKind::InvalidBoundary.into());
    assert_eq!(rk_buf, snap);
    // Invalid domain key (byte 2 > 1) rejected on empty map lookups and upsert/insert.
    let err = RestrictedKeyAccount::edit(&mut rk_buf, |a| a.entries().contains_key(&BadLenKey(2)));
    assert_eq!(err.unwrap_err(), ErrorKind::InvalidBool.into());
    let err = RestrictedKeyAccount::edit(&mut rk_buf, |a| a.entries().insert(BadLenKey(2), 7));
    assert_eq!(err.unwrap_err(), ErrorKind::InvalidBool.into());
    assert_eq!(rk_buf, snap);
    // Valid key still works cleanly.
    RestrictedKeyAccount::edit(&mut rk_buf, |a| {
        a.entries().upsert(BadLenKey(1), 10, |v| {
            *v += 5;
            Ok(())
        })
    })
    .unwrap();
    assert_eq!(
        RestrictedKeyAccount::read(&rk_buf)
            .unwrap()
            .entries()
            .unwrap()
            .get(&BadLenKey(1))
            .unwrap(),
        Some(15)
    );

    // 3. VarListMut::insert_slice(&[]) still validates header & index bounds.
    let mut bulk = [0u8; 256];
    BulkOpsAccount::init(
        &mut bulk,
        BulkOpsAccountInit {
            nums: &[1, 2],
            words: &[],
            scores: &[],
            labels: &[],
        },
    )
    .unwrap();
    let err = BulkOpsAccount::edit(&mut bulk, |a| a.nums().insert_slice(99, &[]));
    assert_eq!(err.unwrap_err(), ErrorKind::IndexOutOfBounds.into());

    // 4. SliceFixedListMut / SliceFixedMapMut::from_payload rejects base + len > u32::MAX.
    let mut raw = [0u8; 16];
    assert_eq!(
        blubber::session::SliceFixedListMut::<u64>::from_payload(&mut raw, u32::MAX - 4)
            .err()
            .unwrap(),
        ErrorKind::ArithmeticOverflow.into()
    );
    assert_eq!(
        blubber::session::SliceFixedMapMut::<u64, u64>::from_payload(&mut raw, u32::MAX - 4)
            .err()
            .unwrap(),
        ErrorKind::ArithmeticOverflow.into()
    );
}

mod custom_shadow {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
    pub struct Address {
        pub active: bool,
        pub raw: u8,
    }
}

#[blubber::record]
#[cfg(not(target_os = "solana"))]
struct CfgGenericPair<T> {
    first: T,
    second: u64,
}

#[blubber::record]
#[cfg(target_os = "solana")]
struct StrippedGenericPair<T> {
    x: T,
}

#[blubber::account]
struct AccessorAndGenericAccount {
    #[blubber(accessor = "len_val")]
    used_len: u64,
    custom_addr: custom_shadow::Address,
    pair: CfgGenericPair<u32>,
}

#[test]
fn red_team_derive_accessor_shadow_cfg_and_generic_meta() {
    let mut buf = [0u8; 128];
    AccessorAndGenericAccount::init(
        &mut buf,
        AccessorAndGenericAccountInit {
            used_len: 77,
            custom_addr: custom_shadow::Address {
                active: true,
                raw: 9,
            },
            pair: CfgGenericPairInit {
                first: 11,
                second: 22,
            },
        },
    )
    .unwrap();
    AccessorAndGenericAccount::edit(&mut buf, |a| {
        assert_eq!(a.len_val(), 77);
        a.set_len_val(88);
        assert_eq!(
            a.custom_addr()?,
            custom_shadow::Address {
                active: true,
                raw: 9
            }
        );
        a.set_custom_addr(custom_shadow::Address {
            active: false,
            raw: 5,
        })?;
        Ok(())
    })
    .unwrap();
    let v = AccessorAndGenericAccount::read(&buf).unwrap();
    assert_eq!(v.len_val(), 88);
    assert_eq!(
        v.custom_addr().unwrap(),
        custom_shadow::Address {
            active: false,
            raw: 5
        }
    );
    assert_eq!(v.pair().unwrap().first().unwrap(), 11);
    assert_eq!(v.pair().unwrap().second().unwrap(), 22);

    // Generic record inside an account now exports cleanly to blubber-schema.json!
    let json = blubber::meta::export_schema_json(&[AccessorAndGenericAccount::META]).unwrap();
    assert!(
        json.contains("\"CfgGenericPair\""),
        "expected generic record in IR: {json}"
    );

    // Distinct instantiations of the same generic record disambiguate cleanly (CfgGenericPair & CfgGenericPair2).
    #[blubber::account]
    struct TwoGenericInstantiations {
        a: CfgGenericPair<u32>,
        b: CfgGenericPair<u64>,
    }
    let multi_json = blubber::meta::export_schema_json(&[TwoGenericInstantiations::META]).unwrap();
    assert!(
        multi_json.contains("\"CfgGenericPair\"") && multi_json.contains("\"CfgGenericPair2\""),
        "expected disambiguated generic records in IR: {multi_json}"
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
enum PaddedEvent {
    Small(u8) = 1,
    Big(u64) = 2,
}

#[blubber::schema]
#[repr(u8)]
enum VarEnum {
    Empty = 0,
    Label(Str) = 1,
    Row { id: u64, note: Str } = 2,
}

#[blubber::account]
struct VariantGuardAccount {
    padded: List<PaddedEvent>,
    var_state: VarEnum,
    maybe: Option<u32>,
    nums: List<u32>,
    table: Map<u16, u32>,
    indexed_list: List<Str>,
    indexed_map: Map<u16, Str>,
}

#[blubber::account]
struct PureFixedAccount {
    a: u64,
    b: u32,
}

#[blubber::account]
struct HugeKeyVarMapAccount {
    entries: Map<[u8; 32764], Str>,
}

mod hygiene_shadow_test {
    #![allow(dead_code, non_snake_case, non_upper_case_globals, unused_imports)]
    trait Clone {}
    trait Copy {}
    fn Ok<T>(x: T) -> T {
        x
    }
    const i: usize = 0;
    const acc: usize = 0;
    const out: usize = 0;
    const sizes: usize = 0;
    const total: usize = 0;
    const ord: usize = 0;
    const session: usize = 0;

    #[blubber::record]
    pub struct HygieneRec {
        pub count: u64,
        pub label: blubber::Str,
    }

    #[blubber::account]
    pub struct HygieneAcc {
        pub id: u64,
        pub rec: HygieneRec,
        pub tags: blubber::List<blubber::Str>,
    }
}

#[test]
fn strict_r1_variant_projection_fixed_slot_guard_and_theorem_a() {
    let mut buf = [0u8; 512];
    VariantGuardAccount::init(
        &mut buf,
        VariantGuardAccountInit {
            padded: &[PaddedEvent::Small(42)],
            var_state: VarEnumInit::Row {
                id: 7,
                note: "hello",
            },
            maybe: Some(9),
            nums: &[10, 20],
            table: &[(1, 100), (2, 200)],
            indexed_list: &["a", "b"],
            indexed_map: &[(1, "x"), (2, "y")],
        },
    )
    .unwrap();

    // 1. Fixed padded enum inside List<PaddedEvent> MUST reject into_variant_payload/record
    //    (cannot splice a fixed-stride slot!) while in-place set() works cleanly.
    let before = buf;
    VariantGuardAccount::edit(&mut buf, |a| {
        assert_eq!(
            a.padded().at_mut(0)?.into_variant_payload::<u8>(1).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            a.padded().at_mut(0)?.into_variant_record(1, 1, 0).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        // Valid in-place fixed update preserves list stride
        a.padded().at_mut(0)?.set(PaddedEvent::Big(999))?;
        Ok(())
    })
    .unwrap();
    assert_ne!(buf, before);
    let view = VariantGuardAccount::read(&buf).unwrap();
    assert_eq!(
        view.padded().unwrap().get(0).unwrap(),
        Some(PaddedEvent::Big(999))
    );

    // 2. Variable enum validates variant payload/record shape strictly.
    VariantGuardAccount::edit(&mut buf, |a| {
        // Wrong tag
        assert_eq!(
            a.var_state_mut().into_variant_payload::<Str>(1).err(),
            Some(ErrorKind::WrongVariant.into())
        );
        // Wrong record shape (fixed_len / var_count mismatch)
        assert_eq!(
            a.var_state_mut().into_variant_record(2, 4, 1).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        assert_eq!(
            a.var_state_mut().into_variant_record(2, 8, 2).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        // Correct record projection succeeds and edits note + id!
        let mut rec = a.var_state_mut().into_variant_record(2, 8, 1)?;
        assert_eq!(rec.read_fixed::<u64>(0)?, 7);
        rec.write_fixed::<u64>(0, 8)?;
        rec.var_str(0)?.set("updated")?;
        Ok(())
    })
    .unwrap();

    VariantGuardAccount::edit(&mut buf, |a| {
        a.set_var_state(VarEnumInit::Label("tag1"))?;
        // Wrong payload type on Label(Str)
        assert_eq!(
            a.var_state_mut().into_variant_payload::<u64>(1).err(),
            Some(ErrorKind::InvalidSchema.into())
        );
        // Correct payload type succeeds
        a.var_state_mut()
            .into_variant_payload::<Str>(1)?
            .set("ok")?;
        // Unit variant rejects payload projection with MissingValue
        a.set_var_state(VarEnumInit::Empty)?;
        assert_eq!(
            a.var_state_mut().into_variant_payload::<u8>(0).err(),
            Some(ErrorKind::MissingValue.into())
        );
        Ok(())
    })
    .unwrap();
    assert!(VariantGuardAccount::read(&buf).is_ok());

    // 3. PureFixedAccount validate_account_bytes checks exact MIN_ACCOUNT_LEN & Truncated @ 0.
    assert_eq!(
        blubber::session::validate_account_bytes::<PureFixedAccount>(&[0u8; 5]),
        Err(blubber::Error::new(ErrorKind::Truncated, 0))
    );
    let mut fixed_buf = [0u8; 64];
    let used = PureFixedAccount::init(&mut fixed_buf, PureFixedAccountInit { a: 1, b: 2 }).unwrap();
    fixed_buf[8..12].copy_from_slice(&(used + 4).to_le_bytes());
    assert_eq!(
        blubber::session::validate_account_bytes::<PureFixedAccount>(&fixed_buf),
        Err(blubber::Error::new(ErrorKind::UsedLength, 8))
    );

    // 4. VarMapMut::entry_or_insert Theorem A rollback when stride > AncestorRun::STRIDE_MASK.
    let mut huge = vec![0u8; 40_000];
    HugeKeyVarMapAccount::init(&mut huge, HugeKeyVarMapAccountInit { entries: &[] }).unwrap();
    let snap = huge.clone();
    let err = HugeKeyVarMapAccount::edit(&mut huge, |a| {
        let _ = a.entries().entry_or_insert([1u8; 32764], "hello")?;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err, ErrorKind::InvalidSchema.into());
    assert_eq!(
        huge, snap,
        "Theorem A violated: entry_or_insert mutated bytes before failing"
    );

    // 5. VarOptionMut::is_some matches get() InvalidBoundary @ span.start + 1 on [0, extra].
    let mut opt_buf = buf;
    // Corrupt maybe (var_ord 2) to have tag 0 with 4 trailing bytes (existing Some(9) has 5 bytes).
    VariantGuardAccount::edit_unchecked(&mut opt_buf, |a| {
        // First read var_ord 2 offset by zeroing tag byte of Some(9) -> [0, 9, 0, 0, 0].
        assert!(a.maybe().is_some()?);
        Ok(())
    })
    .unwrap();
    // Locate the maybe field (var_ord 2): dir has 6 u32 words at offset 12..36.
    let end1 = u32::from_le_bytes(opt_buf[16..20].try_into().unwrap()) as usize;
    let maybe_off = 12 + 6 * 4 + end1;
    assert_eq!(opt_buf[maybe_off], 1);
    opt_buf[maybe_off] = 0; // Now [0, 9, 0, 0, 0]
    VariantGuardAccount::edit_unchecked(&mut opt_buf, |a| {
        let e1 = a.maybe().is_some().unwrap_err();
        let e2 = a.maybe().get().unwrap_err();
        assert_eq!(
            e1,
            blubber::Error::new(ErrorKind::InvalidBoundary, (maybe_off + 1) as u32)
        );
        assert_eq!(e1, e2);
        Ok(())
    })
    .unwrap();

    // 6. Hygiene test with shadowed Clone/Copy/Ok/i/acc/session actually runs!
    let mut hbuf = [0u8; 128];
    hygiene_shadow_test::HygieneAcc::init(
        &mut hbuf,
        hygiene_shadow_test::HygieneAccInit {
            id: 5,
            rec: hygiene_shadow_test::HygieneRecInit {
                count: 1,
                label: "hi",
            },
            tags: &["t"],
        },
    )
    .unwrap();
    let hv = hygiene_shadow_test::HygieneAcc::read(&hbuf).unwrap();
    assert_eq!(hv.id(), 5);
}

#[blubber::account]
struct BatchMapAccount {
    head_tag: u32,
    orders: Map<u64, u64>,
    tail_note: Str,
}

#[test]
fn strict_r2_map_remove_sorted_extend_sorted_and_remove_if() {
    let mut buf = [0u8; 2048];
    let init_orders: [(u64, u64); 10] = [
        (10, 100),
        (20, 200),
        (30, 300),
        (40, 400),
        (50, 500),
        (60, 600),
        (70, 700),
        (80, 800),
        (90, 900),
        (100, 1000),
    ];
    BatchMapAccount::init(
        &mut buf,
        BatchMapAccountInit {
            head_tag: 42,
            orders: &init_orders,
            tail_note: "sibling-after-map",
        },
    )
    .unwrap();

    // 1. remove_if: predicate false or Err leaves map untouched; true removes in 1 search.
    let snap = buf;
    BatchMapAccount::edit(&mut buf, |a| {
        assert_eq!(a.orders().remove_if(&999, |_| Ok(true))?, None);
        assert_eq!(a.orders().remove_if(&30, |&v| Ok(v == 999))?, None);
        assert_eq!(
            a.orders()
                .remove_if(&30, |_| Err(ErrorKind::Unauthorized.into()))
                .err(),
            Some(ErrorKind::Unauthorized.into())
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(buf, snap);

    BatchMapAccount::edit(&mut buf, |a| {
        assert_eq!(a.orders().remove_if(&30, |&v| Ok(v == 300))?, Some(300));
        Ok(())
    })
    .unwrap();
    let v = BatchMapAccount::read(&buf).unwrap();
    assert_eq!(v.orders().unwrap().len(), 9);
    assert_eq!(v.orders().unwrap().get(&30).unwrap(), None);
    assert_eq!(v.tail_note().unwrap(), "sibling-after-map");

    // 2. remove_sorted: rejects duplicate / unsorted input with zero writes, compacts non-tail map cleanly.
    let snap2 = buf;
    BatchMapAccount::edit(&mut buf, |a| {
        assert_eq!(
            a.orders().remove_sorted(&[20, 20]).err(),
            Some(ErrorKind::DuplicateKey.into())
        );
        assert_eq!(
            a.orders().remove_sorted(&[50, 20]).err(),
            Some(ErrorKind::UnsortedKeys.into())
        );
        assert_eq!(a.orders().remove_sorted(&[])?, 0);
        assert_eq!(a.orders().remove_sorted(&[5, 35, 999])?, 0);
        Ok(())
    })
    .unwrap();
    assert_eq!(buf, snap2);

    BatchMapAccount::edit(&mut buf, |a| {
        // Remove front, middle, absent, and tail entries in one single pass!
        let removed = a.orders().remove_sorted(&[10, 40, 45, 70, 100])?;
        assert_eq!(removed, 4);
        Ok(())
    })
    .unwrap();
    let v = BatchMapAccount::read(&buf).unwrap();
    let remaining: Vec<(u64, u64)> = v
        .orders()
        .unwrap()
        .iter()
        .collect::<Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        remaining,
        vec![(20, 200), (50, 500), (60, 600), (80, 800), (90, 900)]
    );
    assert_eq!(v.tail_note().unwrap(), "sibling-after-map");

    // 3. extend_sorted: rejects unsorted/duplicate/capacity with zero writes, merges front/mid/back/existing in 1 pass!
    let snap3 = buf;
    BatchMapAccount::edit(&mut buf, |a| {
        assert_eq!(
            a.orders().extend_sorted(&[(5, 1), (5, 2)]).err(),
            Some(ErrorKind::DuplicateKey.into())
        );
        assert_eq!(
            a.orders().extend_sorted(&[(25, 1), (15, 2)]).err(),
            Some(ErrorKind::UnsortedKeys.into())
        );
        assert_eq!(a.orders().extend_sorted(&[])?, 0);
        assert_eq!(a.orders().extend_sorted(&[(20, 999), (80, 999)])?, 0);
        Ok(())
    })
    .unwrap();
    assert_eq!(buf, snap3);

    BatchMapAccount::edit(&mut buf, |a| {
        let inserted = a.orders().extend_sorted(&[
            (5, 50),
            (20, 9999), // existing: left untouched!
            (35, 350),
            (55, 550),
            (110, 1100),
        ])?;
        assert_eq!(inserted, 4);
        Ok(())
    })
    .unwrap();
    let v = BatchMapAccount::read(&buf).unwrap();
    let merged: Vec<(u64, u64)> = v
        .orders()
        .unwrap()
        .iter()
        .collect::<Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        merged,
        vec![
            (5, 50),
            (20, 200),
            (35, 350),
            (50, 500),
            (55, 550),
            (60, 600),
            (80, 800),
            (90, 900),
            (110, 1100),
        ]
    );
    assert_eq!(v.tail_note().unwrap(), "sibling-after-map");

    // 4. Capacity overflow Theorem A on extend_sorted (tight buffer, zero writes on Err).
    let used = v.used_len() as usize;
    let mut tight = buf[..used + 16].to_vec(); // room for 1 entry (16B), not 2 (32B)
    let tight_snap = tight.clone();
    let cap_err = BatchMapAccount::edit(&mut tight, |a| {
        let _ = a.orders().extend_sorted(&[(1, 1), (2, 2)])?;
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(
        cap_err,
        blubber::Error::Fault {
            kind: ErrorKind::Capacity,
            ..
        }
    ));
    assert_eq!(tight, tight_snap);

    // 5. Removing every entry via remove_sorted clears cleanly while preserving sibling tail_note.
    BatchMapAccount::edit(&mut buf, |a| {
        let removed = a
            .orders()
            .remove_sorted(&[5, 20, 35, 50, 55, 60, 80, 90, 110])?;
        assert_eq!(removed, 9);
        Ok(())
    })
    .unwrap();
    let v = BatchMapAccount::read(&buf).unwrap();
    assert!(v.orders().unwrap().is_empty());
    assert_eq!(v.tail_note().unwrap(), "sibling-after-map");
}

#[test]
fn strict_r3_surface_coverage_disjoint_by_index_cell_mutators() {
    // 1. SliceFixedMapMut::get_disjoint_by_index_mut (valid, OOB, duplicate, Theorem A)
    let mut buf = [0u8; 256];
    BatchMapAccount::init(
        &mut buf,
        BatchMapAccountInit {
            head_tag: 1,
            orders: &[(10, 100), (20, 200), (30, 300)],
            tail_note: "keep",
        },
    )
    .unwrap();
    let snap = buf;
    BatchMapAccount::edit(&mut buf, |a| {
        let mut fm = a.orders().fixed_mut()?;
        assert_eq!(
            fm.get_disjoint_by_index_mut([0, 3]).err(),
            Some(ErrorKind::IndexOutOfBounds.into())
        );
        assert_eq!(
            fm.get_disjoint_by_index_mut([1, 1]).err(),
            Some(ErrorKind::DuplicateIndex.into())
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(buf, snap);

    BatchMapAccount::edit(&mut buf, |a| {
        let mut fm = a.orders().fixed_mut()?;
        let [mut c0, mut c2] = fm.get_disjoint_by_index_mut([0, 2])?;
        // FixedCell::get_unconstrained + try_update (Err rollback + Ok writeback)
        assert_eq!(c0.get_unconstrained(), 100);
        let rollback: Result<()> = c0.try_update(|v| {
            *v = 9999;
            Err(ErrorKind::Unauthorized.into())
        });
        assert_eq!(rollback.unwrap_err(), ErrorKind::Unauthorized.into());
        assert_eq!(c0.get_unconstrained(), 100);
        let prev = c0.try_update(|v| {
            let old = *v;
            *v += 50;
            Ok(old)
        })?;
        assert_eq!(prev, 100);
        c2.set(c2.get_unconstrained() + 75);
        Ok(())
    })
    .unwrap();
    let v = BatchMapAccount::read(&buf).unwrap();
    assert_eq!(v.orders().unwrap().get(&10).unwrap(), Some(150));
    assert_eq!(v.orders().unwrap().get(&20).unwrap(), Some(200));
    assert_eq!(v.orders().unwrap().get(&30).unwrap(), Some(375));
    assert_eq!(v.tail_note().unwrap(), "keep");

    // 2. VarListMut::{pop, clear, truncate} on indexed List<Str>, VarStrMut::{clear, truncate}
    //    (including invalid UTF-8 char boundary), VarMapMut::{entry_or_insert, clear, for_each_mut},
    //    and VarOptionMut::set_none.
    let mut bulk = [0u8; 512];
    BulkOpsAccount::init(
        &mut bulk,
        BulkOpsAccountInit {
            nums: &[1, 2, 3],
            words: &["alpha", "beta", "gamma"],
            scores: &[(1, 10), (2, 20)],
            labels: &[(1, "one")],
        },
    )
    .unwrap();
    BulkOpsAccount::edit(&mut bulk, |a| {
        assert_eq!(a.words().pop()?, Some(()));
        assert_eq!(a.words().len()?, 2);
        a.words().truncate(10)?; // no-op when >= len
        assert_eq!(a.words().len()?, 2);
        a.words().truncate(1)?;
        assert_eq!(a.words().len()?, 1);
        a.words().clear()?;
        assert_eq!(a.words().len()?, 0);
        assert_eq!(a.words().pop()?, None);

        // VarMapMut::for_each_mut + clear
        a.scores().for_each_mut(|_k, mut cell| {
            let cur = cell.get_unconstrained();
            cell.set(cur * 2);
            Ok(())
        })?;
        assert_eq!(a.scores().get(&1)?, Some(20));
        assert_eq!(a.scores().get(&2)?, Some(40));
        a.scores().clear()?;
        assert!(a.scores().is_empty()?);

        // VarMapMut::entry_or_insert + VarStrMut::truncate (UTF-8 boundary error) + clear
        a.labels().entry_or_insert(2, "héllo")?.append("!")?;
        let bad_utf8 = a.labels().at_mut(&2)?.truncate(2); // inside 2-byte 'é' (bytes 1..3)
        assert!(matches!(
            bad_utf8,
            Err(blubber::Error::Fault {
                kind: ErrorKind::Utf8Boundary,
                ..
            })
        ));
        assert_eq!(a.labels().at_mut(&2)?.as_str()?, "héllo!");
        a.labels().at_mut(&2)?.truncate(3)?; // exact char boundary after 'é'
        assert_eq!(a.labels().at_mut(&2)?.as_str()?, "hé");
        a.labels().at_mut(&2)?.clear()?;
        assert_eq!(a.labels().at_mut(&2)?.as_str()?, "");
        a.labels().clear()?;
        assert!(a.labels().is_empty()?);
        Ok(())
    })
    .unwrap();

    // 3. VarOptionMut::set_none (both Some -> None and None -> None)
    let mut opt_buf = [0u8; 256];
    let _ = OptionStrAccount::init(&mut opt_buf, OptionStrAccountInit { opt: Some("hi") }).unwrap();
    OptionStrAccount::edit(&mut opt_buf, |a| {
        assert!(a.opt().is_some()?);
        a.opt().set_none()?;
        assert!(!a.opt().is_some()?);
        a.opt().set_none()?; // idempotent no-op
        assert!(!a.opt().is_some()?);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        OptionStrAccount::read(&opt_buf).unwrap().opt().unwrap(),
        None
    );
}

#[blubber::account]
struct OptionStrAccount {
    opt: Option<Str>,
}

#[blubber::account]
struct EnvelopeOffsetAccount {
    pad: u32,            // offset 0..4 (FIXED = 5, ENVELOPE_LEN = 12)
    flag: bool,          // offset 4..5 -> account byte 16 (ENVELOPE_LEN + 4 = 16; != 12*4, != 12-4)
    first: Str,          // var ord 0 (dir0 at var[0..4], payload at var[4..])
    second: Str,         // var ord 1 (payload at var[4 + len(first)..])
    custom: Option<Str>, // var ord 2 -> exercises AccountBuf::read_var_field via custom()
}

#[test]
fn envelope_mutation_kill_exact_offsets_spare_and_validate() {
    // 1. AccountViewBuf & AccountBuf spare_len, validate_with (Ok + Err), read_fixed (Ok + exact Err offset),
    //    var_field_slice & read_var_field (Ok + exact Err offset with non-zero FIXED and span.start).
    let mut buf = [0u8; 128];
    let used = EnvelopeOffsetAccount::init(
        &mut buf,
        EnvelopeOffsetAccountInit {
            pad: 99,
            flag: true,
            first: "ab",
            second: "xyz",
            custom: Some("ok"),
        },
    )
    .unwrap() as usize;
    // Account layout: envelope(12) + fixed(5) + var_dir(8) + "ab"(2) + "xyz"(3) + Some("ok")(3) = 33 B.
    assert_eq!(used, 33);

    // Valid AccountViewBuf::validate & AccountBuf::{spare_len, validate, read_fixed, read_var_field}
    let v_ok = EnvelopeOffsetAccount::read_unchecked(&buf).unwrap();
    assert!(v_ok.validate().is_ok());
    assert_eq!(v_ok.flag(), Ok(true));
    assert_eq!(v_ok.second(), Ok("xyz"));

    EnvelopeOffsetAccount::edit_unchecked(&mut buf, |a| {
        assert_eq!(a.spare_len(), 128 - 33);
        assert!(a.validate().is_ok());
        assert_eq!(a.flag(), Ok(true));
        assert_eq!(a.second().as_str(), Ok("xyz"));
        assert_eq!(a.custom().get(), Ok(Some("ok")));
        Ok(())
    })
    .unwrap();
    // Direct AccountBuf::read_var_field on var ord 1 (non-zero span.start = 10)
    let ab_ok =
        blubber::session::AccountBuf::<5>::open_unchecked::<EnvelopeOffsetAccount>(&mut buf)
            .unwrap();
    assert_eq!(ab_ok.read_var_field::<Str>(1, 3), Ok("xyz"));

    // Corrupt constrained fixed bool at account offset 12 + 4 = 16 -> exact offset check!
    let mut bad_flag = buf;
    bad_flag[16] = 2;
    let vf = EnvelopeOffsetAccount::read_unchecked(&bad_flag).unwrap();
    assert_eq!(
        vf.flag(),
        Err(blubber::Error::Fault {
            kind: ErrorKind::InvalidBool,
            offset: 16,
        })
    );
    assert!(vf.validate().is_err());

    EnvelopeOffsetAccount::edit_unchecked(&mut bad_flag, |a| {
        assert_eq!(
            a.flag(),
            Err(blubber::Error::Fault {
                kind: ErrorKind::InvalidBool,
                offset: 16,
            })
        );
        assert!(a.validate().is_err());
        Ok(())
    })
    .unwrap();

    // Corrupt second Str at byte 1 of "xyz": account offset = 12 (env) + 5 (fixed) + 8 (dir) + 2 ("ab") + 1 = 28!
    let mut bad_str = buf;
    bad_str[28] = 0xff;
    let vs = EnvelopeOffsetAccount::read_unchecked(&bad_str).unwrap();
    assert_eq!(
        vs.second(),
        Err(blubber::Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            offset: 28,
        })
    );
    assert!(vs.validate().is_err());

    let ab_bad =
        blubber::session::AccountBuf::<5>::open_unchecked::<EnvelopeOffsetAccount>(&mut bad_str)
            .unwrap();
    assert_eq!(
        ab_bad.read_var_field::<Str>(1, 3),
        Err(blubber::Error::Fault {
            kind: ErrorKind::InvalidUtf8,
            offset: 28,
        })
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Fixed)]
#[repr(u8)]
enum CompatEnumA {
    A(u8) = 0,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Fixed)]
#[repr(u8)]
enum CompatEnumB {
    B(u8) = 99,
}

#[blubber::schema]
#[repr(u8)]
enum OuterEnumCompat {
    Wrap(FixedOption<CompatEnumA>) = 1,
}

#[blubber::account]
struct EnumCompatAccount {
    val: OuterEnumCompat,
}

#[blubber::schema]
struct R4Pair<T: Schema> {
    x: T,
}

#[blubber::account]
struct R4OwnerA {
    p1: R4Pair<u32>,
    p2: R4Pair<u64>,
}

#[blubber::account]
struct R4Pair2 {
    v: u8,
}

#[test]
fn strict_r4_batch_search_divergence_enum_compat_and_meta_disambig() {
    // 1. VarMapMut::remove_sorted on unsorted corrupt buffer via edit_unchecked must not diverge
    //    between Preflight 2 and Pass 2 (count * stride must remain exact).
    let mut buf = [0u8; 256];
    BatchMapAccount::init(
        &mut buf,
        BatchMapAccountInit {
            head_tag: 1,
            orders: &[
                (1, 10),
                (2, 20),
                (3, 30),
                (4, 40),
                (5, 50),
                (6, 60),
                (7, 70),
            ],
            tail_note: "tail",
        },
    )
    .unwrap();
    // Overwrite map keys in-place to unsorted [1, 2, 3, 9, 5, 20, 10] (BE u64 keys).
    // Account layout: env(12) + fixed(4) + dir0(4) + count(4) = offset 24 for entry 0 key.
    let unsorted_keys: [u64; 7] = [1, 2, 3, 9, 5, 20, 10];
    for (i, k) in unsorted_keys.iter().enumerate() {
        let at = 24 + i * 16;
        buf[at..at + 8].copy_from_slice(&k.to_be_bytes());
    }
    BatchMapAccount::edit_unchecked(&mut buf, |a| {
        let removed = a.orders().remove_sorted(&[1, 3, 7, 20])?;
        // Preflight 2 and Pass 2 agree on the exact removed count, so map byte extent == 4 + count * 16!
        assert_eq!(a.orders().len()?, 7 - removed as u32);
        // Verify subsequent len/get does not observe InvalidBoundary extent mismatch.
        assert_eq!(a.orders().get(&2)?, Some(20));
        Ok(())
    })
    .unwrap();

    // 2. VarMapMut::extend_sorted on unsorted corrupt RestrictedKey buffer via edit_unchecked
    //    must fail in Preflight 2 BEFORE splice_reserve mutates any bytes (Theorem A!).
    let mut rk = [0u8; 256];
    RestrictedKeyAccount::init(
        &mut rk,
        RestrictedKeyAccountInit {
            entries: &[(BadLenKey(0), 1), (BadLenKey(1), 2)],
        },
    )
    .unwrap();
    // Synthesize 7 entries with unsorted/corrupt key byte at index 1 (`[1, 2, 1, 1, 1, 1, 1]`).
    // Account layout: env(12) + count=7(4) + 7 * 10B entries (2B key + 8B val) = 86 B.
    let used_rk = 86u32;
    rk[8..12].copy_from_slice(&used_rk.to_le_bytes());
    rk[12..16].copy_from_slice(&7u32.to_le_bytes());
    let corrupt_k: [u8; 7] = [1, 2, 1, 1, 1, 1, 1];
    for (i, &kb) in corrupt_k.iter().enumerate() {
        let at = 16 + i * 10;
        rk[at] = kb;
        rk[at + 1] = 0;
        rk[at + 2..at + 10].copy_from_slice(&(i as u64).to_le_bytes());
    }
    let rk_snap = rk;
    let err = RestrictedKeyAccount::edit_unchecked(&mut rk, |a| {
        a.entries()
            .extend_sorted(&[(BadLenKey(0), 10), (BadLenKey(1), 20)])
    })
    .unwrap_err();
    assert!(matches!(
        err,
        blubber::Error::Fault {
            kind: ErrorKind::InvalidBool,
            ..
        }
    ));
    assert_eq!(
        rk, rk_snap,
        "Theorem A violated on extend_sorted corrupt buffer"
    );

    // 3. VarValueMut::into_variant_payload rejects incompatible nested Enum (different tag/layout)
    //    even when both have identical is_fixed()!
    let mut eb = [0u8; 64];
    EnumCompatAccount::init(
        &mut eb,
        EnumCompatAccountInit {
            val: OuterEnumCompatInit::Wrap(FixedOption::some(CompatEnumA::A(5))),
        },
    )
    .unwrap();
    let eb_snap = eb;
    let err = EnumCompatAccount::edit(&mut eb, |a| {
        a.val_mut()
            .into_variant_payload::<FixedOption<CompatEnumB>>(1)
            .map(|_| ())
    })
    .unwrap_err();
    assert_eq!(err, ErrorKind::InvalidSchema.into());
    assert_eq!(eb, eb_snap);

    // 4. export_schema_json disambiguation skips conflicting account export names (`R4Pair2` -> `R4Pair3`).
    #[cfg(feature = "alloc")]
    {
        let json = blubber::meta::export_schema_json(&[R4OwnerA::META, R4Pair2::META]).unwrap();
        assert!(json.contains("\"name\": \"R4Pair\""));
        assert!(json.contains("\"name\": \"R4Pair3\""));
    }
}

#[blubber::record]
struct R5FixedOnly {
    a: u32,
    b: u16,
}

#[blubber::account]
struct R5RebaseAccount {
    tag_id: u64,
    first: Str,
    second: Str,
    fmap: Map<u32, u64>,
    imap: Map<u32, Str>,
    ilist: List<Str>,
    opt: Option<u64>,
    nested: Option<R5FixedOnly>,
}

#[blubber::record]
struct R5GenericFixed<T: blubber::Fixed> {
    head: u16,
    mid: T,
    tail: u8,
}

#[test]
fn round5_account_relative_rebasing_and_trailing_garbage_hardening() {
    let mut buf = [0u8; 512];
    let used = R5RebaseAccount::init(
        &mut buf,
        R5RebaseAccountInit {
            tag_id: 7,
            first: "ab",
            second: "cd",
            fmap: &[(1, 10), (2, 20)],
            imap: &[(1, "x"), (2, "y")],
            ilist: &["m"],
            opt: Some(99),
            nested: Some(R5FixedOnlyInit { a: 10, b: 20 }),
        },
    )
    .unwrap();
    // Envelope (12) + tag_id (8) = fixed_base 20.
    // 7 variable fields => 6 dir words (24 B) at account offsets 20..44; payload starts at 44.
    let fixed_base = 20u32;
    let payload_start = 44u32;

    // 1a. Header rejects used_len shorter than min_len (fixed_base + root dir) with UsedLength @ 8.
    let mut trunc = buf;
    let short_used = fixed_base + 8; // only 8 bytes of the 24-byte root var directory
    trunc[8..12].copy_from_slice(&short_used.to_le_bytes());
    let err_r = R5RebaseAccount::read_unchecked(&trunc[..short_used as usize])
        .err()
        .unwrap();
    assert_eq!(err_r, Error::new(ErrorKind::UsedLength, 8));
    let err_e = R5RebaseAccount::edit_unchecked(&mut trunc, |a| a.first().as_str().map(|_| ()))
        .unwrap_err();
    assert_eq!(err_e, Error::new(ErrorKind::UsedLength, 8));

    // 1b. dir_entry_span corrupt dir[0] (> payload_len) blames account-relative dir[0] (fixed_base + 0),
    //     even when accessing ord == 1 (second) or the elided last slot.
    let mut bad_dir0 = buf;
    bad_dir0[fixed_base as usize..fixed_base as usize + 4].copy_from_slice(&9_999u32.to_le_bytes());
    let err_d0_read = R5RebaseAccount::read_unchecked(&bad_dir0[..used as usize])
        .unwrap()
        .second()
        .unwrap_err();
    assert_eq!(
        err_d0_read,
        Error::new(ErrorKind::InvalidBoundary, fixed_base)
    );
    let err_d0_edit =
        R5RebaseAccount::edit_unchecked(&mut bad_dir0, |a| a.second().as_str().map(|_| ()))
            .unwrap_err();
    assert_eq!(
        err_d0_edit,
        Error::new(ErrorKind::InvalidBoundary, fixed_base)
    );

    // 2a. VarSlice::splice_* preserves Capacity offset as required total account used_len (not double-rebased!).
    let mut tiny = [0u8; 96];
    let tiny_used = R5RebaseAccount::init(
        &mut tiny,
        R5RebaseAccountInit {
            tag_id: 7,
            first: "ab",
            second: "cd",
            fmap: &[],
            imap: &[],
            ilist: &[],
            opt: None,
            nested: None,
        },
    )
    .unwrap();
    let cap_err = R5RebaseAccount::edit(&mut tiny, |a| {
        a.first()
            .set("012345678901234567890123456789012345678901234567890123456789")
    })
    .unwrap_err();
    assert_eq!(cap_err, Error::new(ErrorKind::Capacity, tiny_used - 2 + 60));

    // 2b. Non-Capacity splice error (corrupt later sibling dir entry dir[2]) rebases to account offset fixed_base + 8.
    let mut bad_sib = buf;
    bad_sib[(fixed_base + 8) as usize..(fixed_base + 12) as usize]
        .copy_from_slice(&9_999u32.to_le_bytes());
    let err_sib =
        R5RebaseAccount::edit_unchecked(&mut bad_sib, |a| a.first().set("hello")).unwrap_err();
    assert_eq!(
        err_sib,
        Error::new(ErrorKind::InvalidBoundary, fixed_base + 8)
    );

    // 3. preflight_ancestor_runs in remove_sorted rebases corrupt ancestor dir[3] to fixed_base + 12.
    let mut bad_anc = buf;
    bad_anc[(fixed_base + 12) as usize..(fixed_base + 16) as usize]
        .copy_from_slice(&9_999u32.to_le_bytes());
    let err_anc =
        R5RebaseAccount::edit_unchecked(&mut bad_anc, |a| a.fmap().remove_sorted(&[1]).map(|_| ()))
            .unwrap_err();
    assert_eq!(
        err_anc,
        Error::new(ErrorKind::InvalidBoundary, fixed_base + 12)
    );

    // 4. indexed_map_val_span rejects trailing garbage after final map entry (last end != payload_len).
    let mut bad_map_tail = buf;
    // dir[2] ends `fmap` (= start of `imap` relative to payload_start 44).
    let imap_rel = u32::from_le_bytes(bad_map_tail[28..32].try_into().unwrap());
    let imap_off = (payload_start + imap_rel) as usize;
    // imap layout: count=2 (4 B), entry0: key(4)+end(4)=8 B, entry1: key(4)+end(4)=8 B, payload "xy" (2 B).
    // Shrink entry1's stored end from 2 to 1 -> leaves 1 byte of trailing garbage!
    let entry1_end_off = imap_off + 4 + 8 + 4;
    assert_eq!(
        u32::from_le_bytes(
            bad_map_tail[entry1_end_off..entry1_end_off + 4]
                .try_into()
                .unwrap()
        ),
        2
    );
    bad_map_tail[entry1_end_off..entry1_end_off + 4].copy_from_slice(&1u32.to_le_bytes());
    let err_mt =
        R5RebaseAccount::edit_unchecked(&mut bad_map_tail, |a| a.imap().get(&2).map(|_| ()))
            .unwrap_err();
    assert_eq!(
        err_mt,
        Error::new(ErrorKind::InvalidBoundary, entry1_end_off as u32)
    );

    // 5. VarListMut::clear and VarMapMut::clear reject count == 0 with trailing garbage bytes.
    let mut bad_list_clear = buf;
    let ilist_rel = u32::from_le_bytes(bad_list_clear[32..36].try_into().unwrap());
    let ilist_off = (payload_start + ilist_rel) as usize;
    bad_list_clear[ilist_off..ilist_off + 4].copy_from_slice(&0u32.to_le_bytes());
    let err_lc =
        R5RebaseAccount::edit_unchecked(&mut bad_list_clear, |a| a.ilist().clear()).unwrap_err();
    assert_eq!(
        err_lc,
        Error::new(ErrorKind::InvalidBoundary, ilist_off as u32)
    );

    let mut bad_map_clear = buf;
    bad_map_clear[imap_off..imap_off + 4].copy_from_slice(&0u32.to_le_bytes());
    let err_mc =
        R5RebaseAccount::edit_unchecked(&mut bad_map_clear, |a| a.imap().clear()).unwrap_err();
    assert_eq!(
        err_mc,
        Error::new(ErrorKind::InvalidBoundary, imap_off as u32)
    );

    // 6. VarOptionMut::some_mut rejects fixed-width mismatch (Option<u64> with tag=1 and 3 bytes).
    let mut bad_opt = buf;
    let opt_rel = u32::from_le_bytes(bad_opt[36..40].try_into().unwrap());
    let opt_end = u32::from_le_bytes(bad_opt[40..44].try_into().unwrap());
    let opt_off = payload_start + opt_rel;
    // Shrink opt span from 9 bytes (tag + u64) to 4 bytes (tag + 3 bytes) by tightening dir[5].
    assert_eq!(opt_end - opt_rel, 9);
    bad_opt[40..44].copy_from_slice(&(opt_rel + 4).to_le_bytes());
    let err_opt = R5RebaseAccount::edit_unchecked(&mut bad_opt, |a| a.opt().some_mut().map(|_| ()))
        .unwrap_err();
    assert_eq!(err_opt, Error::new(ErrorKind::InvalidBoundary, opt_off));

    // 7. VarOptionMut::some_mut rejects trailing garbage in fixed-only nested record Option<R5FixedOnly>.
    let mut bad_rec = buf;
    // Extend used_len by 2 bytes so `nested` (the final variable field, Option<R5FixedOnly>) has
    // 1 tag byte + 6 fixed bytes + 2 trailing garbage bytes!
    let extended_used = used + 2;
    bad_rec[8..12].copy_from_slice(&extended_used.to_le_bytes());
    let nested_rel = u32::from_le_bytes(bad_rec[40..44].try_into().unwrap());
    let nested_off = payload_start + nested_rel;
    let err_rec = R5RebaseAccount::edit_unchecked(&mut bad_rec, |a| {
        let rec = a.nested().some_mut()?;
        rec.a().map(|_| ())
    })
    .unwrap_err();
    assert_eq!(err_rec, Error::new(ErrorKind::InvalidBoundary, nested_off));

    // 8. Generic #[blubber::record] computes FieldMeta::fixed_offset accurately.
    {
        let blubber::meta::SchemaMeta::Struct { fields, .. } =
            <R5GenericFixed<u32> as blubber::Schema>::META
        else {
            panic!("expected Struct SchemaMeta");
        };
        assert_eq!(fields[0].fixed_offset, Some(0));
        assert_eq!(fields[1].fixed_offset, Some(2));
        assert_eq!(fields[2].fixed_offset, Some(6));
    }
}

#[blubber::record]
#[repr(u8)]
enum R6StructVariantEnum {
    Unit = 0,
    Mixed { a: u16, label: Str, b: u32 } = 1,
}

#[test]
fn round6_theorem_a_entry_or_insert_validate_parity_and_enum_meta() {
    let mut buf = [0u8; 512];
    let used = R5RebaseAccount::init(
        &mut buf,
        R5RebaseAccountInit {
            tag_id: 7,
            first: "ab",
            second: "cd",
            fmap: &[(1, 10), (2, 20)],
            imap: &[(1, "x"), (2, "y")],
            ilist: &["m"],
            opt: None,
            nested: None,
        },
    )
    .unwrap();
    let payload_start = 44u32;

    // 1. VarMapMut::entry_or_insert preserves Theorem A (zero writes on Err) on corrupt terminal dir end.
    let mut bad_map = buf;
    let imap_rel = u32::from_le_bytes(bad_map[28..32].try_into().unwrap());
    let imap_off = (payload_start + imap_rel) as usize;
    let entry1_end_off = imap_off + 4 + 8 + 4;
    bad_map[entry1_end_off..entry1_end_off + 4].copy_from_slice(&1u32.to_le_bytes());
    let bad_map_snap = bad_map;
    let err = R5RebaseAccount::edit_unchecked(&mut bad_map, |a| {
        a.imap().entry_or_insert(3, "z").map(|_| ())
    })
    .unwrap_err();
    assert_eq!(
        err,
        Error::new(ErrorKind::InvalidBoundary, entry1_end_off as u32)
    );
    assert_eq!(
        bad_map, bad_map_snap,
        "Theorem A violated on VarMapMut::entry_or_insert"
    );

    // 2. VarMapMut::entry_or_insert succeeds in one pass (inserting & mutating via returned editor).
    let mut good_map = buf;
    R5RebaseAccount::edit(&mut good_map, |a| {
        a.imap().entry_or_insert(3, "z")?.append("!")?;
        assert_eq!(a.imap().get(&3)?, Some("z!"));
        a.fmap().entry_or_insert(3, 30)?.set(33)?;
        assert_eq!(a.fmap().get(&3)?, Some(33));
        Ok(())
    })
    .unwrap();

    // 3. validate_split_read matches Account::read fault precedence (directory before variable payloads).
    let mut bad_prec = buf;
    // Corrupt UTF-8 inside `first` (payload_start + 0) AND corrupt dir[1] (offset 24) to 9999.
    bad_prec[payload_start as usize] = 0xFF;
    bad_prec[24..28].copy_from_slice(&9_999u32.to_le_bytes());
    let err_core = R5RebaseAccount::read(&bad_prec[..used as usize])
        .err()
        .unwrap();
    let err_view = R5RebaseAccount::read_unchecked(&bad_prec[..used as usize])
        .unwrap()
        .validate()
        .unwrap_err();
    assert_eq!(err_core, Error::new(ErrorKind::InvalidBoundary, 24));
    assert_eq!(err_view, err_core);

    // 4. VariantPayloadMeta::Struct computes fixed_offset for fixed fields and None for variable fields.
    let blubber::meta::SchemaMeta::Enum { variants, .. } =
        <R6StructVariantEnum as blubber::Schema>::META
    else {
        panic!("expected Enum SchemaMeta");
    };
    let blubber::meta::VariantPayloadMeta::Struct(fields) = variants[1].payload else {
        panic!("expected Struct variant payload");
    };
    assert_eq!(fields[0].name, "a");
    assert_eq!(fields[0].fixed_offset, Some(0));
    assert_eq!(fields[1].name, "label");
    assert_eq!(fields[1].fixed_offset, None);
    assert_eq!(fields[2].name, "b");
    assert_eq!(fields[2].fixed_offset, Some(2));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
struct SplitMeta {
    enabled: bool,
    fee_bps: u16,
}

#[blubber::record]
struct SplitRow {
    id: u32,
    active: bool,
    meta: SplitMeta,
    note: Str,
}

#[blubber::account]
struct SplitAccount {
    seq: u64,
    active: bool,
    meta: SplitMeta,
    rows: List<SplitRow>,
    tag: Str,
}

#[blubber::account]
struct VarOnlySplitAccount {
    tag: Str,
    nums: List<u32>,
}

#[test]
fn split_fixed_mut_and_split_mut_allow_disjoint_simultaneous_borrows() {
    let mut buf = [0u8; 512];
    SplitAccount::init(
        &mut buf,
        SplitAccountInit {
            seq: 10,
            active: true,
            meta: SplitMeta {
                enabled: true,
                fee_bps: 25,
            },
            rows: &[SplitRowInit {
                id: 1,
                active: false,
                meta: SplitMeta {
                    enabled: false,
                    fee_bps: 5,
                },
                note: "init",
            }],
            tag: "v1",
        },
    )
    .unwrap();

    // 1. AccountEdit::split_mut borrows ALL fixed cells AND the variable region simultaneously!
    SplitAccount::edit(&mut buf, |a| {
        let (mut fixed, mut var) = a.split_mut();
        let seq_cell = &mut fixed.seq;
        let active_cell = &mut fixed.active;
        let meta_cell = &mut fixed.meta;

        seq_cell.update(|v| *v += 5)?;
        active_cell.set(false);
        assert_eq!(
            meta_cell.get()?,
            SplitMeta {
                enabled: true,
                fee_bps: 25,
            }
        );
        meta_cell.set(SplitMeta {
            enabled: false,
            fee_bps: 50,
        })?;

        // Mutate variable fields while still holding fixed-field borrows!
        var.tag().append("-split")?;
        assert_eq!(seq_cell.get_unconstrained(), 15);
        assert!(!active_cell.get()?);

        // 2. RecordEdit::split_fixed_mut borrows all fixed cells of a nested record simultaneously!
        let mut row = var.rows().at_mut(0)?;
        {
            let mut rf = row.split_fixed_mut()?;
            rf.id.set(77);
            rf.active.set(true);
            rf.meta.set(SplitMeta {
                enabled: true,
                fee_bps: 99,
            })?;
            assert_eq!(rf.id.get_unconstrained(), 77);
            assert!(rf.active.get()?);
        }
        row.note()?.set("updated")?;
        Ok(())
    })
    .unwrap();

    let v = SplitAccount::read(&buf).unwrap();
    assert_eq!(v.seq(), 15);
    assert_eq!(v.active(), Ok(false));
    assert_eq!(
        v.meta(),
        Ok(SplitMeta {
            enabled: false,
            fee_bps: 50,
        })
    );
    assert_eq!(v.tag(), Ok("v1-split"));
    let r0 = v.rows().unwrap().get(0).unwrap().unwrap();
    assert_eq!(r0.id(), Ok(77));
    assert_eq!(r0.active(), Ok(true));
    assert_eq!(
        r0.meta(),
        Ok(SplitMeta {
            enabled: true,
            fee_bps: 99,
        })
    );
    assert_eq!(r0.note(), Ok("updated"));

    // 3. Zero-fixed-field account compiles and splits cleanly via PhantomData marker.
    let mut vbuf = [0u8; 128];
    VarOnlySplitAccount::init(
        &mut vbuf,
        VarOnlySplitAccountInit {
            tag: "a",
            nums: &[1, 2],
        },
    )
    .unwrap();
    VarOnlySplitAccount::edit(&mut vbuf, |a| {
        let (_fixed, mut var) = a.split_mut();
        var.tag().set("abc")?;
        var.nums().push(3)?;
        Ok(())
    })
    .unwrap();
    let vv = VarOnlySplitAccount::read(&vbuf).unwrap();
    assert_eq!(vv.tag(), Ok("abc"));
    assert_eq!(vv.nums().unwrap().len(), 3);

    // 4. Constrained fixed-cell fault rebasing reports exact account-relative offset.
    let mut bad = buf;
    // `active` is at offset 12 + 8 = 20.
    bad[20] = 2;
    let err = SplitAccount::edit_unchecked(&mut bad, |a| {
        let fixed = a.split_fixed_mut();
        fixed.active.get().map(|_| ())
    })
    .unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::InvalidBool, 20));
}

#[test]
fn session_migration_helpers_shift_validate_and_publish_discriminator_last() {
    #[blubber::account]
    struct MigAcct {
        flag: bool,
        values: List<u64>,
    }

    // 1. migrate_from_prefix shifts 8-byte legacy prefix right by 4 bytes (overlapping!), zeroes tail, publishes disc.
    let legacy_disc = [0xAAu8; 8];
    let mut buf = [0xEEu8; 64];
    buf[..8].copy_from_slice(&legacy_disc);
    buf[8] = 1; // flag = true
    buf[9..13].copy_from_slice(&2u32.to_le_bytes()); // count = 2
    buf[13..21].copy_from_slice(&111u64.to_le_bytes());
    buf[21..29].copy_from_slice(&222u64.to_le_bytes());
    let payload_len = 1 + 4 + 16;

    let used = blubber::session::migrate_from_prefix::<MigAcct>(&mut buf, 8, payload_len).unwrap();
    assert_eq!(used as usize, 12 + payload_len);
    assert_eq!(&buf[..8], &MigAcct::DISCRIMINATOR);
    assert!(buf[used as usize..].iter().all(|&b| b == 0));
    let view = MigAcct::read(&buf).unwrap();
    assert_eq!(view.flag(), Ok(true));
    assert_eq!(view.values().unwrap().get(0), Ok(Some(111)));
    assert_eq!(view.values().unwrap().get(1), Ok(Some(222)));

    // 2. migrate_from_prefix validates payload BEFORE shifting or writing A::DISCRIMINATOR (zero writes on Err!).
    let mut invalid = [0x99u8; 64];
    invalid[..8].copy_from_slice(&legacy_disc);
    invalid[8] = 2; // invalid bool!
    invalid[9..13].copy_from_slice(&0u32.to_le_bytes());
    let invalid_snap = invalid;
    let err = blubber::session::migrate_from_prefix::<MigAcct>(&mut invalid, 8, 5).unwrap_err();
    assert_eq!(err, Error::new(ErrorKind::InvalidBool, 12));
    assert_eq!(
        invalid, invalid_snap,
        "migrate_from_prefix must leave the entire buffer unchanged on Err"
    );

    // 2b. migrate_from_prefix exact-fit buffer (old_end == len and used_len == len), no-op prefix (12), and fixed-size rejection.
    let mut exact = vec![0u8; 17]; // 12 envelope + 1 bool + 4 count = 17 exact
    exact[..8].copy_from_slice(&legacy_disc);
    exact[12] = 1;
    let used_exact = blubber::session::migrate_from_prefix::<MigAcct>(&mut exact, 12, 5).unwrap();
    assert_eq!(used_exact, 17);
    assert_eq!(MigAcct::read(&exact).unwrap().flag(), Ok(true));

    let mut exact_shift = vec![0u8; 17];
    exact_shift[..8].copy_from_slice(&legacy_disc);
    exact_shift[8] = 1; // payload at 8..13, exact fit into 12..17
    assert_eq!(
        blubber::session::migrate_from_prefix::<MigAcct>(&mut exact_shift, 8, 5),
        Ok(17)
    );
    assert_eq!(
        blubber::session::migrate_from_prefix::<MigAcct>(&mut exact_shift, 8, 10),
        Err(Error::new(ErrorKind::InvalidBoundary, 17))
    );
    assert_eq!(
        blubber::session::migrate_from_prefix::<MigAcct>(&mut [0u8; 16], 8, 5),
        Err(Error::new(ErrorKind::Capacity, 17))
    );

    #[blubber::account]
    struct FixedMigAcct {
        a: u16,
        b: bool,
    }
    let mut fbuf = [0u8; 32];
    fbuf[8..11].copy_from_slice(&[7, 0, 1]);
    assert_eq!(
        blubber::session::migrate_from_prefix::<FixedMigAcct>(&mut fbuf, 8, 4),
        Err(Error::new(ErrorKind::UsedLength, 8))
    );
    assert_eq!(
        blubber::session::migrate_from_prefix::<FixedMigAcct>(&mut fbuf, 8, 3),
        Ok(15)
    );

    // 3. write_migrated_slice overwrites non-zero legacy bytes, zeroes spare, accepts exact fit, and publishes discriminator.
    let mut rewrite = [0xDDu8; 64];
    let used2 = blubber::session::write_migrated_slice::<MigAcct>(
        &mut rewrite,
        MigAcctInit {
            flag: false,
            values: &[7, 8, 9],
        },
    )
    .unwrap();
    assert_eq!(used2, 12 + 1 + 4 + 24);
    assert!(rewrite[used2 as usize..].iter().all(|&b| b == 0));
    let v2 = MigAcct::read(&rewrite).unwrap();
    assert_eq!(v2.flag(), Ok(false));
    assert_eq!(v2.values().unwrap().len(), 3);
    let mut exact_write = vec![0xAAu8; used2 as usize];
    assert_eq!(
        blubber::session::write_migrated_slice::<MigAcct>(
            &mut exact_write,
            MigAcctInit {
                flag: false,
                values: &[7, 8, 9],
            },
        ),
        Ok(used2)
    );

    // 4. write_migrated_slice rejects insufficient capacity with zero writes!
    let mut tiny = [0xCCu8; 16];
    let err_cap = blubber::session::write_migrated_slice::<MigAcct>(
        &mut tiny,
        MigAcctInit {
            flag: true,
            values: &[1],
        },
    )
    .unwrap_err();
    assert!(matches!(
        err_cap,
        Error::Fault {
            kind: ErrorKind::Capacity,
            ..
        }
    ));
    assert_eq!(tiny, [0xCCu8; 16]);
}

#[test]
fn round1_validate_precedence_tag_parity_enum_layout_and_byte_slice_checks() {
    // 1. validate_split_read checks variable directory BEFORE fixed-field domains (parity with Account::read).
    #[blubber::account]
    struct MixedPrecedence {
        flag: bool,
        first: Str,
        second: Str,
    }
    let mut buf = [0u8; 64];
    let used = MixedPrecedence::init(
        &mut buf,
        MixedPrecedenceInit {
            flag: true,
            first: "ab",
            second: "cd",
        },
    )
    .unwrap() as usize;
    // Corrupt fixed bool at offset 12 AND variable directory word at offset 13.
    let mut bad = buf[..used].to_vec();
    bad[12] = 2; // invalid bool
    bad[13..17].copy_from_slice(&9_999u32.to_le_bytes()); // invalid directory end
    let err_read = MixedPrecedence::read(&bad).err().unwrap();
    let err_val = MixedPrecedence::read_unchecked(&bad)
        .unwrap()
        .validate()
        .unwrap_err();
    let err_edit = MixedPrecedence::edit_unchecked(&mut bad, |e| e.validate()).unwrap_err();
    assert_eq!(err_read, Error::new(ErrorKind::InvalidBoundary, 13));
    assert_eq!(err_val, err_read);
    assert_eq!(err_edit, err_read);

    // Also verify invalid UTF-8 offset in second variable field (offset = 12 + 1 + 4 + 2 = 19).
    let mut bad_utf8 = buf[..used].to_vec();
    bad_utf8[19] = 0xFF;
    let err_u_read = MixedPrecedence::read(&bad_utf8).err().unwrap();
    let err_u_val = MixedPrecedence::read_unchecked(&bad_utf8)
        .unwrap()
        .validate()
        .unwrap_err();
    assert_eq!(err_u_read, Error::new(ErrorKind::InvalidUtf8, 19));
    assert_eq!(err_u_val, err_u_read);

    // 2. Layout::tag() matches between inline Layout::Leaf and Layout::Flat across all leaf families.
    use blubber::{RootSchema, Schema};
    assert_eq!(u8::LAYOUT.tag(), u8::__layout().tag());
    assert_eq!(i16::LAYOUT.tag(), i16::__layout().tag());
    assert_eq!(bool::LAYOUT.tag(), bool::__layout().tag());
    assert_eq!(
        <[u8; 3] as Schema>::LAYOUT.tag(),
        <[u8; 3] as RootSchema>::__layout().tag()
    );
    assert_eq!(f32::LAYOUT.tag(), f32::__layout().tag());
    assert_eq!(f64::LAYOUT.tag(), f64::__layout().tag());
    assert_eq!(Str::LAYOUT.tag(), Str::__layout().tag());

    // 3. View::__enum_parts rejects non-enum layouts instead of masking schema mismatches.
    #[blubber::record]
    #[repr(u8)]
    enum SmallChoice {
        Zero = 0,
        One(u8) = 1,
    }
    let bad_view = blubber::View::new(&[0u8], u8::LAYOUT, 0).unwrap();
    assert_eq!(
        bad_view.read::<SmallChoice>().err(),
        Some(ErrorKind::InvalidSchema.into())
    );

    // 4. ListRef<u8>::as_slice accepts flat List<u8> and rejects List<i8>/List<bool> foreign layouts.
    let list_bytes = [2u8, 0, 0, 0, 1, 0];
    let flat_u8 = blubber::View::new(&list_bytes, <List<u8> as RootSchema>::__layout(), 0)
        .unwrap()
        .read::<List<u8>>()
        .unwrap();
    assert_eq!(flat_u8.as_slice(), Ok(&[1u8, 0][..]));
    let wrong_i8 = blubber::View::new(&list_bytes, <List<i8> as Schema>::LAYOUT, 0)
        .unwrap()
        .read::<List<u8>>()
        .unwrap();
    assert_eq!(wrong_i8.as_slice(), Err(ErrorKind::InvalidSchema.into()));
    let wrong_bool = blubber::View::new(&list_bytes, <List<bool> as Schema>::LAYOUT, 0)
        .unwrap()
        .read::<List<u8>>()
        .unwrap();
    assert_eq!(wrong_bool.as_slice(), Err(ErrorKind::InvalidSchema.into()));
}

#[test]
fn round2_zero_discriminator_hygiene_and_lint_forwarding() {
    // 1. Handwritten AccountSchema with zero discriminator is rejected on every session entrypoint.
    struct ZeroDisc;
    impl blubber::Schema for ZeroDisc {
        const KIND: blubber::Kind = blubber::Kind::Fixed;
        const FIXED_SIZE: Option<u32> = Some(1);
        const MIN_SIZE: u32 = 1;
        const LAYOUT: &'static blubber::__private::Layout = u8::LAYOUT;
        const __LEN: usize = 0;
        const __HEADER: &'static [u32] = &[];
        type __Children = blubber::__private::Nil;
        type Read<'a> = u8;
        type Init<'a> = u8;
        type Removed = u8;
        fn read<'a>(view: blubber::View<'a>) -> Result<u8> {
            u8::read(view)
        }
        fn read_removed(view: blubber::View<'_>) -> Result<u8> {
            u8::read_removed(view)
        }
        fn measure(_: &u8) -> Result<u32> {
            Ok(1)
        }
        fn encode(init: &u8, dst: &mut [u8]) {
            dst[0] = *init;
        }
    }
    impl blubber::RootSchema for ZeroDisc {
        fn __table() -> blubber::__private::FlatTable {
            u8::__table()
        }
    }
    impl blubber::AccountSchema for ZeroDisc {
        const DISCRIMINATOR: [u8; 8] = [0u8; 8];
        const DISCRIMINATOR_OVERRIDE: Option<[u8; 8]> = Some([0u8; 8]);
        const NAMESPACE: &'static str = "zero";
        const SEMANTIC_EPOCH: u32 = 0;
        const WIRE_DESCRIPTOR_BYTES: &'static [u8] = &[];
        const FIXED_PREFIX_LEN: u32 = 13;
        const MIN_ACCOUNT_LEN: u32 = 13;
    }

    let mut buf = [0u8; 32];
    buf[8..12].copy_from_slice(&13u32.to_le_bytes());
    assert_eq!(
        blubber::session::init_slice::<ZeroDisc>(&mut buf, 7).unwrap_err(),
        Error::from(ErrorKind::InvalidSchema)
    );
    assert_eq!(
        blubber::session::validate_account_bytes::<ZeroDisc>(&buf).unwrap_err(),
        Error::from(ErrorKind::InvalidSchema)
    );
    assert_eq!(
        blubber::session::AccountViewBuf::<1>::open_checked::<ZeroDisc>(&buf)
            .err()
            .unwrap(),
        Error::from(ErrorKind::InvalidSchema)
    );
    assert_eq!(
        blubber::session::AccountBuf::<1>::open_unchecked::<ZeroDisc>(&mut buf)
            .err()
            .unwrap(),
        Error::from(ErrorKind::InvalidSchema)
    );
    assert_eq!(
        blubber::session::write_migrated_slice::<ZeroDisc>(&mut buf, 7).unwrap_err(),
        Error::from(ErrorKind::InvalidSchema)
    );
    assert_eq!(
        blubber::session::migrate_from_prefix::<ZeroDisc>(&mut buf, 8, 1).unwrap_err(),
        Error::from(ErrorKind::InvalidSchema)
    );

    // 2. v0.5 macro hygiene: field named `__blubber_marker`, enclosing `const __blubber_w`,
    //    and `#[allow(non_camel_case_types)]` forwarded to generated View/Edit/FixedMut/VarEdit.
    mod hygiene_check {
        #![deny(non_camel_case_types)]

        use blubber::prelude::*;

        #[allow(non_upper_case_globals, dead_code)]
        const __blubber_w: u32 = 4;
        #[allow(non_upper_case_globals, dead_code)]
        const __blubber_fixed: u32 = 5;

        #[allow(non_camel_case_types)]
        #[blubber::record]
        pub struct snake_rec {
            pub __blubber_marker: u32,
            pub tag: u8,
        }

        #[allow(non_camel_case_types)]
        #[blubber::account]
        pub struct snake_acct {
            pub __blubber_marker: u64,
            pub rec: snake_rec,
            pub note: Str,
        }

        pub fn exercise() {
            let mut buf = [0u8; 128];
            let _ = snake_acct::init(
                &mut buf,
                snake_acctInit {
                    __blubber_marker: 11,
                    rec: snake_recInit {
                        __blubber_marker: 22,
                        tag: 3,
                    },
                    note: "ok",
                },
            )
            .unwrap();
            snake_acct::edit(&mut buf, |e| {
                let (mut fixed, mut var) = e.split_mut();
                fixed.__blubber_marker.set(99);
                var.note().set("hi")?;
                Ok(())
            })
            .unwrap();
            let v = snake_acct::read(&buf).unwrap();
            assert_eq!(v.__blubber_marker(), 99);
            assert_eq!(v.rec().unwrap().__blubber_marker(), Ok(22));
            assert_eq!(v.note().unwrap(), "hi");
        }
    }
    hygiene_check::exercise();
}

#[test]
fn round5_into_consuming_descent_and_fixed_used_len_parity() {
    #[blubber::record]
    struct InnerRec {
        code: u16,
        note: Str,
        nums: List<u32>,
        kvs: Map<u16, u64>,
        opt: Option<Str>,
    }

    #[blubber::account]
    struct OuterAcct {
        tag: u8,
        recs: List<InnerRec>,
        title: Str,
        scores: List<u64>,
        balances: Map<u8, u64>,
        memo: Option<Str>,
    }

    let mut buf = [0u8; 512];
    let _ = OuterAcct::init(
        &mut buf,
        OuterAcctInit {
            tag: 1,
            recs: &[InnerRecInit {
                code: 7,
                note: "a",
                nums: &[1, 2],
                kvs: &[(1, 10)],
                opt: Some("x"),
            }],
            title: "t",
            scores: &[5],
            balances: &[(1, 100)],
            memo: Some("m"),
        },
    )
    .unwrap();

    // 1. Consuming `into_*` on `<Record>Edit` (zero E0716 when chaining from `at_mut(0)?`)
    OuterAcct::edit(&mut buf, |e| {
        let mut note = e.recs().at_mut(0)?.into_note()?;
        note.set("updated")?;
        let mut nums = e.recs().at_mut(0)?.into_nums()?;
        nums.push(3)?;
        let mut kvs = e.recs().at_mut(0)?.into_kvs()?;
        kvs.insert(2, 20)?;
        let mut opt = e.recs().at_mut(0)?.into_opt()?;
        opt.set(Some("y"))?;
        Ok(())
    })
    .unwrap();

    // 2. Consuming `into_*` on `<Account>VarEdit` returned by `split_mut()` (zero E0716)
    OuterAcct::edit(&mut buf, |e| {
        let (mut fixed, var) = e.split_mut();
        fixed.tag.set(9);
        let mut title = var.into_title();
        title.set("new-title")?;
        Ok(())
    })
    .unwrap();
    OuterAcct::edit(&mut buf, |e| {
        let (_fixed, var) = e.split_mut();
        let mut scores = var.into_scores();
        scores.push(6)?;
        Ok(())
    })
    .unwrap();
    OuterAcct::edit(&mut buf, |e| {
        let (_fixed, var) = e.split_mut();
        let mut balances = var.into_balances();
        balances.insert(2, 200)?;
        Ok(())
    })
    .unwrap();
    OuterAcct::edit(&mut buf, |e| {
        let (_fixed, var) = e.split_mut();
        let mut memo = var.into_memo();
        memo.set(Some("m2"))?;
        Ok(())
    })
    .unwrap();

    let v = OuterAcct::read(&buf).unwrap();
    assert_eq!(v.tag(), 9);
    assert_eq!(v.title().unwrap(), "new-title");
    assert_eq!(v.scores().unwrap().get(1).unwrap(), Some(6));
    assert_eq!(v.balances().unwrap().get(&2).unwrap(), Some(200));
    assert_eq!(v.memo().unwrap(), Some("m2"));
    let r0 = v.recs().unwrap().get(0).unwrap().unwrap();
    assert_eq!(r0.note().unwrap(), "updated");
    assert_eq!(r0.nums().unwrap().get(2).unwrap(), Some(3));
    assert_eq!(r0.kvs().unwrap().get(&2).unwrap(), Some(20));
    assert_eq!(r0.opt().unwrap(), Some("y"));

    // 3. All-fixed account with oversized used_len -> UsedLength @ 8 across View::load,
    //    View::load_trusted, Account::read, and Account::edit!
    #[blubber::account]
    struct FixedOnly {
        a: u64,
        b: bool,
    }
    let mut fbuf = [0u8; 64];
    let fused =
        <FixedOnly as blubber::Account>::init(&mut fbuf, FixedOnlyInit { a: 42, b: true }).unwrap();
    assert_eq!(fused, 21);
    fbuf[8..12].copy_from_slice(&(fused + 4).to_le_bytes());
    assert_eq!(
        blubber::View::load::<FixedOnly>(&fbuf, FixedOnly::DISCRIMINATOR).unwrap_err(),
        Error::new(ErrorKind::UsedLength, 8)
    );
    assert_eq!(
        blubber::View::load_trusted::<FixedOnly>(&fbuf, FixedOnly::DISCRIMINATOR).unwrap_err(),
        Error::new(ErrorKind::UsedLength, 8)
    );
    assert_eq!(
        FixedOnly::read(&fbuf).err(),
        Some(Error::new(ErrorKind::UsedLength, 8))
    );
}
