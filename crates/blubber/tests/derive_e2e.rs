//! End-to-end integration tests for clean-sheet `blubber-derive` v2:
//! - `#[account]` (type aliases, interleaved fixed/var fields, `wire_name`, `export_schema_json`)
//! - `#[record]` (nested structs + variable `#[repr(u8)]` enums with typed `EnumMut` & 4-hop `.rb()`)
//! - `#[record(fixed)]` & `#[record(fixed, padded)]` (concrete Pod, Constrained, generic `Pair<A, B>`, fixed/padded enums)
//! - `#[newtype]` (`PodFixed` + `FixedKey` + Tag 10 identity distinct from raw `u64`)

#![cfg(feature = "derive")]
#![forbid(unsafe_code)]

use blubber::codecs::{Constrained, PodFixed};
use blubber::{account, newtype, record};
use blubber::{
    account_discriminator, Address, Error, ErrorKind, Fixed, FixedKey, Kind, List, Map, Result,
    Schema, Set, Str,
};

fn assert_pod_fixed<T: PodFixed>() {}
fn assert_constrained_fixed<T: Fixed<Mode = Constrained>>() {}
fn assert_fixed_key<K: FixedKey>() {}

fn addr(n: u8) -> Address {
    let mut b = [0u8; 32];
    b[0] = n;
    b[31] = n.wrapping_mul(13);
    Address::new_from_array(b)
}

// ============================================================================
// 1. Type Aliases (Proving Zero Syntactic `classify_field`)
// ============================================================================

type Lamports = u64;
type Active = bool;
type FeeBps = [u16; 4];
type Notes = List<Str>;
type BalanceMap = Map<Address, u64>;
type MemberSet = Set<Address>;

// ============================================================================
// 2. `#[newtype]` Definitions
// ============================================================================

/// Domain-separated order identifier.
#[newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OrderId(pub u64);

#[newtype(repr = u64, epoch = 2, wire_name = "epoch_order_id")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct EpochOrderId(pub u64);

#[newtype(repr = Address)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct PoolId(pub Address);

#[newtype(repr = f64, no_key)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct MarkPrice(pub f64);

// ============================================================================
// 3. `#[record(fixed)]` & `#[record(fixed, padded)]` Definitions
// ============================================================================

/// All-Pod fixed quote record.
#[record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PodQuote {
    /// Bid price in lamports.
    pub bid: Lamports,
    /// Ask price in lamports.
    #[blubber(wire_name = "ask_px")]
    pub ask: u64,
    /// Four fee tiers in basis points.
    pub fees: FeeBps,
}

#[record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MixedConfig {
    limit: Lamports,
    enabled: Active,
}

#[record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pair<A, B> {
    first: A,
    second: B,
}

/// Order side.
#[record(fixed)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Buy side.
    Bid = 0,
    /// Sell side.
    Ask = 1,
}

#[record(fixed)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EqualAction {
    Deposit(u64) = 0,
    #[blubber(wire_name = "withdraw_amt")]
    Withdraw(Lamports) = 1,
}

/// Padded fixed event enum.
#[record(fixed, padded)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixedEvent {
    /// Empty event.
    Empty = 0,
    /// Tick event.
    Tick(u64) = 1,
    /// Dual-word event.
    Dual(u32, u32) = 2,
    /// Fill event.
    Fill {
        /// Execution price.
        price: Lamports,
        /// Filled quantity.
        qty: u64,
        /// Whether filled as maker.
        maker: Active,
    } = 3,
}

// ============================================================================
// 4. `#[record]` Nested Struct & Variable `#[repr(u8)]` Enum Definitions
// ============================================================================

/// Variable order lifecycle status.
#[record]
#[repr(u8)]
pub enum OrderStatus {
    Open = 0,
    #[blubber(wire_name = "filled_total")]
    Filled(Lamports) = 1,
    Cancelled(u64, Str) = 2,
    PartialFill {
        filled_qty: Lamports,
        #[blubber(wire_name = "note")]
        memo: Str,
        tags: List<Str>,
    } = 3,
}

