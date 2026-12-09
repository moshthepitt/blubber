#!/usr/bin/env python3
"""Require every current root theorem and concrete premise witness to verify."""

import hashlib
import json
from pathlib import Path
import re
import sys


ROOT = Path(__file__).resolve().parent.parent
INVENTORY = ROOT / "verification/root-theorems.tsv"


def expected_families():
    """Enumerate the P10..P14 and Q3 claims independently of the theorem-name inventory."""
    families = {
        "fixed-write", "string-set", "subtree-replace", "bulk-list-insert", "bulk-list-extend",
        "specialized-fixed-insert", "specialized-subtree-write", "ancestor-refinement", "ancestor-frame",
        "fixed-insert-admission", "fixed-insert-admission-preservation",
        "fixed-offset-admission", "string-admission", "tail-list-admission", "tail-map-admission",
        "missing-key-remove-admission", "missing-key-remove-preservation",
        "root-only-subtree-replace", "root-only-fixed-list", "fixed-list-element-validity",
    }
    families.update(f"{kind}-list-{operation}" for kind in ("fixed", "indexed")
                    for operation in ("insert", "remove", "push", "replace", "truncate", "clear", "remove-range"))
    families.update(f"{kind}-map-{operation}" for kind in ("fixed", "indexed")
                    for operation in ("insert", "replace", "remove", "clear", "remove-range"))
    families.update("foundation-" + name for name in (
        "subtree-frame", "child-extraction", "child-construction", "children-quantification",
        "parent-join", "nested-schema-join", "option", "struct-directory", "directory-order", "fixed-list"))
    families.update("walk-" + name for name in (
        "tail-selector", "tail-path", "fixed-projection", "stride-selection",
        "loan-frame", "relocation-transport", "overwrite-preservation", "chunk-selection", "slot-selection", "slot-root-preservation", "region-width", "map-selection", "map-value-frame", "map-order-transport", "map-parent-preservation", "map-ingress-keys", "indexed-adjacent", "indexed-frame", "indexed-relocation", "indexed-admission", "indexed-root", "indexed-partition"))
    families.update("rewrite-"+name for name in ("prefix","slots","frame","local","selected","publication","admission","transport","tail-admission","tail-publication","typed-encode","typed-advance","typed-publication","keyless-preflight","fixed-admission"))
    families.update(("encoder-trait-composition", "encoder-source-frame", "encoder-leaf-valid", "encoder-string-valid", "encoder-key-canonical", "encoder-key-order", "encoder-primitive-measure-pure"))
    families.update(("encoder-product-valid", "encoder-option-valid", "encoder-struct-valid", "encoder-descriptor-coherent", "encoder-opacity-preserved"))
    families.update(("encoder-fixed-list-valid", "encoder-indexed-list-valid", "encoder-list-measure-pure"))
    families.update(("encoder-fixed-map-valid", "encoder-indexed-map-valid", "encoder-map-first-fault", "encoder-graph-valid", "encoder-graph-frame"))
    families.update(("encoder-graph-measure-pure", "encoder-graph-replay-equivalent", "encoder-prepared-input-stable"))
    families.update(("encoder-lazy-init-policy-equivalent", "encoder-checked-fallback-preserved"))
    families.update(("fill-stride-containment", "fill-account-frame", "rewrite-fixed-fill-preservation"))
    families.update(("list-selected-error-equivalent", "list-end-induction", "list-clone-fusion", "list-immutable-identity"))
    families.update(("map-directory-payload-correspondence", "map-bounded-progress", "map-error-offsets", "map-immutable-identity"))
    families.update(("batch-slice-valid", "batch-ordinary-equivalent", "batch-prefix-equivalent", "batch-bounded-progress", "batch-immutable-identity"))
    families.update(("concat-valid-root", "concat-bounded-admission"))
    families.update(("directory-suffix-initialization", "directory-suffix-induction", "directory-suffix-terminal"))
    families.update(("fixed-fold-equivalent", "fixed-fold-stride", "fixed-fold-error-rebase"))
    families.update(("values-offsets", "values-admission-frame", "values-progress"))
    families.update(("strict32-prefix-order", "strict32-first-fault", "strict32-bounds"))
    families.update(("point-header-identity", "point-scalar-containment", "point-equality-order", "point-search-progress"))
    families.update(("tail-removal-sequence", "tail-removal-root", "tail-removal-spare"))
    families.update(("local-word-totality", "local-word-exact-errors", "local-word-neighbors", "local-word-progress", "local-word-bounds", "local-word-header-reuse"))
    families.update(("uniform-slot-partition", "uniform-complete-frame", "uniform-ancestor-publication", "uniform-final-total"))
    families.update(("contiguous-slot-partition", "contiguous-ancestor-publication"))
    families.update(("lease-exact-aggregate", "lease-under-budget"))
    families.update(("scoped-loan-identity", "scoped-span-stability", "scoped-no-escape", "scoped-poison-order", "scoped-relocation", "scoped-partial-progress"))
    families.update(("list-patch-totality", "list-patch-late-frame", "list-patch-sticky-poison", "list-patch-empty-validity", "lazy-list-clear-refinement"))
    families.update(("checked-list-insert-containment", "checked-list-insert-refinement",
                     "checked-list-splice-containment", "checked-list-splice-refinement",
                     "checked-list-bulk-containment", "checked-list-bulk-refinement"))
    families.update(f"checked-map-{route}-{claim}" for route in ("insert", "replace", "remove", "clear", "remove-range")
                    for claim in ("containment", "refinement"))
    families.update(("lazy-map-walk-containment", "lazy-map-walk-refinement"))
    families.update(("chunk-mover-capture", "chunk-mover-gateway"))
    families.update(("fixed-removal-refinement",))
    families.update(f"ancestor-{route}-{claim}" for route in ("grow","shrink","fixed-list","fixed-map")
                    for claim in ("containment","refinement"))
    families.update(("float-domain", "float-validation", "float-descriptor-certification"))
    families.update(("enum-descriptor-certification", "enum-partition", "enum-validation",
                     "enum-projection", "enum-payload-replacement", "variant-fault-order"))
    families.update(("fixed-option-descriptor-certification", "fixed-option-validation"))
    families.update(("retain-fixed-list", "retain-indexed-list", "retain-fixed-map",
                     "retain-indexed-map", "retain-noop-frame", "retain-non-overlap"))
    return families


