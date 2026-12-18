"""export.py RAW_17 RAW_18 SITE: the public data set, computed from the raw result lines.

Only the fields listed here leave the raw files. Writes src/data and public/data.
"""

import collections
import csv
import functools
import hashlib
import itertools
import json
import re
import statistics
import sys
from pathlib import Path

RAW17, RAW18, SITE = map(Path, sys.argv[1:4])
SNAPSHOT = "2026-12-18"
ENGINES = ["serenya", "rezaletlink", "lavalink", "nodelink"]
COMMANDS = ["play", "replay", "skip", "seek", "pause", "resume", "filter", "stop"]
CASES = ["first-video", "video", "audio", "audio-again", "search-youtube", "playlist", "sc-track", "sc-search", "sc-set"]
BOTS = ["serenya", "redbot", "musicbot", "muse"]
METRICS = {  # metric: unit, direction, published precision (digits shown and used for ranks)
    "cores": ("cores", "lower", 3),
    "pss": ("MiB", "lower", 0),
    "rss": ("MiB", "lower", 0),
    "audio_delivered": ("%", "higher", 1),
    "packets_delivered": ("%", "higher", 1),
    "dave_share": ("%", "higher", 1),
    "undecryptable": ("packets", "lower", 0),
    "lost": ("packets", "lower", 0),
    "interval_p99": ("ms", "lower", 1),
    "longest_gap": ("ms", "lower", 1),
    "gaps_over_40ms": ("gaps", "lower", 0),
    "kbps": ("kbps", "none", 1),
    "errors": ("players", "lower", 0),
    "underruns": ("frames", "lower", 0),
    "damaged": ("packets", "lower", 0),
    "first_audio_p50": ("ms", "lower", 0),
    "ready_cold": ("ms", "lower", 0),
    "ready": ("ms", "lower", 0),
    "first_play": ("ms", "lower", 0),
    "start_cpu": ("s", "lower", 2),
    "idle_pss": ("MiB", "lower", 1),
    "idle_cores": ("cores", "lower", 4),
    "wakeups": ("per second", "lower", 0),
    "threads": ("threads", "none", 0),
    "audible_p50": ("ms", "lower", 1),
    "audible_p95": ("ms", "lower", 1),
    "audible_p99": ("ms", "lower", 1),
    "ack_p50": ("ms", "lower", 1),
    "ack_p99": ("ms", "lower", 1),
    "refused": ("commands", "lower", 0),
    "recovered_after": ("ms", "lower", 0),
    "answered_after": ("ms", "lower", 1),
    "lookup_ms": ("ms", "lower", 0),
    "lookup_cpu": ("ms", "lower", 0),
    "after_pss": ("MiB", "lower", 1),
    "first_byte": ("ms", "lower", 0),
    "new_p50": ("ms", "lower", 2),
    "new_p99": ("ms", "lower", 2),
    "again_p50": ("ms", "lower", 2),
    "x16_rate": ("per second", "higher", 0),
    "x16_p99": ("ms", "lower", 1),
    "x64_rate": ("per second", "higher", 0),
    "x64_p99": ("ms", "lower", 1),
    "x64_cpu": ("ms", "lower", 2),
    "x64_pss": ("MiB", "lower", 1),
    "snr": ("dB", "higher", 1),
    "spectral": ("dB", "lower", 2),
    "packages": ("packages", "lower", 0),
    "binary": ("MiB", "lower", 2),
    "build": ("s", "lower", 0),
    "opened_p50": ("ms", "lower", 0),
    "opened_p99": ("ms", "lower", 0),
    "decoders_running": ("threads", "lower", 0),
}
COMPARED = {"serenya": "173e980", "rezaletlink": "1.7.1", "lavalink": "4.3.0", "nodelink": "3.10.0"}
LATER = COMPARED | {"serenya": "3e9c85a"}
FINDERS = {
    "resonare": "17 Dec 2026, before a1d8fb1",
    "yt-dlp": "2026.12.12",
    "yt-dlp-cli": "2026.12.12",
    "newpipe": "0.27.1",
    "youtubeexplode": "6.6.4",
    "youtube.js": "18.3.0",
    "kkdai": "2.10.8",
    "lavalink": "4.3.0",
    "nodelink": "3.10.0",
    "rezaletlink": "1.7.1",
}
PAIR = {"before": "2f0a75a", "after": "0170da5"}
# experiment: harness, day, runs, what the delivery share counts, versions, limits.
# Experiments with another harness, day or build must not be joined.
EXPERIMENTS = {
    "engines": ("whole-system", "2026-12-17", 3, "audio", COMPARED, "No DAVE. Re-encoding at each system's own default bitrate."),
    "bots": (
        "whole-system",
        "2026-12-17",
        3,
        "audio",
        {"serenya": "173e980", "redbot": "3.5.26", "musicbot": "2861810", "muse": "2.12.2"},
        "No DAVE. Bitrates differ.",
    ),
    "engines-top": ("whole-system", "2026-12-18", 3, "audio", LATER, "No DAVE. Noisier session than engines."),
    "engines-equal": ("whole-system", "2026-12-18", 3, "audio", LATER, "No DAVE. Target 99 kbps; NodeLink sent less."),
    "harness-own": ("whole-system", "2026-12-18", 3, "audio", LATER, "No DAVE. Run in turns with harness-rl."),
    "harness-rl": (
        "rl-tools",
        "2026-12-18",
        3,
        "packets",
        LATER,
        "No DAVE. Modified copy of rl-tools. CPU reads higher than in harness-own.",
    ),
    "dave": (
        "rl-tools",
        "2026-12-18",
        3,
        "packets",
        LATER,
        "Simulated Discord, one listener per room. Audio content was not checked. Modified copy of rl-tools.",
    ),
    "quality": (
        "quality",
        "2026-12-17/2026-12-18",
        3,
        None,
        COMPARED | {"serenya": "173e980 (default), 3e9c85a (equal settings)"},
        "Compared by a program, not by listeners.",
    ),
    "resolvers": ("resolvers", "2026-12-17", 5, None, FINDERS, "Real services. Depends on network and hour."),
    "bandcamp": (
        "resolvers",
        "2026-12-18",
        5,
        None,
        FINDERS | {"resonare": "18 Dec 2026"},
        "Real service. yt-dlp met a challenge page every time.",
    ),
    "bandcamp-first": (
        "resolvers",
        "2026-12-18",
        5,
        None,
        FINDERS | {"resonare": "18 Dec 2026"},
        "Earlier session, slow Bandcamp, yt-dlp without curl-cffi.",
    ),
    "local-lookup": (
        "resolvers",
        "2026-12-18",
        3,
        None,
        COMPARED | {"resonare": "18 Dec 2026", "resonare-paced": "18 Dec 2026, with the old limit of 10 requests per second"},
        "Local server. Resonare runs behind a thin HTTP server, which favours it.",
    ),
    "memory-fix": (
        "whole-system",
        "2026-12-17",
        None,
        "audio",
        {"before": "173e980", "after": "pull request 42"},
        "Load: 1 run per build. Commands: 3 runs.",
    ),
    "dependencies": (
        "whole-system",
        "2026-12-17",
        2,
        "audio",
        {"before": "9e26b3e", "after": "173e980"},
        "Build numbers for Linux x86-64.",
    ),
    "tuning": ("playback-only", "2026-12-17", 3, "audio", PAIR, "Playback part alone, without Discord commands."),
    "tuning-codecs": ("playback-only", "2026-12-17", None, "audio", PAIR, "Playback part alone. 2 or 3 runs per value."),
    "tuning-commands": ("whole-system", "2026-12-17", 1, None, PAIR, "600 tries per command, pooled."),
    "mix": ("playback-only", "2026-12-17", 3, "audio", {"after": "0170da5"}, "Playback part alone."),
    "complexity-6": ("playback-only", "2026-12-17", 3, "audio", {"after": "0170da5"}, "Playback part alone."),
    "mixers": ("playback-only", "2026-12-18", 3, "audio", {"after": "3e9c85a"}, "Playback part alone, 1000 players."),
    "outage": (
        "playback-only",
        "2026-12-17",
        None,
        "audio",
        {"before": "982d489", "after": "0170da5"},
        "Playback part alone. 3 runs for opening, 2 for playing.",
    ),
}
out = []


