"""export.py ID RAW SITE: the public data set, from the raw result lines of what was measured again.

RAW/experiments.json names the experiments and the files next to it. Every other
experiment comes from the snapshot before, with its own date and versions. That
snapshot becomes one archive in public/data. Only the fields listed here leave
the raw files.
"""

import collections
import csv
import functools
import hashlib
import io
import itertools
import json
import statistics
import sys
import zipfile
from pathlib import Path

SNAPSHOT, RAW, SITE = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
COMMANDS = ["play", "replay", "skip", "seek", "pause", "resume", "filter", "stop"]
CASES = ["first-video", "video", "audio", "audio-again", "search-youtube", "playlist", "sc-track", "sc-search", "sc-set"]
BANDCAMP = ["bc-track", "bc-audio", "bc-audio-again", "bc-album", "bc-search"]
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
        # Whole packets only. A window of 15.0007 s has room for 750 of them and not for 750.04.
        return s["players"] * int(s["listener"]["window_s"] * 50 + 1e-6)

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


def direct(experiment, data):
    """Direct links through the API of each server."""
    for n in dict.fromkeys(d["system"] for d in data):
        rs = [d["result"] for d in data if d["system"] == n and "failed" not in d["result"]]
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
            add(experiment, n, "direct", None, metric, [get(r, *path) for r in rs])


KINDS = {
    "suite": lambda e, data, names: suite(e, names, data),
    "lookups": lambda e, data, names: lookups(e, data, CASES),
    "bandcamp": lambda e, data, names: lookups(e, data, BANDCAMP),
    "direct": lambda e, data, names: direct(e, data),
}
before = json.loads((SITE / "src/data/latest.json").read_text(encoding="utf-8"))
plan = json.loads((RAW / "experiments.json").read_text(encoding="utf-8"))
new = {}
for name, e in plan["experiments"].items():
    data = [d for f in e.pop("files") for d in lines(RAW / f)]
    kind, names = e.pop("kind"), e.pop("names", None) or {n: n for n in e["versions"]}
    KINDS[kind](name, data, names)
    new[name] = {"environment": "wsl2-7535hs", **e}

out = [r for r in out if r["attempts"]]
for name, e in new.items():
    seen = {r["system"] for r in out if r["experiment"] == name}
    assert seen == set(e["versions"]), (name, seen)
kept = {k: v for k, v in before["experiments"].items() if k not in new and k not in plan["dropped"]}
# In the order of the pages, and rows of one experiment together.
experiments = {k: new.get(k) or kept[k] for k in [*before["experiments"], *new] if k in new or k in kept}
out += [r for r in before["rows"] if r["experiment"] in kept]
order = {k: i for i, k in enumerate(experiments)}
out.sort(key=lambda r: order[r["experiment"]])
keys = [(r["experiment"], r["system"], r["workload"], r["x"], r["metric"]) for r in out]
assert len(keys) == len(set(keys)), "duplicate rows"
for r in out:
    assert r["median"] is None or r["min"] is None or r["min"] <= r["median"] <= r["max"], r

doc = before | {
    "snapshot": SNAPSHOT,
    "revision": plan.get("revision", 1),
    "changes": plan["changes"],
    "measured": plan["measured"],
    "metrics": before["metrics"] | {m: {"unit": u, "direction": d, "digits": n} for m, (u, d, n) in METRICS.items()},
    "experiments": experiments,
    "rows": out,
}
public = SITE / "public/data"
text = json.dumps(doc, ensure_ascii=False, separators=(",", ":")) + "\n"
(SITE / "src/data/latest.json").write_text(text, encoding="utf-8", newline="\n")
(public / f"{SNAPSHOT}.json").write_text(text, encoding="utf-8", newline="\n")
with open(public / f"{SNAPSHOT}.csv", "w", encoding="utf-8", newline="") as f:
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
(public / f"{SNAPSHOT}.md").write_text("\n".join(md), encoding="utf-8", newline="\n")


def listed(paths):
    return [{"path": f"data/{p.name}", "bytes": p.stat().st_size, "sha256": hashlib.sha256(p.read_bytes()).hexdigest()} for p in paths]


def pack(name):
    """One archive for the files of an older snapshot. The same files always give the same archive."""
    found = sorted(public / Path(f["path"]).name for f in name["files"])
    archive = public / f"{name['id']}.zip"
    if found == [archive]:
        return name
    held = io.BytesIO()
    with zipfile.ZipFile(held, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for p in found:
            z.writestr(zipfile.ZipInfo(p.name, (1980, 1, 1, 0, 0, 0)), p.read_bytes(), zipfile.ZIP_DEFLATED)
    archive.write_bytes(held.getvalue())
    print("now in", archive.name, "and to be removed:", *(p.name for p in found))
    return name | {"files": listed([archive])}


manifest = json.loads((public / "manifest.json").read_text(encoding="utf-8"))
mine = {
    "id": SNAPSHOT,
    "revision": plan.get("revision", 1),
    "changes": plan["changes"],
    "measured": plan["measured"],
    "serenya": plan["serenya"],
    "rows": len(out),
    "files": listed(sorted(public.glob(f"{SNAPSHOT}.*"))),
}
older = [pack(s) for s in manifest["snapshots"] if s["id"] != SNAPSHOT]
manifest |= {"latest": SNAPSHOT, "snapshots": [mine, *older]}
(public / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n")
print(len(out), "rows", dict(collections.Counter(r["experiment"] for r in out)))
