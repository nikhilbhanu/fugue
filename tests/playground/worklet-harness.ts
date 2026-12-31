// Runs the real processor.js and the built wasm engine in Node, without a
// browser: the AudioWorklet globals are stood in for, `process()` is called
// block by block, and the messages it posts are collected. Deterministic, so
// it can compare samples.
//
// The wasm instance is shared by every processor a test file makes, so a test
// that crashes the engine lives in its own file.

import { test } from "@playwright/test";
import { readFileSync, mkdtempSync, copyFileSync, writeFileSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";

export const STATIC = path.resolve(__dirname, "../../host/web/static");
export const EXAMPLES = path.resolve(__dirname, "../../examples");

const processors: Record<string, any> = {};
// The page's own copy of the wasm, which compiles for the worklet (engine-core.js).
let page: { prepare(source: string): Uint8Array };
let wasmModule: WebAssembly.Module | null = null;
let loadedFor = "";

// `bytes` (a wasm module) with a memory that cannot grow past `mib`, as on a
// device that has no more to give: its memory section gets a maximum.
function capped(bytes: Buffer, mib: number): Buffer {
  const leb = (n: number) => { const o = []; do { o.push((n & 127) | (n > 127 ? 128 : 0)); n >>>= 7; } while (n); return o; };
  const read = (at: number) => { let n = 0, shift = 0, b; do { b = bytes[at++]; n |= (b & 127) << shift; shift += 7; } while (b & 128); return [n, at]; };
  for (let at = 8; at < bytes.length;) {
    const [size, body] = read(at + 1);
    if (bytes[at] === 5) { // one memory, flags 0: a minimum and no maximum
      const limits = [1, 1, ...leb(read(body + 2)[0]), ...leb(mib * 16)];
      return Buffer.concat([bytes.subarray(0, at), Buffer.from([5, limits.length, ...limits]), bytes.subarray(body + size)]);
    }
    at = body + size;
  }
  throw new Error("the module has no memory");
}

// One wasm instance per spec file. A worker runs several files and keeps this
// module between them, so a new file loads a new copy (from a new directory).
async function setup(maxMiB?: number) {
  (globalThis as any).sampleRate = 48000;
  const { file } = test.info();
  if (loadedFor === file) return;
  loadedFor = file;
  (globalThis as any).AudioWorkletProcessor = class {
    // A copy, as a post makes one: the worklet posts one object again and again. An answer to a build
    // has its manifest as text, for the page to read.
    port: any = {
      postMessage: (m: any) => this.posted.push(m.manifest ? { ...m, manifest: JSON.parse(new TextDecoder().decode(m.manifest)) } : { ...m }),
      onmessage: null,
    };
    posted: any[] = [];
  };
  (globalThis as any).registerProcessor = (name: string, k: any) => { processors[name] = k; };
  // The site's modules are ES modules without a package.json saying so; a
  // copy beside one lets Node load them as the browser does.
  const load = async (...files: string[]) => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "fugue-worklet-"));
    writeFileSync(path.join(dir, "package.json"), '{"type":"module"}');
    for (const f of files) copyFileSync(path.join(STATIC, f), path.join(dir, f));
    return import(pathToFileURL(path.join(dir, files[0])).href);
  };
  await load("processor.js", "fugue_wasm.js");
  const wasm = readFileSync(path.join(STATIC, "fugue_wasm_bg.wasm"));
  wasmModule = new WebAssembly.Module(maxMiB ? capped(wasm, maxMiB) : wasm);
  const own = await load("fugue_wasm.js");
  await own.default({ module_or_path: new WebAssembly.Module(wasm) });
  page = own;
}

// One of the site's modules that imports no other, in Node: a copy beside a package.json, as above.
export async function importStatic(file: string): Promise<any> {
  const dir = mkdtempSync(path.join(os.tmpdir(), "fugue-module-"));
  writeFileSync(path.join(dir, "package.json"), '{"type":"module"}');
  copyFileSync(path.join(STATIC, file), path.join(dir, file));
  return import(pathToFileURL(path.join(dir, file)).href);
}

const prepare = (source: string) => {
  try { return { patch: page.prepare(source) }; } catch (err) { return { error: (err as Error).message }; }
};

