#!/usr/bin/env python3
"""Stamp only the application package version in Cargo.toml and Cargo.lock."""

import argparse
import copy
import pathlib
import re
import subprocess
import tomllib

VERSION_TAG = re.compile(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")
VERSION_LINE = re.compile(r'(?m)^([ \t]*version[ \t]*=[ \t]*)"[^"\r\n]+"([ \t]*(?:#[^\r\n]*)?)(?=\r?$)')


def stamp(root: pathlib.Path, tag: str) -> str:
    if not VERSION_TAG.fullmatch(tag):
        raise ValueError(f"Invalid release tag {tag!r}; expected vMAJOR.MINOR.PATCH, e.g. v26.12.1.")
    version = tag[1:]
    manifest_path = root / "Cargo.toml"
    lock_path = root / "Cargo.lock"
    manifest_text = manifest_path.read_bytes().decode("utf-8")
    lock_text = lock_path.read_bytes().decode("utf-8")
    manifest = tomllib.loads(manifest_text)
    lock = tomllib.loads(lock_text)
    package = manifest["package"]
    name, previous = package["name"], package["version"]

    def change_version(section: str) -> str:
        result, count = VERSION_LINE.subn(lambda match: f'{match[1]}"{version}"{match[2]}', section)
        if count != 1:
            raise ValueError("Expected exactly one version declaration in the application package.")
        return result

    # Limit the manifest update to [package], excluding dependency versions.
    package_header = re.search(r"(?m)^\[package\][ \t]*\r?$", manifest_text)
    if package_header is None:
        raise ValueError("Cargo.toml lacks a standalone [package] section.")
    following = re.search(r"(?m)^\[", manifest_text[package_header.end():])
    end = package_header.end() + following.start() if following else len(manifest_text)
    new_manifest = (
        manifest_text[:package_header.start()]
        + change_version(manifest_text[package_header.start():end])
        + manifest_text[end:]
    )

    # Cargo.lock is kept locked: replace only the local root package record.
    package_headers = list(re.finditer(r"(?m)^\[\[package\]\][ \t]*\r?$", lock_text))
    root_sections = []
    for index, header in enumerate(package_headers):
        end = package_headers[index + 1].start() if index + 1 < len(package_headers) else len(lock_text)
        section = lock_text[header.start():end]
        entry = tomllib.loads(section)["package"][0]
        if entry["name"] == name and "source" not in entry:
            if entry["version"] != previous:
                raise ValueError("The root package versions in Cargo.toml and Cargo.lock differ.")
            root_sections.append((header.start(), end, section))
    if len(root_sections) != 1:
        raise ValueError("Expected exactly one local application package in Cargo.lock.")
    start, end, section = root_sections[0]
    new_lock = lock_text[:start] + change_version(section) + lock_text[end:]

    # Verify both complete TOML documents before writing; no dependency
    # versions, checksums, features, or other metadata may change.
    expected_manifest = copy.deepcopy(manifest)
    expected_manifest["package"]["version"] = version
    expected_lock = copy.deepcopy(lock)
    for entry in expected_lock["package"]:
        if entry["name"] == name and "source" not in entry:
            entry["version"] = version
    if tomllib.loads(new_manifest) != expected_manifest or tomllib.loads(new_lock) != expected_lock:
        raise ValueError("Version stamping unexpectedly changed other Cargo metadata.")

    manifest_path.write_bytes(new_manifest.encode("utf-8"))
    lock_path.write_bytes(new_lock.encode("utf-8"))
    return version


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag", nargs="?", help="Release tag; defaults to the exact Git tag on HEAD.")
    args = parser.parse_args()
    root = pathlib.Path(__file__).resolve().parent.parent
    try:
        tag = args.tag or subprocess.check_output(
            ["git", "describe", "--tags", "--exact-match", "HEAD"], cwd=root, text=True
        ).strip()
        print(stamp(root, tag))
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Release version error: {error}") from None


if __name__ == "__main__":
    main()
