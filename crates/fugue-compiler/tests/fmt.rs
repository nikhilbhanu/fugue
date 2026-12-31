//! What the formatter does, one rule a test. That it changes no patch is
//! checked over every example in `fmt_corpus.rs`.

use fugue_compiler::fmt::format;

fn is(src: &str, want: &str) {
    assert_eq!(format(src).unwrap(), want);
    assert_eq!(format(want).unwrap(), want, "formatting twice is formatting once");
}

#[test]
fn a_run_of_knobs_is_a_table() {
    is(
        "process p() {\ncut = param.log(60Hz, 8kHz) 1kHz |> smooth(5ms) // hz\n  g=param.lin( -1,1 )  -0.5\n\n\n    out = cut/1Hz*g;}",
        "process p() {\n    cut = param.log(60Hz, 8kHz) 1kHz |> smooth(5ms)  // hz\n    g   = param.lin(-1, 1)      -0.5\n\n    out = cut / 1Hz * g\n}\n",
    );
    is("process p() { k = param.lin(0.0,\n1.0) 0.5\nout = k }", "process p() {\n    k   = param.lin(0.0, 1.0) 0.5\n    out = k\n}\n");
}

#[test]
fn a_run_of_routes_is_a_table() {
    is(
        "\"1 ~\" |> fast(3/2)->kick\n\"~ 1  ~ 1\" -> hat\n\nhat |> pan(0.3) -> out\nkick* holes -> out\nroom -> out",
        "\"1 ~\" |> fast(3/2) -> kick\n\"~ 1  ~ 1\"         -> hat\n\nhat  |> pan(0.3) -> out\nkick * holes     -> out\nroom             -> out\n",
    );
}

#[test]
fn a_quote_is_left_as_it_is() {
    is("\"1(3,8,2)  1( 3, 8 ,-1 )*2\"->hat", "\"1(3,8,2)  1( 3, 8 ,-1 )*2\" -> hat\n");
}

#[test]
fn a_chain_broken_once_is_broken_at_every_stage() {
    is("\"0 3\" |> rev\n|> fast(2) -> v", "\"0 3\"\n    |> rev\n    |> fast(2)\n-> v\n");
    // The tighter operator sits deeper, as it binds.
    is(
        "process p() { out = a + b\n* c |> lpf(1kHz, 1) }",
        "process p() {\n    out = a\n            + b\n                * c\n        |> lpf(1kHz, 1)\n}\n",
    );
}

#[test]
fn a_line_past_the_width_breaks_at_its_loosest_operator() {
    let long = "\"1\" |> every(2, fast(2)) |> every(3, fast(2)) |> every(4, fast(2)) |> every(5, fast(2)) |> palindrome -> lead";
    assert_eq!(format(long).unwrap().lines().count(), 7);
}

/// Columns yield to the width: the row that would pass it keeps one space, and
/// the others line up without it.
#[test]
fn lining_up_pushes_no_line_past_the_width() {
    let table = |n: usize| format!("process p() {{\nlonger = 1\nab = {}\nout = ab\n}}", "x".repeat(n));
    let out = |n| format(&table(n)).unwrap().lines().map(str::to_string).collect::<Vec<_>>();
    // `    longer = ` is 13 columns.
    assert_eq!(out(87)[2], format!("    ab     = {}", "x".repeat(87)));
    assert_eq!(out(88)[1..4], ["    longer = 1".to_string(), format!("    ab = {}", "x".repeat(88)), "    out    = ab".into()]);
    // What hangs from a bracket moves with it, so it counts too.
    let hung = |n: usize| format!("process p() {{\nlonger = 1\nab = (1,\n{})\nout = ab\n}}", "x".repeat(n));
    let ab = |n| format(&hung(n)).unwrap().lines().nth(2).unwrap().to_string();
    assert_eq!((ab(85).as_str(), ab(86).as_str()), ("    ab     = (1,", "    ab = (1,"));
    let route = |n: usize| format!("\"{}\" -> v\n\"1\" -> a_long_name\n\"0\" -> v", "1".repeat(n));
    let last = |n| format(&route(n)).unwrap().lines().skip(1).map(|l| l.find("->").unwrap()).collect::<Vec<_>>();
    assert_eq!((last(83), last(84)), (vec![86, 86], vec![4, 87]));
}

/// A list is spaced like a call and never broken for its width; where the
/// author broke it, it stays broken.
#[test]
fn a_list_is_never_broken_but_by_its_author() {
    is("M = [[1,0],\n[0 ,-1]]", "M = [[1, 0],\n     [0, -1]]\n");
    let long = format!("L = [{}]\n", vec!["1.5"; 30].join(", "));
    is(&long.replace(' ', ""), &long);
}

