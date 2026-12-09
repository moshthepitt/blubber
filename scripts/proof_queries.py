"""Match executable bodies to Verus queries, including separate trait impls."""
from collections import defaultdict
from pathlib import Path


def check_queries(rows, modules):
    """Require each source body; query modules distinguish repeated type methods."""
    if len(rows) != len(set(rows)):
        raise ValueError("Duplicate executable body inventory row")
    required = defaultdict(set)
    for function, filename in rows:
        required[function].add(Path(filename).stem)
    verified = defaultdict(set)
    for module in modules:
        name = module["module"].rsplit("::", 1)[-1]
        for query in module["function-breakdown"]:
            if query["mode:"] == "exec" and query["success"] is True:
                verified[query["function"]].add(name)
    missing = []
    for function, sources in required.items():
        if len(sources) == 1:
            if not verified[function]:
                missing.append(function)
        else:
            # Verus prints a method under its type's defining module, even
            # when separate traits implement that name in different modules.
            for source in sorted(sources - verified[function]):
                missing.append(f"{function} (implementation module {source})")
    if missing:
        raise ValueError("Missing executable proofs: " + repr(sorted(missing)))
    return len(rows)
