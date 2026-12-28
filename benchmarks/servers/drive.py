"""drive.py OUT.jsonl ROUND SYSTEM...: music servers and bots under one measuring stick.

Started by bench.py (servers, bots).

Runs in a privileged container with the host's pid and cgroup namespaces on an
isolated network. The system under test gets vCPU 0 and 1 and is seen from
outside only: its cgroup, /proc of all its processes, and the packets that
reach the listener. Nothing is installed in it and no helper runs inside."""

import asyncio
import concurrent.futures
import contextlib
import http.client
import json
import os
import socket
import subprocess
import sys
import threading
import time
import types
import urllib.parse
import urllib.request

ME, NAME = "11.11.11.2", "voice.bench.test"
GB = 100_000_000_000_000_000
HOST = os.environ["BENCH_HOST"]  # this folder as Docker on the host sees it
HZ = os.sysconf("SC_CLK_TCK")
MEDIA = f"http://{ME}:8094/"


def q(v, p):
    return sorted(v)[min(len(v) - 1, round((len(v) - 1) * p))]


def dist(v):
    return {
        "n": len(v),
        **(
            {k: round(q(v, p), 2) for k, p in (("p50", 0.5), ("p95", 0.95), ("p99", 0.99), ("max", 1))}
            if v
            else {}
        ),
    }


class Docker(http.client.HTTPConnection):
    def __init__(self):
        super().__init__("docker", timeout=120)

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect("/var/run/docker.sock")


def docker(method, path, body=None, ok=(200, 201, 204, 304, 404, 409)):
    c = Docker()
    c.request(
        method,
        "/v1.44" + path,
        json.dumps(body) if body is not None else None,
        {"Content-Type": "application/json"},
    )
    r = c.getresponse()
    data = r.read()
    c.close()
    if r.status not in ok:
        raise RuntimeError(f"{method} {path}: {r.status} {data[:300]}")
    return json.loads(data) if data[:1] in b"{[" and data else None


# Opens http and https only, whatever an address says.
web = urllib.request.OpenerDirector()
for handler in ("HTTP", "HTTPS", "HTTPRedirect", "HTTPDefaultError"):
    web.add_handler(getattr(urllib.request, handler + "Handler")())
web.add_handler(urllib.request.HTTPErrorProcessor())


def listener(path):
    return json.load(web.open(f"http://127.0.0.1:8095{path}", timeout=60))


def due(window):
    """Packets one player owes: whole ones only. A window of 15.0007 s has room for 750 and not for 750.04."""
    return int(window["window_s"] * 50 + 1e-6)


def music(window):
    """Packets with music in them. Silence sent in place of missing music is not."""
    t = window["totals"]
    return t.get("received", 0) - t.get("silence", 0) - t.get("undecryptable", 0)


