// K-WASM-Parity: load the fugue-wasm bundle in Node (same wasm bytes
// the browser runs), render a `.fugue` source, and diff sample-by-sample
// against the WAV that `fugue-play --render` produces natively.
//
// The claim is "the browser interpreter produces the same samples as the
// native interpreter, bit for bit." Node 22+ runs the same wasm-bindgen
// `--target web` output that the browser does (the JS glue uses only
// TextDecoder/TextEncoder/WebAssembly, all available in Node), so it is
// provable here without a browser.
//
// With `--input <wav>` the patch's audio input is fed from that mono WAV,
// as `fugue-play --input-file` feeds it: it is what the patch's `live`
// hears. The worklet path (`render(frames, true)` over
// `live_ptr`) carries it.
//
// Usage:
//   node tests/parity/parity.mjs <patch.fugue> <native.wav> [--duration SECS] [--input WAV]
//
// Exit codes:
//   0 — every sample has the same bits
//   1 — diverged or wrong shape
//
// The driving shell script (`scripts/k-gates/K-WASM-Parity.sh`) builds
// the wasm bundle, renders the native WAV, and invokes this for each
// patch in the test set.

import { readFile } from "node:fs/promises";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..", "..");
const STATIC_DIR = path.join(
  REPO_ROOT,
  "host",
  "web",
  "static",
);

const SAMPLE_RATE = 48000; // fugue's one rate

function parseArgs(argv) {
  const args = { duration: 1.0 };
  const positional = [];
  for (let i = 2; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--duration") args.duration = parseFloat(argv[++i]);
    else if (a === "--input") args.input = argv[++i];
    else if (a.startsWith("--")) throw new Error(`unknown flag ${a}`);
    else positional.push(a);
  }
  if (positional.length !== 2) {
    throw new Error(
      "usage: parity.mjs <patch.fugue> <native.wav> [--duration SECS] [--input WAV]",
    );
  }
  args.patch = positional[0];
  args.wav = positional[1];
  return args;
}

async function loadFugueWasm() {
  const wasmPath = path.join(STATIC_DIR, "fugue_wasm_bg.wasm");
  const jsPath = path.join(STATIC_DIR, "fugue_wasm.js");
  // Bytes given as `module_or_path`, so the glue does not fetch.
  const wasmBytes = await readFile(wasmPath);
  const mod = await import(`file://${jsPath}`);
  const exports = await mod.default({ module_or_path: wasmBytes });
  return { mod, memory: exports.memory };
}

// Minimal WAV reader for the 32-bit float WAVs that `hound` writes.
// Handles both `WAVE_FORMAT_IEEE_FLOAT` (format = 3) and the
// `WAVE_FORMAT_EXTENSIBLE` (format = 0xFFFE) flavor that some libraries
// emit; both interpret 32-bit samples as little-endian float32.
function readWavFloat32(p) {
  const bytes = readFileSync(p);
  if (bytes.toString("ascii", 0, 4) !== "RIFF") {
    throw new Error(`${p}: not a RIFF file`);
  }
  if (bytes.toString("ascii", 8, 12) !== "WAVE") {
    throw new Error(`${p}: not a WAVE file`);
  }
  let offset = 12;
  let channels = 0;
  let sampleRate = 0;
  let bitsPerSample = 0;
  let data = null;
  while (offset + 8 <= bytes.length) {
    const id = bytes.toString("ascii", offset, offset + 4);
    const size = bytes.readUInt32LE(offset + 4);
    if (id === "fmt ") {
      channels = bytes.readUInt16LE(offset + 10);
      sampleRate = bytes.readUInt32LE(offset + 12);
      bitsPerSample = bytes.readUInt16LE(offset + 22);
    } else if (id === "data") {
      data = bytes.subarray(offset + 8, offset + 8 + size);
      break;
    }
    // Pad odd-sized chunks per RIFF spec.
    offset += 8 + size + (size & 1);
  }
  if (!data) throw new Error(`${p}: no data chunk`);
  if (bitsPerSample !== 32) {
    throw new Error(`${p}: expected 32-bit samples, got ${bitsPerSample}`);
  }
  // Copy out so the view isn't tied to the Buffer's lifetime.
  const f32 = new Float32Array(data.length / 4);
  for (let i = 0; i < f32.length; i++) f32[i] = data.readFloatLE(i * 4);
  return { samples: f32, channels, sampleRate };
}

