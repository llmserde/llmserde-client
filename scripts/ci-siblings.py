#!/usr/bin/env python3
"""Verify CI against the existing committed release manifest; never publish."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tomllib


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check-siblings', action='store_true')
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    spec = importlib.util.spec_from_file_location('release_validator', root / 'scripts/verify-release.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    manifest = json.loads((root / 'release/manifest.json').read_text())
    # Reuse the existing shape/version/full-SHA validator. This does not change
    # GITHUB_REF, bypass a publishing guard, create a tag or authorize release.
    module.validate(root, manifest, 'refs/tags/v' + manifest['version'])
    if args.check_siblings:
        for name, entry in manifest['siblings'].items():
            sibling = root.parent / name
            sha = subprocess.check_output(['git', '-C', str(sibling), 'rev-parse', 'HEAD'], text=True).strip()
            version = tomllib.loads((sibling / 'Cargo.toml').read_text())['package']['version']
            if (sha, version) != (entry['sha'], entry['version']):
                raise ValueError(f'{name}: CI checkout differs from committed manifest')
    if 'GITHUB_OUTPUT' in os.environ:
        with open(os.environ['GITHUB_OUTPUT'], 'a') as out:
            out.write('refs=' + json.dumps({name: row['sha'] for name, row in manifest['siblings'].items()}) + '\n')
    print('Validated immutable CI inputs for ' + manifest['version'])


if __name__ == '__main__':
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        raise SystemExit('CI inputs: ' + str(error)) from error
