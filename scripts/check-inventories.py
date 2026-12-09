#!/usr/bin/env python3
"""Verify published inventories, read-only checks, and public source digests.

Runs using only the Python 3 standard library (zero external binaries).
Use `--digest <cohort>` to compute the canonical public-only SHA-256 digest
embedded in proof and QA receipts.
"""

import argparse
from fnmatch import fnmatchcase
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
SKIP_DIRS = frozenset({".git", "target", ".tmp", "node_modules", "dist"})
HEX64 = re.compile(r"^[0-9a-f]{64}$")
SEMVER = re.compile(r"^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$")
RUN_ID = re.compile(r"^[0-9]{8}T[0-9]{6}Z-[0-9a-f]{12}$")
CRATES = ("blubber-core", "blubber-derive", "blubber")

# Every file and glob below must be exported in public.tsv so a clean-room
# clone of the public repository computes the exact same SHA-256 digest.
COHORTS = {
    "verus-core": {
        "files": (
            "Cargo.toml",
            "Cargo.lock",
            "crates/blubber-core/Cargo.toml",
            "verification/core-proofs.tsv",
            "verification/root-theorems.tsv",
            "verification/toolchain/rust-host.version",
        ),
        "globs": (
            ("crates/blubber-core/src", "*.rs"),
        ),
    },
    "kani": {
        "files": (
            "Cargo.toml",
            "Cargo.lock",
            "crates/blubber/Cargo.toml",
            "crates/blubber-core/Cargo.toml",
            "crates/blubber-derive/Cargo.toml",
            "crates/blubber/tests/support/fixed.rs",
            "crates/blubber/tests/support/record.rs",
            "verification/kani/Cargo.toml",
            "verification/kani/Cargo.lock",
            "verification/kani/build.rs",
            "verification/kani/harnesses.tsv",
            "verification/kani/record-families.tsv",
            "verification/map-key-array.rs",
        ),
        "globs": (
            ("crates/blubber/src", "*.rs"),
            ("crates/blubber-core/src", "*.rs"),
            ("crates/blubber-derive/src", "*.rs"),
            ("verification/kani/src", "*.rs"),
        ),
    },
    "fuzz-host": {
        "files": (
            "fuzz/Cargo.toml",
            "fuzz/Cargo.lock",
            "crates/blubber/tests/support/differential/bridge.rs",
            "crates/blubber/tests/support/differential/oracle.rs",
            "crates/blubber/tests/support/keyless_differential.rs",
        ),
        "globs": (
            ("fuzz/src", "*.rs"),
            ("fuzz/fuzz_targets", "*.rs"),
            ("fuzz/examples", "*.rs"),
            ("fuzz/tests", "*.rs"),
            ("fuzz/corpus", "*"),
            ("crates/blubber/src", "*.rs"),
            ("crates/blubber-core/src", "*.rs"),
            ("crates/blubber-derive/src", "*.rs"),
            ("crates/blubber-model/src", "*.rs"),
        ),
    },
    "policy-corrupt": {
        "files": (
            "Cargo.toml",
            "Cargo.lock",
            "programs/policy/Cargo.toml",
            "tests/fuzz-replay/Cargo.toml",
            "fuzz/Cargo.toml",
            "fuzz/Cargo.lock",
        ),
        "globs": (
            ("crates/blubber/src", "*.rs"),
            ("crates/blubber-core/src", "*.rs"),
            ("crates/blubber-derive/src", "*.rs"),
            ("crates/blubber-model/src", "*.rs"),
            ("programs/policy/src", "*.rs"),
            ("tests/fuzz-replay/tests", "*.rs"),
            ("fuzz/src", "*.rs"),
            ("fuzz/fuzz_targets", "*.rs"),
            ("fuzz/examples", "*.rs"),
            ("fuzz/tests", "*.rs"),
            ("fuzz/corpus", "*"),
        ),
    },
}


