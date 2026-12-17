# Their own Dockerfile asks for Python 3.8, which the discord.py in their requirements no longer supports.
FROM python:3.12-slim-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends git ffmpeg libopus0 libffi-dev libsodium-dev gcc iputils-ping && rm -rf /var/lib/apt/lists/*
RUN git clone -q https://github.com/Just-Some-Bots/MusicBot /musicbot && cd /musicbot && git checkout -q 2861810cf33cedefc4e6331be0182f65f18bf807 && pip install --no-cache-dir -r requirements.txt
WORKDIR /musicbot/config
# Their example settings, except: no playlist of its own, nothing kept on disk,
# full volume as the others have it, and everybody may do everything.
RUN tr -d '\r' < example_options.ini | sed -E \
    -e 's/^Token *=.*/Token = fake1/' -e 's/^OwnerID *=.*/OwnerID = 5000/' -e 's/^DefaultVolume *=.*/DefaultVolume = 1.0/' \
    -e 's/^(SaveVideos|AutoSummon|UseAutoPlaylist|AutoPause|PersistentQueue) *=.*/\1 = no/' > options.ini
RUN tr -d '\r' < example_permissions.ini | sed -E \
    -e 's/^(CommandWhitelist|CommandBlacklist|Extractors) *=.*/\1 =/' -e 's/^MaxSongLength *=.*/MaxSongLength = 0/' \
    -e 's/^(InstaSkip|Remove|SummonNoVoice|SkipLooped) *=.*/\1 = yes/' > permissions.ini
WORKDIR /musicbot
CMD ["python3", "run.py", "--no-checks"]
