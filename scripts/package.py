#!/usr/bin/env python3
"""Build and package the native Aster CLI for a release target."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parent.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, help="Rust target triple for this machine")
    parser.add_argument("--version", default="v1.0.0", help="Release version used in the archive name (default: v1.0.0)")
    parser.add_argument("--output", default="dist", help="Output directory (default: dist)")
    args = parser.parse_args()
    for value in (args.target, args.version):
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", value):
            parser.error("target and version must contain only letters, digits, dots, underscores, or hyphens")

    subprocess.run(["cargo", "build", "--locked", "--release", "-p", "cli", "--target", args.target], cwd=ROOT, check=True)
    metadata = subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], cwd=ROOT, text=True)
    target_dir = Path(json.loads(metadata)["target_directory"])
    executable = "aster.exe" if "windows" in args.target else "aster"
    binary = target_dir / args.target / "release" / executable
    # CI uses native runners, so a successful build must also execute correctly.
    binary_version = subprocess.check_output([str(binary), "--version"], cwd=ROOT, text=True).strip()
    version_number = args.version.removeprefix("v")
    if re.fullmatch(r"\d+\.\d+\.\d+", version_number) and binary_version != f"aster {version_number}":
        raise RuntimeError(f"Binary version {binary_version!r} does not match package version {args.version!r}")
    result = subprocess.check_output([str(binary), "run"], cwd=ROOT, text=True)
    if json.loads(result).get("status") != "Passed":
        raise RuntimeError("The packaged binary failed its built-in smoke case")

    output = Path(args.output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    name = f"Aster-{args.version}-{args.target}"
    archive = output / (name + (".zip" if "windows" in args.target else ".tar.gz"))
    with tempfile.TemporaryDirectory(prefix="aster-package-") as temp:
        stage = Path(temp) / name
        stage.mkdir()
        shutil.copy2(binary, stage / executable)
        for doc in ("README.md", "README.zh-CN.md"):
            shutil.copy2(ROOT / doc, stage / doc)
        if "windows" in args.target:
            with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as bundle:
                for item in sorted(stage.iterdir()):
                    bundle.write(item, f"{name}/{item.name}")
        else:
            with tarfile.open(archive, "w:gz") as bundle:
                bundle.add(stage, arcname=name)
    print(f"Package created: {archive}")


if __name__ == "__main__":
    main()