def lines(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(line) for line in f]


def add(experiment, system, workload, x, metric, values, attempts=None, **extra):
    values = [v for v in values if v is not None]
    n = len(values)
    unit, direction, _ = METRICS[metric]
    out.append(
        {
            "experiment": experiment,
            "system": system,
            "workload": workload,
            "x": x,
            "metric": metric,
            "unit": unit,
            "direction": direction,
            "median": round(statistics.median(values), 4) if n else None,
            "min": round(min(values), 4) if n else None,
            "max": round(max(values), 4) if n else None,
            "samples": n,
            "attempts": attempts if attempts is not None else n,
            **extra,
        }
    )


def delivered(put, runs):
    """Two different shares. Packets: everything that arrived. Audio: the same without the silence a system put in for missing music."""

    def due(s):
        return s["players"] * 50 * s["listener"]["window_s"]

    put(
        "audio_delivered",
        [min(100, (s["listener"]["totals"]["received"] - s["listener"]["totals"]["silence"]) / due(s) * 100) for s in runs],
    )
    put("packets_delivered", [min(100, s["listener"]["totals"]["received"] / due(s) * 100) for s in runs])


def get(o, *path):
    for k in path:
        o = o.get(k) if isinstance(o, dict) else None
    return o


def load(experiment, workload, system, stages):
    by = collections.defaultdict(list)
    for s in stages:
        if "listener" in s:
            by[s["players"]].append(s)
    for x, ss in sorted(by.items()):
        put = functools.partial(add, experiment, system, workload, x)
        put("cores", [s["cores"] for s in ss])
        put("pss", [s["pss_mib"] for s in ss])
        delivered(put, ss)
        put("interval_p99", [s["listener"]["interval_ms"]["p99"] for s in ss])
        put("longest_gap", [s["listener"]["longest_gap_ms"] for s in ss])
        put("gaps_over_40ms", [s["listener"]["gaps_over_40ms"] for s in ss])
        put("errors", [s["errors"] for s in ss])
        put("kbps", [t["payload_bytes"] * 8 / max(1, t["received"]) / 20 for s in ss for t in [s["listener"]["totals"]]])


