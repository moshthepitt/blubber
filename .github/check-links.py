#!/usr/bin/env python3
"""Check local links, published receipts, Rust fences, and doc-drift/version hygiene."""

from collections import Counter
import json
import math
from pathlib import Path
import re
import sys
import tomllib
from urllib.parse import unquote, urlsplit

_HERE = Path(__file__).resolve()
ROOT = _HERE.parents[1]
if not (ROOT / "Cargo.toml").is_file() and (ROOT.parent / "Cargo.toml").is_file():
    ROOT = ROOT.parent

WORKFLOW_RECEIPTS = {Path("verification/results/release/crates.json")}
REPO_URL_RE = re.compile(r"^https://github\.com/moshthepitt/blubber/blob/(?:main|v\d+\.\d+\.\d+)/")
INLINE = re.compile(r'\]\(<?([^\s)<>]+)>?(?:\s+"[^"]*")?\)')
REFERENCE = re.compile(r'^\s*\[[^\]\n]+\]:\s+<?([^\s<>]+)>?', re.M)
CODE = re.compile(r'(?<!`)(`+)(?!`)(.+?)(?<!`)\1(?!`)', re.S)
REPO_PATH = re.compile(
    r'(?<![\w./:@-])(?:/|(?:\.\.?/)*)'
    r'(?:scripts|verification|benchmarks|programs|crates|clients|tools|tests|fuzz|docs|\.github|\.cargo)/'
    r'[\w.%+@~-]+(?:/[\w.%+@~-]+)*/?(?:#[\w.%-]+)?'
)
FENCES = re.compile(
    r'^[ \t]*((`|~)\2{2,})(?!\2)([^\n]*)\n(.*?)^[ \t]*\1\2*[ \t]*$',
    re.M | re.S,
)
COMMENTS = re.compile(r"<!--.*?-->", re.S)
INTERNAL_ID_RE = re.compile(r"\b(?:F-[0-9]{2}|R-[0-9]|CP-[0-9])\b")
CU_ROW_RE = re.compile(r"^\|\s*`([^`]+)`\s*\|\s*([0-9,]+)\s*\|\s*([0-9,]+)\s*\|$", re.M)
BUDGET_MEASURED_RE = re.compile(r"^([a-z0-9_]+)\s*=\s*(\d+)\s*#\s*measured:\s*([0-9,]+)\s*CU\b", re.M)
PRIOR_SUPPORT_RE = re.compile(r"Prior lines\b.*?out of support[^.]*\.", re.I)

RETIRED_APIS = (
    "open_verified",
    "edit_verified",
    "read_verified",
    ".skip_auth(",
    "RefundPolicy",
    "StateAuth",
    "Grow::None",
    "Grow::Spare",
    "pinocchio::account(",
    "pinocchio::account_readonly(",
    "edit_pair",
    "parse_spl_token_account_bytes",
    "check_spl_token_account",
    "transform_in_place",
    "migrate_from_prefix",
    "write_migrated_slice",
    "RawAccountRef",
    "PagedMap",
    "PagedSet",
    "FlatList",
    "FlatMap",
    "FlatSet",
    "ChunkedList",
    "PageCapacity",
    "open_path_checked",
    "read_path_checked",
    "viewAccountUnchecked",
    "viewValueUnchecked",
    "b.flatList",
    "b.chunkedList",
    "b.flatMap",
    "b.pagedMap",
    "b.flatSet",
    "b.pagedSet",
    "#[blubber::schema",
)

SKIP_PARTS = {".git", "target", ".tmp", "node_modules"}


def docs(root):
    llms = root / "llms.txt"
    if llms.is_file():
        yield llms, llms.read_text()
    for path in sorted(root.rglob("*.md")):
        if any(parent in SKIP_PARTS for parent in path.relative_to(root).parts):
            continue
        yield path, path.read_text()
    for base in ("crates", "programs", "tools", "tests", "benchmarks", "verification", "fuzz"):
        base_dir = root / base
        if not base_dir.is_dir():
            continue
        for path in sorted(base_dir.rglob("*.rs")):
            if any(parent in SKIP_PARTS for parent in path.relative_to(root).parts):
                continue
            lines = re.findall(r"^\s*//!(?: |$)([^\n]*)", path.read_text(), re.M)
            if lines:
                yield path, "\n".join(lines)


