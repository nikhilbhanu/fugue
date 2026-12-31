//! Stereo (docs/DESIGN.md §17): channel arity lives in the frontend and a
//! stereo signal monomorphizes to a pair of mono nodes over the scalar IR. A
//! mono → stereo stage (`pan`) gives a process a second output, making it a
//! stereo voice; the arrangement mixes it channel-wise into the stereo master.
//!
//! These render through the arrangement engine (`fugue_wasm::Engine`) and check
//! the L/R image actually moves — the proof that the two channels carry
//! distinct signal, not a duplicated mono.

use fugue_wasm::Engine;

/// Render `secs` seconds, returning per-channel sample vectors `(left, right)`.
fn render_stereo(eng: &mut Engine, sr: u32, secs: usize) -> (Vec<f32>, Vec<f32>) {
    let oa = eng.output_arity();
    assert_eq!(oa, 2, "expected a stereo (2-channel) patch, got {oa} channels");
    let block = 128;
    let frames = (secs * sr as usize) / block;
    let mut buf = vec![0.0_f32; block * oa];
    let (mut l, mut r) = (Vec::new(), Vec::new());
    for _ in 0..frames {
        eng.step_block(&mut buf);
        for frame in buf.chunks(oa) {
            l.push(frame[0]);
            r.push(frame[1]);
        }
    }
    (l, r)
}

fn rms(xs: &[f32]) -> f32 {
    (xs.iter().map(|x| x * x).sum::<f32>() / xs.len().max(1) as f32).sqrt()
}

#[test]
fn pan_right_puts_more_energy_in_the_right_channel() {
    let src = "tempo = 120bpm\nprocess tone() { out = sine(220Hz) * 0.3 |> pan(0.8) }\ntone -> out\n";
    let mut eng = Engine::try_new(src).expect("compiles + builds");
    let (l, r) = render_stereo(&mut eng, 48_000, 1);
    let (lr, rr) = (rms(&l), rms(&r));
    assert!(rr > 0.01, "right channel should carry the panned tone (rms {rr})");
    assert!(rr > lr * 2.0, "pan(0.8) should bias right: L={lr:.4} R={rr:.4}");
}

#[test]
fn pan_left_puts_more_energy_in_the_left_channel() {
    let src = "tempo = 120bpm\nprocess tone() { out = sine(220Hz) * 0.3 |> pan(-0.8) }\ntone -> out\n";
    let mut eng = Engine::try_new(src).expect("compiles + builds");
    let (l, r) = render_stereo(&mut eng, 48_000, 1);
    let (lr, rr) = (rms(&l), rms(&r));
    assert!(lr > 0.01, "left channel should carry the panned tone (rms {lr})");
    assert!(lr > rr * 2.0, "pan(-0.8) should bias left: L={lr:.4} R={rr:.4}");
}

#[test]
fn pan_centre_is_balanced_and_equal_power() {
    let src = "tempo = 120bpm\nprocess tone() { out = sine(220Hz) * 0.3 |> pan(0) }\ntone -> out\n";
    let mut eng = Engine::try_new(src).expect("compiles + builds");
    let (l, r) = render_stereo(&mut eng, 48_000, 1);
    let (lr, rr) = (rms(&l), rms(&r));
    // Equal-power centre: both channels at cos(π/4)=sin(π/4)≈0.707 of source.
    assert!((lr - rr).abs() < 0.01 * lr.max(rr), "centre pan must be balanced: L={lr:.4} R={rr:.4}");
    assert!(lr > 0.01, "centre pan must still produce signal (rms {lr})");
}

#[test]
fn stereo_piped_into_a_mono_stage_duplicates_per_channel() {
    // `(… |> pan(0.6)) |> lpf(…)` — a stereo signal into a mono stage beats by
    // duplicating the stage per channel (two independent filter instances).
    // The pan imbalance survives the (identically-tuned) per-channel filter.
    let src = "tempo = 120bpm\n\
               process t() { out = (saw(220Hz) * 0.3 |> pan(0.6)) |> lpf(1500Hz, 0.5) }\n\
               t -> out\n";
    let mut eng = Engine::try_new(src).expect("compiles + builds");
    let (l, r) = render_stereo(&mut eng, 48_000, 1);
    let (lr, rr) = (rms(&l), rms(&r));
    assert!(rr > 0.005 && lr > 0.0, "both channels carry filtered signal");
    assert!(rr > lr, "pan(0.6) bias should survive the per-channel filter: L={lr:.4} R={rr:.4}");
}

// ── binaural (mono → stereo analytic spatialiser) ───────────────────────

#[test]
fn binaural_places_a_static_source_on_the_correct_side() {
    // az = +0.5 → +90° → source on the right; the right (ipsilateral) ear
    // should be louder than the shadowed left ear. az = −0.5 mirrors it.
    let render = |az: &str| {
        let src = format!(
            "tempo = 120bpm\nprocess t() {{ out = saw(330Hz) * 0.3 |> binaural({az}, 0) }}\nt -> out\n"
        );
        let mut eng = Engine::try_new(&src).expect("binaural compiles + builds");
        let (l, r) = render_stereo(&mut eng, 48_000, 1);
        (rms(&l), rms(&r))
    };
    let (lr_right, rr_right) = render("0.5");
    assert!(rr_right > lr_right, "az=+0.5 should bias right: L={lr_right:.4} R={rr_right:.4}");
    let (lr_left, rr_left) = render("-0.5");
    assert!(lr_left > rr_left, "az=-0.5 should bias left: L={lr_left:.4} R={rr_left:.4}");
}

