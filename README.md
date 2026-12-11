# Blubber

Blubber is a Rust library for Solana programs that stores growable lists, strings and maps inside one account and edits them in place.

I have been writing Solana programs since the first version of [Anchor](https://github.com/solana-foundation/anchor). Back then, if you wanted a map, the advice was a PDA per entry. That works, but every instruction and client call has to pass around all those extra accounts. The other options have their own costs. [`bytemuck`](https://github.com/Lokathor/bytemuck) and Anchor zero-copy make you pick a maximum length up front and pay rent for empty slots. A fixed-capacity list sized for 1,000 `u64` entries allocates 8,008<!-- num:cmp.v0.n100.list_sum.bytemuck.account_bytes --> bytes even when holding only 100<!-- num:cmp.v0.n100.list_sum.lazy.entries --> items, whereas Blubber uses 816<!-- num:cmp.v0.n100.list_sum.lazy.account_bytes --> bytes. [Borsh](https://github.com/near/borsh-rs) copies the whole account onto the heap and writes it back on every instruction. When I worked on the Star Atlas programs, the team needed variable-size types badly enough to leave Anchor and build a new framework, [Star Frame](https://github.com/staratlasmeta/star_frame).

So I built Blubber to solve that problem as a library, not a framework. You declare an account struct with `List`, `Str`, `Map`, `Option`, `FixedOption` or enum fields, and Blubber generates typed readers and editors that work directly on the account bytes. When data grows, the account grows and your handler pays the rent difference. It plugs into [Pinocchio](https://github.com/anza-xyz/pinocchio) today. Anchor is not supported yet.

## Install

Run `cargo add blubber@0.3.0 --features pinocchio`<!-- num-code:"cargo add blubber@{{num:release.blubber.version}} --features pinocchio" --> on Rust 1.89.0<!-- num:release.rust.minimum --> or newer. For TypeScript clients, run `npm install blubber-client`. To generate TypeScript schemas and Codama adapters from your Rust accounts, run `cargo install blubber-codegen`. See the [guide](docs/guide.md#create-an-account) for optional crate features.

Here is a queue account with an authority and a list of `u64`:

<!-- code:schema -->
```rust
use blubber::{Address, List};

/// An append-only queue of numbers.
#[blubber::schema(account)]
pub struct Queue {
    /// Signer allowed to append.
    pub authority: Address,
    /// Values in insertion order.
    pub values: List<u64>,
}
```

And here is a Pinocchio handler that appends a value, checks that the authority signed, and tops up rent from `payer` when the account grows:

<!-- code:push -->
```rust
fn push(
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
    let signer = *authority.address();
    // This program initializes the queue and is its only writer.
    Queue::with_edit_options(
        state,
        program_id,
        EditOptions::new(Funding::TopUp {
            payer,
            system_program,
        })
        .with_headroom(Headroom::UpTo(8)), // One u64, with no spare bytes at opening.
        |queue| {
            if queue.try_authority()? != signer {
                return Err(ErrorKind::Unauthorized.into());
            }
            queue.values_mut().push(value)
        },
    )?;
    Ok(())
}
```

The account has no spare bytes when the edit opens, so `Headroom::UpTo(8)` asks for up to eight more, enough for one `u64`. `Funding::TopUp` moves the extra rent from `payer` if the account grows. The closure edits the account bytes directly, so nothing is decoded into a `Vec`.

## Performance

Other in-place libraries exist too, including Star Frame and [Zeropod](https://github.com/blueshift-gg/zeropod).

Blubber offers two load policies. A **lazy load** checks the account header up front and validates fields as you read them. A **checked load** scans the whole used account before your code runs, so its cost grows with account size.

Below is the measured cost of four operations on Solana's SBF v3 runtime with 1,000 items. SBF v0 measurements sit beside them in [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md).

| Operation (1,000 items, SBF v3) | Blubber (lazy load) | Blubber (checked load) | Borsh | Fastest other library |
| --- | --- | --- | --- | --- |
| Sum a `List<u64>` | 10,523<!-- num:cmp.v3.n1000.list_sum.lazy --> CU | 10,815<!-- num:cmp.v3.n1000.list_sum.checked --> CU | 27,480<!-- num:cmp.v3.n1000.list_sum.borsh --> CU | 10,277<!-- num:cmp.v3.n1000.list_sum.anchor_slab --> CU (Anchor slab) |
| Look up one key in a `Map` | 701<!-- num:cmp.v3.n1000.map_lookup.lazy --> CU | 22,107<!-- num:cmp.v3.n1000.map_lookup.checked --> CU | 188,940<!-- num:cmp.v3.n1000.map_lookup.borsh --> CU | 425<!-- num:cmp.v3.n1000.map_lookup.zeropod --> CU (Zeropod) |
| Push one `u64` to a `List<u64>` | 1,348<!-- num:cmp.v3.n1000.list_push.lazy --> CU | 1,677<!-- num:cmp.v3.n1000.list_push.checked --> CU | 50,641<!-- num:cmp.v3.n1000.list_push.borsh --> CU | 356<!-- num:cmp.v3.n1000.list_push.anchor_slab --> CU (Anchor slab) |
| Set every string in a `List<Str>` to a longer string | 48,747<!-- num:cmp.v3.n1000.list_grow_constant.lazy --> CU | 52,889<!-- num:cmp.v3.n1000.list_grow_constant.checked --> CU | 397,093<!-- num:cmp.v3.n1000.list_grow_constant.borsh --> CU | 202,917<!-- num:cmp.v3.n1000.list_grow_constant.star_frame --> CU (Star Frame) |

At 1,000 items on SBF v3, lazy Blubber uses fewer CU than Borsh on every operation Borsh can finish, and Borsh runs out of heap when rewriting every string in a map. Rewriting many strings is where Blubber is fastest: setting every string to a longer one costs about 4.2<!-- num:cmp.v3.n1000.derived.constant_fill_star_frame_ratio_rounded --> times fewer CU than Star Frame, about 8<!-- num:cmp.v3.n1000.derived.constant_fill_borsh_ratio_rounded --> times fewer than Borsh, and uses no heap. A single push or lookup costs about 300<!-- num:cmp.v3.n1000.derived.map_lookup_zeropod_extra_rounded --> to 1,000<!-- num:cmp.v3.n1000.derived.list_push_anchor_slab_extra_rounded --> CU more than the fastest library measured. See [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md) and [`benchmarks/compare/GAPS.md`](benchmarks/compare/GAPS.md).

## Safety

Blubber's source has no `unsafe` code. [Verus](https://github.com/verus-lang/verus) checks the low-level byte-moving and validation crate, with all 1,932<!-- num:proof.verus.verified --> verified items passing. There is no external audit yet. See [`ASSURANCE.md`](ASSURANCE.md).

## TypeScript client and codegen

[`blubber-codegen`](tools/blubber-codegen/README.md) reads your Rust `#[blubber::schema]` and `#[derive(blubber::Fixed)]` types and emits a `blubber-client` schema module, optional `@solana/kit` helpers and Codama adapters:

```bash
blubber-codegen --kit --out-ts ts/schema.ts src/
```

Every generated account ends with `.assertContract({ discriminatorHex, minAccountLen })`, and `blubber-codegen` ships a Rust test helper to check the generated file against `DISCRIMINATOR` and `MIN_ACCOUNT_LEN` in `cargo test`.

[`blubber-client`](clients/typescript/README.md) decodes and encodes Blubber accounts in TypeScript and rejects every byte pattern the Rust crate rejects:

```ts
import { b } from 'blubber-client';
import { fetchBlubberAccount } from 'blubber-client/kit';

const Queue = b.account('account:Queue', {
  authority: b.address(),
  values: b.list(b.u64()),
}).assertContract({
  discriminatorHex: 'cbb2afe96ff51a18', // Queue::DISCRIMINATOR in hex
  minAccountLen: 48, // Queue::MIN_ACCOUNT_LEN
});

const account = await fetchBlubberAccount(rpc, queueAddress, Queue, { programAddress });
```

See [`clients/typescript/README.md`](clients/typescript/README.md) for the Rust-to-TypeScript type table, memcmp filters, fixed-prefix fetches, lossless JSON, map lookups and Codama support. See [`tools/blubber-codegen/README.md`](tools/blubber-codegen/README.md) for CLI flags and CI drift checks.

## Release status

`blubber`, `blubber-core` and `blubber-derive` are at 0.3.0<!-- num:release.blubber.version -->. `blubber-client` (npm) and `blubber-codegen` (crates.io) are at 0.3.1. See [`CHANGELOG.md`](CHANGELOG.md#031).

## What is missing and next

Not supported yet:

- Top-level enum account roots and generic enums. `#[blubber::schema(account)]` requires a concrete struct.
- String map keys. Map keys must be fixed-size types such as integers, `bool`, fixed byte arrays or `Address`.
- Rewriting every string in a list from its old value in one call. Maps already support this.

Next, I plan to build string map keys, set collections, cheaper single lookups and edits, and arrange an external audit.

## Where to go next

- [Write an account and handler](docs/guide.md#create-an-account)
- [Size headroom and replace collections](docs/recipes.md#replace-a-collection)
- [Choose lazy or checked loads](docs/trust-model.md#choose-a-load)
- [Generate TypeScript schemas and Codama adapters](tools/blubber-codegen/README.md)
- [Browse full Pinocchio + Blubber example programs](https://github.com/moshthepitt/blubber-examples)
- [Inspect benchmark numbers](docs/performance.md#find-the-numbers)
- [Fix a version mismatch](docs/guide.md#fix-a-version-mismatch)
- [Coding agents task index](docs/agents.md#find-the-task)

## Licence

Apache-2.0. See [`LICENSE`](LICENSE).
