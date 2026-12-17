#!/bin/bash
# A throwaway certificate authority, so that unmodified bots accept the stand-in
# for Discord. It is valid for 30 days and trusted only inside the containers.
set -euo pipefail
mkdir -p /b/out/certs && cd /b/out/certs
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=Benchmark CA" \
  -keyout ca.key -out ca.pem -addext basicConstraints=critical,CA:TRUE 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj "/CN=bench" -keyout server.key -out server.csr 2>/dev/null
names=DNS:voice.bench.test,IP:11.11.11.2,DNS:discord.com,DNS:*.discord.gg,DNS:*.discord.media,DNS:gist.githubusercontent.com
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 30 \
  -extfile <(printf 'subjectAltName=%s' "$names") -out server.crt 2>/dev/null
cat server.crt server.key > server.pem
cp /etc/ssl/certs/ca-certificates.crt public.crt
cat public.crt ca.pem > public-and-bench.crt
ls -l
