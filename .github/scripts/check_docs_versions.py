#!/usr/bin/env python3
"""Check that the dependency lines of the docs name the current fidius version.

Run it before a release tag: `python3 .github/scripts/check_docs_versions.py`.
The publish workflow runs it too. It is not a test, so that a version bump does
not fail before the docs change (FIDIUS-T-0238).
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# `fidius = "0.6"` or `fidius-host = { version = "0.6", ... }`
LINE = re.compile(r'\bfidius[a-z-]* = (?:\{[^}]*?version = )?"(\d[\d.]*)"')


def main():
    manifest = (ROOT / "crates/fidius/Cargo.toml").read_text(encoding="utf-8")
    version = re.search(r'^version = "([^"]+)"', manifest, re.M).group(1)
    current = ".".join(version.split(".")[:2])

    found, old = 0, []
    for page in [ROOT / "README.md", *sorted((ROOT / "docs/src/content").rglob("*.md*"))]:
        for number, line in enumerate(page.read_text(encoding="utf-8").splitlines(), 1):
            for named in LINE.findall(line):
                found += 1
                if named not in (current, version):
                    old.append(f"{page.relative_to(ROOT)}:{number}: {named}")

    if not found:
        print("no fidius dependency line found in the docs: is the pattern right?")
        return 1
    if old:
        print(f"the docs must name fidius {current}. Old versions:")
        print("\n".join(old))
        return 1
    print(f"{found} dependency lines in the docs name fidius {current}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
