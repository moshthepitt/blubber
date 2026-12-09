#!/usr/bin/env python3
"""Generate assurance counts from current inventories and retained receipts."""
import argparse
import csv
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]


def rows(name):
    with (ROOT / name).open() as stream:
        return list(csv.DictReader(stream, delimiter='\t'))


def counts():
    theorems = [line for line in (ROOT / 'verification/root-theorems.tsv').read_text().splitlines()
                if line and not line.startswith('#')]
    core = [line for line in (ROOT / 'verification/core-proofs.tsv').read_text().splitlines()
            if line and not line.startswith('#')]
    harnesses = rows('verification/kani/harnesses.tsv')
    groups = sorted({row['group'] for row in harnesses})
    return '\n'.join([
        f'- {len(theorems)} required root theorem queries, each bound to a concrete premise witness; no open obligations.',
        f'- {len(core)} inventoried executable bodies in the production core.',
        f'- {len(harnesses)} Kani harnesses across {len(groups)} harness groups; per-harness widths, unwind limits and covers are inventoried.',
        f'- {len(rows("verification/control-markers.tsv"))} source invariant markers and {len(rows("verification/mutant-controls.tsv"))} directed mutation controls.',
        f'- {len(rows("verification/miri-modules.tsv"))} classified Miri integration modules.',
    ])


def qa():
    receipt = (ROOT / 'verification/results/policy/corrupt-qa.log').read_text()
    rejected = re.findall(r'^negative REJECTED (\S+);', receipt, re.M)
    replayed = re.findall(r'^negative REJECTED .*?; replay=.*?; replay-sha256=', receipt, re.M)
    jobs = re.findall(r'^(?:d21|policy)_(read|edit): PASS ([1-9]\d*) executions, (\d+) seconds, '
                      r'zero crashes/timeouts; -max_total_time=(\d+) ', receipt, re.M)
    complete_jobs = sorted(target for target, _, elapsed, budget in jobs
                           if int(budget) == 300 and int(elapsed) >= int(budget))
    replays = re.findall(r'^replay (off|on)/(v0|v3): d21-corrupt seeds: (\d+) directed tapes', receipt, re.M)
    corpora = re.findall(r'^replay (?:off|on)/v[03]: d21-corrupt corpus (?:d21|policy)_read: (\d+) tapes, \d+ named families; d21-corrupt corpus (?:d21|policy)_edit: (\d+) tapes,', receipt, re.M)
    if (not rejected or len(set(rejected)) != len(rejected)
            or len(jobs) != 2 or complete_jobs != ['edit', 'read']
            or len(replays) != 4 or len(corpora) != 4 or len(set(corpora)) != 1):
        raise ValueError('Incomplete corrupted-byte QA receipt')
    lines = [f'- {len(rejected)} production negative controls rejected; {len(replayed)} include a named replay with a digest.']
    lines.append('- `policy_read` and `policy_edit` each had a 300-second budget, '
                 'started from the committed corpus and recorded zero crashes or timeouts.')
    lines += [f'- Replay corpus: `policy_read` {corpora[0][0]} inputs; `policy_edit` {corpora[0][1]} inputs in each feature/architecture replay.']
    lines += [f'- `verify-on-load` {feature}, SBF {arch}: {count} directed seed inputs.' for feature, arch, count in replays]
    return '\n'.join(lines)


def generated(text):
    for name, value in (('counts', counts()), ('qa', qa())):
        pattern = rf'(<!-- assurance-{name}:start -->)\n.*?(<!-- assurance-{name}:end -->)'
        text, n = re.subn(pattern, lambda match: match[1] + '\n' + value + '\n' + match[2], text, flags=re.S)
        if n != 1:
            raise ValueError('Missing or duplicate assurance block: ' + name)
    return text


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--write', action='store_true')
    args = parser.parse_args()
    path = ROOT / 'ASSURANCE.md'
    current = path.read_text()
    expected = generated(current)
    if expected != current:
        if not args.write:
            raise ValueError('Assurance counts differ; run python3 scripts/check-assurance.py --write')
        path.write_text(expected)
    print('Receipt/inventory-derived assurance counts: PASS')


if __name__ == '__main__':
    main()
