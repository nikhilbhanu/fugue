//! The native half of the session runner: play `tests/sessions/*.session` on
//! [`Engine`], the type the browser drives, and check what each file expects.
//! `tests/sessions/run.mjs` is the wasm half; keep the two alike, verb for
//! verb. The format is in `CONTRIBUTING.md`.
//!
//! `cargo run --release -p fugue-wasm --example session -- [--trace] <file.session>…`

use std::collections::HashMap;

use fugue_eval::arrangement::{RouteKind, StepEvent};
use fugue_eval::limiter::Limiter;
use fugue_module::SAMPLE_RATE;
use fugue_wasm::{Engine, Midi};

/// Web Audio's render quantum: the unit `b`, and what the page's old engine
/// renders once more in a `fade` swap.
const QUANTUM: usize = 128;

/// The shortest digits that read back as `x`. serde_json's and JavaScript's
/// are the same ones; Rust's own `{x}` breaks a tie the other way.
fn num(x: f64) -> String {
    let s = serde_json::json!(if x == 0.0 { 0.0 } else { x }).to_string();
    s.strip_suffix(".0").unwrap_or(&s).to_string()
}

/// The live input at sample `n`: noise in ±0.5, from integers alone.
fn noise(seed: u32, n: u64) -> f32 {
    let mut x = (n as u32 ^ seed).wrapping_mul(0x9E37_79B1);
    x = (x ^ (x >> 15)).wrapping_mul(0x85EB_CA77);
    (f64::from(x ^ (x >> 13)) / 4_294_967_296.0 - 0.5) as f32
}

fn peak(x: &[f32]) -> f64 {
    x.iter().fold(0.0, |m, v| f64::from(v.abs()).max(m))
}

/// FNV-1a over the samples' bits, a word at a time.
fn hash(x: &[f32]) -> u32 {
    x.iter().fold(0x811C_9DC5, |h, v| (h ^ v.to_bits()).wrapping_mul(0x0100_0193))
}

/// Render `frames` frames from sample `at`, in blocks.
fn render(e: &mut Engine, at: u64, frames: usize, block: usize, input: Option<u32>) -> Vec<f32> {
    let arity = e.output_arity().max(1);
    let mut out = vec![0.0; frames * arity];
    let mut n = at;
    for b in out.chunks_mut(block * arity) {
        let len = b.len() / arity;
        if let Some(seed) = input {
            let live: Vec<f32> = (0..len as u64).map(|i| noise(seed, n + i)).collect();
            e.step_block_live(&live, b);
        } else {
            e.render(len, false);
            b.copy_from_slice(&e.rendered()[..b.len()]);
        }
        n += len as u64;
    }
    out
}

struct Player {
    engine: Engine,
    /// Takes every action but the swaps.
    twin: Option<Engine>,
    block: usize,
    /// The playhead by this runner's own count.
    at: u64,
    /// The host's input: the noise's seed.
    input: Option<u32>,
    structural: bool,
    /// The last `play`: its first sample, the sample before it, what came out.
    from: u64,
    before: f32,
    heard: Vec<f32>,
    twin_heard: Vec<f32>,
    /// A keyboard and its knobs for each engine, and the process it plays.
    midi: [Midi; 2],
    played: String,
    /// The page's limiter, and the last play's peak out of it and dB taken off.
    limiter: Option<Limiter>,
    limited: [f64; 2],
}

impl Player {
    fn voice(&mut self, name: &str) -> Result<usize, String> {
        let m = self.engine.arrangement().manifest();
        m.voices.iter().position(|v| v.address == name).ok_or_else(|| format!("no voice `{name}`"))
    }

    /// The simple table, for the process played before or else the first that keys can play.
    fn table(&mut self, rebuilt: bool) {
        for (e, midi) in [Some(&mut self.engine), self.twin.as_mut()].into_iter().flatten().zip(&mut self.midi) {
            let voices = &e.arrangement().manifest().voices;
            let same = voices.iter().position(|v| v.address == self.played);
            let Some(i) = same.or(voices.iter().position(|v| v.armable)) else { return };
            self.played = voices[i].address.clone();
            midi.simple(e, i);
            midi.use_map(e, rebuilt);
        }
    }

