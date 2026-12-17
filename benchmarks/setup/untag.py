"""untag.py IN.webm OUT.webm: the same file with its Tags element turned into padding.

ffmpeg writes a tag without a value, which the lavaplayer 1.5.6 behind Red cannot read. YouTube's files have no tags."""

import sys

d = bytearray(open(sys.argv[1], "rb").read())
n = 0
i = 0
while (i := d.find(b"\x12\x54\xc3\x67", i)) >= 0:
    first = d[i + 4]
    w = 9 - first.bit_length()
    size = int.from_bytes(d[i + 4 : i + 4 + w], "big") & ((1 << 7 * w) - 1)
    if 10 < size < 4096:
        body = 4 + w + size - 9
        d[i : i + 9] = b"\xec" + (body | 1 << 56).to_bytes(8, "big")
        d[i + 9 : i + 9 + body] = bytes(body)
        n += 1
    i += 4
assert n == 1, n
open(sys.argv[2], "wb").write(d)