def anchors(path):
    text = FENCES.sub("", COMMENTS.sub("", path.read_text()))
    counts = Counter()
    result = set(re.findall(r'\bid=["\']([^"\']+)["\']', text))
    for line in re.findall(r"^#{1,6} (.+?)\s*#*\s*$", text, re.M):
        line = re.sub(r"\[([^]]+)\]\([^)]*\)", r"\1", line)
        line = re.sub(r"[^\w\s-]", "", line.lower()).replace(" ", "-")
        result.add(line if not counts[line] else f"{line}-{counts[line]}")
        counts[line] += 1
    return result


def rustdoc_scaffolding(text, path):
    # Remove the Markdown block quote prefix while preserving source line numbers.
    text = re.sub(r"^(?:[ \t]*>[ \t]?)+", "", text, flags=re.M)
    for fence in FENCES.finditer(text):
        tags = re.split(r"[,\s]+", fence[3].strip())
        if tags[0] not in {"rust", "rs"}:
            continue
        first = text.count("\n", 0, fence.start(4)) + 1
        for line_number, line in enumerate(fence[4].splitlines(), first):
            if re.match(r"^\s*#(?:\s|$)", line):
                yield f"{path}:{line_number}: rustdoc-only line in a public Rust fence"


def workspace_version(root):
    cargo = tomllib.loads((root / "Cargo.toml").read_text())
    ver = cargo["workspace"]["package"]["version"]
    parts = [int(p) for p in ver.split(".")]
    return ver, tuple(parts)


def stale_minor_regex(major, minor):
    """Build a regex matching any prior major.minor version (works across 0.x and >=1.x)."""
    alts = []
    if major == 0:
        if minor > 1:
            alts.append(rf"0\.(?:{'|'.join(str(m) for m in range(1, minor))})")
    else:
        alts.append(r"0\.[1-9]\d*")
        for old_maj in range(1, major):
            alts.append(rf"{old_maj}\.\d+")
        if minor > 0:
            alts.append(rf"{major}\.(?:{'|'.join(str(m) for m in range(0, minor))})")
    if not alts:
        return []
    old = rf"(?:{'|'.join(alts)})"
    ver = rf"{old}(?:\.(?:\d+|x))?(?![0-9])"
    return [
        re.compile(rf"docs\.rs/blubber[^/\s)]*/{old}\.\d+(?![0-9])", re.I),
        re.compile(rf"crates\.io/crates/blubber[^/\s)]*/{old}\.\d+(?![0-9])", re.I),
        re.compile(rf"github\.com/moshthepitt/blubber/(?:blob|tree|releases/tag)/v{old}\.\d+(?![0-9])", re.I),
        re.compile(
            rf"\bblubber(?:-core|-derive|-client|-codegen)?(?:[`*_]*\]\([^)]*\))?[`*_]*"
            rf"(?:\s*\([`*_]*|\s+[`*_]*|\s*@\s*[\"'`]?|\s*[=:]\s*(?:\{{\s*version\s*=\s*)?[\"'`]?)"
            rf"[=^~]?v?{ver}",
            re.I,
        ),
        re.compile(rf"^#{{1,6}}\s+.*?\bv?{ver}", re.I),
        re.compile(rf"\bv?{ver}[`*_]*\s+(?:API|release line|changes\b)", re.I),
        re.compile(rf"\b(?:are at|Reviewing)\s+[`*_]*v?{old}\.\d+(?![0-9])", re.I),
        re.compile(rf"\|\s*\*\*Blubber\*\*[^\n]*\|\s*[`*_]*v?{old}\.\d+(?![0-9])", re.I),
        re.compile(rf"active minor release line\s*\([`*_]*{old}\.x", re.I),
    ]