    fn each(&mut self, mut f: impl FnMut(&mut Engine)) {
        f(&mut self.engine);
        self.twin.iter_mut().for_each(f);
    }

    /// `768`, `6b` (128-sample blocks) or `1.5c` (cycles), in samples.
    fn time(&mut self, s: &str) -> Result<u64, String> {
        let (n, unit) = match s.strip_suffix('b') {
            Some(n) => (n, QUANTUM as f64),
            None => s.strip_suffix('c').map_or((s, 1.0), |n| (n, self.engine.arrangement().samples_per_cycle())),
        };
        n.parse::<f64>().map(|n| (n * unit).ceil() as u64).map_err(|_| format!("`{s}` is not a time"))
    }

    fn play(&mut self, frames: u64, trace: &mut Vec<String>) -> Result<(), String> {
        let seed = self.input;
        self.before = if self.from == self.at { 0.0 } else { self.last() };
        self.from = self.at;
        self.heard = render(&mut self.engine, self.at, frames as usize, self.block, seed);
        if let Some(t) = &mut self.twin {
            self.twin_heard = render(t, self.at, frames as usize, self.block, seed);
        }
        self.at += frames;
        if let Some(l) = &mut self.limiter {
            let mut out = 0.0_f64;
            for f in self.heard.chunks(self.engine.output_arity().max(1)) {
                let mut lr = [f[0], f[1.min(f.len() - 1)]];
                l.step(&mut lr);
                out = out.max(peak(&lr));
            }
            self.limited = [out, l.reduction_db().into()];
            trace.push(format!("speakers {} reduction {}", num(out), num(self.limited[1])));
        }

        let eng = self.engine.arrangement();
        let tap = eng.tap().to_vec();
        let m = eng.manifest().clone();
        trace.push(format!("at {} cycle {} audio {:08x}", self.at, num(tap[1]), hash(&self.heard)));
        for (what, off) in [("peak", 0), ("rms", 1), ("keys", 2)] {
            let mut line = what.to_string();
            if off < 2 {
                line += &format!(" out={}", num(tap[2 + off]));
            }
            m.voices.iter().for_each(|v| line += &format!(" {}={}", v.address, num(tap[v.slot + off])));
            trace.push(line);
        }
        trace.push(m.knobs.iter().fold("knob".into(), |s, k| format!("{s} {}={}", k.address, num(tap[k.slot]))));
        for (i, r) in m.routes.iter().enumerate() {
            trace.push(format!("events {} {}", r.address, self.engine.events(i, self.from as f64, self.at as f64)));
        }
        // What every `play` checks: the tap against what was really played.
        if tap[0] != self.at as f64 {
            return Err(format!("the tap's playhead: expected {} (samples played), observed {}", self.at, num(tap[0])));
        }
        if tap[2] != peak(&self.heard) {
            return Err(format!("the tap's master peak: expected {} (the audio's), observed {}", num(peak(&self.heard)), num(tap[2])));
        }
        Ok(())
    }

    /// The first channel's last sample.
    fn last(&self) -> f32 {
        let arity = self.engine.output_arity().max(1);
        self.heard.len().checked_sub(arity).map_or(0.0, |i| self.heard[i])
    }

    /// The steps of the route at `address` that sound in `from..to`.
    fn steps(&mut self, address: &str, from: u64, to: u64) -> Result<(RouteKind, Vec<StepEvent>), String> {
        let eng = self.engine.arrangement();
        let routes = &eng.manifest().routes;
        let i = routes.iter().position(|r| r.address == address && r.kind != RouteKind::Chord);
        let i = i.ok_or_else(|| format!("no route `{address}`"))?;
        Ok((routes[i].kind, eng.events(i, from, to)))
    }

