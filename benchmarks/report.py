"""python report.py RESULTS: tables for the whole-system runs, from the raw rows only (stdout, Markdown)."""

import collections
import json
import os
import statistics
import sys

RAW = sys.argv[1]
med = statistics.median
NAMES = {
    "serenya": "Serenya",
    "lavalink": "Lavalink",
    "nodelink": "NodeLink",
    "red": "Red",
    "musicbot": "MusicBot",
    "muse": "Muse",
}


def rows(*files):
    for f in files:
        p = os.path.join(RAW, f)
        if os.path.exists(p):
            for line in open(p, encoding="utf-8"):
                yield json.loads(line)


def table(head, body):
    if not body:
        return print("Not measured.\n")
    print("| " + " | ".join(head) + " |\n|" + "|".join([" --- "] + [" ---: "] * (len(head) - 1)) + "|")
    for b in body:
        print("| " + " | ".join(str(x) for x in b) + " |")
    print()


def span(v, f="{:.1f}"):
    """Median of the rounds, and the range when they differ."""
    v = [x for x in v if x is not None]
    if not v:
        return "-"
    a, b, m = f.format(min(v)), f.format(max(v)), f.format(med(v))
    return m if a == b else f"{m} ({a}-{b})"


def get(o, *path):
    for k in path:
        o = o.get(k) if isinstance(o, dict) else None
        if o is None:
            return None
    return o


def sound(s):
    """Share of the music that reached the listener: silence put in for missing audio does not count."""
    t = s["listener"]["totals"]
    music = t.get("received", 0) - t.get("silence", 0) - t.get("undecryptable", 0)
    # Whole packets only. A window of 15.0007 s has room for 750 of them and not for 750.04.
    return min(100, music / (s["players"] * int(s["listener"]["window_s"] * 50 + 1e-6)) * 100)


def kbps(s):
    t = s["listener"]["totals"]
    return t.get("payload_bytes", 0) * 8 / max(1, t.get("received", 0)) / 20


def report(title, names, data, server=True):
    by = collections.defaultdict(list)
    failed = []
    for d in data:
        if d["system"] in names and d.get("result") is not None:
            if get(d["result"], "failed"):
                failed.append(
                    (
                        d["system"],
                        d["round"],
                        d["phase"],
                        d["result"]["failed"].strip().splitlines()[-1][:200],
                    )
                )
            else:
                by[d["system"], d["phase"]].append(d["result"])

    def R(n, p):
        return by.get((n, p), [])

    print(f"## {title}\n")
    start_tables(names, R)
    command_tables(names, R)
    load_tables(names, R)
    if server:
        memory_table(names, R)
        limit_table(names, R)
        trouble_table(names, R)
        lookup_table(names, R)
    if failed:
        print("### Failed runs\n")
        for name, number, phase, error in failed:
            print(f"- {NAMES[name]} round {number}, {phase}: `{error}`")
        print()


def start_tables(names, R):
    table(
        ["Start and idle"] + [NAMES[n] for n in names],
        [
            [label] + [span((get(r, *path) for r in R(n, "start")), f) for n in names]
            for label, path, f in (
                ("Ready, cold disk (ms)", ("cold", "ready_ms"), "{:.0f}"),
                ("Ready, warm disk (ms)", ("warm", "ready_ms"), "{:.0f}"),
                ("First track after a cold start (ms)", ("cold", "first_play_ms"), "{:.0f}"),
                ("CPU to start (s)", ("warm", "start_cpu_s"), "{:.2f}"),
                ("Idle memory, PSS (MiB)", ("warm", "idle", "pss_mib"), "{:.1f}"),
                ("Idle wakeups per second", ("warm", "idle", "wakeups_s"), "{:.0f}"),
                ("Idle CPU (cores)", ("warm", "idle", "cores"), "{:.4f}"),
                ("Threads", ("warm", "idle", "threads"), "{:.0f}"),
            )
        ]
        + [["Rounds"] + [len(R(n, "start")) for n in names]],
    )


