# Benchmarks

Measures Serenya and [Resonare](https://github.com/Herzchens/resonare) next to other projects, all in the same way:

| Command | Compares | With |
| --- | --- | --- |
| `servers` | Serenya, Lavalink, NodeLink | a stand-in for Discord's voice servers, offline |
| `bots` | Serenya, Red, MusicBot, Muse | a stand-in for all of Discord, offline |
| `resolvers` | Resonare, yt-dlp (library and command line), NewPipe Extractor, YoutubeExplode, YouTube.js, kkdai/youtube, Lavalink, NodeLink | the real YouTube and SoundCloud |

No Discord account or token is needed. The others run as published, with the settings in this folder. Their versions are in the Dockerfiles and in `bench.py`.

## Run it

You need Docker with Linux containers and cgroup v2 (Docker Desktop works), an x86-64 machine with at least 4 CPUs, Python 3.10 or newer, and git. Close everything else that uses the CPU.

```sh
python bench.py setup             # tool image, network, music, certificates
python bench.py build             # builds or pulls everything; name systems to get only those
python bench.py servers
python bench.py bots
python bench.py resolvers
python bench.py report > report.md
```

A quick look at one system:

```sh
python bench.py build serenya
python bench.py servers serenya --phase start --rounds 1
```

`build` measures the current commit of this repository. `--serenya REV` and `--resonare REV` choose others. `python bench.py COMMAND --help` lists the rest, including `memory` (what is still held after everyone left) and `quality` (how close re-encoded sound is to its source).

Every run adds rows to `out/results/*.jsonl`. Use `--first N` to number further rounds. `report` reads all rows there, so move old files away before you measure something new.

`python bench.py hot` writes `out/hot-functions.txt`: the functions that ran while Serenya was idle, passed Opus through and re-encoded MP3. A release build for Linux puts those next to each other, which saves about 3 MiB. Copy the file over `hot-functions.txt` in the repository after large changes to the code or its dependencies.

## What is measured

- **start**: time from the first process to ready, with a cold and a warm disk cache, the first track after that, and 15 idle seconds.
- **commands**: play, replay, skip, seek, pause, resume, filter and stop, from sending the command to the answer and to the first packet that sounds different.
- **load**: 10 to 600 players passing Opus through, then 10 to 300 re-encoding MP3. Bots go up to 50. A stage that delivers less than 97% of the packets is the last.
- **limits**: 25 players with half a CPU and 512 MiB, then with a quarter and 256 MiB.
- **trouble**: the music server stalls, drops connections, answers 503 once or has no such file.
- **lookup**: direct links through the audio server's API. Serenya has no such API.

`listener/` is both the music server and the voice server. It decrypts every RTP packet and compares it with the packets of the source file, so silence put in for missing music does not count as delivered. CPU and memory come from the cgroup and `/proc` of the whole container, seen from outside. Memory is PSS. Each system gets CPU 0 and 1, the measuring side 2 and 3, and the order changes every round.

## Know before you compare

- The groups do different work. An audio server leaves Discord's commands and gateway to its client. A bot does all of it, so compare bots with bots.
- Serenya is built from source with `serenya/measure.patch`, which lets it use the stand-in instead of discord.com and reach a private address. The patch is applied to a copy in `out/src` and is not in any release. The build has no PGO or BOLT.
- NodeLink's rate, flood and admission limits are turned off. They would reject the test itself.
- MusicBot's commands are sent as text, and it has no filter or stop command. Muse has no filters.
- Voice runs without DAVE encryption.
- `resolvers` depends on your address, the hour and what the services do that day. Rows from different days do not compare.
- The numbers are only good on one machine against each other. Run at least three rounds.

## Safety

The measuring container is privileged, shares the host's process list and controls Docker, because it reads the cgroups of other containers and empties the disk cache between cold starts. Run it on a machine you can spare, not on a server in use. The certificate authority made by `setup` is trusted only inside the test containers.

To clean up, delete `out/`, the Docker network `serenya-bench`, the volumes `serenya-bench-target` and `serenya-bench-cargo`, and the images that start with `serenya-bench`.
