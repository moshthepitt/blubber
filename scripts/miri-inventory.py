#!/usr/bin/env python3
"""Classify every workspace integration target for both Miri models."""
import argparse
import csv
from pathlib import Path
import tomllib

ROOT = Path(__file__).resolve().parents[1]


def integration_modules(root):
    workspace = tomllib.loads((root / 'Cargo.toml').read_text())
    manifests = set()
    for member in workspace.get('workspace', {}).get('members', []):
        manifests.update(path / 'Cargo.toml' for path in root.glob(member))
    if 'package' in workspace:
        manifests.add(root / 'Cargo.toml')
    excluded = workspace.get('workspace', {}).get('exclude', [])
    manifests = {path for path in manifests if not any(
        path.parent.relative_to(root).match(pattern) for pattern in excluded)}
    modules = {}
    for manifest in sorted(manifests):
        data = tomllib.loads(manifest.read_text())
        package = data['package']['name']
        targets = {}
        if data['package'].get('autotests', True):
            targets.update((path.stem, path) for path in (manifest.parent / 'tests').glob('*.rs'))
            targets.update((path.parent.name, path) for path in (manifest.parent / 'tests').glob('*/main.rs'))
        explicit = set()
        for target in data.get('test', []):
            name = target['name']
            if name in explicit:
                raise ValueError('Duplicate Cargo integration target: ' + package + '/' + name)
            explicit.add(name)
            path = target.get('path')
            if path is None:
                candidates = [manifest.parent / 'tests' / (name + '.rs'),
                              manifest.parent / 'tests' / name / 'main.rs']
                path = next((p for p in candidates if p.is_file()), None)
            else:
                path = manifest.parent / path
            if path is None or not path.is_file():
                raise ValueError('Missing Cargo integration source: ' + package + '/' + name)
            targets[name] = path
        for name, path in targets.items():
            key = (package, name)
            if key in modules:
                raise ValueError('Duplicate integration module: ' + '/'.join(key))
            modules[key] = str(path.relative_to(root))
    return modules


def inventory(root=ROOT):
    with (root / 'verification/miri-modules.tsv').open() as stream:
        reader = csv.DictReader(stream, delimiter='\t')
        if reader.fieldnames != ['crate', 'module', 'classification', 'skip_tests', 'reason']:
            raise ValueError('Invalid Miri inventory columns')
        rows = list(reader)
    expected = integration_modules(root)
    actual = [(r['crate'], r['module']) for r in rows]
    if len(actual) != len(set(actual)) or set(actual) != set(expected):
        raise ValueError(f'Unlisted Miri modules: expected={sorted(expected)} actual={sorted(actual)}')
    for row in rows:
        if row['classification'] not in ('included', 'excluded') or not row['reason'].strip():
            raise ValueError('Missing Miri classification/reason: ' + row['module'])
        if row['classification'] == 'excluded' and row['skip_tests'] != '-':
            raise ValueError('Excluded Miri module has test skips: ' + row['module'])
        if row['classification'] == 'included' and row['crate'] != 'blubber':
            raise ValueError('Included Miri crate lacks runner selection: ' + row['crate'])
        if not row['reason'].strip() or (row['classification'] == 'excluded' and row['reason'] == '-'):
            raise ValueError('Missing Miri exclusion reason: ' + row['crate'] + '/' + row['module'])
        row['source'] = expected[row['crate'], row['module']]
    return {(r['crate'], r['module']): r for r in rows}


def cohort(root=ROOT):
    return {name: row for (crate, name), row in inventory(root).items() if crate == 'blubber'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=('check', 'included', 'skips', 'sources'))
    parser.add_argument('modules', nargs='*')
    args = parser.parse_args()
    all_rows = inventory()
    rows = {name: row for (crate, name), row in all_rows.items() if crate == 'blubber'}
    if args.action == 'included':
        print('\n'.join(name for name, row in rows.items() if row['classification'] == 'included'))
    elif args.action == 'skips':
        print('\n'.join(sorted({test for name in args.modules for test in rows[name]['skip_tests'].split(',') if test != '-'})))
    elif args.action == 'sources':
        print('\n'.join(rows[name]['source'] for name in args.modules))
    else:
        print(f'Miri classification: expected={len(all_rows)} actual={len(all_rows)}; both alias models')


if __name__ == '__main__':
    main()