def read_bindings(text):
    """Bind each family to one statement and a checked concrete witness body."""
    bindings = {}
    families = set()
    for line in text.splitlines():
        if not line or line.startswith("#"):
            continue
        cells = line.split("\t")
        if len(cells) != 5:
            raise ValueError(f"Invalid theorem inventory row: {line}")
        family, function, contract, witness, witness_hash = cells
        if (not family or not function.startswith("blubber_core::") or function in bindings
                or not witness.startswith("blubber_core::")
                or not re.fullmatch(r"[0-9a-f]{64}", contract)
                or not re.fullmatch(r"[0-9a-f]{64}", witness_hash)):
            raise ValueError(f"Invalid theorem inventory row: {line}")
        if family in families:
            raise ValueError(f"Duplicate theorem family: {family}")
        families.add(family)
        bindings[function] = (family, contract, witness, witness_hash)
    if not bindings:
        raise ValueError("Empty root theorem inventory")
    if families != expected_families():
        raise ValueError("Theorem family inventory mismatch: "
                         f"missing={sorted(expected_families() - families)}; "
                         f"extra={sorted(families - expected_families())}")
    return bindings


def read_inventory(text):
    """Keep the query accounting independent of contract and witness checking."""
    return set(read_bindings(text))


def rust_tokens(source):
    """Normalize whitespace/comments while preserving literal and token contents.

    Reject unclosed comments or literals. Punctuation is split consistently, so
    spacing changes cannot alter a fingerprint but every identifier/literal can.
    """
    tokens = []
    i = 0
    while i < len(source):
        if source[i].isspace():
            i += 1
        elif source.startswith("//", i):
            end = source.find("\n", i)
            i = len(source) if end < 0 else end + 1
        elif source.startswith("/*", i):
            depth = 1
            i += 2
            while depth and i < len(source):
                if source.startswith("/*", i):
                    depth += 1
                    i += 2
                elif source.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
            if depth:
                raise ValueError("Unclosed Rust comment")
        else:
            # Preserve characters (including whitespace/escapes) before falling
            # back to apostrophes in lifetime identifiers and loop labels.
            # Verus contracts contain ordinary strings and lifetime identifiers;
            # raw strings are rejected rather than normalized incorrectly.
            if re.match(r'(?:b?r|cr)\#*"', source[i:]):
                raise ValueError("Raw strings are unsupported in theorem contracts")
            match = re.match(r"'(?:\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|[^\r\n])|[^'\\\r\n])'"
                             r'|"(?:\\.|[^"\\])*"|[A-Za-z_][A-Za-z_0-9]*|[0-9][A-Za-z_0-9]*|[^\s]', source[i:])
            if not match or (source[i] == '"' and (len(match[0]) < 2 or not match[0].endswith('"'))):
                raise ValueError("Unclosed Rust string")
            if (match[0] == "'"
                    and not re.match(r"'[A-Za-z_][A-Za-z_0-9]*(?![A-Za-z_0-9'])", source[i:])):
                raise ValueError("Invalid or unclosed Rust character literal")
            tokens.append(match[0])
            i += len(match[0])
    return tokens