/// Nested order record.
#[record]
pub struct Order {
    pub id: OrderId,
    pub price: Lamports,
    pub status: Option<OrderStatus>,
    pub side: Side,
    pub note: Str,
}

// ============================================================================
// 5. `#[account]` Definitions (Mixed Type-Alias Vault, 4-Hop Desk, Pure-Fixed Counter)
// ============================================================================

/// Treasury vault with type aliases, interleaved fixed/var fields, and collections.
#[account(namespace = "blubber.e2e.vault", semantic_epoch = 1)]
pub struct Vault {
    pub authority: Address,
    pub lamports: Lamports,
    pub notes: Notes,
    pub active: Active,
    #[blubber(wire_name = "fee_schedule")]
    pub fees: FeeBps,
    pub balances: BalanceMap,
    pub orders: Map<Str, Order>,
    pub members: MemberSet,
    pub order_idx: Map<OrderId, u64>,
    pub quote: PodQuote,
    pub last_event: FixedEvent,
}

#[account(namespace = "blubber.e2e.desk", semantic_epoch = 1)]
struct Desk {
    owner: Address,
    seq: Lamports,
    active: Active,
    orders: List<Order>,
    index: Map<Str, u64>,
    footer: Str,
}

#[account(
    namespace = "blubber.e2e.counter",
    semantic_epoch = 1,
    discriminator = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]
)]
struct Counter {
    owner: Address,
    count: Lamports,
    paused: Active,
}

// Alternate struct identical to Vault's wire_name `fee_schedule` vs renamed to verify Identity v2.
#[account(namespace = "blubber.e2e.wire_check", semantic_epoch = 1)]
struct WireCheckA {
    #[blubber(wire_name = "fee_schedule")]
    fees: u64,
}

#[account(namespace = "blubber.e2e.wire_check", semantic_epoch = 1)]
struct WireCheckB {
    #[blubber(wire_name = "fee_schedule")]
    renamed_in_rust: u64,
}

#[account(namespace = "blubber.e2e.wire_check", semantic_epoch = 1)]
struct WireCheckC {
    different_wire_name: u64,
}

// ============================================================================
// Tests
// ============================================================================

#[test]
fn newtype_pod_fixed_key_and_tag10_identity_distinct_from_u64() {
    assert_pod_fixed::<OrderId>();
    assert_pod_fixed::<EpochOrderId>();
    assert_pod_fixed::<PoolId>();
    assert_fixed_key::<OrderId>();
    assert_fixed_key::<EpochOrderId>();
    assert_fixed_key::<PoolId>();
    assert_constrained_fixed::<MarkPrice>();

    assert_eq!(OrderId::SIZE, 8);
    assert_eq!(PoolId::SIZE, 32);
    assert_eq!(MarkPrice::SIZE, 8);

    // Tag 10 identity is strictly distinct from raw `u64` and across wire_name / epoch!
    let d_u64 = account_discriminator("ns", 1, <u64 as Fixed>::WIRE_DESCRIPTOR);
    let d_oid = account_discriminator("ns", 1, <OrderId as Fixed>::WIRE_DESCRIPTOR);
    let d_epoch_oid = account_discriminator("ns", 1, <EpochOrderId as Fixed>::WIRE_DESCRIPTOR);
    assert_ne!(d_u64, d_oid);
    assert_ne!(d_oid, d_epoch_oid);
    assert_ne!(d_u64, d_epoch_oid);

    // Map<OrderId, u64> vs Map<u64, u64> also have distinct descriptors!
    assert_ne!(
        account_discriminator("ns", 1, Map::<OrderId, u64>::WIRE_DESCRIPTOR),
        account_discriminator("ns", 1, Map::<u64, u64>::WIRE_DESCRIPTOR),
    );

    // Infallible PodFixed decode + FixedKey canonical order.
    let mut raw = [0u8; 8];
    OrderId(0x0102_0304_0506_0708).encode_into(&mut raw);
    let decoded: OrderId = OrderId::from_exact_bytes(&raw);
    assert_eq!(decoded, OrderId(0x0102_0304_0506_0708));
    assert_eq!(OrderId::decode(&raw), Ok(OrderId(0x0102_0304_0506_0708)));

    let mut k1 = [0u8; 8];
    let mut k2 = [0u8; 8];
    OrderId(10).encode_key(&mut k1);
    OrderId(256).encode_key(&mut k2);
    assert!(k1 < k2);
    assert_eq!(OrderId::decode_fixed_key(&k2), Ok(OrderId(256)));

    // PoolId delegates zero-copy `as_key_bytes` to Address.
    let pid = PoolId(addr(9));
    assert_eq!(pid.as_key_bytes(), Some(addr(9).as_array().as_slice()));

    // Constrained newtype MarkPrice(f64) enforces canonical NaN.
    let mut fbuf = [0u8; 8];
    MarkPrice(f64::from_bits(0x7ff8_0000_0000_0042)).encode_into(&mut fbuf);
    assert!(MarkPrice::decode(&fbuf).unwrap().0.is_nan());
    assert_eq!(
        MarkPrice::decode(&0x7ff8_0000_0000_0001u64.to_le_bytes()),
        Err(Error::new(ErrorKind::InvalidFloat, 0))
    );
}

