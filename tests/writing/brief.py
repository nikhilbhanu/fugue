"""Write one brief a prompt: the text the playground's Copy as Markdown button copies
(skills/writing-fugue: SKILL.md, then each file of reference/), then the request.

    python3 tests/writing/brief.py OUT

A writer reads `OUT/<id>.md` and nothing else.
"""
import pathlib
import sys
import tomllib

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]

REQUEST = """

---

# The request

{asks}

If fugue cannot do some part of this, write the nearest thing it can do and say so in a
`//` comment at the top of the file.
"""


def sheet():
    """What host/web/llm.sh writes to static/llm.md."""
    skill = REPO / "skills/writing-fugue"
    return "\n".join(p.read_text() for p in [skill / "SKILL.md", *sorted(skill.glob("reference/*.md"))])


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    text = sheet()
    prompts = tomllib.loads((HERE / "prompts.toml").read_text())["prompt"]
    for p in prompts:
        (out / f"{p['id']}.md").write_text(text + REQUEST.format(asks=p["asks"]))
    print(f"brief: {len(prompts)} briefs of {len(text)} characters in {out}")


if __name__ == "__main__":
    main()