    /// One `expect`: what was observed, or how it differs.
    fn expect(&mut self, words: &[&str], source: &str) -> Result<String, String> {
        let arity = self.engine.output_arity().max(1);
        match words {
            ["same"] | ["differs"] => {
                if self.heard.len() != self.twin_heard.len() {
                    return Err("nothing to compare: no `twin`, or another output width".into());
                }
                let off = |i: &usize| self.heard[*i].to_bits() != self.twin_heard[*i].to_bits();
                let first = (0..self.heard.len()).find(off);
                match (first, words[0]) {
                    (None, "same") => Ok("same".into()),
                    (Some(_), "differs") => Ok("differs".into()),
                    (None, _) => Err("expected a difference from the twin, observed none".into()),
                    (Some(i), _) => Err(format!(
                        "expected the twin's audio, bit for bit; observed sample {} is {}, the twin's {} ({} samples differ)",
                        self.from + (i / arity) as u64, num(self.heard[i].into()), num(self.twin_heard[i].into()),
                        (0..self.heard.len()).filter(off).count(),
                    )),
                }
            }
            ["onsets", address] => {
                let (kind, events) = self.steps(address, self.from, self.at)?;
                let ch: Vec<f32> = [self.before].into_iter().chain(self.heard.iter().step_by(arity).copied()).collect();
                let moves: Vec<u64> = (1..ch.len()).filter(|&i| ch[i] != ch[i - 1]).map(|i| self.from + i as u64 - 1).collect();
                let onsets: Vec<u64> = events.iter().map(|e| e.onset).filter(|&n| n >= self.from).collect();
                if onsets.is_empty() {
                    return Err("no step starts in the last play".into());
                }
                if let Some(n) = onsets.iter().find(|n| !moves.contains(n)) {
                    let near = moves.iter().min_by_key(|m| m.abs_diff(*n)).map_or("none".into(), u64::to_string);
                    return Err(format!("expected the audio to move on the step at sample {n}, observed its nearest move at {near}"));
                }
                let ends: Vec<u64> = events.iter().map(|e| if kind == RouteKind::Trig { e.onset + 1 } else { e.end }).collect();
                // A mask is on its way to a step in the 2 ms ahead of it (docs/DESIGN.md §3).
                let ahead = if kind == RouteKind::Mask { 96 } else { 1 };
                let due = |n: u64| onsets.iter().chain(&ends).any(|&at| (n..n + ahead).contains(&at));
                match moves.iter().find(|&&n| !due(n)) {
                    Some(n) => Err(format!("expected no move where no step starts or ends, observed one at sample {n}")),
                    None => Ok(format!("{} steps", onsets.len())),
                }
            }
            ["step", address, "=", want @ ..] => {
                let (_, events) = self.steps(address, self.at.saturating_sub(1), self.at)?;
                let text = |e: &StepEvent| e.span.map(|s| source[s.start as usize..s.end as usize].to_string());
                let seen = events.iter().filter_map(text).collect::<Vec<_>>().join(" ");
                let (seen, want) = (if seen.is_empty() { "~".into() } else { seen }, want.join(" "));
                if seen == want { Ok(seen) } else { Err(format!("expected step `{want}`, observed `{seen}`")) }
            }
            _ => {
                let at = words.iter().position(|w| ["=", "~", ">", "<"].contains(w));
                let at = at.ok_or_else(|| format!("cannot read `expect {}`", words.join(" ")))?;
                let (value, op) = (self.value(&words[..at])?, words[at]);
                let read = |i| words.get(i).and_then(|s: &&str| s.parse::<f64>().ok());
                let want = read(at + 1).ok_or("the wanted value is not a number")?;
                let tol = read(at + 2).unwrap_or(0.0);
                let ok = match op {
                    "=" => value == want || value == f64::from(want as f32),
                    "~" => (value - want).abs() <= tol,
                    ">" => value > want,
                    _ => value < want,
                };
                let within = if op == "~" { format!(" within {}", num(tol)) } else { String::new() };
                let line = |verb| format!("{verb} {op} {}{within}, observed {}", num(want), num(value));
                if ok { Ok(num(value)) } else { Err(line("expected")) }
            }
        }
    }

