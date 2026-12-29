# Blubber

Growable lists, strings, maps and sets inside one Solana account (`&mut [u8]`). Edited in place with no heap allocator and no `unsafe`, backed by a byte engine proved in [Verus](https://github.com/verus-lang/verus). Works in **Anchor**, **Pinocchio**, or any `&mut [u8]` slice.

I've been writing Solana programs since Anchor v0.1. Fixed zero-copy structs make you guess a max size up front and pay rent for empty slots; Borsh copies the whole account onto Solana's 32 KiB heap and hits out-of-memory fast; one PDA (program-owned address) per map entry forces every instruction to pass a pile of extra accounts. On Star Atlas we hit that wall hard enough to leave Anchor and build [Star Frame](https://github.com/staratlasmeta/star_frame). I built Blubber so you don't have to switch frameworks to fix account layout — it's just a Rust library.

## The numbers (Solana SBF, 1,000 items)

Measured across 11 peer Solana serialisation and account libraries (15 benchmarked modes) on Mollusk 0.17.1 / Agave 4.4.1 ([full benchmarks](benchmarks/COMPARE.md)):

| Metric | Blubber | Peers |
| --- | --- | --- |
| **Mainnet 32 KiB heap survival** | **16 / 18** ops pass (0 B heap on fixed & single-item ops) | Star Frame 15/18 · Zeropod & Wincode 11/18 · **Borsh 5/18 (13 OOM)** |
| **Account rent (100 map entries)** | **4,020 B** (`FlatMap<Address, u64>`) | Sokoban 1,000-slot map **56,032 B** (~93% less rent) |
| **Account rent (1,000 × 8 B strings)** | **10,272 B** (`ChunkedList<Str>`) | Borsh **12,004 B** (-14%) · Star Frame **16,012 B** (-36%) |
| **`List<u64>` sum (CU — compute units)** | **6,353 CU** (#1 of 10 tested) | Anchor fixed array 10,277 · Bytemuck 10,294 · Borsh 27,480 |
| **`Map<Address, u64>` lookup** | **488 CU** (middle key) | Star Frame 537 · Manifest 572 · **Borsh 188,940** (387× slower) |
| **Grow 1 string in 1,000-string list** | **4,255 CU** (#1 of 7 tested) | Star Frame 4,268 · **Borsh 367,098** (86× slower) |
| **`unsafe` code & proofs** | **0 `unsafe`** · **669 Verus proofs** · 102 Kani harnesses | Wincode 457 · Bytemuck 332 · Zeropod 173 · Star Frame 164 · Anchor fixed array 112 |

*Lazy open (`read` / `edit`). Blubber leads all tested peers on 7 of 18 core ops and trades single-item fixed-insert speed against specialised trees and arrays — see [full benchmarks](benchmarks/COMPARE.md) and [where Blubber trails](benchmarks/COMPARE.md#where-blubber-trails).*

## What it looks like

Put `#[blubber::account]` on a normal Rust struct and edit collections straight inside `&mut [u8]`:

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Vault {
    pub authority: Address,
    pub balances: FlatMap<Address, u64>,
    pub notes: ChunkedList<Str>,
}

fn main() -> blubber::Result<()> {
    let (alice, bob) = (Address::new_from_array([1; 32]), Address::new_from_array([2; 32]));
    let mut data = [0u8; 512];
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

If an edit runs out of space or hits bad bytes, Verus proves it writes **zero bytes** and never panics.

## Install

```bash
cargo add blubber --features pinocchio   # Pinocchio 0.12 programs (Rust 1.89+)
cargo add blubber                        # Anchor or plain &mut [u8] handlers
npm install blubber-client               # TypeScript client (< 12 KiB gzipped)
cargo install blubber-codegen            # Rust -> TypeScript + Codama generator
```

## Pick your path

- **Already on Anchor?** Keep Anchor and drop Blubber onto `try_borrow_mut_data()?` — see the [Anchor recipe](docs/recipes.md#use-blubber-in-an-anchor-handler) and the [Anchor drop-in example + live migrations](https://github.com/moshthepitt/blubber-examples/tree/main/examples/06-anchor-dropin).
- **Building with Pinocchio?** Start with the [Pinocchio guide](docs/guide.md#create-an-account), then grab patterns for PDA payers, rent refunds, safe account close and CPI (cross-program call) locks in [recipes](docs/recipes.md).
- **Want full Solana programs?** Browse [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) — an on-chain order book, a single-PDA AI-agent wallet, a launchpad, a claim vault, a starter board, and the Anchor drop-in library.
- **Need a TypeScript frontend or indexer?** Generate typed clients in one command — see [`blubber-client`](clients/typescript/README.md) and [`blubber-codegen`](tools/blubber-codegen/README.md).
- **Auditing safety, open modes or compute budgets?** Read [`docs/trust-model.md`](docs/trust-model.md#choose-an-open-mode), [`ASSURANCE.md`](ASSURANCE.md#production-proofs-and-bounds), [`benchmarks/CU.md`](benchmarks/CU.md) and [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md).
- **Using a coding agent?** Point it at [`docs/agents.md`](docs/agents.md#find-the-task) and [`llms.txt`](llms.txt).

## Collections

| Collection | Best for | Key behaviour |
| --- | --- | --- |
| `List<T>` (`FlatList<T>`) | Fixed-width items or small variable lists | Zero extra overhead; supports `get_disjoint_mut` on fixed items |
| `ChunkedList<T, B = 32>` | Medium to large lists of strings or variable records | 32-item chunks cut large string-list rent by ~14% vs flat offset tables |
| `FlatMap<K, V>` / `FlatSet<K>` | Sorted maps and sets with fixed-width keys (`Address`, ints, `[T; N]`) | Compact sorted layout; supports `get_disjoint_mut`, `extend_sorted`, `remove_sorted` |
| `Map<K, V>` (`PagedMap`) / `Set<K>` (`PagedSet`) | Large maps or sets, or any map with `Str` keys | Compact while under 2 KiB, then splits into 2 KiB B+tree pages so edits stay local |

## Pinocchio handler

On-chain, `blubber::pinocchio` enforces authorise-before-grow at compile time and keeps resizes, rent top-ups, trimming and closing explicit — nothing runs in `Drop`:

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
        .edit(|mut queue| queue.values().push(value))
}
```

- **Zero-heap entrypoint & guards:** `blubber::entrypoint!` for Pinocchio 0.12, plus `blubber::guard` for signers, PDAs, SPL Token accounts and instruction-data checks.
- **Safe CPIs & multi-account edits:** `.cpi_locked(...)` locks the account across a CPI for 2 CU and re-verifies on return; `pinocchio::edit_pair` edits two accounts together.
- **Explicit rent recovery:** `.trim(RefundPolicy::IfRentExempt(recipient))` shrinks and refunds spare rent; `.close(recipient)` writes a permanent closed marker (`[0xFF; 8]`) before draining lamports.

## Open modes, verification & TypeScript

- **Three open modes:** Lazy (`open` / `edit`, default `O(1)` header check), path-checked (`open_path_checked`, `O(log n)` B+tree check), or verified (`open_verified` / `edit_verified`, full `O(n)` scan). Pick yours in [`docs/trust-model.md`](docs/trust-model.md#choose-an-open-mode).
- **Formally proved core:** Every published crate forbids `unsafe`. Verus proves **669 items** in `blubber-core` under `--no-cheating` (0 errors, 0 skipped proofs), backed by **102 Kani harnesses**, Miri, mutation tests and fuzzing — see [`ASSURANCE.md`](ASSURANCE.md#production-proofs-and-bounds).
- **Zero-drift TypeScript:** Export `blubber-schema.json` from a host test with `blubber::export_schema_json` (`alloc` feature), then run `blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json`. `blubber-client` ships as a single JS/TS bundle (< 12 KiB gzipped; browser, Node, Bun and Deno) with `blubber-client/kit` and `blubber-client/json` (< 2 KiB each). Run `blubber-codegen --check` in CI to catch drift.

## Release status

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` (npm) and `blubber-codegen` (crates.io) are at **0.6.0**. See [`CHANGELOG.md`](CHANGELOG.md#060).

Not built yet: top-level enum account roots, float map keys, and an external security audit.

## Licence

Apache-2.0. See [`LICENSE`](LICENSE).
