#!/usr/bin/env python3
"""Collect third-party notices for a release binary.

Usage: collect-notices.py TARGET OUT_DIR

Copies the license files of every crate linked into the binary (proc macros
and build-only dependencies are skipped), the Rust standard library notices
from the active toolchain, and the musl COPYRIGHT for static Linux builds.
"""
import json
import pathlib
import shutil
import subprocess
import sys

LICENSE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")


def linked_packages(target):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target]))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, stack = set(), [meta["resolve"]["root"]]
    while stack:
        for dep in nodes[stack.pop()]["deps"]:
            pkg = packages[dep["pkg"]]
            normal = any(k["kind"] is None for k in dep["dep_kinds"])
            proc_macro = any("proc-macro" in t["kind"] for t in pkg["targets"])
            if normal and not proc_macro and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                stack.append(dep["pkg"])
    return sorted((packages[i] for i in seen), key=lambda p: p["name"])


def main():
    target, out = sys.argv[1], pathlib.Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    for pkg in linked_packages(target):
        root = pathlib.Path(pkg["manifest_path"]).parent
        files = [f for f in root.iterdir() if f.is_file() and f.name.upper().startswith(LICENSE_PREFIXES)]
        if not files:
            sys.exit(f"no license file found for {pkg['name']} {pkg['version']} ({pkg['license']})")
        for f in files:
            shutil.copy(f, out / f"{pkg['name']}-{f.name}")
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    docs = pathlib.Path(sysroot, "share", "doc", "rust")
    shutil.copy(docs / "COPYRIGHT-library.html", out)
    shutil.copytree(docs / "licenses", out / "licenses", dirs_exist_ok=True)
    if target.endswith("-musl"):
        shutil.copy(pathlib.Path(__file__).with_name("musl-1.2.5-COPYRIGHT"), out / "musl.txt")


if __name__ == "__main__":
    main()