def command_tables(names, R):
    body = []
    for c in ("play", "replay", "skip", "seek", "pause", "resume", "filter", "stop"):
        row = [c]
        for n in names:
            raw = [x for r in R(n, "commands") for x in (get(r, "raw", c, "audible") or []) if x is not None]
            lost = sum(get(r, "commands", c, "missing") or 0 for r in R(n, "commands"))
            if not raw:
                row.append("-")
                continue
            raw.sort()

            def q(p):
                return raw[min(len(raw) - 1, int(p * len(raw)))]

            row.append(
                f"{q(0.5):.0f} / {q(0.95):.0f} / {q(0.99):.0f}" + (f" ({lost} missed)" if lost else "")
            )
        body.append(row)
    table(["From command to sound, p50 / p95 / p99 (ms)"] + [NAMES[n] for n in names], body)
    body = [
        [c]
        + [
            span((get(r, "commands", c, "ack", "p50") for r in R(n, "commands")))
            + " / "
            + span((get(r, "commands", c, "ack", "p99") for r in R(n, "commands")))
            for n in names
        ]
        for c in ("play", "skip", "seek", "pause", "filter", "stop")
    ]
    table(["From command to answer, p50 / p99 (ms)"] + [NAMES[n] for n in names], body)


def load_tables(names, R):
    for kind, label in (("pass", "Opus passed through"), ("mp3", "MP3 decoded and encoded to Opus")):
        body = []
        for players in sorted({s["players"] for n in names for r in R(n, "load") for s in r[kind]}):
            for n in names:
                ss = [s for r in R(n, "load") for s in r[kind] if s["players"] == players and "listener" in s]
                if not ss:
                    continue
                body.append(
                    [
                        players,
                        NAMES[n],
                        len(ss),
                        span((s["cores"] for s in ss), "{:.3f}"),
                        f"{med([s['cores'] / players * 1000 for s in ss]):.2f}",
                        span((s["pss_mib"] for s in ss), "{:.0f}"),
                        span(map(sound, ss), "{:.1f}"),
                        span((get(s, "listener", "interval_ms", "p99") for s in ss)),
                        span((s["listener"]["longest_gap_ms"] for s in ss), "{:.0f}"),
                        span((s["listener"]["gaps_over_40ms"] for s in ss), "{:.0f}"),
                        span(map(kbps, ss), "{:.0f}"),
                        sum(s["errors"] for s in ss),
                    ]
                )
        print(f"### {label}\n")
        table(
            [
                "Players",
                "System",
                "Rounds",
                "CPU (cores)",
                "CPU per player (ms/s)",
                "PSS (MiB)",
                "Music delivered (%)",
                "Packet interval p99 (ms)",
                "Longest gap (ms)",
                "Gaps > 40 ms",
                "kbps sent",
                "Errors",
            ],
            body,
        )


def memory_table(names, R):
    table(
        ["Memory after everyone left (MiB)"] + [NAMES[n] for n in names],
        [
            [label] + [span((get(r, k, "pss_mib") for r in R(n, "load")), "{:.0f}") for n in names]
            for label, k in (("after 20 s", "after"), ("after 90 s", "after_90s"))
        ],
    )


def limit_table(names, R):
    body = []
    for box in sorted({k for n in names for r in R(n, "limits") for k in r}):
        for n in names:
            ss = [r[box] for r in R(n, "limits") if box in r]
            ok = [s for s in ss if get(s, "pass", "listener")]
            if ss:
                body.append(
                    [
                        box,
                        NAMES[n],
                        span((s.get("ready_ms") for s in ss), "{:.0f}"),
                        span((sound(s["pass"]) for s in ok), "{:.1f}"),
                        span((s["pass"]["pss_mib"] for s in ok), "{:.0f}"),
                        sum(s["pass"]["errors"] for s in ok),
                        sum(bool(s.get("killed")) for s in ss),
                        len(ss),
                    ]
                )
    print("### Limited machine, 25 players\n")
    table(
        ["Limit", "System", "Ready (ms)", "Music delivered (%)", "PSS (MiB)", "Errors", "Killed", "Rounds"],
        body,
    )


def trouble_table(names, R):
    body = []
    for case in ("silent-5s", "cut", "silent-20s", "one-503", "dead-link"):
        row = [case]
        for n in names:
            rs = [r[case] for r in R(n, "trouble") if case in r]
            if not rs:
                row.append("-")
            elif isinstance(rs[0], dict):
                row.append(
                    f"{sum(r['still_playing'] for r in rs)}/{sum(r['of'] for r in rs)} still playing, longest gap {max((r['longest_gap_ms'] or 0) for r in rs):.0f} ms, silence {sum(r['silence_frames'] for r in rs) * 20 / 1000:.1f} s"
                )
            else:
                key = "audible_ms" if case == "one-503" else "answered_ms"
                v = [x.get(key, x.get("error_ms") if case == "dead-link" else None) for r in rs for x in r]
                row.append(span(v, "{:.0f}") + f" ms ({sum(x is not None for x in v)}/{len(v)})")
        body.append(row)
    print("### Trouble\n")
    table(["Case"] + [NAMES[n] for n in names], body)