def suite(experiment, systems, data):
    """Start, commands, load and the rest of the whole-system runs."""
    phases = collections.defaultdict(list)
    for d in data:
        if d.get("result") and "failed" not in d["result"]:
            phases[d["system"], d["phase"]].append(d["result"])
    for n, label in systems.items():
        start = phases[n, "start"]
        for metric, path in (
            ("ready_cold", ("cold", "ready_ms")),
            ("ready", ("warm", "ready_ms")),
            ("first_play", ("cold", "first_play_ms")),
            ("start_cpu", ("warm", "start_cpu_s")),
            ("idle_pss", ("warm", "idle", "pss_mib")),
            ("idle_cores", ("warm", "idle", "cores")),
            ("wakeups", ("warm", "idle", "wakeups_s")),
            ("threads", ("warm", "idle", "threads")),
        ):
            add(experiment, label, "start", None, metric, [get(r, *path) for r in start])
        for c in COMMANDS:
            runs = phases[n, "commands"]
            raw = sorted(v for r in runs for v in (get(r, "raw", c, "audible") or []) if v is not None)
            missing = sum(get(r, "commands", c, "missing") or 0 for r in runs)
            for metric, q in (("audible_p50", 0.5), ("audible_p95", 0.95), ("audible_p99", 0.99)):
                if raw:
                    one(experiment, label, c, metric, raw[min(len(raw) - 1, int(q * len(raw)))], len(raw), len(raw) + missing)
            add(experiment, label, c, None, "ack_p50", [get(r, "commands", c, "ack", "p50") for r in runs])
            add(experiment, label, c, None, "ack_p99", [get(r, "commands", c, "ack", "p99") for r in runs])
        loads = phases[n, "load"]
        for kind in ("pass", "mp3"):
            load(experiment, kind, label, [s for r in loads for s in r.get(kind, [])])
        add(experiment, label, "left", 20, "pss", [get(r, "after", "pss_mib") for r in loads])
        add(experiment, label, "left", 90, "pss", [get(r, "after_90s", "pss_mib") for r in loads])
        add(experiment, label, "left", 20, "wakeups", [get(r, "after", "wakeups_s") for r in loads])
        for box in ("half-cpu-512m", "quarter-cpu-256m"):
            ss = [r[box] for r in phases[n, "limits"] if box in r]
            ok = [s["pass"] for s in ss if get(s, "pass", "listener")]
            add(experiment, label, box, 25, "ready", [s.get("ready_ms") for s in ss])
            delivered(functools.partial(add, experiment, label, box, 25), ok)
            add(experiment, label, box, 25, "pss", [s["pss_mib"] for s in ok])
        for case in ("silent-5s", "cut", "silent-20s"):
            rs = [r[case] for r in phases[n, "trouble"] if case in r]
            if rs:
                one(
                    experiment,
                    label,
                    case,
                    "longest_gap",
                    max(r["longest_gap_ms"] or 0 for r in rs),
                    sum(r["still_playing"] for r in rs),
                    sum(r["of"] for r in rs),
                )
        for case, metric, keys in (
            ("one-503", "recovered_after", ("audible_ms",)),
            ("dead-link", "answered_after", ("answered_ms", "error_ms")),
        ):
            v = [next((x[k] for k in keys if x.get(k) is not None), None) for r in phases[n, "trouble"] for x in r.get(case, [])]
            if v:
                add(experiment, label, case, None, metric, v, len(v))


