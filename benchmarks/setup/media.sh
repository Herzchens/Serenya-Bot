#!/bin/bash
# Makes the music in out/media: 15 minutes of pink noise and tones, no two Opus
# packets alike. The same ffmpeg gives the same bytes.
set -euo pipefail
mkdir -p /b/out/media /tmp/work && cd /tmp/work
ffmpeg -version | head -1
make() { # name seed base-frequency
  ffmpeg -v error -y \
    -f lavfi -i "anoisesrc=c=pink:r=48000:a=0.25:d=900:s=$2" \
    -f lavfi -i "anoisesrc=c=pink:r=48000:a=0.25:d=900:s=$(($2 + 7))" \
    -f lavfi -i "aevalsrc='0.2*sin(2*PI*$3*t)*(0.6+0.4*sin(2*PI*2*t))+0.12*sin(2*PI*$3*1.5*t)*(0.5+0.5*sin(2*PI*0.5*t))':s=48000:d=900" \
    -filter_complex "[0][1]join=inputs=2:channel_layout=stereo[n];[2]pan=stereo|c0=c0|c1=c0[t];[n][t]amix=inputs=2:normalize=0[a]" \
    -map "[a]" -bitexact "$1.wav"
  ffmpeg -v error -y -i "$1.wav" -c:a libopus -b:a 128k -vbr on -frame_duration 20 -bitexact "$1.webm"
  ffmpeg -v error -y -i "$1.webm" -map 0:a -c copy -f data "$1.raw"
  ffprobe -v error -show_entries packet=size -of csv=p=0 "$1.webm" | tr -d , > "$1.sizes"
  # Every packet with its length in front, for the listener to compare with.
  python3 - "$1" <<'P'
import struct, sys
name = sys.argv[1]
data, at, out, seen, count = open(name + ".raw", "rb").read(), 0, bytearray(), set(), 0
for line in open(name + ".sizes"):
    if not line.strip(): continue
    size = int(line); packet = data[at:at + size]; at += size
    out += struct.pack(">H", size) + packet; seen.add(packet); count += 1
assert at == len(data)
print(name, count, "packets,", len(seen), "different")
open(name + ".webm.packets", "wb").write(out)
P
  # Serenya is served the same file under a name that reveals no format.
  cp "$1.webm" "$1.weba"
  python3 /b/setup/untag.py "$1.webm" "$1-plain.webm"
}
make one 11 220
make two 23 330
ffmpeg -v error -y -i one.wav -c:a libmp3lame -b:a 192k -bitexact one.mp3
cp ./*.webm ./*.weba ./*.packets ./*.mp3 /b/out/media/
cd /b/out/media && sha256sum ./* | tee ../media.sha256
