//! `fugue-tonal` — note + scale + chord names → frequencies.
//!
//! Note naming in standard twelve-tone equal-temperament
//! (12-EDO), and the common scale / chord vocabulary, so the
//! surface can spell pitches by name (`"a4 c#5 e5"`), scales by `"C:minor"`,
//! and chords by symbol (`"Bbm9"`). Pure functions, no state, no allocation on
//! the hot path — the value-mode pattern builder calls [`note_to_freq`] per
//! atom at build time (off the audio thread).
//!
//! ## Convention (12-EDO, A4 = 440 Hz)
//!
//! A note name is `pitch-class accidentals octave`, e.g. `c`, `bb`, `f#`, `A4`,
//! `Eb2`, `c#5`, `c-1`:
//!
//! - pitch class `c d e f g a b` → chroma `0 2 4 5 7 9 11` (case-insensitive);
//! - accidentals (any run): `#`/`s` = +1, `b`/`f` = −1, summed;
//! - octave: optional signed integer, **default 3**;
//! - `midi = (octave + 1)·12 + chroma + offset`;
//! - `freq = 440·2^((midi − 69)/12)` — the equal-tempered formula, so
//!   A4 = midi 69 = 440 Hz and middle C `c4` = midi 60 ≈ 261.626 Hz.
//!
//! A name whose pitch has no finite, positive frequency (`c99999`) is not a
//! note.
//!
//! ## Against TidalCycles
//!
//! The scale and chord tables are entries of Tidal's `Sound.Tidal.Scales`
//! `scaleTable` and `Sound.Tidal.Chords` `chordTable`, interval for interval
//! (checked against the 1.9.4 and 1.9.5 sources, which agree on every entry
//! used here). fugue carries a subset, plus a few common spellings Tidal does
//! not have (such as `7`, `9`, `M7`, `m7b5`, `-`, `+`, and scale names with
//! spaces).
//! Those files are Copyright (C) 2020, lvm (Mauro) and contributors, and
//! Copyright (C) 2020, Alex McLean and contributors, under GPL-3.0-or-later.
//! Scale names match case-insensitively, so Tidal's `harmonicMinor` works.
//!
//! The note letters and the `s`/`f` accidentals match Tidal's `parseNote`,
//! but the **octave numbering does not**: Tidal counts middle C as `c5` and
//! defaults to octave 5; fugue uses scientific pitch (`c4` = middle C) with
//! default octave 3. So a bare `"c"` is an octave lower in
//! fugue than in Tidal, and fugue's `"c5"` is an octave above Tidal's. fugue
//! also takes `#`/`b` accidentals and upper-case letters, and does not take
//! Tidal's `n` (natural). Logged in `docs/DIVERGENCES.md`.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![cfg_attr(not(test), warn(clippy::std_instead_of_core, clippy::std_instead_of_alloc, clippy::alloc_instead_of_core))]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::string_slice, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable))]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::{format, string::String};
use fugue_kernel::math;

/// The semitones above C that `s` starts with, and what follows them: a pitch
/// class (case-insensitive), then a run of accidentals, `sharps` (+1) and
/// `b`/`f` (−1). The first byte is *always* the pitch class; later `b`/`f`
/// bytes are flats, never a second letter.
fn pitch_class<'a>(s: &'a str, sharps: &[u8]) -> Option<(i64, &'a str)> {
    let bytes = s.as_bytes();
    let mut semitones: i64 = match bytes.first()?.to_ascii_lowercase() {
        b'c' => 0,
        b'd' => 2,
        b'e' => 4,
        b'f' => 5,
        b'g' => 7,
        b'a' => 9,
        b'b' => 11,
        _ => return None,
    };
    let mut i = 1;
    while let Some(b) = bytes.get(i) {
        match b {
            b'b' | b'f' => semitones -= 1,
            b if sharps.contains(b) => semitones += 1,
            _ => break,
        }
        i += 1;
    }
    Some((semitones, s.get(i..)?))
}

