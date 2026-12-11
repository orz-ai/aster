#!/usr/bin/env python3
"""Decide whether a Git push contains only documentation commits."""
import os
import re
import subprocess
import sys


def docs_only(before, after):
    # Missing history, branch creation and force pushes are deliberately built.
    if not before or not after or set(before) == {"0"}:
        return False
    try:
        subprocess.run(["git", "merge-base", "--is-ancestor", before, after], check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subjects = subprocess.check_output(
            ["git", "log", "--no-merges", "--format=%s", f"{before}..{after}"],
            text=True, stderr=subprocess.DEVNULL,
        ).splitlines()
    except subprocess.CalledProcessError:
        return False
    return bool(subjects) and all(re.match(r"^docs(?:\([^\r\n)]+\))?!?:", s) for s in subjects)


def main():
    before, after = sys.argv[1:3]
    only_docs = docs_only(before, after)
    if len(sys.argv) > 3 and sys.argv[3] == "--check":
        return 0 if only_docs else 1
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        output.write(f"build={'false' if only_docs else 'true'}\n")
    print("Documentation-only push; skipping packaging." if only_docs else "Packaging required.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
