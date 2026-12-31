#!/usr/bin/env python3
"""Blubber lean verification & release runner (stdlib Python, strict fail-fast)."""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
from fnmatch import fnmatchcase
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import tomllib

ROOT = Path(__file__).resolve().parents[1]
HOST_RUST = runpy.run_path(str(Path(__file__).with_name("host_toolchain.py")))["host_toolchain"](ROOT)
TOOLS_DIR = Path(os.environ.get("BLUBBER_TOOLS") or (ROOT.parent / "refs/formal-tools"))
CACHE_DIR = ROOT / "target/verify-cache"
SBF_STACK_DIAG_RE = re.compile(
    r"overflows the maximum|stack offset|stack frame.*exceed|overwrites values in the frame",
    re.IGNORECASE,
)
SYM_RE = re.compile(r"^([0-9a-fA-F]{16})\s+[lgw!uCWIidDfFoO ]+\.text\s+[0-9a-fA-F]+\s+(.+)$", re.MULTILINE)
HASH_SUFFIX_RE = re.compile(r"::h[0-9a-f]{16}$")
EMPTY_TREE_SHA = "4b825dc642cb6eb9a060e54bf8d69288f1bee4904"
SEMVER_OFFLINE_RE = re.compile(
    r"offline|failed to fetch|failed to retrieve index|\bindex\b|network|could not connect|crates\.io|dns error|temporary failure in name resolution",
    re.IGNORECASE,
)
SEMVER_FAILURE_RE = re.compile(r"\bFAIL\b|breaking|semver", re.IGNORECASE)


def log(msg: str) -> None:
    print(f"[verify] {msg}", flush=True)


def base_env() -> dict[str, str]:
    env = os.environ.copy()
    if "CARGO_HOME" not in env:
        default_cargo = Path.home() / ".cargo"
        if (default_cargo / "registry").is_dir():
            env["CARGO_HOME"] = str(default_cargo)
        elif TOOLS_DIR.is_dir():
            env["CARGO_HOME"] = str(TOOLS_DIR / "cargo-home")
    if TOOLS_DIR.is_dir():
        env.setdefault("XDG_CACHE_HOME", str(TOOLS_DIR / "cache"))
        env.setdefault("KANI_HOME", str(TOOLS_DIR / "kani-home"))
    env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
    return env


def run_cmd(
    cmd: list[str],
    *,
    cwd: Path = ROOT,
    env: dict[str, str] | None = None,
    capture: bool = False,
    check: bool = True,
    timeout: int | None = None,
) -> subprocess.CompletedProcess[str]:
    t0 = time.monotonic()
    res = subprocess.run(
        cmd,
        cwd=cwd,
        env=env or base_env(),
        text=True,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.STDOUT if capture else None,
        timeout=timeout,
    )
    dt = time.monotonic() - t0
    if check and res.returncode != 0:
        if capture and res.stdout:
            print(res.stdout[-4000:], file=sys.stderr, flush=True)
        raise SystemExit(f"FAILED ({res.returncode}, {dt:.1f}s): {' '.join(cmd)}")
    return res


def hash_paths(patterns: list[str], extra: str = "") -> str:
    h = hashlib.sha256(extra.encode())
    seen: set[Path] = set()
    for pat in patterns:
        for p in sorted(ROOT.glob(pat)):
            if p.is_file() and p not in seen and "target" not in p.parts:
                seen.add(p)
                rel = p.relative_to(ROOT).as_posix()
                h.update(rel.encode() + b"\0" + hashlib.sha256(p.read_bytes()).digest())
    return h.hexdigest()


def cache_hit(name: str, digest: str, use_cache: bool) -> bool:
    if not use_cache:
        return False
    p = CACHE_DIR / f"{name}.json"
    if not p.is_file():
        return False
    try:
        return json.loads(p.read_text()).get("digest") == digest
    except Exception:
        return False


def cache_store(name: str, digest: str, meta: dict | None = None) -> None:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    payload = {"digest": digest, "ts": datetime.now(timezone.utc).isoformat()}
    if meta:
        payload.update(meta)
    (CACHE_DIR / f"{name}.json").write_text(json.dumps(payload, indent=2) + "\n")


# ---------------------------------------------------------------------------
# Toolchain environment helpers
# ---------------------------------------------------------------------------


def verus_env() -> dict[str, str]:
    env = base_env()
    for k in ("RUSTC", "RUSTDOC"):
        env.pop(k, None)
    env["CARGO_TARGET_DIR"] = str(ROOT / "target/verus")
    if (TOOLS_DIR / "verus-x86-linux").is_dir():
        rustup = TOOLS_DIR / "rustup"
        env["RUSTUP_HOME"] = str(rustup)
        env["RUSTUP_TOOLCHAIN"] = "1.99.1"
        env["PATH"] = f"{TOOLS_DIR / 'verus-x86-linux'}:{rustup / 'toolchains/1.99.1-x86_64-unknown-linux-gnu/bin'}:{env['PATH']}"
    else:
        env["RUSTUP_TOOLCHAIN"] = "1.99.1"
    return env


def kani_env() -> dict[str, str]:
    env = base_env()
    for k in ("RUSTC", "RUSTDOC", "RUSTUP_TOOLCHAIN"):
        env.pop(k, None)
    env["CARGO_TARGET_DIR"] = str(ROOT / "target/kani")
    if (TOOLS_DIR / "kani-cli").is_dir():
        env["RUSTUP_HOME"] = str(TOOLS_DIR / "kani-rustup")
        env["KANI_HOME"] = str(TOOLS_DIR / "kani-home")
        env["PATH"] = f"{TOOLS_DIR / 'kani-cli/bin'}:{TOOLS_DIR / 'kani-home/kani-0.68.0/toolchain/bin'}:{env['PATH']}"
    return env


def miri_env(tree_borrows: bool = False) -> dict[str, str]:
    env = base_env()
    for k in ("RUSTC", "RUSTDOC"):
        env.pop(k, None)
    env["CARGO_TARGET_DIR"] = str(ROOT / "target/miri")
    if (TOOLS_DIR / "miri-rustup").is_dir():
        rustup = TOOLS_DIR / "miri-rustup"
        env["RUSTUP_HOME"] = str(rustup)
        env["RUSTUP_TOOLCHAIN"] = "nightly-2025-12-08"
        env["PATH"] = f"{rustup / 'toolchains/nightly-2025-12-08-x86_64-unknown-linux-gnu/bin'}:{env['PATH']}"
    else:
        env["RUSTUP_TOOLCHAIN"] = "nightly-2025-12-08"
    if tree_borrows:
        env["MIRIFLAGS"] = "-Zmiri-tree-borrows"
    else:
        env.pop("MIRIFLAGS", None)
    return env


def sbf_tools() -> tuple[str, Path, Path]:
    sbf_bin = shutil.which("cargo-build-sbf")
    if not sbf_bin:
        cand = Path.home() / ".local/share/solana/install/active_release/bin/cargo-build-sbf"
        if cand.is_file():
            sbf_bin = str(cand)
    if not sbf_bin:
        raise SystemExit("cargo-build-sbf not found on PATH (run with Solana/Agave bin on PATH)")
    sbf_rust = Path(os.environ.get("BLUBBER_SBF_RUST") or (Path.home() / ".cache/solana/v1.53/platform-tools/rust"))
    rustc = sbf_rust / "bin/rustc"
    objdump = sbf_rust.parent / "llvm/bin/llvm-objdump"
    if not rustc.is_file() or not objdump.is_file():
        raise SystemExit(f"Pinned Solana v1.53 platform-tools missing under {sbf_rust.parent}")
    return sbf_bin, rustc, objdump


def find_mutants_bin() -> str:
    found = shutil.which("cargo-mutants")
    if found:
        return found
    cand = TOOLS_DIR / "mutants-tool/bin/cargo-mutants"
    if cand.is_file():
        return str(cand)
    raise SystemExit("cargo-mutants 27.1.0 not found (install into refs/formal-tools/mutants-tool)")


def fuzz_env() -> dict[str, str]:
    env = base_env()
    for k in ("RUSTC", "RUSTDOC"):
        env.pop(k, None)
    env["CARGO_TARGET_DIR"] = str(ROOT / "target/fuzz")
    path_parts: list[str] = []
    if (TOOLS_DIR / "fuzz-cli/bin").is_dir():
        path_parts.append(str(TOOLS_DIR / "fuzz-cli/bin"))
    if (TOOLS_DIR / "miri-rustup").is_dir():
        rustup = TOOLS_DIR / "miri-rustup"
        env["RUSTUP_HOME"] = str(rustup)
        env["RUSTUP_TOOLCHAIN"] = "nightly-2025-12-08"
        path_parts.append(str(rustup / "toolchains/nightly-2025-12-08-x86_64-unknown-linux-gnu/bin"))
    else:
        env["RUSTUP_TOOLCHAIN"] = "nightly-2025-12-08"
    if path_parts:
        env["PATH"] = f"{':'.join(path_parts)}:{env['PATH']}"
    if not env.get("CXX"):
        sbf_rust = Path(os.environ.get("BLUBBER_SBF_RUST") or (Path.home() / ".cache/solana/v1.53/platform-tools/rust"))
        sbf_cxx = sbf_rust.parent / "llvm/bin/clang++"
        if sbf_cxx.is_file():
            env["CXX"] = str(sbf_cxx)
    cxx_headers = TOOLS_DIR / "fuzz-cxx/usr/include/c++/12"
    if cxx_headers.is_dir():
        flags = f"-isystem {cxx_headers} -isystem {TOOLS_DIR / 'fuzz-cxx/usr/include/x86_64-linux-gnu/c++/12'}"
        env["CXXFLAGS"] = f"{env['CXXFLAGS']} {flags}".strip() if env.get("CXXFLAGS") else flags
    cxx_lib = TOOLS_DIR / "fuzz-cxx/lib"
    if cxx_lib.is_dir():
        env["LIBRARY_PATH"] = f"{cxx_lib}:{env['LIBRARY_PATH']}" if env.get("LIBRARY_PATH") else str(cxx_lib)
    return env