/// Parse a note name into its 12-EDO MIDI number, or `None` if `s` is not a
/// note. See the module docs for the grammar (standard scientific-pitch note
/// naming with a default octave of 3).
///
/// The whole string must be consumed — a trailing non-digit (`c4x`) is not a
/// note. A leading digit (`110`) is not a note either, so numeric Hz literals
/// pass straight through the caller's numeric fallback.
pub fn note_to_midi(s: &str) -> Option<f64> {
    let (semitones, octave) = pitch_class(s, b"#s")?;
    // Octave: the remainder must be a signed integer, or empty (default 3).
    let octave = if octave.is_empty() { 3 } else { i64::from(octave.parse::<i32>().ok()?) };

    // i64 holds any i32 octave × 12 plus a run of accidentals as long as the
    // string; the frequency check drops pitches outside f64's range.
    let midi = ((octave + 1) * 12 + semitones) as f64;
    let hz = midi_to_freq(midi);
    (hz.is_finite() && hz > 0.0).then_some(midi)
}

/// 12-EDO MIDI number → frequency in Hz: `440·2^((n − 69)/12)`. A4 (69) = 440 Hz.
/// Accepts a fractional `n` (microtonal / pitch-bend) — the formula is exact for
/// any real `n`.
#[inline]
pub fn midi_to_freq(n: f64) -> f64 {
    math::pow64(2.0_f64, (n - 69.0) / 12.0) * 440.0
}

/// Note name → frequency in Hz, or `None` if `s` is not a note. The composition
/// the value-mode pattern builder reaches for: `"a4" → 440.0`.
pub fn note_to_freq(s: &str) -> Option<f64> {
    note_to_midi(s).map(midi_to_freq)
}

// ── Scales (the `scale("C:minor")` verb) ─────────────────────────────────

/// Semitone offsets of one octave of a named scale. Returns `None` for an
/// unknown mode. Each table is Tidal's entry of the same name (see the
/// module docs); `ionian` = `major`, `aeolian` = `minor`.
pub fn scale_steps(mode: &str) -> Option<&'static [i64]> {
    // Match case-insensitively on a trimmed mode name.
    let m = mode.trim().to_ascii_lowercase();
    Some(match m.as_str() {
        "major" | "ionian" => &[0, 2, 4, 5, 7, 9, 11],
        "minor" | "aeolian" => &[0, 2, 3, 5, 7, 8, 10],
        "dorian" => &[0, 2, 3, 5, 7, 9, 10],
        "phrygian" => &[0, 1, 3, 5, 7, 8, 10],
        "lydian" => &[0, 2, 4, 6, 7, 9, 11],
        "mixolydian" => &[0, 2, 4, 5, 7, 9, 10],
        "locrian" => &[0, 1, 3, 5, 6, 8, 10],
        "harmonicminor" | "harmonic minor" => &[0, 2, 3, 5, 7, 8, 11],
        "melodicminor" | "melodic minor" => &[0, 2, 3, 5, 7, 9, 11],
        "majpent" | "major pentatonic" | "majorpentatonic" => &[0, 2, 4, 7, 9],
        "minpent" | "minor pentatonic" | "minorpentatonic" => &[0, 3, 5, 7, 10],
        "chromatic" => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        _ => return None,
    })
}

/// Parse a `"tonic:mode"` scale spec (`"C:minor"`, `"a:dorian"`, `"Eb:lydian"`)
/// into `(tonic_midi, steps)`. The tonic is a note name (default octave 3, the
/// note convention above); the mode resolves via [`scale_steps`]. The `"C major"`
/// (space) spelling is also accepted — both separators work. `None` if the
/// tonic is not a note or the mode is unknown.
pub fn parse_scale(spec: &str) -> Option<(f64, &'static [i64])> {
    let (tonic, mode) = spec
        .split_once(':')
        .or_else(|| spec.split_once(char::is_whitespace))?;
    let tonic_midi = note_to_midi(tonic.trim())?;
    let steps = scale_steps(mode)?;
    Some((tonic_midi, steps))
}

