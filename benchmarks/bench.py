#!/usr/bin/env python3
"""Compares Serenya and Resonare with other music bots, audio servers and resolvers.

Needs Docker with Linux containers and cgroup v2, at least 4 CPUs, and git.
Everything it makes goes to out/ beside this file. See README.md."""

import argparse
import os
import pathlib
import re
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
OUT = HERE / "out"
NETWORK, IMAGE = "serenya-bench", "serenya-bench"
LAVALINK = "ghcr.io/lavalink-devs/lavalink:4.3.0"
SERVERS = ["serenya", "lavalink", "nodelink"]
BOTS = ["serenya", "red", "musicbot", "muse"]
RESOLVERS = [
    "resonare",
    "yt-dlp",
    "yt-dlp-cli",
    "newpipe",
    "youtubeexplode",
    "youtube.js",
    "kkdai",
    "lavalink",
    "nodelink",
]
PULLED = {
    "lavalink": LAVALINK,
    "nodelink": "ghcr.io/performanc/nodelink:3.10.0",
    "muse": "ghcr.io/museofficial/muse:2.12.2",
}
ADAPTERS = ["yt-dlp", "newpipe", "youtubeexplode", "youtube.js", "kkdai"]
PHASES = ["start", "commands", "load", "limits", "trouble", "lookup"]


def run(*command, **options):
    print("+", *command, flush=True)
    return subprocess.run([str(c) for c in command], check=True, **options)


def docker(*arguments):
    # Git Bash on Windows would rewrite the paths inside the container.
    run("docker", *arguments, env=dict(os.environ, MSYS_NO_PATHCONV="1"))


def tool(*command, caches=False):
    """Runs something in the tool image, with this folder at /b."""
    volumes = (
        ["-v", "serenya-bench-target:/target", "-v", "serenya-bench-cargo:/usr/local/cargo/registry"]
        if caches
        else []
    )
    docker("run", "--rm", "-v", f"{HERE.as_posix()}:/b", *volumes, IMAGE, *command)


def meter(script, *arguments, network=NETWORK, **variables):
    """Runs a measuring script on CPU 2 and 3; what it measures gets CPU 0 and 1."""
    address = ["--ip", "11.11.11.2"] if network == NETWORK else []
    settings = [x for k, v in variables.items() if v for x in ("-e", f"{k}={v}")]
    (OUT / "results").mkdir(parents=True, exist_ok=True)
    # What an interrupted run left behind still holds its address.
    left = ["docker", "ps", "-aq", "--filter", "name=^serenya-bench-"]
    left = subprocess.run(left, capture_output=True, text=True, check=True).stdout.split()
    if left:
        docker("rm", "-f", *left)
    docker(
        "run",
        "--rm",
        "--name",
        "serenya-bench-meter",
        "--privileged",
        "--pid",
        "host",
        "--cgroupns",
        "host",
        "--network",
        network,
        *address,
        "--cpuset-cpus",
        "2,3",
        "--ulimit",
        "nofile=65536:65536",
        "-v",
        "/var/run/docker.sock:/var/run/docker.sock",
        "-v",
        f"{HERE.as_posix()}:/b",
        "-e",
        f"BENCH_HOST={HERE.as_posix()}",
        "-e",
        "PYTHONUNBUFFERED=1",
        *settings,
        IMAGE,
        "python3",
        f"/b/{script}",
        *arguments,
    )


def setup(_):
    docker("build", "-t", IMAGE, HERE / "setup")
    exists = subprocess.run(["docker", "network", "inspect", NETWORK], capture_output=True).returncode == 0
    if not exists:
        docker("network", "create", "--internal", "--subnet", "11.11.11.0/24", NETWORK)
    tool("bash", "/b/setup/media.sh")
    tool("bash", "/b/setup/certs.sh")
    docker("pull", "-q", LAVALINK)
    store = "rm -f /c/trust.jks; keytool -importcert -noprompt -alias bench -file /c/ca.pem -keystore /c/trust.jks -storetype JKS -storepass changeit && chmod 644 /c/trust.jks"
    docker(
        "run",
        "--rm",
        "-u",
        "root",
        "--entrypoint",
        "sh",
        "-v",
        f"{(OUT / 'certs').as_posix()}:/c",
        LAVALINK,
        "-c",
        store,
    )
    tool("bash", "/b/setup/build.sh", "listener", caches=True)


def checkout(name, origin, revision):
    """A clean checkout under out/src, leaving the origin alone."""
    to = OUT / "src" / name
    if not to.exists():
        run("git", "clone", "-q", "--no-checkout", "-c", "core.autocrlf=false", origin, to)
    run("git", "-C", to, "fetch", "-q", origin, revision)
    run("git", "-C", to, "checkout", "-q", "--force", "--detach", "FETCH_HEAD")
    run("git", "-C", to, "log", "-1", "--oneline")
    return to


def sources(options):
    serenya = checkout("Serenya-Bot", HERE.parent, options.serenya)
    run("git", "-C", serenya, "apply", "--index", HERE / "serenya" / "measure.patch")
    # Older commits of Serenya name the one they were built with in a file.
    pin = serenya / ".github" / "resonare.rev"
    if pin.exists():
        shipped = pin.read_text().strip()
    else:
        lock = (serenya / "Cargo.lock").read_text()
        shipped = "v" + re.search(r'name = "resonare"\nversion = "(.+)"', lock)[1]
    checkout("resonare", options.resonare_from, options.resonare or shipped)


