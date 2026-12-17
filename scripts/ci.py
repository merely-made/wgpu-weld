"""Check this release workspace on the current Windows, macOS, or Linux host."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys


CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
# Every clippy warning fails the gate except the two documentation lints and
# the function-length lint, which the workspace reports as existing debt.
CLIPPY_POLICY = ["--", "-D", "warnings", "-A", "clippy::missing_errors_doc",
                 "-A", "clippy::missing_panics_doc", "-A", "clippy::too_many_lines"]


def cargo(*args, capture=False):
    command = ["cargo", *args]
    print("+", *command, flush=True)
    return subprocess.run(
        command, check=True, stdout=subprocess.PIPE if capture else None,
        text=True, encoding="utf-8",
    ).stdout


def graph(*selection, major="30"):
    # Count active dependencies, not optional compatibility rows in Cargo.lock.
    tree = cargo("tree", *selection, "--prefix", "none", "--edges", "normal,build",
                 "--format", "{p}", capture=True)
    majors = set(re.findall(r"^wgpu v(\d+)\.", tree, re.MULTILINE))
    if majors != {major}:
        sys.exit(f"{selection}: expected just wgpu {major}, found {sorted(majors)}")


def main():
    os.chdir(os.environ.get("WGPU_FLEET_CHECKOUT", Path(__file__).resolve().parents[1]))
    cargo("fmt", "--all", "--check")
    metadata = json.loads(cargo("metadata", "--no-deps", "--format-version", "1", capture=True))
    members = {Path(p["manifest_path"]).parent.resolve() for p in metadata["packages"]}
    library = next(p for p in metadata["packages"] if p["name"] == "welding")
    msrv = library["rust_version"]
    for package in metadata["packages"]:
        if package["rust_version"] != msrv:
            sys.exit(f"{package['name']}: rust-version {package['rust_version']}, expected {msrv}")
        for dependency in package["dependencies"]:
            name = f"{package['name']} -> {dependency['name']}"
            if dependency.get("path") and Path(dependency["path"]).resolve() not in members:
                sys.exit(f"{name}: path dependency outside this workspace")
            if dependency["source"] not in (None, CRATES_IO) or dependency.get("registry") is not None:
                sys.exit(f"{name}: not a crates.io dependency")
            if ">=" in dependency["req"] and "<" not in dependency["req"]:
                sys.exit(f"{name}: missing upper bound in {dependency['req']}")
    resolved = json.loads(cargo("metadata", "--format-version", "1", capture=True))
    for package in resolved["packages"]:
        if package["id"] not in resolved["workspace_members"] and package["source"] != CRATES_IO:
            sys.exit(f"{package['id']}: resolved outside crates.io")
    demo = {"win32": "demo-weld-win", "darwin": "demo-weld-mac", "linux": "demo-weld-linux"}[sys.platform]
    for feature in sorted(library["features"]):
        match = re.fullmatch(r"wgpu-(\d+)", feature)
        if match:
            row = ["-p", library["name"], "--no-default-features", "--features", feature]
            graph(*row, major=match[1])
            cargo("check", *row)
            runtime = [*row, "--features", "cef-runtime,cpu-paint-fallback"]
            graph(*runtime, major=match[1])
            cargo("check", *runtime)
            cargo("clippy", "--all-targets", *runtime, *CLIPPY_POLICY)
            # The support floor promised to consumers, on every row they can pick.
            cargo(f"+{msrv}", "check", "--lib", *runtime)
            cargo("test", "--lib", *runtime)
    graph("-p", demo)
    cargo("clippy", "--all-targets", "-p", demo, *CLIPPY_POLICY)
    cargo("test", "-p", "welding", "--lib")
    cargo("build", "-p", demo)


if __name__ == "__main__":
    main()
