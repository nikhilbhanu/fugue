# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "scipy", "soundfile", "pyloudnorm", "matplotlib"]
# ///
"""Known answers for the tone measurements in `tone_try.py`.

    uv run selftest_tone.py [-k name]

Each case is a tiny tone whose answer follows from its text, put through the
same probes as a real tone. Prints one line per check and exits 1 if any
fails. Run it after changing a measurement, before trusting it on a patch.
"""
import argparse
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import tone_try as T  # noqa: E402

lookup = T.lookup
NONE = "none"

# name, body of `process main(in: audio)`, checks as (field, low, high) or
# (field, "none"). Where a value is derived, the comment says how.
CASES = [
    ("dry", "out = in", [
        ("alias.worst_db", 100, None),            # nothing inharmonic at all
        ("harmonics_dbc.hard.h2", None, -100), ("harmonics_dbc.hard.h3", None, -100),
        ("imd.products_db", None, -90),
        ("echo.left.ms", NONE), ("echo.left.direct_db", -0.2, 0.2),
        ("mod.left.am_depth_db", None, 0.1), ("mod.left.pm_depth_cents", None, 0.5),
        ("mod.left.am_rate_hz", NONE), ("mod.left.pm_rate_hz", NONE),
        ("touch.centroid_ratio", 0.98, 1.02), ("touch.squash_db", -0.2, 0.2), ("squash_db", -0.2, 0.2),
        ("onset.peak_ms", 0, 20), ("sag.dip_db", None, 0.5),
        ("echo.left.rt60_s", NONE),
        ("release.after_vs_during_db", None, -60), ("release.swell_db", None, 0.5),
        ("click.worst_dbc", NONE), ("click.unread", 0, 0),
    ]),
    # a bare switch on the gain, 0.3 to 1 at the sine's crest: a jump of 0.7
    # of the settled peak, of which the band above 2 kHz keeps about half
    ("switch", "on = param.step(0.0, 1.0) 1.0\n    out = in * (0.3 + 0.7 * on)", [
        ("click.on.dbc", -12, -3), ("click.on.over_db", 60, None), ("click.worst_dbc", -12, -3),
    ]),
    # the same move behind the engine's smoother is not probed, and says so
    ("knob", "g = param.lin(0.0, 1.0) 0.5 |> smooth(20ms)\n    out = in * g", [
        ("click.worst_dbc", NONE), ("click.g", NONE), ("click.unread", 0, 0),
    ]),
    # the switch under a square wave of its own making: nothing stands out
    ("switch-fuzz", "on = param.step(0.0, 1.0) 1.0\n    out = clamp(in * 4000.0, -0.1, 0.1) * (0.9 + 0.1 * on)", [
        ("click.on.over_db", None, 6), ("click.worst_dbc", NONE),
    ]),
    ("delay-250", "out = in |> delay(250ms)", [
        ("echo.left.ms", 249.5, 250.5), ("echo.right.ms", 249.5, 250.5),
        ("echo.left.db", -0.5, 0.5), ("echo.left.direct_db", NONE),
    ]),
    # one delay per side, with a fifth of each bled across: the louder one wins
    ("stereo-echo", "out = (in * 0.7 + (in |> delay(352ms)) + (in |> delay(523ms)) * 0.2,\n           in * 0.7 + (in |> delay(523ms)) + (in |> delay(352ms)) * 0.2)", [
        ("echo.left.ms", 351.5, 352.5), ("echo.right.ms", 522.5, 523.5),
        ("echo.left.direct_db", -3.6, -2.6),  # 0.7 is -3.1 dB
        ("echo.left.db", -0.5, 0.5), ("echo.left.repeats", None, None),
    ]),
    # a feedback of 0.5 is -6.02 dB per repeat
    ("delay-fb", "out = in |> delay_fb(300ms, 0.5)", [
        ("echo.left.ms", 299.5, 300.5), ("echo.left.drop_db", 5.5, 6.5),
    ]),
    # 6.02 dB every 100 ms is 60 dB in 0.997 s
    ("rt60-1s", "out = in |> delay_fb(100ms, 0.5)", [
        ("echo.left.rt60_s", 0.9, 1.1), ("sustain.sustain_s", 0.0, None),
    ]),
    # 1 +- 0.5: index 0.5, peak to trough 20*log10(1.5/0.5) = 9.54 dB
    ("tremolo-4hz", "out = in * (1.0 + 0.5 * sine(4Hz))", [
        ("mod.left.am_rate_hz", 3.92, 4.08), ("mod.left.am_depth", 0.45, 0.55),
        ("mod.left.am_depth_db", 8.6, 10.5), ("mod.left.am_rise_fraction", 0.45, 0.55),
        ("mod.left.pm_depth_cents", None, 1.0),
    ]),
    # delay swinging +-1 ms at 2 Hz: 220 Hz * 1 ms * 2 pi * 2 Hz = 1.26 % = 21.6 cents
    ("vibrato-2hz", "out = in |> delay(10ms + sine(2Hz) * 1ms)", [
        ("mod.left.pm_rate_hz", 1.96, 2.04), ("mod.left.pm_depth_cents", 19.4, 23.8),
        ("mod.left.pm_rise_fraction", 0.45, 0.55), ("mod.left.am_depth_db", None, 0.5),
    ]),
    # a ramp in the delay: pitch sits low for the whole ramp, then jumps
    ("lopsided", "out = in |> delay(10ms + phasor(2Hz) * 1ms)", [
        ("mod.left.pm_rate_hz", 1.96, 2.04), ("mod.left.pm_rise_fraction", None, 0.25),
    ]),
    # x + 0.5 x^2 on A sin: H2 = A/4 of the fundamental, so -30.0 dBc at
    # A = -18 dBFS and -18.0 at -6. On two tones of A/2 each the 55 Hz
    # difference and 275 Hz sum are each A/4 of a tone: -33.0 dB against
    # both tones, -30.0 together.
    ("square-law", "out = in + 0.5 * in * in", [
        ("harmonics_dbc.firm.h2", -30.5, -29.5), ("harmonics_dbc.hard.h2", -18.5, -17.5),
        ("harmonics_dbc.firm.h3", None, -100),
        ("imd.difference_db", -33.5, -32.5), ("imd.products_db", -30.5, -29.5),
    ]),
    # hard clipping with no oversampling must alias
    ("hard-clip", "out = clamp(in * 8.0, -0.1, 0.1)", [
        ("alias.worst_db", None, 60), ("harmonics_dbc.hard.h3", -20, None),
        ("harmonics_dbc.hard.h2", None, -80),
    ]),
    ("gain-2", "out = in * 2.0", [
        ("sustain.sustain_s", 0.5, 0.75),  # dry reads 0.56
        ("touch.squash_db", -0.2, 0.2), ("onset.peak_ms", 0, 20), ("sag.dip_db", None, 0.5),
    ]),
    ("gate", "out = in * clamp(((in |> env_follow(12ms)) - 0.002) * 400.0, 0.0, 1.0)", [
        ("gate.noise_out_db", None, -110), ("gate.note_out_db", -40.5, -39.5),  # dry reads -40.0
    ]),
    # gain that falls as the level rises and never comes back: a dip, no recovery
    ("compressor", "out = in * (1.0 - 0.5 * clamp((in |> env_follow(30ms)) * 4.0, 0.0, 1.0))", [
        ("sag.dip_db", 1.0, None), ("sag.recover_db", None, 0.5),
    ]),
    # the stop is still on its way 0.2 to 0.7 s after playing ends
    ("delay-1s", "out = in |> delay(1000ms)", [
        ("release.after_vs_during_db", -1.0, 1.0),
    ]),
    # copies 6 and 12 dB louder at 40 and 80 ms: a rising onset
    ("rising", "out = in * 0.25 + (in |> delay(40ms)) * 0.5 + (in |> delay(80ms))", [
        ("onset.peak_ms", 78, 100), ("onset.rise_db", 6, None), ("onset.attack_ms", 78, 100),
    ]),
    # a filter that opens with level: harder notes come out brighter
    ("env-filter", "out = in |> lpf(1Hz * (300.0 + 40000.0 * (in |> env_follow(20ms))), 0.7)", [
        ("touch.centroid_ratio", 1.3, None),
    ]),
]


def check(m, row):
    field, *want = row
    v = lookup(m, field)
    if want == [NONE]:
        return v is None, v, "null"
    lo, hi = want
    ok = v is not None and (lo is None or v >= lo) and (hi is None or v <= hi)
    if lo is None and hi is None:
        ok = True
    return ok, v, f"[{lo}, {hi}]"


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("-k", help="run only cases whose name contains this")
    a = ap.parse_args()
    failed = 0
    for name, body, rows in CASES:
        if a.k and a.k not in name:
            continue
        m = T.measure_tone("process main(in: audio) {\n    %s\n}\n" % body, f"selftest-{name}")
        for row in rows:
            ok, v, want = check(m, row)
            failed += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {name:12} {row[0]:32} {v!s:>10}  want {want}")
    print(f"{failed} failed")
    sys.exit(1 if failed else 0)