class Box:
    """One container and everything it uses."""

    def __init__(self, name, spec, cpus=2.0, memory=8 << 30):
        docker("DELETE", f"/containers/serenya-bench-{name}?force=1")
        time.sleep(0.3)
        network = spec.get("network", "serenya-bench")
        host = {
            "NetworkMode": network,
            "CpusetCpus": "0,1",
            "NanoCpus": int(cpus * 1e9),
            "Memory": memory,
            "MemorySwap": memory,
            "Binds": spec.get("binds", []),
            "ExtraHosts": [
                f"{h}:{ME}" if "=" not in h else h.replace("=", ":") for h in [NAME, *spec.get("hosts", [])]
            ]
            if network == "serenya-bench"
            else [],
            "Ulimits": [{"Name": "nofile", "Soft": 65536, "Hard": 65536}],
        }
        body = {
            "Image": spec["image"],
            "Env": spec.get("env", []),
            "HostConfig": host,
            **spec.get("more", {}),
        }
        if network == "serenya-bench":
            body["NetworkingConfig"] = {
                "EndpointsConfig": {"serenya-bench": {"IPAMConfig": {"IPv4Address": "11.11.11.10"}}}
            }
        for k in ("cmd", "entrypoint", "user", "workdir"):
            if k in spec:
                body[
                    {"cmd": "Cmd", "entrypoint": "Entrypoint", "user": "User", "workdir": "WorkingDir"}[k]
                ] = spec[k]
        self.id = docker("POST", f"/containers/create?name=serenya-bench-{name}", body, ok=(201,))["Id"]
        self.created = time.time()
        docker("POST", f"/containers/{self.id}/start", ok=(204,))
        self.pid = docker("GET", f"/containers/{self.id}/json")["State"]["Pid"]
        try:
            self.cg = "/sys/fs/cgroup" + open(f"/proc/{self.pid}/cgroup").read().strip().split("::")[1]
        except OSError:
            raise RuntimeError("ended at once: " + self.log())
        # What counts as the start is the first process, not Docker's own work.
        up = float(open("/proc/uptime").read().split()[0])
        began = int(open(f"/proc/{self.pid}/stat").read().rsplit(")", 1)[1].split()[19]) / HZ
        self.started = time.time() - (up - began)

    def alive(self):
        return docker("GET", f"/containers/{self.id}/json")["State"]

    def log(self):
        c = Docker()
        c.request("GET", f"/v1.44/containers/{self.id}/logs?stdout=1&stderr=1&tail=40")
        return c.getresponse().read().decode("utf-8", "replace")[-3000:]

    def pids(self):
        out = []
        for d, _, files in os.walk(self.cg):
            if "cgroup.procs" in files:
                out += [int(x) for x in open(d + "/cgroup.procs").read().split()]
        return out

    def look(self, deep=False):
        def read(f):
            return open(f"{self.cg}/{f}").read()

        def stat(f):
            return dict(line.split() for line in read(f).splitlines())

        cpu, mem = stat("cpu.stat"), stat("memory.stat")
        out = {
            "t": time.monotonic(),
            "cpu_s": int(cpu["usage_usec"]) / 1e6,
            "throttled_s": int(cpu.get("throttled_usec", 0)) / 1e6,
            "mem": int(read("memory.current")),
            "anon": int(mem["anon"]),
            "file": int(mem["file"]),
            "kernel": int(mem.get("kernel", 0)),
            "sock": int(mem.get("sock", 0)),
        }
        with contextlib.suppress(OSError):
            out["peak"] = int(read("memory.peak"))
        io = [dict(x.split("=") for x in line.split()[1:]) for line in read("io.stat").splitlines()]
        out["read"], out["written"] = (sum(int(d.get(k, 0)) for d in io) for k in ("rbytes", "wbytes"))
        wake = threads = faults = pss = rss = 0
        pids = self.pids()
        for p in pids:
            with contextlib.suppress(OSError):
                f = open(f"/proc/{p}/stat").read().rsplit(")", 1)[1].split()
                faults += int(f[7])
                for t in os.listdir(f"/proc/{p}/task"):
                    threads += 1
                    # A thread may end between the listing and the reading; the process is still there.
                    with contextlib.suppress(OSError):
                        for line in open(f"/proc/{p}/task/{t}/status"):
                            if line.startswith("voluntary"):
                                wake += int(line.split()[1])
                if deep:
                    r = {
                        line.split(":")[0]: int(line.split()[1])
                        for line in open(f"/proc/{p}/smaps_rollup")
                        if line.startswith(("Rss", "Pss:"))
                    }
                    pss += r["Pss"]
                    rss += r["Rss"]
        out.update(wake=wake, threads=threads, faults=faults, processes=len(pids))
        if deep:
            out.update(pss_mib=round(pss / 1024, 1), rss_mib=round(rss / 1024, 1))
        return out

    def window(self, seconds, heard=False):
        a = self.look()
        if heard:
            listener("/begin")
        time.sleep(seconds)
        z = listener("/end") if heard else None
        b = self.look(True)
        s = b["t"] - a["t"]
        out = {
            "cores": round((b["cpu_s"] - a["cpu_s"]) / s, 4),
            "wakeups_s": round((b["wake"] - a["wake"]) / s),
            "faults_s": round((b["faults"] - a["faults"]) / s),
            "read_kib_s": round((b["read"] - a["read"]) / s / 1024, 1),
            "written_kib_s": round((b["written"] - a["written"]) / s / 1024, 1),
            "throttled": round((b["throttled_s"] - a["throttled_s"]) / s, 3),
            **{k: b[k] for k in ("pss_mib", "rss_mib", "threads", "processes")},
            **{k + "_mib": round(b.get(k, 0) / 2**20, 1) for k in ("anon", "mem", "peak", "sock", "kernel")},
        }
        if z:
            z.pop("each")
            out["listener"] = z
            out["delivered"] = round(music(z) / max(1, z["expected"]), 5)
        return out

    def end(self):
        docker("POST", f"/containers/{self.id}/stop?t=5")
        docker("DELETE", f"/containers/{self.id}?force=1")