def check_fuzz(targets: list[str] | None = None, seconds: int = 30) -> None:
    env = fuzz_env()
    if not shutil.which("cargo-fuzz", path=env["PATH"]):
        raise SystemExit("cargo-fuzz not found on PATH or under refs/formal-tools/fuzz-cli/bin")
    chosen = targets or ["validate", "edit"]
    for target in chosen:
        scratch_corpus = ROOT / "target/fuzz-corpus" / target
        artifacts_dir = ROOT / "target/fuzz-artifacts" / target
        scratch_corpus.mkdir(parents=True, exist_ok=True)
        artifacts_dir.mkdir(parents=True, exist_ok=True)
        seed_corpus = ROOT / "fuzz/corpus" / target
        log(f"Running libFuzzer target '{target}' for {seconds}s...")
        run_cmd(
            [
                "cargo",
                "fuzz",
                "run",
                target,
                str(scratch_corpus),
                str(seed_corpus),
                "--fuzz-dir",
                str(ROOT / "fuzz"),
                "--",
                f"-max_total_time={seconds}",
                "-max_len=65536",
                "-timeout=30",
                f"-artifact_prefix={artifacts_dir}/",
            ],
            cwd=ROOT,
            env=env,
        )


# ---------------------------------------------------------------------------
# ELF .stack_sizes & .text parser (unstripped target/sbpf* ELFs)
# ---------------------------------------------------------------------------


def elf_section(data: bytes, name: str) -> bytes | None:
    if len(data) < 64 or data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        raise ValueError("Expected 64-bit little-endian ELF")
    shoff = struct.unpack_from("<Q", data, 40)[0]
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", data, 58)
    headers = [struct.unpack_from("<IIQQQQIIQQ", data, shoff + i * shentsize) for i in range(shnum)]
    _, _, _, _, str_off, str_sz, *_ = headers[shstrndx]
    strtab = data[str_off : str_off + str_sz]
    for sh_name, _, _, _, offset, size, *_ in headers:
        sec_name = strtab[sh_name:].split(b"\0", 1)[0].decode("utf-8", "replace")
        if sec_name == name:
            return data[offset : offset + size]
    return None


def parse_elf_frames(elf_path: Path, objdump: Path) -> tuple[dict[str, int], int]:
    data = elf_path.read_bytes()
    sec = elf_section(data, ".stack_sizes")
    text_sec = elf_section(data, ".text")
    if not sec:
        raise ValueError(f"Missing or empty .stack_sizes in unstripped ELF {elf_path}")
    raw: list[tuple[int, int]] = []
    pos = 0
    while pos < len(sec):
        (addr,) = struct.unpack_from("<Q", sec, pos)
        pos += 8
        size = shift = 0
        while True:
            b = sec[pos]
            pos += 1
            size |= (b & 0x7F) << shift
            if b < 0x80:
                break
            shift += 7
        raw.append((addr, size))
    sym_out = subprocess.check_output([str(objdump), "-t", "--demangle", str(elf_path)], text=True)
    funcs: dict[int, list[str]] = {}
    for addr_hex, name in SYM_RE.findall(sym_out):
        funcs.setdefault(int(addr_hex, 16), []).append(name)
    low = sum(1 for addr, _ in raw if addr in funcs)
    high = sum(1 for addr, _ in raw if (addr >> 32) in funcs)
    shift = 0 if low >= high else 32
    frames: dict[str, int] = {}
    unmatched = 0
    for addr, size in raw:
        names = funcs.get(addr >> shift)
        if not names:
            unmatched += 1
            continue
        for name in names:
            canon = HASH_SUFFIX_RE.sub("", name)
            if size > frames.get(canon, -1):
                frames[canon] = size
    if unmatched:
        raise ValueError(f"{elf_path}: {unmatched}/{len(raw)} unmatched .stack_sizes records")
    return frames, len(text_sec or b"")


# ---------------------------------------------------------------------------
# Individual checks
# ---------------------------------------------------------------------------