def one(experiment, system, workload, metric, value, samples, attempts, x=None):
    """A value taken from all samples together, so it has no range over the runs."""
    unit, direction, _ = METRICS[metric]
    out.append(
        {
            "experiment": experiment,
            "system": system,
            "workload": workload,
            "x": x,
            "metric": metric,
            "unit": unit,
            "direction": direction,
            "median": round(value, 4),
            "min": None,
            "max": None,
            "samples": samples,
            "attempts": attempts,
        }
    )


def same(names):
    return {n: n for n in names}


CROSS, OLD = RAW17 / "cross", RAW17 / "old-new"

# NodeLink refused work over its own admission limits in the first two rounds; those were run again with the limits off.
suite(
    "engines",
    same(ENGINES),
    [d for d in lines(CROSS / "main.jsonl") if d["system"] != "nodelink" or d["round"] >= 2] + lines(CROSS / "nodelink.jsonl"),
)
suite("bots", same(BOTS), lines(CROSS / "bots.jsonl"))
suite("memory-fix", {"serenya": "before", "serenya-fix2": "after"}, lines(CROSS / "fixed.jsonl"))
suite("dependencies", {"serenya-old": "before", "serenya": "after"}, lines(CROSS / "deps.jsonl"))
for n in ENGINES:
    load("engines-top", "pass", n, [s for d in lines(RAW18 / "gap-top.jsonl") if d["system"] == n for s in d["result"]["pass"]])
    for c in ("c6", "c10"):
        load("engines-equal", c, n, [s for d in lines(RAW18 / "gap-equal.jsonl") if d["system"] == n for s in d["result"][c]])
    load("harness-own", "pass", n, [s for d in lines(RAW18 / "gap-same.jsonl") if d["system"] == n for s in d["result"]["pass"]])

for file, experiment, kinds in (
    ("gap-rl-fast.jsonl", "dave", ("plain", "dave", "own_dave")),
    ("gap-rl-pair.jsonl", "harness-rl", ("plain",)),
):
    data = lines(RAW18 / file)
    for n in ENGINES:
        for kind in kinds:
            v = [d["result"][kind] for d in data if d["system"] == n and kind in d["result"]]
            if not v:
                continue
            # rl-tools only counts one of the processes of NodeLink, so its own CPU number is left out.
            if not (kind == "own_dave" and n == "nodelink"):
                add(experiment, n, kind, 300, "cores", [x["own"]["process_cores_avg"] if "own" in x else x["cores"] for x in v])
            add(experiment, n, kind, 300, "pss", [x.get("pss_mib") for x in v])
            add(experiment, n, kind, 300, "packets_delivered", [min(100, x["heard"]["packets_share"] * 100) for x in v])
            add(experiment, n, kind, 300, "interval_p99", [x["heard"]["p99_ms"] for x in v])
            add(experiment, n, kind, 300, "longest_gap", [x["heard"]["max_ms"] for x in v])
            for metric, key, scale in (
                ("dave_share", "dave_share", 100),
                ("undecryptable", "undecryptable", 1),
                ("lost", "lost", 1),
                ("gaps_over_40ms", "long_gaps", 1),
            ):
                add(experiment, n, kind, 300, metric, [x["heard"][key] * scale for x in v])
            add(experiment, n, kind, 300, "errors", [x["errors"] for x in v])
            if kind != "own_dave":
                add(experiment, n, kind, 300, "wakeups", [x["wakeups_s"] for x in v])
                add(experiment, n, kind, 300, "threads", [x["threads"] for x in v])

