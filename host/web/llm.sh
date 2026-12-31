#!/usr/bin/env bash
# The text for language models. Two steps, in under a second:
#
#   1. The tables of skills/writing-fugue/reference/ are those of docs/CHEATSHEET.md.
#      Each region between `<!-- docgen:… -->` or `<!-- shared:… -->` marks is
#      copied from the cheat sheet's region with the same mark.
#   2. static/llm.md, which the page's Copy as Markdown button copies, is SKILL.md and
#      then the reference files, by name, with a blank line before each.
#
# build.sh runs it. By itself it needs a cheat sheet that is up to date
# (`cargo run -p fugue-validate --bin fugue-docgen -- write`).
# tests/sessions/page.test.mjs fails when either step was forgotten.

set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

SKILL=skills/writing-fugue
for f in "$SKILL"/reference/*.md; do
  awk '
    /^<!-- (docgen|shared):/   { mark = $0; if (NR != FNR) { print; if (!(mark in body)) { print "no such region in the cheat sheet: " mark > "/dev/stderr"; exit 1 }; printf "%s", body[mark] }; next }
    /^<!-- \/(docgen|shared):/ { mark = ""; if (NR != FNR) print; next }
    NR == FNR                  { if (mark != "") body[mark] = body[mark] $0 "\n"; next }
    mark == ""                 { print }
  ' docs/CHEATSHEET.md "$f" > "$f.new" || { rm -f "$f.new"; exit 1; }
  if cmp -s "$f" "$f.new"; then rm "$f.new"; else mv "$f.new" "$f"; echo "wrote $f"; fi
done

{
  cat "$SKILL/SKILL.md"
  for f in "$SKILL"/reference/*.md; do echo; cat "$f"; done
} > host/web/static/llm.md