/// Map a scale degree to a MIDI note within `(tonic_midi, steps)`. Degree 0 is
/// the tonic; degrees past the top of the octave wrap up an octave (and below 0
/// wrap down), so `scale_degree(7, c, major) = c+12`. The stepping is euclidean
/// (`i.div_euclid(len)` octaves + `i.rem_euclid(len)` step) so negative degrees
/// wrap correctly.
pub fn scale_degree(degree: i64, tonic_midi: f64, steps: &[i64]) -> f64 {
    debug_assert!(!steps.is_empty(), "a scale has at least one step");
    let len = steps.len().max(1) as i64;
    let octave = degree.div_euclid(len);
    let idx = degree.rem_euclid(len) as usize;
    tonic_midi + steps.get(idx).copied().unwrap_or(0) as f64 + 12.0 * octave as f64
}

// ── Chords (the `voicing` / `n(i)` verbs) ────────────────────────────────

/// The most tones a chord spec carries (`m11`/`11` have 6; 8 leaves slack).
const MAX_CHORD_NOTES: usize = 8;

/// A parsed chord: a root MIDI note plus the semitone offsets above it. `Copy`,
/// so it rides the pattern engine as a `Pattern<Chord>` value that `voicing` /
/// `n` collapse to notes — no heap, no atom-table indirection. The standard
/// chord shape: a root note plus an interval set from the quality dictionary
/// ([`chord_intervals`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chord {
    /// The root as a 12-EDO MIDI number (octave 3, the note default — see
    /// [`parse_chord`]).
    root_midi: i16,
    intervals: [i8; MAX_CHORD_NOTES],
    len: u8,
}

impl Chord {
    /// The chord-tone count (3 for a triad, 5 for a 9th, …).
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// `true` for the empty chord — never produced by [`parse_chord`], but
    /// keeps the type honest for clippy.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// MIDI note of chord-tone `i`. Indices past the top wrap up an octave (and
    /// below 0 wrap down), euclidean — so `n(5)` on a 5-tone chord is the root
    /// an octave up. Mirrors [`scale_degree`]'s stepping.
    fn note_midi(&self, i: i64) -> f64 {
        debug_assert!(!self.is_empty(), "a parsed chord has at least one tone");
        let len = self.len.max(1) as i64;
        let octave = i.div_euclid(len);
        let idx = i.rem_euclid(len) as usize;
        self.root_midi as f64 + self.intervals.get(idx).copied().unwrap_or(0) as f64 + 12.0 * octave as f64
    }

    /// Frequency (Hz) of chord-tone `i`.
    pub fn note_hz(&self, i: i64) -> f64 {
        midi_to_freq(self.note_midi(i))
    }
}

/// Semitone offsets above the root for a chord quality. `None` for an
/// unknown quality. Each table is Tidal's entry (see the module docs): `7` is
/// Tidal's `dom7`, `9` its `nine`, `m7b5` its `m7f5`. No inversions or slash
/// chords. Public so the doc generator can check the chord names it lists.
pub fn chord_intervals(quality: &str) -> Option<&'static [i8]> {
    Some(match quality {
        "" | "maj" | "major" | "M" => &[0, 4, 7],
        "m" | "min" | "minor" | "-" => &[0, 3, 7],
        "7" | "dom7" => &[0, 4, 7, 10],
        "maj7" | "M7" => &[0, 4, 7, 11],
        "m7" | "min7" | "-7" => &[0, 3, 7, 10],
        "6" => &[0, 4, 7, 9],
        "m6" | "min6" => &[0, 3, 7, 9],
        "9" => &[0, 4, 7, 10, 14],
        "maj9" | "M9" => &[0, 4, 7, 11, 14],
        "m9" | "min9" | "-9" => &[0, 3, 7, 10, 14],
        "11" => &[0, 4, 7, 10, 14, 17],
        "m11" | "min11" => &[0, 3, 7, 10, 14, 17],
        "add9" => &[0, 4, 7, 14],
        "sus2" => &[0, 2, 7],
        "sus4" => &[0, 5, 7],
        "dim" => &[0, 3, 6],
        "dim7" => &[0, 3, 6, 9],
        "m7b5" => &[0, 3, 6, 10],
        "aug" | "+" => &[0, 4, 8],
        _ => return None,
    })
}

