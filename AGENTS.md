# Working on Blubber

## Use Blubber in a program or client

- Writing a Solana program in Rust: read [`docs/agents.md#find-the-task`](docs/agents.md#find-the-task).
- Decoding or encoding accounts in TypeScript: read [`clients/typescript/README.md`](clients/typescript/README.md).

## Check a library change

Keep `#![forbid(unsafe_code)]` in crate roots, because shipped crates use zero `unsafe`.

Run these checks before opening a pull request:

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
- `bash scripts/reproduce.sh test` (workspace tests, no-default-feature doctests and doc examples)
- `(cd clients/typescript && npm ci --ignore-scripts && npm test && npm run lint:pkg)` when you edit `clients/typescript/`
- `bash scripts/reproduce.sh verus` when you edit `blubber-core` (keep `--no-cheating` so unproven assumptions fail; see [`ASSURANCE.md#reproduce`](ASSURANCE.md#reproduce))
- `bash scripts/reproduce.sh docs` and `bash scripts/reproduce.sh inventories` when you edit documentation or verification inventories

## Generated documentation blocks

- Edit the handler checklist only in [`docs/agents.md`](docs/agents.md); `crates/blubber/README.md` mirrors it automatically.
- Benchmark tables in `benchmarks/COMPARE.md`, `benchmarks/CU.md`, `benchmarks/TRAVERSAL.md` and `benchmarks/compare/GAPS.md` are generated; do not edit generated blocks by hand.
- Keep number markers on measured figures and verify with `bash scripts/reproduce.sh docs`.

## Report the results

Paste the commands you ran and their results into the pull request description. See [`CONTRIBUTING.md#check-a-patch`](CONTRIBUTING.md#check-a-patch).
