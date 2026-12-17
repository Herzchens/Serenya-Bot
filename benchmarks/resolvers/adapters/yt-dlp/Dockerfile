FROM denoland/deno:bin AS deno
FROM python:3.14-slim-bookworm
COPY --from=deno /deno /usr/local/bin/deno
RUN pip install --no-cache-dir "yt-dlp[default]==2026.12.12"
COPY adapter.py /adapter.py
CMD ["python3", "/adapter.py"]