/// Parse a chord symbol (`"Bbm9"`, `"Fm9"`, `"Cmaj7"`, `"G7"`, `"Am"`, bare
/// `"Bb"` = major) into a [`Chord`], or `None` if it is not a chord.
///
/// The root is a pitch class (`c d e f g a b`, case-insensitive) plus an
/// accidental run (`#` = sharp, `b`/`f` = flat). Unlike note names, `s` is *not*
/// a sharp here — that frees the `sus2`/`sus4` qualities; chord roots spell
/// sharps `#`. The octave is fixed at **3** (chord symbols carry no octave, and
/// 3 matches the note default, so a chord root sits where the same bare note
/// name does). The remaining suffix is the quality, resolved via
/// [`chord_intervals`]; the whole string must be consumed.
pub fn parse_chord(s: &str) -> Option<Chord> {
    // `s` is left for `sus`, so a chord root spells a sharp `#` (e.g. `F#m7`).
    let (semitones, quality) = pitch_class(s, b"#")?;
    let steps = chord_intervals(quality)?;
    debug_assert!(steps.len() <= MAX_CHORD_NOTES);
    let mut intervals = [0i8; MAX_CHORD_NOTES];
    for (slot, step) in intervals.iter_mut().zip(steps) {
        *slot = *step;
    }
    Some(Chord {
        // Out of `i16` only for an accidental run tens of thousands long.
        root_midi: i16::try_from((3 + 1) * 12 + semitones).ok()?,
        intervals,
        len: steps.len() as u8,
    })
}

/// What a quote's atoms mean, by the place the pattern goes to. The parser
/// does not know; [`AtomRole::read`] does. A `~` is no event in any of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AtomRole {
    /// Drive gate / `.trig` route: a strike (`1.0`), or none for a zero. Any other
    /// number is refused, and so is a name: there is no pitch here for it to give.
    Gate,
    /// Drive value: a note name, or a number of Hz above 0.
    Note,
    /// Param route / mask / scale-degree / chord-index: an atom is its number
    /// (or note name); `0` = `0.0`.
    Value,
}

impl AtomRole {
    /// The gate/trig wire carries presence, not pitch: an event on it is `1.0`.
    pub fn is_gate(self) -> bool {
        matches!(self, AtomRole::Gate)
    }

    /// An atom's value here, or `None` for no event. A strike fires on an event
    /// that is not zero (docs/DESIGN.md §13 Decision 4).
    pub fn read(self, atom: &str) -> Result<Option<f32>, String> {
        let number = atom.parse::<f32>().ok();
        match (self, number) {
            (AtomRole::Gate, None) => Err(format!(
                "`{atom}` is not a strike: a process with no `note` port, and a `.trig`, takes `1` and `~`. Write `1`"
            )),
            (AtomRole::Gate, Some(0.0)) => Ok(None),
            (AtomRole::Gate, Some(1.0)) => Ok(Some(1.0)),
            (AtomRole::Gate, Some(_)) => Err(format!(
                "`{atom}` is not a strike: a strike is `1`, and `0` is none. How hard each one is goes to `vel`, from 0 \
                 to 1: `\"1 0.5\" -> kick.vel`"
            )),
            (AtomRole::Note, Some(hz)) if hz <= 0.0 => Err(format!(
                "`{atom}` is not a note: a number here is a frequency above 0 Hz, and a rest is written `~`"
            )),
            // `f32` also reads `nan`, `inf` and `1e99`.
            (_, Some(v)) if v.is_finite() => Ok(Some(v)),
            // `f32` ends before the `f64` that `note_to_midi` checks.
            _ => match note_to_freq(atom).map(|hz| hz as f32) {
                Some(hz) if hz.is_finite() && hz > 0.0 => Ok(Some(hz)),
                _ => Err(format!("`{atom}` is not a number or note name")),
            },
        }
    }
}

