#!/usr/bin/env python3
"""Read independent Kani widths, unwind limits and cover counts."""
import csv
import os
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def inventory(root=ROOT):
    result = {}
    with (root / 'verification/kani/harnesses.tsv').open() as stream:
        reader = csv.DictReader(stream, delimiter='\t')
        if reader.fieldnames != ['group', 'harness', 'width', 'unwind', 'covers']:
            raise ValueError('Invalid Kani inventory columns')
        for row in reader:
            group, name = row['group'], row['harness']
            if name in result.setdefault(group, {}):
                raise ValueError('Duplicate Kani harness: ' + name)
            values = tuple(int(row[field]) for field in ('width', 'unwind', 'covers'))
            if not name.startswith(group + '_') or values[0] < 0 or values[1] < 0 or values[2] < 1:
                raise ValueError('Invalid Kani harness: ' + name)
            result[group][name] = values
    if not result:
        raise ValueError('Empty Kani inventory')
    return result


def record_jobs(affinity=None):
    if affinity is None:
        affinity = os.sched_getaffinity(0)
    if not affinity:
        raise ValueError("Kani needs at least one allocated CPU")
    return min(4, len(affinity))


def widths(group):
    return {name: values[:2] for name, values in inventory()[group].items()}


def families(root=ROOT):
    with (root / 'verification/kani/record-families.tsv').open() as stream:
        reader = csv.DictReader(stream, delimiter='\t')
        if reader.fieldnames != ['family', 'count']:
            raise ValueError('Invalid Kani family columns')
        rows = list(reader)
    result = {row['family']: int(row['count']) for row in rows}
    if len(result) != len(rows) or sum(result.values()) != len(inventory(root)['record']):
        raise ValueError('Kani record family counts differ from harness inventory')
    return result


def check_harnesses(group, names, root=ROOT):
    expected = inventory(root)[group]
    if len(names) != len(expected) or sorted(names) != sorted(expected):
        raise ValueError(f'Kani {group}: expected={len(expected)} actual={len(names)}; missing/duplicate/unexpected harnesses')
    return True


if __name__ == '__main__':
    data = inventory()
    families()
    total = sum(len(group) for group in data.values())
    covers = sum(values[2] for group in data.values() for values in group.values())
    uncovered = sum(1 for group in data.values() for values in group.values() if values[2] < 1)
    print(f'Kani inventory: {total} harnesses across {len(data)} cohorts; {covers} covers; {uncovered} uncovered')
