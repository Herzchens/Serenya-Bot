"""check.py SITE: the built site has no broken internal links, no em dash, and data files that match the manifest."""

import hashlib
import json
import pathlib
import re
import sys

site = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".")
dist, base = site / "dist", "/Serenya-Bot/"
bad, pages = [], sorted(dist.rglob("*.html"))
text = {p: p.read_text(encoding="utf-8") for p in pages}
ids = {p: set(re.findall(r'\sid="([^"]+)"', t)) for p, t in text.items()}
links = 0
for page, html in text.items():
    if len(ids[page]) != len(re.findall(r'\sid="([^"]+)"', html)):
        bad.append(f"{page}: an id is used twice")
    for href in re.findall(r'\s(?:href|src)="([^"]+)"', html):
        if re.match(r"(https?:|data:)", href):
            continue
        links += 1
        path, _, anchor = href.partition("#")
        if path and not path.startswith(base):
            bad.append(f"{page}: {href} is outside {base}")
            continue
        target = dist / path[len(base) :] if path else page
        if target.is_dir():
            target /= "index.html"
        if not target.is_file():
            bad.append(f"{page}: {href} does not exist")
        elif anchor and anchor not in ids[target]:
            bad.append(f"{page}: {href} has no such anchor")
for p in dist.rglob("*"):
    if p.suffix in {".html", ".md", ".json", ".csv", ".txt", ".css"} and "\u2014" in p.read_text(encoding="utf-8"):
        bad.append(f"{p}: em dash")
manifest = json.loads((dist / "data/manifest.json").read_text(encoding="utf-8"))
for f in (f for s in manifest["snapshots"] for f in s["files"]):
    if hashlib.sha256((dist / f["path"]).read_bytes()).hexdigest() != f["sha256"]:
        bad.append(f"{f['path']}: checksum differs")
print(len(pages), "pages,", links, "internal links,", len(bad), "problems")
print(*bad, sep="\n")
sys.exit(bool(bad) or not pages)