def build(options):
    # The command line of yt-dlp comes in the same image as the library.
    wanted = sorted({s.removesuffix("-cli") for s in options.system or {*SERVERS, *BOTS, *RESOLVERS}})
    ours = [s for s in ("serenya", "resonare") if s in wanted]
    if ours:
        sources(options)
        tool("bash", "/b/setup/build.sh", *ours, caches=True)
    if "resonare" in ours:
        # In an image like the others: a file of the host is slower to start.
        recipe = HERE / "resolvers" / "adapters" / "resonare" / "Dockerfile"
        docker("build", "-q", "-t", "serenya-bench-resonare", "-f", recipe, OUT / "bin")
    for s in wanted:
        if s in PULLED:
            docker("pull", "-q", PULLED[s])
        elif s in ("red", "musicbot"):
            docker("build", "-q", "-t", f"serenya-bench-{s}", HERE / "servers" / "bots" / s)
        elif s in ADAPTERS:
            docker(
                "build",
                "-q",
                "-t",
                f"serenya-bench-{s}",
                HERE / "resolvers" / "adapters" / s,
            )


def rounds(file, names, options, **variables):
    for r in range(options.first, options.first + options.rounds):
        meter(
            "servers/drive.py",
            f"/b/out/results/{file}",
            r,
            *names,
            PHASES=",".join(options.phase or PHASES),
            **variables,
        )


def servers(options):
    rounds("servers.jsonl", options.system or SERVERS, options)


def bots(options):
    options.phase = options.phase or ["start", "commands", "load"]
    rounds("bots.jsonl", options.system or BOTS, options, BOTS=1)


def resolvers(options):
    meter(
        "resolvers/versus.py",
        "/b/out/results/resolvers.jsonl",
        options.first + options.rounds,
        *(options.system or RESOLVERS),
        network="bridge",
        FROM=options.first,
    )


def memory(options):
    for s in options.system or SERVERS:
        meter("servers/after.py", "/b/out/results/memory.jsonl", s, options.players, options.cycles, 90)


def hot(options):
    sources(options)
    tool("env", "CARGO_PROFILE_RELEASE_STRIP=none", "bash", "/b/setup/build.sh", "listener", "serenya", caches=True)
    meter("servers/hot.py", "/b/out/hot-functions.txt")


def quality(_):
    captures = sorted(p.name for p in (OUT / "results").glob("quality-*.hex"))
    if not captures:
        sys.exit("nothing captured yet: run the load phase of `servers` first")
    tool(
        "python3", "/b/servers/quality.py", "/b/out/media/one.mp3", *(f"/b/out/results/{c}" for c in captures)
    )


def report(_):
    subprocess.run([sys.executable, HERE / "report.py", OUT / "results"], check=True)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    commands = parser.add_subparsers(required=True, metavar="COMMAND")

    def command(function, text, known=None):
        c = commands.add_parser(function.__name__, help=text, description=text)
        c.set_defaults(function=function)
        if known:
            c.add_argument("system", nargs="*", help=f"default: all of {', '.join(known)}")
            c.set_defaults(known=known)
        return c

    command(setup, "make the tool image, network, music, certificates and the listener")
    c = command(build, "build or pull the systems to compare", sorted({*SERVERS, *BOTS, *RESOLVERS}))
    ours = [c, command(hot, "which functions run while music plays, to renew hot-functions.txt")]
    for c in ours:
        c.add_argument(
            "--serenya", default="HEAD", metavar="REV", help="commit of this repository (default: HEAD)"
        )
        c.add_argument("--resonare", metavar="REV", help="commit of Resonare to measure (default: the one Serenya uses)")
        c.add_argument(
            "--resonare-from",
            default="https://github.com/Herzchens/resonare",
            metavar="REPO",
            help="where to fetch Resonare",
        )
    for function, text, known in (
        (servers, "Serenya and audio servers: start, commands, load, limits, trouble, lookup", SERVERS),
        (bots, "whole bots, through commands from a stand-in Discord", BOTS),
        (resolvers, "resolvers against the real YouTube and SoundCloud", RESOLVERS),
    ):
        c = command(function, text, known)
        c.add_argument("--rounds", type=int, default=3)
        c.add_argument(
            "--first",
            type=int,
            default=0,
            metavar="N",
            help="number of the first round, to add to earlier ones",
        )
        if function is not resolvers:
            c.add_argument(
                "--phase", action="append", choices=PHASES, help="only this phase; can be repeated"
            )
    c = command(memory, "memory still held after everyone left, cycle after cycle", SERVERS)
    c.add_argument("--players", type=int, default=200)
    c.add_argument("--cycles", type=int, default=3)
    command(quality, "how close re-encoded sound is to its source")
    command(report, "print the results as Markdown tables")
    options = parser.parse_args()
    unknown = set(getattr(options, "system", [])) - set(getattr(options, "known", []))
    if unknown:
        parser.error(f"unknown system: {', '.join(sorted(unknown))}; known: {', '.join(options.known)}")
    try:
        options.function(options)
    except subprocess.CalledProcessError as e:
        sys.exit(f"failed with {e.returncode}: {e.cmd[0]} {e.cmd[1]}")


if __name__ == "__main__":
    main()