    fn value(&mut self, what: &[&str]) -> Result<f64, String> {
        let tap = self.engine.arrangement().tap().to_vec();
        Ok(match what {
            ["playhead"] => tap[0],
            ["cycle"] => tap[1],
            ["live"] => f64::from(u8::from(self.engine.arrangement().manifest().live)),
            ["heard"] => f64::from(u8::from(self.engine.arrangement().manifest().heard)),
            ["structural"] => f64::from(u8::from(self.structural)),
            ["loudest"] => peak(&self.heard),
            ["last"] => f64::from(self.last()),
            ["hash"] => f64::from(hash(&self.heard)),
            ["speakers"] => self.limited[0],
            ["reduction"] => self.limited[1],
            ["peak", "out"] => tap[2],
            ["rms", "out"] => tap[3],
            [meter @ ("peak" | "rms" | "keys"), voice] => {
                let i = self.voice(voice)?;
                let slot = self.engine.arrangement().manifest().voices[i].slot;
                tap[slot + ["peak", "rms", "keys"].iter().position(|m| m == meter).unwrap_or(0)]
            }
            ["knob", address] => {
                let m = self.engine.arrangement().manifest();
                tap[m.knobs.iter().find(|k| k.address == *address).ok_or_else(|| format!("no knob `{address}`"))?.slot]
            }
            _ => return Err(format!("nothing called `{}` to expect", what.join(" "))),
        })
    }
}