class Lavalink:
    """Anything that speaks Lavalink v4. The Discord side of a join is not part of these servers."""

    SOURCE = {"webm": "one.webm", "second": "two.webm", "mp3": "one.mp3"}

    def __init__(self, name):
        self.name, self.spec, self.password = name, SERVERS[name], SERVERS[name]["password"]
        self.turn, self.free = threading.Semaphore(16), []
        self.events = []
        self.codes = {}
        self.resets = 0

    def call(self, *a, **k):
        # Sixteen connections, kept and shared: NodeLink resets what one address opens beyond about two dozen.
        with self.turn:
            return self.ask(self.free.pop() if self.free else types.SimpleNamespace(), *a, **k)

    def ask(self, local, method, path, body=None, timeout=20):
        # NodeLink resets some fresh connections; a client tries again, and so does this one. Counted as "resets".
        for left in range(7, -1, -1):
            c = getattr(local, "c", None)
            if c is None:
                c = local.c = http.client.HTTPConnection("11.11.11.10", 2333, timeout=timeout)
                c.connect()
                c.sock.setsockopt(6, 1, 1)
            try:
                c.request(
                    method,
                    path,
                    json.dumps(body) if body is not None else None,
                    {"Authorization": self.password, "Content-Type": "application/json"},
                )
                r = c.getresponse()
                data = r.read()
                break
            except (http.client.RemoteDisconnected, BrokenPipeError, ConnectionResetError):
                local.c = None
                self.resets += 1
                if not left:
                    raise
                time.sleep(0.02)
            except Exception:
                local.c = None
                raise
        self.free.append(local)
        return r.status, (json.loads(data) if data[:1] in (b"{", b"[") else data.decode("utf-8", "replace"))

    def start(self, guilds, **limits):
        self.turn, self.free = threading.Semaphore(16), []
        self.box = Box(self.name, self.spec, **limits)
        while True:
            with contextlib.suppress(OSError, RuntimeError, http.client.HTTPException):
                # Ready is when a link can be opened; NodeLink answers /v4/info long before.
                self.load(MEDIA + "one.mp3?ready", 2)
                break
            if time.time() - self.box.started > 180 or not self.box.alive()["Running"]:
                raise RuntimeError("not ready: " + self.box.log())
            time.sleep(0.02)
        ready = (time.time() - self.box.started) * 1e3
        self.session = None
        threading.Thread(target=lambda: asyncio.run(self.listen()), daemon=True).start()
        end = time.monotonic() + 20
        while not self.session:
            if time.monotonic() > end:
                raise RuntimeError("no session")
            time.sleep(0.01)
        return ready

    async def listen(self):
        import websockets

        async with websockets.connect(
            "ws://11.11.11.10:2333/v4/websocket",
            extra_headers={"Authorization": self.password, "User-Id": str(GB + 1), "Client-Name": "bench/1"},
            max_size=None,
        ) as ws:
            with contextlib.suppress(Exception):
                async for m in ws:
                    m = json.loads(m)
                    if m["op"] == "ready":
                        self.session = m["sessionId"]
                    if m["op"] == "event":
                        self.events.append((time.time_ns(), m["type"], m.get("guildId"), json.dumps(m)[:300]))

    def load(self, url, timeout=20):
        status, d = self.call(
            "GET", "/v4/loadtracks?identifier=" + urllib.parse.quote(url, safe=""), timeout=timeout
        )
        if status != 200 or not isinstance(d, dict) or d.get("loadType") != "track":
            raise RuntimeError(f"{url}: {json.dumps(d)[:300]}")
        return d["data"]["encoded"]

    def patch(self, g, body):
        t = time.time_ns()
        status, d = self.call("PATCH", f"/v4/sessions/{self.session}/players/{GB + g}?noReplace=false", body)
        if status not in (200, 201, 204):
            raise RuntimeError(f"{status} {json.dumps(d)[:300]}")
        return t, time.time_ns()

    def guild(self, g):
        return GB + g

    def play(self, g, what, fresh=True):
        """As a client does it: look the link up, then play the code it got."""
        t = time.time_ns()
        url = MEDIA + self.SOURCE.get(what, what)
        code = self.load(url + ("&" if "?" in url else "?") + f"g={g}")
        body = {"track": {"encoded": code}}
        if fresh:
            body["voice"] = {
                "token": "t",
                "endpoint": NAME + ":8096",
                "sessionId": "s",
                "channelId": str(GB + 5),
            }
        return t, self.patch(g, body)[1]

    def queue(self, g):
        self.codes[g] = self.load(f"{MEDIA}{self.SOURCE['second']}?g={g}")

    def skip(self, g):
        return self.patch(g, {"track": {"encoded": self.codes[g]}})

    def seek(self, g):
        return self.patch(g, {"position": 60_000 + 1000 * (g % 7)})

    def pause(self, g):
        return self.patch(g, {"paused": True})

    def resume(self, g):
        return self.patch(g, {"paused": False})

    def filter(self, g):
        return self.patch(
            g,
            {
                "filters": {
                    "equalizer": [
                        {"band": b, "gain": v} for b, v in enumerate((0.2, 0.15, 0.1, 0.05, 0, -0.05))
                    ]
                }
            },
        )

    def unfilter(self, g):
        return self.patch(g, {"filters": {}})

    def stop(self, g):
        return self.patch(g, {"track": {"encoded": None}})

    def leave(self, g):
        s, _ = self.call("DELETE", f"/v4/sessions/{self.session}/players/{GB + g}")

    def end(self):
        self.box.end()


