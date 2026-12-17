"""after.py OUT SYSTEM PLAYERS CYCLES SECONDS: what memory is still held after everyone left, sampled until it settles, cycle after cycle.

A leak grows with each cycle; a cache or a leftover of the allocator does not."""

import json
import os
import subprocess
import sys
import time

out, name, players, cycles, seconds = (
    sys.argv[1],
    sys.argv[2],
    int(sys.argv[3]),
    int(sys.argv[4]),
    int(sys.argv[5]),
)
sys.argv = sys.argv[:1]
from drive import fill, make, ME

listener = subprocess.Popen(
    ["/b/out/bin/listener", "/b/out/media"],
    stdout=subprocess.PIPE,
    text=True,
    env=dict(os.environ, LISTENER_IP=ME, LISTENER_CERT="/b/out/certs/server.pem"),
)
listener.stdout.readline()
s = make(name)
s.start(players)
rows = []


def mark(cycle, label):
    b = s.box.look(True)
    rows.append(
        {
            "cycle": cycle,
            "at": label,
            "pss_mib": b["pss_mib"],
            "anon_mib": round(b["anon"] / 2**20, 1),
            "threads": b["threads"],
        }
    )
    print(rows[-1], flush=True)


time.sleep(40)
mark(0, "idle")
for c in range(1, cycles + 1):
    errors = fill(s, 0, players, os.environ.get("WHAT", "webm"))
    time.sleep(15)
    mark(c, f"playing, {len(errors)} errors")
    for g in range(players):
        s.leave(g)
    t = time.time()
    for n in range(0, seconds + 1, int(os.environ.get("STEP", "15"))):
        time.sleep(max(0, t + n - time.time()))
        mark(c, n)
open(out, "a").write(json.dumps({"system": name, "players": players, "rows": rows}) + "\n")
s.end()
