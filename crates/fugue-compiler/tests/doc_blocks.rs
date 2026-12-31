//! Every ```` ```fugue ```` block in the prose docs is a whole patch that
//! compiles and builds an engine, exactly as `fugue-play --check` does.
//!
//! A fragment that is not a whole patch (a lone param line, a grammar sketch)
//! is fenced as ```` ```text ````, so it is never mistaken for working code.

mod corpus;

use fugue_eval::arrangement::build_arrangement_from_module;

#[test]
fn every_fugue_block_in_the_docs_compiles() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for (at, src) in corpus::corpus().into_iter().filter(|(at, _)| at.contains(".md:")) {
        checked += 1;
        let result = fugue_compiler::compile_to_module(&src)
            .map_err(|d| fugue_compiler::render_diagnostics(&src, &d))
            .and_then(|m| build_arrangement_from_module(&m, 48_000.0).map(|_| ()).map_err(|e| e.to_string()));
        if let Err(e) = result {
            failures.push(format!("{at}: {e}"));
        }
    }
    assert!(checked > 0, "no doc blocks found; is the walk pointing at the repo?");
    assert!(failures.is_empty(), "{} of {checked} doc blocks do not compile:\n{}", failures.len(), failures.join("\n\n"));
}
