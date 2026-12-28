# Blubber

Growable lists, strings, maps and sets inside one Solana account (`&mut [u8]`). You edit them straight in place with no heap allocator and no `unsafe`, backed by a byte engine mathematically proved in [Verus](https://github.com/verus-lang/verus).

I've been writing Solana programs since the first version of [Anchor](https://github.com/solana-foundation/anchor). Back then, if you wanted a map, the advice was one Program Derived Address (PDA) per entry - which works, until every instruction has to pass around a pile of extra accounts. Fixed-size account structs (`bytemuck`, Anchor zero-copy) make you guess a max length up front and pay rent (Solana's storage deposit) for empty slots. A 1,000-slot `u64` array locks 8,008 bytes even with 100 items inside; for those 100 items, Blubber takes 820 bytes. Borsh copies the whole account onto Solana's 32 KiB heap, where large maps and strings hit out-of-memory fast. When I worked on Star Atlas, we hit that wall hard enough to leave Anchor and build [Star Frame](https://github.com/staratlasmeta/star_frame).

So I built Blubber as a library instead of another framework. Put `#[blubber::account]` on a Rust struct and you get typed readers and editors over raw account bytes - through `blubber::pinocchio` in [Pinocchio](https://github.com/anza-xyz/pinocchio), inside Anchor via `account_info.try_borrow_mut_data()?`, or on any `&mut [u8]` slice in tests.

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Vault {
    pub authority: Address,
    pub fees_bps: [u16; 4],
    pub balances: FlatMap<Address, u64>,
    pub notes: ChunkedList<Str>,
}

fn main() -> blubber::Result<()> {
    let (from, to, fee) = (
        Address::new_from_array([1; 32]),
        Address::new_from_array([2; 32]),
        Address::new_from_array([3; 32]),
    );
    let mut data = [0u8; 512]; // Any &mut [u8] works here: Anchor, Pinocchio, or a plain buffer.
    Vault::init(&mut data, VaultInit {
        authority: from,
        fees_bps: [5, 10, 25, 50],
        balances: &[(from, 1_000), (to, 100), (fee, 0)],
        notes: &[],
    })?;

    Vault::edit(&mut data, |mut v| {
        // Borrow 3 map entries mutably at once with no unsafe or heap.
        let mut bal = v.balances();
        let [mut src, mut dst, mut treasury] = bal.get_disjoint_mut([&from, &to, &fee])?;
        src.set(src.get() - 100);
        dst.set(dst.get() + 99);
        treasury.set(treasury.get() + 1);
        // Then grow a chunked string list in the same account.
        v.notes().push("transfer")
    })?;

    let view = Vault::open_verified(&data)?;
    assert_eq!(view.balances()?.get(&to)?, Some(199));
    assert_eq!(view.notes()?.get(0)?, Some("transfer"));
    Ok(())
}
```

Any single operation that runs out of space or fails validation writes zero bytes. (Inside a multi-step closure on-chain, propagate errors with `?` so Solana rolls back earlier steps too.)

## Install

```bash
cargo add blubber --features pinocchio   # Pinocchio programs (Rust 1.89+ for all crates)
cargo add blubber                        # Anchor or plain &mut [u8] handlers
npm install blubber-client               # TypeScript client (< 12 KiB gzipped)
cargo install blubber-codegen            # Rust -> TypeScript + Codama generator
```

Jump straight to what you need:

- **Writing a Solana handler (or agent rules)** - Start at [`docs/agents.md`](docs/agents.md#find-the-task).
- **Full documentation map** - Open [`llms.txt`](llms.txt).
- **Building your first Pinocchio account** - Read [`docs/guide.md`](docs/guide.md#create-an-account).
- **Anchor handlers, PDA payers, `trim`, `close`, CPI locks or Borsh migrations** - Read [`docs/recipes.md`](docs/recipes.md).
- **Choosing open and validation modes** - Read [`docs/trust-model.md`](docs/trust-model.md#choose-a-load).
- **Full Solana programs (including an on-chain order book)** - See [`blubber-examples`](https://github.com/moshthepitt/blubber-examples).

## Pinocchio handler

On-chain, `blubber::pinocchio` enforces authorise-before-grow at compile time and keeps resizing, rent top-ups, CPI locks, trimming and closing explicit - nothing runs in `Drop`:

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
        // 1. Authorise BEFORE any resize or rent transfer CPI.
        .authorize(|q| guard::require_authority(q.authority(), &signer))?
        // 2. Ensure 8 spare bytes exist (skips resize + Rent::get() if already free).
        .grow(Grow::Spare {
            bytes: 8,
            payer: Payer::Signer { payer, system_program },
        })?
        // 3. Push in place and bump the header edit counter.
        .edit(|mut q| q.values().push(value))
}
```

Use `blubber::entrypoint!(process_instruction)` to declare a zero-heap Pinocchio 0.12 entrypoint, `blubber::guard` for signer, PDA, SPL Token and exact instruction-cursor checks, `.cpi_locked(...)` for a 2-CU reentrancy lock across Cross-Program Invocations (CPIs), `.trim(RefundPolicy::IfRentExempt(recipient))` to shrink and safely refund rent, `.close(recipient)` to write a permanent `[0xFF; 8]` tombstone before draining lamports, and `pinocchio::edit_pair` for atomic two-account edits.

## Collections

Pick the collection that fits your account size and access pattern:

- **`List<T>` (`FlatList<T>`)** - Compact flat list with zero extra overhead for fixed-width items or small variable lists.
- **`ChunkedList<T, B = 32>`** - Blocked variable list with 2-byte inner offsets (widening automatically to 4 bytes per chunk past 32 KiB) and per-chunk UTF-8 batching for `ChunkedList<Str>`, cutting rent on large string lists by ~14% vs flat offset tables.
- **`FlatMap<K, V>` / `FlatSet<K>`** - Compact sorted flat map and set for fixed-width keys (`Address`, integers, `[T; N]`, newtypes), supporting `get_disjoint_mut`, `extend_sorted` and `remove_sorted`.
- **`Map<K, V>` (`PagedMap<K, V, P = 2048>`) / `Set<K>` (`PagedSet<K, P = 2048>`)** - Supports both fixed keys and `Str` keys. Starts as a compact inline root with zero page padding while under 2 KiB, then promotes to a height 1 to 4 B+tree of 2 KiB pages so inserts and updates stay local to one page without shifting the whole account.

## Open modes and formal verification

You choose how much validation runs at the call site:

- **Lazy open (`open` / `edit`, default)** - Checks the 16-byte account header (discriminator, version, not closed, not CPI-locked, valid `used_len`) in `O(1)` time and bounds-checks each field as you touch it. Failed edits write zero bytes.
- **Path-checked open (`open_path_checked` / `read_path_checked`)** - Adds full root-to-leaf page, separator-key and slot checks on every `PagedMap` / `PagedSet` lookup in `O(log n)` time.
- **Checked open (`open_verified` / `edit_verified`)** - Scans every used byte against the full schema up front in `O(n)` time.

Every published Rust crate enforces `#![forbid(unsafe_code)]`, and all byte shifting lives inside `crates/blubber-core`. [Verus](https://github.com/verus-lang/verus) proves **669 items** in `blubber-core` under `--no-cheating` (0 errors, 0 skipped proofs), including unbounded schema-validity preservation across `splice`, backed by **102 [Kani](https://github.com/model-checking/kani) harnesses**, Miri strict-provenance checks, mutation testing and fuzzing. There isn't an external audit yet, though that's next on my list. [`ASSURANCE.md`](ASSURANCE.md) lists exact proof counts, commands and trust boundaries.

For SBF v3 and v0 stack budgets, comparison methodology and v0.6.0 cross-library numbers across 15 libraries, see [`docs/performance.md`](docs/performance.md), [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md) and [`benchmarks/compare/GAPS.md`](benchmarks/compare/GAPS.md).

## Rust to TypeScript in one command

`#[blubber::account]` emits compile-time export metadata (`const EXPORT`, stripped on Solana SBF). Export it from a host test with `blubber::export_schema_json` (requires `alloc`) and generate `schema.ts`, `@solana/kit` helpers and Codama (Solana IDL) adapters:

```bash
blubber-codegen --kit --out-ts ts/schema.ts schema.json
```

`blubber-client` bundles the decoder, encoder, checked-by-default view engine (`viewAccount` / `viewAccountUnchecked`) and SHA-256 identity helpers into one portable ESM entrypoint (`dist/index.js` under 12 KiB gzipped; zero Node built-ins), with optional subpaths `blubber-client/kit` and `blubber-client/json` (each under 2 KiB gzipped). Every generated account ends with `.assertContract({ discriminatorHex, minAccountLen, fixedPrefixLen })`, and `blubber-codegen --check` catches Rust/TypeScript drift in CI. See [`clients/typescript/README.md`](clients/typescript/README.md) and [`tools/blubber-codegen/README.md`](tools/blubber-codegen/README.md).

## Examples

If you want to see Blubber in full Solana programs, [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) has five Pinocchio programs and an Anchor drop-in library, including an on-chain order book, an AI-agent smart account, a token launchpad, a vault and an Anchor migration guide.

## Release status

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` (npm) and `blubber-codegen` (crates.io) are at **0.6.0**. See [`CHANGELOG.md`](CHANGELOG.md#060).

Not built yet: top-level enum account roots, float map keys, and an external security audit.

## Licence

Apache-2.0. See [`LICENSE`](LICENSE).
