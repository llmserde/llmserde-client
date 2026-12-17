#!/usr/bin/env python3
"""Fail closed unless a tagged release has a complete, immutable sibling plan."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib


def validate(root, manifest, ref):
    if manifest.get("format_version") != 1:
        raise ValueError("unsupported release manifest format")
    version = manifest["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?", version):
        raise ValueError("invalid release version")
    if ref != f"refs/tags/v{version}":
        raise ValueError("release requires the tag matching the manifest version; branch dispatch is refused")
    paths = [root / "Cargo.toml"] if (root / "Cargo.toml").exists() else [root / "node/Cargo.toml", root / "python/Cargo.toml"]
    for path in paths:
        if tomllib.loads(path.read_text())["package"]["version"] != version:
            raise ValueError(f"{path}: release version mismatch")
    required_by_package = {'llmserde': ['llmserde-providers', 'llmserde-jsonschema'], 'llmserde-jsonschema': [], 'llmserde-providers': ['llmserde', 'llmserde-jsonschema'], 'llmserde-client': ['llmserde', 'llmserde-providers', 'llmserde-jsonschema'], 'llmserde-typed': ['llmserde', 'llmserde-providers', 'llmserde-jsonschema'], 'llmserde-cli': ['llmserde', 'llmserde-providers', 'llmserde-jsonschema', 'llmserde-client']}
    package_name = tomllib.loads(paths[0].read_text())["package"]["name"]
    required = set(required_by_package.get(package_name, ["llmserde-providers", "llmserde-jsonschema"]))
    if (root / "node/package.json").exists():
        required.add("llmserde")
        for package in [root / "node/package.json", *root.glob("node/npm/*/package.json")]:
            data = json.loads(package.read_text())
            if data["version"] != version:
                raise ValueError(f"{package}: npm version mismatch")
            if any(v != version for v in data.get("optionalDependencies", {}).values()):
                raise ValueError(f"{package}: platform dependency version mismatch")
            repository = data.get("repository")
            if not isinstance(repository, dict) or repository.get("url") != "git+https://github.com/llmserde/llmserde-bindings.git":
                raise ValueError(f"{package}: provenance repository mismatch")
        py_version = tomllib.loads((root / "python/pyproject.toml").read_text())["project"]["version"]
        expected_py = re.sub(r"-alpha\.(\d+)$", r"a\1", version)
        if py_version != expected_py or manifest.get("python_version") != py_version:
            raise ValueError("Python release version mismatch")
    if set(manifest["siblings"]) != required:
        raise ValueError("release manifest must name every required sibling")
    for repo, entry in manifest["siblings"].items():
        if not isinstance(entry.get("sha"), str) or not re.fullmatch(r"[0-9a-f]{40}", entry["sha"]):
            raise ValueError(f"{repo}: freeze a full commit SHA before releasing")
        if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?", entry.get("version", "")):
            raise ValueError(f"{repo}: invalid package version")
    return manifest


def validate_public_source(repository, private):
    """Only the public project repository can prepare a release."""
    if repository != "llmserde/llmserde-client" or private is not False:
        raise ValueError("publication requires the public llmserde/llmserde-client repository")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check-siblings", action="store_true")
    args = parser.parse_args()
    root = Path.cwd()
    try:
        if os.environ.get("GITHUB_ACTIONS") == "true":
            event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
            validate_public_source(os.environ["GITHUB_REPOSITORY"], event["repository"]["private"])
        manifest = validate(root, json.loads((root / "release/manifest.json").read_text()), os.environ.get("GITHUB_REF", ""))
        if args.check_siblings:
            for repo, entry in manifest["siblings"].items():
                sibling = root.parent / repo
                actual = subprocess.check_output(["git", "-C", str(sibling), "rev-parse", "HEAD"], text=True).strip()
                version = tomllib.loads((sibling / "Cargo.toml").read_text())["package"]["version"]
                if actual != entry["sha"] or version != entry["version"]:
                    raise ValueError(f"{repo}: checkout does not match release manifest")
        resolved = dict(manifest)
        resolved["source_sha"] = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        (root / "release-resolved.json").write_text(json.dumps(resolved, indent=2) + "\n")
        if "GITHUB_OUTPUT" in os.environ:
            with open(os.environ["GITHUB_OUTPUT"], "a") as output:
                output.write("refs=" + json.dumps({repo: entry["sha"] for repo, entry in manifest["siblings"].items()}) + "\n")
                output.write("version=" + manifest["version"] + "\n")
                output.write("python_version=" + manifest.get("python_version", "") + "\n")
    except (ValueError, KeyError, OSError) as error:
        raise SystemExit(f"release preflight: {error}") from error


if __name__ == "__main__":
    main()
