# Blubber

Growable lists, strings and maps inside one Solana account (`&mut [u8]`). You edit them straight in place with no heap allocator and no `unsafe`, backed by a byte engine mathematically proved in [Verus](https://github.com/verus-lang/verus).

I've been writing Solana programs since the first version of [Anchor](https://github.com/solana-foundation/anchor). Back then, if you wanted a map, the advice was one Program Derived Address (PDA) per entry - which works, until every instruction has to pass around a pile of extra accounts. Fixed-size account structs (`bytemuck`, Anchor zero-copy) make you guess a max length up front and pay rent (Solana's storage deposit) for empty slots. A 1,000-slot `u64` array locks 8,008 bytes even with 100 items inside; for those 100 items, Blubber takes 816 bytes. Borsh copies the whole account onto Solana's 32 KiB heap, where large maps and strings hit out-of-memory fast. When I worked on Star Atlas, we hit that wall hard enough to leave Anchor and build [Star Frame](https://github.com/staratlasmeta/star_frame).

So I built Blubber as a library instead of another framework. Put `#[blubber::account]` on a Rust struct and you get typed readers and editors over raw account bytes - through `blubber::pinocchio` in [Pinocchio](https://github.com/anza-xyz/pinocchio), inside Anchor via `account_info.try_borrow_mut_data()?`, or on any `&mut [u8]` slice in tests.

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Vault {
    pub authority: Address,
    pub fees_bps: [u16; 4],
    pub balances: Map<Address, u64>,
    pub notes: List<Str>,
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

    Vault::edit(&mut data, |v| {
        // Borrow 3 map entries mutably at once with no unsafe or heap.
        let mut bal = v.balances().fixed_mut()?;
        let [mut src, mut dst, mut treasury] = bal.get_disjoint_mut([&from, &to, &fee])?;
        src.update(|x| *x -= 100)?;
        dst.update(|x| *x += 99)?;
        treasury.update(|x| *x += 1)?;
        // Then grow a string list in the same account.
        v.notes().push("transfer")
    })?;

    let view = Vault::read(&data)?;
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
npm install blubber-client               # TypeScript client (< 8 KiB gzipped)
cargo install blubber-codegen            # Rust -> TypeScript + Codama generator
```

Jump straight to what you need:

- **Writing a Solana handler (or agent rules)** - Start at [`docs/agents.md`](docs/agents.md#find-the-task).
- **Full documentation map** - Open [`llms.txt`](llms.txt).
- **Building your first Pinocchio account** - Read [`docs/guide.md`](docs/guide.md#create-an-account).
- **Anchor handlers, PDA payers, `trim`, `close` or Borsh migrations** - Read [`docs/recipes.md`](docs/recipes.md).
- **Choosing checked vs unchecked loads** - Read [`docs/trust-model.md`](docs/trust-model.md#choose-a-load).
- **Full Solana programs (including an on-chain order book)** - See [`blubber-examples`](https://github.com/moshthepitt/blubber-examples).

## Pinocchio handler

On-chain, `blubber::pinocchio` handles owner checks, resizing and rent top-ups explicitly - nothing runs in `Drop`. Authorise first, then grow only when spare bytes (`data_len - used_len`) run short:

```rust,no_run
use blubber::pinocchio::{self, Grow, Payer};
use blubber::pinocchio_sdk::{error::ProgramError, AccountView, ProgramResult};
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
    if !authority.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    // 1. Authorise before any resize or rent transfer (Cross-Program Invocation).
    pinocchio::read_unchecked::<Queue>(state, program_id, |q| {
        if q.authority() != *authority.address() {
            return Err(ErrorKind::Unauthorized.into());
        }
        Ok(())
    })?;
    // 2. Ensure 8 spare bytes exist (skips resize + Rent::get() if already free), then push.
    pinocchio::edit::<Queue>(
        state,
        program_id,
        Grow::Spare {
            bytes: 8,
            payer: Payer::Signer { payer, system_program },
        },
        |q| q.values().push(value),
    )?;
    Ok(())
}
```

Shrinking a collection only frees logical bytes. Call `pinocchio::trim` when you want to shrink the account and refund rent, and `pinocchio::close` to drain lamports and close it.

## By the numbers

Measured on Solana SBF v3 (Solana's on-chain bytecode target; Mollusk 0.17.1, Agave 4.4.1, CU = compute units, 1,000 items unless noted; whole-collection rewrite rows use a 256 KiB test heap):

| Workload | Blubber v0.5 (lazy) | Comparison |
| --- | --- | --- |
| Account size (`List<u64>`, 100 items) | **816 B** | 8,008 B (`bytemuck` 1,000-slot array) |
| Mainnet 32 KiB heap survival (`n = 1,000`) | **16 / 18 ops pass** (0 B heap on fixed/single ops) | 15/18 Star Frame, 11/18 Zeropod & Wincode, 5/18 Borsh |
| Sum `List<u64>` (`n = 1,000`) | **6,488 CU** | 10,294 CU (`bytemuck`), 17,341 CU (Star Frame) |
| Grow every string in `List<Str>` (`n = 1,000`, 256 KiB heap) | **87,117 CU** | 202,917 CU (Star Frame), 397,093 CU (Borsh) |
| Rewrite every string in `Map<Address, Str>` (`n = 1,000`, 256 KiB heap) | **555,783 CU** | 878,112 CU (Zeropod); Borsh hits out-of-memory |

Where Blubber loses: fixed-slot arrays and red-black trees still beat packed sorted arrays on single-item lookups and random mid-collection inserts. That's the trade-off. Every case where a peer beats Blubber by more than 1.5x is listed in [`benchmarks/compare/GAPS.md`](benchmarks/compare/GAPS.md), alongside the full SBF v3 and v0 tables in [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md) and [`docs/performance.md`](docs/performance.md).

## Explicit loads and formal verification

You always choose the load policy at the call site:

- **`read` / `edit`** - Scans all used bytes against the schema before your closure runs.
- **`read_unchecked` / `edit_unchecked`** - Checks the 12-byte header up front and validates each variable field as you touch it. Use it only when you know only Blubber has written to the account under this schema.

Every published Rust crate enforces `#![forbid(unsafe_code)]`, and all byte shifting lives inside `crates/blubber-core`. [Verus](https://github.com/verus-lang/verus) proves 762 items in `blubber-core` under `--no-cheating` (zero skipped proofs), backed by [Kani](https://github.com/model-checking/kani) bounded model checking, Miri pointer-aliasing checks, mutation testing and fuzzing. There isn't an external audit yet, though that's next on my list. [`ASSURANCE.md`](ASSURANCE.md) lists exact proof counts, commands and trust boundaries.

## Rust to TypeScript in one command

`#[blubber::account]` emits compile-time metadata (`const META`, stripped on Solana SBF). Export it from a host test with `blubber::meta::export_schema_json` (requires `alloc`) and generate `schema.ts`, `@solana/kit` helpers and Codama (Solana IDL) adapters:

```bash
blubber-codegen --kit --out-ts ts/schema.ts schema.json
```

The `blubber-client` core stays under 8 KiB gzipped with zero Node built-ins and matches Rust's error codes and byte offsets. Every generated account ends with `.assertContract({ discriminatorHex, minAccountLen })`, and `blubber-codegen --check` catches Rust/TypeScript drift in CI. See [`clients/typescript/README.md`](clients/typescript/README.md) for `memcmp` (byte-range equality) filters, fixed-prefix RPC fetches, lazy zero-copy views (`blubber-client/view`) and lossless JSON (`blubber-client/json`), and [`tools/blubber-codegen/README.md`](tools/blubber-codegen/README.md) for CLI flags.

## Examples

If you want to see Blubber in full programs, [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) has four Pinocchio examples - including an on-chain order book that settles fills inline with no off-chain crank, sweeping 10 fills in 12,159 CU and reclaiming idle rent in 894 CU.

## Release status

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` (npm) and `blubber-codegen` (crates.io) are at **0.5.0**. See [`CHANGELOG.md`](CHANGELOG.md#050).

Not built yet: top-level enum account roots, string or float map keys, and `[T; N]` schema fields where `T` rejects some bit patterns (such as `[bool; N]` or `[f32; N]`; those implement `Fixed` only). Next up are those string map keys, sets, cheaper single lookups and edits, and an external audit.

## Licence

Apache-2.0. See [`LICENSE`](LICENSE).