def _load_script(filename):
    path = Path(__file__).resolve().with_name(filename)
    spec = importlib.util.spec_from_file_location(path.stem.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _walk_matching(root, base_rel, pattern):
    base = root / base_rel
    if not base.is_dir():
        raise ValueError(f"Missing cohort directory: {base_rel}")
    found = []
    for current, dirnames, filenames in os.walk(base):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        cur_path = Path(current)
        for filename in sorted(filenames):
            if fnmatchcase(filename, pattern):
                candidate = cur_path / filename
                if candidate.is_file() and not candidate.is_symlink():
                    found.append(candidate.relative_to(root).as_posix())
    if not found:
        raise ValueError(f"Empty cohort glob: {base_rel}/{pattern}")
    return found


def cohort_paths(cohort, root=ROOT):
    """Return sorted POSIX relative paths hashed for a public proof cohort."""
    if cohort not in COHORTS:
        raise ValueError(f"Unknown cohort: {cohort!r} (expected one of {', '.join(COHORTS)})")
    root = Path(root)
    spec = COHORTS[cohort]
    paths = set()
    for rel in spec["files"]:
        full = root / rel
        if not full.is_file() or full.is_symlink():
            raise ValueError(f"Missing cohort file for {cohort}: {rel}")
        paths.add(rel)
    for base_rel, pattern in spec["globs"]:
        paths.update(_walk_matching(root, base_rel, pattern))
    return sorted(paths)


def hash_paths(paths, root=ROOT):
    """Canonical SHA-256 over sorted POSIX relative paths and file digests."""
    root = Path(root)
    digest = hashlib.sha256()
    for rel in sorted(paths):
        data = (root / rel).read_bytes()
        digest.update(rel.encode("utf-8") + b"\0")
        digest.update(hashlib.sha256(data).digest())
    return digest.hexdigest()


def digest_cohort(cohort, root=ROOT):
    """Compute the deterministic public-only SHA-256 digest for a cohort."""
    return hash_paths(cohort_paths(cohort, root), root)


def fuzz_replay_digest(root=ROOT):
    """Compute fuzz-source-corpus-lock-sha256 over public fuzz/ and tests/fuzz-replay/."""
    root = Path(root)
    paths = []
    for base_rel in ("fuzz", "tests/fuzz-replay"):
        base = root / base_rel
        if not base.is_dir():
            raise ValueError(f"Missing directory for fuzz replay digest: {base_rel}")
        for current, dirnames, filenames in os.walk(base):
            dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
            cur_path = Path(current)
            for filename in sorted(filenames):
                candidate = cur_path / filename
                rel = candidate.relative_to(root)
                if candidate.is_file() and (
                    candidate.suffix in (".rs", ".toml", ".lock") or "corpus" in rel.parts
                ):
                    paths.append(rel.as_posix())
    if not paths:
        raise ValueError("Empty fuzz replay source set")
    return hash_paths(paths, root)


def _single_match(pattern, text, label):
    matches = re.findall(pattern, text, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"Expected exactly one {label}; found {len(matches)}")
    return matches[0]


def verify_theorems(root=ROOT):
    mod = _load_script("check-theorems.py")
    root = Path(root)
    mod.ROOT = root
    mod.INVENTORY = root / "verification/root-theorems.tsv"
    required = mod.required_theorems()
    report = json.loads((root / "verification/results/core/all.log").read_text())
    proved = mod.check_report(report, required)
    witnesses = mod.check_contracts(mod.read_bindings(mod.INVENTORY.read_text()))
    mod.check_report(report, witnesses, modes=("proof", "exec"))
    return f"{len(proved)} root theorems, {len(witnesses)} witnesses"


def verify_proof_coverage(root=ROOT):
    mod = _load_script("check-proof-coverage.py")
    count, verified = mod.check_coverage("all", root=root, check_public_digest=True)
    return f"{count} executable bodies ({verified} total, verus-core digest matched)"


def verify_kani(root=ROOT):
    root = Path(root)
    mod = _load_script("kani-inventory.py")
    inv = mod.inventory(root)
    fams = mod.families(root)
    expected_digest = digest_cohort("kani", root)

    all_log = (root / "verification/results/kani/all.log").read_text()
    rows = re.findall(
        r"^(\w+)::\*: PASS; (\d+) harnesses; report-sha256: ([0-9a-f]{64})$",
        all_log,
        re.MULTILINE,
    )
    if len(rows) != len(inv) or {r[0] for r in rows} != set(inv):
        raise ValueError(
            f"kani/all.log cohort mismatch: expected={sorted(inv)} actual={sorted(r[0] for r in rows)}"
        )
    total_harnesses = sum(len(group) for group in inv.values())
    total_line = f"Total: {total_harnesses} passed; 0 failed; 0 timeout/OOM/unknown; all explicit inventories matched"
    if total_line not in all_log.splitlines():
        raise ValueError(f"kani/all.log missing or stale total line: expected {total_line!r}")

    for group, count_str, report_sha in rows:
        harnesses = inv[group]
        if int(count_str) != len(harnesses):
            raise ValueError(f"kani/all.log harness count mismatch for {group}: {count_str} != {len(harnesses)}")
        path = root / f"verification/results/kani/{group}.log"
        raw_bytes = path.read_bytes()
        actual_sha = hashlib.sha256(raw_bytes).hexdigest()
        if actual_sha != report_sha:
            raise ValueError(
                f"kani/all.log report-sha256 mismatch for {group}: recorded={report_sha} actual={actual_sha}"
            )
        text = raw_bytes.decode("utf-8")
        if f"Kani: {len(harnesses)} passed; 0 failed;" not in text:
            raise ValueError(f"kani/{group}.log missing passing count for {len(harnesses)} harnesses")
        recorded_digest = _single_match(
            r"^public-source-sha256: ([0-9a-f]{64})$", text, f"public-source-sha256 in kani/{group}.log"
        )
        if recorded_digest != expected_digest:
            raise ValueError(
                f"kani/{group}.log public-source-sha256 mismatch: recorded={recorded_digest} expected={expected_digest}"
            )
        expected_covers = sum(values[2] for values in harnesses.values())
        cover_line = f"Coverage: {expected_covers} expected covers satisfied; all {len(harnesses)} per-harness counts matched"
        if cover_line not in text.splitlines():
            raise ValueError(f"kani/{group}.log cover summary mismatch: expected {cover_line!r}")
        expected_cover_sha = hashlib.sha256(
            "".join(f"{name}:{values[2]}\n" for name, values in sorted(harnesses.items())).encode("utf-8")
        ).hexdigest()
        recorded_cover_sha = _single_match(
            r"^cover-inventory-sha256 \(sorted name:count lines\): ([0-9a-f]{64})$",
            text,
            f"cover-inventory-sha256 in kani/{group}.log",
        )
        if recorded_cover_sha != expected_cover_sha:
            raise ValueError(
                f"kani/{group}.log cover-inventory-sha256 mismatch: recorded={recorded_cover_sha} expected={expected_cover_sha}"
            )
        if group == "record":
            for family, fam_count in sorted(fams.items()):
                label = (
                    "record_indices_full_width,record_truncation_full_width"
                    if family == "full_width"
                    else "record_fixed_destination"
                    if family == "fixed_destination"
                    else "record_indexed_*"
                    if family == "indexed_walk"
                    else "record_map_*"
                    if family == "map_walk"
                    else f"record_{family}_*"
                )
                expected_entry = f"{label}: PASS; {fam_count} harnesses; 0 failures"
                if expected_entry not in text:
                    raise ValueError(f"kani/record.log missing family entry: {expected_entry!r}")
        else:
            key = "capacity" if group == "typed_plan" else "width"
            for name, (width, unwind, _) in sorted(harnesses.items()):
                expected_line = f"{name}: PASS; {key}={width}; unwind={unwind}"
                if expected_line not in text.splitlines():
                    raise ValueError(f"kani/{group}.log missing harness entry: {expected_line!r}")

    total_covers = sum(v[2] for group in inv.values() for v in group.values())
    return f"{total_harnesses} harnesses across {len(inv)} cohorts, {total_covers} covers, all receipts & digests matched"


def verify_miri(root=ROOT):
    mod = _load_script("miri-inventory.py")
    rows = mod.inventory(Path(root))
    return f"{len(rows)} classified integration modules"


def verify_control_markers(root=ROOT):
    mod = _load_script("control-markers.py")
    rows = mod.check(Path(root))
    return f"{len(rows)} control markers"


def verify_unsafe_forbids(root=ROOT):
    mod = _load_script("check-unsafe-forbids.py")
    result = mod.check(Path(root), source_only=True)
    return f"{len(result['roots'])} roots + {len(result['generators'])} generators forbid unsafe_code"


def verify_fuzz_and_policy_receipts(root=ROOT):
    root = Path(root)

    # 1. Fuzz smoke receipt
    smoke = (root / "verification/results/fuzz/smoke.log").read_text()
    for target in ("validate", "edit"):
        runs, seconds = _single_match(
            rf"^{target}: PASS; ([1-9]\d*) executions; (\d+) seconds; 0 crashes$",
            smoke,
            f"{target} PASS line in fuzz/smoke.log",
        )
        if int(seconds) < 300:
            raise ValueError(f"fuzz/smoke.log {target} ran for {seconds}s (< 300s)")
    _single_match(
        r"^replay: PASS; [1-9]\d* tests; 0 failed/ignored$",
        smoke,
        "replay PASS line in fuzz/smoke.log",
    )
    recorded_fuzz = _single_match(
        r"^public-source-sha256: ([0-9a-f]{64})$",
        smoke,
        "public-source-sha256 in fuzz/smoke.log",
    )
    expected_fuzz = digest_cohort("fuzz-host", root)
    if recorded_fuzz != expected_fuzz:
        raise ValueError(
            f"fuzz/smoke.log public-source-sha256 mismatch: recorded={recorded_fuzz} expected={expected_fuzz}"
        )
    recorded_lock = _single_match(
        r"^fuzz-lock-sha256: ([0-9a-f]{64})$",
        smoke,
        "fuzz-lock-sha256 in fuzz/smoke.log",
    )
    expected_lock = hashlib.sha256((root / "fuzz/Cargo.lock").read_bytes()).hexdigest()
    if recorded_lock != expected_lock:
        raise ValueError(
            f"fuzz/smoke.log fuzz-lock-sha256 mismatch: recorded={recorded_lock} expected={expected_lock}"
        )

    # 2. Policy corrupt QA receipt
    corrupt = (root / "verification/results/policy/corrupt-qa.log").read_text()
    for target in ("policy_read", "policy_edit"):
        _, seconds = _single_match(
            rf"^{target}: PASS ([1-9]\d*) executions, (\d+) seconds, zero crashes/timeouts;",
            corrupt,
            f"{target} PASS line in policy/corrupt-qa.log",
        )
        if int(seconds) < 300:
            raise ValueError(f"policy/corrupt-qa.log {target} ran for {seconds}s (< 300s)")
    recorded_policy = _single_match(
        r"^public-source-sha256=([0-9a-f]{64})$",
        corrupt,
        "public-source-sha256 in policy/corrupt-qa.log",
    )
    expected_policy = digest_cohort("policy-corrupt", root)
    if recorded_policy != expected_policy:
        raise ValueError(
            f"policy/corrupt-qa.log public-source-sha256 mismatch: recorded={recorded_policy} expected={expected_policy}"
        )
    recorded_replay = _single_match(
        r"^fuzz-source-corpus-lock-sha256=([0-9a-f]{64})$",
        corrupt,
        "fuzz-source-corpus-lock-sha256 in policy/corrupt-qa.log",
    )
    expected_replay = fuzz_replay_digest(root)
    if recorded_replay != expected_replay:
        raise ValueError(
            "policy/corrupt-qa.log fuzz-source-corpus-lock-sha256 mismatch: "
            f"recorded={recorded_replay} expected={expected_replay}"
        )

    return "fuzz/smoke.log & policy/corrupt-qa.log digests matched"


def verify_assurance(root=ROOT):
    root = Path(root)
    mod = _load_script("check-assurance.py")
    mod.ROOT = root
    current = (root / "ASSURANCE.md").read_text()
    expected = mod.generated(current)
    if expected != current:
        raise ValueError("ASSURANCE.md generated blocks differ; run python3 scripts/check-assurance.py --write")
    return "ASSURANCE.md counts & QA blocks matched"


def verify_crates_receipt(root=ROOT, verify_digests=False):
    root = Path(root)
    receipt = root / "verification/results/release/crates.json"
    if not receipt.is_file():
        return "skipped (no verification/results/release/crates.json)"
    evidence = json.loads(receipt.read_text())
    if not isinstance(evidence, dict):
        raise ValueError("Invalid crates.json receipt")
    version = evidence.get("version")
    run_id = evidence.get("run_id")
    lanes = evidence.get("lanes_passed")
    digests = evidence.get("sha256")
    if not isinstance(version, str) or not SEMVER.fullmatch(version):
        raise ValueError(f"Invalid crates.json version: {version!r}")
    if not isinstance(run_id, str) or not RUN_ID.fullmatch(run_id):
        raise ValueError(f"Invalid crates.json run_id: {run_id!r}")
    if type(lanes) is not int or lanes < 1:
        raise ValueError(f"Invalid crates.json lanes_passed: {lanes!r}")
    if (not isinstance(digests, dict) or set(digests) != set(CRATES)
            or any(not isinstance(v, str) or not HEX64.fullmatch(v) for v in digests.values())):
        raise ValueError("Invalid crates.json sha256 inventory")
    if verify_digests:
        mod = _load_script("check-crates-receipt.py")
        mod.verify(root, receipt, "v" + version)
        return f"v{version} ({lanes} lanes, packaged crate digests verified)"
    return f"v{version} ({lanes} lanes, schema valid)"


def run_all(root=ROOT, verify_release_receipt=False):
    """Run all read-only inventory and receipt checks, returning (results, errors)."""
    checks = (
        ("theorems", lambda: verify_theorems(root)),
        ("proof-coverage", lambda: verify_proof_coverage(root)),
        ("kani", lambda: verify_kani(root)),
        ("miri", lambda: verify_miri(root)),
        ("control-markers", lambda: verify_control_markers(root)),
        ("unsafe-forbids", lambda: verify_unsafe_forbids(root)),
        ("receipts", lambda: verify_fuzz_and_policy_receipts(root)),
        ("assurance", lambda: verify_assurance(root)),
        ("crates-receipt", lambda: verify_crates_receipt(root, verify_digests=verify_release_receipt)),
    )
    results = []
    errors = []
    for name, fn in checks:
        try:
            detail = fn()
            results.append((name, True, detail))
        except (KeyError, TypeError, ValueError, RuntimeError, OSError) as error:
            results.append((name, False, str(error)))
            errors.append((name, str(error)))
    return results, errors


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--digest",
        choices=tuple(COHORTS),
        help="print the canonical public-only SHA-256 digest for the selected cohort",
    )
    mode.add_argument(
        "--list",
        choices=tuple(COHORTS),
        help="print the sorted public-only paths hashed for the selected cohort",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="repository root to inspect (default: workspace root)",
    )
    parser.add_argument(
        "--verify-release-receipt",
        action="store_true",
        help="also verify packaged crate source digests via cargo (requires host Rust)",
    )
    args = parser.parse_args(argv)
    if args.digest:
        print(digest_cohort(args.digest, args.root))
        return 0
    if args.list:
        for rel in cohort_paths(args.list, args.root):
            print(rel)
        return 0

    results, errors = run_all(args.root, verify_release_receipt=args.verify_release_receipt)
    for name, ok, detail in results:
        status = "PASS" if ok else "FAIL"
        print(f"[{status}] {name}: {detail}")
    if errors:
        print(f"Inventory verification failed ({len(errors)}/{len(results)} checks failed).", file=sys.stderr)
        return 1
    print(f"All {len(results)} inventory and receipt checks passed.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (KeyError, TypeError, ValueError, RuntimeError, OSError) as error:
        sys.exit(str(error))