class Serenya:
    """The whole bot, through slash commands from a stand-in Discord. Joining voice is included."""

    SOURCE = {"webm": "one.weba", "second": "two.weba", "mp3": "one.mp3"}

    def __init__(self, name):
        self.name, self.spec, self.events = name, SERVERS[name], []

    def ctl(self, path, **a):
        return json.load(
            web.open(
                urllib.request.Request(
                    f"http://{ME}:8190/_ctl/{path}?{urllib.parse.urlencode(a)}", method="POST"
                ),
                timeout=60,
            )
        )

    def start(self, guilds, **limits):
        self.fake = subprocess.Popen(
            [sys.executable, "/b/servers/fake_discord.py"],
            stdout=subprocess.DEVNULL,
            env=dict(
                os.environ, FAKE_GUILDS=str(guilds), FAKE_REST_PORT="8190", FAKE_HOST=ME, **self.facade()
            ),
        )
        time.sleep(1.5)
        self.box = Box(self.name, self.spec, **limits)
        while True:
            ev = self.ctl("events")["events"]
            at = self.ready(ev)
            if at:
                break
            if time.time() - self.box.started > 120 or not self.box.alive()["Running"]:
                raise RuntimeError("not ready: " + self.box.log())
            time.sleep(0.05)
        if self.name == "red":
            time.sleep(60)  # it has used up what its library may send Discord in a minute
        return at / 1e6 - self.box.started * 1e3

    def facade(self):
        return {"FAKE_VOICE": f"{ME}:8092"}

    def ready(self, ev):
        put = [e["ns"] for e in ev if e["kind"] == "rest" and e["path"].endswith("/commands")]
        sent = [e["ns"] for e in ev if e["kind"] == "guilds_sent"]
        return max(put[0], sent[0]) if put and sent else None

    def guild(self, g):
        return 2000 + g

    def command(self, g, name, options=(), **a):
        i = self.ctl(
            "play" if name == "play" else "command",
            guild=g,
            name=name,
            **(a if name == "play" else {"opts": json.dumps(list(options))}),
        )["id"]
        end = time.monotonic() + 10
        while time.monotonic() < end:
            r = self.ctl("answer", id=i)
            if r.get("ack"):
                return r["sent"], r["ack"]
            time.sleep(0.01)
        raise RuntimeError(f"{name}: no answer")

    def play(self, g, what, fresh=True):
        return self.command(g, "play", query=MEDIA + self.SOURCE.get(what, what))

    def queue(self, g):
        self.command(g, "play", query=MEDIA + self.SOURCE["second"])

    def skip(self, g):
        return self.command(g, "skip")

    def seek(self, g):
        return self.command(
            g,
            "seek",
            [
                {"name": "amount", "type": 4, "value": 60 + g % 7},
                {"name": "unit", "type": 3, "value": "second"},
            ],
        )

    def pause(self, g):
        return self.command(g, "pause")

    def resume(self, g):
        return self.command(g, "resume")

    def bass(self, g, mode):
        return self.command(
            g,
            "filter",
            [
                {
                    "name": "enhanced",
                    "type": 1,
                    "options": [
                        {"name": "effect", "type": 3, "value": "bassboost"},
                        {"name": "mode", "type": 3, "value": mode},
                    ],
                }
            ],
        )

    def filter(self, g):
        return self.bass(g, "on")

    def unfilter(self, g):
        return self.bass(g, "off")

    def stop(self, g):
        return self.command(g, "stop")

    def leave(self, g):
        self.command(g, "leave")

    def end(self):
        self.fake.kill()
        self.fake.wait()
        self.box.end()


