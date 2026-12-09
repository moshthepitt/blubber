#!/usr/bin/env python3
"""Require verified executable-body SMT queries and source contracts."""

import argparse
import importlib.util
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
VERUS_COMMIT = "7d829946231d6413a398f6e4160cdfe951261dad"
GROUPS = (
    "words", "moves", "struct_layout", "list_layout", "map_layout",
    "leaves", "utf8", "search", "validation", "replace_plan",
    "replace_apply", "fixed_list", "indexed_insert", "indexed_remove",
    "fixed_map", "indexed_map", "all",
)
INTERFACES = {
    "fill.rs": [("ValueEncoder", {"geometry", "encode"})],
    "encoding.rs": [("Encoder", {"measure", "encode"})],
    "encoding_replay.rs": [("Input", {"measure", "encode"})],
    "encoding_list.rs": [("Elements", {"count", "at"})],
    "encoding_map.rs": [("Entries", {"count", "value", "compare", "write_key"})],
    "encoding_product.rs": [
        ("Source", {"is_fixed", "measure", "encode"}),
        ("Fields", {"measure_from", "write"}),
    ],
}
UNBOUNDED_TRAITS = {"Source", "Elements", "Entries", "Input", "ValueEncoder"}


def _load_sibling(name):
    path = Path(__file__).resolve().with_name(name)
    spec = importlib.util.spec_from_file_location(path.stem.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def load_verus_report(path):
    """Parse the single root-crate Verus JSON report from a retained log."""
    text = Path(path).read_text()
    decoder = json.JSONDecoder()
    reports = []
    for start, char in enumerate(text):
        if char != "{":
            continue
        try:
            value, _ = decoder.raw_decode(text[start:])
        except json.JSONDecodeError:
            continue
        if isinstance(value, dict) and "verification-results" in value:
            reports.append(value)
    if len(reports) != 1:
        raise ValueError("Expected one fresh root-crate Verus report")
    return reports[0]


def executable_source(path):
    """Strip abstract encoder trait signatures after checking their contracts."""
    path = Path(path)
    source = path.read_text()
    for name, methods in INTERFACES.get(path.name, []):
        marker = f"pub trait {name} {{" if name in UNBOUNDED_TRAITS else f"pub trait {name}:"
        start = source.index(marker)
        end = source.index("\n}", start) + 2
        interface = source[source.index("{", start) + 1:end - 1]
        # Only abstract operations are excluded. Implementations and defaults
        # must retain executable query coverage and their complete contracts.
        # ValueEncoder permits a fallible slot callback to unwind under poison;
        # its stable geometry operation and all earlier interfaces stay panic-free.
        if (set(re.findall(r"(?m)^\s*fn (\w+)", interface)) != methods
                or "{" in interface or "}" in interface
                or len(re.findall(r"(?m)^\s*no_unwind;", interface)) != len(methods) - (name == "ValueEncoder")):
            raise ValueError("Encoder interfaces must retain their abstract operation contracts")
        source = source[:start] + source[end:]
    return source


def check_coverage(group="all", root=ROOT, check_public_digest=True):
    """Validate the Verus report, executable inventory, and kernel contracts."""
    if group not in GROUPS:
        raise ValueError(f"Unsupported core proof group: {group}")
    root = Path(root)
    report = load_verus_report(root / "verification/results/core" / f"{group}.log")
    result = report["verification-results"]
    if (result.get("success") is not True or result.get("verified", 0) <= 0
            or result.get("errors") != 0 or result.get("encountered-error") is not False
            or result.get("encountered-vir-error") is not False
            or result.get("is-verifying-entire-crate") is not True):
        raise ValueError(f"Incomplete root verification: {result}")
    if report["verus"]["commit"] != VERUS_COMMIT:
        raise ValueError("Unexpected Verus cohort")

    if check_public_digest and (group == "all" or "public-source-sha256" in report):
        recorded = report.get("public-source-sha256")
        if not isinstance(recorded, str) or not re.fullmatch(r"[0-9a-f]{64}", recorded):
            raise ValueError(f"Missing or malformed public-source-sha256 in verification/results/core/{group}.log")
        inventories = _load_sibling("check-inventories.py")
        expected = inventories.digest_cohort("verus-core", root)
        if recorded != expected:
            raise ValueError(
                f"verification/results/core/{group}.log public-source-sha256 mismatch: "
                f"recorded={recorded} expected={expected}"
            )

    required = set()
    body_rows = []
    inventoried = set()
    source_cache = {}
    for row in (root / "verification/core-proofs.tsv").read_text().splitlines():
        if not row or row.startswith("#"):
            continue
        function, filename, contracts = row.split("\t")
        if (function, filename) in body_rows:
            raise ValueError(f"Duplicate inventory entry: {function}: {filename}")
        body_rows.append((function, filename))
        required.add(function)
        name = function.rsplit("::", 1)[1]
        inventoried.add((filename, name))
        if filename not in source_cache:
            source_cache[filename] = executable_source(root / filename)
        source = source_cache[filename]
        definitions = list(re.finditer(
            rf"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?fn\s+{re.escape(name)}\s*(?:<[^>]*>)?\s*\(",
            source,
        ))
        if len(definitions) != 1:
            raise ValueError(f"Expected one executable definition of {function}")
        header = re.split(r"(?m)^\s*\{", source[definitions[0].end():], maxsplit=1)[0]
        if "ensures" not in header:
            raise ValueError(f"Missing postconditions: {function}")
        for contract in [] if contracts == "-" else contracts.split(","):
            pattern = r"(?m)^\s*no_unwind\s*$" if contract == "no_unwind" else rf"\b{re.escape(contract)}\s*\("
            if not re.search(pattern, header):
                raise ValueError(f"Missing {contract} postcondition: {function}")

    # Panic permission must not make post-write success contracts vacuous.
    for rel in ("Cargo.toml", "crates/blubber-core/Cargo.toml"):
        if "allow_panic" in (root / rel).read_text():
            raise ValueError(f"Global panic permission in {rel}")

    replace_source = (root / "crates/blubber-core/src/replace_plan.rs").read_text()
    for name, phase in (("move_regions", 0), ("destination", 1), ("finish", 2)):
        header = replace_source.split(f"pub fn {name}(", 1)[1].split("\n    {", 1)[0]
        receiver = "self" if name == "finish" else "*old(self)"
        if f"requires apply_phase({receiver}, {phase})," not in header:
            raise ValueError(f"Missing legal phase precondition: {name}")
        if phase < 2 and f"apply_phase(*final(self), {phase + 1})" not in header:
            raise ValueError(f"Missing next phase postcondition: {name}")

    # Every bulk transition must retain its legal lending state, including after
    # arbitrary bytes are written through an element's exact mutable loan.
    bulk_source = (root / "crates/blubber-core/src/bulk_list.rs").read_text()
    for name, precondition in (
        ("begin", "geometry(old(bytes)@, self)"),
        ("fixed_layout", "geometry(old(bytes)@, self)"),
        ("reserve", "layout_checked(*old(self))"),
        ("finish", "layout_checked(self)"),
        ("slot", "slot_available(*old(self), index)"),
    ):
        header = bulk_source.split(f"pub fn {name}", 1)[1].split("\n    {", 1)[0]
        if f"requires {precondition}," not in header:
            raise ValueError(f"Missing legal bulk lending state: {name}")

    for filename, name in (
        ("replace_plan", "replacement_result"),
        ("indexed_insert", "insert_result"),
        ("indexed_remove", "splice_result"),
        ("indexed_map", "edit_result"),
    ):
        source = (root / f"crates/blubber-core/src/{filename}.rs").read_text()
        body = source.split(f"spec fn {name}(", 1)[1].split("\n}", 1)[0]
        if "&&& ancestors_delta(original, after, plan, plan.trail.depth as int)" not in body:
            raise ValueError(f"Missing unconditional ancestor boundary contract: {name}")

    # Display and the optional SDK From implementations sit outside the verified
    # kernel (see ASSURANCE.md); the latter have full-domain Kani conversion checks.
    unverified = {
        ("crates/blubber-core/src/error.rs", "fmt"),
        ("crates/blubber-core/src/program_error.rs", "from"),
    }
    sdk_source = (root / "crates/blubber-core/src/program_error.rs").read_text()
    if (re.findall(r"impl From<(\w+)> for (\w+)", sdk_source)
            != [("ProgramError", "Error"), ("Error", "ProgramError")]
            or len(re.findall(r"(?m)^\s*fn from\(", sdk_source)) != 2):
        raise ValueError("Optional SDK exception must contain exactly the two inventoried From bodies")

    definitions = set()
    for path in sorted((root / "crates/blubber-core/src").glob("*.rs")):
        source = executable_source(path)
        rel = path.relative_to(root).as_posix()
        definitions.update((rel, name) for name in re.findall(
            r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?fn\s+(\w+)\s*(?:<[^>]*>)?\s*\(",
            source,
        ))
        if re.search(
            r"\b(?:assume|admit|assume_specification)\s*[!(]"
            r"|verifier\s*::\s*(?:external|external_body|assume_termination)"
            r"|verifier\s*::\s*verify\s*\(\s*false",
            source,
        ):
            raise ValueError(f"Unapproved verification escape in {rel}")
    if definitions - unverified != inventoried:
        raise ValueError(f"Executable inventory mismatch: {definitions ^ (inventoried | unverified)}")
    if not required:
        raise ValueError("Empty executable proof inventory")

    proof_queries = _load_sibling("proof_queries.py")
    count = proof_queries.check_queries(body_rows, report["times-ms"]["smt"]["smt-run-module-times"])
    return count, result["verified"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("group", nargs="?", default="all", choices=GROUPS)
    args = parser.parse_args()
    count, verified = check_coverage(args.group)
    print(f"{args.group}: {count} required executable bodies verified; {verified} total, 0 errors")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, TypeError, ValueError, OSError) as error:
        sys.exit(str(error))
