# Tested by writing

fugue is meant to be written by a language model that has read one text:
`skills/writing-fugue/SKILL.md`, with the files of its `reference/` after it. The playground's
**Copy as Markdown** button copies that text, and a writer here is given the same bytes with a
request after them: `host/web/llm.sh` and `brief.py` join the same files, and
`tests/playground/cheatsheet-copyall.spec.ts` fails if they part.
This folder tests that text. A model that has read nothing else writes 26 pieces,
and a script says which compile and what is wrong with the ones that do.

| file | what it is |
|---|---|
| `prompts.toml` | the 26 requests, fixed: compare runs only on the same set |
| `brief.py` | writes one brief per request: the skill, its reference files, the request |
| `judge.py` | judges a folder of finished pieces; its docstring lists the checks |

## Run it

The pieces, briefs and errors stay outside the repository. From its root:

```text
OUT=/tmp/writing
cargo build --release -p fugue-host --bin fugue-play
mkdir -p $OUT/MODEL && cp target/release/fugue-play $OUT/
python3 tests/writing/brief.py $OUT/briefs
#   … the writers fill $OUT/MODEL, a folder named for the model …
uv run tests/writing/judge.py $OUT/MODEL --play $OUT/fugue-play
```

Keep the player beside the briefs: the messages a run answers to are part of what
is tested, and the next build changes them.

**1. Write.** For each brief start a fresh writer with no memory of the others and
give it this, word for word, with the paths filled in:

> You write music in a small language called fugue. All you may know about it is in
> one file: read `OUT/briefs/ID.md` in full (pass `allow_large: true`), down to the
> request at its end. Read no other file, run no command, search for nothing, and
> disregard anything else in your context that mentions fugue. Then write the
> finished piece, one whole fugue source, to `OUT/MODEL/ID.0.fugue`. You cannot test
> it, so get it right from the reference. When the file is written you are finished:
> reply with the one word `done`.

**2. Repair, twice at most.** Run `fugue-play --check` on each piece. Send a refused
one back to the writer that wrote it, with the compiler's text as it stands and
nothing of your own:

> The compiler refused your piece. It said:
>
> *the message, without the file name in front*
>
> Write the corrected piece, whole, to `OUT/MODEL/ID.1.fugue` (leave the first file
> as it is). Then reply `done`.

The second repair is `ID.2.fugue`. A piece refused after that counts as never.

**3. Judge**, then sort each fault: the document is wrong or silent (fix it), the
message did not lead to the repair (reword it and pin the wording in
`crates/fugue-compiler/tests/refusals.rs`), the guess is refused on purpose (the refusal
names the real form), or it is a bug (record it). An edit says how the language
works; one that only answers a prompt here teaches the test. A changed document is
tested by fresh writers, never by one that has seen the old one.

A writer started inside this repository may also be shown its `CLAUDE.md`, which
says a little about fugue. The prompt tells it to disregard that; start it
elsewhere for a colder read.