/// Play one session at one block size: its trace, and its failures.
fn session(file: &str, text: &str, block: usize) -> (Vec<String>, Vec<String>, usize) {
    let mut sources: HashMap<&str, String> = HashMap::new();
    let (mut writing, mut playing) = ("", "");
    let mut player: Option<Player> = None;
    let (mut trace, mut failures, mut checks) = (Vec::new(), Vec::new(), 0);
    for (i, line) in text.lines().enumerate() {
        if let Some(l) = line.strip_prefix('|') {
            let s = sources.entry(writing).or_default();
            *s += l.strip_prefix(' ').unwrap_or(l);
            s.push('\n');
            continue;
        }
        let line = line.split(" # ").next().unwrap_or(line).trim_end();
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.is_empty() || words[0].starts_with('#') || words[0] == "blocks" {
            continue;
        }
        let source = |sources: &HashMap<&str, String>, name: &str| sources.get(name).cloned().ok_or_else(|| format!("no source `{name}`"));
        let mut said = Vec::new();
        let mut act = || -> Result<(), String> {
            match words[..] {
                ["source", name] => {
                    writing = name;
                    sources.insert(name, String::new());
                    return Ok(());
                }
                ["source", name, path] => {
                    sources.insert(name, std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?);
                    return Ok(());
                }
                ["edit", name, from, ..] => {
                    let old = source(&sources, from)?;
                    let change = line.split_once(&format!(" {from} ")).and_then(|(_, e)| e.split_once(" => "));
                    let (a, b) = change.unwrap_or_default();
                    if !old.contains(a) {
                        return Err(format!("`{a}` is not in source `{from}`"));
                    }
                    writing = name;
                    sources.insert(name, old.replacen(a, b, 1));
                    return Ok(());
                }
                ["start", name] => {
                    let engine = Engine::try_new(&source(&sources, name)?)?;
                    playing = name;
                    said.push(format!("manifest {}", engine.manifest()));
                    player = Some(Player {
                        engine, twin: None, block, at: 0, input: None, structural: false,
                        from: 0, before: 0.0, heard: Vec::new(), twin_heard: Vec::new(),
                        midi: [Midi::new(), Midi::new()], played: String::new(),
                        limiter: None, limited: [0.0; 2],
                    });
                    player.iter_mut().for_each(|p| p.table(false));
                    return Ok(());
                }
                _ => {}
            }
            let p = player.as_mut().ok_or("nothing plays yet: `start` first")?;
            match words[..] {
                ["twin", name] => {
                    p.twin = Some(Engine::try_new(&source(&sources, name)?)?);
                    p.table(true);
                }
                ["midi", t, a, ref rest @ ..] => {
                    let at = p.at + p.time(t)?;
                    let hex = |s: &str| u8::from_str_radix(s, 16).map_err(|_| format!("`{s}` is not a byte"));
                    let (a, b, c) = (hex(a)?, hex(rest.first().unwrap_or(&"0"))?, hex(rest.get(1).unwrap_or(&"0"))?);
                    for (e, midi) in [Some(&mut p.engine), p.twin.as_mut()].into_iter().flatten().zip(&mut p.midi) {
                        said.push(format!("midi on time {}", midi.feed(e, p.at as f64, at as f64, a, b, c)));
                    }
                }
                ["limit"] => p.limiter = Some(Limiter::new(SAMPLE_RATE as f32, 2)),
                ["play", t] => {
                    let n = p.time(t)?;
                    p.play(n, &mut said)?;
                }
                ["to", t] => {
                    let to = p.time(t)?;
                    let n = to.checked_sub(p.at).ok_or_else(|| format!("{to} is past: the playhead is at {}", p.at))?;
                    p.play(n, &mut said)?;
                }
                ["seek", t] => {
                    p.at = p.time(t)?;
                    let at = p.at as f64;
                    p.each(|e| e.seek(at));
                }
                ["knob", address, v] => {
                    let v: f32 = v.parse().map_err(|_| format!("`{v}` is not a number"))?;
                    for e in [Some(&mut p.engine), p.twin.as_mut()].into_iter().flatten() {
                        e.arrangement().set_param(address, v).map_err(|e| e.to_string())?;
                    }
                }
                ["refuse-knob", address, v, ref want @ ..] => {
                    let v: f32 = v.parse().map_err(|_| format!("`{v}` is not a number"))?;
                    let want = want.join(" ");
                    match p.engine.arrangement().set_param(address, v) {
                        Ok(()) => return Err(format!("expected `{address}` to refuse {}, observed that it takes it", num(v.into()))),
                        Err(e) if e.to_string().contains(&want) => said.push(format!("refused {}", serde_json::json!(e.to_string()))),
                        Err(e) => return Err(format!("expected a message with `{want}`, observed: {e}")),
                    }
                }
                ["gain", voice, v] => {
                    let (i, v) = (p.voice(voice)?, v.parse().map_err(|_| format!("`{v}` is not a number"))?);
                    p.each(|e| e.set_voice_gain(i, v));
                }
                [verb @ ("mute" | "solo"), voice, state @ ("on" | "off")] => {
                    let (i, on) = (p.voice(voice)?, state == "on");
                    p.each(|e| if verb == "mute" { e.set_voice_mute(i, on) } else { e.set_voice_solo(i, on) });
                }
                ["arm", "off"] => p.each(|e| e.arm(-1, false)),
                ["arm", voice, ref mode @ ..] => {
                    let (i, only) = (p.voice(voice)? as i32, mode == ["only"]);
                    p.each(|e| e.arm(i, only));
                }
                ["note", key, state @ ("on" | "off")] => {
                    let key = key.parse().map_err(|_| format!("`{key}` is not a MIDI note"))?;
                    p.each(|e| if state == "on" { e.note_on(key) } else { e.note_off(key) });
                }
                ["notes", "off"] => p.each(Engine::all_notes_off),
                ["input", "off"] => p.input = None,
                ["input", seed] => p.input = Some(seed.parse().map_err(|_| format!("`{seed}` is not a seed"))?),
                ["swap", name, ref mode @ ..] => {
                    let mut next = p.engine.try_build_successor(&source(&sources, name)?)?;
                    playing = name;
                    p.structural = next.swap_is_structural();
                    if mode == ["fade"] {
                        // As the page fades: the old engine plays its half of
                        // the quantum before its state moves.
                        render(&mut p.engine, p.at, QUANTUM, QUANTUM, p.input);
                    }
                    next.migrate_from(&mut p.engine);
                    let old = p.engine.arrangement().samples_per_cycle();
                    let new = next.arrangement().samples_per_cycle();
                    if old != new {
                        // The bar position carries, so the sample count does not.
                        p.at = next.arrangement().tap()[0] as u64;
                    }
                    p.engine = next;
                    p.table(true);
                    said.push(format!("structural {} manifest {}", p.structural, p.engine.manifest()));
                }
                ["refuse", name, ..] => {
                    let want = line.split_once(name).map_or("", |(_, w)| w.trim());
                    match p.engine.try_build_successor(&source(&sources, name)?) {
                        Ok(_) => return Err(format!("expected `{name}` to be refused, observed that it builds")),
                        Err(e) if e.contains(want) => said.push(format!("refused {}", serde_json::json!(e))),
                        Err(e) => return Err(format!("expected a message with `{want}`, observed: {e}")),
                    }
                }
                ["expect", ref what @ ..] => {
                    checks += 1;
                    let seen = p.expect(what, &source(&sources, playing)?)?;
                    said.push(format!("{}: {seen}", what.join(" ")));
                }
                ["broken", "expect", ref what @ ..] => match p.expect(what, &source(&sources, playing)?) {
                    Ok(_) => return Err("this known failure now holds: make it an `expect`".into()),
                    // Anything but a wrong value is a mistake in the line.
                    Err(e) if !e.starts_with("expected") => return Err(e),
                    Err(e) => said.push(format!("{}: broken, as known: {e}", what.join(" "))),
                },
                _ => return Err(format!("cannot read `{line}`")),
            }
            Ok(())
        };
        let result = act();
        trace.extend(said.into_iter().map(|s| format!("{file}:{} {s}", i + 1)));
        if let Err(e) = result {
            let at = player.as_ref().map_or(0, |p| p.at);
            failures.push(format!("{file}:{} (block {block}, at sample {at}): {line}\n    {e}", i + 1));
            trace.push(format!("{file}:{} FAILED {e}", i + 1));
            // What was not done leaves nothing to check after it.
            if !matches!(words[0], "expect" | "broken") {
                break;
            }
        }
    }
    (trace, failures, checks)
}

