#!/usr/bin/env python3
"""Read stable release metadata from CHANGELOG.md and sync build inputs."""
import argparse
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parent
NUMBER = r"(?:0|[1-9][0-9]*)"
VERSION = re.compile(rf"{NUMBER}\.{NUMBER}\.{NUMBER}")


def release(text):
    sections = re.split(r"^## (.+)$", text, flags=re.MULTILINE)
    if len(sections) < 5 or sections[1] != "Unreleased":
        raise ValueError("Expected Unreleased followed by a stable version")
    versions = sections[3::2]
    if not all(VERSION.fullmatch(v) for v in versions):
        raise ValueError("Use stable MAJOR.MINOR.PATCH headings without a prefix")
    numbers = [tuple(map(int, v.split("."))) for v in versions]
    if any(a <= b for a, b in zip(numbers, numbers[1:])):
        raise ValueError("Versions must be unique and newest first")
    notes = sections[4].strip()
    if not notes:
        raise ValueError("Release notes cannot be empty")
    return versions[0], notes, sections[2].strip()


def sync(root, version, write):
    for file, field in [("package.blood", "    version: "), ("main.blood", "pub const VERSION_TRIPLE: str = ")]:
        path = root / file
        text = path.read_text()
        updated, count = re.subn(rf'^{re.escape(field)}"[^"]+"$', f'{field}"{version}"', text, flags=re.M)
        if count != 1:
            raise ValueError(f"Expected exactly one version field in {file}")
        if updated != text:
            if not write:
                raise ValueError("Run python3 blood/version.py --sync and commit the updated build inputs")
            path.write_text(updated)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sync", action="store_true", help="update the Blood manifest and CLI constant")
    parser.add_argument("--notes", type=Path, help="write release notes for publication")
    args = parser.parse_args()
    try:
        version, notes, pending = release((ROOT / "CHANGELOG.md").read_text())
        if args.notes and pending:
            raise ValueError("Move Unreleased changes under a new version before publishing")
        sync(ROOT, version, args.sync)
        if args.notes:
            args.notes.write_text(notes + "\n")
        print(version)
    except ValueError as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
