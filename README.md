# Blubber

Blubber is a Rust library for Solana programs that stores growable lists, strings and maps inside one account (`&mut [u8]`) and edits them in place through a formally verified core that leaves your bytes untouched if an edit fails.

I've been writing Solana programs since the first version of [Anchor](https://github.com/solana-foundation/anchor). Back then, if you wanted a map, the advice was one Program Derived Address (PDA) per entry - which works, until every instruction and client call has to pass around all those extra accounts.

The other options have their own costs. [`bytemuck`](https://github.com/Lokathor/bytemuck) and Anchor zero-copy make you pick a maximum length up front and pay rent (Solana's per-byte storage deposit) for empty slots: a fixed-capacity list sized for 1,000 `u64` entries reserves 8,008 bytes even when holding 100 items, whereas Blubber uses 816 bytes. [Borsh](https://github.com/near/borsh-rs) copies the whole account onto the heap and writes it back on every instruction. When I worked on the Star Atlas programs, we needed variable-size types badly enough to leave Anchor and build a new framework, [Star Frame](https://github.com/staratlasmeta/star_frame).

So I built Blubber as a library instead. You declare an account struct with `#[blubber::account]` using scalars, fixed arrays (`[T; N]` where every bit pattern is valid), `List`, `Str`, `Map`, `Option`, `FixedOption`, nested `#[blubber::record]` structs or nested enums. Blubber generates typed readers and editors directly over `&mut [u8]`. It includes an optional `pinocchio` module for [Pinocchio](https://github.com/anza-xyz/pinocchio), and works inside Anchor through `account_info.try_borrow_mut_data()?` with no wrapper types required.

## Install

Run `cargo add blubber --features pinocchio` on Rust 1.89.0 or newer (or `cargo add blubber` for Anchor and plain `&mut [u8]` handlers; add `alloc` on the host if you export schema JSON). For TypeScript clients, run `npm install blubber-client`. To generate TypeScript schemas and Codama adapters from exported Rust metadata, run `cargo install blubber-codegen`.

Jump straight to what you're doing:

- **Building a Solana handler or picking crate features** - Read the [guide](docs/guide.md#create-an-account) or [recipes](docs/recipes.md) (including [Anchor handlers](docs/recipes.md#use-blubber-in-an-anchor-handler) and [Borsh migrations](docs/recipes.md#migrate-a-borsh-account)).
- **Choosing checked vs unchecked loads** - Read the [trust model](docs/trust-model.md#choose-a-load).
- **Wiring a TypeScript client or Codama adapter** - Read [`blubber-codegen`](tools/blubber-codegen/README.md) and [`blubber-client`](clients/typescript/README.md).
- **Inspecting compute-unit benchmarks or proof scope** - Read [`docs/performance.md`](docs/performance.md#find-the-numbers) and [`ASSURANCE.md`](ASSURANCE.md#find-a-claim).
- **Working as a coding agent** - Start at [`docs/agents.md`](docs/agents.md#find-the-task) or [`llms.txt`](llms.txt).

## Quickstart

Here is a queue account with an authority and a list of `u64`:

```rust
use blubber::prelude::*;

/// An append-only queue of numbers.
#[blubber::account]
pub struct Queue {
    /// Signer allowed to append.
    pub authority: Address,
    /// Values in insertion order.
    pub values: List<u64>,
}
```

And here is a Pinocchio handler that checks the signer first, adds 8 spare bytes at the end when needed, and appends a number in place:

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
    // 2. Make sure 8 spare bytes (one u64) are free, then push the value in place.
    pinocchio::edit::<Queue>(
        state,
        program_id,
        Grow::Spare {
            bytes: 8,
            payer: Payer::Signer {
                payer,
                system_program,
            },
        },
        |q| q.values().push(value),
    )?;
    Ok(())
}
```

If the account already has enough spare room after its used bytes (`data_len - used_len`), `Grow::Spare` skips both the Solana resize and the `Rent::get()` check. Dropping an edit handle never resizes or writes bytes automatically.

## Performance

Other in-place libraries exist too, including Star Frame and [Zeropod](https://github.com/blueshift-gg/zeropod).

Blubber makes load checking explicit on both host slices and Pinocchio:

- **Checked (`read`, `edit`)** - Scans all used bytes against the schema before your closure runs.
- **Unchecked (`read_unchecked`, `edit_unchecked`)** - Checks the 12-byte account header (`discriminator` and `used_len`) up front and checks each variable field as you touch it. Use unchecked loads only when you know only Blubber has written to the account under this schema.

See [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md), [`benchmarks/compare/GAPS.md`](benchmarks/compare/GAPS.md) and [`docs/performance.md`](docs/performance.md) for measurements and trade-offs across Solana's on-chain bytecode targets (SBF v3 and v0).

## Safety

Every published Blubber crate uses `#![forbid(unsafe_code)]`, and all byte shifting lives in `crates/blubber-core`. [Verus](https://github.com/verus-lang/verus) proves `blubber-core` with no skipped proofs (`--no-cheating`), backed by Kani bounded model checks, Miri memory-aliasing checks and fuzzing. There isn't an external audit yet - see [`ASSURANCE.md`](ASSURANCE.md) for exact proof counts, test commands and trust boundaries.

## TypeScript client and codegen

Export your account metadata (`&[Queue::META]`) to JSON from a host test or binary using `blubber::meta::export_schema_json` (requires the `alloc` feature), then run [`blubber-codegen`](tools/blubber-codegen/README.md) to generate `schema.ts`, `@solana/kit` helpers and Codama adapters:

```bash
blubber-codegen --kit --out-ts ts/schema.ts schema.json
```

Every generated account ends with `.assertContract({ discriminatorHex, minAccountLen })`, and `blubber-codegen --check` catches drift in CI whenever your Rust schema changes.

[`blubber-client`](clients/typescript/README.md) decodes and encodes Blubber accounts in TypeScript (core bundle under 8 KiB gzipped) and rejects every byte pattern that `blubber-core` rejects with the same error code and byte offset. See [`clients/typescript/README.md`](clients/typescript/README.md#quickstart) for the runnable TypeScript quickstart, Rust-to-TypeScript type table, `memcmp` (byte-range equality) filters, fixed-prefix fetches, lazy zero-copy views (`blubber-client/view`), lossless JSON (`blubber-client/json`), map lookups and Codama support.

## Release status

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` (npm) and `blubber-codegen` (crates.io) are at 0.5.0. See [`CHANGELOG.md`](CHANGELOG.md#050) and [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) for full Pinocchio + Blubber programs.

## Limits and what is next

Not supported yet:

- Top-level enum account roots and generic enums (`#[blubber::account]` requires a concrete struct).
- String or float map keys. Map keys must be fixed-size types such as integers, `bool`, `[u8; N]` or `Address`.
- Fixed arrays `[T; N]` inside `#[blubber::account]` or `#[blubber::record]` when `T` validates bit patterns (such as `[bool; N]`, `[f32; N]` or `[FixedOption<T>; N]`; those implement `Fixed` only, not `Schema`).

Next, I plan to build string map keys, set collections, cheaper single lookups and edits, and arrange an external audit.

## Licence

Apache-2.0. See [`LICENSE`](LICENSE).
