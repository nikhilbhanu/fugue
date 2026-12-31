/* @ts-self-types="./fugue_wasm.d.ts" */

/**
 * An engine being built from [`prepare`]'s bytes on the audio thread, a part at a time.
 */
export class Build {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        BuildFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_build_free(ptr, 0);
    }
    /**
     * The engine, for a different file: params at their declared defaults, the transport at zero.
     * @returns {Engine}
     */
    engine() {
        const ptr = this.__destroy_into_raw();
        const ret = wasm.build_engine(ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return Engine.__wrap(ret[0]);
    }
    /**
     * [`Engine::manifest`] as the bytes of its text: the worklet hands them to the page
     * unread. Empty until the engine is made.
     * @returns {Uint8Array}
     */
    manifest() {
        const ret = wasm.build_manifest(this.__wbg_ptr);
        var v1 = getArrayU8FromWasm0(ret[0], ret[1]).slice();
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        return v1;
    }
    /**
     * Take over [`prepare`]'s bytes. Builds nothing yet.
     * @param {Uint8Array} patch
     */
    constructor(patch) {
        const ptr0 = passArray8ToWasm0(patch, wasm.__wbindgen_malloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.build_new(ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        BuildFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * Do the next part, a fraction of a block's time. True once the engine is made. Throws
     * what [`Engine::new`] does; after that there is nothing to go on with.
     * @returns {boolean}
     */
    step() {
        const ret = wasm.build_step(this.__wbg_ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return ret[0] !== 0;
    }
}
if (Symbol.dispose) Build.prototype[Symbol.dispose] = Build.prototype.free;

/**
 * One engine — a compiled patch, its transport, its mixer and its buffers.
 */
export class Engine {
    static __wrap(ptr) {
        const obj = Object.create(Engine.prototype);
        obj.__wbg_ptr = ptr;
        EngineFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        EngineFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_engine_free(ptr, 0);
    }
    /**
     * Release every held key.
     */
    all_notes_off() {
        wasm.engine_all_notes_off(this.__wbg_ptr);
    }
    /**
     * Arm process `i` for the live keyboard, or `-1` to disarm. `midi_only`
     * mutes the process's own pattern while armed; otherwise the pattern plays
     * and a held key takes over. Arming one process disarms the others.
     * @param {number} voice
     * @param {boolean} midi_only
     */
    arm(voice, midi_only) {
        wasm.engine_arm(this.__wbg_ptr, voice, midi_only);
    }
    /**
     * Build the successor for a hot swap of the same file without installing
     * it (see [`Engine::try_build_successor`]), for the session tests in Node. Throws
     * the rendered diagnostic on failure; `self` keeps playing either way.
     * @param {string} new_source
     * @returns {Engine}
     */
    build_successor(new_source) {
        const ptr0 = passStringToWasm0(new_source, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.engine_build_successor(this.__wbg_ptr, ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return Engine.__wrap(ret[0]);
    }
    /**
     * The steps route `route` plays from sample `from` up to sample `to`, as
     * JSON: `[{onset, end, span, value}]` (`ArrangementEngine::events`).
     * @param {number} route
     * @param {number} from
     * @param {number} to
     * @returns {string}
     */
    events(route, from, to) {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.engine_events(this.__wbg_ptr, route, from, to);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Whether there is a knob at `address`.
     * @param {string} address
     * @returns {boolean}
     */
    has_knob(address) {
        const ptr0 = passStringToWasm0(address, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.engine_has_knob(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * Address of the live input buffer in wasm memory (one block of mono
     * samples). Same stability as [`Engine::out_ptr`].
     * @returns {number}
     */
    live_ptr() {
        const ret = wasm.engine_live_ptr(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * What can be tapped in this build, as JSON: the voices, knobs and routes
     * by address (`fugue_eval::arrangement::Manifest`). Spans are byte
     * ranges of the UTF-8 source.
     * @returns {string}
     */
    manifest() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.engine_manifest(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Move the matched DSP state (oscillator phase, filter memory, reverb
     * tails, held poly notes, the sample clock) from `old` into this
     * successor, with the plan made at build. Call once, at the swap, then
     * drop `old`. A no-op on an engine that was not built as a successor.
     * The move is a swap per node. It neither allocates nor frees: `old` keeps
     * the spent plan, to go with it.
     * @param {Engine} old
     */
    migrate_from(old) {
        _assertClass(old, Engine);
        wasm.engine_migrate_from(this.__wbg_ptr, old.__wbg_ptr);
    }
    /**
     * Compile `source` and build a fresh engine. It runs at 48 kHz, so its
     * host must too. Throws the rendered diagnostic on failure.
     * @param {string} source
     */
    constructor(source) {
        const ptr0 = passStringToWasm0(source, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.engine_new(ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        EngineFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * Live note-off for the armed process.
     * @param {number} pitch
     */
    note_off(pitch) {
        wasm.engine_note_off(this.__wbg_ptr, pitch);
    }
    /**
     * Live note-on for the armed process, as a MIDI pitch.
     * @param {number} pitch
     */
    note_on(pitch) {
        wasm.engine_note_on(this.__wbg_ptr, pitch);
    }
    /**
     * Address of the output buffer in wasm memory. Stable until a larger
     * block than any before it, so the worklet keeps one view per engine.
     * @returns {number}
     */
    out_ptr() {
        const ret = wasm.engine_out_ptr(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Audio outputs per frame (0 for a patch with no output).
     * @returns {number}
     */
    output_arity() {
        const ret = wasm.engine_output_arity(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Render `frames` frames into the engine's own output buffer
     * ([`Engine::out_ptr`]), interleaved at the output arity (1 for a patch
     * with no output). With `live`, the live input buffer
     * ([`Engine::live_ptr`]) feeds the process it is routed to. No allocation unless
     * `frames` exceeds every earlier block.
     * @param {number} frames
     * @param {boolean} live
     */
    render(frames, live) {
        wasm.engine_render(this.__wbg_ptr, frames, live);
    }
    /**
     * This engine to be dropped in parts.
     * @returns {Remains}
     */
    retire() {
        const ptr = this.__destroy_into_raw();
        const ret = wasm.engine_retire(ptr);
        return Remains.__wrap(ret);
    }
    /**
     * Move the playhead to sample `n`, so that a test can play the hours past
     * 2^32 samples, where wasm's 32-bit `usize` would show.
     * @param {number} n
     */
    seek(n) {
        wasm.engine_seek(this.__wbg_ptr, n);
    }
    /**
     * Set a knob by its address (`bass.cut`). Throws on an unknown one, one the score drives, or a value
     * outside the declared range.
     * @param {string} name
     * @param {number} value
     */
    set_param(name, value) {
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.engine_set_param(this.__wbg_ptr, ptr0, len0, value);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Set process `i`'s fader (held non-negative), on all it sends: to the
     * master bus and to other processes. A stale index is ignored.
     * @param {number} i
     * @param {number} gain
     */
    set_voice_gain(i, gain) {
        wasm.engine_set_voice_gain(this.__wbg_ptr, i, gain);
    }
    /**
     * Mute or unmute process `i`: its fader at zero. A stale index is ignored.
     * @param {number} i
     * @param {boolean} mute
     */
    set_voice_mute(i, mute) {
        wasm.engine_set_voice_mute(this.__wbg_ptr, i, mute);
    }
    /**
     * Solo process `i`: it sounds as it does in the mix, through its buses and
     * with what feeds it; everything not soloed is silent.
     * @param {number} i
     * @param {boolean} solo
     */
    set_voice_solo(i, solo) {
        wasm.engine_set_voice_solo(this.__wbg_ptr, i, solo);
    }
    /**
     * Render `out.len() / output_arity()` frames into `out`, interleaved.
     * For the main thread (the WAV bounce): the generated glue copies `out`
     * through wasm memory on every call, so the worklet uses
     * [`Engine::render`] instead.
     * @param {Float32Array} out
     */
    step_block(out) {
        var ptr0 = passArrayF32ToWasm0(out, wasm.__wbindgen_malloc);
        var len0 = WASM_VECTOR_LEN;
        wasm.engine_step_block(this.__wbg_ptr, ptr0, len0, out);
    }
    /**
     * [`Engine::build_successor`] with the engine built beforehand, a part at a time. No
     * block may come between this and [`Engine::migrate_from`]: it takes the transport.
     * @param {Build} build
     * @returns {Engine}
     */
    successor(build) {
        _assertClass(build, Build);
        var ptr0 = build.__destroy_into_raw();
        const ret = wasm.engine_successor(this.__wbg_ptr, ptr0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return Engine.__wrap(ret[0]);
    }
    /**
     * Whether the pending swap is structural: every node carries and
     * nothing was added or removed. The worklet hard-cuts such a swap
     * (declicked) and crossfades the rest. `false` for a fresh engine.
     * @returns {boolean}
     */
    swap_is_structural() {
        const ret = wasm.engine_swap_is_structural(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Fill the tap (playhead, levels, knob values) and return its address in
     * wasm memory: `manifest.tap_len` `f64`s, indexed by the manifest's
     * slots. It never moves. Allocates nothing, so the worklet may call it on
     * any block; levels cover every block since the last call.
     * @returns {number}
     */
    tap() {
        const ret = wasm.engine_tap(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * The length of the tap, `manifest.tap_len`.
     * @returns {number}
     */
    tap_len() {
        const ret = wasm.engine_tap_len(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * The place in `manifest.voices` of the process called `address`, or -1: an edit may move it.
     * @param {string} address
     * @returns {number}
     */
    voice(address) {
        const ptr0 = passStringToWasm0(address, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.engine_voice(this.__wbg_ptr, ptr0, len0);
        return ret;
    }
}
if (Symbol.dispose) Engine.prototype[Symbol.dispose] = Engine.prototype.free;

/**
 * The page's limiter ([`fugue_eval::limiter`]) over its two channels. The
 * worklet runs it as the last node before the speakers, the page over a WAV bounce.
 */
export class Limiter {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        LimiterFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_limiter_free(ptr, 0);
    }
    /**
     * Address in wasm memory of a buffer for `frames` left samples, then as
     * many right ones. Allocates only for a larger block than any before.
     * @param {number} frames
     * @returns {number}
     */
    buffer(frames) {
        const ret = wasm.limiter_buffer(this.__wbg_ptr, frames);
        return ret >>> 0;
    }
    /**
     * Frames from in to out.
     * @returns {number}
     */
    latency() {
        const ret = wasm.limiter_latency(this.__wbg_ptr);
        return ret >>> 0;
    }
    constructor() {
        const ret = wasm.limiter_new();
        this.__wbg_ptr = ret;
        LimiterFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * The most the level was turned down since the last call, in dB.
     * @returns {number}
     */
    reduction_db() {
        const ret = wasm.limiter_reduction_db(this.__wbg_ptr);
        return ret;
    }
    /**
     * Limit the block in the buffer, in place. No more than [`Limiter::buffer`]
     * made room for.
     * @param {number} frames
     */
    run(frames) {
        wasm.limiter_run(this.__wbg_ptr, frames);
    }
}
if (Symbol.dispose) Limiter.prototype[Symbol.dispose] = Limiter.prototype.free;

/**
 * MIDI for an [`Engine`] ([`fugue_midi`]): what the devices have said so far, and the table that
 * says what a key and a controller are for. It outlives the engines, and is for the worklet, as
 * they are: [`Midi::feed`] hands over a message with its time, and allocates nothing.
 *
 * A table is written row by row, and taken up whole by [`Midi::use_map`]. Processes and knobs go
 * in it by their places in `manifest.voices` and `manifest.knobs`, and an edit may move
 * those: after each build the worklet writes the table again.
 */
export class Midi {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        MidiFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_midi_free(ptr, 0);
    }
    /**
     * Write an empty table, with the squared law of strength (`v/127`, or its square) and a
     * wheel that bends `bend_range` semitones each way.
     * @param {boolean} linear
     * @param {number} bend_range
     */
    clear(linear, bend_range) {
        wasm.midi_clear(this.__wbg_ptr, linear, bend_range);
    }
    /**
     * Row `row` of 128: controller `number` of `channel` turns `knob` from `from` to `to`, 0 to 1 of
     * its travel. `mode` is 0 for a position, 1 for one in 14 bits, and 2 (64 is none) or 3 (two's
     * complement) for steps.
     * @param {number} row
     * @param {number} on
     * @param {number} number
     * @param {number} knob
     * @param {number} from
     * @param {number} to
     * @param {number} mode
     */
    control(row, on, number, knob, from, to, mode) {
        wasm.midi_control(this.__wbg_ptr, row, on, number, knob, from, to, mode);
    }
    /**
     * Play one MIDI message, its bytes or as many of `a` and `b` as it has, on sample `at`. `now` is
     * the first sample of the block to be rendered next, on the same clock (`currentFrame` in a
     * worklet; `at` is a fraction rounded down). Whether it is on time, and moved nothing that waits:
     * `ArrangementEngine::schedule`. One of 2 bytes or a System message may have anything after it.
     * @param {Engine} engine
     * @param {number} now
     * @param {number} at
     * @param {number} status
     * @param {number} a
     * @param {number} b
     * @returns {boolean}
     */
    feed(engine, now, at, status, a, b) {
        _assertClass(engine, Engine);
        const ret = wasm.midi_feed(this.__wbg_ptr, engine.__wbg_ptr, now, at, status, a, b);
        return ret !== 0;
    }
    /**
     * Row `row` of 16: keys `first` to `last` of `channel`, 0 to 15 or -1 for any, play `process`.
     * @param {number} row
     * @param {number} on
     * @param {number} first
     * @param {number} last
     * @param {number} process
     */
    keys(row, on, first, last, process) {
        wasm.midi_keys(this.__wbg_ptr, row, on, first, last, process);
    }
    /**
     * Say where a knob is, 0 to 1 of its travel, for a controller that sends steps.
     * @param {number} knob
     * @param {number} position
     */
    knob_at(knob, position) {
        wasm.midi_knob_at(this.__wbg_ptr, knob, position);
    }
    /**
     * The controller that moved last, as `channel << 14 | number << 7 | value`, or -1 if none
     * has since this was asked: for a "learn" button.
     * @returns {number}
     */
    last_moved() {
        const ret = wasm.midi_last_moved(this.__wbg_ptr);
        return ret;
    }
    constructor() {
        const ret = wasm.midi_new();
        this.__wbg_ptr = ret;
        MidiFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * Write the table of `Map::simple`: the keys play `process`, controllers turn its knobs in the order they
     * are first touched, and channel 10 strikes the drums.
     * @param {Engine} engine
     * @param {number} process
     */
    simple(engine, process) {
        _assertClass(engine, Engine);
        wasm.midi_simple(this.__wbg_ptr, engine.__wbg_ptr, process);
    }
    /**
     * The knob that [`Midi::feed`] turned last, as `knob << 14 | position`, the position 0 to 16383 of
     * its travel, or -1 if none has since this was asked: for a page to show. One the score drives is
     * told of too, and did not turn (`manifest.knobs[knob].driven`).
     * @returns {number}
     */
    turned() {
        const ret = wasm.midi_turned(this.__wbg_ptr);
        return ret;
    }
    /**
     * Take up the table that was written. A key that is down and plays something else now is let
     * go of; with `rebuilt`, none is: `engine` is a new one, to which the old one's keys went
     * ([`Engine::migrate_from`]) or which starts over, and the table is the same with its numbers.
     * @param {Engine} engine
     * @param {boolean} rebuilt
     */
    use_map(engine, rebuilt) {
        _assertClass(engine, Engine);
        wasm.midi_use_map(this.__wbg_ptr, engine.__wbg_ptr, rebuilt);
    }
}
if (Symbol.dispose) Midi.prototype[Symbol.dispose] = Midi.prototype.free;

/**
 * An engine that will not play again, dropped a part at a time: all at once can take
 * longer than a block.
 */
export class Remains {
    static __wrap(ptr) {
        const obj = Object.create(Remains.prototype);
        obj.__wbg_ptr = ptr;
        RemainsFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        RemainsFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_remains_free(ptr, 0);
    }
    /**
     * Drop some. False when there is no more of it.
     * @returns {boolean}
     */
    drop_some() {
        const ret = wasm.remains_drop_some(this.__wbg_ptr);
        return ret !== 0;
    }
}
if (Symbol.dispose) Remains.prototype[Symbol.dispose] = Remains.prototype.free;

/**
 * `source` in the canonical layout. Throws the rendered diagnostic if it
 * does not parse.
 * @param {string} source
 * @returns {string}
 */
export function format(source) {
    let deferred3_0;
    let deferred3_1;
    try {
        const ptr0 = passStringToWasm0(source, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.format(ptr0, len0);
        var ptr2 = ret[0];
        var len2 = ret[1];
        if (ret[3]) {
            ptr2 = 0; len2 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * The built-in library, as JSON: each item's name, description, ports,
 * voices, knobs (numbers as the source writes them, `160ms`) and source.
 * @returns {string}
 */
export function library() {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.library();
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * The half of a build that need not be on the audio thread, for the page's own: compile
 * `source`, check it and work out how it is wired. The bytes are for [`Build`], in another
 * instance of this same wasm. Throws the rendered diagnostic.
 * @param {string} source
 * @returns {Uint8Array}
 */
export function prepare(source) {
    const ptr0 = passStringToWasm0(source, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.prepare(ptr0, len0);
    if (ret[3]) {
        throw takeFromExternrefTable0(ret[2]);
    }
    var v2 = getArrayU8FromWasm0(ret[0], ret[1]).slice();
    wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    return v2;
}

export function start() {
    wasm.start();
}

/**
 * The message of the last panic in this instance, if any, cleared on read.
 * After a call into the engine traps (`WebAssembly.RuntimeError`), the
 * worklet reads this to tell the page what went wrong. `None` after a trap
 * means the abort was not a panic: an allocation that failed is one such, which
 * [`room`] is there to prevent.
 * @returns {string | undefined}
 */
export function take_panic() {
    const ret = wasm.take_panic();
    let v1;
    if (ret[0] !== 0) {
        v1 = getStringFromWasm0(ret[0], ret[1]).slice();
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    }
    return v1;
}

/**
 * Workspace version string, baked in at compile time. The playground shows
 * it in the header pill and the About card.
 * @returns {string}
 */
export function version() {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.version();
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}
function __wbg_get_imports() {
    const import0 = {
        __proto__: null,
        __wbg_Error_bce6d499ff0a4aff: function(arg0, arg1) {
            const ret = Error(getStringFromWasm0(arg0, arg1));
            return ret;
        },
        __wbg___wbindgen_copy_to_typed_array_787746aeb47818bc: function(arg0, arg1, arg2) {
            new Uint8Array(arg2.buffer, arg2.byteOffset, arg2.byteLength).set(getArrayU8FromWasm0(arg0, arg1));
        },
        __wbg___wbindgen_throw_9c31b086c2b26051: function(arg0, arg1) {
            throw new Error(getStringFromWasm0(arg0, arg1));
        },
        __wbindgen_init_externref_table: function() {
            const table = wasm.__wbindgen_externrefs;
            const offset = table.grow(4);
            table.set(0, undefined);
            table.set(offset + 0, undefined);
            table.set(offset + 1, null);
            table.set(offset + 2, true);
            table.set(offset + 3, false);
        },
    };
    return {
        __proto__: null,
        "./fugue_wasm_bg.js": import0,
    };
}

const BuildFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_build_free(ptr, 1));
const EngineFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_engine_free(ptr, 1));
const LimiterFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_limiter_free(ptr, 1));
const MidiFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_midi_free(ptr, 1));
const RemainsFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_remains_free(ptr, 1));

function _assertClass(instance, klass) {
    if (!(instance instanceof klass)) {
        throw new Error(`expected instance of ${klass.name}`);
    }
}

function getArrayU8FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getUint8ArrayMemory0().subarray(ptr / 1, ptr / 1 + len);
}

let cachedFloat32ArrayMemory0 = null;
function getFloat32ArrayMemory0() {
    if (cachedFloat32ArrayMemory0 === null || cachedFloat32ArrayMemory0.byteLength === 0) {
        cachedFloat32ArrayMemory0 = new Float32Array(wasm.memory.buffer);
    }
    return cachedFloat32ArrayMemory0;
}

function getStringFromWasm0(ptr, len) {
    return decodeText(ptr >>> 0, len);
}

let cachedUint8ArrayMemory0 = null;
function getUint8ArrayMemory0() {
    if (cachedUint8ArrayMemory0 === null || cachedUint8ArrayMemory0.byteLength === 0) {
        cachedUint8ArrayMemory0 = new Uint8Array(wasm.memory.buffer);
    }
    return cachedUint8ArrayMemory0;
}

function passArray8ToWasm0(arg, malloc) {
    const ptr = malloc(arg.length * 1, 1) >>> 0;
    getUint8ArrayMemory0().set(arg, ptr / 1);
    WASM_VECTOR_LEN = arg.length;
    return ptr;
}

function passArrayF32ToWasm0(arg, malloc) {
    const ptr = malloc(arg.length * 4, 4) >>> 0;
    getFloat32ArrayMemory0().set(arg, ptr / 4);
    WASM_VECTOR_LEN = arg.length;
    return ptr;
}

function passStringToWasm0(arg, malloc, realloc) {
    if (realloc === undefined) {
        const buf = cachedTextEncoder.encode(arg);
        const ptr = malloc(buf.length, 1) >>> 0;
        getUint8ArrayMemory0().subarray(ptr, ptr + buf.length).set(buf);
        WASM_VECTOR_LEN = buf.length;
        return ptr;
    }

    let len = arg.length;
    let ptr = malloc(len, 1) >>> 0;

    const mem = getUint8ArrayMemory0();

    let offset = 0;

    for (; offset < len; offset++) {
        const code = arg.charCodeAt(offset);
        if (code > 0x7F) break;
        mem[ptr + offset] = code;
    }
    if (offset !== len) {
        if (offset !== 0) {
            arg = arg.slice(offset);
        }
        ptr = realloc(ptr, len, len = offset + arg.length * 3, 1) >>> 0;
        const view = getUint8ArrayMemory0().subarray(ptr + offset, ptr + len);
        const ret = cachedTextEncoder.encodeInto(arg, view);

        offset += ret.written;
        ptr = realloc(ptr, len, offset, 1) >>> 0;
    }

    WASM_VECTOR_LEN = offset;
    return ptr;
}

function takeFromExternrefTable0(idx) {
    const value = wasm.__wbindgen_externrefs.get(idx);
    wasm.__externref_table_dealloc(idx);
    return value;
}

let cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true, fatal: true });
cachedTextDecoder.decode();
const MAX_SAFARI_DECODE_BYTES = 2146435072;
let numBytesDecoded = 0;
function decodeText(ptr, len) {
    numBytesDecoded += len;
    if (numBytesDecoded >= MAX_SAFARI_DECODE_BYTES) {
        cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true, fatal: true });
        cachedTextDecoder.decode();
        numBytesDecoded = len;
    }
    return cachedTextDecoder.decode(getUint8ArrayMemory0().subarray(ptr, ptr + len));
}

const cachedTextEncoder = new TextEncoder();

if (!('encodeInto' in cachedTextEncoder)) {
    cachedTextEncoder.encodeInto = function (arg, view) {
        const buf = cachedTextEncoder.encode(arg);
        view.set(buf);
        return {
            read: arg.length,
            written: buf.length
        };
    };
}

let WASM_VECTOR_LEN = 0;

let wasmModule, wasmInstance, wasm;
function __wbg_finalize_init(instance, module) {
    wasmInstance = instance;
    wasm = instance.exports;
    wasmModule = module;
    cachedFloat32ArrayMemory0 = null;
    cachedUint8ArrayMemory0 = null;
    wasm.__wbindgen_start();
    return wasm;
}

async function __wbg_load(module, imports) {
    if (typeof Response === 'function' && module instanceof Response) {
        if (typeof WebAssembly.instantiateStreaming === 'function') {
            try {
                return await WebAssembly.instantiateStreaming(module, imports);
            } catch (e) {
                const validResponse = module.ok && expectedResponseType(module.type);

                if (validResponse && module.headers.get('Content-Type') !== 'application/wasm') {
                    console.warn("`WebAssembly.instantiateStreaming` failed because your server does not serve Wasm with `application/wasm` MIME type. Falling back to `WebAssembly.instantiate` which is slower. Original error:\n", e);

                } else { throw e; }
            }
        }

        const bytes = await module.arrayBuffer();
        return await WebAssembly.instantiate(bytes, imports);
    } else {
        const instance = await WebAssembly.instantiate(module, imports);

        if (instance instanceof WebAssembly.Instance) {
            return { instance, module };
        } else {
            return instance;
        }
    }

    function expectedResponseType(type) {
        switch (type) {
            case 'basic': case 'cors': case 'default': return true;
        }
        return false;
    }
}

function initSync(module) {
    if (wasm !== undefined) return wasm;


    if (module !== undefined) {
        if (Object.getPrototypeOf(module) === Object.prototype) {
            ({module} = module)
        } else {
            console.warn('using deprecated parameters for `initSync()`; pass a single object instead')
        }
    }

    const imports = __wbg_get_imports();
    if (!(module instanceof WebAssembly.Module)) {
        module = new WebAssembly.Module(module);
    }
    const instance = new WebAssembly.Instance(module, imports);
    return __wbg_finalize_init(instance, module);
}

async function __wbg_init(module_or_path) {
    if (wasm !== undefined) return wasm;


    if (module_or_path !== undefined) {
        if (Object.getPrototypeOf(module_or_path) === Object.prototype) {
            ({module_or_path} = module_or_path)
        } else {
            console.warn('using deprecated parameters for the initialization function; pass a single object instead')
        }
    }

    if (module_or_path === undefined) {
        module_or_path = new URL('fugue_wasm_bg.wasm', import.meta.url);
    }
    const imports = __wbg_get_imports();

    if (typeof module_or_path === 'string' || (typeof Request === 'function' && module_or_path instanceof Request) || (typeof URL === 'function' && module_or_path instanceof URL)) {
        module_or_path = fetch(module_or_path);
    }

    const { instance, module } = await __wbg_load(await module_or_path, imports);

    return __wbg_finalize_init(instance, module);
}

export { initSync, __wbg_init as default };