function renderWasm({ mod, memory }, source, durationSecs, input) {
  const engine = new mod.Engine(source);
  const outArity = engine.output_arity();
  if (outArity === 0) {
    throw new Error("patch has zero outputs");
  }
  if (input && !JSON.parse(engine.manifest()).live) {
    throw new Error("--input given but the patch has no audio input");
  }
  const totalFrames = Math.round(SAMPLE_RATE * durationSecs);
  const out = new Float32Array(totalFrames * outArity);
  const BLOCK = 128; // the AudioWorklet quantum
  for (let at = 0; at < totalFrames; at += BLOCK) {
    const frames = Math.min(BLOCK, totalFrames - at);
    if (input) {
      // Silence after the file ends, as `--input-file` does.
      const live = new Float32Array(memory.buffer, engine.live_ptr(), frames);
      for (let i = 0; i < frames; i++) live[i] = input[at + i] ?? 0;
    }
    engine.render(frames, !!input);
    const view = new Float32Array(memory.buffer, engine.out_ptr(), frames * outArity);
    out.set(view, at * outArity);
  }
  return { samples: out, outArity };
}

// Bit-for-bit: two samples match only if their 32-bit patterns are equal
// (so -0 against +0, or two different NaNs, is a mismatch too).
function diffStats(a, b) {
  if (a.length !== b.length) {
    return { ok: false, reason: `length mismatch ${a.length} vs ${b.length}` };
  }
  const ab = new Uint32Array(a.buffer, a.byteOffset, a.length);
  const bb = new Uint32Array(b.buffer, b.byteOffset, b.length);
  let maxAbs = 0;
  let maxAbsIdx = -1;
  let sumSq = 0;
  let firstMismatchIdx = -1;
  let mismatches = 0;
  for (let i = 0; i < a.length; i++) {
    if (ab[i] === bb[i]) continue;
    mismatches++;
    if (firstMismatchIdx === -1) firstMismatchIdx = i;
    const d = Math.abs(a[i] - b[i]);
    if (d > maxAbs) {
      maxAbs = d;
      maxAbsIdx = i;
    }
    sumSq += d * d;
  }
  return {
    ok: mismatches === 0,
    mismatches,
    maxAbs,
    maxAbsIdx,
    rms: Math.sqrt(sumSq / a.length),
    firstMismatchIdx,
    samples: a.length,
  };
}

async function main() {
  const args = parseArgs(process.argv);

  const source = await readFile(args.patch, "utf-8");
  const wasmMod = await loadFugueWasm();
  const input = args.input ? readWavFloat32(args.input).samples : null;
  const wasm = renderWasm(wasmMod, source, args.duration, input);
  const native = readWavFloat32(args.wav);

  if (native.sampleRate !== SAMPLE_RATE) {
    console.error(
      `sample-rate mismatch: the native WAV is ${native.sampleRate} Hz, not ${SAMPLE_RATE}`,
    );
    process.exit(1);
  }
  if (native.channels !== wasm.outArity) {
    console.error(
      `channel mismatch: native=${native.channels} vs wasm out_arity=${wasm.outArity}`,
    );
    process.exit(1);
  }

  const stats = diffStats(native.samples, wasm.samples);
  if (!stats.ok) {
    console.error(`parity: DIVERGED on ${path.basename(args.patch)}`);
    if (stats.reason) console.error(`  ${stats.reason}`);
    else {
      console.error(`  ${stats.mismatches} of ${stats.samples} samples differ`);
      console.error(
        `  max |Δ|: ${stats.maxAbs.toExponential(3)} at sample ${stats.maxAbsIdx}`,
      );
      console.error(`  rms |Δ|: ${stats.rms.toExponential(3)}`);
      console.error(`  first mismatch at sample ${stats.firstMismatchIdx}`);
      const sig = Math.sqrt(native.samples.reduce((acc, x) => acc + x * x, 0) / native.samples.length);
      console.error(`  difference: ${(20 * Math.log10(stats.rms / sig)).toFixed(1)} dB below the signal (rms)`);
    }
    process.exit(1);
  }
  console.log(
    `parity: OK on ${path.basename(args.patch)} — ${stats.samples} samples, bit-identical`,
  );
}

main().catch((err) => {
  console.error("parity.mjs:", err.message || err);
  process.exit(1);
});
