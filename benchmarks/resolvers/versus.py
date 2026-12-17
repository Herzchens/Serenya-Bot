"""versus.py OUT.jsonl ROUNDS SYSTEM...: source lookups side by side against the real services.

Every system gets the same question within seconds, in an order that rotates.
An address counts only if the start and the middle of its sound can be fetched."""

import json
import os
import socket
import struct
import sys
import time
import urllib.parse
import urllib.request

sys.path.insert(0, "/b/servers")
sys.argv, args = sys.argv[:1], sys.argv[1:]
from drive import Box, HOST, docker, web

out, rounds, names = args[0], int(args[1]), args[2:]

VIDEOS = [
    "dQw4w9WgXcQ",
    "9bZkp7q19f0",
    "kJQP7kiw5Fk",
    "JGwWNGJdvx8",
    "RgKAFK5djSk",
    "OPf0YbXqDm0",
    "fJ9rUzIMcZQ",
    "hTWKbfoikeg",
    "YQHsXMglC9A",
    "CevxZvSJLk8",
    "09R8_2nJtjg",
    "lp-EO5I60KA",
    "kXYiU_JCYtU",
    "pRpeEdMmmQ0",
    "e-ORhEE9VVg",
    "2Vv-BfVoq4g",
    "60ItHLz5WEA",
    "7wtfhZwyrcc",
    "hLQl3WQQoQ0",
    "gdZLi9oWNZg",
    "WMweEpGlu_U",
    "ktvTqknDobU",
    "450p7goxZqg",
    "nfWlot6h_JM",
    "bo_efYhYU2A",
    "uelHwf8o7_U",
    "y6120QOlsfU",
    "L_jWHffIx5E",
    "fRh_vgS2dFE",
    "PT2_F-1esPk",
]
QUERIES = [
    "daft punk around the world",
    "son tung mtp lac troi",
    "yoasobi idol",
    "adele hello",
    "nujabes feather",
    "kendrick lamar money trees",
    "iu eight",
    "tycho awake",
]
PLAYLIST = "https://www.youtube.com/playlist?list=PLMC9KNkIncKtPzgY-5rmhvj7fax8fdxoj"
SC = ["https://soundcloud.com/forss/flickermood", "https://soundcloud.com/forss/sets/soulhack"]


def image(n, **k):
    return {"image": f"serenya-bench-{n}", **k}


SPECS = {
    "resonare": {
        "image": "debian:bookworm-slim",
        "cmd": ["/adapter"],
        "binds": [
            f"{HOST}/out/bin/resonare:/adapter:ro",
            f"{HOST}/out/certs/public.crt:/etc/ssl/certs/ca-certificates.crt:ro",
        ],
    },
    "yt-dlp": image("yt-dlp"),
    "yt-dlp-cli": image("yt-dlp", env=["CLI=1"]),
    "newpipe": image("newpipe"),
    "youtubeexplode": image("youtubeexplode"),
    "youtube.js": image("youtube.js"),
    "kkdai": image("kkdai"),
    "lavalink": {
        "image": "ghcr.io/lavalink-devs/lavalink:4.3.0",
        "http": "bench",
        "binds": [f"{HOST}/resolvers/lavalink.yml:/opt/Lavalink/application.yml:ro"],
    },
    "nodelink": {
        "image": "ghcr.io/performanc/nodelink:3.10.0",
        "http": "youshallnotpass",
        "env": ["NODELINK_SERVER_PORT=2333"],
    },
}
SKIPS = {
    "youtubeexplode": {"sc"},
    "youtube.js": {"sc"},
    "kkdai": {"sc", "search-youtube"},
    "lavalink": {"audio"},
    "nodelink": {"audio"},
}