def tool_fingerprint(cmd: list[str], env: dict[str, str] | None = None) -> str:
    res = subprocess.run(cmd, cwd=ROOT, env=env or base_env(), text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if res.returncode != 0:
        raise SystemExit(f"Toolchain probe failed ({res.returncode}): {' '.join(cmd)}\n{(res.stdout or '')[-1000:]}")
    return (res.stdout or "").strip()


def check_forbid_unsafe() -> None:
    log("Checking #![forbid(unsafe_code)] across first-party crate roots, fuzz, Kani, and 0 external copy_within...")
    required_roots = [
        ROOT / "fuzz/src/lib.rs",
        ROOT / "fuzz/fuzz_targets/validate.rs",
        ROOT / "fuzz/fuzz_targets/edit.rs",
        ROOT / "verification/kani/src/lib.rs",
    ]
    for req in required_roots:
        if not req.is_file():
            raise SystemExit(f"Expected crate/target file missing for forbid(unsafe_code) check: {req.relative_to(ROOT)}")
    roots = sorted(
        set(
            list((ROOT / "crates").glob("*/src/lib.rs"))
            + list((ROOT / "programs").glob("*/src/lib.rs"))
            + list((ROOT / "tests").glob("*/src/lib.rs"))
            + list((ROOT / "tools").glob("*/src/lib.rs"))
            + list((ROOT / "tools").glob("*/src/main.rs"))
            + list((ROOT / "fuzz/fuzz_targets").glob("*.rs"))
            + required_roots
        )
    )
    for lib_rs in roots:
        if "#![forbid(unsafe_code)]" not in lib_rs.read_text():
            raise SystemExit(f"Missing #![forbid(unsafe_code)] in {lib_rs}")
    scan_dirs = [
        ROOT / "crates/blubber/src",
        ROOT / "programs",
        ROOT / "tools",
    ]
    for base in scan_dirs:
        if not base.exists():
            continue
        for rs in sorted(base.rglob("*.rs")):
            if "tests" in rs.parts or "target" in rs.parts:
                continue
            for lineno, line in enumerate(rs.read_text().splitlines(), 1):
                stripped = line.lstrip()
                if stripped.startswith("//") or stripped.startswith("pub fn copy_within"):
                    continue
                if ".copy_within(" in line:
                    raise SystemExit(
                        f"External .copy_within() outside Verus-verified blubber-core: {rs.relative_to(ROOT)}:{lineno}"
                    )


def check_zero_cruft() -> None:
    log("Checking zero-cruft guards (0 retired legacy files, 0 banned legacy symbols, wired preservation proofs)...")
    retired_paths = [
        # blubber-core retired v0.5 / v0.6 files
        "crates/blubber-core/src/paged_map.rs",
        "crates/blubber-core/src/flat_layout.rs",
        "crates/blubber-core/src/layout.rs",
        "crates/blubber-core/src/layout_head.rs",
        "crates/blubber-core/src/validation.rs",
        "crates/blubber-core/src/leaves.rs",
        "crates/blubber-core/src/struct_layout.rs",
        "crates/blubber-core/src/list_layout.rs",
        "crates/blubber-core/src/map_layout.rs",
        "crates/blubber-core/src/concat_read.rs",
        "crates/blubber-core/src/list_read.rs",
        "crates/blubber-core/src/map_read.rs",
        "crates/blubber-core/src/map_values.rs",
        "crates/blubber-core/src/point_read.rs",
        "crates/blubber-core/src/raw.rs",
        "crates/blubber-core/src/encode/list.rs",
        "crates/blubber-core/src/encode/map.rs",
        "crates/blubber-core/src/encode/product.rs",
        "crates/blubber-core/src/proofs/batched_read.rs",
        "crates/blubber-core/src/proofs/fixed_map_fold.rs",
        # blubber retired v0.5 files
        "crates/blubber/src/view.rs",
        "crates/blubber/src/readers.rs",
        "crates/blubber/src/product.rs",
        "crates/blubber/src/owned.rs",
        "crates/blubber/src/schema_table.rs",
        "crates/blubber/src/meta.rs",
        "crates/blubber/src/reader_work.rs",
        "crates/blubber/src/schema_work.rs",
        "crates/blubber/src/readers_kani.rs",
        "crates/blubber/src/account.rs",
        "crates/blubber/src/__private.rs",
        "crates/blubber/src/session",
        # blubber-derive retired v0.5 files
        "crates/blubber-derive/src/v05.rs",
        "crates/blubber-derive/src/schema.rs",
        "crates/blubber-derive/src/schema_read.rs",
        "crates/blubber-derive/src/generic_schema.rs",
        "crates/blubber-derive/src/fixed.rs",
        "crates/blubber-derive/src/fixed_enum.rs",
        "crates/blubber-derive/src/enum_schema.rs",
        "crates/blubber-derive/src/enums.rs",
        "crates/blubber-derive/src/account.rs",
        "crates/blubber-derive/src/product.rs",
        "crates/blubber-derive/src/hygiene.rs",
    ]
    found_retired: list[str] = [rel for rel in retired_paths if (ROOT / rel).exists()]
    for p in sorted((ROOT / "crates/blubber-core/src/proofs").glob("encoding_*.rs")):
        found_retired.append(p.relative_to(ROOT).as_posix())
    if found_retired:
        raise SystemExit(
            f"ZERO-CRUFT VIOLATION: retired file(s) still present: {', '.join(found_retired)}"
        )

    banned_symbols = [
        "Layout::Tree",
        "FlatTable",
        "__ENCODER_AUDITED",
        "__MEASURE_REUSABLE",
        "__PROJECT_FIELDS",
        "__READ_REGION_NEEDS_LAYOUT",
        "AccountViewBuf",
        "into_variant_record",
        "layouts_compatible",
        "BatchedListIter",
        "BatchedMapIter",
        "WireDescriptor::Raw",
        "#[blubber::schema",
        "#[derive(Fixed)]",
        "PagedMap",
        "PagedSet",
        "FlatList",
        "FlatMap",
        "FlatSet",
        "ChunkedList",
        "open_path_checked",
        "read_path_checked",
        "__blubber_checked",
        "VarEditBuf",
        "newtype(key",
        "PageCapacity",
        "viewAccountUnchecked",
        "viewValueUnchecked",
        "b.flatList",
        "b.chunkedList",
        "b.flatMap",
        "b.pagedMap",
        "b.flatSet",
        "b.pagedSet",
        "todo!(",
        "unimplemented!(",
        "#![allow(dead_code)]",
        # Retired 0.7.0 surface
        "open_verified",
        "edit_verified",
        "skip_auth",
        "RefundPolicy",
        "StateAuth",
        "RawAccountRef",
        "transform_in_place",
        "migrate_from_prefix",
        "write_migrated_slice",
        "parse_spl_token_account_bytes",
        "rotate_suffix",
    ]
    prod_dirs = [
        ROOT / "crates/blubber-core/src",
        ROOT / "crates/blubber/src",
        ROOT / "crates/blubber-derive/src",
        ROOT / "crates/blubber-model/src",
        ROOT / "tools/blubber-codegen/src",
        ROOT / "clients/typescript/src",
        ROOT / "programs",
        ROOT / "benchmarks/compare/program/src",
    ]
    violations: list[str] = []
    for base in prod_dirs:
        if not base.exists():
            continue
        files = list(base.rglob("*.rs")) + list(base.rglob("*.ts"))
        for rs in sorted(files):
            if "target" in rs.parts or "dist" in rs.parts:
                continue
            rel = rs.relative_to(ROOT).as_posix()
            is_ghost_spec = rel == "crates/blubber-core/src/proofs/spec_schema.rs"
            for lineno, line in enumerate(rs.read_text().splitlines(), 1):
                stripped = line.lstrip()
                if stripped.startswith("//") or stripped.startswith("/*") or stripped.startswith("*"):
                    continue
                for sym in banned_symbols:
                    if sym == "FlatTable" and is_ghost_spec:
                        continue
                    if sym in line:
                        violations.append(f"{rel}:{lineno}: banned symbol `{sym}`")
    if violations:
        details = "\n  ".join(violations[:30])
        raise SystemExit(f"ZERO-CRUFT VIOLATION ({len(violations)} hit(s)):\n  {details}")

    # Enforce 0 `#[allow(dead_code)]` across core, runtime, and model crates.
    no_dead_code_dirs = [
        ROOT / "crates/blubber-core/src",
        ROOT / "crates/blubber/src",
        ROOT / "crates/blubber-model/src",
    ]
    dead_code_hits: list[str] = []
    for base in no_dead_code_dirs:
        for rs in sorted(base.rglob("*.rs")):
            rel = rs.relative_to(ROOT).as_posix()
            for lineno, line in enumerate(rs.read_text().splitlines(), 1):
                if "#[allow(dead_code)]" in line or "#![allow(dead_code)]" in line:
                    dead_code_hits.append(f"{rel}:{lineno}: dead_code suppression")
    if dead_code_hits:
        raise SystemExit(
            f"ZERO-CRUFT VIOLATION ({len(dead_code_hits)} dead_code suppression(s)):\n  "
            + "\n  ".join(dead_code_hits[:20])
        )

    # Guard tests, programs, and Kani against stale legacy collection/mode names (including comments).
    retired_legacy_names = [
        "PagedMap",
        "PagedSet",
        "FlatList",
        "FlatMap",
        "FlatSet",
        "ChunkedList",
        "open_path_checked",
        "read_path_checked",
        "PageCapacity",
    ]
    comment_scan_dirs = [
        ROOT / "crates/blubber-core/tests",
        ROOT / "crates/blubber/tests",
        ROOT / "programs",
        ROOT / "tests/mollusk/tests",
        ROOT / "verification/kani/src",
    ]
    comment_hits: list[str] = []
    for base in comment_scan_dirs:
        if not base.exists():
            continue
        for rs in sorted(base.rglob("*.rs")):
            if "target" in rs.parts:
                continue
            rel = rs.relative_to(ROOT).as_posix()
            for lineno, line in enumerate(rs.read_text().splitlines(), 1):
                for sym in retired_legacy_names:
                    if sym in line:
                        comment_hits.append(f"{rel}:{lineno}: retired legacy name `{sym}`")
    if comment_hits:
        raise SystemExit(
            f"ZERO-CRUFT VIOLATION ({len(comment_hits)} stale legacy name(s)):\n  "
            + "\n  ".join(comment_hits[:20])
        )

    pres_path = ROOT / "crates/blubber-core/src/proofs/preservation.rs"
    if not pres_path.is_file():
        raise SystemExit("ZERO-CRUFT VIOLATION: missing crates/blubber-core/src/proofs/preservation.rs")
    pres_text = pres_path.read_text()
    for required_proof in (
        "lemma_splice_region_preserves_valid",
        "lemma_splice_indexed_preserves_valid",
        "_witness",
    ):
        if required_proof not in pres_text:
            raise SystemExit(
                f"ZERO-CRUFT VIOLATION: {pres_path.relative_to(ROOT)} missing required validity preservation item `{required_proof}`"
            )
    log("  Zero-cruft guard PASS (0 retired files, 0 banned symbols, validity preservation witnesses present).")


def check_doc_hygiene() -> None:
    log("Checking documentation version, retired-API, CU-budget, and receipt hygiene...")
    checker = ROOT / "public/.github/check-links.py"
    if not checker.is_file():
        checker = ROOT / ".github/check-links.py"
    run_cmd(["python3", str(checker), "--hygiene-only"])


def check_fmt_clippy_doc(run_doc: bool = True) -> None:
    log("Running fmt + clippy...")
    run_cmd(["cargo", f"+{HOST_RUST}", "fmt", "--all", "--", "--check"])
    run_cmd(["cargo", f"+{HOST_RUST}", "clippy", "--workspace", "--all-targets", "--all-features", "--locked", "--", "-D", "warnings"])
    if run_doc:
        log("Running rustdoc -D warnings...")
        env = base_env()
        env["RUSTDOCFLAGS"] = "-D warnings"
        run_cmd(["cargo", f"+{HOST_RUST}", "doc", "--no-deps", "--workspace", "--all-features", "--locked"], env=env)
    if shutil.which("cargo-deny"):
        log("Running cargo deny check...")
        offline = os.environ.get("CARGO_NET_OFFLINE", "").lower() in ("1", "true", "yes")
        deny_cmd = [
            "cargo", "deny", "--locked",
            *(["--offline"] if offline else []),
            "--all-features", "--exclude-dev", "--exclude-unpublished",
            "--config", "deny.toml", "check",
            *(["bans", "licenses", "sources"] if offline else []),
        ]
        run_cmd(deny_cmd)


def check_host_tests(matrix: bool = False) -> None:
    if not matrix:
        log("Running fast host tests (blubber-core + blubber suites)...")
        run_cmd([
            "cargo", f"+{HOST_RUST}", "test", "-p", "blubber-core", "--locked",
            "--lib",
            "--test", "foundations",
            "--test", "codecs_and_transforms",
            "--test", "chunked_list",
            "--test", "search_map_ops",
            "--test", "splice_preservation",
        ])
        run_cmd([
            "cargo", f"+{HOST_RUST}", "test", "-p", "blubber", "--features", "alloc,derive,pinocchio",
            "--locked", "--lib",
            "--test", "traits_identity",
            "--test", "handles_collections",
            "--test", "pinocchio",
            "--test", "guard",
            "--test", "derive_e2e",
            "--test", "regressions",
        ])
        return
    log("Running host test matrix (no-default, alloc+derive, all-features, doctests)...")
    run_cmd(["cargo", f"+{HOST_RUST}", "test", "-p", "blubber", "--no-default-features", "--lib", "--locked"])
    run_cmd(["cargo", f"+{HOST_RUST}", "test", "-p", "blubber", "--no-default-features", "--doc", "--locked"])
    run_cmd(["cargo", f"+{HOST_RUST}", "test", "-p", "blubber-core", "-p", "blubber-derive", "-p", "blubber-model", "--locked"])
    run_cmd([
        "cargo", f"+{HOST_RUST}", "test", "-p", "blubber", "--features", "alloc,derive", "--locked",
        "--lib",
        "--test", "traits_identity",
        "--test", "handles_collections",
        "--test", "derive_e2e",
    ])
    run_cmd([
        "cargo", f"+{HOST_RUST}", "test", "-p", "blubber", "--all-features", "--locked",
        "--lib",
        "--test", "traits_identity",
        "--test", "handles_collections",
        "--test", "pinocchio",
        "--test", "guard",
        "--test", "derive_e2e",
        "--test", "ts_parity",
        "--test", "regressions",
    ])
    run_cmd(["cargo", f"+{HOST_RUST}", "test", "-p", "blubber", "--all-features", "--doc", "--locked"])
    run_cmd(["cargo", f"+{HOST_RUST}", "test", "--locked", "-p", "blubber-fuzz-replay",
             "-p", "blubber-doc-examples", "-p", "blubber-ide-consumer", "-p", "blubber-verus-consumer"])


def check_msrv() -> None:
    log("Checking MSRV 1.89.0...")
    run_cmd(["cargo", "+1.89.0", "check", "--locked", "-p", "blubber-core", "-p", "blubber-derive",
             "-p", "blubber", "--all-features"])
    run_cmd(["cargo", "+1.89.0", "check", "--locked", "-p", "blubber-verus-consumer"])
    run_cmd(["cargo", "+1.89.0", "check", "--manifest-path", "tools/blubber-codegen/Cargo.toml", "--locked"])


def check_typescript(require_litesvm: bool = False) -> None:
    log("Testing blubber-client (TypeScript)...")
    env = base_env()
    demo_so = ROOT / "target/verify-sbf-v3/blubber_demo.so"
    quickstart_so = ROOT / "target/verify-sbf-v3/blubber_quickstart.so"
    if require_litesvm and (not demo_so.exists() or not quickstart_so.exists()):
        raise SystemExit(
            f"LiteSVM E2E requires compiled SBF ELFs ({demo_so} and {quickstart_so}); run check_sbf first"
        )
    if demo_so.exists() and quickstart_so.exists():
        ts_tmp = ROOT / "clients/typescript/.tmp"
        ts_tmp.mkdir(parents=True, exist_ok=True)
        schema_json = ts_tmp / "blubber-schema.json"
        gen_ts = ts_tmp / "generated-schema.ts"
        export_env = dict(env)
        export_env["BLUBBER_EXPORT_SCHEMA_OUT"] = str(schema_json)
        run_cmd(
            ["cargo", f"+{HOST_RUST}", "test", "-p", "blubber-mollusk", "--features", "alloc",
             "--test", "schema_export", "--locked"],
            env=export_env,
        )
        run_cmd(
            ["cargo", f"+{HOST_RUST}", "run", "--manifest-path", "tools/blubber-codegen/Cargo.toml",
             "--locked", "--", "--kit", "--out-ts", str(gen_ts), str(schema_json)],
            env=env,
        )
        env["BLUBBER_DEMO_SO"] = str(demo_so)
        env["BLUBBER_QUICKSTART_SO"] = str(quickstart_so)
        env["BLUBBER_GENERATED_SCHEMA_TS"] = str(gen_ts)
        if require_litesvm:
            env["BLUBBER_REQUIRE_LITESVM"] = "1"
        log("  LiteSVM E2E enabled (blubber_demo.so + blubber_quickstart.so + generated schema.ts)")
    run_cmd(["npm", "--prefix", "clients/typescript", "test"], env=env)


def check_codegen() -> None:
    log("Testing blubber-codegen (isolated workspace)...")
    manifest = "tools/blubber-codegen/Cargo.toml"
    run_cmd(["cargo", f"+{HOST_RUST}", "fmt", "--manifest-path", manifest, "--", "--check"])
    run_cmd(["cargo", f"+{HOST_RUST}", "clippy", "--manifest-path", manifest, "--all-targets", "--locked", "--", "-D", "warnings"])
    run_cmd(["cargo", f"+{HOST_RUST}", "test", "--manifest-path", manifest, "--locked"])


def check_verus(use_cache: bool = True) -> int:
    env = verus_env()
    verus_ver = tool_fingerprint(["verus", "--version"], env=env)
    digest = hash_paths(
        [
            "Cargo.toml",
            "crates/blubber-core/src/**/*.rs",
            "crates/blubber-core/Cargo.toml",
            "crates/blubber-derive/src/**/*.rs",
            "crates/blubber-derive/Cargo.toml",
            "crates/blubber/src/**/*.rs",
            "crates/blubber/Cargo.toml",
            "tests/verus-consumer/src/**/*.rs",
            "tests/verus-consumer/Cargo.toml",
            "Cargo.lock",
            "scripts/verify.py",
        ],
        f"verus-v3|{verus_ver}|--no-cheating|--rlimit=60",
    )
    if cache_hit("verus", digest, use_cache):
        meta = json.loads((CACHE_DIR / "verus.json").read_text())
        verified = int(meta.get("verified_count", 0))
        if verified > 0:
            log(f"Verus core + consumer proof: CACHE HIT ({verified} verified)")
            return verified
    log("Running Verus negative canaries (false assert + --no-cheating external_body)...")
    with tempfile.TemporaryDirectory() as td:
        false_canary = Path(td) / "false_canary.rs"
        false_canary.write_text("use vstd::prelude::*;\nverus! { proof fn false_canary() { assert(1 == 2); } }\nfn main() {}\n")
        res = run_cmd(["verus", "--no-cheating", str(false_canary)], env=env, capture=True, check=False)
        out = res.stdout or ""
        if res.returncode == 0 or ("assertion failed" not in out and "0 verified, 1 errors" not in out):
            raise SystemExit(f"Verus false-assertion canary FAILED (rc={res.returncode}):\n{out[-1000:]}")
        cheat_canary = Path(td) / "cheat_canary.rs"
        cheat_canary.write_text(
            "use vstd::prelude::*;\nverus! { #[verifier::external_body] proof fn cheat() ensures false {} }\nfn main() {}\n"
        )
        res_cheat = run_cmd(["verus", "--no-cheating", str(cheat_canary)], env=env, capture=True, check=False)
        out_cheat = res_cheat.stdout or ""
        if res_cheat.returncode == 0 or "external_body" not in out_cheat:
            raise SystemExit(f"Verus --no-cheating canary FAILED (rc={res_cheat.returncode}):\n{out_cheat[-1000:]}")
    log("Running Verus proof on blubber-core (--no-cheating --rlimit 60)...")
    run_cmd(["cargo", "clean", "-p", "blubber-core", "-p", "blubber-verus-consumer"], env=env, capture=True)
    res = run_cmd(
        ["cargo", "verus", "verify", "-p", "blubber-core", "--locked",
         "--fwd-verus-args-to", "roots",
         "--", "--no-cheating", "--rlimit", "60"],
        env=env,
        capture=True,
    )
    out = res.stdout or ""
    m = re.search(r"verification results::\s+(\d+)\s+verified,\s+0\s+errors", out)
    if not m or int(m.group(1)) < 420:
        print(out[-4000:], file=sys.stderr, flush=True)
        raise SystemExit("Verus output missing >= 420 verified items with 0 errors")
    core_verified = int(m.group(1))
    log(f"  Verus verified blubber-core: {core_verified} items, 0 errors (--no-cheating).")
    log("Running Verus proof on blubber-verus-consumer (--no-cheating --rlimit 60)...")
    res_cons = run_cmd(
        ["cargo", "verus", "verify", "-p", "blubber-verus-consumer", "--locked",
         "--", "--no-cheating", "--rlimit", "60"],
        env=env,
        capture=True,
    )
    out_cons = res_cons.stdout or ""
    matches_cons = re.findall(r"verification results::\s+(\d+)\s+verified,\s+0\s+errors", out_cons)
    if not matches_cons or int(matches_cons[-1]) < 80:
        print(out_cons[-4000:], file=sys.stderr, flush=True)
        raise SystemExit("Verus consumer output missing >= 80 verified items with 0 errors")
    consumer_verified = int(matches_cons[-1])
    verified = core_verified + consumer_verified
    log(f"  Verus verified blubber-verus-consumer: {consumer_verified} items, 0 errors (--no-cheating). Total: {verified}.")
    cache_store("verus", digest, {"verified_count": verified, "core_verified": core_verified, "consumer_verified": consumer_verified})
    return verified


def build_sbf_elf(
    sbf_bin: str,
    rustc: Path,
    manifest: str,
    package: str,
    arch: str,
    out_dir: Path,
    features: str = "",
    extra_env: dict[str, str] | None = None,
    expect_stack_overflow: bool = False,
) -> Path:
    target = "sbpfv3-solana-solana" if arch == "v3" else "sbpf-solana-solana"
    env = base_env()
    env["RUSTC"] = str(rustc)
    env["PATH"] = f"{rustc.parent}:{Path(sbf_bin).parent}:{env['PATH']}"
    env["RUSTC_BOOTSTRAP"] = "1"
    existing_flags = env.get("RUSTFLAGS", "").strip()
    env["RUSTFLAGS"] = f"{existing_flags} -Zemit-stack-sizes".strip()
    if extra_env:
        env.update(extra_env)
    out_dir.mkdir(parents=True, exist_ok=True)
    if expect_stack_overflow:
        run_cmd(["cargo", "clean", "--manifest-path", manifest, "--release", "--target", target, "--package", package, "--locked"],
                env=env, capture=True)
    cmd = [sbf_bin, "--tools-version", "v1.53", "--skip-tools-install", "--no-rustup-override",
           "--jobs", str(min(os.cpu_count() or 4, 8)), "--arch", arch,
           "--manifest-path", manifest, "--sbf-out-dir", str(out_dir)]
    if features:
        cmd += ["--features", features]
    cmd += ["--", "--locked"]
    res = run_cmd(cmd, env=env, capture=True, check=False)
    has_diag = bool(SBF_STACK_DIAG_RE.search(res.stdout or ""))
    if expect_stack_overflow:
        if not has_diag:
            raise SystemExit(f"Overflow canary FAILED: expected stack diagnostic for {package} ({arch})")
        return out_dir
    if res.returncode != 0 or has_diag:
        print((res.stdout or "")[-4000:], file=sys.stderr, flush=True)
        raise SystemExit(f"SBF build failed or emitted stack overflow diagnostic: {package} ({arch})")
    return Path(env["CARGO_TARGET_DIR"]) / target / "release"


def check_sbf(smoke: bool = False, use_cache: bool = True, report_only_budgets: bool = False) -> None:
    budgets = tomllib.loads((ROOT / "benchmarks/budgets.toml").read_text())
    cfg_report_only = bool(budgets.get("enforcement", {}).get("report_only_text_and_cu", False))
    report_only = (
        report_only_budgets
        or cfg_report_only
        or os.environ.get("BLUBBER_BUDGETS_REPORT_ONLY", "").lower() in ("1", "true", "yes")
    )
    sbf_bin, rustc, objdump = sbf_tools()
    sbf_ver = tool_fingerprint([str(rustc), "--version", "--verbose"])
    digest = hash_paths([
        "Cargo.toml", "crates/*/Cargo.toml", "tests/mollusk/Cargo.toml",
        "crates/blubber-core/src/**/*.rs", "crates/blubber-derive/src/**/*.rs", "crates/blubber/src/**/*.rs",
        "programs/**/*.rs", "programs/**/Cargo.toml", "tests/mollusk/**/*.rs", "benchmarks/budgets.toml",
        "Cargo.lock", "scripts/verify.py",
    ], f"sbf-v3-smoke={smoke}|report_only={report_only}|{sbf_ver}")
    if cache_hit(f"sbf-{'smoke' if smoke else 'full'}", digest, use_cache):
        log("SBF stack + Mollusk + CU check: CACHE HIT")
        return

    max_frame = int(budgets["stack"]["max_frame_bytes"])
    out_v3 = ROOT / "target/verify-sbf-v3"
    out_v0 = ROOT / "target/verify-sbf-v0"
    tmp_out = ROOT / "target/verify-sbf-tmp"

    for stale_dir in (out_v0, tmp_out):
        if stale_dir.exists():
            shutil.rmtree(stale_dir)
    if not smoke and out_v3.exists():
        shutil.rmtree(out_v3)

    # 1. Build headline stack-checked programs on BOTH v3 and v0, inspecting UNSTRIPPED ELFs!
    for name, cfg in budgets["stack"]["programs"].items():
        arches = ["v0"] if (smoke and name != "blubber-quickstart") else cfg["arches"]
        if smoke and name not in {"blubber-quickstart", "blubber-demo", "borrow-resize"}:
            continue
        for arch in arches:
            out = out_v3 if arch == "v3" else out_v0
            unstripped_dir = build_sbf_elf(
                sbf_bin, rustc, cfg["manifest"], cfg["package"], arch, out, cfg.get("features", ""),
            )
            frames, text_bytes = parse_elf_frames(unstripped_dir / cfg["elf"], objdump)
            worst_sym, worst_sz = max(frames.items(), key=lambda kv: kv[1])
            log(f"  SBF {arch} {name}: max_frame={worst_sz} B (limit {max_frame} B, {worst_sym}), .text={text_bytes} B")
            if worst_sz > max_frame:
                raise SystemExit(f"STACK CEILING EXCEEDED: {name} ({arch}) {worst_sz} > {max_frame} ({worst_sym})")
            if text_bytes > cfg["max_text_bytes"]:
                if report_only:
                    log(f"  [report-only] .text exceeds baseline: {name} ({arch}) {text_bytes} > {cfg['max_text_bytes']}")
                else:
                    raise SystemExit(f".text CEILING EXCEEDED: {name} ({arch}) {text_bytes} > {cfg['max_text_bytes']}")

    # 2. Overflow canary (must emit stack overflow diagnostic on v0)
    log("  SBF v0 overflow canary (stack-matrix --features overflow)...")
    build_sbf_elf(sbf_bin, rustc, "programs/stack-matrix/Cargo.toml", "blubber-stack-matrix",
                  "v0", tmp_out, "overflow", expect_stack_overflow=True)

    # 3. Thin-LTO consumer canary
    log("  SBF v0 thin-LTO consumer stack canary (blubber-quickstart)...")
    thin_dir = build_sbf_elf(sbf_bin, rustc, "programs/blubber-quickstart/Cargo.toml", "blubber-quickstart",
                             "v0", tmp_out, extra_env={"CARGO_PROFILE_RELEASE_LTO": "thin"})
    thin_frames, _ = parse_elf_frames(thin_dir / "blubber_quickstart.so", objdump)
    thin_worst = max(thin_frames.values())
    thin_limit = int(budgets["stack"]["thin_lto_max_frame_bytes"])
    log(f"  SBF v0 thin-LTO quickstart: max_frame={thin_worst} B (limit {thin_limit} B)")
    if thin_worst > thin_limit:
        raise SystemExit(f"THIN-LTO STACK CEILING EXCEEDED: {thin_worst} > {thin_limit}")

    if smoke:
        env = base_env()
        env["SBF_OUT_DIR"] = str(out_v0)
        env["RUST_LOG"] = "error"
        run_cmd(["cargo", f"+{HOST_RUST}", "test", "-p", "blubber-mollusk", "--features", "sbf-tests",
                 "--test", "quickstart", "--test", "tour", "--locked"], env=env)
        cache_store("sbf-smoke", digest)
        return

    # 4. Build extra v3 ELFs once & run Mollusk runtime + CU budgets
    for name, cfg in budgets["sbf_v3"]["extra_programs"].items():
        unstripped_dir = build_sbf_elf(
            sbf_bin, rustc, cfg["manifest"], cfg["package"], "v3", tmp_out, cfg.get("features", ""),
        )
        frames, _ = parse_elf_frames(unstripped_dir / cfg["elf"], objdump)
        worst_sz = max(frames.values())
        log(f"  SBF v3 {name}: max_frame={worst_sz} B (limit {max_frame} B)")
        if worst_sz > max_frame:
            raise SystemExit(f"STACK CEILING EXCEEDED: {name} (v3) {worst_sz} > {max_frame}")
        shutil.copy2(tmp_out / cfg["elf"], out_v3 / cfg["out_name"])

    env = base_env()
    env["SBF_OUT_DIR"] = str(out_v3)
    env["RUST_LOG"] = "error"
    log("Running all 8 Mollusk SBF v3 test suites...")
    run_cmd(["cargo", f"+{HOST_RUST}", "test", "-p", "blubber-mollusk", "--features", "sbf-tests",
             "--test", "quickstart", "--test", "tour", "--test", "pinocchio_lifecycle",
             "--test", "enums", "--test", "identity", "--test", "policy",
             "--test", "schema_digest", "--test", "stack_matrix", "--locked"], env=env)

    log("Running SBF v3 compute_units bench and enforcing benchmarks/budgets.toml...")
    cu_res = run_cmd(["cargo", f"+{HOST_RUST}", "bench", "-p", "blubber-mollusk", "--bench", "compute_units", "--locked"],
                     env=env, capture=True)
    observed: dict[str, int] = {}
    for line in (cu_res.stdout or "").splitlines():
        parts = line.split(",")
        if len(parts) == 4 and parts[1].isdigit():
            observed[parts[0]] = int(parts[1])
    for case, ceiling in budgets["cu"]["v3"].items():
        if case not in observed:
            if report_only:
                log(f"  [report-only] CU bench missing baseline case: {case}")
                continue
            raise SystemExit(f"CU bench missing expected headline case: {case}")
        actual = observed[case]
        if actual > ceiling:
            if report_only:
                log(f"  [report-only] CU exceeds baseline: {case} = {actual} > {ceiling}")
            else:
                raise SystemExit(f"CU BUDGET EXCEEDED: {case} = {actual} > {ceiling}")
    log(f"  All {len(budgets['cu']['v3'])} headline SBF v3 CU budgets {'reported' if report_only else 'passed'}.")
    cache_store("sbf-full", digest)


def is_sbf_only_mutant_file(path: str) -> bool:
    norm = Path(path).as_posix()
    return norm == "crates/blubber/src/pinocchio.rs" or norm.startswith("crates/blubber/src/pinocchio/")


def git_commit_exists(repo_root: Path, ref: str) -> bool:
    res = subprocess.run(
        ["git", "-C", str(repo_root), "rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return res.returncode == 0


def resolve_mutants_diff_base(repo_root: Path, base_ref: str) -> str:
    if git_commit_exists(repo_root, base_ref):
        return base_ref
    if base_ref != "HEAD~1":
        raise SystemExit(f"Invalid --base ref: {base_ref}")
    if git_commit_exists(repo_root, "HEAD"):
        has_wt_diff = (
            subprocess.run(
                ["git", "-C", str(repo_root), "diff", "--quiet", "HEAD"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ).returncode
            != 0
        )
        if has_wt_diff:
            log("PR-diff mutants: HEAD~1 unavailable (shallow/root commit); falling back to HEAD for working-tree diff.")
            return "HEAD"
    log(f"PR-diff mutants: HEAD~1 unavailable (shallow/root commit); falling back to empty tree {EMPTY_TREE_SHA}.")
    return EMPTY_TREE_SHA


def collect_mutants_diff(repo_root: Path, base_ref: str) -> tuple[list[str], str]:
    effective_base = resolve_mutants_diff_base(repo_root, base_ref)
    diff_out = subprocess.check_output(
        ["git", "-C", str(repo_root), "diff", "--name-only", effective_base],
        text=True,
    )
    tracked_raw = [f for f in diff_out.splitlines() if f.startswith("crates/blubber/src/") and f.endswith(".rs")]
    untracked_out = subprocess.check_output(
        ["git", "-C", str(repo_root), "ls-files", "--others", "--exclude-standard", "--", "crates/blubber/src/"],
        text=True,
    )
    untracked_raw = [f for f in untracked_out.splitlines() if f.startswith("crates/blubber/src/") and f.endswith(".rs")]

    skipped_sbf = [f for f in dict.fromkeys(tracked_raw + untracked_raw) if is_sbf_only_mutant_file(f)]
    if skipped_sbf:
        log(f"PR-diff mutants: skipping SBF-only adapter file(s) (require SBF/Mollusk): {skipped_sbf}")

    tracked = [f for f in tracked_raw if not is_sbf_only_mutant_file(f)]
    untracked = [f for f in untracked_raw if not is_sbf_only_mutant_file(f)]
    target_files = list(dict.fromkeys(tracked + untracked))
    if not target_files:
        return [], ""

    patch_parts: list[str] = []
    if tracked:
        tracked_patch = subprocess.check_output(
            [
                "git", "-C", str(repo_root),
                "-c", "diff.noprefix=false",
                "-c", "diff.mnemonicPrefix=false",
                "-c", "diff.relative=false",
                "diff", "--src-prefix=a/", "--dst-prefix=b/",
                effective_base, "--", *tracked,
            ],
            text=True,
        )
        if tracked_patch:
            patch_parts.append(tracked_patch if tracked_patch.endswith("\n") else tracked_patch + "\n")

    for uf in untracked:
        res = subprocess.run(
            [
                "git", "-C", str(repo_root),
                "-c", "diff.noprefix=false",
                "-c", "diff.mnemonicPrefix=false",
                "-c", "diff.relative=false",
                "diff", "--no-index", "--src-prefix=a/", "--dst-prefix=b/",
                "--", "/dev/null", uf,
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if res.returncode not in (0, 1):
            raise SystemExit(
                f"git diff --no-index failed for untracked file {uf} (exit {res.returncode}): {res.stderr.strip()}"
            )
        if res.stdout:
            patch_parts.append(res.stdout if res.stdout.endswith("\n") else res.stdout + "\n")

    return target_files, "".join(patch_parts)


def load_mutant_outcomes(stage_name: str, res: subprocess.CompletedProcess[str], out_dir: Path) -> list[dict]:
    outcomes_path = out_dir / "mutants.out/outcomes.json"
    if res.returncode not in (0, 2, 3) or not outcomes_path.is_file():
        if res.stdout:
            print(res.stdout[-4000:], file=sys.stderr, flush=True)
        raise SystemExit(f"Mutants {stage_name} failed (exit {res.returncode})")
    outcomes = json.loads(outcomes_path.read_text())["outcomes"]
    for o in outcomes:
        if o.get("scenario") == "Baseline" and o.get("summary") != "Success":
            if res.stdout:
                print(res.stdout[-4000:], file=sys.stderr, flush=True)
            raise SystemExit(
                f"Mutants {stage_name} baseline failed (summary={o.get('summary')!r}, exit {res.returncode})"
            )
    return outcomes


def latest_semver_baseline_tag(repo_root: Path) -> str | None:
    res = subprocess.run(
        ["git", "-C", str(repo_root), "tag", "--list", "v*", "--sort=-v:refname"],
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    if res.returncode != 0:
        return None
    for tag in res.stdout.splitlines():
        tag = tag.strip()
        if tag and git_commit_exists(repo_root, tag):
            return tag
    return None


def is_semver_offline_network_error(output: str) -> bool:
    if not output:
        return False
    return bool(SEMVER_OFFLINE_RE.search(output)) and not bool(SEMVER_FAILURE_RE.search(output))


def check_mutants(mode: str, files: list[str] | None = None, base_ref: str = "HEAD~1", use_cache: bool = True) -> None:
    mutants_bin = find_mutants_bin()
    ex_cfg = tomllib.loads((ROOT / "mutants-exemptions.toml").read_text())
    max_ex = int(ex_cfg.get("max_entries", 25))
    exemptions = ex_cfg.get("exemptions", [])
    if len(exemptions) > max_ex:
        raise SystemExit(f"mutants-exemptions.toml exceeds hard cap: {len(exemptions)} > {max_ex}")

    diff_patch = ""
    if mode == "boundary":
        target_files = files or [
            "crates/blubber/src/codecs.rs",
            "crates/blubber/src/transform.rs",
        ]
    elif mode == "files":
        target_files = files or []
    else:
        target_files, diff_patch = collect_mutants_diff(ROOT, base_ref)
        if not target_files:
            log("PR-diff mutants: no host-tested crates/blubber/src/*.rs changes, skipping.")
            return
        if not diff_patch.strip():
            log("PR-diff mutants: empty diff in host-tested crates/blubber/src/*.rs, skipping.")
            return

    mutants_ver = tool_fingerprint([mutants_bin, "mutants", "--version"])
    digest_extra = f"mutants-v6-{mode}|{mutants_ver}"
    if mode == "diff":
        digest_extra += f"-{hashlib.sha256(diff_patch.encode()).hexdigest()}"
    digest = hash_paths(
        target_files + [
            "Cargo.toml",
            "crates/*/Cargo.toml",
            "crates/blubber-core/src/**/*.rs",
            "crates/blubber-core/tests/**/*.rs",
            "crates/blubber-derive/src/**/*.rs",
            "crates/blubber/src/**/*.rs",
            "crates/blubber/tests/*.rs",
            "mutants-exemptions.toml",
            "Cargo.lock",
            "scripts/verify.py",
        ],
        digest_extra,
    )
    if cache_hit(f"mutants-{mode}", digest, use_cache):
        log(f"Mutants ({mode}): CACHE HIT")
        return

    env = base_env()
    env.pop("CARGO_TARGET_DIR", None)
    env["RUSTUP_TOOLCHAIN"] = HOST_RUST
    env["CARGO_PROFILE_TEST_DEBUG"] = "0"
    env["CARGO_PROFILE_TEST_DEBUG_ASSERTIONS"] = "true"
    env["CARGO_PROFILE_TEST_OVERFLOW_CHECKS"] = "true"
    env["PROPTEST_MAX_SHRINK_TIME"] = "1"
    jobs = str(min(max((os.cpu_count() or 4) // 2, 2), 8))

    pkg_groups: dict[str, list[str]] = {}
    for tf in target_files:
        norm = Path(tf).as_posix()
        if norm.startswith("crates/blubber-core/"):
            pkg_groups.setdefault("blubber-core", []).append(norm)
        else:
            pkg_groups.setdefault("blubber", []).append(norm)

    def fn_name_of(m: dict) -> str:
        fn = m.get("function")
        return fn["function_name"] if isinstance(fn, dict) and "function_name" in fn else "<none>"

    def key_of(o: dict) -> tuple[str, int, str, str]:
        m = o["scenario"]["Mutant"]
        return (m["file"], m["span"]["start"]["line"], fn_name_of(m), m["replacement"])

    def ex_matches(o: dict, e: dict) -> bool:
        m = o["scenario"]["Mutant"]
        if m["file"] != e["file"] or fn_name_of(m) != e["function"] or m["replacement"] != e["replacement"]:
            return False
        return "line" not in e or m["span"]["start"]["line"] == int(e["line"])

    total_caught = 0
    total_exempted = 0
    with tempfile.TemporaryDirectory(prefix="blubber-mutants-") as td:
        for pkg, pkg_files in pkg_groups.items():
            pkg_td = Path(td) / pkg
            pkg_td.mkdir(parents=True, exist_ok=True)
            out1 = pkg_td / "stage1"
            if pkg == "blubber-core":
                pkg_flags = ["--package", "blubber-core"]
                stage1_args = [
                    "--cargo-arg=--lib",
                    "--cargo-arg=--test=foundations",
                    "--cargo-arg=--test=codecs_and_transforms",
                    "--cargo-arg=--test=search_map_ops",
                    "--cargo-arg=--test=splice_preservation",
                    "--cargo-arg=--test=words",
                    "--cargo-arg=--test=splice",
                ]
                stage2_args = [
                    "--cargo-arg=--test=chunked_list",
                ]
            else:
                pkg_flags = ["--package", "blubber", "--features", "alloc,derive,pinocchio"]
                stage1_args = [
                    "--cargo-arg=--lib",
                    "--cargo-arg=--test=traits_identity",
                    "--cargo-arg=--test=handles_collections",
                    "--cargo-arg=--test=pinocchio",
                    "--cargo-arg=--test=guard",
                    "--cargo-arg=--test=regressions",
                ]
                stage2_args = ["--cargo-arg=--test=derive_e2e"]

            if mode == "diff":
                patch_path = pkg_td / "diff.patch"
                patch_path.parent.mkdir(parents=True, exist_ok=True)
                patch_path.write_text(diff_patch)
                scope_args = ["--in-diff", str(patch_path)]
                list_res = subprocess.run(
                    [
                        mutants_bin, "mutants", "--no-config", *pkg_flags,
                        "--error", "crate::ErrorKind::InvalidBoundary.into()",
                        *scope_args, "--list", "--json", "--colors", "never",
                    ],
                    cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                )
                if list_res.returncode != 0:
                    print((list_res.stderr or list_res.stdout or "")[-4000:], file=sys.stderr)
                    raise SystemExit(f"Mutants --list failed for {pkg} (exit {list_res.returncode})")
                listed = json.loads(list_res.stdout) if list_res.stdout.strip() else []
                if not listed:
                    log(f"PR-diff mutants ({pkg}): 0 mutants in touched hunks of {pkg_files}, skipping.")
                    continue
                log(f"Mutants Stage 1 ({pkg} suite) on {len(listed)} diff mutant(s) across {pkg_files}...")
            else:
                scope_args = [a for f in pkg_files for a in ("--file", f)]
                log(f"Mutants Stage 1 ({pkg} suite) on {pkg_files}...")

            common = [
                mutants_bin, "mutants", "--no-config", *pkg_flags,
                "--error", "crate::ErrorKind::InvalidBoundary.into()", *scope_args, "--baseline", "run",
                "--gitignore", "true", "--jobs", jobs, "--build-timeout", "180",
                "--cargo-arg=--locked", "--no-times", "--colors", "never",
            ]
            res1 = run_cmd(
                common + ["--timeout", "90", *stage1_args, "--output", str(out1)],
                env=env, capture=True, check=False,
            )
            outcomes1 = load_mutant_outcomes(f"{pkg} Stage 1", res1, out1)

            mutant_outcomes1 = [
                o for o in outcomes1
                if isinstance(o.get("scenario"), dict) and "Mutant" in o["scenario"]
            ]
            if mode != "diff":
                active_files = {Path(f).as_posix() for f in pkg_files}
                drifted = [
                    e for e in exemptions
                    if Path(e["file"]).as_posix() in active_files
                    and not any(ex_matches(o, e) for o in mutant_outcomes1)
                ]
                if drifted:
                    details = "; ".join(
                        f"{e['file']}:{e.get('line', '?')} ({e['function']})"
                        for e in drifted
                    )
                    raise SystemExit(
                        f"stale/drifted exemption in mutants-exemptions.toml: {details} matched 0 mutants"
                    )

            caught_outcomes: list[dict] = []
            caught: set[tuple[str, int, str, str]] = set()
            missed_s1: list[dict] = []
            for o in mutant_outcomes1:
                if o["summary"] == "CaughtMutant":
                    caught.add(key_of(o))
                    caught_outcomes.append(o)
                elif o["summary"] in ("MissedMutant", "Timeout"):
                    missed_s1.append(o)

            # Only pass unexempted Stage-1 survivors to Stage 2, matched precisely by file:line:col!
            stage2_candidates = [o for o in missed_s1 if not any(ex_matches(o, e) for e in exemptions)]
            stage2_summaries: dict[tuple[str, int, str, str], str] = {}
            if stage2_candidates:
                log(f"Mutants Stage 2 ({pkg}) on {len(stage2_candidates)} Stage-1 survivor(s)...")
                out2 = pkg_td / "stage2"
                pats = sorted({
                    re.escape(f"{o['scenario']['Mutant']['file']}:{o['scenario']['Mutant']['span']['start']['line']}:{o['scenario']['Mutant']['span']['start']['column']}:")
                    for o in stage2_candidates
                })
                re_arg = "|".join(pats)
                res2 = run_cmd(
                    common + ["--timeout", "240", "--re", re_arg, *stage2_args, "--output", str(out2)],
                    env=env, capture=True, check=False,
                )
                outcomes2 = load_mutant_outcomes(f"{pkg} Stage 2", res2, out2)
                for o in outcomes2:
                    if not isinstance(o.get("scenario"), dict) or "Mutant" not in o["scenario"]:
                        continue
                    k = key_of(o)
                    stage2_summaries[k] = o["summary"]
                    if o["summary"] == "CaughtMutant":
                        caught.add(k)
                        caught_outcomes.append(o)

            stale = [e for e in exemptions if any(ex_matches(o, e) for o in caught_outcomes)]
            if stale:
                raise SystemExit(f"STALE MUTANT EXEMPTIONS (caught & exempted != empty): {stale}")
            unexempted = [o for o in missed_s1 if key_of(o) not in caught and not any(ex_matches(o, e) for e in exemptions)]
            if unexempted:
                for o in unexempted[:30]:
                    m = o["scenario"]["Mutant"]
                    status = stage2_summaries.get(key_of(o), o["summary"])
                    label = "TIMEOUT" if status == "Timeout" else "SURVIVED"
                    print(f"  {label}: {m['file']}:{m['span']['start']['line']} {fn_name_of(m)} -> {m['replacement']}", file=sys.stderr)
                raise SystemExit(f"Mutation check FAILED ({pkg}): {len(unexempted)} unexempted survivor(s)")
            active_exempted = sum(1 for o in missed_s1 if key_of(o) not in caught and any(ex_matches(o, e) for e in exemptions))
            total_caught += len(caught)
            total_exempted += active_exempted
        log(f"Mutants ({mode}): 100% caught ({total_caught} caught, {total_exempted} exempted).")
    cache_store(f"mutants-{mode}", digest)


def check_kani(use_cache: bool = True) -> int:
    env = kani_env()
    kani_ver = tool_fingerprint(["cargo", "kani", "--version"], env=env)
    digest = hash_paths([
        "crates/blubber-core/src/**/*.rs", "crates/blubber-derive/src/**/*.rs",
        "crates/blubber/src/**/*.rs", "verification/kani/**/*.rs",
        "verification/kani/Cargo.toml", "verification/kani/Cargo.lock", "Cargo.lock", "scripts/verify.py",
    ], f"kani-v3|{kani_ver}")
    if cache_hit("kani", digest, use_cache):
        meta = json.loads((CACHE_DIR / "kani.json").read_text())
        harnesses = int(meta.get("harnesses", 0))
        if harnesses > 0:
            log(f"Pruned Kani: CACHE HIT ({harnesses} harnesses)")
            return harnesses
    log("Running pruned high-ROI Kani harnesses...")
    res = run_cmd(
        ["cargo", "kani", "--manifest-path", "verification/kani/Cargo.toml",
         "--jobs", str(min(os.cpu_count() or 4, 8)), "-Z", "unstable-options",
         "--harness-timeout", "600s", "--output-format", "terse"],
        env=env,
        capture=True,
    )
    out = res.stdout or ""
    m = re.search(r"Complete\s*-\s*(\d+)\s+successfully verified harnesses,\s+0\s+failures", out)
    if not m or int(m.group(1)) < 36:
        print(out[-4000:], file=sys.stderr, flush=True)
        raise SystemExit("Kani output missing 'Complete - N (>= 36) successfully verified harnesses, 0 failures'")
    harnesses = int(m.group(1))
    log(f"  Kani verified {harnesses} harnesses, 0 failures.")
    cache_store("kani", digest, {"harnesses": harnesses})
    return harnesses


def check_miri(full: bool = False, use_cache: bool = True) -> None:
    digest = hash_paths([
        "crates/blubber-core/src/**/*.rs", "crates/blubber-core/tests/**/*.rs",
        "crates/blubber-derive/src/**/*.rs", "crates/blubber/src/**/*.rs",
        "crates/blubber/tests/*.rs", "Cargo.lock", "scripts/verify.py",
    ], f"miri-v7-full={full}")
    name = "miri-full" if full else "miri-focused"
    if cache_hit(name, digest, use_cache):
        log(f"Miri ({'full' if full else 'focused'}): CACHE HIT")
        return
    if not full:
        log("Running focused Miri (blubber lib + traits_identity + handles_collections + pinocchio + guard + derive_e2e + regressions)...")
        env = miri_env(tree_borrows=False)
        run_cmd(["cargo", "miri", "test", "-p", "blubber", "--features", "alloc,derive,pinocchio", "--locked",
                 "--lib", "--", "--test-threads=4"], env=env)
        run_cmd([
            "cargo", "miri", "test", "-p", "blubber", "--features", "alloc,derive,pinocchio", "--locked",
            "--test", "traits_identity",
            "--test", "handles_collections",
            "--test", "pinocchio",
            "--test", "guard",
            "--test", "derive_e2e",
            "--test", "regressions",
        ], env=env)
        cache_store(name, digest)
        return

    log("Running 6-shard full Miri (stacked + tree borrows across blubber suites and blubber-core)...")
    # `moves`, `search`, and `utf8` are intentionally excluded from Miri Tree Borrows
    # because they run exhaustive host brute-force sweeps (>17m under Miri).
    shards = [
        ("lib-pinocchio-stacked", False, ["-p", "blubber", "--features", "alloc,derive,pinocchio", "--locked",
                                          "--lib", "--test", "pinocchio", "--test", "guard", "--test", "regressions"]),
        ("traits-identity-tree", True, ["-p", "blubber", "--features", "alloc,derive", "--locked",
                                        "--test", "traits_identity"]),
        ("handles-collections-stacked", False, ["-p", "blubber", "--features", "alloc,derive", "--locked",
                                                "--test", "handles_collections"]),
        ("derive-e2e-tree", True, ["-p", "blubber", "--features", "alloc,derive", "--locked",
                                   "--test", "derive_e2e"]),
        ("core-v2-stacked", False, ["-p", "blubber-core", "--locked", "--lib",
                                    "--test", "foundations", "--test", "codecs_and_transforms", "--test", "chunked_list",
                                    "--test", "search_map_ops", "--test", "splice_preservation"]),
        ("core-splice-words-tree", True, ["-p", "blubber-core", "--locked",
                                          "--test", "splice", "--test", "words",
                                          "--test", "program_error"]),
    ]
    # Pre-build once before parallel execution so cargo locks don't serialize compile.
    run_cmd([
        "cargo", "miri", "test", "-p", "blubber", "--features", "alloc,derive,pinocchio", "--locked", "--no-run",
        "--lib", "--test", "pinocchio", "--test", "guard", "--test", "regressions",
    ], env=miri_env(False))
    run_cmd([
        "cargo", "miri", "test", "-p", "blubber", "--features", "alloc,derive", "--locked", "--no-run",
        "--test", "traits_identity", "--test", "handles_collections", "--test", "derive_e2e",
    ], env=miri_env(False))
    run_cmd([
        "cargo", "miri", "test", "-p", "blubber-core", "--locked", "--no-run",
        "--lib", "--test", "foundations", "--test", "codecs_and_transforms", "--test", "chunked_list",
        "--test", "search_map_ops", "--test", "splice_preservation", "--test", "splice", "--test", "words",
        "--test", "program_error",
    ], env=miri_env(True))
    with ThreadPoolExecutor(max_workers=4) as pool:
        futs = {
            pool.submit(run_cmd, ["cargo", "miri", "test", *args], env=miri_env(tb), capture=True): label
            for label, tb, args in shards
        }
        for fut in as_completed(futs):
            label = futs[fut]
            fut.result()
            log(f"  Miri shard {label}: PASS")
    cache_store(name, digest)


def export_public(dest: Path, verify_build: bool = True) -> None:
    dest = dest.resolve()
    cfg = tomllib.loads((ROOT / "export.toml").read_text())
    allow = cfg["allow"]
    exclude = cfg.get("exclude", [])
    overlay_dir = ROOT / cfg["overlay_dir"]
    forbidden = cfg.get("forbidden_substrings", [])

    def matches_any(rel: str, pats: list[str]) -> bool:
        for pat in pats:
            if pat.endswith("/**"):
                prefix = pat[:-3]
                if rel == prefix or rel.startswith(prefix + "/"):
                    return True
            elif fnmatchcase(rel, pat):
                return True
        return False

    tracked = subprocess.check_output(
        ["git", "-C", str(ROOT), "ls-files", "--cached"], text=True
    ).splitlines()
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True, exist_ok=True)
    exported = 0
    for rel in tracked:
        if matches_any(rel, exclude) or not matches_any(rel, allow):
            continue
        src = ROOT / rel
        if not src.is_file():
            continue
        dst = dest / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
        exported += 1
    for src in sorted(overlay_dir.rglob("*")):
        if not src.is_file() or "__pycache__" in src.parts or src.suffix == ".pyc":
            continue
        dst = dest / src.relative_to(overlay_dir)
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
        exported += 1

    # Leak scanner on exported text files
    for p in dest.rglob("*"):
        if not p.is_file() or p.suffix in {".so", ".png", ".wasm", ".bin"}:
            continue
        if p.name == "export.toml":
            continue
        try:
            text = p.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        for bad in forbidden:
            if bad in text:
                raise SystemExit(f"EXPORT LEAK DETECTED: {bad!r} found in {p.relative_to(dest)}")

    # Link check on exported tree
    link_checker = dest / ".github/check-links.py"
    if link_checker.is_file():
        run_cmd(["python3", str(link_checker)], cwd=dest)
    if verify_build:
        log("Verifying exported tree builds and passes blubber-fuzz-replay...")
        env = base_env()
        env["CARGO_TARGET_DIR"] = str(ROOT / "target/export-check")
        run_cmd(
            ["cargo", f"+{HOST_RUST}", "test", "--locked", "-p", "blubber-fuzz-replay", "-p", "blubber-verus-consumer"],
            cwd=dest,
            env=env,
        )
    log(f"Exported {exported} clean public files to {dest} (0 leaks, links OK{', build OK' if verify_build else ''}).")


def write_crates_receipt(lanes: list[str], *, verus_verified: int, kani_harnesses: int) -> None:
    checker = runpy.run_path(str(Path(__file__).with_name("check-crates-receipt.py")))
    versions, digests = checker["package_state"](ROOT)
    unique = set(versions.values())
    if len(unique) != 1:
        raise SystemExit(f"Mismatched crate versions: {versions}")
    version = next(iter(unique))
    ts = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    short = hashlib.sha256(json.dumps(digests, sort_keys=True).encode()).hexdigest()[:12]
    git_commit = subprocess.check_output(["git", "-C", str(ROOT), "rev-parse", "HEAD"], text=True).strip()
    lock_sha = hashlib.sha256((ROOT / "Cargo.lock").read_bytes()).hexdigest()
    receipt_path = ROOT / "verification/results/release/crates.json"
    receipt_path.parent.mkdir(parents=True, exist_ok=True)
    receipt = {
        "cargo_lock_sha256": lock_sha,
        "cold": True,
        "git_commit": git_commit,
        "kani_harnesses": kani_harnesses,
        "lanes": lanes,
        "lanes_passed": len(lanes),
        "run_id": f"{ts}-{short}",
        "sha256": digests,
        "version": version,
        "verus_verified": verus_verified,
    }
    receipt_path.write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
    run_cmd(["python3", "scripts/check-crates-receipt.py", "verify", f"v{version}"])
    log(f"Wrote verified {receipt_path.relative_to(ROOT)} for v{version} ({receipt['run_id']}, {len(lanes)} cold lanes).")


# ---------------------------------------------------------------------------
# Subcommand orchestration
# ---------------------------------------------------------------------------


def main() -> None:
    parser = argparse.ArgumentParser(description="Blubber lean verification runner")
    sub = parser.add_subparsers(dest="cmd", required=True)
    p_dev = sub.add_parser("dev", help="Tier 0 inner loop (~30-45s)")
    p_dev.add_argument("--verus", action="store_true", help="Force Verus even if blubber-core untouched")
    p_ci = sub.add_parser("ci", help="Tier 1 PR/push CI (~6-8m)")
    p_ci.add_argument("--base", default="HEAD~1")
    p_ci.add_argument("--no-cache", action="store_true")
    p_ci.add_argument("--skip-sbf", action="store_true")
    p_sbf = sub.add_parser("sbf", help="SBF stack + Mollusk + CU checks")
    p_sbf.add_argument("scope", nargs="?", default="full", choices=["smoke", "full"])
    p_sbf.add_argument("--no-cache", action="store_true")
    p_sbf.add_argument("--report-only-budgets", action="store_true")
    sub.add_parser("verus", help="Verus blubber-core proof + toolchain canary")
    p_kani = sub.add_parser("kani", help="Pruned high-ROI Kani harnesses")
    p_kani.add_argument("--no-cache", action="store_true")
    p_miri = sub.add_parser("miri", help="Focused or 6-shard full Miri")
    p_miri.add_argument("--full", action="store_true")
    p_miri.add_argument("--no-cache", action="store_true")
    p_mut = sub.add_parser("mutants", help="2-stage cargo-mutants with exemptions enforcement")
    p_mut.add_argument("--boundary", action="store_true")
    p_mut.add_argument("--file", action="append", default=[])
    p_mut.add_argument("--base", default="HEAD~1")
    p_mut.add_argument("--no-cache", action="store_true")
    p_fuzz = sub.add_parser("fuzz", help="Run timed libFuzzer smoke/soak campaign")
    p_fuzz.add_argument("--target", action="append", choices=["validate", "edit"], default=[])
    p_fuzz.add_argument("--seconds", type=int, default=30)
    p_rel = sub.add_parser("release-check", help="Tier 3 release gate (cold by default)")
    p_rel.add_argument("--no-cache", action="store_true", help="Cold run (default)")
    p_rel.add_argument("--allow-cache", action="store_true", help="Developer retry with cache (skips receipt write)")
    p_exp = sub.add_parser("export", help="Export clean public tree via export.toml")
    p_exp.add_argument("dest", type=Path)
    p_exp.add_argument("--no-verify-build", action="store_true", help="Skip cargo test build verification on exported tree")

    args = parser.parse_args()
    t0 = time.monotonic()

    if args.cmd == "dev":
        check_forbid_unsafe()
        check_zero_cruft()
        check_doc_hygiene()
        check_fmt_clippy_doc(run_doc=False)
        check_host_tests(matrix=False)
        check_typescript()
        diff = subprocess.check_output(["git", "-C", str(ROOT), "status", "--porcelain"], text=True)
        if (
            args.verus
            or "crates/blubber-core/" in diff
            or "crates/blubber-derive/" in diff
            or "tests/verus-consumer/" in diff
        ):
            check_verus(use_cache=True)
    elif args.cmd == "verus":
        check_zero_cruft()
        check_verus(use_cache=False)
    elif args.cmd == "kani":
        check_kani(use_cache=not args.no_cache)
    elif args.cmd == "miri":
        check_miri(full=args.full, use_cache=not args.no_cache)
    elif args.cmd == "sbf":
        check_sbf(smoke=(args.scope == "smoke"), use_cache=not args.no_cache, report_only_budgets=args.report_only_budgets)
    elif args.cmd == "mutants":
        mode = "boundary" if args.boundary else ("files" if args.file else "diff")
        check_mutants(mode, args.file or None, args.base, use_cache=not args.no_cache)
    elif args.cmd == "fuzz":
        check_fuzz(args.target or None, seconds=args.seconds)
    elif args.cmd == "export":
        export_public(args.dest, verify_build=not args.no_verify_build)
    elif args.cmd == "ci":
        use_cache = not args.no_cache
        check_forbid_unsafe()
        check_zero_cruft()
        check_doc_hygiene()
        check_fmt_clippy_doc(run_doc=True)
        check_host_tests(matrix=True)
        check_msrv()
        check_codegen()
        check_verus(use_cache=use_cache)
        if not args.skip_sbf:
            check_sbf(smoke=False, use_cache=use_cache)
        check_typescript(require_litesvm=not args.skip_sbf)
        check_mutants("diff", None, args.base, use_cache=use_cache)
        check_miri(full=False, use_cache=use_cache)
    elif args.cmd == "release-check":
        budgets = tomllib.loads((ROOT / "benchmarks/budgets.toml").read_text())
        if os.environ.get("BLUBBER_BUDGETS_REPORT_ONLY", "").lower() in ("1", "true", "yes") or bool(
            budgets.get("enforcement", {}).get("report_only_text_and_cu", False)
        ):
            raise SystemExit("release-check forbids report-only .text/CU budgets (lock budgets.toml first)")
        use_cache = bool(args.allow_cache and not args.no_cache)
        lanes: list[str] = []
        check_forbid_unsafe(); lanes.append("forbid-unsafe")
        check_zero_cruft(); lanes.append("zero-cruft")
        check_doc_hygiene(); lanes.append("doc-hygiene")
        check_fmt_clippy_doc(run_doc=True); lanes.append("fmt-clippy-doc")
        check_host_tests(matrix=True); lanes.append("host-matrix")
        check_msrv(); lanes.append("msrv-1.89.0")
        check_codegen(); lanes.append("codegen")
        verus_verified = check_verus(use_cache=use_cache); lanes.append("verus")
        check_sbf(smoke=False, use_cache=use_cache); lanes.append("sbf-full")
        check_typescript(require_litesvm=True); lanes.append("typescript")
        kani_harnesses = check_kani(use_cache=use_cache); lanes.append("kani")
        check_miri(full=True, use_cache=use_cache); lanes.append("miri-full")
        check_mutants("boundary", None, "HEAD~1", use_cache=use_cache); lanes.append("mutants-boundary")
        if shutil.which("cargo-semver-checks"):
            offline = os.environ.get("CARGO_NET_OFFLINE", "").lower() in ("1", "true", "yes")
            semver_cmd = [
                "cargo", f"+{HOST_RUST}", "semver-checks", "--workspace",
                "--exclude", "blubber-model", "--exclude", "blubber-mollusk", "--exclude", "blubber-fuzz-replay",
            ]
            baseline_tag = latest_semver_baseline_tag(ROOT) if offline else None
            if baseline_tag:
                semver_cmd += ["--baseline-rev", baseline_tag]
                log(f"Running cargo-semver-checks (offline baseline {baseline_tag})...")
            else:
                log("Running cargo-semver-checks...")
            with tempfile.TemporaryDirectory(prefix="blubber-semver-") as semver_td:
                semver_res = run_cmd(
                    semver_cmd,
                    env={**base_env(), "CARGO_TARGET_DIR": semver_td},
                    capture=True,
                    check=False,
                )
            if semver_res.returncode == 0:
                lanes.append("semver-checks")
            elif offline and is_semver_offline_network_error(semver_res.stdout or ""):
                log("  cargo-semver-checks skipped (offline mode; crates.io index/network unreachable).")
            else:
                if semver_res.stdout:
                    print(semver_res.stdout[-4000:], file=sys.stderr, flush=True)
                raise SystemExit(f"cargo-semver-checks FAILED (exit {semver_res.returncode})")
        if (ROOT / "export.toml").is_file():
            with tempfile.TemporaryDirectory(prefix="blubber-export-dryrun-") as td:
                export_public(Path(td) / "public")
            lanes.append("export-dryrun")
        if use_cache:
            log("Skipping crates.json receipt write because --allow-cache was set.")
        else:
            write_crates_receipt(lanes, verus_verified=verus_verified, kani_harnesses=kani_harnesses)
        log(f"RELEASE-CHECK 100% GREEN ({len(lanes)} lanes, {time.monotonic() - t0:.1f}s)!")
        return

    log(f"{args.cmd}: PASS ({time.monotonic() - t0:.1f}s)")


if __name__ == "__main__":
    main()