def check_hygiene(root=ROOT):
    errors = []
    ver_str, (major, minor, _patch) = workspace_version(root)

    # 1. Version parity across Rust workspace, TypeScript package, blubber-codegen, fuzz, and Kani.
    ts_pkg = root / "clients/typescript/package.json"
    if ts_pkg.is_file():
        ts_ver = json.loads(ts_pkg.read_text()).get("version")
        if ts_ver != ver_str:
            errors.append(f"clients/typescript/package.json: version {ts_ver!r} != workspace {ver_str!r}")
    for rel_toml in ("tools/blubber-codegen/Cargo.toml", "fuzz/Cargo.toml", "verification/kani/Cargo.toml"):
        sub_toml = root / rel_toml
        if sub_toml.is_file():
            sub_ver = tomllib.loads(sub_toml.read_text()).get("package", {}).get("version")
            if sub_ver != ver_str:
                errors.append(f"{rel_toml}: version {sub_ver!r} != workspace {ver_str!r}")

    # Verify public GitHub workflows pin the exact host Rust version in verification/toolchain/rust-host.version.
    host_ver_file = root / "verification/toolchain/rust-host.version"
    if host_ver_file.is_file():
        host_rust = host_ver_file.read_text().strip()
        wf_dir = root / "public/.github/workflows"
        if not wf_dir.is_dir():
            wf_dir = root / ".github/workflows"
        if wf_dir.is_dir():
            for wf in sorted(wf_dir.glob("*.yml")):
                wf_rel = wf.relative_to(root).as_posix()
                for lineno, line in enumerate(wf.read_text().splitlines(), 1):
                    m_tc = re.search(r"^\s*toolchain:\s*(1\.\d+\.\d+)\s*$", line)
                    if m_tc and m_tc.group(1) not in {host_rust, "1.99.1"}:
                        errors.append(
                            f"{wf_rel}:{lineno}: workflow Rust pin {m_tc.group(1)!r} != rust-host.version {host_rust!r}"
                        )

    stale_ver_res = stale_minor_regex(major, minor)

    # 2. Scan Markdown docs and llms.txt for retired APIs, stale versions, leaked IDs, em-dashes.
    md_files = []
    for rel in ("llms.txt", "public/llms.txt"):
        p = root / rel
        if p.is_file():
            md_files.append(p)
    for p in sorted(root.rglob("*.md")):
        if any(parent in SKIP_PARTS for parent in p.relative_to(root).parts):
            continue
        md_files.append(p)

    for path in md_files:
        rel = path.relative_to(root).as_posix()
        if rel == "CHANGELOG.md" or rel.startswith("benchmarks/compare/results/"):
            continue
        is_security = rel in {"SECURITY.md", "public/SECURITY.md"}
        is_agents = rel == "docs/agents.md"
        for lineno, line in enumerate(path.read_text().splitlines(), 1):
            if not (is_agents and line.lstrip().startswith("- **Removed legacy names")):
                for api in RETIRED_APIS:
                    if api in line:
                        errors.append(f"{rel}:{lineno}: retired previous-version API `{api}`")
            ver_line = PRIOR_SUPPORT_RE.sub("", line) if is_security else line
            for pat in stale_ver_res:
                m = pat.search(ver_line)
                if m:
                    errors.append(
                        f"{rel}:{lineno}: stale Blubber version reference `{m.group(0)}` (current is `{ver_str}`)"
                    )
            m_id = INTERNAL_ID_RE.search(line)
            if m_id:
                errors.append(f"{rel}:{lineno}: leaked internal audit/plan ID `{m_id.group(0)}`")
            if "\u2014" in line:
                errors.append(f"{rel}:{lineno}: stray em-dash `—` in documentation")

    # 3. Scan published crate + replay + compare + Kani rustdoc comments (`//!` and `///`).
    rustdoc_roots = [
        ("crates/blubber/src", True),
        ("crates/blubber-core/src", True),
        ("crates/blubber-derive/src", True),
        ("tools/blubber-codegen/src", True),
        ("tests/fuzz-replay/src", False),
        ("tests/mollusk/src", False),
        ("tests/ide-consumer/src", False),
        ("programs", False),
        ("benchmarks/compare/program/src", False),
        ("verification/kani/src", False),
    ]
    for sub, strict_published in rustdoc_roots:
        base = root / sub
        if not base.is_dir():
            continue
        for path in sorted(base.rglob("*.rs")):
            if any(parent in SKIP_PARTS for parent in path.relative_to(root).parts):
                continue
            rel = path.relative_to(root).as_posix()
            for lineno, line in enumerate(path.read_text().splitlines(), 1):
                stripped = line.lstrip()
                if strict_published and "//" in line:
                    comment = line[line.index("//"):]
                    m_id = INTERNAL_ID_RE.search(comment)
                    if m_id:
                        errors.append(f"{rel}:{lineno}: leaked internal ID `{m_id.group(0)}` in published source comment")
                if not (stripped.startswith("///") or stripped.startswith("//!")):
                    continue
                for api in RETIRED_APIS:
                    if api in stripped:
                        errors.append(f"{rel}:{lineno}: retired previous-version API `{api}` in rustdoc")
                for pat in stale_ver_res:
                    m = pat.search(stripped)
                    if m:
                        errors.append(
                            f"{rel}:{lineno}: stale Blubber version `{m.group(0)}` in rustdoc (current is `{ver_str}`)"
                        )
                if strict_published and "\u2014" in stripped:
                    errors.append(f"{rel}:{lineno}: stray em-dash `—` in published rustdoc")

    # 4. 1:1 parity between benchmarks/CU.md and benchmarks/budgets.toml (plus zero leaked IDs in budgets.toml).
    cu_md = root / "benchmarks/CU.md"
    budgets_toml = root / "benchmarks/budgets.toml"
    if budgets_toml.is_file():
        budgets_text = budgets_toml.read_text()
        for lineno, line in enumerate(budgets_text.splitlines(), 1):
            m_id = INTERNAL_ID_RE.search(line)
            if m_id:
                errors.append(f"benchmarks/budgets.toml:{lineno}: leaked internal ID `{m_id.group(0)}`")
        if cu_md.is_file():
            budgets_cu = tomllib.loads(budgets_text).get("cu", {}).get("v3", {})
            measured_map = {
                name: int(meas.replace(",", ""))
                for name, _ceil, meas in BUDGET_MEASURED_RE.findall(budgets_text)
            }
            cu_rows = {}
            for name, meas_s, ceil_s in CU_ROW_RE.findall(cu_md.read_text()):
                cu_rows[name] = (int(meas_s.replace(",", "")), int(ceil_s.replace(",", "")))
            missing = sorted(set(budgets_cu) - set(cu_rows))
            extra = sorted(set(cu_rows) - set(budgets_cu))
            if missing:
                errors.append(f"benchmarks/CU.md: missing budgets.toml scenario(s): {', '.join(missing)}")
            if extra:
                errors.append(f"benchmarks/CU.md: extra scenario(s) not in budgets.toml: {', '.join(extra)}")
            for name, (doc_meas, doc_ceil) in sorted(cu_rows.items()):
                if name not in budgets_cu:
                    continue
                want_ceil = int(budgets_cu[name])
                if doc_ceil != want_ceil:
                    errors.append(
                        f"benchmarks/CU.md: `{name}` ceiling {doc_ceil} != benchmarks/budgets.toml {want_ceil}"
                    )
                if name in measured_map and doc_meas != measured_map[name]:
                    errors.append(
                        f"benchmarks/CU.md: `{name}` measured {doc_meas} != benchmarks/budgets.toml measured {measured_map[name]}"
                    )
                if math.ceil(doc_meas * 1.05) != doc_ceil:
                    errors.append(
                        f"benchmarks/CU.md: `{name}` ceiling {doc_ceil} != ceil({doc_meas} * 1.05) = {math.ceil(doc_meas * 1.05)}"
                    )

    # 5. ASSURANCE.md & benchmarks/compare/results/receipt.json parity with crates.json + current version.
    assurance = root / "ASSURANCE.md"
    receipt = root / "verification/results/release/crates.json"
    verus_verified = None
    if receipt.is_file():
        rec = json.loads(receipt.read_text())
        if rec.get("version") == ver_str:
            verus_verified = rec.get("verus_verified")
            k_cnt = rec.get("kani_harnesses")
            if assurance.is_file():
                a_text = assurance.read_text()
                if verus_verified and str(verus_verified) not in a_text:
                    errors.append(f"ASSURANCE.md: missing crates.json verus_verified count `{verus_verified}`")
                if k_cnt and str(k_cnt) not in a_text:
                    errors.append(f"ASSURANCE.md: missing crates.json kani_harnesses count `{k_cnt}`")

    cmp_receipt = root / "benchmarks/compare/results/receipt.json"
    if cmp_receipt.is_file():
        cmp_data = json.loads(cmp_receipt.read_text())
        for key, entry in sorted(cmp_data.get("competitors", {}).items()):
            if not key.startswith("blubber"):
                continue
            if entry.get("version") != ver_str:
                errors.append(
                    f"benchmarks/compare/results/receipt.json: competitors.{key}.version {entry.get('version')!r} != {ver_str!r}"
                )
            caps = entry.get("capabilities", {})
            for c_key, c_val in caps.items():
                if not isinstance(c_val, str):
                    continue
                for api in RETIRED_APIS:
                    if api in c_val:
                        errors.append(
                            f"benchmarks/compare/results/receipt.json: competitors.{key}.capabilities.{c_key} has retired API `{api}`"
                        )
            if verus_verified and str(verus_verified) not in str(caps.get("formal", "")):
                errors.append(
                    f"benchmarks/compare/results/receipt.json: competitors.{key}.capabilities.formal missing verus_verified `{verus_verified}`"
                )

    # 6. Dev-repo llms.txt <-> public/llms.txt parity (only overlay link paths may differ).
    dev_llms = root / "llms.txt"
    pub_llms = root / "public/llms.txt"
    if dev_llms.is_file() and pub_llms.is_file():
        norm = (
            dev_llms.read_text()
            .replace("(public/CONTRIBUTING.md)", "(CONTRIBUTING.md)")
            .replace("(public/SECURITY.md)", "(SECURITY.md)")
        )
        if norm != pub_llms.read_text():
            errors.append("llms.txt and public/llms.txt drifted out of sync")

    return errors