class Foreign(Serenya):
    """Another whole bot, unchanged. It finds the stand-in under Discord's own names, through a test CA."""

    SOURCE = {"webm": "one-plain.webm", "second": "two-plain.webm", "mp3": "one.mp3"}
    # What each bot calls the command; None: it has none.
    WORDS = {
        "red": {
            "play": "!play {}",
            "queue": "!play {}",
            "skip": "!skip",
            "seek": "!seek {}",
            "pause": "!pause",
            "resume": "!pause",
            "filter": "!eq set 3 0.5",
            "unfilter": "!eq reset",
            "stop": "!stop",
            "leave": "!disconnect",
        },
        "musicbot": {
            "play": "!play {}",
            "queue": "!play {}",
            "skip": "!skip force",
            "seek": "!seek {}",
            "pause": "!pause",
            "resume": "!resume",
            "filter": None,
            "unfilter": None,
            "stop": None,
            "leave": "!disconnect",
        },
        "muse": {},
    }

    def facade(self):
        # A second address on the same card: SIOCSIFADDR, SIOCSIFNETMASK.
        import fcntl
        import socket
        import struct

        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            for card, call, ip in (
                (b"eth0:1", 0x8916, "11.11.11.3"),
                (b"eth0:1", 0x891C, "255.255.255.0"),
                (b"eth0:2", 0x8916, "11.11.11.4"),
                (b"eth0:2", 0x891C, "255.255.255.0"),
            ):
                fcntl.ioctl(
                    s, call, struct.pack("16sH2s4s8s", card, socket.AF_INET, b"", socket.inet_aton(ip), b"")
                )
        return {
            "FAKE_TLS": "/b/out/certs/server.pem",
            "FAKE_VOICE_IP": "11.11.11.3",
            "FAKE_GATEWAY_IP": "11.11.11.4",
            "FAKE_VOICE": "bench1.discord.media:443",
        }

    def ready(self, ev):
        """Ready is when the bot answers a command; asked once its gateway session is up."""
        sent = [e["ns"] for e in ev if e["kind"] == "guilds_sent"]
        if not sent:
            return None
        if self.name == "muse":
            put = [e["ns"] for e in ev if e["kind"] == "rest" and e["path"].endswith("/commands")]
            return max(put[0], sent[0]) if put and self.calm(ev) else None
        if self.name == "red":
            # It answers long before its Lavalink is up; ready is when it joins a channel to play.
            join = [e["ns"] for e in ev if e["kind"] == "voice_op4"]
            if join:
                time.sleep(2)
                self.say(49, "leave")
                time.sleep(1)
                return join[0]
            if time.time() - self.asked > 0.5:
                self.asked = time.time()
                self.ctl("message", guild=49, text=f"!play {MEDIA}one-plain.webm?g=49")
            return None
        i = self.ctl("message", guild=49, text=self.PROBE.get(self.name, "!help"))["id"]
        end = time.monotonic() + 1
        while time.monotonic() < end:
            r = self.ctl("said", id=i, guild=49)
            if r["ack"]:
                return r["ack"]
            time.sleep(0.02)

    asked = 0
    PROBE = {"musicbot": "!help"}

    def calm(self, ev):
        return time.time_ns() - max(e["ns"] for e in ev) > 5e8

    def say(self, g, name, *a):
        word = self.WORDS[self.name][name]
        if word is None:
            raise RuntimeError("not supported")
        i = self.ctl("message", guild=g, text=word.format(*a))["id"]
        wait = 2 if name == "leave" else 15
        end = time.monotonic() + wait
        r = {}
        while time.monotonic() < end:
            r = self.ctl("said", id=i, guild=g)
            if r["ack"]:
                return r["sent"], r["ack"]
            time.sleep(0.01)
        if not r.get("sent"):
            raise RuntimeError("no answer")
        return r["sent"], r["sent"] + int(wait * 1e9)

    def play(self, g, what, fresh=True):
        url = MEDIA + self.SOURCE.get(what, what) + f"?g={g}"
        return self.command(g, "play", query=url) if self.name == "muse" else self.say(g, "play", url)

    def queue(self, g):
        self.play(g, "second")

    def seek(self, g):
        s = 60 + g % 7
        return (
            self.command(g, "seek", [{"name": "time", "type": 3, "value": str(s)}])
            if self.name == "muse"
            else self.say(g, "seek", s if self.name == "musicbot" else 60)
        )

    def act(self, g, name):
        return (
            self.command(g, {"leave": "disconnect"}.get(name, name))
            if self.name == "muse"
            else self.say(g, name)
        )

    def skip(self, g):
        return self.act(g, "skip")

    def pause(self, g):
        return self.act(g, "pause")

    def resume(self, g):
        return self.act(g, "resume")

    def filter(self, g):
        if self.name == "muse":
            raise RuntimeError("not supported")
        return self.act(g, "filter")

    def unfilter(self, g):
        if self.name == "red":
            self.act(g, "unfilter")

    def stop(self, g):
        return self.act(g, "stop")

    def leave(self, g):
        self.act(g, "leave")


