//! `a(k,n)` in a quote, k strikes spread over n steps, and `a(k,n,s)`, the same
//! turned s steps to the left, written out as the plain steps they stand for. The
//! engine never reads one.

use alloc::{format, string::String, vec, vec::Vec};
use core::iter::repeat_n;

use fugue_pattern::mininotation::{parse, tokenize, ParseError, Token, TRANSFORMS};

use crate::limits;

/// The most steps of `a(k,n)`.
const MAX_STEPS: i64 = 64;

/// A quote with each `a(3,8)` as `[a ~ ~ a ~ ~ a ~]`, its structure checked, and
/// if it had one, where its atoms were: the `places` of a `PatternExpr::Mini`.
pub(crate) fn write_out(quote: &str) -> Result<(String, Vec<(u32, u32)>), ParseError> {
    // Blanks for each `(k,n)`, so that every other byte stays where it was.
    let (mut plain, mut rhythms) = (String::new(), Vec::new());
    for (at, _) in quote.match_indices('(') {
        plain.push_str(&quote[plain.len()..at]);
        // What is wrong before it is said first.
        let (strikes, end) = read_euclid(quote, at).or_else(|e| tokenize(&plain, &[]).and(Err(e)))?;
        plain.extend(repeat_n(' ', end - at));
        rhythms.push((at, end, strikes));
    }
    plain.push_str(&quote[plain.len()..]);
    parse::<(), _>(&plain, |_| Ok(Some(())))?;
    let Some(&(first, ..)) = rhythms.first() else { return Ok((plain, vec![])) };

    let tokens = tokenize(&plain, &[])?;
    let ends = tokens.iter().skip(1).map(|(_, at)| *at).chain([plain.len()]);
    let mut rhythms = rhythms.into_iter().peekable();
    let (mut text, mut places) = (String::new(), Vec::new());
    // Where each open group starts in `text` and `places`.
    let mut open = Vec::new();
    for (&(token, mut at), end) in tokens.iter().zip(ends) {
        let here = (text.len(), places.len());
        // Where the step that ends with this token starts.
        let mut step = match token {
            Token::Atom(..) | Token::Tilde => Some(here),
            Token::RBracket | Token::RAngle => open.pop(),
            _ => None,
        };
        match token {
            Token::Atom(_, atom) => places.push((atom, at as u32)),
            Token::LBracket | Token::LAngle => open.push(here),
            _ => {}
        }
        while let Some((from, to, strikes)) = rhythms.next_if(|r| r.0 < end) {
            let Some((start, first_place)) = step.take() else {
                return Err(ParseError { pos: from, msg: "`(k,n)` goes right after its step, before a `*` or a `?`".into() });
            };
            text.push_str(plain[at..from].trim_end());
            at = to;
            let (one, own) = (text.split_off(start), places.split_off(first_place));
            if start + strikes.len() * (one.len() + 1) > limits::QUOTE {
                let msg = format!("with its `(k,n)` steps written out this quote is longer than {} characters: nest fewer", limits::QUOTE);
                return Err(ParseError { pos: from, msg });
            }
            let steps: Vec<&str> = strikes.iter().map(|&strike| if strike { &*one } else { "~" }).collect();
            text.push_str(&format!("[{}]", steps.join(" ")));
            strikes.iter().filter(|&&strike| strike).for_each(|_| places.extend_from_slice(&own));
        }
        text.push_str(&plain[at..end]);
    }
    // The steps written out nest one deeper.
    parse::<(), _>(&text, |_| Ok(Some(()))).map_err(|e| ParseError { pos: first, ..e })?;
    Ok((text, places))
}

/// `strikes` spread as evenly as they go over `steps`, the first on the first
/// step. Bjorklund's algorithm as Tidal's `bjorklund` runs it, which decides
/// where the longer gaps fall: start from the strikes and the rests, and join
/// the two kinds of group in pairs until at most one is left over.
fn rhythm(strikes: usize, steps: usize) -> Vec<bool> {
    let (mut n, mut group) = (strikes, vec![true]);
    let (mut over, mut rest) = (steps - n, vec![false]);
    while n.min(over) > 1 {
        let joined = [&group[..], &rest[..]].concat();
        if n > over {
            rest = group;
        }
        (n, over) = (n.min(over), n.abs_diff(over));
        group = joined;
    }
    [group.repeat(n), rest.repeat(over)].concat()
}

