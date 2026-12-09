#!/usr/bin/env python3
"""Locate named production controls and validate their guarded transition."""
import csv
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]


def position(source, name):
    matches = list(re.finditer(r'(?m)^\s*// control: ' + re.escape(name) + r'\s*\n', source))
    if len(matches) != 1:
        raise ValueError(f'Control marker {name}: expected=1 actual={len(matches)}')
    return matches[0].end()


def replace(source, name, old, new):
    start = position(source, name)
    while True:
        next_line = source[start:].splitlines(True)[0] if source[start:] else ""
        if next_line.lstrip().startswith('// control:'):
            start += len(next_line)
        else:
            break
    at = source.find(old, start)
    if at < 0 or '\n' in source[start:at].strip():
        raise ValueError('Control marker moved away from its transition: ' + name)
    return source[:at] + new + source[at + len(old):]


def check(root=ROOT):
    with (root / 'verification/control-markers.tsv').open() as stream:
        reader = csv.DictReader(stream, delimiter='\t', quoting=csv.QUOTE_NONE)
        if reader.fieldnames != ['name', 'file', 'function', 'guard']:
            raise ValueError('Invalid control marker inventory')
        rows = list(reader)
    names = [row['name'] for row in rows]
    if not names or len(names) != len(set(names)):
        raise ValueError('Empty or duplicate control markers')
    found = []
    for path in (root / 'crates').rglob('*.rs'):
        found.extend(re.findall(r'(?m)^\s*// control: (\S+)\s*$', path.read_text()))
    if sorted(found) != sorted(names):
        raise ValueError(f'Control markers: expected={sorted(names)} actual={sorted(found)}')
    for row in rows:
        source = (root / row['file']).read_text()
        at = position(source, row['name'])
        at = position(source, row['name'])
        following = re.match(r'\s*pub(?:\(crate\))? fn (\w+)', source[at:])
        previous = list(re.finditer(r'\bfn\s+(\w+)', source[:at]))
        function = following[1] if following else previous[-1][1] if previous else None
        if function != row['function']:
            raise ValueError(f"Control function {row['name']}: expected={row['function']} actual={function}")
        guard = json.loads(row['guard'])
        replace(source, row['name'], guard, guard)
        # Function declarations guarded at their entry include their own name.
        functions = re.findall(r'\bfn\s+(\w+)', source[:at] + guard.split('\n')[0])
        if not functions or functions[-1] != row['function']:
            raise ValueError('Control marker changed function: ' + row['name'])
    return rows


if __name__ == '__main__':
    rows = check()
    print(f'Control markers: expected={len(rows)} actual={len(rows)}; guarded transitions matched')
