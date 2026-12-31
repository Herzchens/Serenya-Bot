"""Builds the release for Linux with the functions that run in functions.txt's order.

    python3 scripts/order/link.py [cargo options]      build target/release/serenya
    python3 scripts/order/link.py --learn PROGRAM RECORDING...

The system reads a program 64 KiB at a time. What a bot needs to play a song is
2 MiB of functions all over the 26 MiB of its code, and most of those came into
memory with them. Next to each other they do not take the rest along.

It is the same machine code, linked a second time. Names that a change of the
code or of a dependency took away are passed over, so functions.txt need not
follow each of them. To write it anew, make recordings of a PROGRAM with its
symbols, see record.c, and give those of what a bot does most first.
"""

import collections
import hashlib
import os
import pathlib
import re
import shlex
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
LIST = HERE / "functions.txt"
RELEASE = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", "target"), "release")
OUT = RELEASE / "serenya"


def run(*command, **options):
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True, **options).stdout


def short(names):
    """Hashes of the readable names, without what tells two builds of a crate apart."""
    lines = run("c++filt", input="\n".join(names)).splitlines()
    plain = (re.sub(r"\[[0-9a-f]{8,}\]", "", line) for line in lines)
    return [hashlib.sha256(line.encode()).hexdigest()[:8] for line in plain]


def learn(program, *recordings):
    names = dict.fromkeys(name for file in recordings for name in pathlib.Path(file).read_text().split())
    there = set(short(defined(program)))
    listed = [name for name in dict.fromkeys(short(names)) if name in there]
    LIST.write_text("".join(f"{name}\n" for name in listed), newline="\n")
    print(len(listed), "functions")


def defined(*files):
    lines = run("nm", "--quiet", "--defined-only", "--format=posix", *files).splitlines()
    return [fields[0] for line in lines if len(fields := line.split()) > 2 and fields[1] in "tTwW"]


def link(options):
    elsewhere = [option for option in options if option.split("=")[0] in ("--target-dir", "--target", "--profile")]
    if elsewhere:
        sys.exit(f"{elsewhere[0]} is not supported: set CARGO_TARGET_DIR for another directory")
    how = ["-C", "strip=none", "-C", "save-temps", "--print", "link-args"]
    # Cargo says nothing of a link that it does not have to do.
    pathlib.Path("src/main.rs").touch()
    said = run("cargo", "rustc", "--release", "--bin", "serenya", *options, "--", *how)
    words = shlex.split(next(line for line in said.splitlines() if ".rcgu.o" in line))
    start = next(i for i, word in enumerate(words) if "=" not in word)
    environment = os.environ | dict(word.split("=", 1) for word in words[:start])
    command = words[start:]
    if "-fuse-ld=lld" not in command:
        # Not what Rust uses for every system, but it comes with it.
        library = pathlib.Path(run("rustc", "--print", "target-libdir").strip())
        command += [f"-B{library.parent / 'bin/gcc-ld'}", "-fuse-ld=lld"]

    # The linker cannot place a name of which it drops one of two definitions.
    objects = [word for word in command if word.endswith((".o", ".rlib"))]
    single = {name for name, times in collections.Counter(defined(*objects)).items() if times == 1}
    present = [name for name in defined(OUT) if name in single]
    known = collections.defaultdict(list)
    for name, hashed in zip(present, short(present), strict=True):
        known[hashed].append(name)
    listed = LIST.read_text().splitlines()
    order = [name for hashed in listed for name in known.get(hashed, ())]
    found = len(known.keys() & set(listed))
    if found < len(listed) / 2:
        sys.exit(f"only {found} of {len(listed)} functions are left: make functions.txt anew")
    file = RELEASE / "order.txt"
    file.write_text("".join(f"{name}\n" for name in order))

    command[command.index("-o") + 1] = str(OUT)
    subprocess.run([*command, f"-Wl,--symbol-ordering-file={file}", "-Wl,--strip-all"], check=True, env=environment)
    print(f"{OUT}: {len(order)} functions in order, {len(listed) - found} not found")


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["--learn", *files]:
            learn(*files)
        case options:
            link(options)
