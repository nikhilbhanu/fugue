// bounce.js — the WAV that Record makes: a fresh engine rendered off the audio
// thread, through the limiter live output goes through, block by block into the
// file. The file is all it keeps: no copy of the sound is held as floats, on the
// page or in wasm, whose memory never shrinks. No DOM, so Node runs it too
// (tests/sessions/page.test.mjs).

// The most a WAV may take, as the most one engine may (host/web).
export const WAV_LIMIT = 256 * 2 ** 20;
const HEADER = 44;
// The block the worklet renders in. A pattern is read once a block, so a longer
// one would move onsets.
const BLOCK = 128;

// 16-bit stereo.
export const wavBytes = (frames) => HEADER + frames * 4;

function header(wav, rate) {
  const dv = new DataView(wav), data = wav.byteLength - HEADER;
  const tag = (off, str) => { for (let i = 0; i < str.length; i++) dv.setUint8(off + i, str.charCodeAt(i)); };
  tag(0, "RIFF"); dv.setUint32(4, 36 + data, true); tag(8, "WAVE");
  tag(12, "fmt "); dv.setUint32(16, 16, true);
  dv.setUint16(20, 1, true); dv.setUint16(22, 2, true);          // PCM, stereo
  dv.setUint32(24, rate, true); dv.setUint32(28, rate * 4, true); // rate, byte rate
  dv.setUint16(32, 4, true); dv.setUint16(34, 16, true);         // block align, bit depth
  tag(36, "data"); dv.setUint32(40, data, true);
}

// The WAV of the first `frames` of `engine`, at `gain`. The limiter's delay is
// taken off, and what never reaches its ceiling keeps its value. `memory` is the
// wasm memory the limiter's buffer is in. `pause` is awaited every quarter of a
// second of sound, so that a long render leaves the page alive.
export async function renderWav(engine, limiter, memory, { frames, gain, rate, pause }) {
  let wav;
  try {
    wav = new ArrayBuffer(wavBytes(frames)); // all of it now, or none
  } catch {
    throw new Error("the browser has no more memory to give the page now; pick fewer bars");
  }
  header(wav, rate);
  const dv = new DataView(wav);
  const sample = (at, x) => dv.setInt16(at, x < 0 ? x * 0x8000 : x * 0x7fff, true);
  // As the worklet folds: a mono patch feeds both sides.
  const arity = Math.max(engine.output_arity(), 1), right = arity > 1 ? 1 : 0;
  const block = new Float32Array(BLOCK * arity);
  const late = limiter.latency(), total = frames + late;
  const pauseEvery = Math.round((rate * 0.25) / BLOCK);
  for (let f = 0, blocks = 0; f < total; f += BLOCK) {
    const n = Math.min(BLOCK, total - f);
    const sound = Math.max(0, Math.min(BLOCK, frames - f)); // then the limiter's tail
    block.fill(0);
    if (sound > 0) engine.step_block(block.subarray(0, sound * arity));
    const io = new Float32Array(memory.buffer, limiter.buffer(n), 2 * n);
    for (let i = 0; i < n; i++) {
      io[i] = block[i * arity] * gain;
      io[n + i] = block[i * arity + right] * gain;
    }
    limiter.run(n);
    for (let i = Math.max(0, late - f); i < n; i++) {
      const at = HEADER + (f + i - late) * 4;
      sample(at, io[i]);
      sample(at + 2, io[n + i]);
    }
    if (++blocks % pauseEvery === 0) await pause();
  }
  return wav;
}
