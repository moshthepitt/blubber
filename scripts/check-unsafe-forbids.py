#!/usr/bin/env python3
"""Check local Cargo target roots and source generators for D12 lint guards.

This checks guard placement. Rust compilation enforces the guards, including
proc macro output; this script does not replace compilation or inspect SDKs.
"""

import argparse
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import tomllib


ROOT = Path(__file__).resolve().parent.parent
HOST_RUST = runpy.run_path(str(Path(__file__).with_name("host_toolchain.py")))["host_toolchain"]()
EXCLUDED = Path("benchmarks/compare")
SKIP_DIRS = frozenset({".git", "target", ".tmp", "node_modules", "dist"})


def excluded_path(path):
    """Only the user-authorized competitor workspace escapes D12."""
    return Path(path).is_relative_to(EXCLUDED)


def discover_manifests(root=ROOT):
    """Discover local Cargo.toml manifests without spawning external binaries."""
    root = Path(root)
    manifests = []
    for current, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        if "Cargo.toml" in filenames:
            rel = (Path(current) / "Cargo.toml").relative_to(root).as_posix()
            manifests.append(rel)
    return sorted(manifests)


GUARD = re.compile(r"^\s*#!\[forbid\(unsafe_code\)\]", re.MULTILINE)


def manifest_roots(manifest, config, root=ROOT):
    """Find manifest target roots without resolving dependencies."""
    if "package" not in config:
        return set()
    base = manifest.parent
    paths = set()
    for kind, default in (("lib", "src/lib.rs"), ("bin", "src/main.rs")):
        if kind == "lib" and "lib" in config:
            paths.add(base / config["lib"].get("path", default))
        elif (base / default).is_file():
            paths.add(base / default)
    for kind in ("bin", "test", "example", "bench"):
        directory = {"bin": "src/bin", "test": "tests", "example": "examples", "bench": "benches"}[kind]
        for target in config.get(kind, []):
            name = target["name"]
            choices = [base / target["path"]] if "path" in target else [
                base / directory / (name + ".rs"), base / directory / name / "main.rs"]
            selected = next((p for p in choices if p.is_file()), None)
            if selected is None:
                raise RuntimeError(f"Missing manifest target: {manifest}: {name}")
            paths.add(selected)
        automatic = {"bin": "autobins", "test": "autotests", "example": "autoexamples", "bench": "autobenches"}[kind]
        if config["package"].get(automatic, True):
            paths.update((base / directory).glob("*.rs"))
            paths.update((base / directory).glob("*/main.rs"))
    build = config["package"].get("build", "build.rs")
    if build is not False and (base / build).is_file():
        paths.add(base / build)
    return {p.relative_to(root).as_posix() for p in paths}


def check(root=ROOT, source_only=False):
    """Return the audited root inventory, failing on a missing lint guard."""
    root = Path(root)
    manifests = discover_manifests(root)
    roots = set()
    for manifest in manifests:
        if excluded_path(manifest):
            continue
        config = tomllib.loads((root / manifest).read_text())
        if source_only:
            roots.update(manifest_roots(root / manifest, config, root) if root != ROOT
                         else manifest_roots(root / manifest, config))
            continue
        if "workspace" not in config:
            continue
        metadata = json.loads(subprocess.check_output(
            ["cargo", "+" + HOST_RUST, "metadata", "--manifest-path", manifest,
             "--no-deps", "--format-version", "1", "--offline", "--locked"],
            cwd=root, text=True,
        ))
        for package in metadata["packages"]:
            for target in package["targets"]:
                roots.add(Path(target["src_path"]).relative_to(root).as_posix())
    # This verifier fixture is also compiled directly with rustc.
    roots.add("verification/map-key-array.rs")
    if not roots:
        raise RuntimeError("No local Cargo target roots found")
    for name in sorted(roots):
        if not GUARD.search((root / name).read_text()):
            raise RuntimeError(f"Missing #![forbid(unsafe_code)] in {name}")
    # Actual consumer compilations enforce these source-template guards.
    generators = {
        "crates/blubber-derive/src/fixed.rs": "#[forbid(unsafe_code)]",
        "crates/blubber-derive/src/schema.rs": "#[forbid(unsafe_code)]",
        "crates/blubber-derive/src/generic_schema.rs": "#[forbid(unsafe_code)]",
        "crates/blubber/tests/ui.rs": "#![forbid(unsafe_code)]",
        "crates/blubber/tests/support/differential/generate.rs": "#![forbid(unsafe_code)]\\nuse super::*;",
    }
    for name, guard in generators.items():
        if guard not in (root / name).read_text():
            raise RuntimeError(f"Missing generated-code guard in {name}")
    return {"roots": sorted(roots), "generators": sorted(generators),
            "excluded": [str(EXCLUDED) + "/"]}


def main(source_only=False):
    """Print the audited root inventory, failing on a missing lint guard."""
    print(json.dumps(check(ROOT, source_only=source_only), indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-only", action="store_true", help="inspect manifest target roots without Cargo metadata")
    main(parser.parse_args().source_only)
