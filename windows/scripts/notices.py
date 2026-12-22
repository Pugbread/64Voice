"""Prints the licences of all Rust packages that end up in the program. Fails if one doesn't fit the GPL.

usage: notices.py TARGET
"""
import json
import pathlib
import re
import subprocess
import sys

# Every one of these may be combined with GPL 3.0. Of alternatives ("A OR B") one is enough.
COMPATIBLE = {"MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "GPL-3.0-only", "0BSD"}


def fits(expression):
    alternatives = re.split(r"\s+OR\s+|/", expression.replace("(", " ").replace(")", " "))
    return any(all(part.strip() in COMPATIBLE for part in a.split(" AND ")) for a in alternatives)


sys.stdout.reconfigure(encoding="utf-8", newline="\r\n")
command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", sys.argv[1]]
data = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
packages = {p["id"]: p for p in data["packages"]}
nodes = {n["id"]: n for n in data["resolve"]["nodes"]}

# Only what is linked in: no build scripts, tests or macros.
found, queue = set(), [p["id"] for p in packages.values() if p["name"] == "voice64"]
while queue:
    current = queue.pop()
    is_macro = any("proc-macro" in t["kind"] for t in packages[current]["targets"])
    if current in found or is_macro:
        continue
    found.add(current)
    for dependency in nodes[current]["deps"]:
        if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
            queue.append(dependency["pkg"])

print("64Voice contains the following Rust packages.")
texts = {}
for package in sorted((packages[i] for i in found), key=lambda p: p["name"]):
    if package["source"] is None:
        continue
    if not fits(package["license"] or ""):
        sys.exit(f"{package['name']}: check whether {package['license']!r} may be combined with the GPL")
    print(f"\n{package['name']} {package['version']}: {package['license']}")
    print(f"  {package['repository'] or 'https://crates.io/crates/' + package['name']}")
    folder = pathlib.Path(package["manifest_path"]).parent
    for file in sorted(folder.iterdir()):
        if file.is_file() and re.match(r"(licen[cs]e|copying|copyright|notice)", file.name, re.IGNORECASE):
            text = file.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
            texts.setdefault(text, []).append(f"{package['name']} ({file.name})")

for text, users in texts.items():
    print("\n" + "=" * 78 + "\n" + ", ".join(users) + "\n" + "=" * 78 + "\n\n" + text)
