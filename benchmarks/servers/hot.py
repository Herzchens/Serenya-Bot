"""hot.py OUT: which functions of Serenya run while it is idle, passes Opus through and re-encodes MP3.

The kernel tells which pages of the program were touched, and the symbols which functions lie on them. Needs a
Serenya built with its symbols. The hashes in the names change with every version of a dependency, so each becomes a *."""

import bisect
import json
import os
import re
import struct
import subprocess
import sys
import time

out = sys.argv[1]
sys.argv = sys.argv[:1]
from drive import make, ME

PAGE = 4096
FAULTS = "/sys/kernel/debug/fault_around_bytes"


def functions():
    listed = subprocess.run(
        ["nm", "-S", "--defined-only", "/b/out/bin/serenya"], capture_output=True, text=True, check=True
    )
    rows = (line.split(None, 3) for line in listed.stdout.splitlines())
    found = sorted({(int(r[0], 16), int(r[1], 16), r[3]) for r in rows if len(r) == 4 and r[2] in "tTwW"})
    if not found:
        sys.exit("Serenya was built without symbols: use `bench.py hot`")
    return found


def touched(pid):
    """The addresses, as in the file, of the pages with code that this process has used."""
    parts = []
    with open(f"/proc/{pid}/maps") as maps:
        for line in maps:
            span, permissions, _, _, _, *path = line.split()
            if path and path[0].endswith("/serenya"):
                parts.append((*(int(x, 16) for x in span.split("-")), permissions))
    base = min(start for start, _, _ in parts)
    pages = set()
    with open(f"/proc/{pid}/pagemap", "rb", buffering=0) as table:
        for start, end, permissions in parts:
            if "x" not in permissions:
                continue
            entries = os.pread(table.fileno(), (end - start) // PAGE * 8, start // PAGE * 8)
            for i, (entry,) in enumerate(struct.iter_unpack("<Q", entries)):
                if entry >> 63:
                    pages.add(start - base + i * PAGE)
    return pages


def on(pages, table):
    starts, names = [f[0] for f in table], set()
    for page in pages:
        i = max(0, bisect.bisect_right(starts, page) - 1)
        while i < len(table) and table[i][0] < page + PAGE:
            address, size, name = table[i]
            if size and address + size > page:
                names.add(name)
            i += 1
    return names


def pattern(name):
    name = re.sub(r"\.llvm\.\d+$", "*", name)
    if name.startswith("_R"):
        name = re.sub(r"Cs[0-9A-Za-z]+_", "Cs*_", name)
        name = re.sub(r"(?<=[A-Z_])B[0-9A-Za-z]*_", "B*_", name)
    return name


def run(kind, players):
    server = make("serenya")
    try:
        server.start(max(players, 1))
        time.sleep(3)
        pid = max(server.box.pids())
        for guild in range(players):
            server.play(guild, kind)
            time.sleep(0.1)
        # Serenya gives its code back every 30 seconds. After that, what is
        # there has run since, and what only the start needed is gone.
        time.sleep(35)
        pages = set()
        for _ in range(64):
            pages |= touched(pid)
            time.sleep(1)
        return pages
    finally:
        server.end()


table = functions()
listener = subprocess.Popen(
    ["/b/out/bin/listener", "/b/out/media"],
    stdout=subprocess.PIPE,
    text=True,
    env=dict(os.environ, LISTENER_IP=ME, LISTENER_CERT="/b/out/certs/server.pem"),
)
listener.stdout.readline()
if not os.path.exists(FAULTS):
    subprocess.run(["mount", "-t", "debugfs", "none", "/sys/kernel/debug"], check=True)
with open(FAULTS) as setting:
    usual = setting.read().strip()
found = set()
try:
    # One page for each fault, or the neighbours of what runs count too.
    with open(FAULTS, "w") as setting:
        setting.write(str(PAGE))
    for kind, players in (("webm", 0), ("webm", 10), ("mp3", 10)):
        pages = run(kind, players)
        found |= on(pages, table)
        print(json.dumps({"music": kind, "players": players, "code_kib": len(pages) * PAGE // 1024}), flush=True)
finally:
    with open(FAULTS, "w") as setting:
        setting.write(usual)
    listener.kill()
names = sorted({pattern(name) for name in found})
with open(out, "w", newline="\n") as file:
    file.writelines(name + "\n" for name in names)
print(len(names), "functions in", out)