CERTS = f"{HOST}/out/certs"
SERVERS = {
    "serenya": {
        "image": "serenya-bench",
        "cmd": ["/serenya", "run", "--config", "/bot.yml"],
        "workdir": "/run",
        "binds": [f"{HOST}/out/bin/serenya:/serenya:ro", f"{HOST}/serenya/bot.yml:/bot.yml:ro"],
        "env": [
            f"SERENYA_MEASURE_DISCORD=http://{ME}:8190",
            "SONGBIRD_MEASURE_PLAIN_WS=1",
            "SERENYA_MEASURE_ALLOW_PRIVATE=1",
            "NO_COLOR=1",
        ],
    },
    "lavalink": {
        "image": "ghcr.io/lavalink-devs/lavalink:4.3.0",
        "password": "bench",
        "env": [
            "JAVA_TOOL_OPTIONS=-Djavax.net.ssl.trustStore=/trust.jks -Djavax.net.ssl.trustStorePassword=changeit"
        ],
        "binds": [
            f"{HOST}/servers/lavalink.yml:/opt/Lavalink/application.yml:ro",
            f"{CERTS}/trust.jks:/trust.jks:ro",
        ],
    },
    "nodelink": {
        "image": "ghcr.io/performanc/nodelink:3.10.0",
        "password": "youshallnotpass",
        "entrypoint": ["sh", "-c"],
        "env": ["NODELINK_SERVER_PORT=2333", "NODE_EXTRA_CA_CERTS=/ca.pem"],
        "binds": [f"{CERTS}/ca.pem:/ca.pem:ro"],
        "cmd": [
            "sed -e '/rateLimit: *{/,/enabled:/s/true/false/' -e \"s/level: 'debug'/level: 'warn'/\" -e '/dosProtection: *{/,/enabled:/s/true/false/' -e '/^    admission: *{/,/enabled:/s/true/false/' config.default.js > config.js; exec npm run start:dist"
        ],
    },
}
for _bot in ("red", "musicbot", "muse"):
    SERVERS[_bot] = {
        "image": "ghcr.io/museofficial/muse:2.12.2" if _bot == "muse" else f"serenya-bench-{_bot}",
        "binds": [
            f"{CERTS}/ca.pem:/ca.pem:ro",
            f"{CERTS}/public-and-bench.crt:/certs.crt:ro",
            f"{CERTS}/trust.jks:/trust.jks:ro",
        ],
        "hosts": [
            "discord.com",
            "gist.githubusercontent.com",
            "gateway.discord.gg=11.11.11.4",
            "bench1.discord.media=11.11.11.3",
        ],
        "env": [
            "SSL_CERT_FILE=/certs.crt",
            "NODE_EXTRA_CA_CERTS=/ca.pem",
            "JAVA_TOOL_OPTIONS=-Djavax.net.ssl.trustStore=/trust.jks -Djavax.net.ssl.trustStorePassword=changeit",
            "DISCORD_TOKEN=fake1",
            "YOUTUBE_API_KEY=none",
            "REGISTER_COMMANDS_ON_BOT=true",
            "DATA_DIR=/data",
        ],
    }


def make(name):
    return (Serenya if name == "serenya" else Foreign if name in ("red", "musicbot", "muse") else Lavalink)(
        name
    )


EXPECT = {
    "play": ("sound", "jump"),
    "replay": ("sound", "jump", "original"),
    "seek": ("jump", "sound", "after-gap"),
    "pause": ("silence",),
    "resume": ("sound", "jump", "after-gap"),
    "filter": ("encoded", "sound"),
    "skip": ("jump", "sound", "original"),
    "stop": ("silence",),
}


def heard():
    return {s["guild"]: s for s in listener("/events")["streams"] if not s["gone"]}


# The group of whole bots: fewer servers, longer waits, the same for each.
BOTS = bool(os.environ.get("BOTS"))


def step(sut, name, guilds, act, every=0.05, settle=2.0, box=None):
    """One command in every guild, 50 ms apart. ack: until it was answered. audible: until it was heard."""
    sent, errors = {}, []

    def one(i, g):
        time.sleep(max(0, t0 + i * every - time.monotonic()))
        try:
            sent[g] = act(g)
        except Exception as e:
            errors.append(repr(e)[:300])

    t0 = time.monotonic() + 0.05
    with concurrent.futures.ThreadPoolExecutor(min(64, len(guilds))) as ex:
        list(ex.map(lambda x: one(*x), enumerate(guilds)))
    time.sleep(settle + 4 * BOTS)
    streams = heard()
    box = box if box is not None else {}
    r = box.setdefault(name, {"ack": [], "audible": [], "missing": 0, "errors": []})
    r["errors"] += errors[:3]
    r["missing"] += len(errors)
    for g, (a, b) in sent.items():
        r["ack"].append((b - a) / 1e6)
        hit = next(
            (
                e[0]
                for e in streams.get(sut.guild(g), {"events": []})["events"]
                if e[0] > a and e[1] in EXPECT[name]
            ),
            None,
        )
        # Silence frames are optional: a pause may just end the packets.
        if (
            hit is None
            and name in ("pause", "stop")
            and sut.guild(g) in streams
            and time.time_ns() - streams[sut.guild(g)]["last"] > 5e8
        ):
            hit = streams[sut.guild(g)]["last"] if streams[sut.guild(g)]["last"] > a else a
        if hit is None and not (name in ("pause", "stop") and sut.guild(g) not in streams):
            r["missing"] += 1
        elif hit:
            r["audible"].append((hit - a) / 1e6)
    return box


def phase_start(sut, rnd):
    out = {}
    for kind in ("cold", "warm"):
        if kind == "cold":
            open("/proc/sys/vm/drop_caches", "w").write("3")
        ready = sut.start(50)
        row = {"ready_ms": round(ready, 1), "start_cpu_s": round(sut.box.look()["cpu_s"], 3)}
        if kind == "cold":
            a, b = sut.play(0, "webm")
            time.sleep(3)
            s = heard().get(sut.guild(0))
            row["first_play_ms"] = round((s["first_audio"] - a) / 1e6, 1) if s and s["first_audio"] else None
        else:
            time.sleep(15)
            row["idle"] = sut.box.window(15)
        out[kind] = row
        sut.end()
    return out