def definition(source, function):
    """Extract a formatted top-level Verus function, rejecting ambiguous matches.

    Core sources keep the function body brace at column zero (including `{ }`).
    Nested expression braces stay indented. Require a balanced body and reject
    source that does not follow this checked convention.
    """
    name = function.rsplit("::", 1)[-1]
    matches = list(re.finditer(r"(?m)^(?:pub(?:\([^)]*\))?\s+)?(?:proof\s+)?fn\s+"
                               + re.escape(name) + r"(?=[<(])", source))
    if len(matches) != 1:
        raise ValueError(f"Expected one theorem/witness definition: {function}")
    begin = matches[0].start()
    body = re.search(r"(?m)^\{", source[begin:])
    if body is None:
        raise ValueError(f"Missing formatted function body: {function}")
    body_at = begin + body.start()
    header = rust_tokens(source[begin:body_at])
    # Consume the body using lexical delimiters, ignoring comments and strings.
    tokens = rust_tokens(source[body_at:])
    depth = 0
    for i, token in enumerate(tokens):
        if token == "{":
            depth += 1
        elif token == "}":
            depth -= 1
            if depth == 0:
                return header, tokens[:i + 1]
    raise ValueError(f"Unclosed function body: {function}")


def fingerprint(function, tokens):
    """Include the qualified identity, parameter types and normalized contract."""
    return hashlib.sha256((function + "\n" + " ".join(tokens)).encode()).hexdigest()


def source_filename(function):
    """Resolve nested proof modules to their production source file."""
    module = "::".join(function.split("::")[-3:-1])
    return "indexed_map_pass.rs" if module == "indexed_map::checked" else function.split("::")[-2] + ".rs"


def check_contracts(bindings, sources=None):
    """Pin requires/ensures and witnesses independently of refreshed proof output."""
    def source(function):
        filename = source_filename(function)
        return (ROOT / "crates/blubber-core/src" / filename).read_text() if sources is None else sources[filename]
    witnesses = set()
    for function, (family, expected, witness, witness_hash) in bindings.items():
        header, _ = definition(source(function), function)
        if "requires" not in header or "ensures" not in header or "proof" not in header:
            raise ValueError(f"Missing theorem contract: {family}")
        if fingerprint(function, header) != expected:
            raise ValueError(f"Theorem contract mismatch: {family}: {function}")
        witness_header, body = definition(source(witness), witness)
        name = witness.rsplit("::", 1)[-1]
        at = witness_header.index(name)
        if witness_header[at + 1:] not in (["(", ")"], ["(", ")", "ensures", "true", ","], ["(", ")", "ensures", "true", ",", "no_unwind"]):
            raise ValueError(f"Witness must have no arguments or premises: {witness}")
        if fingerprint(witness, witness_header + body) != witness_hash:
            raise ValueError(f"Witness body mismatch: {family}: {witness}")
        target = function.rsplit("::", 1)[-1]
        if not any(body[i:i + 2] == [target, "("] for i in range(len(body) - 1)):
            raise ValueError(f"Witness does not invoke its theorem: {family}: {witness}")
        witnesses.add(witness)
    return witnesses


def required_theorems():
    """Read the committed family-to-theorem inventory."""
    return read_inventory(INVENTORY.read_text())


def check_report(report, required, modes=("proof",)):
    """Every inventoried query must appear as a successful verified query."""
    result = report["verification-results"]
    if (result.get("success") is not True or result.get("verified", 0) <= 0
            or result.get("errors") != 0 or result.get("encountered-error") is not False
            or result.get("encountered-vir-error") is not False
            or result.get("is-verifying-entire-crate") is not True):
        raise ValueError("Incomplete root verification")
    if report["verus"]["commit"] != "7d829946231d6413a398f6e4160cdfe951261dad":
        raise ValueError("Unexpected Verus cohort")
    queries = [query for module in report["times-ms"]["smt"]["smt-run-module-times"]
               for query in module["function-breakdown"]]
    if not queries or any(query.get("success") is not True for query in queries):
        raise ValueError("Empty or failing root query report")
    if not required:
        raise ValueError("Empty root theorem inventory")
    proved = {query["function"] for query in queries if query.get("mode:") in modes}
    missing = required - proved
    if missing:
        raise ValueError("Missing root theorems:\n" + "\n".join(sorted(missing)))
    return proved & required


def main():
    """Check the current report; the shell wrapper first checks its source hashes."""
    if len(sys.argv) != 1:
        raise ValueError("Usage: python3 scripts/check-theorems.py")
    required = required_theorems()
    report = json.loads((ROOT / "verification/results/core/all.log").read_text())
    proved = check_report(report, required)
    witnesses = check_contracts(read_bindings(INVENTORY.read_text()))
    check_report(report, witnesses, modes=("proof", "exec"))
    print(f"{len(required)} root queries accounted for: {len(proved)} verified; "
          f"{len(witnesses)} concrete premise witnesses; no open obligations")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, TypeError, ValueError, OSError) as error:
        sys.exit(str(error))