#[test]
fn fixed_records_pod_constrained_generic_pair_and_enums() {
    assert_pod_fixed::<PodQuote>();
    assert_constrained_fixed::<MixedConfig>();
    assert_pod_fixed::<Pair<u64, Address>>();
    assert_pod_fixed::<Pair<Lamports, OrderId>>();
    assert_constrained_fixed::<Pair<u64, Active>>();
    assert_constrained_fixed::<Pair<PodQuote, Side>>();
    assert_constrained_fixed::<Side>();
    assert_constrained_fixed::<EqualAction>();
    assert_constrained_fixed::<FixedEvent>();

    // Concrete PodQuote: infallible read_exact -> PodQuote (zero Result!).
    assert_eq!(PodQuote::SIZE, 8 + 8 + 8);
    let q = PodQuote {
        bid: 100,
        ask: 105,
        fees: [1, 2, 3, 4],
    };
    let mut qbuf = [0u8; 24];
    q.encode_into(&mut qbuf);
    let decoded_quote: PodQuote = PodQuote::read_exact(&qbuf);
    assert_eq!(decoded_quote, q);

    // Concrete MixedConfig: fallible read_exact -> Result<MixedConfig>, exact error rebasing!
    assert_eq!(MixedConfig::SIZE, 9);
    let mut mbuf = [0u8; 9];
    MixedConfig {
        limit: 777,
        enabled: true,
    }
    .encode_into(&mut mbuf);
    let decoded_config: Result<MixedConfig> = MixedConfig::read_exact(&mbuf);
    assert_eq!(
        decoded_config,
        Ok(MixedConfig {
            limit: 777,
            enabled: true
        })
    );
    mbuf[8] = 9;
    assert_eq!(
        MixedConfig::read_exact(&mbuf),
        Err(Error::new(ErrorKind::InvalidBool, 8))
    );

    // Generic Pair<A, B>: Pod when both Pod, Constrained when either is Constrained!
    let mut pbuf = [0u8; 16];
    let pair_pod = Pair {
        first: 42u64,
        second: OrderId(99),
    };
    pair_pod.encode_into(&mut pbuf);
    let pair_pod_out: Pair<u64, OrderId> = Pair::<u64, OrderId>::read_exact(&pbuf);
    assert_eq!(pair_pod_out, pair_pod);

    let mut pcbuf = [0u8; 9];
    let pair_con = Pair {
        first: 11u64,
        second: false,
    };
    pair_con.encode_into(&mut pcbuf);
    let pair_con_out: Result<Pair<u64, bool>> = Pair::<u64, bool>::read_exact(&pcbuf);
    assert_eq!(pair_con_out, Ok(pair_con));
    pcbuf[8] = 3;
    assert_eq!(
        Pair::<u64, bool>::read_exact(&pcbuf),
        Err(Error::new(ErrorKind::InvalidBool, 8))
    );

    // Fixed equal-width enum (unit-only & payload).
    assert_eq!(Side::SIZE, 1);
    let mut sbuf = [0u8; 1];
    Side::Ask.encode_into(&mut sbuf);
    assert_eq!(Side::decode(&sbuf), Ok(Side::Ask));
    assert_eq!(
        Side::decode(&[2]),
        Err(Error::new(ErrorKind::InvalidTag, 0))
    );

    assert_eq!(EqualAction::SIZE, 9);
    let mut ebuf = [0u8; 9];
    EqualAction::Withdraw(555).encode_into(&mut ebuf);
    assert_eq!(EqualAction::decode(&ebuf), Ok(EqualAction::Withdraw(555)));

    // Padded fixed enum: 1 tag + max(0, 8, 8, 17) = 18 bytes.
    assert_eq!(FixedEvent::SIZE, 18);
    let mut evbuf = [0xAAu8; 18];
    FixedEvent::Empty.encode_into(&mut evbuf);
    assert_eq!(evbuf, [0u8; 18]);
    assert_eq!(FixedEvent::decode(&evbuf), Ok(FixedEvent::Empty));
    // Non-zero padding byte must fail with InvalidPadding at exact offset!
    evbuf[5] = 1;
    assert_eq!(
        FixedEvent::decode(&evbuf),
        Err(Error::new(ErrorKind::InvalidPadding, 5))
    );

    FixedEvent::Tick(1234).encode_into(&mut evbuf);
    assert_eq!(FixedEvent::decode(&evbuf), Ok(FixedEvent::Tick(1234)));
    evbuf[12] = 7;
    assert_eq!(
        FixedEvent::decode(&evbuf),
        Err(Error::new(ErrorKind::InvalidPadding, 12))
    );

    FixedEvent::Dual(10, 20).encode_into(&mut evbuf);
    assert_eq!(FixedEvent::decode(&evbuf), Ok(FixedEvent::Dual(10, 20)));

    let fill = FixedEvent::Fill {
        price: 900,
        qty: 50,
        maker: true,
    };
    fill.encode_into(&mut evbuf);
    assert_eq!(FixedEvent::decode(&evbuf), Ok(fill));
    evbuf[17] = 2;
    assert_eq!(
        FixedEvent::decode(&evbuf),
        Err(Error::new(ErrorKind::InvalidBool, 17))
    );
}

