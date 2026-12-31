# Blubber

Growable lists, strings, maps and sets inside one Solana account (`&mut [u8]`). Edited straight in place with zero heap allocation, zero `unsafe`, and a byte engine mathematically proved in [Verus](https://github.com/verus-lang/verus).

I've been writing Solana programs since the first version of [Anchor](https://github.com/solana-foundation/anchor). Back then, if you wanted a map, the advice was one Program Derived Address (PDA) per entry, which works until every instruction has to pass around a pile of extra accounts. Fixed-size account structs (`bytemuck`, Anchor zero-copy) make you guess a max length up front and lock rent (Solana's storage deposit) in empty slots. A 1,000-slot `u64` array burns 8,008 bytes even with 100 items inside; for those 100 items, Blubber takes 820 bytes. Borsh copies the whole account onto Solana's 32 KiB heap, where large maps and strings hit out-of-memory fast. When I worked on Star Atlas, we hit that wall hard enough to leave Anchor and build [Star Frame](https://github.com/staratlasmeta/star_frame).

So I built Blubber as a library instead of another framework. Put `#[blubber::account]` on a Rust struct and you get typed readers and in-place editors over raw account bytes: inside Anchor via `account_info.try_borrow_mut_data()?`, through `blubber::pinocchio` in [Pinocchio](https://github.com/anza-xyz/pinocchio), or on any `&mut [u8]` slice in tests. Add `verus` (`#[blubber::account(verus)]`) and your own protocol invariants verify straight on the compiled `&mut [u8]` wire bytes with zero mirror structs.

## The numbers (Solana SBF v3, 1,000 items)

Measured across 11 peer Solana serialisation and account libraries (15 benchmarked modes) on Mollusk / Agave SBF v3 ([full benchmarks](benchmarks/COMPARE.md)):

| Metric | Blubber `0.8.1` | Peers |
| --- | --- | --- |
| **Mainnet 32 KiB heap survival** | **16 / 18** ops pass (`0 B` heap on fixed & single-item ops) | Star Frame 15/18, Zeropod & Wincode 11/18, **Borsh 5/18 (13 OOM)** |
| **Account rent (100 map entries)** | **4,020 B** (`Map<Address, u64>`) | Sokoban 1,000-slot map **56,032 B** (~93% less rent) |
| **Account rent (1,000 x 8 B strings)** | **10,272 B** (`List<Str>`) | Borsh **12,004 B** (-14%), Star Frame **16,012 B** (-36%) |
| **`List<u64>` sum (`read_all`)** | **6,351 CU** (within 1.0% of raw `Bytemuck`) | Bytemuck 6,287, Star Frame 11,341, Borsh 23,479 |
| **`Map<Address, u64>` iterate sum** | **6,348 CU** (within 0.6% of `Zeropod`) | Zeropod 6,308, Wincode 6,370, Star Frame 11,343, Borsh 212,818 |
| **`Map<Address, u64>` lookup / insert / remove** | **452** / **1,159** / **863 CU** | Star Frame 536 / 1,534 / 826, **Borsh 188,940 / 292,445 / 291,440** |
| **Read all 1,000 strings (`List<Str>`)** | **143,502 CU** (#1 of 6 tested) | Wincode 178,439 (-20%), Star Frame 223,375 (-36%), Borsh 336,945 (-57%) |
| **Grow 1 string in 1,000-string list** | **3,577 CU** (#1 of 6 tested) | Star Frame 4,267 (-16%), **Borsh 367,098** (103x slower) |
| **Grow all 1,000 strings (`List<Str>`)** | **114,691 CU** (#1 of 6 tested) | Star Frame 202,916 (-43%, OOM at 32 KiB), Borsh 397,093 |
| **`unsafe` code & formal proofs** | **0 `unsafe`**, **827 Verus proofs**, **37 Kani**, **6-shard Miri** | Wincode 457, Bytemuck 332, Zeropod 173, Star Frame 164, Anchor slab 112 |

*Measured in default lazy open (`open` / `edit`). Blubber leads every tested library on all 5 variable-string read and growth ops (`List<Str>` grow all unique at 403,626 CU; `Map<Address, Str>` grow all unique at 649,054 CU) and matches raw fixed slices within 1.2% with 0 `unsafe`. See [full benchmarks](benchmarks/COMPARE.md).*

## Example

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Vault {
    pub authority: Address,
    pub balances: Map<Address, u64>,
    pub notes: List<Str>,
}

fn main() -> blubber::Result<()> {
    let (alice, bob) = (Address::new_from_array([1; 32]), Address::new_from_array([2; 32]));
    let mut data = [0u8; 512]; // Any &mut [u8] works: Anchor, Pinocchio, or a plain buffer.
    Vault::init(&mut data, VaultInit {
        authority: alice,
        balances: &[(alice, 1_000), (bob, 0)],
        notes: &[],
    })?;

    Vault::edit(&mut data, |mut vault| {
        let mut balances = vault.balances();
        let [mut from, mut to] = balances.get_disjoint_mut([&alice, &bob])?;
        from.set(from.get() - 100);
        to.set(to.get() + 100);
        vault.notes().push("settled")
    })?;

    Vault::verify(&data)?;
    let view = Vault::open(&data)?;
    assert_eq!(view.balances()?.get(&bob)?, Some(100));
    assert_eq!(view.notes()?.get(0)?, Some("settled"));
    Ok(())
}
```

If an edit runs out of space or hits bad bytes, Verus proves it writes zero bytes and never panics.

## Install

```bash
cargo add blubber --features pinocchio   # Pinocchio 0.12 programs (Rust 1.89+)
cargo add blubber                        # Anchor or plain &mut [u8] handlers
npm install blubber-client               # TypeScript client (under 10 KiB gzipped)
cargo install blubber-codegen            # Rust -> TypeScript + Codama generator
```

Jump straight to what you need:

- **Using Blubber inside Anchor:** Read the [Anchor handler recipe](docs/recipes.md#use-blubber-in-an-anchor-handler) or open the [Anchor drop-in example with live migrations](https://github.com/moshthepitt/blubber-examples/tree/main/examples/06-anchor-dropin).
- **Building a Pinocchio program:** Start at [`docs/guide.md`](docs/guide.md#create-an-account), then see [`docs/recipes.md`](docs/recipes.md) for PDA payers, rent refunds, safe close and CPI locks.
- **12 Solana examples (11 Pinocchio programs + 1 Anchor drop-in):** Browse [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) (a Percolator-class perpetual clearinghouse, a sparse bin CLMM, a Drift-mirror cross-margin engine, an on-chain CLOB, a 100-outcome prediction market, an ORE v4 clone, an AI-agent smart wallet, a plugin NFT/RPG asset, a launchpad, a claim vault, a starter board, and the Anchor drop-in library).
- **TypeScript client and codegen:** Read [`clients/typescript/README.md`](clients/typescript/README.md) and [`tools/blubber-codegen/README.md`](tools/blubber-codegen/README.md).
- **Open modes, proofs and compute budgets:** Read [`docs/trust-model.md`](docs/trust-model.md#choose-an-open-mode), [`ASSURANCE.md`](ASSURANCE.md#production-proofs-and-bounds), [`benchmarks/CU.md`](benchmarks/CU.md) and [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md).
- **Coding agents and handler rules:** Start at [`docs/agents.md`](docs/agents.md#find-the-task) or open [`llms.txt`](llms.txt).

## Collections

Three collections cover both fixed-width and variable-width data. Blubber picks the layout from your element and key types at compile time:

| Collection | Fixed types (e.g. `u64`, `Address`, fixed records) | Variable types (e.g. `Str`, variable records) |
| --- | --- | --- |
| `List<T>` | Packed flat layout with 0% extra rent overhead; `get_disjoint_mut`, `extend`, `swap_remove`, `fill` | 32-item chunked layout with compact 2-byte inner offsets and chunk-batched UTF-8 validation |
| `Map<K, V>` | Packed sorted flat layout; uniform `&key` lookup/mutation plus `get_disjoint_mut`, `binary_search`, `at_mut_by_index`, `extend_sorted`, `remove_sorted`, `fill_values` | 32-item chunked sorted layout for `Str` keys or variable values, keeping single-item inserts local (`8,401` CU at `n = 1,000`) |
| `Set<K>` | Packed sorted flat layout; uniform `&key` lookup/mutation plus `extend_sorted`, `remove_sorted` | 32-item chunked sorted layout for `Set<Str>` with batched UTF-8 validation |

## Pinocchio handler

On-chain, `blubber::pinocchio` gives you one persistent `Handle<'a, A>` (`40 B`) after mandatory authorization in `open`. There is no auth-bypass escape hatch, nothing hides in `Drop`, and every lifecycle action has one obvious method: `edit` / `edit_grow`, `reserve` / `trim`, `migrate`, `close` / `tombstone`, and `cpi_locked`.

```rust,no_run
use blubber::guard;
use blubber::pinocchio::{self, Payer};
use blubber::pinocchio_sdk::{AccountView, ProgramResult};
use blubber::prelude::*;

#[blubber::account]
pub struct Queue {
    pub authority: Address,
    pub values: List<u64>,
}

pub fn push(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
    value: u64,
) -> ProgramResult {
    let signer = *guard::require_signer(authority)?;
    let mut handle = pinocchio::open::<Queue>(state, program_id, |queue| {
        guard::require_authority(queue.authority(), &signer)
    })?;
    handle.edit_grow(Payer::Signer { payer, system_program }, |mut queue| {
        Ok(queue.values().push(value)?)
    })
}
```

- **Zero-heap entrypoint and domain-agnostic guards:** `blubber::entrypoint!` for Pinocchio 0.12, plus `blubber::guard` (7 guards for signers, PDAs, distinctness and programs, `guard::decode_ix` for typed `#[blubber::record]` instruction enums, and `IxCursor::take<T: Fixed>` for ad-hoc parsing). Token validation stays out of core; pair directly with Anza's `pinocchio-token` and `pinocchio-token-2022`.
- **CPI locks and multi-account edits:** `pinocchio::cpi_locked` locks 1 to 4 handles across a CPI, verifies no two handles point to the same account, and checks every header before unlocking any handle on return. Nested `first_handle.edit(|mut first| second_handle.edit(|mut second| ...))` edits multiple accounts cleanly in one transaction.
- **Surplus-safe rent recovery and safe close:** `handle.trim(Some(recipient))` refunds only the rent freed by shrinking (proved in Verus), so unsolicited SOL donations or CPI deposits stay untouched. `handle.close(recipient)` and `handle.tombstone(recipient)` write a permanent `[0xFF; 8]` closed marker before moving lamports.
- **Stale-byte-proof migrations:** `handle.migrate::<New>` checks identical variable tails at compile time, requires exhaustive `New::Prefix` construction, zero-fills prefix and trailing spare bytes, validates `New`, increments `edit_gen`, and writes the new discriminator last.

## Prove your own program straight on `&mut [u8]`

Most Solana formal verification proves a simplified mirror struct and leaves the real byte layout unverified. Blubber flips that. Add `verus` to the macros you already write:

- `#[blubber::account(verus)]`
- `#[blubber::record(fixed, verus)]`
- `#[blubber::newtype(verus)]`

Blubber emits Verus-verified stateless `&[u8]` / `&mut [u8]` accessors, collection mutators, and mathematical specs directly on your account types, backed by `blubber-core`'s proved framing theorems. Call your proved transition straight from `handle.edit_bytes(...)` with zero mirror structs, zero `unsafe`, and zero cloud provers.

## Verification and TypeScript

- **One `verify` verb:** Default lazy `open` / `edit` (`O(1)` 16-byte header check plus on-demand path validation) paired with explicit `verify` (`A::verify`, `pinocchio::verify`, `handle.verify()`) for full `O(n)` scans. See [`docs/trust-model.md`](docs/trust-model.md#choose-an-open-mode).
- **Verified core, offline and reproducible:** Every published crate enforces `#![forbid(unsafe_code)]`. Verus checks **827 items** (`699` in `blubber-core` + `128` in `tests/verus-consumer`) under `--no-cheating --rlimit 60` (`0` errors, `0` skipped), alongside **37 Kani harnesses**, 6-shard Miri (Stacked and Tree Borrows), mutation testing, fuzzing, and SBF v3/v0 stack frames `<= 3,840 B`. See [`ASSURANCE.md`](ASSURANCE.md#production-proofs-and-bounds).
- **Rust to TypeScript:** Export `blubber-schema.json` from a host test with `blubber::export_schema_json` (or `export_schema_json_with_types` to include standalone instruction enums and records; `alloc` feature), then run `blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json`. `blubber-client` ships as one ESM bundle (under `10 KiB` gzipped, no Node built-ins, 2 pure-JS deps: `@noble/hashes` and `@scure/base`) with lazy views by default, `viewVerified` for full upfront scans, `.encode` / `.decode` / `.tryDecode` / `.codec` on every schema, tombstone filtering by default in `kitRegistry.fetchProgram`, and `kitInstruction` in `blubber-client/kit` (`kit` and `json` subpaths are under 2 KiB gzipped each).

## Release status

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` (npm) and `blubber-codegen` (crates.io) are at **0.8.1**. See [`CHANGELOG.md`](CHANGELOG.md).

Out of scope by design: top-level enum account roots, float map keys, and protocol-specific DeFi/SPL logic in core.

## Licence

Apache-2.0. See [`LICENSE`](LICENSE).