quality = collections.defaultdict(list)
for path in (CROSS / "quality.jsonl", RAW18 / "equal-quality.jsonl"):
    for text in path.read_text(encoding="utf-8").splitlines():
        if not text.startswith("{"):
            continue
        d = json.loads(text)
        m = re.fullmatch(r"(?:quality|equal-(c6|c10))-(\w+)-\d\.hex", d["file"])
        if m and m[2] in ENGINES:
            quality[m[1] or "default", m[2]].append(d)
for (kind, n), v in quality.items():
    for metric, key in (("snr", "snr_db"), ("spectral", "spectral_db"), ("kbps", "kbps")):
        add("quality", n, kind, None, metric, [d[key] for d in v])


def of_case(data, case):
    return [d for d in data if d["case"] == case]


def lookups(experiment, data, cases):
    for n in dict.fromkeys(d["system"] for d in data):
        own = [d for d in data if d["system"] == n]
        add(experiment, n, "start", None, "ready", [d.get("ready_ms") for d in of_case(own, "start")])
        add(experiment, n, "start", None, "start_cpu", [d.get("start_cpu_s") for d in of_case(own, "start")])
        add(experiment, n, "start", None, "idle_pss", [get(d, "idle", "pss_mib") for d in of_case(own, "start")])
        add(experiment, n, "start", None, "after_pss", [get(d, "after", "pss_mib") for d in of_case(own, "end")])
        for c in cases:
            rs = of_case(own, c)
            good = [d for d in rs if d["good"]]
            if not rs or c == "bc-search" and n in ("rezaletlink", "yt-dlp", "yt-dlp-cli"):
                continue
            add(experiment, n, c, None, "lookup_ms", [d["ms"] for d in good], len(rs))
            add(experiment, n, c, None, "lookup_cpu", [d["cpu_ms"] for d in good], len(rs))
            if c in ("audio", "audio-again"):
                add(experiment, n, c, None, "first_byte", [d["ms"] + d["first_byte_ms"] for d in good], len(rs))


BANDCAMP = ["bc-track", "bc-audio", "bc-audio-again", "bc-album", "bc-search"]
lookups("resolvers", lines(CROSS / "versus.jsonl"), CASES)
lookups("bandcamp", lines(RAW18 / "bandcamp2.jsonl"), BANDCAMP)
lookups("bandcamp-first", lines(RAW18 / "bandcamp.jsonl"), BANDCAMP)
local = [d for d in lines(RAW18 / "gap-lookup.jsonl") if "failed" not in d["result"]]
for n in dict.fromkeys(d["system"] for d in local):
    rs = [d["result"] for d in local if d["system"] == n]
    for metric, path in (
        ("new_p50", ("new", "p50")),
        ("new_p99", ("new", "p99")),
        ("again_p50", ("again", "p50")),
        ("x16_rate", ("x16", "per_s")),
        ("x16_p99", ("x16", "p99")),
        ("x64_rate", ("x64", "per_s")),
        ("x64_p99", ("x64", "p99")),
        ("x64_cpu", ("x64", "cpu_ms_each")),
        ("x64_pss", ("x64", "pss_mib")),
    ):
        add("local-lookup", n, "direct", None, metric, [get(r, *path) for r in rs])


def engine_only(experiment, system, data, where):
    """Runs of the playback part of Serenya alone. `where` gives the workload and the x of a run."""
    by = collections.defaultdict(list)
    for r in data:
        by[where(r)].append(r)
    for (workload, x), rs in by.items():
        put = functools.partial(add, experiment, system, workload, x)
        put("cores", [r["cpu_cores"] for r in rs])
        put("pss", [r["pss_kib"] / 1024 for r in rs])
        put("rss", [r["rss_kib"] / 1024 for r in rs])
        delivered(put, rs)
        put("longest_gap", [r["listener"]["longest_gap_ms"] for r in rs])
        put("gaps_over_40ms", [r["listener"]["gaps_over_40ms"] for r in rs])
        put("threads", [r["threads"] for r in rs])
        put("underruns", [r["underruns"] for r in rs])
        put("damaged", [r["listener"]["totals"].get("undecryptable", 0) for r in rs])
        put("wakeups", [r["switches_per_s"]["voluntary"] for r in rs])
        put("first_audio_p50", [r["first_audio_ms"]["p50"] for r in rs if r["first_audio_ms"]])