def phase_commands(sut, rnd):
    sut.start(50)
    G = range(5 if BOTS else 25)
    box = {}
    for _ in range(2):
        step(sut, "play", G, lambda g: sut.play(g, "webm"), settle=3, box=box)
        # Right after the start, while the original packets still go out: later some servers encode anyway.
        step(sut, "filter", G, sut.filter, settle=7, box=box)
        for g in G:
            sut.unfilter(g)
        step(sut, "stop", G, sut.stop, box=box)
        step(sut, "replay", G, lambda g: sut.play(g, "webm", False), settle=3, box=box)
        step(sut, "seek", G, sut.seek, box=box)
        step(sut, "pause", G, sut.pause, box=box)
        step(sut, "resume", G, sut.resume, box=box)
        for g in G:
            sut.queue(g)
        time.sleep(1)
        step(sut, "skip", G, sut.skip, box=box)
        step(sut, "stop", G, sut.stop, box=box)
        time.sleep(1)
        # Back in from outside, so that the next "play" joins again.
        for g in G:
            try:
                sut.leave(g)
            except Exception as e:
                box.setdefault("leave", []).append(repr(e)[:200])
        time.sleep(2)
    raw = {k: v for k, v in box.items() if isinstance(v, dict)}
    out = {
        k: {
            "ack": dist(v["ack"]),
            "audible": dist(v["audible"]),
            "missing": v["missing"],
            "errors": v["errors"][:3],
        }
        for k, v in raw.items()
    }
    sut.end()
    return {
        "commands": out,
        "raw": {
            k: {"ack": [round(x, 2) for x in v["ack"]], "audible": [round(x, 2) for x in v["audible"]]}
            for k, v in raw.items()
        },
    }


def fill(sut, have, want, what):
    errors = []

    def one(g):
        time.sleep(max(0, t0 + (g - have) / 25 - time.monotonic()))
        try:
            sut.play(g, what)
        except Exception as e:
            errors.append(repr(e)[:300])

    t0 = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(48) as ex:
        list(ex.map(one, range(have, want)))
    return errors


def ramp(sut, what, stages, capture=None):
    rows, have = [], 0
    for n in stages:
        errors = fill(sut, have, n, what)
        have = n
        time.sleep(15 if BOTS else 8)
        if capture and n == stages[0]:
            listener(f"/capture/{sut.guild(0)}")
        w = sut.box.window(15, True)
        # Of everyone who should hear it, also those who never connected.
        w["delivered"] = round(min(1, music(w["listener"]) / (n * due(w["listener"]))), 5)
        rows.append({"players": n, "errors": len(errors), "error": errors[:2], **w})
        if capture and n == stages[0]:
            open(capture, "w").write(listener("/captured"))
        print(
            sut.name,
            what,
            n,
            w["cores"],
            "cores",
            w["pss_mib"],
            "MiB",
            w["delivered"],
            w["listener"]["interval_ms"].get("p99"),
            "err",
            len(errors),
            errors[:1],
            flush=True,
        )
        if w["delivered"] < 0.97 or not sut.box.alive()["Running"]:
            break
    return rows


def phase_load(sut, rnd):
    if BOTS:
        out = {}
        for kind, what in (("pass", "webm"), ("mp3", "mp3")):
            sut.start(50)
            out[kind] = ramp(sut, what, (1, 10, 25, 50))
            sut.end()
        return out
    sut.start(600)
    out = {"pass": ramp(sut, "webm", (10, 100, 300, 600))}
    for g in range(out["pass"][-1]["players"]):
        with contextlib.suppress(Exception):
            sut.leave(g)
    time.sleep(20)
    out["after"] = sut.box.window(5)
    time.sleep(65)
    out["after_90s"] = sut.box.window(5)
    sut.end()
    sut.start(400)
    out["mp3"] = ramp(sut, "mp3", (10, 50, 100, 200, 300), f"/b/out/results/quality-{sut.name}-{rnd}.hex")
    sut.end()
    return out


def phase_limits(sut, rnd):
    out = {}
    for label, limits in (
        ("half-cpu-512m", dict(cpus=0.5, memory=512 << 20)),
        ("quarter-cpu-256m", dict(cpus=0.25, memory=256 << 20)),
    ):
        try:
            ready = sut.start(50, **limits)
            row = {"ready_ms": round(ready)}
            row["pass"] = ramp(sut, "webm", (25,))[0]
            row["killed"] = sut.box.alive()["OOMKilled"]
        except Exception as e:
            row = {"failed": repr(e)[-400:]}
            row["killed"] = sut.box.alive()["OOMKilled"]
        out[label] = row
        sut.end()
    return out


