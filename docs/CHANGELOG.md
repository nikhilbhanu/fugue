# Changelog

## 0.8.2

The first public release.

Where the gates stand, measured with rustc 1.101.0 and Faust 2.85.5 on macOS, Apple silicon:

- **K-Golden:** 140 renders, one for each `.fugue` file in the repository, each held to its hash.
- **K-Oracle:** each stage against its Faust reference at its tier: 100 dB, or 120 dB for a linear stage, and
  0.1 dB in magnitude. What reads lower is a row in `DIVERGENCES.md`.
- **K-RT:** the real-time sanitizer over every example and library item.
- **K-WASM-Parity:** the browser's engine renders the same bits as the native one in 22 renders, and agrees with it
  over 38 recorded sessions.
- **K-LOC:** the engine counts 16,568 lines, under a cap of 17,000.
- **The board:** 389,171 bytes of program memory, under a cap of 390,000.

From here on, a golden hash, a stimulus, a threshold or a cap that moves is a row in this file, naming what moved
and why.