def lookup_table(names, R):
    body = [
        [label] + [span((get(r, *p) for r in R(n, "lookup")), f) for n in names]
        for label, p, f in (
            ("New link p50 (ms)", ("new", "p50"), "{:.2f}"),
            ("New link p99 (ms)", ("new", "p99"), "{:.2f}"),
            ("Known link p50 (ms)", ("again", "p50"), "{:.2f}"),
            ("16 at once (per second)", ("x16", "per_s"), "{:.0f}"),
            ("64 at once (per second)", ("x64", "per_s"), "{:.0f}"),
            ("CPU each (ms)", ("x16", "cpu_ms_each"), "{:.2f}"),
        )
    ]
    if any(R(n, "lookup") for n in names):
        print("### Direct links through the API\n")
        table(["Measure"] + [NAMES[n] for n in names], body)


def versus():
    data = list(rows("resolvers.jsonl"))
    if not data:
        return
    names = list(dict.fromkeys(d["system"] for d in data))
    print("## Resolvers, real services\n")

    def S(n, c):
        return [d for d in data if d["system"] == n and d["case"] == c]

    table(
        [
            "System",
            "Ready (ms)",
            "CPU to start (s)",
            "Idle PSS (MiB)",
            "PSS after the lookups (MiB)",
            "Rounds",
        ],
        [
            [
                n,
                span((d.get("ready_ms") for d in S(n, "start")), "{:.0f}"),
                span((d.get("start_cpu_s") for d in S(n, "start")), "{:.2f}"),
                span((get(d, "idle", "pss_mib") for d in S(n, "start"))),
                span((get(d, "after", "pss_mib") for d in S(n, "end"))),
                len(S(n, "start")),
            ]
            for n in names
        ],
    )
    cases = [c for c in dict.fromkeys(d["case"] for d in data) if c not in ("start", "end")]
    for label, key in (("time, p50 / max (ms), correct answers", "ms"), ("CPU each, median (ms)", "cpu_ms")):
        body = []
        for n in names:
            row = [n]
            for c in cases:
                rs = S(n, c)
                ok = [d[key] for d in rs if d["good"]]
                row.append(
                    "-"
                    if not rs
                    else f"0/{len(rs)}"
                    if not ok
                    else (
                        f"{med(ok):.0f} / {max(ok):.0f} ({len(ok)}/{len(rs)})"
                        if key == "ms"
                        else f"{med(ok):.0f}"
                    )
                )
            body.append(row)
        print(f"### Lookups: {label}\n")
        table(["System"] + cases, body)
    body = []
    for n in names:
        rs = S(n, "audio")
        if not rs:
            continue
        ok = [d for d in rs if d["good"]]
        v = sorted(d["ms"] + d["first_byte_ms"] for d in ok)
        again = [d["ms"] + d["first_byte_ms"] for d in S(n, "audio-again") if d["good"]]
        body.append(
            [
                n,
                span((d["ms"] for d in ok), "{:.0f}"),
                f"{med(v):.0f} / {max(v):.0f}" if v else "-",
                f"{med(again):.0f}" if again else "-",
                sum(d.get("tries", 1) > 1 for d in rs),
                f"{len(ok)}/{len(rs)}",
            ]
        )
    print("### From question to the first byte of music\n")
    table(
        [
            "System",
            "Address (ms)",
            "First byte, p50 / max (ms)",
            "Same track again (ms)",
            "Had to wait out a 403",
            "Fetched",
        ],
        body,
    )
    bad = collections.Counter(
        (d["system"], d["case"], (d.get("error") or d.get("fetch_error") or "no result")[:140])
        for d in data
        if d["case"] not in ("start", "end") and not d["good"]
    )
    if bad:
        print("### Errors\n")
        [print(f"- {n}, {c}, {k} times: `{e}`") for (n, c, e), k in bad.items()]
        print()


servers = list(rows("servers.jsonl"))
if servers:
    report(
        "Audio servers",
        [n for n in ("serenya", "lavalink", "nodelink") if any(d["system"] == n for d in servers)],
        servers,
    )
bots = list(rows("bots.jsonl"))
if bots:
    report(
        "Whole bots",
        [n for n in ("serenya", "red", "musicbot", "muse") if any(d["system"] == n for d in bots)],
        bots,
        server=False,
    )
versus()
