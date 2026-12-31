# Vendored files

The site loads no code, style or font from another origin. These files are third-party code
and fonts, copied here so the pages work offline and cannot break when a CDN
changes. Licences: `LICENSES.txt`.

| File | From |
|---|---|
| `codemirror.js` | `@codemirror/state` 6.7.0, `@codemirror/view` 6.43.3, `@codemirror/commands` 6.10.4, `@codemirror/language` 6.12.4, `@codemirror/autocomplete` 6.20.4, `@lezer/highlight` 1.2.1, with their dependencies `@lezer/common` 1.5.7, `@marijn/find-cluster-break` 1.0.4, `style-mod` 4.1.5, `w3c-keyname` 2.2.8 (MIT) |
| `goatcounter-count.js` | GoatCounter's count script, version 5, <https://gc.zgo.at/count.v5.js>, SHA-384 `atnOLvQb9t+jTSipvd75X2yginT4PjVbqDdlJAmxMm+wYElFmeR6EmLP5bYeoRVQ` in base64 (ISC) |
| `fonts/bricolage-grotesque.woff2` | `@fontsource-variable/bricolage-grotesque` 5.3.2, `files/bricolage-grotesque-latin-opsz-normal.woff2` (OFL-1.1) |
| `fonts/space-grotesk.woff2` | `@fontsource-variable/space-grotesk` 5.3.1, `files/space-grotesk-latin-wght-normal.woff2` (OFL-1.1) |
| `fonts/jetbrains-mono.woff2`, `fonts/jetbrains-mono-italic.woff2` | `@fontsource-variable/jetbrains-mono` 5.3.1, `files/jetbrains-mono-latin-wght-{normal,italic}.woff2` (OFL-1.1) |
| `fonts/caveat.woff2` | `@fontsource-variable/caveat` 5.3.1, `files/caveat-latin-wght-normal.woff2` (OFL-1.1) |

`goatcounter-count.js` sends each visit to the address in `data-goatcounter` on the pages'
tags, `https://fuguefm.goatcounter.com/count`. On localhost, and inside another page's
frame, it sends nothing and says so in the console.

## Rebuilding

The bundle holds exactly the names the site imports. From an empty directory,
with Node:

```sh
npm init -y
npm install --save-exact @codemirror/state@6.7.0 @codemirror/view@6.43.3 \
  @codemirror/commands@6.10.4 @codemirror/language@6.12.4 \
  @codemirror/autocomplete@6.20.4 @lezer/highlight@1.2.1 \
  esbuild@0.25.0 \
  @fontsource-variable/bricolage-grotesque@5.3.2 @fontsource-variable/space-grotesk@5.3.1 \
  @fontsource-variable/jetbrains-mono@5.3.1 @fontsource-variable/caveat@5.3.1

cat > cm.js <<'JS'
export { EditorState, StateField, StateEffect, Transaction, ChangeSet, MapMode } from "@codemirror/state";
export { EditorView, keymap, lineNumbers, highlightActiveLine, highlightActiveLineGutter, drawSelection, Decoration, WidgetType } from "@codemirror/view";
export { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
export { StreamLanguage, syntaxHighlighting, HighlightStyle, bracketMatching } from "@codemirror/language";
export { autocompletion } from "@codemirror/autocomplete";
export { tags } from "@lezer/highlight";
JS

npx esbuild cm.js --bundle --format=esm --minify --legal-comments=none --target=es2020 --outfile=codemirror.js
```

The build is deterministic: the same versions give the same bytes
(SHA-256 `66b5e538…`).

One CodeMirror bundle matters for more than tidiness: highlighting matches
facets and tags by identity, so two copies of `@codemirror/view` or
`@lezer/highlight` on one page silently turn syntax colouring off.