/// A chord atom's root and tones, or that it names none.
pub fn read_chord(atom: &str) -> Result<Chord, String> {
    parse_chord(atom).ok_or_else(|| format!("`{atom}` is not a chord name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MIDI numbers derived by hand from `(octave + 1)·12 + chroma + offset` —
    /// the standard 12-EDO mapping. This table is the canonical pin for the
    /// `name → MIDI` convention (the Hz step is exact equal-temperament math).
    #[test]
    fn note_to_midi_matches_12edo_convention() {
        for (name, midi) in [
            ("c", 48.0),    // default octave 3
            ("c3", 48.0),
            ("c4", 60.0),   // middle C
            ("a4", 69.0),   // 440 Hz anchor
            ("a3", 57.0),
            ("a5", 81.0),
            ("C4", 60.0),   // case-insensitive pitch class
            ("c#4", 61.0),
            ("db4", 61.0),  // enharmonic with c#4
            ("cs4", 61.0),  // `s` sharp spelling
            ("ef3", 51.0),  // `f` flat spelling = eb3
            ("eb3", 51.0),
            ("e4", 64.0),
            ("b3", 59.0),
            ("bb3", 58.0),  // first b = pitch class, second b = flat
            ("c-1", 0.0),   // lowest MIDI
            ("g9", 127.0),  // highest MIDI
            ("c##4", 62.0), // double sharp
        ] {
            assert_eq!(note_to_midi(name), Some(midi), "note_to_midi({name:?})");
        }
    }

    #[test]
    fn non_notes_return_none() {
        for s in ["110", "0.5", "1e3", "", "h4", "x", "c4x", "c-", "~", "4c"] {
            assert_eq!(note_to_midi(s), None, "expected {s:?} to be a non-note");
        }
    }

    #[test]
    fn freq_anchors_are_exact_powers_of_two() {
        // A-notes land on exact octave ratios of 440 — float-exact.
        assert_eq!(note_to_freq("a4"), Some(440.0));
        assert_eq!(note_to_freq("a3"), Some(220.0));
        assert_eq!(note_to_freq("a5"), Some(880.0));
        // Middle C and concert E to the published rounded values.
        assert!((note_to_freq("c4").unwrap() - 261.625_565).abs() < 1e-3);
        assert!((note_to_freq("e4").unwrap() - 329.627_557).abs() < 1e-3);
    }

    #[test]
    fn parse_scale_resolves_tonic_and_mode() {
        // "C:minor" — tonic c3 (midi 48), aeolian steps.
        let (tonic, steps) = parse_scale("C:minor").expect("C:minor parses");
        assert_eq!(tonic, 48.0);
        assert_eq!(steps, &[0, 2, 3, 5, 7, 8, 10]);
        // Space separator + alias both work.
        assert_eq!(parse_scale("c major").unwrap().1, &[0, 2, 4, 5, 7, 9, 11]);
        assert_eq!(parse_scale("a:aeolian").unwrap().0, 57.0); // a3
        // Unknown mode / bad tonic → None.
        assert!(parse_scale("C:klingon").is_none());
        assert!(parse_scale("H:minor").is_none());
    }

    #[test]
    fn scale_degree_steps_and_wraps_octaves() {
        let (tonic, steps) = parse_scale("C:major").unwrap(); // c3 = 48
        // Degrees 0..7 of C major: C D E F G A B C(+oct).
        let got: Vec<f64> = (0..=7).map(|d| scale_degree(d, tonic, steps)).collect();
        assert_eq!(got, vec![48.0, 50.0, 52.0, 53.0, 55.0, 57.0, 59.0, 60.0]);
        // Degree 7 is the octave (tonic + 12); degree -1 wraps down to the
        // leading tone an octave below (B2 = 47).
        assert_eq!(scale_degree(7, tonic, steps), 60.0);
        assert_eq!(scale_degree(-1, tonic, steps), 47.0);
    }

    /// Chord-tone MIDI numbers derived by hand from root (octave 3) + intervals.
    #[test]
    fn parse_chord_resolves_root_and_quality() {
        let bbm9 = parse_chord("Bbm9").expect("Bbm9 parses");
        assert_eq!(bbm9.root_midi, 58); // Bb3 = (3+1)·12 + 11 − 1
        assert_eq!(bbm9.len(), 5);
        let midis: Vec<f64> = (0..bbm9.len() as i64).map(|i| bbm9.note_midi(i)).collect();
        assert_eq!(midis, vec![58.0, 61.0, 65.0, 68.0, 72.0]); // Bb Db F Ab C
        assert_eq!(parse_chord("Fm9").unwrap().root_midi, 53); // F3
        assert_eq!(parse_chord("Cmaj7").unwrap().root_midi, 48); // C3
        // Bare letter = major triad; minor / sevenths / extensions.
        assert_eq!(parse_chord("Bb").unwrap().len(), 3);
        assert_eq!(parse_chord("Am").unwrap().len(), 3);
        assert_eq!(parse_chord("G7").unwrap().len(), 4);
        // Cmaj7 = C E G B; check the actual offsets.
        let cmaj7 = parse_chord("Cmaj7").unwrap();
        let off: Vec<f64> = (0..4).map(|i| cmaj7.note_midi(i) - 48.0).collect();
        assert_eq!(off, vec![0.0, 4.0, 7.0, 11.0]);
    }

    #[test]
    fn parse_chord_sus_is_not_a_sharp_root() {
        // `s` must not be eaten as a sharp accidental, or `sus` would break.
        assert_eq!(parse_chord("Csus4").unwrap().len(), 3);
        assert_eq!(parse_chord("Dsus2").unwrap().root_midi, 50); // D3, not D#
        // A sharp root spells `#` and still parses with a quality after it.
        let fsm7 = parse_chord("F#m7").expect("F#m7 parses");
        assert_eq!(fsm7.root_midi, 54); // F#3 = 53 + 1
        assert_eq!(fsm7.len(), 4);
    }

    #[test]
    fn chord_tone_index_wraps_octaves() {
        // n(i) past the top wraps up an octave (euclidean, like scale_degree).
        let bbm9 = parse_chord("Bbm9").unwrap();
        assert_eq!(bbm9.note_midi(0), 58.0); // root — what `n(0)` selects
        assert_eq!(bbm9.note_midi(5), 58.0 + 12.0); // wrap: root up an octave
        assert_eq!(bbm9.note_midi(-1), 72.0 - 12.0); // top tone an octave down
        assert_eq!(bbm9.note_hz(0), midi_to_freq(58.0));
        assert_eq!(bbm9.note_hz(4), midi_to_freq(72.0));
    }

    #[test]
    fn non_chords_and_unknown_qualities_return_none() {
        for s in ["", "h", "x7", "Cklingon", "Bzz", "4", "~"] {
            assert!(parse_chord(s).is_none(), "expected {s:?} to be a non-chord");
        }
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    #[test]
    fn absurd_octaves_and_accidental_runs_are_not_notes() {
        // The octaves give a frequency that is infinite or 0 in `f64`, and the
        // run of sharps a root past `i16`.
        for s in ["c2147483647", "c-2147483648", "c99999", "c-99999"] {
            assert_eq!(note_to_freq(s), None, "{s}");
            assert_eq!(note_to_midi(s), None, "{s}");
        }
        let sharps = format!("C{}", "#".repeat(40_000));
        assert!(parse_chord(&sharps).is_none());
        // Ordinary extremes still parse.
        assert_eq!(note_to_midi("c-1"), Some(0.0));
        assert_eq!(note_to_midi("c12"), Some(156.0));
        assert!(parse_chord("C##").is_some());
    }

    /// What an atom gives is an `f32`, which ends long before `f64` does.
    #[test]
    fn a_note_past_the_range_of_f32_is_not_a_note() {
        for role in [AtomRole::Note, AtomRole::Value] {
            for s in ["c124", "c-155"] {
                assert_eq!(role.read(s), Err(format!("`{s}` is not a number or note name")));
            }
            assert!(role.read("c123").is_ok());
        }
    }
}
