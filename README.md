# Blubber

Growable lists, strings, maps and sets inside one Solana account (`&mut [u8]`). You edit them straight in place with no heap allocator and no `unsafe`, backed by a byte engine mathematically proved in [Verus](https://github.com/verus-lang/verus).

I've been writing Solana programs since the first version of [Anchor](https://github.com/solana-foundation/anchor). Back then, if you wanted a map, the advice was one Program Derived Address (PDA) per entry, which works until every instruction has to pass around a pile of extra accounts. Fixed-size account structs (`bytemuck`, Anchor zero-copy) make you guess a max length up front and pay rent (Solana's storage deposit) for empty slots. A 1,000-slot `u64` array locks 8,008 bytes even with 100 items inside; for those 100 items, Blubber takes 820 bytes. Borsh copies the whole account onto Solana's 32 KiB heap, where large maps and strings hit out-of-memory fast. When I worked on Star Atlas, we hit that wall hard enough to leave Anchor and build [Star Frame](https://github.com/staratlasmeta/star_frame).

So I built Blubber as a library instead of another framework. Put `#[blubber::account]` on a Rust struct and you get typed readers and editors over raw account bytes: inside Anchor via `account_info.try_borrow_mut_data()?`, through `blubber::pinocchio` in [Pinocchio](https://github.com/anza-xyz/pinocchio), or on any `&mut [u8]` slice in tests.

## The numbers (Solana SBF v3, 1,000 items)

Measured across 11 peer Solana serialisation and account libraries (15 benchmarked modes) on Mollusk 0.17.1 / Agave 4.4.1 ([full benchmarks](benchmarks/COMPARE.md)):

| Metric | Blubber v0.7 | Peers |
| --- | --- | --- |
| **Mainnet 32 KiB heap survival** | **16 / 18** ops pass (0 B heap on fixed & single-item ops) | Star Frame 15/18, Zeropod & Wincode 11/18, **Borsh 5/18 (13 OOM)** |
| **Account rent (100 map entries)** | **4,020 B** (`Map<Address, u64>`) | Sokoban 1,000-slot map **56,032 B** (~93% less rent) |
| **Account rent (1,000 x 8 B strings)** | **10,272 B** (`List<Str>`) | Borsh **12,004 B** (-14%), Star Frame **16,012 B** (-36%) |
| **`List<u64>` sum (`read_all`)** | **6,351 CU** (within 1.0% of raw `Bytemuck`) | Bytemuck 6,287, Star Frame 11,341, Borsh 23,479 |
| **`Map<Address, u64>` iterate sum** | **6,348 CU** (within 0.6% of `Zeropod`) | Zeropod 6,308, Wincode 6,370, Star Frame 11,343, Borsh 212,818 |
| **`Map<Address, u64>` lookup / insert / remove** | **452** / **1,159** / **863 CU** | Star Frame 536 / 1,534 / 826, **Borsh 188,940 / 292,445 / 291,440** |
| **Read all 1,000 strings (`List<Str>`)** | **143,502 CU** (#1 of 6 tested) | Wincode 178,439 (-20%), Star Frame 223,375 (-36%), Borsh 336,945 (-57%) |
| **Grow 1 string in 1,000-string list** | **3,577 CU** (#1 of 6 tested) | Star Frame 4,267 (-16%), **Borsh 367,098** (103x slower) |
| **Grow all 1,000 strings (`List<Str>`)** | **114,691 CU** (#1 of 6 tested) | Star Frame 202,916 (-43%, OOM at 32 KiB), Borsh 397,093 |
| **`unsafe` code & formal proofs** | **0 `unsafe`**, **429 Verus proofs**, **100 Kani harnesses** | Wincode 457, Bytemuck 332, Zeropod 173, Star Frame 164, Anchor slab 112 |

*Measured in default lazy open (`open` / `edit`). Blubber leads all tested peers on all 5 variable-string read and growth ops (including `List<Str>` grow all unique at 403,626 CU and `Map<Address, Str>` grow all unique at 649,054 CU) and matches raw fixed slices within 1.2% with 0 `unsafe`. See [full benchmarks](benchmarks/COMPARE.md) and [where Blubber trails](benchmarks/COMPARE.md#where-blubber-trails).*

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

    let view = Vault::open_verified(&data)?;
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
npm install blubber-client               # TypeScript client (~9.9 KiB gzipped)
cargo install blubber-codegen            # Rust -> TypeScript + Codama generator
```

Jump straight to what you need:

- **Using Blubber inside Anchor:** Read the [Anchor handler recipe](docs/recipes.md#use-blubber-in-an-anchor-handler) or open the [Anchor drop-in example with live migrations](https://github.com/moshthepitt/blubber-examples/tree/main/examples/06-anchor-dropin).
- **Building a Pinocchio program:** Start at [`docs/guide.md`](docs/guide.md#create-an-account), then see [`docs/recipes.md`](docs/recipes.md) for PDA payers, rent refunds, safe account close and CPI (cross-program call) locks.
- **Full Solana programs:** Browse [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) (an on-chain order book, an AI-agent smart account, a launchpad, a claim vault, a starter board and the Anchor drop-in library).
- **TypeScript client and codegen:** Read [`clients/typescript/README.md`](clients/typescript/README.md) and [`tools/blubber-codegen/README.md`](tools/blubber-codegen/README.md).
- **Open modes, proofs and compute budgets:** Read [`docs/trust-model.md`](docs/trust-model.md#choose-an-open-mode), [`ASSURANCE.md`](ASSURANCE.md#production-proofs-and-bounds), [`benchmarks/CU.md`](benchmarks/CU.md) and [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md).
- **Coding agents and handler rules:** Start at [`docs/agents.md`](docs/agents.md#find-the-task) or open [`llms.txt`](llms.txt).

## Collections

Three unified collections cover both fixed-width and variable-width data. Blubber picks the layout automatically from your element and key types:

| Collection | Fixed types (e.g. `u64`, `Address`, fixed records) | Variable types (e.g. `Str`, variable records) |
| --- | --- | --- |
| `List<T>` | Packed flat layout with 0% extra rent overhead; supports `get_disjoint_mut`, `extend`, `swap_remove`, `fill` | 32-item chunked layout with compact 2-byte inner offsets and chunk-batched UTF-8 validation |
| `Map<K, V>` | Packed sorted flat layout; uniform `&key` lookup/mutation plus `get_disjoint_mut`, `extend_sorted`, `remove_sorted`, `fill_values` | 32-item chunked sorted layout for `Str` keys or variable values, keeping single-item inserts local (`8,401` CU at `n = 1,000`) |
| `Set<K>` | Packed sorted flat layout; uniform `&key` lookup/mutation plus `extend_sorted`, `remove_sorted` | 32-item chunked sorted layout for `Set<Str>` with batched UTF-8 validation |

## Pinocchio handler

On-chain, `blubber::pinocchio` enforces authorise-before-grow at compile time, uses concrete `Result<R, ProgramError>` closures (no manual `-> ProgramResult` annotations needed), and keeps resizes, rent top-ups, trimming and closing explicit: nothing runs in `Drop`.

```rust,no_run
use blubber::guard;
use blubber::pinocchio::{self, Grow, Payer};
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
    pinocchio::account::<Queue>(state, program_id)
        .authorize(|queue| guard::require_authority(queue.authority(), &signer))?
        .grow(Grow::Spare {
            bytes: 8,
            payer: Payer::Signer { payer, system_program },
        })?
        .edit(|mut queue| Ok(queue.values().push(value)?))
}
```

- **Zero-heap entrypoint and guards:** `blubber::entrypoint!` for Pinocchio 0.12, plus `blubber::guard` for signers, PDAs, SPL Token accounts and instruction-data checks. The compiled `blubber-quickstart` SBF v3 program is `48,192 B` `.text` with a `960 B` peak stack frame.
- **CPI locks and two-account edits:** `.cpi_locked(...)` locks the account across a CPI for 2 CU and re-verifies on return; `pinocchio::edit_pair` edits two accounts together.
- **Explicit rent recovery:** `.edit_and_trim(RefundPolicy::IfRentExempt(recipient), ...)` or `.trim(...)` shrinks and refunds spare rent; `.close(recipient)` writes a permanent closed marker (`[0xFF; 8]`) before draining lamports.

## Open modes, verification and TypeScript

- **Two open modes:** Lazy (`open` / `edit`, default `O(1)` 16-byte header check plus on-demand checks on touched fields) or verified (`open_verified` / `edit_verified`, full `O(n)` scan of all active bytes). See [`docs/trust-model.md`](docs/trust-model.md#choose-an-open-mode).
- **Formally proved core:** Every published crate enforces `#![forbid(unsafe_code)]`. Verus proves **429 items** in `blubber-core` under `--no-cheating` (0 errors, 0 skipped proofs), backed by **100 Kani harnesses** (0 failures), 6-shard Miri (Stacked and Tree Borrows), mutation tests, fuzzing, and SBF v3/v0 stack frames `<= 1,792 B` (hard gate `<= 3,840 B`). See [`ASSURANCE.md`](ASSURANCE.md#production-proofs-and-bounds).
- **Rust to TypeScript:** Export `blubber-schema.json` from a host test with `blubber::export_schema_json` (`alloc` feature), then run `blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json`. `blubber-client` ships as one JS/TS bundle (`~9.9 KiB` / `10,197 B` gzipped, no Node built-ins, 2 pure-JS deps: `@noble/hashes` and `@scure/base`; browser, Node, Bun and Deno) with lazy `view` / `viewAccount` by default, `viewVerified` / `viewAccountVerified` for full upfront scans, and `blubber-client/kit` and `blubber-client/json` under 2 KiB each. Run `blubber-codegen --check` in CI to catch drift.

## Release status

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` (npm) and `blubber-codegen` (crates.io) are at **0.7.0**. See [`CHANGELOG.md`](CHANGELOG.md).

Not built yet: top-level enum account roots, float map keys, and an external security audit.

## Licence

Apache-2.0. See [`LICENSE`](LICENSE).