def at(v, p):
    return sorted(v)[round((len(v) - 1) * p)]


for tree, label in (("base", "before"), ("final", "after")):
    for name in ("pass", "limit", "hog"):
        engine_only("tuning", label, lines(OLD / f"{name}-{tree}.jsonl"), lambda r, name=name: (name, r["players"]))
    engine_only("tuning-codecs", label, lines(OLD / f"codecs-{tree}.jsonl"), lambda r: (r["name"], r["players"]))
    for how in ("staggered", "together"):
        sets = [c for c in lines(OLD / f"commands-{tree}.jsonl") if c["how"] == how]
        for c in COMMANDS:
            raw = [s["raw"][c] for s in sets if c in s["raw"]]
            if not raw:
                continue
            heard_at, ack = [x for r in raw for x in r["audible"]], [x for r in raw for x in r["ack"]]
            lost = sum(r["missing"] for r in raw)
            name = f"{how}-{c}"
            for metric, v, p in (
                ("audible_p50", heard_at, 0.5),
                ("audible_p95", heard_at, 0.95),
                ("audible_p99", heard_at, 0.99),
                ("ack_p50", ack, 0.5),
                ("ack_p99", ack, 0.99),
            ):
                one("tuning-commands", label, name, metric, at(v, p), len(v), len(v) + (lost if v is heard_at else 0))
            one("tuning-commands", label, name, "refused", sum(r["refused"] for r in raw), len(heard_at), len(heard_at) + lost)
engine_only("mix", "after", lines(OLD / "mix-final.jsonl"), lambda r: ("share", int(r["name"].split("-")[2])))
engine_only("complexity-6", "after", lines(OLD / "reencode-rezalet-final.jsonl"), lambda r: ("encode", r["players"]))
engine_only("mixers", "after", lines(RAW18 / "mixers.jsonl"), lambda r: ("pass", int(r["env"]["MIXERS"])))
for tree, label in (("982d489", "before"), ("final", "after")):
    engine_only("outage", label, lines(OLD / f"hold-{tree}.jsonl"), lambda r: (r["name"], r["players"]))
    rs = [r for r in lines(OLD / "recover.jsonl") if r["tree"] == tree]
    add("outage", label, "open", 200, "opened_p50", [r["opened_ms"]["p50"] for r in rs])
    add("outage", label, "open", 200, "opened_p99", [r["opened_ms"]["p99"] for r in rs])
    add("outage", label, "open", 200, "decoders_running", [r["running_max"] for r in rs])
builds = collections.defaultdict(list)
for m in re.finditer(r"DEPS (before|after) seconds=(\d+) packages=(\d+) bytes=(\d+)", (RAW17 / "deps.log").read_text(encoding="utf-8")):
    builds[m[1]].append([int(x) for x in m.groups()[1:]])
for label, v in builds.items():
    add("dependencies", label, "build", None, "build", [x[0] for x in v])
    add("dependencies", label, "build", None, "packages", [x[1] for x in v])
    add("dependencies", label, "build", None, "binary", [x[2] / 2**20 for x in v])

out = [r for r in out if r["attempts"]]
keys = [(r["experiment"], r["system"], r["workload"], r["x"], r["metric"]) for r in out]
assert len(keys) == len(set(keys)), "duplicate rows"
for r in out:
    assert r["median"] is None or r["min"] is None or r["min"] <= r["median"] <= r["max"], r
for e in EXPERIMENTS:
    assert any(r["experiment"] == e for r in out), e
for r in out:
    assert (
        r["system"] in EXPERIMENTS[r["experiment"]][4]
        or r["system"] in FINDERS
        and r["experiment"] in ("resolvers", "bandcamp", "bandcamp-first")
    ), r
