"""Optional Coursier 2.1.27 comparison. The Rust test owns the local repository."""

import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.parse import urlsplit


repo, destination, *roots = sys.argv[1:]
cache = Path(destination)
report = cache / "dependencies.json"
mirrors = cache / "empty-mirrors.properties"
mirrors.touch()
env = {k: v for k, v in os.environ.items() if not k.startswith("COURSIER_")}
env.pop("JAVA_VERSION", None)
env["COURSIER_MIRRORS"] = str(mirrors)
command = [
    "cs", "fetch", "--no-default", "--repository", repo,
    "--cache", str(cache), "--classpath", "--json-output-file", str(report),
    *roots,
]
classpath = subprocess.check_output(command, env=env, text=True).strip()
data = json.loads(report.read_text())


def coordinate(value):
    group, name, version = value.split(":")
    if group != "org":
        raise ValueError(f"unexpected group {group}")
    return f"{name}:{version}"


authority = urlsplit(repo).netloc.replace(":", "%3A")
for path in classpath.split(os.pathsep):
    relative = Path(path).resolve().relative_to(cache.resolve()).as_posix()
    print(relative.replace(authority, "127.0.0.1%3APORT", 1))
nodes = data["dependencies"]
for selected in sorted(coordinate(node["coord"]) for node in nodes):
    print(selected)
edges = (
    f'{coordinate(node["coord"])}>{coordinate(child)}'
    for node in nodes
    for child in node["directDependencies"]
)
for edge in sorted(edges):
    print(edge)
