#!/usr/bin/env python3
"""Check that `workspace_graph` in ci.yml, which picks the tests of a pull request, matches Cargo."""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "ci.yml"


def ci_graph(text):
    found = re.findall(r"^ *workspace_graph=\x27(\{.*?\})\x27$", text, re.DOTALL | re.MULTILINE)
    if len(found) != 1:
        raise ValueError(f"found {len(found)} workspace_graph assignments, expected 1")
    return {
        name: {"paths": set(crate["paths"]), "deps": set(crate["deps"])}
        for name, crate in json.loads(found[0]).items()
    }


def cargo_graph():
    command = ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]
    output = subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout
    packages = json.loads(output)["packages"]
    dirs = {Path(p["manifest_path"]).resolve().parent: p["name"] for p in packages}
    graph = {}
    for package in packages:
        crate_dir = Path(package["manifest_path"]).resolve().parent
        paths = {crate_dir}
        for target in package["targets"]:
            source_dir = Path(target["src_path"]).resolve().parent
            if not source_dir.is_relative_to(crate_dir):
                paths.add(source_dir)
        deps = {
            dirs[Path(dep["path"]).resolve()]
            for dep in package["dependencies"]
            if dep.get("path") and Path(dep["path"]).resolve() in dirs
        }
        graph[package["name"]] = {
            "paths": {f"{path.relative_to(ROOT).as_posix()}/" for path in paths},
            "deps": deps,
        }
    return graph


def compare(ci, cargo):
    errors = []
    for name in sorted(cargo.keys() - ci.keys()):
        errors.append(f"+ {name}: in the workspace, missing from workspace_graph")
    for name in sorted(ci.keys() - cargo.keys()):
        errors.append(f"- {name}: in workspace_graph, not in the workspace")
    for name in sorted(ci.keys() & cargo.keys()):
        for field in ("paths", "deps"):
            for value in sorted(cargo[name][field] - ci[name][field]):
                errors.append(f"+ {name}.{field}: {value!r} is missing from workspace_graph")
            for value in sorted(ci[name][field] - cargo[name][field]):
                errors.append(f"- {name}.{field}: {value!r} is not in cargo metadata")
    return errors


def main():
    try:
        ci = ci_graph(WORKFLOW.read_text(encoding="utf-8"))
    except (ValueError, KeyError, TypeError, AttributeError) as e:
        print(f"check_ci_scope: {WORKFLOW.relative_to(ROOT)}: cannot read workspace_graph: {e!r}", file=sys.stderr)
        return 1
    errors = compare(ci, cargo_graph())
    if errors:
        for e in errors:
            print(f"check_ci_scope: {e}", file=sys.stderr)
        return 1
    print(f"check_ci_scope: workspace_graph matches cargo metadata for {len(ci)} crates")
    return 0


if __name__ == "__main__":
    sys.exit(main())
