#!/usr/bin/env python3
"""Resolve the packaged crates in a fresh consumer and run the README example."""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import subprocess
import sys
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
CONTENT = runpy.run_path(str(ROOT / 'scripts/docs-content.py'))
EXCERPTS = runpy.run_path(str(ROOT / 'scripts/docs-excerpts.py'))
CRATES = runpy.run_path(str(ROOT / 'scripts/check-crates-receipt.py'))['CRATES']
HOST_CARGO = runpy.run_path(str(Path(__file__).with_name('host_toolchain.py')))['host_cargo']
VSTD_VERSION = tomllib.loads((ROOT / 'Cargo.toml').read_text())[
    'workspace']['dependencies']['vstd']['version'].removeprefix('=')


def read_examples(root):
    readme = (root / 'README.md').read_text()
    commands = [span['body'] for span in CONTENT['INLINE_NUMBERS'].finditer(readme)
                if re.match(r'cargo +add\b', span['body'])]
    if len(commands) != 1:
        raise ValueError('README needs one inline cargo add command')
    regions = EXCERPTS['regions']((root / 'crates/blubber/src/lib.rs').read_text(),
                                  'crates/blubber/src/lib.rs')
    examples = regions.get('host-round-trip', [])
    if len(examples) != 1 or not examples[0][1]:
        raise ValueError('The host-round-trip excerpt must appear in a rustdoc test')
    example = f'fn main() -> blubber::Result<()> {{\n{examples[0][0]}\nOk(())\n}}\n'
    return shlex.split(commands[0]), example


def install_arguments(root, command):
    workspace = tomllib.loads((root / 'Cargo.toml').read_text())['workspace']['package']
    crate = tomllib.loads((root / 'crates/blubber/Cargo.toml').read_text())
    version = crate['package']['version']
    if version == {'workspace': True}:
        version = workspace['version']
    if command[:2] != ['cargo', 'add'] or len(command) < 3 or command[2] != f'blubber@{version}':
        raise ValueError(f'README install command must use cargo add blubber@{version}')
    options = argparse.ArgumentParser(add_help=False, allow_abbrev=False, exit_on_error=False)
    options.add_argument('-F', '--features', action='append', default=[])
    defaults = options.add_mutually_exclusive_group()
    defaults.add_argument('--no-default-features', action='store_true')
    defaults.add_argument('--default-features', action='store_true')
    try:
        parsed, extra = options.parse_known_args(command[3:])
    except argparse.ArgumentError as error:
        raise ValueError(f'README install flag: {error}') from error
    if extra:
        raise ValueError('Unsupported README install flags: ' + ' '.join(extra))
    features = {name for argument in parsed.features for name in re.split(r'[,\s]+', argument.strip())}
    if unknown := features - crate['features'].keys():
        raise ValueError('Unknown README install features: ' + ', '.join(sorted(unknown)))
    return version, sorted(features), not parsed.no_default_features


def check_resolution(packages, version, sources):
    for name, expected in {'vstd': VSTD_VERSION, **dict.fromkeys(sources, version)}.items():
        resolved = [package for package in packages if package['name'] == name]
        versions = sorted(package['version'] for package in resolved)
        if versions != [expected]:
            raise ValueError(f'Fresh resolution of {name}: expected {expected}, got {", ".join(versions) or "none"}')
        if name in sources and Path(resolved[0]['manifest_path']) != sources[name] / 'Cargo.toml':
            raise ValueError(f'Fresh resolution of {name} must use the packaged crate')


def check(root, scratch):
    command, example = read_examples(root)
    version, features, default_features = install_arguments(root, command)

    cargo = HOST_CARGO()
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='readme-install-', dir=scratch) as directory:
        staging = Path(directory)
        target = staging / 'archives'
        subprocess.run([*cargo, 'package', '--allow-dirty', '--locked', '--no-verify',
                        '--target-dir', str(target), *(arg for name in CRATES for arg in ('-p', name))],
                       cwd=root, check=True)
        unpacked = staging / 'unpacked'
        sources = {}
        for name in CRATES:
            stem = f'{name}-{version}'
            with tarfile.open(target / 'package' / f'{stem}.crate') as archive:
                archive.extractall(unpacked, filter='data')
            sources[name] = unpacked / stem

        project = staging / 'consumer'
        (project / 'src').mkdir(parents=True)
        (project / 'src/main.rs').write_text(example)
        patches = [f'{name} = {{ path = {json.dumps(str(path))} }}' for name, path in sources.items()]
        (project / 'Cargo.toml').write_text('\n'.join([
            '[package]', 'name = "blubber-readme-install"', 'version = "0.0.0"', 'edition = "2021"',
            '[workspace]', '[dependencies]',
            f'blubber = {{ version = "{version}", features = {json.dumps(features)}, '
            f'default-features = {str(default_features).lower()} }}',
            '[patch.crates-io]', *patches, '',
        ]))
        # This consumer starts without a lockfile and refreshes the registry index.
        online = dict(os.environ, CARGO_NET_OFFLINE='false')
        metadata = subprocess.check_output([*cargo, 'metadata', '--format-version', '1'],
                                           cwd=project, env=online, text=True)
        check_resolution(json.loads(metadata)['packages'], version, sources)
        subprocess.run([*cargo, 'run', '--quiet', '--locked'], cwd=project, check=True)
    print(f'Fresh archive resolution passed: {", ".join(CRATES)} {version}, vstd {VSTD_VERSION}')
    print('README install and host example passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--scratch', type=Path, required=True)
    args = parser.parse_args()
    try:
        check(ROOT, args.scratch.resolve())
    except (OSError, ValueError, subprocess.CalledProcessError, tarfile.TarError) as error:
        sys.exit(str(error))