class System:
    def __init__(self, name):
        spec = dict(SPECS[name], network="bridge")
        self.http = spec.get("http")
        self.name = name
        if not self.http:
            spec["more"] = {"OpenStdin": True, "AttachStdin": True, "Tty": False}
        self.box = Box(name.replace(".", "-"), spec)
        self.buffer = b""
        try:
            self.connect(spec)
        except Exception:
            # Left running, it would take CPU from the others.
            self.box.end()
            raise
        self.ready_ms = (time.time() - self.box.started) * 1e3

    def connect(self, spec):
        if self.http:
            self.ip = docker("GET", f"/containers/{self.box.id}/json")["NetworkSettings"]["Networks"][
                "bridge"
            ]["IPAddress"]
            while True:
                try:
                    self.get("/v4/info", 2)
                    break
                except OSError:
                    if time.time() - self.box.started > 180 or not self.box.alive()["Running"]:
                        raise RuntimeError(self.box.log())
                    time.sleep(0.02)
        else:
            s = self.s = socket.socket(socket.AF_UNIX)
            s.connect("/var/run/docker.sock")
            s.sendall(
                f"POST /v1.44/containers/{self.box.id}/attach?stream=1&stdin=1&stdout=1&logs=1 HTTP/1.1\r\nHost: docker\r\nUpgrade: tcp\r\nConnection: Upgrade\r\n\r\n".encode()
            )
            while b"\r\n\r\n" not in self.buffer:
                self.buffer += s.recv(4096)
            self.buffer = self.buffer.split(b"\r\n\r\n", 1)[1]
            self.text = b""
            s.settimeout(90)
            self.line()

    def get(self, path, timeout=60):
        return json.load(
            web.open(
                urllib.request.Request(f"http://{self.ip}:2333{path}", headers={"Authorization": self.http}),
                timeout=timeout,
            )
        )

    def line(self):
        while b"\n" not in self.text:
            while len(self.buffer) < 8 or len(self.buffer) < 8 + struct.unpack(">I", self.buffer[4:8])[0]:
                more = self.s.recv(1 << 20)
                if not more:
                    raise RuntimeError("ended: " + self.box.log())
                self.buffer += more
            n = struct.unpack(">I", self.buffer[4:8])[0]
            if self.buffer[0] == 1:
                self.text += self.buffer[8 : 8 + n]
            self.buffer = self.buffer[8 + n :]
        a, self.text = self.text.split(b"\n", 1)
        return json.loads(a)

    def ask(self, op, arg):
        if not self.http:
            self.s.sendall(json.dumps({"op": op, "arg": arg}).encode() + b"\n")
            return self.line()
        if op == "search":
            arg = {"youtube": "ytsearch:", "soundcloud": "scsearch:"}[arg[0]] + arg[1]
        d = self.get("/v4/loadtracks?identifier=" + urllib.parse.quote(arg, safe=""))
        kind, data = d["loadType"], d.get("data")
        if kind == "track":
            return {"title": data["info"]["title"]}
        if kind in ("search", "playlist"):
            return {"n": len(data if kind == "search" else data["tracks"])}
        return {"error": json.dumps(data)[:300]}


def fetch(a):
    """Start and middle of the sound, as a player would ask for them.

    YouTube refuses the addresses of some clients (403) for the first seconds; asked again for 12 s before giving up."""
    h = {"User-Agent": "Mozilla/5.0", **(a.get("headers") or {})}
    t = time.perf_counter()
    tries = 0
    while True:
        tries += 1
        got = fetch_once(a, h, t)
        got["tries"] = tries
        if got["good"] or "403" not in got.get("fetch_error", "") or time.perf_counter() - t > 12:
            return got
        time.sleep(0.5)


