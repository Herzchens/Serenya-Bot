FROM python:3.11-slim-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends openjdk-17-jre-headless git && rm -rf /var/lib/apt/lists/* && pip install --no-cache-dir Red-DiscordBot==3.5.26
RUN redbot-setup --no-prompt --instance-name bench --data-path /data --backend json
# What the bot would fetch on its first start; the test network has no internet.
RUN mkdir -p /data/cogs/Audio && python -c "from redbot.cogs.audio.manager import ServerManager as S; import urllib.request as u; print(S.LAVALINK_DOWNLOAD_URL); u.urlretrieve(S.LAVALINK_DOWNLOAD_URL, '/data/cogs/Audio/Lavalink.jar')"
# Plain links are off by default, and the YouTube plugin cannot be fetched offline.
RUN echo '{"2711759130": {"GLOBAL": {"schema_version": 3, "restrict": false, "yaml": {"lavalink": {"server": {"sources": {"youtube": false}}}}}}}' > /data/cogs/Audio/settings.json
# As after a first start with the audio cog loaded by its owner; a very first start loads none.
RUN echo '{"0": {"GLOBAL": {"packages": ["audio"], "last_system_info": {"python_version": [3, 11], "machine": "x86_64", "system": "Linux"}}}}' > /data/core/settings.json
CMD ["redbot", "bench", "--no-prompt", "--token", "fake1", "--prefix", "!", "--owner", "5000"]