export type Worklet = {
  proc: any;
  posted: any[];
  // A message as the page sends it; `load` and `hot_swap` take the source. They are
  // built at once, as when the page is paused, unless `playing`: then a part a block.
  send(msg: any, playing?: boolean): void;
  // Render `blocks` render quanta; returns [left, right], concatenated.
  render(blocks: number, input?: (frame: number) => number): [Float32Array, Float32Array];
  last<T = any>(pred: (m: any) => boolean): T | undefined;
};

// Wait for what the worklet does by itself, and say so if it does not: one with no engine renders silence.
async function until(what: string, done: () => boolean) {
  const end = Date.now() + 20_000;
  while (!done()) {
    if (Date.now() > end) throw new Error(`the worklet did not answer in 20 s: no ${what}`);
    await new Promise((r) => setTimeout(r, 5));
  }
}

// A processor booted on `source`; resolves once it answered. `maxMiB` caps the
// memory of the file's wasm instance, so the file's first call gives it.
export async function worklet(source: string, maxMiB?: number): Promise<Worklet> {
  await setup(maxMiB);
  const proc = new processors["fugue-processor"]({ processorOptions: { wasmModule, ...prepare(source) } });
  const posted: any[] = proc.posted;
  await until("build, error or fatal", () => posted.some((m) => m.ok || m.error || m.fatal));
  let frame = 0;
  return {
    proc,
    posted,
    send(msg, playing = false) {
      const kind = ["load", "hot_swap"].find((k) => k in msg);
      if (!kind) return proc.port.onmessage({ data: msg });
      const { patch, error } = prepare(msg[kind]);
      if (error) posted.push({ error });
      else proc.port.onmessage({ data: { [kind]: patch, now: !playing } });
    },
    render(blocks, input) {
      const l = new Float32Array(blocks * 128), r = new Float32Array(blocks * 128);
      const outL = new Float32Array(128), outR = new Float32Array(128), inp = new Float32Array(128);
      for (let b = 0; b < blocks; b++) {
        if (input) for (let i = 0; i < 128; i++) inp[i] = input(frame + i);
        proc.process(input ? [[inp]] : [[]], [[outL, outR]]);
        l.set(outL, b * 128);
        r.set(outR, b * 128);
        frame += 128;
      }
      return [l, r];
    },
    last: (pred) => [...posted].reverse().find(pred),
  };
}

// The page's limiter, on the same wasm. `run` takes and returns whole blocks.
export async function limiter() {
  await setup();
  const proc = new processors["fugue-limiter"]({ processorOptions: { wasmModule } });
  await until("limiter", () => !!proc.limiter);
  return {
    proc,
    posted: proc.posted as any[],
    run(l: Float32Array, r: Float32Array): [Float32Array, Float32Array] {
      const out = [new Float32Array(l.length), new Float32Array(l.length)] as [Float32Array, Float32Array];
      for (let i = 0; i < l.length; i += 128) {
        const cut = (x: Float32Array) => x.subarray(i, i + 128);
        proc.process([[cut(l), cut(r)]], [out.map(cut)]);
      }
      return out;
    },
  };
}

// A patch that takes `mib` megabytes, in delay lines of eight, and plays a sine.
// `k` tells one edit from another.
export function heavy(mib: number, k = 0): string {
  const taps = Array.from({ length: mib / 8 }, (_, i) => `@${2097151 - i}(in * ${(0.5 + 0.001 * i + 0.01 * k).toFixed(3)})`);
  return `process main(in: audio) { out = sine(220Hz) * 0.5 + 0.0 * (${taps.join(" + ")}) }\nlive -> main -> out\n`;
}

export const example = (rel: string) => readFileSync(path.join(EXAMPLES, rel), "utf8");

export const rms = (x: Float32Array) => Math.sqrt(x.reduce((a, v) => a + v * v, 0) / x.length);
export const db = (x: number) => 20 * Math.log10(x);

// Frequency from rising zero crossings, interpolated between samples.
export function zeroCrossHz(x: Float32Array, sampleRate: number): number {
  const at: number[] = [];
  for (let i = 1; i < x.length; i++) {
    if (x[i - 1] < 0 && x[i] >= 0) at.push(i - 1 + x[i - 1] / (x[i - 1] - x[i]));
  }
  return ((at.length - 1) * sampleRate) / (at[at.length - 1] - at[0]);
}
