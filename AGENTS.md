# Working on Blubber

## Use Blubber in a program or client

- **Solana program in Rust** - Read [`docs/agents.md#find-the-task`](docs/agents.md#find-the-task).
- **TypeScript client** - Read [`clients/typescript/README.md`](clients/typescript/README.md).
- **Schema and Codama codegen** - Read [`tools/blubber-codegen/README.md`](tools/blubber-codegen/README.md).
- **Full program and client examples** - See [`blubber-examples`](https://github.com/moshthepitt/blubber-examples).

## Check a library change

Keep `#![forbid(unsafe_code)]` in crate roots, because shipped crates use zero `unsafe`.

Run the checks that cover the areas you touched:

- **Inner loop (all changes)** - Run `bash scripts/reproduce.sh test` for the fast local loop.
- **Full PR matrix** - Run `bash scripts/reproduce.sh ci` before opening a pull request.
- **TypeScript, codegen and Rust-only checks** - Follow the package, `tools/blubber-codegen` and Rust-only command blocks in [`CONTRIBUTING.md#check-a-patch`](CONTRIBUTING.md#check-a-patch).
- **Verus proofs** - Run `bash scripts/reproduce.sh verus` when you edit `crates/blubber-core/`. Keep `--no-cheating` so unproven assumptions fail; see [`ASSURANCE.md#reproduce`](ASSURANCE.md#reproduce).
- **SBF stack and CU budgets** - Run `bash scripts/reproduce.sh sbf` (or `bash scripts/reproduce.sh sbf smoke` for a quick check) when you change runtime code, macros or budgets. Every checked SBF v3 and v0 build must keep peak stack frames at or below 3,840 B and stay within [`benchmarks/budgets.toml`](benchmarks/budgets.toml).
- **Docs and checklist alignment** - Run `bash scripts/reproduce.sh docs` when you edit documentation or rustdoc comments. Edit the handler checklist in [`docs/agents.md`](docs/agents.md) first and mirror the exact wording in [`crates/blubber/README.md`](crates/blubber/README.md) so crate readers and repo agents see the same rules.

## Report the results

A change is ready only when every check for the areas you touched passes with zero warnings. Paste the exact commands you ran and their results into the pull request description. See [`CONTRIBUTING.md#check-a-patch`](CONTRIBUTING.md#check-a-patch).
