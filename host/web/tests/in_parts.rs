//! The engine the browser builds in parts, from what the page's thread prepared, is the
//! one it would have built at once: same manifest, same samples, same swap, same errors.

use fugue_wasm::{Build, Engine, try_prepare};

/// Every example, library item and session source, by path.
fn sources() -> Vec<(String, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut dirs = vec![root.join("examples"), root.join("crates/fugue-compiler/library"), root.join("tests/sessions")];
    let mut all = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|x| x == "fugue") {
                all.push((path.display().to_string(), std::fs::read_to_string(path).unwrap()));
            }
        }
    }
    all.sort();
    assert!(all.len() > 60, "found {}", all.len());
    all
}

/// Build in parts; the engine and how many there were.
fn in_parts(source: &str) -> Result<(Build, usize), String> {
    let mut build = Build::try_new(try_prepare(source)?).expect("the bytes are whole");
    let mut parts = 1;
    while !build.try_step()? {
        parts += 1;
    }
    Ok((build, parts))
}

fn render(engine: &mut Engine, blocks: usize) -> Vec<u32> {
    let mut out = vec![0.0; 128 * engine.output_arity().max(1)];
    let mut all = Vec::new();
    for _ in 0..blocks {
        engine.step_block(&mut out);
        all.extend(out.iter().map(|x| x.to_bits()));
    }
    all
}

#[test]
fn every_patch_plays_the_same_built_in_parts() {
    let mut most = 0;
    for (name, source) in sources() {
        let mut whole = match Engine::try_new(&source) {
            Ok(engine) => engine,
            Err(why) => {
                assert_eq!(in_parts(&source).err(), Some(why), "{name}");
                continue;
            }
        };
        let (build, parts) = in_parts(&source).unwrap_or_else(|e| panic!("{name}: {e}"));
        most = most.max(parts);
        assert_eq!(String::from_utf8(build.manifest()).unwrap(), whole.manifest(), "{name}");
        let mut pieces = build.take().unwrap();
        assert!(render(&mut whole, 40) == render(&mut pieces, 40), "{name}: other samples");

        // An edit that adds a process, taken over by both.
        let edit = format!("{source}\nprocess in_parts_probe {{ out = sine(220Hz) * 0.001 }}\n");
        let Ok(mut next) = whole.try_build_successor(&edit) else { continue };
        let mut same = pieces.try_successor(in_parts(&edit).unwrap().0).unwrap();
        assert_eq!(next.swap_is_structural(), same.swap_is_structural(), "{name}");
        next.migrate_from(&mut whole);
        same.migrate_from(&mut pieces);
        assert!(render(&mut next, 40) == render(&mut same, 40), "{name}: other samples after an edit");
    }
    assert!(most > 3, "no patch took more than {most} parts, so nothing was split");
}

/// The page shows these as they come, so they point into the source like any compile error.
#[test]
fn what_does_not_build_says_the_same() {
    for source in [
        "process main { out = sine(",
        "process k(note, gate) { out = saw(note) * ar(1ms, 10ms, gate) }\n\"c3 zz9\" -> k\n",
        "process v(note, gate) voices 64 { out = (@2097151(sine(note)) + @2097150(sine(note))) * ar(1ms, 10ms, gate) }\n\"c3\" -> v\n",
    ] {
        let whole = Engine::try_new(source).err().expect("refused");
        assert_eq!(in_parts(source).err(), Some(whole));
    }
}

#[test]
fn an_ended_build_and_damaged_bytes_are_errors_not_panics() {
    let (mut build, _) = in_parts("process main { out = 0.5 }\nmain -> out").unwrap();
    assert_eq!(build.try_step(), Ok(true), "asked again");
    let patch = try_prepare("process k(note, gate) { out = saw(note) * ar(1ms, 10ms, gate) }\n\"zz9\" -> k\n").unwrap();
    let mut build = Build::try_new(patch.clone()).unwrap();
    while let Ok(false) = build.try_step() {}
    assert_eq!(build.try_step(), Ok(false), "after an error there is nothing to go on with");
    assert!(build.take().is_none());
    for len in [0, 3, 4, 40] {
        assert!(Build::try_new(patch[..len].to_vec()).is_none(), "{len} bytes");
    }
}