#[test]
fn a_stereo_patch_hot_swaps_cleanly() {
    // Hot-swap a binaural (stereo) patch to a param-edited version. This
    // exercises the per-channel hot-swap identity (`[ch0]`/`[ch1]` name_path
    // suffixes): if the two ears collided on identity the swap would mismatch
    // or collapse a channel. After flipping az +0.5 → −0.5 the image must move
    // from right-dominant to left-dominant, and both channels stay live.
    let v1 = "tempo = 120bpm\nprocess t() { out = saw(220Hz) * 0.3 |> binaural(0.5, 0) }\nt -> out\n";
    let mut eng = Engine::try_new(v1).expect("v1 compiles");
    let mut buf = vec![0.0_f32; 128 * eng.output_arity()];
    for _ in 0..80 {
        eng.step_block(&mut buf); // build up delay-line + filter state
    }
    let v2 = "tempo = 120bpm\nprocess t() { out = saw(220Hz) * 0.3 |> binaural(-0.5, 0) }\nt -> out\n";
    eng.try_hot_swap(v2).expect("stereo hot-swap succeeds");
    let (l, r) = render_stereo(&mut eng, 48_000, 1);
    assert!(rms(&l) > 0.005 && rms(&r) > 0.005, "both channels live after swap");
    assert!(rms(&l) > rms(&r), "after swap to az=-0.5 the left ear should dominate");
}

#[test]
fn an_azimuth_that_moves_moves_the_image() {
    let src = "process t() { out = saw(220Hz) * 0.3 |> binaural(phasor(0.25Hz) * 2 - 1, 0) }\nt -> out\n";
    let mut eng = Engine::try_new(src).expect("compiles + builds");
    let (l, r) = render_stereo(&mut eng, 48_000, 8);
    assert!(rms(&l) > 0.01 && rms(&r) > 0.01, "both ears must carry signal");
    // The phasor sweeps azimuth, so the per-window L/R balance must swing sign
    // across the render (image moving from one side to the other).
    let win = 48_000usize; // 1 s
    let bal: Vec<f32> = l
        .chunks(win)
        .zip(r.chunks(win))
        .map(|(lc, rc)| {
            let (lw, rw) = (rms(lc), rms(rc));
            (rw - lw) / (rw + lw + 1e-9)
        })
        .collect();
    let max = bal.iter().copied().fold(f32::MIN, f32::max);
    let min = bal.iter().copied().fold(f32::MAX, f32::min);
    assert!(max > 0.02 && min < -0.02, "image should orbit (balance swing {min:.3}..{max:.3})");
}

// ── stereo input ports (docs/DESIGN.md §17) ─────────────────────────────

/// The worklet's live path into a two-wide port: the mono host block lands on
/// both sides, through the same bridge the browser calls.
#[test]
fn live_audio_feeds_both_sides_of_a_wide_port() {
    let src = "process main(in: (audio, audio)) { out = (in[0] * 0.5, in[1] * 0.25) }\nlive -> main -> out";
    let mut e = Engine::try_new(src).expect("compiles + builds");
    let live: Vec<f32> = (0..128).map(|i| (i as f32 / 64.0) - 1.0).collect();
    let mut out = vec![0.0_f32; 128 * 2];
    e.step_block_live(&live, &mut out);
    for f in 0..128 {
        assert_eq!(out[f * 2], live[f] * 0.5, "left at {f}");
        assert_eq!(out[f * 2 + 1], live[f] * 0.25, "right at {f}");
    }
}

/// Editing a port between `audio` and `(audio, audio)` while playing: the
/// successor builds and the swap is structural, so the worklet hard-cuts
/// (docs/DESIGN.md §17). The re-widened bus starts fresh, the tone voice
/// carries its phase, and the new width sounds at once.
#[test]
fn a_port_width_edit_hot_swaps_as_a_hard_cut() {
    let voices = "tempo = 120bpm\nprocess tone() { out = sine(220.25Hz) * 0.3 |> pan(-1) }\n";
    let narrow = format!("{voices}process bus(in: audio) {{ out = in }}\ntone -> bus\nbus -> out\n");
    let wide = format!("{voices}process bus(in: (audio, audio)) {{ out = in }}\ntone -> bus\nbus -> out\n");

    let mut old = Engine::try_new(&narrow).expect("narrow builds");
    let (l, r) = render_stereo(&mut old, 48_000, 1);
    assert!((rms(&l) - rms(&r)).abs() < 1e-6, "folded: both sides equal");

    let mut new = old.try_build_successor(&wide).expect("successor builds");
    assert!(new.swap_is_structural(), "a width edit is a hard cut");
    new.migrate_from(&mut old);
    let mut buf = vec![0.0_f32; 128 * 2];
    new.step_block(&mut buf);
    let joined = (buf[0] - l[l.len() - 1] * 2.0).abs();
    assert!(joined < 0.02, "the tone's phase carries across the swap (step {joined})");
    let (l, r) = render_stereo(&mut new, 48_000, 1);
    assert!(rms(&l) > 0.1 && rms(&r) < 1e-6, "hard-left stays left: L={} R={}", rms(&l), rms(&r));

    let mut back = new.try_build_successor(&narrow).expect("narrowing builds");
    assert!(back.swap_is_structural());
    back.migrate_from(&mut new);
    let (l, r) = render_stereo(&mut back, 48_000, 1);
    assert!(rms(&l) > 0.05 && (rms(&l) - rms(&r)).abs() < 1e-6, "folded again");
}