/// A line of the score that starts with `-`, `(` or `[` is a statement of its own,
/// so no `;` is ever needed, and a `-` between two values is never put first.
#[test]
fn a_minus_or_a_bracket_first_on_a_line_starts_a_statement() {
    is("a = 1; b = 2;", "a = 1\nb = 2\n");
    is("a -> out; -1 * b -> out;(a + b) -> c", "a       -> out\n-1 * b  -> out\n(a + b) -> c\n");
    is("a = b\n[1,2][c] -> v.k; [3][d] -> v.j", "a = b\n[1, 2][c] -> v.k\n[3][d]    -> v.j\n");
    is("a -> out // c\n\n-1 * b\n+ c -> v.k", "a -> out  // c\n\n-1 * b\n    + c\n-> v.k\n");
    // Where the author broke after a `-`, or a line is too long, it stays put.
    is("300Hz -\nlfo * 20Hz +\nb -> v.k", "300Hz - lfo * 20Hz\n    + b\n-> v.k\n");
    is("x = 300Hz - // c\nlfo", "x = 300Hz -  // c\n    lfo\n");
    let long = format!("{} - {} + {} -> v.k", "x".repeat(40), "y".repeat(40), "z".repeat(40));
    assert_eq!(format(&long).unwrap().lines().nth(1), Some(format!("    + {}", "z".repeat(40)).as_str()));
    // Inside brackets and in a body a line may start with one, and goes on.
    is("x = (a\n- b)", "x = (a\n     - b)\n");
    is("process p() { out = a\n- b }", "process p() {\n    out = a\n        - b\n}\n");
}

#[test]
fn a_one_line_process_stays_one_and_comments_stay_put() {
    is("process k(trig)  {out=karplus(trig)}//k", "process k(trig) { out = karplus(trig) }  //k\n");
    is("/* a */ tempo = 90bpm\n// b\n// c\n\nx = // d\n1", "/* a */\ntempo = 90bpm\n// b\n// c\n\nx =  // d\n    1\n");
}

/// A library item is one line, its knobs with it where the author wrote them
/// so and they fit, with a `;` between two; else each has a line, as in a body.
#[test]
fn an_item_line_keeps_its_knobs_where_they_were() {
    is("process  k=drums . kick\n\"1\"->k", "process k = drums.kick\n\"1\" -> k\n");
    is(
        "tempo = 90bpm\nprocess k=drums.kick{decay=100ms;level=-0.5 ;drive=2;}// c\nprocess b = synth.acid_bass voices  3",
        "tempo = 90bpm\nprocess k = drums.kick { decay = 100ms; level = -0.5; drive = 2 }  // c\nprocess b = synth.acid_bass voices 3\n",
    );
    is(
        "process k = drums.kick {\n  decay = 100ms;   level = 0.5\n\n// c\n  drive = 2 }\nk -> out",
        "process k = drums.kick {\n    decay = 100ms\n    level = 0.5\n\n    // c\n    drive = 2\n}\nk -> out\n",
    );
    let long = format!("process k = drums.kick {{ {} }}", ["decay = 100ms"; 7].join("; "));
    assert_eq!(format(&long).unwrap().lines().count(), 9);
}

#[test]
fn a_file_that_does_not_parse_is_an_error() {
    assert!(format("process p() { out = (1 }").unwrap_err().message.contains("unclosed"));
}

/// A function on a line is a binding, and one in a block is a process without
/// the word: on one line while it holds one statement and fits. Its `=` is in no column.
#[test]
fn a_function_is_laid_out_as_a_binding_or_as_a_process() {
    is(
        "root=55Hz\nwarm( x,amount )=x|>tanh(1+amount*4)\n|> lpf(3kHz,0.7)\n",
        "root = 55Hz\nwarm(x, amount) = x\n    |> tanh(1 + amount * 4)\n    |> lpf(3kHz, 0.7)\n",
    );
    is(
        "wah(x ,k){ // c\nswell=env_follow(x,20ms)*k\n  out = x|>bpf(400Hz+swell*2kHz,2) }\nf(x){out=x}\nf(1Hz) -> v.k",
        "wah(x, k) {  // c\n    swell = env_follow(x, 20ms) * k\n    out   = x |> bpf(400Hz + swell * 2kHz, 2)\n}\nf(x) { out = x }\nf(1Hz) -> v.k\n",
    );
    is("a = 1\nf(x, k)\n{\ny = x; out = y * k\n}", "a = 1\nf(x, k) {\n    y   = x\n    out = y * k\n}\n");
}