def fetch_once(a, h, t):
    try:
        with web.open(
            urllib.request.Request(a["url"], headers={**h, "Range": "bytes=0-262143"}), timeout=20
        ) as r:
            r.read(1)
            first_byte = (time.perf_counter() - t) * 1e3
            first = 1 + len(r.read())
            whole = int((r.headers.get("Content-Range") or "/0").split("/")[1])
        ms = (time.perf_counter() - t) * 1e3
        middle = 0
        if whole:
            with web.open(
                urllib.request.Request(
                    a["url"], headers={**h, "Range": f"bytes={whole // 2}-{whole // 2 + 65535}"}
                ),
                timeout=20,
            ) as r:
                middle = len(r.read())
        return {
            "first": first,
            "middle": middle,
            "whole": whole,
            "fetch_ms": round(ms),
            "first_byte_ms": round(first_byte, 1),
            "good": first > 100000 and middle > 60000,
        }
    except Exception as e:
        return {"good": False, "fetch_error": repr(e)[:160]}


def write(**row):
    open(out, "a").write(json.dumps(row) + "\n")


def watch(v):
    return "https://www.youtube.com/watch?v=" + v


for r in range(int(os.environ.get("FROM", 0)), rounds):
    live = {}
    for n in names:
        try:
            s = live[n] = System(n)
            cpu = s.box.look()["cpu_s"]
            time.sleep(6)
            w = s.box.window(4)
            write(
                round=r,
                system=n,
                case="start",
                ready_ms=round(s.ready_ms, 1),
                start_cpu_s=round(cpu, 3),
                idle=w,
            )
        except Exception as e:
            write(round=r, system=n, case="start", error=repr(e)[-500:])
            print(n, "did not start", repr(e)[-300:], flush=True)
    v = [watch(VIDEOS[(r * 5 + i) % len(VIDEOS)]) for i in range(5)]
    query = QUERIES[r % len(QUERIES)]
    cases = [
        ("first-video", "video", v[0]),
        ("video", "video", v[1]),
        ("video", "video", v[2]),
        ("audio", "audio", v[3]),
        ("audio", "audio", v[4]),
        ("audio-again", "audio", v[4]),
        ("search-youtube", "search", ["youtube", query]),
        ("playlist", "playlist", PLAYLIST),
        ("sc-track", "video", SC[0]),
        ("sc-search", "search", ["soundcloud", query]),
        ("sc-set", "playlist", SC[1]),
    ]
    for k, (case, op, arg) in enumerate(cases):
        order = names[(r + k) % len(names) :] + names[: (r + k) % len(names)]
        for n in order:
            if n not in live or any(case.startswith(x) for x in SKIPS.get(n, ())):
                continue
            s = live[n]
            lost, cpu_ms, t = False, None, time.perf_counter()
            try:
                a, t = s.box.look(), time.perf_counter()
                answer = s.ask(op, arg)
                ms = (time.perf_counter() - t) * 1e3
                cpu_ms = round((s.box.look()["cpu_s"] - a["cpu_s"]) * 1e3, 1)
            except Exception as e:
                ms, answer = (time.perf_counter() - t) * 1e3, {"error": repr(e)[-300:]}
                # An adapter's late answer would be taken for the next one.
                lost = not s.http or not s.box.alive()["Running"]
            good = "error" not in answer and answer.get("n", 1) > 0
            row = dict(
                round=r,
                system=n,
                case=case,
                arg=arg,
                ms=round(ms, 1),
                cpu_ms=cpu_ms,
                good=good,
                title=answer.get("title"),
                n=answer.get("n"),
                error=answer.get("error"),
            )
            if op == "audio" and good:
                got = fetch(answer)
                row.update(got)
                row["good"] = got["good"]
            write(**row)
            if lost:
                s.box.end()
                del live[n]
                try:
                    live[n] = System(n)
                except Exception as e:
                    print(n, "did not start again", repr(e)[-300:], flush=True)
            time.sleep(0.5)
    for n, s in live.items():
        try:
            write(round=r, system=n, case="end", after=s.box.window(3))
        except Exception as e:
            write(round=r, system=n, case="end", error=repr(e)[-300:])
        s.box.end()
    print("round", r, "done", flush=True)
print("VERSUS-DONE", flush=True)