def check(root=ROOT, hygiene_only=False):
    errors = check_hygiene(root)
    if hygiene_only:
        return errors
    receipts = set()
    for doc, text in docs(root):
        if doc.suffix == ".md":
            errors.extend(rustdoc_scaffolding(text, doc.relative_to(root)))
        text = COMMENTS.sub("", text)
        prose = FENCES.sub("", text)
        links = [(target, False) for target in INLINE.findall(prose) + REFERENCE.findall(prose)]
        snippets = [snippet for _, snippet in CODE.findall(prose)]
        snippets.extend(fence[4] for fence in FENCES.finditer(text))
        links.extend((target, True) for target in dict.fromkeys(
            target for snippet in snippets for target in REPO_PATH.findall(snippet)))
        for raw, code in links:
            match = urlsplit(raw)
            repo_match = REPO_URL_RE.match(raw)
            if repo_match:
                target = root / unquote(urlsplit(raw[repo_match.end():]).path)
            elif match.scheme or match.netloc:
                continue
            elif not match.path:
                target = doc
            else:
                path = unquote(match.path)
                base = doc.parent
                if path.startswith("/") or (code and not path.startswith("../")):
                    base, path = root, path.lstrip("/")
                target = base / path
            target = target.resolve()
            name = doc.relative_to(root)
            if not target.is_relative_to(root) or not target.exists():
                errors.append(f"{name}: missing local path {raw}")
            elif match.fragment and target.suffix == ".md" and unquote(match.fragment) not in anchors(target):
                errors.append(f"{name}: missing fragment {raw}")
            elif not code and target.is_relative_to(root / "verification/results"):
                if target.is_dir():
                    receipts.update(p for p in target.rglob("*") if p.is_file())
                else:
                    receipts.add(target)
    shipped = {p for p in (root / "verification/results").rglob("*") if p.is_file()}
    for path in sorted(shipped - receipts - {root / path for path in WORKFLOW_RECEIPTS}):
        errors.append(f"Unlinked receipt: {path.relative_to(root)}")
    return errors


if __name__ == "__main__":
    hygiene_only = "--hygiene-only" in sys.argv[1:]
    errors = check(hygiene_only=hygiene_only)
    if errors:
        sys.exit("\n".join(errors))
    if hygiene_only:
        print("Documentation version, API, CU budget, and receipt hygiene passed")
    else:
        print("Local documentation links, hygiene, and receipt inventory passed")
