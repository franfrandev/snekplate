#!/usr/bin/env python3
"""Package one Cargo release target and write its SHA-256 sidecar."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib


def main():
    target = sys.argv[1]
    version = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    tag = f"v{version}"
    if os.getenv("GITHUB_REF_TYPE") == "tag" and os.environ["GITHUB_REF_NAME"] != tag:
        sys.exit(f"Release tag must match Cargo.toml version {tag}")
    binary = "snekplate.exe" if "-windows-" in target else "snekplate"
    archive = Path("dist") / f"snekplate-{tag}-{target}.zip"
    archive.parent.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        shutil.copy(Path("target") / target / "release" / binary, root)
        shutil.copy("README.md", root)
        for directory in ("examples", "editor"):
            shutil.copytree(directory, root / directory)
        subprocess.run([sys.executable, "scripts/collect-notices.py", target, root / "notices"], check=True)
        shutil.make_archive(str(archive.with_suffix("")), "zip", root)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_suffix(".zip.sha256").write_text(f"{digest}  {archive.name}\n", encoding="ascii", newline="\n")


if __name__ == "__main__":
    main()
