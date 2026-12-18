#!/usr/bin/env bash
# Thin reproducible entry point for CI, release workflows, and contributors.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
cd "$root"

cmd=${1:-help}
shift || true

case "$cmd" in
  docs)
    RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --all-features --locked
    ;;
  test)
    python3 scripts/verify.py dev "$@"
    ;;
  ci)
    python3 scripts/verify.py ci "$@"
    ;;
  verus)
    python3 scripts/verify.py verus "$@"
    ;;
  kani)
    python3 scripts/verify.py kani "$@"
    ;;
  miri)
    python3 scripts/verify.py miri "$@"
    ;;
  sbf)
    python3 scripts/verify.py sbf "$@"
    ;;
  mutants)
    python3 scripts/verify.py mutants "$@"
    ;;
  release-check)
    python3 scripts/verify.py release-check "$@"
    ;;
  export)
    python3 scripts/verify.py export "$@"
    ;;
  *)
    cat <<'EOF'
Usage: bash scripts/reproduce.sh <command> [args...]
  docs           Build workspace rustdoc with -D warnings
  test           Run Tier 0 inner-loop checks (verify.py dev)
  ci             Run Tier 1 PR/push CI checks (verify.py ci)
  verus          Run Verus core proof + toolchain canary
  kani           Run pruned high-ROI Kani harnesses
  miri [--full]  Run focused or 6-shard full Miri checks
  sbf [smoke]    Run SBF v3/v0 stack-frame + Mollusk + CU budget checks
  mutants        Run 2-stage cargo-mutants with exemptions enforcement
  release-check  Run Tier 3 full release gate and write crates.json
  export <dest>  Export clean public repository tree
EOF
    exit 2
    ;;
esac
