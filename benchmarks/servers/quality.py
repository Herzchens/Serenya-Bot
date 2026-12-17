"""quality.py ONE.mp3 CAPTURE.hex...: how close the sound each system sent is to its source file.

The captured Opus packets are decoded with libopus and laid over the same stretch of the MP3 decoded by ffmpeg.
snr_db: waveform difference after matching delay and volume; spectral_db: mean difference of the 1/3-octave levels."""

import ctypes
import json
import subprocess
import sys
import numpy as np

opus = ctypes.CDLL("libopus.so.0")
opus.opus_decoder_create.restype = ctypes.c_void_p
ref = (
    np.frombuffer(
        subprocess.run(
            ["ffmpeg", "-v", "error", "-i", sys.argv[1], "-f", "f32le", "-ar", "48000", "-ac", "2", "-"],
            capture_output=True,
            check=True,
        ).stdout,
        "<f4",
    )
    .reshape(-1, 2)
    .astype(np.float64)
)


def decode(path):
    data = bytes.fromhex(open(path).read())
    e = ctypes.c_int()
    d = ctypes.c_void_p(opus.opus_decoder_create(48000, 2, ctypes.byref(e)))
    out, sizes = [], []
    buf = (ctypes.c_float * (5760 * 2))()
    i = 0
    while i < len(data):
        n = int.from_bytes(data[i : i + 2], "big")
        p = data[i + 2 : i + 2 + n]
        i += 2 + n
        sizes.append(n)
        got = opus.opus_decode_float(d, p, n, buf, 5760, 0)
        assert got > 0, got
        out.append(np.ctypeslib.as_array(buf)[: got * 2].reshape(-1, 2).copy())
    return np.concatenate(out).astype(np.float64), sizes


def levels(x):
    s = np.zeros(4097)
    w = np.hanning(8192)
    for k in range(0, len(x) - 8192, 4096):
        s += np.abs(np.fft.rfft(x[k : k + 8192] * w)) ** 2
    f = np.fft.rfftfreq(8192, 1 / 48000)
    c = 1000 * 2 ** (np.arange(-13, 14) / 3)
    return c, np.array(
        [10 * np.log10(s[(f >= a / 2 ** (1 / 6)) & (f < a * 2 ** (1 / 6))].sum() + 1e-9) for a in c]
    )


for path in sys.argv[2:]:
    if not open(path).read(4):
        print(json.dumps({"file": path.split("/")[-1], "error": "nothing was heard"}))
        continue
    x, sizes = decode(path)
    x = x[4800:]
    x = x[: len(x) - 960]
    mono, rm = x.mean(1), ref.mean(1)
    n = len(mono) + len(rm)
    n = 1 << (n - 1).bit_length()
    probe = mono[: 48000 * 3]
    c = np.fft.irfft(np.fft.rfft(rm, n) * np.conj(np.fft.rfft(probe, n)), n)[: len(rm) - len(probe)]
    energy = np.cumsum(np.r_[0, rm**2])
    e = energy[len(probe) : len(probe) + len(c)] - energy[: len(c)]
    at = int(np.argmax(c / np.sqrt(e + 1e-3)))
    m = min(len(x), len(ref) - at)
    x, r = x[:m], ref[at : at + m]
    g = (x * r).sum() / (r * r).sum()
    noise = x - g * r
    snr = 10 * np.log10(((g * r) ** 2).sum() / (noise**2).sum())
    fc, a = levels(x.mean(1))
    _, b = levels(g * r.mean(1))
    loud = b > b.max() - 60
    print(
        json.dumps(
            {
                "file": path.split("/")[-1],
                "seconds": round(m / 48000, 1),
                "from_s": round(at / 48000, 2),
                "kbps": round(sum(sizes) * 8 / len(sizes) / 20, 1),
                "gain_db": round(20 * np.log10(abs(g)), 2),
                "snr_db": round(snr, 2),
                "spectral_db": round(float(np.abs(a - b)[loud].mean()), 2),
                "worst_band": [
                    round(float(fc[loud][np.argmax(np.abs(a - b)[loud])])),
                    round(float((a - b)[loud][np.argmax(np.abs(a - b)[loud])]), 2),
                ],
            }
        )
    )