/// The `(k,n)` or `(k,n,s)` at byte `at`: which steps it strikes, and the byte after
/// it. The turn is Tidal's `_euclidOff`, step `i` playing what step `i + s` would.
/// An error for a transform called inside the quote and for parentheses standing in for `[…]`.
/// The word before the `(` is read off the text because `_` splits atoms, and
/// `degrade_by` is one word.
fn read_euclid(input: &str, at: usize) -> Result<(Vec<bool>, usize), ParseError> {
    let before = input.get(..at).unwrap_or_default().trim_end();
    let head = before.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
    if TRANSFORMS.iter().any(|t| t.split('(').next() == Some(head)) {
        return Err(ParseError {
            pos: before.len() - head.len(),
            msg: format!(
                "a transform goes after the quote, not in it: apply `{head}` outside the quote \
                 (`\"…\" |> {head}(…)`)"
            ),
        });
    }
    if before.is_empty() || before.ends_with(['[', '<', ',']) {
        return Err(ParseError { pos: at, msg: "unexpected `(`: group steps with `[…]`".into() });
    }
    let inside = input.get(at + 1..).and_then(|rest| rest.split_once(')')).map(|(inside, _)| inside);
    // `parse` alone would take `+3`.
    let whole = |s: &str| s.trim().parse::<i64>().ok().filter(|_| !s.contains('+'));
    let counts: Option<Vec<i64>> = inside.and_then(|s| s.split(',').map(whole).collect());
    match (inside, counts.as_deref()) {
        (Some(inside), Some(&[k, n, ref turn @ ..])) if (1..=n).contains(&k) && n <= MAX_STEPS && turn.len() < 2 => {
            let mut strikes = rhythm(k as usize, n as usize);
            strikes.rotate_left(turn.first().map_or(0, |turn| turn.rem_euclid(n)) as usize);
            Ok((strikes, at + inside.len() + 2))
        }
        _ => Err(ParseError {
            pos: at,
            msg: format!(
                "`a(3,8)` spreads 3 strikes over 8 steps: it takes two whole numbers, the first from 1 up to the \
                 second, and the second at most {MAX_STEPS}{}",
                match inside.map_or(0, |s| s.matches(',').count()) {
                    0 | 1 => "",
                    _ => ". A third, any whole number, turns the rhythm that many steps to the left",
                }
            ),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::sync::Arc;
    use fugue_pattern::{mininotation::{parse_located, MAX_DEPTH}, Cycle, Pattern, Span, State};

    /// The pattern the engine makes of a quote.
    fn built(quote: &str) -> Result<Arc<dyn Pattern<i32>>, ParseError> {
        let (text, places) = write_out(quote)?;
        parse_located(&text, Some(0), &places, |s| s.parse::<i32>().map(Some).map_err(|e| e.to_string()))
    }

    fn cycles(n: i64) -> State {
        State::new(Span::new(Cycle::ZERO, Cycle::from_int(n)))
    }

    /// The events of two cycles, each `(whole, value)`, sorted.
    fn two_cycles(quote: &str) -> Vec<(Cycle, Cycle, i32)> {
        let p = built(quote).unwrap_or_else(|e| panic!("`{quote}`: {e}"));
        let mut evs: Vec<_> = p.query(cycles(2)).iter().map(|e| e.whole.map(|w| (w.start, w.end, e.value)).expect("a whole")).collect();
        evs.sort();
        evs
    }

    /// The error of a quote.
    fn refusal(quote: &str) -> ParseError {
        write_out(quote).err().unwrap_or_else(|| panic!("`{quote}` is not refused"))
    }

    #[test]
    fn a_euclid_is_its_steps_written_out() {
        // Worked out by hand-porting Tidal 1.9.5's `Sound.Tidal.Bjorklund`. Tidal
        // itself has been run only on those in `oracle_euclid` in `fugue-pattern`.
        for (k, n, want) in [
            (1, 4, "x..."), (2, 5, "x.x.."), (3, 4, "xxx."), (3, 5, "x.x.x"), (3, 7, "x.x.x.."), (2, 3, "xx."), (7, 9, "x.xxx.xxx"), (7, 10, "x.xx.xx.xx"), (3, 8, "x..x..x."),
            (4, 7, "x.x.x.x"), (4, 9, "x.x.x.x.."), (4, 11, "x..x..x..x."), (4, 12, "x..x..x..x.."), (5, 6, "xxxxx."),
            (5, 7, "x.xx.xx"), (5, 8, "x.xx.xx."), (5, 9, "x.x.x.x.x"), (5, 11, "x.x.x.x.x.."), (5, 12, "x..x.x..x.x."),
            (5, 16, "x..x..x..x..x..."), (7, 8, "xxxxxxx."), (7, 12, "x.xx.x.xx.x."), (7, 16, "x..x.x.x..x.x.x."),
            (9, 16, "x.xx.x.x.xx.x.x."), (11, 24, "x..x.x.x.x.x..x.x.x.x.x."), (13, 24, "x.xx.x.x.x.x.xx.x.x.x.x."), (6, 6, "xxxxxx"),
        ] {
            let steps: Vec<&str> = want.chars().map(|c| if c == 'x' { "<1 [2 3]>" } else { "~" }).collect();
            let euclid = two_cycles(&format!("4 <1 [2 3]>({k},{n}) 5"));
            assert_eq!(euclid, two_cycles(&format!("4 [{}] 5", steps.join(" "))), "({k},{n})");
        }
        // Then `*`, then `?`, as they stand.
        assert_eq!(two_cycles("1(3,8)*2 2"), two_cycles("[1 ~ ~ 1 ~ ~ 1 ~]*2 2"));
        assert_eq!(two_cycles("[1,2](2,3)?0"), two_cycles("[1,2] [1,2] ~"));
    }

    /// Tidal's `_euclidOff n k s` is `rotL (s%k)` of the rhythm: step `i` plays what step
    /// `i + s` would, so a rhythm turned by one starts on its second step.
    #[test]
    fn a_third_number_turns_the_rhythm_to_the_left() {
        // (3,8) by hand, as Tidal 1.9.4 plays each.
        for (turn, want) in [(0, "x..x..x."), (1, "..x..x.x"), (2, ".x..x.x."), (3, "x..x.x.."), (7, ".x..x..x"), (-1, ".x..x..x"), (-6, ".x..x.x."), (10, ".x..x.x.")] {
            let steps: Vec<&str> = want.chars().map(|c| if c == 'x' { "1" } else { "~" }).collect();
            assert_eq!(write_out(&format!("1(3,8,{turn})")).unwrap().0, format!("[{}]", steps.join(" ")), "{turn}");
        }
        // Every one by the definition, and a whole turn, either way, is none.
        let strikes = |quote: &str| -> Vec<bool> { write_out(quote).unwrap().0.trim_matches(['[', ']']).split(' ').map(|s| s == "1").collect() };
        for n in 1..=16_i64 {
            for k in 1..=n {
                let plain = strikes(&format!("1({k},{n})"));
                for turn in -2 * n..=2 * n {
                    let turned = strikes(&format!("1({k},{n},{turn})"));
                    let by_hand: Vec<bool> = (0..n).map(|i| plain[(i + turn).rem_euclid(n) as usize]).collect();
                    assert_eq!(turned, by_hand, "({k},{n},{turn})");
                }
            }
        }
        // The furthest a number can turn it; and in a `<1 2>` one cycle plays one item throughout.
        assert_eq!(strikes(&format!("1(3,8,{})", i64::MIN)), strikes("1(3,8)"));
        assert_eq!(two_cycles("<1 2>(3,8,2)"), two_cycles("<[~ 1 ~ ~ 1 ~ 1 ~] [~ 2 ~ ~ 2 ~ 2 ~]>"));
        // Each strike lights as the one atom it copies.
        assert_eq!(write_out("4 a(2,3, -1 )*2").unwrap(), ("4 [~ a a]*2".into(), vec![(0, 0), (1, 2), (1, 2)]));
    }

    #[test]
    fn every_euclid_has_its_strikes_as_even_as_they_go() {
        let mut all = 0xcbf2_9ce4_8422_2325_u64;
        for n in 1..=MAX_STEPS {
            for k in 1..=n {
                let p = built(&format!("1({k},{n})")).unwrap();
                let at: Vec<i64> = p.query(cycles(1)).iter().map(|e| (e.part.start * Cycle::from_int(n)).num()).collect();
                assert_eq!((at.len() as i64, at[0]), (k, 0), "({k},{n})");
                for step in 0..n {
                    all = (all ^ u64::from(at.contains(&step))).wrapping_mul(0x100_0000_01b3);
                }
                let gaps = at.iter().zip(at.iter().skip(1).chain([&n])).map(|(a, b)| b - a);
                // The last gap takes what is left over: (2,5) is 2 and 3.
                assert!(gaps.clone().take(k as usize - 1).all(|g| g == n / k || g == (n + k - 1) / k), "({k},{n}): {:?}", gaps.collect::<Vec<_>>());
            }
        }
        // FNV-1a over every step of all 2,080, from the same port of Tidal's source.
        assert_eq!(all, 0x7c89789962b5a6fb);
    }

    #[test]
    fn a_transform_inside_a_quote_is_refused_with_where_it_goes() {
        // Combinators apply outside the quote via `|>`. A `name(...)` call
        // inside one errors with a hint rather than mis-parsing the name as
        // an atom.
        let err = refusal("rev(1 2)");
        assert!(
            err.msg.contains("apply `rev` outside the quote"),
            "got: {}",
            err.msg
        );
    }

    #[test]
    fn a_paren_group_is_euclid_unless_its_head_is_a_transform() {
        for (src, what, pos) in [
            ("1(8,3)", "spreads 3 strikes over 8 steps", 1),
            ("1 [2 3](3,8,1,1)", "spreads 3 strikes over 8 steps", 7),
            ("c#4(<3 5>,8)", "spreads 3 strikes over 8 steps", 3),
            ("1*2(3,8)", "goes right after its step", 3),
            ("1 degrade_by(0.3)", "apply `degrade_by` outside the quote", 2),
            ("swing_by(1/3, 8)", "apply `swing_by` outside the quote", 0),
            ("(1 2)", "group steps with `[…]`", 0),
            ("1 [(1 2)]", "group steps with `[…]`", 3),
        ] {
            let err = refusal(src);
            assert!(err.msg.contains(what), "`{src}`: got {}", err.msg);
            assert_eq!(err.pos, pos, "`{src}`");
        }
    }

    #[test]
    fn a_quote_is_written_out_as_it_stands() {
        for (quote, want) in [
            ("a3 [b3, 0]? <c4 _ d4>*2 ~", "a3 [b3, 0]? <c4 _ d4>*2 ~"),
            ("1(3,8)", "[1 ~ ~ 1 ~ ~ 1 ~]"),
            ("1(1,1)2", "[1]2"),
            ("x  a3 (3,4)*2? _ <b c>( 1 , 2 )?0.3", "x  [a3 a3 a3 ~]*2? _ [<b c> ~]?0.3"),
            ("[c4,e4(2,3)](1,2) ~(1,2)", "[[c4,[e4 e4 ~]] ~] [~ ~]"),
        ] {
            assert_eq!(write_out(quote).unwrap().0, want, "`{quote}`");
        }
        assert_eq!(write_out("a? b").unwrap().1, []);
        // Atoms 0, 2 and 3 of the quote, a rest between, at bytes 0, 4 and 6.
        let (text, places) = write_out("a ~ b c(2,3)").unwrap();
        assert_eq!((&*text, places), ("a ~ b [c c ~]", vec![(0, 0), (2, 4), (3, 6), (3, 6)]));
    }

    /// What `oracle_euclid` in `fugue-pattern/tests/oracle_tidal.rs` has Tidal
    /// play as written and fugue as written out.
    #[test]
    fn what_tidal_is_asked_about_is_written_out_so() {
        for (quote, want) in [
            ("1(3,8)", "[1 ~ ~ 1 ~ ~ 1 ~]"),
            ("1(3,4)", "[1 1 1 ~]"),
            ("1(5,8)", "[1 ~ 1 1 ~ 1 1 ~]"),
            ("1(7,16)", "[1 ~ ~ 1 ~ 1 ~ 1 ~ ~ 1 ~ 1 ~ 1 ~]"),
            ("1(4,4)", "[1 1 1 1]"),
            ("<1 2>(3,8)", "[<1 2> ~ ~ <1 2> ~ ~ <1 2> ~]"),
            ("[1 2](3,5) 3", "[[1 2] ~ [1 2] ~ [1 2]] 3"),
            ("[1,2](2,5)", "[[1,2] ~ [1,2] ~ ~]"),
            ("1(3,8)*2 2", "[1 ~ ~ 1 ~ ~ 1 ~]*2 2"),
            ("1(3,8,2)", "[~ 1 ~ ~ 1 ~ 1 ~]"),
            ("1(3,8,-1)", "[~ 1 ~ ~ 1 ~ ~ 1]"),
            ("1(5,8,10)", "[1 1 ~ 1 1 ~ 1 ~]"),
            ("[1 2](3,8,2)*2 3", "[~ [1 2] ~ ~ [1 2] ~ [1 2] ~]*2 3"),
        ] {
            assert_eq!(write_out(quote).unwrap().0, want, "`{quote}`");
        }
    }

    #[test]
    fn a_strike_lights_up_and_draws_as_the_atom_it_copies() {
        let of = |quote: &str| {
            let evs = built(quote).unwrap().query(cycles(8));
            evs.iter().map(|e| (e.value, e.src, e.seed_site)).collect::<Vec<_>>()
        };
        for (value, src, atom) in of("~ 10(3,8) [20 30](5,8) 40") {
            let want = match value { 10 => ((2, 4), 1), 20 => ((11, 13), 2), 30 => ((14, 16), 3), _ => ((23, 25), 4) };
            assert_eq!((src, atom), (Some(want.0), Some(want.1)), "{value}");
        }
        // An atom the engine cannot read is pointed at where it was written.
        assert_eq!(built("1(3,8) x(2,3)").err().map(|e| e.pos), Some(7));
        // One `?` over the strikes draws by the atom's place in the quote, so what follows a
        // rhythm drops what it does with nothing written out before it.
        let last = |quote: &str| -> Vec<Cycle> {
            built(quote).unwrap().query(cycles(64)).iter().filter(|e| e.value == 2).map(|e| e.part.start).collect()
        };
        assert_eq!(last("1(5,8) 2?"), last("1 2?"));
        assert!((16..48).contains(&last("1 2?").len()));
    }

    #[test]
    fn what_a_quote_may_hold_is_bounded() {
        let ok = |quote: &str| write_out(quote).is_ok();
        for (quote, fine) in [
            ("1(3,0)", false), ("1(9,8)", false), ("1(0,8)", false), ("1(1,64)", true), ("1(1,65)", false),
            ("1(3,99999999999999999999999)", false), ("1(3,8", false), ("1(3 8)", false), ("1(3,8,2)", true), ("1(3,8,-9)", true), ("1(3,8,)", false), ("1(3,8,+1)", false), ("1(3,8,<1 2>)", false),
            ("1(3,8,1.5)", false), ("1(3,8,1,1)", false), ("1(3,8,99999999999999999999999)", false), ("1(0,0,0)", false),
            ("1(-3,8)", false), ("1(+3,8)", false), ("1()", false), ("1(é,8)", false), ("[1,(3,8)]", false),
            ("1*2(3,8)", false), ("1?(3,8)", false), ("1(3,8)(3,8)", false), ("_(3,8)", false), ("1 _(3,8)", false),
            ("[1(3,8) 2](5,8)*2? ~(3,8) 1( 3 , 8 )", true), ("1(0,0)", false), ("1(3,8) [", false), ("((3,8)", false),
        ] {
            assert_eq!(ok(quote), fine, "`{quote}`");
        }
        // 4,096 strikes fit; 64 times as many, or as many of a long name, do not.
        assert!(ok("[1(64,64)](64,64)"));
        let nested = |deep: usize| format!("{}1{}", "[".repeat(deep), "](64,64)".repeat(deep));
        let long = format!("{}(64,64)", "a".repeat(limits::QUOTE / 64));
        let many = "1(64,64) ".repeat(100_000);
        for quote in [&nested(3), &nested(60), &long, &many] {
            assert!(refusal(quote).msg.contains("written out this quote is longer than 16384 characters"));
        }
        // One deep for each rhythm.
        let once = |deep: usize| format!("{}1{}", "[".repeat(deep), "](1,1)".repeat(deep));
        assert!(ok(&once(MAX_DEPTH / 2)));
        assert_eq!(refusal(&once(MAX_DEPTH / 2 + 1)).msg, "groups nest more than 64 deep");
    }
}