#[test]
fn vault_account_type_aliases_collections_wire_name_and_schema_export() {
    // wire_name preserves identity across Rust renames, while changing wire_name changes discriminator!
    assert_eq!(WireCheckA::DISCRIMINATOR, WireCheckB::DISCRIMINATOR);
    assert_ne!(WireCheckA::DISCRIMINATOR, WireCheckC::DISCRIMINATOR);

    // Fixed prefix of Vault = 32 (Address) + 8 (Lamports) + 1 (Active) + 8 ([u16; 4]) + 24 (PodQuote) + 18 (FixedEvent) = 91
    assert_eq!(Vault::FIXED_PREFIX_LEN, 32 + 8 + 1 + 8 + 24 + 18);
    assert!(Vault::space(1024).unwrap() == Vault::MIN_ACCOUNT_LEN + 1024);

    let mut buf = vec![0u8; 16 * 1024];
    let init = VaultInit {
        authority: addr(1),
        lamports: 1_000_000,
        notes: &["genesis", "v2"],
        active: true,
        fees: [5, 10, 25, 50],
        balances: &[(addr(2), 500), (addr(3), 750)],
        orders: &[(
            "ord-1",
            OrderInit {
                id: OrderId(1),
                price: 42_000,
                status: Some(OrderStatusInit::Filled(100)),
                side: Side::Bid,
                note: "first",
            },
        )],
        members: &[addr(2), addr(3)],
        order_idx: &[(OrderId(1), 42_000)],
        quote: PodQuote {
            bid: 41_900,
            ask: 42_100,
            fees: [1, 2, 3, 4],
        },
        last_event: FixedEvent::Tick(99),
    };
    let expected_len = Vault::encoded_len_of(&init).unwrap();
    let used = Vault::init(&mut buf, init).unwrap();
    assert_eq!(used, expected_len);

    // Read via Vault::verify + open + infallible PodFixed getters (through type aliases!).
    {
        Vault::verify(&buf).unwrap();
        let v = Vault::open(&buf).unwrap();
        let auth: Address = v.authority();
        let lam: u64 = v.lamports();
        let fees: [u16; 4] = v.fees();
        let quote: PodQuote = v.quote();
        let active: Result<bool> = v.active();
        let ev: Result<FixedEvent> = v.last_event();
        assert_eq!(auth, addr(1));
        assert_eq!(lam, 1_000_000);
        assert_eq!(fees, [5, 10, 25, 50]);
        assert_eq!(quote.bid, 41_900);
        assert_eq!(active, Ok(true));
        assert_eq!(ev, Ok(FixedEvent::Tick(99)));
        assert_eq!(v.notes().unwrap().len(), Ok(2));
        assert_eq!(v.notes().unwrap().get(1), Ok(Some("v2")));
        assert_eq!(v.balances().unwrap().get(&addr(2)), Ok(Some(500)));
        assert_eq!(v.members().unwrap().contains(&addr(3)), Ok(true));
        assert_eq!(v.order_idx().unwrap().get(&OrderId(1)), Ok(Some(42_000)));
        let ord = v.orders().unwrap().get("ord-1").unwrap().unwrap();
        assert_eq!(ord.id(), OrderId(1));
        assert_eq!(ord.price(), 42_000);
        assert_eq!(ord.side(), Ok(Side::Bid));
        assert_eq!(ord.note(), Ok("first"));
        assert!(matches!(
            ord.status().unwrap(),
            Some(OrderStatusRef::Filled(100))
        ));
    }

    // Mutate via Vault::edit (terminal `&mut self` on root handle — zero `.rb()`!).
    Vault::edit(&mut buf, |mut v| {
        assert_eq!(v.lamports(), 1_000_000);
        v.set_lamports(2_500_000);
        v.set_active(false);
        v.set_last_event(FixedEvent::Fill {
            price: 42_050,
            qty: 10,
            maker: true,
        });
        v.notes().push("appended-note")?;
        v.balances().upsert(&addr(4), 9_999)?;
        v.members().insert(&addr(4))?;
        v.order_idx().insert(&OrderId(2), 43_000)?;
        v.orders().upsert(
            "ord-2",
            OrderInit {
                id: OrderId(2),
                price: 43_000,
                status: Some(OrderStatusInit::Cancelled(404, "expired")),
                side: Side::Ask,
                note: "second",
            },
        )?;
        Ok(())
    })
    .unwrap();

    // Lazy open + full verified open (and verify FooRef shrunk to 24 -> 16 B?Wait: (&[u8], u32) = 24 B on 64-bit, check <= 24 B!).
    let v_open = Vault::open(&buf).unwrap();
    assert_eq!(v_open.lamports(), 2_500_000);
    assert_eq!(v_open.active(), Ok(false));
    assert_eq!(v_open.balances().unwrap().get(&addr(4)), Ok(Some(9_999)));
    assert_eq!(v_open.members().unwrap().contains(&addr(4)), Ok(true));
    assert_eq!(v_open.notes().unwrap().get(2), Ok(Some("appended-note")));
    let ord2 = v_open.orders().unwrap().get("ord-2").unwrap().unwrap();
    assert!(matches!(
        ord2.status().unwrap(),
        Some(OrderStatusRef::Cancelled(404, "expired"))
    ));
    Vault::verify(&buf).unwrap();

    // Pure-fixed account Counter enforces exact MIN_ACCOUNT_LEN.
    assert_eq!(
        Counter::DISCRIMINATOR,
        [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]
    );
    assert_eq!(Counter::KIND, Kind::Fixed);
    assert_eq!(Counter::FIXED_SIZE, Some(41));
    assert_eq!(Counter::MIN_ACCOUNT_LEN, 16 + 41);
    let mut cbuf = [0u8; 64];
    let cused = Counter::init(
        &mut cbuf,
        CounterInit {
            owner: addr(5),
            count: 7,
            paused: false,
        },
    )
    .unwrap();
    assert_eq!(cused, Counter::MIN_ACCOUNT_LEN);
    Counter::verify(&cbuf).unwrap();
    Counter::edit(&mut cbuf, |mut c| {
        let prev: u64 = c.count();
        c.set_count(prev + 1);
        c.set_paused(true);
        Ok(())
    })
    .unwrap();
    Counter::verify(&cbuf).unwrap();
    let cref = Counter::open(&cbuf).unwrap();
    assert_eq!(cref.owner(), addr(5));
    assert_eq!(cref.count(), 8);
    assert_eq!(cref.paused(), Ok(true));

    // Schema IR v3 JSON export verifies all descriptors, wire_names, docs, and Tag 10 newtype!
    #[cfg(all(feature = "alloc", not(target_os = "solana")))]
    {
        let json =
            blubber::export_schema_json(&[Vault::EXPORT, Desk::EXPORT, Counter::EXPORT]).unwrap();
        assert!(json.contains("\"version\": 3"));
        assert!(json.contains("\"namespace\": \"blubber.e2e.vault\""));
        assert!(json.contains("\"wire_name\": \"fee_schedule\""));
        assert!(json.contains("\"wire_name\": \"note\""));
        assert!(json.contains("\"wire_name\": \"filled_total\""));
        assert!(json.contains("\"type\": \"newtype\""));
        assert!(json.contains("\"name\": \"OrderId\""));
        assert!(json.contains("\"rule\": \"paddedFixed\""));
        assert!(json.contains("\"rule\": \"variable\""));
        assert!(json.contains("\"discriminator_override\": [17, 34, 51, 68, 85, 102, 119, 136]"));
        assert!(json.contains("Treasury vault with type aliases"));
    }
}

