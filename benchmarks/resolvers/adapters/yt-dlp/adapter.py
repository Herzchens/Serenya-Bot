"""yt-dlp kept in memory, or with CLI=1 as a new process per question, which is how most bots use it."""

import json
import os
import subprocess
import sys
import yt_dlp

CLI = os.environ.get("CLI")
OPTS = {"quiet": True, "no_warnings": True, "format": "bestaudio/best", "noplaylist": True}
FLAT = {**OPTS, "extract_flat": "in_playlist", "noplaylist": False}
y, flat = yt_dlp.YoutubeDL(OPTS), yt_dlp.YoutubeDL(FLAT)


def ask(op, arg):
    many = op in ("search", "playlist")
    if op == "search":
        arg = {"youtube": "ytsearch10:", "soundcloud": "scsearch10:"}[arg[0]] + arg[1]
    if CLI:
        cmd = [
            "yt-dlp",
            "-q",
            "--no-warnings",
            "-J",
            "-f",
            "bestaudio/best",
            *(["--flat-playlist"] if many else ["--no-playlist"]),
            arg,
        ]
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.returncode:
            raise RuntimeError(r.stderr[-300:])
        d = json.loads(r.stdout)
    else:
        d = (flat if many else y).extract_info(arg, download=False)
    if many:
        return {"n": len(list(d["entries"]))}
    f = d if d.get("url") else (d.get("requested_downloads") or d["formats"])[-1]
    return {
        "title": d["title"],
        **({"url": f["url"], "headers": f.get("http_headers", {})} if op == "audio" else {}),
    }


print(json.dumps({"ready": yt_dlp.version.__version__}), flush=True)
for line in sys.stdin:
    q = json.loads(line)
    try:
        a = ask(q["op"], q["arg"])
    except Exception as e:
        a = {"error": str(e)[-300:]}
    print(json.dumps(a), flush=True)