experiments = {
    e: {
        "harness": h,
        "measured": d,
        "runs": n,
        "delivery": basis,
        "environment": "wsl2-7535hs",
        "versions": {k: v for k, v in versions.items() if any(r["experiment"] == e and r["system"] == k for r in out)},
        "notes": notes,
    }
    for e, (h, d, n, basis, versions, notes) in EXPERIMENTS.items()
}
CHANGES = [
    "Revision 2: delivered is split into audio_delivered and packets_delivered. "
    "Runs with rl-tools only counted packets and no longer carry an audio name.",
    "Revision 2: added DAVE share, undecryptable and lost packets, gaps, errors, wakeups and threads for the rl-tools runs.",
    "Revision 2: added experiments (date, builds, harness, runs, limits) and metrics (unit, direction, published precision).",
]
doc = {
    "schemaVersion": 2,
    "snapshot": SNAPSHOT,
    "revision": 2,
    "changes": CHANGES,
    "measured": "2026-12-17/2026-12-18",
    "environment": {
        "cpu": "AMD Ryzen 5 7535HS",
        "hostMemoryGB": 32,
        "vm": "WSL2, Linux 6.18",
        "vmCpus": 4,
        "vmMemoryGB": 16,
        "systemCpus": 2,
        "systemMemoryLimitGiB": 8,
    },
    "eligibility": {"deliveredMoreThanPercent": 99, "allAttemptsSucceeded": True},
    "metrics": {m: {"unit": u, "direction": d, "digits": n} for m, (u, d, n) in METRICS.items()},
    "experiments": experiments,
    "rows": out,
}
text = json.dumps(doc, ensure_ascii=False, separators=(",", ":")) + "\n"
(SITE / "src/data" / f"{SNAPSHOT}.json").write_text(text, encoding="utf-8", newline="\n")
(SITE / "public/data" / f"{SNAPSHOT}.json").write_text(text, encoding="utf-8", newline="\n")
with open(SITE / "public/data" / f"{SNAPSHOT}.csv", "w", encoding="utf-8", newline="") as f:
    w = csv.DictWriter(f, list(out[0]), lineterminator="\n")
    w.writeheader()
    w.writerows(out)


def cell(x):
    return "" if x is None else f"{x:g}" if isinstance(x, float) else str(x)


md = [
    f"# Serenya & Resonare Benchmarks, {SNAPSHOT}",
    "",
    "Machine: Ryzen 5 7535HS laptop with 32 GB RAM. WSL2 with 4 vCPU and 16 GB. Each server or bot had 2 vCPU and up to 8 GiB.",
    "An empty median means that nothing succeeded. An empty range means that all samples were pooled.",
    "",
]
for group, rs in itertools.groupby(sorted(out, key=lambda r: r["experiment"]), lambda r: r["experiment"]):
    e = experiments[group]
    md += [
        f"## {group}",
        "",
        f"Measured {e['measured']}. Harness: {e['harness']}. Runs: {e['runs'] or 'see succeeded'}. {e['notes']}",
        "",
        "Builds: " + ", ".join(f"{k} {v}" for k, v in e["versions"].items()) + ".",
        "",
        "| System | Workload | x | Metric | Unit | Better | Median | Lowest | Highest | Succeeded |",
        "| --- | --- | ---: | --- | --- | --- | ---: | ---: | ---: | ---: |",
    ]
    md += [
        f"| {r['system']} | {r['workload']} | {cell(r['x'])} | {r['metric']} | {r['unit']} | {r['direction']} "
        f"| {cell(r['median'])} | {cell(r['min'])} | {cell(r['max'])} | {r['samples']}/{r['attempts']} |"
        for r in rs
    ] + [""]
(SITE / "public/data" / f"{SNAPSHOT}.md").write_text("\n".join(md), encoding="utf-8", newline="\n")
files = [
    {"path": f"data/{p.name}", "bytes": p.stat().st_size, "sha256": hashlib.sha256(p.read_bytes()).hexdigest()}
    for p in sorted((SITE / "public/data").glob(f"{SNAPSHOT}.*"))
]
(SITE / "public/data/manifest.json").write_text(
    json.dumps(
        {
            "schemaVersion": 2,
            "latest": SNAPSHOT,
            "snapshots": [
                {"id": SNAPSHOT, "revision": 2, "changes": CHANGES, "measured": "2026-12-17/2026-12-18", "rows": len(out), "files": files}
            ],
        },
        indent=2,
    )
    + "\n",
    encoding="utf-8",
    newline="\n",
)
print(len(out), "rows", dict(collections.Counter(r["experiment"] for r in out)))