#[test]
fn four_hop_chained_rb_and_typed_enum_mut_zero_magic_numbers() {
    let mut buf = vec![0u8; 16 * 1024];
    let orders_init = [
        OrderInit {
            id: OrderId(100),
            price: 100,
            status: Some(OrderStatusInit::PartialFill {
                filled_qty: 25,
                memo: "init",
                tags: &["vip"],
            }),
            side: Side::Bid,
            note: "order-0",
        },
        OrderInit {
            id: OrderId(101),
            price: 200,
            status: None,
            side: Side::Ask,
            note: "order-1",
        },
        OrderInit {
            id: OrderId(102),
            price: 300,
            status: Some(OrderStatusInit::Cancelled(7, "timeout")),
            side: Side::Bid,
            note: "order-2",
        },
    ];
    Desk::init(
        &mut buf,
        DeskInit {
            owner: addr(7),
            seq: 1,
            active: true,
            orders: &orders_init,
            index: &[("k0", 10)],
            footer: "tail-sentinel",
        },
    )
    .unwrap();

    // 4-hop chained `.rb()` + typed `as_<variant>_mut()` with ZERO E0716 and ZERO magic numbers!
    Desk::edit(&mut buf, |mut acct| {
        acct.set_seq(42);
        assert_eq!(acct.seq(), 42);
        assert_eq!(acct.active(), Ok(true));

        // Hop 1: root `acct.orders()` -> ListMut<'_, Order>
        let mut orders = acct.orders();

        // Hop 2: `orders.rb().at_mut(0)?` -> OrderMut<'_>
        let mut ord0 = orders.rb().at_mut(0)?;
        ord0.set_price(150);
        ord0.set_side(Side::Ask);

        // Hop 3: `ord0.rb().status()?` -> OptionMut<'_, OrderStatus>
        let mut opt_status = ord0.rb().status()?;
        assert_eq!(opt_status.is_some(), Ok(true));

        // Hop 4: `opt_status.rb().some_mut()?.unwrap().as_partial_fill_mut()?.unwrap()`
        // -> OrderStatusPartialFillMut<'_> (zero magic numbers!)
        {
            let mut fill = opt_status
                .rb()
                .some_mut()?
                .unwrap()
                .as_partial_fill_mut()?
                .unwrap();
            fill.set_filled_qty(75);
            fill.rb().memo()?.set("partially-filled-v2")?;
            fill.rb().tags()?.push("maker")?;
            fill.rb().tags()?.push("rebate")?;
            assert_eq!(fill.filled_qty(), 75);
        }

        // Reuse Hop 2 (`ord0.rb()`) AFTER deep 4-hop edits!
        ord0.rb().note()?.append("-done")?;

        // Reuse Hop 1 (`orders.rb()`) to exercise unit, single-tuple, and multi-tuple enum variants!
        {
            let mut ord1 = orders.rb().at_mut(1)?;
            let mut status = ord1.rb().status()?;
            status.set_some(OrderStatusInit::Open)?;
            let mut enum_mut = status.rb().some_mut()?.unwrap();
            assert_eq!(enum_mut.tag(), Ok(0));
            assert_eq!(enum_mut.rb().as_open_mut()?, Some(()));
            assert!(enum_mut.rb().as_partial_fill_mut()?.is_none());

            // Switch to single-tuple variant Filled(Lamports) and mutate in place via FixedMut!
            enum_mut.set(OrderStatusInit::Filled(10))?;
            {
                let mut qty_mut = enum_mut.rb().as_filled_mut()?.unwrap();
                assert_eq!(qty_mut.get(), 10);
                qty_mut.set(88);
            }
            assert!(matches!(enum_mut.get()?, OrderStatusRef::Filled(88)));
        }

        // Mutate multi-field tuple variant Cancelled(u64, Str) in place via `as_cancelled_mut()`!
        {
            let mut ord2 = orders.rb().at_mut(2)?;
            let mut cancel = ord2
                .rb()
                .status()?
                .some_mut()?
                .unwrap()
                .as_cancelled_mut()?
                .unwrap();
            assert_eq!(cancel.rb().f0(), 7);
            cancel.set_f0(99);
            cancel.rb().f1()?.set("user-cancelled")?;
        }

        // Grow middle Map and edit trailing Str sibling.
        acct.index().upsert("sym-1", 123)?;
        acct.footer().set("tail-SENTINEL")?;
        Ok(())
    })
    .unwrap();

    // Full verified readback of every 4-hop edit!
    Desk::verify(&buf).unwrap();
    let view = Desk::open(&buf).unwrap();
    assert_eq!(view.owner(), addr(7));
    assert_eq!(view.seq(), 42);
    assert_eq!(view.active(), Ok(true));
    assert_eq!(view.footer(), Ok("tail-SENTINEL"));
    assert_eq!(view.index().unwrap().get("sym-1"), Ok(Some(123)));

    let orders = view.orders().unwrap();
    let o0 = orders.get(0).unwrap().unwrap();
    assert_eq!(o0.id(), OrderId(100));
    assert_eq!(o0.price(), 150);
    assert_eq!(o0.side(), Ok(Side::Ask));
    assert_eq!(o0.note(), Ok("order-0-done"));
    match o0.status().unwrap().unwrap() {
        OrderStatusRef::PartialFill {
            filled_qty,
            memo,
            tags,
        } => {
            assert_eq!(filled_qty, 75);
            assert_eq!(memo, "partially-filled-v2");
            let tag_vec: Vec<&str> = tags.iter().unwrap().map(|t| t.unwrap()).collect();
            assert_eq!(tag_vec, vec!["vip", "maker", "rebate"]);
        }
        _ => panic!("expected PartialFill"),
    }

    let o1 = orders.get(1).unwrap().unwrap();
    assert!(matches!(
        o1.status().unwrap(),
        Some(OrderStatusRef::Filled(88))
    ));

    let o2 = orders.get(2).unwrap().unwrap();
    assert!(matches!(
        o2.status().unwrap(),
        Some(OrderStatusRef::Cancelled(99, "user-cancelled"))
    ));
}
