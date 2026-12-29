# Working on Blubber

## Use Blubber in a program or client

- **Solana program in Rust (Pinocchio, Anchor or plain byte slices)** - Read [`docs/agents.md#find-the-task`](docs/agents.md#find-the-task).
- **TypeScript client** - Read [`clients/typescript/README.md`](clients/typescript/README.md).
- **Schema export and codegen** - Read [`tools/blubber-codegen/README.md`](tools/blubber-codegen/README.md).
- **Full program and client examples** - See [`blubber-examples`](https://github.com/moshthepitt/blubber-examples).

## Check a library change

Keep `#![forbid(unsafe_code)]` in crate roots so published crates stay in safe Rust. Move variable bytes only through `blubber_core::move_bytes` or `blubber_core::splice` (0 `copy_within` calls outside `crates/blubber-core/`).

All verification lanes run through `python3 scripts/verify.py` (`bash scripts/reproduce.sh` is a thin wrapper around it). Run the lanes that cover what you touched:

- **Fast local check (all changes)** - `python3 scripts/verify.py dev` (needs Rust and Node, plus Verus if `crates/blubber-core/` changed).
- **Full PR suite** - `python3 scripts/verify.py ci` (needs the pinned tools in [`ASSURANCE.md#pinned-toolchain`](ASSURANCE.md#pinned-toolchain)).
- **Rust-only, TypeScript or codegen checks** - See [`CONTRIBUTING.md#check-a-patch`](CONTRIBUTING.md#check-a-patch).
- **Verus proofs (`crates/blubber-core/`)** - `python3 scripts/verify.py verus` (keep `--no-cheating`; see [`ASSURANCE.md#reproduce`](ASSURANCE.md#reproduce)).
- **Solana SBF stack and CU budgets** - `python3 scripts/verify.py sbf` (or `python3 scripts/verify.py sbf smoke`). Every checked SBF v3 and v0 build must keep peak stack frames at or below 3,840 B and stay within [`benchmarks/budgets.toml`](benchmarks/budgets.toml).
- **Docs and links** - `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --all-features --locked`, `cargo test -p blubber-doc-examples --doc --locked`, and `python3 .github/check-links.py`. Keep [`docs/agents.md#check-the-handler`](docs/agents.md#check-the-handler) as the single source of truth for handler rules.

## Report the results

A change is ready only when every check for the areas you touched passes with zero warnings. Paste the exact commands you ran and their results into the pull request description. See [`CONTRIBUTING.md#check-a-patch`](CONTRIBUTING.md#check-a-patch).