fn main() {
    let (flags, files): (Vec<String>, Vec<String>) = std::env::args().skip(1).partition(|a| a.starts_with("--"));
    let mut failed = files.is_empty() || flags.iter().any(|f| f != "--trace");
    if failed {
        eprintln!("usage: session [--trace] <file.session>…");
    }
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{file}: {e}"));
        // (run.mjs holds a block to the 128 samples of the page's.)
        let blocks = text.lines().find_map(|l| l.strip_prefix("blocks ")).unwrap_or("128");
        let mut first: Option<Vec<String>> = None;
        let (mut failures, mut checks) = (Vec::new(), 0);
        for block in blocks.split_whitespace().map(|b| b.parse().expect("a block size")) {
            let (trace, bad, n) = session(file, &text, block);
            checks += n;
            failures.extend(bad);
            if !flags.is_empty() {
                println!("{file} block {block}");
                trace.iter().for_each(|l| println!("{l}"));
            }
            // An RMS sums each block on its own, so only it may round apart.
            let lines: Vec<String> = trace.into_iter().filter(|l| !l.contains(" rms ")).collect();
            match &first {
                None => first = Some(lines),
                Some(want) => {
                    if let Some((a, b)) = want.iter().zip(&lines).find(|(a, b)| a != b) {
                        failures.push(format!("{file}: block {block} differs from the first size\n    first: {a:.300}\n    {block}: {b:.300}"));
                    }
                }
            }
        }
        failures.iter().for_each(|f| eprintln!("FAIL {f}"));
        eprintln!("{} {file} ({checks} checks)", if failures.is_empty() { "ok  " } else { "FAIL" });
        failed |= !failures.is_empty();
    }
    std::process::exit(i32::from(failed));
}
