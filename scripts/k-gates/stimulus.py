"""Write the gates' audio-input stimulus: 4 s, 48 kHz, mono 32-bit float WAV.

Four decaying triangle notes of 218, 163, 145 and 109 samples per cycle
(about 220, 294, 331 and 440 Hz) start every 250 ms and decay by 0.99985 a
sample, overlapping as a played chord would; that second is written four
times over. Built from integer phases,
divisions and multiplications only (the decay is a running product, not
`**`, which calls the platform's `pow`), so it is the same bytes on every
machine.

Usage: python3 scripts/k-gates/stimulus.py <out.wav>
"""
import struct
import sys

SR, N, TIMES = 48000, 48000, 4
NOTES = [(0, 218), (12000, 163), (24000, 145), (36000, 109)]

data = bytearray()
amp = [0.4] * len(NOTES)
for n in range(N):
    x = 0.0
    for i, (onset, period) in enumerate(NOTES):
        if n >= onset:
            k = n - onset
            p = (k % period) / period
            x += (1.0 - 4.0 * abs(p - 0.5)) * amp[i]
            amp[i] *= 0.99985
    data += struct.pack("<f", x)
data *= TIMES

fmt = struct.pack("<IHHIIHH", 16, 3, 1, SR, SR * 4, 4, 32)
with open(sys.argv[1], "wb") as f:
    f.write(b"RIFF" + struct.pack("<I", 4 + 4 + len(fmt) + 8 + len(data)) + b"WAVE")
    f.write(b"fmt " + fmt + b"data" + struct.pack("<I", len(data)) + data)