def phase_trouble(sut, rnd):
    """Five players while the music server or the voice server misbehaves."""
    sut.start(50)
    out = {}
    G = range(5)
    step(sut, "play", G, lambda g: sut.play(g, "webm"), settle=6)
    for label, start, stop, wait in (
        ("silent-5s", "/hold", "/release", 5),
        ("cut", "/cut", None, 0),
        ("silent-20s", "/hold", "/release", 20),
    ):
        listener("/begin")
        t = time.time_ns()
        listener(start)
        time.sleep(wait)
        if stop:
            listener(stop)
        time.sleep(25)
        z = listener("/end")
        z.pop("each")
        now = time.time_ns()
        st = heard()
        out[label] = {
            "longest_gap_ms": z["longest_gap_ms"],
            "silence_frames": z["totals"].get("silence", 0),
            "delivered": round(music(z) / max(1, z["expected"]), 4),
            "still_playing": sum(now - st[sut.guild(g)]["last"] < 1e9 for g in G if sut.guild(g) in st),
            "of": len(G),
            "sound_changes": sum(
                sum(e[0] > t for e in st[sut.guild(g)]["events"]) for g in G if sut.guild(g) in st
            ),
        }
    for g in G:
        with contextlib.suppress(Exception):
            sut.stop(g)
    time.sleep(2)
    for label, n, what in (("one-503", 1, "webm"), ("dead-link", 0, "none.webm")):
        rows = []
        for g in range(6, 11):
            listener(f"/refuse/{n}")
            a = time.time_ns()
            row = {}
            try:
                t, b = sut.play(g, what)
                row["answered_ms"] = round((b - a) / 1e6, 1)
            except Exception as e:
                row = {"error_ms": round((time.time_ns() - a) / 1e6, 1), "error": repr(e)[:160]}
            time.sleep(4)
            s = heard().get(sut.guild(g))
            row["audible_ms"] = round((s["first_audio"] - a) / 1e6, 1) if s and s["first_audio"] > a else None
            rows.append(row)
        listener("/refuse/0")
        out[label] = rows
    sut.end()
    return out


def phase_lookup(sut, rnd):
    """Metadata of a direct link: new ones one by one, the same again, then many at once."""
    if isinstance(sut, Serenya):
        return None
    sut.start(1)
    sut.load(MEDIA + "one.mp3")
    out = {}

    def ask(url):
        t = time.perf_counter()
        sut.load(url)
        return (time.perf_counter() - t) * 1e3

    out["new"] = dist([ask(f"{MEDIA}one.mp3?n={i}") for i in range(200)])
    out["again"] = dist([ask(f"{MEDIA}one.mp3?n=1") for i in range(200)])
    for c, n in ((16, 1500), (64, 3000)):
        a, t = sut.box.look(), time.perf_counter()
        with concurrent.futures.ThreadPoolExecutor(c) as ex:
            v = list(ex.map(lambda i: ask(f"{MEDIA}one.mp3?c={c}-{i}"), range(n)))
        s = time.perf_counter() - t
        b = sut.box.look(True)
        out[f"x{c}"] = {
            **dist(v),
            "per_s": round(n / s, 1),
            "cpu_ms_each": round((b["cpu_s"] - a["cpu_s"]) * 1e3 / n, 3),
            "pss_mib": b["pss_mib"],
        }
    sut.end()
    return out


PHASES = {
    "start": phase_start,
    "commands": phase_commands,
    "load": phase_load,
    "limits": phase_limits,
    "trouble": phase_trouble,
    "lookup": phase_lookup,
}
if __name__ == "__main__":
    out, rnd, names = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
    phases = os.environ.get("PHASES", ",".join(PHASES)).split(",")
    names = names[rnd % len(names) :] + names[: rnd % len(names)]  # nobody is always first
    for phase in phases:
        for name in names:
            here = subprocess.Popen(
                ["/b/out/bin/listener", "/b/out/media"],
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                env=dict(
                    os.environ,
                    LISTENER_IP=ME,
                    LISTENER_CERT="/b/out/certs/server.pem",
                    **({"LISTENER_XCHACHA": "1"} if name in ("red", "musicbot", "muse") else {}),
                ),
            )
            here.stdout.readline()
            time.sleep(0.3)
            sut, t = make(name), time.time()
            try:
                row = PHASES[phase](sut, rnd)
            except Exception as e:
                import traceback

                row = {
                    "failed": traceback.format_exc()[-1500:],
                    "log": sut.box.log() if getattr(sut, "box", None) else None,
                }
                print(name, phase, "FAILED", repr(e)[:700], flush=True)
                with contextlib.suppress(Exception):
                    sut.end()
            row = {
                "system": name,
                "phase": phase,
                "round": rnd,
                "began": t,
                "took_s": round(time.time() - t),
                "result": row,
                "resets": getattr(sut, "resets", 0),
                "events": [e[1:] for e in sut.events if e[1] not in ("TrackStartEvent", "TrackEndEvent")][
                    :20
                ],
            }
            open(out, "a").write(json.dumps(row) + "\n")
            here.kill()
            here.wait()
            print(f"round {rnd} {phase} {name} {row['took_s']} s", flush=True)
    print("ROUND-DONE", rnd, flush=True)
